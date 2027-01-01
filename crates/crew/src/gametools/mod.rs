// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Programs that run games and that neither Valve nor a distro makes: what each one is for, and which programs on this PC can use it. Fetching one
//! is in the parts of this module.

pub mod ask;
pub mod install;

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value as Json, json};

use crate::cleanup::shown;
use crate::newapps;
use crate::pc::{Pc, in_folder};
use crate::steam::library::{self, Kind as SteamAs, Place};
use crate::step::Fix;
use crate::text::printable;
use crate::tr;

use ask::Source;

/// What it is, which says where it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A version of Proton. Steam uses it, and launchers for other shops can, too.
    Proton,
    /// Something else that only Steam starts.
    Steam,
    Wine,
    Dxvk,
    Vkd3d,
}

/// Whether anybody still works on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Alive,
    /// Small and finished.
    Finished,
    /// No new version for years, or its own page says that it has ended.
    Old,
}

/// A program of the system that it can't do without: the names that it can have, and what to look for in a store.
pub type Need = (&'static [&'static str], &'static str);

#[derive(Debug)]
pub struct Item {
    /// For notes and tests. It never changes.
    pub id: &'static str,
    pub name: &'static str,
    pub kind: Kind,
    pub state: State,
    pub page: &'static str,
    pub source: Source,
    /// It can also be used on a PC with an ARM processor.
    pub arm: bool,
    pub needs: &'static [Need],
    /// It runs programs of the system, and a Steam in a sandbox can't see those. This add-on from Flathub has them with it, if there is one.
    pub add_on: Option<&'static str>,
    pub outside: bool,
    /// How the names of its folders begin.
    begins: &'static [&'static str],
}

const PYTHON: Need = (&["python3"], "python3");
const WATCH: Need = (&["inotifywait"], "inotify-tools");

/// All of them, in the order of the menu.
pub static ALL: [Item; 14] = [
    Item {
        id: "ge-proton",
        name: "GE-Proton",
        kind: Kind::Proton,
        state: State::Alive,
        page: "https://github.com/GloriousEggroll/proton-ge-custom",
        source: Source::Releases {
            question: "https://api.github.com/repos/GloriousEggroll/proton-ge-custom/releases?per_page=15",
            fits: ask::ge_proton,
        },
        arm: true,
        needs: &[],
        add_on: None,
        outside: false,
        begins: &["GE-Proton", "Proton-GE"],
    },
    Item {
        id: "steamtinkerlaunch",
        name: "SteamTinkerLaunch",
        kind: Kind::Steam,
        state: State::Alive,
        page: "https://github.com/sonic2kk/steamtinkerlaunch",
        source: Source::Branch { question: "https://api.github.com/repos/sonic2kk/steamtinkerlaunch/commits/master" },
        arm: false,
        needs: &[
            (&["yad"], "yad"),
            (&["git"], "git"),
            (&["wget"], "wget"),
            (&["unzip"], "unzip"),
            (&["xdotool"], "xdotool"),
            (&["xprop"], "xprop"),
            (&["xrandr"], "xrandr"),
            (&["xwininfo"], "xwininfo"),
            (&["xxd"], "xxd"),
        ],
        add_on: Some("com.valvesoftware.Steam.Utility.steamtinkerlaunch"),
        outside: true,
        begins: &["SteamTinkerLaunch"],
    },
    Item {
        id: "proton-tkg",
        name: "Proton-Tkg",
        kind: Kind::Proton,
        state: State::Alive,
        page: "https://github.com/Frogging-Family/wine-tkg-git",
        source: Source::Releases {
            question: "https://api.github.com/repos/Frogging-Family/wine-tkg-git/releases?per_page=30",
            fits: ask::proton_tkg,
        },
        arm: false,
        needs: &[],
        add_on: None,
        outside: false,
        begins: &["proton_tkg", "Proton-tkg", "proton-tkg"],
    },
    Item {
        id: "luxtorpeda",
        name: "Luxtorpeda",
        kind: Kind::Steam,
        state: State::Alive,
        page: "https://codeberg.org/luxtorpeda/luxtorpeda",
        source: Source::Releases { question: "https://codeberg.org/api/v1/repos/luxtorpeda/luxtorpeda/releases?limit=15", fits: ask::luxtorpeda },
        arm: false,
        needs: &[],
        add_on: None,
        outside: false,
        begins: &["luxtorpeda", "Luxtorpeda"],
    },
    Item {
        id: "boxtron",
        name: "Boxtron",
        kind: Kind::Steam,
        state: State::Old,
        page: "https://github.com/dreamer/boxtron",
        source: Source::Releases { question: "https://api.github.com/repos/dreamer/boxtron/releases?per_page=15", fits: ask::boxtron },
        arm: true,
        needs: &[PYTHON, (&["dosbox-staging", "dosbox"], "dosbox-staging"), WATCH, (&["timidity"], "timidity")],
        add_on: Some("com.valvesoftware.Steam.CompatibilityTool.Boxtron"),
        outside: true,
        begins: &["boxtron"],
    },
    Item {
        id: "roberta",
        name: "Roberta",
        kind: Kind::Steam,
        state: State::Old,
        page: "https://github.com/dreamer/roberta",
        source: Source::Releases { question: "https://api.github.com/repos/dreamer/roberta/releases?per_page=15", fits: ask::roberta },
        arm: true,
        needs: &[PYTHON, (&["scummvm"], "scummvm"), WATCH],
        add_on: None,
        outside: true,
        begins: &["roberta"],
    },
    Item {
        id: "northstar-proton",
        name: "NorthstarProton",
        kind: Kind::Steam,
        state: State::Old,
        page: "https://github.com/R2NorthstarTools/NorthstarProton",
        source: Source::Releases {
            question: "https://api.github.com/repos/R2NorthstarTools/NorthstarProton/releases?per_page=15",
            fits: ask::northstar,
        },
        arm: false,
        needs: &[],
        add_on: None,
        outside: false,
        begins: &["NorthstarProton"],
    },
    Item {
        id: "steam-play-none",
        name: "Steam-Play-None",
        kind: Kind::Steam,
        state: State::Finished,
        page: "https://github.com/Scrumplex/Steam-Play-None",
        source: Source::Branch { question: "https://api.github.com/repos/Scrumplex/Steam-Play-None/commits/main" },
        arm: true,
        needs: &[],
        add_on: None,
        outside: false,
        begins: &["Steam-Play-None"],
    },
    Item {
        id: "wine-ge",
        name: "Wine-GE",
        kind: Kind::Wine,
        state: State::Old,
        page: "https://github.com/GloriousEggroll/wine-ge-custom",
        source: Source::Releases { question: "https://api.github.com/repos/GloriousEggroll/wine-ge-custom/releases?per_page=30", fits: ask::wine_ge },
        arm: false,
        needs: &[],
        add_on: None,
        outside: false,
        begins: &["lutris-GE", "wine-lutris-GE", "wine-ge", "Wine-GE"],
    },
    Item {
        id: "lutris-wine",
        name: "Lutris-Wine",
        kind: Kind::Wine,
        state: State::Old,
        page: "https://github.com/lutris/wine",
        source: Source::Releases { question: "https://api.github.com/repos/lutris/wine/releases?per_page=30", fits: ask::lutris_wine },
        arm: false,
        needs: &[],
        add_on: None,
        outside: false,
        begins: &["lutris-"],
    },
    Item {
        id: "kron4ek-wine",
        name: "Kron4ek's Vanilla Wine-Builds",
        kind: Kind::Wine,
        state: State::Alive,
        page: "https://github.com/Kron4ek/Wine-Builds",
        source: Source::Releases { question: "https://api.github.com/repos/Kron4ek/Wine-Builds/releases?per_page=30", fits: ask::kron4ek },
        arm: false,
        needs: &[],
        add_on: None,
        outside: false,
        begins: &["wine-"],
    },
    Item {
        id: "dxvk",
        name: "DXVK",
        kind: Kind::Dxvk,
        state: State::Alive,
        page: "https://github.com/doitsujin/dxvk",
        source: Source::Releases { question: "https://api.github.com/repos/doitsujin/dxvk/releases?per_page=15", fits: ask::dxvk },
        arm: true,
        needs: &[],
        add_on: None,
        outside: false,
        begins: &["dxvk-", "v"],
    },
    Item {
        id: "dxvk-async",
        name: "DXVK async",
        kind: Kind::Dxvk,
        state: State::Alive,
        page: "https://gitlab.com/Ph42oN/dxvk-gplasync",
        source: Source::Folder {
            question: "https://gitlab.com/api/v4/projects/Ph42oN%2Fdxvk-gplasync/repository/tree?path=releases&ref=main&per_page=100",
            files: "https://gitlab.com/Ph42oN/dxvk-gplasync/-/raw/main/",
            begins: "dxvk-gplasync-v",
        },
        arm: true,
        needs: &[],
        add_on: None,
        outside: false,
        begins: &["dxvk-gplasync", "dxvk-async"],
    },
    Item {
        id: "vkd3d",
        name: "VKD3D",
        kind: Kind::Vkd3d,
        state: State::Alive,
        page: "https://github.com/HansKristian-Work/vkd3d-proton",
        source: Source::Releases { question: "https://api.github.com/repos/HansKristian-Work/vkd3d-proton/releases?per_page=15", fits: ask::vkd3d },
        arm: true,
        needs: &[],
        add_on: None,
        outside: false,
        begins: &["vkd3d-proton", "v"],
    },
];

pub fn item(id: &str) -> Option<&'static Item> {
    ALL.iter().find(|one| one.id == id)
}

impl Item {
    /// The programs that can use it.
    pub fn users(&self) -> &'static str {
        match self.kind {
            Kind::Steam => "Steam",
            Kind::Proton => "Steam, Heroic, Bottles",
            Kind::Wine => "Lutris, Heroic, Bottles",
            Kind::Dxvk | Kind::Vkd3d => "Lutris, Bottles",
        }
    }

    /// What it is for, and what somebody should know before choosing it.
    pub fn about(&self) -> String {
        match self.id {
            "ge-proton" => tr!("Proton with more fixes for games than Valve's own. The usual choice when a game doesn't run well."),
            "steamtinkerlaunch" => tr!(
                "Opens a window before a game starts, with settings for Proton, mods and helpers. Its makers advise to take the state that they work on right now, so that is what you get."
            ),
            "proton-tkg" => tr!(
                "Proton with many patches, for people who like to try things. Its makers only give the new builds to people who are signed in on GitHub. What can be had without that is an old one, so GE-Proton is the better choice."
            ),
            "luxtorpeda" => tr!("Runs many old games with engines that were made for Linux, instead of their program for Windows."),
            "boxtron" => tr!("Runs DOS games with the DOSBox of your system, instead of the one for Windows that comes with them."),
            "roberta" => tr!("Runs classic adventure games with the ScummVM of your system, instead of the one for Windows that comes with them."),
            "northstar-proton" => tr!("Only for Titanfall 2 with the mod Northstar. The people of Northstar recommend GE-Proton for it by now."),
            "steam-play-none" => tr!("Runs a game's own version for Linux as it is, where Steam would take Proton or its own runtime instead."),
            "wine-ge" => tr!("Wine with fixes for games from other shops than Steam. Its page says that it has ended. GE-Proton does that job now."),
            "lutris-wine" => tr!("The Wine that Lutris came with for years. Lutris takes GE-Proton by itself now."),
            "kron4ek-wine" => tr!("Wine as its own makers publish it, without changes, packed so that it runs on every distro."),
            "dxvk" => tr!(
                "Lets Vulkan draw what games ask Direct3D 8 to 11 for. D8VK has become a part of it. Proton brings its own, so games in Steam don't need this."
            ),
            "dxvk-async" => tr!(
                "DXVK that lets a game go on while shaders are still being made, against stutter. Its page says how to switch that on. Don't use it for online games with a protection against cheats: it could take this for one."
            ),
            _ => tr!(
                "Lets Vulkan draw what games ask Direct3D 12 for. This is VKD3D-Proton. Proton brings its own, so games in Steam don't need this."
            ),
        }
    }

    pub fn state(&self) -> String {
        match self.state {
            State::Alive => String::new(),
            State::Finished => tr!("It is small and finished, so there are hardly any new versions."),
            State::Old => tr!("It isn't developed any more, or there hasn't been a new version for years."),
        }
    }

    /// The programs of the system that it needs and that aren't here.
    pub fn missing(&self, pc: &Pc) -> Vec<&'static str> {
        self.needs.iter().filter(|(names, _)| names.iter().all(|name| pc.which(name).is_none())).map(|(_, package)| *package).collect()
    }

    /// Is there one for this kind of processor?
    pub fn runs_here(&self) -> bool {
        self.arm || std::env::consts::ARCH == "x86_64"
    }
}

// ---------- the programs that use them ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum User {
    Steam,
    Lutris,
    Heroic,
    Bottles,
}

impl User {
    pub fn program(self) -> &'static str {
        match self {
            User::Steam => "Steam",
            User::Lutris => "Lutris",
            User::Heroic => "Heroic",
            User::Bottles => "Bottles",
        }
    }
}

/// One program on this PC, and the folder where it looks for this kind of thing.
#[derive(Debug, Clone, PartialEq)]
pub struct Home {
    pub user: User,
    pub name: String,
    pub folder: PathBuf,
    /// It runs in a sandbox of Flatpak or Snap.
    pub boxed: bool,
    /// Which Steam it is.
    pub steam: Option<Place>,
}

/// A folder that the user has given to Lutris instead of the usual one.
pub(crate) fn of_lutris(pc: &Pc, data: &Path, config: &Path, key: &str) -> Option<PathBuf> {
    said_of_lutris(pc, data, config, key).filter(|value| value.starts_with('/')).map(|value| pc.path(value))
}

/// What Lutris has in its own settings under this name.
pub(crate) fn said_of_lutris(_pc: &Pc, data: &Path, config: &Path, key: &str) -> Option<String> {
    let read = |file: PathBuf| fs::read_to_string(file).ok();
    let text = read(config.join("lutris/lutris.conf")).or_else(|| read(data.join("lutris.conf")))?;
    let mut ours = false;
    text.lines().map(str::trim).find_map(|line| {
        if line.starts_with('[') {
            ours = line == "[lutris]";
        }
        let (name, value) = line.split_once('=').filter(|_| ours)?;
        (name.trim() == key).then(|| value.trim().to_string())
    })
}

/// The launchers for other shops than Steam: the program, whether it is a Flatpak, and its folders for data and for settings.
pub(crate) fn launchers(pc: &Pc) -> Vec<(User, bool, PathBuf, PathBuf)> {
    let usual = |name: &str, rest: &str| pc.env_path(name).unwrap_or_else(|| pc.home.join(rest));
    let (data, config) = (usual("XDG_DATA_HOME", ".local/share"), usual("XDG_CONFIG_HOME", ".config"));
    let inside = |app: &str| (pc.home.join(format!(".var/app/{app}/data")), pc.home.join(format!(".var/app/{app}/config")));
    let mut all = vec![];
    for (user, app) in [(User::Lutris, "net.lutris.Lutris"), (User::Heroic, "com.heroicgameslauncher.hgl"), (User::Bottles, "com.usebottles.bottles")]
    {
        for (boxed, (data, config)) in [(false, (data.clone(), config.clone())), (true, inside(app))] {
            let there = match user {
                User::Lutris => data.join("lutris"),
                User::Heroic => config.join("heroic"),
                _ => data.join("bottles"),
            };
            if there.is_dir() {
                all.push((user, boxed, data, config));
            }
        }
    }
    all
}

/// Where this could go on this PC.
pub fn homes(pc: &Pc, item: &Item) -> Vec<Home> {
    let mut all = vec![];
    if matches!(item.kind, Kind::Proton | Kind::Steam) {
        let places = library::places(pc);
        let names = library::names_of(pc, &places);
        for (place, name) in places.into_iter().zip(names) {
            let (folder, boxed) = (place.home.join("compatibilitytools.d"), place.kind != SteamAs::Own);
            all.push(Home { user: User::Steam, name, folder, boxed, steam: Some(place) });
        }
    }
    for (user, boxed, data, config) in launchers(pc) {
        let runtime = || of_lutris(pc, &data.join("lutris"), &config, "runtime_dir").unwrap_or_else(|| data.join("lutris/runtime"));
        let folder = match (user, item.kind) {
            (User::Lutris, Kind::Wine) => {
                of_lutris(pc, &data.join("lutris"), &config, "runner_dir").unwrap_or_else(|| data.join("lutris/runners")).join("wine")
            }
            (User::Lutris, Kind::Dxvk) => runtime().join("dxvk"),
            (User::Lutris, Kind::Vkd3d) => runtime().join("vkd3d"),
            // it always takes the newest DXVK and VKD3D by itself
            (User::Heroic, Kind::Wine) => config.join("heroic/tools/wine"),
            (User::Heroic, Kind::Proton) => config.join("heroic/tools/proton"),
            (User::Bottles, Kind::Wine | Kind::Proton) => data.join("bottles/runners"),
            (User::Bottles, Kind::Dxvk) => data.join("bottles/dxvk"),
            (User::Bottles, Kind::Vkd3d) => data.join("bottles/vkd3d"),
            _ => continue,
        };
        let name = user.program();
        all.push(Home { user, name: if boxed { format!("{name} (Flatpak)") } else { name.into() }, folder, boxed, steam: None });
    }
    all
}

/// Is there one of the programs that start games from other stores?
pub fn has_launcher(pc: &Pc) -> bool {
    !launchers(pc).is_empty()
}

/// Is there anything on this PC that one of them is for?
pub fn any(pc: &Pc) -> bool {
    library::any(pc) || has_launcher(pc)
}

/// The add-on of Flathub that takes the place of a download here.
pub fn add_on(item: &Item, home: &Home) -> Option<&'static str> {
    let flatpak = home.steam.as_ref().is_some_and(|steam| steam.kind == SteamAs::Flatpak);
    item.add_on.filter(|_| flatpak && item.outside)
}

/// Why it can't go there.
pub fn why_not(item: &Item, home: &Home) -> Option<String> {
    if !item.runs_here() {
        return Some(tr!("There is none for this kind of processor."));
    }
    (home.boxed && item.outside && add_on(item, home).is_none())
        .then(|| tr!("It can't work in {program}: it runs programs of your system, and a sandbox can't reach those.", program = home.name))
}

/// The step that brings it here from Flathub, for those in a sandbox.
pub fn from_flathub(pc: &Pc, item: &Item, id: &str) -> Result<Fix, String> {
    let about = tr!("Your Steam runs in a sandbox of Flatpak. This add-on has all with it that {name} needs in there.", name = item.name);
    newapps::add_on(pc, crate::steam::FLATPAK, id, "stable", item.name, about)
}

/// All of them on this PC, in the order of the menu.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shop(pub Vec<Offered>);

/// One tool on this PC.
#[derive(Debug, Clone, PartialEq)]
pub struct Offered {
    /// Where it could go, and what is there already.
    pub homes: Vec<(Home, Option<String>)>,
}

pub fn shop(pc: &Pc) -> Shop {
    let of = |item: &Item| {
        let homes = homes(pc, item).into_iter().map(|home| {
            let there = newest(&have(&home, item));
            (home, there)
        });
        Offered { homes: homes.collect() }
    };
    Shop(ALL.iter().map(of).collect())
}

// ---------- what is there already ----------

/// Beside the files of a tool: which one it is, for those whose folder doesn't say it.
const NOTE: &str = ".tux-crew.json";

#[derive(Debug, Clone, PartialEq)]
pub struct Have {
    pub folder: PathBuf,
    /// What it calls itself.
    pub name: String,
    /// The release, if this app fetched it.
    pub tag: Option<String>,
}

fn note(folder: &Path) -> Option<(String, String)> {
    let row: Json = serde_json::from_str(&fs::read_to_string(folder.join(NOTE)).ok()?).ok()?;
    Some((row["tool"].as_str()?.into(), row["tag"].as_str()?.into()))
}

fn write_note(folder: &Path, item: &Item, tag: &str) -> std::io::Result<()> {
    use std::io::Write;
    let file = folder.join(NOTE);
    // whatever an archive has under this name, maybe a link
    if let Err(error) = fs::remove_file(&file)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        return Err(error);
    }
    fs::OpenOptions::new().write(true).create_new(true).open(file)?.write_all(json!({"tool": item.id, "tag": tag}).to_string().as_bytes())
}

/// The versions of it that this program has, the newest first.
pub fn have(home: &Home, item: &Item) -> Vec<Have> {
    let mut found = vec![];
    for folder in in_folder(&home.folder).into_iter().filter(|folder| folder.is_dir()) {
        let Some(name) = folder.file_name().map(|name| name.to_string_lossy().into_owned()).filter(|name| !name.starts_with('.')) else { continue };
        let known = note(&folder);
        // the name alone says too little about some: a version of Lutris-Wine is called like one of Wine-GE
        let others =
            || ALL.iter().filter(|one| one.id != item.id && one.kind == item.kind).flat_map(|one| one.begins).filter(|b| name.starts_with(**b));
        let own = item.begins.iter().filter(|begin| name.starts_with(**begin)).map(|begin| begin.len()).max();
        let is_it = match &known {
            Some((tool, _)) => tool == item.id,
            None => own.is_some_and(|own| others().all(|other| other.len() < own)),
        };
        if is_it {
            found.push(Have { name: printable(&name, 200), tag: known.map(|(_, tag)| tag), folder });
        }
    }
    let tagged = |one: &Have| one.tag.clone().unwrap_or_default();
    found.sort_by_key(|one| std::cmp::Reverse((library::numbers(&tagged(one)).max(library::numbers(&one.name)), one.name.clone())));
    found
}

/// What the newest one there is called, with its release where the folder doesn't say that.
pub fn newest(all: &[Have]) -> Option<String> {
    let one = all.first()?;
    let extra = one.tag.as_ref().filter(|tag| !one.name.contains(tag.trim_start_matches('v')));
    Some(extra.map_or_else(|| one.name.clone(), |tag| format!("{} ({})", one.name, printable(tag, 100))))
}

/// What to do with it once it is there.
pub fn next(pc: &Pc, home: &Home, item: &Item) -> String {
    match home.user {
        User::Steam if home.steam.as_ref().is_some_and(|place| library::open(pc, place)) => {
            tr!("Steam only sees it once it was closed and opened again. If you choose it for games here, that happens anyway.")
        }
        User::Steam => tr!("Tick games and press “Compatibility tool…” to use it for them."),
        User::Lutris => {
            tr!("Open Lutris again. Then you can choose it for a game under “Configure”, in “Runner options”.")
        }
        User::Heroic => tr!("Open Heroic again. Then you can choose it in the settings of a game, under “Wine”."),
        User::Bottles if matches!(item.kind, Kind::Wine | Kind::Proton) => {
            tr!("Open Bottles again. Then you can choose it as the runner in the settings of a bottle.")
        }
        User::Bottles => tr!("Open Bottles again. Then you can choose it among the components in the settings of a bottle."),
    }
}

/// Its folder in words.
pub fn place(pc: &Pc, home: &Home) -> String {
    shown(pc, &home.folder)
}
