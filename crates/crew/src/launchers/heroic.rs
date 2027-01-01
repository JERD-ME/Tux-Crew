// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Heroic: each shop has a list with all games that belong to the account, and another one with those that are installed. What a game starts with is in
//! a file of its own, and in the one for all where that has nothing.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value as Json, json};

use super::{Game, Part, Place, Tool, first_file, json_in, named, of_steam, place_of, setting, unreadable, versions};
use crate::pc::Pc;
use crate::yaml;

/// A shop: what it is called, the list with the names of its games, the key in there, and the list of those that are installed.
struct Shop {
    name: &'static str,
    games: &'static str,
    key: &'static str,
    installed: &'static str,
}

const SHOPS: [Shop; 7] = [
    Shop { name: "Epic", games: "store_cache/legendary_library.json", key: "library", installed: "legendaryConfig/legendary/installed.json" },
    Shop { name: "GOG", games: "store_cache/gog_library.json", key: "games", installed: "gog_store/installed.json" },
    Shop { name: "Amazon", games: "store_cache/nile_library.json", key: "library", installed: "nile_config/nile/installed.json" },
    Shop { name: "Zoom", games: "store_cache/zoom_library.json", key: "games", installed: "zoom_store/installed.json" },
    Shop { name: "itch.io", games: "store_cache/itchio_library.json", key: "library", installed: "" },
    Shop { name: "Humble Bundle", games: "store_cache/humble_bundle_library.json", key: "games", installed: "" },
    Shop { name: "", games: "sideload_apps/library.json", key: "games", installed: "" },
];

/// What the list of installed games says, by their ids. None: there is no such list.
fn installed(all: Json) -> Option<BTreeMap<String, Json>> {
    let id = |one: &Json| ["appName", "app_name", "id"].iter().find_map(|key| one[key].as_str()).map(String::from);
    let list = |all: &Vec<Json>| all.iter().filter_map(|one| Some((id(one)?, one.clone()))).collect();
    match all {
        Json::Array(all) => Some(list(&all)),
        Json::Object(all) => match all.get("installed").and_then(Json::as_array) {
            Some(all) => Some(list(all)),
            None => Some(all.into_iter().filter(|(_, one)| one.is_object()).collect()),
        },
        _ => None,
    }
}

/// One of its lists.
fn said(pc: &Pc, place: &Place, file: &str) -> Result<Json, String> {
    let file = place.config.join(file);
    json_in(&file).ok_or_else(|| unreadable(pc, &file))
}

pub fn folders(pc: &Pc, place: &Place) -> Result<Vec<PathBuf>, String> {
    let config = said(pc, place, "config.json")?;
    if config.is_null() {
        return Ok(vec![]); // it was never opened
    }
    let own = config["defaultSettings"]["defaultInstallPath"].as_str().and_then(|path| place_of(pc, path));
    let own = own.unwrap_or_else(|| pc.home.join("Games/Heroic"));
    let mut all = vec![];
    for shop in SHOPS {
        if shop.installed.is_empty() {
            // those that somebody has added by hand only have their program
            let games = said(pc, place, shop.games)?;
            let programs = games[shop.key].as_array().into_iter().flatten().filter_map(|game| game["install"]["executable"].as_str());
            all.extend(programs.filter_map(|path| Some(place_of(pc, path)?.parent()?.to_path_buf())));
            continue;
        }
        let games = installed(said(pc, place, shop.installed)?).unwrap_or_default();
        all.extend(games.values().filter_map(|one| place_of(pc, ["install_path", "path"].iter().find_map(|key| one[key].as_str())?)));
    }
    // the copies of saves that it makes, and the Windows data
    all.extend([own.join("Saves_Backup"), own.join("Prefixes"), own]);
    Ok(all)
}

pub fn games(pc: &Pc, place: &Place) -> Result<Vec<Game>, String> {
    let usual = said(pc, place, "config.json")?["defaultSettings"].clone();
    let mut all = vec![];
    for shop in SHOPS {
        let games = said(pc, place, shop.games)?;
        let there = if shop.installed.is_empty() { None } else { installed(said(pc, place, shop.installed)?) };
        for game in games[shop.key].as_array().into_iter().flatten() {
            let Some(id) = game["app_name"].as_str().filter(|id| !id.is_empty() && !id.contains('/') && !id.starts_with('.')) else { continue };
            let entry = match &there {
                Some(there) => match there.get(id) {
                    Some(entry) => entry,
                    None => continue,
                },
                None if game["is_installed"] == json!(true) => &game["install"],
                None => continue,
            };
            // an add-on for a game is in this list, too
            if entry["is_dlc"] == json!(true) || game["install"]["is_dlc"] == json!(true) {
                continue;
            }
            all.push(one(pc, place, shop.name, id, game, entry, &usual));
        }
    }
    Ok(all)
}

fn one(pc: &Pc, place: &Place, shop: &str, id: &str, game: &Json, entry: &Json, usual: &Json) -> Game {
    let system = [&entry["platform"], &game["install"]["platform"]].into_iter().find_map(Json::as_str).unwrap_or_default().to_lowercase();
    let native = system == "linux" || system == "browser";
    let file = place.config.join(format!("GamesConfig/{id}.json"));
    let now = json_in(&file);
    let unread = now.is_none().then(|| file.clone());
    let now = now.unwrap_or(Json::Null);
    let mut parts = BTreeMap::new();
    let keys = [
        (Part::Tool, "wineVersion"),
        (Part::Options, "launcherArgs"),
        (Part::Variables, "enviromentOptions"),
        (Part::Front, "wrapperOptions"),
        (Part::MangoHud, "showMangohud"),
        (Part::GameMode, "useGameMode"),
    ];
    for (part, key) in keys.into_iter().filter(|(part, _)| system != "browser" && (*part != Part::Tool || !native)) {
        parts.insert(part, setting(&[id, key], &now, yaml::at(usual, &[key])));
    }
    let word = |key: &str| now[id][key].as_str().or_else(|| usual[key].as_str());
    let windows = word("winePrefix").filter(|_| !native).and_then(|path| place_of(pc, path));
    let picture = |kind: &str| place.config.join(format!("icons/{id}.{kind}"));
    Game {
        key: id.into(),
        name: named(game["title"].as_str().unwrap_or_default(), id),
        icon: first_file(["png", "jpg", "svg"].map(picture)),
        of: shop.into(),
        size: ["install_size", "size", "install_size_bytes"].iter().find_map(|key| entry[key].as_u64()).unwrap_or_default(),
        windows,
        file,
        parts,
        beside: BTreeMap::new(),
        unread,
    }
}

/// How Heroic writes a version down.
fn tool(name: String, program: &Path, kind: &str) -> Tool {
    let mut value = json!({"bin": program.to_string_lossy(), "name": name, "type": kind});
    if kind == "wine" {
        let folder = program.parent().unwrap_or(program);
        let beside = |other: &str| folder.join("..").join(other).is_dir().then(|| folder.parent().unwrap_or(folder).join(other));
        for (key, path) in
            [("lib32", beside("lib")), ("lib", beside("lib64")), ("wineserver", Some(folder.join("wineserver")).filter(|file| file.exists()))]
        {
            value[key] = json!(path.map(|path| path.to_string_lossy().into_owned()).unwrap_or_default());
        }
    }
    Tool { name, value, in_runtime: false }
}

pub fn tools(pc: &Pc, place: &Place) -> Vec<Tool> {
    let mut seen = std::collections::BTreeSet::new();
    let proton = versions(&place.config.join("tools/proton"), "proton").into_iter().chain(of_steam(pc, place));
    let mut all: Vec<Tool> =
        proton.filter(|(name, _)| seen.insert(name.clone())).map(|(name, folder)| tool(name, &folder.join("proton"), "proton")).collect();
    let wine = versions(&place.config.join("tools/wine"), "bin/wine");
    all.extend(wine.into_iter().filter(|(name, _)| seen.insert(name.clone())).map(|(name, folder)| tool(name, &folder.join("bin/wine"), "wine")));
    if let Some(program) = (!place.boxed).then(|| pc.which("wine")).flatten() {
        // it finds its own parts by itself
        let mut value = json!({"bin": program.to_string_lossy(), "name": "Wine", "type": "wine"});
        let server = program.with_file_name("wineserver");
        if server.exists() {
            value["wineserver"] = json!(server.to_string_lossy());
        }
        all.push(Tool { name: "Wine".into(), value, in_runtime: false });
    }
    all
}
