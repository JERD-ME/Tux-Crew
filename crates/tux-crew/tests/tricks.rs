// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view Winetricks & Protontricks of the page Gaming, with a made-up Steam and programs that do what the real ones do.

mod common;

use std::sync::{Arc, Mutex};

use common::{Rig, alive, rig, rig_with};
use crew::pc::Pc;
use crew::steam::samples::{HOME, furnish, process, starts_with, unpacked};
use crew::tricks::samples::{started, tricks};

const ALL: &[&str] = &["winetricks", "protontricks", "protontricks-launch", "wine", "wineboot"];
const BIG: &str = "/mnt/big disk";

type Asked = Arc<Mutex<Vec<String>>>;

fn page_with(there: &'static [&'static str], fails: &'static str, more: impl FnOnce(&Pc), wide: f32, high: f32) -> (Rig, Asked) {
    let mut heard = Asked::default();
    let mut rig = rig_with(
        |pc| {
            alive(&pc);
            furnish(&pc);
            started(&pc, BIG, 1_091_500);
            more(&pc);
            let (pc, asked) = tricks(pc, there, fails);
            heard = asked;
            pc
        },
        wide,
        high,
    );
    rig.app().go_to("WINETRICKS");
    rig.until_usable("Rescan");
    (rig, heard)
}

fn page() -> (Rig, Asked) {
    page_with(ALL, "-corefonts", |_| {}, 1120.0, 900.0)
}

fn yes(rig: &mut Rig, question: &str) {
    rig.asks(question);
    rig.answer("y");
    rig.idle();
    rig.until_usable("Rescan");
}

const NET: &str = "vcrun2022: Visual C++ 2015-2022 libraries (concrt140.dll,mfc140.dll) (Microsoft, 2022)";
const FONTS: &str = "corefonts: MS Arial, Courier, Times fonts (Microsoft, 2008)";

#[test]
fn it_is_only_there_with_something_for_windows_programs() {
    let mut bare = rig();
    assert!(!bare.app().all_parts().contains(&"WINETRICKS"));
    assert!(page().0.app().all_parts().contains(&"WINETRICKS"));
}

#[test]
fn components_for_a_game() {
    let (mut rig, asked) = page();
    assert!(!rig.can_use("Install…") && rig.sees("Tick what you want to install."));
    rig.press(NET);
    rig.press(FONTS);
    assert!(rig.sees("Ticked: corefonts, vcrun2022"));
    rig.press("Install…");
    // in the order of the list
    yes(&mut rig, "Install 2 Windows components for Neon Town?");
    assert!(rig.sees("protontricks 1091500 -q vcrun2022 corefonts"), "{}", rig.output());
    assert!(rig.sees("1 of 2 is there now."), "{}", rig.output());
    assert!(rig.sees("vcrun2022 (installed): Visual C++") && !rig.sees("corefonts (installed)"));
    assert_eq!(asked.lock().unwrap().len(), 1);
    // what failed is still ticked
    assert!(rig.sees("Ticked: corefonts, vcrun2022"));
    rig.press("Untick all");
    rig.press("d3dcompiler_47: MS d3dcompiler_47.dll (Microsoft)");
    rig.press("Show the windows of the installers");
    rig.press("Install…");
    yes(&mut rig, "Install 1 Windows component for Neon Town?");
    assert_eq!(asked.lock().unwrap().last().unwrap(), "env protontricks 1091500 d3dcompiler_47");
    assert!(rig.sees("Tick what you want to install."));
}

#[test]
fn all_kinds_and_a_search_through_all_of_them() {
    let (mut rig, _) = page();
    assert!(!rig.sees("win10: Set windows version"));
    rig.take("Show", "Windows settings");
    assert!(rig.sees("win10: Set windows version") && !rig.sees("vcrun2022: Visual"));
    rig.write("Find a component", "microsoft visual");
    assert!(rig.sees("vcrun2022: Visual") && rig.sees("vcrun2008: MS Visual") && !rig.sees("win10: Set") && rig.sees("Components (DLLs)"));
    rig.write("Find a component", "nothing like that");
    assert!(rig.sees("Nothing in the list fits what you typed."));
    rig.take("Show", "Programs");
    assert!(rig.sees("7zip: 7-Zip"));
}

#[test]
fn a_file_with_another_checksum() {
    let (mut rig, _) = page_with(ALL, "vcrun2022", |_| {}, 1120.0, 900.0);
    rig.press(NET);
    rig.press("Install…");
    yes(&mut rig, "Install 1 Windows component for Neon Town?");
    assert!(rig.sees("Stopped: a file isn't the one that Winetricks knows."), "{}", rig.output());
    assert!(rig.sees("Ticked: vcrun2022"));
}

#[test]
fn without_any_data_the_other_buttons_work() {
    let gone = |pc: &Pc| std::fs::remove_dir_all(pc.path(format!("{BIG}/steamapps/compatdata/1091500/pfx"))).unwrap();
    let (mut rig, _) = page_with(&["winetricks", "protontricks", "protontricks-launch"], "", gone, 1120.0, 900.0);
    assert!(rig.sees("There are no Windows data here yet.") && !rig.sees("Install…"));
    std::fs::create_dir_all(rig.pc.path("/home/alex/.wine/drive_c")).unwrap();
    rig.press("Rescan");
    rig.until_sees("Wine: ~/.wine");
}

#[test]
fn a_game_that_starts_with_something_else() {
    let other = |pc: &Pc| {
        unpacked(pc, HOME, "Proton-stl");
        starts_with(pc, "Proton-stl");
    };
    let (mut rig, _) = page_with(ALL, "", other, 1120.0, 900.0);
    assert!(rig.sees("Neon Town starts with Proton-stl, and Protontricks can only work with a version of Proton."));
    assert!(!rig.can_use("Wine's settings") && rig.can_use("Open the folder"));
    rig.press(NET);
    assert!(!rig.can_use("Install…"));
}

#[test]
fn from_a_ticked_game_to_its_components() {
    let (mut rig, _) = page_with(ALL, "", |pc| std::fs::create_dir_all(pc.path("/home/alex/.wine/drive_c")).unwrap(), 1120.0, 900.0);
    rig.take("Windows data of", "Wine: ~/.wine");
    rig.app().go_to("GAMES");
    rig.until_sees("Tick the games that you want to change.");
    rig.until_usable("Rescan");
    assert!(!rig.can_use("Protontricks…"));
    rig.press("Neon Town");
    rig.press("Protontricks…");
    rig.until("the view is there", |app| app.pages.in_view("GAMING") == "WINETRICKS");
    rig.until_usable("Rescan");
    rig.press(NET);
    rig.press("Install…");
    rig.asks("Install 1 Windows component for Neon Town?");
    rig.answer("n");
    // one that has no data
    rig.app().go_to("GAMES");
    rig.until_sees("1 game ticked");
    rig.until_usable("Rescan");
    rig.press("Neon Town");
    rig.press("Hats");
    rig.press("Protontricks…");
    rig.until_sees("Hats has no Windows data yet");
    // and nothing happens to those of another one
    rig.until_usable("Rescan");
    assert!(rig.sees("Nothing chosen") && !rig.sees("Wine's settings") && !rig.sees("Install…"));
    rig.take("Windows data of", "Neon Town");
    assert!(rig.can_use("Wine's settings") && !rig.sees("Nothing chosen"));
}

#[test]
fn windows_of_wine_and_a_dll_of_a_mod() {
    let (mut rig, asked) = page();
    rig.press("Wine's settings");
    rig.idle();
    assert!(rig.sees("This ends when you close its window."), "{}", rig.output());
    rig.until_usable("DLL of a mod…");
    rig.press("DLL of a mod…");
    rig.write("Name of the DLL", "a b");
    rig.press("Go on…");
    assert!(rig.sees("Type the name of a DLL, such as dinput8 or winhttp."));
    rig.write("Name of the DLL", "winhttp.dll");
    rig.press("Go on…");
    yes(&mut rig, "Change which winhttp.dll Neon Town uses?");
    assert!(!rig.sees("Name of the DLL"));
    assert_eq!(asked.lock().unwrap().as_slice(), ["env protontricks 1091500 winecfg", "env protontricks 1091500 -q winhttp=native"]);
    rig.press("Open the folder");
    assert!(rig.app().bridge.opened.last().unwrap().ends_with("/compatdata/1091500/pfx"));
}

#[test]
fn a_program_for_windows() {
    let (mut rig, asked) = page_with(ALL, "", |pc| drop(pc.put("/home/alex/Downloads/setup.exe", "MZ")), 1120.0, 900.0);
    rig.press("Run a program…");
    rig.until("the picker is there", |app| !app.sheets.is_empty());
    rig.until_sees("setup.exe");
    rig.choose("setup.exe");
    rig.press("Open");
    rig.frames(3);
    yes(&mut rig, "Run setup.exe for Neon Town?");
    assert!(asked.lock().unwrap().last().unwrap().starts_with("protontricks-launch --appid 1091500 "));
}

#[test]
fn new_data_for_wine() {
    let (mut rig, _) = page();
    rig.press("New Windows data…");
    rig.write("Name", "../x");
    rig.press("Go on…");
    assert!(rig.sees("Give it a name of letters and digits."));
    rig.write("Name", "office");
    rig.press("Go on…");
    yes(&mut rig, "Make new Windows data called office?");
    assert!(rig.sees("wineboot --init"), "{}", rig.output());
}

#[test]
fn what_is_missing_can_be_installed() {
    let (mut rig, _) = page_with(&["winetricks", "flatpak"], "", |_| {}, 1120.0, 900.0);
    assert!(rig.sees("it is needed here: protontricks.") && !rig.can_use("Wine's settings") && !rig.can_use("Install…"), "{:?}", rig.buttons());
    rig.press("Look for it on Flathub");
    rig.until("the other view is there", |app| app.pages.in_view("APPS & SOURCES") == "GET NEW APPS");
}

#[test]
fn nothing_while_the_game_runs() {
    let (mut rig, asked) = page();
    process(&rig.pc, 70, "reaper", &["/x/reaper", "SteamLaunch", "AppId=1091500", "--", "x"], "");
    rig.press(NET);
    rig.press("Install…");
    yes(&mut rig, "Install 1 Windows component for Neon Town?");
    assert!(rig.sees("Neon Town is running. Close it first, then try again.") && asked.lock().unwrap().is_empty());
}

#[test]
fn pictures() {
    let (mut rig, _) = page_with(ALL, "", |pc| std::fs::create_dir_all(pc.path("/home/alex/.wine/drive_c")).unwrap(), 1120.0, 900.0);
    rig.press(NET);
    rig.picture("tricks");
    rig.press("DLL of a mod…");
    rig.picture("tricks-dll");
}
