// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Rules of iptables and ip6tables that somebody wrote, in words. Most people write each rule two times, for IPv4 and for IPv6: here the two are
//! one. What Docker, libvirt, fail2ban and others have made is only shown.

use crew_base::iptables::{self, Chain, Table};
use crew_base::nft;

use super::nft::{Parts, tables as nft_tables};
use super::{How, LONGEST, Look, Mine, Other, RULE, Rule, Usual, Verdict, Way, mark, one_line, shown};
use crate::text::printable;

const NAMES: [&str; 2] = ["IPv4", "IPv6"];
/// The tables of iptables. The new kind has them in nftables.
const TABLES: [&str; 5] = ["filter", "nat", "mangle", "raw", "security"];
/// The ones that people write rules for, also while they are empty.
const USUAL: [&str; 2] = ["filter", "nat"];

/// A rule in the list, and where it is for each kind of address.
struct Line<'a> {
    at: [Option<usize>; 2],
    rule: &'a iptables::Rule,
}

/// four, six: what iptables-save and ip6tables-save say. None: there are no such rules on this PC. cards: bridges of programs that the admin helper
/// knows of, also from the start files.
pub fn read(look: &mut Look, four: Option<&[&str]>, six: Option<&[&str]>, cards: &str) {
    let mut sides = [four, six].map(|lines| lines.map(|lines| iptables::read(&lines.join("\n"))));
    let cards: Vec<String> = cards.split_whitespace().map(String::from).collect();
    sides.iter_mut().flatten().for_each(|side| iptables::sort(side, &cards));
    for name in TABLES {
        let there = sides.each_ref().map(|side| side.as_ref().map(|all| all.iter().find(|t| t.name == name)));
        if there.iter().flatten().flatten().next().is_none() && !USUAL.contains(&name) {
            continue;
        }
        let tables = there.map(|side| side.map(|table| table.cloned().unwrap_or_else(|| Table::new(name))));
        let mut chains: Vec<&str> = vec![];
        for chain in tables.iter().flatten().flat_map(|t| &t.chains).filter(|c| !c.taken) {
            if !chains.contains(&chain.name.as_str()) {
                chains.push(&chain.name);
            }
        }
        for chain in chains {
            let both = tables.each_ref().map(|t| t.as_ref().and_then(|t| t.chain(chain)));
            let place = format!("{name} {chain}");
            let way = way(name, chain);
            look.rules.extend(rules(both, &place, way, tables.each_ref().map(|t| t.is_some())));
            if let Some(way) = way {
                look.usual.extend(usual(both, way, &place));
            }
            look.chains.push(place);
        }
        look.others.extend(of_programs(&tables, name));
    }
    let filters: Vec<_> =
        NAMES.iter().zip(&sides).filter_map(|(name, side)| Some((*name, side.as_ref()?.iter().find(|t| t.name == "filter")?))).collect();
    look.lets_in = !filters.iter().any(|(_, filter)| iptables::keeps_out(filter, Some("INPUT")));
    let open: Vec<&str> = filters.iter().filter(|(_, filter)| !iptables::shuts(filter)).map(|(name, _)| *name).collect();
    look.open_for = if let ([name], 2) = (&open[..], filters.len()) { Some(name) } else { None };
    look.families = NAMES.iter().zip(&sides).filter(|(_, side)| side.is_some()).map(|(name, _)| *name).collect();
}

fn way(table: &str, chain: &str) -> Option<Way> {
    match (table, chain) {
        ("filter", "INPUT") => Some(Way::In),
        ("filter", "OUTPUT") => Some(Way::Out),
        ("filter", "FORWARD") => Some(Way::Through),
        _ => None,
    }
}

/// None: it is for all that there are.
fn only(there: [bool; 2], all: [bool; 2]) -> Option<&'static str> {
    (0..2).find(|n| there[*n] && !there[1 - n] && all[1 - n]).map(|n| NAMES[n])
}

fn usual(both: [Option<&Chain>; 2], way: Way, place: &str) -> Vec<Usual> {
    // Docker and others set it as they need it, together with their rules
    let fixed = way == Way::Through && both.iter().flatten().any(|c| c.rules.iter().any(|r| r.taken));
    let drops = both.map(|c| c.and_then(|c| c.drops));
    let one = |drops: bool, only| {
        let verdict = if drops { Verdict::Deny } else { Verdict::Allow };
        Usual { way, verdict, place: place.into(), only, fixed }
    };
    match drops {
        [Some(four), Some(six)] if four != six => vec![one(four, Some(NAMES[0])), one(six, Some(NAMES[1]))],
        [four, six] => four.or(six).map(|drops| one(drops, None)).into_iter().collect(),
    }
}

/// Both lists as one, with each rule in its place in both. What only one of them has stands between.
fn together<'a>(four: &'a [iptables::Rule], six: &'a [iptables::Rule]) -> Vec<Line<'a>> {
    let words = |all: &[iptables::Rule]| all.iter().map(|r| iptables::words(&r.text)).collect::<Vec<_>>();
    // the same rule has other words in ip6tables
    let a: Vec<_> = words(four).iter().map(|rule| iptables::for_six(rule, true)).collect();
    let b = words(six);
    // how many rules can still be the same from here on
    let mut most = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            most[i][j] = if a[i] == b[j] { most[i + 1][j + 1] + 1 } else { most[i + 1][j].max(most[i][j + 1]) };
        }
    }
    let (mut i, mut j, mut all) = (0, 0, vec![]);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            all.push(Line { at: [Some(i), Some(j)], rule: &four[i] });
            (i, j) = (i + 1, j + 1);
        } else if i < a.len() && (j == b.len() || most[i + 1][j] >= most[i][j + 1]) {
            all.push(Line { at: [Some(i), None], rule: &four[i] });
            i += 1;
        } else {
            all.push(Line { at: [None, Some(j)], rule: &six[j] });
            j += 1;
        }
    }
    all
}

/// there: for which kinds of addresses there are rules at all.
fn rules(both: [Option<&Chain>; 2], place: &str, way: Option<Way>, there: [bool; 2]) -> Vec<Rule> {
    let lists = both.map(|c| c.map_or(&[][..], |c| &c.rules));
    let lines = together(lists[0], lists[1]);
    // how the admin helper finds the rule: the kind of address, the number and the rule itself
    let word = |side: usize, at: usize| format!("{}:{}:{}", [4, 6][side], at + 1, mark(&lists[side][at].text));
    let words = |line: &Line, sides: [bool; 2]| {
        let all = (0..2).filter(|n| sides[*n]).filter_map(|n| Some(word(n, line.at[n]?)));
        format!("{place} {}", all.collect::<Vec<_>>().join(" "))
    };
    // Past the next line for the same kind of address. Where that one is only for one of them, only that one moves, so that the lines stay together.
    let past = |n: usize, up: bool| {
        let line = &lines[n];
        let shares = |other: &&Line| (0..2).any(|k| line.at[k].is_some() && other.at[k].is_some());
        let other = if up { lines[..n].iter().rev().find(shares) } else { lines[n + 1..].iter().find(shares) }?;
        let sides = [0, 1].map(|k| line.at[k].is_some() && other.at[k].is_some());
        Some(format!("firewall iptables move {} {}", words(line, sides), if up { "up" } else { "down" }))
    };
    let one = |(n, line): (usize, &Line)| {
        let (text, whole) = one_line(&line.rule.text);
        let plain = way.and_then(|way| plain(&iptables::words(&line.rule.text), way));
        let (what, how, who, note) = plain.map_or((text.clone(), None, None, String::new()), |(what, how, who, note)| (what, Some(how), who, note));
        let base = Rule {
            what: printable(&what, RULE),
            how,
            // where an address says it, nobody has to
            only: only(line.at.map(|at| at.is_some()), there).filter(|_| who.is_none()),
            who: who.map(|who| printable(&who, LONGEST)),
            note: printable(&note, LONGEST),
            place: place.into(),
            text: if how.is_some() { text } else { String::new() },
            ..Rule::default()
        };
        if line.rule.taken {
            return Rule { taken: true, ..base };
        }
        let words = words(line, [true, true]);
        let remove = Some(format!("firewall iptables remove {words}"));
        let change = if whole { format!("firewall iptables replace {words}") } else { String::new() };
        Rule { remove, mine: Some(Mine { change, up: past(n, true), down: past(n, false) }), ..base }
    };
    lines.iter().enumerate().map(one).collect()
}

/// The chains of programs in this table, all in one.
fn of_programs(tables: &[Option<Table>; 2], name: &str) -> Option<Other> {
    let mut names: Vec<&str> = vec![];
    let mut text = vec![];
    for (kind, table) in NAMES.iter().zip(tables) {
        let taken: Vec<&Chain> = table.iter().flat_map(|t| &t.chains).filter(|c| c.taken).collect();
        if taken.is_empty() {
            continue;
        }
        text.push(format!("{kind}:"));
        for chain in taken {
            if !names.contains(&chain.name.as_str()) {
                names.push(&chain.name);
            }
            text.push(shown(&format!("-N {}", chain.name)));
            text.extend(chain.rules.iter().take(iptables::SHOWN).map(|r| shown(&format!("-A {} {}", chain.name, r.text))));
            text.extend((chain.rules.len() > iptables::SHOWN).then(|| "…".into()));
        }
    }
    let name = printable(&format!("{name}: {}", names.join(", ")), LONGEST);
    (!names.is_empty()).then(|| Other { name, text: text.join("\n"), counts: false })
}

/// Tables of nftables besides. own: iptables has its own ones in there, too, and those are in the list already.
pub fn of_nftables(look: &mut Look, lines: &[&str], own: bool) {
    let listed = |t: &nft::Table| own && t.taken && ["ip", "ip6"].contains(&t.family.as_str()) && TABLES.contains(&t.name.as_str());
    look.others.extend(nft_tables(lines).into_iter().filter(|t| !listed(t)).map(super::nft::other));
}

/// Rules of the old kind of iptables, which the new one doesn't see. They count, too.
pub fn of_the_old_kind(look: &mut Look, kind: &str, lines: &[&str]) {
    let text: Vec<String> = lines.iter().filter(|line| !line.starts_with('#')).map(|line| shown(line)).collect();
    look.others.push(Other { name: format!("iptables-legacy, IPv{kind}"), text: text.join("\n"), counts: true });
}

/// A rule that people write often, in words: what, how, who and the comment. None: it stays as it is.
fn plain(words: &[String], way: Way) -> Option<(String, How, Option<String>, String)> {
    let mut parts = Parts::default();
    let (mut verdict, mut protocol, mut who, mut note) = (None, None, None, String::new());
    let (card, address) = if way == Way::Out { ("-o", "-d") } else { ("-i", "-s") };
    let mut left = words.iter().map(String::as_str);
    while let Some(word) = left.next() {
        match (word, left.next()?) {
            ("-j", "ACCEPT") => verdict = Some(Verdict::Allow),
            ("-j", "DROP") => verdict = Some(Verdict::Deny),
            ("-j", "REJECT") => verdict = Some(Verdict::Reject),
            ("--reject-with", _) if verdict == Some(Verdict::Reject) => {}
            ("-p", "icmp" | "ipv6-icmp") => parts.icmp = true,
            ("-p", one @ ("tcp" | "udp")) => protocol = Some(one),
            ("-m", "tcp" | "udp" | "icmp" | "icmp6" | "multiport" | "conntrack" | "state" | "comment" | "hashlimit") => {}
            ("--dport" | "--dports", ports) => parts.ports = Some(ports.replace(':', "-").replace(',', ", ")),
            ("--ctstate" | "--state", states) => parts.state = Some(states.to_lowercase()),
            ("--comment", text) => note = text.into(),
            ("--hashlimit-above", rate) => parts.often = Some(rate.replace("/sec", "/second").replace("/min", "/minute")),
            ("--hashlimit-burst" | "--hashlimit-mode" | "--hashlimit-name", _) => {}
            (one, value) if one == card => parts.card = Some(value.into()),
            (one, value) if one == address => {
                who = Some(value.strip_suffix("/32").or_else(|| value.strip_suffix("/128")).unwrap_or(value).to_string());
            }
            _ => return None,
        }
    }
    match (protocol, &mut parts.ports) {
        (Some(protocol), Some(ports)) => *ports = format!("{ports}/{protocol}"),
        (None, None) => {}
        _ => return None,
    }
    // the beginning of a connection is what counts there
    if parts.often.is_some() && parts.state.as_deref() == Some("new") {
        parts.state = None;
    }
    Some((parts.text()?, How(verdict?, way), who, note))
}
