// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Clipboard, with a made-up clipboard manager.

mod common;

use std::sync::{Arc, Mutex};

use common::rig_with;

#[test]
fn shown_on_request_and_cleared() {
    let there = Arc::new(Mutex::new(vec!["12\thunter2", "11\tan address"]));
    let mut rig = rig_with(
        move |pc| {
            pc.answers(move |cmd| {
                let mut there = there.lock().unwrap();
                match cmd {
                    ["cliphist", "wipe"] => there.clear(),
                    ["cliphist", "delete"] => drop(there.remove(1)),
                    ["cliphist", "list"] => return Some((0, there.join("\n"))),
                    ["cliphist"] => {}
                    _ => return None,
                }
                Some((0, String::new()))
            })
        },
        1120.0,
        1000.0,
    );
    rig.app().go_to("CLIPBOARD");
    rig.read("the page has looked", |lines| lines == ["cliphist, 2 entries"]);
    rig.picture("clipboard1");
    assert!(!rig.sees("hunter2"));
    rig.press("Show what is in it");
    rig.read("it is shown", |lines| lines.len() == 3);
    rig.picture("clipboard2");
    rig.choose("an address");
    rig.press("Delete this entry…");
    rig.asks("Delete one entry of the clipboard history?");
    rig.answer("y");
    rig.read("it is gone", |lines| lines.len() == 2);
    rig.picture("clipboard3");
    rig.press("Hide it again");
    rig.read("it is hidden", |lines| lines == ["cliphist, 1 entry"]);
    rig.press("Show what is in it");
    rig.read("it is shown again", |lines| lines.len() == 2);
    rig.app().go_to("HISTORY");
    rig.frames(2);
    rig.app().go_to("CLIPBOARD");
    rig.read("it is hidden when the page was left", |lines| lines == ["cliphist, 1 entry"]);
    rig.press("Delete the whole history…");
    rig.asks("Clear the clipboard history?");
    assert!(rig.warned("  cliphist: 1 entry"), "{}", rig.output());
    rig.answer("y");
    rig.read("all is gone", |lines| lines == ["cliphist, 0 entries"]);
    assert!(rig.output().contains("cliphist: 1 entry is gone.") && !rig.output().contains("hunter2") && !rig.output().contains("address"));
}

/// What can't be read is in the question too, because it is cleared with the rest.
#[test]
fn a_history_that_cannot_be_read() {
    let broken = Arc::new(Mutex::new(true));
    let mut rig = rig_with(
        move |pc| {
            for (file, text) in [("cliphist/db", "x"), ("clipman.json", r#"["one"]"#)] {
                let file = if file.contains('/') { pc.home.join(".cache").join(file) } else { pc.data_home().join(file) };
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, text).unwrap();
            }
            let json = pc.data_home().join("clipman.json");
            pc.answers(move |cmd| {
                let mut broken = broken.lock().unwrap();
                match cmd {
                    ["cliphist", "list"] => return Some((i32::from(*broken), String::new())),
                    ["cliphist", "wipe"] => *broken = false,
                    ["clipman", "clear", "--all"] => std::fs::write(&json, "[]").unwrap(),
                    ["cliphist" | "clipman"] => {}
                    _ => return None,
                }
                Some((0, String::new()))
            })
        },
        1120.0,
        1000.0,
    );
    rig.app().go_to("CLIPBOARD");
    rig.read("the page has looked", |lines| lines == ["cliphist, Can't be read", "clipman, 1 entry"]);
    rig.press("Delete the whole history…");
    rig.asks("Clear the clipboard history?");
    assert!(rig.warned("cliphist: can't be read, and is cleared as well") && rig.warned("clipman: 1 entry"), "{}", rig.output());
    rig.answer("y");
    rig.read("both are empty", |lines| lines == ["cliphist, 0 entries", "clipman, 0 entries"]);
}

/// Clearing can still work when nothing could be read at all.
#[test]
fn nothing_but_a_history_that_cannot_be_read() {
    let mut rig = rig_with(
        |pc| {
            let file = pc.home.join(".cache/cliphist/db");
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "x").unwrap();
            pc.answers(|cmd| match cmd {
                ["cliphist", "list"] => Some((1, String::new())),
                ["cliphist", ..] => Some((0, String::new())),
                _ => None,
            })
        },
        1120.0,
        1000.0,
    );
    rig.app().go_to("CLIPBOARD");
    rig.read("the page has looked", |lines| lines == ["cliphist, Can't be read"]);
    assert!(rig.can_use("Delete the whole history…") && !rig.sees("Show the entries"));
}

#[test]
fn no_page_without_a_manager() {
    let mut rig = rig_with(|pc| pc, 1120.0, 1000.0);
    let parts = rig.app().all_parts();
    assert!(!parts.contains(&"CLIPBOARD") && !parts.contains(&"BLUETOOTH") && parts.contains(&"NETWORK"), "{parts:?}");
}
