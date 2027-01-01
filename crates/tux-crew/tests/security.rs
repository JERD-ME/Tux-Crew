// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Security: the fixes that it offers, and the permissions of made-up Flatpak apps.

mod common;

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use common::{Rig, rig_with};
use crew::pc::Pc;
use egui_kittest::kittest::{NodeT, Queryable};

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

// ---------- the check ----------

#[test]
fn without_flatpak_there_is_no_view_for_it() {
    let mut rig = common::rig();
    rig.app().go_to("SECURITY");
    rig.frames(2);
    let buttons = rig.buttons();
    assert!(buttons.contains(&"Camera and mic".into()) && !buttons.contains(&"App permissions".into()) && rig.can_use("Check everything"));
}

#[test]
fn a_fix_says_first_what_it_changes_and_the_check_looks_again() {
    let mut rig = rig_with(
        |mut pc| {
            pc.uid = pc.home.metadata().unwrap().uid(); // only one's own files are changed
            let key = pc.home.join(".ssh/id_ed25519");
            fs::create_dir_all(key.parent().unwrap()).unwrap();
            fs::write(&key, "-----BEGIN OPENSSH PRIVATE KEY-----\n").unwrap();
            fs::set_permissions(&key, fs::Permissions::from_mode(0o644)).unwrap();
            pc
        },
        1120.0,
        2000.0,
    );
    let key = rig.pc.home.join(".ssh/id_ed25519");
    let mode = move || key.metadata().unwrap().permissions().mode() & 0o777;
    rig.app().go_to("SECURITY");
    rig.until("it has looked", |app| !app.pages.security.is_looking());
    rig.frames(2);
    let found = |rig: &mut Rig| rig.app().pages.security.found().iter().find(|r| r.title == "Private files").cloned().unwrap();
    let fix = found(&mut rig).fix.unwrap();
    let name = rig.buttons().into_iter().find(|b| b.contains(fix.title.as_str())).unwrap();
    rig.press(&name);
    rig.until("it asks", |app| app.bridge.prompt.is_open());
    rig.frames(8);
    rig.answer("n");
    rig.idle();
    assert_eq!(mode(), 0o644);
    rig.press(&name);
    rig.until("it asks", |app| app.bridge.prompt.is_open());
    rig.frames(8);
    rig.answer("y");
    rig.until("it looked again", |app| {
        app.bridge.job.is_none()
            && !app.pages.security.is_looking()
            && app.pages.security.found().iter().any(|r| r.title == "Private files" && r.fix.is_none())
    });
    assert_eq!(mode(), 0o600);
}

// ---------- app permissions ----------

const APPS: &str = "system\torg.example.Editor\tPhoto Editor\nuser\torg.example.Calls\tVideo Calls\nsystem\torg.example.Clock\tClocks\nsystem\torg.example.Slow\tSlow One\nsystem\torg.example.Twice\tTwice\nuser\torg.example.Twice\tTwice\n";

struct Flatpak {
    rig: Rig,
    /// Flatpak doesn't answer as long as this is set.
    slow: Arc<AtomicBool>,
}

fn installed(pc: &Pc, place: &str, id: &str, context: &str) {
    let base = pc.path(format!("/{place}/app/{id}"));
    let deploy = base.join("x86_64/stable/0123abcd");
    fs::create_dir_all(&deploy).unwrap();
    fs::write(deploy.join("metadata"), format!("[Application]\nname={id}\n\n[Context]\n{context}\n")).unwrap();
    symlink("0123abcd", base.join("x86_64/stable/active")).unwrap();
    symlink("x86_64/stable", base.join("current")).unwrap();
}

fn overrides(pc: &Pc, id: &str) -> PathBuf {
    pc.path("/user/overrides").join(id)
}

fn open(list: &'static str) -> Flatpak {
    let slow: Arc<AtomicBool> = Arc::default();
    let waits = slow.clone();
    let prepare = move |pc: Pc| {
        let pc = pc.answers(move |cmd| match cmd {
            ["dnf", ..] => Some((0, "dnf5 version 5.2.0".into())),
            ["flatpak"] => Some((0, String::new())),
            ["flatpak", "list", ..] => Some(if list.is_empty() { (1, "error: broken".into()) } else { (0, list.trim_start_matches('-').into()) }),
            ["flatpak", all @ ..] if all.contains(&"org.example.Slow") => {
                while waits.load(Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Some((0, "[Application]\nname=org.example.Slow\n\n[Context]\nshared=network;\n".into()))
            }
            _ => None,
        });
        installed(&pc, "system", "org.example.Editor", "filesystems=host;\nshared=network;");
        installed(&pc, "user", "org.example.Calls", "devices=all;\nsockets=pulseaudio;\nshared=network;");
        installed(&pc, "system", "org.example.Clock", "");
        installed(&pc, "system", "org.example.Twice", "shared=network;");
        installed(&pc, "user", "org.example.Twice", "shared=network;");
        let (user, system) = (pc.path("/user"), pc.path("/system"));
        pc.with_env("FLATPAK_USER_DIR", user).with_env("FLATPAK_SYSTEM_DIR", system)
    };
    let mut rig = rig_with(prepare, 1120.0, 2000.0);
    rig.app().go_to("SECURITY");
    rig.frames(2);
    rig.press("App permissions");
    Flatpak { rig, slow }
}

fn cards(rig: &Rig) -> Vec<String> {
    let menu = ["Health", "Cleanup", "Security", "Monitoring", "System", "Network and time", "Automation"];
    let is_card = |b: &String| (b.ends_with(", closed") || b.ends_with(", open")) && !menu.iter().any(|m| b.starts_with(&format!("{m}, ")));
    rig.buttons().into_iter().filter(is_card).collect()
}

fn ticked(rig: &Rig, name: &str) -> Option<bool> {
    let all = rig.window.query_all_by(|n| n.label().as_deref() == Some(name));
    all.filter_map(|n| n.accesskit_node().toggled()).next().map(|t| t == egui::accesskit::Toggled::True)
}

#[test]
fn far_reaching_apps_come_first() {
    let Flatpak { mut rig, .. } = open(APPS);
    seen(&mut rig, "Photo Editor");
    assert_eq!(cards(&rig), ["Photo Editor, closed", "Video Calls, closed", "Clocks, closed", "Slow One, closed", "Twice, closed", "Twice, closed"]);
    assert!(rig.sees("Reaches a lot: All your files, and 1 more") && rig.sees("Nothing that is listed here") && rig.sees("1 permission"));
    assert!(rig.sees("Good to know") && rig.sees("Take a tick away to forbid it") && ticked(&rig, "All your files").is_none());
    rig.press("Photo Editor, closed");
    assert_eq!((ticked(&rig, "All your files"), ticked(&rig, "Internet")), (Some(true), Some(true)));
    rig.picture("app-permissions");
}

#[test]
fn taking_one_away_and_giving_it_back() {
    let Flatpak { mut rig, .. } = open(APPS);
    let file = overrides(&rig.pc, "org.example.Editor");
    seen(&mut rig, "Photo Editor");
    rig.press("Photo Editor, closed");
    rig.press("All your files");
    seen(
        &mut rig,
        "Photo Editor: \"All your files\" is taken away. Restart the app to make it count. If something in it stops working, tick it again.",
    );
    assert!(fs::read_to_string(&file).unwrap().contains("filesystems=!host"));
    assert!(ticked(&rig, "All your files") == Some(false) && rig.sees("Photo Editor, open"));
    assert!(rig.sees("1 permission. Changed by you") && rig.sees("The app asks for this, and it is taken away."));
    rig.press("Rescan"); // it stays open
    seen(&mut rig, "Take a tick away to forbid it");
    assert!(rig.sees("Photo Editor, open") && !rig.sees("Restart the app"));
    rig.press("All your files");
    seen(&mut rig, "Photo Editor: \"All your files\" is allowed again. Restart the app to make it count.");
    assert!(ticked(&rig, "All your files") == Some(true) && !rig.sees("Changed by you") && !file.exists());
}

#[test]
fn a_change_counts_for_both_installations() {
    let Flatpak { mut rig, .. } = open("-user\torg.example.Twice\tTwice\nsystem\torg.example.Twice\tTwice\n");
    seen(&mut rig, "Twice");
    assert_eq!(cards(&rig).len(), 2);
    rig.press("Twice, closed");
    rig.press("Internet");
    seen(&mut rig, "is taken away.");
    let changed = rig.window.query_all_by(|n| n.value().or(n.label()).is_some_and(|w| w.contains("Changed by you"))).count();
    assert_eq!(changed, 2);
}

#[test]
fn a_slow_one_is_waited_for_and_finished() {
    let Flatpak { mut rig, slow } = open(APPS);
    seen(&mut rig, "Slow One");
    rig.press("Slow One, closed");
    slow.store(true, Ordering::SeqCst);
    rig.press("Internet");
    rig.frames(3);
    assert!(ticked(&rig, "Internet") == Some(false) && !rig.can_use("Internet") && !rig.can_use("Rescan"));
    slow.store(false, Ordering::SeqCst);
    seen(&mut rig, "is taken away.");
    assert!(rig.can_use("Internet") && rig.can_use("Rescan"));
    // closed in the middle of it
    slow.store(true, Ordering::SeqCst);
    rig.press("Internet");
    assert!(rig.app().may_close() && rig.app().bridge.is_unfinished());
    let file = overrides(&rig.pc, "org.example.Slow");
    assert!(file.exists());
    slow.store(false, Ordering::SeqCst);
    let end = std::time::Instant::now();
    while rig.app().bridge.is_unfinished() {
        assert!(end.elapsed().as_secs() < 20);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(!file.exists());
}

#[test]
fn a_failure_is_said_and_the_tick_stays() {
    let Flatpak { mut rig, .. } = open(APPS);
    seen(&mut rig, "Video Calls");
    fs::write(rig.pc.path("/user/overrides"), "a file where the folder should be").unwrap();
    rig.press("Video Calls, closed");
    // with the keyboard, which stays where it was
    rig.window.query_all_by(|n| n.label().as_deref() == Some("All devices")).next().unwrap().focus();
    rig.frames(2);
    rig.key(egui::Key::Space);
    seen(&mut rig, "Video Calls wasn't changed.");
    assert_eq!(ticked(&rig, "All devices"), Some(true));
    let focused = rig.window.query_all_by(|n| n.is_focused()).next().and_then(|n| n.accesskit_node().label());
    assert_eq!(focused.as_deref(), Some("All devices"));
}

#[test]
fn the_search_leads_to_a_view_which_then_reads() {
    let Flatpak { mut rig, .. } = open(APPS);
    seen(&mut rig, "Photo Editor");
    rig.press("Security dashboard");
    rig.write("Search", "photo edit");
    rig.key(egui::Key::Enter);
    rig.frames(3);
    assert!(rig.sees("Photo Editor, closed") && rig.app().menu.page() == "SECURITY", "{:?}", rig.buttons());
    rig.app().go_to("CHECK-UP");
    let read = |rig: &mut Rig| rig.app().pages.capture.is_looking();
    assert!(!read(&mut rig));
    rig.write("Search", "camera and mic");
    assert!(!read(&mut rig), "looking for a view doesn't open it");
    rig.key(egui::Key::Enter);
    rig.frames(3);
    assert!(read(&mut rig) && rig.sees("Right now"));
}

#[test]
fn nothing_installed_and_nothing_said() {
    let Flatpak { mut rig, .. } = open("-");
    seen(&mut rig, "No Flatpak or Snap apps are installed.");
    assert!(cards(&rig).is_empty() && !rig.sees("Good to know"));
    let Flatpak { mut rig, .. } = open("");
    seen(&mut rig, "The list couldn't be read: ");
    assert!(cards(&rig).is_empty() && rig.can_use("Rescan"));
}

#[test]
fn snap_does_not_answer() {
    let prepare = |pc: Pc| pc.programs(&[("snap", 1, "")]);
    let mut rig = rig_with(prepare, 1120.0, 1000.0);
    rig.app().go_to("SECURITY");
    rig.frames(2);
    rig.press("App permissions");
    seen(&mut rig, "Snap didn't answer, so its apps are missing here.");
    assert!(!rig.sees("No Flatpak or Snap apps are installed."));
}
