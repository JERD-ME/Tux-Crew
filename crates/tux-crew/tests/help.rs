// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What helps when something doesn't work: the guide, the help report, the network check, and the buttons of the check-up that lead to other pages.

mod common;

use common::{Rig, rig_with};
use crew::pc::Pc;
use crew::step::Mark;
use egui::accesskit::Role;
use egui_kittest::kittest::Queryable;

const INFO: &str = "Server Name: PulseAudio (on PipeWire 1.4.9)\nDefault Sink: alsa_output.pci.analog\nDefault Source: x\n";
const SINKS: &str = "Sink #1\n\tState: RUNNING\n\tName: alsa_output.pci.analog\n\tDescription: Loudspeakers\n\tSample Specification: s32le 2ch 48000Hz\n\tMute: yes\n\tVolume: front-left: 1 / 70% / 0 dB\n";
const OTHER: &str = "\nSink #2\n\tState: IDLE\n\tName: alsa_output.usb\n\tDescription: Headset\n\tSample Specification: s16le 2ch 48000Hz\n\tMute: no\n\tVolume: front-left: 1 / 50% / 0 dB\n";

fn muted(pc: Pc) -> Pc {
    pc.answers(|cmd| match cmd {
        ["pactl", "info"] => Some((0, INFO.into())),
        ["pactl", "list", "sinks"] => Some((0, format!("{SINKS}{OTHER}"))),
        ["pactl", ..] => Some((0, String::new())),
        _ => None,
    })
}

fn guide(prepare: impl FnOnce(Pc) -> Pc) -> Rig {
    let mut rig = rig_with(prepare, 1120.0, 1000.0);
    rig.app().go_to("FIX SOMETHING");
    rig.frames(2);
    for _ in 0..500 {
        if rig.can_use("No sound") {
            return rig;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        rig.frames(1);
    }
    panic!("{:?}", rig.buttons());
}

#[test]
fn the_guide_finds_the_reason_and_offers_what_helps() {
    let mut rig = guide(muted);
    assert_eq!(rig.app().pages.in_view("FIX SOMETHING"), "WHAT IS WRONG");
    rig.picture("guide");
    rig.press("No sound");
    rig.until("it has looked", |app| app.pages.guide.checks.ran && app.bridge.job.is_none());
    let found = rig.app().pages.guide.checks.found.clone();
    assert_eq!((found[0].status, found[1].status), (Mark::Warn, Mark::Warn), "{found:?}");
    assert!(found[0].summary.starts_with("Most likely: Sound output."), "{}", found[0].summary);
    rig.picture("guide-found");
    let button = rig.buttons().into_iter().find(|b| b.contains("Turn the sound on")).unwrap_or_else(|| panic!("{:?}", rig.buttons()));
    rig.press(&button);
    rig.until("it did it and looked again", |app| app.bridge.job.is_none() && app.pages.guide.checks.ran);
    assert!(!rig.app().bridge.prompt.is_open()); // as harmless as the volume control
    rig.press("Something else");
    assert!(rig.can_use("The disk is full"));
}

/// Each has a line of its own under the same title, and each line its own button.
#[test]
fn two_controllers_with_something_wrong() {
    let mut rig = guide(|pc| {
        pc.put("/proc/bus/input/devices", crew::controllers::made_up::DEVICES);
        for (place, product) in [("1-7", "XBOX ACC"), ("1-8", "Another")] {
            for (file, text) in [("idVendor", "045e"), ("idProduct", "02e6"), ("product", product)] {
                pc.put(&format!("/sys/bus/usb/devices/{place}/{file}"), text);
            }
            pc.put(&format!("/sys/bus/usb/devices/{place}:1.0/bInterfaceClass"), "ff");
        }
        pc
    });
    rig.press("A game controller doesn't work");
    rig.until("it has looked", |app| app.pages.guide.checks.ran && app.bridge.job.is_none());
    let found = rig.app().pages.guide.checks.found.clone();
    let wrong = found.iter().filter(|r| r.title == "Game controllers" && r.status == Mark::Warn).count();
    assert!(wrong > 1, "{found:?}");
    assert_eq!(found[0].summary.matches("Game controllers").count(), 1, "{}", found[0].summary);
    rig.picture("two-controllers");
    let all = rig.window.query_all_by(|n| n.label().is_some_and(|l| l.starts_with("Open Controllers")) && n.role() == Role::Button);
    let last = all.last().unwrap_or_else(|| panic!("{:?}", rig.buttons()));
    last.click();
    rig.frames(4);
    assert_eq!(rig.app().pages.in_view("GAMING"), "CONTROLLERS");
}

#[test]
fn videos_that_do_not_play() {
    let mut rig = guide(|pc| {
        pc.put("/etc/os-release", "ID=fedora\nVERSION_ID=45\n");
        pc.programs(&[("dnf", 0, ""), ("rpm", 0, "ffmpeg-free\tFedora Project\ngstreamer1\tFedora Project\n")])
    });
    rig.press("Videos don't play");
    rig.until("it has looked", |app| app.pages.guide.checks.ran && app.bridge.job.is_none());
    let button = rig.buttons().into_iter().find(|b| b.contains("Set up RPM Fusion")).unwrap_or_else(|| panic!("{:?}", rig.buttons()));
    rig.press(&button);
    rig.until("it asks", |app| app.bridge.prompt.is_open());
    assert!(rig.output().replace('\n', " ").contains("Volunteers keep it up, and not Fedora."), "{}", rig.output());
    assert!(rig.helper.asked().is_empty());
    rig.helper.say("add-source rpmfusion-free", 0, &["It is set up."]);
    rig.answer("y");
    rig.until("it did it and looked again", |app| app.bridge.job.is_none() && app.pages.guide.checks.ran);
    assert_eq!(rig.helper.asked(), ["add-source rpmfusion-free"]);
}

#[test]
fn nothing_found_leads_to_the_help_report() {
    let mut rig = guide(|pc| pc.answers(|_| Some((1, String::new()))));
    rig.press("It gets hot or loud");
    rig.until("it has looked", |app| app.pages.guide.checks.ran && app.bridge.job.is_none());
    assert!(rig.sees("Nothing here explains it."));
    let button = rig.buttons().into_iter().find(|b| b.contains("Help report") && b.len() > "Help report".len()).unwrap_or("Help report".into());
    rig.press(&button);
    assert_eq!(rig.app().pages.in_view("FIX SOMETHING"), "HELP REPORT");
}

#[test]
fn the_help_report_is_shown_before_anything_else() {
    let mut rig = rig_with(|pc| pc.answers(|_| Some((1, String::new()))), 1120.0, 1000.0);
    rig.app().go_to("HELP REPORT");
    rig.frames(2);
    assert!(!rig.can_use("Copy") && !rig.can_use("Save as a file…"));
    rig.write("The problem", "The screen stays black");
    rig.press("Programs that crashed"); // not that part
    rig.press("Write the report");
    rig.until("it is written", |app| !app.pages.helpreport.text.is_empty());
    let text = rig.app().pages.helpreport.text.clone();
    assert!(
        text.contains("The screen stays black") && text.contains("==== The PC and its system ====") && !text.contains("Programs that crashed"),
        "{text}"
    );
    assert!(rig.sees("The screen stays black") && rig.can_use("Copy") && rig.can_use("Write it again"));
    rig.write("The report", "Only this");
    assert_eq!(rig.app().pages.helpreport.text, "Only this");
    rig.press("Copy");
    assert!(rig.sees("Copied. Paste it where you ask for help."));
    // what somebody wrote into it isn't thrown away without a question
    rig.press("Write it again");
    rig.asks("Write the report again?");
    assert!(rig.warned("What you have changed in the text is lost then."));
    rig.answer("n");
    rig.idle();
    assert_eq!(rig.app().pages.helpreport.text, "Only this");
    // emptied to paste something else, the field stays
    rig.app().pages.helpreport.text.clear();
    rig.frames(2);
    assert!(rig.can_use("The report") && rig.can_use("Copy") && rig.can_use("Write it again"));
    rig.app().pages.helpreport.text = text;
    rig.press("Write it again");
    rig.until("it is at work", |app| app.bridge.job.is_some() || app.bridge.free());
    rig.until("it is written again", |app| app.bridge.job.is_none() && app.bridge.free());
    rig.frames(2);
    assert!(rig.can_use("The report"));
    assert_eq!(rig.output().matches("Write the report again?").count(), 1, "nothing was changed in it, so nobody asks");
    rig.picture("help-report");
}

#[test]
fn the_network_check() {
    let mut rig = rig_with(|pc| pc.answers(|_| Some((1, String::new()))), 1120.0, 1000.0);
    rig.app().go_to("NETWORK CHECK");
    rig.frames(2);
    assert_eq!(rig.app().menu.page(), "CONNECTIONS");
    assert!(rig.sees("It asks your router"));
    rig.press("Check the network");
    rig.until("it has looked", |app| app.pages.netcheck.checks.ran && app.bridge.job.is_none());
    let found = &rig.app().pages.netcheck.checks.found;
    assert_eq!(found[0].status, Mark::Warn, "{found:?}"); // the made-up PC has no network
    assert!(rig.can_use("Rescan"));
    rig.picture("network-check");
}

#[test]
fn a_line_of_the_checkup_leads_to_the_page_that_knows_more() {
    let mut rig = rig_with(|pc| pc.answers(|_| Some((1, String::new()))), 1120.0, 2400.0);
    rig.app().go_to("CHECK-UP");
    rig.frames(2);
    let start = rig.buttons().into_iter().find(|b| b.contains("check-up") || b.contains("Scan") || b.contains("scan")).unwrap_or_default();
    assert!(!start.is_empty(), "{:?}", rig.buttons());
    rig.press(&start);
    rig.idle();
    let button = rig.buttons().into_iter().find(|b| b.contains("Security dashboard")).unwrap_or_else(|| panic!("{:?}", rig.buttons()));
    rig.picture("checkup-found");
    rig.press(&button);
    assert_eq!((rig.app().menu.page(), rig.app().pages.in_view("SECURITY")), ("SECURITY", "SECURITY CHECK"));
}

/// On a PC where systemd hangs, the window has to come all the same: it is opened to repair just that.
#[test]
fn the_repairs_are_looked_up_when_the_page_opens() {
    let asked = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let log = asked.clone();
    let prepare = move |pc: Pc| {
        pc.put("/run/systemd/system/x", "");
        pc.answers(move |cmd| {
            log.lock().unwrap().push(cmd.join(" "));
            match cmd {
                ["systemctl", "--user", "is-active", units @ ..] => Some((0, vec!["active"; units.len()].join("\n"))),
                _ => None,
            }
        })
    };
    let mut rig = rig_with(prepare, 1120.0, 1000.0);
    rig.frames(3);
    assert!(!asked.lock().unwrap().iter().any(|cmd| cmd.contains("is-active")), "{asked:?}");
    rig.app().go_to("REPAIRS");
    rig.frames(2);
    for _ in 0..1000 {
        if rig.can_use("Restart sound") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        rig.frames(1);
    }
    assert!(rig.can_use("Restart sound") && !rig.sees("Looking…"), "{:?}", rig.buttons());
    assert!(rig.output().contains("systemctl --user is-active"));
}
