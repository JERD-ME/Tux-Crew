// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! A graph for each part of the PC, and everything about one part when its graph is pressed.
//!
//! A graph is only worked out again when there is a new reading or another place for it. In between its shapes are kept.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use crew::loads::{Facts, Kind, Load, Part, STALE, Tile, tiles};
use crew::text::human;
use crew::tr;
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Color32, FontId, Galley, Id, Key, Mesh, Modifiers, Pos2, Rect, Response, Role, ScrollArea, Sense, Shape, Stroke, StrokeKind, Ui, WidgetInfo,
    pos2, vec2,
};

use crate::kit::{self, button};
use crate::look::{Look, worn};

/// The most readings of a graph that comes with its own past.
const POINTS: usize = 60;
/// The least room for one reading, in a graph of bars and in one with a line. Where there is less, several are drawn as one.
const BAR: f32 = 1.5;
const DOT: f32 = 1.0;
/// The least height of the first look, and with one part open.
pub const LOW: f32 = 100.0;
pub const OPEN: f32 = 210.0;
/// Between two graphs.
const GAP: f32 = 12.0;
/// The least height of the graphs of one part.
const LOWER: f32 = 78.0;
/// The least width of a graph next to others, there and in the first look.
const NARROW: f32 = 158.0;
const SLIM: f32 = 96.0;

// ---------- what was read ----------

#[derive(Default)]
struct Line {
    values: VecDeque<Read>,
    /// When the newest one was read.
    when: f64,
    /// How many have been dropped at the other end.
    dropped: usize,
}

/// What all graphs show. It goes on while a graph isn't on the screen.
#[derive(Default)]
struct History {
    lines: HashMap<(String, String), Line>,
    /// So many readings fit in a graph.
    points: usize,
}

/// One reading in a graph.
#[derive(Default, Debug, Clone, Copy, PartialEq)]
struct Read {
    /// None: nothing was read then.
    amount: Option<f64>,
    /// The part of it that is drawn in another pattern.
    second: f64,
    /// What is drawn fainter behind it.
    behind: f64,
}

/// The readings of one graph, the newest at the end.
#[derive(Default, Debug, Clone, PartialEq)]
struct Values {
    reads: Vec<Read>,
    /// So many fit in the graph.
    points: usize,
    /// How many there were before the first one.
    before: usize,
}
impl Values {
    /// The readings and how many of them fit in this width. If there isn't enough room for each, those that belong together are drawn as one. They
    /// are counted from the beginning, so that the same ones stay together while the graph moves on.
    fn fitting(&self, wide: f32, least: f32) -> (Vec<Read>, usize) {
        let points = self.points.max(2);
        let many = (least * points as f32 / wide.max(1.0)).ceil() as usize;
        if many <= 1 {
            return (self.reads.clone(), points);
        }
        let numbered: Vec<(usize, Read)> = self.reads.iter().enumerate().map(|(n, read)| ((self.before + n) / many, *read)).collect();
        let mean = |some: &[(usize, Read)]| {
            let known: Vec<(f64, &Read)> = some.iter().filter_map(|(_, read)| Some((read.amount?, read))).collect();
            let of = |what: fn(&(f64, &Read)) -> f64| known.iter().map(what).sum::<f64>() / known.len() as f64;
            if known.is_empty() {
                Read::default()
            } else {
                Read { amount: Some(of(|r| r.0)), second: of(|r| r.1.second), behind: of(|r| r.1.behind) }
            }
        };
        (numbered.chunk_by(|a, b| a.0 == b.0).map(mean).collect(), points.div_ceil(many))
    }
}

impl History {
    /// grow: false for a reading that came early. It takes the place of the last one, or the time that a graph shows would get shorter.
    fn add<'a>(&mut self, key: &str, all: impl IntoIterator<Item = &'a Load>, grow: bool, now: f64) {
        for load in all {
            let line = self.lines.entry((key.into(), load.name.clone())).or_default();
            if now - line.when > STALE {
                line.values.clear(); // what was before a break isn't from the last minute
            }
            line.when = now;
            if !grow {
                line.values.pop_back();
            } else if line.values.len() >= self.points {
                line.values.pop_front();
                line.dropped += 1;
            }
            let behind = load.behind.as_ref().map_or(0.0, |b| b.amount);
            line.values.push_back(Read { amount: Some(load.amount), second: load.second, behind });
        }
    }

    /// A part that is gone and comes back starts with an empty graph.
    fn keep(&mut self, keys: &HashSet<String>) {
        self.lines.retain(|(key, _), _| keys.contains(key));
    }

    fn of(&self, key: &str, load: &Load) -> Values {
        match &load.past {
            Some(past) => {
                let reads = past.iter().map(|amount| Read { amount: *amount, ..Read::default() }).collect();
                Values { reads, points: POINTS, before: 0 }
            }
            None => {
                let line = self.lines.get(&(key.to_string(), load.name.clone()));
                line.map_or_else(Values::default, |l| Values { reads: l.values.iter().copied().collect(), points: self.points, before: l.dropped })
            }
        }
    }
}

// ---------- drawing ----------

/// What isn't only told apart by its colour.
#[derive(Clone, Copy, PartialEq)]
enum Pattern {
    Solid,
    Half,
    Thin,
    Empty,
}
/// What the memory is used for, in the order of the shares.
const SHARES: [Pattern; 4] = [Pattern::Solid, Pattern::Half, Pattern::Thin, Pattern::Empty];

/// Upright stripes, in the same places everywhere, so that neighbours go on without a seam.
fn fill(mesh: &mut Mesh, place: Rect, pattern: Pattern, shade: Color32) {
    let (wide, step) = match pattern {
        Pattern::Solid => return mesh.add_colored_rect(place, shade),
        Pattern::Half => (2.0, 4.0),
        Pattern::Thin => (1.0, 4.0),
        Pattern::Empty => return,
    };
    let mut x = (place.left() / step).floor() * step;
    while x < place.right() {
        let stripe = Rect::from_min_max(pos2(x.max(place.left()), place.top()), pos2((x + wide).min(place.right()), place.bottom()));
        if stripe.is_positive() {
            mesh.add_colored_rect(stripe, shade);
        }
        x += step;
    }
}

/// What is behind a graph: clearly less than the graph itself, and clearly more than nothing.
fn behind(retro: bool, shade: Color32) -> Color32 {
    shade.gamma_multiply(if retro { 0.38 } else { 0.18 })
}

/// The newest at the right. The second part of a value is on top of the first. Nothing is drawn where nothing was read.
fn bars(mesh: &mut Mesh, room: Rect, past: &Values, full: f64, shade: Color32) {
    let (reads, points) = past.fitting(room.width(), BAR);
    let step = room.width() / points as f32;
    let wide = (step.floor() - 1.0).max(1.0);
    for (n, read) in reads.iter().rev().enumerate().take(points) {
        let Some(amount) = read.amount.filter(|_| full > 0.0) else { continue };
        let high = (room.height() * (amount / full).clamp(0.0, 1.0) as f32).round();
        let left = (room.right() - (n + 1) as f32 * step).round();
        let part = |from: f32, to: f32| Rect::from_min_max(pos2(left, room.bottom() - from), pos2(left + wide, room.bottom() - to));
        let back = (room.height() * (read.behind / full).clamp(0.0, 1.0) as f32).round();
        if back > high {
            mesh.add_colored_rect(part(back, high), behind(true, shade));
        }
        if amount <= 0.0 {
            continue;
        }
        let top = (high * (read.second / amount).clamp(0.0, 1.0) as f32).round();
        if high > top {
            mesh.add_colored_rect(part(high - top, 0.0), shade);
        }
        let mut y = 0.0;
        while y < top {
            // lying stripes here: the bars themselves stand upright
            mesh.add_colored_rect(part(high - top + (y + 1.0).min(top), high - top + y), shade);
            y += 3.0;
        }
    }
}

/// The same as a line with its area, for the look of the desktop. shade: of the line, and ground: of the area.
fn curves(room: Rect, past: &Values, full: f64, shade: Color32, ground: Color32) -> Vec<Shape> {
    let mut shapes = vec![];
    if full <= 0.0 {
        return shapes;
    }
    let (reads, points) = past.fitting(room.width(), DOT);
    let step = room.width() / (points - 1).max(1) as f32;
    let y = |value: f64| room.bottom() - (room.height() - 1.0) * (value / full).clamp(0.0, 1.0) as f32;
    let mut late = 0;
    let newest_first: Vec<Read> = reads.iter().rev().copied().take(points).collect();
    for run in newest_first.chunk_by(|a, b| a.amount.is_some() == b.amount.is_some()) {
        let first = late;
        late += run.len();
        if run.iter().any(|read| read.amount.is_some() && read.behind > 0.0) {
            let mut line: Vec<Pos2> =
                run.iter().enumerate().map(|(n, read)| pos2(room.right() - (first + n) as f32 * step, y(read.behind))).collect();
            if let [only] = line[..] {
                line.push(only - vec2(step, 0.0));
            }
            let mut area = Mesh::default();
            for pair in line.windows(2) {
                let from = area.vertices.len() as u32;
                for at in [pair[0], pair[1], pos2(pair[1].x, room.bottom()), pos2(pair[0].x, room.bottom())] {
                    area.colored_vertex(at, behind(false, ground));
                }
                area.add_triangle(from, from + 1, from + 2);
                area.add_triangle(from, from + 2, from + 3);
            }
            shapes.push(area.into());
            shapes.push(Shape::line(line, Stroke::new(1.0, shade.gamma_multiply(0.5))));
        }
        let mut line: Vec<(f32, f32, f32)> = vec![]; // x, the height of the whole, and of its first part
        for (n, read) in run.iter().enumerate() {
            let Some(amount) = read.amount else { break };
            line.push((room.right() - (first + n) as f32 * step, y(amount), y(amount - read.second)));
        }
        let Some(last) = line.last().copied() else { continue };
        if line.len() == 1 {
            line.push((last.0 - step, last.1, last.2));
        }
        let mut area = Mesh::default();
        let faint = ground.gamma_multiply(0.43);
        for pair in line.windows(2) {
            let ((x1, top1, low1), (x2, top2, low2)) = (pair[0], pair[1]);
            let from = area.vertices.len() as u32;
            for at in [pos2(x1, low1), pos2(x2, low2), pos2(x2, room.bottom()), pos2(x1, room.bottom())] {
                area.colored_vertex(at, faint);
            }
            area.add_triangle(from, from + 1, from + 2);
            area.add_triangle(from, from + 2, from + 3);
            if low1 - top1 < 0.5 && low2 - top2 < 0.5 {
                continue;
            }
            let mut x = (x2 / 4.0).ceil() * 4.0;
            while x < x1 {
                let share = (x - x2) / (x1 - x2);
                let (top, low) = (egui::lerp(top2..=top1, share), egui::lerp(low2..=low1, share));
                area.add_colored_rect(Rect::from_min_max(pos2(x, top), pos2(x + 1.5, low)), shade);
                x += 4.0;
            }
        }
        shapes.push(area.into());
        shapes.push(Shape::line(line.iter().map(|(x, top, _)| pos2(*x, *top)).collect(), Stroke::new(1.4, shade)));
    }
    shapes
}

/// The shapes of the graphs, for as long as they stay the same.
#[derive(Default)]
struct Drawn {
    kept: HashMap<String, (Rect, Color32, bool, Vec<Shape>)>,
}

impl Drawn {
    /// what: the value and the most of each graph, by its place.
    fn show<'a>(&mut self, ui: &Ui, look: &Look, name: &str, place: Rect, shade: Color32, what: impl FnOnce() -> Vec<(Rect, Values, f64)> + 'a) {
        if !ui.is_rect_visible(place) {
            return;
        }
        let same = |k: &(Rect, Color32, bool, Vec<Shape>)| k.0 == place && k.1 == shade && k.2 == look.retro;
        if !self.kept.get(name).is_some_and(same) {
            let mut shapes = vec![];
            let mut mesh = Mesh::default();
            for (room, past, full) in what() {
                if look.retro {
                    bars(&mut mesh, room, &past, full, shade);
                } else {
                    shapes.extend(curves(room, &past, full, shade, look.area(shade)));
                }
            }
            if !mesh.is_empty() {
                shapes.push(Shape::Mesh(Arc::new(mesh)));
            }
            self.kept.insert(name.into(), (place, shade, look.retro, shapes));
        }
        if let Some((.., shapes)) = self.kept.get(name) {
            ui.painter().with_clip_rect(place.intersect(ui.clip_rect())).extend(shapes.iter().cloned());
        }
    }
}

fn letters(ui: &Ui, words: &str, font: FontId, shade: Color32, wide: f32, line: bool) -> Arc<Galley> {
    let underline = if line { Stroke::new(1.0, shade) } else { Stroke::NONE };
    let mut job = LayoutJob::single_section(words.into(), TextFormat { font_id: font, color: shade, underline, ..TextFormat::default() });
    job.wrap = TextWrapping::truncate_at_width(wide);
    ui.painter().layout_job(job)
}

fn full_of(load: &Load, past: &Values) -> f64 {
    if load.full > 0.0 {
        return load.full;
    }
    // what is behind stays below the top, so that it can be seen how high it is
    past.reads.iter().filter_map(|read| Some(read.amount?.max(read.behind * 1.1))).fold(1.0, f64::max)
}

/// What a screen reader says.
fn said(load: &Load) -> String {
    let (one, two) = load.legend.as_ref().map_or(("", ""), |(a, b)| (a.as_str(), b.as_str()));
    let first = format!("{}: {}", load.name, load.words);
    let behind = load.behind.as_ref().map_or("", |b| b.words.as_str());
    [first.trim_end(), &load.more, &load.instead, behind, one, two].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ")
}

/// What the mouse finds out: all of its words when some had to go, and what is behind the graph.
fn hint(load: &Load, fits: bool) -> String {
    let words = if fits { String::new() } else { said(load) };
    let about = load.behind.as_ref().map_or("", |b| &b.about);
    [words.as_str(), about].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n")
}

fn swatch(ui: &Ui, place: Rect, pattern: Pattern, shade: Color32, edge: Color32) {
    let mut mesh = Mesh::default();
    fill(&mut mesh, place, pattern, shade);
    ui.painter().add(mesh);
    ui.painter().rect_stroke(place, 0.0, Stroke::new(1.0, edge), StrokeKind::Inside);
}

/// The frame of a graph: in its colour where each part has one, and stronger with the mouse or the keyboard on it.
fn edge(look: &Look, shade: Color32, near: bool) -> Stroke {
    match near {
        true if look.retro => Stroke::new(1.0, look.shades.hi),
        true => Stroke::new(2.0, shade),
        false if look.retro => Stroke::new(1.0, look.shades.line),
        false => Stroke::new(1.0, look.shades.raised.lerp_to_gamma(shade, 0.7)),
    }
}

/// So much room its legend needs.
fn legend_width(ui: &Ui, look: &Look, words: [&str; 2], gap: f32) -> f32 {
    let of = |w: &str| letters(ui, w, look.font(), look.shades.dim, f32::INFINITY, false).size().x;
    2.0 * (look.px(9.0) + 5.0) + gap + of(words[0]) + of(words[1])
}

/// What the two parts of a graph are. False if not all of it fits.
fn legend(ui: &Ui, look: &Look, room: Rect, words: [&str; 2], shades: [(Pattern, Color32, Color32); 2]) -> bool {
    let side = look.px(9.0);
    let gap = if legend_width(ui, look, words, look.px(12.0)) <= room.width() { look.px(12.0) } else { look.px(5.0) };
    let mut x = room.left();
    let mut whole = true;
    for ((pattern, shade, edge), words) in shades.into_iter().zip(words) {
        let left = room.right() - x - side - 5.0;
        if left < side * 3.0 {
            return false;
        }
        swatch(ui, Rect::from_min_size(pos2(x, room.center().y - side / 2.0).round(), vec2(side, side)), pattern, shade, edge);
        let text = letters(ui, words, look.font(), look.shades.dim, left, false);
        whole &= !text.elided;
        x += side + 5.0;
        let size = text.size();
        ui.painter().galley(pos2(x, room.center().y - size.y / 2.0).round(), text, look.shades.dim);
        x += size.x + gap;
    }
    whole
}

/// How a graph is shown.
struct Way {
    /// It has the keyboard or the mouse.
    near: bool,
    /// A press on it shows more.
    opens: bool,
    /// What it belongs to, which gives it its colour.
    kind: Option<Kind>,
}

/// One reading and the last minutes. False if some words had to go.
fn drawing(ui: &Ui, drawn: &mut Drawn, id: &str, place: Rect, load: &Load, way: &Way, past: impl Fn() -> Values) -> bool {
    let look = worn(ui);
    let (near, shade) = (way.near, look.graph(way.kind));
    let (s, line, p) = (&look.shades, look.line, ui.painter());
    let name = look.loud(&load.name);
    let measure = |words: &str| letters(ui, words, look.font(), s.dim, f32::INFINITY, false).size().x;
    let wide = place.width();
    let narrow = measure(&format!("{name}  {}", load.words)) > wide; // then the reading needs the second line
    let title = letters(ui, &name, look.font(), if near { s.hi } else { s.dim }, wide, near);
    let mut whole = !title.elided;
    p.galley(place.min, title, s.dim);
    let second = Rect::from_min_size(place.min + vec2(0.0, line), vec2(wide, line));
    let mut lines = 1.0;
    let behind_fits = load.behind.as_ref().is_some_and(|b| legend_width(ui, &look, [&load.more, &b.words], look.px(5.0)) <= wide);
    match &load.legend {
        _ if narrow => (whole, lines) = (whole && load.more.is_empty() && load.legend.is_none(), 2.0),
        Some((one, two)) => {
            let shades = [(Pattern::Solid, shade, shade), (Pattern::Half, shade, shade)];
            (whole, lines) = (legend(ui, &look, second, [one, two], shades) && whole, 2.0);
        }
        None if behind_fits => {
            let area = look.area(shade);
            let faint = behind(look.retro, area);
            let edge = if area == shade { faint } else { shade.gamma_multiply(0.5) };
            let shades = [(Pattern::Solid, area, shade), (Pattern::Solid, faint, edge)];
            let words = [load.more.as_str(), load.behind.as_ref().map_or("", |b| &b.words)];
            (whole, lines) = (legend(ui, &look, second, words, shades) && whole, 2.0);
        }
        None if !load.more.is_empty() => {
            let more = letters(ui, &load.more, look.font(), s.dim, wide, false);
            (whole, lines) = (whole && !more.elided && load.behind.is_none(), 2.0);
            p.galley(second.min, more, s.dim);
        }
        None => {}
    }
    // rather small than cut off: "0.0 MB/" isn't a reading
    let needed = measure(&load.words);
    let font = if needed > wide { FontId { size: (look.letters * wide / needed).floor().max(8.0), ..look.font() } } else { look.font() };
    let words = letters(ui, &load.words, font, s.hi, f32::INFINITY, false);
    let at = if narrow { second.min } else { pos2(place.right() - words.size().x, place.top()) };
    p.galley(at.round(), words, s.hi);
    if way.opens {
        lines = 2.0; // all are the same in the first look
    }
    let frame = Rect::from_min_max(pos2(place.left(), place.top() + line * lines + 4.0), place.max).round();
    if frame.height() < 6.0 {
        return whole;
    }
    p.rect(frame, 0.0, s.raised, edge(&look, shade, near), StrokeKind::Inside);
    let room = frame.shrink(2.0);
    if !load.instead.is_empty() {
        let mut job = LayoutJob::simple(load.instead.clone(), look.font(), s.dim, room.width() - look.px(12.0));
        job.halign = egui::Align::Center;
        let words = p.layout_job(job);
        let high = words.size().y;
        p.with_clip_rect(room.intersect(p.clip_rect())).galley(pos2(room.center().x, room.center().y - high / 2.0).round(), words, s.dim);
        return whole && high <= room.height();
    }
    drawn.show(ui, &look, id, room, shade, || {
        let past = past();
        let full = full_of(load, &past);
        vec![(room, past, full)]
    });
    whole
}

/// So many side by side that each is about twice as wide as it is high, and the last row is full if possible.
fn columns(many: usize, size: egui::Vec2) -> usize {
    let wrong = |across: &usize| {
        let rows = many.div_ceil(*across) as f32;
        let across = *across as f32;
        (size.x.max(1.0) / across * rows / size.y.max(1.0) / 2.0).log2().abs() + (rows * across - many as f32) / across
    };
    (1..=many.max(1)).min_by(|a, b| wrong(a).total_cmp(&wrong(b))).unwrap_or(1)
}

/// Side by side in this place.
fn beside(many: usize, place: Rect) -> impl Iterator<Item = Rect> {
    let step = (place.width() + GAP) / many.max(1) as f32;
    (0..many).map(move |n| {
        let (from, to) = ((n as f32 * step).round(), ((n + 1) as f32 * step).round() - GAP);
        Rect::from_min_max(pos2(place.left() + from, place.top()), pos2(place.left() + to, place.bottom()))
    })
}

// ---------- the graphs of the page ----------

/// Who gets the keyboard in the next frame.
#[derive(Clone, PartialEq)]
enum Focus {
    Back,
    /// The graph that leads to this part.
    Part(String),
}

#[derive(Default)]
pub struct Graphs {
    pub parts: Vec<Part>,
    tiles: Vec<Tile>,
    history: History,
    /// The key of the part that is shown alone, or "".
    open: String,
    /// A graph for each thread of the processor.
    each: bool,
    /// Seconds between two readings.
    every: f64,
    /// When the graphs last grew.
    added: Option<f64>,
    drawn: Drawn,
    focus: Option<Focus>,
    /// Somebody wrote in a field in the last frame, so Escape was meant for that.
    typing: bool,
}

impl Graphs {
    pub fn open(&self) -> &str {
        &self.open
    }

    /// The part that is shown alone.
    pub fn part(&self) -> Option<&Part> {
        self.parts.iter().find(|p| p.key == self.open)
    }

    /// Seconds between two readings. The graphs show the last minute, or the last two when it goes slower: more would only be a grey wall.
    pub fn set_pace(&mut self, every: f64) {
        let points = (if every < 1.0 { 60.0 } else { 120.0 } / every.max(0.05)).round() as usize;
        if self.history.points != points {
            self.history = History { points, ..History::default() }; // the old ones have another distance
            self.drawn.kept.clear();
        }
        self.every = every;
    }

    /// A new reading.
    pub fn take(&mut self, parts: Vec<Part>, now: f64) {
        self.tiles = tiles(&parts);
        self.parts = parts;
        let grow = self.added.is_none_or(|at| now - at > self.every / 2.0);
        if grow {
            self.added = Some(now);
        }
        for part in &self.parts {
            self.history.add(&part.key, part.graphs.iter().chain(&part.threads), grow, now);
        }
        for tile in &self.tiles {
            self.history.add(&first_look(tile), [&tile.load], grow, now);
        }
        self.history.keep(&self.tiles.iter().map(first_look).chain(self.parts.iter().map(|p| p.key.clone())).collect());
        self.drawn.kept.clear();
        if self.part().is_none() {
            self.open.clear(); // such as a USB drive that was pulled out
        }
    }

    /// There are other facts to show.
    pub fn renew(&mut self) {
        self.drawn.kept.clear();
    }

    /// Shows this part alone, or all with "".
    fn turn(&mut self, key: &str) {
        self.focus = Some(if key.is_empty() { Focus::Part(self.open.clone()) } else { Focus::Back });
        self.open = key.into();
    }

    /// Fills the room that is left. facts: what is known about the part that is open. True when another one was opened.
    pub fn show(&mut self, ui: &mut Ui, facts: &Facts) -> bool {
        let before = self.open.clone();
        if self.part().is_some() {
            self.detail(ui, facts);
        } else {
            self.board(ui);
        }
        self.typing = ui.text_edit_focused();
        self.open != before
    }

    /// The first look: one graph for each part, in two rows where there is room for that.
    fn board(&mut self, ui: &mut Ui) {
        let look = worn(ui);
        let many = self.tiles.len();
        if many == 0 {
            return;
        }
        let (room, low) = (ui.available_size(), look.px(LOW));
        let most = (((room.x + GAP) / (look.px(SLIM) + GAP)) as usize).max(1);
        let rows = many.div_ceil(most).max(if many > 3 && room.y >= 2.0 * low + GAP { 2 } else { 1 });
        let each = many.div_ceil(rows);
        let high = ((room.y - GAP * (rows - 1) as f32) / rows as f32).floor().max(low.min(room.y));
        let mut pressed = None;
        ScrollArea::vertical().id_salt("graphs").auto_shrink(false).show(ui, |ui| {
            let size = vec2(ui.available_width(), high * rows as f32 + GAP * (rows - 1) as f32);
            let (whole, _) = ui.allocate_exact_size(size, Sense::hover());
            let wanted = self.focus.take().and_then(|f| match f {
                Focus::Part(key) => {
                    let kind = key.split(' ').next().unwrap_or_default().to_string();
                    self.tiles.iter().position(|t| t.key == key || t.line == kind).or(Some(0))
                }
                Focus::Back => None,
            });
            for (row, some) in self.tiles.chunks(each).enumerate() {
                let line = Rect::from_min_size(pos2(whole.left(), whole.top() + row as f32 * (high + GAP)), vec2(whole.width(), high));
                for (n, (tile, place)) in some.iter().zip(beside(some.len(), line)).enumerate() {
                    let response = ui.interact(place, Id::unique(("graph", &tile.line)), Sense::click());
                    let words = said(&tile.load);
                    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), &words));
                    if wanted == Some(row * each + n) {
                        response.request_focus();
                    }
                    let near = response.hovered() || response.has_focus();
                    let key = first_look(tile);
                    let past = || self.history.of(&key, &tile.load);
                    let fits = drawing(ui, &mut self.drawn, &key, place, &tile.load, &Way { near, opens: true, kind: Kind::of(&tile.line) }, past);
                    if response.clicked() {
                        pressed = Some(tile.key.clone());
                    }
                    let hint = hint(&tile.load, fits);
                    let about = tr!("Shows everything about it");
                    response.on_hover_text(if hint.is_empty() { about } else { format!("{hint}\n{about}") });
                }
            }
        });
        if let Some(key) = pressed {
            self.turn(&key);
        }
    }

    /// Everything about one part: its graphs at the left, its numbers at the right, or below them in a narrow window.
    fn detail(&mut self, ui: &mut Ui, facts: &Facts) {
        let look = worn(ui);
        let Some(at) = self.parts.iter().position(|p| p.key == self.open) else { return };
        let names: Vec<String> = self.parts.iter().map(Part::label).collect();
        let mut chosen = at;
        let mut back = !self.typing && ui.is_enabled() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        let focus = self.focus.take() == Some(Focus::Back);
        let threads = !self.parts[at].threads.is_empty();
        let each = &mut self.each;
        kit::two_ends(
            ui,
            "one part",
            look.px(200.0),
            |ui| {
                kit::flow(ui, |ui| {
                    let response = button(&tr!("All graphs")).show(ui);
                    if focus {
                        response.request_focus();
                    }
                    back |= response.clicked();
                    if ui.available_size_before_wrap().x < look.px(220.0) {
                        ui.end_row();
                    }
                    kit::choice(ui, &tr!("Parts"), &mut chosen, &names);
                });
            },
            |ui| {
                if threads {
                    ui.add_space(look.px(2.0));
                    kit::tick(ui, each, &tr!("Each thread"));
                }
            },
        );
        ui.add_space(look.px(6.0));
        self.whole(ui, facts);
        if back {
            self.turn("");
        } else if chosen != at {
            let key = self.parts[chosen].key.clone();
            self.turn(&key);
        }
    }

    /// Only this part, whose graphs know their own past. For `alone`.
    pub fn only(&mut self, part: Part) {
        self.open.clone_from(&part.key);
        self.parts = vec![part];
        self.drawn.kept.clear();
    }

    /// The part that is open, without a way to the others.
    pub fn alone(&mut self, ui: &mut Ui) {
        self.whole(ui, &Facts::default());
    }

    fn whole(&mut self, ui: &mut Ui, facts: &Facts) {
        let look = worn(ui);
        let room = ui.available_rect_before_wrap();
        let key = self.open.clone();
        if room.width() >= look.px(480.0) {
            let split = (room.width() - GAP) * 0.6;
            let left = Rect::from_min_size(room.min, vec2(split, room.height()));
            let right = Rect::from_min_max(pos2(left.right() + GAP, room.top()), room.max);
            ui.scope_builder(egui::UiBuilder::new().max_rect(left).id_salt("graphs"), |ui| {
                ScrollArea::vertical().id_salt(("graphs of", &key)).auto_shrink(false).show(ui, |ui| self.canvas(ui, facts, room.height()));
            });
            ui.scope_builder(egui::UiBuilder::new().max_rect(right).id_salt("figures"), |ui| {
                kit::framed(ui, look.px(6.0), |ui| {
                    ScrollArea::vertical().id_salt(("figures of", &key)).auto_shrink(false).show(ui, |ui| self.figures(ui, facts));
                });
            });
        } else {
            ScrollArea::vertical().id_salt(("one part", &key)).auto_shrink(false).show(ui, |ui| {
                self.canvas(ui, facts, room.height());
                ui.add_space(GAP);
                self.figures(ui, facts);
            });
        }
    }

    /// The graphs of one part: the most important one as wide as there is room, the others below it. high: the room there is. It gets higher than
    /// that when they would be too low.
    fn canvas(&mut self, ui: &mut Ui, facts: &Facts, high: f32) {
        let look = worn(ui);
        let Graphs { parts, history, drawn, open, each, .. } = self;
        let Some(part) = parts.iter().find(|p| p.key == *open) else { return };
        let threads = *each && !part.threads.is_empty();
        let all: Vec<&Load> = part.graphs.iter().chain(&facts.graphs).collect();
        let wide = ui.available_width();
        let legend = if part.shares.is_empty() { vec![] } else { share_lines(ui, &look, &part.shares, wide) };
        let below = if legend.is_empty() { 0.0 } else { (look.line * (1.4 + legend.len() as f32)).round() + GAP };
        // the first one, or all threads in its place
        let others: Vec<usize> = (1..all.len()).collect();
        let across = (((wide + GAP) / (look.px(NARROW) + GAP)) as usize).clamp(1, 4);
        let mut rows: Vec<Vec<usize>> = vec![vec![0]];
        if others.len() == 1 && across > 1 && !threads {
            rows[0].push(1);
        } else if !others.is_empty() {
            let many = others.len().div_ceil(across); // as even as it goes: 3 and 2, not 4 and 1
            rows.extend(others.chunks(others.len().div_ceil(many)).map(<[usize]>::to_vec));
        }
        let (count, low) = (rows.len() as f32, look.px(LOWER));
        let room = high - below - GAP * (count - 1.0);
        let one = (if threads { room * 2.0 / (2.0 * count + 1.0) } else { room / count }).floor().max(low);
        let first = (room - one * (count - 1.0)).floor().max(low); // it gets what is left over
        let whole = first + one * (count - 1.0) + GAP * (count - 1.0) + below;
        let (place, _) = ui.allocate_exact_size(vec2(wide, whole), Sense::hover());
        let mut top = place.top();
        for (n, row) in rows.iter().enumerate() {
            let tall = if n == 0 { first } else { one };
            let line = Rect::from_min_size(pos2(place.left(), top), vec2(wide, tall));
            top += tall + GAP;
            if n == 0 && threads {
                cells(ui, &look, drawn, history, part, line);
                continue;
            }
            for (n, place) in row.iter().zip(beside(row.len(), line)) {
                let Some(load) = all.get(*n) else { continue };
                let words = said(load);
                let response = ui.interact(place, Id::unique(("graph of", &part.key, &load.name)), Sense::hover());
                response.widget_info(|| WidgetInfo::labeled(Role::Image, true, &words));
                let id = format!("{} {}", part.key, load.name);
                let way = Way { near: false, opens: false, kind: Some(part.kind) };
                let hint = hint(load, drawing(ui, drawn, &id, place, load, &way, || history.of(&part.key, load)));
                if !hint.is_empty() {
                    response.on_hover_text(hint);
                }
            }
        }
        if !legend.is_empty() {
            shares(ui, &look, part, &legend, Rect::from_min_size(pos2(place.left(), top), vec2(wide, below - GAP)));
        }
    }

    /// Its numbers, and below them what is known about it.
    fn figures(&self, ui: &mut Ui, facts: &Facts) {
        let Some(part) = self.part() else { return };
        let look = worn(ui);
        let more = facts.rows.iter().filter(|(name, _)| !part.figures.iter().any(|(n, _)| n == name));
        let rows: Vec<&(String, String)> = part.figures.iter().chain(more).collect();
        let measure = |words: &str| letters(ui, words, look.font(), look.shades.dim, f32::INFINITY, false).size().x;
        let room = ui.available_width();
        // the names get what they need, but not much more than a word if that would leave too little for the values
        let whole = rows.iter().map(|(name, _)| measure(name)).fold(0.0, f32::max) + look.px(14.0);
        let word = rows.iter().flat_map(|(name, _)| name.split_whitespace()).map(measure).fold(0.0, f32::max) + look.px(14.0);
        let wide = whole.min(room * 0.45).max(word).min(room * 0.62).floor();
        ui.spacing_mut().item_spacing = vec2(0.0, look.px(3.0));
        for (name, value) in rows {
            ui.horizontal_top(|ui| {
                ui.allocate_ui(vec2(wide, look.line), |ui| {
                    ui.vertical(|ui| {
                        ui.set_max_width(wide - look.px(10.0));
                        kit::dim(ui, name);
                        ui.set_min_width(wide);
                    });
                });
                ui.vertical(|ui| kit::text(ui, value));
            });
        }
    }
}

fn first_look(tile: &Tile) -> String {
    format!("first look {}", tile.line)
}

/// A small graph for each thread of the processor.
fn cells(ui: &Ui, look: &Look, drawn: &mut Drawn, history: &History, part: &Part, place: Rect) {
    let (many, shade) = (part.threads.len(), look.graph(Some(part.kind)));
    let across = columns(many, place.size());
    let rows = many.div_ceil(across);
    let response = ui.interact(place, Id::unique("threads"), Sense::hover());
    response.widget_info(|| {
        let all: Vec<String> = part.threads.iter().map(|t| format!("{}: {}", t.name, t.words)).collect();
        WidgetInfo::labeled(Role::Image, true, all.join(", "))
    });
    let widest = letters(ui, "00: 100%", look.font(), look.shades.dim, f32::INFINITY, false).size().x;
    let mut rooms = vec![];
    for (n, load) in part.threads.iter().enumerate() {
        let at = |x: usize, y: usize| {
            pos2(place.left() + x as f32 * (place.width() + 5.0) / across as f32, place.top() + y as f32 * (place.height() + 5.0) / rows as f32)
        };
        let (x, y) = (n % across, n / across);
        let mut room = Rect::from_min_max(at(x, y), at(x + 1, y + 1) - vec2(5.0, 5.0)).round();
        let words = format!("{n}: {}", load.words);
        if room.height() > look.line + 14.0 && widest <= room.width() {
            ui.painter().galley(room.min, letters(ui, &words, look.font(), look.shades.dim, room.width(), false), look.shades.dim);
            room.min.y += look.line;
        }
        ui.painter().rect(room, 0.0, look.shades.raised, edge(look, shade, false), StrokeKind::Inside);
        rooms.push(room.shrink(1.0));
    }
    let what = || part.threads.iter().zip(rooms).map(|(load, room)| (room, history.of(&part.key, load), 100.0)).collect();
    drawn.show(ui, look, "threads", place, shade, what);
}

/// What stands in each line of the legend: the number of a share, and its words.
fn share_lines(ui: &Ui, look: &Look, shares: &[(String, u64)], room: f32) -> Vec<Vec<(usize, Arc<Galley>)>> {
    let (mut lines, mut x) = (vec![vec![]], 0.0);
    for (n, (name, size)) in shares.iter().enumerate() {
        let words = letters(ui, &format!("{name} {}", human(*size)), look.font(), look.shades.dim, room - look.px(16.0), false);
        let wide = words.size().x + look.px(26.0);
        if x > 0.0 && x + wide > room {
            lines.push(vec![]);
            x = 0.0;
        }
        x += wide;
        if let Some(last) = lines.last_mut() {
            last.push((n, words));
        }
    }
    lines
}

/// What the memory is used for, as one bar.
fn shares(ui: &Ui, look: &Look, part: &Part, legend: &[Vec<(usize, Arc<Galley>)>], place: Rect) {
    let (shares, shade) = (&part.shares, look.graph(Some(part.kind)));
    let response: Response = ui.interact(place, Id::unique("shares"), Sense::hover());
    response.widget_info(|| {
        let all: Vec<String> = shares.iter().map(|(name, size)| format!("{name}: {}", human(*size))).collect();
        WidgetInfo::labeled(Role::Image, true, all.join(", "))
    });
    let whole: u64 = shares.iter().map(|(_, size)| size).sum();
    if whole == 0 {
        return;
    }
    let bar = Rect::from_min_size(place.min, vec2(place.width(), look.line)).round();
    ui.painter().rect_filled(bar, 0.0, look.shades.raised);
    let (mut mesh, mut left) = (Mesh::default(), bar.left());
    for ((_, size), pattern) in shares.iter().zip(SHARES) {
        let wide = (*size as f64 / whole as f64) as f32 * bar.width();
        let end = (left + wide).max(left.round() + 1.0);
        fill(&mut mesh, Rect::from_min_max(pos2(left.round(), bar.top()), pos2(end.round().min(bar.right()), bar.bottom())), pattern, shade);
        left += wide;
    }
    ui.painter().add(mesh);
    ui.painter().rect_stroke(bar, 0.0, Stroke::new(1.0, look.shades.line), StrokeKind::Inside);
    let side = look.px(9.0);
    for (y, line) in legend.iter().enumerate() {
        let (mut x, middle) = (place.left(), place.top() + look.line * (1.9 + y as f32));
        for (n, words) in line {
            let place = Rect::from_min_size(Pos2::new(x, middle - side / 2.0).round(), vec2(side, side));
            swatch(ui, place, SHARES.get(*n).copied().unwrap_or(Pattern::Empty), shade, shade);
            ui.painter().galley(pos2(x + side + 5.0, middle - words.size().y / 2.0).round(), words.clone(), look.shades.dim);
            x += words.size().x + look.px(26.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crew::loads::Kind;

    fn load(name: &str, amount: f64) -> Load {
        Load::new(name.into(), amount, format!("{amount}"))
    }
    fn read(amount: f64, second: f64) -> Read {
        Read { amount: Some(amount), second, behind: 0.0 }
    }
    fn some(reads: Vec<Read>) -> Values {
        Values { reads, points: 60, before: 0 }
    }
    fn disk(key: &str) -> Part {
        Part {
            key: key.into(),
            kind: Kind::Disk,
            title: "Disk".into(),
            name: key.into(),
            graphs: vec![load("Active time", 1.0)],
            figures: vec![],
            threads: vec![],
            shares: vec![],
            real: true,
            note: String::new(),
        }
    }

    #[test]
    fn a_graph_starts_anew_after_a_break() {
        let mut history = History { points: 60, ..History::default() };
        for (n, at) in [1000.0, 1002.0, 1004.0, 1600.0, 1602.0].into_iter().enumerate() {
            history.add("cpu", [&load("Power", n as f64)], true, at);
        }
        assert_eq!(history.of("cpu", &load("Power", 0.0)).reads, [read(3.0, 0.0), read(4.0, 0.0)]);
    }

    fn graphs(every: f64) -> Graphs {
        let mut graphs = Graphs::default();
        graphs.set_pace(every);
        graphs
    }

    #[test]
    fn a_minute_stays_a_minute() {
        let count = |g: &Graphs| g.history.of("disk sda", &load("Active time", 0.0)).reads.len();
        for (every, points) in [(0.25, 240), (0.5, 120), (1.0, 120), (2.0, 60)] {
            let mut graphs = graphs(every);
            for n in 0..300 {
                graphs.take(vec![disk("disk sda")], f64::from(n) * every);
            }
            assert_eq!(count(&graphs), points, "{every}");
            graphs.set_pace(every);
            assert_eq!(count(&graphs), points, "nothing was changed");
            graphs.set_pace(3.0);
            assert_eq!(count(&graphs), 0);
        }
        // readings that came early
        let mut graphs = graphs(2.0);
        for n in 0..10 {
            graphs.take(vec![disk("disk sda")], 100.0 + f64::from(n) * 0.1);
        }
        assert_eq!(count(&graphs), 1);
    }

    #[test]
    fn more_readings_than_there_is_room_for() {
        let values = |before: usize| {
            let reads = (before..before + 120).map(|n| Read { behind: 3.0, ..read(n as f64, 1.0) }).collect();
            Values { reads, points: 120, before }
        };
        assert_eq!(values(0).fitting(240.0, 1.5), (values(0).reads, 120));
        let (some, points) = values(0).fitting(96.0, 1.5);
        assert_eq!((some.len(), points, some[0]), (60, 60, Read { behind: 3.0, ..read(0.5, 1.0) }));
        // one reading later, the same ones still belong together
        let (later, _) = values(1).fitting(96.0, 1.5);
        assert_eq!((later.len(), later[0].amount, &later[1..59]), (61, Some(1.0), &some[1..59]));
        // where nothing was read, nothing is made up
        let gap = Values { reads: vec![Read::default(), Read::default(), read(4.0, 0.0), Read::default()], points: 120, before: 0 };
        assert_eq!(gap.fitting(96.0, 1.5).0, [Read::default(), read(4.0, 0.0)]);
    }

    #[test]
    fn what_is_gone_is_forgotten_and_closed() {
        let mut graphs = graphs(2.0);
        graphs.take(vec![disk("disk sda"), disk("disk sdb")], 0.0);
        graphs.open = "disk sdb".into();
        graphs.take(vec![disk("disk sda"), disk("disk sdb")], 2.0);
        assert_eq!(graphs.open(), "disk sdb");
        graphs.take(vec![disk("disk sda")], 4.0);
        assert!(graphs.open().is_empty() && graphs.history.of("disk sdb", &load("Active time", 0.0)).reads.is_empty());
    }

    #[test]
    fn a_week_is_shown_as_it_was_read() {
        let past = Some(vec![Some(100.0), None, Some(60.0)]);
        let history = History::default();
        assert_eq!(
            history.of("battery", &Load { past, ..load("The last 7 days", 60.0) }).reads,
            [read(100.0, 0.0), Read::default(), read(60.0, 0.0)]
        );
        // a gap makes two lines
        let room = Rect::from_min_size(Pos2::ZERO, vec2(590.0, 100.0));
        let shapes = curves(room, &some(vec![read(100.0, 0.0), Read::default(), read(60.0, 0.0)]), 100.0, Color32::WHITE, Color32::WHITE);
        assert_eq!(shapes.iter().filter(|s| matches!(s, Shape::Path(_))).count(), 2);
    }

    #[test]
    fn bars_stay_in_their_place() {
        let room = Rect::from_min_size(pos2(10.0, 20.0), vec2(600.0, 100.0));
        let mut mesh = Mesh::default();
        let past = some((0..80).map(|n| Read { behind: f64::from(n) * 9.0, ..read(f64::from(n) * 5.0, f64::from(n)) }).collect());
        bars(&mut mesh, room, &past, 100.0, Color32::WHITE);
        assert!(!mesh.is_empty() && room.expand(0.5).contains_rect(mesh.calc_bounds()), "{:?}", mesh.calc_bounds());
        // the second part has gaps, so that it isn't only told apart by its colour
        let (mut one, mut two) = (Mesh::default(), Mesh::default());
        bars(&mut one, room, &some(vec![read(50.0, 0.0)]), 100.0, Color32::WHITE);
        bars(&mut two, room, &some(vec![read(50.0, 25.0)]), 100.0, Color32::WHITE);
        assert!(one.vertices.len() == 4 && two.vertices.len() > 20);
    }

    #[test]
    fn something_faint_behind_it() {
        let room = Rect::from_min_size(Pos2::ZERO, vec2(590.0, 100.0));
        let shade = Color32::from_rgb(200, 100, 0);
        let highest = |mesh: &Mesh, shade: Color32| {
            let there = mesh.vertices.iter().filter(|v| v.color == shade).map(|v| room.bottom() - v.pos.y);
            there.fold(0.0, f32::max)
        };
        for (allocated, high) in [(75.0, 75.0), (250.0, 100.0)] {
            let past = some(vec![Read { behind: allocated, ..read(40.0, 0.0) }; 5]);
            let mut mesh = Mesh::default();
            bars(&mut mesh, room, &past, 100.0, shade);
            assert_eq!((highest(&mesh, shade), highest(&mesh, behind(true, shade))), (40.0, high));
            let shapes = curves(room, &past, 100.0, shade, shade);
            let Some(Shape::Mesh(first)) = shapes.first() else { panic!("{shapes:?}") }; // the one behind is drawn first
            assert!((highest(first, behind(false, shade)) - high).abs() <= 1.0 && shapes.len() == 4);
        }
        // less than what is in use, and none at all
        for allocated in [20.0, 0.0] {
            let mut mesh = Mesh::default();
            bars(&mut mesh, room, &some(vec![Read { behind: allocated, ..read(40.0, 0.0) }]), 100.0, shade);
            assert_eq!(highest(&mesh, behind(true, shade)), 0.0);
        }
    }

    #[test]
    fn many_threads_get_even_rows() {
        assert_eq!(columns(32, vec2(640.0, 160.0)), 8);
        assert_eq!(columns(1, vec2(640.0, 160.0)), 1);
        assert!((1..=256).contains(&columns(256, vec2(300.0, 80.0))));
    }

    #[test]
    fn a_reading_has_words_for_those_who_dont_see_it() {
        let load = Load { more: "3 GHz".into(), legend: Some(("in 1".into(), "out 2".into())), ..Load::new("Speed".into(), 3.0, "3 MB/s".into()) };
        assert_eq!(said(&load), "Speed: 3 MB/s 3 GHz in 1 out 2");
    }
}
