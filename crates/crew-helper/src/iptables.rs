// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Rules of iptables and ip6tables that somebody wrote. As for nftables, a change is shown and checked first and then tried: the old rules come
//! back by themselves unless the user says in time that the new ones stay. Docker, libvirt, fail2ban and others have rules in the same tables. They
//! make them anew by themselves, so theirs are never touched and never written into a start file.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use crew_base::iptables::{self, Chain, Rule, Table};
use crew_base::{base64, ended, system};

use crate::firewall::{Way, What, Wish, mark, rival, two};
use crate::helper::{Helper, List, Step, WRONG};
use crate::nft::{self, MOST, apart, copies, is_plain, may_put, not_kept, path_in, put_file, stays, too_many};
use crate::own::Own;
use crate::pattern::{is_name, is_number};
use crate::run::How;
use crate::sources::{ROOM, done, keep};

/// The start files as they were before a change.
const KEPT: &str = "iptables";
/// Both kinds of addresses in one, on Debian and what is made from it.
const PERSISTENT: &str = "netfilter-persistent.service";
/// iptables takes so many ports in one rule. A range counts as two.
const PORTS: usize = 15;
/// Another program can be changing rules at the moment. Seconds to wait for it.
const WAIT: [&str; 2] = ["-w", "10"];

/// What a PC needs that only wants to be left alone by others: answers to its own questions, itself, and what networks need to work.
const SIMPLE: [&str; 2] = [
    "*filter
:INPUT DROP [0:0]
:FORWARD ACCEPT [0:0]
:OUTPUT ACCEPT [0:0]
-A INPUT -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT
-A INPUT -m conntrack --ctstate INVALID -j DROP
-A INPUT -i lo -j ACCEPT
-A INPUT -p icmp -j ACCEPT
-A INPUT -d 224.0.0.251/32 -p udp -m udp --dport 5353 -m comment --comment mDNS -j ACCEPT
COMMIT
",
    "*filter
:INPUT DROP [0:0]
:FORWARD ACCEPT [0:0]
:OUTPUT ACCEPT [0:0]
-A INPUT -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT
-A INPUT -m conntrack --ctstate INVALID -j DROP
-A INPUT -i lo -j ACCEPT
-A INPUT -p ipv6-icmp -j ACCEPT
-A INPUT -s fe80::/10 -p udp -m udp --dport 546 -m comment --comment DHCPv6 -j ACCEPT
-A INPUT -d ff02::fb/128 -p udp -m udp --dport 5353 -m comment --comment mDNS -j ACCEPT
COMMIT
",
];

/// Each kind of address has rules of its own.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Ip {
    Four,
    Six,
}

impl Ip {
    const BOTH: [Ip; 2] = [Ip::Four, Ip::Six];

    fn name(self) -> &'static str {
        if self == Ip::Four { "IPv4" } else { "IPv6" }
    }

    fn number(self) -> &'static str {
        if self == Ip::Four { "4" } else { "6" }
    }

    fn tool(self) -> &'static str {
        if self == Ip::Four { "iptables" } else { "ip6tables" }
    }

    fn save(self) -> &'static str {
        if self == Ip::Four { "iptables-save" } else { "ip6tables-save" }
    }

    fn restore(self) -> &'static str {
        if self == Ip::Four { "iptables-restore" } else { "ip6tables-restore" }
    }

    fn simple(self) -> Vec<Table> {
        iptables::read(SIMPLE[usize::from(self == Ip::Six)])
    }
}

/// A file that is loaded at the start of the PC.
struct File {
    ip: Ip,
    path: String,
    unit: &'static str,
    /// It is there.
    there: bool,
    /// What comes out of it.
    tables: Vec<Table>,
    /// Why iptables doesn't take it.
    wrong: String,
}

/// The rules for one kind of address that are at work.
struct Side {
    ip: Ip,
    /// The way iptables says it.
    text: String,
    tables: Vec<Table>,
}

pub struct Now {
    sides: Vec<Side>,
    /// Bridges that belong to programs, whatever their names are.
    cards: Vec<String>,
    /// Empty: nothing loads rules of iptables at the start of this PC.
    files: Vec<File>,
}

/// What becomes of the rules for one kind of address.
struct Turn {
    ip: Ip,
    before: Vec<Table>,
    after: Vec<Table>,
}

/// What a step does to the rules.
struct Change {
    turns: Vec<Turn>,
    loads: Vec<Load>,
    /// What the user gets to see: "- " and "+ " before a rule, "@ " before where it is, and "! " before what to be careful about.
    lines: Vec<String>,
    then: Then,
}

/// What comes after a yes.
enum Then {
    Nothing,
    /// The rules go into the start files.
    Save,
    /// This text does.
    Put(Ip, Vec<u8>),
    /// The PC also loads them at every start.
    TurnOn,
    /// It doesn't any more.
    Off,
}

/// What to load, to change one table for one kind of address.
struct Load {
    ip: Ip,
    table: String,
    script: String,
}

/// How a rule that goes is named: by its words, or by its number in the chain. With the words, nobody can come in between and make it another one.
#[derive(Debug, Clone, Copy, PartialEq)]
enum By {
    Words,
    Number,
}

/// Lines about one kind of address, below the place that they are about.
type Told = Vec<(Ip, String, Vec<String>)>;

// ---------- rules of the user among those of programs ----------

fn blank(name: &str) -> Table {
    Table::new(name)
}

fn table<'a>(all: &'a [Table], name: &str) -> Option<&'a Table> {
    all.iter().find(|t| t.name == name)
}

/// The names of the tables in both.
fn names<'a>(one: &'a [Table], other: &'a [Table]) -> Vec<&'a str> {
    let mut names: Vec<&str> = one.iter().map(|t| t.name.as_str()).collect();
    names.extend(other.iter().map(|t| t.name.as_str()).filter(|name| table(one, name).is_none()));
    names
}

/// The chain that Docker makes for the user. Without rules of theirs there is nothing of the user in it.
fn is_unused(chain: &Chain) -> bool {
    chain.name == iptables::FOR_DOCKER && chain.rules.is_empty()
}

/// Without what programs have made. What is passed on by default is up to them, too, where they have rules for that.
fn own(all: &[Table]) -> Vec<Table> {
    let chain = |c: &Chain| {
        let theirs = c.name == "FORWARD" && c.rules.iter().any(|r| r.taken);
        let rules = c.rules.iter().filter(|r| !r.taken).cloned().collect();
        Chain { drops: c.drops.filter(|_| !theirs), rules, ..c.clone() }
    };
    all.iter()
        .map(|t| Table { name: t.name.clone(), chains: t.chains.iter().filter(|c| !c.taken).map(chain).filter(|c| !is_unused(c)).collect() })
        .collect()
}

fn is_first(chain: &Chain) -> bool {
    ["PREROUTING", "INPUT", "FORWARD", "OUTPUT", "POSTROUTING"].contains(&chain.name.as_str())
}

/// Do the rules of the user say the same in both?
fn same(one: &[Table], other: &[Table]) -> bool {
    let (one, other) = (own(one), own(other));
    names(&one, &other).into_iter().all(|name| {
        let (a, b) = (table(&one, name).cloned().unwrap_or_else(|| blank(name)), table(&other, name).cloned().unwrap_or_else(|| blank(name)));
        let inside = |a: &Table, b: &Table| {
            a.chains.iter().all(|c| {
                let Some(d) = b.chain(&c.name) else { return false };
                let policy = c.drops.is_none() || d.drops.is_none() || c.drops == d.drops;
                policy && c.rules.iter().map(|r| &r.text).eq(d.rules.iter().map(|r| &r.text))
            })
        };
        inside(&a, &b) && inside(&b, &a)
    })
}

/// Is there anything of the user in it?
fn is_empty(all: &[Table]) -> bool {
    same(all, &[blank("filter")])
}

/// Chains of the user that rules of programs lead to. They can't go as long as those are there.
fn held(all: &Table) -> HashSet<String> {
    let goals = |rules: &[Rule], all: bool| rules.iter().filter(|r| all || r.taken).filter_map(goal).collect::<Vec<_>>();
    let mut left: Vec<String> = all.chains.iter().flat_map(|c| goals(&c.rules, c.taken)).collect();
    let mut found = HashSet::new();
    while let Some(name) = left.pop() {
        if let Some(chain) = all.chain(&name).filter(|c| !c.taken && !is_first(c) && !found.contains(&name)) {
            left.extend(goals(&chain.rules, name != iptables::FOR_DOCKER));
            found.insert(name);
        }
    }
    found
}

/// `new` in place of all but the `fixed` ones of `old`. Each of those is still before or behind the same other rules, as far as those stay.
fn mixed(old: &[Rule], fixed: &[bool], new: &[Rule]) -> Vec<Rule> {
    let others: Vec<Rule> = old.iter().zip(fixed).filter(|(_, fixed)| !**fixed).map(|(rule, _)| rule.clone()).collect();
    let (stay, come) = staying(&others, new);
    let mut left = new.iter().zip(come).peekable();
    let (mut rules, mut n) = (vec![], 0);
    for (rule, fixed) in old.iter().zip(fixed) {
        if *fixed {
            rules.push(rule.clone());
            continue;
        }
        // a new one takes the place of one that goes, or comes right in front of the next one that stays
        while let Some((one, _)) = left.next_if(|(_, stays)| !stays) {
            rules.push(one.clone());
        }
        if stay[n] {
            rules.extend(left.next().map(|(one, _)| one.clone()));
        }
        n += 1;
    }
    rules.extend(left.map(|(one, _)| one.clone()));
    rules
}

fn goal(rule: &Rule) -> Option<String> {
    iptables::target(&iptables::words(&rule.text)).map(String::from)
}

/// Chains of the user with rules of programs in them, and chains that lead to those. fail2ban can be told to use such a one.
fn carrying(all: &Table) -> HashSet<String> {
    let mut found = HashSet::new();
    let is_one = |c: &&Chain, found: &HashSet<String>| {
        !c.taken && !is_first(c) && c.rules.iter().any(|r| r.taken || goal(r).is_some_and(|goal| found.contains(&goal)))
    };
    while let Some(chain) = all.chains.iter().find(|c| !found.contains(&c.name) && is_one(c, &found)) {
        found.insert(chain.name.clone());
    }
    found
}

/// Everything that programs have in `base`, and what the user has in `new`.
fn with_own(base: &[Table], new: &[Table]) -> Vec<Table> {
    let new = own(new);
    let one = |name: &str| {
        let old = table(base, name).cloned().unwrap_or_else(|| blank(name));
        let from = table(&new, name).cloned().unwrap_or_else(|| blank(name));
        let held = held(&old);
        // a chain that goes, but for the rules of programs in it, and what leads there
        let carrying: HashSet<String> = carrying(&old).into_iter().filter(|name| from.chain(name).is_none()).collect();
        let is_fixed = |r: &Rule| r.taken || goal(r).is_some_and(|goal| carrying.contains(&goal));
        let mut chains = vec![];
        for chain in &old.chains {
            let mine = from.chain(&chain.name);
            let for_docker = chain.name == iptables::FOR_DOCKER; // it stays, but not what the user has in it
            if chain.taken || mine.is_none() && held.contains(&chain.name) && !for_docker {
                chains.push(chain.clone());
                continue;
            }
            if mine.is_none() && !is_first(chain) && !for_docker && !carrying.contains(&chain.name) {
                continue;
            }
            let fixed: Vec<bool> = chain.rules.iter().map(is_fixed).collect();
            let theirs = chain.name == "FORWARD" && chain.rules.iter().any(|r| r.taken);
            let usual = is_first(chain).then_some(false);
            let drops = if theirs { chain.drops } else { mine.map_or(usual, |c| c.drops.or(chain.drops)) };
            chains.push(Chain { drops, rules: mixed(&chain.rules, &fixed, mine.map_or(&[], |c| &c.rules)), ..chain.clone() });
        }
        let is_new = |c: &&Chain| old.chain(&c.name).is_none();
        chains.extend(from.chains.iter().filter(is_new).cloned());
        Table { name: name.into(), chains }
    };
    names(base, &new).into_iter().map(one).collect()
}

/// Does the file have the rules of the user that are at work? What it has for programs doesn't count.
fn is_kept(file: &[Table], live: &[Table]) -> bool {
    same(&with_own(file, live), file)
}

/// `before` once more, but with what others have done since `after` was made.
fn undone(before: &[Table], after: &[Table], now: &[Table]) -> Vec<Table> {
    let one = |name: &str| {
        let of = |all: &[Table]| table(all, name).cloned().unwrap_or_else(|| blank(name));
        let (old, tried, live) = (of(before), of(after), of(now));
        let mut chains = vec![];
        for chain in &live.chains {
            let (Some(old), Some(tried)) = (old.chain(&chain.name), tried.chain(&chain.name)) else {
                // made by somebody else meanwhile, or for the trial
                chains.extend(tried.chain(&chain.name).is_none().then(|| chain.clone()));
                continue;
            };
            let (stay, come) = staying(&tried.rules, &chain.rules);
            // the rules from before, without what somebody else has taken away
            let mut gone: Vec<&str> = tried.rules.iter().zip(stay).filter(|(_, stays)| !stays).map(|(rule, _)| rule.text.as_str()).collect();
            let is_left = |rule: &&Rule| gone.iter().position(|text| *text == rule.text).map(|at| gone.remove(at)).is_none();
            let left: Vec<Rule> = old.rules.iter().filter(is_left).cloned().collect();
            // and what is new from others, at the same place as now
            let new: Vec<bool> = come.iter().map(|stays| !stays).collect();
            let rules = mixed(&chain.rules, &new, &left);
            chains.push(Chain { drops: if chain.drops == tried.drops { old.drops } else { chain.drops }, rules, ..chain.clone() });
        }
        chains.extend(old.chains.iter().filter(|c| tried.chain(&c.name).is_none() && live.chain(&c.name).is_none()).cloned());
        Table { name: name.into(), chains }
    };
    names(now, before).into_iter().map(one).collect()
}

/// Which rules of a chain can stay where they are when it becomes `new`: the most that there can be. Those of programs count more than any number of
/// the user's own, so a rule that is moved past one of theirs is the one that moves.
fn staying(old: &[Rule], new: &[Rule]) -> (Vec<bool>, Vec<bool>) {
    let (mut stay, mut come) = (vec![false; old.len()], vec![false; new.len()]);
    let front = old.iter().zip(new).take_while(|(x, y)| x.text == y.text).count();
    let back = old[front..].iter().rev().zip(new[front..].iter().rev()).take_while(|(x, y)| x.text == y.text).count();
    stay[..front].fill(true);
    come[..front].fill(true);
    stay[old.len() - back..].fill(true);
    come[new.len() - back..].fill(true);
    let (a, b) = (&old[front..old.len() - back], &new[front..new.len() - back]);
    let wide = b.len() + 1;
    if a.len().saturating_mul(b.len()) > 4_000_000 {
        return (stay, come); // too many to look for the best: all between the first and the last change is made anew
    }
    let mut best = vec![0u32; (a.len() + 1) * wide];
    for (i, x) in a.iter().enumerate().rev() {
        for (j, y) in b.iter().enumerate().rev() {
            let with = if x.text == y.text { best[(i + 1) * wide + j + 1] + if x.taken { 10_000 } else { 1 } } else { 0 };
            best[i * wide + j] = with.max(best[(i + 1) * wide + j]).max(best[i * wide + j + 1]);
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let here = best[i * wide + j];
        if here == best[(i + 1) * wide + j] {
            i += 1;
        } else if here == best[i * wide + j + 1] {
            j += 1;
        } else {
            (stay[front + i], come[front + j]) = (true, true);
            (i, j) = (i + 1, j + 1);
        }
    }
    (stay, come)
}

/// For iptables-restore with "-n": only what makes one out of the other, so that the counters of all other rules go on. One for each table that
/// changes, because each of them changes in one go.
fn script(before: &[Table], after: &[Table], by: By) -> Vec<(String, String)> {
    let mut all = vec![];
    for name in names(before, after) {
        let (old, new) = (table(before, name).cloned().unwrap_or_else(|| blank(name)), table(after, name).cloned().unwrap_or_else(|| blank(name)));
        let (mut heads, mut steps, mut ends) = (String::new(), String::new(), [String::new(), String::new()]);
        for chain in &new.chains {
            let empty = Chain::default();
            let from = old.chain(&chain.name);
            match (from, chain.drops) {
                (None, None) => drop(writeln!(heads, ":{} - [0:0]", chain.name)),
                (Some(Chain { drops: Some(was), .. }), Some(drops)) if *was != drops => {
                    let _ = writeln!(heads, ":{} {} [0:0]", chain.name, if drops { "DROP" } else { "ACCEPT" });
                }
                _ => {}
            }
            let (a, b) = (&from.unwrap_or(&empty).rules, &chain.rules);
            let (stay, come) = staying(a, b);
            let mut count: HashMap<&str, usize> = HashMap::new();
            a.iter().for_each(|r| *count.entry(&r.text).or_default() += 1);
            for n in (0..a.len()).rev().filter(|n| !stay[*n]) {
                let words = a[n].text.as_str();
                let alone = by == By::Words && !words.is_empty() && count[words] == 1;
                let _ = writeln!(steps, "-D {} {}", chain.name, if alone { words.into() } else { (n + 1).to_string() });
            }
            for (n, rule) in b.iter().enumerate().filter(|(n, _)| !come[*n]) {
                steps += format!("-I {} {} {}", chain.name, n + 1, rule.text).trim_end();
                steps.push('\n');
            }
        }
        for chain in old.chains.iter().filter(|c| new.chain(&c.name).is_none()) {
            let _ = writeln!(ends[0], "-F {}", chain.name);
            let _ = writeln!(ends[1], "-X {}", chain.name);
        }
        let body = heads + &steps + &ends.concat();
        if !body.is_empty() {
            all.push((name.to_string(), format!("*{name}\n{body}COMMIT\n")));
        }
    }
    all
}

/// How the rules of a chain become others, in lines for the user: "- " and "+ " before what goes and comes. "^ " and "v " before one that is there
/// already and comes to stand in front of or behind the one in the line after it.
pub fn changed(old: &[Rule], new: &[Rule]) -> Vec<String> {
    let (stay, come) = staying(old, new);
    let mut out: Vec<&str> = old.iter().zip(&stay).filter(|(_, stays)| !*stays).map(|(r, _)| r.text.as_str()).collect();
    let (mut added, mut moved) = (vec![], vec![]);
    for (n, rule) in new.iter().enumerate().filter(|(n, _)| !come[*n]) {
        let Some(at) = out.iter().position(|text| *text == rule.text) else {
            added.push(format!("+ {}", rule.text));
            continue;
        };
        // the same one at another place
        out.remove(at);
        let other = new.get(n + 1).map(|next| ("^", next)).or_else(|| Some(("v", new.get(n.checked_sub(1)?)?)));
        moved.extend(other.into_iter().flat_map(|(side, other)| [format!("{side} {}", rule.text), format!("  {}", other.text)]));
    }
    out.iter().map(|text| format!("- {text}")).chain(added).chain(moved).collect()
}

/// What is different, in lines for the user.
fn told(ip: Ip, before: &[Table], after: &[Table]) -> Told {
    let mut found = vec![];
    for name in names(before, after) {
        let (old, new) = (table(before, name).cloned().unwrap_or_else(|| blank(name)), table(after, name).cloned().unwrap_or_else(|| blank(name)));
        let gone = old.chains.iter().filter(|c| new.chain(&c.name).is_none());
        for chain in new.chains.iter().chain(gone) {
            let (a, b) = (old.chain(&chain.name), new.chain(&chain.name));
            let policy = |drops| if drops { "DROP" } else { "ACCEPT" };
            let mut lines = vec![];
            // one with rules is seen by those
            lines.extend((b.is_none() && a.is_some_and(|c| c.rules.is_empty())).then(|| format!("- chain {}", chain.name)));
            lines.extend((a.is_none() && !is_first(chain) && chain.rules.is_empty()).then(|| format!("+ chain {}", chain.name)));
            if let (Some(Some(x)), Some(Some(y))) = (a.map(|c| c.drops), b.map(|c| c.drops))
                && x != y
            {
                lines.extend([format!("- policy {}", policy(x)), format!("+ policy {}", policy(y))]);
            }
            lines.extend(changed(a.map_or(&[], |c| &c.rules), b.map_or(&[], |c| &c.rules)));
            if !lines.is_empty() {
                found.push((ip, format!("{name} {}", chain.name), lines));
            }
        }
    }
    found
}

/// The same for both kinds of addresses is said once.
fn together(all: Told) -> Vec<String> {
    let twin = |(ip, place, lines): &(Ip, String, Vec<String>)| all.iter().any(|(i, p, l)| i != ip && p == place && l == lines);
    let mut found = vec![];
    for one in &all {
        let (ip, place, lines) = one;
        let both = twin(one);
        if both && *ip == Ip::Six {
            continue;
        }
        found.push(format!("@ {place} ({})", if both { "IPv4, IPv6" } else { ip.name() }));
        found.extend(lines.iter().cloned());
    }
    found
}

// ---------- what the user has typed ----------

/// Words of the user that can only be one rule. "--modprobe" would have iptables run a program, "--object-pinned" gives the kernel one, and the names
/// after the others become the name of a file that it loads.
fn is_rule(words: &[String]) -> bool {
    const SHORT: [&str; 9] = ["-p", "-s", "-d", "-i", "-o", "-j", "-g", "-m", "-f"];
    let plain = |word: &String| match word.strip_prefix("--") {
        Some(long) => {
            let name = long.split('=').next().unwrap_or_default();
            !name.is_empty() && !["modprobe", "object-pinned"].iter().any(|bad| name.starts_with(bad) || bad.starts_with(name))
        }
        None => !word.starts_with('-') || SHORT.contains(&word.as_str()),
    };
    // iptables also takes the long names, and any beginning of them
    let names = |word: &str| {
        ["-p", "-j", "-g", "-m"].contains(&word)
            || word.strip_prefix("--").is_some_and(|w| ["protocol", "jump", "goto", "match"].iter().any(|long| !w.is_empty() && long.starts_with(w)))
    };
    let named = |w: &[String]| !names(&w[0]) || is_name(&w[1], "", "_.-", 60) || w[1] == "!";
    let joined = |word: &String| word.split_once('=').is_some_and(|(name, value)| names(name) && !is_name(value, "", "_.-", 60));
    let ends = words.last().is_some_and(|last| !names(last));
    ends && words.iter().all(plain) && words.windows(2).all(named) && !words.iter().any(joined)
}

fn typed(h: &Helper, text: &str) -> Result<Vec<String>, i32> {
    let text = base64::decode(text).and_then(|text| String::from_utf8(text).ok()).unwrap_or_default();
    let sound = text.len() <= 1000 && !text.chars().any(char::is_control) && text.matches('"').count().is_multiple_of(2) && !text.contains('\\');
    let words = iptables::words(&text);
    if sound && is_rule(&words) { Ok(words) } else { h.end(WRONG, "Refused: that isn't one rule.") }
}

/// The only kind of address that such a rule can be about. None: it fits both.
fn only(words: &[String]) -> Option<Ip> {
    let four = iptables::is_only_for_four(words);
    let words = iptables::apart(words);
    let six = |w: &[&str]| {
        let named = ["-p", "--protocol", "--proto", "-m", "--match"].contains(&w[0]) && ["ipv6-icmp", "icmpv6", "icmp6"].contains(&w[1]);
        named || w[0] == "--icmpv6-type" || w[0] == "--reject-with" && w[1].starts_with("icmp6-")
    };
    if words.windows(2).any(six) {
        return Some(Ip::Six);
    }
    let options = ["-s", "-d", "--source", "--src", "--destination", "--dst", "--to-destination", "--to-source"];
    let address = |w: &[&str]| {
        let first = options.contains(&w[0]).then(|| w[1].split(',').next().unwrap_or_default())?;
        match (first.matches(':').count(), first.contains('.')) {
            (0 | 1, true) if first.starts_with(|c: char| c.is_ascii_digit()) => Some(Ip::Four),
            (2.., _) => Some(Ip::Six),
            _ => None,
        }
    };
    words.windows(2).find_map(address).or(four.then_some(Ip::Four))
}

// ---------- asking iptables ----------

/// The file that a service loads the rules for this kind of address from. command: what systemd says about it. It can be more than one.
fn loaded_by(command: &str, ip: Ip) -> Option<String> {
    if command.contains(&format!("/{}.init", ip.tool())) {
        return Some(format!("/etc/sysconfig/{}", ip.tool())); // Fedora and its relatives
    }
    command.split("argv[]=").skip(1).find_map(|one| {
        let one = one.split(" ; ").next()?;
        let mut words = one.split(|c: char| c.is_whitespace() || "\"';".contains(c));
        let is_tool = |word: &str| {
            let name = word.rsplit('/').next().unwrap_or_default();
            name.strip_prefix(ip.tool()).is_some_and(|rest| rest.starts_with('-') && rest.ends_with("-restore"))
        };
        words.find(|word| is_tool(word))?;
        path_in(&words.collect::<Vec<_>>().join(" "))
    })
}

/// Sets of addresses that a rule looks into. In the network where it is tried, sets of these names have to be there.
fn sets(words: &[String]) -> Vec<String> {
    let set = |w: &[String]| ["--match-set", "--add-set", "--del-set", "--map-set"].contains(&w[0].as_str()).then(|| w[1].clone());
    let mut found: Vec<String> = words.windows(2).filter_map(set).filter(|name| is_name(name, "_", "-.:", 31)).collect();
    found.sort_unstable();
    found.dedup();
    found
}

impl Helper {
    /// None: iptables isn't there, or it says nothing.
    fn iptables_said(&self, ip: Ip) -> Option<String> {
        if !self.have(ip.save()) || !self.have(ip.restore()) {
            return None;
        }
        let said = self.ask(&[ip.save()]);
        said.worked().then(|| said.text())
    }

    /// None: also if there are rules in its tables that iptables can't show. Nobody can tell what is right in front of those.
    fn iptables_rules(&self, ip: Ip, cards: &[String]) -> Option<Vec<Table>> {
        let mut tables = self.iptables_said(ip).filter(|text| iptables::is_whole(text)).map(|text| iptables::read(&text))?;
        iptables::sort(&mut tables, cards);
        Some(tables)
    }

    /// The rules at work. None: there is no iptables on this PC, or it can't show all of its rules.
    fn iptables_sides(&self) -> Option<Vec<Side>> {
        // IPv6 can be turned off for the whole PC
        let all = if self.pc.exists("/proc/sys/net/ipv6") { &Ip::BOTH[..] } else { &Ip::BOTH[..1] };
        let mut sides = vec![];
        for ip in all {
            match self.iptables_said(*ip) {
                Some(text) if iptables::is_whole(&text) => sides.push(Side { ip: *ip, tables: iptables::read(&text), text }),
                None if *ip == Ip::Six => {}
                _ => return None,
            }
        }
        Some(sides)
    }

    /// Its rules keep something out, but it can't show all of its tables, so `iptables` says nothing.
    pub fn iptables_hides_some(&self) -> bool {
        let all: Vec<String> = Ip::BOTH.iter().filter_map(|ip| self.iptables_said(*ip)).collect();
        let keeps_out = |text: &String| table(&own(&iptables::read(text)), "filter").is_some_and(|filter| iptables::keeps_out(filter, None));
        !all.iter().all(|text| iptables::is_whole(text)) && all.iter().any(keeps_out)
    }

    /// None: there is no iptables on this PC, or somebody else is at work in its tables, too.
    pub fn iptables(&self) -> Option<Now> {
        let sides = self.iptables_sides()?;
        let files: Vec<File> = sides.iter().filter_map(|side| self.iptables_file(side.ip)).collect();
        let mut now = Now { sides, cards: vec![], files };
        let all = now.sides.iter().map(|s| &s.tables).chain(now.files.iter().map(|f| &f.tables));
        now.knows(all.flat_map(|tables| iptables::cards(tables)).collect());
        Some(now)
    }

    fn iptables_file(&self, ip: Ip) -> Option<File> {
        if !system::has_systemd(&self.pc) {
            return None;
        }
        let runs = |unit: &str| self.ask(&["systemctl", "show", "-p", "ExecStart", unit]).text();
        let both = ["iptables.service", "ip6tables.service"];
        let end = if ip == Ip::Four { "ip4tables" } else { "ip6tables" };
        let plugins = self.pc.list("/usr/share/netfilter-persistent/plugins.d");
        let (path, unit) = if plugins.iter().any(|p| p.to_string_lossy().ends_with(end)) && runs(PERSISTENT).contains("netfilter-persistent") {
            (format!("/etc/iptables/rules.v{}", ip.number()), PERSISTENT)
        } else {
            // somebody can have written one service for both
            let units = if ip == Ip::Four { both } else { [both[1], both[0]] };
            units.into_iter().find_map(|unit| Some((loaded_by(&runs(unit), ip)?, unit)))?
        };
        let mut file = File { ip, path, unit, there: false, tables: vec![blank("filter")], wrong: String::new() };
        if let Ok(text) = std::fs::read(self.pc.path(&file.path)) {
            file.there = true;
            match self.iptables_loaded(ip, &file.path, &String::from_utf8_lossy(&text)) {
                Ok(tables) => file.tables = tables,
                Err(why) => file.wrong = why,
            }
        }
        Some(file)
    }

    /// What comes out of a file with rules, the way iptables writes it itself.
    fn iptables_loaded(&self, ip: Ip, path: &str, text: &str) -> Result<Vec<Table>, String> {
        let (pc, path) = (self.pc_apart(), self.pc.path(path).display().to_string());
        let sets = sets(&iptables::words(text));
        let ran = apart(move || {
            make_sets(&pc, ip, &sets);
            let said = pc.ask(20.0, &[], [ip.restore(), WAIT[0], WAIT[1], &path]);
            if said.code != 0 {
                return Err(format!("{}{}", said.out, said.errors).trim().to_string());
            }
            Ok(iptables::read(&pc.ask(20.0, &[], [ip.save()]).out))
        });
        ran.unwrap_or_else(|| Err("A network of its own could not be made to try the file in.".into()))
    }

    /// A rule of the user the way iptables writes it itself. With several addresses in it, it becomes more than one.
    fn iptables_written(&self, side: &Side, name: &str, chain: &str, words: &[String]) -> Result<Vec<Rule>, i32> {
        let (pc, ip) = (self.pc_apart(), side.ip);
        let others: Vec<String> = table(&side.tables, name).iter().flat_map(|t| &t.chains).filter(|c| !is_first(c)).map(|c| c.name.clone()).collect();
        let sets = sets(words);
        let ran = apart(move || {
            make_sets(&pc, ip, &sets);
            let begin = [ip.tool(), WAIT[0], WAIT[1], "-t", name];
            for other in &others {
                pc.ask(5.0, &[], begin.iter().chain(&["-N", other]));
            }
            let said = pc.ask(10.0, &[], begin.iter().copied().chain(["-A", chain]).chain(words.iter().map(String::as_str)));
            if said.code != 0 {
                return Err(format!("{}{}", said.out, said.errors).trim().to_string());
            }
            let all = iptables::read(&pc.ask(10.0, &[], [ip.save(), "-t", name]).out);
            Ok(table(&all, name).and_then(|t| t.chain(chain)).map_or(vec![], |c| c.rules.clone()))
        });
        match ran.unwrap_or_else(|| Err("A network of its own could not be made to try the rule in.".into())) {
            Ok(rules) if !rules.is_empty() => Ok(rules),
            Ok(_) => self.end(ended::FAILED, "iptables made nothing of this rule."),
            Err(why) => self.end(ended::FAILED, why),
        }
    }

    /// Would iptables take this? Changes nothing.
    fn iptables_checked(&self, ip: Ip, script: &str) -> Result<(), String> {
        self.iptables_fed(&[ip.restore(), WAIT[0], WAIT[1], "-n", "-t"], script)
    }

    fn iptables_load(&self, ip: Ip, script: &str) -> Result<(), String> {
        self.iptables_fed(&[ip.restore(), WAIT[0], WAIT[1], "-n"], script)
    }

    fn iptables_fed(&self, cmd: &[&str], script: &str) -> Result<(), String> {
        let said = self.ask_how(cmd, How { join: true, input: script.as_bytes(), tells_input: true, ..How::default() });
        if said.worked() { Ok(()) } else { Err(said.text().trim().into()) }
    }

    /// What to load for this, in a form that iptables takes. Nothing changes yet.
    fn iptables_loads(&self, turns: &[Turn]) -> Result<Vec<Load>, i32> {
        let mut found = vec![];
        for Turn { ip, before, after } in turns {
            for ((table, words), (_, numbers)) in script(before, after, By::Words).into_iter().zip(script(before, after, By::Number)) {
                let script = match self.iptables_checked(*ip, &words) {
                    Ok(()) => words,
                    // some rules are not found again by what iptables itself has said about them
                    Err(_) if words != numbers && self.iptables_checked(*ip, &numbers).is_ok() => numbers,
                    Err(why) => return self.end(ended::FAILED, why),
                };
                found.push(Load { ip: *ip, table, script });
            }
        }
        Ok(found)
    }

    /// Are these the rules at work?
    fn iptables_has(&self, ip: Ip, tables: &[Table]) -> bool {
        self.iptables_rules(ip, &[]).is_some_and(|live| script(&live, tables, By::Words).is_empty())
    }
}

fn make_sets(pc: &crew_base::pc::Pc, ip: Ip, sets: &[String]) {
    let family = if ip == Ip::Four { "inet" } else { "inet6" };
    for set in sets {
        pc.ask(5.0, &[], ["ipset", "create", set, "hash:ip,port,ip", "family", family]);
    }
}

impl Now {
    /// These bridges belong to programs. All rules are judged with the same ones: what counts as the user's in one place and as a program's in
    /// another would be written twice.
    fn knows(&mut self, cards: Vec<String>) {
        self.cards.extend(cards);
        self.cards.sort_unstable();
        self.cards.dedup();
        let all = self.sides.iter_mut().map(|s| &mut s.tables).chain(self.files.iter_mut().map(|f| &mut f.tables));
        all.for_each(|tables| iptables::sort(tables, &self.cards));
    }

    fn file(&self, ip: Ip) -> Option<&File> {
        self.files.iter().find(|f| f.ip == ip)
    }

    /// The units that load the files, each once.
    fn units(&self) -> Vec<&'static str> {
        let mut units: Vec<_> = self.files.iter().map(|f| f.unit).collect();
        units.dedup();
        units
    }

    /// Is there somebody who loads rules at the start?
    pub fn starts(&self) -> bool {
        !self.files.is_empty()
    }

    /// The start files have rules in them, or are loaded.
    pub fn is_chosen(&self, h: &Helper) -> bool {
        self.files.iter().any(|f| !f.wrong.is_empty() || !is_empty(&f.tables)) || self.units().iter().any(|unit| h.systemd_says("is-enabled", unit))
    }

    /// Does something of the user keep out what comes in or goes out? A rule that only lets something through, such as those for a VPN, doesn't.
    pub fn is_on(&self) -> bool {
        self.sides.iter().any(|side| table(&own(&side.tables), "filter").is_some_and(|filter| iptables::keeps_out(filter, None)))
    }

    /// The start of the PC loads rules of the user.
    pub fn loads_rules(&self, h: &Helper) -> bool {
        self.files.iter().any(|f| (!f.wrong.is_empty() || !is_empty(&f.tables)) && h.systemd_says("is-enabled", f.unit))
    }

    fn is_same(&self) -> bool {
        self.files.iter().all(|f| self.sides.iter().any(|s| s.ip == f.ip && f.wrong.is_empty() && is_kept(&f.tables, &s.tables)))
    }

    /// Nothing changes, so far.
    fn turns(&self) -> Vec<Turn> {
        self.sides.iter().map(|s| Turn { ip: s.ip, before: s.tables.clone(), after: s.tables.clone() }).collect()
    }
}

/// The lines without the many that a chain of a program can have. One more than the window shows, so that it knows of the others.
pub fn short(text: &str) -> Vec<&str> {
    let (mut chain, mut many) = ("", 0);
    let mut found = vec![];
    for line in text.lines() {
        let name = line.strip_prefix("-A ").and_then(|rest| rest.split(' ').next()).unwrap_or_default();
        many = if name == chain { many + 1 } else { 1 };
        chain = name;
        if many <= iptables::SHOWN + 1 || !iptables::of_program(name) {
            found.push(line);
        }
    }
    found
}

/// For `look-firewall`: the start files, the copies, the rules, and what others have besides.
pub fn look(h: &Helper, now: &Now) -> Step {
    if now.starts() {
        let paths = now.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>().join(",");
        let wrong = now.files.iter().find(|f| !f.wrong.is_empty());
        let state = match () {
            () if wrong.is_some() => "wrong",
            () if now.files.iter().all(|f| !f.there) => "none",
            () if now.files.iter().all(|f| is_empty(&f.tables)) => "empty",
            () if now.is_same() => "same",
            () => "other",
        };
        let on: Vec<&File> = now.files.iter().filter(|f| h.systemd_says("is-enabled", f.unit)).collect();
        let on = match on[..] {
            [] => "disabled",
            [one] if now.sides.len() == 2 => one.ip.name(),
            _ => "enabled",
        };
        h.say(format!("@@ start {paths} {state} {on}"));
        wrong.into_iter().for_each(|f| h.say(format!("{}\n{}", f.path, f.wrong)));
    }
    copies(h, KEPT);
    if !now.cards.is_empty() {
        h.say(format!("@@ cards\n{}", now.cards.join(" ")));
    }
    let say = |name: String, lines: Vec<&str>| {
        if lines.len() > MOST {
            return h.end(ended::FAILED, too_many(lines.len()));
        }
        h.say(format!("@@ {name}"));
        h.out.lines(lines);
        Ok(())
    };
    for side in &now.sides {
        say(format!("ip{}", side.ip.number()), short(&side.text))?;
    }
    // there are two of them, and each only sees its own rules
    let new = h.ask(&["iptables", "--version"]).text().contains("nf_tables");
    if h.have("nft") {
        let text = h.ask(&["nft", "-s", "list", "ruleset"]).text();
        say(format!("tables {}", if new { "own" } else { "other" }), nft::short(&text, &crew_base::nft::read(&text)))?;
    }
    for ip in Ip::BOTH.into_iter().filter(|_| new) {
        // without a table there, asking would only load the old kind into the kernel
        let old = format!("{}-legacy-save", ip.tool());
        let there = h.pc.read(format!("/proc/net/{}_tables_names", if ip == Ip::Four { "ip" } else { "ip6" })).is_some_and(|t| !t.trim().is_empty());
        if there && h.have(&old) {
            say(format!("legacy{}", ip.number()), short(&h.ask(&[&old]).text()))?;
        }
    }
    Ok(())
}

// ---------- what to change ----------

/// A rule as the user saw it: "4:3:<mark>" is the third one for IPv4.
struct Seen<'a> {
    ip: Ip,
    number: usize,
    mark: &'a str,
}

fn seen(word: &str) -> Option<Seen<'_>> {
    let mut parts = word.splitn(3, ':');
    let ip = match parts.next()? {
        "4" => Ip::Four,
        "6" => Ip::Six,
        _ => return None,
    };
    let number = parts.next().filter(|n| is_number(n, 6))?.parse().ok()?;
    Some(Seen { ip, number, mark: parts.next()? })
}

/// The side, the chain and the place in it of each rule that is meant.
type Found = Vec<(usize, usize)>;

fn rules(h: &Helper, now: &Now, name: &str, chain: &str, words: &[&str]) -> Result<Found, i32> {
    let one = |word: &&str| {
        let seen = seen(word)?;
        let side = now.sides.iter().position(|s| s.ip == seen.ip)?;
        let rules = &table(&now.sides[side].tables, name)?.chain(chain).filter(|c| !c.taken)?.rules;
        let fits = |at: &usize| rules.get(*at).is_some_and(|r| !r.taken && mark(&r.text) == seen.mark);
        // another one may have come in front of it, but it has to be clear which one is meant
        let mut others = (0..rules.len()).filter(fits);
        let at = seen.number.checked_sub(1).filter(fits).or_else(|| others.next().filter(|_| others.next().is_none()))?;
        Some((side, at))
    };
    match words.iter().map(one).collect::<Option<Vec<_>>>() {
        Some(found) if matches!(found[..], [_]) || matches!(found[..], [(one, _), (other, _)] if one != other) => Ok(found),
        _ => h.end(ended::FAILED, "This rule isn't there any more."),
    }
}

/// The table in what comes after, made if it isn't there yet.
fn part<'a>(all: &'a mut Vec<Table>, name: &str) -> &'a mut Table {
    let at = all.iter().position(|t| t.name == name).unwrap_or_else(|| {
        all.push(blank(name));
        all.len() - 1
    });
    &mut all[at]
}

fn spliced(turn: &mut Turn, name: &str, chain: &str, at: usize, gone: usize, new: Vec<Rule>) {
    if let Some(chain) = part(&mut turn.after, name).chains.iter_mut().find(|c| c.name == chain) {
        chain.rules.splice(at..at + gone, new);
    }
}

/// The rule in the words of iptables, once for each protocol.
fn texts(wish: &Wish) -> Vec<String> {
    let (card, address) = if wish.way == Way::Out { ("-o", "-d") } else { ("-i", "-s") };
    let mut start = wish.who.map(|(network, _)| format!("{address} {network} ")).unwrap_or_default();
    start += &wish.card.map(|name| format!("{card} {name} ")).unwrap_or_default();
    let mut matches = vec![];
    if let What::Ports(all) = &wish.what {
        for protocol in ["tcp", "udp"] {
            let mut left: Vec<String> = all.iter().filter(|p| p.protocol == protocol).map(|p| p.ports.replace('-', ":")).collect();
            while !left.is_empty() {
                let mut room = PORTS;
                let fits = left.iter().take_while(|p| {
                    let needs = 1 + usize::from(p.contains(':'));
                    let fits = needs <= room;
                    room = room.saturating_sub(needs);
                    fits
                });
                let now: Vec<String> = left.drain(..fits.count()).collect();
                matches.push(match &now[..] {
                    [one] => format!("-p {protocol} -m {protocol} --dport {one} "),
                    _ => format!("-p {protocol} -m multiport --dports {} ", now.join(",")),
                });
            }
        }
    } else {
        matches.push(String::new());
    }
    let one = |what: &String| match wish.how {
        // counted for each address by itself, or one alone could shut out all others
        "limit" => {
            let name = &mark(&format!("{start}{what}"))[..8];
            let mode = if wish.way == Way::Out { "dstip" } else { "srcip" }; // the others, and not this PC
            let often = format!("--hashlimit-above 6/min --hashlimit-burst 6 --hashlimit-mode {mode} --hashlimit-name crew-{name}");
            vec![format!("{start}{what}-m conntrack --ctstate NEW -m hashlimit {often} -j DROP"), format!("{start}{what}-j ACCEPT")]
        }
        "allow" => vec![format!("{start}{what}-j ACCEPT")],
        "deny" => vec![format!("{start}{what}-j DROP")],
        _ => vec![format!("{start}{what}-j REJECT")],
    };
    matches.iter().flat_map(one).collect()
}

/// The rule for what the user wants, for both kinds of addresses.
fn wish(h: &Helper, now: &Now, wish: &Wish) -> Result<(Vec<Turn>, Told), i32> {
    if matches!(wish.what, What::Service(_) | What::App(_)) {
        return h.end(WRONG, "Refused: that isn't a port.");
    }
    let name = if wish.way == Way::Out { "OUTPUT" } else { "INPUT" };
    let lets = ["allow", "limit"].contains(&wish.how);
    let (mut turns, mut lines) = (now.turns(), vec![]);
    let who = wish.who.map(|(network, _)| (if wish.way == Way::Out { "-d" } else { "-s" }, network));
    let mut there = false;
    for (side, turn) in now.sides.iter().zip(&mut turns) {
        if wish.who.is_some_and(|(_, kind)| (kind == "ipv4") != (side.ip == Ip::Four)) {
            continue;
        }
        there = true;
        let mut new = vec![];
        let mut behind = 0;
        for text in texts(wish) {
            for rule in written(h, now, side, "filter", name, &iptables::words(&text))? {
                let table = part(&mut turn.after, "filter");
                let Some(chain) = table.chain(name) else { continue };
                // one that blocks too many tries is no rule that lets something in: behind others that do, it would never count
                let lets = lets && rule.text.ends_with("ACCEPT");
                // what may come in as often as it likes is asked before one that counts it
                let limit = chain.rules.iter().position(|r| wish.how == "allow" && iptables::is_limit_for(&r.text, &rule.text));
                let there = limit.is_none_or(|at| chain.rules[..at].iter().any(|r| r.text == rule.text));
                if there && iptables::has(table, chain, &rule.text, lets, who) {
                    continue;
                }
                let at = if lets { iptables::before_the_end(table, chain, who) } else { iptables::after_the_basics(table, chain) + behind };
                let at = at.min(limit.unwrap_or(at)).min(chain.rules.len());
                behind += usize::from(!lets);
                new.push(format!("+ {}", rule.text));
                spliced(turn, "filter", name, at, 0, vec![rule]);
            }
        }
        if !new.is_empty() {
            lines.push((side.ip, format!("filter {name}"), new));
        }
    }
    match (there, lines.is_empty()) {
        (false, _) => h.end(ended::FAILED, "ip6tables isn't there, so a rule for such an address can't be made."),
        (_, true) => h.end(ended::FAILED, "This rule is there already."),
        _ => Ok((turns, lines)),
    }
}

/// What happens to all that no rule is about.
fn usual(h: &Helper, now: &Now, words: &[&str]) -> Result<(Vec<Turn>, Vec<String>), i32> {
    let (mut turns, mut told, mut needs) = (now.turns(), vec![], false);
    for word in words {
        let (name, drops) = match word.split_once('=') {
            Some((way @ ("in" | "out" | "routed"), how @ ("allow" | "deny"))) => (
                if way == "in" {
                    "INPUT"
                } else if way == "out" {
                    "OUTPUT"
                } else {
                    "FORWARD"
                },
                how == "deny",
            ),
            _ => return h.end(WRONG, "Unknown action."),
        };
        for turn in &mut turns {
            let table = part(&mut turn.after, "filter");
            let Some(at) = table.chains.iter().position(|c| c.name == name && c.drops != Some(drops)) else { continue };
            if name == "FORWARD" && table.chains[at].rules.iter().any(|r| r.taken) {
                return h
                    .end(ended::FAILED, "Another program on this PC has rules for what is passed on, and decides about all else there by itself.");
            }
            table.chains[at].drops = Some(drops);
            if drops && name != "FORWARD" {
                let missing = iptables::basics(table, &table.chains[at], turn.ip == Ip::Six);
                needs |= !missing.is_empty();
                let place = iptables::after_the_basics(table, &table.chains[at]);
                table.chains[at].rules.splice(place..place, missing.into_iter().map(|text| Rule { text: text.into(), taken: false }));
            }
        }
    }
    turns.iter().for_each(|t| told.extend(self::told(t.ip, &t.before, &t.after)));
    if told.is_empty() {
        return h.end(ended::FAILED, "That is so already.");
    }
    let mut lines = together(told);
    lines.extend(needs.then(|| "! needs".into()));
    Ok((turns, lines))
}

/// The simple rules, together with what the user has there already: rules that only let something through.
fn with_simple(ip: Ip, before: &[Table]) -> Vec<Table> {
    let mut new = own(before);
    let from = ip.simple();
    let filter = part(&mut new, "filter");
    for chain in table(&from, "filter").iter().flat_map(|t| &t.chains).filter(|c| c.name == "INPUT") {
        for mine in filter.chains.iter_mut().filter(|c| c.name == chain.name) {
            let more = std::mem::take(&mut mine.rules).into_iter().filter(|r| chain.rules.iter().all(|other| other.text != r.text));
            mine.rules = chain.rules.iter().cloned().chain(more).collect();
            mine.drops = chain.drops;
        }
    }
    new
}

/// All that no rule is about is kept out for one kind of address, and comes in for this one.
fn open_side(turns: &[Turn]) -> Option<Ip> {
    let shuts = |turn: &Turn| table(&turn.after, "filter").is_some_and(iptables::shuts);
    let open: Vec<&Turn> = turns.iter().filter(|turn| !shuts(turn)).collect();
    if let [one] = open[..] { (turns.len() == 2).then_some(one.ip) } else { None }
}

/// The answers to the PC's own questions came in, and don't any more.
fn loses_answers(turn: &Turn) -> bool {
    let (Some(old), Some(new)) = (table(&turn.before, "filter"), table(&turn.after, "filter")) else { return false };
    ["INPUT", "OUTPUT"].iter().any(|name| {
        let (Some(was), Some(is)) = (old.chain(name), new.chain(name)) else { return false };
        is.drops == Some(true) && !iptables::lets_answers_in(new, is) && (was.drops != Some(true) || iptables::lets_answers_in(old, was))
    })
}

/// Which file a copy was made of: "rules.v4.2" is one of "rules.v4".
fn file_of<'a>(now: &'a Now, copy: &str) -> Option<&'a File> {
    now.files.iter().find(|f| {
        let name = f.path.rsplit('/').next().unwrap_or_default();
        copy.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest.strip_prefix('.').is_some_and(|n| is_number(n, 4)))
    })
}

/// words: as for `firewall`, without the "iptables" in front of what only it has.
fn change(h: &Helper, now: &Now, words: &[&str], asked: Option<&Wish>) -> Result<Change, i32> {
    if let Some(file) = now.files.iter().find(|f| !f.wrong.is_empty() && words != ["off"]) {
        h.say(&file.wrong);
        return h.end(ended::FAILED, format!("The file {} has a mistake, so nothing can be changed from here.", file.path));
    }
    let (words, kept) = match words {
        [rest @ .., "now"] => (rest, false),
        [rest @ .., "kept"] => (rest, true),
        _ => (words, true),
    };
    let mut then = if kept && now.starts() { Then::Save } else { Then::Nothing };
    let mut turns = now.turns();
    let mut sides = false; // is it about all that comes in?
    let mut strangers = vec![];
    let lines = match (words, asked) {
        (_, Some(asked)) => {
            let (new, told) = wish(h, now, asked)?;
            turns = new;
            together(told)
        }
        (["usual", rest @ ..], _) if !rest.is_empty() => {
            let (new, lines) = usual(h, now, rest)?;
            turns = new;
            sides = true;
            lines
        }
        (["iptables", "remove", name, chain, rest @ ..], _) => {
            let mut told = vec![];
            for (side, at) in rules(h, now, name, chain, rest)? {
                let text = &table(&now.sides[side].tables, name).and_then(|t| t.chain(chain)).map_or(&[][..], |c| &c.rules)[at].text;
                told.push((now.sides[side].ip, format!("{name} {chain}"), vec![format!("- {text}")]));
                spliced(&mut turns[side], name, chain, at, 1, vec![]);
            }
            together(told)
        }
        (["iptables", "move", name, chain, rest @ .., to @ ("up" | "down")], _) => {
            let mut told = vec![];
            for (side, at) in rules(h, now, name, chain, rest)? {
                let Some(chained) = part(&mut turns[side].after, name).chains.iter_mut().find(|c| c.name == *chain) else { continue };
                let other = if *to == "up" { at.checked_sub(1) } else { Some(at + 1).filter(|n| *n < chained.rules.len()) };
                let Some(other) = other else { continue }; // it can be the first one for one kind of address only
                chained.rules.swap(at, other);
                let side_sign = if *to == "up" { "^" } else { "v" };
                let lines = vec![format!("{side_sign} {}", chained.rules[other].text), format!("  {}", chained.rules[at].text)];
                told.push((now.sides[side].ip, format!("{name} {chain}"), lines));
            }
            if told.is_empty() {
                return h.end(ended::FAILED, "There is no rule on that side of it.");
            }
            together(told)
        }
        (["iptables", "replace", name, chain, rest @ .., text], _) => {
            let text = typed(h, text)?;
            let found = rules(h, now, name, chain, rest)?;
            let (mut told, both) = (vec![], found.len() == 2);
            let mut comes = false;
            for (side, at) in found {
                let one = &now.sides[side];
                let old = &table(&one.tables, name).and_then(|t| t.chain(chain)).map_or(&[][..], |c| &c.rules)[at].text;
                // a rule that now names an address is only for that kind, and the old one goes for the other kind, too
                let new = if only(&text).is_none_or(|ip| ip == one.ip) { in_words(h, now, one, both, (name, chain), &text)? } else { vec![] };
                comes |= !new.is_empty();
                let mut lines = vec![format!("- {old}")];
                lines.extend(new.iter().map(|r| format!("+ {}", r.text)));
                told.push((one.ip, format!("{name} {chain}"), lines));
                spliced(&mut turns[side], name, chain, at, 1, new);
            }
            if !comes {
                return h.end(ended::FAILED, "This rule is for the other kind of address. Write it as a new one.");
            }
            together(told)
        }
        (["iptables", "write", name, chain, which @ ("4" | "6" | "both"), at @ ("first" | "last"), text], _) => {
            let text = typed(h, text)?;
            let mut told = vec![];
            for (side, turn) in now.sides.iter().zip(&mut turns) {
                if *which != "both" && *which != side.ip.number() || only(&text).is_some_and(|ip| ip != side.ip) {
                    continue;
                }
                let there = table(&side.tables, name).cloned().unwrap_or_else(|| blank(name));
                let Some(there) = there.chain(chain).filter(|c| !c.taken) else { continue };
                let new = in_words(h, now, side, *which == "both", (name, chain), &text)?;
                told.push((side.ip, format!("{name} {chain}"), new.iter().map(|r| format!("+ {}", r.text)).collect()));
                // behind the last rule of Docker, which leads back, nothing counts
                let back = there.rules.last().is_some_and(|r| r.taken && there.name == iptables::FOR_DOCKER);
                spliced(turn, name, chain, if *at == "first" { 0 } else { there.rules.len() - usize::from(back) }, 0, new);
            }
            if told.is_empty() {
                return h.end(ended::FAILED, "This chain isn't there any more, or the rule is for another kind of address.");
            }
            together(told)
        }
        (["iptables", "save"], _) if now.starts() => together(in_files(now)),
        (["iptables", "back", name], _) => {
            let Some(file) = file_of(now, name).filter(|_| is_plain(name)) else { return h.end(WRONG, "Refused: that isn't a file.") };
            let text = done(h, Own::open(&h.pc, format!("{ROOM}/{KEPT}")).and_then(|room| room.bytes(name)))?;
            let mut tables = match h.iptables_loaded(file.ip, &format!("{ROOM}/{KEPT}/{name}"), &String::from_utf8_lossy(&text)) {
                Ok(tables) => tables,
                Err(why) => return h.end(ended::FAILED, why),
            };
            // they can name bridges that nobody knows of any more
            let cards = [now.cards.clone(), iptables::cards(&tables)].concat();
            iptables::sort(&mut tables, &cards);
            for turn in turns.iter_mut().filter(|t| t.ip == file.ip) {
                iptables::sort(&mut turn.before, &cards);
                turn.after = with_own(&turn.before, &tables);
            }
            then = Then::Put(file.ip, text);
            sides = true;
            together(turns.iter().flat_map(|t| told(t.ip, &t.before, &t.after)).collect())
        }
        (["iptables", "on"], _) => {
            if !now.starts() {
                return h.end(ended::MISSING, "Nothing on this PC loads rules of iptables at its start.");
            }
            let nft = || h.nft_start().filter(|start| start.does_something() && h.systemd_says("is-enabled", "nftables.service"));
            if let Some(rival) = rival(h).or_else(|| nft().map(|_| "nftables".into())) {
                return h.end(ended::FAILED, two(&rival));
            }
            then = Then::TurnOn;
            sides = true;
            // iptables shows its own ones, and the page has them
            if !now.is_on() {
                let its = |t: &crew_base::nft::Table| ["ip", "ip6"].iter().any(|family| t.is(family, "filter"));
                strangers = h.nft_strangers(|t| its(t) && t.firewall().is_some_and(|chain| chain.name == "INPUT"));
            }
            // what is at work now only has to be loaded at every start
            let mut file = vec![];
            if now.is_on() {
                // which the files get, and what they have for themselves goes
                file = in_files(now);
            } else {
                let empty = now.files.iter().all(|f| is_empty(&f.tables));
                for turn in &mut turns {
                    let new = if empty { with_simple(turn.ip, &turn.before) } else { now.file(turn.ip).map_or(vec![], |f| f.tables.clone()) };
                    turn.after = with_own(&turn.before, &new);
                }
            }
            let mut lines = together(turns.iter().flat_map(|t| told(t.ip, &t.before, &t.after)).chain(file).collect());
            for unit in now.units().into_iter().filter(|unit| !h.systemd_says("is-enabled", unit)) {
                lines.extend([format!("@ {unit}"), "+ enabled".into()]);
            }
            if lines.is_empty() {
                return h.end(ended::FAILED, "That is so already.");
            }
            lines
        }
        (["off"], _) => {
            then = Then::Off;
            for turn in &mut turns {
                turn.after = with_own(&turn.before, &[]);
            }
            let mut lines = together(turns.iter().flat_map(|t| told(t.ip, &t.before, &t.after)).collect());
            for unit in now.units().into_iter().filter(|unit| h.systemd_says("is-enabled", unit)) {
                lines.extend([format!("@ {unit}"), "- enabled".into()]);
            }
            if lines.is_empty() {
                return h.end(ended::FAILED, "That is so already.");
            }
            lines
        }
        _ => return h.end(WRONG, "Unknown action."),
    };
    let mut lines = lines;
    let is_off = matches!(then, Then::Off);
    if matches!(then, Then::Save) && words != ["iptables", "save"] {
        // the files get all that is at work, also what they don't have yet
        let more = together(in_files(now));
        lines.extend((!more.is_empty()).then(|| "! file".into()).into_iter().chain(more));
    }
    if matches!(then, Then::Save | Then::TurnOn) {
        // a service of the user's own can load the rules for one kind of address only
        let without = turns.iter().filter(|t| now.file(t.ip).is_none() && (!is_empty(&t.before) || !is_empty(&t.after)));
        lines.extend(without.map(|t| format!("! nofile {}", t.ip.name())));
    }
    lines.extend((!strangers.is_empty()).then(|| format!("! strangers {}", strangers.join(", "))));
    lines.extend(turns.iter().any(loses_answers).then(|| "! answers".into()));
    lines.extend(open_side(&turns).filter(|_| sides).map(|ip| format!("! open {}", ip.name())));
    if !matches!(then, Then::Nothing) && !is_off {
        lines.extend(new_sets(now, &turns, matches!(then, Then::TurnOn)).into_iter().map(|set| format!("! sets {set}")));
    }
    Ok(Change { loads: h.iptables_loads(&turns)?, turns, lines, then })
}

/// What changes in the start files when they get the rules at work.
fn in_files(now: &Now) -> Told {
    let sides = now.sides.iter().filter_map(|s| Some((s, now.file(s.ip)?)));
    let more = |(s, f): (&Side, &File)| told(s.ip, &own(&f.tables), &own(&with_own(&f.tables, &s.tables)));
    sides.filter(|(s, f)| !is_kept(&f.tables, &s.tables)).flat_map(more).collect()
}

/// Sets of addresses that rules of the user look into. iptables doesn't save them, and without one of them none of the rules in a start file is loaded.
/// all: also those that the start files have already.
fn new_sets(now: &Now, turns: &[Turn], all: bool) -> Vec<String> {
    let of = |tables: &[Table]| {
        let rules = own(tables).into_iter().flat_map(|t| t.chains).flat_map(|c| c.rules);
        rules.flat_map(|r| sets(&iptables::words(&r.text))).collect::<Vec<_>>()
    };
    let known: Vec<String> = if all { vec![] } else { now.files.iter().flat_map(|f| of(&f.tables)).collect() };
    let mut found: Vec<String> = turns.iter().flat_map(|t| of(&t.after)).filter(|set| !known.contains(set)).collect();
    found.sort_unstable();
    found.dedup();
    found
}

/// In the words of iptables. Not one that would count as the rule of a program: nobody could change or remove it here any more.
fn written(h: &Helper, now: &Now, side: &Side, name: &str, chain: &str, words: &[String]) -> Result<Vec<Rule>, i32> {
    let rules = h.iptables_written(side, name, chain, words)?;
    let mut alone = vec![Table { name: name.into(), chains: vec![Chain { name: chain.into(), rules, ..Chain::default() }] }];
    iptables::sort(&mut alone, &now.cards);
    let rules = alone.remove(0).chains.remove(0).rules;
    if rules.iter().any(|r| r.taken) {
        return h.end(ended::FAILED, "Such a rule belongs to Docker, a virtual machine or another program, and this app leaves those alone.");
    }
    Ok(rules)
}

/// The same for what the user has typed. both: for IPv4 and IPv6.
fn in_words(h: &Helper, now: &Now, side: &Side, both: bool, (name, chain): (&str, &str), words: &[String]) -> Result<Vec<Rule>, i32> {
    let words = if side.ip == Ip::Six { iptables::for_six(words, both) } else { words.to_vec() };
    written(h, now, side, name, chain, &words)
}

impl Change {
    /// To see at once whether it is still the same change. words: what was asked for. That also says whether it is only for now.
    fn text(&self, now: &Now, words: &[&str]) -> String {
        let loads: String = self.loads.iter().map(|load| format!("{}\n{}", load.ip.name(), load.script)).collect();
        format!("{}\n{}\n{loads}{}", words.join(" "), now.is_same(), self.lines.join("\n"))
    }
}

/// preview-firewall, for iptables: what the step would change. Nothing happens yet.
pub fn preview(h: &mut Helper, now: &Now, words: &[&str], asked: Option<&Wish>) -> Step {
    let change = change(h, now, words, asked)?;
    change.lines.iter().for_each(|line| h.say(line));
    h.shown.put("firewall", List::Text(change.text(now, words)));
    Ok(())
}

/// The old rules come back. What programs have changed meanwhile stays. done: the tables that were changed at all.
fn undo(h: &Helper, turns: &[Turn], done: &[Load], cards: &[String]) -> bool {
    let mut fine = true;
    for turn in turns {
        let is_done = |name: &str| done.iter().any(|load| load.ip == turn.ip && load.table == name);
        let of = |all: &[Table], name: &str| table(all, name).cloned().unwrap_or_else(|| blank(name));
        let tried: Vec<Table> =
            names(&turn.before, &turn.after).into_iter().map(|name| of(if is_done(name) { &turn.after } else { &turn.before }, name)).collect();
        // if nobody can tell any more what is there, then what was loaded
        let now = h.iptables_rules(turn.ip, cards).unwrap_or_else(|| tried.clone());
        let old = undone(&turn.before, &tried, &now);
        for ((_, words), (_, numbers)) in script(&now, &old, By::Words).iter().zip(script(&now, &old, By::Number)) {
            fine &= h.iptables_load(turn.ip, words).or_else(|_| h.iptables_load(turn.ip, &numbers)).is_ok();
        }
    }
    fine
}

/// Puts the new rules to work. If one part isn't taken, the others go back.
fn load(h: &Helper, now: &Now, Change { turns, loads, .. }: &Change) -> Step {
    // the last moment to see that nobody else has changed something
    if !turns.iter().all(|t| h.iptables_has(t.ip, &t.before)) {
        return h.end(crate::helper::CHANGED, "The rules have changed meanwhile, so nothing was done. Look at the list again.");
    }
    for (n, one) in loads.iter().enumerate() {
        if let Err(why) = h.iptables_load(one.ip, &one.script) {
            h.say(why);
            return back(h, now, turns, &loads[..n], ended::FAILED, "");
        }
    }
    Ok(())
}

/// loads: what was loaded.
fn back(h: &Helper, now: &Now, turns: &[Turn], loads: &[Load], code: i32, why: &str) -> Step {
    if undo(h, turns, loads, &now.cards) {
        return h.end(code, format!("{why}The old rules are back."));
    }
    let paths = now.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>().join(", ");
    let next = match () {
        () if !now.starts() => "The next start of the PC takes them away.".into(),
        () if now.units().iter().all(|unit| h.systemd_says("is-enabled", unit)) => {
            format!("The next start of the PC loads the old ones again from {paths}.")
        }
        () => format!("They aren't loaded at the start of this PC either, so load them yourself. They are in {paths}."),
    };
    h.end(ended::FAILED, format!("Needs you: the old rules could not be put back. {next}"))
}

/// The change that `preview` has shown.
pub fn run(h: &mut Helper, now: &Now, words: &[&str], asked: Option<&Wish>) -> Step {
    let shown = h.approved("firewall")?;
    let change = change(h, now, words, asked)?;
    if !matches!(shown, List::Text(text) if text == change.text(now, words)) {
        return h.end(crate::helper::CHANGED, "The rules have changed meanwhile, so nothing was done. Look at the list again.");
    }
    if matches!(change.then, Then::Off) {
        return off(h, now, &change);
    }
    let writes = |f: &&File| match change.then {
        Then::Save | Then::TurnOn => true,
        Then::Put(ip, _) => ip == f.ip,
        Then::Nothing | Then::Off => false,
    };
    now.files.iter().filter(writes).try_for_each(|f| may_put(h, &f.path))?;
    if matches!(change.then, Then::TurnOn) && !change.loads.is_empty() {
        keep_live(h, now)?;
    }
    let at_work = !change.loads.is_empty();
    if at_work {
        load(h, now, &change)?;
        if !change.turns.iter().all(|t| h.iptables_has(t.ip, &t.after)) {
            let why = "The rules at work aren't the ones that were shown: another program has changed them in the same moment. ";
            return back(h, now, &change.turns, &change.loads, ended::FAILED, why);
        }
        h.say("The new rules are at work.");
        if !stays(h) {
            return back(h, now, &change.turns, &change.loads, ended::STOPPED, "");
        }
    }
    let done = match change.then {
        Then::Nothing | Then::Off => {
            h.say("They stay until the next start of the PC.");
            Ok(())
        }
        Then::Save => save(h, now).map(|()| needs_start(h, now)),
        Then::Put(ip, text) => now.file(ip).map_or(Ok(()), |file| put_file(h, KEPT, &file.path, 0o600, &text)).map(|()| needs_start(h, now)),
        Then::TurnOn => save(h, now)
            .and_then(|()| now.units().iter().try_for_each(|unit| h.step(&["systemctl", "enable", unit])))
            .map(|()| h.say("They are loaded at every start of the PC.")),
    };
    not_kept(h, done, at_work)
}

/// Rules of the user that are at work and in no file are gone for good with the next step, so there is a copy of them.
fn keep_live(h: &Helper, now: &Now) -> Step {
    for side in &now.sides {
        let file = now.file(side.ip);
        if is_empty(&side.tables) || file.is_some_and(|f| f.wrong.is_empty() && is_kept(&f.tables, &side.tables)) {
            continue;
        }
        let name = file.and_then(|f| f.path.rsplit('/').next()).map_or(format!("{}.rules", side.ip.tool()), String::from);
        let path = keep(h, KEPT, &name, in_file(&own(&side.tables)).as_bytes())?;
        h.say(format!("The rules as they were are kept: {path}"));
    }
    Ok(())
}

/// The tables in the form that iptables-restore reads, without those that nobody uses.
fn in_file(all: &[Table]) -> String {
    let is_used = |t: &&Table| t.name == "filter" || iptables::text(t) != iptables::text(&blank(&t.name));
    // the chain that Docker makes for the user goes with the last rule in it
    let leads = |t: &Table, to: &Chain| t.chains.iter().flat_map(|c| &c.rules).any(|r| goal(r).as_deref() == Some(&to.name));
    let without = |t: &Table| Table { chains: t.chains.iter().filter(|c| !is_unused(c) || leads(t, c)).cloned().collect(), ..t.clone() };
    all.iter().map(without).filter(|t| is_used(&t)).map(|t| iptables::text(&t)).collect()
}

fn needs_start(h: &Helper, now: &Now) {
    for unit in now.units().into_iter().filter(|unit| !h.systemd_says("is-enabled", unit)) {
        h.say(format!("Needs you: {unit} isn't turned on, so its rules are not loaded at the next start of the PC."));
    }
}

/// Writes the rules of the user that are at work into the start files.
fn save(h: &Helper, now: &Now) -> Step {
    let Some(mut sides) = h.iptables_sides() else { return h.end(ended::FAILED, "iptables can't show all of its rules, so nothing was written.") };
    sides.iter_mut().for_each(|side| iptables::sort(&mut side.tables, &now.cards));
    for file in &now.files {
        let Some(live) = sides.iter().find(|side| side.ip == file.ip).map(|side| &side.tables) else {
            return h.end(ended::FAILED, format!("{} says nothing.", file.ip.save()));
        };
        if file.there && is_kept(&file.tables, live) {
            continue;
        }
        let begin = format!("# Written by {}. The files from before are in {ROOM}/{KEPT}.\n", crew_base::names::NAME);
        // what the file has for programs stays in it
        let text = begin + &in_file(&with_own(&file.tables, live));
        put_file(h, KEPT, &file.path, 0o600, text.as_bytes())?;
        if live.iter().flat_map(|t| &t.chains).any(|c| c.taken || c.rules.iter().any(|r| r.taken)) {
            h.say("The rules of other programs aren't in it: they make them anew by themselves.");
        }
    }
    Ok(())
}

/// Takes away the rules of the user, and doesn't load them again. The services are only turned off: stopping them would delete the rules of
/// everybody. There is no trial: nobody is shut out by this.
fn off(h: &Helper, now: &Now, change: &Change) -> Step {
    keep_live(h, now)?;
    load(h, now, change)?;
    let mut left: Vec<String> = now.sides.iter().flat_map(|side| &side.tables).flat_map(|t| held(t).into_iter().chain(carrying(t))).collect();
    left.retain(|name| name != iptables::FOR_DOCKER);
    left.sort_unstable();
    left.dedup();
    if !left.is_empty() {
        h.say(format!("These chains stay, because rules of other programs are in them or lead to them: {}", left.join(", ")));
    }
    for unit in now.units() {
        h.step(&["systemctl", "disable", unit])?;
    }
    let files = now.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>().join(", ");
    h.say(if files.is_empty() { "The rules are off.".into() } else { format!("The rules are off. What is in {files} stays as it is.") });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    const FOUR: &str = "*filter
:INPUT DROP [0:0]
:FORWARD DROP [0:0]
:OUTPUT ACCEPT [0:0]
:DOCKER-USER - [0:0]
:MINE - [0:0]
:f2b-sshd - [0:0]
-A INPUT -p tcp -m tcp --dport 22 -j f2b-sshd
-A INPUT -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT
-A INPUT -i lo -j ACCEPT
-A INPUT -p tcp -m tcp --dport 22 -j ACCEPT
-A INPUT -p tcp -m tcp --dport 80 -j ACCEPT
-A INPUT -j MINE
-A FORWARD -j DOCKER-USER
-A MINE -j REJECT --reject-with icmp-port-unreachable
-A f2b-sshd -j RETURN
COMMIT
";
    const SIX: &str = "*filter
:INPUT DROP [0:0]
:FORWARD ACCEPT [0:0]
:OUTPUT ACCEPT [0:0]
-A INPUT -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT
-A INPUT -i lo -j ACCEPT
-A INPUT -p tcp -m tcp --dport 22 -j ACCEPT
COMMIT
";
    /// What the user has in FOUR, as a file.
    const FILE: &str = "*filter
:INPUT DROP [0:0]
:FORWARD ACCEPT [0:0]
:OUTPUT ACCEPT [0:0]
:MINE - [0:0]
-A INPUT -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT
-A INPUT -i lo -j ACCEPT
-A INPUT -p tcp -m tcp --dport 22 -j ACCEPT
-A INPUT -p tcp -m tcp --dport 80 -j ACCEPT
-A INPUT -j MINE
-A MINE -j REJECT --reject-with icmp-port-unreachable
COMMIT
";
    const PATHS: [&str; 2] = ["/etc/iptables/rules.v4", "/etc/iptables/rules.v6"];
    const BLANK: &str = "*filter\nCOMMIT\n";

    /// iptables as a script: enough of it to keep rules, to change them and to say them. Each chain is a file, and what is tried apart has a folder
    /// of its own.
    const TOOLS: &str = r#"
case "$0" in *ip6*) at=6 ;; *) at=4 ;; esac
cd "$T/$at" || exit 9
say() { [ ! -e "$1/order" ] || while read -r t; do
    echo "*$t"; /bin/cat "$1/$t.chains"
    while read -r c rest; do c=${c#:}; [ ! -s "$1/$t.$c" ] || /bin/sed "s/^/-A $c /" "$1/$t.$c"; done <"$1/$t.chains"
    echo COMMIT; done <"$1/order"; }
table() { t=$2; /bin/grep -qx "$t" "$1/order" 2>/dev/null || { /bin/mkdir -p "$1"; echo "$t" >>"$1/order"; : >"$1/$t.chains"; }; }
line() { read -r word rest <<X
$2
X
    set -- "$1" "$word" "$rest"
    case "$2" in
    '*'*) table "$1" "${2#?}" ;;
    :*) if /bin/grep -q "^$2 " "$1/$t.chains"; then /bin/sed -i "s/^$2 .*/$2 $3/" "$1/$t.chains"; else echo "$2 $3" >>"$1/$t.chains"; fi
        case "$3" in -*) : >"$1/$t.${2#:}" ;; esac ;;
    -A) c=${3%% *}; /bin/grep -q "^:$c " "$1/$t.chains" || echo ":$c ACCEPT [0:0]" >>"$1/$t.chains"; echo "${3#* }" >>"$1/$t.$c" ;;
    -D) f="$1/$t.${3%% *}"; n=${3#* }
        case "$n" in -*) n=$(/bin/grep -nxFe "$n" "$f" | /bin/head -n 1); n=${n%%:*} ;; esac
        [ -n "$n" ] || { echo 'no such rule' >&2; exit 1; }; /bin/sed -i "${n}d" "$f" ;;
    -I) c=${3%% *}; n=${3#* }; text=${n#* }; n=${n%% *}; f="$1/$t.$c"; : >>"$f"
        { /bin/head -n $((n - 1)) "$f"; echo "$text"; /bin/tail -n +$n "$f"; } >"$f.new"; /bin/mv "$f.new" "$f" ;;
    -F) : >"$1/$t.$3" ;;
    -X) /bin/sed -i "/^:$3 /d" "$1/$t.chains" ;;
    esac; }
"#;

    /// A PC with these rules at work and in its files. What iptables gets for the real ones is in the file "loaded".
    fn bench(live: [&str; 2], files: [&str; 2]) -> Bench {
        let b = Bench::new();
        for folder in ["/run/systemd/system", "/proc/sys/net/ipv6", "/t/4", "/t/6"] {
            std::fs::create_dir_all(b.pc.path(folder)).unwrap();
        }
        b.pc.put("/var/lib/here", "");
        b.pc.put("/etc/here", "");
        b.pc.put("/usr/share/netfilter-persistent/plugins.d/15-ip4tables", "");
        b.pc.put("/usr/share/netfilter-persistent/plugins.d/25-ip6tables", "");
        let start = format!("T={}\n{TOOLS}\n", b.pc.path("/t").display());
        for tool in ["iptables", "ip6tables"] {
            // each trial has a new folder, so nothing has to be taken away
            let save = "[ ! -e ../odd ] || { echo \"# Table \\`filter' is incompatible, use 'nft' tool.\"; exit; }; if [ -e trial ]; then read -r n <trial; /bin/mv trial old; say \"apart$n\"; else say live; fi";
            let trial =
                "[ -e trial ] || { n=$(/bin/ls | /bin/grep -c apart); echo \"$n\" >trial; }; read -r n <trial; to=apart$n; /bin/mkdir -p \"$to\"";
            b.program(&format!("{tool}-save"), &format!("{start} {save}"));
            b.program(
                &format!("{tool}-restore"),
                &format!(
                    "{start} shift 2; case \"$1 $2\" in '-n -t') to= ;; '-n '*) to=live ;; *) {trial}; exec <\"$1\" ;; esac\n\
                     all=$(/bin/cat); case \"$all\" in *nonsense*) echo \"$0: nonsense\" >&2; [ ! -e trial ] || /bin/mv trial old; exit 2 ;; esac\n\
                     [ ! -e ../numbers ] || ! echo \"$all\" | /bin/grep -q '^-D [^ ]* -' || {{ echo 'Bad rule' >&2; exit 2; }}\n\
                     [ \"$to\" != live ] || [ ! -e ../refused ] || ! echo \"$all\" | /bin/grep -qxF \"$(/bin/cat ../refused)\" || {{ echo 'not now' >&2; exit 4; }}\n\
                     [ \"$to\" != live ] || {{ echo \"== $at\"; echo \"$all\"; }} >>../loaded\n\
                     [ -z \"$to\" ] || while read -r one; do line \"$to\" \"$one\"; done <<X\n$all\nX\n\
                     [ \"$to\" != live ] || [ ! -e ../meanwhile ] || {{ /bin/mv ../meanwhile ../old; t=filter; line live '-A FORWARD -j DOCKER-NEW'; }}"
                ),
            );
            b.program(
                tool,
                &format!(
                    "{start} [ \"$1\" != --version ] || {{ echo 'iptables v1.8.13 (nf_tables)'; exit; }}\n\
                     shift 3; {trial}; table \"$to\" \"$1\"; shift; [ \"$1\" != -N ] || {{ line \"$to\" \":$2 - [0:0]\"; exit; }}\n\
                     case \"$*\" in *nonsense*) echo \"$0: nonsense\" >&2; /bin/mv trial old; exit 2 ;; esac\n\
                     all=; for w; do case \"$w\" in *' '*) w=\"\\\"$w\\\"\" ;; esac; all=\"$all $w\"; done; line \"$to\" \"${{all# }}\""
                ),
            );
        }
        for (n, text) in live.iter().enumerate() {
            let folder = b.pc.path(["/t/4", "/t/6"][n]);
            b.pc.put("/t/start", text);
            let ran =
                std::process::Command::new("/bin/sh").arg(b.bin().join(Ip::BOTH[n].restore())).args(["-w", "10"]).arg(b.pc.path("/t/start")).status();
            assert!(ran.unwrap().success());
            let trial = std::fs::read_to_string(folder.join("trial")).unwrap();
            std::fs::rename(folder.join(format!("apart{}", trial.trim())), folder.join("live")).unwrap();
            std::fs::rename(folder.join("trial"), folder.join("old")).unwrap();
        }
        for (path, text) in PATHS.into_iter().zip(files).filter(|(_, text)| !text.is_empty()) {
            b.pc.put(path, text);
        }
        enabled(&b, true);
        b
    }

    fn enabled(b: &Bench, on: bool) {
        let on = if on { 0 } else { 1 };
        b.program(
            "systemctl",
            &format!(
                "case \"$*\" in 'show -p ExecStart netfilter-persistent.service') echo 'ExecStart={{ path=/usr/sbin/netfilter-persistent ; }}' ;; \
                 'is-enabled --quiet netfilter-persistent.service') exit {on} ;; is-*) exit 3 ;; show*) ;; *) echo \"DID $*\" ;; esac"
            ),
        );
    }

    fn loaded(b: &Bench) -> String {
        let text = std::fs::read_to_string(b.pc.path("/t/loaded")).unwrap_or_default();
        b.pc.put("/t/loaded", "");
        text
    }

    fn live(b: &Bench) -> [Vec<Table>; 2] {
        Ip::BOTH.map(|ip| b.helper().iptables_rules(ip, &[]).unwrap())
    }

    /// Looks at the change, and does it with this answer.
    fn tries(b: &Bench, words: &str, answer: &str) -> (String, Step, String, String) {
        let mut h = b.helper();
        let shown = h.act(&format!("preview-firewall {words}"));
        let list = b.said();
        assert_eq!(loaded(b), "", "a look changes nothing");
        if shown.is_err() {
            return (list, shown, String::new(), String::new());
        }
        b.says(answer);
        let end = h.act(&format!("firewall {words}"));
        (list, end, b.said(), loaded(b))
    }

    fn seen(ip: u32, n: u32, text: &str) -> String {
        format!("{ip}:{n}:{}", mark(text))
    }

    fn script(before: &[Table], after: &[Table]) -> String {
        super::script(before, after, By::Number).into_iter().map(|(_, script)| script).collect()
    }

    const WEB: &str = "-p tcp -m tcp --dport 80 -j ACCEPT";
    const SSH: &str = "-p tcp -m tcp --dport 22 -j ACCEPT";

    fn tables(rules: &[&str]) -> Vec<Table> {
        let text: String = rules.iter().map(|r| format!("{r}\n")).collect();
        iptables::read(&format!("*filter\n:INPUT ACCEPT [0:0]\n:FORWARD ACCEPT [0:0]\n{text}COMMIT\n"))
    }

    #[test]
    fn what_can_be_one_rule() {
        let fits = |text: &str| is_rule(&iptables::words(text));
        for text in [
            "-p tcp -m tcp --dport 22 -j ACCEPT",
            "-s 192.0.2.0/24 ! -i lo -m comment --comment \"a -b; c\" -j MINE",
            "-m statistic --mode random --probability 0.5 -j DROP",
            "--protocol udp --jump DROP",
            "--jump=DROP",
            "-m set --match-set bad src -g MINE",
        ] {
            assert!(fits(text), "{text}");
        }
        for text in [
            "",
            "-j",
            "-j ACCEPT -m",
            "-j ACCEPT --modprobe=/tmp/x",
            "-j ACCEPT --modprobe /tmp/x",
            "-j ACCEPT --mod /tmp/x",
            "-j ACCEPT --m /tmp/x",
            "-j ACCEPT -M /tmp/x",
            "-m bpf --object-pinned /tmp/x -j ACCEPT",
            "-m bpf --obj=/tmp/x -j ACCEPT",
            "-j ../../tmp/x",
            "-m ../../tmp/x -j ACCEPT",
            "--match=../x -j ACCEPT",
            "--mat ../x -j ACCEPT",
            "--j ../x",
            "-j ACCEPT -F",
            "-jDROP",
            "-t nat -j ACCEPT",
            "-A INPUT -j ACCEPT",
            "-j ACCEPT --",
        ] {
            assert!(!fits(text), "{text}");
        }
    }

    #[test]
    fn rules_for_one_kind_of_address() {
        for (text, ip) in [
            ("-s 192.0.2.0/24 -j ACCEPT", Some(Ip::Four)),
            ("-j DNAT --to-destination 192.0.2.7:80", Some(Ip::Four)),
            ("-d fe80::/10 -j ACCEPT", Some(Ip::Six)),
            ("-d ::ffff:192.0.2.1 -j ACCEPT", Some(Ip::Six)),
            ("-p icmpv6 -j ACCEPT", Some(Ip::Six)),
            ("-j REJECT --reject-with icmp6-adm-prohibited", Some(Ip::Six)),
            ("-p icmp -j ACCEPT", None),
            ("--protocol=icmpv6 -j ACCEPT", Some(Ip::Six)),
            ("--source=192.0.2.0/24 -j ACCEPT", Some(Ip::Four)),
            ("-p icmp --icmp-type timestamp-request -j DROP", Some(Ip::Four)),
            ("-m comment --comment icmp6 -j DROP", None),
            ("-s host.example -j ACCEPT", None),
            ("-m comment --comment 1.2.3.4 -j DROP", None),
        ] {
            assert_eq!(only(&iptables::words(text)), ip, "{text}");
        }
    }

    #[test]
    fn rules_of_programs_stay() {
        let base = tables(&["-A INPUT -j f2b-a", "-A INPUT -p tcp -j ACCEPT", "-A INPUT -j ts-input", "-A FORWARD -j DOCKER-USER"]);
        let new = tables(&["-A INPUT -j f2b-old", "-A INPUT -p udp -j ACCEPT", "-A INPUT -p sctp -j ACCEPT"]);
        let all = with_own(&base, &new);
        let texts = |all: &[Table]| all[0].chain("INPUT").unwrap().rules.iter().map(|r| r.text.clone()).collect::<Vec<_>>();
        assert_eq!(texts(&all), ["-j f2b-a", "-p udp -j ACCEPT", "-p sctp -j ACCEPT", "-j ts-input"]);
        assert_eq!(all[0].chain("FORWARD").unwrap().rules.len(), 1);
        assert!(same(&all, &new) && !same(&all, &base));
        // nothing of the user is left, but all of the others
        let off = with_own(&base, &[]);
        assert_eq!(texts(&off), ["-j f2b-a", "-j ts-input"]);
        assert!(is_empty(&off) && !is_empty(&base));
    }

    #[test]
    fn a_chain_that_can_not_go() {
        let b = bench([&FOUR.replace("-A MINE", "-A f2b-sshd -j MINE\n-A MINE"), SIX], [FILE, SIX]);
        let (_, end, said, _) = tries(&b, "off", "");
        assert_eq!(end, Ok(()));
        assert!(said.starts_with("These chains stay, because rules of other programs are in them or lead to them: MINE\nDID disable"), "{said}");
        let all = live(&b);
        assert_eq!((all[0][0].chain("MINE").unwrap().rules.len(), all[0][0].chain("INPUT").unwrap().rules.len()), (1, 1));
    }

    #[test]
    fn only_what_is_different_is_loaded() {
        let mut one = tables(&["-A INPUT -p tcp -j ACCEPT", "-A INPUT -p udp -j ACCEPT", "-A INPUT -p sctp -j ACCEPT"]);
        assert_eq!(script(&one, &one), "");
        let mut two = one.clone();
        two[0].chains[0].rules.remove(1);
        two[0].chains[0].drops = Some(true);
        assert_eq!(script(&one, &two), "*filter\n:INPUT DROP [0:0]\n-D INPUT 2\nCOMMIT\n");
        assert_eq!(script(&two, &one), "*filter\n:INPUT ACCEPT [0:0]\n-I INPUT 2 -p udp -j ACCEPT\nCOMMIT\n");
        // all chains come before the rules that lead to them, and go after them
        one[0].chains.push(Chain { name: "MINE".into(), rules: vec![Rule { text: "-j DROP".into(), taken: false }], ..Chain::default() });
        let both = "*filter\n:INPUT ACCEPT [0:0]\n:MINE - [0:0]\n-I INPUT 2 -p udp -j ACCEPT\n-I MINE 1 -j DROP\nCOMMIT\n";
        assert_eq!(script(&two, &one), both);
        assert_eq!(script(&one, &two), "*filter\n:INPUT DROP [0:0]\n-D INPUT 2\n-F MINE\n-X MINE\nCOMMIT\n");
        // what goes past a rule of a program moves, and not the other one
        let one = tables(&["-A INPUT -p tcp -j ACCEPT", "-A INPUT -p udp -j ACCEPT", "-A INPUT -j f2b-a", "-A INPUT -p sctp -j ACCEPT"]);
        let two = tables(&["-A INPUT -j f2b-a", "-A INPUT -p tcp -j ACCEPT", "-A INPUT -p udp -j ACCEPT", "-A INPUT -p sctp -j ACCEPT"]);
        let past = "*filter\n-D INPUT 2\n-D INPUT 1\n-I INPUT 2 -p tcp -j ACCEPT\n-I INPUT 3 -p udp -j ACCEPT\nCOMMIT\n";
        assert_eq!(script(&one, &two), past);
        assert_eq!(script(&two, &one), "*filter\n-D INPUT 3\n-D INPUT 2\n-I INPUT 1 -p tcp -j ACCEPT\n-I INPUT 2 -p udp -j ACCEPT\nCOMMIT\n");
        // a table that isn't there yet
        let mut nat = two.clone();
        part(&mut nat, "nat").chains[0].rules.push(Rule { text: "-j REDIRECT".into(), taken: false });
        assert_eq!(script(&two, &nat), "*nat\n-I PREROUTING 1 -j REDIRECT\nCOMMIT\n");
        // a rule that goes is named by its words, unless there are two of them
        let words = |one: &[&str], two: &[&str]| super::script(&tables(one), &tables(two), By::Words).remove(0).1;
        let (a, b) = ("-A INPUT -p tcp -j ACCEPT", "-A INPUT -p udp -j ACCEPT");
        assert_eq!(words(&[a, b], &[a]), "*filter\n-D INPUT -p udp -j ACCEPT\nCOMMIT\n");
        assert_eq!(words(&[a, b, a, b], &[a, b, b]), "*filter\n-D INPUT 3\nCOMMIT\n");
    }

    #[test]
    fn each_rule_of_a_program_keeps_its_place() {
        let texts = |base: &[&str], new: &[&str]| {
            let of = |all: &[&str]| {
                tables(&all.iter().map(|r| format!("-A INPUT -j {r}")).collect::<Vec<_>>().iter().map(String::as_str).collect::<Vec<_>>())
            };
            let rules = with_own(&of(base), &of(new)).remove(0).chains.remove(0).rules;
            rules.iter().map(|r| r.text.replace("-j ", "")).collect::<Vec<_>>().join(" ")
        };
        for (base, new, all) in [
            // nothing of the user changes, so nothing moves
            (&["A", "f2b-a", "B", "DOCKER", "C"][..], &["A", "B", "C"][..], "A f2b-a B DOCKER C"),
            // one goes, one comes, one takes the place of another
            (&["A", "f2b-a", "B", "DOCKER", "C"], &["A", "C"], "A f2b-a DOCKER C"),
            (&["A", "f2b-a", "B"], &["A", "X", "B"], "A f2b-a X B"),
            (&["A", "f2b-a", "B", "DOCKER"], &["A", "X"], "A f2b-a X DOCKER"),
            (&["f2b-a", "A", "DOCKER"], &["A", "X"], "f2b-a A DOCKER X"),
            (&["f2b-a"], &["A", "B"], "f2b-a A B"),
            (&["A", "f2b-a"], &[], "f2b-a"),
            // the file has nothing of programs, or something from another day
            (&[], &["A", "f2b-old"], "A"),
        ] {
            assert_eq!(texts(base, new), all, "{base:?} {new:?}");
        }
    }

    #[test]
    fn chains_that_programs_lead_to() {
        let base = iptables::read(
            "*filter\n:INPUT ACCEPT [0:0]\n:KUBE-X - [0:0]\n:MINE - [0:0]\n:DEEP - [0:0]\n:LONE - [0:0]\n-A INPUT -j LONE\n\
             -A KUBE-X -j MINE\n-A MINE -j DEEP\n-A LONE -j MINE\nCOMMIT\n",
        );
        let off = with_own(&base, &[]);
        let names: Vec<&str> = off[0].chains.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["INPUT", "KUBE-X", "MINE", "DEEP", "FORWARD", "OUTPUT"]);
        assert_eq!(off[0].chain("MINE").unwrap().rules.len(), 1);
        assert_eq!(script(&base, &off), "*filter\n-D INPUT 1\n-F LONE\n-X LONE\nCOMMIT\n");
    }

    #[test]
    fn what_is_different_in_words() {
        let words =
            |one: &[&str], two: &[&str]| told(Ip::Four, &tables(one), &tables(two)).into_iter().flat_map(|(_, _, lines)| lines).collect::<Vec<_>>();
        let (a, b, c) = ("-A INPUT -j A", "-A INPUT -j B", "-A INPUT -j C");
        assert_eq!(words(&[a, b], &[a, b]), [""; 0]);
        assert_eq!(words(&[a, b], &[a, c]), ["- -j B", "+ -j C"]);
        // only the order, and one of two that are the same
        assert_eq!(words(&[a, b, c], &[c, a, b]), ["^ -j C", "  -j A"]);
        assert_eq!(words(&[a, b, c], &[b, c, a]), ["v -j A", "  -j C"]);
        assert_eq!(words(&[a, b, a], &[a, b]), ["- -j A"]);
        assert_eq!(words(&[a, b], &[a, b, a]), ["+ -j A"]);
    }

    #[test]
    fn long_lists_of_programs() {
        let many: String = (0..500).map(|n| format!("-A f2b-sshd -s 192.0.2.{n}/32 -j DROP\n")).collect();
        let own: String = (0..500).map(|n| format!("-A INPUT -s 192.0.2.{n}/32 -j DROP\n")).collect();
        let text = format!("*filter\n:f2b-sshd - [0:0]\n{many}{own}-A f2b-sshd -j RETURN\nCOMMIT\n");
        let lines = short(&text);
        assert_eq!(lines.len(), 2 + 201 + 500 + 1 + 1);
        // and what comes behind them in the list of nftables is still seen
        let b = bench([FOUR, SIX], [FILE, SIX]);
        let bans: String = (0..5000).map(|n| format!("\\t\\tip saddr 192.0.2.{n} drop\\n")).collect();
        b.program(
            "nft",
            &format!("printf 'table ip filter {{\\n\\tchain INPUT {{\\n\\t}}\\n\\tchain f2b-a {{\\n{bans}\\t}}\\n}}\\ntable inet zz {{\\n}}\\n'"),
        );
        b.helper().act("look-firewall").unwrap();
        let said = b.said();
        assert!(said.contains("\t\t…\n\t}\n}\ntable inet zz {\n") && said.lines().count() < 400);
        assert!(iptables::read(&lines.join("\n"))[0].chain("f2b-sshd").unwrap().rules.len() > iptables::SHOWN);
    }

    /// Any change of a chain comes out right, and moves no rule of a program that isn't itself in another order.
    #[test]
    fn any_change_of_a_chain() {
        let mut seed = 7u64;
        let mut roll = |below: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize % below
        };
        for _ in 0..500 {
            let theirs = ["-j f2b-a", "-j DOCKER", "-j ts-input"];
            let mut mixed = || {
                let mut all: Vec<Rule> = theirs.map(|text| Rule { text: text.into(), taken: true }).to_vec();
                for _ in 0..roll(6) {
                    all.insert(roll(all.len() + 1), Rule { text: format!("-j {}", ["A", "B", "C", "D"][roll(4)]), taken: false });
                }
                all
            };
            let (old, new) = (mixed(), mixed());
            let of = |rules: &[Rule]| {
                vec![Table { name: "filter".into(), chains: vec![Chain { name: "INPUT".into(), rules: rules.to_vec(), ..Chain::default() }] }]
            };
            let mut now: Vec<String> = old.iter().map(|r| r.text.clone()).collect();
            for line in script(&of(&old), &of(&new)).lines() {
                let mut words = line.splitn(4, ' ');
                let (what, _, at) = (words.next().unwrap(), words.next(), words.next().map_or(0, |n| n.parse::<usize>().unwrap()));
                match what {
                    "-D" => assert!(!theirs.contains(&now.remove(at - 1).as_str())),
                    "-I" => now.insert(at - 1, words.next().unwrap().into()),
                    _ => {}
                }
            }
            assert!(now.iter().eq(new.iter().map(|r| &r.text)), "{old:?} {new:?} {now:?}");
        }
    }

    #[test]
    fn what_others_change_meanwhile_stays() {
        let before = tables(&["-A INPUT -p tcp -j ACCEPT", "-A INPUT -p udp -j ACCEPT"]);
        let after = tables(&["-A INPUT -p tcp -j ACCEPT", "-A INPUT -j DROP"]);
        let now = tables(&["-A INPUT -j f2b-new", "-A INPUT -p tcp -j ACCEPT", "-A INPUT -j DROP"]);
        let back = undone(&before, &after, &now);
        let texts: Vec<&str> = back[0].chains[0].rules.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, ["-j f2b-new", "-p tcp -j ACCEPT", "-p udp -j ACCEPT"]);
        assert!(script(&before, &undone(&before, &after, &after)).is_empty());
        // what somebody has put in front of all stays in front, also when the first one was tried
        let texts = |before: &[&str], after: &[&str], now: &[&str]| {
            let of = |all: &[&str]| {
                let rules = all.iter().map(|name| Rule { text: format!("-j {name}"), taken: name.starts_with("f2b") }).collect();
                vec![Table { name: "filter".into(), chains: vec![Chain { name: "INPUT".into(), rules, ..Chain::default() }] }]
            };
            let all = undone(&of(before), &of(after), &of(now)).remove(0).chains.remove(0).rules;
            all.iter().map(|r| r.text.replace("-j ", "")).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(texts(&["A", "B"], &["X", "B"], &["f2b-a", "X", "B"]), "f2b-a A B");
        assert_eq!(texts(&["A", "B", "C"], &["A", "C"], &["A", "C", "f2b-a"]), "A B C f2b-a");
        // somebody else has taken one of two away, and moved another
        assert_eq!(texts(&["A", "B", "A"], &["A", "B", "A", "X"], &["B", "A", "X"]), "B A");
        assert_eq!(texts(&["f2b-a", "A", "B"], &["f2b-a", "B"], &["B", "f2b-a"]), "B f2b-a A");
    }

    /// The bridge of a container has any name, and is known from only one of the lists.
    #[test]
    fn a_bridge_that_only_one_list_names() {
        let docker = "*filter\n:FORWARD DROP [0:0]\n:DOCKER - [0:0]\n:DOCKER-BRIDGE - [0:0]\n-A FORWARD -j DOCKER-BRIDGE\n\
                      -A DOCKER-BRIDGE -o lan5 -j DOCKER\nCOMMIT\n";
        let nat = "*nat\n:POSTROUTING ACCEPT [0:0]\n-A POSTROUTING -s 172.30.0.0/16 ! -o lan5 -j MASQUERADE\nCOMMIT\n";
        // it is gone by now, and the file is from before that
        let b = bench([&format!("{FOUR}{nat}"), SIX], [&format!("{docker}{nat}"), SIX]);
        for _ in 0..3 {
            let _ = tries(&b, "iptables save", "");
            assert_eq!(b.pc.read(PATHS[0]).unwrap().matches("172.30.0.0").count(), 1);
        }
        b.helper().act("look-firewall").unwrap();
        let said = b.said();
        assert!(said.contains(" same enabled\n") && said.contains("@@ cards\nlan5\n@@ ip4\n"), "{said}");
        // IPv4 names it, and a rule for IPv6 comes back to its place
        let rules = ["-i lan5 -o eth0 -j ACCEPT", "-i eth1 -j DROP", "-i eth2 -j DROP"];
        let six = format!("*filter\n:FORWARD ACCEPT [0:0]\n{}COMMIT\n", rules.map(|r| format!("-A FORWARD {r}\n")).concat());
        let b = bench([docker, &six], ["", ""]);
        let (_, end, ..) = tries(&b, &format!("iptables remove filter FORWARD {}", seen(6, 2, rules[1])), "back");
        assert_eq!(end, Err(ended::STOPPED));
        let texts: Vec<String> = live(&b)[1][0].chain("FORWARD").unwrap().rules.iter().map(|r| r.text.clone()).collect();
        assert_eq!(texts, rules);
    }

    /// fail2ban can be told to put its rules into a chain of the user.
    #[test]
    fn rules_of_programs_in_a_chain_of_the_user() {
        let tcp = "-A INPUT -p tcp -j TCP\n-A TCP -p tcp -m multiport --dports 22 -j f2b-sshd\n-A TCP -p tcp -m tcp --dport 80 -j ACCEPT\n";
        let four = FOUR.replace(":MINE", ":TCP - [0:0]\n:MINE").replace("-A INPUT -j MINE\n", &format!("{tcp}-A INPUT -j MINE\n"));
        let b = bench([&four, SIX], [FILE, SIX]);
        let (_, end, said, _) = tries(&b, "off", "");
        assert_eq!(end, Ok(()));
        assert!(said.contains("These chains stay, because rules of other programs are in them or lead to them: TCP\n"), "{said}");
        // the file has no chain TCP
        assert!(said.starts_with("The rules as they were are kept: /var/lib/tux-crew/iptables/rules.v4\n"), "{said}");
        let all = live(&b);
        let texts = |chain: &str| all[0][0].chain(chain).unwrap().rules.iter().map(|r| r.text.clone()).collect::<Vec<_>>();
        assert_eq!(texts("INPUT"), ["-p tcp -m tcp --dport 22 -j f2b-sshd", "-p tcp -j TCP"]);
        assert_eq!(texts("TCP"), ["-p tcp -m multiport --dports 22 -j f2b-sshd"]);
        // nothing of the user decides anything there
        b.helper().act("look-firewall").unwrap();
        assert!(b.said().starts_with("@@ kind iptables off\n"));
    }

    #[test]
    fn what_the_files_lose() {
        let vpn = "*filter\n:INPUT ACCEPT [0:0]\n:FORWARD ACCEPT [0:0]\n-A FORWARD -i wg0 -j ACCEPT\nCOMMIT\n";
        let b = bench([vpn, BLANK], [FILE, SIX]);
        enabled(&b, false);
        // a rule that only lets something through makes no firewall: the one in the files is turned on, and there is a copy of what goes
        assert!((b.helper().act("look-firewall"), b.said()).1.starts_with("@@ kind iptables off\n"));
        let (list, end, said, _) = tries(&b, "iptables on", "stay");
        assert!(list.contains(&format!("+ {WEB}\n")) && list.contains("- -i wg0 -j ACCEPT\n"), "{list}");
        assert!(list.contains("(IPv6)\n- policy ACCEPT\n") && list.ends_with("@ netfilter-persistent.service\n+ enabled\n"), "{list}");
        assert!(end == Ok(()) && said.starts_with("The rules as they were are kept: /var/lib/tux-crew/iptables/rules.v4\n"), "{said}");
        assert!(b.pc.word("/var/lib/tux-crew/iptables/rules.v4").contains("-A FORWARD -i wg0 -j ACCEPT\n"));
        // rules of nftables that somebody has loaded are at work, too. Those of iptables stand in the same list
        let b = bench([vpn, BLANK], [FILE, SIX]);
        enabled(&b, false);
        let table = |name: &str, chain: &str| {
            format!("table {name} {{ # handle 1\n\tchain {chain} {{ # handle 1\n\t\ttype filter hook input priority filter; policy drop;\n\t}}\n}}\n")
        };
        for name in ["inet mine", "inet filter", "ip mine"] {
            b.program("nft", &format!("echo '{}{}'", table(name, "INPUT"), table("ip filter", "INPUT")));
            let (list, ..) = tries(&b, "iptables on", "");
            assert!(list.contains(&format!("\n! strangers {name}\n")), "{list}");
        }
        // this is at work, so the files get it, and all that is in them goes
        let b = bench([&vpn.replace("INPUT ACCEPT", "INPUT DROP"), BLANK], [FILE, SIX]);
        enabled(&b, false);
        let (list, ..) = tries(&b, "iptables on", "");
        assert!(list.contains(&format!("- {WEB}\n")) && list.contains("+ -i wg0 -j ACCEPT\n"), "{list}");
        assert!(
            list.contains("(IPv6)\n- policy DROP\n") && list.ends_with("+ enabled\n! answers\n! open IPv6\n") || list.ends_with("! open IPv6\n"),
            "{list}"
        );
        // a chain without rules
        let b = bench([&SIX.replace("COMMIT", ":LONE - [0:0]\nCOMMIT"), SIX], [SIX, SIX]);
        assert_eq!(tries(&b, "iptables save", "").0, "@ filter LONE (IPv4)\n+ chain LONE\n");
    }

    #[test]
    fn looking() {
        let b = bench([FOUR, SIX], [FILE, SIX]);
        assert_eq!(b.helper().act("look-firewall"), Ok(()));
        let said = b.said();
        let first = format!("@@ kind iptables on\n@@ start {},{} same enabled\n@@ copies\n@@ ip4\n{FOUR}@@ ip6\n{SIX}", PATHS[0], PATHS[1]);
        assert!(said.starts_with(&first), "{said}");
        // other rules in one of the files, none in it, or something wrong
        let start = |b: &Bench| {
            b.helper().act("look-firewall").unwrap();
            let said = b.said();
            said.lines().skip(1).take_while(|l| *l != "@@ copies").collect::<Vec<_>>().join("\n").replace(&PATHS.join(","), "FILES")
        };
        b.pc.put(PATHS[1], FILE);
        assert_eq!(start(&b), "@@ start FILES other enabled");
        for path in PATHS {
            b.pc.put(path, BLANK);
        }
        enabled(&b, false);
        assert_eq!(start(&b), "@@ start FILES empty disabled");
        b.pc.put(PATHS[1], "nonsense");
        assert!(start(&b).starts_with(&format!("@@ start FILES wrong disabled\n{}\n", PATHS[1])), "{}", start(&b));
        PATHS.iter().for_each(|path| std::fs::remove_file(b.pc.path(path)).unwrap());
        assert_eq!(start(&b), "@@ start FILES none disabled");
    }

    #[test]
    fn who_loads_the_rules() {
        let b = bench([FOUR, SIX], ["", ""]);
        std::fs::rename(b.pc.path("/usr/share/netfilter-persistent"), b.pc.path("/usr/share/old")).unwrap();
        let files = |b: &Bench| b.helper().iptables().unwrap().files.iter().map(|f| format!("{} {}", f.unit, f.path)).collect::<Vec<_>>();
        assert_eq!(files(&b), [""; 0]);
        // Arch
        b.program(
            "systemctl",
            "case \"$4\" in iptables.service) echo '{ argv[]=/usr/bin/iptables-restore /etc/iptables/iptables.rules ; }' ;; \
             ip6*) echo '{ argv[]=/usr/bin/ip6tables-restore /etc/iptables/ip6tables.rules ; }' ;; esac",
        );
        assert_eq!(files(&b), ["iptables.service /etc/iptables/iptables.rules", "ip6tables.service /etc/iptables/ip6tables.rules"]);
        // Fedora
        b.program(
            "systemctl",
            "case \"$4\" in iptables.service) echo '{ path=/usr/libexec/iptables/iptables.init ; argv[]=/usr/libexec/iptables/iptables.init start ; }' ;; \
             ip6*) echo '{ path=/usr/libexec/iptables/ip6tables.init ; }' ;; esac",
        );
        assert_eq!(files(&b), ["iptables.service /etc/sysconfig/iptables", "ip6tables.service /etc/sysconfig/ip6tables"]);
        // without IPv6
        std::fs::remove_dir(b.pc.path("/proc/sys/net/ipv6")).unwrap();
        assert_eq!(files(&b), ["iptables.service /etc/sysconfig/iptables"]);
        assert_eq!(b.helper().iptables().unwrap().sides.len(), 1);
    }

    #[test]
    fn a_change_that_stays() {
        let b = bench([FOUR, SIX], [FILE, SIX]);
        let (list, end, said, loaded) = tries(&b, "rule allow in tcp:443 any any kept", "stay");
        let rule = "-p tcp -m tcp --dport 443 -j ACCEPT";
        assert_eq!(list, format!("@ filter INPUT (IPv4, IPv6)\n+ {rule}\n"));
        assert_eq!(end, Ok(()), "{said}");
        // in front of the one that turns away all else
        assert_eq!(loaded, format!("== 4\n*filter\n-I INPUT 6 {rule}\nCOMMIT\n== 6\n*filter\n-I INPUT 4 {rule}\nCOMMIT\n"));
        let others = "The rules of other programs aren't in it: they make them anew by themselves.";
        let written = PATHS.map(|path| {
            let kept = path.replace("/etc/", "/var/lib/tux-crew/");
            format!("The file as it was is kept: {kept}\nThe rules are in {path}.\n")
        });
        assert_eq!(said, format!("The new rules are at work.\n{}{others}\n{}", written[0], written[1]));
        let file = b.pc.read(PATHS[0]).unwrap();
        assert!(file.starts_with("# Written by Tux Crew.") && file.contains(rule), "{file}");
        assert!(!file.contains("f2b") && !file.contains("DOCKER") && file.contains(":FORWARD ACCEPT"), "{file}");
        assert_eq!(b.pc.read("/var/lib/tux-crew/iptables/rules.v4").as_deref(), Some(FILE));
        // and now it is there already
        let (list, end, ..) = tries(&b, "rule allow in tcp:443 any any kept", "stay");
        assert_eq!((list.as_str(), end), ("This rule is there already.\n", Err(ended::FAILED)));
    }

    #[test]
    fn a_change_that_nobody_wants() {
        let b = bench([FOUR, SIX], [FILE, SIX]);
        let before = live(&b);
        let (_, end, said, loaded) = tries(&b, "rule deny in tcp:80 any any kept", "back");
        assert_eq!((end, said.as_str()), (Err(ended::STOPPED), "The new rules are at work.\nThe old rules are back.\n"));
        assert!(
            loaded.ends_with(
                "== 4\n*filter\n-D INPUT -p tcp -m tcp --dport 80 -j DROP\nCOMMIT\n== 6\n*filter\n-D INPUT -p tcp -m tcp --dport 80 -j DROP\nCOMMIT\n"
            ),
            "{loaded}"
        );
        assert_eq!(live(&b), before);
        assert_eq!(b.pc.read(PATHS[0]).as_deref(), Some(FILE));
        // only for now
        let (_, end, said, _) = tries(&b, "rule deny in tcp:80 any any now", "stay");
        assert_eq!((end, said.as_str()), (Ok(()), "The new rules are at work.\nThey stay until the next start of the PC.\n"));
        assert_eq!(b.pc.read(PATHS[0]).as_deref(), Some(FILE));
    }

    #[test]
    fn another_program_changes_rules_in_the_same_moment() {
        let b = bench([FOUR, SIX], [FILE, SIX]);
        b.pc.put("/t/meanwhile", "");
        let (_, end, said, _) = tries(&b, "rule allow in tcp:443 any any kept", "stay");
        assert_eq!(end, Err(ended::FAILED));
        assert!(said.ends_with("another program has changed them in the same moment. The old rules are back.\n"), "{said}");
        let all = live(&b);
        let texts = |all: &[Table], chain: &str| all[0].chain(chain).unwrap().rules.iter().map(|r| r.text.clone()).collect::<Vec<_>>();
        assert_eq!(texts(&all[0], "FORWARD"), ["-j DOCKER-USER", "-j DOCKER-NEW"]);
        assert_eq!(texts(&all[0], "INPUT").len(), 6);
        // between the look and the yes
        let mut h = b.helper();
        h.act("preview-firewall rule allow in tcp:443 any any kept").unwrap();
        std::fs::write(b.pc.path("/t/4/live/filter.INPUT"), "-p sctp -j ACCEPT\n").unwrap();
        assert_eq!(h.act("firewall rule allow in tcp:443 any any kept"), Err(crate::helper::CHANGED));
        assert_eq!(loaded(&b), "");
    }

    #[test]
    fn nothing_that_was_not_shown() {
        let b = bench([FOUR, SIX], [FILE, SIX]);
        let mut h = b.helper();
        h.act("preview-firewall rule allow in tcp:443 any any now").unwrap();
        assert_eq!(h.act("firewall rule allow in tcp:443 any any kept"), Err(crate::helper::CHANGED));
        assert!(h.act("firewall rule allow in tcp:443 any any kept").is_err());
        h.act("preview-firewall rule allow in tcp:443 any any kept").unwrap();
        assert_eq!(h.act("firewall rule allow in tcp:444 any any kept"), Err(crate::helper::CHANGED));
        assert_eq!(loaded(&b), "");
    }

    #[test]
    fn each_kind_of_rule() {
        let b = bench([FOUR, SIX], [FILE, SIX]);
        let list = |words: &str| tries(&b, words, "back").0;
        for (words, lines) in [
            ("rule deny in any 192.0.2.7 any kept", "@ filter INPUT (IPv4)\n+ -s 192.0.2.7 -j DROP\n"),
            (
                "rule reject out udp:53 2001:db8::/32 eth0 kept",
                "@ filter OUTPUT (IPv6)\n+ -d 2001:db8::/32 -o eth0 -p udp -m udp --dport 53 -j REJECT\n",
            ),
            (
                "rule allow in tcp:1-2,tcp:5,udp:7 any any kept",
                "@ filter INPUT (IPv4, IPv6)\n+ -p tcp -m multiport --dports 1:2,5 -j ACCEPT\n+ -p udp -m udp --dport 7 -j ACCEPT\n",
            ),
            ("rule allow in service=ssh any any kept", "Refused: that isn't a port.\n"),
            ("usual in=deny kept", "That is so already.\n"),
            (
                "usual out=deny kept",
                "@ filter OUTPUT (IPv4)\n- policy ACCEPT\n+ policy DROP\n+ -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT\n+ -o lo -j ACCEPT\n\
                 @ filter OUTPUT (IPv6)\n- policy ACCEPT\n+ policy DROP\n+ -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT\n+ -o lo -j ACCEPT\n\
                 + -p ipv6-icmp -j ACCEPT\n! needs\n",
            ),
            ("usual routed=allow kept", "Another program on this PC has rules for what is passed on, and decides about all else there by itself.\n"),
            ("usual log=off kept", "Unknown action.\n"),
            ("usual kept", "Unknown action.\n"),
        ] {
            assert_eq!(list(words), lines, "{words}");
        }
        // the one that counts tries has to come before the one that lets in
        let shown = list("rule limit in tcp:2222 any any kept");
        let drop = shown.lines().position(|l| l.contains("--hashlimit-above 6/min") && l.ends_with("-j DROP"));
        assert_eq!((drop, shown.lines().nth(2)), (Some(1), Some("+ -p tcp -m tcp --dport 2222 -j ACCEPT")), "{shown}");
        // also in front of one that lets in from everywhere already
        let (shown, _, _, loaded) = tries(&b, "rule limit in tcp:80 any any now", "back");
        assert_eq!((shown.lines().count(), shown.contains("+ -p tcp -m tcp --dport 80 -j ACCEPT")), (5, true), "{shown}");
        assert!(loaded.starts_with("== 4\n*filter\n-I INPUT 4 -p tcp -m tcp --dport 80 -m conntrack --ctstate NEW -m hashlimit"), "{loaded}");
        assert_eq!(loaded.split("== 6").next().unwrap().matches("\n-I ").count(), 1, "{loaded}");
        // as often as it likes: in front of the one that counts
        let limited = FOUR.replacen(
            "-A INPUT ",
            "-A INPUT -p tcp -m tcp --dport 2222 -m conntrack --ctstate NEW -m hashlimit --hashlimit-above 6/min --hashlimit-burst 6 \
             --hashlimit-mode srcip --hashlimit-name crew-x -j DROP\n-A INPUT -p tcp -m tcp --dport 2222 -j ACCEPT\n-A INPUT ",
            1,
        );
        let c = bench([&limited, SIX], [&limited, SIX]);
        for (who, rule) in [("any", ""), ("192.0.2.5", "-s 192.0.2.5 ")] {
            let (shown, _, _, loaded) = tries(&c, &format!("rule allow in tcp:2222 {who} any now"), "back");
            let place = if who == "any" { "@ filter INPUT (IPv4, IPv6)" } else { "@ filter INPUT (IPv4)" };
            assert!(shown.starts_with(&format!("{place}\n+ {rule}-p tcp -m tcp --dport 2222 -j ACCEPT\n")), "{shown}");
            assert!(loaded.starts_with(&format!("== 4\n*filter\n-I INPUT 1 {rule}-p tcp -m tcp --dport 2222 -j ACCEPT\n")), "{loaded}");
        }
        // not more ports than iptables takes in one rule
        let many = (1..=20).map(|n| format!("tcp:{n}")).collect::<Vec<_>>().join(",");
        assert_eq!(list(&format!("rule allow in {many} any any kept")).matches("--dports").count(), 2);
    }

    #[test]
    fn changing_one_rule() {
        let b = bench([FOUR, SIX], [FILE, SIX]);
        let list = |words: &str| tries(&b, words, "back").0;
        let (ssh, web) = (format!("{} {}", seen(4, 4, SSH), seen(6, 3, SSH)), seen(4, 5, WEB));
        assert_eq!(list(&format!("iptables remove filter INPUT {ssh}")), format!("@ filter INPUT (IPv4, IPv6)\n- {SSH}\n"));
        // it is found although the numbers have changed, but not when its words have
        assert_eq!(list(&format!("iptables remove filter INPUT {}", seen(4, 2, WEB))), format!("@ filter INPUT (IPv4)\n- {WEB}\n"));
        let gone = "This rule isn't there any more.\n";
        assert_eq!(list(&format!("iptables remove filter INPUT {}", seen(4, 5, "-j x"))), gone);
        assert_eq!(list(&format!("iptables remove filter INPUT {web} {web}")), gone);
        // rules and chains of programs can't be named
        assert_eq!(list(&format!("iptables remove filter INPUT {}", seen(4, 1, "-p tcp -m tcp --dport 22 -j f2b-sshd"))), gone);
        assert_eq!(list(&format!("iptables remove filter FORWARD {}", seen(4, 1, "-j DOCKER-USER"))), gone);
        assert_eq!(list(&format!("iptables move filter INPUT {web} up")), format!("@ filter INPUT (IPv4)\n^ {WEB}\n  {SSH}\n"));
        let (list, _, _, loaded) = tries(&b, &format!("iptables move filter INPUT {web} down"), "stay");
        assert_eq!(list, format!("@ filter INPUT (IPv4)\nv {WEB}\n  -j MINE\n"));
        assert_eq!(loaded, format!("== 4\n*filter\n-D INPUT {WEB}\n-I INPUT 6 {WEB}\nCOMMIT\n"));
        // iptables doesn't find each rule again by its own words
        b.pc.put("/t/numbers", "");
        let (_, end, said, loaded) = tries(&b, &format!("iptables remove filter INPUT {}", seen(4, 6, WEB)), "back");
        assert_eq!((end, said.as_str()), (Err(ended::STOPPED), "The new rules are at work.\nThe old rules are back.\n"));
        assert_eq!(loaded, format!("== 4\n*filter\n-D INPUT 6\nCOMMIT\n== 4\n*filter\n-I INPUT 6 {WEB}\nCOMMIT\n"));
    }

    /// One table is changed, and iptables doesn't take the next one: only the first one goes back.
    #[test]
    fn half_of_a_change() {
        let nat = "*nat\n:PREROUTING ACCEPT [0:0]\n-A PREROUTING -p tcp -j REDIRECT\n-A PREROUTING -p udp -j REDIRECT\nCOMMIT\n";
        let (four, old) = (format!("{FOUR}{nat}"), format!("{SIX}{}", nat.replace("tcp", "sctp")));
        let b = bench([&four, SIX], [&old, SIX]);
        b.pc.put("/var/lib/tux-crew/iptables/rules.v4", &old);
        let before = live(&b);
        b.pc.put("/t/refused", "*nat\n");
        let (list, end, said, loaded) = tries(&b, "iptables back rules.v4", "stay");
        assert!(list.contains("@ nat PREROUTING (IPv4)\n- -p tcp -j REDIRECT\n+ -p sctp -j REDIRECT\n"), "{list}");
        assert_eq!((end, said.as_str()), (Err(ended::FAILED), "not now\nThe old rules are back.\n"));
        assert_eq!((loaded.matches("*filter").count(), loaded.matches("*nat").count()), (2, 0), "{loaded}");
        assert!(live(&b).iter().zip(&before).all(|(now, old)| script(now, old).is_empty()));
    }

    #[test]
    fn a_table_that_iptables_can_not_show() {
        let b = bench([FOUR, SIX], [FILE, SIX]);
        let mut h = b.helper();
        h.act("preview-firewall rule allow in tcp:443 any any kept").unwrap();
        b.said();
        b.pc.put("/t/odd", "");
        assert!(h.act("firewall rule allow in tcp:443 any any kept").is_err());
        assert!(b.helper().iptables().is_none());
        b.said();
        assert_eq!(b.helper().act("look-firewall"), Ok(()));
        assert!(!b.said().contains("kind iptables"));
        assert_eq!(b.pc.read(PATHS[0]).as_deref(), Some(FILE));
        assert_eq!(loaded(&b), "");
    }

    #[test]
    fn rules_with_a_set_and_rules_like_those_of_programs() {
        let set = "-m set --match-set mine src -j DROP";
        let b = bench([&FOUR.replace("-A INPUT -j MINE", &format!("-A INPUT {set}")), SIX], [FILE, SIX]);
        let list = |words: &str| tries(&b, words, "back").0;
        assert!(list("rule allow in tcp:443 any any kept").ends_with("\n! sets mine\n"));
        assert!(!list("rule allow in tcp:443 any any now").contains("sets"));
        assert!(list("iptables save").ends_with("\n! sets mine\n"));
        // now the file has it already
        assert!(!list("rule allow in tcp:443 any any kept").contains("sets"));
        let write = |place: &str, new: &str| list(&format!("iptables write {place} both first {} now", base64::encode(new.as_bytes())));
        for (place, new) in
            [("nat POSTROUTING", "-o docker0 -j MASQUERADE"), ("filter INPUT", "-j f2b-sshd"), ("filter FORWARD", "-i virbr0 -j DROP")]
        {
            assert!(write(place, new).ends_with("another program, and this app leaves those alone.\n"), "{new}");
        }
        assert_eq!(write("filter INPUT", "-i docker0 -j DROP"), "@ filter INPUT (IPv4, IPv6)\n+ -i docker0 -j DROP\n");
        assert_eq!(write("filter INPUT", "-p icmp --icmp-type 13 -j DROP"), "@ filter INPUT (IPv4)\n+ -p icmp --icmp-type 13 -j DROP\n");
    }

    #[test]
    fn a_rule_in_the_users_own_words() {
        let b = bench([FOUR, SIX], [FILE, SIX]);
        let list = |words: &str| tries(&b, words, "back").0;
        let text = |text: &str| base64::encode(text.as_bytes());
        let ssh = format!("{} {}", seen(4, 4, SSH), seen(6, 3, SSH));
        let new = "-p tcp --dport 2222 -j ACCEPT";
        let replace = |new: &str| list(&format!("iptables replace filter INPUT {ssh} {}", text(new)));
        assert_eq!(replace(new), format!("@ filter INPUT (IPv4, IPv6)\n- {SSH}\n+ {new}\n"));
        // now it is only for one kind of address
        let only = "-s 192.0.2.7 -j ACCEPT";
        assert_eq!(replace(only), format!("@ filter INPUT (IPv4)\n- {SSH}\n+ {only}\n@ filter INPUT (IPv6)\n- {SSH}\n"));
        let write = |place: &str, new: &str| list(&format!("iptables write {place} {} kept", text(new)));
        let icmp = "-p icmp -m comment --comment \"a b\" -j ACCEPT";
        let six = icmp.replace("icmp", "ipv6-icmp");
        assert_eq!(write("filter INPUT both first", icmp), format!("@ filter INPUT (IPv4)\n+ {icmp}\n@ filter INPUT (IPv6)\n+ {six}\n"));
        assert_eq!(write("filter MINE both last", only), format!("@ filter MINE (IPv4)\n+ {only}\n"));
        assert_eq!(write("nat PREROUTING 6 last", "-p tcp -j REDIRECT"), "@ nat PREROUTING (IPv6)\n+ -p tcp -j REDIRECT\n");
        let gone = "This chain isn't there any more, or the rule is for another kind of address.";
        for (place, new, why) in [
            ("filter f2b-sshd both first", new, gone),
            ("filter INPUT 6 first", only, gone),
            ("filter INPUT both first", "-j ACCEPT --modprobe=/tmp/x", "Refused: that isn't one rule."),
            ("filter INPUT both first", "-j ACCEPT\n-j DROP", "Refused: that isn't one rule."),
            ("filter INPUT both first", "-j \"ACCEPT", "Refused: that isn't one rule."),
            ("filter INPUT 5 first", new, "Unknown action."),
            ("filter INPUT both", new, "Unknown action."),
        ] {
            assert_eq!(write(place, new), format!("{why}\n"), "{place} {new}");
        }
        assert!(write("filter INPUT both first", "-j nonsense").contains("nonsense\n"));
    }

    #[test]
    fn saving_and_going_back() {
        let b = bench([FOUR, SIX], [SIX, SIX]);
        let (list, end, said, loaded) = tries(&b, "iptables save", "");
        let reject = "-j REJECT --reject-with icmp-port-unreachable";
        assert_eq!(list, format!("@ filter INPUT (IPv4)\n+ {WEB}\n+ -j MINE\n@ filter MINE (IPv4)\n+ {reject}\n"));
        assert_eq!((end, loaded.as_str()), (Ok(()), ""));
        assert!(said.contains(&format!("\nThe rules are in {}.\n", PATHS[0])), "{said}");
        assert_eq!(b.pc.read(PATHS[1]).as_deref(), Some(SIX), "that one was the same already");
        // the rules from before, and the file as it was
        enabled(&b, false);
        let (list, end, said, _) = tries(&b, "iptables back rules.v4", "stay");
        assert!(list.contains(&format!("- {WEB}\n")) && !list.contains("f2b"), "{list}");
        assert_eq!(end, Ok(()), "{said}");
        assert_eq!(b.pc.read(PATHS[0]).as_deref(), Some(SIX));
        let needs = "Needs you: netfilter-persistent.service isn't turned on, so its rules are not loaded at the next start of the PC.\n";
        assert!(said.ends_with(needs), "{said}");
        assert!(live(&b)[0][0].chain("INPUT").unwrap().rules[0].taken, "what a program has made is still there");
        for name in ["../rules.v4", "rules.v5", "rules.v4x", "x"] {
            assert_eq!(tries(&b, &format!("iptables back {name}"), "").0, "Refused: that isn't a file.\n", "{name}");
        }
    }

    /// Docker makes this chain for the user, and doesn't make their rules in it anew.
    #[test]
    fn rules_of_the_user_for_docker() {
        let rule = "-i eth0 ! -s 192.168.1.0/24 -j DROP";
        let four = FOUR.replace("-A MINE", &format!("-A DOCKER-USER {rule}\n-A DOCKER-USER -j RETURN\n-A MINE"));
        let b = bench([&four, SIX], [FILE, SIX]);
        let state = |b: &Bench| (b.helper().act("look-firewall"), b.said()).1.lines().nth(1).unwrap().split(' ').nth(3).unwrap().to_string();
        assert_eq!(state(&b), "other");
        let (list, end, _, _) = tries(&b, "iptables save", "");
        assert_eq!((list, end), (format!("@ filter DOCKER-USER (IPv4)\n+ {rule}\n"), Ok(())));
        let file = b.pc.read(PATHS[0]).unwrap();
        assert!(file.contains(&format!("\n-A DOCKER-USER {rule}\n")) && !file.contains("-j RETURN") && !file.contains("-j DOCKER-USER"), "{file}");
        assert_eq!(state(&b), "same");
        // with the last rule the chain goes, too
        assert_eq!(tries(&b, &format!("iptables remove filter DOCKER-USER {}", seen(4, 1, rule)), "stay").1, Ok(()));
        assert!(!b.pc.read(PATHS[0]).unwrap().contains("DOCKER-USER") && state(&b) == "same");
        let again = base64::encode(rule.as_bytes());
        assert_eq!(tries(&b, &format!("iptables write filter DOCKER-USER 4 first {again} kept"), "stay").1, Ok(()));
        // behind Docker's own rule there nothing counts
        let web = base64::encode(b"-p udp -j DROP");
        assert_eq!(tries(&b, &format!("iptables write filter DOCKER-USER 4 last {web} now"), "stay").1, Ok(()));
        let texts = |b: &Bench| live(b)[0][0].chain("DOCKER-USER").unwrap().rules.iter().map(|r| r.text.clone()).collect::<Vec<_>>();
        assert_eq!(texts(&b), [rule, "-p udp -j DROP", "-j RETURN"]);
        assert_eq!(tries(&b, "off", "").1, Ok(()));
        assert_eq!(texts(&b), ["-j RETURN"]);
        // and with nothing in it there is nothing to keep
        let b = bench([FOUR, SIX], [FILE, SIX]);
        assert_eq!(state(&b), "same");
    }

    /// Rules of a program that nobody has told the app of get into the file only after they were shown.
    #[test]
    fn what_else_the_files_get() {
        let nat = "*nat\n:OUTPUT ACCEPT [0:0]\n:POSTROUTING ACCEPT [0:0]\n:sshuttle-12300 - [0:0]\n:odd-vpn - [0:0]\n-A OUTPUT -j sshuttle-12300\n\
                   -A OUTPUT -j odd-vpn\n-A sshuttle-12300 -p tcp -j REDIRECT --to-ports 12300\n-A odd-vpn -p tcp -j REDIRECT --to-ports 9\nCOMMIT\n";
        let b = bench([&format!("{FOUR}{nat}"), SIX], [FILE, SIX]);
        let (list, end, ..) = tries(&b, "rule allow in tcp:81 any any kept", "stay");
        let more = "! file\n@ nat OUTPUT (IPv4)\n+ -j odd-vpn\n@ nat odd-vpn (IPv4)\n+ -p tcp -j REDIRECT --to-ports 9\n";
        assert_eq!((list, end), (format!("@ filter INPUT (IPv4, IPv6)\n+ -p tcp -m tcp --dport 81 -j ACCEPT\n{more}"), Ok(())));
        assert!(!b.pc.read(PATHS[0]).unwrap().contains("sshuttle"));
        assert!(!tries(&b, "rule allow in tcp:82 any any kept", "").0.contains("! file"));
        // a chain of the user in the file with a rule of a program in it: that stays there, and isn't offered again and again
        let chain = ":TCP - [0:0]\n-A INPUT -p tcp -j TCP\n-A TCP -j f2b-sshd\nCOMMIT";
        let b = bench([FOUR, SIX], [&FILE.replace("COMMIT", chain), SIX]);
        assert!((b.helper().act("look-firewall"), b.said()).1.contains(" same enabled\n"));
    }

    /// The simple rules are about what comes in. What a VPN or a virtual machine needs besides stays.
    #[test]
    fn turned_on_next_to_other_rules() {
        let vpn = "*filter\n:INPUT ACCEPT [0:0]\n:FORWARD ACCEPT [0:0]\n-A INPUT -p udp -m udp --dport 51820 -j ACCEPT\n-A FORWARD -i wg0 -j ACCEPT\nCOMMIT\n\
                   *nat\n:POSTROUTING ACCEPT [0:0]\n-A POSTROUTING -o eth0 -j MASQUERADE\nCOMMIT\n";
        let b = bench([vpn, BLANK], ["", ""]);
        enabled(&b, false);
        let (list, end, ..) = tries(&b, "iptables on", "stay");
        assert!(end == Ok(()) && !list.contains("MASQUERADE") && !list.contains("wg0") && !list.contains("51820"), "{list}");
        let four = &live(&b)[0];
        let texts =
            |name: &str, chain: &str| table(four, name).unwrap().chain(chain).unwrap().rules.iter().map(|r| r.text.clone()).collect::<Vec<_>>();
        assert_eq!((texts("nat", "POSTROUTING").len(), texts("filter", "FORWARD").len(), texts("filter", "INPUT").len()), (1, 1, 6));
        assert_eq!(texts("filter", "INPUT")[5], "-p udp -m udp --dport 51820 -j ACCEPT");
    }

    #[test]
    fn what_to_be_careful_about() {
        // only the file for IPv4 has rules, as in many guides
        let b = bench([BLANK, BLANK], [FILE, ""]);
        enabled(&b, false);
        let list = tries(&b, "iptables on", "").0;
        assert!(list.ends_with("+ enabled\n! open IPv6\n"), "{list}");
        let b = bench([FOUR, SIX], [FILE, SIX]);
        let answers = "-m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT";
        let remove = format!("iptables remove filter INPUT {} {} now", seen(4, 2, answers), seen(6, 1, answers));
        assert_eq!(tries(&b, &remove, "").0, format!("@ filter INPUT (IPv4, IPv6)\n- {answers}\n! answers\n"));
        // one address of a network that is blocked
        let block = "-A INPUT -s 192.168.1.0/24 -j DROP\n-A INPUT -j MINE\n";
        let b = bench([&FOUR.replace("-A INPUT -j MINE\n", block), SIX], [FILE, SIX]);
        let (_, end, ..) = tries(&b, "rule allow in tcp:81 192.168.1.20 any now", "stay");
        assert_eq!(end, Ok(()));
        let rules = live(&b)[0][0].chain("INPUT").unwrap().rules.clone();
        assert_eq!(rules.iter().position(|r| r.text.contains("192.168.1.20")).map(|n| n + 1), rules.iter().position(|r| r.text.contains("1.0/24")));
        // another firewall is only stopped, and comes back at the next start
        b.program(
            "systemctl",
            "case \"$*\" in 'is-enabled --quiet firewalld.service') ;; show*persistent*) echo netfilter-persistent ;; show*) ;; *) exit 3 ;; esac",
        );
        let (list, end, ..) = tries(&b, "iptables on", "");
        assert!(end.is_err() && list.starts_with("Refused: firewalld.service is turned on for the start of the PC"), "{list}");
    }

    #[test]
    fn services_that_somebody_wrote() {
        let one = |argv: &str| format!("{{ path=/x ; argv[]={argv} ; ignore_errors=no ; pid=0 }}");
        let both = format!(
            "ExecStart={}\nExecStart={}\n",
            one("/usr/sbin/ip6tables-restore /etc/ip6tables.rules"),
            one("/usr/sbin/iptables-restore /etc/iptables.rules")
        );
        let of = |command: &str| Ip::BOTH.map(|ip| loaded_by(command, ip));
        assert_eq!(of(&both), [Some("/etc/iptables.rules".to_string()), Some("/etc/ip6tables.rules".to_string())]);
        assert_eq!(of(&one("/bin/sh -c \"iptables-legacy-restore -w < /etc/x.rules\""))[0].as_deref(), Some("/etc/x.rules"));
        assert_eq!(of(&one("/etc/iptables/load.sh /etc/iptables/rules")), [None, None]);
        assert_eq!(
            of("path=/usr/libexec/iptables/iptables.init ; argv[]=/usr/libexec/iptables/iptables.init start")[0].as_deref(),
            Some("/etc/sysconfig/iptables")
        );
        // only for IPv4, so for IPv6 a change is gone after the next start
        let b = bench([FOUR, SIX], ["", ""]);
        b.pc.put("/etc/iptables.rules", FILE);
        b.program(
            "systemctl",
            &format!(
                "case \"$*\" in 'show -p ExecStart netfilter-persistent.service') ;; 'show -p ExecStart iptables.service') echo '{}' ;; \
                 'is-enabled --quiet iptables.service') ;; is-*) exit 3 ;; show*) ;; *) echo \"DID $*\" ;; esac",
                one("/usr/sbin/iptables-restore /etc/iptables.rules")
            ),
        );
        assert!((b.helper().act("look-firewall"), b.said()).1.contains("@@ start /etc/iptables.rules same IPv4\n"));
        let list = tries(&b, "rule allow in tcp:81 any any kept", "").0;
        assert!(list.ends_with("--dport 81 -j ACCEPT\n! nofile IPv6\n"), "{list}");
    }

    /// A comment in another alphabet, from before UTF-8.
    #[test]
    fn files_that_are_no_text() {
        let b = bench([FOUR, SIX], [FILE, SIX]);
        let mut bytes = FILE.as_bytes().to_vec();
        bytes.splice(0..0, *b"# f\xfcr alle\n");
        std::fs::write(b.pc.path(PATHS[0]), &bytes).unwrap();
        let (_, end, said, _) = tries(&b, "rule allow in tcp:81 any any kept", "stay");
        assert_eq!(end, Ok(()), "{said}");
        assert_eq!(std::fs::read(b.pc.path("/var/lib/tux-crew/iptables/rules.v4")).unwrap(), bytes);
        assert_eq!(tries(&b, "iptables back rules.v4", "stay").1, Ok(()));
        assert_eq!(std::fs::read(b.pc.path(PATHS[0])).unwrap(), bytes);
        // one that others can write isn't believed, and then nothing is tried at all
        std::fs::set_permissions(b.pc.path(PATHS[0]), std::os::unix::fs::PermissionsExt::from_mode(0o666)).unwrap();
        let (_, end, said, loaded) = tries(&b, "rule allow in tcp:82 any any kept", "stay");
        assert!(end == Err(ended::FAILED) && said.contains("can't be written safely") && loaded.is_empty(), "{said}");
    }

    #[test]
    fn on_and_off() {
        let docker = "*filter\n:FORWARD DROP [0:0]\n:DOCKER-USER - [0:0]\n-A FORWARD -j DOCKER-USER\nCOMMIT\n";
        let b = bench([docker, BLANK], ["", ""]);
        enabled(&b, false);
        b.helper().act("look-firewall").unwrap();
        assert!(b.said().starts_with("@@ kind iptables off\n"));
        let (list, end, said, _) = tries(&b, "iptables on", "stay");
        assert!(list.starts_with("@ filter INPUT (IPv4)\n- policy ACCEPT\n+ policy DROP\n+ -m conntrack"), "{list}");
        assert!(list.ends_with("@ netfilter-persistent.service\n+ enabled\n"), "{list}");
        assert_eq!(end, Ok(()), "{said}");
        assert!(said.ends_with("DID enable netfilter-persistent.service\nThey are loaded at every start of the PC.\n"), "{said}");
        assert!(live(&b)[0][0].chain("FORWARD").unwrap().rules[0].taken);
        assert!(!b.pc.read(PATHS[0]).unwrap().contains("DOCKER"));
        enabled(&b, true);
        assert_eq!(tries(&b, "iptables on", "").0, "That is so already.\n");
        // off: only what is of the user goes
        let (list, end, said, _) = tries(&b, "off", "");
        assert!(end == Ok(()) && list.contains("- policy DROP\n+ policy ACCEPT\n") && list.contains("- -i lo -j ACCEPT\n"), "{list}");
        assert!(list.ends_with("@ netfilter-persistent.service\n- enabled\n") && !list.contains("DOCKER"), "{list}");
        let off = format!("DID disable netfilter-persistent.service\nThe rules are off. What is in {} stays as it is.\n", PATHS.join(", "));
        assert_eq!(said, off);
        let all = live(&b);
        assert!(all.iter().all(|t| is_empty(t)));
        assert_eq!(all[0][0].chain("FORWARD").unwrap().drops, Some(true), "Docker wants it so");
    }

    #[test]
    fn a_file_with_a_mistake() {
        let b = bench([FOUR, SIX], ["nonsense", SIX]);
        let (list, end, ..) = tries(&b, "rule allow in tcp:443 any any kept", "stay");
        assert_eq!(end, Err(ended::FAILED));
        assert!(list.ends_with(&format!("The file {} has a mistake, so nothing can be changed from here.\n", PATHS[0])), "{list}");
    }

    #[test]
    fn rules_that_nothing_loads_at_the_start() {
        let b = bench([FOUR, SIX], ["", ""]);
        std::fs::rename(b.pc.path("/usr/share/netfilter-persistent"), b.pc.path("/usr/share/old")).unwrap();
        b.helper().act("look-firewall").unwrap();
        assert!(b.said().starts_with("@@ kind iptables on\n@@ copies\n@@ ip4\n"));
        let (_, end, said, _) = tries(&b, "rule allow in tcp:443 any any kept", "stay");
        assert_eq!((end, said.as_str()), (Ok(()), "The new rules are at work.\nThey stay until the next start of the PC.\n"));
        assert_eq!(tries(&b, "iptables save", "").0, "Unknown action.\n");
        assert_eq!(tries(&b, "iptables on", "").0, "Nothing on this PC loads rules of iptables at its start.\n");
    }

    #[test]
    fn who_is_in_charge() {
        let b = bench([FOUR, SIX], ["", ""]);
        let kind = |b: &Bench| {
            b.helper().act("look-firewall").unwrap();
            b.said().lines().next().unwrap().replace("@@ kind ", "")
        };
        let nft = |own: &str, chain: &str| {
            let chain = "chain NAME { # handle 1\n\t\ttype filter hook input priority filter; policy drop;\n\t}".replace("NAME", chain);
            b.program("nft", &format!("echo 'table {own} {{ # handle 1\n\t{chain}\n}}'"));
        };
        let units = |active: &str, enabled: &str| {
            b.program(
                "systemctl",
                &format!(
                    "case \"$*\" in 'show -p ExecStart nftables.service') echo '/usr/bin/nft -f /etc/nftables.conf' ;; \
                     'show -p ExecStart netfilter-persistent.service') echo /usr/sbin/netfilter-persistent ;; \
                     'is-active --quiet {active}.service') ;; 'is-enabled --quiet {enabled}.service') ;; *) exit 3 ;; esac"
                ),
            );
        };
        assert_eq!(kind(&b), "iptables on");
        // rules in both: the one whose service is on
        b.pc.put("/etc/nftables.conf", "x");
        nft("inet mine", "input");
        units("netfilter-persistent", "x");
        assert_eq!(kind(&b), "iptables on");
        units("nftables", "x");
        assert_eq!(kind(&b), "nftables on");
        // the file of nftables has filled the tables of iptables
        nft("ip filter", "INPUT");
        assert_eq!(kind(&b), "iptables on");
        std::fs::rename(b.pc.path("/usr/share/netfilter-persistent"), b.pc.path("/usr/share/old")).unwrap();
        assert_eq!(kind(&b), "nftables off");
        std::fs::rename(b.pc.path("/usr/share/old"), b.pc.path("/usr/share/netfilter-persistent")).unwrap();
        // no rule of the user anywhere
        for at in ["/t/4/live/order", "/t/6/live/order"] {
            b.pc.put(at, "");
        }
        assert_eq!(kind(&b), "nftables off");
        units("x", "netfilter-persistent");
        assert_eq!(kind(&b), "iptables off");
        b.program("firewall-cmd", "exit 252");
        assert_eq!(kind(&b), "firewalld off");
        assert_eq!(b.helper().act("preview-firewall iptables save"), Err(ended::FAILED));
        assert_eq!(b.said(), "Another firewall has taken over. Look at the list again.\n");
    }

    #[test]
    fn sets_that_a_rule_looks_into() {
        let text = "-m set --match-set bad src -m set ! --match-set good dst -m set --match-set bad dst -j SET --add-set new src";
        assert_eq!(sets(&iptables::words(text)), ["bad", "good", "new"]);
        assert_eq!(sets(&iptables::words("-m comment --comment --match-set")), [""; 0]);
    }
}
