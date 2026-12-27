// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The startup screen: for about two seconds the window starts like an old computer. What it shows is true: this PC's own memory, system and
//! kernel. It lies over the finished window, which looks at the PC meanwhile. Any key or click ends it. The picture was drawn
//! for this app.

use crew::pc::Pc;
use crew::settings::Settings;
use crew::sounds::{self, Sound};
use crew::system::{Pm, System};
use crew::text::human;
use crew::{tr, words};
use egui::{Align2, Color32, Event, FontId, Painter, Pos2, Rect, Role, Sense, Ui, WidgetInfo, pos2, vec2};

use crate::look::{self, SCREENS, worn};

const LINE: f32 = 0.13; // seconds for one line of text
const SWEEP: f32 = 0.9;
const REST: f32 = 0.25;
const WIDTH: usize = 46; // letters in a line

/// A broom in an old screen.
const PICTURE: [&str; 22] = [
    "..############################..",
    ".#............................#.",
    "#...########################...#",
    "#..#........................#..#",
    "#.#...........##.............#.#",
    "#.#...........##.............#.#",
    "#.#...........##.............#.#",
    "#.#...........##........#....#.#",
    "#.#...........##.......###...#.#",
    "#.#...........##........#....#.#",
    "#.#.........######...........#.#",
    "#.#........########..........#.#",
    "#.#........########..........#.#",
    "#.#.......##########.........#.#",
    "#.#.......##.##.##.#...#.....#.#",
    "#.#......##.##..##.##.....#..#.#",
    "#..#.....##.##..##.##...#...#..#",
    "#...########################...#",
    ".#............................#.",
    "..############################..",
    ".........##............##.......",
    ".......##################.......",
];

pub fn wanted(settings: &Settings) -> bool {
    look::retro(settings) && settings.on("startup-screen", true)
}

fn facts(pc: &Pc, system: &System, settings: &Settings) -> Vec<(String, String)> {
    let memory = pc.read("/proc/meminfo").and_then(|t| t.lines().next()?.split_whitespace().nth(1)?.parse::<u64>().ok());
    let kernel = nix::sys::utsname::uname().map(|u| u.release().to_string_lossy().into_owned()).unwrap_or_default();
    let screen = SCREENS.iter().find(|s| s.0 == look::colour_name(settings)).map_or("", |s| s.1);
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    let mut all = vec![];
    all.extend(memory.map(|m| (tr!("Memory"), human(m * 1024))));
    all.push((tr!("Processors"), cores.to_string()));
    all.push((tr!("System"), system.name.clone()));
    all.push((tr!("Kernel"), kernel));
    if system.pm != Pm::None {
        all.push((tr!("Packages"), system.pm.word().into()));
    }
    all.push((tr!("Screen"), words::tr(screen, &[])));
    all
}

/// MEMORY ........... 31.3 GB
fn row(name: &str, value: &str) -> String {
    let (name, value) = (name.to_uppercase(), value.replace(char::is_control, "?").to_uppercase());
    let room = WIDTH.saturating_sub(name.chars().count() + value.chars().count() + 2).max(3);
    format!("{name} {} {value}", ".".repeat(room)).chars().take(WIDTH + 14).collect()
}

pub struct StartScreen {
    lines: Vec<String>,
    since: Option<f64>,
}

impl StartScreen {
    pub fn new(pc: &Pc, system: &System, settings: &Settings) -> StartScreen {
        sounds::play(pc, settings, true, Sound::Start);
        StartScreen { lines: facts(pc, system, settings).iter().map(|(name, value)| row(name, value)).collect(), since: None }
    }

    /// Draws it over the whole window. True when it's over.
    pub fn show(&mut self, ui: &mut Ui) -> bool {
        let now = ui.input(|i| i.time);
        let time = (now - *self.since.get_or_insert(now)) as f32;
        let whole = LINE * (self.lines.len() + 1) as f32 + SWEEP + REST;
        // a key or click is for this screen, not for what is below it
        let pressed = ui.input_mut(|i| {
            let any = i.events.iter().any(|e| matches!(e, Event::Key { pressed: true, .. } | Event::PointerButton { pressed: true, .. }));
            i.events.retain(|e| !matches!(e, Event::Key { .. } | Event::Text(_)));
            any
        });
        let place = ui.max_rect();
        ui.interact(place, ui.scope_id().with("start"), Sense::click())
            .widget_info(|| WidgetInfo::labeled(Role::Label, true, tr!("Tux Crew is starting. Any key skips this.")));
        self.paint(ui, place, time);
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(25));
        time >= whole || pressed
    }

    fn paint(&self, ui: &Ui, place: Rect, time: f32) {
        let look = worn(ui);
        let (light, p) = (look.shades.fg, ui.painter());
        p.rect_filled(place, 0.0, look.shades.bg);
        let font = look.font();
        let (high, wide) = ui.fonts_mut(|f| (f.row_height(&font), f.glyph_width(&font, 'M')));
        let dot = (look.px(20.0) / 4.0).floor().max(2.0);
        let shown = ((time / LINE) as usize).min(self.lines.len());
        let total = PICTURE.len() as f32 * dot + high * (self.lines.len() + 8) as f32;
        let x = (place.center().x - WIDTH as f32 * wide / 2.0).max(place.left() + 8.0).round();
        let mut y = (place.center().y - total / 2.0).max(place.top() + 8.0).round();
        if place.height() > total {
            // a small window with big letters has no room for it
            let left = (place.center().x - PICTURE[0].len() as f32 * dot / 2.0).round();
            for (n, points) in PICTURE.iter().enumerate() {
                for (m, _) in points.bytes().enumerate().filter(|(_, c)| *c == b'#') {
                    square(p, pos2(left + m as f32 * dot, y + n as f32 * dot), vec2(dot, dot), light);
                }
            }
            y += PICTURE.len() as f32 * dot + high;
        }
        p.text(pos2(place.center().x, y), Align2::CENTER_TOP, "TUX CREW", FontId::new(font.size * 2.0, font.family.clone()), light);
        y += 3.0 * high;
        for line in &self.lines[..shown] {
            p.text(pos2(x, y), Align2::LEFT_TOP, line, font.clone(), light);
            y += high;
        }
        if shown == self.lines.len() {
            self.sweep(p, pos2(x, y + (high / 2.0).round()), WIDTH as f32 * wide, high, time, light, &font);
        } else if (time * 10.0) as u64 % 2 == 1 {
            square(p, pos2(x, y + 2.0), vec2(wide, high - 4.0), light);
        }
        let low = pos2(place.center().x, place.bottom() - high);
        p.text(low, Align2::CENTER_BOTTOM, tr!("Any key skips this"), font, look.shades.dim);
    }

    /// A line of dust, and a broom that goes over it.
    #[allow(clippy::too_many_arguments)]
    fn sweep(&self, p: &Painter, at: Pos2, wide: f32, high: f32, time: f32, light: Color32, font: &FontId) {
        let far = ((time - LINE * (self.lines.len() + 1) as f32) / SWEEP).clamp(0.0, 1.0);
        if far >= 1.0 {
            p.text(pos2(at.x + wide / 2.0, at.y), Align2::CENTER_TOP, tr!("SWEPT AND READY"), font.clone(), light);
            return;
        }
        let size = (high / 7.0).floor().max(2.0);
        let (from, ground) = (((wide - 8.0 * size) * far).floor(), at.y + 9.0 * size);
        let one = |x: f32, y: f32, w: f32, h: f32| square(p, pos2(at.x + from + x * size, at.y + y * size), vec2(w * size, h * size), light);
        for n in 0..((wide - from) / size) as usize / 2 {
            let n = from + (10 + 2 * n) as f32 * size;
            let speck = (n / size) as usize;
            if n < wide && speck * 7 % 5 < 3 {
                square(p, pos2(at.x + n, ground - (speck * 3 % 3) as f32 * size), vec2(size, size), light);
            }
        }
        one(3.0, 0.0, 1.0, 5.0);
        for (n, (left, right)) in [(2.0, 5.0), (1.0, 6.0), (1.0, 6.0)].into_iter().enumerate() {
            one(left, 5.0 + n as f32, right - left, 1.0);
        }
        [0.0, 2.0, 4.0, 6.0].into_iter().for_each(|n| one(n, 8.0, 1.0, 2.0)); // the bristles
    }
}

fn square(p: &Painter, at: Pos2, size: egui::Vec2, light: Color32) {
    p.rect_filled(Rect::from_min_size(at, size), 0.0, light);
}
