// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The security tools that need a real kernel: USBGuard with devices on an emulated USB bus, ClamAV looking at files as they are opened, OpenSnitch
//! with a program that wants to go online, and the audit log. An emulated PC with systemd runs them.

use std::fs;
use std::path::Path;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crew::admin::Admin;
use crew::auditlog;
use crew::base64;
use crew::realtime;
use crew::snitch::{self, serve};
use crew::step::ended;
use crew::usb::{self, Rule};

use crate::bench::{Bench, put, wait_for};

/// Does something that asks whether all still works, and answers.
fn tried(b: &mut Bench, what: &str, action: &str, stay: bool) {
    let helper = b.helper.clone();
    let mut asked = false;
    let (code, said) = {
        let mut said: Vec<String> = vec![];
        let started = helper.start(&b.pc);
        let end = started.and_then(|()| {
            helper.act(&b.pc, action, &mut said, &mut |word, _| {
                if word == "TRIAL" {
                    asked = true;
                    if stay { helper.stay() } else { helper.cancel() }
                }
            })
        });
        (end.unwrap_or(-1), said)
    };
    println!("{}", said.join("\n"));
    b.expect(what, asked && code == if stay { ended::DONE } else { ended::STOPPED }, (code, asked, said));
}

fn devices(b: &Bench) -> usb::Look {
    usb::read(&b.ask(usb::LOOK).1)
}

/// How many devices the kernel lets programs use.
fn open(b: &Bench) -> (usize, usize) {
    let all = b.pc.list("/sys/bus/usb/devices").into_iter().filter(|path| !path.to_string_lossy().contains(':'));
    let words: Vec<String> = all.filter_map(|path| fs::read_to_string(path.join("authorized")).ok()).collect();
    (words.iter().filter(|word| word.trim() == "1").count(), words.len())
}

/// Needs a keyboard, a mouse and a stick on USB, and USBGuard, which doesn't run yet.
pub fn usbguard(b: &mut Bench) {
    fs::write("/etc/usbguard/rules.conf", "").expect("its folder is there");
    let before = open(b);
    b.expect("all devices are open", before.0 == before.1 && before.0 >= 4, before);
    let look = devices(b);
    println!("{look:#?}");
    b.expect("off, with what is connected", !look.runs && look.devices.len() >= 4 && look.rules.is_empty(), &look);
    tried(b, "on, but not wanted", "usb on", false);
    b.expect("as before", !devices(b).runs && open(b) == before && b.sh(&["cat", "/etc/usbguard/rules.conf"]).is_empty(), open(b));
    tried(b, "on", "usb on", true);
    let look = devices(b);
    b.expect("it runs, and everything goes on working", look.runs && look.starts && look.blocked() == 0 && open(b) == before, (&look, open(b)));

    let by = |look: &usb::Look, start: &str| look.devices.iter().find(|one| one.has_kind(start)).cloned();
    let word = |one: &Rule, what: &str, how: &str| format!("usb device {} {} {what} {how}", one.number.unwrap_or(0), one.text("hash"));
    let Some(stick) = by(&look, "08:") else { return b.expect("a stick", false, &look) };
    println!("{}", usb::kinds(&stick));
    let (code, said) = b.ask(&word(&stick, "block", "always"));
    b.expect("the stick is blocked for good", code == 0 && devices(b).blocked() == 1 && open(b).0 == before.0 - 1, (code, said, open(b)));
    let (code, said) = b.ask(&word(&by(&devices(b), "08:").unwrap_or(stick.clone()), "allow", "always"));
    b.expect(
        "and allowed again, with one rule",
        code == 0 && devices(b).blocked() == 0 && devices(b).rules.len() == look.rules.len(),
        (code, said, devices(b).rules),
    );
    if let Some(keys) = by(&look, "03:") {
        tried(b, "a keyboard is asked about first", &word(&keys, "block", "once"), false);
        b.expect("and works again", open(b) == before, open(b));
    }
    // a device without a rule is new
    if let Some(rule) = devices(b).rules.iter().find(|one| one.has_kind("08:")) {
        let forget = format!("usb forget {} {}", rule.number.unwrap_or(0), base64::encode(rule.line().as_bytes()));
        let (code, said) = b.ask(&forget);
        b.expect("the rule of a connected device stays", code != 0 && devices(b).rules.len() == look.rules.len(), (code, said));
        let stick =
            b.pc.list("/sys/bus/usb/devices").into_iter().find(|path| fs::read_to_string(path.join("serial")).is_ok_and(|s| s.trim() == "ABC123"));
        // the whole plug with everything on it goes away: .../0000:00:05.0/usb1/1-3
        let plug = stick
            .and_then(|path| fs::canonicalize(path).ok())
            .and_then(|path| Some(path.ancestors().nth(2)?.file_name()?.to_str()?.to_string()))
            .unwrap_or_default();
        println!("plug {plug}");
        let plugged = |what: &str| fs::write(format!("/sys/bus/pci/drivers/xhci_hcd/{what}"), &plug);
        b.expect(
            "it can be taken away",
            plugged("unbind").is_ok() && wait_for(5, || !devices(b).devices.iter().any(|one| one.has_kind("08:"))),
            &plug,
        );
        let (code, said) = b.ask(&forget);
        b.expect("the rule goes", code == 0 && devices(b).rules.len() == look.rules.len() - 1, (code, said));
        let back = plugged("bind").is_ok() && wait_for(20, || devices(b).devices.len() == look.devices.len());
        std::thread::sleep(Duration::from_secs(1));
        let now = devices(b);
        let stopped = by(&now, "08:").is_some_and(|one| one.target != usb::Target::Allow) && now.blocked() == 1;
        b.expect("it is new now and blocked, the others work", back && stopped, &now);
    }
    let (code, said) = b.ask("usb off");
    b.expect("off again, and all devices are open", code == 0 && !devices(b).runs && open(b) == before, (code, said, open(b)));
}

const EICAR: &str = "X5O!P%@AP[4\\PZX54(P^)7CC)7}$EICAR-STANDARD-ANTIVIRUS-TEST-FILE!$H+H*";

/// Needs ClamAV with its service, and a small list of viruses instead of the large one.
pub fn realtime(b: &mut Bench) {
    if b.pc.run(["id", "ubuntu"]).0 != 0 {
        b.sh(&["useradd", "-m", "ubuntu"]);
    }
    fs::create_dir_all("/home/ubuntu/Downloads/deep").expect("a home");
    fs::create_dir_all("/var/lib/clamav").expect("its folder");
    // a list with the usual test file and nothing else. The real ones are too large to be downloaded for this
    let own = "Test.Eicar:0:0:58354f2150254041505b345c505a58353428505e2937434329377d2445494341522d5354414e444152442d414e544956495255532d544553542d46494c452124482b482a\n";
    put(Path::new("/var/lib/clamav/test.ndb"), own, 0o644);
    // Debian's service wants to see both of the large lists
    if b.pc.run(["systemctl", "cat", "clamav-daemon.service"]).0 == 0 {
        let (code, said) = b.ask(&realtime::turn_on(&b.pc, &["/home/ubuntu/Downloads".into()], true));
        let off = realtime::state(&b.pc).setup.is_none();
        b.expect("without them it says so, and is off again", code == ended::FAILED && off, (code, said));
        for unit in ["service", "socket"] {
            fs::create_dir_all(format!("/etc/systemd/system/clamav-daemon.{unit}.d")).expect("a folder");
            put(Path::new(&format!("/etc/systemd/system/clamav-daemon.{unit}.d/test.conf")), "[Unit]\nConditionPathExistsGlob=\n", 0o644);
        }
        b.sh(&["systemctl", "daemon-reload"]);
    }
    let (code, said) = b.ask(&realtime::turn_on(&b.pc, &["/home/ubuntu/Downloads".into()], true));
    println!("{code} {}", said.join("\n"));
    let state = realtime::state(&b.pc);
    b.expect("it runs", code == 0 && state.runs && state.setup.is_some(), (code, &state));
    put(Path::new("/home/ubuntu/Downloads/deep/bad"), EICAR, 0o644);
    put(Path::new("/home/ubuntu/Downloads/good"), "nothing", 0o644);
    let reads = |b: &Bench, name: &str| b.pc.run(["runuser", "-u", "ubuntu", "--", "cat", &format!("/home/ubuntu/Downloads/{name}")]);
    let begun = Instant::now();
    let (bad, good) = (reads(b, "deep/bad"), reads(b, "good"));
    println!("{:?} {bad:?} {good:?}", begun.elapsed());
    b.expect("the test file can't be opened, and another one can", bad.0 != 0 && good.0 == 0 && good.1 == "nothing", (&bad, &good));
    b.expect("it is reported", wait_for(10, || !realtime::state(&b.pc).found.is_empty()), b.sh(&["cat", realtime::LOG]));
    println!("{:#?}\n{}", realtime::state(&b.pc).found, b.sh(&["cat", realtime::LOG]));
    // a new folder is looked after, too
    fs::create_dir_all("/home/ubuntu/Downloads/new").expect("a folder");
    std::thread::sleep(Duration::from_secs(2));
    put(Path::new("/home/ubuntu/Downloads/new/bad"), EICAR, 0o644);
    let new = reads(b, "new/bad");
    b.expect("also in a folder that is new", new.0 != 0, new);

    // without the service nothing may hang
    let service = realtime::SERVICES.iter().find(|unit| b.pc.run(["systemctl", "is-active", "--quiet", unit]).0 == 0).copied().unwrap_or("none");
    // at Debian, the socket would start it again. Elsewhere there is none, and then systemctl wouldn't stop the other one either
    b.sh(&["systemctl", "stop", "clamav-daemon.socket"]);
    b.sh(&["systemctl", "stop", service]);
    let begun = Instant::now();
    let bad = b.pc.run_for(60.0, ["runuser", "-u", "ubuntu", "--", "cat", "/home/ubuntu/Downloads/good"]);
    println!("without the service: {:?} {bad:?}", begun.elapsed());
    b.expect("without the service, files open as always", bad.0 == 0 && begun.elapsed() < Duration::from_secs(20), &bad);
    b.expect("and the app says so", !realtime::state(&b.pc).runs, ());
    std::thread::sleep(Duration::from_secs(20));
    println!("the log: {}\n{}", b.sh(&["wc", "-c", realtime::LOG]), b.sh(&["tail", "-n", "8", realtime::LOG]));
    b.sh(&["systemctl", "start", "clamav-daemon.socket"]);
    b.sh(&["systemctl", "start", service]);
    b.expect(
        "it goes on when the service is back",
        wait_for(90, || realtime::state(&b.pc).runs && reads(b, "deep/bad").0 != 0),
        b.sh(&["tail", "-n", "8", realtime::LOG]),
    );

    let (code, said) = b.ask(&realtime::turn_on(&b.pc, &["/home/ubuntu/Downloads".into()], false));
    std::thread::sleep(Duration::from_secs(3));
    let bad = reads(b, "deep/bad");
    b.expect("only told about", code == 0 && bad.0 == 0, (code, said, bad));
    let (code, said) = b.ask("realtime off");
    println!("{}", said.join("\n"));
    let left = ["/etc/tux-crew/realtime.conf", "/etc/systemd/system/tux-crew-realtime.service", "/var/lib/tux-crew/realtime"]
        .iter()
        .filter(|path| Path::new(path).exists())
        .count();
    b.expect("off, and nothing is left", code == 0 && left == 0 && realtime::state(&b.pc).setup.is_none(), (code, left));
}

/// Needs OpenSnitch, which answers for a program that wants to reach another PC. That program is bash, which can open a connection by itself.
pub fn opensnitch(b: &mut Bench) {
    let unit = snitch::UNITS.into_iter().find(|unit| b.pc.run(["systemctl", "cat", unit]).0 == 0).unwrap_or("none");
    let _ = fs::create_dir_all("/etc/opensnitchd/rules");
    b.sh(&["ip", "link", "add", "away", "type", "dummy"]);
    b.sh(&["ip", "address", "add", "10.77.0.1/24", "dev", "away"]);
    b.sh(&["ip", "link", "set", "away", "up"]);
    let (code, said) = b.ask("guard opensnitch on");
    b.expect("the service starts", code == 0, (code, said));
    let look = |b: &Bench| snitch::read(&b.ask(snitch::LOOK).1);
    println!("{:#?}", look(b));
    b.expect("what it says", look(b).runs && look(b).allows && look(b).address.starts_with("unix:"), look(b));
    let (tell, hear) = mpsc::channel();
    let tell = Mutex::new(tell);
    let server = match serve::Server::start(&look(b).address, Arc::new(move |question| drop(tell.lock().unwrap().send(question)))) {
        Ok(server) => server,
        Err(why) => return b.expect("the app answers", false, why),
    };
    b.expect(
        "OpenSnitch finds the app",
        wait_for(30, || server.teller().told().connected),
        b.sh(&["journalctl", "-u", unit, "-n", "20", "--no-pager"]),
    );
    std::thread::sleep(Duration::from_secs(2));
    // something that has no rule wants to go to another PC, which doesn't exist: an answer of no comes at once, and otherwise nobody answers
    let pc = b.pc.clone();
    let goes = move |port: &str| {
        let b = pc.clone();
        let port = port.to_string();
        std::thread::spawn(move || b.run_for(30.0, ["timeout", "8", "bash", "-c", &format!("exec 3<>/dev/tcp/10.77.0.2/{port}")]))
    };
    let ask = |port: &str, answer: Option<serve::Answer>| {
        let job = goes(port);
        let mut heard = None;
        while let Ok(question) = hear.recv_timeout(Duration::from_secs(12)) {
            // the kernel asks for the way to an earlier place again for a while
            let ours = question.connection.program.contains("bash") && question.connection.port.to_string() == port;
            println!("asked: {:?}", question.connection);
            match (ours, answer) {
                (true, Some(answer)) => {
                    heard = Some(question.connection.clone());
                    question.answer(answer);
                    break;
                }
                (true, None) => {
                    heard = Some(question.connection.clone());
                    break;
                }
                _ => question.answer(serve::Answer { allow: true, lasts: serve::Lasts::Once, about: serve::About::Program }),
            }
        }
        (heard, job.join().unwrap())
    };
    let no = serve::Answer { allow: false, lasts: serve::Lasts::Always, about: serve::About::Place };
    let (heard, end) = ask("8001", Some(no));
    println!("{heard:?} {end:?}");
    let rule = |b: &Bench| look(b).rules.into_iter().find(|rule| rule.program().is_some_and(|name| name.contains("bash")));
    let is_right = heard.as_ref().is_some_and(|one| one.address == "10.77.0.2" && one.port == 8001);
    b.expect("the question names the program and the place", is_right, &heard);
    b.expect("the answer is a rule now", wait_for(5, || rule(b).is_some_and(|rule| !rule.allows && rule.is_always())), look(b).rules);
    let (heard, _) = ask("8001", Some(no));
    b.expect("it isn't asked again", heard.is_none(), &heard);
    println!("{:#?}", server.teller().told().recent.iter().rev().take(3).collect::<Vec<_>>());
    b.expect(
        "what went online is told",
        server.teller().told().recent.iter().any(|one| one.connection.program.contains("bash") && !one.allowed),
        server.teller().told(),
    );
    if let Some(rule) = rule(b) {
        let (code, said) = b.ask(&format!("snitch rule {} delete", base64::encode(rule.file.as_bytes())));
        b.expect("the rule goes", code == 0 && look(b).rules.iter().all(|one| one.file != rule.file), (code, said));
        std::thread::sleep(Duration::from_secs(2));
        let (heard, _) = ask("8001", None);
        b.expect("and it is asked again", heard.is_some(), &heard);
    }
    let program = b.sh(&["readlink", "-f", "/usr/bin/bash"]);
    let (code, said) = b.ask(&format!("snitch add deny {}", base64::encode(program.as_bytes())));
    std::thread::sleep(Duration::from_secs(2));
    let (heard, end) = ask("8002", None);
    b.expect("a rule that is written by hand counts at once", code == 0 && heard.is_none(), (code, said, heard, end));
    let (code, said) = b.ask("snitch default deny");
    b.expect("the default changes", code == 0 && !look(b).allows, (code, said));
    println!("{}", b.sh(&["journalctl", "-u", unit, "-b", "-n", "25", "--no-pager", "-o", "cat"]));
    // that counts for it once it has found the app anew
    if let Some(rule) = rule(b) {
        b.ask(&format!("snitch rule {} delete", base64::encode(rule.file.as_bytes())));
    }
    server.meet_again();
    // it can be back before anybody has seen that it was gone
    std::thread::sleep(Duration::from_secs(3));
    b.expect("OpenSnitch finds the app again", wait_for(40, || server.teller().told().connected), ());
    std::thread::sleep(Duration::from_secs(2));
    // it doesn't tell what its default has done, so the packets are counted that get through
    b.sh(&["nft", "add table ip counted; add chain ip counted out { type filter hook postrouting priority 300; }"]);
    for port in ["8003", "8004"] {
        b.sh(&["nft", &format!("add rule ip counted out tcp dport {port} counter")]);
    }
    let went = |b: &Bench, port: &str| {
        let all = b.sh(&["nft", "list", "chain", "ip", "counted", "out"]);
        let line = all.lines().find(|line| line.contains(&format!("dport {port} "))).unwrap_or_default();
        line.split("packets ").nth(1).and_then(|rest| rest.split(' ').next()?.parse::<usize>().ok()).unwrap_or(usize::MAX)
    };
    // it lets a packet go that it couldn't look at within a millisecond, which is often on an emulated PC
    let slips = |b: &Bench| b.sh(&["journalctl", "-u", unit, "-b", "--no-pager", "-o", "cat"]).matches("Timed out while sending packet").count();
    let yes = serve::Answer { allow: true, lasts: serve::Lasts::Once, about: serve::About::Place };
    let (heard, _) = ask("8003", Some(yes));
    let is_so = heard.is_some() && (1..usize::MAX).contains(&went(b, "8003"));
    b.expect("with a yes it goes out", is_so, &heard);
    let before = slips(b);
    let (heard, _) = ask("8004", None);
    let (through, slipped) = (went(b, "8004"), slips(b) - before);
    b.expect("without an answer, it is blocked now", heard.is_some() && through <= slipped, (heard, through, slipped));
    drop(server);
    b.sh(&["sleep", "3"]);
    println!("{}", b.sh(&["journalctl", "-u", unit, "-n", "30", "--no-pager", "-o", "cat"]));
    println!("{}", b.sh(&["sh", "-c", "tail -n 30 /var/log/opensnitchd.log"]));
    b.expect("it still runs", look(b).runs, look(b));
    let (code, said) = b.ask("guard opensnitch off");
    b.expect("off", code == 0 && !look(b).runs, (code, said));
}

/// Needs auditd, which runs.
pub fn auditlog(b: &mut Bench) {
    fs::create_dir_all("/srv/private-things").expect("a folder");
    put(Path::new("/srv/private-things/a"), "a", 0o644);
    put(Path::new("/srv/linked"), "b", 0o644);
    let _ = std::os::unix::fs::symlink("/srv/linked", "/srv/link");
    let (code, said) = b.ask("guard auditd on");
    b.expect("it is on", code == 0, (code, said));
    let look = |b: &Bench| auditlog::read(&b.ask(auditlog::LOOK).1);
    println!("{:#?}", look(b));
    for set in ["accounts", "admin"] {
        let (code, said) = b.ask(&format!("audit set {set} on"));
        println!("{code} {}", said.join("\n"));
    }
    let path = |path: &str, how: &str| format!("audit path {} {how}", base64::encode(path.as_bytes()));
    for (place, how) in [("/srv/private-things", "all"), ("/srv/link", "changes")] {
        let (code, said) = b.ask(&path(place, how));
        b.expect("it is watched", code == 0, (place, code, said));
    }
    println!("{}\n{}", b.sh(&["auditctl", "-l"]), b.sh(&["sh", "-c", "cat /etc/audit/rules.d/*tux* /etc/audit/audit.rules"]));
    let now = look(b);
    b.expect("nothing was refused", now.refused.is_empty() && now.own.len() == 2 && !now.sets.is_empty(), &now);
    b.sh(&["cat", "/srv/private-things/a"]);
    b.sh(&["sh", "-c", "echo c >> /srv/linked"]);
    b.sh(&["useradd", "somebody"]);
    std::thread::sleep(Duration::from_secs(3));
    let now = look(b);
    println!("{:#?}", now.events);
    let has = |what: &str| now.events.as_ref().is_some_and(|all| all.iter().any(|one| format!("{one:?}").contains(what)));
    b.expect("the events are there", has("/srv/private-things") && has("/srv/linked"), b.sh(&["sh", "-c", "ausearch -i -ts recent | tail -n 40"]));
    // a rule that somebody has taken out of the kernel isn't shown as if it were there
    b.sh(&["auditctl", "-D"]);
    let now = look(b);
    b.expect("without the rules, it says so", now.refused.len() == 2, &now);
    let (code, said) = b.ask(&path("/srv/private-things", "off"));
    b.expect(
        "one isn't watched any more, and the other one is",
        code == 0 && look(b).own.len() == 1 && look(b).refused.is_empty(),
        (code, said, look(b)),
    );
}
