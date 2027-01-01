// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The pages for the security tools, on a made-up PC that has all of them.

mod common;

use common::{Rig, rig_with};
use crew::base64;
use crew::pc::Pc;

const REST: &str = "Show the rest, with your password…";

/// All tools are there, and everything that can run runs.
fn all_tools(pc: Pc) -> Pc {
    let pc = pc.answers(|cmd| match cmd {
        ["systemctl", "is-active", ..] => Some((0, "active".into())),
        ["fail2ban-client" | "cscli" | "suricata-update" | "usbguard" | "aide" | "lynis" | "auditctl" | "ausearch" | "suricata", ..] => Some((0, String::new())),
        ["rpm", ..] => Some((1, String::new())),
        ["dnf", "--version"] => Some((0, "dnf5 version 5.4".into())),
        ["dnf", "history", "list"] => Some((0, "  3 dnf install htop".into())),
        ["dnf", "history", "info", ..] => Some((
            0,
            "Transaction ID : 3\nBegin time     : 2026-12-01 10:00:00\nPackages altered:\n  Install htop-0:3.4-1.fc45.x86_64 User fedora\n".into(),
        )),
        ["dnf", ..] if cmd.contains(&"list") => Some((
            0,
            r#"[{"name": "FEDORA-1", "type": "security", "severity": "Critical", "nevra": "openssl-3.5.4-2.fc45.x86_64"},
{"name": "FEDORA-2", "type": "security", "severity": "Low", "nevra": "nano-8.6-1.fc45.x86_64"}]"#
                .into(),
        )),
        ["dnf", ..] => Some((0, "[]".into())),
        ["fwupdmgr", ..] => Some((
            0,
            r#"{"SecurityAttributes": [
{"AppstreamId": "a", "HsiLevel": 1, "HsiResult": "enabled", "HsiResultSuccess": "not-enabled", "Name": "SPI write", "Description": "Anybody can write.", "Uri": "https://fwupd.github.io/x", "Flags": ["action-config-fw"]},
{"AppstreamId": "b", "HsiResult": "encrypted", "HsiResultSuccess": "encrypted", "Name": "Linux swap", "Flags": ["success", "runtime-issue"]}]}"#
                .into(),
        )),
        ["busctl", ..] => Some((0, "s \"HSI:0! (v2.0.20)\"\n".into())),
        _ => None,
    });
    pc.put("/run/systemd/system/x", "");
    pc.put("/etc/os-release", "ID=fedora\nVERSION_ID=45\n");
    for unit in ["fail2ban", "crowdsec", "suricata", "auditd", "usbguard"] {
        pc.put(&format!("/usr/lib/systemd/system/{unit}.service"), "");
    }
    pc.put("/sys/class/net/eth0/device/x", "");
    pc.put("/sys/class/net/wlan0/device/x", "");
    pc
}

/// Opens a page, and reads the rest of it with the password.
fn open(part: &'static str, look: &str, said: &str) -> Rig {
    let mut rig = rig_with(all_tools, 1120.0, 1500.0);
    rig.app().go_to(part);
    rig.until_usable(REST);
    rig.helper.say(look, 0, &said.lines().collect::<Vec<_>>());
    rig.press(REST);
    rig.idle();
    rig.read("the list can be read again", |_| true);
    assert!(!rig.can_use(REST), "the rest is there");
    rig.picture(&part.to_lowercase().replace(' ', "-"));
    rig
}

fn has(rig: &Rig, line: &str) {
    assert!(rig.lines().iter().any(|l| l.starts_with(line)), "no {line} in {:#?}", rig.lines());
}

/// Answers the open question with yes, and gives what the helper was asked for.
fn yes(rig: &mut Rig, question: &str) -> String {
    rig.asks(question);
    let before = rig.helper.asked().len();
    rig.answer("y");
    let helper = rig.helper.clone();
    rig.until("the helper was asked", move |_| helper.asked().len() > before);
    rig.idle();
    let asked = rig.helper.asked();
    asked[before..].iter().find(|one| !one.starts_with("look-")).cloned().unwrap_or_default()
}

const BANS: &str = "@@ fail2ban\non yes\n@@ jail sshd\nfailed 12\nnow 1\never 3\ntries 5\nwithin 600\nlasts 3600
ban 192.0.2.7\t2026-12-31 20:56:28\t2026-12-31 21:56:28\n@@ useful\nsshd\nnginx-http-auth\n@@ never\n192.168.1.0/24
@@ crowdsec\n@@ blocked\n7\t198.51.100.4\t14399\tcrowdsec\tcrowdsecurity/ssh-bf\tban\tDE\tExample Net\n8\tFR\t\tcscli\tby hand\tban\t\t
@@ bouncers\n@@ watched\ncrowdsecurity/sshd\tsshd support\n@@ more\ncrowdsecurity/nginx\tnginx support\n@@ lists\n203.0.113.9";

#[test]
fn addresses_that_are_blocked() {
    let mut rig = open("BLOCKED ADDRESSES", "look-bans", BANS);
    has(&rig, "192.0.2.7, fail2ban, sshd, until 2026-12-31 21:56");
    has(&rig, "198.51.100.4, CrowdSec, crowdsecurity/ssh-bf");
    has(&rig, "sshd, fail2ban, 5 tries within 10 minutes, then blocked: 1 hour, 3 blocked so far");
    assert!(rig.sees("3 addresses are blocked now.") && rig.sees("Nothing on this PC carries that out"));
    rig.choose("192.0.2.7");
    rig.press("Let it in again…");
    assert_eq!(yes(&mut rig, "Let 192.0.2.7 in again?"), "bans fail2ban free 192.0.2.7");
    // a whole country has no address
    rig.choose("FR, CrowdSec");
    assert!(!rig.can_use("Never block it…"));
    rig.press("Let it in again…");
    assert_eq!(yes(&mut rig, "Let FR in again?"), "bans crowdsec free-number 8");
    rig.choose("198.51.100.4");
    rig.press("Never block it…");
    rig.frames(2);
    rig.answer("n");
    rig.idle();
    rig.choose("nginx-http-auth");
    rig.press("Watch it…");
    assert_eq!(yes(&mut rig, "Watch nginx-http-auth?"), "bans fail2ban jail nginx-http-auth on");
}

#[test]
fn an_address_and_the_limits() {
    let mut rig = open("BLOCKED ADDRESSES", "look-bans", BANS);
    rig.press("Block an address…");
    rig.write("Address", "example");
    rig.press("Block it…");
    assert!(rig.sees("That isn't an address."));
    rig.write("Address", "203.0.113.80");
    rig.take("Program", "CrowdSec");
    rig.take("How long", "1 day");
    rig.press("Block it…");
    assert_eq!(yes(&mut rig, "Block 203.0.113.80?"), "bans crowdsec block 203.0.113.80 86400");
    rig.choose("sshd, fail2ban, 5 tries");
    rig.press("Change the limits…");
    rig.write("Tries", "0");
    rig.press("Go on…");
    assert!(rig.sees("It can be 1 to 1000 tries within 1 to 525600 minutes"));
    rig.write("Tries", "4");
    rig.write("Within so many minutes", "20");
    rig.take("Then blocked", "for good");
    rig.press("Go on…");
    assert_eq!(yes(&mut rig, "Change the limits of sshd?"), "bans fail2ban jail sshd on 4 1200 -1");
    rig.choose("fail2ban, Reads the logs");
    rig.press("Turn off…");
    rig.asks("Turn off fail2ban?");
    assert!(rig.output().contains("All that it has blocked gets in again"));
    assert_eq!(yes(&mut rig, "Turn off fail2ban?"), "guard fail2ban off");
}

#[test]
fn files_that_are_different() {
    let said = "@@ known 1798700000\n@@ report 1798760000 7 can\nAIDE found differences between database and filesystem!!\n
---------------------------------------------------\nAdded entries:\n---------------------------------------------------\n
f+++++++++++++++++: /usr/bin/new: file\n
---------------------------------------------------\nRemoved entries:\n---------------------------------------------------\n
f-----------------: /usr/bin/gone\n";
    let mut rig = open("CHANGED FILES", "look-aide", &format!("{said}\n@@ cut"));
    has(&rig, "/usr/bin/new: file, New");
    has(&rig, "/usr/bin/gone, Gone");
    assert!(rig.sees("The list is cut"));
    assert!(rig.sees("2 files are different without an update.") && !rig.sees("Its package had an update"));
    rig.press("All of it is right…");
    rig.asks("Accept the changes?");
    assert!(rig.output().replace('\n', " ").contains("2 files are different without an update."), "{}", rig.output());
    assert!(rig.output().replace('\n', " ").contains("all of that is accepted, too."));
    assert_eq!(yes(&mut rig, "Accept the changes?"), "aide-accept 1798760000");
    // only looks, so nobody is asked; the helper says that there is something
    rig.helper.say("aide-check", crew::step::ended::FOUND, &["AIDE found differences"]);
    rig.press("Compare the files");
    rig.idle();
    assert!(rig.helper.asked().contains(&"aide-check".into()) && rig.output().contains("Done, found files to look at"), "{}", rig.output());
    rig.press("Remember the files…");
    rig.asks("Remember the files?");
    assert!(rig.output().contains("count as right"));
    assert_eq!(yes(&mut rig, "Remember the files?"), "aide-remember");
}

#[test]
fn hints_of_lynis() {
    let said = "@@ report\nlynis_version=3.1.4\nreport_datetime_start=2026-12-31 21:00:00\nwarning[]=FIRE-4512|iptables module(s) loaded, but no rules active|-|-|
suggestion[]=SSH-7408|Consider hardening SSH configuration|LogLevel (set INFO to VERBOSE)|-|\nlynis_tests_done=250\nhardening_index=66
report_datetime_end=2026-12-31 21:00:26\n@@ skipped\nBOOT-5122\n@@ always-skipped\n";
    let mut rig = open("SYSTEM AUDIT", "look-lynis", said);
    assert!(rig.sees("The audit of 2026-12-31 21:00 gave 66 of 100 points in 250 tests."));
    rig.choose("iptables module(s) loaded");
    rig.press("Leave it out…");
    assert_eq!(yes(&mut rig, "Leave out FIRE-4512?"), "lynis-skip FIRE-4512 on");
    rig.choose("BOOT-5122");
    rig.press("Take it in again…");
    assert_eq!(yes(&mut rig, "Take in BOOT-5122 again?"), "lynis-skip BOOT-5122 off");
    rig.helper.say("lynis-details SSH-7408", 0, &["Result: LogLevel is INFO"]);
    rig.choose("Consider hardening SSH");
    rig.press("What Lynis saw");
    rig.idle();
    assert!(rig.output().contains("Result: LogLevel is INFO"));
    rig.press("Audit the system");
    rig.idle();
    assert!(rig.helper.asked().contains(&"lynis-run".into()));
}

#[test]
fn the_audit_log() {
    let said =
        "@@ state 1\nlost 3\nbacklog 0\n@@ refused\n/srv/a b\n@@ others 2\n@@ sets\naccounts\n@@ own\nall\t/srv/a b\nchanges\t/etc/hosts\n@@ events
4\t100\t200\tUSER_AUTH\tsystem\troot\tauthenticated\tfailed\talex\t/usr/sbin/sshd\t
2\t100\t150\tSYSCALL\talex\troot\topened-file\tsuccess\t/etc/sudoers.d/x\t/usr/bin/vim\ttux-crew-admin\n@@ more 7";
    let mut rig = open("AUDIT LOG", "look-audit", said);
    assert!(rig.sees("The audit is on.") && rig.sees("3 events were lost") && rig.sees("7 lines more aren't shown."));
    has(&rig, "/srv/a b, Not watched now");
    rig.choose("/etc/hosts");
    rig.press("Stop watching it…");
    assert_eq!(yes(&mut rig, "Stop watching /etc/hosts?"), format!("audit path {} off", base64::encode(b"/etc/hosts")));
    let off: Vec<String> = rig.lines().into_iter().filter(|line| line.ends_with(", Off") || line.contains(", Off,")).collect();
    assert!(!off.is_empty(), "{:#?}", rig.lines());
    rig.choose(&off[0]);
    rig.press("Watch it…");
    rig.until("it asks", |app| app.bridge.prompt.is_open());
    rig.frames(40);
    rig.answer("y");
    rig.idle();
    assert!(rig.helper.asked().iter().any(|one| one.starts_with("audit set ") && one.ends_with(" on")), "{:?}", rig.helper.asked());
}

#[test]
fn alerts_from_the_network() {
    let said = "@@ runs yes\n@@ starts yes\n@@ memory 500000000\n@@ card eth0\n@@ rules 48000 1798700000\n@@ muted\n1\t2210020\t\n@@ counted 900 4
@@ alerts 2026-12-31T10:00:00.1+0000\n1\t7\t3\t2026-12-31T10:00:01.1+0000\t2026-12-31T11:00:01.1+0000\t3\tallowed\tMisc\t2 192.0.2.7 198.51.100.4 53\tET INFO a; b
1\t8\t1\t2026-12-31T10:00:01.1+0000\t2026-12-31T11:00:01.1+0000\t1\tblocked\tTrojan\t\tET MALWARE z";
    let mut rig = open("NETWORK ALERTS", "look-suricata", said);
    has(&rig, "ET MALWARE z");
    rig.choose("ET INFO a; b");
    rig.press("Don't report it any more…");
    rig.take("When it comes", "from 192.0.2.7");
    rig.press("Go on…");
    assert_eq!(yes(&mut rig, "Don't report: ET INFO a; b?"), "suricata mute 1 7 192.0.2.7");
    rig.choose("2210020");
    rig.press("Report it again…");
    assert_eq!(yes(&mut rig, "Report rule 2210020 again?"), "suricata unmute 1 2210020");
    rig.press("Another network card…");
    rig.take("Network card", "wlan0");
    rig.press("Go on…");
    assert_eq!(yes(&mut rig, "Look at the network card wlan0?"), "suricata card wlan0");
    rig.press("Turn off…");
    assert_eq!(yes(&mut rig, "Turn off Suricata?"), "guard suricata off");
}

/// Rules of the firewall send all traffic through it, and whoever turns it off may have no network.
#[test]
fn alerts_where_all_traffic_goes_through() {
    let mut rig = open("NETWORK ALERTS", "look-suricata", "@@ runs yes\n@@ starts no\n@@ inline\n@@ card eth0\n@@ alerts 2026-12-31T10:00:00.1+0000");
    assert!(rig.sees("It has reported nothing since 2026-12-31 10:00.") && rig.sees("It doesn't run after the next start."));
    rig.press("Turn off…");
    rig.asks("Turn off Suricata?");
    assert!(rig.output().contains("this PC may have no network"));
    assert_eq!(yes(&mut rig, "Turn off Suricata?"), "guard suricata off told");
}

#[test]
fn devices_on_usb() {
    let said = "@@ state\nruns yes\nstarts yes\nothers block\n@@ devices\n1: allow id 1d6b:0002 name \"Hub\" hash \"AAA=\" with-interface 09:00:00
2: block id 1234:5678 name \"Stick\" hash \"BBB=\" with-interface { 08:06:50 03:01:01 }\n@@ rules\n1: allow id 1d6b:0002 name \"Hub\" hash \"AAA=\"\n";
    let mut rig = open("USB DEVICES", "look-usb", said);
    assert!(rig.sees("USBGuard is on, and 1 connected device is blocked."));
    rig.choose("Stick");
    rig.press("Allow it…");
    assert!(rig.sees("Is that what you plugged in?") && rig.sees("keyboard"));
    rig.take("How long", "always");
    rig.press("Go on…");
    assert_eq!(yes(&mut rig, "Allow Stick?"), "usb device 2 BBB= allow always");
    rig.press("Turn off…");
    rig.asks("Turn off USBGuard?");
    assert!(rig.output().contains("works as soon as it is plugged in"));
    assert_eq!(yes(&mut rig, "Turn off USBGuard?"), "usb off");
}

#[test]
fn what_the_firmware_protects() {
    let mut rig = rig_with(all_tools, 1120.0, 900.0);
    rig.app().go_to("FIRMWARE SECURITY");
    rig.read("it has looked", |lines| lines.len() == 4);
    has(&rig, "SPI write, Enabled, Level 1");
    assert!(rig.sees("1 protection is missing.") && rig.sees("Something about the running system makes that weaker."));
    rig.picture("firmware-security");
    rig.choose("SPI write");
    assert!(rig.sees("It is: Enabled. It should be: Not enabled.") && rig.can_use("Open its website"));
    assert!(rig.helper.asked().is_empty());
}

#[test]
fn holes_that_are_known() {
    let mut rig = rig_with(all_tools, 1120.0, 900.0);
    rig.app().go_to("KNOWN HOLES");
    rig.read("it has looked", |lines| lines.len() == 3);
    has(&rig, "openssl");
    assert!(
        rig.sees("2 entries are closed by updates that are ready.") && rig.sees("Holes without an update aren't in this list."),
        "{:?}",
        rig.lines()
    );
    rig.picture("known-holes");
    rig.press("Go to the updates");
    rig.frames(2);
    assert_eq!(rig.app().menu.page(), "CHECK-UP");
}

#[test]
fn settings_that_somebody_changed() {
    let said = format!("{}\n@@ x", BANS.replace("@@ never\n", "@@ changed\nsshd\n@@ old\n@@ never\n"));
    let mut rig = open("BLOCKED ADDRESSES", "look-bans", &said);
    rig.choose("sshd, fail2ban, 5 tries");
    rig.press("Back to the usual settings…");
    rig.frames(2);
    rig.until("it asks", |app| app.bridge.prompt.is_open());
    rig.frames(40);
    rig.answer("y");
    rig.idle();
    assert!(rig.helper.asked().contains(&"bans fail2ban jail sshd standard".into()), "{:?}", rig.helper.asked());
    rig.press("Put the lists together again…");
    rig.until("it asks", |app| app.bridge.prompt.is_open());
    rig.frames(40);
    rig.answer("y");
    rig.idle();
    assert!(rig.helper.asked().contains(&"bans fail2ban again".into()), "{:?}", rig.helper.asked());
}

#[test]
fn tools_that_do_not_answer() {
    let silent = "@@ fail2ban\n@@ fail2ban-silent\n@@ useful\n@@ never\n@@ crowdsec\n@@ crowdsec-off\n@@ watched\n@@ more\n";
    let rig = open("BLOCKED ADDRESSES", "look-bans", silent);
    assert!(!rig.sees("0 addresses are blocked now.") && rig.sees("fail2ban didn't say whom it blocks."));
    let rig = open("USB DEVICES", "look-usb", "@@ state\nruns yes\nstarts yes\nothers block\n@@ silent\n@@ silent\n");
    assert!(rig.sees("USBGuard is on, but it doesn't say what is connected or allowed."));
}

#[test]
fn usb_devices_that_are_thrown_out() {
    let said = "@@ state\nruns yes\nstarts yes\nothers reject\n@@ devices\n@@ rules\n";
    let rig = open("USB DEVICES", "look-usb", said);
    assert!(rig.sees("you can't allow it here") && !rig.sees("a new one is blocked"));
}

#[test]
fn a_known_holes_list_that_needs_a_program() {
    let mut rig = rig_with(
        |pc| {
            pc.put("/etc/os-release", "ID=arch\n");
            pc.programs(&[("pacman", 0, "")])
        },
        1120.0,
        900.0,
    );
    rig.app().go_to("KNOWN HOLES");
    rig.until_sees("arch-audit, which isn't installed");
    assert!(rig.sees("sudo pacman -S arch-audit"));
}

#[test]
fn usb_devices_that_nothing_stops() {
    let said = "@@ state\nruns yes\nstarts yes\nothers allow\n@@ devices\n1: allow id 1d6b:0002 name \"Hub\" hash \"AAA=\" with-interface 09:00:00
@@ rules\n1: allow id 1d6b:0002\n2: allow id 4444:0001 name \"Printer\"\n";
    let mut rig = open("USB DEVICES", "look-usb", said);
    assert!(rig.sees("its settings let in every device that no rule names") && !rig.sees("a new one is blocked"));
    // a rule without a name can be the one for what is connected
    let rules: Vec<String> = rig.lines().into_iter().filter(|line| line.contains(", Allowed")).collect();
    assert_eq!(rules.len(), 3, "{rules:?}");
    rig.choose("Printer");
    assert!(rig.can_use("Delete the rule…"));
}

#[test]
fn long_looks_can_be_stopped() {
    for (part, look, said, press, work) in [
        ("SYSTEM AUDIT", "look-lynis", "@@ report\nlynis_version=3.1.4\nsuggestion[]=SSH-7408|Consider this|-|-|\n", "Audit the system", "lynis-run"),
        (
            "CHANGED FILES",
            "look-aide",
            "@@ known 1798700000\n@@ report 1798760000 1 can\nAdded entries:\n\nf+++++++++++++++++: /etc/new\n",
            "Compare the files",
            "aide-check",
        ),
    ] {
        let mut rig = open(part, look, said);
        rig.helper.hold(work);
        rig.press(press);
        rig.until_usable("Stop");
        rig.helper.go_on();
        rig.idle();
    }
}
