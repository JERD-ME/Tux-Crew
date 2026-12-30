// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Restore points: read-only snapshots of the system's btrfs subvolume, each in a folder that only root can open. An old program with a security hole
//! must not stay within reach. The folder's name says when and why, so that the app can list them without a password.

use std::io::{self, Read};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crew_base::goback::{State, state};
use crew_base::pc::Pc;
use crew_base::{base64, ended, files, text};
use nix::fcntl::{AtFlags, OFlag};
use nix::sys::stat::{Mode, SFlag, fstat, fstatat};

use crate::goback;
use crate::helper::{Helper, Step, WRONG};
use crate::own::{Own, reach};
use crate::pattern::is_number;
use crate::run::How;

/// Where they are. New ones go into the first one, and those in the second one count too. Indexes of file names, such as locate's, usually skip
/// folders that are called .snapshots.
pub const PLACES: [&str; 2] = ["/.tux-crew/.snapshots", "/.linux-janitor/.snapshots"];
/// Of each kind, in both places together.
const MOST: usize = 5;
/// For those that were made automatically. The newest one always stays.
const DAYS: f64 = 30.0;
const GIB: u64 = 1 << 30;
/// Seconds, for measuring all of them together.
const MEASURING: f64 = 300.0;
const MOST_BYTES: u64 = 50 << 20;
pub const GONE: &str = "That restore point isn't there any more.";

#[derive(Debug, Clone, PartialEq)]
pub struct Point {
    /// Such as 20261224-153000-auto. As text, they are in the order of time.
    pub id: String,
    pub place: &'static str,
}

pub fn is_id(name: &str) -> bool {
    let parts: Vec<&str> = name.split('-').collect();
    matches!(parts[..], [day, time, "auto" | "hand"] if day.len() == 8 && time.len() == 6 && is_number(day, 8) && is_number(time, 6))
}

/// When it was made, in words. id: one that `is_id` knows.
pub fn when(id: &str) -> String {
    let part = |from: usize, to: usize| id.get(from..to).unwrap_or_default();
    format!("{}-{}-{} {}:{}", part(0, 4), part(4, 6), part(6, 8), part(9, 11), part(11, 13))
}

/// The top folder of a subvolume always has this number.
pub fn is_subvolume(folder: &Path) -> bool {
    #[cfg(test)]
    if folder.join("isroot").exists() {
        return true;
    }
    folder.symlink_metadata().is_ok_and(|m| m.is_dir() && m.ino() == 256)
}

impl Point {
    fn folder(&self, pc: &Pc) -> PathBuf {
        pc.path(self.place).join(&self.id)
    }
    pub fn snapshot(&self, pc: &Pc) -> PathBuf {
        self.folder(pc).join("snapshot")
    }
}

/// The oldest first. kind: "auto" or "hand", or "" for both.
pub fn points(pc: &Pc, kind: &str) -> Vec<Point> {
    let mut all = vec![];
    for place in PLACES {
        let folder = pc.path(place);
        if folder.is_symlink() || folder.parent().is_none_or(Path::is_symlink) {
            continue;
        }
        let is_folder = |path: &PathBuf| path.symlink_metadata().is_ok_and(|m| m.is_dir());
        let names = pc.list(place).into_iter().filter(is_folder).filter_map(|p| p.file_name()?.to_str().map(str::to_string));
        all.extend(names.filter(|id| is_id(id) && id.ends_with(kind)).map(|id| Point { id, place }));
    }
    all.sort_by(|a, b| a.id.cmp(&b.id)); // of the same name, the one in the new place stays first
    all
}

pub fn point(pc: &Pc, id: &str) -> Option<Point> {
    points(pc, "").into_iter().find(|p| p.id == id)
}

// ---------- other programs that make snapshots --------------------------------------
// Two at once would hold each other's space and confuse everyone. The app looks for the same things.

/// Is there something in this folder with that word in its name?
fn any_named(pc: &Pc, folder: &str, word: &str) -> bool {
    pc.list(folder).iter().filter_map(|p| p.file_name()?.to_str()).any(|name| !name.starts_with('.') && name.contains(word))
}

/// Does the package manager start it?
fn hooked(pc: &Pc, word: &str) -> bool {
    ["/usr/share/libalpm/hooks", "/etc/pacman.d/hooks", "/etc/apt/apt.conf.d"].iter().any(|folder| any_named(pc, folder, word))
}

/// The value of a line such as NAME="value".
fn setting<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let value = text.lines().find_map(|line| line.trim_start().strip_prefix(name)?.strip_prefix('='))?;
    Some(value.trim_start_matches(['"', '\'']).split(['"', '\'']).next().unwrap_or_default().trim())
}

fn snapper_works(pc: &Pc) -> bool {
    let listed = ["sysconfig", "conf.d", "default"].iter().filter_map(|folder| pc.read(format!("/etc/{folder}/snapper")));
    let listed = listed.filter_map(|text| setting(&text, "SNAPPER_CONFIGS").map(str::to_string)).next();
    let all = || pc.list("/etc/snapper/configs").iter().filter_map(|p| p.file_name()?.to_str().map(str::to_string)).collect();
    let names: Vec<String> = listed.map_or_else(all, |names| names.split_whitespace().map(str::to_string).collect());
    let of_the_system = |name: &String| {
        let file = Path::new("/etc/snapper/configs").join(Path::new(name).file_name()?);
        pc.read(file).filter(|text| setting(text, "SUBVOLUME") == Some("/"))
    };
    let link = pc.path("/etc/systemd/system/timers.target.wants/snapper-timeline.timer");
    names.iter().filter_map(of_the_system).any(|text| {
        hooked(pc, "snapper")
            || hooked(pc, "snap-pac")
            || ["/usr/lib/zypp/plugins/commit", "/etc/dnf/plugins", "/etc/dnf/libdnf5-plugins/actions.d"].iter().any(|f| any_named(pc, f, "snapper"))
            || setting(&text, "TIMELINE_CREATE").is_some_and(|v| v.starts_with("yes"))
                && (link.symlink_metadata().is_ok() || pc.exists("/etc/cron.hourly/snapper"))
    })
}

fn timeshift_works(pc: &Pc) -> bool {
    let text = pc.read("/etc/timeshift/timeshift.json").or_else(|| pc.read("/etc/timeshift.json")).unwrap_or_default();
    let Ok(serde_json::Value::Object(conf)) = serde_json::from_str(&text) else { return false };
    let says = |name: &str| conf.get(name).and_then(|v| v.as_str()).unwrap_or_default();
    if says("backup_device_uuid").is_empty() || says("do_first_run") == "true" {
        return false;
    }
    let by_the_clock = conf.iter().any(|(name, value)| name.starts_with("schedule_") && value.as_str() == Some("true"));
    hooked(pc, "timeshift") || by_the_clock && (pc.have("cron") || pc.have("crond"))
}

pub fn other_snapshots(pc: &Pc) -> Option<&'static str> {
    if pc.have("snapper") && snapper_works(pc) {
        Some("snapper")
    } else if pc.have("timeshift") && timeshift_works(pc) {
        Some("Timeshift")
    } else {
        None
    }
}

// ---------- making one --------------------------------------------------------------

/// A swap file that is in use inside the system's subvolume: then btrfs makes no snapshot of it.
fn swap_file(pc: &Pc) -> Option<PathBuf> {
    let here = pc.path("/").metadata().ok()?.dev();
    let swaps = std::fs::read(pc.path("/proc/swaps")).unwrap_or_default();
    swaps.split(|b| *b == b'\n').find_map(|row| {
        let mut words = row.split(|b| b.is_ascii_whitespace()).filter(|w| !w.is_empty());
        let (path, kind) = (words.next()?, words.next()?);
        let path = PathBuf::from(std::ffi::OsString::from_vec(text::bytes_without_escapes(path)));
        (kind == b"file" && pc.path(&path).metadata().is_ok_and(|m| m.dev() == here)).then_some(path)
    })
}

/// Bytes in few letters, as `numfmt --to=iec` writes them: "2.0G", and always rounded up.
fn iec(bytes: u64) -> String {
    let (mut unit, mut size) = (0, 1u128);
    let bytes = u128::from(bytes);
    while bytes.div_ceil(size) >= 1024 && unit < 6 {
        size *= 1024;
        unit += 1;
    }
    let tenths = (bytes * 10).div_ceil(size);
    match ["", "K", "M", "G", "T", "P", "E"][unit] {
        "" => bytes.to_string(),
        unit if tenths < 100 => format!("{}.{}{unit}", tenths / 10, tenths % 10),
        unit => format!("{}{unit}", bytes.div_ceil(size)),
    }
}

impl Helper {
    /// What df says about the disk of the system, in bytes. None: it gives no answer.
    fn df(&self, what: &str) -> Option<u64> {
        let said = self.ask(&["df", "-B1", &format!("--output={what}"), &self.pc.path("/").to_string_lossy()]);
        said.lines().last().and_then(|line| line.trim().parse().ok()).filter(|_| said.worked())
    }

    /// btrfs only counts what it has written down.
    pub fn write_down(&self) {
        self.ask(&["sync", "-f", &self.pc.path("/").to_string_lossy()]);
    }

    fn free_space(&self) -> Option<u64> {
        self.write_down();
        self.df("avail")
    }

    /// btrfs with these words. The app only gets to see what it says about problems.
    pub fn btrfs(&self, words: &[&str]) -> bool {
        let said = self.ask_how(&[&["btrfs"], words].concat(), How { limit: 1800.0, ..How::default() });
        self.out.lines(String::from_utf8_lossy(&said.errors).lines());
        said.worked()
    }
}

/// Folders without a snapshot, left by a power failure. And when the PC was started from a snapshot, the restore points of before are empty folders
/// in it. Only what is empty goes.
fn tidy(pc: &Pc) {
    for point in points(pc, "") {
        let snapshot = point.snapshot(pc);
        if !snapshot.is_symlink() && !is_subvolume(&snapshot) {
            let _ = std::fs::remove_dir(&snapshot);
        }
        let _ = std::fs::remove_dir(point.folder(pc));
    }
}

/// restore-point <auto|hand>
pub fn restore_point(h: &mut Helper, words: &[&str]) -> Step {
    h.alone()?;
    goback::lasts(h, "restore points")?;
    match words {
        [kind @ ("auto" | "hand")] => make(h, kind),
        _ => h.end(WRONG, "Unknown action."),
    }
}

pub fn make(h: &mut Helper, kind: &str) -> Step {
    let id = create(h, kind, true)?;
    if kind == "auto" {
        let old = too_many(points(&h.pc, kind), &id, &text::date(h.pc.now() - DAYS * 86400.0, "%Y%m%d-%H%M%S"));
        for point in &old {
            let _ = delete(h, point);
        }
    }
    Ok(())
}

/// Makes one and gives its name. clear: older automatic ones may go when the disk is filling up.
pub fn create(h: &mut Helper, kind: &str, clear: bool) -> Result<String, i32> {
    let top = h.pc.path("/");
    let fits = h.have("btrfs") && h.have("df") && h.system_is_btrfs() && is_subvolume(&top) && !files::read_only(&top);
    if !fits || h.pc.exists("/run/ostree-booted") {
        return h.unsupported();
    }
    if let Some(other) = other_snapshots(&h.pc).filter(|_| h.unwatched) {
        // otherwise the app has just looked
        return h.end(ended::MISSING, format!("{other} already makes snapshots here, so no restore point was made."));
    }
    let place = PLACES[0];
    let folder = h.pc.path(place);
    if folder.is_symlink() || folder.parent().is_none_or(Path::is_symlink) {
        return h.end(ended::FAILED, format!("Refused: {place} is a link."));
    }
    if let Some(swap) = swap_file(&h.pc) {
        let swap: String = swap.to_string_lossy().chars().map(|c| if text::is_printable(c) { c } else { '?' }).collect();
        let text = format!("No restore point: btrfs makes no snapshot of the system while the swap file {swap} is in it.");
        return h.end(ended::MISSING, text);
    }
    tidy(&h.pc);
    if kind == "hand" && points(&h.pc, kind).len() >= MOST {
        return h.end(ended::FAILED, format!("There are {MOST} restore points made by hand already. Delete one first."));
    }
    make_room(h, clear)?;
    let made = |h: &Helper| -> io::Result<String> {
        let (above, name) = place.rsplit_once('/').unwrap_or_default();
        Own::made(&h.pc, above)?.made_folder(name)?;
        let id = format!("{}-{kind}", text::date(h.pc.now(), "%Y%m%d-%H%M%S"));
        std::fs::DirBuilder::new().mode(0o700).create(folder.join(&id))?;
        h.write_down();
        if !h.btrfs(&["subvolume", "snapshot", "-r", &top.to_string_lossy(), &folder.join(&id).join("snapshot").to_string_lossy()]) {
            let _ = std::fs::remove_dir(folder.join(&id));
            return Err(io::ErrorKind::Other.into());
        }
        h.write_down();
        Ok(id)
    };
    let Ok(id) = made(h) else { return h.end(ended::FAILED, "No restore point was made.") };
    h.say(format!("Restore point made: {}", when(&id)));
    Ok(id)
}

/// Which automatic ones go now that this one was made. limit: older than this.
fn too_many(all: Vec<Point>, new: &str, limit: &str) -> Vec<Point> {
    // A name later than the new one comes from a clock that was wrong. When it was really made isn't known, so those go first
    let (later, earlier): (Vec<Point>, Vec<Point>) = all.into_iter().filter(|p| p.id != new).partition(|p| *p.id > *new);
    let in_order = [later, earlier].concat();
    let over = in_order.len().saturating_sub(MOST - 1);
    in_order.into_iter().enumerate().filter(|(n, p)| *n < over || *p.id < *limit).map(|(_, p)| p).collect()
}

/// A snapshot takes no space at first, and then keeps everything that is changed or deleted later.
fn make_room(h: &Helper, clear: bool) -> Step {
    let (Some(size), Some(mut free)) = (h.df("size"), h.free_space()) else {
        return h.end(ended::FAILED, "Needs you: no restore point was made, because the PC doesn't say how much room is left on the system disk.");
    };
    let need = (size / 10).clamp(3 * GIB, 20 * GIB);
    let mut old = points(&h.pc, "auto");
    old.pop(); // the newest one stays
    // another system has a snapshot of its own of each, so nothing would become free
    let alone = state(&h.pc) == State::Plain;
    if clear && alone && free < need && !old.is_empty() {
        h.say("The disk is filling up, so older automatic restore points are deleted first.");
        for point in &old {
            let _ = delete(h, point);
        }
        // the kernel frees the space in the background, and counts it as free only after writing that down
        h.write_down();
        h.ask_how(&["btrfs", "subvolume", "sync", &h.pc.path("/").to_string_lossy()], How { limit: 120.0, ..How::default() });
        free = h.free_space().unwrap_or(0);
    }
    if free < need {
        let mut text =
            format!("Needs you: no restore point was made, because the system disk has only {} free and it needs {}", iec(free), iec(need));
        if !alone {
            text += ". The other system that is kept takes space, too. It can be deleted under Restore points.";
        }
        return h.end(ended::FAILED, text);
    }
    Ok(())
}

// ---------- deleting one ------------------------------------------------------------

/// Only a folder with our kind of name, in one of our places, that holds nothing but a snapshot.
fn delete(h: &Helper, point: &Point) -> Step {
    h.spare(&[Path::new(point.place).join(&point.id).as_path()])?;
    let (folder, snapshot) = (point.folder(&h.pc), point.snapshot(&h.pc));
    let deleted = match snapshot.symlink_metadata() {
        Err(_) => true,
        Ok(about) if about.is_symlink() => false,
        Ok(_) if is_subvolume(&snapshot) && !h.btrfs(&["subvolume", "delete", &snapshot.to_string_lossy()]) => false,
        Ok(_) => snapshot.symlink_metadata().is_err() || std::fs::remove_dir(&snapshot).is_ok(), // not a snapshot: only if it is empty
    };
    if !deleted || std::fs::remove_dir(&folder).is_err() {
        return h.end(ended::FAILED, format!("The restore point of {} couldn't be deleted.", when(&point.id)));
    }
    h.say(format!("Restore point deleted: {}", when(&point.id)));
    let place = h.pc.path(point.place);
    // only once they are empty
    if std::fs::remove_dir(&place).is_ok() {
        let _ = place.parent().map(std::fs::remove_dir);
    }
    Ok(())
}

/// restore-delete <id>
pub fn restore_delete(h: &mut Helper, words: &[&str]) -> Step {
    goback::lasts(h, "restore points")?;
    let found = match words {
        [id] => point(&h.pc, id),
        _ => None,
    };
    match found {
        Some(point) => delete(h, &point),
        None => h.end(ended::FAILED, GONE),
    }
}

// ---------- looking into one --------------------------------------------------------

/// The restore point and the path that <id> <path in base64> mean.
fn asked(h: &Helper, words: &[&str]) -> Result<(PathBuf, PathBuf), i32> {
    let (id, path) = match words {
        [id, path] => (*id, base64::decode(path)),
        [id] => (*id, None),
        _ => return h.end(WRONG, "Refused: that isn't a path."),
    };
    let Some(snapshot) = point(&h.pc, id).map(|p| p.snapshot(&h.pc)).filter(|s| s.symlink_metadata().is_ok_and(|m| m.is_dir())) else {
        return h.end(ended::FAILED, GONE);
    };
    let sound = |p: &Vec<u8>| p.starts_with(b"/") && !p.contains(&b'\n') && !p.contains(&0) && !p.split(|b| *b == b'/').any(|part| part == b"..");
    match path.filter(sound) {
        Some(path) => Ok((snapshot, PathBuf::from(std::ffi::OsString::from_vec(path)))),
        None => h.end(WRONG, "Refused: that isn't a path."),
    }
}

/// Type, size, time, rights and name of each thing in a folder, with a zero byte behind each: as `find -printf '%y %s %T@ %m %f\0'` writes it.
fn rows(top: &Path, way: &Path) -> io::Result<Vec<u8>> {
    let folder = reach(top, way, true)?;
    let mut all = vec![];
    let flags = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC;
    for entry in nix::dir::Dir::openat(&folder, ".", flags, Mode::empty())?.iter().flatten() {
        let name = entry.file_name();
        let Ok(about) = fstatat(&folder, name, AtFlags::AT_SYMLINK_NOFOLLOW) else { continue };
        if [&b"."[..], b".."].contains(&name.to_bytes()) {
            continue;
        }
        let kind = match SFlag::from_bits_truncate(about.st_mode & SFlag::S_IFMT.bits()) {
            SFlag::S_IFREG => 'f',
            SFlag::S_IFDIR => 'd',
            SFlag::S_IFLNK => 'l',
            SFlag::S_IFIFO => 'p',
            SFlag::S_IFSOCK => 's',
            SFlag::S_IFBLK => 'b',
            _ => 'c',
        };
        let (time, rest) = (about.st_mtime, about.st_mtime_nsec);
        all.extend(format!("{kind} {} {time}.{rest:09}0 {:o} ", about.st_size, about.st_mode & 0o7777).bytes());
        all.extend(name.to_bytes_with_nul());
    }
    Ok(all)
}

impl Helper {
    fn say_coded(&self, bytes: &[u8]) {
        let text = base64::encode(bytes);
        self.out.lines(text.as_bytes().chunks(4000));
    }
}

/// restore-list <id> <path in base64>: what is in a folder, then and now.
pub fn restore_list(h: &mut Helper, words: &[&str]) -> Step {
    let (snapshot, path) = asked(h, words)?;
    let then = match rows(&snapshot, &path) {
        Ok(then) => then,
        Err(_) if reach(&snapshot, &path, false).is_ok() => return h.end(ended::FAILED, "That isn't a folder."),
        Err(_) => return h.end(ended::FAILED, "That is a link, or it isn't in the restore point."),
    };
    h.say("then");
    h.say_coded(&then);
    h.say("now");
    h.say_coded(&rows(&h.pc.path("/"), &path).unwrap_or_default()); // it can be gone
    Ok(())
}

/// restore-file <id> <path in base64>: what is in a file. The app writes the copy itself, with the user's own rights.
pub fn restore_file(h: &mut Helper, words: &[&str]) -> Step {
    let (snapshot, path) = asked(h, words)?;
    let file = match reach(&snapshot, &path, false) {
        Ok(file) => std::fs::File::from(file),
        Err(e) if e.kind() == io::ErrorKind::InvalidInput => return h.end(ended::FAILED, "Only normal files can be copied."),
        Err(_) => return h.end(ended::FAILED, "That is a link, or it isn't in the restore point."),
    };
    if !fstat(&file).is_ok_and(|about| about.st_mode & SFlag::S_IFMT.bits() == SFlag::S_IFREG.bits()) {
        return h.end(ended::FAILED, "Only normal files can be copied.");
    }
    let mut all = vec![];
    match file.take(MOST_BYTES + 1).read_to_end(&mut all) {
        Ok(size) if size as u64 > MOST_BYTES => h.end(ended::FAILED, "The file is larger than 50 MB."),
        Ok(_) => {
            h.say_coded(&all);
            Ok(())
        }
        Err(e) => h.end(ended::FAILED, text::reason(&e)),
    }
}

/// What would become free if one were deleted: data that is nowhere else.
pub fn restore_sizes(h: &mut Helper, _: &[&str]) -> Step {
    sizes(h, MEASURING)
}

fn sizes(h: &Helper, limit: f64) -> Step {
    let end = Instant::now() + Duration::from_secs_f64(limit);
    for point in points(&h.pc, "") {
        let left = end.saturating_duration_since(Instant::now()).as_secs_f64();
        if left < 0.1 {
            break;
        }
        let snapshot = point.snapshot(&h.pc);
        let said = h.ask_how(&["btrfs", "filesystem", "du", "-s", "--raw", &snapshot.to_string_lossy()], How { limit: left, ..How::default() });
        if let Some(used) = said.lines().get(1).and_then(|row| row.split_whitespace().nth(1)).filter(|n| is_number(n, 20)) {
            h.say(format!("{} {used}", point.id));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::Never;
    use crate::testing::{Bench, words};

    const AUTO: &str = "20200101-000000-auto";

    /// The disk of the system is btrfs, with this much room in GiB. A snapshot is a folder with the file "isroot" in it.
    fn bench(free: u64, size: u64) -> Bench {
        let b = Bench::new();
        b.pc.put("/proc/self/mountinfo", "22 1 0:21 /root / rw - btrfs /dev/sda1 rw\n");
        b.pc.put("/isroot", "");
        b.tells(&["sync"]);
        b.program("df", &format!("echo x; case \"$*\" in *size*) echo ' {}' ;; *) echo {} ;; esac", size * GIB, free * GIB));
        b.program(
            "btrfs",
            &format!(
                "case \"$1 $2\" in 'subvolume snapshot') /bin/mkdir \"$5\" && : >\"$5/isroot\" ;; \
                 'subvolume delete') case \"$3\" in {}/.*/snapshot) /bin/rm -r \"$3\" ;; esac ;; 'filesystem du') echo Total; echo \"9 5000 $5\" ;; esac",
                b.pc.path("/").display().to_string().trim_end_matches('/')
            ),
        );
        b
    }

    fn put(b: &Bench, place: usize, names: &[&str]) {
        names.iter().for_each(|name| drop(b.pc.put(&format!("{}/{name}/snapshot/isroot", PLACES[place]), "")));
    }

    fn left(b: &Bench, place: usize) -> Vec<String> {
        b.pc.list(PLACES[place]).iter().map(|p| p.file_name().unwrap().to_str().unwrap().to_string()).collect()
    }

    #[test]
    fn a_disk_that_doesnt_say_how_full_it_is() {
        let b = bench(100, 500);
        put(&b, 0, &[AUTO, "20200102-000000-auto", "20200103-000000-auto"]);
        b.program("df", "echo 'df: no answer' >&2; exit 1");
        assert_eq!(b.helper().act("restore-point auto"), Err(ended::FAILED));
        assert!(b.said().contains("how much room is left"));
        assert_eq!(left(&b, 0).len(), 3);
    }

    fn day(ago: f64) -> String {
        text::date(text::now() - ago * 86400.0, "%Y%m%d-000000-auto")
    }

    #[test]
    fn sizes_as_numfmt_writes_them() {
        for (bytes, want) in [
            (0, "0"),
            (1023, "1023"),
            (1024, "1.0K"),
            (1025, "1.1K"),
            (10239, "10K"),
            (10241, "11K"),
            (1048575, "1.0M"),
            (2 * GIB, "2.0G"),
            (20 * GIB, "20G"),
            (99999999999, "94G"),
        ] {
            assert_eq!(iec(bytes), want);
        }
        assert_eq!(iec(u64::MAX), "16E");
    }

    #[test]
    fn names() {
        assert!(is_id(AUTO) && is_id("20200101-000000-hand"));
        for bad in ["", "..", "20200101-000000", "20200101-000000-autO", "20200101-000000-auto-", "2020010-0000000-auto", "20200101-00000x-auto"] {
            assert!(!is_id(bad), "{bad}");
        }
    }

    #[test]
    fn one_is_made() {
        for kind in ["auto", "hand"] {
            let b = bench(100, 1000);
            assert_eq!(b.helper().act(&format!("restore-point {kind}")), Ok(()));
            let [name] = &left(&b, 0)[..] else { panic!("one") };
            assert_eq!(b.said(), format!("Restore point made: {}\n", when(name)));
            assert!(is_id(name) && name.ends_with(kind));
            let mode = |path: &str| b.pc.path(path).metadata().unwrap().mode() & 0o777;
            assert_eq!((mode(&format!("{}/{name}", PLACES[0])), mode(PLACES[0]), mode("/.tux-crew")), (0o700, 0o755, 0o755));
            assert!(!b.pc.exists(PLACES[1]));
        }
    }

    #[test]
    fn where_it_is_not_possible() {
        let b = bench(100, 1000);
        let mut h = b.helper();
        for words in ["restore-point", "restore-point x", "restore-point auto hand", "restore-point auto;id"] {
            assert_eq!((h.act(words), b.said()), (Err(WRONG), "Unknown action.\n".into()));
        }
        b.pc.put("/run/ostree-booted", "");
        assert_eq!(h.act("restore-point auto"), Err(ended::MISSING));
        std::fs::remove_file(b.pc.path("/run/ostree-booted")).unwrap();
        std::fs::remove_file(b.pc.path("/isroot")).unwrap();
        assert_eq!(h.act("restore-point auto"), Err(ended::MISSING));
        b.pc.put("/isroot", "");
        b.pc.put("/proc/self/mountinfo", "22 1 0:21 / / rw - ext4 /dev/sda1 rw\n");
        assert_eq!(h.act("restore-point auto"), Err(ended::MISSING));
        let b = bench(100, 1000);
        b.link("/.tux-crew", b.pc.path("/home"));
        assert_eq!(b.helper().act("restore-point auto"), Err(ended::FAILED));
        assert_eq!(b.said(), "Refused: /.tux-crew/.snapshots is a link.\n");
    }

    #[test]
    fn a_full_disk() {
        let b = bench(19, 1000);
        assert_eq!(b.helper().act("restore-point auto"), Err(ended::FAILED));
        assert_eq!(b.said(), "Needs you: no restore point was made, because the system disk has only 19G free and it needs 20G\n");
        assert!(!b.pc.exists("/.tux-crew"));
        assert_eq!(bench(4, 30).helper().act("restore-point auto"), Ok(()));
        // old automatic ones go first, from both places, but never the newest one and never one that was made by hand
        let b = bench(2, 30);
        put(&b, 1, &[AUTO, "20200102-000000-auto", "20200103-000000-hand"]);
        put(&b, 0, &["20200104-000000-auto", "20200105-000000-auto"]);
        assert_eq!(b.helper().act("restore-point auto"), Err(ended::FAILED));
        assert_eq!((left(&b, 1), left(&b, 0)), (vec!["20200103-000000-hand".to_string()], vec!["20200105-000000-auto".to_string()]));
        assert!(
            b.said().starts_with("The disk is filling up, so older automatic restore points are deleted first.\nRestore point deleted: 2020-01-01")
        );
    }

    /// The other system has a snapshot of its own of each, so nothing would become free.
    #[test]
    fn a_full_disk_with_two_systems() {
        let b = bench(2, 30);
        put(&b, 0, &["20200104-000000-auto", "20200105-000000-auto"]);
        b.pc.put(crew_base::goback::MARK, "kept=root.before-20261226-013000\nboot=b0\n");
        assert_eq!(b.helper().act("restore-point auto"), Err(ended::FAILED));
        assert_eq!(left(&b, 0).len(), 2);
        assert!(b.said().ends_with("The other system that is kept takes space, too. It can be deleted under Restore points.\n"));
    }

    #[test]
    fn only_a_few_are_kept_in_both_places_together() {
        let b = bench(100, 1000);
        let days: Vec<String> = (1..8).map(|n| day(f64::from(n))).collect();
        put(&b, 1, &[&days[6], &days[5], &days[4], &days[2], "20200101-000000-hand"]);
        put(&b, 0, &[&days[3], &days[1], &days[0]]);
        assert_eq!(b.helper().act("restore-point auto"), Ok(()));
        assert_eq!(left(&b, 1), ["20200101-000000-hand".to_string(), days[2].clone()]);
        assert_eq!(left(&b, 0)[..3], [days[3].clone(), days[1].clone(), days[0].clone()]);
        assert_eq!(left(&b, 0).len(), 4);
    }

    #[test]
    fn old_ones_go() {
        let b = bench(100, 1000);
        put(&b, 0, &[AUTO, "20200101-000000-hand"]);
        put(&b, 1, &["20200102-000000-auto"]);
        assert_eq!(b.helper().act("restore-point auto"), Ok(()));
        assert!(left(&b, 0).len() == 2 && left(&b, 0)[0] == "20200101-000000-hand");
        assert!(!b.pc.exists("/.linux-janitor")); // it was the last one there
    }

    #[test]
    fn a_wrong_clock() {
        // names from the future don't push out the one that was just made
        let b = bench(100, 1000);
        put(&b, 0, &["20900101-000000-auto", "20900102-000000-auto", "20900103-000000-auto"]);
        put(&b, 1, &["20900104-000000-auto", "20900105-000000-auto"]);
        assert_eq!(b.helper().act("restore-point auto"), Ok(()));
        assert!(left(&b, 0)[0] < "2090".into());
        assert_eq!(left(&b, 0).len() + left(&b, 1).len(), 5);
    }

    #[test]
    fn one_made_by_hand_never_deletes_another() {
        let b = bench(100, 1000);
        put(&b, 0, &["20200101-000000-hand", "20200102-000000-hand"]);
        put(&b, 1, &["20200103-000000-hand", "20200104-000000-hand", "20200105-000000-hand", AUTO]);
        assert_eq!(b.helper().act("restore-point hand"), Err(ended::FAILED));
        assert_eq!(b.said(), "There are 5 restore points made by hand already. Delete one first.\n");
        assert_eq!(left(&b, 0).len() + left(&b, 1).len(), 6);
    }

    #[test]
    fn empty_folders_after_a_way_back() {
        // when the PC was started from a snapshot, the snapshots in it are empty folders
        let b = bench(100, 1000);
        for n in 1..6 {
            std::fs::create_dir_all(b.pc.path(format!("{}/2020010{n}-000000-hand/snapshot", PLACES[n % 2]))).unwrap();
        }
        let mut h = b.helper();
        assert_eq!(h.act("restore-delete 20200101-000000-hand"), Ok(()));
        assert_eq!(h.act("restore-point hand"), Ok(()));
        assert_eq!((left(&b, 0).len(), left(&b, 1).len()), (1, 0));
    }

    #[test]
    fn a_swap_file_in_the_way() {
        let b = bench(100, 1000);
        b.pc.put("/my swap", "");
        b.pc.put("/proc/swaps", "Filename Type Size Used Priority\n/dev/zram0 partition 1 0 100\n/my\\040swap file 1 0 -2\n");
        assert_eq!(b.helper().act("restore-point auto"), Err(ended::MISSING));
        assert_eq!(b.said(), "No restore point: btrfs makes no snapshot of the system while the swap file /my swap is in it.\n");
    }

    #[test]
    fn when_btrfs_says_no() {
        let b = bench(100, 1000);
        b.program("btrfs", "echo 'ERROR: no' >&2; exit 1");
        assert_eq!(b.helper().act("restore-point auto"), Err(ended::FAILED));
        assert_eq!((b.said(), left(&b, 0).len()), ("ERROR: no\nNo restore point was made.\n".into(), 0));
    }

    #[test]
    fn another_tool_is_left_alone() {
        let b = bench(100, 1000);
        b.tells(&["snapper"]);
        b.pc.put("/etc/snapper/configs/root", "SUBVOLUME=\"/\"\nTIMELINE_CREATE=\"yes\"\n");
        b.pc.put("/etc/cron.hourly/snapper", "");
        let mut h = b.helper();
        h.unwatched = true;
        assert_eq!(
            (make(&mut h, "auto"), b.said()),
            (Err(ended::MISSING), "snapper already makes snapshots here, so no restore point was made.\n".into())
        );
        h.unwatched = false; // the app has decided
        assert_eq!(make(&mut h, "auto"), Ok(()));
    }

    #[test]
    fn which_tools_really_make_snapshots() {
        let config = "SUBVOLUME=\"/\"\nTIMELINE_CREATE=\"yes\"\n";
        let (no, home) = (&config.replace("yes", "no")[..], &config.replace("\"/\"", "\"/home\"")[..]);
        let listed = "SNAPPER_CONFIGS=\"root\"\n";
        let (timer, conf, all) =
            ("etc/systemd/system/timers.target.wants/snapper-timeline.timer", "etc/snapper/configs/root", "etc/sysconfig/snapper");
        let json = "etc/timeshift/timeshift.json";
        let cases: &[(Option<&str>, &[(&str, &str)])] = &[
            (None, &[]),
            (None, &[(conf, config), (all, listed)]),
            (Some("snapper"), &[(conf, config), (all, listed), (timer, "")]),
            (Some("snapper"), &[(conf, config), (timer, "")]),
            (None, &[(conf, config), (all, "SNAPPER_CONFIGS=\"\"\n"), (timer, "")]),
            (None, &[(conf, no), (timer, "")]),
            (None, &[(conf, home), (timer, "")]),
            (Some("snapper"), &[(conf, no), ("etc/apt/apt.conf.d/80snapper", "")]),
            (Some("snapper"), &[(conf, config), ("etc/cron.hourly/snapper", "")]),
            (Some("Timeshift"), &[(json, "{\"backup_device_uuid\" : \"1\", \"schedule_daily\" : \"true\"}")]),
            (None, &[(json, "{\"backup_device_uuid\" : \"1\", \"schedule_daily\" : \"false\"}")]),
            (None, &[(json, "{\"backup_device_uuid\" : \"\", \"schedule_daily\" : \"true\"}")]),
            (None, &[(json, "{\"backup_device_uuid\" : \"1\", \"schedule_daily\" : \"true\", \"do_first_run\" : \"true\"}")]),
            (Some("Timeshift"), &[(json, "{\"backup_device_uuid\" : \"1\"}"), ("etc/pacman.d/hooks/50-timeshift.hook", "")]),
            (None, &[("etc/apt/apt.conf.d/80timeshift", "")]),
        ];
        for (want, files) in cases {
            let b = Bench::new();
            b.tells(&["snapper", "timeshift", "crond"]);
            files.iter().for_each(|(name, text)| drop(b.pc.put(name, text)));
            assert_eq!(other_snapshots(&b.pc), *want, "{files:?}");
        }
    }

    #[test]
    fn nothing_else_is_deleted() {
        let b = bench(100, 1000);
        put(&b, 0, &[AUTO]);
        b.pc.put("/.tux-crew/.snapshots/20200102-000000-auto/snapshot/x/y", ""); // a normal folder, no snapshot
        b.pc.put("/precious/snapshot/isroot", "");
        b.link("/.tux-crew/.snapshots/20200103-000000-auto", b.pc.path("/precious"));
        b.link("/.tux-crew/.snapshots/20200104-000000-auto/snapshot", b.pc.path("/precious/snapshot"));
        let mut h = b.helper();
        for bad in [
            "",
            "..",
            "20200101-000000-auto/..",
            "20200102-000000-auto",
            "20200103-000000-auto",
            "20200104-000000-auto",
            "*",
            "20200101-000000-auto extra",
            "20200109-000000-auto",
        ] {
            assert_eq!(h.act(&format!("restore-delete {bad}")), Err(ended::FAILED), "{bad}");
            assert!(!b.said().contains("Restore point deleted"));
        }
        assert!(b.pc.exists("/precious/snapshot/isroot") && b.pc.exists("/.tux-crew/.snapshots/20200102-000000-auto/snapshot/x/y"));
        assert_eq!((h.act(&format!("restore-delete {AUTO}")), b.said()), (Ok(()), "Restore point deleted: 2020-01-01 00:00\n".into()));
        assert_eq!(left(&b, 0), ["20200102-000000-auto", "20200103-000000-auto", "20200104-000000-auto"]);
    }

    #[test]
    fn the_never_touch_list_counts_here_too() {
        let b = bench(100, 1000);
        put(&b, 1, &[AUTO]);
        let mut h = b.helper();
        h.never = None;
        assert_eq!(h.act(&format!("restore-delete {AUTO}")), Err(ended::KEPT));
        h.never = Never::read(&words(&["f/.linux-janitor"]));
        assert_eq!(h.act(&format!("restore-delete {AUTO}")), Err(ended::KEPT));
        assert_eq!(h.act("restore-point auto"), Ok(()));
        assert_eq!(left(&b, 1), [AUTO]);
        h.never = Never::read(&words(&["f/home/alex"]));
        assert_eq!((h.act(&format!("restore-delete {AUTO}")), b.pc.exists("/.linux-janitor")), (Ok(()), false));
    }

    #[test]
    fn measuring_ends() {
        let b = bench(100, 1000);
        put(&b, 0, &["20200102-000000-hand"]);
        put(&b, 1, &[AUTO]);
        let mut h = b.helper();
        assert_eq!((h.act("restore-sizes"), b.said()), (Ok(()), format!("{AUTO} 5000\n20200102-000000-hand 5000\n")));
        assert_eq!((sizes(&h, 0.0), b.said()), (Ok(()), "".into()));
    }

    /// What the app makes out of the two lists.
    fn lists(said: &str) -> [Vec<String>; 2] {
        let (then, now) = said.strip_prefix("then\n").unwrap().split_once("now\n").unwrap();
        [then, now].map(|part| {
            let bytes = base64::decode(&part.replace('\n', "")).unwrap();
            let mut rows: Vec<String> =
                bytes.split(|b| *b == 0).filter(|row| !row.is_empty()).map(|row| String::from_utf8_lossy(row).into_owned()).collect();
            rows.sort_unstable_by_key(|row| row.splitn(5, ' ').last().unwrap_or_default().to_string());
            rows
        })
    }

    #[test]
    fn reading_stays_inside() {
        for place in PLACES {
            let b = bench(100, 1000);
            let inside = |path: &str| format!("{place}/{AUTO}/snapshot{path}");
            let file = b.pc.put(&inside("/etc/a b/file"), "old");
            b.pc.put("/secret", "no");
            b.link(&inside("/etc/link"), b.pc.path("/"));
            b.link(&inside("/etc/flink"), b.pc.path("/secret"));
            b.pc.put("/etc/a b", "a file now");
            let mut h = b.helper();
            let mut ask = |what: &str, path: &str| (h.act(&format!("{what} {AUTO} {}", base64::encode(path.as_bytes()))), b.said());
            assert_eq!(ask("restore-file", "/etc/a b/file"), (Ok(()), format!("{}\n", base64::encode(b"old"))));
            assert_eq!(ask("restore-file", "/etc//./a b/file").0, Ok(()));
            for path in [
                "/etc/link/secret",
                "/etc/flink",
                "/etc/../../../../secret",
                "etc/a b/file",
                "",
                "/etc/a b",
                "/etc/no",
                "/..",
                "/",
                "/etc/a b/file\n",
                "/etc/a b/file/x",
            ] {
                let (end, said) = ask("restore-file", path);
                assert!(end.is_err() && !said.contains(&base64::encode(b"no")), "{path}: {said}");
            }
            assert_eq!(ask("restore-file", "/etc/flink").1, "That is a link, or it isn't in the restore point.\n");
            assert_eq!(ask("restore-file", "/etc").1, "Only normal files can be copied.\n");
            assert_eq!(ask("restore-list", "/etc/a b/file").1, "That isn't a folder.\n");
            assert!(ask("restore-list", "/etc/link").0.is_err());

            let [then, now] = lists(&ask("restore-list", "/etc").1);
            let names =
                |rows: &[String]| rows.iter().map(|row| (row[..1].to_string(), row.splitn(5, ' ').last().unwrap().to_string())).collect::<Vec<_>>();
            let pair = |kind: &str, name: &str| (kind.to_string(), name.to_string());
            assert_eq!(names(&then), [pair("d", "a b"), pair("l", "flink"), pair("l", "link")]);
            assert_eq!(names(&now), [pair("f", "a b")]);
            let about = file.metadata().unwrap();
            let [then, now] = lists(&ask("restore-list", "/etc/a b").1);
            let time = format!("{}.{:09}0", about.mtime(), about.mtime_nsec());
            assert_eq!((then, now.len()), (vec![format!("f 3 {time} {:o} file", about.mode() & 0o7777)], 0)); // it is no folder any more
            let [then, now] = lists(&ask("restore-list", "/").1);
            assert!(names(&then).contains(&pair("d", "etc")) && names(&now).contains(&pair("f", "secret")));
            for words in ["", AUTO, "x Lw==", "20200101-000000-hand Lw==", &format!("{AUTO} Lw"), &format!("{AUTO} Lw== Lw==")] {
                assert!(h.act(&format!("restore-list {words}")).is_err(), "{words}");
            }
        }
    }

    #[test]
    fn long_lists_and_large_files() {
        let b = bench(100, 1000);
        put(&b, 0, &[AUTO]);
        let folder = format!("{}/{AUTO}/snapshot/many", PLACES[0]);
        (0..300).for_each(|n| drop(b.pc.put(&format!("{folder}/a file with a long name {n}"), "")));
        let mut h = b.helper();
        assert_eq!(h.act(&format!("restore-list {AUTO} {}", base64::encode(b"/many"))), Ok(()));
        let said = b.said();
        assert!(said.lines().all(|line| line.len() <= 4000) && said.lines().count() > 4);
        assert_eq!(lists(&said)[0].len(), 300);
        std::fs::File::create(b.pc.path(format!("{folder}/large"))).unwrap().set_len(MOST_BYTES + 1).unwrap();
        assert_eq!(h.act(&format!("restore-file {AUTO} {}", base64::encode(b"/many/large"))), Err(ended::FAILED));
        assert_eq!(b.said(), "The file is larger than 50 MB.\n");
    }
}
