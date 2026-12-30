// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Profiles: making, running, changing and deleting them, and "Save as a profile" on other pages.

mod common;

use std::path::PathBuf;

use common::{Rig, alive, rig_with};
use crew::history::{self, Kind};
use crew::pc::Pc;
use crew::profiles::{self, Profile};
use crew::step::Fix;
use egui::accesskit::{Role, Toggled};
use egui::{Event, Key};
use egui_kittest::kittest::{NodeT, Queryable};
use tux_crew::rows::Group;

const NONE: &str = "There are none yet.";

fn put(pc: &Pc, path: &str) -> PathBuf {
    let path = pc.put(&format!("/home/alex/{path}"), "x".repeat(5000));
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(5 * 86400);
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(old).unwrap();
    path
}

/// A file in the Trash, and a small picture of one.
fn files(pc: &Pc) -> [PathBuf; 2] {
    put(pc, ".local/share/Trash/info/old.trashinfo");
    [put(pc, ".local/share/Trash/files/old"), put(pc, ".cache/thumbnails/normal/a.png")]
}

fn open_with(prepare: impl FnOnce(&Pc)) -> Rig {
    let all = |pc: Pc| {
        alive(&pc);
        prepare(&pc);
        pc
    };
    let mut rig = rig_with(all, 1120.0, 900.0);
    rig.app().go_to("PROFILES");
    rig.frames(3);
    rig
}

fn weekend(pc: &Pc) {
    let steps = [("trash", "Empty the Trash"), ("thumbnails", "Thumbnails")].map(|(a, b)| (a.to_string(), b.to_string()));
    profiles::save(pc, &[Profile { name: "Weekend".into(), steps: steps.into() }]).unwrap();
}

fn typed(rig: &mut Rig, text: &str) {
    rig.window.input_mut().events.push(Event::Text(text.into()));
    rig.frames(3);
}

fn names(rig: &Rig) -> Vec<String> {
    profiles::load(&rig.pc).unwrap().into_iter().map(|p| p.name).collect()
}

fn ids(profile: &Profile) -> Vec<&str> {
    profile.steps.iter().map(|(id, _)| id.as_str()).collect()
}

fn text(rig: &mut Rig) -> String {
    rig.app().pages.profiles.text.clone()
}

/// Opens a sheet by this button.
fn sheet(rig: &mut Rig, button: &str) {
    rig.press(button);
    rig.until("the steps can be chosen", |app| !app.sheets.is_empty());
}

#[test]
fn making_one() {
    let mut rig = open_with(|pc| drop(files(pc)));
    assert!(rig.sees(NONE), "{}", text(&mut rig));
    sheet(&mut rig, "New profile…");
    assert!(!rig.can_use("Save") && rig.sees("Give it a name."));
    rig.press("Empty the Trash");
    rig.press("Thumbnails");
    assert!(!rig.can_use("Save") && rig.sees("Give it a name."));
    rig.press("Name of the profile");
    typed(&mut rig, "Weekend");
    assert!(rig.can_use("Save") && rig.sees("2 steps ticked."), "{:?}", rig.buttons());
    rig.key(Key::Enter);
    rig.frames(4);
    assert_eq!(names(&rig), ["Weekend"]);
    assert_eq!(ids(&profiles::load(&rig.pc).unwrap()[0]), ["trash", "thumbnails"]);
    assert!(rig.app().sheets.is_empty() && rig.sees("\"Weekend\" is saved.") && rig.sees("2 steps") && !rig.sees("Last run"));
    rig.picture("profiles");
}

#[test]
fn cancel_and_escape_save_nothing() {
    let mut rig = open_with(|_| {});
    for way in 0..2 {
        sheet(&mut rig, "New profile…");
        typed(&mut rig, "Weekend");
        rig.press("Empty the Trash");
        assert!(rig.can_use("Save"), "the name has the keyboard at first");
        if way == 0 {
            rig.press("Cancel")
        } else {
            rig.key(Key::Escape)
        }
        rig.frames(3);
        assert!(rig.app().sheets.is_empty() && names(&rig).is_empty());
    }
}

#[test]
fn one_click_and_one_confirmation() {
    let mut rig = open_with(weekend);
    let old = files(&rig.pc);
    rig.press("Run the profile Weekend");
    rig.asks("Delete all of this?");
    assert!(old.iter().all(|f| f.exists()));
    rig.answer("y");
    rig.idle();
    assert!(!old.iter().any(|f| f.exists()), "{}", rig.output());
    assert!(rig.sees("Finished: 2 done") && rig.sees("Last run: "), "{}", rig.output());
    let run = &history::runs(&rig.pc)[0];
    assert!(run.kind == Kind::Profile && run.headline.starts_with("Weekend: ") && run.name == "Weekend", "{run:?}");
    assert!(!rig.can_use("Empty the Trash"), "what is done can't be ticked again");
    // what it did stays there when the page comes into view again
    rig.app().go_to("CHECK-UP");
    rig.frames(2);
    rig.app().go_to("PROFILES");
    rig.frames(2);
    assert!(rig.sees("Finished: 2 done"));
    // with nothing left, it says so and asks nothing
    rig.press("Run the profile Weekend");
    rig.idle();
    assert!(rig.sees("Nothing to do.") && !rig.app().bridge.prompt.is_open(), "{}", rig.output());
    // and it can run again
    let new = files(&rig.pc);
    rig.press("Run the profile Weekend");
    rig.asks("Delete all of this?");
    rig.answer("n");
    assert!(rig.sees("Cancelled. Nothing was changed.") && new.iter().all(|f| f.exists()));
}

#[test]
fn a_step_without_its_tick_is_left_out() {
    let mut rig = open_with(weekend);
    let [trash, picture] = files(&rig.pc);
    rig.press("Run the profile Weekend");
    rig.asks("Delete all of this?");
    rig.answer("n");
    assert!(!rig.sees("A step without a tick is left out"));
    rig.press("Empty the Trash");
    assert!(rig.sees("A step without a tick is left out until you close the app."));
    rig.press("Run the profile Weekend");
    rig.asks("Delete all of this?");
    assert!(rig.output().contains("  1. Thumbnails"), "{}", rig.output());
    rig.answer("n");
    // also when another one is made
    let mut all = profiles::load(&rig.pc).unwrap();
    all.push(Profile { name: "Other".into(), ..all[0].clone() });
    profiles::save(&rig.pc, &all).unwrap();
    rig.app().go_to("ACCOUNTS");
    rig.frames(3);
    rig.app().go_to("PROFILES");
    rig.frames(3);
    assert!(rig.buttons().contains(&"Run the profile Other".to_string()));
    rig.press("Run the profile Weekend");
    rig.asks("Delete all of this?");
    let text = rig.output();
    let last = &text[text.rfind("WHAT WILL HAPPEN").unwrap_or(0)..];
    assert!(last.contains("  1. Thumbnails"), "{last}");
    rig.answer("n");
    // and under another name
    rig.press("Change the profile Weekend");
    rig.until("the steps can be chosen", |app| !app.sheets.is_empty());
    rig.write("Name of the profile", "Sunday");
    rig.press("Save");
    rig.until_sees("\"Sunday\" is saved.");
    rig.press("Run the profile Sunday");
    rig.asks("Delete all of this?");
    let text = rig.output();
    assert!(text[text.rfind("WHAT WILL HAPPEN").unwrap_or(0)..].contains("  1. Thumbnails"), "{text}");
    rig.answer("y");
    rig.idle();
    assert!(trash.exists() && !picture.exists(), "{}", rig.output());
}

#[test]
fn the_steps_can_be_seen_before_it_runs() {
    let mut rig = open_with(|pc| {
        let steps = vec![("trash".to_string(), "Empty the Trash".to_string()), ("x".to_string(), "Odd\nname\u{202e}".to_string())];
        profiles::save(pc, &[Profile { name: "One\u{202e}".into(), steps: steps.clone() }, Profile { name: "Two".into(), steps }]).unwrap();
    });
    assert!(!rig.sees("Odd"));
    rig.press("Show the steps of One?");
    assert!(rig.sees("Odd?name?") && rig.sees("Empty the Trash"));
    rig.press("Run the profile Two");
    rig.idle();
    assert!(rig.sees("Left out, because they aren't on this PC now or are on your never-touch list: Odd?name?."), "{}", rig.output());
}

#[test]
fn steps_that_this_pc_doesnt_have_now() {
    let mut rig = open_with(|pc| {
        let steps = [("trash", "Empty the Trash"), ("gone-cache", "Gone browser: Cache")].map(|(a, b)| (a.to_string(), b.to_string()));
        let gone = Profile { name: "Gone".into(), steps: vec![steps[1].clone()] };
        profiles::save(pc, &[Profile { name: "Weekend".into(), steps: steps.into() }, gone]).unwrap();
    });
    sheet(&mut rig, "Change the profile Weekend");
    assert!(rig.sees("and kept in the profile: Gone browser: Cache.") && rig.sees("2 steps ticked."));
    rig.press("Thumbnails");
    rig.press("Save");
    let all = profiles::load(&rig.pc).unwrap();
    assert_eq!(all.len(), 2);
    let mut kept = ids(&all[0]);
    kept.sort();
    assert_eq!(kept, ["gone-cache", "thumbnails", "trash"], "changing it doesn't lose what isn't here");
    rig.press("Run the profile Gone");
    rig.idle();
    assert!(rig.sees("None of its steps apply to this PC right now.") && !rig.app().bridge.prompt.is_open());
}

#[test]
fn what_is_ticked_elsewhere_can_be_kept() {
    let mut rig = open_with(weekend);
    rig.app().go_to("CHECK-UP");
    let new = |id: &str, title: &str| Fix { group: "main".into(), ..Fix::admin(id, title, "") };
    let fixes = vec![new("upgrade", "Install system updates"), new("clean", "Clear the cache"), new("odd", "Something odd")];
    let ticked = ["upgrade".to_string(), "odd".to_string()].into();
    rig.app().pages.checkup.panel.list.fill(fixes, vec![Group::new("main", "", "")], &ticked);
    rig.frames(2);
    sheet(&mut rig, "Save as a profile…");
    assert!(rig.sees("1 step ticked.") || rig.sees("Give it a name."));
    assert!(rig.sees("These steps can't be part of a profile, and are left out: Something odd."));
    typed(&mut rig, "weekend");
    assert!(rig.sees("There is already a profile with this name.") && !rig.can_use("Save"));
    typed(&mut rig, " 2");
    rig.press("Save");
    assert!(rig.sees("\"weekend 2\" is saved."), "it goes to the page");
    let all = profiles::load(&rig.pc).unwrap();
    assert_eq!((all.len(), ids(&all[1])), (2, vec!["upgrade"]));
}

#[test]
fn deleting_one_asks_first() {
    let mut rig = open_with(weekend);
    for (say, left) in [("n", 1), ("y", 0)] {
        rig.press("Delete the profile Weekend");
        rig.asks("Delete the profile \"Weekend\"?");
        rig.answer(say);
        assert_eq!(names(&rig).len(), left);
    }
    assert!(rig.sees("\"Weekend\" is deleted.") && !rig.can_use("Run the profile Weekend"));
}

#[test]
fn a_damaged_file_is_said_and_nothing_is_lost() {
    let mut rig = open_with(weekend);
    let folder = crew::names::config(&rig.pc);
    std::fs::write(folder.join("profiles.json"), "{").unwrap();
    // also when somebody wants to keep something from another page
    rig.app().go_to("CHECK-UP");
    rig.app().new_profile(vec![("trash".into(), "Empty the Trash".into())]);
    rig.frames(3);
    assert!(rig.sees("The file with your profiles is damaged.") && !rig.can_use("New profile…"));
    rig.press("Start again…");
    rig.asks("Start with an empty list of profiles?");
    rig.answer("y");
    rig.idle();
    assert!(names(&rig).is_empty() && rig.can_use("New profile…") && rig.sees(NONE));
    let kept = std::fs::read_dir(folder).unwrap().flatten().filter(|f| f.file_name().to_string_lossy().starts_with("profiles-damaged-"));
    assert_eq!(kept.count(), 1);
}

/// Two cards can show the same step, and each has its own box for it.
#[test]
fn the_same_step_in_two_profiles() {
    let mut rig = open_with(|pc| {
        files(pc);
        let steps = vec![("trash".to_string(), "Empty the Trash".to_string())];
        profiles::save(pc, &["Weekend", "Other"].map(|name| Profile { name: name.into(), steps: steps.clone() })).unwrap();
    });
    for name in ["Weekend", "Other"] {
        rig.press(&format!("Run the profile {name}"));
        rig.asks("Delete all of this?");
        rig.answer("n");
        rig.idle();
    }
    let ticked = |rig: &Rig| -> Vec<bool> {
        let all = rig.window.get_all_by_role_and_label(Role::CheckBox, "Empty the Trash");
        all.map(|one| one.accesskit_node().toggled() == Some(Toggled::True)).collect()
    };
    assert_eq!(ticked(&rig), [true, true]);
    for (n, after) in [(0, [false, true]), (1, [false, false])] {
        let place = rig.window.get_all_by_role_and_label(Role::CheckBox, "Empty the Trash").nth(n).unwrap().rect();
        rig.click_with(place.left_center() + egui::vec2(8.0, 0.0), egui::PointerButton::Primary);
        assert_eq!(ticked(&rig), after);
    }
}
