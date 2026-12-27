// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Finds out where a frame looks different from the last one, so that only this place is drawn: a blinking cursor shouldn't cost a whole window.

use egui::emath::TSTransform;
use egui::epaint::ClippedShape;
use egui::{Rect, Shape};

/// Soft edges reach a little further than the shape.
const SOFT: f32 = 2.0;

#[derive(Default)]
pub struct Changes {
    last: Vec<ClippedShape>,
}

/// Everything that this can touch.
fn reach(one: &ClippedShape) -> Rect {
    if one.transform_after_tessellation != TSTransform::IDENTITY {
        return one.clip_rect;
    }
    let place = match &one.shape {
        Shape::Text(text) => text.visual_bounding_rect().union(text.galley.rect.translate(text.pos.to_vec2())),
        shape => shape.visual_bounding_rect(),
    };
    if place.is_positive() || place.is_finite() { place.expand(SOFT).intersect(one.clip_rect) } else { Rect::NOTHING }
}

impl Changes {
    /// Remembers this frame. Returns the place that looks different now, which is empty when nothing does.
    pub fn since_last(&mut self, new: Vec<ClippedShape>) -> Rect {
        let old = std::mem::replace(&mut self.last, new);
        let new = &self.last;
        let least = old.len().min(new.len());
        let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
        let end = old.iter().rev().zip(new.iter().rev()).take(least - start).take_while(|(a, b)| a == b).count();
        let (old, new) = (&old[start..old.len() - end], &new[start..new.len() - end]);
        let all = |some: &[ClippedShape]| some.iter().map(reach).filter(Rect::is_positive).fold(Rect::NOTHING, Rect::union);
        if old.len() != new.len() {
            return all(old).union(all(new));
        }
        // the same shapes in the same order: most of those in between can still look the same
        let other = old.iter().zip(new).filter(|(a, b)| a != b);
        other.flat_map(|(a, b)| [reach(a), reach(b)]).filter(Rect::is_positive).fold(Rect::NOTHING, Rect::union)
    }

    /// What there is to draw in this place, from the lowest to the highest.
    pub fn inside(&self, place: Rect) -> Vec<ClippedShape> {
        self.last.iter().filter(|one| reach(one).intersects(place)).cloned().collect()
    }
}
