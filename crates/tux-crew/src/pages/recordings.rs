// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view Performance of the page Gaming: recordings of how fast games ran, and two of them beside each other.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::path::PathBuf;

use crew::loads::Kind;
use crew::recordings::{self, ADD_ON, Known, Recording, Setup, Wish, compare, result};
use crew::system::Pm;
use crew::text::date;
use crew::{tr, trn};
use egui::{Color32, Rect, Role, Sense, Shape, Stroke, Ui, WidgetInfo, pos2, vec2};

use super::{Page, head, rescan, sections};
use crate::bridge::Bridge;
use crate::kit::{self, button};
use crate::look::worn;
use crate::run;
use crate::tools::{Field, Form, install_hint};

#[derive(Default)]
pub struct Recordings {
    setups: Vec<Setup>,
    chosen: usize,
    all: Vec<Recording>,
    known: Known,
    error: String,
    read: bool,
    looking: bool,
    once_more: bool,
    ticked: BTreeSet<PathBuf>,
    form: Option<(Fill, Form)>,
    fresh: bool,
}

/// What the form is about.
#[derive(Clone, PartialEq)]
enum Fill {
    Setup,
    Note(PathBuf),
}

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Look,
    Setup,
    Note,
    Delete,
    Untick,
}

fn when(one: &Recording) -> String {
    date(one.at, "%Y-%m-%d %H:%M")
}

/// The name in the list, and above a graph.
fn title(one: &Recording) -> String {
    let name = format!("{}, {}", one.game, when(one));
    if one.note.is_empty() { name } else { format!("{name}, {}", one.note) }
}

fn length(seconds: f64) -> String {
    let all = seconds.round() as u64;
    if all < 60 { tr!("{n} s", n = all) } else { tr!("{minutes} min {seconds} s", minutes = all / 60, seconds = all % 60) }
}

fn about(one: &Recording) -> String {
    let n = &one.numbers;
    if n.sampled {
        let words = tr!("{length}. {fps} frames per second on average.", length = length(n.seconds), fps = format!("{:.0}", n.average));
        return format!("{words} {}", recordings::few());
    }
    tr!(
        "{length}. {fps} frames per second on average, {low} in the slowest 1 %.",
        length = length(n.seconds),
        fps = format!("{:.0}", n.average),
        low = format!("{:.0}", n.low)
    )
}

fn form(setup: &Setup) -> Form {
    let word = |n: u32| if n == 0 { String::new() } else { n.to_string() };
    let set = setup.folder.is_some();
    let now = if set { setup.now.clone() } else { Wish { start: 0, length: 60, hidden: setup.now.hidden } };
    let fields = vec![
        Field::text("length", tr!("Seconds that a recording takes (empty: until you press the keys again)")).hint("60").value(&word(now.length)),
        Field::text("start", tr!("Start by itself so many seconds after the game (empty: only with the keys)")).hint("60").value(&word(now.start)),
        Field::tick("hidden", tr!("Don't show MangoHud's numbers over the game")).value(if now.hidden { "yes" } else { "" }),
    ];
    let note = tr!(
        "To compare two runs, record the same place in the game for the same time. By itself is good for a benchmark or a menu, the keys for everything else."
    );
    Form::new(tr!("Set up recordings"), tr!("Go on…"), fields).note(note)
}

/// Seconds, or nothing.
fn seconds(typed: &str) -> Result<u32, String> {
    match typed.trim() {
        "" => Ok(0),
        typed => typed.parse().ok().filter(|n| *n <= 36_000).ok_or_else(|| tr!("Type a number of seconds, 36,000 at most.")),
    }
}

impl Recordings {
    fn look(&mut self, bridge: &mut Bridge) {
        if self.looking {
            self.once_more = true;
            return;
        }
        self.looking = true;
        let mut known = std::mem::take(&mut self.known);
        bridge.aside(
            move |work| {
                let setups = recordings::setups(&work.pc);
                let all = recordings::all(&work.pc, &setups, &mut known);
                (setups, all, known)
            },
            |app, found| app.pages.recordings.found(&mut app.bridge, found),
        );
    }

    fn found(&mut self, bridge: &mut Bridge, found: Result<(Vec<Setup>, Vec<Recording>, Known), String>) {
        self.looking = false;
        if std::mem::take(&mut self.once_more) {
            return self.look(bridge);
        }
        self.read = true;
        match found {
            Ok((setups, all, known)) => {
                (self.setups, self.all, self.known) = (setups, all, known);
                self.error.clear();
            }
            Err(why) => self.error = tr!("The list couldn't be read: {error}", error = why),
        }
        self.chosen = self.chosen.min(self.setups.len().saturating_sub(1));
        let there: BTreeSet<&PathBuf> = self.all.iter().map(|one| &one.file).collect();
        self.ticked.retain(|file| there.contains(file));
    }

    /// What the lines of the list are called, for the tests.
    pub fn names(&self) -> Vec<String> {
        self.all.iter().map(title).collect()
    }

    fn status(&self) -> String {
        match () {
            () if !self.error.is_empty() => self.error.clone(),
            () if !self.read => tr!("Looking…"),
            () if self.all.is_empty() => {
                tr!("MangoHud can write down how long each frame of a game takes. Here you set that up, see the recordings, and compare two of them.")
            }
            () => trn!("{n} recording", "{n} recordings", self.all.len()),
        }
    }

    /// What to do before there can be a recording.
    fn missing(&self, pm: Pm) -> Option<String> {
        let setup = self.setups.get(self.chosen).filter(|setup| !setup.there)?;
        Some(match setup.app {
            Some(_) => {
                tr!("{program} needs an add-on for it: {command}", program = setup.name, command = format!("flatpak install flathub {ADD_ON}"))
            }
            None => tr!("MangoHud isn't installed. It comes with {command}", command = install_hint(pm, &[(Pm::None, "mangohud")])),
        })
    }

    fn top(&mut self, ui: &mut Ui, bridge: &Bridge, act: &Cell<Option<Act>>) {
        let look = worn(ui);
        if head(ui, !self.looking, &rescan(), &self.status()) {
            act.set(Some(Act::Look));
        }
        let Some(setup) = self.setups.get(self.chosen) else { return };
        ui.add_space(look.px(6.0));
        let about = setup.about(&bridge.pc);
        let free = bridge.free();
        let names: Vec<String> = self.setups.iter().map(|setup| setup.name.clone()).collect();
        kit::flow(ui, |ui| {
            if names.len() > 1 {
                kit::together(ui, "for", |ui| {
                    kit::text(ui, tr!("Games of:"));
                    if kit::choice(ui, &tr!("Games of:"), &mut self.chosen, &names) {
                        self.form = None;
                    }
                });
            }
            if button(&tr!("Set up recordings…")).show_if(ui, free).clicked() {
                act.set(Some(Act::Setup));
            }
            kit::note(ui, &about);
        });
        let missing = self.missing(bridge.system.pm);
        if let Some(words) = &missing {
            kit::text(ui, words);
        }
        if missing.is_none() && self.setups[self.chosen].folder.is_some() && self.all.is_empty() {
            kit::dim(
                ui,
                tr!(
                    "Now turn MangoHud on for a game in the view Games: with the launch option “mangohud %command%” in Steam, or under “Settings of the games” for all others."
                ),
            );
        }
    }

    /// The form with what to set up or to write. Some(true): it was filled in.
    fn fill(&mut self, ui: &mut Ui, free: bool) -> Option<bool> {
        let fresh = std::mem::take(&mut self.fresh);
        let (_, form) = self.form.as_mut()?;
        ui.add_space(worn(ui).px(4.0));
        form.show(ui, free, fresh)
    }

    fn picked(&self) -> Vec<&Recording> {
        // the older one is the first, as that is what somebody compares with
        self.all.iter().rev().filter(|one| self.ticked.contains(&one.file)).collect()
    }

    fn low(&self, ui: &mut Ui, free: bool, act: &Cell<Option<Act>>) {
        let words = match self.ticked.len() {
            0 => tr!("Tick one recording to see it, or two to compare them."),
            1 => tr!("Tick another one to compare them."),
            2 => tr!("These two are compared above."),
            _ => tr!("Two can be compared, not more."),
        };
        kit::dim(ui, words);
        let press = |ui: &mut Ui, one: kit::Button, can: bool, what: Act| {
            if one.show_if(ui, can).clicked() {
                act.set(Some(what));
            }
        };
        let any = !self.ticked.is_empty();
        kit::two_ends(
            ui,
            "low",
            worn(ui).px(120.0),
            |ui| press(ui, button(&tr!("Untick all")), any, Act::Untick),
            |ui| {
                press(ui, button(&tr!("Delete ticked…")), any && free, Act::Delete);
                press(ui, button(&tr!("Write a note…")), self.ticked.len() == 1, Act::Note);
            },
        );
    }

    fn middle(&mut self, ui: &mut Ui) {
        let look = worn(ui);
        match self.picked()[..] {
            [one] => {
                curves(ui, &[one]);
                numbers(ui, one, None);
                ui.add_space(look.px(14.0));
            }
            [first, second] => {
                kit::text(ui, result(first, second));
                curves(ui, &[first, second]);
                numbers(ui, first, Some(second));
                ui.add_space(look.px(14.0));
            }
            _ => {}
        }
        for one in &self.all {
            ui.push_id(&one.file, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let mut on = self.ticked.contains(&one.file);
                let (response, place) = kit::tick_with(ui, &mut on, &title(one), 0.0);
                if on {
                    self.ticked.insert(one.file.clone());
                } else {
                    self.ticked.remove(&one.file);
                }
                ui.horizontal_top(|ui| {
                    ui.add_space(place.left() - response.rect.left());
                    ui.vertical(|ui| kit::dim(ui, about(one)));
                });
            });
            ui.add_space(look.px(8.0));
        }
    }

    fn act(&mut self, bridge: &mut Bridge, act: Act) {
        match act {
            Act::Look => self.look(bridge),
            Act::Untick => self.ticked.clear(),
            Act::Setup => {
                if let Some(setup) = self.setups.get(self.chosen) {
                    (self.form, self.fresh) = (Some((Fill::Setup, form(setup))), true);
                }
            }
            Act::Note => {
                let Some((file, note)) = self.picked().first().map(|one| (one.file.clone(), one.note.clone())) else { return };
                let field = Field::text("note", tr!("Such as the version of Proton, or what you changed")).hint("GE-Proton10-4").value(&note).long();
                (self.form, self.fresh) = (Some((Fill::Note(file), Form::new(tr!("Note about this recording"), tr!("Save"), vec![field]))), true);
            }
            Act::Delete => {
                let files = self.picked().iter().map(|one| one.file.clone()).collect();
                run::run_one_fix(bridge, &recordings::delete(files), |app| app.pages.recordings.look(&mut app.bridge));
            }
        }
    }

    fn filled(&mut self, bridge: &mut Bridge) {
        let Some((what, form)) = &mut self.form else { return };
        let done = match what {
            Fill::Note(file) => recordings::write_note(&bridge.pc, file, form.value("note")).map(|()| None),
            Fill::Setup => seconds(form.value("start")).and_then(|start| {
                let wish = Wish { start, length: seconds(form.value("length"))?, hidden: form.ticked("hidden") };
                let setup = self.setups.get(self.chosen).ok_or_else(String::new)?;
                setup.fix(&bridge.pc, &wish).map(Some)
            }),
        };
        match done {
            Ok(Some(fix)) => {
                form.wrong("");
                run::run_one_fix(bridge, &fix, |app| {
                    if app.bridge.worked {
                        app.pages.recordings.form = None;
                    }
                    app.pages.recordings.look(&mut app.bridge);
                });
            }
            Ok(None) => {
                self.form = None;
                self.look(bridge);
            }
            Err(why) => form.wrong(why),
        }
    }
}

/// The time of the frames of each, one below the other, and both to the same scale.
fn curves(ui: &mut Ui, all: &[&Recording]) {
    let look = worn(ui);
    let usual = all.iter().map(|one| one.numbers.usual).fold(0.0, f64::max);
    let longest = all.iter().flat_map(|one| &one.curve).map(|(_, most)| f64::from(*most)).fold(0.0, f64::max);
    let high = longest.clamp(usual * 2.0, usual * 6.0) as f32; // one very long frame would make all others flat
    let wide = all.iter().map(|one| one.numbers.seconds).fold(0.0, f64::max);
    let shade = look.graph(Some(Kind::Gpu));
    for one in all {
        ui.add_space(look.px(8.0));
        kit::title(ui, title(one));
        let (place, response) = ui.allocate_exact_size(vec2(ui.available_width(), look.px(90.0)), Sense::hover());
        let n = &one.numbers;
        let (high_word, usual) = (format!("{high:.0}"), format!("{:.1}", n.usual));
        let words = if n.sampled {
            tr!("Time of the frames from 0 to {high} ms: {usual} ms usually.", high = high_word, usual)
        } else {
            let slow = format!("{:.1}", n.slow);
            tr!("Time of the frames from 0 to {high} ms: {usual} ms usually, and {slow} ms in the slowest 1 %.", high = high_word, usual, slow)
        };
        response.widget_info(|| WidgetInfo::labeled(Role::Image, true, &words));
        ui.painter().rect(place, 0.0, look.shades.raised, Stroke::new(1.0, look.shades.line), egui::StrokeKind::Inside);
        ui.painter().extend(curve(place.shrink(2.0), one, high, (n.seconds / wide) as f32, shade));
        kit::dim(ui, words);
    }
}

fn curve(room: Rect, one: &Recording, high: f32, part: f32, shade: Color32) -> Vec<Shape> {
    let step = room.width() * part / one.curve.len().max(1) as f32;
    let at = |n: usize, ms: f32| pos2(room.left() + (n as f32 + 0.5) * step, room.bottom() - room.height() * (ms / high).min(1.0));
    let mut shapes = vec![];
    for (n, (usual, most)) in one.curve.iter().enumerate() {
        if most > usual {
            shapes.push(Shape::line_segment([at(n, *usual), at(n, *most)], Stroke::new(step.max(1.0), shade.gamma_multiply(0.45))));
        }
    }
    let line = one.curve.iter().enumerate().map(|(n, (usual, _))| at(n, *usual)).collect();
    shapes.push(Shape::line(line, Stroke::new(1.4, shade)));
    shapes
}

/// The numbers of one, or of two beside each other.
fn numbers(ui: &mut Ui, first: &Recording, second: Option<&Recording>) {
    let look = worn(ui);
    let lines = compare(&first.numbers, &second.unwrap_or(first).numbers);
    let columns = if second.is_some() { 3.0 } else { 1.0 };
    let narrow = look.px(92.0).min(ui.available_width() / (columns + 2.0));
    ui.add_space(look.px(8.0));
    let row = |ui: &mut Ui, what: &str, cells: &[(&str, Color32)]| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let wide = (ui.available_width() - narrow * columns).min(look.px(380.0));
            ui.allocate_ui_with_layout(vec2(wide, look.line), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(wide);
                kit::text(ui, what);
            });
            for (words, shade) in cells {
                ui.allocate_ui_with_layout(vec2(narrow, look.line), egui::Layout::top_down(egui::Align::Max), |ui| {
                    ui.set_width(narrow);
                    ui.label(egui::RichText::new(*words).color(*shade));
                });
            }
        });
    };
    let (fg, dim) = (look.shades.fg, look.shades.dim);
    if second.is_some() {
        row(ui, "", &[(&tr!("First"), dim), (&tr!("Second"), dim), (&tr!("Change"), dim)]);
    }
    for line in &lines {
        let shade = match line.better {
            Some(true) => look.shades.ok,
            Some(false) => look.shades.fail,
            None => fg,
        };
        match second {
            Some(_) => row(ui, &line.what, &[(&line.first, fg), (&line.second, fg), (&line.change, shade)]),
            None => row(ui, &line.what, &[(&line.first, fg)]),
        }
    }
    let on = |one: &Recording| one.on.join(", ");
    match second {
        Some(second) if on(first) != on(second) => {
            kit::dim(ui, tr!("The first one ran on: {system}", system = on(first)));
            kit::dim(ui, tr!("The second one ran on: {system}", system = on(second)));
        }
        _ if !first.on.is_empty() => {
            kit::dim(ui, tr!("Ran on: {system}", system = on(first)));
        }
        _ => {}
    }
}

impl Page for Recordings {
    fn opened(&mut self, bridge: &mut Bridge) {
        self.look(bridge); // games are played while the app is open
    }

    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let act = Cell::new(None);
        let mut filled = None;
        let free = bridge.free();
        let any = !self.all.is_empty();
        let this = std::cell::RefCell::new(&mut *self);
        sections(
            ui,
            "recordings",
            |ui| {
                let mut page = this.borrow_mut();
                page.top(ui, bridge, &act);
                filled = page.fill(ui, free);
            },
            any.then_some(&mut |ui: &mut Ui| this.borrow().low(ui, free, &act)),
            |ui| this.borrow_mut().middle(ui),
        );
        match filled {
            Some(true) => self.filled(bridge),
            Some(false) => self.form = None,
            None => {}
        }
        if let Some(act) = act.get() {
            self.act(bridge, act);
        }
    }
}
