// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
use super::*;

fn system(pm: Pm) -> System {
    System { pm, ..System::default() }
}

/// A PC with systemd and these programs. runs: the services that are active.
fn with(folder: &tempfile::TempDir, programs: &'static [&'static str], runs: &'static [&'static str]) -> Pc {
    let pc = Pc::pretend(folder.path()).answers(move |cmd| match cmd {
        ["systemctl", "is-active", unit] | ["systemctl", "is-active", "--quiet", unit] => {
            Some(if runs.contains(unit) { (0, "active".into()) } else { (3, "inactive".into()) })
        }
        [name, ..] if programs.contains(name) => Some((0, String::new())),
        _ => None,
    });
    pc.put("/run/systemd/system/x", "");
    pc.put("/etc/os-release", "ID=fedora\nVERSION_ID=45\n");
    for unit in ["fail2ban", "suricata", "usbguard", "auditd", "opensnitch", "crowdsec"] {
        pc.put(&format!("/usr/lib/systemd/system/{unit}.service"), "");
    }
    pc
}

fn lines(text: &str) -> Vec<String> {
    text.lines().map(String::from).collect()
}

/// What the check with this name says.
fn say(pc: &Pc, name: &str, said: Said) -> Option<Report> {
    let item = items().into_iter().find(|item| item.name.starts_with(name)).expect(name);
    (item.check)(pc, &system(Pm::Dnf), said)
}

#[test]
fn nothing_looks_fine_that_nobody_looks_after() {
    let folder = tempfile::tempdir().unwrap();
    let pc = with(&folder, &[], &[]);
    let all: Vec<(Area, Report)> = items().into_iter().filter_map(|item| Some((item.area, (item.check)(&pc, &system(Pm::Dnf), None)?))).collect();
    for name in ["Virus scanner", "Attacks on the network", "Online access", "USB devices", "Changed files", "Audit log", "System audit"] {
        let report = &all.iter().find(|(_, one)| one.title == name).expect(name).1;
        assert!(report.cover == Cover::Nothing && report.summary.starts_with("Not covered. "), "{report:?}");
        // Fedora has no package for OpenSnitch
        assert_eq!((report.fix.is_some(), report.details.is_empty()), (name != "Online access", name != "Online access"), "{report:?}");
    }
    // nobody can sign in from outside, so nobody has to be blocked for trying
    assert!(!all.iter().any(|(_, one)| one.title == "Blocked addresses"));
    let of = |area| state(&all.iter().filter(|(one, _)| *one == area).map(|(_, one)| one).collect::<Vec<_>>());
    assert_eq!(of(Area::Viruses), (Some(Mark::Info), "Not covered".into()));
    assert_eq!(of(Area::System), (Some(Mark::Info), "Nothing found, 3 things not covered".into()));
    // a run by the clock only tells what is wrong
    let told: Vec<Report> = checks(Pace::Slow).into_iter().flat_map(|look| (look.run)(&pc, &system(Pm::Dnf))).collect();
    assert!(told.iter().all(|one| one.cover == Cover::Looked || one.go.is_some()) && told.iter().any(|one| one.title == "Starts by itself"));
}

#[test]
fn what_an_area_comes_down_to() {
    let one = |mark, cover| Report { cover, ..Report::new("x", mark, "") };
    let fine = one(Mark::Ok, Cover::Looked);
    let words = |all: &[&Report]| state(all).1;
    assert_eq!(state(&[]).0, None);
    assert_eq!(state(&[&fine]), (Some(Mark::Ok), "Nothing needs your attention".into()));
    assert_eq!(words(&[&fine, &one(Mark::Info, Cover::Later)]), "Not all of it was looked at");
    assert_eq!(words(&[&fine, &one(Mark::Info, Cover::Locked), &one(Mark::Info, Cover::Nothing)]), "Nothing found, 1 thing not covered");
    assert_eq!(words(&[&fine, &one(Mark::Info, Cover::Locked)]), "More with your password");
    assert_eq!(words(&[&fine, &Report::unknown("x", "")]), "Not everything could be checked");
    assert_eq!(state(&[&one(Mark::Warn, Cover::Looked), &one(Mark::Fail, Cover::Looked), &fine]), (Some(Mark::Fail), "2 things to look at".into()));
}

#[test]
fn the_tools_from_outside() {
    let folder = tempfile::tempdir().unwrap();
    let pc = with(&folder, &["usbguard", "aide", "suricata", "opensnitchd", "fail2ban-client"], &["usbguard.service", "fail2ban.service"]);
    let of = |name| say(&pc, name, None).map(|one| (one.cover, one.summary)).unwrap();
    assert_eq!(of("USB devices").0, Cover::Locked);
    assert!(of("Blocked addresses").1.starts_with("fail2ban is on."));
    assert_eq!(of("Attacks"), (Cover::Nothing, "Not covered. Suricata is installed, but off.".into()));
    assert_eq!(of("Changed files"), (Cover::Locked, "More can only be read with your password.".into()));
    assert!(any_locked(&pc) && !any_locked(&with(&folder, &["clamscan"], &[])));
}

#[test]
fn the_tools_with_the_password() {
    let folder = tempfile::tempdir().unwrap();
    let pc = with(&folder, &["usbguard", "aide", "lynis", "suricata", "opensnitchd", "fail2ban-client", "auditctl"], &["fail2ban.service"]);
    let said = lines(
        "@@@ bans\n@@ fail2ban\non yes\n@@ jail sshd\ntries 5\nwithin 600\nlasts 600\nban 203.0.113.7\ta\tb\n\
@@@ aide\n@@ state\n@@@ suricata\n@@ runs yes\n@@@ usb\n@@ state\nruns yes\nstarts yes\n@@ devices\nblock id 1d6b:0002 name \"x\"\n@@@ snitch\n@@ state\nruns yes\ndefault allow",
    );
    let of = |name| say(&pc, name, Some(&said)).map(|one| (one.status, one.summary)).unwrap();
    assert_eq!(of("Blocked addresses"), (Mark::Ok, "1 address is blocked now".into()));
    assert_eq!(of("Changed files"), (Mark::Info, "Not covered. AIDE is installed, but doesn't know the files yet.".into()));
    assert_eq!(of("Attacks"), (Mark::Warn, "Suricata has no rules yet, so it finds nothing".into()));
    assert_eq!(of("USB devices"), (Mark::Info, "1 connected device is blocked".into()));
    assert_eq!(of("Online access"), (Mark::Ok, "OpenSnitch: 0 rules".into()));
    assert_eq!(of("System audit").0, Mark::Info); // the helper said nothing about it
    assert_eq!(part(Some(&said), "aide"), Some(&lines("@@ state")[..]));
    assert_eq!((part(Some(&said), "lynis"), part(None, "aide")), (None, None));
}

/// What a tool can't say is never taken for "nothing found".
#[test]
fn tools_that_give_no_answer() {
    let folder = tempfile::tempdir().unwrap();
    let pc = with(&folder, &["usbguard", "aide", "lynis", "suricata", "cscli", "fail2ban-client"], &[]);
    let of = |name: &str, said: &str| say(&pc, name, Some(&lines(said))).map(|one| (one.unknown, one.status, one.summary)).unwrap();
    for (name, said) in [
        ("Blocked addresses", "@@@ bans\n@@ crowdsec\n@@ crowdsec-silent\n@@ watched"),
        ("Blocked addresses", "@@@ bans\n@@ crowdsec\n@@ blocked\n@@ watched"), // nobody knows whether anything carries it out
        ("Blocked addresses", "@@@ bans\n@@ fail2ban\n@@ fail2ban-silent"),
        ("Attacks", "@@@ suricata\n@@ runs yes\n@@ rules 5 6\n@@ no-log"),
        ("USB devices", "@@@ usb\n@@ state\nruns yes\nstarts yes\n@@ silent"),
        ("Changed files", "@@@ aide\n@@ elsewhere"),
    ] {
        assert_eq!((of(name, said).0, of(name, said).1), (true, Mark::Info), "{said}: {:?}", of(name, said));
    }
    let bouncer = |ago: &str| of("Blocked addresses", &format!("@@@ bans\n@@ crowdsec\n@@ blocked\n@@ bouncers\nfirewall\tx\t{ago}")).1;
    assert_eq!((bouncer("5"), bouncer("90000"), bouncer("")), (Mark::Ok, Mark::Warn, Mark::Warn));
    assert_eq!(of("Blocked addresses", "@@@ bans\n@@ fail2ban\n@@ jail sshd\n@@ old").1, Mark::Warn);
    assert_eq!(of("Changed files", "@@@ aide\n@@ known 5\n@@ report 9 4 can\n{}").1, Mark::Warn);
    let audit = |at: &str| of("System audit", &format!("@@@ lynis\n@@ report\nhardening_index=70\nreport_datetime_end={at}")).1;
    assert_eq!((audit("2020-01-01 10:00:00"), audit("2999-01-01 10:00:00")), (Mark::Info, Mark::Ok));
    let found = of("System audit", "@@@ lynis\n@@ report\nhardening_index=70\nreport_datetime_end=2020-01-01 10:00:00\nwarning[]=SSH-7408|x|-|-|");
    assert_eq!((found.1, &found.2[..]), (Mark::Warn, "Lynis warned of 1 thing on 2020-01-01"));
    // Lynis empties its report when it begins
    let stopped = of("System audit", "@@@ lynis\n@@ report\nreport_datetime_start=2999-01-01 10:00:00\nsuggestion[]=SSH-7408|x|-|-|");
    assert_eq!(stopped.2, "Not covered. The last audit was stopped before its end.");
    let many = of("Blocked addresses", "@@@ bans\n@@ fail2ban\n@@ jail sshd\nban 203.0.113.7\ta\tb\n@@ cut");
    assert_eq!(many.2, "At least 1 address is blocked now");
    let traffic = of("Attacks", "@@@ suricata\n@@ runs yes\n@@ starts no\n@@ rules 5 6");
    assert_eq!((traffic.1, &traffic.2[..]), (Mark::Warn, "Suricata is on, but it doesn't start with the PC"));
}

/// Only root can read where that comes from, and the log of a check belongs to the user.
#[test]
fn private_details_stay_out_of_the_log() {
    let folder = tempfile::tempdir().unwrap();
    let pc = with(&folder, &["lynis", "suricata"], &[]);
    let said = lines("@@@ lynis\n@@ report\nhardening_index=70\nwarning[]=SSH-7408|weak spot|-|-|\n");
    let report = say(&pc, "System audit", Some(&said)).unwrap();
    assert!(report.details.contains("weak spot") && !report.record().contains("weak spot"));
}

#[test]
fn where_there_is_no_package() {
    let folder = tempfile::tempdir().unwrap();
    let pc = with(&folder, &[], &[]);
    let of = |release: &str, pm| {
        pc.put("/etc/os-release", release);
        let one = scanner(&pc, &system(pm));
        (one.fix.map(|fix| fix.title).unwrap_or_default(), one.details)
    };
    // a relative of Fedora has its packages, one of Red Hat needs another source first
    assert_eq!(of("ID=nobara\nID_LIKE=\"rhel centos fedora\"\nPLATFORM_ID=\"platform:f45\"\n", Pm::Dnf).0, "Install ClamAV");
    let (first, why) = of("ID=almalinux\nPLATFORM_ID=\"platform:el10\"\n", Pm::Dnf);
    assert!(first == "Set up EPEL" && why.contains("is in EPEL"), "{why}");
    assert!(of("ID=ol\n", Pm::Dnf).0.is_empty());
    assert_eq!(of("ID=bazzite\n", Pm::None), (String::new(), "This app can't install ClamAV on this system.".into()));
}

#[test]
fn viruses() {
    let folder = tempfile::tempdir().unwrap();
    let pc = with(&folder, &["clamscan"], &[]);
    let of = |name| say(&pc, name, None);
    assert_eq!(of("Virus scanner").unwrap().status, Mark::Warn); // without its list
    let list = |days: f64| {
        let head = format!("ClamAV-VDB:x:27500:2000000:90:x:y:builder:{:.0}", pc.now() - days * DAY);
        pc.put("/var/lib/clamav/daily.cld", format!("{head:<512}"));
    };
    list(30.5);
    assert_eq!(of("Virus scanner").unwrap().summary, "The list of known viruses is 30 days old");
    list(1.5);
    assert_eq!(of("Virus scanner").unwrap().status, Mark::Ok);
    // the program for that is in another package
    let opened = of("Files as they are").unwrap();
    assert_eq!((opened.cover, opened.fix.unwrap().title), (Cover::Nothing, "Install the service of ClamAV".into()));
    pc.put("/usr/lib/systemd/system/clamd@.service", "");
    let both = with(&folder, &["clamscan", "clamonacc"], &[]);
    assert!(say(&both, "Files as they are", None).unwrap().fix.is_none());
    assert!(say(&with(&folder, &[], &[]), "Files as they are", None).is_none());
}

#[test]
fn every_part_has_a_name() {
    let parts: Vec<&str> = Area::ALL.iter().flat_map(|area| area.parts()).copied().collect();
    let gone: Vec<Report> = {
        let folder = tempfile::tempdir().unwrap();
        let pc = with(&folder, &["usbguard", "aide", "lynis", "suricata", "opensnitchd", "fail2ban-client", "auditctl", "fwupdmgr", "clamscan"], &[]);
        items().iter().filter_map(|item| (item.check)(&pc, &system(Pm::Dnf), None)).collect()
    };
    for go in gone.iter().filter_map(|one| one.go.as_ref()) {
        assert!(parts.contains(&go.part), "{}", go.part);
    }
    assert!(items().iter().filter(|item| item.pace == Pace::Slow).all(|item| !item.pending().title.contains('(')));
}

#[test]
fn what_was_not_looked_at_is_named() {
    let fine = || Report::new("a", Mark::Ok, "");
    let later = Report { cover: Cover::Later, ..Report::new("b", Mark::Info, "") };
    let locked = Report { cover: Cover::Locked, ..Report::new("c", Mark::Info, "") };
    assert_eq!(verdict(&[fine()]), looks::count(&[fine()]));
    assert_eq!(
        verdict(&[fine(), later.clone(), later, locked, Report::unknown("d", ""), Report::gap("e", "")]),
        "nothing found in what was looked at; not looked at yet: 2; only with your password: 1; couldn't be checked: 1; not covered: 1"
    );
    let bad = || Report::new("f", Mark::Warn, "");
    assert_eq!(verdict(&[bad(), Report::gap("e", "")]), format!("{}; not covered: 1", looks::count(&[bad(), Report::gap("e", "")])));
}
