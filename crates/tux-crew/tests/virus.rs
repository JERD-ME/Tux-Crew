// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Virus scan, with a made-up scanner that takes one file for a virus.

mod common;

use common::{Rig, rig_with};
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};

fn page(there: bool) -> Rig {
    let mut rig = rig_with(
        |pc| {
            pc.put("/home/alex/Downloads/bad.sh", "echo bad");
            pc.put("/home/alex/Downloads/fine.txt", "fine");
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
