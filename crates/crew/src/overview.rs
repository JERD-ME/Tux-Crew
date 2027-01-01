// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The lines of the check-up that sum up what other pages know in full: protection, temperatures, and how long the start took.

use crate::alerts::{self, Limits, Reading};
use crate::dashboard::{self, Pace};
use crate::looks::is_problem;
use crate::pc::Pc;
use crate::report::Report;
use crate::step::Mark;
use crate::system::System;
use crate::{checks::Check, live, startup, tr};

/// From here on, a start is long enough to look at what takes the time.
const LONG_START: f64 = 90.0;
/// A disk or a processor this close to its limit is worth a word (°C).
const NEAR: f64 = 5.0;

pub fn checks() -> Vec<(String, Check)> {
    vec![
        (tr!("Security"), |pc, system| Some(safety(pc, system))),
        (tr!("Temperatures"), |pc, _| heat(&alerts::temperatures(pc), &Limits::usual(pc))),
        (tr!("Startup time"), |pc, _| start(&startup::times(pc).ok()?)),
    ]
}

/// The dashboard of the page Security in one line. The updates have a line of their own here.
fn safety(pc: &Pc, system: &System) -> Report {
    told(&dashboard::checks(Pace::Now).into_iter().flat_map(|look| (look.run)(pc, system)).collect::<Vec<_>>())
}

fn told(all: &[Report]) -> Report {
    let details: Vec<String> = all.iter().map(|r| format!("{}: {}", r.title, r.summary)).collect();
    let mut worth: Vec<&Report> = all.iter().filter(|r| is_problem(r)).collect();
    worth.sort_by_key(|r| r.status != Mark::Fail);
    let worst = if worth.first().is_some_and(|r| r.status == Mark::Fail) { Mark::Fail } else { Mark::Warn };
    let worth: Vec<&str> = worth.iter().map(|r| r.title.as_str()).collect();
    let open: Vec<&str> = all.iter().filter(|r| r.unknown).map(|r| r.title.as_str()).collect();
    let report = match () {
        () if !worth.is_empty() => Report::new(tr!("Security"), worst, tr!("Worth a look: {names}", names = worth.join(", "))),
        () if !open.is_empty() => Report::unknown(tr!("Security"), tr!("Not everything could be checked: {names}", names = open.join(", "))),
        () => {
            let (mark, words) = dashboard::state(&all.iter().collect::<Vec<_>>());
            Report::new(tr!("Security"), mark.unwrap_or(Mark::Info), words)
        }
    };
    report.details(details.join("\n")).go("SECURITY CHECK")
}

/// None: nothing here can be measured.
fn heat(found: &[Reading], limits: &Limits) -> Option<Report> {
    let hot: Vec<&Reading> = found.iter().filter(|r| r.value >= limits.of(r.part) as f64 - NEAR).collect();
    let words = |all: &[&Reading]| all.iter().map(|r| format!("{} {:.0} °C", r.name, r.value)).collect::<Vec<_>>().join(", ");
    let (mark, summary) = match (found.is_empty(), hot.is_empty()) {
        (true, _) => return None,
        (_, true) => (Mark::Ok, words(&found.iter().collect::<Vec<_>>())),
        _ => (Mark::Warn, tr!("Very hot: {list}. Is a fan standing still, or something blocking the air?", list = words(&hot))),
    };
    let lines: Vec<String> = found
        .iter()
        .map(|r| tr!("{name}: {value} °C, too hot from {limit} °C", name = r.name, value = format!("{:.0}", r.value), limit = limits.of(r.part)))
        .collect();
    Some(Report::new(tr!("Temperatures"), mark, summary).details(lines.join("\n")).go_view("SYSTEM INFO", 1, tr!("Live sensors")))
}

fn start(times: &startup::Report) -> Option<Report> {
    let total = times.total();
    if total <= 0.0 {
        return None;
    }
    let mut lines: Vec<String> = times.phases.iter().map(|p| format!("{}: {}", p.name, live::minutes(p.seconds))).collect();
    if !times.held.is_empty() {
        lines.push(String::new());
        lines.push(tr!("The login screen waited for:"));
        lines.extend(times.held.iter().take(5).map(|s| format!("  {}: {}", s.title, live::minutes(s.seconds))));
    }
    let time = live::minutes(total);
    let (mark, summary) = if total > LONG_START {
        (Mark::Info, tr!("The last start took {time}. That is long", time))
    } else {
        (Mark::Ok, tr!("The last start took {time}", time))
    };
    Some(Report::new(tr!("Startup time"), mark, summary).details(lines.join("\n")).go("STARTUP"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alerts::Part;
    use crate::startup::{Phase, Slow};

    const LIMITS: Limits = Limits { cpu: 95, gpu: 90, ssd: 75 };

    fn reading(part: Part, name: &str, value: f64) -> Reading {
        Reading { part, name: name.into(), value }
    }

    #[test]
    fn temperatures() {
        assert!(heat(&[], &LIMITS).is_none());
        let cool = [reading(Part::Cpu, "Processor", 51.6), reading(Part::Ssd, "SSD", 40.0)];
        let r = heat(&cool, &LIMITS).unwrap();
        assert_eq!((r.status, r.summary.as_str()), (Mark::Ok, "Processor 52 °C, SSD 40 °C"));
        assert_eq!(r.details.lines().next(), Some("Processor: 52 °C, too hot from 95 °C"));
        let r = heat(&[cool[0].clone(), reading(Part::Ssd, "SSD", 71.0)], &LIMITS).unwrap();
        assert!(r.status == Mark::Warn && r.summary.starts_with("Very hot: SSD 71 °C."));
    }

    #[test]
    fn the_start() {
        let phase = |seconds| Phase { name: "Kernel".into(), seconds, about: String::new() };
        let slow = Slow { unit: "x.service".into(), title: "Waits for the network".into(), seconds: 31.0, why: String::new() };
        let r = start(&startup::Report { phases: vec![phase(4.0), phase(20.0)], ..Default::default() }).unwrap();
        assert_eq!((r.status, r.summary.as_str()), (Mark::Ok, "The last start took 24 s"));
        let r = start(&startup::Report { phases: vec![phase(100.0)], held: vec![slow], ..Default::default() }).unwrap();
        assert!(r.status == Mark::Info && r.details.ends_with("  Waits for the network: 31 s"));
        assert!(start(&startup::Report::default()).is_none());
    }

    #[test]
    fn protection_in_one_line() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).programs(&[]);
        let r = safety(&pc, &System::default());
        assert!(r.details.lines().count() > 3 && r.go.is_some(), "{r:?}");
        assert!(!r.details.contains("Security updates"));
        assert!(r.unknown && r.summary.contains("Firewall"), "{r:?}"); // nothing answered, so nothing is fine
        // the worst comes first, and isn't made smaller
        let pc = Pc::pretend(folder.path()).answers(|cmd| (cmd[0] == "systemctl").then(|| (0, String::new())));
        pc.put("/run/systemd/system/x", "");
        pc.put("/etc/tux-crew/realtime.conf", "OnAccessIncludePath /srv\n");
        pc.put("/srv/virus", "x");
        pc.put(crate::realtime::LOG, format!("{}: Win.Test FOUND\n", pc.path("/srv/virus").display()));
        let pc = pc.clone().programs(&[("clamscan", 0, ""), ("systemctl", 0, "")]);
        let r = safety(&pc, &System::default());
        assert!(r.status == Mark::Fail && r.summary.starts_with("Worth a look: Files as they are opened"), "{r:?}");
        // a tool that is here and off covers nothing
        let (ok, off) = (Report::new("Firewall", Mark::Ok, "On"), Report::gap("fail2ban", "fail2ban is installed, but off."));
        let r = told(&[ok, off]);
        assert_eq!((r.status, r.summary.as_str()), (Mark::Info, "Nothing found, 1 thing not covered"));
    }
}
