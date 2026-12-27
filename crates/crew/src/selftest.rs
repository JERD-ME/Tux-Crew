// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The self-test that drives have built in: whether one runs now, how the last ones went, and what that means. The admin helper starts them and
//! reads this with smartctl.

use serde_json::Value;

use crate::pc::Pc;
use crate::step::Mark;
use crate::{odd, tr, trn};

/// The action of the admin helper: "self-test <short|long|stop> <name of the drive>".
pub const ACTION: &str = "self-test";
/// Above the report of a drive in what the helper says, and behind it the name of the drive.
pub const TITLE: &str = "self-test ";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Went {
    Well,
    /// It ended before it was done. That says nothing about the drive.
    Stopped,
    /// It found something: a part that can't be read, or something else.
    Unreadable,
    Broken,
}

/// One that has ended.
#[derive(Debug, Clone, PartialEq)]
pub struct Test {
    pub kind: Kind,
    pub went: Went,
    /// How long the drive had been in use then, in hours.
    pub at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Short,
    Long,
    Other,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Tests {
    /// The drive can test itself.
    pub can: bool,
    /// How much of the one that runs now is done, in percent.
    pub now: Option<u64>,
    /// The newest one first.
    pub ended: Vec<Test>,
    /// How long the drive was in use up to now.
    pub hours: u64,
    /// How many minutes the drive says it takes, short and long.
    pub minutes: Option<(u64, u64)>,
    /// The drive itself says that it is failing.
    pub failing: bool,
    /// smartctl gave no answer about it, so nothing is known.
    pub unknown: bool,
    /// A kind of drive whose tests smartctl shows in a form that isn't read here.
    pub foreign: bool,
}

/// Was the report of smartctl about this drive understood? One about a drive that has no SMART is fine.
pub fn understood(pc: &Pc, parts: &'static [&'static str], report: &str) {
    let fits = serde_json::from_str::<Value>(report).is_ok_and(|said| said.get("smartctl").is_some());
    if !report.trim().is_empty() {
        odd::note(pc, parts, &["smartctl", "--json"], report, fits);
    }
}

/// smartctl's report as JSON.
pub fn read(report: &str) -> Tests {
    let nothing = Tests { unknown: true, ..Tests::default() };
    let Some(d) = serde_json::from_str::<Value>(report).ok().filter(Value::is_object) else { return nothing };
    // the first two bits: it didn't understand the question, or couldn't open the drive
    if d["smartctl"]["exit_status"].as_u64().is_some_and(|code| code & 3 != 0) {
        return nothing;
    }
    let hours = d["power_on_time"]["hours"].as_u64().unwrap_or_default();
    let failing = d["smart_status"]["passed"].as_bool() == Some(false);
    // drives with SAS keep their tests in another form
    if d["device"]["type"].as_str() == Some("scsi") || d["device"]["protocol"].as_str() == Some("SCSI") {
        return Tests { hours, failing, foreign: true, ..Tests::default() };
    }
    let tests = if d["nvme_self_test_log"].is_object() || d["nvme_optional_admin_commands"].is_object() { nvme(&d) } else { ata(&d, hours) };
    Tests { hours, failing, ..tests }
}

fn ata(d: &Value, hours: u64) -> Tests {
    let data = &d["ata_smart_data"];
    let (test, can) = (&data["self_test"], data["capabilities"]["self_tests_supported"].as_bool());
    let state = &test["status"];
    let runs = state["value"].as_u64().is_some_and(|value| value >> 4 == 0xf);
    let log = &d["ata_smart_self_test_log"];
    let rows = [&log["extended"]["table"], &log["standard"]["table"]].into_iter().find_map(Value::as_array);
    let one = |row: &Value| {
        let went = match row["status"]["value"].as_u64()? >> 4 {
            0 => Went::Well,
            1 | 2 => Went::Stopped,
            7 => Went::Unreadable,
            0xf => return None, // still at it
            _ => Went::Broken,
        };
        let kind = match row["type"]["value"].as_u64()? & 0x7f {
            1 => Kind::Short,
            2 => Kind::Long,
            _ => Kind::Other,
        };
        // The list has 16 bits for the hours, so they begin again after seven and a half years
        let at = row["lifetime_hours"].as_u64().unwrap_or_default();
        Some(Test { kind, went, at: at + hours.saturating_sub(at) / 0x1_0000 * 0x1_0000 })
    };
    let minutes = |name: &str| test["polling_minutes"][name].as_u64();
    Tests {
        can: can.unwrap_or(state.is_object()),
        now: runs.then(|| 100 - state["remaining_percent"].as_u64().unwrap_or(100).min(100)),
        ended: rows.into_iter().flatten().filter_map(one).collect(),
        minutes: minutes("short").zip(minutes("extended")),
        ..Tests::default()
    }
}

fn nvme(d: &Value) -> Tests {
    let log = &d["nvme_self_test_log"];
    let one = |row: &Value| {
        let went = match row["self_test_result"]["value"].as_u64()? {
            0 => Went::Well,
            1..=4 | 8 | 9 => Went::Stopped,
            _ => Went::Broken,
        };
        let kind = match row["self_test_code"]["value"].as_u64()? {
            1 => Kind::Short,
            2 => Kind::Long,
            _ => Kind::Other,
        };
        Some(Test { kind, went, at: row["power_on_hours"].as_u64().unwrap_or_default() })
    };
    let runs = log["current_self_test_operation"]["value"].as_u64().is_some_and(|value| value != 0);
    Tests {
        can: d["nvme_optional_admin_commands"]["self_test"].as_bool().unwrap_or(log.is_object()),
        now: runs.then(|| log["current_self_test_completion_percent"].as_u64().unwrap_or_default().min(100)),
        ended: log["table"].as_array().into_iter().flatten().filter_map(one).collect(),
        ..Tests::default()
    }
}

impl Tests {
    pub fn mark(&self) -> Mark {
        match self.ended.iter().find(|t| t.went != Went::Stopped).map(|t| t.went) {
            _ if self.failing => Mark::Fail,
            Some(Went::Unreadable | Went::Broken) => Mark::Fail,
            _ => Mark::Ok,
        }
    }

    /// Where it stands, in a few words.
    pub fn state(&self) -> String {
        match (self.now, self.ended.first()) {
            _ if self.unknown => tr!("No answer"),
            _ if self.foreign => tr!("Not known"),
            _ if !self.can => tr!("Can't test itself"),
            (Some(done), _) => tr!("A test runs, {n} % done", n = done),
            (None, None) => tr!("Never tested"),
            (None, Some(last)) => match last.went {
                Went::Well => tr!("The last test went well"),
                Went::Stopped => tr!("The last test was stopped"),
                Went::Unreadable | Went::Broken => tr!("The last test found a fault"),
            },
        }
    }

    /// When the last one was.
    pub fn when(&self) -> String {
        let Some(last) = self.ended.first().filter(|_| self.now.is_none()) else { return String::new() };
        // some drives count the hours of use with 16 bits too
        match self.hours.checked_sub(last.at) {
            Some(0) => tr!("in the last hour"),
            Some(n) => trn!("{n:,} hour of use ago", "{n:,} hours of use ago", n as usize),
            None => String::new(),
        }
    }

    /// What it means, and what to do.
    pub fn about(&self) -> String {
        let mut all = vec![];
        if self.failing {
            all.push(tr!("This drive says about itself that it is failing. Back up what is on it now, and replace it soon."));
        }
        if self.unknown {
            all.push(tr!("smartctl got no answer from this drive, so it isn't known if it can test itself. Look at the list again later."));
            return all.join("\n");
        }
        if self.foreign {
            all.push(tr!(
                "Tux Crew can't read the self-tests of this kind of drive (SCSI or SAS). In a terminal: {command}",
                command = "sudo smartctl -l selftest /dev/…"
            ));
            return all.join("\n");
        }
        if !self.can {
            all.push(tr!("This drive has no self-test, or its adapter for USB doesn't pass the question on."));
            return all.join("\n");
        }
        if self.now.is_some() {
            all.push(tr!("The test runs inside the drive. You can go on using the PC, and close the app. The result stays in the drive."));
        }
        // what was stopped says nothing, so the one before that counts
        match self.ended.iter().find(|t| t.went != Went::Stopped) {
            Some(Test { went: Went::Well, kind, .. }) => all.push(match kind {
                Kind::Long => tr!("The last complete test read the whole drive and found nothing wrong."),
                _ => tr!("The last complete test found nothing wrong. It only looks at a small part. The long one reads the whole drive."),
            }),
            Some(Test { went: Went::Unreadable, .. }) => all.push(tr!(
                "The last complete test found a place that can't be read. A file can be damaged by that, and more places often follow. Back up what is on the drive now, and plan to replace it."
            )),
            Some(_) => all.push(tr!("The last complete test found a fault in the drive itself. Back up what is on it now, and replace it soon.")),
            None if self.now.is_none() => all.push(tr!("No complete test is known. The short one takes about two minutes.")),
            None => {}
        }
        if self.now.is_none() && self.ended.first().is_some_and(|t| t.went == Went::Stopped) {
            all.push(tr!(
                "The last one was stopped before it was done, for example by turning the PC off or by sleep. That says nothing about the drive."
            ));
        }
        let lines = self.ended.iter().take(5).map(|t| {
            let kind = match t.kind {
                Kind::Short => tr!("Short"),
                Kind::Long => tr!("Long"),
                Kind::Other => tr!("Another kind"),
            };
            let went = match t.went {
                Went::Well => tr!("nothing found"),
                Went::Stopped => tr!("stopped"),
                Went::Unreadable => tr!("a place that can't be read"),
                Went::Broken => tr!("a fault"),
            };
            tr!("  {kind}: {went}, after {n:,} hours of use", kind, went, n = t.at)
        });
        all.extend(lines);
        all.join("\n")
    }

    /// How long a test takes, as far as that is known.
    pub fn takes(&self, long: bool) -> String {
        match (self.minutes, long) {
            (Some((short, _)), false) => trn!("About {n} minute.", "About {n} minutes.", short.max(1) as usize),
            (Some((_, all)), true) if all >= 90 => trn!("About {n} hour.", "About {n} hours.", ((all + 30) / 60) as usize),
            (Some((_, all)), true) => trn!("About {n} minute.", "About {n} minutes.", all.max(1) as usize),
            (None, false) => tr!("About two minutes."),
            (None, true) => tr!("From ten minutes up to some hours, depending on the drive."),
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const SATA: &str = r#"{"power_on_time": {"hours": 12000}, "smart_status": {"passed": true}, "ata_smart_data": {
        "self_test": {"status": {"value": 0, "string": "completed without error", "passed": true}, "polling_minutes": {"short": 2, "extended": 460}},
        "capabilities": {"self_tests_supported": true}},
        "ata_smart_self_test_log": {"standard": {"revision": 1, "table": [
          {"type": {"value": 1, "string": "Short offline"}, "status": {"value": 32, "string": "Interrupted (host reset)"}, "lifetime_hours": 11990},
          {"type": {"value": 2, "string": "Extended offline"}, "status": {"value": 121, "string": "Completed: read failure", "passed": false}, "lifetime_hours": 11000, "lba": 77},
          {"type": {"value": 1, "string": "Short offline"}, "status": {"value": 0, "passed": true}, "lifetime_hours": 5}]}}}"#;
    pub const NVME: &str = r#"{"power_on_time": {"hours": 300}, "smart_status": {"passed": true}, "nvme_optional_admin_commands": {"value": 23, "self_test": true},
        "nvme_self_test_log": {"nsid": -1, "current_self_test_operation": {"value": 0, "string": "No self-test in progress"}, "table": [
          {"self_test_code": {"value": 2, "string": "Extended"}, "self_test_result": {"value": 0, "string": "Completed without error"}, "power_on_hours": 299}]}}"#;

    #[test]
    fn a_drive_with_a_fault() {
        let t = read(SATA);
        assert!(t.can && t.now.is_none() && t.minutes == Some((2, 460)) && t.hours == 12000);
        assert_eq!(
            t.ended.iter().map(|t| (t.kind, t.went)).collect::<Vec<_>>(),
            [(Kind::Short, Went::Stopped), (Kind::Long, Went::Unreadable), (Kind::Short, Went::Well)]
        );
        assert_eq!((t.mark(), &t.state()[..], &t.when()[..]), (Mark::Fail, "The last test was stopped", "10 hours of use ago"));
        let about = t.about();
        assert!(
            about.starts_with("The last complete test found a place that can't be read.") && about.contains("\nThe last one was stopped"),
            "{about}"
        );
        assert!(about.ends_with("  Long: a place that can't be read, after 11,000 hours of use\n  Short: nothing found, after 5 hours of use"));
        assert_eq!((t.takes(false), t.takes(true)), ("About 2 minutes.".into(), "About 8 hours.".into()));
    }

    #[test]
    fn a_drive_that_is_fine() {
        let t = read(NVME);
        assert_eq!((t.mark(), &t.state()[..], &t.when()[..]), (Mark::Ok, "The last test went well", "1 hour of use ago"));
        assert!(t.about().starts_with("The last complete test read the whole drive"));
        assert_eq!(t.takes(true), "From ten minutes up to some hours, depending on the drive.");
    }

    #[test]
    fn a_drive_that_is_old() {
        let old = |hours: &str, at: &str| read(&SATA.replace("12000", hours).replace("11990", at));
        assert_eq!(old("70000", "4460").when(), "4 hours of use ago");
        assert_eq!(old("70000", "65530").when(), "4,470 hours of use ago");
        assert!(old("70000", "4460").about().contains("Short: stopped, after 69,996 hours of use"));
        assert_eq!(old("65530", "65530").when(), "in the last hour");
        assert_eq!(old("0", "4460").when(), "");
    }

    #[test]
    fn one_that_runs_now() {
        let sata = SATA.replace(r#""value": 0, "string": "completed without error", "passed": true"#, r#""value": 249, "remaining_percent": 90"#);
        let t = read(&sata);
        assert_eq!((t.now, &t.state()[..], &t.when()[..]), (Some(10), "A test runs, 10 % done", ""));
        assert!(t.about().starts_with("The test runs inside the drive."));
        let running = r#""current_self_test_completion_percent": 35, "current_self_test_operation": {"value": 1"#;
        assert_eq!(read(&NVME.replace(r#""current_self_test_operation": {"value": 0"#, running)).now, Some(35));
    }

    #[test]
    fn drives_that_can_not() {
        for report in ["", "[]", r#"{"smartctl": {"exit_status": 1}}"#, r#"{"smartctl": {"exit_status": 2}}"#] {
            let t = read(report);
            assert!(!t.can && t.state() == "No answer" && t.about().starts_with("smartctl got no answer"), "{report}");
        }
        for report in [r#"{"smartctl": {"exit_status": 4}}"#, &NVME.replace(r#""self_test": true"#, r#""self_test": false"#)] {
            let t = read(report);
            assert!(!t.can && t.state() == "Can't test itself" && t.about().contains("no self-test"), "{report}");
        }
        let failing = read(r#"{"smart_status": {"passed": false}}"#);
        assert!(failing.mark() == Mark::Fail && failing.about().starts_with("This drive says about itself"));
        let new = read(r#"{"nvme_optional_admin_commands": {"self_test": true}, "nvme_self_test_log": {"table": []}}"#);
        assert!(new.can && new.state() == "Never tested" && new.about().starts_with("No complete test is known."));
    }
}
