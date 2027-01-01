// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view Sleep of the page Power: when the PC slept and what woke it, what keeps it awake, and what may wake it.

use crew::energy::{self, Awake};
use crew::live::minutes;
use crew::sleep::{self, Alarm, Counted, Device, Graphics, Known, Last, Mode, SHORT, Slept, forget_wake, let_wake, ready_graphics};
use crew::text::{capital, date};
use crew::{tr, trn};

use super::Pages;
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide};

pub type Sleep = ListPage<Nights>;

/// How many times are listed.
const MOST: usize = 12;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Keep,
    Let,
    Forget,
    Graphics,
}

#[derive(Default)]
pub struct Nights {
    /// Devices that have a rule, but aren't connected.
    gone: Vec<Known>,
}

/// One time. last: what the kernel knows about it, only for the newest one.
fn night(one: &Slept, last: Option<&Last>) -> Thing<Nights> {
    let long = one.long();
    let short = long.is_some_and(|long| long < SHORT);
    let state = match long {
        _ if one.failed => tr!("Couldn't sleep"),
        None => tr!("Didn't come back"),
        Some(long) if short => tr!("Awake again after {time}", time = minutes(long)),
        Some(long) => tr!("Slept for {time}", time = minutes(long)),
    };
    let mut more = vec![];
    match long {
        _ if one.failed => {
            more.push(tr!("Linux tried and gave up, mostly because a driver or a program didn't stop in time."));
            if last.is_none_or(|last| last.errors.is_empty()) {
                more.push(tr!("The page Crashes and logs shows what else was written down at that time."));
            }
        }
        None if one.hibernated => {
            more.push(tr!("Its memory was saved to the drive, but the next start was a fresh one. What was open then is lost."));
        }
        None => more.push(tr!(
            "Nothing was written down after that until the PC was started again. Its power may have run out or been cut, or it didn't wake up and was switched off. After a new graphics driver or kernel, the second is more likely."
        )),
        Some(_) if short => more.push(tr!("If you didn't wake it yourself, keep the device that did from it, if it is under “What can wake the PC” below.")),
        _ => (),
    }
    let mut by = String::new();
    if let Some(last) = last {
        more.extend(last.errors.iter().take(5).cloned());
        let names: Vec<&str> = last.woke.iter().map(|one| one.name.as_str()).collect();
        if let [first, others @ ..] = &names[..] {
            by = capital(&tr!("woken by {name}", name = first));
            if !others.is_empty() {
                more.push(tr!("At the same moment, Linux also noted: {names}. The likeliest reason comes first.", names = others.join(", ")));
            }
        } else if long.is_some() && !one.failed {
            by = tr!("Not known what woke it");
            more.push(tr!("Linux didn't note what woke it, or the PC was started again since. The power button doesn't always leave a note."));
        }
    }
    Thing::new(format!("slept {}", one.from), [date(one.from, "%Y-%m-%d %H:%M"), state, by])
        .group(tr!("The last times"))
        .shade(if one.failed || short || long.is_none() { Shade::Warn } else { Shade::Plain })
        .more(more.join("\n"))
}

fn keeps_awake(a: &Awake) -> Thing<Nights> {
    let more = tr!(
        "{who} (process {pid}) says why: {why}. Close it, or what it is doing, and the PC can rest again.",
        who = a.who,
        pid = a.pid,
        why = a.why
    );
    Thing::new(format!("awake {} {}", a.pid, a.what), [a.who.clone(), capital(&tr!("prevents: {what}", what = a.what)), a.why.clone()])
        .group(tr!("What keeps the PC awake"))
        .more(more)
}

fn device(one: &Device) -> Thing<Nights> {
    let state = if one.waker.on { tr!("May wake the PC") } else { tr!("Doesn't wake the PC") };
    let kind = match () {
        () if one.input => tr!("Keyboard, mouse or the like"),
        () if one.bridge => tr!("Connects other devices"),
        () => String::new(),
    };
    let mut more = vec![];
    if one.bridge && one.waker.on {
        more.push(tr!(
            "This is a part of the mainboard. On some boards, one of these wakes the PC a few seconds after it went to sleep. If that happens to you, keep them from it one after the other and try again."
        ));
    }
    if one.ours {
        more.push(tr!("You have set this here."));
    }
    more.push(tr!("Its name for the kernel: {name}", name = one.waker.name));
    Thing::new(format!("device {} {}", one.waker.known.bus.word(), one.waker.name), [one.name.clone(), state, kind])
        .group(tr!("What can wake the PC"))
        .shade(if one.waker.on { Shade::Plain } else { Shade::Dim })
        .more(more.join("\n"))
        .can(Some(one.clone()), [if one.waker.on { Act::Keep } else { Act::Let }])
}

/// What was set here for devices that aren't connected now.
fn away(gone: &[Known]) -> Option<Thing<Nights>> {
    (!gone.is_empty()).then(|| {
        let more = tr!(
            "You have set here whether devices of these models may wake the PC, and none of them is connected now: {models}. The rules stay until you take them back.",
            models = gone.iter().map(Known::model).collect::<Vec<_>>().join(", ")
        );
        let count = trn!("{n} rule", "{n} rules", gone.len());
        Thing::new("away", [tr!("Devices that aren't connected"), count, String::new()])
            .group(tr!("What can wake the PC"))
            .shade(Shade::Dim)
            .more(more)
            .can(None, [Act::Forget])
    })
}

/// The system didn't say. That isn't the same as nothing.
fn not_known(key: &str, name: String, group: String) -> Thing<Nights> {
    Thing::new(key, [name, tr!("Not known"), String::new()]).group(group).shade(Shade::Dim).more(tr!("The system didn't answer when it was asked."))
}

fn alarm(one: &Alarm) -> Thing<Nights> {
    let when = if one.next.is_empty() { String::new() } else { tr!("next: {time}", time = one.next) };
    Thing::new(format!("timer {}", one.unit), [one.unit.clone(), tr!("Wakes the PC at a set time"), when])
        .group(tr!("What can wake the PC"))
        .more(tr!("This timer is allowed to wake the PC for its job. Turn it off on the page Startup, under Timers, if you don't need it."))
}

fn how(mode: Mode, both: bool) -> Thing<Nights> {
    let (state, more) = match mode {
        Mode::Deep => (tr!("Deeply (S3)"), tr!("Everything is off but the memory. This needs the least power, and only a few devices can end it.")),
        Mode::Light => (
            tr!("Lightly (s2idle)"),
            tr!(
                "The processor only rests, and the rest of the PC saves power as well as it can. It wakes up faster, but uses more power, and more things can wake it."
            ),
        ),
        Mode::Never => (tr!("Not at all"), tr!("This PC, its firmware or this kernel offers no kind of sleep.")),
    };
    let other =
        if both { format!("\n{}", tr!("The firmware offers both kinds, and this one was chosen when Linux started.")) } else { String::new() };
    Thing::new("how", [tr!("How this PC sleeps"), state, String::new()]).group(tr!("Good to know")).more(more + &other)
}

fn tries(counted: &Counted) -> Option<Thing<Nights>> {
    let by = if counted.by.is_empty() { String::new() } else { tr!("the last time because of {name}", name = counted.by) };
    (counted.failed > 0).then(|| {
        let state = tr!("{worked} times it worked, {failed} times it didn't", worked = counted.worked, failed = counted.failed);
        Thing::new("tries", [tr!("Since the start of the PC"), state, by]).group(tr!("Good to know")).shade(Shade::Warn)
    })
}

fn card(graphics: &Graphics) -> Thing<Nights> {
    let thing = |state: String| Thing::new("nvidia", [tr!("NVIDIA graphics card"), state, String::new()]).group(tr!("Good to know"));
    match graphics {
        Graphics::Ready => thing(tr!("Ready for sleep")),
        Graphics::ServicesOff(names) => thing(tr!("Not set up for sleep"))
            .shade(Shade::Warn)
            .more(tr!(
                "The driver was told to save the memory of the card before the PC sleeps, but these services, which ask it to, are off: {names}. Then the PC often doesn't fall asleep, or the screen stays black afterwards.",
                names = names.join(", ")
            ))
            .can(None, [Act::Graphics]),
    }
}

impl Tool for Nights {
    type Act = Act;
    /// The device, if it is about one.
    type Item = Option<Device>;
    type Seen = Vec<Known>;

    fn page(pages: &mut Pages) -> &mut Sleep {
        &mut pages.sleep
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Sleep"),
            columns: vec![(tr!("What"), Wide::Rest(250.0)), (tr!("State"), Wide::Rest(200.0)), (tr!("More"), Wide::Rest(200.0))],
            lead: tr!("When the PC slept and what woke it, what keeps it awake, and what may wake it."),
            find: String::new(),
            buttons: vec![
                Button::line(Act::Keep, tr!("Keep it from waking the PC…")),
                Button::line(Act::Let, tr!("Let it wake the PC…")),
                Button::line(Act::Forget, tr!("Take it back…")),
                Button::line(Act::Graphics, tr!("Turn on the services for it…")),
            ],
        }
    }

    fn read(&self) -> Read<Nights> {
        Box::new(|work, _| {
            let pc = &work.pc;
            let slept = sleep::slept(pc);
            let mut things = vec![];
            for (n, one) in slept.iter().flatten().take(MOST).enumerate() {
                let last = (n == 0).then(|| sleep::last(pc, one));
                things.push(night(one, last.as_ref()));
            }
            match energy::awake(pc) {
                Some(all) => things.extend(all.iter().map(keeps_awake)),
                None => things.push(not_known("awake", tr!("Programs"), tr!("What keeps the PC awake"))),
            }
            things.extend(sleep::devices(pc).iter().map(device));
            let gone = sleep::gone(pc);
            things.extend(away(&gone));
            let (alarms, clock) = sleep::alarms(pc);
            match &alarms {
                Some(all) => things.extend(all.iter().map(alarm)),
                None => things.push(not_known("timers", tr!("Jobs that wake it"), tr!("What can wake the PC"))),
            }
            if let Some(at) = clock.filter(|_| alarms.is_some_and(|all| all.is_empty())) {
                let more = tr!(
                    "A program has set the clock of the mainboard, which wakes the PC at that time. Some mainboards also turn on a PC that is off then."
                );
                things.push(
                    Thing::new("clock", [tr!("The clock"), tr!("Wakes the PC at a set time"), date(at, "%Y-%m-%d %H:%M")])
                        .group(tr!("What can wake the PC"))
                        .more(more),
                );
            }
            let (mode, both) = sleep::mode(pc);
            things.push(how(mode, both));
            things.extend(tries(&sleep::counted(pc)));
            things.extend(sleep::graphics(pc).as_ref().map(card));
            let note = match &slept {
                None => tr!(
                    "When the PC slept can't be shown: your account may not read the log of the system, or there is none. The page Crashes and logs can show it with your password."
                ),
                Some(all) if all.is_empty() => tr!("The PC didn't sleep in the last 30 days, or the log doesn't reach back that far."),
                _ => String::new(),
            };
            Ok(Found { things, note, whole: true, seen: gone, ..Found::default() })
        })
    }

    fn took(&mut self, gone: Vec<Known>) {
        self.gone = gone;
    }

    fn press(&mut self, act: Act, item: Option<&Option<Device>>, _: &List<Nights>, _: &mut Bridge) -> Next {
        match (act, item) {
            (Act::Keep | Act::Let, Some(Some(device))) => let_wake(device, act == Act::Let).into(),
            (Act::Forget, _) => forget_wake(&self.gone).into(),
            (Act::Graphics, _) => ready_graphics().into(),
            _ => Next::Nothing,
        }
    }
}
