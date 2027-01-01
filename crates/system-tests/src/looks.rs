// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Everything that only looks, as an ordinary user, on whatever distribution this is. What it says is compared with the system's own tools.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::symlink;
use std::os::unix::process::CommandExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crew::checks::Check;
use crew::pc::Pc;
use crew::report::Report;
use crew::step::Fix;
use crew::system::{Pm, System, has_systemd};
use crew::{
    accounts, alerts, apps, bigfiles, capture, changes, checks, crashes, dashboard, firewall, fixes, hwinfo, loads, logs, notices, preview, privacy,
    profiles, services, sources, startup, tasks, tools, uninstall,
};

use crate::bench::{Bench, put, wait_for};
use crate::distro::{UID, USER, account, installed, own_file};

const HOME: &str = "/home/alex";
/// What starts the part that watches, as the app does it.
const APP: &str = "/home/alex/Tux_Crew.AppImage";
const WATCH: &str = "looks-watch";

/// As root: makes a user with something to find, and does the rest as this user.
pub fn run(b: &mut Bench) {
    account(USER, UID);
    own_file(UID, &format!("{HOME}/.bash_history"), "ls\n");
    own_file(UID, &format!("{HOME}/.cache/thumbnails/normal/a.png"), [7; 5000]);
    own_file(UID, &format!("{HOME}/.config/autostart/mine.desktop"), "[Desktop Entry]\nType=Application\nName=My Own\nExec=/usr/bin/env mine\n");
    own_file(UID, &format!("{HOME}/.ssh/authorized_keys"), "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExamplekeyExamplekeyExamplekeyExampleke alex@box\n");
    own_file(UID, &format!("{HOME}/big/one/large.iso"), vec![1; 3 << 20]);
    own_file(UID, &format!("{HOME}/big/one/small"), "x");
    own_file(UID, &format!("{HOME}/big/odd \n name/\u{202e}file"), vec![1; 1 << 20]);
    symlink("/usr", format!("{HOME}/big/link")).expect("a link");
    let program = std::env::current_exe().expect("this program");
    own_file(UID, APP, format!("#!/bin/sh\nexec {} {WATCH}\n", program.display()));
    b.sh(&["chmod", "755", APP]);

    let ended =
        Command::new(program).arg("looks-user").env("HOME", HOME).env("USER", USER).env("APPIMAGE", APP).current_dir(HOME).uid(UID).gid(UID).status();
    b.expect("everything as an ordinary user", ended.as_ref().is_ok_and(|s| s.success()), &ended);
}

/// The part that watches. The app starts it through its own file.
pub fn watch(b: &mut Bench) {
    alerts::watch(&b.pc);
}

/// What the waiting updates would change, one line for each package, so that it can be compared with what the update step does then.
pub fn updates(b: &mut Bench) {
    let system = System::detect(&b.pc);
    let Some(found) = look(b, "the waiting updates", 170.0, |pc| preview::look(pc, &system, "")) else { return };
    b.expect("they can be told", found.known && found.unclear == 0, (&found.reason, found.unclear));
    let line = |x: &preview::Package| {
        println!("{:?}\t{}\t{}\t{}\t{:?}\t{}\t{}", x.kind, x.name, x.old, x.new, x.size.unwrap_or(0), x.security, x.note);
    };
    found.packages.iter().chain(&found.held).for_each(line);
    println!("download {:?}, disk {:?}, stuck {:?}, notes {:?}", found.download, found.disk, found.stuck, found.notes);
}

/// One look: it must not panic, and be done in time. Gives back what it found.
/// The tools behind the pages, with the real package manager. The made-up package pcm-up is there as version 1, and its source has 2.
pub fn versions(b: &mut Bench) {
    let system = System::detect(&b.pc);
    let Some(looked) = look(b, "the tools behind the pages", 170.0, |pc| tools::look(pc, &system)) else { return };
    println!("{}\n{}", looked.summary(), looked.details(system.pm));
    let manager = [("DNF", "dnf"), ("APT", "apt-get"), ("Pacman", "pacman"), ("Zypper", "zypper")].iter().find(|(_, program)| b.pc.have(program));
    let own = manager.and_then(|(name, _)| looked.tools.iter().find(|tool| tool.name == *name));
    b.expect("the package manager itself is among them", own.is_some_and(|t| t.from == tools::From::System && t.newer.is_empty()), own);
    let same = |tool: &tools::Here| {
        let package = match (tool.name, system.pm) {
            ("systemd" | "zypper", _) => "systemd",
            _ => return true,
        };
        let asked = b.sh(&["sh", "-c", &format!("rpm -q --qf '%{{VERSION}}-%{{RELEASE}}' {package} 2>/dev/null || dpkg-query -W -f '${{Version}}' {package} 2>/dev/null || pacman -Q {package}")]);
        !tool.version.is_empty() && asked.contains(&tool.version)
    };
    let odd: Vec<_> = looked.tools.iter().filter(|tool| tool.version.is_empty() || !same(tool)).collect();
    b.expect("each has its version", odd.is_empty(), &odd);
    match tools::newer(&b.pc, system.pm) {
        Some((all, _)) => b.expect("the new version of a package is found", all.get("pcm-up").is_some_and(|v| v.starts_with('2')), &all),
        None => b.expect("only pacman may not know", system.pm == Pm::Pacman && !b.pc.have("checkupdates"), &looked.notes),
    }
}

fn look<T>(b: &mut Bench, what: &str, seconds: f64, how: impl FnOnce(&Pc) -> T) -> Option<T> {
    let (pc, begun) = (b.pc.clone(), Instant::now());
    let done = catch_unwind(AssertUnwindSafe(|| how(&pc)));
    let took = begun.elapsed().as_secs_f64();
    println!("---- {what}: {took:.1} s");
    b.expect(&format!("{what}: no panic"), done.is_ok(), "see above");
    b.expect(&format!("{what}: done within {seconds} seconds"), took <= seconds, took);
    done.ok()
}

fn short(text: &str) -> String {
    text.chars().take(110).collect::<String>().replace('\n', " / ")
}

fn ids(fixes: &[Fix]) -> Vec<&str> {
    fixes.iter().map(|f| f.id.as_str()).collect()
}

fn all(pc: &Pc, system: &System, checks: Vec<(String, Check)>) -> Vec<Report> {
    let mut found = vec![];
    for (name, check) in checks {
        let begun = Instant::now();
        match check(pc, system) {
            Some(r) => {
                println!("  {} [{}] {}: {} ({:.1} s)", name, r.status.word(), r.title, short(&r.summary), begun.elapsed().as_secs_f64());
                found.push(r);
            }
            None => println!("  {name}: makes no sense here"),
        }
    }
    found
}

pub fn as_user(b: &mut Bench) {
    let system = System::detect(&b.pc);
    println!("{system:?}");
    let pretty = b.sh(&["sh", "-c", ". /etc/os-release; echo \"$PRETTY_NAME\""]);
    b.expect("the name of the distribution", system.name == pretty, (&system.name, &pretty));
    let tool = [("dnf", Pm::Dnf), ("zypper", Pm::Zypper), ("apt-get", Pm::Apt), ("pacman", Pm::Pacman)];
    let there: Vec<Pm> = tool.iter().filter(|(name, _)| Path::new("/usr/bin").join(name).exists()).map(|(_, pm)| *pm).collect();
    b.expect("the package manager", there.first().copied().unwrap_or(Pm::None) == system.pm, (&there, system.pm));
    let packages = installed(b, system.pm);
    println!("{} packages", packages.len());
    b.expect("there are packages", packages.len() > 50 || system.pm == Pm::None, packages.len());

    // a look for changes comes first, so that the one of the check-up compares
    look(b, "what changed, for the first time", 60.0, |pc| changes::check(pc, &system));
    let mut list = checks::checks();
    list.push(("Changes".into(), |pc, system| Some(changes::check(pc, system))));
    let found = look(b, "check-up", 150.0, |pc| all(pc, &system, list)).unwrap_or_default();
    b.expect("check-up: reports", found.len() >= 5, found.len());
    b.expect("check-up: names the distribution", found.iter().any(|r| r.summary.contains(&pretty) || r.details.contains(&pretty)), found.first());
    let shot = changes::packages(&b.pc, system.pm).map(|all| all.into_keys().collect::<BTreeSet<_>>()).unwrap_or_default();
    b.expect("check-up: knows the installed packages", shot == packages, shot.symmetric_difference(&packages).take(9).collect::<Vec<_>>());

    if let Some((fixes, reasons)) = look(b, "offered fixes", 30.0, |pc| fixes::available_fixes(pc, &system, &found)) {
        println!("  {:?}, with a reason: {reasons:?}", ids(&fixes));
        let lost: Vec<_> = reasons.iter().filter(|id| !fixes.iter().any(|f| f.id == **id)).collect();
        b.expect("offered fixes: those with a reason are there", lost.is_empty(), lost);
        b.expect("offered fixes: updates, if it has a package manager", ids(&fixes).contains(&"upgrade") == (system.pm != Pm::None), ids(&fixes));
    }
    if let Some(fixes) = look(b, "repairs", 30.0, |pc| fixes::recovery_fixes(pc, &system)) {
        println!("  {:?}", ids(&fixes));
        // without systemd and a kernel of its own there is nothing to restart or rebuild
        b.expect("repairs: at least one, with systemd", !fixes.is_empty() || !has_systemd(&b.pc), ids(&fixes));
    }
    if let Some(found) = look(b, "security", 90.0, |pc| {
        dashboard::checks(dashboard::Pace::Slow).into_iter().flat_map(|look| (look.run)(pc, &system)).collect::<Vec<_>>()
    }) {
        found.iter().for_each(|r| println!("  [{}] {}: {}", r.status.word(), r.title, short(&r.summary)));
        b.expect("security: results", found.len() >= 4, found.len());
    }
    if let Some(found) = look(b, "privacy", 60.0, |pc| privacy::available(pc, &system, &mut |_| ())) {
        b.expect("privacy: readable", found.is_ok(), "the never-touch list can't be read");
        let found = found.unwrap_or_default();
        println!("  {:?}", ids(&found));
        b.expect("privacy: finds the history of the terminal", ids(&found).iter().any(|id| id.contains("history")), ids(&found));
        b.expect("privacy: the caches of the system", ids(&found).contains(&"var-cache"), ids(&found));
    }
    if let Some((found, words)) = look(b, "crashes", 60.0, crashes::find) {
        println!("  {} programs. {}", found.len(), short(&words));
        b.expect("crashes: none here, and it says how it knows", found.is_empty() && !words.is_empty(), (&found, &words));
    }

    system_info(b, &system, &pretty, packages.len());
    running(b);
    watching(b);

    if let Some((uses, sure)) = look(b, "camera and microphone", 20.0, capture::look) {
        b.expect("camera and microphone: nothing uses them", uses.is_empty(), &uses);
        let (names, kept) = capture::recorders(&b.pc);
        println!("  {}, {}", if sure { "asked" } else { "nobody to ask" }, if kept { "a list of the sound system" } else { "no such list" });
        b.expect("camera and microphone: no recorders and no answers", names.is_empty() && capture::answers(&b.pc).is_empty(), &names);
    }
    if let Some(fixes) = look(b, "profiles", 30.0, |pc| profiles::possible(pc, &system, &BTreeSet::new())) {
        let fixes = fixes.unwrap_or_default();
        println!("  {} steps can be kept", fixes.len());
        b.expect(
            "profiles: steps can be kept, but not the one for a passing reason",
            !fixes.is_empty() && !ids(&fixes).contains(&"session-failed"),
            ids(&fixes),
        );
        let twice = ids(&fixes).len() - ids(&fixes).into_iter().collect::<BTreeSet<_>>().len();
        b.expect("profiles: none twice", twice == 0, ids(&fixes));
    }
    pages(b, &system, &packages);
    biggest(b);
}

fn system_info(b: &mut Bench, system: &System, pretty: &str, packages: usize) {
    let mut said = vec![];
    let Some(pages) = look(b, "system info", 60.0, |pc| hwinfo::collect(pc, system, &[], None, &mut |name| said.push(name.to_string()))) else {
        return;
    };
    println!("  {}", pages.iter().map(|p| p.title.as_str()).collect::<Vec<_>>().join(", "));
    let first = |p: &hwinfo::Page| p.sections.first().and_then(|s| s.rows.first()).map(|r| r.value.clone());
    let broken: Vec<_> = pages.iter().filter(|p| p.title == "Couldn't be read").map(|p| (p.group.clone(), first(p))).collect();
    b.expect("system info: every page could be read", broken.is_empty() && !pages.is_empty(), &broken);
    let value = |name: &str| pages.iter().flat_map(|p| &p.sections).filter_map(|s| s.value(name)).map(String::from).collect::<Vec<_>>();
    let kernel = b.sh(&["uname", "-r"]);
    b.expect("system info: the kernel", pages.iter().flat_map(|p| &p.sections).flat_map(|s| &s.rows).any(|r| r.value.contains(&kernel)), &kernel);
    b.expect("system info: the distribution", pages.iter().flat_map(|p| &p.sections).flat_map(|s| &s.rows).any(|r| r.value.contains(pretty)), pretty);
    let counted = value("Packages");
    if system.pm != Pm::None {
        // some count a package once for each version or architecture
        let near = |n: usize| n >= packages && n <= packages + 20;
        b.expect(
            "system info: how many packages",
            counted.iter().any(|v| v.replace([',', '.', ' '], "").parse().is_ok_and(near)),
            (&counted, packages),
        );
    }
    if let Some((one, two)) = look(b, "sensors", 20.0, |pc| {
        let mut sensors = hwinfo::Sensors::default();
        let one = sensors.read(pc, None).len();
        let two = sensors.read(pc, None).len();
        sensors.close();
        (one, two)
    }) {
        println!("  {one}, then {two}");
        b.expect("sensors: at least the processor, from the second time on", two > 0 && two >= one, (one, two));
    }
}

fn running(b: &mut Bench) {
    let me = b.pc.uid;
    // on a whole machine, the kernel's own threads are there too. The page leaves them out, and none of them has a program
    let is_program = |p: &PathBuf| {
        let number = p.file_name().is_some_and(|n| n.as_encoded_bytes()[0].is_ascii_digit());
        number && !fs::read(p.join("cmdline")).unwrap_or_default().is_empty()
    };
    let there = |pc: &Pc| pc.list("/proc").iter().filter(|p| is_program(p)).count();
    look(b, "tasks and loads", 40.0, |pc| {
        let (mut reader, mut names, mut meter, mut library) =
            (tasks::Reader::default(), tasks::Names::default(), loads::Meter::default(), loads::Library::default());
        reader.read(pc);
        meter.read(pc, &mut [], "", None);
        names.refresh(pc);
        std::thread::sleep(Duration::from_millis(500));
        let mut found = reader.read(pc);
        let parts = meter.read(pc, &mut found, "", None);
        // without a systemd that clears them away, those that have ended stay in a throwaway system, such as the gpg of zypper
        let count = found.iter().filter(|t| is_program(&PathBuf::from(format!("/proc/{}", t.pid)))).count();
        let mut pids: Vec<i32> = found.iter().map(|t| t.pid).collect();
        let groups = tasks::arrange(found, &names, me);
        let mut again: Vec<i32> = groups.iter().flat_map(|g| &g.tasks).map(|t| t.pid).collect();
        pids.sort_unstable();
        again.sort_unstable();
        let facts: Vec<usize> = parts.iter().map(|p| library.about(pc, &p.key).rows.len()).collect();
        meter.close();
        let tiles = loads::tiles(&parts).len();
        (count, there(pc), pids == again, groups.len(), parts, tiles, facts)
    })
    .into_iter()
    .for_each(|(count, there, same, groups, parts, tiles, facts)| {
        let keys: Vec<&str> = parts.iter().map(|p| p.key.as_str()).collect();
        println!("  {count} processes in {groups} lines, {keys:?}, {tiles} graphs, facts {facts:?}");
        b.expect("tasks: every process is there", count > 0 && count.abs_diff(there) <= 3, (count, there));
        b.expect("tasks: each in one line", same && groups > 0, groups);
        b.expect("loads: processor and memory", keys.contains(&"cpu") && keys.contains(&"memory") && tiles >= 2, &keys);
        b.expect("loads: facts about them", facts.iter().any(|n| *n > 0), &facts);
        let total = b.pc.read("/proc/meminfo").and_then(|t| t.split_whitespace().nth(1)?.parse::<f64>().ok()).unwrap_or(0.0) * 1024.0;
        let full = parts.iter().find(|p| p.key == "memory").and_then(|p| p.graphs.first()).map_or(0.0, |g| g.full);
        b.expect("loads: as much memory as there is", (full - total).abs() < total * 0.01 || full == 100.0, (full, total));
    });
}

/// The alerts, for as long as one round takes, started and ended as the app does it.
fn watching(b: &mut Bench) {
    look(b, "what alerts can watch", 30.0, |pc| (alerts::health_sources(pc).len(), alerts::temperatures(pc).len(), alerts::why_not(pc)))
        .into_iter()
        .for_each(|(drives, warm, why)| {
            println!("  {drives} drives, {warm} temperatures");
            b.expect("alerts: can be turned on", why.is_none(), &why);
        });
    let config = alerts::Config { full: true, failing: true, hot: true, devices: true, ..alerts::Config::off(&b.pc) };
    let saved = alerts::save(&b.pc, &config, true);
    b.expect("alerts: turned on", saved.is_ok() && alerts::load(&b.pc) == config && alerts::entry_file(&b.pc).exists(), &saved);
    let pc = b.pc.clone();
    let works = wait_for(15, || alerts::running(&pc).is_some());
    std::thread::sleep(Duration::from_secs(3));
    b.expect("alerts: one goes on after a whole round", works && alerts::running(&pc).is_some(), alerts::running(&pc));
    let off = alerts::save(&b.pc, &alerts::Config::off(&b.pc), true);
    let ends = wait_for(10, || alerts::running(&pc).is_none());
    b.expect("alerts: turned off, nothing is left of it", off.is_ok() && ends && !alerts::entry_file(&b.pc).exists(), &off);
    b.expect("a notice without a desktop: says that it couldn't", !notices::send(&b.pc, "Title", "Text", None, false), "");
}

/// The pages of the system's own tools.
fn pages(b: &mut Bench, system: &System, packages: &BTreeSet<String>) {
    if let Some((starts, counts)) = look(b, "logs", 60.0, |pc| {
        (logs::starts(pc), logs::Source::ALL.map(|source| logs::read(pc, 0, logs::EVERYTHING, source).map(|all| all.len())))
    }) {
        println!("  {} starts, {counts:?} lines", starts.len());
        b.expect("logs: this start is in the list", starts.first().is_some_and(|s| s.number == 0), &starts);
    }
    if let Some(list) = look(b, "services", 40.0, |pc| services::Reader::default().read(pc)) {
        println!("  {:?}", list.as_ref().map(Vec::len));
        b.expect("services: says why there is no list without systemd", list.is_err() == !has_systemd(&b.pc), list.as_ref().err());
        b.expect("services: with words", list.as_ref().err().is_none_or(|why| !why.trim().is_empty()), "");
    }
    if let Some((times, mine, own)) =
        look(b, "startup", 40.0, |pc| (startup::times(pc), startup::entries(pc), startup::services(pc, &BTreeSet::new())))
    {
        println!("  {:?}, {} entries, {} services", times.as_ref().map(|t| t.total()), mine.len(), own.len());
        b.expect("startup: no times without systemd", times.is_err() == !has_systemd(&b.pc), &times);
        b.expect("startup: the user's own program", mine.iter().any(|e| e.name == "My Own" && e.on && !e.part), &mine);
        let files = fs::read_dir("/etc/xdg/autostart")
            .map_or(0, |all| all.flatten().filter(|f| f.path().extension().is_some_and(|x| x == "desktop")).count());
        b.expect("startup: not more than there are files", mine.len() <= files + 1, (mine.len(), files));
    }
    if let Some(found) = look(b, "accounts", 70.0, |pc| accounts::read(pc, None)) {
        println!(
            "  {:?}, admins {:?}, {} groups, {} keys",
            found.people.iter().map(|p| &p.name).collect::<Vec<_>>(),
            found.admins,
            found.groups.len(),
            found.keys.len()
        );
        let people = b.sh(&["sh", "-c", "getent passwd | awk -F: '($3 >= 1000 && $3 < 60000) {print $1}' | sort | paste -sd ' '"]);
        let mut names: Vec<&str> = found.people.iter().map(|p| p.name.as_str()).filter(|n| *n != "root").collect();
        names.sort_unstable();
        b.expect("accounts: the people of this PC", names.join(" ") == people, (&names, &people));
        b.expect("accounts: the user's own key, and no secrets", found.keys.len() == 1 && found.rules.is_none(), &found.keys);
    }
    if let Some(found) = look(b, "firewall", 30.0, firewall::outside) {
        println!("  {:?}", found.as_ref().map(|l| (&l.kind, l.on)));
        b.expect("firewall: none is on in here", found.as_ref().map_or_else(|why| !why.is_empty(), |l| !l.on), &found);
    }
    if let Some(found) = look(b, "software sources", 70.0, |pc| sources::read(pc, system.pm)) {
        println!("  {:?}", found.iter().map(|s| format!("{}{}", s.id, if s.on { "" } else { " (off)" })).collect::<Vec<_>>());
        let cmd: &[&str] = match system.pm {
            Pm::Dnf => &["sh", "-c", "dnf -q repolist --enabled | tail -n +2 | awk '{print $1}'"],
            Pm::Zypper => &["sh", "-c", "zypper -q lr -E | awk -F' *[|] *' 'NR>2 && NF>3 {print $2}'"],
            Pm::Pacman => &["pacman-conf", "--repo-list"],
            Pm::Apt | Pm::None => &["true"],
        };
        let known: BTreeSet<String> = b.sh(cmd).lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
        let ours: BTreeSet<String> = found.iter().filter(|s| s.on && s.tool.word() != "flatpak").map(|s| s.id.clone()).collect();
        if system.pm == Pm::Apt {
            b.expect("software sources: some, and all signed", !ours.is_empty() && found.iter().all(|s| s.checked), &found);
        } else {
            b.expect("software sources: as the package manager says", ours == known, (&ours, &known));
        }
        b.expect("software sources: they are the distribution's own", found.iter().filter(|s| s.on).all(|s| s.ours), found.iter().find(|s| !s.ours));
    }
    if let Some(found) = look(b, "apps to uninstall", 60.0, |pc| uninstall::items(pc, system)) {
        println!("  {:?}", found.iter().map(|i| i.key.as_str()).take(12).collect::<Vec<_>>());
        let odd: Vec<_> = found.iter().filter(|i| i.kind == apps::Kind::Package && !packages.contains(&i.key)).map(|i| &i.key).collect();
        b.expect("apps to uninstall: only packages that are installed", odd.is_empty(), &odd);
        let there: Vec<_> = found.iter().filter(|i| uninstall::why_there(&b.pc, i, system.pm).is_none()).map(|i| &i.key).collect();
        b.expect("apps to uninstall: and none counts as gone", there.is_empty(), &there);
    }
    let owner = look(b, "which package a program belongs to", 20.0, |pc| apps::package_of(pc, Path::new("/usr/bin/bash"), system.pm)).flatten();
    b.expect("bash belongs to its package", system.pm == Pm::None || owner.as_deref() == Some("bash"), &owner);
    let every = apps::every_package(&b.pc, system.pm);
    b.expect("the list of every package", every.is_superset(packages), packages.difference(&every).take(9).collect::<Vec<_>>());
}

fn biggest(b: &mut Bench) {
    let folder = format!("{HOME}/big");
    let Some(found) = look(b, "big files", 20.0, |pc| bigfiles::look(pc, Path::new(&folder), &mut |_, _, _| (), &|| false, Duration::from_millis(1)))
    else {
        return;
    };
    let Some(found) = found else { return b.expect("big files: an answer", false, "none") };
    println!("  {} files, {} bytes, the biggest {:?}", found.count, found.top.size, found.files.first().map(bigfiles::Entry::name));
    let used: u64 = b.sh(&["sh", "-c", &format!("du -s -B1 '{folder}' | cut -f1")]).parse().unwrap_or(0);
    b.expect("big files: the biggest comes first", found.files.first().is_some_and(|f| f.name() == "large.iso"), &found.files);
    b.expect("big files: all of them, and no link followed", (3..=4).contains(&found.count), found.count);
    b.expect("big files: as much as du says", found.top.size.abs_diff(used) < 64 << 10, (found.top.size, used));
    b.expect("big files: odd names can be shown", found.files.iter().all(|f| !f.name().contains(['\n', '\u{202e}'])), &found.files);
    let stopped = bigfiles::look(&b.pc, Path::new("/usr"), &mut |_, _, _| (), &|| true, Duration::from_secs(1));
    b.expect("big files: can be stopped", stopped.is_none(), "");
    put(Path::new(&format!("{HOME}/done")), "", 0o644);
}
