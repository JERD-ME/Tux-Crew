// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! How fast games run: MangoHud writes the time of each frame into a file while somebody plays. This sets that up, reads these files, and compares
//! two of them, such as the same place in a game with two versions of Proton.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value as Json};

use crate::cleanup::shown;
use crate::files::keep_private;
use crate::pc::{Pc, in_folder};
use crate::steam::library;
use crate::step::{self, Fix, ended, job};
use crate::text::{printable, reason};
use crate::{keep, names, tr, trn};

pub const PROGRAM: &str = "mangohud";
/// The same for all programs that run as a Flatpak.
pub const ADD_ON: &str = "org.freedesktop.Platform.VulkanLayer.MangoHud";
/// The Flatpaks that start games.
const BOXED: [(&str, &str); 4] = [
    ("com.valvesoftware.Steam", "Steam (Flatpak)"),
    ("net.lutris.Lutris", "Lutris (Flatpak)"),
    ("com.heroicgameslauncher.hgl", "Heroic (Flatpak)"),
    ("com.usebottles.bottles", "Bottles (Flatpak)"),
];
/// Hours of a fast game are smaller.
const LARGEST: u64 = 256 << 20;
/// So many are read. The newest ones come first.
const MOST: usize = 200;
/// Parts that the time of a recording is divided into for a graph.
pub const PARTS: usize = 400;

// ---------- making recordings ----------

/// The settings of MangoHud that recordings depend on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Wish {
    /// Seconds after the start of a game. 0: only with the keys.
    pub start: u32,
    /// Seconds that it takes. 0: until the keys are pressed again.
    pub length: u32,
    /// Without the numbers over the game.
    pub hidden: bool,
}

/// One MangoHud: that of the system, or the one that a Flatpak sees.
#[derive(Debug, Clone, PartialEq)]
pub struct Setup {
    pub name: String,
    pub file: PathBuf,
    /// The Flatpak that it is for.
    pub app: Option<&'static str>,
    /// This Flatpak sees the settings of the system instead of its own.
    pub shared: bool,
    /// MangoHud is here.
    pub there: bool,
    /// Where recordings go now. None: nobody has set that up.
    pub folder: Option<PathBuf>,
    pub now: Wish,
    /// The keys that start and end one, if they aren't the usual ones.
    pub keys: String,
}

/// The value of a setting. "": it stands there without one.
fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let line = |line: &'a str| {
        let line = line.split('#').next().unwrap_or_default().trim();
        let (name, value) = line.split_once('=').unwrap_or((line, ""));
        (name.trim() == key).then(|| value.trim())
    };
    text.lines().filter_map(line).next_back()
}

/// The text with these settings, and all others as they were. None takes one away.
fn with(text: &str, new: &[(&str, Option<String>)]) -> String {
    let mut left: Vec<_> = new.iter().collect();
    let mut lines = vec![];
    for line in text.lines() {
        let name = line.split('#').next().unwrap_or_default().split('=').next().unwrap_or_default().trim();
        if !new.iter().any(|(key, _)| *key == name) {
            lines.push(line.to_string());
        } else if let Some(at) = left.iter().position(|(key, _)| *key == name) {
            let (key, value) = left.remove(at);
            lines.extend(value.as_ref().map(|value| written(key, value)));
        }
    }
    lines.extend(left.into_iter().filter_map(|(key, value)| Some(written(key, value.as_ref()?))));
    if lines.is_empty() { String::new() } else { lines.join("\n") + "\n" }
}

fn written(key: &str, value: &str) -> String {
    if value.is_empty() { key.into() } else { format!("{key}={value}") }
}

fn boxed_there(pc: &Pc) -> bool {
    [pc.home.join(".local/share/flatpak/runtime"), pc.path("/var/lib/flatpak/runtime")].iter().any(|all| all.join(ADD_ON).is_dir())
}

/// May this Flatpak see the settings of MangoHud of the system? Then Flatpak puts them in the place of its own, as soon as there are some.
fn sees_the_systems(pc: &Pc, app: &str) -> bool {
    let homes = [pc.home.join(".local/share/flatpak"), pc.path("/var/lib/flatpak")];
    let mut files: Vec<PathBuf> = homes.iter().map(|home| home.join("app").join(app).join("current/active/metadata")).collect();
    files.extend(homes.iter().rev().flat_map(|home| ["global", app].map(|name| home.join("overrides").join(name))));
    let mut may = false;
    for text in files.iter().filter_map(|file| fs::read_to_string(file).ok()) {
        for place in text.lines().filter_map(|line| line.trim().strip_prefix("filesystems=")).flat_map(|all| all.split(';')) {
            let place = place.split(':').next().unwrap_or_default();
            match place.strip_prefix('!').unwrap_or(place) {
                "xdg-config/MangoHud" | "~/.config/MangoHud" => may = !place.starts_with('!'),
                _ => {}
            }
        }
    }
    may
}

pub fn setups(pc: &Pc) -> Vec<Setup> {
    let mut all = vec![];
    let mut add = |name: String, config: PathBuf, app: Option<&'static str>, there: bool, shared: bool| {
        let file = config.join("MangoHud/MangoHud.conf");
        let text = fs::read_to_string(&file).unwrap_or_default();
        let number = |key: &str| value(&text, key).and_then(|text| text.parse().ok()).unwrap_or(0);
        let folder = value(&text, "output_folder").filter(|folder| !folder.is_empty());
        let folder = folder.map(|folder| match folder.strip_prefix("~/") {
            Some(rest) => pc.home.join(rest),
            None => pc.path(folder),
        });
        let now = Wish {
            start: number("autostart_log"),
            length: number("log_duration"),
            hidden: value(&text, "no_display").is_some_and(|value| value.is_empty() || value == "1"),
        };
        let keys = printable(value(&text, "toggle_logging").unwrap_or_default(), 100);
        all.push(Setup { name, file, app, shared, there, folder, now, keys });
    };
    let own = pc.env_path("XDG_CONFIG_HOME").unwrap_or_else(|| pc.home.join(".config"));
    let only_boxed = BOXED.iter().any(|(app, _)| pc.home.join(".var/app").join(app).is_dir()) && !pc.have(PROGRAM);
    if !only_boxed || library::places(pc).iter().any(|place| place.kind == library::Kind::Own) {
        add(tr!("Programs of the system"), own.clone(), None, pc.have(PROGRAM), false);
    }
    for (app, name) in BOXED {
        let folder = pc.home.join(".var/app").join(app);
        if folder.is_dir() {
            let shared = own.join("MangoHud").is_dir() && sees_the_systems(pc, app);
            add(name.into(), if shared { own.clone() } else { folder.join("config") }, Some(app), boxed_there(pc), shared);
        }
    }
    all
}

impl Setup {
    /// Where recordings go if nobody has said anything else. A Flatpak can write there, too.
    pub fn usual(&self, pc: &Pc) -> PathBuf {
        match self.app {
            Some(app) => pc.home.join(".var/app").join(app).join("data/recordings"),
            None => names::data(pc).join("recordings"),
        }
    }

    /// Can it write there? A Flatpak only can in its own folder.
    fn reaches(&self, pc: &Pc, folder: &Path) -> bool {
        self.app.is_none_or(|app| folder.starts_with(pc.home.join(".var/app").join(app)))
    }

    /// How a recording starts, in words.
    pub fn about(&self, pc: &Pc) -> String {
        let Some(folder) = &self.folder else { return tr!("Not set up yet.") };
        if self.shared && !self.reaches(pc, folder) {
            return tr!(
                "{name} uses the settings of the system, and it can't write into the folder that stands there, {folder}.",
                name = self.name,
                folder = shown(pc, folder)
            );
        }
        let keys = if self.keys.is_empty() { tr!("the left Shift key and F2") } else { self.keys.clone() };
        let (start, length) = (self.now.start, self.now.length);
        let begins = match start {
            0 => tr!("It starts with {keys}.", keys),
            _ => tr!("It starts by itself, {n} seconds after a game with MangoHud, and with {keys}.", n = start, keys),
        };
        let ends = match length {
            0 => tr!("The same keys end it."),
            _ => tr!("It ends after {n} seconds.", n = length),
        };
        format!("{begins} {ends} {}", tr!("Recordings go to {folder}.", folder = shown(pc, folder)))
    }

    /// Writes the settings of MangoHud for this.
    pub fn fix(&self, pc: &Pc, wish: &Wish) -> Result<Fix, String> {
        if wish.length > 0 && wish.length < 5 {
            return Err(tr!("That is too short to say anything. Take 5 seconds or more."));
        }
        let folder = self.folder.clone().filter(|folder| !self.shared || self.reaches(pc, folder)).unwrap_or_else(|| self.usual(pc));
        let number = |n: u32| (n > 0).then(|| n.to_string());
        let new = [
            ("output_folder", Some(pc.shown(&folder).to_string_lossy().into_owned())),
            ("autostart_log", number(wish.start)),
            ("log_duration", number(wish.length)),
            ("no_display", wish.hidden.then(String::new)),
            // each frame, and not only one now and then
            ("log_interval", Some("0".into())),
        ];
        let old = fs::read_to_string(&self.file).unwrap_or_default();
        let text = with(&old, &new);
        if text == old && folder.is_dir() {
            return Err(tr!("It is set up like that already."));
        }
        let file = self.file.clone();
        let lines: Vec<String> = new.iter().filter_map(|(key, value)| Some(format!("    {}", written(key, value.as_ref()?)))).collect();
        let gone: Vec<String> = (old.lines().map(str::trim).filter(|line| !text.lines().any(|new| new.trim() == *line)))
            .map(|line| format!("    {}", printable(line, 200)))
            .collect();
        let mut note = vec![tr!("These lines go into {file}, the settings of MangoHud:", file = shown(pc, &file)), lines.join("\n")];
        if !gone.is_empty() {
            note.extend([tr!("These lines are there now, and are replaced or taken out:"), gone.join("\n")]);
        }
        note.extend([
            tr!("Everything else in the file stays."),
            tr!(
                "They count for every game that starts with MangoHud and has no other settings of its own. A file for one game comes first, and so does MANGOHUD_CONFIG in its launch options."
            ),
        ]);
        let others: Vec<String> = in_folder(file.parent().unwrap_or(&file))
            .iter()
            .filter(|one| **one != file && one.extension().is_some_and(|kind| kind == "conf"))
            .map(|one| printable(&name_of(one), 100))
            .collect();
        if !others.is_empty() {
            note.push(tr!("Such files are here: {files}", files = others.join(", ")));
        }
        if self.shared {
            note.push(tr!(
                "{name} uses the settings of the system, so they count for programs of the system too, and both write into {folder}.",
                name = self.name,
                folder = shown(pc, &folder)
            ));
        } else if self.app.is_none() && !file.parent().is_some_and(Path::is_dir) {
            let there = |app: &str| pc.home.join(".var/app").join(app).is_dir() && sees_the_systems(pc, app);
            let boxed: Vec<&str> = BOXED.iter().filter(|(app, _)| there(app)).map(|(_, name)| *name).collect();
            if !boxed.is_empty() {
                note.push(tr!(
                    "From then on, these use this file instead of their own: {names}. Set up recordings for them after that.",
                    names = boxed.join(", ")
                ));
            }
        }
        let title = tr!("Set up recordings for {name}", name = self.name);
        let work = job(move |pc, emit| {
            let done = fs::create_dir_all(&folder).and_then(|()| fs::create_dir_all(file.parent().unwrap_or(&file))).and_then(|()| {
                // another program can have changed it since the question
                let now = fs::read_to_string(&file).or_else(|e| if e.kind() == ErrorKind::NotFound { Ok(String::new()) } else { Err(e) })?;
                keep_private(&file, with(&now, &new))
            });
            match done {
                Ok(()) => {
                    emit.line(&tr!("Written: {file}", file = shown(pc, &file)));
                    ended::DONE
                }
                Err(e) => {
                    emit.line(&tr!("{file} couldn't be written: {error}", file = shown(pc, &file), error = reason(&e)));
                    ended::FAILED
                }
            }
        });
        Ok(Fix { record: "tool".into(), group: String::new(), ..Fix::own("recordings-setup", title, note.join("\n"), work) })
    }
}

// ---------- reading them ----------

/// The numbers of one recording. None: MangoHud didn't write that down.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Numbers {
    pub frames: usize,
    pub seconds: f64,
    /// Frames per second: all of the time, and in the slowest 1 % and 0.1 % of the frames.
    pub average: f64,
    pub low: f64,
    pub lowest: f64,
    /// Milliseconds that a frame in the middle takes, and one of the slowest 1 %.
    pub usual: f64,
    pub slow: f64,
    /// Frames that took more than twice as long as usual, in each minute.
    pub hitches: f64,
    /// Only one frame now and then was written down. So nobody knows how slow the slowest ones were.
    pub sampled: bool,
    pub cpu: Option<f64>,
    pub gpu: Option<f64>,
    pub cpu_heat: Option<f64>,
    pub gpu_heat: Option<f64>,
    pub power: Option<f64>,
    /// GB at most.
    pub memory: Option<f64>,
    pub video_memory: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Recording {
    pub file: PathBuf,
    pub game: String,
    /// When it ended.
    pub at: f64,
    pub numbers: Numbers,
    /// What it ran on: the graphics card, its driver and the kernel.
    pub on: Vec<String>,
    /// For a graph: for each part of the time, the usual and the longest time of a frame in milliseconds.
    pub curve: Vec<(f32, f32)>,
    /// What the user wrote about it, or the version of Proton if that is certain.
    pub note: String,
}

/// The row with the names, and those below it.
fn columns(text: &str) -> Option<(Vec<&str>, impl Iterator<Item = Vec<&str>>)> {
    let mut lines = text.lines();
    let names = lines.by_ref().map(|line| line.split(',').map(str::trim).collect::<Vec<_>>()).find(|names| names.contains(&"frametime"))?;
    Some((names, lines.map(|line| line.split(',').map(str::trim).collect())))
}

/// What the file says. None: it isn't one, or there are too few frames in it.
fn numbers(text: &str) -> Option<(Numbers, Vec<(f32, f32)>)> {
    let (names, rows) = columns(text)?;
    let column = |name: &str| names.iter().position(|one| *one == name);
    let time = column("frametime")?;
    let extra = ["cpu_load", "gpu_load", "cpu_temp", "gpu_temp", "gpu_power", "ram_used", "gpu_vram_used"].map(column);
    let mut sums = [(0.0_f64, 0.0_f64, 0_usize); 7];
    let mut frames: Vec<f64> = vec![];
    // billionths of a second since the start, of the first frame and of the last one
    let (elapsed, mut clock) = (column("elapsed"), None);
    for row in rows {
        let number = |at: usize| row.get(at).and_then(|word| word.parse::<f64>().ok()).filter(|n| n.is_finite());
        let Some(one) = number(time).filter(|ms| *ms > 0.0) else { continue };
        frames.push(one);
        if let Some(now) = elapsed.and_then(number) {
            clock = Some((clock.map_or(now, |(first, _)| first), now));
        }
        for (sum, at) in sums.iter_mut().zip(extra) {
            if let Some(n) = at.and_then(number) {
                *sum = (sum.0 + n, sum.1.max(n), sum.2 + 1);
            }
        }
    }
    if frames.len() < 10 {
        return None;
    }
    let all: f64 = frames.iter().sum();
    let span = clock.map_or(0.0, |(first, last)| (last - first) / 1e6);
    let sampled = span > all * 1.5 + 500.0;
    let time = if sampled { span } else { all };
    let mut sorted = frames.clone();
    sorted.sort_by(|a, b| b.total_cmp(a));
    let slowest = |part: f64| sorted[((sorted.len() as f64 * part) as usize).saturating_sub(1).min(sorted.len() - 1)];
    let usual = sorted[sorted.len() / 2];
    // nothing that measures it says 0 all of the time
    let mean = |n: usize| (sums[n].2 > 0 && sums[n].1 > 0.0).then(|| sums[n].0 / sums[n].2 as f64);
    let most = |n: usize| (sums[n].1 > 0.0).then_some(sums[n].1);
    let result = Numbers {
        frames: frames.len(),
        seconds: time / 1000.0,
        // the frames between the samples aren't known, so each sample stands for the same time
        average: if sampled { frames.iter().map(|ms| 1000.0 / ms).sum::<f64>() / frames.len() as f64 } else { 1000.0 * frames.len() as f64 / all },
        low: 1000.0 / slowest(0.01),
        lowest: 1000.0 / slowest(0.001),
        usual,
        slow: slowest(0.01),
        hitches: frames.iter().filter(|ms| **ms > usual * 2.0).count() as f64 / (all / 60_000.0),
        sampled,
        cpu: mean(0),
        gpu: mean(1),
        cpu_heat: mean(2),
        gpu_heat: mean(3),
        power: mean(4),
        memory: most(5),
        video_memory: most(6),
    };
    let mut parts = vec![(0.0_f64, 0.0_f64, 0_usize); PARTS];
    let mut so_far = 0.0;
    for ms in &frames {
        let part = &mut parts[((so_far / all * PARTS as f64) as usize).min(PARTS - 1)];
        *part = (part.0 + ms, part.1.max(*ms), part.2 + 1);
        so_far += ms;
    }
    let mut last = (frames[0] as f32, frames[0] as f32);
    let curve = parts.into_iter().map(|(sum, most, n)| {
        if n > 0 {
            last = ((sum / n as f64) as f32, most as f32);
        }
        last // one long frame fills several parts
    });
    Some((result, curve.collect()))
}

/// The card, its driver and the kernel, from the two lines at the top.
fn ran_on(text: &str) -> Vec<String> {
    let mut lines = text.lines().take(10).skip_while(|line| !line.starts_with("os,cpu,gpu"));
    let (Some(names), Some(values)) = (lines.next(), lines.next()) else { return vec![] };
    let all: BTreeMap<&str, &str> = names.split(',').zip(values.split(',')).collect();
    let of = |name: &str| all.get(name).map(|value| printable(value.trim(), 100)).filter(|value| !value.is_empty());
    ["gpu", "driver", "kernel"].into_iter().filter_map(of).collect()
}

/// The name of the game: the file is called "name_2026-12-31_15-04-05.csv".
fn game_of(file: &Path) -> Option<String> {
    let name = file.file_name()?.to_str()?.strip_suffix(".csv")?;
    let at = name.len().checked_sub("_2026-12-31_15-04-05".len())?;
    let (game, stamp) = (name.get(..at)?, name.get(at..)?);
    let fits = stamp.bytes().zip("_0000-00-00_00-00-00".bytes()).all(|(b, form)| if form == b'0' { b.is_ascii_digit() } else { b == form });
    (fits && !game.is_empty()).then(|| printable(game, 100))
}

/// What was read before, so that only new files take time.
#[derive(Debug, Clone, Default)]
pub struct Known(BTreeMap<(PathBuf, u64, i64), Option<Recording>>);

/// The recordings in all folders that they can go to, with the newest first.
pub fn all(pc: &Pc, setups: &[Setup], known: &mut Known) -> Vec<Recording> {
    let mut folders: Vec<PathBuf> = setups.iter().flat_map(|setup| setup.folder.clone().into_iter().chain([setup.usual(pc)])).collect();
    folders.sort();
    folders.dedup();
    let mut files = vec![];
    for file in folders.iter().flat_map(|folder| in_folder(folder)) {
        let Some(about) = file.symlink_metadata().ok().filter(|about| about.is_file() && about.len() <= LARGEST) else { continue };
        if game_of(&file).is_some() {
            files.push((about.mtime(), file, about.len()));
        }
    }
    files.sort_by(|a, b| b.cmp(a));
    let mut next = Known::default();
    let mut notes = Notes::read(pc);
    let mut found = vec![];
    for (at, file, size) in files.into_iter().take(MOST) {
        let key = (file.clone(), size, at);
        let one = known.0.remove(&key).unwrap_or_else(|| {
            let text = String::from_utf8_lossy(&fs::read(&file).ok()?).into_owned();
            let (numbers, curve) = numbers(&text)?;
            Some(Recording { game: game_of(&file)?, at: at as f64, numbers, on: ran_on(&text), curve, note: String::new(), file: file.clone() })
        });
        found.extend(one.clone());
        next.0.insert(key, one);
    }
    notes.fill(pc, &mut found);
    *known = next;
    found
}

// ---------- which version it was ----------

/// What is known of each recording: its game and its version of Proton, or what the user wrote.
struct Notes(Map<String, Json>);

fn notes_file(pc: &Pc) -> PathBuf {
    names::data(pc).join("recordings.json")
}

fn name_of(file: &Path) -> String {
    file.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

impl Notes {
    fn read(pc: &Pc) -> Notes {
        let text = library::slurp(&notes_file(pc)).and_then(|text| serde_json::from_slice(&text).ok());
        Notes(if let Some(Json::Object(all)) = text { all } else { Map::new() })
    }

    /// The version of Proton is only certain until another one works on the data of the game. So it is written down as soon as a recording is seen.
    fn fill(&mut self, pc: &Pc, all: &mut [Recording]) {
        let new: Vec<&Recording> = all.iter().filter(|one| !self.0.contains_key(&name_of(&one.file))).collect();
        if !new.is_empty() {
            let versions = versions(pc, &new.iter().map(|one| one.game.to_lowercase()).collect());
            for one in new {
                let began = one.at - one.numbers.seconds;
                let version = versions.get(&one.game.to_lowercase()).filter(|(_, since)| *since <= began);
                self.0.insert(name_of(&one.file), version.map_or("", |(name, _)| name).into());
            }
            let _ = self.write(pc);
        }
        for one in all {
            one.note = self.0.get(&name_of(&one.file)).and_then(Json::as_str).map(|note| printable(note, 200)).unwrap_or_default();
        }
    }

    fn write(&self, pc: &Pc) -> std::io::Result<()> {
        keep_private(&notes_file(pc), Json::Object(self.0.clone()).to_string())
    }
}

/// Another note for this recording.
pub fn write_note(pc: &Pc, file: &Path, note: &str) -> Result<(), String> {
    let mut notes = Notes::read(pc);
    notes.0.insert(name_of(file), printable(note.trim(), 200).into());
    notes.write(pc).map_err(|e| tr!("The note couldn't be written: {error}", error = reason(&e)))
}

/// The version of Proton that last changed the data of the games of Steam with these programs, and since when. A program that several games have
/// says nothing.
fn versions(pc: &Pc, programs: &std::collections::BTreeSet<String>) -> BTreeMap<String, (String, f64)> {
    let mut found = BTreeMap::new();
    let mut seen: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut several = std::collections::BTreeSet::new();
    for place in library::places(pc) {
        for game in library::installed(pc, &place.home) {
            let inside: std::collections::BTreeSet<String> = programs_in(&game.folder, programs).into_iter().collect();
            for program in &inside {
                if seen.insert(program.clone(), game.folder.clone()).is_some_and(|other| other != game.folder) {
                    several.insert(program.clone());
                }
            }
            let file = game.library.join(format!("steamapps/compatdata/{}/version", game.number));
            let Some((text, about)) = fs::read_to_string(&file).ok().zip(file.metadata().ok()) else { continue };
            let Some(version) = text.lines().next().map(|line| printable(line.trim(), 100)).filter(|line| !line.is_empty()) else { continue };
            let version = if version.starts_with(|c: char| c.is_ascii_digit()) { format!("Proton {version}") } else { version };
            found.extend(inside.into_iter().map(|program| (program, (version.clone(), about.mtime() as f64))));
        }
    }
    found.retain(|program, _| !several.contains(program));
    found
}

/// Which of these programs are in the folder of a game. It doesn't look at everything in a very large one.
fn programs_in(folder: &Path, wanted: &std::collections::BTreeSet<String>) -> Vec<String> {
    let (mut found, mut left, mut looked) = (vec![], vec![(folder.to_path_buf(), 0)], 0);
    while let Some((folder, deep)) = left.pop() {
        let Ok(all) = fs::read_dir(&folder) else { continue };
        for one in all.flatten() {
            looked += 1;
            if looked > 50_000 {
                return found;
            }
            let Ok(kind) = one.file_type() else { continue };
            if kind.is_dir() && deep < 6 {
                left.push((one.path(), deep + 1));
            } else if kind.is_file() {
                let name = one.file_name().to_string_lossy().to_lowercase();
                found.extend(name.strip_suffix(".exe").filter(|name| wanted.contains(*name)).map(String::from));
            }
        }
    }
    found
}

// ---------- comparing two ----------

/// One line of a comparison.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub what: String,
    pub first: String,
    pub second: String,
    /// How much the second one has more or less, in percent.
    pub change: String,
    /// Is the second one better? None: it is about the same, or that isn't good or bad.
    pub better: Option<bool>,
}

/// Less than that is chance.
const SAME: f64 = 2.0;

pub fn compare(first: &Numbers, second: &Numbers) -> Vec<Line> {
    let mut all = vec![];
    let mut add = |what: String, a: Option<f64>, b: Option<f64>, digits: usize, unit: &str, more_is_better: Option<bool>| {
        let word =
            |n: Option<f64>| n.map_or_else(|| "-".into(), |n| if unit.is_empty() { format!("{n:.digits$}") } else { format!("{n:.digits$} {unit}") });
        if a.is_none() && b.is_none() {
            return;
        }
        let change = a.zip(b).filter(|(a, _)| *a > 0.0).map(|(a, b)| (b - a) / a * 100.0);
        all.push(Line {
            what,
            first: word(a),
            second: word(b),
            change: change.map_or_else(String::new, |change| format!("{change:+.0} %")),
            better: change.filter(|change| change.abs() >= SAME).and_then(|change| Some((change > 0.0) == more_is_better?)),
        });
    };
    let of = |get: fn(&Numbers) -> f64| (Some(get(first)), Some(get(second)));
    let (a, b) = of(|one| one.average);
    add(tr!("Frames per second, on average"), a, b, 1, "", Some(true));
    // what is only known of one of them can't be compared
    let of = |get: fn(&Numbers) -> f64| ((!first.sampled).then(|| get(first)), (!second.sampled).then(|| get(second)));
    let (a, b) = of(|one| one.low);
    add(tr!("In the slowest 1 % of the frames"), a, b, 1, "", Some(true));
    let (a, b) = of(|one| one.lowest);
    add(tr!("In the slowest 0.1 % of the frames"), a, b, 1, "", Some(true));
    add(tr!("Usual time of a frame"), Some(first.usual), Some(second.usual), 2, "ms", Some(false));
    let (a, b) = of(|one| one.slow);
    add(tr!("Time of a slow frame (1 %)"), a, b, 2, "ms", Some(false));
    let (a, b) = of(|one| one.hitches);
    add(tr!("Hitches in each minute"), a, b, 1, "", Some(false));
    add(tr!("Processor in use"), first.cpu, second.cpu, 0, "%", None);
    add(tr!("Graphics card in use"), first.gpu, second.gpu, 0, "%", None);
    add(tr!("Temperature of the processor"), first.cpu_heat, second.cpu_heat, 0, "°C", None);
    add(tr!("Temperature of the graphics card"), first.gpu_heat, second.gpu_heat, 0, "°C", None);
    add(tr!("Power of the graphics card"), first.power, second.power, 0, "W", None);
    add(tr!("Memory of the PC, at most"), first.memory, second.memory, 1, "GB", None);
    add(tr!("Memory of the graphics card, at most"), first.video_memory, second.video_memory, 1, "GB", None);
    all
}

/// What a recording with samples can't say.
pub fn few() -> String {
    tr!("MangoHud only wrote down one frame now and then (log_interval), so nobody knows how slow the slowest ones were.")
}

/// What the comparison comes down to.
pub fn result(first: &Recording, second: &Recording) -> String {
    let (a, b) = (&first.numbers, &second.numbers);
    let change = (b.average - a.average) / a.average * 100.0;
    // the notes only say which one it is when both have one
    let noted = first.game == second.game && first.note != second.note && !first.note.is_empty() && !second.note.is_empty();
    let name = |one: &Recording, place: String| match () {
        () if noted => one.note.clone(),
        () if first.game != second.game => one.game.clone(),
        () => place,
    };
    let steady = (b.low - a.low) / a.low * 100.0;
    let uneven = !a.sampled && !b.sampled && steady.abs() >= SAME * 2.0;
    let words = match () {
        // here nobody could know whose frames the next sentence is about
        () if change.abs() < SAME && uneven => {
            let worse = if steady < 0.0 { second } else { first };
            let name = name(worse, String::new());
            match () {
                () if !name.is_empty() => {
                    tr!("Both run about equally fast on average. But the slowest frames of “{name}” are slower, and that is what one feels.", name)
                }
                () if steady < 0.0 => {
                    tr!("Both run about equally fast on average. But the slowest frames of the second one are slower, and that is what one feels.")
                }
                () => tr!("Both run about equally fast on average. But the slowest frames of the first one are slower, and that is what one feels."),
            }
        }
        () if change.abs() < SAME => tr!("Both run about equally fast."),
        () => {
            let (fast, slow, place) = if change > 0.0 { (second, first, tr!("The second one")) } else { (first, second, tr!("The first one")) };
            let percent = (fast.numbers.average / slow.numbers.average - 1.0) * 100.0;
            tr!("{name} has {n} % more frames per second.", name = name(fast, place), n = format!("{percent:.0}"))
        }
    };
    let more = match () {
        () if change.abs() < SAME || !uneven || (steady > 0.0) == (change > 0.0) => String::new(),
        () => tr!("But its slowest frames are slower, and that is what one feels."),
    };
    let other = if first.game == second.game { String::new() } else { tr!("These are two different programs.") };
    let short = if a.seconds.min(b.seconds) < 20.0 { tr!("One of them is very short, so this says little.") } else { String::new() };
    let few = if a.sampled || b.sampled { few() } else { String::new() };
    [words, more, other, short, few].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Deletes these recordings, and the short files that MangoHud puts beside them.
pub fn delete(files: Vec<PathBuf>) -> Fix {
    let names = files.iter().map(|file| name_of(file)).collect::<Vec<_>>().join("\n");
    let title = trn!("Delete {n} recording", "Delete {n} recordings", files.len());
    let work = job(move |pc, emit| {
        let never = match keep::guard(pc) {
            Ok(never) => never,
            Err(why) => {
                emit.line(&why.to_string());
                return ended::KEPT;
            }
        };
        let (mut failed, mut gone) = (0, vec![]);
        for file in &files {
            if never.covers(file) {
                failed += 1;
                emit.line(&tr!("{path} stays: {stays}.", path = shown(pc, file), stays = keep::stays()));
                continue;
            }
            match fs::remove_file(file) {
                Ok(()) => {
                    gone.push(name_of(file));
                    emit.line(&tr!("Deleted: {file}", file = shown(pc, file)));
                    let beside = file.with_file_name(name_of(file).replace(".csv", "_summary.csv"));
                    if beside != *file && beside.is_file() && !never.covers(&beside) && fs::remove_file(&beside).is_ok() {
                        emit.line(&tr!("Deleted: {file}", file = shown(pc, &beside)));
                    }
                }
                Err(e) => {
                    failed += 1;
                    emit.line(&tr!("{file} couldn't be deleted: {error}", file = shown(pc, file), error = reason(&e)));
                }
            }
        }
        // what was written about them goes, too
        let mut notes = Notes::read(pc);
        if gone.iter().filter(|name| notes.0.remove(*name).is_some()).count() > 0 {
            let _ = notes.write(pc);
        }
        step::of_many(failed, files.len())
    });
    let note = tr!("If MangoHud has written a summary beside one of them, that goes, too.");
    Fix {
        record: "tool".into(),
        group: String::new(),
        partly: step::in_part(),
        deletes: true,
        lost: names,
        ..Fix::own("recordings-delete", title, note, work)
    }
}

#[cfg(any(test, feature = "testing"))]
pub mod samples {
    use super::*;

    /// A recording as MangoHud writes it: so many frames of this length, and each hundredth one takes longer.
    pub fn csv(frames: usize, usual: f64, slow: f64) -> String {
        let mut text = String::from(
            "os,cpu,gpu,ram,kernel,driver,cpuscheduler\nExample Linux,Example CPU,Example GPU 9,32768,7.1.4,NVIDIA 610.43,schedutil\nfps,frametime,cpu_load,cpu_power,gpu_load,cpu_temp,gpu_temp,gpu_core_clock,gpu_mem_clock,gpu_vram_used,gpu_power,ram_used,swap_used,process_rss,cpu_mhz,elapsed\n",
        );
        let mut elapsed = 0.0;
        for n in 0..frames {
            let ms = if n % 100 == 50 { slow } else { usual };
            elapsed += ms;
            text += &format!("{:.3},{ms:.4},40,0,95,60,65,2500,10000,6.5,210,12.25,0,3.1,4200,{:.0}\n", 1000.0 / ms, elapsed * 1e6);
        }
        text
    }

    /// As if it had been written so many seconds after 1970.
    pub fn written_at(file: &Path, at: u64) {
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(at);
        fs::File::options().write(true).open(file).unwrap().set_modified(time).unwrap();
    }

    pub fn furnish(pc: &Pc) {
        let folder = names::data(pc).join("recordings");
        for (name, at, text) in [
            ("redhills_2026-12-30_20-15-00.csv", 1_798_661_730, csv(3000, 10.0, 25.0)),
            ("redhills_2026-12-30_20-15-00_summary.csv", 1_798_661_730, "x".into()),
            ("redhills_2026-12-31_20-15-00.csv", 1_798_748_129, csv(3600, 8.0, 40.0)),
        ] {
            pc.put(&pc.shown(&folder.join(name)).display().to_string(), text);
            written_at(&folder.join(name), at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pc::Each;

    fn pc() -> (tempfile::TempDir, Pc) {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).programs(&[(PROGRAM, 0, "")]);
        (folder, pc)
    }

    #[test]
    fn the_settings_of_mangohud() {
        let old = "# mine\nfps_limit=120\nlog_duration = 30 # short\nno_display\n";
        assert_eq!((value(old, "log_duration"), value(old, "no_display"), value(old, "x")), (Some("30"), Some(""), None));
        let new = with(old, &[("log_duration", Some("60".into())), ("no_display", None), ("output_folder", Some("/a b".into()))]);
        assert_eq!(new, "# mine\nfps_limit=120\nlog_duration=60\noutput_folder=/a b\n");
        assert_eq!(with("", &[("no_display", Some(String::new()))]), "no_display\n");
    }

    #[test]
    fn setting_it_up() {
        let (_folder, pc) = pc();
        pc.put("/home/alex/.config/MangoHud/MangoHud.conf", "gpu_temp\n");
        let one = setups(&pc).remove(0);
        assert_eq!((one.about(&pc).as_str(), one.there), ("Not set up yet.", true));
        assert!(one.fix(&pc, &Wish { length: 2, ..Wish::default() }).is_err());
        let wish = Wish { start: 20, length: 60, hidden: true };
        let fix = one.fix(&pc, &wish).unwrap();
        assert!(fix.note.contains("autostart_log=20") && fix.note.contains("no_display"), "{}", fix.note);
        let mut said = String::new();
        let run = fix.job.as_ref().unwrap();
        assert_eq!(run(&pc, &mut Each(|line: &str| said += line)).code, ended::DONE, "{said}");
        let text = pc.read("/home/alex/.config/MangoHud/MangoHud.conf").unwrap();
        assert_eq!(
            text,
            "gpu_temp\noutput_folder=/home/alex/.local/share/tux-crew/recordings\nautostart_log=20\nlog_duration=60\nno_display\nlog_interval=0\n"
        );
        let one = setups(&pc).remove(0);
        assert_eq!(one.now, wish);
        assert_eq!(
            one.about(&pc),
            "It starts by itself, 20 seconds after a game with MangoHud, and with the left Shift key and F2. It ends after 60 seconds. Recordings go to ~/.local/share/tux-crew/recordings."
        );
        assert!(one.fix(&pc, &wish).unwrap_err().contains("already"));
        // what goes is named, and not only what comes
        pc.put("/home/alex/.config/MangoHud/MangoHud.conf", "gpu_temp\nautostart_log=30\nlog_interval = 100\nno_display\n");
        let note = setups(&pc).remove(0).fix(&pc, &Wish { start: 0, length: 60, hidden: true }).unwrap().note;
        let (_, gone) = note.split_once("replaced or taken out:\n").unwrap();
        assert!(gone.starts_with("    autostart_log=30\n    log_interval = 100\nEverything else in the file stays."), "{note}");
    }

    #[test]
    fn flatpaks_have_their_own() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        pc.put("/home/alex/.var/app/com.heroicgameslauncher.hgl/config/x", "");
        let all = setups(&pc);
        assert_eq!(all.iter().map(|one| (&*one.name, one.there)).collect::<Vec<_>>(), [("Heroic (Flatpak)", false)]);
        pc.put(&format!("/var/lib/flatpak/runtime/{ADD_ON}/x"), "");
        assert!(setups(&pc)[0].there && setups(&pc)[0].usual(&pc).ends_with(".var/app/com.heroicgameslauncher.hgl/data/recordings"));
    }

    /// Flatpak puts the folder of the system in the place of its own, as soon as it is there.
    #[test]
    fn a_flatpak_that_sees_the_settings_of_the_system() {
        let (_folder, pc) = pc();
        let app = "com.valvesoftware.Steam";
        pc.put(
            &format!("/home/alex/.var/app/{app}/config/MangoHud/MangoHud.conf"),
            format!("output_folder=/home/alex/.var/app/{app}/data/recordings\n"),
        );
        pc.put(&format!("/var/lib/flatpak/app/{app}/current/active/metadata"), "[Context]\nfilesystems=xdg-music:ro;xdg-config/MangoHud:ro;\n");
        let steam = |pc: &Pc| setups(pc).into_iter().find(|one| one.app == Some(app)).unwrap();
        assert!(!steam(&pc).shared && steam(&pc).about(&pc).starts_with("It starts with"));
        // setting it up for the system changes that, and says so
        let wish = Wish { length: 60, ..Wish::default() };
        let fix = setups(&pc)[0].fix(&pc, &wish).unwrap();
        assert!(fix.note.contains("instead of their own: Steam (Flatpak)."), "{}", fix.note);
        assert_eq!(fix.job.unwrap()(&pc, &mut Each(|_: &str| ())).code, ended::DONE);
        assert!(steam(&pc).shared && steam(&pc).about(&pc).contains("it can't write into the folder that stands there"), "{}", steam(&pc).about(&pc));
        let fix = steam(&pc).fix(&pc, &wish).unwrap();
        assert!(fix.note.contains(&format!("both write into ~/.var/app/{app}/data/recordings")), "{}", fix.note);
        assert_eq!(fix.job.unwrap()(&pc, &mut Each(|_: &str| ())).code, ended::DONE);
        assert!(pc.read("/home/alex/.config/MangoHud/MangoHud.conf").unwrap().contains(&format!("output_folder=/home/alex/.var/app/{app}/data")));
        assert!(steam(&pc).about(&pc).starts_with("It starts with") && setups(&pc)[0].about(&pc).starts_with("It starts with"));
        // somebody has taken this right away
        pc.put(&format!("/home/alex/.local/share/flatpak/overrides/{app}"), "[Context]\nfilesystems=!xdg-config/MangoHud;\n");
        assert!(!steam(&pc).shared);
    }

    #[test]
    fn only_a_frame_now_and_then() {
        let text = |step: f64| {
            let row = |n: usize| format!("100,{},{:.0}\n", if n % 10 == 5 { 20 } else { 10 }, step * n as f64 * 1e6);
            "fps,frametime,elapsed\n".to_string() + &(0..600).map(row).collect::<String>()
        };
        let (few_of_them, _) = numbers(&text(100.0)).unwrap();
        assert!(few_of_them.sampled && (few_of_them.seconds - 59.9).abs() < 0.01 && (few_of_them.average - 95.0).abs() < 0.01, "{few_of_them:?}");
        let (each, _) = numbers(&text(11.0)).unwrap();
        assert!(!each.sampled && (each.seconds - 6.6).abs() < 0.01, "{each:?}");
        let lines = compare(&each, &few_of_them);
        let slow = lines.iter().find(|line| line.what.starts_with("In the slowest 1 %")).unwrap();
        assert_eq!((slow.first.as_str(), slow.second.as_str(), slow.change.as_str(), slow.better), ("50.0", "-", "", None));
    }

    #[test]
    fn what_a_recording_says() {
        let (numbers, curve) = numbers(&samples::csv(3000, 10.0, 25.0)).unwrap();
        let near = |a: f64, b: f64| (a - b).abs() < 0.01;
        assert!(near(numbers.average, 98.52) && near(numbers.low, 40.0) && near(numbers.lowest, 40.0), "{numbers:?}");
        assert!(near(numbers.usual, 10.0) && near(numbers.seconds, 30.45) && near(numbers.hitches, 59.11), "{numbers:?}");
        assert_eq!((numbers.gpu, numbers.video_memory, curve.len()), (Some(95.0), Some(6.5), PARTS));
        assert!(curve.iter().any(|(_, most)| *most == 25.0));
        // other versions have other columns, and more lines above them
        let other = "v1\n0.8.2\n---SYSTEM INFO---\nos,cpu,gpu,ram,kernel,driver\na,b,Card,1,7.0,D\n---FRAME METRICS---\nfps,frametime,elapsed\n"
            .to_string()
            + &"100,10,1\n".repeat(20)
            + "100,";
        let (numbers, _) = super::numbers(&other).unwrap();
        assert_eq!((numbers.frames, numbers.gpu, numbers.average), (20, None, 100.0));
        assert_eq!(ran_on(&other), ["Card", "D", "7.0"]);
        assert_eq!((super::numbers("fps,frametime\n1,2\n"), super::numbers("other")), (None, None));
    }

    #[test]
    fn names_of_the_files() {
        assert_eq!(game_of(Path::new("/x/My Game_2026-12-31_15-04-05.csv")).as_deref(), Some("My Game"));
        for other in ["/x/a_2026-12-31_15-04-05_summary.csv", "/x/notes.csv", "/x/_2026-12-31_15-04-05.csv", "/x/ü.csv"] {
            assert_eq!(game_of(Path::new(other)), None);
        }
    }

    #[test]
    fn all_of_them_and_their_notes() {
        let (_folder, pc) = pc();
        samples::furnish(&pc);
        pc.put(
            &format!("{}/steamapps/appmanifest_77.acf", crate::steam::samples::HOME),
            "\"AppState\"\n{\n\"appid\" \"77\"\n\"name\" \"Red Hills\"\n\"installdir\" \"Hills\"\n}\n",
        );
        pc.put(&format!("{}/steamapps/common/Hills/bin/RedHills.exe", crate::steam::samples::HOME), "x");
        let version = format!("{}/steamapps/compatdata/77/version", crate::steam::samples::HOME);
        pc.put(&version, "GE-Proton10-4\n");
        let own = names::data(&pc).join("recordings");
        samples::written_at(&own.join("redhills_2026-12-30_20-15-00.csv"), 1000);
        samples::written_at(&pc.path(&version), 5000);
        samples::written_at(&own.join("redhills_2026-12-31_20-15-00.csv"), 9000);
        let mut known = Known::default();
        let found = all(&pc, &setups(&pc), &mut known);
        let said: Vec<_> = found.iter().map(|one| (one.game.as_str(), one.note.as_str(), one.at)).collect();
        assert_eq!(said, [("redhills", "GE-Proton10-4", 9000.0), ("redhills", "", 1000.0)], "another version made the first one");
        // once written down, it stays, also with another version now
        pc.put(&version, "GE-Proton11-1\n");
        write_note(&pc, &found[1].file, " Proton 9 ").unwrap();
        let again = all(&pc, &setups(&pc), &mut known);
        assert_eq!((again[0].note.as_str(), again[1].note.as_str(), known.0.len()), ("GE-Proton10-4", "Proton 9", 2));
        // gone, with the short file beside it
        let fix = delete(vec![again[1].file.clone()]);
        assert!(fix.lost == "redhills_2026-12-30_20-15-00.csv" && fix.deletes);
        fix.job.unwrap()(&pc, &mut Each(|_: &str| ()));
        assert_eq!(in_folder(&own).len(), 1);
        assert!(!pc.read("/home/alex/.local/share/tux-crew/recordings.json").unwrap().contains("Proton 9"), "nor what was written about it");
        // two games with a program of this name
        pc.put(
            &format!("{}/steamapps/appmanifest_78.acf", crate::steam::samples::HOME),
            "\"AppState\"\n{\n\"appid\" \"78\"\n\"name\" \"Other\"\n\"installdir\" \"Other\"\n}\n",
        );
        let programs = ["redhills".to_string()].into();
        assert_eq!(versions(&pc, &programs).len(), 1);
        pc.put(&format!("{}/steamapps/common/Other/redhills.exe", crate::steam::samples::HOME), "x");
        assert_eq!(versions(&pc, &programs), BTreeMap::new());
    }

    #[test]
    fn what_never_goes() {
        let (_folder, pc) = pc();
        samples::furnish(&pc);
        let own = names::data(&pc).join("recordings");
        let delete = |name: &str| {
            let mut said = String::new();
            let code = delete(vec![own.join(name)]).job.unwrap()(&pc, &mut Each(|line: &str| said += line)).code;
            (code, said)
        };
        let name = "redhills_2026-12-30_20-15-00.csv";
        keep::save(&pc, &[keep::folder(&own)]).unwrap();
        assert!(delete(name).1.ends_with("stays: it is on your never-touch list."));
        fs::write(keep::file(&pc), "x").unwrap();
        assert_eq!(delete(name).0, ended::KEPT);
        assert_eq!(in_folder(&own).len(), 3);
        keep::save(&pc, &[]).unwrap();
        // the summary only goes with its recording, and is named, too
        let summary = own.join("away_summary.csv");
        fs::write(&summary, "x").unwrap();
        let (code, said) = delete("away.csv");
        assert!(code == ended::FAILED && said.contains("couldn't be deleted") && summary.is_file(), "{said}");
        fs::write(own.join("away.csv"), "x").unwrap();
        let (code, said) = delete("away.csv");
        assert!(code == ended::DONE && said.contains("away_summary.csv") && !summary.exists(), "{said}");
        assert_eq!((delete(name).0, in_folder(&own).len()), (ended::DONE, 1));
    }

    #[test]
    fn two_beside_each_other() {
        let of = |frames, usual, slow| numbers(&samples::csv(frames, usual, slow)).unwrap().0;
        let (first, second) = (of(3000, 10.0, 25.0), of(3600, 8.0, 40.0));
        let lines = compare(&first, &second);
        assert_eq!(
            lines[0],
            Line {
                what: "Frames per second, on average".into(),
                first: "98.5".into(),
                second: "120.2".into(),
                change: "+22 %".into(),
                better: Some(true)
            }
        );
        assert_eq!((lines[1].change.as_str(), lines[1].better, lines[3].better), ("-38 %", Some(false), Some(true)));
        assert_eq!((lines[7].what.as_str(), lines[7].better), ("Graphics card in use", None));
        let recording = |numbers: Numbers, note: &str| Recording {
            file: "/x".into(),
            game: "hills".into(),
            at: 0.0,
            numbers,
            on: vec![],
            curve: vec![],
            note: note.into(),
        };
        let (first, second) = (recording(first, "Proton 9"), recording(second, "GE-Proton10-4"));
        assert_eq!(
            result(&first, &second),
            "GE-Proton10-4 has 22 % more frames per second. But its slowest frames are slower, and that is what one feels."
        );
        assert_eq!(result(&first, &first), "Both run about equally fast.");
        // as fast, but not as even: it has to be said which one is meant, in whatever order they stand
        let uneven = |note: &str, average: f64| Recording {
            note: note.into(),
            numbers: Numbers { average, low: first.numbers.low / 2.0, ..first.numbers.clone() },
            ..first.clone()
        };
        for average in [first.numbers.average * 1.005, first.numbers.average * 0.995] {
            let named = uneven("Worse", average);
            let words = "Both run about equally fast on average. But the slowest frames of “Worse” are slower, and that is what one feels.";
            assert_eq!([result(&first, &named), result(&named, &first)], [words, words]);
            let bare = uneven("", average);
            assert!(result(&first, &bare).contains("frames of the second one are") && result(&bare, &first).contains("frames of the first one are"));
        }
        let second = Recording { note: String::new(), ..second };
        assert!(result(&first, &second).starts_with("The second one has 22 %") && result(&second, &first).starts_with("The first one has 22 %"));
    }
}
