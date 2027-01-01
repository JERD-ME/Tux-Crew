// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! gamescope, the program of Valve that gives a game a screen of its own. It stands before the game in its launch options, with its settings as
//! options. This reads them, writes them, and knows which ones the gamescope on this PC has: with one that it doesn't know, no game would start.

use std::collections::BTreeSet;
use std::fs;

use super::library::Kind;
use super::options::{GAME, Parts, joined, own_line, parts, seen, variable, words};
use crate::pc::Pc;
use crate::{odd, tr};

const PAGES: &[&str] = &["GAMES"];
pub const PROGRAM: &str = "gamescope";
/// The program that draws the numbers of MangoHud in it.
const OVERLAY: &str = "mangoapp";
/// Steam as a Flatpak can't use the programs of the system, but these add-ons.
const ADD_ONS: &str = "org.freedesktop.Platform.VulkanLayer.";

/// Its ways of scaling and its filters. The first one of both is what it does without being told.
pub const SCALERS: [&str; 5] = ["auto", "integer", "fit", "fill", "stretch"];
pub const FILTERS: [&str; 6] = ["linear", "nearest", "fsr", "nis", "pixel", "sgsr"];
/// Those that also sharpen the picture.
pub const SHARPEN: [&str; 3] = ["fsr", "nis", "sgsr"];
/// From the strongest to none.
const SHARPNESS: std::ops::RangeInclusive<u32> = 0..=20;
const FRAMES: std::ops::RangeInclusive<u32> = 1..=1000;
const DOTS: std::ops::RangeInclusive<u32> = 100..=16384;

/// Letters that stand for a longer name.
const LETTERS: [(char, &str); 21] = [
    ('w', "nested-width"),
    ('h', "nested-height"),
    ('r', "nested-refresh"),
    ('o', "nested-unfocused-refresh"),
    ('W', "output-width"),
    ('H', "output-height"),
    ('m', "max-scale"),
    ('S', "scaler"),
    ('F', "filter"),
    ('s', "mouse-sensitivity"),
    ('b', "borderless"),
    ('f', "fullscreen"),
    ('g', "grab"),
    ('O', "prefer-output"),
    ('R', "ready-fd"),
    ('T', "stats-path"),
    ('C', "hide-cursor-delay"),
    ('e', "steam"),
    ('v', "debug-hud"),
    ('c', "force-composition"),
    ('x', "disable-xres"),
];
/// Options with a value behind them.
const WITH_VALUE: [&str; 45] = [
    "nested-width",
    "nested-height",
    "nested-refresh",
    "nested-unfocused-refresh",
    "output-width",
    "output-height",
    "max-scale",
    "scaler",
    "filter",
    "sharpness",
    "fsr-sharpness",
    "mouse-sensitivity",
    "prefer-vk-device",
    "backend",
    "display-index",
    "prefer-output",
    "default-touch-mode",
    "generate-drm-mode",
    "framerate-limit",
    "vr-overlay-key",
    "vr-app-overlay-key",
    "vr-overlay-explicit-name",
    "vr-overlay-default-name",
    "vr-overlay-icon",
    "vr-overlay-physical-width",
    "vr-overlay-physical-curvature",
    "vr-overlay-physical-pre-curve-pitch",
    "vr-scroll-speed",
    "xwayland-count",
    "cursor",
    "cursor-hotspot",
    "cursor-scale-height",
    "virtual-connector-strategy",
    "ready-fd",
    "stats-path",
    "hide-cursor-delay",
    "fade-out-duration",
    "force-orientation",
    "sdr-gamut-wideness",
    "hdr-sdr-content-nits",
    "hdr-itm-sdr-nits",
    "hdr-itm-target-nits",
    "reshade-effect",
    "reshade-technique-idx",
    "mura-map",
];
const WITHOUT_VALUE: [&str; 38] = [
    "rt",
    "expose-wayland",
    "mangoapp",
    "adaptive-sync",
    "borderless",
    "fullscreen",
    "grab",
    "force-grab-cursor",
    "disable-layers",
    "debug-layers",
    "immediate-flips",
    "vr-overlay-show-immediately",
    "vr-overlay-enable-control-bar",
    "vr-overlay-enable-control-bar-keyboard",
    "vr-overlay-enable-control-bar-close",
    "vr-overlay-enable-click-stabilization",
    "vr-overlay-modal",
    "vr-session-manager",
    "xwayland-force-touch-pointer-emulation",
    "debug-focus",
    "synchronous-x11",
    "debug-hud",
    "debug-events",
    "steam",
    "force-composition",
    "composite-debug",
    "disable-xres",
    "force-composition-rotation",
    "force-windows-fullscreen",
    "disable-color-management",
    "hdr-enabled",
    "hdr-itm-enabled",
    "hdr-debug-force-support",
    "hdr-debug-force-output",
    "hdr-debug-heatmap",
    "allow-deferred-backend",
    "keep-alive",
    "help",
];
/// Options that its help leaves out.
const UNSAID: [&str; 3] = ["cursor-hotspot", "fade-out-duration", "xwayland-force-touch-pointer-emulation"];
/// The same, for one that can use glasses for VR, and an option that its help names wrongly.
const UNSAID_VR: [&str; 2] = ["vr-scroll-speed", "vr-session-manager"];
const FOR_VR: &str = "--vr-overlay-key";
const MISSPELLED: &str = "--vr-scrolls-speed";
/// With these it says something and ends, without a game.
const ONLY_SAY: [&str; 2] = ["help", "version"];
/// A width alone is an error for it.
const PAIRS: [(&str, &str); 2] = [("nested-width", "nested-height"), ("output-width", "output-height")];

// ---------- what there is on this PC ----------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Here,
    Missing,
    /// It is there, but doesn't even show its help.
    Broken,
    /// This kind of Steam can't use one.
    Never,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Scope {
    pub state: State,
    /// What Flatpak has to install for this Steam. "": it is no Flatpak.
    pub add_on: String,
    /// The size of the largest display that is on.
    pub screen: Option<(u32, u32)>,
    /// What its help says. Empty: that isn't known.
    pub filters: Vec<String>,
    pub scalers: Vec<String>,
    pub backends: Vec<String>,
    /// The program for the numbers of MangoHud is there.
    pub overlay: bool,
    /// The session of the user is one with Wayland, or one with X11. None: that isn't known.
    pub wayland: Option<bool>,
    pub(super) known: BTreeSet<String>,
}

impl Scope {
    /// Has it this option, with its dashes?
    pub fn knows(&self, option: &str) -> bool {
        self.unsure() || self.known.contains(option)
    }

    /// Is it unknown which options it has?
    pub fn unsure(&self) -> bool {
        self.known.is_empty()
    }

    /// What Flatpak has to install for this Steam, so that there are numbers of MangoHud.
    fn overlay_add_on(&self) -> String {
        self.add_on.replacen(PROGRAM, "MangoHud", 1)
    }
}

/// The options in its help, and the words that two of them take.
fn read_help(scope: &mut Scope, help: &str) {
    let choices = |line: &str| -> Vec<String> {
        let inside = line.split_once('(').and_then(|(_, rest)| rest.split_once(')')).map_or("", |(inside, _)| inside);
        inside.split(',').map(|word| word.trim().to_string()).filter(|word| !word.is_empty()).collect()
    };
    let mut backends = false;
    for line in help.lines() {
        // more words about an option stand further in
        let Some(text) = line.strip_prefix("  ").filter(|text| text.starts_with('-')) else {
            scope.backends.extend(line.split_once("=>").filter(|_| backends).map(|(name, _)| name.trim().to_string()));
            continue;
        };
        let mut names = vec![];
        for word in text.split_whitespace() {
            let name = word.trim_end_matches(',');
            if !name.starts_with('-') {
                break;
            }
            names.push(name);
        }
        match names.last() {
            Some(&"--scaler") => scope.scalers = choices(line),
            Some(&"--filter") => scope.filters = choices(line),
            _ => {}
        }
        backends = names.last() == Some(&"--backend");
        scope.known.extend(names.into_iter().map(String::from));
    }
    scope.known.remove(MISSPELLED);
}

/// The size of the largest display that is on, as the desktop shows it. The first size in its list is its own.
fn screen(pc: &Pc) -> Option<(u32, u32)> {
    let word = |folder: &std::path::Path, name: &str| fs::read_to_string(folder.join(name)).unwrap_or_default();
    let on = |folder: &std::path::PathBuf| word(folder, "status").trim() == "connected" && word(folder, "enabled").trim() == "enabled";
    // the panels of handhelds stand upright, and the desktop turns the picture
    let inside = |folder: &std::path::Path| ["-eDP-", "-DSI-", "-LVDS-"].iter().any(|kind| folder.to_string_lossy().contains(kind));
    let size = |folder: std::path::PathBuf| {
        let (wide, high) = dots(word(&folder, "modes").lines().next()?.trim_end_matches('i'))?;
        Some(if inside(&folder) && high > wide { (high, wide) } else { (wide, high) })
    };
    pc.list("/sys/class/drm").into_iter().filter(on).filter_map(size).max_by_key(|(wide, high)| u64::from(*wide) * u64::from(*high))
}

/// The add-on with this name for the runtime that Steam as a Flatpak uses, and whether it is there.
fn of_flatpak(pc: &Pc, name: &str) -> (String, bool) {
    let name = format!("{ADD_ONS}{name}");
    let (mine, all) = (pc.home.join(".local/share/flatpak"), pc.path("/var/lib/flatpak"));
    let about = |place: &std::path::PathBuf| {
        let text = fs::read_to_string(place.join("app").join(super::FLATPAK).join("current/active/metadata")).ok()?;
        let name = text.lines().find_map(|line| line.trim().strip_prefix("runtime="))?;
        name.rsplit('/').next().filter(|branch| !branch.is_empty()).map(String::from)
    };
    let branch = [&mine, &all].into_iter().find_map(about);
    let add_on = |place: &std::path::PathBuf, branch: &str| {
        place.join("runtime").join(&name).join(std::env::consts::ARCH).join(branch).join("active").exists()
    };
    let there = branch.as_deref().is_some_and(|branch| add_on(&mine, branch) || add_on(&all, branch));
    (branch.map_or_else(|| name.clone(), |branch| format!("{name}//{branch}")), there)
}

/// kind: that of the Steam whose games shall start with it.
pub fn look(pc: &Pc, kind: Kind) -> Scope {
    let wayland = pc.env("WAYLAND_DISPLAY").map(|_| true).or_else(|| pc.env("DISPLAY").map(|_| false));
    let mut scope = Scope { screen: screen(pc), wayland, ..Scope::default() };
    match kind {
        Kind::Snap => scope.state = State::Never,
        Kind::Flatpak => {
            let (add_on, there) = of_flatpak(pc, PROGRAM);
            (scope.add_on, scope.overlay) = (add_on, of_flatpak(pc, "MangoHud").1);
            scope.state = if there { State::Here } else { State::Missing };
        }
        Kind::Own if !pc.have(PROGRAM) => scope.state = State::Missing,
        Kind::Own => {
            let answer = pc.ask(10.0, &[], [PROGRAM, "--help"]);
            let said = format!("{}\n{}", answer.out, answer.errors);
            read_help(&mut scope, &said);
            if scope.known.is_empty() && answer.code != 0 {
                scope.state = State::Broken;
            }
            odd::note(pc, PAGES, &[PROGRAM, "--help"], &said, ["-W", "-f"].iter().all(|option| scope.known.contains(*option)));
            scope.overlay = pc.have(OVERLAY);
        }
    }
    scope
}

// ---------- its options ----------

/// One option with its value, or several letters that share one dash.
#[derive(Debug, Clone, PartialEq)]
struct Piece {
    /// The long names, without dashes.
    names: Vec<String>,
    value: Option<String>,
    /// The words as they stand there.
    whole: Vec<String>,
}

impl Piece {
    fn is(&self, name: &str) -> bool {
        self.names == [name]
    }
    fn has(&self, name: &str) -> bool {
        self.names.iter().any(|one| one == name)
    }
    fn text(&self) -> String {
        self.whole.join(" ")
    }
}

/// Why the options can't be told from what comes after them.
#[derive(Debug, PartialEq)]
enum Odd {
    /// Nobody here knows whether the word behind it belongs to it.
    Unknown(String),
    NoValue(String),
}

/// Both have the same meaning.
fn plain(name: &str) -> &str {
    if name == "fsr-sharpness" { "sharpness" } else { name }
}

/// The options at the start of these words, and how many words they are, with the two dashes at their end if there are any.
/// ends: there are such dashes, so that an unknown option can have the word behind it.
fn pieces(words: &[String], ends: bool) -> Result<(Vec<Piece>, usize), Odd> {
    let (mut all, mut at) = (vec![], 0);
    while let Some(word) = words.get(at) {
        if word == "--" {
            return Ok((all, at + 1));
        }
        let Some(rest) = word.strip_prefix('-').filter(|rest| !rest.is_empty()) else { break };
        let mut piece = Piece { names: vec![], value: None, whole: vec![word.clone()] };
        let mut waits = false;
        if let Some(long) = rest.strip_prefix('-') {
            let (name, value) = long.split_once('=').map_or((long, None), |(name, value)| (name, Some(value.to_string())));
            let next = words.get(at + 1).is_some_and(|next| !next.starts_with('-'));
            waits = value.is_none() && WITH_VALUE.contains(&name);
            if value.is_none() && !waits && !WITHOUT_VALUE.contains(&name) && next {
                if !ends {
                    return Err(Odd::Unknown(word.clone()));
                }
                waits = true;
            }
            piece.names.push(plain(name).into());
            piece.value = value;
        } else {
            for (place, letter) in rest.char_indices() {
                let name = LETTERS.iter().find(|(one, _)| *one == letter).map_or_else(|| letter.to_string(), |(_, name)| (*name).into());
                let takes = WITH_VALUE.contains(&&*name);
                piece.names.push(name);
                if takes {
                    let value = &rest[place + letter.len_utf8()..];
                    piece.value = Some(value.to_string()).filter(|value| !value.is_empty());
                    waits = value.is_empty();
                    break;
                }
            }
        }
        at += 1;
        if waits {
            let value = words.get(at).ok_or_else(|| Odd::NoValue(word.clone()))?;
            piece.value = Some(value.clone());
            piece.whole.push(value.clone());
            at += 1;
        }
        all.push(piece);
    }
    Ok((all, at))
}

fn dots(text: &str) -> Option<(u32, u32)> {
    let bare: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let (wide, high) = bare.split_once(['x', 'X', '×', '*'])?;
    let number = |text: &str| text.parse::<u32>().ok().filter(|number| DOTS.contains(number));
    Some((number(wide)?, number(high)?))
}

fn in_range(text: &str, range: &std::ops::RangeInclusive<u32>) -> Option<u32> {
    text.trim().parse().ok().filter(|number| range.contains(number))
}

/// Its window on the desktop.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Window {
    #[default]
    Framed,
    Bare,
    Full,
}

/// What somebody wants from it, as it was typed. "" is whatever it does by itself.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Wish {
    /// How large it is on the display, and how large the game in it, such as 2560x1440.
    pub screen: String,
    pub game: String,
    /// Frames per second at most, and the same while another window is in front.
    pub most: String,
    pub idle: String,
    pub window: Window,
    pub scaler: String,
    pub filter: String,
    pub sharpness: String,
    pub hdr: bool,
    pub sync: bool,
    pub overlay: bool,
    pub mouse: bool,
    pub keys: bool,
    /// Other options.
    pub more: String,
}

impl Wish {
    /// For games that don't start with it yet.
    pub fn usual(scope: &Scope) -> Wish {
        let screen = scope.screen.map(|(wide, high)| format!("{wide}x{high}")).unwrap_or_default();
        Wish { screen, window: Window::Full, ..Wish::default() }
    }

    /// What a game has already. None: it doesn't start with gamescope, or what there is can't be told apart.
    pub fn read(options: &str) -> Option<Wish> {
        let parts = parts(options)?;
        let behind = &parts.helpers[place(&parts)? + 1..];
        let (all, _) = pieces(behind, behind.iter().any(|word| word == "--")).ok()?;
        // what is there twice has a meaning that only its author knows
        let one = |name: &str| {
            let mut same = all.iter().filter(|piece| piece.has(name));
            same.next().filter(|piece| same.next().is_none() && piece.is(name))
        };
        let value = |name: &str| one(name).and_then(|piece| piece.value.as_deref());
        let mut used: Vec<&str> = vec![];
        let mut size = |wide: &'static str, high: &'static str| {
            let found = value(wide).zip(value(high)).map(|(wide, high)| format!("{wide}x{high}")).filter(|size| dots(size).is_some());
            used.extend(found.iter().flat_map(|_| [wide, high]));
            found.unwrap_or_default()
        };
        let (screen, game) = (size("output-width", "output-height"), size("nested-width", "nested-height"));
        let mut number = |name: &'static str, range| {
            let found = value(name).filter(|text| in_range(text, range).is_some());
            used.extend(found.map(|_| name));
            found.unwrap_or_default().to_string()
        };
        let (most, idle) = (number("nested-refresh", &FRAMES), number("nested-unfocused-refresh", &FRAMES));
        let idle = if idle == most { String::new() } else { idle }; // which is what an empty field stands for
        let filter = value("filter").filter(|name| FILTERS.contains(name));
        let sharpness = if filter.is_some_and(|name| SHARPEN.contains(&name)) { number("sharpness", &SHARPNESS) } else { String::new() };
        let scaler = value("scaler").filter(|name| SCALERS.contains(name));
        used.extend(filter.map(|_| "filter").into_iter().chain(scaler.map(|_| "scaler")));
        let without = |name: Option<&str>, usual: &str| name.filter(|name| *name != usual).unwrap_or_default().to_string();
        let mut on = |name: &'static str| {
            let there = one(name).is_some();
            used.extend(there.then_some(name));
            there
        };
        let window = match (one("fullscreen").is_some(), one("borderless").is_some()) {
            (true, false) if on("fullscreen") => Window::Full,
            (false, true) if on("borderless") => Window::Bare,
            _ => Window::Framed,
        };
        let [hdr, sync, overlay, mouse, keys] = ["hdr-enabled", "adaptive-sync", "mangoapp", "force-grab-cursor", "grab"].map(on);
        let more = all.iter().filter(|piece| !used.iter().any(|name| piece.is(name))).map(Piece::text).collect::<Vec<_>>().join(" ");
        let (scaler, filter) = (without(scaler, SCALERS[0]), without(filter, FILTERS[0]));
        Some(Wish { screen, game, most, idle, window, scaler, filter, sharpness, hdr, sync, overlay, mouse, keys, more })
    }

    /// Its options for that, or why they can't be made.
    pub fn words(&self, scope: &Scope) -> Result<Vec<String>, String> {
        let mut all: Vec<String> = vec![];
        let mut put = |option: &str, value: &str| all.extend([option, value].into_iter().filter(|word| !word.is_empty()).map(String::from));
        for (text, wide, high) in [(&self.screen, "-W", "-H"), (&self.game, "-w", "-h")] {
            if text.trim().is_empty() {
                continue;
            }
            let (x, y) = dots(text).ok_or_else(|| tr!("Sizes are written as width x height, such as {example}.", example = "2560x1440"))?;
            put(wide, &x.to_string());
            put(high, &y.to_string());
        }
        // without a number for the background, it has no limit there
        let idle = if self.idle.trim().is_empty() { &self.most } else { &self.idle };
        for (text, option) in [(&self.most, "-r"), (idle, "-o")] {
            if !text.trim().is_empty() {
                let number = in_range(text, &FRAMES).ok_or_else(|| tr!("Frames per second are a whole number, such as {example}.", example = 120))?;
                put(option, &number.to_string());
            }
        }
        match self.window {
            Window::Framed => {}
            Window::Bare => put("-b", ""),
            Window::Full => put("-f", ""),
        }
        for (name, option, known) in [(&self.scaler, "-S", &scope.scalers), (&self.filter, "-F", &scope.filters)] {
            if name.is_empty() {
                continue;
            }
            if !known.is_empty() && !known.contains(name) {
                return Err(unknown(&format!("{option} {name}")));
            }
            put(option, name);
        }
        if SHARPEN.contains(&&*self.filter) && !self.sharpness.trim().is_empty() {
            let number = in_range(&self.sharpness, &SHARPNESS)
                .ok_or_else(|| tr!("The sharpness is a number from {most} (sharp) to {least} (soft).", most = 0, least = 20))?;
            put("--sharpness", &number.to_string());
        }
        if self.overlay {
            has_overlay(scope)?;
        }
        for (on, option) in [
            (self.hdr, "--hdr-enabled"),
            (self.sync, "--adaptive-sync"),
            (self.overlay, "--mangoapp"),
            (self.mouse, "--force-grab-cursor"),
            (self.keys, "-g"),
        ] {
            if on {
                put(option, "");
            }
        }
        if let Some(option) = all.iter().find(|word| is_option(word) && !scope.knows(word)) {
            return Err(unknown(option));
        }
        let more = self.others(scope, &all)?;
        all.extend(more);
        Ok(all)
    }

    /// The other options, once it is clear that gamescope takes them. above: those that were chosen in the other fields.
    fn others(&self, scope: &Scope, above: &[String]) -> Result<Vec<String>, String> {
        let more = seen(&self.more);
        let typed = words(&more).filter(|_| !more.contains(GAME));
        let typed = typed.ok_or_else(|| tr!("Only options of gamescope belong there, such as {example}.", example = "--backend sdl"))?;
        let (all, end) = pieces(&typed, true).map_err(|odd| match odd {
            Odd::Unknown(option) => unknown(&option),
            Odd::NoValue(option) => tr!("{option} needs a value behind it.", option),
        })?;
        let foreign = typed.iter().find(|word| *word == "--").or_else(|| typed.get(end));
        if let Some(word) = foreign {
            return Err(tr!("“{word}” is no option of gamescope. What starts with the game or before it belongs to “Launch options…”.", word));
        }
        let taken = pieces(above, true).map(|(all, _)| all).unwrap_or_default();
        let taken: Vec<&str> = taken.iter().flat_map(|piece| &piece.names).map(String::as_str).collect();
        let alike = |name: &str| match name {
            "borderless" | "fullscreen" => taken.contains(&"borderless") || taken.contains(&"fullscreen"),
            _ => taken.contains(&name),
        };
        let unsaid = |name: &str| UNSAID.contains(&name) || UNSAID_VR.contains(&name) && scope.knows(FOR_VR);
        let short = |name: &str| LETTERS.iter().find(|(_, one)| *one == name).map_or_else(|| format!("-{name}"), |(letter, _)| format!("-{letter}"));
        for piece in &all {
            let letters = !piece.whole[0].starts_with("--");
            for name in &piece.names {
                let (letter, long) = (short(name), format!("--{name}"));
                if ONLY_SAY.contains(&&**name) {
                    return Err(tr!("With {option}, gamescope only says something and ends, without the game.", option = long));
                }
                let known = scope.knows(&long) || letters && scope.knows(&letter) || unsaid(name);
                if !known {
                    return Err(unknown(if letters { &letter } else { &long }));
                }
                if alike(name) {
                    return Err(tr!("What {option} says is already said in the other fields.", option = piece.text()));
                }
                if let Some((_, other)) = PAIRS.iter().find(|(one, _)| one == name).filter(|(_, other)| !all.iter().any(|piece| piece.has(other))) {
                    return Err(tr!("{option} also needs {other}, or gamescope doesn't start.", option = letter, other = short(other)));
                }
                if name == OVERLAY {
                    has_overlay(scope)?;
                }
            }
            let backend = piece.value.as_deref().filter(|name| piece.is("backend") && *name != "auto" && !scope.backends.is_empty());
            if backend.is_some_and(|name| !scope.backends.iter().any(|one| one == name)) {
                return Err(unknown(&piece.text()));
            }
        }
        Ok(typed)
    }
}

fn is_option(word: &str) -> bool {
    word.starts_with('-')
}

fn unknown(option: &str) -> String {
    tr!("The gamescope on this PC doesn't know {option}, and wouldn't start a game with it.", option)
}

fn has_overlay(scope: &Scope) -> Result<(), String> {
    match () {
        () if scope.overlay => Ok(()),
        () if !scope.add_on.is_empty() => Err(tr!(
            "The numbers of MangoHud need an add-on for Steam as a Flatpak, and it isn't installed. How to get it: {how}",
            how = format!("flatpak install flathub {}", scope.overlay_add_on())
        )),
        () => Err(tr!(
            "The numbers of MangoHud need the program {program}, and it isn't installed. It often comes with the package {package}.",
            program = OVERLAY,
            package = "mangohud"
        )),
    }
}

/// Which of these options do nothing, as gamescope talks to the desktop in another way than they need: with Wayland (true) or with X11.
/// It says nothing about that itself.
pub fn in_vain(words: &[String], scope: &Scope) -> (bool, Vec<String>) {
    let all = pieces(words, true).map(|(all, _)| all).unwrap_or_default();
    let value = |name: &str| all.iter().find(|piece| piece.has(name)).and_then(|piece| piece.value.as_deref());
    let has = |name: &str| all.iter().any(|piece| piece.has(name));
    let wayland = match value("backend") {
        Some("wayland") => true,
        Some("sdl") => false,
        None | Some("auto") if scope.wayland.is_some() => scope.wayland == Some(true),
        _ => return (false, vec![]),
    };
    let idle = has("nested-unfocused-refresh") && value("nested-unfocused-refresh") != value("nested-refresh");
    let all = [
        (wayland && idle, tr!("At most in the background")),
        (wayland && has("grab"), tr!("The game gets all keys, also Super")),
        (!wayland && has("hdr-enabled"), "HDR".into()),
        (!wayland && has("adaptive-sync"), tr!("Variable refresh rate")),
    ];
    (wayland, all.into_iter().filter(|(vain, _)| *vain).map(|(_, name)| name).collect())
}

// ---------- in launch options ----------

/// Where it stands among the programs that start the game.
fn place(parts: &Parts) -> Option<usize> {
    parts.helpers.iter().position(|word| word.rsplit('/').next() == Some(PROGRAM))
}

/// It is in a command line of its own, for a shell between the helpers.
fn inside(parts: &Parts) -> bool {
    let named = |word: &str| word.trim_matches(|c: char| !c.is_ascii_alphanumeric()) == PROGRAM;
    let line = |word: &&String| variable(word).is_none() && word.starts_with(['"', '\'']);
    parts.helpers.iter().filter(line).any(|word| word.split([' ', '/', ';', '&', '|']).any(named))
}

/// The launch options in their parts, if it is clear where gamescope stands or belongs.
fn clear(options: &str) -> Result<Parts, String> {
    parts(options).filter(|parts| !inside(parts)).ok_or_else(own_line)
}

/// Does the game start with it?
pub fn uses(options: &str) -> bool {
    match parts(options) {
        Some(parts) => place(&parts).is_some() || inside(&parts),
        None => options.split_whitespace().any(|word| word.rsplit('/').next() == Some(PROGRAM)),
    }
}

/// How many words behind its name belong to it.
fn length(behind: &[String]) -> Result<usize, String> {
    pieces(behind, behind.iter().any(|word| word == "--")).map(|(_, end)| end).map_err(|odd| match odd {
        Odd::Unknown(option) | Odd::NoValue(option) => {
            tr!("it isn't clear what belongs to {option} in its launch options, so only you can change them", option)
        }
    })
}

/// The same launch options, but the game starts with gamescope and these options of it. Everything else stays. Or why that can't be done.
pub fn set(options: &str, new: &[String]) -> Result<String, String> {
    let mut all = clear(options)?;
    let behind = |all: &Parts, at: usize| length(&all.helpers[at + 1..]).map(|end| at + 1..at + 1 + end);
    let ours = || new.iter().cloned().chain(["--".to_string()]);
    match place(&all) {
        Some(at) => {
            let old = behind(&all, at)?;
            all.helpers.splice(old, ours());
        }
        // whatever else starts the game runs inside of it
        None => all.helpers.splice(0..0, [PROGRAM.to_string()].into_iter().chain(ours())).for_each(drop),
    }
    if new.iter().any(|word| word == "--mangoapp") {
        // it shows the same numbers itself, and both together get in each other's way
        if let Some(at) = all.helpers.iter().position(|word| word.rsplit('/').next() == Some("mangohud")) {
            let own = all.helpers[at + 1..].iter().take_while(|word| *word == "--dlsym").count();
            all.helpers.drain(at..=at + own);
        }
        let asks = |word: &String| word.strip_prefix("MANGOHUD=").is_some_and(|value| value.trim_matches(['"', '\'']) == "1");
        all.variables.retain(|word| !asks(word));
        all.helpers.retain(|word| !asks(word)); // behind env
    }
    Ok(joined(all))
}

/// The same launch options without gamescope.
pub fn without(options: &str) -> Result<String, String> {
    if !uses(options) {
        return Ok(options.into());
    }
    let mut all = clear(options)?;
    let Some(at) = place(&all) else { return Ok(options.into()) };
    let end = length(&all.helpers[at + 1..])?;
    all.helpers.drain(at..=at + end);
    Ok(joined(all))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::steam::samples::{NEWER, scoped};
    use tempfile::TempDir;

    fn bench() -> (Pc, TempDir) {
        let folder = tempfile::tempdir().unwrap();
        (Pc::pretend(folder.path()), folder)
    }

    fn here() -> Scope {
        let (pc, _folder) = bench();
        look(&scoped(pc, NEWER), Kind::Own)
    }

    fn wish() -> Wish {
        Wish { window: Window::Full, ..Wish::default() }
    }

    fn said(wish: &Wish) -> String {
        wish.words(&here()).map_or_else(|why| format!("ERR {why}"), |words| words.join(" "))
    }

    #[test]
    fn what_there_is_of_it() {
        let scope = here();
        assert_eq!((scope.state, scope.screen), (State::Here, Some((2560, 1440))));
        assert_eq!(scope.filters, ["linear", "nearest", "fsr", "nis", "pixel", "sgsr"]);
        assert_eq!(scope.scalers, ["auto", "integer", "fit", "fill", "stretch"]);
        assert!(scope.knows("-W") && scope.knows("--hdr-enabled") && scope.knows("--fsr-sharpness") && !scope.knows("--nested"));
        assert_eq!(scope.backends, ["sdl"]);
        // when it can't even show its help, it can't start a game
        let (pc, _folder) = bench();
        let broken = scoped(pc, "gamescope: error while loading shared libraries: libliftoff.so.0")
            .answers(|cmd| (cmd[0] == "gamescope").then(|| (127, String::new())));
        assert_eq!(look(&broken, Kind::Own).state, State::Broken);
        // with an answer that nobody understands, nothing is known about it, and nothing is refused
        let (pc, _folder) = bench();
        assert!(odd::all(&pc).is_empty());
        let silent = look(&scoped(pc.clone(), ""), Kind::Own);
        assert!(silent.state == State::Here && silent.knows("--nested") && silent.filters.is_empty());
        assert_eq!(odd::all(&pc).len(), 1);
        assert_eq!(look(&pc.programs(&[]), Kind::Own).state, State::Missing);
        assert_eq!(look(&scoped(bench().0, NEWER), Kind::Snap).state, State::Never);
    }

    #[test]
    fn the_flatpak_has_its_own() {
        // the one of the system is of no use to it
        let (pc, _folder) = bench();
        let pc = scoped(pc, NEWER);
        let arch = std::env::consts::ARCH;
        pc.put(
            "/var/lib/flatpak/app/com.valvesoftware.Steam/current/active/metadata",
            format!("[Application]\nname=com.valvesoftware.Steam\nruntime=org.freedesktop.Platform/{arch}/26.08\n"),
        );
        let add_on =
            |branch: &str| format!("/var/lib/flatpak/runtime/org.freedesktop.Platform.VulkanLayer.gamescope/{arch}/{branch}/active/metadata");
        assert_eq!(look(&pc, Kind::Flatpak).state, State::Missing);
        assert_eq!(look(&pc, Kind::Flatpak).add_on, "org.freedesktop.Platform.VulkanLayer.gamescope//26.08");
        pc.put(&add_on("25.08"), "");
        assert_eq!(look(&pc, Kind::Flatpak).state, State::Missing, "for another version of its runtime");
        pc.put(&add_on("26.08"), "");
        let scope = look(&pc, Kind::Flatpak);
        assert!(scope.state == State::Here && scope.knows("--anything") && scope.filters.is_empty());
        assert_eq!(scope.screen, Some((2560, 1440)));
        // the numbers of MangoHud are in another add-on
        assert!(!scope.overlay);
        let said = Wish { overlay: true, ..wish() }.words(&scope).unwrap_err();
        assert!(said.contains("flatpak install flathub org.freedesktop.Platform.VulkanLayer.MangoHud//26.08"), "{said}");
        pc.put(&add_on("26.08").replace("gamescope", "MangoHud"), "");
        assert!(look(&pc, Kind::Flatpak).overlay);
    }

    #[test]
    fn the_largest_display_that_is_on() {
        let (pc, _folder) = bench();
        let plug = |name: &str, status: &str, enabled: &str, modes: &str| {
            for (file, text) in [("status", status), ("enabled", enabled), ("modes", modes)] {
                pc.put(&format!("/sys/class/drm/card1-{name}/{file}"), format!("{text}\n"));
            }
        };
        assert_eq!(screen(&pc), None);
        plug("DP-1", "connected", "enabled", "1920x1080\n1280x720");
        plug("DP-2", "connected", "enabled", "2560x1440\n1920x1080");
        plug("DP-3", "disconnected", "disabled", "");
        plug("HDMI-A-1", "connected", "disabled", "3840x2160");
        plug("HDMI-A-2", "connected", "enabled", "1920x1080i");
        assert_eq!(screen(&pc), Some((2560, 1440)));
    }

    /// The panels of handhelds stand upright, and the desktop turns the picture.
    #[test]
    fn a_panel_that_stands_upright() {
        for (name, modes, right) in [("eDP-1", "800x1280", (1280, 800)), ("DSI-1", "1600x2560", (2560, 1600)), ("DP-1", "1080x1920", (1080, 1920))] {
            let (pc, _folder) = bench();
            for (file, text) in [("status", "connected"), ("enabled", "enabled"), ("modes", modes)] {
                pc.put(&format!("/sys/class/drm/card1-{name}/{file}"), format!("{text}\n"));
            }
            assert_eq!(screen(&pc), Some(right), "{name}");
        }
    }

    /// What it leaves undone without a word, by the way in which it talks to the desktop.
    #[test]
    fn what_does_nothing_in_this_session() {
        let all: Vec<String> = ["-r", "60", "-o", "10", "--hdr-enabled", "--adaptive-sync", "-g"].map(String::from).into();
        let with = |more: &[&str]| all.iter().cloned().chain(more.iter().map(|word| word.to_string())).collect::<Vec<_>>();
        for (wayland, more, right) in [
            (Some(true), &[][..], &["At most in the background", "The game gets all keys, also Super"][..]),
            (Some(false), &[], &["HDR", "Variable refresh rate"]),
            (None, &[], &[]),
            (Some(true), &["--backend", "sdl"], &["HDR", "Variable refresh rate"]),
            (Some(true), &["--backend=drm"], &[]),
            (Some(false), &["--backend", "wayland"], &["At most in the background", "The game gets all keys, also Super"]),
        ] {
            assert_eq!(in_vain(&with(more), &Scope { wayland, ..here() }).1, right, "{wayland:?} {more:?}");
        }
        // the same limit as in front is no wish of its own
        let same: Vec<String> = ["-r", "60", "-o", "60"].map(String::from).into();
        assert_eq!(in_vain(&same, &Scope { wayland: Some(true), ..here() }), (true, vec![]));
        let (pc, _folder) = bench();
        let of = |pc: Pc| look(&scoped(pc, NEWER), Kind::Own).wayland;
        assert_eq!(of(pc.clone()), None);
        assert_eq!(of(pc.clone().with_env("DISPLAY", ":0")), Some(false));
        assert_eq!(of(pc.with_env("DISPLAY", ":0").with_env("WAYLAND_DISPLAY", "wayland-0")), Some(true));
    }

    #[test]
    fn what_was_filled_in_as_options() {
        for (wish, right) in [
            (wish(), "-f"),
            (Wish::default(), ""),
            (Wish { screen: "2560x1440".into(), ..wish() }, "-W 2560 -H 1440 -f"),
            (Wish { screen: " 3840 × 2160 ".into(), game: "1920X1080".into(), ..wish() }, "-W 3840 -H 2160 -w 1920 -h 1080 -f"),
            (Wish { most: "120".into(), idle: " 30 ".into(), window: Window::Bare, ..wish() }, "-r 120 -o 30 -b"),
            // by itself, it has no limit in the background
            (Wish { most: "60".into(), ..wish() }, "-r 60 -o 60 -f"),
            (Wish { idle: "10".into(), ..wish() }, "-o 10 -f"),
            (Wish { scaler: "integer".into(), filter: "nearest".into(), ..wish() }, "-f -S integer -F nearest"),
            (Wish { filter: "fsr".into(), sharpness: "5".into(), ..wish() }, "-f -F fsr --sharpness 5"),
            // only some of them can be sharpened
            (Wish { filter: "nearest".into(), sharpness: "5".into(), ..wish() }, "-f -F nearest"),
            (Wish { hdr: true, sync: true, mouse: true, keys: true, ..wish() }, "-f --hdr-enabled --adaptive-sync --force-grab-cursor -g"),
            (Wish { more: "--backend sdl  --display-index 1".into(), ..wish() }, "-f --backend sdl --display-index 1"),
            (Wish { more: "-s1.5 --rt --cursor='/a b.png' -ec".into(), ..wish() }, "-f -s1.5 --rt --cursor='/a b.png' -ec"),
            // as it can be copied from a website
            (Wish { more: "--backend\u{a0}sdl\u{200b}".into(), ..wish() }, "-f --backend sdl"),
            (Wish { more: "-w 1280 -h 720".into(), ..wish() }, "-f -w 1280 -h 720"),
            (Wish { more: "-h 720 --backend=auto".into(), ..wish() }, "-f -h 720 --backend=auto"),
        ] {
            assert_eq!(said(&wish), right, "{wish:?}");
        }
        for (wish, why) in [
            (Wish { screen: "2560".into(), ..wish() }, "such as 2560x1440"),
            (Wish { game: "0x0".into(), ..wish() }, "such as 2560x1440"),
            (Wish { screen: "99999x10".into(), ..wish() }, "such as 2560x1440"),
            (Wish { most: "59.94".into(), ..wish() }, "whole number"),
            (Wish { idle: "0".into(), ..wish() }, "whole number"),
            (Wish { filter: "fsr".into(), sharpness: "21".into(), ..wish() }, "from 0"),
            (Wish { more: "--nested".into(), ..wish() }, "doesn't know --nested"),
            (Wish { more: "-q".into(), ..wish() }, "doesn't know -q"),
            (Wish { more: "--rt mangohud".into(), ..wish() }, "“mangohud”"),
            (Wish { more: "sdl".into(), ..wish() }, "“sdl”"),
            (Wish { more: "--rt -- env".into(), ..wish() }, "“--”"),
            (Wish { more: "--backend".into(), ..wish() }, "--backend needs"),
            (Wish { more: "--rt; reboot".into(), ..wish() }, "Only options"),
            (Wish { more: "--cursor 'a".into(), ..wish() }, "Only options"),
            (Wish { more: "-x %command%".into(), ..wish() }, "Only options"),
            // twice, in two places
            (Wish { screen: "2560x1440".into(), more: "-W 1920".into(), ..wish() }, "-W 1920"),
            (Wish { hdr: true, more: "--hdr-enabled".into(), ..wish() }, "--hdr-enabled"),
            (Wish { more: "--fullscreen".into(), ..wish() }, "--fullscreen"),
            (Wish { more: "-eb".into(), ..wish() }, "-eb"),
            // it would end before the game begins
            (Wish { more: "--help".into(), ..wish() }, "With --help"),
            (Wish { more: "--rt --version".into(), ..wish() }, "With --version"),
            (Wish { more: "-w 1280".into(), ..wish() }, "-w also needs -h"),
            (Wish { more: "--output-width 1280".into(), ..wish() }, "-W also needs -H"),
            (Wish { more: "--backend foo".into(), ..wish() }, "--backend foo"),
            // its help calls that one so, but it doesn't know the name
            (Wish { more: "--vr-scrolls-speed 5".into(), ..wish() }, "--vr-scrolls-speed"),
            (Wish { more: "--vr-scroll-speed 5".into(), ..wish() }, "--vr-scroll-speed"),
            (Wish { more: "--mangoapp".into(), ..wish() }, "mangoapp"),
        ] {
            let said = said(&wish);
            assert!(said.starts_with("ERR") && said.contains(why), "{wish:?}: {said}");
        }
        // the program for the overlay is another one
        assert!(said(&Wish { overlay: true, ..wish() }).contains("mangoapp"));
        assert!(!here().overlay);
        let with = Scope { overlay: true, ..here() };
        assert_eq!(Wish { overlay: true, ..wish() }.words(&with).unwrap(), ["-f", "--mangoapp"]);
    }

    #[test]
    fn an_older_one_knows_less() {
        let old = Scope { filters: vec!["linear".into(), "fsr".into()], ..here() };
        let said = Wish { filter: "sgsr".into(), ..wish() }.words(&old).unwrap_err();
        assert!(said.contains("sgsr"), "{said}");
        let known = ["-f".to_string()].into();
        let said = Wish { sync: true, ..wish() }.words(&Scope { known, ..here() }).unwrap_err();
        assert!(said.contains("--adaptive-sync"), "{said}");
    }

    #[test]
    fn where_it_goes() {
        let new: Vec<String> = ["-f", "-r", "60"].map(String::from).into();
        for (old, right) in [
            ("", "gamescope -f -r 60 -- %command%"),
            ("%command%", "gamescope -f -r 60 -- %command%"),
            ("-novid", "gamescope -f -r 60 -- %command% -novid"),
            ("A=1 gamemoderun %command% -novid", "A=1 gamescope -f -r 60 -- gamemoderun %command% -novid"),
            ("gamescope -W 1920 -H 1080 -- mangohud %command%", "gamescope -f -r 60 -- mangohud %command%"),
            ("gamemoderun gamescope -b -- %command%", "gamemoderun gamescope -f -r 60 -- %command%"),
            ("A='x y' /usr/bin/gamescope -- %command%", "A='x y' /usr/bin/gamescope -f -r 60 -- %command%"),
            // it also works without the two dashes: whatever isn't an option starts the game
            ("gamescope -W 1920 -H 1080 -fg %command%", "gamescope -f -r 60 -- %command%"),
            ("gamescope -fW 1920 -H1080 mangohud %command%", "gamescope -f -r 60 -- mangohud %command%"),
            ("gamescope --filter=fsr --rt gamemoderun %command%", "gamescope -f -r 60 -- gamemoderun %command%"),
            ("gamescope --from-tomorrow 5 -- %command%", "gamescope -f -r 60 -- %command%"),
            ("gamescope %command%", "gamescope -f -r 60 -- %command%"),
            ("gamescope -f -r 60 -- %command%", "gamescope -f -r 60 -- %command%"),
        ] {
            let once = set(old, &new);
            assert_eq!(once.as_deref(), Ok(right), "{old}");
            assert_eq!(set(right, &new).as_deref(), Ok(right), "again");
        }
        assert_eq!(set("-novid", &[]).as_deref(), Ok("gamescope -- %command% -novid"));
        // inside of another command line
        for own in ["sh -c 'gamescope -f -- \"$@\"' -- %command%", "bash -c \"exec gamescope -- $0\" %command%"] {
            assert!(uses(own) && Wish::read(own).is_none(), "{own}");
            assert!(set(own, &new).unwrap_err().contains("only be replaced") && without(own).is_err(), "{own}");
        }
        assert!(!uses("env NAME='my gamescope-game' %command%") && !uses("%command% -x 'gamescope'"));
        assert!(set("cd /x && %command%", &new).unwrap_err().contains("only be replaced"));
        assert!(set("gamescope --from-tomorrow 5 mangohud %command%", &new).unwrap_err().contains("--from-tomorrow"));
    }

    #[test]
    fn the_overlay_is_there_once() {
        let new: Vec<String> = ["-f", "--mangoapp"].map(String::from).into();
        for (old, right) in [
            ("mangohud %command%", "gamescope -f --mangoapp -- %command%"),
            ("MANGOHUD=1 A=1 gamemoderun mangohud %command% -x", "A=1 gamescope -f --mangoapp -- gamemoderun %command% -x"),
            ("gamescope -b -- mangohud %command%", "gamescope -f --mangoapp -- %command%"),
            // with settings of its own, only the user knows
            ("mangohud --dlsym %command%", "gamescope -f --mangoapp -- %command%"),
            ("MANGOHUD=0 %command%", "MANGOHUD=0 gamescope -f --mangoapp -- %command%"),
            ("MANGOHUD=\"1\" %command%", "gamescope -f --mangoapp -- %command%"),
            ("env MANGOHUD='1' A=1 %command%", "gamescope -f --mangoapp -- env A=1 %command%"),
        ] {
            assert_eq!(set(old, &new).as_deref(), Ok(right), "{old}");
        }
    }

    #[test]
    fn without_it_again() {
        for (old, right) in [
            ("", ""),
            ("-novid", "-novid"),
            ("mangohud %command%", "mangohud %command%"),
            ("gamescope -f -- %command%", ""),
            ("gamescope -f -- %command% -novid", "-novid"),
            ("A=1 gamescope -f -- %command%", "A=1 %command%"),
            ("gamemoderun gamescope -f -- mangohud %command% -x 1", "gamemoderun mangohud %command% -x 1"),
            // nothing of it there, so not a word is touched
            ("a  b", "a  b"),
            ("cd /x && %command%", "cd /x && %command%"),
        ] {
            assert_eq!(without(old).as_deref(), Ok(right), "{old}");
        }
        assert!(without("cd /x && gamescope -f -- %command%").unwrap_err().contains("only be replaced"));
    }

    #[test]
    fn what_a_game_has() {
        for (old, there) in [("", false), ("-novid", false), ("gamescope -f -- %command%", true), ("x && gamescope %command%", true)] {
            assert_eq!(uses(old), there, "{old}");
        }
        assert_eq!(Wish::read("mangohud %command%"), None);
        assert_eq!(Wish::read("cd x && gamescope -f %command%"), None);
        let all = "gamescope -W 2560 -H 1440 -w 1920 -h 1080 -r 120 -o 30 -f -S fit -F fsr --sharpness 5 --hdr-enabled --adaptive-sync --mangoapp --force-grab-cursor -g --rt -- %command%";
        let wish = Wish::read(all).unwrap();
        assert_eq!((&*wish.screen, &*wish.game, &*wish.most, &*wish.idle, &*wish.more), ("2560x1440", "1920x1080", "120", "30", "--rt"));
        // the same limit in the background is what an empty field stands for
        let same = Wish::read("gamescope -r 60 -o 60 -- %command%").unwrap();
        assert_eq!((&*same.most, &*same.idle, &*same.more), ("60", "", ""));
        assert_eq!(set("", &wish.words(&Scope { overlay: true, ..here() }).unwrap()).as_deref(), Ok(all));
        // the same in other words
        let long = "gamescope --output-width=2560 --output-height 1440 --nested-width=1920 -h1080 --nested-refresh 120 -o30 --fullscreen --scaler=fit -Ffsr --fsr-sharpness=5 --hdr-enabled --adaptive-sync --mangoapp --force-grab-cursor --grab --rt %command%";
        assert_eq!(Wish::read(long).unwrap(), wish);
        // what the form has no place for stays as it is
        for (old, more) in [
            ("gamescope -h 720 -f -- %command%", "-h 720"),
            ("gamescope -e -s 1.5 -- %command%", "-e -s 1.5"),
            ("gamescope -r 59.94 -F best -S x -- %command%", "-r 59.94 -F best -S x"),
            ("gamescope -r 60 -r 30 -- %command%", "-r 60 -r 30"),
            ("gamescope --from-tomorrow 5 -- %command%", "--from-tomorrow 5"),
            ("gamescope -fe -- %command%", "-fe"),
            ("gamescope -f -b -- %command%", "-f -b"),
            ("gamescope --sharpness 5 -- %command%", "--sharpness 5"),
        ] {
            assert_eq!(Wish::read(old).unwrap().more, more, "{old}");
        }
        // with nothing filled in yet, it is as large as the display, and fills it
        let usual = Wish::usual(&here());
        assert_eq!((&*usual.screen, usual.window), ("2560x1440", Window::Full));
    }
}
