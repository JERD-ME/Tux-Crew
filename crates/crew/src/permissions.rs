// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What installed Flatpak apps may reach, in plain words, and taking single permissions away and giving them back.
//!
//! An app asks for its permissions in its metadata. Files called overrides change them, and the later one wins: the administrator's for all
//! apps and for one app (only for apps installed for everyone), then the user's for all apps and for one app. Only the last one is written
//! here. It needs no password and counts for both kinds of installation.
//!
//! It is edited directly instead of with "flatpak override", which can only add the opposite of a denial, never remove it, and which writes the
//! whole file anew without its comments and without what that version doesn't know. A group of our own at its end notes how the file was, so that
//! giving everything back restores every byte. Flatpak ignores that group and keeps it.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::{Captures, Regex};
use serde_json::{Map, Value, json};

use crate::browsers::nice;
use crate::leftovers::is_app_id;
use crate::odd;
use crate::pc::Pc;
use crate::startup::write;
use crate::text::{is_printable, printable, reason};
use crate::tr;

const BIGGEST: u64 = 1 << 20;

/// What to know before changing something.
pub fn notes() -> Vec<String> {
    vec![
        tr!("A change applies when the app is started the next time."),
        tr!(
            "Many apps can still open a file, take a screenshot or share the screen after asking you: the window that asks belongs to the desktop, and what you choose there is allowed."
        ),
        tr!(
            "Apps can also ask the desktop for the camera, and your answer there isn't shown here. \"All devices\" reaches the camera without asking."
        ),
        tr!("Sound and the microphone are one permission. Flatpak can't separate them."),
        tr!("An app may stop working properly without something it asks for. Give it back if that happens."),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    High,
    Normal,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Permission {
    pub key: String,
    pub title: String,
    pub about: String,
    pub level: Level,
    /// Now, with all overrides.
    pub allowed: bool,
    /// The app itself asks for it.
    pub default: bool,
    /// Why it can't be changed here.
    pub locked: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct App {
    pub id: String,
    pub name: String,
    pub user_install: bool,
    pub permissions: Vec<Permission>,
    /// The installation, in flatpak's words.
    pub installation: String,
    /// Changed for this account, not by the administrator.
    pub mine: bool,
}

impl App {
    pub fn changed(&self) -> bool {
        self.permissions.iter().any(|p| p.allowed != p.default)
    }
}

// ---------- bytes that aren't text ----------------------------------------------

/// Flatpak's files don't have to be text everywhere, and what is there has to come back as it was. So each byte that isn't part of a letter
/// stands in the text as one of the last 128 characters that there are, which nobody uses.
const FIRST_BYTE: u32 = 0x10ff80;

fn stands_for(byte: u8) -> char {
    char::from_u32(FIRST_BYTE + u32::from(byte & 0x7f)).unwrap_or(char::REPLACEMENT_CHARACTER)
}

fn is_byte(c: char) -> bool {
    u32::from(c) >= FIRST_BYTE
}

fn decoded(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for part in bytes.utf8_chunks() {
        for c in part.valid().chars() {
            if is_byte(c) {
                out.extend(c.encode_utf8(&mut [0; 4]).bytes().map(stands_for));
            } else {
                out.push(c);
            }
        }
        out.extend(part.invalid().iter().map(|b| stands_for(*b)));
    }
    out
}

fn encoded(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for c in text.chars() {
        if is_byte(c) {
            out.push(0x80 | (u32::from(c) - FIRST_BYTE) as u8);
        } else {
            out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        }
    }
    out
}

/// In the notes, such a byte can also stand as "\udce9", which is no letter.
fn with_odd_bytes(json: &str) -> String {
    static ESCAPES: LazyLock<Regex> = LazyLock::new(|| {
        let pattern = r"\\u[dD][89abAB][0-9a-fA-F]{2}\\u[dD][c-fC-F][0-9a-fA-F]{2}|\\u[dD][cC]([89a-fA-F][0-9a-fA-F])|\\.";
        Regex::new(pattern).expect("a good pattern")
    });
    let one = |m: &Captures| match m.get(1).and_then(|byte| u8::from_str_radix(byte.as_str(), 16).ok()) {
        Some(byte) => stands_for(byte).to_string(),
        None => m[0].to_string(),
    };
    ESCAPES.replace_all(json, one).into_owned()
}

// ---------- the files, the way GLib reads them ---------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Shared,
    Sockets,
    Devices,
    Filesystems,
    Talk,
    SystemTalk,
}

impl Section {
    const ALL: [Section; 6] = [Section::Shared, Section::Sockets, Section::Devices, Section::Filesystems, Section::Talk, Section::SystemTalk];
    /// The keys in [Context].
    const LISTS: [Section; 4] = [Section::Shared, Section::Sockets, Section::Devices, Section::Filesystems];

    fn word(self) -> &'static str {
        match self {
            Section::Shared => "shared",
            Section::Sockets => "sockets",
            Section::Devices => "devices",
            Section::Filesystems => "filesystems",
            Section::Talk => "talk",
            Section::SystemTalk => "system-talk",
        }
    }

    fn of_key(key: &str) -> Option<Section> {
        let word = key.split('=').next()?;
        Section::ALL.into_iter().find(|s| s.word() == word)
    }

    /// The group with a line for each name.
    fn bus(self) -> Option<&'static str> {
        match self {
            Section::Talk => Some("Session Bus Policy"),
            Section::SystemTalk => Some("System Bus Policy"),
            _ => None,
        }
    }

    /// The group and the key where something about this name stands.
    fn place(self, name: &str) -> (&'static str, &str) {
        self.bus().map_or(("Context", self.word()), |group| (group, name))
    }
}

/// How far access goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    Denied,
    Reads,
    Full,
}

/// What a section says about each name, in the order in which it was said first.
#[derive(Debug, Clone, Default, PartialEq)]
struct Names(Vec<(String, Access)>);

impl Names {
    fn get(&self, name: &str) -> Option<Access> {
        self.0.iter().find(|(n, _)| n == name).map(|(_, access)| *access)
    }

    fn allows(&self, name: &str) -> bool {
        self.get(name).is_some_and(|a| a != Access::Denied)
    }

    fn set(&mut self, name: &str, access: Access) {
        match self.0.iter_mut().find(|(n, _)| n == name) {
            Some(known) => known.1 = access,
            None => self.0.push((name.into(), access)),
        }
    }

    fn allowed(&self) -> impl Iterator<Item = (&str, Access)> {
        self.0.iter().filter(|(_, a)| *a != Access::Denied).map(|(name, a)| (name.as_str(), *a))
    }
}

/// One file, or several merged.
#[derive(Debug, Clone, Default, PartialEq)]
struct Layer([Names; 6]);

impl Layer {
    fn of(&self, section: Section) -> &Names {
        &self.0[section as usize]
    }

    fn of_mut(&mut self, section: Section) -> &mut Names {
        &mut self.0[section as usize]
    }

    fn merged<'a>(layers: impl IntoIterator<Item = &'a Layer>) -> Layer {
        let mut whole = Layer::default();
        for layer in layers {
            if layer.of(Section::Filesystems).get(RESET).is_some() {
                whole.of_mut(Section::Filesystems).0.clear(); // takes away all folders that were allowed before
            }
            for section in Section::ALL {
                layer.of(section).0.iter().for_each(|(name, access)| whole.of_mut(section).set(name, *access));
            }
        }
        whole
    }
}

/// A file that GLib or Flatpak refuses.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Damaged;

const RESET: &str = "host-reset";
const OURS: [&str; 2] = ["X-TuxCrew", "X-LinuxJanitor"];
const SPACE: [char; 5] = [' ', '\t', '\r', '\u{c}', '\u{b}'];

/// Lines with their ends.
fn pieces(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

fn without_end(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

/// The name of a group, if this line begins one.
fn head(line: &str) -> Option<&str> {
    let name = line.strip_prefix('[')?.trim_end_matches([' ', '\t']).strip_suffix(']')?;
    (!name.is_empty() && !name.contains(|c: char| c.is_ascii_control() || c == '[' || c == ']')).then_some(name)
}

/// A line with a value.
struct Row<'a> {
    line: usize,
    group: &'a str,
    key: &'a str,
    /// Where the value begins.
    start: usize,
    value: &'a str,
}

fn rows<'a>(lines: &[&'a str]) -> Result<Vec<Row<'a>>, Damaged> {
    let (mut found, mut group) = (vec![], None);
    for (n, line) in lines.iter().enumerate() {
        let text = without_end(line).trim_start_matches(SPACE);
        if text.is_empty() || text.starts_with('#') {
            continue;
        }
        if let Some(name) = head(text) {
            group = Some(name);
            continue;
        }
        let (Some(group), Some((key, _)), Some((_, rest))) = (group, text.split_once('='), line.split_once('=')) else { return Err(Damaged) };
        if key.is_empty() || text.starts_with('[') {
            return Err(Damaged);
        }
        let value = rest.trim_start_matches([' ', '\t']);
        found.push(Row { line: n, group, key: key.trim_end_matches(SPACE), start: line.len() - value.len(), value: without_end(value) });
    }
    Ok(found)
}

/// The parts of a list, still escaped.
fn tokens(value: &str) -> Vec<String> {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:\\.|[^;\\])+").expect("a good pattern"));
    TOKEN.find_iter(value).map(|t| t.as_str().into()).collect()
}

fn plain(token: &str) -> Result<String, Damaged> {
    let (mut out, mut letters) = (String::new(), token.chars());
    while let Some(c) = letters.next() {
        out.push(match c {
            '\\' => match letters.next() {
                Some('s') => ' ',
                Some('n') => '\n',
                Some('t') => '\t',
                Some('r') => '\r',
                Some(c @ ('\\' | ';')) => c,
                _ => return Err(Damaged),
            },
            c if is_byte(c) => return Err(Damaged), // GLib refuses values that aren't UTF-8
            c => c,
        });
    }
    Ok(out)
}

const XDG: [(&str, &str); 13] = [
    ("desktop", "Desktop"),
    ("documents", "Documents"),
    ("download", "Downloads"),
    ("music", "Music"),
    ("pictures", "Pictures"),
    ("public-share", "Public"),
    ("templates", "Templates"),
    ("videos", "Videos"),
    ("config", "~/.config"),
    ("cache", "~/.cache"),
    ("data", "~/.local/share"),
    ("state", "~/.local/state"),
    ("run", "/run/user"),
];
const WHOLE: [&str; 5] = ["host", "host-os", "host-etc", "host-root", "home"];

fn xdg(start: &str) -> Option<&'static str> {
    let kind = start.strip_prefix("xdg-")?;
    XDG.iter().find(|(name, _)| *name == kind).map(|(_, place)| *place)
}

/// The part before the first colon that isn't escaped, without its backslashes, and the part behind it.
fn name_and_suffix(text: &str) -> (String, &str) {
    let (mut name, mut letters) = (String::new(), text.char_indices());
    while let Some((at, c)) = letters.next() {
        match c {
            ':' => return (name, &text[at + 1..]),
            '\\' => match letters.next() {
                Some((_, c)) => name.push(c),
                None => break,
            },
            c => name.push(c),
        }
    }
    (name, "")
}

/// The name Flatpak uses for a place, and how far access goes. Nothing for what Flatpak ignores.
fn folder(text: &str) -> Option<(String, Access)> {
    static DOUBLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/(?:\.?/)+").expect("a good pattern"));
    let (denied, text) = text.strip_prefix('!').map_or((false, text), |rest| (true, rest));
    let (name, suffix) = name_and_suffix(text);
    if suffix == "reset" || name == RESET {
        return (denied && ["host", RESET].contains(&name.as_str())).then(|| (RESET.into(), Access::Denied));
    }
    let name = DOUBLE.replace_all(&name, "/");
    let mut name = &*name;
    while let Some(shorter) = name.strip_suffix("/.").or_else(|| name.strip_suffix('/')).filter(|n| !n.is_empty()) {
        name = shorter;
    }
    let name = match name.strip_prefix("home/") {
        Some(rest) => format!("~/{rest}"),
        None if name == "~" => "home".into(),
        None => name.into(),
    };
    let (start, rest) = name.split_once('/').unwrap_or((&name, ""));
    let known = WHOLE.contains(&name.as_str())
        || name.starts_with("~/")
        || name.starts_with('/') && name != "/"
        || xdg(start).is_some() && (!rest.is_empty() || start != "xdg-run");
    let access = match suffix {
        _ if denied => Access::Denied,
        "ro" => Access::Reads,
        _ => Access::Full,
    };
    (known && !format!("{name}/").contains("/../")).then_some((name, access))
}

fn meaning(section: Section, token: &str) -> Result<Option<(String, Access)>, Damaged> {
    let text = plain(token)?;
    if section == Section::Filesystems {
        return Ok(folder(&text));
    }
    if let Some(rest) = text.strip_prefix("if:") {
        // new versions allow it only sometimes, older ones ignore this part
        return Ok(Some((rest.split(':').next().unwrap_or_default().into(), Access::Full)));
    }
    Ok(Some(text.strip_prefix('!').map_or_else(|| (text.clone(), Access::Full), |name| (name.into(), Access::Denied))))
}

/// Is this part of a list about this name?
fn is_about(section: Section, token: &str, name: &str) -> bool {
    matches!(meaning(section, token), Ok(Some((n, _))) if n == name)
}

fn denial(section: Section, name: &str) -> String {
    let name = if section == Section::Filesystems { name.replace('\\', r"\\").replace(':', r"\:") } else { name.into() };
    format!("!{}", name.replace('\\', r"\\").replace(';', r"\;"))
}

/// What one file allows and denies.
fn understood(text: &str) -> Result<Layer, Damaged> {
    let mut found = Layer::default();
    let rows = rows(&pieces(text))?;
    // the last of two lines counts
    let last = |group: &str, key: &str| rows.iter().rev().find(|r| r.group == group && r.key == key).map_or("", |r| r.value);
    for row in rows.iter().filter(|r| r.group == "Context") {
        plain(last(row.group, row.key))?; // one bad value there and Flatpak refuses the file
    }
    for section in Section::LISTS {
        for token in tokens(last("Context", section.word())) {
            if let Some((name, access)) = meaning(section, &token)? {
                if name == RESET {
                    found.of_mut(section).set("host", Access::Denied);
                }
                found.of_mut(section).set(&name, access);
            }
        }
    }
    for section in [Section::Talk, Section::SystemTalk] {
        for row in rows.iter().filter(|r| Some(r.group) == section.bus()) {
            match last(row.group, row.key) {
                "none" | "see" => found.of_mut(section).set(row.key, Access::Denied),
                "talk" | "own" => found.of_mut(section).set(row.key, Access::Full),
                _ => {}
            }
        }
    }
    Ok(found)
}

/// What the file says about a name, exactly as it is written there.
fn entries(text: &str, section: Section, name: &str) -> Result<Vec<String>, Damaged> {
    let place = section.place(name);
    let rows = rows(&pieces(text))?;
    let Some(row) = rows.iter().rev().find(|r| (r.group, r.key) == place) else { return Ok(vec![]) };
    if section.bus().is_some() {
        return Ok(vec![row.value.into()]);
    }
    Ok(tokens(row.value).into_iter().filter(|t| is_about(section, t, name)).collect())
}

/// The file with this instead of what it says about a name. Everything else stays, also comments and what nobody knows.
fn with_entries(text: &str, section: Section, name: &str, new: &[String]) -> Result<String, Damaged> {
    let lines = pieces(text);
    let rows = rows(&lines)?;
    let (group, key) = section.place(name);
    let list = |parts: &[String]| parts.iter().map(|t| format!("{t};")).collect::<String>();
    if let Some(row) = rows.iter().rev().find(|r| (r.group, r.key) == (group, key)) {
        let value = if section.bus().is_some() {
            new.concat()
        } else {
            let mut kept = tokens(row.value);
            let at = kept.iter().position(|t| is_about(section, t, name)).unwrap_or(kept.len());
            kept.retain(|t| !is_about(section, t, name));
            kept.splice(at..at, new.iter().cloned());
            list(&kept)
        };
        if value.is_empty() {
            // also earlier lines with this key, which would count again
            let gone = |n: usize| rows.iter().any(|r| r.line == n && (r.group, r.key) == (group, key));
            return Ok(lines.iter().enumerate().filter(|(n, _)| !gone(*n)).map(|(_, line)| *line).collect());
        }
        let line = lines[row.line];
        let end = ["\r\n", "\n", "\r"].into_iter().find(|end| line.ends_with(end)).unwrap_or_default();
        let changed = format!("{}{value}{end}", &line[..row.start]);
        return Ok(lines.iter().enumerate().map(|(n, line)| if n == row.line { changed.as_str() } else { line }).collect());
    }
    if new.is_empty() {
        return Ok(text.into());
    }
    let fresh = format!("{key}={}\n", if section.bus().is_some() { new.concat() } else { list(new) });
    let mut lines: Vec<String> = lines.into_iter().map(String::from).collect();
    if let Some(last) = lines.last_mut().filter(|line| !line.ends_with('\n')) {
        last.push('\n');
    }
    let is_head = |line: &String| line.trim_matches(|c| c == '\n' || SPACE.contains(&c)) == format!("[{group}]");
    if let Some(head) = lines.iter().rposition(is_head) {
        let next = lines.iter().skip(head + 1).position(|line| line.trim_start_matches(SPACE).starts_with('['));
        let mut stop = next.map_or(lines.len(), |n| head + 1 + n);
        while stop > head + 1 && lines[stop - 1].trim().is_empty() {
            stop -= 1;
        }
        lines.insert(stop, fresh);
    } else {
        let gap = if lines.is_empty() { "" } else { "\n" };
        lines.push(format!("{gap}[{group}]\n{fresh}"));
    }
    Ok(lines.concat())
}

// ---------- what was changed here ----------------------------------------------

/// A permission that was given or taken here, and the names that stand for it.
#[derive(Debug, Clone, PartialEq)]
struct Change {
    key: String,
    section: Section,
    allowed: bool,
    names: Vec<String>,
}

impl Change {
    fn apply(&self, mut text: String) -> Result<String, Damaged> {
        for name in &self.names {
            let now = entries(&text, self.section, name)?;
            let new = if self.allowed {
                now.iter().filter(|t| !["none", "see"].contains(&t.as_str()) && !t.starts_with('!')).cloned().collect()
            } else {
                vec![if self.section.bus().is_some() { "none".into() } else { denial(self.section, name) }]
            };
            if new != now {
                text = with_entries(&text, self.section, name, &new)?;
            }
        }
        Ok(text)
    }
}

fn applied(before: Option<&str>, changes: &[Change]) -> Result<String, Damaged> {
    changes.iter().try_fold(before.unwrap_or_default().to_string(), |text, change| change.apply(text))
}

/// Our own group, apart from the rest of the file.
fn apart(text: &str) -> Option<(String, String)> {
    let lines = pieces(text);
    let start = lines.iter().position(|line| head(without_end(line)).is_some_and(|name| OURS.contains(&name)))?;
    let end = lines.iter().skip(start + 1).position(|line| line.starts_with('[')).map_or(lines.len(), |n| start + 1 + n);
    let (mut before, after) = (lines[..start].concat(), lines[end..].concat());
    // the line break in front of the group is ours as well, and there is none in front of the first line
    if before.ends_with('\n') && after.is_empty() {
        before.pop();
    }
    Some((before + &after, lines[start..end].concat()))
}

/// How the file was before us, and what we changed. None: that can't be read.
fn record(group: &str) -> Option<(Option<String>, Vec<Change>)> {
    let line = group.lines().find_map(|line| line.strip_prefix("undo="))?;
    let record: Value = serde_json::from_str(&with_odd_bytes(line)).ok()?;
    let before = match record.get("before")? {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        _ => return None,
    };
    understood(before.as_deref().unwrap_or_default()).ok()?;
    let change = |(key, value): (&String, &Value)| {
        let [allowed, names] = &value.as_array()?[..] else { return None };
        let names = names.as_array()?.iter().map(|n| n.as_str().map(String::from)).collect::<Option<_>>()?;
        Some(Change { key: key.clone(), section: Section::of_key(key)?, allowed: allowed.as_bool()?, names })
    };
    let changes = record.get("changes")?.as_object()?.iter().map(change).collect::<Option<_>>()?;
    Some((before, changes))
}

/// How the file would be without us (None: not there), and what we changed.
///
/// When another program wrote to it since, its version counts, and only what is still the way we left it is undone in it.
fn opened(text: Option<&str>) -> (Option<String>, Vec<Change>) {
    let Some((body, group)) = text.and_then(apart) else { return (text.map(String::from), vec![]) };
    let Some((before, changes)) = record(&group) else { return (Some(body), vec![]) };
    if applied(before.as_deref(), &changes).as_ref() == Ok(&body) {
        return (before, changes);
    }
    undone(&body, before.as_deref(), changes).unwrap_or((Some(body), vec![]))
}

fn undone(body: &str, before: Option<&str>, changes: Vec<Change>) -> Result<(Option<String>, Vec<Change>), Damaged> {
    let (mut body, mut held) = (body.to_string(), vec![]);
    for change in changes {
        let now = understood(&body)?;
        let denied = |name: &String| now.of(change.section).get(name) == Some(Access::Denied);
        if change.names.iter().all(|name| denied(name) != change.allowed) {
            for name in &change.names {
                body = with_entries(&body, change.section, name, &entries(before.unwrap_or_default(), change.section, name)?)?;
            }
            held.push(change);
        }
    }
    let empty = before.is_none() && pieces(&body).iter().all(|x| x.trim().is_empty() || x.trim_start_matches(SPACE).starts_with('['));
    Ok((if empty { None } else { Some(body) }, held))
}

fn closed(before: Option<&str>, changes: &[Change]) -> Result<Option<String>, Damaged> {
    if changes.is_empty() {
        return Ok(before.map(String::from));
    }
    let all: Map<String, Value> = changes.iter().map(|c| (c.key.clone(), json!([c.allowed, c.names]))).collect();
    let record = json!({"before": before, "changes": all});
    Ok(Some(format!("{}\n[{}]\nundo={record}\n", applied(before, changes)?, OURS[0])))
}

// ---------- one app ------------------------------------------------------------

pub(crate) fn user_dir(pc: &Pc) -> PathBuf {
    pc.env_path("FLATPAK_USER_DIR").unwrap_or_else(|| pc.data_home().join("flatpak"))
}

pub(crate) fn system_dir(pc: &Pc) -> PathBuf {
    pc.env_path("FLATPAK_SYSTEM_DIR").unwrap_or_else(|| pc.path("/var/lib/flatpak"))
}

/// Names come from other people: without what could change how the rest is shown.
fn clean(text: &str) -> String {
    text.chars().filter(|c| is_printable(*c)).collect()
}

/// None if it isn't there or can't be read, which is the same for Flatpak.
fn contents(path: &Path) -> Result<Option<String>, Damaged> {
    match path.metadata() {
        Ok(m) if m.is_file() && m.len() > BIGGEST => Err(Damaged),
        Ok(m) if m.is_file() => Ok(fs::read(path).ok().map(|bytes| decoded(&bytes))),
        _ => Ok(None),
    }
}

/// An installed app: its installation, its ID and its name.
type Listed = (String, String, String);

fn listed(pc: &Pc) -> Result<Vec<Listed>, String> {
    let cmd = ["flatpak", "list", "--app", "--columns=installation,application,name"];
    let fits = |out: &str| out.is_empty() || out.lines().any(|line| line.contains('\t'));
    let (code, out) = match odd::ask(pc, &["APP PERMISSIONS"], 30.0, &cmd, |out| fits(out).then(|| out.to_string())) {
        Some(out) => (0, out),
        None => (1, String::new()),
    };
    if code != 0 {
        return Err(tr!("Flatpak didn't say which apps are installed. Try again in a moment."));
    }
    let row = |line: &str| {
        let mut parts = line.split('\t');
        let (place, app, name) = (parts.next()?.trim(), parts.next()?.trim(), parts.next().unwrap_or_default());
        // a further installation is listed as "system (its ID)"
        let place = place.strip_prefix("system (").and_then(|p| p.strip_suffix(')')).filter(|p| !p.is_empty()).unwrap_or(place);
        is_app_id(app).then(|| (place.to_string(), app.to_string(), name.to_string()))
    };
    Ok(out.split('\n').filter_map(row).collect())
}

/// From the file, because asking flatpak takes a process for each app. The two links in the path are how Flatpak itself finds what to start.
/// Flatpak is asked for apps in further installations, which can be anywhere, and if there is no such link.
fn metadata(pc: &Pc, app: &str, user_install: bool, place: &str) -> Result<Option<String>, String> {
    if user_install || ["", "system"].contains(&place) {
        let folder = if user_install { user_dir(pc) } else { system_dir(pc) };
        match contents(&folder.join("app").join(app).join("current/active/metadata")) {
            Ok(None) => {}
            found => return Ok(found.unwrap_or(None)),
        }
    }
    let place = if place.is_empty() {
        listed(pc)?.into_iter().find(|(place, id, _)| id == app && (place == "user") == user_install).map(|(place, ..)| place)
    } else {
        Some(place.to_string())
    };
    let Some(place) = place.filter(|p| !p.is_empty()) else { return Ok(None) };
    let place = if ["user", "system"].contains(&place.as_str()) { format!("--{place}") } else { format!("--installation={place}") };
    let (code, text) = pc.run_for(30.0, ["flatpak", "info", "--show-metadata", &place, app]);
    Ok((code == 0).then_some(text))
}

#[derive(Debug, Clone)]
struct Kind {
    section: Section,
    /// All that stand for the same thing.
    names: Vec<String>,
    title: String,
    about: String,
    level: Level,
}

impl Kind {
    fn new(section: Section, names: &[&str], title: String, about: String, level: Level) -> Kind {
        Kind { section, names: names.iter().map(|n| n.to_string()).collect(), title, about, level }
    }

    fn first(&self) -> &str {
        self.names.first().map(String::as_str).unwrap_or_default()
    }

    fn key(&self) -> String {
        format!("{}={}", self.section.word(), self.first())
    }

    fn has(&self, name: &str) -> bool {
        self.names.iter().any(|n| n == name)
    }
}

fn known_kinds() -> Vec<Kind> {
    use Level::{High, Normal};
    use Section::{Devices, Filesystems, Shared, Sockets, Talk};
    let passwords = ["org.freedesktop.secrets", "org.kde.kwalletd", "org.kde.kwalletd5", "org.kde.kwalletd6"];
    vec![
        Kind::new(Filesystems, &["host"], tr!("All your files"), tr!("Your whole home folder, other disks and most of the system."), High),
        Kind::new(
            Filesystems,
            &["home"],
            tr!("Your home folder"),
            tr!("All your documents, pictures and settings, also those of other programs."),
            High,
        ),
        Kind::new(Filesystems, &["host-root"], tr!("The whole system disk"), tr!("Every folder of this PC that your account can open."), High),
        Kind::new(Filesystems, &["host-os"], tr!("System programs"), tr!("The programs and libraries of your system."), High),
        Kind::new(Filesystems, &["host-etc"], tr!("System settings"), tr!("The settings of your system in /etc."), High),
        Kind::new(
            Devices,
            &["all"],
            tr!("All devices"),
            tr!("The camera, game controllers, USB devices and more. Without it, apps that don't ask for the graphics card separately can get slow."),
            High,
        ),
        Kind::new(
            Devices,
            &["input"],
            tr!("Game controllers and other input devices"),
            tr!("Reads them directly. Can include the keyboard and mouse if your account may read those."),
            Normal,
        ),
        Kind::new(Devices, &["usb"], tr!("USB devices"), tr!("Talks to connected USB devices directly."), Normal),
        Kind::new(
            Sockets,
            &["session-bus"],
            tr!("All programs of your session"),
            tr!("Can control your other programs, and through them do nearly everything you can."),
            High,
        ),
        Kind::new(Sockets, &["system-bus"], tr!("All system services"), tr!("Can talk to every background service of the system."), High),
        Kind::new(
            Sockets,
            &["x11", FALLBACK],
            tr!("Old window system (X11)"),
            tr!(
                "Shows its windows through X11, where any app can watch the keyboard and the other windows. Without it, apps that don't know Wayland don't open."
            ),
            High,
        ),
        Kind::new(
            Talk,
            &["org.freedesktop.Flatpak"],
            tr!("Run programs outside its sandbox"),
            tr!("Can start any program with all your rights, so the other limits don't stop it."),
            High,
        ),
        Kind::new(
            Talk,
            &["org.freedesktop.systemd1"],
            tr!("Control background services"),
            tr!("Can start and stop services of your account, and through them run programs outside its sandbox."),
            High,
        ),
        Kind::new(Shared, &["network"], tr!("Internet"), tr!("Can use the internet and reach devices in your home network."), Normal),
        Kind::new(
            Sockets,
            &["pulseaudio"],
            tr!("Sound and microphone"),
            tr!("Plays sound and can also record. Flatpak can't separate the two."),
            Normal,
        ),
        Kind::new(
            Talk,
            &passwords,
            tr!("Your saved passwords"),
            tr!("Can ask your password store, which often gives out what other programs saved there too."),
            Normal,
        ),
        Kind::new(Sockets, &["ssh-auth"], tr!("Your SSH keys"), tr!("Can sign in to other computers with the keys that are unlocked."), Normal),
        Kind::new(Sockets, &["gpg-agent"], tr!("Your GPG keys"), tr!("Can sign and decrypt with your keys."), Normal),
        Kind::new(Sockets, &["pcsc"], tr!("Smart cards"), tr!("Can use smart cards and security keys that are plugged in."), Normal),
    ]
}

const FALLBACK: &str = "fallback-x11";
/// All that `kinds` found behind the system bus.
const EVERY: &str = "*";

/// What nearly every app asks for so that it looks right, and the meeting points of a few programs.
static HARMLESS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\Axdg-run/(app/|discord-ipc|gvfsd|dconf|speech-dispatcher|gamescope|at-spi)").expect("a good pattern"));
/// Whoever can write there can start something at the next sign-in, or change a sandbox: its own or that of other apps.
static WAY_OUT: LazyLock<Regex> = LazyLock::new(|| {
    let own = concat!(
        r"~/(\.config(/(autostart|systemd|environment\.d|plasma-workspace|fish|zsh)(/.*)?)?",
        r"|\.local|\.local/share(/(applications|flatpak|dbus-1|systemd|gnome-shell|kwin|plasma)(/.*)?)?|\.local/bin|bin|\.var(/app(/.*)?)?",
        r"|\.bash\w*|\.profile|\.zsh\w*|\.zprofile|\.zlogin|\.xprofile|\.xinitrc|\.xsession\w*|\.pam_environment)",
    );
    let system = r"/(var|run|etc|usr|opt|boot|root|dev|proc|sys)|/(etc|usr|boot|dev|proc|sys|var/lib|run/user|run/dbus|run/systemd)(/.*)?";
    Regex::new(&format!(r"\A(?:{own}|{system}|(.*/)?(docker|podman|containerd)\.sock)\z")).expect("a good pattern")
});
/// Reading them is enough.
static KEYS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A~/\.(ssh|gnupg|pki|password-store|local/share/(keyrings|kwalletd))(/.*)?\z").expect("a good pattern"));
static LOOKS: LazyLock<Regex> = LazyLock::new(|| {
    let settings = r"(xdg-config|~/\.config)/(gtk-|kdeglobals|kdedefaults|fontconfig|Kvantum|qt[56]ct|MangoHud)";
    let data = r"(~/\.|(xdg-data|~/\.local/share)/)(icons|themes|fonts|color-schemes)";
    Regex::new(&format!(r"\A(?:{settings}|{data})")).expect("a good pattern")
});
static SOUND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\Axdg-run/pipewire-[0-9]+\z").expect("a good pattern"));

/// What already includes something else, so that taking only the other away changes nothing.
fn wider(key: &str) -> Option<&'static str> {
    match key {
        "filesystems=home" | "filesystems=host-os" | "filesystems=host-etc" => Some("filesystems=host"),
        "devices=input" | "devices=usb" => Some("devices=all"),
        "system-talk=*" => Some("sockets=system-bus"),
        _ => None,
    }
}

fn base(name: &str) -> &str {
    name.strip_suffix(".*").unwrap_or(name)
}

/// Does an entry of a bus policy include this name? "a.b.*" is a.b and everything below it.
fn covers(name: &str, wanted: &str) -> bool {
    wanted == base(name) || base(name) != name && wanted.strip_prefix(base(name)).is_some_and(|rest| rest.starts_with('.'))
}

/// What there is to show, from everything that any of the files allows.
fn kinds(pc: &Pc, whole: &Layer) -> Vec<Kind> {
    let mut found = vec![];
    let known = known_kinds();
    for kind in &known {
        let fits = |name: &str| kind.has(if kind.section == Section::Talk { base(name) } else { name });
        let names: Vec<&str> = whole.of(kind.section).allowed().map(|(name, _)| name).filter(|n| fits(n)).collect();
        if names.is_empty() {
            continue;
        }
        let mut kind = kind.clone();
        if names == [FALLBACK] {
            kind.level = Level::Normal;
            kind.about = tr!(
                "Shows its windows through X11, but only when the desktop doesn't use Wayland. There, any such app can watch the keyboard and the other windows."
            );
        }
        kind.names.truncate(1);
        let more: Vec<String> = names.into_iter().filter(|n| *n != kind.first()).map(String::from).collect();
        kind.names.extend(more);
        found.push(kind);
    }
    let special: Vec<&String> = known.iter().filter(|k| k.section == Section::Talk).flat_map(|k| &k.names).collect();
    for (name, _) in whole.of(Section::Talk).allowed() {
        if name.ends_with(".*") && !special.iter().any(|n| *n == base(name)) && special.iter().any(|n| covers(name, n)) {
            let about = tr!("Includes some that hold passwords, or that can run programs outside its sandbox.");
            found.push(Kind::new(Section::Talk, &[name], tr!("All services called {name}", name), about, Level::High));
        }
    }
    found.extend(whole.of(Section::Filesystems).allowed().filter_map(|(name, access)| of_folder(pc, name, access)));
    let names: Vec<&str> = whole.of(Section::SystemTalk).allowed().map(|(name, _)| name).collect();
    if !names.is_empty() {
        let more = if names.len() > 3 { tr!(" and {n} more", n = names.len() - 3) } else { String::new() };
        let title = if names.len() > 1 { tr!("{n} system services", n = names.len()) } else { tr!("A system service") };
        let about = tr!("Can talk to {names}{more}.", names = names[..names.len().min(3)].join(", "), more);
        found.push(Kind::new(Section::SystemTalk, &[&[EVERY], &names[..]].concat(), title, about, Level::Normal));
    }
    found
}

fn of_folder(pc: &Pc, name: &str, access: Access) -> Option<Kind> {
    let writes = access == Access::Full;
    if WHOLE.contains(&name) || HARMLESS.is_match(name) || !writes && LOOKS.is_match(name) {
        return None;
    }
    if SOUND.is_match(name) {
        let title = tr!("Sound, microphone and screen (PipeWire)");
        let about = tr!("Can play and record sound, and may reach cameras and screen recordings.");
        return Some(Kind::new(Section::Filesystems, &[name], title, about, Level::Normal));
    }
    let (start, rest) = name.split_at(name.find('/').unwrap_or(name.len()));
    let place = xdg(start).map_or_else(|| name.to_string(), |place| format!("{place}{rest}"));
    let above_home = name.starts_with('/') && (pc.home.starts_with(name) || ["/home", "/var/home"].contains(&name));
    let in_home = Path::new(name).strip_prefix(&pc.home).ok().map(|rest| format!("~/{}", rest.display()));
    let short = in_home.unwrap_or_else(|| place.clone());
    let mut about = if writes { tr!("Can open and change everything in there.") } else { tr!("Can open everything in there.") };
    let mut level = if above_home { Level::High } else { Level::Normal };
    if KEYS.is_match(&short) {
        about += &tr!(" Keys and passwords are kept there.");
        level = Level::High;
    } else if writes && !above_home && WAY_OUT.is_match(&short) {
        about += &tr!(" That can be enough to get around its other limits.");
        level = Level::High;
    }
    Some(Kind::new(Section::Filesystems, &[name], tr!("Folder {place}", place), about, level))
}

/// Is this folder enough to get around the limits of a sandbox, if a program may reach it like this?
pub fn leads_out(pc: &Pc, folder: &Path, writes: bool) -> bool {
    let short = folder.strip_prefix(&pc.home).map_or_else(|_| folder.display().to_string(), |rest| format!("~/{}", rest.display()));
    // the sockets of programs are there, and reading is enough to talk to them
    WAY_OUT.is_match(&short) && (writes || folder.starts_with("/run"))
}

/// Everything about one app, read anew each time.
struct State {
    file: PathBuf,
    /// Its text. None: it isn't there, or can't be used.
    own: Option<String>,
    locked: Option<String>,
    /// None: what the app asks for can't be read.
    known: Option<Known>,
}

struct Known {
    asked: Layer,
    /// What the files before the user's own one for this app say.
    lower: Vec<Layer>,
    before: Option<String>,
    changes: Vec<Change>,
    now: Layer,
    without_us: Layer,
    /// By their keys.
    kinds: Vec<(String, Kind)>,
}

fn damaged(path: &Path) -> String {
    let path = clean(&path.to_string_lossy());
    tr!("{path} is damaged, and Flatpak doesn't start the app with it. Repair or delete that file first.", path)
}

fn allows(kind: &Kind, layer: &Layer) -> bool {
    kind.names.iter().any(|n| layer.of(kind.section).allows(n))
}

impl State {
    fn read(pc: &Pc, app: &str, user_install: bool, place: &str) -> Result<State, String> {
        let asked = metadata(pc, app, user_install, place)?.and_then(|text| understood(&text).ok());
        let (user, system) = (user_dir(pc).join("overrides"), system_dir(pc).join("overrides"));
        let mut paths = vec![user.join("global")];
        if !user_install {
            paths.splice(0..0, [system.join("global"), system.join(app)]);
        }
        let (mut locked, mut lower) = (None, vec![]);
        let read = |path: &Path| contents(path).and_then(|text| Ok((understood(text.as_deref().unwrap_or_default())?, text)));
        for path in paths {
            match read(&path) {
                Ok((layer, _)) => lower.push(layer),
                Err(Damaged) => locked = Some(damaged(&path)),
            }
        }
        let file = user.join(app);
        let (layer, own) = read(&file).unwrap_or_else(|Damaged| {
            locked = Some(damaged(&file));
            (Layer::default(), None)
        });
        let shown = clean(&file.to_string_lossy());
        if file.is_symlink() || user.is_symlink() {
            locked = Some(tr!("The settings for this app are a link to another place ({file}), so they can only be changed there.", file = shown));
        } else if own.is_none() && file.symlink_metadata().is_ok() && locked.is_none() {
            locked = Some(tr!("{file} can't be read.", file = shown));
        }
        let known = asked.map(|asked| Known::new(pc, asked, lower, own.as_deref(), &layer));
        Ok(State { file, own, locked, known })
    }

    fn permissions(&self) -> Vec<Permission> {
        let Some(known) = &self.known else {
            return vec![Permission {
                key: "unknown".into(),
                title: tr!("Not known"),
                about: tr!("What this app asks for couldn't be read."),
                level: Level::Normal,
                allowed: true,
                default: true,
                locked: Some(tr!("Its files are missing or damaged. Installing the app again may help.")),
            }];
        };
        let one = |(key, kind): &(String, Kind)| {
            let allowed = allows(kind, &known.now);
            let odd = || kind.names.iter().any(|n| !n.chars().all(is_printable));
            let locked = self.locked.clone().or_else(|| odd().then(|| tr!("Its name has characters that can't be written safely.")));
            let mut about = kind.about.clone();
            if let Some(wide) = known.wider(key, kind).filter(|_| allowed) {
                about += &tr!(" As long as \"{wide}\" is allowed, the app can do this anyway.", wide);
            }
            Permission {
                key: key.clone(),
                title: kind.title.clone(),
                about,
                level: kind.level,
                allowed,
                default: allows(kind, &known.asked),
                locked: locked.or_else(|| known.after(key, !allowed).err()),
            }
        };
        let mut found: Vec<Permission> = known.kinds.iter().map(one).collect();
        found.sort_by_key(|p| p.level);
        found
    }
}

impl Known {
    /// own: the text of the user's file for this app, and layer: what it says.
    fn new(pc: &Pc, asked: Layer, lower: Vec<Layer>, own: Option<&str>, layer: &Layer) -> Known {
        let (before, changes) = opened(own);
        let old = understood(before.as_deref().unwrap_or_default()).unwrap_or_default();
        let mut known = Known { asked, lower, before, changes, now: Layer::default(), without_us: Layer::default(), kinds: vec![] };
        known.now = known.with_own(layer);
        known.without_us = known.with_own(&old);
        known.kinds = known.look(pc);
        known
    }

    fn with_own(&self, own: &Layer) -> Layer {
        Layer::merged([&self.asked].into_iter().chain(&self.lower).chain([own]))
    }

    fn look(&self, pc: &Pc) -> Vec<(String, Kind)> {
        let mut whole = Layer::default();
        // the last one that allows something says how far: now, or else how it would be without us, or as the app asks for it
        for layer in [&self.asked, &self.with_own(&Layer::default()), &self.without_us, &self.now] {
            for section in Section::ALL {
                layer.of(section).allowed().for_each(|(name, access)| whole.of_mut(section).set(name, access));
            }
        }
        let mut found: Vec<(String, Kind)> = vec![];
        for mut kind in kinds(pc, &whole) {
            kind.title = clean(&kind.title);
            if kind.section == Section::Filesystems && whole.of(kind.section).get(kind.first()) == Some(Access::Reads) {
                kind.title += &tr!(" (read only)");
            }
            kind.about = clean(&kind.about);
            // a name with a character that can't be seen must not hide the one that looks the same
            let (shown, mut key, mut n) = (clean(&kind.key()), clean(&kind.key()), 2);
            while found.iter().any(|(k, _)| *k == key) {
                key = format!("{shown} ({n})");
                n += 1;
            }
            found.push((key, kind));
        }
        found
    }

    fn mine(&self) -> bool {
        let theirs = self.with_own(&Layer::default());
        self.kinds.iter().any(|(_, kind)| allows(kind, &self.now) != allows(kind, &theirs))
    }

    fn kind(&self, key: &str) -> Option<&Kind> {
        self.kinds.iter().find(|(k, _)| k == key).map(|(_, kind)| kind)
    }

    /// The whole file once this is allowed, or not. An error when that can't be reached from this file.
    fn after(&self, key: &str, allowed: bool) -> Result<Option<String>, String> {
        let elsewhere =
            || tr!("Another Flatpak setting takes this away: one for all apps, one of the administrator, or one that turns off all folders at once.");
        let kind = self.kind(key).ok_or_else(elsewhere)?;
        let (mut changes, id) = (self.changes.clone(), kind.key());
        let known = changes.iter().position(|c| c.key == id);
        if allowed == allows(kind, &self.without_us) {
            known.map(|at| changes.remove(at));
        } else {
            let now = self.now.of(kind.section);
            let mut names: Vec<String> = kind.names.iter().filter(|n| *n != EVERY && (allowed || now.allows(n))).cloned().collect();
            if let Some(old) = known.map(|at| &changes[at]).filter(|c| c.allowed == allowed) {
                names.retain(|n| !old.names.contains(n));
                names.splice(0..0, old.names.iter().cloned());
            }
            let change = Change { key: id, section: kind.section, allowed, names };
            match known {
                Some(at) => changes[at] = change,
                None => changes.push(change),
            }
        }
        let text = closed(self.before.as_deref(), &changes).map_err(|_| elsewhere())?;
        let layer = understood(text.as_deref().unwrap_or_default()).map_err(|_| elsewhere())?;
        if allows(kind, &self.with_own(&layer)) == allowed { Ok(text) } else { Err(elsewhere()) }
    }

    /// The title of an allowed permission that includes this one.
    fn wider(&self, key: &str, kind: &Kind) -> Option<String> {
        let others: Vec<&Kind> = if kind.section == Section::Talk {
            let above = |(k, other): &&(String, Kind)| other.section == Section::Talk && k != key && covers(other.first(), kind.first());
            self.kind("sockets=session-bus").into_iter().chain(self.kinds.iter().filter(above).map(|(_, k)| k)).collect()
        } else {
            wider(key).and_then(|k| self.kind(k)).into_iter().collect()
        };
        let folders = self.now.of(Section::Filesystems);
        let only_reads = |other: &Kind| {
            let reads = |k: &Kind| folders.get(k.first()) == Some(Access::Reads);
            other.section == Section::Filesystems && reads(other) && !reads(kind)
        };
        others.into_iter().find(|other| allows(other, &self.now) && !only_reads(other)).map(|other| other.title.clone())
    }
}

// ---------- for the window -----------------------------------------------------

/// All installed apps, sorted by name. An app whose metadata can't be read has one permission, "unknown", that is locked.
pub fn apps(pc: &Pc) -> Result<Vec<App>, String> {
    if !pc.have("flatpak") {
        return Ok(vec![]);
    }
    let mut rows = listed(pc)?;
    rows.sort_by_key(|(place, ..)| place != "system"); // the usual place before further ones
    let mut found: Vec<App> = vec![];
    for (installation, id, name) in rows {
        let user_install = installation == "user";
        if found.iter().any(|a| a.id == id && a.user_install == user_install) {
            continue;
        }
        let name = Some(printable(&name, 200)).filter(|n| !n.is_empty()).unwrap_or_else(|| nice(id.rsplit('.').next().unwrap_or_default()));
        found.push(again(pc, &App { id, name, user_install, permissions: vec![], installation, mine: false })?);
    }
    found.sort_by_cached_key(|a| (a.name.to_lowercase(), a.id.clone(), a.user_install));
    Ok(found)
}

/// What an app that isn't installed yet asks for: how much each of it is, and its title. text: its metadata. None if that makes no sense.
pub fn asked(pc: &Pc, text: &str) -> Option<Vec<(Level, String)>> {
    let asked = text.lines().any(|line| line.trim() == "[Application]").then(|| understood(text).ok())??;
    let known = Known::new(pc, asked, vec![], None, &Layer::default());
    let mut found: Vec<(Level, String)> =
        known.kinds.iter().filter(|(_, kind)| allows(kind, &known.now)).map(|(_, kind)| (kind.level, kind.title.clone())).collect();
    found.sort_by_key(|(level, _)| *level);
    Some(found)
}

/// The same app, read anew from its files.
pub fn again(pc: &Pc, app: &App) -> Result<App, String> {
    let state = State::read(pc, &app.id, app.user_install, &app.installation)?;
    Ok(App { permissions: state.permissions(), mine: state.known.as_ref().is_some_and(Known::mine), ..app.clone() })
}

/// key: that of the permission. Works from the files as they are now, not as they were when the list was made.
pub fn set_allowed(pc: &Pc, app: &App, key: &str, allowed: bool) -> Result<(), String> {
    let state = State::read(pc, &app.id, app.user_install, &app.installation)?;
    let gone = || tr!("{name} doesn't ask for this any more.", name = app.name);
    let now = state.permissions().into_iter().find(|p| p.key == key).ok_or_else(gone)?;
    if let Some(why) = now.locked {
        return Err(why);
    }
    if now.allowed == allowed {
        return Ok(());
    }
    let text = state.known.as_ref().ok_or_else(gone)?.after(key, allowed)?;
    let save = || -> io::Result<()> {
        match text {
            None => match fs::remove_file(&state.file) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            },
            Some(text) => {
                let mode = if state.own.is_some() { state.file.metadata()?.permissions().mode() & 0o777 } else { 0o644 };
                write(&state.file, &encoded(&text), mode)
            }
        }
    };
    save().map_err(|e| tr!("The Flatpak settings of {name} couldn't be changed: {x}.", name = app.name, x = reason(&e)))
}

/// A made-up flatpak, and everything in a temporary folder.
#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::sync::{Arc, Mutex};

    const HOST: &str = "filesystems=host";
    const HOME: &str = "filesystems=home";
    const X11: &str = "sockets=x11";
    const NET: &str = "shared=network";
    const FLATPAK: &str = "talk=org.freedesktop.Flatpak";
    const SECRETS: &str = "talk=org.freedesktop.secrets";
    const APP: &str = "org.example.App";

    #[derive(Default)]
    struct Flatpak {
        list: Option<String>,
        /// The app, and its metadata.
        info: Option<(&'static str, &'static str)>,
        calls: Vec<String>,
    }

    impl Flatpak {
        fn answer(&mut self, cmd: &[&str]) -> Option<(i32, String)> {
            let ["flatpak", rest @ ..] = cmd else { return None };
            if rest.is_empty() {
                return Some((0, String::new()));
            }
            self.calls.push(rest.join(" "));
            let known = match rest[0] {
                "list" => self.list.clone(),
                _ => self.info.filter(|(app, _)| rest.contains(app)).map(|(_, text)| text.to_string()),
            };
            Some(known.map_or((1, String::new()), |out| (0, out)))
        }
    }

    struct Bench {
        pc: Pc,
        flatpak: Arc<Mutex<Flatpak>>,
        top: PathBuf,
        _folder: tempfile::TempDir,
    }

    fn bench() -> Bench {
        let folder = tempfile::tempdir().unwrap();
        let top = folder.path().to_path_buf();
        let flatpak = Arc::new(Mutex::new(Flatpak { list: Some(String::new()), ..Flatpak::default() }));
        let known = flatpak.clone();
        let pc = Pc::pretend(&top).answers(move |cmd| known.lock().unwrap().answer(cmd));
        let pc = pc.with_env("FLATPAK_USER_DIR", top.join("user")).with_env("FLATPAK_SYSTEM_DIR", top.join("system"));
        Bench { pc, flatpak, top, _folder: folder }
    }

    /// With this app, installed for the user.
    fn with_app(metadata: &str) -> Bench {
        let b = bench();
        b.install(metadata, APP, "Example", "user");
        b
    }

    impl Bench {
        fn listed(&self, row: &[&str]) {
            let mut flatpak = self.flatpak.lock().unwrap();
            flatpak.list.get_or_insert_default().push_str(&(row.join("\t") + "\n"));
        }

        /// The folders the way Flatpak makes them, with its two links.
        fn install(&self, metadata: &str, id: &str, name: &str, place: &str) {
            self.install_bytes(format!("[Application]\nname={id}\n\n{metadata}").as_bytes(), id, name, place);
        }

        fn install_bytes(&self, metadata: &[u8], id: &str, name: &str, place: &str) {
            let base = self.top.join(place).join("app").join(id);
            let deploy = base.join("x86_64/stable/0123abcd");
            fs::create_dir_all(&deploy).unwrap();
            fs::write(deploy.join("metadata"), metadata).unwrap();
            symlink("0123abcd", base.join("x86_64/stable/active")).unwrap();
            symlink("x86_64/stable", base.join("current")).unwrap();
            self.listed(&[place, id, name]);
        }

        fn the_app(&self, id: &str, user_install: bool) -> App {
            apps(&self.pc).unwrap().into_iter().find(|a| a.id == id && a.user_install == user_install).unwrap()
        }

        fn app(&self) -> App {
            self.the_app(APP, true)
        }

        fn override_in(&self, place: &str, name: &str, text: impl AsRef<[u8]>) -> PathBuf {
            let path = self.top.join(place).join("overrides").join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            path
        }

        fn write(&self, text: impl AsRef<[u8]>) {
            self.override_in("user", APP, text);
        }

        fn file(&self) -> PathBuf {
            self.top.join("user/overrides").join(APP)
        }

        fn text(&self) -> String {
            fs::read_to_string(self.file()).unwrap()
        }

        fn get(&self, key: &str) -> Permission {
            permission(&self.app(), key)
        }

        fn put(&self, key: &str, allowed: bool) {
            set_allowed(&self.pc, &self.app(), key, allowed).unwrap();
        }

        fn keys(&self) -> Vec<String> {
            keys(&self.app())
        }

        /// Key, and whether it is allowed.
        fn states(&self) -> Vec<(String, bool)> {
            self.app().permissions.into_iter().map(|p| (p.key, p.allowed)).collect()
        }

        /// What Flatpak reads from the file: everything but our own group.
        fn lines(&self) -> Vec<String> {
            self.text().split("\n[X-TuxCrew]").next().unwrap().lines().map(String::from).collect()
        }

        /// Nothing can be changed.
        fn refused(&self) {
            let app = self.app();
            assert!(!app.permissions.is_empty() && app.permissions.iter().all(|p| p.locked.is_some()));
            assert!(set_allowed(&self.pc, &app, &app.permissions[0].key, !app.permissions[0].allowed).is_err());
        }
    }

    fn permission(app: &App, key: &str) -> Permission {
        app.permissions.iter().find(|p| p.key == key).cloned().unwrap()
    }

    fn keys(app: &App) -> Vec<String> {
        app.permissions.iter().map(|p| p.key.clone()).collect()
    }

    // ---- listing ----

    #[test]
    fn no_flatpak() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(apps(&Pc::pretend(folder.path())), Ok(vec![]));
    }

    #[test]
    fn flatpak_does_not_answer() {
        let b = bench();
        assert_eq!(apps(&b.pc), Ok(vec![]));
        assert!(b.flatpak.lock().unwrap().calls[0].contains("--app")); // not for runtimes
        b.flatpak.lock().unwrap().list = None;
        assert!(apps(&b.pc).unwrap_err().starts_with("Flatpak didn't say"));
    }

    #[test]
    fn what_is_recognised() {
        let app = with_app(
            "[Context]\nshared=network;ipc;\nsockets=x11;wayland;pulseaudio;session-bus;system-bus;ssh-auth;pcsc;cups;\n\
             devices=dri;all;input;\nfilesystems=host;host-os;host-etc;home;xdg-documents;~/Games:create;/mnt/disk:ro;\n\n\
             [Session Bus Policy]\norg.freedesktop.Flatpak=talk\norg.freedesktop.secrets=talk\norg.freedesktop.systemd1=talk\n\
             org.freedesktop.Notifications=talk\n\n[System Bus Policy]\norg.freedesktop.UDisks2=talk\norg.freedesktop.login1=talk\n",
        )
        .app();
        let of = |level: Level| {
            let mut keys: Vec<&str> = app.permissions.iter().filter(|p| p.level == level).map(|p| p.key.as_str()).collect();
            keys.sort();
            keys
        };
        let mut high =
            vec![HOST, HOME, "filesystems=host-os", "filesystems=host-etc", "devices=all", "sockets=session-bus", "sockets=system-bus", X11];
        high.extend([FLATPAK, "talk=org.freedesktop.systemd1"]);
        high.sort();
        let mut normal = vec!["filesystems=xdg-documents", "filesystems=~/Games", "filesystems=/mnt/disk", "devices=input", NET];
        normal.extend(["sockets=pulseaudio", "sockets=ssh-auth", "sockets=pcsc", SECRETS, "system-talk=*"]);
        normal.sort();
        assert_eq!((of(Level::High), of(Level::Normal)), (high, normal));
        assert!(app.permissions.iter().all(|p| p.allowed && p.default && p.locked.is_none() && !p.title.is_empty() && !p.about.is_empty()));
        assert!(!app.changed() && app.permissions.is_sorted_by_key(|p| p.level));
        let title = |key: &str| permission(&app, key).title;
        assert_eq!((title(NET), title(HOST)), ("Internet".into(), "All your files".into()));
        assert!(title("filesystems=xdg-documents").contains("Documents"));
        assert_eq!(title("filesystems=/mnt/disk"), "Folder /mnt/disk (read only)");
        assert!(permission(&app, "system-talk=*").about.starts_with("Can talk to org.freedesktop.UDisks2, org.freedesktop.login1. As long as"));
    }

    /// Writing there is enough to start something at the next sign-in, or to give itself every permission.
    #[test]
    fn folders_that_lead_out_of_the_sandbox() {
        let b = bench();
        let own = format!("{}/.config", b.pc.home.display());
        let high = [
            "xdg-config",
            "xdg-config/autostart",
            "~/.config/systemd/user",
            "xdg-data",
            "xdg-data/flatpak/overrides:create",
            "~/.local/share/applications",
            "~/.bashrc",
            "~/.profile",
            "~/.local/bin",
            "~/.var/app",
            "~/.ssh",
            "~/.ssh:ro",
            "~/.gnupg:ro",
            "/var",
            "/run",
            "/run/docker.sock",
            "xdg-run/docker.sock",
            "/etc",
            &own,
        ];
        let normal = ["xdg-config:ro", "xdg-config/some-app", "~/.local/share/Games", "/run/media", "/var/mnt/disk", "~/.bashrc:ro", "xdg-music"];
        for (level, names) in [(Level::High, &high[..]), (Level::Normal, &normal[..])] {
            for (n, name) in names.iter().enumerate() {
                let id = format!("org.example.{level:?}{n}");
                b.install(&format!("[Context]\nfilesystems={name};\n"), &id, "x", "user");
                let found = b.the_app(&id, true).permissions;
                assert!(found.len() == 1 && found[0].level == level, "{name}: {found:?}");
            }
        }
    }

    #[test]
    fn who_changed_it() {
        let b = bench();
        b.install("[Context]\nshared=network;\n", APP, "Example", "system");
        b.override_in("system", APP, "[Context]\nshared=!network;\n");
        let by = || {
            let app = b.the_app(APP, false);
            (app.changed(), app.mine)
        };
        assert_eq!(by(), (true, false));
        b.write("[Context]\nshared=network;\n");
        assert_eq!(by(), (false, true));
    }

    #[test]
    fn one_app_is_read_again_without_the_list() {
        let b = with_app("[Context]\nshared=network;\n");
        let app = b.app();
        b.flatpak.lock().unwrap().list = None;
        set_allowed(&b.pc, &app, NET, false).unwrap();
        assert!(!permission(&again(&b.pc, &app).unwrap(), NET).allowed);
    }

    #[test]
    fn harmless_things_are_left_out() {
        let b = with_app(
            "[Context]\nshared=ipc;\nsockets=wayland;cups;\ndevices=dri;\n\
             filesystems=xdg-config/gtk-3.0:ro;~/.icons:ro;xdg-run/gvfsd;nonsense;/a/../b;\n\n\
             [Session Bus Policy]\norg.freedesktop.Notifications=talk\norg.freedesktop.secrets=see\n",
        );
        assert!(b.keys().is_empty());
    }

    #[test]
    fn only_the_fallback_is_less_urgent() {
        let p = with_app("[Context]\nsockets=fallback-x11;wayland;\n").get(X11);
        assert!(p.level == Level::Normal && p.about.contains("only when the desktop doesn't use Wayland"));
    }

    #[test]
    fn the_whole_home_folder_by_its_path() {
        let b = bench();
        let home = b.pc.home.display();
        b.install(&format!("[Context]\nfilesystems={home};{home}/one;\n"), APP, "x", "user");
        assert_eq!(b.app().permissions.iter().map(|p| p.level).collect::<Vec<_>>(), [Level::High, Level::Normal]);
    }

    #[test]
    fn two_spellings_are_one_folder() {
        assert_eq!(with_app("[Context]\nfilesystems=~;home/a//b/;~/a/b;\n").keys(), [HOME, "filesystems=~/a/b"]);
    }

    #[test]
    fn how_flatpak_reads_a_folder() {
        let full = |name: &str| Some((name.to_string(), Access::Full));
        for (text, meant) in [
            ("/a/./b/.//", full("/a/b")),
            ("/", None),
            ("/.", full("/.")),
            ("xdg-run", None),
            ("xdg-run/x", full("xdg-run/x")),
            ("xdg-nothing/x", None),
            ("~/a\\:b:ro", Some(("~/a:b".into(), Access::Reads))),
            ("~/a:nonsense", full("~/a")),
            ("~/a\\", full("~/a")),
            ("!home:ro", Some(("home".into(), Access::Denied))),
            ("host:reset", None),
            ("!host:reset", Some((RESET.into(), Access::Denied))),
            ("!home:reset", None),
            ("~/..", None),
        ] {
            assert_eq!(folder(text), meant, "{text}");
        }
    }

    #[test]
    fn conditions_of_new_versions() {
        let b = with_app("[Context]\nsockets=wayland;x11;if:x11:!has-wayland;\n");
        b.put(X11, false);
        assert!(!b.get(X11).allowed && b.lines().contains(&"sockets=!x11;".into()));
    }

    #[test]
    fn a_wider_permission_is_named() {
        let b = with_app("[Context]\nfilesystems=host;home;\n");
        assert!(b.get(HOME).about.contains("\"All your files\""));
        b.put(HOST, false);
        assert!(!b.get(HOME).about.contains("\"All your files\""));
        // reading all does not include changing
        assert!(!with_app("[Context]\nfilesystems=host:ro;home;\n").get(HOME).about.contains("All your files"));
    }

    #[test]
    fn names_with_odd_characters() {
        let b = bench();
        b.install("[Context]\nfilesystems=~/a\\tb;~/ok;\n", APP, "Bad\x1b[31m\x07 \u{202e}name", "user");
        let app = b.app();
        assert_eq!(app.name, "Bad [31m name");
        assert!(app.permissions.iter().all(|p| p.title.chars().chain(p.key.chars()).all(is_printable)));
        let odd = app.permissions.iter().find(|p| p.key != "filesystems=~/ok").unwrap();
        assert!(odd.locked.is_some() && set_allowed(&b.pc, &app, &odd.key, false).is_err());
        assert!(!b.file().exists());
    }

    /// An app could ask for a second one that looks the same, so that the first one doesn't show up.
    #[test]
    fn a_name_that_looks_like_another_one_hides_nothing() {
        let b = with_app("[Context]\nfilesystems=~/.ssh;~/.s\\ts\\th;~/.s\\tsh;\n");
        let app = b.app();
        assert_eq!(keys(&app), ["filesystems=~/.ssh", "filesystems=~/.ssh (2)", "filesystems=~/.ssh (3)"]);
        assert_eq!(app.permissions.iter().map(|p| p.locked.is_some()).collect::<Vec<_>>(), [false, true, true]);
        b.put("filesystems=~/.ssh", false);
        assert_eq!(b.lines(), ["[Context]", "filesystems=!~/.ssh;"]);
    }

    #[test]
    fn ids_that_are_none() {
        let b = bench();
        for row in [&["user", "../../etc/passwd", "Bad"][..], &["user", "global", "Bad"], &["user"], &[""]] {
            b.listed(row);
        }
        assert_eq!(apps(&b.pc), Ok(vec![]));
    }

    #[test]
    fn names_and_branches() {
        let b = bench();
        b.install("[Context]\nshared=network;\n", APP, "", "user");
        assert_eq!(b.app().name, "App");
        b.listed(&["user", APP, "Example"]);
        assert_eq!(apps(&b.pc).unwrap().len(), 1);
    }

    #[test]
    fn another_installation() {
        let (b, id) = (bench(), "org.example.Game");
        b.listed(&["system (games)", id, "Game"]);
        b.flatpak.lock().unwrap().info = Some((id, "[Application]\nname=org.example.Game\n[Context]\ndevices=all;\n"));
        let app = b.the_app(id, false);
        assert_eq!((keys(&app), app.installation.as_str()), (vec!["devices=all".into()], "games"));
        assert!(b.flatpak.lock().unwrap().calls.contains(&format!("info --show-metadata --installation=games {id}")));
        set_allowed(&b.pc, &app, "devices=all", false).unwrap();
        assert!(!b.the_app(id, false).permissions[0].allowed);
    }

    #[test]
    fn notes_are_sentences() {
        assert!(!notes().is_empty() && notes().iter().all(|n| n.ends_with('.')));
    }

    // ---- after taking away and giving back, everything is as it was, byte for byte ----

    const ALL: &str = "[Context]\nshared=network;\nsockets=x11;fallback-x11;pulseaudio;\ndevices=all;\n\
         filesystems=host:ro;home;xdg-documents;~/a\\;b\\\\:c;\n\n\
         [Session Bus Policy]\norg.freedesktop.Flatpak=talk\norg.kde.kwalletd5=talk\norg.kde.kwalletd6=talk\n\n\
         [System Bus Policy]\na.b.c=own\na.b.d=talk\n";

    fn mode(path: &Path) -> u32 {
        path.metadata().unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn there_was_no_file() {
        let b = with_app(ALL);
        for key in b.keys() {
            b.put(&key, false);
            assert!(!b.get(&key).allowed && b.get(&key).default && b.app().changed());
            assert_eq!(b.states().into_iter().filter(|(_, allowed)| !allowed).collect::<Vec<_>>(), [(key.clone(), false)]);
            assert_eq!(mode(&b.file()), 0o644);
            b.put(&key, true);
            assert!(!b.file().exists() && !b.app().changed(), "{key}");
        }
        assert_eq!(fs::read_dir(b.top.join("user/overrides")).unwrap().count(), 0);
    }

    #[test]
    fn there_was_a_file() {
        let b = with_app(ALL);
        let odd_letter = b"# caf\xe9 \xf4\x8f\xbf\xbf\n[Context]\nshared=network\n";
        for before in [
            &b""[..],
            b"\n\n",
            b"# only a comment",
            b"[Context]",
            b"[Context]\nfilesystems=\n",
            b"[Context]\nfilesystems=xdg-music;!host:reset\n",
            b"# mine\n\n[Environment]\nA=b\\sc\n\n[Context]\n # note\nfilesystems = xdg-music:ro;~/x\n\nsockets=wayland;\n\n[Policy x]\ny=z;\n\n\n",
            b"[Context]\r\nfilesystems=~/x;\r\n",
            b"[Context]\nfilesystems=host;\n[Context]\nfilesystems=host:ro;host;home\n",
            b"[Session Bus Policy]\norg.freedesktop.Flatpak=own\norg.freedesktop.portal.*=talk",
            odd_letter,
        ] {
            let name = String::from_utf8_lossy(before);
            b.write(before);
            let keys: Vec<String> = b.states().into_iter().filter(|(_, allowed)| *allowed).map(|(key, _)| key).collect();
            assert!(keys.len() > 5, "{name}");
            keys.iter().for_each(|key| b.put(key, false));
            assert!(b.states().iter().all(|(_, allowed)| !allowed), "{name}");
            // not the order they were taken in
            keys.iter().step_by(2).chain(keys.iter().skip(1).step_by(2)).for_each(|key| b.put(key, true));
            assert_eq!(fs::read(b.file()).unwrap(), before, "{name}");
            assert_eq!(mode(&b.file()), 0o644);
        }
    }

    /// Its group has another name, and it writes bytes that aren't text in another way.
    #[test]
    fn what_the_older_version_took_away() {
        let b = with_app(ALL);
        let record = r##"undo={"before": "# caf\udce9 \u00e9 \ud83d\ude00 \\udce9\n[Context]\nfilesystems=xdg-music;host;\n", "changes": {"filesystems=host": [false, ["host"]]}}"##;
        let comment = "# caf\u{10ffe9} é 😀 \\udce9";
        b.write(encoded(&format!("{comment}\n[Context]\nfilesystems=xdg-music;!host;\n\n[X-LinuxJanitor]\n{record}\n")));
        assert!(!b.get(HOST).allowed);
        b.put(NET, false);
        assert!(b.get(HOST).locked.is_none());
        let ours = decoded(&fs::read(b.file()).unwrap());
        assert!(ours.contains("\n[X-TuxCrew]\n") && !ours.contains("X-LinuxJanitor"));
        b.put(HOST, true);
        b.put(NET, true);
        assert_eq!(fs::read(b.file()).unwrap(), encoded(&format!("{comment}\n[Context]\nfilesystems=xdg-music;host;\n")));
    }

    #[test]
    fn bytes_that_are_no_text_come_back() {
        for bytes in [&b"a\xff\x80b"[..], "é😀\u{10ff80}\u{10ffff}\u{10ff7f}".as_bytes(), b"\xf4\x8f\xbf", b"\xed\xb3\xa9"] {
            assert_eq!(encoded(&decoded(bytes)), bytes);
        }
    }

    #[test]
    fn what_was_taken_away_elsewhere_too() {
        let b = with_app(ALL);
        let before = "[Context]\nfilesystems=xdg-music;!host;~/x;\n";
        b.write(before);
        assert!(!b.get(HOST).allowed);
        b.put(HOST, true);
        assert_eq!(b.lines(), ["[Context]", "filesystems=xdg-music;~/x;"]);
        b.put(HOST, false);
        assert_eq!(b.text(), before);
    }

    #[test]
    fn a_grant_of_the_user_comes_back() {
        let b = with_app("[Context]\nshared=network;\n");
        let before = "[Context]\nfilesystems=home:ro;xdg-music;\n";
        b.write(before);
        assert!(b.get(HOME).allowed && !b.get(HOME).default);
        b.put(HOME, false);
        assert_eq!(b.lines(), ["[Context]", "filesystems=!home;xdg-music;"]);
        assert!(!b.get(HOME).allowed);
        b.put(HOME, true);
        assert_eq!(b.text(), before);
    }

    #[test]
    fn other_tools_change_the_file_in_between() {
        let b = with_app(ALL);
        b.write("# comment\n[Context]\nfilesystems=~/x;host;\n");
        b.put(HOST, false);
        b.put(NET, false);
        let text = b.text();
        let record = text.lines().find(|line| line.starts_with("undo=")).unwrap();
        // the way flatpak override writes it: without comments, in another order, its groups after ours
        let context = "[Context]\nfilesystems=~/y;!host;~/x;\nshared=!network;\nsockets=!cups;\n";
        b.write(format!("{context}\n[X-TuxCrew]\n{record}\n\n[Environment]\nA=1\n"));
        b.put(NET, true);
        assert_eq!(b.lines()[..3], ["[Context]", "filesystems=~/y;!host;~/x;", "sockets=!cups;"]);
        b.put(HOST, true);
        let text = b.text();
        let lines: Vec<&str> = text.lines().filter(|line| !line.is_empty()).collect();
        assert_eq!(lines, ["[Context]", "filesystems=~/y;host;~/x;", "sockets=!cups;", "[Environment]", "A=1"]);
    }

    #[test]
    fn our_file_goes_when_others_left_nothing_in_it() {
        let b = with_app(ALL);
        b.put(HOST, false);
        b.write(b.text().replace("[Context]\n", "[Context]\n\n"));
        b.put(HOST, true);
        assert!(!b.file().exists());
    }

    #[test]
    fn our_file_stays_when_others_wrote_into_it() {
        let b = with_app(ALL);
        b.put(HOST, false);
        b.write(b.text().replace("!host;", "!host;~/x;"));
        b.put(HOST, true);
        assert_eq!(b.text(), "[Context]\nfilesystems=~/x;\n");
    }

    #[test]
    fn a_grant_made_after_ours_comes_back() {
        let b = with_app(ALL);
        b.put(HOST, false);
        b.write(b.text().replace("!host;", "!host;~/x;"));
        b.put("filesystems=~/x", false);
        b.put(HOST, true);
        assert!(!b.get("filesystems=~/x").allowed);
        b.put("filesystems=~/x", true);
        assert_eq!(b.text(), "[Context]\nfilesystems=~/x;\n");
    }

    #[test]
    fn a_record_that_makes_no_sense() {
        let b = with_app(ALL);
        for record in [
            "undo=nonsense",
            "undo={}",
            "undo=[1]",
            r#"undo={"before": 1, "changes": {}}"#,
            r#"undo={"before": null, "changes": {"a": 1}}"#,
            r#"undo={"before": "no key file", "changes": {"filesystems=host": [false, ["host"]]}}"#,
            r#"undo={"before": "", "changes": {"x=y": [false, ["z"]]}}"#,
        ] {
            b.write(format!("[Context]\nfilesystems=!host;~/x;\n\n[X-TuxCrew]\n{record}\n"));
            b.put(HOST, true);
            assert!(b.get(HOST).allowed);
            assert_eq!(b.lines(), ["[Context]", "filesystems=~/x;"], "{record}");
        }
    }

    // ---- taking away ----

    #[test]
    fn read_only_stays_read_only() {
        let b = with_app("[Context]\nfilesystems=host:ro;\n");
        assert_eq!(b.get(HOST).title, "All your files (read only)");
        b.put(HOST, false);
        assert_eq!(b.lines(), ["[Context]", "filesystems=!host;"]);
        b.put(HOST, true);
        assert_eq!(b.get(HOST).title, "All your files (read only)");
    }

    #[test]
    fn host_and_home_are_separate() {
        let b = with_app("[Context]\nfilesystems=host;home;\n");
        b.put(HOST, false);
        assert_eq!(b.states(), [(HOST.into(), false), (HOME.into(), true)]);
        b.put(HOME, false);
        b.put(HOST, true);
        assert_eq!(b.states(), [(HOST.into(), true), (HOME.into(), false)]);
        assert_eq!(b.lines(), ["[Context]", "filesystems=!home;"]);
    }

    /// Taking only the fallback from an app that has both would allow X11 always.
    #[test]
    fn x11_does_not_get_wider() {
        let b = with_app("[Context]\nsockets=x11;fallback-x11;\n");
        b.put(X11, false);
        assert_eq!(b.lines(), ["[Context]", "sockets=!x11;!fallback-x11;"]);
    }

    #[test]
    fn buses() {
        let b = with_app("[Session Bus Policy]\norg.freedesktop.Flatpak=talk\n\n[System Bus Policy]\na.b.c=talk\na.b.d=see\n");
        b.put(FLATPAK, false);
        b.put("system-talk=*", false);
        assert_eq!(b.lines(), ["[Session Bus Policy]", "org.freedesktop.Flatpak=none", "", "[System Bus Policy]", "a.b.c=none"]);
    }

    #[test]
    fn a_wildcard_reaches_them_too() {
        let b = with_app("[Session Bus Policy]\norg.freedesktop.*=talk\norg.freedesktop.Flatpak=talk\n");
        assert_eq!(b.keys(), [FLATPAK, "talk=org.freedesktop.*"]);
        assert!(b.app().permissions.iter().all(|p| p.level == Level::High));
        assert!(b.get(FLATPAK).about.contains("anyway"));
        assert!(covers("a.b.*", "a.b") && covers("a.b.*", "a.b.c") && !covers("a.b.*", "a.bc") && !covers("a.b", "a.b.c"));
    }

    #[test]
    fn escaped_names() {
        let b = with_app("[Context]\nfilesystems=~/a\\;b\\\\:c d;\n");
        assert_eq!(b.keys(), ["filesystems=~/a;b:c d"]);
        b.put("filesystems=~/a;b:c d", false);
        assert_eq!(b.lines(), ["[Context]", "filesystems=!~/a\\;b\\\\:c d;"]);
    }

    #[test]
    fn nothing_to_change() {
        let b = with_app("[Context]\nshared=network;\n");
        b.put(NET, true);
        assert!(set_allowed(&b.pc, &b.app(), HOST, true).unwrap_err().contains("doesn't ask for this any more"));
        assert!(!b.file().exists());
    }

    #[test]
    fn uninstalled_since() {
        let b = with_app("[Context]\nshared=network;\n");
        let app = b.app();
        fs::rename(b.top.join("user/app"), b.top.join("gone")).unwrap();
        b.flatpak.lock().unwrap().list = Some(String::new());
        assert!(set_allowed(&b.pc, &app, NET, false).is_err());
        assert!(!b.file().exists());
    }

    #[test]
    fn a_folder_that_refuses() {
        let b = with_app("[Context]\nshared=network;\n");
        fs::write(b.top.join("user/overrides"), "").unwrap(); // where the folder should be
        let error = set_allowed(&b.pc, &b.app(), NET, false).unwrap_err();
        assert!(error.starts_with("The Flatpak settings of Example couldn't be changed: "), "{error}");
    }

    // ---- several files ----

    #[test]
    fn the_same_app_in_both_installations() {
        let b = with_app("[Context]\nshared=network;\n");
        b.install("[Context]\nshared=network;\ndevices=all;\n", APP, "Example", "system");
        assert_eq!(apps(&b.pc).unwrap().iter().map(|a| a.user_install).collect::<Vec<_>>(), [false, true]);
        assert_eq!(keys(&b.the_app(APP, false)), ["devices=all", NET]);
        set_allowed(&b.pc, &b.the_app(APP, false), NET, false).unwrap(); // the user's file counts for both
        assert!(!b.get(NET).allowed && !permission(&b.the_app(APP, false), NET).allowed);
        assert!(!b.top.join("system/overrides").exists());
    }

    #[test]
    fn global_overrides_that_take_away() {
        let b = with_app("[Context]\nshared=network;\n");
        let path = b.override_in("user", "global", "[Context]\nshared=!network;\n");
        let p = b.get(NET);
        assert!(!p.allowed && p.default && p.locked.is_some());
        assert!(set_allowed(&b.pc, &b.app(), NET, true).is_err());
        assert!(!b.file().exists());
        assert_eq!(fs::read_to_string(path).unwrap(), "[Context]\nshared=!network;\n");
    }

    #[test]
    fn an_exception_from_a_global_override() {
        let b = with_app("[Context]\nshared=network;\n");
        b.override_in("user", "global", "[Context]\nshared=!network;\n");
        b.write("[Context]\nshared=network;\n");
        b.put(NET, false);
        assert_eq!(b.get(NET).locked, None);
        b.put(NET, true);
        assert_eq!(b.text(), "[Context]\nshared=network;\n");
    }

    #[test]
    fn global_overrides_that_grant() {
        let b = with_app("");
        b.override_in("user", "global", "[Context]\nshared=network;\n");
        assert!(b.get(NET).allowed && !b.get(NET).default && b.app().changed());
        b.put(NET, false);
        assert!(!b.get(NET).allowed && b.get(NET).locked.is_none());
        b.put(NET, true);
        assert!(!b.file().exists());
    }

    #[test]
    fn overrides_of_the_administrator() {
        let b = with_app("[Context]\nshared=network;\n");
        b.install("[Context]\nshared=network;\n", APP, "Example", "system");
        b.override_in("system", APP, "[Context]\nshared=!network;\n");
        assert!(b.get(NET).allowed); // they don't count for apps of the user
        let for_all = || permission(&b.the_app(APP, false), NET).allowed;
        assert!(!for_all());
        b.override_in("user", "global", "[Context]\nshared=network;\n");
        assert!(for_all()); // the user's come later
    }

    #[test]
    fn all_folders_turned_off_at_once() {
        let b = with_app("[Context]\nfilesystems=host;xdg-documents;\n");
        b.write("[Context]\nfilesystems=!host:reset;\n");
        assert!(b.app().permissions.iter().all(|p| p.locked.is_some() && !p.allowed));
        assert_eq!(b.keys().len(), 2);
    }

    // ---- damaged ----

    #[test]
    fn a_damaged_override_file() {
        let b = with_app("[Context]\nshared=network;\n");
        for text in [
            &b"nonsense\n"[..],
            b"key=before any group\n",
            b"[Context\nshared=x\n",
            b"[Context]\nfilesystems=a\\qb;\n",
            b"[Context]\nshared=caf\xe9;\n",
        ] {
            b.write(text);
            b.refused();
            assert_eq!(fs::read(b.file()).unwrap(), text);
        }
        fs::remove_file(b.file()).unwrap();
        b.override_in("user", "global", "nonsense\n");
        b.refused();
    }

    #[test]
    fn damaged_metadata() {
        let b = bench();
        let big = [b"[Context]\nshared=network;\n#".to_vec(), vec![b'x'; BIGGEST as usize]].concat();
        for (n, text) in [&b""[..], b"\x00\xff\xfe", b"nonsense", b"[Context]\nshared=network\\", &big].into_iter().enumerate() {
            let id = format!("org.example.App{n}");
            b.install_bytes(text, &id, "Example", "user");
            let app = b.the_app(&id, true);
            assert!(!app.changed());
            if text.is_empty() {
                assert_eq!(app.permissions, []);
            } else {
                assert!(app.permissions.len() == 1 && app.permissions[0].key == "unknown" && app.permissions[0].locked.is_some());
            }
        }
        b.listed(&["user", APP, "Example"]); // and one without any
        b.refused();
    }

    #[test]
    fn a_link() {
        let b = with_app("[Context]\nshared=network;\n");
        let target = b.top.join("dotfiles");
        fs::write(&target, "[Context]\nshared=!network;\n").unwrap();
        fs::create_dir_all(b.file().parent().unwrap()).unwrap();
        symlink(&target, b.file()).unwrap();
        assert!(!b.get(NET).allowed); // Flatpak follows it
        b.refused();
        assert!(b.file().is_symlink());
        assert_eq!(fs::read_to_string(&target).unwrap(), "[Context]\nshared=!network;\n");
        fs::remove_file(&target).unwrap();
        b.refused();
        assert!(!target.exists());
    }

    #[test]
    fn a_linked_folder() {
        let b = with_app("[Context]\nshared=network;\n");
        let elsewhere = b.top.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        symlink(&elsewhere, b.top.join("user/overrides")).unwrap();
        b.refused();
        assert_eq!(fs::read_dir(elsewhere).unwrap().count(), 0);
    }

    #[test]
    fn not_a_file() {
        let b = with_app("[Context]\nshared=network;\n");
        fs::create_dir_all(b.file().parent().unwrap()).unwrap();
        nix::unistd::mkfifo(&b.file(), nix::sys::stat::Mode::S_IRWXU).unwrap();
        b.refused();
        fs::remove_file(b.file()).unwrap();
        fs::create_dir(b.file()).unwrap();
        b.refused();
    }
}
