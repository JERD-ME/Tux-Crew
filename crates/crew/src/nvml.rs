// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! NVIDIA cards, asked through the library that comes with NVIDIA's driver.
//!
//! The kernel shows nothing about them. The program nvidia-smi asks the same library, but some distros keep it in a package of its own, so it
//! is often missing on PCs where the driver works. An open library keeps a card from turning itself off, so it is closed again while the card
//! rests.

use std::collections::BTreeMap;
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_ulonglong, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;

use crate::hwinfo::{self, folder, link, may_turn_off, name_of, text};
use crate::pc::Pc;

const MAKER: &str = "0x10de";
/// Seconds that a card without work is left alone, if it could turn itself off.
pub const REST: f64 = 30.0;
/// And until a library that didn't answer is tried again.
const AGAIN: f64 = 60.0;
/// What the driver writes when it can't say.
const UNKNOWN: u64 = u64::MAX;
/// Programs on one card.
const MOST: usize = 1024;

/// What isn't known is None: older and smaller cards don't answer everything.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Card {
    pub name: String,
    /// As in /sys/bus/pci/devices.
    pub address: String,
    pub driver: String,
    /// Percent, like the next three.
    pub busy: Option<u32>,
    pub memory_busy: Option<u32>,
    pub encode: Option<u32>,
    pub decode: Option<u32>,
    /// Bytes.
    pub used: Option<u64>,
    pub total: Option<u64>,
    pub heat: Option<u32>,
    /// Watts.
    pub power: Option<f64>,
    pub power_limit: Option<f64>,
    /// MHz.
    pub clock: Option<u32>,
    pub clock_most: Option<u32>,
    pub memory_clock: Option<u32>,
    pub memory_clock_most: Option<u32>,
    /// Percent, and turns per minute with newer drivers.
    pub fans: Vec<(u32, Option<u32>)>,
    /// The number of a process: percent of the card, bytes of its memory.
    pub programs: BTreeMap<i32, (u32, u64)>,
    /// These are the values from when it was last asked.
    pub rests: bool,
}

/// The cards that NVIDIA's own driver runs and that aren't turned off. A question would turn them on. With another driver, or while a virtual
/// machine has the card, opening the library would load NVIDIA's driver for nothing.
pub fn awake(pc: &Pc) -> Vec<PathBuf> {
    cards(pc).into_iter().filter(|d| !hwinfo::is_asleep(d)).collect()
}

/// All cards that the driver has.
pub fn cards(pc: &Pc) -> Vec<PathBuf> {
    let its = |d: &PathBuf| text(&d.join("vendor")) == MAKER && text(&d.join("class")).starts_with("0x03") && link(&d.join("driver")) == "nvidia";
    folder(&pc.path("/sys/bus/pci/devices")).into_iter().filter(its).collect()
}

// ---------- the library ------------------------------------------------------------------

#[repr(C)]
#[derive(Default)]
struct Use {
    card: c_uint,
    memory: c_uint,
}

#[repr(C)]
#[derive(Default)]
struct Memory {
    total: c_ulonglong,
    free: c_ulonglong,
    used: c_ulonglong,
}

#[repr(C)]
#[derive(Clone, Default)]
struct Program {
    pid: c_uint,
    memory: c_ulonglong,
    part: c_uint,
    subpart: c_uint,
}

#[repr(C)]
#[derive(Clone, Default)]
struct Sample {
    pid: c_uint,
    when: c_ulonglong,
    card: c_uint,
    memory: c_uint,
    encode: c_uint,
    decode: c_uint,
}

#[repr(C)]
struct Fan {
    version: c_uint,
    fan: c_uint,
    speed: c_uint,
}

/// A card, as the library calls it.
type Handle = *mut c_void;

/// Calls a function of the library, by its name and the kinds of its arguments. False: it isn't there, or it says no.
macro_rules! ask {
    ($library:expr, $name:expr, ($($kind:ty),*), $($value:expr),* $(,)?) => {
        $library.function($name).is_some_and(|function| {
            // SAFETY: every function of this library returns a number, and the kinds are those of NVIDIA's documentation (nvml.h). What the
            // pointers show lives until the call is over, and has the size that is said with it.
            let function: unsafe extern "C" fn($($kind),*) -> c_int = unsafe { std::mem::transmute(function) };
            unsafe { function($($value),*) == 0 }
        })
    };
}

/// The driver's library, open and ready to be asked. It is never unloaded, only closed: its own threads could still be in it.
struct Library(NonNull<c_void>);

// SAFETY: the library can be asked from every thread, says NVIDIA. Here only one does it at a time.
unsafe impl Send for Library {}

impl Library {
    /// None: there is no such library. Some(None): it is there, but doesn't answer, such as after an update of the driver, until the PC is
    /// restarted.
    fn open(name: &Path) -> Option<Option<Library>> {
        let name = CString::new(name.as_os_str().as_bytes()).ok()?;
        // SAFETY: the name ends with a zero. Loading runs code of the library, which belongs to the driver of this PC
        let library = Library(NonNull::new(unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) })?);
        Some(ask!(library, c"nvmlInit_v2", (),).then_some(library))
    }

    fn close(self) {
        let _ = ask!(self, c"nvmlShutdown", (),);
    }

    /// Older drivers don't have every one.
    fn function(&self, name: &CStr) -> Option<NonNull<c_void>> {
        // SAFETY: the library is loaded, and the name ends with a zero
        NonNull::new(unsafe { libc::dlsym(self.0.as_ptr(), name.as_ptr()) })
    }

    fn driver(&self) -> String {
        let mut out = [0u8; 80];
        let _ = ask!(self, c"nvmlSystemGetDriverVersion", (*mut c_char, c_uint), out.as_mut_ptr().cast(), out.len() as c_uint);
        words(&out)
    }

    /// By its address, or the library would turn on all the others too.
    fn card(&self, address: &str) -> Option<Handle> {
        let mut found: Handle = std::ptr::null_mut();
        let there = [address.to_string(), format!("0000{address}")].iter().any(|address| {
            // NVIDIA itself writes eight digits first
            let Ok(address) = CString::new(address.as_str()) else { return false };
            ask!(self, c"nvmlDeviceGetHandleByPciBusId_v2", (*const c_char, *mut Handle), address.as_ptr(), &mut found)
        });
        there.then_some(found)
    }

    fn name(&self, card: Handle) -> String {
        let mut out = [0u8; 96];
        let _ = ask!(self, c"nvmlDeviceGetName", (Handle, *mut c_char, c_uint), card, out.as_mut_ptr().cast(), out.len() as c_uint);
        words(&out)
    }

    fn number(&self, name: &CStr, card: Handle) -> Option<u32> {
        let mut value = 0;
        ask!(self, name, (Handle, *mut c_uint), card, &mut value).then_some(value)
    }

    /// which: the kind of clock, the number of the fan.
    fn number_of(&self, name: &CStr, card: Handle, which: u32) -> Option<u32> {
        let mut value = 0;
        ask!(self, name, (Handle, c_uint, *mut c_uint), card, which, &mut value).then_some(value)
    }

    /// Of the parts for video, which say how long they counted as well.
    fn video(&self, name: &CStr, card: Handle) -> Option<u32> {
        let (mut value, mut every) = (0, 0);
        ask!(self, name, (Handle, *mut c_uint, *mut c_uint), card, &mut value, &mut every).then_some(value)
    }

    fn turns(&self, card: Handle, fan: u32) -> Option<u32> {
        let mut turns = Fan { version: size_of::<Fan>() as c_uint | 1 << 24, fan, speed: 0 };
        ask!(self, c"nvmlDeviceGetFanSpeedRPM", (Handle, *mut Fan), card, &mut turns).then_some(turns.speed)
    }

    fn programs(&self, name: &CStr, card: Handle) -> Option<Vec<Program>> {
        // with room for the longer rows of some drivers
        let (mut count, mut rows) = (MOST as c_uint, vec![Program::default(); MOST * 2]);
        let said = ask!(self, name, (Handle, *mut c_uint, *mut Program), card, &mut count, rows.as_mut_ptr());
        rows.truncate(count as usize);
        said.then_some(rows)
    }

    /// since: only what is newer than this, in millionths of a second since 1970.
    fn samples(&self, card: Handle, since: u64) -> Option<Vec<Sample>> {
        let (mut count, mut rows) = (MOST as c_uint, vec![Sample::default(); MOST]);
        let kinds = c"nvmlDeviceGetProcessUtilization";
        let said = ask!(self, kinds, (Handle, *mut Sample, *mut c_uint, c_ulonglong), card, rows.as_mut_ptr(), &mut count, since);
        rows.truncate(count as usize);
        said.then_some(rows)
    }
}

/// The text up to the first zero.
fn words(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.split(|&b| b == 0).next().unwrap_or_default()).into_owned()
}

// ---------- the cards --------------------------------------------------------------------

#[cfg(test)]
thread_local! {
    /// What the driver says in a test that has no library.
    pub(crate) static MADE_UP: std::cell::RefCell<Option<Vec<Card>>> = const { std::cell::RefCell::new(None) };
}

/// The driver measures the programs about once a second, less often than somebody may look. Between two of its samples a program is still at it.
#[derive(Default)]
struct Shares {
    /// The time of the newest sample, by the driver's clock.
    newest: u64,
    /// The number of a process: percent of the card, and when it was read.
    last: BTreeMap<i32, (u32, f64)>,
}

/// How long a sample counts, in seconds.
const LASTS: f64 = 2.0;

#[derive(Default)]
pub struct Cards {
    library: Option<Library>,
    /// By the address of the card.
    samples: BTreeMap<String, Shares>,
    pub last: Vec<Card>,
    rests_until: Option<f64>,
}

impl Cards {
    fn open(&mut self, pc: &Pc) -> bool {
        // the second one is NixOS. A made-up PC only has what is in its own folder
        let usual = (pc.root == Path::new("/")).then(|| PathBuf::from("libnvidia-ml.so.1"));
        let places = usual.into_iter().chain([pc.path("/run/opengl-driver/lib/libnvidia-ml.so.1")]);
        if self.library.is_none() {
            self.library = places.into_iter().find_map(|name| Library::open(&name)).flatten();
        }
        self.library.is_some()
    }

    pub fn close(&mut self) {
        if let Some(library) = self.library.take() {
            library.close();
        }
    }

    pub fn read(&mut self, pc: &Pc) -> Vec<Card> {
        #[cfg(test)]
        if let Some(cards) = MADE_UP.with_borrow(Clone::clone) {
            self.last = cards.clone();
            return cards;
        }
        let devices = awake(pc);
        if devices.is_empty() {
            self.close();
            (self.last, self.rests_until) = (vec![], None);
            return vec![];
        }
        if self.rests_until.is_some_and(|until| pc.steady() < until) {
            self.last.retain(|c| devices.iter().any(|d| name_of(d) == c.address));
            self.last.iter_mut().for_each(|c| c.rests = true);
            return self.last.clone();
        }
        let mut found = vec![];
        if self.open(pc)
            && let Some(library) = &self.library
        {
            let driver = library.driver();
            for address in devices.iter().map(|d| name_of(d)) {
                if let Some(handle) = library.card(&address) {
                    found.push(card(library, handle, address, driver.clone(), &mut self.samples, pc));
                }
            }
        }
        let rest = if found.is_empty() {
            Some(AGAIN)
        } else {
            (devices.iter().all(|d| may_turn_off(d)) && !found.iter().any(|c| c.busy.unwrap_or(0) > 0)).then_some(REST)
        };
        if let Some(rest) = rest {
            self.close();
            self.rests_until = Some(pc.steady() + rest);
        }
        self.last = found.clone();
        found
    }
}

impl Drop for Cards {
    fn drop(&mut self) {
        self.close();
    }
}

fn card(library: &Library, handle: Handle, address: String, driver: String, samples: &mut BTreeMap<String, Shares>, pc: &Pc) -> Card {
    let (mut using, mut memory) = (Use::default(), Memory::default());
    let using = ask!(library, c"nvmlDeviceGetUtilizationRates", (Handle, *mut Use), handle, &mut using).then_some(using);
    let memory = ask!(library, c"nvmlDeviceGetMemoryInfo", (Handle, *mut Memory), handle, &mut memory).then_some(memory);
    let watts = |name| library.number(name, handle).map(|milliwatts| milliwatts as f64 / 1000.0);
    let fans = 0..library.number(c"nvmlDeviceGetNumFans", handle).unwrap_or(0).min(64);
    Card {
        name: Some(library.name(handle)).filter(|n| !n.is_empty()).unwrap_or_else(|| "NVIDIA".into()),
        busy: using.as_ref().map(|u| u.card),
        memory_busy: using.as_ref().map(|u| u.memory),
        encode: library.video(c"nvmlDeviceGetEncoderUtilization", handle),
        decode: library.video(c"nvmlDeviceGetDecoderUtilization", handle),
        used: memory.as_ref().map(|m| m.used),
        total: memory.as_ref().map(|m| m.total),
        heat: library.number_of(c"nvmlDeviceGetTemperature", handle, 0),
        power: watts(c"nvmlDeviceGetPowerUsage"),
        power_limit: watts(c"nvmlDeviceGetEnforcedPowerLimit"),
        clock: library.number_of(c"nvmlDeviceGetClockInfo", handle, 0),
        clock_most: library.number_of(c"nvmlDeviceGetMaxClockInfo", handle, 0),
        memory_clock: library.number_of(c"nvmlDeviceGetClockInfo", handle, 2),
        memory_clock_most: library.number_of(c"nvmlDeviceGetMaxClockInfo", handle, 2),
        fans: fans.filter_map(|n| Some((library.number_of(c"nvmlDeviceGetFanSpeed_v2", handle, n)?, library.turns(handle, n)))).collect(),
        programs: programs(library, handle, samples.entry(address.clone()).or_default(), pc),
        address,
        driver,
        rests: false,
    }
}

/// The first drivers of the series 535 write one more number behind each program.
fn has_longer_rows(driver: &str) -> bool {
    let mut parts = driver.split('.').map(|part| part.parse::<u32>().unwrap_or(0));
    parts.next() == Some(535) && parts.next().is_some_and(|n| n < 104)
}

fn programs(library: &Library, handle: Handle, shares: &mut Shares, pc: &Pc) -> BTreeMap<i32, (u32, u64)> {
    let mut found: BTreeMap<i32, (u32, u64)> = BTreeMap::new();
    // the same answer, with older drivers too
    let mut graphics = [c"nvmlDeviceGetGraphicsRunningProcesses_v3", c"nvmlDeviceGetGraphicsRunningProcesses_v2"];
    let mut compute = [c"nvmlDeviceGetComputeRunningProcesses_v3", c"nvmlDeviceGetComputeRunningProcesses_v2"];
    if has_longer_rows(&library.driver()) {
        graphics.reverse();
        compute.reverse();
    }
    for versions in [graphics, compute] {
        for row in versions.iter().find_map(|name| library.programs(name, handle)).unwrap_or_default() {
            // many programs are in both lists, with the same memory
            let entry = found.entry(row.pid as i32).or_default();
            entry.1 = entry.1.max(if row.memory == UNKNOWN { 0 } else { row.memory });
        }
    }
    if let Some(samples) = library.samples(handle, shares.newest) {
        let moment = ((pc.now() + 1.0) * 1e6) as u64;
        let mut busy: BTreeMap<i32, (u64, u32)> = BTreeMap::new();
        for row in samples.iter().filter(|row| row.pid != 0 && row.card <= 100 && row.when <= moment) {
            // some drivers mix in entries with nonsense
            let entry = busy.entry(row.pid as i32).or_default();
            if entry.0 <= row.when {
                *entry = (row.when, row.card);
            }
        }
        shares.newest = busy.values().map(|(when, _)| *when).fold(shares.newest, u64::max).min(moment);
        shares.last.extend(busy.into_iter().map(|(pid, (_, share))| (pid, (share, pc.steady()))));
    }
    shares.last.retain(|_, (_, when)| pc.steady() - *when < LASTS);
    for (pid, (share, _)) in &shares.last {
        found.entry(*pid).or_default().0 = *share;
    }
    found
}

/// One look, for those who don't watch all the time: an open library would keep the card of a laptop awake.
pub fn once(pc: &Pc) -> Vec<Card> {
    let mut cards = Cards::default();
    let found = cards.read(pc);
    cards.close();
    found
}

/// The library is a real file with the functions of the real one (nvml/stand_in.rs), so that the way of calling it is tested too.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drivers_with_longer_rows() {
        for (driver, longer) in
            [("535.43.02", true), ("535.98", true), ("535.104.05", false), ("530.41.03", false), ("550.54.14", false), ("", false)]
        {
            assert_eq!(has_longer_rows(driver), longer, "{driver}");
        }
    }
    use crate::hwinfo::Sensors;
    use crate::pc::Clock;
    use std::process::Command;
    use tempfile::TempDir;

    const LIBRARY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/nvml/stand_in.rs");
    const FIRST: &str = "0000:0b:00.0";
    const SECOND: &str = "0000:0c:00.0";

    struct Made {
        pc: Pc,
        clock: Clock,
        folder: TempDir,
    }

    impl Made {
        fn new(options: &[&str]) -> Made {
            let (folder, clock) = (TempDir::new().unwrap(), Clock::default());
            let made = Made { pc: Pc::pretend(folder.path()).with_clock(&clock), clock, folder };
            let file = made.pc.put("/run/opengl-driver/lib/libnvidia-ml.so.1", "");
            let mut rustc = Command::new("rustc");
            rustc.args(["--edition=2024", "--crate-type=cdylib", "--crate-name=nvml"]).args(options).arg("-o").arg(file).arg(LIBRARY);
            assert!(rustc.env("PLACE", made.folder.path()).status().unwrap().success());
            made.pc.put("/log", "");
            made.card(FIRST);
            made
        }

        fn card(&self, address: &str) {
            for (name, value) in [("vendor", MAKER), ("class", "0x030000"), ("power/runtime_status", "active"), ("power/control", "on")] {
                self.set(address, name, value);
            }
            self.driver(address, "nvidia");
        }

        fn set(&self, address: &str, name: &str, value: &str) {
            self.pc.put(&format!("/sys/bus/pci/devices/{address}/{name}"), format!("{value}\n"));
        }

        fn driver(&self, address: &str, name: &str) {
            let link = self.pc.path(format!("/sys/bus/pci/devices/{address}/driver"));
            let _ = std::fs::remove_file(&link);
            if !name.is_empty() {
                std::os::unix::fs::symlink(format!("../../../drivers/{name}"), link).unwrap();
            }
        }

        fn says(&self, words: &str) {
            self.pc.put("/says", words);
        }

        fn asked(&self) -> Vec<String> {
            self.pc.read("/log").unwrap().lines().map(String::from).collect()
        }

        fn times(&self, word: &str) -> usize {
            self.asked().iter().filter(|line| *line == word).count()
        }

        fn rests(&self, cards: &mut Cards) -> Vec<(Option<u32>, bool)> {
            cards.read(&self.pc).iter().map(|c| (c.busy, c.rests)).collect()
        }
    }

    #[test]
    fn everything_about_a_card() {
        let made = Made::new(&[]);
        made.card(SECOND);
        let cards = once(&made.pc);
        let first = Card {
            name: "NVIDIA GeForce Test 0".into(),
            address: FIRST.into(),
            driver: "580.1".into(),
            busy: Some(37),
            memory_busy: Some(12),
            encode: Some(5),
            decode: None,
            used: Some(3 << 30),
            total: Some(16 << 30),
            heat: Some(51),
            power: Some(41.25),
            power_limit: Some(285.0),
            clock: Some(2610),
            clock_most: Some(3105),
            memory_clock: Some(10501),
            memory_clock_most: Some(10501),
            fans: vec![(30, Some(1100)), (31, None)],
            programs: BTreeMap::from([(100, (33, 500 << 20)), (200, (0, 0)), (300, (4, 0))]), // the newest reading of each counts
            rests: false,
        };
        assert_eq!((&cards[0], cards[1].address.as_str(), cards.len()), (&first, SECOND, 2));
    }

    #[test]
    fn only_newer_readings_are_asked_for() {
        let (made, mut cards) = (Made::new(&[]), Cards::default());
        cards.read(&made.pc);
        made.clock.forward(0.5);
        assert_eq!(cards.read(&made.pc)[0].programs[&100], (33, 500 << 20)); // between two samples it is still at it
        made.clock.forward(2.0);
        assert_eq!(cards.read(&made.pc)[0].programs[&100], (0, 500 << 20));
        let since: Vec<String> = made.asked().into_iter().filter(|line| line.contains("since")).collect();
        assert_eq!(since, ["since 0", "since 9000", "since 9000"]);
    }

    #[test]
    fn it_stays_open_while_somebody_looks() {
        let (made, mut cards) = (Made::new(&[]), Cards::default());
        cards.read(&made.pc);
        cards.read(&made.pc);
        assert_eq!((made.times("init"), made.times("shutdown")), (1, 0));
        cards.close();
        cards.close();
        assert_eq!((made.times("init"), made.times("shutdown")), (1, 1));
    }

    #[test]
    fn a_card_that_rests_can_turn_itself_off() {
        let (made, mut cards) = (Made::new(&[]), Cards::default());
        made.says("idle");
        made.set(FIRST, "power/control", "auto");
        assert_eq!(made.rests(&mut cards), [(Some(0), false)]); // also with a program on it, such as X11, which is on every card
        assert_eq!(made.rests(&mut cards), [(Some(0), true)]);
        assert_eq!((made.times("init"), made.asked().last().unwrap().as_str()), (1, "shutdown")); // left alone for a while
        made.set(FIRST, "power/runtime_status", "suspended");
        assert_eq!((made.rests(&mut cards), made.times("init")), (vec![], 1));
        made.set(FIRST, "power/runtime_status", "active"); // somebody uses it again
        assert_eq!(made.rests(&mut cards), [(Some(0), false)]);
        made.clock.forward(REST + 1.0);
        assert_eq!(made.rests(&mut cards), [(Some(0), false)]);
    }

    #[test]
    fn the_sensors_say_that_it_rests() {
        let (made, mut sensors) = (Made::new(&[]), Sensors::default());
        made.says("idle");
        made.set(FIRST, "power/control", "auto");
        for note in ["", "Idle, asked every 30 seconds"] {
            let found = sensors.read(&made.pc, None);
            assert!(!found.is_empty() && found.iter().all(|s| s.note == note), "{found:?}");
        }
    }

    #[test]
    fn a_card_with_a_screen_never_turns_itself_off() {
        let made = Made::new(&[]);
        made.says("idle");
        made.set(FIRST, "power/control", "auto");
        for (file, value) in [("drm/card1/card1-DP-1/status", "connected"), ("boot_vga", "1")] {
            made.set(FIRST, file, value);
            let (before, mut cards) = (made.times("shutdown"), Cards::default());
            for _ in 0..3 {
                assert_eq!(made.rests(&mut cards), [(Some(0), false)], "{file}");
            }
            assert_eq!(made.times("shutdown"), before);
            made.set(FIRST, file, "0");
        }
    }

    #[test]
    fn only_the_card_that_is_awake_is_asked() {
        let made = Made::new(&[]);
        made.card(SECOND);
        made.set(SECOND, "power/runtime_status", "suspended");
        assert_eq!(once(&made.pc).iter().map(|c| c.address.as_str()).collect::<Vec<_>>(), [FIRST]);
        assert_eq!(made.times(SECOND), 0);
    }

    /// Opening the library would load NVIDIA's own one.
    #[test]
    fn a_card_with_another_driver() {
        let made = Made::new(&[]);
        for name in ["vfio-pci", "nouveau", ""] {
            made.driver(FIRST, name);
            assert_eq!(once(&made.pc), [], "{name}");
        }
        assert!(made.asked().is_empty());
    }

    #[test]
    fn a_library_that_does_not_answer_is_not_asked_all_the_time() {
        let (made, mut cards) = (Made::new(&[]), Cards::default());
        made.says("mismatch");
        for _ in 0..5 {
            assert_eq!(cards.read(&made.pc), []);
        }
        assert_eq!(made.asked(), ["init"]);
        made.clock.forward(61.0);
        made.says("");
        assert_eq!(cards.read(&made.pc).len(), 1);
    }

    #[test]
    fn a_card_that_is_gone_leaves_nothing() {
        let (made, mut cards) = (Made::new(&[]), Cards::default());
        assert!(!cards.read(&made.pc).is_empty() && !cards.last.is_empty());
        std::fs::remove_dir_all(made.pc.path(format!("/sys/bus/pci/devices/{FIRST}"))).unwrap();
        assert!(cards.read(&made.pc).is_empty() && cards.last.is_empty() && cards.library.is_none());
        assert_eq!(made.times("shutdown"), 1);
    }

    #[test]
    fn readings_that_cannot_be_true() {
        let (made, mut cards) = (Made::new(&[]), Cards::default());
        made.says("odd");
        let pc = made.pc.clone().at(2_000_000_000.0);
        assert_eq!([0; 3].map(|_| cards.read(&pc)[0].programs[&100].0), [33; 3]);
    }

    #[test]
    fn older_drivers() {
        let made = Made::new(&["--cfg=old"]);
        made.says("nocompute");
        assert_eq!(once(&made.pc)[0].programs[&100], (33, 500 << 20));
    }

    #[test]
    fn a_card_that_is_off_is_not_woken() {
        let made = Made::new(&[]);
        made.set(FIRST, "power/runtime_status", "suspended");
        assert!(once(&made.pc).is_empty() && Sensors::default().read(&made.pc, None).is_empty());
        assert!(made.asked().is_empty());
    }

    #[test]
    fn what_can_be_wrong() {
        let made = Made::new(&[]);
        for words in ["mismatch", "lost"] {
            made.says(words);
            assert_eq!(once(&made.pc), [], "{words}");
        }
        let without = Made::new(&[]);
        std::fs::remove_file(without.pc.path("/run/opengl-driver/lib/libnvidia-ml.so.1")).unwrap();
        assert_eq!(once(&without.pc), []);
        made.says("");
        std::fs::remove_dir_all(made.pc.path(format!("/sys/bus/pci/devices/{FIRST}"))).unwrap();
        made.pc.put("/log", "");
        assert_eq!((once(&made.pc), made.asked()), (vec![], vec![])); // no such card in the PC: the driver isn't even loaded
    }

    #[test]
    fn what_the_sensors_show() {
        let made = Made::new(&[]);
        let found: Vec<(String, String)> = Sensors::default().read(&made.pc, None).iter().map(|s| (s.name.clone(), s.show(s.value))).collect();
        let wanted = [
            ("Temperature", "51.0 °C"),
            ("Fan", "30 %"),
            ("Fan 2", "31 %"),
            ("Power", "41.2 W"),
            ("Power limit", "285.0 W"),
            ("Core clock", "2,610 MHz"),
            ("Memory clock", "10,501 MHz"),
            ("Load", "37 %"),
            ("Memory controller load", "12 %"),
            ("Memory in use", "3.0 GB"),
        ];
        assert_eq!(found, wanted.map(|(a, b)| (a.to_string(), b.to_string())));
    }
}
