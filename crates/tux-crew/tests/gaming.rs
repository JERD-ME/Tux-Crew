// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Gaming on a made-up PC with a made-up Steam, and a made-up GitHub.

mod common;

use common::{Rig, rig, rig_with};
use crew::steam::library::{Shelf, look};
use crew::steam::samples::{ANN, GitHub, HOME, furnish, good, process};

fn page() -> Rig {
    page_with(|pc| pc, 1120.0, 900.0)
}

fn page_with(more: impl FnOnce(crew::pc::Pc) -> crew::pc::Pc, wide: f32, high: f32) -> Rig {
    let mut rig = rig_with(
        |pc| {
            common::alive(&pc);
            furnish(&pc);
            more(pc)
        },
        wide,
        high,
    );
    rig.app().go_to("GAMING");
    rig.until("it has looked", |_| true);
    ready(&mut rig);
    rig
}

fn ready(rig: &mut Rig) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !rig.can_use("Rescan") {
        assert!(std::time::Instant::now() < end, "it still looks\n{}", rig.output());
        std::thread::sleep(std::time::Duration::from_millis(5));
        rig.frames(1);
    }
    rig.frames(2);
}

fn shelf(rig: &Rig) -> Shelf {
    look(&rig.pc, None, None).unwrap()
}

/// What the games have, as "name: launch options, Proton".
fn all(rig: &Rig) -> Vec<String> {
    shelf(rig).games.iter().map(|game| format!("{}: {}, {}", game.name, game.options, game.tool)).collect()
}

fn yes(rig: &mut Rig, question: &str) {
    rig.asks(question);
    rig.answer("y");
    rig.idle();
    ready(rig);
}

#[test]
fn it_is_only_there_with_a_steam() {
    let mut rig = rig();
    assert!(!rig.app().all_parts().contains(&"GAMING"));
    let mut rig = page();
    assert!(rig.app().all_parts().contains(&"GAMING"));
}

#[test]
fn all_installed_games_are_listed() {
    let rig = page();
    let names: Vec<String> = rig.buttons().into_iter().filter(|name| ["Arena", "Hats", "My Emulator", "Neon Town"].contains(&&**name)).collect();
    assert_eq!(names, ["Arena", "Hats", "My Emulator", "Neon Town"]);
    for words in [
        "4 installed games, 9.3 GB",
        "Steam decides what it runs with: Proton 10.0-3. Launch options: -novid",
        "Added to Steam by hand. Launch options: -f",
        "Runs with GE-Proton9-20. No launch options.",
        "Steam is still downloading something for it.",
        "The newest one here is GE-Proton10-15.",
        "Tick the games that you want to change.",
    ] {
        assert!(rig.sees(words), "{words}");
    }
    // nothing is ticked, so nothing can be changed
    for name in ["Launch options…", "Proton version…", "Untick all"] {
        assert!(!rig.can_use(name), "{name}");
    }
    assert!(!rig.buttons().iter().any(|name| name == "Undo the last change…"));
}

#[test]
fn launch_options_for_all_of_them_at_once_and_back() {
    let mut rig = page();
    rig.press("Tick all");
    assert!(rig.sees("4 games ticked"));
    rig.press("Launch options…");
    rig.write("Launch options", "PROTON_LOG=\"1");
    rig.press("Go on…");
    assert!(rig.app().bridge.prompt.question().is_none() && rig.sees("A quotation mark is missing its other half."), "{:?}", rig.lines());
    rig.write("Launch options", "gamemoderun");
    rig.press("Go on…");
    rig.asks("Change the launch options of 4 games?");
    let said = rig.output();
    assert!(said.contains("now: -novid") && said.contains("then: gamemoderun %command%"), "{said}");
    // no leaves all as it is, and what was typed is still there
    rig.answer("n");
    assert!(all(&rig).contains(&"Hats: -novid, ".to_string()), "{:?}", all(&rig));
    assert!(rig.sees("gamemoderun"));
    rig.press("Go on…");
    yes(&mut rig, "Change the launch options of 4 games?");
    assert!(shelf(&rig).games.iter().all(|game| game.options == "gamemoderun %command%"), "{:?}\n{}", all(&rig), rig.output());
    assert!(!rig.buttons().contains(&"Go on…".to_string()));
    assert!(rig.sees("Launch options: gamemoderun %command%"));

    rig.press("Undo the last change…");
    yes(&mut rig, "Undo the last change?");
    assert_eq!(all(&rig), ["Arena: , ", "Hats: -novid, ", "My Emulator: -f, ", "Neon Town: , GE-Proton9-20"], "{}", rig.output());
}

#[test]
fn options_can_be_added_and_removed() {
    let mut rig = page();
    rig.press("Hats");
    rig.press("Launch options…");
    assert!(rig.sees("-novid")); // what it has is there to be changed
    rig.take("What to do", "Add to what they have");
    rig.write("Launch options", "mangohud %command%");
    rig.press("Go on…");
    yes(&mut rig, "Change the launch options of 1 game?");
    assert!(all(&rig).contains(&"Hats: mangohud %command% -novid, ".to_string()), "{:?}", all(&rig));
    rig.press("Launch options…");
    rig.take("What to do", "Remove all of them");
    rig.press("Go on…");
    yes(&mut rig, "Change the launch options of 1 game?");
    assert!(all(&rig).contains(&"Hats: , ".to_string()), "{:?}", all(&rig));
    // a second time there is nothing to do
    rig.press("Launch options…");
    rig.take("What to do", "Remove all of them");
    rig.press("Go on…");
    assert!(rig.sees("there is nothing to change"));
    rig.press("Cancel");
    assert!(!rig.buttons().contains(&"Go on…".to_string()));
}

#[test]
fn another_version_of_proton() {
    let mut rig = page();
    rig.press("Neon Town");
    rig.press("My Emulator");
    rig.press("Proton version…");
    rig.take("Proton version", "GE-Proton10-9");
    rig.press("Go on…");
    yes(&mut rig, "Change the Proton version of 2 games?");
    assert_eq!(all(&rig)[2..], ["My Emulator: -f, GE-Proton10-9", "Neon Town: , GE-Proton10-9"], "{}", rig.output());
    rig.press("Proton version…");
    rig.take("Proton version", "Let Steam decide");
    rig.press("Go on…");
    yes(&mut rig, "Change the Proton version of 2 games?");
    assert_eq!(all(&rig)[2..], ["My Emulator: -f, ", "Neon Town: , "]);
    // its data was used with version 10
    rig.press("Proton version…");
    rig.take("Proton version", "GE-Proton9-20");
    rig.press("Go on…");
    rig.asks("Change the Proton version of 2 games?");
    assert!(rig.output().contains("trouble with it: Neon Town."), "{}", rig.output());
    rig.answer("n");
}

#[test]
fn only_the_shown_ones_are_ticked_together() {
    let mut rig = page();
    rig.write("Find a game", "TOWN neon");
    assert!(!rig.buttons().contains(&"Hats".to_string()));
    rig.press("Tick all");
    assert!(rig.sees("1 game ticked") && !rig.can_use("Tick all"));
    rig.write("Find a game", "hats");
    assert!(rig.sees("1 of them isn't in the list right now"));
    rig.write("Find a game", "nothing like it");
    assert!(rig.sees("Nothing in the list fits what you typed."));
}

#[test]
fn a_game_that_runs_is_in_the_way() {
    let mut rig = page_with(
        |pc| {
            process(&pc, 700, "reaper", &["reaper", "SteamLaunch", "AppId=440", "--", "hats"], "");
            pc
        },
        1120.0,
        900.0,
    );
    rig.press("Hats");
    rig.press("Launch options…");
    rig.write("Launch options", "-new");
    rig.press("Go on…");
    yes(&mut rig, "Change the launch options of 1 game?");
    assert!(rig.output().contains("This game is running: Hats."), "{}", rig.output());
    assert!(all(&rig).contains(&"Hats: -novid, ".to_string()));
    assert!(rig.buttons().contains(&"Go on…".to_string())); // to try it again
}

#[test]
fn another_account_has_its_own_launch_options() {
    let mut rig = page();
    assert!(!rig.buttons().contains(&"Installed as".to_string())); // there is only one Steam
    rig.press("Hats");
    rig.take("Account", "bob");
    ready(&mut rig);
    assert!(!rig.sees("-novid") && !rig.buttons().contains(&"My Emulator".to_string()));
    assert!(rig.sees("Tick the games that you want to change."));
}

#[test]
fn without_the_file_of_the_account_only_proton_can_be_changed() {
    let mut rig = page_with(
        |pc| {
            pc.put(&format!("{HOME}/userdata/{ANN}/config/localconfig.vdf"), "\"cut");
            pc
        },
        1120.0,
        900.0,
    );
    assert!(rig.sees("The file with the launch options can't be read"));
    rig.press("Hats");
    rig.press("Launch options…");
    rig.write("Launch options", "-new");
    rig.press("Go on…");
    assert!(rig.sees("Nothing would change. Hats: the file with its launch options can't be read."));
}

const TAG: &str = "GE-Proton11-19";

fn with_github(tag: &str) -> (Rig, String) {
    let web = GitHub::default();
    let stem = format!("{tag}-{}", std::env::consts::ARCH);
    web.publish(vec![web.release(tag, tag, &[(stem.clone(), good(&stem, tag))])]);
    (page_with(|pc| web.asked_by(pc), 1120.0, 900.0), stem)
}

#[test]
fn the_latest_ge_proton_is_downloaded_and_offered_to_the_ticked_games() {
    let (mut rig, stem) = with_github(TAG);
    rig.press("Neon Town");
    rig.press("Look for the latest GE-Proton…");
    yes(&mut rig, &format!("Download {TAG}?"));
    assert!(rig.sees(&format!("{TAG} is here now.")), "{}", rig.output());
    assert!(rig.sees("Proton version of the ticked games"));
    rig.press("Go on…");
    yes(&mut rig, "Change the Proton version of 1 game?");
    assert_eq!(all(&rig)[3], format!("Neon Town: , {stem}"));
    assert!(rig.sees(&format!("The newest one here is {TAG}.")));
    // a second time
    rig.press("Look for the latest GE-Proton…");
    rig.idle();
    rig.frames(3);
    assert!(rig.sees(&format!("{TAG} is the latest one, and it is here already.")));
}

#[test]
fn without_a_ticked_game_it_says_how_to_go_on() {
    let (mut rig, _) = with_github(TAG);
    rig.press("Look for the latest GE-Proton…");
    yes(&mut rig, &format!("Download {TAG}?"));
    assert!(rig.sees("Tick the games that should run with it, and press “Proton version…”."), "{}", rig.output());
    assert!(!rig.buttons().contains(&"Go on…".to_string()));
}

#[test]
fn github_that_does_not_answer() {
    let mut rig = page_with(|pc| pc.with_env("GE_RELEASES", "http://127.0.0.1:9").with_env("no_proxy", "*"), 1120.0, 900.0);
    rig.press("Look for the latest GE-Proton…");
    rig.idle();
    rig.frames(3);
    assert!(rig.sees("GitHub couldn't be asked"), "{}", rig.output());
}

/// The page picture draws itself wide, narrow, with big letters and in both looks, and finds lines that stand on top of each other.
#[test]
fn it_has_room_in_every_window() {
    let mut rig = page();
    rig.press("Tick all");
    rig.picture("gaming");
    rig.press("Launch options…");
    rig.picture("gaming-options");
}
