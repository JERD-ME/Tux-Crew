// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Which programs crashed, in plain language. Reads the system's own crash records and sends nothing anywhere.
//!
//! What the records show and what is only a guess are always kept apart.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::OpenOptions;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use crew_base::{base64, crashes as places};
use regex::Regex;
use serde_json::{Value, json};

use crate::appnames::{self, Names};
use crate::checks::{NEWEST, Tally};
use crate::cleanup::quoted;
use crate::files::write_whole;
use crate::logs;
use crate::names;
use crate::odd;
use crate::pc::{Pc, TOO_SLOW};
use crate::report::Report;
use crate::step::{Fix, Mark, ended, job};
use crate::text::{date, human, is_printable};
use crate::words::inside;
use crate::{tr, trn};

pub const DAYS: u32 = 30;
const DAY: f64 = 86400.0;
/// systemd's fixed id for "a program crashed".
const CORE_DUMP: &str = "fc2e22bc6ee647b6b90729ab34a250b1";
/// Only these fields are asked for. The records also hold full command lines and environments, which can contain passwords.
const FIELDS: &str = "COREDUMP_EXE,COREDUMP_COMM,COREDUMP_SIGNAL,COREDUMP_TIMESTAMP,COREDUMP_PACKAGE_NAME,COREDUMP_FILENAME,COREDUMP_USER_UNIT";
const APPORT: &str = places::FILES[0];
const REPLACED: &str = " (deleted)";

macro_rules! pattern {
    ($name:ident, $text:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($text).expect("a fixed pattern"));
    };
}
pattern!(RUNNERS, "^(wine|python|perl|bash|sh$|node|electron|java|ruby|gjs|qemu)");
// files that are in nearly every trace and say nothing about the cause
pattern!(PLUMBING, r"^(libc|libpthread|ld-linux.*|libstdc\+\+|libgcc_s|libm|libglib-2\.0|libsystemd|linux-vdso)(\.so.*|-[0-9.]+\.so)?$");

/// What the record of a signal says happened, and its name.
fn signal_words(signal: u32) -> Option<(String, &'static str)> {
    Some(match signal {
        4 => (tr!("It ran an instruction that the processor refused."), "SIGILL"),
        5 => (tr!("It hit a stop that is built into the program for when something goes wrong inside it."), "SIGTRAP"),
        6 => (tr!("It noticed a problem by itself and stopped on purpose."), "SIGABRT"),
        7 => (tr!("It couldn't read a file or a piece of memory that it was using."), "SIGBUS"),
        8 => (tr!("It made an impossible calculation, such as dividing by zero."), "SIGFPE"),
        11 => (tr!("It tried to use memory that wasn't its own."), "SIGSEGV"),
        31 => (tr!("It asked the system for something its safety rules forbid."), "SIGSYS"),
        _ => return None,
    })
}

/// Where in the trace it went wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Nvidia,
    Mesa,
    Desktop,
    Qt,
    Gtk,
    Sound,
    /// In the program itself.
    Own,
    Unclear,
}

impl Place {
    fn of_file(file: &str) -> Option<Place> {
        pattern!(NVIDIA, "(?i)nvidia|nvoptix|libcuda");
        pattern!(MESA, r"(?i)libgallium|_dri\.so|libvulkan_(radeon|intel|lvp)|libGLX_mesa|libEGL_mesa|libdrm");
        pattern!(DESKTOP, "(?i)libwayland-client|libxcb|libX11");
        pattern!(QT, "(?i)^libQt[56]|^libKF[56]|^libplasma|^libkwin");
        pattern!(GTK, "(?i)^(libgtk|libgdk|libadwaita|libmutter)");
        pattern!(SOUND, "(?i)libpipewire|libpulse|libasound|libspa");
        let all: [(&Regex, Place); 6] = [
            (&NVIDIA, Place::Nvidia),
            (&MESA, Place::Mesa),
            (&DESKTOP, Place::Desktop),
            (&QT, Place::Qt),
            (&GTK, Place::Gtk),
            (&SOUND, Place::Sound),
        ];
        all.into_iter().find(|(pattern, _)| pattern.is_match(file)).map(|(_, place)| place)
    }

    fn name(self) -> Option<String> {
        Some(match self {
            Place::Nvidia => tr!("the NVIDIA graphics driver"),
            Place::Mesa => tr!("the graphics driver (Mesa)"),
            Place::Desktop => tr!("the connection to the desktop"),
            Place::Qt => tr!("Qt or KDE code that many programs share"),
            Place::Gtk => tr!("GTK code that many programs share"),
            Place::Sound => tr!("the sound system's code"),
            Place::Own | Place::Unclear => return None,
        })
    }

    /// Is it the program, or code that it shares with others?
    fn in_program(self) -> bool {
        matches!(self, Place::Own | Place::Qt | Place::Gtk | Place::Sound)
    }
}

/// One call on the way to the crash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub function: String,
    pub file: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Crash {
    pub name: String,
    pub exe: String,
    pub signal: Option<u32>,
    pub time: f64,
    /// "" when the record doesn't name it.
    pub package: String,
    /// The innermost first.
    pub frames: Vec<Frame>,
    /// Where its memory or its report is kept, or "".
    pub file: String,
    /// The unit of the user's own systemd that it ran in, which can tell the app. "" when the record doesn't name it.
    pub unit: String,
}

/// Any program can have any name, and any account can put a report next to the others.
fn clean(text: &str) -> String {
    text.chars().filter(|c| is_printable(*c)).collect()
}

fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

impl Crash {
    fn new(name: &str, exe: &str, signal: Option<u32>, time: f64, package: &str, frames: Vec<Frame>) -> Crash {
        let mut name = clean(name);
        if name.chars().count() > 60 {
            name = name.chars().take(59).chain(['…']).collect();
        }
        if name.trim().is_empty() {
            name = "?".into();
        }
        Crash { name, exe: clean(exe), signal, time, package: clean(package), frames, file: String::new(), unit: String::new() }
    }

    /// The path of the program, also when an update has replaced it since.
    fn program(&self) -> &str {
        self.exe.strip_suffix(REPLACED).unwrap_or(&self.exe)
    }

    pub fn place(&self) -> Place {
        let telling = self.frames.iter().take(12).map(|f| &f.file[..]).find(|file| *file != "n/a" && !PLUMBING.is_match(file));
        match telling {
            Some(file) if file == base(self.program()) => Place::of_file(file).unwrap_or(Place::Own),
            Some(file) => Place::of_file(file).unwrap_or(Place::Unclear),
            None => Place::Unclear,
        }
    }
}

/// The calls of the thread that crashed. It is always the first trace in the record.
pub fn frames(message: &str) -> Vec<Frame> {
    pattern!(CALL, r"^\s*#[0-9]+\s+0x[0-9a-f]+\s+(\S+)\s+\((.+?)(?: \+ 0x[0-9a-f]+)?\)");
    let trace = message.split("Stack trace of thread").nth(1).unwrap_or_default();
    trace.lines().filter_map(|line| CALL.captures(line)).map(|m| Frame { function: clean(&m[1]), file: clean(base(&m[2])) }).collect()
}

pub fn from_journal(raw: &str) -> Vec<Crash> {
    let crash = |line: &str| {
        let entry: Value = serde_json::from_str(line).ok()?;
        let get = |key: &str| match entry.get(key) {
            Some(Value::String(text)) => text.clone(),
            // text that isn't valid UTF-8 comes as numbers
            Some(Value::Array(bytes)) => {
                let bytes: Vec<u8> = bytes.iter().filter_map(|b| u8::try_from(b.as_u64()?).ok()).collect();
                String::from_utf8_lossy(&bytes).into_owned()
            }
            _ => String::new(),
        };
        let (exe, comm) = (get("COREDUMP_EXE"), get("COREDUMP_COMM"));
        let program = base(&exe);
        let name = if !comm.is_empty() && (program.is_empty() || RUNNERS.is_match(program)) { &comm } else { program };
        if name.is_empty() {
            return None;
        }
        let stamp = Some(get("COREDUMP_TIMESTAMP")).filter(|s| !s.is_empty()).unwrap_or_else(|| get("__REALTIME_TIMESTAMP"));
        let time = stamp.parse::<u64>().map_or(0.0, |n| n as f64 / 1e6);
        let name = name.strip_suffix(REPLACED).unwrap_or(name);
        let crash = Crash::new(name, &exe, get("COREDUMP_SIGNAL").parse().ok(), time, &get("COREDUMP_PACKAGE_NAME"), frames(&get("MESSAGE")));
        Some(Crash { file: get("COREDUMP_FILENAME"), unit: get("COREDUMP_USER_UNIT"), ..crash })
    };
    raw.lines().filter_map(crash).collect()
}

/// Ubuntu keeps one file per crashed program instead. Also says whether there are some that this account can't read.
fn apport(pc: &Pc) -> (Vec<Crash>, bool) {
    let (mut found, mut hidden) = (vec![], false);
    for file in pc.list(APPORT).iter().filter(|f| f.as_os_str().as_encoded_bytes().ends_with(b".crash")) {
        match report_of(file) {
            Ok(crash) => found.extend(crash.map(|crash| Crash { file: pc.shown(file).display().to_string(), ..crash })),
            Err(e) => hidden |= e.kind() == ErrorKind::PermissionDenied,
        }
    }
    (found, hidden)
}

fn report_of(file: &Path) -> std::io::Result<Option<Crash>> {
    // every account can put things here: a link is not followed, and opening a pipe must not wait for its other end
    let file = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(file)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Ok(None);
    }
    let mut head = vec![];
    file.take(2 << 20).read_to_end(&mut head)?; // the picture of the memory at the end isn't needed
    let head = String::from_utf8_lossy(&head);
    let get = |key: &str| head.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix(": ")).unwrap_or_default();
    let exe = get("ExecutablePath");
    let time = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0.0, |d| d.as_secs_f64());
    let package = get("Package").split(' ').next().unwrap_or_default();
    Ok((!exe.is_empty()).then(|| Crash::new(base(exe), exe, get("Signal").parse().ok(), time, package, vec![])))
}

// ---------- things that happened around it ------------------------------------

/// Messages of the kernel that can matter, and when they came.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Around {
    pub graphics: Vec<f64>,
    /// And which program was stopped for it.
    pub memory_full: Vec<(f64, String)>,
    pub hardware: Vec<f64>,
}

pub fn around(raw: &str) -> Around {
    pattern!(GRAPHICS, "NVRM: Xid|amdgpu.*(ring .* timeout|GPU reset)|i915.*GPU HANG");
    pattern!(MEMORY, r"Out of memory: Killed process [0-9]+ \((.+?)\)|Killed (\S+) due to memory");
    pattern!(HARDWARE, r"\[Hardware Error\]|Machine check");
    let mut found = Around::default();
    for line in raw.lines() {
        let Some((moment, message)) = line.split_once(' ') else { continue };
        let Some(moment) = moment.parse().ok().filter(|_| moment.starts_with(|c: char| c.is_ascii_digit()) && moment.contains('.')) else { continue };
        if GRAPHICS.is_match(message) {
            found.graphics.push(moment);
        } else if let Some(m) = MEMORY.captures(message) {
            let name = m.get(1).map_or_else(|| m.get(2).map_or("", |unit| base(unit.as_str())), |program| program.as_str());
            found.memory_full.push((moment, clean(name)));
        } else if HARDWARE.is_match(message) {
            found.hardware.push(moment);
        }
    }
    found
}

/// When this package was last installed or updated, on systems that remember it.
pub fn updated(pc: &Pc, package: &str) -> Option<f64> {
    // The name comes from the program that crashed, perhaps one of another account. As an option it would make rpm run a command.
    let allowed = |c: char| c.is_ascii_alphanumeric() || "_.+-".contains(c);
    if !package.starts_with(|c: char| c.is_ascii_alphanumeric()) || !package.chars().all(allowed) || !pc.have("rpm") {
        return None;
    }
    let (code, out) = pc.run_for(10.0, ["rpm", "-q", "--qf", "%{INSTALLTIME}\n", package]);
    out.split_whitespace().filter(|_| code == 0).filter_map(|n| n.parse::<u64>().ok()).max().map(|n| n as f64)
}

// ---------- explaining --------------------------------------------------------

fn day(moment: f64) -> String {
    date(moment, "%Y-%m-%d %H:%M")
}

/// The most frequent one, and how often it is there. Of two that are equal, the one that came first.
fn most_frequent<T: PartialEq + Copy>(all: &[T]) -> Option<(T, usize)> {
    let counted = all.iter().map(|one| (*one, all.iter().filter(|other| *other == one).count()));
    counted.reduce(|best, next| if next.1 > best.1 { next } else { best })
}

fn indented(lines: &[String]) -> impl Iterator<Item = String> + '_ {
    lines.iter().map(|line| format!("  {line}"))
}

/// others: the crashes of all other programs. None: there are no crashes.
pub fn explain(name: &str, crashes: &[Crash], others: &[&Crash], near: &Around, updated_at: Option<f64>, now: f64) -> Option<Report> {
    let mut crashes: Vec<&Crash> = crashes.iter().collect();
    crashes.sort_by(|a, b| a.time.total_cmp(&b.time));
    let (first, last, total) = (*crashes.first()?, *crashes.last()?, crashes.len());
    let week = crashes.iter().filter(|c| now - c.time < 7.0 * DAY).count();
    let (mut facts, mut guesses, mut tries) = (vec![], vec![], Vec::<String>::new());

    // -- what the records show
    let more = if total > 1 { tr!(", {week} of them in the last 7 days.", week) } else { ".".into() };
    facts.push(trn!("It crashed {n} time in the last {days} days", "It crashed {n} times in the last {days} days", total, days = DAYS) + &more);
    let begun = if total > 1 { tr!(" First time: {time}.", time = day(first.time)) } else { String::new() };
    facts.push(tr!("Last time: {time}.", time = day(last.time)) + &begun);
    let (signal, often) = most_frequent(&crashes.iter().map(|c| c.signal).collect::<Vec<_>>())?;
    match signal.map(|n| (n, signal_words(n))) {
        Some((_, Some((words, short)))) => {
            let part = if often < total { tr!(", {often} of {total} times", often, total) } else { String::new() };
            facts.push(format!("{words} ({short}{part})"));
        }
        Some((signal @ 1.., None)) => facts.push(tr!("It was ended by signal {signal}.", signal)),
        _ => {}
    }
    let (r#where, times) = most_frequent(&crashes.iter().map(|c| c.place()).collect::<Vec<_>>())?;
    let counted = || if total > 1 { tr!(" ({times} of {total} times).", times, total) } else { ".".into() };
    if let Some(place_names) = r#where.name() {
        facts.push(tr!("The failing code was in {place_names}", place_names) + &counted());
    } else if r#where == Place::Own {
        facts.push(tr!("The failing code was in the program itself") + &counted());
    }
    if let Some(traced) = crashes.iter().rev().find(|c| !c.frames.is_empty()) {
        let telling = traced.frames.iter().filter(|f| !PLUMBING.is_match(&f.file)).take(3);
        let function = |f: &Frame| if f.function == "n/a" { tr!("unnamed code") } else { f.function.clone() };
        let shown: Vec<String> = telling.map(|f| tr!("{function} in {file}", function = function(f), file = f.file)).collect();
        if !shown.is_empty() {
            facts.push(format!("{}{}.", tr!("Last steps before the crash, newest first: "), shown.join("; ")));
        }
    }
    let with_graphics = crashes.iter().filter(|c| near.graphics.iter().any(|g| (c.time - g).abs() < 30.0)).count();
    if with_graphics > 0 {
        facts.push(tr!("The graphics card's driver reported an error within 30 seconds of {with_graphics} of these crashes.", with_graphics));
    }
    let same_moment = |o: &&&Crash| crashes.iter().any(|c| (o.time - c.time).abs() < 15.0);
    let company: BTreeSet<&str> = others.iter().filter(same_moment).map(|o| &o.name[..]).collect();
    if !company.is_empty() {
        let names = company.iter().take(5).copied().collect::<Vec<_>>().join(", ");
        facts.push(tr!("Crashed at the same moment: {names}.", names));
    }
    let replaced = crashes.iter().any(|c| c.exe.ends_with(REPLACED));
    if replaced {
        facts.push(tr!("Its file had been replaced while it was running, which is what an update does."));
    }
    let fresh = updated_at.filter(|at| (0.0..3.0 * DAY).contains(&(first.time - at)));
    if let Some(at) = fresh {
        facts.push(tr!("Its package was installed or updated on {time}, shortly before the first crash.", time = day(at)));
    }

    // -- what may be behind it
    let runner = base(&last.exe);
    let windows = runner.starts_with("wine") || runner.starts_with("proton") || name.to_lowercase().ends_with(".exe");
    if with_graphics > 0 || matches!(r#where, Place::Nvidia | Place::Mesa) {
        guesses.push(tr!("A problem in the graphics driver, or between it and this program."));
        tries.extend([
            tr!("Restart the PC if the graphics driver was updated since the last start."),
            tr!("Install system updates, which include the graphics driver."),
            tr!("If it's a game or a browser, turn off its overlay or hardware acceleration to see if that helps."),
        ]);
    }
    let desktops = ["kwin", "plasmashell", "gnome-shell", "Xwayland"];
    if r#where == Place::Desktop || company.iter().any(|name| desktops.iter().any(|d| name.contains(d))) {
        guesses.push(tr!("The desktop itself stopped or restarted, and this program went down with it."));
        tries.push(tr!("Look at the crash of the desktop first, if it's in this list."));
    }
    if windows {
        guesses.push(tr!("A problem in the Windows program or in Wine or Proton."));
        tries.push(tr!("If it's a game, let your game store check its files, and try another version of Wine or Proton."));
    }
    if fresh.is_some() {
        guesses.push(tr!("A bug that came with that update."));
        tries.push(tr!("See if a newer update is available. If not, wait for one or go back to the older version."));
    }
    if replaced {
        guesses.push(tr!("It was updated while it was open, so its old and new parts didn't match."));
        tries.push(tr!("Close and reopen programs after an update, or restart the PC."));
    }
    if signal == Some(4) {
        guesses.push(tr!("The program was built for a newer processor, or the PC is overclocked too far."));
    }
    if signal == Some(7) {
        guesses.push(tr!("A full or failing disk, or a file that changed while it was in use."));
        tries.push(tr!("Look at the disk space and disk health on the Check-up page."));
    }
    if guesses.is_empty() && r#where.in_program() {
        let shared = if r#where == Place::Own { String::new() } else { tr!(" or in that shared code") };
        guesses.push(tr!("A bug in the program") + &shared + ".");
    }
    if (r#where.in_program() || r#where == Place::Unclear) && !windows {
        tries.push(tr!("Install updates for it."));
        if total >= 3 {
            tries.push(tr!("If it keeps happening, start it without its add-ons, widgets or plug-ins, or with a new settings folder."));
            let which = if last.program().is_empty() { name } else { last.program() };
            tries.push(tr!(
                "Report it to the makers. This shows the details to send: coredumpctl info {x} (check it for private data first)",
                x = quoted(which)
            ));
        }
    }
    let maybe = match guesses.first() {
        Some(guess) => tr!("Maybe: {guess}", guess = inside(guess).trim_end_matches('.')),
        None => {
            guesses.push(tr!("Unknown. The records don't show enough to name a cause."));
            tr!("Cause unknown")
        }
    };
    let mut lines = vec![tr!("What the records show:")];
    lines.extend(indented(&facts));
    lines.extend([String::new(), tr!("Possible cause (a guess):")]);
    lines.extend(indented(&guesses));
    lines.extend([String::new(), tr!("What to try:")]);
    lines.extend(tries.iter().enumerate().map(|(n, text)| format!("  {}. {text}", n + 1)));
    if !last.exe.is_empty() && !RUNNERS.is_match(runner) {
        let package = if last.package.is_empty() { String::new() } else { tr!(" (package {package})", package = last.package) };
        lines.extend([String::new(), tr!("Program: {exe}", exe = last.exe) + &package]);
    }
    let summary = trn!("{n} crash, last {day}. ", "{n} crashes, last {day}. ", total, day = day(last.time)) + &maybe;
    Some(Report::new(name, if week >= 3 { Mark::Warn } else { Mark::Info }, summary).details(lines.join("\n")))
}

fn memory_ran_out(memory_full: &[(f64, String)]) -> Report {
    let mut counted = Tally::default();
    memory_full.iter().for_each(|(_, name)| counted.add(name));
    let names = counted.most(3).into_iter().map(|(name, n)| format!("{name} x{n}")).collect::<Vec<_>>().join(", ");
    let newest = &memory_full[memory_full.len().saturating_sub(20)..];
    let row = |(at, n): &(f64, String)| tr!("  {time}  {n} was stopped because memory was full", time = day(*at), n);
    Report::new(tr!("Memory ran out"), Mark::Warn, tr!("The system stopped {names} to free memory", names)).details(
        tr!("What the records show:\n")
            + &newest.iter().map(row).collect::<Vec<_>>().join("\n")
            + &tr!(
                "\n\nThis is not a crash: the system ends a program when memory is full, usually the one that uses the most.\n\nWhat to try:\n  1. \
                 Close programs or browser tabs you don't need before starting a heavy one.\n  2. If one program is always the cause, look for an \
                 update or a memory setting in it."
            ),
    )
}

/// None: nothing speaks for that. broad: so many programs had errors with memory.
fn the_pc_itself(broad: usize, hardware: &[f64]) -> Option<Report> {
    let mut shows = vec![];
    if broad >= 5 {
        shows.push(tr!("{n} different programs crashed with memory-type errors.", n = broad));
    }
    if let Some(last) = hardware.last() {
        shows.push(trn!(
            "The processor reported {n} hardware error message, last {day}.",
            "The processor reported {n} hardware error messages, last {day}.",
            hardware.len(),
            day = day(*last)
        ));
    }
    if shows.is_empty() {
        return None;
    }
    let mark = if hardware.is_empty() { Mark::Info } else { Mark::Warn };
    Some(Report::new(tr!("The PC itself?"), mark, shows.join(" ")).details(
        tr!("What the records show:\n")
            + &indented(&shows).collect::<Vec<_>>().join("\n")
            + &tr!("\n\nPossible cause (a guess):\n  Faulty or too fast memory, or an unstable overclock, can make unrelated programs crash.\n  \
                 Separate bugs in each program are just as possible.\n\nWhat to try:\n  1. Run a memory test overnight (Memtest86+ is on many \
                 distros' start-up media).\n  2. Turn off XMP/EXPO and any overclock in the BIOS for a few days and see if the crashes stop."),
    ))
}

/// What the user has deleted. The system log keeps its line about each crash, so the app has to remember until when they are gone.
#[derive(Default)]
struct Deleted {
    /// Times after this one say nothing: the clock is behind now, or it was ahead then.
    latest: f64,
    all: f64,
    programs: BTreeMap<String, f64>,
    /// Those from a time when the clock was ahead, with their program. Only these: "until then" would hide all that come before the clock is there.
    ahead: Vec<(String, f64)>,
}

fn deleted_file(pc: &Pc) -> PathBuf {
    names::data(pc).join("crashes-deleted.json")
}

impl Deleted {
    fn load(pc: &Pc) -> Deleted {
        let file: Value = std::fs::read(deleted_file(pc)).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default();
        let programs = file["programs"].as_object().into_iter().flatten().filter_map(|(name, at)| Some((name.clone(), at.as_f64()?))).collect();
        let ahead = file["ahead"].as_array().into_iter().flatten();
        let ahead = ahead.filter_map(|one| Some((one[0].as_str()?.to_string(), one[1].as_f64()?))).collect();
        Deleted { latest: pc.now() + 1.0, all: file["all"].as_f64().unwrap_or(0.0), programs, ahead }
    }
    /// Until when the crashes of this program are gone.
    fn until(&self, name: &str) -> f64 {
        [self.all, self.programs.get(name).copied().unwrap_or(0.0)].into_iter().filter(|at| *at <= self.latest).fold(0.0, f64::max)
    }
    /// Is there a time that says nothing yet? It stays as it is until then.
    fn waits(&self, name: &str) -> bool {
        self.all.max(self.programs.get(name).copied().unwrap_or(0.0)) > self.latest
    }
    fn has(&self, crash: &Crash) -> bool {
        crash.time <= self.until(&crash.name) || self.ahead.iter().any(|(name, at)| *name == crash.name && (at - crash.time).abs() < 0.001)
    }
}

/// The crashes of some days that the records still have.
#[derive(Default)]
pub struct Records {
    pub crashes: Vec<Crash>,
    /// So many more were there, and the user has deleted them.
    pub deleted: usize,
    /// The system log didn't answer in time.
    pub slow: bool,
    /// Some belong to other accounts, and this one can't read them.
    hidden: bool,
}

/// traces: with the calls that led to each crash, which make the answer long.
pub fn records(pc: &Pc, days: u32, traces: bool) -> Records {
    let mut found = Records::default();
    if pc.have("journalctl") {
        let (which, since) = (format!("MESSAGE_ID={CORE_DUMP}"), format!("--since=-{days}d"));
        let fields = format!("--output-fields={FIELDS}{}", if traces { ",MESSAGE" } else { "" });
        let cmd = ["journalctl", &which, &since, "-n", "2000", "-o", "json", "--all", "--no-pager", &fields];
        let (code, out) = pc.run_for(120.0, cmd);
        found.slow = code == TOO_SLOW;
        found.crashes = from_journal(&out);
        if code == 0 {
            let fits = out.is_empty() || !found.crashes.is_empty() || !out.lines().any(|line| line.contains("COREDUMP_"));
            odd::note(pc, &["CRASHES"], &["journalctl", CORE_DUMP], &out, fits);
        }
    }
    let (more, hidden) = apport(pc);
    found.hidden = hidden;
    found.crashes.extend(more);
    found.crashes.retain(|c| pc.now() - c.time < f64::from(days) * DAY);
    let (deleted, before) = (Deleted::load(pc), found.crashes.len());
    found.crashes.retain(|c| !deleted.has(c));
    found.deleted = before - found.crashes.len();
    found
}

/// Does this system write down which programs crashed?
pub fn are_recorded(pc: &Pc) -> bool {
    pc.have("coredumpctl") || pc.path(APPORT).is_dir()
}

pub fn not_recorded() -> String {
    tr!("This system doesn't keep crash records. The package \"systemd-coredump\" adds that.")
}

/// All about the crashes, for the page.
#[derive(Default)]
pub struct Looked {
    /// One for each program that crashed, the most frequent first, and before them some about the PC itself.
    pub reports: Vec<Report>,
    /// Which program a report is about, by its title.
    pub programs: BTreeMap<String, String>,
    /// How complete this is.
    pub about: String,
    pub crashes: Vec<Crash>,
}

/// The name of a program with that of its app, where people know it by that: "Neon Town (NeonTown.exe)".
fn with_app(name: &str, mine: &[Crash], names: &Names) -> String {
    let of_unit = || mine.iter().rev().find_map(|c| appnames::of_unit(&c.unit, names)).map(|app| app.name);
    let of_menu = names.programs.get(name).map(|entry| entry.name.clone());
    let app = of_menu.or_else(of_unit).map(|app| clean(&app)).unwrap_or_default();
    let same = |text: &str| text.to_lowercase().replace([' ', '-', '_'], "");
    if app.trim().is_empty() || same(&app) == same(name) { name.into() } else { format!("{app} ({name})") }
}

pub fn find(pc: &Pc) -> (Vec<Report>, String) {
    let Looked { reports, about, .. } = look(pc);
    (reports, about)
}

pub fn look(pc: &Pc) -> Looked {
    let (now, since) = (pc.now(), format!("--since=-{DAYS}d"));
    let Records { crashes, deleted, mut slow, hidden } = records(pc, DAYS, true);
    let (mut kernel, mut own_only) = (Around::default(), false);
    if pc.have("journalctl") {
        let mut ask = |cmd: &[&str]| {
            let (code, out) = pc.run_for(120.0, cmd);
            slow |= code == TOO_SLOW;
            out
        };
        let mut messages = |which: &[&str]| {
            let form = ["-o", "short-unix", "--no-hostname", "--no-pager"];
            ask(&[&["journalctl", &since[..]], &NEWEST[..], &form, which].concat())
        };
        kernel = around(&[messages(&["-k", "-b", "all", "-p", "4"]), messages(&["-t", "systemd-oomd"])].join("\n"));
        own_only = !logs::sees_all(pc);
    }
    let mut limited = if deleted > 0 {
        trn!(" {n} that you have deleted isn't counted.", " {n} that you have deleted aren't counted.", deleted)
    } else {
        String::new()
    };
    limited += &if slow {
        tr!(" The system log didn't answer in time, so some can be missing.")
    } else if own_only || hidden {
        tr!(" Only crashes of your own programs are visible to your account.")
    } else {
        String::new()
    };
    if crashes.is_empty() && kernel.memory_full.is_empty() {
        let results = the_pc_itself(0, &kernel.hardware).into_iter().collect();
        if !are_recorded(pc) {
            return Looked { reports: results, about: not_recorded(), ..Looked::default() };
        }
        let about = tr!("No program crashed in the last {days} days, as far as the records go.", days = DAYS) + &limited;
        return Looked { reports: results, about, ..Looked::default() };
    }
    let mut groups: BTreeMap<&str, Vec<Crash>> = BTreeMap::new();
    for crash in &crashes {
        groups.entry(&crash.name).or_default().push(crash.clone());
    }
    let mut results = vec![];
    let broad = groups.values().filter(|mine| mine.iter().any(|c| matches!(c.signal, Some(4 | 7 | 11)))).count();
    results.extend(the_pc_itself(broad, &kernel.hardware));
    if !kernel.memory_full.is_empty() {
        results.push(memory_ran_out(&kernel.memory_full));
    }
    let mut names = Names::of_menu(pc);
    names.learn(pc, crashes.iter().map(|c| c.unit.as_str()));
    let mut programs = BTreeMap::new();
    let mut sorted: Vec<_> = groups.iter().collect();
    sorted.sort_by_key(|(_, mine)| std::cmp::Reverse(mine.len())); // those that are equal stay sorted by name
    for (name, mine) in sorted {
        let package = mine.iter().rev().map(|c| &c.package[..]).find(|p| !p.is_empty()).unwrap_or_default();
        let others: Vec<&Crash> = crashes.iter().filter(|c| c.name != *name).collect();
        if let Some(report) = explain(name, mine, &others, &kernel, updated(pc, package), now) {
            let title = with_app(name, mine, &names);
            programs.insert(title.clone(), name.to_string());
            results.push(Report { title, ..report });
        }
    }
    let days = trn!(" of {n} program in the last {days} days.", " of {n} programs in the last {days} days.", groups.len(), days = DAYS);
    let about = trn!("{n} crash", "{n} crashes", crashes.len()) + &days + &limited;
    Looked { reports: results, programs, about, crashes }
}

// ---------- deleting --------------------------------------------------------------

/// Programs that run the scripts of others.
static SCRIPTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(python|perl|ruby|node|nodejs|bash|dash|zsh|sh|gjs|php|lua|java|mono|pwsh)[\d.]*(-console)?$").expect("a pattern that is tested")
});

/// The step that deletes what is kept about the crashes of these programs, or all that there is. programs: None for all.
pub fn deleting(pc: &Pc, crashes: &[Crash], programs: Option<&BTreeSet<String>>) -> Fix {
    let mine: Vec<&Crash> = crashes.iter().filter(|c| programs.is_none_or(|names| names.contains(&c.name))).collect();
    let is_file = |path: &str| places::FILES.iter().any(|folder| Path::new(path).parent() == Some(Path::new(folder)));
    let size = |path: &str| pc.path(path).symlink_metadata().map(|m| m.len());
    let there = |path: &str| !size(path).is_err_and(|e| e.kind() == ErrorKind::NotFound);
    let files: BTreeSet<&str> = mine.iter().map(|c| &c.file[..]).filter(|path| is_file(path) && there(path)).collect();
    let abrt = places::REPORTS.iter().any(|folder| pc.path(folder).is_dir());
    let mut names: BTreeMap<&str, usize> = BTreeMap::new();
    mine.iter().for_each(|c| *names.entry(&c.name).or_default() += 1);
    let title = match programs {
        None => tr!("Delete all crash reports"),
        Some(all) if all.len() == 1 => tr!("Delete the crash reports of {name}", name = all.first().cloned().unwrap_or_default()),
        Some(all) => trn!("Delete the crash reports of {n} program", "Delete the crash reports of {n} programs", all.len()),
    };
    let mut note: Vec<String> = names.iter().map(|(name, n)| format!("  {name}: {}", trn!("{n} crash", "{n} crashes", *n))).collect();
    if !files.is_empty() {
        let bytes: u64 = files.iter().filter_map(|path| size(path).ok()).sum();
        note.push(trn!(
            "{n} file with a picture of the memory goes, {size}.",
            "{n} files with pictures of the memory go, {size}.",
            files.len(),
            size = human(bytes)
        ));
    }
    // a crash that only the log knows can have no more than a name, and then there is nothing for the helper to look for
    let paths: BTreeSet<&str> = mine.iter().map(|c| c.program()).filter(|path| path.starts_with('/')).collect();
    let root = !files.is_empty()
        || abrt && (programs.is_none() || !paths.is_empty())
        || programs.is_none() && places::FILES.iter().any(|folder| !pc.list(folder).is_empty());
    if programs.is_none() && root {
        note.push(tr!("Everything else in the system's folders for crashes goes, too, also older reports and those of other accounts."));
    }
    // the system sorts its own reports by the program, which for a script is the one that runs it
    let runs = |c: &&&Crash| SCRIPTS.is_match(base(c.program())) && base(c.program()) != c.name;
    if let Some(crash) = mine.iter().find(runs).filter(|_| abrt && programs.is_some()) {
        note.push(tr!("Reports that the system itself has written about other scripts for {program} go, too.", program = base(crash.program())));
    }
    let lost = tr!(
        "Nothing brings them back, and what the reports say about the cause is gone. The system log keeps its line about each crash until the log itself is deleted. The app no longer shows it."
    );
    let record = "tool".to_string();
    if root {
        let action = if programs.is_none() {
            places::ALL.to_string()
        } else {
            let words = files.iter().map(|path| format!("f{path}\0")).chain(paths.iter().map(|path| format!("p{path}\0")));
            base64::encode(words.collect::<String>().as_bytes())
        };
        return Fix { record, lost, group: String::new(), ..Fix::admin(format!("{} {action}", places::DELETE), title, note.join("\n")) };
    }
    Fix { record, lost, group: String::new(), ..Fix::own("crash-records", title, note.join("\n"), job(|_, _| ended::DONE)) }
}

/// Those of these files that are there: the pictures of the memory, or the reports.
pub fn files(pc: &Pc, crashes: &[Crash]) -> BTreeSet<String> {
    crashes.iter().filter(|c| !c.file.is_empty() && pc.exists(&c.file)).map(|c| c.file.clone()).collect()
}

/// Afterwards: those that are really gone aren't shown any more. worked: the step did all of it. there: what `files` said before. Says whether
/// that is so for all of them.
pub fn deleted(pc: &Pc, crashes: &[Crash], programs: Option<&BTreeSet<String>>, worked: bool, there: &BTreeSet<String>) -> std::io::Result<bool> {
    let (mut deleted, now, still) = (Deleted::load(pc), pc.now(), files(pc, crashes));
    // when it didn't work, only what was there before and is gone now says that something was deleted
    let stays = |c: &&Crash| still.contains(&c.file) || !worked && !there.contains(&c.file);
    let left: BTreeSet<&str> = crashes.iter().filter(stays).map(|c| &c.name[..]).collect();
    let mine = |name: &str| programs.is_none_or(|names| names.contains(name));
    let all_gone = !left.iter().any(|name| mine(name));
    // one that nobody has seen yet is newer than these. A thousandth of a second: numbers in a file can be rounded
    let mut newest: BTreeMap<String, f64> = BTreeMap::new();
    for c in crashes.iter().filter(|c| mine(&c.name) && !left.contains(&c.name[..])) {
        if c.time > now || deleted.waits(&c.name) {
            deleted.ahead.push((c.name.clone(), c.time));
            continue;
        }
        let at = newest.entry(c.name.clone()).or_default();
        *at = at.max(c.time + 0.001);
    }
    if programs.is_none() && all_gone {
        deleted.all = newest.into_values().fold(deleted.all, f64::max);
    } else {
        deleted.programs.extend(newest);
    }
    let is_looked_at = |at: f64| now - at < f64::from(DAYS) * DAY; // older ones aren't any more
    deleted.programs.retain(|_, at| is_looked_at(*at));
    deleted.ahead.retain(|(_, at)| is_looked_at(*at));
    std::fs::create_dir_all(names::data(pc))?;
    write_whole(&deleted_file(pc), json!({"all": deleted.all, "programs": deleted.programs, "ahead": deleted.ahead}).to_string())?;
    Ok(all_gone)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::{Arc, Mutex};

    const NOW: f64 = 1_790_000_000.0;
    const SEGV: &str = "Process 4242 (plasmashell) of user 1000 dumped core.

Module libzstd.so.1 from rpm zstd-1.5.7-1.fc45.x86_64
Stack trace of thread 4242:
#0  0x00007f1 __pthread_kill_implementation (libc.so.6 + 0x9b0)
#1  0x00007f2 _ZN9QQuickItem (libQt6Quick.so.6 + 0x1234)
#2  0x00007f3 n/a (plasmashell + 0x99)

Stack trace of thread 4243:
#0  0x00007f1 poll (libnvidia-glcore.so.590 + 0x1)
";

    fn record(exe: &str, comm: &str, signal: u32, ago: f64, more: &[(&str, &str)]) -> String {
        let mut row = serde_json::json!({"COREDUMP_EXE": exe, "COREDUMP_COMM": comm, "COREDUMP_SIGNAL": signal.to_string(),
                                         "COREDUMP_TIMESTAMP": format!("{:.0}", (NOW - ago) * 1e6)});
        more.iter().for_each(|(key, value)| row[*key] = (*value).into());
        row.to_string()
    }

    struct Look {
        found: Vec<Report>,
        text: String,
        asked: Vec<Vec<String>>,
    }
    impl Look {
        fn at(&self, title: &str) -> &Report {
            self.found.iter().find(|r| r.title == title).unwrap()
        }
    }

    fn look(records: &[String], kernel: &str, rpm: &str) -> Look {
        let folder = tempfile::tempdir().unwrap();
        let (asked, records, kernel, rpm) = (Arc::new(Mutex::new(vec![])), records.join("\n"), kernel.to_string(), rpm.to_string());
        let hears = asked.clone();
        let pc = Pc::pretend(folder.path()).at(NOW).answers(move |cmd| {
            hears.lock().unwrap().push(cmd.iter().map(|w| w.to_string()).collect::<Vec<_>>());
            let out = match cmd[0] {
                "rpm" => &rpm,
                _ if cmd.contains(&"json") => &records,
                _ if cmd.contains(&"-k") => &kernel,
                _ => "",
            };
            Some((0, out.to_string()))
        });
        pc.put("/var/log/journal/abc/system.journal", "");
        let (found, text) = find(&pc);
        Look { found, text, asked: asked.lock().unwrap().iter().filter(|cmd| cmd.len() > 1).cloned().collect() }
    }

    #[test]
    fn facts_and_guess() {
        let more = [("MESSAGE", SEGV), ("COREDUMP_PACKAGE_NAME", "plasma-workspace")];
        let rows: Vec<String> = [1.0, 2.0, 30.0].map(|n| record("/usr/bin/plasmashell", "plasmashell", 11, 3600.0 * n, &more)).into();
        let seen = look(&rows, "", &format!("{:.0}", NOW - 3600.0 * 40.0));
        let r = seen.at("plasmashell");
        let (facts, rest) = r.details.split_once("Possible cause (a guess):").unwrap();
        assert_eq!(r.status, Mark::Warn);
        for words in ["It crashed 3 times", "Qt or KDE code", "libQt6Quick.so.6", "shortly before the first crash", "unnamed code in plasmashell"] {
            assert!(facts.contains(words), "{words}: {facts}");
        }
        assert!(!r.details.to_lowercase().contains("nvidia")); // that was another thread
        assert!(rest.contains("came with that update") && !facts.contains("came with that update"));
        assert!(rest.contains("coredumpctl info /usr/bin/plasmashell (check it for private data first)"), "{rest}");
        assert!(rest.ends_with("Program: /usr/bin/plasmashell (package plasma-workspace)"), "{rest}");
        assert_eq!(seen.text, "3 crashes of 1 program in the last 30 days.");
    }

    /// The records also hold command lines and environments. They are never asked for.
    #[test]
    fn nothing_secret_is_asked_for() {
        let seen = look(&[], "", "");
        let fields: Vec<_> = seen.asked.iter().flatten().filter(|w| w.starts_with("--output-fields")).collect();
        assert!(fields.len() == 1 && !fields[0].contains("CMDLINE") && !fields[0].contains("ENVIRON"), "{fields:?}");
    }

    #[test]
    fn a_flooded_system_log_does_not_fill_the_memory() {
        let seen = look(&[], "", "");
        let reads: Vec<_> = seen.asked.iter().filter(|cmd| cmd[0] == "journalctl").collect();
        assert!(reads.len() == 3 && reads.iter().all(|cmd| cmd.contains(&"-n".to_string())), "{reads:?}");
    }

    #[test]
    fn unknown_stays_unknown() {
        let seen = look(&[record("/opt/thing", "thing", 11, 50.0, &[])], "", "");
        let r = seen.at("thing");
        assert!(r.summary.contains("Cause unknown") && r.details.contains("Unknown. The records don't show enough"), "{r:?}");
        assert_eq!((r.status, &seen.text[..]), (Mark::Info, "1 crash of 1 program in the last 30 days."));
    }

    #[test]
    fn graphics_and_wine() {
        let rows = [record("/x/wine64-preloader", "Game.exe", 11, 100.0, &[]), record("/usr/bin/other (deleted)", "other", 5, 9000.0, &[])];
        let seen = look(&rows, &format!("{:.6} kernel: NVRM: Xid (PCI:0000:0a:00): 79, GPU has fallen off the bus", NOW - 95.0), "");
        let game = &seen.at("Game.exe").details;
        assert!(game.contains("within 30 seconds of 1 of these") && game.contains("Proton") && !game.contains("Program: "), "{game}");
        let other = &seen.at("other").details;
        assert!(other.contains("updated while it was open") && !other.contains("graphics"), "{other}");
    }

    #[test]
    fn many_programs_and_full_memory() {
        let rows: Vec<String> = (0..6).map(|n| record(&format!("/usr/bin/p{n}"), &format!("p{n}"), 11, 9000.0 * f64::from(n) + 60.0, &[])).collect();
        let kernel = format!(
            "{:.6} kernel: Out of memory: Killed process 77 (firefox) total-vm:1kB\n{:.6} systemd-oomd[9]: Killed /user.slice/app.scope due to \
             memory \
             pressure\nodd\n-- Boot 1 --",
            NOW - 500.0,
            NOW - 400.0
        );
        let seen = look(&rows, &kernel, "");
        assert_eq!(seen.found.iter().take(3).map(|r| &r.title[..]).collect::<Vec<_>>(), ["The PC itself?", "Memory ran out", "p0"]);
        assert!(seen.at("The PC itself?").details.contains("just as possible"));
        assert_eq!(seen.at("Memory ran out").summary, "The system stopped firefox x1, app.scope x1 to free memory");
    }

    #[test]
    fn errors_of_the_processor() {
        let kernel = format!("{:.6} kernel: mce: [Hardware Error]: Machine check events logged", NOW - 5.0);
        for (rows, text) in
            [(vec![], "No program crashed in the last 30 days, "), (vec![record("/usr/bin/a", "a", 6, 60.0, &[])], "1 crash of 1 program ")]
        {
            let seen = look(&rows, &kernel, "");
            let r = seen.at("The PC itself?");
            assert!(r.status == Mark::Warn && r.summary.starts_with("The processor reported 1 hardware error message, last "), "{r:?}");
            assert!(seen.text.starts_with(text), "{}", seen.text);
        }
    }

    #[test]
    fn odd_records() {
        let moment = format!("{:.0}", NOW * 1e6);
        let bytes = serde_json::json!({"COREDUMP_COMM": [104, 105], "COREDUMP_SIGNAL": null, "MESSAGE": null, "__REALTIME_TIMESTAMP": moment});
        let rows =
            ["not json".into(), "{}".into(), "5".into(), record("", "", 11, 5.0, &[]), bytes.to_string(), record("/x/\u{202e}", "", 11, 5.0, &[])];
        let seen = look(&rows, "", "");
        assert_eq!(seen.found.iter().map(|r| &r.title[..]).collect::<Vec<_>>(), ["?", "hi"]);
        assert!(!seen.at("hi").details.contains("signal"));
        assert!(look(&[], "", "").found.is_empty());
    }

    fn with_reports(files: &[(&str, &str)]) -> (Pc, tempfile::TempDir) {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        files.iter().for_each(|(name, text)| drop(pc.put(&format!("/var/crash/{name}"), text)));
        (pc, folder)
    }

    /// Any account can put a report there, and any program can have such a name.
    #[test]
    fn names_that_spoil_the_page() {
        let long = "W".repeat(4000);
        let odd = "ExecutablePath: /tmp/a\x1b[31m\u{202e}b\nPackage: \x1bp 1\nSignal: 11\n";
        let (pc, _folder) = with_reports(&[("x.crash", &format!("ExecutablePath: /tmp/{long}\nSignal: 11\n")), ("y.crash", odd)]);
        let found = apport(&pc).0;
        assert_eq!((found[0].name.chars().count(), found[0].name.ends_with("W…")), (60, true));
        assert_eq!((&found[1].name[..], &found[1].package[..]), ("a[31mb", "p"));
        let found = from_journal(&record(&format!("/tmp/{long}"), "x", 11, 5.0, &[]));
        assert_eq!((found[0].name.chars().count(), found[0].exe.len()), (60, 4005));
        assert_eq!(
            frames("Stack trace of thread 1:\n#0  0x1 a\x1b[2Jb (/x/lib\u{202e}y.so + 0x1)")[0],
            Frame { function: "a[2Jb".into(), file: "liby.so".into() }
        );
    }

    #[test]
    fn reports_of_ubuntu() {
        let head = "ProblemType: Crash\nExecutablePath: /usr/bin/foo\n";
        let small = format!("{head}Package: foo 1.2\nProcCmdline: foo --password x\nSignal: 6\nCoreDump: base64\n");
        // behind the long list of a large program
        let maps = " 7f0000-7f1000 r-xp 0 08:02 1 /usr/lib/libx.so\n".repeat(9000);
        let large = format!("{head}ProcMaps:\n{maps}Signal: 11\nCoreDump: base64\n");
        let (pc, _folder) = with_reports(&[("_usr_bin_foo.1000.crash", &small), ("b.crash", &large), ("c.upload", &small), ("d.crash", "odd")]);
        let found: Vec<_> = apport(&pc).0.into_iter().map(|c| (c.name, c.signal, c.package)).collect();
        assert_eq!(found, [("foo".to_string(), Some(6), "foo".to_string()), ("foo".into(), Some(11), String::new())]);
    }

    /// Every account can write there, so there can be a pipe at any moment, and opening one waits for ever.
    #[test]
    fn a_pipe_in_the_crash_folder() {
        let (pc, _folder) = with_reports(&[("y.crash", "ExecutablePath: /usr/bin/gedit\nSignal: 11\n")]);
        nix::unistd::mkfifo(&pc.path("/var/crash/x.crash"), nix::sys::stat::Mode::S_IRWXU).unwrap();
        symlink(pc.path("/var/crash/y.crash"), pc.path("/var/crash/z.crash")).unwrap();
        assert_eq!(apport(&pc).0.iter().map(|c| &c.name[..]).collect::<Vec<_>>(), ["gedit"]);
    }

    #[test]
    fn reports_that_only_others_can_read() {
        let (pc, _folder) = with_reports(&[("a.crash", "ExecutablePath: /usr/bin/a\n")]);
        assert_eq!(find(&pc).1, "1 crash of 1 program in the last 30 days.");
        std::fs::set_permissions(pc.path("/var/crash/a.crash"), PermissionsExt::from_mode(0o000)).unwrap();
        if !crate::cleanup::made_up::root() {
            assert_eq!(
                find(&pc).1,
                "No program crashed in the last 30 days, as far as the records go. Only crashes of your own programs are visible to your account."
            );
        }
    }

    #[test]
    fn a_log_that_does_not_answer() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).programs(&[("journalctl", TOO_SLOW, "")]);
        pc.put("/var/crash/x", "");
        assert!(find(&pc).1.ends_with("The system log didn't answer in time, so some can be missing."));
        let pc = Pc::pretend(folder.path()).programs(&[("journalctl", 0, ""), ("coredumpctl", 0, "")]);
        assert!(find(&pc).1.ends_with("Only crashes of your own programs are visible to your account."));
        let empty = tempfile::tempdir().unwrap();
        assert!(find(&Pc::pretend(empty.path())).1.starts_with("This system doesn't keep crash records."));
    }

    /// A program that crashes says itself which package it is from, and an admin also sees the records of other accounts.
    /// With --eval or --pipe in place of the name, rpm runs a command.
    #[test]
    fn a_package_name_that_is_an_option() {
        let (asked, folder) = (Arc::new(Mutex::new(vec![])), tempfile::tempdir().unwrap());
        let hears = asked.clone();
        let pc = Pc::pretend(folder.path()).answers(move |cmd| {
            (cmd.len() > 1).then(|| hears.lock().unwrap().push(cmd.join(" ")));
            Some((i32::from(cmd.last() == Some(&"7")), "3 5\n".into()))
        });
        for name in ["--eval=%(id)", "--pipe=sh", "-p", "a b", "a\n--pipe=sh", "%(id)", "é", ""] {
            assert_eq!(updated(&pc, name), None, "{name}");
        }
        assert!(asked.lock().unwrap().is_empty());
        assert_eq!(updated(&pc, "gtk+3.0-x11_2"), Some(5.0));
        assert_eq!(updated(&pc, "7"), None); // "package 7 is not installed"
    }

    /// Two programs in the journal, one of them with a file, and a report of Ubuntu.
    fn with_crashes() -> (Pc, tempfile::TempDir) {
        let core = "/var/lib/systemd/coredump/core.foo.1000.a.7.1.zst";
        let rows = [
            record("/usr/bin/foo", "foo", 11, 60.0, &[("COREDUMP_FILENAME", core)]),
            record("/usr/bin/foo", "foo", 11, 90.0, &[("COREDUMP_FILENAME", "/var/lib/systemd/coredump/gone")]),
            record("/usr/bin/bar", "bar", 6, 60.0, &[("COREDUMP_FILENAME", "/etc/passwd")]),
        ];
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path())
            .at(NOW)
            .programs(&[("journalctl", 0, ""), ("journalctl MESSAGE_ID=fc2e22bc6ee647b6b90729ab34a250b1", 0, &rows.join("\n"))]);
        for file in [core, "/etc/passwd"] {
            pc.put(file, "x".repeat(2000));
        }
        (pc, folder)
    }

    fn names_of(looked: &Looked) -> Vec<&str> {
        looked.programs.values().map(String::as_str).collect()
    }

    #[test]
    fn a_crash_has_the_name_of_its_app() {
        let folder = tempfile::tempdir().unwrap();
        let wine = [("COREDUMP_USER_UNIT", "app-steam-app1091500-77.scope")];
        let rows = [record("/opt/proton/wine64-preloader", "NeonTown.exe", 11, 60.0, &wine), record("/usr/bin/ed", "ed", 11, 60.0, &[])];
        let journal = [("journalctl", 0, ""), ("journalctl MESSAGE_ID=fc2e22bc6ee647b6b90729ab34a250b1", 0, &rows.join("\n"))];
        let pc = Pc::pretend(folder.path()).at(NOW).programs(&journal);
        crate::steam::tests::with_games(&pc);
        pc.put("/usr/share/applications/org.example.editor.desktop", "[Desktop Entry]\nName=Nice Editor\nExec=ed %U\n");
        let looked = super::look(&pc);
        let titles: Vec<_> = looked.reports.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["Neon Town (NeonTown.exe)", "Nice Editor (ed)"]);
        assert_eq!(looked.programs["Neon Town (NeonTown.exe)"], "NeonTown.exe");
    }

    fn told(fix: &Fix) -> String {
        let words = fix.id.strip_prefix("crash-records ").unwrap_or_else(|| panic!("{}", fix.id));
        if words == "all" { words.into() } else { String::from_utf8(base64::decode(words).unwrap()).unwrap() }
    }

    #[test]
    fn deleting_the_reports_of_one_program() {
        let (pc, _folder) = with_crashes();
        let seen = super::look(&pc);
        assert_eq!(names_of(&seen), ["bar", "foo"]);
        let chosen: BTreeSet<String> = ["foo".to_string()].into();
        let fix = deleting(&pc, &seen.crashes, Some(&chosen));
        assert_eq!(told(&fix), "f/var/lib/systemd/coredump/core.foo.1000.a.7.1.zst\0p/usr/bin/foo\0");
        assert!(fix.root && fix.title == "Delete the crash reports of foo", "{}", fix.title);
        assert!(fix.note.starts_with("  foo: 2 crashes\n1 file with a picture of the memory goes, 2 KB."), "{}", fix.note);
        assert!(fix.lost.starts_with("Nothing brings them back"));
        let there = files(&pc, &seen.crashes);
        assert_eq!(there.len(), 1 + usize::from(pc.exists("/etc/passwd")));
        assert!(!deleted(&pc, &seen.crashes, Some(&chosen), true, &there).unwrap()); // the file is still there: it didn't work
        assert_eq!(super::look(&pc).crashes.len(), 3);
        std::fs::remove_file(pc.path("/var/lib/systemd/coredump/core.foo.1000.a.7.1.zst")).unwrap();
        assert!(deleted(&pc, &seen.crashes, Some(&chosen), true, &there).unwrap());
        let after = super::look(&pc);
        assert_eq!(names_of(&after), ["bar"]);
        assert!(after.about.starts_with("1 crash of 1 program in the last 30 days. 2 that you have deleted aren't counted."), "{}", after.about);
        // a new one is there again
        let newest = seen.crashes.iter().filter(|c| c.name == "foo").map(|c| c.time).fold(0.0, f64::max);
        assert!(newest + 1.0 < NOW);
        // also when that was before the others were deleted: nobody has seen it, and its file is still there
        assert!(!Deleted::load(&pc).has(&Crash::new("foo", "", None, newest + 1.0, "", vec![])));
        assert_eq!((records(&pc, 7, false).crashes.len(), records(&pc, 7, false).deleted), (1, 2));
    }

    #[test]
    fn deleting_the_reports_of_a_script() {
        let (pc, _folder) = with_crashes();
        let crash = |name: &str, exe: &str| Crash::new(name, exe, Some(6), NOW, "", vec![]);
        let all = [crash("one.py", "/usr/bin/python3.14"), crash("foo", "/usr/bin/foo")];
        let said = |name: &str| deleting(&pc, &all, Some(&[name.to_string()].into())).note.contains("other scripts for python3.14");
        assert!(!said("one.py"));
        std::fs::create_dir_all(pc.path("/var/spool/abrt")).unwrap();
        assert!(said("one.py") && !said("foo"));
    }

    #[test]
    fn deleting_what_only_the_log_knows() {
        let (pc, _folder) = with_crashes();
        let seen = super::look(&pc);
        let chosen: BTreeSet<String> = ["bar".to_string()].into();
        let fix = deleting(&pc, &seen.crashes, Some(&chosen)); // whatever a record says, only files of the system's folders count
        assert!(!fix.root && !fix.note.contains("picture"), "{}", fix.note);
        // the reports of the system are sorted by the path of the program, and this one has none
        let nameless = [Crash::new("bar", "", Some(6), NOW, "", vec![])];
        std::fs::create_dir_all(pc.path("/var/spool/abrt")).unwrap();
        assert!(!deleting(&pc, &nameless, Some(&chosen)).root && deleting(&pc, &nameless, None).root);
        std::fs::create_dir_all(pc.path("/var/spool/abrt")).unwrap(); // there can be something in it that this account can't see
        assert_eq!(told(&deleting(&pc, &seen.crashes, Some(&chosen))), "p/usr/bin/bar\0");
    }

    #[test]
    fn deleting_all_of_them() {
        let (pc, _folder) = with_crashes();
        let seen = super::look(&pc);
        let fix = deleting(&pc, &seen.crashes, None);
        assert!(told(&fix) == "all" && fix.note.contains("those of other accounts"));
        std::fs::remove_dir_all(pc.path("/var/lib/systemd")).unwrap();
        // the never-touch list can keep one folder: what is gone from another one still counts
        let there = files(&pc, &seen.crashes);
        assert!(!deleted(&pc, &seen.crashes, None, true, &there).unwrap() || pc.exists("/etc/passwd"));
        assert!(super::look(&pc).crashes.iter().all(|c| c.name == "bar"));
        std::fs::remove_file(pc.path("/etc/passwd")).unwrap();
        assert!(deleted(&pc, &seen.crashes, None, true, &there).unwrap());
        assert!(super::look(&pc).crashes.is_empty());
        assert!(!deleting(&pc, &[], None).root);
    }

    /// What was deleted once stays so when everything is deleted, and a crash from a clock that was ahead hides no other one.
    #[test]
    fn deleting_one_and_then_all() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).at(NOW);
        let crash = |name: &str, time: f64| Crash::new(name, "", None, time, "", vec![]);
        let all = [crash("a", NOW - 100.0), crash("b", NOW - 200.0), crash("ahead", NOW + 9000.0)];
        let there = BTreeSet::new();
        let hidden = |crash: &Crash| Deleted::load(&pc).has(crash);
        assert!(deleted(&pc, &all, Some(&["a".to_string()].into()), true, &there).unwrap());
        assert!(hidden(&all[0]) && !hidden(&all[1]) && !hidden(&all[2]));
        assert!(deleted(&pc, &all[1..], None, true, &there).unwrap());
        assert!(all.iter().all(hidden));
        assert!(!hidden(&crash("a", NOW + 10.0)) && !hidden(&crash("ahead", NOW + 20.0)) && !hidden(&crash("c", NOW + 9001.0)));
        // a note with such a time in it says nothing before that time has come
        std::fs::write(deleted_file(&pc), format!(r#"{{"all": {}, "programs": {{"a": {}}}}}"#, NOW + 9e6, NOW + 9e6)).unwrap();
        assert!(!hidden(&crash("a", NOW - 1.0)) && !hidden(&crash("b", NOW - 1.0)));
    }

    /// The clock is behind for a while, and in that time one is deleted again.
    #[test]
    fn deleting_while_the_clock_is_behind() {
        let folder = tempfile::tempdir().unwrap();
        let (pc, behind) = (Pc::pretend(folder.path()).at(NOW), Pc::pretend(folder.path()).at(NOW - 5000.0));
        let all = ["a", "b"].map(|name| Crash::new(name, "", None, NOW - 9000.0, "", vec![]));
        let newest = Crash::new("b", "", None, NOW - 10.0, "", vec![]);
        let there = BTreeSet::new();
        assert!(deleted(&pc, &[&all[..], &[newest]].concat(), None, true, &there).unwrap());
        let hidden = |pc: &Pc| all.iter().filter(|c| Deleted::load(pc).has(c)).count();
        assert_eq!((hidden(&pc), hidden(&behind)), (2, 0));
        assert!(deleted(&behind, &all, Some(&["a".to_string()].into()), true, &there).unwrap());
        assert_eq!((hidden(&behind), hidden(&pc)), (1, 2));
    }

    /// The window for the password was closed, or the helper left something where it is.
    #[test]
    fn a_step_that_did_not_work() {
        let (pc, _folder) = with_crashes();
        let crash = |name: &str, time: f64, file: &str| Crash { file: file.into(), ..Crash::new(name, "", None, time, "", vec![]) };
        let (one, two) = ("/var/lib/systemd/coredump/one", "/var/lib/systemd/coredump/two");
        [one, two].iter().for_each(|file| drop(pc.put(file, "x")));
        // the file of the first one was gone before
        let all = [crash("log", NOW - 9.0, ""), crash("old", NOW - 8.0, "/var/lib/systemd/coredump/gone"), crash("one", NOW - 7.0, one)];
        let all = [&all[..], &[crash("two", NOW - 6.0, two), crash("two", NOW - 5.0, "")]].concat();
        let there = files(&pc, &all);
        assert!(!deleted(&pc, &all, None, false, &there).unwrap());
        let hidden = |pc: &Pc| all.iter().filter(|c| Deleted::load(pc).has(c)).map(|c| c.name.clone()).collect::<Vec<_>>();
        assert_eq!(hidden(&pc), Vec::<String>::new());
        // it did a part of it
        [one, two].iter().for_each(|file| std::fs::remove_file(pc.path(file)).unwrap());
        assert!(!deleted(&pc, &all, None, false, &there).unwrap());
        assert_eq!(hidden(&pc), ["one"]);
    }

    #[test]
    fn where_it_went_wrong() {
        let place = |files: &[&str]| {
            let frames = files.iter().map(|f| Frame { function: "x".into(), file: f.to_string() }).collect();
            Crash { frames, ..Crash::new("app", "/usr/bin/app (deleted)", None, 0.0, "", vec![]) }.place()
        };
        assert_eq!(place(&["libc.so.6", "n/a", "ld-linux-x86-64.so.2", "libm-2.31.so", "app"]), Place::Own);
        assert_eq!(place(&["libglib-2.0.so.0", "libgallium-25.1.so", "app"]), Place::Mesa);
        assert_eq!(place(&["libother.so", "libnvidia-glcore.so"]), Place::Unclear);
        assert_eq!(place(&[]), Place::Unclear);
    }
}
