// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Duplicates: files with the same content. Nothing is ticked to begin with, one of each can't be ticked, and what is goes into the
//! Trash.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crew::cleanup::shown;
use crew::duplicates::{self, Chosen, Found, Now, Same};
use crew::pc::Pc;
use crew::text::{date, human};
use crew::{tr, trn};
use egui::Ui;

use super::{Page, sections};
use crate::bridge::{Bridge, Work};
use crate::kit::{self, button};
use crate::look::worn;
use crate::picker::Wanted;
use crate::run;

/// More than these aren't drawn. The largest come first.
const SHOWN: usize = 100;

/// A file that is there more than once, and which of its copies should go.
struct Row {
    same: Same,
    go: Vec<bool>,
}

impl Row {
    fn stay(&self) -> usize {
        self.go.iter().filter(|go| !**go).count()
    }

    fn chosen(&self) -> Chosen {
        let of = |wanted: bool| self.same.copies.iter().zip(&self.go).filter(|(_, go)| **go == wanted).map(|(copy, _)| copy.clone()).collect();
        Chosen { go: of(true), stay: of(false) }
    }
}

pub struct Duplicates {
    text: String,
    /// What there is to know about what was found.
    note: String,
    stop: Option<Arc<AtomicBool>>,
    now: Option<Now>,
    rows: Vec<Row>,
}

#[derive(Default)]
struct Pressed {
    home: bool,
    other: bool,
    stop: bool,
    tick: Option<Tick>,
    go: bool,
    open: Option<PathBuf>,
}

#[derive(Clone, Copy)]
enum Tick {
    Newer,
    Older,
    None,
}

impl Default for Duplicates {
    fn default() -> Self {
        Self::new()
    }
}

impl Duplicates {
    pub fn new() -> Duplicates {
        Duplicates { text: String::new(), note: String::new(), stop: None, now: None, rows: vec![] }
    }

    fn look(&mut self, bridge: &mut Bridge, start: PathBuf) {
        if self.stop.is_some() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        (self.stop, self.now, self.rows) = (Some(stop.clone()), None, vec![]);
        self.note.clear();
        let from = start.clone();
        let work = move |work: &Work| {
            let mut said: Option<Instant> = None;
            let mut tell = |now: Now| {
                if said.is_none_or(|at| at.elapsed() >= Duration::from_millis(200)) {
                    said = Some(Instant::now());
                    work.act(move |app| app.pages.duplicates.now = Some(now));
                }
            };
            // it follows the paths of the backups, and one can be on a server that doesn't answer
            match duplicates::why_not(&work.pc, &start) {
                Some(why) => Err(why),
                None => Ok(duplicates::look(&work.pc, &start, &mut tell, &|| stop.load(Ordering::SeqCst))),
            }
        };
        bridge.aside(work, move |app, result| app.pages.duplicates.looked(&app.bridge.pc, &from, result));
    }

    /// The inner error: why nothing is looked for there.
    fn looked(&mut self, pc: &Pc, start: &Path, result: Result<Result<Option<Found>, String>, String>) {
        (self.stop, self.now) = (None, None);
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                self.text = tr!("The list couldn't be read: {error}", error);
                return;
            }
        };
        let found = match result {
            Ok(Some(found)) => found,
            Ok(None) => {
                self.text = tr!("Stopped, so nothing is listed.");
                return;
            }
            Err(why) => {
                self.text = why;
                return;
            }
        };
        let (count, place) = (found.count, shown(pc, start));
        self.text = if found.all.is_empty() {
            tr!("No duplicates larger than 1 MB among {count:,} files in {place}.", count, place)
        } else {
            let spare = human(found.all.iter().map(Same::spare).sum::<u64>());
            tr!("{size} more than needed in {place}, among {count:,} files.", size = spare, place, count)
        };
        if found.all.len() > SHOWN {
            self.note = trn!("{n} more with less space isn't shown.", "{n} more with less space aren't shown.", found.all.len() - SHOWN);
        }
        if found.shares && !found.all.is_empty() {
            let more = tr!("On this kind of disk a copy can share its space with the first one, and then less becomes free.");
            self.note = [std::mem::take(&mut self.note), more].iter().filter(|t| !t.is_empty()).cloned().collect::<Vec<_>>().join(" ");
        }
        self.rows = found.all.into_iter().take(SHOWN).map(|same| Row { go: vec![false; same.copies.len()], same }).collect();
    }

    fn move_them(&mut self, bridge: &mut Bridge) {
        let chosen = self.rows.iter().map(Row::chosen).collect();
        let Some(fix) = duplicates::fix(&bridge.pc, chosen) else { return };
        run::run_one_fix(bridge, &fix, |app| app.pages.duplicates.after());
    }

    /// Takes out of the list what is gone.
    fn after(&mut self) {
        for row in &mut self.rows {
            row.same.copies.retain(|copy| copy.path.symlink_metadata().is_ok());
            row.go = vec![false; row.same.copies.len()];
        }
        self.rows.retain(|row| row.same.copies.len() > 1);
        let spare = human(self.rows.iter().map(|row| row.same.spare()).sum::<u64>());
        self.text = if self.rows.is_empty() {
            tr!("No duplicates are left in this list.")
        } else {
            tr!("{size} more than needed in this list.", size = spare)
        };
    }

    fn doing(&self, pc: &Pc) -> String {
        match &self.now {
            Some(Now::Looks(count, place)) => tr!("{count:,} files so far: {place}", count, place = shown(pc, place)),
            Some(Now::Compares(done, all)) => tr!("Compares files with the same size: {done} of {all}", done = human(*done), all = human(*all)),
            None => tr!("Looking…"),
        }
    }

    /// free: nothing is at work. Files that are being moved can't be ticked or looked for.
    fn top(&self, ui: &mut Ui, pc: &Pc, free: bool) -> Pressed {
        let mut pressed = Pressed::default();
        kit::text(ui, tr!("Finds files that are there more than once, by comparing all of their content."));
        kit::dim(
            ui,
            tr!(
                "Left out: files below 1 MB, hidden folders, other disks, games of Steam, Lutris and Heroic, folders of programs and of your backups. A copy can still be wanted, such as in a folder of a game or as a backup of your own."
            ),
        );
        kit::flow(ui, |ui| match &self.stop {
            Some(stop) => {
                let can = !stop.load(Ordering::SeqCst);
                pressed.stop = ui.add_enabled_ui(can, |ui| button(&tr!("Stop")).show(ui).clicked()).inner;
                kit::note(ui, &self.doing(pc));
            }
            None => {
                pressed.home = button(&tr!("Look in your home folder")).show_if(ui, free).clicked();
                pressed.other = button(&tr!("Look in a folder…")).show_if(ui, free).clicked();
                if !self.text.is_empty() {
                    kit::note(ui, &self.text);
                }
            }
        });
        if !self.note.is_empty() {
            kit::dim(ui, &self.note);
        }
        pressed
    }

    fn low(&self, ui: &mut Ui, free: bool, pressed: &mut Pressed) {
        let sizes: Vec<u64> = self.rows.iter().flat_map(|row| row.go.iter().filter(|go| **go).map(|_| row.same.size)).collect();
        let (any, all): (bool, u64) = (!sizes.is_empty(), sizes.iter().sum());
        let words = if any {
            trn!("{n} file ticked, {size}", "{n} files ticked, {size}", sizes.len(), size = human(all))
        } else {
            tr!("Tick the copies that should go. One of each always stays.")
        };
        kit::dim(ui, words);
        let mut wanted = None;
        let ticks = |ui: &mut Ui| {
            kit::flow(ui, |ui| {
                for (words, tick) in [(tr!("Tick all but the oldest"), Tick::Newer), (tr!("Tick all but the newest"), Tick::Older)] {
                    if button(&words).show_if(ui, free).clicked() {
                        wanted = Some(tick);
                    }
                }
                if button(&tr!("Untick all")).show_if(ui, any && free).clicked() {
                    wanted = Some(Tick::None);
                }
            });
        };
        let go = &mut pressed.go;
        kit::two_ends(ui, "low", worn(ui).px(200.0), ticks, |ui| *go = button(&tr!("Into the Trash…")).main().show_if(ui, any && free).clicked());
        pressed.tick = wanted;
    }

    fn list(&mut self, ui: &mut Ui, pc: &Pc, free: bool, pressed: &mut Pressed) {
        let look = worn(ui);
        for (n, row) in self.rows.iter_mut().enumerate() {
            let name = row.same.copies[0].path.file_name().map(|name| shown(pc, name.as_ref())).unwrap_or_default();
            let size = human(row.same.size);
            ui.add_space(look.px(if n == 0 { 0.0 } else { 8.0 }));
            kit::title(ui, trn!("{name}: {n} copy, {size}", "{name}: {n} copies, {size} each", row.same.copies.len(), name, size));
            for at in 0..row.go.len() {
                let last = !row.go[at] && row.stay() == 1;
                let copy = &row.same.copies[at];
                let place = shown(pc, &copy.path);
                let changed = tr!("Changed {time}", time = date(copy.changed(), "%Y-%m-%d"));
                let about = if last { format!("{changed}. {}", tr!("This one stays")) } else { changed };
                let on = &mut row.go[at];
                kit::two_ends(
                    ui,
                    ("duplicate", n, at),
                    look.px(260.0),
                    |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.add_enabled_ui(!last && free, |ui| kit::tick(ui, on, &place));
                    },
                    |ui| {
                        let words = tr!("Open the folder of {name}", name = place);
                        if button(&tr!("Open folder")).small().name(&words).show(ui).clicked() {
                            pressed.open = copy.path.parent().map(Path::to_path_buf);
                        }
                        kit::dim(ui, &about);
                    },
                );
            }
        }
    }

    fn tick(&mut self, tick: Tick) {
        for row in &mut self.rows {
            let last = row.go.len() - 1;
            for (at, go) in row.go.iter_mut().enumerate() {
                *go = match tick {
                    Tick::Newer => at > 0,
                    Tick::Older => at < last,
                    Tick::None => false,
                };
            }
        }
    }
}

impl Page for Duplicates {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let (pc, free) = (bridge.pc.clone(), bridge.free());
        let (mut pressed, mut below, mut inside) = (Pressed::default(), Pressed::default(), Pressed::default());
        let listed = !self.rows.is_empty();
        let this = std::cell::RefCell::new(&mut *self);
        let mut low = |ui: &mut Ui| this.borrow().low(ui, free, &mut below);
        sections(
            ui,
            "duplicates",
            |ui| pressed = this.borrow().top(ui, &pc, free),
            if listed { Some(&mut low) } else { None },
            |ui| this.borrow_mut().list(ui, &pc, free, &mut inside),
        );
        if pressed.home {
            self.look(bridge, pc.home.clone());
        }
        if pressed.other {
            bridge.pick(&tr!("Look for duplicates in this folder"), Wanted::Folder, &pc.home, |app, path| {
                app.pages.duplicates.look(&mut app.bridge, path);
            });
        }
        if let (true, Some(stop)) = (pressed.stop, &self.stop) {
            stop.store(true, Ordering::SeqCst);
        }
        if let Some(tick) = below.tick {
            self.tick(tick);
        }
        if let Some(folder) = inside.open {
            bridge.open(folder);
        }
        if below.go {
            self.move_them(bridge);
        }
    }
}
