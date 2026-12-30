// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! How busy each part of the PC is: the graphs of the Task Manager page, and the numbers next to them.
//!
//! Nearly everything is a small file of the kernel. NVIDIA cards are asked through their driver (nvml.rs).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::drm::{self, Use};
use crate::hwinfo::{self, Page, Pci, folder, grouped, joined, name_of, number, swap_places, text};
use crate::nvml::{self, Card};
use crate::pc::Pc;
use crate::tasks::Task;
use crate::text::human;
use crate::words::{self, thousands};
use crate::{live, tr};

/// Seconds after which an older value says nothing about now.
pub const STALE: f64 = 10.0;
/// Makers of the cards in virtual machines, which report nothing.
const MADE_UP: [&str; 6] = ["1af4", "1234", "1b36", "15ad", "80ee", "1013"];
const GRAPHICS_CHIPS: [&str; 5] = ["amdgpu", "radeon", "nouveau", "i915", "xe"];
const MB: f64 = 1e6;
/// Seconds for which fans and batteries keep their numbers: some of them need long to answer, and they change slowly.
const SLOWLY: f64 = 1.9;
/// Milliseconds of waiting that a drive counts before it starts again from 0, after 49 days.
const WAITED_MOST: f64 = 4_294_967_296.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Cpu,
    Memory,
    Gpu,
    Disk,
    Network,
    Swap,
    Fans,
    Battery,
}

impl Kind {
    /// What the key of such a part begins with.
    pub fn word(self) -> &'static str {
        match self {
            Kind::Cpu => "cpu",
            Kind::Memory => "memory",
            Kind::Gpu => "gpu",
            Kind::Disk => "disk",
            Kind::Network => "network",
            Kind::Swap => "swap",
            Kind::Fans => "fans",
            Kind::Battery => "battery",
        }
    }

    /// Of a part with this key.
    pub fn of(key: &str) -> Option<Kind> {
        let word = key.split(' ').next().unwrap_or_default();
        let all = [Kind::Cpu, Kind::Memory, Kind::Gpu, Kind::Disk, Kind::Network, Kind::Swap, Kind::Fans, Kind::Battery];
        all.into_iter().find(|kind| kind.word() == word)
    }
}

/// One graph: its newest value and how to write it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Load {
    pub name: String,
    /// The number of the thread of the processor.
    pub thread: String,
    /// Percent, or something else when "full" says what the most is.
    pub amount: f64,
    pub words: String,
    pub more: String,
    /// 0: the graph fits itself to the highest amount, and to what is behind it.
    pub full: f64,
    /// The part of the amount that is drawn in another pattern, such as writing.
    pub second: f64,
    /// What the two parts are.
    pub legend: Option<(String, String)>,
    /// A graph that doesn't grow by itself, such as the last week. None in it: nothing was read then.
    pub past: Option<Vec<Option<f64>>>,
    pub behind: Option<Behind>,
    /// Stands in the place of the graph when there is nothing to draw.
    pub instead: String,
}

/// Another amount, which is drawn fainter behind the first one.
#[derive(Debug, Clone, PartialEq)]
pub struct Behind {
    /// It can be more than `Load::full`. Then it is drawn up to the top.
    pub amount: f64,
    pub words: String,
    /// What it means, for those who haven't seen it before.
    pub about: String,
}

impl Load {
    pub fn new(name: String, amount: f64, words: String) -> Load {
        Load { name, amount, words, full: 100.0, ..Load::default() }
    }

    fn share(name: String, amount: f64) -> Load {
        Load::new(name, amount, percent(amount))
    }
}

/// A piece of hardware, or all of a kind.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub key: String,
    pub kind: Kind,
    /// Such as "GPU 1".
    pub title: String,
    /// Such as its model.
    pub name: String,
    pub graphs: Vec<Load>,
    pub figures: Vec<(String, String)>,
    /// Of the processor.
    pub threads: Vec<Load>,
    /// Of the memory, in bytes.
    pub shares: Vec<(String, u64)>,
    /// Not one that only exists as software.
    pub real: bool,
    /// The second line of its graph in the first look.
    pub note: String,
}

impl Part {
    /// which: what tells it from others of its kind. "" when there is only one.
    pub(crate) fn new(kind: Kind, which: &str, title: String, name: impl Into<String>) -> Part {
        let key = joined([kind.word(), which], " ");
        Part {
            key,
            kind,
            title,
            name: name.into(),
            graphs: vec![],
            figures: vec![],
            threads: vec![],
            shares: vec![],
            real: true,
            note: String::new(),
        }
    }

    pub fn label(&self) -> String {
        if self.name.is_empty() || self.name == self.title { self.title.clone() } else { format!("{}: {}", self.title, self.name) }
    }

    /// Without a value there is no line.
    pub(crate) fn add(&mut self, name: String, value: impl Into<Option<String>>) {
        if let Some(value) = value.into().filter(|v| !v.is_empty()) {
            self.figures.push((name, value));
        }
    }
}

fn unknown() -> String {
    tr!("not reported")
}

fn own() -> String {
    tr!("your programs only")
}

fn pace(megabytes: f64) -> String {
    if megabytes >= 9.95 { format!("{megabytes:.0}") } else { format!("{megabytes:.1}") }
}

fn percent(value: f64) -> String {
    format!("{value:.0}%")
}

fn degrees(value: f64) -> String {
    format!("{value:.0} °C")
}

pub(crate) fn of(now: f64, most: Option<f64>, unit: &str) -> String {
    match most.filter(|most| *most > 0.0) {
        Some(most) => tr!("{now} of {most}", now = grouped(now, 0), most = format!("{} {unit}", grouped(most, 0))),
        None => format!("{} {unit}", grouped(now, 0)),
    }
}

fn size_of(used: u64, whole: u64) -> String {
    tr!("{size} of {size2}", size = human(used), size2 = human(whole))
}

/// A graph of what goes two ways. words: with {} where the number belongs.
fn flow(name: String, one: f64, two: f64, words: (String, String)) -> Load {
    let legend = (words.0.replace("{}", &pace(one)), words.1.replace("{}", &pace(two)));
    Load { full: 0.0, second: two, legend: Some(legend), ..Load::new(name, one + two, format!("{} MB/s", pace(one + two))) }
}

/// A text of the kernel that has a translation, such as "Charging".
fn said(text: &str) -> String {
    if text.is_empty() { String::new() } else { words::tr(text, &[]) }
}

fn number_u64(path: &Path) -> Option<u64> {
    number(path).and_then(|n| n.try_into().ok())
}

/// The first of these files that has a number, in units of this size.
fn first(files: &[PathBuf], scale: f64) -> Option<f64> {
    files.iter().find_map(|f| number(f)).map(|n| n as f64 / scale)
}

/// The highest clock in a list such as "1: 2650Mhz *"
fn highest_step(file: &Path) -> Option<f64> {
    let step = |line: &str| {
        let clock = line.split_once(':')?.1.trim_start().to_ascii_lowercase();
        clock.split_once("mhz")?.0.parse::<f64>().ok()
    };
    text(file).lines().filter_map(step).reduce(f64::max)
}

/// How busy the part of a card for videos is.
enum Video {
    Unknown,
    /// One unit for everything.
    Whole(f64),
    /// Writing and reading them.
    Each(Option<f64>, Option<f64>),
}

/// What is known about a graphics card now. The second value of a pair is the most it can be.
struct Reading {
    busy: Option<f64>,
    memory: (Option<u64>, Option<u64>),
    shared: (Option<u64>, Option<u64>),
    video: Video,
    clock: (Option<f64>, Option<f64>),
    memory_clock: (Option<f64>, Option<f64>),
    heat: Option<f64>,
    power: (Option<f64>, Option<f64>),
    /// The busy time is only what the user's own programs do.
    own: bool,
    /// The same for videos.
    own_video: bool,
}

impl Reading {
    fn show(&self, part: &mut Part) {
        let owned = |share: f64, own_only: bool| if own_only { format!("{} ({})", percent(share), own()) } else { percent(share) };
        let more = |own_only: bool| if own_only { own() } else { String::new() };
        part.graphs.push(match self.busy {
            None => Load { more: tr!("this driver doesn't say it"), ..Load::new(tr!("Utilization"), 0.0, unknown()) },
            Some(busy) => Load { more: more(self.own), ..Load::share(tr!("Utilization"), busy) },
        });
        let memory = match self.memory {
            (Some(used), Some(whole)) if whole > 0 => Some((size_of(used, whole), 100.0 * used as f64 / whole as f64)),
            _ => None,
        };
        let size = memory.as_ref().map(|(size, _)| size.clone()).unwrap_or_default();
        part.note = joined([size, self.heat.map(degrees).unwrap_or_default()], ", ");
        part.add(tr!("Utilization"), self.busy.map_or_else(unknown, |busy| owned(busy, self.own)));
        if let Some((size, share)) = memory {
            part.graphs.push(Load { more: size.clone(), ..Load::share(tr!("Memory"), share) });
            part.add(tr!("Memory in use"), size);
        }
        if let (Some(used), whole) = self.shared {
            part.add(tr!("Memory shared with the PC"), whole.filter(|n| *n > 0).map_or_else(|| human(used), |whole| size_of(used, whole)));
        }
        if let (Some(now), most) = self.clock {
            let words = format!("{} MHz", grouped(now, 0));
            part.graphs.push(Load { full: most.unwrap_or(0.0), ..Load::new(tr!("Clock speed"), now, words) });
            part.add(tr!("Clock speed"), of(now, most, "MHz"));
        }
        part.add(tr!("Memory clock"), self.memory_clock.0.map(|now| of(now, self.memory_clock.1, "MHz")));
        if let Some(heat) = self.heat {
            part.graphs.push(Load::new(tr!("Temperature"), heat, degrees(heat)));
            part.add(tr!("Temperature"), degrees(heat));
        }
        if let (Some(now), most) = self.power {
            part.graphs.push(Load { full: most.unwrap_or(0.0), ..Load::new(tr!("Power"), now, format!("{now:.0} W")) });
            part.add(tr!("Power"), of(now, most, "W"));
        }
        match self.video {
            Video::Unknown | Video::Each(None, None) => {}
            Video::Whole(share) => {
                part.graphs.push(Load { more: more(self.own_video), ..Load::share(tr!("Video"), share.min(100.0)) });
                part.add(tr!("Video"), owned(share.min(100.0), self.own_video));
            }
            Video::Each(one, two) => {
                let (first, second) = (tr!("encoding"), tr!("decoding"));
                let both = (one.unwrap_or(0.0) + two.unwrap_or(0.0)).min(100.0);
                let legend = (format!("{first} {}", percent(one.unwrap_or(0.0))), format!("{second} {}", percent(two.unwrap_or(0.0))));
                part.graphs.push(Load { second: two.unwrap_or(0.0).min(both), legend: Some(legend), ..Load::share(tr!("Video"), both) });
                if self.own_video {
                    part.add(tr!("Video"), owned(both, true));
                }
                part.add(tr!("Video: {what}", what = first), one.map(percent));
                part.add(tr!("Video: {what}", what = second), two.map(percent));
            }
        }
    }
}

/// Reads all parts. Whatever is slow, or would wake something up, is only read for the part that is open on the screen.
#[derive(Default)]
pub struct Meter {
    cards: nvml::Cards,
    clients: drm::Clients,
    /// A counter, and when it was read.
    before: HashMap<String, (f64, f64)>,
    /// Its last rate.
    rates: HashMap<String, f64>,
    when: Option<f64>,
    /// Graphics cards that are left alone for now: until when, and what is shown meanwhile.
    shown: BTreeMap<String, (f64, Part)>,
    /// AMD cards that have a unit for writing videos and another one for reading them.
    two_units: HashSet<String>,
    /// The most turns of each fan.
    most: HashMap<String, u32>,
    /// Fans that did turn once.
    turned: HashSet<PathBuf>,
    /// What each fan is called: its own name, and the one that it got because another one has that, too. It keeps it while the app is open, as its
    /// graph goes by it.
    fan_names: HashMap<PathBuf, (String, String)>,
    /// The graphics cards that are there, by address. Their names come from a long list, so they are only looked up when a card came or went.
    devices: BTreeMap<String, Pci>,
    /// The password was given, so the energy meter is only silent for now.
    pub unlocked: bool,
    /// The name of the processor, which is in a file that takes long to read.
    processor: Option<String>,
    /// The fans and the batteries, and when they were read.
    slow: Option<(f64, Vec<Part>)>,
}

impl Meter {
    /// Lets go of the graphics cards, so that they can turn themselves off.
    pub fn close(&mut self) {
        self.cards.close();
    }

    /// Is there nothing to compare with? Then the first reading only starts the counting.
    pub fn stale(&self, pc: &Pc) -> bool {
        self.when.is_none_or(|when| pc.steady() - when > STALE)
    }

    /// What it grew by in a second, or nothing without an earlier value. Each one has its own time: some are only read now and then, and one slow
    /// driver would make all that come after it wrong.
    fn rate(&mut self, pc: &Pc, key: &str, total: f64) -> Option<f64> {
        let now = pc.steady();
        match self.before.insert(key.into(), (total, now)) {
            Some((last, when)) if now > when && now - when <= STALE => {
                // Else the counter started again from 0, and the rate is as it was
                if total >= last {
                    self.rates.insert(key.into(), (total - last) / (now - when));
                }
            }
            _ => {
                self.rates.remove(key);
            }
        }
        self.rates.get(key).copied()
    }

    /// What a counter grew by since the last reading. most: where it starts again.
    fn change(&mut self, pc: &Pc, key: String, total: f64, most: Option<f64>) -> f64 {
        let last = self.before.insert(key, (total, pc.steady())).map_or(total, |(last, _)| last);
        if total >= last { total - last } else { most.map_or(0.0, |most| total - last + most) }
    }

    /// running gets its use of the graphics cards filled in. energy asks the admin helper for the processor's energy meter, which only root may
    /// read. chosen: the key of the part that is open.
    pub fn read(&mut self, pc: &Pc, running: &mut [Task], chosen: &str, energy: Option<&mut dyn FnMut() -> Vec<String>>) -> Vec<Part> {
        let now = pc.steady();
        self.when = Some(now);
        self.before.retain(|_, (_, when)| now - *when <= STALE);
        self.rates.retain(|key, _| self.before.contains_key(key));
        let mut found = vec![];
        found.extend(self.processor(pc, running.len(), energy));
        found.extend(memory(pc));
        found.extend(self.graphics(pc, running));
        found.extend(self.disks(pc, chosen));
        found.extend(self.network(pc));
        found.extend(swap(pc));
        let slow = match self.slow.take().filter(|(when, _)| now - when < SLOWLY) {
            Some(slow) => slow,
            None => (now, self.fans(pc).into_iter().chain(batteries(pc)).collect()),
        };
        found.extend(slow.1.iter().cloned());
        self.slow = Some(slow);
        found
    }

    // ---- processor ----

    /// How busy the whole processor and each of its threads were.
    fn threads(&mut self, pc: &Pc, part: &mut Part) {
        for line in pc.read("/proc/stat").unwrap_or_default().lines().map_while(|line| line.strip_prefix("cpu")) {
            let (n, rest) = line.split_once(' ').unwrap_or((line, ""));
            let t: Vec<f64> = rest.split_whitespace().take(8).map_while(|x| x.parse().ok()).collect();
            if t.len() < 5 {
                continue;
            }
            let (total, idle, kernel) = (t.iter().sum(), t[3] + t[4], t[2] + t.iter().skip(5).take(2).sum::<f64>());
            let gap = self.change(pc, format!("cpu{n} total"), total, None);
            let rest = self.change(pc, format!("cpu{n} idle"), idle, None);
            let inside = self.change(pc, format!("cpu{n} kernel"), kernel, None);
            let share = |x: f64| if gap > 0.0 { (100.0 * x / gap).clamp(0.0, 100.0) } else { 0.0 };
            let (used, system) = (share(gap - rest), share(inside));
            let second = system.min(used);
            if n.is_empty() {
                let legend = (tr!("programs {n}", n = percent(used - second)), tr!("system {n}", n = percent(system)));
                part.graphs.push(Load { second, legend: Some(legend), ..Load::share(tr!("Utilization"), used) });
                part.add(tr!("Utilization"), percent(used));
            } else {
                part.threads.push(Load { thread: n.into(), second, ..Load::share(tr!("Thread {n}", n = n), used) });
            }
        }
    }

    fn processor(&mut self, pc: &Pc, running: usize, energy: Option<&mut dyn FnMut() -> Vec<String>>) -> Option<Part> {
        let name = self.processor.get_or_insert_with(|| hwinfo::cpu_name(pc));
        let mut part = Part::new(Kind::Cpu, "", "CPU".into(), &*name);
        self.threads(pc, &mut part);
        let folders = hwinfo::cpu_folders(pc);
        let khz = |file: &str| folders.iter().filter_map(|c| number(&c.join(file))).filter(|n| *n > 0).map(|n| n as f64 / 1000.0).collect::<Vec<_>>();
        let mut clocks = khz("cpufreq/scaling_cur_freq");
        if clocks.is_empty() {
            let info = pc.read("/proc/cpuinfo").unwrap_or_default();
            clocks = info.lines().filter_map(|line| line.strip_prefix("cpu MHz")?.split_once(':')?.1.trim().parse().ok()).collect();
        }
        if let Some(fastest) = clocks.iter().copied().reduce(f64::max) {
            let mean = clocks.iter().sum::<f64>() / clocks.len() as f64;
            let ghz = |mhz: f64| format!("{:.2} GHz", mhz / 1000.0);
            let full = khz("cpufreq/cpuinfo_max_freq").into_iter().fold(0.0, f64::max);
            let more = tr!("fastest {n}", n = ghz(fastest));
            part.graphs.push(Load { more, full, ..Load::new(tr!("Clock speed"), mean, ghz(mean)) });
            part.add(tr!("Clock speed"), ghz(mean));
            part.add(tr!("Fastest thread"), ghz(fastest));
        }
        let heat = hwinfo::processor_heat(pc);
        if let Some(most) = heat.iter().copied().reduce(f64::max) {
            part.graphs.push(Load::new(tr!("Temperature"), most, degrees(most)));
            part.add(tr!("Temperature"), joined(heat.iter().map(|v| degrees(*v)), ", "));
        }
        part.note = joined(part.graphs.iter().skip(1).map(|g| g.words.as_str()), ", ");
        let locked = energy.is_none() && !self.unlocked;
        let mut power = None;
        for line in energy.map(|ask| ask()).unwrap_or_default() {
            let Some((name, joules)) = line.rsplit_once(' ').filter(|(name, _)| name.starts_with("package")) else { continue };
            let Ok(joules) = joules.parse::<u64>() else { continue };
            if let Some(watts) = self.rate(pc, &format!("energy {name}"), joules as f64 / 1e6) {
                power = Some(power.unwrap_or(0.0) + watts);
            }
        }
        if let Some(watts) = power {
            part.graphs.push(Load { full: 0.0, ..Load::new(tr!("Power"), watts, format!("{watts:.0} W")) });
            part.add(tr!("Power"), format!("{watts:.1} W"));
        } else if locked && !pc.list("/sys/class/powercap").is_empty() {
            part.add(tr!("Power"), tr!("needs the password, see System info"));
        }
        part.add(tr!("Processes"), Some(running).filter(|n| *n > 0).map(|n| n.to_string()));
        let load = pc.word("/proc/loadavg");
        let load: Vec<&str> = load.split_whitespace().collect();
        part.add(tr!("Threads of all processes"), load.get(3).and_then(|n| n.split_once('/')).map(|(_, all)| all.to_string()));
        part.add(tr!("Open files"), pc.word("/proc/sys/fs/file-nr").split('\t').next().map(String::from));
        if let [one, five, fifteen, ..] = load[..] {
            part.add(tr!("Average load"), tr!("{one}, {five}, {fifteen} (1, 5, 15 minutes)", one = one, five = five, fifteen = fifteen));
        }
        let up = pc.word("/proc/uptime").split_whitespace().next().and_then(|n| n.parse::<f64>().ok());
        part.add(tr!("Running since start-up"), up.filter(|up| *up > 0.0).map(live::minutes));
        (!part.graphs.is_empty()).then_some(part)
    }

    // ---- graphics ----

    fn look_for_cards(&mut self, pc: &Pc) {
        let is_card = |d: &PathBuf| text(&d.join("class")).starts_with("0x03");
        let here: HashSet<String> = folder(&pc.path("/sys/bus/pci/devices")).iter().filter(|d| is_card(d)).map(|d| name_of(d)).collect();
        if here.len() == self.devices.len() && here.iter().all(|address| self.devices.contains_key(address)) {
            return;
        }
        self.devices.clear();
        if !here.is_empty() {
            let all = hwinfo::pci_devices(pc, &hwinfo::Names::read(pc, "pci.ids"));
            self.devices = all.into_iter().map(|d| (d.address(), d)).filter(|(address, _)| here.contains(address)).collect();
        }
    }

    fn graphics(&mut self, pc: &Pc, running: &mut [Task]) -> Vec<Part> {
        self.look_for_cards(pc);
        let devices = std::mem::take(&mut self.devices);
        let mut nvidia: HashMap<String, Card> = HashMap::new();
        // Also once after the last card went away, to let go of it
        if !self.cards.last.is_empty() || devices.values().any(|d| d.vendor == "10de") {
            nvidia = self.cards.read(pc).into_iter().map(|c| (c.address.clone(), c)).collect();
        }
        let (now, me) = (pc.steady(), pc.uid);
        let suspended = |d: &Pci| text(&d.path.join("power/runtime_status")) == "suspended";
        let asleep: HashSet<String> = devices.iter().filter(|(_, d)| suspended(d)).map(|(address, _)| address.clone()).collect();
        self.shown.retain(|address, _| devices.contains_key(address) && !asleep.contains(address));
        let resting = |(address, (until, _)): &(&String, &(f64, Part))| nvidia.get(*address).map_or(now < *until, |card| card.rests);
        let rests: HashSet<String> = self.shown.iter().filter(resting).map(|(address, _)| address.clone()).collect();

        let mut uses = BTreeMap::new();
        if devices.values().any(|d| matches!(d.driver().as_str(), "amdgpu" | "i915" | "xe" | "msm" | "radeon")) {
            // The kernel shows the use of these only to the owner of a program, and to root
            let pids: Vec<i32> = running.iter().filter(|t| me == 0 || t.uid == Some(me)).map(|t| t.pid).collect();
            uses = self.clients.read(pc, &pids, &asleep.union(&rests).cloned().collect());
        }
        share_out(running, me, &nvidia, &uses);

        let mut parts = vec![];
        for (n, (address, device)) in devices.iter().enumerate() {
            let title = if devices.len() > 1 { format!("GPU {}", n + 1) } else { "GPU".into() };
            let left_alone = |part: &Part| Part { title: title.clone(), ..part.clone() };
            if let Some((_, part)) = self.shown.get(address).filter(|_| rests.contains(address)) {
                parts.push(left_alone(part));
                continue;
            }
            let card = nvidia.get(address);
            let mut part = Part::new(Kind::Gpu, address, title.clone(), card.map_or(device.short_name(), |c| &c.name));
            part.real = !MADE_UP.contains(&device.vendor.as_str());
            let driver = device.driver();
            let mut busy = None;
            if asleep.contains(address) {
                part.graphs.push(Load { more: tr!("turned off to save power"), ..Load::new(tr!("Utilization"), 0.0, tr!("asleep")) });
                part.add(tr!("State"), tr!("Turned off to save power. It isn't asked, because that would wake it up."));
            } else if let Some(card) = card {
                busy = card.busy.map(f64::from);
                show_nvidia(&mut part, card);
            } else {
                busy = self.other_card(pc, &mut part, device, &driver, uses.get(address).unwrap_or(&Use::default()));
            }
            let version = if driver.is_empty() { String::new() } else { text(&pc.path("/sys/module").join(&driver).join("version")) };
            part.add(tr!("Driver"), joined([driver, version], " "));
            if !asleep.contains(address) {
                let (link, most) = hwinfo::pcie(&device.path); // asking for its link would turn it on
                let differ = !link.is_empty() && !most.is_empty() && link != most;
                part.add(tr!("PCIe link"), if differ { tr!("{now}, at most {most}", now = link, most = most) } else { link });
            }
            part.add(tr!("PCI address"), address.clone());

            // Just after such a rest there is nothing to compare with yet
            let before = self.shown.get(address).filter(|(until, _)| busy.is_none() && now < until + STALE);
            if let Some((_, before)) = before.filter(|_| !asleep.contains(address)) {
                parts.push(left_alone(before));
                continue;
            }
            if busy.is_some_and(|busy| percent(busy) == "0%") && hwinfo::may_turn_off(&device.path) {
                let mut rest = part.clone();
                let why = tr!("Idle. It is asked only every 30 seconds, so that it can turn itself off.");
                rest.figures.insert(0, (tr!("State"), why));
                self.shown.insert(address.clone(), (now + nvml::REST, rest));
            } else {
                self.shown.remove(address);
            }
            parts.push(part);
        }
        self.devices = devices;
        parts
    }

    /// AMD, Intel and the free driver for NVIDIA. Says how busy the card is.
    fn other_card(&mut self, pc: &Pc, part: &mut Part, device: &Pci, driver: &str, uses: &Use) -> Option<f64> {
        let (d, address) = (&device.path, device.address());
        let is_card = |c: &PathBuf| name_of(c).strip_prefix("card").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        let is_this = |c: &PathBuf| is_card(c) && c.join("device").canonicalize().is_ok_and(|real| name_of(&real) == address);
        let card = folder(&pc.path("/sys/class/drm")).into_iter().find(is_this).unwrap_or_else(|| d.join("none"));
        let chip = folder(&d.join("hwmon")).into_iter().next().unwrap_or_else(|| d.join("none"));
        let xe = d.join("tile0/gt0");

        let mut busy = first(&[d.join("gpu_busy_percent")], 1.0);
        let idle = [card.join("gt/gt0/rc6_residency_ms"), card.join("power/rc6_residency_ms"), xe.join("gtidle/idle_residency_ms")];
        let asleep = first(&idle, 1.0).and_then(|ms| self.rate(pc, &format!("{address} asleep"), ms));
        let awake = asleep.map(|ms| (100.0 - ms / 10.0).max(0.0));
        let (mut video, mut own) = (Video::Unknown, false);
        let others_hidden = pc.uid != 0 && !uses.engines.is_empty();
        if !uses.engines.is_empty() {
            own = busy.is_none() && others_hidden;
            busy = busy.or(Some(uses.most(false)));
            if driver == "amdgpu" && uses.engines.contains_key("dec") {
                self.two_units.insert(address.clone());
            }
            // Newer ones have one unit for both, which is called "enc" while a film plays, too
            video = if self.two_units.contains(&address) {
                let sum = |writes: bool| {
                    let fits = |name: &str| drm::is_video(name) && name.contains("enc") == writes;
                    uses.engines.iter().filter(|(name, _)| fits(name)).map(|(_, share)| share).sum::<f64>().min(100.0)
                };
                Video::Each(Some(sum(true)), Some(sum(false)))
            } else {
                Video::Whole(uses.most(true))
            };
        } else if busy.is_none() && uses.programs.is_empty() {
            busy = awake;
        }
        let clocks = [card.join("gt_act_freq_mhz"), card.join("gt_cur_freq_mhz"), xe.join("freq0/act_freq"), xe.join("freq0/cur_freq")];
        let most = first(&[card.join("gt_max_freq_mhz"), xe.join("freq0/max_freq")], 1.0).filter(|n| *n > 0.0);
        let mut power = first(&[chip.join("power1_average"), chip.join("power1_input")], 1e6);
        if power.is_none() {
            let joules = first(&[chip.join("energy1_input")], 1e6);
            power = joules.and_then(|joules| self.rate(pc, &format!("{address} energy"), joules));
        }
        let bytes = |file: &str| number_u64(&d.join(file));
        Reading {
            busy,
            memory: (bytes("mem_info_vram_used"), bytes("mem_info_vram_total")),
            shared: (bytes("mem_info_gtt_used"), bytes("mem_info_gtt_total")),
            video,
            clock: (first(&[chip.join("freq1_input")], 1e6).or_else(|| first(&clocks, 1.0)), most.or_else(|| highest_step(&d.join("pp_dpm_sclk")))),
            memory_clock: (first(&[chip.join("freq2_input")], 1e6), highest_step(&d.join("pp_dpm_mclk"))),
            heat: hwinfo::heat(&chip),
            power: (power, first(&[chip.join("power1_cap"), chip.join("power1_max")], 1e6)),
            own,
            own_video: others_hidden,
        }
        .show(part);
        let of_programs = uses.programs.values().fold(0u64, |sum, (_, memory)| sum.saturating_add(*memory));
        part.add(tr!("Memory of your programs"), (matches!(driver, "i915" | "xe") && of_programs > 0).then(|| human(of_programs)));
        part.add(tr!("Time awake"), awake.map(percent));
        let step = number(&chip.join("pwm1")).map(|step| format!(", {}", percent(step as f64 / 2.55))).unwrap_or_default();
        part.add(tr!("Fan"), number(&chip.join("fan1_input")).map(|turns| format!("{} RPM{step}", thousands(turns.into()))));
        busy
    }

    // ---- drives and network ----

    fn disks(&mut self, pc: &Pc, chosen: &str) -> Vec<Part> {
        let mut parts = vec![];
        for (name, model) in hwinfo::drive_names(pc) {
            let place = pc.path("/sys/block").join(&name);
            let stat = text(&place.join("stat"));
            let t: Vec<f64> = stat.split_whitespace().map_while(|n| n.parse().ok()).collect();
            if t.len() < 10 {
                continue;
            }
            let mut part = Part::new(Kind::Disk, &name, tr!("Disk"), model);
            let (read, written) = (t[2] * 512.0, t[6] * 512.0);
            let reading = self.rate(pc, &format!("{name} read"), read / MB).unwrap_or(0.0);
            let writing = self.rate(pc, &format!("{name} written"), written / MB).unwrap_or(0.0);
            let active = (self.rate(pc, &format!("{name} active"), t[9]).unwrap_or(0.0) / 10.0).min(100.0);
            let done = self.change(pc, format!("{name} done"), t[0] + t[4], None);
            let waited: f64 = [3, 7].iter().map(|n| self.change(pc, format!("{name} waited {n}"), t[*n], Some(WAITED_MOST))).sum();
            part.graphs.push(Load::share(tr!("Active time"), active));
            part.graphs.push(flow(tr!("Speed"), reading, writing, (tr!("read {}"), tr!("write {}"))));
            part.add(tr!("Active time"), percent(active));
            part.add(tr!("Average response"), if done > 0.0 { format!("{:.1} ms", waited / done) } else { tr!("nothing to do") });
            part.add(tr!("Reading"), format!("{} MB/s", pace(reading)));
            part.add(tr!("Writing"), format!("{} MB/s", pace(writing)));
            part.add(tr!("Read since start-up"), human(read));
            part.add(tr!("Written since start-up"), human(written));
            // A hard disk that is asked all the time never rests
            let may_ask = part.key == chosen && text(&place.join("queue/rotational")) == "0";
            if let Some(heat) = may_ask.then(|| drive_heat(pc, &place)).flatten() {
                part.graphs.push(Load::new(tr!("Temperature"), heat, degrees(heat)));
                part.add(tr!("Temperature"), degrees(heat));
            }
            parts.push(part);
        }
        parts
    }

    fn network(&mut self, pc: &Pc) -> Vec<Part> {
        let mut parts = vec![];
        for n in folder(&pc.path("/sys/class/net")) {
            let (name, real) = (name_of(&n), n.join("device").exists());
            let running = || matches!(text(&n.join("operstate")).as_str(), "up" | "unknown");
            if name == "lo" || name.starts_with("veth") || name.starts_with("vnet") || !real && !running() {
                continue;
            }
            let wifi = n.join("wireless").exists() || n.join("phy80211").exists();
            let kind = if wifi {
                " (Wi-Fi)".into()
            } else if real {
                String::new()
            } else {
                format!(" ({})", tr!("virtual"))
            };
            let mut part = Part::new(Kind::Network, &name, tr!("Network"), format!("{name}{kind}"));
            part.real = real;
            let count = |way: &str| number_u64(&n.join(format!("statistics/{way}_bytes")));
            let (came, went) = (count("rx"), count("tx"));
            let mut speed = |way: &str, total: Option<u64>| {
                let key = format!("{name} {way}");
                // no answer isn't a 0: with the next one, everything since the start would have come at once
                let now = match total {
                    Some(total) => self.rate(pc, &key, total as f64 / MB),
                    None => self.rates.get(&key).copied(),
                };
                now.unwrap_or(0.0)
            };
            let (receiving, sending) = (speed("in", came), speed("out", went));
            part.graphs.push(flow(tr!("Speed"), receiving, sending, (tr!("in {}"), tr!("out {}"))));
            part.add(tr!("Receiving"), format!("{} MB/s", pace(receiving)));
            part.add(tr!("Sending"), format!("{} MB/s", pace(sending)));
            part.add(tr!("Received since start-up"), came.map(human));
            part.add(tr!("Sent since start-up"), went.map(human));
            parts.push(part);
        }
        parts.sort_by_key(|p| !p.real);
        parts
    }

    // ---- fans ----

    fn fans(&mut self, pc: &Pc) -> Option<Part> {
        let mut part = Part::new(Kind::Fans, "", tr!("Fans"), "");
        for h in folder(&pc.path("/sys/class/hwmon")) {
            let graphics = GRAPHICS_CHIPS.contains(&text(&h.join("name")).as_str());
            let off = || !matches!(text(&h.join("device/power/runtime_status")).as_str(), "active" | "unsupported" | "");
            if graphics && (hwinfo::may_turn_off(&h.join("device")) || off()) {
                continue; // its own page has the fan, and asks less often
            }
            for f in folder(&h) {
                let file = name_of(&f);
                let Some(n) = file.strip_prefix("fan").and_then(|rest| rest.strip_suffix("_input")) else { continue };
                let Some(turns) = number(&f).and_then(|n| u32::try_from(n).ok()) else { continue };
                if turns > 0 {
                    self.turned.insert(f.clone());
                } else if !graphics && !self.turned.contains(&f) {
                    continue; // nothing is connected there
                }
                let label = Some(text(&h.join(format!("fan{n}_label")))).filter(|t| !t.is_empty());
                let name = label.unwrap_or_else(|| if graphics { tr!("Graphics card") } else { tr!("Fan {n}", n = n) });
                let step = number(&h.join(format!("pwm{n}"))).map(|step| step as f64 / 2.55);
                self.fan(&mut part, f, name, Some(turns), step);
            }
        }
        for card in std::mem::take(&mut self.cards.last) {
            for (n, (share, turns)) in card.fans.iter().enumerate() {
                let which = if card.fans.len() > 1 { format!(" {}", n + 1) } else { String::new() };
                let place = Path::new(&card.address).join(n.to_string());
                self.fan(&mut part, place, format!("{}{which}", tr!("Graphics card")), *turns, Some(f64::from(*share)));
            }
            self.cards.last.push(card);
        }
        (!part.graphs.is_empty()).then_some(part)
    }

    fn fan(&mut self, part: &mut Part, place: PathBuf, name: String, turns: Option<u32>, share: Option<f64>) {
        let name = match self.fan_names.get(&place) {
            Some((own, given)) if *own == name => given.clone(),
            _ => {
                let taken = |name: &String| self.fan_names.iter().any(|(other, (_, given))| *other != place && given == name);
                let others = (2..).map(|n| format!("{name} ({n})"));
                let given = [name.clone()].into_iter().chain(others).find(|name| !taken(name)).unwrap_or_default();
                self.fan_names.insert(place, (name, given.clone()));
                given
            }
        };
        let Some(turns) = turns else {
            let share = share.unwrap_or(0.0);
            part.graphs.push(Load::share(name.clone(), share));
            part.add(name, percent(share));
            return;
        };
        let most = self.most.entry(name.clone()).or_default();
        *most = turns.max(*most);
        let words = format!("{} RPM", thousands(turns.into()));
        let share = share.map(percent).unwrap_or_default();
        part.add(name.clone(), joined([words.as_str(), &share], ", "));
        part.graphs.push(Load { more: share, full: f64::from(*most).max(1.0), ..Load::new(name, turns.into(), words) });
    }
}

/// Tells every program how much of the graphics cards it uses.
fn share_out(running: &mut [Task], me: u32, nvidia: &HashMap<String, Card>, uses: &BTreeMap<String, Use>) {
    let of_nvidia = nvidia.values().flat_map(|c| &c.programs).map(|(pid, (busy, memory))| (*pid, Some(f64::from(*busy)), *memory));
    let of_others = uses.values().flat_map(|u| &u.programs).map(|(pid, (busy, memory))| (*pid, *busy, *memory));
    let mut programs: HashMap<i32, (Option<f64>, u64)> = HashMap::new();
    for (pid, busy, memory) in of_nvidia.chain(of_others) {
        let entry = programs.entry(pid).or_default();
        entry.0 = [entry.0, busy].into_iter().flatten().reduce(f64::max);
        entry.1 = entry.1.saturating_add(memory);
    }
    for t in running {
        // NVIDIA's driver knows all programs. The kernel shows the use of other cards only to the owner of the program
        let known = (!nvidia.is_empty() || !uses.is_empty()) && (uses.is_empty() || me == 0 || t.uid == Some(me));
        (t.gpu, t.video) = programs.get(&t.pid).copied().unwrap_or((known.then_some(0.0), 0));
    }
}

fn show_nvidia(part: &mut Part, c: &Card) {
    let real = |n: Option<u32>| n.map(f64::from);
    Reading {
        busy: real(c.busy),
        memory: (c.used, c.total),
        shared: (None, None),
        video: Video::Each(real(c.encode), real(c.decode)),
        clock: (real(c.clock), real(c.clock_most)),
        memory_clock: (real(c.memory_clock), real(c.memory_clock_most)),
        heat: real(c.heat),
        power: (c.power, c.power_limit),
        own: false,
        own_video: false,
    }
    .show(part);
    part.add(tr!("Memory controller"), real(c.memory_busy).map(percent));
    for (n, (share, turns)) in c.fans.iter().enumerate() {
        let name = if c.fans.len() > 1 { tr!("Fan {n}", n = n + 1) } else { tr!("Fan") };
        let turns = turns.map(|turns| format!("{} RPM", thousands(turns.into()))).unwrap_or_default();
        part.add(name, joined([format!("{share}%"), turns], ", "));
    }
}

fn memory(pc: &Pc) -> Option<Part> {
    let m = hwinfo::meminfo(pc);
    let get = |name: &str| m.get(name).copied().unwrap_or(0);
    let whole = Some(get("MemTotal")).filter(|n| *n > 0)?;
    let share = |used: u64, whole: u64| 100.0 * used as f64 / whole as f64;
    let mut part = Part::new(Kind::Memory, "", tr!("Memory"), human(whole));
    let free = get("MemFree");
    let available = m.get("MemAvailable").copied().unwrap_or(free);
    let (used, waiting) = (whole.saturating_sub(available), get("Dirty") + get("Writeback"));
    let behind = m.get("Committed_AS").map(|n| Behind {
        amount: share(*n, whole),
        words: tr!("allocated {size}", size = human(*n)),
        about: tr!(
            "The faint part is allocated memory: what programs have reserved, whether they use it or not. It can be more than the PC has. Then it reaches the top."
        ),
    });
    part.graphs.push(Load { more: size_of(used, whole), behind, ..Load::share(tr!("Utilization"), share(used, whole)) });
    part.add(tr!("In use"), human(used));
    part.add(tr!("Available"), human(available));
    part.add(tr!("Cached files"), human(get("Cached") + get("Buffers") + get("SReclaimable")));
    part.add(tr!("Waits to be written to disk"), human(waiting));
    part.add(tr!("Allocated"), m.get("Committed_AS").map(|n| format!("{} ({})", human(*n), percent(share(*n, whole)))));
    let cached = available.saturating_sub(free).saturating_sub(waiting);
    let rest = whole.saturating_sub(used).saturating_sub(waiting).saturating_sub(cached);
    part.shares = vec![(tr!("In use"), used), (tr!("Changed"), waiting), (tr!("Cached"), cached), (tr!("Free"), rest)];
    Some(part)
}

/// Where the memory goes when there isn't enough of it: how much of that place is in use, and how much there is.
fn swap(pc: &Pc) -> Option<Part> {
    let m = hwinfo::meminfo(pc);
    let get = |name: &str| m.get(name).copied().unwrap_or(0);
    let whole = *m.get("SwapTotal")?;
    if whole == 0 {
        let mut part = Part::new(Kind::Swap, "", tr!("Swap"), tr!("none"));
        part.graphs.push(Load { full: 0.0, instead: tr!("This PC has no swap space."), ..Load::new(tr!("In use"), 0.0, String::new()) });
        return Some(part);
    }
    let used = whole.saturating_sub(get("SwapFree"));
    let share = percent(100.0 * used as f64 / whole as f64);
    let mut part = Part::new(Kind::Swap, "", tr!("Swap"), human(whole));
    let behind = Behind {
        amount: whole as f64,
        words: tr!("allocated {size}", size = human(whole)),
        about: tr!("The faint part is allocated swap space: all that is set up for it. It changes when swap space is turned on or off."),
    };
    let more = tr!("used {size}", size = human(used));
    part.graphs.push(Load { more, full: 0.0, behind: Some(behind), ..Load::new(tr!("In use"), used as f64, share.clone()) });
    part.add(tr!("In use"), format!("{} ({share})", human(used)));
    part.add(tr!("Free"), human(whole - used));
    part.add(tr!("Allocated"), human(whole));
    let (mut held, mut taken) = (get("Zswapped"), get("Zswap"));
    for place in swap_places(pc) {
        let size = size_of(place.used, place.size);
        let zram = place.zram();
        let words = match zram {
            Some(_) => tr!("{size}, in the memory, but compressed", size = size),
            None if place.file => tr!("{size}, in a file", size = size),
            None => tr!("{size}, on a drive", size = size),
        };
        part.add(place.path.to_string_lossy().into_owned(), words);
        let stat = zram.map(|name| text(&pc.path("/sys/block").join(name).join("mm_stat"))).unwrap_or_default();
        let stat: Vec<u64> = stat.split_whitespace().map_while(|n| n.parse().ok()).collect();
        if let [original, _, used, ..] = stat[..] {
            (held, taken) = (held.saturating_add(original), taken.saturating_add(used));
        }
    }
    if held > 0 {
        part.add(tr!("Compressed"), tr!("{size} in {size2}", size = human(held), size2 = human(taken)));
        part.add(tr!("Saved by that"), human(held.saturating_sub(taken)));
    }
    Some(part)
}

/// place: its folder in /sys/block.
fn drive_heat(pc: &Pc, place: &Path) -> Option<f64> {
    let device = place.join("device").canonicalize().ok()?;
    let fits = |h: &PathBuf| {
        matches!(text(&h.join("name")).as_str(), "nvme" | "drivetemp") && h.join("device").canonicalize().is_ok_and(|real| real == device)
    };
    folder(&pc.path("/sys/class/hwmon")).iter().filter(|h| fits(h)).find_map(|h| hwinfo::heat(h))
}

/// One battery, of this PC or of something wireless.
fn battery(p: &Path) -> Part {
    let says = |file: &str| text(&p.join(file));
    let micro = |file: &str| number(&p.join(file)).map(|n| n as f64 / 1e6);
    let of_device = says("scope") == "Device" || name_of(p).starts_with("hid-");
    let mut name = joined([says("manufacturer"), says("model_name")], " ");
    if name.is_empty() {
        name = name_of(p);
    }
    let mut part = Part::new(Kind::Battery, &name_of(p), tr!("Battery"), name);
    part.real = !of_device;
    let state = says("status");
    let (charging, discharging) = (state == "Charging", state == "Discharging");
    let charge = number(&p.join("capacity")).map(|n| n as f64);
    let volts = micro("voltage_now").filter(|v| *v > 0.0);
    // In Wh. Some count in Ah, which needs the voltage
    let energy = |kind: &str| micro(&format!("energy_{kind}")).or_else(|| Some(micro(&format!("charge_{kind}"))? * volts?));
    let (now, full, design) = (energy("now"), energy("full"), energy("full_design"));
    let power = micro("power_now").or_else(|| Some(micro("current_now")? * volts?)).map(f64::abs);
    match charge {
        Some(charge) => part.graphs.push(Load { more: said(&state), ..Load::share(tr!("Charge"), charge) }),
        None => part.add(tr!("Charge"), said(&says("capacity_level"))),
    }
    part.add(tr!("State"), said(&state));
    part.add(tr!("Charge"), charge.map(percent));
    if let Some(power) = power.filter(|_| !of_device) {
        part.graphs.push(Load { full: 0.0, ..Load::new(tr!("Power"), power, format!("{power:.1} W")) });
        part.add(if charging { tr!("Power going in") } else { tr!("Power going out") }, format!("{power:.1} W"));
        let room = if discharging { now } else { full.zip(now).filter(|_| charging).map(|(full, now)| full - now) };
        let hours = room.filter(|_| power > 0.1).map(|room| room / power).filter(|hours| *hours > 0.0 && *hours < 100.0);
        part.add(if charging { tr!("Time until full") } else { tr!("Time left") }, hours.map(|hours| live::minutes(hours * 3600.0)));
    }
    part.add(tr!("Voltage"), volts.map(|v| format!("{v:.2} V")));
    let watt_hours = |n: f64| format!("{n:.1} Wh");
    part.add(tr!("Energy now"), now.map(watt_hours));
    part.add(tr!("Energy when full"), full.map(watt_hours));
    let left =
        full.zip(design).filter(|(full, design)| *full > 0.0 && *design > 0.0).map(|(full, design)| percent((100.0 * full / design).min(100.0)));
    let left = left.map(|n| tr!(", so {n} are left", n = n)).unwrap_or_default();
    part.add(tr!("Energy when new"), design.map(|n| format!("{}{left}", watt_hours(n))));
    part.add(tr!("Charge cycles"), number(&p.join("cycle_count")).filter(|n| *n > 0).map(|n| n.to_string()));
    part.add(tr!("Chemistry"), says("technology").replace("Unknown", ""));
    if let Some(stop) = number(&p.join("charge_control_end_threshold")).filter(|stop| *stop < 100) {
        let start = number(&p.join("charge_control_start_threshold")).unwrap_or(0);
        part.add(tr!("Charges between"), tr!("{one} and {two}", one = percent(start as f64), two = percent(stop as f64)));
    }
    part
}

/// The batteries of this PC first, and then those of a mouse or a headset.
pub fn batteries(pc: &Pc) -> Vec<Part> {
    let there = folder(&pc.path("/sys/class/power_supply")).into_iter().filter(|p| text(&p.join("type")) == "Battery");
    let mut parts: Vec<Part> = there.map(|p| battery(&p)).filter(|part| !part.graphs.is_empty() || !part.figures.is_empty()).collect();
    if parts.iter().filter(|p| p.real).count() > 1 {
        for (n, part) in parts.iter_mut().filter(|p| p.real).enumerate() {
            part.title = format!("{} {}", tr!("Battery"), n + 1);
        }
    }
    parts.sort_by_key(|p| !p.real);
    parts
}

// ---------- the first look ------------------------------------------------------------------

/// One graph of the first look, and the part that it leads to.
#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    pub key: String,
    pub load: Load,
    /// What its graph belongs to, also when another disk is the busiest one now.
    pub line: String,
}

pub fn tiles(parts: &[Part]) -> Vec<Tile> {
    let mut out: Vec<Tile> = vec![];
    for part in parts {
        match part.kind {
            Kind::Cpu | Kind::Memory | Kind::Gpu | Kind::Swap | Kind::Battery => {
                let Some(first) = part.graphs.first().filter(|_| part.real) else { continue };
                let more = if first.more.is_empty() { &part.note } else { &first.more };
                let load = Load::new(part.title.clone(), first.amount, first.words.clone());
                let load = Load { more: more.clone(), full: first.full, behind: first.behind.clone(), instead: first.instead.clone(), ..load };
                out.push(Tile { key: part.key.clone(), load, line: part.key.clone() });
            }
            Kind::Disk | Kind::Network if !out.iter().any(|t| t.line == part.kind.word()) => {
                // All of a kind together, and the busiest one opens
                let speed = |p: &Part| p.graphs.iter().find(|g| g.legend.is_some()).map_or((0.0, 0.0), |g| (g.amount - g.second, g.second));
                let all: Vec<(&Part, (f64, f64))> = parts.iter().filter(|p| p.kind == part.kind && p.real).map(|p| (p, speed(p))).collect();
                let busier = |a: &(&Part, (f64, f64)), b: &(&Part, (f64, f64))| (a.1.0 + a.1.1).total_cmp(&(b.1.0 + b.1.1));
                let Some((busiest, _)) = all.iter().rev().max_by(|a, b| busier(a, b)) else { continue };
                let words = if part.kind == Kind::Disk { (tr!("read {}"), tr!("write {}")) } else { (tr!("in {}"), tr!("out {}")) };
                let (one, two) = all.iter().fold((0.0, 0.0), |sum, (_, speed)| (sum.0 + speed.0, sum.1 + speed.1));
                out.push(Tile { key: busiest.key.clone(), load: flow(part.title.clone(), one, two, words), line: part.kind.word().into() });
            }
            _ => {}
        }
    }
    out
}

// ---------- what doesn't change, or only slowly --------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    pub rows: Vec<(String, String)>,
    pub graphs: Vec<Load>,
}

/// Facts about a part. They take programs that need a second, so they are only looked up when somebody opens the part.
#[derive(Default)]
pub struct Library {
    drawing: Option<Page>,
}

/// The rows of a page that have one of these names, in the user's language.
fn some_rows(page: &Page, wanted: impl Fn(&str) -> bool) -> Vec<(String, String)> {
    let rows = page.sections.iter().flat_map(|s| &s.rows).filter(|r| !r.name.is_empty() && wanted(&r.name));
    rows.map(|r| (said(&r.name), said(&r.value))).collect()
}

impl Library {
    pub fn about(&mut self, pc: &Pc, key: &str) -> Facts {
        let (kind, name) = key.split_once(' ').unwrap_or((key, ""));
        let mut graphs = vec![];
        let mut rows = match Kind::of(kind) {
            Some(Kind::Cpu) => about_processor(pc),
            Some(Kind::Memory) => about_memory(pc),
            Some(Kind::Gpu) => self.about_graphics(pc),
            Some(Kind::Disk) => about_disk(pc, name),
            Some(Kind::Network) => about_network(pc, name),
            Some(Kind::Swap) => vec![(tr!("Swappiness"), pc.word("/proc/sys/vm/swappiness"))],
            Some(Kind::Battery) => {
                let week = history(pc, name, 60);
                let past = Some(week.iter().copied().map(Some).collect());
                graphs.extend(week.last().map(|last| Load { past, ..Load::share(tr!("The last 7 days"), *last) }));
                vec![(tr!("Serial number"), text(&pc.path("/sys/class/power_supply").join(name).join("serial_number")))]
            }
            Some(Kind::Fans) | None => vec![],
        };
        rows.retain(|(_, value)| !value.is_empty() && *value != said(hwinfo::NONE));
        Facts { rows, graphs }
    }

    fn about_graphics(&mut self, pc: &Pc) -> Vec<(String, String)> {
        if hwinfo::has_sleeping_card(pc) {
            return vec![("OpenGL, Vulkan".into(), tr!("not asked while a graphics card is turned off, because that would wake it up"))];
        }
        let page = self.drawing.get_or_insert_with(|| hwinfo::drawing_page(pc));
        let mut rows = vec![];
        for s in &page.sections {
            let names = if s.title == "OpenGL" { ["OpenGL", "Core profile version"] } else { ["Version", "Vulkan"] };
            rows.extend(s.rows.iter().filter(|r| names.contains(&r.name.as_str())).map(|r| (s.title.clone(), said(&r.value))));
        }
        rows
    }
}

fn about_processor(pc: &Pc) -> Vec<(String, String)> {
    const WANTED: [&str; 14] = [
        "Base",
        "Highest (boost)",
        "Sockets",
        "Cores",
        "Threads",
        "L1 data",
        "L1 instructions",
        "L1",
        "L2",
        "L3",
        "Clock driver",
        "Governor",
        "Energy preference",
        "Power profile",
    ];
    let mut rows = hwinfo::cpu_pages(pc).first().map(|page| some_rows(page, |name| WANTED.contains(&name))).unwrap_or_default();
    let info = hwinfo::cpu_info(pc).0;
    let able = info.get("flags").is_some_and(|flags| flags.split_whitespace().any(|flag| matches!(flag, "svm" | "vmx")));
    let inside = pc.run_for(5.0, ["systemd-detect-virt", "--vm"]).1;
    let (arm, on) = (info.contains_key("Features"), pc.exists("/dev/kvm"));
    let machines = match () {
        _ if !matches!(inside.as_str(), "" | "none") => tr!("this PC is one itself ({name})", name = inside),
        _ if (able || arm) && on => tr!("supported and turned on"),
        _ if arm => String::new(), // nothing says why it isn't there
        _ if able => tr!("supported, but turned off in the BIOS or not loaded"),
        // some BIOSes hide it altogether when it is turned off there
        _ => tr!("not reported: the processor can't do it, or the BIOS has it turned off"),
    };
    rows.extend(Some((tr!("Virtual machines"), machines)).filter(|(_, machines)| !machines.is_empty()));
    rows
}

fn about_memory(pc: &Pc) -> Vec<(String, String)> {
    let slots = hwinfo::memory_slots(None, &hwinfo::udev_memory(pc));
    let used: Vec<&hwinfo::Slot> = slots.iter().filter(|s| hwinfo::filled(s)).collect();
    let every = |name: &str| {
        let mut found: Vec<&str> = vec![];
        for value in used.iter().filter_map(|s| s.get(name)) {
            if !found.contains(&value.as_str()) {
                found.push(value);
            }
        }
        found.join(", ")
    };
    let speed = Some(every("Configured Memory Speed")).filter(|s| !s.is_empty()).unwrap_or_else(|| every("Speed"));
    let filled = if used.is_empty() { String::new() } else { tr!("{n} of {all}", n = used.len(), all = slots.len()) };
    vec![(tr!("Type"), every("Type")), (tr!("Speed"), speed), (tr!("Slots in use"), filled), (tr!("Form factor"), every("Form Factor"))]
}

fn about_disk(pc: &Pc, name: &str) -> Vec<(String, String)> {
    let device = format!("/dev/{name}");
    let Some(page) = hwinfo::drive_pages(pc, None).into_iter().find(|p| p.value(None, "Device") == Some(&device)) else { return vec![] };
    let wanted = ["Size", "Kind", "Firmware", "Serial number", "Device", "Removable", "Holds the system", "PCIe link now", "PCIe link at most"];
    let first = Page { sections: page.sections.iter().take(1).cloned().collect(), ..page.clone() };
    let mut rows = some_rows(&first, |name| wanted.contains(&name));
    let place = pc.path("/sys/block").join(name);
    let wide = [place.join("wwid"), place.join("device/wwid")].iter().map(|f| text(f)).find(|t| !t.is_empty());
    rows.push((tr!("World wide name"), wide.unwrap_or_default()));
    let parts = page.sections.iter().filter(|s| s.title == "Partitions").flat_map(|s| &s.rows);
    let parts = parts.filter(|r| !r.name.ends_with(" UUID") && !r.name.ends_with(" label"));
    rows.extend(parts.map(|r| (r.name.clone(), r.value.clone())));
    rows
}

fn about_network(pc: &Pc, name: &str) -> Vec<(String, String)> {
    let pci = hwinfo::pci_devices(pc, &hwinfo::Names::read(pc, "pci.ids"));
    let page = hwinfo::network_pages(pc, &pci).into_iter().find(|p| p.title.split(' ').next() == Some(name));
    // These two are among the figures already, and newer
    let wanted = |name: &str| !matches!(name, "Received since start-up" | "Sent since start-up");
    page.map(|page| some_rows(&page, wanted)).unwrap_or_default()
}

/// The charge over the last week, as far as UPower wrote it down. Times without a note keep the charge from before.
pub fn history(pc: &Pc, battery: &str, points: u32) -> Vec<f64> {
    const WEEK: f64 = 7.0 * 86400.0;
    let name = battery.replace(|c: char| !c.is_ascii_alphanumeric(), "_");
    let object = format!("/org/freedesktop/UPower/devices/battery_{name}");
    let ask = ["busctl", "--system", "--json=short", "call", "org.freedesktop.UPower", &object, "org.freedesktop.UPower.Device", "GetHistory"];
    let (code, raw) = pc.run_for(10.0, ask.into_iter().chain(["suu", "charge", "604800", "500"]));
    let said: Value = serde_json::from_str(&raw).unwrap_or_default();
    let note = |note: &Value| Some((note[0].as_f64()?, note[1].as_f64()?));
    let mut notes: Vec<(f64, f64)> = said["data"][0].as_array().into_iter().flatten().filter_map(note).filter(|(_, charge)| *charge > 0.0).collect();
    if code != 0 {
        return vec![];
    }
    notes.sort_by(|a, b| a.0.total_cmp(&b.0));
    let end = pc.now();
    let known = |n: u32| {
        let until = end - f64::from(points - 1 - n) * WEEK / f64::from(points);
        notes.iter().take_while(|(when, _)| *when <= until).last().map(|(_, charge)| *charge)
    };
    (0..points).filter_map(known).collect()
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;
    use crate::hwinfo::fake::{self, Made};
    use crate::pc::Clock;

    const GB: u64 = 1 << 30;
    const AMD: &str = "0000:0a:00.0";
    const NVIDIA: &str = "0000:0b:00.0";
    const INTEL: &str = "0000:00:02.0";
    const XE: &str = "0000:03:00.0";

    /// A made-up PC, a clock that the test moves, and somebody who looks every two seconds.
    struct Bench {
        made: Made,
        pc: Pc,
        clock: Clock,
        meter: Meter,
    }

    impl std::ops::Deref for Bench {
        type Target = Made;
        fn deref(&self) -> &Made {
            &self.made
        }
    }

    impl Bench {
        fn new(made: Made) -> Bench {
            let clock = Clock::default();
            clock.forward(1000.0);
            Bench { pc: made.pc.clone().with_clock(&clock), made, clock, meter: Meter::default() }
        }

        fn empty() -> Bench {
            Bench::new(fake::bare())
        }

        fn whole() -> Bench {
            Bench::new(fake::made())
        }

        fn look(&mut self, running: &mut [Task], chosen: &str, energy: Option<&mut dyn FnMut() -> Vec<String>>) -> Vec<Part> {
            self.clock.forward(2.0);
            self.meter.read(&self.pc, running, chosen, energy)
        }

        fn read(&mut self) -> Vec<Part> {
            self.look(&mut [], "", None)
        }

        fn card(&mut self, address: &str, running: &mut [Task]) -> Part {
            part(&self.look(running, "", None), &format!("gpu {address}")).clone()
        }

        fn remove(&self, path: &str) {
            let path = self.pc.path(path);
            if path.is_dir() && !path.is_symlink() { std::fs::remove_dir_all(path).unwrap() } else { std::fs::remove_file(path).unwrap() }
        }

        /// A graphics card with its driver. Says where it is.
        fn device(&self, address: &str, vendor: &str, product: &str, driver: &str, n: u32) -> String {
            let base = format!("/sys/bus/pci/devices/{address}");
            self.fill(&base, &[("class", "0x030000"), ("vendor", &format!("0x{vendor}")), ("device", &format!("0x{product}"))]);
            self.point(&format!("{base}/driver"), &format!("/sys/drivers/{driver}"));
            for name in [format!("card{n}"), format!("renderD{}", 128 + n)] {
                self.point(&format!("/sys/class/drm/{name}/device"), &base);
            }
            let ids = "1002  Advanced Micro Devices, Inc. [AMD/ATI]\n\t73df  Navi 22 [Radeon RX 6700 XT]\n8086  Intel Corporation\n\t9a49  \
                       TigerLake-LP GT2 [Iris Xe Graphics]\n10de  NVIDIA Corporation\n\t1c82  GP107 [GeForce GTX 1050 Ti]\n";
            self.put("/usr/share/hwdata/pci.ids", ids);
            base
        }

        fn opened(&self, pid: i32, file: u32, text: &str) {
            let place = self.pc.path(format!("/proc/{pid}/fd"));
            std::fs::create_dir_all(&place).unwrap();
            let _ = std::os::unix::fs::symlink("/dev/dri/renderD128", place.join(file.to_string())); // it can be there already
            self.put(&format!("/proc/{pid}/fdinfo/{file}"), text);
        }

        fn amd(&self) -> String {
            let base = self.device(AMD, "1002", "73df", "amdgpu", 0);
            let [used, total, shared, most] = [3 * GB, 12 * GB, GB / 2, 16 * GB].map(|n| n.to_string());
            let memory =
                [("mem_info_vram_used", &*used), ("mem_info_vram_total", &total), ("mem_info_gtt_used", &shared), ("mem_info_gtt_total", &most)];
            self.fill(&base, &memory);
            let clocks = [("pp_dpm_sclk", "0: 500Mhz \n1: 2650Mhz *"), ("pp_dpm_mclk", "0: 96Mhz *\n1: 1000Mhz"), ("gpu_busy_percent", "37")];
            self.fill(&base, &clocks);
            self.fill(&base, &[("power/runtime_status", "active"), ("power/control", "on"), ("current_link_speed", "16.0 GT/s PCIe")]);
            self.fill(&base, &[("current_link_width", "16"), ("max_link_speed", "16.0 GT/s PCIe"), ("max_link_width", "16")]);
            let chip = format!("{base}/hwmon/hwmon3");
            self.fill(
                &chip,
                &[("name", "amdgpu"), ("temp1_input", "54000"), ("temp1_label", "edge"), ("temp2_input", "61000"), ("temp2_label", "junction")],
            );
            self.fill(&chip, &[("power1_average", "88000000"), ("power1_cap", "230000000"), ("freq1_input", "2100000000")]);
            self.fill(&chip, &[("freq2_input", "1000000000"), ("fan1_input", "900"), ("pwm1", "102")]);
            base
        }

        fn intel(&self) {
            self.device(INTEL, "8086", "9a49", "i915", 0);
            let files = [("gt_act_freq_mhz", "650"), ("gt_max_freq_mhz", "1300"), ("power/rc6_residency_ms", "10000")];
            self.fill("/sys/class/drm/card0", &files);
        }
    }

    fn part<'a>(parts: &'a [Part], key: &str) -> &'a Part {
        parts.iter().find(|p| p.key == key).unwrap_or_else(|| panic!("no {key}"))
    }

    /// What its graphs say now.
    fn words(part: &Part) -> Vec<(&str, &str)> {
        part.graphs.iter().map(|g| (g.name.as_str(), g.words.as_str())).collect()
    }

    fn word<'a>(part: &'a Part, name: &str) -> Option<&'a str> {
        part.graphs.iter().find(|g| g.name == name).map(|g| g.words.as_str())
    }

    fn figure<'a>(part: &'a Part, name: &str) -> Option<&'a str> {
        part.figures.iter().find(|(n, _)| n == name).map(|(_, value)| value.as_str())
    }

    fn check(part: &Part, wanted: &[(&str, &str)]) {
        for (name, want) in wanted {
            assert_eq!(figure(part, name), Some(*want), "{name}");
        }
    }

    fn task(pid: i32) -> Task {
        Task { pid, uid: Some(1000), ..Task::default() }
    }

    fn of_amd(client: u32, kib: u32, [gfx, enc, dec]: [u64; 3]) -> String {
        format!(
            "drm-driver:\tamdgpu\ndrm-client-id:\t{client}\ndrm-pdev:\t{AMD}\ndrm-memory-vram:\t{kib} KiB\ndrm-memory-gtt: \t99 KiB\n\
             drm-engine-gfx:\t{gfx} ns\ndrm-engine-enc_1:\t{enc} ns\ndrm-engine-dec:\t{dec} ns"
        )
    }

    fn of_intel(mib: u32, render: u64, video: u64) -> String {
        format!(
            "drm-driver:\ti915\ndrm-client-id:\t1\ndrm-pdev:\t{INTEL}\ndrm-resident-system0:\t{mib} MiB\ndrm-engine-render:\t{render} ns\n\
             drm-engine-video:\t{video} ns\ndrm-engine-capacity-video:\t2"
        )
    }

    // ---- graphics ----

    #[test]
    fn amd() {
        let mut bench = Bench::empty();
        bench.amd();
        bench.opened(50, 7, &of_amd(1, 204800, [0; 3]));
        bench.opened(50, 9, &of_amd(1, 204800, [0; 3])); // the same one again
        bench.opened(60, 4, &of_amd(2, 1024, [0; 3]));
        let mut running = [task(50), task(60), task(70)];
        bench.card(AMD, &mut running);
        for file in [7, 9] {
            bench.opened(50, file, &of_amd(1, 204800, [600_000_000, 200_000_000, 100_000_000]));
        }
        let part = bench.card(AMD, &mut running);
        assert_eq!((part.title.as_str(), part.name.as_str(), part.label().as_str()), ("GPU", "Radeon RX 6700 XT", "GPU: Radeon RX 6700 XT"));
        let want =
            [("Utilization", "37%"), ("Memory", "25%"), ("Clock speed", "2,100 MHz"), ("Temperature", "54 °C"), ("Power", "88 W"), ("Video", "15%")];
        assert_eq!(words(&part), want);
        assert_eq!(part.graphs[2].full, 2650.0);
        check(
            &part,
            &[
                ("Memory in use", "3.0 GB of 12.0 GB"),
                ("Memory shared with the PC", "512.0 MB of 16.0 GB"),
                ("Clock speed", "2,100 of 2,650 MHz"),
                ("Memory clock", "1,000 of 1,000 MHz"),
                ("Power", "88 of 230 W"),
                ("Fan", "900 RPM, 40%"),
                ("Video", "15% (your programs only)"),
                ("Video: encoding", "10%"),
                ("Video: decoding", "5%"),
                ("PCIe link", "PCIe 4.0 x16 (16.0 GT/s)"),
                ("PCI address", AMD),
            ],
        );
        let used = running.map(|t| (t.gpu.map(f64::round), t.video));
        assert_eq!(used, [(Some(30.0), 200 << 20), (Some(0.0), 1 << 20), (Some(0.0), 0)]);
    }

    #[test]
    fn what_belongs_to_others_is_not_known() {
        let mut bench = Bench::empty();
        bench.amd();
        bench.opened(50, 7, &of_amd(1, 1024, [0; 3]));
        let mut running = [task(50), Task { uid: Some(1001), ..task(80) }];
        bench.card(AMD, &mut running);
        assert_eq!((running[0].gpu, running[1].gpu), (None, None)); // and there is nothing yet to compare with
        bench.card(AMD, &mut running);
        assert_eq!((running[0].gpu, running[1].gpu), (Some(0.0), None));
    }

    /// A laptop with one of each: NVIDIA's driver knows nothing about the other card.
    #[test]
    fn what_belongs_to_others_beside_a_second_card() {
        let nvidia = HashMap::from([("a".to_string(), Card::default())]);
        let uses = BTreeMap::from([("b".to_string(), Use::default())]);
        let mut running = [task(50), Task { uid: Some(1001), ..task(80) }];
        let me = running[0].uid.unwrap();
        share_out(&mut running, me, &nvidia, &uses);
        assert_eq!((running[0].gpu, running[1].gpu), (Some(0.0), None));
        share_out(&mut running, me, &nvidia, &BTreeMap::new());
        assert_eq!((running[0].gpu, running[1].gpu), (Some(0.0), Some(0.0)));
    }

    /// The kernel calls it "enc", also while a film plays.
    #[test]
    fn newer_amd_cards_have_one_unit_for_video() {
        let mut bench = Bench::empty();
        bench.amd();
        let text = |ns: u64| format!("drm-driver:\tamdgpu\ndrm-client-id:\t1\ndrm-pdev:\t{AMD}\ndrm-engine-enc:\t{ns} ns");
        bench.opened(50, 7, &text(5));
        bench.card(AMD, &mut [task(50)]);
        bench.opened(50, 7, &text(600_000_005));
        let part = bench.card(AMD, &mut [task(50)]);
        assert_eq!((word(&part, "Video"), figure(&part, "Video")), (Some("30%"), Some("30% (your programs only)")));
        assert!(part.graphs.iter().any(|g| g.name == "Video" && g.legend.is_none()));
    }

    #[test]
    fn a_card_that_sleeps_is_left_alone() {
        let mut bench = Bench::empty();
        let base = bench.amd();
        bench.put(&format!("{base}/power/runtime_status"), "suspended");
        bench.put(&format!("{base}/boot_vga"), "1"); // it can sleep all the same, while its screen is off
        bench.point("/sys/class/hwmon/hwmon3", &format!("{base}/hwmon/hwmon3"));
        bench.point(&format!("{base}/hwmon/hwmon3/device"), &base);
        fake::asked();
        let part = bench.card(AMD, &mut []);
        assert_eq!(words(&part), [("Utilization", "asleep")]);
        let allowed = ["vendor", "device", "class", "power/runtime_status", "subsystem_vendor", "subsystem_device"];
        for file in fake::asked().iter().map(|f| f.to_string_lossy().into_owned()) {
            if let Some((_, inside)) = file.split_once(&format!("{AMD}/")) {
                assert!(allowed.contains(&inside), "{file}");
            } else if file.contains("hwmon3") {
                assert!(file.ends_with("/name") || file.contains("/device/power/"), "{file}");
            }
        }
    }

    /// Reading them would turn on the newer Intel cards.
    #[test]
    fn the_open_files_of_a_card_that_sleeps() {
        let mut bench = Bench::empty();
        let base = bench.amd();
        bench.opened(50, 7, &of_amd(1, 1024, [0; 3]));
        for (state, read) in [("active", true), ("suspended", false)] {
            bench.put(&format!("{base}/power/runtime_status"), state);
            fake::asked();
            bench.card(AMD, &mut [task(50)]);
            assert_eq!(fake::asked().iter().any(|f| f.to_string_lossy().contains("fdinfo")), read, "{state}");
        }
    }

    /// Each question starts the time anew that the card waits before it turns itself off.
    #[test]
    fn a_card_without_work_may_fall_asleep() {
        let mut bench = Bench::empty();
        let base = bench.amd();
        bench.put(&format!("{base}/power/control"), "auto");
        assert_eq!(word(&bench.card(AMD, &mut []), "Utilization"), Some("37%")); // at work, so it doesn't matter
        bench.put(&format!("{base}/gpu_busy_percent"), "0");
        let part = bench.card(AMD, &mut []);
        assert_eq!((word(&part, "Utilization"), figure(&part, "State")), (Some("0%"), None));
        bench.put(&format!("{base}/gpu_busy_percent"), "90");
        for _ in 0..3 {
            let part = bench.card(AMD, &mut []);
            assert_eq!((word(&part, "Utilization"), word(&part, "Memory")), (Some("0%"), Some("25%")));
            assert!(figure(&part, "State").unwrap().contains("30 seconds"));
        }
        bench.clock.forward(30.0);
        let part = bench.card(AMD, &mut []);
        assert_eq!((word(&part, "Utilization"), figure(&part, "State")), (Some("90%"), None));
        assert!(!bench.read().iter().any(|p| p.kind == Kind::Fans)); // its fan is on its own page
    }

    #[test]
    fn after_a_rest_there_is_nothing_to_compare_with() {
        let mut bench = Bench::empty();
        let base = bench.device(XE, "8086", "9a49", "xe", 0);
        bench.put(&format!("{base}/power/control"), "auto");
        let mut found = vec![];
        for n in 0..20 {
            let busy = if n > 9 { 400 * n } else { 0 };
            let all = 1000 * n;
            let text = format!("drm-driver:\txe\ndrm-client-id:\t3\ndrm-pdev:\t{XE}\ndrm-cycles-rcs:\t{busy}\ndrm-total-cycles-rcs:\t{all}");
            bench.opened(50, 7, &text);
            found.push(word(&bench.card(XE, &mut [task(50)]), "Utilization").unwrap().to_string());
        }
        assert_eq!(found[0], "not reported");
        assert!(found[1..17].iter().all(|w| w == "0%"), "{found:?}");
        assert!(found[17..].iter().all(|w| w == "40%"), "{found:?}");
    }

    fn nvidia_card(fans: &[(u32, Option<u32>)]) -> Card {
        Card { name: "NVIDIA GeForce Test".into(), address: NVIDIA.into(), busy: Some(0), heat: Some(41), fans: fans.to_vec(), ..Card::default() }
    }

    /// Such as one that was handed to a virtual machine. The old values must not stay.
    #[test]
    fn a_card_that_cannot_be_read_after_a_rest() {
        let mut bench = Bench::empty();
        let base = bench.device(NVIDIA, "10de", "1c82", "nvidia", 0);
        bench.put(&format!("{base}/power/control"), "auto");
        bench.with_cards(vec![nvidia_card(&[])]);
        assert_eq!(word(&bench.card(NVIDIA, &mut []), "Temperature"), Some("41 °C"));
        bench.with_cards(vec![]);
        bench.remove(&format!("{base}/driver"));
        let parts = [0; 30].map(|_| bench.card(NVIDIA, &mut []));
        assert_eq!(words(&parts[29]), [("Utilization", "not reported")]);
    }

    #[test]
    fn an_nvidia_card_that_rests() {
        let mut bench = Bench::empty();
        let base = bench.device(NVIDIA, "10de", "1c82", "nvidia", 0);
        bench.fill(&base, &[("power/control", "auto"), ("current_link_speed", "16.0 GT/s PCIe"), ("current_link_width", "16")]);
        bench.with_cards(vec![nvidia_card(&[])]);
        assert_eq!(figure(&bench.card(NVIDIA, &mut []), "State"), None);
        bench.with_cards(vec![Card { rests: true, ..nvidia_card(&[]) }]);
        bench.remove(&format!("{base}/current_link_speed")); // this isn't read either
        let part = bench.card(NVIDIA, &mut []);
        assert!(figure(&part, "State").unwrap().contains("30 seconds"));
        assert_eq!(figure(&part, "PCIe link"), Some("PCIe 4.0 x16 (16.0 GT/s)"));
    }

    #[test]
    fn intel() {
        let mut bench = Bench::empty();
        bench.intel();
        bench.opened(50, 7, &of_intel(100, 0, 0));
        let mut running = [task(50)];
        bench.card(INTEL, &mut running);
        bench.put("/sys/class/drm/card0/power/rc6_residency_ms", "11000");
        bench.opened(50, 7, &of_intel(100, 500_000_000, 800_000_000));
        let part = bench.card(INTEL, &mut running);
        assert_eq!(part.name, "Iris Xe Graphics");
        assert_eq!(words(&part), [("Utilization", "25%"), ("Clock speed", "650 MHz"), ("Video", "20%")]);
        check(&part, &[("Time awake", "50%"), ("Memory of your programs", "100.0 MB"), ("Utilization", "25% (your programs only)")]);
        assert_eq!((running[0].gpu.map(f64::round), running[0].video), (Some(25.0), 100 << 20));
        assert_eq!(part.graphs[0].more, "your programs only");
    }

    #[test]
    fn the_first_reading_of_an_intel_card() {
        let mut bench = Bench::empty();
        bench.intel();
        bench.opened(50, 7, &of_intel(100, 0, 0));
        let part = bench.card(INTEL, &mut [task(50)]);
        assert_eq!((word(&part, "Utilization"), figure(&part, "Time awake"), word(&part, "Video")), (Some("not reported"), None, None));
    }

    /// Then the time that the card is awake says something as well.
    #[test]
    fn intel_when_no_program_may_be_read() {
        let mut bench = Bench::empty();
        bench.intel();
        bench.read();
        bench.put("/sys/class/drm/card0/power/rc6_residency_ms", "11600");
        assert_eq!(word(&bench.card(INTEL, &mut []), "Utilization"), Some("20%"));
    }

    #[test]
    fn new_intel_cards() {
        let mut bench = Bench::empty();
        let base = bench.device(XE, "8086", "9a49", "xe", 0);
        let text = |busy: u32, all: u32| {
            format!(
                "drm-driver:\txe\ndrm-client-id:\t3\ndrm-pdev:\t{XE}\ndrm-total-vram0:\t2048 KiB\ndrm-cycles-rcs:\t{busy}\n\
                 drm-total-cycles-rcs:\t{all}\ndrm-cycles-vcs:\t0\ndrm-total-cycles-vcs:\t{all}"
            )
        };
        let gt = [("freq0/act_freq", "1700"), ("freq0/max_freq", "2850"), ("gtidle/idle_residency_ms", "5")];
        bench.fill(&format!("{base}/tile0/gt0"), &gt);
        let chip = [("name", "xe"), ("energy1_input", "1000000"), ("power1_max", "190000000"), ("temp2_input", "48000"), ("temp2_label", "pkg")];
        bench.fill(&format!("{base}/hwmon/hwmon2"), &chip);
        bench.opened(50, 7, &text(0, 0));
        let mut running = [task(50)];
        assert_eq!(word(&bench.card(XE, &mut running), "Power"), None);
        bench.opened(50, 7, &text(400, 1000));
        bench.put(&format!("{base}/hwmon/hwmon2/energy1_input"), "61000000");
        let part = bench.card(XE, &mut running);
        let want = [("Utilization", "40%"), ("Clock speed", "1,700 MHz"), ("Temperature", "48 °C"), ("Power", "30 W"), ("Video", "0%")];
        assert_eq!((words(&part), running[0].video), (want.to_vec(), 2 << 20));
    }

    #[test]
    fn nvidia() {
        let mut bench = Bench::empty();
        bench.device(NVIDIA, "10de", "1c82", "nvidia", 0);
        bench.put("/sys/module/nvidia/version", "580.1");
        bench.with_cards(vec![Card {
            busy: Some(41),
            memory_busy: Some(12),
            encode: Some(5),
            decode: Some(3),
            used: Some(3 * GB),
            total: Some(12 * GB),
            heat: Some(51),
            power: Some(41.25),
            power_limit: Some(285.0),
            clock: Some(2610),
            clock_most: Some(3105),
            programs: BTreeMap::from([(50, (33, GB)), (60, (0, 5))]),
            ..nvidia_card(&[(30, Some(1100)), (31, None)])
        }]);
        let mut running = [task(50), Task { uid: Some(0), ..task(70) }];
        let found = bench.look(&mut running, "", None);
        let card = part(&found, &format!("gpu {NVIDIA}"));
        let want =
            [("Utilization", "41%"), ("Memory", "25%"), ("Clock speed", "2,610 MHz"), ("Temperature", "51 °C"), ("Power", "41 W"), ("Video", "8%")];
        assert_eq!(words(card), want);
        assert_eq!((running[0].gpu, running[0].video, running[1].gpu), (Some(33.0), GB, Some(0.0)));
        check(card, &[("Fan 1", "30%, 1,100 RPM"), ("Fan 2", "31%"), ("Driver", "nvidia 580.1"), ("Memory controller", "12%")]);
        assert_eq!(words(part(&found, "fans")), [("Graphics card 1", "1,100 RPM"), ("Graphics card 2", "31%")]);
    }

    #[test]
    fn drivers_that_say_little() {
        let mut bench = Bench::empty();
        let base = bench.device(NVIDIA, "10de", "1c82", "nouveau", 0);
        bench.fill(&format!("{base}/hwmon/hwmon2"), &[("name", "nouveau"), ("temp1_input", "44000")]);
        let part = bench.card(NVIDIA, &mut []);
        assert_eq!(words(&part), [("Utilization", "not reported"), ("Temperature", "44 °C")]);
        assert_eq!(part.graphs[0].more, "this driver doesn't say it");
        assert_eq!(tiles(&[part]).iter().map(|t| t.key.as_str()).collect::<Vec<_>>(), [format!("gpu {NVIDIA}")]);
    }

    #[test]
    fn the_pretended_card_of_a_virtual_machine_gets_no_graph() {
        let mut bench = Bench::empty();
        bench.device("0000:00:01.0", "1af4", "1050", "virtio-pci", 0);
        let found = bench.read();
        assert_eq!((found.len(), tiles(&found)), (1, vec![]));
    }

    #[test]
    fn two_cards() {
        let mut bench = Bench::empty();
        bench.amd();
        bench.device(INTEL, "8086", "9a49", "i915", 1);
        assert_eq!(tiles(&bench.read()).iter().map(|t| t.load.name.clone()).collect::<Vec<_>>(), ["GPU 1", "GPU 2"]);
    }

    #[test]
    fn no_cards() {
        let mut bench = Bench::empty();
        bench.with_cards(vec![nvidia_card(&[(30, None)])]); // if the driver was asked, there would be a fan
        assert_eq!(bench.look(&mut [task(1)], "", None), []);
    }

    #[test]
    fn a_card_that_was_pulled_out() {
        let mut bench = Bench::empty();
        let base = bench.device(NVIDIA, "10de", "1c82", "nvidia", 0);
        bench.with_cards(vec![nvidia_card(&[(30, Some(1100))])]);
        assert_eq!(bench.read().len(), 2);
        bench.remove(&base);
        bench.with_cards(vec![]);
        assert_eq!(bench.read(), []);
    }

    #[test]
    fn facts_that_would_wake_a_card() {
        let bench = Bench::empty();
        let base = bench.amd();
        let asked = std::sync::Arc::new(std::sync::Mutex::new(0));
        let count = asked.clone();
        let pc = bench.pc.clone().answers(move |cmd| {
            *count.lock().unwrap() += i32::from(cmd.len() == 2 && cmd[0] == "glxinfo");
            None
        });
        let (mut library, key) = (Library::default(), format!("gpu {AMD}"));
        bench.put(&format!("{base}/power/runtime_status"), "suspended");
        assert!(library.about(&pc, &key).rows[0].1.contains("turned off"));
        assert_eq!(*asked.lock().unwrap(), 0);
        bench.put(&format!("{base}/power/runtime_status"), "active");
        for _ in 0..2 {
            assert_eq!(library.about(&pc, &key).rows.len(), 2);
        }
        assert_eq!(*asked.lock().unwrap(), 1);
    }

    // ---- the rest ----

    #[test]
    fn processor() {
        let mut bench = Bench::whole();
        bench.put("/proc/loadavg", "1.50 1.20 0.90 2/1234 5678\n");
        bench.put("/proc/sys/fs/file-nr", "15000\t0\t9223372036854775807\n");
        bench.put("/sys/class/powercap/intel-rapl:0/name", "package-0");
        bench.look(&mut [], "", Some(&mut || vec!["package-0 1000000".into(), "core 5".into()]));
        // the second one is turned off
        bench.put("/proc/stat", "cpu  140 0 160 1100 0 0 0 0 0 0\ncpu0 30 0 10 160 0 0 0 0 0 0\ncpu2 30 0 10 160 0 0 0 0 0 0\nintr 5\n");
        let found = bench.look(&mut [task(1), task(2)], "", Some(&mut || vec!["package-0 201000000".into(), "core 9".into()]));
        let cpu = part(&found, "cpu");
        assert_eq!(words(cpu), [("Utilization", "25%"), ("Clock speed", "3.48 GHz"), ("Temperature", "52 °C"), ("Power", "100 W")]);
        assert_eq!((cpu.graphs[0].second, cpu.graphs[0].legend.clone()), (15.0, Some(("programs 10%".into(), "system 15%".into()))));
        assert_eq!(cpu.graphs[1].full, 5083.0);
        let threads: Vec<_> = cpu.threads.iter().map(|t| (t.name.as_str(), t.thread.as_str(), t.words.as_str())).collect();
        assert_eq!(threads, [("Thread 0", "0", "20%"), ("Thread 2", "2", "20%")]);
        check(
            cpu,
            &[
                ("Fastest thread", "3.55 GHz"),
                ("Power", "100.0 W"),
                ("Processes", "2"),
                ("Threads of all processes", "1234"),
                ("Open files", "15000"),
                ("Average load", "1.50, 1.20, 0.90 (1, 5, 15 minutes)"),
                ("Running since start-up", "26 h 3 min"),
            ],
        );
        assert!(figure(part(&bench.read(), "cpu"), "Power").unwrap().contains("password"));
    }

    /// The meter is only read while the processor is open: 45 W stay 45 W, however long the break was.
    #[test]
    fn power_after_a_break() {
        let mut bench = Bench::whole();
        bench.put("/sys/class/powercap/intel-rapl:0/name", "package-0");
        let used = Cell::new(0u64);
        let mut look = |open: bool| {
            used.set(used.get() + 90_000_000);
            let mut energy = || vec![format!("package-0 {}", used.get())];
            let found = bench.look(&mut [], "", open.then_some(&mut energy as &mut dyn FnMut() -> Vec<String>));
            word(part(&found, "cpu"), "Power").map(String::from)
        };
        let watts = Some("45 W".to_string());
        assert_eq!([look(true), look(true), look(true)], [None, watts.clone(), watts.clone()]);
        for _ in 0..30 {
            look(false);
        }
        assert_eq!([look(true), look(true)], [None, watts.clone()]);
        used.set(0); // the meter starts again from 0 now and then
        assert_eq!([look(true), look(true)], [watts.clone(), watts]);
    }

    #[test]
    fn a_slow_driver_does_not_change_the_others() {
        let mut bench = Bench::whole();
        let (clock, disk) = (bench.clock.clone(), bench.pc.path("/sys/block/nvme0n1/stat"));
        let waits = RefCell::new(vec![0.0, 0.0, 1.5, 0.0, 1.5]);
        // The energy meter is asked before the drive, and takes long now and then
        let mut slow = || {
            clock.forward(waits.borrow_mut().pop().unwrap());
            let sectors = ((clock.time() - 1000.0) * 1e7 / 512.0) as u64;
            std::fs::write(&disk, format!("300 0 {sectors} 500 200 0 0 250 0 1000 750\n")).unwrap();
            vec![]
        };
        bench.look(&mut [], "", Some(&mut slow));
        for _ in 0..4 {
            let found = bench.look(&mut [], "", Some(&mut slow));
            assert_eq!(word(part(&found, "disk nvme0n1"), "Speed"), Some("10 MB/s"));
        }
    }

    #[test]
    fn counters_that_start_again() {
        let mut bench = Bench::whole();
        bench.put("/sys/block/nvme0n1/stat", format!("300 0 0 {} 0 0 0 0 0 0 0", (1u64 << 32) - 100));
        bench.read();
        bench.put("/sys/block/nvme0n1/stat", "310 0 0 100 0 0 0 0 0 0 0");
        assert_eq!(figure(part(&bench.read(), "disk nvme0n1"), "Average response"), Some("20.0 ms"));
    }

    #[test]
    fn when_there_is_nothing_to_compare_with() {
        let mut bench = Bench::whole();
        assert!(bench.meter.stale(&bench.pc));
        bench.read();
        assert!(!bench.meter.stale(&bench.pc));
        bench.clock.forward(60.0);
        assert!(bench.meter.stale(&bench.pc));
        assert!(bench.meter.before.len() < 200);
    }

    #[test]
    fn nothing_is_remembered_for_ever() {
        let mut bench = Bench::whole();
        bench.read();
        let many = bench.meter.before.len();
        for n in 0..20 {
            bench.fill(&format!("/sys/block/sd{n}"), &[("size", "100"), ("stat", "1 1 1 1 1 1 1 1 1 1 1")]);
            bench.read();
            bench.remove(&format!("/sys/block/sd{n}"));
        }
        bench.clock.forward(30.0);
        bench.read();
        assert_eq!(bench.meter.before.len(), many);
    }

    #[test]
    fn disks_that_are_inside_others() {
        let bench = Bench::whole();
        for name in ["bcache0", "zd0", "mmcblk0boot0", "mmcblk0rpmb", "mmcblk0"] {
            bench.put(&format!("/sys/block/{name}/size"), "100");
        }
        let names: Vec<String> = hwinfo::drive_names(&bench.pc).into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["mmcblk0", "nvme0n1"]);
    }

    #[test]
    fn memory_in_use() {
        let mut bench = Bench::whole();
        let info = "MemTotal: 1000000 kB\nMemFree: 200000 kB\nMemAvailable: 600000 kB\nBuffers: 1000 kB\nCached: 300000 kB\nDirty: 50000 kB\n\
                    SwapTotal: 400000 kB\nSwapFree: 300000 kB\nCommitted_AS: 700000 kB\nCommitLimit: 900000 kB\n";
        bench.put("/proc/meminfo", info);
        bench.put("/sys/block/zram0/mm_stat", "104857600 20000000 26214400 0 0 0 0 0 0");
        let found = bench.read();
        let memory = part(&found, "memory");
        assert_eq!(words(memory), [("Utilization", "40%")]);
        let first = tiles(&found).into_iter().find(|t| t.line == "memory").unwrap().load;
        for load in [&memory.graphs[0], &first] {
            let behind = load.behind.as_ref().unwrap();
            assert_eq!((behind.amount, behind.words.as_str(), load.more.as_str()), (70.0, "allocated 683.6 MB", "390.6 MB of 976.6 MB"));
        }
        check(memory, &[("Allocated", "683.6 MB (70%)")]);
        let shares: Vec<(&str, u64)> = memory.shares.iter().map(|(name, n)| (name.as_str(), n >> 10)).collect();
        assert_eq!(shares, [("In use", 400_000), ("Changed", 50_000), ("Cached", 350_000), ("Free", 200_000)]);
    }

    /// How much there is counts, too: it changes when swap space is turned on or off.
    #[test]
    fn swap_in_use_and_allocated() {
        let mut bench = Bench::whole();
        let info = |whole: u64, free: u64| format!("MemTotal: 1000000 kB\nSwapTotal: {whole} kB\nSwapFree: {free} kB\n");
        bench.put("/proc/meminfo", info(400_000, 300_000));
        bench.put("/sys/block/zram0/mm_stat", "104857600 20000000 26214400 0 0 0 0 0 0");
        bench.put("/sys/block/zram1/mm_stat", "104857600 20000000 26214400 0 0 0 0 0 0"); // holds something else
        let table = "Filename\t\tType\tSize\tUsed\tPriority\n/dev/zram0 partition 200000 100000 100\n/dev/sda3 partition 100000 0 -2\n\
                     /my\\040swap file 100000 0 -3\n";
        bench.put("/proc/swaps", table);
        let found = bench.read();
        let swap = part(&found, "swap");
        let first = tiles(&found).into_iter().find(|t| t.line == "swap").unwrap().load;
        for load in [&swap.graphs[0], &first] {
            let behind = load.behind.as_ref().unwrap();
            assert_eq!((load.amount, behind.amount, load.full), (102_400_000.0, 409_600_000.0, 0.0));
            assert_eq!((load.words.as_str(), load.more.as_str(), behind.words.as_str()), ("25%", "used 97.7 MB", "allocated 390.6 MB"));
        }
        check(swap, &[("In use", "97.7 MB (25%)"), ("Free", "293.0 MB"), ("Allocated", "390.6 MB")]);
        check(swap, &[("Compressed", "100.0 MB in 25.0 MB"), ("Saved by that", "75.0 MB")]);
        check(swap, &[("/dev/zram0", "97.7 MB of 195.3 MB, in the memory, but compressed"), ("/dev/sda3", "0 B of 97.7 MB, on a drive")]);
        check(swap, &[("/my swap", "0 B of 97.7 MB, in a file")]);

        bench.put("/proc/meminfo", info(800_000, 700_000));
        assert_eq!(part(&bench.read(), "swap").graphs[0].behind.as_ref().unwrap().words, "allocated 781.2 MB");
        bench.put("/proc/meminfo", info(0, 0));
        let found = bench.read();
        let swap = part(&found, "swap");
        assert_eq!((swap.graphs.len(), swap.graphs[0].instead.as_str(), swap.figures.len()), (1, "This PC has no swap space.", 0));
        assert_eq!(tiles(&found).into_iter().find(|t| t.line == "swap").unwrap().load.instead, "This PC has no swap space.");
        bench.put("/proc/meminfo", "MemTotal: 1000000 kB\n");
        assert!(!bench.read().iter().any(|p| p.kind == Kind::Swap), "nothing is known about it");
    }

    #[test]
    fn disk() {
        let mut bench = Bench::whole();
        bench.read();
        bench.put("/sys/block/nvme0n1/stat", "300 0 2039062 500 200 0 4019531 250 0 1000 750");
        let found = bench.read();
        let disk = part(&found, "disk nvme0n1");
        assert_eq!((disk.name.as_str(), words(disk)), ("WD_BLACK SN850X 2000GB", vec![("Active time", "50%"), ("Speed", "15 MB/s")]));
        assert_eq!(disk.graphs[1].legend, Some(("read 10".into(), "write 5.0".into())));
        assert_eq!(format!("{:.1}", disk.graphs[1].second), "5.0");
        check(disk, &[("Average response", "2.5 ms"), ("Reading", "10 MB/s")]);
        let found = bench.look(&mut [], "disk nvme0n1", None);
        assert_eq!(word(part(&found, "disk nvme0n1"), "Temperature"), Some("44 °C"));
    }

    #[test]
    fn network() {
        let mut bench = Bench::whole();
        for (name, state) in [("wg0", "unknown"), ("veth12", "up"), ("docker0", "down"), ("lo", "unknown")] {
            bench.fill(&format!("/sys/class/net/{name}"), &[("operstate", state), ("statistics/rx_bytes", "5"), ("statistics/tx_bytes", "5")]);
        }
        bench.read();
        bench.fill("/sys/class/net/enp5s0/statistics", &[("rx_bytes", "127456789"), ("tx_bytes", "1001000")]);
        bench.put("/sys/class/net/wg0/statistics/rx_bytes", "4000005");
        let found = bench.read();
        assert_eq!(found.iter().filter(|p| p.kind == Kind::Network).map(|p| p.name.as_str()).collect::<Vec<_>>(), ["enp5s0", "wg0 (virtual)"]);
        let card = part(&found, "network enp5s0");
        assert_eq!((words(card), card.graphs[0].legend.clone()), (vec![("Speed", "2.5 MB/s")], Some(("in 2.0".into(), "out 0.5".into()))));
        let tiles = tiles(&found);
        let tile = tiles.iter().find(|t| t.load.name == "Network").unwrap();
        assert_eq!((tile.key.as_str(), tile.load.words.as_str()), ("network enp5s0", "2.5 MB/s")); // what goes through the tunnel isn't counted twice
    }

    /// The card goes while it is read, or the kernel has no answer: that isn't a 0 from which everything since the start came at once.
    #[test]
    fn a_counter_without_an_answer() {
        let mut bench = Bench::whole();
        let speed = |found: &[Part]| words(part(found, "network enp5s0"))[0].1.to_string();
        let count = |bench: &mut Bench, mb: u64| bench.put("/sys/class/net/enp5s0/statistics/rx_bytes", (mb * 1_000_000).to_string());
        count(&mut bench, 5000);
        bench.read();
        count(&mut bench, 5004);
        assert_eq!(speed(&bench.read()), "2.0 MB/s");
        bench.put("/sys/class/net/enp5s0/statistics/rx_bytes", "");
        assert_eq!(speed(&bench.read()), "2.0 MB/s", "as it was");
        count(&mut bench, 5012);
        assert_eq!(speed(&bench.read()), "2.0 MB/s", "8 MB in two readings");
    }

    #[test]
    fn the_first_look() {
        let found = tiles(&Bench::whole().read());
        let shown: Vec<(&str, &str)> = found.iter().map(|t| (t.load.name.as_str(), t.key.as_str())).collect();
        let gpu = format!("gpu {}", fake::GPU);
        assert_eq!(
            shown,
            [("CPU", "cpu"), ("Memory", "memory"), ("GPU", &gpu), ("Disk", "disk nvme0n1"), ("Network", "network enp5s0"), ("Swap", "swap")]
        );
        assert_eq!((found[2].load.words.as_str(), found[2].load.more.as_str()), ("3%", "1.5 GB of 12.0 GB, 41 °C"));
        assert_eq!(found[0].load.more, "3.48 GHz, 52 °C");
    }

    #[test]
    fn fans() {
        let mut bench = Bench::whole();
        let chip =
            [("name", "nct6798"), ("fan1_input", "0"), ("fan2_input", "1200"), ("fan2_label", "CPU Fan"), ("pwm2", "128"), ("fan3_input", "700")];
        bench.fill("/sys/class/hwmon/hwmon7", &chip);
        assert_eq!(words(part(&bench.read(), "fans")), [("CPU Fan", "1,200 RPM"), ("Fan 3", "700 RPM"), ("Graphics card", "1,100 RPM")]);
        bench.put("/sys/class/hwmon/hwmon7/fan3_input", "0"); // it stands still now, but there is one
        let found = bench.read();
        let fans = part(&found, "fans");
        assert_eq!((word(fans, "Fan 3"), figure(fans, "CPU Fan")), (Some("0 RPM"), Some("1,200 RPM, 50%")));
        // one of another chip has the same number, and begins to turn while the list is open
        bench.fill("/sys/class/hwmon/hwmon6", &[("name", "asus"), ("fan3_input", "0")]);
        assert_eq!(part(&bench.read(), "fans").graphs.len(), 3);
        bench.put("/sys/class/hwmon/hwmon6/fan3_input", "900");
        let found = bench.read();
        let fans = part(&found, "fans");
        assert_eq!((word(fans, "Fan 3"), word(fans, "Fan 3 (2)")), (Some("0 RPM"), Some("900 RPM")));
    }

    #[test]
    fn a_battery() {
        let mut bench = Bench::whole();
        let place = "/sys/class/power_supply/BAT0";
        bench.fill(
            place,
            &[("type", "Battery"), ("status", "Discharging"), ("capacity", "60"), ("manufacturer", "Sample"), ("model_name", "Cell 45")],
        );
        bench.fill(place, &[("voltage_now", "12000000"), ("power_now", "9000000"), ("energy_now", "27000000"), ("energy_full", "45000000")]);
        bench.fill(place, &[("energy_full_design", "50000000"), ("cycle_count", "120"), ("technology", "Li-ion")]);
        bench.fill(place, &[("charge_control_start_threshold", "75"), ("charge_control_end_threshold", "80")]);
        let mouse = [("type", "Battery"), ("scope", "Device"), ("status", "Discharging"), ("capacity", "45"), ("model_name", "Fast Mouse")];
        bench.fill("/sys/class/power_supply/hidpp_battery_0", &mouse);
        let found = bench.read();
        let battery = part(&found, "battery BAT0");
        assert_eq!((battery.name.as_str(), words(battery)), ("Sample Cell 45", vec![("Charge", "60%"), ("Power", "9.0 W")]));
        check(
            battery,
            &[
                ("Time left", "3 h 0 min"),
                ("Power going out", "9.0 W"),
                ("Energy when new", "50.0 Wh, so 90% are left"),
                ("Charge cycles", "120"),
                ("Charges between", "75% and 80%"),
            ],
        );
        assert_eq!(words(part(&found, "battery hidpp_battery_0")), [("Charge", "45%")]);
        let shown: Vec<String> = tiles(&found).into_iter().filter(|t| t.load.name == "Battery").map(|t| t.load.words).collect();
        assert_eq!(shown, ["60%"]); // not that of the mouse
        bench.fill(place, &[("status", "Charging"), ("power_now", "-18000000")]);
        assert_eq!(figure(part(&bench.read(), "battery BAT0"), "Time until full"), Some("1 h 0 min"));
        bench.remove(&format!("{place}/energy_full"));
        assert_eq!(figure(part(&bench.read(), "battery BAT0"), "Time until full"), None);
    }

    #[test]
    fn two_batteries() {
        let mut bench = Bench::whole();
        for (name, scope, charge) in [("BAT0", "System", "80"), ("BAT1", "System", "15"), ("hidpp_battery_0", "Device", "45")] {
            bench.fill(&format!("/sys/class/power_supply/{name}"), &[("type", "Battery"), ("scope", scope), ("capacity", charge)]);
        }
        let found = bench.read();
        let title = |name: &str| part(&found, &format!("battery {name}")).title.clone();
        assert_eq!([title("BAT0"), title("BAT1"), title("hidpp_battery_0")], ["Battery 1", "Battery 2", "Battery"]);
        let shown = tiles(&found);
        let lines =
            |start: &str| shown.iter().filter(|t| t.key.starts_with(start)).map(|t| (t.load.name.clone(), t.line.clone())).collect::<Vec<_>>();
        assert_eq!(lines("battery"), [("Battery 1".into(), "battery BAT0".into()), ("Battery 2".into(), "battery BAT1".into())]);
        assert_eq!((lines("disk")[0].1.as_str(), lines("network")[0].1.as_str()), ("disk", "network")); // the busiest one can change
    }

    #[test]
    fn a_battery_that_counts_in_ampere_hours() {
        let mut bench = Bench::whole();
        let place = "/sys/class/power_supply/BAT1";
        bench.fill(place, &[("type", "Battery"), ("status", "Discharging"), ("capacity", "50"), ("voltage_now", "10000000")]);
        bench.fill(place, &[("current_now", "1000000"), ("charge_now", "2000000"), ("charge_full", "4000000")]);
        check(part(&bench.read(), "battery BAT1"), &[("Energy now", "20.0 Wh"), ("Power going out", "10.0 W"), ("Time left", "2 h 0 min")]);
    }

    #[test]
    fn facts() {
        let (bench, mut library) = (Bench::whole(), Library::default());
        let mut about = |key: &str| library.about(&bench.pc, key).rows;
        let get = |rows: &[(String, String)], name: &str| rows.iter().find(|(n, _)| n == name).map(|(_, value)| value.clone()).unwrap_or_default();
        let cpu = about("cpu");
        assert_eq!((get(&cpu, "Cores"), get(&cpu, "Governor")), ("16".into(), "powersave".into()));
        assert_eq!(get(&cpu, "Virtual machines"), "supported, but turned off in the BIOS or not loaded");
        // ARM has no word for it among its abilities
        let arm = |bench: &Bench| {
            let rows = about_processor(&bench.pc);
            rows.iter().find(|(name, _)| name == "Virtual machines").map(|(_, value)| value.clone())
        };
        let other = Bench::empty();
        other.put("/proc/cpuinfo", "processor\t: 0\nFeatures\t: fp asimd\nCPU implementer\t: 0x41\n");
        assert_eq!(arm(&other), None);
        other.put("/dev/kvm", "");
        assert_eq!(arm(&other).as_deref(), Some("supported and turned on"));
        let memory = about("memory");
        assert_eq!((get(&memory, "Slots in use"), get(&memory, "Speed")), ("1 of 2".into(), "3600 MT/s".into()));
        let disk = about("disk nvme0n1");
        assert_eq!((get(&disk, "Holds the system"), get(&disk, "Kind")), ("Yes".into(), "SSD (NVMe)".into()));
        assert!(!get(&disk, "nvme0n1p3").is_empty() && get(&disk, "nvme0n1p3 UUID").is_empty());
        assert_eq!(get(&about("network enp5s0"), "IPv4 address"), "192.168.1.50/24");
        assert!(about("fans").is_empty() && about("gone x").is_empty());
    }

    #[test]
    fn the_battery_over_a_week() {
        const DAY: u32 = 86400;
        let bench = Bench::empty();
        let now = 2_000_000_000;
        let raw = format!(
            r#"{{"type": "a(udu)", "data": [[[{}, 40.0, 2], [{}, 80.0, 2], [{}, 0.0, 0], [{}, 100.0, 4]]]}}"#,
            now - 100,
            now - 3 * DAY,
            now - 5 * DAY,
            now - 6 * DAY
        );
        let pc = |code: i32, answer: &str| bench.pc.clone().at(now.into()).programs(&[("busctl", code, answer)]);
        let mut week = history(&pc(0, &raw), "BAT0", 60);
        assert_eq!((week[0], week[week.len() - 1]), (100.0, 40.0));
        assert!((46..=60).contains(&week.len()));
        week.dedup();
        assert_eq!(week, [100.0, 80.0, 40.0]);
        let facts = Library::default().about(&pc(0, &raw), "battery BAT0");
        assert_eq!((facts.graphs[0].words.as_str(), facts.graphs[0].past.as_ref().map(Vec::len) > Some(45)), ("40%", true));
        for (code, answer) in [(1, ""), (0, "nonsense"), (0, "{}"), (0, r#"{"data": [[]]}"#)] {
            assert!(history(&pc(code, answer), "BAT0", 60).is_empty(), "{answer}");
        }
    }

    #[test]
    fn a_pc_that_says_nothing() {
        assert_eq!(Bench::empty().look(&mut [task(1)], "", None), []);
        assert_eq!(tiles(&[]), []);
    }

    /// Whatever is really here must not lead to an error.
    #[test]
    fn this_pc() {
        let (pc, mut meter) = (Pc::real(), Meter::default());
        let parts = [0; 2].map(|_| meter.read(&pc, &mut [], "", None));
        assert!(parts[1].iter().any(|p| p.kind == Kind::Cpu));
    }
}
