// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Lutris: its games are in a database, and what they start with is in files with YAML, one for each game. What isn't in there counts from the file
//! for its kind of game, and then from the one for all.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value as Json, json};

use super::engine::{Engine, in_version};
use super::{Game, Part, Place, Tool, first_file, named, of_steam, place_of, setting, single, unreadable, versions, yaml_in, yaml_of};
use crate::files::real_path;
use crate::gametools::{of_lutris, said_of_lutris};
use crate::pc::Pc;
use crate::sqlite::{Database, How};
use crate::tr;
use crate::yaml;

/// What stands in the file for the newest version of GE-Proton, which Lutris gets by itself.
pub const NEWEST: &str = "ge-proton";
/// The Wine of the system.
const SYSTEM: &str = "system";

/// What runs a game, in words. The others are called as they are.
fn runner(name: &str) -> String {
    match name {
        "wine" => "Wine".into(),
        "linux" => "Linux".into(),
        "steam" => "Steam".into(),
        other => other.into(),
    }
}

/// The file with the list of its games.
fn list(pc: &Pc, place: &Place) -> PathBuf {
    of_lutris(pc, &place.data, place.config.parent().unwrap_or(&place.config), "pga_path").unwrap_or_else(|| place.data.join("pga.db"))
}

/// The installed games in there, with these columns.
fn rows(pc: &Pc, place: &Place, columns: &str) -> Result<Vec<Vec<String>>, String> {
    // it is only read, so a link on the way to it does no harm
    let file = real_path(&list(pc, place));
    if !file.is_file() {
        return Ok(vec![]); // it was never opened
    }
    let all = Database::open(&file, How::Read).and_then(|database| database.run(&format!("SELECT {columns} FROM games WHERE installed = 1")));
    let all = all.map_err(|why| tr!("The list of games of Lutris can't be read: {error}", error = why))?;
    Ok(all.into_iter().map(|row| row.into_iter().map(Option::unwrap_or_default).collect()).collect())
}

pub fn folders(pc: &Pc, place: &Place) -> Result<Vec<PathBuf>, String> {
    let mut all = vec![];
    for row in rows(pc, place, "directory, configpath")? {
        let [folder, own] = &row[..] else { continue };
        if let Some(folder) = place_of(pc, folder) {
            all.push(folder);
        } else if is_name(own) {
            // nobody has written the folder down for one that was added by hand
            let file = place.config.join(format!("games/{own}.yml"));
            let now = yaml_in(&file).ok_or_else(|| unreadable(pc, &file))?;
            let one = |key: &str| now["game"][key].as_str().and_then(|path| place_of(pc, path));
            all.extend(one("working_dir").or_else(|| Some(one("exe")?.parent()?.to_path_buf())));
        }
    }
    Ok(all)
}

/// It knows the word for the newest version, and has what it needs to start that.
fn has_newest(pc: &Pc, place: &Place) -> bool {
    let config = place.config.parent().unwrap_or(&place.config);
    // Lutris counts the steps in which it has brought its own files up to date. This is the one that wrote the word into them.
    let steps = said_of_lutris(pc, &place.data, config, "migration_version").and_then(|n| n.parse::<u32>().ok());
    if steps.is_none_or(|n| n < 15) {
        return false;
    }
    let of_lutris = |key: &str| of_lutris(pc, &place.data, config, key);
    let mut places: Vec<PathBuf> = of_lutris("umu_path").into_iter().collect();
    places.push(of_lutris("runtime_dir").unwrap_or_else(|| place.data.join("runtime")).join("umu"));
    if place.boxed {
        let homes = [pc.home.join(".local/share/flatpak"), pc.path("/var/lib/flatpak")];
        places.extend(homes.map(|home| home.join("app/net.lutris.Lutris/current/active/files/share/umu")));
    } else {
        places.extend(["/usr/local/share/umu", "/usr/share/umu", "/opt/umu"].map(|path| pc.path(path)));
    }
    (!place.boxed && pc.have("umu-run")) || places.iter().any(|folder| ["umu-run", "umu_run.py"].iter().any(|name| folder.join(name).is_file()))
}

pub fn games(pc: &Pc, place: &Place) -> Result<Vec<Game>, String> {
    let for_all = place.config.join("system.yml");
    let system = yaml_in(&for_all);
    let newest = has_newest(pc, place).then(|| json!(NEWEST));
    let mut runners: BTreeMap<String, (PathBuf, Option<Json>)> = BTreeMap::new();
    let mut all = vec![];
    for row in rows(pc, place, "id, name, slug, runner, configpath")? {
        let [key, name, slug, kind, own] = &row[..] else { continue };
        if !is_name(own) || !is_name(kind) {
            continue;
        }
        let of_kind = runners.entry(kind.clone()).or_insert_with(|| {
            let file = place.config.join(format!("runners/{kind}.yml"));
            (file.clone(), yaml_in(&file))
        });
        let file = place.config.join(format!("games/{own}.yml"));
        let now = yaml_in(&file);
        let unread = [(&file, &now), (&of_kind.0, &of_kind.1), (&for_all, &system)].into_iter().find(|(_, said)| said.is_none());
        let unread = unread.map(|(file, _)| file.clone());
        let now = now.unwrap_or(Json::Null);
        let usual = |way: &[&str]| [&of_kind.1, &system].into_iter().flatten().find_map(|all| yaml::at(all, way));
        let mut parts = BTreeMap::new();
        if kind == "wine" {
            parts.insert(Part::Tool, setting(&["wine", "version"], &now, usual(&["wine", "version"]).or(newest.as_ref())));
        }
        if kind == "wine" || kind == "linux" {
            parts.insert(Part::Options, setting(&["game", "args"], &now, None));
        }
        // these add up
        let variables = [&system, &of_kind.1].into_iter().flatten().filter_map(|all| yaml::at(all, &["system", "env"])?.as_object());
        let variables: Map<String, Json> = variables.flatten().map(|(name, value)| (name.clone(), value.clone())).collect();
        let variables = Some(Json::Object(variables)).filter(|all| all.as_object().is_some_and(|all| !all.is_empty()));
        parts.insert(Part::Variables, setting(&["system", "env"], &now, variables.as_ref()));
        for (part, way) in [(Part::Front, "prefix_command"), (Part::MangoHud, "mangohud"), (Part::GameMode, "gamemode")] {
            // where it is installed, Lutris turns it on if nobody says anything else
            let on = json!(true);
            let by_itself = (part == Part::GameMode && !place.boxed && pc.have("gamemoderun")).then_some(&on);
            parts.insert(part, setting(&["system", way], &now, usual(&["system", way]).or(by_itself)));
        }
        let icon = |folder: &Path| folder.join(format!("icons/hicolor/128x128/apps/lutris_{slug}.png"));
        let text = |way: &[&str]| yaml::at(&now, way).and_then(Json::as_str).and_then(|path| place_of(pc, path));
        let windows = || text(&["game", "prefix"]).or_else(|| around(&text(&["game", "exe"])?));
        all.push(Game {
            name: named(name, slug),
            icon: if is_name(slug) { first_file(place.data.parent().map(icon)) } else { String::new() },
            of: runner(kind),
            size: 0,
            windows: (kind == "wine").then(windows).flatten(),
            file,
            parts,
            beside: BTreeMap::new(),
            unread,
            key: key.clone(),
        });
    }
    Ok(all)
}

/// The Windows data that a program is in, or beside. Lutris takes these if it knows no other ones.
fn around(program: &Path) -> Option<PathBuf> {
    let near = |up: &Path| [up.to_path_buf(), up.join("prefix"), up.join("pfx")].into_iter().find(|one| one.join("drive_c").is_dir());
    program.ancestors().skip(1).find_map(near)
}

/// The folder with its versions of Wine and Proton.
fn runners(pc: &Pc, place: &Place) -> PathBuf {
    let config = place.config.parent().unwrap_or(&place.config);
    of_lutris(pc, &place.data, config, "runner_dir").unwrap_or_else(|| place.data.join("runners"))
}

/// What starts this game when this version is chosen for it.
pub(super) fn engine(pc: &Pc, place: &Place, game: &Game, version: &str) -> Engine {
    let there = |path: PathBuf| path.is_file().then_some(Engine::Wine(path));
    let found = match version {
        // in its sandbox there is another system
        _ if place.boxed && (version == SYSTEM || version.starts_with("winehq-") || version.starts_with("System ")) => None,
        SYSTEM => Some(Engine::System),
        NEWEST => Some(Engine::Proton),
        "custom" => {
            let files = [game.file.clone(), place.config.join("runners/wine.yml")];
            let named = files.iter().find_map(|file| yaml_of(file)["wine"]["custom_wine_path"].as_str().and_then(|path| place_of(pc, path)));
            named.and_then(there)
        }
        "winehq-devel" => there(pc.path("/opt/wine-devel/bin/wine")),
        "winehq-staging" => there(pc.path("/opt/wine-staging/bin/wine")),
        "wine-development" => there(pc.path("/usr/lib/wine-development/wine")),
        _ => match version.strip_prefix("System ").filter(|name| is_name(name)) {
            Some(name) => there(pc.path(format!("/usr/lib/{name}/bin/wine"))),
            None if !is_name(version) => None,
            None => {
                let own = |name: &str| ["proton", "wine"].map(|kind| runners(pc, place).join(kind).join(name));
                let of_steam = || of_steam(pc, place).into_iter().filter(|(name, _)| name == version).map(|(_, folder)| folder);
                let in_own = |name: &str| own(name).iter().find_map(|folder| in_version(folder));
                // it knows its own ones also without the kind of processor at the end
                let whole = || in_own(&format!("{version}-{}", std::env::consts::ARCH));
                in_own(version).or_else(|| of_steam().find_map(|folder| in_version(&folder))).or_else(whole)
            }
        },
    };
    found.unwrap_or_else(|| Engine::Unknown(version.into()))
}

/// Nothing that could lead to another folder.
fn is_name(text: &str) -> bool {
    !text.is_empty() && !text.contains('/') && text != "." && text != ".."
}

pub fn tools(pc: &Pc, place: &Place) -> Vec<Tool> {
    let runners = runners(pc, place);
    let own = ["proton", "wine"].into_iter().flat_map(|kind| versions(&runners.join(kind), "proton"));
    let all = single(own.chain(of_steam(pc, place)).chain(versions(&runners.join("wine"), "bin/wine")).collect());
    let newest = || Tool { name: tr!("the latest GE-Proton"), value: json!(NEWEST), in_runtime: false };
    let mut found: Vec<Tool> = has_newest(pc, place).then(newest).into_iter().collect();
    found.extend(all.into_iter().map(|(name, _)| Tool { value: json!(name), name, in_runtime: false }));
    if !place.boxed && pc.have("wine") {
        found.push(Tool { name: SYSTEM.into(), value: json!(SYSTEM), in_runtime: false });
    }
    found
}
