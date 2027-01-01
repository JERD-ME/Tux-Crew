// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Looks for viruses with ClamAV, which has to be installed. What it finds is only shown; the user decides what happens to it.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, FileTimes, Permissions};
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use nix::errno::Errno;
use nix::fcntl::{OFlag, RenameFlags, openat, renameat2};
use nix::sys::stat::{Mode, mkdirat};
use nix::unistd::{UnlinkatFlags, unlinkat};
use serde_json::{Value, json};

use crate::cleanup::{DAY, Id, Stat, shown};
use crate::files::real_path;
use crate::pc::{Emit, Pc, Stopper, in_folder};
use crate::step::{Closing, Fix, ended};
use crate::text::{printable, reason};
use crate::{keep, names, odd, tr, trn};

const DATABASE: &str = "/var/lib/clamav";
/// What renews the list of known viruses by itself. The admin helper knows the services among them.
const UPDATERS: [&str; 4] = ["clamav-freshclam.service", "freshclam.service", "freshclam.timer", "clamav-freshclam-once.timer"];
/// The longest path that Linux takes.
const LONGEST: usize = libc::PATH_MAX as usize;

// ---------- looking ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub path: PathBuf,
    /// What ClamAV calls it.
    pub name: String,
    /// The file that was looked at. Another one can have its name later.
    pub id: Option<Id>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scanner {
    /// Answers at once and uses all processors, but it only runs on few PCs.
    Service,
    /// Reads its list of viruses first.
    Program,
}

/// None: ClamAV isn't installed.
pub fn scanner(pc: &Pc) -> Option<Scanner> {
    if pc.have("clamdscan") && pc.run_for(5.0, ["clamdscan", "--ping", "1"]).0 == 0 {
        return Some(Scanner::Service);
    }
    pc.have("clamscan").then_some(Scanner::Program)
}

pub fn command(scanner: Scanner, paths: &[PathBuf]) -> Vec<OsString> {
    let words: &[&str] = match scanner {
        Scanner::Service => &["clamdscan", "--fdpass", "--multiscan", "--stdout", "--no-summary", "--"],
        // it leaves out what is more than 15 folders deep without a word, unless it gets another limit
        Scanner::Program => &["clamscan", "-r", "--max-dir-recursion=1000", "--stdout", "--no-summary", "--alert-exceeds-max=yes", "--"],
    };
    words.iter().map(OsString::from).chain(paths.iter().map(OsString::from)).collect()
}

/// One look through some files and folders.
pub struct Scan {
    pub paths: Vec<PathBuf>,
    pub scanner: Scanner,
    /// Files that were looked at. The service only names what it found.
    pub count: u64,
    /// Files that this account can't read, or the service.
    pub unread: u64,
    /// Which ones, or the folders.
    closed: Vec<PathBuf>,
    /// Something else wasn't looked at, and nobody knows what.
    partly: bool,
    /// It left out folders, because they lie too deep.
    deep: bool,
    /// Files that ClamAV only looks at in part, because they are too big for it.
    pub big: u64,
    pub found: Vec<Finding>,
    /// It wasn't stopped, and could do its work.
    pub ended: bool,
    pub seconds: f64,
    /// Ends it before its time, from another thread.
    pub stopper: Stopper,
    /// Of `paths`, those that it couldn't even begin with.
    refused: usize,
    /// The last lines, because the name of a file can go on in the next one.
    before: VecDeque<Vec<u8>>,
    /// Lines that say nothing which is known here, and findings among the files that are locked away already.
    strange: Vec<String>,
    own: usize,
    /// Findings that can mean more than one file.
    unclear: Vec<(Vec<PathBuf>, String)>,
}

impl Finding {
    /// What lies there now, if anything does.
    pub fn at(path: PathBuf, name: String) -> Finding {
        Finding { id: Stat::of(&path).ok().map(|st| st.id()), path, name }
    }
}

/// Is the file that was found still there, and not another one with its name?
pub fn is_there(f: &Finding) -> bool {
    f.id.is_some() && Stat::of(&f.path).ok().map(|st| st.id()) == f.id
}

impl Scan {
    /// The paths are followed to where they really are, so that nothing on the way to a finding is a link.
    pub fn new(scanner: Scanner, paths: &[PathBuf]) -> Scan {
        Scan {
            paths: paths.iter().map(|path| real_path(path)).collect(),
            scanner,
            count: 0,
            unread: 0,
            closed: vec![],
            partly: false,
            deep: false,
            big: 0,
            found: vec![],
            ended: false,
            seconds: 0.0,
            stopper: Stopper::default(),
            refused: 0,
            before: VecDeque::new(),
            strange: vec![],
            own: 0,
            unclear: vec![],
        }
    }

    pub fn work(&mut self, pc: &Pc, emit: &mut dyn Emit) -> i32 {
        // the service can have begun or ended since the page asked
        self.scanner = scanner(pc).unwrap_or(self.scanner);
        let begun = pc.steady();
        let mut said = begun;
        emit.line(&match self.scanner {
            Scanner::Program => tr!("Reading the list of known viruses. That can take half a minute."),
            Scanner::Service => tr!("The service of ClamAV looks through the files."),
        });
        if self.stopper.stopped() {
            return ended::STOPPED;
        }
        emit.line(&tr!("The scanner writes a line for each file. Only what it finds is shown here."));
        let (stopper, cmd) = (self.stopper.clone(), command(self.scanner, &self.paths));
        let each = &mut |line: &[u8]| {
            self.listen(pc, line, emit);
            let now = pc.steady();
            if emit.draws() && now > said + 0.25 {
                said = now;
                let seconds = (now - begun) as u64;
                let count = trn!("{n:,} file", "{n:,} files", self.count);
                emit.draw(&format!("\r\x1b[K{count}, {:02}:{:02}", seconds / 60, seconds % 60));
            }
        };
        let code = pc.stream_bytes(&cmd, each, &stopper);
        self.settle(pc, emit);
        self.seconds = pc.steady() - begun;
        clear(emit);
        if self.stopper.stopped() {
            return ended::STOPPED;
        }
        // 2: something couldn't be read, or nothing worked at all
        self.ended = matches!(code, 0 | 1) || code == 2 && (self.count > 0 || self.unread > 0 && self.refused < self.paths.len());
        // 1: there is a virus. It would be bad to say that nothing was found, only because the line about it looks different now
        let lost = code == 1 && self.found.is_empty() && self.own == 0 && self.big == 0;
        let fits = !lost && (self.count > 0 || self.unread > 0 || self.strange.is_empty());
        if matches!(code, 0 | 1) {
            odd::note(pc, &["VIRUS SCAN"], &["clamscan"], &self.strange.join("\n"), fits);
        }
        if !fits && self.ended {
            emit.line(&match lost {
                true => tr!("ClamAV reports a virus, but in a way that Tux Crew doesn't understand, so it can't say in which file. Run \"clamscan -r --infected\" with the folder in a terminal to see it."),
                false => tr!("ClamAV answered in a way that Tux Crew doesn't understand, so nothing is known about these files."),
            });
            self.ended = false;
            return ended::FAILED;
        }
        // whatever words it has for it
        self.partly |= code == 2 && self.unread == 0;
        if self.ended && self.partly {
            self.strange.iter().for_each(|line| emit.line(line));
        }
        if !self.ended {
            if !self.found.is_empty() {
                emit.line(&format!("{} {}", self.words(), tr!("The scan broke off before its end, so there may be more.")));
            }
            return ended::FAILED;
        }
        emit.line(&self.words());
        ended::DONE
    }

    fn listen(&mut self, pc: &Pc, line: &[u8], emit: &mut dyn Emit) {
        let at = line.windows(2).rposition(|two| two == b": ");
        let (path, what) = at.map_or((&line[..0], line), |at| (&line[..at], &line[at + 2..]));
        if let (Some(name), false) = (what.strip_suffix(b" FOUND"), path.is_empty()) {
            if name.starts_with(TOO_BIG) {
                self.big += 1;
                self.keep(line);
                return;
            }
            self.count += 1;
            let name = printable(&String::from_utf8_lossy(name), 200);
            // after half a line, this may be the rest of a name that looks like a file of its own
            let whole = self.before.back().is_none_or(|before| is_answer(before));
            match &self.candidates(path)[..] {
                [one] if whole => self.add(pc, one.clone(), name, emit),
                several => self.unclear.push((several.into(), name)),
            }
        } else if [&b"OK"[..], b"Empty file"].contains(&what) && !path.is_empty() {
            self.count += 1;
        } else if [&b"Symbolic link"[..], b"Excluded"].contains(&what) && !path.is_empty() {
            // these don't count
        } else if line.starts_with(b"/") && is_closed(what) {
            self.unread += 1;
            let ends = line.windows(2).enumerate().filter(|(_, two)| *two == b": ").map(|(at, _)| Path::new(OsStr::from_bytes(&line[..at])));
            match ends.into_iter().find(|path| path.symlink_metadata().is_ok()) {
                Some(path) if self.closed.len() < 1000 => self.closed.push(path.into()),
                _ => self.partly = true,
            }
            let is_this = |path: &PathBuf| line.strip_prefix(path.as_os_str().as_bytes()).is_some_and(|rest| rest.starts_with(b": "));
            if self.paths.iter().any(is_this) {
                self.refused += 1;
                say(line, emit);
            }
        } else if line.starts_with(b"WARNING: ") && line.ends_with(b"recursion limit reached") {
            (self.partly, self.deep) = (true, true); // the service has a limit of its own for how deep it goes
        } else if self.is_message(line) {
            say(line, emit);
        } else if !line.trim_ascii().is_empty() && self.strange.len() < 3 && !line.starts_with(b"LibClamAV Warning") && !line.starts_with(b"WARNING")
        {
            self.strange.push(printable(&String::from_utf8_lossy(line), 200));
        }
        self.keep(line);
    }

    fn keep(&mut self, line: &[u8]) {
        self.before.push_back(line.into());
        while self.before.iter().map(|line| line.len() + 1).sum::<usize>() > LONGEST {
            self.before.pop_front();
        }
    }

    /// Does this come from ClamAV itself? The name of a file can hold line ends, and with them whole lines of somebody else.
    fn is_message(&self, line: &[u8]) -> bool {
        let first = |words: &[&[u8]]| words.iter().any(|word| line.starts_with(word));
        let begins = self.count == 0 && self.unread == 0 && !first(&[b"/"]);
        !line.is_empty() && !first(&[b"LibClamAV Warning", b"WARNING"]) && (begins || first(&[b"LibClamAV Error", b"ERROR: "]))
    }

    /// The files that such a path can mean. When a name has a line end in it, only its last part stands in this line, and that can look like the path
    /// of a file that nothing is wrong with.
    fn candidates(&self, path: &[u8]) -> Vec<PathBuf> {
        let there = |path: &[u8]| path.starts_with(b"/") && Stat::of(Path::new(OsStr::from_bytes(path))).is_ok();
        let mut all = path.to_vec();
        let mut found = vec![];
        if there(path) {
            found.push(path.to_vec());
        }
        for line in self.before.iter().rev() {
            all = [line, &b"\n"[..], &all].concat();
            if there(&all) {
                found.push(all.clone());
            }
        }
        if found.is_empty() {
            found.push(path.into());
        }
        found.into_iter().map(|path| OsString::from_vec(path).into()).collect()
    }

    fn add(&mut self, pc: &Pc, path: PathBuf, name: String, emit: &mut dyn Emit) {
        if path.starts_with(real_path(&folder(pc))) {
            self.own += 1;
            return; // that one is locked away already
        }
        clear(emit);
        emit.line(&tr!("FOUND {name} in {path}", name, path = printable(&shown(pc, &path), LONGEST)));
        self.found.push(Finding::at(path, name));
    }

    /// Looks at each of the files alone that a line can mean. Then the number that the scanner ends with says which one it is.
    fn settle(&mut self, pc: &Pc, emit: &mut dyn Emit) {
        for (paths, name) in std::mem::take(&mut self.unclear) {
            for path in paths {
                let stopper = self.stopper.clone();
                let looks = || pc.stream_bytes(&command(self.scanner, std::slice::from_ref(&path)), &mut |_| {}, &stopper);
                if !stopper.stopped() && looks() == 1 && !stopper.stopped() {
                    self.add(pc, path, name.clone(), emit);
                }
            }
        }
    }

    /// Would this scan have found that file again, if it were still dangerous?
    pub fn has_looked_at(&self, path: &Path) -> bool {
        self.ended
            && !self.partly
            && self.paths.iter().any(|place| path.starts_with(place))
            && !self.closed.iter().any(|place| path.starts_with(place))
    }

    /// What came out of it.
    pub fn words(&self) -> String {
        let mut text = match self.found.len() as u64 {
            // the service doesn't name the files that are fine, so nobody knows whether it could read any
            0 if self.unread > 0 && self.scanner == Scanner::Service => {
                tr!("ClamAV found nothing dangerous in the files that it could read.")
            }
            0 => tr!("ClamAV found nothing dangerous."),
            n => trn!("ClamAV found {n:,} file that it calls dangerous.", "ClamAV found {n:,} files that it calls dangerous.", n),
        };
        if self.count > 0 && self.scanner == Scanner::Program {
            text += &format!(" {}", trn!("It looked at {n:,} file.", "It looked at {n:,} files.", self.count));
        }
        if self.big > 0 {
            let words = trn!(
                "{n:,} file is too big for it, so it only looked at a part.",
                "{n:,} files are too big for it, so it only looked at a part of each.",
                self.big
            );
            text += &format!(" {words}");
        }
        if self.unread > 0 && self.scanner == Scanner::Service {
            let words = trn!(
                "{n:,} file couldn't be read, so it isn't known whether it is dangerous.",
                "{n:,} files couldn't be read, so it isn't known whether they are dangerous.",
                self.unread
            );
            text += &format!(" {words}");
        } else if self.unread > 0 {
            let words =
                trn!("{n:,} file or folder can't be read by this account.", "{n:,} files or folders can't be read by this account.", self.unread);
            text += &format!(" {words}");
        } else if self.partly && !self.deep {
            text += &format!(" {}", tr!("Some files or folders weren't looked at, because something went wrong with them."));
        }
        if self.deep {
            text += &format!(" {}", tr!("Folders deeper than its settings allow weren't looked at."));
        }
        if self.scanner == Scanner::Service {
            text += &format!(" {}", tr!("The service skips files above the limits in its settings."));
        }
        text
    }
}

/// Does it say that it couldn't read this? The service and the program have words of their own.
fn is_closed(what: &[u8]) -> bool {
    let words = what.strip_suffix(b" ERROR").unwrap_or(what);
    let words = words.strip_suffix(b".").unwrap_or(words);
    words.len() < what.len() && what.ends_with(b" ERROR")
        || [&b"Access denied"[..], b"Can't open directory", b"Can't open file", b"Can't read file"].contains(&words)
}

/// What ClamAV says instead of the name of a virus when a file is above its limits.
const TOO_BIG: &[u8] = b"Heuristics.Limits.Exceeded";

/// Is it a complete answer about a file, or a message? A name can have line ends in it, and then its first part stands alone in a line.
fn is_answer(line: &[u8]) -> bool {
    const ENDS: [&[u8]; 6] = [b" FOUND", b" ERROR", b": OK", b": Empty file", b": Symbolic link", b": Excluded"];
    !line.starts_with(b"/") || ENDS.iter().any(|end| line.ends_with(end))
}

/// Takes the line with the count away.
fn clear(emit: &mut dyn Emit) {
    if emit.draws() {
        emit.draw("\r\x1b[K");
    }
}

fn say(line: &[u8], emit: &mut dyn Emit) {
    clear(emit);
    emit.line(&printable(&String::from_utf8_lossy(line), LONGEST));
}

// ---------- quarantine: a folder that nothing starts from -------------------------

/// A file in quarantine.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    /// Where it is now.
    pub file: PathBuf,
    /// Where it was.
    pub path: PathBuf,
    pub name: String,
    pub at: i64,
    pub mode: u32,
}

pub fn folder(pc: &Pc) -> PathBuf {
    names::data(pc).join("quarantine")
}

/// What is in quarantine, the latest first. Each file has a note next to it.
pub fn kept(pc: &Pc) -> Vec<Kept> {
    let one = |note: PathBuf| {
        let mut text = String::new();
        File::open(&note).ok()?.take(100_000).read_to_string(&mut text).ok()?;
        let said: Value = serde_json::from_str(&text).ok()?;
        let path: PathBuf = match said.get("path")? {
            Value::String(path) => path.into(),
            // not every name is text
            bytes => OsString::from_vec(bytes.as_array()?.iter().map(|b| u8::try_from(b.as_u64()?).ok()).collect::<Option<_>>()?).into(),
        };
        let file = note.with_extension("file");
        let mode = u32::try_from(said.get("mode")?.as_u64()?).ok()? & 0o777;
        let found = Kept { name: printable(said.get("name")?.as_str()?, 200), at: said.get("at")?.as_i64()?, file, path, mode };
        (is_whole(&found.path) && Stat::of(&found.file).is_ok_and(|st| st.is_file())).then_some(found)
    };
    let notes = in_folder(&folder(pc)).into_iter().filter(|file| file.extension() == Some(OsStr::new("json")));
    let mut found: Vec<Kept> = notes.filter_map(one).collect();
    found.sort_by_key(|k| std::cmp::Reverse(k.at));
    found
}

/// From the top, and without "..".
fn is_whole(path: &Path) -> bool {
    path.is_absolute() && path.file_name().is_some() && path.components().skip(1).all(|part| matches!(part, Component::Normal(_)))
}

/// Opens the folder that a path is in, one step at a time from the top, so that no link on the way is followed. make: folders that are missing.
fn folder_of(path: &Path, make: bool) -> io::Result<(OwnedFd, &OsStr)> {
    // a folder can be passed through without the right to see what is in it
    const WAY: OFlag = OFlag::O_PATH.union(OFlag::O_DIRECTORY).union(OFlag::O_NOFOLLOW).union(OFlag::O_CLOEXEC);
    let (folder, name) = path.parent().zip(path.file_name()).filter(|_| is_whole(path)).ok_or(io::ErrorKind::InvalidInput)?;
    let top = nix::fcntl::open("/", WAY, Mode::empty())?;
    let step = |folder: OwnedFd, part: Component| match openat(&folder, part.as_os_str(), WAY, Mode::empty()) {
        Err(Errno::ENOENT) if make => {
            mkdirat(&folder, part.as_os_str(), Mode::S_IRWXU)?;
            openat(&folder, part.as_os_str(), WAY, Mode::empty())
        }
        opened => opened,
    };
    Ok((folder.components().skip(1).try_fold(top, step)?, name))
}

/// Opens the quarantine, which only its owner can look into.
fn open_place(pc: &Pc) -> io::Result<OwnedFd> {
    let place = folder(pc);
    fs::DirBuilder::new().recursive(true).mode(0o700).create(&place)?;
    let opened = nix::fcntl::open(&place, OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC, Mode::empty())?;
    nix::sys::stat::fchmod(&opened, Mode::S_IRWXU)?;
    Ok(opened)
}

fn another() -> io::Error {
    io::Error::other(tr!("Another file has its name by now. Rescan before you do something with it."))
}

/// Moves a file from one open folder into another, but never over something that is there. seen: the file that is meant.
fn relocate(from: BorrowedFd, name: &OsStr, to: BorrowedFd, new: &OsStr, seen: &Stat, mode: u32) -> io::Result<()> {
    match renameat2(from, name, to, new, RenameFlags::RENAME_NOREPLACE) {
        Ok(()) => {}
        // another disk, or one that doesn't know this way
        Err(Errno::EXDEV | Errno::EINVAL | Errno::ENOSYS | Errno::EOPNOTSUPP) => return carry(from, name, to, new, seen, mode),
        Err(e) => return Err(e.into()),
    }
    let held = File::from(openat(to, new, OFlag::O_PATH | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC, Mode::empty())?);
    if held.metadata().is_ok_and(|m| Stat::from(&m).id() == seen.id()) {
        // some disks have no such rights, and a file of another account keeps its own. It is in its place in any case
        let _ = fs::set_permissions(format!("/proc/self/fd/{}", held.as_raw_fd()), Permissions::from_mode(mode));
        return Ok(());
    }
    renameat2(to, new, from, name, RenameFlags::RENAME_NOREPLACE)?; // somebody has exchanged it a moment ago
    Err(another())
}

/// The same as a copy. The first one only goes when the copy is complete.
fn carry(from: BorrowedFd, name: &OsStr, to: BorrowedFd, new: &OsStr, seen: &Stat, mode: u32) -> io::Result<()> {
    let read = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
    let mut a = File::from(openat(from, name, read, Mode::empty())?);
    let about = a.metadata()?;
    if !about.is_file() || Stat::from(&about).id() != seen.id() {
        return Err(another());
    }
    let write = OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let mut b = File::from(openat(to, new, write, Mode::S_IRUSR | Mode::S_IWUSR)?);
    let mut work = || {
        io::copy(&mut a, &mut b)?;
        let _ = about.modified().and_then(|time| b.set_times(FileTimes::new().set_modified(time)));
        let _ = b.set_permissions(Permissions::from_mode(mode));
        b.sync_all()?;
        if Stat::at(from, name)?.id() != seen.id() {
            return Err(another());
        }
        Ok(unlinkat(from, name, UnlinkatFlags::NoRemoveDir)?)
    };
    let done = work();
    if done.is_err() {
        let _ = unlinkat(to, new, UnlinkatFlags::NoRemoveDir);
    }
    done
}

/// Writes down where a file was, under a name that is still free. Gives back that name, without its end.
fn note(place: &OwnedFd, at: f64, text: &str) -> io::Result<String> {
    let first = (at.max(0.0) * 1e9) as u64;
    for number in first..first.saturating_add(10_000) {
        let name = format!("{number:x}.json");
        if Stat::at(place.as_fd(), format!("{number:x}.file").as_ref()).is_ok() {
            continue; // one that has lost its note
        }
        let flags = OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        let mut file = match openat(place, &name[..], flags, Mode::S_IRUSR | Mode::S_IWUSR) {
            Err(Errno::EEXIST) => continue,
            opened => File::from(opened?),
        };
        if let Err(e) = file.write_all(text.as_bytes()).and_then(|()| file.sync_all()) {
            let _ = unlinkat(place, &name[..], UnlinkatFlags::NoRemoveDir);
            return Err(e);
        }
        return Ok(format!("{number:x}"));
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// Moves the file into quarantine, or says why not.
pub fn lock_away(pc: &Pc, f: &Finding) -> Result<(), String> {
    if keep::guard(pc).map_err(|e| e.to_string())?.near(&f.path) {
        return Err(tr!("It is on your list of what is never touched."));
    }
    let work = || {
        let (from, name) = folder_of(&f.path, false)?;
        let seen = Stat::at(from.as_fd(), name)?;
        if !seen.is_file() {
            return Err(io::Error::other(tr!("It isn't a normal file any more.")));
        }
        if f.id.is_some_and(|id| id != seen.id()) {
            return Err(another());
        }
        let place = open_place(pc)?;
        let path = f.path.to_str().map_or_else(|| json!(f.path.as_os_str().as_bytes()), |path| json!(path));
        let text = json!({"path": path, "name": f.name, "at": pc.now() as i64, "mode": seen.mode & 0o7777}).to_string();
        let stem = note(&place, pc.now(), &text)?;
        let moved = relocate(from.as_fd(), name, place.as_fd(), format!("{stem}.file").as_ref(), &seen, 0o600);
        if moved.is_err() && Stat::at(place.as_fd(), format!("{stem}.file").as_ref()).is_err() {
            let _ = unlinkat(&place, &format!("{stem}.json")[..], UnlinkatFlags::NoRemoveDir);
        }
        moved
    };
    work().map_err(|e| reason(&e))
}

/// Its name in the quarantine, and that of its note.
fn names_of(k: &Kept) -> io::Result<(&OsStr, OsString)> {
    let file = k.file.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    Ok((file, Path::new(file).with_extension("json").into()))
}

/// Puts a file back where it was, or says why not.
pub fn put_back(pc: &Pc, k: &Kept) -> Result<(), String> {
    let taken = || tr!("There is another file in its place by now: {path}", path = printable(&shown(pc, &k.path), LONGEST));
    if Stat::of(&k.path).is_ok() {
        return Err(taken());
    }
    let work = || {
        let (file, note) = names_of(k)?;
        let place = open_place(pc)?;
        let seen = Stat::at(place.as_fd(), file)?;
        if !seen.is_file() || !is_whole(&k.path) {
            return Err(io::Error::other(tr!("It isn't a normal file any more.")));
        }
        let (to, name) = folder_of(&k.path, true)?;
        relocate(place.as_fd(), file, to.as_fd(), name, &seen, k.mode & 0o777)?;
        let _ = unlinkat(&place, &note[..], UnlinkatFlags::NoRemoveDir); // without its file it says nothing any more
        Ok(())
    };
    work().map_err(|e| if e.kind() == io::ErrorKind::AlreadyExists { taken() } else { reason(&e) })
}

/// Deletes a file in quarantine for good.
pub fn delete(pc: &Pc, k: &Kept) -> Result<(), String> {
    if keep::guard(pc).map_err(|e| e.to_string())?.near(&k.file) {
        return Err(tr!("It is on your list of what is never touched."));
    }
    let work = || {
        let (file, note) = names_of(k)?;
        let place = open_place(pc)?;
        unlinkat(&place, file, UnlinkatFlags::NoRemoveDir)?;
        let _ = unlinkat(&place, &note[..], UnlinkatFlags::NoRemoveDir);
        Ok(())
    };
    work().map_err(|e: io::Error| reason(&e))
}

// ---------- the list of known viruses ---------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Signatures {
    pub version: String,
    /// When it was made, in seconds since 1970.
    pub at: i64,
}

impl Signatures {
    /// Whole days.
    pub fn age(&self, pc: &Pc) -> u64 {
        ((pc.now() - self.at as f64) / DAY).max(0.0) as u64
    }
}

/// The list that changes each day. None: it was never loaded.
pub fn signatures(pc: &Pc) -> Option<Signatures> {
    let read = |name: &str| {
        let mut file = File::open(pc.path(DATABASE).join(name)).ok()?;
        let mut head = vec![];
        (&mut file).take(512).read_to_end(&mut head).ok()?;
        let head = String::from_utf8_lossy(&head).trim_end().to_string();
        let fields: Vec<&str> = head.split(':').collect();
        let number = |at: usize| fields.get(at).filter(|text| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()));
        let of_file = || file.metadata().ok().map(|m| Stat::from(&m).mtime as i64);
        let at = number(8).and_then(|text| text.parse().ok()).or_else(of_file)?;
        (fields[0] == "ClamAV-VDB").then_some(Signatures { version: number(2)?.to_string(), at })
    };
    ["daily.cld", "daily.cvd"].into_iter().filter_map(read).max_by_key(|s| s.at)
}

/// What renews the list by itself, and whether it is on. None: this system has nothing for it.
pub fn updater(pc: &Pc) -> Option<(&'static str, bool)> {
    let look = |unit: &'static str| {
        let (code, out) = pc.run_for(10.0, ["systemctl", "show", "-p", "LoadState", "-p", "UnitFileState", "-p", "ActiveState", "--", unit]);
        let says = |line: &str| out.lines().any(|l| l == line);
        (code == 0 && says("LoadState=loaded"))
            .then(|| (unit, says("ActiveState=active") || unit.ends_with(".timer") && says("UnitFileState=enabled")))
    };
    let there: Vec<_> = UPDATERS.into_iter().filter_map(look).collect();
    there.iter().find(|(_, on)| *on).or(there.first()).copied()
}

/// There is a program that renews the list, and no service that does it all the time.
pub fn can_update(pc: &Pc) -> bool {
    pc.have("freshclam") && !updater(pc).is_some_and(|(unit, on)| on && unit.ends_with(".service"))
}

/// Renews the list now.
pub fn update() -> Fix {
    let note = tr!("ClamAV loads what has been added since the last time. The first time, these are some hundred megabytes.");
    let fix = Fix::admin("virus-update", tr!("Renew the list of known viruses"), note);
    Fix { record: "tool".into(), group: String::new(), closing: Closing::Stops, ..fix }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;
    use std::os::unix::fs::symlink;

    // ---- looking ----

    /// A PC with this program as its scanner. "$1" is the first path.
    fn with(home: &Home, name: &str, script: &str) -> Pc {
        let folder = home.pc.path("/bin");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(name), format!("#!/bin/sh\nwhile [ \"$1\" != -- ]; do shift; done; shift\n{script}\n")).unwrap();
        fs::set_permissions(folder.join(name), Permissions::from_mode(0o755)).unwrap();
        home.pc.clone().with_env("PATH", folder)
    }

    fn scan(script: &str) -> (i32, Scan, Vec<String>) {
        let home = Home::new();
        let (mut scan, mut said) = (Scan::new(Scanner::Program, &["/x".into()]), vec![]);
        (scan.work(&with(&home, "clamscan", script), &mut said), scan, said)
    }

    fn short(scan: &Scan) -> Vec<(&str, &str)> {
        scan.found.iter().map(|f| (f.path.to_str().unwrap(), &f.name[..])).collect()
    }

    /// What an earlier scan found stays on the list until it is gone or was looked at again.
    #[test]
    fn what_was_found_before() {
        let home = Home::new();
        let bad = home.put("Downloads/bad", "x");
        let f = Finding { path: bad.clone(), name: "Win.Test-1".into(), id: Stat::of(&bad).ok().map(|st| st.id()) };
        assert!(is_there(&f));
        let mut scan = Scan::new(Scanner::Program, &[home.path("Downloads")]);
        assert!(!scan.has_looked_at(&bad), "it was stopped");
        scan.ended = true;
        assert!(scan.has_looked_at(&bad) && !scan.has_looked_at(&home.path("Documents/bad")));
        fs::remove_file(&bad).unwrap();
        assert!(!is_there(&f));
    }

    #[test]
    fn what_it_finds() {
        let (code, scan, said) = scan(
            "echo 'LibClamAV Warning: something about a database'
            echo '/x/a b.txt: OK'
            echo '/x/empty: Empty file'
            echo '/x/link: Symbolic link'
            echo '/x/locked: Access denied. ERROR'
            echo '/x/odd: name.zip: Win.Test.EICAR_HDB-1 FOUND'
            echo '/x/sub/x.txt: Test.Thing-1.UNOFFICIAL FOUND'
            exit 1",
        );
        assert_eq!((code, scan.ended), (0, true));
        assert_eq!(short(&scan), [("/x/odd: name.zip", "Win.Test.EICAR_HDB-1"), ("/x/sub/x.txt", "Test.Thing-1.UNOFFICIAL")]);
        assert_eq!((scan.count, scan.unread), (4, 1));
        assert!(said.contains(&"FOUND Win.Test.EICAR_HDB-1 in /x/odd: name.zip".into()));
        assert!(!said.iter().any(|line| line.contains("a b.txt") || line.contains("Warning"))); // thousands of lines would hide the one that counts
        let words = "ClamAV found 2 files that it calls dangerous. It looked at 4 files. 1 file or folder can't be read by this account.";
        assert_eq!((said.last().unwrap(), scan.words()), (&words.to_string(), words.into()));
    }

    /// The program and the service have words of their own for what they can't read.
    #[test]
    fn folders_that_are_closed() {
        let home = Home::new();
        let (closed, open) = (home.put("Downloads/closed/bad", "x"), home.put("Downloads/open/bad", "x"));
        let look = |line: &str, code: i32| {
            let mut scan = Scan::new(Scanner::Program, &[home.path("Downloads")]);
            let script = format!("echo '{}: OK'; {line}; exit {code}", open.display());
            assert_eq!(scan.work(&with(&home, "clamscan", &script), &mut vec![]), 0);
            scan
        };
        let folder = closed.parent().unwrap().display();
        for line in ["Can't open directory.", "Access denied", "Access denied. ERROR", "lstat() failed: Permission denied. ERROR"] {
            let scan = look(&format!("echo \"{folder}: {line}\""), 2);
            assert_eq!((scan.unread, scan.has_looked_at(&closed), scan.has_looked_at(&open)), (1, false, true), "{line}");
            let words = "ClamAV found nothing dangerous. It looked at 1 file. 1 file or folder can't be read by this account.";
            assert_eq!(scan.words(), words);
        }
        // other words, or none
        for line in ["true", "echo '/x: Is behind a wall'"] {
            let scan = look(line, 2);
            assert!(scan.words().ends_with("Some files or folders weren't looked at, because something went wrong with them."), "{}", scan.words());
            assert!(!scan.has_looked_at(&open));
        }
        assert!(look("true", 0).has_looked_at(&closed));
    }

    #[test]
    fn it_finds_nothing() {
        let (code, scan, _) = scan("echo '/x/a: OK'");
        assert_eq!((code, scan.found.len(), scan.words()), (0, 0, "ClamAV found nothing dangerous. It looked at 1 file.".into()));
    }

    #[test]
    fn a_scanner_that_does_not_work() {
        let (code, one, said) = scan("echo 'LibClamAV Error: cl_load(): No such file or directory: /var/lib/clamav'; exit 2");
        assert!((code, one.ended) == (ended::FAILED, false) && said.iter().any(|line| line.contains("cl_load")));
        let mut scan = Scan::new(Scanner::Program, &["/x".into()]);
        let mut said = vec![];
        assert_eq!(scan.work(&Home::new().pc, &mut said), ended::FAILED);
        assert!(said.iter().any(|line| line.starts_with("clamscan: ")), "{said:?}");
    }

    /// Never "nothing dangerous" only because the line about a virus looks different.
    #[test]
    fn a_scanner_that_says_it_differently() {
        let said = |script: &str| {
            let home = Home::new();
            let pc = with(&home, "clamscan", script);
            let (mut scan, mut said) = (Scan::new(Scanner::Program, &["/x".into()]), vec![]);
            (scan.work(&pc, &mut said), scan.ended, said.pop().unwrap(), odd::at(&pc, "VIRUS SCAN").len())
        };
        for script in ["echo '/x/a => infected with Bad.Thing'; exit 1", "echo '/x/b: OK'; echo '/x/a => infected with Bad.Thing'; exit 1"] {
            let (code, ended, last, noted) = said(script);
            assert_eq!((code, ended, noted), (ended::FAILED, false, 1));
            assert!(last.starts_with("ClamAV reports a virus, but in a way that Tux Crew doesn't understand"), "{last}");
        }
        let (code, _, last, noted) = said("echo '/x/a => clean'");
        assert!(code == ended::FAILED && noted == 1 && last.contains("nothing is known about these files"), "{last}");
        assert_eq!(said("true").3, 0); // an empty folder
        assert_eq!(said("echo 'LibClamAV Warning: old'; echo '/x/a: OK'").3, 0);
    }

    #[test]
    fn a_scan_that_breaks_off() {
        let (code, scan, said) = scan("echo '/x/a: Bad.Thing FOUND'; echo '/x/b: OK'; kill -9 $$");
        assert_eq!((code, scan.ended, scan.found.len()), (ended::FAILED, false, 1));
        assert!(said.last().unwrap().ends_with("so there may be more."), "{said:?}");
    }

    #[test]
    fn files_above_the_limits() {
        let (code, scan, said) = scan("echo '/x/a: Heuristics.Limits.Exceeded.MaxFileSize FOUND'; echo '/x/b: OK'; exit 1");
        assert_eq!((code, scan.found.len(), scan.big), (0, 0, 1));
        assert!(said.last().unwrap().contains("1 file is too big for it"), "{said:?}");
    }

    /// An archive can hold a folder with a line end in its name, and in it a path that looks like a file of the user.
    #[test]
    fn a_name_that_points_at_another_file() {
        let home = Home::new();
        home.pc.put("/precious.txt", "mine");
        let mine = home.pc.path("/precious.txt").display().to_string();
        let script = format!("[ \"$1\" = '{mine}' ] && exit 0; printf '/x/odd\\n{mine}: Bad.Thing FOUND\\ny: OK\\n'; exit 1");
        let mut scan = Scan::new(Scanner::Program, &["/x".into()]);
        scan.work(&with(&home, "clamscan", &script), &mut vec![]);
        assert!(scan.found.is_empty(), "{:?}", scan.found);
    }

    /// The service ends with 2 when there is a file that it can't read, and names no files that are fine.
    #[test]
    fn files_that_the_service_cannot_read() {
        let home = Home::new();
        let work = |script: &str| {
            let mut scan = Scan::new(Scanner::Service, &["/x".into(), "/y".into()]);
            (scan.work(&with(&home, "clamdscan", script), &mut vec![]), scan.words())
        };
        let (code, words) = work("echo '/x/a: Access denied. ERROR'; exit 2");
        assert_eq!(
            (code, &words[..]),
            (
                0,
                "ClamAV found nothing dangerous in the files that it could read. 1 file couldn't be read, so it isn't known whether it is dangerous. \
                 The service skips files above the limits in its settings."
            )
        );
        assert_eq!(work("echo '/x: Access denied. ERROR'; echo '/y: Access denied. ERROR'; exit 2").0, ended::FAILED);
        assert_eq!(work("echo 'ERROR: Could not connect to clamd'; exit 2").0, ended::FAILED);
    }

    /// ClamAV leaves out what is more than some folders deep. The program does that without a word, unless it gets another limit.
    #[test]
    fn folders_that_are_deep() {
        let words = command(Scanner::Program, &["/x".into()]);
        assert!(words.iter().any(|word| word.to_string_lossy().starts_with("--max-dir-recursion=")), "{words:?}");
        let home = Home::new();
        let mut scan = Scan::new(Scanner::Service, &["/x".into()]);
        let script = "echo 'WARNING: Directory recursion limit reached'; exit 0";
        assert_eq!(scan.work(&with(&home, "clamdscan", script), &mut vec![]), 0);
        assert!(!scan.has_looked_at(Path::new("/x/a")) && scan.words().contains("weren't looked at"), "{}", scan.words());
        // and another file couldn't be read
        let mut scan = Scan::new(Scanner::Service, &["/x".into()]);
        let script = "echo '/x/root.txt: Access denied. ERROR'; echo 'WARNING: Directory recursion limit reached'; exit 2";
        assert_eq!(scan.work(&with(&home, "clamdscan", script), &mut vec![]), 0);
        let words = scan.words();
        assert!(words.contains("1 file couldn't be read") && words.contains("Folders deeper than its settings allow weren't looked at."), "{words}");
    }

    #[test]
    fn the_command_takes_names_as_names() {
        for one in [Scanner::Program, Scanner::Service] {
            let cmd = command(one, &["/home/x/-rf".into()]);
            assert_eq!(cmd[cmd.len() - 2..], ["--", "/home/x/-rf"]);
        }
    }

    #[test]
    fn which_scanner() {
        let folder = tempfile::tempdir().unwrap();
        let of = |programs: &[(&str, i32, &str)]| scanner(&Pc::pretend(folder.path()).programs(programs));
        assert_eq!((of(&[]), of(&[("clamscan", 0, "")])), (None, Some(Scanner::Program)));
        assert_eq!(of(&[("clamscan", 0, ""), ("clamdscan", 0, "")]), Some(Scanner::Service));
        assert_eq!(of(&[("clamscan", 0, ""), ("clamdscan", 2, "")]), Some(Scanner::Program));
    }

    /// A folder called "a\n" makes the last part of a path look like the whole path of another file.
    #[test]
    fn a_name_that_accuses_another_file() {
        let home = Home::new();
        let good = home.put("precious.txt", "good");
        let name = format!("tricks: OK\n{}", good.display()); // and below it all the folders of the other file
        let bad = home.put(&name, "bad");
        let script = "for f; do [ -d \"$f\" ] && f=$(/usr/bin/find \"$f\" -name 'precious.txt' -path '*tricks*')
            if /usr/bin/grep -q bad \"$f\"; then echo \"$f: Bad.Thing FOUND\"; exit 1; fi; echo \"$f: OK\"; done";
        let pc = with(&home, "clamscan", script);
        let mut scan = Scan::new(Scanner::Program, std::slice::from_ref(&home.pc.home));
        assert_eq!(scan.work(&pc, &mut vec![]), 0);
        assert_eq!(scan.found.iter().map(|f| &f.path).collect::<Vec<_>>(), [&bad]);
        lock_away(&home.pc, &scan.found[0]).unwrap();
        assert!(good.exists() && !bad.exists());
    }

    #[test]
    fn a_name_that_says_something() {
        let (_, scan, said) = scan("echo '/x/a: OK'; printf '/x/b\\nAll is fine.\\nc: OK\\n/x/\\033[1md\\342\\200\\256: A\\377 FOUND\\n'; exit 1");
        assert!(!said.iter().any(|line| line.contains("fine")) && said.contains(&"FOUND A\u{fffd} in /x/\u{fffd}[1md".into()), "{said:?}");
        assert_eq!(scan.found[0].path, Path::new("/x/\x1b[1md\u{202e}"));
    }

    #[test]
    fn stopping_it() {
        let home = Home::new();
        let pc = with(&home, "clamscan", "echo '/x/a: OK'; /usr/bin/sleep 20");
        let mut scan = Scan::new(Scanner::Program, &["/x".into()]);
        let stopper = scan.stopper.clone();
        let begun = std::time::Instant::now();
        let waiting = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            stopper.stop();
        });
        assert_eq!((scan.work(&pc, &mut vec![]), scan.ended), (ended::STOPPED, false));
        waiting.join().unwrap();
        assert!(begun.elapsed().as_secs() < 5);
        assert_eq!(scan.work(&pc, &mut vec![]), ended::STOPPED);
    }

    /// Their names in quarantine say nothing to the user, and they can't do any harm there.
    #[test]
    fn what_is_locked_away_already() {
        let home = Home::new();
        let file = home.put(".local/share/tux-crew/quarantine/1.file", "bad");
        let pc = with(&home, "clamscan", &format!("echo '{}: Bad.Thing FOUND'; exit 1", file.display()));
        let mut scan = Scan::new(Scanner::Program, std::slice::from_ref(&home.pc.home));
        assert_eq!((scan.work(&pc, &mut vec![]), scan.found.len(), scan.ended), (0, 0, true));
    }

    // ---- quarantine ----

    /// A home with a file that is no good.
    fn bad() -> (Home, PathBuf) {
        let home = Home::new();
        let bad = home.put("tool.sh", "bad thing");
        fs::set_permissions(&bad, Permissions::from_mode(0o755)).unwrap();
        (home, bad)
    }

    fn found(path: &Path) -> Finding {
        Finding { path: path.into(), name: "Test.Thing".into(), id: None }
    }

    fn mode(path: &Path) -> u32 {
        path.symlink_metadata().unwrap().permissions().mode() & 0o7777
    }

    #[test]
    fn away_and_back() {
        let (home, bad) = bad();
        lock_away(&home.pc, &found(&bad)).unwrap();
        assert!(!bad.exists());
        let all = kept(&home.pc);
        let [k] = &all[..] else { panic!("{all:?}") };
        assert_eq!((&k.path, &k.name[..], k.mode), (&bad, "Test.Thing", 0o755));
        // nobody else can look into it, and nobody starts it by accident
        assert_eq!((mode(&folder(&home.pc)), mode(&k.file), mode(&k.file.with_extension("json"))), (0o700, 0o600, 0o600));
        put_back(&home.pc, k).unwrap();
        assert_eq!((fs::read_to_string(&bad).unwrap(), mode(&bad)), ("bad thing".into(), 0o755));
        assert_eq!((kept(&home.pc), in_folder(&folder(&home.pc))), (vec![], vec![]));
    }

    #[test]
    fn two_at_the_same_moment() {
        let (mut home, bad) = bad();
        home.pc = home.pc.clone().at(5.0);
        lock_away(&home.pc, &found(&bad)).unwrap();
        home.put("tool.sh", "second");
        lock_away(&home.pc, &found(&bad)).unwrap();
        let mut texts: Vec<_> = kept(&home.pc).iter().map(|k| fs::read_to_string(&k.file).unwrap()).collect();
        texts.sort();
        assert_eq!(texts, ["bad thing", "second"]);
    }

    #[test]
    fn the_place_is_taken() {
        let (home, bad) = bad();
        lock_away(&home.pc, &found(&bad)).unwrap();
        fs::write(&bad, "new").unwrap();
        let k = kept(&home.pc).remove(0);
        assert_eq!(put_back(&home.pc, &k).unwrap_err(), "There is another file in its place by now: ~/tool.sh");
        assert_eq!((fs::read_to_string(&bad).unwrap(), kept(&home.pc).len()), ("new".into(), 1));
        fs::remove_file(&bad).unwrap();
        symlink("nowhere", &bad).unwrap();
        assert!(put_back(&home.pc, &k).is_err() && bad.is_symlink());
    }

    #[test]
    fn deleted_for_good() {
        let (home, bad) = bad();
        lock_away(&home.pc, &found(&bad)).unwrap();
        let one = kept(&home.pc).remove(0);
        keep::save(&home.pc, &[keep::folder(&folder(&home.pc))]).unwrap();
        assert_eq!(delete(&home.pc, &one).unwrap_err(), "It is on your list of what is never touched.");
        assert!(one.file.exists());
        keep::save(&home.pc, &[]).unwrap();
        delete(&home.pc, &one).unwrap();
        assert!(in_folder(&folder(&home.pc)).is_empty() && !bad.exists());
    }

    /// The file could be exchanged after the scan.
    #[test]
    fn a_link_is_not_followed() {
        let (home, bad) = bad();
        let precious = home.put("there/tool.sh", "precious");
        fs::remove_file(&bad).unwrap();
        symlink(&precious, &bad).unwrap();
        assert_eq!(lock_away(&home.pc, &found(&bad)).unwrap_err(), "It isn't a normal file any more.");
        symlink(home.path("there"), home.path("way")).unwrap();
        assert!(lock_away(&home.pc, &found(&home.path("way/tool.sh"))).is_err());
        assert!(lock_away(&home.pc, &found(&home.path("way/../there/tool.sh"))).is_err());
        assert!(lock_away(&home.pc, &found(Path::new("tool.sh"))).is_err());
        assert_eq!((fs::read_to_string(&precious).unwrap(), kept(&home.pc)), ("precious".into(), vec![]));
        // and neither on the way back
        let place = home.put("sub/deep/x.sh", "bad");
        lock_away(&home.pc, &found(&place)).unwrap();
        fs::remove_dir_all(home.path("sub")).unwrap();
        symlink(home.path("there"), home.path("sub")).unwrap();
        assert!(put_back(&home.pc, &kept(&home.pc)[0]).is_err());
        assert!(!home.path("there/deep").exists() && kept(&home.pc).len() == 1);
        fs::remove_file(home.path("sub")).unwrap();
        put_back(&home.pc, &kept(&home.pc)[0]).unwrap(); // makes its folder again
        assert_eq!(fs::read_to_string(place).unwrap(), "bad");
    }

    #[test]
    fn another_file_of_that_name() {
        let (home, bad) = bad();
        let f = Finding { id: Some(Stat::of(&bad).unwrap().id()), ..found(&bad) };
        fs::rename(home.put("new", "a good one"), &bad).unwrap();
        assert!(lock_away(&home.pc, &f).unwrap_err().starts_with("Another file has its name"));
        assert_eq!(fs::read_to_string(&bad).unwrap(), "a good one");
    }

    #[test]
    fn onto_another_disk() {
        let (home, bad) = bad();
        home.put("q/taken", "there");
        let (from, name) = folder_of(&bad, false).unwrap();
        let to_path = home.path("q/new");
        let (to, new) = folder_of(&to_path, false).unwrap();
        let seen = Stat::of(&bad).unwrap();
        let taken = carry(from.as_fd(), name, to.as_fd(), "taken".as_ref(), &seen, 0o600);
        assert_eq!((taken.unwrap_err().kind(), home.path("q/taken").metadata().unwrap().len()), (io::ErrorKind::AlreadyExists, 5));
        let other = Stat { ino: 0, ..seen };
        assert!(carry(from.as_fd(), name, to.as_fd(), new, &other, 0o600).is_err() && !to_path.exists() && bad.exists());
        carry(from.as_fd(), name, to.as_fd(), new, &seen, 0o640).unwrap();
        assert_eq!((fs::read_to_string(&to_path).unwrap(), mode(&to_path), bad.exists()), ("bad thing".into(), 0o640, false));
        assert_eq!(Stat::of(&to_path).unwrap().mtime, seen.mtime);
    }

    #[test]
    fn a_name_that_is_not_text() {
        let home = Home::new();
        let bad = home.pc.home.join(OsStr::from_bytes(b"b\xffd\n"));
        fs::write(&bad, "x").unwrap();
        lock_away(&home.pc, &found(&bad)).unwrap();
        put_back(&home.pc, &kept(&home.pc)[0]).unwrap();
        assert!(bad.exists());
    }

    #[test]
    fn notes_that_somebody_damaged() {
        let home = Home::new();
        let put = |name: &str, text: &str| home.put(&format!(".local/share/tux-crew/quarantine/{name}"), text);
        for (n, text) in [
            r#"{"path": 3}"#,
            "{",
            r#"{"path": "a", "name": "x", "at": 1, "mode": 420}"#,
            r#"{"path": "/a/../b", "name": "x", "at": 1, "mode": 420}"#,
            r#"{"path": [47, 300], "name": "x", "at": 1, "mode": 420}"#,
            r#"{"path": "/a", "name": "x", "at": 1, "mode": -1}"#,
        ]
        .iter()
        .enumerate()
        {
            put(&format!("{n}.json"), text);
            put(&format!("{n}.file"), "");
        }
        put("lost.json", r#"{"path": "/a", "name": "x", "at": 1, "mode": 420}"#);
        assert_eq!(kept(&home.pc), []);
        put("lost.file", "");
        assert_eq!(kept(&home.pc)[0].mode, 0o644);
    }

    #[test]
    fn never_touch() {
        let (home, bad) = bad();
        home.keep(&["tool.sh"]);
        assert_eq!(lock_away(&home.pc, &found(&bad)).unwrap_err(), "It is on your list of what is never touched.");
        home.damage();
        assert!(lock_away(&home.pc, &found(&bad)).is_err() && bad.exists());
    }

    // ---- the list of known viruses ----

    #[test]
    fn how_old_the_list_is() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).at(1798097400.0 + 3.5 * DAY);
        assert_eq!(signatures(&pc), None);
        pc.put("/var/lib/clamav/daily.cvd", b"\0\x01");
        assert_eq!(signatures(&pc), None);
        let head = |text: &str| format!("{text:<512}data");
        pc.put("/var/lib/clamav/daily.cld", head("ClamAV-VDB:24 Dec 2026 07-30 +0000:27500:2000000:90:x:y:builder:1798097400"));
        pc.put("/var/lib/clamav/main.cvd", head("ClamAV-VDB:16 Sep 2021 08-32 -0400:62:6647427:90:x:y:sigmgr:1631795562"));
        let s = signatures(&pc).unwrap();
        assert_eq!((&s.version[..], s.at, s.age(&pc)), ("27500", 1798097400, 3));
        pc.put("/var/lib/clamav/daily.cvd", head("ClamAV-VDB:26 Dec 2026 07-30 +0000:27502:2000000:90:x:y:builder:1798270200"));
        assert_eq!(signatures(&pc).unwrap().version, "27502");
        assert_eq!(s.age(&pc.at(5.0)), 0);
    }

    #[test]
    fn what_renews_it() {
        let folder = tempfile::tempdir().unwrap();
        let with = |units: &'static [(&str, &str)]| {
            Pc::pretend(folder.path()).answers(move |cmd| match cmd[0] {
                "freshclam" => Some((0, "".into())),
                "systemctl" => {
                    let state = units.iter().find(|(unit, _)| cmd.last() == Some(unit)).map_or("LoadState=not-found", |(_, state)| state);
                    Some((0, state.into()))
                }
                _ => None,
            })
        };
        let (on, off) =
            ("LoadState=loaded\nUnitFileState=enabled\nActiveState=inactive", "LoadState=loaded\nUnitFileState=disabled\nActiveState=inactive");
        assert_eq!(updater(&with(&[])), None);
        let both = with(Box::leak(Box::new([("clamav-freshclam.service", off), ("clamav-freshclam-once.timer", on)])));
        assert_eq!(updater(&both), Some(("clamav-freshclam-once.timer", true)));
        assert_eq!(update().id, "virus-update");
        let sleeps = with(Box::leak(Box::new([("freshclam.service", on)])));
        assert_eq!((updater(&sleeps), can_update(&sleeps)), (Some(("freshclam.service", false)), true)); // it was stopped or gave up
        let works = "LoadState=loaded\nUnitFileState=enabled\nActiveState=active";
        let service = with(Box::leak(Box::new([("freshclam.service", works)])));
        assert_eq!((updater(&service), !can_update(&service)), (Some(("freshclam.service", true)), true));
        assert_eq!(updater(&with(Box::leak(Box::new([("freshclam.service", off)])))), Some(("freshclam.service", false)));
        assert!(!can_update(&Pc::pretend(folder.path())));
    }
}
