// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The network use of each program, from what the admin helper has counted.

use std::collections::HashMap;

pub use crew_base::traffic::{COUNT, Flow, Report};

use crate::tasks::{Id, Task};

const MB: f64 = 1e6;

/// Megabytes per second.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Speed {
    pub receiving: f64,
    pub sending: f64,
}

impl Speed {
    fn of(before: Flow, now: Flow, seconds: f64) -> Speed {
        let one = |before: u64, now: u64| now.saturating_sub(before) as f64 / MB / seconds;
        Speed { receiving: one(before.received, now.received), sending: one(before.sent, now.sent) }
    }

    pub fn total(&self) -> f64 {
        self.receiving + self.sending
    }

    pub fn with(self, other: Speed) -> Speed {
        Speed { receiving: self.receiving + other.receiving, sending: self.sending + other.sending }
    }
}

/// "1.2", and "0.02" for what is so little that it would look like nothing.
pub fn pace(megabytes: f64) -> String {
    match megabytes {
        0.0..0.095 => format!("{megabytes:.2}"),
        _ => format!("{megabytes:.1}"),
    }
}

/// What is known about all programs at this moment.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Use {
    speeds: HashMap<Id, Speed>,
    totals: HashMap<Id, Flow>,
    /// Of no program of this PC: containers, virtual machines, VPNs.
    pub nobody: Speed,
    /// Seconds since the counting began.
    pub time: f64,
    /// Packets that weren't counted.
    pub lost: u64,
}

impl Use {
    /// Tells each program what it uses.
    pub fn tell(&self, tasks: &mut [Task]) {
        tasks.iter_mut().for_each(|t| t.net = Some(self.speeds.get(&t.id()).copied().unwrap_or_default()));
    }

    /// All that these have sent and received.
    pub fn total(&self, tasks: &[Task]) -> Flow {
        let mut all = Flow::default();
        tasks.iter().filter_map(|t| self.totals.get(&t.id())).for_each(|flow| all.add(*flow));
        all
    }
}

/// Speeds are what has changed between two reports.
#[derive(Debug, Default)]
pub struct Meter {
    before: Option<Report>,
}

impl Meter {
    /// None: that was no report, or the first one since the counting began.
    pub fn take<'a>(&mut self, lines: impl IntoIterator<Item = &'a str>) -> Option<Use> {
        let now = Report::read(lines);
        let before = std::mem::replace(&mut self.before, now.clone());
        let (now, before) = (now?, before?);
        let seconds = now.at.checked_sub(before.at).filter(|gap| *gap > 0 && now.since == before.since)? as f64 / 1000.0;
        let was = |id: &Id| before.programs.get(id).copied().unwrap_or_default();
        Some(Use {
            speeds: now.programs.iter().map(|(id, flow)| (*id, Speed::of(was(id), *flow, seconds))).collect(),
            nobody: Speed::of(before.nobody, now.nobody, seconds),
            time: now.at.saturating_sub(now.since) as f64 / 1000.0,
            lost: now.lost,
            totals: now.programs,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speeds_are_what_changed() {
        let mut meter = Meter::default();
        assert_eq!(meter.take(["counted 1000 1000 0 0 0"]), None, "there is nothing to compare it with");
        let used = meter.take(["counted 1000 3000 0 4000000 0", "40 7 6000000 1000000"]).unwrap();
        assert_eq!((used.nobody, used.time, used.lost), (Speed { receiving: 2.0, sending: 0.0 }, 2.0, 0));
        let mut tasks = [Task { pid: 40, started: 7, ..Task::default() }, Task { pid: 40, started: 8, ..Task::default() }];
        used.tell(&mut tasks);
        assert_eq!(tasks[0].net, Some(Speed { receiving: 3.0, sending: 0.5 }));
        assert_eq!(tasks[1].net, Some(Speed::default()), "another one with the same number");
        assert_eq!(used.total(&tasks), Flow { received: 6_000_000, sent: 1_000_000 });
        let used = meter.take(["counted 1000 3500 9 4000000 0", "40 7 6000000 1500000"]).unwrap();
        used.tell(&mut tasks);
        assert_eq!((tasks[0].net, used.lost), (Some(Speed { receiving: 0.0, sending: 1.0 }), 9));
        assert_eq!(meter.take(["counted 9000 9001 0 0 0"]), None, "it began again");
        assert_eq!(meter.take(["counted 9000 9001 0 0 0"]), None, "no time has passed");
        assert_eq!(meter.take(["Unknown action."]), None);
        assert_eq!(meter.take(["counted 9000 9900 0 0 0"]), None);
        assert!(meter.take(["counted 9000 9901 0 0 0"]).is_some());
    }

    #[test]
    fn little_is_not_nothing() {
        assert_eq!([0.0, 0.004, 0.02, 0.094, 0.095, 1.26, 120.0].map(pace), ["0.00", "0.00", "0.02", "0.09", "0.1", "1.3", "120.0"]);
    }
}
