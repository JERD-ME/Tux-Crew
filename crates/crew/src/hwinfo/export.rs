// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The report as a text file, and what is hidden in it: serial numbers, addresses, UUIDs and names that people gave.

use std::sync::LazyLock;

use regex::{Regex, escape};

use super::*;
use crate::names;

pub const HIDDEN: &str = "(hidden)";

/// Patterns, and what is written instead: "$1" is what stays.
static SECRETS: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
    const PATTERNS: [(&str, &str); 28] = [
        // UUID
        (r"\b[0-9a-fA-F]{8}-(?:[0-9a-fA-F]{4}-){3}[0-9a-fA-F]{12}\b", "(hidden)"),
        // Network adapters that are named after their address
        (r"\b(?:wlx|enx)[0-9a-f]{12}\b", "(hidden)"),
        // USB sound names end in the serial number
        (r"([._]usb-)\S+?(-[0-9]{2}\b)", "${1}(hidden)${2}"),
        // The battery of a wireless controller has its serial number in the name
        (r"(?i)(\bsteam[-_]controller[-_])\S+?([-_]battery)", "${1}(hidden)${2}"),
        // Short UUIDs of FAT and old disks
        (r"(?i)(UUID=)[^\s,]+", "${1}(hidden)"),
        (r"\b[0-9A-F]{4}-[0-9A-F]{4}\b", "(hidden)"),
        // Start-up options can name a disk by its serial number, and this PC by its name or its machine ID
        (r"(/by-id/)[^\s,]+", "${1}(hidden)"),
        (r"(/by-partuuid/)[^\s,]+", "${1}(hidden)"),
        (r"(/by-label/)[^\s,]+", "${1}(hidden)"),
        (r"(LABEL=)[^\s,]+", "${1}(hidden)"),
        (r"(hostname=)\S+", "${1}(hidden)"),
        (r"\b[0-9a-f]{32}\b", "(hidden)"),
        // Those of PCs that start from the network
        (r"(\bip=)\S+", "${1}(hidden)"),
        (r"(root=)(?:nfs|cifs|iscsi|dhcp|nbd|fcoe|http)\S*", "${1}(hidden)"),
        (r"(\bnfsroot=)\S+", "${1}(hidden)"),
        (r"(\bBOOTIF=)\S+", "${1}(hidden)"),
        (r"(\bnameserver=)\S+", "${1}(hidden)"),
        // And the sign-in for their disk
        (r"(?i)(passw(?:or)?d=)\S+", "${1}(hidden)"),
        (r"(?i)(username=)\S+", "${1}(hidden)"),
        (r"(?i)(cifs(?:user|pass)=)\S+", "${1}(hidden)"),
        // Drives of a server: the name often has a serial number in it, and what the user calls it
        (r"\b(?:iqn|eui|naa)\.[^\s,\]]+", "(hidden)"),
        // Speakers in the network
        (r"(\braop_sink\.)\S+", "${1}(hidden)"),
        (r"(\btunnel(?:-(?:sink|source)(?:-new)?)?\.)\S+", "${1}(hidden)"),
        (r"\b192\.168\.[0-9]{1,3}\.[0-9]{1,3}\b", "(hidden)"),
        // An IPv4 address with its prefix
        (r"\b(?:(?:25[0-5]|2[0-4][0-9]|1?[0-9]?[0-9])\.){3}(?:25[0-5]|2[0-4][0-9]|1?[0-9]?[0-9])/[0-9]+\b", "(hidden)"),
        // IPv6
        (r"(?i)\b(?:[0-9a-f]{1,4}:){4,7}[0-9a-f]{1,4}\b", "(hidden)"),
        (r"(?i)\b(?:[0-9a-f]{1,4}:){1,6}(?::[0-9a-f]{1,4}){1,6}\b", "(hidden)"),
        (r"(?i)\b(?:[0-9a-f]{1,4}:){2,7}:(?:/[0-9]{1,3}\b)?", "(hidden)"),
    ];
    PATTERNS.iter().map(|(pattern, instead)| (Regex::new(pattern).expect("a good pattern"), *instead)).collect()
});

/// A MAC address, also in Bluetooth sound names.
static MAC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:[0-9a-fA-F]{2}[:_-]){5}[0-9a-fA-F]{2}").expect("a good pattern"));

/// Hides what the pattern finds, unless a letter beside it shows that it is a part of something longer.
fn hide(text: &str, pattern: &Regex, belongs: fn(char) -> bool) -> String {
    let (mut out, mut done, mut from) = (String::new(), 0, 0);
    while let Some(m) = pattern.find_at(text, from) {
        let alone = !text[..m.start()].ends_with(belongs) && !text[m.end()..].starts_with(belongs);
        if alone && !m.is_empty() {
            out.push_str(&text[done..m.start()]);
            out.push_str(HIDDEN);
            (done, from) = (m.end(), m.end());
        } else {
            let Some(next) = text[m.start()..].chars().next() else { break };
            from = m.start() + next.len_utf8();
        }
    }
    out.push_str(&text[done..]);
    out
}

/// Where disks are mounted under a name that somebody gave them.
const PLACES: [&str; 3] = ["/media/", "/mnt/", "/srv/"];

/// Such a name can have spaces and commas: everything behind the place goes, but not the bracket around it.
fn hide_media(text: &str) -> String {
    let mut from = 0;
    let next = |from: usize| PLACES.iter().filter_map(|place| Some(from + text[from..].find(place)? + place.len())).min();
    while let Some(at) = next(from) {
        let name = &text[at..];
        if !name.is_empty() && !name.starts_with(HIDDEN) {
            let bracket = if name.len() > 1 && name.ends_with(')') { ")" } else { "" };
            return format!("{}{HIDDEN}{bracket}", &text[..at]);
        }
        from = at;
    }
    text.into()
}

/// The name of the user's folder in paths. There it can also be one of two letters, which is a word or a unit elsewhere.
fn hide_home(text: &str, home: &str) -> String {
    let begins = |before: Option<char>| before.is_none_or(|c| c.is_whitespace() || "(=:,'\"".contains(c));
    let hidden = |part: &str| {
        let rest = part.strip_prefix(home).filter(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || "_.-".contains(c)));
        rest.map_or(part.into(), |rest| format!("{HIDDEN}{rest}"))
    };
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('/') {
        let before = rest[..at].chars().next_back().or(out.chars().next_back());
        out.push_str(&rest[..at]);
        let end = rest[at..].find(|c: char| c.is_whitespace() || c == ',' || c == ')').map_or(rest.len(), |n| at + n);
        if begins(before) {
            for part in rest[at + 1..end].split('/') {
                out.push('/');
                out.push_str(&hidden(part));
            }
            rest = &rest[end..];
        } else {
            out.push('/');
            rest = &rest[at + 1..];
        }
    }
    out + rest
}

/// Of a line of /etc/passwd: the number of the account, the name to sign in with, and the real one.
fn row(line: &str) -> Option<(u32, String, String)> {
    let fields: Vec<&str> = line.split(':').collect();
    let real = fields.get(4)?.split(',').next().unwrap_or_default().trim().to_string();
    Some((fields[2].parse().ok()?, fields[0].to_string(), real))
}

/// The name that the user signs in with, and the real one.
fn account(pc: &Pc) -> (String, String) {
    let (code, out) = pc.run_for(10.0, ["getent", "passwd", &pc.uid.to_string()]);
    let table = if code == 0 { out } else { pc.read("/etc/passwd").unwrap_or_default() };
    let mine = table.lines().filter_map(row).find(|(id, ..)| *id == pc.uid && *id != 0);
    mine.map(|(_, login, real)| (login, real)).unwrap_or_default()
}

/// The same of the other people on this PC, as single words.
fn others(pc: &Pc) -> Vec<String> {
    let people = |(id, ..): &(u32, String, String)| (1000..60_000).contains(id) && *id != pc.uid;
    let table = pc.read("/etc/passwd").unwrap_or_default();
    let words = |(_, login, real): (u32, String, String)| [login].into_iter().chain(real.split_whitespace().map(String::from).collect::<Vec<_>>());
    table.lines().filter_map(row).filter(people).flat_map(words).filter(|word| !PLAIN.contains(&word.to_lowercase().as_str())).collect()
}

/// In the place of a real name these say nothing about anybody.
const PLAIN: [&str; 12] = ["user", "admin", "administrator", "live", "system", "account", "default", "home", "desktop", "linux", "test", "the"];

/// Hides what says who somebody is, in texts that can have anything in them.
pub struct Scrubber {
    home: String,
    /// The name of the user and those of the PC.
    names: Vec<Regex>,
}

impl Scrubber {
    pub fn new(pc: &Pc) -> Scrubber {
        Scrubber::with(pc, vec![])
    }

    /// Hides the other people on this PC, too.
    pub fn for_all(pc: &Pc) -> Scrubber {
        Scrubber::with(pc, others(pc))
    }

    fn with(pc: &Pc, others: Vec<String>) -> Scrubber {
        let (login, real) = account(pc);
        let (home, whole) = (name_of(&pc.home), node(pc));
        let host = whole.split('.').next().unwrap_or_default();
        let id = system::os_release(pc).remove("ID").unwrap_or_default().to_lowercase(); // a new Fedora is called "fedora"
        let usual = |word: &str| word == "localhost" || word == id;
        let real: Vec<String> = real.split_whitespace().filter(|word| !PLAIN.contains(&word.to_lowercase().as_str())).map(String::from).collect();
        let words = [real.join(" "), login.clone(), home.clone(), whole.clone(), host.into(), host.replace('-', "--")]; // LVM writes every - in a name double
        let own = |word: &String| *word == home || *word == login;
        let telling =
            words.into_iter().chain(real).chain(others).filter(|word| word.chars().count() > 2 && (own(word) || !usual(&word.to_lowercase())));
        // also in "samuels-laptop"
        let names = telling.filter_map(|word| Regex::new(&format!("(?i){}(?:['’]?s)?", escape(&word))).ok()).collect();
        Scrubber { home, names }
    }

    pub fn scrub(&self, text: &str) -> String {
        let mut text = hide_media(&hide(text, &MAC, |c| c.is_ascii_hexdigit()));
        for (pattern, instead) in SECRETS.iter() {
            if let std::borrow::Cow::Owned(new) = pattern.replace_all(&text, *instead) {
                text = new;
            }
        }
        if !self.home.is_empty() {
            text = hide_home(&text, &self.home);
        }
        self.names.iter().fold(text, |text, name| hide(&text, name, char::is_alphanumeric))
    }
}

/// Hides serial numbers, addresses, UUIDs and the names of the user and of this PC.
pub fn scrub(pc: &Pc, text: &str) -> String {
    Scrubber::new(pc).scrub(text)
}

/// A USB drive is called by its name in the names of some rows: "sdb1 (/media/Kids, 2020)"
fn without_media(name: &str) -> String {
    let inside = |place| Some((name.strip_suffix(')')?.split_once(place)?.0, place));
    PLACES.into_iter().find_map(inside).map_or_else(|| name.into(), |(before, place)| format!("{before}{place}{HIDDEN})"))
}

/// What the sensors said, and when.
#[derive(Debug, Clone, Default)]
pub struct Reading {
    pub all: Vec<Sensor>,
    pub at: f64,
}

/// The text file. Serial numbers, addresses, names and UUIDs are left out unless asked for.
pub fn report(pc: &Pc, pages: &[Page], secrets: bool, sensors: &Reading) -> String {
    let about = if secrets { "Serial numbers and addresses are included." } else { "Serial numbers, addresses, names and UUIDs are hidden." };
    let mut out = vec![format!("{}: System info", names::NAME), crate::text::date(pc.now(), "%Y-%m-%d %H:%M"), about.into(), String::new()];
    for page in pages {
        let title = if page.title == page.group { String::new() } else { format!(": {}", page.title) };
        out.extend([String::new(), format!("==== {}{title} ====", page.group)]);
        for s in page.sections.iter().filter(|s| !s.passing) {
            out.extend([String::new(), format!("[{}]", s.title)]);
            for r in &s.rows {
                let name = if secrets { r.name.clone() } else { without_media(&r.name) };
                let name = if name.is_empty() { name } else { format!("{name}:") };
                let value = if r.private && !secrets { HIDDEN } else { &r.value };
                out.push(format!("  {name:<34} {value}"));
            }
        }
    }
    if !sensors.all.is_empty() {
        let read = crate::text::date(sensors.at, "%Y-%m-%d %H:%M"); // that can be long before the file is saved
        out.extend([String::new(), format!("==== Sensors, read {read}: value, lowest, highest ====")]);
        let mut group = "";
        for x in &sensors.all {
            if x.group != group {
                group = &x.group;
                out.extend([String::new(), format!("[{group}]")]);
            }
            out.push(format!("  {:<34} {}, {}, {}", format!("{}:", x.name), x.show(x.value), x.show(x.low), x.show(x.high)));
        }
    }
    if !secrets {
        let scrubber = Scrubber::new(pc);
        out.iter_mut().for_each(|line| *line = scrubber.scrub(line));
    }
    out.join("\n") + "\n"
}
