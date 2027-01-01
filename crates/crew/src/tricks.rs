// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Winetricks and Protontricks: which components, fonts and settings of Windows there are, which ones a game or another Windows program has got, and
//! the commands that put them there. For games of Steam, Protontricks does that with their own version of Proton. For the rest, it is Winetricks, with
//! the version of Wine that the data belong to: that of the system, or the one that Lutris, Heroic or Bottles has for them.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::cleanup::shown;
use crate::files::real_path;
use crate::launchers::engine::{self, Engine, Owner};
use crate::pc::{Emit, Pc, Stopper, in_folder};
use crate::steam::{library, tinker};
use crate::step::{Ended, Fix, Job, ended};
use crate::text::printable;
use crate::{leftovers, odd, steam, tr, trn};

pub const WINETRICKS: &str = "winetricks";
pub const PROTONTRICKS: &str = "protontricks";
pub const WINE: &str = "wine";
/// It also starts programs for Windows with the data of a game.
const LAUNCHER: &str = "protontricks-launch";
/// Protontricks from Flathub. It has a Winetricks of its own with it.
pub const FLATPAK: &str = "com.github.Matoking.protontricks";
const PAGES: &[&str] = &["WINETRICKS"];
/// It reads all of its own text for that.
const LIMIT: f64 = 60.0;
/// The list of what somebody has installed is small.
const LARGEST: u64 = 1 << 20;
/// Letters of a title.
const LONG: usize = 200;
/// Without it, each start asks its website for a newer version first.
const QUIET: (&str, &str) = ("WINETRICKS_LATEST_VERSION_CHECK", "disabled");
/// What it says about a file that isn't the one that it knows. Without windows, it then goes on by itself.
const WRONG: &str = "SHA256 mismatch!";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Dll,
    Font,
    Setting,
    App,
    Benchmark,
}

impl Kind {
    pub const ALL: [Kind; 5] = [Kind::Dll, Kind::Font, Kind::Setting, Kind::App, Kind::Benchmark];

    pub fn word(self) -> String {
        match self {
            Kind::Dll => tr!("Components (DLLs)"),
            Kind::Font => tr!("Fonts"),
            Kind::Setting => tr!("Windows settings"),
            Kind::App => tr!("Programs"),
            Kind::Benchmark => tr!("Benchmarks"),
        }
    }

    fn of(section: &str) -> Option<Kind> {
        Some(match section {
            "dlls" => Kind::Dll,
            "fonts" => Kind::Font,
            "settings" => Kind::Setting,
            "apps" => Kind::App,
            "benchmarks" => Kind::Benchmark,
            _ => return None,
        })
    }
}

/// Something that Winetricks can install or set.
#[derive(Debug, Clone, PartialEq)]
pub struct Verb {
    /// Its name on the command line.
    pub key: String,
    pub about: String,
    pub kind: Kind,
    /// Winetricks can't download it, and only shows where it is.
    pub by_hand: bool,
}

/// What most advice for games is about, in this order.
const OFTEN: [&str; 24] = [
    "vcrun2022",
    "vcrun2013",
    "vcrun2012",
    "vcrun2010",
    "vcrun2008",
    "vcrun2005",
    "d3dcompiler_47",
    "d3dcompiler_43",
    "d3dx9",
    "d3dx10",
    "d3dx11_43",
    "xact",
    "xact_x64",
    "xinput",
    "dinput8",
    "dotnet48",
    "dotnet40",
    "dotnetdesktop8",
    "dotnetdesktop6",
    "physx",
    "quartz",
    "wmp11",
    "corefonts",
    "gdiplus",
];
/// For the tests of Winetricks itself.
const ITS_OWN: [&str; 2] = ["good", "bad"];

/// Those of `all` that games need most often.
pub fn often(all: &[Verb]) -> Vec<&Verb> {
    OFTEN.iter().filter_map(|key| all.iter().find(|verb| verb.key == *key)).collect()
}

/// It can stand on a command line as the name of something to install.
fn is_key(word: &str) -> bool {
    let fine = |b: u8| b.is_ascii_alphanumeric() || b"_.=+-".contains(&b);
    word.starts_with(|c: char| c.is_ascii_alphanumeric()) && word.len() <= 100 && word.bytes().all(fine)
}

/// The answer to "list-all".
fn read_list(text: &str) -> Vec<Verb> {
    let (mut kind, mut found, mut seen) = (None, vec![], BTreeSet::new());
    for line in text.lines() {
        if let Some(section) = line.strip_prefix("===== ").and_then(|rest| rest.strip_suffix(" =====")) {
            kind = Kind::of(section);
            continue;
        }
        let (Some(kind), Some((key, about))) = (kind, line.split_once(' ')) else { continue };
        if !is_key(key) || ITS_OWN.contains(&key) || !seen.insert(key.to_string()) {
            continue;
        }
        // whether it can be downloaded, and whether that was done already
        let about = about.trim();
        let flag = about.strip_suffix(']').and_then(|rest| rest.rsplit_once(" ["));
        let about = flag.map_or(about, |(before, _)| before.trim_end());
        // that is what it says where nobody knows the year
        let about = printable(&about.replace(", FIXME)", ")"), LONG);
        found.push(Verb { key: key.into(), about, kind, by_hand: flag.is_none() && kind != Kind::Setting });
    }
    if found.iter().all(|verb| verb.by_hand || verb.kind == Kind::Setting) {
        found.iter_mut().for_each(|verb| verb.by_hand = false); // it doesn't say so at all
    }
    found
}

/// How Protontricks is installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Program,
    Flatpak,
}

/// What of all this is on this PC.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Toolbox {
    pub winetricks: bool,
    pub wine: bool,
    pub protontricks: Option<Way>,
}

impl Toolbox {
    pub fn look(pc: &Pc) -> Toolbox {
        let boxed = || {
            let there = |folder: &Path| folder.join("app").join(FLATPAK).is_dir();
            pc.have("flatpak") && leftovers::installations(pc).is_ok_and(|all| all.iter().any(|(_, folder)| there(folder)))
        };
        let own = pc.have(PROTONTRICKS).then_some(Way::Program);
        Toolbox { winetricks: pc.have(WINETRICKS), wine: pc.have(WINE), protontricks: own.or_else(|| boxed().then_some(Way::Flatpak)) }
    }

    /// The packages that are missing for these data.
    pub fn missing(&self, target: &Target) -> Vec<&'static str> {
        let wanted = match (&target.game, self.protontricks) {
            (Some(_), Some(Way::Flatpak)) => vec![],
            (Some(_), way) => vec![(PROTONTRICKS, way.is_some()), (WINETRICKS, self.winetricks)],
            (None, _) => vec![(WINE, self.wine || target.wine.is_some()), (WINETRICKS, self.winetricks)],
        };
        wanted.into_iter().filter(|(_, there)| !there).map(|(name, _)| name).collect()
    }

    /// Everything that Winetricks knows. None: it isn't there, or its answer makes no sense.
    pub fn verbs(&self, pc: &Pc) -> Option<Vec<Verb>> {
        let inside = format!("--command={WINETRICKS}");
        let cmd = match () {
            () if self.winetricks => vec![WINETRICKS, "list-all"],
            () if self.protontricks == Some(Way::Flatpak) => vec!["flatpak", "run", &inside, FLATPAK, "list-all"],
            () => return None,
        };
        let quiet = [(QUIET.0, OsStr::new(QUIET.1))];
        let said = pc.ask(LIMIT, &quiet, &cmd);
        let found = read_list(&said.out);
        odd::note(pc, PAGES, &cmd, &said.out, !found.is_empty() || said.code != 0);
        (!found.is_empty()).then_some(found)
    }
}

/// Is there anything here that runs programs for Windows?
pub fn any(pc: &Pc) -> bool {
    library::any(pc) || pc.have(WINETRICKS) || pc.have(WINE) || usual(pc).is_dir()
}

// ---------- the data ----------

/// The game of Steam whose data these are.
#[derive(Debug, Clone, PartialEq)]
pub struct Game {
    pub number: u32,
    /// Steam's own folder.
    pub home: PathBuf,
    /// There is another Steam. Protontricks would ask in a window which one is meant.
    several: bool,
    /// The library with the data.
    library: PathBuf,
    /// What the game starts with, if that isn't a version of Proton: what Steam calls it, and its name.
    other: Option<(String, String)>,
}

/// The data of Windows programs: the folder with their drive C.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub name: String,
    pub folder: PathBuf,
    /// None: Wine works on them.
    pub game: Option<Game>,
    /// The program of another Wine than that of the system.
    pub wine: Option<PathBuf>,
}

/// Where Wine has its data if nobody says anything else.
fn usual(pc: &Pc) -> PathBuf {
    pc.home.join(".wine")
}

/// Where Winetricks puts data with a name of their own.
fn named(pc: &Pc) -> PathBuf {
    pc.data_home().join("wineprefixes")
}

fn is_data(folder: &Path) -> bool {
    folder.join("drive_c").is_dir()
}

/// Has a version of Proton made these data? Beside Steam, programs such as umu do that for games of other shops. Then "pfx" is a link in there that
/// leads back to the same folder.
fn of_proton(folder: &Path) -> bool {
    let real = real_path(folder);
    let its_own = ["pfx", "pfx.lock", "tracked_files", "config_info"];
    real.ends_with("pfx") || its_own.iter().any(|name| real.join(name).symlink_metadata().is_ok())
}

/// Steam's games that have started once, then what Wine and Winetricks know themselves.
pub fn targets(pc: &Pc) -> Vec<Target> {
    let places = library::places(pc);
    let names = library::names_of(pc, &places);
    let mut found = vec![];
    for (place, called) in places.iter().zip(&names) {
        let Some(shelf) = library::look(pc, Some(&place.home), None) else { continue };
        let libraries = steam::libraries(pc, &place.home);
        for game in shelf.games {
            let data = |library: &PathBuf| library.join(format!("steamapps/compatdata/{}/pfx", game.number));
            // a game that was moved can have left some behind. Protontricks also takes those of the last start
            let last = |library: &&PathBuf| {
                let lock = data(library).with_extension("lock").metadata();
                lock.map_or((0, 0), |about| (about.mtime(), about.mtime_nsec()))
            };
            let Some(library) = libraries.iter().filter(|library| is_data(&data(library))).max_by_key(last) else { continue };
            let tool = shelf.tools.iter().find(|tool| tool.id == game.tool);
            let other = tool.filter(|tool| tool.folder.as_ref().is_some_and(|folder| !folder.join("proton").is_file()));
            found.push(Target {
                name: if places.len() > 1 { format!("{} ({called})", game.name) } else { game.name.clone() },
                folder: data(library),
                game: Some(Game {
                    number: game.number,
                    home: place.home.clone(),
                    several: places.len() > 1,
                    library: library.clone(),
                    other: other.map(|tool| (tool.id.clone(), tool.name.clone())),
                }),
                wine: None,
            });
        }
    }
    let usual = usual(pc);
    if is_data(&usual) || pc.have(WINE) {
        found.extend(of_wine(pc, usual).ok());
    }
    found.extend(in_folder(&named(pc)).into_iter().filter(|folder| is_data(folder)).filter_map(|folder| of_wine(pc, folder).ok()));
    found
}

/// Data that aren't from Steam. Err: why nothing may work on them here.
fn of_wine(pc: &Pc, folder: PathBuf) -> Result<Target, String> {
    let owner = engine::owner(pc, &folder).map_err(|why| {
        tr!(
            "It isn't known whether another program has these data. The wrong version of Wine could damage them, so nothing is done there: {why}",
            why
        )
    })?;
    let owner = owner.map(|owner| {
        let engine = if of_proton(&folder) { Engine::Proton } else { owner.engine };
        Owner { engine, ..owner }
    });
    if let Some(why) = owner.as_ref().and_then(Owner::refusal) {
        return Err(why);
    }
    if of_proton(&folder) {
        return Err(tr!(
            "These data belong to Proton, and to none of the installed games of Steam. The Wine of the system could damage them, so nothing is done there."
        ));
    }
    let wine = owner.and_then(|owner| if let Engine::Wine(program) = owner.engine { Some(program) } else { None });
    Ok(Target { name: format!("Wine: {}", shown(pc, &folder)), folder, game: None, wine })
}

/// The data in a folder that somebody has chosen. all: what `targets` found.
pub fn chosen(pc: &Pc, folder: &Path, all: &[Target]) -> Result<Target, String> {
    // Proton has them one folder deeper, and drive C one higher
    let near = [Some(folder.to_path_buf()), Some(folder.join("pfx")), folder.parent().map(Path::to_path_buf)];
    let Some(folder) = near.into_iter().flatten().find(|one| is_data(one)) else {
        return Err(tr!("There are no data of Wine in {folder}. They are where a folder drive_c is.", folder = shown(pc, folder)));
    };
    let same = |one: &&Target| real_path(&one.folder) == real_path(&folder);
    if let Some(known) = all.iter().find(same) {
        return Ok(known.clone());
    }
    of_wine(pc, folder)
}

/// What a setting is about: a later one of the same kind takes its place, such as another version of Windows.
fn sets(key: &str) -> Option<&str> {
    let numbered = |start| key.strip_prefix(start).is_some_and(|rest: &str| rest.starts_with(|c: char| c.is_ascii_digit()));
    let version = numbered("win") || numbered("nt") || ["vista", "winme", "winxp", "winver="].contains(&key);
    if version { Some("version") } else { key.split_once('=').map(|(what, _)| what) }
}

/// What Winetricks has installed there, by its own list.
pub fn installed(target: &Target) -> BTreeSet<String> {
    let list = target.folder.join("winetricks.log");
    let fine = list.metadata().is_ok_and(|about| about.is_file() && about.len() <= LARGEST);
    let text = if fine { fs::read(&list).unwrap_or_default() } else { vec![] };
    let text = String::from_utf8_lossy(&text);
    let mut set = BTreeSet::new();
    let still = |key: &&str| sets(key).is_none_or(|what| set.insert(what.to_string()));
    text.split_whitespace().rev().filter(still).map(str::to_owned).collect()
}

// ---------- the steps ----------

/// Windows of Wine itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    Settings,
    Registry,
    Programs,
}

/// Which file a program takes for the parts of Windows in a DLL.
pub const OVERRIDES: [&str; 4] = ["native", "builtin", "default", "disabled"];

/// What a step does, apart from its command.
#[derive(Default)]
struct Aim {
    /// These should be there afterwards.
    wanted: Vec<String>,
    /// The user works with its windows, so they are in the language of the user.
    windows: bool,
    /// The user has chosen the program, and only the user can tell what it means by the number with which it ends.
    unknown: bool,
}

/// Passes the output on, and ends the command when a file isn't the one that Winetricks knows.
struct Ears<'a> {
    emit: &'a mut dyn Emit,
    stopper: &'a Stopper,
    /// The end of what was heard, for words that come in two parts.
    heard: String,
    wrong: bool,
}

impl Ears<'_> {
    fn hear(&mut self, text: &str) {
        self.heard += text;
        if !self.wrong && !self.stopper.stopped() && self.heard.contains(WRONG) {
            self.wrong = true;
            self.stopper.cut();
        }
        let from = self.heard.len().saturating_sub(WRONG.len());
        self.heard.drain(..self.heard.ceil_char_boundary(from));
    }
}

impl Emit for Ears<'_> {
    fn line(&mut self, text: &str) {
        self.emit.line(text);
        self.hear(text);
        self.hear("\n");
    }
    fn draws(&self) -> bool {
        self.emit.draws()
    }
    fn draw(&mut self, text: &str) {
        self.emit.draw(text);
        self.hear(text);
    }
    fn shown(&self) -> bool {
        self.emit.shown()
    }
}

/// What nobody can take back with a setting of the opposite kind.
fn lasting(key: &str) -> Option<String> {
    let links = || tr!("Your files stay where they are, but the programs in there don't find what they have saved in your own folders.");
    Some(match key {
        "alldlls=default" => tr!(
            "Careful with {name}: installed components stop working, and Winetricks still takes them for installed, so it doesn't put them back.",
            name = key
        ),
        "remove_mono" => tr!("Careful with {name}: programs that need .NET stop working, and Winetricks can't put Mono back.", name = key),
        "isolate_home" => {
            format!("{} {}", tr!("Careful with {name}: the links to Documents and other folders of yours become empty folders.", name = key), links())
        }
        "sandbox" => format!(
            "{} {}",
            tr!("Careful with {name}: the links to Documents and other folders of yours become empty folders, and drive Z: goes.", name = key),
            links()
        ),
        _ => return None,
    })
}

impl Target {
    /// Why the tools can't do anything for it, although it has data.
    pub fn unfit(&self) -> Option<String> {
        let (id, tool) = self.game.as_ref()?.other.as_ref()?;
        let words = tr!(
            "{name} starts with {tool}, and Protontricks can only work with a version of Proton. You can choose one for it on the page Games.",
            name = self.name,
            tool
        );
        Some(if id == tinker::TOOL { format!("{words} {}", tinker::own_tricks()) } else { words })
    }

    /// Winetricks with these words, or something else of the same tools.
    fn command<S: AsRef<OsStr>>(&self, tools: &Toolbox, start: Start, words: &[S]) -> Vec<OsString> {
        let with = |name: &str, value: &Path| {
            let mut all = OsString::from(name);
            all.push(value);
            all
        };
        let mut all: Vec<OsString> = vec![];
        let quiet = (start == Start::Tricks).then(|| format!("{}={}", QUIET.0, QUIET.1));
        let program = |program: Start| match program {
            Start::Tricks => PROTONTRICKS,
            Start::File(_) => LAUNCHER,
        };
        match &self.game {
            Some(game) if tools.protontricks == Some(Way::Flatpak) => {
                all.extend(["flatpak".into(), "run".into(), format!("--command={}", program(start)).into()]);
                all.extend(quiet.map(|quiet| format!("--env={quiet}").into()));
                all.extend(game.several.then(|| with("--env=STEAM_DIR=", &game.home)));
                // it only sees the usual folders of Steam by itself
                all.push(with("--filesystem=", &game.library));
                if let Start::File(file) = start {
                    all.extend(file.parent().map(|folder| with("--filesystem=", folder)));
                }
                all.push(FLATPAK.into());
            }
            Some(game) => {
                let env: Vec<OsString> = quiet.map(Into::into).into_iter().chain(game.several.then(|| with("STEAM_DIR=", &game.home))).collect();
                if !env.is_empty() {
                    all.push("env".into());
                    all.extend(env);
                }
                all.push(program(start).into());
            }
            None => {
                all.push("env".into());
                all.extend(quiet.map(Into::into));
                all.push(with("WINEPREFIX=", &self.folder));
                if let Some(wine) = &self.wine {
                    all.push(with("WINE=", wine));
                    // both have to be of the same version
                    let server = wine.with_file_name("wineserver");
                    all.extend(server.exists().then(|| with("WINESERVER=", &server)));
                }
                all.push(match &self.wine {
                    _ if start == Start::Tricks => WINETRICKS.into(),
                    Some(wine) => wine.clone().into(),
                    None => WINE.into(),
                });
            }
        }
        match (&self.game, start) {
            (Some(game), Start::Tricks) => all.push(game.number.to_string().into()),
            (Some(game), Start::File(file)) => all.extend(["--appid".into(), game.number.to_string().into(), file.into()]),
            (None, Start::Tricks) => {}
            (None, Start::File(file)) => all.extend(["start".into(), "/wait".into(), "/unix".into(), file.into()]),
        }
        all.extend(words.iter().map(|word| word.as_ref().to_owned()));
        all
    }

    /// Why nothing can be done there now.
    fn busy(&self, pc: &Pc) -> Option<String> {
        let Some(game) = &self.game else {
            // another version can have been chosen for them since the page was read
            return match of_wine(pc, self.folder.clone()) {
                Ok(now) if now.wine == self.wine => None,
                Ok(_) => Some(tr!("{name}: these data belong to another version of Wine now. Choose them again first.", name = self.name)),
                Err(why) => Some(why),
            };
        };
        let number = game.number;
        library::playing(pc).contains(&number).then(|| tr!("{name} is running. Close it first, then try again.", name = self.name))
    }

    /// Runs a command, and says what is there afterwards.
    fn job(&self, command: Vec<OsString>, aim: Aim, stopper: Stopper) -> Job {
        let target = self.clone();
        Arc::new(move |pc, emit| {
            if let Some(why) = target.busy(pc) {
                emit.line(&why);
                return ended::HELD.into();
            }
            let before = installed(&target);
            let own = aim.windows.then(|| pc.in_own_language());
            let mut ears = Ears { emit, stopper: &stopper, heard: String::new(), wrong: false };
            let code = own.as_ref().unwrap_or(pc).stream_with(&command, &mut ears, None, &stopper);
            if ears.wrong {
                return Ended::with(
                    ended::FAILED,
                    tr!("Stopped: a file isn't the one that Winetricks knows. The output names it. Its installer can have started already."),
                );
            }
            let now = installed(&target);
            let count = |there: &BTreeSet<String>| aim.wanted.iter().filter(|key| there.contains(*key)).count();
            let (had, has, all) = (count(&before), count(&now), aim.wanted.len());
            let some = || {
                let words = trn!(
                    "{n} of {all} is there now. The output says why the rest isn't.",
                    "{n} of {all} are there now. The output says why the rest isn't.",
                    has,
                    all
                );
                Ended::with(if has > had { ended::PARTLY } else { ended::FAILED }, words)
            };
            match () {
                () if code == 0 && has < all => some(),
                () if code == 0 && had > 0 => Ended::with(
                    ended::DONE,
                    trn!(
                        "Done. {n} of them was there already, and Winetricks leaves those alone.",
                        "Done. {n} of them were there already, and Winetricks leaves those alone.",
                        had
                    ),
                ),
                () if code == 0 && all == 0 && !aim.windows => Ended::with(ended::DONE, tr!("Winetricks says that this is done.")),
                () if code == 0 => ended::DONE.into(),
                () if stopper.stopped() => ended::STOPPED.into(),
                // with these two, it couldn't be started
                () if aim.unknown && code > 0 && ![126, 127].contains(&code) => {
                    Ended::with(ended::DONE, tr!("It has ended, with the number {code}. If nothing opened, the output says why.", code))
                }
                () if all > 0 && has == all => {
                    Ended::with(ended::PARTLY, tr!("All of them are there, but Winetricks ended with an error. The output says more."))
                }
                () if has > 0 => some(),
                () => ended::FAILED.into(),
            }
        })
    }

    fn step(&self, id: &str, title: String, note: String, command: Vec<OsString>, aim: Aim) -> Fix {
        let stopper = Stopper::default();
        let job = self.job(command, aim, stopper.clone());
        Fix { record: "tool".into(), group: String::new(), stop: Some(stopper), ..Fix::own(id, title, note, job) }
    }

    /// Installs or sets these. windows: the installers show their windows, and the user goes through them.
    pub fn install(&self, tools: &Toolbox, verbs: &[&Verb], windows: bool) -> Fix {
        let keys: Vec<String> = verbs.iter().map(|verb| verb.key.clone()).collect();
        let words: Vec<String> = (!windows).then(|| "-q".to_string()).into_iter().chain(keys.iter().cloned()).collect();
        let only_set = verbs.iter().all(|verb| verb.kind == Kind::Setting);
        let title = if only_set {
            trn!("Change {n} Windows setting for {name}", "Change {n} Windows settings for {name}", verbs.len(), name = self.name)
        } else {
            trn!("Install {n} Windows component for {name}", "Install {n} Windows components for {name}", verbs.len(), name = self.name)
        };
        let mut note: Vec<String> = verbs.iter().map(|verb| format!("    {}: {}", verb.key, verb.about)).collect();
        note.extend(keys.iter().filter_map(|key| lasting(key)));
        if !only_set {
            let (by_hand, loaded): (Vec<&Verb>, Vec<&Verb>) = verbs.iter().filter(|verb| verb.kind != Kind::Setting).partition(|verb| verb.by_hand);
            if !loaded.is_empty() {
                note.push(tr!(
                    "Winetricks downloads them from their makers or from archives. If a file isn't the one that it knows, the step is stopped, but its installer can have started by then. For some, Winetricks knows no checksum at all, and the output says so."
                ));
            }
            if !by_hand.is_empty() {
                let names = by_hand.iter().map(|verb| &verb.key[..]).collect::<Vec<_>>().join(", ");
                note.push(tr!(
                    "Winetricks can't download these: {names}. It opens a folder and a website, and ends with an error. Put the file from there into that folder, then install it again.",
                    names
                ));
            }
            note.push(if windows {
                tr!("The installers open their own windows. Go through them, and the step goes on after the last one.")
            } else {
                tr!("The installers ask nothing, so with “y” you accept the terms of their makers. Some take many minutes without a word.")
            });
            note.push(match &self.game {
                Some(_) => {
                    tr!("Winetricks can't take them out again. If you have no copy of the saved games, make one first on the page Game saves.")
                }
                None => tr!("Winetricks can't take them out again. If something in there matters to you, copy the folder first."),
            });
        }
        if self.game.is_none() {
            // it waits for them without an end
            note.push(tr!("Close the programs that use these data first."));
        }
        // the settings aren't on its list in every version
        let wanted = verbs.iter().filter(|verb| verb.kind != Kind::Setting).map(|verb| verb.key.clone()).collect();
        self.step("winetricks", title, note.join("\n"), self.command(tools, Start::Tricks, &words), Aim { wanted, windows, ..Aim::default() })
    }

    /// Says which file is taken for a DLL: that of a mod beside the game, or the one of Wine. all: what Winetricks knows.
    pub fn override_dll(&self, tools: &Toolbox, dll: &str, how: &str, all: &[Verb]) -> Result<Fix, String> {
        let dll = dll.trim().to_lowercase();
        let dll = dll.strip_suffix(".dll").unwrap_or(&dll);
        // with these names, it would be another setting
        let other = all.iter().any(|verb| verb.key.split_once('=').is_some_and(|(name, _)| name == dll)) || ["prefix", "arch"].contains(&dll);
        if !is_key(dll) || dll.contains('=') || other || !OVERRIDES.contains(&how) {
            return Err(tr!("Type the name of a DLL, such as dinput8 or winhttp."));
        }
        let note = match how {
            "native" => tr!(
                "The game loads the file {dll}.dll that is beside it, and Wine's own is left out. Mods need that. Without such a file, the game may not start.",
                dll
            ),
            "builtin" => tr!("The game gets Wine's own {dll}.dll, also when there is another one beside it.", dll),
            "disabled" => tr!("The game gets no {dll}.dll at all. Many games don't start like that.", dll),
            _ => tr!("Wine decides again which {dll}.dll it takes.", dll),
        };
        let title = tr!("Change which {dll}.dll {name} uses", dll, name = self.name);
        // without "-q", the registry editor asks in a window of its own
        Ok(self.step("winetricks-dll", title, note, self.command(tools, Start::Tricks, &["-q".to_string(), format!("{dll}={how}")]), Aim::default()))
    }

    /// Opens a window of Wine, and ends when it is closed.
    pub fn open(&self, tools: &Toolbox, window: Window) -> Fix {
        let (word, title) = match window {
            Window::Settings => ("winecfg", tr!("Wine's settings for {name}", name = self.name)),
            Window::Registry => ("regedit", tr!("Registry of {name}", name = self.name)),
            Window::Programs => ("uninstaller", tr!("Programs of {name}", name = self.name)),
        };
        let there = is_data(&self.folder);
        let note = if there { String::new() } else { tr!("There are no Windows data in there yet, so Wine makes them first.") };
        let aim = Aim { windows: true, ..Aim::default() };
        self.shown(self.step("winetricks-window", title, note, self.command(tools, Start::Tricks, &[word]), aim), there)
    }

    /// Starts a program for Windows with these data.
    pub fn start(&self, pc: &Pc, tools: &Toolbox, file: &Path) -> Fix {
        let note = tr!(
            "{file} runs with the data of {name}. A program for Windows can reach everything here that you can, also your own files. So only start what you trust.",
            file = shown(pc, file),
            name = self.name
        );
        let command = self.command::<&str>(tools, Start::File(file), &[]);
        let title = tr!("Run {file} for {name}", file = printable(&file.file_name().unwrap_or_default().to_string_lossy(), LONG), name = self.name);
        self.shown(self.step("winetricks-run", title, note, command, Aim { windows: true, unknown: true, ..Aim::default() }), false)
    }

    /// It takes as long as its window is open.
    fn shown(&self, fix: Fix, free: bool) -> Fix {
        let job = fix.job.clone().map(|job| -> Job {
            Arc::new(move |pc, emit| {
                emit.line(&tr!("This ends when you close its window."));
                job(pc, emit)
            })
        });
        Fix { job, free, looks: true, record: if free { String::new() } else { fix.record.clone() }, ..fix }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Start<'a> {
    Tricks,
    File(&'a Path),
}

/// Makes new data for the Wine of the system, beside those that Winetricks makes.
pub fn create(pc: &Pc, name: &str) -> Result<(Target, Fix), String> {
    let name = name.trim();
    let fine = |c: char| c.is_alphanumeric() || " _-.".contains(c);
    if !name.starts_with(char::is_alphanumeric) || name.chars().count() > 60 || !name.chars().all(fine) {
        return Err(tr!("Give it a name of letters and digits."));
    }
    let folder = named(pc).join(name);
    if folder.symlink_metadata().is_ok() {
        return Err(tr!("{folder} is there already.", folder = shown(pc, &folder)));
    }
    let target = Target { name: format!("Wine: {}", shown(pc, &folder)), folder: folder.clone(), game: None, wine: None };
    let mut prefix = OsString::from("WINEPREFIX=");
    prefix.push(&folder);
    let title = tr!("Make new Windows data called {name}", name);
    let note =
        tr!("The folder is {folder}. Programs in there know nothing of the others, so nothing can go wrong for those.", folder = shown(pc, &folder));
    let parent = named(pc);
    let fix =
        target.step("wine-new", title, note, vec!["env".into(), prefix, "wineboot".into(), "--init".into()], Aim { windows: true, ..Aim::default() });
    let work = fix.job.clone();
    let job: Job = Arc::new(move |pc, emit| {
        if let Err(error) = fs::create_dir_all(&parent) {
            return Ended::with(ended::FAILED, tr!("The folder can't be made: {error}", error));
        }
        work.as_ref().map_or(ended::FAILED.into(), |work| work(pc, emit))
    });
    Ok((target, Fix { job: Some(job), ..fix }))
}

#[cfg(any(test, feature = "testing"))]
pub mod samples {
    use super::*;

    /// How the real one answers, with a few of each kind.
    pub const LIST: &str = "===== apps =====
7zip                     7-Zip 24.09 (Igor Pavlov, 2024) [downloadable]
===== benchmarks =====
stalker_pripyat_bench    S.T.A.L.K.E.R.: Call of Pripyat benchmark (GSC Game World, 2009) 
===== dlls =====
d3dcompiler_47           MS d3dcompiler_47.dll (Microsoft, FIXME) [downloadable]
vcrun2008                MS Visual C++ 2008 SP1 libraries (mfc90,msvcp90) (Microsoft, 2011) [downloadable,cached]
vcrun2022                Visual C++ 2015-2022 libraries (concrt140.dll,mfc140.dll) (Microsoft, 2022) [downloadable]
===== fonts =====
corefonts                MS Arial, Courier, Times fonts (Microsoft, 2008) [downloadable]
===== prefix =====
default
===== settings =====
bad                      Fake verb that always returns false 
good                     Fake verb that always returns true 
vd=off                   Disable virtual desktop 
win10                    Set windows version to Windows 10 
";

    /// Data that a game of Steam has after its first start.
    pub fn started(pc: &Pc, library: &str, number: u32) {
        fs::create_dir_all(pc.path(format!("{library}/steamapps/compatdata/{number}/pfx/drive_c"))).unwrap();
    }

    /// Programs that do what Winetricks does, and write down what they were asked for. fails: this one has another checksum. With "-q", the real one
    /// then says so and goes on. With "-" before it, its installer fails, and that is the end.
    pub fn tricks(pc: Pc, there: &'static [&'static str], fails: &'static str) -> (Pc, Arc<std::sync::Mutex<Vec<String>>>) {
        let asked = Arc::new(std::sync::Mutex::new(vec![]));
        let (heard, root) = (asked.clone(), pc.clone());
        let pc = pc.answers(move |words| {
            let program = words.iter().find(|word| !["env", "flatpak", "run"].contains(word) && !word.contains("=")).copied().unwrap_or("");
            let known = there.contains(&words[0]) || words[0] == "env" && there.contains(&program);
            if !known || words.len() == 1 {
                return known.then(Default::default); // is it there?
            }
            match words.last() {
                Some(&"list-all") => return Some((0, LIST.into())),
                Some(&"--version") => return Some((0, "20260125 - sha256sum: 00".into())),
                _ => {}
            }
            let quiet = format!("{}={}", QUIET.0, QUIET.1);
            heard.lock().unwrap().push(words.iter().filter(|word| **word != quiet).copied().collect::<Vec<_>>().join(" "));
            let folder = match words.iter().find_map(|word| word.strip_prefix("WINEPREFIX=")) {
                Some(folder) => PathBuf::from(folder),
                None => {
                    let number: Vec<&&str> = words.iter().filter(|word| word.bytes().all(|b| b.is_ascii_digit())).collect();
                    targets(&root)
                        .into_iter()
                        .find(|one| one.game.as_ref().is_some_and(|game| game.number.to_string() == **number[0]))
                        .unwrap()
                        .folder
                }
            };
            let mut log = fs::read_to_string(folder.join("winetricks.log")).unwrap_or_default();
            let mut out = String::new();
            let begin = words.iter().rposition(|word| *word == "-q" || *word == WINETRICKS || word.bytes().all(|b| b.is_ascii_digit()));
            let window = ["winecfg", "regedit", "uninstaller", "--init"];
            for key in words.iter().skip(begin.map_or(words.len(), |at| at + 1)).filter(|word| !window.contains(word)) {
                if log.lines().any(|line| line == *key) {
                    out += &format!("{key} already installed, skipping\n");
                    continue;
                }
                if fails.strip_prefix('-') == Some(*key) {
                    return Some((1, format!("{out}{key}: the installer returned status 1. Aborting.\n")));
                }
                if *key == fails {
                    out += &format!("SHA256 mismatch!\nURL: https://example.org/{key}\nUnattended mode, not prompting for confirmation\n");
                }
                log += &format!("{key}\n");
                out += &format!("Executing load_{key}\n");
                fs::create_dir_all(folder.join("drive_c")).unwrap();
                fs::write(folder.join("winetricks.log"), &log).unwrap();
            }
            Some((0, out))
        });
        (pc, asked)
    }
}

#[cfg(test)]
mod tests {
    use super::samples::{LIST, started, tricks};
    use super::*;
    use crate::steam::samples::{HOME, furnish, process, starts_with, unpacked};

    fn made() -> (tempfile::TempDir, Pc) {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        furnish(&pc);
        started(&pc, "/mnt/big disk", 1_091_500);
        (folder, pc)
    }

    const BOTH: &[&str] = &["winetricks", "protontricks", "protontricks-launch", "wine"];

    fn run(pc: &Pc, fix: &Fix) -> (Ended, Vec<String>) {
        let mut lines = vec![];
        let ended = fix.job.as_ref().unwrap()(pc, &mut lines);
        (ended, lines)
    }

    fn pick<'a>(all: &'a [Verb], keys: &[&str]) -> Vec<&'a Verb> {
        keys.iter().map(|key| all.iter().find(|verb| verb.key == *key).unwrap()).collect()
    }

    #[test]
    fn what_winetricks_offers() {
        let all = read_list(LIST);
        let words: Vec<(&str, &str, Kind)> = all.iter().map(|verb| (&verb.key[..], &verb.about[..], verb.kind)).collect();
        assert_eq!(
            words,
            [
                ("7zip", "7-Zip 24.09 (Igor Pavlov, 2024)", Kind::App),
                ("stalker_pripyat_bench", "S.T.A.L.K.E.R.: Call of Pripyat benchmark (GSC Game World, 2009)", Kind::Benchmark),
                ("d3dcompiler_47", "MS d3dcompiler_47.dll (Microsoft)", Kind::Dll),
                ("vcrun2008", "MS Visual C++ 2008 SP1 libraries (mfc90,msvcp90) (Microsoft, 2011)", Kind::Dll),
                ("vcrun2022", "Visual C++ 2015-2022 libraries (concrt140.dll,mfc140.dll) (Microsoft, 2022)", Kind::Dll),
                ("corefonts", "MS Arial, Courier, Times fonts (Microsoft, 2008)", Kind::Font),
                ("vd=off", "Disable virtual desktop", Kind::Setting),
                ("win10", "Set windows version to Windows 10", Kind::Setting),
            ]
        );
        assert_eq!(often(&all).iter().map(|verb| &verb.key[..]).collect::<Vec<_>>(), ["vcrun2022", "vcrun2008", "d3dcompiler_47", "corefonts"]);
        // nothing that would be an option or a file
        assert!(read_list("===== dlls =====\n-f  x\n--force x\n/tmp/x.verb x\n\nword\na;b x\n").is_empty());
        assert!(read_list("vcrun2022 before any heading").is_empty());
    }

    #[test]
    fn the_games_that_have_started_and_what_wine_has() {
        let (_folder, pc) = made();
        let names = |pc: &Pc| targets(pc).into_iter().map(|one| one.name).collect::<Vec<_>>();
        assert_eq!(names(&pc), ["Neon Town"]); // Hats runs with its version for Linux
        started(&pc, HOME, 3_000_000_001);
        fs::create_dir_all(pc.path("/home/alex/.local/share/wineprefixes/office/drive_c")).unwrap();
        fs::create_dir_all(pc.path("/home/alex/.local/share/wineprefixes/empty")).unwrap();
        assert_eq!(names(&pc), ["My Emulator", "Neon Town", "Wine: ~/.local/share/wineprefixes/office"]);
        fs::create_dir_all(pc.path("/home/alex/.wine/drive_c")).unwrap();
        assert_eq!(names(&pc)[2], "Wine: ~/.wine");
        // two of Steam: which one it is has to be said
        fs::create_dir_all(pc.path("/home/alex/.var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps")).unwrap();
        assert!(names(&pc).contains(&"Neon Town (Steam)".to_string()), "{:?}", names(&pc));
    }

    #[test]
    fn the_folder_that_somebody_chose() {
        let (_folder, pc) = made();
        let all = targets(&pc);
        let game = pc.path("/mnt/big disk/steamapps/compatdata/1091500");
        for folder in [game.clone(), game.join("pfx"), game.join("pfx/drive_c")] {
            assert_eq!(chosen(&pc, &folder, &all).unwrap(), all[0]);
        }
        let other = pc.path("/home/alex/Games/x");
        fs::create_dir_all(other.join("drive_c")).unwrap();
        assert_eq!(chosen(&pc, &other, &all).unwrap(), Target { name: "Wine: ~/Games/x".into(), folder: other.clone(), game: None, wine: None });
        assert!(chosen(&pc, &pc.home, &all).unwrap_err().starts_with("There are no data of Wine in "));
        started(&pc, HOME, 77);
        let gone = pc.path(format!("{HOME}/steamapps/compatdata/77"));
        let refused = |folder: &Path| chosen(&pc, folder, &all).unwrap_err().contains("belong to Proton");
        assert!(refused(&gone));
        // the same by another name
        let link = pc.path("/home/alex/data");
        std::os::unix::fs::symlink(gone.join("pfx"), &link).unwrap();
        assert!(refused(&link));
        // as umu has it, for games in Lutris and Heroic
        std::os::unix::fs::symlink(&other, other.join("pfx")).unwrap();
        assert!(refused(&other) && refused(&other.join("drive_c")));
        fs::remove_file(other.join("pfx")).unwrap();
        pc.put("/home/alex/Games/x/tracked_files", "");
        assert!(refused(&other));
        // and where Winetricks has its own
        pc.put("/home/alex/.local/share/wineprefixes/y/tracked_files", "");
        fs::create_dir_all(pc.path("/home/alex/.local/share/wineprefixes/y/drive_c")).unwrap();
        assert_eq!(targets(&pc).len(), 1);
    }

    /// Bottles leaves none of the marks that Proton itself leaves, and another version of Wine could damage them.
    #[test]
    fn data_of_the_other_launchers() {
        let (_folder, pc) = made();
        crate::launchers::samples::bottles(&pc);
        let bottle = format!("/home/alex/{}/bottles/Games", crate::launchers::samples::BOTTLES);
        fs::create_dir_all(pc.path(format!("{bottle}/drive_c"))).unwrap();
        let folder = pc.path(&bottle);
        let target = chosen(&pc, &folder, &[]).unwrap();
        let wine = pc.path(format!("/home/alex/{}/runners/soda-9.0-1/bin/wine", crate::launchers::samples::BOTTLES));
        assert_eq!(target.wine, Some(wine.clone()));
        let tools = Toolbox { winetricks: true, ..Toolbox::default() };
        assert!(tools.missing(&target).is_empty(), "that of the system isn't needed");
        let words = |start| target.command::<&str>(&tools, start, &[]).iter().map(|word| word.to_string_lossy().into_owned()).collect::<Vec<_>>();
        let tricks = words(Start::Tricks);
        assert_eq!(&tricks[2..], [format!("WINEPREFIX={}", folder.display()), format!("WINE={}", wine.display()), "winetricks".into()]);
        fs::write(wine.with_file_name("wineserver"), "x").unwrap();
        assert!(words(Start::Tricks).contains(&format!("WINESERVER={}/wineserver", wine.parent().unwrap().display())));
        assert_eq!(words(Start::File(Path::new("/x.exe")))[4..], [&wine.to_string_lossy(), "start", "/wait", "/unix", "/x.exe"]);
        assert_eq!(target.busy(&pc), None);
        let other = pc.read(format!("{bottle}/bottle.yml")).unwrap();
        pc.put(&format!("/home/alex/{}/runners/soda-9.0-2/bin/wine", crate::launchers::samples::BOTTLES), "x");
        pc.put(&format!("{bottle}/bottle.yml"), other.replace("soda-9.0-1", "soda-9.0-2"));
        assert!(target.busy(&pc).unwrap().contains("these data belong to another version of Wine now"));
        // the same bottle with Proton
        let text = other.replace("soda-9.0-1", "GE-Proton10-4");
        pc.put(&format!("{bottle}/bottle.yml"), text);
        assert!(target.busy(&pc).unwrap().starts_with("Bottles runs this with a version of Proton."));
        assert!(chosen(&pc, &folder, &[]).unwrap_err().starts_with("Bottles runs this with a version of Proton."));
        // marks of Proton count, whatever is chosen now
        let text = pc.read(format!("{bottle}/bottle.yml")).unwrap().replace("GE-Proton10-4", "soda-9.0-1");
        pc.put(&format!("{bottle}/bottle.yml"), text);
        pc.put(&format!("{bottle}/tracked_files"), "");
        assert!(chosen(&pc, &folder, &[]).unwrap_err().starts_with("Bottles runs this with a version of Proton."));
    }

    #[test]
    fn data_in_two_libraries() {
        let (_folder, pc) = made();
        started(&pc, HOME, 1_091_500);
        let lock = |library: &str, when: u64| {
            let file = pc.put(&format!("{library}/steamapps/compatdata/1091500/pfx.lock"), "");
            let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(when);
            fs::File::options().write(true).open(file).unwrap().set_modified(time).unwrap();
        };
        lock(HOME, 2000);
        lock("/mnt/big disk", 1000);
        assert!(targets(&pc)[0].folder.starts_with(pc.path(HOME)));
        lock("/mnt/big disk", 3000);
        assert!(targets(&pc)[0].folder.starts_with(pc.path("/mnt/big disk")));
    }

    #[test]
    fn what_is_missing() {
        let (_folder, pc) = made();
        let game = targets(&pc).remove(0);
        let wine = Target { name: "Wine".into(), folder: pc.path("/home/alex/.wine"), game: None, wine: None };
        let none = Toolbox::look(&pc);
        assert_eq!(none, Toolbox::default());
        assert_eq!((none.missing(&game), none.missing(&wine)), (vec!["protontricks", "winetricks"], vec!["wine", "winetricks"]));
        assert_eq!(none.verbs(&pc), None);
        let boxed = Toolbox { protontricks: Some(Way::Flatpak), ..none };
        assert_eq!((boxed.missing(&game), boxed.missing(&wine)), (vec![], vec!["wine", "winetricks"]));
        let (pc, _) = tricks(pc, BOTH, "");
        let all = Toolbox::look(&pc);
        assert_eq!(all, Toolbox { winetricks: true, wine: true, protontricks: Some(Way::Program) });
        assert!(all.missing(&game).is_empty() && all.missing(&wine).is_empty());
        assert_eq!(all.verbs(&pc).unwrap().len(), 8);
        assert!(odd::all(&pc).is_empty());
    }

    #[test]
    fn protontricks_from_flathub() {
        let (_folder, pc) = made();
        let pc = pc.programs(&[("flatpak", 0, LIST)]);
        assert_eq!(Toolbox::look(&pc).protontricks, None);
        fs::create_dir_all(pc.path(format!("/var/lib/flatpak/app/{FLATPAK}"))).unwrap();
        assert_eq!(Toolbox::look(&pc).protontricks, Some(Way::Flatpak));
        assert_eq!(Toolbox::look(&pc).verbs(&pc).unwrap().len(), 8);
    }

    #[test]
    fn an_answer_that_nobody_understands() {
        let (_folder, pc) = made();
        let pc = pc.programs(&[("winetricks", 0, "a new kind of list")]);
        assert_eq!(Toolbox::look(&pc).verbs(&pc), None);
        assert_eq!(odd::all(&pc).len(), 1);
    }

    #[test]
    fn the_commands() {
        let (_folder, pc) = made();
        let words = |all: Vec<OsString>| all.iter().map(|word| word.to_string_lossy().into_owned()).collect::<Vec<_>>().join("|");
        let root = pc.root.to_string_lossy().trim_end_matches('/').to_string();
        let game = targets(&pc).remove(0);
        let wine = Target { name: "Wine".into(), folder: "/home/alex/my wine".into(), game: None, wine: None };
        let own = Toolbox { winetricks: true, wine: true, protontricks: Some(Way::Program) };
        let boxed = Toolbox { protontricks: Some(Way::Flatpak), ..own.clone() };
        let file = Start::File(Path::new("/home/alex/Down loads/setup.exe"));
        assert_eq!(
            words(game.command(&own, Start::Tricks, &["-q", "vcrun2022"])),
            "env|WINETRICKS_LATEST_VERSION_CHECK=disabled|protontricks|1091500|-q|vcrun2022"
        );
        assert_eq!(words(game.command::<&str>(&own, file, &[])), "protontricks-launch|--appid|1091500|/home/alex/Down loads/setup.exe");
        let library = format!("--filesystem={root}/mnt/big disk");
        assert_eq!(
            words(game.command(&boxed, Start::Tricks, &["winecfg"])),
            format!(
                "flatpak|run|--command=protontricks|--env=WINETRICKS_LATEST_VERSION_CHECK=disabled|{library}|com.github.Matoking.protontricks|1091500|winecfg"
            )
        );
        assert_eq!(
            words(game.command::<&str>(&boxed, file, &[])),
            format!(
                "flatpak|run|--command=protontricks-launch|{library}|--filesystem=/home/alex/Down loads|com.github.Matoking.protontricks|--appid|1091500|/home/alex/Down loads/setup.exe"
            )
        );
        assert_eq!(
            words(wine.command(&own, Start::Tricks, &["-q", "corefonts"])),
            "env|WINETRICKS_LATEST_VERSION_CHECK=disabled|WINEPREFIX=/home/alex/my wine|winetricks|-q|corefonts"
        );
        assert_eq!(
            words(wine.command::<&str>(&own, file, &[])),
            "env|WINEPREFIX=/home/alex/my wine|wine|start|/wait|/unix|/home/alex/Down loads/setup.exe"
        );
        // with two of Steam, Protontricks would ask in a window which one is meant
        fs::create_dir_all(pc.path("/home/alex/.var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps")).unwrap();
        let game = targets(&pc).remove(0);
        assert_eq!(
            words(game.command(&own, Start::Tricks, &["winecfg"])),
            format!("env|WINETRICKS_LATEST_VERSION_CHECK=disabled|STEAM_DIR={root}{HOME}|protontricks|1091500|winecfg")
        );
        assert!(words(game.command(&boxed, Start::Tricks, &["winecfg"])).contains(&format!("|--env=STEAM_DIR={root}{HOME}|")));
    }

    /// Its list only grows, also when another version of Windows takes the place of the one before.
    #[test]
    fn the_last_setting_counts() {
        let (_folder, pc) = made();
        let game = targets(&pc).remove(0);
        fs::write(game.folder.join("winetricks.log"), "win10\ncorefonts\nfontsmooth=rgb\nwin7\nwinhttp\nfontsmooth=gray\nmwo=force\n").unwrap();
        assert_eq!(installed(&game), ["corefonts", "fontsmooth=gray", "mwo=force", "win7", "winhttp"].map(String::from).into());
    }

    #[test]
    fn installing() {
        let (_folder, pc) = made();
        let (pc, asked) = tricks(pc, BOTH, "-vcrun2008");
        let (tools, game) = (Toolbox::look(&pc), targets(&pc).remove(0));
        let all = tools.verbs(&pc).unwrap();
        let fix = game.install(&tools, &pick(&all, &["vcrun2022", "corefonts"]), false);
        assert_eq!(fix.title, "Install 2 Windows components for Neon Town");
        assert!(fix.note.contains("    vcrun2022: Visual C++ 2015-2022 libraries") && fix.note.contains("you accept the terms of their makers"));
        assert!(fix.note.contains("can't take them out again") && !fix.root && fix.stop.is_some() && fix.record == "tool");
        let (ended, lines) = run(&pc, &fix);
        assert_eq!((ended.code, &lines[0][..]), (ended::DONE, "Executing load_vcrun2022"));
        assert_eq!(asked.lock().unwrap().as_slice(), ["env protontricks 1091500 -q vcrun2022 corefonts"]);
        assert_eq!(installed(&game), BTreeSet::from(["corefonts".to_string(), "vcrun2022".into()]));
        // the second one fails, so the third one is never tried
        let (ended, lines) = run(&pc, &game.install(&tools, &pick(&all, &["d3dcompiler_47", "vcrun2008", "7zip"]), false));
        assert_eq!((ended.code, ended.words.as_deref()), (ended::PARTLY, Some("1 of 3 is there now. The output says why the rest isn't.")));
        assert_eq!(lines.last().unwrap(), "vcrun2008: the installer returned status 1. Aborting.");
        let (ended, _) = run(&pc, &game.install(&tools, &pick(&all, &["vcrun2008"]), false));
        assert_eq!(ended.code, ended::FAILED);
        // with the windows of the installers
        let fix = game.install(&tools, &pick(&all, &["vcrun2022"]), true);
        assert!(fix.note.contains("open their own windows"));
        run(&pc, &fix);
        assert_eq!(asked.lock().unwrap().last().unwrap(), "env protontricks 1091500 vcrun2022");
        // most settings can be changed back, so there is no warning
        let fix = game.install(&tools, &pick(&all, &["win10"]), false);
        assert_eq!((&fix.title[..], &fix.note[..]), ("Change 1 Windows setting for Neon Town", "    win10: Set windows version to Windows 10."));
    }

    #[test]
    fn a_file_that_winetricks_doesnt_know() {
        let (_folder, pc) = made();
        let (pc, asked) = tricks(pc, BOTH, "vcrun2008");
        let (tools, game) = (Toolbox::look(&pc), targets(&pc).remove(0));
        let all = tools.verbs(&pc).unwrap();
        let fix = game.install(&tools, &pick(&all, &["vcrun2008"]), false);
        assert!(fix.note.contains("its installer can have started by then") && fix.note.contains("no checksum at all"), "{}", fix.note);
        let (ended, lines) = run(&pc, &fix);
        assert_eq!(ended.code, ended::FAILED, "it goes on by itself, and says that all is well");
        assert!(ended.words.unwrap().starts_with("Stopped: a file isn't the one that Winetricks knows."));
        assert!(lines.contains(&"SHA256 mismatch!".to_string()));
        // that wasn't the user, so the step can run again
        assert!(!fix.stop.as_ref().unwrap().stopped());
        assert_eq!(run(&pc, &game.install(&tools, &pick(&all, &["corefonts"]), false)).0.code, ended::DONE);
        assert_eq!(asked.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_program_that_draws_is_heard_too() {
        let (stopper, mut lines) = (Stopper::default(), Vec::<String>::new());
        let mut ears = Ears { emit: &mut lines, stopper: &stopper, heard: String::new(), wrong: false };
        for part in ["50% ü ▏ SHA256 mis", "match", " (not yet)\r\nSHA256 ", "mismatch"] {
            ears.draw(part);
        }
        assert!(!ears.wrong && !stopper.stopped());
        ears.draw("!\r\n");
        assert!(ears.wrong && !stopper.stopped()); // that wasn't the user
    }

    #[test]
    fn what_was_there_before() {
        let (_folder, pc) = made();
        let (pc, _) = tricks(pc, BOTH, "-vcrun2008");
        let (tools, game) = (Toolbox::look(&pc), targets(&pc).remove(0));
        let all = tools.verbs(&pc).unwrap();
        fs::write(game.folder.join("winetricks.log"), "corefonts\n").unwrap();
        let ended = |keys: &[&str]| run(&pc, &game.install(&tools, &pick(&all, keys), false)).0;
        assert_eq!(ended(&["corefonts"]), Ended::with(ended::DONE, "Done. 1 of them was there already, and Winetricks leaves those alone."));
        assert_eq!(ended(&["corefonts", "vcrun2008"]).words.unwrap(), "1 of 2 is there now. The output says why the rest isn't.");
        // it says that all is well, but its list doesn't
        let deaf = pc.programs(&[("env", 0, "")]);
        let fix = game.install(&tools, &pick(&all, &["vcrun2022"]), false);
        assert_eq!(run(&deaf, &fix).0, Ended::with(ended::FAILED, "0 of 1 are there now. The output says why the rest isn't."));
    }

    #[test]
    fn what_has_to_be_downloaded_by_hand() {
        let (_folder, pc) = made();
        let (tools, game) = (Toolbox { protontricks: Some(Way::Program), ..Toolbox::default() }, targets(&pc).remove(0));
        let all = read_list(LIST);
        assert_eq!(all.iter().filter(|verb| verb.by_hand).map(|verb| &verb.key[..]).collect::<Vec<_>>(), ["stalker_pripyat_bench"]);
        let note = |keys: &[&str]| game.install(&tools, &pick(&all, keys), false).note;
        let (one, both) = (note(&["stalker_pripyat_bench"]), note(&["stalker_pripyat_bench", "corefonts"]));
        assert!(one.contains("Winetricks can't download these: stalker_pripyat_bench.") && !one.contains("Winetricks downloads them"), "{one}");
        assert!(both.contains("Winetricks can't download these: stalker_pripyat_bench.") && both.contains("Winetricks downloads them"), "{both}");
        assert!(!note(&["corefonts"]).contains("can't download"));
        // one that never says what it can download
        assert!(read_list("===== dlls =====\nxact  MS XACT (Microsoft, 2010)\n").iter().all(|verb| !verb.by_hand));
    }

    #[test]
    fn settings_that_stay() {
        let (_folder, pc) = made();
        let (tools, game) = (Toolbox::default(), targets(&pc).remove(0));
        for key in ["alldlls=default", "remove_mono", "isolate_home", "sandbox"] {
            let verb = Verb { key: key.into(), about: "x".into(), kind: Kind::Setting, by_hand: false };
            assert!(game.install(&tools, &[&verb], false).note.contains(&format!("Careful with {key}: ")), "{key}");
        }
    }

    #[test]
    fn a_game_that_starts_with_something_else() {
        let (_folder, pc) = made();
        unpacked(&pc, HOME, tinker::TOOL);
        let with = |tool: &str| {
            starts_with(&pc, tool);
            targets(&pc).remove(0).unfit()
        };
        assert_eq!(with("GE-Proton10-15"), None);
        let why = with(tinker::TOOL).unwrap();
        assert!(why.starts_with("Neon Town starts with ") && why.contains("WINETRICKSPAKS"), "{why}");
    }

    #[test]
    fn not_while_the_game_runs() {
        let (_folder, pc) = made();
        let (pc, asked) = tricks(pc, BOTH, "");
        let (tools, game) = (Toolbox::look(&pc), targets(&pc).remove(0));
        let all = tools.verbs(&pc).unwrap();
        process(&pc, 70, "reaper", &["/x/reaper", "SteamLaunch", "AppId=1091500", "--", "x"], "");
        let (ended, lines) = run(&pc, &game.install(&tools, &pick(&all, &["vcrun2022"]), false));
        assert_eq!((ended.code, &lines[0][..]), (ended::HELD, "Neon Town is running. Close it first, then try again."));
        assert!(asked.lock().unwrap().is_empty());
    }

    #[test]
    fn which_dll_a_game_uses() {
        let (_folder, pc) = made();
        let (pc, asked) = tricks(pc, BOTH, "");
        let (tools, game) = (Toolbox::look(&pc), targets(&pc).remove(0));
        let all = tools.verbs(&pc).unwrap();
        let fix = game.override_dll(&tools, " WinHTTP.dll ", "native", &all).unwrap();
        assert_eq!(fix.title, "Change which winhttp.dll Neon Town uses");
        assert_eq!(run(&pc, &fix).0.code, ended::DONE);
        assert_eq!(asked.lock().unwrap().as_slice(), ["env protontricks 1091500 -q winhttp=native"]);
        for (dll, how) in
            [("", "native"), ("-f", "native"), ("a b", "native"), ("vd", "disabled"), ("a=b", "native"), ("prefix", "native"), ("x", "gone")]
        {
            assert!(game.override_dll(&tools, dll, how, &all).is_err(), "{dll}={how}");
        }
    }

    #[test]
    fn windows_and_programs() {
        let (_folder, pc) = made();
        let (pc, asked) = tricks(pc, BOTH, "");
        let (tools, game) = (Toolbox::look(&pc), targets(&pc).remove(0));
        let fix = game.open(&tools, Window::Settings);
        assert!(fix.free && fix.looks && fix.record.is_empty() && fix.stop.is_some());
        assert_eq!(run(&pc, &fix).1[0], "This ends when you close its window.");
        let wine = Target { name: "Wine".into(), folder: pc.path("/home/alex/.wine"), game: None, wine: None };
        let new = wine.open(&tools, Window::Settings);
        assert!(!new.free && new.note.contains("Wine makes them first"));
        let fix = game.start(&pc, &tools, Path::new("/tmp/setup.exe"));
        assert_eq!(fix.title, "Run setup.exe for Neon Town");
        // installers end with all kinds of numbers
        let ends = |code: i32| run(&pc.clone().programs(&[("protontricks-launch", code, "")]), &fix).0;
        assert_eq!(ends(194), Ended::with(ended::DONE, "It has ended, with the number 194. If nothing opened, the output says why."));
        assert_eq!((ends(0), ends(127).code), (ended::DONE.into(), ended::FAILED));
        assert!(!fix.free && fix.looks && fix.note.contains("only start what you trust"));
        run(&pc, &fix);
        assert_eq!(asked.lock().unwrap().as_slice(), ["env protontricks 1091500 winecfg", "protontricks-launch --appid 1091500 /tmp/setup.exe"]);
    }

    #[test]
    fn data_of_their_own() {
        let (_folder, pc) = made();
        for name in ["", " ", "../x", "a/b", ".x", "-x", "a\nb"] {
            assert!(create(&pc, name).is_err(), "{name:?}");
        }
        let heard = Arc::new(std::sync::Mutex::new(String::new()));
        let told = heard.clone();
        let pc = pc.answers(move |words| {
            *told.lock().unwrap() = words.join(" ");
            Some((0, String::new()))
        });
        let (target, fix) = create(&pc, "old office").unwrap();
        assert_eq!((&target.name[..], &fix.title[..]), ("Wine: ~/.local/share/wineprefixes/old office", "Make new Windows data called old office"));
        assert_eq!(run(&pc, &fix).0.code, ended::DONE);
        assert_eq!(*heard.lock().unwrap(), format!("env WINEPREFIX={} wineboot --init", target.folder.display()));
        fs::create_dir_all(&target.folder).unwrap();
        assert!(create(&pc, "old office").unwrap_err().ends_with("is there already."));
    }
}
