// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What everything has in common that erases a drive, a part of one or a RAID: which ones that may be, `crew_base::disk` says, and it is asked again
//! here. The kernel gives such a drive to nobody as long as something uses it.

use std::fs::File;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crew_base::disk::{self, Disk, MAKES, No, Shut, takes_name};
use crew_base::text::reason;
use crew_base::{ended, files};
use nix::errno::Errno;
use nix::fcntl::{OFlag, open};
use nix::sys::stat::{Mode, fchmod};
use nix::unistd::{Gid, Uid, fchown};

use crate::helper::{CHANGED, Helper, Step, WRONG};
use crate::out::name_of;
use crate::run::How;

pub const IN_USE: &str = "Something still uses this drive, so nothing was written to it. Close what is open on it, and try again.";
const OTHER: &str = "Another drive is in its place now, so nothing was written. Rescan first.";

/// The kinds of parts in a table of the kind GPT, as sfdisk wants to have them.
pub const LUKS: &str = "CA7D7CCB-63ED-4C53-861C-1742536059CC";
pub const RAID: &str = "A19D880F-05FC-4D3B-A006-743F0F84911E";

/// The end of the sentence "Refused: …".
pub fn why(no: &No) -> String {
    match no {
        No::ReadOnly => "nothing can be written to it. Some have a switch for that".into(),
        No::Used(place) => format!("the system uses it, at {}", name_of(place)),
        No::Swap => "the system uses it as swap space".into(),
        No::Held(what) => format!("something on it is at work: {what}"),
        No::Raid(name) => format!("it belongs to the RAID {name}"),
        No::AtStart(file) => format!("{file} names it, so it belongs to this PC"),
        No::Known("lvm") => "it belongs to LVM. Take it out there first".into(),
        No::Known("zpool") => "it belongs to a pool of ZFS. Take it out there first".into(),
        No::Known(_) => "it belongs to a RAID of the mainboard".into(),
        No::Starts => "a PC starts from it".into(),
    }
}

/// This one, if it is still the one that was chosen and nothing speaks against it.
pub fn chosen(h: &Helper, name: &str, mark: &str) -> Result<Disk, i32> {
    chosen_unless(h, name, mark, &|_| false)
}

/// fine: this doesn't speak against it.
fn chosen_unless(h: &Helper, name: &str, mark: &str, fine: &dyn Fn(&No) -> bool) -> Result<Disk, i32> {
    let Some(disk) = disk::one(&h.pc, name) else { return h.end(WRONG, "Refused: there is no drive of that name.") };
    match &disk.no {
        _ if disk.mark != mark => h.end(CHANGED, OTHER),
        Some(no) if !fine(no) => h.end(WRONG, format!("Refused: {}.", why(no))),
        _ => Ok(disk),
    }
}

/// Unmounts what is on it, unless the never-touch list says something else.
pub fn unmount(h: &Helper, places: &[PathBuf], shut: &[Shut]) -> Step {
    if let Some(folder) = h.known_list()?.folders().find(|folder| disk::is_away(&h.pc, folder) && disk::could_have(&h.pc, shut, folder)) {
        let why = "is on your never-touch list, isn't there now, and could be on this drive. Mount it first.";
        return h.end(ended::KEPT, format!("{} {why}", name_of(folder)));
    }
    h.spare(&places.iter().map(PathBuf::as_path).collect::<Vec<_>>())?;
    let_go(h, places)
}

/// Only unmounts it, for what changes nothing on it.
pub fn let_go(h: &Helper, places: &[PathBuf]) -> Step {
    for place in places {
        let Some(place) = place.to_str() else { return h.end(ended::HELD, "Unmount it first: the name of its folder isn't text.") };
        if !h.run(&["umount", place]) {
            return h.end(ended::HELD, IN_USE);
        }
    }
    Ok(())
}

/// Takes the drive, so that nobody else can use or mount it. number: the kernel's own number for it.
pub fn taken(h: &Helper, name: &str, number: &str) -> Result<File, i32> {
    take(h, name, number, OFlag::O_RDWR)
}

/// The same for one that is only read.
pub fn held(h: &Helper, name: &str, number: &str) -> Result<File, i32> {
    take(h, name, number, OFlag::O_RDONLY)
}

fn take(h: &Helper, name: &str, number: &str, how: OFlag) -> Result<File, i32> {
    let path = h.pc.path(format!("/dev/{name}"));
    let flags = how | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let file = match open(&path, flags, Mode::empty()) {
        Ok(file) => File::from(file),
        Err(Errno::EBUSY) => return h.end(ended::HELD, IN_USE),
        Err(Errno::EROFS) => return h.end(WRONG, "Refused: nothing can be written to it. Some have a switch for that."),
        Err(e) => return h.end(ended::FAILED, format!("The drive can't be opened: {}.", reason(&e.into()))),
    };
    let about = file.metadata().map_err(|_| ended::FAILED)?;
    let own = format!("{}:{}", libc::major(about.rdev()), libc::minor(about.rdev()));
    if !h.pc.made_up() && (!about.file_type().is_block_device() || own != number) {
        return h.end(CHANGED, OTHER);
    }
    Ok(file)
}

/// The one that was chosen, with nothing mounted on it any more and with nobody who uses it. What comes next has to take it by itself.
pub fn emptied(h: &Helper, name: &str, mark: &str) -> Result<Disk, i32> {
    emptied_unless(h, name, mark, &|_| false)
}

/// fine: this doesn't speak against it.
pub fn emptied_unless(h: &Helper, name: &str, mark: &str, fine: &dyn Fn(&No) -> bool) -> Result<Disk, i32> {
    let disk = chosen_unless(h, name, mark, fine)?;
    unmount(h, &disk.places, &disk.shut)?;
    drop(taken(h, name, &disk.number)?);
    let disk = chosen_unless(h, name, mark, fine)?;
    if disk.places.is_empty() { Ok(disk) } else { h.end(ended::HELD, IN_USE) }
}

/// Waits until this is there, but not for ever.
pub fn waits(is_there: &dyn Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while !is_there() {
        if Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

/// Lets udev finish with what is new, so that nobody holds it any more.
pub fn settle(h: &Helper) {
    if h.have("udevadm") {
        h.run(&["udevadm", "settle", "--timeout=20"]);
    }
}

/// Gives a whole drive a new table with one part of this kind, and says the name of that part. A part of a drive and a RAID stay as they are.
pub fn parted(h: &Helper, disk: &Disk, kind: &str) -> Result<String, i32> {
    if !disk.whole || disk.name.starts_with("md") {
        return Ok(disk.name.clone());
    }
    settle(h); // udev still looks at what was let go a moment ago, and then the kernel would keep the old table
    let table = format!("label: gpt\ntype={kind}\n");
    let path = format!("/dev/{}", disk.name);
    let how = How { join: true, input: table.as_bytes(), tells_input: true, limit: 120.0, ..How::default() };
    let said = h.ask_how(&["sfdisk", "--wipe", "always", "--wipe-partitions", "always", &path], how);
    h.shown(&said);
    settle(h);
    if said.text().contains("still uses the old table") {
        return h.end(ended::FAILED, "Something still held the drive, so the PC doesn't see its new table of partitions. Unplug it and plug it in again, or restart the PC, and start once more.");
    }
    let part = disk::first_part(&disk.name);
    let is_new = || {
        let parts: Vec<Disk> = disk::all(&h.pc).into_iter().filter(|one| one.drive == disk.name && !one.whole).collect();
        matches!(&parts[..], [one] if one.name == part && one.size > disk.size / 10 * 9) && h.pc.exists(format!("/dev/{part}"))
    };
    if !said.worked() || !waits(&is_new) {
        return h.end(ended::FAILED, "The drive didn't get its new table of partitions. What was on it before may be gone.");
    }
    Ok(part)
}

/// Can this file system be made, with this name? Asked before anything changes.
pub fn can_make(h: &Helper, kind: &str, label: &str) -> Step {
    let Some((_, cmd, _)) = MAKES.iter().find(|(one, ..)| *one == kind) else {
        return h.end(WRONG, "Refused: that isn't a kind of file system that can be made here.");
    };
    if !takes_name(kind, label) {
        return h.end(WRONG, "Refused: that name doesn't fit this file system.");
    }
    h.needs(&cmd[..1])
}

/// Makes a file system, and gives its top folder to the user who asked.
pub fn make(h: &Helper, path: &str, kind: &str, label: &str) -> Step {
    let Some((_, cmd, _)) = MAKES.iter().find(|(one, ..)| *one == kind) else { return Err(WRONG) };
    let mut cmd = cmd.to_vec();
    if !label.is_empty() {
        cmd.extend(["-L", label]);
    }
    cmd.push(path);
    h.step(&cmd)?;
    settle(h);
    let Some(uid) = h.user else { return Ok(()) };
    if inside(h, path, &mut |folder| {
        let folder = File::open(folder)?;
        fchown(&folder, Some(Uid::from_raw(uid)), Some(Gid::from_raw(crate::sticks::group_of(h, uid))))?;
        Ok(fchmod(&folder, Mode::from_bits_truncate(0o755))?)
    })
    .is_err()
    {
        h.say("Needs you: its top folder still belongs to the administrator, so only the administrator can write there.");
    }
    Ok(())
}

/// Mounts it for a moment where nobody else can look, and does this with its top folder.
pub fn inside(h: &Helper, path: &str, work: &mut dyn FnMut(&Path) -> std::io::Result<()>) -> Step {
    let folder = nix::unistd::mkdtemp(&h.pc.path("/run/tux-crew-drive.XXXXXX")).map_err(|_| ended::FAILED)?;
    let shown = folder.display().to_string();
    let mounted = h.run(&["mount", "-o", "nosuid,nodev,noexec", path, &shown]);
    let there = mounted && (h.pc.made_up() || files::mount_table(&h.pc).iter().any(|m| m.place == folder));
    let done = if there { work(&folder).or_else(|e| h.end(ended::FAILED, reason(&e))) } else { Err(ended::FAILED) };
    let free = !mounted || h.run(&["umount", &shown]);
    if free {
        let _ = std::fs::remove_dir(&folder); // only an empty one goes
    }
    if free { done } else { Err(ended::FAILED) }
}
