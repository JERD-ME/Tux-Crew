// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What a running step is doing, whether it is still alive, and what a run did in the end.
//!
//! Everything is read from /proc, which shows the names and processor time of the admin's programs to every user.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use regex::Regex;

use crate::managers;
use crate::names;
use crate::pc::{Emit, Pc};
use crate::report::Report;
use crate::step::{self, Fix, Mark};
use crate::term::Screen;
use crate::text::human;
use crate::tr;

/// Clock ticks in a second, the unit of time in /proc.
pub fn tick() -> f64 {
    static TICK: LazyLock<f64> = LazyLock::new(|| {
        // SAFETY: only asks for a number
        let n = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        if n > 0 { n as f64 } else { 100.0 }
    });
    *TICK
}

// ---------- processes ---------------------------------------------------------

/// Reads a small file of the kernel into a buffer that is used again for the next one. False: it can't be read, and the buffer is empty.
pub fn read_into(path: &Path, buffer: &mut Vec<u8>) -> bool {
    use std::io::Read;
    #[cfg(test)]
    crate::hwinfo::fake::note(path);
    buffer.clear();
    let Ok(mut file) = std::fs::File::open(path) else { return false };
    loop {
        let begun = buffer.len();
        buffer.resize(begun + 4096, 0);
        match file.read(&mut buffer[begun..]) {
            Ok(0) => {
                buffer.truncate(begun);
                return true;
            }
            Ok(n) => buffer.truncate(begun + n),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => buffer.truncate(begun),
            Err(_) => {
                buffer.clear();
                return false;
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Process {
    pub pid: i32,
    pub parent: i32,
    pub name: String,
    pub state: char,
    pub terminal: i64,
    /// Processor time, in clock ticks.
    pub cpu: u64,
    /// In clock ticks after the PC started. With the pid it means one process for ever.
    pub started: u64,
}

impl Process {
    /// From the text of /proc/<pid>/stat.
    pub fn of(pid: i32, stat: &[u8]) -> Option<Process> {
        // the name can hold spaces and brackets
        let (open, close) = (stat.iter().position(|&b| b == b'(')?, stat.iter().rposition(|&b| b == b')')?);
        let name = String::from_utf8_lossy(stat.get(open + 1..close)?).into_owned();
        let mut rest = std::str::from_utf8(stat.get(close + 1..)?).ok()?.split_ascii_whitespace();
        let state = rest.next()?.chars().next()?;
        let parent = rest.next()?.parse().ok()?;
        let terminal = rest.nth(2)?.parse().ok()?;
        let cpu = rest.nth(6)?.parse::<u64>().ok()? + rest.next()?.parse::<u64>().ok()?;
        let started = rest.nth(6)?.parse().ok()?;
        Some(Process { pid, parent, name, state, terminal, cpu, started })
    }

    pub fn args(&self, pc: &Pc) -> Vec<String> {
        let text = pc.read(format!("/proc/{}/cmdline", self.pid)).unwrap_or_default();
        let text = text.trim_end_matches('\0');
        if text.is_empty() { vec![] } else { text.split('\0').map(String::from).collect() }
    }

    /// Its name and what it was told to do, such as "dnf upgrade".
    pub fn command(&self, pc: &Pc) -> String {
        let word =
            |a: &String| a.len() > 1 && a.starts_with(|c: char| c.is_ascii_lowercase()) && a.bytes().all(|b| b.is_ascii_lowercase() || b == b'-');
        let verb = self.args(pc).into_iter().skip(1).find(word).unwrap_or_default();
        format!("{} {verb}", self.name).trim().into()
    }

    /// For how long it has been running.
    pub fn seconds(&self, pc: &Pc) -> u64 {
        (uptime(pc) - self.started as f64 / tick()).max(0.0) as u64
    }
}

/// Seconds since the PC started.
pub fn uptime(pc: &Pc) -> f64 {
    pc.read("/proc/uptime").and_then(|t| t.split_whitespace().next()?.parse().ok()).unwrap_or(0.0)
}

/// The numbers of all processes.
pub fn pids(pc: &Pc) -> Vec<i32> {
    let found = std::fs::read_dir(pc.path("/proc")).map(|d| d.flatten().filter_map(|f| f.file_name().to_str()?.parse().ok()).collect());
    let mut found: Vec<i32> = found.unwrap_or_default();
    found.sort_unstable();
    found
}

pub fn processes(pc: &Pc) -> BTreeMap<i32, Process> {
    let mut buffer = Vec::new();
    let read = |pid| read_into(&pc.path(format!("/proc/{pid}/stat")), &mut buffer).then(|| Process::of(pid, &buffer)).flatten();
    pids(pc).into_iter().filter_map(read).map(|p| (p.pid, p)).collect() // some have ended meanwhile
}

/// A program of the admin on this PC. Not one of a container's admin, which works on the packages in there.
pub fn by_admin(pc: &Pc, pid: i32) -> bool {
    let Some(status) = pc.read(format!("/proc/{pid}/status")) else { return false };
    let contained = status.lines().find_map(|l| l.strip_prefix("NSpid:")).is_some_and(|numbers| numbers.split_whitespace().count() > 1);
    !contained && pc.path(format!("/proc/{pid}")).metadata().is_ok_and(|m| m.uid() == 0)
}

const DRIVER: [&str; 13] =
    ["cc1", "cc1plus", "gcc", "ld", "ld.bfd", "objtool", "make", "modpost", "rpmbuild", "akmods", "akmodsbuild", "dkms", "conftest.sh"];

/// Work that is silent or slow, in plain words. The first match counts, so the more telling ones come first.
fn work(names: &HashSet<&str>) -> Option<String> {
    let any = |programs: &[&str]| programs.iter().any(|p| names.contains(p));
    Some(if any(&["dracut", "mkinitcpio", "update-initramf", "mkinitramfs", "dracut-install"]) {
        tr!("building the boot image")
    } else if any(&["grub2-mkconfig", "grub-mkconfig", "grubby", "kernel-install", "sdbootutil", "update-grub", "os-prober"]) {
        tr!("updating the boot menu")
    } else if any(&["semodule", "load_policy", "secilc"]) {
        tr!("loading the SELinux rules")
    } else if any(&["restorecon", "setfiles", "fixfiles"]) {
        tr!("setting SELinux labels on files")
    } else if any(&["depmod"]) {
        tr!("listing the kernel's modules")
    } else if any(&["mandb", "mandb_nocache"]) {
        tr!("updating the list of manual pages")
    } else if any(&["fc-cache"]) {
        tr!("updating the list of fonts")
    } else if any(&["gtk-update-icon", "gtk4-update-ico", "update-desktop-", "update-mime-dat", "glib-compile-sc"]) {
        tr!("updating icons and file types")
    } else if any(&["ldconfig"]) {
        tr!("updating the list of libraries")
    } else if any(&["systemctl", "systemd-tmpfile", "systemd-sysuser", "udevadm"]) {
        tr!("setting up system services")
    } else if any(&["snap"]) {
        tr!("changing Snap packages")
    } else if any(&["journalctl"]) {
        tr!("working on the system log")
    } else if any(&["fwupdmgr"]) {
        tr!("working on firmware")
    } else if any(&["btrfs"]) {
        tr!("reading the disk")
    } else {
        return None;
    })
}

/// What these processes are doing, or nothing when their own output says it best.
pub fn describe(pc: &Pc, tree: &[&Process]) -> String {
    static KERNEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b([0-9]+\.[0-9]+\.[0-9]+-[\w.+~-]*\w)").expect("a pattern"));
    let builds = |p: &&&Process| DRIVER.contains(&p.name.as_str());
    if tree.iter().any(|p| builds(&p)) {
        let words: Vec<String> = tree.iter().filter(builds).map(|p| p.args(pc).join(" ")).collect();
        let what = if words.iter().any(|w| w.contains("nvidia")) { tr!("the NVIDIA driver") } else { tr!("a driver") };
        return match words.iter().find_map(|w| KERNEL.find(w)) {
            Some(kernel) => tr!("building {what} for kernel {kernel}", what, kernel = kernel.as_str()),
            None => tr!("building {what}", what),
        };
    }
    work(&tree.iter().map(|p| p.name.as_str()).collect()).unwrap_or_default()
}

/// Follows the processes of one step.
pub struct Watch {
    root: i32,
    admin: bool,
    from_start: u64,
    /// The last sign of life.
    pub alive: Instant,
    pub words: String,
    /// It takes several minutes.
    pub long: bool,
    /// When this work began.
    pub since: Instant,
    before: HashMap<i32, u64>,
}

impl Watch {
    /// The process that the step belongs to.
    pub fn root(&self) -> i32 {
        self.root
    }

    /// Seconds without any sign of life.
    pub const STALLED: u64 = 180;

    pub fn new(pc: &Pc, root: i32, admin: bool, now: Instant) -> Watch {
        let from_start = ((uptime(pc) - 1.0) * tick()).max(0.0) as u64;
        Watch { root, admin, from_start, alive: now, words: String::new(), long: false, since: now, before: HashMap::new() }
    }

    fn tree<'a>(&self, pc: &Pc, everything: &'a BTreeMap<i32, Process>) -> Vec<&'a Process> {
        let mut children: HashMap<i32, Vec<&Process>> = HashMap::new();
        for p in everything.values() {
            children.entry(p.parent).or_default().push(p);
        }
        let mut todo = children.get(&self.root).cloned().unwrap_or_default();
        if self.admin {
            // driver builds can run as a system service, outside the step's own processes
            let outside = |p: &&Process| {
                p.started >= self.from_start && ["akmods", "akmodsbuild", "dkms", "dracut"].contains(&p.name.as_str()) && by_admin(pc, p.pid)
            };
            todo.extend(everything.values().filter(outside));
        }
        let (mut seen, mut found) = (HashSet::new(), vec![]);
        while let Some(p) = todo.pop() {
            if seen.insert(p.pid) {
                found.push(p);
                todo.extend(children.get(&p.pid).into_iter().flatten());
            }
        }
        found
    }

    /// output: when the step last printed something. Says whether the kind of work changed.
    pub fn look(&mut self, pc: &Pc, now: Instant, output: Instant) -> bool {
        let everything = processes(pc);
        let tree = self.tree(pc, &everything);
        let cpu: HashMap<i32, u64> = tree.iter().map(|p| (p.pid, p.cpu)).collect();
        let used: u64 =
            if self.before.is_empty() { 0 } else { cpu.iter().map(|(pid, n)| n.saturating_sub(self.before.get(pid).copied().unwrap_or(0))).sum() };
        // processor time, new processes and waiting for the disk are signs of life
        if used >= 2 || cpu.keys().any(|pid| !self.before.contains_key(pid)) || tree.iter().any(|p| p.state == 'D') {
            self.alive = now;
        }
        self.alive = self.alive.max(output);
        self.before = cpu;
        self.long = tree.iter().any(|p| DRIVER.contains(&p.name.as_str()));
        let words = describe(pc, &tree);
        let changed = words != self.words;
        if changed {
            (self.words, self.since) = (words, now);
        }
        changed
    }

    /// For how many seconds there was no sign of life, once that is long enough to mention.
    pub fn stalled(&self, now: Instant) -> Option<u64> {
        Some(now.saturating_duration_since(self.alive).as_secs()).filter(|quiet| *quiet >= Self::STALLED)
    }
}

// ---------- other package managers ---------------------------------------------

/// The process and those above it, up to the first. Two that name each other as parent don't make it endless.
fn line_up<'a>(p: &'a Process, everything: &'a BTreeMap<i32, Process>) -> impl Iterator<Item = &'a Process> {
    std::iter::successors(Some(p), |p| everything.get(&p.parent)).take(everything.len() + 1)
}

/// Another package manager of the system that runs now, except those under the given processes.
pub fn other_manager(pc: &Pc, mine: &BTreeSet<i32>) -> Option<String> {
    let everything = processes(pc);
    let works = |p: &Process| {
        managers::is_manager(&p.name) && !managers::only_looks(&p.name, &p.args(pc))
            || managers::is_service(&p.name) && managers::holds_a_lock(pc, p.pid)
    };
    let other = |p: &&Process| works(p) && !line_up(p, &everything).any(|up| mine.contains(&up.pid)) && by_admin(pc, p.pid);
    let first = everything.values().filter(other).min_by_key(|p| p.started)?;
    Some(tr!("\"{command}\" ({time} old)", command = first.command(pc), time = minutes(first.seconds(pc) as f64)))
}

/// A step that an earlier window started and that still runs: the program, and for how many seconds. helper: the process of our own admin
/// helper, if there is one.
pub fn left_over(pc: &Pc, helper: Option<i32>) -> Option<(String, u64)> {
    let everything = processes(pc);
    for p in everything.values().filter(|p| managers::is_manager(&p.name) && by_admin(pc, p.pid)) {
        for up in line_up(p, &everything).take_while(|up| up.pid > 1 && Some(up.pid) != helper) {
            // it shows by the folder that it runs from, or by the name of the app as its last word
            let args = up.args(pc);
            let has_folder = || args.windows(2).any(|w| w[0] == "--session" && w[1].contains(&format!("/{}.", names::ID)));
            if args.last().is_some_and(|a| a == names::NAME || a == names::OTHER_NAME) || has_folder() {
                return Some((p.command(pc), p.seconds(pc)));
            }
        }
    }
    None
}

/// "45 s", "3 min 5 s", "12 min", "2 h 5 min"
pub fn minutes(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    match seconds {
        0..60 => format!("{seconds} s"),
        60..600 => tr!("{seconds} min {seconds2} s", seconds = seconds / 60, seconds2 = seconds % 60),
        600..3600 => tr!("{seconds} min", seconds = seconds / 60),
        _ => tr!("{seconds} h {seconds2} min", seconds = seconds / 3600, seconds2 = seconds % 3600 / 60),
    }
}

// ---------- the summary ---------------------------------------------------------

/// Steps that change which programs are there.
#[rustfmt::skip]
pub const PACKAGE_STEPS: [&str; 15] = [
    "unneeded", "kernels", "upgrade", "nvidia", "flatpak-unused", "flatpak-update", "snap-old", "uninstall", "uninstall-snap", "flatpak-uninstall",
    "install", "flatpak-app", "flatpak-install", "snap-app", "earlier",
];

/// How a step ended, for the summary.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub title: String,
    pub kind: Mark,
    pub words: String,
    pub seconds: f64,
    /// The last thing it said, when it failed.
    pub why: String,
    /// An admin step that replaced or deleted system files, which restore points still hold.
    pub holds: bool,
}

impl Step {
    pub fn new(title: impl Into<String>, kind: Mark, words: impl Into<String>, seconds: f64) -> Step {
        Step { title: title.into(), kind, words: words.into(), seconds, why: String::new(), holds: false }
    }
}

/// What can be compared before and after a run. The module `changes` knows how to find it out.
pub trait Snapshot {
    /// Mount point, used and size in bytes, once for each file system.
    fn disks(&self) -> Vec<(String, u64, u64)>;
    /// Name and version. None: they can't be listed.
    fn packages(&self) -> Option<BTreeMap<String, String>>;
    fn flatpaks(&self) -> Option<BTreeMap<String, String>>;
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// Mount point and free bytes.
    pub disks: Vec<(String, i64)>,
    pub packages: Option<BTreeMap<String, String>>,
    pub flatpaks: Option<BTreeMap<String, String>>,
}

pub fn state(pc: &Pc, from: &dyn Snapshot, packages: bool) -> State {
    // btrfs only counts freed space after it has written this down
    pc.run_for(30.0, ["sync".as_ref(), "-f".as_ref(), pc.home.as_os_str()]);
    State {
        disks: from.disks().into_iter().map(|(mount, used, size)| (mount, size as i64 - used as i64)).collect(),
        packages: if packages { from.packages() } else { None },
        flatpaks: if packages { from.flatpaks() } else { None },
    }
}

/// What changed, one line for each package.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PackageChanges {
    pub updated: Vec<String>,
    pub installed: Vec<String>,
    pub removed: Vec<String>,
}

impl PackageChanges {
    pub fn is_empty(&self) -> bool {
        self.updated.is_empty() && self.installed.is_empty() && self.removed.is_empty()
    }

    pub fn add(&mut self, more: PackageChanges) {
        self.updated.extend(more.updated);
        self.installed.extend(more.installed);
        self.removed.extend(more.removed);
    }
}

/// Several versions of one package can be installed side by side, such as kernels.
pub fn package_changes(old: &BTreeMap<String, String>, new: &BTreeMap<String, String>) -> PackageChanges {
    let mut found = PackageChanges::default();
    for name in old.keys().chain(new.keys()).collect::<BTreeSet<_>>() {
        let versions = |all: &BTreeMap<String, String>| -> BTreeSet<String> {
            all.get(name).map(|v| v.split(", ").map(String::from).collect()).unwrap_or_default()
        };
        let (a, b) = (versions(old), versions(new));
        let less = |x: &BTreeSet<String>, y: &BTreeSet<String>| x.difference(y).cloned().collect::<Vec<_>>().join(", ");
        let (came, went) = (less(&b, &a), less(&a, &b));
        match (came.is_empty(), went.is_empty()) {
            (false, false) => found.updated.push(format!("{name}  {went} -> {came}")),
            (false, true) => found.installed.push(format!("{name}  {came}")),
            (true, false) => found.removed.push(format!("{name}  {went}")),
            (true, true) => {}
        }
    }
    found
}

#[derive(Debug, Clone, Default)]
pub struct Summary {
    pub steps: Vec<Step>,
    pub seconds: f64,
    pub packages: PackageChanges,
    pub space: Vec<String>,
    pub attention: Vec<String>,
    /// Bytes on all disks together. None if nothing was compared.
    pub freed: Option<u64>,
}

impl Summary {
    /// now: what the check of the system says after the run.
    pub fn compare(&mut self, pc: &Pc, before: &State, after: &State, now: &Report) {
        for (old, new) in [(&before.packages, &after.packages), (&before.flatpaks, &after.flatpaks)] {
            if let (Some(old), Some(new)) = (old, new) {
                self.packages.add(package_changes(old, new));
            }
        }
        let changes: Vec<(&str, i64, i64)> = after
            .disks
            .iter()
            .map(|(mount, free)| (mount.as_str(), *free, free - before.disks.iter().find(|(m, _)| m == mount).map_or(*free, |(_, f)| *f)))
            .collect();
        self.freed = Some(changes.iter().map(|(.., change)| (*change).max(0) as u64).sum());
        let mut on_system = false;
        for (mount, free, change) in changes.into_iter().filter(|(.., change)| change.abs() >= 1024 * 1024) {
            on_system |= mount == "/" && change > 0;
            self.space.push(if change > 0 {
                tr!("{mount}: {size} more free, now {free}", mount, size = human(change), free = human(free))
            } else {
                tr!("{mount}: {size} less free, now {free}", mount, size = human(-change), free = human(free))
            });
        }
        let went = !self.packages.updated.is_empty() || !self.packages.removed.is_empty();
        let touched = self.steps.iter().any(|s| s.holds && matches!(s.kind, Mark::Ok | Mark::Warn)) || went || on_system;
        if touched && [names::ID, names::OTHER_ID].iter().any(|id| pc.exists(format!("/.{id}/.snapshots"))) {
            self.space
                .push(tr!("Restore points still hold the system files that were replaced or deleted. That space becomes free when you delete them."));
        }
        if now.status == Mark::Warn {
            self.attention.push(format!("{}.", now.summary));
        }
    }

    pub fn count(&self, kind: Mark) -> usize {
        self.steps.iter().filter(|s| s.kind == kind).count()
    }

    pub fn headline(&self) -> String {
        let parts = [
            (self.count(Mark::Ok) + self.count(Mark::Warn), tr!("done")),
            (self.count(Mark::Fail), tr!("failed")),
            (self.count(Mark::Skip), tr!("skipped")),
        ];
        let mut what = parts.iter().filter(|(n, _)| *n > 0).map(|(n, word)| format!("{n} {word}")).collect::<Vec<_>>().join(", ");
        if what.is_empty() {
            what = tr!("nothing to do");
        }
        tr!("{what} in {time}.", what = first_big(&what), time = minutes(self.seconds))
    }

    /// Without the headline, which is kept separately.
    pub fn short(&self) -> String {
        self.text(60).lines().skip(3).collect::<Vec<_>>().join("\n")
    }

    /// limit: how many packages to name in each list. 0 is all of them, for the log.
    pub fn text(&self, limit: usize) -> String {
        let indented = |rows: &[String]| rows.iter().map(|r| format!("  {r}")).collect::<Vec<_>>();
        let mut lines = vec![tr!("SUMMARY"), self.headline(), String::new()];
        if !self.attention.is_empty() {
            lines.push(tr!("Needs you:"));
            lines.extend(indented(&self.attention));
            lines.push(String::new());
        }
        for s in &self.steps {
            let word = match s.kind {
                Mark::Ok => tr!("DONE"),
                Mark::Warn => tr!("LOOK"),
                Mark::Skip => tr!("SKIPPED"),
                Mark::Fail => tr!("FAILED"),
                other => other.word().to_uppercase(),
            };
            let time = if s.seconds >= 1.0 { format!(" ({})", minutes(s.seconds)) } else { String::new() };
            let words = if s.words == tr!("Done") { String::new() } else { format!(": {}", s.words) };
            lines.push(format!("  {word:8} {}{time}{words}", s.title));
            if !s.why.is_empty() {
                lines.push(format!("           {}", s.why));
            }
        }
        for (title, names) in
            [(tr!("Updated"), &self.packages.updated), (tr!("Installed"), &self.packages.installed), (tr!("Removed"), &self.packages.removed)]
        {
            if names.is_empty() {
                continue;
            }
            let shown = if limit == 0 { names.len() } else { names.len().min(limit) };
            lines.extend([String::new(), format!("{title} ({}):", names.len())]);
            lines.extend(indented(&names[..shown]));
            if shown < names.len() {
                lines.push(tr!("  and {n} more, in the log", n = names.len() - shown));
            }
        }
        if !self.space.is_empty() {
            lines.extend([String::new(), tr!("Disk space:")]);
            lines.extend(indented(&self.space));
        }
        lines.join("\n")
    }
}

fn first_big(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map(|c| c.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// What a step asks of the user. The helper starts such a line with these words.
pub fn needs_you(line: &str) -> Option<String> {
    line.strip_prefix("Needs you: ").map(first_big)
}

/// Where the record of a run is written.
pub trait Record {
    fn write(&mut self, line: &str);
}
impl Record for Vec<String> {
    fn write(&mut self, line: &str) {
        self.push(line.into());
    }
}

/// Where a step prints: on the screen the window shows and in the log. Also picks up what the summary needs.
pub struct StepOutput<'a> {
    screen: Arc<Screen>,
    log: &'a mut dyn Record,
    listen: Box<dyn FnMut(&str) + 'a>,
    /// The last thing it said.
    pub last: String,
    pub needs: Vec<String>,
    /// When it said it.
    pub at: Instant,
}

impl<'a> StepOutput<'a> {
    /// listen gets every line once it is complete.
    pub fn new(screen: Arc<Screen>, log: &'a mut dyn Record, listen: impl FnMut(&str) + 'a) -> StepOutput<'a> {
        StepOutput { screen, log, listen: Box::new(listen), last: String::new(), needs: vec![], at: Instant::now() }
    }

    fn after(&mut self) {
        self.at = Instant::now();
        for line in self.screen.new_lines() {
            self.needs.extend(needs_you(line.trim_end()));
            if !line.trim_matches([' ', '>', '-']).is_empty() {
                self.last = line.trim_matches([' ', '>']).into();
            }
            (self.listen)(&line);
        }
        self.save();
    }

    fn save(&mut self) {
        for line in self.screen.for_log() {
            self.log.write(&line);
        }
    }

    /// The step is over: nothing of it can change any more.
    pub fn ended(&mut self) {
        self.screen.step_ended();
        self.save();
    }
}

impl Emit for StepOutput<'_> {
    fn line(&mut self, text: &str) {
        self.screen.line(text);
        self.after();
    }
    fn draws(&self) -> bool {
        true
    }
    fn draw(&mut self, text: &str) {
        self.screen.feed(text);
        self.after();
    }
}

/// These delete and replace no files. Some of them add files. If a package that was there is replaced on the way, the comparison shows it.
#[rustfmt::skip]
const KEEPS_ALL: [&str; 14] = [
    "smart", "verify", "scrub", "trim", "trim-now", "power-profile", "network", "reset-failed", "restore-point", "firmware",
    "install", "add-source", "flatpak-app install", "snap-app install",
];

/// step: its id, with all of its words.
pub fn keeps_all(step: &str) -> bool {
    KEEPS_ALL.iter().any(|one| step.strip_prefix(one).is_some_and(|rest| rest.is_empty() || rest.starts_with(' ')))
}

pub fn ended(fix: &Fix, end: &step::Ended, time: Duration, out: &StepOutput) -> Step {
    let (kind, words) = fix.outcome(end);
    let why = if kind == Mark::Fail { out.last.chars().take(200).collect() } else { String::new() };
    Step { title: fix.title.clone(), kind, words, seconds: time.as_secs_f64(), why, holds: fix.root && !keeps_all(&fix.id) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::step::job;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Child, Command};

    /// A program that ends with the test.
    struct Running(Child, #[allow(dead_code)] tempfile::TempDir);
    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// As a child of a process of its own, because other tests start programs at the same time.
    fn start(script: &str, name: &str) -> (Running, i32) {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join(name);
        std::fs::write(&file, format!("#!/bin/bash\n{script}")).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        let parent = "\"$1\" /usr/src/nvidia-595/7.4.10-200.fc45.x86_64 & trap 'kill $!; exit' TERM; wait";
        let child = Command::new("bash").args(["-c", parent, "x"]).arg(&file).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(400));
        let root = child.id() as i32;
        (Running(child, folder), root)
    }
    fn stop(running: &Running) {
        // SAFETY: only a signal, to a process that the test started and hasn't waited for
        unsafe { libc::kill(running.0.id() as i32, libc::SIGTERM) };
        std::thread::sleep(Duration::from_millis(50));
    }

    #[test]
    fn busy_and_silent() {
        let (running, root) = start("while :; do :; done", "dracut");
        let (pc, now) = (Pc::real(), Instant::now());
        let mut w = Watch::new(&pc, root, false, now);
        assert!(w.look(&pc, now, now));
        std::thread::sleep(Duration::from_millis(500));
        let later = Instant::now();
        w.look(&pc, later, now);
        stop(&running);
        assert_eq!((w.words.as_str(), w.alive, w.long), ("building the boot image", later, false));
        assert_eq!(w.stalled(w.alive + Duration::from_secs(10)), None);
    }

    #[test]
    fn a_driver_build_names_driver_and_kernel() {
        let (running, root) = start("sleep 30", "akmods");
        let (pc, now) = (Pc::real(), Instant::now());
        let mut w = Watch::new(&pc, root, false, now);
        w.look(&pc, now, now);
        stop(&running);
        assert_eq!((w.words.as_str(), w.long), ("building the NVIDIA driver for kernel 7.4.10-200.fc45.x86_64", true));
    }

    #[test]
    fn stalled() {
        let (running, root) = start("sleep 30", "something");
        let (pc, now) = (Pc::real(), Instant::now());
        let after = |seconds| now + Duration::from_secs(seconds);
        let mut w = Watch::new(&pc, root, false, now);
        w.look(&pc, now, now);
        w.look(&pc, after(200), now);
        assert!(w.stalled(after(200)).is_some_and(|s| s >= 180));
        w.look(&pc, after(201), after(201)); // it printed something
        assert_eq!(w.stalled(after(201)), None);
        stop(&running);
    }

    /// Fields of /proc/<pid>/stat: state, parent, terminal, processor time and start.
    fn put(pc: &Pc, pid: i32, parent: i32, name: &str, started: u64, args: &[&str]) {
        pc.put(&format!("/proc/{pid}/stat"), format!("{pid} ({name}) S {parent} 1 1 0 -1 0 0 0 0 0 10 5 0 0 20 0 1 0 {started} 0 0\n"));
        pc.put(&format!("/proc/{pid}/status"), format!("Name:\t{name}\nNSpid:\t{pid}\n"));
        pc.put(&format!("/proc/{pid}/cmdline"), args.join("\0") + "\0");
    }

    #[test]
    fn a_process_with_an_odd_name() {
        let p = Process::of(7, b"7 (a) (b c)) R 3 7 7 34816 -1 4194304 0 0 0 0 120 30 0 0 20 0 1 0 4711 1 2\n").unwrap();
        assert_eq!(p, Process { pid: 7, parent: 3, name: "a) (b c)".into(), state: 'R', terminal: 34816, cpu: 150, started: 4711 });
        for odd in [&b""[..], b"7 (a", b"7 )a(", b"7 (a) R 3", b"7 (a) R x 1 1 0 -1 0 0 0 0 0 1 1 0 0 20 0 1 0 5"] {
            assert_eq!(Process::of(7, odd), None);
        }
    }

    #[test]
    fn package_managers_of_others() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        pc.put("/proc/uptime", "1000.5 1\n");
        put(&pc, 1, 0, "systemd", 1, &["systemd"]);
        put(&pc, 20, 1, "bash", 100, &["bash", "/tmp/helper.sh", names::NAME]);
        put(&pc, 21, 20, "dnf5", 90000, &["dnf5", "-y", "upgrade", "--refresh"]);
        put(&pc, 30, 1, "dnfdragora", 50, &["dnfdragora"]);
        // two that name each other as parent
        put(&pc, 40, 41, "x", 50, &["x"]);
        put(&pc, 41, 40, "y", 50, &["y"]);
        let ours = pc.path("/proc/21").metadata().unwrap().uid() == 0; // the made-up files belong to whoever runs the tests
        let old = 1000 - (90000.0 / tick()) as u64;
        assert_eq!(other_manager(&pc, &BTreeSet::new()), ours.then(|| format!("\"dnf5 upgrade\" ({} old)", minutes(old as f64))));
        assert_eq!(other_manager(&pc, &BTreeSet::from([20])), None);
        assert_eq!(left_over(&pc, None), ours.then(|| ("dnf5 upgrade".into(), old)));
        assert_eq!(left_over(&pc, Some(20)), None);
        put(&pc, 20, 1, "helper", 100, &["/run/tux-crew.Ab1/helper", "--session", "/run/tux-crew.Ab1"]);
        assert_eq!(left_over(&pc, None).is_some(), ours);
        pc.put("/proc/21/status", "Name:\tdnf5\nNSpid:\t21\t4\n"); // in a container
        assert_eq!((other_manager(&pc, &BTreeSet::new()), left_over(&pc, None)), (None, None));
        // the one behind a software center runs all the time
        put(&pc, 50, 1, "packagekitd", 90000, &["/usr/libexec/packagekitd"]);
        put(&pc, 51, 1, "rpm", 90000, &["rpm", "-qa"]);
        assert_eq!(other_manager(&pc, &BTreeSet::new()), None);
        pc.put("/proc/locks", "1: POSIX  ADVISORY  WRITE 50 08:02:1 0 EOF\n");
        assert_eq!(other_manager(&pc, &BTreeSet::new()).is_some_and(|name| name.contains("packagekitd")), ours);
    }

    #[test]
    fn times() {
        assert_eq!([59.9, 185.0, 725.0, 7500.0].map(minutes), ["59 s", "3 min 5 s", "12 min", "2 h 5 min"]);
    }

    fn versions(list: &[(&str, &str)]) -> BTreeMap<String, String> {
        list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn kernels_side_by_side() {
        let found = package_changes(
            &versions(&[("kernel", "1, 2"), ("a", "1"), ("gone", "5")]),
            &versions(&[("kernel", "1, 2, 3"), ("a", "2"), ("new", "1")]),
        );
        let wanted = PackageChanges {
            updated: vec!["a  1 -> 2".into()],
            installed: vec!["kernel  3".into(), "new  1".into()],
            removed: vec!["gone  5".into()],
        };
        assert_eq!(found, wanted);
    }

    #[test]
    fn text() {
        let failed = Step { why: "error: no network".into(), ..Step::new("Update Flatpak apps", Mark::Fail, "Failed", 3.0) };
        let steps =
            vec![Step::new("Install system updates", Mark::Ok, "Done", 600.0), failed, Step::new("Empty the Trash", Mark::Skip, "Skipped", 0.0)];
        let packages = PackageChanges { updated: (0..5).map(|i| format!("p{i}  1 -> 2")).collect(), ..PackageChanges::default() };
        let s = Summary { seconds: 725.0, steps, packages, attention: vec!["Restart the PC.".into()], ..Summary::default() };
        let text = s.text(2);
        for part in [
            "1 done, 1 failed, 1 skipped in 12 min.",
            "DONE     Install system updates (10 min)",
            "FAILED   Update Flatpak apps (3 s): Failed",
            "error: no network",
            "Updated (5):",
            "and 3 more, in the log",
            "Needs you:",
            "Restart the PC.",
        ] {
            assert!(text.contains(part), "{part}\n{text}");
        }
        assert!(!text.contains("Removed"));
        assert!(s.text(0).contains("p4"));
        assert!(s.short().starts_with("Needs you:"));
    }

    #[test]
    fn what_needs_the_user_comes_first() {
        let s = Summary {
            steps: vec![Step::new("Trash", Mark::Ok, "Done", 3.0)],
            attention: vec!["Restart the PC.".into()],
            space: vec!["/: 1 GB more free".into()],
            ..Summary::default()
        };
        let text = s.text(0);
        assert!(text.find("Restart the PC.") < text.find("Trash"));
        assert!(text.starts_with("SUMMARY\n1 done"));
    }

    #[test]
    fn before_and_after() {
        struct Made(u64);
        impl Snapshot for Made {
            fn disks(&self) -> Vec<(String, u64, u64)> {
                vec![("/".into(), self.0, 100 << 30), ("/home".into(), 5, 10)]
            }
            fn packages(&self) -> Option<BTreeMap<String, String>> {
                Some(versions(&[("a", if self.0 > 5 << 30 { "1" } else { "2" })]))
            }
            fn flatpaks(&self) -> Option<BTreeMap<String, String>> {
                None
            }
        }
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        std::fs::create_dir_all(pc.path("/.tux-crew/.snapshots")).unwrap();
        let (before, after) = (state(&pc, &Made(6 << 30), true), state(&pc, &Made(5 << 30), true));
        let mut s = Summary::default();
        s.compare(&pc, &before, &after, &Report::new("System", Mark::Warn, "Updates are waiting for a restart"));
        assert_eq!(
            (s.freed, s.packages.updated.as_slice(), s.attention.as_slice()),
            (Some(1 << 30), &["a  1 -> 2".to_string()][..], &["Updates are waiting for a restart.".to_string()][..])
        );
        assert_eq!(s.space[0], "/: 1.0 GB more free, now 95.0 GB");
        assert!(s.space[1].starts_with("Restore points") && s.space.len() == 2);
        let mut s = Summary::default();
        s.compare(&pc, &after, &after, &Report::new("System", Mark::Ok, "fine"));
        assert_eq!((s.freed, s.space.len(), s.attention.len()), (Some(0), 0, 0));
        // something new takes space, and restore points hold nothing of that
        let (mut before, mut more) = (after.clone(), after.clone());
        before.packages = Some(versions(&[("a", "2")]));
        more.packages = Some(versions(&[("a", "2"), ("b", "1")]));
        more.disks.iter_mut().for_each(|(_, free)| *free -= 5);
        more.disks[0].1 -= 2 << 30;
        let mut s = Summary::default();
        s.steps.push(Step { holds: !keeps_all("install b"), ..Step::new("Install b", Mark::Ok, "Done", 1.0) });
        s.compare(&pc, &before, &more, &Report::new("System", Mark::Ok, "fine"));
        assert_eq!((s.packages.installed.len(), &s.space[..]), (1, &["/: 2.0 GB less free, now 93.0 GB".to_string()][..]));
        assert!(keeps_all("trim") && keeps_all("flatpak-app install --system x") && !keeps_all("flatpak-app back x") && !keeps_all("installed"));
    }

    #[test]
    fn what_a_step_asks_for_is_picked_up() {
        let mut log = vec![];
        let mut out = StepOutput::new(Arc::default(), &mut log, |_| {});
        for line in ["checking", "Needs you: restart the PC to finish the firmware update.", "It says Needs you: nothing"] {
            out.line(line);
        }
        // what the admin helper prints arrives like this, in pieces
        ["Needs you: nothing was removed, ", "because too much would go.\r\nDone\r\n"].iter().for_each(|part| out.draw(part));
        assert_eq!(out.needs, ["Restart the PC to finish the firmware update.", "Nothing was removed, because too much would go."]);
    }

    #[test]
    fn what_a_program_draws_is_in_the_log_as_well() {
        let (mut log, mut heard, screen) = (vec![], vec![], Arc::new(Screen::default()));
        let mut out = StepOutput::new(screen.clone(), &mut log, |line| heard.push(line.to_string()));
        assert_eq!(
            Pc::real().stream(&["bash", "-c", "[ -t 1 ] && echo terminal; read -r x; echo \"got:$x\"; echo '>> no'; echo; exit 3"], &mut out),
            3
        );
        out.ended();
        let fix = Fix::admin("upgrade", "Updates", "");
        let failed = ended(&fix, &1.into(), Duration::from_secs(4), &out);
        assert_eq!((failed.kind, failed.why.as_str(), failed.seconds, failed.holds), (Mark::Fail, "no", 4.0, true));
        assert!(!ended(&Fix::admin("trim-now", "", ""), &0.into(), Duration::ZERO, &out).holds);
        assert!(!ended(&Fix::own("x", "", "", job(|_, _| 0)), &0.into(), Duration::ZERO, &out).holds);
        drop(out);
        assert_eq!(log, ["terminal", "got:", ">> no", ""]);
        assert_eq!(heard, log);
    }
}
