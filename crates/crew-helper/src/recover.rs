// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Finds deleted files with PhotoRec and lost partitions with TestDisk. Both read what anybody may have written to a drive, and PhotoRec writes into
//! a folder of the user. So they run as the user, and all they get of the PC's drives is a way to read this one. Neither can change it.

use std::cell::Cell;
use std::fs::{File, Permissions};
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use crew_base::disk::{self, Disk, Readable};
use crew_base::pc::{Pc, in_folder};
use crew_base::recover::{DEEP, FREE, Found, QUICK, WHOLE, found, wishes};
use crew_base::text::{human, reason};
use crew_base::typed::Said as Typed;
use crew_base::{base64, ended, files};
use nix::fcntl::OFlag;
use nix::sys::signal::Signal;
use nix::sys::stat::{Mode, SFlag, makedev, mknod};
use nix::unistd::{Gid, chown};

use crate::board::{Board, HIGH, WIDE, follow};
use crate::erase::{emptied, settle, waits};
use crate::gpt;
use crate::helper::{CHANGED, Helper, Step, WRONG};
use crate::out::name_of;
use crate::own::Own;
use crate::rescue::as_user;
use crate::run::{How, end_group, start};
use crate::sources::{ROOM, done};
use crate::sticks::group_of;

const OTHER: &str = "Another drive is in its place now, so nothing was done. Rescan first.";
pub const NOBODY_KNOWS: &str = "Refused: it isn't known which drive this folder is on. Take one on another drive, such as a USB stick.";
/// The folder below /var/lib/tux-crew for the tables of partitions from before a change.
const TABLES: &str = "tables";
/// TestDisk tells about each place that can't be read, and the results are at the end.
const END_OF_LOG: u64 = 4 << 20;
/// A good search writes much less. The log is in memory, and a drive that can hardly be read would fill it.
const LONGEST_LOG: u64 = 100 << 20;
/// A table of partitions has its places in the first and in the last megabyte of a drive.
const MB: u64 = 1 << 20;
/// What a table of the kind GPT needs behind the last partition, next to one sector: the list of all partitions once more.
const END_OF_TABLE: u64 = 16 << 10;
const STRANGE: &str = "Refused: the app doesn't know this kind of table.";
const UNREADABLE: &str =
    "Refused: what stands at the place of the table can't be read now. If the drive is failing, first copy it with “Rescue its data…”.";
/// How many of the places that can't be put back are named.
const NAMED: usize = 20;

/// A device file with which one drive can only be read, in a folder of a group in which there is nobody else. So no other program of the user can
/// use it, and none can look into the one that does: the kernel compares the groups, too.
struct Door {
    folder: PathBuf,
    path: PathBuf,
    /// For the files of the program that nobody else should reach.
    desk: PathBuf,
    group: u32,
}

impl Door {
    fn made(h: &Helper, drive: &Readable) -> std::io::Result<Door> {
        let me = std::process::id();
        let (folder, desk) = (h.pc.path(format!("/dev/tux-crew-{me}")), h.pc.path(format!("/run/tux-crew-{me}")));
        // far away from all groups that a system gives out
        let door = Door { path: folder.join(&drive.name), folder, desk, group: 3_000_000_000 + me };
        let ours = !h.pc.made_up();
        for (place, mode) in [(&door.folder, 0o750), (&door.desk, 0o770)] {
            std::fs::DirBuilder::new().mode(0o700).create(place)?;
            if ours {
                chown(place, None, Some(Gid::from_raw(door.group)))?;
            }
            std::fs::set_permissions(place, Permissions::from_mode(mode))?;
        }
        if ours {
            let numbers = drive.number.split_once(':').and_then(|(major, minor)| Some((major.parse().ok()?, minor.parse().ok()?)));
            let (first, second) = numbers.ok_or(std::io::ErrorKind::InvalidData)?;
            mknod(&door.path, SFlag::S_IFBLK, Mode::empty(), makedev(first, second))?;
            chown(&door.path, None, Some(Gid::from_raw(door.group)))?;
            std::fs::set_permissions(&door.path, Permissions::from_mode(0o440))?;
        } else {
            std::fs::write(&door.path, "")?;
        }
        Ok(door)
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_dir(&self.folder);
        for file in in_folder(&self.desk) {
            let _ = std::fs::remove_file(file);
        }
        let _ = std::fs::remove_dir(&self.desk);
    }
}

/// How a program ended.
struct Drawn {
    code: i32,
    stopped: bool,
    /// Why this helper has ended it.
    cut: Option<Cut>,
    /// What was left on its board.
    rest: Vec<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Cut {
    /// The drive with the found files is almost full.
    Full,
    /// It asks something, and nobody could answer.
    Asks,
    /// The drive isn't there any more.
    Gone,
    /// It has written too much about what can't be read.
    Talks,
}

/// What stands on the board when one of the two waits for a key.
const QUESTIONS: [&str; 6] =
    ["Please select", "no space left", "unable to create", "Cannot create file", "unable to save its session", "seems to be 137GB"];

/// How to run a program that draws.
struct Draws<'a> {
    folder: &'a Path,
    group: Option<u32>,
    /// The beginnings of the lines that say how far it is.
    shows: &'a [&'a str],
    /// Is there a reason to end it?
    cut: &'a dyn Fn() -> Option<Cut>,
    /// It has nothing to finish, so it is ended at once. TestDisk doesn't listen to the first signal.
    at_once: bool,
}

impl Helper {
    /// Runs a program that only draws on a terminal, as the user, and passes on the lines that say how far it is.
    fn draws(&mut self, cmd: &[&str], how: Draws) -> Result<Drawn, i32> {
        let Draws { folder, group, shows, cut, at_once } = how;
        let Some(mut command) = self.command(cmd) else { return Err(ended::MISSING) };
        command.current_dir(folder).process_group(0);
        command.env("TERM", "vt100").env("LINES", HIGH.to_string()).env("COLUMNS", WIDE.to_string()).env("HOME", "/");
        if !self.pc.made_up() {
            if let Some(uid) = self.user {
                command.uid(uid).gid(group.unwrap_or_else(|| group_of(self, uid))); // this also takes away all other groups
            } else if let Some(group) = group {
                command.gid(group);
            }
        }
        self.types_command(cmd);
        let (from, into) = std::io::pipe().map_err(|_| ended::FAILED)?;
        let both = into.try_clone().map_err(|_| ended::FAILED)?;
        let started = start(command.stdout(Stdio::from(into)).stderr(Stdio::from(both)));
        drop(command); // with its end of the pipe
        let mut child = match started {
            Ok(child) => child,
            Err(e) => {
                self.types(Typed::Ended(None));
                return self.end(ended::FAILED, format!("{}: {}", cmd[0], reason(&e)));
            }
        };
        let board = std::sync::Arc::new(Mutex::new(Board::new()));
        let reader = std::thread::spawn({
            let board = board.clone();
            move || follow(from, &board)
        });
        let (mut last, mut why, waited) = (String::new(), None, Cell::new(None));
        let end = |child: &std::process::Child| {
            end_group(child, if at_once { Signal::SIGKILL } else { Signal::SIGINT }); // with SIGINT, it ends well and keeps what it has
            waited.set(Some(0));
        };
        let news = &mut |h: &Helper, child: &std::process::Child| {
            let board = board.lock().unwrap_or_else(|e| e.into_inner());
            let line = shows.iter().filter_map(|text| board.find(text)).collect::<Vec<_>>().join(", ");
            if !line.is_empty() && line != last {
                // the blanks go over what is left of a longer line
                h.out.bytes(format!("\r{line}{}", " ".repeat(last.chars().count().saturating_sub(line.chars().count()))).as_bytes());
                last = line;
            }
            if let Some(rounds) = waited.get() {
                waited.set(Some(rounds + 1));
                if rounds == 40 {
                    end_group(child, Signal::SIGKILL);
                }
            } else {
                why = cut().or_else(|| QUESTIONS.iter().any(|text| board.find(text).is_some()).then_some(Cut::Asks));
                if why.is_some() {
                    end(child);
                }
            }
        };
        let stop = &mut |_: &Helper, child: &std::process::Child, _| {
            end(child);
            true
        };
        let (code, stopped) = self.watch(&mut child, Duration::from_millis(500), news, stop);
        let _ = reader.join();
        if !last.is_empty() {
            self.out.bytes(b"\n");
        }
        let rest = board.lock().unwrap_or_else(|e| e.into_inner()).lines().filter(|line| !line.is_empty()).collect();
        Ok(Drawn { code, stopped, cut: why, rest })
    }
}

fn path(word: &str) -> Option<String> {
    base64::decode(word).and_then(|path| String::from_utf8(path).ok()).filter(|path| Path::new(path).is_absolute())
}

/// recover-files drive <name> <its mark> <where> <groups> <folder, in base64> | recover-files image - <path, in base64> <where> <groups> <folder>
pub fn recover(h: &mut Helper, words: &[&str]) -> Step {
    h.needs(&["photorec"])?;
    if h.user.is_none() && !h.pc.made_up() {
        return h.end(WRONG, "Refused: it isn't known who asks for this.");
    }
    let [what, name, mark, place, groups, folder] = words else { return h.unsupported() };
    let groups: Vec<&str> = groups.split(',').collect();
    let (Some(wishes), true) = (wishes(&groups, *place == FREE), [FREE, WHOLE].contains(place)) else { return h.unsupported() };
    let Some(folder) = path(folder) else { return h.end(WRONG, "Refused: that isn't a folder.") };
    let real = std::fs::canonicalize(h.pc.path(&folder)).map(|real| h.pc.shown(&real));
    let Ok(real) = real else { return h.end(WRONG, format!("Refused: there is no folder {folder}.")) };
    match *what {
        "drive" => {
            let Some(drive) = disk::readable(&h.pc, name) else { return h.end(WRONG, "Refused: there is no drive of that name.") };
            if drive.mark != *mark {
                return h.end(CHANGED, OTHER);
            }
            let Some(to) = disk::drives_of(&h.pc, &real) else { return h.end(WRONG, NOBODY_KNOWS) };
            if to.iter().any(|one| drive.drives.contains(one)) {
                let text = "Refused: this folder is on the same drive. What is written there could go over the very files that you want back.";
                return h.end(WRONG, text);
            }
            let door = done(h, Door::made(h, &drive))?;
            let source = door.path.display().to_string();
            search(h, &source, Some((&drive, door.group)), &wishes, &folder)
        }
        "image" => {
            let Some(image) = path(mark) else { return h.end(WRONG, "Refused: that isn't an image of a drive.") };
            let real = h.pc.path(&image).display().to_string();
            search(h, &real, None, &wishes, &folder)
        }
        _ => h.unsupported(),
    }
}

/// Makes a new folder of the user in another one. Its files belong to the user's own group, whichever one the program has.
fn new_folder(h: &Helper, top: &str) -> std::io::Result<String> {
    let name = format!("{top}/Recovered files {}", crew_base::text::date(h.pc.now(), "%Y-%m-%d"));
    let names = std::iter::once(name.clone()).chain((2..1000).map(|n| format!("{name} ({n})")));
    for name in names {
        let real = h.pc.path(&name);
        match as_user(h, || std::fs::DirBuilder::new().mode(0o700).create(&real)) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
            Ok(()) => {
                let _ = as_user(h, || std::fs::set_permissions(&real, Permissions::from_mode(0o2700))); // some file systems know no such thing
                return Ok(name);
            }
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

/// How much has to stay free on the drive with the found files.
fn spare(total: u64) -> u64 {
    (total / 20).min(1 << 30)
}

/// How many files are in the folders that PhotoRec has made, and how large they are. Folders without any are taken away again.
fn counted(top: &Path) -> (u64, u64) {
    let (mut count, mut size) = (0, 0);
    for folder in in_folder(top).into_iter().filter(|one| one.file_name().is_some_and(|name| name.as_encoded_bytes().starts_with(b"recup_dir."))) {
        let mut here = 0;
        for file in in_folder(&folder) {
            if file.file_name().is_some_and(|name| name != "report.xml") {
                here += 1;
                size += file.symlink_metadata().map_or(0, |about| about.len());
            }
        }
        if here == 0 {
            let _ = std::fs::remove_file(folder.join("report.xml"));
            let _ = std::fs::remove_dir(&folder);
        }
        count += here;
    }
    (count, size)
}

/// Is it still the same one?
fn is_there(pc: &Pc, drive: &Readable) -> bool {
    disk::readable(pc, &drive.name).is_some_and(|now| now.mark == drive.mark)
}

fn search(h: &mut Helper, source: &str, drive: Option<(&Readable, u32)>, wishes: &str, top: &str) -> Step {
    let room = files::room(&h.pc.path(top));
    if room.as_ref().is_ok_and(|room| room.free <= spare(room.total)) {
        return h.end(ended::FAILED, format!("There is almost no room left in {top}."));
    }
    let folder = match new_folder(h, top) {
        Ok(folder) => folder,
        Err(e) => return h.end(ended::FAILED, format!("{top}: {}", reason(&e))),
    };
    let real = h.pc.path(&folder);
    h.say(format!("What is found goes into the folder {folder}"));
    let pc = h.pc.clone();
    let cut = || {
        let full = files::room(&real).is_ok_and(|room| room.free <= spare(room.total));
        let gone = || drive.is_some_and(|(drive, _)| !is_there(&pc, drive));
        full.then_some(Cut::Full).or_else(|| gone().then_some(Cut::Gone))
    };
    let draws = Draws { folder: &real, group: drive.map(|(_, group)| group), shows: &["Pass ", "Estimated time"], cut: &cut, at_once: false };
    let ended = h.draws(&["photorec", "/d", "recup_dir", "/cmd", source, wishes], draws)?;
    let gone = cut() == Some(Cut::Gone); // without the drive, it is through with the rest in no time
    if as_user(h, || std::fs::read_dir(&real)).is_err() {
        return h.end(ended::FAILED, format!("The folder {folder} can't be read any more, so PhotoRec couldn't write into it either."));
    }
    let (left, count, size) = as_user(h, || {
        // it is for going on by hand, and names a drive that isn't there any more. PhotoRec takes it away when it has come to its end
        let left = std::fs::remove_file(real.join("photorec.ses")).is_ok();
        let (count, size) = counted(&real);
        let _ = std::fs::remove_dir(&real); // only if nothing is in it
        (left, count, size)
    });
    let rest = ended.rest.iter().filter(|line| line.contains("error") || line.contains("nable to")).collect::<Vec<_>>();
    h.out.lines(&rest);
    let what = match count {
        0 => "Nothing was found.".to_string(),
        1 => format!("1 file was found, {} large. It is in {folder}", human(size)),
        n => format!("{n} files were found, {} altogether. They are in {folder}", human(size)),
    };
    h.say(what);
    let early = if count > 0 { ended::PARTLY } else { ended::FAILED };
    match (ended.cut, ended.stopped) {
        (Some(Cut::Full), _) => h.end(ended::PARTLY, "The search was ended early, because there is almost no room left for more files."),
        (Some(Cut::Asks), _) => h.end(early, "PhotoRec couldn't go on writing files, so the search was ended early."),
        (_, true) => h.end(ended::STOPPED, "The search was stopped before its end."),
        _ if gone => h.end(early, "The drive isn't there any more, so the search was ended early."),
        _ if ended.code != 0 || left || !rest.is_empty() => h.end(early, "PhotoRec didn't come to its end."),
        _ => Ok(()),
    }
}

/// What a table of partitions says, as sfdisk writes it down. Everything in bytes.
#[derive(Debug, Default, PartialEq)]
struct Table {
    kind: String,
    parts: Vec<(u64, u64, String)>,
}

fn table(dump: &str, sector: u64) -> Table {
    let mut table = Table::default();
    for line in dump.lines() {
        if let Some(kind) = line.strip_prefix("label: ") {
            table.kind = kind.trim().into();
        } else if let Some((_, words)) = line.split_once(" : ") {
            let word = |key: &str| words.split(',').find_map(|word| word.trim().strip_prefix(key)?.strip_prefix('=')).unwrap_or_default().trim();
            let number = |key: &str| word(key).parse::<u64>().ok().and_then(|n| n.checked_mul(sector));
            if let (Some(start), Some(size)) = (number("start"), number("size").filter(|size| *size > 0)) {
                table.parts.push((start, size, word("type").to_lowercase()));
            }
        }
    }
    table
}

fn sector_of(h: &Helper, name: &str) -> u64 {
    h.pc.word(format!("/sys/block/{name}/queue/logical_block_size")).parse().ok().filter(|size: &u64| size.is_power_of_two()).unwrap_or(512)
}

enum Now {
    /// And how sfdisk wrote it down.
    Table(Table, String),
    /// The drive has none that could be read.
    None,
    /// Nobody can tell.
    Unknown,
}

fn table_of(h: &Helper, name: &str) -> Now {
    let said = h.ask(&["sfdisk", "--dump", &format!("/dev/{name}")]);
    let text = said.text();
    let table = table(&text, sector_of(h, name));
    if said.worked() && !table.kind.is_empty() {
        // a single line over all of the drive only says that the real table is of the kind GPT, and that one is damaged
        let is_sign = table.kind == "dos" && !table.parts.is_empty() && table.parts.iter().all(|(_, _, kind)| kind == "ee");
        return if is_sign { Now::None } else { Now::Table(table, text) };
    }
    let is_none = !said.silent() && String::from_utf8_lossy(&said.errors).contains("does not contain a recognized partition table");
    if is_none { Now::None } else { Now::Unknown }
}

/// What there really is at a place of a drive.
#[derive(Default)]
struct There {
    kind: String,
    label: String,
    /// The kind of its table of partitions.
    table: String,
    /// blkid has looked at it.
    sure: bool,
}

fn there(h: &Helper, name: &str, place: Option<(u64, u64)>) -> There {
    let path = format!("/dev/{name}");
    let numbers = place.map(|(start, size)| (start.to_string(), size.to_string()));
    let mut cmd = vec!["blkid", "-p", "-o", "export"];
    if let Some((start, size)) = &numbers {
        cmd.extend(["-O", start, "-S", size]);
    }
    cmd.push(&path);
    let said = h.ask(&cmd);
    let lines = said.lines();
    let word = |key: &str| lines.iter().find_map(|line| line.strip_prefix(key)?.strip_prefix('=')).unwrap_or_default().replace('\\', "");
    There { kind: word("TYPE"), label: word("LABEL"), table: word("PTTYPE"), sure: [0, 2].contains(&said.code) } // 2: nothing that it knows
}

/// For the table, in the way of the kinds GPT and MBR. None: nothing that a partition would be made for.
fn types(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        "ext2" | "ext3" | "ext4" | "xfs" | "btrfs" | "f2fs" | "bcachefs" | "jfs" | "reiserfs" | "nilfs2" => {
            ("0FC63DAF-8483-4772-8E79-3D69D8477DE4", "83")
        }
        "vfat" => ("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7", "c"),
        "ntfs" | "exfat" | "BitLocker" => ("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7", "7"),
        "swap" => ("0657FD6D-A4AB-43C4-84E5-0933C84B4F4F", "82"),
        "crypto_LUKS" => ("CA7D7CCB-63ED-4C53-861C-1742536059CC", "83"),
        "LVM2_member" => ("E6D6D379-F507-44C2-A23C-238F2A3DF928", "8e"),
        "linux_raid_member" => ("A19D880F-05FC-4D3B-A006-743F0F84911E", "fd"),
        _ => return None,
    })
}

fn whole_drive(h: &Helper, name: &str, mark: &str) -> Result<Disk, i32> {
    let Some(disk) = disk::one(&h.pc, name).filter(|disk| disk.whole) else { return h.end(WRONG, "Refused: there is no whole drive of that name.") };
    if disk.mark == mark { Ok(disk) } else { h.end(CHANGED, OTHER) }
}

/// find-partitions <drive> <its mark> <quick or deep>
pub fn find(h: &mut Helper, words: &[&str]) -> Step {
    h.needs(&["testdisk", "sfdisk", "blkid"])?;
    let [name, mark, how @ (QUICK | DEEP)] = *words else { return h.unsupported() };
    whole_drive(h, name, mark)?;
    let Some(drive) = disk::readable(&h.pc, name) else { return h.unsupported() };
    let door = done(h, Door::made(h, &drive))?;
    let source = door.path.display().to_string();
    let wish = if how == DEEP { "analyze,search" } else { "analyze" };
    let desk = door.desk.clone();
    // without the word "write", it would write nothing even if it could
    let (pc, path) = (h.pc.clone(), desk.join("testdisk.log"));
    let cut = || {
        let talks = path.symlink_metadata().is_ok_and(|about| about.len() > LONGEST_LOG);
        talks.then_some(Cut::Talks).or_else(|| (!is_there(&pc, &drive)).then_some(Cut::Gone))
    };
    let draws = Draws { folder: &desk, group: Some(door.group), shows: &["Analyse cylinder"], cut: &cut, at_once: true };
    let ended = h.draws(&["testdisk", "/log", "/debug", "/cmd", &source, wish], draws)?;
    let log = end_of(&path);
    drop(door);
    if ended.stopped {
        return h.end(ended::STOPPED, "The search was stopped before its end, so there is no result.");
    }
    match ended.cut {
        Some(Cut::Gone) => return h.end(ended::FAILED, "The drive isn't there any more, so the search was ended early."),
        Some(Cut::Talks) => {
            let text = "Too much of the drive can't be read, so the search was ended early. First copy it with “Rescue its data…”.";
            return h.end(ended::FAILED, text);
        }
        _ => {}
    }
    let unfinished = |h: &Helper| {
        h.out.lines(&ended.rest);
        h.end(ended::FAILED, "TestDisk didn't come to its end.")
    };
    if ended.code != 0 {
        return unfinished(h);
    }
    let all = match log.map(|log| found(&log)) {
        Ok(Some(all)) => all,
        Ok(None) => return unfinished(h),
        Err(e) => return h.end(ended::FAILED, format!("What TestDisk wrote down can't be read: {}", reason(&e))),
    };
    whole_drive(h, name, mark)?;
    let now = if let Now::Table(table, _) = table_of(h, name) { table } else { Table::default() };
    let fits = |one: &Found| one.size > 0 && one.end() <= drive.size && !now.parts.iter().any(|(start, ..)| *start == one.start);
    let (taken, new): (Vec<Found>, Vec<Found>) =
        all.into_iter().filter(fits).partition(|one| now.parts.iter().any(|(start, size, _)| one.overlaps(*start, *size)));
    let mut real = 0;
    for one in &new {
        let there = there(h, name, Some((one.start, one.size)));
        if types(&there.kind).is_none() {
            continue; // something looks like the start of a partition there, but there is nothing to open
        }
        real += 1;
        h.tell("FOUND", &format!("{} {} {} {}", one.start, one.size, there.kind, base64::encode(there.label.as_bytes())));
        let called = if there.label.is_empty() { String::new() } else { format!(" with the name {}", name_of(Path::new(&there.label))) };
        h.say(format!("Found: {}, {}{called}, {} behind the start of the drive", there.kind, human(one.size), human(one.start)));
    }
    if real == 0 {
        let more = if how == DEEP { "" } else { " The deep search looks everywhere on the drive, and can find more." };
        h.say(format!("No partition was found that isn't in the table.{more}"));
    }
    let taken: Vec<(Found, String)> = taken
        .into_iter()
        .take(200)
        .map(|one| (there(h, name, Some((one.start, one.size))).kind, one))
        .filter_map(|(kind, one)| types(&kind).map(|_| (one, kind)))
        .collect();
    if !taken.is_empty() {
        h.say(
            "At places that belong to another partition now, there also is something that looks like one. It can be from an earlier table, a logical \
             partition that was deleted, or an image in a file. The app can't put these back. TestDisk can, by hand:",
        );
        let lines = taken.iter().take(NAMED);
        let lines = lines.map(|(one, kind)| format!("  {kind}, {}, {} behind the start of the drive", human(one.size), human(one.start)));
        h.out.lines(lines.collect::<Vec<_>>());
        if taken.len() > NAMED {
            h.say(format!("  and {} more", taken.len() - NAMED));
        }
    }
    Ok(())
}

/// The user's program has written this, so it can be anything.
fn end_of(path: &Path) -> std::io::Result<String> {
    use std::io::{Seek, SeekFrom};
    let mut file: File = std::fs::OpenOptions::new().read(true).custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits()).open(path)?;
    let about = file.metadata()?;
    if !about.is_file() {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    file.seek(SeekFrom::Start(about.len().saturating_sub(END_OF_LOG)))?;
    let mut bytes = vec![];
    file.take(END_OF_LOG).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// put-partition-back <drive> <its mark> <start> <size>, both in bytes. What is in the partition isn't touched, only the table gets a new line.
pub fn put_back(h: &mut Helper, words: &[&str]) -> Step {
    h.needs(&["sfdisk", "blkid"])?;
    let [name, mark, start, size] = *words else { return h.unsupported() };
    let (Ok(start), Ok(size)) = (start.parse::<u64>(), size.parse::<u64>()) else { return h.unsupported() };
    let disk = whole_drive(h, name, mark)?;
    let sector = sector_of(h, name);
    let one = Found { start, size, ..Found::default() };
    if size == 0 || start < 34 * sector || one.end() > disk.size || start % sector != 0 || size % sector != 0 {
        return h.end(WRONG, "Refused: no partition can be at that place.");
    }
    let there = there(h, name, Some((start, size)));
    let Some((gpt, mbr)) = types(&there.kind) else {
        return h.end(WRONG, "Refused: there is nothing at that place that a partition could be made for.");
    };
    let before = table_of(h, name);
    let is_gpt = match &before {
        Now::Table(now, _) => {
            if now.parts.iter().any(|(start, size, _)| one.overlaps(*start, *size)) {
                return h.end(WRONG, "Refused: another partition is at that place now.");
            }
            match now.kind.as_str() {
                "gpt" => true,
                "dos" if now.parts.len() < 4 => false,
                "dos" => return h.end(WRONG, "Refused: a table of the kind MBR has only room for four partitions."),
                _ => return h.end(WRONG, STRANGE),
            }
        }
        Now::None => {
            let whole = self::there(h, name, None);
            if !whole.kind.is_empty() {
                return h.end(WRONG, format!("Refused: the drive has no table. All of it is one {}.", whole.kind));
            }
            if !["", "PMBR"].contains(&whole.table.as_str()) {
                return h.end(WRONG, STRANGE);
            }
            if !whole.sure {
                return h.end(WRONG, UNREADABLE);
            }
            // an MBR can't say more than 2 TB, and the other kind needs room for itself at both ends
            start >= MB && one.end() + END_OF_TABLE + sector <= disk.size
                || both_ends(h, name, disk.size).is_ok_and(|(_, last)| in_copy(&last, disk.size, sector, &one).is_some())
        }
        Now::Unknown => return h.end(WRONG, UNREADABLE),
    };
    if !is_gpt && one.end() / sector > u64::from(u32::MAX) {
        return h.end(WRONG, "Refused: this place is too far behind the start of the drive for a table of the kind MBR.");
    }
    emptied(h, name, mark)?;
    let line = format!("start={}, size={}, type={}\n", start / sector, size / sector, if is_gpt { gpt } else { mbr });
    let mut cmd = vec!["sfdisk", "--wipe", "never", "--wipe-partitions", "never"];
    let mut size = size;
    let input = if let Now::Table(_, dump) = &before {
        let file = saved(h, &[(format!("{name}-{}.txt", moment(h)), dump.as_bytes())])?;
        h.say(format!("The table as it is now was saved as {}", file[0]));
        cmd.push("--append");
        line
    } else {
        let Ok((first, last)) = both_ends(h, name, disk.size) else { return h.end(WRONG, UNREADABLE) };
        let now = moment(h);
        let files = saved(h, &[(format!("{name}-{now}-start.img"), &first), (format!("{name}-{now}-end.img"), &last)])?;
        h.say(format!("The first and the last megabyte of the drive were saved as {} and {}", files[0], files[1]));
        if let Some((copy, whole)) = in_copy(&last, disk.size, sector, &one) {
            size = whole;
            h.say("The second copy of the table at the end of the drive has this partition, too. So the whole table is put back from there.");
            copy.script()
        } else {
            format!("label: {}\n{line}", if is_gpt { "gpt" } else { "dos" })
        }
    };
    settle(h); // udev still looks at what was let go a moment ago, and then the kernel would keep the old table
    let device = format!("/dev/{name}");
    cmd.push(&device);
    let said = h.ask_how(&cmd, How { join: true, input: input.as_bytes(), tells_input: true, limit: 120.0, ..How::default() });
    h.shown(&said);
    settle(h);
    if !said.worked() {
        return h.end(ended::FAILED, "The partition wasn't put back.");
    }
    let is_there = || part_at(h, name, start, size).is_some();
    if !waits(&is_there) {
        return h.end(
            ended::PARTLY,
            "The table has the partition again, but the PC doesn't see it yet. Unplug the drive and plug it in again, or restart the PC.",
        );
    }
    let part = part_at(h, name, start, size).unwrap_or_default();
    h.say(format!("The partition is back: /dev/{}. Nothing in it was changed.", name_of(Path::new(&part))));
    if there.kind == "vfat" && is_gpt && input.ends_with(&format!("type={gpt}\n")) {
        h.say("If it is the one that a PC starts from, it also needs the type “EFI System”. This command gives it that:");
        let number = h.pc.word(format!("/sys/block/{name}/{part}/partition"));
        h.say(format!("  sudo sfdisk --part-type {device} {number} C12A7328-F81F-11D2-BA4B-00A0C93EC93B"));
    }
    Ok(())
}

fn moment(h: &Helper) -> String {
    crew_base::text::date(h.pc.now(), "%Y-%m-%d-%H%M%S")
}

/// Keeps what is at the place of a table before that is written over, and gives back where.
fn saved(h: &Helper, files: &[(String, &[u8])]) -> Result<Vec<String>, i32> {
    let room = done(h, Own::made(&h.pc, ROOM).and_then(|room| room.made_folder(TABLES)))?;
    for (file, what) in files {
        done(h, room.put(file, 0o600, what))?;
    }
    Ok(files.iter().map(|(file, _)| room.path.join(file).display().to_string()).collect())
}

/// The second copy of a table, if it has this partition, and how large that is there. last: the last megabyte of the drive.
fn in_copy(last: &[u8], drive: u64, sector: u64, one: &Found) -> Option<(gpt::Copy, u64)> {
    let copy = gpt::copy(last, drive, sector)?;
    let size = copy.parts.iter().find(|part| part.start == one.start && part.start + part.size >= one.end())?.size;
    Some((copy, size))
}

/// The first and the last megabyte of a drive.
fn both_ends(h: &Helper, name: &str, size: u64) -> std::io::Result<(Vec<u8>, Vec<u8>)> {
    let drive = File::open(h.pc.path(format!("/dev/{name}")))?;
    let piece = |at: u64| {
        let mut bytes = vec![0; MB as usize];
        drive.read_exact_at(&mut bytes, at).map(|()| bytes)
    };
    Ok((piece(0)?, piece(size.checked_sub(MB).ok_or(std::io::ErrorKind::UnexpectedEof)?)?))
}

/// The kernel's name of the partition at this place.
fn part_at(h: &Helper, name: &str, start: u64, size: u64) -> Option<String> {
    let number = |folder: &Path, file: &str| std::fs::read_to_string(folder.join(file)).ok()?.trim().parse::<u64>().ok();
    let parts = h.pc.list(format!("/sys/block/{name}"));
    let part = parts.iter().find(|part| number(part, "start") == Some(start / 512) && number(part, "size") == Some(size / 512))?;
    part.file_name()?.to_str().map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;
    use crew_base::stick::made_up;

    /// sda has the system, sdb a table without its second partition, and sdc room for what is found.
    fn bench() -> Bench {
        let b = Bench::new();
        for (n, name) in ["sda", "sdb", "sdc"].iter().enumerate() {
            made_up::drive(&b.pc, name, &format!("ata{n}"), 614_400, 1);
            b.pc.put(&format!("/dev/{name}"), "");
            b.pc.put(&format!("/dev/{name}1"), "");
        }
        b.pc.put("/sys/block/sdb/sdb1/start", "2048\n");
        b.pc.put("/sys/block/sdb/sdb1/size", "102400\n");
        std::fs::create_dir_all(b.pc.path("/var/lib")).unwrap();
        std::fs::create_dir_all(b.pc.path("/run/media/alex/Big")).unwrap();
        std::fs::create_dir_all(b.pc.path("/home/alex")).unwrap();
        made_up::mounts(&b.pc, &[("8:33", "/dev/sdc1", "/run/media/alex/Big")]);
        b.program("umount", "echo \"RAN umount $*\"");
        b
    }

    fn mark(b: &Bench, name: &str) -> String {
        disk::one(&b.pc, name).unwrap().mark
    }

    fn line(b: &Bench, name: &str, folder: &str) -> String {
        format!("recover-files drive {name} {} whole pictures {}", mark(b, name), base64::encode(folder.as_bytes()))
    }

    const FINDS: &str =
        "/bin/mkdir -p recup_dir.1 recup_dir.2; echo 12345 >recup_dir.1/f1.jpg; echo x >recup_dir.1/report.xml; echo x >recup_dir.2/report.xml";

    fn photorec(b: &Bench, then: &str) {
        // at the place where the real one draws it
        let draws = r"printf 'PhotoRec 7.2\n\033[H\033[J\033[10;1HPass 1 - Reading sector   512/1024, 1 files found\r\033[1BElapsed time 0h00m01s - Estimated time to completion 0h00m02\r'";
        b.program(
            "photorec",
            &format!(
                "echo \"$*|$TERM|$LINES|$COLUMNS\" >{}\n{then}\n{draws}; /bin/sleep 0.8; printf '\\033[H\\033[J\\033[24;1H'",
                b.pc.path("/how").display()
            ),
        );
    }

    #[test]
    fn deleted_files() {
        let b = bench();
        photorec(&b, FINDS);
        let mut h = b.helper();
        assert_eq!(h.act(&line(&b, "sdb1", "/run/media/alex/Big")), Ok(()));
        let day = crew_base::text::date(b.pc.now(), "%Y-%m-%d");
        let folder = format!("/run/media/alex/Big/Recovered files {day}");
        let said = b.said();
        assert_eq!(said.lines().next().unwrap(), format!("What is found goes into the folder {folder}"));
        assert!(
            said.contains("\rPass 1 - Reading sector 512/1024, 1 files found, Elapsed time 0h00m01s - Estimated time to completion 0h00m02\n"),
            "{said:?}"
        );
        assert!(said.ends_with(&format!("1 file was found, 6 B large. It is in {folder}\n")), "{said}");
        let how = b.pc.read("/how").unwrap();
        assert!(how.starts_with("/d recup_dir /cmd /") && how.contains("/sdb1 partition_none,") && how.ends_with("|vt100|24|80\n"), "{how}");
        let names = |folder: &str| b.pc.list(folder).iter().map(|one| one.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert_eq!(
            (names(&folder), names(&format!("{folder}/recup_dir.1"))),
            (vec!["recup_dir.1".to_string()], vec!["f1.jpg".to_string(), "report.xml".into()])
        );
        assert!(names("/dev").iter().chain(&names("/run")).all(|name| !name.contains("tux-crew")), "nothing of the way to the drive stays");
        // the next search has a folder of its own, and an empty one doesn't stay
        photorec(&b, "/bin/mkdir recup_dir.1; echo x >recup_dir.1/report.xml");
        assert_eq!(h.act(&line(&b, "sdb1", "/run/media/alex/Big")), Ok(()));
        assert!(b.said().contains(&format!("{folder} (2)")));
        assert!(!b.pc.exists(format!("{folder} (2)")) && b.pc.exists(folder));
    }

    #[test]
    fn what_ends_a_search_early() {
        let b = bench();
        let mut h = b.helper();
        let line = line(&b, "sdb", "/run/media/alex/Big");
        for (then, code, text) in [
            (
                "echo 'PhotoRec syntax error: jpg'; exit 0",
                ended::FAILED,
                "PhotoRec syntax error: jpg\nNothing was found.\nPhotoRec didn't come to its end.\n",
            ),
            ("echo 'Unable to open file or device'; exit 1", ended::FAILED, "PhotoRec didn't come to its end.\n"),
            // when it can't write any more, it says nothing and ends as if all was well
            ("echo x >photorec.ses", ended::FAILED, "Nothing was found.\nPhotoRec didn't come to its end.\n"),
            ("/bin/mkdir -p recup_dir.1; echo x >recup_dir.1/a.jpg; echo x >photorec.ses", ended::PARTLY, "PhotoRec didn't come to its end.\n"),
            (
                "trap 'exit 0' INT; echo 'Cannot write file, no space left.'; while :; do /bin/sleep 0.1; done",
                ended::FAILED,
                "so the search was ended early.\n",
            ),
        ] {
            photorec(&b, then);
            assert_eq!(h.act(&line), Err(code), "{then}");
            let said = b.said();
            assert!(said.ends_with(text), "{said}");
        }
        photorec(&b, &format!("trap 'exit 0' INT; {FINDS}; while :; do /bin/sleep 0.1; done"));
        b.says("cancel");
        assert_eq!(h.act(&line), Err(ended::STOPPED));
    }

    #[test]
    fn a_drive_that_goes_away() {
        let b = bench();
        table_and_places(&b);
        let mut h = b.helper();
        let (recover, find) = (line(&b, "sdb", "/run/media/alex/Big"), format!("find-partitions sdb {} deep", mark(&b, "sdb")));
        let count = b.pc.path("/sys/block/sdb/diskseq");
        let back = b.pc.read("/sys/block/sdb/diskseq").unwrap();
        let away = format!("echo 99 >{}", count.display());
        // PhotoRec is through with the rest in no time, and TestDisk would try each sector
        photorec(&b, &format!("{FINDS}; {away}"));
        assert_eq!(h.act(&recover), Err(ended::PARTLY));
        assert!(b.said().ends_with("The drive isn't there any more, so the search was ended early.\n"));
        b.pc.put("/sys/block/sdb/diskseq", back);
        b.program("testdisk", &format!("{away}; trap '' INT; while :; do /bin/sleep 0.1; done"));
        assert_eq!(h.act(&find), Err(ended::FAILED));
        assert!(b.said().ends_with("The drive isn't there any more, so the search was ended early.\n"));
    }

    #[test]
    fn a_target_that_goes_away() {
        let b = bench();
        let folder = b.pc.path("/run/media/alex/Big");
        photorec(&b, &format!("/bin/mv {0} {0}.old", folder.display()));
        assert_eq!(b.helper().act(&line(&b, "sdb1", "/run/media/alex/Big")), Err(ended::FAILED));
        assert!(b.said().contains("can't be read any more"));
    }

    #[test]
    fn never_to_the_drive_itself() {
        let b = bench();
        photorec(&b, FINDS);
        let mut h = b.helper();
        for (from, folder, why) in [
            ("sda", "/home/alex", "this folder is on the same drive"),
            ("sda1", "/home/alex", "this folder is on the same drive"),
            ("sdb", "/nowhere", "there is no folder /nowhere"),
            ("sdb", "home", "that isn't a folder"),
        ] {
            assert_eq!(h.act(&line(&b, from, folder)), Err(WRONG), "{from} {folder}");
            let said = b.said();
            assert!(said.contains(why), "{said}");
        }
        b.link("/run/media/alex/Big/home", b.pc.path("/home/alex"));
        assert_eq!(h.act(&line(&b, "sda", "/run/media/alex/Big/home")), Err(WRONG));
        assert_eq!(h.act(&line(&b, "sdb", "/home/alex").replace(" pictures ", " pictures,x ")), Err(ended::MISSING));
        let other = line(&b, "sdb", "/home/alex").replace(&mark(&b, "sdb"), "x");
        assert_eq!(h.act(&other), Err(CHANGED));
        // a pool of drives, of which the table of mounts doesn't say where they are
        b.pc.put("/proc/self/mountinfo", "22 1 8:1 / / rw - ext4 /dev/sda1 rw\n41 22 0:51 / /home rw - fuse.mergerfs a:b rw,allow_other\n");
        assert_eq!(h.act(&line(&b, "sdb", "/home/alex")), Err(WRONG));
        assert!(b.said().contains("it isn't known which drive this folder is on"));
        assert!(!b.pc.exists("/how"));
    }

    const DUMP: &str = "label: gpt\nlabel-id: 1\ndevice: /dev/sdb\nunit: sectors\nfirst-lba: 34\n\n/dev/sdb1 : start=        2048, size=      102400, type=0FC63DAF-8483-4772-8E79-3D69D8477DE4, uuid=1\n";

    /// Two of the four places have something in them.
    fn table_and_places(b: &Bench) {
        let (dump, new) = (b.pc.put("/dump", DUMP), b.pc.path("/sys/block/sdb/sdb2"));
        let new = new.display();
        b.program(
            "sfdisk",
            &format!(
                "case \"$*\" in *--dump*) /bin/cat {} 2>/dev/null || {{ echo 'sfdisk: /dev/sdb: does not contain a recognized partition table' >&2; exit 1; }};; *) echo \"RAN sfdisk $*\"; /bin/sed 's/^/READ /'; /bin/mkdir {new}; echo 104448 >{new}/start; echo 204800 >{new}/size;; esac",
                dump.display()
            ),
        );
        b.program("blkid", "case \"$*\" in *'-O 53477376 -S 104857600'*) echo TYPE=vfat; echo 'LABEL=MY\\ PICTURES';; *'-O 158334976 '*) echo TYPE=ext4;; *) exit 2;; esac");
        let hint = |start: u64, size: u64| format!("echo \"0 {size} linear /dev/x/sdb {start}\" | dmsetup create test0\n");
        let log =
            format!("Results\n\nHint\n{}{}{}{}", hint(2048, 102_400), hint(104_448, 204_800), hint(104_454, 204_800), hint(309_248, 99_999_999));
        let log = b.pc.put("/log", log);
        b.program("testdisk", &format!("echo \"$*\" >{}; /bin/cat {} >testdisk.log", b.pc.path("/how").display(), log.display()));
    }

    #[test]
    fn lost_partitions() {
        let b = bench();
        table_and_places(&b);
        let mut h = b.helper();
        assert_eq!(h.act(&format!("find-partitions sdb {} deep", mark(&b, "sdb"))), Ok(()));
        assert_eq!(b.said(), "Found: vfat, 100.0 MB with the name MY PICTURES, 51.0 MB behind the start of the drive\n");
        assert_eq!(b.told(), format!("@FOUND {} {} vfat {}\n", 51 * MB, 100 * MB, base64::encode(b"MY PICTURES")));
        assert!(b.pc.read("/how").unwrap().ends_with("/sdb analyze,search\n"));
        b.pc.put("/log", "Results\n");
        assert_eq!(h.act(&format!("find-partitions sdb {} quick", mark(&b, "sdb"))), Ok(()));
        assert!(b.said().contains("The deep search looks everywhere"));
        for (line, code) in [("sdb1 {} quick", WRONG), ("sdb x quick", CHANGED), ("sdb x slow", ended::MISSING)] {
            assert_eq!(h.act(&format!("find-partitions {}", line.replace("{}", &mark(&b, "sdb1")))), Err(code), "{line}");
        }
        assert!(b.pc.list("/run").iter().all(|one| !one.to_string_lossy().contains("tux-crew")));
    }

    #[test]
    fn a_search_that_ends_early() {
        let b = bench();
        table_and_places(&b);
        let mut h = b.helper();
        let line = format!("find-partitions sdb {} deep", mark(&b, "sdb"));
        b.pc.put("/log", "Analyse cylinder 1/2\n");
        assert_eq!(h.act(&line), Err(ended::FAILED));
        assert!(b.said().ends_with("TestDisk didn't come to its end.\n"));
        // a log that would fill the memory
        b.program("testdisk", "/bin/truncate -s 101M testdisk.log; while :; do /bin/sleep 0.1; done");
        assert_eq!(h.act(&line), Err(ended::FAILED));
        assert!(b.said().contains("Too much of the drive can't be read"));
        // the real one only takes note of the first signal
        b.program("testdisk", "trap '' INT; while :; do /bin/sleep 0.1; done");
        let began = std::time::Instant::now();
        b.says("cancel");
        assert_eq!(h.act(&line), Err(ended::STOPPED));
        assert!(began.elapsed().as_secs() < 10);
    }

    #[test]
    fn what_lies_in_another_partition() {
        let b = bench();
        table_and_places(&b);
        let mut h = b.helper();
        let line = format!("find-partitions sdb {} quick", mark(&b, "sdb"));
        // a logical partition that was deleted
        b.pc.put("/dump", "label: dos\n/dev/sdb1 : start= 2048, size= 600000, type=5\n");
        assert_eq!(h.act(&line), Ok(()));
        assert_eq!(
            b.said().lines().collect::<Vec<_>>()[0..3],
            [
                "No partition was found that isn't in the table. The deep search looks everywhere on the drive, and can find more.",
                "At places that belong to another partition now, there also is something that looks like one. It can be from an earlier table, a logical partition that was deleted, or an image in a file. The app can't put these back. TestDisk can, by hand:",
                "  vfat, 100.0 MB, 51.0 MB behind the start of the drive"
            ]
        );
        // what is left of a damaged GPT says nothing about its partitions
        b.pc.put("/dump", "label: dos\n/dev/sdb1 : start= 1, size= 614399, type=ee\n");
        assert_eq!(h.act(&line), Ok(()));
        assert!(b.said().starts_with("Found: vfat, 100.0 MB"));
    }

    fn back(b: &Bench, name: &str, start: u64, size: u64) -> String {
        format!("put-partition-back {name} {} {start} {size}", mark(b, name))
    }

    #[test]
    fn a_partition_is_put_back() {
        let b = bench();
        table_and_places(&b);
        made_up::mounts(&b.pc, &[]);
        assert_eq!(b.helper().act(&back(&b, "sdb", 51 * MB, 100 * MB)), Ok(()));
        let said = b.said();
        let said = said.replace("If it is the one that a PC starts from, it also needs the type “EFI System”. This command gives it that:\n  sudo sfdisk --part-type /dev/sdb  C12A7328-F81F-11D2-BA4B-00A0C93EC93B\n", "EFI");
        let (first, rest) = said.split_once('\n').unwrap();
        let file = first.strip_prefix("The table as it is now was saved as ").unwrap();
        assert_eq!(b.pc.read(file).unwrap(), DUMP);
        assert_eq!(
            rest,
            "RAN sfdisk --wipe never --wipe-partitions never --append /dev/sdb\n\
             READ start=104448, size=204800, type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7\n\
             The partition is back: /dev/sdb2. Nothing in it was changed.\nEFI"
        );
    }

    #[test]
    fn a_drive_whose_table_is_gone() {
        for (start, kind, head) in [(51 * MB, "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7", "gpt"), (63 * 512, "83", "dos")] {
            let b = bench();
            table_and_places(&b);
            made_up::mounts(&b.pc, &[]);
            std::fs::remove_file(b.pc.path("/dump")).unwrap();
            drive_with(&b, &[7; 4], &[8; 4]);
            b.program(
                "blkid",
                &format!("case \"$*\" in *'-O {start} '*) echo TYPE={};; *) exit 2;; esac", if head == "gpt" { "vfat" } else { "ext4" }),
            );
            if head == "dos" {
                b.program("sfdisk", "case \"$*\" in *--dump*) echo 'sfdisk: /dev/sdb: does not contain a recognized partition table' >&2; exit 1;; *) echo \"RAN sfdisk $*\"; /bin/sed 's/^/READ /'; exit 1;; esac");
            }
            let done = b.helper().act(&back(&b, "sdb", start, 100 * MB));
            assert_eq!(done, if head == "dos" { Err(ended::FAILED) } else { Ok(()) });
            let said = b.said();
            assert!(said.contains(&format!("never /dev/sdb\nREAD label: {head}\nREAD start={}, size=204800, type={kind}\n", start / 512)), "{said}");
            // nobody can tell what is lost with it
            let files = said.lines().find_map(|line| line.strip_prefix("The first and the last megabyte of the drive were saved as ")).unwrap();
            for (file, byte) in files.split(" and ").zip([7, 8]) {
                let kept = std::fs::read(b.pc.path(file)).unwrap();
                assert_eq!((kept.len(), kept.iter().filter(|one| **one == byte).count()), (1 << 20, 4), "{file}");
            }
        }
    }

    /// Gives /dev/sdb these bytes at its start and at its end.
    fn drive_with(b: &Bench, first: &[u8], last: &[u8]) {
        let drive = std::fs::OpenOptions::new().write(true).open(b.pc.path("/dev/sdb")).unwrap();
        drive.set_len(300 * MB).unwrap();
        drive.write_all_at(first, 0).unwrap();
        drive.write_all_at(last, 300 * MB - last.len() as u64).unwrap();
    }

    #[test]
    fn the_second_copy_of_a_table() {
        let b = bench();
        table_and_places(&b);
        made_up::mounts(&b.pc, &[]);
        std::fs::remove_file(b.pc.path("/dump")).unwrap();
        // in the table, the partition is a bit larger than its file system
        drive_with(&b, b"", &gpt::made_up(300 * MB, &[(MB, 50 * MB), (51 * MB, 101 * MB)]));
        b.program("blkid", "case \"$*\" in *'-O 53477376 '*) echo TYPE=vfat;; *) exit 2;; esac");
        let new = b.pc.path("/sys/block/sdb/sdb2");
        let sfdisk = |then: &str| {
            let none = "echo 'sfdisk: /dev/sdb: does not contain a recognized partition table' >&2; exit 1";
            b.program("sfdisk", &format!("case \"$*\" in *--dump*) {none};; *) /bin/sed 's/^/READ /'; {then};; esac"));
        };
        sfdisk(&format!("/bin/mkdir {0}; echo 104448 >{0}/start; echo 206848 >{0}/size", new.display()));
        assert_eq!(b.helper().act(&back(&b, "sdb", 51 * MB, 100 * MB)), Ok(()));
        let said = b.said();
        assert!(said.contains("So the whole table is put back from there.\nREAD label: gpt\nREAD label-id: ABABABAB-"), "{said}");
        assert!(said.contains("READ 1 : start=2048, size=102400, ") && said.contains("READ 2 : start=104448, size=206848, "), "{said}");
        assert!(said.ends_with("The partition is back: /dev/sdb2. Nothing in it was changed.\n"), "{said}");
        // one that is from another time
        std::fs::remove_dir_all(&new).unwrap();
        drive_with(&b, b"", &gpt::made_up(300 * MB, &[(50 * MB, 101 * MB)]));
        sfdisk(&format!("/bin/mkdir {0}; echo 104448 >{0}/start; echo 204800 >{0}/size", new.display()));
        assert_eq!(b.helper().act(&back(&b, "sdb", 51 * MB, 100 * MB)), Ok(()));
        assert!(b.said().contains("READ label: gpt\nREAD start=104448, size=204800, "));
    }

    /// Most drives end somewhere in a megabyte, and a partition that fills one goes to its last places.
    #[test]
    fn a_partition_up_to_the_end_of_a_large_drive() {
        const SIZE: u64 = 4_000_787_030_016;
        let whole = SIZE - MB - END_OF_TABLE - 512;
        let b = bench();
        table_and_places(&b);
        made_up::mounts(&b.pc, &[]);
        made_up::drive(&b.pc, "sdb", "ata1", SIZE / 512, 1);
        std::fs::remove_file(b.pc.path("/dump")).unwrap();
        b.program("blkid", "case \"$*\" in *'-O 1048576 '*) echo TYPE=ext4;; *) exit 2;; esac");
        let none = "echo 'sfdisk: /dev/sdb: does not contain a recognized partition table' >&2; exit 1";
        b.program("sfdisk", &format!("case \"$*\" in *--dump*) {none};; *) /bin/sed 's/^/READ /'; exit 1;; esac"));
        let drive = std::fs::OpenOptions::new().write(true).open(b.pc.path("/dev/sdb")).unwrap();
        drive.set_len(SIZE).unwrap();
        b.helper().act(&back(&b, "sdb", MB, whole)).unwrap_err();
        let said = b.said();
        assert!(said.contains(&format!("READ label: gpt\nREAD start=2048, size={}, ", whole / 512)), "{said}");
        // with its second copy, also one that goes further than that
        drive.write_all_at(&gpt::made_up(SIZE, &[(MB, whole)]), SIZE - MB).unwrap();
        b.helper().act(&back(&b, "sdb", MB, whole)).unwrap_err();
        assert!(b.said().contains("So the whole table is put back from there.\nREAD label: gpt\nREAD label-id: "));
    }

    #[test]
    fn a_table_that_cant_be_read() {
        let b = bench();
        table_and_places(&b);
        made_up::mounts(&b.pc, &[("8:17", "/dev/sdb1", "/run/media/alex/A")]);
        let place = |then: &str| b.program("blkid", &format!("case \"$*\" in *-O*) echo TYPE=ext4;; *) {then};; esac"));
        let sfdisk = |then: &str| b.program("sfdisk", &format!("case \"$*\" in *--dump*) {then};; *) echo RAN sfdisk;; esac"));
        let none = "echo 'sfdisk: /dev/sdb: does not contain a recognized partition table' >&2; exit 1";
        for (table, whole, why) in [
            ("echo 'sfdisk: cannot open /dev/sdb: Input/output error' >&2; exit 1", "exit 2", "can't be read now"),
            ("exit 1", "exit 2", "can't be read now"),
            (none, "exit 4", "can't be read now"),
            (none, "exit 1", "can't be read now"),
            (none, "echo PTTYPE=mac", "doesn't know this kind of table"),
        ] {
            sfdisk(table);
            place(whole);
            assert_eq!(b.helper().act(&back(&b, "sdb", 51 * MB, 100 * MB)), Err(WRONG), "{table} {whole}");
            let said = b.said();
            assert!(said.contains(why) && !said.contains("RAN"), "nothing is written, and nothing unmounted for it: {said}");
        }
        // the ends of the drive can't be read
        sfdisk(none);
        place("exit 2");
        made_up::mounts(&b.pc, &[]);
        assert_eq!(b.helper().act(&back(&b, "sdb", 51 * MB, 100 * MB)), Err(WRONG));
        assert!(!b.said().contains("RAN sfdisk"));
    }

    #[test]
    fn where_no_partition_can_be_put() {
        let b = bench();
        table_and_places(&b);
        made_up::mounts(&b.pc, &[]);
        let mut h = b.helper();
        for (name, start, size, why) in [
            ("sda", 51 * MB, 100 * MB, "the system uses it"),
            ("sdb1", 51 * MB, 100 * MB, "no whole drive of that name"),
            ("sdb", 51 * MB, 100 * MB + 1, "no partition can be at that place"),
            ("sdb", 51 * MB, 400 * MB, "no partition can be at that place"),
            ("sdb", 512, 100 * MB, "no partition can be at that place"),
            ("sdb", 51 * MB, u64::MAX - 511, "no partition can be at that place"),
            ("sdb", 60 * MB, 100 * MB, "there is nothing at that place"),
        ] {
            assert_eq!(h.act(&back(&b, name, start, size)), Err(WRONG), "{name} {start}");
            let said = b.said();
            assert!(said.contains(why) && !said.contains("RAN sfdisk"), "{said}");
        }
        let line = back(&b, "sdb", 51 * MB, 100 * MB);
        let four: String = (1..=4).map(|n| format!("/dev/sdb{n} : start= {n}, size= 1, type=83\n")).collect();
        for (dump, why) in [
            (DUMP.replace("size=      102400", "size=      102401"), "another partition is at that place now"),
            ("label: dos\n/dev/sdb1 : start= 4096, size= 400000, type=5\n".into(), "another partition is at that place now"),
            (format!("label: dos\n{four}"), "only room for four partitions"),
            ("label: sun\n".into(), "doesn't know this kind of table"),
        ] {
            b.pc.put("/dump", dump);
            assert_eq!(h.act(&line), Err(WRONG), "{why}");
            let said = b.said();
            assert!(said.contains(why) && !said.contains("RAN sfdisk"), "{said}");
        }
        std::fs::remove_file(b.pc.path("/dump")).unwrap();
        b.program("blkid", "echo TYPE=ext4");
        assert_eq!(h.act(&line), Err(WRONG));
        assert!(b.said().contains("All of it is one ext4"));
    }

    #[test]
    fn a_table_in_words() {
        let all = table(
            "label: dos\nsector-size: 4096\n\n/dev/sdb1 : start=  256, size=  100, type=c, bootable\n/dev/sdb2 : start=  0, size=  0, type=0\n",
            4096,
        );
        assert_eq!(all, Table { kind: "dos".into(), parts: vec![(256 * 4096, 100 * 4096, "c".into())] });
    }
}
