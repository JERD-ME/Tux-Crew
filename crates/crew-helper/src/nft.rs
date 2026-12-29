// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Rules of nftables that somebody wrote. A change is shown and checked before anything happens. Then it is tried: the old rules come back by
//! themselves unless the user says in time that the new ones stay. Only tables that the start file of nftables makes are ever touched. All
//! others belong to firewalld, ufw, Docker, virtual machines and the like.

use std::cmp::Ordering;
use std::fmt::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use crew_base::iptables::{Rule as Line, SHOWN};
use crew_base::nft::{self, Chain, Table};
use crew_base::pc::Pc;
use crew_base::{base64, ended, system};
use nix::sched::{CloneFlags, unshare};

use crate::firewall::{Way, What, Wish, mark, rival, two};
use crate::helper::{Helper, List, Step, WRONG};
use crate::input::Heard;
use crate::iptables;
use crate::own::Own;
use crate::pattern::is_name;
use crate::run::How;
use crate::sources::{ROOM, done, keep, keep_copy};

const UNIT: &str = "nftables.service";
/// The start files as they were before a change.
const KEPT: &str = "nftables";
/// Seconds until the old rules come back.
const TRIAL: u64 = 30;
/// Lines of rules that are shown.
pub const MOST: usize = 4000;
/// Tables for the connections of this PC. Others are for bridges and single cards.
const IP: [&str; 3] = ["inet", "ip", "ip6"];

/// What a PC needs that only wants to be left alone by others: answers to its own questions, itself, and what networks need to work.
const SIMPLE: &str = "table inet filter {
	chain input {
		type filter hook input priority filter; policy drop;
		ct state { established, related } accept
		ct state invalid drop
		iif \"lo\" accept
		meta l4proto { icmp, ipv6-icmp } accept
		ip6 saddr fe80::/10 udp dport 546 accept comment \"DHCPv6\"
		ip daddr 224.0.0.251 udp dport 5353 accept comment \"mDNS\"
		ip6 daddr ff02::fb udp dport 5353 accept comment \"mDNS\"
	}

	chain output {
		type filter hook output priority filter; policy accept;
	}
}";

/// The file that systemd has nft load at the start of the PC.
pub struct Start {
    pub path: String,
    /// None: it isn't there.
    text: Option<String>,
    /// What comes out of it.
    pub tables: Vec<Table>,
    /// Also from it, but iptables and other programs have tables of these names, so at work they are left alone.
    pub others: Vec<Table>,
    /// Why nft doesn't take it.
    pub wrong: String,
}

/// What a step does to the rules.
struct Change {
    /// For nft.
    script: String,
    /// The same, to have it all as before.
    back: String,
    /// What the user gets to see: "- " and "+ " before a rule, "@ " before where it is, and "! " before what to be careful about.
    lines: Vec<String>,
    then: Then,
}

/// What comes after a yes.
#[derive(Clone, PartialEq)]
enum Then {
    Nothing,
    /// The rules go into the start file.
    Save,
    /// This text does.
    Put(Vec<u8>),
    /// The PC also loads them at every start.
    TurnOn,
    /// It doesn't any more.
    Off,
}

/// A rule to write, and the set that it counts in: its name and what is in it.
struct New {
    text: String,
    counts: Option<(String, &'static str)>,
}

pub fn is_plain(name: &str) -> bool {
    is_name(name, "_", "-.", 100)
}

/// The first path below /etc in the command that systemd runs.
pub fn path_in(command: &str) -> Option<String> {
    let rest = &command[command.find("/etc/")?..];
    let path = &rest[..rest.find(|c: char| c.is_whitespace() || "\"';".contains(c)).unwrap_or(rest.len())];
    path.split('/').skip(1).all(|part| is_name(part, "_", "-.", 100)).then(|| path.to_string())
}

/// All of a table, in the place of what is there under its name.
fn anew(table: &Table) -> String {
    format!("{}{}", gone(table), table.with(&table.collected))
}

/// Also when it isn't there.
fn gone(table: &Table) -> String {
    let name = format!("{} {}", table.family, table.name);
    format!("table {name}\ndelete table {name}\n")
}

fn find<'a>(tables: &'a [Table], one: &Table) -> Option<&'a Table> {
    tables.iter().find(|t| t.is(&one.family, &one.name))
}

/// The rule in the words of nft, once for each protocol. None: this table can't hold it, because it is for the other kind of address.
fn texts(family: &str, wish: &Wish) -> Option<Vec<New>> {
    let (card, address) = if wish.way == Way::Out { ("oifname", "daddr") } else { ("iifname", "saddr") };
    let mut start = wish.card.map(|name| format!("{card} \"{name}\" ")).unwrap_or_default();
    if let Some((network, kind)) = wish.who {
        let kind = if kind == "ipv4" { "ip" } else { "ip6" };
        if ["ip", "ip6"].contains(&family) && family != kind {
            return None;
        }
        let one = network.strip_suffix(if kind == "ip" { "/32" } else { "/128" }).unwrap_or(network);
        let _ = write!(start, "{kind} {address} {one} ");
    }
    let mut matches = vec![];
    if let What::Ports(all) = &wish.what {
        for protocol in ["tcp", "udp"] {
            let mut ports: Vec<&str> = all.iter().filter(|p| p.protocol == protocol).map(|p| p.ports).collect();
            // as nft lists them
            ports.sort_by_key(|port| port.split('-').next().and_then(|first| first.parse::<u16>().ok()));
            ports.dedup();
            match ports[..] {
                [] => {}
                [one] => matches.push(format!("{protocol} dport {one} ")),
                _ => matches.push(format!("{protocol} dport {{ {} }} ", ports.join(", "))),
            }
        }
    } else {
        matches.push(String::new());
    }
    let plain = |text: String| New { text, counts: None };
    let one = |what: &String| match wish.how {
        // counted for each address by itself, or one alone could shut out all others
        "limit" => {
            let kinds = [("ip", "4", "ipv4_addr"), ("ip6", "6", "ipv6_addr")];
            let fits = |kind: &str| {
                !(["ip", "ip6"].contains(&family) && family != kind) && wish.who.is_none_or(|(_, who)| (who == "ipv4") == (kind == "ip"))
            };
            let count = |(kind, number, holds)| {
                let set = format!("{}{number}-{}", nft::COUNTS, &mark(&format!("{start}{what}"))[..8]);
                let often = "limit rate over 6/minute burst 6 packets";
                New { text: format!("{start}{what}ct state new add @{set} {{ {kind} {address} {often} }} drop"), counts: Some((set, holds)) }
            };
            let counted = kinds.into_iter().filter(|(kind, ..)| fits(kind)).map(count);
            counted.chain([plain(format!("{start}{what}accept"))]).collect()
        }
        "allow" => vec![plain(format!("{start}{what}accept"))],
        "deny" => vec![plain(format!("{start}{what}drop"))],
        _ => vec![plain(format!("{start}{what}reject"))],
    };
    Some(matches.iter().flat_map(one).collect())
}

/// Text of the user that can only be one rule: nothing in it ends the line, and nothing brings in a file.
fn is_rule(text: &str) -> bool {
    let mut depth = 0i32;
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => quoted = !quoted,
            '{' if !quoted => depth += 1,
            '}' if !quoted => depth -= 1,
            ';' | '#' | '$' | '\\' | '`' if !quoted => return false,
            '\\' | '$' => return false,
            c if c.is_control() => return false,
            _ => {}
        }
        if depth < 0 {
            return false;
        }
    }
    !quoted && depth == 0 && !text.trim().is_empty() && text.len() <= 1000
}

/// In a network of its own, where nothing goes in or out and nothing of the real one can be changed.
pub fn apart<T: Send>(work: impl FnOnce() -> T + Send) -> Option<T> {
    if cfg!(test) {
        return Some(work());
    }
    std::thread::scope(|s| s.spawn(|| unshare(CloneFlags::CLONE_NEWNET).ok().map(|()| work())).join().ok().flatten())
}

impl Start {
    /// Loading it makes rules, or takes away those of others.
    pub fn does_something(&self) -> bool {
        let empties = self.text.as_ref().is_some_and(|t| t.lines().any(|line| line.trim().trim_end_matches(';') == "flush ruleset"));
        empties || !self.tables.is_empty() || !self.others.is_empty() || !self.wrong.is_empty()
    }

    /// It has nft read other files as well.
    fn brings_others(&self) -> bool {
        self.text.as_ref().is_some_and(|text| text.lines().any(|line| line.trim_start().starts_with("include ")))
    }
}

impl Helper {
    /// The rules at work. Err: what nft says.
    fn nft_rules(&self) -> Result<Vec<Table>, String> {
        let said = self.ask(&["nft", "-s", "-a", "list", "ruleset"]);
        if said.worked() { Ok(nft::read(&said.text())) } else { Err(String::from_utf8_lossy(&said.errors).trim().into()) }
    }

    /// None: nothing loads rules of nftables at the start of this PC.
    pub fn nft_start(&self) -> Option<Start> {
        if !self.have("nft") || !system::has_systemd(&self.pc) {
            return None;
        }
        let path = path_in(&self.ask(&["systemctl", "show", "-p", "ExecStart", UNIT]).text())?;
        let text = std::fs::read(self.pc.path(&path)).ok().map(|text| String::from_utf8_lossy(&text).into_owned());
        let mut start = Start { path, text, tables: vec![], others: vec![], wrong: String::new() };
        if start.text.is_some() {
            // one of the user can have a rule of iptables or of a program in it by now. Then it is left alone at work, and stays in the file as it is
            let live = self.nft_rules().unwrap_or_default();
            let shared = |t: &Table| find(&live, t).is_some_and(|now| now.taken);
            match self.nft_loaded(&start.path) {
                Ok(tables) => (start.others, start.tables) = tables.into_iter().partition(|t| t.taken || shared(t)),
                Err(why) => start.wrong = why,
            }
        }
        Some(start)
    }

    /// For `apart`: Helper has parts that only one thread may use. These commands aren't told. Typed in a terminal, they would change the network
    /// that this PC really has.
    pub fn pc_apart(&self) -> Pc {
        self.pc.clone().typing(None)
    }

    /// What comes out of a file with rules.
    fn nft_loaded(&self, path: &str) -> Result<Vec<Table>, String> {
        let cards: Vec<String> = self.pc.list("/sys/class/net").iter().filter_map(|p| p.file_name()?.to_str().map(String::from)).collect();
        let (pc, path) = (self.pc_apart(), self.pc.path(path).display().to_string());
        let ran = apart(move || {
            // a rule can name a card, and nft wants to see it
            for card in cards.iter().filter(|c| *c != "lo") {
                if pc.ask(5.0, &[], ["ip", "link", "add", card, "type", "dummy"]).code != 0 {
                    pc.ask(5.0, &[], ["ip", "link", "add", card, "type", "bridge"]);
                }
            }
            let said = pc.ask(20.0, &[], ["nft", "-f", &path]);
            if said.code != 0 {
                return Err(said.errors.trim().to_string());
            }
            Ok(nft::read(&pc.ask(20.0, &[], ["nft", "-s", "-a", "list", "ruleset"]).out))
        });
        ran.unwrap_or_else(|| Err("A network of its own could not be made to try the file in.".into()))
    }

    /// The tables at work that the start file makes.
    fn nft_own(&self, start: &Start) -> Result<Vec<Table>, i32> {
        match self.nft_rules() {
            Ok(all) => Ok(all.into_iter().filter(|t| !t.taken && find(&start.tables, t).is_some()).collect()),
            Err(why) => self.end(ended::FAILED, why),
        }
    }

    /// Firewalls of nftables at work that aren't in the start file, as "inet mine". Somebody has loaded them by hand or with a program of their own.
    pub fn nft_strangers(&self) -> Vec<String> {
        if !self.have("nft") {
            return vec![];
        }
        let all = self.nft_rules().unwrap_or_default();
        all.iter().filter(|t| t.is_firewall()).map(|t| format!("{} {}", t.family, t.name)).collect()
    }

    /// Does a table of the user decide here what comes in or goes out?
    pub fn nft_is_on(&self, start: &Start) -> bool {
        let decides = |t: &Table| t.chains.iter().any(|c| c.base.as_ref().is_some_and(|b| b.kind == "filter"));
        self.nft_rules().is_ok_and(|all| all.iter().any(|t| !t.taken && find(&start.tables, t).is_some() && decides(t)))
    }

    /// Would nft take this? Changes nothing.
    fn nft_checked(&self, script: &str) -> Step {
        let said = self.ask_how(&["nft", "-c", "-f", "-"], How { join: true, input: script.as_bytes(), tells_input: true, ..How::default() });
        if said.worked() { Ok(()) } else { self.end(ended::FAILED, said.text().trim()) }
    }

    fn nft_load(&self, script: &str) -> Step {
        let said = self.ask_how(&["nft", "-f", "-"], How { join: true, input: script.as_bytes(), tells_input: true, ..How::default() });
        if said.worked() { Ok(()) } else { self.end(ended::FAILED, said.text().trim()) }
    }
}

/// For `look-firewall`: the start file, what is ours, the rules, and the copies.
pub fn look(h: &Helper, start: Option<&Start>) -> Step {
    let rules = h.ask(&["nft", "-s", "-a", "list", "ruleset"]);
    let text = rules.text();
    let lines = short(&text, &nft::read(&text));
    if lines.len() > MOST {
        return h.end(ended::FAILED, too_many(lines.len()));
    }
    if let Some(start) = start {
        let live = nft::read(&text);
        let own: Vec<&Table> = live.iter().filter(|t| !t.taken && find(&start.tables, t).is_some()).collect();
        let same = own.len() == start.tables.len() && own.iter().all(|t| find(&start.tables, t).is_some_and(|f| differs(Some(f), t).is_empty()));
        let state = match () {
            () if start.text.is_none() => "none",
            () if !start.wrong.is_empty() => "wrong",
            () if start.tables.is_empty() && !start.others.is_empty() => "others",
            () if start.tables.is_empty() => "empty",
            () if same => "same",
            () => "other",
        };
        let on = if h.systemd_says("is-enabled", UNIT) { "enabled" } else { "disabled" };
        h.say(format!("@@ start {} {state} {on}", start.path));
        h.say(&start.wrong);
        h.say("@@ ours");
        own.iter().for_each(|t| h.say(format!("{} {}", t.family, t.name)));
        copies(h, KEPT);
    }
    h.say("@@ nft");
    h.out.lines(lines);
    Ok(())
}

/// Better than a part of them that looks like all.
pub fn too_many(lines: usize) -> String {
    format!("There are {lines} lines of rules. This page shows {MOST} at most, so it shows none of them.")
}

/// The lines without the many that a chain or a set of a program can have.
pub fn short<'a>(text: &'a str, tables: &[Table]) -> Vec<&'a str> {
    let (mut tables, mut taken, mut many) = (tables.iter(), false, 0);
    let mut found = vec![];
    for line in text.lines() {
        if line.starts_with("table ") {
            taken = tables.next().is_some_and(|t| t.taken);
        }
        many = if taken && line.starts_with("\t\t") { many + 1 } else { 0 };
        match many.cmp(&(SHOWN + 1)) {
            Ordering::Less => found.push(line),
            Ordering::Equal => found.push("\t\t…"),
            Ordering::Greater => {}
        }
    }
    found
}

// ---------- what to change ----------

/// A table, a chain in it and a rule in that, as the user saw it.
fn rule<'a>(h: &Helper, own: &'a [Table], words: &[&str]) -> Result<(&'a Table, &'a Chain, usize), i32> {
    let found = || {
        let [family, name, chain, handle, wanted] = words else { return None };
        let table = own.iter().find(|t| t.is(family, name))?;
        let chain = table.chains.iter().find(|c| c.name == *chain)?;
        // numbers begin again when a table is loaded anew, so the words count, too
        let at = chain.rules.iter().position(|r| r.handle.to_string() == **handle && mark(&r.text) == **wanted)?;
        Some((table, chain, at))
    };
    found().map_or_else(|| h.end(ended::FAILED, "This rule isn't there any more."), Ok)
}

fn written(h: &Helper, text: &str) -> Result<String, i32> {
    let text = base64::decode(text).and_then(|text| String::from_utf8(text).ok()).map(|text| text.trim().to_string());
    match text.filter(|text| is_rule(text)) {
        Some(text) => Ok(text),
        None => h.end(WRONG, "Refused: that isn't one rule."),
    }
}

/// A set in which the new rule counts. An address that is quiet for two minutes begins anew.
fn put_set(script: &mut String, table: &Table, new: &New) {
    if let Some((set, holds)) = &new.counts {
        let what = format!("type {holds}; size 65535; flags dynamic,timeout; timeout 2m;");
        let _ = writeln!(script, "add set {} {} {set} {{ {what} }}", table.family, table.name);
    }
}

/// The app's own set in which this rule counts, if no other one does.
fn own_set<'a>(table: &Table, chain: &str, rule: &'a nft::Rule) -> Option<&'a str> {
    let named = |text: &'a str| text.split_whitespace().find_map(|word| word.strip_prefix('@')).filter(|set| set.starts_with(nft::COUNTS));
    let set = named(&rule.text)?;
    let others = table.chains.iter().flat_map(|c| c.rules.iter().filter(|r| c.name != chain || r.handle != rule.handle));
    let used = others.into_iter().any(|r| r.text.split_whitespace().any(|word| word.strip_prefix('@') == Some(set)));
    (!used).then_some(set)
}

/// Without this rule the answers to the PC's own questions don't come in any more.
fn loses_answers(table: &Table, chain: &Chain, at: usize) -> bool {
    let mut left = table.clone();
    left.chains.iter_mut().filter(|c| c.name == chain.name).for_each(|c| drop(c.rules.remove(at)));
    let shut = |c: &&Chain| c.base.as_ref().is_some_and(|b| b.drops && b.kind == "filter" && ["input", "output"].contains(&b.hook.as_str()));
    let had = table.chains.iter().filter(shut).filter(|c| nft::lets_answers_in(table, c));
    had.into_iter().any(|c| left.chains.iter().find(|l| l.name == c.name).is_some_and(|l| !nft::lets_answers_in(&left, l)))
}

/// A rule that comes in, in front of this one or at the end.
fn put(script: &mut String, table: &Table, chain: &str, before: Option<u64>, text: &str) {
    let place = format!("{} {} {chain}", table.family, table.name);
    let _ = match before {
        Some(handle) => writeln!(script, "insert rule {place} handle {handle} {text}"),
        None => writeln!(script, "add rule {place} {text}"),
    };
}

fn place(table: &Table, chain: &str) -> String {
    format!("@ {} {} {chain}", table.family, table.name)
}

/// For something that no chain decides about yet.
fn new_chain(table: &Table, hook: &str, drops: bool) -> (String, String) {
    let free = |name: &&str| table.chains.iter().all(|c| c.name != **name);
    let name = [hook, "tux_crew"].into_iter().find(free).unwrap_or("tux_crew_2").to_string();
    let policy = if drops { "drop" } else { "accept" };
    let place = format!("{} {} {name}", table.family, table.name);
    (format!("add chain {place} {{ type filter hook {hook} priority filter; policy {policy}; }}\n"), name)
}

/// The rule for what the user wants, in every chain that decides about it.
fn wish(h: &Helper, own: &[Table], wish: &Wish) -> Result<(String, Vec<String>), i32> {
    if matches!(wish.what, What::Service(_) | What::App(_)) {
        return h.end(WRONG, "Refused: that isn't a port.");
    }
    let hook = if wish.way == Way::Out { "output" } else { "input" };
    let (mut script, mut lines) = (String::new(), vec![]);
    let lets = ["allow", "limit"].contains(&wish.how);
    let mut sees = vec![]; // for which kind of address something decides here
    for table in own.iter().filter(|t| IP.contains(&t.family.as_str())) {
        let Some(texts) = texts(&table.family, wish) else { continue };
        for chain in table.filters(hook) {
            sees.push(table.family.as_str());
            // one that blocks too many tries is no rule that lets something in
            let is_let = |text: &str| lets && text.ends_with("accept");
            let who = wish.who.map(|(network, _)| network);
            let new: Vec<&New> = texts.iter().filter(|new| !nft::has(table, chain, &new.text, is_let(&new.text), who)).collect();
            if !new.is_empty() {
                lines.push(place(table, &chain.name));
            }
            for new in new {
                let text = &new.text;
                // behind others that let the same in, it would never count
                let before = if is_let(text) { nft::before_the_end(table, chain, who) } else { nft::after_the_basics(chain) };
                put_set(&mut script, table, new);
                put(&mut script, table, &chain.name, before, text);
                lines.push(format!("+ {text}"));
            }
        }
    }
    let first = own.iter().filter(|t| IP.contains(&t.family.as_str())).find_map(|t| Some((t, texts(&t.family, wish)?)));
    if sees.is_empty() && first.is_none() {
        return h.end(ended::FAILED, "None of your tables can hold this rule: they are for another kind of address.");
    }
    if let (true, Some((table, new))) = (sees.is_empty(), first) {
        sees.push(&table.family);
        let (chain, name) = new_chain(table, hook, false);
        script += &chain;
        lines.push(place(table, &name));
        for new in new {
            put_set(&mut script, table, &new);
            put(&mut script, table, &name, None, &new.text);
            lines.push(format!("+ {}", new.text));
        }
    }
    if script.is_empty() {
        return h.end(ended::FAILED, "This rule is there already.");
    }
    if !lets && wish.who.is_none() && !sees.contains(&"inet") {
        lines.extend(["ip", "ip6"].iter().filter(|family| !sees.contains(family)).map(|family| format!("! {family}")));
    }
    Ok((script, lines))
}

/// What happens to all that no rule is about.
fn usual(h: &Helper, own: &[Table], words: &[&str]) -> Result<(String, Vec<String>), i32> {
    let (mut script, mut lines, mut needs) = (String::new(), vec![], false);
    for word in words {
        let (hook, drops) = match *word {
            "in=allow" => ("input", false),
            "in=deny" => ("input", true),
            "out=allow" => ("output", false),
            "out=deny" => ("output", true),
            _ => return h.end(WRONG, "Unknown action."),
        };
        let policy = if drops { "drop" } else { "accept" };
        let mut sees = vec![]; // for which kind of address something decides here
        for table in own.iter().filter(|t| IP.contains(&t.family.as_str())) {
            for chain in table.filters(hook) {
                sees.push(table.family.as_str());
                if chain.base.as_ref().is_some_and(|b| b.drops == drops) {
                    continue;
                }
                let _ = writeln!(script, "chain {} {} {} {{ policy {policy}; }}", table.family, table.name, chain.name);
                lines.extend([
                    place(table, &chain.name),
                    format!("- policy {}", if drops { "accept" } else { "drop" }),
                    format!("+ policy {policy}"),
                ]);
                for text in nft::basics(table, chain, hook == "output").into_iter().filter(|_| drops) {
                    put(&mut script, table, &chain.name, nft::after_the_basics(chain), text);
                    lines.push(format!("+ {text}"));
                    needs = true;
                }
            }
        }
        for family in ["ip", "ip6"].into_iter().filter(|_| drops) {
            if sees.contains(&"inet") || sees.contains(&family) {
                continue;
            }
            let Some(table) = [family, "inet"].into_iter().find_map(|kind| own.iter().find(|t| t.family == kind)) else {
                lines.push(format!("! {family}")); // it stays open there
                continue;
            };
            sees.push(&table.family);
            let (chain, name) = new_chain(table, hook, drops);
            script += &chain;
            lines.extend([place(table, &name), format!("+ policy {policy}")]);
            // it sees both kinds of address, and another chain decides about one of them already
            let other = if family == "ip" { ("ip6", "meta nfproto ipv6 accept") } else { ("ip", "meta nfproto ipv4 accept") };
            let passes = (table.family == "inet" && sees.contains(&other.0)).then_some(other.1);
            for text in passes.into_iter().chain(nft::basics(table, &Chain::default(), hook == "output")) {
                put(&mut script, table, &name, None, text);
                lines.push(format!("+ {text}"));
                needs = true;
            }
        }
    }
    if own.iter().all(|t| !IP.contains(&t.family.as_str())) {
        return h.end(ended::FAILED, "None of your tables is about the connections of this PC.");
    }
    if script.is_empty() {
        return h.end(ended::FAILED, "That is so already.");
    }
    lines.extend(needs.then(|| "! needs".into()));
    Ok((script, lines))
}

/// The parts of a table by the words with which they begin, such as "chain input" or "set blocked", and the lines in each. "" is for what stands in
/// none of them.
fn parts(table: &Table) -> Vec<(&str, Vec<Line>)> {
    let mut found = vec![("", vec![])];
    let mut inside = false;
    for line in table.text.lines().skip(1).filter(|line| !line.is_empty() && *line != "}") {
        let head = line.strip_prefix('\t').filter(|rest| !inside && !rest.starts_with('\t')).and_then(|rest| rest.strip_suffix('{'));
        if let Some(head) = head {
            found.push((head.trim(), vec![]));
            inside = true;
        } else if line == "\t}" {
            inside = false;
        } else {
            let at = if inside { found.len() - 1 } else { 0 };
            found[at].1.push(Line { text: line.trim().into(), taken: false });
        }
    }
    found
}

/// What has to change so that a table becomes this one, in lines for the user. Rules in another order are another firewall.
fn differs(old: Option<&Table>, new: &Table) -> Vec<String> {
    fn lines<'a>(all: &'a [(&str, Vec<Line>)], name: &str) -> Option<&'a [Line]> {
        all.iter().find(|(one, _)| *one == name).map(|(_, lines)| &lines[..])
    }
    let (a, b) = (old.map_or(vec![], parts), parts(new));
    let gone = a.iter().map(|(name, _)| *name).filter(|name| lines(&b, name).is_none());
    let mut found = vec![];
    for name in b.iter().map(|(name, _)| *name).chain(gone) {
        let (x, y) = (lines(&a, name), lines(&b, name));
        let what = if name.is_empty() { "table" } else { name };
        // a part with something in it is seen by that
        let mut all: Vec<String> = match (x, y) {
            (None, Some([])) if !name.is_empty() || b.len() == 1 => vec![format!("+ {what}")],
            (Some([]), None) => vec![format!("- {what}")],
            _ => vec![],
        };
        all.extend(iptables::changed(x.unwrap_or_default(), y.unwrap_or_default()));
        if !all.is_empty() {
            found.push(place(new, name.strip_prefix("chain ").unwrap_or(name)).trim_end().to_string());
            found.extend(all);
        }
    }
    found
}

/// The cards that these rules name in a way that only works while the card is there: "iif" and "oif" in place of "iifname" and "oifname".
fn needed_cards<'a>(text: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    for line in text {
        let words: Vec<&str> = line.split([' ', '\t', ',']).filter(|word| !word.is_empty()).collect();
        for (at, _) in words.iter().enumerate().filter(|(_, word)| ["iif", "oif"].contains(word)) {
            let names =
                words[at + 1..].iter().skip_while(|word| ["!=", "{"].contains(word)).map_while(|word| word.strip_prefix('"')?.strip_suffix('"'));
            found.extend(names.filter(|name| *name != "lo").map(String::from));
        }
    }
    found.sort();
    found.dedup();
    found
}

/// The same rules, but they also load when a card is missing by now.
fn by_name(script: &str) -> String {
    let line = |line: &str| {
        let words = line.split(' ').map(|word| match word.trim_start() {
            "iif" => word.replace("iif", "iifname"),
            "oif" => word.replace("oif", "oifname"),
            _ => word.into(),
        });
        words.collect::<Vec<_>>().join(" ")
    };
    script.lines().map(|text| line(text) + "\n").collect()
}

/// All tables of the user as they are in this list, and no others.
fn exchange(own: &[Table], new: &[Table]) -> (String, Vec<String>) {
    let mut script: String = own.iter().filter(|t| find(new, t).is_none()).map(gone).collect();
    script.extend(new.iter().map(anew));
    let mut lines = vec![];
    for table in own.iter().filter(|t| find(new, t).is_none()) {
        lines.extend([format!("@ {} {}", table.family, table.name), "- table".into()]);
    }
    lines.extend(new.iter().flat_map(|table| differs(find(own, table), table)));
    (script, lines)
}

/// Nothing of it can be told from what iptables or a program makes at work.
fn only_others(start: &Start) -> String {
    let names = start.others.iter().map(|t| format!("{} {}", t.family, t.name)).collect::<Vec<_>>().join(", ");
    format!("The file {} only has tables with names that iptables or other programs use ({names}), so this app leaves it alone.", start.path)
}

/// words: as for `firewall`, without the "nft" in front of what only nftables has.
fn change(h: &Helper, start: &Start, words: &[&str], asked: Option<&Wish>) -> Result<Change, i32> {
    if !start.wrong.is_empty() {
        h.say(&start.wrong);
        let what = if words == ["off"] { "it isn't known which rules are yours" } else { "nothing can be changed from here" };
        return h.end(ended::FAILED, format!("The file {} has a mistake, so {what}.", start.path));
    }
    if words == ["off"] && start.tables.is_empty() && !start.others.is_empty() {
        return h.end(ended::FAILED, only_others(start));
    }
    let own = h.nft_own(start)?;
    // one that isn't the user's would be lost, also when the rules from before come back
    let taken = |new: &[Table]| match h.nft_rules().is_ok_and(|all| new.iter().any(|t| find(&all, t).is_some() && find(&own, t).is_none())) {
        true => h.end(ended::FAILED, "Another program has a table of this name."),
        false => Ok(()),
    };
    let (words, kept) = match words {
        [rest @ .., "now"] => (rest, false),
        [rest @ .., "kept"] => (rest, true),
        _ => (words, true),
    };
    let mut then = if kept { Then::Save } else { Then::Nothing };
    let mut back: String = own.iter().map(anew).collect();
    let mut careful: Vec<String> = vec![];
    let (script, mut lines) = match (words, asked) {
        (_, Some(asked)) => wish(h, &own, asked)?,
        (["usual", rest @ ..], _) if !rest.is_empty() => usual(h, &own, rest)?,
        (["nft", "remove", rest @ ..], _) => {
            let (table, chain, at) = rule(h, &own, rest)?;
            let one = &chain.rules[at];
            let mut script = format!("delete rule {} {} {} handle {}\n", table.family, table.name, chain.name, one.handle);
            if let Some(set) = own_set(table, &chain.name, one) {
                let _ = writeln!(script, "delete set {} {} {set}", table.family, table.name);
            }
            careful.extend(loses_answers(table, chain, at).then(|| "! answers".into()));
            (script, vec![place(table, &chain.name), format!("- {}", one.text)])
        }
        (["nft", "move", rest @ .., to @ ("up" | "down")], _) => {
            let (table, chain, at) = rule(h, &own, rest)?;
            // in front of the one above, or behind the one below, which is in front of the one after that
            let other = if *to == "up" { at.checked_sub(1) } else { Some(at + 1).filter(|n| *n < chain.rules.len()) };
            let Some(other) = other else { return h.end(ended::FAILED, "There is no rule on that side of it.") };
            let before = if *to == "up" { Some(other) } else { Some(other + 1).filter(|n| *n < chain.rules.len()) };
            let (one, mut script) = (&chain.rules[at], String::new());
            put(&mut script, table, &chain.name, before.map(|n| chain.rules[n].handle), &one.text);
            let _ = writeln!(script, "delete rule {} {} {} handle {}", table.family, table.name, chain.name, one.handle);
            let side = if *to == "up" { "^" } else { "v" };
            (script, vec![place(table, &chain.name), format!("{side} {}", one.text), format!("  {}", chain.rules[other].text)])
        }
        (["nft", "replace", rest @ .., text], _) => {
            let text = written(h, text)?;
            let (table, chain, at) = rule(h, &own, rest)?;
            let one = &chain.rules[at];
            let script = format!("replace rule {} {} {} handle {} {text}\n", table.family, table.name, chain.name, one.handle);
            (script, vec![place(table, &chain.name), format!("- {}", one.text), format!("+ {text}")])
        }
        (["nft", "write", family, name, chain, side @ ("first" | "last"), text], _) => {
            let text = written(h, text)?;
            let table = own.iter().find(|t| t.is(family, name));
            let Some((table, chain)) = table.and_then(|t| Some((t, t.chains.iter().find(|c| c.name == *chain)?))) else {
                return h.end(ended::FAILED, "This chain isn't there any more.");
            };
            let mut script = String::new();
            put(&mut script, table, &chain.name, chain.rules.first().filter(|_| *side == "first").map(|r| r.handle), &text);
            (script, vec![place(table, &chain.name), format!("+ {text}")])
        }
        (["nft", "save"], _) => {
            let (_, lines) = exchange(&start.tables, &own);
            (String::new(), lines)
        }
        (["nft", "back", name], _) => {
            if !is_plain(name) {
                return h.end(WRONG, "Refused: that isn't a file.");
            }
            let text = done(h, Own::open(&h.pc, format!("{ROOM}/{KEPT}")).and_then(|room| room.bytes(name)))?;
            let tables = match h.nft_loaded(&format!("{ROOM}/{KEPT}/{name}")) {
                Ok(tables) => tables.into_iter().filter(|t| !t.taken).collect::<Vec<_>>(),
                Err(why) => return h.end(ended::FAILED, why),
            };
            taken(&tables)?;
            then = Then::Put(text);
            back.extend(tables.iter().filter(|t| find(&own, t).is_none()).map(gone));
            exchange(&own, &tables)
        }
        (["nft", "on"], _) => {
            if start.tables.is_empty() && !start.others.is_empty() {
                return h.end(ended::FAILED, only_others(start));
            }
            let iptables = || h.iptables().filter(|now| now.loads_rules(h)).map(|_| "iptables".to_string());
            if let Some(rival) = rival(h).or_else(iptables) {
                return h.end(ended::FAILED, two(&rival));
            }
            then = Then::TurnOn;
            let new = if start.tables.is_empty() { nft::read(SIMPLE) } else { start.tables.clone() };
            taken(&new)?;
            back.extend(new.iter().filter(|t| find(&own, t).is_none()).map(gone));
            let (script, mut lines) = exchange(&own, &new);
            let script = if lines.is_empty() { String::new() } else { script }; // they are at work already
            lines.extend([format!("@ {UNIT}"), "+ enabled".into()]);
            (script, lines)
        }
        (["off"], _) => {
            then = Then::Off;
            let (script, mut lines) = exchange(&own, &[]);
            lines.extend(h.systemd_says("is-enabled", UNIT).then(|| [format!("@ {UNIT}"), "- enabled".into()]).into_iter().flatten());
            if lines.is_empty() {
                return h.end(ended::FAILED, "That is so already.");
            }
            (script, lines)
        }
        _ => return h.end(WRONG, "Unknown action."),
    };
    if then == Then::Save && words != ["nft", "save"] {
        // the file gets all that is at work, also what it doesn't have yet
        let (_, more) = exchange(&start.tables, &own);
        lines.extend((!more.is_empty()).then(|| "! file".into()).into_iter().chain(more));
    }
    let anew = then == Then::Save || then == Then::TurnOn && start.tables.is_empty();
    lines.extend((anew && start.brings_others()).then(|| "! includes".into()));
    if then == Then::Save {
        // the file is loaded before the network is there, and then nft takes none of it
        let new = lines.iter().filter_map(|line| line.strip_prefix("+ "));
        let there = needed_cards(start.tables.iter().chain(&start.others).flat_map(|t| t.text.lines()));
        let cards =
            needed_cards(own.iter().flat_map(|t| t.text.lines()).chain(new)).into_iter().filter(|card| !there.contains(card)).collect::<Vec<_>>();
        lines.extend((!cards.is_empty()).then(|| format!("! cards {}", cards.join(", "))));
    }
    lines.extend(careful);
    Ok(Change { script, back, lines, then })
}

/// preview-firewall, for nftables: what the step would change. Nothing happens yet.
pub fn preview(h: &mut Helper, words: &[&str], asked: Option<&Wish>) -> Step {
    let Some(start) = h.nft_start() else { return h.unsupported() };
    let change = change(h, &start, words, asked)?;
    h.nft_checked(&change.script)?;
    h.nft_checked(&change.back)?; // or nothing could bring the old rules back
    change.lines.iter().for_each(|line| h.say(line));
    h.shown.put("firewall", List::Text(asked_for(words, &change)));
    Ok(())
}

/// To see at once whether it is still the same change. words: these also say whether it is only for now.
fn asked_for(words: &[&str], change: &Change) -> String {
    format!("{}\n{}{}", words.join(" "), change.script, change.lines.join("\n"))
}

/// The change that `preview` has shown.
pub fn run(h: &mut Helper, words: &[&str], asked: Option<&Wish>) -> Step {
    let shown = h.approved("firewall")?;
    let Some(start) = h.nft_start() else { return h.unsupported() };
    let change = change(h, &start, words, asked)?;
    if !matches!(shown, List::Text(text) if text == asked_for(words, &change)) {
        return h.end(crate::helper::CHANGED, "The rules have changed meanwhile, so nothing was done. Look at the list again.");
    }
    let Change { script, back, then, .. } = change;
    if then == Then::Off {
        return off(h, &start, &script);
    }
    let writes = matches!(then, Then::Save | Then::Put(_)) || then == Then::TurnOn && start.tables.is_empty();
    if writes {
        may_put(h, &start.path)?;
    }
    if !script.is_empty() {
        h.nft_checked(&back)?;
        h.nft_load(&script)?;
        h.say("The new rules are at work.");
        if !stays(h) {
            // a card that a rule names can be gone by now, such as that of a VPN
            if h.nft_load(&back).is_err() && h.nft_load(&by_name(&back)).is_err() {
                let next = match h.systemd_says("is-enabled", UNIT) {
                    true => "The next start of the PC loads them again.",
                    false => "They aren't loaded at the start of this PC either, so load them yourself.",
                };
                return h.end(ended::FAILED, format!("Needs you: the old rules could not be put back. {next} They are in {}.", start.path));
            }
            return h.end(ended::STOPPED, "The old rules are back.");
        }
    }
    let on = if start.tables.is_empty() { nft::read(SIMPLE) } else { start.tables.clone() };
    let done = match then {
        Then::Nothing | Then::Off => {
            h.say("They stay until the next start of the PC.");
            Ok(())
        }
        Then::Save => save(h, &start, None, &start.tables),
        Then::Put(text) => save(h, &start, Some(text), &start.tables),
        Then::TurnOn => {
            let kept = if start.tables.is_empty() { save(h, &start, None, &on) } else { Ok(()) };
            kept.and_then(|()| h.step(&["systemctl", "enable", UNIT])).map(|()| h.say("They are loaded at every start of the PC."))
        }
    };
    not_kept(h, done, !script.is_empty())
}

/// After a yes, the rules are at work, whatever else goes wrong.
pub fn not_kept(h: &Helper, done: Step, at_work: bool) -> Step {
    if done.is_err() && at_work {
        h.say("The new rules are at work, but they count only until the next start of the PC.");
    }
    done
}

/// The user is asked in the window whether all still works. No answer, and no window, mean no.
pub fn stays(h: &mut Helper) -> bool {
    h.tell("TRIAL", &TRIAL.to_string());
    let end = Instant::now() + Duration::from_secs(TRIAL);
    while !h.ending() {
        let left = end.saturating_duration_since(Instant::now());
        match h.input.as_mut().map(|input| input.hear(Some(left))) {
            Some(Heard::Line(line)) => return line == "stay",
            Some(Heard::Nothing) if !left.is_zero() => {}
            _ => return false,
        }
    }
    false
}

/// Writes the rules that are at work into the start file, or this text. names: the tables that belong in there.
fn save(h: &Helper, start: &Start, text: Option<Vec<u8>>, names: &[Table]) -> Step {
    let text = match text {
        Some(text) => text,
        None => {
            let live = h.nft_rules().or_else(|why| h.end(ended::FAILED, why))?;
            let own: Vec<&Table> = live.iter().filter(|t| !t.taken && find(names, t).is_some()).collect();
            // whoever begins with an empty set of rules goes on to do so
            let empties = start.text.as_ref().is_some_and(|t| t.lines().any(|line| line.trim().trim_end_matches(';') == "flush ruleset"));
            let mut text = format!("#!/usr/sbin/nft -f\n# Written by {}. The files from before are in {ROOM}/{KEPT}.\n\n", crew_base::names::NAME);
            text += if empties { "flush ruleset\n\n" } else { "" };
            // of the sets that rules fill, the file keeps what it had in them
            let laid = |t: &&Table| format!("{}{}\n", gone(t), t.with(find(names, t).map_or(&[], |t| &t.collected)));
            text.extend(own.iter().map(laid));
            // what the file made besides, such as a table with the names of iptables, stays in it
            text.extend(start.others.iter().map(|t| anew(t) + "\n"));
            h.nft_checked(&text)?;
            if !start.others.is_empty() {
                let names = start.others.iter().map(|t| format!("{} {}", t.family, t.name)).collect::<Vec<_>>().join(", ");
                h.say(format!("What the file had for {names} stays in it."));
            }
            text.into_bytes()
        }
    };
    put_file(h, KEPT, &start.path, 0o644, &text)?;
    if !h.systemd_says("is-enabled", UNIT) {
        h.say(format!("Needs you: {UNIT} isn't turned on, so they are not loaded at the next start of the PC."));
    }
    Ok(())
}

/// Could `put_file` write this file, and keep the one from before? Asked before anything changes.
pub fn may_put(h: &Helper, path: &str) -> Step {
    let (folder, file) = path.rsplit_once('/').unwrap_or(("/etc", path));
    let old = h.pc.path(path).symlink_metadata();
    if old.as_ref().is_ok_and(|m| !m.is_file()) {
        let why = "is a link, so something else takes care of it, and nothing is written there.";
        return h.end(ended::FAILED, format!("{path} {why} A change that only counts until the next start of the PC is possible."));
    }
    h.spare(&[Path::new(path)])?;
    if old.is_ok()
        && let Err(e) = Own::open(&h.pc, folder).and_then(|own| own.bytes(file))
    {
        let why = crew_base::text::reason(&e);
        return h.end(
            ended::FAILED,
            format!("{path} can't be written safely, so nothing was changed: {why}. It and its folder have to belong to root alone."),
        );
    }
    Ok(())
}

/// Writes a start file. The one from before is kept in the folder of this name. mode: its rights when it is new.
pub fn put_file(h: &Helper, kept: &str, path: &str, mode: u32, text: &[u8]) -> Step {
    put_and_keep(h, kept, path, mode, text)?;
    h.say(format!("The rules are in {path}."));
    Ok(())
}

/// The same for any file of the system, and says nothing when all went well.
pub fn put_and_keep(h: &Helper, kept: &str, path: &str, mode: u32, text: &[u8]) -> Step {
    may_put(h, path)?;
    let (folder, file) = path.rsplit_once('/').unwrap_or(("/etc", path));
    let old = h.pc.path(path).symlink_metadata();
    let mode = match &old {
        Ok(_) => keep_copy(h, kept, folder, file)?,
        Err(_) => mode,
    };
    done(h, old.map(drop).or_else(|_| Own::made(&h.pc, folder).map(drop)))?;
    done(h, Own::open(&h.pc, folder).and_then(|own| own.put(file, mode, text)))
}

/// The copies from before a change, and when each was made: "NAME TIME".
pub fn copies(h: &Helper, kept: &str) {
    h.say("@@ copies");
    let Ok(room) = Own::open(&h.pc, format!("{ROOM}/{kept}")) else { return };
    for name in room.names() {
        let about = h.pc.path(format!("{ROOM}/{kept}/{name}")).metadata().and_then(|m| m.modified());
        let time = about.ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |t| t.as_secs());
        h.say(format!("{name} {time}"));
    }
}

/// Takes away the tables of the user, and doesn't load them again. The service is only turned off, not stopped: that would delete the rules of
/// everybody. There is no trial: nobody is shut out by this.
fn off(h: &Helper, start: &Start, script: &str) -> Step {
    let own = h.nft_own(start)?;
    if own.iter().any(|t| find(&start.tables, t).is_none_or(|f| f.text != t.text)) {
        // they are in no file
        let text: String = own.iter().map(|t| anew(t) + "\n").collect();
        let path = keep(h, KEPT, start.path.rsplit('/').next().unwrap_or("nftables.conf"), text.as_bytes())?;
        h.say(format!("The rules as they were are kept: {path}"));
    }
    if !script.is_empty() {
        h.nft_load(script)?;
    }
    h.step(&["systemctl", "disable", UNIT])?;
    h.say(format!("The rules are off. The file {} stays as it is.", start.path));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    const RULES: &str = "table inet filter { # handle 1
\tchain input { # handle 1
\t\ttype filter hook input priority filter; policy accept;
\t\tct state { established, related } accept # handle 5
\t\tiif \"lo\" accept # handle 6
\t\ttcp dport 22 accept # handle 8
\t\treject # handle 9
\t}
}
";
    const DOCKER: &str = "table ip docker-bridges { # handle 2
\tchain x { # handle 1
\t\ttype filter hook forward priority filter; policy accept;
\t\tdrop # handle 2
\t}
}
";
    const FILE: &str = "/etc/nftables.conf";
    const PLACE: &str = "@ inet filter input\n";

    /// A PC whose nft says these rules, and loads its start file as the same ones. What it gets is in the files "checked" and "loaded".
    fn bench(live: &str) -> Bench {
        let b = Bench::new();
        std::fs::create_dir_all(b.pc.path("/run/systemd/system")).unwrap();
        b.pc.put("/var/lib/here", "");
        b.pc.put(FILE, "#!/usr/sbin/nft -f\nflush ruleset\n# my own\n");
        for (name, text) in [("live", live), ("file", RULES)] {
            b.pc.put(&format!("/t/{name}"), text);
        }
        let t = b.pc.path("/t").display().to_string();
        b.program(
            "nft",
            &format!(
                "cd {t}; case \"$*\" in '-s -a list ruleset') if [ -e apart ]; then /bin/rm apart; /bin/cat file; else /bin/cat live; fi ;; \
                 '-c -f -') /bin/cat >checked; ! /bin/grep -q nonsense checked || {{ echo 'Error: nonsense'; exit 1; }} ;; \
                 '-f -') /bin/cat >>loaded; echo == >>loaded ;; '-f '*) echo x >apart; [ ! -e broken ] || {{ echo 'Error: broken' >&2; exit 1; }} ;; esac"
            ),
        );
        b.program(
            "systemctl",
            "case \"$*\" in show*) echo 'ExecStart={ path=/usr/sbin/nft ; argv[]=/usr/sbin/nft -f /etc/nftables.conf ; ignore_errors=no }' ;; \
             'is-enabled --quiet nftables.service') ;; is-*) exit 3 ;; *) echo \"DID $*\" ;; esac",
        );
        b
    }

    fn loaded(b: &Bench) -> Vec<String> {
        let text = std::fs::read_to_string(b.pc.path("/t/loaded")).unwrap_or_default();
        let _ = std::fs::remove_file(b.pc.path("/t/loaded"));
        text.split("==\n").filter(|t| !t.is_empty()).map(String::from).collect()
    }

    /// Looks at the change, and does it with this answer.
    fn tries(b: &Bench, words: &str, answer: &str) -> (String, Step, String, Vec<String>) {
        let mut h = b.helper();
        let shown = h.act(&format!("preview-firewall {words}"));
        let list = b.said();
        if shown.is_err() {
            return (list, shown, String::new(), loaded(b));
        }
        b.says(answer);
        let end = h.act(&format!("firewall {words}"));
        (list, end, b.said(), loaded(b))
    }

    fn handle(n: u32, text: &str) -> String {
        format!("inet filter input {n} {}", mark(text))
    }

    #[test]
    fn where_systemd_has_the_rules_from() {
        for (command, path) in [
            ("ExecStart={ path=/usr/sbin/nft ; argv[]=/usr/sbin/nft -f /etc/nftables.conf ; x }", Some("/etc/nftables.conf")),
            ("argv[]=/usr/sbin/nft flush ruleset; include \"/etc/nftables/rules/main.nft\" ;", Some("/etc/nftables/rules/main.nft")),
            ("/sbin/nft -f /etc/sysconfig/nftables.conf;", Some("/etc/sysconfig/nftables.conf")),
            ("/sbin/nft -f /etc/../home/x", None),
            ("/sbin/nft -f /etc/a//b", None),
            ("/sbin/nft -f /home/x", None),
            ("", None),
        ] {
            assert_eq!(path_in(command).as_deref(), path, "{command}");
        }
    }

    #[test]
    fn a_table_for_one_kind_of_address() {
        let four = RULES.replace("table inet", "table ip");
        let b = bench(&four);
        b.pc.put("/t/file", &four);
        let place = "@ ip filter input\n";
        let list = |words: &str| tries(&b, &format!("rule {words}"), "stay").0;
        // what is blocked still comes in over the other one
        assert_eq!(list("deny in tcp:23 any any now"), format!("{place}+ tcp dport 23 drop\n! ip6\n"));
        assert!(!list("deny in tcp:23 192.0.2.7 any now").contains('!') && !list("allow in tcp:23 any any now").contains('!'));
        // the numbers stand as nft lists them, or the same rule would come once more
        assert_eq!(list("allow in tcp:443,tcp:80,tcp:80 any any now"), format!("{place}+ tcp dport {{ 80, 443 }} accept\n"));
    }

    #[test]
    fn what_can_be_one_rule() {
        for text in ["tcp dport 22 accept", "tcp dport { 22, 80 } accept comment \"a; b # c\"", "jump rest"] {
            assert!(is_rule(text), "{text}");
        }
        for text in ["", " ", "accept; flush ruleset", "accept\nflush ruleset", "accept }", "} accept {", "a \"b", "$x", "a \"$x\"", "a \\", "a # b"]
        {
            assert!(!is_rule(text), "{text}");
        }
    }

    #[test]
    fn long_lists() {
        let many = |what: &str, much: usize| (0..much).map(|n| format!("\t\tip saddr 192.0.2.{n} {what} # handle {}\n", n + 20)).collect::<String>();
        let of = |name: &str, much: usize| format!("table inet {name} {{ # handle 1\n\tchain c {{ # handle 2\n{}\t}}\n}}\n", many("drop", much));
        // a program can have thousands of them, and the user's own come in full
        let text = of("firewalld", 5000) + &of("filter", 300);
        let lines = short(&text, &nft::read(&text));
        assert_eq!(lines.len(), 4 + SHOWN + 1 + 4 + 300);
        assert_eq!((lines[2 + SHOWN], lines[3 + SHOWN]), ("\t\t…", "\t}"));
        let b = bench(&(of("filter", 300) + DOCKER));
        assert_eq!(b.helper().act("look-firewall"), Ok(()));
        let b = bench(&of("filter", 5000));
        b.said();
        assert_eq!(b.helper().act("look-firewall"), Err(ended::FAILED));
        assert!(b.said().ends_with("There are 5004 lines of rules. This page shows 4000 at most, so it shows none of them.\n"));
    }

    #[test]
    fn looking() {
        let b = bench(&(RULES.to_string() + DOCKER));
        b.tells(&["ss"]);
        let said = |b: &Bench| (b.helper().act("look-firewall"), b.said()).1;
        let end = format!("@@ nft\n{RULES}{DOCKER}@@ listens\nRAN ss -Htulnp\n");
        assert_eq!(said(&b), format!("@@ kind nftables on\n@@ start {FILE} same enabled\n\n@@ ours\ninet filter\n@@ copies\n{end}"));
        b.pc.put("/t/file", RULES.replace("22", "23"));
        assert!(said(&b).contains(&format!("@@ start {FILE} other enabled\n")));
        // a mistake in the file: whose rules these are can't be known then
        b.pc.put("/t/broken", "");
        assert!(said(&b).starts_with(&format!("@@ kind nftables off\n@@ start {FILE} wrong enabled\nError: broken\n@@ ours\n@@ copies\n")));
        assert_eq!(tries(&b, "nft remove inet filter input 8 x", "").1, Err(ended::FAILED));
        std::fs::remove_file(b.pc.path("/t/broken")).unwrap();
        b.pc.put("/t/file", "");
        assert!(said(&b).starts_with(&format!("@@ kind nftables off\n@@ start {FILE} empty enabled\n")));
        std::fs::remove_file(b.pc.path(FILE)).unwrap();
        assert!(said(&b).contains(&format!("@@ start {FILE} none enabled\n")));
    }

    #[test]
    fn a_change_that_stays() {
        let b = bench(&(RULES.to_string() + DOCKER));
        let (list, end, said, loaded) = tries(&b, "rule allow in tcp:80,tcp:443,udp:53 192.0.2.0/24 any kept", "stay");
        let rules = ["ip saddr 192.0.2.0/24 tcp dport { 80, 443 } accept", "ip saddr 192.0.2.0/24 udp dport 53 accept"];
        assert_eq!(list, format!("{PLACE}+ {}\n+ {}\n", rules[0], rules[1]));
        // in front of the refusal of all else
        assert_eq!(loaded, [rules.map(|r| format!("insert rule inet filter input handle 9 {r}\n")).concat()]);
        assert_eq!(end, Ok(()));
        let kept = "The file as it was is kept: /var/lib/tux-crew/nftables/nftables.conf";
        assert_eq!(said, format!("The new rules are at work.\n{kept}\nThe rules are in {FILE}.\n"));
        assert_eq!(b.told(), "@TRIAL 30\n");
        let text = std::fs::read_to_string(b.pc.path(FILE)).unwrap();
        assert!(text.contains("\nflush ruleset\n\ntable inet filter\ndelete table inet filter\ntable inet filter {\n\tchain input {\n"), "{text}");
        assert!(!text.contains("handle") && !text.contains("docker"), "{text}");
        assert!(std::fs::read_to_string(b.pc.path("/var/lib/tux-crew/nftables/nftables.conf")).unwrap().contains("# my own"));
    }

    #[test]
    fn a_change_that_nobody_wants() {
        let b = bench(RULES);
        let words = format!("nft remove {} now", handle(8, "tcp dport 22 accept"));
        let back = format!("table inet filter\ndelete table inet filter\n{}", nft::read(RULES)[0].text.clone() + "\n");
        for answer in ["cancel", "", "y"] {
            let (list, end, said, loaded) = tries(&b, &words, answer);
            assert_eq!(list, format!("{PLACE}- tcp dport 22 accept\n"));
            assert_eq!((end, said.as_str()), (Err(ended::STOPPED), "The new rules are at work.\nThe old rules are back.\n"), "{answer}");
            assert_eq!(loaded, ["delete rule inet filter input handle 8\n".to_string(), back.clone()]);
        }
        // the window is gone
        let mut h = b.helper();
        assert_eq!(h.act(&format!("preview-firewall {words}")), Ok(()));
        b.leaves();
        assert_eq!((h.act(&format!("firewall {words}")), loaded(&b).len()), (Err(ended::STOPPED), 2));
        assert!(b.pc.word(FILE).contains("# my own"));
        b.said();
        // for now only
        let (_, end, said, _) = tries(&b, &words, "stay");
        assert_eq!((end, said.lines().last()), (Ok(()), Some("They stay until the next start of the PC.")));
        assert!(b.pc.word(FILE).contains("# my own"));
    }

    #[test]
    fn nothing_that_was_not_shown() {
        let b = bench(RULES);
        let words = format!("nft remove {}", handle(8, "tcp dport 22 accept"));
        assert_eq!(b.helper().act(&format!("firewall {words}")), Err(crate::helper::CHANGED));
        let mut h = b.helper();
        assert_eq!(h.act(&format!("preview-firewall {words}")), Ok(()));
        b.pc.put("/t/live", RULES.replace("handle 8", "handle 18"));
        assert_eq!(h.act(&format!("firewall {words}")), Err(ended::FAILED));
        assert_eq!(h.act("preview-firewall rule allow in tcp:80 any any kept"), Ok(()));
        assert_eq!(h.act("firewall rule allow in tcp:81 any any kept"), Err(crate::helper::CHANGED));
        // only for now was the question
        assert_eq!(h.act("preview-firewall rule allow in tcp:80 any any now"), Ok(()));
        assert_eq!(h.act("firewall rule allow in tcp:80 any any kept"), Err(crate::helper::CHANGED));
        assert!(loaded(&b).is_empty());
        b.said();
        // what nft doesn't take is never tried
        let (list, end, ..) = tries(&b, &format!("nft write inet filter input last {}", base64::encode(b"nonsense")), "stay");
        assert_eq!((list.as_str(), end), ("Error: nonsense\n", Err(ended::FAILED)));
        for words in
            ["nft", "nft x", "nft write inet filter input last ?", "nft write inet filter input last YTsgYg==", "nft back ../x", "usual in=x", "x"]
        {
            assert_eq!(tries(&b, words, "stay").1, Err(WRONG), "{words}");
        }
        for words in ["nft write inet filter no last YWNjZXB0", "nft write ip docker-bridges x last YWNjZXB0", "nft remove a b c 1 x"] {
            assert_eq!(tries(&b, words, "stay").1, Err(ended::FAILED), "{words}");
        }
        assert!(loaded(&b).is_empty());
    }

    #[test]
    fn each_kind_of_change() {
        let b = bench(RULES);
        let ssh = "tcp dport 22 accept";
        let one = |words: &str| {
            let (list, end, _, loaded) = tries(&b, &format!("{words} now"), "stay");
            assert_eq!(end, Ok(()), "{words}: {list}");
            (list.strip_prefix(PLACE).unwrap_or(&list).to_string(), loaded.concat().replace("inet filter input", "I"))
        };
        let said = |list: &str, script: &str| (list.to_string(), script.to_string());
        assert_eq!(one("rule deny in any 192.0.2.7/32 any"), said("+ ip saddr 192.0.2.7 drop\n", "insert rule I handle 8 ip saddr 192.0.2.7 drop\n"));
        assert_eq!(
            one("rule reject in udp:5 any wg0"),
            said("+ iifname \"wg0\" udp dport 5 reject\n", "insert rule I handle 8 iifname \"wg0\" udp dport 5 reject\n")
        );
        let limit = |n: u32, ip: &str| {
            format!("tcp dport 23 ct state new add @crew-{n}-92b5062b {{ {ip} saddr limit rate over 6/minute burst 6 packets }} drop")
        };
        let set = |n: u32| {
            let what = format!("type ipv{n}_addr; size 65535; flags dynamic,timeout; timeout 2m;");
            format!("add set inet filter crew-{n}-92b5062b {{ {what} }}\n")
        };
        let (four, six) = (limit(4, "ip"), limit(6, "ip6"));
        assert_eq!(
            one("rule limit in tcp:23 any any"),
            said(
                &format!("+ {four}\n+ {six}\n+ tcp dport 23 accept\n"),
                &format!(
                    "{}insert rule I handle 8 {four}\n{}insert rule I handle 8 {six}\ninsert rule I handle 9 tcp dport 23 accept\n",
                    set(4),
                    set(6)
                )
            )
        );
        // nothing decides yet about what goes out
        assert_eq!(
            one("rule deny out tcp:25 any any"),
            said(
                "@ inet filter output\n+ tcp dport 25 drop\n",
                "add chain inet filter output { type filter hook output priority filter; policy accept; }\nadd rule inet filter output tcp dport 25 drop\n"
            )
        );
        assert_eq!(
            one("usual in=deny"),
            said(
                "- policy accept\n+ policy drop\n+ meta l4proto ipv6-icmp accept\n+ ip6 saddr fe80::/10 udp dport 546 accept\n! needs\n",
                "chain I { policy drop; }\ninsert rule I handle 8 meta l4proto ipv6-icmp accept\n\
                 insert rule I handle 8 ip6 saddr fe80::/10 udp dport 546 accept\n"
            )
        );
        let h = handle(8, ssh);
        assert_eq!(
            one(&format!("nft move {h} up")),
            said(&format!("^ {ssh}\n  iif \"lo\" accept\n"), &format!("insert rule I handle 6 {ssh}\ndelete rule I handle 8\n"))
        );
        assert_eq!(one(&format!("nft move {h} down")), said(&format!("v {ssh}\n  reject\n"), &format!("add rule I {ssh}\ndelete rule I handle 8\n")));
        let text = base64::encode(b"tcp dport 24 accept");
        assert_eq!(
            one(&format!("nft replace {h} {text}")),
            said(&format!("- {ssh}\n+ tcp dport 24 accept\n"), "replace rule I handle 8 tcp dport 24 accept\n")
        );
        assert_eq!(
            one(&format!("nft write inet filter input first {text}")),
            said("+ tcp dport 24 accept\n", "insert rule I handle 5 tcp dport 24 accept\n")
        );
        for (words, why) in [
            ("rule allow in tcp:22 any any now", "This rule is there already.\n"),
            ("usual in=allow now", "That is so already.\n"),
            (&format!("nft move {} down now", handle(9, "reject")), "There is no rule on that side of it.\n"),
            (&format!("nft remove {} now", handle(9, "drop")), "This rule isn't there any more.\n"),
        ] {
            let (list, end, ..) = tries(&b, words, "stay");
            assert_eq!((list.as_str(), end), (why, Err(ended::FAILED)), "{words}");
        }
    }

    /// Something has used iptables, and its rule went into a table of the user. The file must not lose that table with the next change.
    #[test]
    fn a_table_that_iptables_uses_as_well() {
        let nat = |more: &str| {
            format!(
                "table ip nat {{ # handle 7\n\tchain postrouting {{ # handle 1\n\t\ttype nat hook postrouting priority srcnat; policy accept;\n\t\tmasquerade # handle 2\n\t}}\n{more}}}\n"
            )
        };
        let theirs = "\tchain POSTROUTING { # handle 3\n\t\ttype nat hook postrouting priority srcnat; policy accept;\n\t\toifname \"wg0\" masquerade # handle 4\n\t}\n";
        let b = bench(&(RULES.to_string() + &nat(theirs)));
        b.pc.put("/t/file", RULES.to_string() + &nat(""));
        assert!((b.helper().act("look-firewall"), b.said()).1.contains(&format!("@@ start {FILE} same enabled\n")));
        let (list, end, said, _) = tries(&b, "rule allow in tcp:80 any any kept", "stay");
        assert_eq!((list.as_str(), end), ("@ inet filter input\n+ tcp dport 80 accept\n", Ok(())));
        assert!(said.contains("What the file had for ip nat stays in it.\n"), "{said}");
        let file = b.pc.word(FILE);
        assert!(file.contains("\tchain postrouting {\n") && !file.contains("POSTROUTING"), "{file}");
    }

    /// The file is loaded before the network is there.
    #[test]
    fn a_card_that_can_be_missing() {
        let rule = |text: &str, time: &str| format!("nft write inet filter input last {} {time}", base64::encode(text.as_bytes()));
        let b = bench(RULES);
        assert!(tries(&b, &rule("iif \"wg0\" accept", "kept"), "no").0.ends_with("+ iif \"wg0\" accept\n! cards wg0\n"));
        for (text, time) in [("iif \"wg0\" accept", "now"), ("iifname \"wg0\" accept", "kept"), ("oif \"lo\" accept", "kept")] {
            assert!(!tries(&b, &rule(text, time), "no").0.contains("! cards"), "{text}");
        }
        assert_eq!(needed_cards(["iif { \"a\", \"b\" } oif != \"c\" accept"].into_iter()), ["a", "b", "c"]);
        // it went away while the new rules were on trial
        let b = bench(&RULES.replace("iif \"lo\"", "iif \"wg0\""));
        b.pc.put("/t/file", RULES.replace("iif \"lo\"", "iif \"wg0\""));
        let nft = std::fs::read_to_string(b.bin().join("nft")).unwrap();
        let gone = "'-f -') /bin/cat >now; if [ -e loaded ] && /bin/grep -q 'iif ' now; then exit 1; fi; /bin/cat now >>loaded; echo == >>loaded ;;";
        b.program("nft", &nft.replace("'-f -') /bin/cat >>loaded; echo == >>loaded ;;", gone));
        let (_, end, said, scripts) = tries(&b, "rule allow in tcp:80 any any now", "no");
        assert!(end == Err(ended::STOPPED) && said.ends_with("The old rules are back.\n"), "{said}");
        assert!(scripts[1].contains("\t\tiifname \"wg0\" accept\n"), "{scripts:?}");
    }

    /// The file itself makes a table with a name of iptables. At work it could be from iptables, but in the file it must not get lost.
    #[test]
    fn tables_with_the_names_of_iptables() {
        let nat = "table ip nat { # handle 7
\tchain POSTROUTING { # handle 1
\t\ttype nat hook postrouting priority srcnat; policy accept;
\t\tmasquerade # handle 2
\t}
}
";
        let both = RULES.to_string() + nat;
        let b = bench(&both);
        b.pc.put("/t/file", &both);
        let (list, end, said, _) = tries(&b, "rule allow in tcp:80 any any kept", "stay");
        assert_eq!((list.as_str(), end), ("@ inet filter input\n+ tcp dport 80 accept\n", Ok(())));
        assert!(said.contains("What the file had for ip nat stays in it.\n"), "{said}");
        assert!(b.pc.word(FILE).contains("\t\tmasquerade\n"));
        // nothing else is in it
        b.pc.put("/t/file", nat);
        b.pc.put("/t/live", nat);
        assert!((b.helper().act("look-firewall"), b.said()).1.contains(&format!("@@ start {FILE} others enabled\n")));
        let (list, end, ..) = tries(&b, "nft on", "stay");
        assert!(end == Err(ended::FAILED) && list.contains("only has tables with names that iptables or other programs use (ip nat)"), "{list}");
        let (list, end, _, scripts) = tries(&b, "off", "");
        assert!(end == Err(ended::FAILED) && scripts.is_empty() && list.contains("only has tables with names"), "{list}");
    }

    #[test]
    fn a_file_with_a_mistake_is_never_called_off() {
        let b = bench(RULES);
        b.pc.put("/t/broken", "");
        let (said, end, ..) = tries(&b, "off", "");
        assert_eq!(end, Err(ended::FAILED));
        assert!(said.ends_with("has a mistake, so it isn't known which rules are yours.\n"), "{said}");
        // and nobody turns it off without having seen what goes
        assert!(b.helper().act("firewall off").is_err() && !b.said().contains("DID"));
    }

    #[test]
    fn tables_for_one_kind_of_address() {
        let ip = |more: &str| RULES.replace("inet", "ip") + more;
        let see = |live: &str, words: &str| {
            let b = bench(live);
            b.pc.put("/t/file", live);
            tries(&b, words, "no").0
        };
        let other = "None of your tables can hold this rule: they are for another kind of address.\n";
        assert_eq!(see(&ip(""), "rule deny in tcp:23 2001:db8::/32 any now"), other);
        assert_eq!(see(&ip(""), "usual in=deny now"), "@ ip filter input\n- policy accept\n+ policy drop\n! ip6\n");
        // what is for bridges isn't touched, and the other kind of address gets a chain of its own
        let more = "table arp filter { # handle 8\n\tchain input { # handle 1\n\t\ttype filter hook input priority filter; policy accept;\n\t}\n}\ntable ip6 mine { # handle 9\n}\n";
        let shut = "@ ip filter input\n- policy accept\n+ policy drop\n";
        let new = "@ ip6 mine input\n+ policy drop\n+ ct state established,related accept\n+ iif \"lo\" accept\n+ meta l4proto ipv6-icmp accept\n+ ip6 saddr fe80::/10 udp dport 546 accept\n! needs\n";
        assert_eq!(see(&ip(more), "usual in=deny now"), format!("{shut}{new}"));
        // in a table for both kinds, the other one goes on to its own chain
        let more = "table inet mine { # handle 9\n}\n";
        let new = new.replace("ip6 mine", "inet mine").replace("+ ct state", "+ meta nfproto ipv4 accept\n+ ct state");
        assert_eq!(see(&ip(more), "usual in=deny now"), format!("{shut}{new}"));
    }

    #[test]
    fn care_before_all_is_shut() {
        let b = bench(&RULES.replace("ct state { established, related } accept", "ct state invalid drop"));
        assert_eq!(
            tries(&b, "usual in=deny out=deny now", "").0,
            format!(
                "{PLACE}- policy accept\n+ policy drop\n+ ct state established,related accept\n+ meta l4proto ipv6-icmp accept\n\
                 + ip6 saddr fe80::/10 udp dport 546 accept\n@ inet filter output\n+ policy drop\n+ ct state established,related accept\n+ oif \"lo\" accept\n+ meta l4proto ipv6-icmp accept\n\
                 ! needs\n"
            )
        );
        // the other way round: the rule for the answers goes where all else is dropped
        let shut = RULES.replace("policy accept", "policy drop");
        let b = bench(&shut);
        let answers = "ct state { established, related } accept";
        let h = handle(5, answers);
        assert_eq!(tries(&b, &format!("nft remove {h} now"), "").0, format!("{PLACE}- {answers}\n! answers\n"));
        assert_eq!(tries(&b, &format!("nft remove {} now", handle(8, "tcp dport 22 accept")), "").0, format!("{PLACE}- tcp dport 22 accept\n"));
    }

    /// Each address by itself, in a set of the app that goes with the rule.
    #[test]
    fn how_often_somebody_may_try() {
        let rule = "tcp dport 23 ct state new add @crew-4-92b5062b { ip saddr limit rate over 6/minute burst 6 packets } drop";
        let set = "\tset crew-4-92b5062b {\n\t\ttype ipv4_addr\n\t\tflags dynamic,timeout\n\t\telements = { 192.0.2.7 limit rate over 6/minute burst 6 packets }\n\t}\n\n";
        let with = |rules: &str| RULES.replace("\tchain input", &format!("{set}\tchain input")).replace("\t\ttcp", &format!("{rules}\t\ttcp"));
        let b = bench(&with(&format!("\t\t{rule} # handle 7\n")));
        let remove = format!("nft remove {} now", handle(7, rule));
        let (list, end, _, scripts) = tries(&b, &remove, "stay");
        assert_eq!((list, end), (format!("{PLACE}- {rule}\n"), Ok(())));
        assert_eq!(scripts, ["delete rule inet filter input handle 7\ndelete set inet filter crew-4-92b5062b\n"]);
        // another rule counts in there as well
        let b = bench(&with(&format!("\t\t{rule} # handle 7\n\t\tudp dport 1 add @crew-4-92b5062b {{ ip saddr }} # handle 10\n")));
        assert_eq!(tries(&b, &remove, "stay").3, ["delete rule inet filter input handle 7\n"]);
        // for one kind of address
        let b = bench(RULES);
        let list = tries(&b, "rule limit in tcp:23 192.0.2.0/24 any now", "").0;
        assert!(list.contains("+ ip saddr 192.0.2.0/24 tcp dport 23 ct state new add @crew-4-") && !list.contains("crew-6"), "{list}");
    }

    /// What the file has or lacks besides the change itself isn't changed in silence.
    #[test]
    fn what_else_the_file_gets() {
        let b = bench(&RULES.replace("22 accept", "23 accept"));
        let (list, end, ..) = tries(&b, "rule allow in tcp:80 any any kept", "stay");
        assert_eq!((list, end), (format!("{PLACE}+ tcp dport 80 accept\n! file\n{PLACE}- tcp dport 22 accept\n+ tcp dport 23 accept\n"), Ok(())));
        assert!(!tries(&b, "rule allow in tcp:81 any any now", "").0.contains("! file"));
        // these stand in no file, so there is a copy
        let (_, end, said, _) = tries(&b, "off", "");
        assert!(end == Ok(()) && said.contains("The rules as they were are kept: /var/lib/tux-crew/nftables/nftables.conf.2\n"), "{said}");
        assert!(b.pc.word("/var/lib/tux-crew/nftables/nftables.conf.2").contains("tcp dport 23 accept"));
        // a file that can't be kept: nothing is tried at all
        let b = bench(RULES);
        std::fs::set_permissions(b.pc.path(FILE), std::os::unix::fs::PermissionsExt::from_mode(0o666)).unwrap();
        let (_, end, said, scripts) = tries(&b, "rule allow in tcp:80 any any kept", "stay");
        assert!(end == Err(ended::FAILED) && said.contains("can't be written safely") && scripts.is_empty(), "{said}");
    }

    /// The same rules in another order are another firewall.
    #[test]
    fn rules_in_another_order() {
        let live = RULES
            .replace("\t\ttcp dport 22 accept # handle 8\n\t\treject # handle 9\n", "\t\treject # handle 9\n\t\ttcp dport 22 accept # handle 8\n");
        let b = bench(&live);
        let lines = "v reject\n  tcp dport 22 accept\n";
        assert_eq!(tries(&b, "nft on", "").0, format!("{PLACE}{lines}@ {UNIT}\n+ enabled\n"));
        assert!((b.helper().act("look-firewall"), b.said()).1.contains(&format!("@@ start {FILE} other ")));
        let list = tries(&b, "rule allow in tcp:80 any any kept", "").0;
        assert!(list.contains("! file\n") && list.ends_with("v tcp dport 22 accept\n  reject\n"), "{list}");
    }

    /// A line can also go into another chain, and into a set.
    #[test]
    fn what_a_table_has_besides_rules() {
        let of = |text: &str| nft::read(&format!("table inet mine {{ # handle 1\n{text}}}\n")).remove(0);
        let chain = |name: &str, rules: &str| format!("\tchain {name} {{ # handle 2\n{rules}\t}}\n");
        let set = |of: &str| format!("\tset blocked {{ # handle 3\n\t\ttype ipv4_addr\n\t\telements = {{ {of} }}\n\t}}\n\n");
        let drop = "\t\ttcp dport 5 drop # handle 9\n";
        let old = of(&(set("192.0.2.1") + &chain("one", drop) + &chain("two", "")));
        let new = of(&(set("192.0.2.2") + &chain("one", "") + &chain("two", drop) + &chain("three", "")));
        assert_eq!(
            differs(Some(&old), &new).join("\n"),
            "@ inet mine set blocked\n- elements = { 192.0.2.1 }\n+ elements = { 192.0.2.2 }\n@ inet mine one\n- tcp dport 5 drop\n\
             @ inet mine two\n+ tcp dport 5 drop\n@ inet mine three\n+ chain three"
        );
        assert!(differs(Some(&new), &old).ends_with(&["@ inet mine three".into(), "- chain three".into()]));
        assert_eq!((differs(None, &of("")), differs(Some(&of("")), &of(""))), (vec!["@ inet mine".into(), "+ table".into()], vec![]));
        assert_eq!(differs(Some(&of("")), &of("\tflags dormant\n")), ["@ inet mine", "+ flags dormant"]);
    }

    #[test]
    fn files_that_the_file_brings_in() {
        let b = bench(RULES);
        b.pc.put(FILE, "flush ruleset\n include \"/etc/nftables/main.nft\"\n");
        let add = format!("{PLACE}+ tcp dport 80 accept\n");
        assert_eq!(tries(&b, "rule allow in tcp:80 any any kept", "no").0, format!("{add}! includes\n"));
        assert_eq!(tries(&b, "rule allow in tcp:80 any any now", "no").0, add);
        b.pc.put(FILE, "flush ruleset\n#include \"/etc/nftables/main.nft\"\n");
        assert_eq!(tries(&b, "rule allow in tcp:80 any any kept", "no").0, add);
    }

    /// What rules put into a set is neither shown as a change nor written into the file, and what the file had in it stays.
    #[test]
    fn a_set_that_a_rule_fills() {
        let with = |who: &str| {
            let set = format!("\tset guess {{\n\t\ttype ipv4_addr\n\t\tflags dynamic\n\t\telements = {{ {who} }}\n\t}}\n\n");
            RULES.replace("\tchain input", &format!("{set}\tchain input"))
        };
        let b = bench(&with("203.0.113.9"));
        b.pc.put("/t/file", with("192.0.2.1"));
        assert!((b.helper().act("look-firewall"), b.said()).1.contains(&format!("@@ start {FILE} same ")));
        let (list, end, _, scripts) = tries(&b, "rule allow in tcp:80 any any kept", "stay");
        assert_eq!((list, end), (format!("{PLACE}+ tcp dport 80 accept\n"), Ok(())));
        assert!(b.pc.word(FILE).contains("{ 192.0.2.1 }") && !b.pc.word(FILE).contains("203.0.113.9"));
        assert_eq!(scripts.len(), 1);
        // and with the rules from before, the addresses at work come back
        let scripts = tries(&b, "rule allow in tcp:80 any any now", "no").3;
        assert!(scripts[1].contains("{ 203.0.113.9 }"), "{scripts:?}");
    }

    #[test]
    fn never_two_at_the_start() {
        let b = bench(DOCKER);
        b.program("ufw", "echo 'Status: inactive'");
        b.pc.put("/etc/ufw/ufw.conf", "ENABLED=yes\n");
        let (said, end, ..) = tries(&b, "nft on", "");
        assert!(end.is_err() && !said.contains("+ enabled"), "{said}");
        b.pc.put("/etc/ufw/ufw.conf", "ENABLED=no\n");
        assert_eq!(rival(&b.helper()), None);
        b.program("systemctl", "case \"$*\" in 'is-enabled --quiet firewalld.service') ;; *) exit 3 ;; esac");
        assert_eq!(rival(&b.helper()).as_deref(), Some("firewalld.service"));
    }

    #[test]
    fn saving_and_going_back() {
        let b = bench(RULES);
        b.pc.put("/t/file", RULES.replace("22", "23"));
        let (list, end, said, scripts) = tries(&b, "nft save", "");
        assert_eq!((list.as_str(), end, scripts.len()), ("@ inet filter input\n- tcp dport 23 accept\n+ tcp dport 22 accept\n", Ok(()), 0));
        assert!(said.ends_with(&format!("The rules are in {FILE}.\n")) && b.pc.word(FILE).contains("tcp dport 22"));
        let (list, end, said, scripts) = tries(&b, "nft back nftables.conf", "stay");
        assert_eq!((list.as_str(), end), ("@ inet filter input\n- tcp dport 22 accept\n+ tcp dport 23 accept\n", Ok(())));
        assert!(scripts[0].starts_with("table inet filter\ndelete table inet filter\ntable inet filter {") && scripts[0].contains("dport 23"));
        assert!(said.contains("nftables.conf.2") && b.pc.word(FILE).contains("# my own"), "{said}");
        assert!(tries(&b, "nft back x", "stay").1.is_err());
        // a link is somebody else's business
        std::fs::remove_file(b.pc.path(FILE)).unwrap();
        b.link(FILE, "/etc/other");
        b.pc.put("/etc/other", "x");
        assert_eq!(tries(&b, "nft save", "").1, Err(ended::FAILED));
        assert_eq!(b.pc.word("/etc/other"), "x");
        // a program has made one of this name since then
        b.pc.put("/t/live", RULES.replace("filter {", "vpn {"));
        b.pc.put("/t/file", RULES.replace("filter {", "vpn {"));
        b.program("systemctl", "case \"$*\" in show*) echo 'argv[]=/usr/sbin/nft -f /etc/other.conf ;' ;; is-*) exit 3 ;; esac");
        let (said, end, _, scripts) = tries(&b, "nft back nftables.conf", "stay");
        assert_eq!((said.as_str(), end, scripts.len()), ("Another program has a table of this name.\n", Err(ended::FAILED), 0));
    }

    #[test]
    fn on_and_off() {
        let b = bench(DOCKER);
        let (list, end, said, scripts) = tries(&b, "nft on", "stay");
        assert!(
            list.starts_with(&format!("{PLACE}+ type filter hook input priority filter; policy accept;\n+ ct state")) && scripts.len() == 1,
            "{list}"
        );
        assert_eq!(
            (end, said.as_str()),
            (Ok(()), "The new rules are at work.\nDID enable nftables.service\nThey are loaded at every start of the PC.\n")
        );
        assert!(b.pc.word(FILE).contains("# my own"));
        assert!(list.ends_with("@ nftables.service\n+ enabled\n"));
        // they are at work, and only have to be loaded at the next start
        b.pc.put("/t/live", RULES);
        let (list, end, said, scripts) = tries(&b, "nft on", "");
        assert_eq!((list.as_str(), end, scripts.len()), ("@ nftables.service\n+ enabled\n", Ok(()), 0));
        assert_eq!(said, "DID enable nftables.service\nThey are loaded at every start of the PC.\n");
        b.pc.put("/t/live", DOCKER);
        // without any rules yet: some that suit most PCs
        b.pc.put("/t/file", "");
        let (list, end, said, scripts) = tries(&b, "nft on", "no");
        assert!(list.contains("policy drop;") && list.contains("ct state { established, related } accept"), "{list}");
        assert_eq!((end, scripts.len()), (Err(ended::STOPPED), 2), "{said}");
        assert_eq!(scripts[1], "table inet filter\ndelete table inet filter\n");
        // the name is taken by a program
        b.pc.put("/t/live", RULES);
        assert_eq!(tries(&b, "nft on", "stay").1, Err(ended::FAILED));
        b.pc.put("/t/file", RULES);
        b.pc.put("/t/live", &(RULES.to_string() + DOCKER));
        let (list, end, said, scripts) = tries(&b, "off", "");
        assert_eq!((list.as_str(), end), ("@ inet filter\n- table\n@ nftables.service\n- enabled\n", Ok(())));
        assert_eq!(scripts, ["table inet filter\ndelete table inet filter\n"]);
        assert_eq!(said, format!("DID disable nftables.service\nThe rules are off. The file {FILE} stays as it is.\n"));
        assert_eq!(b.helper().act("firewall-on"), Err(ended::FAILED));
    }
}
