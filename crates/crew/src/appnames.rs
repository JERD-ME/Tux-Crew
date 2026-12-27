// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What people call an app that runs. What the system knows about it can be an id, a number, or the name of a program that only starts others.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::pc::{Pc, in_folder};
use crate::steam::{self, Game};

/// An app's entry in the menu.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub program: String,
    pub hidden: bool,
    /// The name or the file of its picture.
    pub icon: String,
    /// It opens something with the program, such as a game or a website. Then its name isn't that of the program.
    pub special: bool,
}

/// Programs that start others: their name says nothing about the app.
const GENERIC: [&str; 15] =
    ["flatpak", "snap", "sh", "bash", "env", "python", "python3", "xdg-open", "gtk-launch", "gio", "java", "perl", "sudo", "pkexec", "kcmshell6"];

fn entry_of(text: &str, id: &str) -> Entry {
    let part = text.split_once("[Desktop Entry]").map_or("", |(_, rest)| rest.split_once("\n[").map_or(rest, |(part, _)| part));
    let value = |name: &str| part.lines().rev().filter_map(|l| l.split_once('=')).find(|(k, _)| k.trim_end() == name).map(|(_, v)| v.trim());
    let command = value("Exec").unwrap_or_default();
    let special = command
        .split_whitespace()
        .any(|w| w.contains("://") || ["--app=", "--app-id="].iter().any(|option| w.trim_start_matches('"').starts_with(option)));
    let mut words = command.split_whitespace().map(|w| w.trim_matches('"')).filter(|w| *w != "env" && !w.contains('='));
    let program = words.next().map(|w| w.rsplit('/').next().unwrap_or_default().to_string()).unwrap_or_default();
    let yes = |name: &str| value(name).is_some_and(|v| v.eq_ignore_ascii_case("true"));
    Entry {
        name: value("Name").unwrap_or(id).into(),
        program,
        hidden: yes("NoDisplay") || yes("Hidden"),
        icon: value("Icon").unwrap_or_default().into(),
        special,
    }
}

/// The menu entries, by the id that units use.
pub fn entries(pc: &Pc) -> BTreeMap<String, Entry> {
    fn walk(base: &Path, folder: &Path, found: &mut BTreeMap<String, Entry>) {
        for path in in_folder(folder) {
            if path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                walk(base, &path, found);
            } else if path.extension() == Some(OsStr::new("desktop")) {
                let id = path.strip_prefix(base).unwrap_or(&path).with_extension("").to_string_lossy().replace('/', "-").to_lowercase();
                // a pipe would never end, and no real entry is that long
                if !path.metadata().is_ok_and(|m| m.is_file() && m.len() <= 1 << 20) {
                    continue;
                }
                if let std::collections::btree_map::Entry::Vacant(place) = found.entry(id) {
                    let text = std::fs::read(&path).unwrap_or_default();
                    let entry = entry_of(&String::from_utf8_lossy(&text), place.key());
                    place.insert(entry);
                }
            }
        }
    }
    let system = pc.env("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut places = vec![pc.data_home()];
    places.extend(system.split(':').filter(|p| p.starts_with('/')).map(|p| pc.path(p)));
    places.push(pc.data_home().join("flatpak/exports/share"));
    places.extend(["/var/lib/flatpak/exports/share", "/var/lib/snapd/desktop"].map(|p| pc.path(p)));
    let mut found = BTreeMap::new();
    for place in places {
        let base = place.join("applications");
        walk(&base, &base, &mut found);
    }
    found
}

/// Menu entries and descriptions of services. Read again once a minute, for what was installed meanwhile.
#[derive(Default)]
pub struct Names {
    pub entries: BTreeMap<String, Entry>,
    pub programs: HashMap<String, Entry>,
    /// The unit, and whether it belongs to the user's own systemd.
    pub about: HashMap<(String, bool), String>,
    /// By the number that Steam gives them. None: no Steam here knows it.
    pub games: HashMap<String, Option<Game>>,
    read_at: Option<f64>,
}

impl Names {
    /// Only what the menu says, without the services.
    pub fn of_menu(pc: &Pc) -> Names {
        let mut names = Names::default();
        names.read_menu(entries(pc));
        names
    }

    pub(crate) fn read_menu(&mut self, entries: BTreeMap<String, Entry>) {
        self.entries = entries;
        self.programs.clear();
        let fits = |e: &Entry| !e.program.is_empty() && !e.hidden && !e.special && !GENERIC.contains(&e.program.as_str());
        let mut all: Vec<(&String, &Entry)> = self.entries.iter().filter(|(_, e)| fits(e)).collect();
        // one that is called like the program comes first
        all.sort_by_key(|(id, e)| !(id.rsplit('.').next() == Some(&e.program.to_lowercase()) || e.name.eq_ignore_ascii_case(&e.program)));
        for (_, e) in all {
            self.programs.entry(e.program.clone()).or_insert_with(|| e.clone());
        }
    }

    /// Looks up the games among these units.
    pub fn learn<'a>(&mut self, pc: &Pc, units: impl IntoIterator<Item = &'a str>) {
        for unit in units.into_iter().filter(|unit| unit.contains("steam")) {
            let id = app_id(unit).unwrap_or_default();
            if let Some(number) = steam::number(&id).filter(|n| !self.games.contains_key(*n)) {
                self.games.insert(number.into(), steam::game(pc, number));
            }
        }
    }

    pub fn refresh(&mut self, pc: &Pc) {
        if self.read_at.is_some_and(|at| pc.steady() - at < 60.0) {
            return;
        }
        self.read_menu(entries(pc));
        self.games.clear();
        self.about.clear();
        if crate::system::has_systemd(pc) {
            for (mine, whose) in [(false, "--system"), (true, "--user")] {
                let out = pc.run_for(10.0, ["systemctl", whose, "list-units", "--type=service", "--plain", "--no-legend", "--no-pager"]).1;
                for line in out.lines() {
                    let mut rest = line.trim_start();
                    let mut word = || {
                        let (word, more) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                        rest = more.trim_start();
                        word
                    };
                    let [unit, _, _, _] = std::array::from_fn(|_| word());
                    if !rest.is_empty() {
                        self.about.insert((unit.into(), mine), rest.trim_end().into());
                    }
                }
            }
        }
        self.read_at = Some(pc.steady());
    }
}

/// app-\x2fhome\x2fme\x2frun.sh@4f0c.service -> /home/me/run.sh
pub fn unit_name(unit: &str) -> String {
    let mut name = unit.strip_suffix(".service").or_else(|| unit.strip_suffix(".scope")).unwrap_or(unit);
    if let Some(app) = name.strip_prefix("app-") {
        name = app.rsplit_once('@').map_or(app, |(before, _)| before);
    }
    let (mut out, bytes, mut at) = (Vec::with_capacity(name.len()), name.as_bytes(), 0);
    let hex = |b: u8| (b as char).to_digit(16).filter(|_| !b.is_ascii_uppercase());
    while at < bytes.len() {
        if let Some([b'\\', b'x', a, b]) = bytes.get(at..at + 4)
            && let (Some(a), Some(b)) = (hex(*a), hex(*b))
        {
            out.push((a * 16 + b) as u8);
            at += 4;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The number that a unit has at its end, or the 32 letters that mean the same.
pub(crate) fn is_number(text: &str) -> bool {
    !text.is_empty() && (text.bytes().all(|b| b.is_ascii_digit()) || text.len() == 32 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

/// The snap and its program in the name of a unit.
pub(crate) fn snap_of(unit: &str) -> Option<(String, String)> {
    static SNAP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^snap\.([\w-]+)\.([\w-]+?)[.-][0-9a-f]{8}-[0-9a-f-]+\.(?:scope|service)$").expect("a pattern"));
    let found = unit.starts_with("snap.").then(|| SNAP.captures(unit)).flatten()?;
    Some((found[1].into(), found[2].into()))
}

/// The id of the app that a unit was made for, such as app-gnome-org.gnome.Calculator-4711.scope.
pub fn app_id(unit: &str) -> Option<String> {
    if let Some((snap, program)) = snap_of(unit) {
        return Some(format!("{snap}_{program}"));
    }
    if !unit.starts_with("app-") || unit.contains("@autostart") {
        return None;
    }
    let name = unit_name(unit);
    Some(name.rsplit_once('-').filter(|(_, end)| is_number(end)).map_or(name.as_str(), |(before, _)| before).to_string()).filter(|id| !id.is_empty())
}

/// What people call an app, and its picture.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Known {
    pub name: String,
    /// The name or the file of its picture, or "".
    pub icon: String,
    /// It has an entry in the menu that isn't meant to be seen.
    pub hidden: bool,
}

/// The parts at the end of an id that say nothing.
const EMPTY: [&str; 6] = ["desktop", "app", "application", "client", "gui", "main"];

/// The part of an id or of a file's name that people know: org.example.Editor -> Editor. "" when it is only a number.
pub fn readable(id: &str) -> String {
    static KIND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)([-_.](x86_64|amd64|aarch64|x64))?\.AppImage$").expect("a pattern"));
    static BUS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^dbus-:[\d.]+-").expect("a pattern"));
    let id = id.trim_end_matches('/');
    let file = KIND.replace(id.rsplit('/').next().unwrap_or(id), "");
    let name = BUS.replace(&file, "");
    let name = name.split('@').next().unwrap_or_default();
    let parts: Vec<&str> = name.split('.').collect();
    // the name of a file has a dot, too, but no domain in front
    let domain = parts.len() > 2 && !id.contains('/') && parts[0].len() <= 6 && parts[0].bytes().all(|b| b.is_ascii_lowercase());
    let known = if domain { parts.iter().skip(2).rev().find(|p| !EMPTY.contains(&p.to_lowercase().as_str())).unwrap_or(&parts[1]) } else { &name };
    let known = known.trim();
    if known.bytes().any(|b| !b.is_ascii_hexdigit() && b != b'-') { known.into() } else { String::new() }
}

/// What the app of this unit is called. None: the unit wasn't made for an app. An empty name: only its programs can tell.
pub fn of_unit(unit: &str, names: &Names) -> Option<Known> {
    let of_entry = |e: &Entry| Known { name: e.name.clone(), icon: e.icon.clone(), hidden: e.hidden };
    if let Some((id, entry)) = known_app(unit, names) {
        if let Some(entry) = entry {
            return Some(of_entry(entry));
        }
        if let Some(number) = steam::number(&id).or_else(|| Some(id.as_str()).filter(|id| is_number(id))) {
            let game = names.games.get(number).cloned().flatten().unwrap_or_default();
            return Some(Known { name: game.name, icon: game.icon, hidden: false });
        }
        if let Some(entry) = names.programs.get(id.rsplit('/').next().unwrap_or_default()) {
            return Some(of_entry(entry)); // the menu starts the same file
        }
        let name = snap_of(unit).map_or_else(|| readable(&id), |(snap, program)| if snap == program { snap } else { format!("{snap}.{program}") });
        return Some(Known { name, ..Known::default() });
    }
    None
}

/// The menu entry of an app that started with the desktop.
pub fn of_autostart<'a>(unit: &str, names: &'a Names) -> Option<&'a Entry> {
    unit.strip_suffix("@autostart.service").and_then(|id| names.entries.get(&unit_name(id).to_lowercase()))
}

/// What only starts another program, or helps it. Its name isn't the name of the app.
#[rustfmt::skip]
static HELPERS: LazyLock<HashSet<&str>> = LazyLock::new(|| HashSet::from([
    "reaper", "bwrap", "srt-bwrap", "pv-bwrap", "pressure-vessel-wrap", "pressure-vessel-adverb", "pv-adverb", "steam-launch-wrapper",
    "steam-runtime-launcher-service", "steam-runtime-supervisor", "srt-logger", "proton", "wine", "wine64", "wine-preloader", "wine64-preloader",
    "wineserver", "wineserver64", "services.exe", "winedevice.exe", "plugplay.exe", "svchost.exe", "explorer.exe", "rpcss.exe", "tabtip.exe",
    "conhost.exe", "steam.exe", "start.exe", "cmd.exe", "wineboot.exe", "xalia.exe", "iscriptevaluator.exe", "gamescope", "gamescopereaper",
    "mangohud", "gamemoderun", "flatpak", "xdg-dbus-proxy", "snap", "env", "AppRun", "systemd-inhibit", "sh", "bash", "dash", "zsh", "fish",
    "tee", "cat", "timeout", "nice", "ionice",
]));

pub fn is_helper(name: &str) -> bool {
    HELPERS.contains(name) || name.starts_with("python3") || name.starts_with("steam-runtime")
}

/// What a program runs that only runs others, such as the script that Python was started with. words: how it was started.
pub fn script_of(name: &str, words: &[String]) -> Option<String> {
    let file = |word: &str| word.rsplit(['/', '\\']).next().unwrap_or_default().to_string();
    let kind = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.' || c == '-');
    let words = words.get(1..)?;
    let first = |with_value: &[&str]| {
        let mut skip = false;
        words.iter().find(|w| {
            let option = w.starts_with('-') || w.is_empty();
            let wanted = !option && !skip;
            skip = option && with_value.contains(&w.as_str());
            wanted
        })
    };
    let found = match kind {
        "python" | "pypy" => match words.iter().find(|w| !w.starts_with('-') || matches!(w.as_str(), "-m" | "-c")).map(String::as_str) {
            Some("-m") => words.iter().skip_while(|w| *w != "-m").nth(1).cloned(),
            Some("-c") => None,
            _ => first(&["-W", "-X"]).map(|w| file(w)),
        },
        "sh" | "bash" | "dash" | "zsh" | "fish" | "ksh" if !words.iter().any(|w| w.starts_with('-') && w.ends_with('c')) => {
            first(&["-o", "-O"]).map(|w| file(w))
        }
        "perl" | "ruby" | "node" | "nodejs" | "gjs" | "mono" | "dotnet" | "php" | "lua"
            if !words.iter().any(|w| matches!(w.as_str(), "-e" | "--eval" | "-p")) =>
        {
            first(&["-r", "--require", "-I"]).map(|w| file(w))
        }
        "java" => match words.iter().position(|w| w == "-jar") {
            Some(n) => words.get(n + 1).map(|w| file(w)),
            None => first(&["-cp", "-classpath", "--class-path", "-p", "--module-path", "--add-modules", "-m", "--module"])
                .and_then(|class| class.rsplit('.').next())
                .map(String::from),
        },
        // /usr/lib/editor/resources/app.asar
        "electron" => first(&[]).and_then(|w| {
            let inside = ["app.asar", "app", "resources", "main.js", "index.js", "out", "dist", "electron", "lib", "usr", "opt", "share"];
            w.rsplit('/').find(|part| !part.is_empty() && !inside.contains(part)).map(String::from)
        }),
        "wine-preloader" | "wine64-preloader" | "wine" => words.iter().map(|w| file(w)).find(|w| w.to_lowercase().ends_with(".exe")),
        _ => None,
    };
    found.filter(|f| !f.is_empty() && f != name && f.chars().any(char::is_alphabetic))
}

/// The app's id, and its menu entry. The part before the id says which program started it, and not every one writes it.
pub fn known_app<'a>(unit: &str, names: &'a Names) -> Option<(String, Option<&'a Entry>)> {
    let whole = app_id(unit)?;
    let mut id = whole.as_str();
    while !id.is_empty() {
        if let Some(entry) = names.entries.get(&id.to_lowercase()) {
            return Some((id.into(), Some(entry)));
        }
        id = id.split_once('-').map_or("", |(_, rest)| rest);
    }
    let starter = whole.split_once('-').filter(|(by, _)| ["flatpak", "gnome", "KDE", "cinnamon", "xfce", "sway", "niri", "Hyprland"].contains(by));
    Some((starter.map_or(whole.as_str(), |(_, rest)| rest).into(), None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_that_people_can_read() {
        for (id, wanted) in [
            ("org.example.Editor", "Editor"),
            ("org.telegram.desktop", "telegram"),
            ("com.example.chat.Client", "chat"),
            ("org.gnome.Nautilus.desktop", "Nautilus"),
            ("/home/me/Apps/Thing-1.2-x86_64.AppImage", "Thing-1.2"),
            ("/home/me/my.little.script.sh", "my.little.script.sh"),
            ("visual-studio-code", "visual-studio-code"),
            ("dbus-:1.2-org.kde.krunner", "krunner"),
            ("1091500", ""),
            ("0123456789abcdef", ""),
            ("", ""),
        ] {
            assert_eq!(readable(id), wanted, "{id}");
        }
    }

    #[test]
    fn what_another_program_runs() {
        for (line, wanted) in [
            ("python3 /usr/bin/backup.py --now", Some("backup.py")),
            ("python3.14 -W ignore -u /opt/x/tool", Some("tool")),
            ("python3 -m http.server 80", Some("http.server")),
            ("python3 -c print(1)", None),
            ("python3", None),
            ("bash", None),
            ("bash -c sleep 1", None),
            ("bash /home/me/run.sh", Some("run.sh")),
            ("java -Xmx2G -cp a.jar:b.jar net.example.Launcher", Some("Launcher")),
            ("java -jar /opt/game/server.jar nogui", Some("server.jar")),
            ("electron38 --no-sandbox /usr/lib/signal/resources/app.asar", Some("signal")),
            ("wine64-preloader Z:\\games\\Big.exe -w", Some("Big.exe")),
            ("node /srv/app/index.js", Some("index.js")),
            ("firefox /home/me/page.html", None),
        ] {
            let words: Vec<String> = line.split(' ').map(String::from).collect();
            assert_eq!(script_of(&words[0], &words).as_deref(), wanted, "{line}");
        }
    }
}
