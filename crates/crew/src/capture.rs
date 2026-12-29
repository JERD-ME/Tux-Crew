// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Camera and microphone: what uses them now, and what this PC remembers about it.
//!
//! Linux writes down nowhere when an app used the camera or the microphone. Two things are left behind by chance: the sound system remembers
//! the volume of every app that ever recorded something, and the desktop remembers which apps it asked the user about. Anything more needs a
//! history of our own. It is off until the user turns it on, and then the part that watches for the alerts writes it (see `alerts`).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::LazyLock;

use regex::{Regex, bytes};
use serde_json::{Value, json};

use crate::files::keep_private;
use crate::names;
use crate::odd;
use crate::pc::{Pc, in_folder};
use crate::settings;
use crate::text::printable;
use crate::tr;

/// Entries.
const MOST: usize = 500;
/// How long they stay.
pub const DAYS: i64 = 90;
/// Seconds that don't end a use.
const GAP: f64 = 60.0;
/// How often an open one is saved, in seconds.
const SAVE: f64 = 300.0;
/// The kernel cuts names at 15 letters.
const SERVERS: [&str; 6] = ["pipewire", "wireplumber", "pulseaudio", "pipewire-pulse", "pipewire-media-session", "pipewire-media-"];
/// The year 9999.
const LAST: i64 = 253_402_214_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Device {
    Camera,
    Microphone,
    Sound,
}

impl Device {
    /// As it stands in the history, and for the first two also in what the desktop remembers.
    pub fn word(self) -> &'static str {
        match self {
            Device::Camera => "camera",
            Device::Microphone => "microphone",
            Device::Sound => "sound",
        }
    }

    fn of(word: &str) -> Option<Device> {
        [Device::Camera, Device::Microphone, Device::Sound].into_iter().find(|d| d.word() == word)
    }

    pub fn title(self) -> String {
        match self {
            Device::Camera => tr!("Camera"),
            Device::Microphone => tr!("Microphone"),
            Device::Sound => tr!("The PC's own sound"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Use {
    pub app: String,
    pub what: Device,
}

/// Any program can write what it likes there. Chromium and its relatives call themselves "Chromium input".
fn clean(name: &str) -> String {
    let name = printable(name, 80);
    name.strip_suffix(" input").filter(|n| !n.is_empty()).map(String::from).unwrap_or(name)
}

fn or_nameless(name: String) -> String {
    if name.is_empty() { tr!("An app without a name") } else { name }
}

// ---------- now -----------------------------------------------------------------

/// And whether the sound server could be asked. If not, only programs that open the devices themselves are found.
pub fn look(pc: &Pc) -> (Vec<Use>, bool) {
    let (mut found, cards) = pipewire(pc);
    let (programs, pulse_runs) = direct(pc);
    let (by_pulse, answered) = pulse(pc);
    found.extend(programs);
    found.extend(by_pulse);
    (found.into_iter().collect(), answered || cards && !pulse_runs)
}

pub fn now(pc: &Pc) -> Vec<Use> {
    look(pc).0
}

/// What a program says as JSON. Null when it doesn't. Asking such a value for a part that it doesn't have gives null as well.
fn read(pc: &Pc, command: &[&str]) -> Value {
    odd::json(pc, &["CAMERA AND MIC"], 10.0, command, |said| said.is_array() || said.is_object()).unwrap_or_default()
}

fn answer(pc: &Pc, command: &[&str]) -> Vec<Value> {
    if let Value::Array(all) = read(pc, command) { all } else { vec![] }
}

/// A value as text, also when a program put something else there than it should. "" when there is none.
fn said(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null | Value::Bool(false) => String::new(),
        other => other.to_string(),
    }
}

/// The first of these that says something.
fn first_of(values: &[&Value]) -> String {
    values.iter().map(|v| said(v)).find(|text| !text.is_empty()).unwrap_or_default()
}

/// And whether it knows a sound card. On some systems it only does the video.
fn pipewire(pc: &Pc) -> (BTreeSet<Use>, bool) {
    let objects = answer(pc, &["pw-dump"]);
    let of = |kind: &str| -> HashMap<u64, &Value> {
        let its = objects.iter().filter(|o| o["type"].as_str().and_then(|t| t.rsplit_once(':')).is_some_and(|(_, k)| k == kind));
        its.filter_map(|o| Some((o["id"].as_u64()?, &o["info"]))).collect()
    };
    let (nodes, clients) = (of("Node"), of("Client"));
    let mut sources: HashMap<u64, HashSet<u64>> = HashMap::new();
    for link in of("Link").values() {
        if let (Some(to), Some(from)) = (link["input-node-id"].as_u64(), link["output-node-id"].as_u64()) {
            sources.entry(to).or_default().insert(from);
        }
    }
    let mut found = BTreeSet::new();
    for (id, node) in &nodes {
        let p = &node["props"];
        let client = p["client.id"].as_u64().and_then(|id| clients.get(&id)).map_or(&Value::Null, |c| &c["props"]);
        let mut kind = said(&p["media.class"]);
        if kind.is_empty() && p["client.api"] == "jack" {
            kind = "Stream/Input/Audio".into(); // programs for JACK don't say it
        }
        // the last one is a volume meter, such as in the sound settings
        if !kind.starts_with("Stream/Input/") || node["state"] != "running" || said(&p["stream.monitor"]).eq_ignore_ascii_case("true") {
            continue;
        }
        if SERVERS.contains(&first_of(&[&p["application.process.binary"], &client["application.process.binary"]]).as_str()) {
            continue; // a filter, such as against noise. The app behind it is listed on its own
        }
        let app = or_nameless(clean(&first_of(&[&p["application.name"], &client["application.name"], &p["node.name"]])));
        for source in sources.get(id).into_iter().flatten().filter_map(|s| nodes.get(s)).map(|s| &s["props"]) {
            let from = said(&source["media.class"]);
            let what = if !kind.ends_with("Video") {
                if from.starts_with("Audio/Source") || from.starts_with("Audio/Duplex") { Device::Microphone } else { Device::Sound }
            } else if from == "Video/Source"
                && (["v4l2", "libcamera"].contains(&said(&source["device.api"]).as_str()) || source["media.role"] == "Camera")
            {
                Device::Camera
            } else {
                continue; // a shared screen
            };
            found.insert(Use { app: app.clone(), what });
        }
    }
    (found, nodes.values().any(|n| said(&n["props"]["media.class"]).starts_with("Audio/")))
}

/// PulseAudio, where it is still used, and whether a sound server answered. PipeWire answers in its place and would only say everything twice.
fn pulse(pc: &Pc) -> (BTreeSet<Use>, bool) {
    let info = read(pc, &["pactl", "-f", "json", "info"]);
    if !info.is_object() || said(&info["server_name"]).contains("PipeWire") {
        return (BTreeSet::new(), info.is_object());
    }
    let is_monitor = |s: &Value| !said(&s["monitor_source"]).is_empty() || s["properties"]["device.class"] == "monitor";
    let sources = answer(pc, &["pactl", "-f", "json", "list", "sources"]);
    let monitors: HashSet<u64> = sources.iter().filter(|s| is_monitor(s)).filter_map(|s| s["index"].as_u64()).collect();
    let records = |o: &&Value| {
        let p = &o["properties"];
        let server = SERVERS.contains(&said(&p["application.process.binary"]).as_str()) || said(&o["driver"]).starts_with("module-");
        o.is_object() && o["corked"] != true && p["media.name"] != "Peak detect" && !server
    };
    let found = answer(pc, &["pactl", "-f", "json", "list", "source-outputs"]);
    let uses = found.iter().filter(records).map(|o| {
        let p = &o["properties"];
        let of_monitor = o["source"].as_u64().is_some_and(|s| monitors.contains(&s));
        let app = or_nameless(clean(&first_of(&[&p["application.name"], &p["application.process.binary"]])));
        Use { app, what: if of_monitor { Device::Sound } else { Device::Microphone } }
    });
    (uses.collect(), true)
}

/// Programs that opened the device themselves, which the kernel only tells about the user's own programs. And whether PulseAudio runs.
fn direct(pc: &Pc) -> (BTreeSet<Use>, bool) {
    let (mut found, mut pulse_runs) = (BTreeSet::new(), false);
    for process in fs::read_dir(pc.path("/proc")).into_iter().flatten().flatten() {
        let pid = process.file_name().to_string_lossy().into_owned();
        if !is_number(&pid) {
            continue;
        }
        let Ok(name) = fs::read(process.path().join("comm")) else { continue };
        let name = String::from_utf8_lossy(&name).trim().to_string();
        if SERVERS.contains(&name.as_str()) {
            pulse_runs |= name == "pulseaudio";
            continue;
        }
        let open = fs::read_dir(process.path().join("fd")).into_iter().flatten().flatten();
        for what in open.filter_map(|fd| fs::read_link(fd.path()).ok()).filter_map(|target| device_of(pc, target.to_str()?)) {
            let app = clean(&name);
            found.insert(Use { app: if app.is_empty() { tr!("Process {pid}", pid) } else { app }, what });
        }
    }
    (found, pulse_runs)
}

fn is_number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// What is behind such a file. The c at the end of a sound device stands for capture, and a p for playback.
fn device_of(pc: &Pc, path: &str) -> Option<Device> {
    let path = path.strip_prefix("/dev/")?;
    if path.strip_prefix("video").is_some_and(is_number) {
        // small boards have parts that pack and unpack films, and those look like cameras
        const NO_CAMERA: [&str; 9] = ["codec", "decode", "encode", "-dec", "-enc", "vdec", "venc", "vpu", "jpeg"];
        let name = pc.read(format!("/sys/class/video4linux/{path}/name")).unwrap_or_default().to_lowercase();
        return (!NO_CAMERA.iter().any(|word| name.contains(word))).then_some(Device::Camera);
    }
    let (card, device) = path.strip_prefix("snd/pcmC")?.strip_suffix('c')?.split_once('D')?;
    (is_number(card) && is_number(device)).then_some(Device::Microphone)
}

// ---------- what the system remembers --------------------------------------------

/// Apps that recorded sound at some time, and whether the sound system keeps such a list here. It has no dates.
pub fn recorders(pc: &Pc) -> (Vec<String>, bool) {
    static VOLUME: LazyLock<bytes::Regex> = LazyLock::new(|| {
        // what follows is the volume
        let pattern = r"(?-u)source-output-by-(application-name|application-id|media-role|media-name):([^\x00-\x1f]{1,200}?)B[\x00-\x09]";
        bytes::Regex::new(pattern).expect("a good pattern")
    });
    static OLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(":(volume|mute|channelVolumes|channelMap|target)$").expect("a good pattern"));
    let state = pc.env_path("XDG_STATE_HOME").unwrap_or_else(|| pc.home.join(".local/state")).join("wireplumber");
    let (mut found, mut kept) = (BTreeSet::new(), false);
    // WirePlumber since 0.5, and before
    for (file, older) in [("stream-properties", false), ("restore-stream", true)] {
        let Ok(text) = fs::read(state.join(file)) else { continue };
        kept = true;
        for (key, value) in String::from_utf8_lossy(&text).lines().filter_map(recorded) {
            let value = if older { OLDER.replace(value, "") } else { value.into() };
            found.insert(named(key, &without_backslashes(&value)));
        }
    }
    let volumes = |f: &PathBuf| f.file_name().is_some_and(|n| n.to_string_lossy().contains("-stream-volumes."));
    for data in in_folder(&pc.config_home().join("pulse")).into_iter().filter(volumes).filter_map(|f| fs::read(f).ok()) {
        kept = true;
        for m in VOLUME.captures_iter(&data) {
            found.insert(named(&String::from_utf8_lossy(&m[1]).replacen('-', ".", 1), &String::from_utf8_lossy(&m[2])));
        }
    }
    let mut found: Vec<String> = found.into_iter().filter(|name| !name.is_empty()).collect();
    found.sort_by_key(|name| name.to_lowercase());
    (found, kept)
}

/// From a line such as "Input/Audio:application.name:My\sApp={..." by which property the app is known, and its value.
fn recorded(line: &str) -> Option<(&str, &str)> {
    let (key, rest) = line.strip_prefix("Input/Audio:")?.split_once(':')?;
    let (value, _) = rest.split_once('=').filter(|(value, _)| !value.is_empty())?;
    ["application.name", "application.id", "media.role", "media.name", "node.name"].contains(&key).then_some((key, value))
}

/// WirePlumber writes a space as \s, and so on.
fn without_backslashes(text: &str) -> String {
    let (mut out, mut letters) = (String::new(), text.chars().peekable());
    while let Some(c) = letters.next() {
        let meant = match letters.peek().filter(|_| c == '\\') {
            Some('s') => ' ',
            Some('e') => '=',
            Some('o') => '[',
            Some('c') => ']',
            Some('\\') => '\\',
            _ => {
                out.push(c);
                continue;
            }
        };
        out.push(meant);
        letters.next();
    }
    out
}

fn named(key: &str, value: &str) -> String {
    let value = clean(value);
    if !value.is_empty() && key == "media.role" { tr!("An app that only told its purpose: {value}", value) } else { value }
}

/// What the user said when the desktop asked.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Answer {
    /// The id of the app. "" for apps that aren't sandboxed.
    pub app: String,
    pub what: Device,
    pub allowed: bool,
}

pub fn answers(pc: &Pc) -> Vec<Answer> {
    const NAME: &str = "org.freedesktop.impl.portal.PermissionStore";
    let path = format!("/{}", NAME.replace('.', "/"));
    let mut out = vec![];
    for what in [Device::Camera, Device::Microphone] {
        let found = read(pc, &["busctl", "--user", "--json=short", "call", NAME, &path, NAME, "Lookup", "ss", "devices", what.word()]);
        for (app, words) in found["data"][0].as_object().into_iter().flatten() {
            let has = |word: &str| words.as_array().is_some_and(|all| all.iter().any(|w| w == word));
            if has("yes") || has("no") {
                out.push(Answer { app: clean(app), what, allowed: has("yes") });
            }
        }
    }
    out.sort();
    out
}

// ---------- a history of our own ---------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub app: String,
    pub what: Device,
    pub start: i64,
    /// When it was seen last.
    pub end: i64,
    /// It still went on when this was written.
    pub open: bool,
}

impl Entry {
    fn read(row: &Value) -> Option<Entry> {
        let open = row.get("open").map_or(Some(false), Value::as_bool)?;
        let what = Device::of(row["what"].as_str()?)?;
        let entry = Entry { app: row["app"].as_str()?.into(), what, start: row["start"].as_i64()?, end: row["end"].as_i64()?, open };
        (0 < entry.start && entry.start <= entry.end && entry.end < LAST).then_some(entry)
    }
}

pub(crate) fn file(pc: &Pc) -> PathBuf {
    names::data(pc).join("devices.json")
}

/// The window deletes the file while the part that watches writes it. Alone until this is dropped.
fn alone(pc: &Pc) -> io::Result<File> {
    let path = names::runtime(pc).join(format!("{}-devices.lock", names::ID));
    let lock = OpenOptions::new().append(true).create(true).mode(0o600).open(path)?;
    lock.lock()?;
    Ok(lock)
}

fn everything(pc: &Pc) -> Vec<Entry> {
    let rows: Vec<Value> = fs::read(file(pc)).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default();
    let mut rows: Vec<Entry> = rows.iter().filter_map(Entry::read).collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.start));
    rows
}

/// The newest first, without those whose time is over.
pub fn history(pc: &Pc) -> Vec<Entry> {
    let oldest = pc.now() - (DAYS * 86400) as f64;
    let mut rows = everything(pc);
    rows.retain(|r| r.end as f64 > oldest);
    rows
}

/// Old entries also go when nothing new is written.
pub fn tidy(pc: &Pc) -> io::Result<()> {
    let _alone = alone(pc)?;
    let rows = history(pc);
    if rows.len() < everything(pc).len() { write(pc, &rows) } else { Ok(()) }
}

fn write(pc: &Pc, rows: &[Entry]) -> io::Result<()> {
    let row = |r: &Entry| json!({"app": r.app, "what": r.what.word(), "start": r.start, "end": r.end, "open": r.open});
    let rows: Vec<Value> = rows.iter().take(MOST).map(row).collect();
    // what couldn't be read isn't lost
    settings::put_aside(&file(pc), Value::is_array)?;
    keep_private(&file(pc), serde_json::to_string_pretty(&rows)?)
}

pub fn forget(pc: &Pc) -> io::Result<()> {
    let _alone = alone(pc)?;
    for one in [file(pc).with_extension("json.damaged"), file(pc)] {
        fs::remove_file(one).or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) })?;
    }
    Ok(())
}

/// Writes the history. A use that stops for a moment goes on, because browsers open the device again for every call.
#[derive(Default)]
pub struct Keeper {
    /// When it looked last.
    seen: f64,
}

impl Keeper {
    pub fn look(&mut self, pc: &Pc, uses: &[Use], at: f64) -> io::Result<()> {
        let _alone = alone(pc)?;
        let mut rows = history(pc); // read again every time, because the user can delete it
        let (mut going, mut changed) = (HashSet::new(), false);
        for r in &mut rows {
            let since = at - r.end as f64;
            let longest = if r.open { GAP + SAVE } else { GAP };
            let same = uses.iter().find(|u| u.app == r.app && u.what == r.what && !going.contains(u));
            // the clock can be set back
            if let Some(same) = same.filter(|_| (-GAP..=longest).contains(&since)) {
                going.insert(same);
                changed |= !r.open || since >= SAVE;
                r.open = true;
                if changed {
                    r.end = r.end.max(at as i64);
                }
            } else if r.open {
                // over, or broken off by a crash or by sleep
                changed = true;
                r.open = false;
                let missed = self.seen - r.end as f64;
                if 0.0 < missed && missed <= SAVE + GAP {
                    r.end = self.seen as i64;
                }
            }
        }
        let new = uses.iter().filter(|u| !going.contains(u));
        let mut all: Vec<Entry> = new.map(|u| Entry { app: u.app.clone(), what: u.what, start: at as i64, end: at as i64, open: true }).collect();
        self.seen = at;
        if all.is_empty() && !changed {
            return Ok(());
        }
        all.append(&mut rows);
        write(pc, &all)
    }

    /// The user signs out, or turned it off.
    pub fn close(&mut self, pc: &Pc) -> io::Result<()> {
        if !history(pc).iter().any(|r| r.open) {
            return Ok(());
        }
        let at = if self.seen > 0.0 { self.seen } else { pc.now() };
        self.look(pc, &[], at)
    }
}

/// The answers of PipeWire, WirePlumber and PulseAudio have the form of real ones, with made-up apps.
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::os::unix::fs::{MetadataExt, symlink};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    const WIREPLUMBER: &str = r#"[stream-properties]
Audio/Sink:node.name:auto_null={"channelVolumes":[1.000000, 1.000000], "volume":1.000000, "mute":false, "channelMap":["FL", "FR"]}
Audio/Source/Virtual:node.name:mic={"channelVolumes":[1.000000], "volume":1.000000, "mute":false, "channelMap":["MONO"]}
Input/Audio:application.name:My\sApp\s\e\s\ox\c={"channelVolumes":[1.000000, 1.000000], "volume":1.000000, "mute":false, "channelMap":[]}
Input/Audio:application.name:Example\sbrowser\sinput={"channelVolumes":[1.000000, 1.000000], "volume":1.000000, "mute":false, "channelMap":[]}
Input/Audio:media.role:Music={"channelVolumes":[1.000000, 1.000000], "volume":1.000000, "mute":false, "channelMap":["FL", "FR"]}
Output/Audio:application.name:Player={"volume":1.000000}
"#;
    const OLDER: &str = "[restore-stream]
Input/Audio:application.name:Talk:volume=1.000000
Input/Audio:application.name:Talk:mute=false
Input/Audio:application.name:Talk:channelVolumes=1.000000;1.000000;
Output/Audio:application.name:Player:volume=1.000000
";
    const DAY: f64 = 86400.0;

    /// A PC whose programs give answers that the test can change. An answer belongs to words that the command has.
    struct Bench {
        pc: Pc,
        answers: Arc<Mutex<BTreeMap<String, (i32, String)>>>,
        folder: tempfile::TempDir,
    }

    fn bench() -> Bench {
        let folder = tempfile::tempdir().unwrap();
        let answers: Arc<Mutex<BTreeMap<String, (i32, String)>>> = Arc::default();
        let known = answers.clone();
        let pc = Pc::pretend(folder.path()).at(200_000.0).answers(move |cmd| {
            known.lock().unwrap().iter().find(|(words, _)| words.split(' ').all(|w| cmd.contains(&w))).map(|(_, answer)| answer.clone())
        });
        Bench { pc, answers, folder }
    }

    impl Bench {
        fn answer(&self, words: &str, code: i32, out: impl Into<String>) {
            self.answers.lock().unwrap().insert(words.into(), (code, out.into()));
        }

        fn dump(&self, objects: &[Value]) -> Vec<Use> {
            self.answer("pw-dump", 0, json!(objects).to_string());
            now(&self.pc)
        }

        fn put(&self, name: &str, text: impl AsRef<[u8]>) {
            self.pc.put(&format!("/home/alex/{name}"), text);
        }

        fn look(&self, keeper: &mut Keeper, uses: &[Use], at: f64) {
            keeper.look(&self.pc, uses, at).unwrap();
        }

        fn shown(&self) -> Vec<(String, i64, i64, bool)> {
            history(&self.pc).into_iter().map(|r| (r.app, r.start, r.end, r.open)).collect()
        }

        fn process(&self, pid: u32, name: &str, target: &str) {
            self.pc.put(&format!("/proc/{pid}/comm"), format!("{name}\n"));
            let fd = self.pc.path(format!("/proc/{pid}/fd"));
            fs::create_dir(&fd).unwrap();
            symlink(target, fd.join("3")).unwrap();
        }
    }

    fn of(app: &str, what: Device) -> Use {
        Use { app: app.into(), what }
    }

    fn camera(app: &str) -> Use {
        of(app, Device::Camera)
    }

    fn microphone(app: &str) -> Use {
        of(app, Device::Microphone)
    }

    fn sound(app: &str) -> Use {
        of(app, Device::Sound)
    }

    fn row(app: &str, start: i64, end: i64, open: bool) -> (String, i64, i64, bool) {
        (app.into(), start, end, open)
    }

    fn node_in(state: &str, id: u64, class: &str, mut props: Value) -> Value {
        if !class.is_empty() {
            props["media.class"] = class.into();
        }
        json!({"id": id, "type": "PipeWire:Interface:Node", "info": {"state": state, "props": props}})
    }

    fn node(id: u64, class: &str, props: Value) -> Value {
        node_in("running", id, class, props)
    }

    fn link(id: u64, from: u64, to: u64) -> Value {
        json!({"id": id, "type": "PipeWire:Interface:Link", "info": {"output-node-id": from, "input-node-id": to, "state": "active"}})
    }

    // ---- now ----

    #[test]
    fn nothing_is_used() {
        let b = bench();
        assert_eq!(now(&b.pc), []);
        assert_eq!(b.dump(&[node(5, "Audio/Source", json!({}))]), []);
    }

    #[test]
    fn who_records_what() {
        let info = json!({"props": {"application.name": "Recorder", "application.process.binary": "rec"}});
        let client = json!({"id": 9, "type": "PipeWire:Interface:Client", "info": info});
        let audio = "Stream/Input/Audio";
        let filter = json!({"application.name": "noise filter", "application.process.binary": "pipewire"});
        let found = bench().dump(&[
            node(1, "Audio/Sink", json!({})),
            node(2, "Audio/Source", json!({})),
            client,
            node(3, audio, json!({"application.name": "Studio", "stream.capture.sink": true})),
            link(20, 1, 3),
            link(21, 1, 3),
            node(4, audio, json!({"application.name": "Example browser input"})),
            link(22, 2, 4),
            node(5, audio, json!({"client.id": 9})),
            link(23, 2, 5),
            node_in("suspended", 6, audio, json!({"application.name": "Paused"})),
            link(24, 2, 6),
            node(7, audio, json!({"application.name": "Volume control", "stream.monitor": true})),
            link(25, 2, 7),
            node(8, audio, filter),
            link(26, 2, 8),
            node(10, audio, json!({"application.name": "Waiting"})),
        ]);
        assert_eq!(found, [microphone("Example browser"), microphone("Recorder"), sound("Studio")]);
    }

    #[test]
    fn a_camera_and_not_a_shared_screen() {
        let found = bench().dump(&[
            node(1, "Video/Source", json!({"device.api": "v4l2"})),
            node(2, "Video/Source", json!({"media.role": "Screen"})),
            node(3, "Video/Source", json!({"media.role": "Camera"})),
            node(4, "Stream/Input/Video", json!({"application.name": "Call"})),
            link(20, 1, 4),
            node(5, "Stream/Input/Video", json!({"application.name": "Share"})),
            link(21, 2, 5),
            node(6, "Stream/Input/Video", json!({"application.name": "Snap"})),
            link(22, 3, 6),
        ]);
        assert_eq!(found, [camera("Call"), camera("Snap")]);
    }

    #[test]
    fn nonsense_from_programs() {
        let b = bench();
        let deep = "[".repeat(100_000);
        let odd = r#"[{"type": "PipeWire:Interface:Node", "id": 1, "info": 5}]"#;
        let odder = r#"[{"type": "x:Node", "info": {"props": [], "state": "running"}}]"#;
        for text in ["", "{", "5", "[5, {}]", odd, odder, &deep] {
            b.answer("pw-dump", 0, text);
            b.answer("pactl", 0, text);
            assert_eq!(now(&b.pc), []);
        }
    }

    #[test]
    fn pulseaudio_now() {
        let b = bench();
        let monitor = json!({"index": 1, "name": "out.monitor", "monitor_source": "out", "properties": {"device.class": "monitor"}});
        let mic = json!({"index": 2, "name": "mic", "monitor_source": "", "properties": {"device.class": "sound"}});
        b.answer("pactl sources", 0, json!([monitor, mic]).to_string());
        let outputs = json!([
            {"source": 2, "corked": false, "properties": {"application.name": "Talk"}},
            {"source": 1, "corked": false, "properties": {"application.name": "Studio"}},
            {"source": 2, "corked": true, "properties": {"application.name": "Paused"}},
            {"source": 2, "corked": false, "properties": {"application.name": "Volume", "media.name": "Peak detect"}},
        ]);
        b.answer("pactl source-outputs", 0, outputs.to_string());
        let both = [sound("Studio"), microphone("Talk")];
        b.answer("pactl info", 0, r#"{"server_name": "pulseaudio"}"#);
        assert_eq!(now(&b.pc), both);
        assert_eq!(b.dump(&[node(1, "Video/Source", json!({}))]), both); // PipeWire only does the video here
        assert_eq!(b.dump(&[node(1, "Audio/Sink", json!({}))]), both); // or knows the sound card without being used for it
        assert!(look(&b.pc).1);
        b.answer("pactl info", 0, r#"{"server_name": "PulseAudio (on PipeWire 1.4.2)"}"#);
        assert_eq!(b.dump(&[node(1, "Audio/Sink", json!({}))]), []); // pactl would say the same again
    }

    #[test]
    fn the_sound_servers_own_modules_are_no_apps() {
        let b = bench();
        b.answer("pactl info", 0, r#"{"server_name": "pulseaudio"}"#);
        b.answer("pactl sources", 0, json!([{"index": 2, "name": "mic", "monitor_source": ""}]).to_string());
        let echo = json!({"source": 2, "corked": false, "driver": "module-echo-cancel.c", "properties": {"media.name": "Echo-Cancel Source Stream"}});
        b.answer("pactl source-outputs", 0, json!([echo]).to_string());
        assert_eq!(now(&b.pc), []);
    }

    /// Nothing found is something else than nobody could be asked.
    #[test]
    fn whether_the_sound_can_be_known() {
        let b = bench();
        assert_eq!(look(&b.pc), (vec![], false));
        b.dump(&[node(1, "Video/Source", json!({}))]);
        assert_eq!(look(&b.pc), (vec![], false));
        b.answer("pactl info", 1, "Connection refused");
        assert_eq!(look(&b.pc), (vec![], false));
        b.dump(&[node(1, "Audio/Source", json!({}))]);
        assert_eq!(look(&b.pc), (vec![], true));
        b.pc.put("/proc/77/comm", "pulseaudio\n");
        assert_eq!(look(&b.pc), (vec![], false)); // it knows the card, but the other one is in charge
        b.answer("pactl info", 0, r#"{"server_name": "PulseAudio (on PipeWire 1.4.2)"}"#);
        assert_eq!(look(&b.pc), (vec![], true));
    }

    #[test]
    fn jack() {
        let found = bench().dump(&[
            node(1, "Audio/Source", json!({})),
            node(2, "Audio/Sink", json!({})),
            node(3, "", json!({"client.api": "jack", "node.name": "Studio"})),
            link(20, 1, 3),
            node(4, "", json!({"node.name": "Dummy-Driver"})),
            node(5, "", json!({"client.api": "jack", "node.name": "Synth"})),
            link(21, 5, 2),
            link(22, 2, 5),
        ]);
        assert_eq!(found, [microphone("Studio"), sound("Synth")]);
    }

    #[test]
    fn one_odd_program_doesnt_hide_the_others() {
        let found = bench().dump(&[
            node(1, "Audio/Source", json!({})),
            node(2, "Stream/Input/Audio", json!({"application.name": ["x"], "application.process.binary": ["a"]})),
            link(20, 1, 2),
            node(3, "Stream/Input/Audio", json!({"application.name": "Talk"})),
            link(21, 1, 3),
        ]);
        assert_eq!(found, [microphone("Talk"), microphone(r#"["x"]"#)]);
    }

    #[test]
    fn names_of_apps() {
        assert_eq!((clean("Chromium input"), clean("input"), clean(" input")), ("Chromium".into(), "input".into(), "input".into()));
        assert_eq!((clean(&"é".repeat(200)).chars().count(), clean("a\u{202e}b\x1b")), (80, "a b".into()));
        assert_eq!(or_nameless(clean("\n")), "An app without a name");
    }

    #[test]
    fn programs_that_open_the_device_themselves() {
        let b = bench();
        for (pid, name, target) in [
            (10, "ffmpeg", "/dev/video0"),
            (11, "arecord", "/dev/snd/pcmC1D0c"),
            (12, "aplay", "/dev/snd/pcmC1D0p"),
            (13, "pipewire", "/dev/video0"),
            (15, "pipewire-media-", "/dev/snd/pcmC1D0c"),
            (14, "sh", "/dev/null"),
            (16, "", "/dev/video12"),
        ] {
            b.process(pid, name, target);
        }
        assert_eq!(now(&b.pc), [camera("Process 16"), microphone("arecord"), camera("ffmpeg")]);
    }

    /// Such as on a Raspberry Pi, where a player uses the part that unpacks films.
    #[test]
    fn a_part_that_unpacks_films_is_no_camera() {
        let b = bench();
        for (number, name) in [(10, "bcm2835-codec-decode"), (19, "rpi-hevc-dec"), (0, "HD Webcam")] {
            b.pc.put(&format!("/sys/class/video4linux/video{number}/name"), format!("{name}\n"));
            b.process(100 + number, &format!("app{number}"), &format!("/dev/video{number}"));
        }
        assert_eq!(now(&b.pc), [camera("app0")]);
    }

    #[test]
    fn a_damaged_history_isnt_written_over() {
        let b = bench();
        fs::create_dir_all(file(&b.pc).parent().unwrap()).unwrap();
        fs::write(file(&b.pc), "[{\"app\": \"Old").unwrap();
        b.look(&mut Keeper::default(), &[camera("New")], 1000.0);
        b.look(&mut Keeper::default(), &[camera("New")], 2000.0);
        assert!(fs::read_to_string(file(&b.pc)).unwrap().contains("New"));
        let damaged = file(&b.pc).with_extension("json.damaged");
        assert_eq!(fs::read_to_string(&damaged).unwrap(), "[{\"app\": \"Old");
        // "Delete the whole history" means that one, too
        forget(&b.pc).unwrap();
        assert!(!damaged.exists() && !file(&b.pc).exists());
        forget(&b.pc).unwrap();
    }

    // ---- what the system remembers ----

    #[test]
    fn no_list() {
        assert_eq!(recorders(&bench().pc), (vec![], false));
    }

    #[test]
    fn wireplumber_remembers() {
        let b = bench();
        b.put(".local/state/wireplumber/stream-properties", WIREPLUMBER);
        b.put(".local/state/wireplumber/restore-stream", OLDER);
        let apps = ["An app that only told its purpose: Music", "Example browser", "My App = [x]", "Talk"].map(String::from);
        assert_eq!(recorders(&b.pc), (apps.to_vec(), true));
        assert_eq!(without_backslashes(r"a\\sb\s\x\"), r"a\sb \x\");
    }

    #[test]
    fn pulseaudio_remembers() {
        let parts: [&[u8]; 9] = [
            b"TDB file\n",
            &[0; 40],
            b"source-output-by-application-name:parecordB\x020m\x00v\x00000N0N",
            &[0; 24],
            b"\"\tV\x17\x99\x19\x01&",
            b"source-output-by-application-name:Big Bird = [x]B\x020m\x00v\x00000N0N",
            &[0; 9],
            b"sink-input-by-application-name:PlayerB\x020m\x00",
            b"source-output-by-media-role:phoneB\x020m\x00v",
        ];
        let b = bench();
        b.put(".config/pulse/0123-stream-volumes.tdb", parts.concat());
        let apps = ["An app that only told its purpose: phone", "Big Bird = [x]", "parecord"].map(String::from);
        assert_eq!(recorders(&b.pc), (apps.to_vec(), true));
    }

    #[test]
    fn a_list_without_recordings() {
        let b = bench();
        b.put(".local/state/wireplumber/stream-properties", "[stream-properties]\nOutput/Audio:application.name:Player={}\n");
        assert_eq!(recorders(&b.pc), (vec![], true));
    }

    #[test]
    fn what_the_user_answered() {
        let b = bench();
        let found = r#"{"type":"a{sas}v","data":[{"org.example.Call":["yes"],"":["no"],"org.example.Ask":["ask"]},{"type":"y","data":0}]}"#;
        b.answer("busctl camera", 0, found);
        b.answer("busctl microphone", 1, "Call failed: No entry for microphone");
        let answer = |app: &str, allowed| Answer { app: app.into(), what: Device::Camera, allowed };
        assert_eq!(answers(&b.pc), [answer("", false), answer("org.example.Call", true)]);
        for text in ["", "[]", r#"{"data": []}"#, r#"{"data": [5]}"#, r#"{"data": [{"a": 5}]}"#] {
            b.answer("busctl camera", 0, text);
            assert_eq!(answers(&b.pc), []);
        }
    }

    // ---- our own history ----

    #[test]
    fn from_beginning_to_end() {
        let (b, mut k, call) = (bench(), Keeper::default(), [camera("Call")]);
        for at in (1000..1700).step_by(10) {
            b.look(&mut k, &call, at as f64);
        }
        let first = &history(&b.pc)[0];
        assert!(first.app == "Call" && first.start == 1000 && first.end as f64 >= 1600.0 - SAVE && first.open);
        b.look(&mut k, &[], 1700.0);
        assert_eq!(b.shown(), [row("Call", 1000, 1690, false)]);
        b.look(&mut k, &call, 1720.0); // the same call, the browser only opened it again
        b.look(&mut k, &[], 1730.0);
        assert_eq!(b.shown(), [row("Call", 1000, 1720, false)]);
        b.look(&mut k, &[camera("Call"), microphone("Call")], 9000.0);
        assert_eq!(b.shown().len(), 3);
    }

    #[test]
    fn written_rarely() {
        let (b, mut k) = (bench(), Keeper::default());
        let mut versions = HashSet::new();
        for at in (1000..2000).step_by(10) {
            b.look(&mut k, &[camera("Call")], at as f64);
            let m = fs::metadata(file(&b.pc)).unwrap();
            versions.insert((m.ino(), m.mtime(), m.mtime_nsec()));
        }
        assert!(versions.len() < 6, "{}", versions.len());
        assert_eq!(b.shown()[0].1, 1000);
    }

    #[test]
    fn after_a_crash() {
        let (b, call) = (bench(), [camera("Call")]);
        b.look(&mut Keeper::default(), &call, 1000.0);
        b.look(&mut Keeper::default(), &[], 90000.0); // nobody knows how long it went on
        assert_eq!(b.shown(), [row("Call", 1000, 1000, false)]);
        b.look(&mut Keeper::default(), &call, 100_000.0);
        assert_eq!(b.shown().len(), 2);
    }

    #[test]
    fn still_going_on_after_a_crash_long_ago() {
        let (b, call) = (bench(), [camera("Call")]);
        b.look(&mut Keeper::default(), &call, 1000.0);
        b.look(&mut Keeper::default(), &call, 90000.0);
        assert_eq!(b.shown(), [row("Call", 90000, 90000, true), row("Call", 1000, 1000, false)]);
    }

    /// A PC with two systems can be hours ahead until it is online.
    #[test]
    fn a_clock_that_goes_back() {
        let (b, mut k, call) = (bench(), Keeper::default(), [camera("Call")]);
        b.look(&mut k, &call, 10000.0);
        b.look(&mut k, &[], 10010.0);
        for at in (3000..4800).step_by(10) {
            b.look(&mut k, &call, at as f64);
        }
        b.look(&mut k, &[], 4800.0);
        assert_eq!(b.shown(), [row("Call", 10000, 10000, false), row("Call", 3000, 4790, false)]);
    }

    #[test]
    fn entries_go_after_their_time_without_new_ones() {
        let mut b = bench();
        b.look(&mut Keeper::default(), &[camera("Call")], 1000.0);
        b.pc = b.pc.clone().at(1000.0 + (DAYS + 1) as f64 * DAY);
        assert_eq!(b.shown(), []);
        tidy(&b.pc).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&fs::read(file(&b.pc)).unwrap()).unwrap(), json!([]));
    }

    fn entry(more: &[(&str, Value)]) -> Value {
        let mut row = json!({"app": "Call", "what": "camera", "start": 199_000, "end": 199_500, "open": false});
        for (key, value) in more {
            row[key] = value.clone();
        }
        row
    }

    #[test]
    fn one_odd_entry_costs_only_itself() {
        let b = bench();
        let rows = json!([entry(&[]), entry(&[("new", 1.into())]), 5, {"app": "x"}, entry(&[("open", 1.into())]), entry(&[("app", "Other".into())])]);
        b.pc.put(&format!("/home/alex/.local/share/{}/devices.json", names::ID), rows.to_string());
        assert_eq!(b.shown().into_iter().map(|r| r.0).collect::<Vec<_>>(), ["Call", "Call", "Other"]);
    }

    /// Whoever deletes it waits for whoever writes, and the other way round.
    #[test]
    fn deleted_while_it_is_written() {
        let b = bench();
        b.look(&mut Keeper::default(), &[camera("Call")], 1000.0);
        let writing = alone(&b.pc).unwrap();
        let later = |what: fn(&Pc) -> io::Result<()>| {
            let pc = b.pc.clone();
            std::thread::spawn(move || what(&pc).unwrap())
        };
        let (forgets, looks) = (later(forget), later(|pc| Keeper::default().look(pc, &[], 1010.0)));
        std::thread::sleep(Duration::from_millis(200));
        assert!(!forgets.is_finished() && !looks.is_finished());
        write(&b.pc, &history(&b.pc)).unwrap();
        drop(writing);
        forgets.join().unwrap();
        looks.join().unwrap();
        assert_eq!(b.shown(), []);
    }

    #[test]
    fn signing_out() {
        let (b, mut k) = (bench(), Keeper::default());
        b.look(&mut k, &[camera("Call")], 1000.0);
        b.look(&mut k, &[camera("Call")], 1100.0);
        k.close(&b.pc).unwrap();
        assert_eq!(b.shown(), [row("Call", 1000, 1100, false)]);
    }

    #[test]
    fn deleted_meanwhile() {
        let (b, mut k) = (bench(), Keeper::default());
        b.look(&mut k, &[camera("Call")], 1000.0);
        forget(&b.pc).unwrap();
        forget(&b.pc).unwrap(); // there is nothing any more
        b.look(&mut k, &[], 1010.0);
        assert_eq!(b.shown(), []);
    }

    #[test]
    fn only_for_the_user_and_not_for_ever() {
        let (mut b, mut k) = (bench(), Keeper::default());
        for n in 0..MOST + 20 {
            b.look(&mut k, &[camera(&format!("a{n}"))], (1000 + n) as f64);
        }
        assert_eq!(b.shown().len(), MOST);
        assert_eq!(fs::metadata(file(&b.pc)).unwrap().mode() & 0o77, 0);
        b.pc = b.pc.clone().at(2000.0 + DAYS as f64 * DAY);
        b.look(&mut k, &[camera("new")], 2000.0 + DAYS as f64 * DAY);
        assert_eq!(b.shown().into_iter().map(|r| r.0).collect::<Vec<_>>(), ["new"]);
    }

    #[test]
    fn nonsense_in_the_file() {
        let b = bench();
        let deep = "[".repeat(100_000);
        let odd = [("what", json!("x")), ("start", json!("1")), ("end", json!(999_999_999_999_i64)), ("start", json!(0)), ("start", json!(1.5))];
        let odd = odd.map(|(key, value)| json!([entry(&[(key, value)])]).to_string());
        for text in ["{", "5", "[5]", r#"[{"app": 5}]"#, &deep].into_iter().chain(odd.iter().map(String::as_str)) {
            fs::create_dir_all(names::data(&b.pc)).unwrap();
            fs::write(file(&b.pc), text).unwrap();
            assert_eq!(history(&b.pc), [], "{text:.80}");
        }
        assert!(b.folder.path().exists());
    }
}
