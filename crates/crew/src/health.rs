// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Health over time: one value for each day of how full the disks are, how worn the drives are, how hot things got and how long the start took.
//! Each check-up writes them down, and the part that watches does if the user turned that on. They stay in one file on this PC.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::alerts::{self, Part};
use crate::disks::disks;
use crate::files::keep_whole;
use crate::loads;
use crate::pc::Pc;
use crate::system::has_systemd;
use crate::text::{date, human};
use crate::{live, names, settings, tr};

/// Older days are dropped.
const DAYS: usize = 800;
/// Before there was this app. A clock that says so is wrong.
pub(crate) const TOO_EARLY: f64 = 1_764_547_200.0;
/// What systemd writes when all is started.
const STARTED: &str = "MESSAGE_ID=b07a249cd024414a82dd00cd181378ff";
/// The SATA drives that say how worn they are do so in one of these, and count down from 100.
const WORN: [u64; 4] = [177, 202, 231, 233];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum What {
    /// Bytes in use.
    Space,
    /// Percent of the life that the maker promised.
    Wear,
    /// The highest temperature of the day (°C).
    Heat(Part),
    /// Seconds.
    Start,
}

impl What {
    const ALL: [(What, &str); 6] = [
        (What::Space, "space"),
        (What::Wear, "wear"),
        (What::Heat(Part::Cpu), "cpu"),
        (What::Heat(Part::Gpu), "gpu"),
        (What::Heat(Part::Ssd), "ssd"),
        (What::Start, "start"),
    ];

    fn word(self) -> &'static str {
        What::ALL.iter().find(|(one, _)| *one == self).map_or("", |(_, word)| word)
    }

    /// Whose colour it has in a graph.
    pub fn kind(self) -> Option<loads::Kind> {
        match self {
            What::Space | What::Wear | What::Heat(Part::Ssd) => Some(loads::Kind::Disk),
            What::Heat(Part::Cpu) => Some(loads::Kind::Cpu),
            What::Heat(Part::Gpu) => Some(loads::Kind::Gpu),
            What::Start => None,
        }
    }

    /// A value in words.
    pub fn says(self, value: f64) -> String {
        match self {
            What::Space => human(value),
            What::Wear => format!("{value:.0}%"),
            What::Heat(_) => format!("{value:.0} °C"),
            What::Start => live::minutes(value),
        }
    }
}

/// One thing that is followed, day by day.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub what: What,
    /// Tells two of a kind apart, also when both have the same name.
    id: String,
    pub name: String,
    /// The size of a disk.
    pub full: Option<f64>,
    /// By the day, such as "2026-12-25".
    pub days: BTreeMap<String, f64>,
}

impl Line {
    pub fn title(&self) -> String {
        match self.what {
            What::Space => tr!("Space in use on {name}", name = self.name),
            What::Wear => tr!("Wear of {name}", name = self.name),
            What::Heat(_) => tr!("Temperature: {name}", name = self.name),
            What::Start => tr!("Time to start up"),
        }
    }

    /// The last value, and how it was at the start of these days.
    pub fn summary(&self) -> String {
        let (Some((first, old)), Some((_, new))) = (self.days.first_key_value(), self.days.last_key_value()) else { return String::new() };
        let mut now = self.what.says(*new);
        if let Some(full) = self.full.filter(|full| *full > 0.0) {
            now = tr!("{size} of {size2}, {percent}%", size = now, size2 = human(full), percent = format!("{:.0}", 100.0 * new / full));
        }
        let (before, after) = (self.what.says(*old), self.what.says(*new));
        match () {
            () if self.days.len() < 2 => now,
            () if before == after => tr!("{now}, the same as on {day}", now, day = first),
            () => tr!("{now}, it was {before} on {day}", now, before, day = first),
        }
    }

    /// Only the days from this one on.
    pub fn since(&self, day: &str) -> Line {
        Line { days: self.days.range(day.to_string()..).map(|(day, value)| (day.clone(), *value)).collect(), ..self.clone() }
    }
}

pub fn file(pc: &Pc) -> PathBuf {
    names::data(pc).join("health.json")
}

pub fn day_of(at: f64) -> String {
    date(at, "%Y-%m-%d")
}

/// The number of a day, to draw it at its place. None: this is no day.
pub fn number_of(day: &str) -> Option<i64> {
    let mut parts = day.splitn(3, '-').map(|part| part.parse::<i64>().ok());
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // years begin in March, so that the day that is only there sometimes comes last
    let (year, month) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let (age, of_age) = (year.div_euclid(400), year.rem_euclid(400));
    Some(age * 146_097 + of_age * 365 + of_age / 4 - of_age / 100 + (153 * month + 2) / 5 + day - 1 - 719_468)
}

/// The day with this number.
pub fn day_with(number: i64) -> String {
    let n = number + 719_468;
    let (age, rest) = (n.div_euclid(146_097), n.rem_euclid(146_097));
    let of_age = (rest - rest / 1460 + rest / 36_524 - rest / 146_096) / 365;
    let of_year = rest - (365 * of_age + of_age / 4 - of_age / 100);
    let month = (5 * of_year + 2) / 153;
    let day = of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = of_age + age * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

// ---------- the file ----------

fn read(row: &Value) -> Option<Line> {
    let word = |name: &str| Some(row[name].as_str()?.to_string());
    let what = What::ALL.iter().find(|(_, word)| row["what"] == **word)?.0;
    let days = row["days"].as_object()?.iter().filter(|(day, _)| number_of(day).is_some());
    let days = days.filter_map(|(day, value)| Some((day.clone(), value.as_f64().filter(|v| v.is_finite())?))).collect();
    Some(Line { what, id: word("id")?, name: word("name")?, full: row["full"].as_f64(), days })
}

/// What was written down, in the order of the page. Days that aren't there yet are left out: they are from a clock that was wrong, or that is
/// wrong now.
pub fn load(pc: &Pc) -> Vec<Line> {
    let mut lines = stored(pc);
    let today = day_of(pc.now());
    lines.iter_mut().for_each(|line| line.days.retain(|day, _| *day <= today));
    lines.retain(|line| !line.days.is_empty());
    lines
}

fn stored(pc: &Pc) -> Vec<Line> {
    let data: Value = fs::read(file(pc)).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default();
    let mut lines: Vec<Line> = data["lines"].as_array().into_iter().flatten().filter_map(read).collect();
    lines.sort_by(|a, b| (a.what, &a.name, &a.id).cmp(&(b.what, &b.name, &b.id)));
    lines
}

fn save(pc: &Pc, lines: &[Line]) -> io::Result<()> {
    let row = |line: &Line| {
        let days: Map<String, Value> = line.days.iter().skip(line.days.len().saturating_sub(DAYS)).map(|(day, v)| (day.clone(), json!(v))).collect();
        json!({"what": line.what.word(), "id": line.id, "name": line.name, "full": line.full, "days": days})
    };
    settings::put_aside(&file(pc), Value::is_object)?;
    keep_whole(&file(pc), json!({"lines": lines.iter().map(row).collect::<Vec<_>>()}).to_string())
}

/// Deletes all that was written down.
pub fn forget(pc: &Pc) -> io::Result<()> {
    match fs::remove_file(file(pc)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

// ---------- the values of today ----------

/// How worn a drive is, as udisks heard it from the drive. It asks them by itself now and then, so this doesn't wake any.
fn wear(pc: &Pc, drive: &str) -> Option<f64> {
    let path = format!("/org/freedesktop/UDisks2/drives/{drive}");
    let ask = |face: &str| -> Option<Value> {
        // never with a password window: this can run while nobody is there
        let command = ["busctl", "--system", "--allow-interactive-authorization=no", "--json=short", "call", "org.freedesktop.UDisks2", &path];
        let (code, out) =
            pc.run_for(10.0, command.iter().chain(&[&format!("org.freedesktop.UDisks2.{face}") as &str, "SmartGetAttributes", "a{sv}", "0"]));
        (code == 0).then(|| serde_json::from_str(&out).ok())?
    };
    if let Some(used) = ask("NVMe.Controller").and_then(|said| said["data"][0]["percent_used"]["data"].as_f64()) {
        return Some(used);
    }
    let said = ask("Drive.Ata")?;
    let left = said["data"][0].as_array()?.iter().find(|row| row[0].as_u64().is_some_and(|id| WORN.contains(&id)))?;
    left[3].as_f64().filter(|left| (1.0..=100.0).contains(left)).map(|left| 100.0 - left)
}

/// How long each start took that the system log still knows: the day, and the seconds. The last one of a day counts.
fn starts(pc: &Pc) -> Vec<(String, f64)> {
    static TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"= ((?:[0-9.]+(?:h|min|s|ms|us) ?)+)\.$").expect("a fixed pattern"));
    if !has_systemd(pc) {
        return vec![];
    }
    let fields = "--output-fields=MESSAGE,KERNEL_USEC,INITRD_USEC,USERSPACE_USEC";
    let (_, out) = pc.run_for(60.0, ["journalctl", "-q", "--no-pager", "-o", "json", fields, "--since=-2years", STARTED, "_PID=1"]);
    let read = |line: &str| {
        let row: Value = serde_json::from_str(line).ok()?;
        let number = |name: &str| row[name].as_str()?.parse::<f64>().ok();
        let day = day_of(number("__REALTIME_TIMESTAMP")? / 1e6);
        // the message also has the time of the firmware, where that is known
        let all = TIME.captures(row["MESSAGE"].as_str().unwrap_or_default()).and_then(|found| seconds(&found[1]));
        let parts = ["KERNEL_USEC", "INITRD_USEC", "USERSPACE_USEC"].iter().filter_map(|name| number(name)).sum::<f64>() / 1e6;
        Some((day, all.unwrap_or(parts))).filter(|(_, time)| *time > 0.0)
    };
    out.lines().filter_map(read).collect()
}

/// "1min 9.608s" in seconds.
fn seconds(text: &str) -> Option<f64> {
    text.split_whitespace()
        .map(|part| {
            let number = part.trim_end_matches(|c: char| c.is_ascii_alphabetic());
            let unit = match &part[number.len()..] {
                "h" => 3600.0,
                "min" => 60.0,
                "s" => 1.0,
                "ms" => 1e-3,
                "us" => 1e-6,
                _ => return None,
            };
            Some(number.parse::<f64>().ok()? * unit)
        })
        .sum()
}

/// Something that has a value now.
struct Now {
    what: What,
    id: String,
    name: String,
    full: Option<f64>,
    value: f64,
}

fn now(pc: &Pc) -> Vec<Now> {
    let mut found: Vec<Now> = disks(pc)
        .into_iter()
        .map(|d| Now {
            what: What::Space,
            id: d.target.clone(),
            name: d.target,
            full: Some(d.total as f64),
            value: d.total.saturating_sub(d.free) as f64,
        })
        .collect();
    if pc.have("busctl") {
        found.extend(alerts::drive_names(pc).into_iter().filter_map(|(drive, name)| {
            let value = wear(pc, &drive)?;
            // the name of udisks has the serial number in it
            let id = Sha256::digest(&drive).iter().take(8).map(|b| format!("{b:02x}")).collect();
            Some(Now { what: What::Wear, id, name, full: None, value })
        }));
    }
    let heat = alerts::temperatures(pc).into_iter();
    found.extend(heat.map(|r| Now { what: What::Heat(r.part), id: r.name.clone(), name: r.name, full: None, value: r.value }));
    found
}

/// Is the clock behind? A board without a battery starts in an old year until it has asked the network. One or two days that aren't there yet
/// can be from a clock that was ahead once.
fn is_behind(pc: &Pc, lines: &[Line]) -> bool {
    let today = day_of(pc.now());
    let later: HashSet<&String> = lines.iter().flat_map(|line| line.days.keys()).filter(|day| **day > today).collect();
    pc.now() < TOO_EARLY || later.len() > 2
}

/// Writes down how it is now. logs: also asks the system log for the starts, which takes a moment.
pub fn note(pc: &Pc, logs: bool) -> io::Result<()> {
    let today = day_of(pc.now());
    // these can take a while, and meanwhile somebody can delete what is there
    let values = now(pc);
    // the log keeps those from a clock that was ahead
    let started: Vec<_> = if logs { starts(pc).into_iter().filter(|(day, _)| *day <= today).collect() } else { vec![] };
    let mut lines = stored(pc);
    if is_behind(pc, &lines) {
        return Ok(());
    }
    let at: HashMap<(What, String), usize> = lines.iter().enumerate().map(|(n, line)| ((line.what, line.id.clone()), n)).collect();
    for Now { what, id, name, full, value } in values {
        let n = at.get(&(what, id.clone())).copied().unwrap_or_else(|| {
            lines.push(Line { what, id, name: name.clone(), full, days: BTreeMap::new() });
            lines.len() - 1
        });
        let line = &mut lines[n];
        (line.name, line.full) = (name, full);
        let before = line.days.get(&today).copied().filter(|_| matches!(what, What::Heat(_)));
        line.days.insert(today.clone(), before.map_or(value, |before| before.max(value)));
    }
    if !started.is_empty() {
        let n = lines.iter().position(|line| line.what == What::Start).unwrap_or_else(|| {
            lines.push(Line { what: What::Start, id: String::new(), name: String::new(), full: None, days: BTreeMap::new() });
            lines.len() - 1
        });
        lines[n].days.extend(started);
    }
    save(pc, &lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pc::Pc;

    const DAY: f64 = 86400.0;

    /// A PC with one drive and one processor, on some day.
    fn made_up(at: f64, heat: &str, used: u32, log: &str) -> (tempfile::TempDir, Pc) {
        let folder = tempfile::tempdir().unwrap();
        let pc = on(Pc::pretend(folder.path()), at, heat, used, log);
        (folder, pc)
    }

    fn on(pc: Pc, at: f64, heat: &str, used: u32, log: &str) -> Pc {
        let log = log.to_string();
        pc.put("/run/systemd/system/x", "");
        pc.put("/sys/class/hwmon/hwmon0/name", "k10temp\n");
        pc.put("/sys/class/hwmon/hwmon0/temp1_input", format!("{heat}000\n"));
        pc.put("/sys/class/hwmon/hwmon0/temp1_label", "Tctl\n");
        pc.at(at).answers(move |command| match command {
            ["busctl"] => Some((0, String::new())),
            ["udisksctl", "dump"] => Some((
                0,
                "/org/freedesktop/UDisks2/drives/Fast_4TB_S123:\n  org.freedesktop.UDisks2.Drive:\n    Model:                      Fast 4TB\n    \
                 SmartUpdated:               5\n"
                    .into(),
            )),
            ["busctl", .., "org.freedesktop.UDisks2.NVMe.Controller", "SmartGetAttributes", "a{sv}", "0"] => {
                assert!(
                    command.contains(&"--allow-interactive-authorization=no") && command.contains(&"/org/freedesktop/UDisks2/drives/Fast_4TB_S123")
                );
                Some((
                    0,
                    format!(
                        r#"{{"type":"a{{sv}}","data":[{{"avail_spare":{{"type":"y","data":100}},"percent_used":{{"type":"y","data":{used}}}}}]}}"#
                    ),
                ))
            }
            ["journalctl", ..] => Some((0, log.clone())),
            _ => None,
        })
    }

    #[test]
    fn days_have_numbers() {
        assert_eq!(number_of("1970-01-01"), Some(0));
        assert_eq!(number_of("2024-03-01").unwrap() - number_of("2024-02-28").unwrap(), 2);
        assert_eq!(number_of("2026-12-25"), Some(20_812));
        for n in (-1000..80_000).step_by(7) {
            assert_eq!(number_of(&day_with(n)), Some(n));
        }
        assert_eq!([day_with(0), day_with(20_812)], ["1970-01-01", "2026-12-25"]);
        assert_eq!([number_of("x"), number_of("2026-13-01"), number_of("2026-01")], [None; 3]);
    }

    #[test]
    fn times_of_systemd() {
        let near = |text: &str, right: f64| assert!((seconds(text).unwrap() - right).abs() < 1e-9, "{text}");
        near("1min 9.608s", 69.608);
        near("850ms", 0.85);
        near("1h 2min 3s", 3723.0);
        assert_eq!(seconds("5 apples"), None);
    }

    #[test]
    fn a_value_for_each_day() {
        let at = 1_798_000_000.0;
        let start = |at: f64, message: &str| {
            format!(r#"{{"__REALTIME_TIMESTAMP":"{}","MESSAGE":"{message}","KERNEL_USEC":"1000000","USERSPACE_USEC":"9000000"}}"#, (at * 1e6) as u64)
        };
        let log = [
            start(at - 3.0 * DAY, "Startup finished in 5s (firmware) + 1s (kernel) + 1min 4s (userspace) = 1min 10s."),
            start(at - 2.0 * DAY, "Startup finished"),
            "no JSON".into(),
        ];
        let (_folder, pc) = made_up(at, "55", 3, &log.join("\n"));
        assert!(load(&pc).is_empty());
        note(&pc, true).unwrap();
        // later that day it is cooler, but the highest one counts
        let pc = on(pc, at + 60.0, "41", 3, "");
        note(&pc, false).unwrap();
        let pc = on(pc, at + DAY, "47", 4, "");
        note(&pc, true).unwrap();
        let lines = load(&pc);
        let of = |what: What| lines.iter().find(|line| line.what == what).unwrap();
        let values = |what: What| of(what).days.values().copied().collect::<Vec<_>>();
        assert_eq!(values(What::Heat(Part::Cpu)), [55.0, 47.0]);
        assert_eq!((values(What::Wear), of(What::Wear).name.as_str()), (vec![3.0, 4.0], "Fast 4TB"));
        assert_eq!(values(What::Start), [70.0, 10.0]);
        let today = day_of(at);
        assert_eq!(of(What::Wear).summary(), tr!("{now}, it was {before} on {day}", now = "4%", before = "3%", day = today));
        assert_eq!(of(What::Wear).since(&day_of(at + DAY)).summary(), "4%");
        assert!(!fs::read_to_string(file(&pc)).unwrap().contains("S123"), "the serial number stays out of it");
        forget(&pc).unwrap();
        forget(&pc).unwrap();
        assert!(load(&pc).is_empty());
    }

    #[test]
    fn sata_drives_and_those_that_say_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let of = |rows: &'static str| {
            let pc = Pc::pretend(folder.path()).answers(move |command| match command {
                ["busctl", .., "org.freedesktop.UDisks2.Drive.Ata", "SmartGetAttributes", "a{sv}", "0"] => {
                    Some((0, format!(r#"{{"type":"a(ysqiiixia{{sv}})","data":[[{rows}]]}}"#)))
                }
                _ => Some((1, String::new())),
            });
            wear(&pc, "x")
        };
        assert_eq!(of(r#"[5,"reallocated-sector-count",51,100,100,10,0,1,{}],[177,"wear-leveling-count",19,93,93,0,140,1,{}]"#), Some(7.0));
        assert_eq!(of(r#"[5,"reallocated-sector-count",51,100,100,10,0,1,{}]"#), None);
        assert_eq!(of(r#"[233,"media-wearout-indicator",19,253,253,0,140,1,{}]"#), None);
    }

    #[test]
    fn a_clock_that_is_behind_deletes_nothing() {
        let at = 1_798_000_000.0;
        let (_folder, pc) = made_up(at, "50", 1, "");
        for day in 0..5 {
            note(&pc.clone().at(at + f64::from(day) * DAY), false).unwrap();
        }
        let whole = fs::read(file(&pc)).unwrap();
        // the year of the board, and the one of the day on which the system was made
        for wrong in [946_684_800.0, at - 60.0 * DAY] {
            let pc = pc.clone().at(wrong);
            note(&pc, true).unwrap();
            assert!(load(&pc).is_empty());
            assert_eq!(fs::read(file(&pc)).unwrap(), whole);
        }
        let days = |at: f64| load(&pc.clone().at(at)).iter().map(|line| line.days.len()).max();
        assert_eq!(days(at + 4.0 * DAY), Some(5));
        // one day of a clock that was ahead doesn't stop it
        note(&pc.clone().at(at + 900.0 * DAY), false).unwrap();
        note(&pc.clone().at(at + 5.0 * DAY), false).unwrap();
        assert_eq!(days(at + 5.0 * DAY), Some(6));
    }

    /// The log can take a minute to answer, and somebody deletes the values meanwhile.
    #[test]
    fn what_was_deleted_stays_away() {
        let at = 1_798_000_000.0;
        let (_folder, pc) = made_up(at, "50", 1, "");
        note(&pc.clone().at(at - 3.0 * DAY), false).unwrap();
        let (place, heard) = (file(&pc), pc.clone());
        let slow = pc.answers(move |command| {
            if command[0] == "journalctl" {
                fs::remove_file(&place).unwrap();
            }
            let said = heard.run(command.iter().copied());
            Some((said.0, said.1))
        });
        note(&slow, true).unwrap();
        let days: std::collections::BTreeSet<String> = stored(&slow).iter().flat_map(|line| line.days.keys().cloned()).collect();
        assert_eq!(days.into_iter().collect::<Vec<_>>(), [day_of(at)]);
    }

    /// The system log still has them after the clock was set right.
    #[test]
    fn starts_from_a_clock_that_was_ahead() {
        let at = 1_798_000_000.0;
        let row = |day: f64| format!(r#"{{"__REALTIME_TIMESTAMP":"{:.0}","MESSAGE":"","USERSPACE_USEC":"9000000"}}{}"#, (at + day * DAY) * 1e6, '\n');
        let log: String = [-1.0, 400.0, 401.0, 402.0].map(row).concat();
        let (_folder, pc) = made_up(at, "50", 1, &log);
        note(&pc, true).unwrap();
        let starts = |pc: &Pc| stored(pc).iter().find(|line| line.what == What::Start).map(|line| line.days.len());
        assert_eq!(starts(&pc), Some(1));
        assert!(!is_behind(&pc, &stored(&pc)));
    }

    #[test]
    fn a_damaged_file_and_a_wrong_clock() {
        let (_folder, pc) = made_up(1_798_000_000.0, "50", 1, "");
        keep_whole(&file(&pc), "{").unwrap();
        assert!(load(&pc).is_empty());
        let days = json!({"2020-01-01": 1.0, "2999-01-01": 2.0, "never": 3.0, "2020-01-02": null});
        let text = json!({"lines": [{"what": "wear", "id": "a", "name": "A", "days": days}, {"what": "new", "id": "a", "name": "A", "days": {}}, 5]});
        keep_whole(&file(&pc), text.to_string()).unwrap();
        let lines = load(&pc);
        assert_eq!((lines.len(), lines[0].days.keys().collect::<Vec<_>>()), (1, vec![&"2020-01-01".to_string()]));
    }
}
