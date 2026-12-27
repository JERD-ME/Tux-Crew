// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! A list with columns. Only the lines that can be seen are drawn, so it can be long. Lines can open and show others below them; which ones
//! are there is up to the page.

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align, Color32, Key, Layout, Modifiers, Popup, PopupAnchor, PopupKind, Pos2, Rect, Role, ScrollArea, Sense, SetOpenCommand, Stroke, StrokeKind,
    Ui, Vec2, WidgetInfo, pos2, vec2,
};

use crate::kit;
use crate::look::{Shape, worn};

pub struct Column<'a> {
    pub name: &'a str,
    /// In points of the usual text size.
    wide: f32,
    /// Takes what is left over.
    rest: bool,
    right: bool,
}
impl<'a> Column<'a> {
    pub fn new(name: &'a str, wide: f32) -> Column<'a> {
        Column { name, wide, rest: false, right: false }
    }
    /// At least this wide, and as wide as there is room.
    pub fn rest(name: &'a str, least: f32) -> Column<'a> {
        Column { name, wide: least, rest: true, right: false }
    }
    /// For numbers, which end below each other.
    pub fn right(mut self) -> Self {
        self.right = true;
        self
    }
}

type Art<'a> = Box<dyn FnOnce(&Ui, Rect, Color32) + 'a>;

/// What stands in one column of a line.
#[derive(Default)]
pub struct Cell<'a> {
    text: String,
    dim: bool,
    shade: Option<Color32>,
    /// Room before the text, and what is drawn there.
    before: f32,
    art: Option<Art<'a>>,
    /// Drawn over the whole cell, below the text.
    ground: Option<Art<'a>>,
    /// More about it, for the mouse and for people who can't see it.
    tip: String,
    /// It takes the whole line, and the other columns stay empty.
    whole: bool,
}
impl<'a> Cell<'a> {
    pub fn new(text: impl Into<String>) -> Cell<'a> {
        Cell { text: text.into(), ..Cell::default() }
    }
    pub fn dim(mut self) -> Self {
        self.dim = true;
        self
    }
    /// A colour of its own, for text on a ground of its own.
    pub fn shade(mut self, shade: Color32) -> Self {
        self.shade = Some(shade);
        self
    }
    /// A sign before the text, this wide in points. It hears its place and the colour of the text.
    pub fn sign(mut self, wide: f32, art: impl FnOnce(&Ui, Rect, Color32) + 'a) -> Self {
        self.before = wide;
        self.art = Some(Box::new(art));
        self
    }
    /// What there is to say besides.
    pub fn tip(mut self, tip: impl Into<String>) -> Self {
        self.tip = tip.into();
        self
    }
    /// Only this one is drawn, as wide as the line: for a line above others that can be chosen, unlike a heading.
    pub fn whole(mut self) -> Self {
        self.whole = true;
        self
    }
    /// Something behind the text, such as a bar.
    pub fn ground(mut self, art: impl FnOnce(&Ui, Rect, Color32) + 'a) -> Self {
        self.ground = Some(Box::new(art));
        self
    }
}

/// How a line stands in the list.
#[derive(Clone, Copy, Default)]
pub struct Line {
    pub depth: u8,
    /// There are lines below it, and they are shown or not.
    pub open: Option<bool>,
    /// A heading in the list: only its first cell is drawn. It can only be reached if lines below it can be hidden.
    pub head: bool,
}
impl Line {
    fn is_fixed(self) -> bool {
        self.head && self.open.is_none()
    }
}

/// Up or down, by which column.
pub type Sort = (usize, bool);

/// What the user did.
#[derive(Default, Debug, PartialEq)]
pub struct Touched {
    pub chosen: Option<usize>,
    /// A double click, or Enter.
    pub entered: Option<usize>,
    /// This line should show what is below it, or not any more.
    pub turned: Option<(usize, bool)>,
    pub sort: Option<Sort>,
    /// Ctrl+C on the chosen line.
    copied: Option<usize>,
    /// The right mouse button.
    menu: Option<usize>,
}

type MenuOf<'a> = &'a mut dyn FnMut(&mut Ui, usize);
type TextOf<'a> = &'a dyn Fn(usize) -> String;

pub struct Table<'a> {
    name: &'a str,
    columns: &'a [Column<'a>],
    count: usize,
    chosen: Option<usize>,
    sort: Option<Sort>,
    reveal: bool,
    focus: bool,
    bare: bool,
    none: &'a str,
    line: Option<&'a dyn Fn(usize) -> Line>,
    menu: Option<MenuOf<'a>>,
    text: Option<TextOf<'a>>,
}

impl<'a> Table<'a> {
    /// name: what is listed, for people who can't see it. chosen: the line that is chosen now.
    pub fn new(name: &'a str, columns: &'a [Column<'a>], count: usize, chosen: Option<usize>) -> Table<'a> {
        Table { name, columns, count, chosen, sort: None, reveal: false, focus: false, bare: false, none: "", line: None, menu: None, text: None }
    }
    /// The heads of the columns can be pressed. The page sorts.
    pub fn sorted(mut self, sort: Sort) -> Self {
        self.sort = Some(sort);
        self
    }
    /// Scrolls to the line that is chosen.
    pub fn reveal(mut self, now: bool) -> Self {
        self.reveal = now;
        self
    }
    /// Takes the keyboard.
    pub fn take_keys(mut self, now: bool) -> Self {
        self.focus = now;
        self
    }
    /// Without the names of the columns, for a list with only one.
    pub fn bare(mut self) -> Self {
        self.bare = true;
        self
    }
    /// What stands there while the list is empty.
    pub fn none(mut self, words: &'a str) -> Self {
        self.none = words;
        self
    }
    pub fn lines(mut self, line: &'a dyn Fn(usize) -> Line) -> Self {
        self.line = Some(line);
        self
    }
    /// What the right mouse button shows for a line, besides copying it. It stays while the lines change their places, and hears where the
    /// line was when it opened.
    pub fn menu(mut self, menu: MenuOf<'a>) -> Self {
        self.menu = Some(menu);
        self
    }
    /// What is copied from a line. Otherwise that is what stands in it, with tabs, so that a table takes it apart.
    pub fn copied_as(mut self, text: TextOf<'a>) -> Self {
        self.text = Some(text);
        self
    }

    fn of(&self, n: usize) -> Line {
        self.line.map_or_else(Line::default, |line| line(n))
    }

    /// Takes the room that is left. cell: what stands in this line and this column.
    pub fn show<'c>(mut self, ui: &mut Ui, mut cell: impl FnMut(usize, usize) -> Cell<'c>) -> Touched {
        let look = worn(ui);
        let mut touched = Touched::default();
        let high = (look.line + look.px(6.0)).round();
        let gap = look.px(8.0);
        let mut wide: Vec<f32> = self.columns.iter().map(|c| look.px(c.wide).max(words(ui, c.name).x + gap * 2.0 + look.px(12.0))).collect();
        kit::framed(ui, 1.0, |ui| {
            let room = ui.available_width() - ui.spacing().scroll.allocated_width(); // the bar at the right covers nothing
            let left = (room - wide.iter().sum::<f32>()).max(0.0);
            let rests = self.columns.iter().filter(|c| c.rest).count().max(1) as f32;
            for (n, column) in self.columns.iter().enumerate().filter(|(_, c)| c.rest) {
                debug_assert!(column.rest);
                wide[n] += left / rests;
            }
            let whole = wide.iter().sum::<f32>().max(room);
            let id = ui.scope_id().with(self.name);
            let place = ui.available_rect_before_wrap();
            let keys = self.keys(ui, id, high, &mut touched);
            ScrollArea::horizontal().id_salt((self.name, "sideways")).auto_shrink(false).show(ui, |ui| {
                kit::sideways(ui);
                ui.set_width(whole);
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                if !self.bare {
                    self.heads(ui, &wide, high, gap, &mut touched);
                }
                if self.count == 0 && !self.none.is_empty() {
                    ui.add_space(look.px(6.0));
                    ui.horizontal(|ui| {
                        ui.add_space(gap);
                        kit::dim(ui, self.none);
                    });
                }
                let mut area = ScrollArea::vertical().id_salt(self.name).auto_shrink(false);
                let seen = ui.available_height();
                if let Some(at) = self.chosen.filter(|_| self.reveal || keys) {
                    let now = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(0.0);
                    let (top, low) = (at as f32 * high, (at + 1) as f32 * high);
                    if top < now {
                        area = area.vertical_scroll_offset(top);
                    } else if low > now + seen {
                        area = area.vertical_scroll_offset(low - seen);
                    }
                }
                let shown = area.show_rows(ui, high, self.count, |ui, range| {
                    for n in range {
                        self.one(ui, id, n, &wide, high, gap, &mut cell, &mut touched);
                    }
                });
                ui.data_mut(|d| d.insert_temp(id, shown.state.clamped_offset().y));
            });
            if ui.memory(|m| m.has_focus(id)) {
                kit::focused(ui, place); // over everything else that is drawn there
            }
            let mut text = |n: usize| self.text.map_or_else(|| self.written(n, &mut cell), |text| text(n));
            if let Some(n) = touched.copied {
                ui.ctx().copy_text(text(n));
            }
            let opened = touched.menu.map(|n| (n, text(n)));
            self.offers(ui, id.with("menu"), opened);
        });
        touched
    }

    /// All that stands in a line.
    fn written<'c>(&self, n: usize, cell: &mut impl FnMut(usize, usize) -> Cell<'c>) -> String {
        let head = self.of(n).head;
        let mut texts = vec![];
        for at in 0..self.columns.len() {
            let cell = cell(n, at);
            texts.push(cell.text);
            if head || cell.whole {
                break;
            }
        }
        texts.join("\t").trim_end().into()
    }

    /// The menu of a line belongs to the whole list: the line can go to another place meanwhile, or out of view.
    fn offers(&mut self, ui: &Ui, id: egui::Id, opened: Option<(usize, String)>) {
        let now = opened.as_ref().map(|_| SetOpenCommand::Bool(true));
        if let Some(line) = opened {
            ui.data_mut(|d| d.insert_temp(id, line));
        }
        let Some((n, text)) = ui.data(|d| d.get_temp::<(usize, String)>(id)) else { return };
        Popup::new(id, ui.ctx().clone(), PopupAnchor::PointerFixed, ui.layer_id())
            .kind(PopupKind::Menu)
            .layout(Layout::top_down_justified(Align::Min))
            .open_memory(now)
            .show(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if let Some(menu) = &mut self.menu {
                    menu(ui, n);
                }
                if kit::offer(ui, &crew::tr!("Copy"), true) {
                    ui.ctx().copy_text(text);
                }
            });
    }

    /// The whole list has the keyboard, because the line that is chosen can be out of view. True when another line was chosen.
    fn keys(&mut self, ui: &mut Ui, id: egui::Id, high: f32, touched: &mut Touched) -> bool {
        let place = ui.available_rect_before_wrap();
        let list = ui.interact(place, id, Sense::focusable_noninteractive());
        if self.focus {
            list.request_focus();
        }
        let (name, count) = (self.name, self.count);
        list.widget_info(|| WidgetInfo::labeled(Role::ListBox, ui.is_enabled(), name));
        if !list.has_focus() || count == 0 {
            return false;
        }
        ui.memory_mut(|m| {
            let filter = egui::EventFilter { vertical_arrows: true, horizontal_arrows: true, ..Default::default() };
            m.set_focus_lock_filter(id, filter);
        });
        let pressed = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        let page = ((place.height() / high) as isize - 2).max(1);
        let steps = [
            (Key::ArrowDown, 1),
            (Key::ArrowUp, -1),
            (Key::PageDown, page),
            (Key::PageUp, -page),
            (Key::Home, -(count as isize)),
            (Key::End, count as isize),
        ];
        let step: isize = steps.into_iter().filter(|(key, _)| pressed(*key)).map(|(_, by)| by).sum();
        if step != 0 {
            let from = self.chosen.map_or(if step > 0 { -1 } else { count as isize }, |n| n as isize);
            let clamp = |n: isize| n.clamp(0, count as isize - 1) as usize;
            let to = clamp(from + step);
            // over the headings, in the same direction, and back if there is nothing more
            let line = |n: &usize| !self.of(*n).is_fixed();
            let (up, down) = ((0..=to).rev().find(line), (to..count).find(line));
            let next = if step > 0 { down.or(up) } else { up.or(down) };
            if let Some(n) = next.filter(|n| Some(*n) != self.chosen) {
                (self.chosen, touched.chosen) = (Some(n), Some(n));
                return true;
            }
        }
        let Some(at) = self.chosen else { return false };
        let line = self.of(at);
        match (line.open, pressed(Key::ArrowLeft), pressed(Key::ArrowRight)) {
            (Some(true), true, _) => touched.turned = Some((at, false)),
            (Some(false), _, true) => touched.turned = Some((at, true)),
            (_, true, _) if line.depth > 0 => {
                let above = (0..at).rev().find(|n| self.of(*n).depth < line.depth);
                (self.chosen, touched.chosen) = (above, above);
                return above.is_some();
            }
            _ => {}
        }
        if pressed(Key::Enter) {
            touched.entered = Some(at);
        }
        if ui.input(|i| i.events.contains(&egui::Event::Copy)) {
            touched.copied = Some(at);
        }
        false
    }

    fn heads(&self, ui: &mut Ui, wide: &[f32], high: f32, gap: f32, touched: &mut Touched) {
        let look = worn(ui);
        let s = &look.shades;
        let (rect, _) = ui.allocate_exact_size(vec2(wide.iter().sum::<f32>().max(ui.available_width()), high), Sense::hover());
        ui.painter().rect_filled(rect, 0.0, s.raised);
        ui.painter().rect_filled(Rect::from_min_max(pos2(rect.left(), rect.bottom() - 1.0), rect.max), 0.0, s.line);
        let mut x = rect.left();
        for (n, column) in self.columns.iter().enumerate() {
            let place = Rect::from_min_size(pos2(x, rect.top()), vec2(wide[n], high));
            x += wide[n];
            let now = self.sort.filter(|s| s.0 == n).map(|s| s.1);
            let sense = if self.sort.is_some() { Sense::click() } else { Sense::hover() };
            let response = ui.interact(place, ui.scope_id().with((self.name, "head", n)), sense);
            if self.sort.is_some() {
                let state = match now {
                    Some(true) => crew::tr!("{name}, from low to high", name = column.name),
                    Some(false) => crew::tr!("{name}, from high to low", name = column.name),
                    None => column.name.to_string(),
                };
                response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), &state));
            }
            let ink = if (response.hovered() || response.has_focus()) && self.sort.is_some() { s.hi } else { s.dim };
            if response.has_focus() {
                ui.painter().rect_stroke(place.shrink(1.0), look.round(), Stroke::new(1.0, s.hi), StrokeKind::Inside);
            }
            let sign = if now.is_some() { look.px(14.0) } else { 0.0 };
            let inside = place.shrink2(vec2(gap, 0.0));
            put(ui, column.name, Rect::from_min_max(inside.min, pos2(inside.right() - sign, inside.bottom())), ink, column.right);
            if let Some(up) = now {
                arrow(ui, pos2(inside.right() - look.px(5.0), inside.center().y), look.px(9.0), up, ink);
            }
            if response.clicked() {
                // the other way round when it is pressed again. Numbers begin with the largest one
                touched.sort = Some((n, now.map_or(!column.right, |up| !up)));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn one<'c>(
        &mut self,
        ui: &mut Ui,
        id: egui::Id,
        n: usize,
        wide: &[f32],
        high: f32,
        gap: f32,
        cell: &mut impl FnMut(usize, usize) -> Cell<'c>,
        touched: &mut Touched,
    ) {
        let look = worn(ui);
        let s = &look.shades;
        let line = self.of(n);
        let (rect, _) = ui.allocate_exact_size(vec2(wide.iter().sum::<f32>().max(ui.available_width()), high), Sense::hover());
        // a list can change between press and release: then it isn't the same line, and nothing is chosen
        let mut first = Some(cell(n, 0));
        let own = id.with((n, first.as_ref().map(|cell| &cell.text)));
        let response = ui.interact(rect, own, if line.is_fixed() { Sense::hover() } else { Sense::CLICK });
        let chosen = self.chosen == Some(n);
        let ink = if chosen { s.ink } else { s.fg };
        if chosen {
            ui.painter().rect_filled(rect, if look.shape == Shape::Gnome { look.round() } else { 0.0 }, s.mark);
        } else if response.hovered() && !line.is_fixed() {
            ui.painter().rect_filled(rect, 0.0, s.fg.gamma_multiply(0.08));
        }
        let mut said = vec![];
        let mut cut = vec![];
        let mut x = rect.left();
        let step = look.px(16.0);
        for (at, column) in self.columns.iter().enumerate().take(if line.head { 1 } else { usize::MAX }) {
            let cell = first.take().filter(|_| at == 0).unwrap_or_else(|| cell(n, at));
            let whole = line.head || cell.whole;
            let mut place = Rect::from_min_size(pos2(x, rect.top()), vec2(if whole { rect.width() } else { wide[at] }, high));
            x += wide[at];
            if let Some(ground) = cell.ground {
                ground(ui, place, ink);
            }
            place = place.shrink2(vec2(gap, 0.0));
            if at == 0 && self.line.is_some() {
                place.min.x += f32::from(line.depth) * step;
                if let Some(open) = line.open {
                    kit::arrow(ui, pos2(place.left() + step / 2.0 - look.px(4.0), place.center().y), look.px(11.0), open, ink);
                }
                place.min.x += if line.is_fixed() { 0.0 } else { step };
            }
            if let Some(art) = cell.art {
                let before = look.px(cell.before);
                art(ui, Rect::from_min_size(place.min, vec2(before, high)), ink);
                place.min.x += before + look.px(4.0);
            }
            let shade = match cell.shade {
                Some(shade) => shade,
                None if chosen => s.ink,
                None if line.head => s.hi,
                None if cell.dim => s.dim,
                None => s.fg,
            };
            if put(ui, &cell.text, place, shade, column.right) {
                cut.push(cell.text.clone());
            }
            if !cell.text.is_empty() {
                said.push(cell.text);
            }
            if !cell.tip.is_empty() {
                cut.push(cell.tip.clone());
                said.push(cell.tip);
            }
            if whole {
                break;
            }
        }
        let role = if line.is_fixed() { Role::Label } else { Role::ListBoxOption };
        response.widget_info(|| WidgetInfo::selected(role, ui.is_enabled(), chosen, said.join(", ")));
        if line.is_fixed() {
            return;
        }
        if chosen {
            kit::is_chosen(ui, id, &response);
        }
        let on_arrow = |at: Pos2| line.head || at.x < rect.left() + gap + f32::from(line.depth + 1) * step;
        if response.clicked() || response.secondary_clicked() {
            ui.memory_mut(|m| m.request_focus(id));
            match (line.open, response.interact_pointer_pos()) {
                (Some(open), Some(at)) if on_arrow(at) && response.clicked() => touched.turned = Some((n, !open)),
                _ => touched.chosen = Some(n),
            }
        }
        if response.double_clicked() {
            touched.entered = Some(n);
        }
        if response.secondary_clicked() {
            touched.menu = Some(n);
        }
        if !cut.is_empty() {
            response.on_hover_text(cut.join("\n"));
        }
    }
}

fn words(ui: &Ui, text: &str) -> Vec2 {
    let font = worn(ui).font();
    ui.painter().layout_no_wrap(text.into(), font, Color32::PLACEHOLDER).size()
}

/// One line of text in its place, cut off with "…" if it is too long. True if it was.
fn put(ui: &Ui, text: &str, place: Rect, shade: Color32, right: bool) -> bool {
    if text.is_empty() || place.width() <= 0.0 {
        return false;
    }
    let mut job = LayoutJob::single_section(text.into(), TextFormat { font_id: worn(ui).font(), color: shade, ..TextFormat::default() });
    job.wrap = TextWrapping::truncate_at_width(place.width());
    let text = ui.painter().layout_job(job);
    let x = if right { place.right() - text.size().x } else { place.left() };
    let cut = text.elided;
    ui.painter().galley(pos2(x, place.center().y - text.size().y / 2.0).round(), text, shade);
    cut
}

fn arrow(ui: &Ui, middle: Pos2, size: f32, up: bool, shade: Color32) {
    let (far, near) = (size * 0.45, size * if up { -0.28 } else { 0.28 });
    let points = [vec2(-far, -near), vec2(far, -near), vec2(0.0, near * 1.3)].map(|p| middle + p).to_vec();
    ui.painter().add(egui::Shape::convex_polygon(points, shade, Stroke::NONE));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::look::{Look, fonts};
    use crate::picture::Stage;
    use crew::desk::Desk;
    use crew::pc::Pc;
    use crew::settings::Settings;
    use egui::{Context, Event, PointerButton};

    struct Rig {
        stage: Stage,
        chosen: Option<usize>,
        last: Touched,
        cells: usize,
    }
    impl Rig {
        fn new() -> Rig {
            let folder = tempfile::tempdir().unwrap();
            let pc = Pc::pretend(folder.path());
            let ctx = Context::default();
            let look = Look::of(&Settings::of(&pc), &Desk::default(), "KDE");
            ctx.set_fonts(fonts(&look, &Desk::default()));
            look.wear(&ctx);
            let mut rig = Rig { stage: Stage::new(ctx, 600.0, 400.0, 1.0), chosen: None, last: Touched::default(), cells: 0 };
            rig.frame(vec![]);
            rig.frame(vec![]);
            rig
        }
        fn frame(&mut self, events: Vec<Event>) {
            let (chosen, mut cells) = (self.chosen, 0);
            let mut last = Touched::default();
            let line = |n: usize| match n {
                0 => Line { head: true, ..Line::default() },
                1 => Line { open: Some(true), ..Line::default() },
                2 | 3 => Line { depth: 1, ..Line::default() },
                _ => Line::default(),
            };
            self.stage.frame(events, |ui| {
                cells = 0;
                let columns = [Column::rest("Name", 100.0), Column::new("Size", 80.0).right()];
                let table = Table::new("Files", &columns, 1000, chosen).sorted((1, false)).lines(&line);
                let now = table.show(ui, |n, at| {
                    cells += 1;
                    Cell::new(if at == 0 { format!("file {n}") } else { n.to_string() })
                });
                if now != Touched::default() {
                    last = now;
                }
            });
            self.cells = cells;
            if last.chosen.is_some() {
                self.chosen = last.chosen;
            }
            self.last = last;
        }
        fn click(&mut self, x: f32, y: f32) {
            let at = pos2(x, y);
            let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            self.frame(vec![Event::PointerMoved(at)]);
            self.frame(vec![button(true)]);
            self.frame(vec![button(false)]);
        }
        fn key(&mut self, key: Key) {
            self.frame(vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]);
        }
    }

    #[test]
    fn only_what_is_seen_is_drawn() {
        let rig = Rig::new();
        assert!(rig.cells > 10 && rig.cells < 80, "{}", rig.cells);
    }

    #[test]
    fn mouse_and_keyboard() {
        let mut rig = Rig::new();
        rig.click(200.0, 28.0 * 4.5);
        let first = rig.chosen.expect("a line was chosen");
        assert!((2..6).contains(&first), "{first}");
        rig.key(Key::ArrowDown);
        assert_eq!(rig.chosen, Some(first + 1));
        rig.key(Key::End);
        assert_eq!(rig.chosen, Some(999));
        rig.key(Key::Home);
        assert_eq!(rig.chosen, Some(1), "not the heading");
        rig.key(Key::ArrowUp);
        assert_eq!(rig.chosen, Some(1));
        rig.key(Key::ArrowLeft);
        assert_eq!(rig.last.turned, Some((1, false)));
        rig.key(Key::ArrowDown);
        rig.key(Key::ArrowLeft);
        assert_eq!(rig.chosen, Some(1), "from a line to the one above it");
        rig.key(Key::Enter);
        assert_eq!(rig.last.entered, Some(1));
    }

    #[test]
    fn the_heads_sort() {
        let mut rig = Rig::new();
        rig.click(570.0, 14.0);
        assert_eq!(rig.last.sort, Some((1, true)));
        rig.click(100.0, 14.0);
        assert_eq!(rig.last.sort, Some((0, true)));
    }
}
