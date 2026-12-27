// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Draws a window without a graphics card: for PCs where OpenGL doesn't work, and for pictures. A crate of its own, because this is the one part
//! that has to be fast: see its optimization level in the Cargo.toml of the workspace.

mod changes;

use std::collections::HashMap;
use std::num::NonZero;
use std::sync::LazyLock;

use egui::epaint::{ClippedPrimitive, ImageData, ImageDelta, Mesh, Primitive, Vertex};
use egui::{Color32, Pos2, Rect, TextureId, TextureOptions, TexturesDelta};

pub use changes::Changes;

/// So many dots are drawn faster than other threads are started.
const FEW: usize = 100_000;
/// More threads would only wait for the memory.
static HANDS: LazyLock<usize> = LazyLock::new(|| std::thread::available_parallelism().map_or(1, NonZero::get).min(4));

/// A part of the picture, in dots. The right and the low end are outside.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Area {
    pub left: usize,
    pub top: usize,
    pub right: usize,
    pub low: usize,
}

impl Area {
    pub fn is_empty(&self) -> bool {
        self.left >= self.right || self.top >= self.low
    }
    pub fn size(&self) -> usize {
        self.right.saturating_sub(self.left) * self.low.saturating_sub(self.top)
    }
    /// What both have.
    pub fn both(self, other: Area) -> Area {
        Area { left: self.left.max(other.left), top: self.top.max(other.top), right: self.right.min(other.right), low: self.low.min(other.low) }
    }
    /// The smallest one that has both inside.
    pub fn around(self, other: Area) -> Area {
        match (self.is_empty(), other.is_empty()) {
            (true, _) => other,
            (_, true) => self,
            _ => Area {
                left: self.left.min(other.left),
                top: self.top.min(other.top),
                right: self.right.max(other.right),
                low: self.low.max(other.low),
            },
        }
    }
}

struct Texture {
    wide: usize,
    high: usize,
    dots: Vec<Color32>,
    smooth: bool,
}

impl Texture {
    fn at(&self, x: i32, y: i32) -> Color32 {
        let (x, y) = (x.clamp(0, self.wide as i32 - 1) as usize, y.clamp(0, self.high as i32 - 1) as usize);
        self.dots[y * self.wide + x]
    }

    fn sample(&self, u: f32, v: f32) -> Color32 {
        let (x, y) = (u * self.wide as f32, v * self.high as f32);
        if !self.smooth {
            return self.at(x.floor() as i32, y.floor() as i32);
        }
        let (x, y) = (x - 0.5, y - 0.5);
        // letters lie on whole dots, or a rounding error next to them
        let (near_x, near_y) = (x.round(), y.round());
        if (x - near_x).abs() < 0.01 && (y - near_y).abs() < 0.01 {
            return self.at(near_x as i32, near_y as i32);
        }
        let (left, top) = (x.floor(), y.floor());
        let (right_share, low_share) = (x - left, y - top);
        let (left, top) = (left as i32, top as i32);
        let four = [self.at(left, top), self.at(left + 1, top), self.at(left, top + 1), self.at(left + 1, top + 1)].map(|c| c.to_array());
        let mix = |n: usize| {
            let row = |a: usize| f32::from(four[a][n]) * (1.0 - right_share) + f32::from(four[a + 1][n]) * right_share;
            (row(0) * (1.0 - low_share) + row(2) * low_share + 0.5) as u8
        };
        Color32::from_rgba_premultiplied(mix(0), mix(1), mix(2), mix(3))
    }

    fn take(&mut self, delta: &ImageDelta, [left, top]: [usize; 2]) {
        let ImageData::Color(image) = &delta.image;
        let [wide, high] = image.resolution();
        for y in 0..high {
            let (from, to) = (y * wide, (top + y) * self.wide + left);
            if let (Some(from), Some(to)) = (image.pixels().get(from..from + wide), self.dots.get_mut(to..to + wide)) {
                to.copy_from_slice(from);
            }
        }
    }
}

/// A picture of the window.
#[derive(Default)]
pub struct Canvas {
    pub wide: usize,
    pub high: usize,
    /// One dot after the other, each as 0x00RRGGBB.
    pub dots: Vec<u32>,
    textures: HashMap<TextureId, Texture>,
}

fn packed(c: Color32) -> u32 {
    let [r, g, b, a] = c.to_array();
    u32::from_be_bytes([a, r, g, b])
}

/// Color `c`, as alpha, red, green and blue multiplied by alpha, over what is there.
#[inline(always)]
fn over(below: &mut u32, c: u32) {
    let rest = 255 - (c >> 24);
    // red and blue at once. This is exactly n * rest / 255, rounded
    let two = (*below & 0xff_00ff) * rest + 0x80_0080;
    let two = ((two + ((two >> 8) & 0xff_00ff)) >> 8) & 0xff_00ff;
    let green = ((*below >> 8) & 0xff) * rest + 0x80;
    let green = (green + (green >> 8)) & 0xff00;
    *below = (two | green) + (c & 0xff_ffff);
}

/// The same for one that only adds light, and could add too much.
fn add(below: &mut u32, c: u32) {
    let rest = 255 - (c >> 24);
    let one = |shift: u32| (((c >> shift) & 0xff) + (((*below >> shift) & 0xff) * rest + 127) / 255).min(255) << shift;
    *below = one(16) | one(8) | one(0);
}

/// A premultiplied color never has a part above its alpha. One that only adds light does.
fn adds(c: Color32) -> bool {
    c.a() < c.r().max(c.g()).max(c.b())
}

#[inline(always)]
fn times(a: Color32, b: Color32) -> Color32 {
    let (a, b) = (a.to_array(), b.to_array());
    let [r, g, b, a] = std::array::from_fn(|n| ((u32::from(a[n]) * u32::from(b[n]) + 127) / 255) as u8);
    Color32::from_rgba_premultiplied(r, g, b, a)
}

fn fill(line: &mut [u32], c: Color32) {
    let dot = packed(c);
    if adds(c) {
        line.iter_mut().for_each(|below| add(below, dot));
    } else if c.a() == 255 {
        line.fill(dot & 0xff_ffff);
    } else if dot != 0 {
        line.iter_mut().for_each(|below| over(below, dot));
    }
}

fn put(below: &mut u32, c: Color32) {
    match c {
        Color32::TRANSPARENT => {}
        _ if adds(c) => add(below, packed(c)),
        _ => over(below, packed(c)),
    }
}

impl Canvas {
    pub fn resize(&mut self, wide: usize, high: usize) {
        (self.wide, self.high) = (wide.max(1), high.max(1));
        self.dots.resize(self.wide * self.high, 0);
    }

    pub fn whole(&self) -> Area {
        Area { left: 0, top: 0, right: self.wide, low: self.high }
    }

    /// The place on this canvas, with every dot that it touches.
    pub fn area(&self, place: Rect, ratio: f32) -> Area {
        let edge = |n: f32, most: usize| n.clamp(0.0, most as f32) as usize;
        Area {
            left: edge((place.left() * ratio).floor(), self.wide),
            top: edge((place.top() * ratio).floor(), self.high),
            right: edge((place.right() * ratio).ceil(), self.wide),
            low: edge((place.bottom() * ratio).ceil(), self.high),
        }
    }

    /// Takes new letters and pictures. True when one was replaced, so that what was drawn with it could look different now.
    pub fn take(&mut self, news: &TexturesDelta) -> bool {
        let mut replaced = false;
        for (id, deltas) in &news.set {
            for delta in deltas {
                match (delta.pos, self.textures.get_mut(id)) {
                    (Some(at), Some(old)) => old.take(delta, at),
                    (_, old) => {
                        replaced |= old.is_some();
                        let ImageData::Color(image) = &delta.image;
                        let ([wide, high], dots) = (image.resolution(), image.pixels().to_vec());
                        let smooth = delta.options.magnification == TextureOptions::LINEAR.magnification;
                        if wide > 0 && high > 0 && dots.len() == wide * high {
                            self.textures.insert(*id, Texture { wide, high, dots, smooth });
                        }
                    }
                }
            }
        }
        replaced
    }

    /// Draws one whole frame, on this ground.
    pub fn draw(&mut self, ground: Color32, news: &mut TexturesDelta, parts: &[ClippedPrimitive], ratio: f32) {
        self.take(news);
        self.paint(ground, parts, ratio, self.whole());
        self.free(news);
    }

    /// To be called after painting, because the last frame can still show them.
    pub fn free(&mut self, news: &mut TexturesDelta) {
        for id in &news.free {
            self.textures.remove(id);
        }
        news.clear();
    }

    /// Draws everything that is in this place, and nothing outside of it.
    pub fn paint(&mut self, ground: Color32, parts: &[ClippedPrimitive], ratio: f32, place: Area) {
        let place = place.both(self.whole());
        if place.is_empty() {
            return;
        }
        let hands = if place.size() < FEW { 1 } else { *HANDS };
        let (wide, high, textures) = (self.wide, self.high, &self.textures);
        let step = (place.low - place.top).div_ceil(hands);
        std::thread::scope(|scope| {
            let mut bands = self.dots[place.top * wide..place.low * wide].chunks_mut(step * wide).enumerate().map(|(n, lines)| {
                let top = place.top + n * step;
                Band { wide, high, area: Area { top, low: (top + step).min(place.low), ..place }, lines, textures, ratio }
            });
            let own = bands.next();
            for mut band in bands {
                scope.spawn(move || band.paint(ground, parts));
            }
            if let Some(mut band) = own {
                band.paint(ground, parts);
            }
        });
    }
}

/// Some lines of the canvas, for one thread.
struct Band<'a> {
    wide: usize,
    high: usize,
    area: Area,
    /// From the first line of the area on.
    lines: &'a mut [u32],
    textures: &'a HashMap<TextureId, Texture>,
    ratio: f32,
}

/// Places between the dots, in 1/256 of a dot as graphics cards have them. So all sums are exact, and neighbours never leave a gap.
const FINE: i64 = 256;

fn fine(n: f32) -> i64 {
    (n.clamp(-1e6, 1e6) * FINE as f32).round() as i64
}

/// The first dot whose middle isn't before this place.
fn first_dot(at: i64) -> i64 {
    (at - FINE / 2).div_euclid(FINE) + i64::from((at - FINE / 2).rem_euclid(FINE) != 0)
}

impl Band<'_> {
    fn paint(&mut self, ground: Color32, parts: &[ClippedPrimitive]) {
        let Area { left, top, right, low } = self.area;
        for y in top..low {
            self.line(y, left, right).fill(packed(ground) & 0xff_ffff);
        }
        for part in parts {
            // like the graphics card does: to the nearest dot
            let edge = |n: f32, most: usize| (n * self.ratio).round().clamp(0.0, most as f32) as usize;
            let r = part.clip_rect;
            let clip = Area {
                left: edge(r.left(), self.wide),
                top: edge(r.top(), self.high),
                right: edge(r.right(), self.wide),
                low: edge(r.bottom(), self.high),
            };
            let clip = clip.both(self.area);
            if clip.is_empty() {
                continue;
            }
            match &part.primitive {
                Primitive::Mesh(mesh) => self.mesh(mesh, clip),
                Primitive::Clear(place) => {
                    let place = Area {
                        left: edge(place.left(), self.wide),
                        top: edge(place.top(), self.high),
                        right: edge(place.right(), self.wide),
                        low: edge(place.bottom(), self.high),
                    };
                    let place = place.both(clip);
                    (place.top..place.low).filter(|_| !place.is_empty()).for_each(|y| self.line(y, place.left, place.right).fill(0));
                }
                Primitive::Callback(_) => {} // this app has none
            }
        }
    }

    fn line(&mut self, y: usize, left: usize, right: usize) -> &mut [u32] {
        let start = (y - self.area.top) * self.wide;
        &mut self.lines[start + left..start + right]
    }

    fn mesh(&mut self, mesh: &Mesh, clip: Area) {
        let Some(texture) = self.textures.get(&mesh.texture_id) else { return };
        let corner = |n: u32| mesh.vertices.get(n as usize).copied();
        let mut rest = mesh.indices.as_slice();
        while let [a, b, c, after @ ..] = rest {
            let (Some(p), Some(q), Some(r)) = (corner(*a), corner(*b), corner(*c)) else { return };
            // most of what there is are boxes and letters, which are made of two triangles
            if let [d, e, f, next @ ..] = after
                && let Some(last) = corner(*f)
                && (d, e) == (c, b)
                && upright(&p, &q, &r, &last)
            {
                self.boxed(&p, &last, texture, clip);
                rest = next;
                continue;
            }
            self.triangle([p, q, r], texture, clip);
            rest = after;
        }
    }

    /// An upright box of one color, with a part of a texture in it that isn't turned.
    fn boxed(&mut self, from: &Vertex, to: &Vertex, texture: &Texture, clip: Area) {
        let ratio = self.ratio;
        let range = |a: f32, b: f32, least: usize, most: usize| {
            let (a, b) = (first_dot(fine(a * ratio)), first_dot(fine(b * ratio)));
            (a.clamp(least as i64, most as i64) as usize, b.clamp(least as i64, most as i64) as usize)
        };
        let (left, right) = range(from.pos.x, to.pos.x, clip.left, clip.right);
        let (top, low) = range(from.pos.y, to.pos.y, clip.top, clip.low);
        if left >= right || top >= low {
            return;
        }
        let ink = from.color;
        if from.uv == to.uv {
            let c = times(texture.sample(from.uv.x, from.uv.y), ink);
            return (top..low).for_each(|y| fill(self.line(y, left, right), c));
        }
        // from the middle of a dot to its place in the texture
        let way = |a: f32, b: f32, u: f32, v: f32| {
            let step = (v - u) / ((b - a) * ratio);
            (u + (0.5 - a * ratio) * step, step)
        };
        let (u, u_step) = way(from.pos.x, to.pos.x, from.uv.x, to.uv.x);
        let (v, v_step) = way(from.pos.y, to.pos.y, from.uv.y, to.uv.y);
        for y in top..low {
            let v = v + y as f32 * v_step;
            for (x, below) in (left..).zip(self.line(y, left, right)) {
                put(below, times(texture.sample(u + x as f32 * u_step, v), ink));
            }
        }
    }

    /// A dot belongs to a triangle when its middle is inside, or on an upper or left edge. So neighbours never draw one twice.
    fn triangle(&mut self, c: [Vertex; 3], texture: &Texture, clip: Area) {
        if c.iter().any(|c| c.pos.any_nan()) {
            return;
        }
        let p = c.map(|c| (fine(c.pos.x * self.ratio), fine(c.pos.y * self.ratio)));
        let area = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[1].1 - p[0].1) * (p[2].0 - p[0].0);
        if area == 0 {
            return;
        }
        let (p, c) = if area > 0 { (p, c) } else { ([p[0], p[2], p[1]], [c[0], c[2], c[1]]) };
        let rows = |n: usize| (p[n].1, p[n].1);
        let (above, below) = [rows(1), rows(2)].into_iter().fold(rows(0), |all, one| (all.0.min(one.0), all.1.max(one.1)));
        let top = first_dot(above).max(clip.top as i64);
        let low = first_dot(below).min(clip.low as i64);

        // a dot is on the inner side of an edge where a * x + b * y + c isn't negative
        let sides: [(i64, i64, i64); 3] = std::array::from_fn(|n| {
            let (from, to) = (p[(n + 1) % 3], p[(n + 2) % 3]);
            let (a, b) = (from.1 - to.1, to.0 - from.0);
            let on_edge = a > 0 || (a == 0 && b > 0);
            (a, b, -(a * from.0 + b * from.1) - i64::from(!on_edge))
        });

        let one_colour = c[0].color == c[1].color && c[1].color == c[2].color;
        let one_place = c[0].uv == c[1].uv && c[1].uv == c[2].uv;
        let shown = texture.sample(c[0].uv.x, c[0].uv.y);
        let flat = (one_colour && one_place).then(|| times(shown, c[0].color));
        if flat == Some(Color32::TRANSPARENT) || one_place && shown == Color32::TRANSPARENT {
            return;
        }
        let ramp = Ramp::new(&c, self.ratio);

        for y in top..low {
            let at = y * FINE + FINE / 2;
            let (mut left, mut right) = (clip.left as i64, clip.right as i64);
            for (a, b, c) in sides {
                let k = a * (FINE / 2) + b * at + c;
                let a = a * FINE;
                match a {
                    0 if k < 0 => right = left,
                    0 => {}
                    _ if a > 0 => left = left.max((-k).div_euclid(a) + i64::from((-k).rem_euclid(a) != 0)),
                    _ => right = right.min(k.div_euclid(-a) + 1),
                }
            }
            if left >= right {
                continue;
            }
            let line = self.line(y as usize, left as usize, right as usize);
            if let Some(c) = flat {
                fill(line, c);
                continue;
            }
            let (x, y) = (left as f32 + 0.5, y as f32 + 0.5);
            let start = ramp.at(x, y);
            let solid = one_place && shown == Color32::WHITE;
            for (n, below) in line.iter_mut().enumerate() {
                let now: [f32; 6] = std::array::from_fn(|k| start[k] + n as f32 * ramp.right[k]);
                let ink = if one_colour { c[0].color } else { color(&now) };
                let dot = match () {
                    () if solid => ink,
                    () if one_place => times(shown, ink),
                    () => times(texture.sample(now[4], now[5]), ink),
                };
                put(below, dot);
            }
        }
    }
}

#[inline(always)]
fn color(now: &[f32; 6]) -> Color32 {
    let part = |n: usize| (now[n] + 0.5) as u8; // stays between 0 and 255 by itself
    Color32::from_rgba_premultiplied(part(0), part(1), part(2), part(3))
}

/// Are these the corners of an upright box, in the order of epaint, with one color and a texture that isn't turned?
fn upright(a: &Vertex, b: &Vertex, c: &Vertex, d: &Vertex) -> bool {
    let one_colour = a.color == b.color && b.color == c.color && c.color == d.color;
    let fits = |a: Pos2, b: Pos2, c: Pos2, d: Pos2| (a.y == b.y && c.y == d.y && a.x == c.x && b.x == d.x) || (a == b && b == c && c == d);
    let straight = a.pos.x < d.pos.x && a.pos.y < d.pos.y && fits(a.pos, b.pos, c.pos, d.pos);
    one_colour && straight && fits(a.uv, b.uv, c.uv, d.uv)
}

/// How the color and the place in the texture change over a triangle: red, green, blue, alpha, u, v.
struct Ramp {
    at: Pos2,
    start: [f32; 6],
    right: [f32; 6],
    down: [f32; 6],
}

impl Ramp {
    fn new(c: &[Vertex; 3], ratio: f32) -> Ramp {
        let all = c.map(|c| {
            let [r, g, b, a] = c.color.to_array().map(f32::from);
            [r, g, b, a, c.uv.x, c.uv.y]
        });
        let place = c.map(|c| c.pos * ratio);
        let (one, two) = (place[1] - place[0], place[2] - place[0]);
        let area = one.x * two.y - one.y * two.x;
        let slope = |up: f32, down: f32| if area == 0.0 { 0.0 } else { (up - down) / area };
        let step = |n: usize| (all[1][n] - all[0][n], all[2][n] - all[0][n]);
        Ramp {
            at: place[0],
            start: all[0],
            right: std::array::from_fn(|n| slope(step(n).0 * two.y, step(n).1 * one.y)),
            down: std::array::from_fn(|n| slope(step(n).1 * one.x, step(n).0 * two.x)),
        }
    }

    fn at(&self, x: f32, y: f32) -> [f32; 6] {
        std::array::from_fn(|n| self.start[n] + (x - self.at.x) * self.right[n] + (y - self.at.y) * self.down[n])
    }
}

#[cfg(test)]
mod tests;
