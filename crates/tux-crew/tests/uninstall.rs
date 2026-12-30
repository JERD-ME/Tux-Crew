// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Installed apps: the list, the questions, and what is run in the end.

mod common;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use common::{Rig, alive, rig_with};
use crew::pc::Pc;
use crew::{history, keep};

type Gone = Arc<Mutex<Vec<&'static str>>>;

/// Paint with two entries in the menu, Extra which needs it, and a Flatpak and a Snap app.
fn packages(pc: Pc, gone: &Gone) -> Pc {
    pc.put("/etc/os-release", "NAME=Debian\nPRETTY_NAME=\"Debian 14\"\nID=debian\n");
    for (id, name) in [("paint", "Paint"), ("paint-batch", "Paint for many"), ("extra", "Extra\u{202e}")] {
        pc.put(&format!("/usr/share/applications/{id}.desktop"), format!("[Desktop Entry]\nType=Application\nName={name}\nExec={id}\n"));
    }
    alive(&pc);
    let gone = gone.clone();
    pc.answers(move |cmd| {
        let there = |name: &&str| !gone.lock().unwrap().contains(name);
        let owner = |file: &str| if file.contains("/extra") { "extra" } else { "paint" };
        Some(match cmd {
            ["apt-get" | "dpkg-query" | "flatpak" | "snap"] => (0, String::new()),
            ["dpkg-query", "-S", files @ ..] => (0, files.iter().map(|f| format!("{}: {f}\n", owner(f))).collect()),
            ["dpkg-query", "-L", name] => (0, format!("/bin/{name}\n")),
            ["dpkg-query", "-W", "-f", "${Package}\\n"] => (0, "paint\nextra\ndpkg\nbash".into()),
            ["dpkg-query", "-W", "-f", _, names @ ..] => {
                (0, names.iter().filter(|n| there(n)).map(|n| format!("{n}\t1.0\t{}\tii \n", if *n == "paint" { 5000 } else { 20 })).collect())
            }
            ["flatpak", "list", .., "--columns=application"] => (0, "org.example.Draw\n".into()),
            ["flatpak", "list", ..] => (0, "user\torg.example.Draw/x86_64/stable\tDraw\t3.1\t12.5\u{a0}MB\n".into()),
            ["flatpak", "ps", ..] => (0, String::new()),
            ["flatpak", "uninstall", ..] => (1, "error: no".into()),
            ["flatpak", "mask", "--user"] if !gone.lock().unwrap().contains(&"mask") => (0, "  app/org.example.Draw/x86_64/stable\n".into()),
            ["flatpak", "info", _, "--show-origin", _] => (0, "flathub\n".into()),
            ["flatpak", "info", _, "--show-commit", _] => (0, "c".repeat(64)),
            ["flatpak", "remote-info", "--log", "--user", "flathub", "app/org.example.Draw/x86_64/stable"] => (0, LOG.into()),
            ["snap", "list", "--all", "todo"] => (0, TODO.into()),
            ["snap", "info", ..] => (0, CHANNELS.into()),
            ["snap", "refresh", "--time"] => (0, "timer: 00:00~24:00/4\nlast: today at 08:12 CST\nnext: today at 14:40 CST\n".into()),
            ["snap", "connections", "todo"] => (0, "Interface Plug Slot Notes\ncamera todo:camera - -\nnetwork todo:network :network -\n".into()),
            ["snap", "list"] => (0, "Name Version Rev Tracking Publisher Notes\ntodo 5.1 7 latest/stable someone -\n".into()),
            _ => return None,
        })
    })
}

const LOG: &str = "        ID: org.example.Draw\n    Commit: cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc\n   Subject: Update to \
     3.1\n      Date: 2026-12-01 10:00:00 +0000\n   History:\n\n    Commit: bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\n   \
     Subject: Update to 3.0 (a much longer text about what has changed in it)\n      Date: 2026-10-05 10:00:00 +0000\n\n    Commit: \
     aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n   Subject: Update to 2.9\n      Date: 2026-08-01 10:00:00 +0000\n";
const TODO: &str = "Name Version Rev Tracking Publisher Notes\ntodo 5.0 6 latest/stable someone disabled\ntodo 5.1 7 latest/stable someone -\n";
const CHANNELS: &str = "name: todo\ntracking: latest/stable\nchannels:\n  latest/stable: 5.1 2026-11-01 (7) 90MB -\n  latest/candidate: ^\n  latest/beta: \
     6.0-b1 2026-12-01 (9) 91MB -\n  latest/edge: ^\ninstalled: 5.1 (7) 90MB -\n";

fn put(rig: &Rig, path: &str) -> PathBuf {
    rig.pc.put(&format!("/home/alex/{path}"), "x".repeat(5000))
}

fn open() -> (Rig, Gone) {
    let gone = Gone::default();
    let mut rig = rig_with(|pc| packages(pc, &gone), 1120.0, 800.0);
    rig.app().go_to("INSTALLED APPS");
    looked(&mut rig);
    rig.helper.say("preview-uninstall paint", 0, &["paint  1.0", "paint-lib  1.0", "extra  1.0", "# Settings in /etc stay."]);
    (rig, gone)
}

fn looked(rig: &mut Rig) {
    rig.until("the list is there", |app| app.pages.uninstall.found.is_some() && !app.bridge.out.text().contains("never"));
    rig.frames(3);
}

fn outcome(rig: &mut Rig) -> String {
    rig.app().pages.uninstall.panel.outcome.clone()
}

const PAINT: &str = "Paint, Also: Paint for many, Package paint, 1.0, 4.9 MB";

#[test]
fn the_list() {
    let (mut rig, _) = open();
    assert!(rig.sees("4 apps. Pick one to see what would go."), "{:?}", rig.buttons());
    assert!(!rig.can_use("Uninstall…") && rig.sees("AppImages and games of a launcher aren't listed"));
    let paint = rig.buttons().into_iter().find(|b| b.starts_with("Paint")).unwrap();
    assert_eq!(paint, PAINT, "a package with two entries in the menu is one line");
    rig.picture("uninstall");
    assert!(rig.buttons().iter().any(|b| b.starts_with("Extra, Package extra")), "{:?}", rig.buttons());
    // the box finds it by its other name
    rig.press("Find an app");
    rig.window.input_mut().events.push(egui::Event::Text("many PAINT".into()));
    rig.frames(3);
    assert!(rig.can_use(PAINT) && !rig.buttons().iter().any(|b| b.starts_with("Draw") || b.starts_with("Extra")));
    rig.press(PAINT);
    assert!(rig.can_use("Uninstall…"));
    // what can't be seen isn't chosen either
    rig.press("Find an app");
    rig.window.input_mut().events.push(egui::Event::Text("x".into()));
    rig.frames(3);
    assert!(!rig.can_use("Uninstall…"));
}

#[test]
fn it_sorts_by_what_is_pressed() {
    let (mut rig, _) = open();
    let names = |rig: &Rig| -> Vec<String> {
        let all = rig.buttons().into_iter().filter_map(|b| Some(b.split_once(", ")?.0.to_string()));
        all.filter(|b| ["Draw", "Extra", "Paint", "todo"].contains(&b.as_str())).collect()
    };
    assert_eq!(names(&rig), ["Draw", "Extra", "Paint", "todo"]);
    rig.press("Size");
    assert_eq!(names(&rig)[..2], ["Draw", "Paint"], "the largest first");
    rig.press("App");
    rig.press("App, from low to high");
    assert_eq!(names(&rig), ["todo", "Paint", "Extra", "Draw"]);
}

#[test]
fn what_is_never_touched_stays() {
    let (mut rig, _) = open();
    rig.press(PAINT);
    let paint =
        keep::Kept { kind: keep::Kind::App, id: "paint".into(), name: "Paint".into(), paths: vec![], packages: vec!["paint".into()], later: vec![] };
    keep::save(&rig.pc, &[paint]).unwrap();
    let app = rig.app();
    app.pages.uninstall.list_changed(&mut app.bridge);
    rig.until("the list is new", |app| app.pages.uninstall.chosen().is_some_and(|i| i.stays.is_some()));
    assert!(!rig.can_use("Uninstall…") && rig.sees("Paint stays: ") && rig.sees("Package paint, never touch"), "{:?}", rig.buttons());
    keep::save(&rig.pc, &[]).unwrap();
    let app = rig.app();
    app.pages.uninstall.list_changed(&mut app.bridge);
    rig.until("the list is new", |app| app.pages.uninstall.chosen().is_some_and(|i| i.stays.is_none()));
    assert!(rig.can_use("Uninstall…") && !rig.sees("Paint stays: "));
}

#[test]
fn a_no_changes_nothing() {
    let (mut rig, _) = open();
    let cache = put(&rig, ".cache/paint/a");
    rig.press(PAINT);
    rig.press("Uninstall…");
    rig.asks("Uninstall Paint?");
    let text = rig.output();
    for part in [
        "UNINSTALL\n\nThis also uninstalls: Extra.",
        "3 packages will be removed.",
        "  paint  1.0\n  paint-lib  1.0\n  extra  1.0",
        "\n\nSettings in /etc stay.",
    ] {
        assert!(text.contains(part), "{part} is missing in\n{text}");
    }
    rig.answer("n");
    assert_eq!(outcome(&mut rig), "Cancelled. Nothing was changed.");
    assert!(cache.exists() && !rig.app().bridge.prompt.is_open());
    assert_eq!(rig.helper.asked(), ["who", "preview-uninstall paint"]);
    assert!(history::runs(&rig.pc).is_empty());
}

#[test]
fn closing_the_window_between_the_questions_changes_nothing() {
    let (mut rig, _) = open();
    let cache = put(&rig, ".cache/paint/a");
    rig.press(PAINT);
    rig.press("Uninstall…");
    rig.asks("Uninstall Paint?");
    rig.answer("y");
    rig.asks("Delete this as well?");
    assert!(!rig.app().may_close());
    rig.frames(4);
    assert!(rig.app().may_close() && cache.exists());
    assert_eq!(outcome(&mut rig), "Cancelled. Nothing was changed.");
    assert_eq!(rig.helper.asked(), ["who", "preview-uninstall paint"]);
}

#[test]
fn the_app_goes_and_only_the_files_that_were_agreed_to() {
    let (mut rig, gone) = open();
    let (cache, data) = (put(&rig, ".cache/paint/a"), put(&rig, ".config/paint/work"));
    rig.press("Find an app");
    rig.window.input_mut().events.push(egui::Event::Text("paint".into()));
    rig.frames(3);
    rig.press(PAINT);
    rig.press("Uninstall…");
    rig.asks("Uninstall Paint?");
    rig.answer("y");
    rig.asks("Delete this as well?");
    assert!(rig.output().contains("  Cache: ~/.cache/paint  "), "{}", rig.output());
    rig.answer("y");
    rig.asks("Delete these settings and data for good?");
    assert!(rig.output().contains("Deleted, they can't be brought back.\n\n  ~/.config/paint  "), "{}", rig.output());
    gone.lock().unwrap().extend(["paint", "extra"]);
    rig.answer("n");
    rig.idle();
    rig.until("the list is new", |app| app.pages.uninstall.found.as_ref().is_some_and(|all| !all.iter().any(|i| i.key == "paint")));
    assert!(rig.helper.asked().contains(&"uninstall paint".into()), "{:?}", rig.helper.asked());
    assert!(!cache.exists() && data.exists(), "{} {} {}", cache.exists(), data.exists(), rig.output());
    assert!(outcome(&mut rig).starts_with("Finished: 2 done"), "{}", outcome(&mut rig));
    assert!(rig.sees("Finished: 2 done"), "the new list doesn't take away what came out");
    let run = &history::runs(&rig.pc)[0];
    assert!(run.kind == history::Kind::Uninstall && run.text.contains("Uninstall Paint"), "{run:?}");
    let log = std::fs::read_to_string(&run.log).unwrap();
    assert!(log.contains("Approved list:\n  paint  1.0\n  paint-lib  1.0"), "{log}");
    assert!(rig.sees("2 apps."), "the box is empty again");
}

#[test]
fn what_the_system_needs_is_refused() {
    let (mut rig, _) = open();
    rig.helper.say("preview-uninstall paint", 4, &["Refused: the system needs paint-lib"]);
    rig.press(PAINT);
    rig.press("Uninstall…");
    rig.idle();
    assert!(rig.sees("Refused: the system needs paint-lib") && !rig.app().bridge.prompt.is_open());
    rig.press("todo, Snap, 5.1");
    assert!(!rig.sees("Refused"), "that was about another app");
}

#[test]
fn one_that_fails_says_so_and_can_be_tried_again() {
    let (mut rig, _) = open();
    let draw = rig.buttons().into_iter().find(|b| b.starts_with("Draw")).unwrap();
    rig.press(&draw);
    rig.press("Uninstall…");
    rig.asks("Uninstall Draw?");
    let text = rig.output();
    assert!(text.contains("This Flatpak app will be removed:\n  org.example.Draw  3.1") && text.contains("What it shared with other"), "{text}");
    rig.answer("y");
    rig.idle();
    rig.frames(20);
    assert!(rig.output().contains("Nothing that clearly belongs only to it was found in your home folder."), "{}", rig.output());
    assert!(outcome(&mut rig).contains("Failed: Uninstall Draw"), "{}", outcome(&mut rig));
    assert!(rig.sees("Failed: Uninstall Draw") && rig.helper.asked().is_empty(), "no password for that");
    rig.press("Try failed steps again");
    rig.asks("Uninstall Draw?");
}

#[test]
fn another_package_manager_is_waited_for() {
    let (mut rig, _) = open();
    rig.helper.say("who", 0, &["apt|75|other|install"]);
    rig.press(PAINT);
    rig.press("Uninstall…");
    rig.asks("Wait until it has finished?");
    rig.helper.say("who", 0, &[]);
    rig.answer("y");
    rig.asks("Uninstall Paint?");
}

#[test]
fn a_system_that_comes_as_one_image() {
    let gone = Gone::default();
    let prepare = |pc: Pc| {
        pc.put("/run/ostree-booted", "");
        packages(pc, &gone)
    };
    let mut rig = rig_with(prepare, 520.0, 900.0);
    rig.app().go_to("INSTALLED APPS");
    looked(&mut rig);
    assert!(rig.sees("comes as one image") || rig.sees("come as one image"));
    assert!(!rig.buttons().iter().any(|b| b.starts_with("Paint")) && rig.sees("2 apps."), "{:?}", rig.buttons());
}

// ---------- Flatpak and Snap apps ----------

const DRAW: &str = "Draw, Flatpak, updates held, 3.1, 11.9 MB";

fn of(rig: &mut Rig, name: &str) -> String {
    let line = rig.buttons().into_iter().find(|b| b.starts_with(&format!("{name}, "))).unwrap();
    rig.press(&line);
    line
}

#[test]
fn a_flatpak_app_goes_back_and_its_updates_are_held() {
    let (mut rig, gone) = open();
    put(&rig, ".var/app/org.example.Draw/data/a");
    put(&rig, ".var/app/org.example.Draw/cache/b");
    rig.press("Rescan");
    rig.read("it is measured", |lines| lines.iter().any(|line| line.starts_with(DRAW) && line.ends_with("16 KB")));
    let line = of(&mut rig, "Draw");
    assert!(line.starts_with(DRAW) && line.ends_with("16 KB"), "{line}");
    assert!(rig.sees("The app takes 11.9 MB, its settings and data 16 KB, of that 8 KB cache."), "{:?}", rig.lines());
    assert!(!rig.can_use("Channel…") && rig.can_use("Permissions"));
    // held: allow again
    rig.press("Allow updates again…");
    rig.asks("Allow updates of Draw again?");
    gone.lock().unwrap().push("mask");
    rig.answer("y");
    rig.until("it is new", |app| app.pages.uninstall.chosen().is_some_and(|i| !i.held));
    // back
    rig.press("Older version…");
    rig.until("the versions are there", |app| app.pages.uninstall.is_filling());
    rig.frames(3);
    assert!(rig.sees("Now it is version 3.1.") && rig.sees("2026-10-05  Update to 3.0"), "{:?}", rig.lines());
    rig.picture("apps-older");
    rig.press("Go back…");
    rig.asks("Go back to an older version of Draw?");
    let text = rig.output();
    assert!(
        text.contains("2026-10-05  Update to 3.0") && text.contains("Its updates are held after that") && text.contains("back up what matters first")
    );
    rig.answer("n");
    assert!(rig.app().pages.uninstall.is_filling(), "it can be filled in again");
    rig.press("Cancel");
    assert!(!rig.app().pages.uninstall.is_filling());
}

#[test]
fn the_question_says_what_snap_deletes_as_well() {
    let (mut rig, _) = open();
    rig.helper.say("preview-uninstall-snap todo", 0, &["todo  5.1"]);
    put(&rig, "snap/todo/common/tasks.db");
    rig.press("Rescan");
    rig.read("it is measured", |lines| lines.iter().any(|line| line == "todo, Snap, 5.1, 8 KB"));
    of(&mut rig, "todo");
    rig.press("Uninstall…");
    rig.asks("Uninstall todo?");
    assert!(rig.warned("Snap deletes the data of the app with it: ~/snap/todo (8 KB)."), "{}", rig.output());
    assert!(rig.output().contains("Snap normally keeps a copy of its data for 31 days."));
    rig.answer("n");
    rig.idle();
    assert!(!rig.helper.asked().contains(&"uninstall-snap todo".to_string()));
}

#[test]
fn the_question_names_the_games_of_a_snap() {
    let (mut rig, _) = open();
    rig.helper.say("preview-uninstall-snap todo", 0, &["todo  5.1"]);
    put(&rig, "snap/todo/common/.local/share/Steam/steamapps/x.acf");
    of(&mut rig, "todo");
    rig.press("Uninstall…");
    rig.asks("Uninstall todo?");
    assert!(rig.warned("The installed games are in it, and what they have saved in Proton's folders"), "{}", rig.output());
    rig.answer("n");
}

#[test]
fn a_snap_app_and_its_channel() {
    let (mut rig, _) = open();
    of(&mut rig, "todo");
    rig.press("Older version…");
    rig.until("the versions are there", |app| app.pages.uninstall.is_filling());
    rig.frames(2);
    assert!(rig.sees("5.0 (revision 6)"), "{:?}", rig.lines());
    rig.press("Go back…");
    rig.answer("y");
    rig.idle();
    assert_eq!(rig.helper.asked(), ["snap-app back todo 6 hold"]);
    rig.until("the list is new", |app| !app.pages.uninstall.is_filling() && app.pages.uninstall.found.is_some());
    rig.press("Channel…");
    rig.until("the channels are there", |app| app.pages.uninstall.is_filling());
    rig.frames(2);
    assert!(rig.sees("latest/stable  5.1 (finished versions, now)"), "{:?}", rig.lines());
    rig.take("Channel", "latest/edge  6.0-b1 (built every day, can break at any time)");
    rig.picture("apps-channel");
    rig.press("Switch…");
    rig.asks("Switch todo to the channel latest/edge?");
    assert!(rig.output().contains("This channel is for testing"));
    rig.answer("y");
    rig.idle();
    assert_eq!(rig.helper.asked()[1..], ["snap-app channel todo latest/edge"]);
}

#[test]
fn when_snap_looks_for_updates() {
    let (mut rig, _) = open();
    rig.press("Snap update times…");
    rig.until("it is there", |app| app.pages.uninstall.is_filling());
    rig.frames(2);
    assert!(
        rig.sees("Now: Four times a day, as Snap does by itself. Last time: today at 08:12 CST, next time: today at 14:40 CST."),
        "{:?}",
        rig.lines()
    );
    rig.take("When", "At night, from 0 to 6");
    rig.take("Over a phone or another connection that counts data", "Wait");
    rig.picture("apps-times");
    rig.press("Save…");
    rig.asks("Change when Snap looks for updates?");
    rig.answer("y");
    rig.idle();
    assert_eq!(rig.helper.asked(), ["snap-times night wait"]);
}

#[test]
fn what_an_app_may_reach_is_one_press_away() {
    let (mut rig, _) = open();
    of(&mut rig, "todo");
    rig.press("Permissions");
    rig.until("the permissions are there", |app| app.pages.permissions.has_read());
    rig.frames(3);
    assert!(rig.can_use("Camera") && rig.sees("Snap apps need your password for that"), "{:?}", rig.buttons());
    rig.picture("apps-permissions");
    rig.press("Camera");
    rig.idle();
    assert_eq!(rig.helper.asked(), ["snap-app allow todo camera"]);
}
