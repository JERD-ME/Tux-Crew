// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! How long the PC took to start, what held it up, and a switch for each app that starts by itself.

use std::collections::BTreeSet;

use crew::history::{self, Kind, Run};
use crew::settings::Settings;
use crew::startup::{self, Entry, Report, Slow};
use crew::text::printable;
use crew::{tr, trn};
use egui::{Align, Layout, Rect, Response, Sense, Ui, UiBuilder, pos2, vec2};

use super::{Page, rescan, sections};
use crate::bridge::{Begun, Bridge, Work};
use crate::kit;
use crate::look::worn;
use crate::rows::fold_button;

/// systemd forgets some services once they are off. This list knows them.
const REMEMBERED: &str = "startup-services-off";
/// Lines of what the login screen waited for, and of what was slow beside it.
const HELD: usize = 12;
const BESIDE: usize = 40;

fn seconds(n: f64) -> String {
    if n < 60.0 { format!("{n:.1} s") } else { tr!("{n} min {n2} s", n = n as u64 / 60, n2 = n as u64 % 60) }
}

fn off_before(settings: &Settings) -> BTreeSet<String> {
    settings.or(REMEMBERED, "").split_whitespace().map(String::from).collect()
}

fn remember(settings: &Settings, name: &str, off: bool) {
    let mut names = off_before(settings);
    if off {
        names.insert(name.into());
    } else {
        names.remove(name);
    }
    settings.set(REMEMBERED, &names.into_iter().collect::<Vec<_>>().join(" "));
}

/// An app that starts by itself.
struct Switch {
    entry: Entry,
    /// It is being changed right now.
    busy: bool,
}

struct Seen {
    times: Option<Report>,
    switches: Vec<Switch>,
    /// What belongs to the desktop, and has no switch.
    parts: Vec<Entry>,
}

pub struct Startup {
    text: String,
    note: String,
    seen: Option<Seen>,
    reading: bool,
    beside_open: bool,
    parts_open: bool,
    begun: Begun,
}

impl Startup {
    pub fn new(_bridge: &Bridge) -> Startup {
        let text = tr!("How long the last start took, and which apps start by themselves.");
        Startup { text, note: String::new(), seen: None, reading: false, beside_open: false, parts_open: false, begun: Begun::default() }
    }

    fn read(&mut self, bridge: &mut Bridge) {
        if self.reading {
            return;
        }
        self.reading = true;
        self.text = tr!("Looking…");
        let before = off_before(&bridge.settings);
        let work = move |work: &Work| {
            let mut entries = startup::entries(&work.pc);
            entries.extend(startup::services(&work.pc, &before));
            (startup::times(&work.pc), entries)
        };
        bridge.aside(work, |app, result| app.pages.startup.show_all(result));
    }

    fn show_all(&mut self, result: Result<(Result<Report, String>, Vec<Entry>), String>) {
        self.reading = false;
        self.note.clear();
        let (times, entries) = match result {
            Ok(found) => found,
            Err(error) => {
                self.text = tr!("The list couldn't be read: {error}", error);
                self.seen = None;
                return;
            }
        };
        self.text = match &times {
            Ok(report) => tr!("The last start took {time} until the login screen appeared.", time = seconds(report.total())),
            Err(why) => why.clone(),
        };
        let (parts, own): (Vec<Entry>, Vec<Entry>) = entries.into_iter().partition(|e| e.part);
        self.seen = Some(Seen { times: times.ok(), switches: own.into_iter().map(|entry| Switch { entry, busy: false }).collect(), parts });
    }

    /// Turns one on or off. For a service that asks systemd, which can take a moment. It is finished before the app ends.
    fn turn(&mut self, bridge: &mut Bridge, n: usize) {
        let Some(switch) = self.seen.as_mut().and_then(|s| s.switches.get_mut(n)).filter(|_| !self.begun.is_busy()) else { return };
        switch.busy = true;
        let (on, entry) = (!switch.entry.on, switch.entry.clone());
        let one = entry.clone();
        if entry.service && !on {
            remember(&bridge.settings, &entry.file.to_string_lossy(), true); // first, because the window can close before the answer comes
        }
        let work = move |work: &Work| {
            let result = startup::switch(&work.pc, &entry, on);
            let (name, done) = (printable(&entry.name, 200), result.is_ok());
            let said = match result {
                Err(e) => tr!("{name} couldn't be changed: {e}", name, e),
                Ok(()) if on => tr!("{name} starts by itself again from the next login on.", name),
                Ok(()) => {
                    tr!("{name} no longer starts by itself. It isn't closed now. Some apps turn this on again in their own settings.", name)
                }
            };
            history::add(&work.pc, &[Run::new(&work.pc, Kind::Tool, &said, entry.file.to_string_lossy(), "")]);
            (said, done)
        };
        self.begun.start(bridge, work, move |app, result| {
            let page = &mut app.pages.startup;
            page.begun.ended();
            let (said, done) = result.unwrap_or_else(|why| (why, false));
            page.note = said;
            if one.service && done == on {
                remember(&app.bridge.settings, &one.file.to_string_lossy(), false);
            }
            let switches = page.seen.iter_mut().flat_map(|s| &mut s.switches);
            for switch in switches.filter(|s| (&s.entry.file, s.entry.service) == (&one.file, one.service)) {
                switch.busy = false;
                switch.entry.on = if done { on } else { !on };
            }
        });
    }

    fn busy(&self) -> bool {
        self.reading || self.begun.is_busy()
    }

    /// Which switch was pressed.
    fn apps(&mut self, ui: &mut Ui) -> Option<usize> {
        let look = worn(ui);
        let seen = self.seen.as_ref()?;
        let about = match () {
            () if !seen.switches.is_empty() => {
                tr!(
                    "Ticked: it starts by itself when you log in. Take the tick away to stop that, and tick it again to undo it. The app stays installed."
                )
            }
            () if seen.parts.is_empty() => tr!("None."),
            () => tr!("None. Only parts of your desktop start with it."),
        };
        head(ui, tr!("Apps that start by themselves"), about);
        let mut pressed = None;
        for (n, Switch { entry, busy }) in seen.switches.iter().enumerate() {
            ui.push_id(n, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let mut on = entry.on != *busy; // while it is being changed, what it will be
                let tick = ui.add_enabled_ui(!self.begun.is_busy() && !self.reading, |ui| kit::tick(ui, &mut on, &printable(&entry.name, 200))).inner;
                ui.ctx().accesskit_node_builder(tick.id, |node| node.set_description(tr!("Starts by itself")));
                if tick.clicked() {
                    pressed = Some(n);
                }
                if !entry.about.is_empty() {
                    ui.horizontal_top(|ui| {
                        ui.add_space(look.px(26.0));
                        ui.vertical(|ui| kit::dim(ui, printable(&entry.about, 500)));
                    });
                }
            });
            ui.add_space(look.px(6.0));
        }
        if !seen.parts.is_empty() {
            let name = trn!("{n} part of your desktop", "{n} parts of your desktop", seen.parts.len());
            let about = tr!("These have no switch, because things break without them.");
            hidden(ui, &name, &mut self.parts_open, |ui| {
                kit::dim(ui, about);
                for (n, e) in seen.parts.iter().enumerate() {
                    ui.push_id(n, |ui| line(ui, &e.name, &e.about, "", None));
                }
            });
        }
        pressed
    }

    fn times(&mut self, ui: &mut Ui) {
        let Some(report) = self.seen.as_ref().and_then(|s| s.times.as_ref()) else { return };
        let total = report.total().max(0.001);
        head(ui, tr!("Where the time went"), tr!("From the power button on, as far as your mainboard tells."));
        for p in &report.phases {
            line(ui, &p.name, &p.about, &seconds(p.seconds), Some((p.seconds / total) as f32));
        }
        if !report.held.is_empty() {
            let about = tr!("One after the other. A faster start has to come from these.");
            head(ui, tr!("What the login screen waited for"), about);
            report.held.iter().take(HELD).for_each(|s| slow(ui, s));
        }
        if !report.beside.is_empty() {
            let name =
                trn!("{n} more took a while, but nothing waited for it", "{n} more took a while, but nothing waited for them", report.beside.len());
            hidden(ui, &name, &mut self.beside_open, |ui| report.beside.iter().take(BESIDE).for_each(|s| slow(ui, s)));
        }
        ui.add_space(worn(ui).px(4.0));
    }
}

fn head(ui: &mut Ui, title: String, about: String) {
    ui.add_space(worn(ui).px(8.0));
    kit::title(ui, title);
    kit::dim(ui, about);
}

/// Lines behind one that opens them.
fn hidden(ui: &mut Ui, name: &str, open: &mut bool, inside: impl FnOnce(&mut Ui)) {
    *open ^= fold_button(ui, name, *open);
    if *open {
        ui.horizontal_top(|ui| {
            ui.add_space(worn(ui).px(18.0));
            ui.vertical(inside);
        });
    }
}

fn slow(ui: &mut Ui, s: &Slow) {
    let about = if s.why.is_empty() { &s.unit } else { &s.why };
    line(ui, &s.title, about, &seconds(s.seconds), None).on_hover_text(printable(&s.unit, 300));
}

/// What it is, how much of the whole that was, and how long it took.
fn line(ui: &mut Ui, title: &str, about: &str, right: &str, share: Option<f32>) -> Response {
    let look = worn(ui);
    let (gap, all) = (look.px(12.0), ui.available_width());
    let words = ui.painter().layout_no_wrap(right.into(), look.font(), look.shades.fg).size().x;
    let end = look.px(80.0).max(words.ceil() + 1.0).min(all / 2.0);
    let room = all - end - gap;
    let beside = room > look.px(400.0);
    let wide = if share.is_some() && beside { (room - gap) * 0.6 } else { room };
    let place = Rect::from_min_size(ui.cursor().min + vec2(0.0, look.px(3.0)), vec2(wide, 0.0));
    let shown = ui.scope_builder(UiBuilder::new().max_rect(place).layout(Layout::top_down(Align::LEFT)), |ui| {
        ui.set_width(wide);
        ui.spacing_mut().item_spacing.y = look.px(2.0);
        kit::text(ui, printable(title, 300));
        if !about.is_empty() {
            kit::dim(ui, printable(about, 500));
        }
        if let (Some(share), false) = (share, beside) {
            let (rect, _) = ui.allocate_exact_size(vec2(wide, look.px(10.0)), Sense::hover());
            bar(ui, rect, share);
        }
    });
    let text = shown.response.rect;
    if let (Some(share), true) = (share, beside) {
        let high = look.letters.round();
        let from = text.left() + wide + gap;
        bar(ui, Rect::from_min_size(pos2(from, (text.center().y - high / 2.0).round()), vec2(text.left() + room - from, high)), share);
    }
    if !right.is_empty() {
        // not in a part of its own: the next line would begin below this one, and that is on top of the text at the left
        let place = Rect::from_min_max(pos2(text.left() + all - end, text.top()), pos2(text.left() + all, text.bottom()));
        kit::text(&mut ui.new_child(UiBuilder::new().max_rect(place).layout(Layout::right_to_left(Align::TOP))), right);
    }
    ui.add_space(look.px(3.0));
    let whole = Rect::from_min_max(text.min, pos2(text.left() + all, text.bottom()));
    ui.interact(whole, ui.scope_id().with(("line", title, about)), Sense::hover())
}

/// Only drawn: the number stands beside it.
fn bar(ui: &Ui, place: Rect, share: f32) {
    let look = worn(ui);
    let wide = (place.width() * share.clamp(0.0, 1.0)).round();
    if !look.retro {
        ui.painter().rect_filled(Rect::from_min_size(place.min, vec2(wide.max(1.0), place.height())), look.round().min(2.0), look.shades.bar);
        return;
    }
    let step = 5.0;
    for n in 0..=((wide - 1.0).max(0.0) / step) as usize {
        ui.painter().rect_filled(Rect::from_min_size(place.min + vec2(n as f32 * step, 0.0), vec2(step - 2.0, place.height())), 0.0, look.shades.fg);
    }
}

impl Page for Startup {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let (can, text, note) = (!self.busy(), self.text.clone(), self.note.clone());
        let (mut read, mut pressed) = (false, None);
        let mut low = |ui: &mut Ui| drop(kit::text(ui, &note));
        sections(
            ui,
            "startup",
            |ui| {
                read = super::head(ui, can, &rescan(), &text);
            },
            if note.is_empty() { None } else { Some(&mut low) },
            |ui| {
                self.times(ui);
                pressed = self.apps(ui);
            },
        );
        if read {
            self.read(bridge);
        }
        if let Some(n) = pressed {
            self.turn(bridge, n);
        }
    }

    fn opened(&mut self, bridge: &mut Bridge) {
        if self.seen.is_none() {
            self.read(bridge);
        }
    }

    fn finish(&mut self, bridge: &mut Bridge) {
        self.begun.finish(bridge);
    }
}
