// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Names and values below each other. A long value gets as many lines as it needs, and the lines that are chosen can be copied.

use std::collections::BTreeSet;
use std::sync::Arc;

use crew::tr;
use egui::{Color32, Event, EventFilter, Galley, Id, Key, Modifiers, Rect, Role, ScrollArea, Sense, Ui, WidgetInfo, pos2, vec2};

use crate::kit;
use crate::look::{Shape, worn};

#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    Head(String),
    Row(String, String),
}

impl Line {
    /// As it is copied: with a tab, so that a table takes it apart.
    fn copied(&self) -> String {
        match self {
            Line::Row(name, value) if !name.is_empty() => format!("{name}\t{value}"),
            Line::Head(one) | Line::Row(_, one) => one.clone(),
        }
    }
    fn said(&self) -> String {
        match self {
            Line::Row(name, value) if !name.is_empty() => format!("{name}: {value}"),
            Line::Head(one) | Line::Row(_, one) => one.clone(),
        }
    }
}

#[derive(Default)]
pub struct Lines {
    all: Vec<Line>,
    chosen: BTreeSet<usize>,
    /// Where the choice began, and the line that the keys go on from.
    from: usize,
    at: usize,
    /// It starts at the top in the next frame.
    top: bool,
    /// The line that the keys went to has to come into view.
    reveal: bool,
}

impl Lines {
    /// new: it is about something else than before, so it starts at the top.
    pub fn fill(&mut self, all: Vec<Line>, new: bool) {
        self.top |= new;
        if new || self.all.len() != all.len() {
            self.chosen.clear();
            (self.from, self.at) = (0, 0);
        }
        self.all = all;
    }

    pub fn copied(&self) -> String {
        self.chosen.iter().filter_map(|n| self.all.get(*n)).map(Line::copied).collect::<Vec<_>>().join("\n")
    }

    fn choose(&mut self, to: usize, with: Modifiers) {
        self.at = to;
        if with.command {
            if !self.chosen.remove(&to) {
                self.chosen.insert(to);
            }
            self.from = to;
            return;
        }
        if !with.shift {
            self.from = to;
        }
        self.chosen = (self.from.min(to)..=self.from.max(to)).collect();
    }

    /// name: what is listed, for people who can't see it.
    pub fn show(&mut self, ui: &mut Ui, name: &str) {
        kit::framed(ui, 1.0, |ui| {
            let place = ui.available_rect_before_wrap();
            let id = ui.scope_id().with(name);
            self.keys(ui, id, place, name);
            let mut area = ScrollArea::vertical().id_salt(name).auto_shrink(false);
            if std::mem::take(&mut self.top) {
                area = area.vertical_scroll_offset(0.0);
            }
            area.show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                for n in 0..self.all.len() {
                    self.one(ui, id, n);
                }
            });
            if ui.memory(|m| m.has_focus(id)) {
                kit::focused(ui, place);
            }
        });
        self.reveal = false;
    }

    /// The whole list has the keyboard, as in a table.
    fn keys(&mut self, ui: &mut Ui, id: Id, place: Rect, name: &str) {
        let list = ui.interact(place, id, Sense::focusable_noninteractive());
        list.widget_info(|| WidgetInfo::labeled(Role::ListBox, ui.is_enabled(), name));
        if !list.has_focus() || self.all.is_empty() {
            return;
        }
        let look = worn(ui);
        ui.memory_mut(|m| m.set_focus_lock_filter(id, EventFilter { vertical_arrows: true, ..Default::default() }));
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::A)) {
            self.chosen = (0..self.all.len()).collect();
        }
        if ui.input(|i| i.events.contains(&Event::Copy)) && !self.chosen.is_empty() {
            ui.ctx().copy_text(self.copied());
        }
        let count = self.all.len() as isize;
        let page = ((place.height() / look.line) as isize - 3).max(1);
        let steps = [(Key::ArrowDown, 1), (Key::ArrowUp, -1), (Key::PageDown, page), (Key::PageUp, -page), (Key::Home, -count), (Key::End, count)];
        for (key, by) in steps {
            for with in [Modifiers::SHIFT, Modifiers::NONE] {
                if ui.input_mut(|i| i.consume_key(with, key)) {
                    // the first press goes to the line where it stands, if none is chosen
                    let by = if self.chosen.is_empty() && by.abs() == 1 { 0 } else { by };
                    self.choose((self.at as isize + by).clamp(0, count - 1) as usize, with);
                    self.reveal = true;
                }
            }
        }
    }

    fn one(&mut self, ui: &mut Ui, id: Id, n: usize) {
        let look = worn(ui);
        let s = &look.shades;
        let chosen = self.chosen.contains(&n);
        let (gap, high) = (look.px(8.0), look.px(2.0));
        let wide = ui.available_width();
        let room = wide - gap * 2.0;
        let line = &self.all[n];
        let laid = |words: &str, font, wide: f32| ui.painter().layout(words.into(), font, Color32::PLACEHOLDER, wide.max(look.px(60.0)));
        // where there is little room, the value stands below its name
        let beside = room >= look.px(400.0);
        let names = look.px(250.0).min(room * 0.45);
        type Placed = (f32, f32, Arc<Galley>, Color32);
        let texts: Vec<Placed> = match line {
            Line::Head(words) => vec![(0.0, look.px(if n == 0 { 0.0 } else { 8.0 }), laid(words, look.strong(), room), s.fg)],
            Line::Row(name, value) if beside => vec![
                (look.px(16.0), 0.0, laid(name, look.font(), names - look.px(28.0)), s.dim),
                (names, 0.0, laid(value, look.font(), room - names), s.fg),
            ],
            Line::Row(name, value) => {
                let name = laid(name, look.font(), room - look.px(8.0));
                let below = if name.text().is_empty() { 0.0 } else { name.size().y };
                vec![(look.px(8.0), 0.0, name, s.dim), (look.px(24.0), below, laid(value, look.font(), room - look.px(24.0)), s.fg)]
            }
        };
        let end = texts.iter().filter(|(_, _, text, _)| !text.text().is_empty()).map(|(_, y, text, _)| y + text.size().y).fold(look.line, f32::max);
        let (rect, _) = ui.allocate_exact_size(vec2(wide, end + high * 2.0).round(), Sense::hover());
        let response = ui.interact(rect, id.with(n), Sense::click_and_drag());
        response.widget_info(|| WidgetInfo::selected(Role::ListBoxOption, ui.is_enabled(), chosen, line.said()));
        if chosen && n == self.at {
            kit::is_chosen(ui, id, &response);
        }
        if self.reveal && n == self.at {
            ui.scroll_to_rect(rect, None);
        }
        if ui.is_rect_visible(rect) {
            let ground = if chosen {
                s.mark
            } else if response.hovered() {
                s.fg.gamma_multiply(0.08)
            } else {
                Color32::TRANSPARENT
            };
            ui.painter().rect_filled(rect, if look.shape == Shape::Gnome { look.round() } else { 0.0 }, ground);
            for (x, y, text, shade) in texts {
                let at = pos2(rect.left() + gap + x, rect.top() + high + y).round();
                ui.painter().galley_with_override_text_color(at, text, if chosen { s.ink } else { shade });
            }
        }
        let with = ui.input(|i| i.modifiers);
        if response.drag_started() || response.clicked() {
            ui.memory_mut(|m| m.request_focus(id));
            self.choose(n, with);
        } else if response.secondary_clicked() {
            ui.memory_mut(|m| m.request_focus(id));
            if !chosen {
                self.choose(n, Modifiers::NONE);
            }
        } else if ui.input(|i| i.pointer.primary_down() && i.pointer.latest_pos().is_some_and(|at| rect.y_range().contains(at.y)))
            && n != self.at
            && ui.ctx().dragged_id().is_some_and(|dragged| dragged == id.with(self.from))
        {
            self.choose(n, Modifiers::SHIFT); // the mouse goes over the lines while its button is down
            ui.scroll_to_rect(rect, None);
        }
        response.context_menu(|ui| {
            if kit::row(ui, false, &tr!("Copy"), 0.0).clicked() {
                ui.ctx().copy_text(self.copied());
                ui.close();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines() -> Lines {
        let row = |name: &str, value: &str| Line::Row(name.into(), value.into());
        let mut lines = Lines::default();
        lines.fill(vec![Line::Head("Memory".into()), row("Size", "32 GB"), row("", "In two modules"), row("Type", "DDR5")], true);
        lines
    }

    #[test]
    fn choosing_as_in_every_list() {
        let mut lines = lines();
        assert_eq!(lines.copied(), "");
        lines.choose(1, Modifiers::NONE);
        lines.choose(2, Modifiers::SHIFT);
        assert_eq!(lines.copied(), "Size\t32 GB\nIn two modules");
        lines.choose(0, Modifiers::SHIFT);
        assert_eq!(lines.copied(), "Memory\nSize\t32 GB", "from where it began");
        lines.choose(3, Modifiers::COMMAND);
        lines.choose(0, Modifiers::COMMAND);
        assert_eq!(lines.copied(), "Size\t32 GB\nType\tDDR5", "one more, and one less");
    }

    #[test]
    fn a_choice_does_not_move_to_other_lines() {
        let mut lines = lines();
        lines.choose(3, Modifiers::NONE);
        let mut all = lines.all.clone();
        lines.fill(all.clone(), false);
        assert_eq!(lines.copied(), "Type\tDDR5", "read again, and the same");
        all.remove(1);
        lines.fill(all, false);
        assert_eq!(lines.copied(), "");
    }
}
