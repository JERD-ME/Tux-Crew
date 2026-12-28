// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Restore points, a view of the page "Fix something": the list, and a look into one to copy single files out of it.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};

use crew::history::{self, Kind, Run};
use crew::pc::Pc;
use crew::restore::{self, Entry, Now, Point};
use crew::settings::Settings;
use crew::text::{human, is_printable, reason};
use crew::{backups, schedule, tr};
use egui::{Align, Key, Layout, Modifiers, Ui};

use super::rollback::{self, Rollback};
use super::{Page, around, rescan, sections};
use crate::app::App;
use crate::bridge::{Bridge, Work};
use crate::kit::{self, button};
use crate::look::worn;
use crate::picker::{Wanted, plain};
use crate::prompt::Ask;
use crate::run::{self, Question};
use crate::search;
use crate::sheet::Sheet;
use crate::table::{Cell, Column, Table};

/// The folder that is shown first.
const FIRST: &str = "/etc";

fn save_again() -> String {
    tr!("Save the schedule again on the Schedule page, so that the scheduled runs follow.")
}

/// What stands in the way, and what isn't in a restore point here.
struct Seen {
    /// Another tool that takes snapshots of the system.
    other: Option<String>,
    swap: Option<PathBuf>,
    apart: Vec<PathBuf>,
    /// The scheduled runs were saved before there were restore points.
    old_schedule: bool,
}

pub struct Points {
    found: Vec<Point>,
    /// What deleting each one would free, by its name.
    sizes: HashMap<String, u64>,
    seen: Option<Seen>,
    looking: bool,
    /// What the last action answered.
    said: String,
    about_backup: String,
    rollback: Rollback,
}

enum Press {
    Rescan,
    Make,
    Measure,
    Turn(bool),
    Inside(Point),
    Delete(Point),
    BackTo(Point),
    Two(rollback::Press),
}

/// Is there anything to show? None: this system can't have restore points.
fn page(app: &mut App) -> Option<&mut Points> {
    app.pages.points.as_mut()
}

/// Shows what an action answered. fresh: it changed something.
pub fn tell(app: &mut App, text: String, fresh: bool) {
    let found = restore::points(&app.bridge.pc);
    let rollback = Rollback::look(&app.bridge.pc);
    if let Some(page) = page(app) {
        (page.said, page.found, page.rollback) = (text, found, rollback);
        if fresh {
            page.sizes.clear(); // each one can change what the others hold alone
        }
    }
}

fn act(bridge: &mut Bridge, question: Question, note: impl FnOnce(&Pc, &Result<String, String>) + Send + 'static) {
    let digest = |pc: &Pc, said: Result<Vec<String>, String>| {
        let said = said.map(|lines| lines.join(" "));
        note(pc, &said);
        said
    };
    run::ask_admin(bridge, question.changes(), digest, |app, said| {
        let fresh = said.is_ok();
        tell(app, said.unwrap_or_else(|why| why), fresh);
    });
}

impl Points {
    /// None: there are none, and this system can't have any.
    pub fn new(bridge: &Bridge) -> Option<Points> {
        let found = restore::points(&bridge.pc);
        (!found.is_empty() || restore::works(&bridge.pc, &bridge.system)).then(|| Points {
            found,
            sizes: HashMap::new(),
            seen: None,
            looking: false,
            said: String::new(),
            about_backup: restore::about_backup(&bridge.pc),
            rollback: Rollback::look(&bridge.pc),
        })
    }

    /// Asking the other tools can take a moment.
    fn look(&mut self, bridge: &mut Bridge) {
        self.said.clear();
        self.sizes.clear();
        self.found = restore::points(&bridge.pc);
        self.rollback = Rollback::look(&bridge.pc);
        if std::mem::replace(&mut self.looking, true) {
            return;
        }
        let look = |work: &Work| Seen {
            other: backups::snapshot_tool(&work.pc),
            swap: restore::swap_file(&work.pc),
            apart: restore::left_out(&work.pc),
            old_schedule: schedule::without_points(&work.pc, &work.system, &Settings::of(&work.pc)),
        };
        bridge.aside(look, |app, seen| {
            if let Some(page) = page(app) {
                page.looking = false;
                page.seen = seen.ok().or(page.seen.take());
            }
        });
    }

    /// The line above the list.
    fn words(&self, bridge: &Bridge) -> String {
        if !self.said.is_empty() {
            return self.said.clone();
        }
        let Some(seen) = &self.seen else { return if self.looking { tr!("Looking…") } else { String::new() } };
        match seen {
            Seen { other: Some(other), .. } => {
                tr!("{other} already takes snapshots of this system, so this app makes none of its own. Use {other} to get files back.", other)
            }
            Seen { swap: Some(swap), .. } => tr!(
                "No new ones can be made: the swap file {swap} is in the system part of the disk, and btrfs makes no snapshot of that. A swap file in a btrfs subvolume of its own is not in the way.",
                swap = plain(&swap.to_string_lossy())
            ),
            Seen { old_schedule: true, .. } if restore::turned_on(&bridge.settings) => {
                tr!("The scheduled runs make none yet, because the schedule was saved before. {again}", again = save_again())
            }
            _ if self.found.is_empty() => tr!("There is no restore point yet."),
            _ => String::new(),
        }
    }

    fn pressed(&mut self, bridge: &mut Bridge, what: Press) {
        match what {
            Press::Rescan => self.look(bridge),
            Press::Make => act(bridge, Question::new("restore-point hand", tr!("Making a restore point")), |_, _| {}),
            Press::Measure => self.measure(bridge),
            Press::Turn(on) => {
                restore::turn(&bridge.settings, on);
                let scheduled = schedule::root_plan(&bridge.pc).often.keys().any(|step| restore::CHANGING.contains(&step.as_str()));
                self.said = if scheduled { save_again() } else { String::new() };
            }
            Press::Inside(point) => look_inside(bridge, point),
            Press::Delete(point) => self.delete(bridge, point),
            Press::BackTo(point) => rollback::back_to(bridge, &point, self.seen.as_ref().map(|s| s.apart.clone()).unwrap_or_default()),
            Press::Two(what) => self.rollback.pressed(bridge, what),
        }
    }

    fn delete(&self, bridge: &mut Bridge, point: Point) {
        let size = self.sizes.get(&point.id).copied();
        let ask = Ask::new(tr!("Delete the restore point of {when}?", when = point.when()))
            .part(tr!("The system stays as it is now. You just can't copy files out of this one any more."))
            .warn(tr!("This can't be undone."));
        let ask = if self.rollback.state == crew::goback::State::Plain {
            ask
        } else {
            ask.part(tr!("The other system has a copy of its own, which stays."))
        };
        bridge.ask(ask, move |app, yes| {
            if !yes {
                return;
            }
            let question = Question::new(format!("restore-delete {}", point.id), tr!("Deleting a restore point"));
            act(&mut app.bridge, question, move |pc, said| {
                let x = if said.is_ok() { tr!("done") } else { tr!("failed") };
                let headline = tr!("Delete the restore point of {when}: {x}.", when = point.when(), x);
                let mut run = Run::new(pc, Kind::Repair, headline, said.as_ref().unwrap_or_else(|why| why), "");
                (run.freed, run.failed) = (size.filter(|_| said.is_ok()), u64::from(said.is_err()));
                history::add(pc, &[run]);
            });
        });
    }

    fn measure(&self, bridge: &mut Bridge) {
        let question = Question::new("restore-sizes", tr!("Measuring the restore points"));
        run::ask_admin(
            bridge,
            question,
            |_, said| said,
            |app, said| {
                let text = match said {
                    Err(why) => why,
                    Ok(lines) => {
                        let one = |line: &String| line.split_once(' ').and_then(|(name, size)| Some((name.to_string(), size.parse().ok()?)));
                        let sizes: HashMap<String, u64> = lines.iter().filter_map(one).collect();
                        let missing = restore::points(&app.bridge.pc).iter().filter(|p| !sizes.contains_key(&p.id)).count();
                        let text = match missing {
                            0 => String::new(),
                            _ if sizes.is_empty() => tr!("The space couldn't be measured."),
                            _ => tr!("{missing} couldn't be measured within 5 minutes.", missing),
                        };
                        if let Some(page) = page(app) {
                            page.sizes = sizes;
                        }
                        text
                    }
                };
                tell(app, text, false);
            },
        );
    }

    /// Can the whole system go back from here? Not where another tool takes the snapshots.
    fn goes_back(&self) -> bool {
        self.rollback.offered() && self.seen.as_ref().is_some_and(|s| s.other.is_none())
    }

    fn row(&self, ui: &mut Ui, pc: &Pc, point: &Point, free: bool) -> Option<Press> {
        let look = worn(ui);
        let mut pressed = None;
        let made = if point.by_hand { tr!("Made by you") } else { tr!("Made before changes") };
        let size = self.sizes.get(&point.id).map(|size| tr!(", deleting it frees {size}", size = human(*size)));
        ui.add_space(look.px(3.0));
        kit::two_ends(
            ui,
            "point",
            look.px(if self.goes_back() { 390.0 } else { 260.0 }),
            |ui| {
                kit::flow(ui, |ui| {
                    kit::title(ui, point.when());
                    kit::text(ui, format!("{made}, {}{}", point.age(pc), size.unwrap_or_default()));
                });
            },
            |ui| {
                let name = |what: String| tr!("{what}: restore point of {when}", what, when = point.when());
                if button(&tr!("Delete…")).small().name(&name(tr!("Delete"))).show_if(ui, free).clicked() {
                    pressed = Some(Press::Delete(point.clone()));
                }
                if button(&tr!("Look inside…")).small().name(&name(tr!("Look inside"))).show_if(ui, free).clicked() {
                    pressed = Some(Press::Inside(point.clone()));
                }
                if self.goes_back() && button(&tr!("Go back to it…")).small().name(&name(tr!("Go back"))).show_if(ui, free).clicked() {
                    pressed = Some(Press::BackTo(point.clone()));
                }
            },
        );
        ui.add_space(look.px(3.0));
        pressed
    }

    fn good_to_know(&self, ui: &mut Ui) {
        ui.add_space(worn(ui).px(10.0));
        kit::title(ui, tr!("Good to know"));
        for note in [
            self.about_backup.clone(),
            tr!(
                "The newest {most} automatic ones are kept, and up to {most} that you make yourself. Automatic ones older than 30 days go when the next one is made.",
                most = restore::MOST
            ),
            tr!(
                "A new one takes next to no space. Later it holds on to every file in it that is replaced or deleted, so deleting old ones frees space."
            ),
            tr!("What two of them hold together becomes free only when both are deleted."),
            tr!("None is made while the system disk is nearly full."),
        ] {
            kit::dim(ui, note);
        }
        if let Some(note) = self.rollback.note().filter(|_| self.seen.as_ref().is_some_and(|s| s.other.is_none())) {
            kit::dim(ui, note);
        }
        if let Some(seen) = self.seen.as_ref().filter(|s| !s.apart.is_empty()) {
            let names: Vec<String> = seen.apart.iter().map(|p| plain(&p.to_string_lossy())).collect();
            kit::dim(ui, tr!("Not included, because they are kept apart from the system here: {names}.", names = names.join(", ")));
        }
    }
}

impl Page for Points {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let free = bridge.free() && !self.looking;
        let alone = self.seen.as_ref().is_none_or(|s| s.other.is_none());
        let can = alone && self.seen.as_ref().is_some_and(|s| s.swap.is_none());
        let (mut auto, words) = (restore::turned_on(&bridge.settings), self.words(bridge));
        let mut pressed = None;
        let mut picked = None;
        let top = |ui: &mut Ui| {
            if let Some(what) = self.rollback.show(ui, free) {
                pressed = Some(Press::Two(what));
            }
            kit::flow(ui, |ui| {
                if button(&rescan()).show_if(ui, free).clicked() {
                    pressed = Some(Press::Rescan);
                }
                if button(&tr!("Make one now")).show_if(ui, free && can).clicked() {
                    pressed = Some(Press::Make);
                }
                let about = tr!("Finds out how much space deleting each one would free. Can take some minutes.");
                if button(&tr!("Measure space")).show_if(ui, free && !self.found.is_empty()).on_hover_text(about).clicked() {
                    pressed = Some(Press::Measure);
                }
            });
            kit::dim(
                ui,
                tr!(
                    "A restore point is a picture of the system files as they were at that moment. When an update or a repair breaks something, you can copy single files back out of it."
                ),
            );
            let box_words = tr!("Make one before packages are updated, installed or removed, and before driver or boot repairs");
            if ui.add_enabled_ui(free && alone, |ui| kit::tick(ui, &mut auto, &box_words)).inner.changed() {
                pressed = Some(Press::Turn(auto));
            }
            if !words.is_empty() {
                kit::text(ui, words);
            }
        };
        sections(ui, "restore points", top, None, |ui| {
            search::quiet(ui, |ui| {
                for point in &self.found {
                    let one = ui.push_id(&point.id, |ui| self.row(ui, &bridge.pc, point, free)).inner;
                    picked = one.or(picked.take());
                }
            });
            self.good_to_know(ui);
        });
        if let Some(what) = pressed.or(picked) {
            self.pressed(bridge, what);
        }
    }

    fn opened(&mut self, bridge: &mut Bridge) {
        self.look(bridge);
    }

    /// A run can have made one.
    fn ran(&mut self, bridge: &mut Bridge) {
        let before: Vec<String> = self.found.iter().map(|point| point.id.clone()).collect();
        self.found = restore::points(&bridge.pc);
        if self.found.iter().map(|point| &point.id).ne(&before) {
            self.sizes.clear(); // each one can change what the others hold alone
        }
    }
}

// ---------- what is in a restore point ---------------------------------------------

/// What came back from the helper.
enum News {
    Listed(PathBuf, Vec<Entry>),
    Said(String),
}

/// One folder of a restore point at a time.
struct Files {
    point: Point,
    path: PathBuf,
    entries: Vec<Entry>,
    /// The folders that were seen, with their modes.
    modes: BTreeMap<PathBuf, u32>,
    chosen: Option<usize>,
    note: String,
    /// The list takes the keyboard in the next frame.
    focus: bool,
    say: Sender<News>,
    hear: Receiver<News>,
}

/// Shows it as soon as there is something to show.
fn look_inside(bridge: &mut Bridge, point: Point) {
    let id = point.id.clone();
    list(bridge, &id, FIRST.into(), move |app, news| match news {
        News::Listed(..) => {
            let (say, hear) = channel();
            let mut files = Files {
                point,
                path: FIRST.into(),
                entries: vec![],
                modes: BTreeMap::new(),
                chosen: None,
                note: String::new(),
                focus: true,
                say,
                hear,
            };
            files.take(news);
            app.bridge.show_sheet(files);
        }
        News::Said(why) => app.bridge.tell(why),
    });
}

fn list(bridge: &mut Bridge, id: &str, path: PathBuf, then: impl FnOnce(&mut App, News) + Send + 'static) {
    let question = Question::new(format!("restore-list {id} {}", restore::coded(&path)), tr!("Reading a restore point"));
    let digest = |_: &Pc, said: Result<Vec<String>, String>| {
        said.and_then(|lines| restore::listed(&lines).map_err(|restore::Nonsense| tr!("The list couldn't be understood.")))
    };
    run::ask_admin(bridge, question, digest, move |app, found| {
        then(app, found.map_or_else(News::Said, |entries| News::Listed(path, entries)));
    });
}

/// Compared with now, in words.
fn compared(entry: &Entry) -> String {
    match entry.now {
        _ if !(entry.folder || entry.file) => tr!("Not a normal file"),
        Now::Same => String::new(),
        Now::Changed => tr!("Changed since"),
        Now::Gone => tr!("Not there any more"),
    }
}

/// Writes a copy of the file to where the user wants it.
fn copy(bridge: &mut Bridge, id: &str, file: &Path, mode: u32, target: PathBuf, say: Sender<News>) {
    let question = Question::new(format!("restore-file {id} {}", restore::coded(file)), tr!("Copying a file out of the restore point"));
    let shown = plain(&target.to_string_lossy());
    let digest = move |_: &Pc, said: Result<Vec<String>, String>| {
        restore::save(&said?, &target, mode).map_err(|e| {
            let broken = e.kind() == std::io::ErrorKind::InvalidData;
            tr!("The copy couldn't be saved: {x}.", x = if broken { tr!("the file did not arrive whole") } else { reason(&e) })
        })
    };
    run::ask_admin(bridge, question, digest, move |_, done| {
        let closed =
            if mode & 0o004 != 0 { String::new() } else { tr!(" Only administrators could read the original. Your copy is only readable by you.") };
        let _ = say.send(News::Said(done.map_or_else(|why| why, |()| tr!("Saved as {target}.{closed}", target = shown, closed))));
    });
}

impl Files {
    fn take(&mut self, news: News) {
        match news {
            News::Said(text) => self.note = text,
            News::Listed(path, entries) => {
                let empty = tr!("This folder is empty in the restore point. A folder that is kept apart from the system is not included.");
                self.note = if entries.is_empty() { empty } else { String::new() };
                self.modes.extend(entries.iter().filter(|e| e.folder).map(|e| (path.join(&e.name), e.mode)));
                (self.path, self.entries, self.chosen, self.focus) = (path, entries, None, true);
            }
        }
    }

    fn go(&self, bridge: &mut Bridge, path: PathBuf) {
        let say = self.say.clone();
        list(bridge, &self.point.id, path, move |_, news| {
            let _ = say.send(news);
        });
    }

    /// The one that can be copied.
    fn file(&self) -> Option<&Entry> {
        self.chosen.and_then(|n| self.entries.get(n)).filter(|e| e.file)
    }

    fn save(&self, bridge: &mut Bridge) {
        let Some(entry) = self.file() else { return };
        let name: String = entry.name.to_string_lossy().chars().map(|c| if is_printable(c) { c } else { '_' }).collect();
        let (id, file, say) = (self.point.id.clone(), self.path.join(&entry.name), self.say.clone());
        let above: Vec<u32> = self.path.ancestors().filter_map(|folder| self.modes.get(folder).copied()).collect();
        let mode = if restore::seen_by_all(entry.mode, &above) { entry.mode } else { entry.mode & !0o004 };
        let start = bridge.pc.home.join(name);
        bridge.pick(&tr!("Save a copy"), Wanted::Save, &start, move |app, target| {
            copy(&mut app.bridge, &id, &file, mode, target, say);
        });
    }

    fn table(&mut self, ui: &mut Ui) -> Option<usize> {
        let shades = worn(ui).shades;
        let names = [tr!("Name"), tr!("Size"), tr!("Changed on"), tr!("Compared with now")];
        let columns =
            [Column::rest(&names[0], 180.0), Column::new(&names[1], 90.0).right(), Column::new(&names[2], 150.0), Column::new(&names[3], 170.0)];
        let what = tr!("Restore point of {when}", when = self.point.when());
        let table = Table::new(&what, &columns, self.entries.len(), self.chosen).take_keys(std::mem::take(&mut self.focus));
        let (entries, chosen) = (&self.entries, self.chosen);
        let touched = table.show(ui, |n, column| {
            let Some(e) = entries.get(n) else { return Cell::default() };
            let cell = match column {
                0 => Cell::new(plain(&e.name.to_string_lossy()) + if e.folder { "/" } else { "" }),
                1 => Cell::new(if e.folder { String::new() } else { human(e.size) }),
                2 => Cell::new(restore::moment(e.changed)),
                _ if e.now != Now::Same && chosen != Some(n) => Cell::new(compared(e)).shade(shades.hi),
                _ => Cell::new(compared(e)),
            };
            if e.folder || e.file || column == 3 { cell } else { cell.dim() }
        });
        self.chosen = touched.chosen.or(self.chosen);
        touched.entered
    }
}

impl Sheet for Files {
    fn title(&self) -> String {
        tr!("Restore point of {when}", when = self.point.when())
    }

    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) -> bool {
        while let Ok(news) = self.hear.try_recv() {
            self.take(news);
        }
        let free = bridge.free();
        if !free {
            ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)); // the answer would come to a page that is gone
        }
        let (mut up, mut entered, mut save, mut close) = (false, None, false, false);
        let this = RefCell::new(self);
        around(
            ui,
            "restore point",
            |ui| {
                let files = this.borrow();
                kit::dim(ui, tr!("Open a folder with a double click. Choose a file and save a copy of it. Nothing in the system is changed."));
                ui.horizontal_top(|ui| {
                    up = button(&tr!("Up")).show_if(ui, free && files.path.parent().is_some()).clicked();
                    ui.vertical(|ui| {
                        ui.add_space(worn(ui).px(3.0));
                        kit::title(ui, plain(&files.path.to_string_lossy()));
                    });
                });
            },
            Some(&mut |ui| {
                let files = this.borrow();
                if !files.note.is_empty() {
                    kit::text(ui, &files.note);
                }
                ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                    save = button(&tr!("Save a copy…")).main().show_if(ui, free && files.file().is_some()).clicked();
                    close = button(&tr!("Close")).show_if(ui, free).clicked();
                });
            }),
            |ui| entered = ui.add_enabled_ui(free, |ui| this.borrow_mut().table(ui)).inner,
        );
        let files = this.into_inner();
        if up && let Some(above) = files.path.parent() {
            files.go(bridge, above.into());
        }
        if let Some(folder) = entered.and_then(|n| files.entries.get(n)).filter(|e| e.folder) {
            files.go(bridge, files.path.join(&folder.name));
        }
        if save {
            files.save(bridge);
        }
        close
    }
}
