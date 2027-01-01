// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Alerts: a disk is nearly full, a disk starts to fail, or something is too hot. All of them are off until the user turns them on, and so is
//! the history of the camera and the microphone, which the same process writes (see `capture`).
//!
//! Then a small part of the app without a window runs from signing in to signing out, as "Tux-Crew --watch". The desktop starts it like
//! any other program that starts by itself, so this needs no systemd. It runs as the user, only reads, and never goes online.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::os::fd::IntoRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, kill, sigaction};
use nix::unistd::Pid;
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::cleanup::quoted;
use crate::disks::{Disk, Full, disks, fullness, fullness_with};
use crate::files::{keep_whole, mount_table, real_path};
use crate::hwinfo::{cpu_info, folder, heat, link, name_of, processor_heat, text};
use crate::menuentry::{exec_line, menu_target, odd_place};
use crate::pc::Pc;
use crate::realtime::{self, Found};
use crate::text::human;
use crate::{capture, health, names, notices, nvml, startup, tasks, tr, trn, words};

/// What the app is started with to watch.
pub const OPTION: &str = "--watch";
/// Past alerts.
const KEEP: usize = 50;

/// Seconds between two looks. The short one is for the camera and the microphone.
const STEP: f64 = 30.0;
const SHORT: f64 = 10.0;
const WARM: f64 = 60.0;
const FULL_EVERY: f64 = 300.0;
const HEALTH_EVERY: f64 = 1800.0;
const DAY: f64 = 86400.0;
/// So long too hot, so long silent afterwards, and so many degrees below the limit.
const HOLD: f64 = 120.0;
const QUIET: f64 = 1800.0;
const COOLER: i64 = 5;
/// The limits that can be chosen.
pub const LOWEST: i64 = 40;
pub const HIGHEST: i64 = 110;
const STARTERS: [&str; 16] = [
    "kde",
    "gnome",
    "xfce",
    "x-cinnamon",
    "cinnamon",
    "mate",
    "lxqt",
    "lxde",
    "budgie",
    "unity",
    "pantheon",
    "deepin",
    "dde",
    "cosmic",
    "enlightenment",
    "ukui",
];

/// What can get too hot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Part {
    Cpu,
    Gpu,
    Ssd,
}

/// In °C.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub cpu: i64,
    pub gpu: i64,
    pub ssd: i64,
}

impl Limits {
    /// Older Ryzens throttle at 90 to 95 °C and never get near 100. Newer ones hold 95 °C under full load by design, and many of Intel's come
    /// close to 100.
    pub fn usual(pc: &Pc) -> Limits {
        let cpu = cpu_info(pc).0;
        if cpu.contains_key("CPU implementer") {
            // ARM boards begin to slow down at 80 °C. Laptops and servers, which have UEFI, are made for more
            return Limits { cpu: if pc.exists("/sys/firmware/efi") { 95 } else { 80 }, gpu: 90, ssd: 75 };
        }
        let number = |key: &str| cpu.get(key).and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
        let (family, model) = (number("cpu family"), number("model"));
        let amd = cpu.get("vendor_id").is_some_and(|v| v == "AuthenticAMD");
        let older = amd && (family < 25 || family == 25 && (model < 0x10 || (0x20..0x60).contains(&model)));
        Limits { cpu: if older { 95 } else { 100 }, gpu: 90, ssd: 75 }
    }

    pub fn of(&self, part: Part) -> i64 {
        match part {
            Part::Cpu => self.cpu,
            Part::Gpu => self.gpu,
            Part::Ssd => self.ssd,
        }
    }
}

/// What is turned on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub full: bool,
    pub failing: bool,
    pub hot: bool,
    /// ClamAV has found something in a file that was opened.
    pub viruses: bool,
    pub limits: Limits,
    /// The history of the camera and the microphone.
    pub devices: bool,
    /// The values for the graphs of `health`.
    pub health: bool,
}

impl Config {
    /// Everything is off.
    pub fn off(pc: &Pc) -> Config {
        Config { full: false, failing: false, hot: false, viruses: false, limits: Limits::usual(pc), devices: false, health: false }
    }

    pub fn alerting(&self) -> bool {
        self.full || self.failing || self.hot || self.viruses
    }

    pub fn on(&self) -> bool {
        self.alerting() || self.devices || self.health
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Alert {
    pub key: String,
    /// A higher one is news again.
    pub level: u64,
    pub title: String,
    pub text: String,
    pub urgent: bool,
    /// The level counts errors, so it can go up all the time.
    pub count: bool,
}

/// What the user was told about, by the key of the alert.
type Told = BTreeMap<String, Known>;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Known {
    level: u64,
    at: f64,
}

// ---------- nearly full ---------------------------------------------------------

fn full_alerts(disks: &[Disk], told: &Told) -> Vec<Alert> {
    let alert = |d: &Disk| {
        let key = format!("full {}", d.target);
        // one that was told about counts as full until it is clearly better, or it would be news again and again
        let before = told.get(&key).map_or(0, |t| t.level);
        let level = (fullness(d) as u64).max(before.min(fullness_with(d, 0.85) as u64));
        let room = if d.files_free < 0.05 && fullness(&Disk { files_free: 1.0, ..d.clone() }) == Full::Fine {
            tr!("There is hardly any room for new files, although there is space: something made a very large number of small files.")
        } else {
            tr!("{size} of {size2} are free.", size = human(d.free), size2 = human(d.total))
        };
        let mut text = tr!("{target}: {room} The page \"Files\" shows what takes the space.", target = d.target, room);
        let title = if level > 1 {
            text += &tr!(" Programs can lose what they save when nothing is left.");
            tr!("Disk almost completely full")
        } else {
            tr!("Disk nearly full")
        };
        Alert { key, level, title, text, ..Alert::default() }
    };
    disks.iter().map(alert).collect()
}

// ---------- starting to fail ------------------------------------------------------

struct Drive {
    id: String,
    values: HashMap<String, String>,
}

impl Drive {
    fn get(&self, key: &str) -> &str {
        self.values.get(key).map(String::as_str).unwrap_or_default()
    }
}

/// What udisks knows about the health of the drives. It asks them by itself every few minutes, without waking one that rests.
fn drives(pc: &Pc) -> Vec<Drive> {
    let (code, out) = pc.run_for(30.0, ["udisksctl", "dump"]);
    let mut found: Vec<Drive> = vec![];
    let mut last: Option<String> = None;
    for line in out.lines().filter(|_| code == 0) {
        if line.starts_with('/') {
            let path = line.trim_end_matches(':');
            let id = if path.contains("/drives/") { path.rsplit('/').next().unwrap_or_default() } else { "" };
            found.push(Drive { id: id.into(), values: HashMap::new() });
            last = None;
            continue;
        }
        let (Some(drive), Some(inside)) = (found.last_mut(), line.strip_prefix("    ")) else { continue };
        if inside.starts_with(' ') {
            // a list goes on in the next lines
            if let Some(value) = last.as_ref().and_then(|key| drive.values.get_mut(key)) {
                value.push(' ');
                value.push_str(inside.trim());
            }
        } else if let Some((key, value)) = inside.split_once(':') {
            last = (!drive.values.contains_key(key)).then(|| key.to_string());
            drive.values.entry(key.into()).or_insert_with(|| value.trim().into());
        }
    }
    found.retain(|d| !d.id.is_empty() && !["", "0"].contains(&d.get("SmartUpdated")));
    found
}

/// The drives that tell how they are: what udisks calls them, which has the serial number in it, and their names.
pub fn drive_names(pc: &Pc) -> Vec<(String, String)> {
    let name = |d: &Drive| if d.get("Model").is_empty() { tr!("a drive without a name") } else { d.get("Model").into() };
    drives(pc).into_iter().map(|d| (d.id.clone(), name(&d))).collect()
}

/// Only their names.
pub fn health_sources(pc: &Pc) -> Vec<String> {
    drive_names(pc).into_iter().map(|(_, name)| name).collect()
}

fn drive_alerts(d: &Drive) -> Vec<Alert> {
    let name = if d.get("Model").is_empty() { tr!("A drive without a name") } else { d.get("Model").into() };
    let key: String = Sha256::digest(&d.id).iter().take(8).map(|b| format!("{b:02x}")).collect(); // the ID has the serial number in it
    let warnings: BTreeSet<&str> = d.get("SmartCriticalWarning").split_whitespace().filter(|w| *w != "temperature").collect();
    let failing = d.get("SmartFailing") == "true" || !warnings.is_empty();
    let mut text = tr!("{name} reports that it is about to fail", name);
    if warnings.contains("readonly") {
        text += &tr!(" and has switched to read-only");
    }
    text = format!("{text}. {}", tr!("Back up what is on it now, and plan to replace it."));
    let mut out =
        vec![Alert { key: format!("health {key}"), level: failing.into(), title: tr!("Disk is failing"), text, urgent: true, count: false }];
    if let Ok(bad) = d.get("SmartNumBadSectors").parse::<u64>() {
        let text = trn!("{name} has {n} bad sector.", "{name} has {n} bad sectors.", bad, name)
            + &tr!(" A few can stay as they are for years, but if the number grows, the disk is dying. Make sure that you have a backup.");
        out.push(Alert { key: format!("sectors {key}"), level: bad, title: tr!("Disk has bad sectors"), text, urgent: false, count: true });
    }
    out
}

fn ext4_alerts(pc: &Pc) -> Vec<Alert> {
    // sda1 can be another disk at the next start
    let uuids: HashMap<String, String> = folder(&pc.path("/dev/disk/by-uuid")).iter().map(|l| (link(l), name_of(l))).collect();
    let alert = |place: &PathBuf| {
        let (n, name) = (text(&place.join("errors_count")).parse::<u64>().ok()?, name_of(place));
        let disk = format!("/dev/{name}");
        let found =
            trn!("The system found {n} error in the file system on {disk}.", "The system found {n} errors in the file system on {disk}.", n, disk);
        let more = tr!(" Back up what is on it. A check with e2fsck repairs it, which can only be done while it isn't in use.");
        let key = format!("ext4 {}", uuids.get(&name).unwrap_or(&name));
        Some(Alert { key, level: n, title: tr!("File system has errors"), text: found + &more, urgent: true, count: true })
    };
    folder(&pc.path("/sys/fs/ext4")).iter().filter_map(alert).collect()
}

fn btrfs_alerts(pc: &Pc) -> Vec<Alert> {
    let system = mount_table(pc).iter().find(|m| m.place == Path::new("/")).map(|m| name_of(&real_path(&pc.path(&m.source))));
    let alert = |place: &PathBuf| {
        let counts = |device: &PathBuf| -> Vec<u64> {
            let stats = text(&device.join("error_stats"));
            stats.lines().filter_map(|line| line.split_once("_errs ")?.1.parse().ok()).collect()
        };
        let counts: Vec<u64> = folder(&place.join("devinfo")).iter().flat_map(counts).collect();
        if counts.is_empty() {
            return None;
        }
        let (n, id) = (counts.iter().fold(0, |sum: u64, n| sum.saturating_add(*n)), name_of(place));
        let label = text(&place.join("label"));
        let name = if label.is_empty() { id.chars().take(8).collect() } else { label };
        let mut words = trn!("btrfs counted {n} error on the disk \"{name}\".", "btrfs counted {n} errors on the disk \"{name}\".", n, name)
            + &tr!(" Make sure that you have a backup.");
        if system.as_ref().is_some_and(|s| !s.is_empty() && place.join("devices").join(s).exists()) {
            words += &tr!(" The step \"Check the whole disk for corrupted data\" on the Check-up page finds out more.");
        }
        Some(Alert { key: format!("btrfs {id}"), level: n, title: tr!("Disk made errors"), text: words, urgent: true, count: true })
    };
    folder(&pc.path("/sys/fs/btrfs")).iter().filter_map(alert).collect()
}

fn raid_alerts(pc: &Pc) -> Vec<Alert> {
    static STATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[([U_]+)\]").expect("a good pattern"));
    // what an array can still lose depends on its kind: "active raid6 sda1[0] …", "active (auto-read-only) raid1 …"
    let (mut out, mut array, mut kind) = (vec![], None, String::new());
    let table = pc.read("/proc/mdstat").unwrap_or_default();
    let mut lines = table.lines().peekable();
    while let Some(line) = lines.next() {
        if line.starts_with(|c: char| !c.is_whitespace()) {
            array = line.split_once(" :").map(|(name, _)| name.to_string()).filter(|name| name.starts_with("md") && !name.contains(' '));
            // "external": only the frame around the arrays of a mainboard's RAID, which never starts itself
            let rest = line.split_once(" : ").map_or("", |(_, rest)| rest);
            kind = rest.split_whitespace().find(|word| word.starts_with("raid")).unwrap_or_default().into();
            if let Some(name) = array.clone().filter(|_| rest.starts_with("inactive") && lines.peek().is_none_or(|next| !next.contains("external:")))
            {
                let text = tr!("The array {name} isn't running, so nothing on it can be reached. Usually too many of its disks are missing.", name);
                out.push(Alert { key: format!("raid {name}"), level: 99, title: tr!("RAID doesn't start"), text, urgent: true, count: false });
                array = None;
            }
        }
        let Some(state) = STATE.captures(line).filter(|_| array.is_some()) else { continue };
        let (name, gone) = (array.take().unwrap_or_default(), state[1].matches('_').count());
        let there = state[1].len() - gone;
        let last = !(kind == "raid6" && gone < 2 || kind == "raid1" && there > 1);
        // "[=>....]  recovery = 12.6% (…)": a new disk is being filled, and that is also how a new RAID 5 begins
        let filling = gone > 0 && lines.peek().is_some_and(|next| next.contains("recovery ="));
        let text = match (filling, last) {
            (true, true) => tr!("The array {name} is filling a disk. Until that is done, everything on it can be lost if another disk fails.", name),
            (true, false) => tr!("The array {name} is filling a disk. That can take hours, and you can go on working.", name),
            (false, true) if gone < 2 => {
                tr!("The array {name} works without one of its disks. If another one fails, everything on it can be lost.", name)
            }
            (false, true) => {
                tr!("The array {name} works without {n} of its disks. If another one fails, everything on it can be lost.", name, n = gone)
            }
            (false, false) => tr!("The array {name} works without one of its disks. Replace it soon.", name),
        };
        let title = if filling { tr!("RAID is being rebuilt") } else { tr!("RAID has lost a disk") };
        // a disk that fails while one is being filled is worth another word
        let level = (gone as u64 * 2).saturating_sub(filling.into());
        out.push(Alert { key: format!("raid {name}"), level, title, text, urgent: !filling, count: false });
    }
    out
}

/// Also those with level 0, so that it is known what got better.
fn failing_alerts(pc: &Pc) -> Vec<Alert> {
    let mut out: Vec<Alert> = drives(pc).iter().flat_map(drive_alerts).collect();
    out.extend(ext4_alerts(pc));
    out.extend(btrfs_alerts(pc));
    out.extend(raid_alerts(pc));
    out
}

// ---------- too hot -----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub part: Part,
    pub name: String,
    pub value: f64,
}

/// One value for each processor, graphics card and SSD. Hard disks are left out: being asked often can keep them from resting.
pub fn temperatures(pc: &Pc) -> Vec<Reading> {
    let processor = |value: f64| Reading { part: Part::Cpu, name: tr!("Processor"), value };
    let mut found: Vec<Reading> = processor_heat(pc).into_iter().map(processor).collect();
    found.extend(folder(&pc.path("/sys/class/hwmon")).iter().filter_map(|chip| reading(chip)));
    found.extend(nvml::once(pc).into_iter().filter_map(|card| {
        let name = card.name.strip_prefix("NVIDIA GeForce ").or_else(|| card.name.strip_prefix("NVIDIA ")).unwrap_or(&card.name).to_string();
        Some(Reading { part: Part::Gpu, name, value: card.heat?.into() })
    }));
    let names: Vec<String> = found.iter().map(|r| r.name.clone()).collect();
    let same = |upto: usize, name: &String| names[..upto].iter().filter(|n| *n == name).count();
    for (n, r) in found.iter_mut().enumerate().filter(|(_, r)| same(names.len(), &r.name) > 1) {
        r.name = format!("{} {}", r.name, same(n, &r.name) + 1);
    }
    found
}

fn reading(chip: &Path) -> Option<Reading> {
    let kind = text(&chip.join("name"));
    let part = match kind.as_str() {
        "amdgpu" | "nouveau" | "xe" => Part::Gpu,
        "nvme" | "drivetemp" => Part::Ssd,
        _ => return None,
    };
    if part == Part::Gpu && !["active", "unsupported", ""].contains(&text(&chip.join("device/power/runtime_status")).as_str()) {
        return None; // it is off to save power
    }
    if kind == "amdgpu" && !chip.join("power1_cap").exists() {
        return None; // a part of the processor, which is as hot as that
    }
    if kind == "drivetemp" && folder(&chip.join("device/block")).iter().any(|disk| text(&disk.join("queue/rotational")) != "0") {
        return None;
    }
    let value = heat(chip)?;
    let name = match part {
        Part::Cpu => tr!("Processor"),
        Part::Gpu => tr!("Graphics card"),
        Part::Ssd => Some(text(&chip.join("device/model"))).filter(|m| !m.is_empty()).unwrap_or_else(|| "SSD".into()),
    };
    Some(Reading { part, name, value })
}

/// Says something only when it stays too hot, and not again until it has really cooled down.
#[derive(Default)]
struct Heat {
    since: HashMap<String, f64>,
    told: HashMap<String, f64>,
    last: f64,
}

impl Heat {
    fn look(&mut self, readings: &[Reading], limits: &Limits, now: f64) -> Vec<Alert> {
        if now - self.last > 3.0 * WARM {
            self.since.clear(); // nobody looked in between
        }
        self.last = now;
        self.since.retain(|name, _| readings.iter().any(|r| r.name == *name)); // a graphics card that sleeps isn't read
        let mut out = vec![];
        for r in readings {
            let limit = limits.of(r.part);
            if r.value < limit as f64 {
                self.since.remove(&r.name);
                if r.value <= (limit - COOLER) as f64 && self.told.get(&r.name).is_some_and(|at| now - at >= QUIET) {
                    self.told.remove(&r.name);
                }
            } else if now - *self.since.entry(r.name.clone()).or_insert(now) >= HOLD && !self.told.contains_key(&r.name) {
                self.told.insert(r.name.clone(), now);
                let text = tr!(
                    "{value:.0f} °C now, and {limit} °C or more for {hold} minutes. Is a fan standing still, or something blocking the air? The page \"Task Manager\" shows which program works so hard.",
                    value = r.value,
                    limit,
                    hold = (HOLD / 60.0) as i64
                );
                out.push(Alert { key: format!("hot {}", r.name), level: 1, title: tr!("Too hot: {name}", name = r.name), text, ..Alert::default() });
            }
        }
        out
    }
}

// ---------- what is news --------------------------------------------------------------

/// Those that weren't told yet, or got worse. Remembers them in told.
fn fresh(found: Vec<Alert>, told: &mut Told, now: f64) -> Vec<Alert> {
    let mut news = vec![];
    for a in found {
        let old = told.get(&a.key).copied().unwrap_or(Known { level: 0, at: 0.0 });
        let much = !a.count || old.level == 0 || a.level >= old.level.saturating_mul(2) || now - old.at > DAY;
        if a.level > old.level && much {
            told.insert(a.key.clone(), Known { level: a.level, at: now });
            news.push(a);
        } else if a.level == 0 {
            told.remove(&a.key);
        } else if a.level < old.level {
            told.insert(a.key, Known { level: a.level, at: old.at });
        }
    }
    news
}

/// More new ones than this at once are told as one.
const SINGLE: usize = 3;

/// What ClamAV has found as files were opened. What stood in its log before anybody wanted to be told is no news.
/// there: is this file still where it was found?
fn virus_alerts(found: &[Found], there: impl Fn(&Found) -> bool, told: &mut Told, now: f64) -> Vec<Alert> {
    const BEGUN: &str = "virus";
    let key = |one: &Found| format!("{BEGUN} {} {}", one.name, one.path.display());
    // what isn't in the log any more can be found once more
    told.retain(|old, _| !old.starts_with("virus ") || found.iter().any(|one| key(one) == *old));
    let known = Known { level: 1, at: now };
    if told.insert(BEGUN.into(), known).is_none() {
        told.extend(found.iter().map(|one| (key(one), known)));
    }
    // once it is gone, the same one at the same place is news: something brings it back
    for one in found.iter().filter(|one| !there(one)) {
        told.entry(key(one)).and_modify(|known| known.level = 0);
    }
    let alert = |one: &Found| {
        let text = tr!(
            "{path}: ClamAV calls it {name}. The page \"Virus scan\" shows what you can do.",
            path = one.path.display().to_string(),
            name = &one.name
        );
        Alert { key: key(one), level: 1, title: tr!("Virus found"), text, urgent: true, count: false }
    };
    let wanted = found.iter().rev().filter(|one| there(one) || !told.contains_key(&key(one))).map(alert).collect();
    let news = fresh(wanted, told, now);
    if news.len() <= SINGLE {
        return news;
    }
    let text = trn!(
        "ClamAV found a virus in {n} file. The page \"Virus scan\" shows which one.",
        "ClamAV found viruses in {n} files. The page \"Virus scan\" shows which ones.",
        news.len()
    );
    vec![Alert { key: BEGUN.into(), level: 1, title: tr!("Viruses found"), text, urgent: true, count: false }]
}

/// One that was shown before.
#[derive(Debug, Clone, PartialEq)]
pub struct Past {
    /// Seconds since 1970.
    pub at: i64,
    pub title: String,
    pub text: String,
}

fn past_file(pc: &Pc) -> PathBuf {
    names::data(pc).join("alerts.jsonl")
}

fn remember(pc: &Pc, a: &Alert) -> io::Result<()> {
    let mut rows = vec![Past { at: pc.now() as i64, title: a.title.clone(), text: a.text.clone() }];
    rows.extend(past(pc));
    rows.truncate(KEEP);
    let line = |r: &Past| format!("{}\n", json!({"at": r.at, "title": r.title, "text": r.text}));
    keep_whole(&past_file(pc), rows.iter().rev().map(line).collect::<String>())
}

/// The newest first.
pub fn past(pc: &Pc) -> Vec<Past> {
    let row = |line: &str| {
        let row: Value = serde_json::from_str(line).ok()?;
        Some(Past { at: row["at"].as_i64()?, title: row["title"].as_str()?.into(), text: row["text"].as_str()?.into() })
    };
    let bytes = fs::read(past_file(pc)).unwrap_or_default();
    let mut rows: Vec<Past> = String::from_utf8_lossy(&bytes).lines().filter_map(row).collect();
    rows.reverse();
    rows
}

// ---------- on and off ------------------------------------------------------------------

fn file(pc: &Pc) -> PathBuf {
    names::config(pc).join("alerts.json")
}

pub fn load(pc: &Pc) -> Config {
    let data: Map<String, Value> = fs::read(file(pc)).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default();
    let on = |key: &str| data.get(key) == Some(&Value::Bool(true));
    let limit = |key: &str| data.get("limits").and_then(|l| l[key].as_i64()).filter(|n| (LOWEST..=HIGHEST).contains(n));
    let limits = match (limit("cpu"), limit("gpu"), limit("ssd")) {
        (Some(cpu), Some(gpu), Some(ssd)) => Limits { cpu, gpu, ssd },
        (cpu, gpu, ssd) => {
            let usual = Limits::usual(pc); // looks at the processor, so only when it is needed
            Limits { cpu: cpu.unwrap_or(usual.cpu), gpu: gpu.unwrap_or(usual.gpu), ssd: ssd.unwrap_or(usual.ssd) }
        }
    };
    Config { full: on("full"), failing: on("failing"), hot: on("hot"), viruses: on("viruses"), limits, devices: on("devices"), health: on("health") }
}

/// Other temperatures from which on it warns. What is watched stays as it is.
pub fn set_limits(pc: &Pc, limits: Limits) -> io::Result<()> {
    let fits = |n: i64| (LOWEST..=HIGHEST).contains(&n);
    if !(fits(limits.cpu) && fits(limits.gpu) && fits(limits.ssd)) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    write(pc, &Config { limits, ..load(pc) })
}

fn write(pc: &Pc, c: &Config) -> io::Result<()> {
    let limits = json!({"cpu": c.limits.cpu, "gpu": c.limits.gpu, "ssd": c.limits.ssd});
    let all =
        json!({"full": c.full, "failing": c.failing, "hot": c.hot, "viruses": c.viruses, "limits": limits, "devices": c.devices, "health": c.health});
    keep_whole(&file(pc), all.to_string())
}

/// Why nothing can start this part of the app by itself.
pub fn why_not(pc: &Pc) -> Option<String> {
    if menu_target(pc).is_none() {
        return Some(tr!("This needs the app to run as the AppImage itself."));
    }
    odd_place(pc).then(|| {
        tr!(
            "The desktop can't start the app from where it is now: a folder's name has a line break or broken letters in it. Rename that folder first."
        )
    })
}

pub fn entry_file(pc: &Pc) -> PathBuf {
    pc.config_home().join(format!("autostart/{}-alerts.desktop", names::ID))
}

fn entry(pc: &Pc) -> String {
    let app = menu_target(pc).unwrap_or_default();
    format!(
        "[Desktop Entry]\nType=Application\nName={name} alerts\nComment=Watches what was chosen in Alerts, Camera and mic, and System info\n\
         TryExec={app}\n{exec} {OPTION}\nIcon={id}\nTerminal=false\nNoDisplay=true\nX-GNOME-Autostart-Delay=20\n",
        name = names::NAME,
        app = app.to_string_lossy().replace('\\', r"\\"),
        exec = exec_line(pc).trim_end(),
        id = names::ID,
    )
}

fn entry_is_right(pc: &Pc) -> bool {
    fs::read(entry_file(pc)).is_ok_and(|there| there == entry(pc).as_bytes())
}

/// Has the user turned the entry off or deleted it, among the programs that start by themselves here or in the desktop's settings?
pub fn switched_off(pc: &Pc) -> bool {
    let there = startup::values(&fs::read(entry_file(pc)).unwrap_or_default());
    there.is_empty() || startup::is_off(pc, &there)
}

/// What starts the part that watches, for somebody who has to type it.
pub fn command(pc: &Pc) -> String {
    format!("{} {OPTION}", quoted(&menu_target(pc).unwrap_or_default().to_string_lossy()))
}

/// Is this a desktop that is known to start what is in the autostart folder? Sway, i3 and the like leave that to the user.
pub fn starts_programs(pc: &Pc) -> bool {
    startup::desktops(pc).iter().any(|d| STARTERS.contains(&d.as_str()))
}

fn delete(file: &Path) -> io::Result<()> {
    match fs::remove_file(file) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// wake: also if the user has turned the whole thing off among the programs that start by themselves.
pub fn save(pc: &Pc, config: &Config, wake: bool) -> io::Result<()> {
    let was = load(pc).on();
    write(pc, config)?;
    if !config.on() {
        delete(&entry_file(pc))?;
        stop(pc);
        return delete(&told_file(pc)); // turned on again, it starts from nothing
    }
    if !wake && switched_off(pc) {
        return Ok(());
    }
    if !was || !entry_is_right(pc) {
        keep_whole(&entry_file(pc), entry(pc))?;
    }
    if !was || running(pc).is_none() && !just_started() {
        start(pc);
    }
    Ok(())
}

/// At every start of the app: the entry has to name this file, and what runs has to be this version.
pub fn look_after(pc: &Pc) -> io::Result<()> {
    if !load(pc).on() || why_not(pc).is_some() || switched_off(pc) {
        return Ok(());
    }
    if !entry_is_right(pc) {
        keep_whole(&entry_file(pc), entry(pc))?;
    }
    if running(pc).is_none_or(|(_, version)| version != stamp(pc)) {
        start(pc);
    }
    Ok(())
}

/// Ends what watches under the other name, and starts this one in its place, unless the user had turned it off in the desktop.
pub fn take_over(pc: &Pc) -> io::Result<()> {
    let old = pc.config_home().join(format!("autostart/{}-alerts.desktop", names::OTHER_ID));
    let Ok(there) = fs::read(&old) else { return Ok(()) };
    if why_not(pc).is_some() {
        return Ok(());
    }
    if load(pc).on() && !startup::is_off(pc, &startup::values(&there)) {
        keep_whole(&entry_file(pc), entry(pc))?;
    }
    let runtime = pc.env("XDG_RUNTIME_DIR").map_or_else(|| pc.home.join(".local/share").join(names::OTHER_ID), PathBuf::from);
    stop_of(pc, &runtime.join(format!("{}-alerts.lock", names::OTHER_ID)));
    delete(&old)?;
    look_after(pc)
}

/// Which version of the app this is, and in which language.
fn stamp(pc: &Pc) -> String {
    let written = menu_target(pc).and_then(|app| app.metadata().ok());
    written.map_or_else(|| "0".into(), |m| format!("{}-{}", i128::from(m.mtime()) * 1_000_000_000 + i128::from(m.mtime_nsec()), words::current()))
}

fn lock_file(pc: &Pc) -> PathBuf {
    names::runtime(pc).join(format!("{}-alerts.lock", names::ID))
}

/// The process that watches, and its version.
pub fn running(pc: &Pc) -> Option<(i32, String)> {
    holder(&lock_file(pc))
}

fn holder(lock: &Path) -> Option<(i32, String)> {
    let mut lock = File::open(lock).ok()?;
    if !matches!(lock.try_lock_shared(), Err(TryLockError::WouldBlock)) {
        return None;
    }
    let mut text = String::new();
    lock.read_to_string(&mut text).ok()?;
    let (pid, version) = text.trim().split_once(' ')?;
    Some((pid.parse().ok().filter(|pid| *pid > 0)?, version.into()))
}

/// When this window started the last one.
static STARTED: Mutex<Option<Instant>> = Mutex::new(None);

/// The one of the last click may still be starting.
fn just_started() -> bool {
    STARTED.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|at| at.elapsed() < Duration::from_secs(10))
}

fn start(pc: &Pc) {
    *STARTED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    let Some(app) = menu_target(pc) else { return };
    // in a unit of its own: a window that systemd started takes everything with it when it closes
    let _ = tasks::start(
        pc,
        &tasks::Start { command: vec![app.into(), OPTION.into()], env: pc.env_of_user(), folder: pc.home.clone(), unit: String::new(), bare: false },
    );
}

fn stop(pc: &Pc) {
    stop_of(pc, &lock_file(pc));
}

/// Ends the process that holds this lock, if it is one that watches.
fn stop_of(pc: &Pc, lock: &Path) {
    let Some(found) = holder(lock) else { return };
    let command = pc.read(format!("/proc/{}/cmdline", found.0)).unwrap_or_default();
    if !command.split('\0').any(|word| word == OPTION) || kill(Pid::from_raw(found.0), Signal::SIGTERM).is_err() {
        return;
    }
    for _ in 0..50 {
        if holder(lock).as_ref() != Some(&found) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

// ---------- watching --------------------------------------------------------------------

/// The boxes that can be ticked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Topic {
    Full,
    Failing,
    Hot,
    Virus,
}

impl Topic {
    /// Which of them an alert belongs to.
    fn of(key: &str) -> Topic {
        match key.split(' ').next() {
            Some("full") => Topic::Full,
            Some("hot") => Topic::Hot,
            Some("virus") => Topic::Virus,
            _ => Topic::Failing,
        }
    }
}

fn told_file(pc: &Pc) -> PathBuf {
    names::data(pc).join("alerts-told.json")
}

fn read_told(pc: &Pc) -> Told {
    let data: Map<String, Value> = fs::read(told_file(pc)).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default();
    data.into_iter().filter_map(|(key, v)| Some((key, Known { level: v["level"].as_u64()?, at: v["at"].as_f64()? }))).collect()
}

struct Watcher {
    heat: Heat,
    /// Since when each waits to be shown.
    waiting: Vec<(f64, Alert)>,
    again: f64,
    pause: f64,
    keeper: Option<capture::Keeper>,
    due: HashMap<Topic, f64>,
    tidy_due: f64,
    /// When the values for the graphs are written down again.
    note_due: Option<f64>,
    session: Option<String>,
    seen_session: bool,
    seen_user: bool,
    told: Told,
    written: Told,
}

impl Watcher {
    fn new(pc: &Pc) -> Watcher {
        let told = read_told(pc);
        Watcher {
            heat: Heat::default(),
            waiting: vec![],
            again: 0.0,
            pause: STEP,
            keeper: None,
            due: HashMap::new(),
            tidy_due: 0.0,
            note_due: None,
            session: pc.env("XDG_SESSION_ID"),
            seen_session: false,
            seen_user: false,
            written: told.clone(),
            told,
        }
    }

    /// What the user has really seen. The rest is said after the next sign-in, if nothing could show it until then.
    fn shown(&self) -> Told {
        let mut seen = self.told.clone();
        seen.retain(|key, _| !self.waiting.iter().any(|(_, a)| a.key == *key));
        seen
    }

    /// Many systems let programs live on after signing out. This one shouldn't, and it would even keep the session open that it belongs to.
    fn signed_out(&mut self, pc: &Pc) -> bool {
        let session = self.session.as_ref().and_then(|id| pc.read(Path::new("/run/systemd/sessions").join(id)));
        self.seen_session |= session.is_some();
        let user = pc.read(format!("/run/systemd/users/{}", pc.uid)).unwrap_or_default();
        let is = |states: &[&str]| user.lines().filter_map(|line| line.strip_prefix("STATE=")).any(|state| states.contains(&state));
        self.seen_user |= is(&["active", "online"]);
        let closing = match &session {
            Some(text) => text.lines().any(|line| line == "STATE=closing"),
            None => self.seen_session,
        };
        closing || self.seen_user && is(&["closing", "lingering", "offline"])
    }

    /// Looks at whatever it is time for. False when there is nothing to watch any more.
    fn round(&mut self, pc: &Pc, now: f64) -> bool {
        let config = load(pc);
        if !config.on() || switched_off(pc) || self.signed_out(pc) {
            return false;
        }
        self.keep_history(pc, config.devices);
        if now >= self.tidy_due {
            self.tidy_due = now + DAY;
            let _ = capture::tidy(pc);
        }
        if config.health && self.note_due.is_none_or(|due| now >= due) {
            // the start of the PC is over when this runs, so the system log is only asked once
            let _ = health::note(pc, self.note_due.is_none());
            self.note_due = Some(now + HEALTH_EVERY);
        }
        let mut news = vec![];
        let topics = [
            (Topic::Full, config.full, FULL_EVERY),
            (Topic::Failing, config.failing, HEALTH_EVERY),
            (Topic::Hot, config.hot, WARM),
            (Topic::Virus, config.viruses, STEP),
        ];
        for (topic, on, every) in topics {
            if !on {
                self.forget(topic);
            } else if self.due.get(&topic).is_none_or(|due| now >= *due) {
                self.due.insert(topic, now + every);
                news.extend(match topic {
                    Topic::Full => fresh(full_alerts(&disks(pc), &self.told), &mut self.told, pc.now()),
                    Topic::Failing => fresh(failing_alerts(pc), &mut self.told, pc.now()),
                    Topic::Hot => self.heat.look(&temperatures(pc), &config.limits, now),
                    Topic::Virus => {
                        let found = realtime::found(pc).0;
                        let there = realtime::still_there(pc, &found);
                        virus_alerts(&found, |one| there.iter().any(|old| old.path == one.path), &mut self.told, pc.now())
                    }
                });
            }
        }
        for a in &news {
            let _ = remember(pc, a); // the disk can be full, which is what it wants to say
        }
        self.show(pc, news, now);
        let seen = self.shown();
        if seen != self.written && keep_told(pc, &seen).is_ok() {
            self.written = seen;
        }
        true
    }

    /// Turned on again, it starts from nothing.
    fn forget(&mut self, topic: Topic) {
        self.due.remove(&topic);
        self.told.retain(|key, _| Topic::of(key) != topic);
        self.waiting.retain(|(_, a)| Topic::of(&a.key) != topic);
        if topic == Topic::Hot {
            self.heat = Heat::default();
        }
    }

    /// A full disk doesn't end the rest.
    fn keep_history(&mut self, pc: &Pc, on: bool) {
        if on {
            let _ = self.keeper.get_or_insert_default().look(pc, &capture::now(pc), pc.now());
        } else if let Some(mut keeper) = self.keeper.take() {
            let _ = keeper.close(pc);
        }
    }

    /// A desktop that isn't ready yet is asked again, less and less often. How hot it was half an hour ago is no news then.
    fn show(&mut self, pc: &Pc, news: Vec<Alert>, now: f64) {
        self.waiting.retain(|(at, a)| Topic::of(&a.key) != Topic::Hot || now - at < 5.0 * WARM);
        if !news.is_empty() {
            (self.again, self.pause) = (now, STEP);
        }
        self.waiting.extend(news.into_iter().map(|a| (now, a)));
        if self.waiting.is_empty() || now < self.again {
            return;
        }
        let sent = self.waiting.iter().take_while(|(_, a)| notices::send(pc, &a.title, &a.text, None, a.urgent)).count();
        self.waiting.drain(..sent);
        self.waiting.drain(..self.waiting.len().saturating_sub(10));
        self.pause = (2.0 * self.pause).min(3600.0);
        self.again = now + self.pause;
    }
}

fn keep_told(pc: &Pc, seen: &Told) -> io::Result<()> {
    let data: Map<String, Value> = seen.iter().map(|(key, t)| (key.clone(), json!({"level": t.level, "at": t.at}))).collect();
    keep_whole(&told_file(pc), Value::Object(data).to_string())
}

/// The newest one watches, and an older one ends.
fn take_place(pc: &Pc) -> Option<File> {
    stop(pc);
    let mut lock = OpenOptions::new().read(true).append(true).create(true).mode(0o600).open(lock_file(pc)).ok()?;
    for _ in 0..20 {
        // somebody who looks whether one runs holds it for a moment
        if lock.try_lock().is_ok() {
            lock.set_len(0).ok()?;
            write!(lock, "{} {}", std::process::id(), stamp(pc)).ok()?;
            return Some(lock);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// Where the signal is passed on.
static BELL: AtomicI32 = AtomicI32::new(-1);

extern "C" fn ring(_signal: libc::c_int) {
    // SAFETY: write is allowed in a signal handler, and the pipe is never closed
    unsafe { libc::write(BELL.load(Ordering::SeqCst), b"x".as_ptr().cast(), 1) };
}

/// Hears about it when somebody asks this process to end. Whatever it does just then gets a moment to finish, but no more: the next one waits.
fn asked_to_end() -> mpsc::Receiver<()> {
    let (tell, hear) = mpsc::channel();
    let Ok((mut bell, rope)) = io::pipe() else {
        std::mem::forget(tell); // then the signal ends it at once, as usual
        return hear;
    };
    BELL.store(rope.into_raw_fd(), Ordering::SeqCst);
    std::thread::spawn(move || {
        if bell.read_exact(&mut [0]).is_ok() {
            let _ = tell.send(());
            std::thread::sleep(Duration::from_secs(2));
            std::process::exit(0);
        }
    });
    let action = SigAction::new(SigHandler::Handler(ring), SaFlags::SA_RESTART, SigSet::empty());
    // SAFETY: the handler only writes a byte into the pipe
    let _ = unsafe { sigaction(Signal::SIGTERM, &action) };
    hear
}

/// Watches until the user signs out, turns it off, or a newer one takes over. Says the exit code of the process.
pub fn watch(pc: &Pc) -> i32 {
    if !load(pc).on() {
        return 0;
    }
    let Some(_place) = take_place(pc) else { return 0 };
    // SAFETY: only says that this process isn't in a hurry
    unsafe { libc::nice(10) };
    let end = asked_to_end();
    let mut watcher = Watcher::new(pc);
    while watcher.round(pc, pc.steady()) {
        let step = if watcher.keeper.is_some() { SHORT } else { STEP };
        if !matches!(end.recv_timeout(Duration::from_secs_f64(step)), Err(RecvTimeoutError::Timeout)) {
            break;
        }
    }
    watcher.keep_history(pc, false);
    0
}

/// With a made-up /sys, /proc and udisks.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Device;
    use crate::disks::GIB;
    use crate::hwinfo::fake;
    use crate::nvml::Card;
    use crate::system::System;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::process::{Command, Stdio};
    use std::sync::Arc;

    const UDISKS: &str = "/org/freedesktop/UDisks2/Manager:
  org.freedesktop.UDisks2.Manager:
    Version:                    2.10.1

/org/freedesktop/UDisks2/block_devices/sda:
  org.freedesktop.UDisks2.Block:
    Size:                       1000

/org/freedesktop/UDisks2/drives/Old_Disk_S3R1AL:
  org.freedesktop.UDisks2.Drive:
    Model:                      Old Disk 1TB
    Removable:                  false
    Serial:                     S3R1AL
  org.freedesktop.UDisks2.Drive.Ata:
    SmartFailing:               {failing}
    SmartNumBadSectors:         {bad}
    SmartSupported:             true
    SmartUpdated:               {updated}

/org/freedesktop/UDisks2/drives/Fast_SSD_X9:
  org.freedesktop.UDisks2.Drive:
    Model:                      Fast SSD 2TB
  org.freedesktop.UDisks2.NVMe.Controller:
    SmartCriticalWarning:       {warning}
    SmartTemperature:           310
    SmartUpdated:               1790000000
    State:                      live

/org/freedesktop/UDisks2/drives/Stick:
  org.freedesktop.UDisks2.Drive:
    Model:                      Stick
";

    fn udisks(changed: &[(&str, &str)]) -> String {
        let usual = [("failing", "false"), ("bad", "0"), ("updated", "1790000000"), ("warning", "")];
        let value = |key: &str, usual: &str| changed.iter().find(|(k, _)| *k == key).map_or(usual, |(_, v)| v).to_string();
        usual.iter().fold(UDISKS.to_string(), |text, (key, v)| text.replace(&format!("{{{key}}}"), &value(key, v)))
    }

    /// What the programs of the PC say, and what they were asked.
    #[derive(Default)]
    struct Programs {
        udisks: Option<String>,
        /// Title, and whether it is urgent.
        sent: Vec<(String, bool)>,
        tries: Vec<String>,
        broken: bool,
        asked: Vec<String>,
    }

    impl Programs {
        fn answer(&mut self, cmd: &[&str]) -> Option<(i32, String)> {
            match cmd {
                ["udisksctl"] => self.udisks.as_ref().map(|_| (0, String::new())),
                ["udisksctl", ..] => {
                    self.asked.push("udisksctl".into());
                    self.udisks.clone().map(|out| (0, out))
                }
                ["notify-send"] => Some((0, String::new())),
                ["notify-send", .., title, _] => {
                    self.tries.push(title.to_string());
                    if !self.broken {
                        self.sent.push((title.to_string(), cmd.contains(&"critical")));
                    }
                    Some((self.broken.into(), String::new()))
                }
                _ => None,
            }
        }
    }

    struct Bench {
        pc: Pc,
        programs: Arc<Mutex<Programs>>,
        _folder: tempfile::TempDir,
    }

    /// With the app in a folder of the user. When it is started, it writes down with what.
    fn bench() -> Bench {
        let folder = tempfile::tempdir().unwrap();
        let programs: Arc<Mutex<Programs>> = Arc::default();
        let known = programs.clone();
        let mut pc = Pc::pretend(&fs::canonicalize(folder.path()).unwrap()).answers(move |cmd| known.lock().unwrap().answer(cmd));
        pc.uid = nix::unistd::geteuid().as_raw();
        let run = pc.path("/run/alex");
        fs::create_dir_all(&run).unwrap();
        let pc = pc.with_env("XDG_RUNTIME_DIR", run).with_env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/made/up").at(1000.0);
        let mut bench = Bench { pc, programs, _folder: folder };
        bench.moved_to("Tux Crew.AppImage");
        bench
    }

    impl Bench {
        fn app(&self) -> PathBuf {
            self.pc.env_path("APPIMAGE").unwrap()
        }

        fn moved_to(&mut self, name: &str) {
            let (app, part) = (self.pc.home.join("my apps").join(name), self.pc.home.join("part"));
            fs::create_dir_all(app.parent().unwrap()).unwrap();
            let run = self.pc.path("/run/alex/started");
            fs::write(&part, format!("#!/bin/sh\necho \"$1 $LANGUAGE.$LC_ALL\" >>'{}'\n", run.display())).unwrap();
            // written by another process: a file that a thread of these tests still has open for writing can't be started
            assert!(Command::new("cp").args([&part, &app]).status().unwrap().success());
            fs::set_permissions(&app, fs::Permissions::from_mode(0o755)).unwrap();
            self.pc = self.pc.clone().with_env("APPIMAGE", &app);
        }

        fn started(&self) -> Vec<String> {
            fs::read_to_string(self.pc.path("/run/alex/started")).unwrap_or_default().lines().map(String::from).collect()
        }

        /// Waits until it was started so often, and then a moment more, for one that is too much.
        fn was_started(&self, times: usize) {
            for _ in 0..500 {
                if self.started().len() >= times {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            std::thread::sleep(Duration::from_millis(100));
            assert_eq!(self.started().len(), times);
        }

        fn udisks(&self, changed: &[(&str, &str)]) {
            self.programs.lock().unwrap().udisks = Some(udisks(changed));
        }

        fn works(&self, yes: bool) {
            self.programs.lock().unwrap().broken = !yes;
        }

        fn sent(&self) -> Vec<(String, bool)> {
            self.programs.lock().unwrap().sent.clone()
        }

        fn titles(&self) -> Vec<String> {
            past(&self.pc).into_iter().map(|p| p.title).collect()
        }

        /// Those that aren't fine.
        fn found(&self, changed: &[(&str, &str)]) -> Vec<Alert> {
            self.udisks(changed);
            self.bad()
        }

        fn bad(&self) -> Vec<Alert> {
            failing_alerts(&self.pc).into_iter().filter(|a| a.level > 0).collect()
        }

        fn config(&self, change: impl Fn(&mut Config)) -> Config {
            let mut config = Config::off(&self.pc);
            change(&mut config);
            config
        }

        fn turn(&self, change: impl Fn(&mut Config)) {
            write(&self.pc, &self.config(change)).unwrap();
            keep_whole(&entry_file(&self.pc), entry(&self.pc)).unwrap();
        }

        fn save(&self, change: impl Fn(&mut Config)) {
            save(&self.pc, &self.config(change), true).unwrap();
        }

        fn round(&self, w: &mut Watcher, now: f64) -> bool {
            w.round(&self.pc, now)
        }

        /// One look right after signing in.
        fn first_round(&self) -> bool {
            self.round(&mut Watcher::new(&self.pc), 0.0)
        }

        fn heat(&self, celsius: i64) {
            self.pc.put("/sys/class/hwmon/hwmon0/name", "k10temp\n");
            self.pc.put("/sys/class/hwmon/hwmon0/temp1_input", format!("{}\n", celsius * 1000));
        }

        fn ext4(&self, disk: &str, errors: u32) {
            self.pc.put(&format!("/sys/fs/ext4/{disk}/errors_count"), format!("{errors}\n"));
        }
    }

    // ---- nearly full ----

    fn disk(size: f64, free: f64, files_free: f64) -> Disk {
        Disk { target: "/".into(), total: (size * GIB) as u64, free: (free * GIB) as u64, files_free }
    }

    #[test]
    fn told_once_and_again_when_it_gets_worse() {
        let mut told = Told::new();
        let mut news = |free: f64| -> Vec<String> {
            let found = full_alerts(&[disk(500.0, free, 1.0)], &told);
            fresh(found, &mut told, 1000.0).into_iter().map(|a| a.title).collect()
        };
        let nothing: [&str; 0] = [];
        assert_eq!(news(100.0), nothing);
        assert_eq!(news(45.0), ["Disk nearly full"]);
        for free in [44.0, 51.0, 49.0] {
            assert_eq!(news(free), nothing); // goes back and forth around the limit
        }
        assert_eq!(news(2.0), ["Disk almost completely full"]);
        assert_eq!(news(1.0), nothing);
        assert_eq!(news(200.0), nothing);
        assert_eq!(news(45.0), ["Disk nearly full"]);
    }

    #[test]
    fn what_is_said_about_a_full_disk() {
        let text = |d| full_alerts(&[d], &Told::new()).remove(0).text;
        assert_eq!(text(disk(500.0, 45.0, 1.0)), "/: 45.0 GB of 500.0 GB are free. The page \"Files\" shows what takes the space.");
        assert!(text(disk(500.0, 300.0, 0.03)).contains("very large number of small files"));
        assert!(text(disk(500.0, 2.0, 0.03)).starts_with("/: 2.0 GB of") && text(disk(500.0, 2.0, 1.0)).ends_with("when nothing is left."));
    }

    // ---- starting to fail ----

    #[test]
    fn a_healthy_pc() {
        let b = bench();
        assert_eq!(b.found(&[]), []);
        assert_eq!(health_sources(&b.pc), ["Old Disk 1TB", "Fast SSD 2TB"]);
    }

    #[test]
    fn the_disk_says_that_it_is_failing() {
        let found = bench().found(&[("failing", "true")]);
        let [a] = &found[..] else { panic!("{found:?}") };
        assert_eq!(a.title, "Disk is failing");
        assert_eq!(a.text, "Old Disk 1TB reports that it is about to fail. Back up what is on it now, and plan to replace it.");
        assert!(a.urgent && !format!("{a:?}").contains("S3R1AL"));
        // what was told is noted under this key, so it has to stay the same
        assert_eq!(a.key, "health 20f10617d3781caf");
    }

    #[test]
    fn bad_sectors() {
        let b = bench();
        let found = b.found(&[("bad", "8")]);
        let [a] = &found[..] else { panic!("{found:?}") };
        assert!(a.title == "Disk has bad sectors" && a.text.contains("8 bad") && a.level == 8);
        assert_eq!(b.found(&[("bad", "-1")]), []); // not known
    }

    #[test]
    fn never_asked_is_no_answer() {
        let b = bench();
        assert_eq!(b.found(&[("updated", "0"), ("failing", "true")]), []);
        assert_eq!(health_sources(&b.pc), ["Fast SSD 2TB"]);
    }

    #[test]
    fn nvme() {
        let b = bench();
        let found = b.found(&[("warning", "spare\n                                readonly")]);
        assert!(found[0].title == "Disk is failing" && found[0].text.starts_with("Fast SSD 2TB reports"));
        assert!(found[0].text.contains("to fail and has switched to read-only. Back up"));
        assert_eq!(b.found(&[("warning", "temperature")]), []); // not a failure, and has an alert of its own
    }

    #[test]
    fn errors_of_file_systems() {
        let b = bench();
        b.ext4("sda1", 3);
        b.ext4("sdb1", 0);
        let stats = "write_errs 0\nread_errs 2\nflush_errs 0\ncorruption_errs 5\ngeneration_errs 0";
        b.pc.put("/sys/fs/btrfs/1234-abcd/devinfo/1/error_stats", stats);
        b.pc.put("/sys/fs/btrfs/1234-abcd/label", "data\n");
        b.pc.put("/sys/fs/btrfs/ffff/devinfo/1/error_stats", "invalid");
        b.pc.put("/proc/self/mountinfo", "30 1 0:30 / / rw - btrfs /dev/nothing9 rw\n");
        let found = b.bad();
        assert_eq!(found.iter().map(|a| a.level).collect::<Vec<_>>(), [3, 7]);
        assert!(found[0].text.contains("/dev/sda1") && found[1].text.contains("\"data\""));
        assert!(!found[1].text.contains("Check-up")); // its disk check looks at the disk of the system
        b.pc.put("/sys/fs/btrfs/1234-abcd/devices/nothing9", "");
        let system = System { root_fs: "btrfs".into(), ..fake::system() };
        let (fixes, _) = crate::fixes::available_fixes(&b.pc, &system, &[]);
        let scrub = fixes.iter().find(|f| f.id == "scrub").unwrap();
        assert!(b.bad()[1].text.contains(&format!("\"{}\" on the Check-up page", scrub.title)));
    }

    #[test]
    fn a_disk_keeps_its_story_when_its_name_changes() {
        let b = bench();
        let links = b.pc.path("/dev/disk/by-uuid");
        fs::create_dir_all(&links).unwrap();
        b.ext4("sda1", 3);
        symlink("../../sda1", links.join("AAAA")).unwrap();
        let before = b.bad();
        fs::rename(b.pc.path("/sys/fs/ext4/sda1"), b.pc.path("/sys/fs/ext4/sdb1")).unwrap();
        fs::remove_file(links.join("AAAA")).unwrap();
        symlink("../../sdb1", links.join("AAAA")).unwrap();
        assert_eq!((before[0].key.as_str(), b.bad()[0].key.as_str()), ("ext4 AAAA", "ext4 AAAA"));
    }

    #[test]
    fn a_raid_without_one_of_its_disks() {
        let b = bench();
        let broken = "md0 : active raid1 sdb1[1] sda1[0](F)\n      1000 blocks [2/1] [_U]\n";
        b.pc.put("/proc/mdstat", format!("Personalities : [raid1]\n{broken}\nmd1 : active raid1 sdd1[1] sdc1[0]\n      1000 blocks [2/2] [UU]\n"));
        let found = b.bad();
        assert!(found.len() == 1 && found[0].text.contains("md0"));
    }

    #[test]
    fn what_a_raid_can_still_lose() {
        let b = bench();
        let said = |kind: &str, state: &str, next: &str| {
            b.pc.put("/proc/mdstat", format!("Personalities : [x]\nmd0 : active {kind} sdb1[1] sda1[0]\n      1000 blocks {state}\n      {next}\n"));
            let found = b.bad();
            assert_eq!(found.len(), 1, "{kind} {state}");
            (found[0].title.clone(), found[0].text.contains("can be lost"), found[0].urgent, found[0].level)
        };
        let lost = |all: bool, level: u64| ("RAID has lost a disk".to_string(), all, true, level);
        let (filling, check) = ("[==>....]  recovery = 12.6% (1/9) finish=2min speed=1K/sec", "[==>....]  check = 12.6% (1/9)");
        assert_eq!(said("raid1", "[2/1] [U_]", ""), lost(true, 2));
        assert_eq!(said("(auto-read-only) raid1", "[3/2] [U_U]", ""), lost(false, 2));
        assert_eq!(said("raid5", "[3/2] [U_U]", check), lost(true, 2));
        assert_eq!((said("raid6", "[4/3] [UUU_]", ""), said("raid6", "[4/2] [UU__]", "")), (lost(false, 2), lost(true, 4)));
        // a new one begins like this, and so does one with a new disk
        assert_eq!(said("raid5", "[4/3] [UUU_]", filling), ("RAID is being rebuilt".into(), true, false, 1));
        assert_eq!(said("raid6", "[4/3] [UUU_]", filling), ("RAID is being rebuilt".into(), false, false, 1));
    }

    #[test]
    fn a_raid_that_does_not_start() {
        let b = bench();
        b.pc.put("/proc/mdstat", "Personalities : \nmd0 : inactive sdb1[1](S)\n      1000 blocks super 1.2\n\nunused devices: <none>\n");
        let found = raid_alerts(&b.pc);
        assert!(found.len() == 1 && found[0].text.starts_with("The array md0 isn't running"), "{found:?}");
        // the frame of a mainboard's RAID never runs itself
        b.pc.put("/proc/mdstat", "Personalities : [raid1]\nmd126 : active raid1 sda[1] sdb[0]\n      1000 blocks super external:/md127/0 [2/2] [UU]\n\nmd127 : inactive sdb[1](S) sda[0](S)\n      5928 blocks super external:imsm\n");
        assert!(raid_alerts(&b.pc).iter().all(|alert| alert.level == 0));
    }

    #[test]
    fn a_raid_that_was_repaired_and_fails_again() {
        let (b, mut told) = (bench(), Told::new());
        let mut news = |state: &str| {
            b.pc.put("/proc/mdstat", format!("Personalities : [raid6]\nmd0 : active raid6 sdb1[1] sda1[0]\n      1000 blocks {state}\n"));
            fresh(failing_alerts(&b.pc), &mut told, 1000.0).len()
        };
        let states = ["[4/4] [UUUU]", "[4/3] [UUU_]", "[4/3] [UUU_]", "[4/2] [UU__]", "[4/4] [UUUU]", "[4/3] [_UUU]"];
        assert_eq!(states.map(&mut news), [0, 1, 0, 1, 0, 1]);
    }

    #[test]
    fn counts_that_grow() {
        let mut told = Told::new();
        let mut news = |level: u64, now: f64| {
            let alert = Alert { key: "x".into(), level, count: true, ..Alert::default() };
            fresh(vec![alert], &mut told, now).len()
        };
        assert_eq!((news(3, 0.0), news(3, 5.0 * DAY), news(4, 5.0 * DAY)), (1, 0, 1));
        assert_eq!(news(5, 5.0 * DAY + 60.0), 0); // not every half hour
        assert_eq!(news(8, 5.0 * DAY + 120.0), 1); // but at once when it gets much worse
        assert_eq!(news(9, 7.0 * DAY), 1);
    }

    // ---- too hot ----

    fn chip(made: &fake::Made, n: u32, name: &str, temperatures: &[(&str, i64)], more: &[(&str, &str)]) {
        let folder = format!("/sys/class/hwmon/hwmon{n}");
        made.fill(&folder, &[("name", name)]);
        made.fill(&folder, more);
        for (at, (label, value)) in temperatures.iter().enumerate() {
            made.put(&format!("{folder}/temp{}_input", at + 1), format!("{}\n", value * 1000));
            if !label.is_empty() {
                made.put(&format!("{folder}/temp{}_label", at + 1), format!("{label}\n"));
            }
        }
    }

    fn seen(made: &fake::Made) -> Vec<(Part, String, f64)> {
        temperatures(&made.pc).into_iter().map(|r| (r.part, r.name, r.value)).collect()
    }

    const CARD_ON: [(&str, &str); 2] = [("power1_cap", "300"), ("device/power/runtime_status", "active")];

    #[test]
    fn amd_processor_and_card() {
        let made = fake::bare();
        chip(&made, 0, "k10temp", &[("Tctl", 61), ("Tccd1", 70)], &[]);
        chip(&made, 1, "amdgpu", &[("edge", 55), ("junction", 80)], &CARD_ON);
        assert_eq!(seen(&made), [(Part::Cpu, "Processor".into(), 61.0), (Part::Gpu, "Graphics card".into(), 55.0)]);
        chip(&made, 0, "k10temp", &[("Tctl", 88), ("Tdie", 61)], &[]); // the real value before the one for the fans
        assert_eq!(seen(&made)[0].2, 61.0);
    }

    #[test]
    fn intel() {
        let made = fake::bare();
        chip(&made, 0, "coretemp", &[("Package id 0", 70), ("Core 0", 71)], &[]);
        chip(&made, 1, "coretemp", &[("Core 0", 50), ("Core 1", 52)], &[]);
        chip(&made, 2, "acpitz", &[("", 99)], &[]);
        assert_eq!(seen(&made), [(Part::Cpu, "Processor 1".into(), 70.0), (Part::Cpu, "Processor 2".into(), 52.0)]);
    }

    #[test]
    fn arm() {
        let made = fake::bare();
        chip(&made, 0, "cpu0_thermal", &[("", 60)], &[]);
        chip(&made, 1, "cpu1_thermal", &[("", 62)], &[]);
        chip(&made, 2, "ddr_thermal", &[("", 90)], &[]);
        assert_eq!(seen(&made), [(Part::Cpu, "Processor".into(), 62.0)]);
    }

    #[test]
    fn graphics_inside_the_processor_count_once() {
        let made = fake::bare();
        chip(&made, 0, "k10temp", &[("Tctl", 61)], &[]);
        chip(&made, 1, "amdgpu", &[("edge", 60)], &[]);
        assert_eq!(seen(&made).len(), 1);
    }

    #[test]
    fn a_card_that_sleeps_isnt_woken() {
        let made = fake::bare();
        chip(&made, 1, "amdgpu", &[("edge", 55)], &[CARD_ON[0], ("device/power/runtime_status", "suspended")]);
        assert_eq!(seen(&made), []);
    }

    /// `nvml` has the rest.
    #[test]
    fn nvidia() {
        let made = fake::bare();
        let card = |name: &str, heat| Card { name: name.into(), heat, ..Card::default() };
        made.with_cards(vec![card("NVIDIA GeForce RTX 2060", None), card("NVIDIA GeForce RTX 3060", Some(44))]);
        assert_eq!(seen(&made), [(Part::Gpu, "RTX 3060".into(), 44.0)]);
    }

    #[test]
    fn ssds_and_hard_disks() {
        let made = fake::bare();
        chip(&made, 0, "nvme", &[("Composite", 48), ("Sensor 1", 70)], &[("device/model", "Fast SSD 2TB  ")]);
        chip(&made, 1, "drivetemp", &[("", 35)], &[("device/model", "Old Disk"), ("device/block/sda/queue/rotational", "1")]);
        chip(&made, 2, "drivetemp", &[("", 36)], &[("device/model", "SATA SSD"), ("device/block/sdb/queue/rotational", "0")]);
        fake::asked();
        assert_eq!(seen(&made), [(Part::Ssd, "Fast SSD 2TB".into(), 48.0), (Part::Ssd, "SATA SSD".into(), 36.0)]);
        // asking a hard disk can keep it awake
        let asked = fake::asked();
        let of = |chip: &str| asked.iter().filter(|p| p.to_string_lossy().contains(&format!("{chip}/temp"))).count();
        assert!(of("hwmon1") == 0 && of("hwmon2") > 0);
    }

    #[test]
    fn the_usual_limit_is_one_that_the_processor_doesnt_reach_by_design() {
        let b = bench();
        for (vendor, family, model, limit) in [
            ("AuthenticAMD", 25, 33, 95),
            ("AuthenticAMD", 23, 113, 95),
            ("AuthenticAMD", 25, 97, 100),
            ("AuthenticAMD", 26, 68, 100),
            ("GenuineIntel", 6, 183, 100),
        ] {
            let cpu = format!("processor\t: 0\nvendor_id\t: {vendor}\ncpu family\t: {family}\nmodel\t\t: {model}\nmodel name\t: x\n");
            b.pc.put("/proc/cpuinfo", cpu);
            assert_eq!((load(&b.pc).limits.cpu, Config::off(&b.pc).limits.cpu), (limit, limit), "{vendor} {family} {model}");
        }
        // small boards begin to slow down at 80 °C. Laptops and servers with UEFI are made for more
        b.pc.put("/proc/cpuinfo", "processor\t: 0\nCPU implementer\t: 0x41\nCPU part\t: 0xd0b\n");
        assert_eq!(Limits::usual(&b.pc).cpu, 80);
        b.pc.put("/sys/firmware/efi/fw_platform_size", "64\n");
        assert_eq!(Limits::usual(&b.pc).cpu, 95);
    }

    #[test]
    fn nonsense_values() {
        let made = fake::bare();
        chip(&made, 0, "k10temp", &[("Tctl", 0), ("Tdie", 255)], &[]);
        assert_eq!(seen(&made), []);
    }

    const LIMITS: Limits = Limits { cpu: 90, gpu: 90, ssd: 75 };

    fn hot(part: Part, name: &str, value: f64) -> Reading {
        Reading { part, name: name.into(), value }
    }

    #[test]
    fn only_when_it_stays_hot() {
        let mut heat = Heat::default();
        let mut at = |now: i32, value: f64| heat.look(&[hot(Part::Cpu, "Processor", value)], &LIMITS, now.into()).len();
        assert_eq!((at(0, 95.0), at(60, 80.0)), (0, 0)); // was short
        assert_eq!((at(120, 95.0), at(180, 95.0), at(240, 91.0)), (0, 0, 1));
        assert_eq!((at(300, 95.0), at(360, 88.0)), (0, 0)); // said that
        assert_eq!((420..1000).step_by(60).map(|t| at(t, 95.0)).sum::<usize>(), 0); // never really cooled down
        assert_eq!(at(1020, 60.0), 0);
        assert_eq!((1080..1500).step_by(60).map(|t| at(t, 95.0)).sum::<usize>(), 0); // cooled down, but not long after the last one
        assert_eq!(at(2900, 60.0), 0);
        assert_eq!((3000..3200).step_by(60).map(|t| at(t, 95.0)).sum::<usize>(), 1);
    }

    #[test]
    fn what_is_said_about_the_heat() {
        let mut heat = Heat::default();
        let mut at = |now: f64| heat.look(&[hot(Part::Cpu, "Processor", 95.4)], &LIMITS, now);
        at(0.0);
        let found = at(120.0);
        assert_eq!((found[0].title.as_str(), found[0].key.as_str()), ("Too hot: Processor", "hot Processor"));
        assert!(found[0].text.starts_with("95 °C now, and 90 °C or more for 2 minutes. Is a fan"));
    }

    #[test]
    fn viruses() {
        let one = |path: &str| Found { at: None, path: path.into(), name: "Win.Test-1".into() };
        let there = |_: &Found| true;
        let mut told = Told::new();
        assert_eq!(virus_alerts(&[one("/a")], there, &mut told, 1.0), []); // from before it was turned on
        let news = virus_alerts(&[one("/b"), one("/a")], there, &mut told, 2.0);
        assert_eq!(news.iter().map(|a| (a.title.as_str(), a.urgent)).collect::<Vec<_>>(), [("Virus found", true)]);
        assert!(news[0].text.starts_with("/b: ClamAV calls it Win.Test-1."));
        assert_eq!(virus_alerts(&[one("/b"), one("/a")], there, &mut told, 3.0), []);
        assert_eq!(virus_alerts(&[], there, &mut told, 4.0), []); // the log begins anew
        assert_eq!(virus_alerts(&[one("/a")], there, &mut told, 5.0).len(), 1);
        assert_eq!(Topic::of("virus"), Topic::Virus);
    }

    #[test]
    fn a_virus_that_comes_back() {
        let found = [Found { at: None, path: "/a".into(), name: "Win.Test-1".into() }];
        let mut told = Told::new();
        virus_alerts(&[], |_| true, &mut told, 1.0);
        // it is told, also when something has deleted it meanwhile, but only once
        for (there, news) in [(false, 1), (false, 0), (false, 0), (true, 1), (true, 0), (false, 0), (true, 1)] {
            assert_eq!(virus_alerts(&found, |_| there, &mut told, 2.0).len(), news, "{told:?}");
        }
    }

    #[test]
    fn many_viruses_are_one_alert() {
        let found: Vec<Found> = (0..150).map(|nr| Found { at: None, path: format!("/x/{nr}").into(), name: "Win.Test-1".into() }).collect();
        let mut told = Told::new();
        virus_alerts(&[], |_| true, &mut told, 1.0);
        let news = virus_alerts(&found, |_| true, &mut told, 2.0);
        assert_eq!(news.iter().map(|a| a.title.as_str()).collect::<Vec<_>>(), ["Viruses found"]);
        assert!(news[0].text.starts_with("ClamAV found viruses in 150 files."));
        assert_eq!(virus_alerts(&found, |_| true, &mut told, 3.0), []);
    }

    #[test]
    fn a_long_pause_proves_nothing() {
        let mut heat = Heat::default();
        let processor = [hot(Part::Cpu, "Processor", 95.0)];
        assert_eq!(heat.look(&processor, &LIMITS, 0.0), []);
        assert_eq!(heat.look(&processor, &LIMITS, 5000.0), []); // nobody looked in between
        // a graphics card that sleeps isn't read, while others are
        let both = [hot(Part::Cpu, "Processor", 40.0), hot(Part::Gpu, "Graphics card", 95.0)];
        assert_eq!(heat.look(&both, &LIMITS, 10000.0), []);
        for t in (10060..20000).step_by(60) {
            assert_eq!(heat.look(&both[..1], &LIMITS, t.into()), []);
        }
        assert_eq!(heat.look(&both, &LIMITS, 20000.0), []);
    }

    // ---- settings ----

    #[test]
    fn everything_is_off_at_first() {
        let config = load(&bench().pc);
        assert!(!config.on() && config.limits == Limits { cpu: 100, gpu: 90, ssd: 75 });
    }

    /// What is damaged or missing counts as not chosen.
    #[test]
    fn what_stands_in_the_file() {
        let b = bench();
        let odd = r#"{"hot": true, "limits": {"cpu": 5000, "gpu": "x", "ssd": 60, "moon": 5}}"#;
        let deep = "[".repeat(100_000);
        for text in ["{", "[]", r#"{"full": "yes", "limits": 5}"#, odd, &deep] {
            keep_whole(&file(&b.pc), text).unwrap();
            let limits = Limits { cpu: 100, gpu: 90, ssd: if text == odd { 60 } else { 75 } };
            assert_eq!(load(&b.pc), Config { hot: text == odd, limits, ..Config::off(&b.pc) });
        }
        let old = r#"{"full": true, "failing": false, "hot": true, "limits": {"cpu": 90, "gpu": 80, "ssd": 70}, "devices": true}"#;
        keep_whole(&file(&b.pc), old).unwrap();
        let config = Config {
            full: true,
            failing: false,
            hot: true,
            viruses: true,
            limits: Limits { cpu: 90, gpu: 80, ssd: 70 },
            devices: true,
            health: true,
        };
        assert_eq!(load(&b.pc), Config { viruses: false, health: false, ..config }); // these two aren't in it
        write(&b.pc, &config).unwrap();
        assert_eq!(
            fs::read_to_string(file(&b.pc)).unwrap(),
            old.replace(", \"limits\"", ", \"viruses\": true, \"limits\"")
                .replace("true}", "true, \"health\": true}")
                .replace(": ", ":")
                .replace(", ", ",")
        );
        assert_eq!(load(&b.pc), config);
    }

    #[test]
    fn on_and_off() {
        let b = bench();
        b.save(|c| c.full = true);
        let entry_file = b.pc.home.join(".config/autostart/tux-crew-alerts.desktop");
        let (text, app) = (fs::read_to_string(&entry_file).unwrap(), b.app().display().to_string());
        assert!(text.contains(&format!("Exec=\"{app}\" --watch\n")) && text.contains(&format!("TryExec={app}\n")), "{text}");
        assert!(load(&b.pc).full);
        b.was_started(1);
        let running_one = take_place(&b.pc).unwrap();
        b.save(|c| (c.full, c.hot) = (true, true)); // the running one reads the file by itself
        drop(running_one);
        b.save(|c| (c.full, c.failing) = (true, true)); // nor is there a second one while the first is starting
        b.was_started(1);
        fs::create_dir_all(names::data(&b.pc)).unwrap();
        fs::write(told_file(&b.pc), "{}").unwrap();
        b.save(|_| ());
        assert!(!entry_file.exists() && !told_file(&b.pc).exists());
        b.save(|_| ());
    }

    /// Programs that this one starts for itself get English. This part speaks with the user.
    #[test]
    fn it_starts_in_the_language_of_the_user() {
        let mut b = bench();
        b.save(|c| c.full = true);
        b.was_started(1);
        b.pc = b.pc.clone().with_env("LANGUAGE", "de").with_env("LC_ALL", "de_DE.UTF-8");
        start(&b.pc);
        b.was_started(2);
        assert_eq!(b.started(), ["--watch .", "--watch de.de_DE.UTF-8"]);
    }

    fn append(b: &Bench, line: &str) {
        let text = fs::read_to_string(entry_file(&b.pc)).unwrap();
        fs::write(entry_file(&b.pc), text + line).unwrap();
    }

    #[test]
    fn turned_off_on_the_startup_page() {
        let b = bench();
        b.save(|c| c.full = true);
        assert!(!switched_off(&b.pc));
        append(&b, "Hidden=true\n");
        assert!(switched_off(&b.pc));
        look_after(&b.pc).unwrap();
        b.was_started(1);
    }

    #[test]
    fn turning_one_thing_off_doesnt_wake_the_rest() {
        let b = bench();
        b.save(|c| (c.full, c.devices) = (true, true));
        fs::remove_file(entry_file(&b.pc)).unwrap();
        save(&b.pc, &b.config(|c| c.full = true), false).unwrap();
        b.was_started(1);
        assert!(!entry_file(&b.pc).exists() && !load(&b.pc).devices);
    }

    #[test]
    fn deleted_in_the_desktops_own_settings() {
        let b = bench();
        b.save(|c| c.full = true);
        fs::remove_file(entry_file(&b.pc)).unwrap();
        assert!(switched_off(&b.pc));
        look_after(&b.pc).unwrap();
        b.was_started(1);
        assert!(!entry_file(&b.pc).exists());
    }

    #[test]
    fn the_desktop_decides_which_key_turns_it_off() {
        let b = bench();
        b.turn(|c| c.full = true);
        append(&b, "X-GNOME-Autostart-enabled=false\n");
        for (desktop, off) in [("KDE", false), ("GNOME", true)] {
            assert_eq!(switched_off(&b.pc.clone().with_env("XDG_CURRENT_DESKTOP", desktop)), off, "{desktop}");
        }
    }

    #[test]
    fn desktops_that_start_nothing_by_themselves() {
        let b = bench();
        for (desktop, known) in [
            ("KDE", true),
            ("ubuntu:GNOME", true),
            ("X-Cinnamon", true),
            ("XFCE", true),
            ("sway", false),
            ("i3", false),
            ("Hyprland", false),
            ("", false),
        ] {
            assert_eq!(starts_programs(&b.pc.clone().with_env("XDG_CURRENT_DESKTOP", desktop)), known, "{desktop}");
        }
    }

    #[test]
    fn looked_after_when_the_app_was_moved() {
        let mut b = bench();
        look_after(&b.pc).unwrap();
        assert!(!entry_file(&b.pc).exists()); // nothing is turned on
        b.save(|c| c.full = true);
        b.was_started(1);
        b.moved_to("New.AppImage");
        look_after(&b.pc).unwrap();
        b.was_started(2);
        assert!(fs::read_to_string(entry_file(&b.pc)).unwrap().contains("my apps/New.AppImage\" --watch\n"));
        let this_version = take_place(&b.pc).unwrap();
        look_after(&b.pc).unwrap();
        b.was_started(2);
        drop(this_version);
        let mut older = File::create(lock_file(&b.pc)).unwrap();
        older.write_all(b"99999999 1-en").unwrap();
        older.lock().unwrap();
        look_after(&b.pc).unwrap();
        b.was_started(3);
    }

    #[test]
    fn where_it_isnt_possible() {
        let mut b = bench();
        assert_eq!(why_not(&b.pc), None);
        b.moved_to("a\nb");
        assert!(why_not(&b.pc).unwrap().contains("line break"));
        b.pc = b.pc.clone().with_env("APPIMAGE", "");
        assert!(why_not(&b.pc).unwrap().contains("AppImage"));
        b.moved_to("it's here");
        assert!(command(&b.pc).ends_with("/my apps/it'\"'\"'s here' --watch") && command(&b.pc).starts_with('\''));
    }

    // ---- watching ----

    #[test]
    fn one_round() {
        let b = bench();
        b.turn(|c| (c.failing, c.hot) = (true, true));
        b.udisks(&[("failing", "true")]);
        b.heat(101);
        let rounds = |until: i32| {
            let mut w = Watcher::new(&b.pc);
            (0..until).step_by(30).for_each(|now| assert!(b.round(&mut w, now.into())));
        };
        rounds(400);
        assert_eq!(b.sent(), [("Disk is failing".into(), true), ("Too hot: Processor".into(), false)]);
        assert_eq!(b.titles(), ["Too hot: Processor", "Disk is failing"]);
        rounds(100); // after the next sign-in
        assert_eq!(b.sent().len(), 2);
    }

    #[test]
    fn only_what_is_turned_on() {
        let b = bench();
        b.turn(|c| c.full = true);
        b.udisks(&[("failing", "true")]);
        b.heat(101);
        fake::asked();
        let mut w = Watcher::new(&b.pc);
        assert!(b.round(&mut w, 0.0) && b.round(&mut w, 9999.0));
        assert!(b.sent().is_empty() && b.programs.lock().unwrap().asked.is_empty());
        assert!(!fake::asked().iter().any(|p| p.to_string_lossy().contains("hwmon")));
    }

    #[test]
    fn a_desktop_that_isnt_ready_yet() {
        let b = bench();
        b.turn(|c| c.failing = true);
        b.udisks(&[("failing", "true")]);
        b.works(false);
        let mut w = Watcher::new(&b.pc);
        assert!(b.round(&mut w, 0.0) && b.round(&mut w, 100.0) && b.sent().is_empty());
        b.works(true);
        assert!(b.round(&mut w, 250.0) && b.round(&mut w, 500.0));
        assert_eq!(b.sent(), [("Disk is failing".into(), true)]);
        assert_eq!(b.titles().len(), 1);
    }

    #[test]
    fn without_notifications_it_asks_less_and_less() {
        let b = bench();
        b.turn(|c| (c.failing, c.hot) = (true, true));
        b.udisks(&[("failing", "true")]);
        b.works(false);
        let mut w = Watcher::new(&b.pc);
        for now in (0..4 * 3600).step_by(30) {
            b.heat(if now < 300 { 105 } else { 50 });
            b.round(&mut w, now.into());
        }
        let tries = b.programs.lock().unwrap().tries.clone();
        assert!(tries.len() < 30, "{}", tries.len());
        let last = &tries[tries.len() - 3..];
        assert!(!last.contains(&"Too hot: Processor".into())); // that is over since
        assert!(last.contains(&"Disk is failing".into()));
    }

    #[test]
    fn an_alert_that_nobody_saw_comes_after_the_next_sign_in() {
        let b = bench();
        b.turn(|c| c.failing = true);
        b.udisks(&[("failing", "true")]);
        b.works(false);
        b.first_round();
        b.works(true);
        b.first_round();
        assert_eq!(b.sent(), [("Disk is failing".into(), true)]);
        b.first_round();
        assert_eq!(b.sent().len(), 1);
    }

    #[test]
    fn off_and_on_again_starts_from_nothing() {
        let b = bench();
        b.turn(|c| (c.failing, c.full) = (true, true));
        b.udisks(&[("failing", "true")]);
        let mut w = Watcher::new(&b.pc);
        b.round(&mut w, 0.0);
        b.turn(|c| c.full = true);
        b.round(&mut w, 30.0);
        b.turn(|c| (c.failing, c.full) = (true, true));
        b.round(&mut w, 60.0);
        assert_eq!(b.sent().len(), 2);
        b.save(|_| ()); // all of them, which ends the part that watches
        b.turn(|c| c.failing = true);
        b.first_round();
        assert_eq!(b.sent().len(), 3);
    }

    #[test]
    fn heat_that_was_told_is_news_when_it_is_turned_on_again() {
        let b = bench();
        b.heat(101);
        let mut w = Watcher::new(&b.pc);
        for (now, on) in [(0, true), (60, true), (120, true), (180, false), (240, true), (300, true), (360, true)] {
            b.turn(|c| (c.full, c.hot) = (true, on));
            b.round(&mut w, now.into());
        }
        assert_eq!(b.sent().len(), 2);
    }

    /// Nothing new can be written in this folder while this is there, not even by an administrator.
    struct Full(PathBuf);
    impl Full {
        fn for_file(file: &Path) -> Full {
            use rustix::thread::{CapabilitySet, capabilities, set_capabilities};
            let folder = file.parent().unwrap();
            fs::set_permissions(folder, fs::Permissions::from_mode(0o555)).unwrap();
            let mut mine = capabilities(None).unwrap();
            mine.effective.remove(CapabilitySet::DAC_OVERRIDE); // only of this thread
            set_capabilities(None, mine).unwrap();
            Full(folder.into())
        }
    }
    impl Drop for Full {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
        }
    }

    #[test]
    fn a_full_disk_doesnt_turn_the_alerts_off() {
        let mut b = bench();
        b.turn(|c| c.full = true);
        let before = fs::read(entry_file(&b.pc)).unwrap();
        let _full = Full::for_file(&entry_file(&b.pc));
        b.moved_to("moved.AppImage");
        assert!(look_after(&b.pc).is_err());
        assert_eq!(fs::read(entry_file(&b.pc)).unwrap(), before);
    }

    #[test]
    fn a_full_disk_doesnt_lose_what_was_told() {
        let b = bench();
        b.turn(|c| c.failing = true);
        b.ext4("sda1", 3);
        b.first_round();
        let before = fs::read_to_string(told_file(&b.pc)).unwrap();
        assert_eq!(before, r#"{"ext4 sda1":{"level":3,"at":1000.0}}"#);
        b.ext4("sda1", 30);
        let _full = Full::for_file(&told_file(&b.pc));
        assert!(b.first_round());
        assert_eq!((fs::read_to_string(told_file(&b.pc)).unwrap(), b.sent().len()), (before, 2));
    }

    #[test]
    fn old_entries_of_the_camera_go_every_day() {
        let b = bench();
        b.turn(|c| c.devices = true);
        let devices = capture::file(&b.pc);
        let old = r#"[{"app": "Call", "what": "camera", "start": 5, "end": 6, "open": false}]"#;
        let (pc, mut gone) = (b.pc.clone().at(1e9), 0);
        let mut w = Watcher::new(&pc);
        for now in (0..3 * 86400).step_by(3600) {
            keep_whole(&devices, old).unwrap();
            assert!(w.round(&pc, now.into()));
            gone += usize::from(fs::read_to_string(&devices).unwrap() != old);
        }
        assert_eq!(gone, 3);
    }

    #[test]
    fn what_got_better_is_forgotten_for_good() {
        let b = bench();
        b.turn(|c| c.failing = true);
        for n in [3, 0, 3] {
            b.ext4("sda1", n);
            b.first_round(); // each after another sign-in
        }
        assert_eq!(b.sent().len(), 2);
    }

    #[test]
    fn ends_when_it_is_switched_off_among_the_programs_that_start() {
        let b = bench();
        b.turn(|c| c.full = true);
        let mut w = Watcher::new(&b.pc);
        assert!(b.round(&mut w, 0.0));
        append(&b, "Hidden=true\n");
        assert!(!b.round(&mut w, 30.0));
    }

    #[test]
    fn the_history_of_the_camera_and_the_microphone() {
        let b = bench();
        b.pc.put("/proc/10/comm", "Call\n");
        fs::create_dir(b.pc.path("/proc/10/fd")).unwrap();
        symlink("/dev/video0", b.pc.path("/proc/10/fd/3")).unwrap();
        b.turn(|c| c.full = true);
        let mut w = Watcher::new(&b.pc);
        b.round(&mut w, 0.0);
        assert_eq!(capture::history(&b.pc), []); // not without being asked to
        b.turn(|c| c.devices = true);
        assert!(b.round(&mut w, 30.0) && w.keeper.is_some());
        let [entry] = &capture::history(&b.pc)[..] else { panic!("one entry") };
        assert!(entry.open && entry.app == "Call" && entry.what == Device::Camera);
        b.turn(|c| c.full = true);
        b.round(&mut w, 50.0);
        assert!(!capture::history(&b.pc)[0].open && w.keeper.is_none());
    }

    #[test]
    fn ends_when_it_is_turned_off() {
        let b = bench();
        b.turn(|c| c.full = true);
        assert!(b.first_round());
        b.turn(|_| ());
        assert!(!b.first_round());
    }

    #[test]
    fn ends_with_the_session() {
        let mut b = bench();
        b.pc = b.pc.clone().with_env("XDG_SESSION_ID", "c2");
        b.turn(|c| c.full = true);
        let mut w = Watcher::new(&b.pc);
        assert!(b.round(&mut w, 0.0)); // there is no such folder on this PC
        let file = b.pc.put("/run/systemd/sessions/c2", "UID=1000\n");
        assert!(b.round(&mut w, 30.0));
        fs::write(&file, "UID=1000\nSTATE=closing\n").unwrap(); // the file stays for as long as a program of the session runs
        assert!(!b.round(&mut w, 45.0));
        fs::remove_file(file).unwrap();
        assert!(!b.round(&mut w, 60.0));
    }

    #[test]
    fn ends_when_the_user_is_gone_and_no_session_is_known() {
        let b = bench();
        b.turn(|c| c.full = true);
        let state = |state: &str| b.pc.put(&format!("/run/systemd/users/{}", b.pc.uid), format!("NAME=alex\nSTATE={state}\n"));
        let mut w = Watcher::new(&b.pc);
        for (now, is, goes_on) in [(0.0, "active", true), (30.0, "online", true), (60.0, "lingering", false)] {
            state(is);
            assert_eq!(b.round(&mut w, now), goes_on, "{is}");
        }
        let mut w = Watcher::new(&b.pc); // signed in without telling systemd
        assert!(b.round(&mut w, 90.0) && b.round(&mut w, 120.0));
    }

    #[test]
    fn a_look_at_the_lock_doesnt_take_the_place() {
        let b = bench();
        let looks = OpenOptions::new().append(true).create(true).open(lock_file(&b.pc)).unwrap();
        looks.lock_shared().unwrap();
        let later = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(looks);
        });
        let place = take_place(&b.pc);
        assert_eq!(running(&b.pc), Some((std::process::id() as i32, stamp(&b.pc))));
        drop(place);
        // a program that another test starts right now holds the file until it runs
        let freed = (0..40).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            running(&b.pc).is_none()
        });
        assert!(freed);
        later.join().unwrap();
    }

    #[test]
    fn the_list_of_past_alerts_stays_short() {
        let b = bench();
        for n in 0..80 {
            remember(&b.pc, &Alert { title: format!("t{n}"), ..Alert::default() }).unwrap();
        }
        assert_eq!((b.titles().len(), b.titles()[0].as_str()), (KEEP, "t79"));
        let odd = "{\"at\": \"x\"}\n[]\n{\n{\"at\": 5, \"title\": \"a\", \"text\": \"b\"}\n";
        fs::write(past_file(&b.pc), odd).unwrap();
        assert_eq!(past(&b.pc), [Past { at: 5, title: "a".into(), text: "b".into() }]);
    }

    // ---- the real process ----

    const HOME_OF_TEST: &str = "CREW_TEST_WATCHES_IN";

    /// This PC, but with this home folder.
    fn real(home: &Path) -> Pc {
        let mut pc = Pc::real().with_env("XDG_RUNTIME_DIR", home).with_env("XDG_CONFIG_HOME", "").with_env("XDG_SESSION_ID", "");
        pc.home = home.into();
        pc.with_env("DBUS_SESSION_BUS_ADDRESS", "")
    }

    /// No test, but what `the_newest_one_watches` starts.
    #[test]
    fn a_process_that_watches() {
        if let Some(home) = std::env::var_os(HOME_OF_TEST) {
            std::process::exit(watch(&real(Path::new(&home))));
        }
    }

    fn start_process(home: &Path) -> std::process::Child {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "alerts::tests::a_process_that_watches", "--", OPTION]);
        command.env(HOME_OF_TEST, home).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap()
    }

    fn wait_for(what: impl Fn() -> bool) {
        for _ in 0..1000 {
            if what() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("it took too long");
    }

    #[test]
    fn the_newest_one_watches() {
        let folder = tempfile::tempdir().unwrap();
        let pc = real(folder.path());
        assert_eq!(start_process(folder.path()).wait().unwrap().code(), Some(0)); // nothing to do
        write(&pc, &Config { devices: true, ..Config::off(&pc) }).unwrap();
        keep_whole(&entry_file(&pc), entry(&pc)).unwrap();
        assert_eq!(running(&pc), None);
        let watches = |child: &std::process::Child| running(&pc).is_some_and(|(pid, _)| pid == child.id() as i32);
        let mut first = start_process(folder.path());
        wait_for(|| watches(&first));
        let mut second = start_process(folder.path());
        assert_eq!(first.wait().unwrap().code(), Some(0)); // the newer one takes over
        wait_for(|| watches(&second));
        std::thread::sleep(Duration::from_millis(300));
        assert!(second.try_wait().unwrap().is_none());
        stop(&pc);
        assert_eq!(second.wait().unwrap().code(), Some(0));
        assert_eq!(running(&pc), None);
    }
}
