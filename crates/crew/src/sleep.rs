// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Sleep: when the PC slept and what woke it, what may wake it, and what a graphics card of NVIDIA needs for it. What keeps it awake is in `energy`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crew_base::text::{as_local, now, printable};
#[doc(hidden)]
pub use crew_base::wake::made_up;
use crew_base::wake::{self, LET, RULES, SAVERS};
pub use crew_base::wake::{Bus, GRAPHICS, Known, Waker, gone};
use serde_json::Value;

use crate::hwinfo::{Names, Pci, pci_devices};
use crate::pc::Pc;
use crate::step::Fix;
use crate::system::has_systemd;
use crate::tr;

/// systemd's own numbers for what it writes down before and after.
const BEFORE: &str = "MESSAGE_ID=6bbd95ee977941e497c48be27c254128";
const AFTER: &str = "MESSAGE_ID=8811e6df2a8e40f58a94cea26f8ebf14";

/// Below this, it hardly slept at all, in seconds.
pub const SHORT: f64 = 60.0;

/// One time that the PC slept, or should have.
#[derive(Debug, Clone, PartialEq)]
pub struct Slept {
    pub from: f64,
    /// None: it never came back, and was switched on again.
    pub to: Option<f64>,
    /// It couldn't go to sleep at all.
    pub failed: bool,
    /// It was saved to the disk and off meanwhile.
    pub hibernated: bool,
    /// By the clock that stands still meanwhile, in thousandths of a second. Only of this start of the PC.
    clock: Option<(u64, u64)>,
}

impl Slept {
    pub fn long(&self) -> Option<f64> {
        self.to.map(|to| (to - self.from).max(0.0))
    }
}

/// The records of the last weeks, the newest first. None: they can't be read.
pub fn slept(pc: &Pc) -> Option<Vec<Slept>> {
    let fields = "--output-fields=MESSAGE_ID,SLEEP,PRIORITY,_BOOT_ID,_SOURCE_REALTIME_TIMESTAMP";
    let (code, out) = pc.run_for(30.0, ["journalctl", "-q", "--no-pager", "-o", "json", fields, "--since=-30days", BEFORE, AFTER]);
    let boot = pc.word("/proc/sys/kernel/random/boot_id").replace('-', "");
    // without a single record, it says the same as when it may not look: 1, or 0 with systemd 255 and newer
    let read = if out.trim().is_empty() { code <= 1 && may_read_log(pc) } else { code == 0 };
    read.then(|| records(&out, &boot))
}

/// The system's own log, and not only what the user's programs wrote.
fn may_read_log(pc: &Pc) -> bool {
    let (code, out) = pc.run_for(20.0, ["journalctl", "-q", "--no-pager", "-o", "cat", "-n", "1", "_PID=1"]);
    code == 0 && !out.trim().is_empty()
}

fn records(out: &str, this_boot: &str) -> Vec<Slept> {
    let mut all: Vec<Slept> = vec![];
    let mut open: Option<(String, u64)> = None; // the start of the PC in which the last one began, and its clock
    for line in out.lines() {
        let Ok(row) = serde_json::from_str::<Value>(line) else { continue };
        let word = |name: &str| row[name].as_str().unwrap_or_default();
        let number = |name: &str| word(name).parse::<f64>().ok();
        let Some(at) = number("_SOURCE_REALTIME_TIMESTAMP").or_else(|| number("__REALTIME_TIMESTAMP")).map(|us| us / 1e6) else { continue };
        let clock = number("__MONOTONIC_TIMESTAMP").map_or(0, |us| (us / 1e3) as u64);
        let boot = word("_BOOT_ID");
        if word("MESSAGE_ID") == BEFORE.trim_start_matches("MESSAGE_ID=") {
            all.push(Slept { from: at, to: None, failed: false, hibernated: word("SLEEP") == "hibernate", clock: None });
            open = Some((boot.to_string(), clock));
        } else if let (Some((began, start)), Some(last)) = (open.take().filter(|(began, _)| began == boot), all.last_mut()) {
            last.to = Some(at);
            last.failed = number("PRIORITY").is_some_and(|n| n <= 4.0);
            last.clock = (began == this_boot).then_some((start, clock));
        }
    }
    // it goes to sleep right now, or this app was started before it did
    if open.is_some_and(|(boot, _)| boot == this_boot) {
        all.pop();
    }
    all.reverse();
    all
}

/// What can wake a PC, in the order in which it is the likeliest reason when Linux noted more than one at the same moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sort {
    /// It only stirs when the time that was set has come.
    Clock,
    Input,
    /// Some firmware also reports it when something else woke the PC.
    Button,
    Device,
    /// Things that also stir because the PC wakes up.
    Power,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Woke {
    pub name: String,
    pub sort: Sort,
    /// Its folder in /sys.
    pub place: String,
}

/// The lists with the names of devices are large, so they are only read once.
struct Titles<'a> {
    pc: &'a Pc,
    pci: Vec<Pci>,
    usb: Names,
}

impl<'a> Titles<'a> {
    fn new(pc: &'a Pc) -> Titles<'a> {
        Titles { pc, pci: pci_devices(pc, &Names::read(pc, "pci.ids")), usb: Names::read(pc, "usb.ids") }
    }

    fn usb(&self, folder: &str) -> Option<String> {
        let word = |file: &str| self.pc.word(format!("{folder}/{file}"));
        let (maker, product) = (word("idVendor"), word("idProduct"));
        if maker.is_empty() {
            return None;
        }
        let own = [word("manufacturer"), word("product")];
        // some write their maker into the name of the product, too
        let own = if own[1].starts_with(&own[0]) { own[1].clone() } else { own.join(" ") };
        let own = printable(own.trim(), 80);
        if !own.is_empty() {
            return Some(own);
        }
        let known = [self.usb.vendor(&maker), self.usb.device(&maker, &product)];
        Some(if known[1].is_some() { known.into_iter().flatten().collect::<Vec<_>>().join(" ") } else { format!("{maker}:{product}") })
    }

    fn pci(&self, address: &str) -> Option<String> {
        self.pci.iter().find(|one| one.address() == address).map(|one| format!("{}: {}", one.kind_name, one.full()))
    }

    /// What people call the thing behind a folder in /sys.
    fn of(&self, folder: &Path) -> (String, Sort) {
        let shown = folder.display().to_string();
        let last = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let begins = |all: &[&str]| all.iter().any(|one| last.starts_with(one));
        match () {
            () if begins(&["LNXPWRBN", "PNP0C0C"]) => (tr!("the power button"), Sort::Button),
            () if begins(&["LNXSLPBN", "PNP0C0E"]) => (tr!("the sleep button"), Sort::Button),
            () if begins(&["PNP0C0D"]) => (tr!("the lid"), Sort::Input),
            () if begins(&["serio"]) => (tr!("the built-in keyboard or touchpad"), Sort::Input),
            () if begins(&["PNP0C0A", "ACPI0003"]) || shown.contains("/power_supply/") => (tr!("the battery or the charger"), Sort::Power),
            () if begins(&["PNP0C09"]) => (tr!("the built-in controller for keys, fans and battery"), Sort::Power),
            () if begins(&["alarmtimer", "rtc"]) || self.pc.list(format!("{shown}/rtc")).iter().any(|p| p.is_dir()) => {
                (tr!("the clock, at a time that a program had set"), Sort::Clock)
            }
            () => {
                if let Some(name) = self.usb(&shown) {
                    return (name, if is_input(self.pc, &shown) { Sort::Input } else { Sort::Device });
                }
                (self.pci(&last).unwrap_or(last), Sort::Device)
            }
        }
    }
}

/// Is it a keyboard, a mouse or something of that kind?
fn is_input(pc: &Pc, folder: &str) -> bool {
    pc.list(folder).iter().any(|part| pc.word(pc.shown(part).join("bInterfaceClass")) == "03")
}

/// What Linux noted between these two moments of the clock that stands still during sleep.
fn stirred(pc: &Pc, (from, to): (u64, u64)) -> Vec<Woke> {
    let mut found = vec![];
    for source in pc.list("/sys/class/wakeup") {
        let source = pc.shown(&source);
        let last: u64 = pc.word(source.join("last_change_ms")).parse().unwrap_or_default();
        let events: u64 = pc.word(source.join("event_count")).parse().unwrap_or_default();
        if events == 0 || last < from || last > to {
            continue;
        }
        let device = std::fs::canonicalize(pc.path(source.join("device"))).map(|real| pc.shown(&real));
        found.push((last, device.unwrap_or_else(|_| PathBuf::from(pc.word(source.join("name"))))));
    }
    if found.is_empty() {
        return vec![];
    }
    let titles = Titles::new(pc);
    let mut all: Vec<(Sort, u64, Woke)> = vec![];
    for (at, folder) in found {
        let (name, sort) = titles.of(&folder);
        if !all.iter().any(|(_, _, one)| one.name == name) {
            all.push((sort, at, Woke { name, sort, place: folder.display().to_string() }));
        }
    }
    all.sort_by_key(|(sort, at, _)| (*sort, *at));
    all.into_iter().map(|(_, _, one)| one).collect()
}

/// What the kernel wrote down about the last time.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Last {
    pub woke: Vec<Woke>,
    /// Why it didn't work, in the words of the kernel.
    pub errors: Vec<String>,
}

/// The lines after which the PC is awake again, although not everything in it.
const BACK: [&str; 3] = ["ACPI: PM: Low-level resume complete", "ACPI: PM: Waking up from system sleep state", "Timekeeping suspended for"];
const FAILED: [&str; 5] = ["failed to suspend", "Some devices failed", "processes failed after", "refusing to freeze", "aborting suspend"];

pub fn last(pc: &Pc, slept: &Slept) -> Last {
    let since = format!("--since=@{}", slept.from as i64 - 2);
    let fields = "--output-fields=MESSAGE,_SOURCE_MONOTONIC_TIMESTAMP";
    let (_, out) = pc.run_for(20.0, ["journalctl", "-b", "-k", "-q", "--no-pager", "-o", "json", fields, &since]);
    let mut last = Last::default();
    let (mut back, mut end) = (None, None);
    for line in out.lines() {
        let Ok(row) = serde_json::from_str::<Value>(line) else { continue };
        let (Some(text), Some(at)) = (row["MESSAGE"].as_str(), row["_SOURCE_MONOTONIC_TIMESTAMP"].as_str()) else { continue };
        let at = at.parse::<u64>().unwrap_or_default() / 1000;
        if text.starts_with("PM: suspend entry") || text.starts_with("PM: hibernation: hibernation entry") {
            (last.errors, back, end) = (vec![], None, None);
        } else if text.starts_with("PM: suspend exit") || text.starts_with("PM: hibernation: hibernation exit") {
            end = Some(at);
        } else if BACK.iter().any(|one| text.starts_with(one)) {
            back = back.or(Some(at));
        } else if FAILED.iter().any(|part| text.contains(part)) {
            last.errors.push(printable(text, 200));
        }
    }
    if let Some((from, to)) = slept.clock {
        // the clock of the kernel's lines can be another one, so only the time between two of them counts
        let from = match (back, end) {
            (Some(back), Some(end)) if back <= end => to.saturating_sub(end - back + 200).max(from),
            _ => from,
        };
        last.woke = stirred(pc, (from, to));
    }
    last
}

/// How often it worked since the PC was started, and what stood in the way the last time that it didn't.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Counted {
    pub worked: u64,
    pub failed: u64,
    pub by: String,
}

pub fn counted(pc: &Pc) -> Counted {
    let word = |file: &str| pc.word(format!("/sys/power/suspend_stats/{file}"));
    let number = |file: &str| word(file).parse().unwrap_or_default();
    Counted { worked: number("success"), failed: number("fail"), by: printable(&word("last_failed_dev"), 80) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Almost everything is off but the memory (S3).
    Deep,
    /// The processor only rests (s2idle).
    Light,
    /// This PC can't sleep, such as most virtual ones.
    Never,
}

/// What "sleep" means on this PC, and whether it could also do the other.
pub fn mode(pc: &Pc) -> (Mode, bool) {
    let states = pc.word("/sys/power/state");
    if !states.split_whitespace().any(|one| one == "mem") {
        return (Mode::Never, false);
    }
    let said = pc.word("/sys/power/mem_sleep");
    let both = said.contains("deep") && said.contains("s2idle");
    (if said.contains("[deep]") { Mode::Deep } else { Mode::Light }, both)
}

/// Something that may wake the PC, or that somebody could want to.
#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub waker: Waker,
    pub name: String,
    pub input: bool,
    /// It connects other devices with the processor.
    pub bridge: bool,
    /// This app keeps it from doing so, or lets it.
    pub ours: bool,
}

/// Keyboards and mice, and whatever else may do it now or has a rule from here.
pub fn devices(pc: &Pc) -> Vec<Device> {
    let (all, rules) = (wake::all(pc), wake::rules(pc));
    if all.is_empty() {
        return vec![];
    }
    let titles = Titles::new(pc);
    // what the firmware calls them, as in "GPP0	  S4	*enabled   pci:0000:00:01.1"
    let list = pc.read("/proc/acpi/wakeup").unwrap_or_default();
    let of_firmware = |address: &str| {
        let line = list.lines().find(|line| line.split_whitespace().any(|word| word.strip_prefix("pci:") == Some(address)))?;
        line.split_whitespace().next().map(|name| printable(name, 8))
    };
    let one = |waker: Waker| {
        let folder = waker.folder();
        let (input, ours) = (waker.known.bus == Bus::Usb && is_input(pc, &folder), rules.contains_key(&waker.known));
        if !waker.on && !ours && !input {
            return None;
        }
        let mut name = if waker.known.bus == Bus::Usb { titles.usb(&folder) } else { titles.pci(&waker.name) }.unwrap_or_else(|| waker.name.clone());
        if let Some(known) = of_firmware(&waker.name) {
            name += &format!(" ({known})");
        }
        let bridge = waker.known.bus == Bus::Pci && pc.word(format!("{folder}/class")).starts_with("0x06");
        Some(Device { name, waker, input, bridge, ours })
    };
    let mut found: Vec<Device> = all.into_iter().filter_map(one).collect();
    found.sort_by_key(|one| (!one.input, one.bridge, one.waker.known.bus));
    found
}

/// Lets it wake the PC, or keeps it from that. This holds after the next start, too.
pub fn let_wake(device: &Device, on: bool) -> Fix {
    let Waker { name, known, .. } = &device.waker;
    let title = if on { tr!("Let {name} wake the PC", name = device.name) } else { tr!("Keep {name} from waking the PC", name = device.name) };
    let file = format!("{}/{RULES}", crew_base::pads::RULES_FOLDER);
    let note = match (on, known.bus, device.input) {
        (true, ..) => {
            tr!("Using it, or what it does by itself, may then end the sleep. This is a rule in {file}, and it can be taken back here.", file)
        }
        (false, _, true) => tr!("The power button still wakes the PC. This is a rule in {file}, and it can be taken back here.", file),
        (false, Bus::Pci, _) => tr!(
            "Whatever is connected to it can't wake the PC any more either, such as keyboards at a USB controller, or another PC over the network. The power button still does. This is a rule in {file}, and it can be taken back here.",
            file
        ),
        _ => tr!("This is a rule in {file}, and it can be taken back here.", file),
    };
    let note = if known.bus == Bus::Usb {
        format!("{note}\n{}", tr!("This holds for all devices of this model, wherever they are plugged in."))
    } else {
        note
    };
    let word = if on { "on" } else { "off" };
    Fix { record: "tool".into(), ..Fix::admin(format!("{LET} {} {name} {} {word}", known.bus.word(), known.model()), title, note) }
}

/// Takes back what was set for devices that aren't here now.
pub fn forget_wake(gone: &[Known]) -> Fix {
    let note = tr!(
        "This is for devices of these models, which aren't connected now: {models}. If one of them comes back, it may wake the PC or not as Linux sees fit.",
        models = gone.iter().map(Known::model).collect::<Vec<_>>().join(", ")
    );
    Fix { record: "tool".into(), ..Fix::admin(wake::FORGET, tr!("Take back what was set for devices that aren't connected"), note) }
}

/// A timer that ends the sleep, and when it does so next, in the words of systemd.
#[derive(Debug, Clone, PartialEq)]
pub struct Alarm {
    pub unit: String,
    pub next: String,
}

/// Does the clock of the mainboard show the time of the place, as Windows wants it, and not that of Greenwich?
fn keeps_local_time(pc: &Pc) -> bool {
    pc.read("/etc/adjtime").is_some_and(|text| text.lines().nth(2).is_some_and(|line| line.trim() == "LOCAL"))
}

/// The timers of the system that wake the PC. When the clock would do so next: seconds since 1970.
/// No list: systemd didn't answer.
pub fn alarms(pc: &Pc) -> (Option<Vec<Alarm>>, Option<f64>) {
    let clock = pc.word("/sys/class/rtc/rtc0/wakealarm").parse::<f64>().ok().map(|at| if keeps_local_time(pc) { as_local(at) } else { at });
    let clock = clock.filter(|at| *at > now());
    if !has_systemd(pc) {
        return (Some(vec![]), clock);
    }
    let (code, out) = pc.run_for(20.0, ["systemctl", "show", "--property=Id,WakeSystem,NextElapseUSecRealtime,ActiveState", "*.timer"]);
    let one = |block: &str| {
        let all: BTreeMap<&str, &str> = block.lines().filter_map(|line| line.split_once('=')).collect();
        (all.get("WakeSystem") == Some(&"yes") && all.get("ActiveState") == Some(&"active"))
            .then(|| Alarm { unit: all["Id"].into(), next: all.get("NextElapseUSecRealtime").copied().unwrap_or_default().into() })
    };
    ((code == 0).then(|| out.split("\n\n").filter_map(one).collect()), clock)
}

/// What there is to say about an NVIDIA card and sleep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Graphics {
    /// It is set up, or needs nothing.
    Ready,
    /// The driver was told to save the memory of the card, but the services that ask it to are off. The PC then often can't sleep, or wakes up black.
    ServicesOff(Vec<String>),
}

/// None: there is no such driver at work.
pub fn graphics(pc: &Pc) -> Option<Graphics> {
    let said = pc.read("/proc/driver/nvidia/params")?;
    let set = |name: &str| said.lines().any(|line| line.split_once(':').is_some_and(|(one, value)| one == name && value.trim() == "1"));
    if !set("PreserveVideoMemoryAllocations") || set("UseKernelSuspendNotifiers") || !has_systemd(pc) {
        return Some(Graphics::Ready); // without the first one, or with the second one, the driver does it all by itself
    }
    let off = |unit: &&str| pc.run_for(10.0, ["systemctl", "is-enabled", unit]).1.trim() == "disabled";
    let off: Vec<String> = SAVERS.iter().filter(|unit| off(unit)).map(|unit| unit.to_string()).collect();
    Some(if off.is_empty() { Graphics::Ready } else { Graphics::ServicesOff(off) })
}

pub fn ready_graphics() -> Fix {
    let note = tr!(
        "nvidia-suspend, nvidia-hibernate and nvidia-resume come with the driver of NVIDIA. They save what is in the memory of the card before the PC sleeps, and bring it back afterwards. They only run at that moment."
    );
    Fix { record: "tool".into(), ..Fix::admin(GRAPHICS, tr!("Turn on the services with which NVIDIA cards sleep"), note) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;

    fn row(id: &str, at: u64, clock: u64, boot: &str, more: &str) -> String {
        let id = id.trim_start_matches("MESSAGE_ID=");
        format!(
            r#"{{"MESSAGE_ID":"{id}","_SOURCE_REALTIME_TIMESTAMP":"{at}000000","__REALTIME_TIMESTAMP":"{at}500000","__MONOTONIC_TIMESTAMP":"{clock}000","_BOOT_ID":"{boot}"{more}}}"#
        )
    }

    const FINE: &str = r#","PRIORITY":"6","SLEEP":"suspend""#;
    const BAD: &str = r#","PRIORITY":"3","SLEEP":"suspend""#;

    #[test]
    fn when_it_slept() {
        let out = [
            row(BEFORE, 1000, 5, "a", r#","PRIORITY":"6","SLEEP":"hibernate""#), // never came back
            row(BEFORE, 2000, 9_000, "b", FINE),
            row(AFTER, 9000, 11_000, "b", FINE),
            row(BEFORE, 9100, 20_000, "b", FINE),
            row(AFTER, 9101, 21_000, "b", BAD),
            "nonsense".into(),
            row(AFTER, 9102, 21_000, "b", FINE), // of one that nobody knows
            row(BEFORE, 9500, 30_000, "b", FINE),
        ];
        let all = records(&out.join("\n"), "b");
        let one = |from, to, failed, hibernated, clock| Slept { from, to, failed, hibernated, clock };
        assert_eq!(
            all,
            [
                one(9100.0, Some(9101.0), true, false, Some((20_000, 21_000))),
                one(2000.0, Some(9000.0), false, false, Some((9_000, 11_000))),
                one(1000.0, None, false, true, None),
            ]
        );
        assert_eq!(all[1].long(), Some(7000.0));
        assert_eq!(records(&out.join("\n"), "c")[0].to, None); // the last one of another start of the PC
    }

    #[test]
    fn a_log_that_may_not_be_read() {
        let home = Home::new();
        let none = home.pc.clone().programs(&[("journalctl", 1, ""), ("journalctl -q --no-pager -o cat", 0, "x")]);
        assert_eq!(slept(&none), Some(vec![]));
        for code in [0, 1] {
            let closed = home.pc.clone().programs(&[("journalctl", code, "")]);
            assert_eq!(slept(&closed), None);
        }
    }

    fn source(pc: &Pc, n: u32, device: &str, last: u64) {
        let folder = format!("/sys/class/wakeup/wakeup{n}");
        for (file, text) in [("name", "x".to_string()), ("event_count", "1".into()), ("last_change_ms", last.to_string())] {
            pc.put(&format!("{folder}/{file}"), text);
        }
        pc.put(&format!("{device}/uevent"), "");
        std::os::unix::fs::symlink(pc.path(device), pc.path(format!("{folder}/device"))).unwrap();
    }

    #[test]
    fn what_woke_it() {
        let home = Home::new();
        let pc = &home.pc;
        let keyboard = "/sys/devices/pci0000:00/0000:00:14.0/usb1/1-3";
        for (file, text) in [("idVendor", "046d"), ("idProduct", "c31c"), ("manufacturer", "Sample"), ("product", "Sample Keyboard")] {
            pc.put(&format!("{keyboard}/{file}"), text);
        }
        pc.put(&format!("{keyboard}/1-3:1.0/bInterfaceClass"), "03\n");
        source(pc, 1, "/sys/devices/LNXSYSTM:00/ACPI0003:00", 32_100);
        source(pc, 2, keyboard, 32_300);
        source(pc, 3, "/sys/devices/pnp0/00:04/rtc/rtc0/alarmtimer.0.auto", 32_200);
        source(pc, 4, "/sys/devices/LNXSYSTM:00/LNXPWRBN:00", 12_000); // long before
        source(pc, 5, "/sys/devices/LNXSYSTM:00/PNP0C0D:00", 31_100); // while it went to sleep
        let line = |text: &str, at: u64| format!(r#"{{"MESSAGE":"{text}","_SOURCE_MONOTONIC_TIMESTAMP":"{at}000"}}"#);
        let said = [
            line("PM: suspend entry (deep)", 1_000),
            line("usb 1-3: PM: failed to suspend async: error -16", 1_100),
            line("ACPI: PM: Low-level resume complete", 1_200),
            line("PM: suspend exit", 3_000),
        ];
        let pc = pc.clone().programs(&[("journalctl", 0, &said.join("\n"))]);
        let slept = Slept { from: 1.0, to: Some(2.0), failed: false, hibernated: false, clock: Some((31_000, 33_900)) };
        let found = last(&pc, &slept);
        let names: Vec<_> = found.woke.iter().map(|one| one.name.as_str()).collect();
        assert_eq!(names, ["the clock, at a time that a program had set", "Sample Keyboard", "the battery or the charger"]);
        assert_eq!(found.errors, ["usb 1-3: PM: failed to suspend async: error -16"]);
        assert!(last(&pc, &Slept { clock: None, ..slept }).woke.is_empty());
    }

    #[test]
    fn what_may_wake_it() {
        let home = Home::new();
        wake::made_up::devices(&home.pc);
        home.pc.put("/sys/bus/usb/devices/1-3/1-3:1.0/bInterfaceClass", "03\n");
        home.pc.put("/proc/acpi/wakeup", "Device\tS-state\t  Status   Sysfs node\nXHC0\t  S4\t*enabled   pci:0000:00:14.0\nLID\t  S4\t*enabled\n");
        home.pc.put("/usr/share/hwdata/pci.ids", "8086  Intel Corporation\n\ta36d  Sample xHCI\nC 0c  Serial bus controller\n\t03  USB controller\n");
        let all = devices(&home.pc);
        let short: Vec<_> = all.iter().map(|one| (one.name.as_str(), one.waker.on, one.input, one.ours)).collect();
        assert_eq!(short, [("Sample Keyboard", true, true, false), ("USB controller: Intel Corporation Sample xHCI (XHC0)", true, false, false)]);
        assert_eq!(let_wake(&all[0], false).id, "let-wake usb 1-3 046d:c31c off");
        assert_eq!(let_wake(&all[1], true).id, "let-wake pci 0000:00:14.0 8086:a36d on");
    }

    #[test]
    fn how_it_sleeps() {
        let home = Home::new();
        assert_eq!(mode(&home.pc), (Mode::Never, false));
        home.pc.put("/sys/power/state", "freeze mem disk\n");
        home.pc.put("/sys/power/mem_sleep", "s2idle [deep]\n");
        assert_eq!(mode(&home.pc), (Mode::Deep, true));
        home.pc.put("/sys/power/mem_sleep", "[s2idle]\n");
        assert_eq!(mode(&home.pc), (Mode::Light, false));
        for (file, text) in [("success", "4\n"), ("fail", "2\n"), ("last_failed_dev", "1-3\n")] {
            home.pc.put(&format!("/sys/power/suspend_stats/{file}"), text);
        }
        assert_eq!(counted(&home.pc), Counted { worked: 4, failed: 2, by: "1-3".into() });
    }

    #[test]
    fn timers_that_wake_it() {
        let home = Home::new();
        home.pc.put("/run/systemd/system/x", "");
        let said = "Id=a.timer\nWakeSystem=yes\nActiveState=active\nNextElapseUSecRealtime=Fri 2027-01-01 03:00:00 UTC\n\nId=b.timer\nWakeSystem=no\nActiveState=active\n\nId=c.timer\nWakeSystem=yes\nActiveState=inactive\n";
        let pc = home.pc.clone().programs(&[("systemctl", 0, said)]);
        assert_eq!(alarms(&pc), (Some(vec![Alarm { unit: "a.timer".into(), next: "Fri 2027-01-01 03:00:00 UTC".into() }]), None));
        assert_eq!(alarms(&home.pc.clone().programs(&[("systemctl", 1, "")])).0, None);
    }

    #[test]
    fn the_clock_of_the_mainboard() {
        let home = Home::new();
        let at = (now() + 90_000.0).floor();
        home.pc.put("/sys/class/rtc/rtc0/wakealarm", format!("{at}\n"));
        assert_eq!(alarms(&home.pc).1, Some(at));
        home.pc.put("/etc/adjtime", "0.0 0 0.0\n0\nUTC\n");
        assert_eq!(alarms(&home.pc).1, Some(at));
        home.pc.put("/etc/adjtime", "0.0 0 0.0\n0\nLOCAL\n");
        assert_eq!(alarms(&home.pc).1, Some(as_local(at)));
    }

    #[test]
    fn cards_of_nvidia() {
        let home = Home::new();
        home.pc.put("/run/systemd/system/x", "");
        let pc = home.pc.clone().programs(&[("systemctl is-enabled nvidia-suspend.service", 0, "enabled"), ("systemctl is-enabled", 1, "disabled")]);
        assert_eq!(graphics(&pc), None);
        pc.put("/proc/driver/nvidia/params", "PreserveVideoMemoryAllocations: 0\nUseKernelSuspendNotifiers: 0\n");
        assert_eq!(graphics(&pc), Some(Graphics::Ready));
        pc.put("/proc/driver/nvidia/params", "PreserveVideoMemoryAllocations: 1\nUseKernelSuspendNotifiers: 0\n");
        assert_eq!(graphics(&pc), Some(Graphics::ServicesOff(vec!["nvidia-hibernate.service".into(), "nvidia-resume.service".into()])));
        pc.put("/proc/driver/nvidia/params", "PreserveVideoMemoryAllocations: 1\nUseKernelSuspendNotifiers: 1\n");
        assert_eq!(graphics(&pc), Some(Graphics::Ready));
    }
}
