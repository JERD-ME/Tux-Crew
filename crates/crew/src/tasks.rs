// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The Task Manager page without its window: what runs, and closing, stopping and restarting it. How busy the PC is, is in `loads`.
//!
//! Programs are put together the way the system does it: systemd gives every app and every service a unit of its own. Where there is no
//! such unit, a program belongs to the one that started it.
//!
//! Before anything is stopped, the process is looked up again: numbers of processes are used again, so a number alone could mean another
//! program by then.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

use nix::sys::signal::Signal;
use nix::unistd::{AccessFlags, access};

use crate::appnames::{self, is_helper, is_number, readable, script_of, snap_of};
pub use crate::appnames::{Entry, Names, app_id, entries, known_app, unit_name};
use crate::live::{self, Process, read_into};
use crate::managers::{self, one_of};
use crate::pc::Pc;
use crate::services;
use crate::text::{clean_line, printable, reason};
use crate::traffic::Speed;
use crate::units::{is_vital, is_vital_program, unit_of};
use crate::{names, nutshell, tr};

/// The parent of the kernel's own threads.
const KERNEL: i32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Apps,
    Background,
    System,
}
impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Apps, Kind::Background, Kind::System];

    pub fn title(self) -> String {
        match self {
            Kind::Apps => tr!("Apps"),
            Kind::Background => tr!("Background, your account"),
            Kind::System => tr!("System"),
        }
    }
}

fn page_size() -> u64 {
    static PAGE: LazyLock<u64> = LazyLock::new(|| {
        // SAFETY: only asks for a number
        u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap_or(4096)
    });
    *PAGE
}

/// How many threads of the processor are on. They can be turned on and off at any time.
pub fn cores() -> f64 {
    // SAFETY: only asks for a number
    unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) }.max(1) as f64
}

// ---------- what runs ------------------------------------------------------------

/// The number of a process and when it started. Together they mean one process for ever.
pub type Id = (i32, u64);

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Task {
    pub pid: i32,
    pub parent: i32,
    pub name: String,
    /// What it runs, when it is a program that only runs others. Mostly "".
    pub runs: String,
    pub state: char,
    pub ticks: u64,
    /// In clock ticks after the PC started.
    pub started: u64,
    /// 0: none.
    pub terminal: i64,
    /// Bytes that it doesn't share with others.
    pub memory: u64,
    pub uid: Option<u32>,
    /// Of systemd. "" when it has none.
    pub unit: String,
    /// The unit belongs to the user's own systemd.
    pub mine: bool,
    /// Percent of the whole processor.
    pub cpu: f64,
    /// Percent of the graphics card that it uses most, when that can be known.
    pub gpu: Option<f64>,
    /// Bytes of the card's memory.
    pub video: u64,
    /// MB/s, only for the user's own programs.
    pub disk: Option<f64>,
    /// Only while the admin helper counts it.
    pub net: Option<Speed>,
}

impl Task {
    pub fn id(&self) -> Id {
        (self.pid, self.started)
    }

    /// It has ended, and only its entry is left.
    fn over(&self) -> bool {
        matches!(self.state, 'Z' | 'X')
    }
}

impl From<Process> for Task {
    fn from(p: Process) -> Task {
        Task {
            pid: p.pid,
            parent: p.parent,
            name: p.name,
            runs: String::new(),
            state: p.state,
            ticks: p.cpu,
            started: p.started,
            terminal: p.terminal,
            memory: 0,
            uid: None,
            unit: String::new(),
            mine: false,
            cpu: 0.0,
            gpu: None,
            video: 0,
            disk: None,
            net: None,
        }
    }
}

fn of_process(pc: &Pc, pid: i32, file: &str) -> PathBuf {
    pc.path(format!("/proc/{pid}/{file}"))
}

pub fn read_stat(pc: &Pc, pid: i32) -> Option<Task> {
    let raw = std::fs::read(of_process(pc, pid, "stat")).ok()?;
    Process::of(pid, &raw).map(Task::from)
}

/// A number in /proc/<pid>/status. at: which one behind the name.
fn status_number(status: &str, name: &str, at: usize) -> Option<u64> {
    status.lines().find_map(|l| l.strip_prefix(name))?.strip_prefix(':')?.split_whitespace().nth(at)?.parse().ok()
}

fn status(pc: &Pc, pid: i32) -> String {
    pc.read(format!("/proc/{pid}/status")).unwrap_or_default()
}

/// The account that it runs as.
pub fn owner(pc: &Pc, pid: i32) -> Option<u32> {
    status_number(&status(pc, pid), "Uid", 1).and_then(|n| n.try_into().ok())
}

/// How much of it is in the swap, in bytes.
pub fn swapped(pc: &Pc, pid: i32) -> u64 {
    status_number(&status(pc, pid), "VmSwap", 0).unwrap_or(0) * 1024
}

fn base_name(path: &[u8]) -> &[u8] {
    path.rsplit(|&b| b == b'/').next().unwrap_or_default()
}

/// Its whole name, because Linux cuts it to 15 characters, and what it runs.
fn whole_name(pc: &Pc, pid: i32, name: &str) -> (String, String) {
    let line = std::fs::read(of_process(pc, pid, "cmdline")).unwrap_or_default();
    let words: Vec<String> = line.split(|&b| b == 0).map(|w| String::from_utf8_lossy(w).into_owned()).collect();
    // Windows programs have their own paths: Z:\\games\\A long name.exe
    let long = words.iter().take(2).map(|w| w.rsplit(['/', '\\']).next().unwrap_or_default());
    let name = long.filter(|_| name.len() >= 15).find(|w| w.starts_with(name)).unwrap_or(name);
    // a program chooses its name itself, and this one stands in questions
    (printable(name, 100), script_of(name, &words).map(|runs| clean_line(&runs)).unwrap_or_default())
}

#[derive(Clone)]
struct About {
    /// As Linux has it now. It changes when the process turns into another program.
    short: String,
    name: String,
    runs: String,
    uid: Option<u32>,
    unit: String,
    mine: bool,
}

/// Reads all processes. What doesn't change is only read once for each.
#[derive(Default)]
pub struct Reader {
    known: HashMap<Id, About>,
    ticks: HashMap<Id, u64>,
    moved: HashMap<Id, u64>,
    when: Option<f64>,
    buffer: Vec<u8>,
}

impl Reader {
    pub fn read(&mut self, pc: &Pc) -> Vec<Task> {
        let now = pc.steady();
        let gap = self.when.map(|when| now - when).filter(|gap| *gap > 0.0);
        self.when = Some(now);
        let (up, tick) = (live::uptime(pc), live::tick());
        let (pids, cores) = (live::pids(pc), cores());
        let (mut found, mut known, mut ticks, mut moved) = (Vec::with_capacity(pids.len()), HashMap::new(), HashMap::new(), HashMap::new());
        for pid in pids {
            if !read_into(&of_process(pc, pid, "stat"), &mut self.buffer) {
                continue; // has ended
            }
            let Some(mut t) = Process::of(pid, &self.buffer).map(Task::from) else { continue };
            if t.pid == KERNEL || t.parent == KERNEL {
                continue;
            }
            let id = t.id();
            // a desktop moves an app to its unit just after it has started
            let about = self.known.remove(&id).filter(|about| about.short == t.name && up - t.started as f64 / tick >= 15.0).unwrap_or_else(|| {
                let cgroup = pc.read(format!("/proc/{pid}/cgroup")).unwrap_or_default();
                let (unit, mine) = unit_of(&cgroup);
                let (name, runs) = whole_name(pc, pid, &t.name);
                About { short: t.name.clone(), name, runs, uid: owner(pc, pid), unit: unit.into(), mine }
            });
            (t.name, t.runs, t.uid) = (about.name.clone(), about.runs.clone(), about.uid);
            (t.unit, t.mine) = (about.unit.clone(), about.mine);
            known.insert(id, about);
            if read_into(&of_process(pc, pid, "statm"), &mut self.buffer) {
                let mut pages = numbers(&self.buffer).skip(1);
                if let (Some(whole), Some(shared)) = (pages.next(), pages.next()) {
                    t.memory = whole.saturating_sub(shared) * page_size();
                }
            }
            if let (Some(gap), Some(before)) = (gap, self.ticks.get(&id)) {
                t.cpu = (100.0 * t.ticks.saturating_sub(*before) as f64 / tick / gap / cores).min(100.0);
            }
            ticks.insert(id, t.ticks);
            if t.uid == Some(pc.uid) && read_into(&of_process(pc, pid, "io"), &mut self.buffer) {
                let total = disk_bytes(&self.buffer);
                let rate = |gap: f64| self.moved.get(&id).map(|before| total.saturating_sub(*before) as f64 / 1e6 / gap);
                t.disk = Some(gap.and_then(rate).unwrap_or(0.0));
                moved.insert(id, total);
            }
            found.push(t);
        }
        (self.known, self.ticks, self.moved) = (known, ticks, moved);
        found
    }
}

fn numbers(text: &[u8]) -> impl Iterator<Item = u64> {
    text.split(u8::is_ascii_whitespace).filter_map(|w| std::str::from_utf8(w).ok()?.parse().ok())
}

/// What it read from disks and wrote to them, from the text of /proc/<pid>/io.
fn disk_bytes(io: &[u8]) -> u64 {
    let of = |line: &[u8]| line.strip_prefix(b"read_bytes: ").or_else(|| line.strip_prefix(b"write_bytes: ")).and_then(|n| numbers(n).next());
    io.split(|&b| b == b'\n').filter_map(of).sum()
}

// ---------- what belongs together ------------------------------------------------

/// What keeps a group together.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Key {
    /// The first process, which started the others.
    Process(Id),
    /// The unit, whether it belongs to a user's own systemd, and whose.
    Unit(String, bool, Option<u32>),
}

/// An app, a service, or a program with what it started.
#[derive(Debug, Clone)]
pub struct Group {
    pub key: Key,
    pub kind: Kind,
    pub title: String,
    /// The first one started the others.
    pub tasks: Vec<Task>,
    pub about: String,
    /// Only when systemd can stop and start it as a whole.
    pub unit: Option<String>,
    /// It belongs to the user's own systemd.
    pub mine: bool,
    pub flatpak: Option<String>,
    pub snap: Option<String>,
    /// The name or the file of its picture, or "".
    pub icon: String,
}

impl Group {
    pub fn new(key: Key, kind: Kind, title: impl Into<String>, tasks: Vec<Task>) -> Group {
        Group { key, kind, title: title.into(), tasks, about: String::new(), unit: None, mine: false, flatpak: None, snap: None, icon: String::new() }
    }

    pub fn cpu(&self) -> f64 {
        self.tasks.iter().map(|t| t.cpu).sum()
    }

    pub fn memory(&self) -> u64 {
        self.tasks.iter().map(|t| t.memory).sum()
    }

    pub fn video(&self) -> u64 {
        self.tasks.iter().map(|t| t.video).sum()
    }

    /// None: nothing is known, which isn't the same as 0.
    pub fn gpu(&self) -> Option<f64> {
        self.tasks.iter().filter_map(|t| t.gpu).reduce(|a, b| a + b).map(|sum| sum.min(100.0))
    }

    pub fn disk(&self) -> Option<f64> {
        self.tasks.iter().filter_map(|t| t.disk).reduce(|a, b| a + b)
    }

    pub fn net(&self) -> Option<Speed> {
        self.tasks.iter().filter_map(|t| t.net).reduce(Speed::with)
    }
}

/// What starts by one of these is a program of its own.
#[rustfmt::skip]
static STARTERS: LazyLock<HashSet<&str>> = LazyLock::new(|| nutshell::window_managers().chain([
    "systemd", "init", "(sd-pam)", "bash", "zsh", "fish", "sh", "dash", "ksh", "tcsh", "nu", "tmux: server", "screen", "login", "sshd",
    "sshd-session", "plasmashell", "krunner", "kwin_wayland_wrapper", "ksmserver", "startplasma-wayland",
    "startplasma-x11", "plasma_session", "kded6", "kdeinit5", "gnome-session-binary", "gnome-session-service", "gnome-session-init-worker",
    "cinnamon-session", "cinnamon-session-binary", "xfce4-session", "xfce4-panel", "xfdesktop", "mate-session", "mate-panel", "lxqt-session",
    "lxqt-panel", "lxsession", "lxpanel", "budgie-session", "budgie-session-binary", "budgie-panel", "budgie-daemon", "cosmic-session",
    "cosmic-panel", "cosmic-launcher", "cosmic-app-library", "wingpanel", "hyprland", "waybar", "dbus-daemon", "dbus-broker", "sddm-helper",
    "gdm-session-worker", "gdm-wayland-session", "gdm-x-session", "lightdm", "greetd", "xdg-desktop-portal", "runit", "runsvdir", "runsv", "s6-svscan",
    "s6-supervise", "openrc-run", "openrc-init", "supervise-daemon", "dinit", "x-session-manager", "plasmalogin", "plasmalogin-helper",
    "lxdm-binary", "lxdm-session", "ly", "slim", "xdm", "xinit", "startx", "startdde", "dde-session", "dde-dock", "dde-shell", "dde-launcher",
    "ukui-session", "ukui-panel", "ukui-menu",
]).collect());

/// No unit that means one program.
fn loose(t: &Task) -> bool {
    t.unit.is_empty() || t.unit == "init.scope" || t.unit.starts_with("session-") || t.unit.starts_with("user@")
}

/// Which program each process belongs to, where no unit says it.
struct Tops<'a>(HashMap<i32, &'a Task>);
impl Tops<'_> {
    fn of(tasks: &[Task]) -> Tops<'_> {
        Tops(tasks.iter().map(|t| (t.pid, t)).collect())
    }

    /// The first process of its program. What a terminal or a panel started is a program of its own.
    fn top(&self, t: &Task) -> Id {
        let (mut t, mut seen) = (self.0.get(&t.pid).copied().unwrap_or(t), HashSet::new());
        let starter = |t: &Task| STARTERS.contains(t.name.as_str());
        while seen.insert(t.pid) {
            match self.0.get(&t.parent) {
                Some(up) if loose(up) && up.uid == t.uid && !starter(up) && !starter(t) && up.pid != 1 => t = up,
                _ => break,
            }
        }
        t.id()
    }
}

pub fn arrange(tasks: Vec<Task>, names: &Names, me: u32) -> Vec<Group> {
    let tops = Tops::of(&tasks);
    let keys: Vec<Key> = tasks.iter().map(|t| if loose(t) { Key::Process(tops.top(t)) } else { unit_key(t) }).collect();
    let (mut found, mut places): (Vec<(Key, Vec<Task>)>, HashMap<Key, usize>) = Default::default();
    for (t, key) in tasks.into_iter().zip(keys) {
        let place = *places.entry(key).or_insert_with_key(|key| {
            found.push((key.clone(), vec![]));
            found.len() - 1
        });
        found[place].1.push(t);
    }
    found.into_iter().filter_map(|(key, members)| group_of(key, members, names, me)).collect()
}

fn unit_key(t: &Task) -> Key {
    Key::Unit(t.unit.clone(), t.mine, if t.mine { t.uid } else { None })
}

fn group_of(key: Key, mut members: Vec<Task>, names: &Names, me: u32) -> Option<Group> {
    let inside: HashSet<i32> = members.iter().map(|t| t.pid).collect();
    members.sort_by_key(|t| (inside.contains(&t.parent), t.started, t.pid));
    let first = members.first()?;
    let its_own = first.uid == Some(me);
    let runs = |t: &Task| if t.runs.is_empty() { t.name.clone() } else { readable(&t.runs) };
    let name = runs(first);
    let Key::Unit(unit, mine, _) = &key else {
        let entry = [&first.name, &first.runs, &name].into_iter().find_map(|name| names.programs.get(name)).filter(|_| its_own);
        return Some(match entry {
            Some(entry) => Group { icon: entry.icon.clone(), ..Group::new(key, Kind::Apps, &entry.name, members) },
            None => Group::new(key, if its_own { Kind::Background } else { Kind::System }, name, members),
        });
    };
    let (unit, mine) = (unit.clone(), *mine);
    let own = mine && its_own;
    let title = Some(unit_name(&unit).trim().to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| unit.clone());
    // without a helper that only started it: of a game, that is the program that needs the most memory
    let real = || members.iter().filter(|t| !is_helper(&t.name) || !t.runs.is_empty()).max_by_key(|t| t.memory).map_or_else(|| name.clone(), runs);
    let real = if own { real() } else { String::new() };
    let mut g = Group {
        mine: own,
        about: names.about.get(&(unit.clone(), mine)).cloned().unwrap_or_default(),
        ..Group::new(key, Kind::System, title, members)
    };
    if let Some(app) = appnames::of_unit(&unit, names).filter(|_| own) {
        let shown = !app.hidden && !unit.chars().take(12).collect::<String>().contains("dbus");
        g.kind = if shown { Kind::Apps } else { Kind::Background };
        (g.title, g.icon) = (Some(app.name).filter(|n| !n.is_empty()).unwrap_or(real), app.icon);
        g.flatpak = flatpak_of(&unit);
        g.snap = snap_of(&unit).map(|(snap, program)| if snap == program { snap } else { format!("{snap}.{program}") });
    } else if unit.ends_with(".service") {
        g.kind = if own { Kind::Background } else { Kind::System };
        if let Some(entry) = appnames::of_autostart(&unit, names).filter(|_| own) {
            (g.title, g.icon) = (entry.name.clone(), entry.icon.clone());
        } else if g.title.starts_with("dbus-:") {
            g.title = Some(readable(&g.title)).filter(|t| !t.is_empty()).unwrap_or(name);
        }
        g.unit = (own || !mine).then_some(unit);
    } else if own {
        (g.kind, g.title) = (Kind::Background, name);
    }
    Some(g)
}

/// The Flatpak app of a unit such as app-flatpak-org.mozilla.firefox-200.scope.
fn flatpak_of(unit: &str) -> Option<String> {
    let unit = unit.replace("\\x2d", "-");
    let (id, number) = unit.strip_prefix("app-flatpak-")?.strip_suffix(".scope")?.rsplit_once('-')?;
    let fits = !id.is_empty()
        && id.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '-'))
        && number.bytes().all(|b| b.is_ascii_digit())
        && !number.is_empty();
    fits.then(|| id.into())
}

// ---------- what must not be stopped --------------------------------------------------

/// They draw the desktop, like the window managers that System Info knows.
const DESKTOP: [&str; 3] = ["kwin_wayland_wrapper", "hyprland", "Xwayland"];
const PANELS: [&str; 12] = [
    "plasmashell",
    "xfce4-panel",
    "mate-panel",
    "lxqt-panel",
    "budgie-panel",
    "cosmic-panel",
    "lxpanel",
    "wingpanel",
    "waybar",
    "dde-dock",
    "dde-shell",
    "ukui-panel",
];
const NETWORK: [&str; 9] =
    ["NetworkManager", "wpa_supplicant", "iwd", "systemd-resolved", "systemd-networkd", "connmand", "dhcpcd", "dhclient", "wickedd"];

/// A window manager, or the part of a desktop that is one.
fn draws_windows(name: &str) -> bool {
    nutshell::window_managers().any(|one| one_of(&[one], name))
}

/// What works on the system itself, and can't be cut off without harm. name: of a process, or of a service without ".service".
pub(crate) fn half_way(name: &str) -> Option<String> {
    let services = ["packagekit", "unattended-upgrades", "rpm-ostreed"];
    let on_time = ["apt-daily", "dnf-automatic", "dnf5-automatic", "transactional-update"].iter().any(|start| name.starts_with(start));
    Some(if managers::is_manager(name) || managers::is_service(name) || services.contains(&name) || on_time {
        tr!(
            "It installs, updates or removes packages. Stopping it half way can leave the system broken. Only do this when it hasn't moved for a long time."
        )
    } else if name == "fwupd" {
        tr!(
            "It writes new firmware into the parts of the PC. A part whose update is cut off may never work again. Only do this when no such update runs."
        )
    } else {
        return None;
    })
}

/// Which process started which.
struct Tree(HashMap<i32, Vec<i32>>);
impl Tree {
    fn of(everything: &[Task]) -> Tree {
        let mut children: HashMap<i32, Vec<i32>> = HashMap::new();
        for t in everything {
            children.entry(t.parent).or_default().push(t.pid);
        }
        Tree(children)
    }

    fn below(&self, start: i32) -> HashSet<i32> {
        let (mut todo, mut found) = (vec![start], HashSet::new());
        while let Some(pid) = todo.pop() {
            if found.insert(pid) {
                todo.extend(self.0.get(&pid).into_iter().flatten());
            }
        }
        found
    }
}

/// This process and everything that it started.
pub fn family(start: i32, everything: &[Task]) -> HashSet<i32> {
    Tree::of(everything).below(start)
}

/// This process and those above it.
fn ancestors(pid: i32, everything: &[Task]) -> HashSet<i32> {
    let parents: HashMap<i32, i32> = everything.iter().map(|t| (t.pid, t.parent)).collect();
    let (mut found, mut pid) = (HashSet::new(), pid);
    while let Some(parent) = parents.get(&pid).filter(|_| !found.contains(&pid)) {
        found.insert(pid);
        pid = *parent;
    }
    found
}

fn this_app() -> i32 {
    std::process::id() as i32
}

/// Why these can't be stopped here, or nothing. helper: the process of the admin helper, when it runs.
pub fn forbidden(tasks: &[Task], everything: &[Task], helper: Option<i32>) -> Option<String> {
    let tree = Tree::of(everything);
    let mut ours = tree.below(this_app());
    ours.extend(helper.into_iter().flat_map(|pid| tree.below(pid)));
    if tasks.iter().any(|t| ours.contains(&t.pid)) {
        return Some(tr!("This is Tux Crew itself, or a step that it runs. To stop a step, use the button next to the live output."));
    }
    let vital = tasks.iter().find(|t| t.pid <= KERNEL || is_vital_program(&t.name) || is_vital(&t.unit))?;
    Some(tr!(
        "{name} holds the system or your session together. Without it you would be signed out, or the PC would stop working.",
        name = vital.name
    ))
}

/// What stopping these would do besides, or nothing.
pub fn warning(tasks: &[Task], everything: &[Task]) -> Option<String> {
    let any = |names: &[&str]| tasks.iter().any(|t| one_of(names, &t.name));
    if any(&DESKTOP) || tasks.iter().any(|t| draws_windows(&t.name)) {
        return Some(tr!("This draws your desktop. Stopping it can close every open program or sign you out. Save your work first."));
    }
    if any(&PANELS) {
        return Some(tr!(
            "This is the panel of your desktop, with the menu and the clock. Open programs stay open. Restart is what you want here, not Close."
        ));
    }
    if let Some(text) = tasks.iter().filter(|t| t.uid == Some(0)).find_map(|t| half_way(&t.name)) {
        return Some(text);
    }
    if any(&NETWORK) {
        return Some(tr!("The PC loses its network connection until this runs again."));
    }
    let above = ancestors(this_app(), everything);
    tasks.iter().any(|t| above.contains(&t.pid)).then(|| tr!("Tux Crew was started from here, so it closes too."))
}

// ---------- closing and stopping --------------------------------------------------------

/// The process as it is now. Nothing when it has ended, also when its number belongs to another one by now.
pub fn same(pc: &Pc, task: &Task) -> Option<Task> {
    let now = read_stat(pc, task.pid).filter(|now| now.started == task.started && !now.over())?;
    Some(Task { uid: task.uid, ..now })
}

/// From here on the number can't come to mean another process. None: this kernel is too old for that.
fn handle_of(pid: i32) -> io::Result<Option<OwnedFd>> {
    // SAFETY: only opens a handle, and the number that comes back belongs to nobody else
    unsafe {
        match libc::syscall(libc::SYS_pidfd_open, pid, 0) {
            fd if fd >= 0 => Ok(Some(OwnedFd::from_raw_fd(fd as i32))),
            _ => match io::Error::last_os_error() {
                e if e.raw_os_error() == Some(libc::ENOSYS) => Ok(None),
                e => Err(e),
            },
        }
    }
}

/// A process can turn into another program at any time, as a shell does that starts the desktop. Then this says why it stays.
fn turned_vital(asked: &Task, now: &Task) -> Option<String> {
    (is_vital_program(&now.name) && !is_vital_program(&asked.name))
        .then(|| tr!("it has become {name} meanwhile, which holds the system or your session together", name = now.name))
}

/// Signals exactly this process, as it was when somebody was asked about it. Says what went wrong. One that has ended is no mistake.
pub fn send(pc: &Pc, task: &Task, signal: Signal) -> Result<(), String> {
    if pc.root != Path::new("/") {
        let turned = same(pc, task).and_then(|now| turned_vital(task, &now));
        return Err(turned.unwrap_or_else(|| "a made-up PC has no processes to end".into())); // the numbers would mean real ones
    }
    let sent = handle_of(task.pid).and_then(|handle| {
        let Some(now) = same(pc, task) else { return Ok(()) };
        if let Some(why) = turned_vital(task, &now) {
            return Err(io::Error::other(why));
        }
        // SAFETY: only sends a signal: to the handle, which means the process that was just looked at, or right after looking at it
        let code = unsafe {
            match &handle {
                Some(fd) => libc::syscall(libc::SYS_pidfd_send_signal, fd.as_raw_fd(), signal as i32, std::ptr::null::<libc::siginfo_t>(), 0) as i32,
                None => libc::kill(task.pid, signal as i32),
            }
        };
        if code == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
    });
    match sent {
        Err(e) if e.raw_os_error() != Some(libc::ESRCH) => Err(reason(&e)),
        _ => Ok(()),
    }
}

/// Those that weren't started by another one of them.
fn heads(tasks: Vec<Task>) -> Vec<Task> {
    let inside: HashSet<i32> = tasks.iter().map(|t| t.pid).collect();
    tasks.into_iter().filter(|t| !inside.contains(&t.parent)).collect()
}

fn left(pc: &Pc, tasks: &[Task]) -> Vec<Task> {
    tasks.iter().filter_map(|t| same(pc, t)).collect()
}

fn wait_until_gone(pc: &Pc, find: &mut dyn FnMut() -> Vec<Task>, seconds: f64) -> Vec<Task> {
    let end = pc.steady() + seconds;
    loop {
        let rest = find();
        if rest.is_empty() || pc.steady() >= end {
            return rest;
        }
        pc.sleep(0.1);
    }
}

/// Closes or stops everything that find gives. Says what is still there, and what went wrong.
pub fn end(
    pc: &Pc,
    find: &mut dyn FnMut() -> Vec<Task>,
    force: bool,
    patience: f64,
    signal: &mut dyn FnMut(&Task, Signal) -> Result<(), String>,
) -> (Vec<Task>, Option<String>) {
    let mut problem = None;
    let mut all = |tasks: &[Task], which: Signal, problem: &mut Option<String>| {
        for t in tasks {
            if let Err(e) = signal(t, which) {
                *problem = Some(e);
            }
        }
    };
    if force {
        for _ in 0..3 {
            all(&find(), Signal::SIGKILL, &mut problem); // it can start another one meanwhile
            if wait_until_gone(pc, find, 1.5).is_empty() {
                return (vec![], None);
            }
        }
        return (find(), problem);
    }
    let first = heads(find());
    all(&first, Signal::SIGTERM, &mut problem); // they close their own helpers, in the right order
    if !wait_until_gone(pc, &mut || left(pc, &first), patience).is_empty() {
        return (find(), problem); // busy, or it asks whether to save
    }
    all(&find(), Signal::SIGTERM, &mut problem);
    (wait_until_gone(pc, find, 2.0), problem)
}

fn why_still_there(tasks: &[Task]) -> Option<String> {
    let waits = tasks.iter().any(|t| t.state == 'D');
    waits.then(|| {
        tr!("It waits for a disk, a network folder or a driver, and nothing can stop it until that answers. If it stays like this, restart the PC.")
    })
}

// ---------- starting it again -------------------------------------------------------------

/// How to start a program again, written down before it is closed.
#[derive(Debug, Clone, PartialEq)]
pub struct Start {
    pub command: Vec<OsString>,
    pub env: BTreeMap<OsString, OsString>,
    pub folder: PathBuf,
    /// The one it had.
    pub unit: String,
    /// Without the words behind it: an AppImage doesn't show whether those were options or its own, and what runs in a Flatpak or Snap
    /// isn't the command that started it.
    pub bare: bool,
}

fn may_run(file: &Path) -> bool {
    access(file, AccessFlags::X_OK).is_ok()
}

fn find_program(name: &OsStr, env: &BTreeMap<OsString, OsString>, folder: &Path) -> Option<PathBuf> {
    let runs = |p: &PathBuf| p.is_file() && may_run(p);
    if name.as_bytes().contains(&b'/') {
        return Some(folder.join(name)).filter(runs);
    }
    let path = env.get(OsStr::new("PATH")).cloned().unwrap_or_else(|| "/usr/bin:/bin".into());
    std::env::split_paths(&path).map(|f| f.join(name)).find(runs)
}

/// Err: why it can't be started again from here.
pub fn how_to_start(pc: &Pc, group: &Group) -> Result<Start, String> {
    for (by, app) in [("flatpak", &group.flatpak), ("snap", &group.snap)] {
        if let Some(app) = app {
            return Ok(Start {
                command: [by, "run", app].map(OsString::from).to_vec(),
                env: pc.env_of_user(),
                folder: "/".into(),
                unit: String::new(),
                bare: true,
            });
        }
    }
    let unknown = || tr!("It doesn't say how it was started, so it can't be started again from here.");
    let first = group.tasks.first().ok_or_else(unknown)?;
    if first.uid != Some(pc.uid) {
        return Err(tr!("Only services and your own programs can be started again from here."));
    }
    if first.terminal != 0 {
        return Err(tr!("It runs in a terminal. Close it here and start it again there."));
    }
    let slurp = |file: &str| std::fs::read(of_process(pc, first.pid, file)).unwrap_or_default();
    let line = slurp("cmdline");
    let line = &line[..line.iter().rposition(|&b| b != 0).map_or(0, |last| last + 1)];
    let mut words: Vec<OsString> = line.split(|&b| b == 0).map(|w| OsString::from_vec(w.into())).collect();
    let mut env: BTreeMap<OsString, OsString> = BTreeMap::new();
    for pair in slurp("environ").split(|&b| b == 0) {
        if let Some(at) = pair.iter().position(|&b| b == b'=') {
            env.insert(OsString::from_vec(pair[..at].into()), OsString::from_vec(pair[at + 1..].into()));
        }
    }
    let link = |name: &str| std::fs::read_link(of_process(pc, first.pid, name));
    let (Ok(folder), Ok(exe)) = (link("cwd"), link("exe")) else { return Err(unknown()) };
    if words.first().is_none_or(|w| w.is_empty()) || env.is_empty() || exe.as_os_str().is_empty() {
        return Err(unknown());
    }
    let filled = |name: &str| env.get(OsStr::new(name)).filter(|v| !v.is_empty());
    let mut bare = false;
    if let (Some(file), Some(inside)) = (filled("APPIMAGE"), filled("APPDIR"))
        && exe.starts_with(inside)
    {
        bare = words.len() > 1;
        words = vec![file.clone()]; // its own files are gone when it has closed
    }
    env.retain(|name, _| !passing(name));
    let folder = if folder.is_dir() { folder } else { "/".into() };
    // a script: its interpreter, perhaps an option, then the script itself
    let is_script = |word: &OsString| {
        let name = base_name(word.as_bytes());
        let named = |n: &[u8]| String::from_utf8_lossy(n) == first.name;
        (named(name) || named(&name[..name.len().min(15)])) && folder.join(word).is_file() && may_run(&folder.join(word))
    };
    if let Some(at) = (1..words.len().min(3)).find(|&n| is_script(&words[n])) {
        words.drain(..at);
    }
    let program = find_program(&words[0], &env, &folder).unwrap_or_else(|| exe.clone()); // some programs write a text of their own there
    if !may_run(&program) {
        return Err(tr!("Its program file isn't there any more, probably after an update. Close it here and start it from the menu."));
    }
    words[0] = program.into();
    Ok(Start { command: words, env, folder, unit: first.unit.clone(), bare })
}

/// Variables that are only true for the program that has them now.
fn passing(name: &OsStr) -> bool {
    ["APPDIR", "APPIMAGE", "ARGV0", "OWD", "XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID", "INVOCATION_ID", "JOURNAL_STREAM", "NOTIFY_SOCKET"]
        .iter()
        .any(|one| name == *one)
}

/// This app again, from this file.
pub fn ourselves(file: &Path, options: &[&str]) -> Start {
    let command = std::iter::once(file.into()).chain(options.iter().map(OsString::from)).collect();
    Start { command, env: std::env::vars_os().filter(|(name, _)| !passing(name)).collect(), folder: "/".into(), unit: String::new(), bare: false }
}

/// A name for the new unit that means the same app.
fn next_unit(old: &str) -> String {
    let app = old.strip_suffix(".scope").or_else(|| old.strip_suffix(".service")).filter(|name| name.starts_with("app-"));
    let app = app.and_then(|name| name.rsplit_once(['@', '-'])).filter(|(name, number)| name.len() > 4 && is_number(number)).map(|(name, _)| name);
    let usual = format!("run-{}", names::ID);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("{}-{now}.scope", app.unwrap_or(&usual))
}

/// Everything that is started again has this in its environment, with a value of its own.
const SIGN: &str = "TUX_CREW_STARTED";
/// So many seconds a program gets until it is there.
const STARTING: f64 = 4.0;

/// Starts it, and looks whether it stays.
fn start_and_look(pc: &Pc, mut how: Start) -> io::Result<bool> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    how.env.insert(SIGN.into(), now.to_string().into());
    // without these, systemd can't be asked for a unit
    for name in ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"] {
        if let Some(value) = pc.env(name).filter(|_| !how.env.contains_key(OsStr::new(name))) {
            how.env.insert(name.into(), value.into());
        }
    }
    start(pc, &how)?;
    let sign = format!("{SIGN}={now}");
    let runs = || {
        pc.list("/proc").iter().any(|p| {
            let starter = std::fs::read_link(p.join("exe")).is_ok_and(|exe| exe.ends_with("systemd-run") || exe.ends_with("setsid"));
            !starter && std::fs::read(p.join("environ")).is_ok_and(|env| env.split(|&b| b == 0).any(|pair| pair == sign.as_bytes()))
        })
    };
    let (end, mut seen) = (pc.steady() + STARTING, 0);
    while pc.steady() < end && seen < 5 {
        pc.sleep(0.2);
        seen = if runs() { seen + 1 } else { 0 };
    }
    Ok(seen > 0)
}

/// In a unit of its own and not as a child of this app, so that it lives on when this app closes.
pub fn start(pc: &Pc, how: &Start) -> io::Result<()> {
    let mut words = how.command.clone();
    let mut before = |program: PathBuf, options: &[&str]| {
        words.splice(0..0, std::iter::once(program.into_os_string()).chain(options.iter().map(OsString::from)));
    };
    if let Some(program) = pc.which("systemd-run")
        && ["running", "degraded"].contains(&pc.run_for(5.0, ["systemctl", "--user", "is-system-running"]).1.as_str())
    {
        before(program, &["--user", "--scope", "--quiet", "--collect", "--slice=app.slice", &format!("--unit={}", next_unit(&how.unit)), "--"]);
    }
    let apart = pc.which("setsid");
    if let Some(program) = apart.clone() {
        before(program, &["--fork"]);
    }
    let Some((program, rest)) = words.split_first() else { return Err(io::ErrorKind::InvalidInput.into()) };
    pc.types(&words);
    let mut command = Command::new(program);
    command.args(rest).env_clear().envs(&how.env).current_dir(&how.folder).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // SAFETY: setsid is allowed between fork and exec
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    pc.limit(&mut command);
    let mut child = command.spawn()?;
    if apart.is_some() {
        child.wait()?; // it only starts the other one
    } else {
        std::thread::spawn(move || child.wait()); // or its entry would stay when it has ended
    }
    Ok(())
}

// ---------- what the buttons do -----------------------------------------------------------

/// Seconds that a program gets for closing.
const PATIENCE: f64 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Close,
    Force,
    Restart,
}

/// The processes of this group that run now, also those that it started meanwhile. known collects them.
fn members(pc: &Pc, group: &Group, known: &mut HashSet<Id>) -> Vec<Task> {
    let everything = Reader::default().read(pc);
    let tops = Tops::of(&everything);
    let belongs: Vec<bool> = everything
        .iter()
        .map(|t| {
            let near = match &group.key {
                Key::Process(_) => loose(t) && known.contains(&tops.top(t)),
                key => unit_key(t) == *key,
            };
            // what has come since the question was asked is never this app, or anything that holds the session together
            known.contains(&t.id()) || near && t.pid != this_app() && !is_vital_program(&t.name)
        })
        .collect();
    let found: Vec<Task> = everything.into_iter().zip(belongs).filter_map(|(t, yes)| yes.then_some(t)).collect();
    known.extend(found.iter().map(Task::id));
    found.into_iter().filter(|t| !t.over()).collect()
}

/// Does this need the password? only: a single process of the group.
pub fn needs_admin(pc: &Pc, group: &Group, only: Option<&Task>) -> bool {
    match only {
        None if group.unit.is_some() => !group.mine,
        _ => pc.uid != 0 && only.map_or(group.tasks.as_slice(), std::slice::from_ref).iter().any(|t| t.uid != Some(pc.uid)),
    }
}

/// only: a single process of the group. admin runs one action of the admin helper. Says in a sentence how it went.
pub fn act(pc: &Pc, what: What, group: &Group, only: Option<&Task>, admin: &mut dyn FnMut(&str) -> (i32, String)) -> String {
    act_within(pc, what, group, only, admin, PATIENCE)
}

fn act_within(pc: &Pc, what: What, group: &Group, only: Option<&Task>, admin: &mut dyn FnMut(&str) -> (i32, String), patience: f64) -> String {
    let title = only.map_or(&group.title, |t| &t.name);
    let done = || match what {
        What::Close => tr!("{title} was closed.", title),
        What::Force => tr!("{title} was stopped.", title),
        What::Restart => tr!("{title} was restarted.", title),
    };
    let chosen = only.map_or(group.tasks.as_slice(), std::slice::from_ref);
    if chosen.iter().all(|t| t.state == 'Z') {
        return tr!("{title} has already ended. Only its entry in the list is left, until the program that started it notices.", title);
    }
    if let Some(unit) = group.unit.as_deref().filter(|_| only.is_none()) {
        return if group.mine { act_on_own_unit(pc, what, unit, title, done()) } else { act_on_unit(pc, what, unit, title, done(), admin) };
    }
    let how = match what {
        What::Restart => match how_to_start(pc, group) {
            Ok(how) => Some(how),
            Err(why) => return why,
        },
        _ => None,
    };
    let mut known: HashSet<Id> = chosen.iter().map(Task::id).collect();
    let mut signal = |t: &Task, signal: Signal| {
        if t.uid == Some(pc.uid) || pc.uid == 0 {
            return send(pc, chosen.iter().find(|asked| asked.id() == t.id()).unwrap_or(t), signal);
        }
        let (code, said) = admin(&format!("process {} {} {}", signal.as_str().trim_start_matches("SIG"), t.pid, t.started));
        if code == 0 { Ok(()) } else { Err(said) }
    };
    let mut find = || only.map_or_else(|| members(pc, group, &mut known), |t| left(pc, std::slice::from_ref(t)));
    let (rest, problem) = end(pc, &mut find, what == What::Force, patience, &mut signal);
    if !rest.is_empty() {
        let problem = problem.filter(|p| !p.is_empty());
        if what == What::Force || problem.is_some() {
            return why_still_there(&rest).or(problem).unwrap_or_else(|| tr!("{title} is still there. Something starts it again each time.", title));
        }
        let again = if how.is_some() { tr!("It was not started again. ") } else { String::new() };
        return tr!("{title} is still open. It may be asking whether to save something, or it hangs. ", title)
            + &again
            + &tr!("Force stop ends it at once.");
    }
    match how.map(|how| start_and_look(pc, how)) {
        Some(Ok(false)) => tr!("{title} was closed, but it doesn't run again. Start it from the menu.", title),
        Some(Err(x)) => tr!("{title} was closed, but it couldn't be started again: {x}. Start it from the menu.", title, x),
        Some(Ok(true)) => tr!("{title} was closed and started again.", title),
        None => done(),
    }
}

fn act_on_unit(pc: &Pc, what: What, unit: &str, title: &str, done: String, admin: &mut dyn FnMut(&str) -> (i32, String)) -> String {
    let verb = match what {
        What::Close => "stop",
        What::Force => "kill",
        What::Restart => "restart",
    };
    let (code, said) = admin(&format!("service {verb} {unit}"));
    match code {
        0 if what == What::Restart => services::settle(pc, unit, false, title, services::Do::Restart),
        0 => services::came_back(pc, unit, false, title).unwrap_or(done),
        _ if !said.is_empty() => said,
        _ => tr!("{title} couldn't be changed.", title),
    }
}

fn act_on_own_unit(pc: &Pc, what: What, unit: &str, title: &str, done: String) -> String {
    if what == What::Force {
        return if services::force_own(pc, unit) { services::came_back(pc, unit, true, title).unwrap_or(done) } else { services::cannot_end(title) };
    }
    let verb = if what == What::Restart { "restart" } else { "stop" };
    let (code, _) = pc.run_for(100.0, ["systemctl", "--user", verb, "--", unit]);
    match code {
        0 if what == What::Restart => services::settle(pc, unit, true, title, services::Do::Restart),
        0 => services::came_back(pc, unit, true, title).unwrap_or(done),
        _ => tr!("{title} didn't react as it should. Look in the list whether it runs.", title),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pc::Clock;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Child;
    use std::time::Duration;
    use tempfile::TempDir;

    const ME: u32 = 1000;

    fn task(pid: i32, parent: i32, name: &str) -> Task {
        let p = Process { pid, parent, name: name.into(), state: 'S', terminal: 0, cpu: 0, started: pid as u64 * 10 };
        Task { memory: 10, uid: Some(ME), cpu: 1.0, ..p.into() }
    }
    /// In a unit of systemd: of the user's own one, or of the system.
    fn own(pid: i32, parent: i32, name: &str, unit: &str) -> Task {
        Task { unit: unit.into(), mine: true, ..task(pid, parent, name) }
    }
    fn of_root(pid: i32, parent: i32, name: &str, unit: &str) -> Task {
        Task { unit: unit.into(), uid: Some(0), ..task(pid, parent, name) }
    }
    fn entry(name: &str, program: &str) -> Entry {
        Entry { name: name.into(), program: program.into(), hidden: false, icon: format!("icon of {name}"), special: false }
    }
    fn names(list: &[(&str, &str, &str)]) -> Names {
        let mut names = Names::default();
        names.entries = list.iter().map(|(id, name, program)| (id.to_string(), entry(name, program))).collect();
        names
    }
    fn wait(milliseconds: u64) {
        std::thread::sleep(Duration::from_millis(milliseconds));
    }

    #[test]
    fn the_app_of_a_unit() {
        let names = names(&[
            ("org.kde.konsole", "Konsole", "konsole"),
            ("org.mozilla.firefox", "Firefox", "firefox"),
            ("brave-browser", "Brave", "brave-browser-stable"),
            ("firefox_firefox", "Firefox Snap", "snap"),
        ]);
        for (unit, wanted) in [
            ("app-org.kde.konsole-4711.scope", "Konsole"),
            ("app-org.kde.konsole@0123456789abcdef0123456789abcdef.service", "Konsole"),
            ("app-gnome-org.mozilla.firefox-4711.scope", "Firefox"),
            ("app-flatpak-org.mozilla.firefox-4711.scope", "Firefox"),
            ("app-brave\\x2dbrowser-0123456789abcdef0123456789abcdef.scope", "Brave"),
            ("snap.firefox.firefox-0c2ad7e1-4b5c-4c0c-8d3e-2c1c5a1b2c3d.scope", "Firefox Snap"),
        ] {
            assert_eq!(known_app(unit, &names).unwrap().1.unwrap().name, wanted, "{unit}");
        }
        assert_eq!(known_app("app-gnome-org.example.New-4711.scope", &names), Some(("org.example.New".into(), None)));
        assert_eq!(app_id("app-something@autostart.service"), None);
        assert_eq!(unit_name("app-\\x2fhome\\x2fme\\x2frun.sh@4f0c.service"), "/home/me/run.sh");
    }

    fn arranged(found: Vec<Task>) -> HashMap<String, Group> {
        let mut names = names(&[("org.kde.kate", "Kate", "kate"), ("org.mozilla.firefox", "Firefox", "firefox")]);
        names.programs.insert("kate".into(), entry("Kate", "kate"));
        names.about.insert(("cups.service".into(), false), "Printing".into());
        arrange(found, &names, ME).into_iter().map(|g| (g.title.clone(), g)).collect()
    }
    fn pids(g: &Group) -> Vec<i32> {
        g.tasks.iter().map(|t| t.pid).collect()
    }

    #[test]
    fn with_units() {
        let flatpak = "app-flatpak-org.mozilla.firefox-200.scope";
        let found = arranged(vec![
            of_root(1, 0, "systemd", "init.scope"),
            of_root(50, 1, "cupsd", "cups.service"),
            Task { uid: Some(4), ..of_root(51, 50, "helper", "cups.service") },
            own(100, 1, "systemd", "init.scope"),
            own(200, 100, "bwrap", flatpak),
            own(201, 200, "firefox", flatpak),
            own(300, 100, "baloo_file", "plasma-baloorunner.service"),
        ]);
        let firefox = &found["Firefox"];
        assert_eq!(
            (firefox.kind, firefox.flatpak.as_deref(), pids(firefox), &firefox.unit),
            (Kind::Apps, Some("org.mozilla.firefox"), vec![200, 201], &None)
        );
        assert_eq!((firefox.memory(), firefox.cpu()), (20, 2.0));
        let cups = &found["cups"];
        assert_eq!(
            (cups.kind, cups.about.as_str(), cups.unit.as_deref(), cups.mine, cups.tasks.len()),
            (Kind::System, "Printing", Some("cups.service"), false, 2)
        );
        let baloo = &found["plasma-baloorunner"];
        assert_eq!((baloo.kind, baloo.unit.as_deref(), baloo.mine), (Kind::Background, Some("plasma-baloorunner.service"), true));
    }

    #[test]
    fn a_game_has_its_name_instead_of_a_number() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        crate::steam::tests::with_games(&pc);
        let game = |number: u32, pid: i32| {
            let unit = format!("app-steam-app{number}-4711.scope");
            let part = |n: i32, name: &str, memory: u64| Task { memory, ..own(pid + n, pid, name, &unit) };
            vec![part(0, "reaper", 1), part(1, "wine64-preloader", 900), part(2, "NeonTown.exe", 500), part(3, "services.exe", 700)]
        };
        let tasks = [game(1091500, 100), game(77, 200)].concat();
        let mut names = Names::default();
        names.learn(&pc, tasks.iter().map(|t| t.unit.as_str()));
        let groups = arrange(tasks, &names, ME);
        let seen: Vec<_> = groups.iter().map(|g| (g.title.as_str(), g.icon.as_str(), g.kind, g.tasks.len())).collect();
        // Steam doesn't know the second one: the name of its program, never a number
        assert_eq!(seen, [("Neon Town", "steam_icon_1091500", Kind::Apps, 4), ("NeonTown.exe", "", Kind::Apps, 4)]);
    }

    #[test]
    fn a_program_that_only_runs_others() {
        let mut names = names(&[("org.example.editor", "Editor", "editor"), ("steam", "Steam", "steam")]);
        let entries = std::mem::take(&mut names.entries);
        names.read_menu(entries);
        let runs = |t: Task, runs: &str| Task { runs: runs.into(), ..t };
        let found = arrange(
            vec![
                runs(task(10, 1, "python3"), "backup.py"),
                runs(task(20, 1, "electron"), "editor"),
                own(30, 1, "steam", "app-steam@autostart.service"),
                own(40, 1, "thing", "app-\\x2fhome\\x2fme\\x2fThing\\x2dx86_64.AppImage@0123456789abcdef0123456789abcdef.service"),
                own(50, 1, "notes", "dbus-:1.2-org.example.Notes@0.service"),
            ],
            &names,
            ME,
        );
        let seen: Vec<_> = found.iter().map(|g| (g.title.as_str(), g.icon.as_str(), g.kind)).collect();
        assert_eq!(
            seen,
            [
                ("backup.py", "", Kind::Background),
                ("Editor", "icon of Editor", Kind::Apps),
                ("Steam", "icon of Steam", Kind::Background),
                ("Thing", "", Kind::Apps),
                ("Notes", "", Kind::Background),
            ]
        );
    }

    #[test]
    fn a_scope_without_an_app_has_the_name_of_its_program() {
        for unit in ["run-r0123456789abcdef.scope", "vte-spawn-0c2ad7e1-4b5c-4c0c-8d3e-2c1c5a1b2c3d.scope", "run-tux-crew-5.scope"] {
            assert_eq!(arranged(vec![own(30, 1, "tool", unit)])["tool"].kind, Kind::Background);
        }
    }

    /// X11 sessions and systems without systemd: a program and what it started.
    #[test]
    fn without_units() {
        let s = |t: Task| Task { unit: "session-2.scope".into(), ..t };
        let found = arranged(vec![
            of_root(1, 0, "init", ""),
            s(task(10, 1, "sway")),
            s(task(20, 10, "kate")),
            s(task(21, 20, "kate-helper")),
            s(Task { terminal: 5, ..task(30, 10, "bash") }),
            s(Task { terminal: 5, ..task(31, 30, "htop") }),
            of_root(40, 1, "crond", ""),
        ]);
        assert_eq!(
            (pids(&found["Kate"]), found["Kate"].kind, pids(&found["htop"]), found["crond"].kind),
            (vec![20, 21], Kind::Apps, vec![31], Kind::System)
        );
    }

    /// Also with the odd things a real list can hold, such as two processes that name each other as parent.
    #[test]
    fn every_process_is_in_one_group() {
        let found = vec![task(1, 0, "x"), task(2000, 3000, "a"), task(3000, 2000, "b"), task(4000, 99999, "c"), own(5000, 1, "", "weird name.scope")];
        let mut all: Vec<i32> = arrange(found, &Names::default(), ME).iter().flat_map(pids).collect();
        all.sort();
        assert_eq!(all, [1, 2000, 3000, 4000, 5000]);
    }

    #[test]
    fn the_real_list() {
        let (pc, mut reader) = (Pc::real(), Reader::default());
        reader.read(&pc);
        wait(100);
        let found = reader.read(&pc);
        let me = found.iter().find(|t| t.pid == this_app()).unwrap();
        assert_eq!(me.uid, Some(pc.uid));
        assert!(me.memory > 500_000 && found.iter().all(|t| (0.0..=100.0).contains(&t.cpu)));
        let many = found.len();
        assert_eq!(arrange(found, &Names::default(), pc.uid).iter().map(|g| g.tasks.len()).sum::<usize>(), many);
    }

    /// A made-up /proc with one program of the user, or of somebody else.
    fn program(pc: &Pc, pid: i32, moved: Option<(u64, u64)>, uid: u32, swap: u64) {
        pc.put(&format!("/proc/{pid}/stat"), format!("{pid} (sample) S 1 1 1 0 -1 0 0 0 0 0 10 5 0 0 20 0 1 0 777"));
        pc.put(&format!("/proc/{pid}/status"), format!("Name:\tsample\nUid:\t{uid}\t{uid}\t0\t0\nVmSwap:\t{swap} kB\n"));
        if let Some((read, written)) = moved {
            let rest = "cancelled_write_bytes: 5000000000\n";
            pc.put(&format!("/proc/{pid}/io"), format!("rchar: 999999999\nwchar: 999999999\nread_bytes: {read}\nwrite_bytes: {written}\n{rest}"));
        }
    }

    #[test]
    fn disk_use_of_the_own_programs() {
        let (folder, clock) = (TempDir::new().unwrap(), Clock::default());
        let pc = Pc::pretend(folder.path()).with_clock(&clock);
        let mut reader = Reader::default();
        let mut look = || {
            clock.forward(2.0);
            reader.read(&pc).iter().map(|t| t.disk).collect::<Vec<_>>()
        };
        program(&pc, 50, Some((1_000_000, 2_000_000)), ME, 0);
        program(&pc, 51, None, ME, 0); // a program that hides itself
        program(&pc, 52, Some((0, 0)), ME + 1, 0);
        assert_eq!(look(), [Some(0.0), None, None]);
        program(&pc, 50, Some((5_000_000, 4_000_000)), ME, 0);
        program(&pc, 52, Some((9_000_000, 9_000_000)), ME + 1, 0);
        assert_eq!(look(), [Some(3.0), None, None]);
        program(&pc, 50, Some((0, 0)), ME, 0); // never less than nothing
        assert_eq!(look()[0], Some(0.0));
    }

    #[test]
    fn swap() {
        let folder = TempDir::new().unwrap();
        let pc = Pc::pretend(folder.path());
        program(&pc, 50, None, ME, 300);
        program(&pc, 51, None, ME, 0);
        assert_eq!([50, 51, 999].map(|pid| swapped(&pc, pid)), [300 * 1024, 0, 0]);
    }

    #[test]
    fn an_app_has_the_sum_of_its_processes() {
        let mut group = Group::new(Key::Process((1, 10)), Kind::Apps, "A", vec![task(1, 0, "a"), task(2, 0, "b"), task(3, 0, "c")]);
        assert_eq!((group.gpu(), group.video(), group.disk()), (None, 0, None)); // nothing is known, which isn't the same as 0
        (group.tasks[0].gpu, group.tasks[1].gpu) = (Some(60.0), Some(55.0));
        (group.tasks[0].video, group.tasks[1].video, group.tasks[2].disk) = (5, 6, Some(1.5));
        assert_eq!((group.gpu(), group.video(), group.disk()), (Some(100.0), 11, Some(1.5)));
    }

    #[test]
    fn the_menu() {
        let folder = TempDir::new().unwrap();
        let pc = Pc::pretend(folder.path()).programs(&[(
            "systemctl --user list-units",
            0,
            "a.service loaded active running About  this one\nb.service loaded",
        )]);
        std::fs::create_dir_all(pc.path("/run/systemd/system")).unwrap();
        let put = |path: &str, text: &str| pc.put(&format!("/usr/share/applications/{path}"), text);
        put(
            "org.Kate.desktop",
            "x\n[Desktop Entry]\nName = Kate\nIcon=icon of Kate\nExec=env A=b \"/usr/bin/kate\" -b %U\n[Desktop Action x]\nName=Wrong\nExec=wrong\n",
        );
        put("kde4/Old.desktop", "[Desktop Entry]\nIcon=icon of kde4-old\nExec=old\nNoDisplay=True\n");
        put("notes.txt", "[Desktop Entry]\n");
        pc.put("/home/alex/.local/share/applications/org.kate.desktop", "[Desktop Entry]\nIcon=icon of My Kate\nName=My Kate\nExec=sh -c x\n");
        let mut names = Names::default();
        names.refresh(&pc);
        let hidden = Entry { hidden: true, ..entry("kde4-old", "old") };
        assert_eq!(names.entries, BTreeMap::from([("org.kate".into(), entry("My Kate", "sh")), ("kde4-old".into(), hidden)]));
        assert!(names.programs.is_empty()); // the shell is none, and a hidden one neither
        assert_eq!(names.about, HashMap::from([(("a.service".into(), true), "About  this one".into())]));
        std::fs::remove_file(pc.path("/home/alex/.local/share/applications/org.kate.desktop")).unwrap();
        assert_eq!(entries(&pc)["org.kate"], entry("Kate", "kate"));
    }

    #[test]
    fn what_holds_the_session_together() {
        let me = task(this_app(), 1, "tux-crew");
        for t in [
            task(1, 0, "systemd"),
            task(70, 1, "sddm"),
            task(69, 1, "gnome-session-s"),
            of_root(71, 1, "agent", "systemd-logind.service"),
            of_root(72, 1, "x", "user@1000.service"),
            of_root(72, 1, "x", "tux-crew-schedule.service"),
            me.clone(),
            task(this_app() + 100_000, this_app(), "step"),
        ] {
            assert!(forbidden(std::slice::from_ref(&t), &[t.clone(), me.clone()], None).is_some(), "{t:?}");
        }
        assert_eq!(forbidden(&[task(73, 1, "kate")], std::slice::from_ref(&me), None), None);
        assert_eq!(forbidden(&[of_root(74, 1, "x", "systemd-resolved.service")], &[me], None), None);
    }

    /// Processes of one account in the same session, as on desktops that give no program a unit of its own.
    fn put(pc: &Pc, list: &[(i32, i32, &str)]) {
        for (pid, parent, name) in list {
            pc.put(&format!("/proc/{pid}/stat"), format!("{pid} ({name}) S {parent} 1 1 0 -1 0 0 0 0 0 10 5 0 0 20 0 1 0 777"));
            pc.put(&format!("/proc/{pid}/status"), format!("Uid:\t{ME}\t{ME}\t{ME}\t{ME}\n"));
            pc.put(&format!("/proc/{pid}/cgroup"), "0::/user.slice/user-1000.slice/session-2.scope\n");
        }
    }

    #[test]
    fn a_process_that_becomes_another_program() {
        let folder = TempDir::new().unwrap();
        let clock = Clock::default();
        let pc = Pc::pretend(folder.path()).with_clock(&clock);
        pc.put("/proc/uptime", "5000.0 1.0");
        let mut reader = Reader::default();
        let mut name = |short: &str| {
            put(&pc, &[(4_000_100, 1, short)]);
            clock.forward(20.0);
            reader.read(&pc).remove(0)
        };
        let before = name("bash");
        assert_eq!((&before.name[..], &name("bash").name[..]), ("bash", "bash"));
        let after = name("sway");
        assert_eq!((&after.name[..], after.id()), ("sway", before.id()));
        assert!(turned_vital(&before, &Task { name: "systemd".into(), ..after.clone() }).is_some() && turned_vital(&before, &before).is_none());
        // the name counts that it had when the question was asked
        let group = Group::new(Key::Process(before.id()), Kind::Apps, "bash", vec![before.clone()]);
        name("systemd");
        for only in [None, Some(&before)] {
            for what in [What::Close, What::Force] {
                let said = acted(&pc, what, &group, only, (0, "")).0;
                assert!(said.contains("has become systemd meanwhile"), "{said}");
            }
        }
    }

    #[test]
    fn what_a_panel_has_started_stays_open() {
        let folder = TempDir::new().unwrap();
        let clock = Clock::default();
        let pc = Pc::pretend(folder.path()).with_clock(&clock);
        let me = this_app();
        let list = [
            (4_000_100, 4_000_050, "xfce4-panel"),
            (4_000_110, 4_000_100, "wrapper-2.0"),
            (4_000_200, 4_000_100, "soffice.bin"),
            (4_000_300, 4_000_100, "firefox"),
            (4_000_310, 4_000_300, "Web Content"),
            (4_000_400, 4_000_100, "xterm"),
            (4_000_410, 4_000_400, "bash"),
            (4_000_420, 4_000_410, "make"),
            (me, 4_000_100, "tux-crew"),
        ];
        let closes = |title: &str, force: bool, joins: &[(i32, i32, &str)]| {
            put(&pc, &list);
            let all = Reader::default().read(&pc);
            let g = arrange(all, &Names::default(), ME).into_iter().find(|g| g.title == title).unwrap();
            put(&pc, joins); // while the question was open
            let mut known: HashSet<Id> = g.tasks.iter().map(Task::id).collect();
            let mut got = vec![];
            let mut find = || members(&pc, &g, &mut known);
            let mut signal = |t: &Task, _: Signal| {
                got.push(t.name.clone());
                std::fs::remove_dir_all(pc.path(format!("/proc/{}", t.pid))).unwrap();
                Ok(())
            };
            let (rest, _) = end(&pc, &mut find, force, 1.0, &mut signal);
            assert!(rest.is_empty());
            got.sort();
            got
        };
        for force in [false, true] {
            assert_eq!(closes("xfce4-panel", force, &[]), ["xfce4-panel"]);
            assert_eq!(closes("xterm", force, &[]), ["xterm"]);
            assert_eq!(closes("bash", force, &[]), ["bash"]);
            assert_eq!(closes("firefox", force, &[(4_000_320, 4_000_300, "GPU Process")]), ["GPU Process", "Web Content", "firefox"]);
            // it can have started something that must run
            assert_eq!(closes("soffice.bin", force, &[(4_000_210, 4_000_200, "gdm-x-session")]), ["soffice.bin"]);
        }
    }

    #[test]
    fn a_service_in_a_container_is_not_the_one_of_the_pc() {
        let folder = TempDir::new().unwrap();
        let pc = Pc::pretend(folder.path());
        for (pid, unit) in [(50, "/system.slice/cron.service"), (900, "/lxc.payload.c1/system.slice/cron.service")] {
            put(&pc, &[(pid, 1, "cron")]);
            pc.put(&format!("/proc/{pid}/status"), "Uid:\t0\t0\t0\t0\n");
            pc.put(&format!("/proc/{pid}/cgroup"), format!("0::{unit}\n"));
        }
        let groups = arrange(Reader::default().read(&pc), &Names::default(), ME);
        let mut units: Vec<Option<String>> = groups.into_iter().map(|g| g.unit).collect();
        units.sort();
        assert_eq!(units, [None, Some("cron.service".into())]);
    }

    #[test]
    fn window_managers_and_sessions() {
        let t = |name: &str| task(500_000, 1, name);
        for name in ["dwm", "awesome", "qtile", "kwin_wayland_wr", "gnome-shell", "enlightenment", "Xwayland"] {
            let one = [t(name)];
            assert!(forbidden(&one, &one, None).is_none() && warning(&one, &one).unwrap().contains("draws your desktop"), "{name}");
        }
        for name in ["gdm-wayland-ses", "runsvdir", "elogind", "seatd"] {
            assert!(forbidden(&[t(name)], &[t(name)], None).is_some(), "{name}");
        }
        let all = vec![task(500, 1, "dwm"), task(501, 500, "firefox"), task(600, 1, "waybar"), task(601, 600, "gimp")];
        assert_eq!(arrange(all, &Names::default(), ME).len(), 4);
    }

    #[test]
    fn a_shortcut_to_a_game_or_a_website_names_nothing_else() {
        let folder = TempDir::new().unwrap();
        let pc = Pc::pretend(folder.path());
        let menu = |name: &str, text: &str| pc.put(&format!("/usr/share/applications/{name}.desktop"), format!("[Desktop Entry]\n{text}\n"));
        menu("steam", "Name=Steam\nIcon=steam\nExec=/usr/bin/steam %U");
        menu("Dota 2", "Name=Dota 2\nExec=steam steam://rungameid/570");
        menu("chromium", "Name=Chromium\nExec=/usr/bin/chromium %U");
        menu("chrome-abcd-Default", "Name=Mail\nExec=/usr/bin/chromium --profile-directory=Default --app-id=abcd");
        menu("a-writer", "Name=New letter\nExec=writer --new");
        menu("org.example.Writer", "Name=The Writer\nExec=writer %F");
        let names = Names::of_menu(&pc);
        for (program, name) in [("steam", "Steam"), ("chromium", "Chromium"), ("writer", "The Writer")] {
            assert_eq!(names.programs[program].name, name);
        }
    }

    #[test]
    fn a_flatpak_starts_again_in_the_users_language() {
        let folder = TempDir::new().unwrap();
        let pc = Pc::pretend(folder.path()).with_env("LANG", "de_DE.UTF-8").with_env("LANGUAGE", "de");
        let g = Group { flatpak: Some("org.example.App".into()), ..Group::new(Key::Process((5, 5)), Kind::Apps, "x", vec![]) };
        let env = how_to_start(&pc, &g).unwrap().env;
        let get = |name: &str| env.get(OsStr::new(name)).and_then(|v| v.to_str());
        assert_eq!((get("LC_ALL"), get("LANGUAGE"), get("LANG")), (None, Some("de"), Some("de_DE.UTF-8")));
    }

    #[test]
    fn it_looks_whether_it_runs_again() {
        let pc = Pc::real();
        let how = |words: &[&str]| Start {
            command: words.iter().map(OsString::from).collect(),
            env: std::env::vars_os().collect(),
            folder: "/".into(),
            unit: String::new(),
            bare: false,
        };
        assert!(!start_and_look(&pc, how(&["/bin/false"])).unwrap());
        assert!(start_and_look(&pc, how(&["/bin/sleep", "8"])).unwrap());
    }

    #[test]
    fn the_admin_helpers_steps() {
        let both = [of_root(500, 400, "bash", ""), of_root(501, 500, "dnf", "")];
        assert!(forbidden(&both[1..], &both, Some(500)).unwrap().contains("Tux Crew"));
        assert_eq!(forbidden(&both[1..], &both, None), None);
    }

    #[test]
    fn warnings() {
        let above = std::os::unix::process::parent_id() as i32;
        let everything = [task(above, 1, "konsole"), task(this_app(), above, "tux-crew")];
        let one = |name: &str| warning(&[of_root(5, 1, name, "")], &everything).unwrap_or_default();
        for (name, word) in [
            ("kwin_wayland", "desktop"),
            ("kwin_wayland_wr", "desktop"),
            ("plasmashell", "panel"),
            ("dnf5", "packages"),
            ("packagekitd", "packages"),
            ("dnf5daemon-serv", "packages"),
            ("unattended-upgr", "packages"),
            ("fwupd", "firmware"),
            ("NetworkManager", "network"),
            ("connmand", "network"),
            ("dhcpcd", "network"),
            ("kate", ""),
        ] {
            assert!(one(name).contains(word) && one(name).is_empty() == word.is_empty(), "{name}");
        }
        assert!(warning(&everything[..1], &everything).unwrap().contains("started from here"));
    }

    /// A program that ends with the test, together with what it started.
    struct Running(Child);
    impl Running {
        fn of(command: &mut Command) -> Running {
            command.stdin(Stdio::null()).stdout(Stdio::null()).process_group(0);
            // while another test starts something, that has the file that was just written open for a moment
            let mut tries = 0;
            let child = loop {
                match command.spawn() {
                    Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) && tries < 50 => (tries, _) = (tries + 1, wait(20)),
                    child => break child.unwrap(),
                }
            };
            let running = Running(child);
            wait(400);
            running
        }
        fn script(script: &str) -> Running {
            Running::of(Command::new("bash").args(["-c", script]))
        }
        fn pid(&self) -> i32 {
            self.0.id() as i32
        }
        fn task(&self) -> Task {
            Reader::default().read(&Pc::real()).into_iter().find(|t| t.pid == self.pid()).unwrap()
        }
        /// None: it still runs.
        fn code(&mut self, seconds: u64) -> Option<std::process::ExitStatus> {
            for _ in 0..=seconds * 20 {
                if let Some(code) = self.0.try_wait().unwrap() {
                    return Some(code);
                }
                wait(50);
            }
            None
        }
    }
    impl Drop for Running {
        fn drop(&mut self) {
            if self.0.try_wait().is_ok_and(|code| code.is_none()) {
                // SAFETY: only a signal, to a group that the test started and hasn't waited for
                unsafe { libc::killpg(self.pid(), libc::SIGKILL) };
                let _ = self.0.wait();
            }
        }
    }

    /// The process and its helpers, as they are now.
    fn with_helpers(pid: i32) -> impl FnMut() -> Vec<Task> {
        move || {
            let everything = Reader::default().read(&Pc::real());
            let near = family(pid, &everything);
            everything.into_iter().filter(|t| near.contains(&t.pid) && !t.over()).collect()
        }
    }

    #[test]
    fn never_another_process_with_the_same_number() {
        let (pc, mut p) = (Pc::real(), Running::script("sleep 60"));
        let t = read_stat(&pc, p.pid()).unwrap();
        assert_eq!(send(&pc, &Task { started: t.started + 1, ..t.clone() }, Signal::SIGKILL), Ok(()));
        assert_eq!(p.code(0), None);
        let folder = TempDir::new().unwrap();
        assert!(send(&Pc::pretend(folder.path()), &t, Signal::SIGKILL).is_err()); // a number of a made-up PC
        wait(100);
        assert_eq!(p.code(0), None);
        assert_eq!(send(&pc, &t, Signal::SIGKILL), Ok(()));
        assert!(p.code(5).is_some());
        assert_eq!(send(&pc, &t, Signal::SIGKILL), Ok(())); // has ended
    }

    #[test]
    fn closing_lets_it_tidy_up() {
        let (pc, folder) = (Pc::real(), TempDir::new().unwrap());
        let p = Running::script(&format!("trap 'touch {}/saved; exit' TERM; while :; do sleep 0.1; done", folder.path().display()));
        assert_eq!(end(&pc, &mut with_helpers(p.pid()), false, 8.0, &mut |t, s| send(&pc, t, s)), (vec![], None));
        assert!(folder.path().join("saved").exists());
    }

    #[test]
    fn one_that_does_not_want_to_close() {
        use std::os::unix::process::ExitStatusExt;
        let (pc, mut p) = (Pc::real(), Running::script("trap '' TERM; while :; do sleep 0.1; done"));
        let ends = |force, patience| end(&pc, &mut with_helpers(p.pid()), force, patience, &mut |t, s| send(&pc, t, s)).0;
        assert!(ends(false, 0.5).iter().any(|t| t.pid == p.0.id() as i32));
        assert_eq!(ends(true, 8.0), []);
        assert_eq!(p.code(5).unwrap().signal(), Some(libc::SIGKILL));
    }

    fn not_in_a_terminal(t: Task) -> Task {
        Task { terminal: 0, ..t }
    }
    fn how(command: &mut Command) -> Start {
        let p = Running::of(command);
        let t = not_in_a_terminal(p.task());
        how_to_start(&Pc::real(), &Group::new(Key::Process(t.id()), Kind::Apps, "tool", vec![t])).unwrap()
    }
    fn executable(path: &Path, text: &str) {
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn the_same_command_folder_and_settings() {
        let folder = TempDir::new().unwrap();
        let path = std::env::var_os("PATH").unwrap();
        let how = how(Command::new("sleep")
            .arg("61.5")
            .current_dir(folder.path())
            .env_clear()
            .env("PATH", path)
            .env("MY_WORD", "a=b\nc")
            .env("XDG_ACTIVATION_TOKEN", "old"));
        assert_eq!((&how.command[1..], how.folder), (&["61.5".into()][..], folder.path().canonicalize().unwrap()));
        assert_eq!((how.env.get(OsStr::new("MY_WORD")), how.env.contains_key(OsStr::new("XDG_ACTIVATION_TOKEN"))), (Some(&"a=b\nc".into()), false));
    }

    /// Linux writes its interpreter in front. Started like that, it would be called bash from then on.
    #[test]
    fn a_script_starts_as_itself() {
        let folder = TempDir::new().unwrap();
        for name in ["a tool", "a tool with a long name"] {
            let script = folder.path().join(name);
            executable(&script, "#!/bin/bash -e\nsleep 5; :\n");
            let again = how(Command::new(&script).arg("word"));
            assert_eq!((again.command, again.bare), (vec![script.clone().into(), "word".into()], false), "{name}");
            assert_eq!(how(Command::new("bash").arg(&script).arg("word")).command[1..], [script.as_os_str(), OsStr::new("word")]);
        }
    }

    #[test]
    fn an_appimage_starts_from_its_file() {
        let folder = TempDir::new().unwrap();
        let (program, file) = (folder.path().join("usr/bin/tool"), folder.path().join("Tool.AppImage"));
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::copy("/bin/sleep", &program).unwrap();
        executable(&file, "#!/bin/sh\n");
        let how = how(Command::new(&program).arg("60").env_clear().env("PATH", "/usr/bin").env("APPIMAGE", &file).env("APPDIR", folder.path()));
        assert_eq!((how.command, how.bare, how.env.contains_key(OsStr::new("APPDIR"))), (vec![file.into()], true, false));
    }

    #[test]
    fn a_started_program_does_not_belong_to_this_app() {
        let (pc, folder) = (Pc::real(), TempDir::new().unwrap());
        let file = folder.path().join("numbers");
        let words = ["sh".to_string(), "-c".into(), format!("echo $$ $PPID >{}; sleep 1", file.display())];
        start(
            &pc,
            &Start {
                command: words.map(OsString::from).to_vec(),
                env: std::env::vars_os().collect(),
                folder: "/".into(),
                unit: String::new(),
                bare: false,
            },
        )
        .unwrap();
        wait(700);
        let text = std::fs::read_to_string(file).unwrap();
        let numbers: Vec<i32> = text.split_whitespace().map(|n| n.parse().unwrap()).collect();
        assert_ne!(numbers[1], this_app());
        assert!(!family(this_app(), &Reader::default().read(&pc)).contains(&numbers[0]));
    }

    /// So that the list shows it under the same name as before.
    #[test]
    fn its_new_unit_keeps_the_app() {
        let names = names(&[("org.kde.kate", "Kate", "kate")]);
        for old in ["app-org.kde.kate-4711.scope", "app-org.kde.kate@0123456789abcdef0123456789abcdef.service"] {
            let new = next_unit(old);
            assert_eq!(known_app(&new, &names).unwrap().1.unwrap().name, "Kate");
            assert_ne!(new, old);
        }
        assert!(next_unit("session-2.scope").strip_prefix("run-tux-crew-").and_then(|n| n.strip_suffix(".scope")).is_some_and(is_number));
    }

    #[test]
    fn says_why_not() {
        let pc = Pc::real();
        let me = |pid| Task { uid: Some(pc.uid), ..task(pid, 1, "x") };
        for (t, word) in [
            (Task { uid: Some(pc.uid + 1), ..me(5) }, "own programs"),
            (Task { terminal: 3, ..me(5) }, "terminal"),
            (me((1 << 22) + 5), "how it was started"),
        ] {
            let why = how_to_start(&pc, &Group::new(Key::Process(t.id()), Kind::Apps, "x", vec![t])).unwrap_err();
            assert!(why.contains(word), "{why}");
        }
    }

    #[test]
    fn flatpak_and_snap() {
        let group = || Group::new(Key::Process((5, 50)), Kind::Apps, "x", vec![task(5, 1, "bwrap")]);
        let command = |g: Group| how_to_start(&Pc::real(), &g).unwrap().command;
        assert_eq!(command(Group { flatpak: Some("org.example.App".into()), ..group() }), ["flatpak", "run", "org.example.App"]);
        assert_eq!(command(Group { snap: Some("firefox".into()), ..group() }), ["snap", "run", "firefox"]);
    }

    /// A script that runs, and the group that the window would show for it.
    fn tool(script: &str) -> (Running, Group, TempDir) {
        let folder = TempDir::new().unwrap();
        let file = folder.path().join("sample-tool");
        executable(&file, &format!("#!/bin/bash\n{script}"));
        let p = Running::of(&mut Command::new(&file));
        let t = not_in_a_terminal(p.task());
        (p, Group::new(Key::Process(t.id()), Kind::Background, "tool", vec![t]), folder)
    }
    const POLITE: &str = "trap 'exit' TERM; while :; do sleep 0.1; done";
    const STUBBORN: &str = "trap '' TERM; while :; do sleep 0.1; done";

    fn acted(pc: &Pc, what: What, group: &Group, only: Option<&Task>, answer: (i32, &str)) -> (String, Vec<String>) {
        let mut asked = vec![];
        let mut admin = |line: &str| {
            asked.push(line.to_string());
            (answer.0, answer.1.to_string())
        };
        (act_within(pc, what, group, only, &mut admin, 2.0), asked)
    }

    #[test]
    fn close() {
        let (mut p, group, _folder) = tool(POLITE);
        assert_eq!(acted(&Pc::real(), What::Close, &group, None, (0, "")), ("tool was closed.".into(), vec![]));
        assert_eq!(p.code(5).unwrap().code(), Some(0));
    }

    #[test]
    fn restart_starts_the_same_program_again() {
        let folder = TempDir::new().unwrap();
        let log = folder.path().join("log");
        let (mut p, group, _file) = tool(&format!("echo $$ >>{}; trap 'exit' TERM; for n in {{1..30}}; do sleep 0.1; done", log.display()));
        assert_eq!(acted(&Pc::real(), What::Restart, &group, None, (0, "")).0, "tool was closed and started again.");
        assert!(p.code(5).is_some());
        wait(1000);
        let text = std::fs::read_to_string(&log).unwrap();
        let numbers: Vec<&str> = text.split_whitespace().collect();
        assert!(numbers.len() == 2 && numbers[0] != numbers[1], "{numbers:?}");
    }

    #[test]
    fn one_that_stays_is_not_started_twice() {
        let folder = TempDir::new().unwrap();
        let log = folder.path().join("log");
        let (mut p, group, _file) = tool(&format!("echo $$ >>{}; {STUBBORN}", log.display()));
        let said = acted(&Pc::real(), What::Restart, &group, None, (0, "")).0;
        assert!(said.contains("still open") && said.contains("not started again") && said.contains("Force stop"), "{said}");
        wait(300);
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);
        assert_eq!(acted(&Pc::real(), What::Force, &group, None, (0, "")).0, "tool was stopped.");
        assert!(p.code(5).is_some());
    }

    #[test]
    fn a_single_process_of_an_app() {
        use std::os::unix::process::ExitStatusExt;
        let ((mut a, group, _one), (mut b, other, _two)) = (tool(POLITE), tool(POLITE));
        let both = Group::new(group.key.clone(), Kind::Apps, "tool", [group.tasks, other.tasks.clone()].concat());
        acted(&Pc::real(), What::Force, &both, Some(&other.tasks[0]), (0, ""));
        assert_eq!((a.code(0), b.code(5).unwrap().signal()), (None, Some(libc::SIGKILL)));
    }

    #[test]
    fn services_are_left_to_systemd() {
        let (folder, clock) = (TempDir::new().unwrap(), Clock::default());
        let answers = [
            ("systemctl --system show", 0, "Id=cups.service\nActiveState=active\nSubState=running"),
            ("systemctl --user show", 0, "Id=x.service\nActiveState=active\nSubState=running"),
            ("systemctl --user restart -- x.service", 0, ""),
        ];
        let pc = Pc::pretend(folder.path()).with_clock(&clock).programs(&answers);
        let system = Group {
            unit: Some("cups.service".into()),
            ..Group::new(Key::Unit("cups.service".into(), false, None), Kind::System, "cups", vec![of_root(5, 1, "cupsd", "cups.service")])
        };
        for (what, wanted) in
            [(What::Close, "service stop cups.service"), (What::Force, "service kill cups.service"), (What::Restart, "service restart cups.service")]
        {
            assert_eq!(acted(&pc, what, &system, None, (0, "")).1, [wanted]);
        }
        assert_eq!(acted(&pc, What::Restart, &system, None, (0, "")).0, "cups was restarted.");
        assert_eq!(acted(&pc, What::Close, &system, None, (1, "Refused: x")).0, "Refused: x");
        assert!(needs_admin(&pc, &system, None));
        let own_one = own(5, 1, "x", "x.service");
        let group = Group { unit: Some("x.service".into()), mine: true, ..Group::new(unit_key(&own_one), Kind::Background, "x", vec![own_one]) };
        assert_eq!(acted(&pc, What::Restart, &group, None, (0, "")), ("x was restarted.".into(), vec![]));
        assert!(acted(&pc, What::Close, &group, None, (0, "")).0.contains("didn't react"));
        assert!(!needs_admin(&pc, &group, None));
        // systemd says yes to one that fails right after that
        let broken = pc.clone().programs(&[
            ("systemctl --user show", 0, "Id=x.service\nActiveState=failed\nSubState=failed\nResult=exit-code\nExecMainStatus=1"),
            ("systemctl --user restart -- x.service", 0, ""),
        ]);
        assert!(acted(&broken, What::Restart, &group, None, (0, "")).0.starts_with("x was restarted, but it failed at once."));
    }

    #[test]
    fn a_process_of_another_account_goes_through_the_helper() {
        let folder = TempDir::new().unwrap();
        let pc = Pc::pretend(folder.path());
        let t = Task { started: 777, uid: Some(ME + 7), ..task(70, 1, "sample") };
        let group = Group::new(Key::Process(t.id()), Kind::System, "other", vec![t.clone()]);
        assert_eq!(acted(&pc, What::Force, &group, None, (0, "")), ("other was stopped.".into(), vec![])); // it has ended already
        program(&pc, 70, None, ME + 7, 0);
        assert!(needs_admin(&pc, &group, None) && needs_admin(&pc, &group, Some(&t)));
        let mut asked = vec![];
        let said = act(&pc, What::Force, &group, None, &mut |line| {
            asked.push(line.to_string());
            std::fs::remove_dir_all(pc.path("/proc/70")).unwrap();
            (0, String::new())
        });
        assert_eq!((said.as_str(), asked), ("other was stopped.", vec!["process KILL 70 777".to_string()]));
    }

    #[test]
    fn a_zombie() {
        let t = Task { state: 'Z', ..task(5, 1, "x") };
        let group = Group::new(Key::Process(t.id()), Kind::System, "x", vec![t]);
        assert!(acted(&Pc::real(), What::Force, &group, None, (0, "")).0.contains("already ended"));
    }
}
