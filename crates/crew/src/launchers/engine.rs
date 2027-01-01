// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Which Wine the data of a game belong to. Each version brings them up to its own state when it starts, and a step back can fail. So nothing but the
//! version that the launcher uses may work on them, and nothing at all where that is Proton, which only its launcher can start in the right way.

use std::path::{Path, PathBuf};

use serde_json::Value as Json;

use super::{Game, Part, Shelf, bottles, lutris, places, text, unreadable, yaml_in};
use crate::files::real_path;
use crate::gametools::User;
use crate::pc::Pc;
use crate::steam::library::numbers;
use crate::text::printable;
use crate::tr;

/// What starts the Windows programs.
#[derive(Debug, Clone, PartialEq)]
pub enum Engine {
    /// The Wine of the system.
    System,
    /// Another one: its program.
    Wine(PathBuf),
    /// This is chosen, but it isn't here, or nobody knows what it is.
    Unknown(String),
    Proton,
}

/// One of the launchers has these data.
#[derive(Debug, Clone, PartialEq)]
pub struct Owner {
    pub user: User,
    pub engine: Engine,
}

impl Owner {
    /// Why nothing else may work on these data, and what can be done.
    pub fn refusal(&self) -> Option<String> {
        let program = self.user.program();
        let why = match &self.engine {
            Engine::Proton => {
                tr!("{program} runs this with a version of Proton. Any other Wine could damage its data, so nothing is done there.", program)
            }
            Engine::Unknown(tool) if tool.is_empty() => tr!(
                "It isn't known which version of Wine {program} runs this with. Another one could damage its data, so nothing is done there. Choose a version for it in {program} first.",
                program
            ),
            Engine::Unknown(tool) => tr!(
                "{program} runs this with {tool}, and that isn't here. Another version of Wine could damage its data, so nothing is done there. Choose a version that is here first.",
                program,
                tool = printable(tool, 100)
            ),
            _ => return None,
        };
        let how = match self.user {
            User::Bottles => tr!("Bottles installs such components itself, on the page “Dependencies” of the bottle."),
            _ => tr!("{program} can start Winetricks itself for this game.", program),
        };
        Some(format!("{why} {how}"))
    }
}

/// A folder with a version: a script `proton` in it, or the program itself.
pub(super) fn in_version(folder: &Path) -> Option<Engine> {
    if folder.join("proton").is_file() {
        return Some(Engine::Proton);
    }
    ["bin/wine", "bin/wine64"].iter().map(|name| folder.join(name)).find(|file| file.is_file()).map(Engine::Wine)
}

/// What Heroic writes down for a version.
fn of_heroic(pc: &Pc, value: &Json) -> Engine {
    let (kind, name) = (text(&value["type"]), text(&value["name"]));
    let program = pc.path(text(&value["bin"]));
    let is_systems = || pc.which("wine").is_some_and(|wine| real_path(&wine) == real_path(&program));
    match &kind[..] {
        "proton" => Engine::Proton,
        "wine" if is_systems() => Engine::System,
        "wine" if program.is_file() => Engine::Wine(program),
        _ => Engine::Unknown(name),
    }
}

fn of_game(pc: &Pc, shelf: &Shelf, game: &Game) -> Engine {
    let value = shelf.now(game, Part::Tool).cloned().unwrap_or(Json::Null);
    match shelf.place.user {
        User::Heroic => of_heroic(pc, &value),
        User::Lutris => lutris::engine(pc, &shelf.place, game, &text(&value)),
        _ => bottles::engine(pc, &shelf.place, &text(&value)),
    }
}

/// Which launcher has the data in this folder. None: none of them has. Err: a file of theirs can't be read, so nobody knows.
pub fn owner(pc: &Pc, folder: &Path) -> Result<Option<Owner>, String> {
    let real = real_path(folder);
    let mut all = vec![];
    let file = folder.join("bottle.yml");
    let bottle = yaml_in(&file).ok_or_else(|| unreadable(pc, &file))?;
    let runner = (!bottle.is_null()).then(|| text(&bottle["Runner"]));
    let places = places(pc);
    // a bottle can also have no programs, or be somewhere else
    for place in places.iter().filter(|place| place.user == User::Bottles) {
        all.extend(runner.iter().map(|runner| Owner { user: place.user, engine: bottles::engine(pc, place, runner) }));
    }
    if all.is_empty() {
        all.extend(runner.map(|runner| Owner { user: User::Bottles, engine: Engine::Unknown(runner) }));
    }
    for place in places.iter().filter(|place| place.user != User::Bottles) {
        let shelf = super::look(pc, place)?;
        if let Some(file) = shelf.games.iter().filter(|game| game.parts.contains_key(&Part::Tool)).find_map(|game| game.unread.as_ref()) {
            return Err(unreadable(pc, file));
        }
        let ours = shelf.games.iter().filter(|game| game.windows.as_ref().is_some_and(|one| real_path(one) == real));
        all.extend(ours.map(|game| Owner { user: place.user, engine: of_game(pc, &shelf, game) }));
    }
    // two kinds of Bottles can be here, and only one of them has the version
    if all.iter().any(|one| one.user == User::Bottles && !matches!(one.engine, Engine::Unknown(_))) {
        all.retain(|one| one.user != User::Bottles || !matches!(one.engine, Engine::Unknown(_)));
    }
    // games can share a folder: then the most careful answer counts, and the newest version
    let rank = |one: &Owner| match &one.engine {
        Engine::System => (0, vec![]),
        Engine::Wine(program) => (1, numbers(&program.to_string_lossy())),
        Engine::Unknown(_) => (2, vec![]),
        Engine::Proton => (3, vec![]),
    };
    Ok(all.into_iter().max_by_key(rank))
}

/// The place of this launcher, for tests of one kind alone.
#[cfg(test)]
fn first(pc: &Pc, user: User) -> super::Place {
    places(pc).into_iter().find(|place| place.user == user).unwrap()
}

#[cfg(test)]
mod tests {
    use super::super::samples;
    use super::*;

    fn pc() -> (tempfile::TempDir, Pc) {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        (folder, pc)
    }

    fn engine(pc: &Pc, folder: &str) -> Option<Engine> {
        owner(pc, &pc.path(folder)).unwrap().map(|owner| owner.engine)
    }

    #[test]
    fn data_of_lutris() {
        let (_folder, pc) = pc();
        samples::lutris(&pc);
        let own = |rest: &str| format!("/home/alex/{}/{rest}", samples::LUTRIS);
        let of = |version: &str| {
            let version = if version.is_empty() { String::new() } else { format!("wine:\n  version: {version}\n") };
            pc.put(&own("games/red-lake-1.yml"), format!("game:\n  prefix: /home/alex/Games/lake\n{version}"));
            engine(&pc, "/home/alex/Games/lake")
        };
        assert_eq!(engine(&pc, "/home/alex/Games/other"), None);
        assert_eq!(of("wine-ge-8-26-x86_64"), Some(Engine::Wine(pc.path(own("runners/wine/wine-ge-8-26-x86_64/bin/wine")))));
        assert_eq!((of(""), of("ge-proton"), of("system")), (Some(Engine::Proton), Some(Engine::Proton), Some(Engine::System)));
        // Lutris has its own ones with the kind of processor at the end
        let whole = format!("runners/wine/own-9-{}/bin/wine", std::env::consts::ARCH);
        pc.put(&own(&whole), "x");
        assert_eq!(of("own-9"), Some(Engine::Wine(pc.path(own(&whole)))));
        // the home folder in short
        pc.put(&own("games/red-lake-1.yml"), "game:\n  prefix: ~/Games/sea\nwine:\n  version: system\n");
        assert_eq!(engine(&pc, "/home/alex/Games/sea"), Some(Engine::System));
        // an older one decides by itself
        let conf = pc.read(own("lutris.conf")).unwrap();
        pc.put(&own("lutris.conf"), "");
        assert_eq!(of(""), Some(Engine::Unknown(String::new())));
        pc.put(&own("lutris.conf"), conf);
        assert_eq!(of("wine-9-gone"), Some(Engine::Unknown("wine-9-gone".into())));
        pc.put(&own("runners/proton/GE-Proton10-4/proton"), "x");
        pc.put(&own("runners/wine/wine-old-proton/proton"), "x");
        assert_eq!((of("GE-Proton10-4"), of("wine-old-proton")), (Some(Engine::Proton), Some(Engine::Proton)));
        // those that a system has beside its own
        assert_eq!(of("winehq-staging"), Some(Engine::Unknown("winehq-staging".into())));
        let staging = pc.put("/opt/wine-staging/bin/wine", "x");
        let kept = pc.put("/usr/lib/wine-9.0/bin/wine", "x");
        assert_eq!((of("winehq-staging"), of("System wine-9.0")), (Some(Engine::Wine(staging)), Some(Engine::Wine(kept))));
        let own_one = pc.put("/home/alex/bin/mywine", "x");
        assert_eq!(of("custom\n  custom_wine_path: /home/alex/bin/mywine"), Some(Engine::Wine(own_one)));
        // the folder isn't written down, but the program is in it
        std::fs::create_dir_all(pc.path("/home/alex/Games/lake/drive_c")).unwrap();
        pc.put(&own("games/red-lake-1.yml"), "game:\n  exe: /home/alex/Games/lake/drive_c/lake/lake.exe\n");
        assert_eq!(engine(&pc, "/home/alex/Games/lake"), Some(Engine::Proton));
    }

    #[test]
    fn data_of_heroic() {
        let (_folder, pc) = pc();
        samples::heroic(&pc);
        assert_eq!(engine(&pc, "/home/alex/Games/Heroic/Prefixes/Quail"), Some(Engine::Proton));
        let usual = || engine(&pc, "/home/alex/Games/Heroic/Prefixes/default");
        assert_eq!(usual(), Some(Engine::Unknown("Wine Default - 11.0".into())), "there is no Wine here");
        let place = first(&pc, User::Heroic);
        let wine = |bin: &str| {
            let value = serde_json::json!({"defaultSettings": {"winePrefix": "~/Games/Heroic/Prefixes/default", "wineVersion": {"bin": bin, "name": "W", "type": "wine"}}});
            std::fs::write(place.config.join("config.json"), value.to_string()).unwrap();
        };
        wine(&format!("/home/alex/{}/tools/wine/Wine-GE-8-26/bin/wine", samples::HEROIC));
        assert_eq!(usual(), Some(Engine::Wine(place.config.join("tools/wine/Wine-GE-8-26/bin/wine"))));
        let program = pc.put("/usr/bin/wine", "x");
        std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let with = pc.clone().looking_in(&[pc.path("/usr/bin")]);
        wine("/usr/bin/wine");
        assert_eq!(engine(&with, "/home/alex/Games/Heroic/Prefixes/default"), Some(Engine::System));
    }

    #[test]
    fn data_of_bottles() {
        let (_folder, pc) = pc();
        samples::bottles(&pc);
        let bottle = format!("/home/alex/{}/bottles/Empty", samples::BOTTLES);
        let of = |runner: &str| {
            pc.put(&format!("{bottle}/bottle.yml"), format!("Name: Empty\nRunner: {runner}\nExternal_Programs: {{}}\n"));
            engine(&pc, &bottle)
        };
        let place = first(&pc, User::Bottles);
        assert_eq!(of("soda-9.0-1"), Some(Engine::Wine(place.data.join("runners/soda-9.0-1/bin/wine"))));
        // the Wine of the system in its sandbox isn't that of this one
        assert_eq!((of("GE-Proton10-4"), of("sys-wine-11.0")), (Some(Engine::Proton), Some(Engine::Unknown("sys-wine-11.0".into()))));
        assert_eq!(of("../../x"), Some(Engine::Unknown("../../x".into())));
        // two kinds of Bottles, and only this one has the version
        pc.put("/home/alex/.local/share/bottles/data.yml", "x: 1\n");
        assert_eq!((places(&pc).len(), of("GE-Proton10-4")), (2, Some(Engine::Proton)));
        assert_eq!(of("sys-wine-11.0"), Some(Engine::System));
        // one that somebody has added to Steam
        crate::steam::samples::furnish(&pc);
        assert_eq!(of("GE-Proton10-77"), Some(Engine::Unknown("GE-Proton10-77".into())));
        pc.put(&format!("{}/compatibilitytools.d/GE-Proton10-77/proton", crate::steam::samples::HOME), "x");
        assert_eq!(of("GE-Proton10-77"), Some(Engine::Proton));
    }

    /// What can't be read isn't the same as no answer: then the Wine of the system would work on them.
    #[test]
    fn a_file_that_says_nothing() {
        let (_folder, pc) = pc();
        let of = |folder: &str| owner(&pc, &pc.path(folder));
        assert_eq!(of("/home/alex/.wine"), Ok(None));
        samples::lutris(&pc);
        assert_eq!(of("/home/alex/.wine"), Ok(None));
        pc.put(&format!("/home/alex/{}/games/red-lake-1.yml", samples::LUTRIS), "game:\n  prefix: /a\n  prefix: /b\n");
        assert!(of("/home/alex/.wine").unwrap_err().ends_with("games/red-lake-1.yml can't be read."));
        pc.put(&format!("/home/alex/{}/pga.db", samples::LUTRIS), "no database");
        assert!(of("/home/alex/.wine").unwrap_err().starts_with("The list of games of Lutris can't be read"));
        samples::lutris(&pc);
        samples::heroic(&pc);
        pc.put(&format!("/home/alex/{}/GamesConfig/side1.json", samples::HEROIC), "{\"side1\"");
        assert!(of("/home/alex/.wine").unwrap_err().ends_with("GamesConfig/side1.json can't be read."));
        samples::heroic(&pc);
        std::fs::remove_file(pc.path(format!("/home/alex/{}/GamesConfig/side1.json", samples::HEROIC))).unwrap();
        // a bottle on a drive from another PC, without Bottles here
        pc.put("/mnt/x/Games/bottle.yml", "Name: Games\nRunner: soda-9\n");
        assert_eq!(of("/mnt/x/Games"), Ok(Some(Owner { user: User::Bottles, engine: Engine::Unknown("soda-9".into()) })));
        pc.put("/mnt/x/Games/bottle.yml", "Name: Games\n");
        assert!(of("/mnt/x/Games").unwrap().unwrap().refusal().unwrap().starts_with("It isn't known which version of Wine Bottles runs this with."));
        pc.put("/mnt/x/Games/bottle.yml", "Name: [");
        assert!(of("/mnt/x/Games").is_err());
    }

    #[test]
    fn why_not() {
        let said = |user, engine| Owner { user, engine }.refusal();
        assert_eq!(said(User::Lutris, Engine::Wine("/x".into())), None);
        let of_bottles = said(User::Bottles, Engine::Proton).unwrap();
        assert!(of_bottles.starts_with("Bottles runs this with a version of Proton.") && of_bottles.contains("“Dependencies”"), "{of_bottles}");
        assert!(said(User::Heroic, Engine::Unknown("soda".into())).unwrap().contains("runs this with soda, and that isn't here."));
    }

    #[test]
    fn games_that_share_their_data() {
        let (_folder, pc) = pc();
        samples::heroic(&pc);
        let settings = |id: &str, version: serde_json::Value| {
            let game = serde_json::json!({id: {"winePrefix": "/home/alex/both", "wineVersion": version}});
            pc.put(&format!("/home/alex/{}/GamesConfig/{id}.json", samples::HEROIC), game.to_string());
        };
        let wine = pc.put("/home/alex/w/bin/wine", "x");
        settings("side1", serde_json::json!({"bin": "/home/alex/w/bin/wine", "name": "W", "type": "wine"}));
        assert_eq!(engine(&pc, "/home/alex/both"), Some(Engine::Wine(wine)));
        settings("Quail", serde_json::json!({"bin": "/x/proton", "name": "P", "type": "proton"}));
        assert_eq!(engine(&pc, "/home/alex/both"), Some(Engine::Proton));
    }
}
