// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The pictures of apps, for the lists that have them in front of the names. They are read in a thread, so that no list waits for them.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use crew::icons::Icons;
use egui::{Color32, ColorImage, Context, Id, Rect, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2, pos2, vec2};

use crate::app::App;
use crate::bridge::{Bridge, whole};
use crate::image::Picture;

/// So many different ones are kept. Nobody has that many apps open.
const MOST: usize = 400;

/// For which size in dots it was looked up, and what was found. None: there is none, or it can't be read.
type Found = (u32, Option<Arc<ColorImage>>);

#[derive(Default)]
pub struct AppIcons {
    seen: HashMap<String, Found>,
    busy: bool,
}

impl AppIcons {
    /// Reads those that aren't known yet. high: of a line of text, in points. own: finds this again in the app.
    pub fn read<'a>(
        &mut self,
        ctx: &Context,
        bridge: &mut Bridge,
        high: f32,
        names: impl Iterator<Item = &'a str>,
        own: impl FnOnce(&mut App) -> &mut AppIcons + Send + 'static,
    ) {
        if self.busy {
            return;
        }
        let side = (high * ctx.pixels_per_point()).round().clamp(8.0, 256.0) as u32;
        let names: BTreeSet<&str> = names.filter(|n| !n.is_empty()).collect();
        if self.seen.len() > MOST {
            // a page can want more than that at once
            self.seen.retain(|name, _| names.contains(name.as_str()));
        }
        let known = |name: &str| self.seen.get(name).is_some_and(|(of, _)| *of == side);
        let new: BTreeSet<String> = names.into_iter().filter(|n| !known(n)).map(String::from).collect();
        if new.is_empty() {
            return;
        }
        self.busy = true;
        let work = move |work: &crate::bridge::Work| {
            let icons = Icons::new(&work.pc);
            let read = |name: &String| {
                let picture = Picture::read(&icons.file(name, side)?)?.within(side as usize);
                Some(Arc::new(picture.for_screen()))
            };
            // one that fails doesn't take the others with it
            let read = |name: String| (whole(|| read(&name)).ok().flatten(), name);
            new.into_iter().map(read).map(|(picture, name)| (name, (side, picture))).collect::<Vec<_>>()
        };
        bridge.quietly(work, move |app, found| {
            let icons = own(app);
            icons.busy = false;
            icons.seen.extend(found.unwrap_or_default());
        });
    }

    pub fn has(&self, name: &str) -> bool {
        self.seen.get(name).is_some_and(|(_, picture)| picture.is_some())
    }

    /// Draws the picture of an app into this place, or a sign for all that have none, so that the names stay in line.
    pub fn draw(&self, ui: &Ui, name: &str, place: Rect, shade: Color32) {
        let side = place.width().min(place.height());
        if let Some((dots, Some(picture))) = self.seen.get(name) {
            // the graphics card has it from the first time on
            let id = Id::unique(("app", name, dots));
            let there = ui.ctx().data(|d| d.get_temp::<TextureHandle>(id));
            let picture = there.unwrap_or_else(|| {
                let made = ui.ctx().load_texture(name, picture.clone(), TextureOptions::LINEAR);
                ui.ctx().data_mut(|d| d.insert_temp(id, made.clone()));
                made
            });
            let size = picture.resolution_vec2();
            let at = Rect::from_center_size(place.center(), size * (side / size.max_elem().max(1.0)));
            ui.painter().image(picture.id(), at.round(), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            return;
        }
        // a small window
        let shade = shade.gamma_multiply(0.45);
        let frame = Rect::from_center_size(place.center(), vec2(side * 0.8, side * 0.68)).round();
        ui.painter().rect_stroke(frame, 2.0, Stroke::new(1.0, shade), StrokeKind::Inside);
        ui.painter().rect_filled(Rect::from_min_size(frame.min, Vec2::new(frame.width(), (side * 0.2).round())), 1.0, shade);
    }
}
