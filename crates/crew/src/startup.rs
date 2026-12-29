// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! How long the PC took to start and what held it up, and the apps that start by themselves, each with a way back.
//!
//! The times come from systemd, which notes when each part began and was ready. A part only counts as a cause when the login
//! screen really waited for it: much of what takes long runs beside the rest and costs nothing.
//!
//! An app is turned off the way desktops do it, with the line Hidden=true in its file. Nothing is deleted: a file of the system
//! gets a copy in the user's own folder that takes its place, and turning the app on again removes that copy.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, Permissions};
use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::{Regex, RegexSet};

use crate::names;
use crate::pc::{Pc, in_folder};
use crate::system::has_systemd;
use crate::text::reason;
use crate::{timers, tr};

const SECOND: f64 = 1_000_000.0;
const TIMES: [&str; 5] =
    ["FirmwareTimestampMonotonic", "LoaderTimestampMonotonic", "InitRDTimestampMonotonic", "UserspaceTimestampMonotonic", "FinishTimestampMonotonic"];
const BEGAN: &str = "InactiveExitTimestampMonotonic";
const READY: &str = "ActiveEnterTimestampMonotonic";
const ENDED: &str = "InactiveEnterTimestampMonotonic";
/// Seconds from which a part is worth a line.
const HELD: f64 = 0.5;
const BESIDE: f64 = 1.0;
/// It is ready when the login screen is. The time isn't its own.
const ONLY_WAITS: &str = "plymouth-quit-wait.service";

/// Parts that are often slow. `why` has a sentence for each, in the same order.
static KNOWN: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([
        r"wait-online",
        r"^systemd-cryptsetup@",
        r"^systemd-udev-settle",
        r"^systemd-fsck",
        r"^(dev|sys)-.*\.(device|swap)$",
        r"\.mount$",
        r"^(akmods|dkms)",
        r"^(docker|containerd|podman|libvirt|virt)",
        r"^snapd",
        r"^(fwupd|packagekit|dnf|apt|unattended|pacman|man-db|plocate|updatedb|logrotate|fstrim)",
        r"^(mysql|mariadb|postgres|mongod|redis)",
        r"^(NetworkManager|systemd-networkd|iwd|wpa_supplicant)",
        r"^systemd-journal-flush",
        r"^(sddm|gdm|lightdm|plasmalogin|greetd|ly|lxdm|display-manager)",
        r"^(ModemManager|bluetooth|cups|avahi)",
    ])
    .expect("patterns that are tested")
});

/// What is known about a part. The first match counts.
fn why(unit: &str) -> String {
    match KNOWN.matches(unit).iter().next() {
        Some(0) => tr!("Waits until the network is up. Only network drives and a few services need that."),
        Some(1) => tr!("Opens an encrypted disk. The time you take to type the password is part of it."),
        Some(2) => tr!("Waits until all hardware has been found. An old way that few programs still need."),
        Some(3) => tr!("Checks a disk before it is used."),
        Some(4) => tr!("Waits for a disk or another device to answer."),
        Some(5) => tr!("Opens a disk or a network folder."),
        Some(6) => tr!("Builds drivers for a new kernel. Only slow after an update."),
        Some(7) => tr!("Containers and virtual machines."),
        Some(8) => tr!("Prepares Snap apps."),
        Some(9) => tr!("Regular upkeep. It is not needed for the start."),
        Some(10) => tr!("A database."),
        Some(11) => tr!("The network connection."),
        Some(12) => tr!("Moves the log of the early start to the disk. Slow with very large logs."),
        Some(13) => tr!("The login screen itself."),
        Some(14) => tr!("Support for modems, Bluetooth, printers and devices nearby."),
        _ => String::new(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Phase {
    pub name: String,
    pub seconds: f64,
    pub about: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Slow {
    pub unit: String,
    pub title: String,
    pub seconds: f64,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Report {
    pub phases: Vec<Phase>,
    /// The login screen waited for these, one after the other.
    pub held: Vec<Slow>,
    /// Took long as well, but nothing waited.
    pub beside: Vec<Slow>,
}

impl Report {
    pub fn total(&self) -> f64 {
        self.phases.iter().map(|p| p.seconds).sum()
    }
}

type Block<'a> = HashMap<&'a str, &'a str>;

/// The parts of what "systemctl show" says, with an empty line between them.
fn blocks(text: &str) -> Vec<Block<'_>> {
    let lines: Vec<&str> = text.lines().collect();
    lines
        .split(|line| line.trim().is_empty())
        .map(|part| part.iter().filter_map(|line| line.split_once('=')).collect())
        .filter(|b: &Block| !b.is_empty())
        .collect()
}

fn seconds(values: &Block, key: &str) -> f64 {
    values.get(key).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0) as f64 / SECOND
}

/// When it began and when it was ready, or had ended if it was a job.
fn span(unit: Option<&Block>) -> (f64, f64) {
    let Some(unit) = unit else { return (0.0, 0.0) };
    let (began, ready, ended) = (seconds(unit, BEGAN), seconds(unit, READY), seconds(unit, ENDED));
    let end = if ready >= began { ready } else { ended };
    (began, if end >= began { end } else { 0.0 })
}

/// From what "systemctl show" says. last: the unit that means "ready". None while the PC is still starting.
pub fn read_times(manager: &str, units: &str, last: &str, container: bool) -> Option<Report> {
    let whole = blocks(manager).into_iter().next().unwrap_or_default();
    let [firmware, loader, initrd, userspace, finish] = TIMES.map(|k| seconds(&whole, k));
    if userspace == 0.0 || finish == 0.0 {
        return None;
    }
    let all = blocks(units);
    let known: HashMap<&str, &Block> = all.iter().filter_map(|b| Some((*b.get("Id").filter(|id| !id.is_empty())?, b))).collect();
    let end_of = |name: &str| span(known.get(name).copied()).1;
    // started again later, or there is no such unit
    let ready = Some(end_of(last)).filter(|r| (userspace..=finish).contains(r)).unwrap_or(finish);
    let phase = |name: String, seconds: f64, about: String| Phase { name, seconds, about };
    let mut phases = vec![
        phase(tr!("Firmware (BIOS)"), firmware - loader, tr!("Your mainboard, before Linux. Its own settings decide, such as a fast boot option.")),
        phase(tr!("Boot menu"), loader, tr!("Loads Linux. Includes the time the menu waits for you.")),
        phase(tr!("Kernel"), if initrd > 0.0 { initrd } else { userspace }, tr!("Linux itself and the drivers built into it.")),
        phase(
            tr!("Early start (initrd)"),
            if initrd > 0.0 { userspace - initrd } else { 0.0 },
            tr!("Finds and opens the system disk. Includes typing a disk password."),
        ),
        phase(tr!("Services"), ready - userspace, tr!("Everything that is started before the login screen appears.")),
    ];
    // From the end back to the beginning: of everything a part had to wait for, the one that was ready last held it up.
    let (mut seen, mut todo) = (HashSet::from([last]), vec![last]);
    while let Some(name) = todo.pop() {
        let limit = Some(end_of(name)).filter(|end| *end > 0.0).unwrap_or(ready).min(ready);
        let after = known.get(name).and_then(|b| b.get("After")).copied().unwrap_or_default();
        let ends: Vec<(&str, f64)> = after.split_whitespace().map(|n| (n, end_of(n))).filter(|(_, end)| *end > 0.0 && *end <= limit).collect();
        let latest = ends.iter().map(|(_, end)| *end).fold(0.0, f64::max);
        todo.extend(ends.into_iter().filter(|(n, end)| *end == latest && seen.insert(n)).map(|(n, _)| n));
    }
    let slow = |(name, block): (&&str, &&Block)| {
        let (began, end) = span(Some(block));
        let counts = **name != *ONLY_WAITS && ![".target", ".slice", ".scope"].iter().any(|e| name.ends_with(e)) && began > 0.0 && began <= ready;
        let title = block.get("Description").filter(|t| !t.is_empty()).unwrap_or(name).to_string();
        counts.then(|| Slow { unit: name.to_string(), title, seconds: end - began, why: why(name) })
    };
    let mut everything: Vec<Slow> = known.iter().filter_map(slow).collect();
    everything.sort_by(|a, b| b.seconds.total_cmp(&a.seconds).then_with(|| a.unit.cmp(&b.unit)));
    if container || whole.get("SoftRebootsCount").is_some_and(|n| *n != "0") {
        phases.drain(..4); // the clock is older than this start
    }
    phases.retain(|p| p.seconds > 0.0);
    let (held, beside): (Vec<Slow>, Vec<Slow>) = everything.into_iter().partition(|s| seen.contains(s.unit.as_str()));
    Some(Report {
        phases,
        held: held.into_iter().filter(|s| s.seconds >= HELD).collect(),
        beside: beside.into_iter().filter(|s| s.seconds >= BESIDE).collect(),
    })
}

/// The report, or why there is none.
pub fn times(pc: &Pc) -> Result<Report, String> {
    if !has_systemd(pc) {
        return Err(tr!("This system doesn't use systemd, so nothing noted how long the start took."));
    }
    let ask = |limit: f64, words: &[&str]| pc.run_for(limit, ["systemctl"].iter().chain(words)).1;
    let screen = ask(10.0, &["show", "display-manager.service", "-p", "Id,ActiveEnterTimestampMonotonic"]);
    let known = blocks(&screen).into_iter().next().unwrap_or_default();
    let started = known.get(READY).is_some_and(|n| *n != "0");
    let last = if started { known.get("Id").copied().unwrap_or_default().to_string() } else { ask(10.0, &["get-default"]) };
    let manager = ask(10.0, &["show", "-p", &[&TIMES[..], &["SoftRebootsCount"]].concat().join(",")]);
    let units = ask(30.0, &["show", "*", "-p", &["Id", "Description", "After", BEGAN, READY, ENDED].join(",")]);
    read_times(&manager, &units, &last, pc.exists("/run/systemd/container"))
        .ok_or_else(|| tr!("The start isn't finished yet, or this system didn't note it. Rescan in a minute."))
}

// ---------- apps that start by themselves ------------------------------------

const HEAD: &[u8] = b"[Desktop Entry]";
/// How a file was before it was turned off. New ones get the first name, and both are read.
const COPY: [&str; 2] = ["X-TuxCrew-Copy", "X-LinuxJanitor-Copy"];
const LINK: [&str; 2] = ["X-TuxCrew-Link", "X-LinuxJanitor-Link"];
const HIDDEN: &str = "Hidden";
const GNOME_OFF: &str = "X-GNOME-Autostart-enabled";
const GNOMES: [&str; 7] = ["gnome", "cinnamon", "x-cinnamon", "mate", "unity", "budgie", "pantheon"];
static PARTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        "(?i)polkit|policykit|keyring|kwallet|portal|at-spi|ibus|fcitx|xdg-user-dirs|settings-?daemon|pipewire|wireplumber|pulseaudio\
         |gnome-shell|plasma|gpg-agent|ssh-agent|vdagent|xsettings|gmenudbus",
    )
    .expect("a pattern that is tested")
});

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// The name of its file, which is the same in every folder.
    pub file: OsString,
    pub name: String,
    pub about: String,
    pub on: bool,
    /// Belongs to the desktop: shown, but without a switch.
    pub part: bool,
    /// One of the user's own systemd services.
    pub service: bool,
}

/// The user's own folder, and those of the system. The user's file wins over one with the same name.
pub fn places(pc: &Pc) -> (PathBuf, Vec<PathBuf>) {
    let listed = pc.env("XDG_CONFIG_DIRS").map(|all| all.split(':').map(PathBuf::from).filter(|p| p.is_absolute()).collect());
    let system: Vec<PathBuf> = listed.unwrap_or_else(|| vec![pc.path("/etc/xdg")]);
    (pc.config_home().join("autostart"), system.into_iter().map(|p| p.join("autostart")).collect())
}

/// What is in a menu entry, byte by byte. None for what isn't a normal file.
pub fn read(path: &Path) -> Option<Vec<u8>> {
    path.metadata().ok().filter(|m| m.is_file() && m.len() <= 1 << 20)?;
    fs::read(path).ok()
}

/// Each line with its end, and whether it is in the first group. The other groups describe actions of the app.
fn lines(text: &[u8]) -> impl Iterator<Item = (&[u8], bool)> {
    let mut inside = false;
    text.split_inclusive(|b| *b == b'\n').map(move |line| {
        if line.trim_ascii().starts_with(b"[") {
            inside = line.trim_ascii() == HEAD;
        }
        (line, inside)
    })
}

/// A line such as "Name=Chat" in two parts.
fn split(line: &[u8]) -> Option<(&[u8], &[u8])> {
    let at = line.iter().position(|b| *b == b'=')?;
    Some((line[..at].trim_ascii(), line[at + 1..].trim_ascii()))
}

fn raw_values(text: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    lines(text).filter(|(line, inside)| *inside && !matches!(line.trim_ascii().first(), None | Some(b'#' | b'['))).filter_map(|(line, _)| split(line))
}

/// The lines of the first group. Of two with the same name, the first one counts.
pub fn values(text: &[u8]) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    for (key, value) in raw_values(text) {
        found.entry(String::from_utf8_lossy(key).into_owned()).or_insert_with(|| String::from_utf8_lossy(value).into_owned());
    }
    found
}

pub fn desktops(pc: &Pc) -> HashSet<String> {
    pc.env("XDG_CURRENT_DESKTOP").unwrap_or_default().split(':').filter(|d| !d.is_empty()).map(str::to_lowercase).collect()
}

type Values = BTreeMap<String, String>;

fn get<'a>(v: &'a Values, key: &str) -> &'a str {
    v.get(key).map(String::as_str).unwrap_or_default()
}

fn starts_here(pc: &Pc, v: &Values) -> bool {
    let here = desktops(pc);
    let listed = |key: &str| -> HashSet<String> { get(v, key).split(';').map(|d| d.trim().to_lowercase()).filter(|d| !d.is_empty()).collect() };
    let (only, never) = (listed("OnlyShowIn"), listed("NotShowIn"));
    let app = v.get("Type").is_none_or(|t| t == "Application") && !get(v, "Exec").is_empty();
    let wanted = get(v, "TryExec");
    app && (only.is_empty() || !only.is_disjoint(&here)) && never.is_disjoint(&here) && (wanted.is_empty() || pc.have(wanted))
}

pub fn is_off(pc: &Pc, v: &Values) -> bool {
    get(v, HIDDEN).eq_ignore_ascii_case("true")
        || get(v, GNOME_OFF).eq_ignore_ascii_case("false") && desktops(pc).iter().any(|d| GNOMES.contains(&d.as_str()))
}

fn has(v: &Values, keys: [&str; 2]) -> bool {
    keys.iter().any(|k| v.contains_key(*k))
}

pub fn entries(pc: &Pc) -> Vec<Entry> {
    let (own, system) = places(pc);
    // for each name the user's file, and the one of the system
    let mut files: BTreeMap<OsString, (Option<Values>, Option<Values>)> = BTreeMap::new();
    for folder in system.iter().rev().chain([&own]) {
        for path in in_folder(folder) {
            let Some(name) = path.file_name().filter(|n| n.as_bytes().ends_with(b".desktop")) else { continue };
            let Some(text) = read(&path) else { continue };
            let both = files.entry(name.into()).or_default();
            *(if *folder == own { &mut both.0 } else { &mut both.1 }) = Some(values(&text));
        }
    }
    let entry = |(file, (mine, theirs)): (OsString, (Option<Values>, Option<Values>))| {
        let of_system = theirs.is_some();
        let (v, base) = (mine.unwrap_or_default(), theirs.unwrap_or_default());
        if has(&v, COPY) && !of_system {
            return None; // the app was removed since
        }
        let mut whole = v.clone();
        if get(&v, "Exec").is_empty() {
            whole = base.clone();
            whole.extend(v.clone());
        }
        if !starts_here(pc, &whole) {
            return None;
        }
        let text = file.to_string_lossy().into_owned();
        let phase = ["X-KDE-autostart-phase", "X-GNOME-Autostart-Phase"].iter().any(|k| base.contains_key(*k));
        let part =
            of_system && (get(&base, "NoDisplay").eq_ignore_ascii_case("true") || phase || PARTS.is_match(&format!("{text} {}", get(&base, "Name"))));
        let first = |words: [&str; 2]| words.into_iter().find(|w| !w.is_empty()).unwrap_or_default().to_string();
        let name = first([get(&whole, "Name"), text.strip_suffix(".desktop").unwrap_or(&text)]);
        let about = first([get(&whole, "Comment"), get(&whole, "Exec")]);
        let on = !is_off(pc, if v.is_empty() { &base } else { &v });
        Some(Entry { file, name, about, on, part: part && !is_off(pc, &v), service: false })
    };
    let mut found: Vec<Entry> = files.into_iter().filter_map(entry).collect();
    found.sort_by_cached_key(|e| e.name.to_lowercase());
    found
}

/// All or nothing: a full disk must not leave half a file.
pub fn write(path: &Path, text: &[u8], mode: u32) -> io::Result<()> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else { return Err(io::ErrorKind::InvalidInput.into()) };
    fs::create_dir_all(folder)?;
    let prefix = [&OsString::from("."), name, OsStr::new(".")].iter().map(|p| p.as_bytes()).collect::<Vec<_>>().concat();
    let mut new = tempfile::Builder::new().prefix(&OsString::from_vec(prefix)).tempfile_in(folder)?;
    new.write_all(text)?;
    new.as_file().set_permissions(Permissions::from_mode(mode))?;
    new.as_file().sync_all()?;
    new.persist(path)?;
    Ok(())
}

fn without(text: &[u8], keys: &[&str]) -> Vec<u8> {
    let goes = |line: &[u8]| {
        let name = line.split(|b| *b == b'=').next().unwrap_or_default().trim_ascii();
        keys.iter().any(|k| k.as_bytes() == name)
    };
    lines(text).filter(|(line, inside)| !(*inside && goes(line))).flat_map(|(line, _)| line).copied().collect()
}

/// mark: a line that says how the file was. None: there is no group in it that could be turned off.
fn turned_off(text: &[u8], mark: &[u8]) -> Option<Vec<u8>> {
    let text = without(text, &[HIDDEN, COPY[0], COPY[1], LINK[0], LINK[1]]);
    let all: Vec<&[u8]> = lines(&text).map(|(line, _)| line).collect();
    let at = all.iter().position(|line| line.trim_ascii() == HEAD)?;
    let end: &[u8] = if all[at].ends_with(b"\r\n") { b"\r\n" } else { b"\n" };
    let head = all[at].strip_suffix(b"\n").unwrap_or(all[at]);
    let mut out = all[..at].concat();
    for line in [head.strip_suffix(b"\r").unwrap_or(head), b"Hidden=true", mark] {
        if !line.is_empty() {
            out.extend_from_slice(line);
            out.extend_from_slice(end);
        }
    }
    out.extend(all[at + 1..].concat());
    Some(out)
}

fn mode_of(path: &Path) -> io::Result<u32> {
    Ok(path.metadata()?.permissions().mode() & 0o777)
}

/// Turns something on or off. Works from the files as they are now, not as they were when the list was made.
pub fn switch(pc: &Pc, entry: &Entry, on: bool) -> Result<(), String> {
    if entry.part {
        return Err(tr!("{name} belongs to the desktop.", name = entry.name));
    }
    if entry.service {
        let mut said: Vec<String> = vec![];
        let cmd: [&OsStr; 4] = ["systemctl".as_ref(), "--user".as_ref(), if on { "enable" } else { "disable" }.as_ref(), &entry.file];
        return match pc.stream(&cmd, &mut said) {
            0 if !on && timers::comes_back(pc, &entry.file.to_string_lossy()) => {
                Err(tr!("{name} is turned on for every account of this PC, so it can't be turned off for yours alone.", name = entry.name))
            }
            0 => Ok(()),
            _ if said.is_empty() => Err(tr!("systemd refused.")),
            _ => Err(said.join(" ")),
        };
    }
    let (own, system) = places(pc);
    let mine = own.join(&entry.file);
    let theirs = system.iter().find_map(|folder| read(&folder.join(&entry.file)));
    let text = read(&mine);
    if text.is_none() && (theirs.is_none() || mine.symlink_metadata().is_ok()) {
        return Err(tr!("{mine} is gone.", mine));
    }
    let done = if on { turn_on(pc, &mine, text, theirs) } else { turn_off(&mine, text, theirs) };
    done.map_err(|e| reason(&e))
}

fn turn_on(pc: &Pc, mine: &Path, text: Option<Vec<u8>>, theirs: Option<Vec<u8>>) -> io::Result<()> {
    let v = values(text.as_deref().unwrap_or_default());
    if let Some(base) = theirs.filter(|_| has(&v, COPY) || get(&v, "Exec").is_empty()) {
        if is_off(pc, &values(&base)) {
            // off for everyone, so it takes a file of the user's to turn it on
            return write(mine, &without(&base, &[HIDDEN, GNOME_OFF]), 0o644);
        }
        return if text.is_some() { fs::remove_file(mine) } else { Ok(()) };
    }
    let text = text.unwrap_or_default();
    let link = raw_values(&text).find(|(key, _)| LINK.iter().any(|k| k.as_bytes() == *key)).map(|(_, to)| PathBuf::from(OsStr::from_bytes(to)));
    let Some(target) = link else { return write(mine, &without(&text, &[HIDDEN, GNOME_OFF]), mode_of(mine)?) };
    let mut fresh = OsString::from(".");
    fresh.push(mine.file_name().unwrap_or_default());
    fresh.push(".link");
    let fresh = mine.with_file_name(fresh);
    match fs::remove_file(&fresh) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => std::os::unix::fs::symlink(target, &fresh)?,
    }
    fs::rename(fresh, mine)
}

fn turn_off(mine: &Path, text: Option<Vec<u8>>, theirs: Option<Vec<u8>>) -> io::Result<()> {
    // empty or damaged, so the system's file is the one that starts it
    let text = text.filter(|t| theirs.is_none() || lines(t).any(|(_, inside)| inside));
    let damaged = || io::Error::from(io::ErrorKind::InvalidData);
    let Some(text) = text else {
        let copy = turned_off(&theirs.unwrap_or_default(), format!("{}=true", COPY[0]).as_bytes()).ok_or_else(damaged)?;
        return write(mine, &copy, 0o644);
    };
    if let Ok(target) = fs::read_link(mine) {
        let mark = [LINK[0].as_bytes(), b"=", target.as_os_str().as_bytes()].concat();
        return write(mine, &turned_off(&text, &mark).ok_or_else(damaged)?, 0o644);
    }
    write(mine, &turned_off(&text, b"").ok_or_else(damaged)?, mode_of(mine)?)
}

// ---------- the user's own services ------------------------------------------

/// Only what the user set up, or turned off here before: the many services that the system brings along aren't theirs.
/// states: the units that systemd knows, and whether they are "enabled", "disabled" or something else.
pub fn pick_services(pc: &Pc, states: &BTreeMap<String, String>, remembered: &BTreeSet<String>) -> Vec<Entry> {
    let (home, data) = (pc.config_home().join("systemd/user"), pc.data_home().join("systemd/user"));
    let starts = |folder: &PathBuf| folder.extension().is_some_and(|e| ["wants", "requires", "upholds"].iter().any(|n| e == *n));
    let linked: BTreeSet<String> = in_folder(&home)
        .iter()
        .filter(|f| starts(f))
        .flat_map(|f| in_folder(f))
        .filter(|p| p.extension().is_some_and(|e| e == "service"))
        .filter_map(|p| Some(p.file_name()?.to_str()?.into()))
        .collect();
    let mine = |n: &&String| home.join(n).is_file() || data.join(n).is_file();
    let names: BTreeSet<&String> = states.keys().filter(mine).chain(&linked).chain(remembered).collect();
    let entry = |n: &String| {
        let state = match states.get(n) {
            Some(state) => state,
            None if linked.contains(n) => "enabled",
            None if n.contains('@') && remembered.contains(n) => "disabled",
            None => "",
        };
        let ours = n.starts_with(names::ID) || n.starts_with(names::OTHER_ID);
        let name = n.strip_suffix(".service").filter(|_| !ours && matches!(state, "enabled" | "disabled"))?.to_string();
        // systemd forgets a unit file that is only a link when it turns it off, so there would be no way back
        let part = PARTS.is_match(n) || home.join(n).is_symlink();
        Some(Entry { file: n.into(), name, about: tr!("Background service of your account"), on: state == "enabled", part, service: true })
    };
    let mut found: Vec<Entry> = names.into_iter().filter_map(entry).collect();
    found.sort_by_cached_key(|e| e.name.to_lowercase());
    found
}

pub fn services(pc: &Pc, remembered: &BTreeSet<String>) -> Vec<Entry> {
    if !has_systemd(pc) {
        return vec![];
    }
    let Some(states) = crate::services::unit_files(pc, &["STARTUP"], "--user", "service") else { return vec![] };
    pick_services(pc, &states, remembered)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn unit(name: &str, began: f64, ready: f64, after: &str, text: &str, ended: f64) -> String {
        let n = |x: f64| (x * SECOND) as u64;
        let text = if text.is_empty() { name } else { text };
        format!(
            "Id={name}\nDescription={text}\nAfter={after}\n{BEGAN}={}\n{READY}={}\nActiveExitTimestampMonotonic=0\n{ENDED}={}\n",
            n(began),
            n(ready),
            n(ended)
        )
    }

    const MANAGER: &str = "FirmwareTimestampMonotonic=9000000\nLoaderTimestampMonotonic=4000000\nInitRDTimestampMonotonic=1500000\n\
                           UserspaceTimestampMonotonic=5500000\nFinishTimestampMonotonic=30000000\n";
    const GOAL: &str = "graphical.target";

    fn units() -> String {
        [
            unit(GOAL, 25.5, 25.5, "display-manager.service basic.target", "", 0.0),
            unit("display-manager.service", 24.0, 25.4, "network-online.target basic.target", "Login screen", 0.0),
            unit("network-online.target", 23.9, 23.9, "NetworkManager-wait-online.service", "", 0.0),
            unit("NetworkManager-wait-online.service", 12.0, 23.9, "NetworkManager.service basic.target", "Network Manager Wait Online", 0.0),
            unit("NetworkManager.service", 11.0, 12.0, "basic.target", "Network Manager", 0.0),
            unit("basic.target", 10.9, 10.9, "slow.service", "", 0.0),
            unit("slow.service", 6.0, 10.8, "", "Checks something", 0.0),
            unit("indexer.service", 11.0, 0.0, "basic.target", "Builds an index", 21.0), // ran beside the others and ended
            unit("later.service", 400.0, 460.0, "basic.target", "Started much later", 0.0),
            unit("never.service", 0.0, 0.0, "", "Not started", 0.0),
        ]
        .join("\n")
    }

    fn report() -> Report {
        read_times(MANAGER, &units(), GOAL, false).unwrap()
    }

    fn slow(all: &[Slow]) -> Vec<(&str, f64)> {
        all.iter().map(|s| (s.unit.as_str(), (s.seconds * 10.0).round() / 10.0)).collect()
    }

    #[test]
    fn phases_add_up() {
        let r = report();
        let phases: Vec<_> = r.phases.iter().map(|p| (p.name.as_str(), p.seconds)).collect();
        assert_eq!(phases, [("Firmware (BIOS)", 5.0), ("Boot menu", 4.0), ("Kernel", 1.5), ("Early start (initrd)", 4.0), ("Services", 20.0)]);
        assert_eq!(r.total(), 34.5); // until the login screen, not until the last background job
    }

    #[test]
    fn only_what_the_login_screen_waited_for_is_a_cause() {
        let r = report();
        assert_eq!(
            slow(&r.held),
            [("NetworkManager-wait-online.service", 11.9), ("slow.service", 4.8), ("display-manager.service", 1.4), ("NetworkManager.service", 1.0)]
        );
        assert_eq!(slow(&r.beside), [("indexer.service", 10.0)]);
        assert!(r.held[0].why.contains("network") && r.held[1].why.is_empty());
    }

    #[test]
    fn a_pc_without_firmware_times() {
        let manager = "FirmwareTimestampMonotonic=0\nLoaderTimestampMonotonic=0\nInitRDTimestampMonotonic=0\nUserspaceTimestampMonotonic=2000000\nFinishTimestampMonotonic=30000000\n";
        let r = read_times(manager, &units(), GOAL, false).unwrap();
        assert_eq!(r.phases.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Kernel", "Services"]);
    }

    #[test]
    fn the_clock_of_another_start_is_not_used() {
        // after a restart without the kernel, and in a container, the clock began long before
        for r in [read_times(&format!("{MANAGER}SoftRebootsCount=1\n"), &units(), GOAL, false), read_times(MANAGER, &units(), GOAL, true)] {
            assert_eq!(r.unwrap().phases.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Services"]);
        }
    }

    #[test]
    fn not_ready_yet_or_no_answer() {
        assert_eq!(read_times("", "", "", false), None);
        assert_eq!(read_times("UserspaceTimestampMonotonic=2000000\nFinishTimestampMonotonic=0\n", &units(), GOAL, false), None);
    }

    #[test]
    fn a_circle_of_units_ends() {
        let units = [
            unit(GOAL, 9.0, 10.0, "a.service", "", 0.0),
            unit("a.service", 6.0, 9.0, "b.service", "", 0.0),
            unit("b.service", 6.0, 9.0, "a.service graphical.target", "", 0.0),
        ];
        let r = read_times(MANAGER, &units.join("\n"), GOAL, false).unwrap();
        assert_eq!(slow(&r.held).iter().map(|s| s.0).collect::<Vec<_>>(), ["a.service", "b.service"]);
    }

    #[test]
    fn asking_systemd() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        assert!(times(&pc).unwrap_err().contains("systemd"));
        fs::create_dir_all(pc.path("/run/systemd/system")).unwrap();
        assert!(times(&pc).unwrap_err().contains("isn't finished"));
        let pc = pc.programs(&[("systemctl show -p", 0, MANAGER), ("systemctl show *", 0, &units()), ("systemctl get-default", 0, GOAL)]);
        assert_eq!(times(&pc), Ok(report()));
    }

    /// The user's folder and the one of the system.
    struct Places {
        folder: TempDir,
        pc: Pc,
        mine: PathBuf,
        system: PathBuf,
    }

    fn put(folder: &Path, name: &str, text: impl AsRef<[u8]>) -> PathBuf {
        let path = folder.join(format!("{name}.desktop"));
        fs::write(&path, [b"[Desktop Entry]\nType=Application\n", text.as_ref()].concat()).unwrap();
        path
    }

    impl Places {
        fn new() -> Places {
            let folder = tempfile::tempdir().unwrap();
            let (mine, system) = (folder.path().join("config/autostart"), folder.path().join("etc/autostart"));
            fs::create_dir_all(&mine).unwrap();
            fs::create_dir_all(&system).unwrap();
            let pc = Pc::pretend(folder.path())
                .with_env("XDG_CONFIG_HOME", folder.path().join("config"))
                .with_env("XDG_CONFIG_DIRS", folder.path().join("etc"));
            Places { pc: pc.with_env("XDG_CURRENT_DESKTOP", "ubuntu:GNOME"), folder, mine, system }
        }

        fn entry(&self, file: &str) -> Entry {
            entries(&self.pc).into_iter().find(|e| *e.file == *format!("{file}.desktop")).expect(file)
        }

        fn turn(&self, file: &str, on: bool) {
            switch(&self.pc, &self.entry(file), on).unwrap();
            assert_eq!(self.entry(file).on, on, "{file}");
        }
    }

    #[test]
    fn what_starts_here() {
        let p = Places::new();
        put(&p.mine, "chat", "Name=Chat\nExec=sh -c chat\nComment=Talk\n");
        put(&p.mine, "off", "Name=Off\nExec=sh\nHidden=true\n");
        put(&p.mine, "other", "Name=Other\nExec=sh\nOnlyShowIn=KDE;\n");
        put(&p.mine, "not-here", "Name=Other\nExec=sh\nNotShowIn=KDE;GNOME;\n");
        put(&p.mine, "gone", "Name=Gone\nExec=sh\nTryExec=/no/such/program\n");
        put(&p.system, "tool", "Name=Tool\nExec=sh\nOnlyShowIn=GNOME;KDE\n");
        fs::write(p.mine.join("notes.txt"), "[Desktop Entry]\nName=No\nExec=sh\n").unwrap();
        let found = entries(&p.pc);
        assert_eq!(
            found.iter().map(|e| (e.name.as_str(), e.on, e.part)).collect::<Vec<_>>(),
            [("Chat", true, false), ("Off", false, false), ("Tool", true, false)]
        );
        assert_eq!((found[0].about.as_str(), found[1].about.as_str()), ("Talk", "sh"));
    }

    #[test]
    fn what_the_system_turned_off_can_be_turned_on() {
        for line in ["Hidden=true", "X-GNOME-Autostart-enabled=false"] {
            let p = Places::new();
            put(&p.system, "quiet", format!("Name=Quiet\nExec=sh\n{line}\n"));
            assert!(!p.entry("quiet").on);
            for on in [true, false, true] {
                p.turn("quiet", on);
            }
        }
    }

    #[test]
    fn parts_of_the_desktop_have_no_switch() {
        let p = Places::new();
        put(&p.system, "agent", "Name=Agent\nExec=sh\nNoDisplay=true\n");
        put(&p.system, "phase", "Name=Panel\nExec=sh\nX-KDE-autostart-phase=1\n");
        put(&p.system, "polkit-gnome-authentication-agent-1", "Name=PolicyKit Authentication Agent\nExec=sh\n");
        put(&p.mine, "own", "Name=Own\nExec=sh\nNoDisplay=true\n");
        let found: Vec<_> = entries(&p.pc).into_iter().map(|e| (e.name, e.part)).collect();
        assert_eq!(
            found,
            [("Agent".into(), true), ("Own".into(), false), ("Panel".into(), true), ("PolicyKit Authentication Agent".to_string(), true)]
        );
        assert_eq!(switch(&p.pc, &p.entry("agent"), false), Err("Agent belongs to the desktop.".into()));
    }

    #[test]
    fn own_entry_off_and_on_again() {
        let p = Places::new();
        let path = put(
            &p.mine,
            "chat",
            b"Name=Chat\nName[de]=R\xe9den\nExec=sh -c 'chat --hidden'\n# a remark\n\n[Desktop Action New]\nName=New\nExec=sh\n",
        );
        fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
        let before = fs::read(&path).unwrap();
        p.turn("chat", false);
        let text = String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned();
        assert!(text.split("[Desktop Action").next().unwrap().contains("\nHidden=true\n"));
        p.turn("chat", true);
        assert_eq!((fs::read(&path).unwrap(), mode_of(&path).unwrap()), (before, 0o600));
        assert_eq!(in_folder(&p.mine), [path]);
    }

    #[test]
    fn system_entry_gets_an_own_copy_that_goes_away_again() {
        let p = Places::new();
        let theirs = put(&p.system, "tool", "Name=Tool\nExec=sh\n");
        let before = fs::read(&theirs).unwrap();
        for word in COPY {
            p.turn("tool", false);
            assert_eq!(p.entry("tool").name, "Tool");
            // under either name
            let copy = fs::read_to_string(p.mine.join("tool.desktop")).unwrap();
            fs::write(p.mine.join("tool.desktop"), copy.replace(COPY[0], word)).unwrap();
            p.turn("tool", true);
            assert_eq!(in_folder(&p.mine).len(), 0);
        }
        assert_eq!(fs::read(&theirs).unwrap(), before);
        // the app was removed while it was off
        p.turn("tool", false);
        fs::remove_file(theirs).unwrap();
        assert_eq!(entries(&p.pc), []);
    }

    #[test]
    fn link_comes_back_as_the_same_link() {
        let p = Places::new();
        let app = put(p.folder.path(), "app", "Name=App\nExec=sh\n");
        let (link, before) = (p.mine.join("app.desktop"), fs::read(&app).unwrap());
        std::os::unix::fs::symlink("../../app.desktop", &link).unwrap();
        for word in LINK {
            p.turn("app", false);
            assert_eq!(fs::read(&app).unwrap(), before);
            fs::write(&link, fs::read_to_string(&link).unwrap().replace(LINK[0], word)).unwrap();
            p.turn("app", true);
            assert_eq!(fs::read_link(&link).unwrap(), Path::new("../../app.desktop"));
        }
    }

    #[test]
    fn what_the_desktop_turned_off_can_be_turned_on() {
        let p = Places::new();
        put(&p.system, "tool", "Name=Tool\nExec=sh\n");
        put(&p.mine, "tool", "Hidden=true\n"); // only a mark, without a command
        put(&p.mine, "chat", "Name=Chat\nExec=sh\nHidden=true\nX-GNOME-Autostart-enabled=false\n");
        assert_eq!(entries(&p.pc).into_iter().map(|e| (e.name, e.on)).collect::<Vec<_>>(), [("Chat".into(), false), ("Tool".to_string(), false)]);
        p.turn("tool", true);
        p.turn("chat", true);
    }

    #[test]
    fn a_changed_file_is_read_again_before_it_is_written() {
        let p = Places::new();
        let path = put(&p.mine, "chat", "Name=Chat\nExec=sh\n");
        let old = p.entry("chat");
        put(&p.mine, "chat", "Name=Chat\nExec=sh new\n");
        switch(&p.pc, &old, false).unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains("Exec=sh new"));
        fs::remove_file(&path).unwrap();
        assert!(switch(&p.pc, &old, true).unwrap_err().ends_with("chat.desktop is gone."));
    }

    /// A full disk leaves one. The system's file counts then, and can be turned off.
    #[test]
    fn an_empty_file_of_the_user() {
        let p = Places::new();
        put(&p.system, "tool", "Name=Tool\nExec=sh\n");
        for text in ["", "\n", "Name=Tool\n"] {
            fs::write(p.mine.join("tool.desktop"), text).unwrap();
            assert!(p.entry("tool").on);
            p.turn("tool", false);
            p.turn("tool", true);
        }
    }

    #[test]
    fn odd_files_do_no_harm() {
        let p = Places::new();
        fs::write(p.mine.join("empty.desktop"), "").unwrap();
        std::os::unix::fs::symlink("/no/such/file", p.mine.join("dangling.desktop")).unwrap();
        fs::create_dir(p.mine.join("folder.desktop")).unwrap();
        put(&p.mine, "bytes", b"Name=\xff\nExec=sh\n");
        nix::unistd::mkfifo(&p.mine.join("pipe.desktop"), nix::sys::stat::Mode::S_IRWXU).unwrap();
        assert_eq!(entries(&p.pc).into_iter().map(|e| (e.file, e.name)).collect::<Vec<_>>(), [("bytes.desktop".into(), "\u{fffd}".to_string())]);
    }

    #[test]
    fn windows_line_ends_stay() {
        assert_eq!(
            turned_off(b"# x\r\n[Desktop Entry]\r\nHidden=false\r\nName=A\r\n", b"X=1").unwrap(),
            b"# x\r\n[Desktop Entry]\r\nHidden=true\r\nX=1\r\nName=A\r\n"
        );
        assert_eq!(turned_off(b"[Desktop Entry]", b"").unwrap(), b"[Desktop Entry]\nHidden=true\n");
        assert_eq!(turned_off(b"Name=A", b""), None);
    }

    /// systemd says yes, and it starts all the same.
    #[test]
    fn a_service_that_is_on_for_every_account() {
        let folder = tempfile::tempdir().unwrap();
        let turn_off = |state: &str| {
            let pc = Pc::pretend(folder.path()).programs(&[("systemctl --user disable", 0, ""), ("systemctl --user show", 0, state)]);
            let (file, name) = ("syncthing.service".into(), "syncthing".into());
            let entry = Entry { file, name, about: String::new(), on: true, part: false, service: true };
            switch(&pc, &entry, false)
        };
        assert_eq!(turn_off("UnitFileState=disabled\nWantedBy=\n"), Ok(()));
        assert!(turn_off("UnitFileState=enabled\nWantedBy=default.target\n").unwrap_err().contains("every account"));
    }

    #[test]
    fn only_services_that_the_user_set_up() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        let here = pc.config_home().join("systemd/user");
        fs::create_dir_all(here.join("default.target.wants")).unwrap();
        for name in ["old", "fixed", "linux-janitor-user", "tux-crew-user"] {
            fs::write(here.join(format!("{name}.service")), "").unwrap();
        }
        for name in ["syncthing", "pipewire"] {
            let unit = format!("{name}.service");
            std::os::unix::fs::symlink(Path::new("/usr/lib/systemd/user").join(&unit), here.join("default.target.wants").join(&unit)).unwrap();
        }
        let list = |syncthing: &str| {
            let state = [
                ("syncthing", syncthing),
                ("old", "disabled"),
                ("pipewire", "enabled"),
                ("linux-janitor-user", "enabled"),
                ("tux-crew-user", "enabled"),
                ("fixed", "static"),
            ];
            serde_json::to_string(&state.map(|(n, s)| serde_json::json!({"unit_file": format!("{n}.service"), "state": s}))).unwrap()
        };
        let ask = |syncthing: &str, remembered: &[&str]| {
            let pc = pc.clone().programs(&[("systemctl --user list-unit-files", 0, &list(syncthing))]);
            services(&pc, &remembered.iter().map(|r| r.to_string()).collect()).into_iter().map(|s| (s.name, s.on, s.part)).collect::<Vec<_>>()
        };
        assert_eq!(ask("enabled", &[]), []); // no systemd
        fs::create_dir_all(pc.path("/run/systemd/system")).unwrap();
        assert_eq!(ask("enabled", &[]), [("old".into(), false, false), ("pipewire".into(), true, true), ("syncthing".to_string(), true, false)]);
        fs::remove_file(here.join("default.target.wants/syncthing.service")).unwrap();
        assert_eq!(ask("disabled", &["syncthing.service"]).last(), Some(&("syncthing".to_string(), false, false)));
        assert_eq!(ask("disabled", &[]).len(), 2);
    }
}
