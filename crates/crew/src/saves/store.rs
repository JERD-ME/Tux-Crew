// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The copies of the saves: one archive for each game and time, in a folder that the user has chosen. Every program for archives can open them.
//! In each archive, the first file says what it is about, and the folders have names that lead back to the right place on every PC.

use std::collections::{BTreeSet, HashSet};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde_json::{Value, json};
use tar::{Archive, Builder, EntryType, Header};

use super::{Game, LARGE, NAME, look, of_number, one};
use crate::cleanup::shown;
use crate::copies;
use crate::files::{self, room};
use crate::keep;
use crate::pc::{Emit, Pc, Stopper, in_folder};
use crate::steam::library::playing;
use crate::step::{Ended, Fix, Job, ended, job};
use crate::text::{date, human, printable, reason};
use crate::{names, tr, trn};

/// The step that copies all of them.
pub const STEP: &str = "game-saves";
/// The step that brings the saves of one game back.
pub const BACK: &str = "bring-saves-back";
/// So many copies of each game stay, and besides them the last one of each month, for a year.
pub const KEPT: usize = 5;
const MONTHS: usize = 12;
/// In the folder that the user has chosen. When it isn't there, the drive that belongs there isn't connected.
const FOLDER: &str = "Tux Crew game saves";
/// The first file in each archive.
const ABOUT: &str = "tux-crew.json";
const FORM: &str = "%Y-%m-%d %H.%M.%S";
const END: &str = ".tar.gz";

#[derive(Debug, Clone, PartialEq)]
pub struct Copy {
    pub file: PathBuf,
    /// "2026-12-27 18:30:05"
    pub day: String,
    /// The game that it belongs to.
    pub id: String,
    pub number: u32,
    /// Which Steam it was in, see `Game::takes`. Can be empty.
    pub steam: String,
    pub name: String,
    pub digest: String,
    /// The places that its files come from.
    pub roots: Vec<String>,
    /// So many files couldn't be read, and aren't in it.
    pub without: u64,
}

// ---------- where they are ---------------------------------------------------------------

fn file(pc: &Pc) -> PathBuf {
    names::config(pc).join("game-saves.json")
}

/// The folder with all the copies. None: nobody has chosen one yet.
pub fn place(pc: &Pc) -> Option<PathBuf> {
    let data: Value = serde_json::from_slice(&fs::read(file(pc)).ok()?).ok()?;
    Some(PathBuf::from(data.get("folder")?.as_str()?)).filter(|folder| folder.is_absolute()).map(|folder| folder.join(FOLDER))
}

/// chosen: the folder that the user has picked. What is in it already stays, and copies from another PC are taken over.
pub fn set_place(pc: &Pc, chosen: &Path) -> Result<(), String> {
    // somebody can pick the folder that was made here before
    let chosen = if chosen.file_name() == Some(OsStr::new(FOLDER)) { chosen.parent().unwrap_or(chosen) } else { chosen };
    let text = chosen.to_str().filter(|text| !text.chars().any(char::is_control));
    let text = text.ok_or_else(|| tr!("The name of this folder has characters in it that don't work here."))?;
    if let Some(backup) = copies::load(pc)?.into_iter().find(|backup| backup.takes(&copies::Place::Folder(chosen.join(FOLDER)))) {
        return Err(tr!(
            "The backup \"{name}\" keeps its copy in this folder and would take away what isn't its own. Choose another place.",
            name = backup.name
        ));
    }
    fs::DirBuilder::new().recursive(true).mode(0o700).create(chosen.join(FOLDER)).map_err(|e| reason(&e))?;
    files::keep_private(&file(pc), format!("{:#}\n", json!({ "folder": text }))).map_err(|e| reason(&e))
}

/// Why no copy can be made or read now, if so.
pub fn absent(pc: &Pc, place: &Path) -> Option<String> {
    (!place.is_dir()).then(|| tr!("{path} isn't there. Is the drive connected?", path = shown(pc, place)))
}

/// "Neon Town (1091500)": the name is for people, the number is what counts.
fn known_as(place: &Path, id: &str) -> Option<PathBuf> {
    let end = format!(" ({id})");
    in_folder(place).into_iter().find(|path| path.is_dir() && path.file_name().is_some_and(|name| name.to_string_lossy().ends_with(&end)))
}

fn folder_of(place: &Path, game: &Game) -> PathBuf {
    known_as(place, &game.id).unwrap_or_else(|| {
        let name = |c: char| if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c };
        let name: String = printable(&game.name, 80).chars().map(name).collect();
        place.join(format!("{} ({})", name.trim_matches([' ', '.']), game.id))
    })
}

fn is_copy(path: &Path) -> bool {
    let name = path.file_name().and_then(OsStr::to_str).and_then(|name| name.strip_suffix(END));
    let fits = |(c, form): (char, char)| if form == '0' { c.is_ascii_digit() } else { c == form };
    name.is_some_and(|name| name.len() == 19 && name.chars().zip("0000-00-00 00.00.00".chars()).all(fits))
}

/// What the archive says about itself. None: it is damaged, or something else.
fn read(path: &Path) -> Option<Copy> {
    let file = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path).ok()?;
    file.metadata().ok().filter(fs::Metadata::is_file)?;
    let mut archive = Archive::new(GzDecoder::new(BufReader::new(file)));
    let mut first = archive.entries().ok()?.next()?.ok().filter(|first| first.path().is_ok_and(|path| path == Path::new(ABOUT)))?;
    let mut text = vec![];
    first.by_ref().take(1 << 16).read_to_end(&mut text).ok()?;
    let data: Value = serde_json::from_slice(&text).ok()?;
    let word = |name: &str| Some(data.get(name)?.as_str()?.to_string());
    let name = path.file_name()?.to_str()?.strip_suffix(END)?;
    Some(Copy {
        file: path.into(),
        day: name.replace('.', ":"),
        id: word("id")?,
        number: data.get("number")?.as_u64()?.try_into().ok()?,
        steam: word("steam").unwrap_or_default(),
        name: printable(&word("name")?, NAME),
        digest: word("digest")?,
        roots: data.get("roots")?.as_array()?.iter().map(|root| root.as_str().map(String::from)).collect::<Option<_>>()?,
        without: data.get("left out").and_then(Value::as_u64).unwrap_or(0),
    })
}

/// The files in the folder of a game that are copies by their name, the newest first.
fn archives(folder: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = in_folder(folder).into_iter().filter(|path| is_copy(path)).collect();
    found.reverse();
    found
}

/// The copies of this game, the newest first.
pub fn copies(place: &Path, game: &Game) -> Vec<Copy> {
    let of = |id: &str| known_as(place, id).map(|folder| archives(&folder)).unwrap_or_default().into_iter().filter_map(|path| read(&path));
    let mut found: Vec<Copy> = of(&game.id).filter(|copy| game.takes(&copy.steam)).collect();
    // from the time when this Steam was the only one, and had the plain number
    let plain = game.number.to_string();
    if game.id != plain && !game.second {
        found.extend(of(&plain).filter(|copy| copy.steam == game.steam));
        found.sort_by(|a, b| b.day.cmp(&a.day));
    }
    found
}

/// The copies of every game that has some, the newest first.
pub fn list(place: &Path) -> Vec<Vec<Copy>> {
    let all = in_folder(place).into_iter().filter(|path| path.is_dir());
    all.map(|folder| archives(&folder).iter().filter_map(|path| read(path)).collect::<Vec<_>>()).filter(|copies| !copies.is_empty()).collect()
}

// ---------- making one -------------------------------------------------------------------

/// What there is to do for a game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// It has no files that could be saves.
    Nothing,
    /// A copy has all that can be read, as it is now. It needn't be the newest one, as when two PCs share the folder.
    Same,
    /// There is no copy, or an older one.
    Due,
    /// It has so much that it isn't copied without being asked for, each time anew.
    Large,
    /// It has so many files that these can't be saves alone.
    TooMany,
    /// It runs at this moment.
    Open,
}

/// The copy that has the files as they are now.
pub fn same<'a>(game: &Game, copies: &'a [Copy]) -> Option<&'a Copy> {
    let digest = copies.first().map(|_| game.digest_of(game.readable().0.into_iter()))?;
    copies.iter().find(|copy| copy.digest == digest)
}

/// Does it run, or another one that has the same Windows data? Its name. open: the numbers of the games that run.
pub fn runs<'a>(game: &'a Game, open: &[u32]) -> Option<&'a str> {
    let shared = game.shared.iter().map(|(number, name)| (*number, name));
    [(game.number, &game.name)].into_iter().chain(shared).find(|(number, _)| open.contains(number)).map(|(_, name)| name.as_str())
}

/// open: the numbers of the games that run.
pub fn state(game: &Game, copies: &[Copy], open: &[u32]) -> State {
    match () {
        () if game.cut => State::TooMany,
        () if game.files.is_empty() => State::Nothing,
        () if same(game, copies).is_some() => State::Same,
        () if runs(game, open).is_some() => State::Open,
        () if game.size() > LARGE => State::Large,
        () => State::Due,
    }
}

/// Exactly so many bytes, or an error: a file that shrinks while it is read would damage the archive.
struct Exactly<'a, R> {
    from: R,
    left: u64,
    stopper: &'a Stopper,
}
impl<R: Read> Read for Exactly<'_, R> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        if self.stopper.stopped() {
            return Err(io::Error::other(tr!("Stopped.")));
        }
        let most = into.len().min(usize::try_from(self.left).unwrap_or(usize::MAX));
        if most == 0 {
            return Ok(0);
        }
        match self.from.read(&mut into[..most])? {
            0 => Err(io::Error::other(tr!("it was changed at the same moment"))),
            n => {
                self.left -= n as u64;
                Ok(n)
            }
        }
    }
}

fn head(size: u64, time: u64, mode: u32) -> Header {
    let mut head = Header::new_gnu();
    head.set_entry_type(EntryType::Regular);
    head.set_size(size);
    head.set_mtime(time);
    head.set_mode(mode);
    head
}

/// Writes all of it into this new file. The error names the file that was in the way.
fn pack(game: &Game, files: &[&super::File], to: &Path, now: f64, stopper: &Stopper) -> Result<(), (String, io::Error)> {
    let at = |path: &Path| {
        let name = path.to_string_lossy().into_owned();
        move |e: io::Error| (name, e)
    };
    let new = OpenOptions::new().write(true).create_new(true).mode(0o600).open(to).map_err(at(to))?;
    let mut archive = Builder::new(GzEncoder::new(BufWriter::with_capacity(1 << 18, new), Compression::default()));
    let used: BTreeSet<&str> = files.iter().map(|file| &*game.roots[file.root].name).collect();
    let about = json!({
        "app": names::NAME, "copy": "game saves", "form": 1, "id": game.id, "number": game.number, "steam": game.steam, "name": game.name,
        "digest": game.digest_of(files.iter().copied()), "roots": used, "files": files.len(), "left out": game.files.len() - files.len(),
    });
    let text = format!("{about:#}\n");
    archive.append_data(&mut head(text.len() as u64, now as u64, 0o644), ABOUT, text.as_bytes()).map_err(at(to))?;
    for file in files {
        let path = game.path(file);
        let from = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(&path).map_err(at(&path))?;
        let about = from.metadata().map_err(at(&path))?;
        if !about.is_file() {
            return Err(at(&path)(io::Error::other(tr!("it was changed at the same moment"))));
        }
        let name = Path::new(&game.roots[file.root].name).join(&file.path);
        let data = Exactly { from, left: about.len(), stopper };
        archive.append_data(&mut head(about.len(), about.mtime().max(0) as u64, about.mode() & 0o777), name, data).map_err(at(&path))?;
    }
    let mut end = archive.into_inner().and_then(GzEncoder::finish).map_err(at(to))?;
    end.flush().and_then(|()| end.get_ref().sync_all()).map_err(at(to))
}

/// Those that go: not one of the last ones, and not the last one of its month.
fn too_old(all: &[PathBuf]) -> Vec<PathBuf> {
    let month = |path: &Path| path.file_name().unwrap_or_default().to_string_lossy().chars().take(7).collect::<String>();
    let mut months = BTreeSet::new();
    let old = all.iter().enumerate().filter(|(n, path)| {
        let last = months.insert(month(path)) && months.len() <= MONTHS;
        *n >= KEPT && !last
    });
    old.map(|(_, path)| path.clone()).collect()
}

/// The files that are left out. True: there are some.
fn tell_unread(pc: &Pc, game: &Game, shut: &[&super::File], emit: &mut dyn Emit) -> bool {
    for file in shut.iter().take(10) {
        emit.line(&tr!("{path} can't be read, so it is left out.", path = shown(pc, &game.path(file))));
    }
    if shut.len() > 10 {
        emit.line(&trn!("and {n} more", "and {n} more", shut.len() - 10));
    }
    !shut.is_empty()
}

/// Removes what a copy left that was cut off, for instance because the PC went off. Another PC can use the folder too, so what is new stays.
fn tidy(folder: &Path) {
    for one in in_folder(folder) {
        let name = one.file_name().and_then(OsStr::to_str).and_then(|name| name.strip_prefix('.')?.strip_suffix(".part"));
        let ours = name.is_some_and(|name| !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit()));
        let about = one.symlink_metadata().ok().filter(|about| ours && about.is_file());
        let old = about.and_then(|about| about.modified().ok()?.elapsed().ok()).is_some_and(|age| age.as_secs() > 86_400);
        if old {
            let _ = fs::remove_file(one);
        }
    }
}

/// What it saves behind a link in its Windows data.
fn elsewhere(game: &Game) -> Option<String> {
    let name = game.title();
    match () {
        () if game.linked => Some(tr!("{name}: what it saves in its Windows data goes to another folder through a link, and isn't copied.", name)),
        () if game.own => {
            Some(tr!("{name}: in its Windows data, folders such as Documents are your own ones. There, only a folder with its name is copied.", name))
        }
        () => None,
    }
}

/// Copies the saves of one game. spare: a copy that has to stay, because it is still needed.
fn save(pc: &Pc, place: &Path, game: &Game, spare: Option<&Path>, emit: &mut dyn Emit, stopper: &Stopper) -> i32 {
    if let Some(why) = absent(pc, place) {
        emit.line(&why);
        return ended::FAILED;
    }
    let (there, playing) = (copies(place, game), playing(pc));
    match state(game, &there, &playing) {
        State::Nothing => {
            if !game.linked {
                emit.line(&tr!("{name}: no saves were found.", name = game.title()));
            }
            return if game.linked { ended::PARTLY } else { ended::DONE };
        }
        State::Same => {
            let day = same(game, &there).map(|copy| copy.day.clone()).unwrap_or_default();
            emit.line(&tr!("{name}: nothing has changed since the copy of {day}.", name = game.title(), day));
            return if tell_unread(pc, game, &game.readable().1, emit) { ended::PARTLY } else { ended::DONE };
        }
        State::TooMany => {
            emit.line(&tr!("{name}: there are too many files for saves alone. The page Backups can copy the whole folder.", name = game.name));
            return ended::FAILED;
        }
        State::Open => {
            let name = runs(game, &playing).unwrap_or(&game.name);
            emit.line(&tr!("{name} is running. Close it first, so that its saves are complete.", name));
            return ended::BLOCKED;
        }
        State::Large | State::Due => {}
    }
    let (files, shut) = game.readable();
    let part = tell_unread(pc, game, &shut, emit);
    if files.is_empty() {
        return ended::FAILED;
    }
    let size: u64 = files.iter().map(|file| file.size).sum();
    if room(place).is_ok_and(|room| room.free < size) {
        emit.line(&tr!("There isn't enough room for it there."));
        return ended::FAILED;
    }
    let folder = folder_of(place, game);
    // never over another one, such as the one that is about to be put back
    let to = (0..).map(|later| folder.join(date(pc.now() + later as f64, FORM) + END)).find(|to| to.symlink_metadata().is_err());
    let to = to.unwrap_or_default();
    let new = folder.join(format!(".{}.part", std::process::id()));
    let _ = fs::remove_file(&new); // from a run that was cut off
    tidy(&folder);
    let made = fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder).map_err(|e| (folder.to_string_lossy().into_owned(), e));
    let done = made.and_then(|()| pack(game, &files, &new, pc.now(), stopper));
    let done = done.and_then(|()| fs::rename(&new, &to).map_err(|e| (to.to_string_lossy().into_owned(), e)));
    if let Err((path, e)) = done {
        let _ = fs::remove_file(&new);
        if stopper.stopped() {
            return ended::STOPPED;
        }
        emit.line(&tr!("{name} couldn't be saved. {path}: {e}", name = game.name, path = shown(pc, Path::new(&path)), e = reason(&e)));
        return ended::FAILED;
    }
    let n = files.len();
    let words = trn!("{n} file, {size}", "{n} files, {size}", n, size = human(size));
    emit.line(&format!("{}: {words} -> {}", game.title(), shown(pc, &to)));
    match keep::guard(pc) {
        Ok(never) => {
            // another Steam can have some in the same folder, and those are counted for themselves
            let mine = |path: &PathBuf| read(path).is_none_or(|copy| game.takes(&copy.steam));
            let mine: Vec<PathBuf> = archives(&folder).into_iter().filter(mine).collect();
            // by a clock that was wrong, the new one can look older than the others
            for path in too_old(&mine).iter().filter(|path| **path != to && Some(path.as_path()) != spare && !never.covers(path)) {
                if fs::remove_file(path).is_ok() {
                    emit.line(&tr!("An old copy went: {path}", path = shown(pc, path)));
                }
            }
        }
        Err(why) => emit.line(&tr!("The old copies stay: {why}", why = why.to_string())),
    }
    if part { ended::PARTLY } else { ended::DONE }
}

/// Copies the saves of this game as they are now.
pub fn back_up(pc: &Pc, place: &Path, id: &str, emit: &mut dyn Emit, stopper: &Stopper) -> Ended {
    match one(pc, id, &|| stopper.stopped()) {
        _ if stopper.stopped() => ended::STOPPED.into(),
        Some(game) => {
            elsewhere(&game).iter().for_each(|words| emit.line(words));
            save(pc, place, &game, None, emit, stopper).into()
        }
        None => {
            emit.line(&tr!("It isn't there any more."));
            ended::FAILED.into()
        }
    }
}

/// Copies those of all games that have changed.
pub fn run_all(pc: &Pc, emit: &mut dyn Emit, stopper: &Stopper) -> Ended {
    let Some(place) = place(pc) else { return Ended::with(ended::FAILED, tr!("No folder for the copies is chosen yet.")) };
    if let Some(why) = absent(pc, &place) {
        emit.line(&why);
        return Ended::with(ended::HELD, tr!("the drive for the copies isn't connected")); // these words can be in a notification
    }
    emit.line(&tr!("Looking for game saves…"));
    let (mut done, mut same, mut failed, mut open, mut part, mut linked) = (0, 0, 0, 0, 0, 0);
    for game in look(pc, &|| stopper.stopped()) {
        if stopper.stopped() {
            break;
        }
        let what = state(&game, &copies(&place, &game), &playing(pc));
        linked += i32::from(game.linked);
        elsewhere(&game).iter().for_each(|words| emit.line(words));
        match what {
            State::Nothing => {}
            State::Same if game.readable().1.is_empty() => same += 1,
            State::Large => {
                let size = human(game.size());
                emit.line(&tr!("{name} has {size}, so it isn't copied by itself. The page Game saves can do it.", name = game.title(), size));
            }
            _ => match save(pc, &place, &game, None, emit, stopper) {
                ended::DONE => done += 1,
                ended::PARTLY => part += 1,
                ended::BLOCKED => open += 1,
                _ if what == State::TooMany => {} // it stays like that, and there is nothing to do about it here
                _ => failed += 1,
            },
        }
    }
    if stopper.stopped() {
        return ended::STOPPED.into();
    }
    let mut words = vec![trn!("the saves of {n} game were copied", "the saves of {n} games were copied", done)];
    if same > 0 {
        words.push(trn!("{n} has not changed", "{n} have not changed", same));
    }
    if open > 0 {
        words.push(trn!("{n} is running", "{n} are running", open));
    }
    if part > 0 {
        words.push(trn!("of {n}, some files couldn't be read", "of {n}, some files couldn't be read", part));
    }
    if linked > 0 {
        words.push(trn!("{n} saves somewhere else", "{n} save somewhere else", linked));
    }
    if failed > 0 {
        words.push(trn!("{n} didn't work", "{n} didn't work", failed));
    }
    Ended::with(if failed + part > 0 { ended::PARTLY } else { ended::DONE }, words.join(", "))
}

/// All of them as one step, for the schedule and for profiles. None: no folder is chosen yet.
pub fn step(pc: &Pc) -> Option<Fix> {
    let place = place(pc)?;
    let stopper = Stopper::default();
    let stop = Some(stopper.clone());
    let note = tr!("Saves and settings of your games in Steam that have changed. The copies go to {place}", place = shown(pc, &place));
    let work: Job = Arc::new(move |pc, emit| run_all(pc, emit, &stopper));
    Some(Fix { stop, ..Fix::own(STEP, tr!("Back up your game saves"), note, work) })
}

// ---------- the way back ----------------------------------------------------------------

/// Where the files of this root go on this PC. The error says why that isn't possible. Nothing: that part has no place here.
fn target(game: &Game, name: &str) -> Result<PathBuf, String> {
    if let Some(root) = game.roots.iter().find(|root| root.name == name) {
        return Ok(root.folder.clone());
    }
    // what Steam keeps for an account goes back when that account is on this PC, also when this game has nothing there yet
    let account = name.strip_prefix("steam/").filter(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()));
    let there = account.map(|account| game.home.join("userdata").join(account)).filter(|folder| folder.is_dir());
    match there {
        Some(there) => Ok(there.join(game.number.to_string())),
        None if name == "windows" => {
            Err(tr!("Start {name} once and close it, so that Steam makes its folder. Then bring its saves back.", name = game.name))
        }
        None => Err(String::new()),
    }
}

fn in_the_way() -> String {
    tr!("a link or a file is in the way")
}

/// Does something stand in the way to this file? Nothing goes through a link, which can lead to anything else. passes: but through these.
fn is_blocked(folder: &Path, path: &Path, passes: &dyn Fn(&Path) -> bool) -> bool {
    let mut ways: Vec<&Path> = path.ancestors().skip(1).filter(|way| !way.as_os_str().is_empty()).collect();
    ways.reverse();
    let bad = |way: &&Path| {
        let here = folder.join(way);
        here.symlink_metadata().is_ok_and(|about| !(about.is_dir() || about.is_symlink() && here.is_dir() && passes(way)))
    };
    ways.iter().any(bad)
}

/// Puts one file in its place, as a whole or not at all. mode: what it had before, for one that isn't there now.
fn put(from: &mut impl Read, folder: &Path, path: &Path, passes: &dyn Fn(&Path) -> bool, time: u64, mode: u32) -> io::Result<()> {
    if is_blocked(folder, path, passes) {
        return Err(io::Error::other(in_the_way()));
    }
    let here = folder.join(path.parent().unwrap_or(Path::new("")));
    fs::create_dir_all(&here)?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let (to, part) = (here.join(name), here.join(format!(".tux-crew-{}.part", std::process::id())));
    if to.symlink_metadata().is_ok_and(|about| !about.is_file()) {
        return Err(io::Error::other(tr!("a link or a folder is in the way")));
    }
    let _ = fs::remove_file(&part);
    let mode = to.metadata().map_or(mode & 0o644, |about| about.permissions().mode() & 0o777);
    let mut write = || -> io::Result<()> {
        let mut new = OpenOptions::new().write(true).create_new(true).open(&part)?;
        io::copy(from, &mut new)?;
        new.set_permissions(fs::Permissions::from_mode(mode | 0o600))?;
        if let Some(time) = UNIX_EPOCH.checked_add(Duration::from_secs(time)) {
            let _ = new.set_modified(time); // some drives don't know every time, and the file is what counts
        }
        new.sync_all()?;
        fs::rename(&part, &to)
    };
    write().inspect_err(|_| drop(fs::remove_file(&part)))
}

fn open(pc: &Pc, game: &Game) -> Option<String> {
    runs(game, &playing(pc)).map(str::to_string)
}

/// What a copy is about to be brought back into.
struct Way {
    game: Game,
    targets: Vec<(String, Result<PathBuf, String>)>,
    never: keep::Guard,
}

/// What happens to one file of the archive.
enum Fate {
    Goes {
        root: String,
        folder: PathBuf,
        inside: PathBuf,
    },
    /// It has no place on this PC.
    Homeless,
    /// Why this file stays as it is now, or isn't made.
    Stays(PathBuf, String),
}

impl Way {
    /// The game as it is now. The error is the code for the end, and why.
    fn new(pc: &Pc, copy: &Copy, stopper: &Stopper) -> Result<Way, (i32, String)> {
        let stop = || stopper.stopped();
        let all: Vec<Game> = of_number(pc, copy.number, &stop).into_iter().filter(|game| game.installed).collect();
        let same = all.iter().find(|game| game.id == copy.id && game.takes(&copy.steam));
        let same = same.or_else(|| all.iter().find(|game| !game.second && !copy.steam.is_empty() && game.steam == copy.steam));
        let game = same.or_else(|| all.iter().find(|game| game.id == copy.number.to_string())).cloned();
        if stopper.stopped() {
            return Err((ended::STOPPED, String::new()));
        }
        let Some(game) = game else {
            return Err((
                ended::BLOCKED,
                tr!("{name} isn't installed here. Install it in Steam and start it once. Then bring its saves back.", name = copy.name),
            ));
        };
        if let Some(name) = open(pc, &game) {
            return Err((ended::BLOCKED, tr!("{name} is running. Close it first.", name)));
        }
        let targets: Vec<(String, Result<PathBuf, String>)> = copy.roots.iter().map(|name| (name.clone(), target(&game, name))).collect();
        if let Some(why) = targets.iter().find_map(|(_, to)| to.as_ref().err().filter(|why| !why.is_empty())) {
            return Err((ended::BLOCKED, why.clone()));
        }
        let never = keep::guard(pc).map_err(|e| (ended::KEPT, e.to_string()))?;
        Ok(Way { game, targets, never })
    }

    /// The files that are there now and have a copy, or get one before anything is changed.
    fn copied(&self) -> HashSet<PathBuf> {
        self.game.readable().0.into_iter().map(|file| self.game.path(file)).collect()
    }

    /// An archive can come from somebody else, and a list of Steam that was there on the day of the copy can be missing now. So a file only goes
    /// where the search would find it, and only replaces one that has a copy.
    fn fate(&self, path: &Path, copied: &HashSet<PathBuf>) -> Fate {
        let part = self.targets.iter().find_map(|(name, to)| Some((name, to, path.strip_prefix(name).ok()?)));
        let Some((name, to, inside)) = part else { return Fate::Homeless };
        let Ok(folder) = to else { return Fate::Homeless };
        let to = folder.join(inside);
        match () {
            () if !self.game.rules.allow(name, inside) => Fate::Stays(to, tr!("this game isn't known to keep saves there")),
            () if self.never.covers(&to) => Fate::Stays(to, keep::stays()),
            () if is_blocked(folder, inside, &|way| self.game.rules.may_lead_away(name, way)) => Fate::Stays(to, in_the_way()),
            () if to.symlink_metadata().is_ok() && !copied.contains(&to) => Fate::Stays(to, tr!("what is there now has no copy")),
            () => Fate::Goes { root: name.clone(), folder: folder.clone(), inside: inside.into() },
        }
    }

    fn tell_homeless(&self, emit: &mut dyn Emit) {
        for (name, _) in self.targets.iter().filter(|(_, to)| to.is_err()) {
            emit.line(&match name.starts_with("steam/") {
                true => tr!("What belongs to another account of Steam is left out."),
                false => tr!("What belongs into the folder {name} is left out: it isn't there.", name),
            });
        }
    }
}

/// Goes through the files of an archive. each: false ends it.
fn unpack(copy: &Copy, each: &mut dyn FnMut(&Path, &mut tar::Entry<'_, GzDecoder<BufReader<File>>>) -> bool) -> io::Result<()> {
    let mut archive = Archive::new(GzDecoder::new(BufReader::new(File::open(&copy.file)?)));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let plain = path.components().all(|part| matches!(part, Component::Normal(_)));
        if path != Path::new(ABOUT) && entry.header().entry_type() == EntryType::Regular && plain && !each(&path, &mut entry) {
            break;
        }
    }
    Ok(())
}

fn damaged(e: &io::Error) -> String {
    tr!("The copy is damaged, so the rest is missing: {e}", e = reason(e))
}

/// Lists what would happen to which file, and changes nothing.
fn list_back(pc: &Pc, copy: &Copy, emit: &mut dyn Emit, stopper: &Stopper) -> i32 {
    const MOST: usize = 300;
    let way = match Way::new(pc, copy, stopper) {
        Ok(way) => way,
        Err((code, why)) => {
            emit.line(&why);
            return code;
        }
    };
    way.tell_homeless(emit);
    if !way.game.shared.is_empty() {
        let names = way.game.shared.iter().map(|(_, name)| name.clone()).collect::<Vec<_>>().join(", ");
        emit.line(&tr!("It has the same Windows data as {names}. The saves of these games in the copy go back as well.", names));
    }
    let copied = way.copied();
    let (mut replaced, mut new, mut stay) = (vec![], vec![], vec![]);
    let end = unpack(copy, &mut |path, entry| {
        let about = format!("{}, {}", human(entry.size()), date(entry.header().mtime().unwrap_or_default() as f64, "%Y-%m-%d %H:%M"));
        match way.fate(path, &copied) {
            Fate::Goes { folder, inside, .. } => {
                let to = folder.join(inside);
                let list = if copied.contains(&to) { &mut replaced } else { &mut new };
                list.push(format!("{}  {about}", shown(pc, &to)));
            }
            Fate::Homeless => {}
            Fate::Stays(to, why) => stay.push(format!("{}: {why}", shown(pc, &to))),
        }
        !stopper.stopped()
    });
    if stopper.stopped() {
        return ended::STOPPED;
    }
    if let Err(e) = &end {
        emit.line(&damaged(e));
        return ended::FAILED;
    }
    if replaced.is_empty() && new.is_empty() {
        emit.line(&tr!("There is nothing in this copy that could go back."));
        stay.iter().take(MOST).for_each(|row| emit.line(&format!("  {row}")));
        return ended::BLOCKED;
    }
    let mut tell = |title: String, rows: &[String]| {
        if !rows.is_empty() {
            emit.line(&title);
            rows.iter().take(MOST).for_each(|row| emit.line(&format!("  {row}")));
            if rows.len() > MOST {
                emit.line(&format!("  {}", trn!("and {n} more", "and {n} more", rows.len() - MOST)));
            }
        }
    };
    tell(
        trn!(
            "{n} file is replaced. What is there now is copied first:",
            "{n} files are replaced. What is there now is copied first:",
            replaced.len()
        ),
        &replaced,
    );
    tell(trn!("{n} file is made anew:", "{n} files are made anew:", new.len()), &new);
    tell(trn!("{n} file is left out:", "{n} files are left out:", stay.len()), &stay);
    ended::DONE
}

/// Puts the files of this copy back. What is there now is copied first, and files that aren't in the copy stay.
pub fn back(pc: &Pc, place: &Path, copy: &Copy, emit: &mut dyn Emit, stopper: &Stopper) -> Ended {
    let way = match Way::new(pc, copy, stopper) {
        Ok(way) => way,
        Err((code, why)) => {
            emit.line(&why);
            return code.into();
        }
    };
    let game = &way.game;
    if !game.files.is_empty() {
        emit.line(&tr!("First a copy of what is there now."));
        let code = save(pc, place, game, Some(&copy.file), emit, stopper);
        // files that can't be read aren't replaced either
        if ![ended::DONE, ended::PARTLY].contains(&code) {
            emit.line(&tr!("So nothing was changed."));
            return code.into();
        }
        // that can have taken minutes
        if let Some(name) = open(pc, game) {
            emit.line(&tr!("{name} is running. Close it first, so that its saves are complete.", name));
            emit.line(&tr!("So nothing was changed."));
            return ended::BLOCKED.into();
        }
    }
    way.tell_homeless(emit);
    let copied = way.copied();
    let (mut done, mut failed, mut left) = (0, 0, 0);
    let end = unpack(copy, &mut |path, entry| {
        if stopper.stopped() {
            return false;
        }
        match way.fate(path, &copied) {
            Fate::Homeless => left += 1,
            Fate::Stays(to, why) => {
                left += 1;
                emit.line(&tr!("{path} is left out: {why}.", path = shown(pc, &to), why));
            }
            Fate::Goes { root, folder, inside } => {
                let passes = |folder: &Path| way.game.rules.may_lead_away(&root, folder);
                let (time, mode) = (entry.header().mtime().unwrap_or_default(), entry.header().mode().unwrap_or(0o600));
                match put(entry, &folder, &inside, &passes, time, mode) {
                    Ok(()) => done += 1,
                    Err(e) => {
                        failed += 1;
                        emit.line(&format!("{}: {}", shown(pc, &folder.join(&inside)), reason(&e)));
                    }
                }
            }
        }
        true
    });
    emit.line(&trn!("{n} file is back as it was on {day}.", "{n} files are back as they were on {day}.", done, day = copy.day));
    if left > 0 {
        emit.line(&trn!("{n} file was left out.", "{n} files were left out.", left));
    }
    if let Err(e) = &end {
        emit.line(&damaged(e));
        return ended::FAILED.into();
    }
    if stopper.stopped() {
        return ended::STOPPED.into();
    }
    if game.cloud || copy.roots.iter().any(|root| root.starts_with("steam/")) {
        emit.line(&tr!("If Steam asks at the next start which saves to use, choose the ones on this PC, not those in the cloud."));
    }
    match () {
        () if done == 0 => ended::FAILED.into(),
        () if failed > 0 || left > 0 => ended::PARTLY.into(),
        () => ended::DONE.into(),
    }
}

/// The step for that: first the list of what would happen to which file, and then the question. name: of the game, as the page shows it.
pub fn bring_back(place: &Path, copy: &Copy, name: &str) -> Fix {
    let stopper = Stopper::default();
    let (stop, for_list, for_act) = (stopper.clone(), copy.clone(), (place.to_path_buf(), copy.clone()));
    let looks = stopper.clone();
    let preview = job(move |pc, emit| list_back(pc, &for_list, emit, &looks));
    let work: Job = Arc::new(move |pc, emit| back(pc, &for_act.0, &for_act.1, emit, &stopper));
    let note = tr!(
        "The files become as they were on {day}. What is there now is copied first, and files that aren't in the copy stay. Close the game before you go on.",
        day = copy.day
    );
    let title = tr!("Bring the saves of {name} back", name);
    Fix { stop: Some(stop), preview: Some(preview), has_preview: true, ..Fix::own(BACK, title, note, work) }
}
