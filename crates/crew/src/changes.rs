// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What changed since the last check-up: what starts by itself, open ports, packages and disk use.
//!
//! Each check-up saves a small snapshot in the folder of the app. It stays on this PC, and it holds names only: never a command line, because
//! those can contain passwords.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

use crate::disks::{SKIP_FS, is_vault};
use crate::live::Snapshot;
use crate::pc::{Pc, in_folder};
use crate::report::Report;
use crate::security::{self, StartupItem, program_of};
use crate::step::Mark;
use crate::system::{Pm, System};
use crate::text::{date, human, reason};
use crate::{names, tr, trn, words};

/// So many are kept.
pub const KEEP: usize = 10;
const GIB: i64 = 1 << 30;
/// Ports from here up are handed out at random, so they always differ.
const SHORT_LIVED: u32 = 32768;

/// Services that protect the PC.
static GUARDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(firewalld|ufw|nftables|apparmor|auditd|fail2ban|usbguard|clamav.*|crowdsec|dnf5?-automatic.*|unattended-upgrades)\.")
        .expect("a fixed pattern")
});
/// Made when a schedule is saved. Shown, but as routine.
static OURS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^({}|{})-(schedule|[0-9]+)\.timer\b", names::ID, names::OTHER_ID)).expect("a fixed pattern"));

pub fn folder(pc: &Pc) -> PathBuf {
    names::data(pc).join("snapshots")
}

/// Name and version, or name and program.
pub type Names = BTreeMap<String, String>;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ports {
    /// Other computers can reach these.
    pub outside: Vec<String>,
    pub local: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Disk {
    pub used: u64,
    pub size: u64,
}

/// How the PC was at one moment. None: that part couldn't be read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shot {
    pub time: u64,
    /// It holds some words of ours.
    pub language: String,
    /// What starts with the session, and the program of it.
    pub startup: Option<Names>,
    pub services: Option<BTreeSet<String>>,
    pub ports: Option<Ports>,
    pub packages: Option<Names>,
    pub flatpaks: Option<Names>,
    /// By mount point.
    pub disks: BTreeMap<String, Disk>,
    /// What was worth a look then.
    pub look: Vec<String>,
}

// ---------- taking a snapshot -------------------------------------------------

/// What starts with the session. Of the commands, only the program is kept.
fn programs(items: Vec<StartupItem>) -> Names {
    let timers_are_services = items.into_iter().filter(|item| !item.name.ends_with(".timer"));
    let mut found = Names::new();
    for item in timers_are_services {
        let program = program_of(&item.command);
        let short = program.rsplit('/').next().unwrap_or_default();
        let name = if item.name == tr!("scheduled with cron") { format!("{}: {short}", item.name) } else { item.name };
        // a second one of the same program is new, too
        let mut names = std::iter::once(name.clone()).chain((2..).map(|n| format!("{name} ({n})")));
        found.insert(names.find(|name| !found.contains_key(name)).unwrap_or(name), program);
    }
    found
}

pub fn startup(pc: &Pc) -> Names {
    programs(security::startup_items(pc))
}

/// What the system and your session start by themselves. None: one of the two didn't answer. Half an answer would make the rest look new the
/// next time.
pub fn services(pc: &Pc) -> Option<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    for (whose, extra) in [(String::new(), None), (tr!(" (your session)"), Some("--user"))] {
        let which = ["list-unit-files", "--state=enabled", "--type=service,timer,socket", "--no-legend", "--no-pager"];
        let (code, out) = pc.run(["systemctl"].into_iter().chain(extra).chain(which));
        if code != 0 {
            return None;
        }
        found.extend(out.lines().filter_map(|line| line.split_whitespace().next()).map(|unit| format!("{unit}{whose}")));
    }
    Some(found)
}

/// Up to the end of the port: the name of the program comes after it, in every language.
fn number(text: &str) -> &str {
    let start = text.find(|c: char| c.is_ascii_digit()).unwrap_or(text.len());
    let end = text[start..].find(|c: char| !c.is_ascii_digit()).map_or(text.len(), |n| start + n);
    &text[..end]
}

pub fn ports(pc: &Pc) -> Option<Ports> {
    let (code, out) = pc.run_for(10.0, ["ss", "-Htulnp"]);
    if code != 0 {
        return None;
    }
    let lasting = |lines: Vec<String>| {
        let port = |line: &str| number(line).trim_start_matches(|c: char| !c.is_ascii_digit()).parse::<u32>().unwrap_or(0);
        let lines: BTreeSet<String> = lines.iter().filter(|line| port(line) < SHORT_LIVED).map(|line| one_spaced(line)).collect();
        lines.into_iter().collect()
    };
    let (outside, local) = security::listening(&out);
    Some(Ports { outside: lasting(outside), local: lasting(local) })
}

fn one_spaced(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Several versions of one package, such as kernels, are kept together.
pub fn packages(pc: &Pc, pm: Pm) -> Option<Names> {
    let cmd: &[&str] = match pm {
        Pm::Dnf | Pm::Zypper => &["rpm", "-qa", "--qf", "%{NAME} %{VERSION}-%{RELEASE}\\n"],
        Pm::Apt => &["dpkg-query", "-W", "-f", "${db:Status-Abbrev} ${Package} ${Version}\\n"],
        Pm::Pacman => &["pacman", "-Q"],
        Pm::None => return None,
    };
    let (code, out) = pc.run_for(120.0, cmd);
    if code != 0 {
        return None;
    }
    let mut found: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for line in out.lines() {
        let mut words = line.split_whitespace().peekable();
        // the first letter is what is wanted ("h": held at this version), the second one what is: "i" is installed
        if pm == Pm::Apt && words.next().and_then(|state| state.chars().nth(1)) != Some('i') {
            continue;
        }
        let (Some(name), Some(version), None) = (words.next(), words.next(), words.next()) else { continue };
        if name != "gpg-pubkey" {
            found.entry(name).or_default().insert(version);
        }
    }
    Some(found.into_iter().map(|(name, versions)| (name.into(), versions.into_iter().collect::<Vec<_>>().join(", "))).collect())
}

pub fn flatpaks(pc: &Pc) -> Option<Names> {
    if !pc.have("flatpak") {
        return None;
    }
    let (code, out) = pc.run_for(30.0, ["flatpak", "list", "--app", "--columns=application,version"]);
    let row = |line: &str| {
        let mut words = line.split_whitespace();
        Some((words.next()?.to_string(), words.next().unwrap_or_default().to_string()))
    };
    (code == 0).then(|| out.lines().filter_map(row).collect())
}

/// Each mount point, once for each file system.
pub fn disks(pc: &Pc) -> BTreeMap<String, Disk> {
    let (mut found, mut seen) = (BTreeMap::new(), BTreeSet::new());
    for row in pc.run(["df", "-l", "-B1", "--output=source,fstype,size,used,target"]).1.lines().skip(1) {
        let mut rest = row;
        let mut next = || {
            let (word, more) = rest.trim_start().split_once(char::is_whitespace)?;
            rest = more.trim_start();
            Some(word)
        };
        let (Some(source), Some(kind), Some(size), Some(used)) = (next(), next(), next(), next()) else { continue };
        let (Ok(size), Ok(used)) = (size.parse(), used.parse()) else { continue };
        if source.starts_with("/dev/") && !SKIP_FS.contains(&kind) && !is_vault(source, rest) && !rest.is_empty() && seen.insert(source) {
            found.insert(rest.to_string(), Disk { used, size });
        }
    }
    found
}

/// The PC as it is now, for the comparison before and after a run.
pub struct Now<'a> {
    pub pc: &'a Pc,
    pub pm: Pm,
}

impl Snapshot for Now<'_> {
    fn disks(&self) -> Vec<(String, u64, u64)> {
        disks(self.pc).into_iter().map(|(mount, disk)| (mount, disk.used, disk.size)).collect()
    }
    fn packages(&self) -> Option<Names> {
        packages(self.pc, self.pm)
    }
    fn flatpaks(&self) -> Option<Names> {
        flatpaks(self.pc)
    }
}

pub fn take(pc: &Pc, system: &System) -> Shot {
    Shot {
        time: pc.now() as u64,
        language: words::current().into(),
        startup: Some(startup(pc)),
        services: services(pc),
        ports: ports(pc),
        packages: packages(pc, system.pm),
        flatpaks: flatpaks(pc),
        disks: disks(pc),
        look: vec![],
    }
}

// ---------- comparing ---------------------------------------------------------

/// In two lists: what needs a look, and what is routine.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Changes {
    pub look: Vec<String>,
    pub routine: Vec<String>,
}

/// A part that couldn't be read in either snapshot is skipped, so a missing tool never looks like a change.
pub fn compare(old: &Shot, new: &Shot) -> Changes {
    let (mut look, mut routine) = (vec![], vec![]);
    if let (Some(a), Some(b)) = (&old.startup, &new.startup) {
        for (n, program) in b.iter().filter(|(n, _)| !a.contains_key(*n)) {
            let x = if program.is_empty() { tr!("no program named") } else { program.clone() };
            look.push(tr!("New: {n} starts by itself ({x})", n, x));
        }
        for (n, now) in b {
            if let Some(before) = a.get(n).filter(|before| *before != now) {
                look.push(tr!("Changed: {n} now starts {b} (it was {a})", n, b = now, a = before));
            }
        }
        routine.extend(a.keys().filter(|n| !b.contains_key(*n)).map(|n| tr!("Gone: {n} no longer starts by itself", n)));
    }
    if let (Some(a), Some(b)) = (&old.services, &new.services) {
        for n in b.difference(a) {
            (if OURS.is_match(n) { &mut routine } else { &mut look }).push(tr!("New: the service {n} starts by itself", n));
        }
        for n in a.difference(b) {
            (if GUARDS.is_match(n) { &mut look } else { &mut routine }).push(tr!("Gone: the service {n} no longer starts by itself", n));
        }
    }
    if let (Some(a), Some(b)) = (&old.ports, &new.ports) {
        let more = |here: &[String], than: &[String]| -> Vec<String> {
            here.iter().filter(|p| !than.iter().any(|q| number(q) == number(p))).cloned().collect()
        };
        look.extend(more(&b.outside, &a.outside).iter().map(|p| tr!("New: {p} listens for other computers", p)));
        routine.extend(more(&a.outside, &b.outside).iter().map(|p| tr!("Gone: {p} no longer listens for other computers", p)));
        routine.extend(more(&b.local, &a.local).iter().map(|p| tr!("New: {p}, only reachable from this PC", p)));
    }
    let count_packages = |n: usize| trn!("{n} package", "{n} packages", n);
    let count_apps = |n: usize| trn!("{n} Flatpak app", "{n} Flatpak apps", n);
    let both: [(_, _, &dyn Fn(usize) -> String); 2] = [(&old.packages, &new.packages, &count_packages), (&old.flatpaks, &new.flatpaks, &count_apps)];
    for (a, b, count) in both {
        let (Some(a), Some(b)) = (a, b) else { continue };
        let came: Vec<&str> = b.keys().filter(|n| !a.contains_key(*n)).map(String::as_str).collect();
        let went: Vec<&str> = a.keys().filter(|n| !b.contains_key(*n)).map(String::as_str).collect();
        let updated: Vec<&str> = b.iter().filter(|(n, v)| a.get(*n).is_some_and(|before| before != *v)).map(|(n, _)| n.as_str()).collect();
        for (title, names) in [(tr!("Installed"), came), (tr!("Removed"), went), (tr!("Updated"), updated)] {
            if !names.is_empty() {
                let more = if names.len() > 40 { tr!(" and {n} more", n = names.len() - 40) } else { String::new() };
                routine.push(format!("{title}: {}: {}{more}", count(names.len()), names[..names.len().min(40)].join(", ")));
            }
        }
    }
    for (mount, now) in &new.disks {
        let Some(before) = old.disks.get(mount) else { continue };
        let grown = now.used as i64 - before.used as i64;
        if grown.abs() < GIB {
            continue;
        }
        let (size, free) = (human(grown.abs()), human(now.size as i64 - now.used as i64));
        if grown > 0 {
            let much = grown as f64 > now.size as f64 / 10.0 || now.used as f64 > now.size as f64 * 0.85;
            (if much { &mut look } else { &mut routine }).push(tr!("{mount} grew by {size}: {free} free now", mount, size, free));
        } else {
            routine.push(tr!("{mount} shrank by {size}: {free} free now", mount, size, free));
        }
    }
    Changes { look, routine }
}

/// Parts that are in the old snapshot, but couldn't be read for the new one. In words.
fn gaps(old: &Shot, new: &Shot) -> Vec<String> {
    [
        (old.startup.is_some() && new.startup.is_none(), tr!("programs that start by themselves")),
        (old.services.is_some() && new.services.is_none(), tr!("services")),
        (old.ports.is_some() && new.ports.is_none(), tr!("open ports")),
        (old.packages.is_some() && new.packages.is_none(), tr!("packages")),
        (old.flatpaks.is_some() && new.flatpaks.is_none(), tr!("Flatpak apps")),
    ]
    .into_iter()
    .filter(|(gap, _)| *gap)
    .map(|(_, name)| name)
    .collect()
}

/// What isn't known because a program didn't answer. None: all was read.
pub fn not_read(old: &Shot, new: &Shot) -> Option<String> {
    let gaps = gaps(old, new);
    (!gaps.is_empty()).then(|| tr!("Couldn't be read this time, so nothing is known about: {list}.", list = gaps.join(", ")))
}

impl Shot {
    /// What couldn't be read is still compared with what was there before, the next time.
    fn fill(&mut self, last: &Shot) {
        self.startup = self.startup.take().or_else(|| last.startup.clone());
        self.services = self.services.take().or_else(|| last.services.clone());
        self.ports = self.ports.take().or_else(|| last.ports.clone());
        self.packages = self.packages.take().or_else(|| last.packages.clone());
        self.flatpaks = self.flatpaks.take().or_else(|| last.flatpaks.clone());
    }
}

// ---------- saving and showing ------------------------------------------------

impl Shot {
    fn to_json(&self) -> Value {
        json!({
            "time": self.time,
            "language": self.language,
            "startup": self.startup,
            "services": self.services,
            "ports": self.ports.as_ref().map(|p| json!({"outside": p.outside, "local": p.local})),
            "packages": self.packages,
            "flatpaks": self.flatpaks,
            "disks": self.disks.iter().map(|(mount, d)| (mount.clone(), json!([d.used, d.size]))).collect::<serde_json::Map<_, _>>(),
            "look": self.look,
        })
    }

    /// None: it isn't in a form that this version understands.
    fn from_json(value: &Value) -> Option<Shot> {
        /// A part of it that can be missing.
        fn part<T>(value: &Value, name: &str, read: impl Fn(&Value) -> Option<T>) -> Option<Option<T>> {
            match value.get(name) {
                None | Some(Value::Null) => Some(None),
                Some(part) => read(part).map(Some),
            }
        }
        let list = |v: &Value| v.as_array()?.iter().map(|x| x.as_str().map(String::from)).collect::<Option<Vec<String>>>();
        let names = |v: &Value| v.as_object()?.iter().map(|(k, x)| Some((k.clone(), x.as_str()?.to_string()))).collect::<Option<Names>>();
        let disk = |v: &Value| Some(Disk { used: v.get(0)?.as_u64()?, size: v.get(1)?.as_u64()? });
        Some(Shot {
            time: value.get("time")?.as_u64()?,
            language: value.get("language").and_then(Value::as_str).unwrap_or(words::ENGLISH).into(),
            startup: part(value, "startup", names)?,
            services: part(value, "services", list)?.map(|units| units.into_iter().collect()),
            ports: part(value, "ports", |v| Some(Ports { outside: list(v.get("outside")?)?, local: list(v.get("local")?)? }))?,
            packages: part(value, "packages", names)?,
            flatpaks: part(value, "flatpaks", names)?,
            disks: part(value, "disks", |v| v.as_object()?.iter().map(|(mount, d)| Some((mount.clone(), disk(d)?))).collect())?.unwrap_or_default(),
            look: part(value, "look", list)?.unwrap_or_default(),
        })
    }
}

/// When a file with a snapshot was made. It can be compressed.
fn moment(path: &Path, ends: &[&str]) -> Option<u64> {
    let name = path.file_name()?.to_str()?;
    ends.iter().find_map(|end| name.strip_suffix(end)).filter(|n| n.bytes().all(|b| b.is_ascii_digit()))?.parse().ok()
}

/// The oldest first.
pub fn saved(pc: &Pc) -> Vec<PathBuf> {
    let mut found: Vec<(u64, PathBuf)> =
        in_folder(&folder(pc)).into_iter().filter_map(|path| Some((moment(&path, &[".json", ".json.gz"])?, path))).collect();
    found.sort();
    found.into_iter().map(|(_, path)| path).collect()
}

/// Was it made while the clock was wrong? Or the clock is wrong now, so it isn't deleted for that.
fn ahead(pc: &Pc, path: &Path) -> bool {
    moment(path, &[".json", ".json.gz"]).is_some_and(|at| at as f64 > pc.now() + 86400.0)
}

/// None: it is damaged, or in another form. Then the one before it is used.
pub fn load(pc: &Pc, path: &Path) -> Option<Shot> {
    let text = if path.extension().is_some_and(|end| end == "gz") {
        let (code, out) = pc.run_for(10.0, ["gzip".as_ref(), "-dc".as_ref(), path.as_os_str()]);
        (code == 0).then(|| out.into_bytes())?
    } else {
        fs::read(path).ok()?
    };
    Shot::from_json(&serde_json::from_slice(&text).ok()?)
}

/// The snapshots that can be compared with one of now, the newest first. The names in one of another language are other names.
pub fn earlier(pc: &Pc) -> impl Iterator<Item = Shot> {
    let paths = saved(pc).into_iter().rev().filter(|path| !ahead(pc, path));
    paths.filter_map(|path| load(pc, &path)).filter(|shot| shot.language == words::current())
}

pub fn write(pc: &Pc, shot: &Shot) -> io::Result<()> {
    let folder = folder(pc);
    DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
    let part = folder.join(format!("{}.part", shot.time));
    let done = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&part);
    let done = done.and_then(|mut file| file.write_all(shot.to_json().to_string().as_bytes()));
    if let Err(e) = done.and_then(|()| fs::rename(&part, folder.join(format!("{}.json", shot.time)))) {
        let _ = fs::remove_file(&part); // the disk is full: don't make it worse
        return Err(e);
    }
    let (mut order, good): (Vec<_>, Vec<_>) = saved(pc).into_iter().partition(|path| ahead(pc, path));
    order.extend(good);
    let too_many = order.len().saturating_sub(KEEP);
    // and what stayed behind when the app was ended while it wrote
    let halves = in_folder(&folder).into_iter().filter(|path| moment(path, &[".part"]).is_some_and(|at| at.abs_diff(shot.time) > 3600));
    for old in order.into_iter().take(too_many).chain(halves) {
        let _ = fs::remove_file(old);
    }
    Ok(())
}

pub fn check(pc: &Pc, system: &System) -> Report {
    check_with(pc, take(pc, system))
}

fn when(moment: u64) -> String {
    date(moment as f64, "%Y-%m-%d %H:%M")
}

fn block(title: String, lines: &[String]) -> Option<String> {
    (!lines.is_empty()).then(|| title + &lines.iter().map(|x| format!("  {x}")).collect::<Vec<_>>().join("\n"))
}

fn check_with(pc: &Pc, mut now: Shot) -> Report {
    let title = tr!("What changed?");
    let earlier: Vec<Shot> = earlier(pc).collect();
    // a full disk must not hide the comparison itself
    let Some(last) = earlier.first() else {
        return match write(pc, &now) {
            Err(e) => Report::new(title, Mark::Info, tr!("The first look couldn't be saved, so there is nothing to compare with yet"))
                .details(tr!("This look couldn't be saved ({reason}).", reason = reason(&e))),
            Ok(()) => Report::new(title, Mark::Info, tr!("First look saved. The next check-up shows what changed since this one")).details(tr!(
                "Each check-up will compare programs that start by themselves, services, open ports, packages and disk use.\nThe snapshots stay on \
                 this PC, in {folder}. They hold names, never full commands. The last {keep} are kept.",
                folder = pc.shown(&folder(pc)),
                keep = KEEP
            )),
        };
    };
    let Changes { look, routine } = compare(last, &now);
    now.look.clone_from(&look);
    let gap = not_read(last, &now);
    now.fill(last);
    let problem = write(pc, &now).err();
    let history: Vec<String> = earlier
        .iter()
        .filter(|shot| !shot.look.is_empty())
        .map(|shot| format!("  {}\n{}", when(shot.time), shot.look.iter().map(|x| format!("    {x}")).collect::<Vec<_>>().join("\n")))
        .collect();
    let blocks = [
        gap.clone(),
        block(tr!("Worth a look. If you did this yourself, or it came with an app you installed, it's fine:\n"), &look),
        block(tr!("Routine:\n"), &routine),
        (!history.is_empty()).then(|| tr!("Worth a look in earlier check-ups:\n") + &history.join("\n")),
    ];
    let mut details = blocks.into_iter().flatten().collect::<Vec<_>>().join("\n\n");
    if let Some(e) = problem {
        details += &tr!("\n\nThis look couldn't be saved ({reason}), so the next one compares with an older one.", reason = reason(&e));
    }
    let since = tr!("since {time}", time = when(last.time));
    let small = trn!("{n} routine change", "{n} routine changes", routine.len());
    let (mark, words) = match (look.is_empty(), routine.is_empty()) {
        (true, true) => (Mark::Ok, tr!("Nothing")),
        (true, false) => (Mark::Ok, small),
        (false, no_more) => {
            let more = if no_more { String::new() } else { tr!(" and {small}", small) };
            (Mark::Warn, trn!("{n} thing worth a look", "{n} things worth a look", look.len()) + &more)
        }
    };
    if gap.is_some() {
        let mark = if mark == Mark::Ok { Mark::Info } else { mark };
        return Report::new(title, mark, tr!("{words} {since}, but not everything could be read", words, since)).details(details);
    }
    Report::new(title, mark, format!("{words} {since}")).details(details)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const G: u64 = 1 << 30;
    const NOW: u64 = 1_790_000_000;

    fn pairs(all: &[(&str, &str)]) -> Option<Names> {
        Some(all.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect())
    }
    fn units(all: &[&str]) -> Option<BTreeSet<String>> {
        Some(all.iter().map(|s| s.to_string()).collect())
    }
    fn open(outside: &[&str], local: &[&str]) -> Option<Ports> {
        let list = |all: &[&str]| all.iter().map(|s| s.to_string()).collect();
        Some(Ports { outside: list(outside), local: list(local) })
    }
    fn disk(used: u64) -> BTreeMap<String, Disk> {
        BTreeMap::from([("/".into(), Disk { used: used * G, size: 4000 * G })])
    }
    fn shot() -> Shot {
        Shot {
            time: 1000,
            language: "en".into(),
            startup: pairs(&[("chat", "/usr/bin/chat")]),
            services: units(&["firewalld.service", "sshd.service"]),
            ports: open(&["udp port 5353 firefox"], &["tcp port 631 (a system service)"]),
            packages: pairs(&[("bash", "5.3-1"), ("vim", "9-1")]),
            flatpaks: pairs(&[]),
            disks: disk(500),
            look: vec![],
        }
    }
    fn compared(new: Shot) -> (Vec<String>, Vec<String>) {
        let Changes { look, routine } = compare(&shot(), &new);
        (look, routine)
    }
    fn pretend() -> (Pc, tempfile::TempDir) {
        let folder = tempfile::tempdir().unwrap();
        (Pc::pretend(folder.path()).at(NOW as f64), folder)
    }

    #[test]
    fn the_same() {
        assert_eq!(compared(shot()), (vec![], vec![]));
    }

    #[test]
    fn sorting() {
        let (look, routine) = compared(Shot {
            startup: pairs(&[("odd", "/tmp/x")]),
            services: units(&["sshd.service", "new.service"]),
            ports: open(&["udp port 5353 (a system service)", "tcp port 22 sshd"], &[]),
            packages: pairs(&[("bash", "5.3-2"), ("nano", "8-1")]),
            disks: disk(560),
            ..shot()
        });
        assert_eq!(
            look,
            [
                "New: odd starts by itself (/tmp/x)",
                "New: the service new.service starts by itself",
                "Gone: the service firewalld.service no longer starts by itself",
                "New: tcp port 22 sshd listens for other computers"
            ]
        );
        assert_eq!(
            routine,
            [
                "Gone: chat no longer starts by itself",
                "Installed: 1 package: nano",
                "Removed: 1 package: vim",
                "Updated: 1 package: bash",
                "/ grew by 60.0 GB: 3.4 TB free now"
            ]
        );
        let (look, routine) = compared(Shot { startup: pairs(&[("chat", "/tmp/chat"), ("x", "")]), disks: disk(490), ..shot() });
        assert_eq!(look, ["New: x starts by itself (no program named)", "Changed: chat now starts /tmp/chat (it was /usr/bin/chat)"]);
        assert_eq!(routine, ["/ shrank by 10.0 GB: 3.4 TB free now"]);
    }

    #[test]
    fn many_packages() {
        let many: Names = (10..55).map(|n| (format!("p{n}"), "1".to_string())).collect();
        let (_, routine) = compared(Shot { flatpaks: Some(many), ..shot() });
        assert!(routine[0].starts_with("Installed: 45 Flatpak apps: p10, p11") && routine[0].ends_with("p49 and 5 more"), "{routine:?}");
    }

    /// Saving a schedule makes two timers. They are named, but not as something strange. Look-alikes still are.
    #[test]
    fn our_own_schedule_is_routine() {
        let own = ["tux-crew-1000.timer", "tux-crew-schedule.timer (your session)"];
        let mut new = shot();
        new.services.as_mut().unwrap().extend(own.iter().chain(&["tux-crew-evil.timer", "tux-crew-1000.service"]).map(|s| s.to_string()));
        let (look, routine) = compared(new);
        assert_eq!(routine, own.map(|n| format!("New: the service {n} starts by itself")));
        assert_eq!(look, ["tux-crew-1000.service", "tux-crew-evil.timer"].map(|n| format!("New: the service {n} starts by itself")));
    }

    #[test]
    fn much_growth_and_nearly_full() {
        assert!(compared(Shot { disks: disk(1000), ..shot() }).0[0].contains("grew"));
        let nearly = compare(&Shot { disks: disk(3490), ..shot() }, &Shot { disks: disk(3500), ..shot() });
        assert!(nearly.look[0].contains("grew"));
    }

    #[test]
    fn a_missing_tool_is_no_change() {
        let gone = Shot { services: None, ports: None, packages: None, flatpaks: None, ..shot() };
        assert_eq!((compare(&shot(), &gone), compare(&gone, &shot())), (Changes::default(), Changes::default()));
    }

    /// A list that couldn't be read once is no reason to forget it: the next look compares with it.
    #[test]
    fn what_couldnt_be_read_is_said_and_not_forgotten() {
        let gone = Shot { services: None, packages: None, ..shot() };
        assert_eq!(not_read(&shot(), &gone).unwrap(), "Couldn't be read this time, so nothing is known about: services, packages.");
        assert_eq!((not_read(&shot(), &shot()), not_read(&gone, &shot())), (None, None));
        let mut now = Shot { time: 2000, ports: open(&[], &[]), ..gone };
        now.fill(&shot());
        assert_eq!((&now.services, &now.packages), (&shot().services, &shot().packages));
        assert_eq!((now.time, now.ports), (2000, open(&[], &[])));
    }

    #[test]
    fn no_secrets_are_saved() {
        let item = |(name, command): (&str, &str)| StartupItem { name: name.into(), command: command.into(), odd: false };
        let items = [
            ("scheduled with cron", "TOKEN=hunter2 /usr/bin/backup --password hunter2"),
            ("scheduled with cron", "/usr/bin/backup --other hunter2"),
            ("app", "\"/opt/My App/app\" --key=hunter2"),
            ("x", "env API=hunter2 /bin/x"),
            ("empty", ""),
            ("a.timer", "/usr/bin/sync-it"), // in the list of services already
        ];
        let cron = [("scheduled with cron: backup", "/usr/bin/backup"), ("scheduled with cron: backup (2)", "/usr/bin/backup")];
        let expected = [cron[0], cron[1], ("app", "/opt/My App/app"), ("x", "/bin/x"), ("empty", "")];
        assert_eq!(Some(programs(items.map(item).into())), pairs(&expected));
    }

    /// Everything that a snapshot holds, on a PC where the commands are full of passwords.
    #[test]
    fn a_whole_snapshot() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).at(NOW as f64).programs(&[
            ("crontab -l", 0, "5 4 * * * KEY=hunter2 /usr/bin/other --key hunter2"),
            ("systemctl list-unit-files", 0, "sshd.service enabled enabled\n\n"),
            ("systemctl --user list-unit-files", 0, "mine.timer enabled"),
            (
                "ss",
                0,
                "udp UNCONN 0 0 0.0.0.0:5353 0.0.0.0:* users:((\"firefox\",pid=1,fd=1))\nudp UNCONN 0 0 0.0.0.0:41234 0.0.0.0:*\ntcp LISTEN 0 0 \
                 [::1]:631 [::]:*",
            ),
            ("rpm", 0, "kernel 7.1-1\nkernel 7.0-1\ngpg-pubkey a-b\nbash 5-1\nodd"),
            ("flatpak", 0, "org.example.A\t1.2\norg.example.B"),
            (
                "df",
                0,
                "Filesystem Type 1B-blocks Used Mounted on\n/dev/a btrfs 100 40 /\n/dev/a btrfs 100 40 /home\ntmpfs tmpfs 9 1 /run\n/dev/b ext4 50 \
                 10 /mnt/my disk\n/dev/c squashfs 5 5 /snap\n/dev/d ext4 - - /odd",
            ),
        ]);
        let desktop = pc.config_home().join("autostart/chat.desktop");
        fs::create_dir_all(desktop.parent().unwrap()).unwrap();
        fs::write(desktop, "[Desktop Entry]\nExec=env T=hunter2 /usr/bin/chat --password hunter2\n").unwrap();
        let system = System { pm: Pm::Dnf, ..System::default() };
        let taken = take(&pc, &system);
        let two = |used, size| Disk { used, size };
        assert_eq!(
            taken,
            Shot {
                time: NOW,
                language: "en".into(),
                startup: pairs(&[("chat", "/usr/bin/chat"), ("scheduled with cron: other", "/usr/bin/other")]),
                services: units(&["mine.timer (your session)", "sshd.service"]),
                ports: open(&["udp port 5353 firefox"], &["tcp port 631 (a system service)"]),
                packages: pairs(&[("bash", "5-1"), ("kernel", "7.0-1, 7.1-1")]),
                flatpaks: pairs(&[("org.example.A", "1.2"), ("org.example.B", "")]),
                disks: BTreeMap::from([("/".into(), two(40, 100)), ("/mnt/my disk".into(), two(10, 50))]),
                look: vec![],
            }
        );
        assert_eq!(check(&pc, &system).status, Mark::Info);
        let text = fs::read_to_string(&saved(&pc)[0]).unwrap();
        assert!(!text.contains("hunter2"), "{text}");
        assert_eq!(load(&pc, &saved(&pc)[0]), Some(taken));
        let now = Now { pc: &pc, pm: Pm::Dnf };
        assert_eq!(Snapshot::disks(&now), [("/".to_string(), 40, 100), ("/mnt/my disk".into(), 10, 50)]);
        assert_eq!((now.packages().unwrap().len(), now.flatpaks().unwrap().len()), (2, 2));
    }

    /// One that stays at its version on purpose is still installed.
    #[test]
    fn packages_of_debian() {
        let folder = tempfile::tempdir().unwrap();
        let rows = "ii  bash 5.3-1\nhi  linux-image 7.1\nrc  old 1\niiR half 2\nun  none";
        let pc = Pc::pretend(folder.path()).programs(&[("dpkg-query", 0, rows)]);
        assert_eq!(packages(&pc, Pm::Apt), pairs(&[("bash", "5.3-1"), ("linux-image", "7.1"), ("half", "2")]));
        assert_eq!((packages(&pc, Pm::Pacman), packages(&pc, Pm::None), flatpaks(&pc), ports(&pc)), (None, None, None, None));
    }

    /// Half an answer must not make everything look new the next time.
    #[test]
    fn services_of_a_session_that_does_not_answer() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).programs(&[("systemctl", 0, "sshd.service enabled"), ("systemctl --user", 1, "")]);
        assert_eq!(services(&pc), None);
    }

    /// The name of the program can't always be seen, and several use the port of Bonjour.
    #[test]
    fn a_port_is_its_number() {
        for (text, start) in [("udp port 5353 firefox", "udp port 5353"), ("UDP-Port 5353 (ein Dienst 2)", "UDP-Port 5353"), ("odd", "odd"), ("", "")]
        {
            assert_eq!(number(text), start);
        }
        let look = |lines: &str| {
            let folder = tempfile::tempdir().unwrap();
            ports(&Pc::pretend(folder.path()).programs(&[("ss", 0, lines)]))
        };
        let first = "udp UNCONN 0 0 0.0.0.0:5353 0.0.0.0:* users:((\"firefox\",pid=1,fd=1))";
        let more =
            "udp UNCONN 0 0 0.0.0.0:5353 0.0.0.0:* users:((\"chrome\",pid=2,fd=1))\ntcp LISTEN 0 0 0.0.0.0:53 0.0.0.0:* users:((\"dns\",pid=3,fd=1))";
        let found = compare(&Shot { ports: look(first), ..shot() }, &Shot { ports: look(&format!("{first}\n{more}")), ..shot() });
        assert_eq!((found.look, found.routine), (vec!["New: tcp port 53 dns listens for other computers".to_string()], vec![]));
    }

    #[test]
    fn rounds() {
        let (pc, _folder) = pretend();
        let (mut clock, shared) = (NOW - 5000, &pc);
        let mut look = |startup: &[(&str, &str)]| {
            clock += 100;
            check_with(shared, Shot { time: clock, startup: pairs(startup), ..shot() })
        };
        let (usual, more) = ([("chat", "/usr/bin/chat")], [("chat", "/usr/bin/chat"), ("odd", "/tmp/x")]);
        let r = look(&usual);
        assert_eq!(r.status, Mark::Info);
        assert!(r.details.contains("in /home/alex/.local/share/tux-crew/snapshots. They hold names"), "{}", r.details);
        assert!(look(&usual).summary.starts_with("Nothing since"));
        let r = look(&more);
        assert_eq!(r.status, Mark::Warn);
        assert!(r.summary.starts_with("1 thing worth a look since "), "{}", r.summary);
        let r = look(&more); // looked again: no longer new, but still in the history
        assert_eq!(r.status, Mark::Ok);
        assert!(r.details.contains("earlier check-ups") && r.details.contains("odd starts by itself"), "{}", r.details);
        fs::write(saved(shared).last().unwrap(), "damaged").unwrap();
        assert_eq!(look(&more).status, Mark::Ok);
        (0..15).for_each(|_| drop(look(&more)));
        let files = saved(shared);
        assert_eq!(files.len(), KEEP);
        assert_eq!(files[0].metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(folder(shared).metadata().unwrap().permissions().mode() & 0o777, 0o700);
    }

    /// Made while the clock was wrong. It must not be what everything is compared with until then.
    #[test]
    fn a_look_from_the_future() {
        let (pc, _folder) = pretend();
        write(&pc, &Shot { time: NOW - 500, ..shot() }).unwrap();
        write(&pc, &Shot { time: NOW + 9 * 365 * 86400, startup: pairs(&[]), ..shot() }).unwrap();
        for n in 0..KEEP as u64 + 3 {
            let r = check_with(&pc, Shot { time: NOW - 100 + n, ..shot() });
            assert!(r.status == Mark::Ok && r.summary.starts_with("Nothing since"), "{n}: {r:?}");
        }
        let left: Vec<_> = saved(&pc).iter().map(|path| moment(path, &[".json"]).unwrap()).collect();
        assert_eq!(left, (3..KEEP as u64 + 3).map(|n| NOW - 100 + n).collect::<Vec<_>>());
    }

    #[test]
    fn snapshots_from_another_time() {
        let (pc, _folder) = pretend();
        write(&pc, &Shot { time: 1_000_000_001, ..shot() }).unwrap();
        let put = |name: &str, text: &str| fs::write(folder(&pc).join(name), text).unwrap();
        put("1000000002.json", r#"{"time": 1000000002, "startup": ["other", "form"], "services": 5, "disks": []}"#);
        put("1000000003.json", r#"{"time": 1000000003, "language": "de", "startup": {}}"#); // it holds German words
        put("notes.json", "{}");
        let r = check_with(&pc, shot());
        assert!(r.status == Mark::Ok && r.summary.starts_with("Nothing since 2001-09-0"), "{r:?}");
        assert!(folder(&pc).join("notes.json").exists());
    }

    /// Those that the app wrote under its older name.
    #[test]
    fn packed_snapshots() {
        let (pc, _folder) = pretend();
        let pc = pc.with_env("PATH", "/usr/bin:/bin");
        write(&pc, &Shot { packages: None, ..shot() }).unwrap();
        let path = saved(&pc).remove(0);
        assert!(std::process::Command::new("gzip").arg(&path).status().unwrap().success());
        assert!(saved(&pc)[0].to_str().unwrap().ends_with("/1000.json.gz"));
        assert!(check_with(&pc, Shot { time: 2000, ..shot() }).summary.starts_with("Nothing since"));
    }

    #[test]
    fn a_full_disk() {
        let (pc, _folder) = pretend();
        fs::create_dir_all(names::data(&pc)).unwrap();
        fs::write(folder(&pc), "").unwrap(); // stands for any reason
        let r = check_with(&pc, shot());
        assert!(r.summary.starts_with("The first look couldn't be saved") && r.details.contains("(File exists)"), "{r:?}");
        fs::remove_file(folder(&pc)).unwrap();
        write(&pc, &shot()).unwrap();
        fs::create_dir_all(folder(&pc).join("2000.json/x")).unwrap();
        let r = check_with(&pc, Shot { time: 2000, startup: pairs(&[]), ..shot() });
        assert_eq!((r.status, r.summary.starts_with("1 routine change since")), (Mark::Ok, true));
        assert!(r.details.contains("couldn't be saved (Is a directory), so the next one compares with an older one."), "{}", r.details);
        assert!(!folder(&pc).join("2000.part").exists());
    }

    #[test]
    fn what_was_only_half_written_goes() {
        let (pc, _folder) = pretend();
        write(&pc, &shot()).unwrap();
        for name in ["5.part", "2100.part", "notes.part"] {
            fs::write(folder(&pc).join(name), "").unwrap();
        }
        write(&pc, &Shot { time: 5000, ..shot() }).unwrap();
        let left: Vec<_> = in_folder(&folder(&pc)).iter().map(|p| p.file_name().unwrap().to_str().unwrap().to_string()).collect();
        assert_eq!(left, ["1000.json", "2100.part", "5000.json", "notes.part"]);
    }
}
