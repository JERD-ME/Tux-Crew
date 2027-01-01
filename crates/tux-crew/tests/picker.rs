// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Choosing files and folders, on a made-up disk.

mod common;

use std::path::{Path, PathBuf};

use common::{Rig, rig_with};
use egui::Key;
use tux_crew::picker::Wanted;

fn rig() -> Rig {
    let prepare = |pc: crew::pc::Pc| {
        for folder in ["Photos/2025", "Music", ".config"] {
            std::fs::create_dir_all(pc.home.join(folder)).unwrap();
        }
        for file in ["notes.txt", "Card.JSON", "Photos/a.jpg", ".hidden.json"] {
            std::fs::write(pc.home.join(file), "x").unwrap();
        }
        std::os::unix::fs::symlink("nowhere", pc.home.join("broken.json")).unwrap();
        pc
    };
    rig_with(prepare, 900.0, 700.0)
}

fn pick(rig: &mut Rig, wanted: Wanted, start: &Path) {
    rig.app().bridge.pick("CHOOSE ONE", wanted, start, |app, path| app.bridge.append(format!("chose {}", path.display())));
    rig.until("the page of the picker is there", |app| !app.sheets.is_empty());
    until_seen(rig, "Cancel");
    settle(rig);
}

#[test]
fn a_new_file_never_takes_the_place_of_another() {
    let mut rig = rig();
    let home = rig.pc.home.clone();
    pick(&mut rig, Wanted::New, &home.join("notes.txt"));
    rig.press("Save");
    until_seen(&mut rig, "There is something of that name already: ");
    assert!(!rig.app().sheets.is_empty() && !rig.output().contains("Replace it?"));
    rig.write("Name", "other.txt");
    rig.press("Save");
    chose(&mut rig, home.join("other.txt"));
}

/// Until the disk has answered.
fn settle(rig: &mut Rig) {
    for _ in 0..12 {
        std::thread::sleep(std::time::Duration::from_millis(10));
        rig.frames(1);
    }
}

fn until_seen(rig: &mut Rig, text: &str) {
    for _ in 0..200 {
        if rig.sees(text) {
            return;
        }
        settle(rig);
    }
    panic!("never saw {text} among {:?}", rig.buttons());
}

/// The files and folders in the list.
fn listed(rig: &Rig) -> Vec<String> {
    let from = rig.buttons().iter().position(|b| b == "CHOOSE ONE").expect("the list");
    let lines = |name: &String| name.ends_with('/') || name.ends_with(" B") || name.ends_with(" bytes");
    rig.buttons()[from..].iter().filter(|b| lines(b)).cloned().collect()
}

fn chose(rig: &mut Rig, path: PathBuf) {
    rig.until("a choice", |app| app.sheets.is_empty());
    assert_eq!(rig.output().lines().last(), Some(format!("chose {}", path.display()).as_str()));
}

#[test]
fn a_folder_with_the_keyboard() {
    let mut rig = rig();
    let home = rig.pc.home.clone();
    pick(&mut rig, Wanted::Folder, &home);
    assert_eq!(listed(&rig), ["Music/", "Photos/"]);
    rig.key(Key::ArrowDown);
    rig.key(Key::ArrowDown);
    rig.key(Key::Enter);
    until_seen(&mut rig, "2025/");
    assert_eq!(listed(&rig), ["2025/"]);
    rig.key(Key::Backspace);
    until_seen(&mut rig, "Music/");
    assert!(rig.sees(&home.join("Photos").display().to_string()), "the one it came from is chosen");
    rig.press("Choose");
    chose(&mut rig, home.join("Photos"));
}

#[test]
fn the_folder_that_is_open_counts_when_none_is_chosen() {
    let mut rig = rig();
    let home = rig.pc.home.clone();
    pick(&mut rig, Wanted::Folder, &home.join("Photos/2025"));
    assert!(rig.sees("There is nothing to choose in this folder."));
    rig.press("Choose");
    chose(&mut rig, home.join("Photos/2025"));
}

#[test]
fn only_files_with_the_right_ending() {
    let mut rig = rig();
    let home = rig.pc.home.clone();
    pick(&mut rig, Wanted::File(&["json"]), &home);
    let shown = listed(&rig);
    assert_eq!(shown.len(), 3, "{shown:?}");
    assert!(shown[2].starts_with("Card.JSON"));
    assert!(!rig.can_use("Open"));
    rig.press("Show hidden ones");
    assert_eq!(listed(&rig).len(), 5, "and not the link that leads nowhere");
    rig.press(&shown[2]);
    rig.press("Open");
    chose(&mut rig, home.join("Card.JSON"));
}

#[test]
fn a_path_can_be_typed() {
    let mut rig = rig();
    let home = rig.pc.home.clone();
    pick(&mut rig, Wanted::File(&[]), &home);
    rig.write("Folder", "~/nowhere");
    rig.key(Key::Enter);
    until_seen(&mut rig, "There is nothing with this name: ");
    assert!(listed(&rig).len() > 3, "the list stays");
    rig.write("Folder", "~/Photos/a.jpg");
    rig.key(Key::Enter);
    until_seen(&mut rig, "2025/");
    rig.press("Open");
    chose(&mut rig, home.join("Photos/a.jpg"));
}

#[test]
fn a_new_file_and_one_that_is_there() {
    let mut rig = rig();
    let home = rig.pc.home.clone();
    pick(&mut rig, Wanted::Save, &home.join("not yet/new.txt"));
    assert!(rig.sees("notes.txt"), "the folder above, because that one isn't there");
    rig.key(Key::Backspace);
    rig.press("Save");
    chose(&mut rig, home.join("new.tx"));
    for (answer, there) in [("n", true), ("y", false)] {
        pick(&mut rig, Wanted::Save, &home.join("notes.txt"));
        rig.press("Save");
        rig.asks("Replace it?");
        assert!(rig.output().contains(&format!("There is a file with this name already: {}", home.join("notes.txt").display())));
        rig.answer(answer);
        settle(&mut rig);
        assert_eq!(!rig.app().sheets.is_empty(), there);
        assert_eq!(rig.output().contains("chose") && rig.output().ends_with("notes.txt"), !there, "{}", rig.output());
        rig.key(Key::Escape);
        rig.frames(2);
    }
    assert_eq!(std::fs::read_to_string(home.join("notes.txt")).unwrap(), "x", "nothing was written here");
}

/// The button must not use another folder than the one that stands there.
#[test]
fn a_folder_that_was_only_typed() {
    let mut rig = rig();
    let home = rig.pc.home.clone();
    pick(&mut rig, Wanted::Save, &home.join("new.txt"));
    rig.write("Folder", "~/Photos");
    rig.press("Save");
    until_seen(&mut rig, "2025/");
    assert!(!rig.app().sheets.is_empty() && !rig.output().contains("chose"));
    rig.press("Save");
    chose(&mut rig, home.join("Photos/new.txt"));
}

#[test]
fn a_name_that_is_a_folder_opens_it() {
    let mut rig = rig();
    let home = rig.pc.home.clone();
    pick(&mut rig, Wanted::Save, &home.join("Photos"));
    rig.press("Save");
    until_seen(&mut rig, "a.jpg");
    rig.write("Name", "gone/b.jpg");
    rig.key(Key::Enter);
    until_seen(&mut rig, "There is nothing with this name: ");
    rig.press("Cancel");
    assert!(rig.app().sheets.is_empty() && !rig.output().contains("chose"));
}
