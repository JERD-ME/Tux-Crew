// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What AIDE says about the files of the system: which ones are new, gone or not the same any more. Only root can read that, so it comes from the admin
//! helper. Here it is compared with the updates that ran since then, because after each of them, many files are different for a good reason.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub use crew_base::aide::{ACCEPT, CHECK, LOOK, REMEMBER, SETTINGS};

use crate::accounts::sections;
use crate::pc::Pc;
use crate::system::Pm;
use crate::text::date;
use crate::{apps, tr};

/// Asking whom a file belongs to takes time.
const MOST_ASKED: usize = 5000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum What {
    Changed,
    New,
    Gone,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub path: String,
    pub what: What,
    /// What is different, in the words of AIDE.
    pub details: Vec<String>,
    pub why: Why,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Why {
    /// No update explains it.
    #[default]
    Nothing,
    /// There were updates, and nobody can say whether one of them did it.
    Unclear,
    /// It belongs to this package, which was installed or updated between the two moments.
    Update(String),
}

/// The last check.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Last {
    /// As the admin helper wants it back, to accept what was found.
    pub number: String,
    pub at: f64,
    /// What it found can still be accepted.
    pub fits: bool,
    pub entries: Vec<Entry>,
    /// There was more than anybody wants to read.
    pub cut: bool,
    /// It found something, and its report doesn't say what in a way that can be read here.
    pub unread: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Settings {
    #[default]
    Fine,
    Missing,
    /// What AIDE knows is kept where this app can't use it.
    Elsewhere,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Look {
    pub settings: Settings,
    /// When it remembered the files.
    pub known: Option<f64>,
    pub last: Option<Last>,
}

impl Look {
    /// The entries of the last check that no update explains.
    pub fn unexplained(&self) -> usize {
        self.count(&Why::Nothing)
    }

    pub fn unclear(&self) -> usize {
        self.count(&Why::Unclear)
    }

    fn count(&self, why: &Why) -> usize {
        self.last.iter().flat_map(|last| &last.entries).filter(|entry| entry.why == *why).count()
    }
}

pub fn any(pc: &Pc) -> bool {
    pc.have("aide")
}

pub fn read<S: AsRef<str>>(lines: &[S]) -> Look {
    let mut look = Look::default();
    for (name, body) in sections(lines) {
        let mut words = name.split_whitespace();
        match words.next().unwrap_or_default() {
            "no-settings" => look.settings = Settings::Missing,
            "elsewhere" => look.settings = Settings::Elsewhere,
            "known" => look.known = words.next().and_then(|at| at.parse().ok()),
            "report" => {
                let number = words.next().unwrap_or_default().to_string();
                let at = number.parse().unwrap_or(0.0);
                let same = words.next() == Some("0");
                let entries = entries(&body);
                let unread = !same && (entries.is_empty() || entries.len() < said_to_be(&body));
                look.last = Some(Last { at, number, fits: words.next() == Some("can"), entries, cut: false, unread });
            }
            "cut" => look.last.iter_mut().for_each(|last| (last.cut, last.unread) = (true, last.entries.is_empty())),
            _ => {}
        }
    }
    look
}

/// So many entries has the report by its own count.
fn said_to_be(lines: &[&str]) -> usize {
    let count = |line: &&str| {
        let (name, number) = line.split_once(':')?;
        ["Added entries", "Removed entries", "Changed entries"].contains(&name.trim()).then(|| number.trim().parse::<usize>().ok())?
    };
    lines.iter().take(100).filter_map(count).sum()
}

/// Its report has a list for each kind, and then what is different about each of the changed ones.
fn entries(lines: &[&str]) -> Vec<Entry> {
    let mut all: Vec<Entry> = vec![];
    let (mut what, mut at) = (None, None);
    let mut detailed = false;
    let is_rule = |line: &str| line.len() > 20 && line.bytes().all(|b| b == b'-');
    for (n, line) in lines.iter().enumerate() {
        if n > 0 && n + 1 < lines.len() && is_rule(lines[n - 1]) && is_rule(lines[n + 1]) {
            (what, detailed) = match line.trim_end_matches(':') {
                "Added entries" => (Some(What::New), false),
                "Removed entries" => (Some(What::Gone), false),
                "Changed entries" => (Some(What::Changed), false),
                "Detailed information about changes" => (None, true),
                _ => (None, false),
            };
        } else if let Some(what) = what {
            // "f > ... mc..H.. : /etc/hosts"
            if let Some(path) = line.split_once(": /").map(|(_, path)| format!("/{path}")) {
                all.push(Entry { path, what, details: vec![], why: Why::Nothing });
            }
        } else if detailed {
            if let Some((_, path)) = line.split_once(": /").filter(|_| !line.starts_with(' ')) {
                at = all.iter().position(|entry| entry.path.strip_prefix('/') == Some(path));
            } else if let Some(entry) = at.and_then(|at: usize| all.get_mut(at)).filter(|_| line.starts_with(' ')) {
                entry.details.push(line.trim().into());
            }
        }
    }
    all.iter_mut().for_each(|entry| entry.details = readable(&entry.details));
    all
}

/// Whoever reads this wants to know that the contents are different, and not what the sums of both are.
fn readable(lines: &[String]) -> Vec<String> {
    let (mut all, mut sums) = (vec![], false);
    for line in lines {
        // a long value goes on in the next line, without a name
        let Some((name, value)) = line.split_once(':').map(|(name, value)| (name.trim(), value.trim())).filter(|(name, _)| !name.is_empty()) else {
            continue;
        };
        if ["SHA", "MD5", "RMD", "TIGER", "CRC", "HAVAL", "WHIRLPOOL", "GOST", "STRIBOG"].iter().any(|sum| name.starts_with(sum)) {
            sums = true;
        } else if !["Bcount", "Inode", "Ctime"].contains(&name) {
            let (old, new) = value.split_once(" | ").unwrap_or((value, ""));
            all.push(format!("{name}: {} → {}", old.trim(), new.trim()));
        }
    }
    if sums {
        all.insert(0, tr!("The contents are different."));
    }
    all
}

/// Programs start from there, and hardly any package makes one on the spot.
const PROGRAMS: [&str; 8] = ["/bin/", "/sbin/", "/usr/bin/", "/usr/sbin/", "/usr/local/", "/etc/cron", "/etc/systemd/", "/usr/lib/systemd/"];

/// Finds out which changes came with updates that ran between the moment when AIDE remembered the files and its check. A later one explains nothing.
pub fn explain(pc: &Pc, pm: Pm, look: &mut Look) {
    let (Some(known), Some(last)) = (look.known, &mut look.last) else { return };
    let (since, until) = (date(known, "%Y-%m-%d %H:%M"), date(last.at, "%Y-%m-%d %H:%M"));
    let history = crew_base::updates::read(pc, pm);
    // where the history begins later, there can have been updates that nobody remembers
    let whole = history.as_ref().is_some_and(|all| all.last().is_some_and(|oldest| oldest.at <= since));
    let between = history.into_iter().flatten().filter(|update| (&since..=&until).contains(&&update.at));
    let names: HashSet<String> = between.flat_map(|update| update.changed.into_iter().map(|c| c.name).chain(update.added)).collect();
    if names.is_empty() {
        let why = if whole { Why::Nothing } else { Why::Unclear };
        last.entries.iter_mut().for_each(|entry| entry.why = why.clone());
        return;
    }
    // what is gone belongs to nobody any more
    let files: Vec<PathBuf> = last.entries.iter().filter(|e| e.what != What::Gone).take(MOST_ASKED).map(|e| PathBuf::from(&e.path)).collect();
    let owners = apps::packages_of(pc, &files, pm);
    for entry in &mut last.entries {
        entry.why = match owners.get(Path::new(&entry.path)) {
            Some(name) if names.contains(name) => Why::Update(name.clone()),
            Some(_) if whole => Why::Nothing,
            None if whole && entry.what == What::New && PROGRAMS.iter().any(|folder| entry.path.starts_with(folder)) => Why::Nothing,
            // packages also make files that belong to none of them, such as lists of all fonts or programs
            _ => Why::Unclear,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAID: &str = "@@ known 1798700000
@@ report 1798760000 7 can
Start timestamp: 2026-12-31 21:00:00 +0000 (AIDE 0.19.2)
AIDE found differences between database and filesystem!!

Summary:
  Total number of entries:\t120
  Added entries:\t\t1
  Removed entries:\t\t1
  Changed entries:\t\t2

---------------------------------------------------
Added entries:
---------------------------------------------------

f+++++++++++++++++: /etc/new: file

---------------------------------------------------
Removed entries:
---------------------------------------------------

f-----------------: /etc/gone

---------------------------------------------------
Changed entries:
---------------------------------------------------

f > ... mc..H..  .: /usr/bin/paint
l   ... .c.. ..  .: /etc/link

---------------------------------------------------
Detailed information about changes:
---------------------------------------------------

File: /usr/bin/paint
 Size      : 2                                | 4
 Mtime     : 2026-12-30 01:00:00 +0000        | 2026-12-31 01:00:00 +0000
 SHA256    : cLbEYcaDVbDDrBSF3YmAQk/yIvjHJTYf | qwer
             tCHBKIDK3AM=                     | asdf=

Link: /etc/link
 Linkname  : own                              | cat


---------------------------------------------------
The attributes of the (uncompressed) database(s):
---------------------------------------------------

/var/lib/aide/aide.db.gz
 SHA256    : abc
";

    #[test]
    fn a_report() {
        let look = read(&SAID.lines().collect::<Vec<_>>());
        let last = look.last.clone().unwrap();
        assert_eq!((look.settings, look.known, last.at, last.fits, last.cut), (Settings::Fine, Some(1798700000.0), 1798760000.0, true, false));
        assert!(!last.unread);
        let seen: Vec<_> = last.entries.iter().map(|e| (e.what, e.path.as_str())).collect();
        let want = [(What::New, "/etc/new: file"), (What::Gone, "/etc/gone"), (What::Changed, "/usr/bin/paint"), (What::Changed, "/etc/link")];
        assert_eq!(seen, want);
        assert_eq!(
            last.entries[2].details,
            ["The contents are different.", "Size: 2 → 4", "Mtime: 2026-12-30 01:00:00 +0000 → 2026-12-31 01:00:00 +0000"]
        );
        assert_eq!(last.entries[3].details, ["Linkname: own → cat"]);
        assert_eq!(look.unexplained(), 4);
    }

    /// Whoever sets up AIDE can choose another look for its report, and a disk can be full.
    #[test]
    fn a_report_that_does_not_say_it_all() {
        let unread = |text: &str| read(&text.lines().collect::<Vec<_>>()).last.unwrap().unread;
        assert!(unread(&SAID.replace("Changed entries:\n-", "Changed files:\n-")), "two of four aren't there");
        assert!(unread("@@ report 9 4 can\n{ \"outline\": 1 }") && unread("@@ report 9 4 can\n@@ unreadable"));
        assert!(!unread("@@ report 9 0 can\nAIDE found NO differences"));
        assert!(!unread(&(SAID.replace("Changed entries:\n-", "Changed files:\n-") + "@@ cut")), "that is said in another way");
    }

    #[test]
    fn nothing_to_compare_with() {
        assert_eq!(read(&["@@ no-settings"]).settings, Settings::Missing);
        assert_eq!(read(&["@@ elsewhere"]).settings, Settings::Elsewhere);
        let old = read(&["@@ known 5", "@@ report 9 1 old", "x", "@@ cut"]);
        assert_eq!(old.last, Some(Last { number: "9".into(), at: 9.0, fits: false, entries: vec![], cut: true, unread: true }));
        assert_eq!(read::<&str>(&[]), Look::default());
    }

    #[test]
    fn what_came_with_an_update() {
        let top = tempfile::TempDir::new().unwrap();
        let pc = Pc::pretend(top.path());
        let day = |at: f64| date(at, "%Y-%m-%d  %H:%M:%S");
        let entry =
            |at: f64, name: &str| format!("Start-Date: {0}\nCommandline: apt upgrade\nUpgrade: {name}:amd64 (1, 2)\nEnd-Date: {0}\n\n", day(at));
        let log = |more: &str| pc.put("/var/log/apt/history.log", entry(1798600000.0, "old") + &entry(1798750000.0, "paint") + more);
        log("");
        let answers = pc.clone().answers(|cmd| (cmd[0] == "dpkg-query").then(|| (1, "paint: /usr/bin/paint\nold: /etc/link\n".into())));
        let mut look = read(&SAID.lines().collect::<Vec<_>>());
        explain(&answers, Pm::Apt, &mut look);
        let why = |look: &Look| look.last.as_ref().unwrap().entries.iter().map(|e| e.why.clone()).collect::<Vec<_>>();
        let paint = Why::Update("paint".into());
        assert_eq!(why(&look), [Why::Unclear, Why::Unclear, paint.clone(), Why::Nothing]);
        assert_eq!((look.unexplained(), look.unclear()), (1, 2));
        // what is updated after the check doesn't explain what that has found
        log(&entry(1798770000.0, "old"));
        explain(&answers, Pm::Apt, &mut look);
        assert_eq!(why(&look), [Why::Unclear, Why::Unclear, paint.clone(), Why::Nothing]);
        // a program that nobody brought
        look.last.as_mut().unwrap().entries[0].path = "/usr/bin/new".into();
        explain(&answers, Pm::Apt, &mut look);
        assert_eq!(why(&look)[0], Why::Nothing);
        // no update since then, and the history goes back far enough to say so
        pc.put("/var/log/apt/history.log", entry(1798600000.0, "old"));
        explain(&answers, Pm::Apt, &mut look);
        assert_eq!((look.unexplained(), look.unclear()), (4, 0));
        // it begins after AIDE remembered the files, or there is none
        pc.put("/var/log/apt/history.log", entry(1798750000.0, "paint"));
        explain(&answers, Pm::Apt, &mut look);
        assert_eq!(why(&look), [Why::Unclear, Why::Unclear, paint, Why::Unclear]);
        for text in ["", "x"] {
            pc.put("/var/log/apt/history.log", text);
            explain(&answers, Pm::Apt, &mut look);
            assert_eq!((look.unexplained(), look.unclear()), (0, 4));
        }
        explain(&answers, Pm::None, &mut look);
        assert_eq!(look.unclear(), 4);
    }
}
