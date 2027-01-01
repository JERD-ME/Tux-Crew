// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! How well the firmware of the PC is protected, as fwupd sees it: it compares the settings of the processor, the mainboard and the kernel with what
//! keeps an attacker out below the system. It only looks. The texts come from fwupd, in English.

use serde_json::Value;

use crate::pc::Pc;
use crate::tr;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Point {
    pub id: String,
    pub name: String,
    pub text: String,
    /// None: it is about the system that runs, not about the hardware.
    pub level: Option<u8>,
    /// None: the PC doesn't say.
    pub good: Option<bool>,
    /// What it is, and what it should be, in fwupd's words, such as "not-enabled".
    pub is: String,
    pub wanted: String,
    pub website: String,
    /// The setup of the PC, which opens with a key at its start, has a setting for it.
    pub in_setup: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    /// From 0 (nothing) to 5. None: fwupd can't tell for this PC.
    pub level: Option<u8>,
    /// Something about the running system takes away from it.
    pub weakened: bool,
    pub points: Vec<Point>,
}

impl Report {
    /// The PC doesn't say how it stands there.
    pub fn unknown(&self) -> usize {
        self.points.iter().filter(|point| point.good.is_none()).count()
    }

    pub fn bad(&self) -> impl Iterator<Item = &Point> {
        self.points.iter().filter(|point| point.good == Some(false))
    }
}

pub fn any(pc: &Pc) -> bool {
    pc.have("fwupdmgr")
}

/// "HSI:1! (v2.0.20)" or "HSI:INVALID:missing-data (v2.0.20)"
fn level(text: &str) -> (Option<u8>, bool) {
    let Some((_, rest)) = text.split_once("HSI:") else { return (None, false) };
    let word = rest.split([' ', '"']).next().unwrap_or_default();
    (word.trim_end_matches('!').parse().ok().filter(|level| *level <= 5), word.ends_with('!'))
}

fn read(json: &str) -> Option<Vec<Point>> {
    let all: Value = serde_json::from_str(json).ok()?;
    let points = all["SecurityAttributes"].as_array()?.iter().filter_map(|one| {
        let text = |name: &str| one[name].as_str().unwrap_or_default().to_string();
        let flags: Vec<&str> = one["Flags"].as_array().map(|flags| flags.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let has = |flag: &str| flags.contains(&flag);
        if has("obsoleted") {
            return None; // another point says the same
        }
        // without a level, a point can still be about hardware that this PC doesn't have
        let good = if has("success") { Some(true) } else { (!has("missing-data")).then_some(false) };
        let known = one["HsiLevel"].as_u64().map(|level| level.min(9) as u8);
        let title = [text("Summary"), text("Name"), text("AppstreamId")].into_iter().find(|text| !text.is_empty())?;
        Some(Point {
            id: text("AppstreamId"),
            name: title,
            text: text("Description"),
            level: known.filter(|_| !has("runtime-issue")),
            good,
            is: text("HsiResult"),
            wanted: text("HsiResultSuccess"),
            website: Some(text("Uri")).filter(|uri| uri.starts_with("https://")).unwrap_or_default(),
            in_setup: has("action-config-fw"),
        })
    });
    Some(points.collect())
}

/// Err: why there is no answer.
pub fn look(pc: &Pc) -> Result<Report, String> {
    let said = pc.ask(60.0, &[], ["fwupdmgr", "security", "--json", "--no-metadata-check"]);
    let Some(mut points) = read(&said.out).filter(|points| !points.is_empty()) else {
        let why: Option<Value> = serde_json::from_str(&said.out).ok();
        let why = why.and_then(|why| Some(why["Error"]["Message"].as_str()?.to_string())).filter(|why| !why.is_empty());
        let why = why.or_else(|| said.errors.lines().rev().find(|line| !line.trim().is_empty()).map(String::from));
        return Err(match why {
            Some(why) => tr!("fwupd can't tell: {why}", why = why.trim()),
            None => tr!("fwupd didn't answer."),
        });
    };
    points.sort_by_key(|point| (point.good != Some(false), point.good.is_some(), point.level.unwrap_or(9), point.name.clone()));
    let whole = pc.ask(20.0, &[], ["busctl", "get-property", "org.freedesktop.fwupd", "/", "org.freedesktop.fwupd", "HostSecurityId"]);
    let (level, weakened) = level(&whole.out);
    Ok(Report { level, weakened, points })
}

/// What a level means, in one line.
pub fn meaning(level: Option<u8>) -> String {
    match level {
        None => tr!("fwupd can't rate this PC, because something doesn't answer. The single points still count."),
        Some(0) => tr!("Level 0 of 5: the firmware is hardly protected."),
        Some(1) => tr!("Level 1 of 5: the most important protections are on."),
        Some(2) => tr!("Level 2 of 5: also protected against rarer attacks on the firmware."),
        Some(3) => tr!("Level 3 of 5: well protected, also against attackers with the PC in their hands."),
        Some(n) => tr!("Level {n} of 5: very well protected.", n = n),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAID: &str = r#"{"SecurityAttributes": [
{"AppstreamId": "org.fwupd.hsi.Kernel.Swap", "HsiResult": "not-enabled", "HsiResultSuccess": "encrypted", "Summary": "Linux Swap", "Description": "Text.", "Uri": "https://fwupd.github.io/x", "Flags": ["success", "runtime-issue"]},
{"AppstreamId": "org.fwupd.hsi.Kernel.Lockdown", "Summary": "Lockdown", "HsiResultSuccess": "enabled", "Flags": ["missing-data", "runtime-issue"]},
{"AppstreamId": "org.fwupd.hsi.Spi.Bioswe", "HsiLevel": 1, "HsiResult": "enabled", "HsiResultSuccess": "not-enabled", "Name": "SPI write", "Uri": "http://x", "Flags": ["action-config-fw"]},
{"AppstreamId": "old", "HsiLevel": 1, "Name": "Old", "Flags": ["obsoleted"]}]}"#;

    #[test]
    fn a_report() {
        let dir = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(dir.path()).programs(&[("fwupdmgr", 0, SAID), ("busctl", 0, "s \"HSI:0! (v2.0.20)\"\n")]);
        let report = look(&pc).unwrap();
        assert_eq!((report.level, report.weakened, report.points.len(), report.bad().count()), (Some(0), true, 3, 1));
        assert_eq!(
            report.points.iter().map(|one| (one.name.as_str(), one.good)).collect::<Vec<_>>(),
            [("SPI write", Some(false)), ("Lockdown", None), ("Linux Swap", Some(true))]
        );
        assert!(report.points[0].in_setup && report.points[0].website.is_empty() && report.points[0].level == Some(1));
        assert_eq!(
            [level("s \"HSI:INVALID:missing-data (v2.0.20)\""), level("s \"HSI:3 (v2.0.20)\""), level("")],
            [(None, false), (Some(3), false), (None, false)]
        );
    }

    #[test]
    fn no_answer() {
        let dir = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(dir.path()).programs(&[("fwupdmgr", 1, "{\"Error\": {\"Message\": \"HSI unavailable for unprivileged hypervisor\"}}")]);
        assert_eq!(look(&pc).unwrap_err(), "fwupd can't tell: HSI unavailable for unprivileged hypervisor");
        assert_eq!(look(&Pc::pretend(dir.path()).programs(&[("fwupdmgr", 1, "")])).unwrap_err(), "fwupd didn't answer.");
    }
}
