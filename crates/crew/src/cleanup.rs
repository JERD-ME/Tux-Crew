// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Finding and deleting files for the Privacy page. No window code in here.
//!
//! Everything here runs as the user and stays inside the home folder. Options outside it (`Fix.root`) run in the admin helper, which has its
//! own fixed list. Rules for both:
//! - An option deletes only what its preview showed.
//! - Symbolic links are never followed: a link is left alone, or removed itself, never its target.
//! - Files of a program that is running are left alone.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::ops::Range;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use nix::fcntl::{AtFlags, FcntlArg, OFlag};
use nix::sys::stat::Mode;
use nix::unistd::{AccessFlags, UnlinkatFlags};
use regex::bytes::Regex;
use serde_json::Value;

use crate::files;
use crate::keep::{self, Guard, Unreadable};
use crate::pc::{Emit, Pc};
use crate::sqlite::{Database, How};
use crate::step::{Fix, Job, ended, job};
use crate::text::{human, reason};
use crate::{tr, trn};

pub const DAY: f64 = 86400.0;

/// The groups of the Privacy page, in their order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub enum Group {
    Traces,
    Browsers,
    #[default]
    Apps,
    System,
    /// What can't be brought back. Nothing of it may ever stand in another group.
    Permanent,
}

impl Group {
    pub const ALL: [Group; 5] = [Group::Traces, Group::Browsers, Group::Apps, Group::System, Group::Permanent];

    /// As it stands in `Fix.group`.
    pub fn word(self) -> &'static str {
        match self {
            Group::Traces => "traces",
            Group::Browsers => "browsers",
            Group::Apps => "apps",
            Group::System => "system",
            Group::Permanent => "permanent",
        }
    }

    pub fn of(word: &str) -> Option<Group> {
        Group::ALL.into_iter().find(|g| g.word() == word)
    }

    /// Its title, and what it is about.
    pub fn words(self) -> (String, String) {
        match self {
            Group::Traces => (tr!("History and recent files"), tr!("Lists of what you typed and opened. Your files stay.")),
            Group::Browsers => (tr!("Browsers and mail"), tr!("Close the program first. Passwords and bookmarks are not in this group.")),
            Group::Apps => (tr!("Apps"), tr!("Caches, logs and crash reports. Apps make new ones when they need them.")),
            Group::System => (tr!("System"), tr!("Needs your password. Trash, package caches and unused packages are on the Check-up page.")),
            Group::Permanent => (
                tr!("Permanent loss"),
                tr!(
                    "Things you may want to keep: passwords, bookmarks, address books, settings, screenshots, data of removed apps. They can't be brought back unless you have a backup."
                ),
            ),
        }
    }
}

// ---------- finding ------------------------------------------------------------

/// Paths below the home folder. A part of it is a name, or fits several names with * ? and [ ].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Pattern(Vec<Part>);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Part {
    Name(OsString),
    Like(String),
}

impl From<&str> for Pattern {
    fn from(text: &str) -> Pattern {
        Pattern::default().join(text)
    }
}
impl From<String> for Pattern {
    fn from(text: String) -> Pattern {
        text.as_str().into()
    }
}
impl From<&Pattern> for Pattern {
    fn from(pattern: &Pattern) -> Pattern {
        pattern.clone()
    }
}

impl Pattern {
    /// Fits only this path below the home folder, whatever is in its name.
    pub fn exact(path: &Path) -> Pattern {
        Pattern(path.components().filter(|c| *c != Component::CurDir).map(|c| Part::Name(c.as_os_str().into())).collect())
    }

    /// The same for a whole path. One that isn't below the home folder fits nothing.
    pub fn inside(pc: &Pc, path: &Path) -> Pattern {
        path.strip_prefix(&pc.home).map_or_else(|_| Pattern(vec![Part::Name("..".into())]), Pattern::exact)
    }

    pub fn join(&self, more: &str) -> Pattern {
        let part = |text: &str| if text.contains(['*', '?', '[']) { Part::Like(text.into()) } else { Part::Name(text.into()) };
        Pattern(self.0.iter().cloned().chain(more.split('/').filter(|p| !matches!(*p, "" | ".")).map(part)).collect())
    }

    /// With one more folder or file, whatever is in its name.
    pub fn with(&self, name: &OsStr) -> Pattern {
        Pattern(self.0.iter().cloned().chain([Part::Name(name.into())]).collect())
    }

    pub fn parent(&self) -> Pattern {
        Pattern(self.0[..self.0.len().saturating_sub(1)].to_vec())
    }

    /// The first part of it, up to where it can fit more than one folder, and never all of it.
    pub fn firm(&self) -> PathBuf {
        self.parent().0.iter().map_while(|p| if let Part::Name(name) = p { Some(name) } else { None }).collect()
    }

    /// For looking at it, not for finding files.
    pub fn text(&self) -> String {
        let text = |part: &Part| match part {
            Part::Name(name) => name.to_string_lossy().into_owned(),
            Part::Like(like) => like.clone(),
        };
        self.0.iter().map(text).collect::<Vec<_>>().join("/")
    }
}

/// Does the name fit? As in a shell, only that * fits names with a dot in front as well.
fn fits(like: &[u8], name: &[u8]) -> bool {
    match like {
        [] => name.is_empty(),
        [b'*', rest @ ..] => (0..=name.len()).any(|n| fits(rest, &name[n..])),
        [b'?', rest @ ..] => name.first().is_some_and(|first| {
            let size = if first.is_ascii() { 1 } else { 1 + name[1..].iter().take_while(|b| **b & 0xc0 == 0x80).count() };
            fits(rest, &name[size..])
        }),
        [b'[', rest @ ..] if rest.iter().skip(1).any(|b| *b == b']') => {
            let end = rest.iter().skip(1).position(|b| *b == b']').map_or(0, |n| n + 1);
            let (set, not) = rest[..end].strip_prefix(b"!").map_or((&rest[..end], false), |set| (set, true));
            name.first().is_some_and(|c| in_set(set, *c) != not) && fits(&rest[end + 1..], &name[1..])
        }
        [c, rest @ ..] => name.first() == Some(c) && fits(rest, &name[1..]),
    }
}

/// "a-f" stands for all from a to f.
fn in_set(set: &[u8], c: u8) -> bool {
    match set {
        [from, b'-', to, rest @ ..] => (*from..=*to).contains(&c) || in_set(rest, c),
        [one, rest @ ..] => *one == c || in_set(rest, c),
        [] => false,
    }
}

/// Paths under the home folder that match, never passing through a symbolic link.
pub fn find(pc: &Pc, pattern: impl Into<Pattern>) -> Vec<PathBuf> {
    let Pattern(parts) = pattern.into();
    let mut found = vec![pc.home.clone()];
    for (n, part) in parts.iter().enumerate() {
        let last = n + 1 == parts.len();
        let names_in = |folder: &Path| -> Vec<OsString> {
            match part {
                Part::Name(name) if name == ".." || name == "/" => vec![],
                Part::Name(name) => vec![name.clone()],
                Part::Like(like) => fs::read_dir(folder)
                    .map(|all| all.flatten().map(|e| e.file_name()).filter(|name| fits(like.as_bytes(), name.as_bytes())).collect())
                    .unwrap_or_default(),
            }
        };
        // a link to a folder is not a folder here
        let there = |p: &PathBuf| p.symlink_metadata().is_ok_and(|m| last || m.is_dir());
        found = found.iter().flat_map(|folder| names_in(folder).into_iter().map(|name| folder.join(name))).filter(there).collect();
    }
    found.sort();
    found
}

/// Databases and the side files that can hold the same data.
pub fn with_sqlite(names: &[&str]) -> Vec<String> {
    names.iter().flat_map(|n| ["", "-wal", "-shm", "-journal"].map(|end| format!("{n}{end}"))).collect()
}

/// Without "." and "..", only from what is written: no link is followed.
pub fn normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if out.file_name().is_some_and(|n| n != "..") => {
                out.pop();
            }
            Component::ParentDir if out.has_root() => {}
            part => out.push(part),
        }
    }
    out
}

/// The part after the home folder, or nothing for a path that is somewhere else.
pub fn below_home(pc: &Pc, path: &Path) -> Option<PathBuf> {
    let path = Some(normal(path)).filter(|p| p.is_absolute())?;
    // /home can be a link to /var/home
    [pc.home.clone(), files::real_path(&pc.home)].iter().find_map(|home| path.strip_prefix(home).ok()).map(PathBuf::from)
}

/// A folder such as DOWNLOAD, which has another name in each language, as a path below the home folder.
pub fn user_folder(pc: &Pc, kind: &str, usual: &str) -> PathBuf {
    let said = pc.run(["xdg-user-dir", kind]).1;
    below_home(pc, Path::new(&said)).filter(|p| p != Path::new("")).unwrap_or_else(|| usual.into())
}

/// The same as a whole path, and also when the settings of the desktop name one outside the home folder, such as on another disk. While that one
/// isn't there, it is the usual one.
pub fn user_place(pc: &Pc, kind: &str, usual: &str) -> PathBuf {
    let said = pc.run(["xdg-user-dir", kind]).1;
    let said = normal(Path::new(said.trim()));
    match below_home(pc, &said) {
        Some(inside) if inside != Path::new("") => pc.home.join(inside),
        None if said.is_absolute() && pc.path(&said).is_dir() => pc.path(&said),
        _ => pc.home.join(usual),
    }
}

/// Where something is mounted below the home folder.
pub fn mounts(pc: &Pc) -> HashSet<PathBuf> {
    mounts_below(pc, &pc.home)
}

fn mounts_below(pc: &Pc, base: &Path) -> HashSet<PathBuf> {
    let real = files::real_path(base); // /home can be a link
    let below = |place: PathBuf| place.strip_prefix(&real).ok().filter(|rest| *rest != Path::new("")).map(|rest| base.join(rest));
    files::mount_points(pc).into_iter().filter_map(below).collect()
}

/// A path for people. File names can hold anything, also line breaks and bytes that aren't text.
pub fn shown(pc: &Pc, path: &Path) -> String {
    let text = path.strip_prefix(&pc.home).map_or_else(|_| path.to_string_lossy().into_owned(), |rest| format!("~/{}", rest.to_string_lossy()));
    text.chars().map(|c| if c.is_control() { '\u{fffd}' } else { c }).collect()
}

// ---------- what is in use -------------------------------------------------------

/// What the disk says about a file, without following a link.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stat {
    pub dev: u64,
    pub ino: u64,
    pub mode: u32,
    pub size: u64,
    pub blocks: u64,
    /// How many names it has.
    pub names: u64,
    /// Seconds since 1970.
    pub atime: f64,
    pub mtime: f64,
    pub ctime: f64,
}

/// Which file it is, whatever it is called.
pub type Id = (u64, u64);

impl From<&Metadata> for Stat {
    fn from(m: &Metadata) -> Stat {
        let time = |seconds: i64, more: i64| seconds as f64 + more as f64 / 1e9;
        Stat {
            dev: m.dev(),
            ino: m.ino(),
            mode: m.mode(),
            size: m.size(),
            blocks: m.blocks(),
            names: m.nlink(),
            atime: time(m.atime(), m.atime_nsec()),
            mtime: time(m.mtime(), m.mtime_nsec()),
            ctime: time(m.ctime(), m.ctime_nsec()),
        }
    }
}

impl Stat {
    pub fn of(path: &Path) -> io::Result<Stat> {
        path.symlink_metadata().map(|m| (&m).into())
    }

    /// Of a name in a folder that is open.
    pub(crate) fn at(folder: BorrowedFd, name: &OsStr) -> io::Result<Stat> {
        let s = nix::sys::stat::fstatat(folder, name, AtFlags::AT_SYMLINK_NOFOLLOW)?;
        let time = |seconds: i64, more: i64| seconds as f64 + more as f64 / 1e9;
        Ok(Stat {
            dev: s.st_dev,
            ino: s.st_ino,
            mode: s.st_mode,
            size: s.st_size as u64,
            blocks: s.st_blocks as u64,
            names: s.st_nlink as u64,
            atime: time(s.st_atime, s.st_atime_nsec),
            mtime: time(s.st_mtime, s.st_mtime_nsec),
            ctime: time(s.st_ctime, s.st_ctime_nsec),
        })
    }

    pub fn id(&self) -> Id {
        (self.dev, self.ino)
    }

    fn is(&self, kind: libc::mode_t) -> bool {
        self.mode & libc::S_IFMT == kind
    }

    pub fn is_dir(&self) -> bool {
        self.is(libc::S_IFDIR)
    }

    pub fn is_file(&self) -> bool {
        self.is(libc::S_IFREG)
    }

    pub fn is_link(&self) -> bool {
        self.is(libc::S_IFLNK)
    }
}

/// The space it takes. Some file systems store tiny files without a block.
pub fn on_disk(st: &Stat) -> u64 {
    if st.blocks == 0 { st.size } else { st.blocks * 512 }
}

fn processes(pc: &Pc) -> Vec<PathBuf> {
    pc.list("/proc").into_iter().filter(|p| p.file_name().is_some_and(|n| n.as_bytes().first().is_some_and(u8::is_ascii_digit))).collect()
}

/// The name of a process and of its program file. Nothing for a process of another user, unless everyone is asked for.
///
/// Both, because a program can rename its process: Firefox can be "GeckoMain".
pub fn names_of(pc: &Pc, process: &Path, everyone: bool) -> HashSet<String> {
    let status = fs::read(process.join("status")).unwrap_or_default(); // nothing: it ended
    let status = String::from_utf8_lossy(&status);
    let owner = status.lines().find_map(|line| line.strip_prefix("Uid:")?.split_whitespace().next()?.parse::<u32>().ok());
    if !owner.is_some_and(|uid| everyone || uid == pc.uid) {
        return HashSet::new();
    }
    let first = status.lines().next().unwrap_or_default();
    let mut names = HashSet::from([first.strip_prefix("Name:").unwrap_or(first).trim().to_string()]);
    if let Ok(program) = fs::read_link(process.join("exe")) {
        let name = program.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let name = name.strip_suffix(" (deleted)").unwrap_or(&name);
        // NixOS puts a script in front of its programs
        names.extend(name.strip_prefix('.').and_then(|n| n.strip_suffix("-wrapped")).map(String::from));
        names.insert(name.into());
    }
    names
}

/// The device and inode of those that are files.
fn regular(names: impl IntoIterator<Item = PathBuf>) -> HashSet<Id> {
    names.into_iter().filter_map(|name| fs::metadata(name).ok()).filter(Metadata::is_file).map(|m| (m.dev(), m.ino())).collect()
}

/// Files that a program runs from or has mapped into its memory. It can have closed them since.
fn mapped(process: &Path) -> HashSet<PathBuf> {
    let table = fs::read(process.join("maps")).unwrap_or_default();
    let path = |line: &[u8]| line.iter().position(|b| *b == b'/').map(|at| PathBuf::from(OsStr::from_bytes(&line[at..])));
    table.split(|b| *b == b'\n').filter_map(path).collect()
}

/// What a program runs from, and which files it has open or in its memory.
pub(crate) fn opens(process: &Path) -> HashSet<PathBuf> {
    let open = fs::read_dir(process.join("fd")).into_iter().flatten().flatten().map(|f| f.path());
    open.chain([process.join("exe")]).filter_map(|link| fs::read_link(link).ok()).chain(mapped(process)).collect()
}

/// The user's programs at this moment, also those in Flatpak and Snap: their names and the files they have open.
pub struct Programs {
    pub names: HashSet<String>,
    /// Those that don't let us see their files, such as password managers.
    pub hidden: HashSet<String>,
    pub mine: Vec<PathBuf>,
    /// Open ones.
    files: HashSet<Id>,
    all: OnceLock<HashSet<Id>>,
}

impl Programs {
    pub fn now(pc: &Pc) -> Programs {
        let mut now = Programs { names: HashSet::new(), hidden: HashSet::new(), mine: vec![], files: HashSet::new(), all: OnceLock::new() };
        for process in processes(pc) {
            let names = names_of(pc, &process, false);
            if names.is_empty() {
                continue;
            }
            match fs::read_dir(process.join("fd")) {
                Ok(open) => now.files.extend(regular(open.flatten().map(|f| f.path()))),
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => now.hidden.extend(names.iter().cloned()),
                Err(_) => {} // it ended
            }
            now.names.extend(names);
            now.mine.push(process);
        }
        now
    }

    /// The open files.
    pub fn files(&self) -> &HashSet<Id> {
        &self.files
    }

    /// Also the files that they run from or have mapped into their memory. That takes a second to find out on a busy PC.
    pub fn in_use(&self) -> &HashSet<Id> {
        self.all.get_or_init(|| {
            let mapped: HashSet<PathBuf> = self.mine.iter().flat_map(|p| mapped(p)).collect();
            self.files.iter().copied().chain(regular(mapped)).collect()
        })
    }

    pub fn busy(&self, choice: &Choice) -> bool {
        called(&self.names, &choice.processes) || choice.folders.iter().any(|f| self.uses(f))
    }

    /// Is a file in this folder open, or locked by a program that doesn't let us see its files?
    pub fn uses(&self, folder: &Path) -> bool {
        let open = |e: fs::DirEntry| e.metadata().is_ok_and(|m| m.is_file() && self.files.contains(&(m.dev(), m.ino())));
        fs::read_dir(folder).is_ok_and(|mut all| all.any(|e| e.is_ok_and(open)))
            || LOCK_FILES.iter().any(|name| locked_by_program(&folder.join(name)))
    }
}

/// Firefox and the databases of Chrome keep a lock on these for as long as they run.
const LOCK_FILES: [&str; 5] = [".parentlock", "LOCK", "Site Characteristics Database/LOCK", "Local Storage/leveldb/LOCK", "Session Storage/LOCK"];

fn locked_by_program(path: &Path) -> bool {
    let Ok(file) = File::options().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW).open(path) else { return false };
    let mut question = libc::flock { l_type: libc::F_WRLCK as i16, l_whence: libc::SEEK_SET as i16, l_start: 0, l_len: 0, l_pid: 0 };
    nix::fcntl::fcntl(&file, FcntlArg::F_GETLK(&mut question)).is_ok() && question.l_type != libc::F_UNLCK as i16
}

/// Linux cuts the names of processes to 15 characters.
pub fn called<S: AsRef<str>>(names: &HashSet<String>, wanted: &[S]) -> bool {
    wanted.iter().map(AsRef::as_ref).any(|n| names.contains(n) || n.get(..15).is_some_and(|cut| names.contains(cut)))
}

pub fn running<S: AsRef<str>>(pc: &Pc, wanted: &[S], everyone: bool) -> bool {
    processes(pc).iter().any(|p| called(&names_of(pc, p, everyone), wanted))
}

/// Why nothing can be deleted safely, if this PC doesn't show which programs run or what is mounted. This app itself always runs.
pub fn blind(pc: &Pc, now: &Programs) -> Option<String> {
    let sees = !now.mine.is_empty() && !files::mount_points(pc).is_empty();
    (!sees).then(|| tr!("This PC doesn't show which programs are running or what is mounted in your folders, so nothing is deleted."))
}

// ---------- deleting -------------------------------------------------------------

/// People give these a disk or a subvolume of their own, and everything in them belongs to this PC.
const OWN_DISKS: [&str; 2] = [".cache", ".var"];

/// Which folders below the home folder are on another disk or mounted there.
pub struct Disks {
    home: PathBuf,
    mounted: HashSet<PathBuf>,
    seen: HashMap<PathBuf, bool>,
}

impl Disks {
    pub fn now(pc: &Pc) -> Disks {
        Disks { home: pc.home.clone(), mounted: mounts(pc), seen: HashMap::new() }
    }

    /// Is one of the folders on the way to it another disk or mounted there, such as a network drive in the Pictures folder?
    pub fn lead_away(&mut self, path: &Path) -> bool {
        let Some(folder) = path.parent().filter(|f| *f != self.home) else { return false };
        let Ok(rest) = folder.strip_prefix(&self.home) else { return false };
        if let Some(known) = self.seen.get(folder) {
            return *known;
        }
        let device = |p: &Path| p.metadata().ok().map(|m| m.dev());
        let other = || device(folder).zip(folder.parent().and_then(device)).is_some_and(|(a, b)| a != b);
        let own = OWN_DISKS.iter().any(|d| rest == Path::new(d));
        let away = !own && (self.mounted.contains(folder) || other()) || self.lead_away(folder);
        self.seen.insert(folder.into(), away);
        away
    }
}

/// These are in the cache folder, but nothing can make them again: files that rclone still has to upload, the editor's own record of your
/// changes in JetBrains programs and Android Studio, the environments that you made with Poetry, sign-ins, also those in the browser that an AI
/// uses with Playwright, your chats in an older LM Studio,
/// recordings for LeRobot, and work that a program saved on its own because you haven't yet, such as in Inkscape, Xournal++, Audacity, vim
/// and the GNOME scanner, the data that scripts for Deno keep, files that came over Bluetooth, and the history of a shell. The admin helper has the same for the caches of root.
static ONLY_COPY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?x) /rclone/(vfs(Meta)?|bisync)$ | /huggingface/((stored_)?tokens?|lerobot)$ | /lm-studio$ | /ms-playwright(-mcp|/mcp-(?-u:[^/])*|/daemon)$ | /chrome-devtools-mcp$ | /(JetBrains|Google)/(?-u:[^/])+/LocalHistory$
        | /pypoetry/virtualenvs$ | /deno/location_data$ | /obexd$ | /zsh/history$ | /audacity$ | \.sw[a-p]$ | (?i:auto-?sav|recover|unsaved|emergency-?sav)(?-u:[^/])*$",
    )
    .expect("a pattern that is tested")
});

/// Is this one of those that nothing can make again, although it is in a cache?
pub fn only_copy(path: &Path) -> bool {
    ONLY_COPY.is_match(path.as_os_str().as_bytes())
}

/// A link in a cache that leads to somewhere else is yours: you moved a big folder to another disk.
fn leads_out(link: &Path, top: &Path) -> bool {
    let target = fs::read_link(link).map(|to| normal(&link.parent().unwrap_or(link).join(to)));
    !target.is_ok_and(|to| to != top && to.starts_with(top))
}

/// Everything under a path, also the folders. See `entries`.
pub struct Entries {
    todo: Vec<PathBuf>,
    /// A folder that couldn't be read.
    shut: Option<PathBuf>,
    top: PathBuf,
    device: u64,
    mounted: HashSet<PathBuf>,
    cache: bool,
}

/// Everything under a path, also the folders. No details for what can't be read, is another disk or is mounted there.
/// idle: it is a cache, so leave out what isn't.
pub fn entries(pc: &Pc, path: &Path, idle: f64) -> Entries {
    let device = path.parent().and_then(|p| p.metadata().ok()).map(|m| m.dev());
    let todo = if device.is_some() { vec![path.into()] } else { vec![] };
    Entries { todo, shut: None, top: path.into(), device: device.unwrap_or(0), mounted: mounts(pc), cache: idle > 0.0 }
}

impl Iterator for Entries {
    type Item = (PathBuf, Option<Stat>);

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(folder) = self.shut.take() {
            return Some((folder, None));
        }
        loop {
            let path = self.todo.pop()?;
            let st = match Stat::of(&path) {
                Ok(st) => st,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => return Some((path, None)),
            };
            if self.cache && (only_copy(&path) || st.is_link() && leads_out(&path, &self.top)) {
                continue;
            }
            if st.dev != self.device || self.mounted.contains(&path) {
                return Some((path, None));
            }
            if st.is_dir() {
                match fs::read_dir(&path).and_then(|all| all.map(|e| e.map(|e| e.path())).collect::<io::Result<Vec<_>>>()) {
                    Ok(inside) => self.todo.extend(inside),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(_) => self.shut = Some(path.clone()),
                }
            }
            return Some((path, Some(st)));
        }
    }
}

/// Not open, and not used or changed in the last so many seconds.
fn rests(st: &Stat, idle: f64, used: &HashSet<Id>, now: f64) -> bool {
    if st.is_dir() {
        return st.mtime.max(st.ctime) < now - idle; // reading a folder doesn't count, because this app does it too
    }
    // Linux writes down that a file was read only when the last time was more than a day ago. So with "a day", it can have been read up to
    // a day later than it says
    (st.is_file() || st.is_link()) && !used.contains(&st.id()) && (st.atime + idle).max(st.mtime).max(st.ctime) < now - idle
}

/// Is everything in it at rest? Half a git repository or half an unpacked program is worse than none, so a folder in a
/// cache goes as a whole or not at all.
fn unused(pc: &Pc, path: &Path, idle: f64, used: &HashSet<Id>) -> bool {
    let may_change = |folder: &Path| nix::unistd::access(folder, AccessFlags::W_OK | AccessFlags::X_OK).is_ok();
    entries(pc, path, idle).all(|(path, st)| st.is_some_and(|st| rests(&st, idle, used, pc.now()) && (!st.is_dir() || may_change(&path))))
}

/// Every file under a path that may go.
pub fn walk(pc: &Pc, path: &Path, idle: f64, used: &HashSet<Id>) -> impl Iterator<Item = (PathBuf, Stat)> + use<> {
    let goes = idle == 0.0 || unused(pc, path, idle, used);
    let found = goes.then(|| entries(pc, path, idle));
    found.into_iter().flatten().filter_map(|(path, st)| Some((path, st.filter(|st| !st.is_dir())?)))
}

/// Does the file have the "immutable" or "append only" flag (chattr +i, +a)? Not even its owner can delete it then.
pub fn locked(path: &Path) -> bool {
    files::file_flags(path) & (files::IMMUTABLE | files::APPEND_ONLY) != 0
}

/// A word for a command that somebody types.
pub(crate) fn quoted(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "@%+=:,./-_".contains(c);
    if !text.is_empty() && text.chars().all(plain) { text.into() } else { format!("'{}'", text.replace('\'', "'\"'\"'")) }
}

pub fn locked_note(pc: &Pc, path: &Path) -> String {
    tr!(
        "{path} is locked, so it was left alone. Privacy tools lock history files on purpose, so that nothing new is saved in them. To unlock it: sudo chattr -i -a {path2}",
        path = shown(pc, path),
        path2 = quoted(&path.to_string_lossy())
    )
}

/// Folders in folders. More would need more open files than a program may have.
const DEEPEST: usize = 300;
/// So many mistakes of one kind are named.
const NAMED: u32 = 20;

const FOLDER: OFlag = OFlag::O_RDONLY.union(OFlag::O_DIRECTORY).union(OFlag::O_NOFOLLOW).union(OFlag::O_CLOEXEC);

/// Opens a folder in one that is open. Fails for a link.
pub(crate) fn open_folder(parent: BorrowedFd, name: &OsStr) -> io::Result<OwnedFd> {
    Ok(nix::fcntl::openat(parent, name, FOLDER, Mode::empty())?)
}

/// What is in an open folder, wherever its name leads to by now.
pub(crate) fn names_in(folder: &OwnedFd) -> io::Result<Vec<OsString>> {
    fs::read_dir(format!("/proc/self/fd/{}", folder.as_raw_fd()))?.map(|e| e.map(|e| e.file_name())).collect()
}

/// Opens the folder a path is in, one step at a time from the home folder, so no link on the way is followed.
fn open_parent(pc: &Pc, path: &Path) -> io::Result<OwnedFd> {
    open_parent_below(pc, &pc.home, path)
}

fn open_parent_below(pc: &Pc, base: &Path, path: &Path) -> io::Result<OwnedFd> {
    if Disks::now(pc).lead_away(path) && base == pc.home {
        return Err(io::Error::other(tr!("it is on another disk or in a folder that is mounted there")));
    }
    let outside = || io::Error::from_raw_os_error(libc::EPERM);
    let way = path.parent().and_then(|p| p.strip_prefix(base).ok()).ok_or_else(outside)?;
    let home = nix::fcntl::open(base, OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC, Mode::empty())?;
    way.components().try_fold(home, |folder, part| match part {
        Component::Normal(name) => open_folder(folder.as_fd(), name),
        _ => Err(outside()),
    })
}

/// Deletes these paths. Works on opened folders instead of path names: an app that swaps a folder for a link while
/// this runs can't lead it somewhere else.
pub fn delete(pc: &Pc, paths: &[PathBuf], idle: f64, emit: &mut dyn Emit) -> i32 {
    delete_below(pc, &pc.home, paths, idle, emit)
}

/// The same for paths in another folder than the home folder, such as a library of Steam on a second disk. The way to that folder itself may
/// lead over links.
pub fn delete_below(pc: &Pc, base: &Path, paths: &[PathBuf], idle: f64, emit: &mut dyn Emit) -> i32 {
    let never = match keep::guard(pc) {
        Ok(never) => never, // as it is now, not as it was when the list was made
        Err(e) => {
            emit.line(&e.to_string());
            return ended::KEPT;
        }
    };
    let now = Programs::now(pc);
    if let Some(why) = blind(pc, &now) {
        emit.line(&why);
        return ended::FAILED;
    }
    let used = if idle > 0.0 { now.in_use() } else { now.files() }; // finding what is only mapped takes a second, and matters for caches
    let mut work =
        Deletion { pc, base, emit, never, mounted: mounts_below(pc, base), used, idle, files: 0, freed: 0, failed: 0, kept: 0, spared: 0, opened: 0 };
    for target in paths {
        work.target(target);
    }
    let words = trn!("Deleted {n} file, {size}.", "Deleted {n} files, {size}.", work.files, size = human(work.freed));
    work.emit.line(&words);
    match work {
        Deletion { failed: 1.., .. } => ended::FAILED,
        Deletion { kept: 0, .. } => ended::DONE,
        Deletion { kept, spared, files: 0, .. } if kept == spared => ended::KEPT,
        Deletion { files: 1.., .. } => ended::PARTLY,
        Deletion { opened: 1.., .. } => ended::BLOCKED,
        _ => ended::LOCKED,
    }
}

struct Deletion<'a> {
    pc: &'a Pc,
    base: &'a Path,
    emit: &'a mut dyn Emit,
    never: Guard,
    mounted: HashSet<PathBuf>,
    used: &'a HashSet<Id>,
    idle: f64,
    files: u64,
    freed: u64,
    failed: u32,
    /// What stays for a good reason, and of these what is on the never-touch list and what is open.
    kept: u32,
    spared: u32,
    opened: u32,
}

impl Deletion<'_> {
    fn target(&mut self, target: &Path) {
        if self.idle > 0.0 && self.never.holds(target) {
            // such a folder goes as a whole or not at all
            (self.kept, self.spared) = (self.kept + 1, self.spared + 1);
            return self.emit.line(&tr!("{target} stays: a part of it is on your never-touch list.", target = shown(self.pc, target)));
        }
        if self.idle > 0.0 && !unused(self.pc, target, self.idle, self.used) {
            (self.kept, self.opened) = (self.kept + 1, self.opened + 1);
            return self.emit.line(&tr!("{target} is in use again, so it stays.", target = shown(self.pc, target)));
        }
        let opened = open_parent_below(self.pc, self.base, target).and_then(|parent| Ok((nix::sys::stat::fstat(&parent)?.st_dev, parent)));
        match opened {
            Ok((device, parent)) => self.remove(parent.as_fd(), target, device, target, 0),
            Err(e) => self.problem(&e, target, false),
        }
    }

    fn problem(&mut self, e: &io::Error, path: &Path, folder: bool) {
        let code = e.raw_os_error();
        if e.kind() == io::ErrorKind::NotFound || folder && code == Some(libc::ENOTEMPTY) && self.kept > 0 {
            return; // already gone, or it still holds what was kept
        }
        if code == Some(libc::EPERM)
            && let Some(lock) = [Some(path), path.parent()].into_iter().flatten().find(|p| locked(p))
        {
            self.kept += 1;
            if self.kept <= NAMED {
                self.emit.line(&locked_note(self.pc, lock));
            }
            return;
        }
        self.failed += 1;
        if self.failed <= NAMED {
            self.emit.line(&tr!("Couldn't delete {path}: {strerror}", path = shown(self.pc, path), strerror = reason(e)));
        }
    }

    /// parent: the folder that it is in. device: the disk that it has to be on. top: what was asked for.
    fn remove(&mut self, parent: BorrowedFd, path: &Path, device: u64, top: &Path, depth: usize) {
        let Some(name) = path.file_name() else { return };
        if self.never.covers(path) {
            (self.kept, self.spared) = (self.kept + 1, self.spared + 1);
            return self.emit.line(&tr!("{path} stays: {stays}.", path = shown(self.pc, path), stays = keep::stays()));
        }
        let st = match Stat::at(parent, name) {
            Ok(st) => st,
            Err(e) => return self.problem(&e, path, false),
        };
        if st.dev != device || self.mounted.contains(path) {
            self.kept += 1;
            return self.emit.line(&tr!("{path} stays: it is another disk or a folder that is mounted there.", path = shown(self.pc, path)));
        }
        if self.idle > 0.0 && (only_copy(path) || st.is_link() && leads_out(path, top)) {
            return;
        }
        if !st.is_dir() {
            return self.remove_file(parent, path, name, &st);
        }
        if depth > DEEPEST {
            self.failed += 1;
            let start: String = shown(self.pc, path).chars().take(200).collect();
            return self.emit.line(&tr!("Too deep to delete, so a part stays: {path}...", path = start));
        }
        if let Ok(inside) = open_folder(parent, name) {
            if !nix::sys::stat::fstat(&inside).is_ok_and(|now| (now.st_dev, now.st_ino) == st.id()) {
                self.kept += 1;
                return self.emit.line(&tr!("{item} stays: it isn't the one from the list any more.", item = shown(self.pc, path)));
            }
            // what can't be read stays, and removing the folder below says why
            for name in names_in(&inside).unwrap_or_default() {
                self.remove(inside.as_fd(), &path.join(name), st.dev, top, depth + 1);
            }
        }
        if self.idle > 0.0 && (depth == 0 || st.mtime.max(st.ctime) > self.pc.now() - self.idle) {
            return; // the folders that were asked for stay, and new ones
        }
        match nix::unistd::unlinkat(parent, name, UnlinkatFlags::RemoveDir) {
            Err(e) if self.idle == 0.0 => self.problem(&e.into(), path, true),
            _ => {} // with idle, a folder only goes if everything in it went
        }
    }

    fn remove_file(&mut self, parent: BorrowedFd, path: &Path, name: &OsStr, st: &Stat) {
        if self.idle > 0.0 && !rests(st, self.idle, self.used, self.pc.now()) {
            return; // made since the look at the whole folder
        }
        if self.used.contains(&st.id()) {
            (self.kept, self.opened) = (self.kept + 1, self.opened + 1);
            if self.opened <= NAMED {
                self.emit.line(&tr!("{path} stays: a program has it open.", path = shown(self.pc, path)));
            }
            return;
        }
        match nix::unistd::unlinkat(parent, name, UnlinkatFlags::NoRemoveDir) {
            // a file that also stands somewhere else keeps its space
            Ok(()) => (self.files, self.freed) = (self.files + 1, self.freed + if st.names > 1 { 0 } else { on_disk(st) }),
            Err(e) => self.problem(&e.into(), path, false),
        }
    }
}

// ---------- taking something out of a file ----------------------------------------

/// Something that has to leave a file, while the rest of the file stays.
#[derive(Clone)]
pub struct Edit {
    pub pattern: Pattern,
    /// Words for so many of them, such as "3 visited pages".
    pub counted: fn(usize) -> String,
    /// How many there are. Only reads.
    pub count: Arc<dyn Fn(&Pc, &Path) -> Result<usize, String> + Send + Sync>,
    pub remove: Arc<dyn Fn(&Pc, &Path) -> Result<(), String> + Send + Sync>,
}

/// Reads a file without following a link, neither on the way nor at its end.
fn read_file(pc: &Pc, path: &Path) -> Result<Vec<u8>, String> {
    let read = || -> io::Result<Vec<u8>> {
        let flags = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
        let mut file = File::from(nix::fcntl::openat(open_parent(pc, path)?, path.file_name().unwrap_or_default(), flags, Mode::empty())?);
        let mut data = vec![];
        file.read_to_end(&mut data)?;
        Ok(data)
    };
    read().map_err(|e| reason(&e))
}

/// The new content is there completely or not at all, also when the power fails.
pub fn replace_file(pc: &Pc, path: &Path, data: &[u8]) -> io::Result<()> {
    let parent = open_parent(pc, path)?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let st = Stat::at(parent.as_fd(), name)?;
    if !st.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let part = OsString::from_vec([b".", name.as_bytes(), b".part"].concat());
    let flags = OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_TRUNC | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let mut file = File::from(nix::fcntl::openat(&parent, part.as_os_str(), flags, Mode::S_IRUSR | Mode::S_IWUSR)?);
    let mut write = || -> io::Result<()> {
        nix::sys::stat::fchmod(&file, Mode::from_bits_truncate(st.mode))?;
        file.write_all(data)?;
        file.sync_all()?;
        Ok(nix::fcntl::renameat(&parent, part.as_os_str(), &parent, name)?)
    };
    let done = write();
    if done.is_err() {
        let _ = nix::unistd::unlinkat(&parent, part.as_os_str(), UnlinkatFlags::NoRemoveDir);
    }
    done
}

/// The names that lead to a part of a JSON file, from the outside to the inside.
pub type Keys = Vec<String>;

/// The part of a JSON file that these names lead to, if it is an object.
pub fn dig<'a, S: AsRef<str>>(data: &'a Value, keys: &[S]) -> Option<&'a serde_json::Map<String, Value>> {
    keys.iter().try_fold(data, |at, key| at.as_object()?.get(key.as_ref()))?.as_object()
}

/// pick: the parts of the file that must be emptied. The rest stays as it is written, byte by byte.
pub fn json_edit(pattern: Pattern, counted: fn(usize) -> String, pick: fn(&Value) -> Vec<Keys>) -> Edit {
    let load = |pc: &Pc, path: &Path| -> Result<(String, Value), String> {
        let text = String::from_utf8(read_file(pc, path)?).map_err(|e| e.to_string())?;
        let data = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        Ok((text, data))
    };
    let count = move |pc: &Pc, path: &Path| {
        let (_, data) = load(pc, path)?;
        Ok(pick(&data).iter().filter_map(|keys| dig(&data, keys)).map(serde_json::Map::len).sum())
    };
    let remove = move |pc: &Pc, path: &Path| {
        let (text, mut data) = load(pc, path)?;
        let parts = pick(&data);
        let new = emptied(&text, &parts);
        for keys in &parts {
            if let Some(part) = keys.iter().try_fold(&mut data, |at, key| at.get_mut(key)).and_then(Value::as_object_mut) {
                part.clear();
            }
        }
        // a file that would say anything else by now is never written
        let new = new.filter(|new| serde_json::from_str::<Value>(new).is_ok_and(|new| new == data)).ok_or("odd JSON")?;
        replace_file(pc, path, new.as_bytes()).map_err(|e| reason(&e))
    };
    Edit { pattern, counted, count: Arc::new(count), remove: Arc::new(remove) }
}

/// The text without what is in these objects. text: JSON that was understood.
fn emptied(text: &str, parts: &[Keys]) -> Option<String> {
    let bytes = text.as_bytes();
    let cut = |keys: &Keys| {
        let at = keys.iter().try_fold(spaces(bytes, 0), |at, key| member(bytes, at, key))?;
        Some(at + 1..value_end(bytes, at).checked_sub(1)?)
    };
    let mut cuts: Vec<Range<usize>> = parts.iter().map(cut).collect::<Option<_>>()?;
    cuts.sort_by_key(|c| c.start);
    let (mut out, mut from) = (String::with_capacity(text.len()), 0);
    for cut in cuts {
        out.push_str(text.get(from..cut.start)?);
        from = cut.end;
    }
    out.push_str(text.get(from..)?);
    Some(out)
}

fn spaces(text: &[u8], at: usize) -> usize {
    at + text.iter().skip(at).take_while(|b| b.is_ascii_whitespace()).count()
}

/// Where the value with this name begins, in the object that begins at `at`. Of two with the same name, the last one counts.
fn member(text: &[u8], at: usize, key: &str) -> Option<usize> {
    let (mut at, mut found) = (spaces(text, at + 1), None);
    while text.get(at) == Some(&b'"') {
        let end = value_end(text, at);
        let value = spaces(text, spaces(text, end) + 1); // behind the colon
        if serde_json::from_slice::<String>(text.get(at..end)?).ok()? == key {
            found = Some(value);
        }
        at = spaces(text, value_end(text, value));
        if text.get(at) == Some(&b',') {
            at = spaces(text, at + 1);
        }
    }
    found
}

/// Where the value that begins at `at` has ended.
fn value_end(text: &[u8], at: usize) -> usize {
    let (mut depth, mut in_text, mut n) = (0, false, at);
    while let Some(c) = text.get(n) {
        n += 1;
        match c {
            b'\\' if in_text => n += 1,
            b'"' => {
                in_text = !in_text;
                if !in_text && depth == 0 {
                    return n;
                }
            }
            _ if in_text => {}
            b'{' | b'[' => depth += 1,
            b'}' | b']' if depth > 1 => depth -= 1,
            b'}' | b']' => return if depth == 1 { n } else { n - 1 },
            b',' | b' ' | b'\t' | b'\r' | b'\n' if depth == 0 => return n - 1,
            _ => {}
        }
    }
    n
}

/// line: a regular expression for the beginning of the lines that must go.
pub fn line_edit(pattern: Pattern, counted: fn(usize) -> String, line: &'static str) -> Edit {
    let lines = Regex::new(&format!(r"(?m-u)^{line}[^\n]*\n?"));
    let lines = move || lines.clone().map_err(|e| e.to_string());
    let more = lines.clone();
    let count = move |pc: &Pc, path: &Path| Ok(lines()?.find_iter(&read_file(pc, path)?).count());
    let remove = move |pc: &Pc, path: &Path| replace_file(pc, path, &more()?.replace_all(&read_file(pc, path)?, &b""[..])).map_err(|e| reason(&e));
    Edit { pattern, counted, count: Arc::new(count), remove: Arc::new(remove) }
}

/// For an SQLite database. tables: which are counted, and which rows of them are meant. steps: the table, or table.column, that a statement
/// needs, and the statement: not every version of a program has them all.
pub fn table_edit(pattern: Pattern, counted: fn(usize) -> String, tables: &'static [(&str, &str)], steps: &'static [(&str, &str)]) -> Edit {
    // the home folder may be a link, but nothing below it
    let place = |pc: &Pc, path: &Path| path.strip_prefix(&pc.home).map(|rest| files::real_path(&pc.home).join(rest)).map_err(|e| e.to_string());
    let count = move |pc: &Pc, path: &Path| {
        let mut waiting = path.as_os_str().to_owned();
        waiting.push("-wal");
        let how = if fs::metadata(waiting).is_ok_and(|m| m.len() > 0) { How::Read } else { How::ReadAlone };
        let db = Database::open(&place(pc, path)?, how)?;
        tables.iter().try_fold(0, |sum, (table, rows)| {
            let rows = if rows.is_empty() { "1" } else { rows };
            Ok(sum + if db.has(table)? { db.number(&format!("SELECT count(*) FROM {table} WHERE {rows}"))? } else { 0 })
        })
    };
    let remove = move |pc: &Pc, path: &Path| {
        let db = Database::open(&place(pc, path)?, How::Change)?;
        // secure_delete overwrites what is deleted, instead of only forgetting where it is
        db.run("PRAGMA foreign_keys = ON; PRAGMA secure_delete = ON; BEGIN IMMEDIATE")?;
        for (needed, statement) in steps {
            if db.has(needed)? {
                db.run(statement)?;
            }
        }
        db.run("COMMIT")?;
        let _ = db.run("VACUUM"); // makes the file smaller, and needs as much free space as the file
        db.run("PRAGMA wal_checkpoint(TRUNCATE)")?;
        Ok(())
    };
    Edit { pattern, counted, count: Arc::new(count), remove: Arc::new(remove) }
}

// ---------- options --------------------------------------------------------------

/// Something on the Privacy page that can be ticked.
#[derive(Clone, Default)]
pub struct Choice {
    pub id: String,
    pub group: Group,
    pub title: String,
    /// What is lost, in plain words.
    pub note: String,
    /// Under the home folder.
    pub patterns: Vec<Pattern>,
    /// Must be closed first.
    pub program: String,
    /// What it is called while it runs.
    pub processes: Vec<String>,
    /// Or: it has files in these folders open while it runs.
    pub folders: Vec<PathBuf>,
    /// For caches: seconds without use after which it may go. 0: it is no cache.
    pub idle: f64,
    pub edits: Vec<Edit>,
    /// Instead of patterns.
    pub search: Option<fn(&Pc) -> Vec<PathBuf>>,
    /// Why it can't be used at all.
    pub blocked: String,
    /// The browser it belongs to.
    pub app: String,
    /// A folder with such a name is something else.
    pub only_files: bool,
    /// Does this PC have what makes such files? For what isn't a program of its own. None: yes.
    pub here: Option<fn(&Pc) -> bool>,
    /// Lists and deletes in a way of its own.
    pub own_steps: Option<fn() -> (Job, Job)>,
}

impl Choice {
    pub fn is_here(&self, pc: &Pc) -> bool {
        self.here.is_none_or(|here| here(pc))
    }

    fn why_not(&self, now: &Programs) -> Option<String> {
        if !self.blocked.is_empty() {
            return Some(self.blocked.clone());
        }
        now.busy(self).then(|| tr!("Close {program} first", program = self.program))
    }
}

/// What it would delete, without what is on the never-touch list.
pub fn targets(pc: &Pc, choice: &Choice) -> Result<Vec<PathBuf>, Unreadable> {
    let never = keep::guard(pc)?;
    let mut found = choice.search.map_or_else(|| choice.patterns.iter().flat_map(|p| find(pc, p)).collect(), |search| search(pc));
    let (mut disks, mut seen) = (Disks::now(pc), HashSet::new());
    found.retain(|p| {
        let stays = if choice.idle > 0.0 { never.near(p) } else { never.covers(p) };
        !stays && !disks.lead_away(p) && !(choice.only_files && p.is_dir()) && seen.insert(p.clone())
    });
    Ok(found)
}

/// Something that the option takes out of a file that stays.
#[derive(Clone)]
pub struct InFile {
    pub edit: Edit,
    pub path: PathBuf,
    /// None: the file can't be read.
    pub n: Option<usize>,
}

pub fn parts(pc: &Pc, choice: &Choice) -> Result<Vec<InFile>, Unreadable> {
    let (never, mut disks, mut found) = (keep::guard(pc)?, Disks::now(pc), vec![]);
    for edit in &choice.edits {
        for path in find(pc, &edit.pattern) {
            if never.covers(&path) || disks.lead_away(&path) || !Stat::of(&path).is_ok_and(|st| st.is_file()) {
                continue;
            }
            let n = (edit.count)(pc, &path).ok();
            if n != Some(0) {
                found.push(InFile { edit: edit.clone(), path, n });
            }
        }
    }
    Ok(found)
}

/// The space of each file in it that goes. A part of a folder can be on the never-touch list. Package managers give one file several names, and
/// its space is only free when the last one goes.
fn sizes(pc: &Pc, path: &Path, idle: f64, used: &HashSet<Id>, never: &Guard) -> Vec<u64> {
    let mut seen: HashMap<Id, u64> = HashMap::new();
    let mut size = |st: Stat| {
        if st.names > 1 {
            let names = seen.entry(st.id()).or_default();
            *names += 1;
            if *names != st.names {
                return 0;
            }
        }
        on_disk(&st)
    };
    walk(pc, path, idle, used).filter(|(p, _)| !never.covers(p)).map(|(_, st)| size(st)).collect()
}

/// How much space it frees, or nothing when there is nothing to delete.
pub fn measure(pc: &Pc, choice: &Choice, now: &Programs) -> Result<Option<u64>, Unreadable> {
    let (none, never) = (HashSet::new(), keep::guard(pc)?);
    let used = if choice.idle > 0.0 { now.in_use() } else { &none };
    let mut paths = targets(pc, choice)?;
    if paths.iter().any(|p| !locked(p)) {
        paths.retain(|p| !locked(p));
    }
    let size = paths.iter().flat_map(|p| sizes(pc, p, choice.idle, used, &never)).sum();
    let something = size > 0 || choice.idle == 0.0 && paths.iter().any(|p| !p.is_dir()) || !parts(pc, choice)?.is_empty();
    Ok(something.then_some(size))
}

/// What the list showed. One approval is good for one deletion.
#[derive(Default)]
struct Approved {
    files: Vec<PathBuf>,
    parts: Vec<InFile>,
    /// Locked ones, to be named when the others are gone.
    held: Vec<PathBuf>,
}

/// Wraps an option so it runs through the same list, confirm, run steps as the other fixes.
pub fn as_fix(pc: &Pc, choice: &Choice, size: u64, now: Option<&Programs>) -> Result<Fix, Unreadable> {
    let look = now.is_none().then(|| Programs::now(pc));
    let why = now.or(look.as_ref()).and_then(|now| choice.why_not(now));
    let blocked = match why {
        Some(why) => why,
        None => {
            let paths = targets(pc, choice)?;
            if !paths.is_empty() && paths.iter().all(|p| locked(p)) { tr!("Locked, nothing to do") } else { String::new() }
        }
    };
    let (preview, act) = choice.own_steps.map_or_else(|| steps(choice), |own| own());
    Ok(Fix {
        preview: Some(preview),
        has_preview: true,
        group: choice.group.word().into(),
        deletes: true,
        size,
        blocked,
        app: choice.app.clone(),
        ..Fix::own(&choice.id, &choice.title, &choice.note, act)
    })
}

fn steps(choice: &Choice) -> (Job, Job) {
    let approved = Arc::new(Mutex::new(Approved::default()));
    let (for_list, for_act) = ((choice.clone(), approved.clone()), (choice.clone(), approved));
    let preview = job(move |pc, emit| {
        let (choice, approved) = &for_list;
        let mut approved = approved.lock().unwrap_or_else(|e| e.into_inner());
        *approved = Approved::default();
        match list(pc, choice, emit) {
            Ok(found) => *approved = found,
            Err(code) => return code,
        }
        if !approved.held.is_empty() && approved.files.is_empty() && approved.parts.is_empty() {
            approved.held.iter().for_each(|path| emit.line(&locked_note(pc, path)));
            return ended::LOCKED;
        }
        ended::DONE
    });
    let act = job(move |pc, emit| {
        let (choice, approved) = &for_act;
        let now = Programs::now(pc);
        if let Some(why) = choice.why_not(&now) {
            emit.line(&why);
            return ended::BLOCKED;
        }
        let (files, parts, held) = {
            let mut approved = approved.lock().unwrap_or_else(|e| e.into_inner());
            (std::mem::take(&mut approved.files), std::mem::take(&mut approved.parts), approved.held.clone())
        };
        act_on(pc, choice, &files, &parts, &held, emit)
    });
    (preview, act)
}

fn list(pc: &Pc, choice: &Choice, emit: &mut dyn Emit) -> Result<Approved, i32> {
    let now = Programs::now(pc);
    if let Some(why) = choice.why_not(&now) {
        emit.line(&why);
        return Err(ended::BLOCKED);
    }
    if let Some(why) = blind(pc, &now) {
        emit.line(&why);
        return Err(ended::FAILED);
    }
    let asked = keep::guard(pc).and_then(|never| Ok((never, targets(pc, choice)?, parts(pc, choice)?)));
    let (never, targets, parts) = asked.map_err(|e| {
        emit.line(&e.to_string());
        ended::KEPT
    })?;
    let none = HashSet::new();
    let used = if choice.idle > 0.0 { now.in_use() } else { &none };
    let mut found = Approved::default();
    for path in targets {
        if locked(&path) {
            found.held.push(path);
            continue;
        }
        let files = sizes(pc, &path, choice.idle, used, &never);
        if !files.is_empty() || choice.idle == 0.0 && !path.is_dir() {
            emit.line(&format!("{}  {}", shown(pc, &path), human(files.iter().sum::<u64>())));
            found.files.push(path);
        }
    }
    for part in parts {
        let words = part.n.map_or_else(|| tr!("can't be read"), |n| tr!("{n}. The rest of the file stays", n = (part.edit.counted)(n)));
        emit.line(&format!("{}: {words}", shown(pc, &part.path)));
        found.parts.push(part);
    }
    Ok(found)
}

fn act_on(pc: &Pc, choice: &Choice, files: &[PathBuf], parts: &[InFile], held: &[PathBuf], emit: &mut dyn Emit) -> i32 {
    let never = match keep::guard(pc) {
        Ok(never) => never,
        Err(e) => {
            emit.line(&e.to_string());
            return ended::KEPT;
        }
    };
    let (mut failed, mut spared) = (false, 0);
    for InFile { edit, path, .. } in parts {
        if never.covers(path) {
            spared += 1;
            emit.line(&tr!("{path} stays as it is: {stays}.", path = shown(pc, path), stays = keep::stays()));
            continue;
        }
        if find(pc, Pattern::inside(pc, path)) != [path.clone()] || !Stat::of(path).is_ok_and(|st| st.is_file()) {
            continue; // gone, or a link by now
        }
        match (edit.count)(pc, path).and_then(|n| (edit.remove)(pc, path).map(|()| n)) {
            Ok(n) => emit.line(&tr!("Removed {n} from {path}.", n = (edit.counted)(n), path = shown(pc, path))),
            Err(e) => {
                failed = true;
                emit.line(&tr!("Couldn't change {path}, so it stays as it was: {e}", path = shown(pc, path), e));
            }
        }
    }
    let code = if !files.is_empty() || parts.is_empty() {
        delete(pc, files, choice.idle, emit)
    } else if spared == parts.len() {
        ended::KEPT
    } else {
        ended::DONE
    };
    let stay: Vec<&PathBuf> = held.iter().filter(|p| locked(p)).collect();
    stay.iter().for_each(|path| emit.line(&locked_note(pc, path)));
    match code {
        _ if failed => ended::FAILED,
        ended::DONE if !stay.is_empty() || spared > 0 => ended::PARTLY,
        code => code,
    }
}

/// A made-up PC with files in its home folder, for the tests of everything that deletes.
#[cfg(test)]
pub(crate) mod made_up {
    use super::*;
    use std::collections::BTreeSet;
    use std::fs::FileTimes;
    use std::os::unix::fs::symlink;
    use std::process::Command;
    use std::time::{Duration, UNIX_EPOCH};

    pub struct Home {
        pub pc: Pc,
        _folder: tempfile::TempDir,
    }

    /// Takes the lock of a file away again.
    pub struct Locked(PathBuf);
    impl Drop for Locked {
        fn drop(&mut self) {
            let _ = Command::new("chattr").arg("-i").arg(&self.0).status();
        }
    }

    pub fn root() -> bool {
        nix::unistd::geteuid().is_root()
    }

    pub fn list(pc: &Pc, fix: &Fix) -> (i32, Vec<String>) {
        let mut said = vec![];
        (fix.preview.as_ref().unwrap()(pc, &mut said).code, said)
    }

    pub fn act(pc: &Pc, fix: &Fix) -> (i32, Vec<String>) {
        let mut said = vec![];
        (fix.job.as_ref().unwrap()(pc, &mut said).code, said)
    }

    impl Home {
        pub fn new() -> Home {
            let folder = tempfile::tempdir().unwrap();
            let home = Home { pc: Pc::pretend(&fs::canonicalize(folder.path()).unwrap()), _folder: folder };
            home.mounted(&[]);
            home.process("desktop", &[], &[]);
            home
        }

        pub fn path(&self, name: &str) -> PathBuf {
            self.pc.home.join(name)
        }

        /// Writes a file in the home folder.
        pub fn put(&self, name: &str, text: impl AsRef<[u8]>) -> PathBuf {
            let path = self.path(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            path
        }

        /// The names of all files in the home folder.
        pub fn files(&self) -> BTreeSet<String> {
            let mut found = BTreeSet::new();
            let mut todo = vec![self.pc.home.clone()];
            while let Some(folder) = todo.pop() {
                for path in crate::pc::in_folder(&folder) {
                    if path.symlink_metadata().unwrap().is_dir() {
                        todo.push(path);
                    } else {
                        found.insert(path.strip_prefix(&self.pc.home).unwrap().to_str().unwrap().into());
                    }
                }
            }
            found
        }

        /// So many days ago it was used and changed the last time.
        pub fn age(&self, path: &Path, days: f64) {
            self.times(path, days, days);
        }

        pub fn times(&self, path: &Path, used: f64, changed: f64) {
            let at = |days: f64| UNIX_EPOCH + Duration::from_secs_f64(self.pc.now() - days * DAY);
            File::open(path).unwrap().set_times(FileTimes::new().set_accessed(at(used)).set_modified(at(changed))).unwrap();
        }

        /// The same PC some days later: everything made so far is unused.
        pub fn later(&mut self) {
            self.pc = self.pc.clone().at(crate::text::now() + 3.0 * DAY);
        }

        /// A program of the user that has these files open, and these in its memory.
        pub fn process(&self, name: &str, open: &[&Path], in_memory: &[&Path]) -> PathBuf {
            let number = (100..).find(|n| !self.pc.exists(format!("/proc/{n}"))).unwrap();
            let maps: String = in_memory.iter().map(|p| format!("7f00-7f01 r-xp 00000000 08:01 12   {}\n", p.display())).collect();
            self.pc.put(&format!("/proc/{number}/status"), format!("Name:\t{name}\nUmask:\t0022\nUid:\t1000\t1000\t1000\t1000\n"));
            self.pc.put(
                &format!("/proc/{number}/maps"),
                format!("5500-5501 r-xp 00000000 08:01 11   /usr/bin/{name}\n7ffc-7ffd rw-p 00000000 00:00 0 [stack]\n{maps}"),
            );
            let folder = self.pc.path(format!("/proc/{number}"));
            fs::create_dir_all(folder.join("fd")).unwrap();
            for (n, path) in open.iter().enumerate() {
                symlink(path, folder.join(format!("fd/{n}"))).unwrap();
            }
            folder
        }

        /// These folders are mounted from somewhere else, on the same disk.
        pub fn mounted(&self, names: &[&str]) {
            let rows =
                names.iter().map(|n| format!("31 20 8:1 /x {} rw - ext4 /dev/sda1 rw\n", self.path(n).display().to_string().replace(' ', "\\040")));
            self.pc.put("/proc/self/mountinfo", format!("20 1 8:1 / / rw - ext4 /dev/sda1 rw\n{}", rows.collect::<String>()));
        }

        pub fn desktop(&self, name: &str, text: &str) {
            self.pc.put(&format!("/usr/share/applications/{name}.desktop"), format!("[Desktop Entry]\nType=Application\n{text}\n"));
        }

        pub fn keep(&self, paths: &[&str]) {
            keep::save(&self.pc, &paths.iter().map(|p| keep::folder(&self.path(p))).collect::<Vec<_>>()).unwrap();
        }

        pub fn damage(&self) {
            fs::create_dir_all(keep::file(&self.pc).parent().unwrap()).unwrap();
            fs::write(keep::file(&self.pc), "{").unwrap();
        }

        /// Locks a file with chattr. None: only root can, and not on every file system.
        pub fn lock(&self, path: &Path) -> Option<Locked> {
            let done = root() && Command::new("chattr").arg("+i").arg(path).output().is_ok_and(|o| o.status.success());
            done.then(|| Locked(path.into()))
        }

        pub fn choice(&self, id: &str) -> Choice {
            crate::privacy::options(&self.pc).unwrap().into_iter().find(|c| c.id == id).expect(id)
        }

        /// Lists and deletes. The code, the list, and what was said.
        pub fn run(&self, choice: &Choice) -> (i32, Vec<String>, Vec<String>) {
            let fix = as_fix(&self.pc, choice, 0, None).unwrap();
            match list(&self.pc, &fix) {
                (0, shown) => {
                    let (code, said) = act(&self.pc, &fix);
                    (code, shown, said)
                }
                (code, shown) => (code, shown, vec![]),
            }
        }

        pub fn tick(&self, id: &str) -> (i32, Vec<String>, Vec<String>) {
            self.run(&self.choice(id))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::made_up::{Home, act, list, root};
    use super::*;
    use crate::sqlite;
    use std::os::unix::fs::{PermissionsExt, symlink};

    const BIG: [u8; 5000] = [b'x'; 5000];

    fn targets_of(home: &Home, id: &str) -> Vec<PathBuf> {
        targets(&home.pc, &home.choice(id)).unwrap()
    }

    /// An option that takes something out of a file.
    fn editing(edit: Edit) -> Choice {
        Choice { id: "x".into(), title: "X".into(), edits: vec![edit], ..Choice::default() }
    }

    fn some(n: usize) -> String {
        format!("{n} rows")
    }

    // ---- finding ----

    #[test]
    fn patterns() {
        let home = Home::new();
        for name in ["a/b.txt", "a/.hidden", "a/[x]", ".b/c.txt", "odd\nname"] {
            home.put(name, "");
        }
        symlink(home.path("a"), home.path("link")).unwrap();
        let found = |p: &str| find(&home.pc, p);
        assert_eq!(found("*"), [".b", "a", "link", "odd\nname"].map(|n| home.path(n)));
        assert_eq!(found(".*/*.txt"), [home.path(".b/c.txt")]);
        assert_eq!(found("*/b.txt"), [home.path("a/b.txt")]); // not through the link
        assert_eq!((found("a/[x]").len(), found("a/*").len()), (0, 3));
        assert_eq!((found("a/[a-c].txt").len(), found("a/[c-z].txt").len(), found("a/[!c-z].txt").len(), found("a/[xb-].txt").len()), (1, 0, 1, 1));
        assert_eq!(find(&home.pc, Pattern::exact(Path::new("a/[x]"))), [home.path("a/[x]")]);
        assert_eq!(find(&home.pc, Pattern::from("a").with(OsStr::new("[x]"))), [home.path("a/[x]")]);
        assert_eq!(found("../*").len() + found("/etc/passwd").len() + found("a/../.b").len(), 0);
        assert_eq!(below_home(&home.pc, &home.path("a/../.b")), Some(".b".into()));
        assert_eq!(below_home(&home.pc, &home.path("../x")), None);
    }

    // ---- other disks ----

    /// ~/Pictures/NAS is a network drive. Its screenshots are not this PC's.
    #[test]
    fn nothing_below_a_mounted_folder() {
        let home = Home::new();
        let (there, here) = (home.put("Pictures/NAS/deep/Screenshot_1.png", BIG), home.put("Pictures/Screenshots/a.png", BIG));
        home.mounted(&["Pictures/NAS"]);
        assert_eq!(home.tick("screenshots").0, 0);
        assert!(there.exists() && !here.exists());
        assert_eq!(targets_of(&home, "screenshots"), [] as [PathBuf; 0]);
        let mut said = vec![];
        assert_ne!(delete(&home.pc, std::slice::from_ref(&there), 0.0, &mut said), 0); // also when it got mounted after the list was made
        assert!(there.exists() && said[0].contains("another disk"), "{said:?}");
    }

    #[test]
    fn a_cache_with_a_disk_of_its_own_is_fine() {
        let home = Home::new();
        let picture = home.put(".cache/thumbnails/large/a.png", BIG);
        home.mounted(&[".cache"]);
        assert_eq!(home.tick("thumbnails").0, 0);
        assert!(!picture.exists());
    }

    #[test]
    fn nothing_is_taken_out_of_files_there() {
        let home = Home::new();
        let file = home.put("data/x.json", r#"{"a": {"b": 1}}"#);
        let choice = editing(json_edit("data/x.json".into(), some, |_| vec![vec!["a".into()]]));
        assert_eq!(parts(&home.pc, &choice).unwrap().len(), 1);
        home.mounted(&["data"]);
        assert!(parts(&home.pc, &choice).unwrap().is_empty());
        assert!(replace_file(&home.pc, &file, b"").is_err());
        assert_eq!(fs::read(file).unwrap(), br#"{"a": {"b": 1}}"#);
    }

    #[test]
    fn nothing_goes_when_the_mounts_or_programs_cant_be_seen() {
        let home = Home::new();
        let path = home.put(".cache/thumbnails/large/a.png", BIG);
        for unseen in ["/proc/self/mountinfo", "/proc/100"] {
            fs::rename(home.pc.path(unseen), home.pc.path("/away")).unwrap();
            let (code, shown, _) = home.tick("thumbnails");
            assert!(code == 1 && shown[0].contains("so nothing is deleted"), "{unseen}: {shown:?}");
            let mut said = vec![];
            assert_eq!(delete(&home.pc, std::slice::from_ref(&path), 0.0, &mut said), 1);
            assert!(said[0].contains("so nothing is deleted"));
            fs::rename(home.pc.path("/away"), home.pc.path(unseen)).unwrap();
        }
        assert!(path.exists());
        assert_eq!(home.tick("thumbnails").0, 0);
    }

    /// A folder of the same disk can be mounted somewhere else too. Its files have the same device number.
    #[test]
    fn a_folder_that_is_mounted_there_stays() {
        let mut home = Home::new();
        let (mounted, near) = (home.put(".cache/build/root/home/alex/letter", BIG), home.put(".cache/build/x", BIG));
        home.mounted(&[".cache/build/root/home"]);
        home.later();
        home.tick("cache");
        assert!(mounted.exists() && near.exists());
        let (thumbs, own) = (home.put(".cache/thumbnails/large/in/b", BIG), home.put(".cache/thumbnails/large/own", BIG));
        home.mounted(&[".cache/thumbnails/large/in"]);
        let said = home.tick("thumbnails").2.join(" ");
        assert!(thumbs.exists() && !own.exists());
        assert!(said.contains("mounted") && !said.contains("Couldn't"), "{said}");
    }

    /// A library of Steam on a second disk, for example.
    #[test]
    fn a_mounted_folder_and_a_library_in_use_outside_the_home_folder() {
        let home = Home::new();
        let there = home.pc.path("/mnt/games");
        let put = |name: &str| {
            let path = there.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "x").unwrap();
            path
        };
        let (theirs, mine, loaded) = (put("old/in/a"), put("old/b"), put("old/c.so"));
        let row = format!("20 1 8:1 / / rw - ext4 /dev/sda1 rw\n31 20 8:1 /x {} rw - ext4 /dev/sda1 rw\n", there.join("old/in").display());
        home.pc.put("/proc/self/mountinfo", row);
        let mut said = vec![];
        assert_eq!(delete_below(&home.pc, &there, &[there.join("old")], 0.0, &mut said), ended::PARTLY);
        assert!(theirs.exists() && !mine.exists() && said.join(" ").contains("mounted there"), "{said:?}");
        fs::write(&loaded, "x").unwrap();
        home.process("game", &[], &[&loaded]);
        let id = Stat::of(&loaded).unwrap().id();
        assert!(Programs::now(&home.pc).in_use().contains(&id) && !Programs::now(&home.pc).files().contains(&id));
    }

    // ---- open files ----

    /// A recording that is still running, for example.
    #[test]
    fn an_open_file_stays() {
        let home = Home::new();
        let (held, other) = (home.put("Pictures/Screenshots/recording.mkv", BIG), home.put("Pictures/Screenshots/a.png", BIG));
        home.process("recorder", &[&held], &[]);
        let (code, _, said) = home.tick("screenshots");
        assert_eq!(code, ended::PARTLY);
        assert!(held.exists() && !other.exists());
        assert!(said.join(" ").contains("has it open"), "{said:?}");
        assert_eq!(home.tick("screenshots").0, ended::BLOCKED);
    }

    /// KeePassXC shuts others out. Its folders in /proc then belong to root.
    #[test]
    fn a_program_that_hides_its_files_is_still_open() {
        if root() {
            return; // root can see them
        }
        let home = Home::new();
        let open = home.process("keepassxc", &[], &[]).join("fd");
        fs::set_permissions(&open, fs::Permissions::from_mode(0o0)).unwrap();
        let now = Programs::now(&home.pc);
        fs::set_permissions(&open, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(now.names.contains("keepassxc") && now.hidden.contains("keepassxc") && !now.hidden.contains("desktop"), "{:?}", now.hidden);
        assert!(running(&home.pc, &["keepassxc"], false));
    }

    #[test]
    fn a_program_that_holds_only_a_lock() {
        let home = Home::new();
        let lock = home.put(".config/x/LOCK", "");
        assert!(!locked_by_program(&lock));
        let file = File::options().write(true).open(&lock).unwrap();
        // SAFETY: a flock of zeros is a valid one
        let mut how: libc::flock = unsafe { std::mem::zeroed() };
        how.l_type = libc::F_WRLCK as i16;
        // a lock of this kind belongs to the opened file, so this program can see its own one
        nix::fcntl::fcntl(&file, FcntlArg::F_OFD_SETLK(&how)).unwrap();
        assert!(locked_by_program(&lock));
        assert!(Programs::now(&home.pc).uses(&home.path(".config/x")));
    }

    // ---- what rests ----

    /// Linux updates the time of the last use only when the old one is more than a day ago. So a file that seems to rest for 30 hours can
    /// have been read 6 hours ago.
    #[test]
    fn reading_is_only_written_down_once_a_day() {
        let home = Home::new();
        let st = Stat::of(&home.put(".cache/tool/data", "")).unwrap();
        let now = home.pc.now();
        for (hours, goes) in [(30.0, false), (50.0, true)] {
            let st = Stat { atime: now - hours * 3600.0, mtime: now - 30.0 * DAY, ctime: now - 30.0 * DAY, ..st };
            assert_eq!(rests(&st, DAY, &HashSet::new(), now), goes, "{hours}");
            assert!(!rests(&st, DAY, &HashSet::from([st.id()]), now));
        }
    }

    #[test]
    fn a_cache_with_a_locked_folder_stays_whole() {
        if root() {
            return; // root may write everywhere
        }
        let mut home = Home::new();
        let (first, deep) = (home.put(".cache/tool/a", BIG), home.put(".cache/tool/locked/b", BIG));
        let folder = deep.parent().unwrap();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).unwrap();
        home.later();
        assert!(!unused(&home.pc, &home.path(".cache/tool"), DAY, &HashSet::new()));
        delete(&home.pc, &[home.path(".cache/tool")], DAY, &mut vec![]);
        assert!(first.exists() && deep.exists());
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn a_part_that_cant_be_read_could_be_in_use() {
        if root() {
            return; // root can enter every folder
        }
        let mut home = Home::new();
        let (near, shut) = (home.put(".cache/app/x", BIG), home.path(".cache/app/shut"));
        fs::create_dir(&shut).unwrap();
        fs::set_permissions(&shut, fs::Permissions::from_mode(0o0)).unwrap();
        home.later();
        home.tick("cache");
        assert!(near.exists());
        fs::set_permissions(&shut, fs::Permissions::from_mode(0o700)).unwrap();
    }

    /// Some programs keep the only copy of something in the cache folder, or save there on their own. After a crash that is all there is.
    #[test]
    fn work_and_only_copies_in_the_cache_stay() {
        let mut home = Home::new();
        let only = [
            ".cache/rclone/vfs/drive/not-uploaded-yet",
            ".cache/rclone/vfsMeta/drive/not-uploaded-yet",
            ".cache/rclone/bisync/x",
            ".cache/huggingface/token",
            ".cache/huggingface/stored_tokens",
            ".cache/huggingface/lerobot/x",
            ".cache/lm-studio/x",
            ".cache/JetBrains/IdeaIC2026.2/LocalHistory/changes",
            ".cache/Google/AndroidStudio2026.1/LocalHistory/changes",
            ".var/app/com.jetbrains.PyCharm/cache/JetBrains/PyCharm2026.2/LocalHistory/changes",
            ".cache/inkscape/inkscape-autosave-1234-2026_12_20_10_00_00-001.svg",
            ".cache/xournalpp/autosaves/99.xopp",
            ".cache/xournalpp/emergencysave.xopp",
            ".cache/simple-scan/autosaves/autosave.book",
            ".cache/audacity/SessionData/New.aup3unsaved",
            ".cache/vim/swap/%home%alex%letter.txt.swp",
            ".var/app/org.inkscape.Inkscape/cache/inkscape/inkscape-autosave-1-2-003.svg",
            ".cache/pypoetry/virtualenvs/site-py3.13/pyvenv.cfg", // not work, but no cache either
            ".cache/ms-playwright/mcp-chrome-1a2b3c/Default/Cookies",
            ".cache/ms-playwright-mcp/mcp-chrome-1a2b3c/Default/Cookies",
            ".cache/ms-playwright/daemon/1a2b/ud-default-chromium/Default/Cookies",
            ".cache/chrome-devtools-mcp/chrome-profile/Default/Cookies",
            ".cache/deno/location_data/a/kv.sqlite3",
            ".cache/obexd/photo.jpg",
            ".cache/zsh/history",
        ];
        let go = [
            ".cache/rclone/webgui/x",
            ".cache/JetBrains/IdeaIC2026.2/caches/x",
            ".cache/other/vfs/x",
            ".cache/inkscape/extension-errors.log",
            ".cache/xournalpp/errorlogs/x",
            ".cache/pypoetry/artifacts/a.whl",
            ".cache/ms-playwright/chromium-1200/chrome-linux/chrome",
        ];
        only.iter().chain(&go).for_each(|name| drop(home.put(name, BIG)));
        home.later();
        let shown = home.tick("cache").1.join("\n");
        assert!(shown.contains("~/.cache/other  ") && !shown.contains("~/.cache/lm-studio"), "{shown}");
        let left = home.files();
        assert_eq!(only.iter().filter(|name| !left.contains(**name)).collect::<Vec<_>>(), [] as [&&str; 0]);
        assert_eq!(go.iter().filter(|name| left.contains(**name)).collect::<Vec<_>>(), [] as [&&str; 0]);
    }

    /// Half a git repository, half an unpacked package or half a program is worse than none.
    #[test]
    fn a_folder_goes_as_a_whole_or_not_at_all() {
        let mut home = Home::new();
        let used = ["read", "changed", "removed", "open", "mapped", "server"];
        for kind in used.iter().chain(&["idle"]) {
            for name in ["git/HEAD", "git/objects/ab/1", "other"] {
                home.put(&format!(".cache/{kind}/{name}"), BIG);
            }
        }
        home.put(".cache/single-file", BIG);
        home.later();
        let cache = home.path(".cache");
        home.times(&cache.join("read/git/objects/ab/1"), 0.0, 9.0);
        home.times(&cache.join("changed/other"), 9.0, 0.0);
        home.times(&cache.join("removed/git"), 9.0, 0.0); // a folder changes when something in it is made or removed
        let _server = std::os::unix::net::UnixListener::bind(cache.join("server/s")).unwrap();
        home.process("reader", &[&cache.join("open/other")], &[&cache.join("mapped/other")]);
        let (_, shown, _) = home.tick("cache");
        let (left, shown) = (home.files(), shown.join("\n"));
        for kind in used {
            let start = format!(".cache/{kind}/");
            assert_eq!(left.iter().filter(|f| f.starts_with(&start) && !f.ends_with("/s")).count(), 3, "{kind}");
            assert!(!shown.contains(&format!(".cache/{kind}")), "{kind}");
        }
        assert!(!left.iter().any(|f| f.starts_with(".cache/idle") || f == ".cache/single-file"));
        assert!(shown.contains("~/.cache/idle  "));
    }

    #[test]
    fn a_folder_that_is_used_after_the_list_was_shown() {
        let mut home = Home::new();
        let files = [home.put(".cache/app/a", BIG), home.put(".cache/app/b", BIG), home.put(".cache/app2/a.so", BIG), home.put(".cache/app2/b", BIG)];
        home.later();
        let fix = as_fix(&home.pc, &home.choice("cache"), 0, None).unwrap();
        let (_, shown) = list(&home.pc, &fix);
        assert!(shown[0].contains(".cache/app  ") && shown[1].contains(".cache/app2  "), "{shown:?}");
        home.times(&files[1], 0.0, 0.0);
        home.process("loader", &[], &[&files[2]]); // its date doesn't change, and the program that loaded it doesn't keep it open
        let (code, said) = act(&home.pc, &fix);
        assert_eq!(code, ended::BLOCKED);
        assert!(files.iter().all(|p| p.exists()) && said[0].contains("~/.cache/app"), "{said:?}");
    }

    #[test]
    fn a_part_of_a_cache_that_must_stay_by_now() {
        let mut home = Home::new();
        let files = [home.put(".cache/app/a", BIG), home.put(".cache/app/mine/b", BIG)];
        home.later();
        let fix = as_fix(&home.pc, &home.choice("cache"), 0, None).unwrap();
        assert_eq!(list(&home.pc, &fix).1.len(), 1);
        home.keep(&[".cache/app/mine"]);
        let (code, said) = act(&home.pc, &fix);
        assert_eq!(code, ended::KEPT);
        assert!(files.iter().all(|p| p.exists()) && said[0].contains("a part of it is on your never-touch list"), "{said:?}");
    }

    #[test]
    fn one_approval_is_good_for_one_deletion() {
        let home = Home::new();
        let file = home.put(".bash_history", BIG);
        let fix = as_fix(&home.pc, &home.choice("shell"), 0, None).unwrap();
        list(&home.pc, &fix);
        assert_eq!(act(&home.pc, &fix).0, 0);
        assert!(!file.exists());
        home.put(".bash_history", BIG);
        act(&home.pc, &fix);
        assert!(file.exists());
    }

    /// A cache that you moved to a bigger disk, with a link in its place.
    #[test]
    fn your_own_links_stay() {
        let mut home = Home::new();
        let (big, inside) = (home.put("disk/models/huge", BIG), home.put(".cache/hub/blobs/1", BIG));
        let folder = big.parent().unwrap();
        for (link, to) in [(".cache/huggingface", folder), (".cache/hub/moved", folder), (".cache/hub/snapshot", Path::new("blobs/1"))] {
            symlink(to, home.path(link)).unwrap();
        }
        home.later();
        let (_, shown, _) = home.tick("cache");
        assert!(big.exists() && home.path(".cache/huggingface").is_symlink() && home.path(".cache/hub/moved").is_symlink());
        assert!(!inside.exists() && !home.path(".cache/hub/snapshot").is_symlink());
        assert!(!shown.join(" ").contains("huggingface"));
    }

    /// What programs have mapped into memory takes a second to read on a busy PC, and only matters for caches.
    #[test]
    fn the_slow_look_only_for_caches() {
        let mut home = Home::new();
        let (picture, cache) = (home.put(".cache/thumbnails/a.png", BIG), home.put(".cache/x/file", BIG));
        home.process("viewer", &[], &[&picture, &cache]);
        home.later();
        let now = Programs::now(&home.pc);
        for choice in crate::privacy::options(&home.pc).unwrap().iter().filter(|c| c.idle == 0.0) {
            measure(&home.pc, choice, &now).unwrap();
        }
        assert!(now.all.get().is_none());
        measure(&home.pc, &home.choice("cache"), &now).unwrap();
        assert!(now.all.get().is_some());
        assert_eq!(home.tick("thumbnails").0, 0);
        home.tick("cache");
        assert!(!picture.exists() && cache.exists());
    }

    #[test]
    fn very_deep_folders() {
        let home = Home::new();
        home.put(".cache/thumbnails/file", BIG);
        let top = home.path(".cache/thumbnails");
        let mut folder: OwnedFd = File::open(&top).unwrap().into();
        for _ in 0..1500 {
            nix::sys::stat::mkdirat(&folder, "d", Mode::S_IRWXU).unwrap();
            folder = open_folder(folder.as_fd(), OsStr::new("d")).unwrap();
        }
        nix::fcntl::openat(&folder, "bottom", OFlag::O_CREAT | OFlag::O_WRONLY | OFlag::O_CLOEXEC, Mode::S_IRWXU).unwrap();
        let choice = home.choice("thumbnails");
        let size = measure(&home.pc, &choice, &Programs::now(&home.pc));
        let (_, _, said) = home.run(&choice);
        // takes the folders apart from the top, because the temporary folder can't be removed while they are so deep
        let (first, rest) = (top.join("d"), top.join("rest"));
        while fs::rename(first.join("d"), &rest).is_ok() {
            fs::remove_dir(&first).unwrap();
            fs::rename(&rest, &first).unwrap();
        }
        assert!(size.unwrap().is_some() && !top.join("file").exists());
        assert!(said.join(" ").contains("deep"), "{said:?}");
    }

    // ---- a folder that is swapped ----

    #[test]
    fn a_link_on_the_way_is_not_followed() {
        let home = Home::new();
        let (precious, asked) = (home.put("precious/large/a", BIG), home.put(".cache/thumbnails/large/a", BIG));
        home.put("other/a", BIG);
        let outside = home.pc.put("/outside/file", BIG); // in the temporary folder, but not in the home folder
        fs::rename(home.path(".cache/thumbnails"), home.path(".cache/old")).unwrap();
        symlink(home.path("precious"), home.path(".cache/thumbnails")).unwrap();
        for path in [asked, home.path("other/../precious/large/a"), outside.clone(), home.path("../../outside/file")] {
            assert_ne!(delete(&home.pc, std::slice::from_ref(&path), 0.0, &mut vec![]), 0, "{path:?}");
        }
        assert!(precious.exists() && outside.exists() && home.path(".cache/old/large/a").exists());
    }

    // ---- files that are locked ----

    #[test]
    fn locked_history_is_not_a_failure() {
        let home = Home::new();
        let (python, zsh) = (home.put(".python_history", BIG), home.put(".zsh_history", BIG));
        let bash = home.put(".bash_history", BIG);
        let Some(_one) = home.lock(&python) else { return };
        let _two = home.lock(&zsh).unwrap();
        assert!(locked(&python) && !locked(&bash));
        let fix = as_fix(&home.pc, &home.choice("python"), 0, None).unwrap();
        assert_eq!(fix.blocked, "Locked, nothing to do");
        let (code, said) = list(&home.pc, &fix);
        assert_eq!(code, ended::LOCKED);
        assert!(said[0].contains("sudo chattr -i"));
        assert_eq!(delete(&home.pc, std::slice::from_ref(&python), 0.0, &mut vec![]), ended::LOCKED); // locked after the list was shown
        // the others in the same option still go, and nobody may think that all of it is gone
        let (code, shown, said) = home.tick("shell");
        assert_eq!(code, ended::PARTLY);
        assert!(!shown.iter().any(|line| line.contains(".zsh_history")));
        assert!(said.join("\n").contains("~/.zsh_history is locked"));
        assert!(python.exists() && zsh.exists() && !bash.exists());
        let size = measure(&home.pc, &home.choice("shell"), &Programs::now(&home.pc)).unwrap();
        assert_eq!(size, Some(on_disk(&Stat::of(&zsh).unwrap())));
    }

    /// ~/.history is where some editors keep earlier versions of your files.
    #[test]
    fn a_folder_with_the_name_of_a_history_file() {
        let home = Home::new();
        let (folder, file) = (home.put(".history/letter_20260101.txt", BIG), home.put(".bash_history", BIG));
        let size = human(on_disk(&Stat::of(&file).unwrap()));
        let (code, shown, _) = home.tick("shell");
        assert_eq!((code, shown), (0, vec![format!("~/.bash_history  {size}")]));
        assert!(folder.exists() && !file.exists());
    }

    // ---- what goes out of a file that stays ----

    fn table() -> Choice {
        editing(table_edit(".local/app/seen.db".into(), some, &[("seen", "")], &[("seen", "DELETE FROM seen"), ("gone", "DELETE FROM gone")]))
    }

    fn database(home: &Home, name: &str) -> PathBuf {
        let path = home.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        sqlite::make(&path, "CREATE TABLE seen (id INTEGER); INSERT INTO seen VALUES (1), (2);");
        path
    }

    #[test]
    fn rows_of_a_database() {
        let home = Home::new();
        let path = database(&home, ".local/app/seen.db");
        let (code, shown, said) = home.run(&table());
        assert_eq!((code, shown), (0, vec!["~/.local/app/seen.db: 2 rows. The rest of the file stays".to_string()]), "{said:?}");
        assert_eq!(said[0], "Removed 2 rows from ~/.local/app/seen.db.");
        assert_eq!(sqlite::answer(&path, "SELECT count(*) FROM seen"), "0");
    }

    #[test]
    fn a_file_that_became_a_link() {
        let home = Home::new();
        let (path, other) = (database(&home, ".local/app/seen.db"), database(&home, "precious/seen.db"));
        let fix = as_fix(&home.pc, &table(), 0, None).unwrap();
        assert_eq!(list(&home.pc, &fix).1.len(), 1);
        fs::remove_file(&path).unwrap();
        symlink(&other, &path).unwrap();
        act(&home.pc, &fix);
        assert_eq!(sqlite::answer(&other, "SELECT count(*) FROM seen"), "2");
    }

    #[test]
    fn one_that_must_stay_by_now_is_not_done() {
        let home = Home::new();
        let path = database(&home, ".local/app/seen.db");
        let fix = as_fix(&home.pc, &table(), 0, None).unwrap();
        assert_eq!(list(&home.pc, &fix).0, 0);
        home.keep(&[".local/app"]);
        assert_eq!(act(&home.pc, &fix).0, ended::KEPT);
        assert_eq!(sqlite::answer(&path, "SELECT count(*) FROM seen"), "2");
        assert!(parts(&home.pc, &table()).unwrap().is_empty());
    }

    #[test]
    fn the_rest_of_a_json_file_stays_as_it_is() {
        let home = Home::new();
        let text =
            "{ \"n\": 1.0e2,\t\"a\" : {\"b\": \"}\\\"\", \"c\": [1, {}]} , \"z\":{\"a\": {\"x\": 2}}, \"big\": 123456789012345678901234567890}\n";
        let file = home.put("x.json", text);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        let choice = editing(json_edit("x.json".into(), some, |data| {
            [vec!["a".to_string()], vec!["z".into(), "a".into()], vec!["none".into()]].into_iter().filter(|k| dig(data, k).is_some()).collect()
        }));
        let (code, _, said) = home.run(&choice);
        assert_eq!(code, 0, "{said:?}");
        let left = "{ \"n\": 1.0e2,\t\"a\" : {} , \"z\":{\"a\": {}}, \"big\": 123456789012345678901234567890}\n";
        assert_eq!(fs::read_to_string(&file).unwrap(), left);
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o640);
        fs::write(&file, "{\"a\": {\"b\": 1}").unwrap(); // damaged
        home.run(&choice);
        assert_eq!(fs::read_to_string(&file).unwrap(), "{\"a\": {\"b\": 1}");
    }

    #[test]
    fn lines_of_a_file() {
        let home = Home::new();
        let file = home.put("prefs.js", b"user_pref(\"a\", 1);\nuser_pref(\"b\", \"\xff\");\nuser_pref(\"a\", 2);\n");
        let choice = editing(line_edit("prefs.js".into(), some, r#"user_pref\("a""#));
        assert_eq!(home.run(&choice).0, 0);
        assert_eq!(fs::read(file).unwrap(), b"user_pref(\"b\", \"\xff\");\n");
    }
}
