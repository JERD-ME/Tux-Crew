// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the user's own desktop looks like, as far as an app can find out: light or dark, its colours and its fonts. Only asked while the retro
//! look is off.
//!
//! KDE Plasma: from its files. The colours are written there, or only the name of a scheme. GNOME and its relatives, Xfce and others: whether it's
//! dark and the accent come from the portal, which is the way that is meant for apps, and the rest from the settings and the theme of the desktop.
//! LXQt: from its file. A desktop that says nothing gets neutral light colours.

use std::path::PathBuf;
use std::sync::LazyLock;

use regex::Regex;

use crate::css::Sheet;
use crate::nutshell::{self, Look, Settings};
use crate::pc::{Each, Pc, Stopper, TOO_SLOW};

/// Its name, its place, and the part with the settings.
const PORTAL: [&str; 3] = ["org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Settings"];

/// Red, green and blue.
pub type Colour = [u8; 3];

/// Of a theme. Words can be read on all of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Colours {
    pub window: Colour,
    /// The words on the window.
    pub words: Colour,
    /// Lists and fields.
    pub base: Colour,
    /// The words on these.
    pub text: Colour,
    pub accent: Option<Colour>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Desk {
    pub dark: bool,
    pub accent: Option<Colour>,
    pub colours: Option<Colours>,
    /// "": not known.
    pub font: String,
    /// Points.
    pub size: Option<f64>,
    /// The font for what programs print.
    pub fixed: String,
    /// Where the letters are, and which ones in that file: the usual ones, the heavy ones and those for what programs print.
    pub files: [Option<(PathBuf, u32)>; 3],
}

/// What GNOME shows for the names in its settings.
fn accent_named(name: &str) -> Option<Colour> {
    colour(match name {
        "blue" => "#3584e4",
        "teal" => "#2190a4",
        "green" => "#3a944a",
        "yellow" => "#c88800",
        "orange" => "#ed5b00",
        "red" => "#e62d42",
        "pink" => "#d56199",
        "purple" => "#9141ac",
        "slate" => "#6f8396",
        _ => return None,
    })
}

/// "#3584e4", or the short way "#38e".
pub fn colour(text: &str) -> Option<Colour> {
    let digits: Vec<u8> = text.strip_prefix('#')?.chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect::<Option<_>>()?;
    match digits[..] {
        [r, g, b] => Some([r * 17, g * 17, b * 17]),
        [r, r2, g, g2, b, b2] => Some([r * 16 + r2, g * 16 + g2, b * 16 + b2]),
        _ => None,
    }
}

/// How bright it is to the eye, from 0 to 1.
pub fn light_of(colour: Colour) -> f64 {
    let [red, green, blue] = colour.map(|part| {
        let part = f64::from(part) / 255.0;
        if part <= 0.03928 { part / 12.92 } else { ((part + 0.055) / 1.055).powf(2.4) }
    });
    0.2126 * red + 0.7152 * green + 0.0722 * blue
}

/// 1 is none, 21 is black on white. Text needs 4.5.
pub fn contrast(one: Colour, two: Colour) -> f64 {
    let (one, two) = (light_of(one), light_of(two));
    (one.max(two) + 0.05) / (one.min(two) + 0.05)
}

// ---- the portal ----

struct Portal<'a> {
    pc: &'a Pc,
    tool: Option<&'static str>,
}

impl Portal<'_> {
    /// What stands for it in the list of those that hung.
    const NAME: &'static str = "portal";

    fn new(pc: &Pc) -> Portal<'_> {
        Portal { pc, tool: ["busctl", "gdbus"].into_iter().find(|tool| pc.have(tool)).filter(|_| !nutshell::silent(pc, Portal::NAME)) }
    }

    /// The answer as the tool prints it. Older portals only know the second way to ask.
    fn ask(&mut self, key: &str) -> Option<String> {
        const ABOUT: &str = "org.freedesktop.appearance";
        let [name, place, part] = PORTAL;
        for method in ["ReadOne", "Read"] {
            let whole = format!("{part}.{method}");
            let command = match self.tool? {
                "busctl" => vec!["busctl", "--user", "--timeout=2", "call", name, place, part, method, "ss", ABOUT, key],
                _ => vec!["gdbus", "call", "--session", "--timeout", "2", "--dest", name, "--object-path", place, "--method", &whole, ABOUT, key],
            };
            let start = self.pc.steady();
            let (code, out) = self.pc.run_for(3.0, command);
            if code == 0 {
                return Some(out);
            }
            if self.pc.steady() - start > 1.0 {
                // it hangs, and would do so for every question
                nutshell::keep_silent(self.pc, Portal::NAME);
                self.tool = None;
            }
        }
        None
    }

    /// None: no preference, or nobody to ask.
    fn dark(&mut self) -> Option<bool> {
        static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:\bu|uint32) ([0-9]+)").expect("a good pattern"));
        match &NUMBER.captures(&self.ask("color-scheme")?)?[1] {
            "1" => Some(true),
            "2" => Some(false),
            _ => None,
        }
    }

    /// Numbers out of range are the way of a portal to say that there is none.
    fn accent(&mut self) -> Option<Colour> {
        let said = self.ask("accent-color")?;
        let words = said.split(|c: char| !(c.is_ascii_alphanumeric() || "_.+-".contains(c)));
        let parts: Vec<f64> = words.filter(|w| w.starts_with(|c: char| c == '-' || c.is_ascii_digit())).filter_map(|w| w.parse().ok()).collect();
        let parts: [f64; 3] = parts.try_into().ok()?;
        parts.iter().all(|n| (0.0..=1.0).contains(n)).then(|| parts.map(|n| (n * 255.0).round_ties_even() as u8))
    }
}

// ---- the colours of a theme ----

/// What a theme says, as far as it does.
#[derive(Default)]
struct Found {
    window: Option<Colour>,
    words: Option<Colour>,
    base: Option<Colour>,
    text: Option<Colour>,
    accent: Option<Colour>,
}

impl Found {
    /// The colours of a theme, if they are all there and words can be read on them. This app writes its words on the window and on lists, so lists
    /// get the colour of the window where the one is dark and the other is light.
    fn whole(self) -> Option<Colours> {
        const READABLE: f64 = 4.5;
        let (window, words) = (self.window?, self.words?);
        let base = self.base.unwrap_or(window);
        let text = [self.text, Some(words)].into_iter().flatten().find(|c| contrast(*c, base) >= READABLE)?;
        if contrast(window, words) < READABLE {
            return None;
        }
        let (base, text) = if contrast(words, base) < READABLE { (window, words) } else { (base, text) };
        Some(Colours { window, words, base, text, accent: self.accent })
    }
}

/// Folders for themes and the like: the user's own, then those of the system.
fn shared(pc: &Pc, what: &str) -> Vec<PathBuf> {
    let system = match pc.env("XDG_DATA_DIRS") {
        Some(listed) => listed.split(':').filter(|p| p.starts_with('/')).map(PathBuf::from).collect(),
        None => vec![pc.path("/usr/local/share"), pc.path("/usr/share")],
    };
    [pc.data_home()].into_iter().chain(system).map(|place| place.join(what)).collect()
}

fn is_name(name: &str) -> bool {
    !name.is_empty() && !name.contains('/')
}

fn of_kde(pc: &Pc, settings: &Settings) -> Option<Colours> {
    // such as 42,46,50, and a fourth number for how solid it is
    let number = |n: &str| n.parse::<u8>().ok().filter(|_| n.len() <= 3 && n.bytes().all(|b| b.is_ascii_digit()));
    let one = |text: &str| match text.replace(' ', "").split(',').collect::<Vec<_>>()[..] {
        [r, g, b] => Some([number(r)?, number(g)?, number(b)?]),
        [r, g, b, solid] if !solid.is_empty() && solid.bytes().all(|b| b.is_ascii_digit()) => Some([number(r)?, number(g)?, number(b)?]),
        _ => None,
    };
    let colours = |found: &Settings| {
        let of = |part: &str, key: &str| one(found.word(&format!("Colors:{part}"), key));
        let (back, front) = ("BackgroundNormal", "ForegroundNormal");
        let (window, words, accent) = (of("Window", back), of("Window", front), of("Selection", back));
        Found { window, words, base: of("View", back), text: of("View", front), accent }.whole()
    };
    colours(settings).or_else(|| {
        let name = Some(settings.word("General", "ColorScheme")).filter(|name| is_name(name))?;
        let files: Vec<PathBuf> = shared(pc, "color-schemes").iter().map(|place| place.join(format!("{name}.colors"))).collect();
        colours(&nutshell::sections(&files))
    })
}

/// The names of the colours of a theme, the older way and the newer ones. In this order: window, words, base, text, accent
const NAMES: [[&str; 3]; 5] = [
    ["theme_bg_color", "window_bg_color", "--window-bg-color"],
    ["theme_fg_color", "window_fg_color", "--window-fg-color"],
    ["theme_base_color", "view_bg_color", "--view-bg-color"],
    ["theme_text_color", "view_fg_color", "--view-fg-color"],
    ["theme_selected_bg_color", "accent_bg_color", "--accent-bg-color"],
];

/// new: the newer names count more.
fn of_sheet(sheet: &Sheet, new: bool) -> Option<Colours> {
    let of = |n: usize, ground: Option<Colour>| {
        let mut names = NAMES[n];
        if new {
            names.reverse();
        }
        sheet.colour(&names, ground)
    };
    let window = of(0, None);
    let base = of(2, window);
    Found { window, words: of(1, window), base, text: of(3, base.or(window)), accent: of(4, base.or(window)) }.whole()
}

/// The colours of a GTK theme, with what the user has changed about it. gnome: the newer apps there have a theme of their own.
fn of_theme(pc: &Pc, name: &str, dark: Option<bool>, gnome: bool) -> Option<Colours> {
    let fits = |colours: &Colours| dark.is_none_or(|dark| dark == is_dark(colours));
    let own = |kind: &str| pc.config_home().join(kind).join("gtk.css");
    let named = is_name(name) && !name.starts_with('.');
    if named {
        let places: Vec<PathBuf> = [pc.home.join(".themes")].into_iter().chain(shared(pc, "themes")).map(|place| place.join(name)).collect();
        let files: &[&str] = if dark == Some(true) { &["gtk-dark.css", "gtk.css"] } else { &["gtk.css"] };
        // GTK takes the newest of these folders that isn't newer than itself
        let folders: Vec<String> = (0..=12).rev().map(|n| format!("gtk-3.{}", n * 2)).chain(["gtk-4.0".into()]).collect();
        let (places, folders) = (&places, &folders);
        let first = |file: &str, place: &PathBuf| folders.iter().map(|folder| place.join(folder).join(file)).find(|path| path.is_file());
        let all = files.iter().flat_map(|file| places.iter().filter_map(move |place| first(file, place)));
        let colours = |file: PathBuf| {
            let mut sheet = Sheet::new(dark.unwrap_or(false));
            sheet.read(&file);
            sheet.read(&own("gtk-3.0"));
            of_sheet(&sheet, false)
        };
        if let Some(found) = all.filter_map(colours).find(fits) {
            return Some(found);
        }
    }
    let (name, dark) = (if gnome { "Adwaita" } else { name }, dark.unwrap_or(false));
    let mut sheet = Sheet::built_in(name, dark, gnome)?;
    sheet.read(&own("gtk-3.0"));
    if gnome {
        sheet.read(&own("gtk-4.0"));
    }
    of_sheet(&sheet, true)
}

fn is_dark(colours: &Colours) -> bool {
    light_of(colours.window) < light_of(colours.words)
}

// ---- fonts ----

/// Can GTK write this after the name of a font?
fn is_weight(word: &str) -> bool {
    const ALONE: [&str; 15] = [
        "thin",
        "light",
        "book",
        "regular",
        "medium",
        "bold",
        "heavy",
        "black",
        "normal",
        "roman",
        "oblique",
        "italic",
        "condensed",
        "expanded",
        "smallcaps",
    ];
    let word = word.to_lowercase().replace('-', "");
    let rest = ["ultra", "extra", "semi", "demi"].into_iter().find_map(|start| word.strip_prefix(start));
    ALONE.contains(&word.as_str()) || rest.is_some_and(|rest| ["light", "bold", "black", "heavy", "condensed", "expanded"].contains(&rest))
}

/// "11" or "10.5"
fn plain_number(text: &str) -> Option<f64> {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let (whole, part) = text.split_once('.').unwrap_or((text, "0"));
    if digits(whole) && digits(part) { text.parse().ok() } else { None }
}

/// The name and the size of "Ubuntu,11,-1,5", as Qt writes it, or of "Cantarell Bold 11", as GTK does. With a comma, GTK's name ends there.
pub fn letters(value: &str) -> (String, Option<f64>) {
    let value = value.trim().trim_matches(['\'', '"']);
    let of_qt = value.split_once(',').filter(|(name, _)| !name.is_empty());
    let of_qt = of_qt.and_then(|(name, rest)| Some((name, plain_number(rest.split(',').next()?)?)));
    let (name, size) = of_qt.map_or_else(|| of_gtk(value), |(name, size)| (name.into(), Some(size)));
    (name.trim().into(), size.filter(|size| (5.0..=72.0).contains(size)))
}

fn of_gtk(value: &str) -> (String, Option<f64>) {
    // "Cantarell 11 @wght=500"
    let more = value.char_indices().find(|(at, c)| c.is_whitespace() && value[at + c.len_utf8()..].starts_with(['@', '#']));
    let value = more.map_or(value, |(at, _)| value[..at].trim_end());
    let last = value.rfind(|c: char| c.is_whitespace() || c == ',').map_or(0, |at| at + value[at..].chars().next().map_or(0, char::len_utf8));
    let size = plain_number(&value[last..]);
    let name = if size.is_some() { &value[..last] } else { value };
    if let Some((first, _)) = name.split_once(',') {
        return (first.into(), size);
    }
    let mut words: Vec<&str> = name.split_whitespace().collect();
    while words.len() > 1 && words.last().is_some_and(|word| is_weight(word)) {
        words.pop();
    }
    (words.join(" "), size)
}

/// The usual letters, the heavy ones and those for what programs print. "": the desktop named no font.
pub fn font_files(pc: &Pc, font: &str, fixed: &str) -> [Option<(PathBuf, u32)>; 3] {
    let (font, fixed) = (if font.is_empty() { "sans-serif" } else { font }, if fixed.is_empty() { "monospace" } else { fixed });
    [(font, false), (font, true), (fixed, false)].map(|(family, bold)| font_file(pc, family, bold))
}

/// The file of a font, and its place in it, for a window that draws its letters itself. Where the font isn't installed, it is the one that the system
/// takes instead. None: nobody can say, or it is of a kind that can't be drawn at every size.
fn font_file(pc: &Pc, family: &str, bold: bool) -> Option<(PathBuf, u32)> {
    let mut pattern = String::new();
    for c in family.chars() {
        if "\\-:,".contains(c) {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern += if bold { ":scalable=true:bold" } else { ":scalable=true" };
    if nutshell::silent(pc, "fc-match") {
        return None;
    }
    let (code, out) = pc.run_for(10.0, ["fc-match", "-f", r"%{file}\n%{index}", &pattern]);
    if code == TOO_SLOW {
        nutshell::keep_silent(pc, "fc-match");
    }
    let (file, index) = out.rsplit_once('\n').filter(|_| code == 0)?;
    let known = |end: &std::ffi::OsStr| ["ttf", "otf", "ttc", "otc"].iter().any(|kind| end.eq_ignore_ascii_case(kind));
    let file = Some(pc.path(file)).filter(|file| file.extension().is_some_and(known) && file.is_file())?;
    Some((file, index.trim().parse::<u32>().ok()? & 0xffff)) // above that it says which form of a variable font
}

// ---- all of it ----

/// Calls `changed` when the desktop turns dark, light or into another colour, until it is stopped. Not every desktop says so.
pub fn watch(pc: &Pc, changed: impl Fn() + Send + 'static) -> Stopper {
    let (stopper, pc) = (Stopper::default(), pc.clone());
    let own = stopper.clone();
    std::thread::spawn(move || {
        let [name, place, part] = PORTAL;
        let only = format!("--match=type='signal',path='{place}',interface='{part}',member='SettingChanged'");
        let command = match () {
            _ if pc.have("gdbus") => vec!["gdbus", "monitor", "--session", "--dest", name, "--object-path", place],
            _ if pc.have("busctl") => vec!["busctl", "--user", &only, "monitor"],
            _ => return,
        };
        let mut heard = Each(|line: &str| {
            if line.contains("SettingChanged") {
                changed();
            }
        });
        pc.stream_with(&command, &mut heard, None, &own);
    });
    stopper
}

/// patient: the window doesn't wait for this, so what hung before gets another chance.
pub fn ask(pc: &Pc, patient: bool) -> Desk {
    if patient {
        nutshell::ask_again(pc);
    }
    let look = Look::new(pc);
    let is_lxqt = pc.env("XDG_CURRENT_DESKTOP").unwrap_or_default().to_uppercase().split(':').any(|name| name == "LXQT");
    let lxqt = if is_lxqt { nutshell::settings_file(pc, "lxqt/lxqt.conf") } else { Settings::default() };
    let own = |key: &str| colour(lxqt.word("Palette", key));
    let palette = Found {
        window: own("window_color"),
        words: own("window_text_color"),
        base: own("base_color"),
        text: own("text_color"),
        accent: own("highlight_color"),
    };
    let mut colours = palette.whole().or_else(|| of_kde(pc, &look.globals));
    let (mut dark, mut accent) = (None, None);
    if colours.is_none() {
        (dark, accent, colours) = without_own_colours(pc, &look);
    }
    let dark = colours.as_ref().map(is_dark).or(dark).unwrap_or(false);
    let accent = accent.or(colours.as_ref().and_then(|c| c.accent));
    // what was never changed isn't in any file of KDE
    let written = |of_lxqt: &str, of_kde: &str, usual: &'static str| {
        let kde = if look.kde { look.globals.get("General", of_kde).unwrap_or(usual) } else { "" };
        [lxqt.word("Qt", of_lxqt), kde].into_iter().find(|value| !value.is_empty()).map(String::from)
    };
    let gtk = |key: &str, name: &str, xfce: &str| look.of_gtk(key, name, xfce);
    let (font, size) = letters(&written("font", "font", "Noto Sans,10").unwrap_or_else(|| gtk("font-name", "gtk-font-name", "/Gtk/FontName")));
    let (fixed, _) = letters(&written("fixedFont", "fixed", "Hack,10").unwrap_or_else(|| gtk("monospace-font-name", "", "/Gtk/MonospaceFontName")));
    let times = larger(pc, &look).filter(|_| size.is_some()).unwrap_or(1.0);
    let files = font_files(pc, &font, &fixed);
    Desk { dark, accent, colours, size: size.map(|size| (size * times * 10.0).round() / 10.0), files, font, fixed }
}

/// Dark or not, the accent and the colours, where the desktop has no file with its colours.
fn without_own_colours(pc: &Pc, look: &Look) -> (Option<bool>, Option<Colour>, Option<Colours>) {
    let mut portal = Portal::new(pc);
    let (dark, accent) = (portal.dark(), portal.accent());
    let of_gnome = |key: &str| if look.gnome { nutshell::setting(pc, look.schema, key) } else { String::new() };
    let theme = look.of_gtk("gtk-theme", "gtk-theme-name", "/Net/ThemeName");
    let dark = dark.or_else(|| match of_gnome("color-scheme").as_str() {
        "prefer-dark" => Some(true),
        "prefer-light" => Some(false),
        _ => None,
    });
    // "Arc-Darker" is a light one with dark edges
    let lower = theme.to_lowercase();
    let named = lower.match_indices("dark").any(|(at, dark)| !lower[at + dark.len()..].starts_with("er"));
    let dark = dark.or((named || look.wants_dark()).then_some(true));
    let accent = accent.or_else(|| accent_named(&of_gnome("accent-color")));
    let gnome = look.gnome && look.schema == "org.gnome.desktop.interface";
    let colours = of_theme(pc, theme.split(':').next().unwrap_or_default(), dark, gnome);
    // only GNOME lets the user choose it apart from the theme
    let of_theme = colours.as_ref().and_then(|c| c.accent).filter(|_| !gnome);
    (dark, of_theme.or(accent), colours)
}

/// How much larger GNOME wants all letters: a setting for those who need it. On X11 the size of the screen has it already.
fn larger(pc: &Pc, look: &Look) -> Option<f64> {
    let counts = look.gnome && pc.env("XDG_SESSION_TYPE").as_deref() == Some("wayland");
    plain_number(&counts.then(|| nutshell::setting(pc, look.schema, "text-scaling-factor"))?).map(|times| times.clamp(0.5, 3.0))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    use super::*;
    use crate::pc::Clock;

    const INTERFACE: &str = "org.gnome.desktop.interface";
    const SCHEME: &str = "[Colors:Selection]\nBackgroundNormal=210,60,107\n[Colors:View]\nBackgroundNormal=27,30,32\nForegroundNormal=252,252,252\n\
        [Colors:Window]\nBackgroundNormal=42,46,50\nForegroundNormal=252,252,252\n[Colors:Window][Inactive]\nBackgroundNormal=1,2,3";
    const CSS: &str = "@define-color theme_fg_color #dadada;\n@define-color theme_bg_color #383838;\n@define-color theme_base_color #404040;\n\
        @define-color theme_text_color white;\n@define-color theme_selected_bg_color #8fa876;\n@define-color theme_selected_fg_color #ffffff;\n";

    fn hex(text: &str) -> Colour {
        colour(text).unwrap()
    }

    fn dark_scheme() -> Option<Colours> {
        let [window, words, base, text, accent] = ["#2a2e32", "#fcfcfc", "#1b1e20", "#fcfcfc", "#d23c6b"].map(hex);
        Some(Colours { window, words, base, text, accent: Some(accent) })
    }

    /// Its newer apps have these.
    fn gnomes_own_dark() -> Option<Colours> {
        let [window, words, base, text] = ["#222226", "#ffffff", "#1d1d20", "#ffffff"].map(hex);
        Some(Colours { window, words, base, text, accent: None })
    }

    fn light_css() -> String {
        CSS.replace("#383838", "#f0f0f0").replace("#dadada", "#202020").replace("#404040", "#ffffff")
    }

    /// A PC with a made-up desktop.
    struct Home {
        pc: Pc,
        answers: Vec<(String, String)>,
        folder: tempfile::TempDir,
    }

    impl Home {
        fn new() -> Home {
            let folder = tempfile::tempdir().unwrap();
            Home { pc: Pc::pretend(folder.path()), answers: vec![], folder }
        }

        fn put(&self, path: &str, text: &str) {
            self.pc.put(&format!("/home/alex/{path}"), text);
        }

        fn theme(&self, name: &str, css: &str) {
            self.put(&format!(".themes/{name}/gtk-3.0/gtk.css"), css);
        }

        fn env(&mut self, name: &str, value: &str) {
            self.pc = self.pc.clone().with_env(name, value);
        }

        fn answer(&mut self, command: &str, out: &str) {
            let program = command.split(' ').next().unwrap();
            self.answers.push((format!("have {program}"), String::new()));
            self.answers.push((command.into(), out.into()));
            let list: Vec<(&str, i32, &str)> = self.answers.iter().map(|(command, out)| (command.as_str(), 0, out.as_str())).collect();
            self.pc = self.pc.clone().programs(&list);
        }

        /// The settings that every desktop can offer to apps in the same way.
        fn says(&mut self, key: &str, answer: &str) {
            self.says_to("busctl", "ReadOne", key, answer);
        }

        fn says_to(&mut self, tool: &str, method: &str, key: &str, answer: &str) {
            let [name, place, part] = PORTAL;
            let command = match tool {
                "busctl" => format!("busctl --user --timeout=2 call {name} {place} {part} {method} ss org.freedesktop.appearance {key}"),
                _ => format!(
                    "gdbus call --session --timeout 2 --dest {name} --object-path {place} --method {part}.{method} org.freedesktop.appearance {key}"
                ),
            };
            self.answer(&command, answer);
        }

        fn gnome(&mut self, key: &str, value: &str) {
            self.answer(&format!("gsettings get {INTERFACE} {key}"), value);
        }

        fn ask(&mut self, desktop: &str) -> Desk {
            self.env("XDG_CURRENT_DESKTOP", desktop);
            ask(&self.pc, false)
        }
    }

    // ---- KDE ----

    #[test]
    fn kde() {
        let mut home = Home::new();
        let fonts = "[General]\nColorScheme=Mine\nfont=DejaVu Sans,11,-1,5,50,0,0,0,0,0\nfixed=DejaVu Sans Mono,12,-1,5,50,0,0,0,0,0\n";
        home.put(".config/kdeglobals", &format!("{fonts}{SCHEME}"));
        let found = home.ask("KDE");
        let expected = Desk {
            dark: true,
            accent: Some(hex("#d23c6b")),
            colours: dark_scheme(),
            font: "DejaVu Sans".into(),
            size: Some(11.0),
            fixed: "DejaVu Sans Mono".into(),
            files: [None, None, None],
        };
        assert_eq!(found, expected);
    }

    /// It would wait for ever, and there is no window yet.
    #[test]
    fn a_pipe_in_place_of_the_settings() {
        let mut home = Home::new();
        home.put(".local/share/color-schemes/x", "");
        home.put(".config/x", "");
        let pipe = |path: &str| nix::unistd::mkfifo(&home.pc.home.join(path), nix::sys::stat::Mode::S_IRWXU).unwrap();
        pipe(".local/share/color-schemes/Mine.colors");
        pipe(".config/kwinrc");
        home.put(".config/kdeglobals", "[General]\nColorScheme=Mine\n");
        assert_eq!(home.ask("KDE").colours, None);
        assert_eq!(nutshell::settings_file(&home.pc, "kwinrc"), Settings::default());
    }

    /// A new account has none of its own. Then only the name of a scheme is written down, or a second file has them.
    #[test]
    fn kde_colours_that_came_with_the_desktop() {
        let mut home = Home::new();
        home.put(".config/kdedefaults/kdeglobals", SCHEME);
        assert_eq!(home.ask("KDE").colours, dark_scheme());
        home.put(".config/kdedefaults/kdeglobals", "[General]\nColorScheme=BreezeDark");
        assert_eq!(home.ask("KDE").colours, None);
        home.pc.put("/usr/share/color-schemes/BreezeDark.colors", SCHEME);
        assert_eq!(home.ask("KDE").colours, dark_scheme());
        let other = home.folder.path().join("other").display().to_string();
        home.env("XDG_DATA_DIRS", &other);
        assert_eq!(home.ask("KDE").colours, None);
        home.pc.put("/other/color-schemes/BreezeDark.colors", SCHEME);
        assert_eq!(home.ask("KDE").colours, dark_scheme());
        home.put(".config/kdeglobals", "[General]\nColorScheme=../../other/color-schemes/BreezeDark");
        assert_eq!(home.ask("KDE").colours, None); // not a name
    }

    #[test]
    fn a_fresh_kde() {
        let mut home = Home::new();
        home.says("color-scheme", "v u 1");
        let expected = Desk { dark: true, font: "Noto Sans".into(), size: Some(10.0), fixed: "Hack".into(), ..Desk::default() };
        assert_eq!(home.ask("KDE"), expected);
    }

    #[test]
    fn kde_with_broken_colours() {
        let mut home = Home::new();
        for bad in ["", "300,0,0", "1,2", "a,b,c", "-1,2,3", "+1,2,3", "1,2,3,", "1,2,3,4,5"] {
            home.put(".config/kdeglobals", &SCHEME.replace("42,46,50", bad));
            assert_eq!(home.ask("KDE").colours, None, "{bad}");
        }
        home.put(".config/kdeglobals", &SCHEME.replace("42,46,50", "42, 46, 50, 255"));
        assert_eq!(home.ask("KDE").colours, dark_scheme());
    }

    // ---- light or dark, and the accent ----

    #[test]
    fn gnome() {
        let mut home = Home::new();
        home.says("color-scheme", "v u 1");
        home.says("accent-color", "v (ddd) 0.568627 0.254902 0.67451");
        for (key, value) in [("font-name", "'Adwaita Sans 11'"), ("monospace-font-name", "'Adwaita Mono 11'"), ("gtk-theme", "'Adwaita'")] {
            home.gnome(key, value);
        }
        let expected = Desk {
            dark: true,
            accent: Some(hex("#9141ac")),
            colours: gnomes_own_dark(),
            font: "Adwaita Sans".into(),
            size: Some(11.0),
            fixed: "Adwaita Mono".into(),
            files: [None, None, None],
        };
        assert_eq!(home.ask("GNOME"), expected);
    }

    #[test]
    fn without_systemd() {
        let mut home = Home::new();
        home.says_to("gdbus", "ReadOne", "color-scheme", "(<uint32 1>,)");
        home.says_to("gdbus", "ReadOne", "accent-color", "(<(0.2, 0.5, 1.0)>,)");
        let found = home.ask("GNOME");
        assert_eq!((found.dark, found.accent), (true, Some(hex("#3380ff"))));
    }

    /// It only knows the other question, and wraps the answer twice.
    #[test]
    fn an_older_portal() {
        let mut home = Home::new();
        home.says_to("busctl", "Read", "color-scheme", "v v u 1");
        assert!(home.ask("ubuntu:GNOME").dark);
    }

    #[test]
    fn light_wins_over_the_name_of_the_theme() {
        let mut home = Home::new();
        home.says("color-scheme", "v u 2");
        home.gnome("gtk-theme", "'Yaru-dark'");
        assert!(!home.ask("GNOME").dark);
    }

    #[test]
    fn no_preference() {
        let mut home = Home::new();
        home.says("color-scheme", "v u 0");
        assert!(!home.ask("GNOME").dark);
    }

    #[test]
    fn the_name_of_the_theme_says_it() {
        for (name, dark) in [("Adwaita-dark", true), ("Mint-Y-Dark-Aqua", true), ("Greybird", false), ("Arc-Darker", false), ("Yaru:dark", true)] {
            let mut home = Home::new();
            home.gnome("gtk-theme", &format!("'{name}'"));
            assert_eq!(home.ask("GNOME").dark, dark, "{name}");
        }
    }

    /// Some have no portal.
    #[test]
    fn gnome_says_it_itself() {
        let mut home = Home::new();
        home.gnome("color-scheme", "'prefer-dark'");
        home.gnome("accent-color", "'teal'");
        let found = home.ask("GNOME");
        assert_eq!((found.dark, found.accent), (true, Some(hex("#2190a4"))));
    }

    /// That is how a portal says that there is none.
    #[test]
    fn an_accent_out_of_range() {
        for said in ["v (ddd) -1 -1 -1", "v (ddd) nan 0 0", "v (ddd) 0 0", ""] {
            let mut home = Home::new();
            home.says("accent-color", said);
            assert_eq!(home.ask("GNOME").accent, None, "{said}");
        }
    }

    #[test]
    fn nothing_answers() {
        assert_eq!(Home::new().ask("sway"), Desk::default());
    }

    /// The window waits for the answers, so not again at the next change either.
    #[test]
    fn one_that_hangs_is_asked_once() {
        let folder = tempfile::tempdir().unwrap();
        let (asked, clock) = (Arc::new(Mutex::new(Vec::new())), Clock::default());
        let (list, time) = (asked.clone(), clock.clone());
        let pc = Pc::pretend(folder.path()).with_clock(&clock).answers(move |cmd| {
            if cmd.len() > 1 && cmd[0] != "have" {
                list.lock().unwrap().push(cmd[0].to_string());
                time.forward(2.0);
            }
            Some((TOO_SLOW, String::new()))
        });
        for desktop in ["GNOME", "XFCE", "GNOME"] {
            ask(&pc.clone().with_env("XDG_CURRENT_DESKTOP", desktop), false);
        }
        let mut asked = asked.lock().unwrap().clone();
        asked.sort();
        assert_eq!(asked, ["busctl", "fc-match", "gsettings", "xfconf-query"]);
    }

    #[test]
    fn one_that_hung_can_be_asked_again_away_from_the_window() {
        let mut home = Home::new();
        home.gnome("font-name", "'Cantarell 11'");
        nutshell::keep_silent(&home.pc, "gsettings");
        assert_eq!(home.ask("GNOME").font, "");
        assert_eq!(ask(&home.pc, true).font, "Cantarell");
        assert_eq!(home.ask("GNOME").font, "Cantarell");
    }

    #[test]
    fn a_change_is_heard() {
        let [name, place, part] = PORTAL;
        let mut home = Home::new();
        let said = format!(
            "Monitoring signals on object {place} owned by {name}\n\
             {place}: {part}.SettingChanged ('org.freedesktop.appearance', 'color-scheme', <uint32 1>)"
        );
        home.answer("gdbus monitor --session", &said);
        let (tell, hear) = mpsc::channel();
        watch(&home.pc, move || tell.send(()).unwrap());
        assert_eq!(hear.recv_timeout(Duration::from_secs(5)), Ok(()));
        assert!(hear.recv_timeout(Duration::from_secs(5)).is_err()); // once, and then it is over
    }

    // ---- the colours of a theme ----

    #[test]
    fn the_colours_of_the_theme() {
        let mut home = Home::new();
        home.answer("gsettings get org.cinnamon.desktop.interface gtk-theme", "'Mint-Y-Dark'");
        home.answer("gsettings get org.cinnamon.desktop.interface font-name", "'Ubuntu 10'");
        home.theme("Mint-Y-Dark", CSS);
        let found = home.ask("X-Cinnamon");
        let [window, words, base, text, accent] = ["#383838", "#dadada", "#404040", "#ffffff", "#8fa876"].map(hex);
        assert_eq!(found.colours, Some(Colours { window, words, base, text, accent: Some(accent) }));
        assert_eq!((found.dark, found.accent, found.font.as_str()), (true, Some(accent), "Ubuntu"));
    }

    #[test]
    fn the_theme_decides_what_is_dark() {
        let mut home = Home::new();
        home.gnome("gtk-theme", "'Nordic'");
        home.put(".local/share/themes/Nordic/gtk-3.0/gtk.css", CSS);
        assert!(home.ask("Budgie:GNOME").dark);
    }

    #[test]
    fn xfce() {
        let mut home = Home::new();
        for (key, value) in [("/Net/ThemeName", "Greybird-dark"), ("/Gtk/FontName", "Noto Sans Bold 9"), ("/Gtk/MonospaceFontName", "Noto Mono 9")] {
            home.answer(&format!("xfconf-query -c xsettings -p {key}"), value);
        }
        let expected = Desk { dark: true, font: "Noto Sans".into(), size: Some(9.0), fixed: "Noto Mono".into(), ..Desk::default() };
        assert_eq!(home.ask("XFCE"), expected);
    }

    #[test]
    fn the_dark_side_of_a_theme() {
        let mut home = Home::new();
        home.says("color-scheme", "v u 1");
        home.gnome("gtk-theme", "'Both'");
        home.theme("Both", &light_css());
        home.put(".themes/Both/gtk-3.0/gtk-dark.css", CSS);
        assert_eq!(home.ask("GNOME").colours.unwrap().window, hex("#383838"));
    }

    /// The desktop is dark, and its theme only brings light colours.
    #[test]
    fn a_light_theme_does_not_undo_dark() {
        let mut home = Home::new();
        home.says("color-scheme", "v u 1");
        home.gnome("gtk-theme", "'Bright'");
        home.theme("Bright", &light_css());
        let found = home.ask("GNOME");
        assert_eq!((found.dark, found.colours), (true, gnomes_own_dark()));
    }

    /// Linux Mint's words let a little of the ground shine through.
    #[test]
    fn words_that_are_not_solid() {
        let mut home = Home::new();
        home.answer("gsettings get org.cinnamon.desktop.interface gtk-theme", "'Mint-Y'");
        home.theme("Mint-Y", &light_css().replace("#202020", "rgba(0, 0, 0, 0.87)"));
        assert_eq!(home.ask("X-Cinnamon").colours.unwrap().words, hex("#1f1f1f"));
    }

    /// As Ubuntu has it.
    #[test]
    fn a_theme_in_a_pack() {
        let mut home = Home::new();
        home.gnome("gtk-theme", "'Yaru'");
        home.pc.put("/usr/share/themes/Yaru/gtk-3.0/gtk.css", "@import url(\"resource:///com/ubuntu/themes/Yaru/3.0/gtk.css\");");
        let pack = crate::css::tests::packed(&[("/com/ubuntu/themes/Yaru/3.0/gtk.css", &light_css())], false);
        std::fs::write(home.pc.path("/usr/share/themes/Yaru/gtk-3.0/gtk.gresource"), pack).unwrap();
        assert_eq!(home.ask("ubuntu:GNOME").colours.unwrap().window, hex("#f0f0f0"));
    }

    /// GTK takes the newest folder.
    #[test]
    fn a_theme_for_several_versions() {
        let mut home = Home::new();
        home.gnome("gtk-theme", "'Many'");
        home.theme("Many", &light_css());
        home.put(".themes/Many/gtk-3.20/gtk.css", &light_css().replace("#f0f0f0", "#eeeeee"));
        assert_eq!(home.ask("GNOME").colours.unwrap().window, hex("#eeeeee"));
    }

    /// What people write into their own file counts more than the theme.
    #[test]
    fn colours_of_the_user() {
        let mut home = Home::new();
        home.put(".config/gtk-4.0/gtk.css", "@define-color window_bg_color #fff0f0; @define-color accent_bg_color #aa0000;");
        let found = home.ask("GNOME");
        assert_eq!((found.colours.unwrap().window, found.accent), (hex("#fff0f0"), Some(hex("#aa0000"))));
        home.gnome("gtk-theme", "'Bright'");
        home.theme("Bright", &light_css());
        home.put(".config/gtk-3.0/gtk.css", "@define-color theme_bg_color #ffffee;");
        assert_eq!(home.ask("GNOME").colours.unwrap().window, hex("#ffffee"));
    }

    /// The accent of the portal is GNOME's there, and nobody has chosen it.
    #[test]
    fn the_accent_belongs_to_the_theme() {
        let mut home = Home::new();
        home.says("accent-color", "v (ddd) 0.207843 0.517647 0.894118");
        home.answer("xfconf-query -c xsettings -p /Net/ThemeName", "Greybird");
        assert_eq!(home.ask("XFCE").accent, Some(hex("#3584e4")), "nothing else is known");
        home.theme("Greybird", &light_css());
        assert_eq!(home.ask("XFCE").accent, Some(hex("#8fa876")));
    }

    /// Without a theme from elsewhere, GTK takes its own.
    #[test]
    fn the_theme_that_is_no_file() {
        let mut home = Home::new();
        home.answer("xfconf-query -c xsettings -p /Net/ThemeName", "Adwaita");
        assert_eq!(home.ask("XFCE").colours.unwrap().window, hex("#f6f5f4"));
        home.put(".config/gtk-3.0/settings.ini", "[Settings]\ngtk-application-prefer-dark-theme=1");
        assert_eq!(home.ask("XFCE").colours.unwrap().window, hex("#353535"));
    }

    #[test]
    fn a_theme_that_cannot_be_read_well() {
        let mut home = Home::new();
        home.answer("xfconf-query -c xsettings -p /Net/ThemeName", "Odd");
        for css in [
            "@define-color theme_bg_color #808080;\n@define-color theme_fg_color #909090;",
            "@define-color theme_bg_color shade(#fff, 0.9);\n@define-color theme_fg_color @other;",
            "",
            "@define-color theme_bg_color #383838;",
        ] {
            home.theme("Odd", css);
            assert_eq!(home.ask("XFCE").colours, None, "{css}");
        }
    }

    /// The app writes its own words on both, so the lists get the colour of the window then.
    #[test]
    fn a_dark_window_with_light_lists() {
        let mut home = Home::new();
        home.gnome("gtk-theme", "'Mixed'");
        home.theme("Mixed", &CSS.replace("#404040", "#fff").replace("white", "#101010"));
        let found = home.ask("GNOME").colours.unwrap();
        assert_eq!([found.window, found.base, found.text], ["#383838", "#383838", "#dadada"].map(hex));
    }

    #[test]
    fn a_name_that_leaves_the_folder() {
        let mut home = Home::new();
        home.put("secret/gtk-3.0/gtk.css", CSS);
        std::fs::create_dir(home.pc.home.join(".themes")).unwrap();
        home.answer("xfconf-query -c xsettings -p /Net/ThemeName", "../secret");
        assert_eq!(home.ask("XFCE").colours, None);
    }

    // ---- LXQt ----

    #[test]
    fn lxqt() {
        let mut home = Home::new();
        let palette = "[Palette]\nwindow_color=#2a2e32\nwindow_text_color=#fcfcfc\nbase_color=#1b1e20\ntext_color=#fcfcfc\nhighlight_color=#3daee9\n";
        home.put(".config/lxqt/lxqt.conf", &format!("{palette}[Qt]\nfont=\"Ubuntu,11,-1,5,50,0,0,0,0,0\"\nfixedFont=\"Ubuntu Mono,11,-1,5\""));
        let found = home.ask("LXQt");
        assert_eq!((found.dark, found.accent), (true, Some(hex("#3daee9"))));
        assert_eq!((found.font.as_str(), found.size, found.fixed.as_str()), ("Ubuntu", Some(11.0), "Ubuntu Mono"));
        assert_eq!(found.colours.unwrap().base, hex("#1b1e20"));
    }

    // ---- fonts ----

    /// A setting for those who need them. On X11 the size of the screen has it.
    #[test]
    fn larger_letters_of_gnome() {
        let mut home = Home::new();
        home.gnome("font-name", "'Cantarell 10'");
        home.gnome("text-scaling-factor", "1.5");
        home.env("XDG_SESSION_TYPE", "wayland");
        assert_eq!(home.ask("GNOME").size, Some(15.0));
        home.env("XDG_SESSION_TYPE", "x11");
        assert_eq!(home.ask("GNOME").size, Some(10.0));
    }

    /// GTK writes the weight and so on after the name, and a comma where the name itself ends in such a word.
    #[test]
    fn names_of_fonts() {
        for (written, name, size) in [
            ("DejaVu Sans Bold 11", "DejaVu Sans", 11.0),
            ("Noto Sans Black, 11", "Noto Sans Black", 11.0),
            ("Noto Sans, Bold Italic 11", "Noto Sans", 11.0),
            ("Cantarell 11 @wght=500", "Cantarell", 11.0),
            ("Fira Sans Semi-Condensed Medium 10.5", "Fira Sans", 10.5),
            ("Ubuntu", "Ubuntu", 0.0),
            ("Source Code Pro,12,-1,5,50,0,0,0,0,0,Regular", "Source Code Pro", 12.0),
            ("Bold 12", "Bold", 12.0),
            ("Inter,Noto Sans 11", "Inter", 11.0),
            ("Größe\u{3000}11", "Größe", 11.0),
            ("", "", 0.0),
            ("11", "", 11.0),
        ] {
            assert_eq!(letters(&format!("'{written}'")), (name.into(), Some(size).filter(|size| *size > 0.0)), "{written}");
        }
    }

    #[test]
    fn sizes_that_make_no_sense() {
        for name in ["'Cantarell 0'", "'Cantarell 900'", "'Cantarell'"] {
            let mut home = Home::new();
            home.gnome("font-name", name);
            let found = home.ask("GNOME");
            assert_eq!((found.font.as_str(), found.size), ("Cantarell", None), "{name}");
        }
    }

    #[test]
    fn the_file_of_a_font() {
        let mut home = Home::new();
        assert_eq!(font_file(&home.pc, "Ubuntu", false), None);
        let file = home.pc.put("/usr/share/fonts/Some Font.ttc", "");
        home.pc.put("/usr/share/fonts/old.pcf.gz", "");
        for (pattern, out) in [
            ("Ubuntu:scalable=true", "/usr/share/fonts/Some Font.ttc\n2"),
            ("Ubuntu:scalable=true:bold", "/usr/share/fonts/Some Font.ttc\n196609"),
            (r"Semi\-Sans\: A:scalable=true", "/usr/share/fonts/Some Font.ttc\n0"),
            ("Old:scalable=true", "/usr/share/fonts/old.pcf.gz\n0"),
            ("Gone:scalable=true", "/usr/share/fonts/gone.ttf\n0"),
            ("Odd:scalable=true", "x"),
        ] {
            home.answer(&format!(r"fc-match -f %{{file}}\n%{{index}} {pattern}"), out);
        }
        assert_eq!(font_file(&home.pc, "Ubuntu", false), Some((file.clone(), 2)));
        assert_eq!(font_file(&home.pc, "Ubuntu", true), Some((file.clone(), 1))); // one form of a variable font
        assert_eq!(font_file(&home.pc, "Semi-Sans: A", false), Some((file, 0)));
        for none in ["Old", "Gone", "Odd", "Unknown"] {
            assert_eq!(font_file(&home.pc, none, false), None, "{none}");
        }
        home.gnome("font-name", "'Ubuntu 11'");
        assert_eq!(home.ask("GNOME").files.map(|file| file.map(|(_, n)| n)), [Some(2), Some(1), None]);
    }
}
