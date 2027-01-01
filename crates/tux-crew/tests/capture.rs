// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Camera and microphone on the page Security. The app that would write the history is a small script here, which only says that it was started.

mod common;

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use common::{Rig, rig_with};
use crew::pc::Pc;
use crew::text::date;
use crew::{alerts, names};

const DUMP: &str = r#"[
    {"id": 2, "type": "PipeWire:Interface:Node", "info": {"state": "running", "props": {"media.class": "Audio/Source"}}},
    {"id": 4, "type": "PipeWire:Interface:Node", "info": {"state": "running", "props": {"media.class": "Stream/Input/Audio", "application.name": "Talk"}}},
    {"id": 9, "type": "PipeWire:Interface:Link", "info": {"output-node-id": 2, "input-node-id": 4, "state": "active"}}]"#;

/// The sound system says this, and the desktop remembers who may use the camera.
fn sound(pc: Pc, dump: &'static str) -> Pc {
    pc.answers(move |cmd| match cmd {
        ["dnf", ..] => Some((0, "dnf5 version 5.2.0".into())),
        ["pw-dump"] => Some((0, dump.into())),
        ["busctl", .., "camera"] => Some((0, r#"{"type": "a{sas}v", "data": [{"org.example.Talk": ["yes"], "": ["no"]}, {}]}"#.into())),
        _ => None,
    })
}

fn app(pc: Pc) -> Pc {
    let (app, run) = (pc.home.join("Tux Crew"), pc.path("/run/alex"));
    std::fs::create_dir_all(&run).unwrap();
    let part = pc.home.join("part");
    std::fs::write(&part, format!("#!/bin/sh\necho \"$1\" >>'{}'\n", run.join("started").display())).unwrap();
    // written by another process: a file that a thread of these tests still has open for writing can't be started
    assert!(std::process::Command::new("cp").args([&part, &app]).status().unwrap().success());
    std::fs::set_permissions(&app, std::fs::Permissions::from_mode(0o755)).unwrap();
    pc.with_env("APPIMAGE", &app).with_env("XDG_RUNTIME_DIR", run).with_env("XDG_CURRENT_DESKTOP", "KDE")
}

fn open(prepare: impl FnOnce(Pc) -> Pc) -> Rig {
    let mut rig = rig_with(prepare, 1120.0, 2000.0);
    rig.app().go_to("SECURITY");
    rig.frames(2);
    rig.press("Camera and mic");
    // the first answers push everything below them down, and what is pressed at that moment is missed
    rig.until("it has looked", |app| app.pages.capture.has_looked());
    rig
}

fn seen(rig: &mut Rig, text: &str) {
    for _ in 0..1000 {
        if rig.sees(text) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        rig.frames(1);
    }
    panic!("never saw {text} among {:?}\n{}", rig.buttons(), rig.output());
}

fn file(pc: &Pc) -> PathBuf {
    names::data(pc).join("devices.json")
}

fn write(pc: &Pc, rows: &[(f64, f64, bool)]) {
    let row = |(start, end, open): &(f64, f64, bool)| {
        format!(r#"{{"app": "Talk", "what": "camera", "start": {}, "end": {}, "open": {open}}}"#, *start as i64, *end as i64)
    };
    std::fs::create_dir_all(names::data(pc)).unwrap();
    std::fs::write(file(pc), format!("[{}]", rows.iter().map(row).collect::<Vec<_>>().join(", "))).unwrap();
}

#[test]
fn what_uses_them_and_what_is_remembered() {
    let mut rig = open(|pc| {
        std::fs::create_dir_all(pc.home.join(".local/state/wireplumber")).unwrap();
        std::fs::write(
            pc.home.join(".local/state/wireplumber/stream-properties"),
            "[stream-properties]\nInput/Audio:application.name:Studio={\"volume\":1.0}\n",
        )
        .unwrap();
        std::fs::create_dir_all(pc.home.join(".local/share/applications")).unwrap();
        std::fs::write(
            pc.home.join(".local/share/applications/org.example.Talk.desktop"),
            "[Desktop Entry]\nType=Application\nName=Talk with friends\nExec=/usr/bin/true\n",
        )
        .unwrap();
        sound(pc, DUMP)
    });
    seen(&mut rig, "Microphone: Talk");
    assert!(rig.sees("The sound system remembers how loud each app was") && rig.sees("Studio"));
    assert!(rig.sees("Camera: Talk with friends, allowed") && rig.sees("Camera: Apps that aren't sandboxed, refused"));
    assert!(rig.sees("What you answered when an app asked"));
}

#[test]
fn nothing_is_known() {
    let mut rig = open(|pc| pc);
    seen(&mut rig, "Only programs that open the devices themselves can be seen");
    assert!(rig.sees("Your sound system keeps no such list.") && !rig.sees("What you answered") && !rig.sees("None so far."));
    // not as an AppImage
    assert!(rig.sees("This needs the app to run as the AppImage itself.") && !rig.can_use("Keep a history from now on"));
    assert!(!rig.sees("Nothing so far.") && !rig.can_use("Delete the whole history…"));
}

#[test]
fn a_history_is_kept_and_not_any_more() {
    let words = "Keep a history from now on";
    let mut rig = open(|pc| app(sound(pc, DUMP)));
    let pc = rig.app().bridge.pc.clone();
    alerts::save(&pc, &alerts::Config { full: true, ..alerts::load(&pc) }, false).unwrap(); // chosen on the page Alerts meanwhile
    assert!(!rig.sees("Nothing so far."));
    rig.press(words);
    seen(&mut rig, "Nothing is writing right now. That starts within a few seconds, or when you sign in.");
    assert!(alerts::load(&pc).devices && alerts::load(&pc).full && rig.sees("Nothing so far."));
    let started = pc.path("/run/alex/started");
    rig.until("it was started", |_| started.exists());
    // the part that writes holds this file
    let mut lock = std::fs::File::create(names::runtime(&pc).join(format!("{}-alerts.lock", names::ID))).unwrap();
    lock.write_all(b"123 0").unwrap();
    lock.lock().unwrap();
    rig.until("it runs", |app| alerts::running(&app.bridge.pc).is_some());
    for _ in 0..1000 {
        if !rig.sees("Nothing is writing right now.") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        rig.frames(1);
    }
    assert!(!rig.sees("Nothing is writing right now."));
    drop(lock);
    rig.press(words);
    rig.until("it is off", |app| !alerts::load(&app.bridge.pc).devices);
    assert!(alerts::load(&pc).full);
    seen(&mut rig, words);
    assert!(!rig.sees("Nothing so far."));
}

#[test]
fn a_choice_that_cannot_be_saved_is_taken_back() {
    let mut rig = open(|pc| app(sound(pc, DUMP)));
    let folder = names::config(&rig.app().bridge.pc);
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::write(&folder, "a file where the folder should be").unwrap();
    rig.press("Keep a history from now on");
    rig.until("it says so", |app| app.bridge.out.text().contains("That couldn't be saved: "));
    assert!(rig.can_use("Keep a history from now on") && !rig.sees("Nothing so far."));
}

#[test]
fn the_history_and_deleting_it() {
    let mut rig = open(|pc| {
        let pc = sound(pc, DUMP);
        let now = pc.now();
        write(&pc, &[(now - 200.0 * 86400.0, now - 199.0 * 86400.0, false), (now - 86400.0 * 9.0, now - 86400.0 * 7.0, true)]);
        pc
    });
    let now = rig.pc.now();
    let (from, to) = (date(now - 86400.0 * 9.0, "%Y-%m-%d"), date(now - 86400.0 * 7.0, "%Y-%m-%d"));
    seen(&mut rig, "Microphone: Talk"); // the old entry has gone by then
    assert!(rig.sees(&format!("{from}, ")) && rig.sees(&format!(" to {to}, ")) && rig.sees("  Camera: Talk"), "{from} {to}");
    assert!(!std::fs::read_to_string(file(&rig.pc)).unwrap().contains(&((now - 200.0 * 86400.0) as i64).to_string()));
    rig.press("Delete the whole history…");
    rig.asks("Delete the history of the camera and the microphone?");
    assert!(rig.output().contains("This can't be undone."));
    rig.answer("n");
    assert!(file(&rig.pc).exists());
    rig.press("Delete the whole history…");
    rig.asks("Delete the history of the camera and the microphone?");
    rig.answer("y");
    let gone = file(&rig.pc);
    rig.until("it is deleted", |_| !gone.exists());
    for _ in 0..200 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        rig.frames(1);
    }
    assert!(!rig.sees("  Camera: Talk") && !rig.can_use("Delete the whole history…"));
}

/// Looking stops as soon as another view or another page is there.
#[test]
fn it_only_looks_while_it_is_in_view() {
    let looks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = looks.clone();
    let mut rig = open(move |pc| {
        pc.answers(move |cmd| {
            if cmd == ["pw-dump"] {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            None
        })
    });
    let now = || looks.load(std::sync::atomic::Ordering::SeqCst);
    rig.until("it looked", |_| now() > 0);
    rig.press("Security dashboard");
    let before = now();
    for _ in 0..350 {
        std::thread::sleep(std::time::Duration::from_millis(10));
        rig.frames(1);
    }
    assert_eq!(now(), before);
    rig.press("Camera and mic");
    rig.until("it looks again", |_| now() > before);
}
