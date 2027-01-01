// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Small parts that every page uses. Each looks right in both looks, can be used with the keyboard, and says its name to a screen reader.

use std::sync::Arc;

use crew::step::Mark;
use crew::tr;
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align, Align2, Color32, Galley, Id, Layout, Pos2, Rect, Response, RichText, Role, ScrollArea, Sense, Shape, Stroke, StrokeKind, TextEdit, Ui,
    UiBuilder, Vec2, WidgetInfo, pos2, vec2,
};

use crate::look::{Look, Shape as Corners, mark_word, worn};
use crate::search;

// ---------- text ----------

pub fn text(ui: &mut Ui, text: impl Into<String>) -> Response {
    ui.label(RichText::new(text))
}

/// A hint, less bright than the rest.
pub fn dim(ui: &mut Ui, text: impl Into<String>) -> Response {
    let shade = worn(ui).shades.dim;
    ui.label(RichText::new(text).color(shade))
}

pub fn title(ui: &mut Ui, text: impl Into<String>) -> Response {
    let look = worn(ui);
    let text = text.into();
    let response = ui.label(RichText::new(&text).font(look.strong()).color(look.shades.fg));
    search::met(ui, &response, &text, "");
    response
}

/// The text with each line broken where there is no more room.
fn laid(ui: &Ui, look: &Look, text: &str, shade: Color32, wide: f32) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(text.into(), TextFormat::simple(look.font(), shade));
    job.wrap.max_width = wide;
    ui.painter().layout_job(job)
}

/// The text in one line, with "…" at the end if there isn't enough room.
fn cut_off(ui: &Ui, look: &Look, text: &str, wide: f32) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(text.into(), TextFormat::simple(look.font(), Color32::PLACEHOLDER));
    job.wrap = TextWrapping::truncate_at_width(wide.max(0.0));
    ui.painter().layout_job(job)
}

// ---------- buttons ----------

/// What the mouse and the keyboard do with a part right now.
struct Touch {
    near: bool,
    pressed: bool,
    chosen: bool,
}

fn touch(response: &Response) -> Touch {
    Touch { near: response.hovered(), pressed: response.is_pointer_button_down_on(), chosen: response.has_focus() }
}

#[must_use = "a button must be shown"]
pub struct Button<'a> {
    text: &'a str,
    name: Option<&'a str>,
    small: bool,
    main: bool,
    on: Option<bool>,
    least: f32,
    most: f32,
}

/// A button with this text. It says what happens, and "…" at the end means that it asks before anything changes.
pub fn button(text: &str) -> Button<'_> {
    Button { text, name: None, small: false, main: false, on: None, least: 0.0, most: f32::INFINITY }
}

impl<'a> Button<'a> {
    /// For what stands next to something else, such as "Details" in a row.
    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }
    /// The one that most people come for.
    pub fn main(mut self) -> Self {
        self.main = true;
        self
    }
    /// One that stays pressed.
    pub fn on(mut self, on: bool) -> Self {
        self.on = Some(on);
        self
    }
    /// What a screen reader says, where the text alone would say too little, such as "Details" in ten rows.
    pub fn name(mut self, name: &'a str) -> Self {
        self.name = Some(name);
        self
    }

    /// At least this wide, for buttons below each other.
    pub fn least(mut self, wide: f32) -> Self {
        self.least = wide;
        self
    }

    fn padding(&self, look: &Look) -> Vec2 {
        let padding = if self.small { vec2(look.px(9.0), look.px(1.0)) } else { vec2(look.px(12.0), look.px(3.0)) };
        let padding = if look.shape == Corners::Gnome { padding + vec2(look.px(2.0), look.px(1.0)) } else { padding };
        padding + Vec2::splat(1.0)
    }

    fn size(&self, look: &Look, text: Vec2) -> Vec2 {
        let size = text + 2.0 * self.padding(look);
        vec2(size.x.max(self.least), size.y)
    }

    pub fn width(&self, ui: &Ui) -> f32 {
        let look = worn(ui);
        let text = laid(ui, &look, self.text, Color32::PLACEHOLDER, f32::INFINITY);
        self.size(&look, text.size()).x.round()
    }

    /// In a line that wraps it goes to the next one as a whole, and gets a second line of text where even that is too narrow.
    pub fn show(self, ui: &mut Ui) -> Response {
        self.fitted(ui).draw(ui)
    }

    fn draw(self, ui: &mut Ui) -> Response {
        let look = worn(ui);
        let room = self.most - 2.0 * self.padding(&look).x;
        let text = laid(ui, &look, self.text, Color32::PLACEHOLDER, room);
        let size = self.size(&look, text.size());
        let (rect, response) = ui.allocate_exact_size(size.round(), Sense::click());
        let enabled = ui.is_enabled();
        let name = self.name.unwrap_or(self.text);
        response.widget_info(|| match self.on {
            Some(on) => WidgetInfo::selected(Role::Button, enabled, on, name),
            None => WidgetInfo::labeled(Role::Button, enabled, name),
        });
        if ui.is_rect_visible(rect) {
            let (fill, edge, ink) = self.shades(&look, &touch(&response));
            let round = look.round();
            ui.painter().rect(rect, round, fill, edge, StrokeKind::Inside);
            ui.painter().galley_with_override_text_color((rect.center() - text.size() / 2.0).round(), text, ink);
        }
        search::met(ui, &response, self.text, name);
        response
    }

    /// Shown in any case, but it can only be pressed if `can`.
    pub fn show_if(self, ui: &mut Ui, can: bool) -> Response {
        let fitted = self.fitted(ui);
        ui.add_enabled_ui(can, |ui| fitted.draw(ui)).inner
    }

    fn fitted(mut self, ui: &mut Ui) -> Self {
        if ui.layout().is_vertical() {
            self.most = self.most.min(ui.available_width());
        }
        if !ui.layout().main_wrap() {
            return self;
        }
        let (at, all) = (ui.cursor(), ui.max_rect());
        let begun =
            if ui.layout().main_dir() == egui::Direction::RightToLeft { at.right() < all.right() - 1.0 } else { at.left() > all.left() + 1.0 };
        let wide = self.width(ui).min(self.most);
        if begun && wide > ui.available_size_before_wrap().x {
            ui.end_row();
        }
        if wide > all.width() {
            self.most = all.width();
        }
        self
    }

    fn shades(&self, look: &Look, now: &Touch) -> (Color32, Stroke, Color32) {
        let s = &look.shades;
        let on = self.on == Some(true);
        let between = |a: Color32, b: Color32, share: f32| a.lerp_to_gamma(b, share);
        let ground = if on || self.main { s.mark } else { s.button };
        let ink = if on || self.main { s.ink } else { s.fg };
        let ground = match look.shape {
            Corners::Gnome if !(on || self.main) => between(s.bg, s.fg, 0.10),
            _ => ground,
        };
        let fill = between(
            ground,
            s.fg,
            if now.pressed {
                0.18
            } else if now.near {
                0.07
            } else {
                0.0
            },
        );
        let edge = match look.shape {
            _ if now.chosen => Stroke::new(2.0, s.bar),
            Corners::Gnome => Stroke::NONE,
            _ if now.near => Stroke::new(1.0, s.bar),
            _ => Stroke::new(1.0, s.line),
        };
        (fill, edge, ink)
    }
}

// ---------- marks ----------

/// So wide that OK, INFO and LOOK stand in one column in every language.
pub fn mark_width(ui: &Ui, look: &Look) -> f32 {
    let of = |mark| laid(ui, look, &mark_word(mark), Color32::PLACEHOLDER, f32::INFINITY).size().x;
    ([Mark::Ok, Mark::Info, Mark::Warn].into_iter().map(of).fold(0.0, f32::max) + 12.0).ceil()
}

/// A boxed word such as OK or LOOK. None: an empty place, until there is something to say.
pub fn mark(ui: &mut Ui, mark: Option<Mark>) -> Response {
    let look = worn(ui);
    let word = mark.map(mark_word).unwrap_or_default();
    let (text, size) = mark_text(ui, &look, &word);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let Some(mark) = mark else { return response };
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, word.trim()));
    draw_mark(ui, &look, rect, mark, text);
    response
}

fn mark_text(ui: &Ui, look: &Look, word: &str) -> (Arc<Galley>, Vec2) {
    let font = egui::FontId::new((look.letters * 0.85).round(), look.strong().family);
    let text = ui.painter().layout_no_wrap(word.into(), font, Color32::PLACEHOLDER);
    let size = vec2(mark_width(ui, look).max(text.size().x + 10.0), look.line + 4.0).round();
    (text, size)
}

fn draw_mark(ui: &Ui, look: &Look, rect: Rect, mark: Mark, text: Arc<Galley>) {
    let s = &look.shades;
    let (fill, edge, ink) = match mark {
        Mark::Ok | Mark::Done => (Color32::TRANSPARENT, s.ok, s.ok),
        Mark::Info | Mark::Skip => (Color32::TRANSPARENT, s.line, s.dim),
        Mark::Warn => (s.warn, s.warn, s.on_warn),
        Mark::Fail => (s.fail, s.fail, s.on_fail),
    };
    ui.painter().rect(rect, look.round().min(4.0), fill, Stroke::new(1.0, edge), StrokeKind::Inside);
    ui.painter().galley_with_override_text_color((rect.center() - text.size() / 2.0).round(), text, ink);
}

/// A boxed word that says what something is, such as FOLDER. among: all that can stand there, so that they are equally wide.
pub fn tag(ui: &mut Ui, word: &str, among: &[String]) -> Response {
    boxed_word(ui, word, among, None)
}

/// The same with a dot in a color before the word, for what people know by its color. Without one, it is still as wide as those that have it.
pub fn tag_with(ui: &mut Ui, word: &str, among: &[String], dot: Option<Color32>) -> Response {
    boxed_word(ui, word, among, Some(dot))
}

/// dot: Some if there can be one.
fn boxed_word(ui: &mut Ui, word: &str, among: &[String], dot: Option<Option<Color32>>) -> Response {
    let look = worn(ui);
    let s = &look.shades;
    let font = egui::FontId::new((look.letters * 0.85).round(), look.strong().family);
    let wide = |words: &str| ui.painter().layout_no_wrap(words.into(), font.clone(), s.dim).size().x;
    let widest = among.iter().map(|w| wide(w)).fold(wide(word), f32::max);
    let (side, gap) = if dot.is_some() { (look.px(9.0), look.px(6.0)) } else { (0.0, 0.0) };
    let (rect, response) = ui.allocate_exact_size(vec2(widest + side + gap + look.px(14.0), look.line + 4.0).ceil(), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, word));
    ui.painter().rect_stroke(rect, look.round().min(4.0), Stroke::new(1.0, s.line), StrokeKind::Inside);
    let dot = dot.flatten();
    let middle = rect.center() + vec2(if dot.is_some() { (side + gap) / 2.0 } else { 0.0 }, 0.0);
    let drawn = ui.painter().text(middle, Align2::CENTER_CENTER, word, font, s.dim);
    if let Some(dot) = dot {
        let at = pos2(drawn.left() - gap - side / 2.0, rect.center().y);
        ui.painter().circle(at, side / 2.0, dot, Stroke::new(1.0, s.edge)); // some of them are hard to see on their own ground
    }
    response
}

// ---------- tick boxes ----------

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Tick,
    One,
}

fn draw_box(ui: &Ui, look: &Look, rect: Rect, kind: Kind, on: bool, now: &Touch) {
    let (s, p) = (&look.shades, ui.painter());
    let near = now.near || now.chosen;
    let edge = Stroke::new(if now.chosen { 2.0 } else { 1.0 }, if near || on { s.bar } else { s.edge });
    let round = if kind == Kind::One { rect.width() / 2.0 } else { look.round().min(4.0) };
    p.rect(rect, round, if on { s.bar } else { s.raised }, edge, StrokeKind::Inside);
    if on && kind == Kind::Tick {
        let at = |x: f32, y: f32| rect.min + vec2(x, y) * rect.width();
        p.add(Shape::line(vec![at(0.24, 0.52), at(0.43, 0.70), at(0.77, 0.30)], Stroke::new((rect.width() / 8.0).max(1.5), s.ink)));
    } else if on {
        p.circle_filled(rect.center(), rect.width() * 0.2, s.ink);
    }
}

/// between: room for a picture before the words, in points. What comes back with the box is where that is.
fn with_box(ui: &mut Ui, kind: Kind, on: bool, words: &str, between: f32) -> (Response, Rect) {
    let look = worn(ui);
    let side = (look.px(16.0) / 2.0).round() * 2.0;
    let gap = look.px(10.0);
    let before = side + gap + if between > 0.0 { between + gap } else { 0.0 };
    let text = laid(ui, &look, words, Color32::PLACEHOLDER, (ui.available_width() - before).max(look.px(40.0)));
    let first = text.rows.first().map_or(look.line, |r| r.height());
    let line = first.max(between);
    let down = 1.0 + ((line - first) / 2.0).round(); // a picture can be higher than the words
    let size = vec2(before + text.size().x, (text.size().y + down).max(side + 1.0).max(between + 1.0) + 1.0);
    let (rect, response) = ui.allocate_exact_size(size.ceil(), Sense::click());
    let which = if kind == Kind::Tick { Role::CheckBox } else { Role::RadioButton };
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::selected(which, enabled, on, words));
    if ui.is_rect_visible(rect) {
        let now = touch(&response);
        let square = Rect::from_min_size(pos2(rect.left(), rect.top() + 1.0 + ((line - side) / 2.0).round()), Vec2::splat(side));
        draw_box(ui, &look, square, kind, on, &now);
        ui.painter().galley_with_override_text_color(pos2(rect.left() + before, rect.top() + down), text, look.shades.fg);
    }
    search::met(ui, &response, words, "");
    let middle = pos2(rect.left() + side + gap + between / 2.0, rect.top() + 1.0 + line / 2.0);
    (response, Rect::from_center_size(middle, Vec2::splat(between)).round())
}

/// A tick box whose text goes on in the next line where there is no room.
pub fn tick(ui: &mut Ui, on: &mut bool, words: &str) -> Response {
    tick_with(ui, on, words, 0.0).0
}

/// The same with room for a picture before the words, so many points wide and high. It comes with the place for that.
pub fn tick_with(ui: &mut Ui, on: &mut bool, words: &str, picture: f32) -> (Response, Rect) {
    let (mut response, place) = with_box(ui, Kind::Tick, *on, words, picture);
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    (response, place)
}

/// A tick box next to something that has its own words. words: what it is for, for people who can't see that.
pub fn tick_only(ui: &mut Ui, on: &mut bool, words: &str) -> Response {
    let look = worn(ui);
    let side = (look.px(16.0) / 2.0).round() * 2.0;
    let (rect, mut response) = ui.allocate_exact_size(Vec2::splat(side), Sense::click());
    let (enabled, now) = (ui.is_enabled(), *on);
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, enabled, now, words));
    if ui.is_rect_visible(rect) {
        draw_box(ui, &look, rect, Kind::Tick, *on, &touch(&response));
    }
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.on_hover_text(words)
}

/// One of several, of which only one can be chosen.
pub fn one_of(ui: &mut Ui, chosen: bool, words: &str) -> Response {
    with_box(ui, Kind::One, chosen, words, 0.0).0
}

/// All of them, in columns where there is room. what: what is chosen here, because "Strong" says nothing by itself. Returns a new choice.
pub fn one_of_all(ui: &mut Ui, what: &str, chosen: usize, names: &[String], most: usize) -> Option<usize> {
    let look = worn(ui);
    let gap = look.px(24.0);
    let wide = |name: &String| laid(ui, &look, name, Color32::PLACEHOLDER, f32::INFINITY).size().x;
    let widest = (names.iter().map(wide).fold(0.0, f32::max) + look.px(28.0)).ceil().min(ui.available_width());
    let columns = (((ui.available_width() + gap) / (widest + gap)) as usize).clamp(1, most);
    let mut new = None;
    for (row, part) in names.chunks(columns).enumerate() {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for (n, name) in part.iter().enumerate() {
                let n = row * columns + n;
                let from = ui.cursor().left();
                let response = one_of(ui, n == chosen, name);
                let full = format!("{what}: {name}");
                response.widget_info(|| WidgetInfo::selected(Role::RadioButton, ui.is_enabled(), n == chosen, &full));
                search::met(ui, &response, &full, "");
                if response.clicked() && n != chosen {
                    new = Some(n);
                }
                // a gap at the end would make the page wider than the window
                let gap = if (n + 1).is_multiple_of(columns) { 0.0 } else { gap };
                ui.add_space((widest + gap - (ui.cursor().left() - from)).max(0.0));
            }
        });
    }
    new
}

/// Views of one page, with a button for each above them.
pub fn views(ui: &mut Ui, at: &mut usize, names: &[String]) {
    flow(ui, |ui| {
        for (n, name) in names.iter().enumerate() {
            let response = button(name).on(n == *at).show(ui);
            search::met_view(ui, name);
            if response.clicked() {
                *at = n;
            }
        }
    });
    ui.add_space(worn(ui).px(6.0));
}

// ---------- fields ----------

/// A line to write in.
pub fn entry(ui: &mut Ui, id: Id, text: &mut String, hint: &str, wide: f32) -> Response {
    let look = worn(ui);
    let hint_text = RichText::new(hint).color(look.shades.dim);
    let margin = egui::Margin::symmetric(look.px(8.0) as i8, look.px(3.0) as i8);
    let response = ui.add(TextEdit::singleline(text).id(id).hint_text(hint_text).desired_width(wide).margin(margin));
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::TextInput, ui.is_enabled(), hint);
        info.current_text_value = Some(text.clone());
        info
    });
    response
}

/// The same with a name of its own beside the hint, for those who can't see what stands before it.
pub fn named_entry(ui: &mut Ui, id: Id, text: &mut String, name: &str, hint: &str, wide: f32) -> Response {
    let response = entry(ui, id, text, hint, wide);
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::TextInput, ui.is_enabled(), name);
        info.current_text_value = Some(text.clone());
        info
    });
    response
}

/// Several lines to write in, as high as the room is for them. It scrolls when there is more.
pub fn pad(ui: &mut Ui, name: &str, text: &mut String, hint: &str, rows: usize) -> Response {
    let id = ui.make_persistent_id(name);
    pad_of(ui, id, name, text, hint, rows)
}

/// The same with an id of its own, for `forget`.
pub fn pad_of(ui: &mut Ui, id: Id, name: &str, text: &mut String, hint: &str, rows: usize) -> Response {
    let look = worn(ui);
    let line = ui.fonts_mut(|f| f.row_height(&look.fixed()));
    let frame = egui::Frame::new().fill(look.shades.raised).stroke(Stroke::new(1.0, look.shades.line)).corner_radius(look.round());
    let inside = |ui: &mut Ui| {
        ScrollArea::vertical().id_salt(id).auto_shrink([false, true]).max_height(rows as f32 * line + 4.0).show(ui, |ui| {
            let hint = RichText::new(hint).color(look.shades.dim);
            let field = TextEdit::multiline(text).id(id).font(look.fixed()).hint_text(hint).frame(egui::Frame::NONE);
            let field = field.desired_width(f32::INFINITY).desired_rows(rows).margin(egui::Margin::ZERO);
            let response = ui.vertical(|ui| ui.add(field)).inner; // in a row of its own, it would sit in the middle
            response.widget_info(|| {
                let mut info = WidgetInfo::labeled(Role::MultilineTextInput, ui.is_enabled(), name);
                info.current_text_value = Some(text.clone());
                info
            });
            response
        })
    };
    frame.inner_margin(egui::Margin::same(6)).show(ui, inside).inner.inner
}

/// The same for a password: only dots can be seen, also by a screen reader, and it can't be copied.
pub fn secret(ui: &mut Ui, id: Id, text: &mut String, name: &str, hint: &str, wide: f32) -> Response {
    let look = worn(ui);
    let hint = RichText::new(hint).color(look.shades.dim);
    let margin = egui::Margin::symmetric(look.px(8.0) as i8, look.px(3.0) as i8);
    let response = ui.add(TextEdit::singleline(text).id(id).password(true).hint_text(hint).desired_width(wide).margin(margin));
    response.widget_info(|| WidgetInfo::labeled(Role::PasswordInput, ui.is_enabled(), name));
    response
}

/// What could be brought back with Ctrl and Z in such a line is gone.
pub fn forget(ctx: &egui::Context, id: Id) {
    egui::text_edit::TextEditState::default().store(ctx, id);
}

/// The same as `choice`, shown in any case, but it can only be opened if `can`.
pub fn choice_if(ui: &mut Ui, can: bool, name: &str, chosen: &mut usize, names: &[String]) -> bool {
    // the part that is turned off doesn't see that it could go into the next line
    let begun = ui.layout().main_wrap() && ui.cursor().left() > ui.max_rect().left() + 1.0;
    if begun && widest(ui, names) + worn(ui).px(34.0) > ui.available_size_before_wrap().x {
        ui.end_row();
    }
    ui.add_enabled_ui(can, |ui| choice(ui, name, chosen, names)).inner
}

/// How wide the longest of these is.
fn widest(ui: &Ui, names: &[String]) -> f32 {
    names.iter().map(|name| wide(ui, name)).fold(0.0, f32::max)
}

/// A list that opens. The wheel of the mouse can't change it by accident, and closed, no key does. True when another one was chosen.
pub fn choice(ui: &mut Ui, name: &str, chosen: &mut usize, names: &[String]) -> bool {
    let look = worn(ui);
    let before = *chosen;
    let shown = names.get(before).map_or("…", String::as_str); // none of them, such as when a group has several
    let (small, padding) = (look.px(10.0), vec2(look.px(8.0), look.px(3.0)));
    let whole = laid(ui, &look, shown, Color32::PLACEHOLDER, f32::INFINITY);
    let room = widest(ui, names).min((ui.available_width() - small - 3.0 * padding.x).max(0.0)).ceil();
    let size = vec2(room + small + 3.0 * padding.x, whole.size().y + 2.0 * padding.y).ceil();
    let cut = whole.size().x > room + 1.0;
    let text = if cut { cut_off(ui, &look, shown, room) } else { whole }; // not over the arrow
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::ComboBox, enabled, name);
        info.current_text_value = Some(shown.into());
        info
    });
    let now = touch(&response);
    let open = egui::Popup::is_id_open(ui.ctx(), response.id.with("list"));
    let s = &look.shades;
    let (fill, edge) = button("").shades_of(&look, &now);
    ui.painter().rect(rect, look.round(), fill, edge, StrokeKind::Inside);
    ui.painter().with_clip_rect(rect.shrink(2.0)).galley_with_override_text_color(
        pos2(rect.left() + padding.x, rect.center().y - text.size().y / 2.0).round(),
        text,
        s.fg,
    );
    arrow(ui, pos2(rect.right() - padding.x - small / 2.0, rect.center().y), small, true, s.fg);
    let list = egui::Popup::menu(&response).id(response.id.with("list")).width(rect.width());
    if cut {
        response.clone().on_hover_text(shown);
    }
    let mut picked = false;
    list.show(|ui| {
        ScrollArea::vertical().max_height(look.px(420.0)).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (n, one) in names.iter().enumerate() {
                if row(ui, n == before, one, 0.0).clicked() {
                    (*chosen, picked) = (n, true);
                    ui.close();
                }
            }
        });
    });
    // whoever chose with the keyboard goes on from here
    if open && ui.input(|i| (picked || i.key_pressed(egui::Key::Escape)) && !i.pointer.any_click()) {
        response.request_focus();
    }
    *chosen != before
}

impl Button<'_> {
    fn shades_of(&self, look: &Look, now: &Touch) -> (Color32, Stroke) {
        let (fill, edge, _) = self.shades(look, now);
        (fill, edge)
    }
}

pub fn arrow(ui: &Ui, middle: Pos2, size: f32, opened: bool, shade: Color32) {
    let (far, near) = (size * 0.45, size * 0.28);
    let points = if opened {
        [vec2(-far, -near), vec2(far, -near), vec2(0.0, near * 1.3)]
    } else {
        [vec2(-near, -far), vec2(near * 1.3, 0.0), vec2(-near, far)]
    };
    ui.painter().add(Shape::convex_polygon(points.map(|p| middle + p).to_vec(), shade, Stroke::NONE));
}

/// Folds away what stands at the left of it, and brings it back: a small arrow in the middle of a strip that is as high as the window allows.
pub fn folds(ui: &mut Ui, place: Rect, folded: bool, name: &str) -> Response {
    let look = worn(ui);
    let place = Rect::from_center_size(place.center(), vec2(place.width(), look.px(56.0).min(place.height())));
    let response = ui.interact(place, ui.scope_id().with("folds"), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    let now = touch(&response);
    let s = &look.shades;
    let (fill, edge) = button("").shades_of(&look, &now);
    ui.painter().rect(place, look.round(), fill, edge, StrokeKind::Inside);
    let size = (place.width() * 0.8).min(look.px(12.0));
    let (far, near_it) = (size * 0.45, size * 0.28 * if folded { 1.0 } else { -1.0 });
    let points = [vec2(-near_it, -far), vec2(near_it * 1.3, 0.0), vec2(-near_it, far)].map(|p| place.center() + p).to_vec();
    ui.painter().add(Shape::convex_polygon(points, s.fg, Stroke::NONE));
    response.on_hover_text(name)
}

/// Tells a screen reader which line of a list is chosen. The keyboard stays at the list, or at the box that the list belongs to.
pub fn is_chosen(ui: &Ui, keyboard_at: Id, line: &Response) {
    let line = line.id;
    ui.ctx().accesskit_node_builder(line, |node| node.set_selected(true));
    if ui.memory(|m| m.has_focus(keyboard_at)) {
        ui.ctx().accesskit_node_builder(keyboard_at, |node| node.set_active_descendant(line.accesskit_id()));
    }
}

/// One line of a list, as wide as the list. before: free room at the left, for something that is drawn there.
pub fn row(ui: &mut Ui, chosen: bool, words: &str, before: f32) -> Response {
    tall_row(ui, chosen, words, before, 0.0)
}

/// One thing that a menu offers. True when it was picked, and the menu closes.
pub fn offer(ui: &mut Ui, words: &str, can: bool) -> bool {
    let picked = ui.add_enabled_ui(can, |ui| row(ui, false, words, 0.0)).inner.clicked();
    if picked {
        ui.close();
    }
    picked
}

/// How much room the whole text of such a line takes.
pub fn row_width(ui: &Ui, words: &str, before: f32) -> f32 {
    let look = worn(ui);
    laid(ui, &look, words, Color32::PLACEHOLDER, f32::INFINITY).size().x + before + 2.0 * look.px(6.0)
}

/// The same, and at least this high.
pub fn tall_row(ui: &mut Ui, chosen: bool, words: &str, before: f32, least: f32) -> Response {
    let look = worn(ui);
    let s = &look.shades;
    let padding = vec2(look.px(6.0), look.px(3.0));
    let text = laid(ui, &look, words, Color32::PLACEHOLDER, f32::INFINITY);
    // a menu asks first how much room it needs
    let all = if ui.is_sizing_pass() { before } else { ui.available_width() };
    let wide = all.max(if before == 0.0 { text.size().x + 2.0 * padding.x } else { 0.0 });
    let (rect, response) = ui.allocate_exact_size(vec2(wide, (text.size().y + 2.0 * padding.y).max(least)).round(), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::selected(Role::ListBoxOption, enabled, chosen, words));
    if ui.is_rect_visible(rect) {
        let now = touch(&response);
        let round = if look.shape == Corners::Gnome { look.round() } else { 0.0 };
        let ink = if chosen {
            ui.painter().rect_filled(rect, round, s.mark);
            s.ink
        } else if now.near {
            ui.painter().rect_filled(rect, round, s.fg.gamma_multiply(0.08));
            s.fg
        } else {
            s.fg
        };
        if now.chosen {
            ui.painter().rect_stroke(rect, round, Stroke::new(1.0, if chosen { s.ink } else { s.bar }), StrokeKind::Inside);
        }
        let at = pos2(rect.left() + padding.x + before, rect.center().y - text.size().y / 2.0).round();
        ui.painter().with_clip_rect(rect.intersect(ui.clip_rect())).galley_with_override_text_color(at, text, ink);
    }
    response
}

/// Something that was found, and below it where that is.
pub fn found(ui: &mut Ui, title: &str, place: &str, chosen: bool) -> Response {
    let look = worn(ui);
    let s = &look.shades;
    let padding = vec2(look.px(6.0), look.px(3.0));
    let wide = ui.available_width();
    let room = (wide - 2.0 * padding.x).max(look.px(60.0));
    let (ink, dim) = if chosen { (s.ink, s.ink) } else { (s.fg, s.dim) };
    let (title_text, place_text) = (laid(ui, &look, title, ink, room), laid(ui, &look, place, dim, room - look.px(10.0)));
    let high = title_text.size().y + place_text.size().y + 2.0 * padding.y;
    let (rect, response) = ui.allocate_exact_size(vec2(wide, high).round(), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::ListBoxOption, true, chosen, format!("{title}, {place}")));
    if chosen {
        ui.painter().rect_filled(rect, 0.0, s.mark);
    } else if response.hovered() || response.has_focus() {
        ui.painter().rect_stroke(rect, 0.0, Stroke::new(1.0, s.bar), StrokeKind::Inside);
    }
    let at = rect.min + padding;
    ui.painter().galley(at + vec2(look.px(10.0), title_text.size().y), place_text, dim);
    ui.painter().galley(at, title_text, ink);
    response
}

// ---------- tiles ----------

fn tile_texts(ui: &Ui, title: &str, words: &str, wide: f32) -> (Arc<Galley>, Arc<Galley>, Vec2) {
    let look = worn(ui);
    let padding = vec2(look.px(10.0), look.px(7.0));
    let room = wide - 2.0 * padding.x;
    let mut job = LayoutJob::single_section(title.into(), TextFormat::simple(look.strong(), Color32::PLACEHOLDER));
    job.wrap.max_width = room;
    (ui.painter().layout_job(job), laid(ui, &look, words, Color32::PLACEHOLDER, room), padding)
}

/// So much room a tile of this width needs, so that all in a row can be equally high.
pub fn tile_height(ui: &Ui, title: &str, words: &str, wide: f32) -> f32 {
    let look = worn(ui);
    let (title, words, padding) = tile_texts(ui, title, words, wide);
    (title.size().y + look.line + 4.0 + words.size().y.max(look.line) + 2.0 * padding.y + 2.0 * look.px(4.0)).ceil()
}

/// Something large to press that says how a part of the whole stands: its name, a mark, and some words.
pub fn tile(ui: &mut Ui, title: &str, state: Option<Mark>, words: &str, chosen: bool, size: Vec2) -> Response {
    let look = worn(ui);
    let s = &look.shades;
    let (title_text, words_text, padding) = tile_texts(ui, title, words, size.x);
    let (rect, response) = ui.allocate_exact_size(size.round(), Sense::click());
    let mark_words = state.map(mark_word).unwrap_or_default();
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, chosen, format!("{title}: {} {words}", mark_words.trim())));
    if ui.is_rect_visible(rect) {
        let now = touch(&response);
        let fill = if now.pressed || now.near { s.raised.lerp_to_gamma(s.fg, if now.pressed { 0.18 } else { 0.07 }) } else { s.raised };
        let edge = if chosen || now.chosen { Stroke::new(2.0, s.bar) } else { Stroke::new(1.0, s.line) };
        ui.painter().rect(rect, look.round(), fill, edge, StrokeKind::Inside);
        let mut at = rect.min + padding;
        let high = title_text.size().y;
        ui.painter().galley_with_override_text_color(at.round(), title_text, s.fg);
        at.y += high + look.px(4.0);
        if let Some(mark) = state {
            let (text, size) = mark_text(ui, &look, &mark_word(mark));
            draw_mark(ui, &look, Rect::from_min_size(at.round(), size), mark, text);
        }
        at.y += look.line + 4.0 + look.px(4.0);
        ui.painter().galley_with_override_text_color(at.round(), words_text, s.dim);
    }
    response
}

// ---------- boxes and lines ----------

#[derive(Clone, Copy, PartialEq)]
pub enum Edge {
    /// Around a list or a page.
    Plain,
    /// Around what can't be undone.
    Permanent,
    /// Around a question.
    Question,
    /// Around something that the user should read.
    Notice,
}

/// A box around some parts, as wide as the room there is.
pub fn boxed<R>(ui: &mut Ui, edge: Edge, inside: impl FnOnce(&mut Ui) -> R) -> R {
    let look = worn(ui);
    let s = &look.shades;
    let (stroke, fill) = match edge {
        Edge::Plain => (Stroke::new(1.0, s.line), Color32::TRANSPARENT),
        Edge::Permanent => (Stroke::new(3.0, s.fail), Color32::TRANSPARENT),
        Edge::Question => (Stroke::new(2.0, s.bar), s.raised),
        Edge::Notice => (Stroke::new(2.0, s.warn), Color32::TRANSPARENT),
    };
    let frame = egui::Frame::new().stroke(stroke).fill(fill).corner_radius(look.round()).inner_margin(egui::Margin::same(look.px(8.0) as i8));
    frame
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            inside(ui)
        })
        .inner
}

/// Around a list that has the keyboard.
pub fn focused(ui: &Ui, place: Rect) {
    let look = worn(ui);
    let edge = Stroke::new(1.0, look.shades.bar);
    ui.painter().rect_stroke(place, look.round(), edge, StrokeKind::Inside);
}

/// A box that fills the room it is in.
pub fn framed<R>(ui: &mut Ui, margin: f32, inside: impl FnOnce(&mut Ui) -> R) -> R {
    let look = worn(ui);
    let fill = if margin > 1.0 { Color32::TRANSPARENT } else { look.shades.raised };
    let frame = egui::Frame::new()
        .stroke(Stroke::new(1.0, look.shades.line))
        .fill(fill)
        .corner_radius(look.round())
        .inner_margin(egui::Margin::same(margin as i8));
    frame
        .show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            inside(ui)
        })
        .inner
}

/// What is in it keeps its names when something appears above it: a button that isn't the same any more forgets that it was pressed.
/// name: nothing else in the same `scope_id` may have it. Two with the same name would be one and the same for a click.
pub fn steady<R>(ui: &mut Ui, name: impl std::hash::Hash + std::fmt::Debug, inside: impl FnOnce(&mut Ui) -> R) -> R {
    let id = ui.scope_id().with(name).with("steady");
    ui.scope_builder(UiBuilder::new().scope_id(id), inside).inner
}

/// Something at the right end of a line, and the rest of the line before it. Where less than `least` would be left for the rest, the right part goes
/// below it. So nothing overlaps in a narrow window, with big letters or with long words. name: as in `steady`.
pub fn two_ends(ui: &mut Ui, name: impl std::hash::Hash + std::fmt::Debug, least: f32, left: impl FnOnce(&mut Ui), right: impl FnOnce(&mut Ui)) {
    let id = ui.scope_id().with(name);
    steady(ui, id, |ui| both_ends(ui, id, least, left, right));
}

fn both_ends(ui: &mut Ui, id: egui::Id, least: f32, left: impl FnOnce(&mut Ui), right: impl FnOnce(&mut Ui)) {
    let needed = ui.data(|d| d.get_temp::<f32>(id)); // how wide the right part was in the last frame
    let room = ui.available_width();
    let seen = if needed.is_none_or(|n| n == 0.0 || room - n - ui.spacing().item_spacing.x >= least) {
        ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
            let edge = ui.max_rect().right();
            right(ui);
            let wide = edge - ui.cursor().right();
            ui.with_layout(Layout::top_down(Align::LEFT), left);
            wide
        })
        .inner
    } else {
        ui.scope(left);
        let size = vec2(room, ui.spacing().interact_size.y);
        let order = Layout::right_to_left(Align::TOP).with_main_wrap(true); // the same one as beside it
        let shown = ui.allocate_ui_with_layout(size, order, |ui| {
            right(ui);
            ui.max_rect().right() - ui.min_rect().left()
        });
        let shown = shown.inner;
        needed.filter(|n| *n >= shown).unwrap_or(shown)
    };
    if needed != Some(seen) {
        ui.data_mut(|d| d.insert_temp(id, seen));
        ui.ctx().request_discard("the width of the right part has changed");
    }
}

/// Side by side, and in more lines where there is no room: some languages need long words, and some people big letters.
pub fn flow<R>(ui: &mut Ui, inside: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal_wrapped(inside).inner
}

/// A hint at the end of a `flow`: below the rest where it has no room beside it.
pub fn note(ui: &mut Ui, words: &str) {
    if wide(ui, words) > ui.available_size_before_wrap().x {
        ui.end_row();
    }
    dim(ui, words);
}

/// How wide a text in one line is.
pub fn wide(ui: &Ui, words: &str) -> f32 {
    laid(ui, &worn(ui), words, Color32::PLACEHOLDER, f32::INFINITY).size().x
}

/// Parts that stay next to each other in a `flow`, such as a word and the list that it is about. Only where a whole line is too short for them,
/// the list comes below the word.
pub fn together<R>(ui: &mut Ui, name: impl std::hash::Hash + std::fmt::Debug, inside: impl FnOnce(&mut Ui) -> R) -> R {
    let id = ui.scope_id().with(name);
    let needed = ui.data(|d| d.get_temp::<f32>(id)); // how wide they were in the last frame
    let begun = ui.cursor().left() > ui.max_rect().left() + 1.0;
    // first in a line of their own: some parts take less room where there is little, and would never get a line then
    if begun && needed.is_none_or(|n| n > ui.available_size_before_wrap().x) {
        ui.end_row();
    }
    let shown = ui.horizontal_wrapped(inside);
    let took = shown.response.rect.size();
    let wide = if took.y > worn(ui).px(36.0) { f32::INFINITY } else { took.x }; // in several lines: they need one of their own
    if needed != Some(wide) {
        ui.data_mut(|d| d.insert_temp(id, wide));
        ui.ctx().request_discard("the width of parts that belong together has changed");
    }
    shown.inner
}

/// A thin line from one side to the other.
pub fn rule(ui: &mut Ui) {
    let look = worn(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, look.shades.line);
}

/// The gap between two places, which can be moved up and down, with the mouse or the arrows. Where it wants to be now.
pub fn handle(ui: &Ui, name: &str, words: &str, place: Rect) -> Option<f32> {
    let look = worn(ui);
    let response = ui.interact(place, ui.scope_id().with(name), Sense::DRAG | Sense::FOCUSABLE);
    response.widget_info(|| WidgetInfo::labeled(Role::Splitter, true, words));
    if response.hovered() || response.dragged() || response.has_focus() {
        if !response.has_focus() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }
        ui.painter().rect_filled(Rect::from_center_size(place.center(), vec2(place.width(), 2.0)), 0.0, look.shades.fg);
    }
    if response.has_focus() {
        let filter = egui::EventFilter { vertical_arrows: true, ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(response.id, filter));
        let pressed = |key| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));
        let by = f32::from(i8::from(pressed(egui::Key::ArrowDown)) - i8::from(pressed(egui::Key::ArrowUp)));
        if by != 0.0 {
            return Some(place.center().y + by * look.line);
        }
    }
    response.interact_pointer_pos().filter(|_| response.dragged()).map(|at| at.y)
}

/// share: how much is done, from 0 to 1. None: something is at work, and nobody knows for how long.
pub fn progress(ui: &mut Ui, share: Option<f32>, wide: f32) {
    let look = worn(ui);
    let s = &look.shades;
    let (rect, response) = ui.allocate_exact_size(vec2(wide, look.px(8.0)), Sense::hover());
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::ProgressIndicator, true, tr!("Progress"));
        info.value = share.map(|s| f64::from(s) * 100.0);
        info
    });
    let part = |from: f32, to: f32| {
        Rect::from_min_max(pos2(rect.left() + rect.width() * from, rect.top()), pos2(rect.left() + rect.width() * to, rect.bottom()))
    };
    let round = rect.height() / 2.0;
    ui.painter().rect(rect, round, s.line, Stroke::new(0.0, s.fg), StrokeKind::Inside);
    match share {
        Some(share) => {
            ui.painter().rect_filled(part(0.0, share.clamp(0.0, 1.0)), round, s.bar);
        }
        None => {
            let steps = 12.0;
            let at = ((ui.input(|i| i.time) * 5.0) as f32 % (2.0 * steps - 2.0)).floor();
            let at = if at >= steps { 2.0 * steps - 2.0 - at } else { at } / steps;
            ui.painter().rect_filled(part(at, at + 1.0 / steps), round, s.bar);
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
        }
    }
}

/// A page that scrolls when it is higher than its room.
pub fn scroll<R>(ui: &mut Ui, name: &str, inside: impl FnOnce(&mut Ui) -> R) -> R {
    ScrollArea::vertical().id_salt(name).auto_shrink(false).show(ui, inside).inner
}

/// Said by a part that can be moved sideways: text may go on beyond its edge there, and nowhere else. An empty shape, for `Stage::cut_off`.
pub fn sideways(ui: &Ui) {
    ui.painter().add(Shape::Vec(vec![]));
}

/// What a program printed: it can be selected and copied, and scrolls when it has more than `most` lines.
pub fn printed(ui: &mut Ui, name: &str, words: &str, most: usize) {
    printed_from(ui, name, words, most, false);
}

/// The same. end: what came last is in view.
pub fn printed_from(ui: &mut Ui, name: &str, words: &str, most: usize, end: bool) {
    paper(ui, name, words, words.lines().count().clamp(1, most) as f32, ScrollArea::both().auto_shrink([false, true]).stick_to_bottom(end), true);
}

/// The same for something to read: long lines go on in the next one.
pub fn told(ui: &mut Ui, name: &str, words: &str, most: usize) {
    paper(ui, name, words, most as f32, ScrollArea::vertical().auto_shrink([false, true]), false);
}

fn paper(ui: &mut Ui, name: &str, words: &str, rows: f32, area: ScrollArea, across: bool) {
    let look = worn(ui);
    let line = ui.fonts_mut(|f| f.row_height(&look.fixed()));
    egui::Frame::new()
        .fill(look.shades.raised)
        .stroke(Stroke::new(1.0, look.shades.line))
        .inner_margin(egui::Margin::same(6))
        .corner_radius(look.round())
        .show(ui, |ui| {
            area.id_salt(name).max_height(rows * line + 4.0).show(ui, |ui| {
                if across {
                    sideways(ui);
                }
                let (mut shown, look) = (words, &look);
                let field = TextEdit::multiline(&mut shown).font(look.fixed()).frame(egui::Frame::NONE).desired_width(f32::INFINITY).desired_rows(1);
                ui.add(field.margin(egui::Margin::ZERO)).widget_info(|| {
                    let mut info = WidgetInfo::labeled(Role::MultilineTextInput, true, name);
                    info.current_text_value = Some(words.into());
                    info
                });
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::look::fonts;
    use crate::picture::Stage;
    use crew::desk::Desk;
    use crew::pc::Pc;
    use crew::settings::Settings;

    /// egui numbers what has no name of its own by what was drawn before it, and a click only counts if the button has the same one at its end.
    #[test]
    fn a_button_stays_the_same_when_a_line_appears_above_it() {
        let folder = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let look = Look::of(&Settings::of(&Pc::pretend(folder.path())), &Desk::default(), "KDE");
        ctx.set_fonts(fonts(&Desk::default()));
        look.wear(&ctx);
        for wide in [600.0, 150.0] {
            let mut stage = Stage::new(ctx.clone(), wide, 300.0, 1.0);
            let mut ids = |line: bool| {
                let mut found = None;
                stage.frame(vec![], |ui| {
                    if line {
                        text(ui, "What was looked up meanwhile");
                    }
                    let note = |ui: &mut Ui| drop(line.then(|| text(ui, "A note")));
                    let mut both = [None, None];
                    two_ends(ui, "low", 120.0, note, |ui| both[0] = Some(button("Close…").show(ui).id));
                    steady(ui, "buttons", |ui| flow(ui, |ui| both[1] = Some(button("Restart…").show(ui).id)));
                    found = Some(both);
                });
                found.unwrap()
            };
            ids(false);
            assert_eq!(ids(false), ids(true), "{wide}");
        }
    }

    #[test]
    fn a_list_keeps_its_room_next_to_a_long_word() {
        let folder = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let look = Look::of(&Settings::of(&Pc::pretend(folder.path())), &Desk::default(), "KDE");
        ctx.set_fonts(fonts(&Desk::default()));
        look.wear(&ctx);
        let words = "Get one of the many tools that help games:";
        // how wide the list is, whether it is below the words, and whether both are below what stands before them
        let drawn = |wide: f32, can: bool| {
            let mut stage = Stage::new(ctx.clone(), wide, 300.0, 1.0);
            let mut found = (0.0, false, false);
            (0..4).for_each(|_| {
                stage.frame(vec![], |ui| {
                    flow(ui, |ui| {
                        let before = button("Rescan").show(ui).rect;
                        together(ui, "tool", |ui| {
                            let left = text(ui, words).rect;
                            choice_if(ui, can, "Tool", &mut 0, &["The first one of them".into()]);
                            let list = ui.min_rect();
                            found = (list.right(), list.bottom() > left.bottom() + 9.0, left.top() > before.bottom());
                        });
                    });
                });
            });
            found
        };
        for can in [true, false] {
            let (whole, below, new_line) = drawn(900.0, can);
            assert!(!below && !new_line);
            assert!(whole > 400.0, "{whole}");
            let (right, below, new_line) = drawn(whole - 20.0, can);
            assert!(!below && new_line && right < whole - 20.0, "{right} {below} {new_line}");
            let (right, below, new_line) = drawn(330.0, can);
            assert!(below && new_line && right <= 330.0, "{right} {below} {new_line}");
        }
    }
}
