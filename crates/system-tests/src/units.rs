// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The pages Task Manager, Services and Startup with a real systemd: finding, stopping, restarting, turning on and off.

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use crew::services::{self, Do, Service};
use crew::tasks::{self, Group, Kind, Names, Reader, What};
use crew::{pc::Pc, startup};

use crate::bench::{Bench, put, wait_for};

fn unit(about: &str, start: &str) -> String {
    format!("[Unit]\nDescription={about}\n[Service]\n{start}\n[Install]\nWantedBy=multi-user.target\n")
}

fn groups(pc: &Pc) -> Vec<Group> {
    let mut names = Names::default();
    names.refresh(pc);
    tasks::arrange(Reader::default().read(pc), &names, pc.uid)
}

fn find(pc: &Pc, title: &str) -> Option<Group> {
    groups(pc).into_iter().find(|g| g.title == title)
}

fn found(pc: &Pc, title: &str) -> Option<Group> {
    wait_for(10, || find(pc, title).is_some());
    find(pc, title)
}

fn one_line(b: &Bench) -> impl FnMut(&str) -> (i32, String) + use<> {
    let (helper, pc) = (b.helper.clone(), b.pc.clone());
    move |action| crew::admin::Admin::ask(&*helper, &pc, action).map_or_else(|e| (-1, e.words().into()), |(code, lines)| (code, lines.join(" ")))
}

pub fn run(b: &mut Bench) {
    let mine = b.pc.config_home().join("systemd/user");
    fs::create_dir_all(&mine).expect("a folder");
    b.root(&format!(
        "printf '{}' >/etc/systemd/system/crew-probe.service",
        unit("A test of the system", "ExecStart=/bin/sleep 9999").replace('\n', "\\n")
    ));
    b.root("systemctl daemon-reload; systemctl start crew-probe");
    put(&mine.join("own-probe.service"), unit("A test of mine", "ExecStart=/bin/sleep 9999"), 0o644);
    b.sh(&["systemctl", "--user", "daemon-reload"]);
    b.sh(&["systemctl", "--user", "start", "own-probe"]);
    in_tasks(b);
    in_services(b, &mine);
    instances(b);
    at_the_start(b, &mine);
}

fn in_tasks(b: &mut Bench) {
    let mut admin = one_line(b);
    for (title, kind, about, own) in
        [("crew-probe", Kind::System, "A test of the system", false), ("own-probe", Kind::Background, "A test of mine", true)]
    {
        let g = found(&b.pc, title);
        let right = g.as_ref().is_some_and(|g| g.kind == kind && g.about == about && g.unit == Some(format!("{title}.service")) && g.mine == own);
        b.expect(&format!("{title} is found as a service"), right, g.as_ref().map(|g| (&g.title, &g.about, &g.unit, g.mine)));
        let Some(g) = g else { continue };
        let old = g.tasks[0].id();
        let said = tasks::act(&b.pc, What::Restart, &g, None, &mut admin);
        let now = found(&b.pc, title);
        b.expect(&format!("{title} restarts"), now.as_ref().is_some_and(|n| n.tasks[0].id() != old) && said.contains("restarted"), &said);
        let Some(now) = now else { continue };
        let said = tasks::act(&b.pc, What::Force, &now, None, &mut admin);
        let pc = b.pc.clone();
        b.expect(
            &format!("{title} is stopped by force and stays away"),
            wait_for(10, || find(&pc, title).is_none()) && said.contains("stopped"),
            &said,
        );
    }
    let said = b.ask("service restart crew-probe.service");
    b.expect("one that doesn't run isn't started by a restart", said.0 == 1, &said);
    let session = format!("user@{}.service", b.pc.uid);
    for unit in ["dbus.service", "systemd-logind.service", "polkit.service", "dbus-org.freedesktop.login1.service", &session, "systemd-udevd.service"]
    {
        let said = b.ask(&format!("service stop {unit}"));
        let text = said.1.join(" ");
        b.expect(&format!("the helper refuses to stop {unit}"), said.0 == 1 && (text.contains("Refused") || text.contains("isn't running")), &said);
    }
    let everything = Reader::default().read(&b.pc);
    let first = groups(&b.pc).into_iter().find(|g| g.tasks.iter().any(|t| t.pid == 1));
    b.expect("systemd itself can't be stopped", first.is_some_and(|g| tasks::forbidden(&g.tasks, &everything, None).is_some()), "");
    // the reader of kernel events, in whatever part of its unit it is
    for name in ["systemd", "systemd-udevd", "systemd-logind", "dbus-daemon", "systemd-journald"] {
        let me = b.pc.uid;
        for task in everything.iter().filter(|t| t.name == name && t.uid != Some(me)) {
            let said = b.ask(&format!("process KILL {} {}", task.pid, task.started));
            b.expect(&format!("not even by asking the helper: {name}"), said.0 == 1 && said.1.join(" ").contains("Refused"), (&said, &task.unit));
        }
    }

    // a program as a desktop starts it, in a unit of its own
    let tool = b.pc.home.join("probe tool");
    put(&tool, "#!/bin/bash\ntrap exit TERM\nwhile :; do sleep 0.2; done\n", 0o755);
    let words = ["--user", "--scope", "--quiet", "--slice=app.slice", "--unit=app-org.example.Probe-4711.scope"];
    let started = Command::new("systemd-run").args(words).arg(&tool).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    let title = "Probe";
    let Some(g) = found(&b.pc, title) else { return b.expect("an app is found by its unit", false, started.err()) };
    b.expect("an app is found by its unit", g.kind == Kind::Apps && g.unit.is_none(), (&g.unit, g.kind == Kind::Apps));
    let old = g.tasks[0].id();
    let said = tasks::act(&b.pc, What::Restart, &g, None, &mut admin);
    let pc = b.pc.clone();
    let again = wait_for(10, || find(&pc, title).is_some_and(|n| n.tasks[0].id() != old));
    let new = find(&b.pc, title);
    b.expect("it is the same app after a restart", again && said.contains("started again") && new.is_some(), &said);
    let Some(new) = new else { return };
    let family: HashSet<i32> = tasks::family(std::process::id() as i32, &Reader::default().read(&b.pc));
    b.expect("and not a child of this app", !family.contains(&new.tasks[0].pid), "");
    let said = tasks::act(&b.pc, What::Close, &new, None, &mut admin);
    b.expect("it closes", wait_for(10, || find(&pc, title).is_none()) && said.contains("closed"), &said);
}

/// systemd makes up foo@anything.service for whoever asks, and the part behind the "@" can be a path that the service then uses.
fn instances(b: &mut Bench) {
    b.root(&format!(
        "printf '{}' >/etc/systemd/system/sv-each@.service; systemctl daemon-reload; systemctl enable --now sv-each@good",
        unit("One for each", "ExecStart=/bin/sleep 9999").replace('\n', "\\n")
    ));
    let runs = |name: &str| Command::new("systemctl").args(["is-active", "--quiet", name]).status().is_ok_and(|s| s.success());
    // whoever looks at one makes systemd load it for a moment
    let mut looks = Command::new("sh")
        .args(["-c", "while :; do systemctl show sv-each@-tmp-evil.service; done"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("a shell");
    for what in ["start", "enable"] {
        let said = b.ask(&format!("service {what} sv-each@-tmp-evil.service"));
        b.expect(&format!("nobody can {what} one that nobody set up"), said.0 == 1 && said.1.join(" ").contains("nothing on this PC uses"), &said);
    }
    let _ = looks.kill();
    let _ = looks.wait();
    b.expect("and it doesn't run", !runs("sv-each@-tmp-evil"), "");
    for (what, up) in [("stop", false), ("start", true), ("disable", true), ("stop", false), ("start", true), ("stop", false), ("enable", false)] {
        let said = b.ask(&format!("service {what} sv-each@good.service"));
        let done = wait_for(5, || runs("sv-each@good") == up);
        b.expect(&format!("one that is set up: {what}"), said.0 == 0 && done, &said);
    }
}

fn in_services(b: &mut Bench, mine: &Path) {
    let cases = [
        ("sv-runs", "ExecStart=/bin/sleep 9999"),
        ("sv-breaks", "ExecStart=/bin/sh -c 'echo no paper left; exit 7'"),
        ("sv-again", "ExecStart=/bin/false\nRestart=always\nRestartSec=20"),
        ("sv-gone", "ExecStart=/usr/bin/true"),
        ("sv-off", "ExecStart=/bin/sleep 9999"),
        ("sv-missing", "ExecStart=/nowhere/at-all"),
    ];
    let folder = tempfile::tempdir().expect("a folder");
    for (name, start) in cases {
        put(&folder.path().join(format!("{name}.service")), unit(&format!("Probe {name}"), start), 0o644);
    }
    b.root(&format!("cp {}/* /etc/systemd/system/; systemctl daemon-reload; systemctl enable sv-runs sv-gone", folder.path().display()));
    b.try_root("systemctl start --no-block sv-runs sv-breaks sv-again sv-gone sv-missing; systemctl mask sv-masked");
    std::thread::sleep(Duration::from_secs(2));
    let look = |b: &Bench, name: &str, own: bool| -> Option<Service> {
        let all = services::Reader::default().read(&b.pc).unwrap_or_default();
        all.into_iter().find(|s| s.unit == format!("{name}.service") && s.mine == own)
    };
    let all = services::Reader::default().read(&b.pc).unwrap_or_default();
    let own = all.iter().filter(|s| s.mine).count();
    b.expect("services of the system and of the user", own > 3 && all.len() - own > 30, (own, all.len()));
    for (name, kind, starts) in [
        ("sv-runs", "Active", "Yes"),
        ("sv-breaks", "Failed", "No"),
        ("sv-again", "Failed", "No"),
        ("sv-gone", "Missing", "Yes"),
        ("sv-off", "Stopped", "No"),
        ("sv-missing", "Failed", "No"),
        ("sv-masked", "Stopped", "Blocked"),
    ] {
        let seen = look(b, name, false).map(|s| (format!("{:?}", s.kind), s.starts.text()));
        b.expect(&format!("{name} is shown as it is"), seen == Some((kind.into(), starts.into())), &seen);
    }
    let why = |b: &Bench, name: &str| look(b, name, false).and_then(|s| s.why(&b.pc)).unwrap_or_default();
    b.expect(
        "why one failed",
        why(b, "sv-breaks").contains("error code 7") && why(b, "sv-missing").contains("couldn't be started"),
        (why(b, "sv-breaks"), why(b, "sv-missing")),
    );
    let said = b.ask("service log sv-breaks.service");
    b.expect("its log", said.1.join(" ").contains("no paper left"), &said);

    put(&mine.join("own-off.service"), "[Service]\nExecStart=/bin/sleep 9999\n[Install]\nWantedBy=default.target\n", 0o644);
    b.sh(&["systemctl", "--user", "daemon-reload"]);
    let mut admin = one_line(b);
    for (name, own) in [("sv-off", false), ("own-off", true)] {
        let mut act = |b: &Bench, what: Do| look(b, name, own).map(|s| services::act(&b.pc, what, &s, &mut admin)).unwrap_or_default();
        let state = |b: &Bench| look(b, name, own).map(|s| (format!("{:?}", s.kind), s.starts.text())).unwrap_or_default();
        let pid = |b: &Bench| {
            let how: &[&str] = if own { &["systemctl", "--user", "show", "-p", "MainPID"] } else { &["systemctl", "show", "-p", "MainPID"] };
            b.sh(&[how, &[&format!("{name}.service")]].concat())
        };
        let said = [act(b, Do::Start), act(b, Do::Enable)];
        b.expect(&format!("{name}: started, and starts by itself"), state(b) == ("Active".into(), "Yes".into()), (&said, state(b)));
        let old = pid(b);
        let said = act(b, Do::Restart);
        b.expect(&format!("{name}: restarted"), pid(b) != old, &said);
        let said = [act(b, Do::Disable), act(b, Do::Stop)];
        b.expect(&format!("{name}: and back"), state(b) == ("Stopped".into(), "No".into()), (&said, state(b)));
    }
    let said = b.ask("service disable dbus.service");
    b.expect("the helper refuses what holds the system together", said.0 != 0 && said.1.join(" ").contains("Refused"), &said);
    let said = look(b, "sv-missing", false).map(|s| services::act(&b.pc, Do::Start, &s, &mut admin)).unwrap_or_default();
    b.expect("a start that fails says so", said.contains("failed at once") && said.contains("couldn't be started"), &said);
}

fn at_the_start(b: &mut Bench, mine: &Path) {
    match startup::times(&b.pc) {
        Err(why) => println!("no report: {why}"), // a container has no times of its own in some versions
        Ok(report) => {
            println!("{:?}", report.phases.iter().map(|p| (&p.name, p.seconds)).collect::<Vec<_>>());
            b.expect("the start took some time", report.total() > 0.0, report.total());
            let known = b.sh(&["systemd-analyze", "blame", "--no-pager"]);
            let odd: Vec<_> = report.held.iter().chain(&report.beside).filter(|s| !known.contains(&s.unit)).map(|s| &s.unit).collect();
            b.expect("the parts are known to systemd", odd.is_empty(), &odd);
        }
    }
    put(&mine.join("own-tool.service"), "[Unit]\nDescription=Own\n[Service]\nExecStart=/bin/true\n[Install]\nWantedBy=default.target\n", 0o644);
    b.sh(&["systemctl", "--user", "enable", "own-tool.service"]);
    let own = |b: &Bench| startup::services(&b.pc, &BTreeSet::new()).into_iter().find(|s| s.file == "own-tool.service");
    let link = mine.join("default.target.wants/own-tool.service");
    b.expect("an own service is listed as on", own(b).is_some_and(|s| s.on), "");
    for (on, what) in [(false, "off"), (true, "on again")] {
        let done = own(b).map(|s| startup::switch(&b.pc, &s, on));
        b.expect(what, matches!(done, Some(Ok(()))) && link.symlink_metadata().is_ok() == on && own(b).is_some_and(|s| s.on == on), &done);
    }
}
