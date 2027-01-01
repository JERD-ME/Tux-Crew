// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The installed games of Steam, each with its launch options and the version of Proton that it runs with. This only reads.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use super::appinfo::{self, Known};
use super::vdf::{self, Node};
use super::{homes, libraries, picture, shortcuts};
use crate::cleanup::shown;
use crate::live;
use crate::pc::{Pc, in_folder};
use crate::text::printable;
use crate::tr;

/// Large libraries have files of a few megabytes.
pub const LARGEST: u64 = 64 << 20;
/// The names on the way to the launch options of the games, and to the versions of Proton.
pub const APPS: [&str; 5] = ["UserLocalConfigStore", "Software", "Valve", "Steam", "apps"];
pub const TOOLS: [&str; 5] = ["InstallConfigStore", "Software", "Valve", "Steam", "CompatToolMapping"];
/// Steam's own choices have a lower one.
const BY_USER: u32 = 250;
/// Parts that games share, which Steam lists as if they were one.
const SHARED: u32 = 228_980;
/// Programs of Valve that run games, for a PC where Steam's own list can't be read: the number, the name in the settings, and the usual one.
const VALVE: [(u32, &str, &str); 12] = [
    (1_493_710, "proton_experimental", "Proton Experimental"),
    (2_180_100, "proton_hotfix", "Proton Hotfix"),
    (3_658_110, "proton_10", "Proton 10"),
    (2_805_730, "proton_9", "Proton 9"),
    (2_348_590, "proton_8", "Proton 8"),
    (1_887_720, "proton_7", "Proton 7"),
    (1_580_130, "proton_63", "Proton 6.3"),
    (1_420_170, "proton_513", "Proton 5.13"),
    (1_245_040, "proton_5", "Proton 5.0"),
    (1_113_280, "proton_411", "Proton 4.11"),
    (1_054_830, "proton_42", "Proton 4.2"),
    (961_940, "proton_316", "Proton 3.16"),
];

/// What the add-ons of the Flatpak are called that are versions of Proton.
const ADD_ON: &str = "com.valvesoftware.Steam.CompatibilityTool.";
/// Others have such a tool among their files.
const UTILITY: &str = "com.valvesoftware.Steam.Utility.";
/// So long is a name at most.
pub(crate) const NAME: usize = 200;

/// How Steam is installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Own,
    Flatpak,
    Snap,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::Own => "Steam",
            Kind::Flatpak => "Steam (Flatpak)",
            Kind::Snap => "Steam (Snap)",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub home: PathBuf,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    /// The name of its folder.
    pub number: u32,
    pub name: String,
}

/// Something that runs games, most of them those made for Windows.
#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    /// What Steam calls it in its settings.
    pub id: String,
    pub name: String,
    /// It is on this PC. Steam downloads one of its own when a game needs it.
    pub there: bool,
    /// Its own folder. Only of one that doesn't come from Steam.
    pub folder: Option<PathBuf>,
    /// The first number of its version, such as 10.
    pub major: Option<u32>,
    /// It only runs games with a version for Linux.
    pub native: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Title {
    pub number: u32,
    pub name: String,
    pub icon: String,
    pub size: u64,
    pub options: String,
    /// What the user chose for it. "": Steam decides.
    pub tool: String,
    /// What Steam itself chose for it, if it wrote that down.
    pub steams: String,
    /// Is there a version for Linux? None: Steam's file about its games doesn't have it, or can't be read.
    pub native: Option<bool>,
    /// Added to Steam by hand.
    pub added: bool,
    /// Steam still downloads it, or an update for it.
    pub waits: bool,
    /// The version of Proton that its data was used with last.
    pub data: String,
}

/// All that there is to know about one Steam and one account.
#[derive(Debug, Clone, PartialEq)]
pub struct Shelf {
    pub place: Place,
    pub places: Vec<Place>,
    /// What each of these is called.
    pub place_names: Vec<String>,
    pub accounts: Vec<Account>,
    pub account: Option<u32>,
    pub games: Vec<Title>,
    pub tools: Vec<Tool>,
    /// The file with the launch options, or the one with the versions of Proton, can't be read, so nothing can be changed in it.
    pub no_options: bool,
    pub no_tools: bool,
}

impl Shelf {
    /// What this version of Proton is called.
    pub fn tool_name(&self, id: &str) -> String {
        self.tools.iter().find(|tool| tool.id == id).map_or_else(|| id.into(), |tool| tool.name.clone())
    }
}

pub fn slurp(path: &Path) -> Option<Vec<u8>> {
    let about = path.metadata().ok()?;
    (about.is_file() && about.len() <= LARGEST).then(|| fs::read(path).ok())?
}

pub fn options_file(home: &Path, account: u32) -> PathBuf {
    home.join(format!("userdata/{account}/config/localconfig.vdf"))
}

pub fn shortcuts_file(home: &Path, account: u32) -> PathBuf {
    home.join(format!("userdata/{account}/config/shortcuts.vdf"))
}

pub fn tools_file(home: &Path) -> PathBuf {
    home.join("config/config.vdf")
}

/// Each Steam on this PC, the one that was used last first. An old folder often stays when somebody goes from one kind to another.
pub fn places(pc: &Pc) -> Vec<Place> {
    let kind = |home: &Path| match () {
        () if home.starts_with(pc.home.join(".var/app")) => Kind::Flatpak,
        () if home.starts_with(pc.home.join("snap")) => Kind::Snap,
        () => Kind::Own,
    };
    let mut found: Vec<Place> = homes(pc).into_iter().map(|home| Place { kind: kind(&home), home }).collect();
    found.sort_by_key(|place| Reverse(tools_file(&place.home).metadata().map_or((0, 0), |about| (about.mtime(), about.mtime_nsec()))));
    found
}

/// What to call them: with the folder where two are of the same kind.
pub fn names_of(pc: &Pc, places: &[Place]) -> Vec<String> {
    let twice = |one: &Place| places.iter().filter(|other| other.kind == one.kind).count() > 1;
    let name = |one: &Place| if twice(one) { format!("{}: {}", one.kind.word(), shown(pc, &one.home)) } else { one.kind.word().into() };
    places.iter().map(name).collect()
}

/// Which Steam and which account a change is about. "": there is only one. everybody: it counts for all accounts.
pub fn whose(pc: &Pc, place: &Place, account: Option<u32>, everybody: bool) -> String {
    let (places, accounts) = (places(pc), accounts(&place.home));
    let steam = places.iter().position(|one| one == place).filter(|_| places.len() > 1).map(|n| names_of(pc, &places).swap_remove(n));
    let name = |number: u32| accounts.iter().find(|one| one.number == number).map_or_else(|| number.to_string(), |one| one.name.clone());
    let account = account.filter(|_| !everybody && accounts.len() > 1).map(name);
    match (account, steam) {
        (Some(name), Some(steam)) => tr!("For the account {name} in {steam}:", name, steam),
        (Some(name), None) => tr!("For the account {name}:", name),
        (None, Some(steam)) => tr!("In {steam}:", steam),
        (None, None) => String::new(),
    }
}

/// Is there a Steam on this PC?
pub fn any(pc: &Pc) -> bool {
    !homes(pc).is_empty()
}

/// Those that were signed in on this PC, the last one first.
fn accounts(home: &Path) -> Vec<Account> {
    let users = slurp(&home.join("config/loginusers.vdf")).and_then(|file| vdf::read(&file)).unwrap_or_default();
    let users = vdf::table(&users, &["users"]).map(Node::nodes).unwrap_or_default();
    let mut found = vec![];
    for folder in in_folder(&home.join("userdata")) {
        let Some(number) = folder.file_name().and_then(|name| name.to_str()?.parse::<u32>().ok()).filter(|number| *number > 0) else { continue };
        let Ok(about) = options_file(home, number).metadata() else { continue };
        // the folder has the lower half of the long number
        let user = users.iter().find(|user| user.name.parse::<u64>().is_ok_and(|long| long as u32 == number));
        let word = |name| user.and_then(|user| user.word(name)).unwrap_or_default();
        let name = [word("PersonaName"), word("AccountName")].into_iter().find(|name| !name.trim().is_empty());
        let name = name.map_or_else(|| number.to_string(), |name| printable(name, NAME));
        found.push((word("MostRecent") == "1", about.mtime(), Account { number, name }));
    }
    found.sort_by_key(|(last, changed, _)| Reverse((*last, *changed)));
    found.into_iter().map(|(.., account)| account).collect()
}

/// The numbers in a name, to put versions in order.
pub fn numbers(name: &str) -> Vec<u64> {
    name.split(|c: char| !c.is_ascii_digit()).filter_map(|part| part.parse().ok()).collect()
}

/// The first number of a version, such as 10 of "GE-Proton10-15".
pub fn first_number(version: &str) -> Option<u32> {
    numbers(version).first().and_then(|number| u32::try_from(*number).ok())
}

/// The same of what the file "version" of a tool says, such as "1753462102 GE-Proton10-15".
fn major(text: &str) -> Option<u32> {
    first_number(text.lines().next()?.split_whitespace().last()?)
}

/// Those that don't come from Steam, such as GE-Proton: each in a folder of its own.
pub fn own_tools(pc: &Pc, place: &Place) -> Vec<Tool> {
    let mut folders = in_folder(&place.home.join("compatibilitytools.d"));
    match place.kind {
        Kind::Own => {
            for shared in ["/usr/share", "/usr/local/share"] {
                folders.extend(in_folder(&pc.path(format!("{shared}/steam/compatibilitytools.d"))));
            }
        }
        // it can't see those, but has add-ons
        Kind::Flatpak => {
            for all in [pc.home.join(".local/share/flatpak/runtime"), pc.path("/var/lib/flatpak/runtime")] {
                let files = |begin: &str| {
                    let is_one = |path: &PathBuf| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with(begin));
                    let versions = in_folder(&all).into_iter().filter(is_one).map(|one| one.join(std::env::consts::ARCH));
                    versions.flat_map(|one| in_folder(&one)).map(|one| one.join("active/files")).collect::<Vec<_>>()
                };
                folders.extend(files(ADD_ON));
                folders.extend(files(UTILITY).iter().flat_map(|one| in_folder(&one.join("share/steam/compatibilitytools.d"))));
            }
        }
        Kind::Snap => {}
    }
    let mut found: Vec<Tool> = vec![];
    for folder in folders {
        let Some(file) = slurp(&folder.join("compatibilitytool.vdf")).and_then(|file| vdf::read(&file)) else { continue };
        let all = vdf::table(&file, &["compatibilitytools", "compat_tools"]).map(Node::nodes).unwrap_or_default();
        for tool in all {
            let runs = |system: &str| tool.word("from_oslist").is_some_and(|from| from.to_lowercase().contains(system));
            let native = runs("linux") && !runs("windows");
            if (native || runs("windows") || tool.word("from_oslist").is_none())
                && !tool.name.is_empty()
                && found.iter().all(|one| one.id != tool.name)
            {
                let name = tool.word("display_name").filter(|name| !name.trim().is_empty()).unwrap_or(&tool.name);
                let name = printable(name, NAME);
                let version = fs::read_to_string(folder.join("version")).unwrap_or_default();
                let major = major(&version).or_else(|| major(&name));
                found.push(Tool { id: tool.name.clone(), name, there: true, folder: Some(folder.clone()), major, native });
            }
        }
    }
    found.sort_by_key(|tool| Reverse((numbers(&tool.name), tool.name.clone())));
    found
}

/// What stands in a file of Steam about an app: only the names of the outer table.
fn manifest(file: &Path) -> Option<Node> {
    vdf::read(&slurp(file)?)?.into_iter().find(|node| node.name.eq_ignore_ascii_case("AppState"))
}

pub(crate) struct Installed {
    pub number: u32,
    pub library: PathBuf,
    pub folder: PathBuf,
    about: Node,
}

impl Installed {
    /// What Steam's file about it says it is called.
    pub fn name(&self) -> Option<String> {
        self.about.word("name").map(str::trim).filter(|name| !name.is_empty()).map(|name| printable(name, NAME))
    }
}

pub(crate) fn installed(pc: &Pc, home: &Path) -> Vec<Installed> {
    let mut seen = HashSet::new();
    let mut found = vec![];
    for library in libraries(pc, home) {
        for file in in_folder(&library.join("steamapps")) {
            let name = file.file_name().and_then(|name| name.to_str()).unwrap_or_default();
            let Some(number) = name.strip_prefix("appmanifest_").and_then(|name| name.strip_suffix(".acf")?.parse::<u32>().ok()) else { continue };
            let Some(about) = manifest(&file).filter(|_| seen.insert(number)) else { continue };
            // one part of a path, whatever the file says
            let own = about.word("installdir").filter(|name| !name.contains('/') && !["", ".", ".."].contains(name));
            // without it, a place that can't be there, and not the folder of all games
            let folder = own.map_or_else(|| file.join("-"), |own| library.join("steamapps/common").join(own));
            found.push(Installed { number, folder, library: library.clone(), about });
        }
    }
    found
}

/// Whether it is something that people play or use, and not a part that others need.
pub(crate) fn is_game(one: &Installed, known: &Known) -> bool {
    if one.number == SHARED || VALVE.iter().any(|(number, ..)| *number == one.number) || known.offered.iter().any(|tool| tool.number == one.number) {
        return false;
    }
    match known.apps.get(&one.number).map(|about| about.kind.as_str()) {
        Some(kind) if !kind.is_empty() => matches!(kind, "game" | "demo" | "application" | "beta" | "mod"),
        _ => !one.folder.join("toolmanifest.vdf").is_file(),
    }
}

/// place: the folder of one Steam, for a PC with several. account: the same for its accounts. None: there is no Steam.
pub fn look(pc: &Pc, place: Option<&Path>, account: Option<u32>) -> Option<Shelf> {
    super::left::remember(pc);
    let places = places(pc);
    let place = places.iter().find(|one| Some(&*one.home) == place).or(places.first())?.clone();
    let home = &place.home;
    let accounts = accounts(home);
    let account = account.filter(|number| accounts.iter().any(|one| one.number == *number)).or(accounts.first().map(|one| one.number));
    let all = installed(pc, home);
    let known = appinfo::read(&home.join("appcache/appinfo.vdf"), &all.iter().map(|one| one.number).collect()).unwrap_or_default();
    let local = account.and_then(|number| vdf::read(&slurp(&options_file(home, number))?));
    let config = slurp(&tools_file(home)).and_then(|file| vdf::read(&file));
    let lines = |nodes: &Option<Vec<Node>>, way: &[&str]| -> HashMap<String, Node> {
        let lines = nodes.as_ref().and_then(|nodes| vdf::table(nodes, way)).map(Node::nodes).unwrap_or_default();
        lines.iter().rev().map(|node| (node.name.clone(), node.clone())).collect() // the first one counts
    };
    let (options, chosen) = (lines(&local, &APPS), lines(&config, &TOOLS));
    let tool_of = |number: u32| chosen.get(&number.to_string()).map(by_user).unwrap_or_default();
    let steams = |number: u32| {
        let line = chosen.get(&number.to_string()).filter(|line| by_user(line).is_empty());
        line.and_then(|line| line.word("name")).unwrap_or_default().to_string()
    };
    let data = |library: &Path, number: u32| {
        let text = fs::read_to_string(library.join(format!("steamapps/compatdata/{number}/version"))).unwrap_or_default();
        text.lines().next().unwrap_or_default().trim().to_string()
    };
    let mut games = vec![];
    for one in all.iter().filter(|one| is_game(one, &known)) {
        let number = |name| one.about.word(name).and_then(|word| word.parse::<u64>().ok()).unwrap_or(0);
        let ready = one.about.word("StateFlags").is_none() || number("StateFlags") & 4 != 0;
        if !ready && !one.folder.is_dir() {
            continue; // nothing of it is there yet
        }
        let about = known.apps.get(&one.number);
        let name = one.about.word("name").filter(|name| !name.trim().is_empty()).or(about.map(|about| &*about.name)).unwrap_or_default().trim();
        games.push(Title {
            number: one.number,
            name: if name.is_empty() { one.number.to_string() } else { printable(name, NAME) },
            icon: picture(home, &one.number.to_string()).map_or_else(|| format!("steam_icon_{}", one.number), |p| p.to_string_lossy().into_owned()),
            size: number("SizeOnDisk"),
            options: options.get(&one.number.to_string()).and_then(|line| line.word("LaunchOptions")).unwrap_or_default().into(),
            tool: tool_of(one.number),
            steams: steams(one.number),
            native: about.map(|about| about.systems.split(',').any(|system| system == "linux")),
            added: false,
            waits: !ready,
            data: data(&one.library, one.number),
        });
    }
    let own = account.and_then(|number| slurp(&shortcuts_file(home, number))).and_then(|file| shortcuts::read(&file)).unwrap_or_default();
    let mut seen = HashSet::new();
    games.extend(own.into_iter().filter(|one| seen.insert(one.number)).map(|one| Title {
        number: one.number,
        tool: tool_of(one.number),
        steams: steams(one.number),
        data: data(home, one.number),
        name: printable(&one.name, NAME),
        icon: one.icon,
        options: one.options,
        added: true,
        ..Title::default()
    }));
    games.sort_by_cached_key(|game| (game.name.to_lowercase(), game.number));
    let mut tools = own_tools(pc, &place);
    tools.extend(valve_tools(&all, &known));
    let place_names = names_of(pc, &places);
    Some(Shelf { places, place_names, accounts, account, games, tools, no_options: local.is_none(), no_tools: config.is_none(), place })
}

/// What the user chose in such a line. Steam writes choices of its own there, too.
pub fn by_user(line: &Node) -> String {
    let own = line.word("priority").and_then(|word| word.parse::<u32>().ok()).is_none_or(|priority| priority >= BY_USER);
    line.word("name").filter(|_| own).unwrap_or_default().into()
}

fn valve_tools(all: &[Installed], known: &Known) -> Vec<Tool> {
    let version = |number: u32| {
        let folder = &all.iter().find(|one| one.number == number)?.folder;
        Some(fs::read_to_string(folder.join("version")).unwrap_or_default())
    };
    let tool = |number: u32, id: &str, name: &str| {
        let version = version(number);
        Tool {
            id: id.into(),
            name: name.into(),
            there: version.is_some(),
            folder: None,
            major: version.and_then(|text| major(&text)).or_else(|| major(name)),
            native: false,
        }
    };
    let mut found: Vec<Tool> = if known.offered.is_empty() {
        VALVE.iter().map(|(number, id, name)| tool(*number, id, name)).filter(|tool| tool.there).collect()
    } else {
        known.offered.iter().map(|one| tool(one.number, &one.id, &one.name)).collect()
    };
    // those without a number are always the latest, then come the others with the newest first
    let version = |tool: &Tool| Some(numbers(&tool.name)).filter(|all| !all.is_empty());
    found.sort_by_key(|tool| (version(tool).is_some(), Reverse(version(tool)), tool.name.clone()));
    found
}

// ---------- is it open? ----------

/// The programs of the user: their numbers, and what they are called.
pub(crate) fn own_programs(pc: &Pc) -> Vec<(i32, String)> {
    let of = |pid: i32| {
        let status = pc.read(format!("/proc/{pid}/status"))?;
        let field = |name: &str| status.lines().find_map(|line| line.strip_prefix(name)).map(str::trim);
        let own = field("Uid:")?.split_whitespace().next()?.parse::<u32>() == Ok(pc.uid);
        let ended = field("State:").is_some_and(|state| state.starts_with(['Z', 'X']));
        (own && !ended).then(|| Some((pid, field("Name:")?.to_string())))?
    };
    live::pids(pc).into_iter().filter_map(of).collect()
}

/// Is this Steam open at this moment? Another kind of it doesn't touch its files.
pub fn open(pc: &Pc, place: &Place) -> bool {
    let kind = |pid: i32| {
        let groups = pc.read(format!("/proc/{pid}/cgroup")).unwrap_or_default();
        match () {
            () if groups.contains("com.valvesoftware.Steam") => Kind::Flatpak,
            () if groups.contains("snap.steam") => Kind::Snap,
            // without systemd, the groups say nothing
            () if pc.path(format!("/proc/{pid}/root/.flatpak-info")).exists() => Kind::Flatpak,
            () => Kind::Own,
        }
    };
    let open: Vec<Kind> = own_programs(pc).into_iter().filter(|(_, name)| name == "steam").map(|(pid, _)| kind(pid)).collect();
    let there = places(pc);
    // one that fits to no folder can be any of them
    open.iter().any(|kind| *kind == place.kind || there.iter().all(|place| place.kind != *kind))
}

/// The numbers of the games that run at this moment.
pub fn playing(pc: &Pc) -> Vec<u32> {
    let mut found = BTreeMap::new();
    for (pid, _) in own_programs(pc) {
        let line = pc.read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let words: Vec<&str> = line.split('\0').collect();
        let game = words.windows(2).find(|two| two[0] == "SteamLaunch").and_then(|two| two[1].strip_prefix("AppId=")?.parse::<u32>().ok());
        found.extend(game.map(|number| (number, ())));
    }
    found.into_keys().collect()
}

#[cfg(test)]
mod tests {
    use super::super::samples::{ANN, BOB, HOME, furnish, process};
    use super::*;

    #[test]
    fn everything_about_the_games() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        assert!(!any(&pc) && look(&pc, None, None).is_none());
        furnish(&pc);
        let shelf = look(&pc, None, None).unwrap();
        assert_eq!((shelf.place.kind, shelf.account), (Kind::Own, Some(ANN)));
        assert_eq!(shelf.accounts, [Account { number: ANN, name: "Ann".into() }, Account { number: BOB, name: "bob".into() }]);
        let games: Vec<(&str, &str, &str)> = shelf.games.iter().map(|g| (&g.name[..], &g.options[..], &g.tool[..])).collect();
        assert_eq!((&shelf.games[1].steams[..], &shelf.games[3].steams[..]), ("proton_10", ""));
        // Steam's own choice for Hats doesn't count, and no runtime or tool is a game
        assert_eq!(games, [("Arena", "", ""), ("Hats", "-novid", ""), ("My Emulator", "-f", ""), ("Neon Town", "", "GE-Proton9-20")]);
        let [arena, hats, emulator, neon] = &shelf.games[..] else { panic!() };
        assert!(arena.waits && !hats.waits && hats.native == Some(true) && neon.native == Some(false) && emulator.added);
        assert_eq!((hats.size, &neon.data[..]), (5_000_000_000, "GE-Proton10-15"));
        let tools: Vec<(&str, bool, Option<u32>)> = shelf.tools.iter().map(|t| (&t.name[..], t.there, t.major)).collect();
        assert_eq!(
            tools,
            [
                ("GE-Proton10-15", true, Some(10)),
                ("GE-Proton10-9", true, Some(10)),
                ("GE-Proton9-20", true, Some(9)),
                ("Proton Experimental", true, Some(10)),
                ("Proton 10.0-3", false, Some(10)),
            ]
        );
        assert_eq!((shelf.tool_name("proton_10"), shelf.tool_name("gone")), ("Proton 10.0-3".into(), "gone".into()));
        // the other account
        let other = look(&pc, None, Some(BOB)).unwrap();
        assert_eq!((other.account, &other.games[1].options[..], other.games.len()), (Some(BOB), "", 3));
        assert_eq!(look(&pc, None, Some(77)).unwrap().account, Some(ANN));
    }

    #[test]
    fn a_game_that_does_not_say_its_folder() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        furnish(&pc);
        for (number, line) in
            [(77, ""), (78, "\t\"installdir\"\t\t\"\"\n"), (79, "\t\"installdir\"\t\t\"../..\"\n"), (80, "\t\"installdir\"\t\t\".\"\n")]
        {
            let text = format!("\"AppState\"\n{{\n\t\"name\"\t\t\"Odd\"\n{line}\t\"StateFlags\"\t\t\"1026\"\n}}\n");
            pc.put(&format!("{HOME}/steamapps/appmanifest_{number}.acf"), text);
        }
        let all = installed(&pc, &pc.path(HOME));
        assert_eq!(all.iter().filter(|one| (77..=80).contains(&one.number) && !one.folder.exists()).count(), 4);
        // nothing of them is there yet
        assert!(look(&pc, None, None).unwrap().games.iter().all(|game| game.name != "Odd"));
    }

    #[test]
    fn without_steams_own_list() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        furnish(&pc);
        pc.put(&format!("{HOME}/appcache/appinfo.vdf"), "a new kind of file");
        pc.put(&format!("{HOME}/steamapps/common/SteamLinuxRuntime_sniper/toolmanifest.vdf"), "x");
        let shelf = look(&pc, None, None).unwrap();
        assert_eq!(shelf.games.iter().map(|g| &g.name[..]).collect::<Vec<_>>(), ["Arena", "Hats", "My Emulator", "Neon Town"]);
        assert_eq!(
            shelf.tools.iter().map(|t| &t.id[..]).collect::<Vec<_>>(),
            ["GE-Proton10-15", "GE-Proton10-9", "GE-Proton9-20", "proton_experimental"]
        );
        // files that can't be read are said, and nothing falls over
        pc.put(&format!("{HOME}/config/config.vdf"), "\"cut");
        pc.put(&format!("{HOME}/userdata/{ANN}/config/localconfig.vdf"), "");
        let shelf = look(&pc, None, None).unwrap();
        assert!(shelf.no_options && shelf.no_tools && shelf.games.iter().all(|g| g.tool.is_empty()));
    }

    #[test]
    fn whether_steam_is_open() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        let own = Place { home: pc.path(HOME), kind: Kind::Own };
        let flatpak = Place { home: pc.home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"), kind: Kind::Flatpak };
        for place in [&own, &flatpak] {
            fs::create_dir_all(place.home.join("steamapps")).unwrap();
        }
        let is_open = |pc: &Pc| (open(pc, &own), open(pc, &flatpak));
        assert_eq!(is_open(&pc), (false, false));
        process(&pc, 50, "steamwebhelper", &["steamwebhelper"], "");
        assert_eq!((is_open(&pc), playing(&pc)), ((false, false), vec![]));
        process(&pc, 60, "steam", &["/home/alex/.local/share/Steam/ubuntu12_32/steam", "-silent"], "");
        assert_eq!(is_open(&pc), (true, false));
        process(&pc, 70, "reaper", &["/x/reaper", "SteamLaunch", "AppId=1091500", "--", "x"], "");
        assert_eq!(playing(&pc), [1_091_500]);
        pc.put("/proc/60/cgroup", "0::/user.slice/app.slice/app-flatpak-com.valvesoftware.Steam-77.scope\n");
        assert_eq!(is_open(&pc), (false, true));
        // without systemd
        pc.put("/proc/60/cgroup", "0::/\n");
        assert_eq!(is_open(&pc), (true, false));
        pc.put("/proc/60/root/.flatpak-info", "[Application]\n");
        assert_eq!(is_open(&pc), (false, true));
        // it fits to none of the folders
        pc.put("/proc/60/cgroup", "0::/user.slice/snap.steam.steam-1.scope\n");
        assert_eq!(is_open(&pc), (true, true));
        // ended, but nobody has asked how, and one of somebody else
        pc.put("/proc/60/status", format!("Name:\tsteam\nState:\tZ (zombie)\nUid:\t{0}\t{0}\n", pc.uid));
        assert_eq!(is_open(&pc), (false, false));
        pc.put("/proc/60/status", format!("Name:\tsteam\nState:\tS\nUid:\t{0}\t{0}\n", pc.uid + 1));
        assert_eq!(is_open(&pc), (false, false));
    }

    /// The one that was used last comes first, and two of the same kind can be told apart.
    #[test]
    fn several_on_one_pc() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        furnish(&pc);
        let shelf = look(&pc, None, None).unwrap();
        assert_eq!(shelf.place_names, ["Steam"]);
        let config = |home: &str, seconds: u64| {
            let file = pc.put(&format!("{home}/config/config.vdf"), "");
            fs::create_dir_all(pc.path(format!("{home}/steamapps"))).unwrap();
            let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
            fs::File::options().write(true).open(file).unwrap().set_modified(when).unwrap();
        };
        config(HOME, 1000);
        config("/home/alex/.steam/debian-installation", 3000);
        config("/home/alex/.var/app/com.valvesoftware.Steam/.local/share/Steam", 2000);
        let shelf = look(&pc, None, None).unwrap();
        assert_eq!(shelf.place_names, ["Steam: ~/.steam/debian-installation", "Steam (Flatpak)", "Steam: ~/.local/share/Steam"]);
        assert_eq!(shelf.place, shelf.places[0]);
        // what is for all programs of the system isn't there for a Flatpak, but it has add-ons
        let tool = |folder: &str, name: &str| {
            let text = format!("\"compatibilitytools\" {{ \"compat_tools\" {{ \"{name}\" {{ \"display_name\" \"{name}\" }} }} }}");
            pc.put(&format!("{folder}/compatibilitytool.vdf"), text);
        };
        tool("/usr/share/steam/compatibilitytools.d/x", "Shared");
        let arch = std::env::consts::ARCH;
        tool(&format!("/var/lib/flatpak/runtime/{ADD_ON}Proton-GE/{arch}/stable/active/files"), "Add-on");
        let names = |place: &Place| own_tools(&pc, place).into_iter().map(|tool| tool.id).collect::<Vec<_>>();
        assert_eq!((names(&shelf.places[0]), names(&shelf.places[1])), (vec!["Shared".to_string()], vec!["Add-on".to_string()]));
    }

    #[test]
    fn versions_in_order() {
        assert_eq!(major("1753462102 GE-Proton9-20\n"), Some(9));
        assert_eq!(major("1753462102 proton-9.0-4"), Some(9));
        assert_eq!((major("experimental-10.0-20251201"), major(""), major("odd")), (Some(10), None, None));
        assert!(numbers("GE-Proton11-19") > numbers("GE-Proton11-9"));
    }
}
