// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The dashboard of the page Security, on made-up PCs with some of the tools.

mod common;

use common::{Rig, rig_with};
use crew::pc::Pc;
use crew::report::Cover;

/// systemd, ClamAV, fail2ban, USBGuard and AIDE are there, and only fail2ban runs.
fn some_tools(pc: Pc) -> Pc {
    let pc = pc.answers(|cmd| match cmd {
        ["systemctl", "is-active", unit] | ["systemctl", "is-active", "--quiet", unit] => {
            Some(if *unit == "fail2ban.service" { (0, "active".into()) } else { (3, "inactive".into()) })
        }
        ["clamscan" | "freshclam" | "fail2ban-client" | "usbguard" | "aide" | "clamonacc", ..] => Some((0, String::new())),
        ["ss", ..] => Some((0, String::new())),
        ["dnf", ..] => Some((0, "dnf5 version 5.2.0".into())),
        _ => None,
    });
    pc.put("/run/systemd/system/x", "");
    pc.put("/etc/os-release", "ID=fedora\nVERSION_ID=45\nSUPPORT_END=2099-01-01\n");
    pc.put("/usr/lib/systemd/system/fail2ban.service", "");
    pc.put("/sys/fs/selinux/enforce", "1");
    let head = format!("ClamAV-VDB:x:27500:2000000:90:x:y:builder:{:.0}", pc.now() - 40.5 * 86_400.0);
    pc.put("/var/lib/clamav/daily.cld", format!("{head:<512}"));
    pc
}

fn open(prepare: impl FnOnce(Pc) -> Pc, wide: f32, high: f32) -> Rig {
    let mut rig = rig_with(prepare, wide, high);
    rig.app().go_to("SECURITY");
    rig.until("it has looked", |app| !app.pages.security.is_looking());
    rig.frames(3);
    rig
}

#[test]
fn all_areas_at_once() {
    let mut rig = open(some_tools, 1120.0, 1500.0);
    let buttons = rig.buttons();
    for tile in [
        "Viruses: LOOK 1 thing to look at",
        "Changes to the system: INFO Nothing found, 2 things not covered",
        "Updates and known holes: INFO Not all of it was looked at",
    ] {
        assert!(buttons.iter().any(|b| b == tile), "no {tile} in {buttons:?}");
    }
    assert!(rig.sees("The list of known viruses is 40 days old") && rig.sees("Not covered. USBGuard is installed, but off."));
    assert!(rig.sees("Not covered. Lynis says which settings of the system could be safer."));
    assert!(rig.sees("not covered: ") && rig.sees("not looked at yet: "), "what was not looked at is named");
    assert!(!rig.pc.log_dir().exists(), "nobody asked for it, so it leaves no log");
    rig.picture("dashboard");
    // a tile shows only what belongs to it, with the pages about it
    rig.press("Apps and what they reach: INFO Nothing found, 1 thing not covered");
    rig.frames(3);
    assert!(rig.sees("On (SELinux is enforcing)") && !rig.sees("The list of known viruses is 40 days old"));
    assert!(rig.can_use("Browser extensions") && rig.can_use("Show all areas"));
    rig.press("Show all areas");
    rig.frames(3);
    assert!(rig.sees("The list of known viruses is 40 days old"));
}

#[test]
fn it_fits_into_a_narrow_window() {
    let mut rig = open(some_tools, 620.0, 1500.0);
    rig.picture("dashboard-narrow");
}

#[test]
fn more_with_the_password() {
    let mut rig = open(some_tools, 1120.0, 1500.0);
    assert!(rig.sees("fail2ban is on. More can only be read with your password."));
    rig.helper.say(
        "look-guards",
        0,
        &[
            "@@@ bans",
            "@@ fail2ban",
            "on yes",
            "@@ jail sshd",
            "tries 5",
            "within 600",
            "lasts 600",
            "ban 203.0.113.7\ta\tb",
            "@@@ usb",
            "@@ state",
            "runs yes",
            "starts yes",
        ],
    );
    rig.press("Show the rest, with your password…");
    rig.idle();
    rig.frames(3);
    assert!(rig.sees("1 address is blocked now") && rig.sees("Only devices that you have allowed work"), "{:?}", rig.buttons());
    assert!(rig.sees("Not covered. AIDE is installed, but doesn't know the files yet.") || rig.sees("More can only be read with your password."));
}

#[test]
fn what_is_missing_can_be_installed() {
    let mut rig = open(some_tools, 1120.0, 1500.0);
    rig.helper.say("preview-install lynis", 0, &["lynis 3.1.4"]);
    rig.press("Install Lynis…");
    rig.until("it asks", |app| app.bridge.prompt.is_open());
    rig.frames(8);
    assert!(rig.output().contains("lynis 3.1.4"), "{}", rig.output());
    rig.answer("n");
    rig.idle();
    assert!(!rig.helper.asked().iter().any(|one| one.starts_with("install")));
}

#[test]
fn a_line_leads_to_its_page() {
    let mut rig = open(some_tools, 1120.0, 1500.0);
    rig.press("Open USB devices, which has more about: USB devices");
    rig.frames(3);
    assert_eq!(rig.app().pages.in_view("SECURITY"), "USB DEVICES");
}

/// What takes long is only looked at when somebody asks, and not right any more after packages have come or gone.
#[test]
fn slow_lines_and_new_packages() {
    let mut rig = open(some_tools, 1120.0, 1500.0);
    let later = |rig: &mut Rig| rig.app().pages.security.found().iter().filter(|one| one.cover == Cover::Later).count();
    let before = later(&mut rig);
    assert!(before > 0);
    rig.press("Check everything");
    rig.idle();
    rig.frames(3);
    assert_eq!(later(&mut rig), 0);
    assert!(rig.pc.log_dir().exists(), "what somebody asked for is in a log");
    let app = rig.app();
    app.pages.changed_by(&app.bridge, ["install"]);
    assert_eq!(later(&mut rig), before);
}
