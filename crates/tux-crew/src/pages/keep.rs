// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! "Never touch": the list of what always stays, and choosing a folder, an app or a browser for it.

use std::path::Path;

use crew::keep::{self, Kept, Kind, Unreadable};
use crew::pc::Pc;
use crew::system::Pm;
use crew::text::reason;
use crew::{apps, browsers, schedule, tr};
use egui::{Id, Key, Modifiers, Role, Ui, WidgetInfo};

use super::{Page, around, nothing_fits, sections};
use crate::bridge::Bridge;
use crate::kit::{self, button};
use crate::look::worn;
use crate::picker::{Wanted, plain};
use crate::prompt::Ask;
use crate::search;
use crate::sheet::Sheet;
use crate::table::{Cell, Column, Table};

fn word_of(kind: Kind) -> String {
    match kind {
        Kind::Folder => tr!("FOLDER"),
        Kind::App => tr!("APP"),
        Kind::Browser => tr!("BROWSER"),
    }
}

/// An entry as it stands in the list.
struct Line {
    kind: Kind,
    id: String,
    name: String,
    note: String,
}

/// What was read from the disk.
struct Seen {
    lines: Result<Vec<Line>, Unreadable>,
    /// The scheduled admin steps follow an older list.
    old: bool,
}

/// Something that can be put on the list.
pub enum Found {
    App(apps::App),
    Browser(browsers::Browser),
}
impl Found {
    fn words(&self) -> String {
        let (name, more) = match self {
            Found::App(a) if a.key.is_empty() => (&a.name, a.id.clone()),
            Found::App(a) => (&a.name, format!("{}, {}", a.kind.word(), a.key)),
            Found::Browser(b) => (&b.name, String::new()),
        };
        if more.is_empty() { plain(name) } else { format!("{} ({})", plain(name), plain(&more)) }
    }
    fn entry(&self, pc: &Pc, pm: Pm) -> Kept {
        match self {
            Found::App(a) => keep::app(pc, a, pm),
            Found::Browser(b) => keep::browser(pc, b, pm),
        }
    }
}

pub struct Keep {
    seen: Option<Seen>,
    text: String,
    /// It is looking for something, and the buttons wait.
    busy: bool,
    /// How often the list was read. Only the last answer counts.
    asked: usize,
}

fn tilde(pc: &Pc, path: &Path) -> String {
    plain(&path.strip_prefix(&pc.home).map_or_else(|_| path.display().to_string(), |rest| format!("~/{}", rest.display())))
}

/// What is known about an entry, below its name.
fn note(pc: &Pc, entry: &Kept) -> String {
    if entry.kind == Kind::Folder {
        let there = Path::new(&entry.id).is_dir() || entry.paths.iter().any(|p| p.is_dir());
        return if there { String::new() } else { tr!("It isn't there right now. It is safe again as soon as it is back.") };
    }
    let packages = entry.packages.iter().map(|p| tr!("package {p}", p = p));
    let all: Vec<String> = packages.chain(entry.paths.iter().map(|p| tilde(pc, p))).collect();
    let mut missing = vec![];
    if entry.packages.is_empty() && !entry.paths.iter().any(|p| p.to_string_lossy().contains("/.var/app/")) {
        missing.push(tr!("No package was found that it belongs to, so a cleanup of packages could still remove the program."));
    }
    if entry.kind == Kind::App && entry.paths.is_empty() {
        missing.push(tr!("No folder of it was found. If you know where it keeps your data, add that folder too."));
    }
    [all.join(", "), missing.join(" ")].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(". ")
}

fn look(pc: &Pc) -> Seen {
    let line = |k: Kept| Line { kind: k.kind, note: note(pc, &k), name: plain(&k.name), id: k.id };
    Seen { lines: keep::load(pc).map(|all| all.into_iter().map(line).collect()), old: schedule::old_keep(pc) }
}

impl Keep {
    pub fn new(_bridge: &Bridge) -> Keep {
        Keep { seen: None, text: tr!("Looking…"), busy: false, asked: 0 }
    }

    /// Reads the list again. said: what has just happened.
    fn refresh(&mut self, bridge: &mut Bridge, said: String) {
        self.asked += 1;
        let number = self.asked;
        bridge.aside(
            |work| look(&work.pc),
            move |app, result| {
                let page = &mut app.pages.keep;
                match result {
                    Ok(seen) if page.asked == number => page.show_list(seen, said),
                    Err(error) => page.text = error,
                    _ => {}
                }
            },
        );
    }

    fn show_list(&mut self, seen: Seen, said: String) {
        self.text = match &seen.lines {
            Err(Unreadable) => {
                tr!("The list is damaged, so this app deletes nothing at all right now. Start a new list to go on. The old file is kept next to it.")
            }
            Ok(lines) => {
                let more = match () {
                    () if seen.old => tr!(
                        "The scheduled admin steps still use the list as it was when you saved the schedule. Open \"Schedule\" and press \"Save schedule…\" again."
                    ),
                    () if lines.is_empty() && said.is_empty() => tr!("Nothing is on the list yet."),
                    () => String::new(),
                };
                [said, more].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ")
            }
        };
        self.seen = Some(seen);
    }

    /// how: turns the old list into the new one. That happens right here, so that nothing is lost when two changes follow each other.
    fn change(&mut self, bridge: &mut Bridge, how: impl FnOnce(&mut Vec<Kept>), said: String) {
        let said = match keep::load(&bridge.pc) {
            Err(Unreadable) => String::new(),
            Ok(mut kept) => {
                how(&mut kept);
                match keep::save(&bridge.pc, &kept) {
                    Ok(()) => said,
                    Err(e) => tr!("The list couldn't be saved: {strerror}.", strerror = reason(&e)),
                }
            }
        };
        self.changed(bridge, said);
    }

    fn changed(&mut self, bridge: &mut Bridge, said: String) {
        self.refresh(bridge, said);
        bridge.later(|app| app.pages.privacy.list_changed());
    }

    fn add(&mut self, bridge: &mut Bridge, entry: Kept) {
        if keep::load(&bridge.pc).is_ok_and(|kept| kept.len() >= keep::MOST) {
            let full = tr!("The list is full: it holds {most} entries. A folder can stand for everything in it.", most = keep::MOST);
            return self.refresh(bridge, full);
        }
        let said = tr!("{name} is on the list.", name = plain(&entry.name));
        let with_it = |kept: &mut Vec<Kept>| {
            kept.retain(|k| (k.kind, &k.id) != (entry.kind, &entry.id));
            kept.push(entry);
        };
        self.change(bridge, with_it, said);
    }

    fn remove(&mut self, bridge: &mut Bridge, (kind, id, name): (Kind, String, String)) {
        self.change(bridge, |kept| kept.retain(|k| (k.kind, &k.id) != (kind, &id)), tr!("{name} is off the list.", name));
    }

    fn start_over(&self, bridge: &mut Bridge) {
        let ask = Ask::new(tr!("Start a new, empty list?")).warn(tr!("Until you add your folders, apps and browsers again, they are not protected."));
        bridge.ask(ask, |app, yes| {
            if yes {
                let failed = |e| tr!("The old list couldn't be moved away: {strerror}.", strerror = reason(&e));
                let said = keep::start_over(&app.bridge.pc).err().map(failed).unwrap_or_default();
                app.pages.keep.changed(&mut app.bridge, said);
            }
        });
    }

    fn add_folder(&self, bridge: &mut Bridge) {
        let home = bridge.pc.home.clone();
        bridge.pick(&tr!("Choose a folder that always stays"), Wanted::Folder, &home, |app, path| {
            app.pages.keep.add(&mut app.bridge, keep::folder(&path));
        });
    }

    /// Lists what there is, away from the window, and lets the user choose.
    fn choose(&mut self, bridge: &mut Bridge, title: String, find: fn(&Pc) -> Vec<Found>) {
        self.wait();
        bridge.aside(
            move |work| find(&work.pc).into_iter().map(|f| (f.words(), f)).collect::<Vec<_>>(),
            move |app, result| {
                let page = &mut app.pages.keep;
                page.busy = false;
                match result {
                    Err(error) => page.refresh(&mut app.bridge, tr!("The list couldn't be made: {error}", error)),
                    Ok(rows) if rows.is_empty() => page.refresh(&mut app.bridge, tr!("Nothing was found.")),
                    Ok(rows) => app.bridge.show_sheet(Choose::new(title, rows)),
                }
            },
        );
    }

    /// Finds out which files belong to the choice, and puts it on the list.
    fn take(&mut self, bridge: &mut Bridge, found: Found) {
        self.wait();
        bridge.aside(
            move |work| found.entry(&work.pc, work.system.pm),
            |app, result| {
                let page = &mut app.pages.keep;
                page.busy = false;
                match result {
                    Ok(entry) => page.add(&mut app.bridge, entry),
                    Err(error) => page.refresh(&mut app.bridge, error),
                }
            },
        );
    }

    fn wait(&mut self) {
        self.asked += 1; // an answer that is still on its way would say something else
        self.busy = true;
        self.text = tr!("Looking…");
    }
}

fn all_apps(pc: &Pc) -> Vec<Found> {
    apps::installed(pc).into_iter().map(Found::App).collect()
}

fn all_browsers(pc: &Pc) -> Vec<Found> {
    let mut all = browsers::find_all(pc);
    all.sort_by_key(|b| b.name.to_lowercase());
    all.into_iter().map(Found::Browser).collect()
}

fn good_to_know(ui: &mut Ui) {
    ui.add_space(worn(ui).px(10.0));
    kit::title(ui, tr!("Good to know"));
    for note in [
        tr!("Folders: nothing in them is deleted, also not a part of a file."),
        tr!("Browsers: they disappear from the Privacy page, and nothing else deletes their files."),
        tr!(
            "Apps: their settings and data in your home folder stay, and no cleanup removes their packages. If one would be taken along, that step does nothing."
        ),
        tr!(
            "System updates still bring new versions of these apps, and can replace a package with its successor. Only this app follows the list: other programs, and you yourself, can still delete these files."
        ),
        tr!("Restore points are not affected. You delete those by hand."),
    ] {
        kit::dim(ui, note);
    }
}

/// True when it should go off the list.
fn row(ui: &mut Ui, line: &Line, usable: bool) -> bool {
    let look = worn(ui);
    let mut off = false;
    ui.add_space(look.px(3.0));
    kit::two_ends(
        ui,
        "kept",
        look.px(260.0),
        |ui| {
            ui.horizontal_top(|ui| {
                kit::tag(ui, &word_of(line.kind), &[Kind::Folder, Kind::App, Kind::Browser].map(word_of));
                ui.vertical(|ui| {
                    ui.add_space(2.0);
                    kit::title(ui, &line.name);
                    if !line.note.is_empty() {
                        kit::dim(ui, &line.note);
                    }
                });
            });
        },
        |ui| {
            let name = tr!("Take off the list: {name}", name = line.name);
            let response = ui.add_enabled_ui(usable, |ui| button(&tr!("Take off the list")).small().name(&name).show(ui)).inner;
            off = response.on_hover_text(tr!("Takes it off this list. Nothing else happens to it")).clicked();
        },
    );
    ui.add_space(look.px(3.0));
    off
}

impl Page for Keep {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let look = worn(ui);
        let whole = !self.busy && self.seen.as_ref().is_some_and(|s| s.lines.is_ok());
        let words = [tr!("Add a folder…"), tr!("Add an app…"), tr!("Add a browser…")];
        let (mut pressed, mut off, mut new) = (None, None, false);
        let (seen, text, busy) = (&self.seen, &self.text, self.busy);
        let top = |ui: &mut Ui| {
            ui.add_enabled_ui(whole, |ui| {
                kit::flow(ui, |ui| {
                    for (n, words) in words.iter().enumerate() {
                        if button(words).show(ui).clicked() {
                            pressed = Some(n);
                        }
                    }
                });
            });
            kit::dim(ui, tr!("What is on this list always stays, whatever you tick, also in scheduled runs."));
            if !text.is_empty() {
                kit::text(ui, text);
            }
        };
        sections(ui, "never touch", top, None, |ui| {
            match seen.as_ref().map(|s| &s.lines) {
                None => {}
                Some(Err(Unreadable)) => new = button(&tr!("Start a new list…")).show(ui).clicked(),
                // the list is another one each time
                Some(Ok(lines)) => search::quiet(ui, |ui| {
                    for (n, line) in lines.iter().enumerate() {
                        if ui.push_id(n, |ui| row(ui, line, !busy)).inner {
                            off = Some((line.kind, line.id.clone(), line.name.clone()));
                        }
                    }
                }),
            }
            ui.add_space(look.px(4.0));
            good_to_know(ui);
        });
        match pressed {
            Some(0) => self.add_folder(bridge),
            Some(1) => self.choose(bridge, tr!("Add an app"), all_apps),
            Some(_) => self.choose(bridge, tr!("Add a browser"), all_browsers),
            None => {}
        }
        if let Some(off) = off {
            self.remove(bridge, off);
        }
        if new {
            self.start_over(bridge);
        }
    }

    fn opened(&mut self, bridge: &mut Bridge) {
        if !self.busy {
            self.refresh(bridge, String::new());
        }
    }
}

/// A list to pick one from, with a line that shortens it.
struct Choose {
    title: String,
    rows: Vec<(String, Option<Found>)>,
    typed: String,
    /// Those that fit what was typed.
    fits: Vec<usize>,
    chosen: Option<usize>,
    reveal: bool,
    fresh: bool,
}

impl Choose {
    fn new(title: String, rows: Vec<(String, Found)>) -> Choose {
        let rows: Vec<_> = rows.into_iter().map(|(words, found)| (words, Some(found))).collect();
        Choose { title, fits: (0..rows.len()).collect(), rows, typed: String::new(), chosen: Some(0), reveal: false, fresh: true }
    }

    /// The one that was chosen stays chosen if it is still there.
    fn shorten(&mut self) {
        let typed = self.typed.to_lowercase();
        let before = self.chosen.and_then(|n| self.fits.get(n)).copied();
        self.fits = (0..self.rows.len()).filter(|n| search::fits(&self.rows[*n].0.to_lowercase(), &typed)).collect();
        let same = before.and_then(|b| self.fits.iter().position(|n| *n == b));
        self.chosen = same.or((!self.fits.is_empty()).then_some(0));
        self.reveal = true;
    }

    fn line(&mut self, ui: &mut Ui) -> bool {
        let id = Id::unique("what shortens the list");
        let hint = tr!("Find in the list");
        let mut enter = false;
        if ui.memory(|m| m.has_focus(id)) {
            let pressed = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
            let step = isize::from(pressed(Key::ArrowDown)) - isize::from(pressed(Key::ArrowUp));
            enter = pressed(Key::Enter);
            if let Some(at) = self.chosen.filter(|_| step != 0) {
                self.chosen = Some(at.saturating_add_signed(step).min(self.fits.len().saturating_sub(1)));
                self.reveal = true;
            }
        }
        let field = kit::entry(ui, id, &mut self.typed, &hint, f32::INFINITY);
        field.widget_info(|| {
            let mut info = WidgetInfo::labeled(Role::SearchInput, ui.is_enabled(), &hint);
            info.current_text_value = Some(self.typed.clone());
            info
        });
        if std::mem::take(&mut self.fresh) {
            field.request_focus();
        }
        if field.changed() {
            self.shorten();
        }
        enter
    }
}

impl Sheet for Choose {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) -> bool {
        let (mut enter, mut add, mut twice, mut close) = (false, false, false, false);
        let this = std::cell::RefCell::new(self);
        around(
            ui,
            "choose",
            |ui| enter = this.borrow_mut().line(ui),
            Some(&mut |ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                    add = ui.add_enabled_ui(this.borrow().chosen.is_some(), |ui| button(&tr!("Add")).main().show(ui)).inner.clicked();
                    close = button(&tr!("Cancel")).show(ui).clicked();
                });
            }),
            |ui| {
                let list = &mut *this.borrow_mut();
                let name = tr!("Name");
                let columns = [Column::rest(&name, 180.0)];
                let none = nothing_fits();
                let table = Table::new(&list.title, &columns, list.fits.len(), list.chosen).reveal(std::mem::take(&mut list.reveal)).none(&none);
                let touched = table.show(ui, |n, _| Cell::new(&list.rows[list.fits[n]].0));
                list.chosen = touched.chosen.or(list.chosen);
                twice = touched.entered.is_some();
            },
        );
        let list = this.into_inner();
        if close {
            list.cancelled(bridge);
            return true;
        }
        if !(enter || add || twice) {
            return false;
        }
        let found = list.chosen.and_then(|n| list.fits.get(n)).and_then(|n| list.rows[*n].1.take());
        let Some(found) = found else { return false };
        bridge.later(move |app| app.pages.keep.take(&mut app.bridge, found));
        true
    }

    fn cancelled(&mut self, bridge: &mut Bridge) {
        bridge.later(|app| app.pages.keep.refresh(&mut app.bridge, String::new()));
    }
}
