// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Virus scan, with a made-up scanner that takes one file for a virus.

mod common;

use common::{Rig, rig_with};
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};

fn page(there: bool) -> Rig {
    page_with(there, |_| {})
}

fn page_with(there: bool, before: impl FnOnce(&crew::pc::Pc)) -> Rig {
    let mut rig = rig_with(
        |pc| {
            pc.put("/home/alex/Downloads/bad.sh", "echo bad");
            pc.put("/home/alex/Downloads/fine.txt", "fine");
            before(&pc);
            let pc = pc.programs(&[("systemctl", 1, "")]);
            let bad = pc.home.join("Downloads/bad.sh");
            pc.answers(move |cmd| match cmd {
                ["clamscan"] => there.then(|| (0, String::new())),
                ["clamscan", ..] => {
                    let found = if bad.exists() { format!("{}: Win.Test-1 FOUND\n", bad.display()) } else { String::new() };
                    Some((i32::from(bad.exists()), format!("/x/fine.txt: OK\n{found}")))
                }
                ["freshclam"] => there.then(|| (0, String::new())),
                ["dnf", ..] => Some((0, "dnf5 version 5.2.0".into())),
                ["systemctl", ..] => Some((1, String::new())),
                ["sha256sum", file] => Some((0, format!("{}  {file}\n", "a1".repeat(32)))),
                _ => None,
            })
        },
        1120.0,
        1000.0,
    );
    rig.app().go_to("VIRUS SCAN");
    rig.read("the page has looked", |_| true);
    rig.picture("virus1");
    rig
}

#[test]
fn without_clamav_there_is_only_how_to_get_it() {
    let rig = page(false);
    assert!(
        rig.sees("ClamAV isn't installed on this PC") && rig.sees("sudo dnf install clamav clamav-freshclam") && !rig.can_use("Scan all my files")
    );
}

/// ClamAV can be uninstalled while something is still locked away. Putting it back needs no scanner.
#[test]
fn what_is_locked_away_is_there_without_clamav() {
    let mut rig = page_with(false, |pc| {
        let folder = crew::names::data(pc).join("quarantine");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("1.file"), "echo bad").unwrap();
        let path = pc.home.join("Downloads/locked.sh");
        let note = format!(r#"{{"path":{path:?},"mode":420,"name":"Win.Test-1","at":1790000000}}"#);
        std::fs::write(folder.join("1.json"), note).unwrap();
    });
    assert!(rig.sees("sudo dnf install clamav clamav-freshclam"));
    rig.choose("~/Downloads/locked.sh, Win.Test-1");
    assert!(rig.can_use("Put it back…") && rig.can_use("Delete for good…"));
}

#[test]
fn from_the_scan_to_the_quarantine_and_back() {
    let mut rig = page(true);
    let bad = rig.app().bridge.pc.home.join("Downloads/bad.sh");
    assert!(rig.lines().iter().any(|l| l.starts_with("List of known viruses, Not there yet")), "{:?}", rig.lines());
    assert!(rig.sees("Renew the list first."));
    rig.press("Scan Downloads"); // only looks, so nobody has to say yes
    rig.read("the scan has found something", |lines| lines.iter().any(|l| l.contains("Win.Test-1")));
    rig.picture("virus2");
    rig.idle();
    assert!(rig.output().contains("ClamAV found 1 file that it calls dangerous.") && bad.exists(), "{}", rig.output());
    rig.choose("~/Downloads/bad.sh, Win.Test-1");
    assert!(!rig.can_use("Delete for good…") && !rig.can_use("All into quarantine…"));
    rig.press("Into quarantine…");
    rig.asks("Move ~/Downloads/bad.sh into quarantine?");
    rig.answer("y");
    rig.read("it is locked away", |lines| lines.iter().any(|l| l.contains("Locked away on")));
    rig.picture("virus3");
    assert!(!bad.exists());
    rig.choose("~/Downloads/bad.sh, Win.Test-1, Locked away");
    rig.press("Put it back…");
    rig.asks("Take ~/Downloads/bad.sh out of quarantine?");
    assert!(rig.warned("Only put it back if you are sure"));
    rig.answer("y");
    rig.until("it is back", |_| bad.exists());
}

/// Somebody who can't see the screen has to know what the next button is about.
#[test]
fn a_screen_reader_hears_which_line_is_chosen() {
    let mut rig = page(true);
    rig.window.get_by_role(Role::ListBox).focus();
    rig.frames(2);
    rig.key(egui::Key::ArrowDown);
    rig.frames(2);
    let line = rig.window.get_by(|n| n.role() == Role::ListBoxOption && n.is_selected() == Some(true));
    let node = line.accesskit_node();
    assert!(node.is_focused() && node.label().is_some_and(|l| l.starts_with("Now")), "{line:?}");
}

#[test]
fn a_found_file_that_is_gone_leaves_the_list() {
    let mut rig = page(true);
    let bad = rig.app().bridge.pc.home.join("Downloads/bad.sh");
    rig.press("Scan Downloads");
    rig.read("the scan has found something", |lines| lines.iter().any(|l| l.contains("Win.Test-1")));
    rig.idle();
    std::fs::remove_file(bad).unwrap();
    rig.press("Rescan");
    rig.read("it isn't listed any more", |lines| !lines.iter().any(|l| l.contains("Win.Test-1")));
}

#[test]
fn the_list_is_renewed_by_the_administrator() {
    let mut rig = page(true);
    rig.press("Renew the list…");
    rig.asks("Renew the list of known viruses?");
    rig.answer("y");
    let helper = rig.helper.clone();
    rig.until("the helper was asked", |_| helper.asked() == ["virus-update"]);
}

/// Chooses fine.txt from the Downloads folder, and waits for what is asked about it.
fn choose_a_download(rig: &mut Rig) {
    rig.press("Check a download…");
    rig.until("the picker is there", |app| !app.sheets.is_empty());
    rig.frames(20);
    for _ in 0..200 {
        if rig.sees("fine.txt") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        rig.frames(1);
    }
    rig.press("fine.txt, 4 B");
    rig.press("Open");
    rig.until("the picker is gone", |app| app.sheets.is_empty());
    for _ in 0..200 {
        if rig.can_use("Check it") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        rig.frames(1);
    }
}

/// Presses the button of the form and waits for the answer in the live output.
fn check_it(rig: &mut Rig, answer: &str) -> String {
    rig.press("Check it");
    for _ in 0..500 {
        if rig.output().contains(answer) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        rig.frames(1);
    }
    rig.idle();
    let said = rig.output();
    assert!(said.contains(answer), "{said}");
    said
}

/// It needs no scanner, so the button is there without one.
#[test]
fn a_download_and_the_checksum_from_the_website() {
    let mut rig = page(false);
    assert!(rig.can_use("Check a download…") && !rig.can_use("Scan all my files"));
    choose_a_download(&mut rig);
    assert!(rig.sees("Check ~/Downloads/fine.txt") && rig.sees("No checksum or signature lies next to this file."));
    rig.picture("download1");
    rig.write("Checksum from the website", "the one from the website");
    rig.press("Check it");
    assert!(rig.sees("That isn't a checksum."));
    assert!(rig.can_use("Check it"), "what was written is still there");
    rig.write("Checksum from the website", &format!("SHA256: {}", "A1".repeat(32)));
    let said = check_it(&mut rig, "fine.txt: The checksum is right");
    assert!(said.contains("The SHA-256 checksum is the one that you have pasted."), "{said}");
    assert!(said.contains("sha256sum") && !said.contains("Continue?"), "{said}");
    rig.picture("download2");

    choose_a_download(&mut rig);
    rig.write("Checksum from the website", &"b2".repeat(32));
    let said = check_it(&mut rig, "fine.txt: IT DOESN'T MATCH, don't open this file");
    assert!(!said.contains("This didn't work"), "{said}");
    rig.picture("download3");
}

#[test]
fn a_download_with_a_list_next_to_it() {
    let mut rig = page(true);
    let list = rig.app().bridge.pc.home.join("Downloads/SHA256SUMS");
    std::fs::write(list, format!("{}  fine.txt\n", "a1".repeat(32))).unwrap();
    choose_a_download(&mut rig);
    assert!(rig.sees("This lies next to it and is compared: SHA256SUMS."));
    let said = check_it(&mut rig, "fine.txt: The checksum is right");
    assert!(said.contains("The SHA-256 checksum is the same as in ~/Downloads/SHA256SUMS."), "{said}");
}

/// systemd and the program that hears when a file is opened are there as well.
fn watching(before: impl FnOnce(&crew::pc::Pc)) -> Rig {
    watching_with(before, |pc| pc)
}

fn watching_with(before: impl FnOnce(&crew::pc::Pc), after: impl FnOnce(crew::pc::Pc) -> crew::pc::Pc) -> Rig {
    let mut rig = rig_with(
        |pc| {
            pc.put("/run/systemd/system/x", "");
            pc.put("/home/alex/Downloads/bad.sh", "echo bad");
            pc.put("/home/alex/Downloads/fine.txt", "fine");
            pc.put("/home/alex/Documents/a", "a");
            before(&pc);
            after(pc).answers(|cmd| match cmd {
                ["clamscan" | "freshclam" | "clamonacc", ..] | ["systemctl", "is-active", ..] => Some((0, String::new())),
                ["dnf", ..] => Some((0, "dnf5 version 5.2.0".into())),
                ["systemctl", ..] => Some((1, String::new())),
                ["sha256sum", file] => Some((0, format!("{}  {file}\n", "a1".repeat(32)))),
                _ => None,
            })
        },
        1120.0,
        1000.0,
    );
    rig.app().go_to("VIRUS SCAN");
    rig.read("the page has looked", |_| true);
    rig
}

#[test]
fn files_are_looked_at_as_they_are_opened() {
    let mut rig = watching(|_| {});
    let home = rig.pc.home.clone();
    assert!(
        rig.lines().iter().any(|l| l.starts_with("Files as they are opened, Not looked at")) && !rig.can_use("Stop looking at opened files…"),
        "{:?}",
        rig.lines()
    );
    rig.press("Look at files as they are opened…");
    rig.write("Folders, one in each line", "/etc");
    rig.press("Go on…");
    assert!(rig.sees("ClamAV can't look after /etc."));
    rig.write("Folders, one in each line", &home.join("Downloads").display().to_string());
    rig.picture("virus-watch");
    rig.press("Go on…");
    rig.asks("Look at files as they are opened?");
    assert!(rig.output().contains("ClamAV can be wrong.") && rig.output().contains("nothing is looked at"), "{}", rig.output());
    rig.answer("y");
    rig.idle();
    let wanted = format!("realtime on block {}", crew::base64::encode(home.join("Downloads").as_os_str().as_encoded_bytes()));
    assert!(rig.helper.asked().contains(&wanted), "{:?}", rig.helper.asked());
}

#[test]
fn what_was_found_as_files_were_opened() {
    let mut rig = watching(|pc| {
        let bad = pc.home.join("Downloads/bad.sh");
        pc.put("/etc/tux-crew/realtime.conf", format!("OnAccessIncludePath {}\nOnAccessPrevention yes\n", pc.home.join("Downloads").display()));
        pc.put(crew::realtime::LOG, format!("{}: Win.Test-1 FOUND\n/srv/gone: Win.Test-2 FOUND\n", bad.display()));
    });
    rig.picture("virus-watching");
    let lines = rig.lines();
    assert!(lines.iter().any(|l| l.starts_with("Files as they are opened, Looked at, viruses stay closed")), "{lines:?}");
    assert!(lines.iter().any(|l| l.starts_with("Found as files were opened (1)")), "what is gone isn't there: {lines:?}");
    rig.choose("~/Downloads/bad.sh, Win.Test-1");
    assert!(rig.can_use("Into quarantine…"));
    rig.press("Stop looking at opened files…");
    rig.asks("Stop looking at files as they are opened?");
    rig.answer("y");
    rig.idle();
    assert!(rig.helper.asked().contains(&"realtime off".to_string()), "{:?}", rig.helper.asked());
}

/// Whoever says no to the step hasn't asked for the notification, either.
#[test]
fn the_notification_only_comes_with_the_step() {
    let mut rig = watching_with(
        |_| {},
        |pc| {
            let app = pc.put("/opt/apps/Tux_Crew.AppImage", "").display().to_string();
            pc.with_env("APPIMAGE", &app)
        },
    );
    for (answer, tells) in [("n", false), ("y", true)] {
        rig.press("Look at files as they are opened…");
        assert!(rig.sees("Show me a notification when it finds something"));
        rig.write("Folders, one in each line", &rig.pc.home.join("Downloads").display().to_string());
        rig.press("Go on…");
        rig.asks("Look at files as they are opened?");
        assert!(rig.output().contains("a small part of Tux Crew runs from now on whenever you are signed in"), "{}", rig.output());
        rig.answer(answer);
        rig.idle();
        // another step that works says nothing about it
        rig.press("Renew the list…");
        rig.frames(3);
        if rig.app().bridge.prompt.is_open() {
            rig.frames(10);
            rig.answer("y");
        }
        rig.idle();
        let pc = rig.pc.clone();
        rig.until("it is as wanted", move |_| crew::alerts::load(&pc).viruses == tells);
        if tells {
            break;
        }
        // the page with the USB sticks brings its own form for a download
        rig.press("Look at files as they are opened…");
        rig.write("Folders, one in each line", &rig.pc.home.join("Downloads").display().to_string());
        rig.press("Go on…");
        rig.asks("Look at files as they are opened?");
        rig.answer("n");
        rig.idle();
        let file = rig.pc.home.join("Downloads/fine.txt");
        tux_crew::pages::virus::check_this(rig.app(), file);
        rig.frames(20);
        rig.write("Checksum from the website", &"A1".repeat(32));
        check_it(&mut rig, "fine.txt: The checksum is right");
        assert!(!crew::alerts::load(&rig.pc).viruses);
    }
}

#[test]
fn everything_that_was_found_goes_into_quarantine() {
    let mut rig = watching(|pc| {
        let one = pc.put("/home/alex/Downloads/worse.sh", "echo worse");
        pc.put("/etc/tux-crew/realtime.conf", format!("OnAccessIncludePath {}\n", pc.home.join("Downloads").display()));
        pc.put(
            crew::realtime::LOG,
            format!("{}: Win.Test-1 FOUND\n{}: Win.Test-2 FOUND\n", pc.home.join("Downloads/bad.sh").display(), one.display()),
        );
    });
    rig.press("All into quarantine…");
    rig.until("it asks", |app| app.bridge.prompt.is_open());
    rig.frames(10);
    rig.answer("y");
    rig.idle();
    let left = ["bad.sh", "worse.sh"].iter().filter(|name| rig.pc.home.join("Downloads").join(name).exists()).count();
    assert_eq!(left, 0, "{}", rig.output());
}
