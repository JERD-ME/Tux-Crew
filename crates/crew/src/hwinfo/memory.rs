// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The pages about the memory: how much there is, what is in each slot, and what the modules were sold with.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

use super::machine::{dmi_blocks, filler};
use super::*;
use crate::text::bytes_without_escapes;

/// What is known about one slot, by the names that dmidecode uses.
pub type Slot = HashMap<String, String>;

fn die_maker(code: [u8; 2]) -> Option<&'static str> {
    Some(match u16::from_be_bytes(code) {
        0x80CE => "Samsung",
        0x80AD => "SK Hynix",
        0x802C => "Micron",
        0x830B => "Nanya",
        0x8A91 => "CXMT",
        0x859B => "Crucial",
        0x04CD => "G.Skill",
        0x029E => "Corsair",
        0x0198 => "Kingston",
        _ => return None,
    })
}

/// The timings that a module promises, in nanoseconds.
struct Profile {
    clock: f64,
    cl: f64,
    rcd: f64,
    rp: f64,
    ras: f64,
    rc: f64,
    volts: String,
}

impl Profile {
    fn section(&self, title: String) -> Option<Section> {
        if !(self.clock > 0.3 && self.clock < 2.0) {
            return None;
        }
        let ticks = |t: f64| (t / self.clock + 0.974) as u32; // the JEDEC way of rounding up
        let rate = (2000.0 / self.clock / 100.0 * 3.0).round_ties_even() * 100.0 / 3.0;
        let mut s = Section::new(title);
        s.add("Speed", format!("DDR4-{}", rate as u32));
        s.add("Timings (CL-RCD-RP-RAS-RC)", [self.cl, self.rcd, self.rp, self.ras, self.rc].map(|t| ticks(t).to_string()).join("-"));
        s.add("Time to first word", format!("{:.2} ns", f64::from(ticks(self.cl)) * self.clock));
        s.add("Voltage", &self.volts);
        Some(s)
    }
}

/// The timings a DDR4 module was sold with, from its own memory chip (SPD). Not necessarily the ones in use.
pub(super) fn ddr4_chip(raw: &[u8]) -> Vec<Section> {
    if raw.len() < 384 || raw[2] != 0x0C {
        return vec![];
    }
    let ns = |coarse: u32, fine: u8| f64::from(coarse) * 0.125 + f64::from(fine as i8) * 0.001;
    let long = |high: u8, low: u8| u32::from(high) << 8 | u32::from(low);
    let b = |at: usize| u32::from(raw[at]);
    let mut chip = Section::new("From the module's own chip");
    let (year, week) = (format!("{:02x}", raw[323]), format!("{:02x}", raw[324]));
    if let (Ok(_), Ok(week @ 1..=53)) = (year.parse::<u8>(), week.parse::<u8>()) {
        chip.add("Made in", format!("week {week} of 20{year}"));
    }
    chip.add("Memory chips made by", die_maker([raw[350], raw[351]]));
    let part: String = raw[329..349].iter().filter(|b| b.is_ascii()).map(|b| char::from(*b)).collect();
    chip.add("Part number", part.trim_matches(['\0', ' ']));
    chip.add("Ranks", (b(12) >> 3 & 7) + 1);
    chip.add("Chip width", format!("x{}", 4 << (b(12) & 7)));
    chip.add("Error correction (ECC)", yes(b(13) >> 3 & 1 == 1));
    let standard = Profile {
        clock: ns(b(18), raw[125]),
        cl: ns(b(24), raw[123]),
        rcd: ns(b(25), raw[122]),
        rp: ns(b(26), raw[121]),
        ras: ns(long(raw[27] & 15, raw[28]), 0),
        rc: ns(long(raw[27] >> 4, raw[29]), raw[120]),
        volts: "1.20 V".into(),
    };
    let mut out = vec![Some(chip), standard.section("Standard profile (JEDEC)".into())];
    if raw.len() >= 512 && raw[384..386] == [0x0c, 0x4a] {
        for (n, at) in [(1, 393), (2, 440)].into_iter().filter(|(n, _)| raw[386] >> (n - 1) & 1 == 1) {
            let x = &raw[at..at + 47];
            let profile = Profile {
                clock: ns(x[3].into(), x[38]),
                cl: ns(x[8].into(), x[37]),
                rcd: ns(x[9].into(), x[36]),
                rp: ns(x[10].into(), x[35]),
                ras: ns(long(x[11] & 15, x[12]), 0),
                rc: ns(long(x[11] >> 4, x[13]), x[34]),
                volts: format!("{:.2} V", f64::from(x[0] >> 7) + f64::from(x[0] & 0x7F) / 100.0),
            };
            out.push(profile.section(format!("XMP profile {n}")));
        }
    }
    out.into_iter().flatten().filter(|s| !s.rows.is_empty()).collect()
}

/// systemd reads the board's list at start-up, so this usually works without a password.
pub fn memory_slots(dmi: Option<&str>, udev: &str) -> Vec<Slot> {
    let slots: Vec<Slot> = dmi_blocks(dmi.unwrap_or_default()).into_iter().filter(|b| b.kind == 17).map(|b| b.rows.into_iter().collect()).collect();
    if !slots.is_empty() {
        return slots;
    }
    const NAMES: [(&str, &str); 17] = [
        ("LOCATOR", "Locator"),
        ("BANK_LOCATOR", "Bank Locator"),
        ("SIZE", "Size"),
        ("FORM_FACTOR", "Form Factor"),
        ("TYPE", "Type"),
        ("TYPE_DETAIL", "Type Detail"),
        ("SPEED_MTS", "Speed"),
        ("CONFIGURED_SPEED_MTS", "Configured Memory Speed"),
        ("MANUFACTURER", "Manufacturer"),
        ("SERIAL_NUMBER", "Serial Number"),
        ("PART_NUMBER", "Part Number"),
        ("RANK", "Rank"),
        ("MINIMUM_VOLTAGE", "Minimum Voltage"),
        ("MAXIMUM_VOLTAGE", "Maximum Voltage"),
        ("CONFIGURED_VOLTAGE", "Configured Voltage"),
        ("TOTAL_WIDTH", "Total Width"),
        ("DATA_WIDTH", "Data Width"),
    ];
    let props: HashMap<&str, &str> = udev.lines().filter_map(|line| line.split_once('=')).collect();
    let many = props.get("MEMORY_ARRAY_NUM_DEVICES").and_then(|n| n.parse::<u16>().ok()).unwrap_or(0);
    let slot = |n: u16| {
        let says = |key: &str| props.get(format!("MEMORY_DEVICE_{n}_{key}").as_str()).copied().unwrap_or_default();
        let empty = says("PRESENT") == "0";
        let value = |key: &str| {
            let value = Some(says(key)).filter(|v| !matches!(*v, "" | "0"))?;
            Some(match key {
                "SIZE" if empty => return None,
                "SIZE" => human(value.parse::<u64>().ok()?),
                _ if key.ends_with("_MTS") => format!("{value} MT/s"),
                _ if key.ends_with("VOLTAGE") => format!("{value} V"),
                _ if key.ends_with("WIDTH") => format!("{value} bits"),
                _ => value.into(),
            })
        };
        NAMES.iter().filter_map(|(key, name)| Some((String::from(*name), value(key)?))).collect()
    };
    (0..many).map(slot).collect()
}

pub fn filled(slot: &Slot) -> bool {
    slot.get("Size").is_some_and(|size| !size.is_empty() && !size.contains("No Module"))
}

/// /proc/meminfo in bytes.
pub fn meminfo(pc: &Pc) -> HashMap<String, u64> {
    let line = |line: &str| {
        let (name, value) = line.split_once(':')?;
        Some((name.to_string(), value.trim().strip_suffix(" kB")?.parse::<u64>().ok()?.saturating_mul(1024)))
    };
    pc.read("/proc/meminfo").unwrap_or_default().lines().filter_map(line).collect()
}

/// A partition, a file or a part of the memory that is used as swap space now.
#[derive(Debug, Clone, PartialEq)]
pub struct SwapPlace {
    pub path: PathBuf,
    pub file: bool,
    pub size: u64,
    pub used: u64,
    pub priority: String,
}

impl SwapPlace {
    /// The name of the device in the memory that holds it compressed.
    pub fn zram(&self) -> Option<&str> {
        self.path.to_str()?.strip_prefix("/dev/").filter(|name| name.starts_with("zram"))
    }
}

/// From /proc/swaps, sizes in bytes.
pub fn swap_places(pc: &Pc) -> Vec<SwapPlace> {
    let table = fs::read(pc.path("/proc/swaps")).unwrap_or_default();
    let place = |row: &[u8]| {
        let mut words = row.split(u8::is_ascii_whitespace).filter(|w| !w.is_empty());
        let path = PathBuf::from(OsString::from_vec(bytes_without_escapes(words.next()?)));
        let file = words.next()? == b"file";
        let mut rest = words.map(String::from_utf8_lossy);
        let mut size = || rest.next().and_then(|n| n.parse::<u64>().ok()).unwrap_or(0).saturating_mul(1024);
        Some(SwapPlace { path, file, size: size(), used: size(), priority: rest.next().unwrap_or_default().into_owned() })
    };
    table.split(|b| *b == b'\n').skip(1).filter_map(place).collect()
}

fn overview(pc: &Pc, facts: &Facts, slots: &[Slot]) -> Page {
    let mem = meminfo(pc);
    let get = |name: &str| mem.get(name).copied();
    let mut page = Page::new("Memory", "Overview");
    let s = page.section("Memory");
    s.add("Usable by Linux", get("MemTotal").map(human));
    s.add("Free for programs", get("MemAvailable").map(human));
    s.add("File cache", get("Cached").map(|n| human(n + get("Buffers").unwrap_or(0))));
    s.add("Slots", (!slots.is_empty()).then(|| format!("{}, {} filled", slots.len(), slots.iter().filter(|x| filled(x)).count())));
    for (name, value) in facts.udev.lines().filter_map(|line| line.split_once('=')) {
        match name {
            "MEMORY_ARRAY_MAX_CAPACITY" => s.add("Most the board takes", value.parse::<u64>().ok().map(human)),
            "MEMORY_ARRAY_EC_TYPE" => s.add("Error correction (ECC)", value),
            _ => {}
        }
    }
    for block in dmi_blocks(facts.dmi().unwrap_or_default()).iter().filter(|b| b.kind == 16) {
        if s.value("Most the board takes").is_none() {
            s.add("Most the board takes", block.rows.iter().find(|(n, _)| n == "Maximum Capacity").map(|(_, v)| v));
        }
    }
    s.add("Timings in use", "Not available: Linux can't read them. See the profiles of each module for what it was sold with");

    let s = page.section("Swap");
    let whole = get("SwapTotal");
    s.add("Size", whole.map(human));
    s.add("Used", whole.map(|n| human(n.saturating_sub(get("SwapFree").unwrap_or(0)))));
    for place in swap_places(pc) {
        let name = place.path.to_string_lossy();
        let kind = match place.file {
            _ if place.zram().is_some() => "compressed memory (zram)",
            true => "file",
            false => "partition",
        };
        s.add(&*name, format!("{kind}, {}, priority {}", human(place.size), place.priority));
    }
    s.add("Swappiness", pc.word("/proc/sys/vm/swappiness"));
    let s = page.section("Large pages");
    s.add("Transparent large pages", chosen(&pc.word("/sys/kernel/mm/transparent_hugepage/enabled")));
    page
}

/// The one in brackets: "madvise" of "always [madvise] never"
pub(super) fn chosen(choices: &str) -> Option<&str> {
    choices.split_once('[')?.1.split_once(']').map(|(name, _)| name)
}

fn slot_page(n: usize, slot: &Slot, slots: &[Slot]) -> Page {
    /// Names in the text of the board, and how they are called here.
    const ROWS: [(&str, &str); 17] = [
        ("Size", word!("Size")),
        ("Type", word!("Type")),
        ("Form Factor", word!("Form Factor")),
        ("Configured Memory Speed", word!("Speed in use")),
        ("Speed", word!("Speed the module reports")),
        ("Manufacturer", word!("Maker")),
        ("Part Number", word!("Part Number")),
        ("Serial Number", word!("Serial Number")),
        ("Rank", word!("Ranks")),
        ("Configured Voltage", word!("Configured Voltage")),
        ("Minimum Voltage", word!("Minimum Voltage")),
        ("Maximum Voltage", word!("Maximum Voltage")),
        ("Data Width", word!("Data Width")),
        ("Total Width", word!("Total Width")),
        ("Type Detail", word!("Type Detail")),
        ("Locator", word!("Slot")),
        ("Bank Locator", word!("Bank")),
    ];
    let get = |name: &str| slot.get(name).map(String::as_str).unwrap_or_default();
    let mut name = if get("Locator").is_empty() { format!("Slot {n}") } else { get("Locator").into() };
    let same = slots.iter().filter(|x| x.get("Locator") == slot.get("Locator")).count();
    if same > 1 && !get("Bank Locator").is_empty() {
        name = format!("{} {name}", get("Bank Locator")); // some boards call every slot "DIMM 0"
    }
    let full = filled(slot);
    let mut page = Page::new("Memory", format!("{name}: {}", if full { get("Size") } else { "empty" }));
    let s = page.section(if full { "Module" } else { "Empty slot" });
    for (key, title) in ROWS.into_iter().filter(|(key, _)| full || key.ends_with("Locator")) {
        let value = get(key);
        match key {
            _ if filler(value) => {}
            "Serial Number" => s.add_private(title, value),
            _ => s.add(title, value),
        }
    }
    page
}

/// The number of a module that its chip has on the wire: 1 for "1-0050"
fn module_number(chip: &Path) -> Option<i64> {
    i64::from_str_radix(name_of(chip).split('-').nth(1)?, 16).ok().map(|at| at - 0x50 + 1)
}

pub fn memory_pages(pc: &Pc, facts: &Facts) -> Vec<Page> {
    let slots = memory_slots(facts.dmi(), &facts.udev);
    let mut page = overview(pc, facts, &slots);
    if slots.is_empty() {
        let why = if facts.root.is_none() { PASSWORD } else { word!("The BIOS doesn't list them") };
        page.section("Modules").add("Size, speed, maker and part number", why);
    }
    let mut pages = vec![page];
    pages.extend(slots.iter().enumerate().map(|(n, slot)| slot_page(n + 1, slot, &slots)));

    let mut chips = Page::new("Memory", "Profiles of the modules");
    for chip in pc.list("/sys/bus/i2c/drivers/ee1004") {
        let (Some(at), Ok(raw)) = (module_number(&chip), std::fs::read(chip.join("eeprom"))) else { continue };
        chips.sections.extend(ddr4_chip(&raw).into_iter().map(|part| Section { title: format!("Module {at}: {}", part.title), ..part }));
    }
    if chips.sections.is_empty() {
        let newer = pc.list("/sys/bus/i2c/drivers/spd5118").iter().any(|chip| module_number(chip).is_some());
        let why = if newer {
            word!("Not available: this app can only read the profiles of DDR4 modules")
        } else {
            word!("Not available: the driver for the modules' own chips isn't active on this PC")
        };
        chips.section("Rated speeds and timings").add("Profiles", why);
    }
    pages.push(chips);
    pages
}
