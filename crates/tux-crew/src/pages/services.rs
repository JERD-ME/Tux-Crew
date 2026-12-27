// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! A view of the page Task Manager: every service of the system and of the user, also the stopped and the failed ones.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crew::history::{self, Kind as Past, Run};
use crew::services::{self, Do, Kind, Reader, Service, Starts};
use crew::system::has_systemd;
use crew::tr;
use egui::{Color32, Rect, Shape, Ui, pos2, vec2};

use super::nothing_fits;
use super::tasks::with_low;
use crate::bridge::{Again, Begun, Bridge, Work};
use crate::kit::{self, button};
use crate::look::{Look, worn};
use crate::prompt::Ask;
use crate::run;
use crate::search;
use crate::table::{Cell, Column, Line, Sort, Table};

/// Between two readings.
const PAUSE: Duration = Duration::from_secs(4);
/// The setting with the ones that systemd doesn't list any more, but that were turned off here.
const KEPT: &str = "services-remembered";
const NAME: usize = 0;
const STATE: usize = 1;

/// Play, pause and stop, as on a tape deck.
const PLAY: [&str; 7] = ["##.....", "####...", "######.", "#######", "######.", "####...", "##....."];
const PAUSED: [&str; 7] = ["##..##."; 7];
const STOP: [&str; 7] = ["#######"; 7];

fn shade_of(kind: Kind, look: &Look) -> Color32 {
    match kind {
        Kind::Active => look.shades.ok,
        Kind::Stopped => look.shades.dim,
        Kind::Missing | Kind::Failed => look.shades.fail,
    }
}

/// Playing: it is active. Two bars: it is stopped. A square: it has failed.
fn sign(ui: &Ui, look: &Look, place: Rect, kind: Kind, shade: Color32) {
    let side = (look.px(14.0) / 7.0).round().max(1.0) * 7.0;
    let square = Rect::from_center_size(place.center(), vec2(side, side)).round();
    let p = ui.painter();
    if look.retro {
        let dot = side / 7.0;
        let dots = match kind {
            Kind::Active => PLAY,
            Kind::Stopped | Kind::Missing => PAUSED,
            Kind::Failed => STOP,
        };
        for (y, row) in dots.iter().enumerate() {
            for (x, _) in row.bytes().enumerate().filter(|(_, b)| *b == b'#') {
                p.rect_filled(Rect::from_min_size(square.min + vec2(x as f32, y as f32) * dot, vec2(dot, dot)), 0.0, shade);
            }
        }
        return;
    }
    let at = |x: f32, y: f32| square.min + vec2(x, y) * side;
    match kind {
        Kind::Active => {
            p.add(Shape::convex_polygon(vec![at(0.12, 0.05), at(0.95, 0.5), at(0.12, 0.95)], shade, egui::Stroke::NONE));
        }
        Kind::Failed => {
            p.rect_filled(Rect::from_min_max(at(0.12, 0.12), at(0.88, 0.88)), 1.0, shade);
        }
        Kind::Stopped | Kind::Missing => {
            p.rect_filled(Rect::from_min_max(at(0.15, 0.1), at(0.4, 0.9)), 1.0, shade);
            p.rect_filled(Rect::from_min_max(at(0.6, 0.1), at(0.85, 0.9)), 1.0, shade);
        }
    }
}

/// One line of the list.
enum At {
    Head(String),
    Service(usize),
}

/// Its unit, and whether it belongs to the user.
type Id = (String, bool);

fn id_of(s: &Service) -> Id {
    (s.unit.clone(), s.mine)
}

fn whose(s: &Service) -> String {
    if s.mine { tr!("You") } else { tr!("System") }
}

fn text(s: &Service, column: usize) -> String {
    match column {
        NAME => s.name().into(),
        STATE => s.word.clone(),
        2 => s.starts.text(),
        3 => whose(s),
        _ => s.about.clone(),
    }
}

/// Which button was pressed.
#[derive(Clone, Copy, PartialEq)]
enum Press {
    Do(Do),
    Log,
}

pub struct Services {
    reader: Arc<Mutex<Reader>>,
    /// Somebody looks at the list.
    seen: Arc<AtomicBool>,
    again: Option<Again>,
    all: Vec<Service>,
    read: bool,
    /// The last reading went wrong, and the note says so.
    failed: bool,
    lines: Vec<At>,
    sort: Sort,
    wanted: String,
    chosen: Option<Id>,
    /// Scroll to it, because it went to another place.
    reveal: bool,
    /// Whose reason and log are on the screen, and in which state it was.
    shown: Option<(Id, Kind)>,
    /// Why it failed, and its log. The second: the end of it matters most.
    more: Option<(String, bool)>,
    note: String,
    why_not: String,
    begun: Begun,
    /// A log is being read.
    looking: bool,
}

impl Services {
    pub fn new(bridge: &Bridge) -> Services {
        let why_not = if has_systemd(&bridge.pc) { String::new() } else { tr!("The list of services needs systemd, which this system doesn't use.") };
        Services {
            reader: Arc::new(Mutex::new(Reader::new(remembered(bridge)))),
            seen: Arc::default(),
            again: None,
            all: vec![],
            read: false,
            failed: false,
            lines: vec![],
            sort: (NAME, true),
            wanted: String::new(),
            chosen: None,
            reveal: false,
            shown: None,
            more: None,
            note: if why_not.is_empty() { steady() } else { why_not.clone() },
            why_not,
            begun: Begun::default(),
            looking: false,
        }
    }

    /// Something of it needs the admin helper, or could.
    pub fn is_busy(&self) -> bool {
        self.begun.is_busy() || self.looking
    }

    // ---------- reading: only while someone is looking ----------

    pub fn opened(&mut self, bridge: &mut Bridge) {
        if !self.why_not.is_empty() || self.again.is_some() {
            return;
        }
        if !self.read {
            self.note = tr!("Looking…");
        }
        let (reader, seen) = (self.reader.clone(), self.seen.clone());
        seen.store(true, Ordering::Relaxed);
        self.again = Some(bridge.again(
            PAUSE,
            move |work| seen.swap(false, Ordering::Relaxed).then(|| reader.lock().unwrap_or_else(|e| e.into_inner()).read(&work.pc)),
            |app, found| {
                let page = &mut app.pages.tasks.services;
                match found {
                    None => {}
                    Some(Ok(found)) => page.take(&mut app.bridge, found),
                    Some(Err(error)) => (page.note, page.failed) = (tr!("The list couldn't be read: {error}", error), true),
                }
            },
        ));
    }

    pub fn left(&mut self) {
        self.again = None;
    }

    pub fn finish(&mut self, bridge: &mut Bridge) {
        self.begun.finish(bridge);
    }

    fn take(&mut self, bridge: &mut Bridge, found: Vec<Service>) {
        if !std::mem::replace(&mut self.read, true) || std::mem::take(&mut self.failed) {
            self.note = steady();
        }
        self.all = found;
        if self.chosen().is_none() {
            self.chosen = None; // it is gone. The one next to it must not get the next click
        }
        self.arrange();
        self.chosen_changed(bridge);
    }

    /// Sorts the list and leaves out what isn't looked for.
    fn arrange(&mut self) {
        let (column, up) = self.sort;
        let key = |s: &Service| (text(s, column).to_lowercase(), s.name().to_lowercase());
        let fits = |s: &Service| {
            let words = format!("{} {} {} {}", s.name(), s.word, s.about, whose(s)).to_lowercase();
            search::fits(&words, &self.wanted)
        };
        self.lines.clear();
        for kind in Kind::ALL {
            let mut some: Vec<usize> = (0..self.all.len()).filter(|n| self.all[*n].kind == kind && fits(&self.all[*n])).collect();
            some.sort_by_cached_key(|n| key(&self.all[*n]));
            if !up {
                some.reverse();
            }
            if !some.is_empty() {
                self.lines.push(At::Head(format!("{} ({})", kind.title(), some.len())));
                self.lines.extend(some.into_iter().map(At::Service));
            }
        }
        // the buttons don't work on what nobody sees
        if let Some(n) = self.chosen().and_then(|s| self.all.iter().position(|one| id_of(one) == id_of(s)))
            && !self.lines.iter().any(|at| matches!(at, At::Service(one) if *one == n))
        {
            (self.chosen, self.shown, self.more) = (None, None, None);
        }
    }

    pub fn filter(&mut self, wanted: &str) {
        let wanted = wanted.trim().to_lowercase();
        if wanted != self.wanted {
            self.wanted = wanted;
            self.arrange();
        }
    }

    // ---------- the chosen one ----------

    fn chosen(&self) -> Option<&Service> {
        let (unit, mine) = self.chosen.as_ref()?;
        self.all.iter().find(|s| s.unit == *unit && s.mine == *mine)
    }

    fn chosen_changed(&mut self, bridge: &mut Bridge) {
        let now = self.chosen().map(|s| (id_of(s), s.kind));
        if now == self.shown {
            return;
        }
        self.reveal = now.as_ref().zip(self.shown.as_ref()).is_some_and(|(a, b)| a.0 == b.0);
        self.shown = now;
        self.more = None;
        if let Some((s, why)) = self.chosen().and_then(|s| Some((s.clone(), s.why(&bridge.pc)?))) {
            self.more = Some((why, false));
            self.read_log(bridge, s, false);
        }
    }

    /// ask: with the password, if this account may not read it.
    fn read_log(&mut self, bridge: &mut Bridge, s: Service, ask: bool) {
        if self.looking {
            return; // when that is done, it looks whether another one is chosen by now
        }
        self.looking = true;
        let shown = self.shown.clone();
        let busy = bridge.job.is_some() || self.begun.is_busy(); // the helper does one thing at a time, and that can take an hour
        let (one, mine) = (s.clone(), s.mine);
        let read = move |work: &Work| -> Result<(Vec<String>, bool), String> {
            let mut lines = services::log(&work.pc, &one, if ask { 40 } else { 12 });
            if lines.is_empty() && !mine && !busy && (ask || work.admin.running()) {
                work.admin.start(&work.pc).map_err(|e| e.to_string())?;
                let action = format!("service log {}", one.unit);
                work.admin.act(&work.pc, &action, &mut lines, &mut |_, _| {}).map_err(|e| e.to_string())?;
                lines.retain(|line| !line.trim().is_empty());
                return Ok((lines, true));
            }
            Ok((lines, mine))
        };
        bridge.aside(read, move |app, result| {
            let page = &mut app.pages.tasks.services;
            page.looking = false;
            if page.shown != shown {
                if let Some(now) = page.chosen().filter(|s| s.why(&app.bridge.pc).is_some()).cloned() {
                    page.read_log(&mut app.bridge, now, false);
                }
                return;
            }
            let why = s.why(&app.bridge.pc);
            let mut words: Vec<String> = why.iter().cloned().collect();
            let mut end = false;
            match result.and_then(|r| r) {
                Err(error) => words.push(error),
                Ok((lines, _)) if !lines.is_empty() => {
                    end = why.is_none();
                    words.push(tr!("Its last messages:"));
                    words.extend(lines);
                }
                Ok((_, true)) => words.push(tr!("It has left no messages since the PC started.")),
                Ok(_) => {
                    let more = if busy { tr!("That has to wait for the running step.") } else { tr!("Press \"Show log\".") };
                    words.push(tr!("Its messages can't be read without your password. ") + &more);
                }
            }
            page.more = Some((words.join("\n"), end));
        });
    }

    // ---------- the buttons ----------

    fn pressed(&mut self, bridge: &mut Bridge, what: Press) {
        let Some(s) = self.chosen().cloned() else { return };
        let what = match what {
            Press::Log => return self.read_log(bridge, s, true),
            Press::Do(what) => what,
        };
        if self.begun.is_busy() {
            return;
        }
        if !s.mine && bridge.job.is_some() {
            self.note = run::busy();
            return;
        }
        if let Some(why) = services::refuse(&bridge.pc, &s, what) {
            self.note = why;
            return;
        }
        let more = services::warning(&s, what);
        if more.is_none() && matches!(what, Do::Start | Do::Enable) {
            return self.carry_out(bridge, what, s);
        }
        let name = s.name();
        let (question, mut text) = match what {
            Do::Start => (tr!("Start {name}?", name), String::new()),
            Do::Enable => (tr!("Start {name} with the PC?", name), String::new()),
            Do::Stop => (tr!("Stop {name}?", name), how_long(&s)),
            Do::Force => {
                (tr!("Force stop {name}?", name), tr!("It ends at once and can't save anything. Unsaved work in it is lost.") + " " + &how_long(&s))
            }
            Do::Restart => (tr!("Restart {name}?", name), tr!("It stops and starts again. What uses it at this moment can be interrupted.")),
            Do::Disable => {
                (tr!("Don't start {name} with the PC any more?", name), tr!("It keeps running for now. You can switch this back here at any time."))
            }
        };
        if !s.mine && !bridge.admin.running() {
            text = format!("{text} {}", tr!("It belongs to the system, so this needs your password.")).trim().into();
        }
        let about = if s.about == s.unit { String::new() } else { s.about.clone() };
        bridge.ask(Ask::new(question).part(about).warn(more.unwrap_or_default()).part(text), move |app, yes| {
            let page = &mut app.pages.tasks.services;
            if !yes || page.begun.is_busy() {
            } else if !s.mine && app.bridge.job.is_some() {
                page.note = run::meanwhile();
            } else {
                page.carry_out(&mut app.bridge, what, s);
            }
        });
    }

    fn carry_out(&mut self, bridge: &mut Bridge, what: Do, s: Service) {
        let doing = match what {
            Do::Start => tr!("Starting"),
            Do::Stop | Do::Force => tr!("Stopping"),
            Do::Restart => tr!("Restarting"),
            Do::Enable | Do::Disable => tr!("Changing"),
        };
        self.note = format!("{doing} {}…", s.name());
        if what == Do::Disable && s.unit.contains('@') {
            let mut all = remembered(bridge);
            all.insert(format!("{}|{}", s.unit, if s.mine { "you" } else { "system" }));
            bridge.settings.set_list(KEPT, &all.iter().cloned().collect::<Vec<_>>());
            // the other thread can hold the reader for as long as systemd takes to answer
            let reader = self.reader.clone();
            bridge.aside(move |_| reader.lock().unwrap_or_else(|e| e.into_inner()).remembered = all, |_, _| {});
        }
        let work = move |work: &Work| {
            let said = services::act(&work.pc, what, &s, &mut |action| work.by_admin(action));
            history::add(&work.pc, &[Run::new(&work.pc, Past::Tool, &said, format!("{}  {}", s.unit, s.about), "")]);
            said
        };
        self.begun.start(bridge, work, |app, result| {
            let page = &mut app.pages.tasks.services;
            page.begun.ended();
            page.note = result.unwrap_or_else(|error| error);
            let reader = page.reader.clone();
            page.shown = None; // a new failure has a new reason
            page.chosen_changed(&mut app.bridge);
            app.bridge.aside(
                move |_| reader.lock().unwrap_or_else(|e| e.into_inner()).forget(),
                |app, _| {
                    if let Some(again) = &app.pages.tasks.services.again {
                        again.now();
                    }
                },
            );
        });
    }

    // ---------- drawing ----------

    pub fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        self.seen.store(true, Ordering::Relaxed);
        let look = worn(ui);
        let chosen = self.chosen();
        let can = chosen.filter(|_| !self.begun.is_busy()).map(Service::can).unwrap_or_default();
        let (enabled, log) = (chosen.is_some_and(|s| s.state == "enabled"), chosen.is_some() && !self.looking);
        let name = chosen.map(|s| s.name().to_string()).unwrap_or_default();
        // what to do first doesn't have to be said any more
        let note = if chosen.is_some() && self.note == steady() { String::new() } else { self.note.clone() };
        let more = self.more.clone();
        // the list keeps some lines in a low window
        let most = ((ui.available_height() - look.px(190.0)) / look.line).clamp(2.0, 8.0) as usize;
        let mut pressed = None;
        let low = |ui: &mut Ui| {
            if let Some((words, end)) = &more {
                kit::printed_from(ui, &name, words, most, *end);
                ui.add_space(look.px(6.0));
            }
            let left = |ui: &mut Ui| {
                if !note.is_empty() {
                    ui.add_space(look.px(3.0)); // as high as the words on the buttons
                    kit::text(ui, &note);
                }
            };
            kit::two_ends(ui, "low", look.px(260.0), left, |ui| {
                // the last one first, because they begin at the right
                if button(&tr!("Show log")).show_if(ui, log).clicked() {
                    pressed = Some(Press::Log);
                }
                let (words, what) = start_with(enabled);
                let about = tr!("Chooses whether this service starts by itself with the PC. It can be switched back at any time.");
                if button(&words).show_if(ui, can.contains(&what)).on_hover_text(about).clicked() {
                    pressed = Some(Press::Do(what));
                }
                for (words, about, what) in turns().iter().rev() {
                    if button(words).show_if(ui, can.contains(what)).on_hover_text(about).clicked() {
                        pressed = Some(Press::Do(*what));
                    }
                }
            });
        };
        let (mut touched, mut offered) = (None, None);
        // the same as the buttons, for the one that is chosen: the right mouse button chooses it
        let mut menu = |ui: &mut Ui, _: usize| {
            for (words, _, what) in turns() {
                if kit::offer(ui, &words, can.contains(&what)) {
                    offered = Some(Press::Do(what));
                }
            }
            let (words, what) = start_with(enabled);
            if kit::offer(ui, &words, can.contains(&what)) {
                offered = Some(Press::Do(what));
            }
            if kit::offer(ui, &tr!("Show log"), log) {
                offered = Some(Press::Log);
            }
        };
        with_low(ui, "services", low, |ui| touched = self.list(ui, &mut menu));
        if let Some(id) = touched {
            if self.chosen.as_ref() != Some(&id) && !self.begun.is_busy() {
                self.note.clear(); // it was about another one
            }
            self.chosen = Some(id);
            self.chosen_changed(bridge);
            self.reveal = false;
        }
        if let Some(what) = pressed.or(offered) {
            self.pressed(bridge, what);
        }
    }

    /// Says which one was chosen now.
    fn list(&mut self, ui: &mut Ui, menu: &mut dyn FnMut(&mut Ui, usize)) -> Option<Id> {
        let look = worn(ui);
        let (names, about) = ([tr!("Name"), tr!("State"), tr!("Starts with the PC"), tr!("Belongs to")], tr!("About"));
        let columns = [
            Column::rest(&names[0], 190.0),
            Column::new(&names[1], 125.0),
            Column::new(&names[2], 160.0),
            Column::new(&names[3], 95.0),
            Column::rest(&about, 200.0),
        ];
        let is = |at: &At, id: &Id| matches!(at, At::Service(n) if self.all[*n].unit == id.0 && self.all[*n].mine == id.1);
        let chosen = self.chosen.as_ref().and_then(|id| self.lines.iter().position(|at| is(at, id)));
        let line = |n: usize| Line { head: matches!(self.lines[n], At::Head(_)), ..Line::default() };
        let words = tr!("Services");
        let none = if self.wanted.is_empty() { String::new() } else { nothing_fits() };
        let table = Table::new(&words, &columns, self.lines.len(), chosen).sorted(self.sort).reveal(self.reveal).none(&none).lines(&line).menu(menu);
        let touched = search::quiet(ui, |ui| {
            table.show(ui, |n, column| match &self.lines[n] {
                At::Head(words) => Cell::new(words),
                At::Service(at) => {
                    let s = &self.all[*at];
                    let cell = Cell::new(text(s, column));
                    let (kind, look) = (s.kind, look.clone());
                    match column {
                        NAME => {
                            let shade = if chosen == Some(n) { look.shades.ink } else { shade_of(kind, &look) };
                            cell.sign(16.0, move |ui, place, _| sign(ui, &look, place, kind, shade))
                        }
                        STATE if kind == Kind::Failed => cell.shade(look.shades.on_fail).ground(move |ui, place, _| {
                            ui.painter().rect_filled(Rect::from_min_max(place.min, pos2(place.right() - 2.0, place.bottom())), 0.0, look.shades.fail);
                        }),
                        _ => cell,
                    }
                }
            })
        });
        self.reveal = false;
        let id = touched.chosen.and_then(|n| match &self.lines[n] {
            At::Service(at) => Some(id_of(&self.all[*at])),
            At::Head(_) => None,
        });
        if let Some(sort) = touched.sort {
            self.sort = sort;
            self.arrange();
        }
        id
    }
}

/// The button that turns this on or off.
fn start_with(enabled: bool) -> (String, Do) {
    if enabled { (tr!("Don't start with the PC…"), Do::Disable) } else { (tr!("Start with the PC"), Do::Enable) }
}

/// What stops and starts one, from left to right.
fn turns() -> [(String, String, Do); 4] {
    [
        (tr!("Start"), tr!("Starts it now. That doesn't change whether it starts with the PC."), Do::Start),
        (tr!("Stop…"), tr!("Asks it to end, so that it can save and tidy up. That can take a while."), Do::Stop),
        (tr!("Force stop…"), tr!("Ends it at once. It can't save anything."), Do::Force),
        (tr!("Restart…"), tr!("Stops it and starts it again."), Do::Restart),
    ]
}

fn how_long(s: &Service) -> String {
    match s.starts {
        Starts::Yes => tr!("It stays stopped until something starts it again, at the latest the next start of the PC."),
        Starts::No => tr!("It stays stopped until you start it again."),
        _ => tr!("It stays stopped until something starts it again."),
    }
}

fn steady() -> String {
    tr!("Choose a service. Most stopped ones are fine: something starts them when they are needed.")
}

fn remembered(bridge: &Bridge) -> BTreeSet<String> {
    let kept = bridge.settings.get(KEPT).unwrap_or_default();
    kept.lines().filter(|line| !line.is_empty()).map(String::from).collect()
}
