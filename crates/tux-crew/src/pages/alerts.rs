// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Which warnings to show when the window is closed, their limits, and the alerts so far.

use std::time::Duration;

use crew::alerts::{self, Config, HIGHEST, Limits, Part, Past, Reading};
use crew::disks::disks;
use crew::pc::Pc;
use crew::text::{date, human, printable, reason};
use crew::{names, notices, realtime, tr};
use egui::Ui;

use super::{Page, sections};
use crate::app::App;
use crate::bridge::{Again, Bridge, Work, whole};
use crate::kit::{self, button};
use crate::look::worn;

const PAUSE: Duration = Duration::from_secs(5);
const PARTS: [Part; 3] = [Part::Cpu, Part::Gpu, Part::Ssd];
/// Alerts in the list.
const MOST: usize = 20;

fn name_of(part: Part) -> String {
    match part {
        Part::Cpu => tr!("Processor"),
        Part::Gpu => tr!("Graphics card"),
        Part::Ssd => "SSD".into(),
    }
}

/// What stands in small files, so it is read whenever it may have changed.
struct State {
    why_not: Option<String>,
    alerting: bool,
    running: bool,
    /// Turned off among the programs that start by themselves.
    off: bool,
    past: Vec<Past>,
    /// What the desktop has to start by hand.
    command: Option<String>,
}
impl State {
    fn of(pc: &Pc) -> State {
        let (why_not, alerting) = (alerts::why_not(pc), alerts::load(pc).alerting());
        State {
            command: (why_not.is_none() && !alerts::starts_programs(pc)).then(|| alerts::command(pc)),
            why_not,
            alerting,
            running: alerts::running(pc).is_some(),
            off: alerting && alerts::switched_off(pc),
            past: alerts::past(pc).into_iter().take(MOST).collect(),
        }
    }

    fn words(&self) -> String {
        match () {
            () if let Some(why) = &self.why_not => why.clone(),
            () if !self.alerting => tr!("All alerts are off."),
            () if self.off && !self.running => {
                tr!("The alerts were turned off among the programs that start by themselves, so nothing is watched.")
            }
            () if self.off => tr!("The alerts were turned off among the programs that start by themselves. They end within a minute."),
            () if self.running => tr!("The alerts are on."),
            () => tr!("The alerts are on, but nothing is watching right now."),
        }
    }
}

/// What there is to watch. It is only asked for once, when the page opens.
struct There {
    parts: Vec<Part>,
    full: String,
    failing: String,
    /// ClamAV can look at files as they are opened.
    viruses: bool,
    /// Somebody else turned that on, so nothing is told here.
    closed: bool,
}
impl There {
    fn of(pc: &Pc, readings: &[Reading]) -> There {
        let (disks, drives) = (disks(pc), alerts::health_sources(pc));
        let free = |target: &str, free: u64, total: u64| {
            let target = printable(target, 200);
            tr!("{target}: {size} of {size2} free", target, size = human(free), size2 = human(total))
        };
        let full = if disks.is_empty() {
            tr!("No disk was found that can be watched.")
        } else {
            let all: Vec<String> = disks.iter().map(|d| free(&d.target, d.free, d.total)).collect();
            tr!("Watches ") + &all.join("; ") + &tr!(". Drives on the network and those that you plug in are left out.")
        };
        let health = match () {
            () if !drives.is_empty() => {
                let names: Vec<String> = drives.iter().map(|d| printable(d, 100)).collect();
                tr!("These drives report their health: {names}. ", names = names.join(", "))
            }
            () if pc.have("udisksctl") => tr!("None of the drives here reports its health. "),
            () => tr!("The drives' own health reports can't be read, because udisks is missing (package \"udisks2\"). "),
        };
        let files = tr!("Errors that the file systems ext4 and btrfs count, and a RAID that lost a disk, are watched as well.");
        There {
            parts: PARTS.into_iter().filter(|p| readings.iter().any(|r| r.part == *p)).collect(),
            full,
            failing: health + &files,
            viruses: realtime::can(pc),
            closed: realtime::found(pc).1,
        }
    }
}

pub struct Alerts {
    config: Config,
    state: Option<State>,
    there: Option<There>,
    readings: Vec<Reading>,
    /// What went wrong, instead of the state.
    said: String,
    /// The choice is being saved, and whether there is another one by now.
    saving: bool,
    newer: bool,
    trying: bool,
    again: Option<Again>,
}

impl Alerts {
    pub fn new(bridge: &Bridge) -> Alerts {
        Alerts {
            config: alerts::load(&bridge.pc),
            state: None,
            there: None,
            readings: vec![],
            said: String::new(),
            saving: false,
            newer: false,
            trying: false,
            again: None,
        }
    }

    /// Saves what is chosen, and starts or ends the part that watches. That can take some seconds, and is finished before the app ends.
    fn save(&mut self, bridge: &mut Bridge) {
        if self.saving {
            self.newer = true;
            return;
        }
        self.saving = true;
        let (pc, hand, config) = (bridge.pc.clone(), bridge.hand.clone(), self.config);
        bridge.finish_first(move || {
            let result = whole(|| {
                let now = alerts::load(&pc);
                let config = Config { devices: now.devices, health: now.health, ..config }; // these are chosen on other pages
                let saved = alerts::save(&pc, &config, true).map_err(|e| reason(&e));
                (saved, State::of(&pc))
            });
            hand.act(move |app| {
                let page = &mut app.pages.alerts;
                page.saving = false;
                let saved = result.and_then(|(saved, state)| {
                    page.state = Some(state);
                    saved
                });
                if saved.is_err() && !page.newer {
                    page.config = alerts::load(&app.bridge.pc); // the boxes show what counts
                }
                page.said = saved.err().map(|strerror| tr!("That couldn't be saved: {strerror}.", strerror)).unwrap_or_default();
                if std::mem::take(&mut page.newer) {
                    page.save(&mut app.bridge);
                } else {
                    page.look_later(&mut app.bridge);
                }
            });
        });
    }

    /// By then it runs.
    fn look_later(&self, bridge: &mut Bridge) {
        let look = |work: &Work| {
            work.pc.sleep(2.5);
            State::of(&work.pc)
        };
        bridge.aside(look, |app: &mut App, result| {
            if let Ok(state) = result {
                app.pages.alerts.state = Some(state);
            }
        });
    }

    fn try_one(&mut self, bridge: &mut Bridge) {
        self.trying = true;
        let show = |work: &Work| notices::send(&work.pc, names::NAME, &tr!("This is what an alert looks like."), None, false);
        bridge.aside(show, |app, shown| {
            let page = &mut app.pages.alerts;
            page.trying = false;
            page.said = match shown {
                Ok(true) => String::new(),
                _ => tr!("Your desktop shows no notifications to this app, so alerts would only be listed here."),
            };
        });
    }

    fn now(&self, part: Part) -> String {
        let one = |r: &Reading| {
            let name = if r.name == name_of(part) { String::new() } else { format!(" ({})", printable(&r.name, 100)) };
            format!("{:.0} °C{name}", r.value)
        };
        let all: Vec<String> = self.readings.iter().filter(|r| r.part == part).map(one).collect();
        if all.is_empty() { String::new() } else { tr!("Now: ") + &all.join(", ") }
    }

    fn limits(&mut self, ui: &mut Ui, parts: &[Part]) -> bool {
        let look = worn(ui);
        let widest = parts.iter().map(|p| wide(ui, &name_of(*p))).fold(0.0, f32::max);
        let mut changed = false;
        for part in parts {
            let (name, now) = (name_of(*part), self.now(*part));
            let limit = self.config.limits.of(*part);
            let mut values: Vec<i64> = (50..=HIGHEST).step_by(5).chain([limit]).collect();
            values.sort_unstable();
            values.dedup();
            let mut at = values.iter().position(|v| *v == limit).unwrap_or(0);
            let words: Vec<String> = values.iter().map(|v| format!("{v} °C")).collect();
            kit::flow(ui, |ui| {
                let start = ui.cursor().left();
                kit::text(ui, &name);
                ui.add_space((widest + look.px(10.0) - (ui.cursor().left() - start)).max(0.0));
                if kit::choice(ui, &tr!("Limit: {name}", name), &mut at, &words) {
                    set(&mut self.config.limits, *part, values[at]);
                    changed = true;
                }
                if !now.is_empty() {
                    kit::dim(ui, now);
                }
            });
        }
        changed
    }

    /// The boxes and what they watch. True when something was changed.
    fn choices(&mut self, ui: &mut Ui) -> bool {
        let look = worn(ui);
        let (full, failing) = self.there.as_ref().map(|t| (t.full.clone(), t.failing.clone())).unwrap_or_default();
        let mut changed = kit::tick(ui, &mut self.config.full, &tr!("Warn me when a disk is nearly full")).changed();
        indented(ui, |ui| drop(kit::dim(ui, full)));
        ui.add_space(look.px(8.0));
        changed |= kit::tick(ui, &mut self.config.failing, &tr!("Warn me when a disk starts to fail")).changed();
        indented(ui, |ui| drop(kit::dim(ui, failing)));
        ui.add_space(look.px(8.0));
        let parts = self.there.as_ref().map_or(PARTS.to_vec(), |t| t.parts.clone());
        if !parts.is_empty() || self.config.hot {
            changed |= kit::tick(ui, &mut self.config.hot, &tr!("Warn me when something stays too hot")).changed();
        }
        indented(ui, |ui| {
            if parts.is_empty() {
                kit::dim(ui, tr!("Temperatures can't be watched here: no sensor of a processor, graphics card or SSD answered."));
                return;
            }
            kit::dim(
                ui,
                tr!(
                    "Warns when a temperature stays at its limit or above for two minutes. Many processors reach 90 to 100 °C under full load by design. If yours does that, choose a higher limit. Hard disks aren't watched, because being asked often can keep them from resting."
                ),
            );
            changed |= self.limits(ui, &parts);
        });
        if self.config.viruses || self.there.as_ref().is_some_and(|there| there.viruses) {
            ui.add_space(look.px(8.0));
            changed |= kit::tick(ui, &mut self.config.viruses, &tr!("Warn me when ClamAV finds a virus in a file that is opened")).changed();
            indented(ui, |ui| {
                kit::dim(ui, tr!("ClamAV only looks at files as they are opened if that is turned on, on the page \"Virus scan\"."));
                if self.there.as_ref().is_some_and(|there| there.closed) {
                    kit::dim(ui, tr!("Somebody else turned it on, so only they can see what it finds."));
                }
            });
        }
        changed
    }
}

fn set(limits: &mut Limits, part: Part, value: i64) {
    match part {
        Part::Cpu => limits.cpu = value,
        Part::Gpu => limits.gpu = value,
        Part::Ssd => limits.ssd = value,
    }
}

fn wide(ui: &Ui, words: &str) -> f32 {
    ui.painter().layout_no_wrap(words.into(), worn(ui).font(), egui::Color32::PLACEHOLDER).size().x
}

/// Below the words of a tick box.
fn indented(ui: &mut Ui, inside: impl FnOnce(&mut Ui)) {
    ui.horizontal_top(|ui| {
        ui.add_space(worn(ui).px(26.0));
        ui.vertical(inside);
    });
}

impl Page for Alerts {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let look = worn(ui);
        let state = self.state.as_ref();
        let status = if self.said.is_empty() { state.map(State::words).unwrap_or_default() } else { self.said.clone() };
        let can = state.is_none_or(|s| s.why_not.is_none());
        let stopped = state.is_some_and(|s| s.alerting && s.why_not.is_none() && (s.off || !s.running)) && !self.saving;
        let (command, trying) = (state.and_then(|s| s.command.clone()), self.trying);
        let (mut start, mut test, mut changed) = (false, false, false);
        let top = |ui: &mut Ui| {
            kit::two_ends(
                ui,
                "alerts",
                look.px(300.0),
                |ui| drop(kit::text(ui, status)),
                |ui| {
                    test = ui.add_enabled_ui(!trying, |ui| button(&tr!("Show a test alert")).show(ui)).inner.clicked();
                    start = stopped && button(&tr!("Turn on again")).show(ui).clicked();
                },
            );
        };
        sections(ui, "alerts", top, None, |ui| {
            ui.add_enabled_ui(can, |ui| changed = self.choices(ui));
            ui.add_space(look.px(8.0));
            kit::dim(
                ui,
                tr!(
                    "While a box is ticked, a small part of the app keeps running from signing in to signing out, also when this window is closed. It takes about 15 MB of memory and hardly any processor time, only reads, and never goes online."
                ),
            );
            if let Some(command) = command {
                let about = tr!(
                    "Your desktop may not start programs by itself. If this page says after signing in that nothing is watching, add this command to what your desktop runs at its start:"
                );
                kit::text(ui, &about);
                kit::printed(ui, &about, &command, 1);
            }
            ui.add_space(look.px(12.0));
            kit::title(ui, tr!("Alerts so far"));
            let past = self.state.as_ref().map(|s| s.past.as_slice()).unwrap_or_default();
            for row in past {
                let at = date(row.at as f64, "%Y-%m-%d, %H:%M");
                kit::text(ui, format!("{at}  {}. {}", printable(&row.title, 200), printable(&row.text, 1000)));
            }
            if past.is_empty() {
                kit::dim(ui, tr!("None."));
            }
        });
        if changed || start {
            self.save(bridge);
        }
        if test {
            self.try_one(bridge);
        }
    }

    fn opened(&mut self, bridge: &mut Bridge) {
        if !self.saving {
            self.config = alerts::load(&bridge.pc);
            self.state = Some(State::of(&bridge.pc));
        }
        let mut first = true;
        let look = move |work: &Work| {
            let readings = alerts::temperatures(&work.pc);
            let there = std::mem::take(&mut first).then(|| There::of(&work.pc, &readings));
            (readings, there, State::of(&work.pc))
        };
        self.again = Some(bridge.again(PAUSE, look, |app, (readings, there, state)| {
            let page = &mut app.pages.alerts;
            page.readings = readings;
            page.there = there.or(page.there.take());
            if !page.saving {
                page.state = Some(state);
            }
        }));
    }

    fn left(&mut self, _bridge: &mut Bridge) {
        self.again = None;
    }
}
