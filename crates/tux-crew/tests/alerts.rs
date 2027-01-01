// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Alerts. The app that would watch is a small script here, which only writes down that it was started.

mod common;

use std::io::Write;
use std::os::unix::fs::PermissionsExt;

use common::{Rig, rig_with};
use crew::alerts;
use crew::pc::Pc;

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

fn sensors(pc: Pc) -> Pc {
    pc.put("/sys/class/hwmon/hwmon0/name", "k10temp\n");
    pc.put("/sys/class/hwmon/hwmon0/temp1_input", "54000\n");
    pc.put("/sys/class/hwmon/hwmon1/name", "nvme\n");
    pc.put("/sys/class/hwmon/hwmon1/temp1_input", "41000\n");
    pc.put("/sys/class/hwmon/hwmon1/device/model", "Example SSD\n");
    pc
}

fn open(prepare: impl FnOnce(Pc) -> Pc) -> Rig {
    let mut rig = rig_with(prepare, 1120.0, 800.0);
    rig.app().go_to("ALERTS");
    seen(&mut rig, "are watched as well.");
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
    panic!("never saw {text} among {:?}", rig.buttons());
}

/// The part that watches holds this file.
fn watching(pc: &Pc) -> std::fs::File {
    let mut lock = std::fs::File::create(crew::names::runtime(pc).join(format!("{}-alerts.lock", crew::names::ID))).unwrap();
    lock.write_all(b"123 0").unwrap();
    lock.lock().unwrap();
    lock
}

#[test]
fn only_what_this_pc_has() {
    let mut rig = open(|pc| sensors(app(pc)));
    assert!(rig.sees("All alerts are off.") && rig.sees("None."));
    assert!(rig.can_use("Limit: Processor") && rig.can_use("Limit: SSD") && !rig.can_use("Limit: Graphics card"));
    assert!(rig.sees("Now: 54 °C") && rig.sees("Now: 41 °C (Example SSD)"));
    assert!(rig.sees("because udisks is missing") && rig.sees("No disk was found that can be watched."));
    assert!(!rig.sees("Your desktop may not start programs by itself."));
    assert!(!rig.can_use("Turn on again"));
    assert!(alerts::running(&rig.pc).is_none() && !rig.app().bridge.pc.path("/run/alex/started").exists());
}

#[test]
fn a_tick_starts_the_part_that_watches() {
    let mut rig = open(|pc| sensors(app(pc)));
    rig.press("Warn me when a disk is nearly full");
    let pc = rig.app().bridge.pc.clone();
    let started = pc.path("/run/alex/started");
    rig.until("it was started", |_| started.exists());
    assert!(alerts::entry_file(&pc).is_file());
    seen(&mut rig, "The alerts are on, but nothing is watching right now.");
    assert!(rig.can_use("Turn on again"));
    let lock = watching(&pc);
    seen(&mut rig, "The alerts are on.");
    assert!(!rig.can_use("Turn on again"));
    rig.press("Limit: Processor");
    rig.press("80 °C");
    rig.until("the limit is saved", |app| alerts::load(&app.bridge.pc).limits.cpu == 80);
    drop(lock);
    // off again
    rig.press("Warn me when a disk is nearly full");
    seen(&mut rig, "All alerts are off.");
    assert!(!alerts::entry_file(&pc).exists() && !alerts::load(&pc).on());
}

/// Turning on that ClamAV looks at opened files asks for the alert as well.
#[test]
fn viruses_in_opened_files() {
    let mut rig = rig_with(
        |pc| {
            pc.put("/run/systemd/system/x", "");
            pc.put("/home/alex/Downloads/a", "a");
            app(pc).answers(|cmd| matches!(cmd, ["clamscan" | "clamonacc", ..]).then(|| (0, String::new())))
        },
        1120.0,
        1000.0,
    );
    rig.app().go_to("VIRUS SCAN");
    rig.until_usable("Look at files as they are opened…");
    rig.press("Look at files as they are opened…");
    assert!(rig.can_use("Show me a notification when it finds something"));
    rig.press("Go on…");
    rig.asks("Look at files as they are opened?");
    rig.answer("y");
    rig.until("the alert is on", |app| alerts::load(&app.bridge.pc).viruses);
    rig.idle();
    rig.app().go_to("ALERTS");
    seen(&mut rig, "Warn me when ClamAV finds a virus in a file that is opened");
    rig.press("Warn me when ClamAV finds a virus in a file that is opened");
    rig.until("it is off", |app| !alerts::load(&app.bridge.pc).viruses);
}

#[test]
fn several_quick_changes_all_count() {
    let mut rig = open(|pc| sensors(app(pc)));
    rig.press("Warn me when a disk is nearly full");
    rig.press("Warn me when a disk starts to fail");
    rig.press("Warn me when something stays too hot");
    rig.press("Warn me when a disk is nearly full");
    rig.until("all are saved", |app| {
        let now = alerts::load(&app.bridge.pc);
        !now.full && now.failing && now.hot
    });
}

#[test]
fn the_history_of_the_camera_stays_as_it_is() {
    let mut rig = open(|pc| sensors(app(pc)));
    let pc = rig.app().bridge.pc.clone();
    alerts::save(&pc, &alerts::Config { devices: true, ..alerts::load(&pc) }, true).unwrap(); // chosen on the page Security meanwhile
    rig.press("Warn me when a disk is nearly full");
    rig.until("it is saved", |app| alerts::load(&app.bridge.pc).full);
    rig.press("Warn me when a disk is nearly full");
    rig.until("it is off", |app| !alerts::load(&app.bridge.pc).full);
    assert!(alerts::load(&pc).devices && alerts::entry_file(&pc).exists());
}

#[test]
fn where_it_is_not_possible() {
    let rig = open(|pc| pc);
    assert!(rig.sees("This needs the app to run as the AppImage itself."));
    assert!(!rig.can_use("Warn me when a disk is nearly full") && rig.can_use("Show a test alert"));
    assert!(rig.sees("Temperatures can't be watched here:"));
    assert!(!rig.buttons().iter().any(|b| b == "Warn me when something stays too hot"));
}

#[test]
fn a_desktop_that_starts_nothing_by_itself() {
    let mut rig = open(|pc| app(pc).with_env("XDG_CURRENT_DESKTOP", "sway"));
    seen(&mut rig, "Your desktop may not start programs by itself.");
    assert!(rig.sees("/home/alex/Tux Crew' --watch"));
}

#[test]
fn a_test_alert_where_nothing_can_show_it() {
    let mut rig = open(app);
    rig.press("Show a test alert");
    seen(&mut rig, "Your desktop shows no notifications to this app, so alerts would only be listed here.");
    assert!(rig.can_use("Show a test alert"));
}

#[test]
fn the_alerts_so_far_and_what_cannot_be_saved() {
    let mut rig = open(|pc| {
        let data = crew::names::data(&pc);
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("alerts.jsonl"), "{\"at\": 1000, \"title\": \"Disk nearly full\", \"text\": \"/: 20 GB are free.\"}\nbroken\n")
            .unwrap();
        app(pc)
    });
    assert!(rig.sees("Disk nearly full. /: 20 GB are free.") && !rig.sees("None."));
    rig.picture("alerts");
    let folder = crew::names::config(&rig.pc);
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::write(&folder, "a file where the folder should be").unwrap();
    rig.press("Warn me when a disk is nearly full");
    seen(&mut rig, "That couldn't be saved: ");
}
