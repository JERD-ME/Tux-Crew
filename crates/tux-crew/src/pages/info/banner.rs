// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The top of the overview: the logo of the system, its name, the account, and the colours of the screen.

use std::path::Path;

use crate::image::Picture;
use crate::look::{Look, worn};
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Color32, Context, FontId, Rect, Response, Role, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, WidgetInfo, pos2, vec2};

/// Of the logo, in both directions. The second one is for a narrow window.
const SIDES: [f32; 2] = [104.0, 78.0];

/// The logo, read once.
pub struct Logo {
    picture: Picture,
    /// The picture at the size that it has on the screen, and where that was drawn.
    shown: Option<(usize, Context, TextureHandle)>,
}

impl Logo {
    /// None: it can't be read, or nothing is on it.
    pub fn read(path: &Path) -> Option<Logo> {
        let picture = Picture::read(path)?;
        picture.dots.iter().any(|d| d[3] > 128).then_some(Logo { picture, shown: None })
    }

    fn texture(&mut self, ctx: &Context, high: f32) -> TextureHandle {
        let side = ((high * ctx.pixels_per_point()).round() as usize).clamp(1, self.picture.wide.max(self.picture.high));
        if let Some((.., texture)) = self.shown.as_ref().filter(|(old, on, _)| *old == side && on == ctx) {
            return texture.clone();
        }
        let small = self.picture.within(side);
        let texture = ctx.load_texture("logo of the system", small.for_screen(), TextureOptions::LINEAR);
        self.shown = Some((side, ctx.clone(), texture.clone()));
        texture
    }

    /// Draws it into a square. How wide it is there.
    fn show(&mut self, ui: &Ui, place: Rect) -> f32 {
        let texture = self.texture(ui.ctx(), place.height());
        let size = texture.resolution_vec2();
        let size = size * (place.height() / size.max_elem());
        let at = Rect::from_min_size(pos2(place.left(), place.top() + (place.height() - size.y) / 2.0), size);
        ui.painter().image(texture.id(), at, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        size.x
    }
}

/// How high the banner is.
pub fn height(look: &Look) -> f32 {
    look.px(SIDES[0] + 6.0)
}

pub fn show(ui: &mut Ui, name: &str, account: &str, logo: Option<&mut Logo>) -> Response {
    let look = worn(ui);
    let s = &look.shades;
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height(&look)), Sense::hover());
    let about = format!("{name}, {account}");
    response.widget_info(|| WidgetInfo::labeled(Role::Image, true, &about));
    let narrow = rect.width() < look.px(360.0);
    let gap = look.px(if narrow { 10.0 } else { 24.0 });
    let mut left = rect.left() + if narrow { 0.0 } else { look.px(8.0) };
    if let Some(logo) = logo {
        let side = look.px(SIDES[usize::from(narrow)]);
        left += logo.show(ui, Rect::from_min_size(pos2(left, rect.top()), vec2(side, side))) + gap;
    }
    let room = rect.right() - left;
    let laid = |words: &str, font: FontId, shade: Color32, rows: usize| {
        let mut job = LayoutJob::single_section(words.into(), TextFormat { font_id: font, color: shade, ..TextFormat::default() });
        job.wrap = TextWrapping { max_width: room, max_rows: rows, ..TextWrapping::default() };
        ui.painter().layout_job(job)
    };
    // in large letters where they have room, and otherwise in two lines
    let big = laid(name, FontId::new((look.letters * 1.6).round(), look.strong().family), s.fg, 1);
    let title = if big.elided { laid(name, look.strong(), s.fg, 2) } else { big };
    let who = laid(account, look.font(), s.dim, 1);
    let cut = title.elided || who.elided;
    let line = look.line;
    let mut y = rect.top();
    let high = title.size().y;
    ui.painter().galley(pos2(left, y).round(), title, s.fg);
    y += high.max(line * 1.8);
    let high = who.size().y;
    ui.painter().galley(pos2(left, y).round(), who, s.dim);
    y += high + line * 0.5;
    let side = (line * 2.0).min(room / 5.0).round();
    for (n, shade) in [s.raised, s.line, s.dim, s.fg, s.mark].into_iter().enumerate() {
        let place = Rect::from_min_size(pos2(left + n as f32 * side, y).round(), vec2(side - look.px(4.0), line));
        ui.painter().rect(place, 0.0, shade, Stroke::new(1.0, s.line), StrokeKind::Inside);
    }
    if cut { response.on_hover_text(about) } else { response }
}

#[cfg(test)]
mod tests {
    use super::*;
    use resvg::tiny_skia;

    fn read(name: &str, raw: &[u8]) -> Option<Logo> {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(name);
        std::fs::write(&path, raw).unwrap();
        Logo::read(&path)
    }

    fn drawing(inside: &str) -> Vec<u8> {
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20">{inside}</svg>"#).into_bytes()
    }

    #[test]
    fn a_drawing_keeps_its_proportions() {
        let logo = read("a.svg", &drawing(r##"<rect width="40" height="20" fill="#3060c0"/>"##)).unwrap();
        assert_eq!((logo.picture.wide, logo.picture.high), (256, 128));
    }

    #[test]
    fn pictures_and_broken_files() {
        let mut pixmap = tiny_skia::Pixmap::new(8, 8).unwrap();
        pixmap.fill(tiny_skia::Color::from_rgba8(200, 100, 0, 255));
        assert!(read("a.png", &pixmap.encode_png().unwrap()).is_some());
        for (name, raw) in [("a.png", b"no picture".to_vec()), ("a.svg", b"<svg".to_vec()), ("a.svg", drawing("")), ("a.png", vec![])] {
            assert!(read(name, &raw).is_none(), "{name}");
        }
        assert!(Logo::read(Path::new("/nowhere/a.png")).is_none());
    }

    #[test]
    fn the_average_of_what_was_there() {
        let picture = Picture { wide: 4, high: 1, dots: vec![[0, 0, 0, 255], [100, 0, 0, 255], [200, 0, 0, 255], [200, 0, 0, 255]] };
        assert_eq!(picture.scaled(2, 1).dots, [[50, 0, 0, 255], [200, 0, 0, 255]]);
        assert_eq!(picture.scaled(8, 1).dots[2], [100, 0, 0, 255]);
    }
}
