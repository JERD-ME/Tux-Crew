// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Bottles: each bottle is a folder with a Windows of its own, and a file with YAML in it. That one has the programs that somebody has added to the
//! bottle. A version of Wine always counts for the whole bottle.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value as Json, json};

use super::engine::{Engine, in_version};
use super::{Game, Part, Place, Tool, named, of_steam, setting, yaml_of};
use crate::files::real_path;
use crate::pc::{Pc, in_folder};
use crate::steam::library::{self, numbers};
use crate::yaml;

fn folders(pc: &Pc, place: &Place) -> Vec<PathBuf> {
    let other = yaml_of(&place.data.join("data.yml"))["custom_bottles_path"].as_str().map(|path| pc.path(path));
    let mut all = in_folder(&place.data.join("bottles"));
    all.extend(other.into_iter().flat_map(|folder| in_folder(&folder)));
    // some only say here where they are
    let there = |folder: PathBuf| match yaml_of(&folder.join("placeholder.yml"))["Path"].as_str() {
        Some(path) if path.starts_with('/') => pc.path(path),
        _ => folder,
    };
    let mut seen = std::collections::BTreeSet::new();
    all.into_iter().map(there).filter(|folder| folder.join("bottle.yml").is_file() && seen.insert(real_path(folder))).collect()
}

/// Bottles finds a runtime of Steam. It starts versions of Proton in there, and nothing else.
fn has_runtime(pc: &Pc) -> bool {
    let files = ["4", "sniper", "soldier"].map(|name| format!("steamapps/common/SteamLinuxRuntime_{name}/_v2-entry-point"));
    let files: Vec<String> = files.into_iter().chain(["ubuntu12_32/steam-runtime/run.sh".into()]).collect();
    library::places(pc).iter().any(|steam| files.iter().any(|file| steam.home.join(file).exists()))
}

pub fn games(pc: &Pc, place: &Place) -> Result<Vec<Game>, String> {
    let mut all = vec![];
    for folder in folders(pc, place) {
        let file = folder.join("bottle.yml");
        let now = yaml_of(&file);
        let own = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let bottle = named(now["Name"].as_str().unwrap_or_default(), &own);
        for (id, program) in now["External_Programs"].as_object().into_iter().flatten() {
            if program["removed"] == json!(true) || !program.is_object() {
                continue;
            }
            let mut parts = BTreeMap::from([
                (Part::Tool, setting(&["Runner"], &now, None)),
                (Part::Options, setting(&["External_Programs", id, "arguments"], &now, None)),
            ]);
            for (part, key) in [(Part::MangoHud, "mangohud"), (Part::GameMode, "gamemode")] {
                // a program can have its own answer to that
                let of_program = ["External_Programs", id, key];
                let way: &[&str] = if yaml::at(&now, &of_program).is_some_and(Json::is_boolean) { &of_program } else { &["Parameters", key] };
                parts.insert(part, setting(way, &now, Some(&json!(false))));
            }
            let beside = BTreeMap::from([
                (Part::Tool, setting(&["Parameters", "use_steam_runtime"], &now, None)),
                (Part::Options, setting(&["External_Programs", id, "arguments_enabled"], &now, None)),
            ]);
            all.push(Game {
                key: format!("{own}/{id}"),
                name: named(program["name"].as_str().unwrap_or_default(), program["executable"].as_str().unwrap_or(id)),
                icon: String::new(),
                of: bottle.clone(),
                size: 0,
                windows: Some(folder.clone()),
                file: file.clone(),
                parts,
                beside,
                unread: None,
            });
        }
    }
    Ok(all)
}

/// What starts the programs of a bottle with this version.
pub(super) fn engine(pc: &Pc, place: &Place, runner: &str) -> Engine {
    // in its sandbox there is another system
    if runner.starts_with("sys-wine") && !place.boxed {
        return Engine::System;
    }
    let is_name = !runner.is_empty() && !runner.contains('/') && !runner.starts_with('.');
    let own = || in_version(&place.data.join("runners").join(runner));
    let of_steam = || in_steam(pc, place).into_iter().find(|(name, _)| name == runner).map(|_| Engine::Proton);
    is_name.then(|| own().or_else(of_steam)).flatten().unwrap_or_else(|| Engine::Unknown(runner.into()))
}

/// The versions of Proton that somebody has added to Steam. Bottles takes these, too.
fn in_steam(pc: &Pc, place: &Place) -> Vec<(String, PathBuf)> {
    let added = |folder: &PathBuf| folder.parent().is_some_and(|up| up.ends_with("compatibilitytools.d"));
    of_steam(pc, place).into_iter().filter(|(_, folder)| added(folder)).collect()
}

pub fn tools(pc: &Pc, place: &Place) -> Vec<Tool> {
    let runtime = has_runtime(pc);
    let is_one = |folder: &PathBuf| in_version(folder).is_some();
    let name = |folder: PathBuf| folder.file_name()?.to_str().map(String::from);
    let mut all: Vec<String> = in_folder(&place.data.join("runners")).into_iter().filter(is_one).filter_map(name).collect();
    let more: Vec<String> = in_steam(pc, place).into_iter().map(|(name, _)| name).filter(|name| !all.contains(name)).collect();
    all.extend(more);
    all.sort_by_key(|name| std::cmp::Reverse((numbers(name), name.clone())));
    all.into_iter().map(|name| Tool { value: json!(name), in_runtime: runtime && engine(pc, place, &name) == Engine::Proton, name }).collect()
}
