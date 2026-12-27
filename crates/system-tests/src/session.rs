// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The way in of the admin helper, and its life outside of the user's session: signing out must not end an installation. Needs systemd and apt.

use std::thread;
use std::time::Duration;

use crew::admin::Admin;

use crate::bench::{Bench, wait_for};

/// Removing it takes a few seconds.
pub const SLOW_PACKAGE: &str = "
d=$(mktemp -d); mkdir $d/DEBIAN; printf 'Package: crew-slow\\nVersion: 1\\nArchitecture: all\\nMaintainer: x\\nDescription: x\\n' >$d/DEBIAN/control
printf '#!/bin/sh\\nsleep 4.321\\n' >$d/DEBIAN/prerm; chmod 755 $d $d/DEBIAN/prerm; dpkg-deb -b $d /opt/crew-slow.deb; dpkg -i /opt/crew-slow.deb";

pub fn run(b: &mut Bench) {
    let units = |b: &Bench| -> Vec<String> {
        let said = b.sh(&["systemctl", "list-units", "--plain", "--no-legend", "tux-crew-window-*"]);
        said.lines().filter_map(|l| l.split_whitespace().next()).map(String::from).collect()
    };
    let left = |b: &Bench| b.sh(&["sudo", "-n", "sh", "-c", "ls -d /run/tux-crew.* /var/lib/tux-crew.* /var/tmp/tux-crew.* 2>/dev/null"]);

    let said = b.ask("ping");
    b.expect("the helper answers", said.0 == 0, &said);
    b.expect("nothing of it is left on the disk", left(b).is_empty(), left(b));
    let found = units(b);
    b.expect("it has a unit of the system", found.len() == 1, &found);
    let Some(unit) = found.first().cloned() else { return };
    let group = b.sh(&["systemctl", "show", "-p", "ControlGroup", "--value", &unit]);
    b.expect("its process is in there", group.contains("/system.slice/"), &group);

    // as at shutdown: systemd ends its unit. What only reads ends at once, a removal goes on until it is finished
    b.sh(&["sudo", "-n", "sh", "-c", SLOW_PACKAGE]);
    let list = b.ask("preview-uninstall crew-slow");
    b.expect("a package that takes its time can go", list.0 == 0, &list);
    for (action, wanted) in [("verify", 6), ("uninstall crew-slow", 0)] {
        if action != "verify" {
            b.helper.close(); // the first shutdown ended it
            b.expect("a new helper", wait_for(30, || units(b).is_empty()) && b.ask("preview-uninstall crew-slow").0 == 0, "");
        }
        let unit = units(b).first().cloned().unwrap_or_default();
        let (helper, pc) = (b.helper.clone(), b.pc.clone());
        let work = thread::spawn(move || helper.ask(&pc, action).map_err(|e| e.words().to_string()));
        let at_work = action == "verify" || wait_for(20, || !b.sh(&["pgrep", "-f", "sleep 4.321"]).is_empty());
        thread::sleep(Duration::from_millis(100));
        b.expect(&format!("{action}: at work"), at_work && !work.is_finished(), "");
        b.sh(&["sudo", "-n", "systemctl", "stop", "--no-block", &unit]);
        let done = work.join().expect("the thread");
        b.expect(&format!("{action}: ends as it should when the PC shuts down"), done.as_ref().is_ok_and(|(code, _)| *code == wanted), &done);
    }
    b.expect("the removal is complete", b.sh(&["dpkg", "--audit"]).is_empty() && b.pc.run(["dpkg-query", "-W", "crew-slow"]).0 != 0, "");
    b.helper.close();
    b.expect("nothing is left once the app is closed", wait_for(30, || units(b).is_empty()), units(b));

    // no program may be started in /run and /var/lib: it takes the next folder. Not in any: it says so
    for (closed, works) in [(&["/run"][..], true), (&["/run", "/var/lib"], true), (&["/run", "/var/lib", "/var/tmp"], false)] {
        for folder in closed {
            b.sh(&[
                "sudo",
                "-n",
                "sh",
                "-c",
                &format!("mountpoint -q {folder} || mount --bind {folder} {folder}; mount -o remount,bind,noexec {folder}"),
            ]);
        }
        let said = b.ask("ping");
        b.expect(
            &format!("without programs in {}: {}", closed.join(" and "), if works { "works" } else { "says why" }),
            (said.0 == 0) == works,
            &said,
        );
        b.expect("and leaves nothing", left(b).is_empty(), left(b));
        b.helper.close();
    }
}
