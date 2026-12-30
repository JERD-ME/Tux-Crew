// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Restore points: the list, looking inside, copying a file out, and what happens when none can be made.

mod common;

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use common::{PROGRAMS, Rig, rig_with};
use crew::goback::{self, Mark};
use crew::history;
use crew::pc::Pc;
use crew::restore::{self, coded};
use crew::step::{Fix, ended, job};
use crew::text::date;
use egui::Key;
use egui_kittest::kittest::Queryable;
use tux_crew::rows::Group;
use tux_crew::run;

const KEPT: &str = "root.before-20261226-013000";

fn seen(rig: &mut Rig, text: &str) {
    for _ in 0..500 {
        if rig.sees(text) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        rig.frames(1);
    }
    panic!("never saw {text} among {:?}\n{}", rig.buttons(), rig.output());
}

/// The live output, without the ends of its lines.
fn said(rig: &Rig) -> String {
    rig.output().split_whitespace().collect::<Vec<_>>().join(" ")
}

fn id(pc: &Pc, days: f64, kind: &str) -> String {
    date(pc.now() - days * 86400.0, "%Y%m%d-%H%M%S") + "-" + kind
}

fn place(pc: &Pc, id: &str) -> PathBuf {
    pc.path(restore::PLACES[0]).join(id)
}

fn when(id: &str) -> String {
    format!("{}-{}-{} {}:{}", &id[..4], &id[4..6], &id[6..8], &id[9..11], &id[11..13])
}

/// A PC that can have restore points, with three of them.
fn btrfs(pc: Pc) -> Pc {
    let pc = pc.programs(&[PROGRAMS, &[("btrfs", 0, ""), ("findmnt -no FSTYPE /", 0, "btrfs")]].concat());
    pc.put("/isroot", "");
    pc.put("/proc/self/mountinfo", "20 1 0:30 / / rw - btrfs /dev/sda1 rw\n21 20 8:1 / /boot rw - ext4 /dev/sda2 rw\n");
    for (days, kind) in [(1.0, "auto"), (9.0, "auto"), (40.0, "hand")] {
        fs::create_dir_all(place(&pc, &id(&pc, days, kind))).unwrap();
    }
    pc
}

fn open(prepare: impl FnOnce(Pc) -> Pc, wide: f32) -> (Rig, Vec<String>) {
    let mut rig = rig_with(prepare, wide, 900.0);
    rig.app().go_to("FIX SOMETHING");
    rig.frames(2);
    rig.press("Restore points");
    rig.until("the tools were asked", |app| app.pages.points.is_some());
    seen(&mut rig, "Measure space");
    let ids = restore::points(&rig.pc).into_iter().map(|p| p.id).collect();
    (rig, ids)
}

fn ready(prepare: impl FnOnce(Pc) -> Pc) -> (Rig, Vec<String>) {
    let (mut rig, ids) = open(prepare, 1120.0);
    for _ in 0..500 {
        if rig.can_use("Rescan") {
            return (rig, ids);
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        rig.frames(1);
    }
    panic!("it never ends to look");
}

#[test]
fn only_where_there_can_be_any() {
    let mut rig = common::rig();
    rig.app().go_to("REPAIRS");
    rig.frames(2);
    assert!(rig.app().pages.points.is_none() && !rig.buttons().contains(&"Restore points".to_string()));
    assert!(rig.sees("Use these when something is broken."));
}

#[test]
fn the_list_and_its_sizes() {
    let (mut rig, ids) = ready(btrfs);
    assert_eq!(ids.len(), 3);
    assert!(rig.helper.asked().is_empty());
    for (id, words) in [(&ids[0], "Made before changes, 1 day old"), (&ids[2], "Made by you, 40 days old")] {
        assert!(rig.sees(&when(id)) && rig.sees(words), "{words}");
    }
    assert!(rig.sees("kept apart from the system here: /boot.") && rig.sees("It is no backup."));
    let sizes: Vec<String> = ids.iter().map(|id| format!("{id} {}", 700 << 20)).collect();
    rig.helper.say("restore-sizes", 0, &[&sizes[0], "nonsense", &sizes[1]]);
    rig.press("Measure space");
    rig.idle();
    assert!(rig.sees("1 day old, deleting it frees 700.0 MB") && rig.sees("1 couldn't be measured within 5 minutes."), "{:?}", rig.buttons());
    rig.picture("fix-something");
    rig.helper.say("restore-sizes", 1, &["Needs you: no disk"]);
    rig.press("Measure space");
    rig.idle();
    assert!(rig.sees("no disk") && !rig.sees("Needs you"));
    // what was measured before doesn't count any more
    let new = id(&rig.pc, 0.0, "hand");
    fs::create_dir(place(&rig.pc, &new)).unwrap();
    rig.helper.say("restore-point hand", 0, &["Restore point made: now"]);
    rig.press("Make one now");
    rig.idle();
    assert_eq!(rig.helper.asked().last().unwrap(), "restore-point hand");
    assert!(rig.sees("Restore point made: now") && rig.sees("Made by you, today") && !rig.sees("frees 700"));
    rig.press("Rescan");
    rig.frames(20);
    assert!(!rig.sees("Restore point made: now"));
}

#[test]
fn deleting_asks_first() {
    let (mut rig, ids) = ready(btrfs);
    rig.helper.say("restore-sizes", 0, &[&format!("{} 5000000", ids[0])]);
    rig.press("Measure space");
    rig.idle();
    let button = format!("Delete: restore point of {}", when(&ids[0]));
    let question = format!("Delete the restore point of {}?", when(&ids[0]));
    rig.press(&button);
    rig.asks(&question);
    assert!(said(&rig).contains("This can't be undone."));
    rig.answer("n");
    assert_eq!(rig.helper.asked(), ["restore-sizes"]);
    let action = format!("restore-delete {}", ids[0]);
    rig.helper.say(&action, 1, &["Needs you: it is in use"]);
    rig.press(&button);
    rig.asks(&question);
    rig.answer("y");
    rig.idle();
    assert!(rig.sees("it is in use") && rig.sees("deleting it frees"));
    rig.helper.say(&action, 0, &["Restore point deleted: then"]);
    fs::remove_dir(place(&rig.pc, &ids[0])).unwrap();
    rig.press(&button);
    rig.asks(&question);
    rig.answer("y");
    rig.idle();
    assert!(rig.sees("Restore point deleted: then") && !rig.buttons().contains(&button) && !rig.sees("deleting it frees"));
    let runs = history::runs(&rig.pc);
    let about: Vec<_> = runs.iter().map(|r| (r.headline.as_str(), r.text.as_str(), r.freed, r.failed)).collect();
    let line = |x: &str| format!("Delete the restore point of {}: {x}.", when(&ids[0]));
    let (done, failed) = (line("done"), line("failed"));
    assert!(about.contains(&(&done, "Restore point deleted: then", Some(5_000_000), 0)), "{about:?}");
    assert!(about.contains(&(&failed, "it is in use", None, 1)), "{about:?}");
}

#[test]
fn it_can_be_turned_off() {
    let words = "Make one before packages are updated, installed or removed, and before driver or boot repairs";
    let (mut rig, _) = ready(btrfs);
    let wanted = |rig: &mut Rig| {
        let bridge = &rig.app().bridge;
        restore::wanted(&bridge.pc, &bridge.system, &bridge.settings, ["upgrade"])
    };
    assert!(wanted(&mut rig));
    rig.press(words);
    assert!(!restore::turned_on(&rig.app().bridge.settings) && !wanted(&mut rig) && !rig.sees("Save the schedule again"));
    rig.press(words);
    assert!(wanted(&mut rig));
}

/// What the helper says about a folder.
fn folder(rig: &Rig, id: &str, path: &str, then: &[&str], now: &[&str]) {
    let rows = |all: &[&str]| coded(OsStr::from_bytes(&all.iter().flat_map(|e| [e.as_bytes(), b"\0"].concat()).collect::<Vec<u8>>()));
    rig.helper.say(&format!("restore-list {id} {}", coded(path)), 0, &["then", &rows(then), "now", &rows(now)]);
}

fn etc(rig: &Rig, id: &str) {
    let same = ["d 4 1.5 755 deeper", "f 3 1e30 644 same", "l 3 1 777 link"];
    let then = [&same[..], &["f 6 1700000000.5 644 example.conf", "f 9 1700000000.5 600 secret"]].concat();
    folder(rig, id, "/etc", &then, &[&same[..], &["f 8 1700000900.5 644 example.conf"]].concat());
}

#[test]
fn looking_inside_and_copying_a_file_out() {
    let (mut rig, ids) = ready(btrfs);
    etc(&rig, &ids[0]);
    folder(&rig, &ids[0], "/etc/deeper", &[], &[]);
    let title = format!("Restore point of {}", when(&ids[0]));
    rig.press(&format!("Look inside: restore point of {}", when(&ids[0])));
    seen(&mut rig, "Save a copy…");
    assert!(rig.sees(&title) && rig.sees("/etc") && !rig.can_use("Save a copy…"));
    let lines: Vec<String> = rig.buttons().into_iter().filter(|b| b.contains(", ") && !b.ends_with(", closed") && !b.ends_with(", open")).collect();
    let rest: Vec<(&str, &str)> = lines.iter().map(|l| (l.split(", ").next().unwrap(), l.rsplit(", ").next().unwrap())).collect();
    let wanted = [
        ("deeper/", "1970"),
        ("example.conf", "Changed since"),
        ("link", "Not a normal file"),
        ("same", "unknown"),
        ("secret", "Not there any more"),
    ];
    assert_eq!(rest.len(), 5, "{lines:?}");
    for ((name, end), (its_name, its_end)) in rest.iter().zip(wanted) {
        assert!(*name == its_name && end.starts_with(its_end), "{lines:?}");
    }
    rig.press(&lines[2]);
    assert!(!rig.can_use("Save a copy…"));
    rig.press(&lines[4]);
    assert!(rig.can_use("Save a copy…"));

    // a file that others couldn't read stays closed to them
    let action = format!("restore-file {} {}", ids[0], coded("/etc/secret"));
    rig.helper.say(&action, 0, &["not base64!"]);
    rig.press("Save a copy…");
    seen(&mut rig, "Save a copy");
    rig.press("Save");
    seen(&mut rig, "The copy couldn't be saved: the file did not arrive whole.");
    let target = rig.pc.home.join("secret");
    assert!(!target.exists());
    rig.helper.say(&action, 0, &[&coded("old one")]);
    rig.press("Save a copy…");
    rig.frames(5);
    rig.press("Save");
    seen(&mut rig, "Your copy is only readable by you.");
    assert!(rig.sees("Saved as "));
    assert_eq!((fs::read(&target).unwrap(), target.metadata().unwrap().permissions().mode() & 0o777), (b"old one".to_vec(), 0o600));

    // a folder opens, and Up leads back
    rig.press(&lines[0]);
    rig.key(Key::Enter);
    seen(&mut rig, "This folder is empty in the restore point.");
    assert!(rig.sees("/etc/deeper"));
    rig.press("Up");
    seen(&mut rig, "example.conf");
    assert!(!rig.sees("/etc/deeper"));
    rig.frames(5); // the line about the empty folder has gone, so the buttons move
    rig.window.query_all_by_label("Close").last().unwrap().click(); // the first one closes the window
    rig.frames(4);
    seen(&mut rig, "Make one now");
    assert!(rig.app().sheets.is_empty());
}

#[test]
fn a_folder_that_cannot_be_read_leaves_what_is_there() {
    let (mut rig, ids) = ready(btrfs);
    let name = format!("Look inside: restore point of {}", when(&ids[0]));
    let first = format!("restore-list {} {}", ids[0], coded("/etc"));
    rig.helper.say(&first, 1, &["Needs you: it is gone"]);
    rig.press(&name);
    rig.idle();
    assert!(said(&rig).contains("it is gone") && rig.app().sheets.is_empty(), "{}", rig.output());
    rig.helper.say(&first, 0, &["then", "???"]);
    rig.press(&name);
    rig.idle();
    assert!(said(&rig).contains("The list couldn't be understood."));
    etc(&rig, &ids[0]);
    rig.press(&name);
    seen(&mut rig, "example.conf");
    let up = format!("restore-list {} {}", ids[0], coded("/"));
    rig.helper.say(&up, 1, &[]);
    rig.helper.hold(&up);
    rig.press("Up");
    rig.key(Key::Escape); // the answer is still on its way
    assert!(!rig.app().sheets.is_empty() && !rig.can_use("Up"));
    rig.helper.go_on();
    seen(&mut rig, "That didn't work.");
    assert!(rig.sees("example.conf") && rig.can_use("Up"));
    rig.key(Key::Escape);
    assert!(rig.app().sheets.is_empty());
}

#[test]
fn what_is_in_the_way_is_explained() {
    let (rig, _) = ready(|pc| {
        let pc = btrfs(pc);
        pc.put("/swapfile", "");
        pc.put("/proc/swaps", "Filename\tType\tSize\tUsed\tPriority\n/swapfile file 100 0 -2\n");
        pc
    });
    assert!(rig.sees("the swap file /swapfile is in the system part") && !rig.can_use("Make one now") && rig.can_use("Measure space"));
    let (rig, _) = ready(|pc| {
        let pc = btrfs(pc);
        pc.put("/etc/snapper/configs/root", "SUBVOLUME=\"/\"\nTIMELINE_CREATE=\"yes\"\n");
        pc.put("/etc/systemd/system/timers.target.wants/snapper-timeline.timer", "");
        pc.programs(&[PROGRAMS, &[("snapper", 0, "")]].concat())
    });
    assert!(!rig.can_use("Make one now"));
    assert!(
        rig.sees("already takes snapshots of this system")
            && !rig.can_use("Make one before packages are updated, installed or removed, and before driver or boot repairs")
    );
}

#[test]
fn an_empty_list_says_so() {
    let (rig, ids) = ready(|pc| {
        let pc = btrfs(pc);
        fs::remove_dir_all(pc.path("/.tux-crew")).unwrap();
        pc
    });
    assert!(ids.is_empty() && rig.sees("There is no restore point yet.") && rig.can_use("Make one now") && !rig.can_use("Measure space"));
}

#[test]
fn everything_fits_in_a_narrow_window() {
    let (mut rig, ids) = open(btrfs, 520.0);
    for _ in 0..200 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        rig.frames(1);
    }
    rig.press(&format!("Delete: restore point of {}", when(&ids[2])));
    rig.asks(&format!("Delete the restore point of {}?", when(&ids[2])));
}

// ---------- before a run ----------

/// Without the question who else is at work.
fn asked(rig: &Rig) -> Vec<String> {
    rig.helper.asked().into_iter().filter(|action| action != "who").collect()
}

fn fill(rig: &mut Rig, fixes: Vec<Fix>) {
    rig.app().go_to("CHECK-UP");
    let ticked = fixes.iter().map(|f| f.id.clone()).collect();
    let panel = &mut rig.app().pages.checkup.panel;
    panel.renew();
    panel.list.fill(fixes, vec![Group::new("main", "", "")], &ticked);
    rig.helper.asked.lock().unwrap().clear();
    rig.frames(2);
    rig.press("Apply…");
    rig.asks("Apply these changes?");
    rig.answer("y");
}

fn one(id: &str) -> Fix {
    let mut fix = Fix::own(id, format!("Step {id}"), "", job(|_, _| ended::DONE));
    (fix.root, fix.job) = (true, None);
    fix
}

#[test]
fn a_restore_point_comes_before_a_change() {
    let mut rig = rig_with(btrfs, 1120.0, 900.0);
    fill(&mut rig, vec![one("clean"), one("kernels")]);
    rig.idle();
    assert_eq!(asked(&rig), ["clean", "restore-point auto", "kernels"]);
    assert!(said(&rig).contains("Make a restore point"));
    fill(&mut rig, vec![one("clean")]);
    rig.idle();
    assert_eq!(asked(&rig), ["clean"]);
    // where it can't be made at all, there is no question
    rig.helper.say("restore-point auto", ended::MISSING, &["No restore point: there is a swap file"]);
    fill(&mut rig, vec![one("kernels")]);
    rig.idle();
    assert_eq!(asked(&rig), ["restore-point auto", "kernels"]);
    assert!(said(&rig).contains("there is a swap file"));
    // none can be made right now
    let question = "No restore point could be made. Go on without one?";
    rig.helper.say("restore-point auto", 1, &["Needs you: no restore point was made, because the system disk has only 2.0G free"]);
    fill(&mut rig, vec![one("kernels")]);
    rig.asks(question);
    assert!(said(&rig).contains("only 2.0G free"));
    rig.answer("n");
    rig.idle();
    assert_eq!(asked(&rig), ["restore-point auto"]);
    assert!(said(&rig).contains(": skipped, because there is no restore point"), "{}", said(&rig));
    fill(&mut rig, vec![one("kernels")]);
    rig.asks(question);
    rig.answer("y");
    rig.idle();
    assert_eq!(asked(&rig), ["restore-point auto", "kernels"]);
}

#[test]
fn also_before_a_repair() {
    let (mut rig, _) = ready(btrfs);
    rig.helper.say("restore-point auto", 1, &["Needs you: the disk is full"]);
    let mut fix = one("boot-image");
    fix.confirm = "Really?".into();
    run::run_one_fix(&mut rig.app().bridge, &fix, |_| {});
    rig.until("it asks", |app| app.bridge.prompt.is_open());
    rig.frames(8);
    rig.answer("y");
    rig.asks("No restore point could be made. Go on without one?");
    rig.answer("n");
    rig.idle();
    assert_eq!(asked(&rig), ["restore-point auto"]);
    assert!(said(&rig).contains("Nothing was changed"), "{}", rig.output());
    // one that a run made is in the list right away
    let new = id(&rig.pc, 0.0, "auto");
    fs::create_dir(place(&rig.pc, &new)).unwrap();
    rig.helper.say("restore-point auto", 0, &["Restore point made: now"]);
    run::run_one_fix(&mut rig.app().bridge, &fix, |_| {});
    rig.until("it asks", |app| app.bridge.prompt.is_open());
    rig.frames(8);
    rig.answer("y");
    rig.idle();
    assert!(rig.sees("Made before changes, today"));
}

// ---------- the whole system back ---------------------------------------------------

const BOOT: &str = "/proc/sys/kernel/random/boot_id";

/// The same PC, set up as Fedora's installer does it. part: the name of the system's part that runs.
fn fedora(pc: Pc, part: &str) -> Pc {
    let pc = btrfs(pc);
    pc.put(
        "/proc/self/mountinfo",
        format!(
            "20 1 0:30 /{part} / rw - btrfs /dev/sda3 rw\n21 20 8:2 / /boot rw - ext4 /dev/sda2 rw\n22 20 0:30 /home /home rw - btrfs /dev/sda3 rw\n\
             23 20 0:31 /log /var/log rw - btrfs /dev/sda3 rw\n"
        ),
    );
    pc.put("/proc/cmdline", "root=UUID=1 ro rootflags=subvol=root quiet\n");
    pc.put("/etc/fstab", "UUID=1 / btrfs subvol=root,compress=zstd:1 0 0\n");
    pc.put(BOOT, "b1\n");
    for folder in ["/boot/loader/entries", "/boot/grub2"] {
        fs::create_dir_all(pc.path(folder)).unwrap();
    }
    pc
}

fn mark(pc: &Pc, point: &str, back: bool) {
    let mark =
        Mark { kept: KEPT.into(), point: point.into(), at: pc.now() as i64, was: 0, boot: "b1".into(), fresh: back, back, entry: String::new() };
    pc.put(goback::MARK, mark.text());
}

#[test]
fn why_the_whole_system_cant_go_back_here() {
    let (rig, _) = ready(btrfs);
    assert!(rig.sees("Here the system isn't in a btrfs part of its own") && !rig.buttons().iter().any(|b| b.starts_with("Go back")));
}

#[test]
fn going_back_tells_what_will_be_different() {
    let (mut rig, ids) = ready(|pc| fedora(pc, "root"));
    assert!(rig.sees("sets the whole system outside /home back"));
    let button = format!("Go back: restore point of {}", when(&ids[0]));
    let (preview, action) = (format!("preview-goback {}", ids[0]), format!("goback {}", ids[0]));
    rig.helper.say(&preview, 1, &["This restore point is too old."]);
    rig.press(&button);
    rig.idle();
    assert!(rig.sees("This restore point is too old."));

    rig.helper.say(&preview, 0, &["kernel 7.2.11", "aside 7.3.11", "password", "account later"]);
    rig.press(&button);
    let question = format!("Set the whole system back to {}?", when(&ids[0]));
    rig.asks(&question);
    let text = said(&rig);
    for part in ["starts with kernel 7.2.11.", "for them: 7.3.11.", "Their files in /home stay: later.", "password was another one", "now: /var/log."]
    {
        assert!(text.contains(part), "{part}\n{text}");
    }
    rig.picture("go-back-question");
    rig.answer("n");
    assert_eq!(rig.helper.asked(), [preview.as_str(), &preview]);

    rig.press(&button);
    rig.asks(&question);
    rig.helper.say(&action, 0, &["The next start of the PC takes the system."]);
    mark(&rig.pc, &ids[0], true);
    rig.pc.put("/proc/self/mountinfo", rig.pc.read("/proc/self/mountinfo").unwrap().replace("/root /", &format!("/{KEPT} /")));
    rig.answer("y");
    rig.idle();
    assert_eq!(rig.helper.asked().last(), Some(&action));
    assert!(rig.sees(&format!("Restart the PC to get the system of {}.", when(&ids[0]))) && !rig.buttons().contains(&button));
    let runs = history::runs(&rig.pc);
    assert_eq!(runs[0].headline, format!("Set the system back to {}: done.", when(&ids[0])));
    rig.picture("go-back-waiting");

    rig.helper.say("goback-return", 0, &["This system is the usual one again."]);
    rig.press("Call it off");
    rig.idle();
    assert_eq!(rig.helper.asked().last().unwrap(), "goback-return");
}

#[test]
fn two_systems() {
    let (mut rig, ids) = ready(|pc| {
        let pc = fedora(pc, "root");
        mark(&pc, &id(&pc, 1.0, "auto"), true);
        pc
    });
    assert!(rig.sees(&format!("This is the system of {}. You went back to it on", when(&ids[0]))) && !rig.can_use("Call it off"));
    rig.picture("go-back-two");
    rig.press("Switch to the other system…");
    rig.asks("Switch to the other system?");
    rig.answer("n");
    assert!(rig.helper.asked().is_empty());
    rig.helper.say("preview-goback-keep", 0, &["kernel 7.3.11"]);
    rig.press("Delete the other system…");
    rig.asks("Delete the other system?");
    assert!(said(&rig).contains("has the drivers for them: 7.3.11."));
    fs::remove_file(rig.pc.path(goback::MARK)).unwrap();
    rig.helper.say("goback-keep", 0, &["The system from before is deleted."]);
    rig.answer("y");
    rig.asks("Delete it for good?");
    assert_eq!(rig.helper.asked(), ["preview-goback-keep"]);
    rig.answer("y");
    rig.idle();
    assert_eq!(rig.helper.asked(), ["preview-goback-keep", "goback-keep"]);
    assert!(!rig.sees("This is the system of") && rig.buttons().iter().any(|b| b.starts_with("Go back")));
}

#[test]
fn the_kept_system_was_started() {
    let (mut rig, _) = ready(|pc| {
        let pc = fedora(pc, KEPT);
        mark(&pc, &id(&pc, 1.0, "auto"), true);
        pc.put(BOOT, "b2\n");
        pc
    });
    assert!(rig.sees("That counts for this one time") && !rig.sees("The whole system can only"));
    rig.press("Make this the usual system…");
    rig.asks("Make this the usual system?");
    rig.helper.say("goback-return", 1, &["Needs you: it didn't work"]);
    rig.answer("y");
    rig.idle();
    assert!(rig.sees("it didn't work") && history::runs(&rig.pc)[0].failed == 1);
}
