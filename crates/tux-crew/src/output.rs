// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The live output: what each step prints, what a question is about, and the summary of a run. Only the lines in view are drawn, so
//! that a long one costs nothing.

use std::sync::Arc;

use crew::history::Run;
use crew::term::{Screen, Style};
use crew::text::is_printable;
use crew::tr;
use egui::text::CCursor;
use egui::{Color32, FontId, Galley, Key, Modifiers, Pos2, Rect, Response, Role, ScrollArea, Sense, Ui, Vec2, WidgetInfo, pos2, vec2};

use crate::look::{Look, worn};

/// Lines that are kept. The oldest go.
pub const MOST: usize = 20_000;
/// And of their bytes, for lines that are very long.
const BYTES: usize = 20_000_000;

/// Lines that stand out, or belong to a summary.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Plain,
    /// A command, as it would be typed.
    Typed,
    Mark,
    Fail,
    Warn,
    Calm,
}

impl Kind {
    /// The same for a line on the steps' screen.
    pub fn style(self) -> Style {
        match self {
            Kind::Typed => Style::Command,
            Kind::Warn => Style::Warning,
            _ => Style::Plain,
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Line {
    pub text: String,
    pub kind: Kind,
}

/// What a question or a message is made of.
#[derive(Clone, PartialEq, Debug)]
pub enum Part {
    Text(String),
    /// It has to stand out.
    Warn(String),
    /// Above a new part of it.
    Title(String),
}
impl Part {
    pub fn text(&self) -> &str {
        match self {
            Part::Text(t) | Part::Warn(t) | Part::Title(t) => t,
        }
    }
}
impl<S: Into<String>> From<S> for Part {
    fn from(text: S) -> Part {
        Part::Text(text.into())
    }
}

/// Only a real line end makes a new line, so that a name can't pretend to be one, or turn the letters around that follow. A space that a line
/// doesn't break at is fine: French has one before many signs.
pub fn lines_of(text: &str) -> Vec<String> {
    let fine = |c: char| matches!(c, '\t' | '\u{a0}') || is_printable(c);
    text.split('\n').map(|line| line.chars().map(|c| if fine(c) { c } else { '\u{fffd}' }).collect()).collect()
}

/// In lines of at most so many letters, broken between words. A word that is longer stays whole, and two spaces in a name stay two.
fn wrap(text: &str, most: usize) -> Vec<String> {
    let mut lines: Vec<String> = vec![];
    for word in text.split(' ') {
        match lines.last_mut() {
            Some(line) if line.chars().count() + 1 + word.chars().count() <= most => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.into()),
        }
    }
    lines
}

/// A line of a question, in as many as it needs. What stands to the right in a list stays there, and only a word that is longer than a whole line
/// is broken: a path has to be readable to its end before something is deleted.
fn fitted(line: &str, most: usize) -> Vec<String> {
    if line.chars().count() <= most {
        return vec![line.to_string()];
    }
    let before = line.chars().take_while(|c| *c == ' ').count().min(most / 3);
    let next = if before == 0 { 0 } else { before + 2 };
    let pieces = wrap(line.trim_start_matches(' '), most - next).into_iter().flat_map(|line| {
        let letters: Vec<char> = line.chars().collect();
        letters.chunks(most - next).map(|part| part.iter().collect::<String>()).collect::<Vec<_>>()
    });
    pieces.enumerate().map(|(n, piece)| format!("{}{piece}", " ".repeat(if n == 0 { before } else { next }))).collect()
}

/// What a question is about, in lines of this width.
fn rows(title: &str, parts: &[Part], wide: usize) -> Vec<Line> {
    let mut rows: Vec<Line> = fitted(title, wide).into_iter().filter(|t| !t.is_empty()).map(|text| Line { text, kind: Kind::Mark }).collect();
    for part in parts {
        if rows.last().is_some_and(|l| !(part.text().starts_with(' ') && l.text.ends_with(':'))) {
            rows.push(Line { text: String::new(), kind: Kind::Plain });
        }
        let kind = match part {
            Part::Text(_) => Kind::Plain,
            Part::Warn(_) => Kind::Warn,
            Part::Title(_) => Kind::Mark,
        };
        rows.extend(lines_of(part.text()).into_iter().flat_map(|l| fitted(&l, wide)).map(|text| Line { text, kind }));
    }
    rows
}

/// The last question that was asked, for when the window gets another width.
struct Asked {
    title: String,
    parts: Vec<Part>,
    /// Its first line, the line after it, and how many letters fit in one.
    first: usize,
    end: usize,
    wide: usize,
}

/// A line, counted from the start of the app, and a letter in it.
type Place = (usize, usize);

/// A line above what the running steps draw.
/// Returns how far from the end of the screen it is.
fn put_on(screen: &Screen, text: &str, kind: Kind, of_job: bool) -> usize {
    match of_job {
        true => screen.note(text, kind.style()),
        false => screen.aside(text, kind.style()),
    }
}

#[derive(Default)]
pub struct Output {
    lines: Vec<Line>,
    /// How many lines have gone, so that the number of a line stays the same.
    gone: usize,
    /// What the running steps draw.
    pub screen: Option<Arc<Screen>>,
    chosen: Option<(Place, Place)>,
    /// The mouse is choosing right now.
    dragged: bool,
    /// The first line of the view is this one from the next frame on.
    go_to: Option<usize>,
    /// Pages and lines that the keys asked for.
    move_by: f32,
    offset: f32,
    line_height: f32,
    high: f32,
    letters: usize,
    /// The lines go on below the view.
    pub more_below: bool,
    widest: f32,
    /// The last summary: the run, its first line, and the line after it.
    summary: Option<(Run, usize, usize)>,
    asked: Option<Asked>,
}

impl Output {
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    fn end(&self) -> usize {
        self.gone + self.lines.len()
    }

    /// Everything, or the part that somebody has chosen.
    pub fn text(&self) -> String {
        self.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n")
    }

    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    pub fn clear(&mut self) {
        self.gone = self.end();
        self.lines.clear();
        (self.chosen, self.summary, self.widest, self.go_to, self.asked) = (None, None, 0.0, None, None);
    }

    fn put(&mut self, text: String, kind: Kind) {
        self.lines.push(Line { text, kind });
    }

    /// last: so many lines stay in any case.
    fn cut(&mut self, last: usize) {
        let mut bytes = 0;
        let fits = |line: &&Line| {
            bytes += line.text.len();
            bytes <= BYTES
        };
        let stay = self.lines.iter().rev().take(MOST).take_while(fits).count().max(last);
        let too_many = self.lines.len().saturating_sub(stay);
        self.lines.drain(..too_many);
        self.gone += too_many;
    }

    /// A line from the app, about the running job if there is one.
    pub fn append(&mut self, text: &str) {
        self.append_for(text, true);
    }

    /// of_job: it belongs into the log of the running steps. What other pages say in the meantime doesn't.
    pub fn append_for(&mut self, text: &str, of_job: bool) {
        match &self.screen {
            Some(screen) => _ = put_on(screen, text, Kind::Plain, of_job),
            None => {
                for line in lines_of(text) {
                    self.put(line, Kind::Plain);
                }
                self.cut(1);
            }
        }
    }

    /// What the app types, and what comes back. A running step has a screen for that.
    pub fn typed(&mut self, lines: Vec<(String, Kind)>) {
        if let Some(screen) = &self.screen {
            lines.iter().for_each(|(text, kind)| _ = put_on(screen, text, *kind, false)); // they aren't from the step
            return;
        }
        for (text, kind) in lines {
            if kind == Kind::Mark && !self.lines.is_empty() {
                self.put(String::new(), Kind::Plain);
            }
            self.put(text, if kind == Kind::Mark { Kind::Plain } else { kind });
        }
        self.cut(1);
    }

    /// Shows what changed on the steps' screen.
    pub fn paint(&mut self) {
        let Some((old, new)) = self.screen.as_ref().and_then(|s| s.for_window()) else { return };
        self.lines.truncate(self.lines.len().saturating_sub(old));
        let old = new.len().saturating_sub(MOST);
        for (line, style) in new.into_iter().skip(old) {
            let kind = match style {
                Style::Plain => Kind::Plain,
                Style::Command => Kind::Typed,
                Style::Warning => Kind::Warn,
            };
            self.put(line, kind);
        }
        self.cut(1);
    }

    pub fn open_screen(&mut self) -> Arc<Screen> {
        if self.lines.last().is_some_and(|line| !line.text.trim().is_empty()) {
            self.put(String::new(), Kind::Plain);
        }
        let screen = Arc::new(Screen::default());
        self.screen = Some(screen.clone());
        screen
    }

    pub fn close_screen(&mut self) {
        self.paint();
        self.screen = None;
        while self.lines.last().is_some_and(|line| line.text.trim().is_empty()) {
            self.lines.pop(); // what comes next brings its own empty line
        }
    }

    /// How many letters of a question stand in one line.
    fn wide(&self) -> usize {
        if self.letters == 0 { 100 } else { self.letters.saturating_sub(2).clamp(20, 110) }
    }

    /// What a question or a message of a page is about, set apart from what stands above it. That stays, as on a terminal.
    pub fn print(&mut self, title: &str, parts: &[Part]) {
        self.print_for(title, parts, false);
    }

    /// The same. of_job: see `append_for`.
    pub fn print_for(&mut self, title: &str, parts: &[Part], of_job: bool) {
        let wide = self.wide();
        if let Some(screen) = self.screen.clone() {
            let heading = std::iter::once((title.to_string(), Kind::Plain)).filter(|(t, _)| !t.is_empty());
            let lines = heading.chain(parts.iter().flat_map(|p| {
                let kind = if matches!(p, Part::Warn(_)) { Kind::Warn } else { Kind::Plain };
                lines_of(p.text()).into_iter().map(move |line| (line, kind))
            }));
            let rows = lines.flat_map(|(line, kind)| fitted(&line, wide).into_iter().map(move |line| (line, kind)));
            // it stands above what a program is drawing
            let (mut count, mut last) = (0, 0);
            for (line, kind) in rows {
                (count, last) = (count + 1, put_on(&screen, &line, kind, of_job));
            }
            self.paint();
            self.go_to = Some((self.end() + 1).saturating_sub(last + count).min(self.end()));
            return;
        }
        let rows = rows(title, parts, wide);
        if rows.is_empty() {
            return;
        }
        if !self.lines.is_empty() {
            self.put(String::new(), Kind::Plain);
        }
        let first = self.end();
        self.go_to = Some(first);
        let count = rows.len();
        self.lines.extend(rows);
        self.cut(count + 1000); // a list has to be there from its first line
        self.asked = Some(Asked { title: title.into(), parts: parts.to_vec(), first, end: self.end(), wide });
    }

    /// Breaks the lines of the question anew, when the view is wider or narrower now. After that something else stands below it, and it stays.
    fn fit(&mut self) {
        let (wide, end) = (self.wide(), self.end());
        let Some(asked) = self.asked.as_mut().filter(|a| a.end == end && a.wide != wide && a.first >= self.gone) else { return };
        let rows = rows(&asked.title, &asked.parts, wide);
        self.lines.truncate(asked.first - self.gone);
        self.lines.extend(rows);
        (asked.wide, asked.end) = (wide, self.gone + self.lines.len());
        (self.go_to, self.chosen, self.widest) = (Some(asked.first), None, 0.0);
    }

    /// What a run did, at the end and set apart from what the steps printed. The same one isn't printed twice in a row.
    pub fn summary(&mut self, run: &Run, title: &str) {
        let first = match &self.summary {
            Some((last, first, end)) if last == run && *end == self.end() => *first,
            _ => {
                if !self.lines.is_empty() {
                    self.put(String::new(), Kind::Plain);
                }
                let first = self.end();
                let mut lines = vec![title.to_string(), run.headline.clone()];
                lines.extend(lines_of(&run.text));
                lines.extend([String::new(), tr!("Log: {log}", log = run.log)]);
                let (needs_you, failed) = (tr!("Needs you:"), format!("  {}", tr!("FAILED")));
                let mut needs = false;
                for (n, text) in lines.into_iter().enumerate() {
                    needs = text == needs_you || (needs && text.starts_with("  "));
                    let kind = match () {
                        () if n < 2 => Kind::Mark,
                        () if text.starts_with(&failed) => Kind::Fail,
                        () if needs => Kind::Warn,
                        () => Kind::Calm,
                    };
                    self.put(text, kind);
                }
                self.cut(1);
                self.summary = Some((run.clone(), first, self.end()));
                first
            }
        };
        self.go_to = Some(first);
    }

    /// The log of the summary that stands there.
    pub fn log(&self) -> Option<&str> {
        self.summary.as_ref().map(|s| s.0.log.as_str())
    }

    /// Moves the view, also from the line where an answer is typed.
    pub fn scroll(&mut self, lines: f32, pages: f32) {
        self.move_by += lines * self.line_height + pages * (self.high - self.line_height).max(self.line_height);
    }

    /// Two clicks: the word there, which can be a whole path. Three: the line.
    fn choose_at(&mut self, (n, letter): Place, whole: bool) {
        let Some(line) = n.checked_sub(self.gone).and_then(|n| self.lines.get(n)) else { return };
        let letters: Vec<char> = line.text.chars().collect();
        let ends = |c: &char| c.is_whitespace() || "'\"`()[]{}<>|;,".contains(*c);
        let (from, to) = match letters.get(letter) {
            _ if whole => (0, letters.len()),
            Some(c) if !ends(c) => {
                let from = letters[..letter].iter().rposition(ends).map_or(0, |n| n + 1);
                (from, letters[letter..].iter().position(ends).map_or(letters.len(), |n| n + letter))
            }
            _ => (letter, letter),
        };
        self.chosen = Some(((n, from), (n, to)));
    }

    /// Something else is being chosen.
    pub fn choose_nothing(&mut self) {
        self.chosen = None;
    }

    /// The part that is chosen.
    pub fn selected(&self) -> Option<String> {
        let (from, to) = self.span()?;
        let lines = (from.0..=to.0).filter_map(|n| Some((n, self.lines.get(n.checked_sub(self.gone)?)?)));
        let texts = lines.map(|(n, line)| {
            let letters = line.text.chars();
            let end = if n == to.0 { to.1 } else { usize::MAX };
            letters.take(end).skip(if n == from.0 { from.1 } else { 0 }).collect::<String>()
        });
        Some(texts.collect::<Vec<_>>().join("\n")).filter(|t| !t.is_empty())
    }

    fn span(&self) -> Option<(Place, Place)> {
        self.chosen.map(|(a, b)| (a.min(b), a.max(b)))
    }

    /// Draws it into the room that is left. asks: the line with a question keeps the keyboard, and copying works all the same.
    pub fn show(&mut self, ui: &mut Ui, asks: bool) -> Response {
        let look = worn(ui);
        let s = look.shades;
        let font = look.fixed();
        let (line, letter) = ui.fonts_mut(|f| (f.row_height(&font).ceil(), f.glyph_width(&font, '0')));
        let frame =
            egui::Frame::new().fill(s.raised).stroke(egui::Stroke::new(1.0, s.line)).corner_radius(look.round()).inner_margin(egui::Margin::same(5));
        frame
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                let size = ui.available_size();
                (self.line_height, self.high) = (line, size.y);
                self.letters = (size.x / letter.max(1.0)) as usize;
                self.fit();
                let mut area = ScrollArea::both().id_salt("live output").auto_shrink(false).stick_to_bottom(!self.dragged);
                let highest = (self.lines.len() as f32 * line - size.y).max(0.0);
                let wanted = match self.go_to.take() {
                    Some(n) => Some(n.saturating_sub(self.gone) as f32 * line),
                    None if self.move_by != 0.0 => Some(self.offset + self.move_by),
                    None => None,
                };
                self.move_by = 0.0;
                if let Some(y) = wanted {
                    area = area.vertical_scroll_offset(y.clamp(0.0, highest)).horizontal_scroll_offset(0.0);
                }
                let shown = area.show_viewport(ui, |ui, view| {
                    crate::kit::sideways(ui);
                    self.draw(ui, &look, &font, view, asks)
                });
                self.offset = shown.state.clamped_offset().y;
                self.more_below = self.offset + shown.inner_rect.height() + 1.0 < shown.content_size.y;
                shown.inner
            })
            .inner
    }

    fn draw(&mut self, ui: &mut Ui, look: &Look, font: &FontId, view: Rect, asks: bool) -> Response {
        let (s, line) = (look.shades, self.line_height);
        let size = vec2(self.widest.max(view.width()), (self.lines.len() as f32 * line).max(view.height()));
        let (all, _) = ui.allocate_exact_size(size, Sense::hover());
        let seen = view.translate(all.min.to_vec2());
        let response = ui.interact(seen, ui.scope_id().with("lines"), Sense::click_and_drag());
        let first = (view.top() / line).floor().max(0.0) as usize;
        let last = ((view.bottom() / line).ceil() as usize + 1).min(self.lines.len());
        response.widget_info(|| {
            let mut info = WidgetInfo::labeled(Role::MultilineTextInput, true, tr!("Live output"));
            info.current_text_value = Some(self.lines[first.min(last)..last].iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n"));
            info
        });
        if self.lines.is_empty() {
            ui.painter().text(
                seen.min,
                egui::Align2::LEFT_TOP,
                tr!("Every command the app runs, and what it prints, appears here."),
                font.clone(),
                s.dim,
            );
        }
        let mut drawn: Vec<(usize, Arc<Galley>)> = vec![];
        for n in first..last {
            let Line { text, kind } = &self.lines[n];
            let (ground, ink) = match kind {
                Kind::Plain => (None, s.fg),
                Kind::Typed => (None, s.fg),
                Kind::Mark => (Some(s.mark), s.ink),
                Kind::Fail => (Some(s.fail), s.on_fail),
                Kind::Warn => (Some(s.warn), s.on_warn),
                Kind::Calm => (Some(s.raised), s.fg),
            };
            let at = pos2(all.left(), all.top() + n as f32 * line);
            if let Some(ground) = ground {
                ui.painter().rect_filled(Rect::from_min_size(pos2(seen.left(), at.y), vec2(seen.width(), line)), 0.0, ground);
            }
            let galley = ui.painter().layout_no_wrap(text.clone(), font.clone(), Color32::PLACEHOLDER);
            self.widest = self.widest.max(galley.size().x + 4.0);
            ui.painter().galley_with_override_text_color(at, galley.clone(), ink);
            self.draw_chosen(ui, look, n, at, &galley, *kind);
            drawn.push((n, galley));
        }
        let place = |at: Pos2| -> Place {
            let n = (((at.y - all.top()) / line).floor().max(0.0) as usize).min(self.lines.len().saturating_sub(1));
            let galley = drawn.iter().find(|d| d.0 == n).map(|d| &d.1);
            let letter = galley.map_or(0, |g| g.cursor_from_pos(vec2(at.x - all.left(), 0.0)).index.0);
            (self.gone + n, letter)
        };
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
        self.dragged = response.dragged(); // what is chosen stays in view, also when new lines come
        if let Some(at) = response.interact_pointer_pos() {
            if response.double_clicked() || response.triple_clicked() {
                self.choose_at(place(at), response.triple_clicked());
            } else if response.drag_started() || (response.clicked() && !ui.input(|i| i.modifiers.shift)) {
                if !asks {
                    response.request_focus();
                }
                let from = ui.input(|i| i.pointer.press_origin()).filter(|_| response.drag_started()).unwrap_or(at);
                self.chosen = Some((place(from), place(at)));
            } else if (response.dragged() || response.clicked())
                && let Some((from, _)) = self.chosen
            {
                self.chosen = Some((from, place(at)));
                let beyond = (at.y - seen.bottom()).max(0.0) + (at.y - seen.top()).min(0.0);
                if response.dragged() && beyond != 0.0 {
                    self.move_by += beyond.clamp(-3.0 * line, 3.0 * line);
                    ui.ctx().request_repaint();
                }
            }
        }
        self.keys(ui, &response, asks);
        response.context_menu(|ui| {
            let selected = self.selected();
            if ui.add_enabled(selected.is_some(), egui::Button::new(tr!("Copy"))).clicked() {
                ui.ctx().copy_text(selected.unwrap_or_default());
                ui.close();
            }
            if ui.button(tr!("Copy everything")).clicked() {
                ui.ctx().copy_text(self.text());
                ui.close();
            }
            if ui.add_enabled(self.screen.is_none() && !asks, egui::Button::new(tr!("Clear"))).clicked() {
                self.clear();
                ui.close();
            }
        });
        response
    }

    /// The chosen letters once more, on the ground of a choice.
    fn draw_chosen(&self, ui: &Ui, look: &Look, n: usize, at: Pos2, galley: &Arc<Galley>, kind: Kind) {
        let Some((from, to)) = self.span() else { return };
        let number = self.gone + n;
        if from == to || number < from.0 || number > to.0 {
            return;
        }
        let x = |letter: usize| galley.pos_from_cursor(CCursor::new(letter)).left();
        let left = if number == from.0 { x(from.1) } else { 0.0 };
        let right = if number == to.0 { x(to.1) } else { galley.size().x + 6.0 };
        let part = Rect::from_min_size(at + vec2(left, 0.0), Vec2::new((right - left).max(0.0), self.line_height));
        let s = look.shades;
        // the other way round where the line stands on that ground already
        let (ground, ink) = if kind == Kind::Mark { (s.ink, s.mark) } else { (s.mark, s.ink) };
        ui.painter().rect_filled(part, 0.0, ground);
        ui.painter().with_clip_rect(part.intersect(ui.clip_rect())).galley_with_override_text_color(at, galley.clone(), ink);
    }

    fn keys(&mut self, ui: &Ui, response: &Response, asks: bool) {
        if !response.has_focus() && !asks {
            return;
        }
        // in a terminal it is the one with Shift
        let copies =
            ui.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::C) || i.events.iter().any(|e| matches!(e, egui::Event::Copy)));
        if copies && let Some(text) = self.selected() {
            ui.ctx().copy_text(text);
        }
        if !response.has_focus() {
            return;
        }
        ui.memory_mut(|m| m.set_focus_lock_filter(response.id, egui::EventFilter { vertical_arrows: true, ..Default::default() }));
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::A)) && !self.lines.is_empty() {
            self.chosen = Some(((self.gone, 0), (self.end() - 1, usize::MAX)));
        }
        self.scroll_keys(ui);
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Home)) {
            self.go_to = Some(0);
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::End)) {
            self.go_to = Some(self.end());
        }
    }

    /// The keys that move it, wherever they are typed.
    pub fn scroll_keys(&mut self, ui: &Ui) {
        for (key, lines, pages) in [(Key::PageUp, 0.0, -1.0), (Key::PageDown, 0.0, 1.0), (Key::ArrowUp, -1.0, 0.0), (Key::ArrowDown, 1.0, 0.0)] {
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, key)) {
                self.scroll(lines, pages);
                ui.ctx().request_repaint();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crew::history::Kind as RunKind;

    fn texts(out: &Output) -> Vec<&str> {
        out.lines().iter().map(|l| l.text.as_str()).collect()
    }
    fn run(text: &str) -> Run {
        let folder = tempfile::tempdir().unwrap();
        let pc = crew::pc::Pc::pretend(folder.path());
        Run::new(&pc, RunKind::Fixes, "2 done, 1 failed", text, "/logs/a.log")
    }

    #[test]
    fn a_path_is_shown_as_it_is() {
        let path = "/home/alex/My  Files/a very long folder name/and one more   of them/x";
        let lines = fitted(&format!("  {path}"), 40);
        let text = lines.iter().enumerate().map(|(n, line)| &line[if n == 0 { 2 } else { 4 }..]).collect::<Vec<_>>().join(" ");
        assert!(text == path && lines.len() > 1 && lines.iter().all(|line| line.chars().count() <= 40), "{lines:?}");
    }

    #[test]
    fn a_name_cannot_pretend_to_be_a_line() {
        assert_eq!(lines_of("a\rb\u{202e}c\u{2028}d\ne"), ["a\u{fffd}b\u{fffd}c\u{fffd}d", "e"]);
        assert_eq!(lines_of("Supprimer «\u{a0}x\u{a0}»\u{a0}?"), ["Supprimer «\u{a0}x\u{a0}»\u{a0}?"], "French has such spaces before many signs");
    }

    #[test]
    fn lines_are_broken_between_words() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("a-very-long-word x", 5), ["a-very-long-word", "x"]);
        assert_eq!(wrap("", 5), [""]);
    }

    #[test]
    fn what_a_question_is_about() {
        let mut out = Output::default();
        out.append("before");
        out.print("TITLE", &["These steps:".into(), "  1. One\n  2. Two".into(), Part::Warn("Careful.".into())]);
        assert_eq!(texts(&out), ["before", "", "TITLE", "", "These steps:", "  1. One", "  2. Two", "", "Careful."]);
        assert_eq!((out.lines()[2].kind, out.lines()[8].kind), (Kind::Mark, Kind::Warn));
        out.print("NEW", &[]);
        assert_eq!(texts(&out)[8..], ["Careful.", "", "NEW"]); // nothing goes away, as on a terminal
        out.print("", &[]);
        assert_eq!(out.lines().len(), 11);
    }

    /// The view goes to where the question is, also when that is above a display of many rows.
    #[test]
    fn a_question_above_what_a_program_draws() {
        let mut out = Output::default();
        let screen = out.open_screen();
        screen.feed(&("start\n".to_string() + &"row\n".repeat(40) + "\x1b[40A"));
        out.print("Close?", &["A step is still running.".into(), Part::Warn("Careful.".into())]);
        let first = out.go_to.unwrap();
        assert_eq!(texts(&out)[first - 1..first + 4], ["start", "Close?", "A step is still running.", "Careful.", "row"]);
        out.print("", &[]);
        assert_eq!(out.go_to, Some(out.end()));
    }

    #[test]
    fn a_question_fits_into_a_narrow_window() {
        let mut out = Output { letters: 32, ..Output::default() };
        out.append("before");
        let list = "  1. Remove packages that nothing needs\n  /home/someone/.cache/a-very-long-name/of-a-file\n  a      1 MB";
        out.print("TITLE", &["These steps will run, in this order:".into(), list.into()]);
        let narrow = [
            "before",
            "",
            "TITLE",
            "",
            "These steps will run, in this",
            "order:",
            "  1. Remove packages that",
            "    nothing needs",
            "  /home/someone/.cache/a-ver",
            "    y-long-name/of-a-file",
            "  a      1 MB",
        ];
        assert_eq!(texts(&out), narrow);
        out.letters = 100;
        out.fit();
        assert_eq!((out.lines().len(), out.lines()[4].text.as_str()), (8, "These steps will run, in this order:"));
        out.letters = 32;
        out.fit();
        assert_eq!(texts(&out), narrow);
        out.append("[y/N] y");
        out.letters = 100;
        out.fit();
        assert_eq!(out.lines().len(), narrow.len() + 1, "it stays now");
    }

    #[test]
    fn the_screen_of_the_steps_is_drawn_again_only_where_it_changed() {
        let mut out = Output::default();
        out.append("question");
        let screen = out.open_screen();
        screen.feed("one\n10%");
        out.paint();
        screen.feed("\r90%");
        out.append("a note");
        out.close_screen();
        assert_eq!(texts(&out)[..3], ["question", "", "one"]);
        assert!(texts(&out).contains(&"90%") && texts(&out).contains(&"a note") && !texts(&out).contains(&"10%"), "{:?}", texts(&out));
    }

    #[test]
    fn a_summary_stands_out_and_comes_once() {
        let mut out = Output::default();
        out.append("a step");
        let run = run("Needs you:\n  Restart the PC\nFreed 1 GB\n  FAILED  Trim");
        out.summary(&run, "SUMMARY");
        out.summary(&run, "SUMMARY");
        assert_eq!(texts(&out).iter().filter(|t| **t == "SUMMARY").count(), 1);
        let kinds: Vec<Kind> = out.lines()[2..].iter().map(|l| l.kind).collect();
        assert_eq!(kinds, [Kind::Mark, Kind::Mark, Kind::Warn, Kind::Warn, Kind::Calm, Kind::Fail, Kind::Calm, Kind::Calm]);
        assert_eq!(out.log(), Some("/logs/a.log"));
        out.append("another step");
        out.summary(&run, "SUMMARY");
        assert_eq!(texts(&out).iter().filter(|t| **t == "SUMMARY").count(), 2);
    }

    #[test]
    fn the_oldest_lines_go() {
        let mut out = Output::default();
        for n in 0..MOST + 5 {
            out.append(&n.to_string());
        }
        assert_eq!((out.lines().len(), out.lines()[0].text.as_str(), out.gone), (MOST, "5", 5));
        (0..30).for_each(|_| out.append(&"x".repeat(1_000_000)));
        assert_eq!((out.lines().len(), out.gone), (20, MOST + 5 + 30 - 20));
        let list = "  x\n".repeat(MOST + 10);
        out.print("LIST", &[list.into()]);
        assert!(out.lines().iter().any(|l| l.text == "LIST")); // however long it is
    }

    #[test]
    fn commands_and_what_came_back() {
        let mut out = Output::default();
        let line = |text: &str, kind| (text.to_string(), kind);
        out.typed(vec![line("== Checking", Kind::Mark), line("$ rpm -q a", Kind::Typed), line("a-1", Kind::Plain)]);
        out.typed(vec![line("== Next", Kind::Mark), line("$ rpm -q b", Kind::Typed)]);
        assert_eq!(texts(&out), ["== Checking", "$ rpm -q a", "a-1", "", "== Next", "$ rpm -q b"]);
        assert_eq!((out.lines()[1].kind, out.lines()[2].kind, out.lines()[4].kind), (Kind::Typed, Kind::Plain, Kind::Plain));
        let screen = out.open_screen();
        screen.typed("$ dnf upgrade", Style::Command, true);
        screen.feed("costs 5 $ or so\n");
        // it can't get into the middle of a line, and only looks like a command where it is one
        out.typed(vec![line("$ from a page", Kind::Typed), line("$ in an answer", Kind::Plain)]);
        out.print("", &["About it.".into(), Part::Warn("Careful.".into())]);
        out.print_for("OF THE JOB", &[], true);
        out.append_for("[y/N] y", false);
        assert_eq!(screen.for_log(), ["$ dnf upgrade", "costs 5 $ or so", "OF THE JOB"]);
        out.close_screen();
        let shown = ["", "$ dnf upgrade", "costs 5 $ or so", "$ from a page", "$ in an answer", "About it.", "Careful.", "OF THE JOB", "[y/N] y"];
        assert_eq!(texts(&out)[6..], shown);
        let kinds: Vec<Kind> = out.lines()[7..].iter().map(|l| l.kind).collect();
        assert_eq!(kinds, [Kind::Typed, Kind::Plain, Kind::Typed, Kind::Plain, Kind::Plain, Kind::Warn, Kind::Plain, Kind::Plain]);
    }

    #[test]
    fn a_word_or_a_line_is_chosen_at_once() {
        let mut out = Output::default();
        out.append("first\n$ rm '/home/alex/a b' /tmp/x-1.2:3");
        let mut at = |letter, whole| {
            out.choose_at((1, letter), whole);
            out.selected()
        };
        assert_eq!(at(3, false).unwrap(), "rm");
        assert_eq!(at(8, false).unwrap(), "/home/alex/a");
        assert_eq!(at(25, false).unwrap(), "/tmp/x-1.2:3");
        assert_eq!((at(4, false), at(500, false)), (None, None));
        assert_eq!(at(500, true).unwrap(), "$ rm '/home/alex/a b' /tmp/x-1.2:3");
        out.choose_at((7, 0), true);
        assert_eq!(out.selected().unwrap().len(), 34); // there is no such line
    }

    #[test]
    fn a_part_can_be_copied() {
        let mut out = Output::default();
        out.append("first\nsecond\nthird");
        out.chosen = Some(((2, 3), (0, 2)));
        assert_eq!(out.selected().unwrap(), "rst\nsecond\nthi");
        out.chosen = Some(((1, 1), (1, 1)));
        assert_eq!(out.selected(), None);
    }
}
