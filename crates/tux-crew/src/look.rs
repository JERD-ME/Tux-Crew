// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The look: an old computer with a screen of one colour, or that of the user's own desktop. All colours, fonts and sizes come from here.

use std::sync::Arc;

use crew::desk::{Colour, Desk, contrast, light_of};
use crew::loads::Kind;
use crew::settings::Settings;
use crew::step::Mark;
use crew::{tr, word};
use egui::epaint::text::VariationCoords;
use egui::style::{HandleShape, ScrollStyle, TextCursorStyle, WidgetVisuals};
use egui::{
    Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Id, Margin, Stroke, Style, TextStyle, Theme, Ui, Visuals, vec2,
};

pub const RETRO: &str = "retro-look";
pub const COLOUR: &str = "colour";
pub const EFFECTS: &str = "screen-effects";
/// Heights of a line. The retro font is drawn on a grid, so it looks best at whole steps of 4.
pub const SIZES: [(i64, &str); 5] =
    [(16, word!("Small")), (20, word!("Normal")), (24, word!("Large")), (28, word!("Larger")), (32, word!("Largest"))];

/// Each screen has one colour, brighter or darker. In this order: screen, boxes, borders, hints, text, titles
type Screen = [Colour; 6];
pub const SCREENS: [(&str, &str, Screen); 8] = [
    ("red", word!("Red"), [[0x14, 0x06, 0x05], [0x1f, 0x0b, 0x09], [0xa0, 0x3c, 0x34], [0xdf, 0x62, 0x58], [0xff, 0x82, 0x78], [0xff, 0xa1, 0x99]]),
    (
        "orange",
        word!("Orange"),
        [[0x14, 0x0b, 0x03], [0x1f, 0x11, 0x06], [0x96, 0x51, 0x1a], [0xd0, 0x76, 0x2f], [0xff, 0x9a, 0x4a], [0xff, 0xac, 0x6b]],
    ),
    (
        "amber",
        word!("Amber"),
        [[0x13, 0x0d, 0x03], [0x1d, 0x14, 0x05], [0x8a, 0x5d, 0x12], [0xc9, 0x8e, 0x2b], [0xff, 0xb6, 0x3d], [0xff, 0xc2, 0x5e]],
    ),
    (
        "yellow",
        word!("Yellow"),
        [[0x10, 0x0f, 0x04], [0x1a, 0x18, 0x06], [0x7c, 0x74, 0x18], [0xb5, 0xaa, 0x35], [0xf6, 0xe8, 0x4f], [0xff, 0xf2, 0x67]],
    ),
    (
        "green",
        word!("Green"),
        [[0x07, 0x11, 0x0a], [0x0b, 0x1a, 0x10], [0x1f, 0x7a, 0x3c], [0x3f, 0xae, 0x62], [0x5d, 0xf0, 0x8c], [0x6f, 0xff, 0x9d]],
    ),
    ("blue", word!("Blue"), [[0x04, 0x0d, 0x15], [0x08, 0x16, 0x22], [0x2c, 0x6c, 0xa3], [0x4d, 0x96, 0xd6], [0x6f, 0xbc, 0xff], [0x90, 0xcb, 0xff]]),
    (
        "indigo",
        word!("Indigo"),
        [[0x08, 0x08, 0x1a], [0x0e, 0x0f, 0x27], [0x4d, 0x50, 0xc0], [0x81, 0x83, 0xe6], [0xa3, 0xa5, 0xff], [0xbd, 0xbe, 0xff]],
    ),
    (
        "violet",
        word!("Violet"),
        [[0x13, 0x06, 0x1a], [0x1e, 0x0c, 0x28], [0x86, 0x45, 0xa8], [0xb9, 0x6f, 0xe0], [0xdb, 0x96, 0xff], [0xe6, 0xb7, 0xff]],
    ),
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Effects {
    Off,
    Light,
    Strong,
}

impl Effects {
    pub const ALL: [(Effects, &str, &str); 3] =
        [(Effects::Off, "off", word!("Off")), (Effects::Light, "light", word!("Light")), (Effects::Strong, "strong", word!("Strong"))];

    /// Light of a row, dark of the next, dark of the corners. Each from 0 to 255
    pub fn strength(self) -> [u8; 3] {
        match self {
            Effects::Off => [0; 3],
            Effects::Light => [14, 42, 80],
            Effects::Strong => [30, 74, 135],
        }
    }
}

/// Which family of desktops the shapes come from, when the retro look is off.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// Small corners, and buttons with an edge.
    Kde,
    /// Round corners, and flat buttons without an edge.
    Gnome,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shades {
    /// The ground.
    pub bg: Color32,
    /// Boxes and fields.
    pub raised: Color32,
    pub line: Color32,
    /// Hints.
    pub dim: Color32,
    pub fg: Color32,
    /// Titles.
    pub hi: Color32,
    /// The ground of what is chosen, and the text on it.
    pub mark: Color32,
    pub ink: Color32,
    /// The edge of something that can be ticked.
    pub edge: Color32,
    /// A bar that fills up, and the edge of what has the keyboard.
    pub bar: Color32,
    /// The usage graphs: processor, memory, graphics card, drives, network, swap, and all others.
    pub graphs: [Color32; 7],
    /// The area below the line of the swap graph. On a light ground, a line that can be seen is too dark to look yellow.
    pub yellow: Color32,
    pub crew: Inks,
    pub button: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub on_warn: Color32,
    pub fail: Color32,
    pub on_fail: Color32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub retro: bool,
    pub shape: Shape,
    pub shades: Shades,
    pub effects: Effects,
    /// The height of a line, in points.
    pub line: f32,
    /// The size of the letters.
    pub letters: f32,
}

fn paint(c: Colour) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

/// What the penguins are drawn with: what is bright on them, the body, the lines, the feet and what is yellow besides, the beak, their hats and tools,
/// and the edge of the body.
pub type Inks = [Color32; 7];

/// The same penguins on a screen that has only one colour.
pub fn one_colour(bright: Color32, dim: Color32, lines: Color32) -> Inks {
    [bright, dim, lines, bright, dim, dim, lines]
}

/// A penguin is black and white with a yellow beak and yellow feet, on each desktop. On a dark one, a light edge keeps the black body apart from it.
fn of_a_penguin(window: Colour) -> Inks {
    const BODY: Colour = [0x12; 3];
    let edge =
        if readable(BODY, &[window], 3.0) { [0x5a; 3] } else { first([255; 3], [0x80; 3], (0..=100).step_by(5), &[window], 3.5).unwrap_or([255; 3]) };
    [[255; 3], BODY, [0; 3], [0xf7, 0xb8, 0x35], [0xf2, 0xa8, 0x1d], [0x90, 0x8f, 0x8c], edge].map(paint)
}

/// So much of the first colour in the second.
fn mixed(one: Colour, two: Colour, share: f64) -> Colour {
    std::array::from_fn(|n| (f64::from(one[n]) * share + f64::from(two[n]) * (1.0 - share)).round() as u8)
}

/// 4.5 is what text needs, and 3 is enough for a box or a line.
fn readable(colour: Colour, grounds: &[Colour], least: f64) -> bool {
    grounds.iter().all(|g| contrast(colour, *g) >= least)
}

fn better(on: Colour) -> Colour {
    if contrast([255; 3], on) >= contrast([0; 3], on) { [255; 3] } else { [0; 3] }
}

/// The first mix that can be read on these grounds, from the weakest to the strongest.
fn first(one: Colour, two: Colour, shares: impl Iterator<Item = u32>, grounds: &[Colour], least: f64) -> Option<Colour> {
    shares.map(|n| mixed(one, two, f64::from(n) / 100.0)).find(|c| readable(*c, grounds, least))
}

const BLUE: Colour = [0x35, 0x84, 0xe4];

/// Blue, orange, red, green, purple and yellow for the usage graphs: on a light ground, and on a dark one.
const GRAPHS: [(Colour, Colour); 6] = [
    ([0x1c, 0x71, 0xd8], [0x62, 0xa0, 0xea]),
    ([0xe0, 0x70, 0x00], [0xff, 0xa0, 0x40]),
    ([0xc9, 0x1d, 0x2b], [0xf4, 0x5b, 0x55]),
    ([0x1f, 0x8f, 0x5a], [0x4f, 0xd6, 0x83]),
    ([0x8a, 0x3f, 0xb0], [0xc8, 0x82, 0xe6]),
    ([0xb0, 0x88, 0x00], [0xf2, 0xe0, 0x3c]),
];

/// Everything that is drawn, made of the few colours that a desktop has.
fn of_desktop(found: &Desk) -> Shades {
    let (window, words, base, text) = match &found.colours {
        Some(c) => (c.window, c.words, c.base, c.text),
        None if found.dark => ([0x2b, 0x2b, 0x2d], [0xf2; 3], [0x1f, 0x1f, 0x21], [0xf2; 3]),
        None => ([0xf3; 3], [0x1f; 3], [0xff; 3], [0x1f; 3]),
    };
    let accent = found.accent.or(found.colours.as_ref().and_then(|c| c.accent)).unwrap_or(BLUE);
    let dark = light_of(window) < light_of(words);
    let grounds = [window, base];
    let ink = if readable([255; 3], &[accent], 3.0) { [255; 3] } else { [0; 3] };
    let signal = |light: Colour, on_dark: Colour| {
        // a theme with a colour of its own as the ground may need more
        first(if dark { on_dark } else { light }, words, (1..=10).rev().map(|n| n * 10), &grounds, 4.5).unwrap_or(words)
    };
    let (ok, warn, fail) = (
        signal([0x1b, 0x6e, 0x2f], [0x6f, 0xd5, 0x8a]),
        signal([0x8a, 0x5a, 0x00], [0xf0, 0xbf, 0x4c]),
        signal([0xb3, 0x26, 0x1e], [0xff, 0x8f, 0x85]),
    );
    // the graphs stand on the ground of a field
    let on_base = |colour: Colour| paint(first(colour, text, (1..=10).rev().map(|n| n * 10), &[base], 3.0).unwrap_or(text));
    let bar = on_base(accent);
    let deep = light_of(base) < light_of(text);
    let [cpu, memory, gpu, disk, network, swap] = GRAPHS.map(|(light, on_dark)| on_base(if deep { on_dark } else { light }));
    Shades {
        bg: paint(window),
        raised: paint(base),
        fg: paint(words),
        hi: paint(words),
        dim: paint(first(words, window, (66..100).step_by(4), &grounds, 4.5).unwrap_or(words)),
        line: paint(mixed(words, window, 0.32)),
        edge: paint(first(words, window, (44..100).step_by(4), &grounds, 3.0).unwrap_or(words)),
        bar,
        graphs: [cpu, memory, gpu, disk, network, swap, bar],
        yellow: if deep { swap } else { paint([0xff, 0xc8, 0x00]) },
        crew: of_a_penguin(window),
        mark: paint(accent),
        ink: paint(ink),
        button: paint(mixed([255; 3], window, if dark { 0.07 } else { 0.6 })),
        ok: paint(ok),
        warn: paint(warn),
        on_warn: paint(better(warn)),
        fail: paint(fail),
        on_fail: paint(better(fail)),
    }
}

fn of_screen(name: &str) -> Shades {
    let (_, _, c) = SCREENS.iter().find(|s| s.0 == name).unwrap_or(&SCREENS[4]);
    let [bg, raised, line, dim, fg, hi] = c.map(paint);
    let (mark, ink, edge, bar, button, ok) = (fg, bg, fg, fg, raised, fg);
    Shades {
        bg,
        raised,
        line,
        dim,
        fg,
        hi,
        mark,
        ink,
        edge,
        bar,
        graphs: [fg; 7],
        yellow: fg,
        crew: one_colour(fg, dim, bg),
        button,
        ok,
        warn: fg,
        on_warn: bg,
        fail: hi,
        on_fail: bg,
    }
}

pub fn retro(settings: &Settings) -> bool {
    settings.on(RETRO, true)
}

/// Each look has its own size, because "normal" is another one in the font of the desktop.
pub fn size_name(retro: bool) -> &'static str {
    if retro { "text-size" } else { "text-size-plain" }
}

pub fn text_size(settings: &Settings, retro: bool) -> i64 {
    Some(settings.number(size_name(retro), 20)).filter(|n| SIZES.iter().any(|(size, _)| size == n)).unwrap_or(20)
}

pub fn colour_name(settings: &Settings) -> String {
    Some(settings.or(COLOUR, "green")).filter(|name| SCREENS.iter().any(|s| s.0 == name)).unwrap_or_else(|| "green".into())
}

/// What is chosen, also while the retro look is off.
pub fn effects(settings: &Settings) -> Effects {
    let name = settings.or(EFFECTS, "light");
    Effects::ALL.iter().find(|e| e.1 == name).map_or(Effects::Light, |e| e.0)
}

impl Look {
    /// found: how the desktop looks. The old screen doesn't ask for it.
    pub fn of(settings: &Settings, found: &Desk, desktop: &str) -> Look {
        let retro = retro(settings);
        let size = text_size(settings, retro) as f32;
        if retro {
            return Look {
                retro,
                shape: Shape::Other,
                shades: of_screen(&colour_name(settings)),
                effects: effects(settings),
                line: size,
                letters: size,
            };
        }
        let points = found.size.unwrap_or(10.0).clamp(6.0, 40.0) as f32;
        let letters = (points * 96.0 / 72.0 * size / 20.0).round().max(8.0);
        let shape = match desktop.to_uppercase() {
            d if ["KDE", "LXQT"].iter().any(|k| d.contains(k)) => Shape::Kde,
            d if ["GNOME", "PANTHEON", "BUDGIE", "UNITY", "COSMIC"].iter().any(|k| d.contains(k)) => Shape::Gnome,
            _ => Shape::Other,
        };
        Look { retro, shape, shades: of_desktop(found), effects: Effects::Off, line: (letters * 1.3).round(), letters }
    }

    /// The colour of the usage graphs of such a part. On the old screen all have its one colour.
    pub fn graph(&self, kind: Option<Kind>) -> Color32 {
        let at = match kind {
            Some(Kind::Cpu) => 0,
            Some(Kind::Memory) => 1,
            Some(Kind::Gpu) => 2,
            Some(Kind::Disk) => 3,
            Some(Kind::Network) => 4,
            Some(Kind::Swap) => 5,
            Some(Kind::Fans | Kind::Battery) | None => 6,
        };
        self.shades.graphs[at]
    }

    /// What the area of a graph with this line is made of.
    pub fn area(&self, line: Color32) -> Color32 {
        if line == self.graph(Some(Kind::Swap)) { self.shades.yellow } else { line }
    }

    /// A length that was chosen for the normal text size, at the size in use.
    pub fn px(&self, n: f32) -> f32 {
        (n * self.line / 20.0).round()
    }

    pub fn font(&self) -> FontId {
        FontId::new(self.letters, FontFamily::Proportional)
    }

    /// For titles. The old screen has only one weight.
    pub fn strong(&self) -> FontId {
        FontId::new(self.letters, if self.retro { FontFamily::Proportional } else { bold() })
    }

    /// For what programs print, which often has columns.
    pub fn fixed(&self) -> FontId {
        FontId::new(self.letters, FontFamily::Monospace)
    }

    pub fn round(&self) -> f32 {
        match self.shape {
            _ if self.retro => 0.0,
            Shape::Gnome => 7.0,
            Shape::Kde | Shape::Other => 4.0,
        }
    }

    pub fn dark(&self) -> bool {
        let sum = |c: Color32| u32::from(c.r()) + u32::from(c.g()) + u32::from(c.b());
        sum(self.shades.bg) < sum(self.shades.fg)
    }

    /// The old screen has capitals.
    pub fn loud(&self, text: &str) -> String {
        if self.retro { text.to_uppercase() } else { text.into() }
    }

    fn style(&self) -> Style {
        let s = &self.shades;
        let corner = CornerRadius::same(self.round() as u8);
        let visual = |fill: Color32, edge: Stroke, ink: Color32| WidgetVisuals {
            bg_fill: fill,
            weak_bg_fill: fill,
            bg_stroke: edge,
            corner_radius: corner,
            fg_stroke: Stroke::new(1.0, ink),
            expansion: 0.0,
        };
        let line = |c| Stroke::new(1.0, c);
        let mut v = if self.dark() { Visuals::dark() } else { Visuals::light() };
        v.widgets.noninteractive = visual(s.bg, line(s.line), s.fg);
        v.widgets.inactive = visual(if self.retro { s.raised } else { s.button }, line(s.line), s.fg);
        v.widgets.hovered = visual(v.widgets.inactive.bg_fill, line(if self.retro { s.hi } else { s.bar }), s.hi);
        v.widgets.active =
            visual(v.widgets.inactive.bg_fill, Stroke::new(if self.retro { 2.0 } else { 1.5 }, if self.retro { s.hi } else { s.bar }), s.hi);
        v.widgets.open = v.widgets.hovered;
        v.selection.bg_fill = s.mark;
        v.selection.stroke = line(s.ink); // the letters of selected text
        v.hyperlink_color = s.bar;
        v.faint_bg_color = s.bg;
        v.extreme_bg_color = s.raised;
        v.text_edit_bg_color = Some(s.raised);
        v.weak_text_color = Some(s.dim);
        v.warn_fg_color = s.warn;
        v.error_fg_color = s.fail;
        v.panel_fill = s.bg;
        v.window_fill = s.raised;
        v.window_stroke = line(if self.retro { s.fg } else { s.line });
        v.window_corner_radius = corner;
        v.menu_corner_radius = corner;
        if self.retro {
            v.window_shadow = egui::Shadow::NONE;
            v.popup_shadow = egui::Shadow::NONE;
        }
        v.slider_trailing_fill = true;
        v.handle_shape = if self.retro { HandleShape::Rect { aspect_ratio: 0.5 } } else { HandleShape::Circle };
        v.text_cursor = TextCursorStyle { stroke: Stroke::new(2.0, s.hi), blink: self.effects != Effects::Off || !self.retro, ..v.text_cursor };
        v.indent_has_left_vline = false;

        let mut style = Style { visuals: v, ..Style::default() };
        style.text_styles = [
            (TextStyle::Body, self.font()),
            (TextStyle::Button, self.font()),
            (TextStyle::Small, FontId::new((self.letters * 0.85).round(), FontFamily::Proportional)),
            (TextStyle::Monospace, self.fixed()),
            (TextStyle::Heading, FontId::new(self.letters * 1.6, self.strong().family)),
        ]
        .into();
        let space = &mut style.spacing;
        space.item_spacing = vec2(self.px(8.0), self.px(6.0));
        space.button_padding = vec2(self.px(12.0), self.px(3.0));
        space.menu_margin = Margin::same(4);
        space.interact_size = vec2(self.px(24.0), self.line + self.px(6.0));
        space.icon_width = self.px(16.0);
        space.icon_width_inner = self.px(9.0);
        space.icon_spacing = self.px(10.0);
        space.combo_width = self.px(120.0);
        space.tooltip_width = self.px(520.0);
        space.scroll = ScrollStyle { bar_width: 10.0, bar_inner_margin: 3.0, bar_outer_margin: 0.0, foreground_color: false, ..ScrollStyle::solid() };
        style.interaction.tooltip_delay = 0.6;
        style.interaction.selectable_labels = false;
        style.animation_time = 0.0; // nothing glides on an old screen, and it saves work on a slow PC
        style.scroll_animation = egui::style::ScrollAnimation::none();
        style
    }

    /// Puts it on everything that is drawn from now on.
    pub fn wear(self, ctx: &Context) -> Arc<Look> {
        let theme = if self.dark() { Theme::Dark } else { Theme::Light };
        ctx.set_theme(theme);
        ctx.set_style_of(theme, self.style());
        let look = Arc::new(self);
        ctx.data_mut(|d| d.insert_temp(Id::unique("look"), look.clone()));
        ctx.request_repaint();
        look
    }
}

/// The look that this window wears.
pub fn worn(ui: &Ui) -> Arc<Look> {
    of_context(ui.ctx())
}

pub fn of_context(ctx: &Context) -> Arc<Look> {
    ctx.data(|d| d.get_temp(Id::unique("look"))).expect("a window wears its look before it draws anything")
}

// ---------- fonts ----------

fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

/// The retro font draws "fi" as one letter, which must stay two letters wide. Without this table it doesn't.
fn without_joined_letters(font: &[u8]) -> Vec<u8> {
    let mut font = font.to_vec();
    let tables = usize::from(u16::from_be_bytes([font[4], font[5]]));
    for at in (0..tables).map(|n| 12 + 16 * n) {
        if &font[at..at + 4] == b"GSUB" {
            font[at..at + 4].copy_from_slice(b"none");
        }
    }
    font
}

/// egui would end the app over a font that it doesn't understand, at every start.
fn can_be_read(font: &FontData) -> bool {
    let mut one = FontDefinitions::empty();
    one.font_data.insert("one".into(), Arc::new(font.clone()));
    one.families.insert(FontFamily::Proportional, vec!["one".into()]);
    one.families.insert(FontFamily::Monospace, vec!["one".into()]);
    let try_it = || {
        let mut fonts = egui::epaint::text::Fonts::new(egui::epaint::TextOptions::default(), one);
        fonts.with_pixels_per_point(1.0).layout_no_wrap("Ag 1".into(), FontId::proportional(14.0), Color32::WHITE);
    };
    crate::bridge::whole(try_it).is_ok()
}

/// Reads the fonts of the look. Letters that they don't have, such as Japanese ones, come from the other fonts of the system.
pub fn fonts(look: &Look, found: &Desk) -> FontDefinitions {
    let retro = FontData::from_owned(without_joined_letters(include_bytes!("../fonts/VT323-Regular.ttf")));
    let mut fonts = FontDefinitions::empty();
    let mut give = |family: FontFamily, name: &str, data: Option<FontData>| {
        let names = data.map(|data| {
            fonts.font_data.insert(name.into(), Arc::new(data));
            name.to_string()
        });
        fonts.families.insert(family, names.into_iter().chain(["retro".to_string()]).collect());
    };
    let [plain, strong, fixed] = found.files.each_ref().map(|file| file.as_ref().filter(|_| !look.retro));
    let read = |file: Option<&(std::path::PathBuf, u32)>, heavy: bool| {
        let (file, index) = file?;
        let mut data = FontData::from_owned(std::fs::read(file).ok()?);
        data.index = *index;
        if heavy {
            data.tweak.coords = VariationCoords::new([("wght", 650.0)]); // for a font that has all weights in one file
        }
        can_be_read(&data).then_some(data)
    };
    give(FontFamily::Proportional, "plain", read(plain, false));
    give(bold(), "strong", read(strong, true));
    give(FontFamily::Monospace, "fixed", read(fixed, false));
    fonts.font_data.insert("retro".into(), Arc::new(retro));
    fonts
}

/// Every mark is a word as well as a colour.
pub fn mark_word(mark: Mark) -> String {
    match mark {
        Mark::Ok => " OK ".into(),
        Mark::Warn => tr!("LOOK"),
        Mark::Info => tr!("INFO"),
        Mark::Done => tr!("DONE"),
        Mark::Fail => tr!("FAIL"),
        Mark::Skip => tr!("SKIP"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crew::desk::Colours;

    const NAMED: [Kind; 6] = [Kind::Cpu, Kind::Memory, Kind::Gpu, Kind::Disk, Kind::Network, Kind::Swap];

    /// 0 is red, 120 green, 240 blue. From -60 to 300.
    fn hue(c: Color32) -> f32 {
        let [r, g, b] = [c.r(), c.g(), c.b()].map(f32::from);
        let (most, least) = (r.max(g).max(b), r.min(g).min(b));
        let step = 60.0 / (most - least);
        match most {
            m if m == r => (g - b) * step,
            m if m == g => 120.0 + (b - r) * step,
            _ => 240.0 + (r - g) * step,
        }
    }

    #[test]
    fn a_font_that_egui_cant_read_is_left_out() {
        let good = FontData::from_static(include_bytes!("../fonts/VT323-Regular.ttf"));
        assert!(can_be_read(&good));
        for bad in [&b"wOFF\0\x01\0\0"[..], b"", &include_bytes!("../fonts/VT323-Regular.ttf")[..200]] {
            assert!(!can_be_read(&FontData::from_owned(bad.to_vec())));
        }
    }

    #[test]
    fn the_penguins_have_their_own_colours_without_the_retro_look() {
        let folder = tempfile::tempdir().unwrap();
        let settings = Settings::of(&crew::pc::Pc::pretend(folder.path()));
        let of = |found: &Desk| Look::of(&settings, found, "KDE").shades;
        let s = of(&Desk::default());
        assert_eq!(s.crew, [s.fg, s.dim, s.bg, s.fg, s.dim, s.dim, s.bg], "one screen colour");
        settings.turn(RETRO, false);
        let colour = |c: Color32| [c.r(), c.g(), c.b()];
        for shade in (0..=255).step_by(5) {
            for window in [[shade; 3], [shade / 2, shade / 2, shade], [shade, shade, shade / 2]] {
                let words = better(window);
                let desk =
                    Desk { colours: Some(Colours { window, words, base: window, text: words, accent: Some([0xc0, 0x20, 0x90]) }), ..Desk::default() };
                let [belly, body, lines, feet, beak, _, edge] = of(&desk).crew;
                assert!(belly == Color32::WHITE && lines == Color32::BLACK && colour(body).iter().all(|c| *c < 0x20));
                assert!([feet, beak].iter().all(|c| (35.0..45.0).contains(&hue(*c))), "yellow with a little orange: {feet:?} {beak:?}");
                let apart = |c: Color32| contrast(colour(c), window) >= 3.0;
                assert!(apart(body) || apart(edge), "{body:?} and {edge:?} on {window:?}");
                assert!(contrast(colour(edge), colour(body)) >= 2.0, "an arm can be seen before the body: {edge:?}");
            }
        }
    }

    #[test]
    fn each_part_has_its_colour_without_the_retro_look() {
        let folder = tempfile::tempdir().unwrap();
        let settings = Settings::of(&crew::pc::Pc::pretend(folder.path()));
        let of = |found: &Desk| NAMED.map(|kind| Look::of(&settings, found, "KDE").graph(Some(kind)));
        let retro = of(&Desk::default());
        assert!(retro.iter().all(|c| *c == Look::of(&settings, &Desk::default(), "KDE").shades.fg), "one screen colour: {retro:?}");
        settings.turn(RETRO, false);
        let odd = Colours { window: [0xfd, 0xf6, 0xe3], words: [0x58, 0x6e, 0x75], base: [0xee, 0xe8, 0xd5], text: [0x07, 0x36, 0x42], accent: None };
        for found in [Desk::default(), Desk { dark: true, ..Desk::default() }, Desk { colours: Some(odd), ..Desk::default() }] {
            let all = of(&found);
            // blue, orange, red, green, purple, yellow
            for (colour, (from, to)) in all.iter().zip([(200.0, 235.0), (20.0, 45.0), (-15.0, 12.0), (130.0, 165.0), (270.0, 300.0), (46.0, 60.0)]) {
                assert!((from..to).contains(&hue(*colour)), "{colour:?} has {}, not {from} to {to}", hue(*colour));
            }
            let ground = Look::of(&settings, &found, "KDE").shades.raised;
            let colour = |c: Color32| [c.r(), c.g(), c.b()];
            assert!(all.iter().all(|c| contrast(colour(*c), colour(ground)) >= 3.0), "{all:?} on {ground:?}");
        }
    }
}
