// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The list of past runs.

mod common;

use common::{Rig, rig};
use crew::history::{self, Kind, Run};
use crew::step::{Fix, ended, job};
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use tux_crew::run;

fn open(rig: &mut Rig) {
    rig.app().go_to("CHECK-UP");
    rig.app().go_to("HISTORY");
    seen(rig, "Freed is what each disk");
}

fn seen(rig: &mut Rig, text: &str) {
    for _ in 0..200 {
        if rig.sees(text) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        rig.frames(1);
    }
    panic!("never saw {text}");
}

fn count(rig: &Rig, name: &str) -> usize {
    rig.buttons().iter().filter(|b| b.starts_with(name)).count()
}

fn fill(rig: &Rig) {
    let pc = &rig.pc;
    let old: Vec<Run> = (0..60)
        .map(|n| Run { at: 1000 + n, freed: Some(1000), ..Run::new(pc, Kind::Privacy, "1 done in a moment.", "  DONE     Thumbnails", "/gone") })
        .collect();
    history::add(pc, &old);
    let log = pc.log_dir().join("1.log");
    std::fs::create_dir_all(pc.log_dir()).unwrap();
    std::fs::write(&log, "x").unwrap();
    let fixes =
        Run { at: 9000, freed: Some(30_000_000), ..Run::new(pc, Kind::Fixes, "1 done.", "  DONE     Empty the Trash\n", log.display().to_string()) };
    history::add(pc, &[fixes]);
    let result = r#"{"at": 5000, "headline": "2 done, 1 failed.", "attention": ["Restart the PC."], "text": "Needs you:\n  Restart the PC.", "log": "/gone", "failed": 1, "freed": 2000000}"#;
    std::fs::create_dir_all(history::results(pc)).unwrap();
    std::fs::write(history::results(pc).join("5000.json"), result).unwrap();
}

#[test]
fn an_empty_history_says_so() {
    let mut rig = rig();
    open(&mut rig);
    seen(&mut rig, "No run yet. Each time you apply fixes");
    assert!(!rig.can_use("Delete the whole history…"));
}

#[test]
fn newest_first_and_fifty_at_a_time() {
    let mut rig = rig();
    fill(&rig);
    open(&mut rig);
    seen(&mut rig, "62 runs, ");
    let first: Vec<String> = rig
        .window
        .query_all_by(|n| n.role() == Role::Label && n.value().is_some_and(|v| v.contains(" done")))
        .filter_map(|n| n.accesskit_node().value())
        .take(3)
        .collect();
    assert_eq!(
        first,
        ["Fixes: 1 done. Freed 28.6 MB.", "Scheduled run: 2 done, 1 failed. Freed 1.9 MB.", "Privacy: 1 done in a moment. Freed 1000 B."]
    );
    assert!(rig.sees("FAIL") && rig.sees("freed in total."));
    assert_eq!((count(&rig, "Details: "), count(&rig, "Open the log: ")), (50, 1), "only a log that is there can be opened");
    let name = rig.buttons().into_iter().find(|b| b.starts_with("Details: ")).unwrap();
    rig.press(&name);
    assert!(rig.sees("DONE     Empty the Trash"));
    rig.picture("history");
    let log = rig.buttons().into_iter().find(|b| b.starts_with("Open the log: ")).unwrap();
    rig.press(&log);
    assert!(rig.app().bridge.opened[0].ends_with("1.log"));
    rig.press("Show older runs");
    assert_eq!(count(&rig, "Details: "), 62);
    assert!(!rig.can_use("Show older runs"));
    rig.press("Which runs");
    rig.press("Scheduled run");
    assert!(rig.sees("1 run, 1.9 MB freed in total."));
    assert_eq!(count(&rig, "Details: "), 1);
    // what goes is more than what is in view
    rig.press("Delete the whole history…");
    rig.asks("Delete the whole history?");
    assert!(rig.output().contains("All 62 runs of every kind are deleted, not only those that are shown.") && rig.warned("This can't be undone."));
    rig.answer("n");
}

/// The same as with the mouse: the list closes, and the keyboard is where it was.
#[test]
fn choosing_with_the_keyboard() {
    let mut rig = rig();
    fill(&rig);
    open(&mut rig);
    seen(&mut rig, "62 runs, ");
    let has_it = |rig: &Rig| rig.window.get_by_role_and_label(Role::ComboBox, "Which runs").accesskit_node().is_focused();
    let is_open = |rig: &Rig| rig.window.query_by_role_and_label(Role::ListBoxOption, "Scheduled run").is_some();
    rig.window.get_by_role_and_label(Role::ComboBox, "Which runs").focus();
    rig.frames(2);
    rig.key(egui::Key::Enter);
    rig.frames(3);
    assert!(is_open(&rig));
    rig.key(egui::Key::Escape);
    rig.frames(3);
    assert!(!is_open(&rig) && has_it(&rig));
    rig.key(egui::Key::Enter);
    rig.frames(3);
    rig.window.get_by_role_and_label(Role::ListBoxOption, "Scheduled run").focus();
    rig.frames(2);
    rig.key(egui::Key::Enter);
    rig.frames(3);
    assert!(rig.sees("1 run, 1.9 MB freed in total.") && !is_open(&rig) && has_it(&rig));
}

#[test]
fn what_is_open_stays_open() {
    let mut rig = rig();
    fill(&rig);
    open(&mut rig);
    seen(&mut rig, "62 runs, ");
    rig.press("Show older runs");
    let name = rig.buttons().into_iter().find(|b| b.starts_with("Details: ")).unwrap();
    rig.press(&name);
    history::add(&rig.pc, &[Run { at: 9500, ..Run::new(&rig.pc, Kind::Fixes, "2 done.", "  DONE     Clear the cache", "/gone") }]);
    rig.app().go_to("CHECK-UP");
    open(&mut rig);
    seen(&mut rig, "63 runs, ");
    assert!(rig.sees("DONE     Empty the Trash") && !rig.sees("DONE     Clear the cache"));
    assert_eq!(count(&rig, "Details: "), 63);
}

#[test]
fn clearing_asks_first_and_keeps_the_logs() {
    let mut rig = rig();
    fill(&rig);
    open(&mut rig);
    seen(&mut rig, "62 runs, ");
    rig.press("Delete the whole history…");
    rig.asks("Delete the whole history?");
    assert!(rig.output().contains("This also empties Past runs on the Schedule page.") && rig.output().contains("This can't be undone."));
    rig.answer("n");
    assert_eq!(history::runs(&rig.pc).len(), 62);
    rig.press("Delete the whole history…");
    rig.asks("Delete the whole history?");
    rig.answer("y");
    seen(&mut rig, "No run yet");
    open(&mut rig);
    seen(&mut rig, "No run yet"); // the scheduled runs stay away too
    assert!(history::runs(&rig.pc).is_empty());
    assert!(rig.pc.log_dir().join("1.log").exists());
}

#[test]
fn what_cannot_be_cleared_is_said() {
    let mut rig = rig();
    fill(&rig);
    open(&mut rig);
    seen(&mut rig, "62 runs, ");
    std::fs::create_dir_all(history::results(&rig.pc).join("6000.json")).unwrap(); // a folder can't be deleted like a file
    rig.press("Delete the whole history…");
    rig.asks("Delete the whole history?");
    rig.answer("y");
    seen(&mut rig, "It couldn't be deleted: ");
}

#[test]
fn a_repair_that_fails_is_shown_at_once() {
    let mut rig = rig();
    open(&mut rig);
    let broken = Fix::own("x", "Try it", "", job(|_, _| ended::FAILED));
    run::run_one_fix(&mut rig.app().bridge, &broken, |_| {});
    rig.until("it runs or asks", |app| app.bridge.job.is_some() || app.bridge.prompt.is_open());
    if rig.app().bridge.prompt.is_open() {
        rig.frames(8);
        rig.answer("y");
    }
    rig.idle();
    seen(&mut rig, "Try it: failed");
    assert_eq!(count(&rig, "Details: "), 1);
}
