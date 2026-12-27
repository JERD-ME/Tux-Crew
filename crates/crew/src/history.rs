// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Every past run: when, what it did and how much space it freed. Kept on this PC, readable only by the user.
//!
//! One line of JSON for each run.

use std::collections::HashSet;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use regex::{Captures, Regex};
use serde_json::{Value, json};

use crate::live::{Process, Summary};
use crate::names;
use crate::pc::Pc;
use crate::step::Mark;
use crate::tr;

/// Runs. The oldest go.
const MOST: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Fixes,
    Privacy,
    Repair,
    Profile,
    Uninstall,
    Scheduled,
    Tool,
}

impl Kind {
    pub const ALL: [Kind; 7] = [Kind::Fixes, Kind::Privacy, Kind::Repair, Kind::Profile, Kind::Uninstall, Kind::Scheduled, Kind::Tool];

    /// As it stands in the file and in `Fix::record`.
    pub fn word(self) -> &'static str {
        match self {
            Kind::Fixes => "fixes",
            Kind::Privacy => "privacy",
            Kind::Repair => "repair",
            Kind::Profile => "profile",
            Kind::Uninstall => "uninstall",
            Kind::Scheduled => "scheduled",
            Kind::Tool => "tool",
        }
    }

    pub fn of(word: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.word() == word)
    }

    pub fn title(self) -> String {
        match self {
            Kind::Fixes => tr!("Fixes"),
            Kind::Privacy => tr!("Privacy"),
            Kind::Repair => tr!("Repair"),
            Kind::Profile => tr!("Profile"),
            Kind::Uninstall => tr!("Uninstall"),
            Kind::Scheduled => tr!("Scheduled run"),
            Kind::Tool => tr!("Tool"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    /// When, in seconds since 1970.
    pub at: i64,
    pub kind: Kind,
    pub headline: String,
    pub text: String,
    /// The file with everything that was said.
    pub log: String,
    /// What needs the user.
    pub attention: Vec<String>,
    /// None: nobody measured it.
    pub freed: Option<u64>,
    /// So many steps failed.
    pub failed: u64,
    /// Of the profile that ran. "" for all others.
    pub name: String,
}

impl Run {
    pub fn new(pc: &Pc, kind: Kind, headline: impl Into<String>, text: impl Into<String>, log: impl Into<String>) -> Run {
        let (headline, text, log) = (headline.into(), text.into(), log.into());
        Run { at: pc.now() as i64, kind, headline, text, log, attention: vec![], freed: None, failed: 0, name: String::new() }
    }

    /// None: this isn't one that the app has written.
    fn read(line: &Value) -> Option<Run> {
        let word = |key: &str| line.get(key)?.as_str().map(String::from);
        Some(Run {
            at: line.get("at")?.as_i64()?,
            kind: Kind::of(line.get("kind")?.as_str()?)?,
            headline: word("headline")?,
            text: word("text")?,
            log: word("log")?,
            attention: line.get("attention")?.as_array()?.iter().map(|a| a.as_str().map(String::from)).collect::<Option<_>>()?,
            freed: match line.get("freed") {
                None | Some(Value::Null) => None,
                Some(bytes) => Some(bytes.as_u64()?),
            },
            failed: line.get("failed").map_or(Some(0), Value::as_u64)?,
            name: word("name").unwrap_or_default(),
        })
    }

    fn line(&self) -> String {
        let Run { at, kind, headline, text, log, attention, freed, failed, name } = self;
        let mut line = json!({"at": at, "kind": kind.word(), "headline": headline, "text": text, "log": log, "attention": attention,
                              "freed": freed, "failed": failed});
        if !name.is_empty() {
            line["name"] = json!(name);
        }
        format!("{line}\n")
    }
}

/// Reads JSON in which a byte of a file name that isn't text stands as half a letter, as some programs write it. That is an error by the rules and
/// would cost the whole file.
pub(crate) fn read_json(bytes: &[u8]) -> Option<Value> {
    static HALF: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\\(?:u[dD][89abAB][[:xdigit:]]{2}\\u[dD][c-fC-F][[:xdigit:]]{2}|u[dD][89a-fA-F][[:xdigit:]]{2}|.)")
            .expect("a pattern that is tested")
    });
    let text = std::str::from_utf8(bytes).ok()?;
    serde_json::from_str(text).ok().or_else(|| {
        let whole = HALF.replace_all(text, |m: &Captures| if m[0].len() == 6 { "\\ufffd".to_string() } else { m[0].to_string() });
        serde_json::from_str(&whole).ok()
    })
}

fn file(pc: &Pc) -> PathBuf {
    names::data(pc).join("history.jsonl")
}

/// What was written down, the oldest first.
fn own(pc: &Pc) -> Vec<Run> {
    let text = fs::read(file(pc)).unwrap_or_default();
    // a line can be cut off by a full disk or a power failure
    text.split(|b| *b == b'\n').filter(|line| !line.is_empty()).filter_map(|line| Run::read(&read_json(line)?)).collect()
}

/// Newest first.
pub fn runs(pc: &Pc) -> Vec<Run> {
    let mut known = HashSet::new();
    let mut found = own(pc);
    found.reverse();
    found.retain(|run| run.kind != Kind::Scheduled || known.insert(run.at)); // two windows can have taken it over at the same moment
    found.sort_by_key(|run| std::cmp::Reverse(run.at));
    found
}

/// Adds runs. A disk that is too full for one more line is no reason to stop anything.
pub fn add(pc: &Pc, new: &[Run]) {
    let _ = write_down(pc, new, MOST);
}

fn write_down(pc: &Pc, new: &[Run], most: usize) -> io::Result<()> {
    if new.is_empty() {
        return Ok(());
    }
    let path = file(pc);
    if let Some(folder) = path.parent() {
        DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
    }
    let mut file = OpenOptions::new().read(true).write(true).create(true).truncate(false).mode(0o600).open(path)?;
    file.lock()?; // a scheduled run can write at the same moment
    let mut text = String::new();
    if file.seek(SeekFrom::End(0))? > 0 {
        let mut last = [0];
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut last)?;
        if last != *b"\n" {
            text.push('\n');
        }
    }
    text.extend(new.iter().map(Run::line));
    file.seek(SeekFrom::End(0))?;
    file.write_all(text.as_bytes())?;
    file.rewind()?;
    let mut all = vec![];
    file.read_to_end(&mut all)?;
    let lines: Vec<&[u8]> = all.split_inclusive(|b| *b == b'\n').collect();
    if lines.len() > most + 200 {
        let rest = lines[lines.len() - most..].concat();
        file.rewind()?;
        file.write_all(&rest)?;
        file.set_len(rest.len() as u64)?;
    }
    Ok(())
}

/// The run that this summary is about. name: of the profile that ran, or "".
pub fn of(pc: &Pc, kind: Kind, summary: &Summary, log: &str, name: &str) -> Run {
    let title = if name.is_empty() { String::new() } else { format!("{name}: ") };
    Run {
        attention: summary.attention.clone(),
        freed: summary.freed,
        failed: summary.count(Mark::Fail) as u64,
        name: name.into(),
        ..Run::new(pc, kind, title + &summary.headline(), summary.short(), log)
    }
}

/// Writes down one run, whoever comes first: its end, an error, or the window that closes.
#[derive(Debug, Default)]
pub struct Once(Mutex<bool>);

impl Once {
    /// Whoever comes second waits until it is written.
    pub fn write(&self, pc: &Pc, run: Run) {
        let mut done = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !std::mem::replace(&mut *done, true) {
            add(pc, &[run]);
        }
    }
}

// ---------- scheduled runs --------------------------------------------------------

/// Where scheduled runs leave their results, each in a file of its own with the time as its name.
pub fn results(pc: &Pc) -> PathBuf {
    names::data(pc).join("runs")
}

/// When this process was started. With its number it means one process for ever. "": there is none.
pub fn born(pc: &Pc, pid: i32) -> String {
    let text = fs::read(pc.path(format!("/proc/{pid}/stat"))).unwrap_or_default();
    Process::of(pid, &text).map(|p| p.started.to_string()).unwrap_or_default()
}

/// Is this only what a run wrote down in between, and it still works? result: what is in one of the files.
pub fn interim(pc: &Pc, result: &Value) -> bool {
    let who = &result["interim"];
    let (Some(pid), Some(wanted)) = (who["pid"].as_i64().and_then(|n| i32::try_from(n).ok()), who["born"].as_str()) else { return false };
    !wanted.is_empty() && born(pc, pid) == wanted
}

/// One of these results as a run. None: the app hasn't written it.
pub(crate) fn scheduled(pc: &Pc, result: &Value) -> Option<Run> {
    let word = |key: &str| result[key].as_str().map(String::from);
    Some(Run {
        at: result["at"].as_i64()?,
        attention: result["attention"].as_array()?.iter().filter_map(|a| a.as_str().map(String::from)).collect(),
        freed: result["freed"].as_u64(),
        failed: result["failed"].as_u64().unwrap_or(0),
        ..Run::new(pc, Kind::Scheduled, word("headline")?, word("text")?, word("log")?)
    })
}

/// Brings in scheduled runs that aren't here yet. Their own list only holds the newest ones. past: what is in their files, newest first.
pub fn take_over(pc: &Pc, past: &[Value]) {
    let known: HashSet<i64> = own(pc).iter().filter(|run| run.kind == Kind::Scheduled).map(|run| run.at).collect();
    let finished = past.iter().rev().filter(|result| !interim(pc, result));
    let new: Vec<Run> = finished.filter_map(|result| scheduled(pc, result)).filter(|run| !known.contains(&run.at)).collect();
    add(pc, &new);
}

/// Forgets everything, also what scheduled runs have left: it would come back otherwise.
pub fn clear(pc: &Pc) -> io::Result<()> {
    let is_result =
        |p: &PathBuf| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(|c: char| c.is_ascii_digit()) && n.ends_with(".json"));
    for path in crate::pc::in_folder(&results(pc)).into_iter().filter(is_result).chain([file(pc)]) {
        match fs::remove_file(path) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

/// The space that these have freed together.
pub fn total(found: &[Run]) -> u64 {
    found.iter().filter_map(|run| run.freed).fold(0, u64::saturating_add)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;
    use crate::live::{State, Step};
    use crate::report::Report;

    fn made() -> (tempfile::TempDir, Pc) {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        (folder, pc)
    }

    fn run(at: i64) -> Run {
        let (headline, text, log) = (format!("run {at}"), "text".into(), "/log".into());
        Run { at, kind: Kind::Fixes, headline, text, log, attention: vec![], freed: Some(0), failed: 0, name: String::new() }
    }

    fn scheduled(at: i64) -> Value {
        json!({"at": at, "manual": false, "headline": "3 done", "attention": [], "text": "text", "log": "/log"})
    }

    fn with(mut value: Value, key: &str, new: Value) -> Value {
        value[key] = new;
        value
    }

    fn times(pc: &Pc) -> Vec<i64> {
        runs(pc).iter().map(|r| r.at).collect()
    }

    fn put(pc: &Pc, text: impl AsRef<[u8]>) {
        fs::create_dir_all(file(pc).parent().unwrap()).unwrap();
        fs::write(file(pc), text).unwrap();
    }

    #[test]
    fn newest_first_and_the_total() {
        let (_folder, pc) = made();
        add(&pc, &[Run { freed: Some(5), ..run(10) }]);
        add(&pc, &[Run { freed: None, ..run(30) }, Run { freed: Some(7), ..run(20) }]);
        assert_eq!((times(&pc), total(&runs(&pc))), (vec![30, 20, 10], 12));
    }

    #[test]
    fn only_the_user_can_read_it() {
        let (_folder, pc) = made();
        add(&pc, &[run(1)]);
        let mode = |p: PathBuf| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(file(&pc)), mode(names::data(&pc))), (0o600, 0o700));
    }

    /// The names in a line and their order have to stay, or the runs on people's PCs can't be read any more.
    #[test]
    fn the_form_of_a_line() {
        let (_folder, pc) = made();
        let given = concat!(
            r#"{"at": 1790000000, "kind": "profile", "headline": "Weekend: 2 done in 3 seconds.", "text": "Caf\u00e9\nx", "log": "/a/b", "#,
            r#""attention": ["Restart the PC."], "freed": 99, "failed": 1, "name": "Weekend"}"#
        );
        put(&pc, format!("{given}\n"));
        let mut found = own(&pc);
        assert_eq!((found[0].text.as_str(), found[0].name.as_str(), found[0].freed), ("Café\nx", "Weekend", Some(99)));
        assert_eq!(serde_json::from_str::<Value>(&found[0].line()).unwrap(), serde_json::from_str::<Value>(given).unwrap());
        (found[0].name, found[0].freed) = (String::new(), None);
        let line = found[0].line();
        assert!(line.starts_with(r#"{"at":1790000000,"kind":"profile","headline""#) && line.ends_with("\"freed\":null,\"failed\":1}\n"), "{line}");
    }

    /// Some programs write a byte that isn't text as half a letter.
    #[test]
    fn half_a_letter_costs_nothing() {
        let (_folder, pc) = made();
        let line = |headline: &str| format!(r#"{{"at":1,"kind":"tool","headline":"{headline}","text":"","log":"","attention":[]}}"#);
        for (written, read) in [(r"a\udcffb", "a\u{fffd}b"), (r"\ud83d\ude00 \uDC80", "😀 \u{fffd}"), (r"\\udcff \ud83d", r"\udcff �")] {
            put(&pc, line(written));
            assert_eq!(own(&pc)[0].headline, read);
        }
        assert_eq!(read_json(br#"{"a": "\udcff""#), None);
    }

    #[test]
    fn a_line_cut_off_by_a_power_failure_costs_only_itself() {
        let (_folder, pc) = made();
        add(&pc, &[run(1), run(2)]);
        let text = fs::read(file(&pc)).unwrap();
        fs::write(file(&pc), &text[..text.len() - 20]).unwrap();
        add(&pc, &[run(3)]);
        assert_eq!(times(&pc), [3, 1]);
    }

    #[test]
    fn strange_lines_are_left_out() {
        let (_folder, pc) = made();
        let good = serde_json::from_str::<Value>(&run(5).line()).unwrap();
        let mut lines = vec![json!([]), json!(7), json!(null), json!({})];
        for (key, value) in [
            ("at", json!("5")),
            ("at", json!(true)),
            ("at", json!(5.5)),
            ("kind", json!("x")),
            ("freed", json!(-1)),
            ("freed", json!("1")),
            ("attention", json!([1])),
            ("log", json!(null)),
        ] {
            lines.push(with(good.clone(), key, value));
        }
        lines.push(good);
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        put(&pc, [text.as_bytes(), b"\xff\xfe\n"].concat());
        assert_eq!(runs(&pc), [run(5)]);
    }

    /// What it writes down in between is replaced when it is done.
    #[test]
    fn a_run_that_is_still_at_work_is_not_taken_over() {
        let (_folder, pc) = made();
        pc.put("/proc/77/stat", format!("77 (a b) S 1 77 77 0 -1 {}4321 9 9", "0 ".repeat(13)));
        assert_eq!((born(&pc, 77).as_str(), born(&pc, 78).as_str()), ("4321", ""));
        let half = |born: &str| with(scheduled(2), "interim", json!({"pid": 77, "born": born}));
        take_over(&pc, &[scheduled(1), half("4321")]);
        assert_eq!(times(&pc), [1]);
        take_over(&pc, &[scheduled(1), half("5")]); // that one was cut off
        assert_eq!(times(&pc), [2, 1]);
        for nobody in [json!({"pid": 78, "born": ""}), json!({"pid": 78}), json!({"born": "4321"}), json!(null)] {
            assert!(!interim(&pc, &with(scheduled(2), "interim", nobody)));
        }
    }

    #[test]
    fn the_oldest_go() {
        let (_folder, pc) = made();
        write_down(&pc, &(1..215).map(run).collect::<Vec<_>>(), 10).unwrap();
        assert_eq!(times(&pc), (205..215).rev().collect::<Vec<_>>());
    }

    #[test]
    fn many_writers_at_once() {
        let (_folder, pc) = made();
        std::thread::scope(|scope| {
            for n in 1..9 {
                let pc = &pc;
                scope.spawn(move || (0..20).for_each(|i| add(pc, &[run(n * 100 + i)])));
            }
        });
        assert_eq!(runs(&pc).len(), 160);
    }

    #[test]
    fn a_full_disk_stops_nothing() {
        let (_folder, pc) = made();
        fs::create_dir_all(names::data(&pc)).unwrap();
        symlink("/dev/full", file(&pc)).unwrap();
        assert!(write_down(&pc, &[run(1)], MOST).is_err());
        add(&pc, &[run(1)]);
    }

    #[test]
    fn scheduled_runs_come_in_once() {
        let (_folder, pc) = made();
        let past =
            [with(with(scheduled(9), "freed", json!(4)), "failed", json!(1)), with(scheduled(8), "attention", json!(["a", 5])), json!({"at": 7})];
        take_over(&pc, &past);
        take_over(&pc, &past);
        let found = runs(&pc);
        assert_eq!((found[0].at, found[0].kind, found[0].freed, found[0].failed), (9, Kind::Scheduled, Some(4), 1));
        assert_eq!((found[1].at, found[1].freed, found[1].failed, found[1].attention.as_slice()), (8, None, 0, &["a".to_string()][..]));
        assert_eq!(own(&pc).len(), 2);
    }

    #[test]
    fn clearing_empties_the_scheduled_runs_too() {
        let (_folder, pc) = made();
        clear(&pc).unwrap(); // nothing there yet
        fs::create_dir_all(results(&pc)).unwrap();
        fs::write(results(&pc).join("5.json"), scheduled(5).to_string()).unwrap();
        fs::write(results(&pc).join("other"), "").unwrap();
        take_over(&pc, &[scheduled(5)]);
        assert_eq!(times(&pc), [5]);
        clear(&pc).unwrap();
        assert_eq!((times(&pc).len(), crate::pc::in_folder(&results(&pc))), (0, vec![results(&pc).join("other")]));
    }

    #[test]
    fn two_runs_in_one_second() {
        let (_folder, pc) = made();
        let of = |kind| Run { kind, ..run(7) };
        add(&pc, &[of(Kind::Repair), of(Kind::Repair), of(Kind::Scheduled), of(Kind::Scheduled)]);
        let count = |kind| runs(&pc).iter().filter(|r| r.kind == kind).count();
        assert_eq!((count(Kind::Repair), count(Kind::Scheduled)), (2, 1));
    }

    #[test]
    fn written_down_once() {
        let (_folder, pc) = made();
        let once = Once::default();
        std::thread::scope(|scope| {
            for n in 1..9 {
                let (once, pc) = (&once, &pc);
                scope.spawn(move || once.write(pc, run(n)));
            }
        });
        assert_eq!(runs(&pc).len(), 1);
    }

    #[test]
    fn a_run_without_all_parts() {
        let (_folder, pc) = made();
        put(&pc, r#"{"at": 3, "kind": "fixes", "headline": "", "text": "", "log": "", "attention": []}"#);
        assert_eq!((runs(&pc)[0].freed, runs(&pc)[0].failed), (None, 0));
    }

    #[test]
    fn what_a_run_tells() {
        let (_folder, pc) = made();
        let steps = vec![Step::new("Empty the Trash", Mark::Ok, "Done", 0.0), Step::new("Other", Mark::Fail, "Failed", 0.0)];
        let summary = Summary { steps, attention: vec!["Restart the PC.".into()], freed: Some(99), ..Summary::default() };
        let pc = pc.at(1_790_000_000.7);
        let run = of(&pc, Kind::Fixes, &summary, "/log", "");
        assert_eq!((run.at, run.freed, run.failed, run.attention.as_slice()), (1_790_000_000, Some(99), 1, &["Restart the PC.".to_string()][..]));
        assert!(run.text.contains("Empty the Trash") && run.headline == summary.headline());
        let named = of(&pc, Kind::Profile, &summary, "/log", "Weekend");
        assert_eq!((named.name.as_str(), named.headline), ("Weekend", format!("Weekend: {}", summary.headline())));
        add(&pc, std::slice::from_ref(&run));
        assert_eq!(runs(&pc), [run]);
    }

    #[test]
    fn the_freed_space() {
        let (_folder, pc) = made();
        let state = |disks: &[(&str, i64)]| State { disks: disks.iter().map(|(m, n)| (m.to_string(), *n)).collect(), ..State::default() };
        let mut summary = Summary::default();
        let (before, after) = (state(&[("/", 100), ("/home", 50)]), state(&[("/", 90), ("/home", 80), ("/new", 7)]));
        summary.compare(&pc, &before, &after, &Report::new("System", Mark::Ok, ""));
        assert_eq!(summary.freed, Some(30));
    }

    #[test]
    fn every_kind_has_a_word_and_a_title() {
        for kind in Kind::ALL {
            assert_eq!(Kind::of(kind.word()), Some(kind));
            assert!(!kind.title().is_empty());
        }
        // what a step can ask to be written down as
        let record = crate::step::Fix::admin("x", "", "").record;
        assert_eq!((Kind::of(&record), Kind::of("")), (Some(Kind::Repair), None));
    }
}
