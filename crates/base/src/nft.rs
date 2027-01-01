// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The rules of nftables, as `nft -s -a list ruleset` shows them. Both sides read them in the same way, so that they mean the same rule.

use std::net::IpAddr;

/// What belongs to other programs with names that a person could take, too: iptables keeps its chains in there.
const OF_IPTABLES: [&str; 5] = ["filter", "nat", "mangle", "raw", "security"];
/// Tables of programs that make them anew by themselves. They also get into a start file when somebody saves all rules at work.
const OF_PROGRAMS: [&str; 14] = [
    "crowdsec",
    "crowdsec6",
    "docker-bridges",
    "f2b-table",
    "firewalld",
    "incus",
    "libvirt_network",
    "lxc",
    "lxd",
    "mullvad",
    "netavark",
    "opensnitch",
    "sshguard",
    "waydroid",
];
/// How the names of the sets begin that the app makes to count for each address by itself.
pub const COUNTS: &str = "crew-";
const BUILT_IN: [&str; 5] = ["INPUT", "FORWARD", "OUTPUT", "PREROUTING", "POSTROUTING"];

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Table {
    pub family: String,
    pub name: String,
    pub chains: Vec<Chain>,
    /// All of it, as nft writes it, without the numbers and without what is in `collected`.
    pub text: String,
    /// What rules put into sets while they are at work: the line with which the set begins, and the lines of what is in it.
    pub collected: Vec<(String, String)>,
    /// iptables or a program that is running has it in its hands.
    pub taken: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Chain {
    pub name: String,
    /// None: only other chains lead here.
    pub base: Option<Base>,
    pub rules: Vec<Rule>,
}

/// Where the kernel begins with a chain.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Base {
    /// "filter", "nat" or "route".
    pub kind: String,
    /// "input", "output", "forward" and others.
    pub hook: String,
    /// What no rule decides about is dropped.
    pub drops: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Rule {
    pub text: String,
    /// Its number. It stays the same as long as the table is there.
    pub handle: u64,
}

impl Table {
    pub fn is(&self, family: &str, name: &str) -> bool {
        self.family == family && self.name == name
    }

    /// Where it keeps out what it doesn't let in, if no program is known for it. So it is a firewall that somebody has set up here. iptables can have a
    /// rule in the same table.
    pub fn firewall(&self) -> Option<&Chain> {
        let of_program =
            OF_PROGRAMS.contains(&self.name.as_str()) || self.text.lines().any(|line| line.starts_with("\tflags") && line.contains("owner"));
        let of_addresses = ["ip", "ip6", "inet"].contains(&self.family.as_str());
        self.filters("input").filter(|_| of_addresses && !of_program).find(|chain| shuts(self, chain))
    }

    /// Chains that decide what may pass there.
    pub fn filters<'a>(&'a self, hook: &'a str) -> impl Iterator<Item = &'a Chain> {
        self.chains.iter().filter(move |c| c.base.as_ref().is_some_and(|b| b.kind == "filter" && b.hook == hook))
    }

    /// All of it for nft, with this in the sets that rules put something into.
    pub fn with(&self, collected: &[(String, String)]) -> String {
        const HOLDS: &str = "\n\t\telements = {";
        let mut text = String::new();
        let mut set = None;
        for line in self.text.lines() {
            if line == "\t}"
                && let Some((from, lines)) = set.take()
                && !text[from..].contains(HOLDS)
            {
                text += lines;
                text.push('\n');
            }
            set = collected.iter().find(|(head, _)| head == line).map(|(_, lines)| (text.len(), lines.as_str())).or(set);
            text += line;
            text.push('\n');
        }
        text
    }
}

/// The line without its number, and the number.
fn numbered(line: &str) -> (&str, Option<u64>) {
    let number = |number: &str| (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())).then(|| number.parse().ok())?;
    match line.rsplit_once(" # handle ").and_then(|(text, n)| Some((text, number(n)?))) {
        Some((text, handle)) => (text, Some(handle)),
        None => (line, None),
    }
}

/// "type filter hook input priority filter; policy drop;"
fn base(line: &str) -> Option<Base> {
    let mut words = line.strip_prefix("type ")?.split_whitespace();
    let kind = words.next()?.to_string();
    let hook = words.skip_while(|w| *w != "hook").nth(1)?.trim_end_matches(';').to_string();
    Some(Base { kind, hook, drops: line.contains("policy drop") })
}

/// The address and how many of its bits count, "192.168.1.0/24".
fn network(text: &str) -> Option<(IpAddr, u32)> {
    let (address, bits) = text.split_once('/').map_or((text, None), |(address, bits)| (address, Some(bits)));
    let address: IpAddr = address.parse().ok()?;
    let most = if address.is_ipv4() { 32 } else { 128 };
    Some((address, bits.map_or(Some(most), |bits| bits.parse().ok().filter(|bits| *bits <= most))?))
}

/// Is there an address that is in both networks?
pub fn meet(one: &str, other: &str) -> bool {
    let number = |address| match address {
        IpAddr::V4(address) => (u128::from(u32::from(address)) << 96, 4),
        IpAddr::V6(address) => (u128::from(address), 6),
    };
    let (Some((a, x)), Some((b, y))) = (network(one), network(other)) else { return false };
    let ((a, kind), (b, other)) = (number(a), number(b));
    let rest = 128 - x.min(y);
    kind == other && (rest == 128 || a >> rest == b >> rest)
}

/// Is every address of this network in the other one, too?
pub fn within(one: &str, other: &str) -> bool {
    let (Some((_, narrow)), Some((_, wide))) = (network(one), network(other)) else { return false };
    narrow >= wide && meet(one, other)
}

/// All tables with their chains and rules.
pub fn read(text: &str) -> Vec<Table> {
    let mut tables: Vec<Table> = vec![];
    // where the lines are that come now: in a table, and there in a chain
    let (mut inside, mut in_chain, mut warned) = (false, false, false);
    // in a set that rules put addresses into, and there in those addresses: they are no part of the rules. The app's own ones only count for a while.
    let (mut set, mut counts, mut counted) = (String::new(), false, false);
    for line in text.lines() {
        let (bare, handle) = numbered(line);
        if !inside {
            warned |= line.starts_with("# Warning:") && line.contains("do not touch");
            let Some(rest) = bare.strip_prefix("table ").and_then(|rest| rest.split_once('{')).map(|(names, _)| names.trim()) else { continue };
            let (family, name) = rest.split_once(' ').unwrap_or(("ip", rest));
            let taken = std::mem::take(&mut warned) || OF_PROGRAMS.contains(&name);
            tables.push(Table { family: family.into(), name: name.into(), text: format!("table {family} {name} {{"), taken, ..Table::default() });
            (inside, in_chain) = (true, false);
            continue;
        }
        let Some(table) = tables.last_mut() else { continue };
        let ours = |set: &str| set.starts_with(&format!("\tset {COUNTS}"));
        if !in_chain && (bare.starts_with("\tset ") || bare.starts_with("\tmap ")) {
            set = bare.into();
            counts = ours(&set);
        }
        counts |= !in_chain && bare.starts_with("\t\tflags ") && bare.contains("dynamic");
        counts &= bare != "\t}";
        counted |= counts && bare.starts_with("\t\telements = {");
        if counted {
            counted = !bare.ends_with('}');
            match table.collected.last_mut().filter(|(head, _)| *head == set) {
                _ if ours(&set) => {}
                Some((_, lines)) => *lines += &format!("\n{bare}"),
                None => table.collected.push((set.clone(), bare.into())),
            }
            continue;
        }
        table.text += "\n";
        table.text += bare;
        match bare {
            "}" => inside = false,
            "\t}" => in_chain = false,
            _ if !in_chain => {
                if let Some(name) = bare.strip_prefix("\tchain ").and_then(|rest| rest.strip_suffix('{')) {
                    in_chain = true;
                    let name = name.trim();
                    let of_iptables = ["ip", "ip6"].contains(&table.family.as_str()) && OF_IPTABLES.contains(&table.name.as_str());
                    table.taken |= of_iptables && BUILT_IN.contains(&name);
                    table.chains.push(Chain { name: name.into(), ..Chain::default() });
                }
                table.taken |= bare.trim_start().strip_prefix("flags ").is_some_and(|flags| bare.starts_with("\tflags") && flags.contains("owner"));
            }
            _ => {
                let Some(chain) = table.chains.last_mut() else { continue };
                let words = bare.trim();
                match handle {
                    Some(handle) => {
                        table.taken |= words.contains("xt match ") || words.contains("xt target ");
                        chain.rules.push(Rule { text: words.into(), handle });
                    }
                    None => chain.base = chain.base.take().or_else(|| base(words)),
                }
            }
        }
    }
    tables
}

/// The words of a rule without what stands in quotes. "established,new" is two of them.
fn words(text: &str) -> Vec<&str> {
    let mut found = vec![];
    for (n, part) in text.split('"').enumerate() {
        if n % 2 == 0 {
            found.extend(part.split(|c: char| c.is_whitespace() || c == ',').filter(|word| !word.is_empty()));
        } else {
            found.push("\"\"");
        }
    }
    found
}

/// What lets in the answers to the PC's own questions, and what it says to itself.
fn is_basic(text: &str) -> bool {
    let lo = ["iif \"lo\"", "iifname \"lo\""].iter().any(|lo| text.contains(lo)) && words(text).contains(&"accept");
    let begins = ["new", "untracked", "!="]; // that would be about new connections, too
    lo || (text.starts_with("ct state") && !words(text).iter().any(|word| begins.contains(word)))
}

/// About new connections: they are named, or a "!=" is about all others.
fn is_about_new(words: &[&str]) -> bool {
    let not = words.windows(2).any(|w| w == ["state", "!="]);
    words.contains(&"new") != not
}

/// Something can end here that would be let in further down. Not what is about broken connections or about an address. who: but if that is one of
/// these.
fn may_stop(text: &str, who: Option<&str>) -> bool {
    let words = words(text);
    let has = |word: &str| words.contains(&word);
    let narrow = is_about_others(&words, who) || (has("ct") && has("state") && !is_about_new(&words)) || text.contains("limit rate over");
    ["drop", "reject", "goto", "queue"].into_iter().any(has) && !has("vmap") && !narrow
}

/// Only about some addresses, and not about these. With a "!=" it is about all but a few.
fn is_about_others(words: &[&str], who: Option<&str>) -> bool {
    let named = words.windows(2).any(|w| ["saddr", "daddr"].contains(&w[0]) && w[1] != "!=");
    named && !who.is_some_and(|who| words.iter().any(|word| meet(word, who)))
}

/// The same for a rule that leads to another chain, where something can end.
fn may_end(table: &Table, text: &str, who: Option<&str>, deep: usize) -> bool {
    let words = words(text);
    let to = words.windows(2).find(|w| w[0] == "jump").map(|w| w[1]);
    let state = words.contains(&"ct") && words.contains(&"state");
    let narrow = is_about_others(&words, who) || state && !is_about_new(&words);
    let ends = |name: &str| table.chains.iter().any(|c| c.name == name && c.rules.iter().any(|r| may_end(table, &r.text, who, deep + 1)));
    may_stop(text, who) || !narrow && deep < 8 && to.is_some_and(ends)
}

/// The rule in front of which something has to stand to be let in. None: at the end. who: the only addresses that it is about.
pub fn before_the_end(table: &Table, chain: &Chain, who: Option<&str>) -> Option<u64> {
    chain.rules.iter().find(|r| may_end(table, &r.text, who, 0)).map(|r| r.handle)
}

/// Is this rule in the chain, at a place where it counts? lets: it is one that lets something in. who: the only addresses that it is about.
pub fn has(table: &Table, chain: &Chain, text: &str, lets: bool, who: Option<&str>) -> bool {
    let blocks = |text: &str| !words(text).iter().any(|word| ["accept", "jump", "goto", "queue", "vmap"].contains(word));
    let passes = |r: &Rule| if lets { !may_end(table, &r.text, who, 0) } else { is_basic(&r.text) || blocks(&r.text) };
    chain.rules.iter().position(|r| r.text == text).is_some_and(|at| chain.rules[..at].iter().all(passes))
}

/// Does this rule only count how often somebody tries what the other one lets in?
pub fn is_limit_for(rule: &str, text: &str) -> bool {
    let port = ["tcp dport ", "udp dport "].iter().find_map(|first| text.find(first)).map_or("", |at| &text[at..]);
    let about = port.strip_suffix("accept").unwrap_or(port);
    rule.contains("limit rate over") && rule.contains(about) && ["drop", "reject"].iter().any(|end| words(rule).contains(end))
}

/// The rule in front of which something has to stand to be blocked, whatever else is let in. None: at the end.
pub fn after_the_basics(chain: &Chain) -> Option<u64> {
    chain.rules.iter().find(|r| !is_basic(&r.text)).map(|r| r.handle)
}

/// What is left of a rule without what only counts it and writes it down.
fn decides<'a, 'b>(words: &'a [&'b str]) -> &'a [&'b str] {
    let mut left = words;
    loop {
        left = match left {
            ["log", "prefix" | "level", _, rest @ ..] | ["log", rest @ ..] => rest,
            ["counter", "packets", _, "bytes", _, rest @ ..] | ["counter", rest @ ..] => rest,
            _ => return left,
        };
    }
}

/// Is there such a rule here or in a chain that this one leads to? Not in one to which only some of it comes.
fn is_let_in(table: &Table, chain: &Chain, fits: impl Fn(&str) -> bool) -> bool {
    let lets = |c: &Chain| c.rules.iter().any(|r| words(&r.text).contains(&"accept") && fits(&r.text));
    let leads = |to: &Chain| chain.rules.iter().any(|r| matches!(decides(&words(&r.text)), ["jump" | "goto", name, ..] if *name == to.name));
    lets(chain) || table.chains.iter().any(|to| leads(to) && lets(to))
}

/// Is all kept out that no rule lets in? By the policy, or by a rule that is about everything.
pub fn shuts(table: &Table, chain: &Chain) -> bool {
    fn ends(table: &Table, chain: &Chain, deep: usize) -> bool {
        chain.rules.iter().any(|r| match decides(&words(&r.text)) {
            ["drop" | "reject", ..] => true,
            ["jump" | "goto", to, ..] => deep < 8 && table.chains.iter().any(|c| c.name == *to && ends(table, c, deep + 1)),
            _ => false,
        })
    }
    chain.base.as_ref().is_some_and(|b| b.drops) || ends(table, chain, 0)
}

/// How many of its rules let something in, themselves or in a chain that they lead to. What is let in everywhere doesn't count, such as answers.
pub fn lets_in(table: &Table, chain: &Chain) -> usize {
    fn lets(table: &Table, rule: &Rule, deep: usize) -> bool {
        let words = words(&rule.text);
        let to = words.windows(2).filter(|w| ["jump", "goto"].contains(&w[0])).map(|w| w[1]);
        let leads = |to: &str| table.chains.iter().any(|c| c.name == to && c.rules.iter().any(|r| lets(table, r, deep + 1)));
        !is_basic(&rule.text) && (words.contains(&"accept") || deep < 8 && to.into_iter().any(leads))
    }
    chain.rules.iter().filter(|r| lets(table, r, 0)).count()
}

/// Are the answers to the PC's own questions let in, here or in a chain that this one leads to? A rule for one port doesn't do that.
pub fn lets_answers_in(table: &Table, chain: &Chain) -> bool {
    const MAY: [&str; 16] = [
        "ct",
        "state",
        "established",
        "related",
        "new",
        "untracked",
        "invalid",
        "vmap",
        "{",
        "}",
        ":",
        "accept",
        "drop",
        "counter",
        "comment",
        "\"\"",
    ];
    let bare = |word: &&str| MAY.contains(word) || ["packets", "bytes"].contains(word) || word.bytes().all(|b| b.is_ascii_digit());
    is_let_in(table, chain, |text| text.starts_with("ct state ") && text.contains("established") && words(text).iter().all(bare))
}

/// Do the messages come through with which computers and the router find each other over IPv6? A rule can also let in nothing but ping.
fn lets_neighbours_in(table: &Table, chain: &Chain, out: bool) -> bool {
    let all = ["nd-neighbor-solicit", "nd-neighbor-advert", "nd-router-advert"];
    let about = |text: &str| ["ipv6-icmp", "icmpv6 "].iter().any(|name| text.contains(name)) && !["saddr", "daddr"].iter().any(|w| text.contains(w));
    let named = |text: &str| text.contains("icmpv6 type") || text.contains("icmpv6 code");
    all[..if out { 2 } else { 3 }].iter().all(|kind| is_let_in(table, chain, |text| about(text) && (!named(text) || words(text).contains(kind))))
}

/// What has to be let through where all else is dropped, and isn't yet: answers, what the PC says to itself, and for IPv6 the messages with which
/// computers find each other. Without them nothing works any more, and with the last ones missing only after a while.
pub fn basics(table: &Table, chain: &Chain, out: bool) -> Vec<&'static str> {
    let cards = if out { ["oif \"lo\"", "oifname \"lo\""] } else { ["iif \"lo\"", "iifname \"lo\""] };
    let mut found = vec![];
    if !lets_answers_in(table, chain) {
        found.push("ct state established,related accept");
    }
    // all of it, and not one port
    let itself = |text: &str| cards.iter().any(|card| text.strip_prefix(card).is_some_and(|rest| decides(&words(rest)).starts_with(&["accept"])));
    if !is_let_in(table, chain, itself) {
        found.push(if out { "oif \"lo\" accept" } else { "iif \"lo\" accept" });
    }
    if table.family != "ip" && !lets_neighbours_in(table, chain, out) {
        found.push("meta l4proto ipv6-icmp accept");
    }
    // the question for an address goes to all, so what comes back doesn't count as an answer
    let gives_addresses = |text: &str| words(text).contains(&"546") || words(text).contains(&"dhcpv6-client");
    if table.family != "ip" && !out && !is_let_in(table, chain, gives_addresses) {
        found.push("ip6 saddr fe80::/10 udp dport 546 accept");
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A table with these rules in the chain for what comes in, which lets all else through.
    fn with(rules: &[&str]) -> Table {
        let rules: String = rules.iter().enumerate().map(|(n, rule)| format!("\t\t{rule} # handle {}\n", n + 10)).collect();
        let head = "table inet filter { # handle 1\n\tchain input { # handle 1\n\t\ttype filter hook input priority filter; policy accept;\n";
        read(&format!("{head}{rules}\t}}\n}}\n")).remove(0)
    }

    #[test]
    fn a_chain_for_some_of_it_is_none_for_all() {
        let text = |to: &str| {
            format!(
                "table ip mine {{ # handle 1\n\tchain input {{ # handle 1\n\t\ttype filter hook input priority filter; policy accept;\n\t\t{to} # handle 4\n\t}}\n\n\
                 \tchain more {{ # handle 2\n\t\tct state established,related accept # handle 5\n\t\tiif \"lo\" accept # handle 6\n\t}}\n}}\n"
            )
        };
        let needs = |to: &str| {
            let table = read(&text(to)).remove(0);
            basics(&table, &table.chains[0], false)
        };
        for to in ["jump more", "counter packets 4 bytes 7 jump more", "log prefix \"in \" goto more", "log level info counter jump more"] {
            assert!(needs(to).is_empty(), "{to}");
        }
        for to in ["tcp dport 22 jump more", "iifname \"eth0\" goto more", "ip saddr 192.0.2.0/24 counter packets 1 bytes 1 jump more"] {
            assert_eq!(needs(to), ["ct state established,related accept", "iif \"lo\" accept"], "{to}");
        }
    }

    #[test]
    fn a_narrow_rule_is_no_rule_for_all() {
        let answers = "ct state established,related accept";
        let (lo, find) = ("iif \"lo\" accept", "meta l4proto ipv6-icmp accept");
        let address = "ip6 saddr fe80::/10 udp dport 546 accept";
        let needs = |rules: &[&str]| {
            let table = with(rules);
            let mut all = basics(&table, &table.chains[0], false);
            assert_eq!(all.pop(), Some(address));
            all
        };
        let table = with(&[address]);
        assert_eq!(basics(&table, &table.chains[0], false), [answers, lo, find]);
        assert_eq!(needs(&["tcp dport 22 ct state new,established accept", "ct state established tcp sport 443 accept"]), [answers, lo, find]);
        assert_eq!(needs(&["ct state { established, related } counter packets 5 bytes 9 accept comment \"x y\"", lo]), [find]);
        assert_eq!(needs(&["ct state vmap { established : accept, related : accept, invalid : drop }", lo]), [find]);
        for (rule, enough) in [
            ("icmpv6 type echo-request accept", false),
            ("icmpv6 type { nd-neighbor-solicit, nd-neighbor-advert } accept", false),
            ("icmpv6 type { nd-neighbor-solicit, nd-router-advert, nd-neighbor-advert } accept", true),
            ("ip6 nexthdr ipv6-icmp accept", true),
            ("meta l4proto { icmp, ipv6-icmp } accept", true),
            ("ip6 saddr fe80::/10 ip6 nexthdr ipv6-icmp accept", false),
        ] {
            assert_eq!(needs(&[answers, lo, rule]).is_empty(), enough, "{rule}");
        }
        // what the PC says to itself over one port only, and a chain to which only some of it comes
        assert_eq!(needs(&[answers, find, "iif \"lo\" tcp dport 631 accept"]), [lo]);
        assert!(needs(&[answers, find, "iifname \"lo\" counter packets 1 bytes 2 accept comment \"x\""]).is_empty());
        let three = ["icmpv6 type nd-neighbor-solicit accept", "icmpv6 type nd-neighbor-advert accept", "icmpv6 type nd-router-advert accept"];
        assert!(needs(&[&[answers, lo], &three[..]].concat()).is_empty());
    }

    #[test]
    fn rules_about_all_but_a_few() {
        for (rule, stops) in [
            ("ip saddr != 192.168.1.0/24 drop", true),
            ("ip saddr 192.0.2.7 drop", false),
            ("ip saddr 192.0.2.7 tcp dport != 22 drop", false),
            ("ct state != { established, related } drop", true),
            ("ct state != new drop", false),
            ("ct state invalid drop", false),
            ("ct state new drop", true),
        ] {
            let table = with(&[rule]);
            assert_eq!(before_the_end(&table, &table.chains[0], None).is_some(), stops, "{rule}");
        }
    }

    #[test]
    fn a_firewall_that_somebody_has_set_up() {
        let text = |table: &str, chain: &str, policy: &str| {
            format!(
                "table {table} {{ # handle 1\n\tchain {chain} {{ # handle 1\n\t\ttype filter hook input priority filter; policy {policy};\n\t}}\n}}\n"
            )
        };
        for (table, chain, policy, is) in [
            ("inet mine", "input", "drop", true),
            ("inet mine", "input", "accept", false),
            ("ip filter", "input", "drop", true),
            ("ip filter", "INPUT", "drop", true),
            ("inet firewalld", "input", "drop", false),
            ("arp filter", "input", "drop", false),
        ] {
            assert_eq!(read(&text(table, chain, policy))[0].firewall().is_some(), is, "{table} {chain} {policy}");
        }
    }

    #[test]
    fn a_network_in_another_one() {
        for (one, other, is) in [
            ("192.168.1.0/24", "192.168.0.0/16", true),
            ("192.168.1.7", "192.168.1.0/24", true),
            ("192.168.0.0/16", "192.168.1.0/24", false),
            ("192.168.1.0/24", "192.168.1.0/24", true),
            ("10.0.0.0/8", "192.168.1.0/24", false),
            ("fe80::1", "192.168.1.0/24", false),
            ("192.168.1.7", "Anywhere", false),
        ] {
            assert_eq!(within(one, other), is, "{one} in {other}");
        }
    }

    #[test]
    fn what_shuts_a_chain() {
        for (rule, shut) in [
            ("drop", true),
            ("counter packets 1 bytes 2 drop comment \"the rest\"", true),
            ("log prefix \"x: \" drop", true),
            ("reject with icmpx port-unreachable", true),
            ("tcp dport 22 drop", false),
            ("ct state invalid drop", false),
            ("accept", false),
        ] {
            let table = with(&["tcp dport 80 accept", rule]);
            assert_eq!(shuts(&table, &table.chains[0]), shut, "{rule}");
        }
    }

    /// What a rule does to broken connections doesn't stop a new one.
    #[test]
    fn a_chain_for_broken_connections() {
        for (rule, stops) in [("ct state invalid jump bad", false), ("ct state != established jump bad", true), ("jump bad", true)] {
            let mut table = with(&[rule]);
            table.chains.push(Chain { name: "bad".into(), base: None, rules: vec![Rule { text: "drop".into(), handle: 40 }] });
            assert_eq!(before_the_end(&table, &table.chains[0], None).is_some(), stops, "{rule}");
        }
    }

    /// Addresses that a rule has put into a set aren't a change of the rules, and still they aren't lost.
    #[test]
    fn a_set_that_a_rule_fills() {
        let with = |elements: &str| {
            format!(
                "table inet filter {{ # handle 1\n\tset guess {{ # handle 2\n\t\ttype ipv4_addr\n\t\tflags dynamic,timeout\n\t\ttimeout 5m\n{elements}\t}}\n\n\
                 \tset mine {{ # handle 3\n\t\ttype ipv4_addr\n\t\telements = {{ 192.0.2.1 }}\n\t}}\n\n\
                 \tset crew-4-1 {{ # handle 4\n\t\ttype ipv4_addr\n\t\tflags dynamic,timeout\n\t\telements = {{ 192.0.2.9 }}\n\t}}\n}}\n"
            )
        };
        let two = "\t\telements = { 203.0.113.9 timeout 5m,\n\t\t\t     203.0.113.10 timeout 5m }\n";
        let (full, empty) = (&read(&with(two))[0], &read(&with(""))[0]);
        assert_eq!(full.text, empty.text);
        assert!(full.text.contains("{ 192.0.2.1 }") && !full.text.contains("203.0.113") && !full.text.contains("192.0.2.9"));
        assert_eq!(full.collected, [("\tset guess {".to_string(), two.trim_end().to_string())]);
        assert_eq!(
            empty.with(&full.collected),
            with(two).replace("\t\telements = { 192.0.2.9 }\n", "").lines().map(|l| numbered(l).0.to_string() + "\n").collect::<String>()
        );
        assert_eq!(empty.with(&[]), empty.text.clone() + "\n");
        // a set of this name that somebody fills by hand by now
        let by_hand = [("\tset mine {".to_string(), "\t\telements = { 192.0.2.2 }".to_string())];
        assert_eq!(empty.with(&by_hand), empty.text.clone() + "\n");
    }

    const RULES: &str = "table inet filter { # handle 1
\tset blocked { # handle 3
\t\ttype ipv4_addr
\t\telements = { 192.0.2.0/24,
\t\t\t     198.51.100.7 }
\t}

\tchain input { # handle 1
\t\ttype filter hook input priority filter; policy drop;
\t\tct state vmap { invalid : drop, established : accept, related : accept } comment \"a # handle 7 { x\" # handle 5
\t\tiif \"lo\" accept # handle 6
\t\tip saddr @blocked drop # handle 8
\t\ttcp dport { 22, 80 } counter accept # handle 12
\t\tct state new tcp dport 23 limit rate over 6/minute burst 6 packets drop # handle 13
\t\tjump more # handle 14
\t\tlog prefix \"drop\" limit rate 5/second burst 5 packets counter reject with icmpx admin-prohibited # handle 17
\t}

\tchain more { # handle 2
\t\ttcp dport 5 drop # handle 18
\t}
}
table ip nat { # handle 2
\tchain POSTROUTING { # handle 1
\t\ttype nat hook postrouting priority srcnat; policy accept;
\t}
}
# Warning: table ip6 filter is managed by iptables-nft, do not touch!
table ip6 filter { # handle 3
}
table inet mine { # progname x # handle 9
\tflags owner,persist
}
table inet last {
}
table ip docker-bridges { # handle 12
}
";

    #[test]
    fn tables_chains_and_rules() {
        let all = read(RULES);
        let names: Vec<_> = all.iter().map(|t| (t.family.as_str(), t.name.as_str(), t.taken)).collect();
        assert_eq!(
            names,
            [
                ("inet", "filter", false),
                ("ip", "nat", true),
                ("ip6", "filter", true),
                ("inet", "mine", true),
                ("inet", "last", false),
                ("ip", "docker-bridges", true)
            ]
        );
        let table = &all[0];
        assert!(
            table.text.starts_with("table inet filter {\n\tset blocked {\n\t\ttype ipv4_addr\n") && table.text.ends_with("\t}\n}"),
            "{}",
            table.text
        );
        assert!(!table.text.contains("# handle 5") && table.text.contains("a # handle 7 { x"));
        let input = &table.chains[0];
        assert_eq!(input.base, Some(Base { kind: "filter".into(), hook: "input".into(), drops: true }));
        assert_eq!(input.rules.iter().map(|r| r.handle).collect::<Vec<_>>(), [5, 6, 8, 12, 13, 14, 17]);
        assert_eq!(input.rules[1].text, "iif \"lo\" accept");
        assert!(table.chains[1].base.is_none() && table.filters("input").count() == 1 && all[1].filters("postrouting").count() == 0);
        assert!(read("").is_empty() && read("Error: x\n").is_empty());
    }

    #[test]
    fn where_a_new_rule_goes() {
        let table = &read(RULES)[0];
        // to let something in: in front of the refusal for all, and behind blocked addresses
        assert_eq!(before_the_end(table, &table.chains[0], None), Some(14)); // the chain that this one leads to refuses something
        // to block something: in front of what lets it in, and behind what the PC needs itself
        assert_eq!(after_the_basics(&table.chains[0]), Some(8));
        assert!(lets_answers_in(table, &table.chains[0]) && !lets_answers_in(table, &table.chains[1]));
        let chain = |rules: &[&str]| Chain {
            rules: rules.iter().zip(1..).map(|(text, handle)| Rule { text: text.to_string(), handle }).collect(),
            ..Chain::default()
        };
        let end = |rules: &[&str]| before_the_end(table, &chain(rules), None);
        // one address of a network that is blocked, and another one
        let block = ["ip saddr { 192.0.2.7, 192.0.2.8 } drop", "ip saddr 192.168.1.0/24 drop"];
        let end_for = |who| before_the_end(table, &chain(&block), Some(who));
        assert_eq!((end_for("192.168.1.20"), end_for("192.0.2.8"), end_for("10.0.0.0/8"), end(&block)), (Some(2), Some(1), None, None));
        assert_eq!((end(&[]), after_the_basics(&chain(&["iifname \"lo\" accept"]))), (None, None));
        assert_eq!(end(&["tcp dport 22 accept comment \"drop\"", "tcp dport 23 drop"]), Some(2));
        assert_eq!(end(&["ct state invalid drop", "meta l4proto @x accept", "goto rest"]), Some(3));
        assert_eq!((end(&["ct state { new, untracked } drop"]), end(&["ct state established,new drop"])), (Some(1), Some(1)));
        // a new connection comes in through these, so what blocks it has to stand before
        for rule in ["ct state established,new tcp dport 22 accept", "ct state { established, related, new } accept", "ct state != invalid accept"] {
            assert_eq!(after_the_basics(&chain(&["iif \"lo\" accept", rule, "tcp dport 80 accept"])), Some(2), "{rule}");
        }
        for rule in ["ct state established,related accept", "ct state { established, related } accept", "ct state invalid drop"] {
            assert_eq!(after_the_basics(&chain(&[rule, "tcp dport 80 accept"])), Some(2), "{rule}");
        }
        // the same rule once more, but where it does nothing
        let (block, all) = ("tcp dport 22 drop", "meta l4proto tcp accept");
        let has = |rules: &[&str], text: &str, lets| self::has(table, &chain(rules), text, lets, None);
        assert!(has(&["iif \"lo\" accept", "tcp dport 5 drop", block, all], block, false));
        assert!(!has(&[all, block], block, false) && !has(&[all], block, false));
        assert!(has(&[all, block], all, true) && !has(&["reject", all], all, true));
        // what is missing when all else is dropped
        let missing = |rules: &[&str]| basics(table, &chain(rules), false);
        let lease = "ip6 saddr fe80::/10 udp dport 546 accept";
        assert_eq!(missing(&[]), ["ct state established,related accept", "iif \"lo\" accept", "meta l4proto ipv6-icmp accept", lease]);
        let all =
            ["ct state { established, related } accept", "iif \"lo\" accept", "meta l4proto { icmp, ipv6-icmp } accept", "udp dport 546 accept"];
        assert!(missing(&all).is_empty() && missing(&all[..3]) == [lease]);
        assert_eq!(basics(&Table { family: "ip".into(), ..Table::default() }, &chain(&["ct state established accept"]), true), ["oif \"lo\" accept"]);
    }

    #[test]
    fn networks_that_meet() {
        assert!(meet("192.168.1.0/24", "192.168.1.20") && meet("192.168.1.20/32", "192.168.0.0/16") && meet("0.0.0.0/0", "10.1.2.3"));
        assert!(meet("fe80::/10", "fe80::1/64") && !meet("fe80::/10", "2001:db8::1") && !meet("::/0", "10.1.2.3"));
        assert!(!meet("192.168.1.0/24", "192.168.2.1") && !meet("accept", "192.168.2.1") && !meet("10.0.0.0/40", "10.0.0.1"));
    }

    /// Who is being counted changes all the time, and isn't what somebody wrote.
    #[test]
    fn addresses_that_are_counted() {
        let with = |elements: &str| {
            format!(
                "table inet filter {{\n\tset crew-1 {{\n\t\ttype ipv4_addr\n\t\tflags dynamic,timeout\n{elements}\t}}\n\n\tset mine {{\n\t\telements = {{ 192.0.2.1 }}\n\t}}\n}}\n"
            )
        };
        let some = with(
            "\t\telements = { 192.0.2.7 limit rate over 6/minute burst 6 packets,\n\t\t\t     192.0.2.8 limit rate over 6/minute burst 6 packets }\n",
        );
        assert_eq!(read(&some), read(&with("")));
        assert!(read(&some)[0].text.contains("elements = { 192.0.2.1 }"));
        assert_eq!(read(&with("\t\telements = { 192.0.2.7 limit rate over 6/minute burst 6 packets }\n")), read(&with("")));
    }
}
