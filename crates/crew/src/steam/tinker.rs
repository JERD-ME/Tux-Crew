// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! SteamTinkerLaunch: a program between Steam and a game that has its own settings for each game, and its own windows. This finds it, reads its
//! settings together with what it says about them, and changes them with its own command, which writes them one at a time.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::change::Plan;
use super::library::{self, Kind, Shelf, Title};
use super::options::{self, GAME, Parts, parts};
use crate::cleanup::shown;
use crate::files::keep_private;
use crate::pc::{Pc, Stopper, in_folder};
use crate::step::{Ended, Fix, Job, ended, worked};
use crate::text::{is_printable, printable};
use crate::{gametools, odd, tr, trn};

pub const PROGRAM: &str = "steamtinkerlaunch";
pub const NAME: &str = "SteamTinkerLaunch";
/// What Steam calls it among the compatibility tools.
pub const TOOL: &str = "Proton-stl";
/// For Steam as a Flatpak. All that it needs is in there.
const ADD_ON: &str = "com.valvesoftware.Steam.Utility.steamtinkerlaunch";
const PAGES: &[&str] = &["STEAMTINKERLAUNCH"];
/// It looks for all versions of Proton each time.
const LIMIT: f64 = 60.0;
const LARGEST: u64 = 1 << 20;
const LONG: usize = 2000;
/// In its settings, that stands for the folder where they are.
const OWN_FOLDER: &str = "STLCFGDIR";
/// With one of these in its words, it does something else: it starts a game, takes another language, or runs the other words as a command.
const TAKEN: [&str; 4] = ["steamapps/common", "link2ea", "lang=", "%verb%"];
/// The first line of its template. It adds that one by itself.
const VERSION: &str = "config Version";
/// It has windows since this version of yad, and doesn't do anything with an older one, not even start a game.
const YAD: [u64; 2] = [7, 2];

/// 0 and 1 are numbers there, and not off and on.
const NUMBERS: [&str; 9] = [
    "WAITFORCUSTOMCMD",
    "INJECTWAIT",
    "IGCSWAIT",
    "UUUPATCHWAIT",
    "DXVK_HUD",
    "CREATEDESKTOPICON",
    "STL_VKD3D_TEST_DEBUG",
    "PDBRATINGCACHE",
    "VORTEXDEVICESCALEFACTOR",
];
/// What it takes for these.
const CHOICES: [(&str, &[&str]); 11] = [
    ("VULKANPOSTPROCESSOR", &["none", "vkBasalt"]),
    ("REDIRCOMPDATA", &["disabled", "single-proton", "global-proton"]),
    ("REDIRSTEAMUSER", &["disabled", "symlink", "restore-backup"]),
    ("MO2MODE", &["disabled", "gui", "silent"]),
    (
        "RESTORESTEAMUSER",
        &[
            "none",
            "ask-always",
            "ask-if-dst-has-no-backup-timestamp",
            "ask-if-unsure",
            "restore-always",
            "restore-if-backup-timestamp-is-newer",
            "restore-if-dst-has-no-backup-timestamp",
            "restore-if-dst-is-empty",
        ],
    ),
    ("DXVK_LOG_LEVEL", &["none", "error", "warn", "info", "debug"]),
    ("SPEKVERS", &["stable", "nightly", "custom"]),
    ("STL_VKD3D_DEBUG", &["none", "err", "info", "fixme", "warn", "trace"]),
    ("STL_VKD3D_SHADER_DEBUG", &["none", "err", "info", "fixme", "warn", "trace"]),
    ("LOGLEVEL", &["0", "1", "2"]),
    ("STARTMENU", &["Editor", "Favorites", "Game", "Menu"]),
];
/// The ones with a version of Proton.
const PROTONS: [&str; 5] = ["USEPROTON", "USEVORTEXPROTON", "USEMO2PROTON", "USEHMMPROTON", "USEDPRSPROTON"];
/// A key for a website. The words of a command are for everybody on this PC to see, so that one is only for its own window.
const LEFT_OUT: [&str; 1] = ["SGDBAPIKEY"];

/// What people change most, in this order.
const OFTEN: [&str; 22] = [
    "USEPROTON",
    "GAMEARGS",
    "USEGAMEMODERUN",
    "USEMANGOHUD",
    "DXVK_FPSLIMIT",
    "VULKANPOSTPROCESSOR",
    "USERESHADE",
    "USESPECIALK",
    "USEVORTEX",
    "MO2MODE",
    "USEPRIMERUN",
    "USEDLSS",
    "USERAYTRACING",
    "DXVK_HDR",
    "GAMESCREENRES",
    "TOGGLEWINDOWS",
    "BLOCKINTERNET",
    "BACKUPSTEAMUSER",
    "AUTOBUMPGE",
    "USERSTART",
    "USERSTOP",
    "WAITEDITOR",
];

/// What some of its settings are called here. The rest has the words of the program itself.
fn title(name: &str) -> Option<String> {
    Some(match name {
        "USEPROTON" => tr!("Version of Proton"),
        "GAMEARGS" => tr!("Options for the game"),
        "USEGAMEMODERUN" => tr!("Start it with GameMode"),
        "USEMANGOHUD" => tr!("Show the numbers of MangoHud"),
        "DXVK_FPSLIMIT" => tr!("Frames per second at most, by DXVK"),
        "VULKANPOSTPROCESSOR" => tr!("Effects on the picture, for games with Vulkan"),
        "USERESHADE" => tr!("ReShade, downloaded before the start"),
        "USESPECIALK" => tr!("Special K, downloaded before the start"),
        "USEVORTEX" => tr!("Mods by Vortex"),
        "MO2MODE" => tr!("Mods by Mod Organizer 2"),
        "USEPRIMERUN" => tr!("Use the NVIDIA card of a laptop with two graphics cards"),
        "USEDLSS" => tr!("All that DLSS needs"),
        "USERAYTRACING" => tr!("Ray tracing"),
        "DXVK_HDR" => tr!("HDR by DXVK"),
        "GAMESCREENRES" => tr!("Size of the display while it runs"),
        "TOGGLEWINDOWS" => tr!("Hide all other windows while it runs"),
        "BLOCKINTERNET" => tr!("Without internet"),
        "BACKUPSTEAMUSER" => tr!("Copy the saved games in its Windows data after playing"),
        "AUTOBUMPGE" => tr!("Always take the newest GE-Proton"),
        "USERSTART" => tr!("Run this program before the game"),
        "USERSTOP" => tr!("Run this program after the game"),
        "WAITEDITOR" => tr!("Seconds that its window waits before the start (0: no window)"),
        _ => return None,
    })
}

/// What somebody should know who sets it to this.
fn warning(name: &str, value: &str) -> Option<String> {
    Some(match (name, value) {
        ("DELPFX", "1") => {
            tr!("Careful with {name}: the Windows data of the game are deleted before each start, with all saved games that are in there.", name)
        }
        ("REDIRCOMPDATA", "single-proton" | "global-proton") | ("USEWINE", "1") => {
            tr!("Careful with {name}: the game gets other Windows data, and doesn't find the saved games in the old ones.", name)
        }
        ("USESUSYM" | "USEGLOBSUSYM", "1") | ("REDIRSTEAMUSER", "symlink" | "restore-backup") => tr!(
            "Careful with {name}: the folder with the saved games moves to {program}, and the game may not find them there. Make a copy of them first on the page Game saves.",
            name,
            program = NAME
        ),
        // the last one only fills an empty folder
        ("RESTORESTEAMUSER", value) if value.starts_with("restore-") && value != "restore-if-dst-is-empty" => tr!(
            "Careful with {name}: before the game starts, the copy of {program} replaces its saved games, also when they are newer than the copy.",
            name,
            program = NAME
        ),
        ("BLOCKINTERNET", "1") => tr!("Without internet, many games that need an account don't start."),
        _ => return None,
    })
}

/// One of its settings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Entry {
    pub name: String,
    /// What the program says about it, in its own language.
    about: String,
    pub value: String,
    /// What it is without being told.
    pub usual: String,
    /// Nobody knows what this one is without being told, so an empty one stays empty.
    pub plain: bool,
}

/// How it can be changed.
#[derive(Debug, Clone, PartialEq)]
pub enum Sort {
    /// "1" is on.
    Tick,
    Choice(Vec<String>),
    Text,
}

impl Entry {
    pub fn title(&self) -> String {
        match title(&self.name) {
            Some(title) => title,
            None if self.about.is_empty() => self.name.clone(),
            None => self.about.clone(),
        }
    }

    pub fn sort(&self, protons: &[String]) -> Sort {
        let name = &self.name[..];
        let bit = |value: &str| ["0", "1"].contains(&value);
        if bit(&self.usual) && bit(&self.value) && !NUMBERS.contains(&name) {
            return Sort::Tick;
        }
        let mut all: Vec<String> = match CHOICES.iter().find(|(one, _)| *one == name) {
            Some((_, all)) => all.iter().map(ToString::to_string).collect(),
            None if PROTONS.contains(&name) && !protons.is_empty() => [self.usual.clone()].into_iter().chain(protons.iter().cloned()).collect(),
            None => return Sort::Text,
        };
        if !all.contains(&self.value) {
            all.push(self.value.clone());
        }
        Sort::Choice(all)
    }

    /// What was typed, ready to use, or why it can't be used.
    pub fn checked(&self, typed: &str) -> Result<String, String> {
        let typed = typed.trim();
        if typed.is_empty() {
            return Ok(if self.plain { String::new() } else { self.usual.clone() });
        }
        if typed.contains('"') || typed.len() > LONG || !typed.chars().all(is_printable) {
            return Err(tr!("{setting}: {program} can't store quotation marks (\"), or more than one line.", setting = self.title(), program = NAME));
        }
        if let Some(word) = TAKEN.iter().find(|word| typed.contains(**word)) {
            return Err(tr!(
                "{setting}: {program} does something else with every command that has “{word}” in it. Set this one in its own menu.",
                setting = self.title(),
                program = NAME,
                word
            ));
        }
        Ok(typed.into())
    }
}

/// Lines such as NAME="value", each with its explanation before it.
fn read(text: &str) -> Vec<Entry> {
    let mut found: Vec<Entry> = vec![];
    let mut about = String::new();
    for line in text.lines().map(str::trim) {
        if let Some(words) = line.strip_prefix("##") {
            about = printable(words, 600);
            continue;
        }
        let said = std::mem::take(&mut about);
        let Some((name, value)) = line.split_once('=') else { continue };
        let is_name = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if !is_name || LEFT_OUT.contains(&name) {
            continue;
        }
        let value = value.replace('"', "");
        // where nobody has translated it, it says the name of the text
        let about = if said.starts_with("DESC_") || said.starts_with(VERSION) { String::new() } else { said };
        match found.iter_mut().find(|one| one.name == name) {
            Some(one) => one.value = value, // the last one counts
            None => found.push(Entry { name: name.into(), about, usual: value.clone(), value, plain: false }),
        }
    }
    found
}

fn read_file(file: &Path) -> Vec<Entry> {
    let fine = file.metadata().is_ok_and(|about| about.is_file() && about.len() <= LARGEST);
    let text = if fine { fs::read(file).unwrap_or_default() } else { vec![] };
    read(&String::from_utf8_lossy(&text))
}

// ---------- what there is on this PC ----------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Here,
    Missing,
    /// This kind of Steam can't use it.
    Never,
}

/// Whose settings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Whose {
    /// Those of the program itself, for all games.
    #[default]
    Program,
    Game(u32),
}

impl Whose {
    /// What its command calls it.
    fn word(self) -> String {
        match self {
            Whose::Program => "global".into(),
            Whose::Game(number) => number.to_string(),
        }
    }
}

/// SteamTinkerLaunch for one Steam.
#[derive(Debug, Clone)]
pub struct Desk {
    pub shelf: Shelf,
    pub state: State,
    /// Programs that it needs and that aren't here.
    pub lacks: Vec<&'static str>,
    /// The version of yad here, if that is too old for it.
    pub old_yad: Option<String>,
    /// It has run once, so its settings are there.
    pub ready: bool,
    pub protons: Vec<String>,
    command: Vec<OsString>,
    /// Where its settings are.
    folder: PathBuf,
}

fn add_on(pc: &Pc) -> bool {
    let places = [pc.home.join(".local/share/flatpak/runtime"), pc.path("/var/lib/flatpak/runtime")];
    places.iter().flat_map(|place| in_folder(&place.join(ADD_ON).join(std::env::consts::ARCH))).any(|branch| branch.join("active").exists())
}

/// The one of the system, or the one among the compatibility tools of this Steam.
fn own_program(pc: &Pc, shelf: &Shelf) -> Option<OsString> {
    if pc.have(PROGRAM) {
        return Some(PROGRAM.into());
    }
    let tools = shelf.tools.iter().filter(|tool| tool.id == TOOL).filter_map(|tool| tool.folder.clone());
    tools.map(|folder| folder.join(PROGRAM)).find(|file| file.is_file()).map(Into::into)
}

/// The version of this yad, if it says one that is too old.
fn too_old(pc: &Pc, yad: &str) -> Option<String> {
    let said = pc.ask(10.0, &[], [yad, "--version"]).out;
    // as SteamTinkerLaunch reads it, too
    let version = said.lines().last()?.split_whitespace().next()?.to_string();
    let is_one = version.starts_with(|c: char| c.is_ascii_digit());
    (is_one && library::numbers(&version) < YAD.to_vec()).then_some(version)
}

/// home: which Steam. account: which of its accounts. None: Steam isn't here.
pub fn look(pc: &Pc, home: Option<&Path>, account: Option<u32>) -> Option<Desk> {
    let shelf = library::look(pc, home, account)?;
    let inside = pc.home.join(".var/app").join(super::FLATPAK);
    let config = pc.env_path("XDG_CONFIG_HOME").unwrap_or_else(|| pc.home.join(".config"));
    let (state, command, folder) = match shelf.place.kind {
        Kind::Snap => (State::Never, vec![], config),
        Kind::Flatpak => {
            let run = format!("--command={PROGRAM}");
            let command = ["flatpak", "run", &run, super::FLATPAK].map(OsString::from).to_vec();
            let config = [".config", "config"].map(|name| inside.join(name)).into_iter().find(|place| place.join(PROGRAM).is_dir());
            (if add_on(pc) { State::Here } else { State::Missing }, command, config.unwrap_or_else(|| inside.join("config")))
        }
        Kind::Own => match own_program(pc, &shelf) {
            Some(program) => (State::Here, vec![program], config),
            None => (State::Missing, vec![], config),
        },
    };
    let folder = folder.join(PROGRAM);
    let mut desk = Desk { state, lacks: vec![], old_yad: None, ready: false, protons: vec![], command, folder, shelf };
    desk.ready = !read_file(&desk.template()).is_empty();
    if state == State::Here && desk.shelf.place.kind == Kind::Own {
        let needs = gametools::ALL.iter().find(|item| item.id == PROGRAM).map(|item| item.needs).unwrap_or_default();
        // it can have been told about another one
        let told = desk.yad(pc);
        let there = |names: &[&str]| names.iter().any(|name| pc.have(name) || told.is_some() && *name == "yad");
        desk.lacks = needs.iter().filter(|(names, _)| !there(names)).map(|(_, package)| *package).collect();
        if desk.lacks.is_empty() {
            desk.old_yad = too_old(pc, told.as_deref().unwrap_or("yad"));
        }
    }
    if desk.usable() {
        let words = desk.words(&["listproton", "name"]);
        let said = pc.ask(LIMIT, &[], &words);
        // what it has to say otherwise begins with the time: "Wed Dec 30 … WARN - name of the function - words"
        let fits = |line: &&str| !line.is_empty() && line.len() <= 200 && !line.contains(['"', ';']) && !line.contains(" - ");
        desk.protons = said.out.lines().map(str::trim).filter(fits).map(|line| printable(line, 200)).collect();
        odd::note(pc, PAGES, &[PROGRAM, "listproton", "name"], &said.out, !desk.protons.is_empty() || said.code != 0);
    }
    Some(desk)
}

/// Does the game start with it?
pub fn uses(game: &Title) -> bool {
    game.tool == TOOL || in_options(&game.options)
}

fn is_it(word: &str) -> bool {
    word.trim_matches(['"', '\'']).rsplit('/').next() == Some(PROGRAM)
}

fn in_options(line: &str) -> bool {
    match parts(line) {
        Some(parts) => parts.helpers.iter().any(|word| is_it(word)),
        None => line.split_whitespace().any(is_it),
    }
}

/// The same launch options without it.
fn without(line: &str) -> Result<String, String> {
    let mut all: Parts = parts(line).ok_or_else(options::own_line)?;
    all.helpers.retain(|word| !is_it(word));
    Ok(options::joined(all))
}

impl Desk {
    fn words(&self, more: &[&str]) -> Vec<OsString> {
        self.command.iter().cloned().chain(more.iter().map(OsString::from)).collect()
    }

    /// It is here with all that it needs, and has made its settings.
    pub fn usable(&self) -> bool {
        self.state == State::Here && self.ready && self.lacks.is_empty() && self.old_yad.is_none()
    }

    /// The yad that its settings name, if that is there. Otherwise it takes the one of the system.
    fn yad(&self, pc: &Pc) -> Option<String> {
        self.settings(Whose::Program).into_iter().find(|one| one.name == "YAD").map(|one| one.value).filter(|yad| !yad.is_empty() && pc.have(yad))
    }

    /// It can download a newer yad for itself. Its makers only have that for this kind of processor.
    pub fn newer_yad(&self) -> Option<Fix> {
        if std::env::consts::ARCH != "x86_64" {
            return None;
        }
        let (command, desk) = (self.words(&["yad", "ai"]), self.clone());
        let stopper = Stopper::default();
        let stop = stopper.clone();
        let job: Job = Arc::new(move |pc, emit| {
            pc.stream_with(&command, emit, None, &stop);
            match desk.yad(pc) {
                Some(yad) if too_old(pc, &yad).is_none() => ended::DONE.into(),
                _ if stop.stopped() => ended::STOPPED.into(),
                _ => Ended::with(ended::FAILED, tr!("{program} still has no newer yad. The output says why.", program = NAME)),
            }
        });
        let title = tr!("Let {program} download a newer yad", program = NAME);
        let note = tr!(
            "It downloads an AppImage of yad from GitHub into {folder} and uses only that one. The yad of your system stays as it is.",
            folder = self.folder.join("downloads").to_string_lossy()
        );
        Some(Desk::step("tinker-yad", title, note, stopper, job))
    }

    /// Where its settings are.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Its settings for games that it doesn't know yet.
    fn template(&self) -> PathBuf {
        self.folder.join("default_template.conf")
    }

    fn file(&self, whose: Whose) -> PathBuf {
        match whose {
            Whose::Program => self.folder.join("global.conf"),
            Whose::Game(number) => self.folder.join(format!("gamecfgs/id/{number}.conf")),
        }
    }

    pub fn game(&self, whose: Whose) -> Option<&Title> {
        self.shelf.games.iter().find(|game| whose == Whose::Game(game.number))
    }

    /// The games that it has settings for already.
    fn known(&self) -> Vec<u32> {
        let number = |file: PathBuf| file.file_name()?.to_str()?.strip_suffix(".conf")?.parse().ok();
        in_folder(&self.folder.join("gamecfgs/id")).into_iter().filter_map(number).collect()
    }

    /// Would a change of all of them reach other games too?
    pub fn others(&self, whose: Whose) -> usize {
        self.known().into_iter().filter(|number| whose != Whose::Game(*number)).count()
    }

    pub fn settings(&self, whose: Whose) -> Vec<Entry> {
        if whose == Whose::Program {
            let all = read_file(&self.file(whose));
            return all.into_iter().map(|one| Entry { plain: true, ..one }).collect();
        }
        let mut all = read_file(&self.template());
        for one in read_file(&self.file(whose)) {
            match all.iter_mut().find(|other| other.name == one.name) {
                Some(other) => other.value = one.value,
                None => all.push(one),
            }
        }
        all
    }

    /// What this Steam is called.
    fn steam(&self) -> &str {
        let at = self.shelf.places.iter().position(|place| *place == self.shelf.place);
        at.and_then(|at| self.shelf.place_names.get(at)).map_or("Steam", |name| name)
    }

    /// How the settings are called for the user.
    fn name(&self, whose: Whose) -> String {
        self.game(whose).map_or_else(|| NAME.into(), |game| game.name.clone())
    }

    /// The same value as it stands in the file.
    fn stored(&self, value: &str) -> String {
        value.replace(&*self.folder.to_string_lossy(), OWN_FOLDER)
    }

    // ---------- the steps ----------

    fn step(id: &str, title: String, note: String, stopper: Stopper, job: Job) -> Fix {
        Fix { record: "tool".into(), group: String::new(), stop: Some(stopper), ..Fix::own(id, title, note, job) }
    }

    /// It makes its settings the first time that it runs.
    pub fn prepare(&self, pc: &Pc) -> Fix {
        let (command, template) = (self.words(&["--version"]), self.template());
        let stopper = Stopper::default();
        let stop = stopper.clone();
        let job: Job = Arc::new(move |pc, emit| {
            pc.stream_with(&command, emit, None, &stop);
            match () {
                () if !read_file(&template).is_empty() => ended::DONE.into(),
                () if stop.stopped() => ended::STOPPED.into(),
                () => Ended::with(ended::FAILED, tr!("{program} has made no settings. The output says why.", program = NAME)),
            }
        });
        let note = tr!("It runs once without a game, and puts its settings into {folder}.", folder = shown(pc, &self.folder));
        Desk::step("tinker-first", tr!("Let {program} make its settings", program = NAME), note, stopper, job)
    }

    /// Changes these settings: the name and the new value of each. all: for every game that it has settings for.
    pub fn save(&self, whose: Whose, new: &BTreeMap<String, String>, all: bool) -> Result<Fix, String> {
        let entries = self.settings(whose);
        let mut changes: Vec<(String, String)> = vec![];
        let (mut note, mut warnings) = (vec![], vec![]);
        for entry in &entries {
            let Some(typed) = new.get(&entry.name) else { continue };
            let value = entry.checked(typed)?;
            if value == entry.value && !all {
                continue;
            }
            let show = |value: &str| if value.is_empty() { tr!("nothing") } else { value.to_string() };
            let (now, then) = (show(&entry.value), show(&value));
            note.push(format!("{} ({})\n    {} {now}\n    {} {then}", entry.title(), entry.name, tr!("now:"), tr!("then:")));
            warnings.extend(warning(&entry.name, &value));
            changes.push((entry.name.clone(), value));
        }
        if changes.is_empty() {
            return Err(tr!("Nothing is different from what it has already."));
        }
        note.extend(warnings);
        if self.shelf.places.len() > 1 {
            note.insert(0, tr!("In {steam}:", steam = self.steam()));
        }
        let others = self.others(whose);
        if all && others > 0 {
            note.push(trn!(
                "{n} other game that {program} has settings for gets the same.",
                "{n} other games that {program} has settings for get the same.",
                others,
                program = NAME
            ));
        }
        if let Some(game) = self.game(whose).filter(|game| !uses(game)) {
            note.push(tr!("{game} doesn't start with {program} yet. Until it does, this changes nothing for it.", game = game.name, program = NAME));
        }
        let title = match whose {
            Whose::Program => trn!("Change {n} setting of {program}", "Change {n} settings of {program}", changes.len(), program = NAME),
            Whose::Game(_) => trn!(
                "Change {n} setting of {program} for {name}",
                "Change {n} settings of {program} for {name}",
                changes.len(),
                program = NAME,
                name = self.name(whose)
            ),
        };
        let stopper = Stopper::default();
        let (desk, stop) = (self.clone(), stopper.clone());
        let job: Job = Arc::new(move |pc, emit| {
            let playing = library::playing(pc);
            let concerned = |number: &&u32| all || whose == Whose::Game(**number) || whose == Whose::Program;
            if let Some(number) = playing.iter().find(concerned) {
                let name = desk.game(Whose::Game(*number)).map_or_else(|| number.to_string(), |game| game.name.clone());
                emit.line(&tr!("{name} is running. Close it first, then try again.", name));
                return ended::HELD.into();
            }
            if let Err(error) = desk.begin(whose) {
                return Ended::with(ended::FAILED, tr!("Its settings for this game can't be made: {error}", error));
            }
            let target = if all { "all".into() } else { whose.word() };
            for (name, value) in &changes {
                if stop.stopped() {
                    break;
                }
                // an empty word is a mistake for it, and this is its own way to say that
                let value = if value.is_empty() { "DUMMY" } else { &value[..] };
                pc.stream_with(&desk.words(&["set", name, &target, value]), emit, None, &stop);
            }
            // it ends well in any case, so only its files say what it did
            let files: Vec<PathBuf> =
                if all { desk.known().into_iter().map(|number| desk.file(Whose::Game(number))).collect() } else { vec![desk.file(whose)] };
            let now: Vec<Vec<Entry>> = files.iter().map(|file| read_file(file)).collect();
            let has = |name: &str, value: &str| {
                !now.is_empty() && now.iter().all(|file| file.iter().any(|one| one.name == name && desk.stored(&one.value) == desk.stored(value)))
            };
            let done = changes.iter().filter(|(name, value)| has(name, value)).count();
            match () {
                () if done == changes.len() => ended::DONE.into(),
                () if stop.stopped() => ended::STOPPED.into(),
                () => Ended::with(
                    if done > 0 { ended::PARTLY } else { ended::FAILED },
                    trn!(
                        "{n} of {all} is changed. The output says why the rest isn't.",
                        "{n} of {all} are changed. The output says why the rest isn't.",
                        done,
                        all = changes.len()
                    ),
                ),
            }
        });
        Ok(Desk::step("tinker-settings", title, note.join("\n"), stopper, job))
    }

    /// Its command only changes settings that are there, so a game that is new to it gets them from its template, as it does that itself.
    fn begin(&self, whose: Whose) -> std::io::Result<()> {
        let file = self.file(whose);
        let Whose::Game(number) = whose else { return Ok(()) };
        if !read_file(&file).is_empty() {
            return Ok(());
        }
        let text = fs::read_to_string(self.template())?;
        let mut lines = String::new();
        for line in text.lines().filter(|line| !line.contains(VERSION)) {
            lines += line;
            lines.push('\n');
        }
        // this one isn't in the template, and nothing adds it later
        lines += &format!("STLDXVKCFG=\"{OWN_FOLDER}/dxvk/{number}.conf\"\n");
        fs::create_dir_all(file.parent().unwrap_or(&self.folder))?;
        keep_private(&file, lines)
    }

    /// How a game starts from now on. None: without it.
    pub fn plan(&self, game: &Title, on: bool) -> Result<Plan, String> {
        let games = [game];
        if !on {
            return match game.tool == TOOL {
                true => Plan::tool(&self.shelf, &games, ""),
                false => Plan::line(&self.shelf, &games, &without),
            };
        }
        let online = tr!(
            "With its usual settings, {program} asks www.protondb.com and Steam's store about each game that starts with it, by the number of the game.",
            program = NAME
        );
        if game.native == Some(true) && self.shelf.tools.iter().all(|tool| tool.id != game.tool || tool.native) {
            // among the compatibility tools, it is one for games made for Windows
            let program = match self.command.first() {
                Some(program) if self.shelf.place.kind == Kind::Own => quoted(&program.to_string_lossy())?,
                _ => PROGRAM.into(),
            };
            let mut plan = Plan::line(&self.shelf, &games, &|line| options::added(line, &format!("{program} {GAME}")))?;
            plan.notes.push(online);
            return Ok(plan);
        }
        if self.shelf.tools.iter().all(|tool| tool.id != TOOL) {
            return Err(tr!("Steam doesn't know {program} as a compatibility tool yet.", program = NAME));
        }
        let mut plan = Plan::tool(&self.shelf, &games, TOOL)?;
        plan.notes.push(tr!("From then on, the version of Proton for it is one of the settings of {program}.", program = NAME));
        plan.notes.push(format!("{} {}", tr!("Protontricks can't work with the game then."), own_tricks()));
        plan.notes.push(online);
        Ok(plan)
    }

    /// Steam has to know it before a game can start with it.
    pub fn unknown(&self) -> bool {
        self.shelf.place.kind == Kind::Own && self.state == State::Here && self.shelf.tools.iter().all(|tool| tool.id != TOOL)
    }

    /// Puts it on Steam's list of compatibility tools.
    pub fn register(&self) -> Fix {
        let command = self.words(&["compat", "add"]);
        let place = self.shelf.place.clone();
        let stopper = Stopper::default();
        let stop = stopper.clone();
        let job: Job = Arc::new(move |pc, emit| {
            pc.stream_with(&command, emit, None, &stop);
            match library::own_tools(pc, &place).iter().any(|tool| tool.id == TOOL) {
                true => ended::DONE.into(),
                false if stop.stopped() => ended::STOPPED.into(),
                false => Ended::with(ended::FAILED, tr!("It isn't on that list yet. The output says why.")),
            }
        });
        let note = tr!("It puts a small folder of its own beside the other compatibility tools. Steam sees it the next time it starts.");
        Desk::step("tinker-add", tr!("Put {program} on Steam's list of compatibility tools", program = NAME), note, stopper, job)
    }

    /// Opens one of its windows, and ends when it is closed.
    pub fn open(&self, window: Window) -> Fix {
        let fetched =
            || tr!("{program} starts it. If it isn't here yet, {program} downloads and installs it first, which takes some minutes.", program = NAME);
        let (words, title, note) = match window {
            Window::Menu(whose) => {
                let number = if let Whose::Game(number) = whose { number.to_string() } else { String::new() };
                let words = ["settings".to_string(), number].into_iter().filter(|word| !word.is_empty()).collect();
                (words, tr!("Menu of {program} for {name}", program = NAME, name = self.name(whose)), String::new())
            }
            Window::Vortex => (vec!["vortex".to_string(), "start".into()], tr!("Open {name}", name = "Vortex"), fetched()),
            Window::Organizer => (vec!["mo2".to_string(), "start".into()], tr!("Open {name}", name = "Mod Organizer 2"), fetched()),
        };
        let command = self.words(&words.iter().map(String::as_str).collect::<Vec<_>>());
        let stopper = Stopper::default();
        let stop = stopper.clone();
        let job: Job = Arc::new(move |pc, emit| {
            emit.line(&tr!("This ends when you close its window."));
            let code = pc.in_own_language().stream_with(&command, emit, None, &stop);
            if code != 0 && stop.stopped() { ended::STOPPED.into() } else { worked(code).into() }
        });
        let free = matches!(window, Window::Menu(_));
        Fix { free, looks: true, record: if free { String::new() } else { "tool".into() }, ..Desk::step("tinker-window", title, note, stopper, job) }
    }
}

/// A path in launch options.
fn quoted(program: &str) -> Result<String, String> {
    match () {
        () if program.contains('\'') => Err(tr!("The folder of {program} has a sign in its name that launch options can't have.", program = NAME)),
        () if program.bytes().all(|b| b.is_ascii_alphanumeric() || b"/._-+".contains(&b)) => Ok(program.into()),
        () => Ok(format!("'{program}'")),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    Menu(Whose),
    Vortex,
    Organizer,
}

/// How it does itself what Protontricks can't do for a game that starts with it.
pub fn own_tricks() -> String {
    tr!(
        "{program} has two settings for that: WINETRICKSPAKS names what Winetricks installs before the game starts, and RUN_WINETRICKS opens the window of Winetricks.",
        program = NAME
    )
}

/// Those that people change most, in their order.
pub fn often(all: &[Entry]) -> Vec<&Entry> {
    OFTEN.iter().filter_map(|name| all.iter().find(|one| one.name == *name)).collect()
}

#[cfg(any(test, feature = "testing"))]
pub mod samples {
    use std::sync::Mutex;

    use super::super::samples::{HOME, unpacked};
    use super::*;

    /// A few lines as they are in the real one.
    pub const TEMPLATE: &str = "## config Version: v14.0.20250602
##########################
## Start the game with this Proton version
USEPROTON=\"\"
## Use compatdata depending on the Proton version - 'single-proton' for using compatdata per game and Proton version
REDIRCOMPDATA=\"disabled\"
## Wait X seconds before starting the custom program after the game executable started
INJECTWAIT=\"0\"
## The own/custom command line arguments used for the game
GAMEARGS=\"none\"
## Enable GameMode for this game
USEGAMEMODERUN=\"0\"
## Enable MangoHud for this game
USEMANGOHUD=\"0\"
## select a Vulkan Post-Processor for use with a Vulkan title
VULKANPOSTPROCESSOR=\"none\"
## The DXVK log path - 'none' for stdout
DXVK_LOG_PATH=\"STLCFGDIR/logs/dxvk\"
## Custom user script executed when a game starts
USERSTART=\"echo\"
## Delete the compatdata dirextory before game launch, so Steam recreates it automatically updated
DELPFX=\"0\"
## DESC_USEPEV_PESEC
USEPEV_PESEC=\"0\"
";
    pub const GLOBAL: &str = "## config Version: v14.0.20250602
##########################
## yad command
YAD=\"/usr/bin/yad\"
## The log level of the logfiles - 0=none, 1=less, 2=all
LOGLEVEL=\"2\"
## Enable the TrayIcon
USETRAYICON=\"1\"
## The key for SteamGridDB
SGDBAPIKEY=\"0123456789\"
";
    const HELPERS: [&str; 9] = ["yad", "git", "wget", "unzip", "xdotool", "xprop", "xrandr", "xwininfo", "xxd"];

    /// Its folder among the compatibility tools of Steam.
    pub fn on_the_list(pc: &Pc) {
        unpacked(pc, HOME, TOOL);
    }

    pub fn settled(pc: &Pc) {
        pc.put("/home/alex/.config/steamtinkerlaunch/default_template.conf", TEMPLATE);
        pc.put("/home/alex/.config/steamtinkerlaunch/global.conf", GLOBAL);
    }

    /// A program that does what the real one does with its files, and writes down what it was asked for. deaf: a setting that it doesn't change.
    pub fn tinker(pc: Pc, deaf: &'static str) -> (Pc, Arc<Mutex<Vec<String>>>) {
        with_yad(pc, deaf, "14.1 (GTK+ 3.24.51)")
    }

    /// The same with another version of yad.
    pub fn with_yad(pc: Pc, deaf: &'static str, version: &'static str) -> (Pc, Arc<Mutex<Vec<String>>>) {
        let asked = Arc::new(Mutex::new(vec![]));
        let (heard, root) = (asked.clone(), pc.clone());
        let pc = pc.answers(move |words| {
            if let [name] = words {
                return (*name == PROGRAM || HELPERS.contains(name) || name.ends_with("/yad.AppImage")).then(Default::default); // is it there?
            }
            if words[1..] == ["--version"] && words[0].ends_with("yad") {
                return Some((0, version.into()));
            }
            if words[1..] == ["--version"] && words[0].ends_with("yad.AppImage") {
                return Some((0, "13.0 (GTK+ 3.24.30)".into()));
            }
            if words[0] != PROGRAM {
                return None;
            }
            if words[1..] == ["yad", "ai"] {
                let newer = root.path("/home/alex/.config/steamtinkerlaunch/downloads/yad.AppImage");
                root.put("/home/alex/.config/steamtinkerlaunch/downloads/yad.AppImage", "");
                root.put("/home/alex/.config/steamtinkerlaunch/global.conf", GLOBAL.replace("/usr/bin/yad", &newer.to_string_lossy()));
                return Some((0, String::new()));
            }
            if version.starts_with("0.") && !root.path("/home/alex/.config/steamtinkerlaunch/downloads/yad.AppImage").exists() {
                let old =
                    "Wed Dec 30 06:00:00 UTC 2026 ERROR - checkIntDeps - Yad version '0.40.0' is too old. You need to update to at least '7.2'\n";
                return Some((0, old.into()));
            }
            if words[1] == "listproton" {
                return Some((0, "GE-Proton10-15\nproton-9.0-4\n".into()));
            }
            heard.lock().unwrap().push(words[1..].join(" "));
            let folder = root.path("/home/alex/.config/steamtinkerlaunch");
            match words[1..] {
                ["--version"] => {
                    settled(&root);
                    Some((0, "steamtinkerlaunch-v14.0.20250602\n".into()))
                }
                ["compat", "add"] => {
                    on_the_list(&root);
                    Some((0, String::new()))
                }
                ["set", name, whose, value] => {
                    let files = match whose {
                        "global" => vec![folder.join("global.conf")],
                        "all" => in_folder(&folder.join("gamecfgs/id")),
                        number => vec![folder.join(format!("gamecfgs/id/{number}.conf"))],
                    };
                    for file in files.iter().filter(|_| name != deaf) {
                        let Ok(text) = fs::read_to_string(file) else { return Some((0, "does not exist - nothing to do - exit\n".into())) };
                        let value = if value == "DUMMY" { "" } else { value };
                        let line = |line: &str| if line.starts_with(&format!("{name}=")) { format!("{name}=\"{value}\"") } else { line.into() };
                        fs::write(file, text.lines().map(line).collect::<Vec<_>>().join("\n") + "\n").unwrap();
                    }
                    Some((0, format!("INFO - commandline - updating entry '{name}' to value '{value}'\n")))
                }
                _ => Some((0, String::new())),
            }
        });
        (pc, asked)
    }
}

#[cfg(test)]
mod tests {
    use super::super::samples::{HOME, furnish, process};
    use super::samples::{GLOBAL, TEMPLATE, on_the_list, settled, tinker, with_yad};
    use super::*;

    const FOLDER: &str = "/home/alex/.config/steamtinkerlaunch";
    const NEON: Whose = Whose::Game(1_091_500);

    fn made() -> (tempfile::TempDir, Pc) {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        furnish(&pc);
        (folder, pc)
    }

    fn run(pc: &Pc, fix: &Fix) -> (Ended, Vec<String>) {
        let mut lines = vec![];
        let ended = fix.job.as_ref().unwrap()(pc, &mut lines);
        (ended, lines)
    }

    fn new(all: &[(&str, &str)]) -> BTreeMap<String, String> {
        all.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect()
    }

    fn value(desk: &Desk, whose: Whose, name: &str) -> String {
        desk.settings(whose).into_iter().find(|one| one.name == name).unwrap().value
    }

    #[test]
    fn its_settings_with_what_they_mean() {
        let all = read(TEMPLATE);
        assert_eq!(all.len(), 11);
        let of = |name: &str| all.iter().find(|one| one.name == name).unwrap();
        assert_eq!(of("DELPFX").title(), "Delete the compatdata dirextory before game launch, so Steam recreates it automatically updated");
        assert_eq!((of("USEPEV_PESEC").title(), of("USEGAMEMODERUN").title()), ("USEPEV_PESEC".into(), "Start it with GameMode".into()));
        let protons = ["GE-Proton10-15".to_string()];
        let sorts = ["USEGAMEMODERUN", "INJECTWAIT", "GAMEARGS"].map(|name| of(name).sort(&protons));
        assert_eq!(sorts, [Sort::Tick, Sort::Text, Sort::Text]);
        let choice = |all: &[&str]| Sort::Choice(all.iter().map(ToString::to_string).collect());
        assert_eq!(of("USEPROTON").sort(&protons), choice(&["", "GE-Proton10-15"]));
        assert_eq!(of("USEPROTON").sort(&[]), Sort::Text);
        assert_eq!(of("VULKANPOSTPROCESSOR").sort(&[]), choice(&["none", "vkBasalt"]));
        // a value that this app doesn't know stays there to be chosen
        let odd = Entry { value: "newer".into(), ..of("VULKANPOSTPROCESSOR").clone() };
        assert_eq!(odd.sort(&[]), choice(&["none", "vkBasalt", "newer"]));
        assert_eq!(
            often(&all).iter().map(|one| &one.name[..]).collect::<Vec<_>>(),
            ["USEPROTON", "GAMEARGS", "USEGAMEMODERUN", "USEMANGOHUD", "VULKANPOSTPROCESSOR", "USERSTART"]
        );
        // the key for a website never gets into a command
        assert_eq!(read(GLOBAL).iter().map(|one| &one.name[..]).collect::<Vec<_>>(), ["YAD", "LOGLEVEL", "USETRAYICON"]);
        assert!(read("x\n=\"1\"\n#A=\"1\"\na-b=\"1\"\n").is_empty());
    }

    #[test]
    fn what_can_be_typed() {
        let one = Entry { name: "GAMEARGS".into(), usual: "none".into(), value: "-high".into(), ..Entry::default() };
        assert_eq!(one.checked("  -novid -w 1280 ").as_deref(), Ok("-novid -w 1280"));
        assert_eq!(one.checked(" ").as_deref(), Ok("none"));
        for typed in ["a \"b\"", "a\nb", "a\u{202e}b"] {
            assert!(one.checked(typed).unwrap_err().contains("quotation marks"), "{typed}");
        }
        for word in TAKEN {
            assert!(one.checked(&format!("-a {word}b")).unwrap_err().contains(&format!("“{word}”")), "{word}");
        }
        // of its own settings, nobody knows what they are without being told
        assert_eq!(Entry { plain: true, ..one.clone() }.checked(" ").as_deref(), Ok(""));
        assert!(one.checked(&"a".repeat(3000)).is_err());
    }

    #[test]
    fn whether_it_is_here() {
        let (_folder, pc) = made();
        let desk = look(&pc, None, None).unwrap();
        assert_eq!((desk.state, desk.ready, desk.lacks.len()), (State::Missing, false, 0));
        on_the_list(&pc);
        let program = pc.path(format!("{HOME}/compatibilitytools.d/{TOOL}/{PROGRAM}"));
        pc.put(&format!("{HOME}/compatibilitytools.d/{TOOL}/{PROGRAM}"), "");
        let desk = look(&pc, None, None).unwrap();
        assert_eq!((desk.state, desk.command.clone()), (State::Here, vec![program.into_os_string()]));
        assert_eq!(desk.lacks.len(), 9); // none of its helpers
        let (pc, _) = tinker(pc, "");
        settled(&pc);
        let desk = look(&pc, None, None).unwrap();
        assert_eq!((desk.state, desk.ready, desk.lacks.len(), desk.command.clone()), (State::Here, true, 0, vec![PROGRAM.into()]));
        assert_eq!(desk.protons, ["GE-Proton10-15", "proton-9.0-4"]);
        assert!(odd::all(&pc).is_empty() && !desk.unknown());
    }

    #[test]
    fn with_steam_from_flathub_and_as_a_snap() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).programs(&[("flatpak", 0, "GE-Proton10-15\n")]);
        let home = "/home/alex/.var/app/com.valvesoftware.Steam";
        pc.put(&format!("{home}/.local/share/Steam/steamapps/appmanifest_440.acf"), "\"AppState\"\n{\n\"appid\" \"440\"\n\"name\" \"Hats\"\n}\n");
        assert_eq!(look(&pc, None, None).unwrap().state, State::Missing);
        pc.put(&format!("/var/lib/flatpak/runtime/{ADD_ON}/{}/stable/active/metadata", std::env::consts::ARCH), "");
        pc.put(&format!("{home}/.config/steamtinkerlaunch/default_template.conf"), TEMPLATE);
        let desk = look(&pc, None, None).unwrap();
        assert_eq!((desk.state, desk.ready, desk.protons.len()), (State::Here, true, 1));
        let words = desk.words(&["set"]).iter().map(|word| word.to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert_eq!(words, ["flatpak", "run", "--command=steamtinkerlaunch", "com.valvesoftware.Steam", "set"]);

        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        let home = "/home/alex/snap/steam/common/.local/share/Steam";
        pc.put(&format!("{home}/steamapps/appmanifest_440.acf"), "\"AppState\"\n{\n\"appid\" \"440\"\n\"name\" \"Hats\"\n}\n");
        assert_eq!(look(&pc, None, None).unwrap().state, State::Never);
    }

    #[test]
    fn it_makes_its_settings() {
        let (_folder, pc) = made();
        let (pc, asked) = tinker(pc, "");
        let desk = look(&pc, None, None).unwrap();
        assert!(!desk.ready && desk.settings(NEON).is_empty());
        let fix = desk.prepare(&pc);
        assert!(fix.note.contains("~/.config/steamtinkerlaunch"), "{}", fix.note);
        assert_eq!(run(&pc, &fix).0, ended::DONE.into());
        assert_eq!(*asked.lock().unwrap(), ["--version"]);
        assert!(look(&pc, None, None).unwrap().ready);
        let broken = pc.programs(&[(PROGRAM, 0, "'yad' not found!")]);
        fs::remove_dir_all(broken.path(FOLDER)).unwrap();
        assert_eq!(run(&broken, &fix).0.code, ended::FAILED);
    }

    #[test]
    fn other_settings_for_a_game() {
        let (_folder, pc) = made();
        settled(&pc);
        let (pc, asked) = tinker(pc, "");
        let desk = look(&pc, None, None).unwrap();
        let fix = desk.save(NEON, &new(&[("USEGAMEMODERUN", "1"), ("GAMEARGS", "-novid -w 1280"), ("USEMANGOHUD", "0")]), false).unwrap();
        assert_eq!(fix.title, "Change 2 settings of SteamTinkerLaunch for Neon Town");
        for part in ["Start it with GameMode (USEGAMEMODERUN)\n    now: 0\n    then: 1", "then: -novid -w 1280", "Neon Town doesn't start with"] {
            assert!(fix.note.contains(part), "{part}: {}", fix.note);
        }
        assert_eq!(run(&pc, &fix).0, ended::DONE.into());
        // in the order of its template
        assert_eq!(*asked.lock().unwrap(), ["set GAMEARGS 1091500 -novid -w 1280", "set USEGAMEMODERUN 1091500 1"]);
        assert_eq!((value(&desk, NEON, "GAMEARGS"), value(&desk, NEON, "USEGAMEMODERUN")), ("-novid -w 1280".into(), "1".into()));
        assert_eq!(value(&desk, Whose::Game(440), "USEGAMEMODERUN"), "0");
        let file = pc.read(format!("{FOLDER}/gamecfgs/id/1091500.conf")).unwrap();
        assert!(file.contains("## Enable GameMode for this game") && !file.contains(VERSION), "{file}");
        assert!(file.contains("STLDXVKCFG=\"STLCFGDIR/dxvk/1091500.conf\"\n"), "{file}");
        // an empty field means what it is without being told
        let fix = desk.save(NEON, &new(&[("GAMEARGS", ""), ("DELPFX", "1")]), false).unwrap();
        assert!(fix.note.contains("then: none") && fix.note.contains("Careful with DELPFX"), "{}", fix.note);
        assert_eq!(run(&pc, &fix).0, ended::DONE.into());
        assert_eq!(value(&desk, NEON, "GAMEARGS"), "none");
        assert!(desk.save(NEON, &new(&[("GAMEARGS", "none")]), false).unwrap_err().contains("Nothing is different"));
        let fix = desk.save(Whose::Program, &new(&[("USETRAYICON", "0")]), false).unwrap();
        assert_eq!(fix.title, "Change 1 setting of SteamTinkerLaunch");
        assert_eq!(run(&pc, &fix).0, ended::DONE.into());
        assert_eq!(asked.lock().unwrap().last().unwrap(), "set USETRAYICON global 0");
    }

    #[test]
    fn the_same_for_all_games_that_it_knows() {
        let (_folder, pc) = made();
        settled(&pc);
        pc.put(&format!("{FOLDER}/gamecfgs/id/440.conf"), TEMPLATE);
        let (pc, asked) = tinker(pc, "");
        let desk = look(&pc, None, None).unwrap();
        assert_eq!((desk.others(NEON), desk.others(Whose::Game(440))), (1, 0));
        let fix = desk.save(NEON, &new(&[("USEMANGOHUD", "1")]), true).unwrap();
        assert!(fix.note.contains("1 other game that SteamTinkerLaunch has settings for gets the same."), "{}", fix.note);
        assert_eq!(run(&pc, &fix).0, ended::DONE.into());
        assert_eq!(*asked.lock().unwrap(), ["set USEMANGOHUD all 1"]);
        assert_eq!([NEON, Whose::Game(440)].map(|whose| value(&desk, whose, "USEMANGOHUD")), ["1", "1"]);
    }

    #[test]
    fn it_says_that_all_is_well_but_changed_nothing() {
        let (_folder, pc) = made();
        settled(&pc);
        let (pc, _) = tinker(pc, "USEMANGOHUD");
        let desk = look(&pc, None, None).unwrap();
        let fix = desk.save(NEON, &new(&[("USEMANGOHUD", "1"), ("USEGAMEMODERUN", "1")]), false).unwrap();
        let ended = run(&pc, &fix).0;
        assert_eq!((ended.code, ended.words.as_deref()), (ended::PARTLY, Some("1 of 2 is changed. The output says why the rest isn't.")));
        let fix = desk.save(NEON, &new(&[("USEMANGOHUD", "1")]), false).unwrap();
        assert_eq!(run(&pc, &fix).0.code, ended::FAILED);
    }

    #[test]
    fn its_own_folder_in_a_value() {
        let (_folder, pc) = made();
        settled(&pc);
        let (pc, _) = tinker(pc, "");
        let desk = look(&pc, None, None).unwrap();
        // it writes a short word for that folder, and this one writes it out
        let logs = pc.path(format!("{FOLDER}/other")).to_string_lossy().into_owned();
        let fix = desk.save(NEON, &new(&[("DXVK_LOG_PATH", &logs)]), false).unwrap();
        assert_eq!(run(&pc, &fix).0, ended::DONE.into());
    }

    #[test]
    fn not_while_the_game_runs() {
        let (_folder, pc) = made();
        settled(&pc);
        process(&pc, 900, "reaper", &["/x/reaper", "SteamLaunch", "AppId=1091500", "--", "x"], "");
        let (pc, asked) = tinker(pc, "");
        let desk = look(&pc, None, None).unwrap();
        let change = new(&[("USEMANGOHUD", "1")]);
        for (whose, all) in [(NEON, false), (Whose::Game(440), true)] {
            let (ended, lines) = run(&pc, &desk.save(whose, &change, all).unwrap());
            assert_eq!(ended, ended::HELD.into());
            assert!(lines.concat().contains("Neon Town is running"), "{lines:?}");
        }
        assert!(asked.lock().unwrap().is_empty());
        assert_eq!(run(&pc, &desk.save(Whose::Game(440), &change, false).unwrap()).0, ended::DONE.into());
    }

    #[test]
    fn starting_games_with_it_and_without() {
        let (_folder, pc) = made();
        let (pc, asked) = tinker(pc, "");
        let desk = look(&pc, None, None).unwrap();
        let game = |desk: &Desk, name: &str| desk.shelf.games.iter().find(|game| game.name == name).unwrap().clone();
        assert!(desk.unknown() && !uses(&game(&desk, "Neon Town")));
        assert!(desk.plan(&game(&desk, "Neon Town"), true).unwrap_err().contains("doesn't know SteamTinkerLaunch"));
        assert_eq!(run(&pc, &desk.register()).0, ended::DONE.into());
        assert_eq!(*asked.lock().unwrap(), ["compat add"]);

        let desk = look(&pc, None, None).unwrap();
        assert!(!desk.unknown());
        let plan = desk.plan(&game(&desk, "Neon Town"), true).unwrap();
        assert_eq!((&plan.rows[0].old[..], &plan.rows[0].new[..]), ("GE-Proton9-20", TOOL));
        for part in ["From then on, the version of Proton", "Protontricks can't work with the game then.", "asks www.protondb.com and Steam's store"]
        {
            assert!(plan.question(&pc).contains(part), "{part}");
        }
        // Hats has a version for Linux
        let mut hats = game(&desk, "Hats");
        let plan = desk.plan(&hats, true).unwrap();
        assert_eq!((&plan.rows[0].old[..], &plan.rows[0].new[..]), ("-novid", "steamtinkerlaunch %command% -novid"));
        hats.options.clone_from(&plan.rows[0].new);
        assert!(uses(&hats));
        assert_eq!(desk.plan(&hats, false).unwrap().rows[0].new, "-novid");
        let neon = Title { tool: TOOL.into(), ..game(&desk, "Neon Town") };
        assert!(uses(&neon));
        assert_eq!(desk.plan(&neon, false).unwrap().rows[0].new, "");
        // one that isn't among the programs of the system, in a folder with a space
        let other = Desk { command: vec!["/mnt/big disk/x/steamtinkerlaunch".into()], ..desk };
        hats.options = "gamemoderun %command%".into();
        let plan = other.plan(&hats, true).unwrap();
        assert_eq!(plan.rows[0].new, "gamemoderun '/mnt/big disk/x/steamtinkerlaunch' %command%");
        hats.options.clone_from(&plan.rows[0].new);
        assert!(uses(&hats));
        assert_eq!(other.plan(&hats, false).unwrap().rows[0].new, "gamemoderun %command%");
    }

    #[test]
    fn what_loses_saved_games_has_a_warning() {
        let all = CHOICES.iter().flat_map(|(name, all)| all.iter().map(move |value| (*name, *value)));
        let careful: Vec<String> =
            all.filter(|(name, value)| warning(name, value).is_some()).map(|(name, value)| format!("{name}={value}")).collect();
        assert_eq!(
            careful,
            [
                "REDIRCOMPDATA=single-proton",
                "REDIRCOMPDATA=global-proton",
                "REDIRSTEAMUSER=symlink",
                "REDIRSTEAMUSER=restore-backup",
                "RESTORESTEAMUSER=restore-always",
                "RESTORESTEAMUSER=restore-if-backup-timestamp-is-newer",
                "RESTORESTEAMUSER=restore-if-dst-has-no-backup-timestamp",
            ]
        );
        for name in ["DELPFX", "USEWINE", "USESUSYM", "USEGLOBSUSYM", "BLOCKINTERNET"] {
            assert!(warning(name, "1").is_some() && warning(name, "0").is_none(), "{name}");
        }
    }

    #[test]
    fn a_yad_that_is_too_old_for_it() {
        let (_folder, pc) = made();
        settled(&pc);
        let (pc, _) = with_yad(pc, "", "0.40.0 (GTK+ 3.24.41)");
        let desk = look(&pc, None, None).unwrap();
        assert_eq!((desk.old_yad.as_deref(), desk.usable(), desk.protons.len()), (Some("0.40.0"), false, 0));
        let Some(fix) = desk.newer_yad() else { return assert_ne!(std::env::consts::ARCH, "x86_64") };
        assert_eq!(run(&pc, &fix).0, ended::DONE.into());
        let desk = look(&pc, None, None).unwrap();
        assert_eq!((desk.old_yad.as_deref(), desk.usable(), desk.protons.len()), (None, true, 2));
        // one that says nothing, such as without a display
        for (version, old) in [("", None), ("Gtk-WARNING **: cannot open display", None), ("7.2 (GTK+ 3)", None), ("7.1", Some("7.1"))] {
            let pc = pc.clone().programs(&[("yad", 0, version)]);
            assert_eq!(too_old(&pc, "yad").as_deref(), old, "{version}");
        }
    }

    #[test]
    fn what_it_says_beside_the_versions_of_proton() {
        let (_folder, pc) = made();
        settled(&pc);
        let said = "Wed Dec 30 06:00:00 UTC 2026 WARN - fillLogin - Could not find any logged in Steam users\nGE-Proton10-15\n";
        let pc = pc.answers(move |words| Some((0, if words.len() > 1 && words[1] == "listproton" { said.into() } else { String::new() })));
        assert_eq!(look(&pc, None, None).unwrap().protons, ["GE-Proton10-15"]);
    }

    #[test]
    fn two_of_steam() {
        let (_folder, pc) = made();
        settled(&pc);
        fs::create_dir_all(pc.path("/home/alex/.var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps")).unwrap();
        let (pc, _) = tinker(pc, "");
        let desk = look(&pc, Some(&pc.path(HOME)), None).unwrap();
        assert!(desk.save(NEON, &new(&[("USEMANGOHUD", "1")]), false).unwrap().note.starts_with("In Steam:\n"));
    }

    #[test]
    fn its_windows() {
        let (_folder, pc) = made();
        let (pc, asked) = tinker(pc, "");
        let desk = look(&pc, None, None).unwrap();
        let all = [Window::Menu(NEON), Window::Menu(Whose::Program), Window::Vortex, Window::Organizer];
        let fixes = all.map(|window| desk.open(window));
        assert_eq!(fixes.each_ref().map(|fix| fix.free), [true, true, false, false]);
        assert_eq!(fixes[0].title, "Menu of SteamTinkerLaunch for Neon Town");
        assert!(fixes[2].note.contains("downloads and installs it first"));
        for fix in &fixes {
            assert_eq!(run(&pc, fix).0, ended::DONE.into());
        }
        assert_eq!(*asked.lock().unwrap(), ["settings 1091500", "settings", "vortex start", "mo2 start"]);
    }
}
