// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The services of the system and of the user, for the Task Manager page: what each one does now, why it failed, and whether it starts with the PC.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use nix::sys::signal::Signal;
use regex::Regex;
use serde_json::Value;

use crate::odd;
use crate::pc::Pc;
use crate::text::clean_line;
use crate::tr;
use crate::units::{is_usb_guard, is_vital, never_enable, never_start};
use crate::{names, units};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Failed,
    /// Stopped, although it starts with the PC.
    Missing,
    Active,
    Stopped,
}
impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Failed, Kind::Missing, Kind::Active, Kind::Stopped];

    pub fn title(self) -> String {
        match self {
            Kind::Failed => tr!("Failed"),
            Kind::Missing => tr!("Stopped, although they start with the PC"),
            Kind::Active => tr!("Active"),
            Kind::Stopped => tr!("Stopped"),
        }
    }
}

/// Does it start with the PC, or for the user's own ones, when signing in?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Starts {
    Yes,
    UntilRestart,
    No,
    Blocked,
    ByScript,
    WhenNeeded,
}
impl Starts {
    fn of(state: &str) -> Starts {
        match state {
            "enabled" => Starts::Yes,
            "enabled-runtime" => Starts::UntilRestart,
            "linked" | "linked-runtime" | "disabled" => Starts::No,
            "masked" | "masked-runtime" => Starts::Blocked,
            "generated" => Starts::ByScript,
            _ => Starts::WhenNeeded,
        }
    }

    pub fn text(self) -> String {
        match self {
            Starts::Yes => tr!("Yes"),
            Starts::UntilRestart => tr!("Until a restart"),
            Starts::No => tr!("No"),
            Starts::Blocked => tr!("Blocked"),
            Starts::ByScript => tr!("By a script"),
            Starts::WhenNeeded => tr!("When needed"),
        }
    }
}

/// What can be done with one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Do {
    Start,
    Stop,
    /// At once, without a chance to save anything.
    Force,
    Restart,
    Enable,
    Disable,
}
impl Do {
    pub fn word(self) -> &'static str {
        match self {
            Do::Start => "start",
            Do::Stop => "stop",
            Do::Force => "kill",
            Do::Restart => "restart",
            Do::Enable => "enable",
            Do::Disable => "disable",
        }
    }

    fn done(self, mine: bool) -> String {
        match self {
            Do::Start => tr!("was started"),
            Do::Stop | Do::Force => tr!("was stopped"),
            Do::Restart => tr!("was restarted"),
            Do::Enable if mine => tr!("starts with your account from now on"),
            Do::Enable => tr!("starts with the PC from now on"),
            Do::Disable if mine => tr!("doesn't start with your account any more"),
            Do::Disable => tr!("doesn't start with the PC any more"),
        }
    }
}

const FIELDS: &str = "Id,Description,LoadState,ActiveState,SubState,UnitFileState,Type,Result,ExecMainCode,ExecMainStatus,NRestarts,TriggeredBy,\
                      WantedBy,ConditionResult,FragmentPath,Names,SuccessAction,FailureAction,ConsistsOf,Job";
/// What a usual start of the PC reaches.
const NORMAL: [&str; 3] = ["multi-user.target", "graphical.target", "default.target"];
/// Seconds to wait for the end of a start.
const PATIENCE: f64 = 20.0;
/// Seconds until the list on the disk is read again.
const FRESH: f64 = 30.0;

/// Units of the system that often fail without anything being wrong, by their name without ".service", and what they are for.
pub fn harmless(pc: &Pc, name: &str) -> Option<String> {
    match name {
        "imsettings-start" => Some(tr!("starts typing helpers for languages such as Chinese or Japanese. Ignore it if you don't use one")),
        "plasma-startupsound" => Some(tr!("only plays the KDE start-up sound")),
        "nvidia-settings-user" if pc.env("XDG_SESSION_TYPE").as_deref() == Some("wayland") => {
            Some(tr!("loads NVIDIA settings for X11. It has nothing to do on Wayland"))
        }
        _ => None,
    }
}

/// Units that this app makes itself: they are changed on the Schedule page.
pub(crate) fn ours(unit: &str) -> bool {
    [names::ID, names::OTHER_ID].iter().any(|id| unit.strip_prefix(id).is_some_and(|rest| rest.starts_with('-')))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Service {
    pub unit: String,
    /// Of the user's own systemd, not of the system.
    pub mine: bool,
    pub about: String,
    pub kind: Kind,
    /// What it does now, for people.
    pub word: String,
    pub starts: Starts,
    /// As systemd calls it: whether it is turned on, what it does, and how it ended.
    pub state: String,
    pub active: String,
    pub result: String,
    pub code: i32,
    pub status: i32,
    pub restarts: u32,
    pub triggers: Vec<String>,
    /// systemd stops these together with it, and doesn't start them again with it.
    pub parts: Vec<String>,
    pub file: String,
    pub names: Vec<String>,
    /// systemd turns off the PC, or restarts it, when this one has ended.
    pub ends_pc: bool,
}

impl Service {
    pub fn name(&self) -> &str {
        self.unit.strip_suffix(".service").unwrap_or(&self.unit)
    }

    /// Why it needs a look, in one sentence. Nothing for the others.
    pub fn why(&self, pc: &Pc) -> Option<String> {
        match self.kind {
            Kind::Missing => return Some(tr!("It starts with the PC, but it isn't running now. Either somebody stopped it, or it ended by itself.")),
            Kind::Failed => {}
            _ => return None,
        }
        let status = self.status;
        let name = Signal::try_from(status).map_or_else(|_| tr!("signal {status}", status), |s| s.as_str().into());
        let mut words = match self.result.as_str() {
            // the program itself never ran, or it ended well
            "exit-code" | "signal" | "core-dump" if status == 0 && self.code == 0 => {
                tr!("A command that belongs to its start failed. Its messages say which.")
            }
            "exit-code" if matches!(status, 126 | 127 | 203) => tr!("Its program couldn't be started: it is missing, or it may not be run."),
            "exit-code" => tr!("It ended with error code {status}.", status),
            "signal" => tr!("It was ended by {name}.", name),
            "core-dump" => tr!("It crashed ({name}).", name),
            "timeout" => tr!("It took too long to start or to stop, so systemd ended it."),
            "watchdog" => tr!("It didn't answer any more, so systemd ended it."),
            "oom-kill" => tr!("The PC ran out of memory, so it was ended."),
            "start-limit-hit" => tr!("It failed several times in a row, so systemd stopped trying."),
            "resources" => tr!("systemd couldn't prepare what it needs to run."),
            "protocol" => tr!("It didn't tell systemd that it is ready."),
            "exec-condition" => tr!("Its own check said that it can't run here."),
            "" | "success" => tr!("systemd doesn't say why."),
            result => tr!("systemd says: {result}.", result),
        };
        if self.restarts > 1 {
            words += &tr!(" It was started again {restarts} times.", restarts = self.restarts);
        }
        if let Some(harmless_units) = harmless(pc, self.name()) {
            words += &tr!(" Usually harmless: {harmless_units}.", harmless_units);
        }
        Some(words)
    }

    /// Which buttons it gets.
    pub fn can(&self) -> Vec<Do> {
        let mut found = match self.active.as_str() {
            "active" | "reloading" | "activating" | "deactivating" => vec![Do::Stop, Do::Force, Do::Restart],
            _ if self.starts != Starts::Blocked => vec![Do::Start],
            _ => vec![],
        };
        match self.state.as_str() {
            "enabled" => found.push(Do::Disable),
            "disabled" => found.push(Do::Enable),
            _ => {}
        }
        found
    }

    /// Its own state is still on the way.
    fn moving(&self) -> bool {
        matches!(self.active.as_str(), "activating" | "deactivating")
    }
}

// ---------- reading --------------------------------------------------------------

/// One that isn't loaded: only its file is there.
fn at_rest(unit: &str, state: &str, mine: bool) -> Service {
    Service {
        unit: unit.into(),
        mine,
        about: unit.into(),
        kind: Kind::Stopped,
        word: tr!("Stopped"),
        starts: Starts::of(state),
        state: state.into(),
        active: "inactive".into(),
        result: String::new(),
        code: 0,
        status: 0,
        restarts: 0,
        triggers: vec![],
        parts: vec![],
        file: String::new(),
        names: vec![],
        ends_pc: false,
    }
}

fn one(block: &str, mine: bool) -> Option<Service> {
    let values: HashMap<&str, &str> = block.lines().filter_map(|line| line.split_once('=')).collect();
    let get = |name: &str| values.get(name).copied().unwrap_or_default();
    let list = |name: &str| get(name).split_whitespace().map(String::from).collect::<Vec<_>>();
    let unit = get("Id");
    if !unit.ends_with(".service") || ours(unit) || get("LoadState") == "not-found" {
        return None;
    }
    let (active, sub, state, triggers) = (get("ActiveState"), get("SubState"), get("UnitFileState"), list("TriggeredBy"));
    let should_run = || {
        let usual = get("WantedBy").split_whitespace().any(|target| NORMAL.contains(&target));
        state == "enabled" && get("Type") != "oneshot" && triggers.is_empty() && get("ConditionResult") != "no" && usual
    };
    let (kind, word) = match active {
        "failed" => (Kind::Failed, tr!("Failed")),
        _ if sub.starts_with("auto-restart") && get("Result") != "success" => (Kind::Failed, tr!("Keeps failing")),
        "active" => (
            Kind::Active,
            match sub {
                "running" => tr!("Running"),
                "exited" => tr!("Done"),
                _ => tr!("Active"),
            },
        ),
        "reloading" | "refreshing" => (Kind::Active, tr!("Running")),
        "activating" => (Kind::Active, tr!("Starting")),
        "deactivating" => (Kind::Active, tr!("Stopping")),
        "maintenance" => (Kind::Active, tr!("Busy")),
        "inactive" if should_run() => (Kind::Missing, tr!("Stopped")),
        _ => (Kind::Stopped, tr!("Stopped")),
    };
    let starts = match Starts::of(state) {
        Starts::No if !triggers.is_empty() => Starts::WhenNeeded,
        starts => starts,
    };
    Some(Service {
        about: Some(get("Description")).filter(|d| !d.is_empty()).unwrap_or(unit).into(),
        kind,
        word,
        starts,
        active: active.into(),
        result: get("Result").into(),
        code: get("ExecMainCode").parse().unwrap_or(0),
        status: get("ExecMainStatus").parse().unwrap_or(0),
        restarts: get("NRestarts").parse().unwrap_or(0),
        triggers,
        parts: list("ConsistsOf").into_iter().filter(|name| name.ends_with(".service") && !ours(name)).collect(),
        file: get("FragmentPath").into(),
        names: list("Names"),
        ends_pc: ["SuccessAction", "FailureAction"].iter().any(|k| !matches!(get(k), "none" | "")),
        ..at_rest(unit, state, mine)
    })
}

/// text: what "systemctl show" says. files: every service on the disk with its state, for those that systemd hasn't loaded.
pub fn parse(text: &str, files: &BTreeMap<String, String>, mine: bool) -> Vec<Service> {
    let mut found: Vec<Service> = vec![];
    let mut places: HashMap<String, usize> = HashMap::new();
    for s in text.split("\n\n").filter_map(|block| one(block, mine)) {
        match places.get(&s.unit) {
            Some(place) => found[*place] = s,
            None => {
                places.insert(s.unit.clone(), found.len());
                found.push(s);
            }
        }
    }
    let spare = |unit: &str, state: &str| {
        !places.contains_key(unit) && unit.ends_with(".service") && !unit.contains("@.") && !matches!(state, "alias" | "bad" | "") && !ours(unit)
    };
    found.extend(files.iter().filter(|(unit, state)| spare(unit, state)).map(|(unit, state)| at_rest(unit, state, mine)));
    found
}

#[derive(Default)]
struct OnDisk {
    files: BTreeMap<String, String>,
    about: String,
    read_at: Option<f64>,
}

/// Remembers what is on the disk for a while: only what runs changes often.
#[derive(Default)]
pub struct Reader {
    /// "sync@bob.service|system" or "...|you": turned off here, and systemd doesn't list such a one any more.
    pub remembered: BTreeSet<String>,
    /// Of the system, and of the user.
    disk: [OnDisk; 2],
}

impl Reader {
    pub fn new(remembered: BTreeSet<String>) -> Reader {
        Reader { remembered, ..Reader::default() }
    }

    /// The next time, the list on the disk is read again as well.
    pub fn forget(&mut self) {
        self.disk.iter_mut().for_each(|d| d.read_at = None);
    }

    pub fn read(&mut self, pc: &Pc) -> Result<Vec<Service>, String> {
        let mut found = self.ask(pc, false)?;
        // no systemd for the user, such as when the app was started by root
        found.extend(self.ask(pc, true).unwrap_or_default());
        Ok(found)
    }

    fn ask(&mut self, pc: &Pc, mine: bool) -> Result<Vec<Service>, String> {
        let show = |limit: f64, units: &[&str]| {
            let base = [if mine { "--user" } else { "--system" }, "show", "--no-pager", "-p", FIELDS, "--"];
            pc.run_for(limit, std::iter::once("systemctl").chain(base).chain(units.iter().copied()))
        };
        let (code, loaded) = show(20.0, &["*.service"]);
        if code != 0 {
            return Err(tr!("systemd didn't answer."));
        }
        let here: HashSet<&str> = loaded.lines().filter_map(|line| line.strip_prefix("Id=")).collect();
        let disk = &mut self.disk[usize::from(mine)];
        if disk.read_at.is_none_or(|at| pc.steady() - at >= FRESH) {
            disk.files = listed(pc, mine);
            for (unit, whose) in self.remembered.iter().filter_map(|r| r.split_once('|')) {
                if whose == (if mine { "you" } else { "system" }) && unit.contains('@') {
                    disk.files.entry(unit.into()).or_insert_with(|| "disabled".into());
                }
            }
            let rest: BTreeMap<String, String> =
                disk.files.iter().filter(|(u, _)| !here.contains(u.as_str())).map(|(u, s)| (u.clone(), s.clone())).collect();
            let rest = parse("", &rest, mine);
            disk.about = if rest.is_empty() { String::new() } else { show(30.0, &rest.iter().map(|s| s.unit.as_str()).collect::<Vec<_>>()).1 };
            disk.read_at = Some(pc.steady());
        }
        let mut found = parse(&loaded, &BTreeMap::new(), mine);
        found.extend(parse(&disk.about, &disk.files, mine).into_iter().filter(|s| !here.contains(s.unit.as_str())));
        found.sort_by_cached_key(|s| s.name().to_lowercase());
        Ok(found)
    }
}

/// Every service on the disk, and whether it is turned on.
fn listed(pc: &Pc, mine: bool) -> BTreeMap<String, String> {
    let whose = if mine { "--user" } else { "--system" };
    unit_files(pc, &["TASK MANAGER", "STARTUP"], whose, "service").unwrap_or_default()
}

/// The files of systemd for one kind of unit, and their states. None: it didn't answer, or not in a way that can be read.
pub fn unit_files(pc: &Pc, parts: &'static [&'static str], whose: &str, kind: &str) -> Option<BTreeMap<String, String>> {
    let only = format!("--type={kind}");
    let cmd = ["systemctl", whose, "list-unit-files", &only, "--no-pager", "--output=json"];
    let word = |row: &Value, name: &str| row.get(name).and_then(Value::as_str).map(String::from);
    odd::ask(pc, parts, 20.0, &cmd, |said| match serde_json::from_str::<Value>(said) {
        Ok(rows) if odd::rows_with(&rows, "unit_file") => {
            Some(rows.as_array()?.iter().filter_map(|row| Some((word(row, "unit_file")?, word(row, "state").unwrap_or_default()))).collect())
        }
        Ok(_) => None,
        Err(_) => as_table(said, kind),
    })
}

/// What a systemd says that doesn't know JSON for this: a line for each, with its name and its state first.
fn as_table(said: &str, kind: &str) -> Option<BTreeMap<String, String>> {
    let row = |line: &str| {
        let mut words = line.split_whitespace();
        let name = words.next().filter(|name| name.rsplit_once('.').is_some_and(|(_, end)| end == kind))?;
        Some((name.to_string(), words.next().filter(|state| state.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'))?.to_string()))
    };
    let found: BTreeMap<String, String> = said.lines().filter_map(row).collect();
    (!found.is_empty()).then_some(found)
}

/// Its last lines since the PC started. Nothing if there are none, or if this account may not read them.
pub fn log(pc: &Pc, service: &Service, lines: usize) -> Vec<String> {
    let (whose, many) = (if service.mine { "--user-unit" } else { "-u" }, lines.to_string());
    let (code, out) = pc.run_for(20.0, ["journalctl", whose, &service.unit, "-b", "-q", "--no-pager", "--no-hostname", "-o", "short", "-n", &many]);
    if code == 0 { out.lines().map(clean_line).collect() } else { vec![] }
}

// ---------- what may be done -----------------------------------------------------

/// A pattern for the whole text.
fn whole(pattern: &str) -> Regex {
    Regex::new(&format!("^(?:{pattern})$")).expect("a pattern")
}

static NETWORK: LazyLock<Regex> = LazyLock::new(|| {
    whole(concat!(
        r"NetworkManager|wpa_supplicant(@.*)?|iwd|connman|dhcpcd(@.*)?|dhclient.*|networking|network|systemd-resolved|",
        r"ModemManager|netctl.*|wicked.*|tailscaled|netplan.*",
    ))
});
const FIREWALL: [&str; 8] = ["firewalld", "ufw", "nftables", "iptables", "ip6tables", "netfilter-persistent", "shorewall", "SuSEfirewall2"];
static DESKTOP: LazyLock<Regex> = LazyLock::new(|| {
    whole(concat!(
        r"(?i)plasma-kwin.*|plasma-core.*|plasma-ksmserver|plasma-workspace.*|gnome-session.*|org\.gnome\.Shell.*|",
        r"org\.gnome\.SettingsDaemon.*|xfce4-session|cosmic-.*|niri|sway.*|hyprland.*|wayland-wm.*|wayland-session.*|seatd|elogind",
    ))
});
static REMOTE: LazyLock<Regex> = LazyLock::new(|| whole(r"sshd?(@.*)?|dropbear|telnet.*|xrdp.*|x11vnc.*|vncserver.*|smbd?|smb|nmbd?|vsftpd|proftpd"));

fn is_sound(name: &str) -> bool {
    name.starts_with("pipewire") || matches!(name, "wireplumber" | "pulseaudio")
}

/// Why this can't be done from here, or nothing. The admin helper checks the same for what belongs to the system.
pub fn refuse(pc: &Pc, service: &Service, what: Do) -> Option<String> {
    let name = service.name();
    let any = |test: fn(&str) -> bool| std::iter::once(&service.unit).chain(&service.names).any(|n| test(n));
    if any(is_vital) || service.mine && what == Do::Restart && is_desktop(name) {
        return Some(tr!("{name} holds the system or your session together. Changing it can sign you out or stop the PC from working.", name));
    }
    if what == Do::Start && any(never_start) || what == Do::Enable && any(never_enable) {
        return Some(tr!("{name} can end your session, or open the PC for others. It isn't meant to be started by hand.", name));
    }
    if any(is_usb_guard) {
        return Some(tr!(
            "Without rules, USBGuard blocks all that is plugged in, the keyboard and the mouse as well. The page USB devices turns it on and off: it first allows what is connected now, and lets go of all when it ends."
        ));
    }
    let inside = || pc.read("/proc/self/cgroup").is_some_and(|text| text.contains(&format!("/{}", service.unit)));
    if matches!(what, Do::Stop | Do::Force | Do::Restart) && inside() {
        return Some(tr!("Tux Crew itself runs in this one."));
    }
    if matches!(what, Do::Enable | Do::Disable) && !service.file.is_empty() {
        let linked = pc.path(&service.file).symlink_metadata().is_ok_and(|m| m.is_symlink());
        let bare = pc.read(&service.file).is_some_and(|text| !text.lines().any(|line| line.starts_with("[Install]")));
        if linked || bare {
            return Some(tr!(
                "{name} was set up in a way that systemd can't put back later, so there would be no way back. It stays as it is.",
                name
            ));
        }
    }
    None
}

/// What the PC lacks while this service doesn't run, or nothing. name: without ".service".
pub fn without(name: &str) -> Option<String> {
    Some(match () {
        () if NETWORK.is_match(name) => tr!("The PC loses its network connection until this runs again."),
        () if FIREWALL.contains(&name) => tr!("The PC has no firewall until this runs again."),
        () if is_sound(name) => tr!("There is no sound until this runs again."),
        () if DESKTOP.is_match(name) => {
            tr!("This belongs to your desktop. Stopping it can close every open program or sign you out. Save your work first.")
        }
        () if name == "bluetooth" => tr!("Bluetooth mice, keyboards and headphones stop working until this runs again."),
        () if matches!(name, "ssh" | "sshd") => {
            tr!("Nobody can sign in to this PC over SSH until this runs again. If you are connected that way now, you may lock yourself out.")
        }
        () => return None,
    })
}

/// The services that are at work now and stop together with this one.
pub fn parts_at_work(pc: &Pc, unit: &str) -> Vec<String> {
    let all = pc.run_for(5.0, ["systemctl", "show", "-p", "ConsistsOf", "--value", unit]).1;
    let works = |name: &&str| name.ends_with(".service") && pc.run_for(5.0, ["systemctl", "is-active", "--quiet", name]).0 == 0;
    all.split_whitespace().filter(works).map(String::from).collect()
}

pub fn stops(parts: &[String]) -> Option<String> {
    let names = parts.iter().take(5).map(|name| name.trim_end_matches(".service")).collect::<Vec<_>>().join(", ");
    (!parts.is_empty()).then(|| tr!("This stops {names} as well, if it runs. Start it again afterwards.", names))
}

/// A part of the desktop that the user's own systemd runs. Restarting it would end the session.
pub fn is_desktop(name: &str) -> bool {
    DESKTOP.is_match(name)
}

/// What this would do besides, or nothing.
pub fn warning(service: &Service, what: Do) -> Option<String> {
    let (name, mut found) = (service.name(), vec![]);
    if matches!(what, Do::Start | Do::Enable) {
        if FIREWALL.contains(&name) {
            found.push(tr!(
                "Two firewalls get in each other's way, and one can take away the rules of the other. The page Firewall shows which one is at work."
            ));
        }
        if REMOTE.is_match(name) {
            found.push(tr!("With this running, others in the same network can try to sign in to this PC or reach its files."));
        }
        if service.ends_pc {
            found.push(tr!("systemd turns off or restarts the PC when it has ended."));
        } else if what == Do::Start && service.starts == Starts::WhenNeeded {
            found.push(tr!("The system starts this by itself when it is needed. Starting it by hand is seldom useful."));
        }
    } else if what == Do::Disable {
        // it goes on until then
        let lost =
            if is_desktop(name) { Some(tr!("Parts of your desktop can be missing, or you can't sign in to it any more.")) } else { without(name) };
        found.extend(lost.map(|text| tr!("From the next start on: {text}", text)));
    } else {
        found.extend(crate::tasks::half_way(name).or_else(|| without(name)));
        if !service.triggers.is_empty() && matches!(what, Do::Stop | Do::Force) {
            let names = service.triggers.iter().take(3).map(String::as_str).collect::<Vec<_>>().join(", ");
            found.push(tr!("It is started again when something needs it: {names}.", names));
        }
        if matches!(what, Do::Stop | Do::Force) {
            found.extend(stops(&service.parts));
        }
    }
    (!found.is_empty()).then(|| found.join(" "))
}

/// How it is now, and whether systemd still has something to do for it.
fn look(pc: &Pc, unit: &str, mine: bool) -> (Option<Service>, bool) {
    let whose = if mine { "--user" } else { "--system" };
    let (_, text) = pc.run_for(20.0, ["systemctl", whose, "show", "-p", FIELDS, "--", unit]);
    let waits = text.lines().any(|line| line.strip_prefix("Job=").is_some_and(|n| n.starts_with(|c: char| ('1'..='9').contains(&c))));
    (parse(&text, &BTreeMap::new(), mine).into_iter().next(), waits)
}

/// Waits a moment after a start: systemd says yes at once, also when the program ends right away or needs an hour. name: for the answer.
pub fn settle(pc: &Pc, unit: &str, mine: bool, name: &str, what: Do) -> String {
    let end = pc.steady() + PATIENCE;
    pc.sleep(1.0);
    let done = what.done(mine);
    loop {
        let (now, waits) = look(pc, unit, mine);
        let Some(now) = now else { return tr!("systemd didn't say what became of {name}.", name) };
        // as long as something waits, that is how it ended the time before
        if now.kind == Kind::Failed && !waits {
            return tr!("{name} {done}, but it failed at once. {why}", name, done, why = now.why(pc).unwrap_or_default());
        }
        if !waits && !now.moving() {
            if now.active != "inactive" {
                return format!("{name} {done}.");
            }
            // one that never began, because of a condition or of another service, looks the same
            return tr!("{name} isn't running now: it was done at once, or something that it needs isn't there.", name);
        }
        if pc.steady() >= end {
            return tr!("{name} is at work now. The list shows when it is done.", name);
        }
        pc.sleep(0.5);
    }
}

/// Ends one of the user's own services at once. False: it is still there.
pub fn force_own(pc: &Pc, unit: &str) -> bool {
    let mut ask = |words: &[&str]| pc.run_for(20.0, [&["systemctl", "--user"], words].concat()).1;
    units::force_stop(unit, &mut ask, &|seconds| pc.sleep(seconds))
}

pub fn cannot_end(name: &str) -> String {
    tr!("{name} is still there. The kernel can't end a program while it waits for a disk or a driver.", name)
}

/// What to say if it runs again a moment after it was stopped, or nothing.
pub fn came_back(pc: &Pc, unit: &str, mine: bool, name: &str) -> Option<String> {
    pc.sleep(1.0);
    let now = look(pc, unit, mine).0.filter(|now| matches!(now.active.as_str(), "active" | "activating" | "reloading"))?;
    let names = now.triggers.iter().take(3).map(String::as_str).collect::<Vec<_>>().join(", ");
    Some(if names.is_empty() {
        tr!("{name} was stopped, but it runs again already: another service or program has started it.", name)
    } else {
        tr!("{name} was stopped, but it runs again already. It is started when something needs it: {names}.", name, names)
    })
}

/// admin runs one action of the admin helper. Says in a sentence how it went.
pub fn act(pc: &Pc, what: Do, service: &Service, admin: &mut dyn FnMut(&str) -> (i32, String)) -> String {
    let (name, unit) = (service.name(), service.unit.as_str());
    let begins = matches!(what, Do::Start | Do::Restart);
    let (code, said) = if service.mine && what == Do::Force {
        if !force_own(pc, unit) {
            return cannot_end(name);
        }
        (0, String::new())
    } else if service.mine {
        let mut lines: Vec<String> = vec![];
        let mut command = vec!["systemctl", "--user", what.word()];
        command.extend(begins.then_some("--no-block"));
        command.extend(["--", unit]);
        let code = pc.stream(&command, &mut lines);
        (code, lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" "))
    } else {
        admin(&format!("service {} {unit}", what.word()))
    };
    if code != 0 {
        return tr!("{name} didn't do that. {said}", name, said).trim().into();
    }
    if begins {
        return settle(pc, unit, service.mine, name, what);
    }
    if matches!(what, Do::Stop | Do::Force)
        && let Some(words) = came_back(pc, unit, service.mine, name)
    {
        return words;
    }
    // systemctl says yes here and changes nothing
    if what == Do::Disable && service.mine && look(pc, unit, true).0.is_some_and(|now| now.state == "enabled") {
        return tr!("{name} is turned on for every account of this PC, so it can't be turned off for yours alone.", name);
    }
    let more = match what {
        Do::Disable if service.active == "active" => tr!(" It still runs now."),
        Do::Enable if service.active != "active" => tr!(" It isn't running yet."),
        _ => String::new(),
    };
    format!("{name} {}.{more}", what.done(service.mine))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pc::Clock;
    use std::sync::{Arc, Mutex};
    use tempfile::TempDir;

    /// Systemd 239 of RHEL 8 has no JSON for its list, and prints this instead.
    #[test]
    fn a_list_of_an_old_systemd() {
        let folder = tempfile::tempdir().unwrap();
        let ask = |out: &str| {
            let pc = Pc::pretend(folder.path()).programs(&[("systemctl", 0, out)]);
            unit_files(&pc, &["STARTUP"], "--user", "service")
        };
        let table =
            "UNIT FILE                 STATE   \npipewire.service          disabled\napp@.service              static  \n\n2 unit files listed.\n";
        let wanted = [("app@.service", "static"), ("pipewire.service", "disabled")].map(|(unit, state)| (unit.to_string(), state.to_string()));
        assert_eq!(ask(table), Some(wanted.into()));
        assert_eq!(ask(r#"[{"unit_file":"a.service","state":"enabled"}]"#), Some([("a.service".into(), "enabled".into())].into()));
        assert_eq!((ask("[]"), ask("what?"), ask("a.service what's this?")), (Some(BTreeMap::new()), None, None));
    }

    fn block(unit: &str, active: &str, sub: &str, more: &[(&str, &str)]) -> String {
        let (about, file) = (format!("About {unit}"), format!("/usr/lib/systemd/system/{unit}"));
        let mut found = vec![
            ("Id", unit),
            ("Description", &about),
            ("LoadState", "loaded"),
            ("ActiveState", active),
            ("SubState", sub),
            ("UnitFileState", "enabled"),
            ("Type", "simple"),
            ("Result", "success"),
            ("ExecMainCode", "0"),
            ("ExecMainStatus", "0"),
            ("TriggeredBy", ""),
            ("WantedBy", "multi-user.target"),
            ("ConditionResult", "yes"),
            ("FragmentPath", &file),
            ("NRestarts", "0"),
        ];
        for (name, value) in more {
            match found.iter_mut().find(|(n, _)| n == name) {
                Some(there) => there.1 = value,
                None => found.push((name, value)),
            }
        }
        found.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("\n")
    }
    fn files(list: &[(&str, &str)]) -> BTreeMap<String, String> {
        list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }
    fn one(active: &str, sub: &str, more: &[(&str, &str)]) -> Service {
        parse(&block("x.service", active, sub, more), &files(&[]), false).remove(0)
    }
    /// A made-up PC without files.
    fn pc() -> (Pc, TempDir) {
        let folder = TempDir::new().unwrap();
        (Pc::pretend(folder.path()), folder)
    }
    fn why(s: &Service) -> String {
        s.why(&pc().0).unwrap_or_default()
    }

    #[test]
    fn running() {
        let s = one("active", "running", &[]);
        assert_eq!((s.kind, s.word.as_str(), s.starts, s.name(), s.about.as_str()), (Kind::Active, "Running", Starts::Yes, "x", "About x.service"));
    }

    #[test]
    fn ran_once() {
        let s = one("active", "exited", &[("Type", "oneshot")]);
        assert_eq!((s.kind, s.word.as_str()), (Kind::Active, "Done"));
    }

    #[test]
    fn failed_says_why() {
        for (result, status, words) in [
            ("exit-code", "203", "couldn't be started"),
            ("exit-code", "2", "error code 2"),
            ("signal", "9", "SIGKILL"),
            ("signal", "34", "signal 34"),
            ("core-dump", "11", "crashed"),
            ("timeout", "0", "too long"),
            ("oom-kill", "0", "memory"),
            ("start-limit-hit", "0", "several times"),
            ("something-new", "0", "something-new"),
            ("", "0", "doesn't say why"),
            // such as nginx, which tests its settings first
            ("exit-code", "0", "A command that belongs to its start failed"),
        ] {
            let s = one("failed", "failed", &[("Result", result), ("ExecMainStatus", status)]);
            assert_eq!((s.kind, s.word.as_str()), (Kind::Failed, "Failed"));
            assert!(why(&s).contains(words), "{}", why(&s));
        }
    }

    #[test]
    fn known_harmless_ones_say_so() {
        let failed =
            |unit: &str| parse(&block(unit, "failed", "failed", &[("Result", "exit-code"), ("ExecMainStatus", "1")]), &files(&[]), false).remove(0);
        assert!(why(&failed("plasma-startupsound.service")).ends_with("Usually harmless: only plays the KDE start-up sound."));
        let nvidia = failed("nvidia-settings-user.service");
        assert!(!why(&nvidia).contains("harmless") && nvidia.why(&pc().0.with_env("XDG_SESSION_TYPE", "wayland")).unwrap().contains("harmless"));
    }

    #[test]
    fn crashing_again_and_again_is_a_failure() {
        let s = one("activating", "auto-restart", &[("Result", "exit-code"), ("ExecMainStatus", "1"), ("NRestarts", "12")]);
        assert_eq!((s.kind, s.word.as_str()), (Kind::Failed, "Keeps failing"));
        assert!(why(&s).contains("12 times"));
    }

    #[test]
    fn starting_again_after_a_clean_end_is_no_failure() {
        let s = one("activating", "auto-restart", &[("NRestarts", "3")]);
        assert_eq!((s.kind, s.word.as_str()), (Kind::Active, "Starting"));
    }

    #[test]
    fn stopped_is_a_plain_state() {
        for more in [
            ("UnitFileState", "disabled"),
            ("UnitFileState", "static"),
            ("Type", "oneshot"),
            ("TriggeredBy", "x.socket"),
            ("ConditionResult", "no"),
            ("WantedBy", "rescue.target"),
            ("WantedBy", ""),
        ] {
            assert_eq!(one("inactive", "dead", &[more]).kind, Kind::Stopped, "{more:?}");
        }
    }

    #[test]
    fn stopped_although_it_starts_with_the_pc() {
        let s = one("inactive", "dead", &[]);
        assert_eq!((s.kind, s.word.as_str()), (Kind::Missing, "Stopped"));
        assert!(why(&s).contains("starts with the PC"));
    }

    #[test]
    fn when_it_starts() {
        for (state, trigger, wanted) in [
            ("disabled", "", Starts::No),
            ("static", "", Starts::WhenNeeded),
            ("masked", "", Starts::Blocked),
            ("indirect", "", Starts::WhenNeeded),
            ("disabled", "x.socket", Starts::WhenNeeded),
            ("enabled-runtime", "", Starts::UntilRestart),
            ("generated", "", Starts::ByScript),
            ("", "", Starts::WhenNeeded),
        ] {
            assert_eq!(one("active", "running", &[("UnitFileState", state), ("TriggeredBy", trigger)]).starts, wanted, "{state}");
        }
    }

    #[test]
    fn not_installed_and_templates_are_left_out() {
        let blocks = [
            block("gone.service", "inactive", "dead", &[("LoadState", "not-found")]),
            block("a@b.service", "active", "running", &[]),
            block("tux-crew-schedule.service", "active", "running", &[]),
            block("linux-janitor-schedule.service", "active", "running", &[]),
        ];
        let found = parse(&blocks.join("\n\n"), &files(&[("t@.service", "disabled"), ("other.service", "alias")]), false);
        assert_eq!(found.iter().map(|s| s.unit.as_str()).collect::<Vec<_>>(), ["a@b.service"]);
    }

    #[test]
    fn not_loaded_ones_are_listed_too() {
        let found = parse(&block("x.service", "active", "running", &[]), &files(&[("spare.service", "disabled"), ("x.service", "enabled")]), false);
        assert_eq!((found.len(), found[1].unit.as_str(), found[1].kind, found[1].starts), (2, "spare.service", Kind::Stopped, Starts::No));
    }

    #[test]
    fn nonsense() {
        assert_eq!(parse("", &files(&[]), false), []);
        assert_eq!(parse("Id=\n\nfoo\n\nActiveState=active", &files(&[]), true), []);
        assert_eq!(parse(&block("x.service", "active", "running", &[("ExecMainStatus", ""), ("NRestarts", "")]), &files(&[]), true).len(), 1);
    }

    type Asked = Arc<Mutex<Vec<String>>>;
    /// A made-up PC whose programs answer like this, and what they were asked.
    fn answering(how: impl Fn(&[&str]) -> (i32, String) + Send + Sync + 'static) -> (Pc, Asked, Clock, TempDir) {
        let (asked, clock, (pc, folder)) = (Asked::default(), Clock::default(), pc());
        let keeps = asked.clone();
        let pc = pc.with_clock(&clock).answers(move |cmd| {
            keeps.lock().unwrap().push(cmd.join(" "));
            Some(how(cmd))
        });
        (pc, asked, clock, folder)
    }

    #[test]
    fn asks_both_managers() {
        let (pc, asked, clock, _folder) = answering(|cmd| {
            let user = cmd.contains(&"--user");
            if cmd.contains(&"list-unit-files") {
                let unit = if user { "mine.service" } else { "x.service" };
                return (
                    0,
                    format!(r#"[{{"unit_file": "{unit}", "state": "disabled"}}, {{"unit_file": "t@.service", "state": "disabled"}}, {{"odd": 1}}]"#),
                );
            }
            let loaded = cmd.contains(&"*.service");
            (
                0,
                match (loaded, user) {
                    (true, true) => String::new(),
                    (true, false) => block("x.service", "active", "running", &[]),
                    _ => block("mine.service", "inactive", "dead", &[("UnitFileState", "disabled")]),
                },
            )
        });
        let mut reader = Reader::default();
        let found = reader.read(&pc).unwrap();
        let shown: Vec<_> = found.iter().map(|s| (s.unit.as_str(), s.mine, s.about.as_str())).collect();
        assert_eq!(shown, [("x.service", false, "About x.service"), ("mine.service", true, "About mine.service")]);
        let mut asks_again = || {
            let before = asked.lock().unwrap().len();
            reader.read(&pc).unwrap();
            asked.lock().unwrap().len() - before
        };
        assert_eq!(asks_again(), 2); // what is on the disk isn't read each time
        clock.forward(31.0);
        assert_eq!(asks_again(), 5);
        reader.forget();
        let before = asked.lock().unwrap().len();
        reader.read(&pc).unwrap();
        assert_eq!(asked.lock().unwrap().len() - before, 5);
    }

    /// systemd forgets syncthing@bob once it is off and stopped, so there would be no way to turn it on again.
    #[test]
    fn one_with_a_name_after_the_at_sign_is_remembered() {
        let (pc, ..) = answering(|cmd| {
            if cmd.contains(&"list-unit-files") {
                return (0, "[]".into());
            }
            let units = cmd.iter().filter(|u| u.ends_with(".service") && **u != "*.service");
            (0, units.map(|u| block(u, "inactive", "dead", &[("UnitFileState", "disabled")])).collect::<Vec<_>>().join("\n\n"))
        });
        let remembered = ["sync@bob.service|system", "own@x.service|you", "nonsense"].map(String::from);
        let found = Reader::new(remembered.into()).read(&pc).unwrap();
        let shown: Vec<_> = found.iter().map(|s| (s.unit.as_str(), s.mine, s.starts)).collect();
        assert_eq!(shown, [("sync@bob.service", false, Starts::No), ("own@x.service", true, Starts::No)]);
    }

    #[test]
    fn no_answer() {
        assert_eq!(Reader::default().read(&answering(|_| (1, String::new())).0), Err("systemd didn't answer.".into()));
    }

    fn service(unit: &str, active: &str, more: &[(&str, &str)]) -> Service {
        parse(&block(unit, active, if active == "active" { "running" } else { "dead" }, more), &files(&[]), false).remove(0)
    }
    const OFF: (&str, &str) = ("UnitFileState", "disabled");
    const STATIC: (&str, &str) = ("UnitFileState", "static");

    #[test]
    fn buttons() {
        assert_eq!(service("x.service", "active", &[]).can(), [Do::Stop, Do::Force, Do::Restart, Do::Disable]);
        assert_eq!(service("x.service", "inactive", &[OFF]).can(), [Do::Start, Do::Enable]);
        assert_eq!(service("x.service", "failed", &[]).can(), [Do::Start, Do::Disable]);
        assert_eq!(service("x.service", "active", &[STATIC]).can(), [Do::Stop, Do::Force, Do::Restart]);
        assert_eq!(service("x.service", "inactive", &[("UnitFileState", "masked")]).can(), []);
    }

    #[test]
    fn what_stops_together() {
        let firewalld = service("firewalld.service", "active", &[("ConsistsOf", "fail2ban.service x.socket")]);
        assert!(warning(&firewalld, Do::Stop).unwrap().contains("This stops fail2ban as well"));
        assert!(!warning(&firewalld, Do::Restart).unwrap().contains("fail2ban"));
        let pc = answering(|cmd| match cmd {
            ["systemctl", "show", ..] => (0, "x.socket fail2ban.service idle.service\n".into()),
            ["systemctl", "is-active", "--quiet", "fail2ban.service"] => (0, String::new()),
            _ => (3, String::new()),
        });
        assert_eq!(parts_at_work(&pc.0, "firewalld.service"), ["fail2ban.service"]);
    }

    #[test]
    fn what_holds_the_system_together_is_left_alone() {
        let (pc, _folder) = pc();
        let together = |s: &Service, what| refuse(&pc, s, what).unwrap_or_default().contains("together");
        for unit in ["dbus.service", "sddm.service", "systemd-logind.service", "user@1000.service", "polkit.service"] {
            for what in [Do::Stop, Do::Force, Do::Restart, Do::Disable] {
                assert!(together(&service(unit, "active", &[]), what), "{unit}");
            }
            assert!(together(&service(unit, "inactive", &[]), Do::Start) && together(&service(unit, "inactive", &[OFF]), Do::Enable));
        }
        assert!(together(&service("fancy.service", "active", &[("Names", "fancy.service display-manager.service")]), Do::Stop));
        assert_eq!(refuse(&pc, &service("cups.service", "active", &[]), Do::Stop), None);
        for what in [Do::Start, Do::Enable, Do::Stop, Do::Force, Do::Restart, Do::Disable] {
            for unit in ["usbguard.service", "usbguard-dbus.service"] {
                assert!(refuse(&pc, &service(unit, "inactive", &[]), what).unwrap().contains("USB devices"), "{unit}");
            }
        }
        let mine = Service { mine: true, ..service("plasma-kwin_wayland.service", "active", &[]) };
        assert!(together(&mine, Do::Restart) && !together(&mine, Do::Stop));
    }

    #[test]
    fn what_ends_the_pc_or_opens_it_has_no_start() {
        let (pc, _folder) = pc();
        for unit in [
            "systemd-poweroff.service",
            "systemd-exit.service",
            "emergency.service",
            "debug-shell.service",
            "plymouth-reboot.service",
            "dnf-system-upgrade.service",
            "packagekit-offline-update.service",
            "selinux-autorelabel.service",
            "initrd-switch-root.service",
            "nvidia-suspend.service",
        ] {
            assert!(refuse(&pc, &service(unit, "inactive", &[]), Do::Start).is_some(), "{unit}");
        }
        for (unit, refused) in [("emergency.service", true), ("debug-shell.service", true), ("nvidia-suspend.service", false)] {
            assert_eq!(refuse(&pc, &service(unit, "inactive", &[OFF]), Do::Enable).is_some(), refused, "{unit}");
        }
        for unit in ["debug-shell.service", "nvidia-suspend.service"] {
            assert_eq!(refuse(&pc, &service(unit, "active", &[]), Do::Disable), None, "{unit}");
        }
        assert!(
            warning(&service("update.service", "inactive", &[("SuccessAction", "reboot")]), Do::Start).unwrap().contains("turns off or restarts")
        );
        assert!(warning(&service("fstrim.service", "inactive", &[STATIC]), Do::Start).unwrap().contains("by itself"));
    }

    #[test]
    fn the_unit_that_this_app_runs_in() {
        let (pc, _folder) = pc();
        pc.put("/proc/self/cgroup", "0::/user.slice/user@1000.service/app.slice/app-x@y.service\n");
        assert!(refuse(&pc, &service("app-x@y.service", "active", &[]), Do::Stop).unwrap().contains("Tux Crew"));
    }

    #[test]
    fn turning_off_must_be_reversible() {
        let (pc, _folder) = pc();
        let real = pc.put("/units/real", "[Unit]\n[Install]\nWantedBy=multi-user.target\n");
        pc.put("/units/bare", "[Unit]\n[Service]\n");
        std::os::unix::fs::symlink(real, pc.path("/units/link")).unwrap();
        for (path, fine) in [("/units/real", true), ("/units/link", false), ("/units/bare", false), ("/units/gone", true)] {
            let refused = refuse(&pc, &service("x.service", "active", &[("FragmentPath", path)]), Do::Disable);
            assert!(refused.is_none() == fine && refused.is_none_or(|why| why.contains("no way back")), "{path}");
            assert_eq!(refuse(&pc, &service("x.service", "active", &[("FragmentPath", path), OFF]), Do::Enable).is_none(), fine);
        }
    }

    #[test]
    fn warnings() {
        for (unit, words) in [
            ("NetworkManager.service", "network"),
            ("firewalld.service", "firewall"),
            ("ufw.service", "firewall"),
            ("pipewire.service", "sound"),
            ("sshd.service", "SSH"),
            ("bluetooth.service", "Bluetooth"),
            ("wpa_supplicant@wlan0.service", "network"),
            ("wickedd.service", "network"),
            ("tailscaled.service", "network"),
            ("plasma-kwin_wayland.service", "desktop"),
            ("org.gnome.Shell@wayland.service", "desktop"),
        ] {
            for what in [Do::Stop, Do::Disable] {
                assert!(warning(&service(unit, "active", &[]), what).unwrap().contains(words), "{unit}");
            }
            // it goes on until the next start
            let later = warning(&service(unit, "active", &[]), Do::Disable).unwrap();
            assert!(later.starts_with("From the next start on: ") && !later.contains("Save your work"), "{later}");
        }
        assert_eq!(warning(&service("cups.service", "active", &[]), Do::Stop), None);
        for (unit, words) in [("packagekit", "packages"), ("dnf5daemon-server", "packages"), ("apt-daily-upgrade", "packages"), ("fwupd", "firmware")]
        {
            let service = service(&format!("{unit}.service"), "active", &[]);
            assert!([Do::Stop, Do::Force, Do::Restart].iter().all(|what| warning(&service, *what).unwrap().contains(words)), "{unit}");
            assert_eq!(warning(&service, Do::Disable), None); // it goes on until it has finished
        }
        assert!(warning(&service("sshd.service", "inactive", &[]), Do::Start).unwrap().contains("network"));
        for what in [Do::Start, Do::Enable] {
            assert!(warning(&service("nftables.service", "inactive", &[]), what).unwrap().contains("Two firewalls"));
        }
        assert!(warning(&service("x.service", "active", &[("TriggeredBy", "x.socket")]), Do::Stop).unwrap().contains("x.socket"));
    }

    /// Says what was answered, and what the helper was asked.
    fn acted(pc: &Pc, what: Do, service: &Service) -> (String, Vec<String>) {
        let mut asked = vec![];
        let said = act(pc, what, service, &mut |action| {
            asked.push(action.to_string());
            (0, String::new())
        });
        (said, asked)
    }

    #[test]
    fn carries_it_out() {
        let (pc, asked, ..) =
            answering(|cmd| if cmd.contains(&"--user") { (1, "Job failed.".into()) } else { (0, block("x.service", "active", "running", &[])) });
        let (said, helper) = acted(&pc, Do::Start, &service("x.service", "inactive", &[]));
        assert_eq!((said.as_str(), helper), ("x was started.", vec!["service start x.service".to_string()]));
        assert_eq!(acted(&pc, Do::Disable, &service("a@b\\x2dc.service", "active", &[])).1, ["service disable a@b\\x2dc.service"]);
        let mine = Service { mine: true, ..service("x.service", "inactive", &[]) };
        assert_eq!(acted(&pc, Do::Start, &mine), ("x didn't do that. Job failed.".into(), vec![]));
        assert_eq!(asked.lock().unwrap().last().unwrap(), "systemctl --user start --no-block -- x.service");
    }

    #[test]
    fn stopped_at_once_and_what_comes_back() {
        // the helper does it for the system. It says what it did, but not whether something started it again
        let runs = |state: &'static str, more: &'static [(&'static str, &'static str)]| answering(move |_| (0, block("x.service", state, "x", more)));
        let (pc, ..) = runs("inactive", &[]);
        let system = service("x.service", "active", &[]);
        assert_eq!(acted(&pc, Do::Force, &system), ("x was stopped.".into(), vec!["service kill x.service".to_string()]));
        let (pc, ..) = runs("active", &[]);
        for what in [Do::Stop, Do::Force] {
            assert!(acted(&pc, what, &system).0.contains("runs again already: another"));
        }
        let (pc, ..) = runs("active", &[("TriggeredBy", "x.socket")]);
        assert!(acted(&pc, Do::Force, &system).0.ends_with("when something needs it: x.socket."));
        // the user's own ones without it
        let mine = Service { mine: true, ..system };
        let (pc, asked, ..) =
            answering(|cmd| (0, if cmd.contains(&"--value") { "inactive".into() } else { block("x.service", "inactive", "dead", &[]) }));
        assert_eq!(acted(&pc, Do::Force, &mine), ("x was stopped.".into(), vec![]));
        assert_eq!(asked.lock().unwrap()[..2], ["systemctl --user stop --no-block -- x.service", "systemctl --user kill --signal=KILL -- x.service"]);
        let (pc, ..) = answering(|_| (0, "deactivating".into()));
        assert!(acted(&pc, Do::Force, &mine).0.starts_with("x is still there."));
    }

    #[test]
    fn one_that_fails_right_after_its_start() {
        for (active, sub, words) in [
            ("failed", "failed", "failed at once. It ended with error code 7"),
            ("inactive", "dead", "isn't running now: it was done at once, or"),
            ("active", "running", "was started."),
        ] {
            let (pc, ..) = answering(move |_| (0, block("x.service", active, sub, &[("Result", "exit-code"), ("ExecMainStatus", "7")])));
            let said = acted(&pc, Do::Start, &service("x.service", "inactive", &[])).0;
            assert!(said.contains(words), "{said}");
        }
    }

    #[test]
    fn one_that_works_for_long() {
        let (pc, _, clock, _folder) = answering(|_| (0, block("x.service", "activating", "start", &[("Type", "oneshot")])));
        assert!(acted(&pc, Do::Start, &service("x.service", "inactive", &[])).0.contains("at work"));
        assert!(clock.time() < 30.0);
        let (pc, ..) = answering(|_| (0, block("x.service", "inactive", "dead", &[("Job", "17")])));
        assert!(acted(&pc, Do::Start, &service("x.service", "inactive", &[])).0.contains("at work"));
    }

    /// systemctl --user disable says yes and changes nothing when the system turned it on for everyone.
    #[test]
    fn turned_on_for_every_account() {
        let mine = Service { mine: true, ..service("x.service", "active", &[]) };
        let (pc, ..) = answering(|_| (0, block("x.service", "active", "running", &[])));
        assert!(acted(&pc, Do::Disable, &mine).0.contains("every account"));
        let (pc, ..) = answering(|_| (0, block("x.service", "active", "running", &[OFF])));
        assert_eq!(acted(&pc, Do::Disable, &mine).0, "x doesn't start with your account any more. It still runs now.");
    }

    #[test]
    fn the_log() {
        let (pc, ..) = answering(|cmd| (0, if cmd.contains(&"--user-unit") { "one\n\u{1b}[1mtwo".into() } else { String::new() }));
        let system = service("x.service", "active", &[]);
        assert_eq!(log(&pc, &Service { mine: true, ..system.clone() }, 12), ["one", "two"]);
        assert!(log(&pc, &system, 12).is_empty());
    }
}
