// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The PC and its system in a nutshell: the lines at the top of System Info, from the kernel to the font of the terminal.
//!
//! It only reads files and settings, and asks programs for their version. What can't be found out gets no line.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard};

use regex::Regex;
use serde_json::Value;

use crate::files::content;
use crate::hwinfo::{self, Facts, Page, Row, Screen, folder, joined, meminfo, name_of, number, text};
use crate::pc::{Pc, TOO_SLOW};
use crate::text::{human, without_escapes};
use crate::words::thousands;
use crate::{managers, system, tasks, word};

/// The programs of all window managers.
pub(crate) fn window_managers() -> impl Iterator<Item = &'static str> {
    MANAGERS.iter().map(|(program, ..)| *program)
}

/// These answer to --version and end.
const SHELLS: [&str; 10] = ["bash", "zsh", "fish", "ksh", "mksh", "tcsh", "nu", "elvish", "xonsh", "pwsh"];

/// The program of a window manager, how it is called, and whether it can be asked for its version.
const MANAGERS: [(&str, &str, bool); 39] = [
    ("kwin_wayland", "KWin", true),
    ("kwin_x11", "KWin", true),
    ("deepin-kwin_wayland", "Deepin KWin", false),
    ("deepin-kwin_x11", "Deepin KWin", false),
    ("ukui-kwin_wayland", "UKUI KWin", false),
    ("ukui-kwin_x11", "UKUI KWin", false),
    ("gnome-shell", "Mutter", false),
    ("cinnamon", "Muffin", false),
    ("xfwm4", "Xfwm4", true),
    ("marco", "Marco", false),
    ("sway", "Sway", true),
    ("Hyprland", "Hyprland", true),
    ("niri", "niri", true),
    ("river", "River", false),
    ("labwc", "labwc", true),
    ("wayfire", "Wayfire", false),
    ("weston", "Weston", true),
    ("cosmic-comp", "COSMIC", false),
    ("gala", "Gala", false),
    ("budgie-wm", "Budgie WM", false),
    ("openbox", "Openbox", true),
    ("i3", "i3", true),
    ("bspwm", "bspwm", false),
    ("awesome", "awesome", false),
    ("dwm", "dwm", false),
    ("dwl", "dwl", false),
    ("qtile", "Qtile", false),
    ("xmonad", "xmonad", false),
    ("herbstluftwm", "herbstluftwm", false),
    ("fluxbox", "Fluxbox", false),
    ("icewm", "IceWM", false),
    ("enlightenment", "Enlightenment", false),
    ("miriway", "Miriway", false),
    ("mango", "mango", false),
    ("hikari", "hikari", false),
    ("cage", "Cage", false),
    ("metacity", "Metacity", false),
    ("compiz", "Compiz", false),
    ("fvwm3", "FVWM", false),
];

/// What a session calls itself, the name of that desktop, and the command that says its version.
const DESKTOPS: [(&str, &str, &[&str]); 14] = [
    ("KDE", "KDE Plasma", &["plasmashell", "--version"]),
    ("GNOME", "GNOME", &["gnome-shell", "--version"]),
    ("X-Cinnamon", "Cinnamon", &["cinnamon", "--version"]),
    ("XFCE", "Xfce", &["xfce4-session", "--version"]),
    ("MATE", "MATE", &["mate-session", "--version"]),
    ("LXQt", "LXQt", &["lxqt-session", "-v"]),
    ("Budgie", "Budgie", &["budgie-desktop", "--version"]),
    ("COSMIC", "COSMIC", &["cosmic-comp", "--version"]),
    ("LXDE", "LXDE", &[]),
    ("Pantheon", "Pantheon", &[]),
    ("Deepin", "Deepin", &[]),
    ("DDE", "Deepin", &[]),
    ("UKUI", "UKUI", &[]),
    ("Enlightenment", "Enlightenment", &[]),
];

/// The program of a terminal, its name, and whether "--version" only prints it. Others could open a window instead.
const TERMINALS: [(&str, &str, bool); 25] = [
    ("konsole", "Konsole", true),
    ("terminator", "Terminator", true),
    ("gnome-terminal", "GNOME Terminal", true),
    ("ptyxis", "Ptyxis", true),
    ("kgx", "GNOME Console", false),
    ("kitty", "kitty", true),
    ("alacritty", "Alacritty", true),
    ("foot", "foot", true),
    ("wezterm", "WezTerm", true),
    ("ghostty", "Ghostty", true),
    ("xfce4-terminal", "Xfce Terminal", true),
    ("tilix", "Tilix", true),
    ("lxterminal", "LXTerminal", true),
    ("qterminal", "QTerminal", true),
    ("mate-terminal", "MATE Terminal", true),
    ("terminology", "Terminology", false),
    ("tilda", "Tilda", false),
    ("guake", "Guake", false),
    ("yakuake", "Yakuake", false),
    ("cosmic-term", "COSMIC Terminal", false),
    ("deepin-terminal", "Deepin Terminal", false),
    ("rio", "Rio", false),
    ("urxvt", "rxvt", false),
    ("st", "st", false),
    ("xterm", "XTerm", false),
];

/// Terminals whose process has another name than their program.
const PROCESSES: [(&str, &str); 6] = [
    ("gnome-terminal-server", "gnome-terminal"),
    ("ptyxis-agent", "ptyxis"),
    ("wezterm-gui", "wezterm"),
    ("urxvtd", "urxvt"),
    ("footclient", "foot"),
    ("gnome-console", "kgx"),
];

/// Where the package systems keep their lists. One without a list isn't asked: "pacman" can also be the game, and Debian's rpm would make a new
/// list in the home folder.
const DATABASES: [(&str, &[&str]); 5] = [
    ("rpm", &["/usr/lib/sysimage/rpm", "/usr/share/rpm", "/var/lib/rpm"]),
    ("dpkg", &["/var/lib/dpkg"]),
    ("pacman", &["/var/lib/pacman/local"]),
    ("apk", &["/usr/lib/apk/db", "/lib/apk/db"]),
    ("xbps", &["/var/db/xbps"]),
];

/// The version in what a program says about itself. "" when it isn't there.
fn version_of(pc: &Pc, command: &[&str]) -> String {
    static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9]+(?:\.[0-9]+)+").expect("a good pattern"));
    if command.is_empty() {
        return String::new();
    }
    VERSION.find(&pc.run_for(10.0, command).1).map(|m| m.as_str().into()).unwrap_or_default()
}

/// What files of settings say, by heading and name.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings(pub HashMap<String, HashMap<String, String>>);

impl Settings {
    pub fn get(&self, section: &str, name: &str) -> Option<&str> {
        self.0.get(section)?.get(name).map(String::as_str)
    }

    /// The same, with "" for what isn't there.
    pub(crate) fn word(&self, section: &str, name: &str) -> &str {
        self.get(section, name).unwrap_or_default()
    }
}

/// What the files say under their headings. The first that has something wins.
pub fn sections(files: &[PathBuf]) -> Settings {
    let mut found = Settings::default();
    for file in files {
        let mut section = String::new();
        let text = content(file, 1 << 20).unwrap_or_default();
        for line in String::from_utf8_lossy(&text).lines() {
            if let Some(heading) = line.trim().strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = heading.into();
            } else if let Some((key, value)) = line.split_once('=').filter(|_| !line.trim_start().starts_with('#')) {
                let key = key.trim().split('[').next().unwrap_or_default();
                found.0.entry(section.clone()).or_default().entry(key.into()).or_insert_with(|| value.trim().into());
            }
        }
    }
    found
}

/// A file of settings as KDE and GTK write it: what the user chose, then what comes with the desktop.
pub fn settings_file(pc: &Pc, name: &str) -> Settings {
    let home = pc.config_home();
    sections(&[home.join(name), home.join("kdedefaults").join(name), pc.path("/etc/xdg").join(name)])
}

/// Programs that hung once, by the PC they are on. Waiting again for each further question would take minutes.
fn hung() -> MutexGuard<'static, BTreeSet<(PathBuf, String)>> {
    static HUNG: Mutex<BTreeSet<(PathBuf, String)>> = Mutex::new(BTreeSet::new());
    HUNG.lock().unwrap_or_else(|e| e.into_inner())
}

/// Did this program hang before?
pub fn silent(pc: &Pc, program: &str) -> bool {
    hung().contains(&(pc.root.clone(), program.into()))
}

/// Remembers that this program hung.
pub fn keep_silent(pc: &Pc, program: &str) {
    hung().insert((pc.root.clone(), program.into()));
}

/// Gives them all another chance.
pub fn ask_again(pc: &Pc) {
    hung().retain(|(root, _)| *root != pc.root);
}

fn asked(pc: &Pc, command: &[&str]) -> Option<String> {
    let program = command.first()?;
    if silent(pc, program) {
        return None;
    }
    let (code, out) = pc.run_for(2.0, command);
    if code == TOO_SLOW {
        keep_silent(pc, program);
    }
    (code == 0).then_some(out)
}

/// A setting of GNOME and its relatives. "" when there is none.
pub fn setting(pc: &Pc, schema: &str, key: &str) -> String {
    asked(pc, &["gsettings", "get", schema, key]).map(|out| out.trim().trim_matches(['\'', '"']).into()).unwrap_or_default()
}

/// KDE writes "Noto Sans,10,-1,5,…", GTK writes "Cantarell 11".
fn font(value: &str) -> String {
    if let Some((name, rest)) = value.split_once(',') {
        return format!("{}, {} pt", name.trim(), rest.split(',').next().unwrap_or_default().trim());
    }
    match value.rsplit_once(' ') {
        Some((name, size)) if size.starts_with(|c: char| c.is_ascii_digit()) && size.parse::<f64>().is_ok() => format!("{name}, {size} pt"),
        _ => value.into(),
    }
}

// ---------- one function for each line ---------------------------------------------------------

/// How many are installed, for every package system there is.
pub fn packages(pc: &Pc) -> String {
    let mut counts: Vec<(&str, usize)> = vec![];
    for (title, places) in DATABASES {
        let Some(place) = places.iter().find(|p| !pc.list(p).is_empty()) else { continue };
        let command: &[&str] = match title {
            "rpm" => &["rpm", "--dbpath", place, "-qa"],
            "dpkg" => &["dpkg-query", "-f", "${db:Status-Abbrev}\\n", "-W"],
            "pacman" => &["pacman", "-Qq"],
            "apk" => &["apk", "info"],
            _ => &["xbps-query", "-l"],
        };
        let (code, out) = pc.run(command);
        // Debian also lists removed ones whose settings are still there
        let there = |line: &&str| title != "dpkg" || line.as_bytes().get(1) == Some(&b'i');
        counts.push((title, if code == 0 { out.lines().filter(there).count() } else { 0 }));
    }
    let inside = |place: &Path| folder(place).iter().filter(|p| p.is_dir()).count();
    counts.push(("emerge", pc.list("/var/db/pkg").iter().map(|p| inside(p)).sum()));
    let shared = pc.path(pc.env("FLATPAK_SYSTEM_DIR").unwrap_or("/var/lib/flatpak".into()));
    for (title, base) in [(word!("Flatpak, for everyone"), shared), (word!("Flatpak, for you"), pc.data_home().join("flatpak"))] {
        counts.push((title, inside(&base.join("app")) + inside(&base.join("runtime"))));
    }
    let snaps = |place: &str| pc.list(place).iter().filter(|p| p.join("current").is_symlink()).count();
    let mut places = ["/snap", "/var/lib/snapd/snap"].into_iter();
    counts.push(("Snap", places.find_map(|place| Some(snaps(place)).filter(|n| *n > 0)).unwrap_or(0)));
    counts.push(("Homebrew", inside(&pc.path("/home/linuxbrew/.linuxbrew/Cellar"))));
    joined(counts.iter().filter(|(_, n)| *n > 0).map(|(title, n)| format!("{} ({title})", thousands(*n as i128))), ", ")
}

/// The name of the user and the program of their shell. The list has the users of this PC; those of a company's network only the system knows.
fn user(pc: &Pc) -> Option<(String, String)> {
    let listed = pc.read("/etc/passwd").unwrap_or_default().lines().find_map(|line| {
        let parts: Vec<&str> = line.split(':').collect();
        let [name, _, uid, _, _, _, shell] = parts[..] else { return None };
        (uid.parse() == Ok(pc.uid)).then(|| (name.into(), shell.into()))
    });
    listed.or_else(|| {
        let known = nix::unistd::User::from_uid(pc.uid.into()).ok()?.filter(|_| pc.root == Path::new("/"))?;
        Some((known.name, known.shell.to_string_lossy().into_owned()))
    })
}

pub fn shell(pc: &Pc) -> String {
    let path = pc.env("SHELL").or_else(|| Some(user(pc)?.1)).unwrap_or_default();
    let name = name_of(Path::new(&path));
    let version = if SHELLS.contains(&name.as_str()) { version_of(pc, &[&path, "--version"]) } else { String::new() };
    joined([name, version], " ")
}

pub fn desktop(pc: &Pc) -> String {
    let session = pc.env("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let known = session.split(':').find_map(|word| DESKTOPS.iter().find(|(id, ..)| *id == word));
    known.map_or_else(|| session.replace(':', ", "), |(_, name, command)| joined([(*name).into(), version_of(pc, command)], " "))
}

/// NixOS starts most programs through a script, and the real one is called ".konsole-wrapped". Linux cuts that to 15 letters.
fn plain(name: &str) -> &str {
    let Some(real) = name.strip_prefix('.') else { return name };
    match real.rsplit_once('-') {
        Some((first, last)) if !first.is_empty() && !last.is_empty() && "wrapped".starts_with(last) => first,
        _ => real,
    }
}

/// The names of the user's own programs, the oldest first.
pub fn running(pc: &Pc) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let processes = folder(&pc.path("/proc")).into_iter().filter(|p| name_of(p).bytes().all(|b| b.is_ascii_digit()));
    let own = processes.filter(|p| p.metadata().is_ok_and(|m| m.uid() == pc.uid));
    own.map(|p| plain(&text(&p.join("comm"))).to_string()).filter(|name| !name.is_empty() && seen.insert(name.clone())).collect()
}

pub fn window_manager(pc: &Pc, programs: &[String]) -> String {
    let name = MANAGERS.iter().find(|(program, ..)| programs.iter().any(|p| managers::one_of(&[program], p))).map(|(program, name, askable)| {
        let version = if *askable { version_of(pc, &[program, "--version"]) } else { String::new() };
        joined([(*name).into(), version], " ")
    });
    let kind = match pc.env("XDG_SESSION_TYPE").as_deref() {
        Some("wayland") => "Wayland",
        Some("x11") => "X11",
        _ => "",
    };
    match name {
        Some(name) if !kind.is_empty() => format!("{name} ({kind})"),
        Some(name) => name,
        None => kind.into(),
    }
}

/// The theme, as far as the desktop and the two kinds of apps, Qt and GTK, say it.
pub struct Look<'a> {
    pc: &'a Pc,
    pub kde: bool,
    pub xfce: bool,
    /// GNOME, and those that keep their settings in the same way.
    pub gnome: bool,
    /// Where these keep the look of apps.
    pub schema: &'static str,
    windows: &'static str,
    pub(crate) globals: Settings,
    gtk: Settings,
}

impl<'a> Look<'a> {
    pub fn new(pc: &'a Pc) -> Look<'a> {
        const LIKE_GNOME: [&str; 10] = ["GNOME", "UNITY", "BUDGIE", "PANTHEON", "COSMIC", "DEEPIN", "DDE", "UKUI", "X-CINNAMON", "MATE"];
        let session = pc.env("XDG_CURRENT_DESKTOP").unwrap_or_default().to_uppercase();
        let words: Vec<&str> = session.split(':').collect();
        let is = |name: &str| words.contains(&name);
        Look {
            pc,
            kde: is("KDE"),
            xfce: is("XFCE"),
            gnome: LIKE_GNOME.iter().any(|name| is(name)),
            schema: match () {
                _ if is("X-CINNAMON") => "org.cinnamon.desktop.interface",
                _ if is("MATE") => "org.mate.interface",
                _ => "org.gnome.desktop.interface",
            },
            windows: match words.first() {
                Some(&"X-CINNAMON") => "org.cinnamon.desktop.wm.preferences",
                Some(&"MATE") => "org.mate.Marco.general",
                _ => "org.gnome.desktop.wm.preferences",
            },
            globals: if is("KDE") { settings_file(pc, "kdeglobals") } else { Settings::default() },
            gtk: settings_file(pc, "gtk-3.0/settings.ini"),
        }
    }

    fn xfconf(&self, channel: &str, name: &str) -> String {
        asked(self.pc, &["xfconf-query", "-c", channel, "-p", name]).unwrap_or_default()
    }

    /// The file is what GTK reads without a desktop of its own; the others keep it in their settings.
    pub(crate) fn of_gtk(&self, key: &str, name: &str, xfce: &str) -> String {
        if self.xfce {
            return self.xfconf("xsettings", xfce);
        }
        let in_file = self.gtk.word("Settings", name);
        let file_first = self.kde || !self.gnome && self.pc.env("XDG_SESSION_TYPE").as_deref() == Some("x11");
        if file_first && !in_file.is_empty() {
            return in_file.into();
        }
        let chosen = setting(self.pc, self.schema, key);
        if chosen.is_empty() { in_file.into() } else { chosen }
    }

    /// What GTK's own file says about apps that have a dark side.
    pub(crate) fn wants_dark(&self) -> bool {
        ["1", "true"].contains(&self.gtk.word("Settings", "gtk-application-prefer-dark-theme").to_lowercase().as_str())
    }

    fn both(qt: String, gtk: String) -> String {
        match (qt.is_empty(), gtk.is_empty()) {
            (false, false) if qt != gtk => format!("{qt} (Qt), {gtk} (GTK)"),
            (true, _) => gtk,
            _ => qt,
        }
    }

    /// A setting of KDE. What was never changed isn't in any file.
    fn of_kde(&self, section: &str, name: &str, usual: &str) -> String {
        if self.kde { self.globals.get(section, name).unwrap_or(usual).into() } else { String::new() }
    }

    pub fn window(&self) -> String {
        if self.kde {
            let settings = settings_file(self.pc, "kwinrc");
            let theme = settings.word("org.kde.kdecoration2", "theme");
            return Some(theme.strip_prefix("__aurorae__svg__").unwrap_or(theme)).filter(|t| !t.is_empty()).unwrap_or("Breeze").into();
        }
        match () {
            _ if self.xfce => self.xfconf("xfwm4", "/general/theme"),
            _ if self.gnome => setting(self.pc, self.windows, "theme"),
            _ => String::new(),
        }
    }

    pub fn theme(&self) -> String {
        let style = self.of_kde("KDE", "widgetStyle", "Breeze");
        let mut letters = style.chars();
        let mut qt: String = letters.next().map(|c| c.to_uppercase().chain(letters).collect()).unwrap_or_default();
        let scheme = self.globals.word("General", "ColorScheme");
        if self.kde && !scheme.is_empty() {
            qt = format!("{qt}, colors {scheme}");
        }
        Self::both(qt, self.of_gtk("gtk-theme", "gtk-theme-name", "/Net/ThemeName"))
    }

    pub fn icons(&self) -> String {
        Self::both(self.of_kde("Icons", "Theme", "breeze"), self.of_gtk("icon-theme", "gtk-icon-theme-name", "/Net/IconThemeName"))
    }

    /// The names of the desktop's own theme and of one that is nearly always there.
    pub fn icon_themes(&self) -> Vec<String> {
        let is_lxqt = self.pc.env("XDG_CURRENT_DESKTOP").unwrap_or_default().to_uppercase().split(':').any(|name| name == "LXQT");
        let lxqt = if is_lxqt { settings_file(self.pc, "lxqt/lxqt.conf").word("General", "icon_theme").to_string() } else { String::new() };
        let own = [self.of_kde("Icons", "Theme", "breeze"), lxqt, self.of_gtk("icon-theme", "gtk-icon-theme-name", "/Net/IconThemeName")];
        let mut names: Vec<String> = own.into_iter().chain([if self.kde { "breeze" } else { "Adwaita" }.into()]).collect();
        names.retain(|name| !name.is_empty() && !name.contains('/') && !name.starts_with('.'));
        let mut seen = std::collections::HashSet::new();
        names.retain(|name| seen.insert(name.clone()));
        names
    }

    pub fn font(&self) -> String {
        let gtk = self.of_gtk("font-name", "gtk-font-name", "/Gtk/FontName");
        Self::both(font(&self.of_kde("General", "font", "Noto Sans,10")), font(&gtk))
    }

    pub fn pointer(&self) -> String {
        let (mut name, mut size) = if self.kde {
            let mouse = settings_file(self.pc, "kcminputrc");
            let get = |name: &str, usual: &str| mouse.get("Mouse", name).unwrap_or(usual).to_string();
            (get("cursorTheme", "breeze_cursors"), get("cursorSize", "24"))
        } else {
            let name = self.of_gtk("cursor-theme", "gtk-cursor-theme-name", "/Gtk/CursorThemeName");
            (name, self.of_gtk("cursor-size", "gtk-cursor-theme-size", "/Gtk/CursorThemeSize"))
        };
        for (value, variable) in [(&mut name, "XCURSOR_THEME"), (&mut size, "XCURSOR_SIZE")] {
            if value.is_empty() {
                *value = self.pc.env(variable).unwrap_or_default();
            }
        }
        let sized = !name.is_empty() && size.parse::<u32>().is_ok_and(|n| n > 0);
        if sized { format!("{name}, {size} px") } else { name }
    }
}

/// The program of the terminal with this process name, if it is one.
fn known(name: &str) -> Option<&'static str> {
    let cut = |long: &str| long.get(..15).unwrap_or(long) == name; // as Linux cuts names
    let name = PROCESSES.iter().find(|(process, _)| *process == name || cut(process)).map_or(name, |(_, program)| program);
    TERMINALS.iter().map(|(program, ..)| *program).find(|program| *program == name)
}

/// The program name of the terminal that this app was started in, else one that runs, the chosen one, or the first that is installed.
pub fn terminal(pc: &Pc, programs: &[String]) -> Option<&'static str> {
    terminal_above(pc, std::os::unix::process::parent_id() as i32, programs)
}

fn terminal_above(pc: &Pc, mut pid: i32, programs: &[String]) -> Option<&'static str> {
    let of_file = |path: &str| known(&name_of(Path::new(path)));
    let mut seen = BTreeSet::new();
    while pid > 1 && seen.insert(pid) {
        let Some(t) = tasks::read_stat(pc, pid) else { break };
        let line = pc.read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        if let Some(found) = known(plain(&t.name)).or_else(|| of_file(line.split('\0').next()?)) {
            return Some(found);
        }
        pid = t.parent;
    }
    if let Some(found) = programs.iter().find_map(|name| known(name)) {
        return Some(found);
    }
    let filled = |text: String| Some(text).filter(|t| !t.is_empty());
    let chosen = filled(settings_file(pc, "kdeglobals").word("General", "TerminalApplication").into())
        .or_else(|| filled(setting(pc, "org.gnome.desktop.default-applications.terminal", "exec")))
        .or_else(|| pc.env("TERMINAL"))
        .and_then(|command| of_file(command.split_whitespace().next()?));
    let alternative = pc.path("/etc/alternatives/x-terminal-emulator").canonicalize().ok();
    let alternative = alternative.and_then(|file| known(name_of(&file).trim_end_matches(".wrapper")));
    chosen.into_iter().chain(alternative).chain(TERMINALS.iter().map(|(program, ..)| *program)).find(|program| pc.have(program))
}

/// The first thing in a file that fits the pattern, without quotes. "" when there is none.
fn found_in(path: &Path, pattern: &str) -> String {
    let text = text(path);
    let found = Regex::new(pattern).ok().and_then(|p| p.captures(&text)).and_then(|m| m.get(1));
    found.map(|m| m.as_str().trim().trim_matches(['"', '\'']).into()).unwrap_or_default()
}

pub fn terminal_font(pc: &Pc, name: &str) -> String {
    let base = pc.config_home();
    let system = || font(&setting(pc, "org.gnome.desktop.interface", "monospace-font-name"));
    let sized = |family: String, size: &str| joined([family, if size.is_empty() { String::new() } else { format!("{size} pt") }], ", ");
    let two = |file: &str, family: &str, size: &str| sized(found_in(&base.join(file), family), &found_in(&base.join(file), size));
    match name {
        "konsole" => {
            let settings = settings_file(pc, "konsolerc");
            let profile = settings.word("Desktop Entry", "DefaultProfile");
            let mut own = String::new();
            if !profile.is_empty() && !profile.contains('/') {
                own = found_in(&pc.data_home().join("konsole").join(profile), r"(?m)^Font=(.*)$");
            }
            if own.is_empty() {
                own = settings_file(pc, "kdeglobals").word("General", "fixed").into();
            }
            if own.is_empty() { "Hack, 10 pt".into() } else { font(&own) } // KDE's own font for this
        }
        "terminator" => {
            let config = text(&base.join("terminator/config"));
            let profile = config.lines().map(str::trim).skip_while(|line| *line != "[[default]]").skip(1);
            let own: HashMap<&str, &str> =
                profile.take_while(|line| !line.starts_with('[')).filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim(), v.trim())).collect();
            match own.get("font") {
                Some(chosen) if own.get("use_system_font").is_some_and(|v| v.starts_with("False")) => font(chosen),
                _ => system(),
            }
        }
        "gnome-terminal" => {
            let profile = setting(pc, "org.gnome.Terminal.ProfilesList", "default");
            let own = format!("org.gnome.Terminal.Legacy.Profile:/org/gnome/terminal/legacy/profiles:/:{profile}/");
            let chosen = !profile.is_empty() && setting(pc, &own, "use-system-font") == "false";
            if chosen { font(&setting(pc, &own, "font")) } else { system() }
        }
        "ptyxis" if setting(pc, "org.gnome.Ptyxis", "use-system-font") == "false" => font(&setting(pc, "org.gnome.Ptyxis", "font-name")),
        "ptyxis" | "kgx" | "tilix" => system(),
        "xfce4-terminal" => {
            let (code, out) = pc.run_for(5.0, ["xfconf-query", "-c", "xfce4-terminal", "-p", "/font-name"]);
            font(&if code == 0 { out } else { found_in(&base.join("xfce4/terminal/terminalrc"), r"(?m)^FontName=(.*)$") })
        }
        "kitty" => two("kitty/kitty.conf", r"(?m)^\s*font_family\s+(.+)$", r"(?m)^\s*font_size\s+(\S+)"),
        "ghostty" => two("ghostty/config", r"(?m)^\s*font-family\s*=\s*(.+)$", r"(?m)^\s*font-size\s*=\s*(\S+)"),
        "alacritty" => {
            let family = r#"(?m)^\s*(?:normal\s*=\s*\{.*?)?family\s*=\s*"([^"]+)""#;
            two("alacritty/alacritty.toml", family, r"(?m)^\s*size\s*=\s*([0-9.]+)")
        }
        "foot" => {
            let all = found_in(&base.join("foot/foot.ini"), r"(?m)^\s*font\s*=\s*([^,\n]+)");
            let (family, size) = all.split_once(":size=").unwrap_or((&all, ""));
            sized(family.into(), size.split(':').next().unwrap_or_default())
        }
        _ => String::new(),
    }
}

/// Size and use of a file system. None: it isn't there any more.
fn room(place: &Path) -> Option<(u64, u64)> {
    let s = nix::sys::statvfs::statvfs(place).ok()?;
    let size = s.fragment_size();
    let used = s.blocks().saturating_sub(s.blocks_free());
    Some((s.blocks().saturating_mul(size), used.saturating_mul(size)))
}

/// Every file system on a real disk once, also when parts of it are mounted in several places: where it is, and how full.
pub fn disks(pc: &Pc) -> Vec<(String, String)> {
    disks_with(pc, &mut |place| room(&pc.path(place)))
}

fn disks_with(pc: &Pc, room: &mut dyn FnMut(&str) -> Option<(u64, u64)>) -> Vec<(String, String)> {
    const INSIDE: [&str; 5] = ["/boot", "/efi", "/snap", "/var/lib/docker", "/var/lib/containers"];
    let mut found: BTreeMap<String, (String, String)> = BTreeMap::new();
    for line in pc.read("/proc/self/mountinfo").unwrap_or_default().lines() {
        let Some((left, right)) = line.split_once(" - ") else { continue };
        let (Some(place), Some((kind, rest))) = (left.split(' ').nth(4), right.split_once(' ')) else { continue };
        let (place, source) = (without_escapes(place), rest.split(' ').next().unwrap_or_default());
        // Others aren't on a disk of this PC. A dead network drive would never answer
        let real = source.starts_with("/dev/") && !source.starts_with("/dev/loop") || kind == "zfs";
        let part = INSIDE.iter().any(|x| Path::new(&place).starts_with(x));
        if !real || part || matches!(kind, "squashfs" | "iso9660" | "erofs") {
            continue;
        }
        let better = found.get(source).is_none_or(|(before, _)| place == "/" || before != "/" && place.len() < before.len());
        if better {
            found.insert(source.into(), (place, kind.into()));
        }
    }
    let mut places: Vec<(String, String)> = found.into_values().collect();
    places.sort();
    let shown = |(place, kind): (String, String)| {
        let (whole, used) = room(&place)?;
        let share = share(used, whole)?;
        Some((place, format!("{share}, {kind}")))
    };
    places.into_iter().filter_map(shown).collect()
}

/// In the local network, for the adapters that lead out of the PC: their names and addresses.
pub fn addresses(pc: &Pc) -> Vec<(String, String)> {
    let routes = pc.run_for(5.0, ["ip", "route", "show", "default"]).1;
    let adapter = |line: &str| line.strip_prefix("default ")?.split_whitespace().skip_while(|word| *word != "dev").nth(1).map(String::from);
    let mut names: Vec<String> = vec![];
    for name in routes.lines().filter_map(adapter) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let said: Value = serde_json::from_str(&pc.run_for(10.0, ["ip", "-j", "addr"]).1).unwrap_or_default();
    let address = |a: &Value| (a["family"] == "inet").then(|| Some(format!("{}/{}", a["local"].as_str()?, a["prefixlen"].as_u64()?)))?;
    let of = |name: &String| {
        let card = said.as_array()?.iter().find(|card| card["ifname"] == name.as_str())?;
        Some((name.clone(), joined(card["addr_info"].as_array().into_iter().flatten().filter_map(address), ", ")))
    };
    names.iter().filter_map(of).collect()
}

/// "12.2 GB of 31.2 GB (38%)"
fn share(used: u64, whole: u64) -> Option<String> {
    let percent = (u128::from(used) * 100).checked_div(whole.into())?;
    Some(format!("{} of {} ({percent}%)", human(used), human(whole)))
}

// ---------- all of it ---------------------------------------------------------------------------

/// The first row with this name that says something.
fn value<'a>(page: Option<&&'a Page>, name: &str) -> &'a str {
    let rows = page.into_iter().flat_map(|p| &p.sections).flat_map(|s| &s.rows);
    rows.into_iter().find(|r| r.name == name && r.value != hwinfo::NONE).map(|r| r.value.as_str()).unwrap_or_default()
}

/// The PC as its maker calls it, or its board for one that somebody put together.
fn model(board: &Page) -> String {
    let get = |name: &str| board.value(Some("PC"), name).unwrap_or_default();
    let (maker, model, version) = (get("Maker"), get("Model"), get("Version"));
    if model.is_empty() {
        return board.title.clone();
    }
    let maker = if model.starts_with(maker.split(' ').next().unwrap_or_default()) { "" } else { maker };
    joined([maker, model, if version == model { "" } else { version }], " ")
}

fn display(page: &Page, screen: &Screen, several: bool) -> String {
    let name = page.title.replace(&format!(" ({})", screen.name), "");
    let size = value(Some(&page), "Size").rsplit(", ").next().unwrap_or_default();
    joined(
        [
            format!("{name}: {} x {}", screen.width, screen.height)
                + &if screen.hz > 0.0 { format!(" at {:.0} Hz", screen.hz) } else { String::new() },
            size.into(),
            if matches!(screen.scale, 0.0 | 1.0) { String::new() } else { format!("scale {:.0}%", screen.scale * 100.0) },
            if value(Some(&page), "HDR").starts_with("enabled") { word!("HDR on").into() } else { String::new() },
            if screen.main == Some(true) && several { "main display".into() } else { String::new() },
        ],
        ", ",
    )
}

fn processor(page: &Page) -> String {
    let get = |name: &str| value(Some(&page), name);
    let most = get("Highest (boost)").strip_suffix(" MHz").and_then(|n| n.replace(',', "").parse::<f64>().ok());
    let cores = if get("Cores").parse::<u32>().is_ok() { format!("{} cores, {} threads", get("Cores"), get("Threads")) } else { String::new() };
    joined([page.title.clone(), cores, most.map(|n| format!("up to {:.2} GHz", n / 1000.0)).unwrap_or_default()], ", ")
}

fn graphics(page: &Page) -> String {
    let reported = || page.value(Some("Video memory usage"), "Total")?.strip_suffix(" MiB")?.parse::<u64>().ok().map(|n| human(n << 20));
    let memory = Some(value(Some(&page), "Video memory")).filter(|m| !m.is_empty()).map(String::from).or_else(reported);
    joined([page.title.clone(), memory.unwrap_or_default()], ", ")
}

/// pages: what the rest of System Info found out already.
pub fn rows(pc: &Pc, pages: &[Page], facts: &Facts) -> Vec<Row> {
    let mut out = hwinfo::Section::new("");
    let of = |group: &'static str| pages.iter().filter(move |p| p.group == group);
    out.add_private("Signed in as", account(pc));
    out.add("System", format!("{}, {}", facts.system.name, hwinfo::architecture()));
    out.add("PC model", of("Motherboard").next().map(model));
    out.add("Kernel", format!("Linux {}", system::kernel(pc)));
    out.add("Running for", value(of("System").next().as_ref(), "Running for"));
    out.add("Packages", packages(pc));
    out.add("Shell", shell(pc));
    for page in of("Displays") {
        let screen = facts.screens.iter().find(|s| page.title.contains(&format!("({})", s.name)));
        out.add("Display", screen.map(|screen| display(page, screen, facts.screens.len() > 1)));
    }
    let (programs, look) = (running(pc), Look::new(pc));
    out.add("Desktop", desktop(pc));
    out.add("Window manager", window_manager(pc, &programs));
    out.add("Window theme", look.window());
    out.add("Theme", look.theme());
    out.add("Icons", look.icons());
    out.add("Font", look.font());
    out.add("Pointer", look.pointer());
    if let Some((program, name, askable)) = terminal(pc, &programs).and_then(|t| TERMINALS.iter().find(|(program, ..)| *program == t)) {
        let version = if *askable { version_of(pc, &[program, "--version"]) } else { String::new() };
        out.add("Terminal", joined([(*name).into(), version], " "));
        out.add("Terminal font", terminal_font(pc, program));
    }
    out.add("Processor", of("Processor").next().map(processor));
    for page in of("Graphics").filter(|p| p.title != "OpenGL and Vulkan") {
        out.add("Graphics", graphics(page));
    }
    let mem = meminfo(pc);
    let used = |whole: &str, free: &str| {
        let whole = *mem.get(whole)?;
        share(whole.saturating_sub(*mem.get(free)?), whole)
    };
    out.add("Memory", used("MemTotal", "MemAvailable"));
    out.add("Swap", used("SwapTotal", "SwapFree"));
    for (place, words) in disks(pc) {
        out.add(format!("Disk ({place})"), words);
    }
    for (name, address) in addresses(pc) {
        out.add_private(format!("Local address ({name})"), address);
    }
    let mut plugged = false; // a laptop has one entry for each of its sockets
    for p in folder(&pc.path("/sys/class/power_supply")) {
        let says = |file: &str| text(&p.join(file));
        match says("type").as_str() {
            "Battery" if says("scope") != "Device" && !name_of(&p).starts_with("hid-") => {
                out.add("Battery", number(&p.join("capacity")).map(|n| joined([format!("{n}%"), says("status")], ", ")));
            }
            "Mains" | "USB" => plugged |= says("online") == "1",
            _ => {}
        }
    }
    out.add("Power adapter", plugged.then_some("Plugged in"));
    out.add("Language", ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|name| pc.env(name)));
    out.rows
}

/// Who is signed in, and where: "alex@sample-pc"
pub fn account(pc: &Pc) -> String {
    let name = user(pc).map(|(name, _)| name).or_else(|| pc.env("USER")).unwrap_or_default();
    joined([name, hwinfo::node(pc)], "@")
}

/// The file with the logo of this system, which the system itself brings along.
pub fn logo(pc: &Pc) -> Option<PathBuf> {
    let release = system::os_release(pc);
    let get = |name: &str| release.get(name).cloned().unwrap_or_default();
    let id = get("ID");
    let names = [
        get("LOGO"),
        format!("distributor-logo-{id}"),
        format!("{id}-logo-icon"),
        format!("{id}-logo"),
        format!("{id}linux-logo"),
        "distributor-logo".into(),
    ];
    let icons = pc.list("/usr/share/icons/hicolor").into_iter().flat_map(|size| crate::pc::in_folder(&size));
    let places: Vec<PathBuf> = icons.chain([pc.path("/usr/share/pixmaps")]).collect();
    let pictures: Vec<PathBuf> = places.iter().flat_map(|place| crate::pc::in_folder(place)).collect();
    names.iter().filter(|name| !name.is_empty() && !name.contains('/')).find_map(|name| {
        let fits = |end: &str| end.starts_with('.') && (end.ends_with(".svg") || end.ends_with(".png"));
        let named = |p: &&PathBuf| name_of(p).strip_prefix(name.as_str()).is_some_and(fits);
        // A drawing, else the biggest picture
        let size = |p: &PathBuf| p.metadata().ok().filter(|m| m.is_file()).map(|m| (p.extension().is_some_and(|e| e == "svg"), m.len()));
        pictures.iter().filter(named).filter_map(|p| Some((size(p)?, p))).max_by_key(|(size, _)| *size).map(|(_, p)| p.clone())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hwinfo::{Reading, collect, fake, report};
    use crate::system::System;
    use crate::tasks::Task;

    const GB: u64 = 1 << 30;

    /// A PC with an empty home folder, and programs that answer what the test says: the first words of a command, and the output.
    struct Home {
        pc: Pc,
        _folder: tempfile::TempDir,
    }

    impl Home {
        fn new(answers: &[(&str, &str)]) -> Home {
            let folder = tempfile::tempdir().unwrap();
            let mut home = Home { pc: Pc::pretend(folder.path()), _folder: folder };
            home.say(answers);
            home
        }

        fn say(&mut self, answers: &[(&str, &str)]) {
            let list: Vec<(&str, i32, &str)> = answers.iter().map(|(command, out)| (*command, 0, *out)).collect();
            self.pc = self.pc.clone().programs(&list);
        }

        fn env(&mut self, name: &str, value: &str) {
            self.pc = self.pc.clone().with_env(name, value);
        }

        fn put(&self, path: &str, text: &str) {
            self.pc.put(&format!("/home/alex/{path}"), format!("{text}\n"));
        }

        fn look(&mut self, desktop: &str) -> [String; 5] {
            self.env("XDG_CURRENT_DESKTOP", desktop);
            let look = Look::new(&self.pc);
            [look.window(), look.theme(), look.icons(), look.font(), look.pointer()]
        }
    }

    #[test]
    fn kde() {
        let mut home = Home::new(&[]);
        let colours = "[General]\nColorScheme=BreezeDark\nfont=Inter,11,-1,5,50,0,0,0,0,0\n[Icons]\nTheme=Papirus\n[KDE]\nwidgetStyle=kvantum";
        home.put(".config/kdeglobals", colours);
        home.put(".config/kwinrc", "[org.kde.kdecoration2]\ntheme=__aurorae__svg__Nice");
        home.put(".config/kcminputrc", "[Mouse]\ncursorSize=36");
        home.put(".config/kdedefaults/kcminputrc", "[Mouse]\ncursorTheme=Big Pointer\ncursorSize=12");
        let gtk = "[Settings]\ngtk-theme-name=Breeze\ngtk-icon-theme-name=Papirus\ngtk-font-name=Inter 11";
        home.put(".config/gtk-3.0/settings.ini", gtk);
        let want = ["Nice", "Kvantum, colors BreezeDark (Qt), Breeze (GTK)", "Papirus", "Inter, 11 pt", "Big Pointer, 36 px"];
        assert_eq!(home.look("KDE"), want);
    }

    /// What was never changed isn't in any file.
    #[test]
    fn a_fresh_kde() {
        assert_eq!(Home::new(&[]).look("KDE"), ["Breeze", "Breeze", "breeze", "Noto Sans, 10 pt", "breeze_cursors, 24 px"]);
    }

    #[test]
    fn gnome() {
        let mut home = Home::new(&[
            ("gsettings get org.gnome.desktop.interface gtk-theme", "'Adwaita-dark'"),
            ("gsettings get org.gnome.desktop.interface icon-theme", "'Adwaita'"),
            ("gsettings get org.gnome.desktop.interface font-name", "'Cantarell 11'"),
            ("gsettings get org.gnome.desktop.interface cursor-theme", "'Adwaita'"),
            ("gsettings get org.gnome.desktop.interface cursor-size", "32"),
            ("gsettings get org.gnome.desktop.wm.preferences theme", "'Adwaita'"),
        ]);
        assert_eq!(home.look("ubuntu:GNOME"), ["Adwaita", "Adwaita-dark", "Adwaita", "Cantarell, 11 pt", "Adwaita, 32 px"]);
    }

    #[test]
    fn xfce_and_its_relatives() {
        let mut home = Home::new(&[
            ("xfconf-query -c xfwm4", "Greybird"),
            ("xfconf-query -c xsettings -p /Net/ThemeName", "Greybird-dark"),
            ("gsettings get org.cinnamon.desktop.interface gtk-theme", "'Mint-Y'"),
        ]);
        assert_eq!(home.look("XFCE")[..2], ["Greybird", "Greybird-dark"]);
        assert_eq!(home.look("X-Cinnamon")[1], "Mint-Y");
    }

    #[test]
    fn without_a_desktop() {
        let mut home = Home::new(&[]);
        home.put(".config/gtk-3.0/settings.ini", "[Settings]\ngtk-theme-name=Nordic");
        assert_eq!(home.look("sway"), ["", "Nordic", "", "", ""]);
    }

    /// gsettings answers with its defaults everywhere. On X11 without a desktop, apps read the file.
    #[test]
    fn settings_of_gnome_that_nobody_uses() {
        let mut home = Home::new(&[("gsettings get", "'Adwaita'")]);
        home.put(".config/gtk-3.0/settings.ini", "[Settings]\ngtk-theme-name=Arc-Dark");
        home.env("XDG_SESSION_TYPE", "x11");
        assert_eq!(home.look("i3")[..3], ["", "Arc-Dark", "Adwaita"]);
        home.env("XDG_SESSION_TYPE", "wayland"); // there GTK takes them
        assert_eq!(home.look("sway")[..2], ["", "Adwaita"]);
    }

    #[test]
    fn a_program_that_hangs_is_asked_once() {
        let folder = tempfile::tempdir().unwrap();
        let times = std::sync::Arc::new(Mutex::new(0));
        let count = times.clone();
        let pc = Pc::pretend(folder.path()).answers(move |_| {
            *count.lock().unwrap() += 1;
            Some((TOO_SLOW, String::new()))
        });
        assert_eq!([0; 3].map(|_| setting(&pc, "a", "b")), ["", "", ""]);
        assert!(silent(&pc, "gsettings") && *times.lock().unwrap() == 1);
        ask_again(&pc);
        assert!(!silent(&pc, "gsettings"));
    }

    #[test]
    fn which_terminal() {
        let names = |list: &[&str]| list.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let mut home = Home::new(&[]);
        assert_eq!(terminal_above(&home.pc, 0, &[]), None);
        home.say(&[("have xterm", ""), ("have terminator", "")]);
        assert_eq!(terminal_above(&home.pc, 0, &[]), Some("terminator"));
        home.put(".config/kdeglobals", "[General]\nTerminalApplication=xterm -fa Mono");
        assert_eq!(terminal_above(&home.pc, 0, &[]), Some("xterm"));
        assert_eq!(terminal_above(&home.pc, 0, &names(&["bash", "gnome-terminal-"])), Some("gnome-terminal"));
        for (pid, parent, name) in [(70, 9, "bash"), (9, 1, "kitty")] {
            let zeros = ["0"; 30].join(" ");
            home.pc.put(&format!("/proc/{pid}/stat"), format!("{pid} ({name}) S {parent} {zeros}"));
        }
        assert_eq!(tasks::read_stat(&home.pc, 70).map(|t: Task| t.parent), Some(9));
        assert_eq!(terminal_above(&home.pc, 70, &names(&["konsole"])), Some("kitty"));
    }

    #[test]
    fn fonts_of_terminals() {
        let home = Home::new(&[("gsettings get org.gnome.desktop.interface monospace-font-name", "'Source Code Pro 10'")]);
        let other = "[[other]]\n    use_system_font = False\n    font = Wrong 3";
        home.put(".config/terminator/config", &format!("[global_config]\n[profiles]\n  [[default]]\n    font = Hack 12\n  {other}"));
        assert_eq!(terminal_font(&home.pc, "terminator"), "Source Code Pro, 10 pt");
        home.put(".config/terminator/config", "[profiles]\n  [[default]]\n    font = Hack 12\n    use_system_font = False\n[layouts]");
        home.put(".config/konsolerc", "[Desktop Entry]\nDefaultProfile=Mine.profile");
        home.put(".local/share/konsole/Mine.profile", "[Appearance]\nFont=JetBrains Mono,11,-1,5,50");
        home.put(".config/kitty/kitty.conf", "# font_family no\nfont_family  Fira Code\nfont_size 13.5");
        home.put(".config/alacritty/alacritty.toml", "[font]\nsize = 12\n[font.normal]\nfamily = \"Iosevka\"");
        home.put(".config/foot/foot.ini", "font=Terminus:size=9:weight=bold, Other");
        for (name, want) in [
            ("terminator", "Hack, 12 pt"),
            ("konsole", "JetBrains Mono, 11 pt"),
            ("kitty", "Fira Code, 13.5 pt"),
            ("alacritty", "Iosevka, 12 pt"),
            ("foot", "Terminus, 9 pt"),
            ("ghostty", ""),
            ("xterm", ""),
        ] {
            assert_eq!(terminal_font(&home.pc, name), want, "{name}");
        }
        std::fs::remove_file(home.pc.home.join(".config/konsolerc")).unwrap();
        home.put(".config/kdeglobals", "[General]\nfixed=JetBrains Mono,13,-1,5,50");
        assert_eq!(terminal_font(&home.pc, "konsole"), "JetBrains Mono, 13 pt");
        std::fs::remove_file(home.pc.home.join(".config/kdeglobals")).unwrap();
        assert_eq!(terminal_font(&home.pc, "konsole"), "Hack, 10 pt");
    }

    #[test]
    fn installed_packages() {
        let many = "a\n".repeat(2000);
        let mut home = Home::new(&[
            ("rpm --dbpath /usr/share/rpm -qa", &many),
            ("dpkg-query", "ii \nrc \nii "),
            ("pacman", "a game with this name"), // it has no list
        ]);
        home.pc.put("/usr/share/rpm/rpmdb.sqlite", "");
        home.pc.put("/var/lib/dpkg/status", "");
        for name in ["app/org.a", "app/org.b", "runtime/org.c"] {
            std::fs::create_dir_all(home.pc.home.join(".local/share/flatpak").join(name)).unwrap();
        }
        assert_eq!(packages(&home.pc), "2,000 (rpm), 2 (dpkg), 3 (Flatpak, for you)");
        std::fs::create_dir_all(home.pc.path("/opt/flatpak/app/org.a")).unwrap();
        home.env("FLATPAK_SYSTEM_DIR", "/opt/flatpak");
        assert!(packages(&home.pc).ends_with("1 (Flatpak, for everyone), 3 (Flatpak, for you)"));
    }

    #[test]
    fn shell_and_desktop() {
        let mut home = Home::new(&[
            ("/bin/bash --version", "GNU bash, version 5.3.0(1)-release (x86_64)"),
            ("plasmashell --version", "plasmashell 6.7.1"),
            ("kwin_wayland --version", "kwin 6.7.1"),
            ("/opt/my-shell --version", "a window opens 1.0"),
        ]);
        home.env("SHELL", "/bin/bash");
        home.env("XDG_CURRENT_DESKTOP", "KDE");
        home.env("XDG_SESSION_TYPE", "wayland");
        assert_eq!((shell(&home.pc), desktop(&home.pc)), ("bash 5.3.0".into(), "KDE Plasma 6.7.1".into()));
        assert_eq!(window_manager(&home.pc, &["kwin_wayland".into()]), "KWin 6.7.1 (Wayland)");
        // Linux only keeps 15 letters of a name
        assert_eq!(window_manager(&home.pc, &["deepin-kwin_way".into()]), "Deepin KWin (Wayland)");

        home.pc.put("/proc/70/comm", ".kwin_wayland-w\n"); // NixOS starts them under another name, and Linux cuts it off
        home.pc.put("/proc/80/comm", ".konsole-wrappe\n");
        home.pc.uid = home.pc.path("/proc/70").metadata().unwrap().uid();
        assert_eq!(running(&home.pc), ["kwin_wayland", "konsole"]);
        assert_eq!([".gnome-terminal", "bash", ".x-wrapped", "a-w", ".hidden-we"].map(plain), ["gnome-terminal", "bash", "x", "a-w", "hidden-we"]);

        home.env("SHELL", "/opt/my-shell");
        home.env("XDG_CURRENT_DESKTOP", "Something:Else");
        home.env("XDG_SESSION_TYPE", "tty");
        assert_eq!((shell(&home.pc), desktop(&home.pc)), ("my-shell".into(), "Something, Else".into())); // an unknown shell isn't started
        assert_eq!(window_manager(&home.pc, &[]), "");
    }

    #[test]
    fn who_is_signed_in() {
        let mut home = Home::new(&[]);
        home.pc.put("/proc/sys/kernel/hostname", "sample-pc\n");
        home.env("USER", "someone");
        assert_eq!(account(&home.pc), "someone@sample-pc");
        home.pc.put("/etc/passwd", "root:x:0:0:root:/root:/bin/sh\nalex:x:1000:1000:Alex:/home/alex:/usr/bin/fish\n");
        assert_eq!((account(&home.pc), shell(&home.pc)), ("alex@sample-pc".into(), "fish".into()));
    }

    #[test]
    fn file_systems() {
        let home = Home::new(&[]);
        let rows = "22 1 0:20 /root / rw - btrfs /dev/nvme0n1p3 rw\n23 1 0:20 /home /home rw - btrfs /dev/nvme0n1p3 rw\n\
                    24 1 0:20 / /mnt/a rw - btrfs /dev/sdb1 rw\n25 1 8:1 / /boot rw - ext4 /dev/nvme0n1p2 rw\n\
                    26 1 7:1 / /snap/x/1 ro - squashfs /dev/loop1 ro\n27 1 0:5 / /proc rw - proc proc rw\n28 1 0:9 / /mnt/nas rw - nfs4 nas:/x rw\n\
                    29 1 8:3 / /mnt/My\\040Disk rw - ext4 /dev/sdc1 rw\n30 1 8:4 / /snapshots rw - ext4 /dev/sdd1 rw\nshort";
        home.pc.put("/proc/self/mountinfo", rows);
        let mut asked = vec![];
        let found = disks_with(&home.pc, &mut |place| {
            asked.push(place.to_string());
            Some((4 * GB, GB))
        });
        let want = [("/", "btrfs"), ("/mnt/My Disk", "ext4"), ("/mnt/a", "btrfs"), ("/snapshots", "ext4")];
        assert_eq!(found, want.map(|(place, kind)| (place.to_string(), format!("1.0 GB of 4.0 GB (25%), {kind}"))));
        assert!(!asked.contains(&"/mnt/nas".into())); // a dead network drive would never answer
        assert_eq!(share(0, 0), None);
    }

    #[test]
    fn local_addresses() {
        let cards = r#"[{"ifname": "eth0", "addr_info": [{"family": "inet", "local": "10.0.0.5", "prefixlen": 24},
            {"family": "inet6", "local": "fe80::1", "prefixlen": 64}]}, {"ifname": "docker0", "addr_info": []}]"#;
        let routes = "default via 10.0.0.1 dev eth0 proto dhcp\ndefault via 10.0.0.1 dev eth0 metric 5";
        let mut home = Home::new(&[("ip route", routes), ("ip -j", cards)]);
        assert_eq!(addresses(&home.pc), [("eth0".to_string(), "10.0.0.5/24".to_string())]);
        home.say(&[("ip route", routes), ("ip -j", "nonsense")]);
        assert_eq!(addresses(&home.pc), []);
    }

    #[test]
    fn the_logo_is_the_systems_own() {
        let home = Home::new(&[]);
        home.pc.put("/etc/passwd.png", "x");
        home.pc.put("/etc/os-release", "ID=none\nLOGO=../../../etc/passwd\n");
        assert_eq!(logo(&home.pc), None);
        for (name, size) in [("sample-logo-icon.png", 10), ("sample-logo.png", 99), ("sample-logo-icon.txt", 500)] {
            home.pc.put(&format!("/usr/share/pixmaps/{name}"), "x".repeat(size));
        }
        home.pc.put("/etc/os-release", "ID=sample\nLOGO=sample-logo-icon\n");
        assert_eq!(logo(&home.pc), Some(home.pc.path("/usr/share/pixmaps/sample-logo-icon.png")));
        let drawing = home.pc.put("/usr/share/icons/hicolor/scalable/apps/sample-logo-icon.svg", "x");
        assert_eq!(logo(&home.pc), Some(drawing));
    }

    #[test]
    fn what_is_connected() {
        let home = Home::new(&[]);
        for (name, kind) in [("AC", "Mains"), ("ucsi-1", "USB"), ("ucsi-2", "USB")] {
            home.pc.put(&format!("/sys/class/power_supply/{name}/type"), kind);
            home.pc.put(&format!("/sys/class/power_supply/{name}/online"), "1");
        }
        std::fs::create_dir_all(home.pc.path("/run/media/alex/HOLIDAY")).unwrap();
        home.pc.put("/proc/self/mountinfo", "1 1 8:1 / / rw - ext4 /dev/sda1 rw\n2 1 8:2 / /run/media/alex/HOLIDAY rw - vfat /dev/sdb1 rw\n");
        let system = fake::system();
        let rows = rows(&home.pc, &[], &Facts::new(&home.pc, &system, &[], None));
        let count = |name: &str| rows.iter().filter(|r| r.name == name).count();
        // The name is only hidden in what is saved
        assert_eq!((count("Power adapter"), count("Disk (/run/media/alex/HOLIDAY)"), count("Memory")), (1, 1, 0));
    }

    #[test]
    fn the_made_up_pc() {
        let made = fake::made();
        let pc = made.pc.clone().with_env("XDG_CURRENT_DESKTOP", "KDE").with_env("LANG", "en_US.UTF-8");
        pc.put("/etc/passwd", "alex:x:1000:1000:Alex:/home/alex:/bin/bash\n");
        let system: System = fake::system();
        let mut pages = collect(&pc, &system, &fake::screens(), None, &mut |_| {});
        for (name, want) in [
            ("Signed in as", "alex@sample-pc"),
            ("System", &*format!("Fedora Linux 45, {}", hwinfo::architecture())),
            ("PC model", "Micro-Star International Co., Ltd. MAG B550 TOMAHAWK (MS-7C91)"),
            ("Running for", "1 day 2 h 3 min"),
            ("Display", "FAST-27: 2560 x 1440 at 165 Hz, 27.2 inch, HDR on"),
            ("Processor", "AMD Ryzen 9 5900XT 16-Core Processor, 16 cores, 32 threads, up to 5.08 GHz"),
            ("Graphics", "GeForce RTX 3060, 12.0 GB"),
            ("Memory", "12.2 GB of 31.2 GB (38%)"),
            ("Swap", "0 B of 8.0 GB (0%)"),
            ("Local address (enp5s0)", "192.168.1.50/24"),
            ("Language", "en_US.UTF-8"),
            ("Desktop", "KDE Plasma 6.7.1"),
            ("Icons", "breeze"),
        ] {
            assert_eq!(pages[0].sections[0].value(name), Some(want), "{name}");
        }
        let parts: Vec<&str> = pages[0].sections[1].rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(parts, ["Motherboard", "BIOS", "Memory", "Drive"]);
        pages[0].sections[0].add("Disk (/run/media/alex/HOLIDAY)", "1.0 GB of 4.0 GB (25%), ext4");
        let hidden = report(&pc, &pages, false, &Reading::default());
        assert!(hidden.contains("Disk (/run/media/(hidden)):") && hidden.contains("1.0 GB of 4.0 GB (25%), ext4"));
        for word in ["HOLIDAY", "alex", "192.168.1.50"] {
            assert!(!hidden.contains(word), "{word}");
        }
        pages[0].sections[0].add("Disk (/media/Photos, Berlin 2024)", "2.0 GB of 4.0 GB (50%), exfat");
        assert!(!report(&pc, &pages, false, &Reading::default()).contains("Berlin"));
        assert!(report(&pc, &pages, true, &Reading::default()).contains("Berlin"));
    }
}
