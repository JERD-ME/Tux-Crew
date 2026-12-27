// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.

use std::sync::Arc;

use egui::epaint::{ClippedShape, TessellationOptions, Tessellator};
use egui::{ColorImage, Mesh, Shape, Stroke, pos2, vec2};

use super::*;

const CLIP: Rect = Rect { min: pos2(0.0, 0.0), max: pos2(80.0, 80.0) };

fn clipped(shapes: Vec<Shape>) -> Vec<ClippedShape> {
    shapes.into_iter().map(|shape| ClippedShape { clip_rect: CLIP, shape, transform_after_tessellation: Default::default() }).collect()
}

fn parts(shapes: Vec<ClippedShape>, ratio: f32, feathering: bool) -> Vec<ClippedPrimitive> {
    let options = TessellationOptions { feathering, ..Default::default() };
    Tessellator::new(ratio, options, [1, 1], vec![]).tessellate_shapes(shapes)
}

fn blank(ratio: f32) -> Canvas {
    let white = ImageDelta::full(ImageData::Color(Arc::new(ColorImage::filled([1, 1], Color32::WHITE))), TextureOptions::LINEAR);
    let mut news = TexturesDelta::default();
    news.push(TextureId::default(), white);
    let mut canvas = Canvas::default();
    canvas.resize((100.0 * ratio) as usize, (100.0 * ratio) as usize);
    assert!(!canvas.take(&news));
    assert!(canvas.take(&news), "the letters are others now");
    news.clear();
    canvas
}

fn drawn(shapes: Vec<Shape>, ratio: f32) -> Canvas {
    let mut canvas = blank(ratio);
    canvas.paint(Color32::BLACK, &parts(clipped(shapes), ratio, false), ratio, canvas.whole());
    canvas
}

#[test]
fn boxes_end_where_they_should() {
    for ratio in [1.0, 1.5, 2.0] {
        let block = Rect::from_min_max(pos2(20.0, 30.0), pos2(90.0, 50.0));
        let picture = drawn(vec![Shape::rect_filled(block, 0.0, Color32::from_rgb(9, 8, 7))], ratio);
        let filled: Vec<usize> = (0..picture.dots.len()).filter(|n| picture.dots[*n] == 0x09_0807).collect();
        assert_eq!(filled.len(), (60.0 * 20.0 * ratio * ratio) as usize); // the clip cuts it off at 80
        assert_eq!(filled[0], (30.0 * ratio) as usize * picture.wide + (20.0 * ratio) as usize);
    }
}

#[test]
fn neighbours_do_not_overlap() {
    // light that adds up: a dot that is drawn twice would be brighter, and one that is left out dark
    let light = Color32::from_rgba_premultiplied(100, 0, 0, 0);
    let mut fan = Mesh::default();
    let middle = pos2(41.3, 38.7);
    let around: Vec<Pos2> = (0..31).map(|n| middle + 70.0 * vec2((n as f32 * 0.2027).cos(), (n as f32 * 0.2027).sin())).collect();
    for n in 0..31 {
        let first = fan.vertices.len() as u32;
        [middle, around[n], around[(n + 1) % 31]].into_iter().for_each(|p| fan.colored_vertex(p, light));
        fan.add_triangle(first, first + 1, first + 2);
    }
    let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(80.0, 80.0));
    for shape in [Shape::rect_filled(whole, 0.0, light), Shape::mesh(fan)] {
        let picture = drawn(vec![shape], 1.0);
        let other = (0..80 * 80).map(|n| picture.dots[n / 80 * picture.wide + n % 80]).find(|dot| *dot != 0x64_0000);
        assert_eq!(other, None);
    }
}

#[test]
fn colors_mix_as_they_should() {
    let round = |n: f64| (n + 0.5).floor() as u32;
    for alpha in 0..=255u8 {
        for below in [0u8, 1, 77, 128, 200, 254, 255] {
            let c = Color32::from_rgba_premultiplied(alpha, alpha / 2, 0, alpha);
            let mut dot = u32::from_be_bytes([0, below, below, below]);
            put(&mut dot, c);
            let rest = f64::from(below) * (1.0 - f64::from(alpha) / 255.0);
            let [_, r, g, b] = dot.to_be_bytes().map(u32::from);
            assert_eq!([r, g, b], [round(rest) + u32::from(alpha), round(rest) + u32::from(alpha / 2), round(rest)], "{alpha} {below}");
        }
    }
    let mut dot = 0xf0_1020;
    put(&mut dot, Color32::from_rgb_additive(0x20, 0x20, 0x20));
    assert_eq!(dot, 0xff_3040);
}

/// A page with all kinds of shapes, with a cursor that blinks and a box that moves.
fn page(blink: bool, at: f32) -> Vec<ClippedShape> {
    let mut mesh = Mesh::default();
    for (x, y, c) in [(0.0, 0.0, Color32::from_white_alpha(9)), (80.0, 0.0, Color32::TRANSPARENT), (3.0, 80.0, Color32::from_black_alpha(90))] {
        mesh.colored_vertex(pos2(x, y), c);
    }
    mesh.add_triangle(0, 1, 2);
    let mut all = vec![
        Shape::circle_filled(pos2(30.0, 30.0), 22.0, Color32::from_rgb(200, 90, 20)),
        Shape::line_segment([pos2(3.0, 70.0), pos2(77.0, 11.0)], Stroke::new(3.3, Color32::LIGHT_BLUE)),
        Shape::rect_filled(Rect::from_min_size(pos2(at, 44.4), vec2(9.0, 7.7)), 3.0, Color32::from_rgba_unmultiplied(90, 200, 90, 128)),
        Shape::mesh(mesh),
    ];
    if blink {
        all.insert(2, Shape::rect_filled(Rect::from_min_size(pos2(60.0, 60.0), vec2(4.0, 9.0)), 0.0, Color32::RED));
    }
    clipped(all)
}

#[test]
fn a_part_looks_like_in_the_whole_picture() {
    for ratio in [1.0, 1.25, 2.0] {
        let (mut kept, mut changes) = (blank(ratio), Changes::default());
        changes.since_last(vec![]);
        kept.paint(Color32::DARK_GRAY, &[], ratio, kept.whole());
        for (n, (blink, at)) in [(true, 9.0), (false, 9.0), (true, 9.0), (true, 9.0), (true, 21.0), (false, 40.0)].into_iter().enumerate() {
            let place = changes.since_last(page(blink, at));
            assert_eq!(place.is_positive(), n != 3, "the place when nothing has changed");
            assert!(n == 0 || n == 5 || place.area() < 500.0, "{place:?}");
            let area = kept.area(place, ratio);
            kept.paint(Color32::DARK_GRAY, &parts(changes.inside(place), ratio, true), ratio, area);
            let mut whole = blank(ratio);
            whole.paint(Color32::DARK_GRAY, &parts(page(blink, at), ratio, true), ratio, whole.whole());
            assert!(kept.dots == whole.dots, "frame {n} at {ratio}");
        }
    }
}

#[test]
fn many_threads_draw_the_same_as_one() {
    let (mut many, mut one) = (blank(8.0), blank(8.0));
    let page = parts(page(true, 33.0), 8.0, true);
    many.paint(Color32::BLACK, &page, 8.0, many.whole());
    for top in (0..800).step_by(50) {
        one.paint(Color32::BLACK, &page, 8.0, Area { top, low: top + 50, ..one.whole() });
    }
    assert!(many.dots == one.dots && many.dots.iter().any(|dot| *dot != 0));
}

#[test]
fn odd_meshes_do_no_harm() {
    let mut canvas = blank(1.0);
    let mut mesh = Mesh::default();
    let odd = [f32::NAN, f32::INFINITY, -1e30, 0.0, 1e30, f32::NEG_INFINITY];
    odd.iter().for_each(|x| odd.iter().for_each(|y| mesh.colored_vertex(pos2(*x, *y), Color32::from_white_alpha(3))));
    mesh.indices = (0..36u32 * 36).map(|n| (n * 7) % 38).collect();
    let mut other = mesh.clone();
    other.texture_id = TextureId::User(7); // there is none
    let parts = [mesh, other].map(|mesh| ClippedPrimitive { clip_rect: Rect::EVERYTHING, primitive: Primitive::Mesh(mesh) });
    canvas.paint(Color32::BLACK, &parts, 1.0, canvas.whole());
    canvas.resize(0, 0);
    canvas.paint(Color32::BLACK, &parts, 1.0, canvas.whole());
}
