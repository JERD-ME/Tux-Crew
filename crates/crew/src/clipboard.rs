// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What clipboard managers remember: passwords, addresses, messages. What was copied is only ever shown in the window. It never gets into a log,
//! a message, or the words of a command, which everybody on the PC could see.

use std::path::PathBuf;

use serde_json::Value;

use crate::keep::{self, Guard};
use crate::pc::{Pc, Stopper};
use crate::step::{Job, ended, job};
use crate::{text, tr, trn};

const LIMIT: f64 = 10.0;
/// As much of an entry as is shown.
const LONG: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Manager {
    Klipper,
    GPaste,
    CopyQ,
    Cliphist,
    Clipman,
    /// These have no way in from outside.
    Xfce,
    Indicator,
}

const ALL: [Manager; 7] = [Manager::Klipper, Manager::GPaste, Manager::CopyQ, Manager::Cliphist, Manager::Clipman, Manager::Xfce, Manager::Indicator];

impl Manager {
    pub fn name(self) -> &'static str {
        match self {
            Manager::Klipper => "Klipper (KDE)",
            Manager::GPaste => "GPaste",
            Manager::CopyQ => "CopyQ",
            Manager::Cliphist => "cliphist",
            Manager::Clipman => "clipman",
            Manager::Xfce => "Clipman (Xfce)",
            Manager::Indicator => "Clipboard Indicator (GNOME)",
        }
    }

    fn there(self, pc: &Pc) -> bool {
        match self {
            Manager::Klipper => {
                let desktop = pc.env("XDG_CURRENT_DESKTOP").unwrap_or_default();
                desktop.split(':').any(|one| one == "KDE") && ["busctl", "qdbus6", "qdbus-qt6", "qdbus"].iter().any(|tool| pc.have(tool))
            }
            Manager::GPaste => pc.have("gpaste-client"),
            Manager::CopyQ => pc.have("copyq"),
            Manager::Cliphist => pc.have("cliphist"),
            Manager::Clipman => pc.have("clipman"),
            Manager::Xfce => pc.have("xfce4-popup-clipman"),
            Manager::Indicator => pc.data_home().join("gnome-shell/extensions/clipboard-indicator@tudmotu.com").is_dir(),
        }
    }

    /// Can its history be read and cleared from here?
    pub fn open(self) -> bool {
        !matches!(self, Manager::Xfce | Manager::Indicator)
    }

    /// Where it keeps what was copied, below the home folder.
    fn places(self, pc: &Pc) -> Vec<PathBuf> {
        let (data, config) = (pc.data_home(), pc.config_home());
        match self {
            Manager::Klipper => vec![data.join("klipper")],
            Manager::GPaste => vec![data.join("gpaste")],
            Manager::CopyQ => vec![config.join("copyq"), data.join("copyq")],
            Manager::Cliphist => vec![db_of_cliphist(pc)],
            Manager::Clipman => vec![data.join("clipman.json")],
            Manager::Xfce | Manager::Indicator => vec![],
        }
    }

    fn stays(self, pc: &Pc, never: &Guard) -> bool {
        let word = match self {
            Manager::Klipper => "klipper",
            Manager::GPaste => "gpaste",
            Manager::CopyQ => "copyq",
            Manager::Cliphist => "cliphist",
            _ => "clipman",
        };
        never.apps.iter().any(|app| app.contains(word)) || self.places(pc).iter().any(|place| never.near(place))
    }

    /// Can a single entry be deleted?
    pub fn single(self) -> bool {
        matches!(self, Manager::GPaste | Manager::Cliphist)
    }
}

/// Is there any on this PC? Quick, for the menu.
pub fn any(pc: &Pc) -> bool {
    ALL.iter().any(|one| one.there(pc))
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Entry {
    /// What the manager calls it.
    pub id: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Board {
    pub manager: Manager,
    /// None: it didn't answer, so most likely it isn't running.
    pub entries: Option<Vec<Entry>>,
}

pub fn read(pc: &Pc) -> Vec<Board> {
    ALL.into_iter()
        .filter(|one| one.there(pc))
        .map(|manager| Board { manager, entries: if manager.open() { entries(pc, manager) } else { None } })
        .collect()
}

/// One line, without anything that could draw on the screen.
fn short(text: &str) -> String {
    text::printable(&text.split_whitespace().collect::<Vec<_>>().join(" "), LONG)
}

fn numbered(all: impl IntoIterator<Item = String>) -> Vec<Entry> {
    all.into_iter().enumerate().map(|(n, text)| Entry { id: n.to_string(), text: short(&text) }).collect()
}

fn said(pc: &Pc, cmd: &[&str]) -> Option<String> {
    let (code, out) = pc.run_for(LIMIT, cmd);
    (code == 0).then_some(out)
}

const KLIPPER: [&str; 3] = ["org.kde.klipper", "/klipper", "org.kde.klipper.klipper"];

fn klipper(pc: &Pc, method: &str) -> Option<Vec<String>> {
    let [service, path, face] = KLIPPER;
    if pc.have("busctl") {
        let out = said(pc, &["busctl", "--user", "--json=short", "call", service, path, face, method])?;
        let all: Value = serde_json::from_str(&out).ok()?;
        // clearing answers with nothing
        let words = match all.pointer("/data/0") {
            Some(words) => words.as_array()?.clone(),
            None if method.starts_with("clear") => vec![],
            None => return None,
        };
        return Some(words.iter().filter_map(Value::as_str).map(String::from).collect());
    }
    let tool = ["qdbus6", "qdbus-qt6", "qdbus"].into_iter().find(|tool| pc.have(tool))?;
    said(pc, &[tool, service, path, &format!("{face}.{method}")]).map(|out| out.lines().map(String::from).collect())
}

const COPYQ_READ: &str = "var a=[];for(var i=0;i<Math.min(size(),10000);++i)a.push(str(read('text/plain',i)).substr(0,400));print(JSON.stringify(a))";
/// What is pinned stays, and says so with an error.
const COPYQ_CLEAR: &str = "for(var i=size()-1;i>=0;--i){try{remove(i)}catch(e){}}";

fn db_of_cliphist(pc: &Pc) -> PathBuf {
    let settings = pc.env_path("CLIPHIST_CONFIG_PATH").unwrap_or_else(|| pc.config_home().join("cliphist/config"));
    let line = |line: &str| line.trim().strip_prefix("db-path").filter(|rest| rest.starts_with([' ', '\t'])).map(|rest| rest.trim().into());
    let by_settings = || {
        let text = crate::files::content(&settings, 1 << 20)?;
        String::from_utf8_lossy(&text).lines().find_map(line)
    };
    let cache = || pc.env_path("XDG_CACHE_HOME").unwrap_or_else(|| pc.home.join(".cache"));
    pc.env_path("CLIPHIST_DB_PATH").or_else(by_settings).unwrap_or_else(|| cache().join("cliphist/db"))
}

fn entries(pc: &Pc, manager: Manager) -> Option<Vec<Entry>> {
    match manager {
        Manager::Klipper => klipper(pc, "getClipboardHistoryMenu").map(numbered),
        Manager::GPaste => {
            let out = said(pc, &["gpaste-client", "history", "--oneline"])?;
            let one = |line: &str| line.split_once(": ").map(|(id, text)| Entry { id: id.trim().into(), text: short(text) });
            Some(out.lines().filter_map(one).collect())
        }
        Manager::CopyQ => {
            let out = said(pc, &["copyq", "eval", COPYQ_READ])?;
            serde_json::from_str::<Vec<String>>(&out).ok().map(numbered)
        }
        Manager::Cliphist => {
            let (code, out) = pc.run_for(LIMIT, ["cliphist", "list"]);
            // without any entry yet, there is no database, and it ends with an error, too
            if code != 0 && db_of_cliphist(pc).symlink_metadata().is_ok() {
                return None;
            }
            let one = |line: &str| line.split_once('\t').map(|(id, text)| Entry { id: id.into(), text: short(text) });
            Some(out.lines().filter(|_| code == 0).filter_map(one).collect())
        }
        Manager::Clipman => {
            let mut all: Vec<String> = match std::fs::read(pc.data_home().join("clipman.json")) {
                Ok(data) => serde_json::from_slice(&data).ok()?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
                Err(_) => return None,
            };
            all.reverse(); // the newest stands last
            Some(numbered(all))
        }
        Manager::Xfce | Manager::Indicator => None,
    }
}

fn clear_one(pc: &Pc, manager: Manager) -> bool {
    let run = |cmd: &[&str]| pc.run_for(LIMIT, cmd).0 == 0;
    match manager {
        Manager::Klipper => {
            // what is in the clipboard right now would be the first entry of the new history
            klipper(pc, "clearClipboardContents");
            klipper(pc, "clearClipboardHistory").is_some()
        }
        Manager::GPaste => run(&["gpaste-client", "empty"]),
        Manager::CopyQ => run(&["copyq", "eval", COPYQ_CLEAR]),
        Manager::Cliphist => run(&["cliphist", "wipe"]),
        Manager::Clipman => run(&["clipman", "clear", "--all"]),
        Manager::Xfce | Manager::Indicator => false,
    }
}

impl Board {
    /// It doesn't have to run, so there is something that can't be read, and clearing it can still work.
    pub fn unread(&self) -> bool {
        self.entries.is_none() && matches!(self.manager, Manager::Cliphist | Manager::Clipman)
    }
}

/// Clears the history of these managers, and looks whether it is empty. They had something in them when the user was asked.
pub fn clear(asked: Vec<Manager>) -> Job {
    job(move |pc, emit| {
        let (mut failed, mut spared, mut cleared) = (false, false, false);
        let never = match keep::guard(pc) {
            Ok(never) => never,
            Err(e) => {
                emit.line(&e.to_string());
                return ended::KEPT;
            }
        };
        for board in read(pc).into_iter().filter(|board| board.manager.open()) {
            let name = board.manager.name();
            if board.manager.stays(pc, &never) {
                spared = true;
                emit.line(&format!("{name}: {}.", keep::stays()));
                continue;
            }
            let unread = board.unread();
            let before = board.entries.map(|all| all.len());
            if !asked.contains(&board.manager) {
                if unread || before.is_some_and(|n| n > 0) {
                    emit.line(&tr!("{name}: its history wasn't in the question, so it stays.", name));
                }
                continue;
            }
            if before.is_none() && !unread {
                failed = true;
                emit.line(&tr!("{name} doesn't answer any more, so it isn't known whether its history is empty.", name));
                continue;
            }
            let done = before == Some(0) || clear_one(pc, board.manager);
            let before = before.unwrap_or(0);
            let left = entries(pc, board.manager).map(|all| all.len());
            failed |= !done || left.is_none();
            cleared |= done && (before > 0 || unread);
            let Some(left) = left else {
                emit.line(&tr!("{name} doesn't answer any more, so it isn't known whether its history is empty.", name));
                continue;
            };
            emit.line(&match (done, left) {
                (false, _) => tr!("{name} couldn't be cleared.", name),
                (true, 0) if unread => tr!("{name}: its history is empty now.", name),
                (true, 0) if before == 0 => tr!("{name}: it was empty already.", name),
                (true, 0) => trn!("{name}: {n} entry is gone.", "{name}: {n} entries are gone.", before, name),
                // KDE keeps the last one if it is told to never have an empty clipboard, and CopyQ keeps what is pinned
                (true, left) => trn!(
                    "{name}: {n} entry is still there, because it is pinned or set to stay.",
                    "{name}: {n} entries are still there, because they are pinned or set to stay.",
                    left,
                    name
                ),
            });
            if board.manager == Manager::CopyQ {
                emit.line(&tr!("This is about the first tab of {name}. What is in its other tabs stays.", name));
            }
        }
        match (failed, spared, cleared) {
            (true, ..) => ended::FAILED,
            (_, true, true) => ended::PARTLY,
            (_, true, false) => ended::KEPT,
            _ => ended::DONE,
        }
    })
}

pub fn delete(manager: Manager, entry: Entry) -> Job {
    job(move |pc, emit| {
        let why = match keep::guard(pc) {
            Ok(never) => manager.stays(pc, &never).then(|| format!("{}: {}.", manager.name(), keep::stays())),
            Err(e) => Some(e.to_string()),
        };
        if let Some(why) = why {
            emit.line(&why);
            return ended::KEPT;
        }
        let is_there = || entries(pc, manager).map(|all| all.iter().any(|one| one.id == entry.id && one.text == entry.text));
        // some number them by their place, and something can have been copied since
        let why = match is_there() {
            Some(true) => None,
            Some(false) => Some(tr!("The history has changed since you looked, so nothing was deleted. Show it again, and choose the entry there.")),
            None => Some(tr!("{name} doesn't answer, so nothing was deleted.", name = manager.name())),
        };
        if let Some(why) = why {
            emit.line(&why);
            return ended::BLOCKED;
        }
        let code = match manager {
            Manager::GPaste => pc.run_for(LIMIT, ["gpaste-client", "delete", &entry.id]).0,
            // it only looks at the number in front
            Manager::Cliphist => pc.stream_with(&["cliphist", "delete"], emit, Some(&format!("{}\t", entry.id)), &Stopper::default()),
            _ => ended::FAILED,
        };
        let gone = code == 0 && is_there() == Some(false);
        emit.line(&if gone { tr!("The entry is gone.") } else { tr!("The entry couldn't be deleted.") });
        if gone { ended::DONE } else { ended::FAILED }
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::cleanup::made_up::Home;

    fn entry(id: &str, text: &str) -> Entry {
        Entry { id: id.into(), text: text.into() }
    }

    #[test]
    fn what_they_remember() {
        let home = Home::new();
        let bare = home.pc.clone().programs(&[]);
        assert!(!any(&bare) && read(&bare).is_empty());
        std::fs::create_dir_all(home.pc.data_home()).unwrap();
        std::fs::write(home.pc.data_home().join("clipman.json"), r#"["old","new\nline"]"#).unwrap();
        let pc = home
            .pc
            .clone()
            .programs(&[
                ("busctl", 0, r#"{"type":"as","data":[["first\u001b[31m","second"]]}"#),
                ("gpaste-client", 0, "1f-a2: hello: you\n77: b"),
                ("copyq", 1, ""),
                ("cliphist", 0, "12\tone\n11\ttwo"),
                ("clipman", 0, ""),
                ("xfce4-popup-clipman", 0, ""),
            ])
            .with_env("XDG_CURRENT_DESKTOP", "KDE");
        let all: Vec<_> = read(&pc).into_iter().map(|b| (b.manager, b.entries)).collect();
        assert_eq!(all[0].1.as_ref().unwrap()[1], entry("1", "second"));
        assert!(!all[0].1.as_ref().unwrap()[0].text.contains('\u{1b}'));
        assert_eq!(all[1], (Manager::GPaste, Some(vec![entry("1f-a2", "hello: you"), entry("77", "b")])));
        assert_eq!(all[2], (Manager::CopyQ, None));
        assert_eq!(all[3], (Manager::Cliphist, Some(vec![entry("12", "one"), entry("11", "two")])));
        assert_eq!(all[4], (Manager::Clipman, Some(vec![entry("0", "new line"), entry("1", "old")])));
        assert_eq!(all[5], (Manager::Xfce, None));
    }

    #[test]
    fn no_answer_afterwards_is_no_success() {
        let home = Home::new();
        let cleared = Arc::new(Mutex::new(false));
        let pc = home.pc.clone().answers(move |cmd| {
            let mut cleared = cleared.lock().unwrap();
            Some(match cmd {
                ["gpaste-client", "empty"] => {
                    *cleared = true;
                    (0, String::new())
                }
                ["gpaste-client", ..] if *cleared => (1, String::new()),
                ["gpaste-client", ..] => (0, "1f: hello".into()),
                _ => return None,
            })
        });
        let mut out = vec![];
        assert_eq!(clear(vec![Manager::GPaste])(&pc, &mut out).code, ended::FAILED);
        assert_eq!(out, ["GPaste doesn't answer any more, so it isn't known whether its history is empty."]);
    }

    /// A damaged history isn't an empty one.
    #[test]
    fn what_cannot_be_read_is_not_empty() {
        let home = Home::new();
        let healed = Arc::new(Mutex::new(false));
        let now = healed.clone();
        let pc = home.pc.clone().answers(move |cmd| match cmd {
            ["cliphist", "list"] => Some((i32::from(!*now.lock().unwrap()), String::new())),
            ["cliphist", "wipe"] => {
                *now.lock().unwrap() = true;
                Some((0, String::new()))
            }
            ["cliphist"] => Some((0, String::new())),
            _ => None,
        });
        assert_eq!(entries(&pc, Manager::Cliphist), Some(vec![])); // nothing was copied yet
        home.put(".cache/cliphist/db", "x");
        assert_eq!(entries(&pc, Manager::Cliphist), None);
        let mut out = vec![];
        assert_eq!(clear(vec![Manager::Clipman])(&pc, &mut out).code, 0);
        assert_eq!(std::mem::take(&mut out)[0], "cliphist: its history wasn't in the question, so it stays.");
        assert_eq!(entries(&pc, Manager::Cliphist), None, "nothing cleared it");
        assert_eq!(clear(vec![Manager::Cliphist])(&pc, &mut out).code, 0);
        assert_eq!(out, ["cliphist: its history is empty now."]);
        assert_eq!(entries(&pc, Manager::Clipman), Some(vec![]));
        home.put(".local/share/clipman.json", "{");
        assert_eq!(entries(&pc, Manager::Clipman), None);
        let klipper = |answer: &'static str| {
            let pc = home.pc.clone().answers(move |cmd| (cmd[0] == "busctl").then(|| (0, answer.to_string())));
            entries(&pc, Manager::Klipper).map(|all| all.len())
        };
        assert_eq!((klipper(r#"{"type":"as","data":[["a"]]}"#), klipper(r#"{"type":"as","data":[[]]}"#), klipper("{}")), (Some(1), Some(0), None));
    }

    #[test]
    fn what_is_on_the_never_touch_list_stays() {
        let home = Home::new();
        let asked = Arc::new(Mutex::new(vec![]));
        let log = asked.clone();
        let pc = home.pc.clone().answers(move |cmd| {
            log.lock().unwrap().push(cmd.join(" "));
            matches!(cmd, ["cliphist", ..]).then(|| (0, "12\tone".into()))
        });
        let mut out = vec![];
        let gone = |pc: &Pc| {
            let told = asked.lock().unwrap().iter().any(|cmd: &String| cmd.contains("wipe") || cmd.contains("delete"));
            (told, clear(vec![Manager::Cliphist])(pc, &mut vec![]).code, delete(Manager::Cliphist, entry("12", "one"))(pc, &mut out).code)
        };
        let mut gone = gone;
        keep::save(&pc, &[keep::folder(&pc.home.join(".cache/cliphist"))]).unwrap();
        assert_eq!(gone(&pc), (false, ended::KEPT, ended::KEPT));
        let app = keep::Kept { kind: keep::Kind::App, id: "cliphist".into(), ..keep::folder(&pc.home.join("x")) };
        keep::save(&pc, &[app]).unwrap();
        assert_eq!(gone(&pc), (false, ended::KEPT, ended::KEPT));
        // its history can be somewhere else
        let moved = pc.clone().with_env("CLIPHIST_DB_PATH", pc.home.join("private/clip.db").display().to_string());
        keep::save(&pc, &[keep::folder(&pc.home.join("private"))]).unwrap();
        assert_eq!(gone(&moved), (false, ended::KEPT, ended::KEPT));
        std::fs::write(keep::file(&pc), "{").unwrap();
        assert_eq!(gone(&pc), (false, ended::KEPT, ended::KEPT));
        assert!(!asked.lock().unwrap().iter().any(|cmd| cmd.contains("wipe") || cmd.contains("delete")));
        assert!(out[0].starts_with("cliphist: ") && out[3].contains("can't be read"), "{out:?}");
    }

    /// One is protected and the other isn't. That isn't the same as if nothing had happened.
    #[test]
    fn one_of_two_is_cleared() {
        let home = Home::new();
        let file = home.pc.data_home().join("clipman.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "[\"one\"]").unwrap();
        let there = file.clone();
        let pc = home.pc.clone().answers(move |cmd| match cmd {
            ["clipman", "clear", "--all"] => {
                std::fs::write(&there, "[]").unwrap();
                Some((0, String::new()))
            }
            ["clipman", ..] | ["cliphist"] => Some((0, String::new())),
            ["cliphist", "list"] => Some((0, "12\tone".into())),
            _ => None,
        });
        keep::save(&pc, &[keep::folder(&pc.home.join(".cache/cliphist"))]).unwrap();
        let mut said = vec![];
        let both = || vec![Manager::Cliphist, Manager::Clipman];
        assert_eq!(clear(both())(&pc, &mut said).code, ended::PARTLY, "{said:?}");
        assert_eq!(std::fs::read_to_string(file).unwrap(), "[]");
        // the next time there is nothing left to clear
        assert_eq!(clear(both())(&pc, &mut said).code, ended::KEPT, "{said:?}");
    }

    /// Older versions of GPaste number the entries by their place.
    #[test]
    fn only_the_entry_that_was_chosen() {
        let home = Home::new();
        let there = Arc::new(Mutex::new(vec!["new", "one", "two"]));
        let now = there.clone();
        let pc = home.pc.clone().answers(move |cmd| {
            let mut now = now.lock().unwrap();
            match cmd {
                ["gpaste-client", "delete", at] => drop(now.remove(at.parse().unwrap())),
                ["gpaste-client", "history", ..] => {
                    return Some((0, now.iter().enumerate().map(|(n, text)| format!("{n}: {text}\n")).collect()));
                }
                ["gpaste-client"] => {}
                _ => return None,
            }
            Some((0, String::new()))
        });
        let mut out = vec![];
        // it was the first one before something else was copied
        assert_eq!(delete(Manager::GPaste, entry("0", "one"))(&pc, &mut out).code, ended::BLOCKED);
        assert_eq!(*there.lock().unwrap(), ["new", "one", "two"]);
        assert_eq!(delete(Manager::GPaste, entry("1", "one"))(&pc, &mut out).code, ended::DONE, "{out:?}");
        assert_eq!(*there.lock().unwrap(), ["new", "two"]);
        assert!(out[0].contains("changed") && out[1] == "The entry is gone.", "{out:?}");
        // it doesn't say what it has now
        let there = Arc::new(Mutex::new(0));
        let ran = there.clone();
        let pc = home.pc.clone().answers(move |cmd| match cmd {
            ["gpaste-client", "delete", _] => {
                *ran.lock().unwrap() += 1;
                Some((0, String::new()))
            }
            ["gpaste-client", ..] => Some((1, String::new())),
            _ => None,
        });
        let mut out = vec![];
        assert_eq!(delete(Manager::GPaste, entry("1", "one"))(&pc, &mut out).code, ended::BLOCKED);
        assert_eq!((*there.lock().unwrap(), &out[..]), (0, &["GPaste doesn't answer, so nothing was deleted.".to_string()][..]));
    }

    /// cliphist can be told in three ways where its database is.
    #[test]
    fn the_place_of_the_database() {
        let home = Home::new();
        let at = |pc: &Pc| db_of_cliphist(pc);
        assert_eq!(at(&home.pc), home.path(".cache/cliphist/db"));
        home.put(".config/cliphist/config", "# mine\nmax-items 1000\ndb-path   /mnt/my things/db\n");
        assert_eq!(at(&home.pc), Path::new("/mnt/my things/db"));
        home.put("other", "db-path /x\n");
        assert_eq!(at(&home.pc.clone().with_env("CLIPHIST_CONFIG_PATH", home.path("other"))), Path::new("/x"));
        assert_eq!(at(&home.pc.clone().with_env("CLIPHIST_DB_PATH", "/y")), Path::new("/y"));
    }

    #[test]
    fn nothing_of_it_is_said_when_it_is_cleared() {
        let home = Home::new();
        let there = Arc::new(Mutex::new(vec!["12\tmy secret", "11\ttwo"]));
        let now = there.clone();
        let asked = Arc::new(Mutex::new(vec![]));
        let log = asked.clone();
        let pc = home.pc.clone().answers(move |cmd| {
            log.lock().unwrap().push(cmd.join(" "));
            let mut now = now.lock().unwrap();
            match cmd {
                ["cliphist", "wipe"] => now.clear(),
                ["cliphist", "delete"] => drop(now.remove(1)),
                ["cliphist", "list"] => return Some((0, now.join("\n"))),
                ["cliphist"] => {}
                _ => return None,
            }
            Some((0, String::new()))
        });
        let mut out = vec![];
        assert_eq!(delete(Manager::Cliphist, entry("11", "two"))(&pc, &mut out).code, 0);
        assert_eq!(clear(vec![Manager::Cliphist])(&pc, &mut out).code, 0);
        assert_eq!(clear(vec![Manager::Cliphist])(&pc, &mut out).code, 0);
        assert_eq!(out, ["The entry is gone.", "cliphist: 1 entry is gone.", "cliphist: it was empty already."]);
        assert!(!asked.lock().unwrap().iter().any(|cmd| cmd.contains("secret") || cmd.contains("two")));
    }
}
