// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Encrypted backups: restic keeps versions of folders on another drive, on another computer or in a cloud storage, and nobody can read them
//! without the password. This part remembers what goes where, lets restic do the work, and tries out whether files really come back.
//!
//! The password goes to restic over a pipe. It is only kept on this PC when somebody wants that, in a file that no one else can read.

use std::collections::HashSet;
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::copies::{self, Backup, Last, Place, Sum};
use crate::files::{self, real_path};
use crate::pc::{Along, Counts, Emit, Pc, Stopper};
use crate::secret::Secret;
use crate::step::{Ended, Fix, Job, ended};
use crate::text::{self, date, human};
use crate::{cleanup, keep, names, tr, trn};

/// The step that makes all of them.
pub const STEP: &str = "encrypted-backups";
/// The folder that is made in the chosen one.
const LEAF: &str = "Encrypted backup";
/// What was taken out of the list of versions is deleted for good once in this time, in seconds. That moves a lot of data.
const TIDY: f64 = 7.0 * 86400.0;
/// So many files are brought back for a trial, and no larger ones than this.
const SAMPLE: usize = 25;
const LARGEST: u64 = 50 << 20;
/// All of them together.
const MOST: u64 = 200 << 20;

/// Which versions stay. What nobody has chosen goes once it is older.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keep {
    Long,
    Month,
    Few,
    All,
}
impl Keep {
    pub const ALL: [(Keep, &str); 4] = [(Keep::Long, "long"), (Keep::Month, "month"), (Keep::Few, "few"), (Keep::All, "all")];

    pub fn word(self) -> &'static str {
        Keep::ALL.iter().find(|(one, _)| *one == self).map_or("", |(_, word)| word)
    }
    pub fn of(word: &str) -> Option<Keep> {
        Keep::ALL.iter().find(|(_, one)| *one == word).map(|(one, _)| *one)
    }
    pub fn words(self) -> String {
        match self {
            Keep::Long => tr!("One for each day of a week, each week of a month and each month of a year"),
            Keep::Month => tr!("All of the last 30 days"),
            Keep::Few => tr!("The last five"),
            Keep::All => tr!("All of them, for good"),
        }
    }
    /// For restic. Everything of the last two days stays too: a file that was deleted today can be in the version of this morning.
    fn rule(self) -> &'static [&'static str] {
        match self {
            Keep::Long => &["--keep-within", "2d", "--keep-daily", "7", "--keep-weekly", "5", "--keep-monthly", "12"],
            // the last ones, too: after a break, or with a clock that was wrong, there would be no older one at all
            Keep::Month => &["--keep-within", "30d", "--keep-last", "3"],
            Keep::Few => &["--keep-last", "5"],
            Keep::All => &[],
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sealed {
    pub id: String,
    pub name: String,
    pub from: Vec<PathBuf>,
    /// The folder of restic itself, not the one around it.
    pub to: Place,
    /// Names and paths that are left out. A name counts everywhere, a path from each of the folders on.
    pub skip: Vec<String>,
    /// Leaves out caches and the Trash.
    pub no_caches: bool,
    pub keep: Keep,
    pub last: Option<Last>,
    /// When a version was last made, even if not every file could be read.
    pub good: Option<f64>,
    /// The last trial whether files come back. partly: some of them differ from the ones here.
    pub tried: Option<Last>,
    /// When the data of old versions was last deleted.
    pub tidied: f64,
    /// Drives that were mounted in its folders. Without one of them, its files only seem to be deleted.
    pub inside: Vec<String>,
}

// ---------- remembering them ------------------------------------------------------------

fn file(pc: &Pc) -> PathBuf {
    names::config(pc).join("encrypted-backups.json")
}

/// Where the passwords are that somebody wants to have remembered.
pub(crate) fn passwords(pc: &Pc) -> PathBuf {
    names::config(pc).join("backup-passwords.json")
}

fn kept(pc: &Pc) -> Result<Map<String, Value>, String> {
    match std::fs::read(passwords(pc)) {
        Ok(data) => serde_json::from_slice(&data)
            .map_err(|_| tr!("the file with the passwords of your backups is damaged: {path}", path = cleanup::shown(pc, &passwords(pc)))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(text::reason(&e)),
    }
}

/// Why none of them can be read, if so.
pub fn no_passwords(pc: &Pc) -> Option<String> {
    kept(pc).err()
}

pub fn remembered(pc: &Pc, id: &str) -> Option<Secret> {
    Some(Secret::new(kept(pc).ok()?.get(id)?.as_str()?))
}

/// None: it is forgotten.
pub fn remember(pc: &Pc, id: &str, password: Option<&Secret>) -> Result<(), String> {
    let mut all = kept(pc)?;
    let changed = match password {
        Some(new) => all.insert(id.into(), new.bare().into()).as_ref().and_then(Value::as_str) != Some(new.bare()),
        None => all.remove(id).is_some(),
    };
    if !changed {
        return Ok(());
    }
    files::keep_private(&passwords(pc), format!("{:#}\n", Value::from(all))).map_err(|e| text::reason(&e))
}

impl Sealed {
    fn read(row: &Value) -> Option<Sealed> {
        let word = |name: &str| Some(row.get(name)?.as_str()?.to_string());
        let list = |name: &str| row.get(name)?.as_array()?.iter().map(|s| s.as_str().map(String::from)).collect::<Option<Vec<_>>>();
        let run = |name: &str| {
            let one = row.get(name)?;
            let yes = |name: &str| one[name].as_bool().unwrap_or(false);
            Some(Last { at: one["at"].as_f64()?, worked: yes("worked"), partly: yes("partly") })
        };
        Some(Sealed {
            id: word("id")?,
            name: word("name")?,
            from: list("from")?.into_iter().map(PathBuf::from).collect(),
            to: Place::read(row)?,
            skip: list("skip")?,
            no_caches: row["no caches"].as_bool()?,
            keep: Keep::of(row["keep"].as_str()?)?,
            last: run("last"),
            good: row["good"].as_f64(),
            tried: run("tried"),
            tidied: row["tidied"].as_f64().unwrap_or(0.0),
            inside: list("inside").unwrap_or_default(),
        })
    }

    fn row(&self) -> Value {
        let (kind, who, folder) = self.to.words();
        let run = |one: &Option<Last>| one.as_ref().map(|l| json!({"at": l.at, "worked": l.worked, "partly": l.partly}));
        json!({
            "id": self.id, "name": self.name, "from": self.from.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
            "kind": kind, "who": who, "folder": folder, "skip": self.skip, "no caches": self.no_caches, "keep": self.keep.word(),
            "last": run(&self.last), "good": self.good, "tried": run(&self.tried), "tidied": self.tidied,
            "inside": self.inside,
        })
    }
}

pub fn load(pc: &Pc) -> Result<Vec<Sealed>, String> {
    copies::read_list(pc, &file(pc), Sealed::read)
}

fn save(pc: &Pc, all: &[Sealed]) -> Result<(), String> {
    copies::write_list(&file(pc), all.iter().map(Sealed::row).collect())
}

/// Changes one that is there, as it is in the file: it can have run since the list was read.
fn with(pc: &Pc, id: &str, change: impl FnOnce(&mut Sealed)) -> Result<(), String> {
    let mut all = load(pc)?;
    let Some(one) = all.iter_mut().find(|b| b.id == id) else { return Err(tr!("It isn't on the list any more.")) };
    change(one);
    save(pc, &all)
}

/// Takes over what somebody can change.
pub fn change(pc: &Pc, new: &Sealed) -> Result<(), String> {
    with(pc, &new.id, |b| {
        (b.name, b.from, b.skip, b.no_caches, b.keep) = (new.name.clone(), new.from.clone(), new.skip.clone(), new.no_caches, new.keep)
    })
}

/// Forgets one, and its password. What restic has saved stays where it is.
pub fn forget(pc: &Pc, id: &str) -> Result<(), String> {
    let mut all = load(pc)?;
    all.retain(|b| b.id != id);
    save(pc, &all)?;
    remember(pc, id, None)
}

// ---------- where it is ------------------------------------------------------------------

/// Is this a folder of restic?
fn is_one(folder: &Path) -> bool {
    folder.join("config").is_file() && folder.join("keys").is_dir() && folder.join("data").is_dir()
}

/// Where restic saves to when somebody chooses this folder: in a new folder there, unless it is one of restic already.
pub fn in_folder(chosen: &Path) -> PathBuf {
    if is_one(chosen) { chosen.into() } else { chosen.join(LEAF) }
}

impl Sealed {
    pub fn place(&self, pc: &Pc) -> String {
        match &self.to {
            Place::Folder(path) => cleanup::shown(pc, path),
            Place::Computer(who, folder) | Place::Cloud(who, folder) => format!("{who}:{folder}"),
        }
    }

    /// How restic names the place.
    pub fn address(&self) -> String {
        match &self.to {
            Place::Folder(path) => path.to_string_lossy().into_owned(),
            Place::Computer(who, folder) => {
                let folder = folder.trim_start_matches("~/");
                format!("sftp:{who}:{folder}")
            }
            Place::Cloud(who, folder) => format!("rclone:{who}:{folder}"),
        }
    }

    /// Why the place isn't there, if so.
    pub fn absent(&self, pc: &Pc) -> Option<String> {
        let Place::Folder(to) = &self.to else { return None };
        (!is_one(to)).then(|| tr!("{path} isn't there. Is the drive connected?", path = cleanup::shown(pc, to)))
    }

    /// Why it can't be used now. Nothing is changed when there is a reason.
    pub fn why_not(&self, pc: &Pc) -> Option<String> {
        self.no_program(pc).or_else(|| self.absent(pc))
    }

    fn no_program(&self, pc: &Pc) -> Option<String> {
        let tools: &[&str] = match &self.to {
            Place::Folder(_) => &["restic"],
            Place::Computer(..) => &["restic", "ssh"],
            Place::Cloud(..) => &["restic", "rclone"],
        };
        tools.iter().find(|tool| !pc.have(tool)).map(|tool| tr!("The program {tool} isn't installed.", tool))
    }

    /// Why it can't be made like this, if so. plain: the other backups, which make their copies the same as a folder.
    pub fn problem(&self, others: &[Sealed], plain: &[Backup]) -> Option<String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Some(tr!("Give it a name."));
        }
        if name.chars().count() > 60 || !copies::is_plain(name) {
            return Some(tr!("The name is too long."));
        }
        if others.iter().any(|b| b.id != self.id && b.name.trim().to_lowercase() == name.to_lowercase()) {
            return Some(tr!("There is already a backup with this name."));
        }
        if self.from.is_empty() {
            return Some(tr!("Choose at least one folder to save."));
        }
        // the next run of a plain copy takes away what it doesn't know
        if let Some(b) = plain.iter().find(|b| b.takes(&self.to)) {
            return Some(tr!(
                "The copies of your backup \"{name}\" are there, and its next run would take this one away. Choose another place.",
                name = b.name
            ));
        }
        let is_plain = |path: &Path| path.to_str().is_some_and(copies::is_plain);
        for from in &self.from {
            if !from.is_absolute() || !is_plain(from) {
                return Some(tr!("Write each folder as a whole path, such as /home/me/Documents: {path}", path = from.to_string_lossy()));
            }
            if from.parent().is_none() {
                return Some(tr!("This folder can't be backed up as a whole. Choose a folder in it."));
            }
        }
        match &self.to {
            Place::Folder(to) => {
                let to = real_path(to);
                if !is_plain(&to) {
                    return Some(tr!("The name of this folder has characters in it that don't work here."));
                }
                let meet = |from: &PathBuf| to.starts_with(real_path(from)) || real_path(from).starts_with(&to);
                if self.from.iter().any(meet) {
                    return Some(tr!("The copy would be inside the folder that it is made of. Choose a place outside of it."));
                }
            }
            Place::Computer(who, folder) => {
                if !copies::is_computer(who) {
                    return Some(tr!("Write the other computer like this: name@computer"));
                }
                if !copies::is_plain(folder) || folder.trim().is_empty() {
                    return Some(tr!("Write a folder on the other side. It is made if it isn't there."));
                }
            }
            Place::Cloud(who, folder) => {
                if !copies::is_storage(who) {
                    return Some(tr!("Choose a storage."));
                }
                if !copies::is_plain(folder) || folder.trim().is_empty() {
                    return Some(tr!("Write a folder in the storage. It is made if it isn't there."));
                }
            }
        }
        None
    }

    // ---------- calling restic -------------------------------------------------------

    /// Its versions have this, so that those of others in the same place are left alone.
    fn tag(&self) -> String {
        format!("{}-{}", names::ID, self.id)
    }

    fn command(&self, words: &[&str]) -> Vec<String> {
        let mut cmd = vec!["restic".to_string(), "-r".into(), self.address()];
        if let Place::Computer(who, _) = &self.to {
            cmd.extend(["-o".into(), format!("sftp.command={} {who} -s sftp", copies::SSH)]);
        }
        cmd.extend(words.iter().map(|w| w.to_string()));
        cmd
    }

    /// What is left out, as restic wants to have it.
    fn left_out(&self, pc: &Pc) -> Vec<String> {
        let mut all = vec![];
        let (table, home) = (files::mount_table(pc), real_path(&pc.home));
        for from in &self.from {
            let from = real_path(from);
            let inside = |path: &str| copies::literal(&from.to_string_lossy(), true) + path;
            for word in self.skip.iter().map(|word| word.trim_end_matches('/')) {
                all.push(if word.contains('/') { inside(&format!("/{}", word.trim_start_matches('/'))) } else { word.into() });
            }
            if self.no_caches {
                all.push(copies::TRASH.into());
                if let Ok(home) = home.strip_prefix(&from) {
                    let start = if home.as_os_str().is_empty() { String::new() } else { format!("/{}", home.to_string_lossy()) };
                    all.extend(copies::CACHES.iter().map(|part| inside(&format!("{}/{part}", copies::literal(&start, true)))));
                } else if let Ok(part_of_home) = from.strip_prefix(&home) {
                    all.extend(copies::CACHES.iter().filter_map(|part| copies::below(part_of_home, part)).map(|rest| inside(&rest)));
                }
            }
            all.extend(copies::elsewhere(&from, &table).iter().map(|path| inside(&copies::literal(path, true))));
            // who has the password of this one doesn't get those of all others with it
            if let Ok(path) = real_path(&passwords(pc)).strip_prefix(&from) {
                all.push(inside(&copies::literal(&format!("/{}", path.to_string_lossy()), true)));
            }
        }
        let mut seen = HashSet::new();
        all.retain(|word| seen.insert(word.clone()));
        all
    }

    /// Runs restic. A lock that an interrupted run has left is taken away first, if nobody holds it any more.
    fn call(&self, pc: &Pc, password: &Secret, words: &[&str], emit: &mut dyn Emit, stopper: &Stopper) -> (i32, Heard) {
        let pc = alone(pc);
        let place = if let Place::Folder(to) = &self.to { to.to_str() } else { None };
        let once = |words: &[&str], emit: &mut dyn Emit| {
            let mut heard = Heard::default();
            let code = pc.stream_told(&self.command(words), &mut Along::new(emit, |line| heard.hear(line, place)), password, stopper);
            heard.code(code);
            (code, heard)
        };
        let (code, heard) = once(words, emit);
        if stopper.stopped() {
            return (code, heard);
        }
        // restic wants to write there even if it only reads, and a drive that is full or has become read-only is when files have to come back
        if heard.no_lock && !heard.locked && ["snapshots", "find", "ls", "restore", "check"].contains(&words[0]) {
            emit.line(&tr!("Nothing can be written at this place, so it is only read, without a lock."));
            return once(&[&[words[0], "--no-lock"], &words[1..]].concat(), emit);
        }
        if !heard.locked {
            return (code, heard);
        }
        emit.line(&tr!("There is a lock from another run. It is taken away if that run has ended."));
        once(&["unlock"], emit);
        if stopper.stopped() {
            return (code, heard);
        }
        once(words, emit)
    }

    /// What helps when restic has ended with an error, where more can be said than it does.
    fn why(&self, heard: &Heard) -> Option<String> {
        match () {
            () if heard.wrong => Some(tr!("This isn't the password of this backup.")),
            () if heard.locked => Some(tr!("Another program is using this backup right now. Try it again when that has ended.")),
            () if heard.full => Some(tr!("There is no room left at the place of the backup. What is in it can still be brought back.")),
            () if heard.shut || heard.no_lock => Some(tr!(
                "Nothing can be written at the place of the backup: the drive is write-protected or has errors, or the folder belongs to somebody else. What is in it can still be brought back."
            )),
            () if heard.none => Some(tr!("There is no encrypted backup at this place.")),
            () if heard.ssh => copies::let_in(&self.to),
            () => None,
        }
    }

    /// The same for a place that was there at first. It can have gone away meanwhile, and then what restic said is about that.
    fn lost(&self, pc: &Pc, heard: &Heard, emit: &mut dyn Emit, stopper: &Stopper) -> Ended {
        match self.absent(pc).filter(|_| !stopper.stopped()) {
            Some(why) => Ended::with(ended::FAILED, why),
            None => self.failed(heard, emit, stopper),
        }
    }

    /// Is the place still there, and does it answer?
    fn answers(&self, pc: &Pc, password: &Secret, stopper: &Stopper) -> bool {
        match self.to {
            Place::Folder(_) => self.absent(pc).is_none(),
            _ => self.call(pc, password, &["cat", "config"], &mut vec![], stopper).0 == 0,
        }
    }

    fn failed(&self, heard: &Heard, emit: &mut dyn Emit, stopper: &Stopper) -> Ended {
        if stopper.stopped() {
            return ended::STOPPED.into();
        }
        if let Some(why) = self.why(heard) {
            emit.line(&why);
        }
        // the page asks for it again
        if heard.wrong { Ended::with(ended::LOCKED, tr!("The password isn't right")) } else { ended::FAILED.into() }
    }
}

/// What the user has set up for restic in a terminal has no say here, above all not another password.
fn alone(pc: &Pc) -> Pc {
    let names =
        ["RESTIC_REPOSITORY", "RESTIC_REPOSITORY_FILE", "RESTIC_PASSWORD", "RESTIC_PASSWORD_FILE", "RESTIC_PASSWORD_COMMAND", "RESTIC_KEY_HINT"];
    names.iter().fold(pc.clone(), |pc, name| pc.without_env(name)).with_env("RCLONE_ASK_PASSWORD", "false")
}

/// What restic has said about its troubles. Newer ones say some of it with the number with which they end, too.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Heard {
    wrong: bool,
    /// There is nothing of restic at that place.
    none: bool,
    /// There is something already.
    taken: bool,
    locked: bool,
    /// Its own lock couldn't be written.
    no_lock: bool,
    /// The place has no room, or can't be written to.
    full: bool,
    shut: bool,
    /// The other computer didn't let it in.
    ssh: bool,
    /// Something in the backup isn't as it was saved.
    damaged: bool,
}
impl Heard {
    /// place: the folder of the backup, if it is one of this PC.
    fn hear(&mut self, line: &str, place: Option<&str>) {
        let has = |words: &[&str]| words.iter().any(|word| line.contains(word));
        self.wrong |= has(&["wrong password or no key found"]);
        self.none |= has(&["Is there a repository at the following location?", "repository does not exist"]);
        self.taken |= has(&["config file already exists", "already initialized"]);
        self.locked |= has(&["repository is already locked"]);
        self.no_lock |= has(&["unable to create lock in backend"]);
        // files that are saved, or brought back, can lie on a full drive as well
        let there = has(&["unable to create lock in backend"]) || place.is_some_and(|place| line.contains(place));
        self.full |= there && has(&["no space left on device", "disk quota exceeded"]);
        self.shut |= there && has(&["read-only file system", "permission denied"]);
        // it also says everything else that the other computer greets with
        self.ssh |= has(&["subprocess ssh: "]) && has(&["Permission denied", "Host key verification failed", "Too many authentication failures"]);
        self.damaged |= has(&["repository contains errors", "ID does not match", "ciphertext verification failed"]);
    }
    fn code(&mut self, code: i32) {
        self.none |= code == 10;
        self.locked |= code == 11;
        self.wrong |= code == 12;
    }
}

/// Why a plain copy can't go to this place: its next run would take an encrypted one away that is there.
pub fn in_the_way(pc: &Pc, new: &Backup) -> Option<String> {
    let all = load(pc).unwrap_or_default();
    let there = all.iter().find(|b| new.takes(&b.to));
    there.map(|b| tr!("Your encrypted backup \"{name}\" is at this place, and the copy would take it away. Choose another place.", name = b.name))
}

// ---------- a new one ---------------------------------------------------------------------

/// Makes the place ready, or takes the one that is there when the password is the right one, and puts it on the list.
pub fn add(pc: &Pc, new: &Sealed, password: &Secret, keep_password: bool, emit: &mut dyn Emit, stopper: &Stopper) -> Ended {
    if let Err(why) = load(pc).and_then(|_| kept(pc)) {
        return Ended::with(ended::FAILED, why); // nothing could be added afterwards
    }
    if let Some(why) = new.no_program(pc) {
        return Ended::with(ended::FAILED, why);
    }
    let there = matches!(&new.to, Place::Folder(to) if is_one(to));
    let taken = there || {
        let (code, heard) = new.call(pc, password, &["init"], emit, stopper);
        if code != 0 && !heard.taken {
            return new.failed(&heard, emit, stopper);
        }
        heard.taken
    };
    if taken {
        emit.line(&tr!("There is an encrypted backup at this place already. With its password, this one is added to it."));
        let (code, heard) = new.call(pc, password, &["snapshots"], emit, stopper);
        if code != 0 {
            return new.failed(&heard, emit, stopper);
        }
    }
    let new = Sealed { tidied: pc.now(), ..new.clone() };
    let put = || -> Result<(), String> {
        let mut all = load(pc)?;
        all.push(new.clone());
        save(pc, &all)?;
        if keep_password { remember(pc, &new.id, Some(password)) } else { Ok(()) }
    };
    match put() {
        Ok(()) => ended::DONE.into(),
        Err(why) if load(pc).is_ok_and(|all| all.iter().any(|b| b.id == new.id)) => {
            Ended::with(ended::PARTLY, tr!("The backup is on the list, but its password couldn't be remembered: {why}", why))
        }
        Err(why) => Ended::with(ended::FAILED, why),
    }
}

impl Sealed {
    /// Are the backup and one of its folders on the same drive? It doesn't have to be there yet.
    fn beside(&self) -> bool {
        let Place::Folder(to) = &self.to else { return false };
        let there = to.ancestors().find(|folder| folder.is_dir());
        there.is_some_and(|to| self.from.iter().any(|from| copies::same_disk(from, to)))
    }

    /// What somebody should know before it is made.
    pub fn cautions(&self) -> Vec<String> {
        self.beside().then(copies::same_disk_words).into_iter().collect()
    }

    /// Does somebody want to leave this out? path: from one of the folders on.
    fn skips(&self, path: &str) -> bool {
        let path = Path::new(path.trim_start_matches('/'));
        self.skip
            .iter()
            .map(|word| word.trim_matches('/'))
            .any(|word| if word.contains('/') { path.starts_with(word) } else { path.iter().any(|part| part == word) })
    }

    /// The drives that are mounted in its folders, and those that are known and aren't there now, as whole paths.
    fn drives(&self, pc: &Pc) -> (Vec<String>, Vec<String>) {
        let table = files::mount_table(pc);
        let (mut there, mut away) = (vec![], vec![]);
        for from in &self.from {
            let real = real_path(from);
            let whole = |path: &String| format!("{}{path}", real.to_string_lossy().trim_end_matches('/'));
            let below = |path: &String| Some(format!("/{}", Path::new(path).strip_prefix(&real).ok()?.to_string_lossy()));
            let known: Vec<String> = self.inside.iter().filter_map(below).collect();
            let now = copies::drives_now(from, &known, &table);
            away.extend(known.iter().filter(|path| !now.contains(path) && !self.skips(path)).map(whole));
            there.extend(now.iter().map(whole));
        }
        (there, away)
    }
}

// ---------- saving ------------------------------------------------------------------------

/// Makes a new version, and lets old ones go as it was chosen.
pub fn run(pc: &Pc, b: &Sealed, password: &Secret, emit: &mut dyn Emit, stopper: &Stopper) -> Ended {
    if let Some(why) = b.why_not(pc) {
        emit.line(&why);
        return ended::FAILED.into();
    }
    let (mut there, mut away) = (vec![], 0);
    for from in &b.from {
        let shown = || cleanup::shown(pc, from);
        let why = match std::fs::read_dir(from).map(|mut inside| inside.next().is_none()) {
            Err(e) => tr!("{path} can't be read: {e}", path = shown(), e = text::reason(&e)),
            Ok(true) => tr!("{path} is empty. Is the drive that belongs there connected?", path = shown()),
            // restic would only save a link, and not what it leads to
            Ok(false) => {
                there.push(real_path(from).to_string_lossy().into_owned());
                continue;
            }
        };
        emit.line(&why);
        away += 1;
    }
    if there.is_empty() {
        return Ended::with(ended::FAILED, tr!("There is nothing to save."));
    }
    let (drives, missing) = b.drives(pc);
    for path in &missing {
        emit.line(&tr!(
            "The drive that belongs into {path} isn't mounted, so its files aren't in this version. Old versions stay until it is there again. If it doesn't belong there any more, leave that folder out under \"Change…\".",
            path = cleanup::shown(pc, Path::new(path))
        ));
    }
    away += missing.len();
    let tag = b.tag();
    let left_out: Vec<String> = b.left_out(pc).iter().map(|word| format!("--exclude={word}")).collect();
    let mut words = vec!["backup", "--tag", &tag];
    if b.no_caches {
        words.push("--exclude-caches");
    }
    words.extend(left_out.iter().chain(&there).map(String::as_str));
    let (code, heard) = b.call(pc, password, &words, emit, stopper);
    let b = &Sealed { inside: [&b.inside[..], &drives].concat(), ..b.clone() };
    if missing.is_empty() {
        away += b.drives(pc).1.len(); // one that went away meanwhile
    }
    let end = match code {
        _ if stopper.stopped() => ended::STOPPED.into(),
        0 if away == 0 => ended::DONE.into(),
        0 => Ended::with(ended::PARTLY, tr!("Not every folder could be saved. The output says why.")),
        3 => Ended::with(ended::PARTLY, tr!("Some files couldn't be saved. The output says which.")),
        _ => b.lost(pc, &heard, emit, stopper),
    };
    let through = matches!(end.code, ended::DONE | ended::PARTLY);
    let _ = with(pc, &b.id, |one| {
        one.last = Some(Last { at: pc.now(), worked: end.code == ended::DONE, partly: end.code == ended::PARTLY });
        if through {
            one.good = Some(pc.now());
            one.inside.extend(drives);
            one.inside.sort();
            one.inside.dedup();
        }
    });
    // as long as something is missing, its last versions are the only ones
    if !through || away > 0 || b.keep == Keep::All {
        return end;
    }
    if code != 0 {
        emit.line(&tr!("Old versions stay until every file could be read. What never can be read can be left out under \"Change…\"."));
        return end;
    }
    if let Some(why) = b.stays(pc) {
        emit.line(&why);
        return end;
    }
    let worked = tidy(pc, b, password, emit, stopper);
    match () {
        () if stopper.stopped() => ended::STOPPED.into(),
        () if !worked => Ended::with(ended::PARTLY, tr!("The backup is made, but old versions couldn't be taken away. The output says why.")),
        () => end,
    }
}

impl Sealed {
    /// Why nothing may be deleted at its place, if so.
    fn stays(&self, pc: &Pc) -> Option<String> {
        let Place::Folder(to) = &self.to else { return None };
        match keep::guard(pc) {
            Err(why) => Some(why.to_string()),
            Ok(guard) => guard.near(to).then(|| tr!("The backup is on your never-touch list, so its old versions stay.")),
        }
    }
}

/// Takes old versions out of the list, and from time to time their data.
fn tidy(pc: &Pc, b: &Sealed, password: &Secret, emit: &mut dyn Emit, stopper: &Stopper) -> bool {
    let tag = b.tag();
    let words = [&["forget", "--tag", &tag, "--group-by", ""], b.keep.rule()].concat();
    if b.call(pc, password, &words, emit, stopper).0 != 0 {
        return false;
    }
    if pc.now() - b.tidied < TIDY {
        return true;
    }
    let worked = b.call(pc, password, &["prune"], emit, stopper).0 == 0;
    if worked {
        let _ = with(pc, &b.id, |b| b.tidied = pc.now());
    }
    worked
}

/// All of them whose password is remembered. What can't run now is only said.
pub fn run_all(pc: &Pc, emit: &mut dyn Emit, stopper: &Stopper) -> Ended {
    let all = match load(pc) {
        Ok(all) => all,
        Err(why) => return Ended::with(ended::FAILED, why),
    };
    let mut sum = Sum::default();
    let no_passwords = no_passwords(pc);
    for b in &all {
        if stopper.stopped() {
            break;
        }
        emit.line(&format!("{}: {} > {}", b.name, b.folders(pc), b.place(pc)));
        if let Some(why) = b.absent(pc) {
            emit.line(&why);
            sum.waits(pc, &b.name, b.good);
            continue;
        }
        let Some(password) = remembered(pc, &b.id) else {
            let why = no_passwords.as_deref().map(text::capital);
            emit.line(&why.unwrap_or_else(|| tr!("Its password isn't remembered on this PC, so it waits for you.")));
            sum.asks += 1;
            continue;
        };
        let end = run(pc, b, &password, emit, stopper);
        if let Some(words) = &end.words {
            emit.line(words);
        }
        let broken = b.is_broken();
        if broken {
            emit.line(&damaged());
        }
        match end.code {
            _ if broken => sum.failed += 1,
            ended::DONE => sum.done += 1,
            ended::PARTLY => sum.partly += 1,
            _ => sum.failed += 1,
        }
    }
    if stopper.stopped() { ended::STOPPED.into() } else { sum.end() }
}

/// All of them as one step, for the schedule and for profiles. None: there are none.
pub fn step(pc: &Pc) -> Option<Fix> {
    let names = match load(pc) {
        Ok(all) if all.is_empty() => return None,
        Ok(all) => all.iter().map(|b| b.name.as_str()).collect::<Vec<_>>().join(", "),
        Err(why) => why, // said again when it runs
    };
    let stopper = Stopper::default();
    let stop = Some(stopper.clone());
    let note = tr!("Those whose password is remembered and whose drive is connected: {names}", names);
    let work: Job = std::sync::Arc::new(move |pc, emit| run_all(pc, emit, &stopper));
    Some(Fix { stop, ..Fix::own(STEP, tr!("Make your encrypted backups"), note, work) })
}

impl Sealed {
    /// Has the last trial found it damaged?
    pub fn is_broken(&self) -> bool {
        self.tried.as_ref().is_some_and(|last| !last.worked && !last.partly)
    }

    /// What it saves, in words.
    pub fn folders(&self, pc: &Pc) -> String {
        self.from.iter().map(|path| cleanup::shown(pc, path)).collect::<Vec<_>>().join(", ")
    }
}

// ---------- what is in it -----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Version {
    pub id: String,
    pub at: f64,
    pub paths: Vec<String>,
    /// This backup has made it. Another PC or another program can save to the same place.
    pub own: bool,
    /// How much it holds. Older ones of restic don't say that.
    pub bytes: Option<u64>,
}

impl Version {
    pub fn words(&self) -> String {
        let id: String = self.id.chars().take(8).collect();
        let mut words = format!("{} ({id})", date(self.at, "%Y-%m-%d %H:%M"));
        if let Some(bytes) = self.bytes {
            words += &format!(", {}", human(bytes));
        }
        if !self.own {
            words += &format!(", {}", tr!("made by another PC or program, of {folders}", folders = self.paths.join(", ")));
        }
        words
    }

    fn read(row: &Value, tag: &str) -> Option<Version> {
        let words = |name: &str| row[name].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(String::from)).collect::<Vec<_>>();
        Some(Version {
            id: row["id"].as_str().filter(|id| id.len() >= 8 && id.chars().all(|c| c.is_ascii_hexdigit()))?.into(),
            at: text::utc(row["time"].as_str()?)?,
            paths: words("paths"),
            own: words("tags").iter().any(|one| one == tag),
            bytes: row["summary"]["total_bytes_processed"].as_u64(),
        })
    }
}

/// The list in what restic said. It is one line for all of them, and a very long one comes in pieces.
fn list_in(said: &[String]) -> Option<Value> {
    let start = said.iter().position(|line| line.starts_with('[') || line == "null")?;
    serde_json::Deserializer::from_str(&said[start..].concat()).into_iter::<Value>().next()?.ok()
}

/// All versions at the place, the newest first. The error is what the page says; what restic said was passed on.
pub fn versions(pc: &Pc, b: &Sealed, password: &Secret, emit: &mut dyn Emit, stopper: &Stopper) -> Result<Vec<Version>, Ended> {
    if let Some(why) = b.why_not(pc) {
        emit.line(&why);
        return Err(ended::FAILED.into());
    }
    let mut said: Vec<String> = vec![];
    let (code, heard) = b.call(pc, password, &["snapshots", "--json"], &mut said, stopper);
    let Some(list) = list_in(&said).filter(|_| code == 0) else { return Err(b.lost(pc, &heard, emit, stopper)) };
    let mut all: Vec<Version> = list.as_array().into_iter().flatten().filter_map(|row| Version::read(row, &b.tag())).collect();
    all.sort_by(|a, b| b.at.total_cmp(&a.at));
    Ok(all)
}

/// A name or a path that somebody has written, as restic has to have it. Versions have the real paths, and a link itself is in them, too.
fn meant(pc: &Pc, words: &str) -> Vec<String> {
    let path = words.strip_prefix("~/").map(|rest| pc.home.join(rest)).unwrap_or_else(|| words.into());
    let (Some(folder), Some(name)) = (path.parent().filter(|_| path.is_absolute()), path.file_name()) else { return vec![words.into()] };
    let mut all = [real_path(folder).join(name), real_path(&path)].map(|path| path.to_string_lossy().into_owned()).to_vec();
    all.dedup();
    all
}

/// The same as a pattern. A bracket that isn't one of a pattern only means itself: restic wouldn't take anything then.
fn pattern(words: &str) -> String {
    // the signs between the brackets, such as a-z
    let is_set = |part: &str| {
        let Some((set, _)) = part.split_once(']') else { return false };
        let mut signs = set.strip_prefix('^').unwrap_or(set).split('-').peekable();
        let mut last = signs.next().unwrap_or_default();
        while let Some(next) = signs.next() {
            // a range needs a sign on both sides, and the one behind it doesn't begin another
            if last.is_empty() || next.is_empty() || next.chars().count() == 1 && signs.peek().is_some() {
                return false;
            }
            last = next;
        }
        !last.is_empty()
    };
    if words.split('[').skip(1).all(is_set) { words.into() } else { words.replace('[', "\\[") }
}

/// Says which versions have a file with this name. What has no star finds every name that it is a part of.
pub fn find(pc: &Pc, b: &Sealed, password: &Secret, name: &str, emit: &mut dyn Emit, stopper: &Stopper) -> Ended {
    if let Some(why) = b.why_not(pc) {
        emit.line(&why);
        return ended::FAILED.into();
    }
    let wanted = if name.contains(['*', '?', '/']) {
        meant(pc, name).iter().map(|one| pattern(one)).collect()
    } else {
        vec![format!("*{}*", copies::literal(name, true))]
    };
    let mut found = false;
    let words: Vec<&str> = ["find", "--ignore-case", "--"].into_iter().chain(wanted.iter().map(String::as_str)).collect();
    let (code, heard) = b.call(pc, password, &words, &mut Along::new(emit, |line| found |= line.contains("Found matching entries")), stopper);
    match code {
        0 if found => ended::DONE.into(),
        0 => Ended::with(ended::DONE, tr!("No version has a file with this name.")),
        _ => b.lost(pc, &heard, emit, stopper),
    }
}

// ---------- the way back ------------------------------------------------------------------

/// A new folder in the home folder for what comes back.
pub fn new_folder(pc: &Pc, b: &Sealed) -> PathBuf {
    let name: String = b.name.trim().chars().map(|c| if c == '/' { '-' } else { c }).collect();
    pc.home.join(format!("{}, restored {}", name.trim_start_matches('.'), date(pc.now(), "%Y-%m-%d %H.%M.%S")))
}

/// Brings a version back into a new folder, so nothing here is touched. only: a path, a name or a pattern; "" is for everything.
/// new: from `new_folder`, the one that the question has named.
pub fn restore(pc: &Pc, b: &Sealed, password: &Secret, from: &Version, only: &str, new: &Path, emit: &mut dyn Emit, stopper: &Stopper) -> Ended {
    if let Some(why) = b.why_not(pc) {
        emit.line(&why);
        return ended::FAILED.into();
    }
    if let Err(e) = std::fs::DirBuilder::new().mode(0o700).create(new) {
        emit.line(&text::reason(&e));
        return ended::FAILED.into();
    }
    let target = new.to_string_lossy();
    let mut words = vec!["restore", &from.id, "--target", &target];
    // a name can have signs in it that mean something in a pattern, so it is looked for as it stands, too
    let both = |one: &String| [format!("--include={}", pattern(one)), format!("--include={}", copies::literal(one, true))];
    let mut wanted: Vec<String> = if only.trim().is_empty() { vec![] } else { meant(pc, only.trim()).iter().flat_map(both).collect() };
    wanted.dedup();
    words.extend(wanted.iter().map(String::as_str));
    let (code, heard) = b.call(pc, password, &words, emit, stopper);
    // a folder can be empty, but those of a run that failed are only the way to something that didn't come
    let came = files_in(new) > 0 || code == 0 && std::fs::read_dir(new).is_ok_and(|mut inside| inside.next().is_some());
    if !came {
        let _ = files::remove_made(new);
    }
    match code {
        0 if came => {
            lift(new, &from.paths);
            emit.line(&tr!("It is in {path} now.", path = cleanup::shown(pc, new)));
            ended::DONE.into()
        }
        0 => Ended::with(ended::FAILED, tr!("This version has no such file or folder. \"Find a file…\" says which ones have it.")),
        _ if came && !stopper.stopped() => {
            lift(new, &from.paths);
            emit.line(&tr!("What came back is in {path}.", path = cleanup::shown(pc, new)));
            Ended::with(ended::PARTLY, tr!("Not everything could be brought back. The output says what."))
        }
        _ => b.lost(pc, &heard, emit, stopper),
    }
}

/// restic puts everything below its whole old path. The folders that were saved come to the top, where nothing is in the way.
fn lift(new: &Path, paths: &[String]) {
    for path in paths {
        let path = Path::new(path);
        let Some(leaf) = path.file_name() else { continue };
        let inside: PathBuf = path.components().filter(|part| matches!(part, Component::Normal(_))).collect();
        let (from, to) = (new.join(&inside), new.join(leaf));
        // a link in between would lead out of there, to a folder that is in use
        let is_real = from.ancestors().take_while(|folder| *folder != new).all(|folder| folder.symlink_metadata().is_ok_and(|m| m.is_dir()));
        if inside.components().count() < 2 || !is_real || to.symlink_metadata().is_ok() {
            continue;
        }
        // they come with the rights of the real ones, and on some systems, nobody may write to /home
        let around: Vec<&Path> = from.ancestors().skip(1).take_while(|folder| *folder != new).collect();
        for folder in &around {
            if let Ok(rights) = folder.metadata().map(|m| m.permissions().mode())
                && rights & 0o300 != 0o300
            {
                let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(rights & 0o777 | 0o700));
            }
        }
        if std::fs::rename(&from, &to).is_err() {
            continue;
        }
        // they are empty now, if nothing else was in them
        for folder in around {
            if std::fs::remove_dir(folder).is_err() {
                break;
            }
        }
    }
}

/// Files and links below a folder.
fn files_in(folder: &Path) -> usize {
    let (mut count, mut todo) = (0, vec![folder.to_path_buf()]);
    while let Some(folder) = todo.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => todo.push(entry.path()),
                _ => count += 1,
            }
        }
    }
    count
}

// ---------- does it come back? ------------------------------------------------------------

/// A file of a version, as restic lists it.
#[derive(Debug, Clone, PartialEq)]
struct Saved {
    path: String,
    size: u64,
}

/// Chooses some files out of many, without having all of them at once. Each has the same chance.
struct Draw {
    chosen: Vec<Saved>,
    seen: usize,
    dice: u64,
}
impl Draw {
    fn new(start: f64) -> Draw {
        Draw { chosen: vec![], seen: 0, dice: start.to_bits() | 1 }
    }
    fn roll(&mut self, most: usize) -> usize {
        self.dice ^= self.dice << 13;
        self.dice ^= self.dice >> 7;
        self.dice ^= self.dice << 17;
        (self.dice >> 11) as usize % most
    }
    fn hear(&mut self, line: &str) {
        let Some(row) = serde_json::from_str::<Value>(line).ok().filter(|row| row["type"] == "file") else { return };
        let (Some(path), Some(size)) = (row["path"].as_str(), row["size"].as_u64()) else { return };
        // a name that isn't text can't be asked for
        if size == 0 || size > LARGEST || path.contains('\u{fffd}') || !copies::is_plain(path) {
            return;
        }
        self.seen += 1;
        let new = Saved { path: path.into(), size };
        if self.chosen.len() < SAMPLE {
            self.chosen.push(new);
        } else {
            let at = self.roll(self.seen);
            if at < SAMPLE {
                self.chosen[at] = new;
            }
        }
    }
    /// No more than this together.
    fn take(mut self, most: u64) -> Vec<Saved> {
        let mut left = most;
        self.chosen.retain(|one| {
            let fits = one.size <= left;
            left -= if fits { one.size } else { 0 };
            fits
        });
        self.chosen
    }
}

/// What a file that came back turned out to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Came {
    /// The same as the one here.
    Same,
    /// The one here was changed or deleted since then, so only restic's own sums speak for it.
    Older,
    /// The one here has the same time and size, and something else in it.
    Other,
    Missing,
}

fn came(trial: &Path, saved: &Saved) -> Came {
    let back = trial.join(saved.path.trim_start_matches('/'));
    let Some(new) = back.symlink_metadata().ok().filter(|m| m.is_file() && m.len() == saved.size) else { return Came::Missing };
    let here = Path::new(&saved.path);
    let alike = |old: std::fs::Metadata| old.is_file() && old.len() == new.len() && old.modified().ok() == new.modified().ok();
    if !here.symlink_metadata().is_ok_and(alike) {
        return Came::Older;
    }
    match same_bytes(&back, here) {
        Ok(true) => Came::Same,
        Ok(false) => Came::Other,
        Err(_) => Came::Older, // it can't be read here
    }
}

fn same_bytes(one: &Path, other: &Path) -> std::io::Result<bool> {
    let (mut one, mut other) = (std::fs::File::open(one)?, std::fs::File::open(other)?);
    let (mut a, mut b) = (vec![], vec![]);
    loop {
        a.clear();
        b.clear();
        (&mut one).take(1 << 20).read_to_end(&mut a)?;
        (&mut other).take(1 << 20).read_to_end(&mut b)?;
        if a != b || a.is_empty() {
            return Ok(a == b);
        }
    }
}

fn note_trial(pc: &Pc, b: &Sealed, worked: bool, partly: bool) {
    let _ = with(pc, &b.id, |b| b.tried = Some(Last { at: pc.now(), worked, partly }));
}

/// The backup went away in the middle of a trial. What was missing then says nothing about it.
fn cut_off(pc: &Pc, b: &Sealed, emit: &mut dyn Emit) -> Ended {
    emit.line(&b.absent(pc).unwrap_or_else(|| tr!("The place of the backup doesn't answer any more.")));
    Ended::with(ended::FAILED, tr!("It couldn't be tried to the end, so this says nothing about the backup"))
}

/// Has restic look through the backup, brings some files of the newest version back for a moment, and compares them with the ones here.
/// all: every byte of the backup is read, not only its lists.
pub fn try_it(pc: &Pc, b: &Sealed, password: &Secret, all: bool, emit: &mut dyn Emit, stopper: &Stopper) -> Ended {
    let newest = match versions(pc, b, password, emit, stopper) {
        Err(end) => return end,
        Ok(all) => all.into_iter().find(|one| one.own),
    };
    let Some(newest) = newest else {
        return Ended::with(ended::FAILED, tr!("There is no version yet. \"Back up now…\" makes the first one."));
    };
    let (code, heard) = b.call(pc, password, if all { &["check", "--read-data"] } else { &["check"] }, emit, stopper);
    if code != 0 {
        if !heard.damaged || stopper.stopped() {
            return b.lost(pc, &heard, emit, stopper);
        }
        if !b.answers(pc, password, stopper) {
            return cut_off(pc, b, emit);
        }
        note_trial(pc, b, false, false);
        return Ended::with(ended::FAILED, damaged());
    }
    emit.line(&tr!("Choosing some files of the version of {when}…", when = date(newest.at, "%Y-%m-%d %H:%M")));
    let mut draw = Draw::new(pc.now());
    let (code, heard) = b.call(pc, password, &["ls", "--json", &newest.id], &mut Counts(|line: &str| draw.hear(line)), stopper);
    if code != 0 {
        return b.lost(pc, &heard, emit, stopper);
    }
    let folder = pc.home.join(".cache").join(names::ID).join("trial");
    let _ = files::remove_made(&folder); // one that was interrupted
    if let Err(e) = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder) {
        emit.line(&text::reason(&e));
        return ended::FAILED.into();
    }
    let room = files::room(&folder).map_or(MOST, |room| room.free / 4);
    let (count, chosen) = (draw.seen, draw.take(room.min(MOST)));
    if chosen.is_empty() {
        let _ = files::remove_made(&folder);
        return Ended::with(ended::FAILED, tr!("There is no file that can be tried: they are all empty or very large, or the drive is full."));
    }
    let target = folder.to_string_lossy().into_owned();
    let wanted: Vec<String> = chosen.iter().map(|one| format!("--include={}", copies::literal(&one.path, true))).collect();
    let words = ["restore", &newest.id, "--target", &target].into_iter().chain(wanted.iter().map(String::as_str)).collect::<Vec<_>>();
    let (code, heard) = b.call(pc, password, &words, emit, stopper);
    let results: Vec<(Came, &Saved)> = chosen.iter().map(|one| (came(&folder, one), one)).collect();
    let _ = files::remove_made(&folder);
    if stopper.stopped() {
        return ended::STOPPED.into();
    }
    let of = |kind: Came| results.iter().filter(move |(one, _)| *one == kind).map(|(_, saved)| *saved);
    let missing = of(Came::Missing).next().is_some();
    if code != 0 {
        // a line that was cut for a moment looks the same as a file that is missing there
        if !heard.damaged && !(missing && matches!(b.to, Place::Folder(_))) {
            return b.lost(pc, &heard, emit, stopper);
        }
        if !b.answers(pc, password, stopper) {
            return cut_off(pc, b, emit);
        }
    }
    for saved in of(Came::Missing) {
        emit.line(&tr!("It didn't come back: {path}", path = saved.path));
    }
    for saved in of(Came::Other) {
        emit.line(&tr!("It has the same time and size as the file here, but not the same content: {path}", path = saved.path));
    }
    let (same, older) = (of(Came::Same).count(), of(Came::Older).count());
    emit.line(&trn!("{n} file came back and is the same as the one here.", "{n} files came back and are the same as the ones here.", same));
    if older > 0 && code == 0 {
        emit.line(&trn!(
            "{n} more came back whole. The one here was changed or deleted since then.",
            "{n} more came back whole. The ones here were changed or deleted since then.",
            older
        ));
    }
    let (worked, differs) = (!missing && code == 0, of(Came::Other).next().is_some());
    note_trial(pc, b, worked && !differs, worked && differs);
    if !worked {
        return Ended::with(ended::FAILED, damaged());
    }
    if differs {
        return Ended::with(
            ended::PARTLY,
            tr!("The files came back, but some aren't the same as the ones here. One of the two drives may be failing."),
        );
    }
    let tried = same + older;
    Ended::with(ended::DONE, trn!("{n} of {count} files came back as it was", "{n} of {count} files came back as they were", tried, count))
}

fn damaged() -> String {
    tr!("The backup is damaged, so not everything in it can be brought back. Make a new one at another place, and keep this one until then.")
}

#[cfg(test)]
mod tests;
