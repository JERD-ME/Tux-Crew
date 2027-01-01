// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What runs by itself, how often, and what past runs did.

use std::collections::BTreeSet;
use std::time::Duration;

use crew::keep::Unreadable;
use crew::pc::Pc;
use crew::schednote::{self, Answer, Past, Waiting};
use crew::schedule::{self, Group, Item, Often, Plan};
use crew::settings::Settings;
use crew::step::{Mark, ended};
use crew::system::System;
use crew::text::sentence;
use crew::words::Moment;
use crew::{goback, moving, tr, trn};
use egui::Ui;

use super::{Page, sections};
use crate::bridge::{Again, Bridge, How, Work};
use crate::kit::{self, Edge, button};
use crate::look::worn;
use crate::output::Part;
use crate::prompt::Ask;
use crate::rows::{capital_first, fold_button};
use crate::search;

/// So often the page looks if a run has started or ended.
const PAUSE: Duration = Duration::from_secs(4);

fn often_names() -> Vec<String> {
    vec![tr!("Daily"), tr!("Weekly"), tr!("Monthly")]
}
fn place_of(often: Often) -> usize {
    Often::ALL.iter().position(|o| *o == often).unwrap_or(1)
}

/// So often all of these run. usize::MAX: not all of them the same. What is ticked counts, and without any tick, all.
fn shared<'a>(rows: impl Iterator<Item = &'a Row>) -> Option<usize> {
    let rows: Vec<&Row> = rows.collect();
    let any = rows.iter().any(|r| r.on);
    let mut often = rows.iter().filter(|r| r.on || !any).map(|r| r.often);
    let first = often.next()?;
    Some(if often.all(|n| n == first) { first } else { usize::MAX })
}

fn days() -> [String; 7] {
    [tr!("Monday"), tr!("Tuesday"), tr!("Wednesday"), tr!("Thursday"), tr!("Friday"), tr!("Saturday"), tr!("Sunday")]
}
/// weekday: 1 is Monday.
fn day(weekday: i32) -> String {
    days().into_iter().nth((weekday - 1).max(0) as usize).unwrap_or_default()
}
fn day_and_time(at: f64) -> String {
    let weekday = (crew::text::parts_of(at)[6] + 6) % 7 + 1;
    tr!("{days} {moment:%Y-%m-%d} at {moment:%H:%M}", days = day(weekday), moment = Moment(at))
}

/// Something that can be scheduled.
struct Row {
    item: Item,
    /// Shorter than its name, below the name of its app.
    title: String,
    on: bool,
    often: usize,
}

impl Row {
    fn show(&mut self, ui: &mut Ui) {
        let look = worn(ui);
        let Row { item, title, on, often } = self;
        let ticked = *on;
        kit::two_ends(
            ui,
            ("plan", &item.id),
            look.px(300.0),
            |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                kit::tick(ui, on, title);
                let parts = [item.note.clone(), if item.root { tr!("Admin step") } else { String::new() }];
                let note = parts.iter().filter(|t| !t.is_empty()).map(|t| sentence(t)).collect::<Vec<_>>().join(" ");
                if !note.is_empty() {
                    ui.horizontal_top(|ui| {
                        ui.add_space(look.px(26.0));
                        ui.vertical(|ui| if item.risk.is_empty() { kit::dim(ui, note) } else { kit::text(ui, note) });
                    });
                }
            },
            |ui| {
                let name = tr!("How often: {title}", title = item.title);
                kit::choice_if(ui, ticked, &name, often, &often_names());
            },
        );
        ui.add_space(look.px(4.0));
    }
}

/// What is saved now, and what could be.
struct Filled {
    plan: Plan,
    alone: bool,
    items: Result<Vec<Item>, Unreadable>,
}
impl Filled {
    fn of(pc: &Pc, system: &System) -> Filled {
        let plan = schedule::whole_plan(pc);
        let items = schedule::items(pc, system, &plan.often.keys().cloned().collect());
        Filled { plan, alone: !schedule::root_plan(pc).often.is_empty(), items }
    }
}

/// How things stand. It is looked at every few seconds, because runs start and end by themselves.
struct Now {
    why_not: Option<String>,
    busy: bool,
    timer_on: bool,
    plan: Plan,
    old_keep: bool,
    /// The admin steps run with a copy of the helper that is there under the other name.
    before: bool,
    runs: Vec<Past>,
    waiting: Option<Waiting>,
}
impl Now {
    fn of(pc: &Pc) -> Now {
        let why_not = schedule::why_not(pc);
        let (busy, timer_on) = if why_not.is_some() { (false, true) } else { (schedule::running(pc), schedule::timer_on(pc)) };
        Now {
            why_not,
            busy,
            timer_on,
            plan: schedule::whole_plan(pc),
            old_keep: schedule::old_keep(pc),
            before: moving::waits(pc),
            runs: schednote::past_runs(pc),
            waiting: if busy { schednote::waiting(pc) } else { None },
        }
    }

    fn words(&self, now: f64) -> String {
        if let Some(why) = &self.why_not {
            return why.clone();
        }
        if let Some(waiting) = &self.waiting {
            let more = if waiting.asking { tr!("Its password window is open.") } else { waiting.why.clone() };
            return tr!("A scheduled run waits for your password. ") + &more;
        }
        if self.busy {
            return tr!("A scheduled run is at work now. You get a notification when it has finished.");
        }
        let Some(next) = schedule::next_run(&self.plan, now) else {
            return tr!("Nothing is scheduled. Tick what should run by itself, then save.");
        };
        if !self.timer_on {
            return tr!(
                "The schedule is saved, but its timer is turned off in systemd, so nothing runs by itself. Press \"Save schedule\" to turn it on again."
            );
        }
        let mut text = trn!("{n} step on the schedule. ", "{n} steps on the schedule. ", self.plan.often.len())
            + &tr!("Next run: {time}. If the PC is off then, it runs after the next start.", time = day_and_time(next));
        if self.before {
            text += &tr!(" The admin steps run with another copy of the admin helper: press Save schedule, and Tux Crew takes them over.");
        } else if self.old_keep {
            text += &tr!(" The admin steps still follow your never-touch list as it was before you changed it: press Save schedule again.");
        }
        text
    }
}

/// Which button at the bottom was pressed.
#[derive(Clone, Copy)]
enum Press {
    Save,
    Off,
    Now,
    Reply(Answer),
}

pub struct SchedulePage {
    rows: Vec<Row>,
    /// What was saved when the rows were read.
    saved: Option<Plan>,
    /// Why there are none.
    trouble: String,
    filling: bool,
    /// "Save schedule…" was pressed, and its question is still being put together.
    asking: bool,
    open: BTreeSet<(String, bool)>,
    times: Vec<String>,
    time: usize,
    weekday: usize,
    monthday: usize,
    /// The admin steps run without asking.
    alone: bool,
    /// 1: the past runs.
    view: usize,
    now: Option<Now>,
    status: String,
    outcome: String,
    again: Option<Again>,
}

impl SchedulePage {
    pub fn new(bridge: &Bridge) -> SchedulePage {
        let plan = Plan::default();
        let times: Vec<String> = (0..48).map(|n| format!("{:02}:{:02}", n / 2, n % 2 * 30)).collect();
        SchedulePage {
            rows: vec![],
            saved: None,
            trouble: String::new(),
            filling: false,
            asking: false,
            open: BTreeSet::new(),
            time: times.iter().position(|t| *t == plan.time()).unwrap_or(0),
            times,
            weekday: 0,
            monthday: 0,
            alone: false,
            view: 0,
            now: None,
            status: schedule::why_not(&bridge.pc).unwrap_or_default(),
            outcome: String::new(),
            again: None,
        }
    }

    /// The past runs instead of the schedule.
    pub fn show_past(&mut self) {
        self.view = 1;
        self.outcome.clear();
    }

    /// Reads everything again: a backup, a browser or an app can be new since the last time. What is changed here but not saved stays.
    fn look_again(&mut self, filled: Filled) {
        let (saved, before) = (filled.plan.clone(), std::mem::take(&mut self.rows));
        let (time, weekday, monthday, alone) = (self.times.get(self.time).cloned(), self.weekday, self.monthday, self.alone);
        let often = shared(before.iter()).filter(|n| *n < Often::ALL.len());
        let elsewhere = self.saved.as_ref().is_some_and(|old| *old != saved);
        self.fill(filled);
        if before.is_empty() || self.rows.is_empty() || elsewhere {
            return;
        }
        (self.weekday, self.monthday, self.alone) = (weekday, monthday, alone);
        self.time = time.and_then(|time| self.times.iter().position(|t| *t == time)).unwrap_or(self.time);
        for row in &mut self.rows {
            match before.iter().find(|old| old.item.id == row.item.id) {
                Some(old) => (row.on, row.often) = (old.on, old.often),
                None if !row.on => row.often = often.unwrap_or(row.often),
                None => {} // it is on the plan and wasn't of use for a while
            }
        }
    }

    /// Shows what is saved.
    fn fill(&mut self, filled: Filled) {
        let Filled { plan, alone, items } = filled;
        self.saved = Some(plan.clone());
        let time = plan.time();
        self.time = self.times.iter().position(|t| *t == time).unwrap_or_else(|| {
            self.times.push(time);
            self.times.len() - 1
        });
        (self.weekday, self.monthday, self.alone) = ((plan.weekday - 1).max(0) as usize, (plan.monthday - 1).max(0) as usize, alone);
        self.trouble = items.as_ref().err().map(ToString::to_string).unwrap_or_default();
        let items = items.unwrap_or_default();
        // what isn't ticked yet starts with what the others have, if that is the same for all
        let used = plan.used();
        let usual = if let [one] = used[..] { one } else { Often::Weekly };
        let several = |item: &Item| items.iter().filter(|i| (i.app(), i.group) == (item.app(), item.group)).count() > 1;
        self.rows = items
            .iter()
            .map(|item| {
                let often = plan.often.get(&item.id);
                let short = !item.app().is_empty() && several(item);
                let title = if short {
                    capital_first(item.title.strip_prefix(&format!("{}: ", item.app())).unwrap_or(&item.title))
                } else {
                    item.title.clone()
                };
                Row { title, on: often.is_some(), often: place_of(often.copied().unwrap_or(usual)), item: item.clone() }
            })
            .collect();
    }

    fn take(&mut self, now: Now, clock: f64) {
        if self.now.as_ref().is_some_and(|before| before.busy) && !now.busy {
            self.outcome = tr!("The run has finished. Look at Past runs.");
        }
        self.status = now.words(clock);
        self.now = Some(now);
    }

    // ---------- what can be chosen ----------

    fn choices(&mut self, ui: &mut Ui) {
        let look = worn(ui);
        let days = days().map(|d| capital_first(&d));
        let month: Vec<String> = (1..=28).map(|n| n.to_string()).collect();
        let mut often = shared(self.rows.iter()).unwrap_or(1);
        let mut other = false;
        kit::boxed(ui, Edge::Question, |ui| {
            kit::flow(ui, |ui| {
                ui.spacing_mut().item_spacing.y = look.px(6.0);
                let words = tr!("How often does it run?");
                kit::together(ui, &words, |ui| {
                    kit::title(ui, &words);
                    other = kit::choice(ui, &words, &mut often, &often_names());
                    if ui.available_size_before_wrap().x > look.px(14.0) {
                        ui.add_space(look.px(14.0)); // not at the edge: it would make the page wider than the window
                    }
                });
                // a day of the week or month only where something runs on it
                let has = |day: Often| often == place_of(day) || self.rows.iter().any(|r| r.on && r.often == place_of(day));
                let (weekly, monthly) = (has(Often::Weekly), has(Often::Monthly));
                for (needed, words, chosen, names) in [
                    (true, tr!("Time"), &mut self.time, &self.times[..]),
                    (weekly, tr!("Weekly on"), &mut self.weekday, &days[..]),
                    (monthly, tr!("Monthly on day"), &mut self.monthday, &month[..]),
                ] {
                    if needed {
                        kit::together(ui, &words, |ui| {
                            kit::text(ui, &words);
                            kit::choice(ui, &words, chosen, names);
                            if ui.available_size_before_wrap().x > look.px(14.0) {
                                ui.add_space(look.px(14.0));
                            }
                        });
                    }
                }
            });
            kit::dim(
                ui,
                if often < Often::ALL.len() {
                    tr!("For everything that you tick below. Beside a group or a step you can choose something else for it.")
                } else {
                    tr!("Not everything that is ticked runs equally often. What you choose here counts for all of it.")
                },
            );
        });
        if other {
            self.rows.iter_mut().for_each(|r| r.often = often);
        }
        ui.add_space(look.px(8.0));
        let (words, mut at) = (tr!("Admin steps"), usize::from(self.alone));
        kit::flow(ui, |ui| {
            kit::text(ui, &words);
            kit::choice(ui, &words, &mut at, &[tr!("Ask for my password"), tr!("Run without asking")]);
        });
        self.alone = at == 1;
        kit::dim(
            ui,
            if self.alone {
                tr!("You enter the password once, when you save. After that, only the admin steps on this schedule can run without it.")
            } else {
                tr!(
                    "When a run starts, your system's password window opens. The admin steps wait until you enter the password. Everything else runs meanwhile."
                )
            },
        );
    }

    fn list(&mut self, ui: &mut Ui) {
        for group in Group::all() {
            if !self.rows.iter().any(|r| r.item.group == group) {
                continue;
            }
            self.head(ui, group);
            let mut seen: Vec<String> = vec![];
            for n in 0..self.rows.len() {
                let item = &self.rows[n].item;
                let app = item.app().to_string();
                if item.group != group || seen.contains(&app) {
                    continue;
                }
                if app.is_empty() || self.rows.iter().filter(|r| r.item.group == group && r.item.app() == app).count() == 1 {
                    self.rows[n].show(ui);
                } else {
                    self.fold(ui, group, &app);
                    seen.push(app);
                }
            }
        }
    }

    fn head(&mut self, ui: &mut Ui, group: Group) {
        let look = worn(ui);
        let (name, about) = group.words();
        ui.add_space(look.px(10.0));
        if !group.may_tick_all() {
            kit::boxed(ui, Edge::Permanent, |ui| {
                ui.horizontal_top(|ui| {
                    kit::mark(ui, Some(Mark::Warn));
                    ui.vertical(|ui| {
                        kit::title(ui, &name);
                        kit::text(ui, &about);
                    });
                });
            });
            ui.add_space(look.px(2.0));
            return;
        }
        let mut mine: Vec<&mut Row> = self.rows.iter_mut().filter(|r| r.item.group == group).collect();
        let mut often = shared(mine.iter().map(|r| &**r)).unwrap_or(0);
        let (mut all, mut other) = (false, false);
        kit::two_ends(
            ui,
            ("group", &name),
            look.px(200.0),
            |ui| {
                kit::title(ui, &name);
                if !about.is_empty() {
                    kit::dim(ui, &about);
                }
            },
            |ui| {
                let list = tr!("How often, for the whole group: {name}", name);
                let shown = ui.scope(|ui| other = kit::choice(ui, &list, &mut often, &often_names()));
                shown.response.on_hover_text(tr!("Sets the whole group"));
                all = button(&tr!("Tick all")).small().name(&tr!("Tick all: {name}", name)).show(ui).clicked();
            },
        );
        if other {
            mine.iter_mut().for_each(|r| r.often = often);
        }
        if all {
            tick_all(mine.into_iter());
        }
        ui.add_space(look.px(2.0));
    }

    /// What belongs to one app, behind one line.
    fn fold(&mut self, ui: &mut Ui, group: Group, app: &str) {
        let look = worn(ui);
        let key = (app.to_string(), !group.may_tick_all());
        let mine = |r: &&mut Row| r.item.group == group && r.item.app() == app;
        if search::wanted_in(ui, app) {
            self.open.insert(key.clone());
        }
        let opened = self.open.contains(&key) || search::hunting(ui);
        let rows: Vec<&mut Row> = self.rows.iter_mut().filter(mine).collect();
        let ticked = rows.iter().filter(|r| r.on).count();
        let words = tr!("{n} items", n = rows.len()) + &if ticked > 0 { tr!(", {ticked} ticked", ticked) } else { String::new() };
        let (mut turn, mut all) = (false, false);
        let line = |ui: &mut Ui| {
            kit::flow(ui, |ui| {
                turn = fold_button(ui, app, opened);
                kit::text(ui, words);
            });
        };
        kit::two_ends(ui, ("app", &key), look.px(260.0), line, |ui| {
            if group.may_tick_all() {
                all = button(&tr!("Tick all")).small().name(&tr!("Tick all: {name}", name = app)).show(ui).clicked();
            }
        });
        if all {
            tick_all(rows.into_iter());
        }
        if turn && !self.open.remove(&key) {
            self.open.insert(key);
        }
        if opened {
            ui.horizontal_top(|ui| {
                ui.add_space(look.px(18.0));
                search::inside(ui, app, |ui| ui.vertical(|ui| self.rows.iter_mut().filter(mine).for_each(|r| r.show(ui))));
            });
        }
    }

    // ---------- past runs ----------

    fn past(&self, ui: &mut Ui, bridge: &mut Bridge) {
        let Some(now) = &self.now else { return };
        if now.runs.is_empty() {
            kit::dim(ui, tr!("No scheduled run yet."));
        }
        for Past { manual, run } in &now.runs {
            let time = day_and_time(run.at as f64);
            let bad = !run.attention.is_empty() || run.failed > 0;
            let mut pressed = false;
            let look = worn(ui);
            kit::two_ends(
                ui,
                ("run", run.at),
                look.px(300.0),
                |ui| {
                    ui.horizontal_top(|ui| {
                        kit::mark(ui, Some(if bad { Mark::Warn } else { Mark::Ok }));
                        ui.vertical(|ui| {
                            kit::title(ui, capital_first(&time) + &if *manual { tr!(", with \"Run now\"") } else { String::new() });
                            let more = match run.attention.len() {
                                0 => String::new(),
                                n => trn!(" {n} thing needs your attention.", " {n} things need your attention.", n),
                            };
                            kit::text(ui, format!("{}{more}", run.headline));
                        });
                    });
                },
                |ui| {
                    let name = tr!("Summary of {time}", time);
                    pressed = button(&tr!("Summary")).name(&name).show_if(ui, bridge.free()).clicked();
                },
            );
            ui.add_space(look.px(8.0));
            if pressed {
                bridge.show_past(run.clone());
            }
        }
    }

    // ---------- what the buttons do ----------

    fn pressed(&mut self, bridge: &mut Bridge, what: Press) {
        match what {
            Press::Save => self.save(bridge),
            Press::Off => self.turn_off(bridge),
            Press::Now => self.run_now(bridge),
            Press::Reply(answer) => self.reply(bridge, answer),
        }
    }

    fn chosen(&self) -> (Plan, Vec<Item>) {
        let rows: Vec<&Row> = self.rows.iter().filter(|r| r.on).collect();
        let usual = Plan::default();
        let (hour, minute) = self.times.get(self.time).and_then(|t| schedule::time_of(t)).unwrap_or((usual.hour, usual.minute));
        let often = rows.iter().map(|r| (r.item.id.clone(), Often::ALL[r.often.min(2)])).collect();
        let plan = Plan { hour, minute, weekday: self.weekday as i32 + 1, monthday: self.monthday as i32 + 1, often };
        (plan, rows.iter().map(|r| r.item.clone()).collect())
    }

    fn save(&mut self, bridge: &mut Bridge) {
        let (plan, chosen) = self.chosen();
        if chosen.is_empty() {
            self.outcome = tr!("Tick at least one box first, or press Turn off.");
            return;
        }
        let root: BTreeSet<String> = chosen.iter().filter(|i| i.root && self.alone).map(|i| i.id.clone()).collect();
        let (wanted, alone) = (plan.clone(), self.alone);
        // it can have to ask some programs whether there are restore points
        let work = move |work: &Work| schedule::request(&work.pc, &wanted, &root, &work.system, &Settings::of(&work.pc));
        (self.asking, self.outcome) = (true, tr!("Looking at what this needs…"));
        bridge.aside(work, move |app, action| {
            let page = &mut app.pages.schedule;
            page.asking = false;
            page.outcome.clear();
            match action {
                Ok(action) => SchedulePage::ask_to_save(&mut app.bridge, plan, &chosen, action, alone),
                Err(why) => page.outcome = why,
            }
        });
    }

    fn ask_to_save(bridge: &mut Bridge, plan: Plan, chosen: &[Item], action: Option<String>, alone: bool) {
        bridge.ask(what_is_saved(&plan, chosen, action.is_some(), alone), move |app, yes| {
            if !yes {
                app.pages.schedule.outcome = tr!("Not saved.");
                return;
            }
            app.pages.schedule.go(&mut app.bridge, action, tr!("Saved."), true, move |pc| {
                let why = match schedule::save(pc, &plan) {
                    Ok(true) => return Ok(()),
                    Ok(false) => tr!("systemd didn't accept the part that runs as you, so no notification would come."),
                    Err(why) => tr!("The part that runs as you couldn't be saved: {why}.", why = crew::text::reason(&why)),
                };
                Err(match schedule::root_plan(pc).often.is_empty() {
                    true => why,
                    false => why + &tr!(" The admin steps are on the schedule. Press \"Turn off…\" to remove them."),
                })
            });
        });
    }

    fn turn_off(&mut self, bridge: &mut Bridge) {
        let action = schedule::removal(&bridge.pc);
        let mut text = tr!("Nothing runs by itself anymore. The list of past runs stays.");
        if self.now.as_ref().is_some_and(|now| now.busy) {
            text += &tr!(" A run is at work right now. It ends after the step that it is doing.");
        }
        if action.is_some() {
            text += &tr!(" Removing the admin steps needs your password.");
        }
        bridge.ask(Ask::new(tr!("Turn the whole schedule off?")).part(text), move |app, yes| {
            if yes {
                let off = |pc: &Pc| schedule::turn_off(pc).map_err(|why| crew::text::reason(&why));
                app.pages.schedule.go(&mut app.bridge, action, tr!("The schedule is off."), true, off);
            }
        });
    }

    fn run_now(&mut self, bridge: &mut Bridge) {
        if matches!(goback::state(&bridge.pc), goback::State::Inside(_)) {
            self.outcome = tr!(
                "Nothing was started: this system runs for this one time only, and the usual one has the schedule. \"Restore points\" can make this one the usual system."
            );
            return;
        }
        let (plan, root) = (schedule::whole_plan(&bridge.pc), schedule::root_plan(&bridge.pc));
        let action = (!root.often.is_empty()).then(|| "schedule-now".to_string());
        let mut text = trn!("That is {n} step.", "That is {n} steps.", plan.often.len())
            + " "
            + &tr!("It runs in the background, also when you close this window. You get a notification when it has finished.");
        if action.is_some() || schedule::ADMIN.iter().any(|id| plan.often.contains_key(*id)) {
            text += &tr!(" The admin steps need your password.");
        }
        // what is saved, not what is ticked now
        let chosen: Vec<&Item> = self.rows.iter().map(|row| &row.item).filter(|item| plan.often.contains_key(&item.id)).collect();
        let titles = |some: &[&Item]| some.iter().map(|item| format!("  {}", item.title)).collect::<Vec<_>>().join("\n");
        let (lost, rest): (Vec<&Item>, Vec<&Item>) = chosen.iter().partition(|item| item.permanent());
        let mut ask = Ask::new(tr!("Run everything on the saved schedule now?")).part(text).part(titles(&rest));
        if !lost.is_empty() {
            ask = ask.warn(tr!("These can't be brought back:")).part(titles(&lost));
        }
        let unknown = plan.often.len() - chosen.len();
        if unknown > 0 {
            ask = ask.warn(trn!(
                "{n} of these steps can't be named now. What it does was in the question when the schedule was saved.",
                "{n} of these steps can't be named now. What they do was in the question when the schedule was saved.",
                unknown
            ));
        }
        bridge.ask(ask, move |app, yes| {
            if yes {
                app.pages.schedule.go(&mut app.bridge, action, tr!("Started."), false, |pc| {
                    if schedule::start_now(pc) { Ok(()) } else { Err(tr!("The run couldn't be started.")) }
                });
            }
        });
    }

    /// To the run that waits.
    fn reply(&mut self, bridge: &mut Bridge, answer: Answer) {
        self.outcome = match (schednote::answer(&bridge.pc, answer), answer) {
            (Err(why), _) => tr!("That couldn't be saved: {strerror}.", strerror = crew::text::reason(&why)),
            (Ok(()), Answer::Go) => tr!("The password window opens."),
            (Ok(()), Answer::Skip) => tr!("The admin steps are left out this time."),
        };
        if let Some(now) = &mut self.now {
            now.waiting = None;
        }
    }

    /// First the admin part, if there is one, then the user's own. It doesn't wait for a run that is at work: turning the schedule off has to work
    /// then too, and a run looks at the schedule after each step.
    fn go(
        &mut self,
        bridge: &mut Bridge,
        action: Option<String>,
        good: String,
        saves: bool,
        own: impl FnOnce(&Pc) -> Result<(), String> + Send + 'static,
    ) {
        if bridge.job.is_some() {
            self.outcome = tr!("Nothing was done, because something else is at work. Try it again after that.");
            return;
        }
        self.outcome.clear();
        let doing = if action.is_some() && !bridge.admin.running() { tr!("Waiting for your password") } else { tr!("Saving") };
        let changing = action.is_none();
        let work = move |work: &Work| -> Result<(Option<Filled>, String), String> {
            let mut more = String::new();
            // the timer was faster than the click
            if !saves && schedule::own_running(&work.pc) {
                return Err(tr!("A scheduled run is at work already."));
            }
            if let Some(action) = action {
                work.admin.start(&work.pc).map_err(|e| e.to_string())?;
                // not earlier: while the password window is open, closing ends it all
                work.act(|app| {
                    if let Some(job) = &mut app.bridge.job {
                        job.changing = true;
                    }
                });
                let mut said: Vec<String> = vec![];
                let code = work.admin.act(&work.pc, &action, &mut said, &mut |_, _| {}).map_err(|e| e.to_string())?;
                // it holds here, and the words say where it doesn't
                if code == ended::PARTLY {
                    more = format!(" {}", said.join(" "));
                } else if code != ended::DONE {
                    return Err(if said.is_empty() { tr!("The admin part didn't work.") } else { said.join(" ") });
                }
            }
            own(&work.pc)?;
            Ok((saves.then(|| Filled::of(&work.pc, &work.system)), more))
        };
        bridge.start(How::doing(doing), work, move |app, result| {
            let page = &mut app.pages.schedule;
            // after a failure what was chosen stays
            page.outcome = match result.and_then(|r| r) {
                Ok((filled, more)) => {
                    filled.into_iter().for_each(|f| page.fill(f));
                    good + &more
                }
                Err(why) => why,
            };
        });
        if let Some(job) = &mut bridge.job {
            job.changing = changing;
        }
    }
}

/// Ticks them all, or none if all are. The check-up makes the reminder pointless, so that one stays as it is.
fn tick_all<'a>(rows: impl Iterator<Item = &'a mut Row>) {
    let mut rows: Vec<&mut Row> = rows.filter(|r| r.item.id != "remind").collect();
    let on = !rows.iter().all(|r| r.on);
    rows.iter_mut().for_each(|r| r.on = on);
}

/// Says in full what will happen from now on, because nobody is asked again. And the second question, for what can't be brought back.
/// password: it is asked for when this is saved. alone: the admin steps run without asking.
fn what_is_saved(plan: &Plan, chosen: &[Item], password: bool, alone: bool) -> Ask {
    let asks = !alone && chosen.iter().any(|i| i.root);
    let about = |i: &&Item| format!("  {}{}", i.title, if i.note.is_empty() { String::new() } else { format!(": {}", i.note) });
    let listed = |items: &[&Item]| items.iter().map(about).collect::<Vec<_>>().join("\n");
    let mut ask = Ask::new(tr!("Save this schedule?")).part(
        tr!("From now on these run by themselves. You are not asked again before each run")
            + &if asks { tr!(", except for the password of the admin steps.") } else { ".".into() },
    );
    for often in plan.used() {
        let when = match often {
            Often::Daily => tr!("Every day"),
            Often::Weekly => tr!("Every {days}", days = day(plan.weekday)),
            Often::Monthly => tr!("On day {monthday} of every month", monthday = plan.monthday),
        };
        let head = tr!("{when} at {time}\n", when, time = plan.time());
        let mut lines = vec![format!("  {}", head.trim())];
        let rows = chosen.iter().filter(|i| plan.often.get(&i.id) == Some(&often));
        lines.extend(rows.map(|i| format!("    {}{}", i.title, if i.root { tr!(" (admin)") } else { String::new() })));
        ask = ask.part(lines.join("\n"));
    }
    let gone: Vec<&Item> = chosen.iter().filter(|i| i.deletes() && !i.permanent()).collect();
    if !gone.is_empty() {
        ask = ask.warn(tr!("Deleted for good each time, without the Trash\n").trim().to_string() + ":").part(listed(&gone));
    }
    for item in chosen.iter().filter(|i| !i.risk.is_empty()) {
        ask = ask.warn(format!("{}: {}", item.title, item.risk));
    }
    if password {
        ask = ask.part(if alone {
            tr!(
                "Your password is asked for once now, and not for the runs. Only the admin steps in this list can run without it. Changing or removing them needs your password again."
            )
        } else {
            tr!("Your password is asked for once now, because the admin steps could run without it until now. That is removed.")
        });
    }
    let lost: Vec<&Item> = chosen.iter().filter(|i| i.permanent()).collect();
    if !lost.is_empty() {
        let parts = vec![Part::Warn(tr!("Deleted on every run and can't be brought back:")), Part::Text(listed(&lost))];
        ask.sure = Some((parts, tr!("Delete them for good on every run?")));
    }
    ask
}

impl Page for SchedulePage {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let look = worn(ui);
        let past = self.view == 1;
        let (status, outcome, trouble) = (self.status.clone(), self.outcome.clone(), self.trouble.clone());
        let (can, saved, busy, waiting, count) = match &self.now {
            None => (false, false, false, None, 0),
            Some(now) => {
                (now.why_not.is_none() && bridge.free(), !now.plan.often.is_empty(), now.busy, now.waiting.as_ref().map(|w| w.asking), now.runs.len())
            }
        };
        let can = can && !self.asking;
        let ready = can && !self.rows.is_empty();
        let filling = self.filling;
        let old_copy = bridge.admin.old_copy();
        let (mut turn, mut pressed) = (false, None);
        sections(
            ui,
            "schedule",
            |ui| {
                let left = |ui: &mut Ui| {
                    kit::text(ui, &status);
                };
                kit::two_ends(ui, "status", look.px(260.0), left, |ui| {
                    let words = if count > 0 { tr!("Past runs ({n})", n = count) } else { tr!("Past runs") };
                    turn = button(&words).on(past).show(ui).clicked();
                });
            },
            Some(&mut |ui| {
                let left = |ui: &mut Ui| {
                    if !outcome.is_empty() {
                        kit::text(ui, &outcome);
                    }
                };
                kit::two_ends(ui, "low", look.px(200.0), left, |ui| {
                    if !past {
                        if button(&tr!("Save schedule…")).main().show_if(ui, ready).clicked() {
                            pressed = Some(Press::Save);
                        }
                        if button(&tr!("Run now…")).show_if(ui, can && saved && !busy && !filling).clicked() {
                            pressed = Some(Press::Now);
                        }
                        if button(&tr!("Turn off…")).show_if(ui, can && saved).clicked() {
                            pressed = Some(Press::Off);
                        }
                    }
                    if waiting.is_some() {
                        let about = tr!("Leaves out the admin steps this time. They run again next time.");
                        if button(&tr!("Skip this run")).show_if(ui, true).on_hover_text(about).clicked() {
                            pressed = Some(Press::Reply(Answer::Skip));
                        }
                    }
                    if waiting == Some(false) && button(&tr!("Enter password…")).show_if(ui, true).clicked() {
                        pressed = Some(Press::Reply(Answer::Go));
                    }
                });
            }),
            |ui| {
                if past {
                    self.past(ui, bridge);
                    return;
                }
                if !trouble.is_empty() {
                    kit::text(ui, &trouble);
                }
                if !old_copy.is_empty() {
                    kit::text(
                        ui,
                        tr!(
                            "After an update of the app, the admin part of the schedule couldn't be renewed, so the admin steps still run the way they did before: {why}. Save the schedule again to try it once more.",
                            why = old_copy
                        ),
                    );
                }
                if !self.rows.is_empty() {
                    ui.add_enabled_ui(can, |ui| {
                        self.choices(ui);
                        self.list(ui);
                    });
                }
            },
        );
        if turn {
            self.view = 1 - self.view.min(1);
            self.outcome.clear();
        }
        if let Some(what) = pressed {
            self.pressed(bridge, what);
        }
    }

    fn opened(&mut self, bridge: &mut Bridge) {
        if !self.filling {
            self.filling = true;
            bridge.aside(
                |work| Filled::of(&work.pc, &work.system),
                |app, filled| {
                    let page = &mut app.pages.schedule;
                    page.filling = false;
                    match filled {
                        Ok(filled) => page.look_again(filled),
                        Err(why) => page.trouble = why,
                    }
                },
            );
        }
        self.again = Some(bridge.again(
            PAUSE,
            |work| Now::of(&work.pc),
            |app, now| {
                let clock = app.bridge.pc.now();
                app.pages.schedule.take(now, clock);
            },
        ));
    }

    fn left(&mut self, _bridge: &mut Bridge) {
        self.again = None;
    }

    fn view(&mut self) -> Option<(&mut usize, usize)> {
        Some((&mut self.view, 2))
    }

    fn ran(&mut self, _bridge: &mut Bridge) {
        if let Some(again) = &self.again {
            again.now();
        }
    }
}
