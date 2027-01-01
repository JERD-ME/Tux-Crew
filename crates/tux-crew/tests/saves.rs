// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The views Game saves and Leftover game data of the page Gaming, with a made-up Steam.

mod common;

use common::{Rig, alive, rig, rig_with};
use crew::saves;
use crew::steam::samples::{HOME, furnish};

const BIG: &str = "/mnt/big disk/steamapps";
const NEON: &str = "compatdata/1091500/pfx/drive_c/users/steamuser/Saved Games/Neon/one.sav";
const OLD: &str = "compatdata/77/pfx/drive_c/users/steamuser/AppData/LocalLow/Old Inc/Old Game/slot1.dat";

fn page(part: &'static str, wide: f32, high: f32) -> Rig {
    let mut rig = rig_with(
        |pc| {
            alive(&pc);
            furnish(&pc);
            for (file, size) in [(NEON, 30_000), (OLD, 9000), ("compatdata/78/pfx/drive_c/windows/a.dll", 900_000), ("shadercache/77/a", 2_000_000)] {
                pc.put(&format!("{BIG}/{file}"), "x".repeat(size));
            }
            std::fs::create_dir_all(pc.home.join("Copies")).unwrap();
            pc
        },
        wide,
        high,
    );
    rig.app().go_to(part);
    rig.until("it has looked", |app| app.bridge.free());
    rig.frames(3);
    rig
}

fn with_place(rig: &mut Rig) {
    saves::set_place(&rig.pc, &rig.pc.home.join("Copies")).unwrap();
    rig.press("Rescan");
    rig.until_sees("The copies are in");
}

#[test]
fn only_with_steam() {
    let parts = rig().app().all_parts();
    assert!(!parts.contains(&"GAME SAVES") && !parts.contains(&"LEFTOVER GAME DATA"));
    assert!(page("GAMING", 1120.0, 800.0).app().all_parts().contains(&"GAME SAVES"));
}

#[test]
fn saves_are_copied_and_come_back() {
    let mut rig = page("GAME SAVES", 1120.0, 800.0);
    rig.until_sees("Choose a folder for the copies first");
    assert!(rig.sees("Nothing was found for: Arena, Hats."), "{:?}", rig.lines());
    assert!(!rig.buttons().iter().any(|name| name == "Back up all…"));
    rig.choose("Neon Town");
    rig.press("Back up now…");
    rig.until_sees("Choose a folder for the copies first");
    assert!(rig.sees("so a copy here can be the only one"));
    with_place(&mut rig);
    rig.picture("saves");
    rig.press("Back up all…");
    rig.asks("Back up your game saves?");
    assert!(rig.output().contains("The saves of 2 games have changed or have no copy yet"), "{}", rig.output());
    rig.answer("y");
    rig.idle();
    assert!(
        rig.output().contains("the saves of 2 games were copied") || rig.output().contains("The saves of 2 games were copied"),
        "{}",
        rig.output()
    );
    rig.until_gone("Back up all…");
    // lost, and brought back
    let save = rig.pc.path(format!("{BIG}/{NEON}"));
    std::fs::remove_file(&save).unwrap();
    rig.choose("Neon Town");
    rig.press("Show the files");
    rig.idle();
    rig.press("Bring saves back…");
    rig.until_sees("As they were on");
    rig.press("Go on");
    rig.asks("Bring the saves of Neon Town back?");
    rig.answer("y");
    rig.idle();
    assert!(save.exists() && rig.output().contains("1 file is back as it was on"), "{}", rig.output());
    assert!(rig.pc.path(format!("{HOME}/steamapps/appmanifest_440.acf")).exists());
}

/// Steam was a Flatpak before, and its data are still there, but nothing of the game.
#[test]
fn copies_of_a_steam_that_was_there_before() {
    let mut rig = page("GAME SAVES", 1120.0, 800.0);
    let (own, away) = (rig.pc.path(HOME), rig.pc.path("/away"));
    let flatpak = rig.pc.home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps");
    std::fs::create_dir_all(flatpak.join("compatdata/1091500/pfx/drive_c/users/steamuser/Saved Games/Neon")).unwrap();
    std::fs::write(flatpak.join("compatdata/1091500/pfx/drive_c/users/steamuser/Saved Games/Neon/one.sav"), "level 5").unwrap();
    std::fs::write(flatpak.join("appmanifest_1091500.acf"), "\"AppState\"\n{\n\t\"name\"\t\t\"Neon Town\"\n}\n").unwrap();
    std::fs::rename(&own, &away).unwrap();
    saves::set_place(&rig.pc, &rig.pc.home.join("Copies")).unwrap();
    let mut said = vec![];
    saves::back_up(&rig.pc, &saves::place(&rig.pc).unwrap(), "1091500", &mut said, &crew::pc::Stopper::default());
    assert!(said.iter().any(|line| line.starts_with("Neon Town: 1 file")), "{said:?}");
    std::fs::rename(&away, &own).unwrap();
    std::fs::remove_dir_all(flatpak.join("compatdata")).unwrap();
    std::fs::remove_file(flatpak.join("appmanifest_1091500.acf")).unwrap();
    rig.press("Rescan");
    rig.until_sees("The copies are in");
    let rows: Vec<String> = rig.lines().into_iter().filter(|line| line.starts_with("Neon Town")).collect();
    assert!(rows.len() == 2 && rows.iter().any(|row| row.ends_with("none")), "{rows:?}");
    rig.choose(rows.iter().find(|row| !row.ends_with("none")).unwrap());
    assert!(rig.sees("They can go into the one that is here."));
    assert!(rig.can_use("Bring saves back…"));
}

#[test]
fn leftover_data_says_first_where_saves_are() {
    let mut rig = page("LEFTOVER GAME DATA", 1120.0, 900.0);
    rig.press("Look for leftover data");
    rig.until_sees("1 game has saves or settings here that have no copy.");
    for text in ["Game 77: folder of Proton", "Game 78: folder of Proton", "Game 77: shader cache", "They have NO copy on the page Game saves."] {
        assert!(rig.sees(text), "{text}: {:?}", rig.buttons());
    }
    rig.picture("oldgames");
    // nothing is ticked, and no button ticks the folders of Proton together
    rig.press("Tick all: Shader caches");
    assert!(!rig.buttons().iter().any(|name| name.starts_with("Tick all: Folders")), "{:?}", rig.buttons());
    rig.press("Game 78: folder of Proton");
    rig.press("Delete…");
    rig.asks("Delete all of this?");
    assert!(!rig.output().contains("compatdata/77"), "{}", rig.output());
    rig.answer("y");
    rig.asks("Delete it for good?");
    rig.answer("y");
    rig.idle();
    let there = |name: &str| rig.pc.path(format!("{BIG}/{name}")).exists();
    assert!(there(OLD) && there(NEON) && !there("compatdata/78") && !there("shadercache/77"), "{}", rig.output());
    // the way to the copies
    rig.press("Back up game saves…");
    rig.until("the other view is there", |app| app.pages.in_view("GAMING") == "GAME SAVES");
    // a disk with games isn't there
    std::fs::rename(rig.pc.path("/mnt/big disk"), rig.pc.path("/mnt/away")).unwrap();
    rig.app().go_to("LEFTOVER GAME DATA");
    rig.until("nothing else runs", |app| app.bridge.free());
    rig.frames(3);
    rig.press("Rescan");
    rig.until_sees("Nothing is listed, because it isn't certain which games are installed");
    assert!(!rig.sees("Game 77: folder of Proton"));
}

#[test]
fn in_a_narrow_window() {
    for part in ["GAME SAVES", "LEFTOVER GAME DATA"] {
        let mut rig = page(part, 620.0, 1000.0);
        rig.frames(4);
        if part == "LEFTOVER GAME DATA" {
            rig.press("Look for leftover data");
        } else {
            with_place(&mut rig);
            rig.choose("Game 77");
        }
        rig.until("it has looked", |app| app.bridge.free());
        rig.frames(4);
        rig.picture(&format!("{}-low", part.to_lowercase().replace(' ', "-")));
    }
}
