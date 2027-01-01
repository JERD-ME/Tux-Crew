// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What games of Steam that aren't installed any more have left: the folder that Proton made for each, which can hold the only copy of its saves,
//! and its shader cache. Which games are installed has to be certain. As soon as one list can't be read or one library isn't there, nothing is
//! offered.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::library::{self, NAME, slurp};
use super::{appinfo, homes, libraries, shortcuts, vdf};
use crate::cleanup::{self, Group, Id, Programs, Stat, delete_below, shown, walk};
use crate::files::{self, mounted_in, real_path};
use crate::keep;
use crate::leftovers::{Unknown, not_mounted};
use crate::pc::{Emit, Pc, in_folder};
use crate::saves::{self, Game};
use crate::step::{Fix, ended, job};
use crate::text::{date, human, printable, reason};
use crate::{names, tr};

/// What is in a library for each game, by the names of the folders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Proton,
    Shaders,
}

impl Part {
    fn folder(self) -> &'static str {
        match self {
            Part::Proton => "compatdata",
            Part::Shaders => "shadercache",
        }
    }
}

#[derive(Default)]
pub struct Found {
    pub fixes: Vec<Fix>,
    /// Bytes of all of them.
    pub size: u64,
    /// Those whose saves have no copy, or an older one, by the names that the page Game saves knows them by.
    pub unsaved: Vec<String>,
    /// Why nobody knows which have a copy, if so: their drive isn't connected.
    pub away: Option<String>,
    /// So many are on the never-touch list or have something mounted in them.
    pub kept: usize,
}

/// The libraries of every Steam on this PC, and the numbers of all that is installed or was added by hand.
struct Sure {
    libraries: Vec<PathBuf>,
    numbers: BTreeSet<u32>,
    names: HashMap<u32, String>,
    /// Where the folders of the installed ones really are. Two games can share one through a link.
    used: BTreeSet<PathBuf>,
}

impl Sure {
    fn uses(&self, path: &Path) -> bool {
        let path = real_path(path);
        self.used.iter().any(|used| used.starts_with(&path) || path.starts_with(used))
    }
}

/// Why it isn't certain what is installed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Unsure {
    pub why: String,
    /// A library that Steam doesn't list any more and that isn't there. Only the user knows whether it comes back.
    pub gone: Option<PathBuf>,
}
impl From<String> for Unsure {
    fn from(why: String) -> Unsure {
        Unsure { why, gone: None }
    }
}

fn unread(pc: &Pc, path: &Path) -> String {
    tr!("{file} couldn't be read", file = shown(pc, path))
}

/// Is it there? A link to a drive that isn't connected, or a folder that nobody may look into, is no answer.
fn is_there(pc: &Pc, path: &Path) -> Result<bool, String> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        about => about.and_then(|_| path.metadata()).map(|_| true).map_err(|_| unread(pc, path)),
    }
}

// ---------- libraries that come and go ----------------------------------------------------

/// Steam takes a memory card off its list when the card is taken out. So the app keeps the libraries in mind that it has seen.
fn memory(pc: &Pc) -> PathBuf {
    names::config(pc).join("game-libraries.json")
}

/// The numbers that Steam gave to the libraries seen in this place: two cards can come up under the same name.
type Memory = BTreeMap<PathBuf, BTreeSet<String>>;

fn remembered(pc: &Pc) -> Result<Memory, String> {
    let file = memory(pc);
    let read = |data: &[u8]| {
        let plain = |_| serde_json::from_slice::<BTreeSet<PathBuf>>(data).map(|all| all.into_iter().map(|one| (one, BTreeSet::new())).collect());
        serde_json::from_slice(data).or_else(plain)
    };
    match fs::read(&file) {
        Ok(data) => read(&data).map_err(|_| unread(pc, &file)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Memory::new()),
        Err(_) => Err(unread(pc, &file)),
    }
}

fn keep_in_mind(pc: &Pc, all: &Memory) -> Result<(), String> {
    files::keep_private(&memory(pc), format!("{}\n", serde_json::json!(all))).map_err(|e| reason(&e))
}

/// What Steam calls this library in the library itself.
fn number_of(library: &Path) -> Option<String> {
    let nodes = vdf::read(&slurp(&library.join("libraryfolder.vdf"))?)?;
    vdf::table(&nodes, &["libraryfolder"])?.word("contentid").filter(|number| !number.is_empty()).map(String::from)
}

/// Notes the libraries outside of Steam's own folders that are there now.
pub fn remember(pc: &Pc) {
    let homes = homes(pc);
    let there = homes.iter().flat_map(|home| libraries(pc, home)).filter(|one| !homes.contains(one) && one.join("steamapps").is_dir());
    let Ok(old) = remembered(pc) else { return };
    let mut all = old.clone();
    for library in there {
        let number = number_of(&library);
        all.entry(library).or_default().extend(number);
    }
    if all != old {
        let _ = keep_in_mind(pc, &all); // without it, the page asks for all drives all the same
    }
}

/// The user says that this library doesn't come back. If another one is in its place, that one stays in mind.
pub fn forget(pc: &Pc, library: &Path) -> Result<(), String> {
    let mut all = remembered(pc)?;
    all.remove(library);
    if library.join("steamapps").is_dir() {
        all.insert(library.into(), number_of(library).into_iter().collect());
    }
    keep_in_mind(pc, &all)
}

// ---------- what is certain ----------------------------------------------------------------

/// The error says what isn't certain.
fn sure(pc: &Pc) -> Result<Sure, Unsure> {
    let mut all = Sure { libraries: vec![], numbers: BTreeSet::new(), names: HashMap::new(), used: BTreeSet::new() };
    // a whole Steam can be on another drive, and link to a library here
    for place in super::PLACES.iter().map(|place| pc.home.join(place)) {
        let leads_out = |to: PathBuf| to.is_absolute() && !to.starts_with(&pc.home);
        if fs::read_link(&place).is_ok_and(leads_out) {
            is_there(pc, &place)?;
        }
    }
    let number = |name: &std::ffi::OsStr| name.to_str()?.strip_prefix("appmanifest_")?.strip_suffix(".acf")?.parse::<u32>().ok();
    for home in homes(pc) {
        let lists = ["steamapps/libraryfolders.vdf", "config/libraryfolders.vdf"].map(|list| home.join(list));
        let there: Vec<&PathBuf> = lists.iter().filter(|list| list.symlink_metadata().is_ok()).collect();
        if there.is_empty() {
            return Err(unread(pc, &lists[0]).into());
        }
        for list in there {
            // in an older form, the path stands right behind the number
            let is_old = |line: &vdf::Node| line.text().is_some() && line.name.bytes().all(|b| b.is_ascii_digit());
            let nodes = slurp(list).and_then(|file| vdf::read(&file)).unwrap_or_default();
            let good = vdf::table(&nodes, &["libraryfolders"]).is_some_and(|all| !all.nodes().iter().any(is_old));
            if !good {
                return Err(unread(pc, list).into());
            }
        }
        for library in libraries(pc, &home) {
            let away = match not_mounted(pc, &library) {
                Ok(away) => away.is_some(),
                Err(Unknown(why)) => return Err(why.into()),
            };
            let folder = library.join("steamapps");
            let files = match fs::read_dir(&folder).and_then(|all| all.map(|one| one.map(|one| one.file_name())).collect::<Result<Vec<_>, _>>()) {
                Ok(files) if !away => files,
                Err(e) if e.kind() != ErrorKind::NotFound => return Err(unread(pc, &folder).into()),
                _ => {
                    return Err(tr!(
                        "the library {path} isn't there. Connect its drive, or remove it from Steam's settings, Storage",
                        path = shown(pc, &library)
                    )
                    .into());
                }
            };
            all.numbers.extend(files.iter().filter_map(|name| number(name)));
            if !all.libraries.contains(&library) {
                all.libraries.push(library);
            }
        }
        let users = home.join("userdata");
        let users = match is_there(pc, &users)? {
            true => fs::read_dir(&users).and_then(|all| all.map(|one| one.map(|one| one.path())).collect::<Result<Vec<_>, _>>()),
            false => Ok(vec![]),
        }
        .map_err(|_| unread(pc, &users))?;
        for user in users {
            let file = user.join("config/shortcuts.vdf");
            if !is_there(pc, &user)? || !is_there(pc, &user.join("config"))? || !is_there(pc, &file)? {
                continue;
            }
            let data = slurp(&file).ok_or_else(|| unread(pc, &file))?;
            all.numbers.extend(shortcuts::numbers(&data).ok_or_else(|| unread(pc, &file))?);
        }
        // what they were called: Steam still knows many
        let wanted = numbers_in(&libraries(pc, &home)).difference(&all.numbers).copied().collect();
        let known = appinfo::read(&home.join("appcache/appinfo.vdf"), &wanted).unwrap_or_default();
        let named = known.apps.into_iter().map(|(number, about)| (number, printable(about.name.trim(), NAME)));
        all.names.extend(named.filter(|(_, name)| !name.is_empty()));
    }
    for (library, seen) in remembered(pc)? {
        if number_of(&library).is_some_and(|now| seen.iter().any(|one| *one != now)) {
            let path = shown(pc, &library);
            let why = tr!("another library was in the place {path} before, and it isn't there now. Connect its drive or card", path);
            return Err(Unsure { why, gone: Some(library) });
        }
        if all.libraries.contains(&library) {
            continue;
        }
        // also when the reading ends in the middle: every game that is missing in this list would count as gone
        match fs::read_dir(library.join("steamapps")).and_then(|files| files.map(|one| one.map(|one| one.file_name())).collect::<Result<Vec<_>, _>>())
        {
            // Steam doesn't list it any more, but the games are there
            Ok(files) => all.numbers.extend(files.iter().filter_map(|name| number(name))),
            Err(_) => {
                let why =
                    tr!("the library {path} was there before, and Steam doesn't list it now. Connect its drive or card", path = shown(pc, &library));
                return Err(Unsure { why, gone: Some(library) });
            }
        }
    }
    let used = folders(&all.libraries).filter(|(_, number, _)| all.numbers.contains(number));
    all.used = used.flat_map(|(_, _, path)| [real_path(&path), real_path(&path.join("pfx"))]).collect();
    Ok(all)
}

fn folders(libraries: &[PathBuf]) -> impl Iterator<Item = (Part, u32, PathBuf)> + '_ {
    let parts = libraries.iter().flat_map(|library| [Part::Proton, Part::Shaders].map(|part| (part, library.join("steamapps").join(part.folder()))));
    parts.flat_map(|(part, folder)| in_folder(&folder).into_iter().filter_map(move |path| Some((part, saves::number_of(&path)?, path))))
}

fn numbers_in(libraries: &[PathBuf]) -> BTreeSet<u32> {
    folders(libraries).map(|(_, number, _)| number).collect()
}

/// A real folder on the same disk as the one that it is in.
fn is_plain(path: &Path) -> bool {
    let device = |p: &Path| p.metadata().ok().map(|about| Stat::from(&about).dev);
    Stat::of(path).is_ok_and(|about| about.is_dir() && Some(about.dev) == path.parent().and_then(device))
}

fn open_inside(pc: &Pc, path: &Path, now: &Programs) -> bool {
    walk(pc, path, 0.0, &std::collections::HashSet::new()).any(|(_, about)| now.in_use().contains(&about.id()))
}

/// Everything is looked at again. The error says why it stays.
fn may_go(pc: &Pc, number: u32, path: &Path) -> Result<(), String> {
    let all = sure(pc).map_err(|not| tr!("Nothing was deleted: {e}.", e = not.why))?;
    let name = shown(pc, path);
    if all.numbers.contains(&number) {
        return Err(tr!("The game that {path} belongs to is installed now, so it stays.", path = name));
    }
    if !is_plain(path) || !folders(&all.libraries).any(|(_, _, one)| one == path) {
        return Err(tr!("{path} is gone, or not a normal folder any more.", path = name));
    }
    if all.uses(path) {
        return Err(tr!("An installed game uses {path} through a link, so it stays.", path = name));
    }
    if mounted_in(pc, path) {
        return Err(tr!("Another disk or folder is mounted in {path}, so it stays.", path = name));
    }
    if library::playing(pc).contains(&number) || open_inside(pc, path, &Programs::now(pc)) {
        return Err(tr!("A program has files in {path} open, so it stays.", path = name));
    }
    Ok(())
}

/// What there is to say about the saves in such a folder: lines for the list, and whether they have a copy as they are now.
/// games: what the page Game saves knows, which can be more than what is in this folder.
fn about_saves(pc: &Pc, path: &Path, games: &[Game]) -> (Vec<String>, bool) {
    let game = saves::in_prefix(path, &|| false);
    let Some(newest) = game.newest() else { return (vec![], true) };
    let mut lines = vec![tr!(
        "Saves or settings in it: {size}, last changed {time}: {folders}",
        size = human(game.size()),
        time = date(newest as f64, "%Y-%m-%d"),
        folders = game.folders().iter().take(4).cloned().collect::<Vec<_>>().join(", ")
    )];
    let known = of_folder(games, path);
    if let Some(why) = away(pc) {
        lines.push(tr!("Whether they have a copy isn't known: {why}", why));
        return (lines, false);
    }
    let copies = saves::place(pc).zip(known).map(|(place, game)| saves::copies(&place, game)).unwrap_or_default();
    let whole = known.map(Game::digest).and_then(|digest| copies.iter().find(|copy| copy.without == 0 && copy.digest == digest));
    let same = whole.is_some();
    lines.push(match whole.or(copies.first()) {
        Some(copy) if same => tr!("They have a copy on the page Game saves, of {day}.", day = copy.day),
        Some(copy) if copy.without > 0 => {
            tr!("Their copy of {day} isn't complete, because some files couldn't be read.", day = copy.day)
        }
        Some(copy) => tr!("They have changed since their copy of {day}.", day = copy.day),
        None => tr!("They have NO copy on the page Game saves."),
    });
    (lines, same)
}

/// Why the copies can't be looked at now, if somebody has chosen a folder for them.
fn away(pc: &Pc) -> Option<String> {
    saves::absent(pc, &saves::place(pc)?)
}

fn of_folder<'a>(games: &'a [Game], path: &Path) -> Option<&'a Game> {
    let path = real_path(path);
    games.iter().find(|game| game.roots.iter().any(|root| ["windows", "wine"].contains(&&*root.name) && real_path(&root.folder).starts_with(&path)))
}

fn as_fix(pc: &Pc, part: Part, number: u32, path: &Path, name: &str, size: u64, games: &[Game]) -> (Fix, bool) {
    let approved: Arc<Mutex<Option<Id>>> = Arc::default(); // the folder that was shown
    let (for_list, for_act) = ((path.to_path_buf(), approved.clone()), (path.to_path_buf(), approved));
    let preview = job(move |pc, emit| {
        let (path, approved) = &for_list;
        let mut approved = approved.lock().unwrap_or_else(|e| e.into_inner());
        *approved = None;
        if let Err(why) = may_go(pc, number, path) {
            emit.line(&why);
            return ended::BLOCKED;
        }
        *approved = Stat::of(path).ok().map(|about| about.id());
        emit.line(&format!("{}  {}", shown(pc, path), human(size)));
        if part == Part::Proton {
            about_saves(pc, path, &saves::of_number(pc, number, &|| false)).0.iter().for_each(|line| emit.line(&format!("  {line}")));
        }
        ended::DONE
    });
    let act = job(move |pc, emit: &mut dyn Emit| {
        let (path, approved) = &for_act;
        let wanted = approved.lock().unwrap_or_else(|e| e.into_inner()).take(); // one approval is good for one deletion
        let fine = may_go(pc, number, path);
        if let Err(why) = &fine {
            emit.line(why);
        }
        if wanted.is_none() || fine.is_err() {
            return ended::BLOCKED;
        }
        if Stat::of(path).ok().map(|about| about.id()) != wanted {
            emit.line(&tr!("{path} is not the folder that was shown, so it stays.", path = shown(pc, path)));
            return ended::BLOCKED;
        }
        let Some(library) = path.parent() else { return ended::FAILED };
        delete_below(pc, library, std::slice::from_ref(path), 0.0, emit)
    });
    let where_ = shown(pc, path);
    let (title, note, group, lost, saved) = match part {
        Part::Shaders => {
            let note = tr!("{path}. Steam makes it again if you install the game again.", path = where_);
            (tr!("{name}: shader cache", name), note, cleanup::Group::default(), false, true)
        }
        Part::Proton => {
            let (lines, saved) = about_saves(pc, path, games);
            let none = || tr!("No saves were found in the usual places, but some games keep them elsewhere in it.");
            let about = if lines.is_empty() { none() } else { format!("{}\n{}", lines.join("\n"), tr!("Some games keep more elsewhere in it.")) };
            (tr!("{name}: folder of Proton", name), format!("{where_}\n{about}"), Group::Permanent, !lines.is_empty(), saved)
        }
    };
    let id = format!("left-{} {}", part.folder(), path.display());
    let lost = if lost && !saved { tr!("Saves that have no copy are lost for good.") } else { String::new() };
    let fix =
        Fix { preview: Some(preview), has_preview: true, group: group.word().into(), deletes: true, size, lost, ..Fix::own(id, title, note, act) };
    (fix, saved)
}

/// The error says what isn't certain, and then nothing is offered. stop: somebody has pressed Stop.
pub fn look(pc: &Pc, stop: &dyn Fn() -> bool) -> Result<Found, Unsure> {
    let never = keep::guard(pc).map_err(|e| e.to_string())?;
    remember(pc);
    let (all, now, playing) = (sure(pc)?, Programs::now(pc), library::playing(pc));
    let (mut found, games) = (Found { away: away(pc), ..Found::default() }, saves::look(pc, stop));
    let mut left: BTreeMap<(Part, u32, PathBuf), PathBuf> = BTreeMap::new();
    let is_left = |number: &u32, path: &Path| !all.numbers.contains(number) && is_plain(path) && !all.uses(path);
    for (part, number, path) in folders(&all.libraries).filter(|(_, number, path)| is_left(number, path)) {
        left.entry((part, number, real_path(&path))).or_insert(path); // two kinds of Steam can share a library
    }
    for ((part, number, _), path) in left {
        if stop() {
            return Ok(Found::default());
        }
        if never.near(&path) || mounted_in(pc, &path) {
            found.kept += 1;
            continue;
        }
        let none = std::collections::HashSet::new();
        let size: u64 = walk(pc, &path, 0.0, &none).map(|(_, about)| cleanup::on_disk(&about)).sum();
        let name = all.names.get(&number).cloned().unwrap_or_else(|| tr!("Game {number}", number));
        let (mut fix, saved) = as_fix(pc, part, number, &path, &name, size, &games);
        if playing.contains(&number) || open_inside(pc, &path, &now) {
            fix.blocked = tr!("A program has files in it open");
        }
        if !saved && found.away.is_none() {
            found.unsaved.extend(of_folder(&games, &path).map(|game| game.id.clone()));
        }
        found.size += size;
        found.fixes.push(fix);
    }
    found.fixes.sort_by_key(|fix| std::cmp::Reverse(fix.size));
    Ok(found)
}

/// Is there anything that could be left over?
pub fn any(pc: &Pc) -> bool {
    homes(pc).iter().any(|home| home.join("steamapps").is_dir())
}

#[cfg(test)]
#[path = "left_tests.rs"]
mod tests;
