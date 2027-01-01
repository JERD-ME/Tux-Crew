// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! "What's wrong?": the troubles that people have with a PC, and which checks say more about each. Nearly all of them are the checks of the other
//! pages. Nothing here changes anything.

use std::collections::BTreeSet;

use crate::bluetooth::{self, Bluetooth};
use crate::controllers::{self, Way};
use crate::looks::{Look, Verdict};
use crate::pc::Pc;
use crate::report::Report;
use crate::step::Mark;
use crate::system::{Pm, System, own_battery};
use crate::tasks::{self, Names, Reader};
use crate::text::{date, human};
use crate::{
    checks, clock, codecs, confine, crashes, drivers, energy, live, netcheck, overview, power, restore, sleep, sound, startup, tr, trash, trn,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Trouble {
    Slow,
    SlowStart,
    NoInternet,
    NoSound,
    NoMicrophone,
    Bluetooth,
    DiskFull,
    Crashes,
    Videos,
    Graphics,
    Updates,
    Hot,
    Battery,
    Deleted,
    Controller,
    Sleep,
}

/// Percent of the whole processor from which on a program is worth a word, and of the memory.
const BUSY: f64 = 15.0;
/// The same of one of its threads. Something that is stuck in a loop never needs more than one.
const BUSY_ONE: f64 = 85.0;
const LARGE: f64 = 0.25;
/// Share of time (percent) in which programs waited for memory or for a disk.
const WAITED: f64 = 10.0;

/// Those that this PC can have, in the order in which they are asked for most.
pub fn troubles(pc: &Pc) -> Vec<Trouble> {
    use Trouble as T;
    let all = [
        T::Slow,
        T::NoInternet,
        T::NoSound,
        T::NoMicrophone,
        T::Videos,
        T::Crashes,
        T::DiskFull,
        T::Updates,
        T::Deleted,
        T::Graphics,
        T::Sleep,
        T::Controller,
        T::Bluetooth,
        T::Hot,
        T::Battery,
        T::SlowStart,
    ];
    let fits = |t: &T| match t {
        T::Battery => own_battery(pc),
        T::Bluetooth => !matches!(bluetooth::read(pc), Bluetooth::Missing | Bluetooth::None),
        _ => true,
    };
    all.into_iter().filter(fits).collect()
}

impl Trouble {
    pub fn title(self) -> String {
        match self {
            Trouble::Slow => tr!("The PC is slow"),
            Trouble::SlowStart => tr!("Starting takes long"),
            Trouble::NoInternet => tr!("No internet, or a bad one"),
            Trouble::NoSound => tr!("No sound"),
            Trouble::NoMicrophone => tr!("The microphone doesn't work"),
            Trouble::Bluetooth => tr!("Bluetooth doesn't connect"),
            Trouble::DiskFull => tr!("The disk is full"),
            Trouble::Crashes => tr!("A program crashes or doesn't start"),
            Trouble::Videos => tr!("Videos don't play"),
            Trouble::Graphics => tr!("The screen flickers or has a low resolution, or games are slow"),
            Trouble::Updates => tr!("Updates don't work"),
            Trouble::Hot => tr!("It gets hot or loud"),
            Trouble::Battery => tr!("The battery doesn't last"),
            Trouble::Deleted => tr!("Files were deleted by mistake, or are gone"),
            Trouble::Controller => tr!("A game controller doesn't work"),
            Trouble::Sleep => tr!("It doesn't sleep, or wakes up by itself"),
        }
    }

    /// What looks for the reason.
    pub fn looks(self) -> (Vec<Look>, Verdict) {
        let one = |name: String, check: checks::Check| Look::check((name, check));
        let busy = || Look::new(tr!("Programs"), |pc, _| programs(pc, true));
        let of_overview = |name: String| Look::check(overview::checks().into_iter().find(|(title, _)| *title == name).expect("it is one of them"));
        let heat = || of_overview(tr!("Temperatures"));
        let disk = || one(tr!("Disk space"), |pc, system| Some(checks::check_disk(pc, system)));
        let drivers = || one(tr!("Drivers"), drivers::check);
        let profile = || one(tr!("Power profile"), |pc, _| profile(pc));
        let all = match self {
            Trouble::NoInternet => return netcheck::looks(),
            Trouble::Slow => vec![
                busy(),
                one(tr!("Memory"), |pc, _| memory(pc)),
                one(tr!("Disk speed"), |pc, _| waiting_for_disk(pc)),
                heat(),
                profile(),
                disk(),
                drivers(),
            ],
            Trouble::SlowStart => vec![of_overview(tr!("Startup time")), one(tr!("Startup items"), |pc, _| Some(starters(pc)))],
            Trouble::NoSound => vec![Look::new(tr!("Sound output"), sound::check_output)],
            Trouble::NoMicrophone => vec![Look::new(tr!("Microphone"), sound::check_input)],
            Trouble::Bluetooth => vec![Look::new(tr!("Bluetooth"), |pc, _| radio(pc)), drivers()],
            Trouble::DiskFull => vec![disk()],
            Trouble::Crashes => vec![
                Look::new(tr!("Crashes"), |pc, _| crashed(pc)),
                Look::new(tr!("Blocked programs"), |pc, _| confine::blocked(pc).into_iter().collect()),
                disk(),
                one(tr!("Memory"), |pc, _| memory(pc)),
                drivers(),
            ],
            Trouble::Videos => vec![Look::new(tr!("Video codecs"), codecs::look), drivers()],
            Trouble::Graphics => vec![drivers(), one(tr!("Desktop"), |pc, _| session(pc)), busy(), heat(), profile()],
            Trouble::Updates => vec![
                one(tr!("Updates and packages (can take a minute)"), |pc, system| Some(checks::check_packages(pc, system))),
                one(tr!("Other package managers"), in_use),
                disk(),
                one(tr!("Date & Time"), |pc, _| Some(time(pc))),
                Look::new(tr!("Network"), |pc, system| {
                    let (looks, verdict) = netcheck::looks();
                    let found: Vec<Report> = looks.into_iter().flat_map(|look| (look.run)(pc, system)).collect();
                    let end = verdict(&found).map(|r| Report { title: tr!("Network"), ..r }.go("NETWORK CHECK"));
                    end.into_iter().collect()
                }),
            ],
            Trouble::Hot => vec![heat(), busy(), profile()],
            Trouble::Battery => vec![busy(), profile(), Look::new(tr!("What keeps it awake"), |pc, _| awake(pc))],
            Trouble::Deleted => vec![
                one(tr!("Trash"), |pc, _| Some(in_trash(pc))),
                one(tr!("Restore points"), |pc, _| earlier(pc)),
                one(tr!("Backups"), |pc, _| Some(kept(pc))),
            ],
            Trouble::Controller => {
                vec![Look::new(tr!("Game controllers"), |pc, _| pads(pc)), Look::new(tr!("Bluetooth"), |pc, _| radio_for_pads(pc))]
            }
            Trouble::Sleep => vec![
                one(tr!("The last time"), |pc, _| Some(night(pc))),
                Look::new(tr!("What keeps it awake"), |pc, _| awake(pc)),
                one(tr!("Jobs that wake it"), |pc, _| Some(alarms(pc))),
                one(tr!("NVIDIA graphics card"), |pc, _| card(pc)),
            ],
        };
        (all, Box::new(move |found| verdict(self, found)))
    }
}

/// The first thing that isn't right, and otherwise what to do next. None: the one line that there is says it all.
fn verdict(trouble: Trouble, found: &[Report]) -> Option<Report> {
    let title = tr!("What it comes to");
    let wrong: Vec<&Report> = found.iter().filter(|r| r.status == Mark::Warn).collect();
    Some(match &wrong[..] {
        [_] if found.len() == 1 => return None,
        [] => {
            let next = match trouble {
                Trouble::NoSound if found.iter().all(|r| !r.unknown) => tr!(
                    "The sound system looks right. If you still hear nothing, look at the cable, the switch and the volume of the loudspeakers, or choose another device below."
                ),
                Trouble::DiskFull if found.iter().all(|r| !r.unknown) => tr!("The disk isn't full. If a program says so, it can mean its own limit."),
                Trouble::Videos if found.iter().all(|r| !r.unknown) => tr!(
                    "The codecs are here. If only one website doesn't play, load it again or try another browser. Films that you pay for often need copy protection (DRM), which Firefox asks about and has a switch for in its settings."
                ),
                Trouble::Deleted => {
                    let next = tr!(
                        "Look into these first: there, files still have their names. If it is in none of them, save nothing more on that drive, and look for it with “Recover files”."
                    );
                    return Some(Report::new(title, Mark::Info, next).go("RECOVER FILES"));
                }
                Trouble::Controller => {
                    let next = tr!(
                        "See under “Controllers” whether each button and stick answers. If they do and only one game doesn't react, look into the settings of that game, or turn Steam Input on or off for it in Steam."
                    );
                    return Some(Report::new(title, Mark::Info, next).go("CONTROLLERS"));
                }
                Trouble::Sleep => {
                    let next = tr!(
                        "“Sleep” shows what woke the PC and which devices may do it. If it wakes up by itself, keep one after the other from it there."
                    );
                    return Some(Report::new(title, Mark::Info, next).go("SLEEP"));
                }
                _ => tr!("Nothing here explains it. If you ask in a forum, the help report has what others need to know about your PC."),
            };
            Report::new(title, Mark::Info, next).go("HELP REPORT")
        }
        // several of one kind, such as controllers, have the same title
        [one, more @ ..] if more.iter().all(|r| r.title == one.title) => {
            Report::new(title, Mark::Warn, tr!("Most likely: {title}. {summary}", title = one.title, summary = one.summary))
        }
        [first, ..] => {
            let mut names: Vec<&str> = vec![];
            for one in &wrong {
                if !names.contains(&one.title.as_str()) {
                    names.push(&one.title);
                }
            }
            let names = names.join(", ");
            Report::new(
                title,
                Mark::Warn,
                tr!("Several things can cause it: {names}. Begin with the first: {summary}", names, summary = first.summary),
            )
        }
    })
}

// ---------- checks that no other page has ----------

/// What uses the processor and the memory most. It looks for a second.
fn programs(pc: &Pc, wait: bool) -> Vec<Report> {
    let mut reader = Reader::default();
    reader.read(pc);
    if wait && !pc.made_up() {
        pc.sleep(1.5);
    }
    let running = reader.read(pc);
    let mut names = Names::default();
    names.refresh(pc);
    names.learn(pc, running.iter().map(|t| t.unit.as_str()));
    let groups = tasks::arrange(running, &names, pc.uid);
    let whole = memory_of(pc).map_or(0, |m| m.whole);
    let used =
        |g: &tasks::Group| Used { name: g.title.clone(), cpu: g.cpu(), most: g.tasks.iter().map(|t| t.cpu).fold(0.0, f64::max), memory: g.memory() };
    vec![judge(groups.iter().map(used).collect(), whole, tasks::cores())]
}

struct Used {
    name: String,
    /// Percent of the whole processor.
    cpu: f64,
    /// The same, but only of the one process that needs the most.
    most: f64,
    memory: u64,
}

/// whole: the memory. threads: how many the processor has.
fn judge(mut all: Vec<Used>, whole: u64, threads: f64) -> Report {
    let title = tr!("Programs");
    all.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
    let mut lines = vec![tr!("What uses the processor most:")];
    lines.extend(all.iter().take(8).map(|p| format!("  {}: {:.0} %, {}", p.name, p.cpu, human(p.memory))));
    let one = |p: &Used| p.most * threads >= BUSY_ONE;
    let in_words = |p: &Used| match p.cpu >= BUSY {
        true => format!("{} ({:.0} %)", p.name, p.cpu),
        false => tr!("{name} (one of {n} threads all the time)", name = p.name, n = format!("{threads:.0}")),
    };
    let busy: Vec<String> = all.iter().filter(|p| p.cpu >= BUSY || one(p)).map(in_words).collect();
    all.sort_by_key(|p| std::cmp::Reverse(p.memory));
    lines.extend([String::new(), tr!("What uses the most memory:")]);
    lines.extend(all.iter().take(8).map(|p| format!("  {}: {}", p.name, human(p.memory))));
    let large: Vec<String> =
        all.iter().filter(|p| whole > 0 && p.memory as f64 >= whole as f64 * LARGE).map(|p| format!("{} ({})", p.name, human(p.memory))).collect();
    let (mark, words) = match (busy.is_empty(), large.is_empty()) {
        (true, true) => (Mark::Ok, tr!("None keeps the processor busy right now")),
        (false, _) => (Mark::Warn, tr!("These keep the processor busy: {names}", names = busy.join(", "))),
        (true, false) => (Mark::Info, tr!("These use a lot of memory: {names}", names = large.join(", "))),
    };
    Report::new(title, mark, words).details(lines.join("\n")).go("TASK MANAGER")
}

struct Memory {
    whole: u64,
    free: u64,
    swap: u64,
    swapped: u64,
}

fn memory_of(pc: &Pc) -> Option<Memory> {
    let text = pc.read("/proc/meminfo")?;
    let get = |key: &str| {
        text.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix(':')?.split_whitespace().next()?.parse::<u64>().ok()).map(|kb| kb * 1024)
    };
    let (whole, free) = (get("MemTotal")?, get("MemAvailable")?);
    let swap = get("SwapTotal").unwrap_or(0);
    Some(Memory { whole, free, swap, swapped: swap.saturating_sub(get("SwapFree").unwrap_or(0)) })
}

/// Percent of the last minute in which something had to wait for it.
fn pressure(pc: &Pc, what: &str) -> Option<f64> {
    let text = pc.read(format!("/proc/pressure/{what}"))?;
    text.lines().find(|line| line.starts_with("some"))?.split_whitespace().find_map(|word| word.strip_prefix("avg60="))?.parse().ok()
}

fn memory(pc: &Pc) -> Option<Report> {
    let m = memory_of(pc)?;
    let waited = pressure(pc, "memory"); // some kernels don't measure it
    let mut lines = vec![tr!("{free} of {whole} are free", free = human(m.free), whole = human(m.whole))];
    if m.swap > 0 {
        lines.push(tr!("{used} of {whole} were moved to swap", used = human(m.swapped), whole = human(m.swap)));
    }
    let percent = format!("{:.0}", waited.unwrap_or_default());
    if waited.is_some() {
        lines.push(tr!("In the last minute, programs waited for memory {percent} % of the time.", percent));
    }
    let (mark, words) = if (m.free as f64) < m.whole as f64 * 0.05 {
        (Mark::Warn, tr!("Nearly full: only {free} of {whole} are free. Close what uses the most", free = human(m.free), whole = human(m.whole)))
    } else if waited.is_some_and(|waited| waited >= WAITED) {
        (Mark::Warn, tr!("Programs waited for memory {percent} % of the last minute. Close what uses the most", percent))
    } else {
        (Mark::Ok, lines[0].clone())
    };
    Some(Report::new(tr!("Memory"), mark, words).details(lines.join("\n")).go("TASK MANAGER"))
}

fn waiting_for_disk(pc: &Pc) -> Option<Report> {
    let waited = pressure(pc, "io")?;
    let percent = format!("{waited:.0}");
    let (mark, words) = if waited >= 2.0 * WAITED {
        (Mark::Warn, tr!("Programs waited for a disk {percent} % of the last minute: something reads or writes a lot, or a disk is slow", percent))
    } else {
        (Mark::Ok, tr!("Programs hardly wait for a disk ({percent} %)", percent))
    };
    Some(Report::new(tr!("Disk speed"), mark, words).go("TASK MANAGER"))
}

fn profile(pc: &Pc) -> Option<Report> {
    let now = power::look(pc)?;
    let saves = now.now.contains("power-saver") || now.now.contains("powersave");
    let (mark, words) = if saves {
        (Mark::Info, tr!("{profile} is on, which saves power and is slower", profile = now.now))
    } else {
        (Mark::Ok, tr!("{profile} is on", profile = now.now))
    };
    Some(Report::new(tr!("Power profile"), mark, words).go("POWER"))
}

fn starters(pc: &Pc) -> Report {
    let on: Vec<String> = startup::entries(pc).into_iter().filter(|e| e.on).map(|e| e.name).collect();
    let words = crate::trn!("{n} app starts when you sign in", "{n} apps start when you sign in", on.len());
    let mark = if on.len() > 12 { Mark::Info } else { Mark::Ok };
    Report::new(tr!("Startup items"), mark, words).details(on.join("\n")).go("STARTUP")
}

fn radio(pc: &Pc) -> Vec<Report> {
    let title = tr!("Bluetooth");
    let say = |mark, words: String| vec![Report::new(title.clone(), mark, words).go("BLUETOOTH")];
    match bluetooth::read(pc) {
        Bluetooth::Missing | Bluetooth::None => say(Mark::Info, tr!("This PC has no Bluetooth, or it can't be asked")),
        Bluetooth::Off | Bluetooth::Silent => say(Mark::Warn, tr!("The Bluetooth service doesn't answer")),
        Bluetooth::Here(radio) if !radio.on => say(Mark::Warn, tr!("Bluetooth is switched off")),
        Bluetooth::Here(radio) => {
            let known: Vec<String> = radio
                .devices
                .iter()
                .filter(|d| d.paired)
                .map(|d| if d.connected { tr!("{name}: connected", name = d.name) } else { tr!("{name}: not connected", name = d.name) })
                .collect();
            let words = tr!("It is on. If a device doesn't connect: forget it on the page Connections, switch it off and on, and pair it again");
            vec![Report::new(title, Mark::Ok, words).details(known.join("\n")).go("BLUETOOTH")]
        }
    }
}

/// Bluetooth that is off is no reason when a controller is there already.
fn radio_for_pads(pc: &Pc) -> Vec<Report> {
    let mut found = radio(pc);
    if controllers::read(pc).controllers.iter().any(|one| one.pad.way != Way::Program) {
        found.iter_mut().filter(|one| one.status == Mark::Warn).for_each(|one| one.status = Mark::Info);
    }
    found
}

fn crashed(pc: &Pc) -> Vec<Report> {
    let (found, about) = crashes::find(pc);
    if found.is_empty() {
        let mark = if crashes::are_recorded(pc) { Mark::Ok } else { Mark::Info };
        return vec![Report::new(tr!("Crashes"), mark, about).go("CRASHES")];
    }
    found.into_iter().take(4).map(|r| r.go("CRASHES")).collect()
}

fn session(pc: &Pc) -> Option<Report> {
    let kind = pc.env("XDG_SESSION_TYPE")?;
    Some(
        Report::new(tr!("Desktop"), Mark::Info, tr!("It runs on {kind}", kind = if kind == "wayland" { "Wayland".into() } else { kind }))
            .go("REPAIRS"),
    )
}

/// Two can't work at the same time.
fn in_use(pc: &Pc, system: &System) -> Option<Report> {
    if system.pm == Pm::None {
        return None;
    }
    let title = tr!("Other package managers");
    Some(match live::other_manager(pc, &BTreeSet::new()) {
        Some(name) => Report::new(title, Mark::Warn, tr!("{name} is at work. Others have to wait until it has finished", name)),
        None => Report::new(title, Mark::Ok, tr!("None is at work")),
    })
}

fn time(pc: &Pc) -> Report {
    let title = tr!("Date & Time");
    let now = clock::read(pc);
    let report = match now.ntp {
        // updates fail then as well
        Some(true) if !now.right => Report::new(title, Mark::Warn, tr!("On, but no time server has answered yet")),
        Some(true) => Report::new(title, Mark::Ok, tr!("The clock is set over the network")),
        Some(false) => Report::new(title, Mark::Info, tr!("The clock isn't set over the network. When it is wrong, secure connections fail")),
        None => Report::new(title, Mark::Info, tr!("Not known")),
    };
    report.go("DATE & TIME")
}

/// What was only put into the trash is still there.
fn in_trash(pc: &Pc) -> Report {
    let title = tr!("Trash");
    match trash::count(pc) {
        0 => Report::new(title, Mark::Ok, tr!("Nothing is in it")),
        n => Report::new(
            title,
            Mark::Info,
            trn!("{n} thing is in it. Your file manager can put it back", "{n} things are in it. Your file manager can put them back", n),
        ),
    }
}

/// None: this system has no snapshots.
fn earlier(pc: &Pc) -> Option<Report> {
    let title = tr!("Restore points");
    let n = restore::points(pc).len();
    if n == 0 {
        return None;
    }
    let words =
        trn!("There is {n}. It has the files of the system, and maybe yours", "There are {n}. They have the files of the system, and maybe yours", n);
    Some(Report::new(title, Mark::Info, words).go("RESTORE POINTS"))
}

fn kept(_: &Pc) -> Report {
    Report::new(tr!("Backups"), Mark::Info, tr!("If you make any, look into the last one")).go("BACKUPS")
}

fn awake(pc: &Pc) -> Vec<Report> {
    let title = tr!("What keeps it awake");
    let Some(all) = energy::awake(pc) else { return vec![Report::unknown(title, tr!("Not known")).go("SLEEP")] };
    if all.is_empty() {
        return vec![Report::new(title, Mark::Ok, tr!("No program has told the system to stay awake")).go("SLEEP")];
    }
    let names: Vec<String> = all.iter().map(|a| a.who.clone()).collect();
    vec![Report::new(title, Mark::Info, tr!("These keep it from resting: {names}", names = names.join(", "))).go("SLEEP")]
}

fn pads(pc: &Pc) -> Vec<Report> {
    let title = tr!("Game controllers");
    let say = |mark, words: String| Report::new(title.clone(), mark, words).go("CONTROLLERS");
    let all = controllers::read(pc);
    let mut found: Vec<Report> = all.idle.iter().map(|one| say(Mark::Warn, tr!("No driver works with this one: {name}", name = one.name))).collect();
    for one in all.controllers.iter().filter(|one| one.pad.way != Way::Program) {
        let name = &one.pad.name;
        found.push(match () {
            () if !one.usable => say(Mark::Warn, tr!("Your account may not use {name}", name)),
            () if one.battery.as_ref().is_some_and(controllers::Battery::is_low) => {
                say(Mark::Warn, tr!("The battery of {name} is almost empty", name))
            }
            () if one.raw == Some(false) => say(Mark::Info, tr!("{name} works, but Steam and some games can't use all of it", name)),
            () => say(Mark::Ok, tr!("{name} is connected and may be used", name)),
        });
    }
    if found.is_empty() {
        return vec![say(Mark::Info, tr!("None is connected. Connect it with a cable or over Bluetooth, and switch it on"))];
    }
    if all.makes == Some(false) {
        found.push(say(Mark::Info, tr!("Steam Input can't work, because your account may not make virtual controllers")));
    }
    found
}

/// How the last time went that it should sleep.
fn night(pc: &Pc) -> Report {
    let title = tr!("The last time");
    let Some(all) = sleep::slept(pc) else { return Report::unknown(title, tr!("The log of the system can't be read")).go("SLEEP") };
    let Some(one) = all.first() else {
        return Report::new(title, Mark::Info, tr!("The PC didn't sleep in the last 30 days")).go("SLEEP");
    };
    let last = sleep::last(pc, one);
    let by = last.woke.first().map(|one| one.name.clone());
    let (mark, words) = match one.long() {
        _ if one.failed => (Mark::Warn, tr!("It couldn't fall asleep")),
        None => (Mark::Warn, tr!("It didn't come back from sleep, or its power was cut")),
        Some(long) if long < sleep::SHORT => {
            let time = live::minutes(long);
            (
                Mark::Warn,
                by.map_or_else(
                    || tr!("It was awake again after {time}", time),
                    |name| tr!("It was awake again after {time}, woken by {name}", time, name),
                ),
            )
        }
        Some(long) => {
            let time = live::minutes(long);
            (Mark::Ok, by.map_or_else(|| tr!("It slept for {time}", time), |name| tr!("It slept for {time} and was woken by {name}", time, name)))
        }
    };
    Report::new(title, mark, words).details(last.errors.join("\n")).go("SLEEP")
}

fn alarms(pc: &Pc) -> Report {
    let title = tr!("Jobs that wake it");
    let (all, clock) = sleep::alarms(pc);
    let Some(all) = all else { return Report::unknown(title, tr!("Not known")).go("SLEEP") };
    if let Some(at) = clock.filter(|_| all.is_empty()) {
        let time = date(at, "%Y-%m-%d %H:%M");
        return Report::new(title, Mark::Info, tr!("A program has set the clock of the mainboard, which wakes it at {time}", time)).go("SLEEP");
    }
    if all.is_empty() {
        return Report::new(title, Mark::Ok, tr!("No job of the system is set to wake it")).go("SLEEP");
    }
    let names: Vec<&str> = all.iter().map(|one| one.unit.as_str()).collect();
    Report::new(title, Mark::Info, tr!("These may wake it at a set time: {names}", names = names.join(", "))).go("TIMERS")
}

fn card(pc: &Pc) -> Option<Report> {
    let title = tr!("NVIDIA graphics card");
    Some(match sleep::graphics(pc)? {
        sleep::Graphics::Ready => Report::new(title, Mark::Ok, tr!("Ready for sleep")).go("SLEEP"),
        sleep::Graphics::ServicesOff(_) => Report::new(
            title,
            Mark::Warn,
            tr!("The services that put the graphics card to sleep are off, so the PC may not fall asleep, or wake up with a black screen"),
        )
        .go("SLEEP"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn pc() -> (TempDir, Pc) {
        let top = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(top.path());
        (top, pc)
    }
    const ALL: [Trouble; 16] = {
        use Trouble as T;
        [
            T::Slow,
            T::SlowStart,
            T::NoInternet,
            T::NoSound,
            T::NoMicrophone,
            T::Bluetooth,
            T::DiskFull,
            T::Crashes,
            T::Videos,
            T::Graphics,
            T::Updates,
            T::Hot,
            T::Battery,
            T::Deleted,
            T::Controller,
            T::Sleep,
        ]
    };

    #[test]
    fn only_troubles_that_this_pc_can_have() {
        let (_top, pc) = pc();
        let here = troubles(&pc);
        assert!(!here.contains(&Trouble::Battery) && !here.contains(&Trouble::Bluetooth) && here.len() == 14);
        pc.put("/sys/class/power_supply/BAT0/type", "Battery\n");
        pc.put("/sys/class/power_supply/BAT0/present", "1\n");
        assert!(troubles(&pc).contains(&Trouble::Battery));
    }

    #[test]
    fn each_ends_with_what_it_comes_to() {
        let (_top, pc) = pc();
        let pc = pc.answers(|_| Some((1, String::new())));
        let system = System::detect(&pc);
        for trouble in ALL.into_iter().filter(|t| *t != Trouble::NoInternet && *t != Trouble::Updates) {
            assert!(!trouble.title().is_empty());
            let (looks, verdict) = trouble.looks();
            assert!(!looks.is_empty());
            let found: Vec<Report> = looks.into_iter().flat_map(|look| (look.run)(&pc, &system)).collect();
            let wrong = found.iter().any(|r| r.status == Mark::Warn);
            let Some(end) = verdict(&found) else {
                assert!(wrong && found.len() == 1);
                continue;
            };
            assert_eq!(end.status == Mark::Warn, wrong, "{trouble:?}");
            assert_eq!(end.go.is_some(), !wrong, "{trouble:?}"); // to the help report
        }
    }

    #[test]
    fn what_it_comes_to() {
        let r = |title: &str, mark| Report::new(title, mark, format!("{title} is bad"));
        let say = |found: &[Report]| verdict(Trouble::Slow, found).unwrap().summary;
        assert!(say(&[r("a", Mark::Ok), r("b", Mark::Info)]).starts_with("Nothing here explains it."));
        assert_eq!(say(&[r("a", Mark::Ok), r("Disk", Mark::Warn)]), "Most likely: Disk. Disk is bad");
        assert_eq!(
            say(&[r("Heat", Mark::Warn), r("Disk", Mark::Warn)]),
            "Several things can cause it: Heat, Disk. Begin with the first: Heat is bad"
        );
    }

    #[test]
    fn a_disk_and_a_clock_that_nobody_knows() {
        let end = |r: Report| verdict(Trouble::DiskFull, &[r, Report::new("b", Mark::Ok, "")]).unwrap().summary;
        assert!(end(Report::new("a", Mark::Ok, "")).starts_with("The disk isn't full."));
        assert!(!end(Report::unknown("a", "")).starts_with("The disk isn't full."));
        let sound = |r: Report| verdict(Trouble::NoSound, &[r, Report::new("b", Mark::Ok, "")]).unwrap().summary;
        assert!(sound(Report::new("a", Mark::Ok, "")).starts_with("The sound system looks right."));
        assert!(!sound(Report::unknown("a", "")).starts_with("The sound system looks right."));
        let (_top, pc) = pc();
        pc.put("/run/systemd/system/x", "");
        let say = |right: &str| {
            let said = format!("Timezone=Europe/Berlin\nLocalRTC=no\nCanNTP=yes\nNTP=yes\nNTPSynchronized={right}\n");
            time(&pc.clone().answers(move |cmd| (cmd[0] == "timedatectl").then(|| (0, said.clone())))).status
        };
        assert_eq!((say("yes"), say("no")), (Mark::Ok, Mark::Warn));
    }

    #[test]
    fn controllers_and_sleep() {
        let (_top, pc) = pc();
        assert_eq!((pads(&pc).len(), pads(&pc)[0].status), (1, Mark::Info));
        pc.put("/proc/bus/input/devices", controllers::made_up::DEVICES);
        assert!(pads(&pc).iter().any(|r| r.status == Mark::Warn && r.summary.starts_with("Your account may not use ")), "{:?}", pads(&pc));
        // two with something wrong are two lines, and the sum of it all has their title once
        let two = ["One", "Two"].map(|name| Report::new(tr!("Game controllers"), Mark::Warn, format!("Not {name}")));
        let sum = verdict(Trouble::Controller, &two).unwrap();
        assert_eq!(sum.summary, "Most likely: Game controllers. Not One");
        let three = [two[0].clone(), two[1].clone(), Report::new(tr!("Bluetooth"), Mark::Warn, "Off")];
        let sum = verdict(Trouble::Controller, &three).unwrap();
        assert!(sum.summary.starts_with("Several things can cause it: Game controllers, Bluetooth."), "{}", sum.summary);
        assert!(night(&pc).unknown && card(&pc).is_none());
        let row = |id: &str, at: u32, more: &str| {
            format!(r#"{{"MESSAGE_ID":"{id}","_SOURCE_REALTIME_TIMESTAMP":"{at}000000","__MONOTONIC_TIMESTAMP":"{at}000","_BOOT_ID":"b"{more}}}"#)
        };
        let (before, after) = ("6bbd95ee977941e497c48be27c254128", "8811e6df2a8e40f58a94cea26f8ebf14");
        let say = |rows: Vec<String>| night(&pc.clone().programs(&[("journalctl", 0, &rows.join("\n"))]));
        let fine = say(vec![row(before, 100, ""), row(after, 4000, "")]);
        assert_eq!((fine.status, &fine.summary[..]), (Mark::Ok, "It slept for 1 h 5 min"));
        let short = say(vec![row(before, 100, ""), row(after, 104, "")]);
        assert_eq!((short.status, &short.summary[..]), (Mark::Warn, "It was awake again after 4 s"));
        assert_eq!(say(vec![row(before, 100, "")]).status, Mark::Warn);
        assert_eq!(say(vec![row(before, 100, ""), row(after, 101, r#","PRIORITY":"3""#)]).summary, "It couldn't fall asleep");
        assert_eq!(alarms(&pc).status, Mark::Ok);
        pc.put("/sys/class/rtc/rtc0/wakealarm", "99999999999\n");
        assert!(alarms(&pc).summary.starts_with("A program has set the clock of the mainboard"), "{:?}", alarms(&pc));
        pc.put("/run/systemd/system/x", "");
        assert!(alarms(&pc.clone().programs(&[("systemctl", 1, "")])).unknown);
    }

    #[test]
    fn what_uses_the_pc() {
        let gb = 1u64 << 30;
        let on = |threads: f64, list: &[(&str, f64, u64)]| {
            // two processes each, and one of them does nearly all
            let used = |(name, cpu, memory): &(&str, f64, u64)| Used { name: name.to_string(), cpu: *cpu, most: cpu * 0.97, memory: *memory };
            judge(list.iter().map(used).collect(), 16 * gb, threads)
        };
        let say = |list: &[(&str, f64, u64)]| on(4.0, list);
        let calm = say(&[("Files", 1.0, gb), ("Browser", 8.0, 3 * gb)]);
        assert_eq!(calm.status, Mark::Ok);
        assert!(calm.details.starts_with("What uses the processor most:\n  Browser: 8 %, 3.0 GB\n  Files: 1 %"), "{}", calm.details);
        let busy = say(&[("Files", 1.0, gb), ("Game", 42.4, 3 * gb), ("Index", 15.0, gb)]);
        assert_eq!((busy.status, busy.summary), (Mark::Warn, "These keep the processor busy: Game (42 %), Index (15 %)".into()));
        // in a loop on one thread, which isn't much of the whole
        let stuck = on(16.0, &[("Files", 5.0, gb), ("Index", 6.2, gb)]);
        assert_eq!((stuck.status, stuck.summary), (Mark::Warn, "These keep the processor busy: Index (one of 16 threads all the time)".into()));
        let large = say(&[("Browser", 2.0, 5 * gb)]);
        assert_eq!((large.status, large.summary), (Mark::Info, "These use a lot of memory: Browser (5.0 GB)".into()));
    }

    #[test]
    fn memory_and_disks() {
        let (_top, pc) = pc();
        assert!(memory(&pc).is_none() && waiting_for_disk(&pc).is_none() && awake(&pc)[0].unknown);
        let put = |free: u32| {
            pc.put(
                "/proc/meminfo",
                format!("MemTotal: 16000000 kB\nMemFree: 1 kB\nMemAvailable: {free} kB\nSwapTotal: 8000000 kB\nSwapFree: 6000000 kB\n"),
            )
        };
        put(8_000_000);
        let fine = memory(&pc).unwrap();
        assert_eq!((fine.status, fine.details.lines().count()), (Mark::Ok, 2)); // this kernel doesn't measure the waiting
        put(500_000);
        assert_eq!(memory(&pc).unwrap().status, Mark::Warn);
        put(8_000_000);
        pc.put("/proc/pressure/memory", "some avg10=0.00 avg60=12.50 avg300=0.00 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=1\n");
        let waited = memory(&pc).unwrap();
        assert_eq!((waited.status, waited.details.lines().count()), (Mark::Warn, 3));
        assert!(waited.summary.starts_with("Programs waited for memory 12 % of the last minute."), "{}", waited.summary);
        pc.put("/proc/pressure/io", "some avg10=0.00 avg60=3.00 avg300=0.00 total=1\n");
        assert_eq!(waiting_for_disk(&pc).unwrap().status, Mark::Ok);
        pc.put("/proc/pressure/io", "some avg10=0.00 avg60=33.00 avg300=0.00 total=1\n");
        assert_eq!(waiting_for_disk(&pc).unwrap().status, Mark::Warn);
    }
}
