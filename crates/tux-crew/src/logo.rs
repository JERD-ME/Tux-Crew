// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The crew: a penguin for every section of the menu, drawn for this app. They belong to the old screen: one colour, and gone when that look is off.

use crew::tr;
use egui::{Color32, ColorImage, Context, Id, Rect, TextureHandle, TextureOptions, Ui, pos2, vec2};
use resvg::{tiny_skia, usvg};

use crate::look::Look;

/// The colours in the files: bright, dim and the ground.
const INKS: [&str; 3] = ["#5df08c", "#1f7a3f", "#07110a"];

macro_rules! art { ($($name:literal),+ $(,)?) => { [$(($name, include_str!(concat!("../art/", $name, ".svg")))),+] }; }
const ART: [(&str, &str); 16] = art![
    "crew",
    "doctor",
    "janitor",
    "guard",
    "watchman",
    "mechanic",
    "operator",
    "butler",
    "head-doctor",
    "head-janitor",
    "head-guard",
    "head-watchman",
    "head-mechanic",
    "head-operator",
    "head-butler",
    "head-settings",
];

const ICON: &str = include_str!("../art/icon.svg");

/// What each one does. The names are those of the sections in the menu.
pub fn job(section: &str) -> String {
    match section {
        "DOCTOR" => tr!("finds out what's wrong, and fixes it"),
        "JANITOR" => tr!("cleans up"),
        "GUARD" => tr!("keeps strangers out"),
        "WATCHMAN" => tr!("shows what the PC is doing"),
        "MECHANIC" => tr!("sets up the machine"),
        "OPERATOR" => tr!("keeps you connected"),
        "BUTLER" => tr!("takes care of things on time"),
        _ => String::new(),
    }
}

fn hex(c: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

/// A drawing in these three colours, this many dots high.
fn draw(name: &str, inks: [Color32; 3], high: u32) -> Option<ColorImage> {
    let mut text = ART.iter().find(|a| a.0 == name)?.1.to_string();
    // in two steps, because a colour on the screen can be one of the file's
    for (number, ink) in INKS.iter().enumerate() {
        text = text.replace(ink, &format!("[{number}]"));
    }
    for (number, ink) in inks.iter().enumerate() {
        text = text.replace(&format!("[{number}]"), &hex(*ink));
    }
    let tree = usvg::Tree::from_str(&text, &usvg::Options::default(), &usvg::Resolvers::default()).ok()?;
    let scale = high as f32 / tree.size().height();
    let wide = (tree.size().width() * scale).round() as u32;
    let mut picture = tiny_skia::Pixmap::new(wide, high)?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut picture.as_mut());
    Some(ColorImage::from_rgba_premultiplied([wide as usize, high as usize], picture.data()))
}

/// Drawn once for each colour and size, and kept while it is in use.
fn texture(ctx: &Context, name: &str, inks: [Color32; 3], high: f32) -> Option<TextureHandle> {
    let dots = (high * ctx.pixels_per_point()).round().max(1.0) as u32;
    let id = Id::unique(("logo", name, inks));
    if let Some((old, kept)) = ctx.data(|d| d.get_temp::<(u32, TextureHandle)>(id)).filter(|(old, _)| *old == dots) {
        debug_assert_eq!(old, dots);
        return Some(kept);
    }
    let made = ctx.load_texture(name, draw(name, inks, dots)?, TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, (dots, made.clone())));
    Some(made)
}

fn on_screen(look: &Look) -> [Color32; 3] {
    [look.shades.fg, look.shades.dim, look.shades.bg]
}

/// The one whose section is open, or all of them.
pub fn show(ui: &mut Ui, look: &Look, section: &str, high: f32) {
    let known = !job(section).is_empty();
    let name = if known { section.to_lowercase() } else { "crew".into() };
    let Some(picture) = texture(ui.ctx(), &name, on_screen(look), high) else { return };
    let size = picture.resolution_vec2();
    let (rect, seen) = ui.allocate_exact_size(vec2((high * size.x / size.y).round(), high), egui::Sense::hover());
    let words = if known {
        tr!("A penguin: the {name}", name = crew::words::capital(section))
    } else {
        tr!("Three penguins: a doctor, a janitor and a guard")
    };
    seen.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, &words));
    ui.painter().image(picture.id(), rect, WHOLE, Color32::WHITE);
}

const WHOLE: Rect = Rect { min: pos2(0.0, 0.0), max: pos2(1.0, 1.0) };

/// The head of the one who works in a section, for the menu. chosen: on the line that is chosen.
pub fn head(ui: &Ui, look: &Look, section: &str, place: Rect, chosen: bool) {
    let s = &look.shades;
    let inks = if chosen { [s.bg, s.dim, s.fg] } else { on_screen(look) };
    if let Some(picture) = texture(ui.ctx(), &format!("head-{}", section.to_lowercase()), inks, place.height()) {
        ui.painter().image(picture.id(), place, WHOLE, Color32::WHITE);
    }
}

/// The picture of the window in the desktop's lists. It doesn't belong to a look.
pub fn icon() -> egui::IconData {
    icon_of(128)
}

/// So many dots wide and high.
pub fn icon_of(side: u32) -> egui::IconData {
    let mut picture = tiny_skia::Pixmap::new(side, side).expect("a small picture");
    if let Ok(tree) = usvg::Tree::from_str(ICON, &usvg::Options::default(), &usvg::Resolvers::default()) {
        let scale = side as f32 / tree.size().height();
        resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut picture.as_mut());
    }
    let plain = picture.pixels().iter().map(|p| p.demultiply());
    let rgba = plain.flat_map(|p| [p.red(), p.green(), p.blue(), p.alpha()]).collect();
    egui::IconData { rgba, width: side, height: side }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_drawing_has_only_the_colours_of_the_screen() {
        let inks = [Color32::from_rgb(200, 0, 0), Color32::from_rgb(100, 0, 0), Color32::from_rgb(20, 0, 0)];
        for (name, _) in ART {
            let picture = draw(name, inks, 60).expect(name);
            assert_eq!(picture.resolution()[1], 60);
            assert!(picture.pixels().iter().all(|c| c.g() == 0 && c.b() == 0), "{name}");
            assert!(picture.pixels().iter().any(|c| c.r() > 150), "{name}");
        }
    }
}
