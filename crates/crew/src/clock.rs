// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The clock of the PC: its time zone, and who sets it over the network.

use crate::odd;
use crate::pc::Pc;
use crate::system::has_systemd;
use crate::tr;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Clock {
    /// Such as "America/Chicago".
    pub zone: String,
    /// Is it set over the network? None: nobody here could.
    pub ntp: Option<bool>,
    /// Was it set, so that it is right?
    pub right: bool,
    /// The clock of the mainboard runs on local time, as Windows does it.
    pub local: bool,
    /// Can it be changed here?
    pub can: bool,
}

/// Somewhere the time comes from.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Source {
    pub name: String,
    pub state: String,
    /// The one that is used right now.
    pub used: bool,
    /// Couldn't be reached.
    pub lost: bool,
}

/// The part of the window that shows it.
const HERE: &[&str] = &["DATE & TIME"];

fn rows(out: &str) -> impl Fn(&str) -> String + '_ {
    move |key| out.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix('=')).unwrap_or_default().trim().to_string()
}

pub fn read(pc: &Pc) -> Clock {
    if has_systemd(pc) && pc.have("timedatectl") {
        let read = |out: &str| (!rows(out)("Timezone").is_empty()).then(|| out.to_string());
        if let Some(out) = odd::ask(pc, HERE, 15.0, &["timedatectl", "show"], read) {
            let get = rows(&out);
            let ntp = (get("CanNTP") == "yes").then(|| get("NTP") == "yes");
            return Clock { zone: get("Timezone"), ntp, right: get("NTPSynchronized") == "yes", local: get("LocalRTC") == "yes", can: true };
        }
    }
    let link = std::fs::read_link(pc.path("/etc/localtime")).map(|to| to.to_string_lossy().into_owned()).unwrap_or_default();
    let zone = match link.split_once("zoneinfo/") {
        Some((_, zone)) => zone.to_string(),
        None => pc.word("/etc/timezone"),
    };
    Clock { zone, ..Clock::default() }
}

/// Seconds, as people read them: "0.4 ms".
fn off(seconds: &str) -> Option<String> {
    let ms = seconds.parse::<f64>().ok()?.abs() * 1000.0;
    Some(if ms < 1000.0 { format!("{ms:.1} ms") } else { format!("{:.1} s", ms / 1000.0) })
}

/// How far the clock can be off at most. That is what chrony still corrects, and what it can't know because of the way to the time server.
pub fn drift(pc: &Pc) -> Option<String> {
    let read = |out: &str| {
        let cells: Vec<&str> = out.split(',').collect();
        let number = |at: usize| cells.get(at)?.parse::<f64>().ok().map(f64::abs);
        let away = off(&(number(4)? + number(11)? + number(10)? / 2.0).to_string())?;
        Some((!cells.get(13)?.starts_with("Not")).then_some(away))
    };
    pc.have("chronyc").then(|| odd::ask(pc, HERE, 10.0, &["chronyc", "-n", "-c", "tracking"], read))??
}

pub fn sources(pc: &Pc) -> Vec<Source> {
    let mut all = vec![];
    if pc.have("chronyc") {
        let read = |out: &str| odd::some_of(out, out.lines().filter_map(chrony).collect());
        // -N: the names from its settings, which chrony 4 and newer know. Otherwise only the addresses: it would look up a name for each, every time
        let names = pc.ask(20.0, &[], ["chronyc", "-N", "-c", "sources"]);
        all = names.out.lines().filter(|_| names.code == 0).filter_map(chrony).collect();
        if all.is_empty() {
            all = odd::ask(pc, HERE, 20.0, &["chronyc", "-n", "-c", "sources"], read).unwrap_or_default();
        }
    }
    if all.is_empty() && has_systemd(pc) && pc.have("timedatectl") {
        let out = pc.run_for(10.0, ["timedatectl", "show-timesync"]).1;
        let get = rows(&out);
        let (name, address) = (get("ServerName"), get("ServerAddress"));
        if !name.is_empty() {
            all.push(Source {
                name,
                used: !address.is_empty(),
                lost: address.is_empty(),
                state: if address.is_empty() { tr!("no answer") } else { address },
            });
        }
    }
    all
}

/// "^,*,time.example.org,2,6,377,25,0.0001,0.0002,0.01"
fn chrony(line: &str) -> Option<Source> {
    let cells: Vec<&str> = line.trim().split(',').collect();
    let [_, state, name, _, _, reach, _, offset, ..] = cells[..] else { return None };
    let lost = state == "?" || reach == "0";
    let words = match state {
        _ if lost => tr!("no answer"),
        "*" => tr!("in use"),
        "+" => tr!("helps"),
        "x" | "~" => tr!("doesn't agree with the others"),
        _ => tr!("not needed"),
    };
    let distance = off(offset).filter(|_| !lost).map(|off| tr!("{off} away", off)).unwrap_or_default();
    let state = if distance.is_empty() { words } else { format!("{words}, {distance}") };
    Some(Source { name: name.into(), state, used: cells[1] == "*", lost })
}

/// The regions of the time zones. There are also old names such as "US/Pacific", which stand for one of these.
pub const REGIONS: [&str; 10] = ["Africa", "America", "Antarctica", "Arctic", "Asia", "Atlantic", "Australia", "Europe", "Indian", "Pacific"];

/// The time zones that there are, as regions with their places. "UTC" stands for itself.
pub fn zones(pc: &Pc) -> Vec<(String, Vec<String>)> {
    let (code, out) = pc.run_for(15.0, ["timedatectl", "list-timezones"]);
    let mut found: Vec<(String, Vec<String>)> = vec![];
    for (region, place) in out.lines().filter(|_| code == 0).filter_map(|line| line.trim().split_once('/')) {
        if !REGIONS.contains(&region) {
            continue;
        }
        match found.iter_mut().find(|(name, _)| name == region) {
            Some((_, places)) => places.push(place.into()),
            None => found.push((region.into(), vec![place.into()])),
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;

    #[test]
    fn what_timedatectl_says() {
        let home = Home::new();
        home.pc.put("/run/systemd/system/x", "");
        let pc = home.pc.clone().programs(&[
            ("timedatectl", 1, ""),
            ("timedatectl show-timesync", 0, "ServerName=ntp.example.org\nServerAddress=192.0.2.7\n"),
            ("timedatectl show", 0, "Timezone=America/Chicago\nLocalRTC=no\nCanNTP=yes\nNTP=yes\nNTPSynchronized=yes\n"),
            ("timedatectl list-timezones", 0, "America/Chicago\nAmerica/Indiana/Knox\nCanada/Atlantic\nEtc/GMT+1\nEurope/Berlin\nUS/Pacific\nUTC\n"),
        ]);
        assert_eq!(read(&pc), Clock { zone: "America/Chicago".into(), ntp: Some(true), right: true, local: false, can: true });
        assert_eq!(sources(&pc), [Source { name: "ntp.example.org".into(), state: "192.0.2.7".into(), used: true, lost: false }]);
        let places = |region: &str, all: &[&str]| (region.to_string(), all.iter().map(|p| p.to_string()).collect::<Vec<_>>());
        assert_eq!(zones(&pc), [places("America", &["Chicago", "Indiana/Knox"]), places("Europe", &["Berlin"])]);
        assert_eq!(drift(&pc), None);
    }

    #[test]
    fn what_chrony_says() {
        let home = Home::new();
        let said = "^,*,a.example.org,2,6,377,25,-0.000412,0.0002,0.01\n^,?,b.example.org,0,6,0,4294967295,0.0,0.0,0.0\n^,x,c.example.org,2,6,377,25,1.5,0.0002,0.01\n";
        let pc = home.pc.clone().programs(&[
            ("chronyc", 1, ""),
            ("chronyc -N -c sources", 0, said),
            ("chronyc -n -c tracking", 0, "C0000201,192.0.2.1,3,1.0,-0.000120,0,0,0,0,0,0.01,0.002,64.0,Normal\n"),
        ]);
        let states: Vec<_> = sources(&pc).into_iter().map(|s| (s.name, s.state, s.used, s.lost)).collect();
        assert_eq!(
            states,
            [
                ("a.example.org".into(), "in use, 0.4 ms away".into(), true, false),
                ("b.example.org".into(), "no answer".into(), false, true),
                ("c.example.org".into(), "doesn't agree with the others, 1.5 s away".to_string(), false, false),
            ]
        );
        assert_eq!(drift(&pc), Some("7.1 ms".into()));
        // before chrony 4, nothing gives the names
        let old = home
            .pc
            .clone()
            .programs(&[("chronyc", 1, "chronyc: invalid option -- 'N'"), ("chronyc -n -c sources", 0, "^,*,192.0.2.7,2,6,377,25,0.1,0.1,0.1\n")]);
        assert_eq!(sources(&old).iter().map(|one| &one.name[..]).collect::<Vec<_>>(), ["192.0.2.7"]);
        let off = home.pc.clone().programs(&[("chronyc", 0, "00000000,,0,0.0,0.0,0.0,0.0,0,0,0,1.0,1.0,0.0,Not synchronised")]);
        assert_eq!(drift(&off), None);
    }

    #[test]
    fn without_systemd() {
        let home = Home::new();
        let pc = home.pc.clone().programs(&[]);
        std::fs::create_dir_all(pc.path("/etc")).unwrap();
        std::os::unix::fs::symlink("../usr/share/zoneinfo/Europe/Berlin", pc.path("/etc/localtime")).unwrap();
        assert_eq!(read(&pc), Clock { zone: "Europe/Berlin".into(), ..Clock::default() });
    }
}
