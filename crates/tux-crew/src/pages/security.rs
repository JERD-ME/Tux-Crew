// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The dashboard: how well the PC is protected, with everything that the security tools and the checks of the app know about it. A tile for each area
//! says how it stands there, and the lines below lead to the page that has more, or fix it.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Instant;

use crew::dashboard::{self, Area, Item, Pace, items, state};
use crew::diary::Log;
use crew::guards::LOOK;
use crew::looks::{self, Look};
use crew::report::{Cover, Report};
use crew::step::{Mark, ended};
use crew::text::date;
use crew::{tr, words};
use egui::Ui;

use super::checks::{Pressed, follow, look};
use super::{Page, sections};
use crate::app::App;
use crate::bridge::{Bridge, How, Work};
use crate::run::{self, Question};
use crate::{kit, look::worn, rows};

/// Coming back to the page within so many seconds, everything is still as it was.
const FRESH: u64 = 5;

struct Line {
    /// Its place among all of them.
    n: usize,
    area: Area,
    report: Report,
}

/// What the admin helper said about the tools that only talk to root.
type Rest = Option<Arc<Vec<String>>>;

#[derive(Default)]
pub struct Security {
    lines: Vec<Line>,
    /// Those that were looked at, also when they had nothing to say.
    seen: BTreeSet<usize>,
    chosen: Option<Area>,
    open: BTreeSet<String>,
    about: String,
    /// When the admin helper answered the last time.
    unlocked: Option<Instant>,
    looking: bool,
    /// Something has changed while it was looking.
    once_more: bool,
    looked: Option<Instant>,
    /// The live output has shown once where all of it comes from.
    shown: bool,
    /// The parts of the app that are of use on this PC.
    pub parts: Vec<&'static str>,
}

/// One of them as a check, with what the helper said.
fn with(item: Item, rest: &Rest) -> Look {
    let (check, rest) = (item.check, rest.clone());
    Look::new(item.name, move |pc, system| check(pc, system, rest.as_ref().map(|lines| &lines[..])).into_iter().collect())
}

/// Asks the helper once more. It isn't started for that, because that could ask for the password.
fn ask(work: &Work) -> Rest {
    let mut lines = vec![];
    let ended = work.admin.act(&work.pc, LOOK, &mut lines, &mut |_, _| {});
    ended.ok().filter(|code| *code == ended::DONE).map(|_| Arc::new(lines))
}

/// Goes through these, and shows each as soon as it is known. closed: the helper runs, and can't be asked right now.
fn go_through(work: &Work, all: Vec<(usize, Item)>, rest: &Rest, closed: bool, mut log: Option<Log>) {
    let begun = Instant::now();
    for (n, item) in all {
        let area = item.area;
        work.doing(tr!("Checking: {item}", item = item.name));
        let found = look(work, with(item, rest), log.as_mut());
        work.act(move |app| {
            let page = &mut app.pages.security;
            // what the helper has said meanwhile isn't covered up again
            let newer = page.unlocked.is_some_and(|at| closed || at > begun);
            let has = |lines: &[Line]| lines.iter().any(|line| line.n == n && line.report.cover != Cover::Locked);
            if !(newer && found.iter().any(|one| one.cover == Cover::Locked) && has(&page.lines)) {
                page.put(n, area, found);
            }
        });
        work.step();
    }
}

fn up_to(pace: Pace) -> Vec<(usize, Item)> {
    items().into_iter().enumerate().filter(|(_, item)| item.pace <= pace).collect()
}

impl Security {
    pub fn new() -> Security {
        let about = tr!("The check only looks. Where it can fix something, a button says first what it changes.");
        Security { about, ..Security::default() }
    }

    pub fn found(&self) -> Vec<Report> {
        self.lines.iter().map(|line| line.report.clone()).collect()
    }

    pub fn is_looking(&self) -> bool {
        self.looking
    }

    fn put(&mut self, n: usize, area: Area, found: Vec<Report>) {
        self.lines.retain(|line| line.n != n);
        self.lines.extend(found.into_iter().map(|report| Line { n, area, report }));
        self.lines.sort_by_key(|line| line.n);
        self.seen.insert(n);
    }

    /// What takes long to look at isn't right any more, so it doesn't stand there as if it were.
    pub fn forget(&mut self) {
        for (n, item) in items().into_iter().enumerate().filter(|(_, item)| item.pace == Pace::Slow) {
            if self.seen.remove(&n) {
                self.put(n, item.area, vec![item.pending()]);
                self.seen.remove(&n);
            }
        }
        self.looked = None;
    }

    fn done(&mut self, bridge: &Bridge, result: Result<Rest, String>) {
        self.looked = Some(Instant::now());
        let time = date(bridge.pc.now(), "%H:%M");
        self.about = match result {
            Err(error) => tr!("The check stopped: {error}", error),
            Ok(rest) => {
                if rest.is_some() {
                    self.unlocked = Some(Instant::now());
                }
                tr!("Checked at {time}: {found}.", time, found = dashboard::verdict(&self.found()))
            }
        };
    }

    /// Looks at everything that is quick, beside whatever else is going on.
    pub fn look(&mut self, bridge: &mut Bridge) {
        if std::mem::replace(&mut self.looking, true) {
            self.once_more = true; // what is on its way may be from before
            return;
        }
        for (n, item) in items().iter().enumerate().filter(|(_, item)| item.pace == Pace::Slow) {
            if !self.seen.contains(&n) {
                self.lines.retain(|line| line.n != n);
                self.lines.push(Line { n, area: item.area, report: item.pending() });
            }
        }
        let running = bridge.admin.running();
        let asks = running && bridge.free() && dashboard::any_locked(&bridge.pc);
        let work = move |work: &Work| {
            let rest = if asks { ask(work) } else { None };
            go_through(work, up_to(Pace::Soon), &rest, running && !asks, None);
            rest
        };
        let done = |app: &mut App, result| {
            let page = &mut app.pages.security;
            page.looking = false;
            page.done(&app.bridge, result);
            if std::mem::take(&mut page.once_more) {
                page.look(&mut app.bridge);
            }
        };
        // the first time, the live output shows where all of that comes from
        if self.shown {
            bridge.quietly(work, done)
        } else {
            bridge.aside(work, done)
        }
        self.shown = true;
    }

    /// Looks at all of it, also at what goes online.
    pub fn run(&mut self, bridge: &mut Bridge) {
        if bridge.job.is_some() {
            return;
        }
        self.about = tr!("Checking. This changes nothing.");
        let asks = bridge.admin.running() && dashboard::any_locked(&bridge.pc);
        let all = up_to(Pace::Slow);
        let work = move |work: &Work| {
            let rest = if asks { ask(work) } else { None };
            go_through(work, all, &rest, false, Some(Log::new(&work.pc, "security")));
            rest
        };
        bridge.start(How::doing(tr!("Starting")).steps(items().len()), work, |app, result| app.pages.security.done(&app.bridge, result));
    }

    /// Has the admin helper ask the tools that only talk to root.
    fn unlock(&mut self, bridge: &mut Bridge) {
        let system = bridge.system.clone();
        let digest = move |pc: &crew::pc::Pc, said: Result<Vec<String>, String>| {
            let rest: Rest = Some(Arc::new(said?));
            let all = up_to(Pace::Now).into_iter().map(|(n, item)| (n, item.area, (with(item, &rest).run)(pc, &system)));
            Ok((all.collect::<Vec<_>>(), rest))
        };
        run::ask_admin(bridge, Question::new(LOOK, tr!("Reading what only the administrator may see")), digest, |app, result| {
            let page = &mut app.pages.security;
            let end = result.map(|(all, rest)| {
                all.into_iter().for_each(|(n, area, found)| page.put(n, area, found));
                rest
            });
            page.done(&app.bridge, end);
        });
    }

    /// How an area stands, once all of it was looked at.
    fn state(&self, area: Area) -> (Option<Mark>, String) {
        let ready = up_to(Pace::Soon).iter().filter(|(_, item)| item.area == area).all(|(n, _)| self.seen.contains(n));
        if !ready {
            return (None, if self.looking { tr!("Looking…") } else { String::new() });
        }
        state(&self.lines.iter().filter(|line| line.area == area).map(|line| &line.report).collect::<Vec<_>>())
    }

    /// The tiles, as many beside each other as have room.
    fn tiles(&mut self, ui: &mut Ui) {
        let look = worn(ui);
        let (gap, least, room) = (look.px(8.0), look.px(172.0), ui.available_width());
        let many = (((room + gap) / (least + gap)) as usize).clamp(1, 4);
        let wide = ((room - gap * (many - 1) as f32) / many as f32).floor();
        let all: Vec<(Area, String, Option<Mark>, String)> = Area::ALL.map(|area| (area, area.name(), self.state(area).0, self.state(area).1)).into();
        for row in all.chunks(many) {
            let high = row.iter().map(|(_, name, _, words)| kit::tile_height(ui, name, words, wide)).fold(0.0, f32::max);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (area, name, mark, words) in row {
                    if kit::tile(ui, name, *mark, words, self.chosen == Some(*area), egui::vec2(wide, high)).clicked() {
                        self.chosen = Some(*area).filter(|area| self.chosen != Some(*area));
                    }
                }
            });
            ui.add_space(gap - ui.spacing().item_spacing.y);
        }
    }

    /// Lines below each other, those first that need a look, and last what nobody looks after.
    fn list(&mut self, ui: &mut Ui, title: &str, free: bool, fits: impl Fn(&Line) -> bool) -> Option<Pressed> {
        let mut lines: Vec<&Line> = self.lines.iter().filter(|line| fits(line)).collect();
        if lines.is_empty() {
            return None;
        }
        let rank = |r: &Report| (r.status != Mark::Fail, r.status != Mark::Warn, r.cover == Cover::Nothing);
        lines.sort_by_key(|line| rank(&line.report));
        ui.add_space(worn(ui).px(8.0));
        kit::title(ui, title);
        kit::rule(ui);
        let mut pressed = None;
        for line in lines {
            let touched = ui.push_id(line.n, |ui| rows::result_with(ui, &line.report, &mut self.open, free, None)).inner;
            if touched.pressed {
                pressed = line.report.fix.clone().map(|fix| Pressed::Fix(Box::new(fix)));
            }
            if touched.go {
                pressed = line.report.go.clone().map(Pressed::Go);
            }
        }
        pressed
    }

    /// The pages about this area to which none of its lines leads.
    fn others(&self, area: Area) -> Vec<&'static str> {
        let led = |part: &&'static str| self.lines.iter().any(|line| line.area == area && line.report.go.as_ref().is_some_and(|go| go.part == *part));
        area.parts().iter().copied().filter(|part| self.parts.contains(part) && !led(part)).collect()
    }
}

/// Does it need a look?
fn is_bad(line: &Line) -> bool {
    looks::is_problem(&line.report)
}

/// After a step: what was installed has a page now, and may have something to say.
fn again(app: &mut App) {
    app.pages.fit(&app.bridge.pc, app.bridge.system.pm);
    app.pages.security.look(&mut app.bridge);
}

impl Page for Security {
    fn opened(&mut self, bridge: &mut Bridge) {
        if self.looked.is_none_or(|at| at.elapsed().as_secs() >= FRESH) {
            self.look(bridge);
        }
    }

    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let free = bridge.free();
        let locked = self.lines.iter().any(|line| line.report.cover == Cover::Locked);
        let (mut start, mut unlock, mut pressed) = (false, false, None);
        let about = self.about.clone();
        let top = |ui: &mut Ui| {
            kit::flow(ui, |ui| {
                start = kit::button(&tr!("Check everything")).main().show_if(ui, free).clicked();
                if locked {
                    unlock = kit::button(&tr!("Show the rest, with your password…")).show_if(ui, free).clicked();
                }
                kit::note(ui, &about);
            });
        };
        sections(ui, "security", top, None, |ui| {
            self.tiles(ui);
            if let Some(area) = self.chosen {
                pressed = self.list(ui, &area.name(), free, |line| line.area == area);
                let others = self.others(area);
                ui.add_space(worn(ui).px(8.0));
                kit::flow(ui, |ui| {
                    for part in others {
                        if kit::button(&words::page_name(part)).show(ui).on_hover_text(tr!("Goes to the page that has more about it")).clicked() {
                            pressed = Some(Pressed::Go(crew::report::Go { part, view: None, name: None }));
                        }
                    }
                    if kit::button(&tr!("Show all areas")).show(ui).clicked() {
                        self.chosen = None;
                    }
                });
                return;
            }
            pressed = self.list(ui, &tr!("Worth a look"), free, is_bad);
            for area in Area::ALL {
                pressed = self.list(ui, &area.name(), free, |line| line.area == area && !is_bad(line)).or(pressed.take());
            }
        });
        if start {
            self.run(bridge);
        }
        if unlock {
            self.unlock(bridge);
        }
        if let Some(pressed) = pressed {
            follow(bridge, pressed, again);
        }
    }
}
