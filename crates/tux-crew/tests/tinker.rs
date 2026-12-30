// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view SteamTinkerLaunch of the page Gaming, with a made-up Steam and a program that does what the real one does with its files.

mod common;

use std::sync::{Arc, Mutex};

use common::{Rig, alive, rig, rig_with};
use crew::pc::Pc;
use crew::steam::samples::furnish;
use crew::steam::tinker::samples::{on_the_list, settled, tinker, with_yad};

type Asked = Arc<Mutex<Vec<String>>>;

fn page_with(deaf: &'static str, more: impl FnOnce(&Pc)) -> (Rig, Asked) {
    let mut heard = Asked::default();
    let mut rig = rig_with(
        |pc| {
            alive(&pc);
            furnish(&pc);
            more(&pc);
            let (pc, asked) = tinker(pc, deaf);
            heard = asked;
            pc
        },
        1120.0,
        900.0,
    );
    rig.app().go_to("STEAMTINKERLAUNCH");
    rig.until_usable("Rescan");
    (rig, heard)
}

fn page() -> (Rig, Asked) {
    page_with("", |pc| {
        settled(pc);
        on_the_list(pc);
    })
}

fn yes(rig: &mut Rig, question: &str) {
    rig.asks(question);
    rig.answer("y");
    rig.idle();
    rig.until_usable("Rescan");
}

const GAMEMODE: &str = "Start it with GameMode (USEGAMEMODERUN)";
const ARGS: &str = "Options for the game (GAMEARGS)";

#[test]
fn only_with_steam() {
    let mut bare = rig();
    assert!(!bare.app().all_parts().contains(&"STEAMTINKERLAUNCH"));
    assert!(page().0.app().all_parts().contains(&"STEAMTINKERLAUNCH"));
}

#[test]
fn settings_for_a_game() {
    let (mut rig, asked) = page();
    rig.take("Settings for", "Neon Town");
    assert!(rig.sees("Neon Town starts without SteamTinkerLaunch") && !rig.can_use("Save…"));
    rig.press(GAMEMODE);
    rig.write(ARGS, "-novid");
    rig.take("Version of Proton (USEPROTON)", "proton-9.0-4");
    assert!(rig.sees("Not saved yet: GAMEARGS, USEGAMEMODERUN, USEPROTON"));
    // back to what it was is no change
    rig.press(GAMEMODE);
    assert!(rig.sees("Not saved yet: GAMEARGS, USEPROTON"));
    rig.press("Save…");
    yes(&mut rig, "Change 2 settings of SteamTinkerLaunch for Neon Town?");
    assert_eq!(*asked.lock().unwrap(), ["set USEPROTON 1091500 proton-9.0-4", "set GAMEARGS 1091500 -novid"]);
    assert!(rig.sees("What you change here is only written with") && !rig.can_use("Save…"));
    rig.take("Show", "What isn't as usual");
    assert!(rig.can_use(ARGS) && !rig.can_use(GAMEMODE));
    // another game has its own ones
    rig.take("Settings for", "Hats");
    assert!(rig.sees("All of them are as usual."));
}

#[test]
fn what_is_not_saved_can_be_given_up() {
    let (mut rig, asked) = page();
    rig.press(GAMEMODE);
    rig.press("Don't change them");
    assert!(!rig.can_use("Save…"));
    rig.write(ARGS, "a \"b\"");
    rig.press("Save…");
    rig.until_sees("can't store quotation marks");
    assert!(rig.sees("Not saved yet: GAMEARGS"));
    assert!(asked.lock().unwrap().is_empty());
}

#[test]
fn a_setting_that_it_did_not_take() {
    let (mut rig, _) = page_with("USEMANGOHUD", settled);
    rig.take("Settings for", "Neon Town");
    rig.press(GAMEMODE);
    rig.press("Show the numbers of MangoHud (USEMANGOHUD)");
    rig.press("Save…");
    yes(&mut rig, "Change 2 settings of SteamTinkerLaunch for Neon Town?");
    assert!(rig.output().contains("1 of 2 is changed. The output says why the rest isn't."), "{}", rig.output());
    assert!(rig.sees("Not saved yet: USEMANGOHUD"));
}

#[test]
fn all_settings_and_a_search() {
    let (mut rig, _) = page();
    rig.take("Show", "All of them");
    assert!(rig.sees("Delete the compatdata dirextory") && rig.sees("Wait X seconds before starting"));
    rig.write("Find a setting", "mangohud");
    assert!(rig.can_use("Show the numbers of MangoHud (USEMANGOHUD)") && !rig.can_use(GAMEMODE));
    rig.write("Find a setting", "zebra");
    assert!(rig.sees("Nothing in the list fits what you typed."));
}

#[test]
fn the_same_for_the_other_games() {
    let (mut rig, asked) = page_with("", |pc| {
        settled(pc);
        pc.put("/home/alex/.config/steamtinkerlaunch/gamecfgs/id/440.conf", crew::steam::tinker::samples::TEMPLATE);
    });
    rig.take("Settings for", "Neon Town");
    rig.press("The same for the 1 other game that has settings");
    rig.press(GAMEMODE);
    rig.press("Save…");
    yes(&mut rig, "Change 1 setting of SteamTinkerLaunch for Neon Town?");
    assert!(rig.output().contains("1 other game that SteamTinkerLaunch has settings for gets the same."));
    assert_eq!(*asked.lock().unwrap(), ["set USEGAMEMODERUN all 1"]);
}

#[test]
fn its_own_settings() {
    let (mut rig, asked) = page();
    rig.take("Settings for", "SteamTinkerLaunch itself, for all games");
    assert!(!rig.can_use("Show") && !rig.sees("SGDBAPIKEY"));
    rig.press("Enable the TrayIcon (USETRAYICON)");
    rig.press("Save…");
    yes(&mut rig, "Change 1 setting of SteamTinkerLaunch?");
    assert_eq!(*asked.lock().unwrap(), ["set USETRAYICON global 0"]);
}

#[test]
fn a_game_starts_with_it_and_without() {
    let (mut rig, asked) = page_with("", settled);
    rig.take("Settings for", "Neon Town");
    rig.press("Make Steam know it…");
    yes(&mut rig, "Put SteamTinkerLaunch on Steam's list of compatibility tools?");
    assert_eq!(*asked.lock().unwrap(), ["compat add"]);
    rig.press("Start it with it…");
    yes(&mut rig, "Change the compatibility tool of 1 game?");
    rig.until_sees("Neon Town starts with SteamTinkerLaunch.");
    rig.press("Start it without…");
    yes(&mut rig, "Change the compatibility tool of 1 game?");
    rig.until_sees("Neon Town starts without SteamTinkerLaunch");
    // this one has a version for Linux
    rig.take("Settings for", "Hats");
    rig.press("Start it with it…");
    yes(&mut rig, "Change the launch options of 1 game?");
    assert!(rig.output().contains("then: steamtinkerlaunch %command% -novid"));
    rig.until_sees("Hats starts with SteamTinkerLaunch.");
}

#[test]
fn its_windows() {
    let (mut rig, asked) = page();
    rig.take("Settings for", "Neon Town");
    rig.press("Its own menu");
    rig.idle();
    rig.until_usable("Vortex…");
    rig.press("Vortex…");
    yes(&mut rig, "Open Vortex?");
    assert!(rig.output().contains("downloads and installs it first"));
    rig.press("Mod Organizer 2…");
    yes(&mut rig, "Open Mod Organizer 2?");
    assert_eq!(*asked.lock().unwrap(), ["settings 1091500", "vortex start", "mo2 start"]);
}

#[test]
fn it_is_not_here_or_not_ready() {
    let mut rig = rig_with(
        |pc| {
            alive(&pc);
            furnish(&pc);
            pc
        },
        1120.0,
        900.0,
    );
    rig.app().go_to("STEAMTINKERLAUNCH");
    rig.until_usable("Get it…");
    rig.press("Get it…");
    rig.until_sees("SteamTinkerLaunch (for Steam)");
    assert_eq!(rig.app().pages.in_view("GAMING"), "GAMES");

    let (mut rig, asked) = page_with("", |_| {});
    assert!(!rig.can_use("Its own menu"));
    rig.press("Let it make them…");
    yes(&mut rig, "Let SteamTinkerLaunch make its settings?");
    assert_eq!(*asked.lock().unwrap(), ["--version"]);
    rig.until_usable("Its own menu");
}

#[test]
fn a_yad_that_is_too_old() {
    let mut rig = rig_with(
        |pc| {
            alive(&pc);
            furnish(&pc);
            settled(&pc);
            with_yad(pc, "", "0.40.0 (GTK+ 3.24.41)").0
        },
        1120.0,
        900.0,
    );
    rig.app().go_to("STEAMTINKERLAUNCH");
    rig.until_sees("needs yad 7.2 or newer for everything that it does, and here it is 0.40.0.");
    assert!(!rig.sees("Start it with it…"));
    if std::env::consts::ARCH == "x86_64" {
        rig.press("Let it download one…");
        yes(&mut rig, "Let SteamTinkerLaunch download a newer yad?");
        rig.until_usable("Its own menu");
    }
}

#[test]
fn from_a_ticked_game_to_its_settings() {
    let (mut rig, _) = page();
    rig.app().go_to("GAMES");
    rig.until_usable("Neon Town");
    assert!(!rig.can_use("SteamTinkerLaunch…"));
    rig.press("Neon Town");
    rig.press("SteamTinkerLaunch…");
    rig.until_sees("Neon Town starts without SteamTinkerLaunch");
}

#[test]
fn pictures() {
    let (mut rig, _) = page();
    rig.take("Settings for", "Neon Town");
    rig.press(GAMEMODE);
    rig.picture("tinker");
    rig.take("Show", "All of them");
    rig.picture("tinker-all");
}
