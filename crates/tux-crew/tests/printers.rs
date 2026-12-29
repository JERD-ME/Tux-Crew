// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Printers, on a made-up PC.

mod common;

use std::sync::{Arc, Mutex};

use common::{Rig, rig_with};

const PRINTERS: &str = "printer office disabled since Fri 25 Dec 2026 10:00:00 AM CET -\n\tUnable to locate printer\n\tDescription: Office Laser\n\t\
    Alerts: offline-report media-empty-error\n\tLocation: First floor\nprinter Photo_Jet now printing Photo_Jet-14.  enabled since Fri 25 Dec\n\t\
    Description: \n\tAlerts: none\n";
const PAPERS: &str = "office-12  alex  1048576  Fri 25 Dec 2026 10:00:00 AM CET\noffice-13  kim  1024  Fri 25 Dec 2026 10:05:00 AM CET\n\
    Photo_Jet-14  alex  2048000  Fri 25 Dec 2026 10:06:00 AM CET\nPhoto_Jet-15  alex  5000  Fri 25 Dec 2026 10:07:00 AM CET\n";
const TITLES: &str = "Rank    Owner   Job     File(s)                         Total Size\n1st     alex    12      Tax return.pdf           \
    1048576 bytes\nactive  alex    14      Holiday photo.jpg               2048000 bytes\n";

fn page(there: bool) -> (Rig, Arc<Mutex<Vec<String>>>) {
    let did = Arc::new(Mutex::new(vec![]));
    let log = did.clone();
    let mut rig = rig_with(
        move |pc| {
            pc.answers(move |cmd| {
                let out = match cmd {
                    ["lpstat"] | ["lpq"] if there => "",
                    ["lpstat", "-r"] => "scheduler is running\n",
                    ["lpstat", "-l", "-p"] => PRINTERS,
                    ["lpstat", "-d"] => "system default destination: Photo_Jet\n",
                    ["lpstat", "-v"] => "device for office: ipp://192.0.2.7/ipp\ndevice for Photo_Jet: usb://Example/Jet?serial=1\n",
                    ["lpstat", "-a"] => "office accepting requests since Fri\nPhoto_Jet accepting requests since Fri\n",
                    ["lpstat", "-e"] => "office\nPhoto_Jet\nHall\n",
                    ["lpq", "-a"] => TITLES,
                    ["id", "-un"] => "alex\n",
                    ["systemctl", "show", "-p", "LoadState", "--value", "cups.service"] => "loaded\n",
                    // it is printed by now
                    ["cancel", "14"] if log.lock().unwrap().iter().any(|line| line == "late") => {
                        log.lock().unwrap().push("cancel 14".into());
                        return Some((1, "cancel: cancel-job failed: Job #14 is already completed - can't cancel.".into()));
                    }
                    ["lpstat", "-o"] if log.lock().unwrap().iter().any(|line| line == "silent") => return Some((crew::pc::TOO_SLOW, String::new())),
                    ["cancel" | "lpoptions", ..] => {
                        log.lock().unwrap().push(cmd.join(" "));
                        ""
                    }
                    ["lpstat", "-o"] => PAPERS,
                    _ => return None,
                };
                Some((0, out.into()))
            })
        },
        1120.0,
        1000.0,
    );
    if there {
        rig.app().go_to("PRINTERS");
        rig.read("the page has looked", |lines| lines.len() > 5);
    }
    (rig, did)
}

#[test]
fn what_is_stuck_and_getting_rid_of_it() {
    let (mut rig, did) = page(true);
    for line in [
        "Photo Jet (default), Printing, 2 documents",
        "Office Laser, Stopped, 2 documents",
        "Hall, Found in the network, Nothing",
        "Document 13, Another account, 1 KB",
        "Holiday photo.jpg, Yours, 2.0 MB",
    ] {
        assert!(rig.lines().iter().any(|l| l.starts_with(line)), "{line} in {:#?}", rig.lines());
    }
    rig.choose("Office Laser");
    assert!(rig.sees("It is off or can't be reached.\nThere is no paper in it.\nIt says: Unable to locate printer"));
    rig.picture("printers");
    // somebody else's is among them, so that needs the administrator
    rig.press("Clear what waits…");
    rig.asks("Clear what waits at Office Laser?");
    assert!(rig.output().contains("  Tax return.pdf, 1.0 MB\n  Document 13, 1 KB\nSome of these belong to other accounts"), "{}", rig.output());
    rig.answer("y");
    rig.idle();
    assert_eq!(rig.helper.asked(), ["printing cancel 12 13"]);
    assert!(did.lock().unwrap().is_empty());
    rig.press("Start it again…");
    rig.asks("Start Office Laser again?");
    rig.answer("y");
    rig.idle();
    assert_eq!(rig.helper.asked().last().unwrap(), "printing start office");
    // one's own, without a password
    rig.choose("Photo Jet");
    assert!(!rig.can_use("Start it again…") && !rig.can_use("Make it the default"));
    rig.press("Clear what waits…");
    rig.asks("Clear what waits at Photo Jet?");
    rig.answer("y");
    rig.idle();
    assert_eq!(*did.lock().unwrap(), ["cancel 14", "cancel 15"]);
}

#[test]
fn one_that_is_printed_already_does_not_keep_the_others() {
    let (mut rig, did) = page(true);
    did.lock().unwrap().push("late".into());
    rig.choose("Photo Jet");
    rig.press("Clear what waits…");
    rig.asks("Clear what waits at Photo Jet?");
    rig.answer("y");
    rig.idle();
    assert_eq!(*did.lock().unwrap(), ["late", "cancel 14", "cancel 15"]);
    assert!(rig.output().contains("1 of 2 couldn't be stopped"), "{}", rig.output());
}

/// No answer doesn't mean that nothing waits.
#[test]
fn a_print_service_that_hangs() {
    let (mut rig, did) = page(true);
    rig.choose("Photo Jet");
    did.lock().unwrap().push("silent".into());
    rig.press("Clear what waits…");
    let there = |rig: &Rig| rig.sees("didn't answer in time");
    rig.until("it says so", |app| app.bridge.free());
    rig.frames(3);
    assert!(there(&rig) && !rig.sees("Nothing waits there any more."));
    rig.press("Rescan");
    rig.read("the page has looked", |lines| lines.len() > 2);
    assert!(there(&rig) && !rig.sees("Nothing waits to be printed."));
}

#[test]
fn one_document_the_default_and_the_service() {
    let (mut rig, did) = page(true);
    rig.choose("Holiday photo.jpg");
    rig.press("Don't print this…");
    rig.asks("Don't print Holiday photo.jpg?");
    rig.answer("n");
    assert!(did.lock().unwrap().is_empty());
    rig.choose("Hall");
    rig.press("Make it the default");
    rig.idle();
    assert_eq!(*did.lock().unwrap(), ["lpoptions -d Hall"]);
    rig.press("Restart printing…");
    rig.asks("Restart printing?");
    rig.answer("y");
    rig.idle();
    assert_eq!(rig.helper.asked(), ["printing restart"]);
}

#[test]
fn not_on_a_pc_without_printing() {
    assert!(!page(false).0.app().all_parts().contains(&"PRINTERS"));
    assert!(page(true).0.app().all_parts().contains(&"PRINTERS"));
}
