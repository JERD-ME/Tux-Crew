// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the system has written down, with journalctl. Only reads, and never asks for command lines, which can hold passwords.

use std::fs::File;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::cleanup::DAY;
use crate::odd;
use crate::pc::Pc;
use crate::step::Fix;
use crate::text::{self, is_printable, printable, without_colours};
use crate::tr;

/// Lines of one reading, the newest.
pub const MOST: usize = 5000;
/// Starts of the PC to choose from.
const STARTS: usize = 15;
/// Letters of a name.
const LONGEST: usize = 200;
const FIELDS: &str = "MESSAGE,PRIORITY,SYSLOG_IDENTIFIER,_COMM,_SYSTEMD_UNIT,_SYSTEMD_USER_UNIT,_PID,_UID,_TRANSPORT";

/// How serious a message is: 0 is the worst. A choice of one of these also has all that is worse.
pub const ERRORS: u8 = 3;
pub const WARNINGS: u8 = 4;
pub const MESSAGE: u8 = 6;
pub const EVERYTHING: u8 = 7;

pub fn level_name(level: u8) -> String {
    match level {
        0 => tr!("The system is unusable"),
        1 => tr!("Alarm"),
        2 => tr!("Critical"),
        3 => tr!("Error"),
        4 => tr!("Warning"),
        5 => tr!("Notice"),
        6 => tr!("Message"),
        _ => tr!("Detail"),
    }
}

/// How much of the log can go: until when, or how much of it stays. The words, and what the admin helper calls it.
pub fn parts() -> Vec<(String, &'static str)> {
    vec![
        (tr!("What is older than 4 weeks"), "4-weeks"),
        (tr!("What is older than a week"), "1-week"),
        (tr!("What is older than a day"), "1-day"),
        (tr!("The oldest, until 500 MB are left"), "500-mb"),
        (tr!("The oldest, until 100 MB are left"), "100-mb"),
        (tr!("Everything"), "all"),
    ]
}

/// Can the old text logs go with it? Not where the choice is a size.
pub fn has_days(part: &str) -> bool {
    !part.ends_with("-mb")
}

/// How much room the log takes, in the words of journalctl, such as "3.9G". "" when nobody can say.
pub fn space(pc: &Pc) -> String {
    static SIZE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"take up ([0-9.]+[BKMGT])\b").expect("a good pattern"));
    if !pc.have("journalctl") {
        return String::new();
    }
    let out = pc.run_for(20.0, ["journalctl", "--disk-usage"]).1;
    SIZE.captures(&out).map(|m| m[1].to_string()).unwrap_or_default()
}

/// The step that deletes them. files: also the text logs in /var/log that the system has put away.
pub fn deleting(part: &str, files: bool, space: &str) -> Fix {
    let words = parts().into_iter().find(|(_, name)| *name == part).map(|(words, _)| words).unwrap_or_default();
    let mut note = vec![format!("  {words}")];
    if !space.is_empty() {
        note.push(tr!("The system log takes {space} now.", space));
    }
    if has_days(part) && part != "all" {
        note.push(tr!(
            "The log goes in whole files: newer messages that are in one file with old ones go, too. The file that is written to now stays."
        ));
    }
    if files && has_days(part) {
        note.push(tr!("Old text logs in /var/log that the system has put away go, too. The ones that are still written to stay, and so do wtmp and btmp, the lists of who signed in."));
    } else if files {
        note.push(tr!("Old text logs in /var/log stay this time: they can only go by age, or with everything."));
    }
    let lost =
        tr!("Nothing brings them back. What the app knows about crashes and earlier starts of the PC comes from this log, so that goes with it.");
    let action = if files && has_days(part) { format!("older-logs {part} and-files") } else { format!("older-logs {part}") };
    let title = if part == "all" { tr!("Delete all logs") } else { tr!("Delete old logs") };
    let has_preview = files && has_days(part);
    Fix {
        record: "tool".into(),
        group: String::new(),
        has_preview,
        deletes: has_preview,
        lost,
        twice: part == "all",
        ..Fix::admin(action, title, note.join("\n"))
    }
}

/// Whose messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Source {
    #[default]
    All,
    Kernel,
    Services,
    Mine,
}

impl Source {
    pub const ALL: [Source; 4] = [Source::All, Source::Kernel, Source::Services, Source::Mine];

    /// As the admin helper is told.
    pub fn word(self) -> &'static str {
        match self {
            Source::All => "all",
            Source::Kernel => "kernel",
            Source::Services => "services",
            Source::Mine => "mine",
        }
    }

    pub fn title(self) -> String {
        match self {
            Source::All => tr!("Everything"),
            Source::Kernel => tr!("The kernel (dmesg)"),
            Source::Services => tr!("System services"),
            Source::Mine => tr!("Your own programs"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Entry {
    /// Seconds since 1970, or 0.
    pub at: i64,
    pub name: String,
    pub text: String,
    pub level: u8,
    pub unit: String,
    pub pid: String,
    /// The account that it ran under. "" when that isn't known.
    pub uid: String,
    pub kernel: bool,
    pub count: usize,
    /// When it was said first, if it was repeated.
    pub since: i64,
}

/// What stands in a field. journald gives what isn't text as a list of its bytes, and a field that a program has set twice as a list of both.
fn words(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Array(list)) => match list.iter().map(|v| v.as_u64().and_then(|n| u8::try_from(n).ok())).collect::<Option<Vec<u8>>>() {
            Some(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            None => list.iter().map(|v| words(Some(v))).filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n"),
        },
        _ => String::new(),
    }
}

/// A message can have several lines, and what it has in front of them shows what belongs together. Everybody can write into the log, so nothing in
/// it may hide or move the rest.
fn message(text: &str) -> String {
    let line = |line: &str| without_colours(line).chars().map(|c| if is_printable(c) { c } else { ' ' }).collect::<String>().trim_end().to_string();
    text.replace("\r\n", "\n").split(['\n', '\r']).map(line).collect::<Vec<_>>().join("\n").trim().into()
}

/// The lines of `journalctl -o json`, in their order.
pub fn parse<S: AsRef<str>>(lines: &[S]) -> Vec<Entry> {
    let entry = |line: &S| {
        let Ok(Value::Object(said)) = serde_json::from_str(line.as_ref()) else { return None };
        let get = |name: &str| words(said.get(name));
        let either = |one: &str, other: &str| Some(get(one)).filter(|text| !text.is_empty()).unwrap_or_else(|| get(other));
        let at = get("__REALTIME_TIMESTAMP").parse::<i64>().map_or(0, |micro| micro / 1_000_000);
        Some(Entry {
            at,
            name: printable(&either("SYSLOG_IDENTIFIER", "_COMM"), LONGEST),
            text: message(&get("MESSAGE")),
            level: get("PRIORITY").parse().ok().filter(|level| *level <= EVERYTHING).unwrap_or(MESSAGE),
            unit: printable(&either("_SYSTEMD_USER_UNIT", "_SYSTEMD_UNIT"), LONGEST),
            pid: printable(&get("_PID"), 20),
            uid: get("_UID"),
            kernel: get("_TRANSPORT") == "kernel",
            count: 1,
            since: at,
        })
    };
    lines.iter().filter_map(entry).collect()
}

fn numbers<const N: usize>(text: &str) -> Option<[i32; N]> {
    let all: Vec<i32> = text.split(|c: char| !c.is_ascii_digit()).filter(|part| !part.is_empty()).map(str::parse).collect::<Result<_, _>>().ok()?;
    all.try_into().ok()
}

/// None: there is no such day.
fn time([year, month, day, hour, minute, second]: [i32; 6]) -> Option<f64> {
    let at = text::moment(year, month, day, hour, minute, second);
    (text::parts_of(at)[..3] == [year, month, day]).then_some(at)
}

/// Such as "Dec 24 14:43:03" or "2026-12-24T14:43:03.123+01:00". The first one doesn't say the year, but nothing was written in the future.
fn stamp(pc: &Pc, text: &str) -> Option<f64> {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let Some(month) = MONTHS.iter().position(|month| text.starts_with(month)) else { return time(numbers(text.get(..19)?)?) };
    let [day, hour, minute, second] = numbers(text.get(3..)?)?;
    let this_year = text::parts_of(pc.now())[0];
    let times = [this_year, this_year - 1].into_iter().filter_map(|year| time([year, month as i32 + 1, day, hour, minute, second]));
    times.into_iter().find(|at| *at < pc.now() + DAY)
}

/// The files of systems without a journal, newest first. They don't say how serious a line is, or whose it is.
pub fn parse_plain<S: AsRef<str>>(pc: &Pc, lines: &[S]) -> Vec<Entry> {
    static LINE: LazyLock<Regex> = LazyLock::new(|| {
        let when = r"[A-Z][a-z]{2} [ 0-9][0-9] [0-9]{2}:[0-9]{2}:[0-9]{2}|[0-9]{4}-[0-9]{2}-[0-9]{2}T\S+";
        Regex::new(&format!(r"^({when}) \S+ ([^\s:\[]+)(?:\[([0-9]+)\])?: ?(.*)")).expect("a pattern")
    });
    let entry = |line: &S| {
        let m = LINE.captures(line.as_ref())?;
        let at = stamp(pc, &m[1])? as i64;
        Some(Entry {
            at,
            name: printable(&m[2], LONGEST),
            text: message(&m[4]),
            level: MESSAGE,
            pid: m.get(3).map_or("", |pid| pid.as_str()).into(),
            kernel: &m[2] == "kernel",
            count: 1,
            since: at,
            ..Entry::default()
        })
    };
    lines.iter().rev().filter_map(entry).collect()
}

/// The same message again and again becomes one line. The newest comes first.
pub fn folded(entries: &[Entry]) -> Vec<Entry> {
    let mut found: Vec<Entry> = vec![];
    for e in entries {
        match found.last_mut().filter(|last| (&last.name, &last.text, last.level) == (&e.name, &e.text, e.level)) {
            Some(last) => (last.count, last.since) = (last.count + 1, e.at),
            None => found.push(Entry { count: 1, since: e.at, ..e.clone() }),
        }
    }
    found
}

pub fn sifted(mut entries: Vec<Entry>, source: Source, uid: u32) -> Vec<Entry> {
    let me = uid.to_string();
    entries.retain(|e| match source {
        Source::All => true,
        Source::Kernel => e.kernel,
        Source::Services => !e.kernel && e.uid != me,
        Source::Mine => e.uid == me,
    });
    entries
}

/// A start of the PC.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Start {
    /// 0 is the running one, and -1 the one before.
    pub number: i32,
    /// When it began, or 0 when that isn't known.
    pub at: i64,
}

/// Each start of the PC that the journal knows, the newest first.
pub fn parse_starts(text: &str) -> Vec<Start> {
    static ROW: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^\s*(-?[0-9]+) [0-9a-f]{32} \w{3} ([0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2})").expect("a pattern")
    });
    let mut found: Vec<Start> = match serde_json::from_str(text) {
        Ok(Value::Array(rows)) => {
            let row = |row: &Value| {
                let number = |name: &str| row.get(name).and_then(Value::as_i64);
                Some(Start { number: number("index")?.try_into().ok()?, at: number("first_entry")? / 1_000_000 })
            };
            rows.iter().filter_map(row).collect()
        }
        // before systemd 253
        _ => ROW.captures_iter(text).filter_map(|m| Some(Start { number: m[1].parse().ok()?, at: time(numbers(&m[2])?)? as i64 })).collect(),
    };
    found.retain(|start| start.number <= 0);
    found.sort_by_key(|start| -i64::from(start.number));
    found.truncate(STARTS);
    if found.is_empty() { vec![Start { number: 0, at: 0 }] } else { found }
}

pub fn starts(pc: &Pc) -> Vec<Start> {
    let (code, out) = pc.run_for(20.0, ["journalctl", "--list-boots", "-o", "json", "--no-pager", "-q"]);
    parse_starts(&if code == 0 { out } else { pc.run_for(20.0, ["journalctl", "--list-boots", "--no-pager", "-q"]).1 })
}

pub fn command(start: i32, level: u8, source: Source, uid: u32) -> Vec<String> {
    let mut cmd = vec!["journalctl".into(), "-b".into(), start.to_string(), "-p".into(), level.to_string()];
    match source {
        Source::Kernel => cmd.push("-k".into()),
        Source::Mine => cmd.push(format!("_UID={uid}")),
        Source::All | Source::Services => {}
    }
    let fields = format!("--output-fields={FIELDS}");
    cmd.extend(["-r", "-n", &MOST.to_string(), "-o", "json", &fields, "--all", "-q", "--no-pager"].map(String::from));
    cmd
}

/// As much as this account may see. None: it can't be read.
pub fn read(pc: &Pc, start: i32, level: u8, source: Source) -> Option<Vec<Entry>> {
    let cmd = command(start, level, source, pc.uid);
    let (code, out) = pc.run_for(60.0, &cmd);
    let found = parse(&out.lines().collect::<Vec<_>>());
    if code == 0 {
        odd::note(pc, &["LOGS"], &["journalctl", "-o", "json"], &out, out.is_empty() || found.iter().any(|entry| entry.at > 0));
    }
    (code == 0 || !found.is_empty()).then(|| sifted(found, source, pc.uid))
}

/// What the admin helper is told, to see all of it.
pub fn action(start: i32, level: u8, source: Source) -> String {
    format!("look-logs {start} {level} {}", source.word())
}

/// What it answers.
pub fn from_admin<S: AsRef<str>>(pc: &Pc, lines: &[S], source: Source) -> Vec<Entry> {
    sifted(of_either(pc, lines), source, pc.uid)
}

/// Lines from the journal, or else from a file.
pub(crate) fn of_either<S: AsRef<str>>(pc: &Pc, lines: &[S]) -> Vec<Entry> {
    Some(parse(lines)).filter(|found| !found.is_empty()).unwrap_or_else(|| parse_plain(pc, lines))
}

/// The table "passwd" or "group", with what a network adds to it, or else as it is in its file.
pub(crate) fn table(pc: &Pc, name: &str) -> String {
    let (code, out) = pc.run_for(20.0, ["getent", name]);
    if code == 0 && !out.is_empty() { out } else { pc.read(format!("/etc/{name}")).unwrap_or_default() }
}

/// May this account read what the system writes? Which groups may do that is different on each distro, so this tries it.
pub fn sees_all(pc: &Pc) -> bool {
    let logs = ["/var/log/journal", "/run/log/journal"].into_iter().flat_map(|place| pc.list(place));
    pc.uid == 0 || logs.map(|folder| folder.join("system.journal")).any(|log| File::open(log).is_ok())
}

pub fn moment(at: i64) -> String {
    if at > 0 { text::date(at as f64, "%Y-%m-%d %H:%M:%S") } else { String::new() }
}

/// For a file.
pub fn as_text(entries: &[Entry]) -> String {
    let line = |e: &Entry| {
        let pid = if e.pid.is_empty() { String::new() } else { format!("[{}]", e.pid) };
        let count = if e.count > 1 { format!(" (x{})", e.count) } else { String::new() };
        format!("{}  {}  {}{pid}: {}{count}\n", moment(e.at), level_name(e.level), e.name, e.text)
    };
    entries.iter().map(line).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    const AT: i64 = 1_790_000_000;

    fn said_at(message: Value, at: i64, more: Value) -> String {
        let mut line = json!({"MESSAGE": message, "PRIORITY": "6", "SYSLOG_IDENTIFIER": "thing", "_PID": "42",
            "__REALTIME_TIMESTAMP": (at * 1_000_000).to_string(), "_CMDLINE": "thing --password=x"});
        line.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        line.to_string()
    }

    fn said(message: impl Into<Value>, more: Value) -> String {
        said_at(message.into(), AT, more)
    }

    fn pc(folder: &tempfile::TempDir) -> Pc {
        Pc::pretend(folder.path())
    }

    #[test]
    fn what_a_line_says() {
        let e = &parse(&[said("It broke.", json!({"PRIORITY": "3", "_SYSTEMD_UNIT": "thing.service"}))])[0];
        assert_eq!((&e.name[..], &e.text[..], e.level, &e.unit[..], &e.pid[..], e.at), ("thing", "It broke.", 3, "thing.service", "42", AT));
    }

    #[test]
    fn never_command_lines() {
        assert!(!format!("{:?}", parse(&[said("hello", json!({}))])).contains("password"));
        assert!(!command(0, 3, Source::All, 1000).join(" ").contains("CMDLINE"));
    }

    /// journald gives what isn't valid text as a list of bytes, and leaves out what is too long.
    #[test]
    fn messages_that_are_not_text() {
        let found = parse(&[said(b"caf\xe9 \x1b[31mred".to_vec(), json!({})), said(Value::Null, json!({}))]);
        assert_eq!((&found[0].text[..], &found[1].text[..]), ("caf\u{fffd} red", ""));
    }

    /// Every program can write there.
    #[test]
    fn a_message_cannot_hide_anything() {
        let text = |message: &str| parse(&[said(message, json!({}))]).remove(0).text;
        assert_eq!(text("bad\rgood\n\n  more \u{202e}txt\t.\x07\r\nend "), "bad\ngood\n\n  more  txt .\nend");
        let odd = json!({"SYSLOG_IDENTIFIER": "a\nb\x1b", "_SYSTEMD_UNIT": "x\u{200b}y"});
        let e = &parse(&[said("x", odd)])[0];
        assert_eq!((&e.name[..], &e.unit[..]), ("a b", "x y"));
        // set twice, and not a number: neither may make it go away
        let e = &parse(&[said(json!(["one", "two"]), json!({"PRIORITY": "x", "__REALTIME_TIMESTAMP": "y"}))])[0];
        assert_eq!((&e.text[..], e.level, e.at), ("one\ntwo", 6, 0));
    }

    #[test]
    fn names() {
        let comm = said("x", json!({"SYSLOG_IDENTIFIER": null, "_COMM": "comm"}));
        let kernel = said("x", json!({"_TRANSPORT": "kernel", "SYSLOG_IDENTIFIER": "kernel"}));
        let found = parse(&[comm, kernel, json!({"MESSAGE": "y"}).to_string()]);
        assert_eq!((&found[0].name[..], found[1].kernel, &found[2].name[..], found[2].level), ("comm", true, "", 6));
    }

    #[test]
    fn what_is_no_entry_is_left_out() {
        assert_eq!(parse(&["-- No entries --", "", "{broken", "[1]"]), []);
    }

    /// The newest comes first.
    #[test]
    fn repeats_are_counted() {
        let lines = [("again", 30), ("again", 20), ("again", 10), ("other", 5), ("again", 1)].map(|(text, at)| said_at(text.into(), at, json!({})));
        let found = folded(&parse(&lines));
        let short: Vec<_> = found.iter().map(|e| (&e.text[..], e.count, e.at, e.since)).collect();
        assert_eq!(short, [("again", 3, 30, 10), ("other", 1, 5, 5), ("again", 1, 1, 1)]);
        let text = as_text(&found);
        assert!(text.contains("  Message  thing[42]: again (x3)\n") && text.ends_with("thing[42]: again\n"), "{text}");
    }

    #[test]
    fn plain_lines_without_a_journal() {
        let folder = tempfile::tempdir().unwrap();
        let pc = pc(&folder).at(text::moment(2026, 12, 25, 9, 0, 0));
        let lines = ["Dec 24 14:43:03 host sshd[197]: Accepted key", "Dec 24 14:43:04 host kernel: [ 1.0] usb 1-1: error", "odd", "Foo 99 1"];
        let found = parse_plain(&pc, &lines);
        let short: Vec<_> = found.iter().map(|e| (&e.name[..], &e.text[..], &e.pid[..], e.kernel)).collect();
        assert_eq!(short, [("kernel", "[ 1.0] usb 1-1: error", "", true), ("sshd", "Accepted key", "197", false)]);
        assert_eq!(moment(found[1].at), "2026-12-24 14:43:03");
        let found =
            parse_plain(&pc, &["2026-12-24T14:43:05.123456+01:00 host su: x", "2026-13-41T14:43:05 host su: x", "2026-1é-24T14:43:05 h su: x"]);
        assert_eq!(found.iter().map(|e| moment(e.at)).collect::<Vec<_>>(), ["2026-12-24 14:43:05"]);
        assert_eq!(from_admin(&pc, &lines, Source::Kernel).len(), 1);
        assert_eq!(from_admin(&pc, &lines, Source::Mine), []); // it doesn't say whose they are
    }

    /// Such lines don't say the year.
    #[test]
    fn plain_lines_of_last_year() {
        let folder = tempfile::tempdir().unwrap();
        let days = |now: f64, line: &str| {
            let found = parse_plain(&pc(&folder).at(now), &[format!("{line} 23:59:00 host su: x")]);
            found.iter().map(|e| moment(e.at)[..10].to_string()).collect::<Vec<_>>()
        };
        let new_year = text::moment(2027, 1, 2, 9, 0, 0);
        assert_eq!((days(new_year, "Dec 31"), days(new_year, "Jan  1")), (vec!["2026-12-31".into()], vec!["2027-01-01".into()]));
        assert_eq!((days(text::moment(2029, 1, 2, 9, 0, 0), "Feb 29"), days(new_year, "Feb 29")), (vec!["2028-02-29".into()], vec![]));
    }

    #[test]
    fn starts_of_the_pc() {
        let text = r#"[{"index":-1,"boot_id":"a","first_entry":1790000000000000,"last_entry":1790000100000000},
            {"index":0,"boot_id":"b","first_entry":1790000200000000,"last_entry":1790000300000000},{"index":"x"}]"#;
        assert_eq!(parse_starts(text), [Start { number: 0, at: 1790000200 }, Start { number: -1, at: 1790000000 }]);
        let old = format!(
            "-1 {} Mon 2026-09-21 10:00:00 UTC—Mon 2026-09-21 11:00:00 UTC\n 0 {} Tue 2026-09-22 10:00:00 UTC—Tue 2026-09-22 11:00:00 UTC",
            "a".repeat(32),
            "b".repeat(32)
        );
        let found = parse_starts(&old);
        assert_eq!((found[0].number, found[1].number, &moment(found[1].at)[..]), (0, -1, "2026-09-21 10:00:00"));
        assert_eq!(parse_starts("nothing"), [Start { number: 0, at: 0 }]);
        let folder = tempfile::tempdir().unwrap();
        let old_one = pc(&folder).answers(move |cmd| Some(if cmd.contains(&"json") { (1, "".into()) } else { (0, old.clone()) }));
        assert_eq!(starts(&old_one).len(), 2);
    }

    #[test]
    fn the_command() {
        let folder = tempfile::tempdir().unwrap();
        let heard = Arc::new(Mutex::new(vec![]));
        let hears = heard.clone();
        let line = said("x", json!({"_UID": "1000"}));
        let pc = pc(&folder).answers(move |cmd| {
            *hears.lock().unwrap() = cmd.iter().map(|w| w.to_string()).collect();
            Some((0, line.clone()))
        });
        assert_eq!(read(&pc, -2, 4, Source::Mine).unwrap().len(), 1);
        let cmd = heard.lock().unwrap().join(" ");
        assert!(cmd.starts_with("journalctl -b -2 -p 4 _UID=1000 -r -n 5000 -o json --output-fields=MESSAGE,"), "{cmd}");
        assert_eq!(action(-2, 4, Source::Mine), "look-logs -2 4 mine");
    }

    #[test]
    fn only_services() {
        let lines = [said("k", json!({"_TRANSPORT": "kernel"})), said("m", json!({"_UID": "1000"})), said("s", json!({"_UID": "0"}))];
        let texts = |source| sifted(parse(&lines), source, 1000).into_iter().map(|e| e.text).collect::<String>();
        assert_eq!(Source::ALL.map(texts), ["kms", "k", "s", "m"]);
    }

    #[test]
    fn who_may_see_all_of_it() {
        let folder = tempfile::tempdir().unwrap();
        let mut pc = pc(&folder);
        // being in the group sudo is not enough on Debian and Ubuntu. Only trying it tells
        assert!(!sees_all(&pc));
        std::fs::create_dir_all(pc.path("/run/log/journal/abc")).unwrap();
        std::os::unix::fs::symlink("nowhere", pc.path("/run/log/journal/abc/system.journal")).unwrap(); // there, but can't be opened
        assert!(!sees_all(&pc));
        pc.put("/var/log/journal/abc/system.journal", "");
        assert!(sees_all(&pc));
        std::fs::remove_dir_all(pc.path("/var/log")).unwrap();
        pc.uid = 0;
        assert!(sees_all(&pc));
    }

    #[test]
    fn deleting_old_ones() {
        let fix = deleting("1-week", true, "3.9G");
        assert!(fix.root && fix.id == "older-logs 1-week and-files" && fix.title == "Delete old logs", "{}", fix.id);
        let whole = "The log goes in whole files: newer messages that are in one file with old ones go, too.";
        assert!(fix.note.starts_with("  What is older than a week\nThe system log takes 3.9G now.\nThe log goes in"), "{}", fix.note);
        assert!(fix.note.contains(&format!("{whole} The file that is written to now stays.\nOld text logs")), "{}", fix.note);
        let fix = deleting("100-mb", true, "");
        assert!(fix.id == "older-logs 100-mb" && fix.note.contains("/var/log stay this time") && !fix.note.contains(whole), "{}", fix.note);
        let all = deleting("all", false, "");
        assert!(all.title == "Delete all logs" && !all.note.contains(whole), "{}", all.note);
        let folder = tempfile::tempdir().unwrap();
        let said = "Archived and active journals take up 3.9G in the file system.\n";
        assert_eq!(space(&Pc::pretend(folder.path()).programs(&[("journalctl --disk-usage", 0, said), ("journalctl", 0, "")])), "3.9G");
    }
}
