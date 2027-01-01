// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What firewalld says about its zones. Each one is there twice: as it is now, and as it is after the next start.

use regex::Regex;

use super::{How, Kept, LONGEST, Rule, Target, Verdict, Way, Zone, mark, pattern};
use crate::text::printable;
use crate::tr;

/// The zones that firewalld brings along. It doesn't let anybody delete them.
const BUILT_IN: [&str; 14] = [
    "block",
    "dmz",
    "drop",
    "external",
    "home",
    "internal",
    "public",
    "trusted",
    "work",
    "nm-shared",
    "FedoraWorkstation",
    "FedoraServer",
    "docker",
    "libvirt",
];

/// What a zone of firewalld is for. "": somebody has made it here.
pub fn zone_note(zone: &str) -> String {
    match zone {
        "drop" => tr!("Lets nothing in, and doesn't answer"),
        "block" => tr!("Lets nothing in"),
        "public" => tr!("Lets little in. For networks of others, and a good choice for most"),
        "external" => tr!("For a router"),
        "dmz" => tr!("Only lets SSH in"),
        "work" | "home" | "internal" => tr!("Lets some more in, for a network you trust"),
        "trusted" => tr!("Lets everything in"),
        "FedoraWorkstation" => tr!("Lets everything in above port 1024. Fedora's choice for a desktop"),
        "FedoraServer" => tr!("Lets little in. Fedora's choice for a server"),
        _ => String::new(),
    }
}

/// The admin helper takes the same names, and nothing of them can be read as a second word.
pub fn is_zone(name: &str) -> bool {
    (1..=40).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn is_service(name: &str) -> bool {
    pattern!(r"^[A-Za-z0-9][A-Za-z0-9._+-]{0,100}$").is_match(name)
}

/// One zone: "  ports: 80/tcp 22/tcp", or a line for each one below it.
#[derive(Default)]
struct Said<'a> {
    name: &'a str,
    active: bool,
    parts: Vec<(&'a str, Vec<&'a str>)>,
}

impl<'a> Said<'a> {
    fn of(&self, key: &str) -> &[&'a str] {
        self.parts.iter().find(|(name, _)| *name == key).map_or(&[], |(_, all)| all)
    }
}

/// A name in the first column begins a zone: "public (default, active)".
fn split<'a>(lines: &[&'a str]) -> Vec<Said<'a>> {
    let mut found: Vec<Said> = vec![];
    for line in lines {
        if !line.is_empty() && !line.starts_with([' ', '\t']) {
            let (name, more) = line.split_once(' ').unwrap_or((line, ""));
            found.push(Said { name, active: more.contains("active"), parts: vec![] });
            continue;
        }
        let Some(zone) = found.last_mut() else { continue };
        if let (true, Some((_, all))) = (line.starts_with('\t'), zone.parts.last_mut()) {
            all.push(line.trim());
        } else if let Some(m) = pattern!(r"^  ([a-z-]+(?: [a-z]+)?): ?(.*)").captures(line) {
            let (key, value) = (m.get(1).map_or("", |m| m.as_str()), m.get(2).map_or("", |m| m.as_str()).trim());
            let whole = ["rich rules", "forward-ports"].contains(&key);
            let all = if whole { Some(value).filter(|v| !v.is_empty()).into_iter().collect() } else { value.split_whitespace().collect() };
            zone.parts.push((key, all));
        }
    }
    found.retain(|zone| is_zone(zone.name));
    found
}

/// What a rule in the rich language does, and for whom.
pub fn rich(rule: &str) -> (Option<How>, Option<String>) {
    let words = pattern!(r#""[^"]*""#).replace_all(rule, "");
    let has = |word: &str| words.split_whitespace().any(|w| w == word);
    let verdict = if has("reject") {
        Some(Verdict::Reject)
    } else if has("drop") {
        Some(Verdict::Deny)
    } else if has("accept") {
        Some(if words.split_once("accept").is_some_and(|(_, rest)| rest.contains("limit")) { Verdict::Limit } else { Verdict::Allow })
    } else {
        None
    };
    let from = pattern!(r#"\bsource (NOT )?(?:address|mac|ipset)="([^"]*)""#).captures(rule);
    let from = from.map(|m| printable(&format!("{}{}", m.get(1).map_or("", |not| not.as_str()), &m[2]), LONGEST));
    (verdict.map(|verdict| How(verdict, Way::In)), from)
}

/// The short name of what a rich rule is about: `service name="ssh"`, `port port="80" protocol="tcp"`.
fn about(rule: &str) -> Option<String> {
    const PLAIN: &str = r#"^rule(?: priority="-?\d+")?(?: family="ipv[46]")?(?: source address="[^"]*")?(?: service name="([^"]+)"| port port="([^"]+)" protocol="([^"]+)")? (?:accept(?: limit value="[^"]+")?|drop|reject)$"#;
    let m = pattern!(PLAIN).captures(rule)?;
    Some(match (m.get(1), m.get(2), m.get(3)) {
        (Some(service), ..) => service.as_str().into(),
        (_, Some(port), Some(protocol)) => format!("{}/{}", port.as_str(), protocol.as_str()),
        _ => tr!("Everything"),
    })
}

/// How firewalld calls the kinds of rules, and what the admin helper calls them.
const KEYS: [(&str, &str); 8] = [
    ("services", "service"),
    ("ports", "port"),
    ("protocols", "protocol"),
    ("source-ports", "source-port"),
    ("icmp-blocks", "icmp-block"),
    ("forward-ports", "forward"),
    ("masquerade", "masquerade"),
    ("rich rules", "rich"),
];

fn rule(zone: &Said, key: &str, word: &str, one: &str, kept: Kept) -> Rule {
    let sound = |pattern: &Regex| pattern.is_match(one).then(|| format!("{word} {one}"));
    let told = match key {
        "services" => is_service(one).then(|| format!("{word} {one}")),
        "ports" | "source-ports" => sound(pattern!(r"^[0-9]{1,5}(?:-[0-9]{1,5})?/(?:tcp|udp|sctp|dccp)$")),
        "protocols" | "icmp-blocks" => sound(pattern!(r"^[a-z0-9][a-z0-9-]{0,40}$")),
        "masquerade" => Some(word.into()),
        _ => Some(format!("{word} {}", mark(one))),
    };
    let shown = printable(one, LONGEST);
    let let_in = Some(How(Verdict::Allow, Way::In));
    // turned around, only these are let in
    let icmp = if zone.of("icmp-block-inversion") == ["yes"] { Verdict::Allow } else { Verdict::Deny };
    let (what, how, who) = match key {
        "rich rules" => {
            let (how, who) = rich(one);
            (about(one).map_or_else(|| shown.clone(), |what| printable(&what, LONGEST)), how, who)
        }
        "forward-ports" => (tr!("Passed on: {rule}", rule = shown), Some(How(Verdict::Allow, Way::Through)), None),
        "masquerade" => (tr!("Other computers go online with the address of this PC"), Some(How(Verdict::Allow, Way::Through)), None),
        "source-ports" => (tr!("Everything that comes from port {port}", port = shown), let_in, None),
        "icmp-blocks" => (format!("ICMP {shown}"), Some(How(icmp, Way::In)), None),
        _ => (shown.clone(), let_in, None),
    };
    let text = if key == "rich rules" && what != shown { shown } else { String::new() };
    let remove = told.map(|told| format!("firewall remove {} {told}", zone.name));
    Rule { what, how, who, place: zone.name.into(), kept, text, remove, ..Rule::default() }
}

/// All zones with their rules. usual: the zone for all that isn't in another one. banned: the rules of fail2ban, each behind its zone and a tab.
pub fn read(usual: &str, now: &[&str], later: &[&str], banned: &[&str]) -> (Vec<Zone>, Vec<Rule>) {
    let (now, later) = (split(now), split(later));
    let nothing = Said::default();
    let twin = |all: &'_ [Said], name: &str| all.iter().position(|z| z.name == name);
    let (mut zones, mut rules) = (vec![], vec![]);
    for zone in &now {
        let after = twin(&later, zone.name).map_or(&nothing, |n| &later[n]);
        let is = |key: &str| zone.of(key).iter().map(|one| printable(one, LONGEST)).collect::<Vec<_>>();
        zones.push(Zone {
            name: zone.name.into(),
            cards: is("interfaces"),
            networks: is("sources"),
            target: match zone.of("target").first() {
                Some(&"ACCEPT") => Target::Accept,
                Some(&"DROP") => Target::Drop,
                Some(&("REJECT" | "%%REJECT%%")) => Target::Reject,
                _ => Target::Usual,
            },
            used: zone.active || zone.name == usual,
            built_in: BUILT_IN.contains(&zone.name),
        });
        for (key, word) in KEYS {
            let all =
                |said: &Said| said.of(key).iter().filter(|one| key != "masquerade" || **one == "yes").map(|one| one.to_string()).collect::<Vec<_>>();
            let (here, then) = (all(zone), all(after));
            for one in &here {
                let kept = if then.contains(one) { Kept::Always } else { Kept::Now };
                let made = rule(zone, key, word, one, kept);
                let theirs = key == "rich rules" && banned.iter().any(|line| line.split_once('\t') == Some((zone.name, one)));
                rules.push(if theirs { Rule { taken: true, remove: None, ..made } } else { made });
            }
            rules.extend(then.iter().filter(|one| !here.contains(one)).map(|one| rule(zone, key, word, one, Kept::Later)));
        }
    }
    (zones, rules)
}
