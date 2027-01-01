// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the admin helper counts for each program on the network, and the lines with which it tells the app.

use std::collections::HashMap;

/// The action: begins to count when nothing is counted yet, and says what there is so far.
pub const COUNT: &str = "network-use";

/// Bytes, with the headers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Flow {
    pub received: u64,
    pub sent: u64,
}

impl Flow {
    pub fn add(&mut self, other: Flow) {
        self.received += other.received;
        self.sent += other.sent;
    }

    pub fn total(&self) -> u64 {
        self.received + self.sent
    }
}

/// All since the counting began.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// When it began, and when this was said, in thousandths of a second of the helper's own clock.
    pub since: u64,
    pub at: u64,
    /// Packets that came too fast to be looked at.
    pub lost: u64,
    /// By the process and when it started, in clock ticks after the PC did.
    pub programs: HashMap<(i32, u64), Flow>,
    /// Of no program that can be seen from here: passed on for others, or sent by Linux itself.
    pub nobody: Flow,
}

impl Report {
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!("counted {} {} {} {} {}", self.since, self.at, self.lost, self.nobody.received, self.nobody.sent)];
        lines.extend(self.programs.iter().map(|((pid, started), flow)| format!("{pid} {started} {} {}", flow.received, flow.sent)));
        lines[1..].sort();
        lines
    }

    pub fn read<'a>(lines: impl IntoIterator<Item = &'a str>) -> Option<Report> {
        let mut lines = lines.into_iter();
        let numbers = |text: &str| text.split_whitespace().map(|word| word.parse::<u64>().ok()).collect::<Option<Vec<u64>>>();
        let [since, at, lost, received, sent] = numbers(lines.next()?.strip_prefix("counted ")?)?[..] else { return None };
        let mut programs = HashMap::new();
        for line in lines {
            let [pid, started, received, sent] = numbers(line)?[..] else { return None };
            programs.insert((pid.try_into().ok()?, started), Flow { received, sent });
        }
        Some(Report { since, at, lost, programs, nobody: Flow { received, sent } })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_said_can_be_read() {
        let programs = HashMap::from([((40, 7), Flow { received: 5, sent: 6 }), ((9, 3), Flow { received: 1, sent: 0 })]);
        let report = Report { since: 100, at: 350, lost: 2, programs, nobody: Flow { received: 8, sent: 9 } };
        let lines = report.lines();
        assert_eq!(lines, ["counted 100 350 2 8 9", "40 7 5 6", "9 3 1 0"]);
        assert_eq!(Report::read(lines.iter().map(String::as_str)), Some(report));
        for other in [
            vec![],
            vec!["Unknown action."],
            vec!["counted 1 2 3"],
            vec!["counted 1 2 3 4 5", "x 1 2 3"],
            vec!["counted 1 2 3 4 5", "99999999999 1 2 3"],
        ] {
            assert_eq!(Report::read(other), None);
        }
    }
}
