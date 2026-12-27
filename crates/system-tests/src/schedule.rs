// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The admin part of scheduled runs: what is refused, setting it up, its limits, running, shutting down, refreshing and removing. Needs systemd and
//! apt, and root: it looks into files that only root can read, and changes them.

use std::fs;
use std::os::unix::fs::{MetadataExt, chown, symlink};
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

use crew::admin::Admin;
use crew::pc::Pc;
use crew::schedule;

use crate::bench::{Bench, put, wait_for};
use crate::booted::{Place, UID, UNITS, about, keep_folders, steps, text};
use crate::session::SLOW_PACKAGE;

const HERE: Place = Place("tux-crew");
const PLAN: &str = "schedule-set 03:30 2 15 tmp=daily clean=weekly smart=monthly unneeded=weekly";
const MISSING: i32 = 3;

pub fn run(b: &mut Bench) {
    refused(b);
    set_up(b);
    who_can_write(b);
    first_run(b);
    never_touch(b);
    what_is_due(b);
    changed_plans(b);
    shutdown(b);
    refresh_and_remove(b);
    without_programs(b);
}

fn mode(path: impl AsRef<Path>) -> u32 {
    path.as_ref().symlink_metadata().map_or(0, |m| m.mode() & 0o7777)
}

fn refused(b: &mut Bench) {
    for bad in [
        "",
        "12:00 1 1",
        "25:00 1 1 clean=daily",
        "12:60 1 1 clean=daily",
        "12:00 8 1 clean=daily",
        "12:00 1 29 clean=daily",
        "12:00 1 1 clean=hourly",
        "12:00 1 1 nvidia=daily",
        "12:00 1 1 network=daily",
        "12:00 1 1 clean=daily clean=weekly",
        "12:00 1 1 ../../x=daily",
        "12:00 1 1 $(touch${IFS}/tmp/owned)=daily",
        "12:00 1 1 clean=daily;reboot",
        "12:00 1 1 kernels",
        "* 1 1 clean=daily",
    ] {
        let said = b.ask(&format!("schedule-set {bad}"));
        b.expect(&format!("refused: {bad:?}"), said.0 == 2 && HERE.left().is_empty(), &said);
    }
    b.expect("nothing ran by accident", !Path::new("/tmp/owned").exists(), "");
    b.helper.close();
    let usual = b.pc.clone();
    for uid in ["0", "", "x", "1000/../0", "01000"] {
        b.pc = usual.clone().with_env("AS", uid);
        let said = b.ask("schedule-set 12:00 1 1 clean=daily");
        b.expect(&format!("refused for the user {uid:?}"), said.0 == 1 && !HERE.folder().parent().is_some_and(Path::exists), &said);
        b.helper.close();
    }
    let nobody = tempfile::tempdir().expect("a folder");
    put(&nobody.path().join("pkexec"), "#!/bin/sh\nunset PKEXEC_UID; exec \"$@\"\n", 0o755);
    b.pc = usual.clone().with_env("PATH", format!("{}:{}", nobody.path().display(), usual.env("PATH").unwrap_or_default()));
    let said = b.ask("schedule-set 12:00 1 1 clean=daily");
    b.expect("refused when nobody says who asked", said.0 == 1 && HERE.left().is_empty(), &said);
    b.helper.close();
    b.pc = usual;
}

fn set_up(b: &mut Bench) {
    let said = b.ask(PLAN);
    b.expect("a schedule is accepted", said.0 == 0, &said);
    let state = b.state(&HERE.timer());
    b.expect("the timer is on", state == ("active".into(), "enabled".into()), &state);
    let timer = text(Path::new(UNITS).join(HERE.timer()));
    let calendar: Vec<&str> = timer.lines().filter_map(|line| line.strip_prefix("OnCalendar=")).collect();
    b.expect("it has the three times", calendar == ["*-*-* 03:30:00", "Tue *-*-* 03:30:00", "*-*-15 03:30:00"], &calendar);
    let units = [HERE.service(), HERE.timer()].map(|unit| format!("{UNITS}/{unit}"));
    let check = b.pc.ask(30.0, &[], ["systemd-analyze", "verify", &units[0], &units[1]]);
    b.expect("systemd finds no mistakes", check.code == 0 && !check.errors.contains("tux-crew"), &check.errors);
    let state = b.state(&HERE.service());
    b.expect("nothing runs yet", state.0 == "inactive" && HERE.results().is_empty(), &state);
}

fn is_this_helper() -> bool {
    let helper = fs::read(std::env::var("HELPER").unwrap_or_default()).unwrap_or_default();
    !helper.is_empty() && fs::read(HERE.file("helper")).is_ok_and(|copy| copy == helper)
}

fn who_can_write(b: &mut Bench) {
    b.expect("root's copy is this helper, byte by byte", is_this_helper(), "");
    b.expect("and a program", mode(HERE.file("helper")) == 0o755, mode(HERE.file("helper")));

    let mut all = b.sh(&["find", "/var/lib/tux-crew"]);
    all.push_str(&format!("\n{UNITS}/{}\n{UNITS}/{}", HERE.service(), HERE.timer()));
    let open = |path: &&str| {
        let Ok(about) = Path::new(path).symlink_metadata() else { return true };
        about.uid() != 0 && !path.ends_with("/keep-mark") || about.mode() & 0o022 != 0
    };
    let open: Vec<&str> = all.lines().filter(open).collect();
    b.expect("only root can change any of it", all.lines().count() > 8 && open.is_empty(), &open);
    let mark = HERE.file("keep-mark").symlink_metadata().map(|m| (m.uid(), m.mode() & 0o7777)).unwrap_or_default();
    b.expect("the user can read the mark of the never-touch list, others can't", mark == (UID, 0o400), mark);
    b.expect("the list itself is root's alone", mode(HERE.file("keep")) == 0o600, mode(HERE.file("keep")));

    let (room, service, timer) = (HERE.folder().display().to_string(), HERE.service(), HERE.timer());
    for attempt in [
        format!("echo x >>{room}/helper"),
        format!("echo x >>{room}/plan"),
        format!("rm -f {room}/plan"),
        format!("mv {room} /tmp/x"),
        format!("touch {room}/now"),
        format!("touch {room}/results/1"),
        format!("cat {room}/keep"),
        format!("echo x >>{UNITS}/{service}"),
        format!("systemctl --no-ask-password start {service}"),
        format!("systemctl --no-ask-password stop {timer}"),
        format!("{room}/helper scheduled {UID}"),
    ] {
        let (code, out) = b.pc.run(["runuser", "-u", "jt", "--", "sh", "-c", &attempt]);
        b.expect(&format!("the user can't: {attempt}"), code != 0, out);
    }
    let service = text(Path::new(UNITS).join(HERE.service()));
    let starts: Vec<&str> = service.lines().filter(|line| line.starts_with("Exec")).collect();
    b.expect("the service runs only that file", starts == [format!("ExecStart=/bin/sh -c 'exec {room}/helper scheduled {UID}'")], &starts);
}

fn first_run(b: &mut Bench) {
    fs::write("/var/tmp/old", vec![b'x'; 5000]).expect("a file");
    fs::write("/tmp/fresh", "x").expect("a file");
    let said = b.ask("schedule-now");
    b.expect("run now works", said.0 == 0 && HERE.one_more_than(0), &said);
    let result = HERE.last_result();
    b.expect("every step ran once, in the right order", steps(&result) == ["tmp", "unneeded", "clean", "smart"], &result);
    println!("{result}");
    let ends = |step| about(&result, step).lines().any(|line| line.starts_with("@= 0 "));
    b.expect("they worked", ["tmp", "unneeded", "clean"].into_iter().all(ends), &result);
    let about = HERE.results().first().and_then(|path| path.symlink_metadata().ok()).map(|m| (m.uid(), m.mode() & 0o7777));
    b.expect("only the user can read the result", about == Some((UID, 0o400)), about);
    b.expect("recent files stay", Path::new("/tmp/fresh").exists() && Path::new("/var/tmp/old").exists(), "");
    let names: Vec<String> = crew::pc::in_folder(&HERE.folder()).iter().filter_map(|p| Some(p.file_name()?.to_string_lossy().into_owned())).collect();
    let mut sorted = names.clone();
    sorted.sort();
    b.expect("nothing else is left", sorted == ["helper", "keep", "keep-mark", "last", "plan", "results"], &names);
    let log = b.sh(&["journalctl", "-q", "--no-pager", "-o", "cat", "-u", &HERE.service()]);
    b.expect("the system log names the steps", ["tmp", "unneeded", "clean", "smart"].iter().all(|step| log.lines().any(|l| l == *step)), log);
    let last = b.sh(&["find", "/run", "-maxdepth", "1", "-name", "tux-crew*"]);
    b.expect("and nothing in /run", last.is_empty(), last);
}

/// Runs all steps, also those that aren't due, and gives what they did.
fn run_all(b: &Bench) -> String {
    let before = HERE.results().len();
    sleep(Duration::from_millis(1100)); // the results are named after the second
    b.ask("schedule-now");
    HERE.one_more_than(before);
    HERE.last_result()
}

fn never_touch(b: &mut Bench) {
    let user = |b: &Bench| {
        let mut pc: Pc = b.pc.clone();
        pc.uid = UID; // but with root's home folder, where this test has its list
        pc
    };
    b.expect("the app sees that root has the list as it is", !schedule::old_keep(&user(b)), "");
    keep_folders(&b.pc, &["/var/cache/apt/archives"]);
    b.expect("and that it changed", schedule::old_keep(&user(b)), "");
    b.ask(PLAN);
    b.expect("until the schedule is saved again", !schedule::old_keep(&user(b)), "");
    fs::write("/var/cache/apt/archives/mine_1_all.deb", "x").expect("a file");
    let result = run_all(b);
    let clean = about(&result, "clean");
    b.expect("the scheduled step leaves it alone and says so", clean.contains("stays") && clean.contains("\n@= 14 "), clean);
    b.expect("really", Path::new("/var/cache/apt/archives/mine_1_all.deb").exists(), "");
    b.expect("the others run", about(&result, "tmp").contains("\n@= 0 "), &result);
    fs::remove_file(HERE.file("keep")).expect("the list");
    let result = run_all(b);
    let silent = |step: &&str| !about(&result, step).contains("can't be read");
    let silent: Vec<&str> = ["tmp", "clean", "unneeded"].into_iter().filter(|s| silent(s)).collect();
    b.expect("without its list, nothing is deleted", silent.is_empty(), (silent, &result));
    keep_folders(&b.pc, &[]);
    b.ask(PLAN);
}

/// As if the last runs were so many days ago.
fn pretend(b: &Bench, days: [i64; 3]) {
    let now = b.pc.now() as i64;
    let line = |(word, days): (&str, i64)| format!("{word} {}\n", now - days * 86400);
    let text: String = ["daily", "weekly", "monthly"].into_iter().zip(days).map(line).collect();
    fs::write(HERE.file("last"), text).expect("the times");
}

/// What the timer does. The steps that ran.
fn by_itself(b: &Bench) -> Vec<String> {
    let before = HERE.results().len();
    sleep(Duration::from_millis(1100));
    b.sh(&["systemctl", "start", &HERE.service()]);
    if HERE.results().len() > before { steps(&HERE.last_result()).into_iter().map(String::from).collect() } else { vec![] }
}

fn what_is_due(b: &mut Bench) {
    for old in HERE.results() {
        fs::remove_file(old).expect("a result"); // or the oldest would go with each new one, and nobody could count them
    }
    let cases: [([i64; 3], &[&str]); 5] = [
        ([0, 0, 0], &[]),
        ([2, 0, 0], &["tmp"]),
        ([2, 8, 0], &["tmp", "unneeded", "clean"]),
        ([0, 0, 32], &["smart"]),
        ([9, 9, 40], &["tmp", "unneeded", "clean", "smart"]),
    ];
    for (ago, wanted) in cases {
        pretend(b, ago);
        let got = by_itself(b);
        b.expect(&format!("last runs {ago:?} days ago: {wanted:?} is due"), got == wanted, &got);
        let again = by_itself(b);
        b.expect("and not a second time", again.is_empty(), &again);
    }
    pretend(b, [-400; 3]);
    let got = by_itself(b);
    b.expect("a clock that was wrong: nothing runs right away", got.is_empty(), &got);
    let last = text(HERE.file("last"));
    let now = b.pc.now();
    let fine = last.lines().count() == 3 && last.lines().all(|l| l.split(' ').nth(1).and_then(|n| n.parse::<f64>().ok()).is_some_and(|n| n <= now));
    b.expect("and it doesn't wait for that date", fine, last);
}

fn changed_plans(b: &mut Bench) {
    let plan = HERE.file("plan");
    let usual = text(&plan);
    fs::write(&plan, usual.clone() + "step nvidia daily\nstep $(touch /opt/owned) daily\nstep kernels;reboot daily\nstep network daily\n")
        .expect("the plan");
    pretend(b, [2, 0, 0]);
    let got = by_itself(b);
    b.expect("unknown steps are ignored, even in root's own plan", got == ["tmp"] && !Path::new("/opt/owned").exists(), &got);
    fs::write(&plan, usual).expect("the plan");
    for (what, spoil, heal) in [
        ("a plan that isn't root's", format!("chown {UID} {0}", plan.display()), format!("chown 0 {}", plan.display())),
        ("a plan that others can write to", format!("chmod 666 {}", plan.display()), format!("chmod 644 {}", plan.display())),
        ("a folder that others can write to", format!("chmod 777 {}", HERE.folder().display()), format!("chmod 755 {}", HERE.folder().display())),
    ] {
        b.root(&spoil);
        pretend(b, [2, 0, 0]);
        let got = by_itself(b);
        b.expect(&format!("{what} is not used"), got.is_empty(), &got);
        let log = b.sh(&["journalctl", "-q", "--no-pager", "-o", "cat", "-n", "8", "-u", &HERE.service()]);
        b.expect("and the system log says why", log.contains("Only root may be able to change it"), log);
        b.root(&heal);
    }
    b.root(&format!("systemctl reset-failed {}", HERE.service()));

    // the number of a deleted account belongs to somebody else now
    fs::write(&plan, text(&plan).replace("user jt\n", "user somebody\n")).expect("the plan");
    pretend(b, [2, 0, 0]);
    let got = by_itself(b);
    b.expect("a schedule of somebody else with this number runs nothing, and goes", got.is_empty() && HERE.left().is_empty(), (got, HERE.left()));
    let said = b.ask(PLAN);
    b.expect("a new one can be set up", said.0 == 0, said);
}

/// Puts a program that takes its time in the place of a real one, until it is asked to end.
fn slow(name: &str) {
    put(Path::new("/opt/slow"), "#!/bin/bash\ntrap 'exit 9' TERM\nfor i in $(seq 100); do sleep 0.2; done\n", 0o755);
    fs::rename(format!("/usr/bin/{name}"), format!("/usr/bin/{name}.real")).expect("the program");
    put(Path::new(&format!("/usr/bin/{name}")), format!("#!/bin/bash\nexec -a {name} bash /opt/slow \"$@\"\n"), 0o755);
}
fn quick_again(name: &str) {
    fs::rename(format!("/usr/bin/{name}.real"), format!("/usr/bin/{name}")).expect("the program");
}

fn shutdown(b: &mut Bench) {
    let at_work = |b: &Bench| b.sh(&["ps", "-eo", "args"]).contains("/opt/slow");
    for (plan, program, what) in [("upgrade=daily clean=daily", "apt-get", "a download"), ("verify=daily", "dpkg", "the check of installed files")] {
        let said = b.ask(&format!("schedule-set 03:30 2 15 {plan}"));
        b.expect(&format!("a schedule with {what}"), said.0 == 0, &said);
        slow(program);
        let before = HERE.results().len();
        b.ask("schedule-now");
        b.expect(&format!("{what} runs"), wait_for(20, || at_work(b)), "");
        sleep(Duration::from_secs(1));
        let begun = Instant::now();
        b.sh(&["systemctl", "stop", &HERE.service()]);
        let took = begun.elapsed();
        b.expect("a shutdown ends it quickly", took.as_secs() < 8 && !at_work(b), took);
        quick_again(program);
        let result = HERE.last_result();
        b.expect("and the result says so", HERE.results().len() > before && result.contains("\n@= 6 "), &result);
        if plan.contains("clean") {
            let clean = about(&result, "clean");
            b.expect("and that nothing new started", clean.starts_with("clean\n") && clean.trim_end().ends_with("@= 0 0 ended"), clean);
        }
    }

    // new: a removal may finish first
    b.root(SLOW_PACKAGE);
    b.root("apt-mark auto crew-slow");
    b.ask("schedule-set 03:30 2 15 unneeded=daily clean=daily");
    b.ask("schedule-now");
    b.expect("a removal runs", wait_for(30, || !b.sh(&["pgrep", "-f", "sleep 4.321"]).is_empty()), HERE.last_result());
    b.sh(&["systemctl", "stop", &HERE.service()]);
    let there = b.pc.run(["dpkg-query", "-W", "crew-slow"]).0 == 0;
    b.expect("a shutdown lets a removal finish", !there && b.sh(&["dpkg", "--audit"]).is_empty(), HERE.last_result());
    let result = HERE.last_result();
    b.expect("and the result says what went", about(&result, "unneeded").contains("@- crew-slow 1\n"), &result);
    b.expect("but nothing after it starts", about(&result, "clean").contains(" ended\n"), &result);
}

fn refresh_and_remove(b: &mut Bench) {
    fs::write(HERE.file("helper"), "old").expect("the copy");
    let plan = text(HERE.file("plan"));
    let said = b.ask("schedule-refresh");
    b.expect("refreshing replaces the program", said.0 == 0 && is_this_helper() && mode(HERE.file("helper")) == 0o755, &said);
    b.expect("and nothing else", text(HERE.file("plan")) == plan, "");
    let before = HERE.results();
    for n in 1..15 {
        put(&HERE.file("results").join(n.to_string()), "x", 0o400);
    }
    b.ask("schedule-set 03:30 2 15 clean=daily");
    b.ask("schedule-now");
    let ten = wait_for(60, || HERE.results().len() == 10);
    let now = HERE.results();
    b.expect("only ten results are kept, the newest", ten && !now.iter().any(|p| p.ends_with("1")) && before.iter().all(|p| now.contains(p)), &now);

    fs::write("/srv/precious", "x").expect("a file");
    symlink("/srv", HERE.file("results").join("link")).expect("a link");
    chown(HERE.file("results").join("2"), Some(UID), None).ok();
    let said = b.ask("schedule-remove");
    b.expect("removing removes everything", said.0 == 0 && HERE.left().is_empty(), (&said, HERE.left()));
    b.expect("but follows no link", Path::new("/srv/precious").exists(), "");
    let timers = b.sh(&["systemctl", "list-timers", "--all"]);
    b.expect("systemd has forgotten it", b.state(&HERE.timer()).0 == "inactive" && !timers.contains("tux-crew"), &timers);
    let said = b.ask("schedule-remove");
    b.expect("removing twice is fine", said.0 == 0, &said);
    let said = b.ask("schedule-refresh");
    b.expect("refreshing doesn't bring it back", said.0 == 0 && HERE.left().is_empty(), &said);
    let said = b.ask("schedule-now");
    b.expect("without a schedule, there is nothing to run now", said.0 == 1 && said.1.join(" ").contains("No admin steps are scheduled"), &said);
}

/// Root's part is a program, so it needs a folder that programs may be started from.
fn without_programs(b: &mut Bench) {
    let noexec = "mountpoint -q /var/lib || mount --bind /var/lib /var/lib; mount -o remount,bind,noexec /var/lib";
    b.root(noexec);
    let said = b.ask(PLAN);
    let why = said.1.join(" ");
    b.expect("without programs in /var/lib it says why", said.0 == MISSING && why.contains("noexec"), &said);
    b.expect("and leaves nothing", HERE.left().is_empty(), HERE.left());
    b.root("mount -o remount,bind,exec /var/lib");
    b.ask(PLAN);
    let plan = text(HERE.file("plan"));
    b.root(noexec);
    let said = b.ask("schedule-set 04:00 1 1 clean=daily");
    b.expect("one that is there already goes on as it was", said.0 == MISSING && text(HERE.file("plan")) == plan, &said);
    b.expect("with the program that it had", is_this_helper() && b.state(&HERE.timer()).0 == "active", "");
    b.root("mount -o remount,bind,exec /var/lib");
    let said = b.ask("schedule-remove");
    b.expect("and can be removed", said.0 == 0 && HERE.left().is_empty(), &said);
}
