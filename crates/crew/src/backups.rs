// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Is a backup of the personal files set up? This only reads the settings of the backup tools. It never starts, changes or repairs one.
//!
//! An installed tool alone doesn't count, only one that was told what to do. The settings can hold addresses, passwords and names, so nothing
//! from them is ever shown: only the name of the tool, when it last ran, and what this app thinks about it. What isn't known is called not
//! known, and never "never".

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use nix::unistd::{AccessFlags, access};
use regex::{Captures, Regex};
use serde_json::{Map, Value as Json};

use crate::cleanup::normal;
use crate::copies::{self, Place};
use crate::files::{Mount, mounts_of};
use crate::pc::{Pc, TOO_SLOW, in_folder};
use crate::report::Report;
use crate::sealed;
use crate::sqlite::Database;
use crate::step::Mark;
use crate::system::{Pm, System, os_release};
use crate::text::{capital, date, moment, parts_of};
use crate::tr;

/// Seconds for all commands together, and for one of them.
const PATIENCE: f64 = 1.5;
const PATIENCE_FOR_ONE: f64 = 0.8;
const DAY: f64 = 86400.0;
const LONG_AGO: f64 = 30.0 * DAY;
/// Bytes. No settings file that is written by hand comes near that.
const MOST: u64 = 150_000;
/// What programs write for themselves, and the table of the kernel.
const MOST_DATA: u64 = 5_000_000;
const MOST_DATABASE: u64 = 60_000_000;

macro_rules! patterns {
    ($($name:ident = $text:literal;)*) => {$(
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($text).expect("a fixed pattern"));
    )*};
}

patterns! {
    KDE_MARK = r"\[\$\w+\]$";
    PLAN = r"^Plan/[0-9]+$";
    // "20260131T101500Z", "20260131 1015", "20260131"
    COMPACT = r"^([0-9]{4})([0-9]{2})([0-9]{2})(?:[T ]?([0-9]{2})([0-9]{2})([0-9]{2})?(?:(Z)|([+-])([0-9]{2}):?([0-9]{2}))?)?$";
    // "2026-01-31T10:15:00.123+01:00", "2026-01-31 10:15:00", "2026-01-31_10-15-00", "2026,1,31,10,15,0.5"
    APART = r"(?x)^ ([0-9]{4}) [-,] ([0-9]{1,2}) [-,] ([0-9]{1,2})
        (?: [T\ _,] ([0-9]{1,2}) [-:,] ([0-9]{1,2}) (?: [-:,] ([0-9]{1,2}) (?:\.[0-9]*)? )? (?: (Z) | ([+-]) ([0-9]{2}) :? ([0-9]{2}) )? )? $";
    MOMENT = r"[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2}";
    NOT_SAVING = r"\b(?:verify|restore|collection-status|cleanup|list-current-files|remove-\S+)\b";
    WITH_N = r"^-[a-zA-Z]*n[a-zA-Z]*$";
    BACKUP = r"\bbackup\b";
    CREATE = r"\bcreate\b";
    REPOSITORY = r"\brepository\b";
    KOPIA_SNAPSHOT = r"\bsnap(?:shot)?\s+create\b";
    BRACES = r"\$\{(\w+)\}";
    VARIABLE = r"\$(\w+)";
    VALUE = r#"(?m)^[ \t]*(?:(?:export|readonly|local)[ \t]+)?(\w+)=("[^"\n]*"|'[^'\n]*'|[^\s;"']*)"#;
    HOME = "~|%h";
    COMMENT = r"(?m)(^|\s)#.*$";
    PARTS = r"[;&|()`\n]+";
    SETS_A_VALUE = r"^\w+=";
    A_VALUE_OF_CRON = r"^\s*\w+\s*=";
    UNIT = r"(?m)^[ \t]*Unit[ \t]*=[ \t]*(\S+)";
    STARTS = r"(?m)^[ \t]*ExecStart(?:Pre|Post)?[ \t]*=[ \t]*(.*)$";
    PLAIN_NAME = "^[A-Za-z0-9_-]+$";
    SPARE_COPY = r"^\.|[~#]$|,v$|\.(?:rpm(?:save|orig|new)|swp|cfsaved)$";
    REPOSITORIES = r"(?m)^[ \t]*repositories:[ \t]*(?:\n[ \t]*-|\[)";
    LOCATIONS = "(?m)^locations:";
    BACKENDS = "(?m)^backends:";
    JOB_OF_VEEAM = r"\{[0-9a-f]{8}-[0-9a-f-]{27}\}";
    SNAPPER_CONFIGS = r#"(?m)^[ \t]*SNAPPER_CONFIGS=["']?([^"'\n]*)"#;
    SUBVOLUME = r#"(?m)^[ \t]*SUBVOLUME=["']?([^"'\n]*)"#;
    TIMELINE = r#"(?m)^[ \t]*TIMELINE_CREATE=["']?yes"#;
}

/// What a tool is good for here. The best one comes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Files,
    Snapshots,
    Unsure,
    Unused,
}

/// Why settings that are there can't be used.
#[derive(Debug, Clone, PartialEq)]
enum Unread {
    Locked,
    Broken,
    Other(String),
}

impl Unread {
    fn words(self) -> String {
        match self {
            Unread::Locked => tr!("It is there, but its settings can't be read without a password."),
            Unread::Broken => tr!("It is there, but its settings couldn't be understood."),
            Unread::Other(why) => why,
        }
    }
}

/// When a tool last ran.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Last {
    Unknown,
    Never,
    At(f64),
}

impl Last {
    fn known(at: Option<f64>) -> Last {
        at.map_or(Last::Unknown, Last::At)
    }

    /// The newest one that is known.
    fn of(dates: impl IntoIterator<Item = Option<f64>>) -> Last {
        Last::known(dates.into_iter().flatten().max_by(f64::total_cmp))
    }

    fn time(self) -> Option<f64> {
        if let Last::At(at) = self { Some(at) } else { None }
    }
}

#[derive(Debug, Clone)]
struct Tool {
    name: &'static str,
    kind: Kind,
    last: Last,
    /// The newest run ended with an error.
    failed: bool,
    /// It has found out itself that what it saved is damaged.
    broken: bool,
    /// The date only says when it was started, not how it went.
    begun: bool,
    /// Does it start by itself?
    itself: Option<bool>,
    /// Keeps the copies on the disk that they are meant to protect.
    near: bool,
    /// Does it cover the home folder?
    home: Option<bool>,
    /// Does it take snapshots of the system by itself?
    root: bool,
    notes: Vec<String>,
    /// The note begins with its name and says everything.
    only_the_note: bool,
}

impl Tool {
    fn new(name: &'static str, kind: Kind) -> Tool {
        Tool {
            name,
            kind,
            last: Last::Unknown,
            failed: false,
            broken: false,
            begun: false,
            itself: None,
            near: false,
            home: None,
            root: false,
            notes: vec![],
            only_the_note: false,
        }
    }

    fn note(mut self, note: String) -> Tool {
        self.notes.push(note);
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum How {
    Timer,
    Cron,
}

/// What a timer or cron starts.
#[derive(Debug, Clone)]
struct Job {
    how: How,
    home: Option<bool>,
    /// With settings in a place of its own.
    custom: bool,
    last: Option<f64>,
    failed: bool,
    begun: bool,
    near: bool,
}

/// The time zone of a date that doesn't name one.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Zone {
    Utc,
    Local,
}

// ---------- small readers ---------------------------------------------------

/// A whole file, or nothing if there is none. Pipes and devices are never opened, because that alone can block or set something off.
fn raw(path: &Path, most: u64) -> Result<Vec<u8>, Unread> {
    #[cfg(test)]
    if tests::locked(path) {
        return Err(Unread::Locked);
    }
    let unread = |e: io::Error| if e.kind() == io::ErrorKind::PermissionDenied { Err(Unread::Locked) } else { Ok(vec![]) };
    match fs::metadata(path) {
        Ok(it) if !it.is_file() => return Ok(vec![]),
        Ok(it) if it.len() > most => return Err(Unread::Broken),
        Ok(_) => {}
        Err(e) => return unread(e),
    }
    let file = match OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY).open(path) {
        Ok(file) => file,
        Err(e) => return unread(e),
    };
    let mut data = vec![];
    // it can be another one by now
    if !file.metadata().is_ok_and(|it| it.is_file()) || file.take(most + 1).read_to_end(&mut data).is_err() {
        return Ok(vec![]);
    }
    if data.len() as u64 > most { Err(Unread::Broken) } else { Ok(data) }
}

fn text(path: &Path, most: u64) -> Result<String, Unread> {
    raw(path, most).map(|data| String::from_utf8_lossy(&data).into_owned())
}

fn text_if_any(path: &Path, most: u64) -> String {
    text(path, most).unwrap_or_default()
}

fn names(folder: &Path) -> Vec<String> {
    in_folder(folder).iter().filter_map(|p| Some(p.file_name()?.to_str()?.to_string())).take(1000).collect()
}

fn uncommented(content: &str, marks: &[char]) -> String {
    content.lines().filter(|line| !line.trim_start().starts_with(marks)).collect::<Vec<_>>().join("\n")
}

/// The sections of a settings file. What comes before the first one is in "".
fn ini(content: &str) -> BTreeMap<String, HashMap<String, String>> {
    let mut found = BTreeMap::from([(String::new(), HashMap::new())]);
    let mut section = String::new();
    for line in uncommented(content, &['#', ';']).lines() {
        if let Some(name) = line.trim().strip_prefix('[').and_then(|l| l.strip_suffix(']')).filter(|n| !n.is_empty()) {
            section = name.to_string();
            found.entry(section.clone()).or_default();
        } else if let Some((key, value)) = line.split_once('=') {
            let key = KDE_MARK.replace(key.trim(), "").into_owned(); // KDE marks some keys with [$e]
            found.entry(section.clone()).or_default().insert(key, value.trim().to_string());
        }
    }
    found
}

/// A value of such a section, "" if there is none.
fn value<'a>(keys: &'a HashMap<String, String>, name: &str) -> &'a str {
    keys.get(name).map_or("", String::as_str)
}

/// No settings at all are no mistake.
fn json(content: &str) -> Result<Json, Unread> {
    if content.trim().is_empty() { Ok(Json::Null) } else { serde_json::from_str(content).map_err(|_| Unread::Broken) }
}

fn object(content: &str) -> Result<Map<String, Json>, Unread> {
    match json(content)? {
        Json::Object(keys) => Ok(keys),
        Json::Null => Ok(Map::new()),
        _ => Err(Unread::Broken),
    }
}

/// Is there anything in it?
fn filled(value: Option<&Json>) -> bool {
    match value {
        None | Some(Json::Null) => false,
        Some(Json::Bool(yes)) => *yes,
        Some(Json::Number(n)) => n.as_f64() != Some(0.0),
        Some(Json::String(text)) => !text.is_empty(),
        Some(Json::Array(list)) => !list.is_empty(),
        Some(Json::Object(keys)) => !keys.is_empty(),
    }
}

/// A copy of a database in memory, see there.
struct Copy {
    db: Database,
    /// The newest changes can still be in the file next to it.
    behind: bool,
}

type Rows = Vec<Vec<Option<String>>>;

impl Copy {
    fn of(path: &Path) -> Result<Copy, Unread> {
        let data = raw(path, MOST_DATABASE)?;
        let mut waiting = path.as_os_str().to_owned();
        waiting.push("-wal");
        let behind = !data.is_empty() && fs::metadata(waiting).is_ok_and(|it| it.len() > 0);
        Ok(Copy { db: Database::copy(data, Duration::from_millis(300)).map_err(|_| Unread::Broken)?, behind })
    }

    /// Nothing if the table isn't there.
    fn rows(&self, question: &str) -> Result<Rows, Unread> {
        self.db.run(question).or_else(|why| if why.contains("no such") { Ok(vec![]) } else { Err(Unread::Broken) })
    }
}

/// The path of an address such as "file:///media/x". None for a place that isn't on this PC.
fn local_path(address: &str, home: &str) -> Option<String> {
    let address = address.replace("$HOME", home);
    let Some((kind, rest)) = address.split_once("://") else { return Some(address) };
    if kind != "file" || !rest.starts_with('/') {
        return None;
    }
    let (mut path, mut bytes) = (vec![], rest.as_bytes().iter());
    while let Some(byte) = bytes.next() {
        let code = bytes.as_slice().get(..2).filter(|_| *byte == b'%').and_then(|code| u8::from_str_radix(str::from_utf8(code).ok()?, 16).ok());
        path.push(code.unwrap_or(*byte));
        if code.is_some() {
            bytes.nth(1);
        }
    }
    String::from_utf8(path).ok()
}

/// Days since 1970.
fn day_number(year: i32, month: i32, day: i32) -> i64 {
    // counted from March, so that the day that only some years have is the last one
    let (year, month) = if month > 2 { (i64::from(year), month - 3) } else { (i64::from(year) - 1, month + 9) };
    let day = i64::from((153 * month + 2) / 5 + day - 1);
    let (era, year) = (year.div_euclid(400), year.rem_euclid(400));
    era * 146_097 + year * 365 + year / 4 - year / 100 + day - 719_468
}

/// Does the text fit, if each * stands for anything?
fn fits(text: &str, pattern: &str) -> bool {
    let mut parts = pattern.split('*');
    let Some(mut rest) = text.strip_prefix(parts.next().unwrap_or_default()) else { return false };
    let Some(end) = parts.next_back() else { return rest.is_empty() };
    for part in parts {
        let Some((_, after)) = rest.split_once(part) else { return false };
        rest = after;
    }
    rest.ends_with(end)
}

/// One look at this PC, with one time limit for all commands.
struct Look<'a> {
    pc: &'a Pc,
    now: f64,
    until: f64,
    /// The home folder as the system knows it.
    home: String,
    mounts: OnceCell<Vec<Mount>>,
    jobs: OnceCell<Vec<(&'static str, Job)>>,
}

/// A place in a file system, whatever it is mounted as.
#[derive(Debug, Clone, PartialEq)]
struct Spot {
    disk: PathBuf,
    inside: PathBuf,
}

impl Look<'_> {
    fn new(pc: &Pc) -> Look<'_> {
        let home = pc.shown(&pc.home).to_string_lossy().into_owned();
        Look { pc, now: pc.now(), until: pc.steady() + PATIENCE, home, mounts: OnceCell::new(), jobs: OnceCell::new() }
    }

    fn ask(&self, cmd: &[&str]) -> (i32, String) {
        let left = self.until - self.pc.steady();
        if left > 0.05 { self.pc.run_for(left.min(PATIENCE_FOR_ONE), cmd) } else { (TOO_SLOW, String::new()) }
    }

    /// None for the future, and for the time before any of these tools.
    fn sane(&self, at: f64) -> Option<f64> {
        (at > 1e9 && at <= self.now + 300.0).then_some(at)
    }

    /// A date as a number, in any of the forms that the tools use. None for what isn't one or makes no sense.
    fn when(&self, date: &str, usual: Zone) -> Option<f64> {
        let date = COMPACT.captures(date).or_else(|| APART.captures(date))?;
        let number = |n| date.get(n).map_or(Some(0), |part| part.as_str().parse::<i32>().ok());
        let [year, month, day, hour, minute, second] = [number(1)?, number(2)?, number(3)?, number(4)?, number(5)?, number(6)?];
        if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
            return None;
        }
        let days = day_number(year + month / 12, month % 12 + 1, 1) - day_number(year, month, 1);
        if day < 1 || i64::from(day) > days {
            return None;
        }
        let utc = day_number(year, month, day) as f64 * DAY + f64::from(hour * 3600 + minute * 60 + second);
        let more = f64::from(number(9)? * 3600 + number(10)? * 60);
        self.sane(match date.get(8).map(|sign| sign.as_str()) {
            Some("-") => utc + more,
            Some(_) => utc - more,
            None if date.get(7).is_some() || usual == Zone::Utc => utc,
            None => moment(year, month, day, hour, minute, second),
        })
    }

    /// What starts by itself, one job for each tool.
    fn jobs(&self) -> &[(&'static str, Job)] {
        self.jobs.get_or_init(|| self.all_jobs())
    }

    fn job(&self, name: &str) -> Option<&Job> {
        self.jobs().iter().find(|(tool, _)| *tool == name).map(|(_, job)| job)
    }

    // ---------- where things are --------------------------------------------

    /// Where a path is. From the table of the kernel, because looking at the path itself could wait for a network drive. None: not known.
    fn place(&self, path: &Path) -> Option<Spot> {
        let mounts = self.mounts.get_or_init(|| mounts_of(&raw(&self.pc.path("/proc/self/mountinfo"), MOST_DATA).unwrap_or_default()));
        let path = normal(path);
        // the newest one wins, as it covers the others at the same place
        let here = mounts.iter().filter(|m| !m.source.as_os_str().is_empty() && m.place.is_absolute() && path.starts_with(&m.place));
        let mount = here.max_by_key(|m| m.place.components().count())?;
        Some(Spot { disk: mount.source.clone(), inside: normal(&mount.root.join(path.strip_prefix(&mount.place).ok()?)) })
    }

    /// Is it on the disk of the home folder? Never for the places where other disks get mounted: without the disk, they look like a part of
    /// this one.
    fn same_disk(&self, path: &str) -> bool {
        let path = normal(&self.pc.shown(Path::new(path)));
        let other = ["/mnt", "/media", "/run", "/net"].iter().any(|start| path.to_string_lossy().starts_with(start));
        if !path.is_absolute() || other {
            return false;
        }
        self.place(&path).is_some_and(|spot| self.place(Path::new(&self.home)).is_some_and(|mine| mine.disk == spot.disk))
    }

    /// None: a place on another PC, or one that isn't known.
    fn all_near(&self, mut paths: impl Iterator<Item = Option<String>>) -> bool {
        paths.by_ref().take(50).all(|path| path.is_some_and(|path| self.same_disk(&path)))
    }

    fn program_there(&self, programs: &[&str]) -> bool {
        let folders = [self.pc.home.join(".local/bin"), self.pc.path("/usr/local/bin")];
        programs.iter().any(|p| self.pc.have(p) || folders.iter().any(|folder| folder.join(p).exists()))
    }

    fn have_cron(&self) -> bool {
        self.pc.have("cron") || self.pc.have("crond")
    }

    /// Is there a file with such a word in its name in one of these folders?
    fn any_named(&self, folders: &[&str], words: &[&str]) -> bool {
        folders.iter().any(|folder| names(&self.pc.path(folder)).iter().any(|name| words.iter().any(|w| name.contains(w))))
    }

    /// The home folder of this account, a folder in it, or everything.
    fn is_home(&self, word: &str) -> bool {
        // systems that are one image keep /home in /var, and both names are in use there
        let plain = |path: &str| path.strip_prefix("/var").filter(|rest| rest.starts_with("/home")).unwrap_or(path).to_string();
        let path = plain(word.trim_end_matches(['/', '*']));
        word.starts_with('/') && (path.is_empty() || path == "/home" || Path::new(&path).starts_with(plain(&self.home)))
    }
}

// ---------- timers and cron -------------------------------------------------

const SYSTEM_UNITS: [&str; 5] =
    ["/etc/systemd/system", "/run/systemd/system", "/usr/local/lib/systemd/system", "/usr/lib/systemd/system", "/lib/systemd/system"];
const USER_UNITS: [&str; 5] = ["/etc/systemd/user", "/run/systemd/user", "/usr/local/lib/systemd/user", "/usr/lib/systemd/user", "/lib/systemd/user"];
/// The programs that a job can start, and the names of their tools.
const TOOLS_OF_JOBS: [(&str, &str); 12] = [
    ("borg", "BorgBackup"),
    ("restic", "restic"),
    ("resticprofile", "resticprofile"),
    ("autorestic", "autorestic"),
    ("kopia", "Kopia"),
    ("duplicity", "Duplicity"),
    ("rclone", "rclone"),
    ("rsync", "rsync"),
    ("btrbk", "btrbk"),
    ("borgmatic", "borgmatic"),
    ("rsnapshot", "rsnapshot"),
    ("sanoid", "sanoid"),
];
const SHELLS: [&str; 4] = ["sh", "bash", "dash", "zsh"];
/// What else comes before the program that does the work.
const WRAPPERS: [&str; 29] = [
    "",
    "sudo",
    "doas",
    "nice",
    "ionice",
    "env",
    "exec",
    "time",
    "nohup",
    "flock",
    "timeout",
    "systemd-inhibit",
    "systemd-cat",
    "chronic",
    "if",
    "then",
    "else",
    "do",
    "while",
    "until",
    "!",
    "{",
    "command",
    "setsid",
    "chrt",
    "caffeinate",
    "cronic",
    "runuser",
    "su",
];
const COMMANDS_OF_RESTIC: [&str; 19] = [
    "backup",
    "forget",
    "prune",
    "check",
    "snapshots",
    "restore",
    "copy",
    "init",
    "stats",
    "unlock",
    "diff",
    "ls",
    "find",
    "mount",
    "cache",
    "list",
    "tag",
    "rewrite",
    "repair",
];
/// What borgmatic does instead of a whole run.
const ELSE_OF_BORGMATIC: [&str; 25] = [
    "rcreate",
    "repo-create",
    "init",
    "transfer",
    "prune",
    "compact",
    "check",
    "extract",
    "config",
    "export-tar",
    "mount",
    "umount",
    "restore",
    "rlist",
    "repo-list",
    "list",
    "rinfo",
    "repo-info",
    "info",
    "break-lock",
    "borg",
    "key",
    "delete",
    "repo-delete",
    "recreate",
];
/// The word after one of these is no folder that gets saved.
const NOT_FOLDERS: [&str; 17] = [
    "-e",
    "--exclude",
    "--iexclude",
    "--exclude-file",
    "--exclude-from",
    "--pattern",
    "--patterns-from",
    "--repo",
    "--repository-file",
    "--password-file",
    "--password-command",
    "--cache-dir",
    "--log-file",
    "--rsh",
    "--ssh-key",
    "--config",
    "--filter",
];
/// These neither, but for rsync they stand alone.
const NOT_FOR_RSYNC: [&str; 3] = ["-r", "-p", "-c"];

/// Does this command make a copy? The same programs also list, check and delete copies.
fn works(program: &str, args: &[&str]) -> bool {
    let line = args.join(" ");
    let words: Vec<&str> = args.iter().copied().filter(|a| !a.starts_with('-')).collect();
    let says = |any: &[&str]| words.iter().any(|w| any.contains(w));
    let only_shows = args.contains(&"--dry-run")
        || program != "rsnapshot" && args.contains(&"-n")
        || program == "rsync" && args.iter().any(|a| WITH_N.is_match(a));
    !only_shows
        && match program {
            "borg" => says(&["create"]),
            "restic" => args.iter().find(|a| COMMANDS_OF_RESTIC.contains(a)) == Some(&"backup"),
            "resticprofile" => BACKUP.is_match(&line),
            "autorestic" => says(&["backup", "cron"]),
            "kopia" => KOPIA_SNAPSHOT.is_match(&line),
            "duplicity" => words.len() > 1 && !NOT_SAVING.is_match(&line),
            "rclone" => says(&["copy", "copyto", "sync", "bisync", "move"]),
            "rsync" => !args.contains(&"--daemon") && words.len() > 1,
            "btrbk" => says(&["run", "snapshot", "resume"]),
            // only whole words: "config" is also in the path of its settings
            "borgmatic" => CREATE.is_match(&line) || !says(&ELSE_OF_BORGMATIC),
            "rsnapshot" => !words.is_empty() && !says(&["configtest", "du", "diff", "help", "version"]) && !args.contains(&"-t"),
            "sanoid" => args.contains(&"--cron") || args.contains(&"--take-snapshots"),
            _ => false,
        }
}

/// The rest of a line after so many words.
fn after_words(line: &str, count: usize) -> Option<&str> {
    (0..count)
        .try_fold(line.trim_start(), |rest, _| rest.split_once(char::is_whitespace).map(|(_, more)| more.trim_start()))
        .filter(|rest| !rest.is_empty())
}

/// Does cron use a file with this name in its folders? Debian's skips every name with a dot, and so does its run-parts, which Arch has too.
/// The others skip only copies.
fn runs(family: &HashSet<String>, name: &str, daemon: bool) -> bool {
    let strict = family.contains("debian") || family.contains("ubuntu") || !daemon && family.contains("arch");
    if strict { PLAIN_NAME.is_match(name) } else { !SPARE_COPY.is_match(name) }
}

/// The first place counts. That is also how a unit is turned off for good: with a link to nowhere.
fn unit_file(folders: &[PathBuf], name: &str) -> String {
    let mut files = folders.iter().filter(|_| !name.contains('/')).map(|folder| folder.join(name));
    files.find(|file| file.symlink_metadata().is_ok()).map_or_else(String::new, |file| text_if_any(&file, MOST))
}

impl Look<'_> {
    /// Often not known, because the list of folders can also be in a file or in a variable.
    fn covers_home(&self, program: &str, args: &[&str]) -> Option<bool> {
        let left_out = args.iter().enumerate().filter_map(|(n, a)| match *a {
            "-e" | "--exclude" | "--iexclude" => args.get(n + 1).copied(),
            a => a.strip_prefix("--exclude="),
        });
        let whole_home = |x: &str| ["/home", "/var/home", &self.home].contains(&x.trim_end_matches(['/', '*']));
        if left_out.into_iter().any(whole_home) {
            return Some(false);
        }
        let no_folder = |before: &str| NOT_FOLDERS.contains(&before) || program != "rsync" && NOT_FOR_RSYNC.contains(&before);
        let before = std::iter::once("").chain(args.iter().copied());
        let mut words: Vec<&str> = args
            .iter()
            .copied()
            .zip(before)
            .filter(|(a, before)| !a.starts_with('-') && !no_folder(before) && !a.contains("::"))
            .map(|(a, _)| a)
            .collect();
        // the last one says where to
        if ["rsync", "rclone", "duplicity"].contains(&program) {
            words.pop();
        }
        if words.iter().any(|w| self.is_home(w)) {
            return Some(true);
        }
        words.retain(|w| !["create", "backup"].contains(w));
        let in_a_file = args.iter().any(|a| ["--files-from", "--paths-from", "--patterns-from"].iter().any(|option| a.starts_with(option)));
        let listed = ["borg", "restic"].contains(&program) && !words.is_empty() && !in_a_file;
        (listed && words.iter().all(|w| w.starts_with('/'))).then_some(false)
    }

    /// Do the copies go to the disk that the home folder is on? Only when the command itself says where to.
    fn target_near(&self, program: &str, args: &[&str]) -> bool {
        let to = match program {
            "rsync" | "rclone" | "duplicity" => args.iter().rfind(|a| !a.starts_with('-')).map(|a| a.strip_prefix("file://").unwrap_or(a)),
            "borg" => args.iter().find_map(|a| a.split_once("::")).map(|(to, _)| to),
            _ => args.windows(2).find_map(|pair| if let ["-r" | "--repo", to] = pair { Some(*to) } else { None }),
        };
        to.is_some_and(|to| to.starts_with('/') && self.same_disk(to))
    }

    /// The backup tools that a command or a script starts. follow: also look into the script that it names. package: it belongs to a package,
    /// and those use rsync for lists and mirrors, which are no backup.
    fn recognise(&self, script: &str, home: &str, how: How, mut follow: bool, package: bool) -> Vec<(&'static str, Job)> {
        let script = filled_in(script, home);
        let mut found = vec![];
        for part in PARTS.split(&COMMENT.replace_all(&script, "")) {
            let words: Vec<&str> = part.split_whitespace().take(200).map(|w| w.trim_matches(['"', '\''])).collect();
            let (mut wrapped, mut rest) = ("", words.as_slice());
            while let Some((word, args)) = rest.split_first() {
                rest = args;
                let path = word.trim_start_matches(['-', '@', '+', '!', ':']);
                let name = path.rsplit('/').next().unwrap_or_default();
                if let Some((program, tool)) = TOOLS_OF_JOBS.iter().find(|(program, _)| *program == name && !word.starts_with("--")) {
                    if works(program, args) && !(package && ["rsync", "rclone"].contains(program)) {
                        let custom = args.iter().any(|a| a.starts_with("--config") || *a == "-c");
                        let (home, near) = (self.covers_home(program, args), self.target_near(program, args));
                        found.push((*tool, Job { how, home, custom, last: None, failed: false, begun: false, near }));
                    }
                    break;
                }
                let wraps = WRAPPERS.contains(&name) || SHELLS.contains(&name);
                if follow && path.starts_with('/') && !wraps && (wrapped.is_empty() || SHELLS.contains(&wrapped)) {
                    follow = false;
                    let inner = text_if_any(&self.pc.path(self.pc.shown(Path::new(path))), MOST);
                    if inner.starts_with("#!") {
                        let package = ["/usr/lib", "/usr/share", "/usr/bin", "/usr/sbin"].iter().any(|start| path.starts_with(start));
                        found.extend(self.recognise(&inner, home, how, false, package));
                    }
                }
                if wraps {
                    wrapped = if name.is_empty() { wrapped } else { name };
                } else if wrapped.is_empty() && !SETS_A_VALUE.is_match(word) {
                    break;
                }
            }
        }
        found
    }

    fn timers(&self, user: bool) -> Vec<(&'static str, Job)> {
        let system = |units: [&str; 5]| units.map(|folder| self.pc.path(folder));
        let mut folders = vec![];
        if user {
            folders.extend([self.pc.config_home().join("systemd/user"), self.pc.data_home().join("systemd/user")]);
        }
        folders.extend(system(if user { USER_UNITS } else { SYSTEM_UNITS }));
        let (mut links, mut seen) = (vec![], HashSet::new());
        for folder in &folders {
            for wants in names(folder).iter().filter(|n| n.ends_with(".wants") || n.ends_with(".requires")) {
                for name in names(&folder.join(wants)).into_iter().filter(|n| n.ends_with(".timer")) {
                    if seen.insert(name.clone()) {
                        links.push((folder.join(wants).join(&name), name));
                    }
                }
            }
        }
        let stamps = if user { self.pc.data_home() } else { self.pc.path("/var/lib") }.join("systemd/timers");
        let (mut found, mut services) = (vec![], vec![]);
        for (link, name) in links.iter().take(300) {
            let timer = unit_file(&folders, name);
            if timer.is_empty() {
                continue;
            }
            let service =
                UNIT.captures(&timer).map_or_else(|| name.strip_suffix("timer").unwrap_or(name).to_string() + "service", |m| m[1].to_string());
            let mut content = unit_file(&folders, &service);
            if let Some((before, _)) = service.split_once('@').filter(|_| content.is_empty() && service.ends_with(".service")) {
                content = unit_file(&folders, &format!("{before}@.service"));
            }
            if content.is_empty() {
                continue;
            }
            for more in folders.iter().map(|folder| folder.join(format!("{service}.d"))) {
                for extra in names(&more).iter().filter(|n| n.ends_with(".conf")) {
                    content += "\n";
                    content += &text_if_any(&more.join(extra), MOST);
                }
            }
            let content = content.replace("\\\n", " ");
            let commands: Vec<&str> = STARTS.captures_iter(&content).filter_map(|m| Some(m.get(1)?.as_str())).collect();
            for (tool, mut job) in self.recognise(&commands.join("\n"), if user { &self.home } else { "/root" }, How::Timer, true, false) {
                (job.last, job.begun) = (self.stamp_of(&stamps.join(format!("stamp-{name}")), link), true);
                found.push((tool, job));
                services.push(service.clone());
            }
        }
        if found.is_empty() {
            return found;
        }
        let mut cmd = vec!["systemctl"];
        cmd.extend(user.then_some("--user"));
        cmd.extend(["show", "-p", "Id,Result,ExecMainExitTimestamp", "--"]);
        let mut asked = HashSet::new();
        cmd.extend(services.iter().map(String::as_str).filter(|s| asked.insert(*s)));
        let out = self.ask(&cmd).1;
        let states: Vec<HashMap<&str, &str>> = out.split("\n\n").map(|block| block.lines().filter_map(|row| row.split_once('=')).collect()).collect();
        for (service, (_, job)) in services.iter().zip(&mut found) {
            let Some(state) = states.iter().rfind(|state| state.get("Id") == Some(&service.as_str())) else { continue };
            let ended = state.get("ExecMainExitTimestamp").and_then(|at| MOMENT.find(at)).and_then(|at| self.when(at.as_str(), Zone::Local));
            // it only knows about the time since the PC started
            if ended.is_some() {
                (job.last, job.begun, job.failed) = (ended, false, state.get("Result").is_some_and(|result| *result != "success"));
            }
        }
        found
    }

    /// When systemd last started a timer. It also makes this mark when a timer is turned on, and that is no run.
    fn stamp_of(&self, stamp: &Path, link: &Path) -> Option<f64> {
        let time = |path: &Path| Some(path.symlink_metadata().ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64());
        time(stamp).filter(|at| time(link).is_some_and(|turned_on| *at > turned_on + 600.0)).and_then(|at| self.sane(at))
    }

    fn cron(&self) -> Vec<(&'static str, Job)> {
        // without it, nothing starts what is in these files
        if !self.have_cron() {
            return vec![];
        }
        let release = os_release(self.pc);
        let family =
            release.iter().filter(|(k, _)| *k == "ID" || *k == "ID_LIKE").flat_map(|(_, v)| v.split_whitespace().map(String::from)).collect();
        // with how many words come before the command, apart from the time
        let mut texts = vec![];
        if self.pc.have("crontab") {
            texts.push((self.ask(&["crontab", "-l"]).1, 0, self.home.as_str()));
        }
        let more = self.pc.path("/etc/cron.d");
        texts.push((text_if_any(&self.pc.path("/etc/crontab"), MOST), 1, "/root"));
        texts.extend(names(&more).iter().filter(|n| runs(&family, n, true)).map(|n| (text_if_any(&more.join(n), MOST), 1, "/root")));
        let mut found = vec![];
        for (content, more, home) in &texts {
            for line in uncommented(content, &['#']).lines().filter(|line| !A_VALUE_OF_CRON.is_match(line)) {
                let time = if line.trim_start().starts_with('@') { 1 } else { 5 };
                if let Some(command) = after_words(line, time + more) {
                    found.extend(self.recognise(command, home, How::Cron, true, false));
                }
            }
        }
        for folder in ["hourly", "daily", "weekly", "monthly"].map(|d| self.pc.path(format!("/etc/cron.{d}"))) {
            for file in names(&folder).iter().filter(|n| runs(&family, n, false)).map(|n| folder.join(n)) {
                let content = if access(&file, AccessFlags::X_OK).is_ok() { text_if_any(&file, MOST) } else { String::new() };
                if content.starts_with("#!") {
                    found.extend(self.recognise(&content, "/root", How::Cron, false, false));
                }
            }
        }
        found
    }

    fn all_jobs(&self) -> Vec<(&'static str, Job)> {
        let mut found: Vec<(&'static str, Job)> = vec![];
        for (tool, job) in [self.timers(true), self.timers(false), self.cron()].concat() {
            let Some((_, old)) = found.iter_mut().find(|(name, _)| *name == tool) else {
                found.push((tool, job));
                continue;
            };
            let home = match (old.home, job.home) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), Some(false)) => Some(false),
                _ => None,
            };
            let (custom, near) = (old.custom || job.custom, old.near && job.near);
            let newest = if job.last.unwrap_or(0.0) > old.last.unwrap_or(0.0) { job } else { old.clone() };
            *old = Job { home, custom, near, ..newest };
        }
        found
    }
}

/// With the values of its variables, as far as they are simply written down.
fn filled_in(script: &str, home: &str) -> String {
    let mut script = BRACES.replace_all(&script.replace("\\\n", " "), |m: &Captures| format!("${}", &m[1])).into_owned();
    let mut values = HashMap::from([("HOME".to_string(), home.to_string())]);
    for m in VALUE.captures_iter(&script) {
        values.insert(m[1].to_string(), m[2].trim_matches(['"', '\'']).chars().take(300).collect());
    }
    // a value can name others, but a script that names them again and again would grow without an end
    let mut room = 1_000_000_usize;
    for _ in 0..3 {
        let grown = VARIABLE.replace_all(&script, |m: &Captures| match values.get(&m[1]) {
            Some(value) if value.len() <= room => {
                room -= value.len();
                value.clone()
            }
            _ => m[0].to_string(),
        });
        script = grown.into_owned();
    }
    let (mut out, mut done) = (String::with_capacity(script.len()), 0);
    for mark in HOME.find_iter(&script) {
        let (before, after) = (&script[..mark.start()], &script[mark.end()..]);
        let alone = !before.ends_with(|c: char| c.is_alphanumeric() || "_/.".contains(c))
            && (after.is_empty() || after.starts_with(|c: char| c == '/' || c.is_whitespace()));
        out += &script[done..mark.start()];
        out += if mark.as_str() == "%h" || alone { home } else { mark.as_str() };
        done = mark.end();
    }
    out + &script[done..]
}

// ---------- tools that copy personal files ----------------------------------

/// The folders of a tool for settings and data, normal or of its Flatpak.
struct Folders {
    config: PathBuf,
    data: PathBuf,
    flatpak: bool,
}

/// None: the tool isn't set up.
type Found = Result<Option<Tool>, Unread>;

fn deja_dup(look: &Look, at: &Folders) -> Found {
    let keys = if at.flatpak {
        // without access to the settings of the desktop, a Flatpak app gets a file for them
        ini(&text(&at.config.join("glib-2.0/settings/keyfile"), MOST)?).remove("org/gnome/deja-dup").unwrap_or_default()
    } else {
        let (code, out) = look.ask(&["gsettings", "list-recursively", "org.gnome.DejaDup"]);
        let rows = out.lines().filter_map(|row| row.strip_prefix("org.gnome.DejaDup ")?.trim_start().split_once(' '));
        let keys: HashMap<String, String> = rows.map(|(key, value)| (key.to_string(), value.trim().to_string())).collect();
        if code != 0 || !keys.contains_key("last-backup") {
            return Err(Unread::Other(tr!("It is there, but its settings couldn't be read.")));
        }
        keys
    };
    let [last, started] = ["last-backup", "last-run"].map(|key| value(&keys, key).trim_matches(['"', '\'']));
    let periodic = value(&keys, "periodic") == "true";
    if last.is_empty() && started.is_empty() && !periodic {
        return Ok(None);
    }
    let last = if last.is_empty() { Last::Never } else { Last::known(look.when(last, Zone::Utc)) };
    Ok(Some(Tool { last, itself: Some(periodic), ..Tool::new("Déjà Dup", Kind::Files) }))
}

fn pika(look: &Look, at: &Folders) -> Found {
    let folder = at.config.join("pika-backup");
    let plans = json(&text(&folder.join("backup.json"), MOST_DATA)?)?;
    if !filled(Some(&plans)) {
        return Ok(None);
    }
    let plans = plans.as_array().ok_or(Unread::Broken)?;
    let ids: HashSet<&str> = plans.iter().map(|plan| plan["id"].as_str()).collect::<Option<_>>().ok_or(Unread::Broken)?;
    let history = object(&text_if_any(&folder.join("history.json"), MOST_DATA))?;
    let past: Vec<&Json> = history.iter().filter(|(id, _)| ids.contains(id.as_str())).map(|(_, of_one)| of_one).collect();
    let done: Vec<Option<f64>> = past
        .iter()
        .map(|h| &h["last_completed"])
        .filter(|run| filled(Some(run)))
        .map(|run| run["end"].as_str().and_then(|end| look.when(end, Zone::Local)))
        .collect();
    let ended = |run: &Json| run["end"].as_str().and_then(|end| look.when(end, Zone::Local)).unwrap_or(0.0);
    let newest = past.iter().filter_map(|h| h["run"].get(0)).max_by(|a, b| ended(a).total_cmp(&ended(b)));
    let failed = newest.is_some_and(|run| match &run["outcome"] {
        Json::Object(outcome) => !outcome.contains_key("Completed"),
        Json::String(outcome) => outcome != "Completed",
        _ => false,
    });
    let never = past.len() == ids.len() && done.is_empty();
    let place = |plan: &Json| {
        let repo = &plan["repo"];
        let here = repo["type"] == "Local" && !filled(repo.get("removable"));
        let path = Path::new(repo["mount_path"].as_str().unwrap_or("/")).join(repo["path"].as_str().unwrap_or_default());
        here.then(|| path.to_string_lossy().into_owned())
    };
    Ok(Some(Tool {
        last: if never { Last::Never } else { Last::of(done) },
        failed,
        itself: Some(plans.iter().any(|plan| filled(plan["schedule"].get("enabled")))),
        near: look.all_near(plans.iter().map(place)),
        ..Tool::new("Pika Backup", Kind::Files)
    }))
}

fn vorta(look: &Look, at: &Folders) -> Found {
    let db = Copy::of(&at.data.join("Vorta/settings.db"))?;
    let plans = db.rows("select p.schedule_mode, r.url from backupprofilemodel p join repomodel r on r.id = p.repo_id limit 10000")?;
    if plans.is_empty() {
        return Ok(None);
    }
    let runs = db.rows("select returncode, end_time from eventlogmodel where subcommand = 'create' order by end_time desc limit 10000")?;
    // Borg's numbers for: saved, with or without a remark
    let fine = |run: &Vec<Option<String>>| {
        let code: i64 = run.first()?.as_ref()?.parse().ok()?;
        Some(code == 0 || code == 1 || (100..=127).contains(&code))
    };
    let good = runs.iter().find(|run| fine(run) == Some(true));
    let mut last = good.and_then(|run| look.when(run.get(1)?.as_ref()?, Zone::Local));
    if db.behind && !last.is_some_and(|last| last > look.now - LONG_AGO) {
        last = None;
    }
    let cell = |row: &Vec<Option<String>>, n: usize| row.get(n).cloned().flatten();
    Ok(Some(Tool {
        last: Last::known(last),
        failed: runs.first().and_then(fine) == Some(false) && !db.behind,
        itself: Some(plans.iter().any(|plan| cell(plan, 0).as_deref() != Some("off"))),
        near: look.all_near(plans.iter().map(|plan| cell(plan, 1))),
        ..Tool::new("Vorta", Kind::Files)
    }))
}

fn kup(look: &Look, at: &Folders) -> Found {
    let keys = ini(&text(&at.config.join("kuprc"), MOST)?);
    let plans: Vec<_> = keys.iter().filter(|(name, _)| PLAN.is_match(name)).map(|(_, plan)| plan).collect();
    let nothing = HashMap::new();
    let main = keys.get("Kup settings").unwrap_or(&nothing);
    if plans.is_empty() || ["", "0"].contains(&value(main, "Number of backups")) {
        return Ok(None);
    }
    if value(main, "Backups enabled") != "true" {
        return Ok(Some(Tool::new("Kup", Kind::Unused).note(tr!("It has a backup plan, but its backups are turned off."))));
    }
    let dates: Vec<&str> = plans.iter().map(|plan| value(plan, "Last complete backup")).filter(|date| !date.is_empty()).collect();
    // a time zone can come after the six numbers
    let when = |date: &&str| look.when(&date.split(',').take(6).collect::<Vec<_>>().join(","), Zone::Utc);
    let place = |plan: &&HashMap<String, String>| {
        (value(plan, "Destination type") == "0").then(|| local_path(value(plan, "Filesystem destination path"), &look.home)).flatten()
    };
    Ok(Some(Tool {
        last: if dates.is_empty() { Last::Never } else { Last::of(dates.iter().map(when)) },
        itself: Some(plans.iter().any(|plan| value(plan, "Schedule type") != "0")),
        near: look.all_near(plans.iter().map(place)),
        ..Tool::new("Kup", Kind::Files)
    }))
}

fn back_in_time(look: &Look, at: &Folders) -> Found {
    let keys = ini(&text(&at.config.join("backintime/config"), MOST)?).remove("").unwrap_or_default();
    let of = |plan: &str, key: &str| value(&keys, &format!("profile{plan}.{key}"));
    let here = |plan: &str| ["", "local"].contains(&of(plan, "snapshots.mode"));
    let mut plans: Vec<&str> = keys.get("profiles").map_or("1", String::as_str).split(':').collect();
    plans.retain(|plan| !of(plan, "snapshots.include.1.value").is_empty() && !(here(plan) && of(plan, "snapshots.path").is_empty()));
    if plans.is_empty() {
        return Ok(None);
    }
    let folder = at.data.join("backintime/anacron");
    let stamps = names(&folder).into_iter().filter(|name| plans.contains(&name.split('_').next().unwrap_or_default()));
    let dates: Vec<Option<f64>> = stamps.map(|name| look.when(text_if_any(&folder.join(name), MOST).trim(), Zone::Local)).collect();
    Ok(Some(Tool {
        last: Last::of(dates),
        itself: Some(plans.iter().any(|plan| !["", "0"].contains(&of(plan, "schedule.mode")))),
        near: look.all_near(plans.iter().map(|plan| here(plan).then(|| of(plan, "snapshots.path").to_string()))),
        ..Tool::new("Back In Time", Kind::Files)
    }))
}

fn duplicati(look: &Look, at: &Folders) -> Found {
    // older versions used the second one
    for folder in [&at.data, &at.config] {
        let db = Copy::of(&folder.join("Duplicati/Duplicati-server.sqlite"))?;
        if !db.rows("select ID from Backup limit 1")?.is_empty() {
            let dates = db.rows("select Value from Metadata where Name = 'LastBackupDate' limit 10000")?;
            let last = Last::of(dates.iter().map(|row| look.when(row.first()?.as_ref()?, Zone::Local)));
            let old = db.behind && last.time().is_some_and(|last| last < look.now - LONG_AGO);
            return Ok(Some(Tool { last: if old { Last::Unknown } else { last }, ..Tool::new("Duplicati", Kind::Files) }));
        }
    }
    // it runs as a service of the system
    if look.pc.path("/var/lib/Duplicati").is_dir() { Err(Unread::Locked) } else { Ok(None) }
}

fn lucky_backup(look: &Look, _: &Folders) -> Found {
    let folder = look.pc.home.join(".luckyBackup/profiles");
    let mut tasks: Vec<HashMap<String, String>> = vec![];
    for name in names(&folder).iter().filter(|name| name.ends_with(".profile")) {
        let content = text(&folder.join(name), MOST)?;
        let rows = |part: &str| part.lines().filter_map(|row| row.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect();
        tasks.extend(content.split("[Task] - ").skip(1).map(rows));
    }
    tasks.retain(|task| !value(task, "Source").is_empty() && !value(task, "Destination").is_empty());
    let run = |task: &HashMap<String, String>| value(task, "LastExecutionTime").to_string();
    let Some(newest) = tasks.iter().max_by_key(|task| run(task)) else { return Ok(None) };
    // an empty date says that there was none, and no date at all says nothing
    let never = tasks.iter().all(|task| task.get("LastExecutionTime").is_some_and(String::is_empty));
    Ok(Some(Tool {
        last: if never { Last::Never } else { Last::of(tasks.iter().map(|task| look.when(&run(task), Zone::Local))) },
        failed: !["", "0", "-1"].contains(&value(newest, "LastExecutionErrors")),
        near: look.all_near(tasks.iter().map(|task| task.get("Destination").cloned())),
        ..Tool::new("luckyBackup", Kind::Files)
    }))
}

fn backrest(look: &Look, at: &Folders) -> Found {
    let keys = object(&text(&at.config.join("backrest/config.json"), MOST_DATA)?)?;
    if !filled(keys.get("repos")) || !filled(keys.get("plans")) {
        return Ok(None);
    }
    let plans = keys.get("plans").and_then(Json::as_array).ok_or(Unread::Broken)?;
    let paths: Vec<&str> = plans.iter().filter_map(|plan| plan["paths"].as_array()).flatten().filter_map(Json::as_str).collect();
    let home = (!paths.is_empty()).then(|| paths.iter().any(|path| look.is_home(path)));
    Ok(Some(Tool { home, ..Tool::new("Backrest", Kind::Files) }))
}

fn kopia(_: &Look, at: &Folders) -> Found {
    let folder = at.config.join("kopia");
    for name in names(&folder).iter().filter(|name| name.ends_with(".config")) {
        let keys = object(&text(&folder.join(name), MOST)?)?;
        if filled(keys.get("storage")) || filled(keys.get("apiServer")) {
            let note = tr!("It is connected to a place for its copies. Which folders it saves can't be seen from here.");
            return Ok(Some(Tool::new("Kopia", Kind::Files).note(note)));
        }
    }
    Ok(None)
}

fn borgmatic(look: &Look, at: &Folders) -> Found {
    let mut files = vec![];
    for folder in [&look.pc.path("/etc"), &at.config] {
        files.push(folder.join("borgmatic/config.yaml"));
        let more = folder.join("borgmatic.d");
        files.extend(names(&more).iter().filter(|n| n.ends_with(".yaml") || n.ends_with(".yml")).map(|n| more.join(n)));
    }
    let (mut found, mut folders, mut unread) = (false, vec![], None);
    for file in files {
        let content = match text(&file, MOST) {
            Ok(content) => uncommented(&content, &['#']),
            Err(why) => {
                unread = Some(why);
                continue;
            }
        };
        if !REPOSITORIES.is_match(&content) {
            continue;
        }
        found = true;
        let rows = content.split_once("source_directories:").map_or("", |(_, after)| after).lines().map(str::trim).filter(|row| !row.is_empty());
        let listed: Vec<String> = rows.map_while(|row| row.strip_prefix('-')).map(|row| row.trim_matches(['"', '\'', ' ']).to_string()).collect();
        // without a list, it is somewhere else, such as in a file that this one includes
        folders.extend(if listed.is_empty() { vec![String::new()] } else { listed });
    }
    match unread {
        Some(why) if !found => return Err(why),
        _ if !found => return Ok(None),
        _ => {}
    }
    let home = |folder: &String| look.is_home(&folder.strip_prefix('~').map_or_else(|| folder.clone(), |rest| look.home.clone() + rest));
    let covers =
        if folders.iter().any(home) { Some(true) } else { folders.iter().all(|f| f.starts_with('/') || f.starts_with('~')).then_some(false) };
    Ok(Some(Tool { home: covers, ..Tool::new("borgmatic", Kind::Files) }))
}

fn resticprofile(look: &Look, at: &Folders) -> Found {
    let mut places = vec![at.config.join("resticprofile")];
    places.extend(["/usr/local/etc/restic", "/usr/local/etc/resticprofile", "/etc/restic", "/etc/resticprofile"].map(|p| look.pc.path(p)));
    for end in ["conf", "yaml", "toml", "json", "hcl", "yml"] {
        for place in &places {
            let content = uncommented(&text(&place.join(format!("profiles.{end}")), MOST)?, &['#', '/']);
            if REPOSITORY.is_match(&content) && BACKUP.is_match(&content) {
                return Ok(Some(Tool::new("resticprofile", Kind::Files)));
            }
        }
    }
    Ok(None)
}

fn autorestic(look: &Look, at: &Folders) -> Found {
    for folder in [&look.pc.home, &at.config.join("autorestic")] {
        for end in ["yml", "yaml"] {
            let content = uncommented(&text(&folder.join(format!(".autorestic.{end}")), MOST)?, &['#']);
            if LOCATIONS.is_match(&content) && BACKENDS.is_match(&content) {
                return Ok(Some(Tool::new("autorestic", Kind::Files)));
            }
        }
    }
    Ok(None)
}

fn rsnapshot(look: &Look, _: &Folders) -> Found {
    let content = uncommented(&text(&look.pc.path("/etc/rsnapshot.conf"), MOST)?, &['#']);
    let rows: Vec<Vec<&str>> = content.lines().map(|row| row.split('\t').filter(|word| !word.is_empty()).collect()).collect();
    let folders: Vec<&str> = rows.iter().filter_map(|row| if let ["backup", folder, _, ..] = row[..] { Some(folder) } else { None }).collect();
    // its package brings ready-made settings along, so those alone mean nothing
    if folders.is_empty() || look.job("rsnapshot").is_none() {
        return Ok(None);
    }
    let roots: Vec<&str> = rows.iter().filter_map(|row| if let ["snapshot_root", root] = row[..] { Some(root) } else { None }).collect();
    Ok(Some(Tool {
        home: Some(folders.iter().any(|folder| look.is_home(folder))),
        near: !roots.is_empty() && look.all_near(roots.iter().map(|root| Some(root.to_string()))),
        ..Tool::new("rsnapshot", Kind::Files)
    }))
}

fn urbackup(look: &Look, _: &Folders) -> Found {
    let (code, out) = look.ask(&["urbackupclientctl", "status"]);
    if code != 0 {
        return Err(Unread::Other(tr!("It is there, but it didn't say whether it is in use.")));
    }
    let state = object(&out)?;
    let (Some(servers), Some(last)) = (state.get("servers"), state.get("last_backup_time")) else { return Err(Unread::Broken) };
    if !filled(Some(servers)) && !filled(Some(last)) {
        return Ok(None);
    }
    let last = Last::known(last.as_f64().and_then(|at| look.sane(at)));
    Ok(Some(Tool { last, itself: Some(true), ..Tool::new("UrBackup", Kind::Files) }))
}

fn veeam(look: &Look, _: &Folders) -> Found {
    let (code, out) = look.ask(&["veeamconfig", "job", "list"]);
    if code != 0 {
        return Err(Unread::Locked);
    }
    Ok(JOB_OF_VEEAM.is_match(&out).then(|| Tool::new("Veeam Agent", Kind::Files)))
}

fn crashplan(look: &Look, _: &Folders) -> Found {
    let note = || tr!("It is installed. Whether it is signed in and saves your files can't be seen from here.");
    Ok(look.pc.path("/usr/local/crashplan").is_dir().then(|| Tool::new("CrashPlan", Kind::Unsure).note(note())))
}

// ---------- snapshots -------------------------------------------------------

fn timeshift(look: &Look, _: &Folders) -> Found {
    // it makes this file only when a schedule is on
    let mut planned = names(&look.pc.path("/etc/cron.d")).iter().any(|name| name.starts_with("timeshift-"));
    let hooked = look.any_named(&["/usr/share/libalpm/hooks", "/etc/pacman.d/hooks", "/etc/apt/apt.conf.d"], &["timeshift"]);
    let mut tool = Tool::new("Timeshift", Kind::Snapshots);
    let content = text(&look.pc.path("/etc/timeshift/timeshift.json"), MOST);
    match content.and_then(|new| if new.is_empty() { text(&look.pc.path("/etc/timeshift.json"), MOST) } else { Ok(new) }) {
        Ok(content) => {
            let keys = object(&content)?;
            if !filled(keys.get("backup_device_uuid")) || keys.get("do_first_run").is_some_and(|v| v == "true") {
                return Ok(None);
            }
            planned = keys.iter().any(|(key, value)| key.starts_with("schedule_") && value == "true");
            // since version 26.09 its own window can pause the schedule: until this second, or until this start of the PC is over
            let paused = keys.get("pause_snapshots").and_then(Json::as_str).filter(|_| planned).unwrap_or_default();
            if let Ok(until) = paused.parse::<i64>() {
                if until as f64 > look.now {
                    tool.notes.push(tr!("Its schedule is paused until {time}.", time = date(until as f64, "%Y-%m-%d %H:%M")));
                }
            } else if !paused.is_empty() && look.pc.read("/proc/sys/kernel/random/boot_id").is_some_and(|now| now.trim() == paused) {
                tool.notes.push(tr!("Its schedule is paused until the PC is turned off or restarted."));
            }
        }
        Err(why) if !planned => return Err(why),
        Err(why) => tool.notes.push(why.words()),
    }
    if planned && !look.have_cron() {
        planned = false;
        tool.notes.push(tr!("Its schedule needs the program cron, which wasn't found."));
    }
    if !(planned || hooked) {
        tool.notes.push(tr!("It seems to take none by itself."));
    }
    let taken = names(&look.pc.path("/timeshift/snapshots"));
    Ok(Some(Tool { last: Last::of(taken.iter().map(|name| look.when(name, Zone::Local))), root: planned || hooked, ..tool }))
}

fn snapper(look: &Look, _: &Folders) -> Found {
    let configs = look.pc.path("/etc/snapper/configs");
    // Fedora and openSUSE, Arch, Debian
    let named = ["sysconfig", "conf.d", "default"].iter().find_map(|folder| {
        let content = text_if_any(&look.pc.path(format!("/etc/{folder}/snapper")), MOST);
        SNAPPER_CONFIGS.captures(&content).map(|m| m[1].split_whitespace().map(String::from).collect::<Vec<_>>())
    });
    let (mut covered, mut locked, mut timeline) = (BTreeSet::new(), vec![], false);
    for name in named.unwrap_or_else(|| names(&configs)) {
        let name = name.rsplit('/').next().unwrap_or_default().to_string();
        match text(&configs.join(&name), MOST) {
            Ok(content) => {
                let Some(m) = SUBVOLUME.captures(&content) else { continue };
                timeline |= &m[1] == "/" && TIMELINE.is_match(&content);
                covered.insert(m[1].to_string());
            }
            Err(Unread::Locked) => locked.push(name),
            Err(_) => {}
        }
    }
    if !locked.is_empty() {
        // its service tells everyone which folders it covers
        let (code, out) = look.ask(&["snapper", "--csvout", "list-configs", "--columns", "config,subvolume"]);
        let rows: Vec<&str> = out.lines().filter(|_| code == 0).filter_map(|row| Some(row.split_once(',')?.1)).collect();
        covered.extend(rows.iter().map(|folder| folder.trim_matches('"').to_string()));
        // the name that every distro and guide uses for "/"
        if rows.is_empty() && locked.iter().any(|name| name == "root") {
            covered.insert("/".into());
        }
        timeline = true; // not known, so its timer decides
    }
    if covered.is_empty() && locked.is_empty() {
        return Ok(None);
    }
    let timers = ["timers.target.wants", "multi-user.target.wants"].map(|wants| format!("/etc/systemd/system/{wants}/snapper-timeline.timer"));
    let timed = timers.iter().any(|link| look.pc.path(link).symlink_metadata().is_ok()) || look.pc.path("/etc/cron.hourly/snapper").exists();
    // what takes one before each update: openSUSE, Arch, Debian, Fedora
    let hooks = [
        "/usr/lib/zypp/plugins/commit",
        "/usr/share/libalpm/hooks",
        "/etc/pacman.d/hooks",
        "/etc/apt/apt.conf.d",
        "/etc/dnf/plugins",
        "/etc/dnf/libdnf5-plugins/actions.d",
    ];
    let hooked = look.any_named(&hooks, &["snapper", "snap-pac"]);
    let mut tool = Tool::new("snapper", Kind::Snapshots);
    tool.root = covered.contains("/") && (hooked || timed && timeline);
    if !locked.is_empty() {
        tool.notes.push(Unread::Locked.words());
    }
    if !hooked && !timed {
        tool.notes.push(tr!("It seems to take none by itself."));
    }
    Ok(Some(tool))
}

fn btrbk(look: &Look, _: &Folders) -> Found {
    /// The number of its volume, its name, and whether it has a target of its own.
    struct Subvolume {
        volume: Option<usize>,
        name: String,
        target: bool,
    }
    let content = text(&look.pc.path("/etc/btrbk.conf"), MOST)?;
    let content = if content.is_empty() { text(&look.pc.path("/etc/btrbk/btrbk.conf"), MOST)? } else { content };
    let (mut everywhere, mut volumes, mut subvolumes): (bool, Vec<(String, bool)>, Vec<Subvolume>) = (false, vec![], vec![]);
    let mut in_subvolume = false;
    for line in COMMENT.replace_all(&content, "$1").lines() {
        let Some((key, value)) = line.trim().split_once(char::is_whitespace) else { continue };
        let value = value.trim().trim_matches(['"', '\'']);
        match key.to_lowercase().as_str() {
            "volume" => {
                volumes.push((value.into(), false));
                in_subvolume = false;
            }
            "subvolume" => {
                subvolumes.push(Subvolume { volume: volumes.len().checked_sub(1), name: value.into(), target: false });
                in_subvolume = true;
            }
            // for this subvolume, for this volume, or for all
            "target" => match (subvolumes.last_mut().filter(|_| in_subvolume), volumes.last_mut()) {
                (Some(subvolume), _) => subvolume.target = true,
                (None, Some(volume)) => volume.1 = true,
                (None, None) => everywhere = true,
            },
            _ => {}
        }
    }
    let (system, home) = (look.place(Path::new("/")), look.place(Path::new(&look.home)));
    let (mut any, mut root, mut saved) = (0, false, false);
    for subvolume in &subvolumes {
        let volume = subvolume.volume.and_then(|n| volumes.get(n));
        let base = volume.map_or("", |(path, _)| path);
        let full = if subvolume.name.starts_with('/') { subvolume.name.clone() } else { format!("{base}/{}", subvolume.name) };
        // the others are on another PC
        if base.contains("://")
            || full.contains("://")
            || !base.is_empty() && !base.starts_with('/')
            || base.is_empty() && !subvolume.name.starts_with('/')
        {
            continue;
        }
        any += 1;
        if any > 200 {
            break;
        }
        let mut spots = vec![look.place(Path::new(&full))];
        // Is nothing mounted there right now? Then the name decides, if this system sits in a subvolume with a name too.
        if let Some(system) = system.as_ref().filter(|s| !base.is_empty() && s.inside != Path::new("/") && !subvolume.name.contains('*')) {
            let below = Spot { disk: system.disk.clone(), inside: normal(&system.inside.join(base.trim_start_matches('/'))) };
            if look.place(Path::new(base)) == Some(below) {
                spots.push(Some(Spot { disk: system.disk.clone(), inside: normal(&Path::new("/").join(&subvolume.name)) }));
            }
        }
        let target = everywhere || subvolume.target || volume.is_some_and(|(_, target)| *target);
        for spot in spots.iter().flatten() {
            let covers = |other: &Option<Spot>| {
                other.as_ref().filter(|o| o.disk == spot.disk).is_some_and(|o| fits(&o.inside.to_string_lossy(), &spot.inside.to_string_lossy()))
            };
            root |= covers(&system);
            saved |= target && (covers(&home) || home.as_ref().is_some_and(|home| home.disk == spot.disk && home.inside.starts_with(&spot.inside)));
        }
    }
    if any == 0 {
        return Ok(None);
    }
    Ok(Some(Tool { root: root && look.job("btrbk").is_some(), ..Tool::new("btrbk", if saved { Kind::Files } else { Kind::Snapshots }) }))
}

fn sanoid(look: &Look, _: &Folders) -> Found {
    let mut sets = ini(&text(&look.pc.path("/etc/sanoid/sanoid.conf"), MOST)?);
    sets.retain(|name, _| !name.is_empty() && !name.starts_with("template_"));
    if sets.is_empty() {
        return Ok(None);
    }
    let source = look.place(Path::new("/")).map(|spot| spot.disk.to_string_lossy().into_owned()).unwrap_or_default();
    let covers = |(name, keys): (&String, &HashMap<String, String>)| {
        let below = source.strip_prefix(name.as_str());
        below == Some("") || below.is_some_and(|rest| rest.starts_with('/')) && ["yes", "zfs", "true", "1"].contains(&value(keys, "recursive"))
    };
    let root = sets.iter().any(covers);
    Ok(Some(Tool { root: root && look.job("sanoid").is_some(), ..Tool::new("sanoid", Kind::Snapshots) }))
}

// ---------- all together ----------------------------------------------------

struct Known {
    name: &'static str,
    programs: &'static [&'static str],
    find: fn(&Look, &Folders) -> Found,
    flatpak: Option<&'static str>,
    /// What it is good for. None if it can be both.
    kind: Option<Kind>,
    /// Often just one file, in a folder that nobody can guess.
    anywhere: bool,
}

const fn known(name: &'static str, programs: &'static [&'static str], find: fn(&Look, &Folders) -> Found) -> Known {
    Known { name, programs, find, flatpak: None, kind: Some(Kind::Files), anywhere: false }
}

const TOOLS: [Known; 20] = [
    Known { flatpak: Some("org.gnome.DejaDup"), ..known("Déjà Dup", &["deja-dup"], deja_dup) },
    Known { flatpak: Some("org.gnome.World.PikaBackup"), ..known("Pika Backup", &["pika-backup"], pika) },
    Known { flatpak: Some("com.borgbase.Vorta"), ..known("Vorta", &["vorta"], vorta) },
    known("Kup", &["kup-daemon"], kup),
    known("Back In Time", &["backintime"], back_in_time),
    known("Duplicati", &["duplicati", "duplicati-server"], duplicati),
    known("luckyBackup", &["luckybackup"], lucky_backup),
    Known { anywhere: true, ..known("Backrest", &["backrest"], backrest) },
    Known { anywhere: true, ..known("Kopia", &["kopia", "kopia-ui"], kopia) },
    known("borgmatic", &["borgmatic"], borgmatic),
    known("resticprofile", &["resticprofile"], resticprofile),
    known("autorestic", &["autorestic"], autorestic),
    known("rsnapshot", &["rsnapshot"], rsnapshot),
    known("UrBackup", &["urbackupclientctl"], urbackup),
    known("Veeam Agent", &["veeamconfig"], veeam),
    known("CrashPlan", &[], crashplan),
    Known { kind: None, ..known("btrbk", &["btrbk"], btrbk) },
    Known { kind: Some(Kind::Snapshots), ..known("Timeshift", &["timeshift"], timeshift) },
    Known { kind: Some(Kind::Snapshots), ..known("snapper", &["snapper"], snapper) },
    Known { kind: Some(Kind::Snapshots), ..known("sanoid", &["sanoid"], sanoid) },
];
/// Only a command knows their settings, and it needs the program.
const WITH_A_COMMAND: [&str; 3] = ["Déjà Dup", "UrBackup", "Veeam Agent"];
/// These do nothing until something starts them.
const STARTED_BY_OTHERS: [&str; 5] = ["borgmatic", "resticprofile", "autorestic", "btrbk", "sanoid"];

impl Look<'_> {
    fn one(&self, known: &Known, folders: &Folders, there: bool) -> Option<Tool> {
        let snapshots = known.kind == Some(Kind::Snapshots);
        let job = if snapshots && known.name != "sanoid" { None } else { self.job(known.name) };
        let mut tool = match (known.find)(self, folders) {
            Ok(tool) => tool,
            Err(why) => {
                let set_up = why == Unread::Locked && job.is_some() && known.kind == Some(Kind::Files);
                let kind = match known.kind {
                    _ if set_up => Kind::Files,
                    Some(Kind::Snapshots) => Kind::Unused,
                    _ => Kind::Unsure,
                };
                Some(Tool::new(known.name, kind).note(why.words()))
            }
        };
        // a job that works needs settings, and these can be where only the job looks
        if tool.is_none() && job.is_some_and(|job| job.custom || ["resticprofile", "autorestic", "Kopia"].contains(&known.name)) {
            tool = Some(Tool::new(known.name, known.kind.unwrap_or(Kind::Unsure)));
        }
        let Some(mut tool) = tool else {
            let note = || tr!("{name} is installed, but not set up.", name = known.name);
            return there.then(|| Tool { only_the_note: true, ..Tool::new(known.name, Kind::Unused).note(note()) });
        };
        if !there && job.is_none() && !known.programs.is_empty() {
            let kind = if known.anywhere { Kind::Unsure } else { Kind::Unused };
            return Some(Tool::new(known.name, kind).note(tr!("Its settings are there, but the program wasn't found.")));
        }
        if let (Kind::Files | Kind::Snapshots, Some(job)) = (tool.kind, job) {
            tool.itself = Some(true);
            tool.home = tool.home.or(job.home);
            if job.last.is_some_and(|last| last > tool.last.time().unwrap_or(0.0)) {
                (tool.last, tool.failed, tool.begun) = (Last::known(job.last), job.failed, job.begun);
            }
        } else if STARTED_BY_OTHERS.contains(&known.name) {
            tool.itself = Some(false);
        }
        Some(tool)
    }

    fn every_tool(&self, only_snapshots: bool) -> Vec<Tool> {
        let mut found = vec![];
        for known in TOOLS.iter().filter(|known| !only_snapshots || known.kind != Some(Kind::Files)) {
            let there = self.program_there(known.programs);
            let mut both = vec![];
            if there || !WITH_A_COMMAND.contains(&known.name) {
                both.extend(self.one(known, &Folders { config: self.pc.config_home(), data: self.pc.data_home(), flatpak: false }, there));
            }
            if let Some(id) = known.flatpak {
                let apps = [self.pc.path("/var/lib/flatpak/app"), self.pc.data_home().join("flatpak/app")];
                if apps.iter().any(|folder| folder.join(id).is_dir()) {
                    let home = self.pc.home.join(".var/app").join(id);
                    both.extend(self.one(known, &Folders { config: home.join("config"), data: home.join("data"), flatpak: true }, true));
                }
            }
            found.extend(both.into_iter().min_by_key(|tool| tool.kind));
        }
        found
    }

    /// Tools that have no settings of their own, only a timer or cron that starts them.
    fn loose_jobs(&self) -> Vec<Tool> {
        let mut found = vec![];
        for (name, job) in self.jobs() {
            if !["BorgBackup", "restic", "Duplicity", "rsync", "rclone"].contains(name) {
                continue;
            }
            // these two also copy a lot that is no backup
            let sure = job.home == Some(true) || !["rsync", "rclone"].contains(name);
            let how = if job.how == How::Timer { tr!("a timer") } else { "cron".into() };
            let mut tool = Tool::new(name, if sure { Kind::Files } else { Kind::Unsure }).note(tr!("It is started by {how}.", how));
            if job.home.is_none() {
                tool = tool.note(tr!("What it copies can't be told from here."));
            }
            let (last, itself) = (Last::known(job.last), Some(true));
            found.push(Tool { last, itself, failed: job.failed, begun: job.begun, near: job.near, home: job.home, ..tool });
        }
        found
    }

    /// Those of this app's own pages, plain and encrypted ones.
    fn own(&self) -> Option<Tool> {
        struct Own {
            name: String,
            from: Vec<PathBuf>,
            to: Place,
            last: Option<copies::Last>,
            good: Option<f64>,
            /// Its own trial has found it damaged.
            broken: bool,
        }
        let plain = copies::load(self.pc).map(|all| {
            let own = |b: copies::Backup| Own { name: b.name, from: vec![b.from], to: b.to, last: b.last, good: b.good, broken: false };
            all.into_iter().map(own).collect::<Vec<_>>()
        });
        let shut = sealed::load(self.pc).map(|all| {
            let own = |b: sealed::Sealed| Own { broken: b.is_broken(), name: b.name, from: b.from, to: b.to, last: b.last, good: b.good };
            all.into_iter().map(own).collect::<Vec<_>>()
        });
        let all: Vec<Own> = match (plain, shut) {
            (Ok(plain), Ok(shut)) => [plain, shut].into_iter().flatten().collect(),
            (Err(why), _) | (_, Err(why)) => return Some(Tool::new(crate::names::NAME, Kind::Unsure).note(capital(&why) + ".")),
        };
        // one that goes well every day says nothing about the others
        let worst = all.iter().min_by(|a, b| a.good.unwrap_or(0.0).total_cmp(&b.good.unwrap_or(0.0)))?;
        let place = |b: &Own| if let Place::Folder(to) = &b.to { to.to_str().map(String::from) } else { None };
        let home = Path::new(&self.home);
        let mut tool = Tool::new(crate::names::NAME, Kind::Files);
        if all.len() > 1 {
            tool = tool.note(tr!("Of your {n} backups, this is about the one that needs it most: {name}.", n = all.len(), name = worst.name));
        }
        let ended = |how: fn(&copies::Last) -> bool| all.iter().any(|b| b.last.as_ref().is_some_and(how));
        if ended(|last| last.partly) {
            tool = tool.note(tr!("Some files couldn't be saved in its last run. Run the backup on the page Backups to see which."));
        }
        if let Some(b) = all.iter().find(|b| b.broken) {
            tool = tool.note(tr!("The last trial of {name} found that it is damaged. Make a new one at another place.", name = b.name));
        }
        let holds = |from: &PathBuf| home.starts_with(self.pc.shown(from)) || self.pc.shown(from).starts_with(home);
        Some(Tool {
            last: worst.good.map_or(Last::Never, Last::At),
            failed: ended(|last| !last.worked && !last.partly),
            broken: all.iter().any(|b| b.broken),
            near: self.all_near(all.iter().map(place)),
            home: Some(all.iter().any(|b| b.from.iter().any(holds))),
            ..tool
        })
    }

    fn ago(&self, at: f64) -> String {
        let day = |at| {
            let [year, month, day, ..] = parts_of(at);
            day_number(year, month, day)
        };
        match day(self.now) - day(at) {
            ..=0 => tr!("today"),
            1 => tr!("yesterday"),
            days => tr!("{days} days ago", days),
        }
    }

    /// For a tool that copies personal files.
    fn verdict(&self, tool: &Tool) -> (Mark, String) {
        let name = tool.name;
        let words = match tool.last {
            _ if tool.broken => tr!("A backup of {name} is damaged", name),
            _ if tool.failed => tr!("The last run of {name} ended with an error", name),
            Last::Never => tr!("{name} is set up, but has never finished a backup", name),
            Last::At(at) if self.now - at > LONG_AGO => tr!("{name} is set up, but last ran {look}", name, look = self.ago(at)),
            _ if tool.home == Some(false) => tr!("{name} is set up, but doesn't seem to include your home folder", name),
            _ if tool.near => tr!("{name} is set up, but seems to keep its copies on the same disk", name),
            last => {
                let more = match last.time() {
                    Some(at) if tool.begun => tr!(", last started {when}", when = self.ago(at)),
                    Some(at) => tr!(", last run {when}", when = self.ago(at)),
                    None => String::new(),
                };
                return (Mark::Ok, tr!("{name} is set up", name) + &more);
            }
        };
        (Mark::Info, words)
    }

    fn describe(&self, tool: &Tool) -> Vec<String> {
        if tool.only_the_note {
            return tool.notes.clone();
        }
        let mut lines = vec![];
        if let Kind::Files | Kind::Snapshots = tool.kind {
            let files = tool.kind == Kind::Files;
            lines.push(if files { tr!("It is set up to copy files.") } else { tr!("It takes snapshots.") });
            if tool.failed {
                lines.push(tr!("Its last run ended with an error. Open it to see why."));
            }
            match tool.last {
                Last::At(at) => {
                    let what = if tool.failed && ["Pika Backup", "Vorta"].contains(&tool.name) {
                        tr!("Last run that went well")
                    } else if !files && tool.name == "Timeshift" {
                        tr!("Last snapshot")
                    } else if tool.begun {
                        tr!("Last started")
                    } else {
                        tr!("Last run")
                    };
                    lines.push(format!("{what}: {}", self.ago(at)));
                }
                Last::Never => lines.push(tr!("It has never finished a backup.")),
                Last::Unknown if files => lines.push(tr!("When it last ran can't be seen from here.")),
                Last::Unknown => {}
            }
            if tool.itself == Some(false) {
                lines.push(tr!("It seems to run only when you start it."));
            }
            if tool.near {
                lines.push(tr!("The copies seem to be on the same disk as your files. If that disk breaks, both are gone."));
            }
            if tool.home == Some(false) {
                lines.push(tr!("It doesn't seem to include your home folder."));
            }
        }
        let more = lines.iter().chain(&tool.notes).map(|line| format!("  {line}"));
        std::iter::once(tool.name.to_string()).chain(more).collect()
    }
}

fn advice(system: &System) -> Vec<String> {
    let desktop = system.desktop.to_uppercase();
    let whole = system.pm == Pm::None; // single packages can't be added there, Flatpak apps can
    let back_in_time = || tr!("Back In Time, which keeps many versions of each file");
    let vorta = || tr!("Vorta, for other disks and for servers");
    let deja_dup = || tr!("Déjà Dup, in many menus just called Backups");
    let tools = if system.is_kde() {
        if whole { vec![vorta()] } else { vec![tr!("Kup, which sits in KDE's own settings"), vorta(), back_in_time()] }
    } else if ["GNOME", "UNITY", "CINNAMON", "BUDGIE", "PANTHEON"].iter().any(|name| desktop.contains(name)) {
        vec![deja_dup(), tr!("Pika Backup, simple and quick")]
    } else if whole {
        vec![deja_dup(), vorta()]
    } else {
        vec![back_in_time(), deja_dup(), vorta()]
    };
    let mut lines = vec![
        tr!("The page Backups of this app copies folders to another drive, another computer or a cloud storage, also encrypted."),
        tr!("Good free tools for this desktop:"),
    ];
    lines.extend(tools.iter().map(|tool| format!("  {tool}")));
    lines.push(tr!("Look for them in your software store. Save to another disk or another PC, not to the disk that your files are on."));
    lines
}

pub fn check(pc: &Pc, system: &System) -> Report {
    let look = Look::new(pc);
    let mut tools = look.every_tool(false);
    tools.extend(look.loose_jobs());
    tools.extend(look.own());
    let of = |kind| tools.iter().filter(move |tool| tool.kind == kind);
    let judged = of(Kind::Files).map(|tool| (look.verdict(tool), tool.last.time().unwrap_or(0.0)));
    // a good one first, and then the newest
    let best = judged.min_by(|((a, _), at), ((b, _), bt)| (*a != Mark::Ok).cmp(&(*b != Mark::Ok)).then(bt.total_cmp(at)));
    let snapshots: Vec<&str> = of(Kind::Snapshots).map(|tool| tool.name).collect();
    let files = best.is_some();
    let (status, words) = if let Some((verdict, _)) = best {
        verdict
    } else if let Some(tool) = of(Kind::Unsure).next() {
        (Mark::Info, tr!("{name} is here, but whether it saves your files can't be told", name = tool.name))
    } else if !snapshots.is_empty() {
        (Mark::Warn, tr!("Only snapshots ({names}), which are no backup of your own files", names = snapshots.join(", ")))
    } else {
        (Mark::Warn, tr!("No backup is set up"))
    };
    let mut lines = vec![tr!("This looks at whether a backup is set up, not at what is in it. Now and then, try to get a file back from yours.")];
    for tool in &tools {
        lines.push(String::new());
        lines.extend(look.describe(tool));
    }
    if !snapshots.is_empty() && !files {
        lines.push(String::new());
        lines.push(tr!(
            "Snapshots help after a bad update. They are no backup: they are usually on the same disk, so a broken disk takes them along, and they \
             usually leave out the home folder with your own files."
        ));
    }
    if status == Mark::Warn {
        lines.push(String::new());
        lines.extend(advice(system));
    }
    if status != Mark::Ok {
        lines.push(String::new());
        lines.push(tr!(
            "What this app can't see: copies that you make by hand or with a cloud service, backups that another PC or another system on this PC \
             makes, and jobs that only the admin account can read. If you have one of these, you can ignore this."
        ));
    }
    Report::new(tr!("Backups"), status, words).details(lines.join("\n")).go("BACKUPS")
}

/// The tool that already takes snapshots of the system here.
pub fn snapshot_tool(pc: &Pc) -> Option<String> {
    Look::new(pc).every_tool(true).iter().find(|tool| tool.root).map(|tool| tool.name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlite::make;
    use crate::text::date;
    use std::cell::RefCell;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::time::{Instant, SystemTime};
    use tempfile::TempDir;

    const SECRETS: [&str; 6] = ["hunter2", "secret-host", "alex", "sftp:", "ssh://", "bucket"];
    const KUP: &str = "[Kup settings]\nBackups enabled=true\nNumber of backups=1\n\n[Plan/1]\nDescription=alex on secret-host\nDestination type=1\n";
    const TIMER: &str = "[Timer]\nOnCalendar=daily\nPersistent=true\n";

    thread_local! {
        /// Files that a normal account can't read, also when the tests run as root.
        static LOCKED: RefCell<Vec<PathBuf>> = const { RefCell::new(vec![]) };
    }

    pub(super) fn locked(path: &Path) -> bool {
        LOCKED.with_borrow(|all| all.iter().any(|p| p == path))
    }

    fn lock(paths: &[&Path]) {
        LOCKED.set(paths.iter().map(PathBuf::from).collect());
    }

    fn now() -> f64 {
        crate::text::now()
    }

    /// So many days ago, in this form and in the time zone of this PC.
    fn local(days: f64, form: &str) -> String {
        date(now() - days * DAY, form)
    }

    /// The same in UTC.
    fn utc(days: f64, form: &str) -> String {
        let at = now() - days * DAY;
        let [year, month, day, hour, minute, second, _] = parts_of(at);
        let ahead = day_number(year, month, day) as f64 * DAY + f64::from(hour * 3600 + minute * 60 + second) - at.floor();
        date(at - ahead, form)
    }

    const ISO: &str = "%Y-%m-%dT%H:%M:%SZ";
    const FOR_KUP: &str = "%Y,%m,%d,%H,%M";

    struct Made {
        folder: TempDir,
        programs: Vec<&'static str>,
        answers: Vec<(&'static str, String)>,
    }

    impl Made {
        fn new(programs: &[&'static str]) -> Made {
            lock(&[]);
            let made = Made { folder: tempfile::tempdir().unwrap(), programs: programs.to_vec(), answers: vec![] };
            made.mounts(&["/ / ext4 /dev/sda2"]);
            made
        }

        fn pc(&self) -> Pc {
            let (programs, answers) = (self.programs.clone(), self.answers.clone());
            Pc::pretend(self.folder.path()).answers(move |cmd| match cmd {
                ["have", _] => None,
                [program] => programs.contains(program).then(|| (0, String::new())),
                _ => {
                    let found = answers.iter().find(|(start, _)| cmd.join(" ").starts_with(start));
                    Some(found.map_or((1, String::new()), |(_, out)| (0, out.clone())))
                }
            })
        }

        fn answer(&mut self, start: &'static str, out: impl Into<String>) {
            self.answers.retain(|(old, _)| *old != start);
            self.answers.push((start, out.into()));
        }

        fn path(&self, path: &str) -> PathBuf {
            self.folder.path().join(path.trim_start_matches('/'))
        }

        fn put(&self, path: &str, content: impl AsRef<[u8]>) -> PathBuf {
            let path = self.path(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
            path
        }

        fn mine(&self, path: &str, content: impl AsRef<[u8]>) -> PathBuf {
            self.put(&format!("/home/alex/{path}"), content)
        }

        fn folder(&self, path: &str) {
            fs::create_dir_all(self.path(path)).unwrap();
        }

        fn remove(&self, path: &str) {
            fs::remove_file(self.path(path)).unwrap();
        }

        /// Each row: the folder inside the file system, where it is mounted, the kind and the device.
        fn mounts(&self, rows: &[&str]) {
            let row = |row: &&str| {
                let words: Vec<&str> = row.split(' ').collect();
                format!("30 1 0:30 {} {} rw shared:1 - {} {} rw\n", words[0], words[1], words[2], words[3])
            };
            self.put("/proc/self/mountinfo", rows.iter().map(row).collect::<String>());
        }

        fn check_for(&self, desktop: &str, pm: Pm) -> Report {
            let system = System { name: "Linux".into(), pm, desktop: desktop.into(), ..System::default() };
            let report = check(&self.pc(), &system);
            assert_eq!(report.title, "Backups");
            let text = report.record();
            for word in SECRETS.iter().copied().chain([self.folder.path().to_str().unwrap(), "—"]) {
                assert!(!text.contains(word), "{word} in {text}");
            }
            report
        }

        fn expect_for(&self, desktop: &str, pm: Pm, status: Mark, words: &[&str]) -> String {
            let report = self.check_for(desktop, pm);
            let text = report.record();
            assert_eq!(report.status, status, "{text}");
            for word in words {
                assert!(text.contains(word), "no {word} in {text}");
            }
            text
        }

        fn expect(&self, status: Mark, words: &[&str]) -> String {
            self.expect_for("GNOME", Pm::Dnf, status, words)
        }

        fn tool(&self) -> Option<String> {
            snapshot_tool(&self.pc())
        }

        // ---------- timers

        /// A timer of this account or of the system, turned on long ago.
        fn timer(&self, user: bool, name: &str, command: &str) {
            let base = if user { "/home/alex/.config/systemd/user" } else { "/etc/systemd/system" };
            self.put(&format!("{base}/{name}.timer"), TIMER);
            self.put(&format!("{base}/{name}.service"), format!("[Service]\nType=oneshot\nExecStart={command}\n"));
            let link = self.put(&format!("{base}/timers.target.wants/{name}.timer"), "");
            set_age(&link, 90.0);
        }

        fn my_timer(&self, command: &str) {
            self.timer(true, "copy", command);
        }

        fn stamp(&self, user: bool, name: &str, days: f64) {
            let base = if user { "/home/alex/.local/share" } else { "/var/lib" };
            set_age(&self.put(&format!("{base}/systemd/timers/stamp-{name}.timer"), ""), days);
        }
    }

    fn set_age(path: &Path, days: f64) {
        fs::File::options().write(true).open(path).unwrap().set_modified(SystemTime::now() - Duration::from_secs_f64(days * DAY)).unwrap();
    }

    fn lacks(text: &str, word: &str) {
        assert!(!text.contains(word), "{word} in {text}");
    }

    // ---------- nothing there

    #[test]
    fn an_empty_pc_gets_a_warning_and_fitting_tools() {
        let made = Made::new(&[]);
        lacks(&made.expect(Mark::Warn, &["No backup is set up", "Déjà Dup", "Pika Backup", "can't see", "cloud", "by hand"]), "Kup");
        lacks(&made.expect_for("KDE", Pm::Dnf, Mark::Warn, &["Kup", "Vorta"]), "Déjà Dup");
        made.expect_for("XFCE", Pm::Dnf, Mark::Warn, &["Back In Time"]);
        // only what comes as a Flatpak
        lacks(&made.expect_for("KDE", Pm::None, Mark::Warn, &["Vorta"]), "Kup");
        assert_eq!(made.tool(), None);
    }

    #[test]
    fn installed_is_not_set_up() {
        let programs = ["deja-dup", "borgmatic", "btrbk", "rsnapshot", "timeshift", "snapper", "restic", "borg", "systemctl", "cron", "gsettings"];
        let mut made = Made::new(&programs);
        made.answer("gsettings", "org.gnome.DejaDup last-backup ''\norg.gnome.DejaDup last-run ''\norg.gnome.DejaDup periodic false");
        // Debian turns the timers of these on as soon as they are installed
        let commands = [("borgmatic", "systemd-inhibit --who=\"borgmatic\" /usr/bin/borgmatic --verbosity -2"), ("btrbk", "/usr/bin/btrbk run")];
        for (name, command) in commands {
            made.put(&format!("/lib/systemd/system/{name}.timer"), TIMER);
            made.put(&format!("/lib/systemd/system/{name}.service"), format!("[Service]\nExecStart={command}\n"));
            made.folder("/etc/systemd/system/timers.target.wants");
            let link = made.path(&format!("/etc/systemd/system/timers.target.wants/{name}.timer"));
            symlink(format!("/lib/systemd/system/{name}.timer"), link).unwrap();
        }
        made.put("/etc/rsnapshot.conf", "snapshot_root\t/.snapshots/\nbackup\t/home/\tlocalhost/\n");
        made.put("/etc/cron.d/rsnapshot", "# 0 */4 * * * root /usr/bin/rsnapshot alpha\n");
        made.put("/etc/default/snapper", "SNAPPER_CONFIGS=\"\"\n");
        made.put("/etc/timeshift/timeshift.json", r#"{"backup_device_uuid": "", "do_first_run": "true", "schedule_daily": "false"}"#);
        made.expect(Mark::Warn, &["No backup is set up", "Déjà Dup is installed, but not set up", "Timeshift"]);
        assert_eq!(made.tool(), None);
    }

    #[test]
    fn settings_of_a_removed_program_are_no_backup() {
        let made = Made::new(&[]);
        made.mine(".config/kuprc", format!("{KUP}Last complete backup=2026,1,1,10,0,0\n"));
        made.expect(Mark::Warn, &["No backup is set up", "Kup", "wasn't found"]);
    }

    // ---------- the tools with a window

    fn deja_dup_says(last: &str, periodic: bool) -> Made {
        let mut made = Made::new(&["deja-dup"]);
        let rows = format!("org.gnome.DejaDup last-backup '{last}'\norg.gnome.DejaDup periodic {periodic}\norg.gnome.DejaDup last-run ''\n");
        made.answer("gsettings", rows + "org.gnome.DejaDup.Google folder 'secret-host'");
        made
    }

    #[test]
    fn deja_dup() {
        deja_dup_says(&utc(3.0, ISO), true).expect(Mark::Ok, &["Déjà Dup", "3 days ago"]);
        deja_dup_says(&utc(45.0, ISO), true).expect(Mark::Info, &["45 days ago"]);
        deja_dup_says("", true).expect(Mark::Info, &["never"]);
        deja_dup_says(&utc(2.0, "%Y-%m-%dT%H:%M:%S.123456+00:00"), false).expect(Mark::Ok, &["only when you start it"]);
    }

    #[test]
    fn a_date_that_makes_no_sense_is_not_never() {
        for bad in [utc(-400.0, ISO).as_str(), "1970-01-01T00:00:00Z", "yesterday", "9999999-1-1", "2026-02-30", "2026-13-01", "2026-01-01T25:00:00Z"]
        {
            lacks(&deja_dup_says(bad, true).expect(Mark::Ok, &["can't be seen"]), "never");
        }
    }

    #[test]
    fn deja_dup_that_does_not_answer() {
        lacks(&Made::new(&["deja-dup"]).expect(Mark::Info, &["Déjà Dup"]), "never");
    }

    #[test]
    fn deja_dup_as_a_flatpak() {
        let made = Made::new(&[]);
        made.folder("/var/lib/flatpak/app/org.gnome.DejaDup");
        made.expect(Mark::Warn, &["not set up"]);
        let keys = ".var/app/org.gnome.DejaDup/config/glib-2.0/settings/keyfile";
        let last = utc(1.0, ISO);
        made.mine(
            keys,
            format!("[org/gnome/deja-dup]\nperiodic=true\nlast-run='x'\nlast-backup='{last}'\n\n[org/gnome/deja-dup/local]\nfolder='secret-host'\n"),
        );
        made.expect(Mark::Ok, &["Déjà Dup", "yesterday"]);
        made.mine(keys, "[org/gnome/deja-dup]\nperiodic=true\n");
        made.expect(Mark::Info, &["never"]);
    }

    fn put_pika(made: &Made, base: &str, enabled: bool, history: Option<&str>) {
        made.mine(
            &format!("{base}/pika-backup/backup.json"),
            format!(
                r#"[{{"config_version": 2, "id": "a1", "repo": {{"type": "Remote", "uri": "ssh://alex@secret-host/x"}},
                "schedule": {{"enabled": {enabled}, "frequency": "Hourly"}}}}]"#
            ),
        );
        if let Some(history) = history {
            let gone = format!(r#""gone": {{"run": [], "last_completed": {{"end": "{}"}}}}"#, utc(0.0, ISO));
            made.mine(&format!("{base}/pika-backup/history.json"), format!(r#"{{"a1": {history}, {gone}}}"#));
        }
    }

    #[test]
    fn pika() {
        let made = Made::new(&["pika-backup"]);
        let done = format!(r#"{{"end": "{}", "outcome": {{"Completed": {{"stats": {{}}}}}}}}"#, utc(4.0, "%Y-%m-%dT%H:%M:%S.123456789+00:00"));
        put_pika(&made, ".config", true, Some(&format!(r#"{{"run": [{done}], "running": null, "last_completed": {done}}}"#)));
        made.expect(Mark::Ok, &["Pika Backup", "4 days ago"]);
        let failed = format!(r#"{{"end": "{}", "outcome": {{"Failed": "x"}}}}"#, utc(0.0, ISO));
        put_pika(&made, ".config", true, Some(&format!(r#"{{"run": [{failed}, {done}], "last_completed": {done}}}"#)));
        made.expect(Mark::Info, &["error"]);
        put_pika(&made, ".config", true, Some(r#"{"run": [], "last_completed": null}"#));
        made.expect(Mark::Info, &["never"]);
        made.remove("/home/alex/.config/pika-backup/history.json");
        lacks(&made.expect(Mark::Ok, &["can't be seen"]), "never");
        made.mine(".config/pika-backup/backup.json", "[]");
        made.expect(Mark::Warn, &[]);
    }

    #[test]
    fn pika_as_a_flatpak_of_this_account() {
        let made = Made::new(&[]);
        made.folder("/home/alex/.local/share/flatpak/app/org.gnome.World.PikaBackup");
        let done = format!(r#"{{"end": "{}", "outcome": {{"Completed": {{}}}}}}"#, utc(0.0, ISO));
        let history = format!(r#"{{"run": [{done}], "last_completed": {done}}}"#);
        put_pika(&made, ".var/app/org.gnome.World.PikaBackup/config", false, Some(&history));
        made.expect(Mark::Ok, &["today", "only when you start it"]);
    }

    fn put_vorta(made: &Made, rows: &str, repo: &str, mode: &str) -> PathBuf {
        let path = made.path("/home/alex/.local/share/Vorta/settings.db");
        let id = if repo.is_empty() { "null" } else { "1" };
        make(
            &path,
            &format!(
                "create table repomodel(id integer primary key, url text); insert into repomodel values (1, '{repo}');
                create table repopassword(url text, password text); insert into repopassword values ('x', 'hunter2');
                create table backupprofilemodel(id integer primary key, name text, repo_id integer, schedule_mode text);
                insert into backupprofilemodel values (1, 'alex', {id}, '{mode}');
                create table eventlogmodel(end_time text, subcommand text, returncode integer);{rows}"
            ),
        );
        path
    }

    const SERVER: &str = "ssh://alex@secret-host/./x";

    #[test]
    fn vorta() {
        let made = Made::new(&["vorta"]);
        let row = |days: f64, code: i32, what: &str| {
            format!("insert into eventlogmodel values ('{}.123456', '{what}', {code});", local(days, "%Y-%m-%d %H:%M:%S"))
        };
        put_vorta(&made, &(row(5.0, 0, "create") + &row(0.0, 0, "list")), SERVER, "fixed");
        made.expect(Mark::Ok, &["Vorta", "5 days ago"]);
        put_vorta(&made, &(row(40.0, 0, "create") + &row(1.0, 2, "create")), SERVER, "fixed");
        made.expect(Mark::Info, &["Vorta", "error", "Last run that went well: 40 days ago"]);
        put_vorta(&made, "", SERVER, "fixed");
        lacks(&made.expect(Mark::Ok, &["can't be seen"]), "never");
        put_vorta(&made, &row(1.0, 0, "create"), SERVER, "off");
        made.expect(Mark::Ok, &["only when you start it"]);
        put_vorta(&made, &row(1.0, 0, "create"), "/home/alex/backup", "fixed");
        made.expect(Mark::Info, &["same disk"]);
        put_vorta(&made, "", "", "fixed");
        made.expect(Mark::Warn, &["not set up"]);
    }

    #[test]
    fn a_database_is_only_read() {
        let made = Made::new(&["vorta"]);
        let path = put_vorta(&made, "pragma journal_mode=wal;", SERVER, "fixed");
        let state = || (fs::read(&path).unwrap(), names(path.parent().unwrap()));
        let before = state();
        made.expect(Mark::Ok, &["Vorta"]);
        assert_eq!(state(), before);
        // what still waits next to it can be a newer run, so an old one isn't called the last
        let old = format!("insert into eventlogmodel values ('{}', 'create', 0);", local(40.0, "%Y-%m-%d %H:%M:%S"));
        put_vorta(&made, &old, SERVER, "fixed");
        made.expect(Mark::Info, &["40 days ago"]);
        made.mine(".local/share/Vorta/settings.db-wal", "x");
        made.expect(Mark::Ok, &["can't be seen"]);
    }

    #[test]
    fn kup() {
        let made = Made::new(&["kup-daemon"]);
        for zone in ["", ",UTC"] {
            made.mine(".config/kuprc", format!("{KUP}Last complete backup={},5.25{zone}\n", utc(2.0, FOR_KUP)));
            made.expect(Mark::Ok, &["Kup", "2 days ago"]);
        }
        made.mine(".config/kuprc", KUP);
        made.expect(Mark::Info, &["never"]);
        made.mine(".config/kuprc", KUP.replace("enabled=true", "enabled=false"));
        made.expect(Mark::Warn, &["Kup"]);
        for (address, status) in [
            ("[$e]=file://$HOME/.bup", Mark::Info),
            ("=file:///home/alex/my%20copies", Mark::Info),
            ("=/home/alex/.bup", Mark::Info),
            ("=file:///media/x", Mark::Ok),
            // the same path, but on another PC
            ("=smb://secret-host/home/alex/x", Mark::Ok),
        ] {
            let more = format!("Filesystem destination path{address}\nLast complete backup={},5\n", utc(2.0, FOR_KUP));
            made.mine(".config/kuprc", KUP.replace("type=1", "type=0") + &more);
            made.expect(status, if status == Mark::Info { &["same disk"] } else { &["Kup"] });
        }
    }

    #[test]
    fn back_in_time() {
        let made = Made::new(&["backintime"]);
        made.mine(".config/backintime/config", "config.version=6\n");
        made.expect(Mark::Warn, &["not set up"]);
        let plan = "profile1.snapshots.path=/media/alex/x\nprofile1.snapshots.include.size=1\nprofile1.snapshots.include.1.value=/home/alex\n";
        made.mine(".config/backintime/config", format!("{plan}profile1.schedule.mode=20\n"));
        lacks(&made.expect(Mark::Ok, &["Back In Time", "can't be seen"]), "never");
        made.mine(".local/share/backintime/anacron/1_Main_profile", local(6.0, "%Y%m%d %H%M"));
        made.expect(Mark::Ok, &["6 days ago"]);
        made.mine(".local/share/backintime/anacron/1_Main_profile", local(60.0, "%Y%m%d"));
        made.expect(Mark::Info, &["60 days ago"]);
    }

    #[test]
    fn duplicati() {
        let made = Made::new(&["duplicati"]);
        let tables =
            "create table Backup(ID integer primary key, Name text, TargetURL text); create table Metadata(BackupID integer, Name text, Value text);";
        for base in [".config/Duplicati", ".local/share/Duplicati"] {
            let path = made.path(&format!("/home/alex/{base}/Duplicati-server.sqlite"));
            make(&path, tables);
            made.expect(Mark::Warn, &["not set up"]);
            make(&path, &format!("{tables}insert into Backup values (1, 'alex', 's3://bucket?password=hunter2');"));
            lacks(&made.expect(Mark::Ok, &["Duplicati", "can't be seen"]), "never");
            let date = utc(8.0, "%Y%m%dT%H%M%SZ");
            let row = format!("insert into Metadata values (1, 'LastBackupDate', '{date}');");
            make(&path, &format!("{tables}insert into Backup values (1, 'x', 'y');{row}"));
            made.expect(Mark::Ok, &["Duplicati", "8 days ago"]);
            fs::remove_file(&path).unwrap();
        }
        made.folder("/var/lib/Duplicati");
        made.expect(Mark::Info, &["Duplicati", "without a password"]);
    }

    #[test]
    fn lucky_backup() {
        let made = Made::new(&["luckybackup"]);
        let yesterday = local(1.0, "%Y%m%d%H%M%S");
        for (when, errors, status, word) in
            [(yesterday.as_str(), 0, Mark::Ok, "yesterday"), ("", -1, Mark::Info, "never"), (yesterday.as_str(), 3, Mark::Info, "error")]
        {
            let task = format!("Source=/home/alex/\nDestination=/media/x/\nLastExecutionTime={when}\nLastExecutionErrors={errors}\n");
            made.mine(".luckyBackup/profiles/default.profile", format!("appName=luckyBackup\n[Task] - 0\nName=x\n{task}[Task_end] - 0\n"));
            made.expect(status, &["luckyBackup", word]);
        }
        made.mine(".luckyBackup/profiles/default.profile", "appName=luckyBackup\n");
        made.expect(Mark::Warn, &[]);
    }

    #[test]
    fn backrest_and_kopia_can_be_anywhere() {
        let mut made = Made::new(&[]);
        let plans =
            |path: &str| format!(r#"{{"repos": [{{"uri": "sftp:secret-host", "password": "hunter2"}}], "plans": [{{"paths": ["{path}"]}}]}}"#);
        made.mine(".config/backrest/config.json", plans("/home/alex"));
        made.expect(Mark::Info, &["Backrest", "wasn't found"]);
        made.programs = vec!["backrest"];
        made.expect(Mark::Ok, &["Backrest"]);
        made.mine(".config/backrest/config.json", plans("/srv"));
        made.expect(Mark::Info, &["home folder"]);
        made.mine(".config/backrest/config.json", r#"{"repos": [], "plans": []}"#);
        made.expect(Mark::Warn, &[]);
        made.programs = vec!["kopia-ui"];
        let storage = r#"{"hostname": "secret-host", "username": "alex", "storage": {"type": "s3", "config": {"bucket": "bucket"}}}"#;
        made.mine(".config/kopia/repository.config", storage);
        made.expect(Mark::Ok, &["Kopia", "can't be seen"]);
    }

    #[test]
    fn one_good_tool_is_enough() {
        let made = Made::new(&["kup-daemon", "vorta"]);
        made.mine(".config/kuprc", KUP);
        let row = format!("insert into eventlogmodel values ('{}', 'create', 0);", local(1.0, "%Y-%m-%d %H:%M:%S"));
        put_vorta(&made, &row, SERVER, "fixed");
        made.expect(Mark::Ok, &["Vorta", "Kup", "never"]);
    }

    #[test]
    fn urbackup() {
        let mut made = Made::new(&["urbackupclientctl"]);
        made.expect(Mark::Info, &["UrBackup"]);
        let state = |last: f64, servers: &str| format!(r#"{{"last_backup_time": {last:.0}, "servers": [{servers}]}}"#);
        let server = r#"{"name": "secret-host"}"#;
        made.answer("urbackupclientctl status", state(now() - 2.0 * DAY, server));
        made.expect(Mark::Ok, &["UrBackup", "2 days ago"]);
        made.answer("urbackupclientctl status", state(0.0, server));
        lacks(&made.expect(Mark::Ok, &["UrBackup"]), "never");
        made.answer("urbackupclientctl status", state(0.0, ""));
        made.expect(Mark::Warn, &["not set up"]);
    }

    #[test]
    fn veeam_and_crashplan() {
        let mut made = Made::new(&["veeamconfig"]);
        made.expect(Mark::Info, &["Veeam"]);
        let table = "Name  ID  Type  Repository";
        made.answer("veeamconfig job list", format!("{table}\nalex  {{2495911e-58db-4452-b4d1-f53dcfbc600e}}  All System  secret-host"));
        made.expect(Mark::Ok, &["Veeam", "can't be seen"]);
        made.answer("veeamconfig job list", table);
        made.expect(Mark::Warn, &["not set up"]);
        made.programs.clear();
        made.folder("/usr/local/crashplan/log");
        made.expect(Mark::Info, &["CrashPlan"]);
    }

    // ---------- snapshots

    fn put_snapper(made: &mut Made, folder: &str, name: &str, timeline: &str) -> PathBuf {
        made.programs.push("snapper");
        made.put("/etc/systemd/system/timers.target.wants/snapper-timeline.timer", "");
        made.put("/etc/sysconfig/snapper", format!("## Path\nSNAPPER_CONFIGS=\"{name}\"\n"));
        let settings = format!("# x\nSUBVOLUME=\"{folder}\"\nALLOW_USERS=\"alex\"\nTIMELINE_CREATE=\"{timeline}\"\n");
        made.put(&format!("/etc/snapper/configs/{name}"), settings)
    }

    #[test]
    fn snapper() {
        for place in ["sysconfig", "conf.d", "default"] {
            let mut made = Made::new(&[]);
            put_snapper(&mut made, "/", "root", "yes");
            made.folder(&format!("/etc/{place}"));
            fs::rename(made.path("/etc/sysconfig/snapper"), made.path(&format!("/etc/{place}/snapper"))).unwrap();
            made.expect(Mark::Warn, &["Only snapshots", "snapper", "broken disk", "home folder", "Déjà Dup"]);
            assert_eq!(made.tool().as_deref(), Some("snapper"));
        }
    }

    #[test]
    fn snapper_that_takes_none() {
        let mut made = Made::new(&[]);
        put_snapper(&mut made, "/", "root", "no");
        assert_eq!(made.tool(), None);
        let hook = "/usr/lib/zypp/plugins/commit/snapper-zypp-plugin";
        made.put(hook, "");
        assert_eq!(made.tool().as_deref(), Some("snapper"));
        made.remove(hook);
        put_snapper(&mut made, "/", "root", "yes");
        made.remove("/etc/systemd/system/timers.target.wants/snapper-timeline.timer");
        assert_eq!(made.tool(), None);
        made.expect(Mark::Warn, &["snapper", "none by itself"]);
    }

    #[test]
    fn snapper_for_something_else_or_without_the_program() {
        let mut made = Made::new(&[]);
        put_snapper(&mut made, "/home", "home", "yes");
        made.expect(Mark::Warn, &["snapper"]);
        assert_eq!(made.tool(), None);
        put_snapper(&mut made, "/", "root", "yes");
        made.programs.clear();
        assert_eq!(made.tool(), None);
    }

    #[test]
    fn snapper_with_settings_only_for_the_admin() {
        let mut made = Made::new(&[]);
        let path = put_snapper(&mut made, "/", "system", "yes");
        lock(&[&path]);
        made.expect(Mark::Warn, &["snapper", "without a password"]);
        assert_eq!(made.tool(), None);
        made.answer("snapper", "system,/");
        assert_eq!(made.tool().as_deref(), Some("snapper"));
        made.answers.clear();
        let path = put_snapper(&mut made, "/", "root", "yes");
        lock(&[&path]);
        assert_eq!(made.tool().as_deref(), Some("snapper")); // by this name every distro means the system
    }

    fn put_timeshift(made: &mut Made, daily: bool) -> PathBuf {
        made.programs.extend(["timeshift", "crond"]);
        let settings = format!(r#"{{"backup_device_uuid": "1234", "do_first_run": "false", "schedule_daily": "{daily}"}}"#);
        made.put("/etc/timeshift/timeshift.json", settings)
    }

    #[test]
    fn timeshift() {
        let mut made = Made::new(&[]);
        put_timeshift(&mut made, true);
        made.expect(Mark::Warn, &["Only snapshots", "Timeshift", "home folder"]);
        assert_eq!(made.tool().as_deref(), Some("Timeshift"));
        made.folder(&format!("/timeshift/snapshots/{}", local(3.0, "%Y-%m-%d_%H-%M-%S")));
        made.expect(Mark::Warn, &["Last snapshot: 3 days ago"]);
        made.programs = vec!["timeshift"];
        made.expect(Mark::Warn, &["cron"]);
        assert_eq!(made.tool(), None);
    }

    #[test]
    fn timeshift_while_it_is_paused() {
        let mut made = Made::new(&[]);
        put_timeshift(&mut made, true);
        let settings = |paused: &str| format!(r#"{{"backup_device_uuid": "1234", "schedule_daily": "true", "pause_snapshots": "{paused}"}}"#);
        let notes = |paused: &str| {
            made.put("/etc/timeshift/timeshift.json", settings(paused));
            assert_eq!(made.tool().as_deref(), Some("Timeshift"), "it goes on by itself later");
            made.check_for("GNOME", Pm::Dnf).record()
        };
        let soon = now() as i64 + 3600;
        assert!(notes(&soon.to_string()).contains("Its schedule is paused until 2"));
        assert!(!notes(&(soon - 7200).to_string()).contains("paused"));
        made.put("/proc/sys/kernel/random/boot_id", "0a-1b\n");
        let notes = |paused: &str| {
            made.put("/etc/timeshift/timeshift.json", settings(paused));
            made.check_for("GNOME", Pm::Dnf).record()
        };
        assert!(notes("0a-1b").contains("paused until the PC is turned off"));
        assert!(!notes("9f-1b").contains("paused"));
    }

    #[test]
    fn timeshift_without_a_schedule_takes_none_by_itself() {
        let mut made = Made::new(&[]);
        put_timeshift(&mut made, false);
        made.expect(Mark::Warn, &["by itself"]);
        assert_eq!(made.tool(), None);
        made.put("/etc/apt/apt.conf.d/80-timeshift-autosnap-apt", "");
        assert_eq!(made.tool().as_deref(), Some("Timeshift"));
    }

    #[test]
    fn timeshift_with_settings_only_for_the_admin() {
        let mut made = Made::new(&[]);
        let path = put_timeshift(&mut made, true);
        lock(&[&path]);
        made.expect(Mark::Warn, &["Timeshift", "without a password"]);
        assert_eq!(made.tool(), None);
        made.put("/etc/cron.d/timeshift-hourly", "0 * * * * root timeshift --check --scripted\n");
        made.expect(Mark::Warn, &["Timeshift", "without a password"]);
        assert_eq!(made.tool().as_deref(), Some("Timeshift"));
    }

    fn made_btrbk(mounts: &[&str]) -> Made {
        let made = Made::new(&["btrbk"]);
        made.mounts(mounts);
        made.put("/etc/systemd/system/timers.target.wants/btrbk.timer", "");
        made.put("/usr/lib/systemd/system/btrbk.timer", TIMER);
        made.put("/usr/lib/systemd/system/btrbk.service", "[Service]\nExecStart=/usr/bin/btrbk run\n");
        made
    }

    #[test]
    fn btrbk() {
        let made = made_btrbk(&["/@ / btrfs /dev/sda2", "/@home /home btrfs /dev/sda2", "/ /mnt/pool btrfs /dev/sda2"]);
        let takes_root = Some("btrbk".to_string());
        for (settings, status, tool) in [
            ("snapshot_dir _snap\nvolume /mnt/pool\n  subvolume @\n  subvolume @home # target /x\n", Mark::Warn, &takes_root),
            ("volume /mnt/pool\n  subvolume @\n  subvolume @home\n    target send-receive ssh://secret-host/x\n", Mark::Ok, &takes_root),
            ("volume /mnt/pool\n  subvolume @home\n  subvolume @\n    target /media/x\n", Mark::Warn, &takes_root),
            ("volume /mnt/pool\n  target /media/x\n  subvolume @home\n", Mark::Ok, &None),
            ("target /media/x\n# more\nvolume /mnt/pool\n  subvolume @h*\n", Mark::Ok, &None),
            ("subvolume /\n", Mark::Warn, &takes_root),
            // it copies another PC
            ("volume ssh://secret-host/pool\n  subvolume @home\n    target /media/x\n", Mark::Warn, &None),
        ] {
            made.put("/etc/btrbk/btrbk.conf", settings);
            made.expect(status, &["btrbk"]);
            assert_eq!(made.tool(), *tool, "{settings}");
        }
        made.put("/etc/btrbk/btrbk.conf", "volume /mnt/pool\n  subvolume @\n");
        made.expect(Mark::Warn, &["Only snapshots", "btrbk"]);
    }

    #[test]
    fn btrbk_with_a_disk_that_is_only_mounted_for_it() {
        let made = made_btrbk(&["/@ / btrfs /dev/sda2"]);
        made.put("/etc/btrbk/btrbk.conf", "volume /mnt/pool\n  subvolume @\n");
        assert_eq!(made.tool().as_deref(), Some("btrbk"));
        made.remove("/etc/systemd/system/timers.target.wants/btrbk.timer");
        assert_eq!(made.tool(), None);
        let made = made_btrbk(&["/ / ext4 /dev/sda2"]);
        made.put("/etc/btrbk/btrbk.conf", "volume /mnt/pool\n  subvolume *\n    target /media/x\n"); // an unknown disk, so nothing is claimed
        made.expect(Mark::Warn, &[]);
        assert_eq!(made.tool(), None);
        // and nothing at all is known without the table of the kernel
        made.mounts(&[]);
        made.put("/etc/btrbk/btrbk.conf", "subvolume /\n  target /media/x\n");
        made.expect(Mark::Warn, &[]);
        assert_eq!(made.tool(), None);
    }

    #[test]
    fn sanoid() {
        let made = Made::new(&["sanoid", "cron"]);
        made.mounts(&["/ / zfs rpool/ROOT/linux", "/ /home zfs rpool/home"]);
        let job = "[ -f /etc/sanoid/sanoid.conf ] && if [ ! -d /run/x ]; then TZ=UTC /usr/sbin/sanoid --cron --quiet; fi";
        made.put("/etc/cron.d/sanoid", format!("*/15 * * * * root {job}\n"));
        made.expect(Mark::Warn, &["not set up"]);
        made.put("/etc/sanoid/sanoid.conf", "[rpool/home]\n\tuse_template = a\n[template_a]\n\tdaily = 3\n");
        made.expect(Mark::Warn, &["Only snapshots", "sanoid"]);
        assert_eq!(made.tool(), None);
        made.put("/etc/sanoid/sanoid.conf", "[rpool]\n\tuse_template = a\n\trecursive = yes\n[template_a]\n\tdaily = 3\n");
        assert_eq!(made.tool().as_deref(), Some("sanoid"));
        // with its settings somewhere else, it still only takes snapshots
        made.remove("/etc/sanoid/sanoid.conf");
        made.put("/etc/cron.d/sanoid", "*/15 * * * * root sanoid --cron --configdir=/opt/x\n");
        made.expect(Mark::Warn, &["Only snapshots", "sanoid"]);
    }

    #[test]
    fn a_real_backup_next_to_snapshots() {
        let mut made = Made::new(&["kup-daemon"]);
        put_snapper(&mut made, "/", "root", "yes");
        made.mine(".config/kuprc", format!("{KUP}Last complete backup={}\n", utc(0.01, "%Y,%m,%d,%H,%M,%S")));
        made.expect(Mark::Ok, &["Kup", "snapper"]);
    }

    // ---------- timers and cron

    #[test]
    fn restic_with_a_timer() {
        for user in [true, false] {
            let made = Made::new(&[]);
            made.timer(user, "copy", "/usr/bin/restic -r sftp:alex@secret-host:/x --password-command 'echo hunter2' backup %h");
            made.stamp(user, "copy", 1.0);
            made.expect(Mark::Ok, &["restic", "last started yesterday", "started by a timer"]);
        }
        let made = Made::new(&[]);
        made.my_timer("/usr/bin/restic -r /media/x backup /etc /var/lib");
        made.timer(false, "copy", "/usr/bin/restic -r /media/x backup /etc");
        made.expect(Mark::Info, &["restic", "home folder"]);
        made.timer(false, "copy", "/usr/bin/restic -r /media/x backup --files-from /etc/list");
        made.expect(Mark::Ok, &["can't be told"]);
        made.timer(false, "copy", "/usr/bin/restic -r sftp:secret-host forget --prune");
        made.my_timer("/usr/bin/restic check");
        made.expect(Mark::Warn, &[]);
    }

    #[test]
    fn a_timer_that_is_not_on() {
        let made = Made::new(&[]);
        made.my_timer("/usr/bin/borg create ::x /home");
        made.expect(Mark::Ok, &["BorgBackup"]);
        made.remove("/home/alex/.config/systemd/user/timers.target.wants/copy.timer");
        made.expect(Mark::Warn, &[]);
    }

    #[test]
    fn the_mark_that_systemd_makes_when_a_timer_is_turned_on_is_no_run() {
        let made = Made::new(&[]);
        made.my_timer("/usr/bin/borg create ::x /home");
        made.stamp(true, "copy", 90.0);
        lacks(&made.expect(Mark::Ok, &["BorgBackup", "can't be seen"]), "never");
    }

    #[test]
    fn what_systemd_knows() {
        let mut made = Made::new(&[]);
        made.my_timer("/usr/bin/borg create ::x /home");
        made.stamp(true, "copy", 3.0);
        let state = |result: &str, at: &str| format!("Id=copy.service\nResult={result}\nExecMainExitTimestamp={at}\n");
        let ended = format!("Mon {} CET", local(2.0, "%Y-%m-%d %H:%M:%S"));
        made.answer("systemctl --user show", state("success", &ended));
        made.expect(Mark::Ok, &["last run 2 days ago"]);
        made.answer("systemctl --user show", state("exit-code", &ended));
        made.expect(Mark::Info, &["BorgBackup", "error"]);
        made.answer("systemctl --user show", state("success", ""));
        made.expect(Mark::Ok, &["last started 3 days ago"]);
    }

    #[test]
    fn units_with_a_name_after_the_at_and_with_additions() {
        let made = Made::new(&[]);
        let base = ".config/systemd/user";
        made.mine(&format!("{base}/copy.timer"), format!("{TIMER}Unit=save@all.service\n"));
        made.mine(&format!("{base}/timers.target.wants/copy.timer"), "");
        made.mine(&format!("{base}/save@.service"), "[Service]\nExecStart=/bin/true\n");
        made.expect(Mark::Warn, &[]);
        made.mine(&format!("{base}/save@all.service.d/more.conf"), "[Service]\nExecStart=\nExecStart=/usr/bin/borg create \\\n  ::x %h\n");
        made.expect(Mark::Ok, &["BorgBackup"]);
    }

    #[test]
    fn own_scripts() {
        let made = Made::new(&[]);
        let script = "#!/bin/bash\n# rsync old\nSRC=\"$HOME/Documents\"\nDEST=alex@secret-host:/x\nif ! rsync -a --delete \"$SRC\" \\\n   \
         \"$DEST\"; then echo bad; fi\n";
        made.mine("bin/save.sh", script);
        for command in ["%h/bin/save.sh", "/bin/bash /home/alex/bin/save.sh", "/home/alex/bin/save.sh --now"] {
            made.my_timer(command);
            made.expect(Mark::Ok, &["rsync"]);
        }
        made.mine("bin/save.sh", "#!/bin/sh\necho rsync -a /home /x\n");
        made.expect(Mark::Warn, &[]);
    }

    #[test]
    fn a_script_that_names_its_values_again_and_again() {
        let line = "$a".repeat(149);
        let script = format!("a={line}\n") + &format!("{line}\n").repeat(400);
        assert!(filled_in(&script, "/home/alex").len() < 1_500_000);
        assert_eq!(
            filled_in("A=~/x\nB=\"${A}/y\"\n$B %h/z a~b x/~ ~", "/home/alex"),
            "A=/home/alex/x\nB=\"/home/alex/x/y\"\n/home/alex/x/y /home/alex/z a~b x/~ /home/alex"
        );
    }

    #[test]
    fn what_is_no_backup_of_mine() {
        let made = Made::new(&[]);
        made.my_timer("/usr/bin/restic -r sftp:x backup / --exclude /home");
        made.expect(Mark::Info, &["restic", "home folder"]);
        made.timer(false, "copy", "/usr/bin/restic -r sftp:x backup /home/another");
        made.my_timer("/bin/true");
        made.expect(Mark::Info, &["restic", "home folder"]);
        made.timer(false, "copy", "/bin/true");
        for command in [
            "/usr/bin/restic -r x forget --keep-last 3 --tag backup",
            "/usr/bin/restic -r x backup --dry-run /home",
            "/usr/bin/rsync -an /home /media/x",
            "/usr/bin/borg create -n /media/x::a /home",
        ] {
            made.my_timer(command);
            lacks(&made.expect(Mark::Warn, &["No backup is set up"]), "restic");
        }
    }

    #[test]
    fn the_words_for_the_home_folder() {
        let made = Made::new(&[]);
        let pc = made.pc();
        let look = Look::new(&pc);
        // with the name that the home folders have where the system is one image, too
        for word in ["/", "/*", "/home", "/home/", "/home/*", "/var/home", "/home/alex", "/home/alex/", "/home/alex/Documents", "/var/home/alex"] {
            assert!(look.is_home(word), "{word}");
        }
        for word in ["", "*", "x", "/srv", "/home/another", "/home/alexander", "/var", "/var/lib"] {
            assert!(!look.is_home(word), "{word}");
        }
        assert_eq!(look.covers_home("restic", &["backup", "", "/etc"]), None);
        assert_eq!(look.covers_home("restic", &["backup", "/home/*"]), Some(true));
        assert_eq!(look.covers_home("restic", &["backup", "/etc"]), Some(false));
    }

    #[test]
    fn copies_on_the_same_disk() {
        let made = Made::new(&[]);
        for command in ["/usr/bin/borg create %h/borg::a %h", "/usr/bin/rsync -a %h/ %h/copy", "/usr/bin/restic -r /var/copies backup %h"] {
            made.my_timer(command);
            made.expect(Mark::Info, &["same disk"]);
        }
        made.my_timer("/usr/bin/rsync -a %h/ /var/../mnt/x");
        made.expect(Mark::Ok, &["rsync"]);
    }

    #[test]
    fn rsync_of_something_unknown() {
        let made = Made::new(&[]);
        for (command, status, word) in [
            ("/usr/bin/rsync -a /srv/www /media/x", Mark::Info, "can't be told"),
            ("/usr/bin/rsync -r /home /media/x", Mark::Ok, "rsync"),
            ("/usr/bin/rsync -a secret-host:/srv /home/alex/mirror", Mark::Info, "rsync"), // that brings files here
            ("/usr/bin/reflector --protocol rsync --save /etc/pacman.d/mirrorlist", Mark::Warn, ""),
        ] {
            made.my_timer(command);
            made.expect(status, &[word]);
        }
    }

    #[test]
    fn scripts_of_packages_that_use_rsync() {
        let made = Made::new(&[]);
        made.put("/usr/libexec/update-lists", "#!/bin/sh\nrsync -a rsync://x/y /var/lib/y\n");
        made.timer(false, "copy", "/usr/libexec/update-lists");
        made.expect(Mark::Warn, &[]);
    }

    #[test]
    fn cron() {
        let mut made = Made::new(&["cron", "crontab"]);
        let line = "30 2 * * * cd /tmp && RESTIC_PASSWORD=hunter2 nice -n 10 restic backup $HOME 2>&1 | logger\n";
        made.answer("crontab -l", format!("MAILTO=alex\n# 0 1 * * * borg create x\n{line}"));
        made.expect(Mark::Ok, &["restic", "started by cron", "can't be seen"]);
        made.answers.clear();
        made.expect(Mark::Warn, &[]);
        made.put("/etc/cron.d/x", "0 3 * * * alex /usr/bin/duplicity /home/alex sftp://secret-host/x\n");
        made.expect(Mark::Ok, &["Duplicity"]);
        made.put("/etc/cron.d/x", "0 3 * * * root duplicity cleanup sftp://secret-host/x\n");
        made.put("/etc/crontab", "@daily root rclone sync /home bucket:x\n");
        made.expect(Mark::Ok, &["rclone"]);
        made.put("/etc/crontab", "");
        let script = made.put("/etc/cron.daily/save", "#!/bin/sh\nset -e\nflock -n /run/lock/x borg create /media/x::now /home\n");
        made.expect(Mark::Warn, &[]);
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        made.expect(Mark::Ok, &["BorgBackup"]);
        made.programs.clear(); // nothing starts them without cron
        made.expect(Mark::Warn, &[]);
    }

    /// Debian's cron and its run-parts skip them without a word. The other ones don't.
    #[test]
    fn names_with_a_dot() {
        let made = Made::new(&["cron", "crontab"]);
        for (id, like, for_all, daily) in [
            ("ubuntu", "debian", false, false),
            ("linuxmint", "\"ubuntu debian\"", false, false),
            ("debian", "", false, false),
            ("arch", "", true, false),
            ("fedora", "", true, true),
            ("opensuse-tumbleweed", "\"opensuse suse\"", true, true),
        ] {
            made.put("/etc/os-release", format!("ID={id}\nID_LIKE={like}\n"));
            for (path, runs) in [
                ("/etc/cron.d/save.cron", for_all),
                ("/etc/cron.d/save.rpmsave", false),
                ("/etc/cron.daily/save.sh", daily),
                ("/etc/cron.daily/save.rpmnew", false),
                ("/etc/cron.daily/save~", false),
                ("/etc/cron.daily/save-home_1", true),
            ] {
                let line = if path.contains("cron.d/") { "0 3 * * * root restic backup /home\n" } else { "#!/bin/sh\nrestic backup /home\n" };
                let file = made.put(path, line);
                fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
                assert_eq!(!Look::new(&made.pc()).cron().is_empty(), runs, "{id} {path}");
                fs::remove_file(file).unwrap();
            }
        }
    }

    #[test]
    fn wrappers_of_restic() {
        let mut made = Made::new(&["resticprofile"]);
        let profile = "  repository: \"sftp:alex@secret-host\"\n  password-file: hunter2\n  backup:\n    source:\n      - /home\n";
        made.mine(".config/resticprofile/profiles.yaml", format!("version: \"1\"\ndefault:\n{profile}"));
        made.expect(Mark::Ok, &["resticprofile", "only when you start it"]);
        made.my_timer("/usr/bin/resticprofile --no-ansi --config x run-schedule backup@default");
        made.stamp(true, "copy", 2.0);
        made.expect(Mark::Ok, &["resticprofile", "2 days ago"]);
        made.mine(".config/resticprofile/profiles.yaml", "# repository: x\n# backup:\n");
        made.my_timer("/usr/bin/resticprofile check");
        made.expect(Mark::Warn, &["not set up"]);
        made.programs = vec!["autorestic"];
        let settings = "locations:\n  home:\n    from: /home/alex\n    to: x\nbackends:\n  x:\n    type: sftp\n    key: hunter2\n";
        made.mine(".autorestic.yml", format!("version: 2\n{settings}"));
        made.expect(Mark::Ok, &["autorestic"]);
    }

    const BORGMATIC: &str =
        "source_directories:\n    - /home/alex\n    - /etc\nrepositories:\n    - path: ssh://alex@secret-host/x\nencryption_passphrase: hunter2\n";

    #[test]
    fn borgmatic() {
        let made = Made::new(&["borgmatic"]);
        for place in [
            "/etc/borgmatic/config.yaml",
            "/etc/borgmatic.d/x.yml",
            "/home/alex/.config/borgmatic/config.yaml",
            "/home/alex/.config/borgmatic.d/x.yaml",
        ] {
            made.put(place, BORGMATIC);
            made.expect(Mark::Ok, &["borgmatic", "only when you start it"]);
            made.put(place, "# ".to_string() + &BORGMATIC.replace('\n', "\n# "));
            made.expect(Mark::Warn, &["not set up"]);
            made.remove(place);
        }
        made.put("/etc/borgmatic/config.yaml", BORGMATIC.replace("/home/alex", "/var/www"));
        made.expect(Mark::Info, &["borgmatic", "home folder"]);
        made.put("/etc/borgmatic/config.yaml", BORGMATIC.replace("/home/alex", "~/Documents"));
        made.expect(Mark::Ok, &["borgmatic"]);
        let path = made.put("/etc/borgmatic/config.yaml", BORGMATIC);
        lock(&[&path]);
        made.expect(Mark::Info, &["borgmatic", "without a password"]);
        made.timer(false, "borgmatic", "/usr/bin/borgmatic --verbosity -2");
        made.stamp(false, "borgmatic", 1.0);
        made.expect(Mark::Ok, &["borgmatic", "without a password", "yesterday"]);
    }

    #[test]
    fn borgmatic_with_the_path_of_its_settings() {
        let made = Made::new(&["borgmatic"]);
        made.put("/etc/borgmatic/config.yaml", BORGMATIC);
        made.timer(false, "save", "/usr/bin/borgmatic --config /etc/borgmatic/config.yaml --stats");
        lacks(&made.expect(Mark::Ok, &["borgmatic"]), "only when you start it");
        made.timer(false, "save", "/usr/bin/borgmatic --config /etc/borgmatic/config.yaml prune");
        made.expect(Mark::Ok, &["only when you start it"]);
    }

    #[test]
    fn rsnapshot() {
        let made = Made::new(&["rsnapshot", "crond"]);
        made.put("/etc/rsnapshot.conf", "#backup\t/home/\tx/\nsnapshot_root\t/media/x/\nbackup\t/home/\tlocalhost/\n");
        made.put("/etc/cron.d/rsnapshot", "0 */4 * * * root /usr/bin/rsnapshot alpha\n");
        made.expect(Mark::Ok, &["rsnapshot"]);
        made.put("/etc/rsnapshot.conf", "snapshot_root\t/.snapshots/\nbackup\t/home/\tlocalhost/\n");
        made.expect(Mark::Info, &["rsnapshot", "same disk"]);
    }

    // ---------- unfriendly content

    const FILES: [&str; 24] = [
        "/home/alex/.config/pika-backup/backup.json",
        "/home/alex/.config/pika-backup/history.json",
        "/home/alex/.local/share/Vorta/settings.db",
        "/home/alex/.config/kuprc",
        "/home/alex/.config/backintime/config",
        "/home/alex/.config/Duplicati/Duplicati-server.sqlite",
        "/home/alex/.luckyBackup/profiles/a.profile",
        "/home/alex/.config/backrest/config.json",
        "/home/alex/.config/kopia/repository.config",
        "/home/alex/.config/borgmatic/config.yaml",
        "/home/alex/.config/resticprofile/profiles.toml",
        "/home/alex/.autorestic.yml",
        "/home/alex/.config/systemd/user/a.timer",
        "/home/alex/.var/app/org.gnome.DejaDup/config/glib-2.0/settings/keyfile",
        "/etc/timeshift/timeshift.json",
        "/etc/snapper/configs/root",
        "/etc/sysconfig/snapper",
        "/etc/btrbk/btrbk.conf",
        "/etc/rsnapshot.conf",
        "/etc/sanoid/sanoid.conf",
        "/etc/crontab",
        "/etc/cron.d/x",
        "/etc/cron.daily/x",
        "/proc/self/mountinfo",
    ];

    #[test]
    fn backups_of_this_app() {
        use crate::copies::{Backup, Gone, Last as Run, Place, put};
        let made = Made::new(&["rsync"]);
        made.mounts(&["/ / ext4 /dev/sda2", "/ /mnt/drive ext4 /dev/sdb1"]);
        let pc = made.pc();
        let to = Place::Folder(pc.path("/mnt/drive"));
        let (gone, skip, last, good) = (Gone::Kept, vec![], None, None);
        let one = Backup {
            id: "1".into(),
            name: "alex".into(),
            from: pc.home.join("Documents"),
            to,
            gone,
            skip,
            no_caches: true,
            last,
            good,
            marked: false,
            through: false,
            clean: false,
            inside: vec![],
        };
        put(&pc, one.clone()).unwrap();
        made.expect(Mark::Info, &["Tux Crew is set up, but has never finished a backup"]);
        let now = pc.now();
        let done = Backup { good: Some(now), last: Some(Run { at: now, worked: true, partly: false }), ..one.clone() };
        put(&pc, done.clone()).unwrap();
        made.expect(Mark::Ok, &["Tux Crew is set up, last run today"]);
        put(&pc, Backup { last: Some(Run { at: now, worked: false, partly: false }), ..done.clone() }).unwrap();
        made.expect(Mark::Info, &["The last run of Tux Crew ended with an error"]);
        put(&pc, Backup { last: Some(Run { at: now, worked: false, partly: true }), ..done.clone() }).unwrap();
        made.expect(Mark::Ok, &["Tux Crew is set up, last run today", "Some files couldn't be saved in its last run."]);
        put(&pc, Backup { to: Place::Folder(pc.path("/srv")), ..done.clone() }).unwrap();
        made.expect(Mark::Info, &["seems to keep its copies on the same disk"]);
        // a list that can't be read isn't the same as no backup
        let list = crate::names::config(&pc).join("backups.json");
        let whole = std::fs::read(&list).unwrap();
        std::fs::write(&list, "[{").unwrap();
        made.expect(Mark::Info, &["Tux Crew", "The list of backups is damaged"]);
        std::fs::write(&list, whole).unwrap();
        // a second one that was never made isn't hidden by the first
        put(&pc, done).unwrap();
        put(&pc, Backup { id: "2".into(), name: "All".into(), from: pc.home.clone(), ..one }).unwrap();
        made.expect(Mark::Info, &["Tux Crew is set up, but has never finished a backup", "needs it most: All."]);
    }

    #[test]
    fn encrypted_backups_of_this_app() {
        let made = Made::new(&["restic"]);
        made.mounts(&["/ / ext4 /dev/sda2", "/ /mnt/drive ext4 /dev/sdb1"]);
        let pc = made.pc();
        let list = crate::names::config(&pc).join("encrypted-backups.json");
        std::fs::create_dir_all(list.parent().unwrap()).unwrap();
        let put = |good: &str| {
            let (from, to) = (pc.home.join("Documents"), pc.path("/mnt/drive/Encrypted backup"));
            let row = format!(
                r#"[{{"id": "1", "name": "Papers", "from": [{from:?}], "kind": "folder", "folder": {to:?}, "skip": [], "no caches": true, "keep": "long", "good": {good}}}]"#
            );
            std::fs::write(&list, row).unwrap();
        };
        put("null");
        made.expect(Mark::Info, &["Tux Crew is set up, but has never finished a backup"]);
        put(&pc.now().to_string());
        made.expect(Mark::Ok, &["Tux Crew is set up, last run today"]);
        std::fs::write(&list, "[{").unwrap();
        made.expect(Mark::Info, &["Tux Crew", "The list of backups is damaged"]);
    }

    fn unfriendly() -> Made {
        let made = Made::new(&[
            "pika-backup",
            "vorta",
            "kup-daemon",
            "backintime",
            "duplicati",
            "luckybackup",
            "backrest",
            "kopia",
            "borgmatic",
            "resticprofile",
            "autorestic",
            "timeshift",
            "snapper",
            "btrbk",
            "rsnapshot",
            "sanoid",
            "cron",
            "deja-dup",
            "urbackupclientctl",
            "veeamconfig",
        ]);
        made.remove("/proc/self/mountinfo");
        for file in FILES {
            fs::create_dir_all(made.path(file).parent().unwrap()).unwrap();
        }
        made.folder("/var/lib/flatpak/app/org.gnome.DejaDup");
        made.mine(".config/systemd/user/timers.target.wants/a.timer", "");
        made
    }

    /// sense: such content can't be proper settings.
    fn quick(made: &Made, sense: bool, what: &str) {
        let start = Instant::now();
        let report = made.check_for("GNOME", Pm::Dnf);
        let tool = made.tool();
        assert!(start.elapsed().as_secs_f64() < 4.0, "{what}: {:?}", start.elapsed());
        if sense {
            let text = report.record();
            lacks(&text, "never");
            assert!(report.status != Mark::Ok && tool.is_none(), "{what}: {text}");
        }
    }

    #[test]
    fn pipes_folders_devices_and_loops() {
        let made = unfriendly();
        let pipe = made.path("/pipe");
        nix::unistd::mkfifo(&pipe, nix::sys::stat::Mode::S_IRWXU).unwrap();
        let kinds: [(&str, &dyn Fn(&Path)); 5] = [
            ("pipe", &|path| nix::unistd::mkfifo(path, nix::sys::stat::Mode::S_IRWXU).unwrap()),
            ("folder", &|path| fs::create_dir(path).unwrap()),
            ("device", &|path| symlink("/dev/zero", path).unwrap()),
            ("loop", &|path| symlink(path, path).unwrap()),
            ("link to a pipe", &|path| symlink(&pipe, path).unwrap()),
        ];
        for (kind, create) in kinds {
            let paths = FILES.map(|file| made.path(file));
            paths.iter().for_each(|path| create(path));
            quick(&made, true, kind);
            for path in paths {
                if kind == "folder" { fs::remove_dir(path) } else { fs::remove_file(path) }.unwrap();
            }
        }
    }

    #[test]
    fn huge_files() {
        let made = unfriendly();
        for file in FILES {
            fs::File::create(made.path(file)).unwrap().set_len(1 << 34).unwrap();
        }
        quick(&made, true, "huge");
    }

    #[test]
    fn rubbish() {
        let mut made = unfriendly();
        let mut dice = 7_u32;
        let mut noise = |length: usize| -> Vec<u8> {
            let next = |_| {
                dice = dice.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (dice >> 24) as u8
            };
            (0..length).map(next).collect()
        };
        let mut shapes: Vec<Vec<u8>> = vec![vec![], vec![0; 5000], vec![b'['; 100_000], vec![b'1'; 9000]];
        let texts: [&[u8]; 8] = [
            b"{}",
            b"null",
            b"[1]",
            br#"[{"id": []}]"#,
            br#"{"a1": 3}"#,
            br#"{"repos": 1, "plans": 7}"#,
            b"=\n[\n]\n\xff\xfe=\n",
            b"[Kup settings]\nBackups enabled=true\nNumber of backups=99999999999999\n",
        ];
        shapes.extend(texts.map(<[u8]>::to_vec));
        shapes.push([b"SQLite format 3\0".to_vec(), noise(9000)].concat());
        shapes.extend((0..10).map(|_| noise(3000)));
        for shape in shapes {
            for file in FILES {
                fs::write(made.path(file), &shape).unwrap();
            }
            let shown = String::from_utf8_lossy(&shape).into_owned();
            for answer in ["", &shown] {
                made.answers = vec![("", answer.to_string())];
                quick(&made, true, &shown.chars().take(60).collect::<String>());
            }
        }
    }

    #[test]
    fn big_files_that_are_slow_to_read() {
        let made = unfriendly();
        made.mine(".config/systemd/user/a.timer", TIMER);
        made.mine(".config/systemd/user/a.service", "[Service]\nExecStart=/bin/sh /home/alex/x\n");
        for shape in [
            "\n",
            " ",
            "subvolume /x\n",
            "[a] ",
            "- /x\n",
            "/x ",
            "'",
            "a=$a$a\n",
            "sudo ",
            "volume /a\nsubvolume *\ntarget /b\n",
            "#",
            "\\\n",
            "x=\n",
            "nice /x ",
        ] {
            let content = shape.repeat(140_000 / shape.len());
            for file in FILES.iter().filter(|file| !file.ends_with(".timer") && !file.ends_with("mountinfo")) {
                let start = if file.ends_with("config.yaml") { "repositories:\nsource_directories:\n" } else { "" };
                made.put(file, start.to_string() + &content);
            }
            made.mine("x", "#!/bin/sh\n".to_string() + &content);
            quick(&made, false, shape);
        }
    }

    #[test]
    fn commands_that_hang() {
        let made = Made::new(&[]);
        for program in ["cron", "crontab", "deja-dup", "gsettings", "urbackupclientctl", "veeamconfig", "systemctl"] {
            let path = made.put(&format!("/bin/{program}"), "#!/bin/sh\nexec /bin/sleep 20\n");
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let pc = Pc::pretend(made.folder.path()).with_env("PATH", made.path("/bin"));
        let start = Instant::now();
        let report = check(&pc, &System::default());
        let took = start.elapsed().as_secs_f64();
        assert!((1.0..2.5).contains(&took), "{took}");
        lacks(&report.record(), "never");
    }

    #[test]
    fn a_tool_that_breaks_does_not_hide_the_others() {
        let made = unfriendly();
        made.mine(".config/pika-backup/backup.json", "{broken");
        made.mine(".config/kuprc", format!("{KUP}Last complete backup={},5\n", utc(1.0, FOR_KUP)));
        made.expect(Mark::Ok, &["Kup", "Pika Backup", "couldn't be understood"]);
    }

    #[test]
    fn dates_and_patterns() {
        let made = Made::new(&[]);
        let pc = made.pc().at(1.8e9);
        let look = Look::new(&pc);
        assert_eq!([day_number(1970, 1, 1), day_number(2000, 3, 1), day_number(2024, 2, 29), day_number(1969, 12, 31)], [0, 11017, 19782, -1]);
        let at = Some(1_709_210_096.0); // 2024-02-29 12:34:56 UTC
        for date in ["2024-02-29T12:34:56Z", "20240229T123456Z", "2024-02-29 14:34:56.789+02:00", "2024-02-29T07:04:56-0530", "2024,2,29,12,34,56"] {
            assert_eq!(look.when(date, Zone::Utc), at, "{date}");
        }
        assert_eq!(look.when("20240229 1234", Zone::Local), Some(moment(2024, 2, 29, 12, 34, 0)));
        for date in ["", "2023-02-29", "2024-02-29T12:60:00Z", "2024-02-29 x", "20240229 12", "2024-00-10", "2024-01-00"] {
            assert_eq!(look.when(date, Zone::Utc), None, "{date}");
        }
        for (name, pattern, right) in
            [("/@", "/@", true), ("/@home", "/@", false), ("/@home", "/@*", true), ("/a-b-c", "/*-*c", true), ("/ab", "/*b*b", false)]
        {
            assert_eq!(fits(name, pattern), right, "{name} {pattern}");
        }
        assert_eq!(after_words("0 3 * *  * root  borg create", 6), Some("borg create"));
        assert_eq!(after_words("0 3 * * *", 5), None);
    }
}
