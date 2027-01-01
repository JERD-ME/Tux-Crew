// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Copies a failing drive with ddrescue, to a file or to another drive, which erases that one. The program keeps a map of what it has read already:
//! so a copy that was stopped goes on where it was. The map is kept where only root can write, until everything was tried.

use std::fs::{File, OpenOptions};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crew_base::disk::{self, Disk, No};
use crew_base::text::{human, reason};
use crew_base::{base64, ended};
use nix::fcntl::{FcntlArg, FdFlag, OFlag, fcntl};
use nix::sys::signal::Signal;
use nix::unistd::{Gid, Uid, setfsgid, setfsuid};

use crate::erase::{emptied_unless, held, let_go, taken, why};
use crate::helper::{CHANGED, Helper, Step, WRONG};
use crate::own::Own;
use crate::recover::NOBODY_KNOWS;
use crate::run::end_group;
use crate::sources::{ROOM, done};
use crate::sticks::group_of;

/// The folder below /var/lib/tux-crew for the maps.
const MAPS: &str = "rescue";
/// A drive with very many bad places has a long one.
const LONGEST: u64 = 256 << 20;

/// Where the copy goes.
struct Target {
    /// What ddrescue gets to write to.
    path: String,
    /// It says for the map what belongs together: the failing drive and the copy.
    id: String,
    /// Keeps it from everybody else, or keeps the file open.
    file: File,
    is_drive: bool,
    /// Why it can only go on with a copy that was stopped. Nothing begins there.
    only_on: Option<String>,
    /// The file that was made for it.
    new: Option<PathBuf>,
}

/// rescue <failing drive> <its mark> file <path, in base64> | rescue <failing drive> <its mark> drive <other drive> <its mark>
pub fn rescue(h: &mut Helper, words: &[&str]) -> Step {
    h.needs(&["ddrescue"])?;
    match *words {
        [name, mark, "file", path] => {
            let path = base64::decode(path).and_then(|path| String::from_utf8(path).ok()).filter(|path| Path::new(path).is_absolute());
            let Some(path) = path else { return h.end(WRONG, "Refused: that isn't a file.") };
            let (from, held) = source(h, name, mark)?;
            let target = file(h, &from, &path)?;
            h.say(format!("The copy goes into the file {path}"));
            copy(h, &from, &held, target)
        }
        [name, mark, "drive", other, its] => {
            let (from, held) = source(h, name, mark)?;
            let target = drive(h, &from, other, its)?;
            copy(h, &from, &held, target)
        }
        _ => h.unsupported(),
    }
}

/// The failing drive, with nothing mounted on it. It is only read, so it may also be one that belongs to this PC.
fn source(h: &Helper, name: &str, mark: &str) -> Result<(Disk, File), i32> {
    let Some(from) = disk::one(&h.pc, name) else { return h.end(WRONG, "Refused: there is no drive of that name.") };
    if from.mark != mark {
        return h.end(CHANGED, "Another drive is in its place now, so nothing was written. Rescan first.");
    }
    if let Some(no @ (No::Used(_) | No::Swap | No::Held(_) | No::Raid(_))) = &from.no {
        return h.end(WRONG, format!("Refused: {}. A copy would not fit together.", why(no)));
    }
    let_go(h, &from.places)?; // it stays as it is, so the never-touch list has nothing against that
    let file = held(h, name, &from.number)?;
    Ok((from, file))
}

fn drive(h: &Helper, from: &Disk, name: &str, mark: &str) -> Result<Target, i32> {
    let Some(to) = disk::one(&h.pc, name) else { return h.end(WRONG, "Refused: there is no drive of that name.") };
    let id = if to.id.is_empty() { String::new() } else { format!("drive {}", to.id) };
    // with the first part of the copy, it has got the ids of the failing drive. So what names that one for each start names this one, too
    let begun = map_of(h, from, &id).is_some_and(|(room, name)| room.has(&name));
    let is_fine = |no: &No| begun && matches!(no, No::AtStart(_));
    if to.drive == from.drive {
        return h.end(WRONG, "Refused: both are on the same drive.");
    }
    if to.size < from.size {
        return h.end(WRONG, format!("Refused: the failing drive has {}, and the other one only {}.", human(from.size), human(to.size)));
    }
    let to = emptied_unless(h, name, mark, &is_fine)?;
    let only_on = to.no.as_ref().map(why);
    Ok(Target { path: format!("/dev/{name}"), id, file: taken(h, name, &to.number)?, is_drive: true, only_on, new: None })
}

/// Does something with files with no more rights than the user who asks has.
pub fn as_user<T>(h: &Helper, work: impl FnOnce() -> T) -> T {
    let Some(uid) = h.user.filter(|_| nix::unistd::geteuid().is_root()) else { return work() };
    // only for this thread. The kernel also takes the special rights of root away with the second one
    let (group, user) = (setfsgid(Gid::from_raw(group_of(h, uid))), setfsuid(Uid::from_raw(uid)));
    let done = work();
    setfsuid(user);
    setfsgid(group);
    done
}

fn file(h: &Helper, from: &Disk, path: &str) -> Result<Target, i32> {
    let real = h.pc.path(path);
    let folder = real.parent().and_then(|folder| std::fs::canonicalize(folder).ok()).map(|folder| h.pc.shown(&folder));
    let Some(folder) = folder else { return h.end(WRONG, format!("Refused: there is no folder for {path}.")) };
    match disk::drives_of(&h.pc, &folder) {
        None => return h.end(WRONG, NOBODY_KNOWS),
        Some(drives) if drives.contains(&from.drive) => return h.end(WRONG, "Refused: this folder is on the failing drive itself."),
        Some(_) => {}
    }
    let id = format!("file {path}");
    let open = |new: bool| {
        let mut how = OpenOptions::new();
        how.read(true).write(true).create_new(new).mode(0o600).custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits());
        as_user(h, || how.open(&real))
    };
    let known = map_of(h, from, &id).is_some_and(|(room, name)| room.has(&name));
    let mut new = None;
    let file = match open(false) {
        Ok(file) if known && file.metadata().is_ok_and(|about| about.is_file() && about.nlink() == 1) => file,
        Ok(_) => return h.end(WRONG, "Refused: there is something of that name already, and it isn't a copy of this drive that was stopped."),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            forget(h, from, &id); // the file is gone, so all of it has to be read again
            new = Some(real.clone());
            open(true).or_else(|e| h.end(ended::FAILED, format!("{path}: {}", reason(&e))))?
        }
        Err(e) => return h.end(ended::FAILED, format!("{path}: {}", reason(&e))),
    };
    Ok(Target { path: format!("/dev/fd/{}", file.as_raw_fd()), id, file, is_drive: false, only_on: None, new })
}

/// The name of the map for these two. None: the failing drive says nothing by which it would be known again.
fn map_of(h: &Helper, from: &Disk, to: &str) -> Option<(Own, String)> {
    if from.id.is_empty() || to.is_empty() {
        return None;
    }
    // FNV-1a: no secret, only a name
    let number = format!("{}\n{to}", from.id).bytes().fold(0xcbf2_9ce4_8422_2325_u64, |n, b| (n ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    let room = Own::made(&h.pc, ROOM).and_then(|room| room.made_folder(MAPS)).ok()?;
    Some((room, format!("{number:016x}.map")))
}

fn forget(h: &Helper, from: &Disk, to: &str) {
    if let Some((room, name)) = map_of(h, from, to) {
        let _ = room.remove(&name);
    }
}

/// The rows of a map: where each piece starts, how long it is, and what is known of it. "+": it was read.
fn rows(map: &str) -> Option<Vec<(u64, u64, &str)>> {
    let number = |word: &str| word.strip_prefix("0x").and_then(|n| u64::from_str_radix(n, 16).ok()).or_else(|| word.parse().ok());
    // the first line that isn't a remark is where it was
    let rows = map.lines().filter(|line| !line.starts_with('#') && !line.trim().is_empty()).skip(1);
    let words = rows.map(|line| <[&str; 3]>::try_from(line.split_whitespace().collect::<Vec<_>>()).ok());
    words
        .map(|words| words.and_then(|[start, size, state]| Some((number(start)?, number(size)?, state))))
        .collect::<Option<Vec<_>>>()
        .filter(|rows| !rows.is_empty())
}

/// How much couldn't be read, and how much wasn't tried yet.
fn left(map: &str) -> Option<(u64, u64)> {
    let rows = rows(map)?;
    let sum = |wanted: &dyn Fn(&str) -> bool| rows.iter().filter(|(_, _, state)| wanted(state)).map(|(_, size, _)| size).sum();
    Some((sum(&|state| state == "-"), sum(&|state| !["+", "-"].contains(&state))))
}

/// Was anything copied yet?
fn has_any(map: &str) -> bool {
    rows(map).is_some_and(|rows| rows.iter().any(|(_, size, state)| *state == "+" && *size > 0))
}

/// Is what the map calls copied really in the copy? Somebody can have used that drive or that file for something else meanwhile, and readers for
/// memory cards give all cards the same number. Some places are compared. None: nothing can be read from the failing drive now.
fn fits(map: &str, from: &File, to: &File) -> Option<bool> {
    const PLACES: u64 = 64;
    const PIECE: u64 = 4096;
    let copied: Vec<(u64, u64)> = rows(map)?.into_iter().filter(|(_, _, state)| *state == "+").map(|(start, size, _)| (start, size)).collect();
    let all: u64 = copied.iter().map(|(_, size)| size).sum();
    let place = |mut n: u64| {
        copied.iter().find_map(|(start, size)| {
            let here = (n < *size).then(|| (start + n / PIECE * PIECE, PIECE.min(size - n / PIECE * PIECE) as usize));
            n = n.saturating_sub(*size);
            here
        })
    };
    let (mut read, mut failed) = (0, 0);
    for n in 0..PLACES.min(all.div_ceil(PIECE)) {
        let Some((start, size)) = place(all / PLACES.min(all.div_ceil(PIECE)) * n) else { continue };
        let (mut one, mut other) = (vec![0; size], vec![0; size]);
        let Ok(got) = from.read_at(&mut one, start) else {
            failed += 1;
            if failed == 3 {
                break; // each try can take half a minute
            }
            continue;
        };
        read += 1;
        if to.read_exact_at(&mut other[..got], start).is_err() || one[..got] != other[..got] {
            return Some(false);
        }
    }
    (read > 0 || all == 0).then_some(true)
}

fn copy(h: &mut Helper, from: &Disk, held: &File, to: Target) -> Step {
    let named = map_of(h, from, &to.id);
    let goes_on = named.as_ref().is_some_and(|(room, name)| room.has(name));
    let (room, name) = match named {
        Some(named) => named,
        None => {
            let room = done(h, Own::made(&h.pc, ROOM).and_then(|room| room.made_folder(MAPS)))?;
            let _ = room.remove("last.map");
            (room, "last.map".into())
        }
    };
    let map = room.path.join(&name).display().to_string();
    let map = if h.pc.made_up() { h.pc.path(&map).display().to_string() } else { map };
    if goes_on {
        let old = room.up_to(LONGEST, &name).ok().and_then(|map| String::from_utf8(map).ok()).unwrap_or_default();
        // where nothing was copied yet, nothing says that it is the same drive
        let fits = fits(&old, held, &to.file).map(|same| same && (to.only_on.is_none() || has_any(&old)));
        match fits {
            Some(true) => h.say("This goes on with the copy that was stopped."),
            none if to.only_on.is_some() && (none.is_some() || rows(&old).is_none()) => {
                let why = to.only_on.unwrap_or_default();
                return h.end(WRONG, format!("Refused: {why}, and it doesn't have the copy that was stopped any more."));
            }
            Some(false) if to.is_drive => {
                h.say("Something else is on the other drive now than the copy that was stopped. So it starts again from the beginning.");
                done(h, room.remove(&name))?;
            }
            Some(false) => return h.end(WRONG, "Refused: that file doesn't have the copy of this drive any more. Choose another name."),
            None if rows(&old).is_none() => done(h, room.remove(&name))?,
            None => {
                return h
                    .end(ended::FAILED, "Nothing can be read from the failing drive now. Let it cool down, plug it in again, and start once more.");
            }
        }
    }
    let sector = h.pc.word(format!("/sys/block/{}/queue/logical_block_size", from.drive));
    let sector = format!("--sector-size={}", if sector.is_empty() { "512" } else { &sector });
    let source = format!("/dev/{}", from.name);
    let mut ends = (0, false);
    // first all that can be read well, so that most of it is safe. Then the bad places, past the memory of the PC
    for how in [&["--no-scrape"][..], &["--idirect", "--retry-passes=3"]] {
        let mut cmd = vec!["ddrescue", &sector];
        cmd.extend(how);
        if to.is_drive {
            cmd.push("--force"); // without it, it never writes to a drive
        }
        cmd.extend([source.as_str(), &to.path, &map]);
        ends = run(h, &cmd, &to.file)?;
        if ends.0 != 0 || ends.1 {
            break;
        }
    }
    let synced = to.file.sync_all().is_ok();
    let (code, stopped) = ends;
    if !room.has(&name) {
        if let Some(file) = to.new.filter(|_| to.file.metadata().is_ok_and(|about| about.len() == 0)) {
            let _ = as_user(h, || std::fs::remove_file(file));
        }
        return h.end(if stopped { ended::STOPPED } else { ended::FAILED }, "Nothing was copied.");
    }
    let state = room.up_to(LONGEST, &name).ok().and_then(|map| left(std::str::from_utf8(&map).ok()?));
    let not_yet =
        if to.is_drive { " Don't mount the other drive before that: what changes on it is lost then, or the copy can't go on." } else { "" };
    if stopped {
        return h.end(
            ended::STOPPED,
            match () {
                () if name == "last.map" => "It was stopped.".to_string(),
                () => format!("It was stopped. Start the same copy again, and it goes on where it was.{not_yet}"),
            },
        );
    }
    if code != 0 || !synced {
        let again = format!("The copy isn't complete. When the reason is gone, start the same copy again, and it goes on where it was.{not_yet}");
        return h.end(ended::FAILED, if name == "last.map" { "The copy isn't complete.".into() } else { again });
    }
    let Some((bad, open)) = state else { return h.end(ended::FAILED, "The copy has ended, but its map can't be read.") };
    if bad + open == 0 {
        let _ = room.remove(&name);
        h.say("All of the drive was read, and the copy is complete.");
        return Ok(());
    }
    h.say(format!("{} of {} couldn't be read. The copy lacks these places.", human(bad + open), human(from.size)));
    let again = format!("Start the same copy again to try them once more. Sometimes that works when the drive has cooled down.{not_yet}");
    if name == "last.map" { Err(ended::PARTLY) } else { h.end(ended::PARTLY, again) }
}

/// Runs it with the target open. Its exit code, and whether somebody stopped it.
fn run(h: &mut Helper, cmd: &[&str], target: &File) -> Result<(i32, bool), i32> {
    let keep = |flag| fcntl(target.as_fd(), FcntlArg::F_SETFD(flag)).map_err(|_| ended::FAILED);
    keep(FdFlag::empty())?; // so that the program gets it, too
    let started = h.begin(cmd);
    keep(FdFlag::FD_CLOEXEC)?;
    let Some(mut child) = started else { return Err(ended::FAILED) };
    let stop = &mut |_: &Helper, child: &std::process::Child, _| {
        end_group(child, Signal::SIGINT); // it finishes what it reads right now, and writes its map
        true
    };
    Ok(h.watch(&mut child, Duration::from_secs(60), &mut |_, _| (), stop))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;
    use crew_base::stick::made_up;

    const GOOD: &str = "# Mapfile\\n0x00 + 1\\n0x00000000 0x1000 +\\n";
    const BAD: &str = "# Mapfile\\n# x\\n0x00 + 1\\n0x00000000 0x1000 +\\n0x1000 0x200 -\\n0x1200 0x100 /\\n";

    /// sda has the system, sdb is failing, sdc is another drive.
    fn bench(map: &str) -> Bench {
        let b = Bench::new();
        for (n, (name, blocks)) in [("sda", 60_062_500), ("sdb", 60_062_500), ("sdc", 70_000_000)].iter().enumerate() {
            made_up::drive(&b.pc, name, &format!("ata{n}"), *blocks, 1);
            b.pc.put(&format!("/dev/{name}"), "");
            b.pc.put(&format!("/dev/{name}1"), "");
            b.pc.put(&format!("/run/udev/data/b8:{}", 16 * n), format!("E:ID_SERIAL=Disk_{n}\n"));
        }
        std::fs::create_dir_all(b.pc.path("/var/lib")).unwrap();
        b.program("umount", "echo \"RAN umount $*\"");
        let script = r#"for x; do last=$x; done
            echo "RAN ddrescue $*" | /bin/sed 's|/[^ ]*/rescue/|MAPS/|; s|/dev/fd/[0-9]*|FD|'
            case "$*" in */dev/fd/*) echo copied >>"$(echo "$*" | /bin/sed 's|.*\(/dev/fd/[0-9]*\).*|\1|')";; esac"#;
        b.program("ddrescue", &format!("{script}\nprintf '{map}' >$last"));
        b
    }

    fn mark(b: &Bench, name: &str) -> String {
        disk::one(&b.pc, name).unwrap().mark
    }

    fn to_file(b: &Bench, from: &str) -> String {
        format!("rescue {from} {} file {}", mark(b, from), base64::encode(b"/home/alex/old disk.img"))
    }

    fn maps(b: &Bench) -> usize {
        b.pc.list("/var/lib/tux-crew/rescue").len()
    }

    #[test]
    fn to_a_file() {
        let b = bench(GOOD);
        assert_eq!(b.helper().act(&to_file(&b, "sdb")), Ok(()));
        let said = b.said();
        let lines: Vec<&str> = said.lines().collect();
        assert_eq!(lines[0], "The copy goes into the file /home/alex/old disk.img");
        assert!(lines[1].starts_with("RAN ddrescue --sector-size=512 --no-scrape /dev/sdb FD MAPS/"), "{said}");
        assert!(lines[2].starts_with("RAN ddrescue --sector-size=512 --idirect --retry-passes=3 /dev/sdb FD MAPS/"), "{said}");
        assert_eq!(lines[3], "All of the drive was read, and the copy is complete.");
        assert_eq!((b.pc.read("/home/alex/old disk.img").unwrap().as_str(), maps(&b)), ("copied\ncopied\n", 0));
        // a second time, it would go over somebody's file
        assert_eq!(b.helper().act(&to_file(&b, "sdb")), Err(WRONG));
        assert!(b.said().contains("there is something of that name already"));
    }

    #[test]
    fn a_folder_on_the_failing_drive_itself() {
        let b = bench(GOOD);
        // the home folders are in an encrypted part of it
        made_up::drive(&b.pc, "sdb", "ata1", 60_062_500, 2);
        for (file, text) in [("dev", "253:0\n"), ("dm/name", "luks-1\n"), ("slaves/sdb2/x", "")] {
            b.pc.put(&format!("/sys/block/dm-0/{file}"), text);
        }
        made_up::mounts(&b.pc, &[("253:0", "/dev/mapper/luks-1", "/home")]);
        let line = to_file(&b, "sdb1");
        assert_eq!(b.helper().act(&line), Err(WRONG));
        assert_eq!(b.said(), "Refused: this folder is on the failing drive itself.\n");
        assert!(!b.pc.exists("/home/alex/old disk.img"));
    }

    /// It is only read, so the list of what has to stay has nothing against it.
    #[test]
    fn a_failing_drive_on_the_never_touch_list() {
        let b = bench(GOOD);
        made_up::mounts(&b.pc, &[("8:17", "/dev/sdb1", "/run/media/alex/Old")]);
        b.pc.put("/run/media/alex/Old/x", "");
        let mut h = b.helper();
        h.never = crate::guard::Never::read(&crate::testing::words(&["f/run/media/alex/Old"]));
        assert_eq!(h.act(&to_file(&b, "sdb")), Ok(()), "{}", b.said());
    }

    #[test]
    fn what_couldnt_be_read_is_tried_again() {
        let b = bench(BAD);
        assert_eq!(b.helper().act(&to_file(&b, "sdb")), Err(ended::PARTLY));
        assert!(b.said().contains("768 B of 28.6 GB couldn't be read."));
        assert_eq!(maps(&b), 1);
        assert_eq!(b.helper().act(&to_file(&b, "sdb")), Err(ended::PARTLY));
        assert!(b.said().contains("This goes on with the copy that was stopped."));
        // another drive has no business with this file
        assert_eq!(b.helper().act(&to_file(&b, "sdc")), Err(WRONG));
        // the file is gone, and with it what the map is about
        std::fs::remove_file(b.pc.path("/home/alex/old disk.img")).unwrap();
        b.said();
        assert_eq!(b.helper().act(&to_file(&b, "sdb")), Err(ended::PARTLY));
        assert!(!b.said().contains("This goes on"));
    }

    /// A drive that says nothing about itself can't be known again, so there is nothing to go on with.
    #[test]
    fn what_it_says_when_it_ends_early() {
        let b = bench(BAD);
        b.program("ddrescue", &format!("for x; do last=$x; done; printf '{BAD}' >$last; exit 1"));
        assert_eq!(b.helper().act(&to_file(&b, "sdb")), Err(ended::FAILED));
        assert!(b.said().ends_with("When the reason is gone, start the same copy again, and it goes on where it was.\n"));
        std::fs::remove_file(b.pc.path("/home/alex/old disk.img")).unwrap();
        std::fs::remove_file(b.pc.path("/run/udev/data/b8:16")).unwrap();
        assert_eq!(b.helper().act(&to_file(&b, "sdb")), Err(ended::FAILED));
        assert!(b.said().ends_with("The copy isn't complete.\n"));
    }

    #[test]
    fn to_another_drive() {
        let b = bench(GOOD);
        let line = |from: &str, to: &str| format!("rescue {from} {} drive {to} {}", mark(&b, from), mark(&b, to));
        let mut h = b.helper();
        made_up::mounts(&b.pc, &[("8:17", "/dev/sdb1", "/run/media/alex/Old")]);
        assert_eq!(h.act(&line("sdb", "sdc")), Ok(()));
        let said = b.said();
        assert!(
            said.starts_with("RAN umount /run/media/alex/Old\nRAN ddrescue --sector-size=512 --no-scrape --force /dev/sdb /dev/sdc MAPS/"),
            "{said}"
        );
        made_up::mounts(&b.pc, &[]);
        for (from, to, why) in [
            ("sdb", "sda", "the system uses it, at /"),
            ("sda", "sdc", "A copy would not fit together"),
            ("sdc", "sdb", "the failing drive has 33.4 GB, and the other one only 28.6 GB"),
            ("sdb", "sdb", "both are on the same drive"),
            ("sdb1", "sdb", "both are on the same drive"),
        ] {
            assert_eq!(h.act(&line(from, to)), Err(WRONG), "{from} {to}");
            let said = b.said();
            assert!(said.contains(why) && !said.contains("RAN ddrescue"), "{said}");
        }
    }

    #[test]
    fn what_was_copied_has_to_be_there_still() {
        let b = bench(BAD);
        b.pc.put("/dev/sdb", "x".repeat(8192));
        b.pc.put("/dev/sdc", "x".repeat(8192));
        let line = format!("rescue sdb {} drive sdc {}", mark(&b, "sdb"), mark(&b, "sdc"));
        assert_eq!(b.helper().act(&line), Err(ended::PARTLY));
        b.said();
        assert_eq!(b.helper().act(&line), Err(ended::PARTLY));
        assert!(b.said().starts_with("This goes on with the copy that was stopped.\n"));
        // meanwhile, somebody has used that drive
        b.pc.put("/dev/sdc", "y".repeat(8192));
        assert_eq!(b.helper().act(&line), Err(ended::PARTLY));
        assert!(b.said().starts_with("Something else is on the other drive now"));
        // another card in the same reader has the same number, and the file has another card
        let file = to_file(&b, "sdb");
        assert_eq!(b.helper().act(&file), Err(ended::PARTLY));
        b.said();
        assert_eq!(b.helper().act(&file), Err(WRONG));
        assert!(b.said().contains("that file doesn't have the copy of this drive any more"));
    }

    /// With the first part of the copy, the other drive has got the ids of the failing one, which a line for each start names.
    #[test]
    fn it_goes_on_where_a_line_names_the_copy_too() {
        let b = bench(BAD);
        let line = |b: &Bench| format!("rescue sdb {} drive sdc {}", mark(b, "sdb"), mark(b, "sdc"));
        for name in ["/dev/sdb", "/dev/sdc"] {
            b.pc.put(name, "x".repeat(8192));
        }
        b.pc.put("/etc/fstab", "UUID=1 / ext4 defaults 0 1\nUUID=1234-ABCD /mnt/data ext4 defaults,nofail 0 2\n");
        let known = |b: &Bench| b.pc.put("/run/udev/data/b8:33", "E:ID_FS_UUID=1234-ABCD\nE:ID_FS_USAGE=filesystem\n");
        // another drive with these ids, where no copy was begun
        known(&b);
        assert_eq!(disk::one(&b.pc, "sdc").unwrap().no, Some(No::AtStart("/etc/fstab")));
        assert_eq!(b.helper().act(&line(&b)), Err(WRONG));
        let said = b.said();
        assert!(said.contains("Refused: /etc/fstab names it") && !said.contains("RAN ddrescue"), "{said}");
        b.pc.put("/run/udev/data/b8:33", "");
        assert_eq!(b.helper().act(&line(&b)), Err(ended::PARTLY));
        b.said();
        known(&b);
        assert_eq!(b.helper().act(&line(&b)), Err(ended::PARTLY));
        let said = b.said();
        assert!(said.starts_with("This goes on with the copy that was stopped.\nRAN ddrescue"), "{said}");
        // it never begins again there: it could be the drive that the line means
        b.pc.put("/dev/sdc", "y".repeat(8192));
        assert_eq!(b.helper().act(&line(&b)), Err(WRONG));
        let said = b.said();
        assert!(said.contains("it doesn't have the copy that was stopped any more") && !said.contains("RAN ddrescue"), "{said}");
        assert_eq!(maps(&b), 1);
    }

    #[test]
    fn it_can_be_stopped() {
        let b = bench(BAD);
        assert_eq!(b.helper().act(&to_file(&b, "sdb")), Err(ended::PARTLY));
        b.program("ddrescue", "trap 'exit 1' INT; while :; do /bin/sleep 0.05; done");
        let mut h = b.helper();
        b.says("cancel");
        assert_eq!(h.act(&to_file(&b, "sdb")), Err(ended::STOPPED));
        assert!(b.said().ends_with("It was stopped. Start the same copy again, and it goes on where it was.\n"));
        assert_eq!(maps(&b), 1);
        let line = format!("rescue sdb {} drive sdc {}", mark(&b, "sdb"), mark(&b, "sdc"));
        b.program("ddrescue", &format!("for x; do last=$x; done; printf '{BAD}' >$last"));
        let mut h = b.helper();
        assert_eq!(h.act(&line), Err(ended::PARTLY));
        b.program("ddrescue", "trap 'exit 1' INT; while :; do /bin/sleep 0.05; done");
        b.says("cancel");
        assert_eq!(h.act(&line), Err(ended::STOPPED));
        let said = b.said();
        assert!(said.contains("Don't mount the other drive before that"), "{said}");
        // before there was a map, so there is nothing to go on with
        let b = bench(BAD);
        b.program("ddrescue", "exit 1");
        assert_eq!(b.helper().act(&to_file(&b, "sdb")), Err(ended::FAILED));
        assert_eq!((b.said().lines().last(), b.pc.exists("/home/alex/old disk.img")), (Some("Nothing was copied."), false));
    }

    #[test]
    fn what_a_map_says() {
        assert_eq!(left("# x\n0x10 + 1\n0x0 0x1000 +\n"), Some((0, 0)));
        assert_eq!(left("0x10 ? 1\n0x0 0x1000 +\n0x1000 0x10 -\n0x1010 0x20 *\n0x1030 16 ?\n"), Some((16, 48)));
        assert_eq!((left(""), left("0x10 ? 1\n"), left("0x10 ?\nx\n")), (None, None, None));
    }
}
