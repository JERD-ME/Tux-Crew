// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Draws what a window shows without opening one: for tests, and for the pictures in the manual.

use crew_paint::Canvas;
use egui::{Context, Event, PointerButton, Pos2, RawInput, Rect, Shape, Ui, Vec2, pos2};

use crate::look::of_context;

pub struct Stage {
    pub ctx: Context,
    pub size: Vec2,
    pub ratio: f32,
    pub time: f64,
    canvas: Canvas,
    /// Each line of text in the last frame that can be seen, and where it stands.
    lines: Vec<(String, Rect)>,
    /// Those whose beginning or end is outside of what can be seen.
    cut: Vec<(String, Rect)>,
}

/// The lines of text in this shape, as far as they can be seen, and those that are cut off at a side.
fn lines_of(shape: &Shape, seen: Rect, into: &mut Vec<(String, Rect)>, cut: &mut Vec<(String, Rect)>) {
    match shape {
        Shape::Vec(all) => all.iter().for_each(|shape| lines_of(shape, seen, into, cut)),
        Shape::Text(text) if text.angle == 0.0 => {
            for row in &text.galley.rows {
                let whole = row.visuals.mesh_bounds.translate(row.pos.to_vec2() + text.pos.to_vec2());
                let place = whole.intersect(seen);
                if place.is_positive() {
                    if whole.right() > seen.right() + 1.5 || whole.left() < seen.left() - 1.5 {
                        cut.push((row.text(), place));
                    }
                    into.push((row.text(), place));
                }
            }
        }
        // a frame that goes on beyond the clip was made too wide by what is in it, even if that is further down
        Shape::Rect(frame) if frame.stroke.width > 0.0 && frame.rect.intersects(seen) && frame.rect.right() > seen.right() + 1.5 => {
            cut.push((format!("a frame, by {:.0}", frame.rect.right() - seen.right()), frame.rect.intersect(seen)));
        }
        _ => {}
    }
}

impl Stage {
    pub fn new(ctx: Context, wide: f32, high: f32, ratio: f32) -> Stage {
        Stage { ctx, size: Vec2::new(wide, high), ratio, time: 0.0, canvas: Canvas::default(), lines: vec![], cut: vec![] }
    }

    /// One frame, with what the user does in it.
    pub fn frame(&mut self, events: Vec<Event>, draw: impl FnMut(&mut Ui)) {
        self.time += 0.05;
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), self.size)),
            time: Some(self.time),
            events,
            focused: true,
            ..Default::default()
        };
        if let Some(window) = input.viewports.get_mut(&input.viewport_id) {
            window.native_pixels_per_point = Some(self.ratio);
            window.focused = Some(true);
        }
        let mut out = self.ctx.run_ui(input, draw);
        self.lines.clear();
        self.cut.clear();
        let window = Rect::from_min_size(pos2(0.0, 0.0), self.size);
        for s in &out.shapes {
            lines_of(&s.shape, s.clip_rect.intersect(window), &mut self.lines, &mut self.cut);
        }
        // where one can move sideways, the rest can be reached
        let sideways: Vec<Rect> = out.shapes.iter().filter(|s| matches!(&s.shape, Shape::Vec(all) if all.is_empty())).map(|s| s.clip_rect).collect();
        self.cut.retain(|(_, place)| !sideways.iter().any(|part| part.contains_rect(*place)));
        let parts = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        self.canvas.resize((self.size.x * self.ratio) as usize, (self.size.y * self.ratio) as usize);
        self.canvas.draw(of_context(&self.ctx).shades.bg, &mut out.textures_delta, &parts, out.pixels_per_point);
    }

    /// Presses the mouse at a place.
    pub fn click(&mut self, at: Pos2, mut draw: impl FnMut(&mut Ui)) {
        let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Default::default() };
        self.frame(vec![Event::PointerMoved(at)], &mut draw);
        self.frame(vec![button(true)], &mut draw);
        self.frame(vec![button(false)], &mut draw);
    }

    /// Lines of text in the last frame that stand on top of each other. The same words in the same place are only one of them, drawn anew.
    pub fn muddled(&self) -> Vec<String> {
        let mut found = vec![];
        for (n, (one, a)) in self.lines.iter().enumerate() {
            for (two, b) in &self.lines[n + 1..] {
                let both = a.intersect(*b);
                if both.width() > 1.5 && both.height() > 1.5 && !(one == two && a.min.distance(b.min) < 1.5) {
                    found.push(format!("{one:?} and {two:?} at {:.0}, {:.0}", both.left(), both.top()));
                }
            }
        }
        found
    }

    /// Lines of text in the last frame that don't fit in the width that there is for them.
    pub fn cut_off(&self) -> Vec<String> {
        self.cut.iter().map(|(words, place)| format!("{words:?} at {:.0}, {:.0}", place.left(), place.top())).collect()
    }

    /// How many dots of the last frame have this colour.
    pub fn dots_of(&self, colour: egui::Color32) -> usize {
        let wanted = u32::from_be_bytes([0, colour.r(), colour.g(), colour.b()]);
        self.canvas.dots.iter().filter(|dot| **dot & 0xff_ffff == wanted).count()
    }

    /// The last frame, as a picture file of the simplest kind (PPM).
    pub fn save(&self, file: &std::path::Path) -> std::io::Result<()> {
        let mut out = format!("P6\n{} {}\n255\n", self.canvas.wide, self.canvas.high).into_bytes();
        out.extend(self.canvas.dots.iter().flat_map(|dot| dot.to_be_bytes().into_iter().skip(1)));
        std::fs::write(file, out)
    }
}
