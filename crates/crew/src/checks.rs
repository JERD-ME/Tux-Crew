// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The check-up: what each check looks at, and what it makes of it. Nothing may look fine because it couldn't be read.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::cleanup::quoted;
use crate::disks::{Disk, Full, disks, fullness};
use crate::files::{folder_size, room};
use crate::fixes::firmware_updates;
use crate::logs::sees_all;
use crate::packages::{package_database, pending_updates};
use crate::pc::{Pc, TOO_SLOW, in_folder};
use crate::report::Report;
use crate::services::{harmless, ours};
use crate::step::Mark;
use crate::system::{Pm, System, has_systemd, kernel};
use crate::tasks::unit_name;
use crate::text::{Version, clean_line, human};
use crate::words::some_of;
use crate::{backups, crashes, drivers, hwinfo, live, names, overview, power, preview, support, tools, tr, trim, trn};

/// None: it makes no sense on this PC.
pub type Check = fn(&Pc, &System) -> Option<Report>;

/// The checks of the check-up in their order, with what the window says meanwhile.
pub fn checks() -> Vec<(String, Check)> {
    let mut all = own_checks();
    all.extend(overview::checks());
    all
}

fn own_checks() -> Vec<(String, Check)> {
    vec![
        (tr!("System"), |pc, system| Some(check_system(pc, system))),
        (tr!("Disk space (measuring folders)"), |pc, system| Some(check_disk(pc, system))),
        (tr!("Background services"), |pc, _| check_services(pc)),
        (tr!("Errors and crashes"), |pc, _| check_logs(pc)),
        (tr!("Updates and packages (can take a minute)"), |pc, system| Some(check_packages(pc, system))),
        (tr!("Drivers"), drivers::check),
        (tr!("SSD trim"), |pc, _| trim::check(pc)),
        (tr!("Backups"), |pc, system| Some(backups::check(pc, system))),
        (tr!("Settings"), check_settings),
    ]
}

/// Counts names, and remembers which came first.
#[derive(Debug, Clone, Default)]
pub struct Tally {
    counts: Vec<(String, usize)>,
    places: HashMap<String, usize>,
}

impl Tally {
    pub fn add(&mut self, name: impl Into<String>) {
        let name = name.into();
        match self.places.get(&name) {
            Some(at) => self.counts[*at].1 += 1,
            None => {
                self.places.insert(name.clone(), self.counts.len());
                self.counts.push((name, 1));
            }
        }
    }

    /// In the order in which they came.
    pub fn all(&self) -> &[(String, usize)] {
        &self.counts
    }

    /// The most frequent ones first. Of two that are equal, the one that came first.
    pub fn most(&self, limit: usize) -> Vec<(&str, usize)> {
        let mut rows: Vec<(&str, usize)> = self.counts.iter().map(|(name, n)| (name.as_str(), *n)).collect();
        rows.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        rows.truncate(limit);
        rows
    }

    pub fn total(&self) -> usize {
        self.counts.iter().map(|(_, n)| n).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.counts.is_empty()
    }
}

// ---------- the system --------------------------------------------------------

/// Why the PC should be restarted.
fn restart_reason(pc: &Pc, system: &System, running: &str) -> Option<String> {
    static KINDS: LazyLock<Regex> = LazyLock::new(|| Regex::new("(-[a-z][a-z0-9]*)+$").expect("a fixed pattern"));
    let folder = ["/usr/lib/modules", "/lib/modules"].into_iter().find(|f| pc.path(f).is_dir()).unwrap_or("/lib/modules");
    let installed: Vec<String> = pc
        .list(folder)
        .iter()
        .filter(|d| d.join("modules.dep").exists())
        .filter_map(|d| Some(d.file_name()?.to_string_lossy().into_owned()))
        .filter(|name| name == running || !name.ends_with("+debug"))
        .collect();
    // the second one is openSUSE's
    if pc.exists("/run/reboot-required") || pc.exists("/run/reboot-needed") {
        return Some(tr!("Updates are waiting for a restart"));
    }
    if installed.is_empty() {
        return None;
    }
    if !installed.iter().any(|name| name == running) {
        return Some(tr!("The running kernel was replaced by an update: restart to use the new one"));
    }
    if !matches!(system.pm, Pm::Dnf | Pm::Apt | Pm::Zypper) {
        return None; // on Arch, two kernels side by side (linux and linux-lts) are normal
    }
    // 6.8.0-45-generic and 6.8.0-45-lowlatency are the same version
    let release = |name: &str| Version::of(&KINDS.replace(name, ""));
    // somebody who runs the long-term kernel does so on purpose
    let flavour = |name: &str| {
        // 6.12.0-55.el10.aarch64+64k has larger pages of memory
        if let Some((_, kind)) = name.rsplit_once('+').filter(|(start, _)| start.ends_with(".aarch64") || start.ends_with(".x86_64")) {
            return kind.to_string();
        }
        let last = name.rsplit_once('-').map_or("", |(_, last)| last);
        let is_word = last.starts_with(|c: char| c.is_ascii_lowercase()) && last.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        if is_word { last.to_string() } else { String::new() }
    };
    let newest = installed.iter().filter(|name| flavour(name) == flavour(running)).max_by_key(|name| release(name))?;
    (release(newest) > release(running)).then(|| tr!("A newer kernel ({newest}) is installed: restart to use it", newest))
}

pub fn check_system(pc: &Pc, system: &System) -> Report {
    let (running, up) = (kernel(pc), live::uptime(pc).max(0.0) as u64);
    let (days, hours, mins) = (up / 86400, up % 86400 / 3600, up % 3600 / 60);
    let uptime = if days > 0 { format!("{days} d {hours} h") } else { tr!("{hours} h {mins} min", hours, mins) };
    let load = pc.word("/proc/loadavg");
    let mut details = tr!(
        "{name}\nKernel {running}\nUp {uptime}\nLoad {names} on {cpu_count} cores",
        name = system.name,
        running,
        uptime,
        names = load.split_whitespace().take(3).collect::<Vec<_>>().join(" "),
        cpu_count = hwinfo::cpu_info(pc).1
    );
    if system.pm == Pm::None {
        details +=
            &tr!("\nThis system updates itself, or uses a package manager the app doesn't know. System updates and package cleanup are hidden.");
    }
    let report = match restart_reason(pc, system, &running) {
        Some(reason) => Report::new(tr!("System"), Mark::Warn, reason),
        None => Report::new(tr!("System"), Mark::Ok, tr!("{name}, up {uptime}", name = system.name, uptime)),
    }
    .details(details);
    support::judge(pc, report)
}

// ---------- the disks ---------------------------------------------------------

/// Where the package managers keep what they downloaded.
fn download_folders(pm: Pm) -> &'static [&'static str] {
    match pm {
        Pm::Apt => &["/var/cache/apt/archives"],
        Pm::Dnf => &["/var/cache/libdnf5", "/var/cache/dnf"],
        Pm::Pacman => &["/var/cache/pacman/pkg"],
        Pm::Zypper => &["/var/cache/zypp"],
        Pm::None => &[],
    }
}

/// How much the system log takes, from the answer of `journalctl --disk-usage`.
fn log_size(answer: &str) -> Option<u64> {
    let (_, rest) = answer.split_once("take up ")?;
    let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
    let power = "BKMGT".find(rest[end..].chars().next()?)?;
    Some((rest[..end].parse::<f64>().ok()? * 1024f64.powi(power as i32)) as u64)
}

pub fn check_disk(pc: &Pc, system: &System) -> Report {
    disk_space(pc, system, &disks(pc))
}

fn disk_space(pc: &Pc, system: &System, disks: &[Disk]) -> Report {
    let (mut lines, mut problems, mut suggest, mut hints) = (vec![], vec![], vec![], vec![]);
    let mut report = Report::new(tr!("Disk space"), Mark::Ok, "");
    for d in disks {
        let target = &d.target;
        let percent = (100.0 * (1.0 - d.free as f64 / d.total as f64)).round_ties_even() as i64;
        lines.push(tr!("{target}: {percent}% full, {size} free of {size2}", target, percent, size = human(d.free), size2 = human(d.total)));
        if target == "/boot" && percent >= 80 {
            report.facts.boot_full = true;
            problems.push(tr!("/boot is {percent}% full: kernel updates can fail", percent));
            match system.pm {
                Pm::Dnf => suggest.push("kernels"),
                // never ticked for you, because the list holds more than kernels
                Pm::Apt => hints.push(tr!("To make room on /boot: \"Remove packages nothing needs anymore\" also lists old kernels.")),
                _ => {}
            }
        } else if fullness(&Disk { files_free: 1.0, ..d.clone() }) != Full::Fine {
            problems.push(tr!("{target} is {percent}% full", target, percent));
        } else if fullness(d) != Full::Fine {
            problems.push(tr!("{target} has hardly any room for new files, because something made a very large number of small ones", target));
        }
    }
    if !problems.is_empty() && [names::ID, names::OTHER_ID].iter().any(|id| pc.exists(format!("/.{id}/.snapshots"))) {
        hints.push(tr!("Restore points of this app can hold a lot of space on the system disk. You can delete them on the page \"Fix something\"."));
    }
    if !hints.is_empty() {
        lines.extend([String::new(), hints.join("\n")]);
    }
    // where the system is one image, "/" is a small full one, and the disk is mounted below it
    let main = ["/", "/sysroot", "/var", "/var/home", "/home"].iter().find_map(|t| disks.iter().find(|d| d.target == *t));
    let free = main.map(|d| d.free).or_else(|| Some(room(&pc.path("/")).ok()?.free));

    let trash = pc.data_home().join("Trash");
    report.facts.trash = if in_folder(&trash.join("files")).is_empty() { 0 } else { folder_size(pc, &trash) };
    report.facts.downloads = download_folders(system.pm).iter().map(|folder| folder_size(pc, &pc.path(folder))).sum();
    lines.extend([
        String::new(),
        tr!("Space you could reclaim:"),
        tr!("  Trash: {size}", size = human(report.facts.trash)),
        tr!("  Your app caches (~/.cache): {size}", size = human(folder_size(pc, &pc.home.join(".cache")))),
    ]);
    if report.facts.downloads > 0 {
        lines.push(tr!("  Downloaded packages: {size}", size = human(report.facts.downloads)));
    }
    // it only counts what this account may read
    if pc.have("journalctl")
        && sees_all(pc)
        && let Some(size) = log_size(&pc.run(["journalctl", "--disk-usage"]).1)
    {
        report.facts.logs = size;
        lines.push(tr!("  System logs: {size}", size = human(size)));
    }
    report.unknown = free.is_none() && problems.is_empty();
    (report.status, report.summary) = match free {
        _ if !problems.is_empty() => (Mark::Warn, problems.join("; ")),
        Some(free) => (Mark::Ok, tr!("{size} free", size = human(free))),
        None => (Mark::Info, tr!("Not checked: the free space couldn't be read")),
    };
    report.details(lines.join("\n")).suggest(suggest).go("BIG FILES")
}

// ---------- services ----------------------------------------------------------

pub fn check_services(pc: &Pc) -> Option<Report> {
    /// What is left of an app that was started from the menu.
    static APP_LAUNCH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^app-.*@[0-9a-f]{32}\.service$").expect("a fixed pattern"));
    if !has_systemd(pc) {
        return None;
    }
    let title = tr!("Background services");
    let (mut failed, mut texts, mut usual, mut launches) = (vec![], vec![], vec![], Tally::default());
    let mut unread = String::new();
    let (mut listed, mut elsewhere) = (false, None);
    for mine in [false, true] {
        let cmd = ["systemctl", "--user", "--failed", "--no-legend", "--plain"];
        let (code, out) = pc.run(cmd.iter().filter(|word| mine || **word != "--user"));
        if code != 0 && !mine {
            return Some(Report::unknown(title, tr!("Not checked: systemd didn't answer")));
        }
        if code != 0 {
            unread = tr!("The services of your own session couldn't be checked.");
        }
        for row in out.lines() {
            let mut rest = row.trim_start();
            let mut parts = vec![];
            while parts.len() < 4 && !rest.is_empty() {
                let (part, more) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                parts.push(part);
                rest = more.trim_start();
            }
            let Some(unit) = parts.first() else { continue };
            let (name, about) = (unit_name(unit), rest);
            if mine && APP_LAUNCH.is_match(unit) {
                launches.add(name);
            } else if let Some(why) = harmless(pc, &name) {
                usual.push(format!("{name}: {why}"));
            } else {
                let whose = if mine { tr!("your session") } else { tr!("system") };
                let about = if about.is_empty() || about == name { String::new() } else { format!("  {about}") };
                texts.push(format!("{name} ({whose}){about}"));
                // that page has no mounts or timers, no service whose file is gone, and none that this app makes itself
                let on_the_page = unit.ends_with(".service") && parts.get(1) != Some(&"not-found") && !ours(unit);
                if !on_the_page && elsewhere.is_none() {
                    elsewhere = Some(format!("systemctl {}status {}", if mine { "--user " } else { "" }, quoted(unit)));
                }
                listed |= on_the_page;
                failed.push(name);
            }
        }
    }
    if failed.is_empty() && launches.is_empty() && usual.is_empty() {
        let where_ = if unread.is_empty() { String::new() } else { tr!(" in the system") };
        return Some(Report::new(title, Mark::Ok, tr!("None have failed") + &where_).details(unread));
    }

    let harmless_ones = usual.len() + launches.total();
    let section = |title: String, rows: Vec<String>| rows.iter().fold(title, |text, row| text + "\n  " + row);
    let mut blocks = vec![];
    if !failed.is_empty() {
        let mut block = section(tr!("Failed:"), texts);
        if listed {
            block += &tr!("\nThe Task Manager page shows why, under Services, and can start them again.");
        }
        if let Some(command) = elsewhere {
            block += &format!("\n{}", tr!("What isn't on that page says why in a terminal, with commands like this one: {command}", command));
        }
        blocks.push(block);
    }
    if !usual.is_empty() {
        blocks.push(section(tr!("Startup items that failed, usually harmless:"), usual));
    }
    if !launches.is_empty() {
        let row = |(name, n): &(String, usize)| if *n > 1 { name.clone() + &tr!(" ({n} times)", n) } else { name.clone() };
        blocks.push(section(
            tr!("Apps or scripts you started that ended with an error. These are only old marks, nothing is running:"),
            launches.all().iter().map(row).collect(),
        ));
    }
    if !unread.is_empty() {
        blocks.push(unread);
    }
    let report = if failed.is_empty() {
        let text = trn!("None have failed. {n} harmless mark in Details", "None have failed. {n} harmless marks in Details", harmless_ones);
        Report::new(title, Mark::Ok, text)
    } else {
        Report::new(title, Mark::Warn, tr!("{n} failed: {shown}", n = failed.len(), shown = some_of(&failed, 3)))
    };
    let report = report.details(blocks.join("\n\n")).suggest((!launches.is_empty()).then_some("session-failed"));
    Some(report.go_view("TASK MANAGER", 1, tr!("Services")))
}

// ---------- the system log ----------------------------------------------------

/// How often each message is in the log, by its first line. The record of one crash alone can have a hundred.
pub fn messages(out: &str) -> Tally {
    let first_line = |line: &str| {
        let row: Value = serde_json::from_str(line).ok()?;
        let text = match row.get("MESSAGE")? {
            Value::String(text) => text.clone(),
            // not all of it is text
            Value::Array(bytes) => {
                let bytes: Option<Vec<u8>> = bytes.iter().map(|b| u8::try_from(b.as_u64()?).ok()).collect();
                String::from_utf8_lossy(&bytes?).into_owned()
            }
            _ => return None,
        };
        let first = text.trim().split(['\n', '\r']).next().filter(|first| !first.is_empty())?;
        Some(clean_line(first).chars().take(150).collect::<String>())
    };
    let mut found = Tally::default();
    out.lines().filter_map(first_line).for_each(|text| found.add(text));
    found
}

/// Lines of the log. Something broken can write millions a day.
pub const NEWEST: [&str; 2] = ["-n", "20000"];

pub fn check_logs(pc: &Pc) -> Option<Report> {
    if !pc.have("journalctl") {
        return None;
    }
    let (mut lines, mut silent) = (vec![], false);
    let mut ask = |cmd: &[&str]| {
        let (code, out) = pc.run(cmd);
        let nothing = code == TOO_SLOW || code != 0 && out.trim().is_empty();
        silent |= nothing;
        (!nothing).then_some(out)
    };
    let mut top = |title: String, which: &[&str]| {
        let more = ["-o", "json", "--output-fields=MESSAGE", "--all", "--no-pager"];
        let said = ask(&[&["journalctl"], which, &["-b"], &NEWEST, &more].concat());
        let found = messages(said.as_deref().unwrap_or_default());
        lines.push(title);
        lines.extend(found.most(15).into_iter().map(|(text, n)| format!("  {n} x  {text}")));
        if found.is_empty() {
            lines.push(if said.is_some() { tr!("  None") } else { tr!("  Not known") });
        }
        lines.push(String::new());
        found.total()
    };
    let errors = top(tr!("Errors since the PC started, most frequent first:"), &["-p", "3"]);
    let kernel = top(tr!("Kernel errors:"), &["-k", "-p", "3"]);
    let mut crashes = Tally::default();
    let records = crashes::records(pc, 7, false);
    silent |= records.slow;
    records.crashes.into_iter().for_each(|c| crashes.add(c.name));
    let recorded = crashes::are_recorded(pc) || !crashes.is_empty();
    if !recorded {
        lines.push(crashes::not_recorded());
    } else {
        lines.push(tr!("Program crashes in the last 7 days:"));
        if crashes.is_empty() {
            lines.push(if records.slow { tr!("  Not known") } else { tr!("  None") });
        }
        lines.extend(crashes.most(10).into_iter().map(|(name, n)| format!("  {n} x  {name}")));
    }
    let n = crashes.total();
    let (mark, summary) = if n >= 5 {
        let names = crashes.most(3).into_iter().map(|(name, c)| format!("{name} x{c}")).collect::<Vec<_>>().join(", ");
        (Mark::Warn, tr!("{n} program crashes this week: {names}. The page \"Crashes and logs\" explains them", n, names))
    } else if silent {
        (Mark::Info, tr!("Not checked: the system log didn't answer"))
    } else if !sees_all(pc) {
        (Mark::Info, tr!("Your account can only see its own programs' errors, not the system's"))
    } else if !recorded {
        (Mark::Info, tr!("{errors} logged errors ({kernel} from the kernel). Crashes aren't recorded on this PC", errors, kernel))
    } else {
        // A few logged errors are normal on every PC, so they are shown but are not a warning.
        (Mark::Ok, tr!("{n} crashes this week, {errors} logged errors ({kernel} from the kernel)", n, errors, kernel))
    };
    Some(Report::new(tr!("Errors and crashes"), mark, summary).details(lines.join("\n")).go("CRASHES"))
}

// ---------- updates and packages ----------------------------------------------

pub fn check_packages(pc: &Pc, system: &System) -> Report {
    let title = tr!("Updates and packages");
    if system.pm == Pm::None {
        return Report::unknown(title, tr!("Not checked: no supported package manager here"));
    }
    let (database, updates) = (package_database(pc, system.pm), pending_updates(pc, system.pm));
    let (mut lines, mut suggest) = (vec![], None);
    let broken = database.as_ref().is_some_and(|d| !d.fine);
    if let Some(database) = database {
        if database.fine {
            lines.push(tr!("Package database: OK"));
        } else {
            lines.push(tr!("The package database has problems:"));
            lines.extend(database.report.lines().take(40).map(|line| format!("  {line}")));
        }
        lines.push(String::new());
    }
    let lacks = updates.as_ref().is_some_and(|updates| updates.lacks);
    // for the two package managers where only root can ask for news
    let looked = match system.pm {
        Pm::Apt => preview::looked(pc),
        Pm::Zypper => preview::zypper_looked(pc),
        _ => None,
    };
    let (stale, when) = (looked.is_some_and(|at| preview::is_stale(pc, at)), looked.map(|at| preview::when(pc, at)));
    let updates = updates.map(|updates| updates.names);
    let mut text = match &updates {
        None if system.pm == Pm::Pacman && !pc.have("checkupdates") => {
            lines.push(tr!(
                "Tick \"Install system updates\" to look for them and install them. To see them here first, install the package \"pacman-contrib\"."
            ));
            tr!("Can't look for updates without your password")
        }
        None => {
            let text = tools::silence(pc, system.pm).0;
            lines.push(text.clone());
            text
        }
        Some(updates) if !updates.is_empty() => {
            let text = trn!("{n} update waiting", "{n} updates waiting", updates.len());
            suggest = Some("upgrade");
            lines.push(format!("{text}:"));
            lines.extend(updates.iter().take(200).map(|u| format!("  {u}")));
            text
        }
        Some(_) if lacks => {
            lines.push(preview::some_sources());
            preview::some_sources()
        }
        Some(_) if stale => {
            let text = tr!("Not known: the system last looked for updates {when}", when = when.clone().unwrap_or_default());
            lines.push(text.clone());
            lines.push(tr!("The step \"Install system updates\" on the Check-up page looks for them."));
            suggest = Some("upgrade");
            text
        }
        Some(_) => {
            let text = tr!("Up to date") + &when.map(|when| tr!(" as of the last time the system looked: {when}", when)).unwrap_or_default();
            lines.push(text.clone());
            text
        }
    };
    if lacks && updates.as_ref().is_some_and(|updates| !updates.is_empty()) {
        lines.extend([String::new(), preview::some_sources()]);
    }
    let firmware = firmware_updates(pc);
    if firmware {
        text += &tr!(", and firmware updates are available");
        lines.extend([String::new(), tr!("Firmware updates are available.")]);
    }
    let (mark, summary) = if broken {
        (Mark::Warn, tr!("Package database has problems. ") + &text)
    } else if firmware || lacks || stale || updates.as_ref().is_none_or(|updates| !updates.is_empty()) {
        (Mark::Info, text)
    } else {
        (Mark::Ok, text)
    };
    let mut report = Report::new(title, mark, summary).details(lines.join("\n")).suggest(suggest);
    report.facts.firmware = firmware;
    report.unknown = !broken && updates.is_none_or(|updates| (lacks || stale) && updates.is_empty());
    report
}

// ---------- settings, disk health ---------------------------------------------

pub fn check_settings(pc: &Pc, system: &System) -> Option<Report> {
    let (mut lines, mut short) = (vec![], vec![]);
    let found = power::look(pc);
    if let Some(found) = &found {
        short.push(tr!("power profile {profile}", profile = found.now));
        lines.push(tr!("Power and performance profile: {profile}", profile = found.now));
    }
    if system.is_kde() && pc.have("balooctl6") {
        let baloo = pc.run_for(10.0, ["balooctl6", "status"]).1;
        if !baloo.is_empty() {
            lines.push(tr!("File search (Baloo):\n  ") + &baloo.replace('\n', "\n  "));
            let on = baloo.contains("running") && !baloo.contains("not running");
            short.push(tr!("file search ") + &if on { tr!("on") } else { tr!("off") });
        }
    }
    let text = short.join(", ");
    let first = text.chars().next()?;
    let mut report = Report::new(tr!("Settings"), Mark::Info, first.to_uppercase().chain(text.chars().skip(1)).collect::<String>());
    report.facts.power = found;
    Some(report.details(lines.join("\n")).go("POWER"))
}

/// What the admin helper says about the health of the disks, a line for each.
pub fn smart_result(output: &str) -> Report {
    let rows: Vec<&str> = output.lines().filter(|line| line.starts_with("/dev/")).collect();
    let says = |row: &&&str, words: &[&str]| words.iter().any(|word| row.strip_suffix(word).is_some_and(|rest| rest.ends_with(": ")));
    let bad: Vec<&str> = rows.iter().filter(|row| !says(row, &["PASSED", "OK", "unknown"])).copied().collect();
    let known = rows.iter().filter(|row| !row.ends_with("unknown")).count();
    let (mark, summary) = if !bad.is_empty() {
        (Mark::Warn, bad.join("; ") + &tr!(". Back up this disk now"))
    } else if known == 0 {
        (Mark::Info, tr!("The disks didn't report their health"))
    } else {
        (Mark::Ok, trn!("{n} disk reports that it is healthy", "{n} disks report that they are healthy", known))
    };
    Report::new(tr!("Disk health"), mark, summary).details(output).go("DRIVES")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disks::GIB;
    use crate::fixes::available_fixes;
    use crate::power::tests::TUNED;
    use std::collections::BTreeSet;
    use std::sync::{Arc, Mutex};
    use tempfile::TempDir;

    fn pretend(programs: &[(&str, i32, &str)]) -> (Pc, TempDir) {
        let folder = tempfile::tempdir().unwrap();
        (Pc::pretend(folder.path()).programs(programs), folder)
    }

    fn system(pm: Pm) -> System {
        System { name: "Test".into(), pm, root_fs: "ext4".into(), ..System::default() }
    }

    fn suggested(r: &Report) -> Vec<&str> {
        r.suggest.iter().map(String::as_str).collect()
    }

    // ---- the system ----

    fn restart(pm: Pm, running: &str, installed: &[&str]) -> (Mark, String) {
        let (pc, _folder) = pretend(&[]);
        for name in installed {
            pc.put(&format!("/usr/lib/modules/{name}/modules.dep"), "");
        }
        pc.put("/proc/sys/kernel/osrelease", running);
        let r = check_system(&pc, &system(pm));
        (r.status, r.summary)
    }

    #[test]
    fn two_flavours_of_one_kernel() {
        assert_eq!(restart(Pm::Apt, "6.8.0-45-generic", &["6.8.0-45-generic", "6.8.0-45-lowlatency"]).0, Mark::Ok);
        assert_eq!(restart(Pm::Pacman, "6.12.1-1-lts", &["6.12.1-1-lts", "6.18.1-arch1-1"]).0, Mark::Ok);
    }

    /// Fedora, RHEL and Raspberry Pi OS have kernels for ARM side by side.
    #[test]
    fn two_kernels_of_one_version_on_arm() {
        let (plain, large) = ("6.12.0-55.el10.aarch64", "6.12.0-55.el10.aarch64+64k");
        assert_eq!([(plain, large), (large, plain)].map(|(running, other)| restart(Pm::Dnf, running, &[running, other]).0), [Mark::Ok; 2]);
        let newer = "6.12.0-60.el10.aarch64+64k";
        assert!(restart(Pm::Dnf, large, &[plain, large, newer]).1.contains(newer));
        let (all, new) = (["6.12.47+rpt-rpi-v8", "6.12.47+rpt-rpi-2712"], "6.12.64+rpt-rpi-2712");
        assert_eq!(all.map(|running| restart(Pm::Apt, running, &all).0), [Mark::Ok; 2]);
        assert!(restart(Pm::Apt, all[1], &[all[0], all[1], new]).1.contains(new));
    }

    #[test]
    fn a_newer_kernel() {
        let (mark, text) = restart(Pm::Apt, "6.8.0-45-generic", &["6.8.0-45-generic", "6.8.0-47-generic"]);
        assert_eq!((mark, &text[..]), (Mark::Warn, "A newer kernel (6.8.0-47-generic) is installed: restart to use it"));
        let three = ["6.12.60-1-longterm", "6.12.61-1-longterm", "6.17.9-1-default"];
        assert!(restart(Pm::Zypper, three[0], &three).1.contains("6.12.61"));
        assert_eq!(restart(Pm::Dnf, "6.17.9-1", &["6.17.9-1", "6.17.10-1+debug"]).0, Mark::Ok);
    }

    #[test]
    fn a_long_term_kernel_on_purpose() {
        assert_eq!(restart(Pm::Zypper, "6.12.60-1-longterm", &["6.12.60-1-longterm", "6.17.9-1-default"]).0, Mark::Ok);
    }

    #[test]
    fn a_kernel_that_is_gone_and_updates_that_wait() {
        assert!(restart(Pm::Pacman, "6.17.9-1", &["6.17.10-1"]).1.contains("was replaced by an update"));
        // openSUSE has a name of its own for it
        let (suse, _top) = pretend(&[]);
        suse.put("/run/reboot-needed", "");
        assert_eq!(check_system(&suse, &system(Pm::Zypper)).summary, "Updates are waiting for a restart");
        let (pc, _folder) = pretend(&[]);
        pc.put("/run/reboot-required", "");
        pc.put("/proc/uptime", "93784.5 1\n");
        pc.put("/proc/loadavg", "0.50 0.40 0.30 1/2 3\n");
        pc.put("/proc/cpuinfo", "processor : 0\n\nprocessor : 1\n");
        pc.put("/proc/sys/kernel/osrelease", "6.1\n");
        let r = check_system(&pc, &system(Pm::None));
        assert_eq!(r.summary, "Updates are waiting for a restart");
        assert!(r.details.starts_with("Test\nKernel 6.1\nUp 1 d 2 h\nLoad 0.50 0.40 0.30 on 2 cores\nThis system updates itself"), "{}", r.details);
    }

    // ---- the disks ----

    /// Folder, size and free room in GiB.
    fn space(pc: &Pc, pm: Pm, disks: &[(&str, f64, f64)], files_free: f64) -> Report {
        let disk = |(target, total, free): &(&str, f64, f64)| Disk {
            target: target.to_string(),
            total: (total * GIB) as u64,
            free: (free * GIB) as u64,
            files_free,
        };
        disk_space(pc, &system(pm), &disks.iter().map(disk).collect::<Vec<_>>())
    }

    /// On Fedora Atomic, "/" is a full read-only image of 14 MB. The disk behind it counts.
    #[test]
    fn a_system_as_one_image() {
        let r = space(&pretend(&[]).0, Pm::Dnf, &[("/var", 464.0, 371.0), ("/boot", 1.0, 0.5)], 1.0);
        assert_eq!((r.status, &r.summary[..]), (Mark::Ok, "371.0 GB free"));
    }

    #[test]
    fn a_tenth_of_a_big_disk_is_a_lot() {
        let (pc, _folder) = pretend(&[]);
        let r = space(&pc, Pm::Dnf, &[("/", 100.0, 50.0), ("/mnt/media", 8000.0, 1000.0)], 1.0);
        assert_eq!((r.status, &r.summary[..]), (Mark::Ok, "50.0 GB free"));
        assert!(r.details.contains("/mnt/media: 88% full"));
        let r = space(&pc, Pm::Dnf, &[("/", 100.0, 50.0), ("/mnt/caf\\xff", 8000.0, 10.0)], 1.0);
        assert_eq!((r.status, &r.summary[..]), (Mark::Warn, "/mnt/caf\\xff is 100% full"));
        assert_eq!(space(&pc, Pm::Dnf, &[("/", 100.0, 9.0)], 1.0).status, Mark::Warn);
    }

    #[test]
    fn too_many_small_files() {
        let r = space(&pretend(&[]).0, Pm::Dnf, &[("/", 100.0, 50.0)], 0.001);
        assert_eq!(r.status, Mark::Warn);
        assert!(r.summary.starts_with("/ has hardly any room for new files"), "{}", r.summary);
    }

    #[test]
    fn a_full_boot_partition() {
        let (pc, _folder) = pretend(&[]);
        let look = |pm| space(&pc, pm, &[("/boot", 1.0, 0.1), ("/", 100.0, 99.0)], 1.0);
        for pm in [Pm::Apt, Pm::Pacman, Pm::Zypper] {
            let r = look(pm);
            assert!(r.summary.contains("/boot is 90% full") && r.facts.boot_full && r.suggest.is_empty(), "{r:?}");
        }
        assert!(look(Pm::Apt).details.contains("old kernels"));
        assert_eq!(suggested(&look(Pm::Dnf)), ["kernels"]);
        assert!(!look(Pm::Dnf).details.contains("Restore points"));
        std::fs::create_dir_all(pc.path("/.tux-crew/.snapshots")).unwrap();
        assert!(look(Pm::Apt).details.contains("old kernels.\nRestore points of this app"));
    }

    #[test]
    fn the_disk_could_not_be_read() {
        let (mut pc, _folder) = pretend(&[]);
        assert_eq!(check_disk(&pc, &system(Pm::Dnf)).status, Mark::Ok);
        pc.root = "/not/there".into();
        let r = check_disk(&pc, &system(Pm::Dnf));
        assert_eq!((r.status, &r.summary[..]), (Mark::Info, "Not checked: the free space couldn't be read"));
    }

    #[test]
    fn what_could_be_reclaimed() {
        let journal = "Archived and active journals take up 2.6G in the file system.";
        let (pc, _folder) = pretend(&[("du", 0, "2048\tx"), ("journalctl", 0, ""), ("journalctl --disk-usage", 0, journal)]);
        // journalctl only counts what this account may read
        assert_eq!(space(&pc, Pm::Dnf, &[("/", 100.0, 50.0)], 1.0).facts.logs, 0);
        pc.put("/var/log/journal/abc/system.journal", "");
        let r = space(&pc, Pm::Dnf, &[("/", 100.0, 50.0)], 1.0);
        assert_eq!((r.facts.trash, r.facts.downloads, r.facts.logs), (0, 4096, (2.6 * GIB) as u64));
        pc.put("/home/alex/.local/share/Trash/files/.old", "x");
        let r = space(&pc, Pm::Dnf, &[("/", 100.0, 50.0)], 1.0);
        assert_eq!(r.facts.trash, 2048);
        let end = "Space you could reclaim:\n  Trash: 2 KB\n  Your app caches (~/.cache): 2 KB\n  Downloaded packages: 4 KB\n  System logs: 2.6 GB";
        assert!(r.details.ends_with(end), "{}", r.details);
        assert_eq!([log_size("take up 512B"), log_size("take up 1.2.3G"), log_size("take up 5X"), log_size("")], [Some(512), None, None, None]);
    }

    // ---- services ----

    #[test]
    fn services_that_failed() {
        let (pc, _folder) = pretend(&[
            ("systemctl --failed", 0, "backupd.service loaded failed failed Nightly Backup"),
            ("systemctl --user --failed", 0, "app-nvidia@autostart.service loaded failed failed NVIDIA Settings"),
        ]);
        assert!(check_services(&pc).is_none()); // no systemd
        std::fs::create_dir_all(pc.path("/run/systemd/system")).unwrap();
        let r = check_services(&pc).unwrap();
        assert_eq!((r.status, &r.summary[..]), (Mark::Warn, "2 failed: backupd, nvidia"));
        let details = "Failed:\n  backupd (system)  Nightly Backup\n  nvidia (your session)  NVIDIA Settings\n\
                       The Task Manager page shows why, under Services, and can start them again.";
        assert_eq!(r.details, details);
    }

    #[test]
    fn marks_of_apps_are_not_failed_services() {
        let launch = |letter: char| {
            let number = letter.to_string().repeat(32);
            format!(
                "app-\\x2fhome\\x2falex\\x2fDocuments\\x2fmy\\x2dscript.sh@{number}.service loaded failed failed /home/alex/Documents/my-script.sh"
            )
        };
        let mut rows = ['1', '2', '3'].map(launch).to_vec();
        rows.extend(
            [
                "app-imsettings\\x2dstart@autostart.service loaded failed failed Input Method starter",
                "app-nvidia\\x2dsettings\\x2duser@autostart.service loaded failed failed nvidia-settings",
                "plasma-startupsound.service loaded failed failed KDE Startup Sound",
            ]
            .map(String::from),
        );
        let session = rows.join("\n");
        let look = |failed: &str| {
            let (pc, folder) = pretend(&[("systemctl --failed", 0, failed), ("systemctl --user --failed", 0, &session)]);
            std::fs::create_dir_all(pc.path("/run/systemd/system")).unwrap();
            let pc = pc.with_env("XDG_SESSION_TYPE", "wayland");
            (check_services(&pc).unwrap(), pc, folder)
        };
        let (r, pc, _folder) = look("");
        assert_eq!((r.status, &r.summary[..]), (Mark::Ok, "None have failed. 6 harmless marks in Details"));
        assert!(!r.details.contains("x2f"));
        assert!(r.details.contains("/home/alex/Documents/my-script.sh (3 times)"), "{}", r.details);
        assert!(r.details.contains("imsettings-start: ") && r.details.contains("nvidia-settings-user: "));
        assert_eq!(suggested(&r), ["session-failed"]);
        assert!(available_fixes(&pc, &system(Pm::Dnf), &[r]).1.contains("session-failed"));
        // a real failure still stands out
        let (r, ..) = look("backupd.service loaded failed failed Nightly Backup");
        assert_eq!((r.status, &r.summary[..]), (Mark::Warn, "1 failed: backupd"));
        assert!(r.details.contains("The Task Manager page shows why") && !r.details.contains("systemctl status"), "{}", r.details);
        // the page has no mounts
        let (r, ..) = look("mnt-nas.mount loaded failed failed /mnt/nas");
        assert!(!r.details.contains("Task Manager") && r.details.contains("systemctl status mnt-nas.mount"), "{}", r.details);
        // a shell would take the mark away
        let (r, ..) = look(r"mnt-my\x2ddata.mount loaded failed failed /mnt/my-data");
        assert!(r.details.contains(r"systemctl status 'mnt-my\x2ddata.mount'"), "{}", r.details);
        // and it leaves out those that the app makes
        let (r, ..) = look("tux-crew-schedule.service loaded failed failed Tux Crew: schedule");
        assert!(!r.details.contains("Task Manager") && r.details.contains("systemctl status tux-crew-schedule.service"), "{}", r.details);
    }

    #[test]
    fn services_that_could_not_be_read() {
        let look = |programs: &[(&str, i32, &str)]| {
            let (pc, _folder) = pretend(programs);
            std::fs::create_dir_all(pc.path("/run/systemd/system")).unwrap();
            check_services(&pc).unwrap()
        };
        let r = look(&[("systemctl", 1, "")]);
        assert_eq!((r.status, &r.summary[..]), (Mark::Info, "Not checked: systemd didn't answer"));
        let r = look(&[("systemctl --failed", 0, ""), ("systemctl --user", 1, "")]);
        assert_eq!((r.status, &r.summary[..]), (Mark::Ok, "None have failed in the system"));
        assert_eq!(r.details, "The services of your own session couldn't be checked.");
    }

    // ---- the system log ----

    /// A PC where the account can read the log.
    fn with_log(programs: &[(&str, i32, &str)]) -> (Pc, TempDir) {
        let (pc, folder) = pretend(programs);
        pc.put("/var/log/journal/abc/system.journal", "");
        (pc, folder)
    }

    #[test]
    fn a_log_that_does_not_answer_is_not_one_without_errors() {
        let r = check_logs(&with_log(&[("journalctl", TOO_SLOW, "")]).0).unwrap();
        assert_eq!((r.status, &r.summary[..]), (Mark::Info, "Not checked: the system log didn't answer"));
        // it can also end with an error: "No journal boot entry found"
        assert_eq!(check_logs(&with_log(&[("journalctl", 1, "")]).0).unwrap().summary, r.summary);
        assert!(r.details.contains("Kernel errors:\n  Not known") && !r.details.contains("None"), "{}", r.details);
        let r = check_logs(&pretend(&[("journalctl", 0, "")]).0).unwrap();
        assert_eq!((r.status, &r.summary[..]), (Mark::Info, "Your account can only see its own programs' errors, not the system's"));
        assert!(check_logs(&pretend(&[]).0).is_none());
    }

    #[test]
    fn a_long_message_is_one_error() {
        let stack: String = (0..60).map(|i| format!("\n#{i}  0x00007f n/a (libfoo.so)")).collect();
        let crash = format!("Process 4711 (foo) of user 1000 dumped core.\n\nStack trace of thread 4711:{stack}");
        let row = |message: Value| serde_json::json!({"MESSAGE": message, "PRIORITY": "2"}).to_string();
        let bytes: Vec<u8> = b"\xff caf\xc3\xa9".to_vec();
        let mut rows: Vec<String> = [crash.into(), "other".into(), "other".into(), bytes.into(), Value::Null].map(row).into();
        rows.extend(["not json".into(), row(" \n".into()), row(vec![300].into()), "{}".into(), "5".into()]);
        let answers = [("journalctl", 0, ""), ("journalctl -p 3", 0, &rows.join("\n")[..]), ("coredumpctl", 0, "")];
        // nobody writes crashes down there, as on many PCs with Debian
        let r = check_logs(&with_log(&answers[..2]).0).unwrap();
        assert_eq!((r.status, &r.summary[..]), (Mark::Info, "4 logged errors (0 from the kernel). Crashes aren't recorded on this PC"));
        assert!(r.details.ends_with("The package \"systemd-coredump\" adds that."), "{}", r.details);
        let (pc, _folder) = with_log(&answers);
        let r = check_logs(&pc).unwrap();
        assert_eq!((r.status, &r.summary[..]), (Mark::Ok, "0 crashes this week, 4 logged errors (0 from the kernel)"));
        let start = "Errors since the PC started, most frequent first:\n  2 x  other\n  1 x  Process 4711 (foo) of user 1000 dumped core.\n  \
                     1 x  \u{fffd} café\n\nKernel errors:\n  None\n";
        assert!(r.details.starts_with(start), "{}", r.details);
    }

    #[test]
    fn many_crashes() {
        let row = |n: usize, program: &str| {
            let at = (crate::pc::Pc::real().now() as u64 - n as u64) * 1_000_000;
            format!(r#"{{"COREDUMP_EXE":"/usr/bin/{program}","COREDUMP_SIGNAL":"6","COREDUMP_TIMESTAMP":"{at}"}}"#)
        };
        let mut rows: Vec<String> = (1..=6).map(|n| row(n, "editor")).collect();
        rows.insert(0, row(0, "player"));
        let (pc, _folder) = with_log(&[
            ("journalctl", 0, ""),
            ("coredumpctl", 0, ""),
            ("journalctl MESSAGE_ID=fc2e22bc6ee647b6b90729ab34a250b1", 0, &rows.join("\n")),
        ]);
        let r = check_logs(&pc).unwrap();
        assert_eq!(r.status, Mark::Warn);
        assert!(r.summary.starts_with("7 program crashes this week: editor x6, player x1"), "{}", r.summary);
        assert!(r.details.ends_with("Program crashes in the last 7 days:\n  6 x  editor\n  1 x  player"), "{}", r.details);
    }

    #[test]
    fn the_records_of_ubuntu_count_too() {
        let (pc, _folder) = with_log(&[("journalctl", 0, "")]);
        for n in 0..6 {
            let text = format!("ProblemType: Crash\nExecutablePath: /usr/bin/app{}\nPackage: app 1.0\nSignal: 11\n", n % 2);
            pc.put(&format!("/var/crash/_usr_bin_app{n}.1000.crash"), text);
        }
        let old = pc.put("/var/crash/_usr_bin_old.1000.crash", "ExecutablePath: /usr/bin/old\n");
        std::fs::File::options().append(true).open(old).unwrap().set_modified(std::time::UNIX_EPOCH).unwrap();
        let r = check_logs(&pc).unwrap();
        assert_eq!(r.status, Mark::Warn);
        assert!(r.summary.starts_with("6 program crashes this week: app0 x3, app1 x3"), "{}", r.summary);
        assert!(r.details.ends_with("Program crashes in the last 7 days:\n  3 x  app0\n  3 x  app1"), "{}", r.details);
    }

    #[test]
    fn a_flooded_system_log_does_not_fill_the_memory() {
        let (asked, folder) = (Arc::new(Mutex::new(vec![])), tempfile::tempdir().unwrap());
        let hears = asked.clone();
        let pc = Pc::pretend(folder.path()).answers(move |cmd| {
            hears.lock().unwrap().push(cmd.iter().map(|w| w.to_string()).collect::<Vec<_>>());
            Some((0, String::new()))
        });
        check_logs(&pc).unwrap();
        let asked = asked.lock().unwrap();
        let reads: Vec<_> = asked.iter().filter(|cmd| cmd[0] == "journalctl" && cmd.len() > 1).collect();
        assert!(reads.len() == 3 && reads.iter().all(|cmd| cmd.contains(&"-n".to_string())), "{reads:?}");
    }

    // ---- updates ----

    #[test]
    fn updates_that_wait() {
        let table =
            "Upgrades\nbash.x86_64 5.3.9-1.fc45 updates\nkernel-core.x86_64 7.4.10-200.fc45 updates\nObsoleting packages\nx.noarch 1 updates\n";
        let (pc, _folder) = pretend(&[("dnf check", 0, ""), ("dnf check-upgrade", 100, table), ("fwupdmgr", 0, "")]);
        let r = check_packages(&pc, &system(Pm::Dnf));
        assert_eq!((r.status, &r.summary[..]), (Mark::Info, "2 updates waiting, and firmware updates are available"));
        assert_eq!((suggested(&r), r.facts.firmware), (vec!["upgrade"], true));
        let details = "Package database: OK\n\n2 updates waiting:\n  bash.x86_64 5.3.9-1.fc45\n  kernel-core.x86_64 7.4.10-200.fc45\n\n\
                       Firmware updates are available.";
        assert_eq!(r.details, details);
    }

    #[test]
    fn a_damaged_package_database() {
        let (pc, _folder) = pretend(&[("dnf check", 1, "a requires b"), ("dnf check-upgrade", 0, "")]);
        let r = check_packages(&pc, &system(Pm::Dnf));
        assert_eq!((r.status, &r.summary[..]), (Mark::Warn, "Package database has problems. Up to date"));
        assert!(r.details.starts_with("The package database has problems:\n  a requires b\n\n"));
    }

    #[test]
    fn updates_that_can_not_be_known() {
        let say = |pm, programs: &[(&str, i32, &str)]| {
            let r = check_packages(&pretend(programs).0, &system(pm));
            assert_eq!(r.status, Mark::Info);
            r.summary
        };
        assert_eq!(say(Pm::Apt, &[]), preview::never());
        assert_eq!(say(Pm::Zypper, &[]), preview::never());
        let looked = |code, out: &'static str| {
            let (pc, _folder) = pretend(&[("zypper", code, out)]);
            pc.put("/var/cache/zypp/solv/main/solv", "x");
            check_packages(&pc, &system(Pm::Zypper))
        };
        assert!(looked(7, "").summary.contains("Zypper didn't answer"));
        // a source that couldn't be read doesn't hide the others
        let some = looked(106, "S | Repository | Name | Current | Available | Arch\n--+--\nv | Main | bash | 5.2-1 | 5.2-2 | x86_64");
        assert!(some.summary == "1 update waiting" && some.details.contains("bash 5.2-2") && some.details.contains(&preview::some_sources()));
        assert_eq!(looked(106, "").summary, preview::some_sources());
        assert_eq!(say(Pm::Dnf, &[]), preview::offline());
        assert_eq!(say(Pm::Pacman, &[]), "Can't look for updates without your password");
        assert_eq!(say(Pm::Pacman, &[("checkupdates", 1, "")]), preview::offline());
        assert_eq!(say(Pm::None, &[]), "Not checked: no supported package manager here");
    }

    /// What the update step won't install is no update that waits.
    #[test]
    fn updates_that_are_held_or_handed_out_later() {
        let list = "Listing...\nlibsystemd0/noble-updates 255.4-1ubuntu8.12 amd64 [upgradable from: 255.4-1ubuntu8.11]";
        let pc = |code, out| {
            let (pc, folder) = pretend(&[("apt list", 0, list), ("apt-get -s", code, out)]);
            pc.put("/var/lib/apt/lists/archive.example.org_dists_noble_InRelease", "");
            (pc, folder)
        };
        let phased = "Reading package lists...\nThe following upgrades have been deferred due to phasing:\n  libsystemd0\n\
                      0 upgraded, 0 newly installed, 0 to remove and 1 not upgraded.";
        let r = check_packages(&pc(0, phased).0, &system(Pm::Apt));
        assert_eq!((r.status, r.suggest.len(), &r.summary[..]), (Mark::Ok, 0, "Up to date as of the last time the system looked: today"));
        // what was heard long ago says nothing about today
        let (old, _folder) = pc(0, phased);
        let old = old.clone().at(old.now() + 40.0 * 86400.0);
        let r = check_packages(&old, &system(Pm::Apt));
        assert_eq!((r.status, r.unknown, &r.summary[..]), (Mark::Info, true, "Not known: the system last looked for updates 40 days ago"));
        assert_eq!(suggested(&r), ["upgrade"]);
        let two = "Inst bash [5.2-1] (5.2-2 Ubuntu:24.04/noble-updates [amd64])\nInst linux-image-7 (7.0 Ubuntu:24.04/noble-updates [amd64])\n\
                   Conf bash (5.2-2 Ubuntu:24.04/noble-updates [amd64])";
        assert_eq!(pending_updates(&pc(0, two).0, Pm::Apt).map(|all| all.names), Some(vec!["bash 5.2-2".into(), "linux-image-7 7.0".into()]));
        assert_eq!(
            pending_updates(&pc(100, "E: Unmet dependencies").0, Pm::Apt).map(|all| all.names),
            Some(vec!["libsystemd0 255.4-1ubuntu8.12".into()])
        );
    }

    // ---- settings, disk health, all together ----

    #[test]
    fn the_power_profile_and_the_file_search() {
        let look = |out: &str| {
            let kde = System { desktop: "KDE".into(), ..system(Pm::Dnf) };
            let programs = [("tuned-adm", 0, out)];
            let baloo = [("balooctl6", 0, ""), ("balooctl6 status", 0, "Baloo File Indexer is not running\nSize: 1")];
            check_settings(&pretend(&[&programs[..], &baloo[..]].concat()).0, &kde).unwrap()
        };
        let r = look(TUNED.trim());
        assert_eq!((r.status, &r.summary[..]), (Mark::Info, "Power profile balanced, file search off"));
        assert_eq!(r.facts.power.map(|p| p.now), Some("balanced".into()));
        assert!(r.details.ends_with("File search (Baloo):\n  Baloo File Indexer is not running\n  Size: 1"), "{}", r.details);
        for out in
            ["No current active profile.", "It seems that tuned daemon is not running, preset profile is not activated.\nPreset profile: balanced"]
        {
            let r = look(out);
            assert_eq!((&r.summary[..], r.facts.power), ("File search off", None), "{out}");
        }
        assert!(check_settings(&pretend(&[]).0, &system(Pm::Dnf)).is_none());
    }

    #[test]
    fn disk_health() {
        let say = |out: &str| {
            let r = smart_result(out);
            (r.status, r.summary)
        };
        assert_eq!(say("/dev/nvme0n1: PASSED"), (Mark::Ok, "1 disk reports that it is healthy".into()));
        assert_eq!(say("/dev/sda: FAILED!\n/dev/sdb: OK"), (Mark::Warn, "/dev/sda: FAILED!. Back up this disk now".into()));
        assert_eq!(say("/dev/sda: unknown"), (Mark::Info, "The disks didn't report their health".into()));
        assert_eq!(say("/dev/sda: unknown\n/dev/sdb: OK").1, "1 disk reports that it is healthy");
        assert_eq!(say("").0, Mark::Info);
    }

    #[test]
    fn risky_fixes_are_never_ticked() {
        let (pc, _folder) = with_log(&[
            ("tuned-adm", 0, TUNED.trim()),
            ("dnf check-upgrade", 100, "bash.x86_64 5.3.9-1.fc45 updates"),
            ("flatpak", 0, ""),
            ("fwupdmgr", 0, ""),
            ("topgrade", 0, ""),
            ("journalctl", 0, ""),
            ("journalctl --disk-usage", 0, "Archived and active journals take up 2.6G in the file system."),
        ]);
        let fedora = System { root_fs: "btrfs".into(), has_nvidia: true, desktop: "KDE".into(), ..system(Pm::Dnf) };
        let all = checks();
        assert!(!all.iter().any(|(name, _)| name.contains("CPU")));
        let mut results: Vec<Report> = all.iter().filter_map(|(_, check)| check(&pc, &fedora)).collect();
        results.push(space(&pc, Pm::Dnf, &[("/", 1000.0, 600.0), ("/boot", 1.0, 0.17)], 1.0));
        let (fixes, ticked) = available_fixes(&pc, &fedora, &results);
        assert_eq!(ticked, BTreeSet::from(["kernels".to_string(), "upgrade".into()]));
        let ids: Vec<&str> = fixes.iter().map(|f| f.id.as_str()).collect();
        let expected = "unneeded kernels flatpak-unused upgrade flatpak-update firmware topgrade clean logs power-profile verify scrub";
        assert_eq!(ids.join(" "), expected);
        let note = &fixes.iter().find(|f| f.id == "logs").unwrap().note;
        assert!(note.starts_with("They take up 2.6 GB now. They go in whole files") && note.ends_with("This can't be undone."), "{note}");
        assert_eq!(fixes[1].note, "/boot is getting full.");
    }

    #[test]
    fn counting() {
        let mut tally = Tally::default();
        ["a", "b", "c", "b", "c"].into_iter().for_each(|name| tally.add(name));
        assert_eq!((tally.most(2), tally.total(), tally.is_empty()), (vec![("b", 2), ("c", 2)], 5, false));
        assert_eq!(tally.all()[0], ("a".into(), 1));
    }
}
