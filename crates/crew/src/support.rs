// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Until when this version of the system gets security updates.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::pc::Pc;
use crate::report::Report;
use crate::step::Mark;
use crate::system::os_release;
use crate::{text, tr, trn};

/// From how many days before the end it is worth a warning.
const SOON: i64 = 60;

#[derive(Debug, Clone, PartialEq)]
pub struct Support {
    /// The last day, such as "2027-12-08".
    pub until: String,
    /// The day on which the first team handed over to another one, which only looks after the most important parts.
    pub handed_over: Option<String>,
}

/// What isn't written in the systems themselves: the system, its version, the last day, and the last day of the longer support.
/// From the pages of the projects, looked up in December 2026.
const KNOWN: [(&str, &str, &str, &str); 10] = [
    ("debian", "11", "2024-08-14", "2026-08-31"),
    ("debian", "12", "2026-07-11", "2028-06-30"),
    ("debian", "13", "2028-08-09", "2030-06-30"),
    ("opensuse-leap", "15", "2026-04-30", ""),
    ("opensuse-leap", "16.0", "2027-10-31", ""),
    ("linuxmint", "6", "2026-01-01", ""),
    ("linuxmint", "20", "2025-04-30", ""),
    ("linuxmint", "21", "2027-04-30", ""),
    ("linuxmint", "22", "2029-04-30", ""),
    ("linuxmint", "27", "2031-04-30", ""),
];

/// The Ubuntu that others are built on.
pub const BASES: [(&str, &str); 4] = [("focal", "20.04"), ("jammy", "22.04"), ("noble", "24.04"), ("resolute", "26.04")];

fn is_date(text: &str) -> bool {
    text.len() == 10 && text.bytes().enumerate().all(|(n, b)| if n == 4 || n == 7 { b == b'-' } else { b.is_ascii_digit() })
}

/// None: the system never ends, such as Arch, or doesn't say.
pub fn of(pc: &Pc) -> Option<Support> {
    let release = os_release(pc);
    let word = |name: &str| release.get(name).map_or("", String::as_str);
    let until = |until: String| Some(Support { until, handed_over: None });
    let (id, version) = (word("ID"), word("VERSION_ID"));
    if is_date(word("SUPPORT_END")) {
        return until(word("SUPPORT_END").into());
    }
    if let Some(found) = listed(pc, id, version) {
        return Some(found);
    }
    let fits = |known: &str| version == known || version.strip_prefix(known).is_some_and(|rest| rest.starts_with('.'));
    if let Some((_, _, first, long)) = KNOWN.iter().find(|(name, known, ..)| *name == id && fits(known)) {
        return Some(if long.is_empty() {
            Support { until: first.to_string(), handed_over: None }
        } else {
            Support { until: long.to_string(), handed_over: Some(first.to_string()) }
        });
    }
    if id == "ubuntu" {
        return ubuntu(version, has_pro(pc)).and_then(until);
    }
    let base = BASES.iter().find(|(name, _)| *name == word("UBUNTU_CODENAME"))?;
    ubuntu(base.1, false).and_then(until)
}

/// Does this PC get the updates of Ubuntu Pro for the system itself? Its program writes that down, for everybody to read.
fn has_pro(pc: &Pc) -> bool {
    let Some(all) = pc.read("/var/lib/ubuntu-advantage/status.json").and_then(|text| serde_json::from_str::<Value>(&text).ok()) else { return false };
    let on = |one: &Value| one["name"] == "esm-infra" && one["status"] == "enabled";
    all["attached"] == true && all["services"].as_array().is_some_and(|services| services.iter().any(on))
}

/// Versions of April in even years get updates for five years, all others for nine months. pro: the five years are ten.
fn ubuntu(version: &str, pro: bool) -> Option<String> {
    let (year, month) = version.split_once('.')?;
    let (year, month): (i32, i32) = (year.parse().ok()?, month.parse().ok()?);
    let after = match year % 2 == 0 && month == 4 {
        true if pro => 120,
        true => 60,
        false => 9,
    };
    let months = year * 12 + month - 1 + after;
    let last = match months % 12 + 1 {
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    Some(format!("{}-{:02}-{last}", 2000 + months / 12, months % 12 + 1))
}

/// Debian and Ubuntu have a list of all their versions, in a package that most of them have.
fn listed(pc: &Pc, id: &str, version: &str) -> Option<Support> {
    if !matches!(id, "debian" | "ubuntu") || version.is_empty() {
        return None;
    }
    let all = pc.read(format!("/usr/share/distro-info/{id}.csv"))?;
    let mut lines = all.lines();
    let names: Vec<&str> = lines.next()?.split(',').collect();
    let row =
        |line: &str| names.iter().zip(line.split(',')).map(|(name, value)| (name.to_string(), value.trim().to_string())).collect::<BTreeMap<_, _>>();
    let found = lines.map(row).find(|row| row.get("version").is_some_and(|v| v.split(' ').next() == Some(version)))?;
    let day = |name: &str| found.get(name).filter(|day| is_date(day)).cloned();
    let first = day("eol")?;
    if let Some(until) = day("eol-esm").filter(|_| id == "ubuntu" && has_pro(pc)) {
        return Some(Support { until, handed_over: None });
    }
    Some(match day("eol-lts") {
        Some(long) => Support { until: long, handed_over: Some(first) },
        None => Support { until: first, handed_over: None },
    })
}

/// How many days are left. Below zero: it is over.
fn left(pc: &Pc, day: &str) -> i64 {
    let number = |from: usize, to: usize| day.get(from..to).and_then(|n| n.parse().ok()).unwrap_or(1);
    let end = text::moment(number(0, 4), number(5, 7), number(8, 10), 23, 59, 59);
    ((end - pc.now()) / 86400.0).floor() as i64
}

/// Says that it is over, if so.
pub fn over(pc: &Pc) -> Option<String> {
    let until = of(pc)?.until;
    (left(pc, &until) < 0).then(|| tr!("This version of the system gets no security updates any more, since {until}", until))
}

/// Adds it to the report about the system.
pub fn judge(pc: &Pc, report: Report) -> Report {
    let Some(support) = of(pc) else { return report };
    let until = support.until.clone();
    let days = left(pc, &until);
    let mut line = tr!("Security updates until {until}", until);
    if let Some(first) = support.handed_over.as_ref().filter(|first| left(pc, first) < 0) {
        line += &format!("\n{}", tr!("Since {first}, a smaller team looks after it, and only after the most important parts.", first));
    }
    let what = tr!("Upgrade to its next version, and make a backup first. This app doesn't do that: follow the instructions of your distribution.");
    let (mark, summary) = match days {
        ..0 => (Mark::Fail, over(pc).unwrap_or_default()),
        0..=SOON => (
            Mark::Warn,
            trn!(
                "This version of the system only gets security updates for {n} more day",
                "This version of the system only gets security updates for {n} more days",
                days.max(1)
            ),
        ),
        _ => (report.status, report.summary.clone()),
    };
    if days <= SOON {
        // the other reason still has to be read somewhere
        let before = if report.status == Mark::Ok { String::new() } else { format!("{}\n", report.summary) };
        line = format!("{line}\n{what}\n{before}").trim_end().to_string();
    }
    let details = format!("{}\n{line}", report.details);
    Report { status: mark, summary, ..report }.details(details)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::cleanup::made_up::Home;

    fn end(release: &str) -> Option<String> {
        let home = Home::new();
        home.pc.put("/etc/os-release", release);
        of(&home.pc).map(|s| s.until)
    }

    #[test]
    fn until_when() {
        for (release, until) in [
            ("ID=fedora\nVERSION_ID=45\nSUPPORT_END=2027-12-08", "2027-12-08"),
            ("ID=ubuntu\nVERSION_ID=\"24.04\"", "2029-04-30"),
            ("ID=ubuntu\nVERSION_ID=\"26.10\"", "2027-07-31"),
            ("ID=ubuntu\nVERSION_ID=\"25.04\"", "2026-01-31"),
            ("ID=debian\nVERSION_ID=\"12\"", "2028-06-30"),
            ("ID=opensuse-leap\nVERSION_ID=\"15.6\"", "2026-04-30"),
            ("ID=linuxmint\nVERSION_ID=\"22.3\"\nUBUNTU_CODENAME=noble", "2029-04-30"),
            ("ID=zorin\nVERSION_ID=\"17\"\nUBUNTU_CODENAME=jammy", "2027-04-30"),
        ] {
            assert_eq!(end(release).as_deref(), Some(until), "{release}");
        }
        for release in [
            "ID=arch",
            "ID=opensuse-tumbleweed\nVERSION_ID=\"20261220\"",
            "ID=debian",
            "ID=fedora\nSUPPORT_END=soon",
            "ID=opensuse-leap\nVERSION_ID=\"16.1\"",
        ] {
            assert_eq!(end(release), None, "{release}");
        }
    }

    #[test]
    fn the_list_of_the_system_wins() {
        let home = Home::new();
        home.pc.put("/etc/os-release", "ID=ubuntu\nVERSION_ID=\"24.04\"");
        home.pc.put("/usr/share/distro-info/ubuntu.csv", "version,codename,series,created,release,eol,eol-server,eol-esm\n24.04 LTS,Noble,noble,2023-10-12,2024-04-25,2029-05-31,2029-05-31,2034-04-25\n");
        assert_eq!(of(&home.pc).unwrap().until, "2029-05-31");
        // Ubuntu Pro goes on for years, when it is turned on for this PC
        let pro = |attached: bool, status: &str| {
            let service = format!("{{\"name\": \"esm-infra\", \"available\": \"yes\", \"status\": \"{status}\"}}");
            home.pc.put(
                "/var/lib/ubuntu-advantage/status.json",
                format!("{{\"attached\": {attached}, \"services\": [{{\"name\": \"livepatch\", \"status\": \"disabled\"}}, {service}]}}"),
            );
            of(&home.pc).unwrap()
        };
        assert_eq!(pro(true, "enabled"), Support { until: "2034-04-25".into(), handed_over: None });
        assert_eq!([pro(false, "enabled").until, pro(true, "disabled").until], ["2029-05-31"; 2]);
        fs::remove_file(home.pc.path("/usr/share/distro-info/ubuntu.csv")).unwrap();
        assert_eq!([pro(true, "enabled").until, pro(true, "disabled").until], ["2034-04-30", "2029-04-30"]);
        home.pc.put("/etc/os-release", "ID=ubuntu\nVERSION_ID=\"25.10\"");
        assert_eq!(pro(true, "enabled").until, "2026-07-31"); // only for those with five years
    }

    #[test]
    fn what_the_check_up_says() {
        let home = Home::new();
        home.pc.put("/etc/os-release", "ID=debian\nVERSION_ID=\"12\"");
        let at = |year, month, day, mark| {
            judge(&home.pc.clone().at(text::moment(year, month, day, 12, 0, 0)), Report::new("System", mark, "fine").details("a"))
        };
        let now = at(2026, 1, 5, Mark::Ok);
        assert_eq!((now.status, now.summary.as_str(), now.details.as_str()), (Mark::Ok, "fine", "a\nSecurity updates until 2028-06-30"));
        assert!(at(2026, 12, 25, Mark::Ok).details.contains("Since 2026-07-11, a smaller team looks after it"));
        let soon = at(2028, 6, 20, Mark::Warn);
        assert_eq!((soon.status, soon.summary.as_str()), (Mark::Warn, "This version of the system only gets security updates for 10 more days"));
        assert!(soon.details.ends_with("your distribution.\nfine"));
        assert_eq!(at(2028, 7, 1, Mark::Ok).status, Mark::Fail);
    }
}
