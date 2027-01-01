// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Health over time: a graph for each disk, drive, temperature and for the time to start up, from what was written down day by day.

use std::sync::Arc;

use crew::alerts::{self, Config};
use crew::health::{self, Line, What, day_with, number_of};
use crew::pc::Pc;
use crew::text::reason;
use crew::tr;
use egui::{Color32, Rect, Role, Sense, Shape, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};

use crate::app::App;
use crate::bridge::{Bridge, whole};
use crate::kit::{self, button};
use crate::look::{Look, worn};
use crate::prompt::Ask;

/// The choices for how far back the graphs go, in days. The last one is all there is.
const SPANS: [i64; 4] = [30, 90, 365, i64::MAX];

/// What was read in the background.
struct Read {
    lines: Vec<Line>,
    today: String,
    /// The part that watches writes values down, too.
    watched: bool,
    /// Why it can't.
    why_not: Option<String>,
}

fn read(pc: &Pc) -> Read {
    Read { lines: health::load(pc), today: health::day_of(pc.now()), watched: alerts::load(pc).health, why_not: alerts::why_not(pc) }
}

#[derive(Default)]
pub struct Past {
    found: Option<Read>,
    /// The graphs for the span that is chosen.
    shown: Arc<Vec<Graph>>,
    span: usize,
    busy: bool,
    said: String,
    /// Today's values were added since the app was started.
    noted: String,
}

fn page(app: &mut App) -> &mut Past {
    &mut app.pages.info.past
}

/// What one line needs to be drawn.
struct Graph {
    line: Line,
    summary: String,
    /// The number of the day, the day, and its value.
    points: Vec<(i64, String, f64)>,
    /// The first and the last day of all graphs, so that the same place is the same day in each.
    span: (i64, i64),
    /// The least and the most of the upright axis.
    room: (f64, f64),
}

impl Graph {
    fn new(line: Line, span: (i64, i64)) -> Graph {
        let points: Vec<_> = line.days.iter().filter_map(|(day, value)| Some((number_of(day)?, day.clone(), *value))).collect();
        let least = points.iter().map(|p| p.2).fold(f64::INFINITY, f64::min);
        let most = points.iter().map(|p| p.2).fold(f64::NEG_INFINITY, f64::max);
        Graph { summary: line.summary(), room: room(line.what, line.full, least, most), points, span, line }
    }

    /// The point whose day is closest to this place.
    fn near(&self, along: f32) -> Option<&(i64, String, f64)> {
        let wanted = self.span.0 as f64 + f64::from(along) * (self.span.1 - self.span.0).max(1) as f64;
        self.points.iter().min_by(|a, b| (a.0 as f64 - wanted).abs().total_cmp(&(b.0 as f64 - wanted).abs()))
    }

    fn place(&self, inside: Rect, day: i64, value: f64) -> egui::Pos2 {
        let days = (self.span.1 - self.span.0).max(1) as f32;
        let (least, most) = self.room;
        let up = ((value - least) / (most - least)).clamp(0.0, 1.0) as f32;
        pos2(inside.left() + inside.width() * (day - self.span.0) as f32 / days, inside.bottom() - inside.height() * up)
    }
}

/// The upright axis. A small change of a full disk shouldn't look like a big one, so it has at least a tenth of the whole.
fn room(what: What, full: Option<f64>, least: f64, most: f64) -> (f64, f64) {
    match what {
        What::Space => {
            let full = full.unwrap_or(most).max(most).max(1.0);
            let wide = ((most - least) * 1.2).max(full / 10.0).min(full);
            let low = ((least + most - wide) / 2.0).clamp(0.0, full - wide);
            (low, low + wide)
        }
        What::Wear => (0.0, (most * 1.2).max(10.0)),
        What::Heat(_) => {
            let (low, high) = ((least / 10.0).floor() * 10.0, (most / 10.0).ceil() * 10.0);
            (low, high.max(low + 20.0))
        }
        What::Start => (0.0, (most * 1.2).max(10.0)),
    }
}

/// The graphs of the last days of a span.
fn graphs(lines: &[Line], today: &str, span: i64) -> Vec<Graph> {
    let Some(last) = number_of(today) else { return vec![] };
    let begins = |line: &Line| line.days.keys().find_map(|day| number_of(day));
    let first = lines.iter().filter_map(begins).min().unwrap_or(last).max(last.saturating_sub(span)).min(last - 1);
    let from = day_with(first);
    lines.iter().map(|line| line.since(&from)).filter(|line| !line.days.is_empty()).map(|line| Graph::new(line, (first, last))).collect()
}

impl Past {
    /// Comes into view.
    pub fn opened(&mut self, bridge: &mut Bridge) {
        if self.busy {
            return; // that brings all there is
        }
        // today's values belong to it, but writing them down happens only once a day
        let today = health::day_of(bridge.pc.now());
        let first = std::mem::replace(&mut self.noted, today.clone()) != today;
        self.change(
            bridge,
            move |pc| if first { health::note(pc, true) } else { Ok(()) },
            |e| tr!("Today's values couldn't be written down: {error}", error = e),
        );
    }

    fn change(&mut self, bridge: &mut Bridge, work: impl FnOnce(&Pc) -> std::io::Result<()> + Send + 'static, failed: fn(String) -> String) {
        self.busy = true;
        let (pc, hand) = (bridge.told(), bridge.hand.clone());
        bridge.finish_first(move || {
            let result = whole(|| (work(&pc).map_err(|e| reason(&e)), read(&pc)));
            hand.act(move |app| {
                let page = page(app);
                page.busy = false;
                page.said = match result {
                    Ok((done, found)) => {
                        page.found = Some(found);
                        page.draw_again();
                        done.err().map(failed).unwrap_or_default()
                    }
                    Err(error) => failed(error),
                };
            });
        });
    }

    fn draw_again(&mut self) {
        let Some(found) = &self.found else { return };
        self.shown = Arc::new(graphs(&found.lines, &found.today, SPANS[self.span]));
    }

    pub fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let (mut span, mut delete, mut watch) = (None, false, None);
        let name = tr!("Health over time");
        kit::scroll(ui, &name, |ui| {
            let look = worn(ui);
            kit::text(ui, tr!("One value a day, from each check-up and when you open this page. They stay on this PC."));
            let Some(found) = &self.found else {
                kit::dim(ui, if self.said.is_empty() { tr!("Looking…") } else { self.said.clone() });
                return;
            };
            let names = [tr!("{n} days", n = 30), tr!("{n} days", n = 90), tr!("One year"), tr!("All")];
            span = kit::one_of_all(ui, &tr!("How far back"), self.span, &names, 4);
            let mut on = found.watched;
            let can = !self.busy && found.why_not.is_none();
            if ui.add_enabled_ui(can, |ui| kit::tick(ui, &mut on, &tr!("Also write them down while the app is closed"))).inner.changed() {
                watch = Some(on);
            }
            let about = match &found.why_not {
                Some(why) => why.clone(),
                None => {
                    tr!("A small part of the app then runs from signing in to signing out, the same one as for the alerts. It looks every half hour.")
                }
            };
            ui.horizontal_top(|ui| {
                ui.add_space(look.px(26.0));
                ui.vertical(|ui| kit::dim(ui, about));
            });
            if !self.said.is_empty() {
                kit::text(ui, &self.said);
            }
            ui.add_space(look.px(6.0));
            if self.shown.is_empty() {
                kit::text(ui, tr!("Nothing is written down yet."));
                return;
            }
            let gap = look.px(16.0);
            let columns = if ui.available_width() >= look.px(540.0) { 2 } else { 1 };
            let wide = ((ui.available_width() - gap * (columns - 1) as f32) / columns as f32).floor();
            for row in self.shown.chunks(columns) {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for graph in row {
                        ui.vertical(|ui| {
                            ui.set_width(wide);
                            draw(ui, &look, graph);
                        });
                    }
                });
                ui.add_space(look.px(10.0));
            }
            let missing = |what: fn(&What) -> bool| !self.shown.iter().any(|g| what(&g.line.what));
            if missing(|w| *w == What::Wear) {
                kit::dim(ui, tr!("No drive says how worn it is without a password. That needs udisks 2.10 or newer, and a drive that tells."));
            }
            if missing(|w| *w == What::Start) {
                let known = found.lines.iter().any(|line| line.what == What::Start && !line.days.is_empty());
                kit::dim(
                    ui,
                    match known {
                        true => tr!("The PC wasn't started in this time."),
                        false => tr!("The times to start up aren't in the system log, or this account may not read it."),
                    },
                );
            }
            ui.add_space(look.px(4.0));
            delete = button(&tr!("Delete these values…")).small().show_if(ui, !self.busy).clicked();
        });
        if let Some(span) = span {
            self.span = span;
            self.draw_again();
        }
        if let Some(on) = watch {
            if let Some(found) = &mut self.found {
                found.watched = on;
            }
            self.change(
                bridge,
                move |pc| alerts::save(pc, &Config { health: on, ..alerts::load(pc) }, on),
                |strerror| tr!("That couldn't be saved: {strerror}.", strerror),
            );
        }
        if delete {
            let ask = Ask::new(tr!("Delete the values of health over time?")).warn(tr!(
                "All days so far are lost, and this can't be undone. Only the times to start up come back, as far as the system log still has them."
            ));
            bridge.ask(ask, |app, yes| {
                if yes {
                    let App { pages, bridge, .. } = app;
                    pages.info.past.change(bridge, health::forget, |strerror| tr!("It couldn't be deleted: {strerror}.", strerror));
                }
            });
        }
    }
}

/// The name, the last value, and below them the graph with its two axes. With the mouse on it, it says the value of a day.
fn draw(ui: &mut Ui, look: &Look, graph: &Graph) {
    let (s, what) = (&look.shades, graph.line.what);
    kit::title(ui, graph.line.title());
    kit::dim(ui, &graph.summary);
    let high = look.px(118.0);
    let (place, response) = ui.allocate_exact_size(vec2(ui.available_width(), high), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Image, true, format!("{}: {}", graph.line.title(), graph.summary)));
    if !ui.is_rect_visible(place) {
        return;
    }
    let painter = ui.painter().with_clip_rect(place.expand(1.0).intersect(ui.clip_rect()));
    let words = |text: String, shade: Color32| painter.layout_no_wrap(text, look.font(), shade);
    let (low, top) = (words(what.says(graph.room.0), s.dim), words(what.says(graph.room.1), s.dim));
    let line = look.line;
    let side = low.size().x.max(top.size().x) + look.px(6.0);
    let plot = Rect::from_min_max(pos2(place.left() + side, place.top() + 2.0), pos2(place.right() - 1.0, place.bottom() - line - 2.0));
    painter.rect(plot, 0.0, s.raised, Stroke::new(1.0, s.line), StrokeKind::Inside);
    painter.galley(pos2(plot.left() - look.px(6.0) - top.size().x, plot.top()), top, s.dim);
    painter.galley(pos2(plot.left() - look.px(6.0) - low.size().x, plot.bottom() - line), low, s.dim);
    let shade = look.graph(what.kind());
    let inside = plot.shrink2(vec2(look.px(7.0), look.px(6.0)));
    let middle = inside.center().y.round() + 0.5;
    painter.hline(plot.x_range().shrink(1.0), middle, Stroke::new(1.0, s.line.gamma_multiply(0.5)));
    let all: Vec<egui::Pos2> = graph.points.iter().map(|(day, _, value)| graph.place(inside, *day, *value)).collect();
    if all.len() > 1 {
        painter.add(Shape::line(all.clone(), Stroke::new(2.0, shade)));
    }
    // single days are easy to miss without a dot, and many of them would hide the line
    if all.len() <= 40 {
        all.iter().for_each(|at| dot(&painter, look, *at, shade, s.raised));
    } else if let Some(last) = all.last() {
        dot(&painter, look, *last, shade, s.raised);
    }
    let (first, last) = (words(day_with(graph.span.0), s.dim), words(day_with(graph.span.1), s.dim));
    // where there is no room for both, the line above still says since when
    if first.size().x + last.size().x + look.px(10.0) <= plot.width() {
        painter.galley(pos2(plot.left(), plot.bottom() + 2.0), first, s.dim);
    }
    painter.galley(pos2(plot.right() - last.size().x, plot.bottom() + 2.0), last, s.dim);
    let Some(mouse) = response.hover_pos().filter(|at| plot.x_range().contains(at.x)) else { return };
    let Some((n, name, value)) = graph.near((mouse.x - inside.left()) / inside.width().max(1.0)) else { return };
    let at = graph.place(inside, *n, *value);
    painter.vline(at.x, plot.y_range().shrink(1.0), Stroke::new(1.0, s.fg));
    dot(&painter, look, at, s.fg, s.raised);
    response.on_hover_text_at_pointer(format!("{name}: {}", what.says(*value)));
}

/// The ring around it sets it apart from the line.
fn dot(painter: &egui::Painter, look: &Look, at: egui::Pos2, shade: Color32, ground: Color32) {
    let half = look.px(3.0).max(3.0);
    painter.circle(at, half + 0.5, shade, Stroke::new(1.5, ground));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_axis_fits_the_kind() {
        let tb = 1e12;
        // a few gigabytes more on a large disk stay a small change
        let (low, high) = room(What::Space, Some(4.0 * tb), 2.0 * tb, 2.01 * tb);
        assert!((high - low - 0.4 * tb).abs() < 1.0 && low < 2.0 * tb && high > 2.01 * tb);
        let (low, high) = room(What::Space, Some(tb), 0.99 * tb, tb);
        assert!((high - tb).abs() < 1.0 && (low - 0.9 * tb).abs() < 1.0);
        assert_eq!(room(What::Space, Some(tb), 0.0, tb), (0.0, tb));
        assert_eq!(room(What::Wear, None, 1.0, 2.0), (0.0, 10.0));
        assert_eq!(room(What::Heat(alerts::Part::Cpu), None, 44.0, 47.0), (40.0, 60.0));
        assert_eq!(room(What::Start, None, 20.0, 50.0), (0.0, 60.0));
    }
}
