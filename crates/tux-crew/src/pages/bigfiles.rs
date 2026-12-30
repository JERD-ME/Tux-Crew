// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Where the space on the disk went. It only looks. What to delete is up to the user, in their own file manager.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crew::bigfiles::{self, Entry, Found, SMALL, readable};
use crew::pc::Pc;
use crew::text::{date, human};
use crew::{tr, trn};
use egui::{Color32, Label, RichText, Ui};

use super::{Page, around};
use crate::bridge::{Bridge, Work};
use crate::kit::{self, button};
use crate::look::worn;
use crate::table::{Cell, Column, Line, Table};
use crate::treemap::Map;

fn start_words() -> String {
    tr!("Shows the largest files and folders. It only looks: nothing here deletes anything.")
}

fn short(home: &Path, path: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", readable(rest.as_os_str())),
        Err(_) => readable(path.as_os_str()),
    }
}

fn some(home: &Path, paths: &[PathBuf]) -> String {
    let more = if paths.len() > 3 { tr!(" and {n} more", n = paths.len() - 3) } else { String::new() };
    paths.iter().take(3).map(|p| short(home, p)).collect::<Vec<_>>().join(", ") + &more
}

fn changed(e: &Entry) -> String {
    if e.changed > 0.0 { tr!("Changed {time}", time = date(e.changed, "%Y-%m-%d")) } else { String::new() }
}

/// What is inside a line, by the numbers of the lines above it: the part of the list, one of its entries, one in that folder, and so on.
type Way = Vec<usize>;

/// A line that is shown now.
struct Shown {
    way: Way,
    name: String,
    size: Option<u64>,
    place: String,
    /// It can be opened, and is or isn't.
    open: Option<bool>,
}

/// The largest files, and below them the folders.
struct List {
    parts: Vec<(String, Vec<Entry>)>,
    lines: Vec<Shown>,
    /// What was open stays open when something around it is closed and opened again.
    open: HashSet<Way>,
    home: PathBuf,
}

impl List {
    fn new(found: Found, home: PathBuf) -> List {
        let folders = found.top.inside.into_iter().filter(|e| e.folder).collect();
        let mut parts = vec![(tr!("Largest files"), found.files), (tr!("Folders"), folders)];
        parts.retain(|(_, entries)| !entries.is_empty());
        let mut list = List { open: (0..parts.len()).map(|n| vec![n]).collect(), parts, lines: vec![], home };
        list.lines = (0..list.parts.len()).flat_map(|n| list.with_inside(vec![n])).collect();
        list
    }

    fn entry(&self, way: &[usize]) -> Option<&Entry> {
        let (part, rest) = way.split_first()?;
        let (first, rest) = rest.split_first()?;
        rest.iter().try_fold(self.parts.get(*part)?.1.get(*first)?, |e, n| e.inside.get(*n))
    }

    /// A line, and those below it if it is open.
    fn with_inside(&self, way: Way) -> Vec<Shown> {
        let mut found = vec![];
        let mut todo = vec![way];
        while let Some(way) = todo.pop() {
            let line = self.line(way);
            if line.open == Some(true) {
                let inside = match self.entry(&line.way) {
                    Some(e) => e.inside.len() + usize::from(smaller(e) >= SMALL),
                    None => self.parts[line.way[0]].1.len(),
                };
                todo.extend((0..inside).rev().map(|n| line.way.iter().copied().chain([n]).collect()));
            }
            found.push(line);
        }
        found
    }

    fn line(&self, way: Way) -> Shown {
        let part = way.first().and_then(|n| self.parts.get(*n));
        let Some(e) = self.entry(&way) else {
            return match (way.len(), part) {
                (1, Some((title, _))) => Shown { name: title.clone(), size: None, place: String::new(), open: Some(self.open.contains(&way)), way },
                _ => {
                    let rest = self.entry(&way[..way.len() - 1]).map_or(0, smaller);
                    Shown { name: tr!("Smaller files and folders"), size: Some(rest), place: String::new(), open: None, way }
                }
            };
        };
        let mut name = e.name();
        if e.folder && !name.ends_with('/') {
            name.push('/');
        }
        let place = match way.len() {
            2 if e.folder => String::new(),
            2 => short(&self.home, e.path.parent().unwrap_or(&e.path)),
            _ => changed(e),
        };
        Shown { name, size: Some(e.size), place, open: (!e.inside.is_empty()).then(|| self.open.contains(&way)), way }
    }

    /// Opens or closes a line. Returns where the chosen one is now.
    fn turn(&mut self, at: usize, open: bool, chosen: Option<usize>) -> Option<usize> {
        let Some(line) = self.lines.get(at) else { return chosen };
        let way = line.way.clone();
        let before = 1 + self.lines[at + 1..].iter().take_while(|l| l.way.starts_with(&way)).count();
        if open {
            self.open.insert(way.clone());
        } else {
            self.open.remove(&way);
        }
        let now = self.with_inside(way);
        let after = now.len();
        self.lines.splice(at..at + before, now);
        chosen.map(|n| match n {
            n if n <= at => n,
            n if n < at + before => at, // it was inside
            n => n - before + after,
        })
    }
}

/// What a folder has besides the entries that are listed.
fn smaller(e: &Entry) -> u64 {
    e.size.saturating_sub(e.inside.iter().map(|e| e.size).sum())
}

/// A look that is going on.
struct Looking {
    stop: Arc<AtomicBool>,
    /// The number of files so far, their size, and where it is.
    now: Option<(u64, u64, String)>,
}

pub struct BigFiles {
    text: String,
    notes: String,
    looking: Option<Looking>,
    list: Option<List>,
    map: Option<Map>,
    /// What the whole of the map is called.
    whole: String,
    /// The list is in view, or the map.
    mapped: bool,
    chosen: Option<usize>,
    /// What was chosen isn't there any more.
    gone: bool,
}

impl BigFiles {
    pub fn new(_bridge: &Bridge) -> BigFiles {
        BigFiles {
            text: start_words(),
            notes: String::new(),
            looking: None,
            list: None,
            map: None,
            whole: String::new(),
            mapped: false,
            chosen: None,
            gone: false,
        }
    }

    fn look(&mut self, bridge: &mut Bridge, start: PathBuf) {
        if self.looking.is_some() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.looking = Some(Looking { stop: stop.clone(), now: None });
        let work = move |work: &Work| {
            let home = work.pc.home.clone();
            let mut tell = |count: u64, size: u64, place: &Path| {
                let now = (count, size, short(&home, place));
                work.act(move |app| {
                    if let Some(looking) = &mut app.pages.bigfiles.looking {
                        looking.now = Some(now);
                    }
                });
            };
            bigfiles::look(&work.pc, &start, &mut tell, &|| stop.load(Ordering::SeqCst), Duration::from_millis(200))
        };
        bridge.aside(work, |app, result| app.pages.bigfiles.looked(&app.bridge.pc, result));
    }

    fn looked(&mut self, pc: &Pc, result: Result<Option<Found>, String>) {
        self.looking = None;
        let found = match result {
            Ok(Some(found)) => found,
            Ok(None) => {
                self.text = tr!("Stopped. ") + &start_words();
                return;
            }
            Err(error) => {
                self.text = tr!("The list couldn't be read: {error}", error);
                return;
            }
        };
        let place = if found.top.path == pc.home { tr!("your home folder") } else { tr!("the whole PC") };
        self.text = tr!("{size} in {count:,} files in {place}.", size = human(found.top.size), count = found.count, place);
        self.notes = notes(&pc.home, &found);
        self.whole = short(&pc.home, &found.top.path);
        let map = Map::new(found.top.clone());
        let list = List::new(found, pc.home.clone());
        if list.parts.is_empty() {
            // below the list, there is no place for the notes without one
            self.text = [tr!("Nothing here is larger than 1 MB."), std::mem::take(&mut self.notes)].join(" ").trim_end().into();
        }
        self.list = Some(list).filter(|l| !l.parts.is_empty());
        self.map = self.list.is_some().then_some(map);
        (self.chosen, self.gone) = (None, false);
    }

    fn entry(&self) -> Option<&Entry> {
        if self.mapped {
            return self.map.as_ref().map(Map::entry);
        }
        let list = self.list.as_ref()?;
        list.entry(&list.lines.get(self.chosen?)?.way)
    }

    fn detail(&self) -> String {
        if self.gone {
            return tr!("It is gone. Look again to see what is there now.");
        }
        let (Some(e), Some(list)) = (self.entry(), &self.list) else { return String::new() };
        [short(&list.home, &e.path), changed(e)].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(". ")
    }

    fn open(&mut self, bridge: &mut Bridge) {
        let Some(e) = self.entry() else { return };
        let folder = if e.folder { &e.path } else { e.path.parent().unwrap_or(&e.path) }.to_path_buf();
        if folder.is_dir() {
            bridge.open(folder);
        } else {
            self.gone = true;
        }
    }

    /// The buttons, and beside or below them what is going on.
    fn top(&self, ui: &mut Ui) -> Pressed {
        let look = worn(ui);
        let mut pressed = Pressed::default();
        let words = |wide: f32| match &self.looking {
            Some(Looking { now: Some((count, size, place)), .. }) => {
                let room = ((wide / letter(ui)) as usize).saturating_sub(45).max(20);
                let long = place.chars().count();
                let place = if long <= room { place.clone() } else { format!("…{}", place.chars().skip(long + 1 - room).collect::<String>()) };
                tr!("{count:,} files, {size} so far: {place}", count, size = human(*size), place)
            }
            Some(_) => tr!("Looking…"),
            None => self.text.clone(),
        };
        let names = match &self.looking {
            Some(_) => vec![tr!("Stop")],
            None => vec![tr!("Look in your home folder"), tr!("Look in the whole PC")],
        };
        let gap = ui.spacing().item_spacing.x;
        let room = ui.available_width() - names.iter().map(|n| button(n).width(ui) + gap).sum::<f32>();
        let beside = room >= look.px(220.0);
        let words = words(if beside { room } else { ui.available_width() });
        let can = self.looking.as_ref().is_none_or(|l| !l.stop.load(Ordering::SeqCst));
        let mut buttons = |ui: &mut Ui| {
            for (n, name) in names.iter().enumerate() {
                let clicked = button(name).show(ui).clicked();
                match n {
                    _ if self.looking.is_some() => pressed.stop = clicked,
                    0 => pressed.home = clicked,
                    _ => pressed.whole = clicked,
                }
            }
        };
        if beside {
            ui.horizontal_top(|ui| {
                ui.add_enabled_ui(can, |ui| buttons(ui));
                ui.vertical(|ui| {
                    ui.add_space(look.px(3.0));
                    kit::dim(ui, &words);
                });
            });
        } else {
            ui.add_enabled_ui(can, |ui| kit::flow(ui, buttons));
            kit::dim(ui, &words);
        }
        pressed
    }

    fn low(&self, ui: &mut Ui) -> bool {
        let look = worn(ui);
        let mut open = false;
        let detail = self.detail();
        kit::two_ends(
            ui,
            "big files",
            look.px(260.0),
            |ui| {
                // always there, so that the list keeps its place
                ui.add(Label::new(RichText::new(if detail.is_empty() { " " } else { &detail }).color(look.shades.dim)).truncate());
                if !self.notes.is_empty() {
                    kit::dim(ui, &self.notes);
                }
            },
            |ui| {
                let response = ui.add_enabled_ui(self.entry().is_some(), |ui| button(&tr!("Open folder")).show(ui)).inner;
                open = response.on_hover_text(tr!("Opens it in your file manager.")).clicked();
            },
        );
        open
    }

    /// True when the folder of the chosen one should open.
    fn show_list(&mut self, ui: &mut Ui) -> bool {
        let Some(list) = &mut self.list else { return false };
        let (name, size, place) = (tr!("Name"), tr!("Size"), tr!("Where"));
        let mut columns = vec![Column::rest(&name, 170.0), Column::new(&size, 80.0).right()];
        if ui.available_width() > worn(ui).px(560.0) {
            columns.push(Column::rest(&place, 180.0)); // otherwise it only stands below the list
        }
        let lines = &list.lines;
        let of = |n: usize| Line { depth: (lines[n].way.len() - 1).min(100) as u8, open: lines[n].open, head: false };
        let title = tr!("Largest files and folders");
        let touched = Table::new(&title, &columns, lines.len(), self.chosen).lines(&of).show(ui, |n, at| match at {
            0 => Cell::new(&lines[n].name),
            1 => Cell::new(lines[n].size.map(human).unwrap_or_default()),
            _ => Cell::new(&lines[n].place).dim(),
        });
        if touched.chosen.is_some() {
            (self.chosen, self.gone) = (touched.chosen, false);
        }
        let mut turned = touched.turned;
        let mut wanted = false;
        if let Some(n) = touched.entered {
            match lines[n].open {
                Some(open) => turned = Some((n, !open)),
                None => wanted = true,
            }
        }
        if let Some((n, open)) = turned {
            self.chosen = list.turn(n, open, self.chosen);
        }
        wanted
    }
}

fn notes(home: &Path, found: &Found) -> String {
    let mut notes = vec![];
    if found.unread > 0 {
        notes.push(trn!(
            "{n:,} folder can only be opened by the administrator and is not counted.",
            "{n:,} folders can only be opened by the administrator and are not counted.",
            found.unread
        ));
    }
    if !found.left_out.is_empty() {
        notes.push(tr!("Not on this PC's disks, so left out: {names}.", names = some(home, &found.left_out)));
    }
    if !found.images.is_empty() {
        notes.push(tr!(
            "This system is an image. The folders with its versions mostly hold the same files again, so they are left out: {names}.",
            names = some(home, &found.images)
        ));
    }
    if !found.snapshots.is_empty() {
        notes.push(tr!(
            "Snapshots share their space with your files, so they are left out: {names}. They keep the space of deleted files in use.",
            names = some(home, &found.snapshots)
        ));
    }
    notes.join(" ")
}

#[derive(Default)]
struct Pressed {
    home: bool,
    whole: bool,
    stop: bool,
}

/// How wide a letter is, more or less.
fn letter(ui: &Ui) -> f32 {
    ui.painter().layout_no_wrap("some words".into(), worn(ui).font(), Color32::PLACEHOLDER).size().x / 10.0
}

impl Page for BigFiles {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let (mut pressed, mut open, mut entered) = (Pressed::default(), false, false);
        let listed = self.list.is_some();
        let this = std::cell::RefCell::new(self);
        let mut low = |ui: &mut Ui| open = this.borrow().low(ui);
        around(
            ui,
            "big files",
            |ui| pressed = this.borrow().top(ui),
            if listed { Some(&mut low) } else { None },
            |ui| {
                let mut page = this.borrow_mut();
                if listed {
                    let mut at = usize::from(page.mapped);
                    if let Some(new) = kit::one_of_all(ui, &tr!("How it is shown"), at, &[tr!("As a list"), tr!("As a map")], 2) {
                        at = new;
                        page.gone = false;
                    }
                    page.mapped = at == 1;
                }
                if page.mapped {
                    let BigFiles { map, whole, .. } = &mut *page;
                    if let Some(map) = map {
                        map.show(ui, whole);
                    }
                } else {
                    entered = page.show_list(ui);
                }
            },
        );
        let page = this.into_inner();
        if pressed.home {
            page.look(bridge, bridge.pc.home.clone());
        }
        if pressed.whole {
            page.look(bridge, bridge.pc.path("/"));
        }
        if let (true, Some(looking)) = (pressed.stop, &page.looking) {
            looking.stop.store(true, Ordering::SeqCst);
        }
        if open || entered {
            page.open(bridge);
        }
    }
}
