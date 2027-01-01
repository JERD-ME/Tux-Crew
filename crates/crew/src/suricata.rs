// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What Suricata has seen on the network. It only watches: it blocks nothing unless somebody has set it up to stand in the way. Its log is only for root,
//! so it comes from the admin helper.

pub use crew_base::suricata::{ACTION, LOOK, is_card};

use crate::accounts::sections;
use crate::bans::Range;
use crate::pc::Pc;

/// Who talked to whom when it raised the alarm, and how often.
#[derive(Debug, Clone, PartialEq)]
pub struct Pair {
    pub many: u64,
    pub from: String,
    pub to: String,
    pub port: String,
}

/// All alerts of the same signature.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Alert {
    pub group: String,
    pub signature: String,
    pub many: u64,
    pub first: String,
    pub last: String,
    /// 1 is the worst.
    pub severity: u8,
    /// It didn't only see it.
    pub blocked: bool,
    pub kind: String,
    pub text: String,
    pub pairs: Vec<Pair>,
}

/// A signature that isn't reported.
#[derive(Debug, Clone, PartialEq)]
pub struct Muted {
    pub group: String,
    pub signature: String,
    /// Only for this address.
    pub address: Option<String>,
    /// It is limited in another way, which only whoever wrote it understands.
    pub other: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Look {
    pub runs: bool,
    pub starts: bool,
    pub memory: Option<u64>,
    pub card: Option<String>,
    /// It stands in the way of the traffic.
    pub inline: bool,
    /// How many rules, and from when they are.
    pub rules: Option<(u64, f64)>,
    pub muted: Vec<Muted>,
    /// There is no log yet.
    pub no_log: bool,
    /// Packets that it should have seen, and those that it had no time for.
    pub counted: Option<(u64, u64)>,
    pub since: String,
    pub alerts: Vec<Alert>,
}

pub fn any(pc: &Pc) -> bool {
    pc.have("suricata")
}

/// The network cards of this PC that Suricata could watch.
pub fn cards(pc: &Pc) -> Vec<String> {
    let mut all: Vec<String> = pc.list("/sys/class/net").iter().filter_map(|path| Some(path.file_name()?.to_str()?.to_string())).collect();
    all.retain(|name| is_card(name));
    // the real ones first
    all.sort_by_key(|name| (!pc.exists(format!("/sys/class/net/{name}/device")), name.clone()));
    all
}

/// "2026-12-31T21:05:33.123456+0000", without what nobody reads.
fn moment(text: &str) -> String {
    text.get(..16).unwrap_or(text).replace('T', " ")
}

fn alert(line: &str) -> Option<Alert> {
    let mut parts = line.split('\t');
    let mut next = || parts.next().unwrap_or_default().to_string();
    let (group, signature, many, first, last) = (next(), next(), next().parse().ok()?, moment(&next()), moment(&next()));
    let (severity, action, kind, pairs, text) = (next().parse().unwrap_or(3), next(), next(), next(), next());
    let pair = |text: &str| {
        let words: Vec<&str> = text.split(' ').collect();
        let [many, from, to, ..] = words[..] else { return None };
        Some(Pair { many: many.parse().ok()?, from: from.into(), to: to.into(), port: words.get(3).copied().unwrap_or_default().into() })
    };
    let pairs = pairs.split(';').filter_map(pair).collect();
    Some(Alert { group, signature, many, first, last, severity, blocked: action == "blocked", kind, text, pairs })
}

fn muted(line: &str) -> Option<Muted> {
    let mut parts = line.split('\t');
    let (group, signature, more) = (parts.next()?.into(), parts.next()?.into(), parts.next().unwrap_or_default());
    // only what this app writes can be taken back here
    let address =
        more.strip_prefix("track by_src, ip ").map(str::to_string).filter(|text| Range::of(text).is_some_and(|range| range.to_string() == *text));
    Some(Muted { group, signature, other: address.is_none() && !more.is_empty(), address })
}

pub fn read<S: AsRef<str>>(lines: &[S]) -> Look {
    let mut look = Look::default();
    for (name, body) in sections(lines) {
        let (name, about) = name.split_once(' ').unwrap_or((name, ""));
        let two = || about.split_once(' ').and_then(|(a, b)| Some((a.parse::<u64>().ok()?, b.parse::<u64>().ok()?)));
        match name {
            "runs" => look.runs = about == "yes",
            "starts" => look.starts = about == "yes",
            "memory" => look.memory = about.parse().ok(),
            "card" => look.card = Some(about.into()),
            "inline" => look.inline = true,
            "rules" => look.rules = two().map(|(many, at)| (many, at as f64)),
            "muted" => look.muted = body.iter().filter_map(|line| muted(line)).collect(),
            "no-log" => look.no_log = true,
            "counted" => look.counted = two(),
            "alerts" => {
                look.since = moment(about);
                look.alerts = body.iter().filter_map(|line| alert(line)).collect();
                // the worst first, and of those the newest
                look.alerts.sort_by(|a, b| a.severity.cmp(&b.severity).then(b.last.cmp(&a.last)));
            }
            _ => {}
        }
    }
    look
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_it_saw() {
        let said = "@@ runs yes\n@@ starts no\n@@ memory 5000000\n@@ card eth0\n@@ rules 48000 1798700000\n@@ muted\n1\t2210020\t\n1\t2\ttrack by_src, ip 192.0.2.0/24\n\
1\t3\ttrack by_dst\n@@ counted 900 4\n@@ alerts 2026-12-31T10:00:00.1+0000\n1\t7\t3\t2026-12-31T10:00:01.1+0000\t2026-12-31T11:00:01.1+0000\t3\tallowed\tMisc\t\
2 192.0.2.7 198.51.100.4 53;1 fe80::1 ff02::1\tET INFO a; b\n1\t8\t1\tx\ty\t1\tblocked\tTrojan\t\tET MALWARE z";
        let look = read(&said.lines().collect::<Vec<_>>());
        assert!(look.runs && !look.starts && !look.inline && !look.no_log);
        assert_eq!(
            (look.memory, look.card.as_deref(), look.rules, look.counted),
            (Some(5000000), Some("eth0"), Some((48000, 1798700000.0)), Some((900, 4)))
        );
        let muted: Vec<_> = look.muted.iter().map(|m| (m.signature.as_str(), m.address.as_deref(), m.other)).collect();
        assert_eq!(muted, [("2210020", None, false), ("2", Some("192.0.2.0/24"), false), ("3", None, true)]);
        assert_eq!((look.since.as_str(), look.alerts[0].text.as_str(), look.alerts[0].blocked), ("2026-12-31 10:00", "ET MALWARE z", true));
        let one = &look.alerts[1];
        assert_eq!((one.many, one.last.as_str(), one.text.as_str(), one.pairs.len()), (3, "2026-12-31 11:00", "ET INFO a; b", 2));
        assert_eq!(one.pairs[0], Pair { many: 2, from: "192.0.2.7".into(), to: "198.51.100.4".into(), port: "53".into() });
    }

    #[test]
    fn cards_of_this_pc() {
        let top = tempfile::TempDir::new().unwrap();
        let pc = Pc::pretend(top.path());
        for name in ["lo", "br0", "wlan0", "enp5s0"] {
            pc.put(&format!("/sys/class/net/{name}/uevent"), "");
        }
        pc.put("/sys/class/net/enp5s0/device/x", "");
        assert_eq!(cards(&pc), ["enp5s0", "br0", "wlan0"]);
        assert!(read(&["@@ runs no", "@@ starts no", "@@ muted", "@@ no-log"]).no_log);
    }
}
