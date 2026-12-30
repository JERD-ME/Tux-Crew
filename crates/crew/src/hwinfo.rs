// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Everything the System Info page shows. This part only reads: it never changes a setting and never loads a driver.
//!
//! Most of it comes straight from /sys and /proc, so it works without extra programs. Missing programs, files or rights mean fewer lines, never
//! a guess: what Linux doesn't tell us is shown as word!("Not available").
//!
//! The names of pages, sections and rows are plain English in here, because the saved report stays in English. The window looks up their
//! translation when it shows them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use crate::nutshell;
use crate::pc::Pc;
use crate::system::{self, System};
use crate::text::human;
use crate::word;

mod devices;
mod drives;
mod export;
#[cfg(test)]
pub(crate) mod fake;
mod graphics;
pub(crate) mod kernel;
mod machine;
mod memory;
mod screens;
mod sensors;

pub use devices::{input_pages, network_pages, pci_pages, sound_pages, usb_pages};
pub use drives::{drive_names, drive_pages};
pub use export::{HIDDEN, Reading, Scrubber, report, scrub};
pub use graphics::{drawing_page, graphics_pages, has_sleeping_card, is_asleep};
pub use kernel::kernel_pages;
pub use machine::{board_pages, cpu_pages, start_page, system_pages};
pub use memory::{Slot, SwapPlace, filled, meminfo, memory_pages, memory_slots, swap_places};
pub use screens::{display_pages, read_edid};
pub use sensors::{Sensor, Sensors, missing_sensors};

pub const NONE: &str = word!("Not available");
pub const PASSWORD: &str = word!("Needs your password");

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub name: String,
    pub value: String,
    /// Serial numbers and addresses: left out of exports unless asked for.
    pub private: bool,
}

/// What can stand in a row. "" when there is nothing.
pub trait Shown {
    fn shown(&self) -> String;
}
impl Shown for str {
    fn shown(&self) -> String {
        self.trim().into()
    }
}
impl Shown for String {
    fn shown(&self) -> String {
        self.trim().into()
    }
}
impl<T: Shown + ?Sized> Shown for &T {
    fn shown(&self) -> String {
        (**self).shown()
    }
}
impl<T: Shown> Shown for Option<T> {
    fn shown(&self) -> String {
        self.as_ref().map(Shown::shown).unwrap_or_default()
    }
}
macro_rules! shown {
    ($($kind:ty),+) => { $(impl Shown for $kind { fn shown(&self) -> String { self.to_string() } })+ };
}
shown!(u32, u64, i64, usize);

#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub title: String,
    pub rows: Vec<Row>,
    /// What only is so right now, such as running programs. It is on the page, but never in the saved text.
    pub passing: bool,
}

impl Section {
    pub fn new(title: impl Into<String>) -> Section {
        Section { title: title.into(), rows: vec![], passing: false }
    }

    /// Adds a line. Without a value the line is left out.
    pub fn add(&mut self, name: impl Into<String>, value: impl Shown) {
        self.row(name.into(), value.shown(), false);
    }

    /// Adds one that people look for: without a value it says so.
    pub fn add_always(&mut self, name: impl Into<String>, value: impl Shown) {
        match value.shown() {
            none if none.is_empty() => self.row(name.into(), NONE.into(), false),
            value => self.row(name.into(), value, false),
        }
    }

    /// Adds one that is hidden in exports.
    pub fn add_private(&mut self, name: impl Into<String>, value: impl Shown) {
        self.row(name.into(), value.shown(), true);
    }

    fn row(&mut self, name: String, value: String, private: bool) {
        if !value.is_empty() {
            self.rows.push(Row { name, value, private });
        }
    }

    pub fn value(&self, name: &str) -> Option<&str> {
        self.rows.iter().find(|r| r.name == name).map(|r| r.value.as_str())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    /// The heading in the list on the left.
    pub group: String,
    pub title: String,
    pub sections: Vec<Section>,
}

impl Page {
    pub fn new(group: impl Into<String>, title: impl Into<String>) -> Page {
        Page { group: group.into(), title: title.into(), sections: vec![] }
    }

    pub fn section(&mut self, title: impl Into<String>) -> &mut Section {
        let at = self.sections.len();
        self.sections.push(Section::new(title));
        &mut self.sections[at]
    }

    /// The first row with this name, in the section with this title or in any.
    pub fn value(&self, section: Option<&str>, name: &str) -> Option<&str> {
        self.sections.iter().filter(|s| section.is_none_or(|title| s.title == title)).find_map(|s| s.value(name))
    }
}

/// A screen, as the desktop sees it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Screen {
    /// Its plug, such as DP-1.
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// 0: not known.
    pub hz: f64,
    /// 0: not known.
    pub scale: f64,
    /// None: the desktop doesn't say it.
    pub main: Option<bool>,
    pub maker: String,
    pub model: String,
    pub serial: String,
}

/// What only the admin helper can read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Root {
    /// What dmidecode prints.
    pub dmi: String,
    /// What smartctl says about each disk, as JSON.
    pub smart: BTreeMap<String, String>,
    /// The version of the kernel that starts when nobody chooses.
    pub kernel: String,
}

/// What several pages need to know.
pub struct Facts<'a> {
    pub system: &'a System,
    pub screens: &'a [Screen],
    pub names: Names,
    pub pci: Vec<Pci>,
    /// What systemd read about the memory when the PC started.
    pub udev: String,
    pub root: Option<&'a Root>,
}

impl<'a> Facts<'a> {
    pub fn new(pc: &Pc, system: &'a System, screens: &'a [Screen], root: Option<&'a Root>) -> Facts<'a> {
        let names = Names::read(pc, "pci.ids");
        Facts { system, screens, pci: pci_devices(pc, &names), names, udev: udev_memory(pc), root }
    }

    fn dmi(&self) -> Option<&str> {
        self.root.map(|root| root.dmi.as_str())
    }
}

/// The lines that systemd remembers about the board, which name the memory.
pub fn udev_memory(pc: &Pc) -> String {
    let out = pc.run_for(5.0, ["udevadm", "info", "/sys/devices/virtual/dmi/id"]).1;
    out.lines().filter_map(|line| line.strip_prefix("E: ")).collect::<Vec<_>>().join("\n")
}

// ---------- small readers -----------------------------------------------------

/// The text of a file without the spaces around it. "" when it can't be read.
pub fn text(path: &Path) -> String {
    #[cfg(test)]
    fake::note(path);
    let bytes = std::fs::read(path).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    if text.contains('\0') { text.replace('\0', " ").trim().into() } else { text.trim().into() }
}

pub fn number(path: &Path) -> Option<i64> {
    text(path).parse().ok()
}

/// A number that means nothing when it is 0.
fn some_number(path: &Path) -> Option<i64> {
    number(path).filter(|n| *n != 0)
}

pub fn name_of(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// A name in pieces, so that 2 comes before 10.
fn natural(name: &str) -> Vec<(String, Option<u64>)> {
    let (mut parts, mut rest) = (vec![], name);
    while let Some(at) = rest.find(|c: char| c.is_ascii_digit()) {
        let digits = rest[at..].find(|c: char| !c.is_ascii_digit()).map_or(rest.len(), |n| at + n);
        parts.push((rest[..at].to_string(), Some(rest[at..digits].parse().unwrap_or(u64::MAX))));
        rest = &rest[digits..];
    }
    parts.push((rest.into(), None));
    parts
}

/// What's in a folder, with 2 before 10.
pub fn folder(path: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(path).map(|d| d.flatten().map(|f| f.path()).collect()).unwrap_or_default();
    found.sort_by_cached_key(|p| natural(&name_of(p)));
    found
}

/// The name of what a link points to.
pub fn link(path: &Path) -> String {
    std::fs::read_link(path).map(|to| name_of(&to)).unwrap_or_default()
}

fn mhz(khz: Option<i64>) -> Option<String> {
    khz.filter(|khz| *khz != 0).map(|khz| format!("{:.0} MHz", khz as f64 / 1000.0))
}

pub fn yes(value: bool) -> &'static str {
    if value { "Yes" } else { "No" }
}

/// The filled ones of these, with something between them.
pub fn joined<S: AsRef<str>>(parts: impl IntoIterator<Item = S>, between: &str) -> String {
    let mut out = String::new();
    for part in parts {
        if !part.as_ref().is_empty() {
            if !out.is_empty() {
                out.push_str(between);
            }
            out.push_str(part.as_ref());
        }
    }
    out
}

/// Each of them once, in the order they came.
fn once<T: Clone + Ord>(all: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut seen = BTreeSet::new();
    all.into_iter().filter(|x| seen.insert(x.clone())).collect()
}

/// 12345.678 as "12,345.7"
pub fn grouped(value: f64, digits: usize) -> String {
    let text = format!("{value:.digits$}");
    let (whole, rest) = text.split_at(text.find('.').unwrap_or(text.len()));
    whole.parse::<i128>().map_or(text.clone(), |n| {
        let sign = if n == 0 && whole.starts_with('-') { "-" } else { "" };
        format!("{sign}{}{rest}", crate::words::thousands(n))
    })
}

/// The name of this PC.
pub fn node(pc: &Pc) -> String {
    let said = pc.word("/proc/sys/kernel/hostname");
    if said.is_empty() { nix::sys::utsname::uname().map(|u| u.nodename().to_string_lossy().into_owned()).unwrap_or_default() } else { said }
}

/// The kind of processor, such as x86_64.
pub fn architecture() -> String {
    nix::sys::utsname::uname().map(|u| u.machine().to_string_lossy().into_owned()).unwrap_or_default()
}

// ---------- names of PCI and USB devices --------------------------------------

/// Looks up makers and models in the lists that nearly every distro installs (pci.ids and usb.ids).
#[derive(Default)]
pub struct Names {
    vendors: HashMap<String, String>,
    /// By maker and device.
    devices: HashMap<(String, String), String>,
    /// By maker and device, and the maker and the model of the card that it is on.
    boards: HashMap<[String; 4], String>,
    classes: HashMap<String, String>,
}

/// "10de  NVIDIA Corporation": a number of so many digits, two spaces and a name.
fn entry(line: &str, digits: usize) -> Option<(&str, &str)> {
    let (code, name) = line.split_once("  ")?;
    let hex = code.len() == digits && code.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    hex.then_some((code, name))
}

impl Names {
    pub fn read(pc: &Pc, file: &str) -> Names {
        for place in ["/usr/share/hwdata", "/usr/share/misc", "/var/lib/usbutils"] {
            if let Some(raw) = pc.read(format!("{place}/{file}")) {
                return Names::parse(&raw);
            }
            let packed = pc.path(format!("{place}/{file}.gz"));
            if packed.exists() {
                let (code, raw) = pc.run_bytes(20.0, ["gzip".as_ref(), "-dc".as_ref(), packed.as_os_str()]);
                if code == 0 {
                    return Names::parse(&String::from_utf8_lossy(&raw));
                }
            }
        }
        Names::default()
    }

    fn parse(raw: &str) -> Names {
        let mut names = Names::default();
        let (mut vendor, mut device, mut kind): (Option<&str>, _, _) = (None, String::new(), None);
        for line in raw.lines().filter(|line| !line.is_empty() && !line.starts_with('#')) {
            if let Some((code, name)) = line.strip_prefix("C ").and_then(|rest| entry(rest, 2)) {
                (kind, vendor) = (Some(code), None);
                names.classes.insert(code.into(), name.into());
            } else if let Some(below) = line.strip_prefix("\t\t") {
                let board = below.split_once(' ').and_then(|(maker, rest)| Some((maker, entry(rest, 4)?)));
                if let (Some(vendor), Some((maker, (model, name)))) = (vendor, board) {
                    names.boards.insert([vendor, &device, maker, model].map(String::from), name.into());
                }
            } else if let Some(below) = line.strip_prefix('\t') {
                if let (Some(kind), Some((code, name))) = (kind, entry(below, 2)) {
                    names.classes.insert(format!("{kind}{code}"), name.into());
                } else if let (Some(vendor), Some((code, name))) = (vendor, entry(below, 4)) {
                    device = code.into();
                    names.devices.insert((String::from(vendor), device.clone()), name.into());
                }
            } else if let Some((code, name)) = entry(line, 4) {
                (vendor, kind) = (Some(code), None);
                names.vendors.insert(code.into(), name.into());
            } else {
                (vendor, kind) = (None, None);
            }
        }
        names
    }

    pub fn vendor(&self, code: &str) -> Option<&str> {
        self.vendors.get(code).map(String::as_str)
    }

    pub fn device(&self, vendor: &str, code: &str) -> Option<&str> {
        self.devices.get(&(vendor.into(), code.into())).map(String::as_str)
    }

    /// The name of a class, or of the group that it is in.
    fn class(&self, code: &str) -> String {
        let found = self.classes.get(code).or_else(|| self.classes.get(code.get(..2)?));
        found.cloned().unwrap_or_else(|| format!("Class {code}"))
    }
}

#[derive(Debug, Clone)]
pub struct Pci {
    pub path: PathBuf,
    /// Class, e.g. 0300 for graphics.
    pub kind: String,
    pub vendor: String,
    pub device: String,
    /// Maker and model of the card that it is on.
    pub sub: (String, String),
    pub vendor_name: String,
    pub name: String,
    pub board: String,
    pub kind_name: String,
}

impl Pci {
    pub fn full(&self) -> String {
        format!("{} {}", self.vendor_name, self.name)
    }

    pub fn driver(&self) -> String {
        link(&self.path.join("driver"))
    }

    pub fn address(&self) -> String {
        name_of(&self.path)
    }

    /// The part of the name that is written on the box: "GeForce RTX 3060" of "GA106 [GeForce RTX 3060]"
    pub fn short_name(&self) -> &str {
        let inside = self.name.split_once('[').and_then(|(_, rest)| rest.rsplit_once(']')).map(|(inside, _)| inside);
        inside.filter(|name| !name.is_empty()).unwrap_or(&self.name)
    }

    fn read(path: PathBuf, names: &Names) -> Pci {
        let code = |name: &str| text(&path.join(name)).trim_start_matches("0x").to_string();
        let (vendor, device, sub) = (code("vendor"), code("device"), (code("subsystem_vendor"), code("subsystem_device")));
        let kind: String = code("class").chars().take(4).collect();
        let board = names.boards.get(&[&vendor, &device, &sub.0, &sub.1].map(String::clone)).map_or("", String::as_str);
        Pci {
            vendor_name: names.vendor(&vendor).map_or_else(|| format!("Maker {vendor}"), String::from),
            name: names.device(&vendor, &device).map_or_else(|| format!("device {device}"), String::from),
            board: joined([names.vendor(&sub.0).unwrap_or_default(), board], " "),
            kind_name: names.class(&kind),
            path,
            kind,
            vendor,
            device,
            sub,
        }
    }
}

pub fn pci_devices(pc: &Pc, names: &Names) -> Vec<Pci> {
    folder(&pc.path("/sys/bus/pci/devices")).into_iter().map(|path| Pci::read(path, names)).collect()
}

/// The PCIe link: now, and the most this device can do.
pub fn pcie(path: &Path) -> (String, String) {
    let side = |which: &str| {
        let (speed, width) = (text(&path.join(format!("{which}_link_speed"))), text(&path.join(format!("{which}_link_width"))));
        let Some((speed, _)) = speed.split_once(" GT/s").filter(|_| !matches!(width.as_str(), "" | "0" | "255")) else { return String::new() };
        match ["2.5", "5.0", "8.0", "16.0", "32.0", "64.0"].iter().position(|s| *s == speed) {
            Some(at) => format!("PCIe {}.0 x{width} ({speed} GT/s)", at + 1),
            None => format!("x{width} at {speed} GT/s"),
        }
    };
    (side("current"), side("max"))
}

fn add_pcie(s: &mut Section, path: &Path) {
    let (now, most) = pcie(path);
    s.add("PCIe link now", &now);
    s.add("PCIe link at most", &most);
    if !now.is_empty() && !most.is_empty() && now != most {
        s.add("", "A lower link than the maximum is normal when idle, or when the slot is slower than the card");
    }
}

// ---------- what other parts of the app ask as well ------------------------------

/// What /proc/cpuinfo says about the first thread, and how many there are.
pub fn cpu_info(pc: &Pc) -> (HashMap<String, String>, usize) {
    let raw = pc.read("/proc/cpuinfo").unwrap_or_default();
    let block = |block: &str| -> HashMap<String, String> {
        block.lines().filter_map(|line| line.split_once(':')).map(|(k, v)| (k.trim().into(), v.trim().into())).collect()
    };
    let mut blocks = raw.split("\n\n").map(block).filter(|b| b.contains_key("processor"));
    let first = blocks.next();
    let many = usize::from(first.is_some()) + blocks.count();
    (first.unwrap_or_default(), many)
}

/// What lscpu says about the maker and the name. ARM processors have only numbers in /proc/cpuinfo, and lscpu knows what they mean.
fn lscpu(pc: &Pc) -> (String, String) {
    let said = pc.run_for(5.0, ["lscpu"]).1;
    let all = |name: &str| {
        let found = said.lines().filter_map(|line| line.trim().strip_prefix(name)?.strip_prefix(':')).map(str::trim);
        once(found.filter(|value| !matches!(*value, "" | "-")))
    };
    // fast and slow cores can be of different kinds
    (all("Vendor ID").join(", "), all("Model name").join(" + "))
}

/// The name of the processor. "" when nobody knows it.
pub fn cpu_name(pc: &Pc) -> String {
    cpu_info(pc).0.remove("model name").unwrap_or_else(|| lscpu(pc).1)
}

/// One folder for each thread of the processor.
pub fn cpu_folders(pc: &Pc) -> Vec<PathBuf> {
    let is_thread = |p: &PathBuf| name_of(p).strip_prefix("cpu").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    folder(&pc.path("/sys/devices/system/cpu")).into_iter().filter(is_thread).collect()
}

/// Is this thread turned on? The first one often has no such file, because it can't be turned off.
pub fn is_on(thread: &Path) -> bool {
    number(&thread.join("online")) != Some(0)
}

/// By socket and core: its threads.
pub fn cores(pc: &Pc) -> BTreeMap<(i64, i64), Vec<PathBuf>> {
    let (mut threads, mut firsts, mut again) = (vec![], HashMap::new(), false);
    for thread in cpu_folders(pc) {
        let place = |name: &str| number(&thread.join("topology").join(name));
        let Some(core) = place("core_id") else { continue };
        let socket = place("physical_package_id").unwrap_or(0).max(0); // -1: nobody knows
        // the first thread of the same core
        let together = text(&thread.join("topology/thread_siblings_list"));
        let first = together.split([',', '-']).next().and_then(|n| n.parse::<i64>().ok());
        again |= *firsts.entry((socket, core)).or_insert(first) != first;
        threads.push((socket, core, first, thread));
    }
    let mut found: BTreeMap<(i64, i64), Vec<PathBuf>> = BTreeMap::new();
    for (socket, core, first, thread) in threads {
        // on ARM, each group of cores can count from 0 again
        let core = first.filter(|_| again).unwrap_or(core);
        found.entry((socket, core)).or_default().push(thread);
    }
    found
}

/// Is this the name of a chip that measures the processor? On ARM there can be several, for the groups of cores and for the whole.
pub fn of_processor(chip: &str) -> bool {
    matches!(chip, "k10temp" | "zenpower" | "coretemp") || zone(chip).is_some()
}

/// The place that is measured in an ARM processor, such as "cpu" in "cpu_thermal".
fn zone(chip: &str) -> Option<&str> {
    let place = chip.strip_suffix("_thermal")?;
    ["cpu", "soc", "package", "bigcore", "littlecore"].iter().any(|start| place.starts_with(start)).then_some(place)
}

/// How hot each processor is. Of the many places in an ARM processor, the hottest one counts.
pub fn processor_heat(pc: &Pc) -> Vec<f64> {
    let (mut whole, mut places) = (vec![], vec![]);
    for chip in folder(&pc.path("/sys/class/hwmon")) {
        let name = text(&chip.join("name"));
        if of_processor(&name) {
            if zone(&name).is_some() { &mut places } else { &mut whole }.extend(heat(&chip));
        }
    }
    whole.extend(places.into_iter().reduce(f64::max));
    whole
}

/// The number and the end in a name such as temp3_input.
fn numbered<'a>(name: &'a str, kind: &str, end: &str) -> Option<&'a str> {
    name.strip_prefix(kind)?.strip_suffix(end).filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The one temperature of a chip that says how hot it is. Others belong to single cores, or are made higher for the fans.
pub fn heat(chip: &Path) -> Option<f64> {
    let values: Vec<(String, f64)> = folder(chip)
        .iter()
        .filter_map(|f| {
            let name = name_of(f);
            let n = numbered(&name, "temp", "_input")?;
            let value = number(f).filter(|v| (1001..127_000).contains(v))?; // anything else is an input that nothing is connected to
            let label = text(&chip.join(format!("temp{n}_label")));
            Some((if label.is_empty() { name } else { label }, value as f64 / 1000.0))
        })
        .collect();
    if text(&chip.join("name")) == "coretemp" {
        let whole = values.iter().find(|(name, _)| name.starts_with("Package")).map(|(_, v)| *v);
        return whole.or_else(|| values.iter().map(|(_, v)| *v).reduce(f64::max));
    }
    let named = ["Tdie", "Tctl", "Composite", "edge", "pkg"].iter().find_map(|k| values.iter().find(|(name, _)| name == k));
    named.or(values.first()).map(|(_, v)| *v)
}

/// Could this graphics card turn itself off while the PC runs, as in a laptop with two? Every question keeps it awake for a while. One with a
/// screen stays on anyway.
pub fn may_turn_off(card: &Path) -> bool {
    let has_screen = || {
        folder(&card.join("drm")).iter().any(|c| {
            let plugs = format!("{}-", name_of(c));
            folder(c).iter().any(|s| name_of(s).starts_with(&plugs) && text(&s.join("status")) == "connected")
        })
    };
    text(&card.join("power/control")) == "auto" && text(&card.join("boot_vga")) != "1" && !has_screen()
}

// ---------- putting it together ------------------------------------------------

fn overview(pc: &Pc, pages: &[Page], facts: &Facts) -> Page {
    let mut page = Page::new("Overview", "Overview");
    page.section("This PC").rows = nutshell::rows(pc, pages, facts);
    let of = |group: &'static str| pages.iter().filter(move |p| p.group == group);
    let bios = |name: &str| of("Motherboard").find_map(|p| p.value(Some("BIOS"), name)).filter(|v| *v != NONE);
    let s = page.section("Parts");
    s.add("Motherboard", of("Motherboard").next().map(|p| &p.title));
    s.add("BIOS", bios("Version").map(|version| joined([version, bios("Date").unwrap_or_default()], " of ")));
    let modules: Vec<Slot> = memory_slots(facts.dmi(), &facts.udev).into_iter().filter(filled).collect();
    let kind = |x: &Slot| {
        let get = |name: &str| x.get(name).map(String::as_str);
        let speed = get("Configured Memory Speed").or(get("Speed")).unwrap_or("?");
        format!("{} {} at {speed}", get("Size").unwrap_or_default(), get("Type").unwrap_or_default())
    };
    if !modules.is_empty() {
        let several = if modules.len() > 1 { "s" } else { "" };
        s.add("Memory", format!("{} module{several}: {}", modules.len(), once(modules.iter().map(kind)).join(", ")));
    }
    for p in of("Drives") {
        s.add("Drive", &p.title);
    }
    page
}

/// Reads everything. say is told what is being read.
pub fn collect(pc: &Pc, system: &System, screens: &[Screen], root: Option<&Root>, say: &mut dyn FnMut(&str)) -> Vec<Page> {
    type Reader = fn(&Pc, &Facts) -> Vec<Page>;
    const READERS: [(&str, Reader); 14] = [
        ("system", system_pages),
        ("kernels", |pc, facts| vec![start_page(pc, facts.root)]),
        ("kernel settings", |pc, _| kernel_pages(pc)),
        ("processor", |pc, _| cpu_pages(pc)),
        ("motherboard", board_pages),
        ("memory", memory_pages),
        ("graphics", graphics_pages),
        ("displays", display_pages),
        ("drives", |pc, facts| drive_pages(pc, facts.root)),
        ("network", |pc, facts| network_pages(pc, &facts.pci)),
        ("sound", |pc, _| sound_pages(pc)),
        ("PCI devices", |_, facts| pci_pages(facts)),
        ("USB devices", |pc, _| usb_pages(pc)),
        ("input devices", |pc, _| input_pages(pc)),
    ];
    let facts = Facts::new(pc, system, screens, root);
    let mut pages = vec![];
    for (name, reader) in READERS {
        say(name);
        pages.extend(reader(pc, &facts));
    }
    for page in &mut pages {
        page.sections.retain(|s| !s.rows.is_empty());
    }
    pages.insert(0, overview(pc, &pages, &facts));
    pages.retain(|p| !p.sections.is_empty());
    pages
}

/// The helper's answer to "hardware": parts that start with "@@ boot", "@@ dmi" or "@@ smart <disk>".
pub fn root_details(raw: &[String]) -> Root {
    let mut parts: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut now = "";
    for line in raw {
        match line.strip_prefix("@@ ") {
            Some(name) => now = name.trim(),
            None => parts.entry(now).or_default().push(line),
        }
    }
    let smart = parts.iter().filter_map(|(name, lines)| Some((name.strip_prefix("smart ")?.split_whitespace().next()?.into(), lines.join("\n"))));
    let text = |name: &str| parts.get(name).map(|lines| lines.join("\n")).unwrap_or_default();
    Root { smart: smart.collect(), dmi: text("dmi"), kernel: text("boot").trim().into() }
}

#[cfg(test)]
mod tests;
