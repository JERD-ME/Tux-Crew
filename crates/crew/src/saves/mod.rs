// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the games of Steam keep for the player: saves and settings. This part finds them. A game for Windows keeps them in the folder that Proton
//! has made for it, and that folder goes when somebody deletes the game's Proton files. No list says which file is a save, so everything in the
//! folders for the user's files counts, without caches and logs. This only reads.

mod store;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::cleanup::{shown, user_folder};
use crate::files;
use crate::pc::{Pc, in_folder};
use crate::steam::library::{self, Kind, NAME, Place};
use crate::steam::{self, appinfo, shortcuts};
use crate::text::printable;
use crate::tr;

pub use store::{BACK, Copy, KEPT, STEP, State, absent, back, back_up, bring_back, copies, list, place, run_all, runs, same, set_place, state, step};

/// More files than this are no saves.
const MOST: usize = 50_000;
const DEEP: usize = 40;
/// So much is hardly saves alone, but also mods or downloads. It is only copied when somebody asks for it.
pub const LARGE: u64 = 1 << 30;
/// What Steam adds to the number of an account for the long one.
const LONG: u64 = 76_561_197_960_265_728;

/// A folder that the files of a game are in. Its name says what it is, so that they find their way back on another PC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    /// "windows": drive C: of the game, and "wine": another one that it has, see `DRIVES`. "steam/NUMBER": what Steam keeps for this account. "home". "game": where the game itself is.
    pub name: String,
    pub folder: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub struct File {
    /// Its number in the list of roots.
    pub root: usize,
    /// From there on.
    pub path: PathBuf,
    pub size: u64,
    /// When it was changed, in seconds.
    pub time: i64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Game {
    /// The number that Steam gives it, with more behind it when it is there twice. The copies are found by it, so it stays the same whichever Steam
    /// was used last.
    pub id: String,
    pub number: u32,
    pub name: String,
    /// Which Steam it is in, or which library this folder of Proton is in. Empty: it is there only once.
    pub place: String,
    /// A folder of Proton that the game doesn't use: it has another one, in the library that it is in now.
    pub second: bool,
    /// The folder of its Steam.
    pub home: PathBuf,
    pub installed: bool,
    /// Steam Cloud has taken something of it from this PC.
    pub cloud: bool,
    /// The places that are there, also those without a file.
    pub roots: Vec<Root>,
    pub files: Vec<File>,
    /// There are too many files.
    pub cut: bool,
    /// The folder of the user on its drive C: is a link to a place outside, where other games can have theirs too. That isn't followed.
    pub linked: bool,
    /// Some of the folders in there are links to those of the user, as Wine makes them. A folder with the name of the game is still found there.
    pub own: bool,
    /// Other games, by number and name, that have the very same drive C:.
    pub shared: Vec<(u32, String)>,
    /// A word for the Steam that it is in, and those of all that are on this PC. A copy says from which one it is.
    steam: String,
    steams: Vec<String>,
    rules: Rules,
}

/// The drives C: that a game can have in the folder that Proton has made for it. The second one is that of SteamTinkerLaunch, when it starts
/// the game with Wine.
const DRIVES: [(&str, &str); 2] = [("windows", "pfx/drive_c"), ("wine", "wfx/drive_c")];

/// Is there one in this folder?
fn has_drive(folder: &Path) -> bool {
    DRIVES.iter().any(|(_, drive)| folder.join(drive).is_dir())
}

/// Where a game has files of the player by rule, and not by what is there: when it was installed a moment ago, those folders are still missing.
#[derive(Debug, Clone, Default, PartialEq)]
struct Rules {
    /// What its folders can be called, only letters and digits.
    names: Vec<String>,
    /// Folders below the home folder in which each program has one.
    shelves: Vec<PathBuf>,
    /// The places that it has named for Steam Cloud.
    named: Vec<Named>,
}

#[derive(Debug, Clone, PartialEq)]
struct Named {
    /// "home" or "game".
    root: &'static str,
    folder: String,
    pattern: String,
    deep: bool,
}

impl Named {
    /// Is this file one that is meant? Games for Windows don't care about capital letters.
    fn has(&self, path: &Path) -> bool {
        let parts =
            |path: &str| path.to_lowercase().split(['/', '\\']).filter(|part| !matches!(*part, "" | ".")).map(String::from).collect::<Vec<_>>();
        let (folder, path) = (parts(&self.folder), parts(&path.to_string_lossy()));
        let below = path.len().checked_sub(folder.len()).filter(|more| *more > 0 && path.starts_with(&folder));
        below.is_some_and(|more| (more == 1 || self.deep) && fits(&self.pattern, &path[path.len() - 1]))
    }
}

impl Rules {
    /// Can this folder be a link of the user to another drive? The search goes through those, and so does the way back.
    fn may_lead_away(&self, root: &str, folder: &Path) -> bool {
        let of_company = folder.parent() == Some(Path::new(UNITY));
        let at_home = || self.shelves.iter().map(PathBuf::as_path).chain([Path::new(UNITY), Path::new(RENPY)]).any(|one| one.starts_with(folder));
        root == "home" && (of_company || at_home()) || root.starts_with("steam/") && folder == Path::new("remote")
    }

    fn is_on_a_shelf(&self, path: &Path) -> bool {
        let parts: Vec<&OsStr> = path.iter().collect();
        (1..parts.len()).any(|n| {
            let (folder, name) = (parts[..n - 1].iter().collect::<PathBuf>(), parts[n - 1].to_string_lossy());
            let of_company = folder.parent() == Some(Path::new(UNITY));
            let word = match () {
                () if n == 1 => name.strip_prefix('.'),
                () if folder == Path::new(RENPY) => Some(without_number(&name)),
                () => (of_company || self.shelves.contains(&folder)).then_some(&*name),
            };
            word.map(plain).is_some_and(|word| self.names.contains(&word))
        })
    }

    /// Could the search have found this file? path: from the root with this name on.
    fn allow(&self, root: &str, path: &Path) -> bool {
        let named = |root: &str| self.named.iter().any(|one| one.root == root && one.has(path));
        let folders: Vec<&OsStr> = path.parent().into_iter().flat_map(Path::iter).collect();
        let useful = !folders.iter().any(|name| is_filler(name)) && !path.file_name().is_none_or(is_junk);
        match root {
            "windows" | "wine" => {
                let below = |folder: &str| path.strip_prefix(folder).is_ok_and(|rest| !rest.as_os_str().is_empty());
                let of_user = |path: &Path| {
                    let known = OF_USER.iter().any(|folder| path.strip_prefix(folder).is_ok_and(|rest| !rest.as_os_str().is_empty()));
                    known || path.iter().count() > 1 && path.iter().next().is_some_and(|first| !is_of_windows(first))
                };
                let user = folders.len() > 1 && folders[0] == "users" && folders[1] != "Public";
                useful && (user && of_user(&path.iter().skip(2).collect::<PathBuf>()) || OF_ALL.iter().any(|folder| below(folder)))
            }
            "home" => useful && self.is_on_a_shelf(path) || named(root),
            "game" => useful && folders.iter().take(4).any(|name| is_for_saves(name)) || named(root),
            _ => root.starts_with("steam/") && folders.first().is_some_and(|first| *first == "remote"),
        }
    }
}

impl Game {
    pub fn size(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }

    /// When it was last changed. None: it has nothing.
    pub fn newest(&self) -> Option<i64> {
        self.files.iter().map(|file| file.time).max()
    }

    pub fn path(&self, file: &File) -> PathBuf {
        self.roots[file.root].folder.join(&file.path)
    }

    /// Can a copy with this word for its Steam be one of this game? One of another Steam is, as long as that one isn't on this PC.
    fn takes(&self, steam: &str) -> bool {
        steam.is_empty() || steam == self.steam || !self.steams.iter().any(|one| one == steam)
    }

    /// The same as long as no file is changed, added or gone.
    pub fn digest(&self) -> String {
        self.digest_of(self.files.iter())
    }

    fn digest_of<'a>(&self, files: impl Iterator<Item = &'a File>) -> String {
        let mut sum = Sha256::new();
        for file in files {
            sum.update(self.roots[file.root].name.as_bytes());
            sum.update(b"/");
            sum.update(file.path.as_os_str().as_bytes());
            sum.update(format!("\0{} {}\n", file.size, file.time));
        }
        sum.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Its name, and which of them it is when it is there more than once.
    pub fn title(&self) -> String {
        if self.place.is_empty() { self.name.clone() } else { format!("{}, {}", self.name, self.place) }
    }

    /// Those that can be read, and those that can't.
    fn readable(&self) -> (Vec<&File>, Vec<&File>) {
        self.files.iter().partition(|file| nix::unistd::access(&self.path(file), nix::unistd::AccessFlags::R_OK).is_ok())
    }

    /// The folders that its files are in, without those that every game has, the ones with the most files first.
    pub fn folders(&self) -> Vec<String> {
        let mut found: BTreeMap<String, usize> = BTreeMap::new();
        for file in &self.files {
            *found.entry(short(&self.roots[file.root].name, &file.path)).or_default() += 1;
        }
        let mut found: Vec<(String, usize)> = found.into_iter().collect();
        found.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        found.into_iter().map(|(name, _)| name).collect()
    }
}

/// "Documents/My Games/Neon Town" for a file somewhere in there.
fn short(root: &str, path: &Path) -> String {
    if root.starts_with("steam/") {
        return tr!("Steam's own folder");
    }
    let parts: Vec<String> =
        path.parent().into_iter().flat_map(Path::components).map(|part| part.as_os_str().to_string_lossy().into_owned()).collect();
    let skipped = if ["windows", "wine"].contains(&root) && parts.first().is_some_and(|first| first == "users") { 2 } else { 0 };
    let parts = &parts[skipped.min(parts.len())..];
    // of "AppData/Local/Company/Game/Saved", the first four say it
    let most = if parts.first().is_some_and(|first| first == "AppData") { 4 } else { 3 };
    let text = parts.iter().take(most).cloned().collect::<Vec<_>>().join("/");
    if text.is_empty() { path.to_string_lossy().into_owned() } else { printable(&text, NAME) }
}

// ---------- which files count ----------------------------------------------------------

/// The user's folders of a program for Windows.
const OF_USER: [&str; 8] = [
    "Documents",
    "My Documents",
    "Saved Games",
    "AppData/Local",
    "AppData/LocalLow",
    "AppData/Roaming",
    "Application Data",
    "Local Settings/Application Data",
];
/// Others that are for everybody on such a PC, and where Ubisoft's program keeps the saves of its games.
const OF_ALL: [&str; 2] = ["users/Public/Documents", "Program Files (x86)/Ubisoft/Ubisoft Game Launcher/savegames"];

/// Folders of Windows in the user's own one. Any other in there was made by a game.
fn is_of_windows(name: &OsStr) -> bool {
    const NAMES: [&str; 26] = [
        "3d objects",
        "appdata",
        "application data",
        "contacts",
        "cookies",
        "desktop",
        "documents",
        "downloads",
        "favorites",
        "links",
        "local settings",
        "music",
        "my documents",
        "my music",
        "my pictures",
        "my videos",
        "nethood",
        "onedrive",
        "pictures",
        "printhood",
        "recent",
        "saved games",
        "searches",
        "sendto",
        "start menu",
        "videos",
    ];
    let name = name.to_string_lossy().to_lowercase();
    NAMES.contains(&&*name) || matches!(&*name, "temp" | "templates")
}

/// Folders that programs fill again by themselves, or that are Windows' own.
fn is_filler(name: &OsStr) -> bool {
    const NAMES: [&str; 24] = [
        "temp",
        "tmp",
        "microsoft",
        "cef",
        "crashes",
        "crash",
        "crashdumps",
        "crash reports",
        "crashreports",
        "crashreportclient",
        "crashpad",
        "log",
        "logs",
        "nvidia",
        "nvidia corporation",
        "amd",
        "intel",
        "backtrace",
        "sentry",
        "openvr",
        "programs",
        "caches",
        "unity.crashhandler",
        "d3dscache",
    ];
    let name = name.to_string_lossy().to_lowercase();
    NAMES.contains(&&*name) || name.ends_with("cache") || name.starts_with("webcache")
}

fn is_junk(name: &OsStr) -> bool {
    let name = name.to_string_lossy().to_lowercase();
    matches!(&*name, "desktop.ini" | "thumbs.db" | ".ds_store") || [".log", ".dmp", ".mdmp", ".tmp", ".etl"].iter().any(|end| name.ends_with(end))
}

/// Folders with such a name are for saves, wherever they are.
fn is_for_saves(name: &OsStr) -> bool {
    let name: String = name.to_string_lossy().to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
    matches!(&*name, "save" | "saves" | "saved" | "savegame" | "savegames" | "savedgame" | "savedgames" | "savedata" | "gamesaves" | "saveddata")
}

/// Only the letters and digits: "Neon Town: Remastered" and "neon-town_remastered" are the same.
fn plain(name: &str) -> String {
    name.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Does the name fit to a pattern such as "*.sav"? Games for Windows don't care about capital letters.
fn fits(pattern: &str, name: &str) -> bool {
    fn from(pattern: &[char], name: &[char]) -> bool {
        match pattern.split_first() {
            None => name.is_empty(),
            Some(('*', rest)) => (0..=name.len()).any(|n| from(rest, &name[n..])),
            Some(('?', rest)) => !name.is_empty() && from(rest, &name[1..]),
            Some((c, rest)) => name.first() == Some(c) && from(rest, &name[1..]),
        }
    }
    let letters = |text: &str| text.to_lowercase().chars().take(300).collect::<Vec<_>>();
    let mut pattern = letters(pattern);
    pattern.dedup_by(|a, b| *a == '*' && *b == '*');
    pattern.iter().filter(|c| **c == '*').count() <= 6 && from(&pattern, &letters(name))
}

/// The path below this folder as it is really written there. None: it isn't there, or a link is on the way.
fn as_written(folder: &Path, path: &str) -> Option<PathBuf> {
    let mut found = PathBuf::new();
    for part in Path::new(&path.replace('\\', "/")).components() {
        let name = match part {
            Component::Normal(name) => name,
            Component::CurDir | Component::RootDir => continue,
            _ => return None,
        };
        let here = folder.join(&found);
        let is_there = |name: &OsStr| here.join(name).symlink_metadata().is_ok_and(|about| about.is_dir());
        let other = || {
            let wanted = name.to_string_lossy().to_lowercase();
            in_folder(&here).into_iter().filter_map(|p| Some(p.file_name()?.to_os_string())).find(|n| n.to_string_lossy().to_lowercase() == wanted)
        };
        let name = if is_there(name) { name.to_os_string() } else { other().filter(|name| is_there(name))? };
        found.push(name);
    }
    Some(found)
}

// ---------- collecting them --------------------------------------------------------------

struct Finder<'a> {
    stop: &'a dyn Fn() -> bool,
    roots: Vec<Root>,
    files: BTreeMap<(usize, PathBuf), (u64, i64)>,
    cut: bool,
    linked: bool,
    own: bool,
}

impl Finder<'_> {
    fn new(stop: &dyn Fn() -> bool) -> Finder<'_> {
        Finder { stop, roots: vec![], files: BTreeMap::new(), cut: false, linked: false, own: false }
    }

    fn root(&mut self, name: impl Into<String>, folder: &Path) -> usize {
        self.roots.push(Root { name: name.into(), folder: folder.into() });
        self.roots.len() - 1
    }

    fn put(&mut self, root: usize, path: PathBuf, about: &fs::Metadata) {
        // half a file of ours, from a way back that was cut off
        if path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with(".tux-crew-") && name.ends_with(".part")) {
            return;
        }
        self.files.insert((root, path), (about.len(), about.mtime()));
        self.cut |= self.files.len() > MOST;
    }

    /// Everything in this folder. No link is followed. all: also what looks like a cache.
    fn take(&mut self, root: usize, folder: &Path, all: bool, deep: usize) {
        if deep > DEEP || self.cut || (self.stop)() {
            return;
        }
        let base = self.roots[root].folder.clone();
        for path in in_folder(&base.join(folder)) {
            let (Some(name), Ok(about)) = (path.file_name(), path.symlink_metadata()) else { continue };
            let inside = folder.join(name);
            if about.is_dir() {
                if all || !is_filler(name) {
                    self.take(root, &inside, all, deep + 1);
                }
            } else if about.is_file() && (all || !is_junk(name)) {
                self.put(root, inside, &about);
            }
        }
    }

    /// The files whose names fit to the pattern.
    fn fitting(&mut self, root: usize, folder: &Path, pattern: &str, below: bool, deep: usize) {
        if deep > DEEP || self.cut || (self.stop)() {
            return;
        }
        let base = self.roots[root].folder.clone();
        for path in in_folder(&base.join(folder)) {
            let (Some(name), Ok(about)) = (path.file_name(), path.symlink_metadata()) else { continue };
            let inside = folder.join(name);
            if about.is_dir() && below {
                self.fitting(root, &inside, pattern, below, deep + 1);
            } else if about.is_file() && fits(pattern, &name.to_string_lossy()) {
                self.put(root, inside, &about);
            }
        }
    }

    /// The drives C: in this folder of Proton.
    fn drives(&mut self, folder: &Path) {
        for (name, drive) in DRIVES {
            let drive = folder.join(drive);
            if drive.is_dir() {
                let root = self.root(name, &drive);
                self.windows(root);
            }
        }
    }

    /// The files of the user on such a drive.
    fn windows(&mut self, root: usize) {
        let users = self.roots[root].folder.join("users");
        for user in in_folder(&users) {
            let Some(name) = user.file_name().filter(|name| *name != "Public") else { continue };
            let leaves = |link: &Path| link.is_symlink() && !files::real_path(link).starts_with(files::real_path(&users));
            self.linked |= leaves(&user);
            self.own |= OF_USER.iter().any(|folder| leaves(&user.join(folder)));
            for folder in OF_USER {
                self.below(root, &Path::new("users").join(name).join(folder));
            }
            for own in in_folder(&user) {
                let Some(folder) = own.file_name().filter(|folder| !is_of_windows(folder) && !is_filler(folder)) else { continue };
                self.below(root, &Path::new("users").join(name).join(folder));
            }
        }
        OF_ALL.iter().for_each(|folder| self.below(root, Path::new(folder)));
    }

    /// This folder, unless a link is on the way: that leads to files of others, such as the real Documents.
    fn below(&mut self, root: usize, folder: &Path) {
        let base = self.roots[root].folder.clone();
        let mut way = PathBuf::new();
        let real = folder.components().all(|part| {
            way.push(part);
            base.join(&way).symlink_metadata().is_ok_and(|about| about.is_dir())
        });
        if real {
            self.take(root, folder, false, 0);
        }
    }

    /// Folders in the game's own one that are called like that.
    fn in_game(&mut self, root: usize, folder: &Path, deep: usize) {
        let base = self.roots[root].folder.clone();
        for path in in_folder(&base.join(folder)) {
            let Some(name) = path.file_name().filter(|_| path.symlink_metadata().is_ok_and(|about| about.is_dir())) else { continue };
            if (self.stop)() {
                return;
            }
            let inside = folder.join(name);
            if is_for_saves(name) {
                self.take(root, &inside, false, 0);
            } else if deep < 3 {
                self.in_game(root, &inside, deep + 1);
            }
        }
    }

    /// The places that the game has named for Steam Cloud.
    fn named(&mut self, all: &[Named]) {
        for one in all {
            let Some(root) = self.roots.iter().position(|root| root.name == one.root) else { continue };
            if let Some(folder) = as_written(&self.roots[root].folder.clone(), &one.folder) {
                self.fitting(root, &folder, &one.pattern, one.deep, 0);
            }
        }
    }
}

/// The places that a game has named for Steam Cloud, as far as Windows has nothing to do with them: those are found without it.
fn named(saves: &[appinfo::Saves], accounts: &[u32]) -> Vec<Named> {
    let mut found = vec![];
    for one in saves {
        let (root, start) = match one.root.to_lowercase().as_str() {
            "gameinstall" => ("game", ""),
            "linuxhome" => ("home", ""),
            "linuxxdgdatahome" => ("home", ".local/share"),
            "linuxxdgconfighome" => ("home", ".config"),
            _ => continue,
        };
        let mut paths = BTreeSet::new();
        for account in accounts {
            let long = (LONG + u64::from(*account)).to_string();
            paths.insert(one.path.replace("{64BitSteamID}", &long).replace("{Steam3AccountID}", &account.to_string()));
        }
        for path in paths {
            let whole = path.split(['/', '\\']).all(|part| matches!(part, "" | "."));
            let pattern = if one.pattern.is_empty() { "*" } else { &one.pattern };
            // all files of the game or of the user are no saves
            if !whole || pattern.chars().any(char::is_alphanumeric) {
                found.push(Named { root, folder: format!("{start}/{path}"), pattern: pattern.into(), deep: one.deep && !whole });
            }
        }
    }
    found
}

/// Games made with Unity: the company comes first, then the game.
const UNITY: &str = ".config/unity3d";
/// Those made with Ren'Py have a number behind their name.
const RENPY: &str = ".renpy";

fn without_number(name: &str) -> &str {
    name.rsplit_once('-').map_or(name, |(name, _)| name)
}

/// Folders below the home folder in which programs for Linux keep the files of the user, each in one of its own.
fn shelves(pc: &Pc) -> Vec<PathBuf> {
    let mut documents = vec![user_folder(pc, "DOCUMENTS", "Documents")];
    // some games always take the English name. As a link, it would only lead to the same files once more
    let english = Path::new("Documents");
    if documents[0] != english && !pc.home.join(english).is_symlink() {
        documents.push(english.into());
    }
    let mut all: Vec<PathBuf> = [".config", ".local/share", ".local/share/godot/app_userdata", ".config/Epic", "My Games"].map(PathBuf::from).into();
    all.extend(documents.into_iter().flat_map(|one| [one.join("My Games"), one]));
    all
}

/// What is in there now, each with its name: one for each game.
fn on_shelves(home: &Path, mut all: Vec<PathBuf>) -> Vec<(String, PathBuf)> {
    all.extend(in_folder(&home.join(UNITY)).iter().filter_map(|p| Some(p.strip_prefix(home).ok()?.to_path_buf())));
    let mut found = vec![];
    let mut take = |folder: &Path, only: fn(&str) -> Option<&str>| {
        for path in in_folder(&home.join(folder)) {
            let Some(name) = path.file_name().filter(|_| path.symlink_metadata().is_ok_and(|about| about.is_dir())) else { continue };
            if let Some(word) = only(&name.to_string_lossy()).map(plain).filter(|word| word.chars().count() >= 4) {
                found.push((word, folder.join(name)));
            }
        }
    };
    all.iter().for_each(|folder| take(folder, |name| Some(name)));
    take(Path::new(""), |name| name.strip_prefix('.'));
    take(Path::new(RENPY), |name| Some(without_number(name)));
    found
}

/// What this kind of Steam sees as the home folder.
fn home_of(pc: &Pc, place: &Place) -> PathBuf {
    match place.kind {
        Kind::Own => pc.home.clone(),
        Kind::Flatpak => pc.home.join(".var/app").join(steam::FLATPAK),
        Kind::Snap => pc.home.join("snap/steam/common"),
    }
}

/// The accounts that have a folder here.
fn accounts(home: &Path) -> Vec<(u32, PathBuf)> {
    let of = |path: PathBuf| Some((path.file_name()?.to_str()?.parse::<u32>().ok().filter(|number| *number > 0)?, path));
    in_folder(&home.join("userdata")).into_iter().filter_map(of).collect()
}

/// A folder that Proton has made for a game, by the number in its name.
pub(crate) fn number_of(path: &Path) -> Option<u32> {
    let name = path.file_name()?.to_str()?;
    name.parse::<u32>().ok().filter(|number| *number > 0 && number.to_string() == name)
}

/// The files in the folder of one game that Proton has made, for somebody who wants to delete it.
pub fn in_prefix(prefix: &Path, stop: &dyn Fn() -> bool) -> Game {
    let mut finder = Finder::new(stop);
    finder.drives(prefix);
    let number = number_of(prefix).unwrap_or_default();
    done(finder, Game { id: number.to_string(), number, name: number.to_string(), ..Game::default() })
}

/// A few letters for a folder, always the same ones.
fn mark(folder: &Path) -> String {
    Sha256::digest(folder.as_os_str().as_bytes()).iter().take(4).map(|b| format!("{b:02x}")).collect()
}

fn done(finder: Finder, game: Game) -> Game {
    let files = finder.files.into_iter().map(|((root, path), (size, time))| File { root, path, size, time }).collect();
    Game { roots: finder.roots, files, cut: finder.cut, linked: finder.linked, own: finder.own, ..game }
}

/// Every game that is installed or has a folder of Proton, by its name. Those without any files are in it, too.
pub fn look(pc: &Pc, stop: &dyn Fn() -> bool) -> Vec<Game> {
    steam::left::remember(pc);
    look_for(pc, None, stop)
}

/// The same for one of them, as it is now.
pub fn one(pc: &Pc, id: &str, stop: &dyn Fn() -> bool) -> Option<Game> {
    let number = id.split('-').next()?.parse().ok()?;
    of_number(pc, number, stop).into_iter().find(|game| game.id == id)
}

/// Those with this number: with two libraries or two kinds of Steam, one can be there twice.
pub fn of_number(pc: &Pc, number: u32, stop: &dyn Fn() -> bool) -> Vec<Game> {
    look_for(pc, Some(number), stop)
}

fn look_for(pc: &Pc, only: Option<u32>, stop: &dyn Fn() -> bool) -> Vec<Game> {
    let mut found: Vec<Game> = vec![];
    let mut places = library::places(pc);
    places.sort_by(|a, b| (a.kind, &a.home).cmp(&(b.kind, &b.home))); // not by the time: the one that was used last changes
    let names = library::names_of(pc, &places);
    let which = |n: usize| if places.len() > 1 { names[n].clone() } else { String::new() };
    let word = |place: &Place| match place.kind {
        Kind::Own => mark(&place.home),
        Kind::Flatpak => "flatpak".into(),
        Kind::Snap => "snap".into(),
    };
    let steams: Vec<String> = places.iter().map(word).collect();
    for (nth, place) in places.iter().enumerate() {
        let installed = library::installed(pc, &place.home);
        let mut drives: BTreeMap<u32, Vec<PathBuf>> = BTreeMap::new();
        for library in steam::libraries(pc, &place.home) {
            for folder in in_folder(&library.join("steamapps/compatdata")) {
                if let Some(number) = number_of(&folder).filter(|_| has_drive(&folder)) {
                    drives.entry(number).or_default().push(folder);
                }
            }
        }
        let accounts = accounts(&place.home);
        let mut added: HashMap<u32, String> = HashMap::new();
        for (number, _) in &accounts {
            let file = library::slurp(&library::shortcuts_file(&place.home, *number));
            let all = file.and_then(|file| shortcuts::read(&file)).unwrap_or_default();
            added.extend(all.into_iter().map(|one| (one.number, printable(&one.name, NAME))));
        }
        let numbers = installed.iter().map(|one| one.number).chain(drives.keys().copied()).collect();
        let known = appinfo::read(&place.home.join("appcache/appinfo.vdf"), &numbers).unwrap_or_default();
        let games: BTreeMap<u32, &library::Installed> =
            installed.iter().filter(|one| library::is_game(one, &known)).map(|one| (one.number, one)).collect();
        let home = home_of(pc, place);
        let shelves = shelves(pc);
        let on_shelves = on_shelves(&home, shelves.clone());
        let all: BTreeSet<u32> = games.keys().chain(drives.keys()).copied().collect();
        // SteamTinkerLaunch can give several games one folder
        let mut same: HashMap<PathBuf, BTreeSet<u32>> = HashMap::new();
        for (number, folder) in drives.iter().flat_map(|(number, folders)| folders.iter().map(|folder| (*number, folder))) {
            same.entry(files::real_path(folder)).or_default().insert(number);
        }
        let name_of = |number: u32| {
            let name = games.get(&number).and_then(|game| game.name()).or_else(|| added.get(&number).cloned());
            let name = name.or_else(|| known.apps.get(&number).map(|about| printable(about.name.trim(), NAME))).filter(|name| !name.is_empty());
            name.unwrap_or_else(|| tr!("Game {number}", number))
        };
        for number in all.into_iter().filter(|number| only.is_none_or(|only| only == *number)) {
            if stop() {
                return vec![];
            }
            let (game, about) = (games.get(&number), known.apps.get(&number));
            let name = name_of(number);
            let mut finder = Finder::new(stop);
            let mut own = drives.get(&number).cloned().unwrap_or_default();
            // the one in the library of the game, if there are several, or else the one in Steam's own folder
            let first = |folder: &PathBuf| folder.starts_with(game.map_or(&place.home, |game| &game.library));
            own.sort_by_cached_key(|folder| (!first(folder), folder.clone()));
            // on a drive with NTFS, the folder for Proton can be a link to the one in Steam's own folder
            let mut seen = BTreeSet::new();
            own.retain(|folder| seen.insert(files::real_path(folder)));
            let more = own.split_off(own.len().min(1));
            let others = own.first().and_then(|folder| same.get(&files::real_path(folder)));
            let shared = others.into_iter().flatten().filter(|one| **one != number).map(|one| (*one, name_of(*one))).collect();
            if let Some(folder) = own.first() {
                finder.drives(folder);
            }
            let mut cloud = false;
            for (account, folder) in &accounts {
                let folder = folder.join(number.to_string());
                if folder.is_dir() {
                    cloud |= folder.join("remotecache.vdf").is_file();
                    let root = finder.root(format!("steam/{account}"), &folder);
                    finder.take(root, Path::new("remote"), true, 0);
                }
            }
            let mut rules = Rules::default();
            if let Some(game) = game {
                let at_home = finder.root("home", &home);
                let numbers: Vec<u32> = accounts.iter().map(|(number, _)| *number).collect();
                let names = [&*name, &game.folder.file_name().unwrap_or_default().to_string_lossy()].map(plain);
                rules = Rules {
                    names: names.into_iter().filter(|word| word.chars().count() >= 4).collect(),
                    shelves: shelves.clone(),
                    named: named(about.map(|about| &about.saves[..]).unwrap_or_default(), &numbers),
                };
                for (_, folder) in on_shelves.iter().filter(|(word, _)| rules.names.contains(word)) {
                    finder.take(at_home, folder, false, 0);
                }
                if game.folder.is_dir() {
                    let inside = finder.root("game", &game.folder);
                    finder.in_game(inside, Path::new(""), 0);
                }
                finder.named(&rules.named);
            }
            // the first Steam has the plain number, and so has the only one
            let id = match place.kind {
                _ if nth == 0 => number.to_string(),
                _ => format!("{number}-{}", steams[nth]),
            };
            let installed = game.is_some() || added.contains_key(&number);
            let (steam, steams) = (steams[nth].clone(), steams.clone());
            let base = Game { number, name, installed, place: which(nth), home: place.home.clone(), steam, steams, ..Game::default() };
            found.push(done(finder, Game { id: id.clone(), cloud, rules, shared, ..base.clone() }));
            for folder in more {
                let mut finder = Finder::new(stop);
                finder.drives(&folder);
                let library = folder.ancestors().nth(3).unwrap_or(&folder);
                let (id, in_) = (format!("{id}-{}", mark(library)), shown(pc, library));
                found.push(done(finder, Game { id, place: in_, second: true, ..base.clone() }));
            }
        }
    }
    found.sort_by_cached_key(|game| (game.name.to_lowercase(), game.id.clone()));
    found
}

#[cfg(test)]
mod tests;
