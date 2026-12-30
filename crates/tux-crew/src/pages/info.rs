// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What is in this PC: a list of parts on the left, the details or the live sensors on the right. It only reads.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crew::hwinfo::{self, Reading, Root, Sensor, Sensors};
use crew::step::ended;
use crew::text::reason;
use crew::words::tr as say;
use crew::{files, nutshell, tr};
use egui::{Rect, Sense, Ui, UiBuilder, pos2, vec2};

use super::{Page, around, rescan};
use crate::bridge::{Again, Bridge, How, Work, whole};
use crate::kit::{self, button};
use crate::look::worn;
use crate::picker::Wanted;
use crate::run;
use crate::search;
use crate::table::{Cell, Column, Line, Table};

mod banner;
mod lines;
mod live;
mod past;

use banner::Logo;
use lines::Lines;
use live::Live;
use past::Past;

/// Between two readings of the sensors.
const EVERY: Duration = Duration::from_secs(2);
/// `view` when nobody wants to go anywhere.
const HERE: usize = usize::MAX;

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------- reading ----------

/// The name of a line. Some have the place or the adapter that they are about behind them.
fn named(name: &str) -> String {
    let whole = say(name, &[]);
    match name.split_once(" (") {
        Some((words, rest)) if whole == name => format!("{} ({rest}", say(words, &[])),
        _ => whole,
    }
}

/// One page of what was read, in the language of the window.
struct Part {
    group: String,
    title: String,
    /// It is called like its group.
    alone: bool,
    sections: Vec<(String, Vec<(String, String)>)>,
}
impl Part {
    fn of(page: &hwinfo::Page) -> Part {
        let rows = |s: &hwinfo::Section| s.rows.iter().map(|r| (named(&r.name), say(&r.value, &[]))).collect();
        Part {
            group: say(&page.group, &[]),
            title: say(&page.title, &[]),
            alone: page.title == page.group,
            sections: page.sections.iter().map(|s| (say(&s.title, &[]), rows(s))).collect(),
        }
    }
}

/// Everything that a reading brings.
struct Found {
    pages: Vec<hwinfo::Page>,
    parts: Vec<Part>,
    account: String,
    logo: Option<Logo>,
}

/// What the next reading of the sensors should know.
#[derive(Default)]
struct Wish {
    /// The admin helper is there and has nothing else to do, so it can read the processor's energy meter.
    energy: AtomicBool,
    /// The sensors were drawn since the last reading.
    seen: AtomicBool,
}

/// Lets go of the graphics cards when nobody looks any more, so that they can turn themselves off.
struct Looking(Arc<Mutex<Sensors>>);
impl Drop for Looking {
    fn drop(&mut self) {
        lock(&self.0).close();
    }
}

/// The values, and what there is to say about them. None: nobody looks.
type Values = Option<Result<(Vec<Sensor>, String), String>>;

fn look(work: &Work, sensors: &Mutex<Sensors>, wish: &Wish) -> Values {
    if !wish.seen.swap(false, Ordering::Relaxed) {
        lock(sensors).close();
        return None;
    }
    let mut energy = || {
        let mut lines: Vec<String> = vec![];
        let _ = work.admin.act(&work.pc, "energy", &mut lines, &mut |_, _| {});
        lines
    };
    let power = wish.energy.load(Ordering::Relaxed).then_some(&mut energy as &mut dyn FnMut() -> Vec<String>);
    Some(whole(|| {
        let found = lock(sensors).read(&work.pc, power);
        let missing = hwinfo::missing_sensors(&work.pc, &found);
        (found, missing)
    }))
}

// ---------- the page ----------

/// What is shown on the right.
#[derive(Clone, Debug, PartialEq)]
enum At {
    /// The first one is the overview.
    Part(usize),
    Sensors,
    /// Health over time.
    Past,
    /// Everything under a heading.
    Group(String),
}

/// A line of the list on the left.
struct Entry {
    at: At,
    words: String,
    line: Line,
}

pub struct Info {
    /// As it is saved.
    pages: Arc<Vec<hwinfo::Page>>,
    parts: Vec<Part>,
    account: String,
    logo: Option<Logo>,
    /// What only the admin helper can read, once it did, and what of that is in the pages.
    root: Option<Arc<Root>>,
    shown_root: Option<Arc<Root>>,
    /// The reading that is going on. Another one's answer doesn't count.
    reading: Option<Arc<()>>,
    doing: String,
    /// What came of the last thing that was pressed.
    said: String,
    at: At,
    closed: BTreeSet<String>,
    entries: Vec<Entry>,
    wanted: String,
    lines: Lines,
    /// Where the search wants to go: 0 for the overview, 1 for the sensors, 2 for health over time, 3 for the graphics card.
    view: usize,
    /// It wants to go to the graphics card, which isn't read yet. Until then the overview is there.
    hoping: bool,
    sensors: Arc<Mutex<Sensors>>,
    wish: Arc<Wish>,
    again: Option<Again>,
    latest: Reading,
    live: Live,
    about_live: String,
    past: Past,
    /// The graphs were in view in the last frame.
    was_past: bool,
    /// The search has chosen something in the list that can be out of view.
    reveal: bool,
    secrets: bool,
    /// How wide the list is, once somebody has moved the gap.
    left: Option<f32>,
}

impl Info {
    pub fn new(_bridge: &Bridge) -> Info {
        let mut info = Info {
            pages: Arc::default(),
            parts: vec![],
            account: String::new(),
            logo: None,
            root: None,
            shown_root: None,
            reading: None,
            doing: String::new(),
            said: String::new(),
            at: At::Part(0),
            closed: BTreeSet::new(),
            entries: vec![],
            wanted: String::new(),
            lines: Lines::default(),
            view: HERE,
            hoping: false,
            sensors: Arc::default(),
            wish: Arc::default(),
            again: None,
            latest: Reading::default(),
            live: Live::default(),
            about_live: String::new(),
            past: Past::default(),
            was_past: false,
            reveal: false,
            secrets: false,
            left: None,
        };
        info.list();
        info
    }

    // ---------- reading ----------

    fn read(&mut self, bridge: &mut Bridge) {
        if self.reading.is_some() {
            return;
        }
        let this = Arc::new(());
        self.reading = Some(this.clone());
        self.said.clear();
        self.shown_root.clone_from(&self.root);
        let (root, screens, now) = (self.root.clone(), (bridge.screens)(), this.clone());
        let work = move |work: &Work| {
            let mut say = |name: &str| {
                let (name, now) = (name.to_string(), now.clone());
                work.act(move |app| {
                    let page = &mut app.pages.info;
                    if page.reading.as_ref().is_some_and(|r| Arc::ptr_eq(r, &now)) {
                        page.doing = tr!("Reading: {name}", name);
                    }
                });
            };
            let pages = hwinfo::collect(&work.pc, &work.system, &screens, root.as_deref(), &mut say);
            let logo = nutshell::logo(&work.pc).and_then(|file| Logo::read(&file));
            Found { parts: pages.iter().map(Part::of).collect(), pages, account: nutshell::account(&work.pc), logo }
        };
        bridge.aside(work, move |app, result| {
            let page = &mut app.pages.info;
            if page.reading.as_ref().is_some_and(|r| Arc::ptr_eq(r, &this)) {
                page.took(&mut app.bridge, result);
            }
        });
    }

    fn took(&mut self, bridge: &mut Bridge, result: Result<Found, String>) {
        self.reading = None;
        self.doing.clear();
        let same = match (&self.root, &self.shown_root) {
            (Some(one), Some(other)) => Arc::ptr_eq(one, other),
            (one, other) => one.is_none() && other.is_none(),
        };
        if !same {
            return self.read(bridge); // the password came while this was still reading
        }
        let found = match result {
            Ok(found) => found,
            Err(error) => {
                self.said = tr!("The details couldn't be read: {error}", error);
                self.hoping = false;
                return;
            }
        };
        if std::mem::take(&mut self.hoping) {
            self.view = 3;
        }
        // the same part again. Its number can be another one now
        let title = |page: &hwinfo::Page| (page.group.clone(), page.title.clone());
        let before = match &self.at {
            At::Part(n) => self.pages.get(*n).map(title),
            _ => None,
        };
        (self.pages, self.parts) = (Arc::new(found.pages), found.parts);
        (self.account, self.logo) = (found.account, found.logo);
        let (old, at) = (self.at.clone(), before.and_then(|before| self.pages.iter().position(|p| title(p) == before)).unwrap_or(0));
        match &self.at {
            At::Part(_) => self.at = At::Part(at),
            At::Group(name) if self.under(name).len() < 2 => self.at = At::Part(0),
            _ => {}
        }
        self.list();
        self.fill(old != self.at);
    }

    /// What was read with the password would stay as it was, so that part is asked for again as well.
    fn read_again(&mut self, bridge: &mut Bridge) {
        if self.root.is_none() {
            self.read(bridge);
        } else if bridge.job.is_some() {
            self.said = run::busy();
        } else {
            self.read_locked(bridge);
        }
    }

    fn read_locked(&mut self, bridge: &mut Bridge) {
        if !bridge.free() {
            return;
        }
        let doing = if bridge.admin.running() { tr!("Reading what is in the PC") } else { tr!("Waiting for your password, then reading") };
        let work = |work: &Work| {
            let (code, raw) = work.admin.ask(&work.pc, "hardware").map_err(|e| e.to_string())?;
            let root = hwinfo::root_details(&raw);
            root.smart.values().for_each(|report| crew::selftest::understood(&work.pc, &["SYSTEM INFO"], report));
            if code != ended::DONE && root == Root::default() {
                let error = raw.last().cloned().unwrap_or_default();
                return Err(tr!("The details couldn't be read: {error}", error));
            }
            Ok(root)
        };
        bridge.start(How::doing(doing), work, |app, result| {
            let page = &mut app.pages.info;
            match result.and_then(|r| r) {
                Ok(root) => {
                    page.root = Some(Arc::new(root));
                    page.read(&mut app.bridge);
                }
                Err(why) => page.said = why,
            }
        });
    }

    // ---------- what is chosen ----------

    fn under(&self, group: &str) -> Vec<usize> {
        (0..self.pages.len()).filter(|n| self.pages[*n].group == group).collect()
    }

    /// The list on the left.
    fn list(&mut self) {
        let sensors = Entry { at: At::Sensors, words: tr!("Live sensors"), line: Line::default() };
        let mut entries = vec![];
        for (n, page) in self.pages.iter().enumerate() {
            let part = &self.parts[n];
            if self.under(&page.group).len() == 1 {
                entries.push(Entry { at: At::Part(n), words: part.group.clone(), line: Line::default() });
                continue;
            }
            let open = !self.closed.contains(&page.group);
            if self.under(&page.group).first() == Some(&n) {
                let line = Line { open: Some(open), ..Line::default() };
                entries.push(Entry { at: At::Group(page.group.clone()), words: part.group.clone(), line });
            }
            if open {
                entries.push(Entry { at: At::Part(n), words: part.title.clone(), line: Line { depth: 1, ..Line::default() } });
            }
        }
        if entries.is_empty() {
            // both are always there, so that one can be chosen while the rest is read
            entries.push(Entry { at: At::Part(0), words: say("Overview", &[]), line: Line::default() });
        }
        let past = Entry { at: At::Past, words: tr!("Health over time"), line: Line::default() };
        entries.splice(1..1, [sensors, past]);
        self.entries = entries;
    }

    fn choose(&mut self, at: At) {
        let new = at != self.at || !self.wanted.is_empty();
        self.at = at;
        self.hoping = false;
        self.wanted.clear();
        self.said.clear();
        self.fill(new);
    }

    /// The details of what is chosen, or everything that has the wanted words.
    fn fill(&mut self, new: bool) {
        let wanted = self.wanted.trim().to_lowercase();
        let mut lines = vec![];
        let mut add = |title: String, rows: &mut dyn Iterator<Item = &(String, String)>| {
            lines.push(lines::Line::Head(title));
            lines.extend(rows.map(|(name, value)| lines::Line::Row(name.clone(), value.clone())));
        };
        if !wanted.is_empty() {
            for part in &self.parts {
                for (title, rows) in &part.sections {
                    let place = if part.alone { format!("{}: {title}", part.group) } else { format!("{}, {}: {title}", part.group, part.title) };
                    let all = search::fits(&title.to_lowercase(), &wanted);
                    let mut rows = rows
                        .iter()
                        .filter(|(name, value)| all || search::fits(&format!("{title} {name} {value}").to_lowercase(), &wanted))
                        .peekable();
                    if rows.peek().is_some() {
                        add(place, &mut rows);
                    }
                }
            }
            if lines.is_empty() {
                lines.push(lines::Line::Head(tr!("Nothing found")));
            }
        } else if let At::Group(group) = &self.at {
            for n in self.under(group) {
                let part = &self.parts[n];
                part.sections.iter().for_each(|(title, rows)| add(format!("{}: {title}", part.title), &mut rows.iter()));
            }
        } else if let At::Part(n) = &self.at {
            let sections = self.parts.get(*n).map(|p| &p.sections);
            sections.into_iter().flatten().for_each(|(title, rows)| add(title.clone(), &mut rows.iter()));
        }
        self.lines.fill(lines, new);
    }

    /// The sensors are in view, and not what was searched for.
    fn on_sensors(&self) -> bool {
        self.at == At::Sensors && self.wanted.trim().is_empty()
    }

    /// The graphs are.
    fn on_past(&self) -> bool {
        self.at == At::Past && self.wanted.trim().is_empty()
    }

    /// The settings of the kernel are.
    fn on_kernel(&self) -> bool {
        let At::Part(n) = self.at else { return false };
        self.pages.get(n).is_some_and(|page| ["Kernel settings", "All kernel settings"].contains(&page.title.as_str()))
    }

    fn note(&self) -> String {
        match () {
            () if self.reading.is_some() => self.doing.clone(),
            () if !self.said.is_empty() => self.said.clone(),
            () if self.on_past() => String::new(),
            () if self.on_sensors() => self.about_live.clone(),
            () if self.pages.is_empty() => String::new(),
            () if self.on_kernel() => tr!("This page only reads. The view “Kernel settings”, at the top, can change them."),
            () => tr!("This page only reads. Ctrl+C copies the lines you select."),
        }
    }

    // ---------- the sensors: only read while someone is looking ----------

    fn mind_sensors(&mut self, bridge: &Bridge) {
        if !self.on_sensors() {
            self.again = None;
            return;
        }
        self.wish.seen.store(true, Ordering::Relaxed);
        self.wish.energy.store(bridge.job.is_none() && bridge.admin.running(), Ordering::Relaxed);
        if self.again.is_some() {
            return;
        }
        let (looking, wish) = (Looking(self.sensors.clone()), self.wish.clone());
        let then = |app: &mut crate::app::App, values: Values| {
            if let Some(values) = values {
                app.pages.info.took_values(values, app.bridge.pc.now());
            }
        };
        self.again = Some(bridge.again(EVERY, move |work| look(work, &looking.0, &wish), then));
    }

    fn took_values(&mut self, values: Result<(Vec<Sensor>, String), String>, at: f64) {
        match values {
            Ok((found, missing)) => {
                self.live.take(&found);
                self.latest = Reading { all: found, at };
                self.about_live = if missing.is_empty() { tr!("Read every 2 seconds, only while you look at this page.") } else { missing };
            }
            Err(error) => {
                self.said.clear();
                self.about_live = tr!("The sensors couldn't be read: {error}", error);
            }
        }
    }

    // ---------- saving ----------

    fn save(&mut self, bridge: &mut Bridge) {
        self.said.clear();
        bridge.aside(
            |work| work.pc.log_dir().with_file_name("tux-crew-system-info.txt"),
            |app, start| {
                let start = start.unwrap_or_else(|_| app.bridge.pc.home.join("tux-crew-system-info.txt"));
                app.bridge.pick(&tr!("Save the system info"), Wanted::Save, &start, |app, path| app.pages.info.write_report(&mut app.bridge, path));
            },
        );
    }

    fn write_report(&self, bridge: &mut Bridge, path: PathBuf) {
        let (pages, latest, secrets) = (self.pages.clone(), self.latest.clone(), self.secrets);
        let work = move |work: &Work| {
            let report = hwinfo::report(&work.pc, &pages, secrets, &latest);
            files::write_whole(&path, report).map(|()| path).map_err(|e| reason(&e))
        };
        bridge.saves(work, move |app, result| {
            app.pages.info.said = match result.and_then(|r| r) {
                Ok(path) => {
                    let hidden = if secrets { String::new() } else { tr!(". Serial numbers and addresses are hidden in it.") };
                    tr!("Saved as {path}", path) + &hidden
                }
                Err(e) => tr!("It couldn't be saved: {e}", e),
            };
        });
    }

    // ---------- drawing ----------

    /// The list, and what is chosen beside it, or below it in a narrow window.
    fn middle(&mut self, ui: &mut Ui, bridge: &mut Bridge, banner: bool) {
        let look = worn(ui);
        let all = ui.available_rect_before_wrap();
        let chosen = self.entries.iter().position(|e| e.at == self.at);
        if all.width() < look.px(520.0) {
            let space = |e: &Entry| if e.line.depth > 0 { "    " } else { "" };
            let names: Vec<String> = self.entries.iter().map(|e| format!("{}{}", space(e), e.words)).collect();
            let mut now = chosen.unwrap_or(usize::MAX);
            if kit::choice(ui, &tr!("Parts"), &mut now, &names) {
                self.choose(self.entries[now].at.clone());
            }
            ui.add_space(look.px(6.0));
            self.right(ui, bridge, banner);
            return;
        }
        let gap = look.px(8.0);
        let wide = self.left.unwrap_or(look.px(250.0)).clamp(look.px(120.0), all.width() - look.px(300.0)).round();
        let left = Rect::from_min_size(all.min, vec2(wide, all.height()));
        ui.scope_builder(UiBuilder::new().max_rect(left).id_salt("parts"), |ui| {
            let columns = [Column::rest("", 60.0)];
            let entries = &self.entries;
            let line = |n: usize| entries[n].line;
            let parts = tr!("Parts");
            let table = Table::new(&parts, &columns, entries.len(), chosen).bare().lines(&line).reveal(std::mem::take(&mut self.reveal));
            let touched = table.show(ui, |n, _| Cell::new(&entries[n].words));
            let turned = touched.turned.or(touched.entered.and_then(|n| Some((n, !entries[n].line.open?))));
            if let Some((At::Group(group), open)) = turned.map(|(n, open)| (entries[n].at.clone(), open)) {
                if open {
                    self.closed.remove(&group)
                } else {
                    self.closed.insert(group)
                };
                self.list();
            } else if let Some(n) = touched.chosen {
                self.choose(entries[n].at.clone());
            }
        });
        let between = Rect::from_min_size(pos2(left.right(), all.top()), vec2(gap, all.height()));
        let handle = ui.interact(between, ui.scope_id().with("beside the parts"), Sense::DRAG);
        if handle.hovered() || handle.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            ui.painter().rect_filled(Rect::from_center_size(between.center(), vec2(2.0, between.height())), 0.0, look.shades.fg);
        }
        if let Some(at) = handle.interact_pointer_pos().filter(|_| handle.dragged()) {
            self.left = Some(at.x - gap / 2.0 - all.left());
        }
        let right = Rect::from_min_max(pos2(between.right(), all.top()), all.max);
        ui.scope_builder(UiBuilder::new().max_rect(right).id_salt("details"), |ui| self.right(ui, bridge, banner));
    }

    fn right(&mut self, ui: &mut Ui, bridge: &mut Bridge, banner: bool) {
        let name = self.entries.iter().find(|e| e.at == self.at).map(|e| e.words.clone()).unwrap_or_default();
        if self.on_sensors() {
            return self.live.show(ui, &name);
        }
        if self.on_past() {
            return self.past.show(ui, bridge);
        }
        if banner && self.at == At::Part(0) && self.wanted.trim().is_empty() && !self.pages.is_empty() {
            banner::show(ui, &bridge.system.name, &self.account, self.logo.as_mut());
            ui.add_space(worn(ui).px(6.0));
        }
        let name = if self.wanted.trim().is_empty() { name } else { tr!("What was found") };
        self.lines.show(ui, &name);
    }
}

impl Page for Info {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let look = worn(ui);
        let hunting = search::hunting(ui);
        if !hunting && self.view != HERE {
            let of_nvidia = |page: &hwinfo::Page| page.sections.iter().any(|s| s.title.starts_with("NVIDIA"));
            let graphics = self.pages.iter().position(of_nvidia).or_else(|| self.pages.iter().position(|page| page.group == "Graphics"));
            let hoping = self.view == 3 && self.pages.is_empty() && self.reading.is_some();
            self.choose([At::Part(0), At::Sensors, At::Past, At::Part(graphics.unwrap_or(0))][self.view.min(3)].clone());
            self.reveal = self.view == 3 && self.pages.len() > 1;
            if self.reveal && self.closed.remove("Graphics") {
                self.list();
            }
            (self.view, self.hoping) = (HERE, hoping);
        }
        // not where it would leave just a few lines for the details
        let banner = ui.available_height() >= look.px(480.0);
        let (reading, free, locked, ready) = (self.reading.is_some(), bridge.free(), self.root.is_none(), !self.pages.is_empty());
        let (mut wanted, mut secrets, note) = (self.wanted.clone(), self.secrets, self.note());
        let before = wanted.clone(); // choosing a part empties it
        let (mut again, mut unlock, mut save) = (false, false, false);
        let top = |ui: &mut Ui| {
            kit::flow(ui, |ui| {
                again = button(&rescan()).show_if(ui, !reading).clicked();
                if locked {
                    let about = tr!("Drive health, motherboard slots, serial numbers and processor power. It only reads.");
                    let button = button(&tr!("Show the rest, with your password…")).show_if(ui, free);
                    unlock = button.on_hover_text(&about).on_disabled_hover_text(&about).clicked();
                }
                if ui.available_size_before_wrap().x < look.px(160.0) {
                    ui.end_row();
                }
                let wide = ui.available_size_before_wrap().x - 1.0;
                kit::entry(ui, egui::Id::unique("search in the system info"), &mut wanted, &tr!("Find in the details"), wide);
            });
        };
        let mut low = |ui: &mut Ui| {
            kit::dim(ui, note.as_str());
            ui.add_space(look.px(4.0));
            kit::two_ends(
                ui,
                "save the system info",
                look.px(200.0),
                |ui| {
                    ui.add_space(look.px(3.0));
                    kit::tick(ui, &mut secrets, &tr!("Include serial numbers and addresses"));
                },
                |ui| save = button(&tr!("Save as text…")).show_if(ui, ready).clicked(),
            );
        };
        around(ui, "info", top, Some(&mut low), |ui| {
            if !hunting {
                self.middle(ui, bridge, banner);
            }
        });
        self.secrets = secrets;
        if hunting {
            return;
        }
        if wanted != before {
            self.wanted = wanted;
            self.hoping = false;
            self.said.clear();
            self.fill(true);
        }
        if again {
            self.read_again(bridge);
        }
        if unlock {
            self.read_locked(bridge);
        }
        if save {
            self.save(bridge);
        }
        self.mind_sensors(bridge);
        let past = self.on_past();
        if past && !std::mem::replace(&mut self.was_past, past) {
            self.past.opened(bridge);
        }
        self.was_past = past;
    }

    fn opened(&mut self, bridge: &mut Bridge) {
        if self.pages.is_empty() {
            self.read(bridge);
        }
    }

    fn left(&mut self, _bridge: &mut Bridge) {
        self.again = None;
        self.was_past = false;
    }

    fn view(&mut self) -> Option<(&mut usize, usize)> {
        Some((&mut self.view, 4))
    }
}
