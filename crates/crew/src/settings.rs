// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The user's small choices, such as the colour of the screen: a file with one value for each name.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Map, Value};

use crate::files;
use crate::names;
use crate::pc::Pc;

pub struct Settings {
    file: PathBuf,
    values: Mutex<BTreeMap<String, String>>,
}

fn load(file: &PathBuf) -> BTreeMap<String, String> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let found: Map<String, Value> = serde_json::from_str(&text).unwrap_or_default();
    found.into_iter().filter_map(|(k, v)| if let Value::String(s) = v { Some((k, s)) } else { None }).collect()
}

/// Before a file is written again: a damaged one is kept under another name, because somebody can still get something out of it. So is one that
/// can't be read, such as one that belongs to root. Err: it is still there, so nothing may be written in its place.
pub(crate) fn put_aside(file: &Path, is_fine: impl Fn(&Value) -> bool) -> std::io::Result<()> {
    let damaged = match std::fs::read(file) {
        Ok(text) => !text.is_empty() && !serde_json::from_slice(&text).is_ok_and(|text| is_fine(&text)),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    };
    if damaged { std::fs::rename(file, file.with_extension("json.damaged")) } else { Ok(()) }
}

impl Settings {
    pub fn of(pc: &Pc) -> Settings {
        Settings::at(names::config(pc).join("settings.json"))
    }

    pub fn at(file: PathBuf) -> Settings {
        let values = Mutex::new(load(&file));
        Settings { file, values }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, String>> {
        self.values.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get(&self, name: &str) -> Option<String> {
        self.lock().get(name).cloned()
    }

    pub fn or(&self, name: &str, usual: &str) -> String {
        self.get(name).unwrap_or_else(|| usual.into())
    }

    /// A switch: "yes" or "no".
    pub fn on(&self, name: &str, usual: bool) -> bool {
        self.get(name).map_or(usual, |v| v != "no" && (usual || v == "yes"))
    }

    pub fn number(&self, name: &str, usual: i64) -> i64 {
        self.get(name).and_then(|v| v.parse().ok()).unwrap_or(usual)
    }

    /// Several names in one value.
    pub fn list(&self, name: &str) -> Vec<String> {
        self.get(name).map(|v| v.split('\n').filter(|w| !w.is_empty()).map(String::from).collect()).unwrap_or_default()
    }

    /// Keeps a value. When the disk is full, it is only known until the app ends.
    pub fn set(&self, name: &str, value: &str) {
        self.change(|all| {
            all.insert(name.into(), value.into());
        });
    }

    pub fn set_all(&self, more: BTreeMap<String, String>) {
        self.change(|all| all.extend(more.clone()));
    }

    pub fn turn(&self, name: &str, on: bool) {
        self.set(name, if on { "yes" } else { "no" });
    }

    pub fn set_list(&self, name: &str, values: &[String]) {
        self.set(name, &values.join("\n"));
    }

    pub fn forget(&self, name: &str) {
        self.change(|all| {
            all.remove(name);
        });
    }

    pub fn all(&self) -> BTreeMap<String, String> {
        self.lock().clone()
    }

    /// What another part of the app, such as the watcher for alerts, wrote in the meantime stays.
    fn change(&self, how: impl Fn(&mut BTreeMap<String, String>)) {
        let mut values = self.lock();
        how(&mut values);
        if put_aside(&self.file, Value::is_object).is_err() {
            return;
        }
        let mut there = load(&self.file);
        how(&mut there);
        let text: Map<String, Value> = there.into_iter().map(|(k, v)| (k, Value::String(v))).collect();
        let _ = files::keep_whole(&self.file, serde_json::to_string_pretty(&text).unwrap_or_default() + "\n");
    }
}

/// The values from a file with lines such as colour=green. Only what stands in its first group.
pub fn from_ini(text: &str) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    for line in text.lines().skip_while(|l| l.trim() != "[General]").skip(1).take_while(|l| !l.starts_with('[')) {
        let Some((name, value)) = line.split_once('=') else { continue };
        let value = plain(value);
        if value != "@Invalid()" {
            found.insert(name.replace("%20", " "), value);
        }
    }
    found
}

/// Without the quotes and backslashes of such a file.
fn plain(value: &str) -> String {
    let value = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(value);
    let (mut out, mut letters) = (String::new(), value.chars().peekable());
    while let Some(c) = letters.next() {
        match (c, if c == '\\' { letters.next() } else { None }) {
            (_, Some('n')) => out.push('\n'),
            (_, Some('t')) => out.push('\t'),
            (_, Some('x')) => {
                let mut code = 0;
                while let Some(digit) = letters.peek().and_then(|c| c.to_digit(16)) {
                    code = code * 16 + digit;
                    letters.next();
                }
                out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
            }
            (_, Some(other)) => out.push(other),
            (c, None) => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_stay_and_nobody_overwrites_another() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a/settings.json");
        let (one, two) = (Settings::at(file.clone()), Settings::at(file.clone()));
        one.set("colour", "amber");
        two.turn("sounds", true);
        two.set_list("released", &["a b".into(), "c".into()]);
        let new = Settings::at(file);
        assert_eq!(
            (new.or("colour", "green"), new.on("sounds", false), new.on("frame", true), new.list("released").len()),
            ("amber".into(), true, true, 2)
        );
        new.forget("colour");
        assert_eq!((new.get("colour"), new.number("colour", 7)), (None, 7));
    }

    #[test]
    fn a_damaged_file_counts_as_empty() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("s");
        std::fs::write(&file, "{oops").unwrap();
        let settings = Settings::at(file);
        assert!(settings.all().is_empty());
        settings.set("a", "b");
        settings.set("a", "c");
        // what was in it isn't lost
        assert_eq!(std::fs::read_to_string(folder.path().join("s.json.damaged")).unwrap(), "{oops");
    }

    /// Such as one that belongs to root after the app ran with sudo once. A folder can't be read either.
    #[test]
    fn a_file_that_cant_be_read_is_never_written_over() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("s.json");
        std::fs::create_dir(&file).unwrap();
        std::fs::write(file.join("x"), "y").unwrap();
        let settings = Settings::at(file.clone());
        settings.set("a", "b");
        assert_eq!(std::fs::read_to_string(folder.path().join("s.json.damaged/x")).unwrap(), "y");
        assert_eq!(Settings::at(file.clone()).get("a").unwrap(), "b");
        // and with no place to put it aside, it stays
        std::fs::write(&file, "{oops").unwrap();
        settings.set("a", "c");
        assert_eq!((settings.get("a").unwrap(), std::fs::read_to_string(file).unwrap()), ("c".into(), "{oops".into()));
    }

    #[test]
    fn the_file_of_the_older_version() {
        let text = "[General]\ncolour=amber\ntext-size=24\nmenu%20open=\"DOCTOR,GUARD\"\nnote=\"a;\\\"b\\xe9\"\n\n[Other]\ncolour=red\n";
        let found = from_ini(text);
        assert_eq!(
            (found["colour"].as_str(), found["text-size"].as_str(), found["menu open"].as_str(), found["note"].as_str()),
            ("amber", "24", "DOCTOR,GUARD", "a;\"bé")
        );
        assert_eq!(found.len(), 4);
    }
}
