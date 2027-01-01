// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Whom fail2ban and CrowdSec block, and what they watch. Both keep their lists where only root can read them, so all of it comes from the admin
//! helper.

pub use crew_base::bans::{ACTION, LOOK, Never, Range, never};

use crate::accounts::sections;
use crate::firewall::zones;
use crate::pc::Pc;

/// An address that fail2ban keeps out.
#[derive(Debug, Clone, PartialEq)]
pub struct Ban {
    pub address: String,
    pub from: String,
    pub until: String,
}

/// What fail2ban calls something that it watches.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Jail {
    pub name: String,
    pub failed: u64,
    pub ever: u64,
    /// So many tries within so many seconds are too many, and the address is blocked for so many seconds. Less than zero: for good.
    pub tries: u32,
    pub within: i64,
    pub lasts: i64,
    pub bans: Vec<Ban>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fail2ban {
    pub on: bool,
    /// It runs, and didn't say whom it blocks.
    pub silent: bool,
    pub jails: Vec<Jail>,
    /// What it could watch on this PC.
    pub useful: Vec<String>,
    pub never: Vec<String>,
    /// The jails that this app has told something.
    pub changed: Vec<String>,
    /// The zone of firewalld into which it writes its blocks, if nothing uses that zone. Then nobody is kept out.
    pub idle: Option<String>,
    /// The lists of its own files have changed since this app added addresses to them, and don't count until they are read again.
    pub old: bool,
}

/// What CrowdSec has decided about an address, a network or something larger.
#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub number: String,
    pub value: String,
    /// Seconds.
    pub left: Option<i64>,
    /// Who decided it: "crowdsec" itself, "cscli" for by hand, "CAPI" for the list that all users share.
    pub origin: String,
    pub reason: String,
    pub kind: String,
    pub country: String,
    pub network: String,
}

/// A program that writes the decisions of CrowdSec into the firewall.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Bouncer {
    pub name: String,
    /// Seconds since it asked for the decisions. None: it never did.
    pub ago: Option<i64>,
}

impl Bouncer {
    /// They ask every few seconds. One that was stopped or removed stays in the list.
    pub fn is_there(&self) -> bool {
        self.ago.is_some_and(|ago| ago < 900)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CrowdSec {
    pub on: bool,
    /// It didn't say whom it blocks.
    pub silent: bool,
    pub blocked: Vec<Decision>,
    /// None: nobody knows.
    pub bouncers: Option<Vec<Bouncer>>,
    /// Names, and what each is about.
    pub watched: Vec<(String, String)>,
    pub more: Vec<(String, String)>,
    /// Addresses that are never blocked. None: this version has no such list.
    pub never: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Look {
    pub fail2ban: Option<Fail2ban>,
    pub crowdsec: Option<CrowdSec>,
    /// There are more than it was asked for.
    pub cut: bool,
}

impl CrowdSec {
    /// Nothing carries out what it decides.
    pub fn only_decides(&self) -> bool {
        self.bouncers.as_ref().is_some_and(|all| !all.iter().any(Bouncer::is_there))
    }
}

impl Look {
    /// How many are kept out now.
    pub fn blocked(&self) -> usize {
        let jails = self.fail2ban.iter().flat_map(|f| &f.jails).map(|jail| jail.bans.len()).sum::<usize>();
        jails + self.crowdsec.as_ref().map_or(0, |c| c.blocked.len())
    }
}

pub fn any(pc: &Pc) -> bool {
    pc.have("fail2ban-client") || pc.have("cscli")
}

fn pairs(lines: &[&str]) -> Vec<(String, String)> {
    lines.iter().filter(|line| !line.is_empty()).map(|line| line.split_once('\t').unwrap_or((line, ""))).map(|(a, b)| (a.into(), b.into())).collect()
}

fn words(lines: &[&str]) -> Vec<String> {
    lines.iter().filter(|line| !line.is_empty()).map(|line| line.to_string()).collect()
}

fn jail(name: &str, lines: &[&str]) -> Jail {
    let number = |key: &str| lines.iter().find_map(|line| line.strip_prefix(key)?.trim().parse::<i64>().ok()).unwrap_or_default();
    let ban = |line: &&str| {
        let mut parts = line.strip_prefix("ban ")?.split('\t').map(String::from);
        Some(Ban { address: parts.next()?, from: parts.next().unwrap_or_default(), until: parts.next().unwrap_or_default() })
    };
    Jail {
        name: name.into(),
        failed: number("failed ").max(0) as u64,
        ever: number("ever ").max(0) as u64,
        tries: number("tries ").clamp(0, u32::MAX.into()) as u32,
        within: number("within "),
        lasts: number("lasts "),
        bans: lines.iter().filter_map(ban).collect(),
    }
}

fn bouncer(line: &&str) -> Option<Bouncer> {
    let mut parts = line.split('\t');
    let name = parts.next().filter(|name| !name.is_empty())?;
    Some(Bouncer { name: name.into(), ago: parts.nth(1).and_then(|ago| ago.parse().ok()) })
}

fn decision(line: &str) -> Option<Decision> {
    let mut parts = line.split('\t').map(String::from);
    let mut next = || parts.next().unwrap_or_default();
    let (number, value, left, origin, reason, kind, country, network) = (next(), next(), next(), next(), next(), next(), next(), next());
    (!value.is_empty()).then(|| Decision { number, value, left: left.parse().ok(), origin, reason, kind, country, network })
}

/// Reads what the admin helper said.
pub fn read<S: AsRef<str>>(lines: &[S]) -> Look {
    let mut look = Look::default();
    for (name, body) in sections(lines) {
        let (name, about) = name.split_once(' ').unwrap_or((name, ""));
        match name {
            "fail2ban" => look.fail2ban = Some(Fail2ban { on: true, ..Fail2ban::default() }),
            "crowdsec" => look.crowdsec = Some(CrowdSec { on: true, ..CrowdSec::default() }),
            "cut" => look.cut = true,
            _ => {}
        }
        if let Some(f) = &mut look.fail2ban {
            match name {
                "fail2ban-off" => f.on = false,
                "fail2ban-silent" => f.silent = true,
                "changed" => f.changed = words(&body),
                "old" => f.old = true,
                "idle" => f.idle = Some(about.into()).filter(|zone: &String| zones::is_zone(zone)),
                "jail" => f.jails.push(jail(about, &body)),
                "useful" => f.useful = words(&body),
                "never" => f.never = words(&body),
                _ => {}
            }
        }
        if let Some(c) = &mut look.crowdsec {
            match name {
                "crowdsec-off" => c.on = false,
                "crowdsec-silent" => c.silent = true,
                "blocked" => c.blocked = body.iter().filter_map(|line| decision(line)).collect(),
                "bouncers" => c.bouncers = Some(body.iter().filter_map(bouncer).collect()),
                "watched" => c.watched = pairs(&body),
                "more" => c.more = pairs(&body),
                "lists" => c.never = Some(words(&body)),
                _ => {}
            }
        }
    }
    look
}

#[cfg(test)]
pub(crate) const SAID: &str = "@@ fail2ban\n@@ jail sshd\nfailed 12\nnow 1\never 3\ntries 5\nwithin 600\nlasts 3600\n\
ban 192.0.2.7\t2026-12-31 20:56:28\t2026-12-31 21:56:28\n@@ useful\nsshd\nnginx-http-auth\n@@ never\n192.168.1.0/24\n\
@@ crowdsec\n@@ blocked\n7\t198.51.100.4\t14399\tcrowdsec\tcrowdsecurity/ssh-bf\tban\tDE\tExample Net\n8\tFR\t\tcscli\tby hand\tban\t\t\n\
@@ bouncers\nfirewall\tcrowdsec-firewall-bouncer\t7\n@@ watched\ncrowdsecurity/sshd\tsshd support\n\
@@ more\ncrowdsecurity/nginx\tnginx support\n@@ lists\n203.0.113.9";

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<&str> {
        text.lines().collect()
    }

    #[test]
    fn both_programs() {
        let look = read(&lines(SAID));
        let f = look.fail2ban.as_ref().unwrap();
        assert!(f.on && f.useful == ["sshd", "nginx-http-auth"] && f.never == ["192.168.1.0/24"]);
        let ban = Ban { address: "192.0.2.7".into(), from: "2026-12-31 20:56:28".into(), until: "2026-12-31 21:56:28".into() };
        let sshd = Jail { name: "sshd".into(), failed: 12, ever: 3, tries: 5, within: 600, lasts: 3600, bans: vec![ban] };
        assert_eq!(f.jails, [sshd]);
        let c = look.crowdsec.as_ref().unwrap();
        assert!(c.on && !c.silent);
        assert_eq!((c.blocked[0].left, &c.blocked[0].country[..], c.blocked[1].left, &c.blocked[1].value[..]), (Some(14399), "DE", None, "FR"));
        assert_eq!(c.bouncers, Some(vec![Bouncer { name: "firewall".into(), ago: Some(7) }]));
        assert!(!c.only_decides());
        for (said, only) in [("a\tb\t9000\nc\td\t", true), ("", true), ("a\tb\t9000\nc\td\t1", false)] {
            assert_eq!(read(&lines(&format!("@@ crowdsec\n@@ bouncers\n{said}"))).crowdsec.unwrap().only_decides(), only, "{said}");
        }
        assert_eq!((c.watched[0].0.as_str(), c.more[0].1.as_str()), ("crowdsecurity/sshd", "nginx support"));
        assert_eq!((c.never.as_deref(), look.blocked()), (Some(&["203.0.113.9".to_string()][..]), 3));
    }

    #[test]
    fn programs_that_do_not_run() {
        let look =
            read(&lines("@@ fail2ban\n@@ fail2ban-off\n@@ useful\n@@ never\n@@ crowdsec\n@@ crowdsec-off\n@@ crowdsec-silent\n@@ watched\n@@ more"));
        let (f, c) = (look.fail2ban.clone().unwrap(), look.crowdsec.clone().unwrap());
        assert_eq!((f.on, c.on, c.silent, c.bouncers.clone(), c.never.clone(), look.blocked()), (false, false, true, None, None, 0));
        assert!(!c.only_decides(), "nobody knows");
        assert_eq!(read(&lines("@@ crowdsec\n@@ watched")).fail2ban, None);
        let f = read(&lines("@@ fail2ban\n@@ fail2ban-silent\n@@ changed\nsshd\n@@ old")).fail2ban.unwrap();
        assert!(f.on && f.silent && f.old && f.changed == ["sshd"]);
        assert_eq!(read(&lines("noise")), Look::default());
    }
}
