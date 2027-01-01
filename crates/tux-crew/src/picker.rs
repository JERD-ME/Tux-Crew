// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Choosing a file or a folder, inside the window. It only looks: nothing can be made, renamed or deleted here.

use std::ffi::OsString;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};

use crew::cleanup::user_place;
use crew::pc::Pc;
use crew::text::{human, is_printable, reason};
use crew::tr;
use egui::{Color32, Id, Key, Modifiers, Rect, Role, Shape, Ui, WidgetInfo, pos2, vec2};

use crate::app::App;
use crate::bridge::Bridge;
use crate::kit::{self, button};
use crate::look::worn;
use crate::pages::around;
use crate::prompt::Ask;
use crate::sheet::Sheet;
use crate::table::{Cell, Column, Table};

type Then = Box<dyn FnOnce(&mut App, PathBuf)>;

#[derive(Clone, Copy)]
pub enum Wanted {
    Folder,
    /// One that is there, with one of these endings.
    File(&'static [&'static str]),
    /// A new one. If it is there already, it is asked about first.
    Save,
    /// A new one. What is there already stays, so it takes another name.
    New,
    /// A new one, or one that is there and that something goes on with.
    Into,
}
impl Wanted {
    /// Its name is typed.
    fn is_named(self) -> bool {
        matches!(self, Wanted::Save | Wanted::New | Wanted::Into)
    }
}

/// For `pick_in`: how xdg-user-dir calls the folder, and its usual name.
pub const DOWNLOADS: (&str, &str) = ("DOWNLOAD", "Downloads");

struct Item {
    /// As it is on the disk. What is shown can differ, because a name can have anything in it.
    name: OsString,
    shown: String,
    folder: bool,
    size: u64,
}
impl Item {
    fn hidden(&self) -> bool {
        self.name.as_encoded_bytes().starts_with(b".")
    }
}

/// What came back from the disk, or from a question.
enum News {
    /// What is in a folder, and which one of it should be chosen.
    Listed(PathBuf, Vec<Item>, Option<OsString>),
    Failed(String),
    /// What a file that is to be saved would meet.
    Free(PathBuf),
    Taken(PathBuf),
    Replace(PathBuf),
    Keep,
}

struct Picker {
    title: String,
    wanted: Wanted,
    /// The folder that is shown.
    at: PathBuf,
    /// What stands in the line for it.
    typed: String,
    /// What the new file should be called.
    name: String,
    items: Vec<Item>,
    /// Those of them that are shown now.
    listed: Vec<usize>,
    hidden: bool,
    chosen: Option<usize>,
    note: String,
    /// The disk was asked so many times. Only the last answer counts.
    asked: usize,
    waiting: bool,
    /// The list, or the line for the name, takes the keyboard in the next frame.
    focus: bool,
    reveal: bool,
    say: Sender<(usize, News)>,
    hear: Receiver<(usize, News)>,
    then: Option<Then>,
}

impl Bridge {
    /// Shows it in the place of the page. start: a folder, or for `Save` the file as it would be called. `then` only hears a choice.
    pub fn pick(&mut self, title: &str, wanted: Wanted, start: &Path, then: impl FnOnce(&mut App, PathBuf) + 'static) {
        let from = start.to_path_buf();
        self.pick_from(title, wanted, start, move |_| from, then);
    }

    /// The same in a folder of the user, such as ("DOWNLOAD", "Downloads"). That one can be on a drive in the network that doesn't answer, so only the
    /// picker looks for it, next to the window.
    pub fn pick_in(&mut self, title: &str, wanted: Wanted, folder: (&'static str, &'static str), then: impl FnOnce(&mut App, PathBuf) + 'static) {
        let usual = self.pc.home.join(folder.1);
        self.pick_from(title, wanted, &usual, move |pc| user_place(pc, folder.0, folder.1), then);
    }

    /// find: runs next to the window, and says where the choice begins.
    fn pick_from(
        &mut self,
        title: &str,
        wanted: Wanted,
        start: &Path,
        find: impl FnOnce(&Pc) -> PathBuf + Send + 'static,
        then: impl FnOnce(&mut App, PathBuf) + 'static,
    ) {
        let (say, hear) = channel();
        let (folder, name) = match wanted {
            _ if wanted.is_named() => {
                (start.parent().unwrap_or(start), start.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
            }
            _ => (start, String::new()),
        };
        let mut picker = Picker {
            title: title.into(),
            wanted,
            at: folder.into(),
            typed: folder.to_string_lossy().into_owned(),
            name,
            items: vec![],
            listed: vec![],
            hidden: false,
            chosen: None,
            note: String::new(),
            asked: 0,
            waiting: false,
            focus: true,
            reveal: false,
            say,
            hear,
            then: Some(Box::new(then)),
        };
        // the folder that is suggested doesn't have to be there yet
        picker.ask_disk_with(self, move |pc, wanted| {
            let start = find(pc);
            let from = if wanted.is_named() { start.parent().unwrap_or(&start).to_path_buf() } else { start };
            let there = from.ancestors().find(|f| f.is_dir()).unwrap_or(&from).to_path_buf();
            listed(&there, None, wanted)
        });
        self.show_sheet(picker);
    }
}

/// What can be chosen in a folder, or on the way to it: folders first. A link counts as what it leads to.
fn listed(folder: &Path, choose: Option<OsString>, wanted: Wanted) -> News {
    let all = match std::fs::read_dir(folder) {
        Ok(all) => all,
        Err(e) => return News::Failed(format!("{}: {}", tr!("{folder} couldn't be read", folder = shown(folder)), reason(&e))),
    };
    let mut items: Vec<Item> = all
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let about = std::fs::metadata(entry.path()).ok()?;
            let name = entry.file_name();
            fits(&name, &about, wanted).then(|| Item { shown: plain(&name.to_string_lossy()), folder: about.is_dir(), size: about.len(), name })
        })
        .collect();
    items.sort_by_cached_key(|i| (!i.folder, i.shown.to_lowercase(), i.name.clone()));
    News::Listed(folder.into(), items, choose)
}

fn fits(name: &OsString, about: &Metadata, wanted: Wanted) -> bool {
    match wanted {
        _ if about.is_dir() => true,
        Wanted::Folder => false,
        Wanted::Save | Wanted::New | Wanted::Into => about.is_file(),
        Wanted::File(ends) => {
            let name = name.to_string_lossy().to_lowercase();
            about.is_file() && (ends.is_empty() || ends.iter().any(|e| name.ends_with(&format!(".{}", e.trim_start_matches('.').to_lowercase()))))
        }
    }
}

/// What is there under a name that somebody typed.
fn look_at(path: &Path, wanted: Wanted) -> News {
    match std::fs::metadata(path) {
        Ok(about) if about.is_dir() => listed(path, None, wanted),
        Ok(_) => listed(path.parent().unwrap_or(path), path.file_name().map(Into::into), wanted),
        Err(_) => News::Failed(tr!("There is nothing with this name: {name}", name = shown(path))),
    }
}

fn before_saving(path: PathBuf) -> News {
    let folder = path.parent().unwrap_or(&path);
    if path.is_dir() {
        listed(&path, None, Wanted::Save)
    } else if !folder.is_dir() {
        News::Failed(tr!("There is nothing with this name: {name}", name = shown(folder)))
    } else if path.symlink_metadata().is_ok() {
        News::Taken(path)
    } else {
        News::Free(path)
    }
}

fn shown(path: &Path) -> String {
    plain(&path.to_string_lossy())
}

/// A name as it can be shown. Spaces stay as they are, because two files can differ in nothing else.
pub fn plain(name: &str) -> String {
    name.chars().map(|c| if is_printable(c) { c } else { '?' }).collect()
}

impl Picker {
    /// Asks the disk, which can take its time, such as one in the network.
    fn ask_disk(&mut self, bridge: &mut Bridge, work: impl FnOnce(Wanted) -> News + Send + 'static) {
        self.ask_disk_with(bridge, move |_, wanted| work(wanted));
    }

    fn ask_disk_with(&mut self, bridge: &mut Bridge, work: impl FnOnce(&Pc, Wanted) -> News + Send + 'static) {
        self.asked += 1;
        self.waiting = true;
        let (say, number, wanted) = (self.say.clone(), self.asked, self.wanted);
        bridge.aside(
            move |w| work(&w.pc, wanted),
            move |_, news| {
                let _ = say.send((number, news.unwrap_or_else(News::Failed))); // nobody hears it when the page is closed already
            },
        );
    }

    fn go(&mut self, bridge: &mut Bridge, to: PathBuf, choose: Option<OsString>) {
        self.ask_disk(bridge, move |wanted| listed(&to, choose, wanted));
    }

    fn up(&mut self, bridge: &mut Bridge) {
        if let Some(above) = self.at.parent().map(Path::to_path_buf) {
            let from = self.at.file_name().map(Into::into);
            self.go(bridge, above, from);
        }
    }

    /// What somebody typed as the folder.
    fn go_to_typed(&mut self, bridge: &mut Bridge) {
        let (typed, at, home) = (self.typed.clone(), self.at.clone(), bridge.pc.home.clone());
        self.ask_disk(bridge, move |wanted| {
            // a name can end with a space, but mostly it was pasted with one
            let typed = Some(typed.as_str()).filter(|typed| at.join(typed).exists()).unwrap_or(typed.trim());
            let path = match typed.strip_prefix('~') {
                Some(rest) if rest.is_empty() || rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
                _ if typed == at.to_string_lossy() => at, // letters that can't be shown would be lost
                _ => at.join(typed),
            };
            look_at(&path, wanted)
        });
    }

    /// Those that are shown now. What was chosen stays chosen.
    fn sort_out(&mut self) {
        let chosen = self.chosen_item().map(|i| i.name.clone());
        self.listed = (0..self.items.len()).filter(|n| self.hidden || !self.items[*n].hidden()).collect();
        self.choose(chosen);
    }

    fn choose(&mut self, name: Option<OsString>) {
        self.chosen = name.and_then(|name| self.listed.iter().position(|n| self.items[*n].name == name));
        self.reveal = self.chosen.is_some();
    }

    fn chosen_item(&self) -> Option<&Item> {
        self.items.get(*self.listed.get(self.chosen?)?)
    }

    /// What the button would choose.
    fn target(&self) -> Option<PathBuf> {
        match self.wanted {
            Wanted::Folder => Some(self.chosen_item().map_or_else(|| self.at.clone(), |i| self.at.join(&i.name))),
            Wanted::File(_) => self.chosen_item().map(|i| self.at.join(&i.name)),
            Wanted::Save | Wanted::New | Wanted::Into => {
                let name = self.name.trim();
                // a name from the list can have letters that can't be shown
                let same = self.chosen_item().filter(|i| i.name.to_string_lossy() == name);
                (!name.is_empty()).then(|| same.map_or_else(|| self.at.join(name), |i| self.at.join(&i.name)))
            }
        }
    }

    /// The button, or Enter. True when that was the choice.
    fn take(&mut self, bridge: &mut Bridge, target: PathBuf) -> bool {
        match self.wanted {
            Wanted::File(_) if self.chosen_item().is_some_and(|i| i.folder) => self.go(bridge, target, None),
            Wanted::Save => self.ask_disk(bridge, move |_| before_saving(target)),
            Wanted::Into => self.ask_disk(bridge, move |_| match before_saving(target) {
                News::Taken(path) => News::Free(path),
                other => other,
            }),
            Wanted::New => self.ask_disk(bridge, move |_| match before_saving(target) {
                News::Taken(path) => News::Failed(tr!("There is something of that name already: {path}. Take another name.", path = shown(&path))),
                other => other,
            }),
            _ => return self.done(bridge, target),
        }
        false
    }

    fn done(&mut self, bridge: &mut Bridge, target: PathBuf) -> bool {
        if let Some(then) = self.then.take() {
            bridge.later(move |app| then(app, target));
        }
        true
    }

    /// True when it is the choice.
    fn heard(&mut self, bridge: &mut Bridge, news: News) -> bool {
        self.note.clear();
        match news {
            News::Listed(at, items, choose) => {
                self.hidden |= choose.as_ref().is_some_and(|c| c.as_encoded_bytes().starts_with(b"."));
                self.typed = at.to_string_lossy().into_owned();
                (self.at, self.items, self.chosen) = (at, items, None);
                self.sort_out();
                self.choose(choose);
                self.name_from_list();
            }
            News::Failed(why) => self.note = why,
            News::Free(target) | News::Replace(target) => return self.done(bridge, target),
            News::Taken(target) => {
                self.asked += 1;
                self.waiting = true;
                let (say, number) = (self.say.clone(), self.asked);
                let about = tr!("There is a file with this name already: {path}", path = shown(&target));
                bridge.ask(Ask::new(tr!("Replace it?")).warn(about), move |app, yes| {
                    let _ = say.send((number, if yes { News::Replace(target) } else { News::Keep }));
                    app.bridge.hand.ctx().request_repaint();
                });
            }
            News::Keep => {}
        }
        false
    }

    /// A file that is chosen while one is to be saved gives it its name.
    fn name_from_list(&mut self) {
        if let Some(item) = self.chosen_item().filter(|i| !i.folder && self.wanted.is_named()) {
            self.name = item.name.to_string_lossy().into_owned();
        }
    }

    fn top(&mut self, ui: &mut Ui, bridge: &mut Bridge, line: Id) {
        let look = worn(ui);
        kit::flow(ui, |ui| {
            if ui.add_enabled_ui(self.at.parent().is_some(), |ui| button(&tr!("Up")).show(ui)).inner.clicked() {
                self.up(bridge);
            }
            if button(&tr!("Home")).show(ui).clicked() {
                self.go(bridge, bridge.pc.home.clone(), None);
            }
            let beside = ui.available_size_before_wrap().x;
            let wide = if beside > look.px(260.0) { beside } else { ui.max_rect().width() };
            let name = tr!("Folder:");
            let field = kit::entry(ui, line, &mut self.typed, &name, wide);
            said(ui, &field, name.trim_end_matches(':'), &self.typed);
            if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                self.focus = true;
                self.go_to_typed(bridge);
            }
        });
    }

    /// True when it wants to close.
    fn low(&mut self, ui: &mut Ui, bridge: &mut Bridge, line: Id) -> bool {
        let look = worn(ui);
        let mut enter = false;
        if self.wanted.is_named() {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.add_space(look.px(3.0));
                    kit::text(ui, tr!("Name"));
                });
                let field = kit::entry(ui, line, &mut self.name, "", ui.available_width());
                said(ui, &field, &tr!("Name"), &self.name);
                enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if std::mem::take(&mut self.focus) {
                    field.request_focus();
                }
            });
        } else if let Some(target) = self.target() {
            kit::dim(ui, shown(&target)); // so that it is clear whether the folder in the list or the one around it is meant
        }
        if !self.note.is_empty() {
            kit::text(ui, &self.note);
        }
        let target = self.target().filter(|_| !self.waiting);
        let words = match self.wanted {
            Wanted::Folder => tr!("Choose"),
            Wanted::File(_) => tr!("Open"),
            Wanted::Save | Wanted::New => tr!("Save"),
            Wanted::Into => tr!("Choose"),
        };
        let (mut hidden, mut close) = (self.hidden, false);
        kit::two_ends(
            ui,
            "picker",
            look.px(200.0),
            |ui| drop(kit::tick(ui, &mut hidden, &tr!("Show hidden ones"))),
            |ui| {
                enter |= ui.add_enabled_ui(target.is_some(), |ui| button(&words).main().show(ui)).inner.clicked();
                close = button(&tr!("Cancel")).show(ui).clicked();
            },
        );
        if hidden != self.hidden {
            self.hidden = hidden;
            self.sort_out();
        }
        match target {
            // a folder that was typed, but not opened: first it has to be seen
            Some(_) if enter && self.typed != self.at.to_string_lossy() => {
                self.go_to_typed(bridge);
                close
            }
            Some(target) if enter => self.take(bridge, target),
            _ => close,
        }
    }

    /// True when it wants to close.
    fn list(&mut self, ui: &mut Ui, bridge: &mut Bridge) -> bool {
        let (name, size) = (tr!("Name"), tr!("Size"));
        let mut columns = vec![Column::rest(&name, 180.0)];
        if !matches!(self.wanted, Wanted::Folder) {
            columns.push(Column::new(&size, 90.0).right());
        }
        let room = ui.available_rect_before_wrap();
        let (focus, reveal) = (std::mem::take(&mut self.focus), std::mem::take(&mut self.reveal));
        let table = Table::new(&self.title, &columns, self.listed.len(), self.chosen).take_keys(focus).reveal(reveal);
        let touched = table.show(ui, |n, at| {
            let item = &self.items[self.listed[n]];
            match (at, item.folder) {
                (0, true) => Cell::new(format!("{}/", item.shown)).sign(16.0, folder_sign),
                (0, false) => Cell::new(&item.shown).sign(16.0, |_, _, _| {}),
                (_, true) => Cell::default(),
                _ => Cell::new(human(item.size)).dim(),
            }
        });
        if self.listed.is_empty() {
            let words = if self.waiting { tr!("Looking…") } else { tr!("There is nothing to choose in this folder.") };
            ui.put(room, egui::Label::new(egui::RichText::new(words).color(worn(ui).shades.dim)));
        }
        if touched.chosen.is_some() {
            self.chosen = touched.chosen;
            self.note.clear();
            self.name_from_list();
        }
        let Some(item) = touched.entered.and_then(|n| self.items.get(*self.listed.get(n)?)) else { return false };
        let target = self.at.join(&item.name);
        if item.folder {
            self.go(bridge, target, None);
            return false;
        }
        !self.waiting && self.take(bridge, target)
    }
}

/// What a screen reader says about a line to write in.
fn said(ui: &Ui, field: &egui::Response, name: &str, text: &str) {
    field.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::TextInput, ui.is_enabled(), name);
        info.current_text_value = Some(text.into());
        info
    });
}

fn folder_sign(ui: &Ui, place: Rect, shade: Color32) {
    let size = vec2(place.width(), (place.width() * 0.75).round());
    let all = Rect::from_center_size(place.center(), size);
    let flap = Rect::from_min_max(all.min, pos2(all.left() + (size.x * 0.45).round(), all.top() + (size.y * 0.3).round()));
    let body = Rect::from_min_max(pos2(all.left(), all.top() + (size.y * 0.2).round()), all.max);
    ui.painter().extend([flap, body].map(|r| Shape::rect_filled(r, 0.0, shade)));
}

impl Sheet for Picker {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) -> bool {
        while let Ok((number, news)) = self.hear.try_recv() {
            if number == self.asked {
                self.waiting = false;
                if self.heard(bridge, news) {
                    return true;
                }
            }
        }
        let (line, name) = (Id::unique("the folder that is shown"), Id::unique("the name of the new file"));
        let writing = ui.memory(|m| m.focused()).is_some_and(|f| f == line || f == name);
        if !writing && ui.is_enabled() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Backspace)) {
            self.up(bridge);
        }
        let this = std::cell::RefCell::new((self, bridge));
        let (mut low, mut entered) = (false, false);
        around(
            ui,
            "picker",
            |ui| {
                let (picker, bridge) = &mut *this.borrow_mut();
                picker.top(ui, bridge, line);
            },
            Some(&mut |ui| {
                let (picker, bridge) = &mut *this.borrow_mut();
                low = picker.low(ui, bridge, name);
            }),
            |ui| {
                let (picker, bridge) = &mut *this.borrow_mut();
                entered = picker.list(ui, bridge);
            },
        );
        low || entered
    }
}
