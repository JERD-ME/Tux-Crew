// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The games that Lutris, Heroic and Bottles start, and what each one starts them with. All of it comes from the files of these programs.

mod bottles;
pub mod change;
pub mod engine;
mod heroic;
mod lutris;
#[cfg(any(test, feature = "testing"))]
pub mod samples;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value as Json, json};

use crate::cleanup::{shown, user_place};
use crate::files;
use crate::gametools::{self, User};
use crate::pc::{Pc, in_folder};
use crate::steam::library::{self, Kind as SteamAs, numbers};
use crate::steam::options::{plain_words, variable};
use crate::text::printable;
use crate::typed::quoted;
use crate::{tr, yaml};

/// The user's folders for all kinds of files, by the names that the settings of the desktop have for them, and what they are called without any.
const NAMED: [(&str, &str); 7] = [
    ("DOWNLOAD", "Downloads"),
    ("DESKTOP", "Desktop"),
    ("DOCUMENTS", "Documents"),
    ("PICTURES", "Pictures"),
    ("MUSIC", "Music"),
    ("VIDEOS", "Videos"),
    ("PUBLICSHARE", "Public"),
];

/// No name of a game is longer.
const NAME: usize = 200;

/// One of these programs on this PC.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub user: User,
    /// It is a Flatpak, so it only sees some folders.
    pub boxed: bool,
    pub data: PathBuf,
    pub config: PathBuf,
}

impl Place {
    pub fn program(&self) -> &'static str {
        self.user.program()
    }
    pub fn name(&self) -> String {
        if self.boxed { format!("{} (Flatpak)", self.program()) } else { self.program().into() }
    }
}

/// What can be changed for a game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part {
    /// The version of Wine or Proton.
    Tool,
    /// Options of the game itself.
    Options,
    /// Variables for it.
    Variables,
    /// A program that starts it.
    Front,
    MangoHud,
    GameMode,
}

impl Part {
    pub const ALL: [Part; 6] = [Part::Tool, Part::Options, Part::Variables, Part::Front, Part::MangoHud, Part::GameMode];

    pub fn word(self) -> &'static str {
        match self {
            Part::Tool => "tool",
            Part::Options => "options",
            Part::Variables => "variables",
            Part::Front => "front",
            Part::MangoHud => "mangohud",
            Part::GameMode => "gamemode",
        }
    }
    pub fn of(word: &str) -> Option<Part> {
        Part::ALL.into_iter().find(|part| part.word() == word)
    }
    pub fn is_switch(self) -> bool {
        matches!(self, Part::MangoHud | Part::GameMode)
    }
}

/// One of these for one game.
#[derive(Debug, Clone, PartialEq)]
pub struct Setting {
    /// Where it stands in the file.
    pub way: Vec<String>,
    /// What the game has of its own.
    pub own: Option<Json>,
    /// What counts otherwise. None: the program decides.
    pub usual: Option<Json>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Game {
    pub key: String,
    pub name: String,
    /// The name of an icon, or its file.
    pub icon: String,
    /// The shop, the bottle, or what runs it.
    pub of: String,
    pub size: u64,
    /// The folder with the data of its Windows programs.
    pub windows: Option<PathBuf>,
    /// The file with its settings.
    pub file: PathBuf,
    pub parts: BTreeMap<Part, Setting>,
    /// What Bottles sets together with one of them: whether it uses the options at all, and whether it starts Proton in the runtime of Steam.
    pub beside: BTreeMap<Part, Setting>,
    /// A file that counts for it is there, but nobody can tell what it says.
    pub unread: Option<PathBuf>,
}

/// A version of Wine or Proton that one of these programs has to choose from.
#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    pub name: String,
    /// How it stands in the file.
    pub value: Json,
    /// Bottles starts this one in the runtime of Steam.
    pub in_runtime: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shelf {
    pub place: Place,
    pub games: Vec<Game>,
    pub tools: Vec<Tool>,
}

pub fn places(pc: &Pc) -> Vec<Place> {
    gametools::launchers(pc)
        .into_iter()
        .map(|(user, boxed, data, config)| match user {
            User::Lutris => {
                // it only uses this folder for its settings if somebody has made it
                let config = Some(config.join("lutris")).filter(|folder| folder.is_dir()).unwrap_or_else(|| data.join("lutris"));
                Place { user, boxed, data: data.join("lutris"), config }
            }
            User::Heroic => Place { user, boxed, data: config.join("heroic"), config: config.join("heroic") },
            _ => Place { user, boxed, data: data.join("bottles"), config: data.join("bottles") },
        })
        .collect()
}

/// The folders in which these programs keep games, and copies of their saves. Each file is needed where it is. Err: that isn't known.
pub fn folders(pc: &Pc) -> Result<Vec<PathBuf>, String> {
    let mut all = vec![];
    for place in places(pc) {
        all.extend(match place.user {
            User::Lutris => lutris::folders(pc, &place)?,
            User::Heroic => heroic::folders(pc, &place)?,
            _ => vec![], // Bottles has them in its own hidden one, or in a drive C:
        });
    }
    if all.is_empty() {
        return Ok(all);
    }
    // with a program from "Downloads", all of that folder isn't one of a game, and neither is a whole drive
    let named = NAMED.map(|(kind, usual)| user_place(pc, kind, usual));
    let drives = files::mount_points(pc);
    let root = pc.path("/");
    let is_one = |path: &PathBuf| {
        let deep = path.strip_prefix(&root).is_ok_and(|rest| rest.iter().count() > 1);
        deep && !pc.home.starts_with(path) && !named.contains(path) && !drives.contains(&files::real_path(path))
    };
    all.retain(is_one);
    Ok(all)
}

/// The games of this one, by their names.
pub fn look(pc: &Pc, place: &Place) -> Result<Shelf, String> {
    let (mut games, tools) = match place.user {
        User::Lutris => (lutris::games(pc, place)?, lutris::tools(pc, place)),
        User::Heroic => (heroic::games(pc, place)?, heroic::tools(pc, place)),
        _ => (bottles::games(pc, place)?, bottles::tools(pc, place)),
    };
    games.sort_by_key(|game| (game.name.to_lowercase(), game.key.clone()));
    Ok(Shelf { place: place.clone(), games, tools })
}

/// Is this program open at this moment? It would write its files again.
pub fn open(pc: &Pc, place: &Place) -> bool {
    let name = place.program().to_lowercase();
    // some systems start it with a program of the same name in front of it
    let is_it = |word: &str| word.trim_start_matches('.').trim_end_matches("-wrapped").eq_ignore_ascii_case(&name);
    // python3 /usr/bin/lutris, or electron /usr/lib/heroic/app.asar
    let runs_it = |pid: i32| {
        let words = pc.read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let mut words = words.split('\0').filter(|word| !word.is_empty());
        let first = words.next().unwrap_or_default().rsplit('/').next().unwrap_or_default().to_lowercase();
        if !["python", "electron", "node"].iter().any(|one| first.starts_with(one)) {
            return is_it(&first);
        }
        let script = words.find(|word| !word.starts_with('-')).map(Path::new);
        script.is_some_and(|path| {
            let of = |part: Option<&std::ffi::OsStr>| part.and_then(|part| part.to_str()).is_some_and(is_it);
            of(path.file_name())
                || (path.extension().is_some_and(|kind| kind == "asar") && path.ancestors().skip(1).take(2).any(|up| of(up.file_name())))
        })
    };
    library::own_programs(pc).iter().any(|(pid, one)| is_it(one) || runs_it(*pid))
}

// ---------- what a setting says ----------

fn text(value: &Json) -> String {
    match value {
        Json::String(text) => text.clone(),
        Json::Null => String::new(),
        other => other.to_string(),
    }
}

/// `A=1 B="two words"`: how variables are typed and shown.
fn variables<'a>(all: impl Iterator<Item = (&'a String, String)>) -> String {
    all.map(|(name, value)| format!("{name}={}", if value.is_empty() { value } else { quoted(&value) })).collect::<Vec<_>>().join(" ")
}

impl Shelf {
    /// A value as it is shown and typed. "": there is none.
    pub fn words(&self, part: Part, value: Option<&Json>) -> String {
        let Some(value) = value else { return String::new() };
        match (self.place.user, part) {
            (_, Part::MangoHud | Part::GameMode) => (if is_on(value) { "on" } else { "off" }).into(),
            (User::Heroic, Part::Tool) => text(&value["name"]),
            (User::Lutris, Part::Tool) if value == lutris::NEWEST => tr!("the latest GE-Proton"),
            (User::Heroic, Part::Variables) => {
                let pairs = value.as_array().into_iter().flatten().filter_map(|one| Some((one["key"].as_str()?.to_string(), text(&one["value"]))));
                let pairs: Vec<(String, String)> = pairs.collect();
                variables(pairs.iter().map(|(name, value)| (name, value.clone())))
            }
            (_, Part::Variables) => variables(value.as_object().into_iter().flatten().map(|(name, value)| (name, text(value)))),
            (User::Heroic, Part::Front) => {
                let one = |one: &Json| format!("{} {}", quoted(&text(&one["exe"])), text(&one["args"])).trim().to_string();
                value.as_array().into_iter().flatten().map(one).collect::<Vec<_>>().join(" ")
            }
            _ => text(value),
        }
    }

    /// What was typed, as it has to stand in the file. None: nothing of its own. Err: why that can't be used.
    pub fn value(&self, part: Part, typed: &str) -> Result<Option<Json>, String> {
        let typed = typed.trim();
        if typed.is_empty() {
            return Ok(None);
        }
        if typed.chars().any(char::is_control) || typed.len() > 4000 {
            return Err(tr!("That has to be one line of text, and not a very long one."));
        }
        let broken = || tr!("Only words can stand here, with quotation marks around those that have a space in them.");
        Ok(Some(match part {
            Part::MangoHud | Part::GameMode => json!(typed == "on"),
            Part::Tool => self
                .tools
                .iter()
                .find(|tool| tool.name == typed)
                .ok_or_else(|| tr!("{tool} isn't here any more. Choose another one.", tool = typed))?
                .value
                .clone(),
            Part::Variables => {
                let words = plain_words(typed).ok_or_else(broken)?;
                let pair = |word: &String| {
                    let name = variable(word)
                        .ok_or_else(|| tr!("“{word}” isn't a variable. They look like this: NAME=value", word = printable(word, 100)))?;
                    Ok((name.to_string(), word[name.len() + 1..].to_string()))
                };
                let pairs = words.iter().map(pair).collect::<Result<Vec<(String, String)>, String>>()?;
                if self.place.user == User::Heroic {
                    pairs.iter().map(|(name, value)| json!({"key": name, "value": value})).collect()
                } else {
                    Json::Object(pairs.into_iter().map(|(name, value)| (name, Json::String(value))).collect())
                }
            }
            Part::Front => {
                let words = plain_words(typed).ok_or_else(broken)?;
                if self.place.user == User::Heroic {
                    let rest = words[1..].iter().map(|word| quoted(word)).collect::<Vec<_>>().join(" ");
                    json!([{"exe": words[0], "args": rest}])
                } else {
                    Json::String(typed.into())
                }
            }
            Part::Options => {
                if plain_words(typed).is_none() {
                    return Err(broken());
                }
                Json::String(typed.into())
            }
        }))
    }

    /// The options of this program are there, but Bottles doesn't use them.
    pub fn is_off(&self, game: &Game, part: Part) -> bool {
        part == Part::Options && game.beside.get(&part).is_some_and(|one| one.own == Some(json!(false)))
    }

    /// All that counts for this game. Lutris takes its own variables, and those for all games beside them.
    pub fn counts(&self, game: &Game, part: Part) -> Option<Json> {
        if self.is_off(game, part) {
            return None;
        }
        let setting = game.parts.get(&part)?;
        match (self.place.user, &setting.own, &setting.usual) {
            (User::Lutris, Some(Json::Object(own)), Some(Json::Object(usual))) if part == Part::Variables => {
                Some(Json::Object(usual.iter().chain(own).map(|(name, value)| (name.clone(), value.clone())).collect()))
            }
            _ => self.now(game, part).cloned(),
        }
    }

    /// What counts for this game: its own value, or the usual one.
    pub fn now<'a>(&self, game: &'a Game, part: Part) -> Option<&'a Json> {
        let setting = game.parts.get(&part)?;
        setting.own.as_ref().or(setting.usual.as_ref())
    }
}

/// Lutris also has numbers and words for that.
fn is_on(value: &Json) -> bool {
    match value {
        Json::Bool(on) => *on,
        Json::String(text) => !["", "no", "off", "false", "0"].contains(&text.to_lowercase().as_str()),
        Json::Number(number) => number.as_f64() != Some(0.0),
        _ => false,
    }
}

// ---------- for all of them ----------

fn slurp(path: &Path) -> Option<String> {
    String::from_utf8(library::slurp(path)?).ok()
}

fn yaml_of(path: &Path) -> Json {
    yaml_in(path).unwrap_or(Json::Null)
}

/// What stands in one of their files. Null: it isn't there. None: it is, but nobody can tell what it says.
fn sure(path: &Path, read: impl Fn(&str) -> Option<Json>) -> Option<Json> {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    if path.symlink_metadata().is_err_and(|why| matches!(why.kind(), NotFound | NotADirectory)) {
        return Some(Json::Null);
    }
    read(&slurp(path)?)
}

fn yaml_in(path: &Path) -> Option<Json> {
    sure(path, yaml::read)
}

fn json_in(path: &Path) -> Option<Json> {
    sure(path, |text| if text.trim().is_empty() { Some(Json::Null) } else { serde_json::from_str(text).ok() })
}

fn unreadable(pc: &Pc, path: &Path) -> String {
    tr!("The file {path} can't be read.", path = shown(pc, path))
}

/// A path in one of their files. "~" is the home folder.
fn place_of(pc: &Pc, text: &str) -> Option<PathBuf> {
    match text.strip_prefix("~/") {
        Some(rest) => Some(pc.home.join(rest)),
        None => text.starts_with('/').then(|| if Path::new(text).starts_with(&pc.home) { text.into() } else { pc.path(text) }),
    }
}

fn setting(way: &[&str], own: &Json, usual: Option<&Json>) -> Setting {
    let there = |value: &&Json| !value.is_null();
    Setting {
        way: way.iter().map(|key| (*key).into()).collect(),
        own: yaml::at(own, way).filter(there).cloned(),
        usual: usual.filter(there).cloned(),
    }
}

/// The versions in a folder with one folder for each, the newest first.
fn versions(folder: &Path, program: &str) -> Vec<(String, PathBuf)> {
    let name = |path: PathBuf| Some((path.file_name()?.to_str()?.to_string(), path));
    let mut all: Vec<_> = in_folder(folder).into_iter().filter(|one| one.join(program).is_file()).filter_map(name).collect();
    all.sort_by_key(|(name, _)| std::cmp::Reverse((numbers(name), name.clone())));
    all
}

/// The versions of Proton that Steam has, for the programs that look there, too.
fn of_steam(pc: &Pc, place: &Place) -> Vec<(String, PathBuf)> {
    if place.boxed {
        return vec![]; // what it may see depends on the settings of its sandbox
    }
    let homes = library::places(pc).into_iter().filter(|steam| steam.kind == SteamAs::Own);
    let mut all = vec![];
    for steam in homes {
        all.extend(versions(&steam.home.join("compatibilitytools.d"), "proton"));
        for library in crate::steam::libraries(pc, &steam.home) {
            all.extend(versions(&library.join("steamapps/common"), "proton"));
        }
    }
    all
}

/// Two folders can lead to the same version.
fn single(all: Vec<(String, PathBuf)>) -> Vec<(String, PathBuf)> {
    let mut seen = std::collections::BTreeSet::new();
    all.into_iter().filter(|(name, _)| seen.insert(name.clone())).collect()
}

fn first_file(all: impl IntoIterator<Item = PathBuf>) -> String {
    all.into_iter()
        .find(|file| fs::metadata(file).is_ok_and(|about| about.is_file()))
        .map(|file| file.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn named(name: &str, other: &str) -> String {
    printable(if name.trim().is_empty() { other } else { name }, NAME)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::steam::samples::{furnish, process};

    fn pc() -> (tempfile::TempDir, Pc) {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        (folder, pc)
    }

    fn shelf(pc: &Pc) -> Shelf {
        look(pc, &places(pc)[0]).unwrap()
    }

    fn names(shelf: &Shelf) -> Vec<(&str, &str)> {
        shelf.games.iter().map(|game| (&*game.name, &*game.of)).collect()
    }

    fn says(shelf: &Shelf, n: usize, part: Part) -> String {
        shelf.words(part, shelf.now(&shelf.games[n], part))
    }

    fn tool_names(shelf: &Shelf) -> Vec<&str> {
        shelf.tools.iter().map(|tool| &*tool.name).collect()
    }

    #[test]
    fn none_of_them() {
        let (_folder, pc) = pc();
        assert!(places(&pc).is_empty());
        pc.put("/home/alex/.local/share/lutris/x", "");
        assert_eq!(shelf(&pc).games, [], "it was never opened");
        pc.put("/home/alex/.local/share/lutris/pga.db", "no database");
        assert!(look(&pc, &places(&pc)[0]).unwrap_err().starts_with("The list of games of Lutris can't be read: "));
    }

    #[test]
    fn games_of_lutris() {
        let (_folder, pc) = pc();
        samples::lutris(&pc);
        pc.put("/home/alex/.local/share/icons/hicolor/128x128/apps/lutris_red-lake.png", "x");
        let shelf = shelf(&pc);
        assert_eq!(names(&shelf), [("Red Lake", "Wine"), ("Small Boat", "Linux")]);
        let lake = &shelf.games[0];
        assert!(lake.icon.ends_with("lutris_red-lake.png") && lake.windows == Some(pc.path("/home/alex/Games/lake")));
        let all = Part::ALL.map(|part| says(&shelf, 0, part));
        assert_eq!(all, ["wine-ge-8-26-x86_64", "-windowed", "LANG=C NOTE='two words'", "", "", "on"]);
        assert_eq!(lake.parts[&Part::GameMode].own, None, "that is what counts for all games");
        assert!(!shelf.games[1].parts.contains_key(&Part::Tool), "a game for Linux needs no Wine");
        // its own variables, and those for all games
        pc.put(&format!("/home/alex/{}/system.yml", samples::LUTRIS), "system:\n  env:\n    LANG: de\n    MORE: x\n");
        let more = super::look(&pc, &shelf.place).unwrap();
        assert_eq!(more.words(Part::Variables, more.counts(&more.games[0], Part::Variables).as_ref()), "LANG=C MORE=x NOTE='two words'");
        assert_eq!(more.games[0].parts[&Part::GameMode].usual, None);
        let with = super::look(&pc.clone().programs(&[("gamemoderun", 0, "")]), &shelf.place).unwrap();
        assert_eq!(with.games[0].parts[&Part::GameMode].usual, Some(json!(true)), "Lutris does that by itself");
        // those of a kind of game stand between the two
        pc.put(&format!("/home/alex/{}/runners/wine.yml", samples::LUTRIS), "system:\n  env:\n    MORE: y\n    LAST: z\n");
        let more = super::look(&pc, &shelf.place).unwrap();
        assert_eq!(more.words(Part::Variables, more.counts(&more.games[0], Part::Variables).as_ref()), "LANG=C MORE=y LAST=z NOTE='two words'");
        samples::lutris(&pc);
        assert_eq!(tool_names(&shelf), ["the latest GE-Proton", "wine-ge-8-26-x86_64"]);
        // settings in a folder of their own, and the versions of Proton that Steam has
        furnish(&pc);
        pc.put("/home/alex/.config/lutris/games/red-lake-1.yml", "game: {}\n");
        let shelf = super::look(&pc, places(&pc).iter().find(|place| place.user == User::Lutris).unwrap()).unwrap();
        assert_eq!((says(&shelf, 0, Part::Options), says(&shelf, 0, Part::Tool)), (String::new(), "the latest GE-Proton".into()));
        pc.put(&format!("{}/compatibilitytools.d/GE-Proton10-4/proton", crate::steam::samples::HOME), "x");
        let shelf = super::look(&pc, &shelf.place).unwrap();
        assert!(tool_names(&shelf).contains(&"GE-Proton10-4"), "{:?}", tool_names(&shelf));
    }

    /// Older ones don't know that word, and without umu it starts nothing.
    #[test]
    fn a_lutris_without_the_newest_version() {
        let (_folder, pc) = pc();
        samples::lutris(&pc);
        let own = |rest: &str| format!("/home/alex/{}/{rest}", samples::LUTRIS);
        pc.put(&own("games/red-lake-1.yml"), "game: {}\n");
        let look = || {
            let shelf = shelf(&pc);
            (tool_names(&shelf).contains(&"the latest GE-Proton"), says(&shelf, 0, Part::Tool))
        };
        assert_eq!(look(), (true, "the latest GE-Proton".into()));
        pc.put(&own("lutris.conf"), "[lutris]\nmigration_version = 14\n");
        assert_eq!(look(), (false, String::new()));
        pc.put(&own("lutris.conf"), "[lutris]\nmigration_version = 15\n");
        assert!(look().0);
        fs::remove_file(pc.path("/usr/share/umu/umu-run")).unwrap();
        assert_eq!(look(), (false, String::new()));
        pc.put(&own("runtime/umu/umu_run.py"), "x");
        assert!(look().0);
    }

    #[test]
    fn files_that_say_nothing() {
        let (_folder, pc) = pc();
        samples::lutris(&pc);
        samples::heroic(&pc);
        let own = |rest: &str| format!("/home/alex/{}/{rest}", samples::LUTRIS);
        let unread = || shelf(&pc).games.into_iter().map(|game| game.unread).collect::<Vec<_>>();
        assert_eq!(unread(), [None, None]);
        // Lutris takes the second one, and this is no YAML for others
        let file = pc.put(&own("games/red-lake-1.yml"), "game:\n  prefix: /a\n  prefix: /b\n");
        assert_eq!(unread(), [Some(file), None]);
        samples::lutris(&pc);
        let file = pc.put(&own("runners/wine.yml"), "a: [");
        assert_eq!(unread(), [Some(file), None]);
        pc.put(&format!("/home/alex/{}/gog_store/installed.json", samples::HEROIC), "{\"installed");
        let heroic = places(&pc).into_iter().find(|place| place.user == User::Heroic).unwrap();
        assert_eq!(super::look(&pc, &heroic).unwrap_err(), "The file ~/.config/heroic/gog_store/installed.json can't be read.");
    }

    /// On another drive, or with a home folder that is a link.
    #[test]
    fn a_link_to_their_folder() {
        let (_folder, pc) = pc();
        samples::lutris(&pc);
        let own = pc.home.join(samples::LUTRIS);
        fs::create_dir_all(pc.path("/mnt/big")).unwrap();
        fs::rename(&own, pc.path("/mnt/big/lutris")).unwrap();
        std::os::unix::fs::symlink(pc.path("/mnt/big/lutris"), &own).unwrap();
        assert_eq!(names(&shelf(&pc)), [("Red Lake", "Wine"), ("Small Boat", "Linux")]);
        assert!(folders(&pc).unwrap().contains(&pc.path("/home/alex/Games/lake")));
    }

    #[test]
    fn where_games_are() {
        let (_folder, pc) = pc();
        samples::lutris(&pc);
        let own = |rest: &str| format!("/home/alex/{}/{rest}", samples::LUTRIS);
        let set = |folder: &str| {
            let text = format!("UPDATE games SET directory = '{folder}' WHERE id = 1");
            crate::sqlite::Database::open(&pc.path(own("pga.db")), crate::sqlite::How::Change).unwrap().run(&text).unwrap();
            folders(&pc).map(|all| all.contains(&pc.path(folder)))
        };
        let drive = pc.path("/run/media/alex/Big");
        pc.put("/proc/self/mountinfo", format!("1 0 8:1 / / rw - ext4 /dev/sda1 rw\n2 1 8:2 / {} rw - ext4 /dev/sdb1 rw\n", drive.display()));
        for (folder, yes) in [
            ("/home/alex/lake", true),
            ("/games/lake", true),
            ("/games", false),
            ("/home/alex", false),
            ("/home", false),
            ("/home/alex/Downloads", false),
            ("/home/alex/Documents", false),
            ("/home/alex/Documents/lake", true),
            ("/run/media/alex/Big", false),
            ("/run/media/alex/Big/lake", true),
        ] {
            assert_eq!(set(folder), Ok(yes), "{folder}");
        }
        // one that was added by hand has no folder in the list
        assert!(!folders(&pc).unwrap().contains(&pc.path("/home/alex/Games/boat")));
        set("").unwrap();
        assert!(folders(&pc).unwrap().contains(&pc.path("/home/alex/Games/lake/drive_c")));
        pc.put(&own("games/red-lake-1.yml"), "game:\n  exe: ~/lake/a/b.exe\n  working_dir: ~/lake\n");
        assert!(folders(&pc).unwrap().contains(&pc.home.join("lake")));
        pc.put(&own("games/red-lake-1.yml"), "game: [");
        assert!(folders(&pc).unwrap_err().ends_with("games/red-lake-1.yml can't be read."));
        pc.put(&own("pga.db"), "no database");
        assert!(folders(&pc).is_err());
    }

    #[test]
    fn games_of_heroic() {
        let (_folder, pc) = pc();
        samples::heroic(&pc);
        let shelf = shelf(&pc);
        assert_eq!(names(&shelf), [("Old Mill", "GOG"), ("Own Game", ""), ("Quiet Hills", "Epic")]);
        let all = Part::ALL.map(|part| says(&shelf, 2, part));
        assert_eq!(all, ["GE-Proton9-20", "-nosplash", "PROTON_LOG=1", "nice -n 5", "", "off"]);
        assert_eq!((shelf.games[2].size, shelf.games[0].parts.contains_key(&Part::Tool)), (5_000_000_000, false));
        assert_eq!(says(&shelf, 1, Part::Tool), "Wine Default - 11.0");
        assert_eq!(shelf.games[1].windows, Some(pc.home.join("Games/Heroic/Prefixes/default")));
        assert_eq!(tool_names(&shelf), ["GE-Proton10-4", "GE-Proton9-20", "Wine-GE-8-26"]);
        let wine = &shelf.tools[2].value;
        assert!(wine["type"] == "wine" && wine["lib32"].as_str().unwrap().ends_with("Wine-GE-8-26/lib") && wine["lib"] == "", "{wine}");
        assert!(wine["wineserver"].as_str().unwrap().ends_with("/bin/wineserver"));
        // that of the system is started like any other program
        std::fs::set_permissions(pc.put("/usr/bin/wine", "x"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        std::fs::create_dir_all(pc.path("/usr/lib64")).unwrap();
        let with = pc.clone().looking_in(&[pc.path("/usr/bin")]);
        let system = super::look(&with, &shelf.place).unwrap().tools.pop().unwrap().value;
        assert_eq!(system.as_object().unwrap().keys().collect::<Vec<_>>(), ["bin", "name", "type"]);
    }

    #[test]
    fn programs_of_bottles() {
        let (_folder, pc) = pc();
        samples::bottles(&pc);
        let shelf = shelf(&pc);
        assert_eq!(shelf.place.name(), "Bottles (Flatpak)");
        assert_eq!(names(&shelf), [("Field", "My Games"), ("Tower: One", "My Games")]);
        assert_eq!(Part::ALL.map(|part| says(&shelf, 0, part)), ["soda-9.0-1", "-dx11", "", "", "off", "on"]);
        assert_eq!(says(&shelf, 1, Part::GameMode), "off");
        assert_eq!(tool_names(&shelf), ["GE-Proton10-4", "soda-9.0-1"]);
        assert!(shelf.tools.iter().all(|tool| !tool.in_runtime), "there is none");
        // options that are switched off, and a bottle in another place
        let own = |rest: &str| format!("/home/alex/{}/bottles/{rest}", samples::BOTTLES);
        let text = pc
            .read(own("Games/bottle.yml"))
            .unwrap()
            .replace("        arguments: -dx11\n", "        arguments: -dx11\n        arguments_enabled: false\n");
        pc.put(&own("Games/bottle.yml"), text);
        pc.put(&own("Away/placeholder.yml"), "Path: /mnt/more/Away\n");
        pc.put("/mnt/more/Away/bottle.yml", "Name: Away\nExternal_Programs:\n  a:\n    name: Boat\nRunner: GE-Proton10-4\n");
        pc.put(&own("Gone/placeholder.yml"), "Path: /mnt/gone\n");
        pc.put("/home/alex/.local/share/Steam/steamapps/common/SteamLinuxRuntime_sniper/_v2-entry-point", "x");
        pc.put("/home/alex/.local/share/Steam/steamapps/libraryfolders.vdf", "");
        let shelf = super::look(&pc, places(&pc).iter().find(|place| place.user == User::Bottles).unwrap()).unwrap();
        assert_eq!(names(&shelf), [("Boat", "Away"), ("Field", "My Games"), ("Tower: One", "My Games")]);
        assert_eq!((shelf.counts(&shelf.games[1], Part::Options), says(&shelf, 1, Part::Options)), (None, "-dx11".into()));
        assert_eq!(shelf.tools.iter().map(|tool| tool.in_runtime).collect::<Vec<_>>(), [true, false]);
    }

    #[test]
    fn which_ones_are_open() {
        let (_folder, pc) = pc();
        samples::heroic(&pc);
        let place = places(&pc).remove(0);
        assert!(!open(&pc, &place));
        process(&pc, 700, "heroic", &["/opt/Heroic/heroic"], "");
        assert!(open(&pc, &place));
        std::fs::remove_dir_all(pc.path("/proc/700")).unwrap();
        // it can run in another program
        process(&pc, 701, "electron", &["/usr/lib/electron39/electron", "/usr/lib/code/app.asar"], "");
        process(&pc, 702, "python3", &["/usr/bin/python3", "/home/alex/heroic/notes.py"], "");
        process(&pc, 703, "vim", &["vim", "heroic"], "");
        assert!(!open(&pc, &place));
        process(&pc, 704, "electron", &["/usr/lib/electron39/electron", "--no-sandbox", "/usr/share/heroic/app.asar"], "");
        assert!(open(&pc, &place));
        samples::lutris(&pc);
        let lutris = places(&pc).into_iter().find(|place| place.user == User::Lutris).unwrap();
        assert!(!open(&pc, &lutris));
        process(&pc, 705, "python3", &["/usr/bin/env python3", "/usr/bin/lutris"], "");
        assert!(!open(&pc, &lutris), "that isn't Python");
        process(&pc, 706, "python3", &["python3", "-B", "/usr/bin/lutris", "lutris:rungame/x"], "");
        assert!(open(&pc, &lutris));
        std::fs::remove_dir_all(pc.path("/proc/706")).unwrap();
        process(&pc, 707, ".lutris-wrapped", &["/nix/store/x/bin/python3.13", "/nix/store/y/bin/.lutris-wrapped"], "");
        assert!(open(&pc, &lutris));
    }

    #[test]
    fn what_can_be_typed() {
        let (_folder, pc) = pc();
        samples::heroic(&pc);
        let heroic = shelf(&pc);
        let value = |part, typed: &str| heroic.value(part, typed);
        assert_eq!(value(Part::Options, "  "), Ok(None));
        assert_eq!(
            value(Part::Variables, "A=1 B=\"two words\" C="),
            Ok(Some(json!([{"key": "A", "value": "1"}, {"key": "B", "value": "two words"}, {"key": "C", "value": ""}])))
        );
        assert!(value(Part::Variables, "A=1 hello").unwrap_err().contains("“hello” isn't a variable"));
        assert!(value(Part::Variables, "A=\"1").is_err() && value(Part::Front, "nice; rm x").is_err() && value(Part::Options, "a\nb").is_err());
        let front = value(Part::Front, "'/opt/my tools/run' --a 'b c'").unwrap();
        assert_eq!(front, Some(json!([{"exe": "/opt/my tools/run", "args": "--a 'b c'"}])));
        assert_eq!(heroic.words(Part::Front, front.as_ref()), "'/opt/my tools/run' --a 'b c'");
        assert_eq!(value(Part::Tool, "GE-Proton10-4").unwrap().unwrap()["type"], "proton");
        assert!(value(Part::Tool, "other").unwrap_err().contains("isn't here any more"));
    }
}
