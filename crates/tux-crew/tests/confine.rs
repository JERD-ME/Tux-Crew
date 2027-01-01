// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Blocked programs, with a made-up log. Changes no rules.

mod common;

use common::{Rig, rig_with};

const REST: &str = "Show the rest, with your password…";
const HEAP: &str = "1703854689.843100 audit[7713]: AVC avc:  denied  { execheap } for  pid=7713 comm=\"wine-preloader\" scontext=unconfined_u:unconfined_r:unconfined_t:s0 tcontext=unconfined_u:unconfined_r:unconfined_t:s0 tclass=process permissive=0";
const WEB: &str = "1703854700.1 audit[90]: AVC avc:  denied  { read } for  pid=90 comm=\"httpd\" path=\"/srv/web/index.html\" dev=\"dm-0\" ino=5 scontext=system_u:system_r:httpd_t:s0 tcontext=unconfined_u:object_r:user_home_t:s0 tclass=file permissive=0";
const PRINT: &str = "1703854710.1 audit[91]: AVC avc:  denied  { write } for  pid=91 comm=\"cupsd\" name=\"spool\" dev=\"dm-0\" ino=6 scontext=system_u:system_r:cupsd_t:s0 tcontext=system_u:object_r:etc_t:s0 tclass=dir permissive=1";

/// mine: is the file with the wrong label the user's own? Works the same whoever runs the tests.
fn selinux(mode: &'static str, mine: bool) -> Rig {
    selinux_with(mode, mine, "dnf")
}

fn selinux_with(mode: &'static str, mine: bool, manager: &'static str) -> Rig {
    let mut rig = rig_with(
        |mut pc| {
            let me = if pc.uid == 0 { 1000 } else { pc.uid };
            pc.uid = if mine { me } else { me + 1 };
            pc.put("/sys/fs/selinux/enforce", mode);
            pc.put("/sys/fs/selinux/booleans/selinuxuser_execheap", "0 0");
            pc.put("/etc/selinux/config", "SELINUX=enforcing\n");
            std::os::unix::fs::chown(pc.put("/srv/web/index.html", ""), Some(me), None).unwrap();
            pc.put("/etc/group", "wheel:x:10:me\n");
            pc.put("/proc/self/status", "Gid:\t10\t10\n");
            pc.answers(move |cmd| match cmd {
                ["journalctl", ..] => Some((0, format!("{PRINT}\n{WEB}\n{HEAP}\n"))),
                ["restorecon", "-n", ..] => {
                    Some((0, "Would relabel /srv/web/index.html from u:object_r:user_home_t:s0 to u:object_r:httpd_sys_content_t:s0\n".into()))
                }
                ["dnf", ..] if manager == "dnf" => Some((0, "dnf5 version 5.2.0".into())),
                _ => None,
            })
        },
        1120.0,
        1000.0,
    );
    rig.app().go_to("BLOCKED PROGRAMS");
    rig.read("the page is read", |lines| lines.iter().any(|l| l.contains("httpd")));
    rig
}

#[test]
fn a_file_of_your_own_needs_no_password() {
    let mut rig = selinux("1", true);
    rig.choose("httpd");
    rig.press("Fix this…");
    rig.asks("Set the right labels in /srv/web/index.html?");
    rig.answer("y");
    rig.idle();
    // this made-up PC doesn't have the program, but it was called, and not the admin helper
    assert!(rig.helper.asked().is_empty() && rig.output().contains("\nrestorecon: "), "{}", rig.output());
}

#[test]
fn each_line_says_why_and_offers_the_smallest_change() {
    let mut rig = selinux("1", false);
    assert_eq!(rig.app().menu.page(), "SECURITY");
    rig.choose("httpd");
    assert!(rig.sees("The label of /srv/web/index.html is wrong"), "{:?}", rig.lines());
    rig.press("Fix this…");
    rig.asks("Set the right labels in /srv/web/index.html?");
    rig.answer("y");
    rig.idle();
    assert_eq!(rig.helper.asked().last().unwrap(), &crew::confine::label("/srv/web/index.html"));

    rig.choose("wine-preloader");
    assert!(rig.sees("Attackers do that too") && !rig.can_use("Only log this program…"));
    rig.press("Fix this…");
    rig.asks("Switch on selinuxuser_execheap?");
    assert!(rig.warned("easier to take over that way"));
    rig.answer("n");
    rig.idle();
    assert!(!rig.helper.asked().iter().any(|a| a.contains("execheap")));

    // that went through, so there is nothing to change about it
    rig.choose("cupsd");
    assert!(rig.sees("this was only written down") && !rig.can_use("Fix this…") && !rig.can_use("Only log this program…"));
    rig.choose("httpd");
    rig.press("Only log this program…");
    rig.asks("Only log what httpd_t does?");
    assert!(rig.warned("All others stay protected"));
    rig.answer("y");
    rig.idle();
    assert_eq!(rig.helper.asked().last().unwrap(), &crew::confine::loosen("httpd_t", true));
    rig.picture("confine-selinux");
}

/// A system that is an image has no package manager that the app can use.
#[test]
fn what_is_missing_has_a_name() {
    for (manager, words) in
        [("dnf", "this is needed: sudo dnf install policycoreutils-python-utils"), ("", "this is needed: the package “policycore")]
    {
        let mut rig = selinux_with("1", false, manager);
        rig.helper.say("look-confine", 0, &[]);
        rig.press(REST);
        rig.read("the rest", |_| true);
        rig.idle();
        rig.frames(3);
        assert!(rig.sees(words), "{manager}: {:?}", rig.lines());
    }
}

#[test]
fn turning_it_on_again() {
    let mut rig = selinux("0", false);
    assert!(!rig.can_use("Keep it on after a restart…"));
    rig.press("Turn it on again…");
    rig.asks("Turn SELinux on again?");
    rig.answer("y");
    rig.idle();
    assert_eq!(rig.helper.asked().last().unwrap(), "confine on");
    assert!(!rig.buttons().iter().any(|b| b.to_lowercase().contains("turn it off")));
}

#[test]
fn an_app_that_ubuntu_does_not_let_start() {
    let log = "NOW.7 kernel: audit: type=1400 audit(NOW.3:47): apparmor=\"DENIED\" operation=\"userns_create\" class=\"namespace\" profile=\"unconfined\" pid=8 comm=\"notes\" requested=\"userns_create\" denied=\"userns_create\" target=\"unprivileged_userns\" execpath=\"/opt/notes/notes\"";
    let log = &log.replace("NOW", &(crew::text::now() as u64 - 60).to_string()); // only the last week counts
    let mut rig = rig_with(
        |pc| {
            pc.put("/sys/module/apparmor/parameters/enabled", "Y\n");
            pc.put("/proc/sys/kernel/apparmor_restrict_unprivileged_userns", "1\n");
            pc.put("/opt/notes/notes", "");
            pc.put("/etc/apparmor.d/tux-crew.chat.1234", "profile tux-crew.chat.1234 \"/opt/chat/chat\" flags=(unconfined) {\n  userns,\n}\n");
            pc
        },
        1120.0,
        1000.0,
    );
    rig.app().go_to("BLOCKED PROGRAMS");
    rig.read("the page is read", |lines| lines.iter().any(|l| l.contains("AppArmor")));
    let profiles = "enforce\tusr.bin.man\t\tman\nenforce\tcupsd\tloose\tcupsd\nunconfined\ttux-crew.chat.1234\tours\ttux-crew.chat.1234\nunconfined\tbusybox\t\tbusybox\ncomplain\tx\t\tx";
    let lines: Vec<&str> = [&["@@ log", log, "@@ profiles"][..], &profiles.lines().collect::<Vec<_>>()].concat();
    rig.helper.say("look-confine", 0, &lines);
    rig.press(REST);
    rig.read("all of it is there", |lines| lines.iter().any(|l| l.contains("chat")));
    assert!(rig.sees("1 program has rules that block."), "one that is there to allow something doesn't count");
    rig.choose("Make a namespace");
    rig.press("Fix this…");
    rig.asks("Let notes make namespaces?");
    assert!(rig.warned("Only this file may make namespaces then: /opt/notes/notes."));
    rig.answer("y");
    rig.idle();
    assert_eq!(
        rig.helper.asked().iter().filter(|a| a.starts_with("confine")).cloned().collect::<Vec<_>>(),
        [crew::confine::except("/opt/notes/notes", true)]
    );
    rig.read("it was read again", |lines| lines.iter().any(|l| l.contains("chat")));
    rig.choose("chat");
    rig.press("Take it back…");
    rig.asks("Take back the exception for chat?");
    rig.answer("y");
    rig.idle();
    assert_eq!(rig.helper.asked().iter().rfind(|a| a.starts_with("confine")).unwrap(), &crew::confine::except("/opt/chat/chat", false));
    rig.read("it was read again", |lines| lines.iter().any(|l| l.contains("cupsd")));
    rig.choose("cupsd");
    rig.press("Take it back…");
    rig.asks("Let the rules for cupsd block again?");
    rig.answer("n");
    rig.idle();
    rig.picture("confine-apparmor");
}

#[test]
fn a_pc_without_any() {
    let mut rig = common::rig();
    rig.app().go_to("SECURITY");
    rig.frames(2);
    assert!(!rig.can_use("Blocked programs"));
}
