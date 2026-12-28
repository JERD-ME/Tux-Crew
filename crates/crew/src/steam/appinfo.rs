// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What Steam knows about its apps: whether one is a game, which systems it was made for, and the versions of Proton that Valve offers. Steam keeps
//! that in one large file that isn't text. Only the few apps that are asked for are read from it.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// The app in which Valve lists the versions of Proton.
pub(super) const PLAY: u32 = 891_390;
/// The first bytes of the kinds of this file. The newest one keeps the names apart, at the end.
pub(super) const OLD: u32 = 0x0756_4427;
const LATER: u32 = 0x0756_4428;
pub(crate) const NEW: u32 = 0x0756_4429;
/// No app comes close to these.
const LARGEST: u32 = 32 << 20;
const NAMES: u64 = 64 << 20;
const DEEP: usize = 32;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct About {
    pub name: String,
    /// "game", "tool", "config", …
    pub kind: String,
    /// "windows,linux"
    pub systems: String,
    /// Where it keeps what Steam Cloud takes, for games that leave that to Steam.
    pub saves: Vec<Saves>,
}

/// Files that belong to the player.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Saves {
    /// The place that the path begins at, such as "gameinstall" or "LinuxXdgDataHome".
    pub root: String,
    pub path: String,
    /// "*.sav"
    pub pattern: String,
    /// Also in the folders below.
    pub deep: bool,
}

/// A version of Proton from Valve.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Offered {
    /// What Steam calls it in its settings, such as "proton_9".
    pub id: String,
    pub name: String,
    pub number: u32,
}

#[derive(Debug, Default)]
pub struct Known {
    pub apps: HashMap<u32, About>,
    pub offered: Vec<Offered>,
}

enum Value {
    Text(String),
    Number(u32),
    Table(Vec<(String, Value)>),
    Other,
}

impl Value {
    fn at(&self, name: &str) -> Option<&Value> {
        let Value::Table(all) = self else { return None };
        all.iter().find(|(one, _)| one.eq_ignore_ascii_case(name)).map(|(_, value)| value)
    }

    fn text(&self, name: &str) -> String {
        match self.at(name) {
            Some(Value::Text(text)) => text.clone(),
            Some(Value::Number(number)) => number.to_string(),
            _ => String::new(),
        }
    }
}

/// Goes through the bytes of one app.
struct Bytes<'a> {
    rest: &'a [u8],
    /// The names, for the kind of file that keeps them apart.
    names: Option<&'a [String]>,
}

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (part, rest) = self.rest.split_at_checked(n)?;
        self.rest = rest;
        Some(part)
    }

    fn number(&mut self) -> Option<u32> {
        self.take(4)?.try_into().ok().map(u32::from_le_bytes)
    }

    fn text(&mut self) -> Option<String> {
        let end = self.rest.iter().position(|b| *b == 0)?;
        let text = String::from_utf8_lossy(self.take(end)?).into_owned();
        self.take(1)?;
        Some(text)
    }

    fn table(&mut self, deep: usize) -> Option<Value> {
        let mut all = vec![];
        loop {
            let kind = self.take(1)?[0];
            if kind == 8 {
                return Some(Value::Table(all));
            }
            let name = match self.names {
                Some(names) => names.get(self.number()? as usize)?.clone(),
                None => self.text()?,
            };
            let value = match kind {
                0 if deep < DEEP => self.table(deep + 1)?,
                1 => Value::Text(self.text()?),
                2 => Value::Number(self.number()?),
                3 | 4 | 6 => self.take(4).map(|_| Value::Other)?,
                7 | 10 => self.take(8).map(|_| Value::Other)?,
                _ => return None,
            };
            all.push((name, value));
        }
    }
}

fn number(file: &mut impl Read) -> Option<u32> {
    let mut four = [0; 4];
    file.read_exact(&mut four).ok()?;
    Some(u32::from_le_bytes(four))
}

fn names(file: &mut (impl Read + Seek)) -> Option<Vec<String>> {
    let mut eight = [0; 8];
    file.read_exact(&mut eight).ok()?;
    let back = file.stream_position().ok()?;
    file.seek(SeekFrom::Start(u64::from_le_bytes(eight))).ok()?;
    let count = number(file)? as usize;
    let mut all = vec![];
    file.take(NAMES).read_to_end(&mut all).ok()?;
    file.seek(SeekFrom::Start(back)).ok()?;
    let names: Vec<String> = all.split(|b| *b == 0).take(count).map(|name| String::from_utf8_lossy(name).into_owned()).collect();
    (names.len() == count).then_some(names)
}

fn read_from(file: &mut (impl Read + Seek), wanted: &HashSet<u32>) -> Option<Known> {
    let kind = number(file)?;
    // before the table of an app: its state, two times, a number, a sum, and in the later kinds a second sum
    let head = match kind {
        OLD => 4 + 4 + 8 + 20 + 4,
        LATER | NEW => 4 + 4 + 8 + 20 + 4 + 20,
        _ => return None,
    };
    number(file)?; // the world that it belongs to
    let names = if kind == NEW { Some(names(file)?) } else { None };
    let mut known = Known::default();
    loop {
        let app = number(file)?;
        if app == 0 {
            return Some(known);
        }
        let size = number(file)?;
        if app != PLAY && !wanted.contains(&app) || size > LARGEST {
            file.seek(SeekFrom::Current(i64::from(size))).ok()?;
            continue;
        }
        let mut all = vec![0; size as usize];
        file.read_exact(&mut all).ok()?;
        let mut bytes = Bytes { rest: all.get(head..).unwrap_or_default(), names: names.as_deref() };
        let Some(table) = bytes.table(0) else { continue };
        let Some(info) = table.at("appinfo") else { continue };
        if app == PLAY {
            known.offered = offered(info);
        } else if let Some(common) = info.at("common") {
            let (name, kind, systems) = (common.text("name"), common.text("type").to_lowercase(), common.text("oslist").to_lowercase());
            let about = About { name, kind, systems, saves: info.at("ufs").map(saves).unwrap_or_default() };
            known.apps.insert(app, about);
        }
    }
}

/// Each place as it stands there, and once more as it is on Linux, where the game has another one for that.
fn saves(cloud: &Value) -> Vec<Saves> {
    let list = |name: &str| match cloud.at(name) {
        Some(Value::Table(all)) => all.iter().map(|(_, one)| one).collect::<Vec<_>>(),
        _ => vec![],
    };
    let mut found = vec![];
    for file in list("savefiles") {
        let deep = !matches!(file.text("recursive").as_str(), "" | "0");
        let one = Saves { root: file.text("root"), path: file.text("path"), pattern: file.text("pattern"), deep };
        for other in list("rootoverrides") {
            let instead = other.text("useinstead");
            if other.text("os").eq_ignore_ascii_case("linux") && other.text("root").eq_ignore_ascii_case(&one.root) && !instead.is_empty() {
                found.push(Saves { root: instead, path: format!("{}/{}", other.text("addpath"), one.path), ..one.clone() });
            }
        }
        found.push(one);
    }
    found
}

/// Those that run programs for Windows on Linux.
fn offered(info: &Value) -> Vec<Offered> {
    let Some(Value::Table(all)) = info.at("extended").and_then(|more| more.at("compat_tools")) else { return vec![] };
    let of = |(id, tool): &(String, Value)| {
        let (from, to) = (tool.text("from_oslist"), tool.text("to_oslist"));
        let fits = from.split(',').any(|one| one == "windows") && to.split(',').any(|one| one == "linux");
        let name = Some(tool.text("display_name")).filter(|name| !name.is_empty()).unwrap_or_else(|| id.clone());
        fits.then(|| Offered { id: id.clone(), name, number: tool.text("appid").parse().unwrap_or(0) })
    };
    all.iter().filter_map(of).collect()
}

/// None: the file isn't there, or of a kind that nobody here knows.
pub fn read(file: &Path, wanted: &HashSet<u32>) -> Option<Known> {
    read_from(&mut BufReader::new(File::open(file).ok()?), wanted)
}

#[cfg(test)]
mod tests {
    use super::super::samples::{app, appinfo as made, play, saved_in};
    use super::*;

    #[test]
    fn all_three_kinds() {
        for kind in [OLD, LATER, NEW] {
            let file = made(
                kind,
                &[
                    (440, app("Hats", "Game", "windows,linux")),
                    (5, app("Not asked", "Game", "windows")),
                    play(),
                    (228_980, app("Shared", "Tool", "")),
                ],
            );
            let known = read_from(&mut std::io::Cursor::new(&file), &[440, 228_980, 77].into()).unwrap();
            assert_eq!(known.apps.len(), 2, "{kind:x}");
            assert_eq!(known.apps[&440], About { name: "Hats".into(), kind: "game".into(), systems: "windows,linux".into(), ..About::default() });
            assert_eq!(known.apps[&228_980].kind, "tool");
            let offered: Vec<(&str, &str, u32)> = known.offered.iter().map(|o| (&o.id[..], &o.name[..], o.number)).collect();
            assert_eq!(offered, [("proton_experimental", "Proton Experimental", 1_493_710), ("proton_10", "Proton 10.0-3", 3_658_110)]);
        }
    }

    #[test]
    fn where_the_saves_are() {
        let file =
            made(NEW, &[(440, saved_in("Hats", &[("WinMyDocuments", "My Games/Hats", "*.sav", true), ("gameinstall", "", "options.txt", false)]))]);
        let known = read_from(&mut std::io::Cursor::new(&file), &[440].into()).unwrap();
        let one = |root: &str, path: &str, pattern: &str, deep| Saves { root: root.into(), path: path.into(), pattern: pattern.into(), deep };
        assert_eq!(
            known.apps[&440].saves,
            [
                one("LinuxXdgDataHome", "hats/My Games/Hats", "*.sav", true),
                one("WinMyDocuments", "My Games/Hats", "*.sav", true),
                one("gameinstall", "", "options.txt", false)
            ]
        );
    }

    #[test]
    fn damaged_files() {
        let file = made(NEW, &[(440, app("Hats", "Game", "")), play()]);
        for end in 0..file.len() {
            let _ = read_from(&mut std::io::Cursor::new(&file[..end]), &[440].into()); // it only must not fall over
        }
        for at in 0..file.len() {
            let mut one = file.clone();
            one[at] ^= 0xff;
            let _ = read_from(&mut std::io::Cursor::new(&one), &[440].into());
        }
        assert!(read_from(&mut std::io::Cursor::new(b"something else"), &HashSet::new()).is_none());
        // one app that can't be read doesn't hide the others
        let odd = made(OLD, &[(440, vec![]), (5, app("Fine", "Game", ""))]);
        assert_eq!(read_from(&mut std::io::Cursor::new(&odd), &[440, 5].into()).unwrap().apps.len(), 1);
    }
}
