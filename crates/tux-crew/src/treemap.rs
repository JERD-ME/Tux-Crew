// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! A map of a disk: each folder and file is a box, as large as the space it takes. A click on a folder goes into it.

use crew::bigfiles::{Entry, SMALL};
use crew::text::human;
use crew::tr;
use egui::{Align2, Color32, Id, Pos2, Rect, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};

use crate::kit::{self, button};
use crate::look::{Look, worn};

/// Boxes with less than this on a side say nothing, so they are drawn together with the rest (points).
const LEAST: f32 = 13.0;

pub struct Map {
    top: Entry,
    /// The folder that is shown, by the numbers of those around it.
    way: Vec<usize>,
    /// The file that was clicked, by its number in there.
    chosen: Option<usize>,
}

/// Divides a place among these sizes, the largest first, so that the boxes are as close to squares as they can be.
pub fn divide(sizes: &[f32], place: Rect) -> Vec<Rect> {
    let whole: f32 = sizes.iter().sum();
    let mut boxes = Vec::with_capacity(sizes.len());
    if whole <= 0.0 || place.width() <= 0.0 || place.height() <= 0.0 {
        return sizes.iter().map(|_| Rect::from_min_size(place.min, vec2(0.0, 0.0))).collect();
    }
    let areas: Vec<f32> = sizes.iter().map(|size| size / whole * place.area()).collect();
    let mut left = place;
    let mut from = 0;
    while from < areas.len() {
        let side = left.width().min(left.height()).max(0.001);
        // the longest side of a box to its shortest, for the worst one in a row
        let worst = |row: &[f32]| {
            let sum: f32 = row.iter().sum();
            row.iter().map(|a| (side * side * a / (sum * sum)).max(sum * sum / (side * side * a.max(0.001)))).fold(0.0, f32::max)
        };
        let mut to = from + 1;
        while to < areas.len() && worst(&areas[from..=to]) <= worst(&areas[from..to]) {
            to += 1;
        }
        let row = &areas[from..to];
        let deep = row.iter().sum::<f32>() / side;
        let lying = left.width() >= left.height(); // then the row stands at the left
        let mut at = if lying { left.top() } else { left.left() };
        for area in row {
            let long = area / deep.max(0.001);
            boxes.push(if lying {
                Rect::from_min_size(pos2(left.left(), at), vec2(deep, long))
            } else {
                Rect::from_min_size(pos2(at, left.top()), vec2(long, deep))
            });
            at += long;
        }
        if lying {
            left.min.x += deep;
        } else {
            left.min.y += deep;
        }
        from = to;
    }
    boxes
}

/// What of a folder isn't in the list of its largest entries.
fn rest(e: &Entry) -> u64 {
    e.size.saturating_sub(e.inside.iter().map(|e| e.size).sum())
}

/// What is inside, the largest first, and the rest last (None).
fn parts(e: &Entry) -> Vec<(Option<usize>, u64)> {
    let mut all: Vec<(Option<usize>, u64)> = e.inside.iter().enumerate().map(|(n, e)| (Some(n), e.size)).filter(|(_, size)| *size > 0).collect();
    all.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
    if rest(e) >= SMALL || all.is_empty() && rest(e) > 0 {
        all.push((None, rest(e)));
    }
    all
}

/// The parts that are large enough to be seen in this place, with their boxes. The others become one box without a name.
fn laid_out(e: &Entry, place: Rect) -> Vec<(Option<usize>, u64, Rect)> {
    let all = parts(e);
    let whole: u64 = all.iter().map(|(_, size)| size).sum();
    let least = f64::from(LEAST * LEAST) / f64::from(place.area().max(1.0)) * whole as f64;
    let (seen, small): (Vec<_>, Vec<_>) = all.into_iter().partition(|(n, size)| n.is_some() && *size as f64 >= least);
    let small: u64 = small.iter().map(|(_, size)| size).sum();
    let mut seen = seen;
    if small > 0 {
        seen.push((None, small));
    }
    let boxes = divide(&seen.iter().map(|(_, size)| *size as f32).collect::<Vec<_>>(), place);
    seen.into_iter().zip(boxes).map(|((n, size), place)| (n, size, place)).collect()
}

fn mixed(a: Color32, b: Color32, share: f32) -> Color32 {
    let one = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * share) as u8;
    Color32::from_rgb(one(a.r(), b.r()), one(a.g(), b.g()), one(a.b(), b.b()))
}

impl Map {
    pub fn new(top: Entry) -> Map {
        Map { top, way: vec![], chosen: None }
    }

    /// The folder that is shown.
    pub fn here(&self) -> &Entry {
        self.way.iter().fold(&self.top, |e, n| e.inside.get(*n).unwrap_or(e))
    }

    /// The file that was clicked, or else the folder that is shown.
    pub fn entry(&self) -> &Entry {
        let here = self.here();
        self.chosen.and_then(|n| here.inside.get(n)).unwrap_or(here)
    }

    /// The way to the folder that is shown, each part of it a button.
    fn trail(&mut self, ui: &mut Ui, first: &str) {
        let mut names = vec![first.to_string()];
        let mut e = &self.top;
        for n in &self.way {
            let Some(next) = e.inside.get(*n) else { break };
            e = next;
            names.push(e.name());
        }
        let last = names.len() - 1;
        kit::flow(ui, |ui| {
            if ui.add_enabled_ui(last > 0, |ui| button(&tr!("Up")).small().show(ui)).inner.clicked() {
                self.way.pop();
                self.chosen = None;
            }
            for (n, name) in names.iter().enumerate() {
                let words = tr!("Show {name}", name);
                if button(name).small().on(n == last).name(&words).show(ui).clicked() && n < last {
                    self.way.truncate(n);
                    self.chosen = None;
                }
            }
        });
    }

    /// Draws it into all the room that there is. first: what the whole is called.
    pub fn show(&mut self, ui: &mut Ui, first: &str) {
        self.trail(ui, first);
        let place = ui.available_rect_before_wrap();
        if place.width() < 40.0 || place.height() < 40.0 {
            return;
        }
        ui.allocate_rect(place, Sense::hover());
        let look = worn(ui);
        let place = place.shrink(1.0);
        ui.painter().rect_stroke(place, look.round(), Stroke::new(1.0, look.shades.line), StrokeKind::Outside);
        let mut wanted = None;
        let here = self.here();
        for (n, size, part) in laid_out(here, place) {
            let Some(n) = n else {
                let words = tr!("Smaller files and folders");
                self::label(ui, &look, part, &words, size, look.shades.dim);
                ui.painter().rect_stroke(part.shrink(1.0), 0.0, Stroke::new(1.0, look.shades.line), StrokeKind::Inside);
                continue;
            };
            let entry = &here.inside[n];
            let id = Id::unique(("map", &entry.path));
            let response = ui.interact(part, id, Sense::click());
            let name = named(entry);
            response.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("{name}, {}", human(size))));
            let hot = response.hovered() || response.has_focus() || self.chosen == Some(n);
            draw(ui, &look, entry, part, hot);
            if response.clicked() {
                wanted = Some(n);
            }
            response.on_hover_text(format!("{name}\n{}", human(size)));
        }
        if let Some(n) = wanted {
            if here.inside[n].inside.is_empty() {
                self.chosen = Some(n);
            } else {
                self.way.push(n);
                self.chosen = None;
            }
        }
    }
}

fn named(e: &Entry) -> String {
    let mut name = e.name();
    if e.folder && !name.ends_with('/') {
        name.push('/');
    }
    name
}

/// A box, its name, and in a folder with room for it also what is inside.
fn draw(ui: &Ui, look: &Look, e: &Entry, part: Rect, hot: bool) {
    let part = part.shrink(1.0);
    let shade = look.graph(Some(crew::loads::Kind::Disk));
    let ground = look.shades.raised;
    let fill = mixed(
        ground,
        shade,
        if hot {
            0.45
        } else if e.folder {
            0.14
        } else {
            0.26
        },
    );
    let painter = ui.painter();
    painter.rect(part, 0.0, fill, Stroke::new(if hot { 2.0 } else { 1.0 }, shade), StrokeKind::Inside);
    let line = ui.fonts_mut(|f| f.row_height(&look.font()));
    let written = label(ui, look, part, &named(e), e.size, look.shades.fg);
    let inside = Rect::from_min_max(part.min + vec2(4.0, if written { line + 6.0 } else { 4.0 }), part.max - vec2(4.0, 4.0));
    if e.inside.is_empty() || inside.width() < 5.0 * LEAST || inside.height() < 3.0 * LEAST {
        return;
    }
    for (n, _, place) in laid_out(e, inside) {
        let folder = n.is_some_and(|n| e.inside[n].folder);
        let fill = if n.is_none() { Color32::TRANSPARENT } else { mixed(ground, shade, if folder { 0.2 } else { 0.34 }) };
        painter.rect(place.shrink(1.0), 0.0, fill, Stroke::new(1.0, mixed(ground, shade, 0.55)), StrokeKind::Inside);
        if let Some(n) = n.filter(|_| place.width() > 90.0 && place.height() > line + 6.0) {
            let own = &e.inside[n];
            cut(ui, look, place, &named(own), look.shades.fg);
        }
    }
}

/// The name in the corner of a box, and its size behind it or below it. False: there is no room for it.
fn label(ui: &Ui, look: &Look, part: Rect, name: &str, size: u64, shade: Color32) -> bool {
    let line = ui.fonts_mut(|f| f.row_height(&look.font()));
    if part.width() < 34.0 || part.height() < line + 4.0 {
        return false;
    }
    let size = human(size);
    let width = |text: &str| ui.painter().layout_no_wrap(text.into(), look.font(), shade).size().x;
    let whole = format!("{name}  {size}");
    if width(&whole) + 10.0 <= part.width() {
        cut(ui, look, part, &whole, shade);
    } else {
        cut(ui, look, part, name, shade);
    }
    true
}

/// Writes into the upper left corner, and leaves out what has no room.
fn cut(ui: &Ui, look: &Look, part: Rect, text: &str, shade: Color32) {
    let painter = ui.painter().with_clip_rect(part.shrink(3.0).intersect(ui.clip_rect()));
    let width = |text: &str| painter.layout_no_wrap(text.into(), look.font(), shade).size().x;
    let room = part.width() - 10.0;
    let mut shown = text.to_string();
    if width(text) > room {
        let letter = (width(text) / text.chars().count().max(1) as f32).max(1.0);
        let most = ((room / letter) as usize).saturating_sub(1);
        shown = text.chars().take(most).collect::<String>() + "…";
        if most < 2 {
            return;
        }
    }
    painter.text(Pos2::new(part.left() + 5.0, part.top() + 3.0), Align2::LEFT_TOP, shown, look.font(), shade);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boxes_are_as_large_as_what_they_stand_for() {
        let place = Rect::from_min_size(pos2(10.0, 20.0), vec2(600.0, 400.0));
        let sizes = [600.0, 600.0, 400.0, 300.0, 200.0, 200.0, 100.0];
        let boxes = divide(&sizes, place);
        assert_eq!(boxes.len(), sizes.len());
        for (size, one) in sizes.iter().zip(&boxes) {
            assert!((one.area() - size * 100.0).abs() < 1.0, "{size} {one:?}");
            assert!(place.expand(0.01).contains_rect(*one));
            assert!(one.width() / one.height() < 4.0 && one.height() / one.width() < 4.0, "{one:?}");
        }
        for (n, one) in boxes.iter().enumerate() {
            assert!(
                boxes[n + 1..]
                    .iter()
                    .all(|other| one.shrink(0.05).intersect(other.shrink(0.05)).area() <= 0.0 || !one.shrink(0.05).intersects(other.shrink(0.05)))
            );
        }
        assert_eq!(divide(&[], place).len(), 0);
        assert_eq!(divide(&[0.0, 0.0], place)[1].area(), 0.0);
        assert_eq!(divide(&[1.0], Rect::from_min_size(place.min, vec2(0.0, 5.0)))[0].area(), 0.0);
    }

    fn file(name: &str, size: u64) -> Entry {
        Entry { path: name.into(), size, ..Entry::default() }
    }

    #[test]
    fn what_is_too_small_becomes_one_box() {
        let mb = 1u64 << 20;
        let mut inside = vec![file("/x/a", 900 * mb), file("/x/b", 90 * mb)];
        inside.extend((0..50).map(|n| file(&format!("/x/{n}"), 2 * mb)));
        let top = Entry { path: "/x".into(), size: 1100 * mb, folder: true, inside, ..Entry::default() };
        let place = Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 100.0));
        let seen = laid_out(&top, place);
        assert_eq!(seen.iter().map(|(n, size, _)| (*n, size / mb)).collect::<Vec<_>>(), [(Some(0), 900), (Some(1), 90), (None, 110)]);
        assert!(laid_out(&file("/x", 0), place).is_empty());
    }
}
