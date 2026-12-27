// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The list of what is never touched.

mod common;

use common::{Rig, rig_with};
use crew::keep::{self, Kept, Kind};
use egui::Key;

fn rig() -> Rig {
    let prepare = |pc: crew::pc::Pc| {
        let write = |name: &str, text: &str| {
            let file = pc.home.join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        };
        write("My Photos/a.jpg", "x");
        write(".mozilla/firefox/abc.default/prefs.js", "x");
        write(".mozilla/firefox/abc.default/cookies.sqlite", "x");
        write(".mozilla/firefox/profiles.ini", "[Profile0]\nName=default\nIsRelative=1\nPath=abc.default\n");
        write(".local/share/applications/notes.desktop", "[Desktop Entry]\nType=Application\nName=My Notes\nExec=/usr/bin/true\n");
        write(".local/share/applications/other.desktop", "[Desktop Entry]\nType=Application\nName=Another\nExec=/usr/bin/true\n");
        write(".config/notes/x", "x");
        pc
    };
    let mut rig = rig_with(prepare, 1120.0, 800.0);
    rig.app().go_to("NEVER TOUCH");
    rig
}

fn seen(rig: &mut Rig, text: &str) {
    for _ in 0..500 {
        if rig.sees(text) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        rig.frames(1);
    }
    panic!("never saw {text} among {:?}", rig.buttons());
}

fn names(rig: &Rig) -> Vec<String> {
    keep::load(&rig.pc).unwrap().into_iter().map(|k| k.name).collect()
}

#[test]
fn a_folder() {
    let mut rig = rig();
    seen(&mut rig, "Nothing is on the list yet.");
    rig.press("Add a folder…");
    seen(&mut rig, "My Photos/");
    rig.press("My Photos/");
    rig.press("Choose");
    seen(&mut rig, "My Photos is on the list.");
    let photos = rig.pc.home.join("My Photos");
    let kept = keep::load(&rig.pc).unwrap();
    assert_eq!((kept.len(), kept[0].kind, kept[0].paths[0].as_path()), (1, Kind::Folder, photos.as_path()));
    assert!(keep::guard(&rig.pc).unwrap().covers(&photos.join("a.jpg")));
    assert!(rig.sees("FOLDER") && !rig.sees("It isn't there right now."));
    std::fs::rename(&photos, rig.pc.home.join("away")).unwrap();
    rig.app().go_to("CHECK-UP");
    rig.app().go_to("NEVER TOUCH");
    seen(&mut rig, "It isn't there right now. It is safe again as soon as it is back.");
}

#[test]
fn a_browser_and_an_app() {
    let mut rig = rig();
    seen(&mut rig, "Nothing is on the list yet.");
    rig.press("Add a browser…");
    seen(&mut rig, "Find in the list");
    rig.press("Cancel");
    seen(&mut rig, "Nothing is on the list yet.");
    assert!(rig.can_use("Add a browser…") && names(&rig).is_empty());
    rig.press("Add a browser…");
    seen(&mut rig, "Find in the list");
    rig.write("Find in the list", "firefox");
    rig.press("Add");
    seen(&mut rig, "Firefox is on the list.");
    rig.press("Add an app…");
    seen(&mut rig, "Find in the list");
    rig.write("Find in the list", "notes");
    rig.key(Key::Enter);
    seen(&mut rig, "My Notes is on the list.");
    assert_eq!(names(&rig), ["Firefox", "My Notes"]);
    assert!(rig.sees("~/.config/notes") && rig.sees("~/.mozilla"));
    rig.picture("never-touch");
    rig.press("Take off the list: Firefox");
    seen(&mut rig, "Firefox is off the list.");
    assert_eq!(names(&rig), ["My Notes"]);
}

#[test]
fn nothing_fits_what_was_typed() {
    let mut rig = rig();
    seen(&mut rig, "Nothing is on the list yet.");
    rig.press("Add an app…");
    seen(&mut rig, "Find in the list");
    rig.write("Find in the list", "zzz");
    assert!(!rig.can_use("Add"));
    rig.key(Key::Enter);
    assert!(!rig.app().sheets.is_empty());
    rig.key(Key::Escape);
    seen(&mut rig, "Nothing is on the list yet.");
    assert!(rig.app().sheets.is_empty());
}

#[test]
fn an_app_without_a_folder_says_so() {
    let mut rig = rig();
    let app = |id: &str, packages: &[&str]| Kept {
        kind: Kind::App,
        id: id.into(),
        name: id.into(),
        paths: vec![],
        packages: packages.iter().map(|p| p.to_string()).collect(),
        later: vec![],
    };
    keep::save(&rig.pc, &[app("plain", &["plain-package"]), app("bare", &[])]).unwrap();
    rig.app().go_to("CHECK-UP");
    rig.app().go_to("NEVER TOUCH");
    let folder = "No folder of it was found. If you know where it keeps your data, add that folder too.";
    seen(&mut rig, &format!("package plain-package. {folder}"));
    seen(&mut rig, &format!("could still remove the program. {folder}"));
}

#[test]
fn a_full_list_takes_nothing_more() {
    let mut rig = rig();
    let all: Vec<Kept> = (0..keep::MOST).map(|n| keep::folder(&rig.pc.home.join(format!("f{n}")))).collect();
    keep::save(&rig.pc, &all).unwrap();
    rig.app().go_to("CHECK-UP");
    rig.app().go_to("NEVER TOUCH");
    seen(&mut rig, "f199");
    rig.press("Add a folder…");
    seen(&mut rig, "My Photos/");
    rig.press("Choose");
    seen(&mut rig, "The list is full: it holds 200 entries.");
    assert_eq!(names(&rig).len(), 200);
}

#[test]
fn a_damaged_list_is_explained() {
    let mut rig = rig();
    let file = keep::file(&rig.pc);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "{broken").unwrap();
    rig.app().go_to("CHECK-UP");
    rig.app().go_to("NEVER TOUCH");
    seen(&mut rig, "The list is damaged, so this app deletes nothing at all right now.");
    assert!(!rig.can_use("Add a folder…") && !rig.can_use("Add an app…") && !rig.can_use("Add a browser…"));
    rig.press("Start a new list…");
    rig.asks("Start a new, empty list?");
    assert!(rig.output().contains("they are not protected."));
    rig.answer("n");
    assert!(keep::load(&rig.pc).is_err());
    rig.press("Start a new list…");
    rig.asks("Start a new, empty list?");
    rig.answer("y");
    seen(&mut rig, "Nothing is on the list yet.");
    assert!(rig.can_use("Add a folder…") && names(&rig).is_empty());
    assert_eq!(std::fs::read_to_string(file.with_file_name("never-touch.damaged.json")).unwrap(), "{broken");
}

#[test]
fn a_list_that_cannot_be_saved_says_so() {
    let mut rig = rig();
    seen(&mut rig, "Nothing is on the list yet.");
    let folder = keep::file(&rig.pc).parent().unwrap().to_path_buf();
    let _ = std::fs::remove_dir_all(&folder);
    rig.press("Add a folder…");
    seen(&mut rig, "My Photos/");
    std::fs::write(&folder, "a file where the folder should be").unwrap();
    rig.press("Choose");
    seen(&mut rig, "The list couldn't be saved: ");
}

#[test]
fn the_privacy_page_knows_of_a_change() {
    let mut rig = rig();
    seen(&mut rig, "Nothing is on the list yet.");
    let app = rig.app();
    app.pages.privacy.look(&mut app.bridge);
    rig.idle();
    assert!(!rig.app().pages.privacy.panel.list.rows.is_empty());
    rig.press("Add a browser…");
    seen(&mut rig, "Find in the list");
    rig.write("Find in the list", "firefox");
    rig.press("Add");
    seen(&mut rig, "Firefox is on the list.");
    assert!(rig.app().pages.privacy.about.contains("Your never-touch list has changed, and it already holds."));
    let app = rig.app();
    app.pages.privacy.look(&mut app.bridge);
    rig.idle();
    let page = &rig.app().pages.privacy;
    assert!(page.about.contains("On your never-touch list and left out: Firefox.") && !page.panel.list.rows.iter().any(|r| r.fix.app == "Firefox"));
}
