// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The live values: temperatures, fans, clocks, power, loads and traffic, with the lowest and highest of each.

use std::collections::{BTreeMap, HashMap};

use super::*;
use crate::loads::STALE;
use crate::{nvml, tr};

#[derive(Debug, Clone, PartialEq)]
pub struct Sensor {
    pub group: String,
    pub name: String,
    pub value: f64,
    pub unit: &'static str,
    pub note: String,
    pub low: f64,
    pub high: f64,
}

impl Sensor {
    pub fn new(group: impl Into<String>, name: impl Into<String>, value: f64, unit: &'static str) -> Sensor {
        Sensor { group: group.into(), name: name.into(), value, unit, note: String::new(), low: value, high: value }
    }

    /// One of its values with its unit: "35.1 W"
    pub fn show(&self, value: f64) -> String {
        let digits = match self.unit {
            "V" => 3,
            "A" => 2,
            "°C" | "W" | "MB/s" | "GB" => 1,
            _ => 0,
        };
        format!("{} {}", grouped(value, digits), self.unit)
    }
}

/// What a file such as temp1_input measures: its unit, what one of that unit is in the file, and a name for when the driver has none.
fn kind_of(kind: &str) -> Option<(&'static str, f64, &'static str)> {
    Some(match kind {
        "temp" => ("°C", 1000.0, word!("Temperature")),
        "fan" => ("RPM", 1.0, word!("Fan")),
        "in" => ("V", 1000.0, word!("Voltage")),
        "curr" => ("A", 1000.0, word!("Current")),
        "power" => ("W", 1e6, word!("Power")),
        "freq" => ("MHz", 1e6, word!("Clock")),
        _ => return None,
    })
}

/// "temp1_input" as ("temp", "1", "input")
fn measured(file: &str) -> Option<(&str, &str, &str)> {
    let (what, end) = file.split_once('_').filter(|(_, end)| matches!(*end, "input" | "average"))?;
    let kind = what.trim_end_matches(|c: char| c.is_ascii_digit());
    let n = what.get(kind.len()..).filter(|n| !n.is_empty())?;
    Some((kind, n, end))
}

fn group_of(chip: &str, folder: &Path) -> String {
    match chip {
        "k10temp" | "zenpower" | "coretemp" | "cpu_thermal" | "soc_thermal" => word!("Processor").into(),
        "amdgpu" => word!("Graphics (AMD)").into(),
        "nouveau" => word!("Graphics (NVIDIA)").into(),
        "jc42" | "spd5118" => word!("Memory module").into(),
        "acpitz" => word!("Motherboard (ACPI)").into(),
        "iwlwifi_1" => word!("Wi-Fi").into(),
        "" => name_of(folder),
        _ if ["nct", "it8", "f7", "w83", "asus", "gigabyte", "msi"].iter().any(|start| chip.starts_with(start)) => format!("Motherboard ({chip})"),
        _ => zone(chip).map_or(chip.into(), |place| format!("Processor ({place})")),
    }
}

/// Reads the live values and remembers the lowest and highest of each.
#[derive(Default)]
pub struct Sensors {
    seen: HashMap<(String, String), (f64, f64)>,
    /// Each thread of the processor: when it was last read, for how long it had nothing to do, and the time in all.
    before: HashMap<String, (f64, f64, f64)>,
    /// Counters, and when each was last read: the energy meter isn't asked while the admin helper is busy.
    counted: HashMap<String, (f64, f64)>,
    resting: HashMap<PathBuf, (f64, Option<i64>)>,
    /// Cards that could turn themselves off and had nothing to do: when each was asked, and what it said.
    idle: HashMap<PathBuf, (f64, Vec<Sensor>)>,
    cards: nvml::Cards,
    /// What each of those is called here: its address, its name, and its number among those with this name.
    called: BTreeMap<String, (String, usize)>,
}

/// How long such a card is left alone, in seconds.
const REST: f64 = 30.0;

impl Sensors {
    /// Lets go of the graphics cards, so that they can turn themselves off while nobody looks. The lowest and highest stay.
    pub fn close(&mut self) {
        self.cards.close();
    }

    /// How much a counter grew each second. None the first time, after a break, and when it began again. Each has its own time, as in the Task
    /// Manager: what comes before it can take long.
    fn rate(&mut self, pc: &Pc, key: String, total: f64) -> Option<f64> {
        let now = pc.steady();
        let (when, last) = self.counted.insert(key, (now, total))?;
        (now > when && now - when <= STALE && total >= last).then(|| (total - last) / (now - when))
    }

    /// A hard disk that is asked every two seconds never rests.
    fn rarely(&mut self, pc: &Pc, file: &Path) -> Option<i64> {
        let now = pc.steady();
        if let Some((_, value)) = self.resting.get(file).filter(|(when, _)| now - when <= 600.0) {
            return *value;
        }
        let value = number(file);
        self.resting.insert(file.into(), (now, value));
        value
    }

    /// power asks the admin helper for the processor's energy meter, which only root may read.
    pub fn read(&mut self, pc: &Pc, power: Option<&mut dyn FnMut() -> Vec<String>>) -> Vec<Sensor> {
        let mut found = self.processor(pc);
        found.extend(self.chips(pc));
        found.extend(self.nvidia(pc));
        found.extend(self.traffic(pc));
        found.extend(self.energy(pc, &power.map(|ask| ask()).unwrap_or_default()));

        // Two chips can use the same name for different things
        let mut names: HashMap<(String, String), usize> = HashMap::new();
        let mut order: Vec<String> = vec![];
        for s in &mut found {
            let n = names.entry((s.group.clone(), s.name.clone())).or_default();
            *n += 1;
            if *n > 1 {
                s.name = format!("{} {n}", s.name);
            }
            let (low, high) = self.seen.entry((s.group.clone(), s.name.clone())).or_insert((s.value, s.value));
            (*low, *high) = (low.min(s.value), high.max(s.value));
            (s.low, s.high) = (*low, *high);
            if !order.contains(&s.group) {
                order.push(s.group.clone());
            }
        }
        found.sort_by_key(|s| order.iter().position(|g| *g == s.group));
        found
    }

    fn energy(&mut self, pc: &Pc, lines: &[String]) -> Vec<Sensor> {
        let mut out = vec![];
        let mut used: BTreeMap<&str, usize> = BTreeMap::new();
        for line in lines {
            let Some((name, joules)) = line.rsplit_once(' ') else { continue };
            let n = used.entry(name).or_default(); // with two processors, "dram" is there twice
            let key = format!("energy {name} {n}");
            *n += 1;
            let Some(watts) = joules.parse::<u64>().ok().and_then(|j| self.rate(pc, key, j as f64 / 1e6)) else { continue };
            let title = if name.starts_with("package") { word!("Power (whole chip)").into() } else { format!("Power ({name})") };
            out.push(Sensor::new("Processor", title, watts, "W"));
        }
        out
    }

    fn processor(&mut self, pc: &Pc) -> Vec<Sensor> {
        let mut out = vec![];
        for line in pc.read("/proc/stat").unwrap_or_default().lines().map_while(|line| line.strip_prefix("cpu")) {
            let mut parts = line.split(' ');
            let thread = parts.next().unwrap_or_default();
            let t: Vec<f64> = parts.filter(|n| !n.is_empty()).map_while(|n| n.parse().ok()).collect();
            if t.len() < 5 {
                continue;
            }
            let (idle, total) = (t[3] + t[4], t.iter().take(8).sum::<f64>());
            let now = pc.steady();
            let last = self.before.insert(thread.into(), (now, idle, total));
            // the mean of a long break isn't the load of now
            let Some((_, last_idle, last_total)) = last.filter(|(when, _, last)| now - when <= STALE && total > *last) else { continue };
            // The time that it waits for a disk can go back a little
            let load = (100.0 * (1.0 - (idle - last_idle) / (total - last_total))).clamp(0.0, 100.0);
            out.push(match thread {
                "" => Sensor::new("Processor", "Load", load, "%"),
                n => Sensor::new("Processor load", format!("Thread {n}"), load, "%"),
            });
        }
        let mut clocks = vec![];
        for ((socket, core), threads) in cores(pc) {
            let khz = threads.first().and_then(|t| some_number(&t.join("cpufreq/scaling_cur_freq")));
            let socket = if socket != 0 { format!("Socket {socket} ") } else { String::new() };
            clocks.extend(khz.map(|khz| Sensor::new("Processor clocks", format!("{socket}Core {core}"), khz as f64 / 1000.0, "MHz")));
        }
        if let Some(most) = clocks.iter().map(|c| c.value).reduce(f64::max) {
            let average = clocks.iter().map(|c| c.value).sum::<f64>() / clocks.len() as f64;
            let at = out.len().min(1);
            out.insert(at, Sensor::new("Processor", "Average clock", average, "MHz"));
            out.insert(at + 1, Sensor::new("Processor", "Fastest core", most, "MHz"));
        }
        out.extend(clocks);
        out
    }

    fn chips(&mut self, pc: &Pc) -> Vec<Sensor> {
        let real = |path: PathBuf| path.canonicalize().ok();
        let block = pc.path("/sys/block");
        let drives: HashMap<PathBuf, String> =
            drive_names(pc).into_iter().filter_map(|(name, label)| Some((real(block.join(name).join("device"))?, label))).collect();
        let mut out = vec![];
        let mut used: HashMap<String, usize> = HashMap::new();
        for h in folder(&pc.path("/sys/class/hwmon")) {
            let chip = text(&h.join("name"));
            // each has its number, also while one before it isn't asked
            let mut group = if matches!(chip.as_str(), "nvme" | "drivetemp") {
                let model = Some(text(&h.join("device/model"))).filter(|m| !m.is_empty());
                real(h.join("device")).and_then(|place| drives.get(&place).cloned()).or(model).unwrap_or("Drive".into())
            } else {
                group_of(&chip, &h)
            };
            let n = used.entry(group.clone()).or_default();
            *n += 1;
            if *n > 1 {
                group = format!("{group} {n}");
            }
            let graphics = matches!(chip.as_str(), "amdgpu" | "radeon" | "nouveau" | "xe" | "i915");
            if graphics && !matches!(text(&h.join("device/power/runtime_status")).as_str(), "active" | "unsupported" | "") {
                continue; // it is off to save power, and a question would turn it on
            }
            // The second card of a laptop never rests when it is asked all the time
            if let Some((_, said)) = self.idle.get(&h).filter(|(when, _)| graphics && pc.steady() - when < REST) {
                out.extend(said.iter().cloned());
                continue;
            }
            let rests = graphics && may_turn_off(&h.join("device")) && number(&h.join("device/gpu_busy_percent")).is_none_or(|busy| busy == 0);
            let start = out.len();
            let spins = chip == "drivetemp" && folder(&h.join("device/block")).iter().any(|b| text(&b.join("queue/rotational")) != "0");
            for f in folder(&h) {
                let file = name_of(&f);
                let Some((kind, n, end)) = measured(&file) else { continue };
                let Some((unit, scale, word)) = kind_of(kind) else { continue };
                if end == "average" && h.join(format!("{kind}{n}_input")).exists() {
                    continue;
                }
                let Some(raw) = (if spins { self.rarely(pc, &f) } else { number(&f) }) else { continue };
                let value = raw as f64 / scale;
                if kind == "temp" && !(value > -40.0 && value < 127.0) {
                    continue; // nothing is connected to this input
                }
                let label = text(&h.join(format!("{kind}{n}_label")));
                let mut s = Sensor::new(&group, named(&label).unwrap_or_else(|| format!("{word} {n}")), value, unit);
                let rarely = spins.then(|| word!("asked every 10 minutes").to_string());
                if kind == "temp" {
                    let limit = |end: &str, name: &str| {
                        let top = number(&h.join(format!("{kind}{n}_{end}")))? as f64 / scale;
                        (top > 0.0 && top < 150.0).then(|| format!("{name} {top:.0} {unit}"))
                    };
                    s.note = joined([limit("max", "limit"), limit("crit", "critical"), rarely.clone()].into_iter().flatten(), ", ");
                } else {
                    s.note = rarely.unwrap_or_default();
                }
                out.push(s);
            }
            self.idle.remove(&h);
            if rests {
                out[start..].iter_mut().for_each(|s| s.note = joined([s.note.as_str(), word!("Idle, asked every 30 seconds")], ", "));
                self.idle.insert(h, (pc.steady(), out[start..].to_vec()));
            }
        }
        out
    }

    fn nvidia(&mut self, pc: &Pc) -> Vec<Sensor> {
        let mut out = vec![];
        for card in self.cards.read(pc) {
            // one that sleeps isn't in the list, and must not give its name to another one
            let same = self.called.values().filter(|(name, _)| *name == card.name).count();
            let (_, n) = self.called.entry(card.address.clone()).or_insert_with(|| (card.name.clone(), same + 1));
            let group = if *n > 1 { format!("{} {n}", card.name) } else { card.name.clone() };
            let whole = |n: Option<u32>| n.map(f64::from);
            let mut rows: Vec<(String, Option<f64>, &'static str)> = vec![("Temperature".into(), whole(card.heat), "°C")];
            for (n, (percent, _)) in card.fans.iter().enumerate() {
                rows.push((if n == 0 { "Fan".into() } else { format!("Fan {}", n + 1) }, Some(f64::from(*percent)), "%"));
            }
            rows.extend([
                ("Power".into(), card.power, "W"),
                ("Power limit".into(), card.power_limit, "W"),
                ("Core clock".into(), whole(card.clock), "MHz"),
                ("Memory clock".into(), whole(card.memory_clock), "MHz"),
                ("Load".into(), whole(card.busy), "%"),
                ("Memory controller load".into(), whole(card.memory_busy), "%"),
                ("Memory in use".into(), card.used.map(|n| n as f64 / f64::from(1 << 30)), "GB"),
            ]);
            for (title, value, unit) in rows {
                let Some(value) = value else { continue };
                let note = if card.rests { word!("Idle, asked every 30 seconds") } else { "" };
                out.push(Sensor { note: note.into(), ..Sensor::new(&group, title, value, unit) });
            }
        }
        out
    }

    fn traffic(&mut self, pc: &Pc) -> Vec<Sensor> {
        let mut out = vec![];
        for (disk, name) in drive_names(pc) {
            let stat = text(&pc.path("/sys/block").join(&disk).join("stat"));
            let t: Vec<f64> = stat.split_whitespace().map_while(|n| n.parse().ok()).collect();
            for (title, at) in [("Reading", 2), ("Writing", 6)] {
                let rate = t.get(at).and_then(|n| self.rate(pc, format!("{disk} {at}"), n * 512.0 / 1e6));
                out.extend(rate.map(|r| Sensor::new(&name, title, r, "MB/s")));
            }
        }
        for n in folder(&pc.path("/sys/class/net")) {
            // Drivers of modems and phones never say "up"
            if !n.join("device").exists() || !matches!(text(&n.join("operstate")).as_str(), "up" | "unknown") {
                continue;
            }
            let card = name_of(&n);
            for (title, key) in [("Receiving", "rx_bytes"), ("Sending", "tx_bytes")] {
                let total = number(&n.join("statistics").join(key)).unwrap_or(0) as f64 / 1e6;
                let rate = self.rate(pc, format!("{card} {key}"), total);
                out.extend(rate.map(|r| Sensor::new(format!("Network ({card})"), title, r, "MB/s")));
            }
        }
        out
    }
}

/// What a driver calls a value, in words that say more. None: it has no name.
fn named(label: &str) -> Option<String> {
    let chiplet = label.strip_prefix("Tccd").filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    Some(match label {
        "" => return None,
        "Composite" => "Temperature".into(),
        "Tctl" | "Tdie" => format!("Temperature ({label})"),
        _ => chiplet.map_or(label.into(), |n| format!("Chiplet {n} ({label})")),
    })
}

/// Why fans and voltages may be absent. "" when they are there, and on a PC that doesn't even say which board it has.
pub fn missing_sensors(pc: &Pc, sensors: &[Sensor]) -> String {
    let there = sensors.iter().any(|s| s.group.starts_with("Motherboard (") && matches!(s.unit, "RPM" | "V"));
    if there || !pc.exists("/sys/class/dmi/id/board_name") {
        return String::new();
    }
    tr!("Fan speeds and board voltages: not available, because no driver for the motherboard's sensor chip is active. \
         On many boards that is \"nct6775\" or \"it87\". This app doesn't load drivers.")
}
