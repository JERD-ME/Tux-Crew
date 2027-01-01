// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Rules of nftables that somebody wrote, in words. The admin helper only changes tables that the start file makes. All others belong to
//! programs, such as Docker, and are only shown.

use crew_base::nft::{self, Chain, Table};

use super::{How, LONGEST, Look, Mine, Other, RULE, Rule, Start, Usual, Verdict, Way, mark, one_line, pattern, shown};
use crate::text::printable;
use crate::tr;

/// "PATH same|other|wrong|empty|others|none enabled|disabled", and below it why the file can't be read. For iptables there are two files, with a
/// "," between them, and it can be that only one is loaded: "IPv4" or "IPv6". copies: "NAME TIME" each.
pub fn start(words: &str, wrong: &[&str], copies: &[&str]) -> Start {
    let words: Vec<&str> = words.split(' ').collect();
    let copy = |line: &&str| line.split_once(' ').and_then(|(name, time)| Some((printable(name, LONGEST), time.parse().ok()?)));
    let mut copies: Vec<(String, i64)> = copies.iter().filter_map(copy).collect();
    copies.sort_by_key(|(_, time)| -time); // the newest first
    Start {
        path: printable(&words.first().unwrap_or(&"").replace(',', ", "), LONGEST),
        same: words.get(1) == Some(&"same"),
        empty: words.get(1) == Some(&"empty"),
        foreign: words.get(1) == Some(&"others"),
        wrong: wrong.iter().map(|line| shown(line)).collect::<Vec<_>>().join("\n").trim().into(),
        on: words.get(2) == Some(&"enabled"),
        half: ["IPv4", "IPv6"].into_iter().find(|name| words.get(2) == Some(name)),
        copies,
    }
}

pub fn tables(lines: &[&str]) -> Vec<Table> {
    nft::read(&lines.join("\n"))
}

pub fn other(table: Table) -> Other {
    // what programs make for themselves, such as Docker, keeps nothing out of this PC
    let counts = table.filters("input").any(|chain| nft::shuts(&table, chain));
    let text = table.text.lines().map(shown).collect::<Vec<_>>().join("\n");
    Other { name: printable(&format!("{} {}", table.family, table.name), LONGEST), text, counts }
}

/// ours: "inet filter" for each table that can be changed.
pub fn read(look: &mut Look, lines: &[&str], ours: &[&str]) {
    let mut shut: Vec<&str> = vec![]; // for these addresses, all is kept out that no rule lets in
    for table in tables(lines) {
        let name = format!("{} {}", table.family, table.name);
        let only = only(&table);
        // no matter whose it is
        if table.filters("input").any(|chain| nft::shuts(&table, chain)) {
            shut.extend(if table.family == "inet" { &["IPv4", "IPv6"][..] } else { only.as_slice() });
        }
        if !ours.contains(&name.as_str()) {
            look.others.push(other(table));
            continue;
        }
        for chain in &table.chains {
            let place = format!("{name} {}", chain.name);
            if let Some(base) = chain.base.as_ref().filter(|b| b.kind == "filter")
                && let Some(way) = way(&base.hook)
            {
                let verdict = if base.drops { Verdict::Deny } else { Verdict::Allow };
                look.usual.push(Usual { way, verdict, place: place.clone(), only, fixed: way == Way::Through });
            }
            look.rules.extend(rules(&table, chain, &place));
            look.chains.push(place);
        }
    }
    look.open_for = ["IPv4", "IPv6"].into_iter().find(|name| !shut.is_empty() && !shut.contains(name));
}

/// The kind of address that a table is for. None: both.
fn only(table: &Table) -> Option<&'static str> {
    match table.family.as_str() {
        "ip" => Some("IPv4"),
        "ip6" => Some("IPv6"),
        _ => None,
    }
}

fn way(hook: &str) -> Option<Way> {
    match hook {
        "input" => Some(Way::In),
        "output" => Some(Way::Out),
        "forward" => Some(Way::Through),
        _ => None,
    }
}

fn rules(table: &Table, chain: &Chain, place: &str) -> Vec<Rule> {
    let way = chain.base.as_ref().filter(|b| b.kind == "filter").and_then(|b| way(&b.hook));
    let one = |(n, rule): (usize, &nft::Rule)| {
        let words = format!("{} {} {} {} {}", table.family, table.name, chain.name, rule.handle, mark(&rule.text));
        let (text, whole) = one_line(&rule.text);
        // the app writes one for each kind of address, to count for each address by itself
        let only = [("@crew-4-", "IPv4"), ("@crew-6-", "IPv6")].into_iter().find(|(set, _)| text.contains(set)).map(|(_, name)| name);
        let only = only.or_else(|| self::only(table));
        let plain = way.and_then(|way| plain(&rule.text, way));
        let (what, how, who, note) = plain.map_or((text.clone(), None, None, String::new()), |(what, how, who, note)| (what, Some(how), who, note));
        Rule {
            what: printable(&what, RULE),
            how,
            only,
            who: who.map(|who| printable(&who, LONGEST)),
            note: printable(&note, LONGEST),
            place: place.into(),
            text: if how.is_some() { text } else { String::new() },
            remove: Some(format!("firewall nft remove {words}")),
            mine: Some(Mine {
                change: if whole { format!("firewall nft replace {words}") } else { String::new() },
                up: (n > 0).then(|| format!("firewall nft move {words} up")),
                down: (n + 1 < chain.rules.len()).then(|| format!("firewall nft move {words} down")),
            }),
            ..Rule::default()
        }
    };
    chain.rules.iter().enumerate().map(one).collect()
}

/// A rule that people write often, in words: what, how, who and the comment. None: it stays as it is.
fn plain(rule: &str, way: Way) -> Option<(String, How, Option<String>, String)> {
    let mut rest = rule.to_string();
    let mut take = |pattern: &regex::Regex| {
        let found = pattern.captures(&rest).map(|m| m.get(1).map_or(String::new(), |one| one.as_str().to_string()));
        if found.is_some() {
            rest = pattern.replace(&rest, " ").trim().to_string();
        }
        found
    };
    let note = take(pattern!(r#" comment "([^"]*)"$"#)).unwrap_or_default();
    let verdict = match take(pattern!(r"(?:^| )(accept|drop|reject)(?: with \S+(?: \S+)?)?$"))?.as_str() {
        "accept" => Verdict::Allow,
        "drop" => Verdict::Deny,
        _ => Verdict::Reject,
    };
    take(pattern!(r"(?:^| )counter(?: packets \d+ bytes \d+)?( |$)"));
    let often = take(pattern!(
        r"(?:^| )(?:ct state new )?(?:add @crew-[46]-[0-9a-f]+ \{ ip6? [sd]addr )?limit rate over (\d+/\w+)(?: burst \d+ packets)?(?: \})?(?: |$)"
    ));
    let port = take(pattern!(r"(?:^| )((?:tcp|udp) dport (?:\{ [^{}]* \}|[^ {}]+))(?: |$)"));
    let state = take(pattern!(r"(?:^| )ct state ((?:\{ [a-z, ]+ \}|[a-z,]+))(?: |$)"));
    let icmp = take(pattern!(
        r"(?:^| )(meta l4proto \{ (?:icmp|ipv6-icmp|, )+ \}|meta l4proto (?:icmp|ipv6-icmp)|ip protocol icmp|ip6 nexthdr ipv6-icmp)(?: |$)"
    ));
    let (card, address) = match way {
        Way::Out => (take(pattern!(r#"(?:^| )oif(?:name)? "([^"]+)"(?: |$)"#)), take(pattern!(r"(?:^| )ip6? daddr (\{ [^{}]* \}|[^ {}!=]+)(?: |$)"))),
        _ => (take(pattern!(r#"(?:^| )iif(?:name)? "([^"]+)"(?: |$)"#)), take(pattern!(r"(?:^| )ip6? saddr (\{ [^{}]* \}|[^ {}!=]+)(?: |$)"))),
    };
    if !rest.trim().is_empty() {
        return None;
    }
    let bare = |set: &str| set.trim_matches(['{', '}', ' ']).to_string();
    let ports = port.as_deref().and_then(|port| port.split_once(" dport ")).map(|(protocol, ports)| format!("{}/{protocol}", bare(ports)));
    let state = state.map(|state| bare(&state).replace(' ', ""));
    let what = Parts { ports, state, icmp: icmp.is_some(), card, often }.text()?;
    Some((what, How(verdict, way), address.map(|a| bare(&a)), note))
}

/// What a rule of nftables or iptables is about.
#[derive(Default)]
pub struct Parts {
    /// "22, 80/tcp"
    pub ports: Option<String>,
    /// "related,established"
    pub state: Option<String>,
    pub icmp: bool,
    pub card: Option<String>,
    /// Only what comes more often than this: "6/minute".
    pub often: Option<String>,
}

impl Parts {
    /// None: people don't write that often, so there are no words for it.
    pub fn text(self) -> Option<String> {
        let mut what = match (self.ports, self.state, self.icmp) {
            (Some(ports), None, false) => ports,
            (None, Some(state), false) => match state.as_str() {
                "established,related" | "related,established" | "established" | "related" => tr!("Answers to what this PC asked for"),
                "invalid" => tr!("Broken connections"),
                "new" => tr!("New connections"),
                _ => return None,
            },
            (None, None, true) => tr!("Ping and other messages of the network (ICMP)"),
            (None, None, false) => tr!("Everything"),
            _ => return None,
        };
        match self.card.as_deref() {
            Some("lo") => what = if what == tr!("Everything") { tr!("What this PC says to itself") } else { return None },
            Some(card) => what = tr!("{what} on {card}", what, card),
            None => {}
        }
        if let Some(rate) = self.often {
            what = tr!("{what}, more often than {rate}", what, rate = rate);
        }
        Some(what)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_in_words() {
        let says = |rule: &str| plain(rule, Way::In).map(|(what, how, who, note)| (what, how.0, who.unwrap_or_default(), note));
        let is = |what: &str, verdict, who: &str, note: &str| Some((what.to_string(), verdict, who.to_string(), note.to_string()));
        assert_eq!(says("tcp dport 22 accept"), is("22/tcp", Verdict::Allow, "", ""));
        assert_eq!(
            says("tcp dport { 22, 80-90 } counter packets 5 bytes 9 accept comment \"a drop\""),
            is("22, 80-90/tcp", Verdict::Allow, "", "a drop")
        );
        assert_eq!(says("ip saddr 192.0.2.0/24 udp dport 53 drop"), is("53/udp", Verdict::Deny, "192.0.2.0/24", ""));
        assert_eq!(says("ip6 saddr { fe80::/10, ::1 } reject with icmpx admin-prohibited"), is("Everything", Verdict::Reject, "fe80::/10, ::1", ""));
        assert_eq!(says("ct state { established, related } accept"), is("Answers to what this PC asked for", Verdict::Allow, "", ""));
        assert_eq!(says("ct state established,related accept"), is("Answers to what this PC asked for", Verdict::Allow, "", ""));
        assert_eq!(says("ct state invalid drop"), is("Broken connections", Verdict::Deny, "", ""));
        assert_eq!(says("iif \"lo\" accept"), is("What this PC says to itself", Verdict::Allow, "", ""));
        assert_eq!(says("iifname \"wg0\" tcp dport 22 accept"), is("22/tcp on wg0", Verdict::Allow, "", ""));
        assert_eq!(says("meta l4proto { icmp, ipv6-icmp } accept"), is("Ping and other messages of the network (ICMP)", Verdict::Allow, "", ""));
        assert_eq!(
            says("tcp dport 22 ct state new limit rate over 6/minute burst 6 packets drop"),
            is("22/tcp, more often than 6/minute", Verdict::Deny, "", "")
        );
        // the app's own one counts for each address by itself
        for set in ["add @crew-4-0011aaff { ip saddr", "add @crew-6-0011aaff { ip6 saddr"] {
            let rule = format!("tcp dport 22 ct state new {set} limit rate over 6/minute burst 6 packets }} drop");
            assert_eq!(says(&rule), is("22/tcp, more often than 6/minute", Verdict::Deny, "", ""), "{rule}");
        }
        assert_eq!(says("meta l4proto ipv6-icmp accept"), is("Ping and other messages of the network (ICMP)", Verdict::Allow, "", ""));
        assert_eq!(says("drop"), is("Everything", Verdict::Deny, "", ""));
        assert_eq!(plain("ip daddr 192.0.2.7 tcp dport 25 drop", Way::Out).unwrap().2.as_deref(), Some("192.0.2.7"));
        // nothing is left out of what stands there
        for rule in [
            "jump more",
            "ip saddr != 192.0.2.7 drop",
            "ip daddr 192.0.2.7 accept",
            "tcp dport 22 limit rate 5/second accept",
            "ct state vmap { established : accept }",
            "tcp dport 22 log prefix \"x accept\"",
            "ip saddr @blocked tcp flags syn drop",
            "ct state new tcp dport 22 accept",
        ] {
            assert_eq!(says(rule), None, "{rule}");
        }
    }

    #[test]
    fn the_start_file() {
        let start = start("/etc/nftables.conf wrong enabled", &["/etc/nftables.conf:3:1-2: Error: x", "a b", "^^^"], &["a 5", "b 7", "c x"]);
        assert_eq!((start.path.as_str(), start.same, start.on), ("/etc/nftables.conf", false, true));
        assert!(start.wrong.starts_with("/etc/nftables.conf:3:1-2: Error: x\n"));
        assert_eq!(start.copies, [("b".to_string(), 7), ("a".to_string(), 5)]);
    }
}
