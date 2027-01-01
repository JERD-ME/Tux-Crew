// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! With a made-up systemctl that only keeps notes, and steps that only say their name.

use super::*;
use crate::testing::{Bench, words};
use crew_base::pc::Clock;
use nix::unistd::geteuid;
use std::path::PathBuf;

const NEW: &str = "/var/lib/tux-crew";
const OTHER: &str = "/var/lib/linux-janitor";
const PLAN: [&str; 7] = ["03:30", "2", "15", "tmp=daily", "clean=weekly", "smart=monthly", "unneeded=weekly"];
/// Wednesday, 2026-07-15 12:00.
fn noon() -> f64 {
    text::moment(2026, 7, 15, 12, 0, 0)
}

/// Who alex is here. Only root can give files away.
fn uid() -> u32 {
    if geteuid().is_root() { 1000 } else { geteuid().as_raw() }
}

/// systemctl keeps which timers are on as links, like the real one. It refuses what has a file in /no, such as "enable tux-crew-1000.timer".
fn bench() -> Bench {
    let mut b = Bench::new();
    b.pc = b.pc.clone().at(noon()).with_clock(&Clock::default());
    let top = b.pc.path("/").to_string_lossy().trim_end_matches('/').to_string();
    for folder in ["/run/systemd/system", "/etc/systemd/system/timers.target.wants", "/var/lib/systemd/timers", "/no"] {
        std::fs::create_dir_all(b.pc.path(folder)).unwrap();
    }
    b.program(
        "systemctl",
        &format!(
            r#"for last; do :; done
on={top}/etc/systemd/system/timers.target.wants/$last
echo "$*" >>{top}/calls
[ -e "{top}/no/$1 $last" ] && exit 1
case "$1" in
is-active) if [ -e "{top}/active-$last" ]; then echo activating; else echo inactive; exit 3; fi ;;
is-enabled) if [ -L "$on" ]; then echo enabled; else echo disabled; exit 1; fi ;;
enable) /bin/ln -sf ../"$last" "$on" ;;
disable) /bin/rm -f "$on" ;;
esac"#
        ),
    );
    named(&b, "alex");
    b
}

fn named(b: &Bench, name: &str) {
    b.program("getent", &format!("printf 'root:x:0:0:root:/root:/bin/sh\\n{name}:x:{}:1000::/home/alex:/bin/sh\\n'", uid()));
}

fn helper(b: &Bench) -> Helper {
    let mut h = b.helper();
    h.user = Some(uid());
    h
}

fn at(b: &Bench, folder: &str, name: &str) -> PathBuf {
    b.pc.path(format!("{folder}/{}", uid())).join(name)
}
fn text_of(b: &Bench, folder: &str, name: &str) -> String {
    std::fs::read_to_string(at(b, folder, name)).unwrap_or_default()
}
fn unit(b: &Bench, app: &str, kind: &str) -> PathBuf {
    b.pc.path(format!("{UNITS}/{app}-{}.{kind}", uid()))
}
fn is_on(b: &Bench, app: &str) -> bool {
    b.pc.path(format!("{UNITS}/timers.target.wants/{app}-{}.timer", uid())).is_symlink()
}
fn refuses(b: &Bench, what: &str, app: &str) {
    b.pc.put(&format!("/no/{what} {app}-{}.timer", uid()), "");
}
fn calls(b: &Bench) -> String {
    let text = b.pc.read("/calls").unwrap_or_default();
    b.pc.put("/calls", "");
    text
}
fn mode(path: &Path) -> u32 {
    path.symlink_metadata().unwrap().mode() & 0o7777
}
fn nothing_of(b: &Bench, app: &str) -> bool {
    !b.pc.path(format!("/var/lib/{app}")).exists() && !unit(b, app, "timer").exists() && !unit(b, app, "service").exists() && !is_on(b, app)
}
/// This program can't be started from where it is copied to.
fn no_programs(h: &Helper) {
    std::fs::write(&h.program, "#!/bin/sh\nexit 126\n").unwrap();
}

// ---------- setting up --------------------------------------------------------------

#[test]
fn what_is_refused() {
    let b = bench();
    let mut h = helper(&b);
    for bad in [
        "",
        "12:00 1 1",
        "25:00 1 1 clean=daily",
        "12:60 1 1 clean=daily",
        "1:00 1 1 clean=daily",
        "+1:00 1 1 clean=daily",
        "12:00 8 1 clean=daily",
        "12:00 0 1 clean=daily",
        "12:00 01 1 clean=daily",
        "12:00 1 29 clean=daily",
        "12:00 1 0 clean=daily",
        "* 1 1 clean=daily",
    ] {
        assert_eq!(set(&mut h, &bad.split_whitespace().collect::<Vec<_>>()), Err(WRONG), "{bad}");
        assert_eq!(b.said(), "Refused: that isn't a schedule.\n", "{bad}");
    }
    for bad in ["clean=hourly", "nvidia=daily", "network=daily", "../../x=daily", "$(touch${IFS}/x)=daily", "clean=daily;reboot", "kernels", "=daily"]
    {
        assert_eq!(set(&mut h, &["12:00", "1", "1", bad]), Err(WRONG), "{bad}");
        assert!(b.said().ends_with("\" can't be scheduled.\n"), "{bad}");
    }
    assert_eq!(set(&mut h, &["12:00", "1", "1", "clean=daily", "clean=weekly"]), Err(WRONG));
    b.said();
    assert_eq!(set(&mut h, &["12:00", "1", "1", "x$(X)\n=daily"]), Err(WRONG));
    assert_eq!(b.said(), "Refused: \"x?????\" can't be scheduled.\n");

    h.never = None;
    assert!(set(&mut h, &PLAN).is_err());
    h.never = Some(Default::default());
    h.user = None;
    for action in [set, remove, refresh, now, move_in] {
        assert_eq!(action(&mut h, &PLAN), Err(ended::FAILED));
        assert!(b.said().contains("which user"));
    }
    std::fs::remove_dir(b.pc.path("/run/systemd/system")).unwrap();
    h.user = Some(uid());
    assert_eq!(set(&mut h, &PLAN), Err(ended::MISSING));
    assert!(nothing_of(&b, "tux-crew") && calls(&b).is_empty());
}

#[test]
fn a_schedule_is_written() {
    let b = bench();
    let mut h = helper(&b);
    h.never = Never::read(&words(&["f/a/srv/keep"]));
    assert_eq!(set(&mut h, &PLAN), Ok(()));
    let (now, uid) = (noon() as i64, uid());
    assert_eq!(b.said(), "The admin steps are scheduled.\n");
    assert_eq!(calls(&b), format!("daemon-reload\nenable tux-crew-{uid}.timer\nrestart tux-crew-{uid}.timer\n"));
    let plan =
        "user alex\ntime 03:30\nweekday 2\nmonthday 15\nkeep yes\nstep tmp daily\nstep clean weekly\nstep smart monthly\nstep unneeded weekly\n";
    assert_eq!(text_of(&b, NEW, "plan"), plan);
    assert_eq!(text_of(&b, NEW, "last"), format!("daily {now}\nweekly {now}\nmonthly {now}\n"));
    assert_eq!(text_of(&b, NEW, "helper"), std::fs::read_to_string(&h.program).unwrap());
    assert_eq!(text_of(&b, NEW, "keep"), format!("{}\n", words(&["f/a/srv/keep"])));
    let modes = ["", "results", "helper", "plan", "last", "keep", "keep-mark"].map(|name| mode(&at(&b, NEW, name)));
    assert_eq!(modes, [0o755, 0o755, 0o755, 0o644, 0o644, 0o600, 0o400]);
    // the app compares this with the sum of its own list
    let mark: String = Sha256::digest(words(&["f/a/srv/keep"])).iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(text_of(&b, NEW, "keep-mark"), format!("{mark}\n"));
    for name in ["", "results", "helper", "plan", "last", "keep"] {
        assert_eq!(at(&b, NEW, name).metadata().unwrap().uid(), geteuid().as_raw(), "{name}");
    }
    assert_eq!(at(&b, NEW, "keep-mark").metadata().unwrap().uid(), uid);

    let timer = std::fs::read_to_string(unit(&b, "tux-crew", "timer")).unwrap();
    let times: Vec<&str> = timer.lines().filter_map(|line| line.strip_prefix("OnCalendar=")).collect();
    assert_eq!(times, ["*-*-* 03:30:00", "Tue *-*-* 03:30:00", "*-*-15 03:30:00"]);
    assert!(timer.ends_with("\nOnBootSec=3min\n\n[Install]\nWantedBy=timers.target\n"), "{timer}");
    let service = std::fs::read_to_string(unit(&b, "tux-crew", "service")).unwrap();
    let starts: Vec<&str> = service.lines().filter(|line| line.starts_with("Exec")).collect();
    assert_eq!(starts, [format!("ExecStart=/bin/sh -c 'exec {NEW}/{uid}/helper scheduled {uid}'")]);
    for line in ["Type=oneshot", "Nice=10", "IOSchedulingPriority=7", "KillMode=mixed", "TimeoutStopSec=20min", "StartLimitIntervalSec=0"] {
        assert!(service.lines().any(|l| l == line), "{line}");
    }
    assert_eq!([mode(&unit(&b, "tux-crew", "timer")), mode(&unit(&b, "tux-crew", "service"))], [0o644; 2]);
}

#[test]
fn a_schedule_that_cant_be_written() {
    let b = bench();
    let mut h = helper(&b);
    // where programs can't be started, one that is there stays as it is
    let program = std::fs::read(&h.program).unwrap();
    no_programs(&h);
    assert_eq!(set(&mut h, &PLAN), Err(ended::MISSING));
    assert!(b.said().contains("noexec") && nothing_of(&b, "tux-crew"));
    std::fs::write(&h.program, &program).unwrap();
    set(&mut h, &PLAN).unwrap();
    no_programs(&h);
    assert_eq!(set(&mut h, &["12:00", "1", "1", "logs=daily"]), Err(ended::MISSING));
    assert!(text_of(&b, NEW, "plan").contains("step tmp") && text_of(&b, NEW, "helper").contains("--can-run") && is_on(&b, "tux-crew"));
    assert_eq!(refresh(&mut h, &[]), Err(ended::MISSING));
    assert!(text_of(&b, NEW, "helper").contains("--can-run"));
    std::fs::write(&h.program, &program).unwrap();
    b.said();

    refuses(&b, "restart", "tux-crew");
    assert_eq!(set(&mut h, &PLAN), Err(ended::FAILED));
    assert_eq!(b.said(), "systemd didn't accept the schedule, so no admin steps are scheduled now.\n");
    assert!(nothing_of(&b, "tux-crew"));

    std::fs::create_dir_all(unit(&b, "tux-crew", "timer").join("x")).unwrap(); // in the way
    assert_eq!(set(&mut h, &PLAN), Err(ended::FAILED));
    assert_eq!(b.said(), "The schedule couldn't be written, so no admin steps are scheduled now.\n");
    assert!(!b.pc.exists(NEW) && !unit(&b, "tux-crew", "service").exists());
}

#[test]
fn a_folder_of_somebody_else_isnt_used() {
    let b = bench();
    let mut h = helper(&b);
    let other = b.pc.path("/srv/other");
    std::fs::create_dir_all(&other).unwrap();
    for place in [NEW.to_string(), format!("{NEW}/{}", uid())] {
        b.link(&place, &other);
        assert_eq!(set(&mut h, &PLAN), Err(ended::FAILED));
        assert!(b.said().ends_with("is a link.\n"));
        std::fs::remove_file(b.pc.path(&place)).unwrap();
        std::fs::remove_dir(b.pc.path(NEW)).unwrap_or_default();
    }
    assert!(std::fs::read_dir(&other).unwrap().next().is_none());

    set(&mut h, &PLAN).unwrap();
    std::fs::set_permissions(at(&b, NEW, ""), std::fs::Permissions::from_mode(0o777)).unwrap();
    b.said();
    assert_eq!((refresh(&mut h, &[]), now(&mut h, &[])), (Err(ended::FAILED), Err(ended::FAILED)));
    assert!(scheduled_with(&mut h, uid(), &mut |_, _| panic!()).is_err());
}

#[test]
fn refreshing_and_removing() {
    let b = bench();
    let mut h = helper(&b);
    assert_eq!((refresh(&mut h, &[]), b.pc.exists(NEW)), (Ok(()), false)); // there is none
    set(&mut h, &PLAN).unwrap();
    let plan = text_of(&b, NEW, "plan");
    std::fs::write(at(&b, NEW, "helper"), "old").unwrap();
    assert_eq!(refresh(&mut h, &[]), Ok(()));
    assert_eq!((text_of(&b, NEW, "helper"), text_of(&b, NEW, "plan")), (std::fs::read_to_string(&h.program).unwrap(), plan));
    assert_eq!(mode(&at(&b, NEW, "helper")), 0o755);
    let names = crew_base::pc::in_folder(&at(&b, NEW, "")).len();
    assert_eq!(names, 6); // helper, keep, keep-mark, last, plan, results: nothing half is left
    // the files for systemd are renewed as well, when they are from another version
    let timer = unit(&b, "tux-crew", "timer");
    let text = std::fs::read_to_string(&timer).unwrap();
    std::fs::write(&timer, text.replace("OnBootSec=3min\n", "")).unwrap();
    assert_eq!((refresh(&mut h, &[]), std::fs::read_to_string(&timer).unwrap()), (Ok(()), text));

    b.pc.put("/srv/precious", "x");
    b.link(&format!("{NEW}/{}/results/link", uid()), b.pc.path("/srv"));
    b.pc.put(&format!("/var/lib/systemd/timers/stamp-tux-crew-{}.timer", uid()), "");
    b.pc.put(&format!("{NEW}/4242/plan"), "of somebody else");
    b.said();
    h.never = None; // a list that is damaged is no reason to go on for ever
    assert_eq!(remove(&mut h, &[]), Ok(()));
    assert_eq!(b.said(), "The scheduled admin steps are removed.\n");
    assert!(b.pc.exists("/srv/precious") && b.pc.exists(format!("{NEW}/4242/plan")) && !at(&b, NEW, "").exists());
    assert!(!is_on(&b, "tux-crew") && !unit(&b, "tux-crew", "timer").exists() && !unit(&b, "tux-crew", "service").exists());
    assert!(b.pc.list("/var/lib/systemd/timers").is_empty());
    std::fs::remove_dir_all(b.pc.path(NEW)).unwrap();
    assert_eq!((remove(&mut h, &[]), refresh(&mut h, &[])), (Ok(()), Ok(())));
    assert!(nothing_of(&b, "tux-crew"));
}

#[test]
fn run_now() {
    let b = bench();
    let mut h = helper(&b);
    assert_eq!((now(&mut h, &[]), b.said()), (Err(ended::FAILED), "No admin steps are scheduled.\n".into()));
    set(&mut h, &PLAN).unwrap();
    let service = format!("tux-crew-{}.service", uid());
    b.pc.put(&format!("/active-{service}"), "");
    b.said();
    calls(&b);
    assert_eq!(now(&mut h, &[]), Err(ended::BUSY));
    assert_eq!((b.said(), calls(&b)), ("The scheduled admin steps are running already.\n".into(), format!("is-active {service}\n")));
    assert!(!at(&b, NEW, "now").exists());
    std::fs::remove_file(b.pc.path(format!("/active-{service}"))).unwrap();
    // the note of one that can't start would turn the next run of the timer into one with every step
    b.pc.put(&format!("/no/start {service}"), "");
    assert_eq!((now(&mut h, &[]), at(&b, NEW, "now").exists()), (Err(ended::FAILED), false));
    std::fs::remove_file(b.pc.path(format!("/no/start {service}"))).unwrap();
    calls(&b);
    assert_eq!((now(&mut h, &[]), at(&b, NEW, "now").exists()), (Ok(()), true));
    assert_eq!(calls(&b), format!("is-active {service}\nstart --no-block {service}\n"));
}

// ---------- the plan ----------------------------------------------------------------

#[test]
fn a_plan_holds_only_known_words() {
    let text = "user alex\ntime 03:30\nweekday 2\nmonthday 15\nkeep yes\nstep tmp daily\n";
    let plan = Plan::read(text).unwrap();
    assert_eq!(plan.text(), text);
    let more = "step nvidia daily\nstep $(touch /x) daily\nstep kernels;reboot daily\nstep network daily\nstep clean hourly\nstep\nExecStart=x\n";
    assert_eq!(Plan::read(&format!("{text}{more}")).unwrap(), plan);
    assert_eq!(Plan::read(&format!("{text}step tmp weekly\n")).unwrap().steps, [("tmp", Often::Weekly)]);
    for lacks in ["time 03:30\n", "weekday 2\n", "monthday 15\n"] {
        assert_eq!(Plan::read(&text.replace(lacks, "")), None, "{lacks}");
        assert_eq!(Plan::read(&text.replace(lacks, &lacks.replace(' ', " 9"))), None, "{lacks}");
    }
    assert_eq!(Last::read("daily 12\nweekly x\nmonthly 9999999999999\nyearly 5\n"), Last([12, 0, 0]));
    assert_eq!(STEPS.len(), 20);
    assert!([&HEAVY[..], &PACKAGES, &CHANGING].concat().iter().all(|step| STEPS.contains(step)));
}

#[test]
fn when_it_should_have_run() {
    let plan = Plan::read("time 03:30\nweekday 2\nmonthday 28\n").unwrap();
    let moment = |often, now| plan.moment(often, now);
    let day = |month, day| text::moment(2026, month, day, 3, 30, 0) as i64;
    let early = text::moment(2026, 7, 14, 3, 29, 59); // a Tuesday
    assert_eq!([moment(Often::Daily, noon()), moment(Often::Weekly, noon()), moment(Often::Monthly, noon())], [day(7, 15), day(7, 14), day(6, 28)]);
    assert_eq!([moment(Often::Daily, early), moment(Often::Weekly, early), moment(Often::Weekly, early + 1.0)], [day(7, 13), day(7, 7), day(7, 14)]);
    let new_year = text::moment(2026, 1, 1, 0, 0, 0);
    assert_eq!(moment(Often::Monthly, new_year), text::moment(2025, 12, 28, 3, 30, 0) as i64);
}

// ---------- running -----------------------------------------------------------------

/// Runs a schedule with steps that only say their name.
fn runs(b: &Bench) -> Vec<String> {
    let mut ran = vec![];
    let end = scheduled_with(&mut helper(b), uid(), &mut |h, step| {
        h.say(format!("did {step}"));
        ran.push(step.to_string());
        Ok(())
    });
    assert_eq!(end, Ok(()));
    ran
}

fn ran_before(b: &Bench, days: [i64; 3]) {
    let ago = |days: i64| noon() as i64 - days * DAY;
    std::fs::write(at(b, NEW, "last"), Last(days.map(ago)).text()).unwrap();
}

fn results(b: &Bench) -> Vec<String> {
    crew_base::pc::in_folder(&at(b, NEW, "results")).iter().map(|p| p.file_name().unwrap().to_string_lossy().into()).collect()
}

#[test]
fn what_is_due() {
    let b = bench();
    set(&mut helper(&b), &PLAN).unwrap();
    let all = ["tmp", "unneeded", "clean", "smart"];
    for (ago, wanted) in [
        ([0, 0, 0], &all[..0]),
        ([2, 0, 0], &all[..1]),
        ([2, 8, 0], &all[..3]),
        ([0, 0, 32], &all[3..]),
        ([9, 9, 40], &all[..]),
        ([-400, -400, -400], &all[..0]), // a clock that was wrong: it doesn't wait for that date
    ] {
        ran_before(&b, ago);
        assert_eq!(runs(&b), wanted, "{ago:?}");
        assert!(runs(&b).is_empty(), "{ago:?}"); // not a second time
        assert!(Last::read(&text_of(&b, NEW, "last")).0.iter().all(|time| *time <= noon() as i64));
    }
    std::fs::write(at(&b, NEW, "now"), "").unwrap();
    let last = text_of(&b, NEW, "last");
    assert_eq!(runs(&b), all);
    assert_eq!((text_of(&b, NEW, "last"), at(&b, NEW, "now").exists()), (last, false));
}

#[test]
fn a_restore_point_only_before_a_change() {
    let b = bench();
    set(&mut helper(&b), &["03:30", "2", "15", "restore-point=daily", "upgrade=weekly", "logs=daily"]).unwrap();
    ran_before(&b, [2, 0, 0]);
    assert_eq!(runs(&b), ["logs"]);
    ran_before(&b, [0, 8, 0]);
    assert_eq!(runs(&b), ["restore-point", "upgrade"]);
}

#[test]
fn the_result_belongs_to_the_user() {
    let b = bench();
    set(&mut helper(&b), &PLAN).unwrap();
    ran_before(&b, [2, 0, 0]);
    b.said();
    runs(&b);
    assert_eq!(b.said(), "tmp\n"); // for the system log
    let name = (noon() as i64).to_string();
    assert_eq!(results(&b), [&name[..]]);
    let file = at(&b, NEW, "results").join(name);
    assert_eq!((mode(&file), file.metadata().unwrap().uid()), (0o400, uid()));
    assert_eq!(std::fs::read_to_string(file).unwrap(), "@@ tmp\n did tmp\n\n@= 0 0 \n");
    assert_eq!(b.pc.list("/run").len(), 2); // systemd, and the lock
}

#[test]
fn a_plan_that_isnt_roots_isnt_used() {
    let b = bench();
    set(&mut helper(&b), &PLAN).unwrap();
    ran_before(&b, [2, 0, 0]);
    let mut h = helper(&b);
    let mut refused = |b: &Bench| {
        let end = scheduled_with(&mut h, uid(), &mut |_, _| panic!());
        assert!(end.is_err_and(|e| e.starts_with("Nothing ran: ")));
        assert!(results(b).is_empty());
    };
    for name in ["plan", "last"] {
        let file = at(&b, NEW, name);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o666)).unwrap();
        refused(&b);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        if geteuid().is_root() {
            std::os::unix::fs::chown(&file, Some(1000), None).unwrap();
            refused(&b);
            std::os::unix::fs::chown(&file, Some(0), None).unwrap();
        }
    }
    std::fs::rename(at(&b, NEW, "plan"), at(&b, NEW, "other")).unwrap();
    b.link(&format!("{NEW}/{}/plan", uid()), "other");
    refused(&b);
    std::fs::remove_dir_all(b.pc.path(NEW)).unwrap();
    refused(&b);
}

#[test]
fn whose_schedule_it_is() {
    let b = bench();
    set(&mut helper(&b), &PLAN).unwrap();
    // an account from the network can be out of reach for a while
    ran_before(&b, [2, 0, 0]);
    b.program("getent", "exit 2");
    b.said();
    assert!(runs(&b).is_empty() && at(&b, NEW, "plan").exists());
    assert_eq!(b.said(), format!("User {} can't be found, so nothing ran.\n", uid()));
    // the numbers of deleted accounts are given to new ones, who never asked for a schedule
    named(&b, "sam");
    assert!(runs(&b).is_empty() && nothing_of(&b, "tux-crew"));
    assert_eq!(b.said(), format!("User {} was \"alex\" and is \"sam\" now. This schedule isn't theirs, so it is removed.\n", uid()));
}

#[test]
fn without_its_list_nothing_is_deleted() {
    let b = bench();
    let mut h = helper(&b);
    h.never = Never::read(&words(&["pvlc"]));
    set(&mut h, &PLAN).unwrap();
    let knows = |h: &mut Helper| {
        ran_before(&b, [2, 0, 0]);
        let mut known = None;
        scheduled_with(h, uid(), &mut |h, _| {
            known = Some(h.never.as_ref().map(|never| never.words.clone()));
            Ok(())
        })
        .unwrap();
        known.unwrap()
    };
    assert_eq!(knows(&mut h), Some(words(&["pvlc"])));
    std::fs::write(at(&b, NEW, "keep"), "%%\n").unwrap();
    assert_eq!(knows(&mut h), None);
    std::fs::remove_file(at(&b, NEW, "keep")).unwrap();
    assert_eq!(knows(&mut h), None);
}

#[test]
fn turned_off_while_it_works() {
    let b = bench();
    set(&mut helper(&b), &["03:30", "2", "15", "tmp=daily", "logs=daily"]).unwrap();
    ran_before(&b, [2, 2, 2]);
    let mut n = 0;
    let end = scheduled_with(&mut helper(&b), uid(), &mut |_, _| {
        n += 1;
        remove(&mut helper(&b), &[])
    });
    assert_eq!((end, n, nothing_of(&b, "tux-crew")), (Ok(()), 1, true));
}

/// A step that was taken off, or a folder that was protected, while a run is at work.
#[test]
fn saved_again_while_it_works() {
    let b = bench();
    let set = |words: &[&str]| set(&mut helper(&b), words).unwrap();
    set(&["03:30", "2", "15", "tmp=daily", "logs=daily", "upgrade=daily", "clean=daily"]);
    ran_before(&b, [2, 2, 2]);
    let mut ran = vec![];
    let end = scheduled_with(&mut helper(&b), uid(), &mut |h, step| {
        ran.push((step.to_string(), h.never.as_ref().map(|never| never.words.clone())));
        if step == "tmp" {
            let mut h = helper(&b);
            h.never = Never::read(&words(&["f/srv"]));
            super::set(&mut h, &["03:30", "2", "15", "tmp=daily", "clean=daily"])?;
        }
        Ok(())
    });
    let names: Vec<&str> = ran.iter().map(|(step, _)| step.as_str()).collect();
    assert_eq!((end, &names[..]), (Ok(()), &["tmp", "clean"][..]));
    assert_ne!(ran[0].1, ran[1].1, "today's never-touch list counts");
}

/// What a system of an earlier day gets: the schedules of today, also when that means none.
#[test]
fn another_system_gets_todays_schedules() {
    let (b, other) = (bench(), bench());
    let top = other.pc.path("/");
    let (timer, stamp) = (format!("{UNITS}/{}", Place::new(uid()).unit("timer")), format!("/var/lib/systemd/timers/stamp-tux-crew-{}.timer", uid()));
    let wants = format!("{UNITS}/timers.target.wants/{}", Place::new(uid()).unit("timer"));
    // that day: a schedule with updates, one of another user, and one under the other name
    set(&mut helper(&other), &["03:30", "2", "15", "upgrade=daily"]).unwrap();
    other.link(&wants, &timer);
    let elsewhere = [(&stamp[..], ""), ("/var/lib/linux-janitor/1234/plan", "x"), ("/var/lib/tux-crew/iptables/rules.v4", "x")];
    elsewhere.iter().for_each(|(file, text)| drop(other.pc.put(file, text)));
    other.pc.put(&format!("{UNITS}/linux-janitor-1234.timer"), "x");
    other.pc.put(&format!("{UNITS}/other.timer"), "x");

    // today: another plan
    set(&mut helper(&b), &["04:00", "2", "15", "logs=weekly"]).unwrap();
    b.link(&wants, &timer);
    let file = b.pc.put(&stamp, "");
    let then = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    File::options().write(true).open(file).unwrap().set_modified(then).unwrap();
    carry(&helper(&b), &top, None).unwrap();
    for name in ["plan", "last", "keep", "keep-mark", "helper"] {
        let (from, to) = (at(&b, NEW, name), at(&other, NEW, name));
        assert_eq!(fs::read(&from).unwrap(), fs::read(&to).unwrap(), "{name}");
        let about = |path: &Path| path.metadata().map(|m| (m.mode(), m.uid())).unwrap();
        assert_eq!(about(&from), about(&to), "{name}");
    }
    assert!(other.pc.read(&timer).unwrap().contains("04:00"));
    assert_eq!(other.pc.path(&stamp).metadata().unwrap().modified().unwrap(), then);
    assert_eq!(fs::read_link(other.pc.path(&wants)).unwrap(), Path::new(&timer));
    assert!(!other.pc.path("/var/lib/linux-janitor/1234").exists() && !other.pc.path(format!("{UNITS}/linux-janitor-1234.timer")).exists());
    assert!(other.pc.path("/var/lib/tux-crew/iptables/rules.v4").exists() && other.pc.path(format!("{UNITS}/other.timer")).exists());

    // turned off since
    remove(&mut helper(&b), &[]).unwrap();
    let _ = fs::remove_file(b.pc.path(&wants));
    carry(&helper(&b), &top, None).unwrap();
    assert!(!at(&other, NEW, "").exists() && !unit(&other, "tux-crew", "timer").exists() && !unit(&other, "tux-crew", "service").exists());
    assert!([&wants, &stamp].iter().all(|path| other.pc.path(path).symlink_metadata().is_err()));

    // never through a link
    fs::remove_dir_all(other.pc.path(UNITS)).unwrap();
    b.pc.put("/srv/units/tux-crew-1.timer", "x");
    other.link(UNITS, b.pc.path("/srv/units"));
    assert!(carry(&helper(&b), &top, None).is_err() && b.pc.path("/srv/units/tux-crew-1.timer").exists());
}

#[test]
fn a_clock_that_is_behind() {
    let mut b = bench();
    set(&mut helper(&b), &PLAN).unwrap();
    let (right, last) = (b.pc.clone(), text_of(&b, NEW, "last"));
    for (back, same) in [(7.0 * 3600.0, true), (100.0 * 86400.0, false), (3000.0 * 86400.0, true)] {
        std::fs::write(at(&b, NEW, "last"), &last).unwrap();
        b.pc = right.clone().at(noon() - back);
        assert!(runs(&b).is_empty(), "{back}");
        assert_eq!(text_of(&b, NEW, "last") == last, same, "{back}");
    }
}

#[test]
fn leftovers_go_but_not_what_the_window_is_writing() {
    let b = bench();
    set(&mut helper(&b), &["03:30", "2", "15", "logs=daily"]).unwrap();
    b.pc.put("/proc/77/stat", "");
    [".77.part", ".78.part", "..part"].iter().for_each(|name| std::fs::write(at(&b, NEW, name), "x").unwrap());
    scheduled_with(&mut helper(&b), uid(), &mut |_, _| Ok(())).unwrap();
    assert_eq!([".77.part", ".78.part", "..part"].map(|name| at(&b, NEW, name).exists()), [true, false, false]);
}

#[test]
fn a_full_disk_doesnt_stop_the_steps_that_make_room() {
    let b = bench();
    set(&mut helper(&b), &["03:30", "2", "15", "logs=daily", "scrub=monthly"]).unwrap();
    std::fs::write(at(&b, NEW, "last"), "daily 0\nweekly 0\nmonthly 0\n").unwrap();
    // something in the way of the file where it is written first
    let part = at(&b, NEW, &format!(".{}.part", std::process::id()));
    let block = || std::fs::create_dir_all(part.join("x")).unwrap();
    block();
    let mut ran = vec![];
    let mut work = |_: &mut Helper, step: &str| {
        ran.push(step.to_string());
        Ok(())
    };
    scheduled_with(&mut helper(&b), uid(), &mut work).unwrap();
    assert_eq!(ran, ["logs", "scrub"]);
    assert!(b.said().ends_with("The result couldn't be saved.\n") && text_of(&b, NEW, "last").contains("daily 0"));
    // there is room again after the first step
    scheduled_with(&mut helper(&b), uid(), &mut |_, _| {
        let _ = std::fs::remove_dir_all(&part);
        Ok(())
    })
    .unwrap();
    assert!(!text_of(&b, NEW, "last").contains("daily 0") && results(&b).len() == 1);
}

#[test]
fn only_the_newest_results_stay() {
    let b = bench();
    set(&mut helper(&b), &PLAN).unwrap();
    let now = noon() as i64;
    let put = |name: &str| std::fs::write(at(&b, NEW, "results").join(name), "x").unwrap();
    // names from a clock that was ahead would look like the newest for ever
    [now + 90 * DAY, now + 90 * DAY + 1, 5, 6].iter().for_each(|name| put(&name.to_string()));
    ["x", "007", ".hidden"].iter().for_each(|name| put(name));
    ran_before(&b, [2, 0, 0]);
    runs(&b);
    let mut left = results(&b);
    left.sort();
    assert_eq!(left, [".hidden", "007", &now.to_string(), "5", "6", "x"]);
    (20..40).for_each(|name| put(&name.to_string()));
    ran_before(&b, [2, 0, 0]);
    runs(&b);
    let numbers: Vec<String> = results(&b).into_iter().filter(|name| name.parse::<i64>().is_ok_and(|n| n != 7)).collect();
    assert_eq!(numbers.len(), RESULTS);
    assert!(numbers.contains(&"31".into()) && !numbers.contains(&"30".into()));
}

#[test]
fn the_note_is_gone_after_the_run() {
    let b = bench();
    set(&mut helper(&b), &PLAN).unwrap();
    now(&mut helper(&b), &[]).unwrap();
    let mut n = 0;
    scheduled_with(&mut helper(&b), uid(), &mut |_, _| {
        n += 1;
        std::fs::write(at(&b, NEW, "now"), "").unwrap(); // pressed again in this very moment
        Ok(())
    })
    .unwrap();
    assert_eq!((n, at(&b, NEW, "now").exists()), (4, false));
}

#[test]
fn it_waits_for_the_start_of_the_pc_and_for_the_network() {
    let mut b = bench();
    let clock = Clock::default();
    b.pc = b.pc.clone().with_clock(&clock);
    set(&mut helper(&b), &["03:30", "2", "15", "upgrade=daily"]).unwrap();
    ran_before(&b, [2, 0, 0]);
    b.pc.put("/proc/net/route", "Iface Destination Gateway\neth0 0000A8C0 0\n");
    let begun = clock.time();
    runs(&b);
    assert!((295.0..=305.0).contains(&(clock.time() - begun)), "{}", clock.time() - begun); // five minutes at most
    b.pc.put("/proc/net/ipv6_route", format!("{0} 00 {0} 00 {0} 0 0 0 0 lo\n", "0".repeat(32)));
    assert!(!online(&b.pc));
    b.pc.put("/proc/net/ipv6_route", format!("{0} 00 {0} 00 {0} 0 0 0 0 wlan0\n", "0".repeat(32)));
    assert!(online(&b.pc));
    b.pc.put("/proc/net/route", "Iface Destination Gateway\neth0 00000000 0\n");
    b.pc.put("/proc/net/ipv6_route", "");
    assert!(online(&b.pc));

    // a signal ends the waiting for the start of the PC, and the run comes again after the next one
    b.pc.put("/proc/uptime", "20.1 5\n");
    b.end();
    ran_before(&b, [2, 0, 0]);
    let (last, count) = (text_of(&b, NEW, "last"), results(&b).len());
    assert!(runs(&b).is_empty());
    assert_eq!((text_of(&b, NEW, "last"), results(&b).len()), (last, count));
}

#[test]
fn the_result_of_a_step() {
    let all = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    let (before, after) = (all(&["a 1", "b 1", "c 1"]), all(&["a 1", "b 2", "d 1"]));
    let said = b"one\n@@ two\n\x1eEND 0\x00\nend";
    let text = |bytes| String::from_utf8(bytes).unwrap();
    assert_eq!(
        text(result("upgrade", Err(6), 61.4, "", &before, &after, said)),
        "@@ upgrade\n@+ b 2\n@+ d 1\n@- b 1\n@- c 1\n one\n @@ two\n END 0\n end\n@= 6 61 \n"
    );
    // a list that isn't known says nothing about what is new
    assert_eq!(text(result("upgrade", Ok(()), 0.0, "", &[], &after, b"")), "@@ upgrade\n\n@= 0 0 \n");
    assert_eq!(text(result("scrub", Ok(()), 0.0, "battery", &[], &[], b"")), "@@ scrub\n\n@= 0 0 battery\n");
}

// ---------- the steps of a run that asked for the password --------------------------

fn unattended_on(b: &Bench, h: &mut Helper, steps: &[&str]) -> (Step, Vec<String>) {
    let mut ran = vec![];
    let end = unattended_with(h, steps, &mut |h, step| {
        assert!(h.unwatched && h.app.is_none() && h.input.is_none());
        h.say(format!("did {step}"));
        ran.push(step.to_string());
        if step == "clean" { Err(ended::FAILED) } else { Ok(()) }
    });
    b.said();
    (end, ran)
}

#[test]
fn unattended_runs_the_chosen_steps_in_the_usual_order() {
    let b = bench();
    let mut h = helper(&b);
    assert_eq!(unattended_on(&b, &mut h, &["scrub", "clean", "tmp"]), (Ok(()), ["tmp", "clean", "scrub"].map(String::from).to_vec()));
    assert_eq!(b.told(), "@@ tmp\n did tmp\n\n@= 0 0 \n@@ clean\n did clean\n\n@= 1 0 \n@@ scrub\n did scrub\n\n@= 0 0 \n");
    assert!(!h.unwatched && h.app.is_some() && h.input.is_some());
    for wrong in [&["reboot"][..], &["tmp", "nvidia"], &["tmp=daily"], &[]] {
        assert_eq!(unattended_on(&b, &mut h, wrong), (Err(WRONG), vec![]), "{wrong:?}");
    }
    h.app = Some(File::options().write(true).open("/dev/full").unwrap()); // the run is gone
    assert_eq!(unattended_on(&b, &mut h, &["tmp", "clean"]).1, ["tmp"]);
}

/// The app of a run that asked for the password also wants to see what is typed. The result of a step isn't the place for that.
#[test]
fn what_is_typed_stays_out_of_the_result() {
    let b = bench();
    b.program("smartctl", "echo 'health FAILED'");
    let mut h = helper(&b);
    h.token = Some("t0k".into());
    unattended_with(&mut h, &["smart"], &mut |h, _| {
        let said = h.ask(&["smartctl", "-H", "/dev/sda"]);
        h.shown(&said);
        h.say("/dev/sda: FAILED!");
        Ok(())
    })
    .unwrap();
    assert_eq!(b.told(), "@@ smart\n health FAILED\n /dev/sda: FAILED!\n\n@= 0 0 \n");
    assert!(h.token.is_some());
}

#[test]
fn heavy_steps_wait_for_mains_power() {
    let b = bench();
    let mut h = helper(&b);
    let power = |online: &str| {
        b.pc.put("/sys/class/power_supply/AC/type", "Mains\n");
        b.pc.put("/sys/class/power_supply/AC/online", online);
    };
    b.pc.put("/sys/class/power_supply/BAT0/type", "Battery\n");
    b.pc.put("/sys/class/power_supply/BAT0/status", "Discharging\n");
    power("0");
    assert_eq!(unattended_on(&b, &mut h, &["logs", "scrub"]).1, ["logs"]);
    assert!(b.told().ends_with("@@ scrub\n\n@= 0 0 battery\n"));
    power("1");
    assert_eq!(unattended_on(&b, &mut h, &["scrub"]).1, ["scrub"]);
}

#[test]
fn a_step_waits_for_others() {
    let mut b = bench();
    let clock = Clock::default();
    b.pc = b.pc.clone().with_clock(&clock);
    let (mut h, other) = (helper(&b), helper(&b));
    let lock = other.lock();
    assert!(lock.is_some());
    assert!(unattended_on(&b, &mut h, &["logs"]).1.is_empty());
    assert_eq!((b.told(), clock.time()), ("@@ logs\n\n@= 0 1800 busy\n".into(), 1800.0)); // half an hour
    drop(lock);
    assert_eq!(unattended_on(&b, &mut h, &["logs"]).1, ["logs"]);
    b.told();
    b.end();
    assert!(unattended_on(&b, &mut h, &["logs"]).1.is_empty());
    assert_eq!(b.told(), "@@ logs\n\n@= 0 0 ended\n");
}

#[test]
fn what_came_and_went() {
    let mut b = Bench::new();
    b.pc.put("/etc/os-release", "ID=arch\n");
    b.pc = b.pc.clone().with_clock(&Clock::default());
    let list = b.pc.put("/list", "vlc 1\na 1\n");
    b.program("pacman", &format!("[ \"$1\" = -Q ] && /bin/cat {}", list.display()));
    let mut h = helper(&b);
    assert_eq!(h.pm, Pm::Pacman);
    unattended_with(&mut h, &["upgrade"], &mut |h, _| {
        h.pc.put("/list", "vlc 2\na 1\n");
        Ok(())
    })
    .unwrap();
    assert_eq!(b.told(), "@@ upgrade\n@+ vlc 2\n@- vlc 1\n\n@= 0 0 \n");
}

#[test]
fn every_step_has_an_action() {
    for step in STEPS.iter().filter(|step| !["kernels", "unneeded", "restore-point"].contains(step)) {
        let direct = ["upgrade", "clean", "logs", "smart", "verify", "scrub"].contains(step);
        assert!(direct || actions::find(&format!("preview-{step}")).is_some(), "{step}");
        assert!(*step == "firmware" || actions::find(step).is_some(), "{step}");
    }
}

// ---------- under the other name ----------------------------------------------------

/// A schedule that is there under the other name.
fn other_one(b: &Bench) -> [String; 3] {
    let plan = "user alex\ntime 12:00\nweekday 1\nmonthday 3\nkeep yes\nstep logs daily\nstep scrub monthly\n";
    let (last, keep) = ("daily 1784000000\nweekly 0\nmonthly 1783000000\n", format!("{}\n", words(&["f/a/srv/keep"])));
    for (name, text) in [("plan", plan), ("last", last), ("keep", &keep), ("keep-mark", "x\n"), ("helper.sh", "old"), ("results/1784000000", "one")] {
        b.pc.put(&format!("{OTHER}/{}/{name}", uid()), text);
    }
    for kind in ["timer", "service"] {
        std::fs::write(unit(b, "linux-janitor", kind), "old").unwrap();
    }
    b.link(&format!("{UNITS}/timers.target.wants/linux-janitor-{}.timer", uid()), "../x");
    b.pc.put(&format!("/var/lib/systemd/timers/stamp-linux-janitor-{}.timer", uid()), "");
    [plan.into(), last.into(), keep]
}

/// It is there as it was, and nothing of a new one.
fn other_goes_on(b: &Bench) -> bool {
    is_on(b, "linux-janitor") && at(b, OTHER, "plan").exists() && unit(b, "linux-janitor", "timer").exists() && nothing_of(b, "tux-crew")
}

#[test]
fn nothing_to_move_in() {
    let b = bench();
    assert_eq!((move_in(&mut helper(&b), &[]), b.said(), calls(&b)), (Ok(()), "".into(), "".into()));
    assert!(nothing_of(&b, "tux-crew"));
    set(&mut helper(&b), &PLAN).unwrap();
    assert_eq!((move_in(&mut helper(&b), &[]), is_on(&b, "tux-crew")), (Ok(()), true));
}

#[test]
fn a_schedule_moves_in() {
    let b = bench();
    let [plan, last, keep] = other_one(&b);
    let mut h = helper(&b);
    h.never = None; // the list of the schedule is root's own
    assert_eq!(move_in(&mut h, &[]), Ok(()));
    assert_eq!(b.said(), "The schedule under the name linux-janitor was carried over.\n");
    assert_eq!([text_of(&b, NEW, "plan"), text_of(&b, NEW, "last"), text_of(&b, NEW, "keep")], [plan, last, keep]);
    assert_eq!(text_of(&b, NEW, "results/1784000000"), "one");
    assert!(text_of(&b, NEW, "keep-mark").len() == 65 && !at(&b, NEW, "helper.sh").exists() && !at(&b, NEW, MOVING).exists());
    assert_eq!(mode(&at(&b, NEW, "helper")), 0o755);
    assert!(is_on(&b, "tux-crew") && nothing_of(&b, "linux-janitor") && b.pc.list("/var/lib/systemd/timers").is_empty());
    let calls = calls(&b);
    let place = |word: &str| calls.find(word).unwrap();
    assert!(place("disable --now linux-janitor") < place("enable tux-crew"), "{calls}"); // never both
    // again: there is nothing left to do
    assert_eq!((move_in(&mut h, &[]), is_on(&b, "tux-crew")), (Ok(()), true));
}

#[test]
fn one_that_was_turned_off_stays_off() {
    let b = bench();
    other_one(&b);
    std::fs::remove_file(b.pc.path(format!("{UNITS}/timers.target.wants/linux-janitor-{}.timer", uid()))).unwrap();
    assert_eq!(move_in(&mut helper(&b), &[]), Ok(()));
    assert!(b.said().ends_with("It was turned off in systemd, and stays off.\n"));
    assert!(!is_on(&b, "tux-crew") && at(&b, NEW, "plan").exists() && nothing_of(&b, "linux-janitor"));
}

#[test]
fn moving_that_goes_wrong_leaves_the_other_one_on() {
    let b = bench();
    other_one(&b);
    let mut h = helper(&b);
    let service = format!("/active-linux-janitor-{}.service", uid());
    b.pc.put(&service, "");
    assert_eq!((move_in(&mut h, &[]), other_goes_on(&b)), (Err(ended::BUSY), true));
    std::fs::remove_file(b.pc.path(&service)).unwrap();

    let program = std::fs::read(&h.program).unwrap();
    no_programs(&h);
    b.said();
    calls(&b);
    assert_eq!((move_in(&mut h, &[]), other_goes_on(&b)), (Err(ended::MISSING), true));
    let said = b.said();
    assert!(said.contains("noexec") && said.ends_with("It goes on as it was.\n"), "{said}");
    assert!(!calls(&b).lines().any(|call| call.contains("able") && !call.starts_with("is-") && call.contains("linux-janitor"))); // not even touched
    std::fs::write(&h.program, program).unwrap();

    std::fs::create_dir_all(unit(&b, "tux-crew", "service").join("x")).unwrap(); // in the way
    assert_eq!((move_in(&mut h, &[]), is_on(&b, "linux-janitor")), (Err(ended::FAILED), true));
    assert!(b.said().ends_with("It goes on as it was.\n"));
    std::fs::remove_dir_all(unit(&b, "tux-crew", "service")).unwrap();

    for (what, app) in [("disable", "linux-janitor"), ("enable", "tux-crew"), ("restart", "tux-crew")] {
        refuses(&b, what, app);
        assert_eq!((move_in(&mut h, &[]), other_goes_on(&b)), (Err(ended::FAILED), true), "{what}");
        assert!(b.said().ends_with("It goes on as it was.\n"), "{what}");
        std::fs::remove_dir_all(b.pc.path("/no")).unwrap();
        std::fs::create_dir(b.pc.path("/no")).unwrap();
    }
    // or it is said that it is off
    refuses(&b, "enable", "tux-crew");
    refuses(&b, "enable", "linux-janitor");
    assert_eq!(move_in(&mut h, &[]), Err(ended::FAILED));
    assert!(b.said().contains("so no admin steps are scheduled now. Save the schedule again."));
    assert!(!is_on(&b, "linux-janitor") && !is_on(&b, "tux-crew") && at(&b, OTHER, "plan").exists());
}

#[test]
fn moving_goes_on_after_a_power_failure() {
    let b = bench();
    let [plan, ..] = other_one(&b);
    // the other one is off already, and the new one isn't on yet
    std::fs::remove_file(b.pc.path(format!("{UNITS}/timers.target.wants/linux-janitor-{}.timer", uid()))).unwrap();
    b.pc.put(&format!("{NEW}/{}/{MOVING}", uid()), "on\n");
    b.pc.put(&format!("{NEW}/{}/plan", uid()), "half");
    assert_eq!(move_in(&mut helper(&b), &[]), Ok(()));
    assert!(is_on(&b, "tux-crew") && nothing_of(&b, "linux-janitor") && !at(&b, NEW, MOVING).exists());
    assert_eq!(text_of(&b, NEW, "plan"), plan);
}

#[test]
fn one_that_isnt_carried_over() {
    let b = bench();
    let mut h = helper(&b);
    // damaged
    other_one(&b);
    b.pc.put(&format!("{OTHER}/{}/plan", uid()), "time x\n");
    assert_eq!(move_in(&mut h, &[]), Err(ended::FAILED));
    assert!(b.said().contains("is damaged") && nothing_of(&b, "linux-janitor") && nothing_of(&b, "tux-crew"));
    // others could have changed it
    other_one(&b);
    std::fs::set_permissions(at(&b, OTHER, "plan"), std::fs::Permissions::from_mode(0o666)).unwrap();
    assert_eq!((move_in(&mut h, &[]), nothing_of(&b, "linux-janitor")), (Err(ended::FAILED), true));
    // of an account that had this number before
    other_one(&b);
    named(&b, "sam");
    b.said();
    assert_eq!(move_in(&mut h, &[]), Ok(()));
    assert!(b.said().contains("was \"alex\" and is \"sam\"") && nothing_of(&b, "linux-janitor") && nothing_of(&b, "tux-crew"));
    named(&b, "alex");
    // there is a new one already
    set(&mut h, &PLAN).unwrap();
    other_one(&b);
    assert_eq!(move_in(&mut h, &[]), Ok(()));
    assert!(nothing_of(&b, "linux-janitor") && is_on(&b, "tux-crew") && text_of(&b, NEW, "plan").contains("step tmp"));
}

#[test]
fn the_list_of_the_other_one() {
    for (plan, keep, wanted) in [
        ("keep yes\n", Some("%%\n"), ""), // damaged: the steps that delete do nothing
        ("keep yes\n", None, ""),
        ("", None, "-\n"), // without a list, nothing is protected
    ] {
        let b = bench();
        let [text, ..] = other_one(&b);
        b.pc.put(&format!("{OTHER}/{}/plan", uid()), text.replace("keep yes\n", plan));
        std::fs::remove_file(at(&b, OTHER, "keep")).unwrap();
        if let Some(keep) = keep {
            b.pc.put(&format!("{OTHER}/{}/keep", uid()), keep);
        }
        assert_eq!(move_in(&mut helper(&b), &[]), Ok(()));
        assert_eq!(text_of(&b, NEW, "keep"), wanted);
        assert!(text_of(&b, NEW, "plan").contains("keep yes\n") && at(&b, NEW, "keep-mark").exists() != wanted.is_empty());
    }
}

#[test]
fn a_new_schedule_takes_the_place_of_the_other_one() {
    let b = bench();
    let mut h = helper(&b);
    other_one(&b);
    assert_eq!(set(&mut h, &PLAN), Ok(()));
    assert!(is_on(&b, "tux-crew") && nothing_of(&b, "linux-janitor"));
    other_one(&b);
    assert_eq!(remove(&mut h, &[]), Ok(()));
    assert!(nothing_of(&b, "tux-crew") && nothing_of(&b, "linux-janitor"));
    other_one(&b);
    refuses(&b, "disable", "linux-janitor");
    b.said();
    assert_eq!(set(&mut h, &PLAN), Err(ended::FAILED));
    assert!(b.said().ends_with("so it goes on as it was.\n") && is_on(&b, "linux-janitor") && nothing_of(&b, "tux-crew"));
}

/// Started for one time only: neither the timer nor the button runs anything there, and no note stays for a later run.
#[test]
fn nothing_runs_in_the_system_that_was_kept() {
    let b = bench();
    let mut h = helper(&b);
    set(&mut h, &PLAN).unwrap();
    b.pc.put(&format!("{NEW}/{}/now", uid()), "");
    b.pc.put("/proc/self/mountinfo", "20 1 0:30 /root.before-20261226-013000 / rw - btrfs /dev/sda3 rw\n");
    b.said();
    scheduled_with(&mut h, uid(), &mut |_, step| panic!("{step} ran")).unwrap();
    assert!(b.said().contains("Nothing ran: this is the system that was kept") && !at(&b, NEW, "now").exists());
    assert_eq!(now(&mut h, &[]), Err(ended::HELD));
    assert!(b.said().contains("Nothing was started: ") && !at(&b, NEW, "now").exists());
}
