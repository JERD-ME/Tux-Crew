// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Backups without its window: copies of folders on another drive, on another computer or in a cloud storage. rsync and rclone do the
//! work. This part remembers what goes where, asks them first what would happen, and keeps them from emptying a backup by mistake.
//!
//! The copy of a folder stands under its own name in the place that was chosen, as normal files. What a run replaces or removes there goes into
//! a folder beside it, one for each run.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

use crate::files::{self, Mount, real_path};
use crate::keep;
use crate::pc::{Along, Counts, Emit, Pc, Stopper};
use crate::step::{Ended, Fix, Job, ended};
use crate::text::{self, date, human};
use crate::{names, tr, trn};

/// Left in a folder that was used, to notice when the drive that belongs there isn't connected.
const MARK: &str = ".tux-crew-backup";
/// So many lines of what would happen are kept.
const LINES: usize = 3000;
/// When the old ones are kept, a run without anybody watching only stops when it would move more files away than this.
const MANY: usize = 100;
/// What is left out with the caches, in the home folder.
pub(crate) const CACHES: [&str; 4] = [".cache", ".var/app/*/cache", ".local/share/Trash", ".thumbnails"];
/// The trash on a drive that isn't the one of the home folder.
pub(crate) const TRASH: &str = ".Trash-[0-9]*";
/// How ssh is called: a question for a password could never be answered here.
pub(crate) const SSH: &str = "ssh -o BatchMode=yes -o ConnectTimeout=15 -o ServerAliveInterval=30 -o ServerAliveCountMax=6";
/// The step that makes all of them.
pub const STEP: &str = "backups";
/// ssh didn't get through.
const NOT_IN: i32 = 255;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Folder(PathBuf),
    /// Through SSH: the name of the computer, often with a user in front, and a folder there.
    Computer(String, String),
    /// The name of a storage that rclone knows, and a folder in it.
    Cloud(String, String),
}

/// What tells a changed file from the old one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sight {
    Time,
    /// The storage keeps no times, but checksums.
    Sum,
    /// It keeps neither.
    Size,
}
/// What rclone says for the precision of times where there are none.
const NO_TIMES: i64 = 3_153_600_000_000_000_000;

/// What happens to the copy of a file that was changed or deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gone {
    /// The old one goes into a folder of its own.
    Kept,
    /// A changed one is replaced, a deleted one stays.
    Stays,
    /// The copy is made the same, and the old one is lost.
    Follows,
}
impl Gone {
    const ALL: [(Gone, &str); 3] = [(Gone::Kept, "keep"), (Gone::Stays, "stay"), (Gone::Follows, "follow")];

    pub fn word(self) -> &'static str {
        Gone::ALL.iter().find(|(one, _)| *one == self).map_or("", |(_, word)| word)
    }
    pub fn of(word: &str) -> Option<Gone> {
        Gone::ALL.iter().find(|(_, one)| *one == word).map(|(one, _)| *one)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Last {
    pub at: f64,
    pub worked: bool,
    /// It didn't work as a whole, but only because some files couldn't be saved.
    pub partly: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Backup {
    pub id: String,
    pub name: String,
    pub from: PathBuf,
    pub to: Place,
    pub gone: Gone,
    /// Names and paths that are left out. A name counts everywhere, a path from the folder on.
    pub skip: Vec<String>,
    /// Leaves out caches and the Trash.
    pub no_caches: bool,
    pub last: Option<Last>,
    /// When everything that can be read was last saved.
    pub good: Option<f64>,
    /// The place of the copies has its mark. Without it there, the drive isn't connected.
    pub marked: bool,
    /// It went through before, even if not every file could be read.
    pub through: bool,
    /// It went through before and has taken away what isn't in the folder. Until then, the files of somebody else can be there.
    pub clean: bool,
    /// Drives that were mounted inside the folder the last time, as paths from there on. Without one of them, its files only seem to be deleted.
    pub inside: Vec<String>,
}

// ---------- remembering them ------------------------------------------------------------

fn file(pc: &Pc) -> PathBuf {
    names::config(pc).join("backups.json")
}

impl Place {
    pub(crate) fn read(row: &Value) -> Option<Place> {
        let word = |name: &str| Some(row.get(name)?.as_str()?.to_string());
        let folder = word("folder")?;
        Some(match row.get("kind")?.as_str()? {
            "folder" => Place::Folder(folder.into()),
            "computer" => Place::Computer(word("who")?, folder),
            "cloud" => Place::Cloud(word("who")?, folder),
            _ => return None,
        })
    }

    /// Its kind, who it is and the folder there, as they stand in the file.
    pub(crate) fn words(&self) -> (&'static str, &str, String) {
        match self {
            Place::Folder(path) => ("folder", "", path.to_string_lossy().into_owned()),
            Place::Computer(who, folder) => ("computer", who.as_str(), folder.clone()),
            Place::Cloud(who, folder) => ("cloud", who.as_str(), folder.clone()),
        }
    }
}

impl Backup {
    fn read(row: &Value) -> Option<Backup> {
        let word = |name: &str| Some(row.get(name)?.as_str()?.to_string());
        let to = Place::read(row)?;
        let yes = |name: &str| row[name].as_bool().unwrap_or(false);
        let last = row["last"].as_f64().map(|at| Last { at, worked: yes("worked"), partly: yes("partly") });
        let skip = row["skip"].as_array()?.iter().map(|s| s.as_str().map(String::from)).collect::<Option<_>>()?;
        let gone = Gone::of(row["gone"].as_str()?)?;
        let no_caches = row["no caches"].as_bool()?;
        let good = row["good"].as_f64();
        // these can be missing in the file
        let through = row["through"].as_bool().unwrap_or(good.is_some());
        let clean = row["clean"].as_bool().unwrap_or(good.is_some() && gone != Gone::Stays);
        let marked = row["marked"].as_bool().unwrap_or(through);
        let inside = row["inside"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(String::from)).collect();
        let (id, name, from) = (word("id")?, word("name")?, word("from")?.into());
        Some(Backup { id, name, from, to, gone, skip, no_caches, last, good, marked, through, clean, inside })
    }

    fn row(&self) -> Value {
        let (kind, who, folder) = self.to.words();
        json!({
            "id": self.id, "name": self.name, "from": self.from.to_string_lossy(), "kind": kind, "who": who, "folder": folder,
            "gone": self.gone.word(), "skip": self.skip, "no caches": self.no_caches,
            "last": self.last.as_ref().map(|l| l.at), "worked": self.last.as_ref().map(|l| l.worked),
            "partly": self.last.as_ref().map(|l| l.partly), "good": self.good,
            "marked": self.marked, "through": self.through, "clean": self.clean, "inside": self.inside,
        })
    }
}

/// A list of backups from its file. A damaged one is never taken for an empty one, or the next change would lose it.
pub(crate) fn read_list<T>(pc: &Pc, file: &Path, read: impl Fn(&Value) -> Option<T>) -> Result<Vec<T>, String> {
    let data = match std::fs::read(file) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(text::reason(&e)),
    };
    let all: Option<Vec<T>> = serde_json::from_slice::<Value>(&data).ok().and_then(|all| all.as_array()?.iter().map(read).collect::<Option<_>>());
    all.ok_or_else(|| tr!("the list of backups is damaged: {path}", path = crate::cleanup::shown(pc, file)))
}

pub(crate) fn write_list(file: &Path, rows: Vec<Value>) -> Result<(), String> {
    files::keep_private(file, format!("{:#}\n", Value::from(rows))).map_err(|e| text::reason(&e))
}

pub fn load(pc: &Pc) -> Result<Vec<Backup>, String> {
    read_list(pc, &file(pc), Backup::read)
}

fn save(pc: &Pc, all: &[Backup]) -> Result<(), String> {
    write_list(&file(pc), all.iter().map(Backup::row).collect())
}

/// Adds one that was just made. The place was just chosen, so the right drive is connected now, and the next run can tell.
pub fn add(pc: &Pc, new: Backup) -> Result<(), String> {
    load(pc)?;
    let marked = mark(&new);
    put(pc, Backup { marked, ..new })
}

/// Adds one, or puts it in the place of the one with the same id.
pub fn put(pc: &Pc, new: Backup) -> Result<(), String> {
    let mut all = load(pc)?;
    match all.iter_mut().find(|b| b.id == new.id) {
        Some(old) => *old = new,
        None => all.push(new),
    }
    save(pc, &all)
}

/// Takes over what somebody can change of one that is there. When it last ran and what is known about its copy stay as they are in the file, as it can
/// have run since the list was read.
pub fn change(pc: &Pc, new: &Backup) -> Result<(), String> {
    let mut all = load(pc)?;
    let Some(b) = all.iter_mut().find(|b| b.id == new.id) else { return Err(tr!("It isn't on the list any more.")) };
    (b.name, b.gone, b.skip, b.no_caches) = (new.name.clone(), new.gone, new.skip.clone(), new.no_caches);
    b.clean &= b.gone != Gone::Stays; // while deleted files stay there, other files can have come
    save(pc, &all)
}

/// Forgets one. Its copies stay where they are.
pub fn forget(pc: &Pc, id: &str) -> Result<(), String> {
    let mut all = load(pc)?;
    all.retain(|b| b.id != id);
    save(pc, &all)
}

/// through: every file had its turn, even if some couldn't be read. asked: somebody has seen what would go, and has allowed it.
/// there: the drives in the folder when it was compared. One that went away since then still belongs there.
fn note_end(pc: &Pc, id: &str, worked: bool, through: bool, asked: bool, there: &[String]) {
    let Ok(mut all) = load(pc) else { return };
    for b in all.iter_mut().filter(|b| b.id == id) {
        b.last = Some(Last { at: pc.now(), worked, partly: through && !worked });
        if through {
            b.through = true;
            b.good = Some(pc.now());
            let now = drives_now(&b.from, &[&b.inside[..], there].concat(), &files::mount_table(pc));
            // nobody was asked about one that is missing as long as nothing goes, and that is so whenever a folder couldn't be read
            let before = if asked { vec![] } else { std::mem::take(&mut b.inside) };
            b.inside = [there, &now, &before].concat();
            b.inside.sort();
            b.inside.dedup();
            // it isn't made again on whatever is there without the drive
            b.marked = b.marked || mark(b);
            // rsync takes nothing away when it couldn't read something, so files of somebody else can still be there
            b.clean |= (worked || asked) && b.gone != Gone::Stays;
        }
    }
    let _ = save(pc, &all); // the copies are there all the same
}

// ---------- is it right? ------------------------------------------------------------------

/// There was nothing to do, so it is as good as a run: as one that couldn't read everything, if the comparison couldn't.
pub fn note_same(pc: &Pc, b: &Backup, plan: &Plan) {
    note_end(pc, &b.id, plan.trouble.is_empty(), true, false, &plan.there);
}

/// Is it there afterwards?
fn mark(b: &Backup) -> bool {
    let Place::Folder(to) = &b.to else { return false };
    // never through a link that somebody else has put there
    let new = std::fs::File::options().write(true).create_new(true).open(to.join(MARK));
    let _ = new.and_then(|mut file| file.write_all(MARKED.as_bytes()));
    to.join(MARK).exists()
}
const MARKED: &str = "Tux Crew keeps backups in this folder. This file tells it that the right drive is connected.\n";

/// The names of the cloud storages that rclone knows.
pub fn storages(pc: &Pc) -> Vec<String> {
    let (_, out) = pc.run_for(15.0, ["rclone", "--ask-password=false", "listremotes"]);
    out.lines()
        .filter_map(|line| line.trim().strip_suffix(':'))
        .filter(|name| !name.contains(char::is_whitespace) || is_storage(name))
        .map(String::from)
        .collect()
}

pub(crate) fn is_storage(name: &str) -> bool {
    !name.is_empty() && !name.starts_with(['-', ' ']) && name.chars().all(|c| c.is_alphanumeric() || " _-.+@".contains(c))
}

/// A name of a computer, with or without a user: nothing that ssh or rsync could take for an option.
pub(crate) fn is_computer(who: &str) -> bool {
    let (user, host) = who.split_once('@').unwrap_or(("me", who));
    let fine = |word: &str, more: &str| {
        word.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') && word.chars().all(|c| c.is_ascii_alphanumeric() || more.contains(c))
    };
    fine(user, "_.-") && fine(host, "_.-")
}

pub(crate) fn is_plain(path: &str) -> bool {
    !path.chars().any(char::is_control)
}

/// What somebody wrote into the field: names or paths with commas between them.
pub fn skipped(words: &str) -> Result<Vec<String>, String> {
    let all: Vec<String> = words.split(',').map(|w| w.trim().to_string()).filter(|w| !w.is_empty()).collect();
    match all.iter().find(|w| w.starts_with(['!', '+', '-', '#', ';']) || !is_plain(w) || w.trim_matches(['/', '*', '.']).is_empty()) {
        Some(word) => Err(tr!("\"{word}\" can't be left out by this field.", word)),
        None => Ok(all),
    }
}

/// What has this name in a folder of another computer or of a storage.
fn far(folder: &str, name: &str) -> String {
    let folder = folder.trim().trim_start_matches("~/").trim_start_matches("./");
    let folder = if ["~", "."].contains(&folder) { "" } else { folder };
    match folder.trim_end_matches('/') {
        "" if folder.starts_with('/') => format!("/{name}"),
        "" => name.into(),
        folder => format!("{folder}/{name}"),
    }
}

impl Backup {
    /// The name that its folder has there.
    pub fn leaf(&self) -> String {
        self.from.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
    }

    fn older(&self) -> String {
        format!("{}, older versions", self.leaf())
    }

    /// The copy and its older versions, if they are in a folder of this PC.
    pub fn copies(&self) -> Vec<PathBuf> {
        let Place::Folder(to) = &self.to else { return vec![] };
        vec![to.join(self.leaf()), to.join(self.older())]
    }

    /// Where the copy is, in words.
    pub fn place(&self, pc: &Pc) -> String {
        match &self.to {
            Place::Folder(path) => crate::cleanup::shown(pc, &path.join(self.leaf())),
            Place::Computer(who, _) | Place::Cloud(who, _) => format!("{who}:{}", self.there(&self.leaf())),
        }
    }

    /// A folder in the chosen place on the other side.
    fn there(&self, name: &str) -> String {
        match &self.to {
            Place::Folder(path) => path.join(name).to_string_lossy().into_owned(),
            Place::Computer(_, folder) | Place::Cloud(_, folder) => far(folder, name),
        }
    }

    /// Why it can't be made like this, if so.
    /// saves: the folder with the copies of game saves, if there is one.
    pub fn problem(&self, others: &[Backup], saves: Option<&Path>) -> Option<String> {
        if saves.is_some_and(|saves| self.takes(&Place::Folder(saves.into()))) {
            return Some(tr!("The copies of your game saves are in that folder, and a backup there would take them away. Choose another place."));
        }
        let (from, leaf) = (real_path(&self.from), self.leaf());
        let text = |path: &Path| path.to_str().is_some_and(is_plain);
        let name = self.name.trim();
        if name.is_empty() {
            return Some(tr!("Give it a name."));
        }
        if name.chars().count() > 60 || !is_plain(name) {
            return Some(tr!("The name is too long."));
        }
        if others.iter().any(|b| b.id != self.id && b.name.trim().to_lowercase() == name.to_lowercase()) {
            return Some(tr!("There is already a backup with this name."));
        }
        if leaf.is_empty() || !text(&self.from) {
            return Some(tr!("This folder can't be backed up as a whole. Choose a folder in it."));
        }
        match &self.to {
            Place::Folder(to) => {
                let to = real_path(to);
                if !text(&to) {
                    return Some(tr!("The name of this folder has characters in it that don't work here."));
                }
                if to.starts_with(&from) || from.starts_with(to.join(&leaf)) || from == to {
                    return Some(tr!("The copy would be inside the folder that it is made of. Choose a place outside of it."));
                }
            }
            Place::Computer(who, folder) => {
                if !is_computer(who) {
                    return Some(tr!("Write the other computer like this: name@computer"));
                }
                if !is_plain(folder) || folder.trim().is_empty() {
                    return Some(tr!("Write a folder on the other side. It has to be there already."));
                }
            }
            Place::Cloud(who, folder) => {
                if !is_storage(who) {
                    return Some(tr!("Choose a storage."));
                }
                if !is_plain(folder) || folder.trim().is_empty() {
                    return Some(tr!("Write a folder in the storage. It is made if it isn't there."));
                }
            }
        }
        let same = |b: &&Backup| {
            b.id != self.id
                // many drives and storages don't tell capital letters from small ones
                && b.leaf().to_lowercase() == leaf.to_lowercase()
                && match (&b.to, &self.to) {
                    (Place::Folder(a), Place::Folder(b)) => real_path(a) == real_path(b),
                    (Place::Computer(a, _), Place::Computer(b_, _)) | (Place::Cloud(a, _), Place::Cloud(b_, _)) => {
                        a == b_ && b.there("") == self.there("")
                    }
                    _ => false,
                }
        };
        if let Some(b) = others.iter().find(same) {
            return Some(tr!("\"{name}\" already saves a folder with this name there. Choose another place.", name = b.name));
        }
        // what stands in the copy of another one isn't in its folder, so the next run of that one would take it away
        let within = |b: &&Backup| b.id != self.id && (b.holds(self) || self.holds(b));
        others.iter().find(within).map(|b| tr!("One copy would be inside the other one of \"{name}\". Choose another place.", name = b.name))
    }

    /// Is this place in its copy, or in the older versions? The next run could take it away from there.
    pub fn takes(&self, place: &Place) -> bool {
        let own = [self.leaf(), self.older()];
        match (&self.to, place) {
            (Place::Folder(to), Place::Folder(folder)) => {
                let (to, folder) = (real_path(to), low(real_path(folder)));
                own.iter().any(|name| folder.starts_with(low(to.join(name))))
            }
            (Place::Computer(a, _), Place::Computer(b, folder)) | (Place::Cloud(a, _), Place::Cloud(b, folder)) if a == b => {
                let folder = low(far(folder, "").into());
                own.iter().any(|name| folder.starts_with(low(self.there(name).into())))
            }
            _ => false,
        }
    }

    /// Would the copies of the other one stand in the copy of this one, or in its older versions?
    fn holds(&self, other: &Backup) -> bool {
        let there = |b: &Backup, name: &str| match &b.to {
            Place::Folder(to) => low(real_path(to).join(name)),
            Place::Computer(..) | Place::Cloud(..) => low(b.there(name).into()),
        };
        let both = match (&self.to, &other.to) {
            (Place::Folder(_), Place::Folder(_)) => true,
            (Place::Computer(a, _), Place::Computer(b, _)) | (Place::Cloud(a, _), Place::Cloud(b, _)) => a == b,
            _ => false,
        };
        both && [self.leaf(), self.older()].iter().any(|name| there(other, &other.leaf()).starts_with(there(self, name)))
    }

    /// Why it can't run now. Nothing is changed when there is a reason.
    pub fn why_not(&self, pc: &Pc) -> Option<String> {
        let tool = if matches!(self.to, Place::Cloud(..)) { "rclone" } else { "rsync" };
        if !pc.have(tool) {
            return Some(tr!("The program {tool} isn't installed.", tool));
        }
        match std::fs::read_dir(&self.from) {
            Err(e) => return Some(tr!("{path} can't be read: {e}", path = crate::cleanup::shown(pc, &self.from), e = text::reason(&e))),
            // an empty folder would empty the backup
            Ok(mut inside) => {
                if inside.next().is_none() {
                    return Some(tr!("{path} is empty. Is the drive that belongs there connected?", path = crate::cleanup::shown(pc, &self.from)));
                }
            }
        }
        if let Some(why) = self.absent(pc) {
            return Some(why);
        }
        if let (Place::Folder(to), Gone::Follows) = (&self.to, self.gone) {
            match keep::guard(pc) {
                Err(e) => return Some(e.to_string()),
                Ok(guard) if guard.near(&to.join(self.leaf())) => {
                    return Some(tr!("The copy is on your never-touch list, so nothing may be deleted there."));
                }
                Ok(_) => {}
            }
        }
        None
    }

    /// Why the place of the copies isn't there, if so.
    fn absent(&self, pc: &Pc) -> Option<String> {
        let Place::Folder(to) = &self.to else { return None };
        let words = || tr!("{path} isn't there. Is the drive connected?", path = crate::cleanup::shown(pc, to));
        // the folder on which a drive is mounted is there without the drive too, but it is empty then
        (!to.is_dir() || self.marked && !to.join(MARK).exists()).then(words)
    }

    // ---------- the commands ------------------------------------------------------------

    /// Everything that is left out, as paths from the folder on ("/a/b") or names that count everywhere.
    fn left_out(&self, pc: &Pc) -> Vec<String> {
        let cloud = matches!(self.to, Place::Cloud(..));
        let mut all: Vec<String> = vec![];
        for word in &self.skip {
            let word = word.trim_end_matches('/');
            all.push(if word.contains('/') { format!("/{}", word.trim_start_matches('/')) } else { word.into() });
        }
        if self.no_caches {
            all.push(TRASH.into());
            let (home, from) = (real_path(&pc.home), real_path(&self.from));
            if let Ok(home) = home.strip_prefix(&from) {
                let home = Path::new("/").join(home);
                all.extend(CACHES.map(|part| {
                    let whole = home.join(part).to_string_lossy().into_owned();
                    let start = whole.len() - part.len();
                    // one of them has a pattern in it, and then rsync reads the rest as one, too
                    if cloud || part.contains('*') { literal(&whole[..start], true) + part } else { literal(&whole, false) }
                }));
            } else if let Ok(inside) = from.strip_prefix(&home) {
                // such as ~/.local/share, which has the Trash in it
                all.extend(CACHES.iter().filter_map(|part| below(inside, part)));
            }
        }
        // anybody can read this copy, and the passwords of the encrypted backups have no place in it
        if let Ok(path) = real_path(&crate::sealed::passwords(pc)).strip_prefix(real_path(&self.from)) {
            all.push(literal(&format!("/{}", path.to_string_lossy()), cloud));
        }
        all.extend(elsewhere(&self.from, &files::mount_table(pc)).iter().map(|path| literal(path, cloud)));
        all
    }

    fn weak(&self, pc: &Pc) -> bool {
        let Place::Folder(to) = &self.to else { return false };
        let table = files::mount_table(pc);
        let to = real_path(to);
        let spot = table.iter().filter(|m| to.starts_with(&m.place)).max_by_key(|m| m.place.components().count());
        spot.is_some_and(|m| ["vfat", "exfat", "msdos", "ntfs", "ntfs3", "fuseblk", "cifs", "smb3"].contains(&m.kind.as_str()))
    }

    /// How the tool names a folder on the other side.
    fn address(&self, name: &str) -> String {
        match &self.to {
            Place::Folder(_) => self.there(name),
            Place::Computer(who, _) | Place::Cloud(who, _) => format!("{who}:{}", self.there(name)),
        }
    }

    /// The tool and what is the same in both directions.
    fn tool(&self, pc: &Pc, more: &[&str]) -> Vec<String> {
        let words: &[&str] = match &self.to {
            Place::Cloud(..) => &["rclone", "--ask-password=false", "--links"],
            // such drives know no owners, rights and links, and count time in steps of two seconds
            _ if self.weak(pc) => &["rsync", "-rt", "--modify-window=2", "-s"],
            Place::Folder(_) => &["rsync", "-aH", "-s"],
            Place::Computer(..) => &["rsync", "-aHz", "-s", "-e", SSH],
        };
        words.iter().chain(more).map(|w| w.to_string()).collect()
    }

    /// How rclone can tell a changed file from the old one there.
    fn sight(&self, pc: &Pc) -> Sight {
        let Place::Cloud(who, _) = &self.to else { return Sight::Time };
        let (code, out) = pc.run_for(20.0, ["rclone", "--ask-password=false", "backend", "features", &format!("{who}:")]);
        let Some(Ok(all)) = out.find('{').filter(|_| code == 0).map(|at| serde_json::from_str::<Value>(&out[at..])) else { return Sight::Time };
        match all["Hashes"].as_array() {
            _ if all["Precision"].as_i64() != Some(NO_TIMES) => Sight::Time,
            Some(sums) if !sums.is_empty() => Sight::Sum,
            _ => Sight::Size,
        }
    }

    /// The folder of this run for what it replaces.
    fn day(&self, pc: &Pc) -> String {
        format!("{}/{}", self.older(), date(pc.now(), "%Y-%m-%d %H.%M.%S"))
    }

    /// Makes the copy the same as the folder.
    fn forward(&self, pc: &Pc, more: &[&str]) -> Vec<OsString> {
        let day = self.day(pc);
        let mut cmd: Vec<String>;
        if let Place::Cloud(..) = self.to {
            cmd = self.tool(pc, &[if self.gone == Gone::Stays { "copy" } else { "sync" }]);
            if self.sight(pc) == Sight::Sum {
                cmd.push("--checksum".into());
            }
            for word in self.left_out(pc) {
                let word = word.replace('{', "\\{").replace('}', "\\}");
                cmd.extend([format!("--exclude={word}"), format!("--exclude={word}/**")]);
            }
            if self.gone == Gone::Kept {
                cmd.push(format!("--backup-dir={}", self.address(&day)));
            }
        } else {
            cmd = self.tool(pc, &[]);
            cmd.extend(self.left_out(pc).iter().map(|word| format!("--exclude={word}")));
            if self.gone != Gone::Stays {
                cmd.push("--delete".into());
            }
            if self.gone == Gone::Kept {
                cmd.extend(["--backup".into(), format!("--backup-dir=../{day}")]);
            }
        }
        cmd.extend(more.iter().map(|w| w.to_string()));
        cmd.push("--".into());
        cmd.push(format!("{}/", self.from.to_string_lossy()));
        cmd.push(if let Place::Cloud(..) = self.to { self.address(&self.leaf()) } else { self.address(&self.leaf()) + "/" });
        cmd.into_iter().map(OsString::from).collect()
    }
}

/// What of this place in the home folder is inside this folder of it, as a path from there on. None: nothing, or the folder is the place itself.
pub(crate) fn below(folder: &Path, place: &str) -> Option<String> {
    let mut rest = place.split('/');
    let fits = folder.iter().all(|name| rest.next().is_some_and(|part| part == "*" || *part == *name));
    let rest: Vec<&str> = rest.collect();
    (fits && !rest.is_empty()).then(|| format!("/{}", rest.join("/")))
}

/// A path for a list of patterns, so that it only means itself. rsync takes a backslash for one as long as there is no pattern, so for it
/// `always` is false.
pub(crate) fn literal(path: &str, always: bool) -> String {
    let special = |c: char| matches!(c, '*' | '?' | '[' | ']');
    if !always && !path.contains(special) {
        return path.into();
    }
    path.chars().flat_map(|c| [(special(c) || c == '\\').then_some('\\'), Some(c)]).flatten().collect()
}

/// What is mounted in this folder from another computer or by a program: a copy of it would copy the whole cloud, or an opened safe.
pub(crate) fn elsewhere(from: &Path, table: &[Mount]) -> Vec<String> {
    let from = real_path(from);
    let foreign = |kind: &str| kind.starts_with("fuse.") || kind.starts_with("nfs") || ["cifs", "smb3", "9p", "afs", "ceph", "davfs"].contains(&kind);
    let inside = table.iter().filter(|m| foreign(&m.kind) && m.place != from).filter_map(|m| m.place.strip_prefix(&from).ok());
    inside.map(|rest| format!("/{}", rest.to_string_lossy())).collect()
}

/// The drives that are mounted in this folder. Their files are copied, too.
fn drives_in(from: &Path, table: &[Mount]) -> Vec<String> {
    let real = real_path(from);
    let other = elsewhere(from, table);
    let own =
        table.iter().filter(|m| m.place != real && !["tmpfs", "ramfs", "autofs", "squashfs", "overlay", "proc", "sysfs"].contains(&m.kind.as_str()));
    let mut all: Vec<String> = own.filter_map(|m| Some(format!("/{}", m.place.strip_prefix(&real).ok()?.to_string_lossy()))).collect();
    all.retain(|place| !other.contains(place));
    all.sort();
    all.dedup();
    all
}

/// The same with those that are mounted as soon as somebody needs them. Until then, the table only has a place for them.
/// known: the places that are known to have one.
pub(crate) fn drives_now(from: &Path, known: &[String], table: &[Mount]) -> Vec<String> {
    let real = real_path(from);
    let waits = |place: &String| table.iter().any(|m| m.kind == "autofs" && m.place == real.join(place.trim_start_matches('/')));
    drives_in(from, table).into_iter().chain(known.iter().filter(|place| waits(place)).cloned()).collect()
}

fn places(pc: &Pc, b: &Backup, all: &[String]) -> Vec<String> {
    all.iter().map(|place| crate::cleanup::shown(pc, &b.from.join(place.trim_start_matches('/')))).collect()
}

// ---------- what would happen -------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    pub new: usize,
    /// Without links and the like, which `all` doesn't count, either.
    pub new_files: usize,
    pub changed: usize,
    /// Not in the folder any more, but still in the copy.
    pub gone: usize,
    /// The same for folders. rsync counts them, too.
    pub folders: usize,
    /// What has to be copied.
    pub bytes: u64,
    /// Files in the folder.
    pub all: usize,
    /// The tool doesn't say which of the new ones are only changed.
    pub mixed: bool,
    /// Before the first run: files with the same names are there already and would be lost.
    pub taken: bool,
    /// Only the size of a file tells whether it was changed.
    pub blind: bool,
    pub lines: Vec<String>,
    /// What couldn't be read.
    pub trouble: Vec<String>,
    /// Places in the folder where a drive was mounted the last time, and isn't now.
    pub away: Vec<String>,
    /// Those where one is mounted, as paths from the folder on.
    pub there: Vec<String>,
}

impl Plan {
    pub fn nothing(&self) -> bool {
        self.new + self.changed + self.gone == 0
    }

    fn line(&mut self, sign: &str, name: &str) {
        if self.lines.len() < LINES {
            self.lines.push(format!("{sign} {name}"));
        }
    }

    pub fn words(&self, gone: Gone) -> String {
        if self.nothing() {
            return if self.trouble.is_empty() { tr!("Everything is saved already.") } else { tr!("Everything that can be read is saved already.") };
        }
        let mut parts = vec![];
        if self.new > 0 && self.mixed {
            parts.push(trn!("{n} new or changed file", "{n} new or changed files", self.new));
        } else if self.new > 0 {
            parts.push(trn!("{n} new file", "{n} new files", self.new));
        }
        if self.changed > 0 {
            parts.push(trn!("{n} changed file", "{n} changed files", self.changed));
        }
        if self.gone > 0 {
            parts.push(match gone {
                Gone::Kept => {
                    trn!("{n} that is gone here and moves to the older versions", "{n} that are gone here and move to the older versions", self.gone)
                }
                _ => trn!("{n} that is gone here and gets deleted there too", "{n} that are gone here and get deleted there too", self.gone),
            });
        }
        tr!("{parts}. To copy: {size}.", parts = parts.join(", "), size = human(self.bytes))
    }

    /// One line of rsync's list: what happens, the size, the name.
    fn rsync(&mut self, line: &str) {
        let mut parts = line.splitn(3, '|');
        let (Some(what), Some(size), Some(name)) = (parts.next(), parts.next(), parts.next()) else {
            if let Some(n) = line.strip_prefix("Number of files: ") {
                let files = n.split_once("reg: ").map_or("", |(_, rest)| rest); // without it there are only folders
                self.all = files
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == ',')
                    .filter(char::is_ascii_digit)
                    .collect::<String>()
                    .parse()
                    .unwrap_or(0);
            } else if line.starts_with("rsync error: ") && !self.trouble.is_empty() {
                // the last line only says that there was something
            } else if line.starts_with("rsync") || line.starts_with("ssh") || line.contains("ermission denied") {
                self.trouble.push(line.into());
            }
            return;
        };
        let mut chars = what.chars();
        let (how, kind) = (chars.next().unwrap_or(' '), chars.next().unwrap_or(' '));
        if what.starts_with("*deleting") {
            if name.ends_with('/') {
                self.folders += 1;
            } else {
                self.gone += 1;
                self.line("-", name);
            }
        } else if kind != 'd' && matches!(how, '<' | '>' | 'c' | 'h') {
            if what.ends_with("+++") {
                self.new += 1;
                self.new_files += usize::from(kind == 'f');
                self.line("+", name);
            } else {
                self.changed += 1;
                self.line("~", name);
            }
            if kind == 'f' && how != 'h' {
                self.bytes += size.parse::<u64>().unwrap_or(0);
            }
        }
    }

    /// One line of rclone, which is JSON.
    fn rclone(&mut self, line: &str, moved: &mut Vec<String>) {
        let Ok(row) = serde_json::from_str::<Value>(line) else { return };
        if let Some(stats) = row.get("stats") {
            // it counts what it takes away as checked, too
            let checked = stats["totalChecks"].as_u64().unwrap_or(0) as usize;
            self.all = checked.saturating_sub(self.gone + self.changed) + self.new;
        }
        let name = row["object"].as_str().unwrap_or_default();
        match row["skipped"].as_str() {
            Some("move") => moved.push(name.into()), // makes room for a newer one
            Some("copy") => {
                self.bytes += row["size"].as_u64().unwrap_or(0);
                if let Some(at) = moved.iter().position(|m| m == name) {
                    moved.swap_remove(at);
                    self.changed += 1;
                    self.line("~", name);
                } else {
                    self.new += 1;
                    self.new_files += 1;
                    self.line("+", name);
                }
            }
            Some("delete" | "move into backup dir") => {
                self.gone += 1;
                self.line("-", name);
            }
            _ if row["level"] == "error" => {
                let says = row["msg"].as_str().unwrap_or_default();
                // these only say what follows from the others
                if self.trouble.is_empty() || !["Attempt ", "not deleting "].iter().any(|start| says.starts_with(start)) {
                    self.trouble.push(joined(name, says));
                }
            }
            _ => {}
        }
    }
}

fn joined(name: &str, says: &str) -> String {
    if name.is_empty() { says.into() } else { format!("{name}: {says}") }
}

/// Asks the tool what it would do. The error says why nothing can be said.
pub fn plan(pc: &Pc, b: &Backup, stopper: &Stopper) -> Result<Plan, String> {
    if let Some(why) = b.why_not(pc) {
        return Err(why);
    }
    let there = drives_now(&b.from, &b.inside, &files::mount_table(pc));
    let away: Vec<String> = b.inside.iter().filter(|place| !there.contains(place)).cloned().collect();
    let mut found = Plan { away: places(pc, b, &away), there, ..Plan::default() };
    let code = if let Place::Cloud(..) = b.to {
        let mut ask = |more: &[&str]| {
            let (mut new, mut moved) = (Plan { away: found.away.clone(), there: found.there.clone(), ..Plan::default() }, vec![]);
            let cmd = b.forward(pc, &[&["--dry-run", "--use-json-log", "--stats=1h", "-v", "--retries=1"], more].concat());
            let code = pc.stream_with(&cmd, &mut Counts(|line: &str| new.rclone(line, &mut moved)), None, stopper);
            found = new;
            code
        };
        if b.gone == Gone::Kept {
            ask(&[])
        } else {
            // only with such a folder it tells changed files from new ones, and not every storage can do that. Nothing is written
            let code = ask(&[&format!("--backup-dir={}", b.address(&b.day(pc)))]);
            if code == 0 || stopper.stopped() {
                code
            } else {
                let code = ask(&[]);
                found.mixed = true;
                code
            }
        }
    } else {
        let cmd = b.forward(pc, &["--dry-run", "--stats", "--out-format=%i|%l|%n%L"]);
        pc.stream_with(&cmd, &mut Counts(|line: &str| found.rsync(line)), None, stopper)
    };
    if stopper.stopped() {
        return Err(tr!("Stopped."));
    }
    // 23 and 24: some files couldn't be read, or were gone before it got to them. rclone says 1 for that, but it says it for the rest, too
    let some = if let Place::Cloud(..) = b.to { code == 1 && found.all > 0 && !found.trouble.is_empty() } else { matches!(code, 23 | 24) };
    if code == 0 || some {
        found.blind = b.sight(pc) == Sight::Size;
        // the first run onto a folder that somebody else has filled
        found.taken = !b.through && b.gone != Gone::Kept && (found.changed > 0 || found.mixed && b.is_there(pc));
        return Ok(found);
    }
    let why = found.trouble.first().cloned().unwrap_or_else(|| tr!("the tool ended with the code {code}", code));
    let hint = let_in(&b.to).filter(|_| code == NOT_IN);
    Err(hint.map_or(why.clone(), |hint| format!("{why}\n{hint}")))
}

impl Backup {
    /// Is there a folder with this name in the storage already, with something in it?
    fn is_there(&self, pc: &Pc) -> bool {
        let (code, out) = pc.run_for(60.0, ["rclone", "--ask-password=false", "lsf", "--max-depth=1", "--", &self.address(&self.leaf())]);
        code == 0 && !out.trim().is_empty()
    }
}

/// What helps when the other computer doesn't let this one in.
pub(crate) fn let_in(place: &Place) -> Option<String> {
    let Place::Computer(who, _) = place else { return None };
    Some(tr!(
        "The other computer has to let you in with a key, without a password. In a terminal, \"ssh-copy-id {who}\" sets that up, if you have a key, and \"ssh {who}\" shows whether it works.",
        who
    ))
}

/// What stands in the question before a run.
pub fn cautions(pc: &Pc, b: &Backup, plan: &Plan) -> Vec<String> {
    let mut all = vec![];
    if b.gone == Gone::Follows && plan.gone > 0 {
        all.push(tr!("What is deleted from the copy can't be brought back."));
    }
    if !b.clean && plan.gone > 0 {
        all.push(tr!("There is a folder with this name there already, with other files in it."));
    }
    if plan.taken {
        all.push(tr!("Files with the same names are there already. They are replaced and can't be brought back."));
    }
    if plan.going() > 0 && !plan.away.is_empty() {
        all.push(tr!("The drive that belongs into {places} isn't mounted, so its files only seem to be deleted.", places = plan.away.join(", ")));
    }
    if nothing_there(b, plan) {
        all.push(tr!("Nothing of this backup is there any more. Is the drive of the other computer connected?"));
    }
    if too_many(b, plan) {
        all.push(tr!("That is more than half of the backup. Look whether the folder is still what you think it is."));
    }
    if no_room(b, plan) {
        all.push(tr!("There isn't enough room for it there."));
    }
    if let Place::Folder(to) = &b.to
        && same_disk(&b.from, to)
    {
        all.push(same_disk_words());
    }
    if b.weak(pc) {
        all.push(tr!(
            "This drive can't hold links and the rights of files, so these are left out. Of two names that differ only in capital letters, it keeps one."
        ));
    }
    all.extend(gaps(plan));
    all
}

/// What this comparison can't see or save.
pub fn gaps(plan: &Plan) -> Vec<String> {
    let mut all = vec![];
    if plan.blind {
        all.push(tr!("This storage keeps no times, so a changed file that is as big as before isn't noticed."));
    }
    if !plan.trouble.is_empty() {
        all.push(trn!("{n} thing can't be read and won't be saved:", "{n} things can't be read and won't be saved:", plan.trouble.len()));
        all.extend(plan.trouble.iter().take(5).cloned());
    }
    all
}

/// Many drives and storages don't tell capital letters from small ones.
fn low(path: PathBuf) -> PathBuf {
    PathBuf::from(path.to_string_lossy().to_lowercase())
}

pub(crate) fn same_disk_words() -> String {
    tr!("The copy is on the same drive as the folder. If that drive breaks, both are gone.")
}

pub(crate) fn same_disk(from: &Path, to: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    from.metadata().is_ok_and(|a| to.metadata().is_ok_and(|b| a.dev() == b.dev()))
}

fn no_room(b: &Backup, plan: &Plan) -> bool {
    matches!(&b.to, Place::Folder(to) if files::room(to).is_ok_and(|room| room.free < plan.bytes))
}

/// More goes than what stays of the old backup. What is new in the folder doesn't make up for that: it can be another drive at the same place.
fn too_many(b: &Backup, plan: &Plan) -> bool {
    plan.gone > if b.gone == Gone::Follows { 0 } else { MANY } && plan.gone > plan.all.saturating_sub(plan.new)
}

/// The other computer doesn't say that its drive is missing. It has the empty folder then.
fn nothing_there(b: &Backup, plan: &Plan) -> bool {
    b.through && !plan.mixed && plan.all > 0 && plan.new_files == plan.all && !matches!(b.to, Place::Folder(_))
}

/// Why this doesn't run without somebody who looks at it first, if so.
fn waits(b: &Backup, plan: &Plan) -> Option<String> {
    if plan.going() > 0 && !plan.away.is_empty() {
        return Some(tr!(
            "The drive that belongs into {places} isn't mounted, so it waits for you. Its files would be taken out of the copy.",
            places = plan.away.join(", ")
        ));
    }
    if nothing_there(b, plan) {
        return Some(tr!("Nothing of this backup is there any more, so it waits for you. Is the drive of the other computer connected?"));
    }
    if !b.clean && plan.gone > 0 || plan.taken {
        return Some(tr!(
            "There is a folder with this name there already, with other files in it, so it waits for you. Start it on the page Backups if they may go."
        ));
    }
    if too_many(b, plan) {
        return Some(tr!("That is more than half of the backup, so it waits for you. Start it on the page Backups if that is right."));
    }
    no_room(b, plan).then(|| tr!("There isn't enough room for it there."))
}

// ---------- doing it ----------------------------------------------------------------------

fn see(b: &Backup, emit: &dyn Emit) -> &'static [&'static str] {
    match (&b.to, emit.draws()) {
        (Place::Cloud(..), true) => &["--progress"],
        // not the name of every file
        (Place::Cloud(..), false) => &["--stats=1h", "--stats-one-line", "--stats-log-level=NOTICE"],
        (_, true) => &["--no-inc-recursive", "--info=progress2,stats1"],
        (_, false) => &["--info=stats1"],
    }
}

/// What was heard in the output: for a file that can't be read here and for one that can't be written there, the tools end in the same way.
struct Ears {
    cloud: bool,
    unwritten: bool,
    /// rclone deleted as much as it may, and stopped there. It ends with 7 then, but also after other errors that end it.
    limit: bool,
}

impl Ears {
    fn hear(&mut self, line: &str) {
        static RSYNC: LazyLock<Regex> = LazyLock::new(|| {
            let pattern = r"^rsync: (?:\[\w+\] )?(?:recv_generator: )?(?:mkstemp|mkdir|write failed|rename|open) .*\((\d+)\)\s*$";
            Regex::new(pattern).expect("a good pattern")
        });
        // only about this file: a name or a size that the drive there can't have, or something else at its place
        const OF_ONE: [&str; 8] = ["17", "20", "21", "22", "27", "36", "39", "84"];
        const LIMIT: &str = "max-delete threshold reached";
        // the last one stands behind another error, which has a line of its own
        const READING: [&str; 6] = [
            "failed to open source object",
            "error reading source",
            "source file is being updated",
            "not deleting ",
            LIMIT,
            "not attempting retries",
        ];
        self.limit |= self.cloud && line.contains(LIMIT);
        self.unwritten |= if self.cloud {
            ["ERROR :", "Failed to sync"].iter().any(|word| line.contains(word)) && !READING.iter().any(|word| line.contains(word))
        } else {
            RSYNC.captures(line).is_some_and(|found| !OF_ONE.contains(&&found[1]))
        };
    }
}

/// Everything was saved, but more files were gone than may go without a question. limit: rclone has said so.
fn some_stay(b: &Backup, code: i32, limit: bool) -> bool {
    b.gone == Gone::Follows && if let Place::Cloud(..) = b.to { code == 7 && limit } else { code == 25 }
}

/// Did it work? Files that went away in the meantime don't count. gaps: the comparison couldn't read everything.
fn judge(b: &Backup, code: i32, limit: bool, gaps: bool, stopper: &Stopper) -> Ended {
    match (&b.to, code) {
        _ if stopper.stopped() => ended::STOPPED.into(),
        (_, 0) => ended::DONE.into(),
        (Place::Folder(_) | Place::Computer(..), 24) => ended::DONE.into(),
        _ if some_stay(b, code, limit) => {
            let words = tr!("More files are gone here than at the comparison, so some of them are still in the copy. Start it again to see them.");
            Ended::with(ended::PARTLY, words)
        }
        (Place::Folder(_) | Place::Computer(..), 23) => Ended::with(ended::PARTLY, tr!("Some files couldn't be saved. The output says which.")),
        (Place::Cloud(..), 1) if gaps => Ended::with(ended::PARTLY, tr!("Some files couldn't be saved. The output says which.")),
        _ => ended::FAILED.into(),
    }
}

/// plan: what the comparison before it has found, and what was asked about. most: no more than that is deleted for good, as nobody has seen more.
pub fn run(pc: &Pc, b: &Backup, plan: &Plan, most: Option<usize>, emit: &mut dyn Emit, stopper: &Stopper) -> Ended {
    run_one(pc, b, plan, most, emit, stopper).0
}

/// The same, and whether every file was saved. That is so, too, when only some that are gone here are still in the copy.
fn run_one(pc: &Pc, b: &Backup, plan: &Plan, most: Option<usize>, emit: &mut dyn Emit, stopper: &Stopper) -> (Ended, bool) {
    if let Some(why) = b.why_not(pc) {
        emit.line(&why);
        return (ended::FAILED.into(), false);
    }
    let now = drives_now(&b.from, &[&b.inside[..], &plan.there].concat(), &files::mount_table(pc));
    let lost: Vec<String> = plan.there.iter().filter(|place| !now.contains(place)).cloned().collect();
    if !lost.is_empty() {
        let places = places(pc, b, &lost).join(", ");
        emit.line(&tr!(
            "The drive that belongs into {places} isn't mounted any more, so nothing was copied. Start it again when it is there.",
            places
        ));
        return (ended::FAILED.into(), false);
    }
    let most = most.filter(|_| b.gone == Gone::Follows).map(|n| format!("--max-delete={n}"));
    let more: Vec<&str> = see(b, emit).iter().copied().chain(most.as_deref()).collect();
    let mut ears = Ears { cloud: matches!(b.to, Place::Cloud(..)), unwritten: false, limit: false };
    let code = pc.stream_with(&b.forward(pc, &more), &mut Along::new(emit, |line| ears.hear(line)), None, stopper);
    let (unwritten, limit) = (ears.unwritten, ears.limit);
    let mut end = judge(b, code, limit, !plan.trouble.is_empty(), stopper);
    if end.code == ended::PARTLY && unwritten {
        end = Ended::with(ended::FAILED, tr!("Files couldn't be written there. The output says why."));
    }
    if end.code != ended::STOPPED
        && let Some(why) = b.absent(pc)
    {
        emit.line(&why); // it went away in the meantime
        end = ended::FAILED.into();
    }
    if let Some(hint) = let_in(&b.to).filter(|_| code == NOT_IN) {
        emit.line(&hint);
    }
    let through = matches!(end.code, ended::DONE | ended::PARTLY);
    let worked = end.code == ended::DONE || through && some_stay(b, code, limit);
    note_end(pc, &b.id, worked, through, plan.gone > 0, &plan.there);
    (end, worked)
}

/// How much of each backup would be deleted for good, by its id: what somebody has seen before the "yes".
pub type Seen = HashMap<String, usize>;

impl Plan {
    /// Files and folders that would be taken out of the copy.
    pub fn going(&self) -> usize {
        self.gone + self.folders
    }
}

/// So long can a backup wait for its drive before it is worth a word.
const LONG: f64 = 30.0 * 86400.0;

/// How a run of all of them went.
#[derive(Default)]
pub(crate) struct Sum {
    pub done: usize,
    pub partly: usize,
    pub failed: usize,
    /// They wait for the user.
    pub asks: usize,
    later: usize,
    old: Vec<String>,
}

impl Sum {
    /// The place of this one isn't there now. good: when it last went well.
    pub(crate) fn waits(&mut self, pc: &Pc, name: &str, good: Option<f64>) {
        self.later += 1;
        if good.is_none_or(|good| pc.now() - good > LONG) {
            self.old.push(name.into());
        }
    }

    pub(crate) fn end(self) -> Ended {
        let Sum { done, partly, failed, asks, later, old } = self;
        let mut words = vec![trn!("{n} backup is up to date", "{n} backups are up to date", done)];
        if partly > 0 {
            words.push(trn!("{n} lacks some files, and the output says why", "{n} lack some files, and the output says why", partly));
        }
        if failed > 0 {
            words.push(trn!("{n} didn't work", "{n} didn't work", failed));
        }
        if asks > 0 {
            words.push(trn!("{n} needs you", "{n} need you", asks));
        }
        if later > 0 {
            words.push(trn!("{n} waits for its drive", "{n} wait for their drives", later));
        }
        if !old.is_empty() {
            words.push(tr!("not made for more than 30 days: {names}", names = old.join(", ")));
        }
        let code = match () {
            () if failed > 0 => ended::FAILED,
            () if partly > 0 || asks > 0 || !old.is_empty() || done == 0 && later > 0 => ended::HELD,
            () => ended::DONE,
        };
        Ended::with(code, words.join(", "))
    }
}

/// All of them. What can't run now is only said. seen: what stood in the question, if there was one.
pub fn run_all(pc: &Pc, seen: Option<&Seen>, emit: &mut dyn Emit, stopper: &Stopper) -> Ended {
    let all = match load(pc) {
        Ok(all) => all,
        Err(why) => return Ended::with(ended::FAILED, why),
    };
    let mut sum = Sum::default();
    for b in &all {
        if stopper.stopped() {
            return ended::STOPPED.into();
        }
        emit.line(&format!("{}: {} > {}", b.name, crate::cleanup::shown(pc, &b.from), b.place(pc)));
        if let Some(why) = b.absent(pc) {
            emit.line(&why);
            sum.waits(pc, &b.name, b.good);
            continue;
        }
        let most = seen.map(|seen| seen.get(&b.id).copied());
        if most == Some(None) {
            emit.line(&tr!("It couldn't be compared before the question, so it waits for you."));
            sum.asks += 1;
            continue;
        }
        let most = most.flatten();
        match plan(pc, b, stopper) {
            Err(why) => {
                emit.line(&why);
                sum.failed += 1;
            }
            Ok(plan) => {
                emit.line(&plan.words(b.gone));
                if let Some(why) = waits(b, &plan) {
                    emit.line(&why);
                    sum.asks += 1;
                    continue;
                }
                // nobody was asked: some files always go in the meantime, but not a whole drive of them
                let most = most.or(Some(plan.going() + MANY));
                let (end, whole) = run_one(pc, b, &plan, most, emit, stopper);
                if let Some(words) = &end.words {
                    emit.line(words);
                }
                match end.code {
                    _ if whole => sum.done += 1,
                    ended::PARTLY => sum.partly += 1,
                    _ => sum.failed += 1,
                }
            }
        }
    }
    if stopper.stopped() {
        return ended::STOPPED.into();
    }
    sum.end()
}

/// What `run_all` would do, for the question before it.
pub fn look_at_all(pc: &Pc, seen: &mut Seen, emit: &mut dyn Emit, stopper: &Stopper) -> Ended {
    let all = match load(pc) {
        Ok(all) => all,
        Err(why) => return Ended::with(ended::FAILED, why),
    };
    for b in &all {
        if stopper.stopped() {
            return ended::STOPPED.into();
        }
        emit.line(&format!("{}: {} > {}", b.name, crate::cleanup::shown(pc, &b.from), b.place(pc)));
        let said = match b.absent(pc).map_or_else(|| plan(pc, b, stopper), Err) {
            Err(why) => vec![why],
            Ok(plan) => {
                seen.insert(b.id.clone(), plan.going());
                match waits(b, &plan) {
                    Some(why) => vec![plan.words(b.gone), why],
                    None => [vec![plan.words(b.gone)], cautions(pc, b, &plan)].concat(),
                }
            }
        };
        said.iter().flat_map(|text| text.lines()).for_each(|line| emit.line(&format!("  {line}")));
    }
    ended::DONE.into()
}

/// What the step takes away without a question, for whoever puts it on a schedule or into a profile.
pub fn risk(pc: &Pc) -> Option<String> {
    let all = load(pc).ok()?;
    let names: Vec<&str> = all.iter().filter(|b| b.gone == Gone::Follows).map(|b| b.name.as_str()).collect();
    (!names.is_empty()).then(|| {
        tr!(
            "What you change or delete here is replaced or deleted in the copy too, for good and without a question: {names}.",
            names = names.join(", ")
        )
    })
}

/// All of them as one step, for the schedule and for profiles. None: there are none.
pub fn step(pc: &Pc) -> Option<Fix> {
    step_after(pc, None)
}

/// The same after a question that said what would happen to each.
pub fn step_after(pc: &Pc, seen: Option<Seen>) -> Option<Fix> {
    let names = match load(pc) {
        Ok(all) if all.is_empty() => return None,
        Ok(all) => all.iter().map(|b| b.name.as_str()).collect::<Vec<_>>().join(", "),
        Err(why) => why, // said again when it runs
    };
    let title = tr!("Make your backups");
    let stopper = Stopper::default();
    let stop = Some(stopper.clone());
    let note = tr!("All of the page Backups whose drive is connected: {names}", names) + &risk(pc).map_or(String::new(), |risk| format!(". {risk}"));
    let work: Job = std::sync::Arc::new(move |pc, emit| run_all(pc, seen.as_ref(), emit, &stopper));
    Some(Fix { stop, ..Fix::own(STEP, title, note, work) })
}

// ---------- the way back ------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Back {
    /// Into a new folder, so nothing here is touched.
    Beside,
    /// Only what isn't there any more.
    Missing,
    /// Everything as it is in the copy. What is replaced goes into a new folder.
    Replace,
}

/// A new folder in the home folder for what comes back, or for what is replaced by it.
pub fn new_folder(pc: &Pc, b: &Backup, how: Back) -> PathBuf {
    let (name, day) = (b.leaf(), date(pc.now(), "%Y-%m-%d %H.%M.%S"));
    pc.home.join(if how == Back::Replace { format!("{name}, replaced {day}") } else { format!("{name}, restored {day}") })
}

/// Why this can't be brought back now, if so.
pub fn why_not_back(pc: &Pc, b: &Backup, how: Back) -> Option<String> {
    if let Some(why) = b.absent(pc) {
        return Some(why);
    }
    if let Place::Folder(to) = &b.to
        && !to.join(b.leaf()).is_dir()
    {
        return Some(tr!("There is no copy yet."));
    }
    if how != Back::Replace {
        return None;
    }
    if matches!(b.to, Place::Cloud(..)) && real_path(&pc.home).starts_with(real_path(&b.from)) {
        return Some(tr!("rclone can't do this for the whole home folder. Bring it back into a new folder, and move what you need."));
    }
    match keep::guard(pc) {
        Err(e) => Some(e.to_string()),
        Ok(guard) => {
            guard.near(&b.from).then(|| tr!("Something in this folder is on your never-touch list. Bring it back into a new folder instead."))
        }
    }
}

/// new: from `new_folder`, the one that the question has named.
pub fn restore(pc: &Pc, b: &Backup, how: Back, new: &Path, emit: &mut dyn Emit, stopper: &Stopper) -> Ended {
    if let Some(why) = why_not_back(pc, b, how) {
        emit.line(&why);
        return ended::FAILED.into();
    }
    let to = if how == Back::Beside { new } else { &b.from };
    if let Err(e) = std::fs::create_dir_all(to) {
        emit.line(&text::reason(&e));
        return ended::FAILED.into();
    }
    let cloud = matches!(b.to, Place::Cloud(..));
    let mut cmd = b.tool(pc, if cloud { &["copy"] } else { &[] });
    match how {
        Back::Beside => {}
        Back::Missing => cmd.push("--ignore-existing".into()),
        Back::Replace => {
            cmd.push(format!("--backup-dir={}", new.to_string_lossy()));
            if !cloud {
                cmd.push("--backup".into());
            }
        }
    }
    cmd.extend(see(b, emit).iter().map(|w| w.to_string()));
    let slash = if cloud { "" } else { "/" };
    cmd.extend(["--".into(), b.address(&b.leaf()) + slash, to.to_string_lossy().into_owned() + slash]);
    let code = pc.stream_with(&cmd, emit, None, stopper);
    let mut end = judge(b, code, false, false, stopper);
    if end.code == ended::PARTLY {
        end = Ended::with(ended::PARTLY, tr!("Not everything could be brought back. The output says what."));
    }
    if how == Back::Beside && std::fs::remove_dir(new).is_ok() {
        // it is still empty
        return Ended::with(if end.code == ended::STOPPED { end.code } else { ended::FAILED }, tr!("Nothing came back. The output says why."));
    }
    if end.code == ended::DONE {
        emit.line(&tr!("It is in {path} now.", path = crate::cleanup::shown(pc, to)));
    }
    if how == Back::Replace && new.exists() {
        emit.line(&tr!("What was replaced is in {path}.", path = crate::cleanup::shown(pc, new)));
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;

    fn backup(pc: &Pc, to: Place) -> Backup {
        let from = pc.home.join("Documents");
        Backup {
            id: "1".into(),
            name: "Papers".into(),
            from,
            to,
            gone: Gone::Kept,
            skip: vec![],
            no_caches: true,
            last: None,
            good: None,
            marked: false,
            through: false,
            clean: false,
            inside: vec![],
        }
    }

    /// A folder with something in it, and one for the copies.
    fn ready(home: &Home) -> (Backup, PathBuf) {
        home.put("Documents/a", "1");
        let drive = home.pc.home.join("drive");
        std::fs::create_dir_all(&drive).unwrap();
        (backup(&home.pc, Place::Folder(drive.clone())), drive)
    }

    fn words(cmd: &[OsString]) -> Vec<String> {
        cmd.iter().map(|w| w.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn they_are_remembered() {
        let home = Home::new();
        let (one, _) = ready(&home);
        let two = Backup {
            id: "2".into(),
            gone: Gone::Follows,
            last: Some(Last { at: 5.0, worked: false, partly: true }),
            ..backup(&home.pc, Place::Computer("me@nas".into(), "/b".into()))
        };
        let three =
            Backup { id: "3".into(), skip: vec!["*.iso".into()], good: Some(7.0), ..backup(&home.pc, Place::Cloud("drive".into(), "pc".into())) };
        for b in [&one, &two, &three] {
            put(&home.pc, b.clone()).unwrap();
        }
        assert_eq!(load(&home.pc).unwrap(), [one.clone(), two.clone(), three.clone()]);
        put(&home.pc, Backup { name: "New".into(), ..two.clone() }).unwrap();
        forget(&home.pc, "1").unwrap();
        note_end(&home.pc, "3", false, false, false, &[]);
        let all = load(&home.pc).unwrap();
        assert_eq!((all[0].name.as_str(), all[1].good, all[1].last.as_ref().unwrap().worked), ("New", Some(7.0), false));
        std::fs::write(file(&home.pc), "[{}]").unwrap();
        assert!(load(&home.pc).unwrap_err().contains("damaged") && put(&home.pc, one).is_err());
    }

    #[test]
    fn what_can_not_be() {
        let home = Home::new();
        let (good, drive) = ready(&home);
        let pc = &home.pc;
        assert_eq!(good.problem(&[], None), None);
        let docs = pc.home.join("Documents");
        std::fs::create_dir_all(docs.join("in")).unwrap();
        std::os::unix::fs::symlink(docs.join("in"), pc.home.join("link")).unwrap();
        let to = |to: Place| Backup { to, ..good.clone() }.problem(&[], None);
        for place in [docs.clone(), docs.join("in"), pc.home.join("link"), pc.home.clone()] {
            assert!(to(Place::Folder(place.clone())).is_some_and(|why| why.contains("inside")), "{place:?}");
        }
        for who in ["-oProxyCommand=x", "a b", "me@", "@nas", "me@-x", ""] {
            assert!(to(Place::Computer(who.into(), "x".into())).is_some(), "{who}");
        }
        assert_eq!(to(Place::Computer("me@nas.local".into(), "backup".into())), None);
        assert!(to(Place::Cloud("-x".into(), "x".into())).is_some() && to(Place::Cloud("x".into(), " ".into())).is_some());
        assert!(Backup { from: "/".into(), ..good.clone() }.problem(&[], None).is_some());
        let other = Backup { id: "2".into(), name: "Other".into(), from: "/srv/Documents".into(), ..good.clone() };
        assert!(other.problem(std::slice::from_ref(&good), None).is_some_and(|why| why.contains("Papers")), "both would be in the same folder");
        assert_eq!(Backup { to: Place::Folder(drive.join("x")), ..other }.problem(&[good], None), None);
    }

    #[test]
    fn a_missing_drive_never_empties_anything() {
        let home = Home::new();
        let (b, drive) = ready(&home);
        let pc = home.pc.clone().programs(&[("rsync", 0, "")]);
        assert_eq!(b.why_not(&pc), None);
        // a file that can't be read doesn't change that it is the right drive
        put(&pc, b.clone()).unwrap();
        let some = home.pc.clone().programs(&[("rsync", 23, "")]);
        assert_eq!(run(&some, &b, &Plan::default(), None, &mut vec![], &Stopper::default()).code, ended::PARTLY);
        let b = load(&pc).unwrap().remove(0);
        assert_eq!((b.marked, b.through, b.clean, b.good.is_some()), (true, true, false, true), "nothing was taken away yet");
        let asked = Plan { gone: 1, ..Plan::default() };
        assert_eq!(run(&some, &b, &asked, None, &mut vec![], &Stopper::default()).code, ended::PARTLY);
        assert!(load(&pc).unwrap()[0].clean, "somebody said that they may go");
        assert_eq!(b.why_not(&pc), None, "the mark is there");
        std::fs::remove_file(drive.join(MARK)).unwrap();
        assert!(b.why_not(&pc).unwrap().contains("connected"), "the empty folder below a drive that isn't mounted");
        std::fs::remove_dir(&drive).unwrap();
        assert!(b.why_not(&pc).unwrap().contains("connected"));
        std::fs::create_dir(&drive).unwrap();
        std::fs::remove_file(pc.home.join("Documents/a")).unwrap();
        assert!(Backup { through: false, ..b }.why_not(&pc).unwrap().contains("is empty"));
    }

    /// The folder of a drive is there without the drive, too.
    #[test]
    fn the_drive_is_known_before_the_first_run() {
        let home = Home::new();
        let (b, drive) = ready(&home);
        let pc = home.pc.clone().programs(&[("rsync", 0, "")]);
        add(&pc, b).unwrap();
        let b = load(&pc).unwrap().remove(0);
        assert!(b.marked && !b.through && drive.join(MARK).exists() && b.why_not(&pc).is_none());
        std::fs::remove_file(drive.join(MARK)).unwrap();
        assert!(b.why_not(&pc).unwrap().contains("connected"));
        let end = run_all(&pc, None, &mut vec![], &Stopper::default());
        assert_eq!((end.code, drive.join(MARK).exists(), drive.join("Documents").exists()), (ended::HELD, false, false));
        // a place that holds no mark is taken as it is
        std::fs::remove_dir_all(&drive).unwrap();
        home.put("drive", "a file");
        assert!(!mark(&b));
    }

    #[test]
    fn no_copy_is_in_another_one() {
        let home = Home::new();
        let (papers, drive) = ready(&home);
        let pictures =
            |to: PathBuf| Backup { id: "2".into(), name: "Pictures".into(), from: "/srv/Pictures".into(), to: Place::Folder(to), ..papers.clone() };
        for to in [drive.join("Documents"), drive.join("documents/old"), drive.join("Documents, older versions")] {
            let why = pictures(to.clone()).problem(std::slice::from_ref(&papers), None);
            assert!(why.is_some_and(|why| why.contains("Papers")), "{to:?}");
        }
        assert_eq!(pictures(drive.clone()).problem(std::slice::from_ref(&papers), None), None);
        assert_eq!(pictures(drive.join("Documents 2")).problem(std::slice::from_ref(&papers), None), None);
        // the copies of game saves would go with the next run, too
        let of_games = |folder: &str| drive.join(folder).join("Tux Crew game saves");
        let takes = |name: &str| papers.takes(&Place::Folder(of_games(name)));
        assert!(takes("Documents") && takes("documents/deep") && !takes(""));
        assert!(papers.problem(&[], Some(&of_games("Documents"))).is_some_and(|why| why.contains("game saves")));
        assert_eq!(papers.problem(&[], Some(&of_games("Documents 2"))), None);
        // the other way round
        let below = Backup { to: Place::Folder(drive.join("Pictures/x")), ..papers.clone() };
        assert!(pictures(drive.clone()).problem(&[below], None).is_some());
        let far = |id: &str, from: &str, folder: &str| Backup {
            id: id.into(),
            name: id.into(),
            from: from.into(),
            to: Place::Computer("me@nas".into(), folder.into()),
            ..papers.clone()
        };
        assert!(far("a", "/x/Pictures", "~/b/Documents").problem(&[far("b", "/x/Documents", "b/")], None).is_some());
        assert_eq!(far("a", "/x/Pictures", "b").problem(&[far("b", "/x/Documents", "b")], None), None);
    }

    #[test]
    fn the_commands() {
        let home = Home::new();
        let (b, _) = ready(&home);
        let table = home.pc.path("/proc/self/mountinfo");
        std::fs::create_dir_all(table.parent().unwrap()).unwrap();
        std::fs::write(table, "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n").unwrap();
        let pc = home.pc.clone().at(crate::text::moment(2026, 12, 25, 14, 30, 5));
        let has = |cmd: &[String], word: &str| cmd.iter().any(|w| w == word);
        let cmd = words(&b.forward(&pc, &[]));
        assert!(has(&cmd, "--backup-dir=../Documents, older versions/2026-12-25 14.30.05") && has(&cmd, "--delete"), "{cmd:?}");
        assert!(cmd[cmd.len() - 2].ends_with("Documents/") && cmd[cmd.len() - 1].ends_with("drive/Documents/"), "{cmd:?}");
        let cmd = words(&Backup { gone: Gone::Stays, ..b.clone() }.forward(&pc, &[]));
        assert!(!has(&cmd, "--delete") && !cmd.iter().any(|w| w.starts_with("--backup")));
        let whole = Backup {
            from: pc.home.clone(),
            skip: vec!["*.iso".into(), "Games/big/".into(), "a{b}".into()],
            to: Place::Cloud("c".into(), "/pc/".into()),
            ..b.clone()
        };
        let cmd = words(&whole.forward(&pc, &[]));
        for word in
            ["sync", "--exclude=*.iso", "--exclude=/Games/big/**", "--exclude=a\\{b\\}", "--exclude=/.cache", "--exclude=/.local/share/Trash/**"]
        {
            assert!(has(&cmd, word), "{word} in {cmd:?}");
        }
        assert!(cmd.last().unwrap().starts_with("c:/pc/"));
        let far = Backup { to: Place::Computer("me@nas".into(), "~/b".into()), ..b };
        assert_eq!(words(&far.forward(&pc, &[])).last().unwrap(), "me@nas:b/Documents/");
    }

    #[test]
    fn what_comes_from_elsewhere_stays_out() {
        let row = |place: &str, kind: &str| Mount {
            disk: String::new(),
            root: "/".into(),
            place: place.into(),
            kind: kind.into(),
            source: "x".into(),
            options: String::new(),
            read_only: false,
        };
        let table = [row("/", "ext4"), row("/h/games", "btrfs"), row("/h/cloud", "fuse.rclone"), row("/h/nas", "nfs4"), row("/x", "fuse.sshfs")];
        assert_eq!(elsewhere(Path::new("/h"), &table), ["/cloud", "/nas"]);
        // a path isn't a pattern
        assert_eq!(literal("/cloud [work]", false), "/cloud \\[work\\]");
        assert_eq!((literal("/a\\b", false), literal("/a\\b", true)), ("/a\\b".into(), "/a\\\\b".into()));
        assert_eq!(skipped(" *.iso, node_modules ,,Games/big/").unwrap(), ["*.iso", "node_modules", "Games/big/"]);
        for word in ["!", "- x", "/", "**", "a\nb"] {
            assert!(skipped(word).is_err(), "{word}");
        }
    }

    #[test]
    fn what_would_happen() {
        let mut found = Plan::default();
        for line in [
            ".d..t......|100|./",
            "*deleting  |0|d/é x",
            "*deleting  |0|old/",
            ">f.st......|8|a|b",
            "cLc.t......|1|l -> d",
            "<f+++++++++|2000|d/c",
            "cd+++++++++|0|n/",
            "Number of files: 1,205 (reg: 1,002, dir: 2, link: 1)",
            "rsync: [sender] opendir \"/x\" failed: Permission denied (13)",
            "rsync error: some files/attrs were not transferred (see previous errors) (code 23) at main.c(1338) [sender=3.2.7]",
        ] {
            found.rsync(line);
        }
        assert_eq!((found.new, found.changed, found.gone, found.bytes, found.all, found.trouble.len()), (1, 2, 1, 2008, 1002, 1));
        assert_eq!(found.lines, ["- d/é x", "~ a|b", "~ l -> d", "+ d/c"]);
        found.rsync("Number of files: 9 (dir: 9)");
        assert_eq!(found.all, 0, "folders aren't files");
        // as rclone 1.60 says it, for a folder with 3 files: it counts one that is the same, one that has changed and the four that go
        let (mut found, mut moved) = (Plan::default(), vec![]);
        let goes = ["3", "4", "5", "6"].map(|name| ("move into backup dir", name));
        for (what, name) in [("copy", "new"), ("move", "2"), ("copy", "2")].into_iter().chain(goes) {
            found.rclone(&json!({"skipped": what, "object": name, "size": 3}).to_string(), &mut moved);
        }
        found.rclone(r#"{"level":"warning","stats":{"checks":7,"deletes":4,"renames":1,"totalChecks":7,"totalTransfers":2}}"#, &mut moved);
        assert_eq!((found.new, found.changed, found.gone, found.bytes, found.all), (1, 1, 4, 6, 3));
        for says in ["failed to open directory", "not deleting files as there were IO errors", "Attempt 1/1 failed with 2 errors and: x"] {
            found.rclone(&json!({"level": "error", "msg": says}).to_string(), &mut moved);
        }
        assert_eq!(found.trouble, ["failed to open directory"]);
    }

    /// As many new files as old ones that go: that is another folder at the same place.
    #[test]
    fn new_files_dont_make_up_for_the_old_ones() {
        let home = Home::new();
        let (b, _) = ready(&home);
        let lost = Backup { gone: Gone::Follows, clean: true, through: true, ..b.clone() };
        let plan = |gone, all, new| Plan { gone, all, new, ..Plan::default() };
        for (gone, all, new, many) in [(10, 12, 12, true), (600, 700, 300, true), (3, 10, 4, false), (400, 0, 0, true), (0, 5, 5, false)] {
            assert_eq!(too_many(&lost, &plan(gone, all, new)), many, "{gone} of {all}, {new} new");
            assert_eq!(waits(&lost, &plan(gone, all, new)).is_some(), many);
        }
        let kept = Backup { clean: true, ..b };
        assert!(too_many(&kept, &plan(200, 300, 300)) && !too_many(&kept, &plan(90, 300, 300)));
    }

    fn mounted(home: &Home, rows: &[(&Path, &str)]) {
        let row = |(place, kind): &(&Path, &str)| format!("30 20 8:17 / {} rw - {kind} /dev/sdb1 rw\n", place.display());
        home.pc.put("/proc/self/mountinfo", "20 1 8:1 / / rw - ext4 /dev/sda1 rw\n".to_string() + &rows.iter().map(row).collect::<String>());
    }

    /// Its files are gone from the folder then, and nobody has deleted them.
    #[test]
    fn a_drive_inside_the_folder_that_is_not_mounted() {
        let home = Home::new();
        let (b, drive) = ready(&home);
        std::fs::write(drive.join(MARK), "x").unwrap();
        let videos = home.pc.home.join("Documents/Videos");
        let others = [home.pc.home.join("Documents/cloud"), home.pc.home.join("Documents/ram"), home.pc.home.join("Other")];
        let rest = [(others[0].as_path(), "fuse.rclone"), (others[1].as_path(), "tmpfs"), (others[2].as_path(), "ext4")];
        mounted(&home, &[&[(videos.as_path(), "ext4")][..], &rest].concat());
        put(&home.pc, Backup { gone: Gone::Follows, marked: true, through: true, clean: true, ..b }).unwrap();
        let pc = home.pc.clone().answers(|cmd| {
            let gone = "*deleting  |0|Videos/a\n*deleting  |0|Videos/b\nNumber of files: 90 (reg: 80, dir: 10)\n";
            (cmd[0] == "rsync").then(|| (0, if cmd.contains(&"--dry-run") { gone } else { "copied" }.into()))
        });
        let go = |said: &mut Vec<String>| run_all(&pc, None, said, &Stopper::default());
        assert_eq!(go(&mut vec![]).code, ended::DONE);
        assert_eq!(load(&pc).unwrap()[0].inside, ["/Videos"]);
        mounted(&home, &rest);
        let mut said = vec![];
        let end = go(&mut said);
        assert_eq!((end.code, end.words.unwrap().as_str()), (ended::HELD, "0 backups are up to date, 1 needs you"));
        assert!(!said.contains(&"copied".into()) && said.iter().any(|l| l.contains("Documents/Videos isn't mounted")), "{said:?}");
        // whoever says that they may go doesn't get asked again
        let b = load(&pc).unwrap().remove(0);
        let found = plan(&pc, &b, &Stopper::default()).unwrap();
        assert!(cautions(&pc, &b, &found).iter().any(|c| c.contains("only seem to be deleted")));
        assert_eq!(run(&pc, &b, &found, None, &mut vec![], &Stopper::default()).code, ended::DONE);
        assert_eq!(go(&mut vec![]).code, ended::DONE);
        // when a folder can't be read, rsync takes nothing away, and then nobody has said anything about the drive
        put(&home.pc, b).unwrap();
        let blind = home.pc.clone().programs(&[("rsync", 23, "rsync: [sender] opendir \"/x\" failed: Permission denied (13)\n")]);
        assert_eq!(run_all(&blind, None, &mut vec![], &Stopper::default()).code, ended::HELD);
        assert_eq!(load(&pc).unwrap()[0].inside, ["/Videos"]);
        let b = load(&pc).unwrap().remove(0);
        note_same(&pc, &b, &plan(&blind, &b, &Stopper::default()).unwrap());
        assert_eq!(load(&pc).unwrap()[0].inside, ["/Videos"]);
        assert_eq!(go(&mut vec![]).code, ended::HELD);
    }

    /// When it goes away while the backup runs, the next one still knows that it belongs there.
    #[test]
    fn a_drive_inside_the_folder_that_goes_away_during_a_run() {
        let home = Home::new();
        let (b, drive) = ready(&home);
        std::fs::write(drive.join(MARK), "x").unwrap();
        let videos = home.pc.home.join("Documents/Videos");
        let (there, table) = ([(videos.as_path(), "ext4")], home.pc.clone());
        let at_rest = move || table.put("/proc/self/mountinfo", "20 1 8:1 / / rw - ext4 /dev/sda1 rw\n");
        let whole = Backup { gone: Gone::Follows, marked: true, through: true, clean: true, inside: vec!["/Videos".into()], ..b };
        let list = |dry: bool| {
            let gone = "*deleting  |0|Videos/a\n*deleting  |0|Videos/b\nNumber of files: 90 (reg: 80, dir: 10)\n";
            Some((0, if dry { gone } else { "copied" }.to_string()))
        };
        // while rsync works
        put(&home.pc, whole.clone()).unwrap();
        mounted(&home, &there);
        let gone = at_rest.clone();
        let pc = home.pc.clone().answers(move |cmd| {
            let dry = cmd.contains(&"--dry-run");
            if cmd.contains(&"--info=stats1") {
                gone();
            }
            (cmd[0] == "rsync").then(|| list(dry)).flatten()
        });
        assert_eq!(run_all(&pc, None, &mut vec![], &Stopper::default()).code, ended::DONE);
        assert_eq!(load(&pc).unwrap()[0].inside, ["/Videos"]);
        assert_eq!(run_all(&pc, None, &mut vec![], &Stopper::default()).code, ended::HELD);
        // between the comparison and the copying
        mounted(&home, &there);
        let gone = at_rest.clone();
        let pc = home.pc.clone().answers(move |cmd| {
            let dry = cmd.contains(&"--dry-run");
            if dry {
                gone();
            }
            (cmd[0] == "rsync").then(|| list(dry)).flatten()
        });
        let mut said = vec![];
        assert_eq!(run_all(&pc, None, &mut said, &Stopper::default()).code, ended::FAILED);
        assert!(!said.contains(&"copied".into()) && said.iter().any(|l| l.contains("Documents/Videos isn't mounted any more")), "{said:?}");
        // one that systemd only mounts when somebody needs it
        put(&home.pc, whole.clone()).unwrap();
        mounted(&home, &[(videos.as_path(), "autofs")]);
        let pc = home.pc.clone().answers(move |cmd| (cmd[0] == "rsync").then(|| list(cmd.contains(&"--dry-run"))).flatten());
        assert_eq!(run_all(&pc, None, &mut vec![], &Stopper::default()).code, ended::DONE);
        assert_eq!(load(&pc).unwrap()[0].inside, ["/Videos"]);
        // the same when it went to rest after the first comparison
        let new = Backup { inside: vec![], ..whole };
        put(&home.pc, new.clone()).unwrap();
        let seen = Plan { there: vec!["/Videos".into()], ..Plan::default() };
        assert_eq!(run(&pc, &new, &seen, None, &mut vec![], &Stopper::default()).code, ended::DONE);
        assert_eq!(load(&pc).unwrap()[0].inside, ["/Videos"]);
    }

    #[test]
    fn some_files_that_can_not_be_read() {
        let home = Home::new();
        let (b, _) = ready(&home);
        put(&home.pc, b).unwrap();
        let mut said = vec![];
        let end = run_all(&home.pc.clone().programs(&[("rsync", 23, "")]), None, &mut said, &Stopper::default());
        let words = "0 backups are up to date, 1 lacks some files, and the output says why";
        assert_eq!((end.code, end.words.unwrap().as_str()), (ended::HELD, words));
        assert_eq!(said.last().unwrap(), "Some files couldn't be saved. The output says which.");
    }

    /// The tool ends in the same way when it can't write anything there. That is no backup.
    #[test]
    fn a_place_that_can_not_be_written() {
        let home = Home::new();
        let (b, _) = ready(&home);
        let cloud = Backup { to: Place::Cloud("drive".into(), "pc".into()), ..b.clone() };
        let once = |b: &Backup, code: i32, line: &str| {
            put(&home.pc, Backup { good: Some(7.0), marked: true, through: true, ..b.clone() }).unwrap();
            let line = format!("{line}\n");
            let pc = home.pc.clone().answers(move |cmd| ["rsync", "rclone"].contains(&cmd[0]).then(|| (code, line.clone())));
            let plan = Plan { trouble: vec!["x: no".into()], ..Plan::default() };
            let end = run(&pc, b, &plan, None, &mut vec![], &Stopper::default());
            (end.code, load(&home.pc).unwrap()[0].good != Some(7.0))
        };
        for line in [
            "rsync: [receiver] mkstemp \"/media/usb/Documents/.a.Xy12ab\" failed: Read-only file system (30)",
            "rsync: mkstemp \"/b/Documents/.a.Xy12ab\" failed: Permission denied (13)",
            "rsync: [generator] recv_generator: mkdir \"/b/Documents/new\" failed: Permission denied (13)",
            "rsync: [receiver] write failed on \"/b/Documents/a\": No space left on device (28)",
            "rsync: [receiver] mkstemp \"/b/Documents/.a.Xy12ab\" failed: Operation not permitted (1)",
            "rsync: [receiver] mkstemp \"/b/Documents/.a.Xy12ab\" failed: Structure needs cleaning (117)",
        ] {
            assert_eq!(once(&b, 23, line), (ended::FAILED, false), "{line}");
        }
        for line in [
            "rsync: [sender] send_files failed to open \"/home/alex/Documents/a\": Permission denied (13)",
            "rsync: [sender] opendir \"/home/alex/Documents/db\" failed: Permission denied (13)",
            "rsync: [receiver] mkstemp \"/media/usb/Documents/.a:b.Xy12ab\" failed: Invalid argument (22)",
            "rsync: [generator] chown \"/b/Documents/a\" failed: Operation not permitted (1)",
        ] {
            assert_eq!(once(&b, 23, line), (ended::PARTLY, true), "{line}");
        }
        for line in [
            "2026/12/30 05:00:00 ERROR : a: Failed to copy: googleapi: Error 403: The user's Drive storage quota has been exceeded.",
            "2026/12/30 05:00:00 NOTICE: Failed to sync: couldn't fetch token: invalid_grant",
        ] {
            assert_eq!(once(&cloud, 1, line), (ended::FAILED, false), "{line}");
        }
        for line in [
            "2026/12/30 05:00:00 ERROR : a: Failed to copy: failed to open source object: open /home/alex/Documents/a: permission denied",
            "2026/12/30 05:00:00 ERROR : db: error reading source directory: open /home/alex/Documents/db: permission denied",
            "2026/12/30 05:00:00 ERROR : Google drive root 'pc/Documents': not deleting files as there were IO errors",
            "2026/12/30 05:00:00 ERROR : Attempt 3/3 failed with 2 errors and: failed to open source object: permission denied",
            "2026/12/30 05:00:00 NOTICE: Failed to sync with 2 errors: last error was: failed to open source object: permission denied",
        ] {
            assert_eq!(once(&cloud, 1, line), (ended::PARTLY, true), "{line}");
        }
    }

    /// The empty folder below it is no place for a backup.
    #[test]
    fn a_drive_that_goes_away_during_a_run() {
        let home = Home::new();
        let (b, drive) = ready(&home);
        std::fs::write(drive.join(MARK), "x").unwrap();
        put(&home.pc, Backup { marked: true, through: true, ..b }).unwrap();
        let mark = drive.join(MARK);
        let pc = home.pc.clone().answers(move |cmd| {
            if cmd[0] == "rsync" && !cmd.contains(&"--dry-run") {
                std::fs::remove_file(&mark).unwrap();
            }
            (cmd[0] == "rsync").then(|| (23, "Number of files: 9 (reg: 8, dir: 1)\n".into()))
        });
        assert_eq!(run_all(&pc, None, &mut vec![], &Stopper::default()).code, ended::FAILED);
        assert!(load(&pc).unwrap()[0].marked && !drive.join(MARK).exists());
    }

    #[test]
    fn a_drive_that_is_missing_on_the_other_computer() {
        let home = Home::new();
        let (b, _) = ready(&home);
        let far = Backup { to: Place::Computer("me@pi".into(), "/mnt/usb".into()), ..b };
        let all_new = Plan { new: 9, new_files: 8, all: 8, ..Plan::default() }; // and a link
        assert!(waits(&far, &all_new).is_none(), "the first time, that is how it should be");
        let far = Backup { through: true, ..far };
        assert!(waits(&far, &all_new).is_some_and(|why| why.contains("the other computer")));
        assert!(cautions(&home.pc, &far, &all_new).iter().any(|words| words.contains("the other computer")));
        let mut found = Plan::default();
        [">f+++++++++|8|a", "cL+++++++++|1|b -> a", "hf+++++++++|8|c", "cd+++++++++|0|d/"].iter().for_each(|line| found.rsync(line));
        assert_eq!((found.new, found.new_files), (3, 2));
        assert!(waits(&far, &Plan { all: 9, ..all_new }).is_none());
    }

    /// Files of somebody else with the same names would be replaced for good.
    #[test]
    fn the_first_run_onto_the_files_of_somebody_else() {
        let home = Home::new();
        let (b, _) = ready(&home);
        let pc = home.pc.clone().answers(|cmd| match cmd {
            ["rsync", ..] => Some((0, ">f.st......|8|notes\n>f+++++++++|8|mine\nNumber of files: 9 (reg: 8, dir: 1)\n".into())),
            _ => None,
        });
        for (gone, through, stops) in
            [(Gone::Stays, false, true), (Gone::Follows, false, true), (Gone::Kept, false, false), (Gone::Stays, true, false)]
        {
            let b = Backup { gone, through, ..b.clone() };
            let found = plan(&pc, &b, &Stopper::default()).unwrap();
            assert_eq!((found.taken, waits(&b, &found).is_some()), (stops, stops), "{gone:?}");
            assert_eq!(cautions(&pc, &b, &found).iter().any(|c| c.contains("same names")), stops);
        }
    }

    /// The second look at a folder that can't be read whole says so again.
    #[test]
    fn what_can_not_be_read_is_never_saved_already() {
        let home = Home::new();
        let (b, _) = ready(&home);
        put(&home.pc, b.clone()).unwrap();
        let closed = "rsync: [sender] opendir \"/x\" failed: Permission denied (13)";
        let pc = home.pc.clone().programs(&[("rsync", 23, &format!("Number of files: 2 (reg: 1, dir: 1)\n{closed}\n"))]);
        let found = plan(&pc, &b, &Stopper::default()).unwrap();
        assert!(found.nothing() && found.words(b.gone) == "Everything that can be read is saved already.");
        assert_eq!(gaps(&found), ["1 thing can't be read and won't be saved:", closed]);
        note_same(&pc, &b, &found);
        let b = load(&pc).unwrap().remove(0);
        assert_eq!(b.last.map(|last| (last.worked, last.partly)), Some((false, true)));
        assert!(b.good.is_some() && !b.clean, "all that can be read is saved");
        let same = Plan::default();
        note_same(&pc, &Backup { id: "1".into(), ..backup(&pc, b.to) }, &same);
        assert!(load(&pc).unwrap()[0].good.is_some());
    }

    #[test]
    fn nobody_watching() {
        let home = Home::new();
        let (b, drive) = ready(&home);
        let b = Backup { good: Some(1.0), marked: true, through: true, clean: true, ..b };
        std::fs::write(drive.join(MARK), "x").unwrap();
        put(&home.pc, b.clone()).unwrap();
        let away = Backup {
            id: "2".into(),
            name: "Away".into(),
            to: Place::Folder(home.pc.home.join("not there")),
            good: Some(home.pc.now() - 86400.0),
            ..b.clone()
        };
        put(&home.pc, away.clone()).unwrap();
        assert!(step(&home.pc).is_some_and(|fix| fix.note.contains("Papers, Away")));
        let lines = |gone: usize| "*deleting  |0|x\n".repeat(gone) + "Number of files: 3 (reg: 2, dir: 1)\n";
        let tool = |gone: usize| {
            home.pc
                .clone()
                .answers(move |cmd| (cmd[0] == "rsync").then(|| (0, if cmd.contains(&"--dry-run") { lines(gone) } else { "copied".into() })))
        };
        let mut said: Vec<String> = vec![];
        let end = run_all(&tool(3), None, &mut said, &Stopper::default());
        assert_eq!((end.code, end.words.unwrap().as_str()), (0, "1 backup is up to date, 1 waits for its drive"));
        assert!(said.iter().any(|l| l == "copied"));
        // after a month, that is no good news any more
        for good in [None, Some(home.pc.now() - 31.0 * 86400.0)] {
            put(&home.pc, Backup { good, ..away.clone() }).unwrap();
            let end = run_all(&tool(3), None, &mut vec![], &Stopper::default());
            let words = "1 backup is up to date, 1 waits for its drive, not made for more than 30 days: Away";
            assert_eq!((end.code, end.words.unwrap().as_str()), (ended::HELD, words));
        }
        put(&home.pc, away).unwrap();
        let mut said: Vec<String> = vec![];
        let end = run_all(&tool(200), None, &mut said, &Stopper::default());
        assert_eq!((end.code, end.words.unwrap().as_str()), (ended::HELD, "0 backups are up to date, 1 needs you, 1 waits for its drive"));
        assert!(!said.iter().any(|l| l == "copied"), "{said:?}");
        // where the old ones are lost, or somebody else's files could be there, a few are too many already
        forget(&home.pc, "2").unwrap();
        let lost = Backup { gone: Gone::Follows, ..b.clone() };
        for (b, gone, ran) in [
            (lost.clone(), 2, true),
            (lost.clone(), 3, false),
            (Backup { clean: false, ..lost }, 1, false),
            (Backup { clean: false, ..b.clone() }, 1, false),
            (Backup { clean: false, ..b }, 0, true),
        ] {
            put(&home.pc, b).unwrap();
            let mut said: Vec<String> = vec![];
            assert_eq!(look_at_all(&tool(gone), &mut Seen::new(), &mut said, &Stopper::default()).code, 0);
            assert!(said.iter().any(|l| l.contains("waits for you")) != ran && !said.contains(&"copied".into()), "{gone}: {said:?}");
            let end = run_all(&tool(gone), None, &mut vec![], &Stopper::default());
            assert_eq!(end.code == 0, ran, "{gone}: {:?}", end.words);
        }
    }

    /// A drive can be connected, and more can be deleted, while the question stands there.
    #[test]
    fn no_more_goes_than_the_question_said() {
        let home = Home::new();
        let (b, drive) = ready(&home);
        let b = Backup { gone: Gone::Follows, good: Some(1.0), marked: true, through: true, clean: true, ..b };
        std::fs::write(drive.join(MARK), "x").unwrap();
        put(&home.pc, b.clone()).unwrap();
        let ran: std::sync::Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let tool = |code: i32| {
            let ran = ran.clone();
            home.pc.clone().answers(move |cmd| {
                (cmd[0] == "rsync").then(|| match cmd.contains(&"--dry-run") {
                    true => (0, "*deleting  |0|x/\n*deleting  |0|x/a\n*deleting  |0|b\nNumber of files: 9 (reg: 8, dir: 1)\n".into()),
                    false => {
                        ran.lock().unwrap().extend(cmd.iter().filter(|word| word.starts_with("--max-delete")).map(|word| word.to_string()));
                        (code, String::new())
                    }
                })
            })
        };
        let (mut seen, mut said) = (Seen::new(), Vec::<String>::new());
        look_at_all(&tool(0), &mut seen, &mut said, &Stopper::default());
        assert_eq!(seen, Seen::from([("1".to_string(), 3)]));
        assert_eq!(run_all(&tool(0), Some(&seen), &mut said, &Stopper::default()).code, 0);
        let end = run(&tool(25), &b, &Plan::default(), Some(2), &mut said, &Stopper::default());
        assert!(end.code == ended::PARTLY && end.words.unwrap().starts_with("More files are gone here than at the comparison"));
        assert_eq!(load(&home.pc).unwrap()[0].last.as_ref().map(|last| (last.worked, last.partly)), Some((true, false)), "every file is saved");
        let end = run_all(&tool(25), Some(&Seen::from([("1".to_string(), 3)])), &mut said, &Stopper::default());
        assert_eq!((end.code, end.words.unwrap().as_str()), (ended::DONE, "1 backup is up to date"));
        assert!(said.iter().any(|line| line.starts_with("More files are gone here than at the comparison")));
        ran.lock().unwrap().pop();
        assert_eq!(run_all(&tool(0), None, &mut said, &Stopper::default()).code, 0); // on a schedule, nobody was asked
        // more than what always goes in the meantime isn't deleted without a word, either
        assert_eq!(*ran.lock().unwrap(), ["--max-delete=3", "--max-delete=2", "--max-delete=103"]);
        let end = run_all(&tool(0), Some(&Seen::new()), &mut said, &Stopper::default());
        assert_eq!((end.code, end.words.unwrap().as_str()), (ended::HELD, "0 backups are up to date, 1 needs you"));
        assert!(said.last().unwrap().starts_with("It couldn't be compared before the question"), "{said:?}");
    }

    /// It ends with the same number after every error that ends it.
    #[test]
    fn a_cloud_where_more_is_gone_than_the_question_said() {
        let home = Home::new();
        let (b, _drive) = ready(&home);
        let b = Backup { to: Place::Cloud("drive".into(), "pc".into()), gone: Gone::Follows, good: Some(1.0), marked: true, through: true, ..b };
        let once = |lines: &'static str| {
            put(&home.pc, b.clone()).unwrap();
            let pc = home.pc.clone().answers(move |cmd| (cmd[0] == "rclone").then(|| (7, lines.into())));
            let end = run(&pc, &b, &Plan::default(), Some(0), &mut vec![], &Stopper::default());
            (end.code, load(&home.pc).unwrap()[0].good != Some(1.0))
        };
        let limit = "2026/12/30 05:00:00 ERROR : old: Got fatal error on delete: --max-delete threshold reached\n\
            2026/12/30 05:00:00 ERROR : Fatal error received - not attempting retries\n\
            2026/12/30 05:00:00 NOTICE: Failed to sync: --max-delete threshold reached\n";
        assert_eq!(once(limit), (ended::PARTLY, true));
        assert_eq!(once("2026/12/30 05:00:00 NOTICE: Failed to sync: the account is locked\n"), (ended::FAILED, false));
    }

    /// It can have run since the list was read.
    #[test]
    fn a_change_leaves_what_is_known_about_the_copy() {
        let home = Home::new();
        let (b, _drive) = ready(&home);
        let old = Backup { gone: Gone::Kept, ..b };
        let ran = Backup {
            last: Some(Last { at: 5.0, worked: true, partly: false }),
            good: Some(5.0),
            marked: true,
            through: true,
            clean: true,
            ..old.clone()
        };
        put(&home.pc, ran.clone()).unwrap();
        let new = Backup { name: "New".into(), skip: vec!["x".into()], no_caches: !old.no_caches, ..old.clone() };
        change(&home.pc, &new).unwrap();
        let wanted = Backup { name: "New".into(), skip: new.skip.clone(), no_caches: new.no_caches, ..ran };
        assert_eq!(load(&home.pc).unwrap(), std::slice::from_ref(&wanted));
        change(&home.pc, &Backup { gone: Gone::Stays, ..new.clone() }).unwrap();
        assert_eq!(load(&home.pc).unwrap(), [Backup { gone: Gone::Stays, clean: false, ..wanted }]);
        assert!(change(&home.pc, &Backup { id: "other".into(), ..new }).is_err());
    }

    #[test]
    fn caches_inside_a_folder_of_the_home_folder() {
        let home = Home::new();
        let (b, _drive) = ready(&home);
        let left = |folder: &str| {
            let from = home.pc.home.join(folder);
            std::fs::create_dir_all(&from).unwrap();
            Backup { from, no_caches: true, skip: vec![], ..b.clone() }.left_out(&home.pc).split_off(1)
        };
        assert_eq!(left(".local"), ["/share/Trash"]);
        assert_eq!(left(".local/share"), ["/Trash"]);
        assert_eq!(left(".var"), ["/app/*/cache"]);
        assert_eq!(left(".var/app/org.example.App"), ["/cache"]);
        for folder in [".local/share/Trash", ".cache", ".cache/x", "Documents", ".var/app/org.example.App/data"] {
            assert_eq!(left(folder), Vec::<String>::new(), "{folder}");
        }
    }

    /// Anybody can read such a copy.
    #[test]
    fn the_passwords_of_encrypted_backups_are_left_out() {
        let home = Home::new();
        let (b, _drive) = ready(&home);
        crate::sealed::remember(&home.pc, "1", Some(&crate::secret::Secret::new("correct horse"))).unwrap();
        let left = |folder: &str| Backup { from: home.pc.home.join(folder), no_caches: false, ..b.clone() }.left_out(&home.pc);
        for (folder, word) in [("", "/.config/tux-crew/backup-passwords.json"), (".config", "/tux-crew/backup-passwords.json")] {
            assert!(left(folder).contains(&word.to_string()), "{folder}: {:?}", left(folder));
        }
        assert!(!left("Documents").iter().any(|word| word.contains("passwords")));
    }

    #[test]
    fn a_mark_is_never_written_through_a_link() {
        let home = Home::new();
        let (b, drive) = ready(&home);
        let mine = home.put("mine", "mine");
        std::os::unix::fs::symlink(&mine, drive.join(MARK)).unwrap();
        mark(&b);
        assert_eq!(std::fs::read_to_string(mine).unwrap(), "mine");
    }

    #[test]
    fn nothing_came_back() {
        let home = Home::new();
        let (b, _) = ready(&home);
        let b = Backup { to: Place::Computer("me@nas".into(), "b".into()), ..b };
        let new = new_folder(&home.pc, &b, Back::Beside);
        let end = restore(&home.pc.clone().programs(&[("rsync", 23, "")]), &b, Back::Beside, &new, &mut vec![], &Stopper::default());
        assert_eq!((end.code, end.words.unwrap().as_str()), (ended::FAILED, "Nothing came back. The output says why."));
        assert_eq!(home.files().len(), 1, "no empty folder is left");
        assert!(crate::pc::in_folder(&home.pc.home).iter().all(|path| !path.to_string_lossy().contains("restored")));
        // where the old files went is said most of all when it broke off
        let new = home.put("Documents, replaced x/a", "1").parent().unwrap().to_path_buf();
        let mut said: Vec<String> = vec![];
        restore(&home.pc.clone().programs(&[("rsync", 12, "")]), &b, Back::Replace, &new, &mut said, &Stopper::default());
        assert!(said.iter().any(|l| l.contains("What was replaced is in ~/Documents, replaced x")), "{said:?}");
    }

    /// With the real rclone, where there is one.
    #[test]
    fn a_cloud_storage_is_never_emptied_by_mistake() {
        let home = Home::new();
        let Some(rclone) = std::env::var_os("RCLONE").map(PathBuf::from).or_else(|| crate::pc::Pc::real().which("rclone")) else { return };
        std::fs::create_dir_all(home.pc.path("/usr/bin")).unwrap();
        std::os::unix::fs::symlink(rclone, home.pc.path("/usr/bin/rclone")).unwrap();
        let pc = home.pc.clone().with_env("PATH", home.pc.path("/usr/bin").display().to_string());
        home.put(".config/rclone/rclone.conf", format!("[box]\ntype = alias\nremote = {}\n", home.path("box").display()));
        let pc = pc.with_env("RCLONE_CONFIG", home.path(".config/rclone/rclone.conf").display().to_string());
        for n in 0..12 {
            home.put(&format!("Documents/{n}"), format!("{n}"));
        }
        let mut b = backup(&pc, Place::Cloud("box".into(), "pc".into()));
        let ask = |b: &Backup| plan(&pc, b, &Stopper::default()).unwrap();
        for gone in [Gone::Kept, Gone::Follows, Gone::Stays] {
            b.gone = gone;
            put(&pc, b.clone()).unwrap();
            assert_eq!(run(&pc, &b, &Plan::default(), None, &mut vec![], &Stopper::default()).code, 0);
            home.put("Documents/1", format!("changed {gone:?}"));
            home.put("Documents/new", format!("new {gone:?}"));
            let found = ask(&b);
            assert_eq!(
                (found.new, found.changed, found.gone, found.mixed),
                (if gone == Gone::Kept { 1 } else { 0 }, if gone == Gone::Kept { 1 } else { 2 }, 0, false),
                "{gone:?}"
            );
            assert_eq!(found.all, 13, "{gone:?}");
        }
        b = Backup { gone: Gone::Follows, ..load(&pc).unwrap().remove(0) };
        put(&pc, b.clone()).unwrap();
        for n in 2..12 {
            std::fs::remove_file(home.path(&format!("Documents/{n}"))).unwrap();
        }
        let found = ask(&b);
        assert_eq!((found.gone, found.all), (10, 3));
        let end = run_all(&pc, None, &mut vec![], &Stopper::default());
        assert_eq!((end.code, crate::pc::in_folder(&home.path("box/pc/Documents")).len()), (ended::HELD, 13));
    }
}
