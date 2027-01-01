// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Gaming on a made-up PC with a made-up Steam, and a made-up GitHub.

mod common;

use egui::accesskit::{Role, Toggled};
use egui_kittest::kittest::{NodeT, Queryable};

use common::{Rig, rig, rig_with};
use crew::gametools::ask::PAGES;
use crew::launchers::samples;
use crew::steam::library::{Shelf, look};
use crew::steam::ratings::Tier;
use crew::steam::samples::{ANN, GitHub, HOME, NEWER, Packed, archive_of, furnish, good, process, scoped};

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
fn it_is_only_there_with_something_that_runs_games() {
    let mut rig = rig();
    assert!(!rig.app().all_parts().contains(&"GAMES"));
    let mut rig = page();
    assert!(rig.app().all_parts().contains(&"GAMES"));
}

#[test]
fn another_language_after_the_last_program_for_games_is_gone() {
    let mut rig = page();
    std::fs::remove_dir_all(rig.pc.home.join(".local/share/Steam")).unwrap();
    std::fs::remove_dir_all(rig.pc.home.join(".steam")).ok();
    let ctx = rig.window.ctx.clone();
    rig.app().speak(&ctx);
    rig.frames(4);
    let (there, page) = (rig.app().all_parts().contains(&"GAMES"), rig.app().menu.page());
    assert!(!there && rig.app().menu.has(page), "{page}");
}

/// Without Steam, but with Lutris.
fn with_lutris(web: &GitHub) -> Rig {
    let mut rig = rig_with(
        |pc| {
            common::alive(&pc);
            std::fs::create_dir_all(pc.home.join(".local/share/lutris")).unwrap();
            web.asked_by(pc)
        },
        1120.0,
        900.0,
    );
    rig.app().go_to("GAMING");
    rig.until("it has looked", |_| true);
    ready(&mut rig);
    rig
}

const DXVK: &str = "DXVK (for Lutris, Bottles)";

#[test]
fn without_steam_there_are_tools_for_the_others() {
    let web = GitHub::default();
    let files = [("dxvk-3.2.1/x64/d3d11.dll", Packed::File("MZ", 0o644)), ("dxvk-3.2.1/x32/d3d11.dll", Packed::File("MZ", 0o644))];
    let release = web.release_of("doitsujin/dxvk", "v3.2.1", "Version 3.2.1", &[("dxvk-3.2.1.tar.gz", archive_of(&files))]);
    web.put("/repos/doitsujin/dxvk/releases?per_page=15", format!("[{release}]"));
    let mut rig = with_lutris(&web);
    // Lutris is the only one there is. It was never opened
    assert!(rig.sees("No installed games were found."));
    rig.take("Games of", "Steam");
    ready(&mut rig);
    assert!(rig.sees("Steam isn't on this PC.") && !rig.buttons().iter().any(|name| name == "Tick all"));
    // the one that is chosen first is of no use here
    assert!(rig.sees("None of the programs that can use it is on this PC: Steam, Heroic, Bottles.") && !rig.can_use("Download…"));
    rig.take("Get a compatibility tool", DXVK);
    assert!(rig.sees("D8VK has become a part of it") && rig.can_use("Download…"));
    rig.press("Download…");
    yes(&mut rig, "Download DXVK v3.2.1?");
    assert!(rig.sees("DXVK v3.2.1 is here now. Open Lutris again."), "{}", rig.output());
    assert!(rig.pc.path("/home/alex/.local/share/lutris/runtime/dxvk/v3.2.1/x64/d3d11.dll").exists());
    assert!(rig.sees("The newest one here is v3.2.1."));
}

#[test]
fn all_tools_are_in_one_list() {
    let mut rig = page_with(
        |pc| {
            std::fs::create_dir_all(pc.home.join(".config/heroic")).unwrap();
            pc
        },
        1120.0,
        900.0,
    );
    assert!(rig.buttons().contains(&"Goes to".to_string())); // Steam or Heroic
    rig.take("Goes to", "Heroic");
    assert!(!rig.sees("The newest one here is"));
    for (name, words) in [
        ("SteamTinkerLaunch (for Steam)", "Opens a window before a game starts"),
        ("Proton-Tkg (for Steam, Heroic, Bottles)", "to people who are signed in on GitHub"),
        ("Luxtorpeda (for Steam)", "engines that were made for Linux"),
        ("Boxtron (for Steam)", "there hasn't been a new version for years"),
        ("Roberta (for Steam)", "ScummVM"),
        ("NorthstarProton (for Steam)", "Only for Titanfall 2"),
        ("Steam-Play-None (for Steam)", "It is small and finished"),
        ("Wine-GE (for Lutris, Heroic, Bottles)", "Its page says that it has ended"),
        ("Lutris-Wine (for Lutris, Heroic, Bottles)", "The Wine that Lutris came with"),
        ("Kron4ek's Vanilla Wine-Builds (for Lutris, Heroic, Bottles)", "without changes"),
        ("DXVK async (for Lutris, Bottles)", "protection against cheats"),
        ("VKD3D (for Lutris, Bottles)", "Direct3D 12"),
        (DXVK, "None of the programs that can use it is on this PC"),
        ("GE-Proton (for Steam, Heroic, Bottles)", "The usual choice"),
    ] {
        rig.take("Get a compatibility tool", name);
        assert!(rig.sees(words), "{name}: {:?}", rig.lines());
    }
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
        "The usual choice when a game doesn't run well. The newest one here is GE-Proton10-15.",
        "Tick the games that you want to change.",
    ] {
        assert!(rig.sees(words), "{words}");
    }
    // nothing is ticked, so nothing can be changed
    for name in ["Launch options…", "Compatibility tool…", "Untick all"] {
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
    rig.press("Compatibility tool…");
    rig.take("Compatibility tool", "GE-Proton10-9");
    rig.press("Go on…");
    yes(&mut rig, "Change the compatibility tool of 2 games?");
    assert_eq!(all(&rig)[2..], ["My Emulator: -f, GE-Proton10-9", "Neon Town: , GE-Proton10-9"], "{}", rig.output());
    rig.press("Compatibility tool…");
    rig.take("Compatibility tool", "Let Steam decide");
    rig.press("Go on…");
    yes(&mut rig, "Change the compatibility tool of 2 games?");
    assert_eq!(all(&rig)[2..], ["My Emulator: -f, ", "Neon Town: , "]);
    // its data was used with version 10
    rig.press("Compatibility tool…");
    rig.take("Compatibility tool", "GE-Proton9-20");
    rig.press("Go on…");
    rig.asks("Change the compatibility tool of 2 games?");
    assert!(rig.output().contains("an older one can have trouble") && rig.output().contains("with it: Neon Town."), "{}", rig.output());
    rig.answer("n");
}

/// What stands in a field of the form.
fn filled(rig: &Rig, name: &str) -> String {
    rig.window.query_by_label(name).and_then(|field| field.value()).unwrap_or_else(|| panic!("{name}"))
}

#[test]
fn gamescope_for_one_game_and_for_all() {
    let web = GitHub::default();
    web.rate(1_091_500, "platinum", 345);
    web.rate(440, "gold", 123);
    let mut rig = page_with(|pc| scoped(web.asked_by(pc), NEWER), 1120.0, 1100.0);
    rig.press(RATINGS);
    rig.until_sees("No reports");
    rig.picture("gaming-ratings");
    rig.press("Hats");
    rig.press("Gamescope…");
    rig.picture("gamescope");
    let unsure = "The app can't ask that gamescope which options it knows.";
    assert!(!rig.sees(unsure));
    // the size of the display is there already, and only a filter that sharpens has a sharpness
    assert!(filled(&rig, "Size on the display") == "2560x1440" && !rig.sees("Sharpness"));
    rig.write("Size of the game", "1080p");
    rig.press("Go on…");
    assert!(rig.sees("Sizes are written as width x height, such as 2560x1440."));
    rig.write("Size of the game", "1920x1080");
    rig.write("Frames per second at most", "120");
    rig.take("Filter", "FSR");
    rig.write("Sharpness", "5");
    rig.press("Keep the mouse in the game");
    rig.press("Numbers of MangoHud");
    rig.press("Go on…");
    assert!(rig.sees("need the program mangoapp, and it isn't installed"));
    rig.press("Numbers of MangoHud");
    rig.press("Go on…");
    yes(&mut rig, "Change the launch options of 1 game?");
    let line = "gamescope -W 2560 -H 1440 -w 1920 -h 1080 -r 120 -o 120 -f -F fsr --sharpness 5 --force-grab-cursor -- %command% -novid";
    assert!(all(&rig).contains(&format!("Hats: {line}, ")), "{:?}", all(&rig));
    assert!(!rig.buttons().contains(&"Go on…".to_string())); // done, so the form is gone

    // it knows what the game has
    rig.press("Gamescope…");
    for (name, value) in [("Size of the game", "1920x1080"), ("Frames per second at most", "120"), ("Sharpness", "5")] {
        assert_eq!(filled(&rig, name), value, "{name}");
    }
    rig.press("Cancel");
    // games that have something else start with nothing but the size
    rig.press("Tick all");
    rig.press("Gamescope…");
    assert!(filled(&rig, "Size of the game").is_empty() && !rig.sees("Sharpness"));
    rig.take("What to do", "Start them without it");
    assert!(!rig.sees("Size of the game") && !rig.sees("Other options"));
    rig.press("Go on…");
    yes(&mut rig, "Change the launch options of 1 game?");
    assert!(all(&rig).contains(&"Hats: -novid, ".to_string()), "{:?}", all(&rig));
    rig.press("Gamescope…");
    rig.take("What to do", "Start them without it");
    rig.press("Go on…");
    assert!(rig.sees("None of the ticked games starts with gamescope."));
}

/// A game wouldn't start any more with a program that isn't there. Taking it away again still works.
/// It is there, but what its help says makes no sense to the app.
#[test]
fn a_gamescope_that_says_nothing() {
    let mut rig = page_with(|pc| scoped(pc, "a script\n"), 1120.0, 1100.0);
    rig.press("Hats");
    rig.press("Gamescope…");
    assert!(rig.sees("The app can't ask that gamescope which options it knows."));
}

#[test]
fn without_gamescope() {
    let mut rig = page_with(
        |pc| {
            let file = format!("{HOME}/userdata/{ANN}/config/localconfig.vdf");
            let text = pc.read(&file).unwrap().replace("-novid", "gamescope -f -- %command%");
            pc.put(&file, text);
            pc
        },
        1120.0,
        1000.0,
    );
    rig.press("Neon Town");
    rig.press("Gamescope…");
    let said = |rig: &Rig| {
        let how = "gamescope isn't installed. How to get it: sudo dnf install gamescope";
        rig.window.query_all_by(|n| n.value().is_some_and(|words| words.contains(how))).count()
    };
    assert_eq!(said(&rig), 1);
    rig.press("Go on…");
    assert!(said(&rig) == 2 && !rig.output().contains("Change the launch options"));
    rig.press("Cancel");
    rig.press("Neon Town");
    rig.press("Hats");
    rig.press("Gamescope…"); // it offers what is possible
    assert!(!rig.sees("Size of the game"));
    rig.press("Go on…");
    yes(&mut rig, "Change the launch options of 1 game?");
    assert!(all(&rig).contains(&"Hats: , ".to_string()), "{:?}", all(&rig));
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

/// Bob signs in to Steam while games are ticked for Ann.
#[test]
fn ticks_do_not_move_to_another_account() {
    let mut rig = page();
    rig.press("Hats");
    rig.press("Launch options…");
    let file = format!("{HOME}/config/loginusers.vdf");
    let users = rig.pc.read(&file).unwrap();
    rig.pc.put(
        &file,
        users.replace("\"MostRecent\"\t\t\"1\"", "\"MostRecent\"\t\t\"2\"").replace("\"MostRecent\"\t\t\"0\"", "\"MostRecent\"\t\t\"1\""),
    );
    rig.press("Rescan");
    ready(&mut rig);
    assert!(
        rig.sees("Another account or another Steam was used meanwhile") && rig.sees("Tick the games that you want to change."),
        "{:?}",
        rig.lines()
    );
    assert!(!rig.buttons().contains(&"Go on…".to_string()) && !rig.sees("-novid"));
    // what somebody has chosen stays
    rig.take("Account", "Ann");
    ready(&mut rig);
    assert!(rig.sees("-novid") && !rig.sees("Another account or another Steam"));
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
    rig.press("Download…");
    yes(&mut rig, &format!("Download {TAG}?"));
    assert!(rig.sees(&format!("{TAG} is here now.")), "{}", rig.output());
    assert!(rig.sees("Compatibility tool of the ticked games"));
    rig.press("Go on…");
    yes(&mut rig, "Change the compatibility tool of 1 game?");
    assert_eq!(all(&rig)[3], format!("Neon Town: , {stem}"));
    assert!(rig.sees(&format!("The newest one here is {stem}.")));
    // a second time
    rig.press("Download…");
    rig.idle();
    rig.frames(3);
    assert!(rig.sees(&format!("{TAG} is the latest one, and it is here already.")));
}

#[test]
fn without_a_ticked_game_it_says_how_to_go_on() {
    let (mut rig, _) = with_github(TAG);
    rig.press("Download…");
    yes(&mut rig, &format!("Download {TAG}?"));
    assert!(rig.sees("Tick the games that should run with it, and press “Compatibility tool…”."), "{}", rig.output());
    assert!(!rig.buttons().contains(&"Go on…".to_string()));
}

#[test]
fn a_download_for_another_steam_than_the_one_in_the_list() {
    let web = GitHub::default();
    let stem = format!("{TAG}-{}", std::env::consts::ARCH);
    web.publish(vec![web.release(TAG, TAG, &[(stem.clone(), good(&stem, TAG))])]);
    let flatpak = "/home/alex/.var/app/com.valvesoftware.Steam/.local/share/Steam";
    let more = |pc: crew::pc::Pc| {
        pc.put(&format!("{flatpak}/steamapps/libraryfolders.vdf"), "\"libraryfolders\"\n{\n}\n");
        web.asked_by(pc)
    };
    let mut rig = page_with(more, 1120.0, 1000.0);
    let old = rig.pc.path(format!("{HOME}/config/config.vdf"));
    assert!(old.exists() && rig.sees("Neon Town"));
    rig.press("Neon Town");
    rig.take("Goes to", "Steam (Flatpak)");
    rig.press("Download…");
    yes(&mut rig, &format!("Download {TAG}?"));
    assert!(rig.pc.path(format!("{flatpak}/compatibilitytools.d/{stem}/proton")).exists());
    assert!(rig.sees("The list shows the games of another Steam. Choose Steam (Flatpak) above it first."), "{}", rig.output());
    assert!(!rig.sees("Compatibility tool of the ticked games"));
}

/// What was typed isn't thrown away for the form with the new tool.
#[test]
fn an_open_form_stays_when_a_download_ends() {
    let (mut rig, _) = with_github(TAG);
    rig.press("Neon Town");
    rig.press("Launch options…");
    rig.write("Launch options", "-high");
    rig.press("Download…");
    yes(&mut rig, &format!("Download {TAG}?"));
    assert!(rig.sees(&format!("{TAG} is here now.")) && !rig.sees("Compatibility tool of the ticked games"));
    rig.press("Go on…");
    yes(&mut rig, "Change the launch options of 1 game?");
    assert_eq!(all(&rig)[3].split(", ").next(), Some("Neon Town: -high"));
}

#[test]
fn github_that_does_not_answer() {
    let mut rig = page_with(|pc| pc.with_env(PAGES, "http://127.0.0.1:9").with_env("no_proxy", "*"), 1120.0, 900.0);
    rig.press("Download…");
    rig.idle();
    rig.frames(3);
    assert!(rig.sees("127.0.0.1 couldn't be asked"), "{}", rig.output());
}

/// The page picture draws itself wide, narrow, with big letters and in both looks, and finds lines that stand on top of each other.
#[test]
fn it_has_room_in_every_window() {
    let mut rig = page();
    rig.press("Tick all");
    rig.picture("gaming");
    rig.press("Launch options…");
    rig.picture("gaming-options");
    rig.press("Cancel");
    rig.take("Get a compatibility tool", "SteamTinkerLaunch (for Steam)");
    rig.picture("gaming-tool");
}

const RATINGS: &str = "Show ratings from ProtonDB";

/// Has a game with this name such a rating beside it?
fn rating(rig: &Rig, game: &str) -> Option<String> {
    let place = rig.place_of(&format!("Open the page of {game} on ProtonDB"));
    let mut all = rig.window.query_all_by(|n| n.value().is_some_and(|word| Tier::ALL.iter().any(|tier| tier.word() == word)));
    all.find(|one| one.rect().y_range().intersects(place.y_range())).and_then(|one| one.value())
}

fn ticked(rig: &Rig, name: &str) -> bool {
    rig.window.get_by_role_and_label(Role::CheckBox, name).accesskit_node().toggled() == Some(Toggled::True)
}

#[test]
fn the_ratings_of_protondb() {
    let web = GitHub::default();
    web.rate(440, "gold", 123);
    web.rate(570, "pending", 1);
    let mut rig = page_with(|pc| web.asked_by(pc), 1120.0, 900.0);
    // nobody has turned it on, so the website hears nothing
    assert!(web.asked.lock().unwrap().is_empty() && !ticked(&rig, RATINGS));
    assert_eq!(rating(&rig, "Hats"), None);
    rig.press("Open the page of Hats on ProtonDB");
    assert_eq!(rig.app().bridge.opened, ["https://www.protondb.com/app/440"]);
    // it doesn't know what was added by hand
    assert!(rig.sees("My Emulator") && !rig.buttons().iter().any(|name| name.contains("My Emulator on")));

    rig.press(RATINGS);
    rig.until_sees("No reports");
    assert!(ticked(&rig, RATINGS));
    let all = ["Hats", "Arena", "Neon Town"].map(|game| rating(&rig, game));
    assert_eq!(all, ["Gold", "Not rated yet", "No reports"].map(|word| Some(word.to_string())));
    assert_eq!(web.asked.lock().unwrap().len(), 3);

    // they are kept, and Rescan only asks again after an hour
    rig.press("Rescan");
    ready(&mut rig);
    rig.app().go_to("SETTINGS");
    rig.frames(3);
    rig.app().go_to("GAMING");
    ready(&mut rig);
    assert_eq!((rating(&rig, "Hats").as_deref(), web.asked.lock().unwrap().len()), (Some("Gold"), 3));

    let file = rig.pc.home.join(".local/share/tux-crew/protondb.json");
    assert!(file.exists());
    rig.press(RATINGS);
    assert_eq!((rating(&rig, "Hats"), file.exists()), (None, false));
}

#[test]
fn protondb_cannot_be_reached() {
    let mut rig = page_with(|pc| pc.with_env(PAGES, "http://127.0.0.1:1").with_env("no_proxy", "*"), 1120.0, 900.0);
    rig.press(RATINGS);
    rig.until_sees("The service couldn't be reached. Is this PC online?");
    assert_eq!(rating(&rig, "Hats"), None);
    // the rest of the page goes on
    assert!(rig.can_use("Rescan") && rig.can_use("Tick all"));
}

fn of_the_others(pc: crew::pc::Pc) -> crew::pc::Pc {
    samples::lutris(&pc);
    samples::heroic(&pc);
    samples::bottles(&pc);
    pc
}

/// Only where one of them is: otherwise there is nothing on the page to choose.
#[test]
fn the_search_knows_the_other_launchers() {
    for (there, mut rig) in [(true, page_with(of_the_others, 1120.0, 900.0)), (false, page_with(|pc| pc, 1120.0, 900.0))] {
        rig.app().search = "games of lutris".into();
        rig.frames(3);
        assert_eq!(rig.sees("Games of Lutris, Heroic and Bottles"), there, "{:?}", rig.lines());
    }
}

#[test]
fn games_of_lutris_heroic_and_bottles() {
    let mut rig = page_with(of_the_others, 1120.0, 900.0);
    assert!(rig.sees("Show ratings"), "Steam comes first: {:?}", rig.lines());
    rig.take("Games of", "Heroic");
    ready(&mut rig);
    assert!(rig.sees("3 installed games") && !rig.sees("Show ratings"));
    assert!(rig.sees("Epic. 4.7 GB. Runs with GE-Proton9-20. Options of the game: -nosplash. Variables: PROTON_LOG=1."), "{:?}", rig.lines());
    rig.press("Quiet Hills");
    rig.press("Own Game");
    rig.press("Settings of the games…");
    rig.take("Version of Wine or Proton", "GE-Proton10-4");
    rig.picture("launchers-heroic");
    rig.press("Go on…");
    rig.asks("Heroic: Change the version of Wine or Proton of 2 games?");
    assert!(rig.output().contains("then: GE-Proton10-4"), "{}", rig.output());
    rig.answer("y");
    rig.idle();
    ready(&mut rig);
    assert!(rig.sees("Runs with GE-Proton10-4. Options of the game: -nosplash."));
    // and back
    rig.press("Undo the last change…");
    yes(&mut rig, "Heroic: Undo the last change?");
    assert!(rig.sees("Runs with GE-Proton9-20.") && !rig.buttons().iter().any(|name| name == "Undo the last change…"));
    // each program has its own games and ticks
    rig.take("Games of", "Bottles (Flatpak)");
    ready(&mut rig);
    assert!(rig.sees("My Games. Runs with soda-9.0-1. Options of the game: -dx11. With GameMode."), "{:?}", rig.lines());
    assert!(!rig.can_use("Settings of the games…"));
    rig.press("Tick all");
    rig.press("Settings of the games…");
    rig.take("What to change", "MangoHud, numbers over the game");
    rig.press("Go on…");
    yes(&mut rig, "Bottles (Flatpak): Change MangoHud for 1 game?");
    assert!(rig.sees("With MangoHud. With GameMode."));
}

#[test]
fn what_a_launcher_gives_to_all_games_is_marked() {
    let with = |pc: crew::pc::Pc| {
        let pc = of_the_others(pc);
        let file = pc.path("/home/alex/.config/heroic/config.json");
        let all = std::fs::read_to_string(&file).unwrap();
        let empty = "\"enviromentOptions\": []";
        assert!(all.contains(empty), "{all}");
        std::fs::write(&file, all.replace(empty, "\"enviromentOptions\": [{\"key\": \"DXVK_HUD\", \"value\": \"fps\"}]")).unwrap();
        pc
    };
    let mut rig = page_with(with, 1120.0, 900.0);
    rig.take("Games of", "Heroic");
    ready(&mut rig);
    assert!(rig.sees("Variables: DXVK_HUD=fps (as for all games).") && rig.sees("Variables: PROTON_LOG=1."), "{:?}", rig.lines());
}

#[test]
fn a_game_of_lutris_in_winetricks() {
    let mut rig = page_with(of_the_others, 1120.0, 900.0);
    rig.take("Games of", "Lutris");
    ready(&mut rig);
    rig.press("Small Boat");
    assert!(!rig.can_use("Winetricks…"), "a game for Linux has no Windows data");
    rig.press("Small Boat");
    rig.press("Red Lake");
    rig.press("Winetricks…");
    rig.until_sees("There are no data of Wine in ~/Games/lake.");
    // not the data of a game of Steam, which were shown before
    rig.sees("Nothing chosen");
    // with the version of Wine that Lutris has for it, and never with that of the system
    std::fs::create_dir_all(rig.pc.path("/home/alex/Games/lake/drive_c")).unwrap();
    rig.press("Games");
    rig.idle();
    rig.press("Winetricks…");
    rig.until_sees("so that one works on them: ~/.local/share/lutris/runners/wine/wine-ge-8-26-x86_64/bin/wine");
    // and nothing at all if that is Proton
    let file = "/home/alex/.local/share/lutris/games/red-lake-1.yml";
    let text = rig.pc.read(file).unwrap().replace("wine-ge-8-26-x86_64", "ge-proton");
    rig.pc.put(file, text);
    rig.press("Games");
    rig.idle();
    rig.press("Winetricks…");
    rig.until_sees("Lutris runs this with a version of Proton.");
    rig.sees("Nothing chosen");
}
