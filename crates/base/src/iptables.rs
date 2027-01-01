// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The rules of iptables, as `iptables-save` and `ip6tables-save` show them. Both sides read them in the same way, so that they mean the same rule.

use std::borrow::Cow;

use crate::nft::meet;

/// The chains that a table begins with. The kernel leads everything to them.
const TABLES: [(&str, &[&str]); 5] = [
    ("filter", &["INPUT", "FORWARD", "OUTPUT"]),
    ("nat", &["PREROUTING", "INPUT", "OUTPUT", "POSTROUTING"]),
    ("mangle", &["PREROUTING", "INPUT", "FORWARD", "OUTPUT", "POSTROUTING"]),
    ("raw", &["PREROUTING", "OUTPUT"]),
    ("security", &["INPUT", "FORWARD", "OUTPUT"]),
];
/// How chains of programs begin that make their rules anew by themselves.
const OF_PROGRAMS: [&str; 33] = [
    "CILIUM_",
    "CNI-",
    "CROWDSEC",
    "DOCKER",
    "FLANNEL-",
    "INCUS",
    "KUBE-",
    "LIBVIRT_",
    "LXD",
    "MINIUPNPD",
    "NETAVARK",
    "NETBIRD-",
    "NM-",
    "OLD_CILIUM_",
    "PODMAN",
    "PORTMASTER",
    "PSAD_",
    "WEAVE",
    "cali-",
    "crowdsec",
    "evpn.",
    "f2b-",
    "fail2ban-",
    "nixos-",
    "nm-sh-",
    "opensnitch-",
    "piavpn.",
    "sshguard",
    "sshuttle-",
    "ts-",
    "ufw-",
    "ufw6-",
    "windscribe",
];
/// Docker makes this chain for the rules of the user, and leaves alone what is in it.
pub const FOR_DOCKER: &str = "DOCKER-USER";
/// How the notes begin that programs write to their rules.
const NOTES: [&str; 9] = ["generated for ", "wg-quick(8)", "nordvpn", "cali:", "cilium", "kubernetes ", "CNI ", "netavark", "nm-shared-"];
/// How the names of their sets of addresses begin.
const SETS: [&str; 7] = ["f2b-", "crowdsec-", "crowdsec6-", "KUBE-", "cali40", "cali60", "docker-ext-bridges-"];
/// The networks that LXC, Waydroid and libvirt give to what is inside, unless somebody has set another one.
const INSIDE: [&str; 3] = ["10.0.3.0/24", "192.168.240.0/24", "192.168.122.0/24"];
/// The rules of a program's chain that are shown. fail2ban can have thousands in one, and nobody changes them here.
pub const SHOWN: usize = 200;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Table {
    pub name: String,
    pub chains: Vec<Chain>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Chain {
    pub name: String,
    /// What no rule decides about is dropped. None: only other chains lead here.
    pub drops: Option<bool>,
    pub rules: Vec<Rule>,
    /// A program that is running has it in its hands.
    pub taken: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Rule {
    /// Without "-A" and the chain.
    pub text: String,
    /// A program has made it.
    pub taken: bool,
}

impl Table {
    /// As it is when nobody has changed it.
    pub fn new(name: &str) -> Table {
        let chains = TABLES.iter().find(|(one, _)| *one == name).map_or(&[][..], |(_, chains)| chains);
        let chain = |name: &&str| Chain { name: name.to_string(), drops: Some(false), ..Chain::default() };
        Table { name: name.into(), chains: chains.iter().map(chain).collect() }
    }

    pub fn chain(&self, name: &str) -> Option<&Chain> {
        self.chains.iter().find(|c| c.name == name)
    }
}

/// Does a chain of this name belong to a program?
pub fn of_program(chain: &str) -> bool {
    chain != FOR_DOCKER && OF_PROGRAMS.iter().any(|first| chain.starts_with(first))
}

/// A bridge that a program makes for its containers or virtual machines.
fn is_inside(card: &str) -> bool {
    let docker = card.strip_prefix("br-").is_some_and(|rest| rest.len() == 12 && rest.bytes().all(|b| b.is_ascii_hexdigit()));
    docker || card == "docker_gwbridge" || numbered(card, &["docker", "podman", "cni-podman", "cni"]) || has_dhcp(card)
}

fn numbered(card: &str, all: &[&str]) -> bool {
    all.iter().any(|first| card.strip_prefix(first).is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())))
}

/// On such a bridge this PC itself hands out addresses and answers for names.
fn has_dhcp(card: &str) -> bool {
    numbered(card, &["virbr", "lxcbr", "lxdbr", "incusbr", "waydroid"])
}

fn named_cards<S: AsRef<str>>(words: &[S]) -> impl Iterator<Item = &str> {
    words.windows(2).filter(|w| ["-i", "-o"].contains(&w[0].as_ref())).map(|w| w[1].as_ref())
}

/// The bridges of Docker, which can have any name: for each of them it makes the rule "-o BRIDGE -j DOCKER". The user can have rules in Docker's
/// chains, too, so all others there say nothing about whose a network card is.
pub fn cards(tables: &[Table]) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    for rule in tables.iter().flat_map(|t| &t.chains).flat_map(|c| &c.rules) {
        if let ["-o", card, "-j", "DOCKER"] = rule.text.split(' ').collect::<Vec<_>>()[..] {
            found.push(card.into());
        }
    }
    found.sort_unstable();
    found.dedup();
    found
}

/// Says of each rule again whether a program has made it. cards: bridges that belong to one, whatever their names are.
pub fn sort(tables: &mut [Table], cards: &[String]) {
    for table in tables {
        for chain in &mut table.chains {
            chain.taken = of_program(&chain.name);
            for rule in &mut chain.rules {
                rule.taken = is_taken(&words(&rule.text), &table.name, &chain.name, cards);
            }
        }
    }
}

fn is_taken<S: AsRef<str>>(words: &[S], table: &str, chain: &str, cards: &[String]) -> bool {
    let to = target(words).unwrap_or_default();
    let noted = value(words, &["--comment"]).is_some_and(|note| NOTES.iter().any(|first| note.starts_with(first)));
    let set = value(words, &["--match-set"]).is_some_and(|set| SETS.iter().any(|first| set.starts_with(first)));
    // what comes in through such a bridge to this PC itself is up to the user, but for what a bridge needs
    let passes = table != "filter" || chain == "FORWARD";
    let port = value(words, &["--dport"]).is_some_and(|port| ["53", "67", "68", "547"].contains(&port));
    let inside = named_cards(words).any(|card| passes && (is_inside(card) || cards.iter().any(|c| c == card)) || port && has_dhcp(card));
    // what Docker and others pass on for a bridge names no port, and no address on the other side of it
    let own = table == "filter" && {
        let has = |option: &str| words.iter().any(|w| w.as_ref() == option);
        has("-p") || has("--comment") || has("-i") && has("-d") || has("-o") && !has("-i") && has("-s")
    };
    let inside = inside && (port || !own);
    let (from, goal) = (value(words, &["-s"]), value(words, &["-d"]));
    let not = |option: &str| words.windows(2).any(|w| w[0].as_ref() == "!" && w[1].as_ref() == option);
    // containers and virtual machines behind this PC: "-s NET ! -d NET", and one of Docker's that asks for itself. A VPN of the user looks the same,
    // but for its addresses
    let alone = |address: &str| address.ends_with("/32") || address.ends_with("/128");
    let known = |from: &str| if not("-d") { INSIDE.contains(&from) } else { alone(from) && value(words, &["--dport"]).is_some() };
    let behind = table == "nat" && chain == "POSTROUTING" && to == "MASQUERADE" && from == goal && from.is_some_and(known);
    // Docker's ports for this PC alone
    let local = value(words, &["--dport"]).is_some() && goal.is_some_and(|goal| goal.starts_with("127.") && alone(goal));
    let shut = table == "raw" && to == "DROP" && local && not("-i") && value(words, &["-i"]) == Some("lo");
    // OpenSnitch hears of the answers to questions for names, and of each new connection. fail2ban can also count without a chain of its own
    let heard = value(words, &["--sport"]) == Some("53") || table == "mangle" && value(words, &["--ctstate"]).is_some_and(|s| s.contains("NEW"));
    let asks = to == "NFQUEUE" && heard && !has_network(words);
    let counted = value(words, &["--name"]).is_some_and(|name| name.starts_with("f2b-"));
    let to_docker = to == FOR_DOCKER || chain == FOR_DOCKER && words.len() == 2 && to == "RETURN";
    of_program(chain) || of_program(to) || to_docker || noted || set || asks || counted || inside || behind || shut
}

fn has_network<S: AsRef<str>>(words: &[S]) -> bool {
    words.iter().any(|w| ["-s", "-d", "-i", "-o"].contains(&w.as_ref()))
}

/// The words of a rule, the way iptables takes them apart: what stands in quotes is one word, and only in there a "\" stands before a sign.
pub fn words(text: &str) -> Vec<String> {
    let (mut found, mut word, mut inside) = (vec![], String::new(), false);
    let mut quoted = false;
    let mut signs = text.chars();
    while let Some(c) = signs.next() {
        match c {
            '\\' if quoted => word.extend(signs.next()),
            '"' => (quoted, inside) = (!quoted, true),
            ' ' | '\t' | '\n' if !quoted => {
                if std::mem::take(&mut inside) {
                    found.push(std::mem::take(&mut word));
                }
            }
            _ => {
                inside = true;
                word.push(c);
            }
        }
    }
    if inside {
        found.push(word);
    }
    found
}

/// What stands behind one of these.
pub fn value<'a, S: AsRef<str>>(words: &'a [S], options: &[&str]) -> Option<&'a str> {
    words.windows(2).find(|w| options.contains(&w[0].as_ref())).map(|w| w[1].as_ref())
}

/// What happens to what fits: "ACCEPT", or a chain that it goes on to.
pub fn target<S: AsRef<str>>(words: &[S]) -> Option<&str> {
    value(words, &["-j", "-g"])
}

/// Could iptables read its own tables? Where nft has put a rule into one of them that iptables doesn't know, it only says so and leaves them out.
pub fn is_whole(text: &str) -> bool {
    !text.lines().any(|line| line.starts_with("# Table ") && line.contains("incompatible"))
}

/// All tables with their chains and rules. "filter" is always one of them.
pub fn read(text: &str) -> Vec<Table> {
    let mut tables: Vec<Table> = vec![];
    for line in text.lines() {
        let line = line.trim_end();
        if let Some(name) = line.strip_prefix('*') {
            tables.push(Table { name: name.trim().into(), chains: vec![] });
            continue;
        }
        let Some(table) = tables.last_mut() else { continue };
        if let Some(rest) = line.strip_prefix(':') {
            let (name, rest) = rest.split_once(' ').unwrap_or((rest, "-"));
            let drops = match rest.split(' ').next() {
                Some("ACCEPT") => Some(false),
                Some("DROP") => Some(true),
                _ => None,
            };
            table.chains.push(Chain { name: name.into(), drops, ..Chain::default() });
        }
        // with "-c" there are numbers in front
        let bare = if line.starts_with('[') { line.split_once("] ").map_or(line, |(_, rest)| rest) } else { line };
        if let Some((chain, text)) = bare.strip_prefix("-A ").map(|rest| rest.split_once(' ').unwrap_or((rest, ""))) {
            let rule = Rule { text: text.trim().into(), taken: false };
            table.chains.iter_mut().filter(|c| c.name == chain).for_each(|c| c.rules.push(rule.clone()));
        }
    }
    if tables.iter().all(|t| t.name != "filter") {
        tables.insert(0, Table::new("filter"));
    }
    for table in &mut tables {
        // some versions leave out the ones that nobody has used yet
        let missing = Table::new(&table.name).chains.into_iter().filter(|c| table.chain(&c.name).is_none()).collect::<Vec<_>>();
        table.chains.extend(missing);
    }
    let cards = cards(&tables);
    sort(&mut tables, &cards);
    tables
}

/// The table in the form that iptables-restore reads.
pub fn text(table: &Table) -> String {
    let policy = |c: &Chain| match c.drops {
        Some(true) => "DROP",
        Some(false) => "ACCEPT",
        None => "-",
    };
    let chains: String = table.chains.iter().map(|c| format!(":{} {} [0:0]\n", c.name, policy(c))).collect();
    let rules: String = table.chains.iter().flat_map(|c| c.rules.iter().map(|r| format!("{}\n", added(&c.name, &r.text)))).collect();
    format!("*{}\n{chains}{rules}COMMIT\n", table.name)
}

fn added(chain: &str, rule: &str) -> String {
    format!("-A {chain} {rule}").trim_end().to_string()
}

/// The states of a connection that this rule is about. None: all. true: all but these.
fn states<S: AsRef<str>>(words: &[S]) -> Option<(bool, Vec<&str>)> {
    let at = words.iter().position(|w| ["--ctstate", "--state"].contains(&w.as_ref()))?;
    let not = at > 0 && words[at - 1].as_ref() == "!";
    Some((not, words.get(at + 1)?.as_ref().split(',').collect()))
}

/// It isn't about connections that begin only now.
fn is_no_beginning<S: AsRef<str>>(words: &[S]) -> bool {
    states(words).is_some_and(|(not, states)| !not && states.iter().all(|s| !["NEW", "UNTRACKED"].contains(s)))
}

/// What lets in the answers to the PC's own questions, and what it says to itself.
fn is_basic<S: AsRef<str>>(words: &[S]) -> bool {
    let own = value(words, &["-i", "-o"]) == Some("lo") && target(words) == Some("ACCEPT") && words.iter().all(|w| w.as_ref() != "!");
    own || is_no_beginning(words) && target(words).is_some_and(|to| ["ACCEPT", "DROP"].contains(&to))
}

/// Only about some addresses, about broken connections, or about what comes too often.
fn is_narrow<S: AsRef<str>>(words: &[S]) -> bool {
    let some = ["-s", "-d", "--hashlimit-above", "--connlimit-above", "--rcheck", "--update", "--match-set"];
    // with a "!" it is about all others
    let named = words.iter().enumerate().any(|(n, w)| some.contains(&w.as_ref()) && (n == 0 || words[n - 1].as_ref() != "!"));
    named || is_no_beginning(words)
}

/// What a packet doesn't come back from, or only if a program says so.
const BLOCKS: [&str; 5] = ["DROP", "REJECT", "TARPIT", "QUEUE", "NFQUEUE"];

/// Something can end here that would be let in further down, or in a chain that this rule leads to. who: "-s" or "-d" and the only addresses that
/// this is about. None: all.
fn may_end(table: &Table, text: &str, who: Option<(&str, &str)>, deep: usize) -> bool {
    let words = words(text);
    let often = ["--hashlimit-above", "--connlimit-above", "--rcheck", "--update"];
    let about = || {
        let same = who.is_some_and(|(option, who)| value(&words, &[option]).is_some_and(|network| meet(network, who)));
        same && !is_no_beginning(&words) && !words.iter().any(|w| often.contains(&w.as_str()))
    };
    if is_narrow(&words) && !about() {
        return false;
    }
    let Some(to) = target(&words) else { return false };
    let ends = |chain: &Chain| chain.rules.iter().any(|r| may_end(table, &r.text, who, deep + 1));
    let leads_on = words.iter().any(|w| w == "-g");
    // back to where it came from: at the beginning that is what happens to all else
    let back = deep == 0 && to == "RETURN";
    leads_on || back || BLOCKS.contains(&to) || deep < 8 && table.chain(to).is_some_and(ends)
}

/// The place where something has to stand to be let in. who: as for `may_end`.
pub fn before_the_end(table: &Table, chain: &Chain, who: Option<(&str, &str)>) -> usize {
    chain.rules.iter().position(|r| may_end(table, &r.text, who, 0)).unwrap_or(chain.rules.len())
}

/// Does this rule only count how often somebody tries what the other one lets in?
pub fn is_limit_for(rule: &str, text: &str) -> bool {
    let port = text.find("-p ").map_or("", |at| &text[at..]);
    let about = port.strip_suffix("-j ACCEPT").unwrap_or(port);
    let words = words(rule);
    let counts = words.iter().any(|w| ["--hashlimit-above", "--connlimit-above", "--rcheck", "--update"].contains(&w.as_str()));
    counts && rule.contains(about) && target(&words).is_some_and(|to| BLOCKS.contains(&to))
}

fn without_remark(mut words: Vec<String>) -> Vec<String> {
    while let Some(at) = words.windows(3).position(|w| w[0] == "-m" && w[1] == "comment" && w[2] == "--comment") {
        words.drain(at..(at + 4).min(words.len()));
    }
    words
}

/// Is all kept out that no rule lets in? By the policy, or by a rule at the end that is about everything.
pub fn shuts(table: &Table) -> bool {
    fn ends(table: &Table, chain: &Chain, deep: usize) -> bool {
        chain.rules.iter().any(|r| {
            let words = without_remark(words(&r.text));
            let to = target(&words).unwrap_or_default();
            let all = is_for_all(&words) && !words.iter().any(|w| ["-m", "!", "-f"].contains(&w.as_str()));
            all && (["DROP", "REJECT"].contains(&to) || deep < 8 && table.chain(to).is_some_and(|to| ends(table, to, deep + 1)))
        })
    }
    table.chain("INPUT").is_some_and(|c| c.drops == Some(true) || ends(table, c, 0))
}

/// Can a rule or a policy in this table keep something out, or in? One that only lets something through makes no firewall, and what programs do
/// about a few addresses doesn't, either. of: only what comes to this chain first.
pub fn keeps_out(table: &Table, of: Option<&str>) -> bool {
    fn ends(table: &Table, chain: &Chain, deep: usize) -> bool {
        chain.rules.iter().filter(|r| !r.taken).any(|r| {
            let words = words(&r.text);
            let to = target(&words).unwrap_or_default();
            !is_no_beginning(&words) && (BLOCKS.contains(&to) || deep < 8 && table.chain(to).is_some_and(|to| ends(table, to, deep + 1)))
        })
    }
    let mut chains = table.chains.iter().filter(|c| c.drops.is_some() && of.is_none_or(|name| c.name == name));
    chains.any(|c| c.drops == Some(true) || ends(table, c, 0))
}

/// A program that only blocks can have a rule in front of all others, such as fail2ban.
fn only_blocks(table: &Table, rule: &Rule) -> bool {
    let to = |rule: &Rule| target(&words(&rule.text)).map(String::from);
    let blocks = |r: &Rule| to(r).is_some_and(|to| ["DROP", "REJECT", "RETURN"].contains(&to.as_str()));
    rule.taken && to(rule).and_then(|to| table.chain(&to)).is_some_and(|c| c.rules.iter().all(blocks))
}

/// The place where something has to stand to be blocked, whatever else is let in.
pub fn after_the_basics(table: &Table, chain: &Chain) -> usize {
    chain.rules.iter().position(|r| !is_basic(&words(&r.text)) && !only_blocks(table, r)).unwrap_or(chain.rules.len())
}

/// Is this rule in the chain, at a place where it counts? lets: it is one that lets something in. who: as for `may_end`.
pub fn has(table: &Table, chain: &Chain, text: &str, lets: bool, who: Option<(&str, &str)>) -> bool {
    let blocks = |words: &[String]| target(words).is_none_or(|to| ["DROP", "REJECT", "LOG", "NFLOG"].contains(&to));
    let passes = |r: &Rule| {
        let words = words(&r.text);
        if lets { !may_end(table, &r.text, who, 0) } else { is_basic(&words) || blocks(&words) || only_blocks(table, r) }
    };
    chain.rules.iter().position(|r| r.text == text).is_some_and(|at| chain.rules[..at].iter().all(passes))
}

/// Is there such a rule here or in a chain that this one leads to?
fn is_let_in(table: &Table, chain: &Chain, fits: impl Fn(&[String]) -> bool) -> bool {
    let goes = |c: &Chain, to: &str, fits: &dyn Fn(&[String]) -> bool| {
        c.rules.iter().any(|r| {
            let words = without_remark(words(&r.text));
            target(&words) == Some(to) && !asks_more(&words) && fits(&words)
        })
    };
    // a rule that only sends some of it there lets nothing else in, whatever that chain does
    let all = |words: &[String]| fits(words) || is_for_all(words) && states(words).is_none();
    goes(chain, "ACCEPT", &fits) || table.chains.iter().any(|to| goes(chain, &to.name, &all) && goes(to, "ACCEPT", &fits))
}

/// Does it ask for something that the app doesn't read, such as the program that a packet comes from, or a list of addresses?
fn asks_more(words: &[String]) -> bool {
    let known = ["conntrack", "state", "tcp", "udp", "icmp", "icmp6", "multiport"];
    let asks = words.windows(2).any(|w| w[0] == "-m" && !known.contains(&w[1].as_str()));
    asks || words.iter().any(|w| w.starts_with("--ct") && !w.starts_with("--ctstate"))
}

/// With a port or an address it is only for some.
fn is_for_all(words: &[String]) -> bool {
    !words.iter().any(|w| ["-p", "-s", "-d", "-i", "-o"].contains(&w.as_str()))
}

/// Are the answers to the PC's own questions let in, here or in a chain that this one leads to?
pub fn lets_answers_in(table: &Table, chain: &Chain) -> bool {
    let answers = |words: &[String]| states(words).is_none_or(|(not, states)| states.contains(&"ESTABLISHED") != not);
    is_let_in(table, chain, |words| is_for_all(words) && answers(words))
}

/// What has to be let through where all else is dropped, and isn't yet: answers, what the PC says to itself, and for IPv6 the messages with which
/// computers find each other. Without them nothing works any more, and with the last ones missing only after a while.
pub fn basics(table: &Table, chain: &Chain, six: bool) -> Vec<&'static str> {
    let card = if chain.name == "OUTPUT" { "-o" } else { "-i" };
    let all = |words: &[String]| is_for_all(words) && states(words).is_none();
    let to_itself = |words: &[String]| value(words, &[card]) == Some("lo") && !words.iter().any(|w| ["!", "-p", "-s", "-d"].contains(&w.as_str()));
    // with these, computers and the router find each other. A rule can also let in nothing but ping
    let kinds = [["135", "neighbour-solicitation", "neighbor-solicitation"], ["136", "neighbour-advertisement", "neighbor-advertisement"]];
    let router = [["134", "router-advertisement", "router-advertisement"]];
    let finds = |words: &[String], kind: &[&str]| {
        let named = value(words, &["--icmpv6-type"]).is_none_or(|word| kind.contains(&word));
        value(words, &["-p"]) == Some("ipv6-icmp") && named && !words.iter().any(|w| ["!", "-s", "-d"].contains(&w.as_str()))
    };
    let mut kinds = kinds.iter().chain(if card == "-i" { &router[..] } else { &[] });
    let mut found = vec![];
    if !lets_answers_in(table, chain) {
        found.push("-m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT");
    }
    if !is_let_in(table, chain, |words| all(words) || to_itself(words)) {
        found.push(if card == "-o" { "-o lo -j ACCEPT" } else { "-i lo -j ACCEPT" });
    }
    if six && !kinds.all(|kind| is_let_in(table, chain, |words| all(words) || finds(words, kind))) {
        found.push("-p ipv6-icmp -j ACCEPT");
    }
    // the question for an address goes to all, so what comes back doesn't count as an answer
    let has_it = |ports: &str| {
        let ends = |one: &str| one.split_once(':').map_or((one.parse(), one.parse()), |(first, last)| (first.parse::<u16>(), last.parse::<u16>()));
        ports.split(',').any(|one| matches!(ends(one), (Ok(first), Ok(last)) if (first..=last).contains(&546)))
    };
    if six && card == "-i" && !is_let_in(table, chain, |words| all(words) || value(words, &["--dport", "--dports"]).is_some_and(has_it)) {
        found.push("-s fe80::/10 -p udp -m udp --dport 546 -j ACCEPT");
    }
    found
}

/// The messages of the network that there are in both, by their numbers and names. The others have a number that means something else there.
const MESSAGES: [(&str, &str); 14] = [
    ("0", "129"),
    ("3", "1"),
    ("3/4", "2"),
    ("5", "137"),
    ("8", "128"),
    ("11", "3"),
    ("12", "4"),
    ("destination-unreachable", "destination-unreachable"),
    ("echo-reply", "echo-reply"),
    ("echo-request", "echo-request"),
    ("fragmentation-needed", "packet-too-big"),
    ("parameter-problem", "parameter-problem"),
    ("redirect", "redirect"),
    ("time-exceeded", "time-exceeded"),
];

fn message(four: &str) -> Option<&'static str> {
    MESSAGES.iter().find(|(one, _)| *one == four).map(|(_, six)| *six)
}

/// "--protocol=tcp" is the same as "--protocol tcp".
pub fn apart(words: &[String]) -> Vec<&str> {
    const NAMES: [&str; 13] = [
        "--protocol",
        "--proto",
        "--match",
        "--icmp-type",
        "--icmpv6-type",
        "--reject-with",
        "--source",
        "--src",
        "--destination",
        "--dst",
        "--to-destination",
        "--to-source",
        "--match-set",
    ];
    // behind these comes any text
    const TEXTS: [&str; 4] = ["--comment", "--string", "--log-prefix", "--nflog-prefix"];
    let mut found: Vec<&str> = vec![];
    for word in words {
        let named = word.split_once('=').filter(|(name, _)| NAMES.contains(name));
        match named.filter(|_| !found.last().is_some_and(|last| TEXTS.contains(last))) {
            Some((name, value)) => found.extend([name, value]),
            None => found.push(word),
        }
    }
    found
}

/// A message of the network that IPv6 doesn't have.
pub fn is_only_for_four(words: &[String]) -> bool {
    apart(words).windows(2).any(|w| w[0] == "--icmp-type" && message(w[1]).is_none())
}

/// The rule in the words of ip6tables, where it has others for the same thing. both: it is one for IPv4, too, so a mask for each single address is
/// the one for that.
pub fn for_six(words: &[String], both: bool) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    for word in apart(words) {
        let before = found.last().map(String::as_str);
        let new: Cow<str> = match (before, word) {
            (Some("-p" | "--protocol" | "--proto"), "icmp" | "1") => "ipv6-icmp".into(),
            (Some("-m" | "--match"), "icmp") => "icmp6".into(),
            (Some("--icmp-type"), kind) if message(kind).is_some() => {
                found.pop();
                found.push("--icmpv6-type".into());
                message(kind).unwrap_or_default().into()
            }
            (Some("--reject-with"), "icmp-port-unreachable") => "icmp6-port-unreachable".into(),
            (Some("--reject-with"), "icmp-host-unreachable") => "icmp6-addr-unreachable".into(),
            (Some("--reject-with"), "icmp-net-unreachable") => "icmp6-no-route".into(),
            (Some("--reject-with"), "icmp-net-prohibited" | "icmp-host-prohibited" | "icmp-admin-prohibited") => "icmp6-adm-prohibited".into(),
            // each address by itself
            (Some("--mask"), "255.255.255.255") if both => "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff".into(),
            (Some("--connlimit-mask"), "32") if both => "128".into(),
            (_, word) => word.into(),
        };
        found.push(new.into_owned());
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULES: &str = "# Generated by iptables-save v1.8.13 on Sat Dec 26 20:00:00 2026
*nat
:PREROUTING ACCEPT [0:0]
:POSTROUTING ACCEPT [5:300]
:DOCKER - [0:0]
-A POSTROUTING -s 172.17.0.0/16 ! -o docker0 -j MASQUERADE
-A POSTROUTING -o enp3s0 -j MASQUERADE
COMMIT
*filter
:INPUT DROP [0:0]
:FORWARD DROP [0:0]
:OUTPUT ACCEPT [7:700]
:DOCKER-USER - [0:0]
:LOGDROP - [0:0]
:f2b-sshd - [0:0]
-A INPUT -p tcp -m multiport --dports 22 -j f2b-sshd
-A INPUT -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT
-A INPUT -i lo -j ACCEPT
[4:240] -A INPUT -p tcp -m tcp --dport 22 -m comment --comment \"a \\\"b\\\" -j DROP\" -j ACCEPT
-A INPUT -i docker0 -p tcp -m tcp --dport 5432 -j ACCEPT
-A INPUT -j LOGDROP
-A FORWARD -j DOCKER-USER
-A FORWARD -i docker0 -o docker0 -j ACCEPT
-A FORWARD -i wg0 -j ACCEPT
-A LOGDROP -m limit --limit 5/min -j LOG --log-prefix \"no: \"
-A LOGDROP -j DROP
-A f2b-sshd -s 192.0.2.7/32 -j REJECT --reject-with icmp-port-unreachable
-A f2b-sshd -j RETURN
COMMIT
";

    fn table(rules: &[&str]) -> Table {
        let mut table = Table::new("filter");
        table.chains[0].rules = rules.iter().map(|text| Rule { text: text.to_string(), taken: false }).collect();
        sort(std::slice::from_mut(&mut table), &[]);
        table
    }

    #[test]
    fn tables_chains_and_rules() {
        let all = read(RULES);
        assert_eq!(all.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["nat", "filter"]);
        let filter = &all[1];
        let chains: Vec<_> = filter.chains.iter().map(|c| (c.name.as_str(), c.drops, c.rules.len(), c.taken)).collect();
        assert_eq!(
            chains,
            [
                ("INPUT", Some(true), 6, false),
                ("FORWARD", Some(true), 3, false),
                ("OUTPUT", Some(false), 0, false),
                ("DOCKER-USER", None, 0, false),
                ("LOGDROP", None, 2, false),
                ("f2b-sshd", None, 2, true)
            ]
        );
        let input = filter.chain("INPUT").unwrap();
        assert_eq!(input.rules[2].text, "-i lo -j ACCEPT");
        assert_eq!(input.rules[3].text, "-p tcp -m tcp --dport 22 -m comment --comment \"a \\\"b\\\" -j DROP\" -j ACCEPT");
        let taken = |table: &Table, chain: &str| table.chain(chain).unwrap().rules.iter().map(|r| r.taken).collect::<Vec<_>>();
        assert_eq!(taken(filter, "INPUT"), [true, false, false, false, false, false]); // a port for containers is the user's
        assert_eq!(taken(filter, "FORWARD"), [true, true, false]);
        assert_eq!(taken(&all[0], "POSTROUTING"), [true, false]);
        // nobody has ever set a rule
        for text in ["", "iptables-save: no\n", "*nat\nCOMMIT\n"] {
            assert!(read(text).iter().any(|t| *t == Table::new("filter")), "{text}");
        }
        // and back into the same
        let again: String = all.iter().map(self::text).collect();
        assert_eq!(read(&again), all);
    }

    #[test]
    fn words_as_iptables_reads_them() {
        assert_eq!(
            words("-m comment --comment \"a \\\"b\\\" -j DROP\" -j  ACCEPT"),
            ["-m", "comment", "--comment", "a \"b\" -j DROP", "-j", "ACCEPT"]
        );
        assert_eq!(words("--comment \"\" --x a\\b \"c\"d"), ["--comment", "", "--x", "a\\b", "cd"]);
        assert!(words("  ").is_empty());
        let rule = words("-p tcp -m comment --comment \"-j DROP\" -j ACCEPT");
        assert_eq!((target(&rule), value(&rule, &["-p"]), value(&rule, &["-s"])), (Some("ACCEPT"), Some("tcp"), None));
    }

    #[test]
    fn who_has_made_a_rule() {
        let taken = |text: &str, table: &str, chain: &str| is_taken(&words(text), table, chain, &["mybr".to_string()]);
        assert!(taken("-j ts-input", "filter", "INPUT") && taken("-i br-0123456789ab ! -o br-0123456789ab -j ACCEPT", "filter", "FORWARD"));
        // Docker's own chain for the user has one rule of its own at most
        assert!(taken("-j DOCKER-USER", "filter", "FORWARD") && taken("-j RETURN", "filter", "DOCKER-USER"));
        for text in ["-i eth0 ! -s 192.168.1.0/24 -j DROP", "-i docker0 -d 192.168.1.0/24 -j DROP", "-i eth0 -j RETURN"] {
            assert!(!taken(text, "filter", "DOCKER-USER"), "{text}");
        }
        // what a person writes about a bridge says more than what a program does
        for text in [
            "-i docker0 ! -o docker0 -j ACCEPT",
            "-o virbr0 -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT",
            "-d 192.168.122.0/24 -o virbr0 -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT",
            "-s 192.168.122.0/24 -i virbr0 -j ACCEPT",
            "-o virbr0 -j REJECT --reject-with icmp-port-unreachable",
        ] {
            assert!(taken(text, "filter", "FORWARD"), "{text}");
        }
        for text in [
            "-d 192.168.1.0/24 -i docker0 -j DROP",
            "-d 192.168.122.10/32 -o virbr0 -p tcp -m tcp --dport 3389 -j ACCEPT",
            "-s 192.168.1.0/24 -o virbr0 -j ACCEPT",
            "-i docker0 -m comment --comment \"managed by ansible\" -j DROP",
        ] {
            assert!(!taken(text, "filter", "FORWARD"), "{text}");
        }
        assert!(taken("-j sshuttle-12300", "nat", "OUTPUT") && taken("-j RETURN", "filter", "MINIUPNPD"));
        assert!(taken("-m comment --comment \"generated for LXD network lxdbr0\" -j ACCEPT", "filter", "INPUT"));
        assert!(!taken("-i br-lan -j ACCEPT", "filter", "FORWARD") && !taken("-i docker0 -j ACCEPT", "filter", "INPUT"));
        assert!(!taken("-m comment --comment \"for DOCKER\" -j ACCEPT", "filter", "INPUT"));
        // Docker's rules outside of its chains, fail2ban with a set, NetworkManager's shared network, LXC and Waydroid
        for (text, table, chain) in [
            ("-d 172.17.0.2/32 ! -i docker0 -p tcp -m tcp --dport 80 -j DROP", "raw", "PREROUTING"),
            ("-d 127.0.0.1/32 ! -i lo -p tcp -m tcp --dport 8080 -j DROP", "raw", "PREROUTING"),
            ("-s 172.17.0.2/32 -d 172.17.0.2/32 -p tcp -m tcp --dport 80 -j MASQUERADE", "nat", "POSTROUTING"),
            ("-s 172.18.0.0/16 ! -o mybr -j MASQUERADE", "nat", "POSTROUTING"),
            ("-p tcp -m multiport --dports 22 -m set --match-set f2b-sshd src -j REJECT --reject-with icmp-port-unreachable", "filter", "INPUT"),
            ("-i wlan0 -m comment --comment nm-shared-wlan0 -j nm-sh-in-wlan0", "filter", "INPUT"),
            ("-s 10.42.0.0/24 ! -d 10.42.0.0/24 -m comment --comment nm-shared-wlan0 -j MASQUERADE", "nat", "POSTROUTING"),
            ("-i lxcbr0 -p udp -m udp --dport 67 -j ACCEPT", "filter", "INPUT"),
            ("-i waydroid0 -p tcp -m tcp --dport 53 -j ACCEPT", "filter", "INPUT"),
            ("-s 10.0.3.0/24 ! -d 10.0.3.0/24 -j MASQUERADE", "nat", "POSTROUTING"),
            ("-o lxcbr0 -p udp -m udp --dport 68 -j CHECKSUM --checksum-fill", "mangle", "POSTROUTING"),
            ("-p udp -m udp --sport 53 -j NFQUEUE --queue-num 0 --queue-bypass", "filter", "INPUT"),
            ("-m conntrack --ctstate NEW,RELATED -j NFQUEUE --queue-num 0", "mangle", "OUTPUT"),
            ("-m conntrack --ctstate RELATED,NEW -j NFQUEUE --queue-num 0 --queue-bypass", "mangle", "OUTPUT"),
            ("-j opensnitch-filter-INPUT", "filter", "INPUT"),
            ("-m set --match-set crowdsec6-blacklists src -j DROP", "filter", "INPUT"),
            ("-m recent --update --seconds 3600 --name f2b-sshd --mask 255.255.255.255 --rsource -j REJECT", "filter", "INPUT"),
        ] {
            assert!(taken(text, table, chain), "{text}");
        }
        for (text, table, chain) in [
            ("-s 10.8.0.0/24 -o eth0 -j MASQUERADE", "nat", "POSTROUTING"),
            ("-s 10.8.0.0/24 ! -d 10.8.0.0/24 -j MASQUERADE", "nat", "POSTROUTING"),
            ("-s 192.168.1.0/24 -d 192.168.1.0/24 -p tcp -m tcp --dport 443 -j MASQUERADE", "nat", "POSTROUTING"),
            ("-d 127.0.0.0/8 ! -i lo -j DROP", "raw", "PREROUTING"),
            ("-m set --match-set california src -j DROP", "filter", "INPUT"),
            ("-i virbr0 -p tcp -m tcp --dport 445 -j ACCEPT", "filter", "INPUT"),
            ("-i mybr -p tcp -m tcp --dport 80 -j ACCEPT", "filter", "INPUT"),
            ("-i eth0 -p tcp -m tcp --dport 53 -j ACCEPT", "filter", "INPUT"),
            ("-m set --match-set mine src -j DROP", "filter", "INPUT"),
            ("-d 127.0.0.1/32 -i lo -j DROP", "raw", "PREROUTING"),
            ("-j NFQUEUE --queue-num 0", "filter", "FORWARD"), // such as Suricata, which the user has put in there
            ("-i eth0 -p udp -m udp --sport 53 -j NFQUEUE --queue-num 4", "filter", "INPUT"),
            ("-p tcp -m tcp --dport 22 -m recent --update --seconds 60 --name ssh --rsource -j DROP", "filter", "INPUT"),
        ] {
            assert!(!taken(text, table, chain), "{text}");
        }
        // the name of a bridge is known from one rule of Docker, in all tables. The user can have rules in Docker's chains, too
        let all = read(
            "*nat\n:POSTROUTING ACCEPT [0:0]\n-A POSTROUTING -s 172.18.0.0/16 ! -o lan5 -j MASQUERADE\nCOMMIT\n*filter\n:FORWARD DROP [0:0]\n\
             :DOCKER-CT - [0:0]\n:DOCKER-USER - [0:0]\n-A DOCKER-CT -o lan5 -j DOCKER\n-A DOCKER-CT -i eth0 -j DROP\n-A FORWARD -i eth0 -j ACCEPT\n\
             COMMIT\n",
        );
        assert_eq!(cards(&all), ["lan5"]);
        assert!(all[0].chain("POSTROUTING").unwrap().rules[0].taken && !all[1].chain("FORWARD").unwrap().rules[0].taken);
        assert!(is_whole(RULES) && !is_whole("# Table `filter' is incompatible, use 'nft' tool.\n"));
    }

    #[test]
    fn where_a_new_rule_goes() {
        let all = read(RULES);
        let (filter, input) = (&all[1], all[1].chain("INPUT").unwrap());
        // to let something in: in front of the chain that drops all. And to block something: behind fail2ban and the basics
        assert_eq!((before_the_end(filter, input, None), after_the_basics(filter, input)), (5, 3));
        assert!(has(filter, input, "-i lo -j ACCEPT", false, None));
        assert!(lets_answers_in(filter, input) && !lets_answers_in(filter, filter.chain("OUTPUT").unwrap()));
        let end = |rules: &[&str]| before_the_end(&table(rules), &table(rules).chains[0], None);
        let end_for = |rules: &[&str], who| before_the_end(&table(rules), &table(rules).chains[0], Some(("-s", who)));
        // one address of a network that is blocked, and another one
        let block = ["-s 192.0.2.7/32 -j DROP", "-s 192.168.1.0/24 -j DROP"];
        assert_eq!((end_for(&block, "192.168.1.20"), end_for(&block, "10.0.0.0/8"), end(&block)), (1, 2, 2));
        assert_eq!(end_for(&["-s 192.168.1.0/24 -m conntrack --ctstate INVALID -j DROP"], "192.168.1.20"), 1);
        let basics = |rules: &[&str]| after_the_basics(&table(rules), &table(rules).chains[0]);
        // a chain that also lets in, or one that nobody knows, could let it in before
        assert_eq!(basics(&["-j ts-input", "-i lo -j ACCEPT"]), 0);
        assert_eq!((end(&[]), basics(&["-i lo -j ACCEPT"])), (0, 1));
        assert_eq!(end(&["-p tcp -m tcp --dport 22 -j ACCEPT", "-p tcp -m tcp --dport 23 -j DROP"]), 1);
        assert_eq!(end(&["-m conntrack --ctstate INVALID -j DROP", "-s 192.0.2.7/32 -j DROP", "-j LOG", "-g REST"]), 3);
        assert_eq!(end(&["-m conntrack ! --ctstate ESTABLISHED -j DROP"]), 0);
        assert_eq!(end(&["! -s 192.0.2.0/24 -j DROP"]), 0); // all others
        assert_eq!(end(&["-m comment --comment \"-s x\" -j REJECT"]), 0);
        assert_eq!((end(&["-m set --match-set bad src -j DROP"]), end(&["-m set ! --match-set good src -j DROP"])), (1, 0));
        assert_eq!(end(&["-p tcp -m hashlimit --hashlimit-above 6/min --hashlimit-name x -j DROP", "-j RETURN"]), 1);
        for rule in ["-m state --state NEW,ESTABLISHED -j ACCEPT", "-m conntrack ! --ctstate INVALID -j ACCEPT", "! -i lo -j ACCEPT"] {
            assert_eq!(basics(&["-i lo -j ACCEPT", rule]), 1, "{rule}");
        }
        for rule in ["-m state --state RELATED,ESTABLISHED -j ACCEPT", "-m conntrack --ctstate INVALID -j DROP"] {
            assert_eq!(basics(&[rule, "-p udp -j ACCEPT"]), 1, "{rule}");
        }
        // the same rule once more, but where it does nothing
        let (block, all) = ("-p tcp -m tcp --dport 22 -j DROP", "-p tcp -j ACCEPT");
        let there = |rules: &[&str], text: &str, lets| has(&table(rules), &table(rules).chains[0], text, lets, None);
        let one = "-s 192.168.1.20/32 -j ACCEPT";
        let rules = table(&["-s 192.168.1.0/24 -j DROP", one]);
        assert!(has(&rules, &rules.chains[0], one, true, None) && !has(&rules, &rules.chains[0], one, true, Some(("-s", "192.168.1.20/32"))));
        assert!(there(&["-i lo -j ACCEPT", "-p udp -j DROP", block, all], block, false));
        assert!(!there(&[all, block], block, false) && !there(&[all], block, false));
        assert!(there(&[all, block], all, true) && !there(&["-j REJECT", all], all, true));
        // answers only from one address are no answers for all
        let answers = |rule: &str| lets_answers_in(&table(&[rule]), &table(&[rule]).chains[0]);
        assert!(!answers("-s 192.0.2.7/32 -m state --state ESTABLISHED -j ACCEPT") && !answers("-m state --state NEW -j ACCEPT"));
        assert!(answers("-m conntrack ! --ctstate INVALID,NEW -j ACCEPT") && answers("-j ACCEPT"));
    }

    #[test]
    fn what_keeps_something_out() {
        let shuts = |rules: &[&str]| keeps_out(&table(rules), None);
        assert!(keeps_out(&read(RULES)[1], Some("INPUT")) && !keeps_out(&read(RULES)[1], Some("OUTPUT")) && !shuts(&[]));
        assert!(shuts(&["-s 192.0.2.7/32 -j DROP"]) && !shuts(&["-i wg0 -j ACCEPT", "-m conntrack --ctstate INVALID -j DROP", "-j LOG"]));
        let through =
            |last: &str| keeps_out(&read(&format!("*filter\n:INPUT ACCEPT [0:0]\n:X - [0:0]\n-A X {last}\n-A INPUT -j X\nCOMMIT\n"))[0], None);
        assert!(through("-p tcp -j REJECT") && !through("-j ACCEPT"));
        // a chain that nothing leads to
        assert!(!keeps_out(&read("*filter\n:INPUT ACCEPT [0:0]\n:X - [0:0]\n-A X -j DROP\nCOMMIT\n")[0], None));
        // fail2ban blocks a few addresses
        assert!(
            !shuts(&["-j f2b-sshd"])
                && !keeps_out(&read("*filter\n:INPUT ACCEPT [0:0]\n:f2b-x - [0:0]\n-A f2b-x -s 192.0.2.7/32 -j DROP\n-A INPUT -j f2b-x\n")[0], None)
        );
    }

    #[test]
    fn what_keeps_all_out() {
        assert!(shuts(&read(RULES)[1]) && !shuts(&table(&["-p tcp -j DROP", "-i eth0 -j DROP", "-m conntrack --ctstate INVALID -j DROP"])));
        assert!(shuts(&table(&["-p tcp -j ACCEPT", "-j REJECT --reject-with icmp-port-unreachable"])) && !shuts(&table(&["-j ACCEPT"])));
        assert!(shuts(&table(&["-m comment --comment \"drop the rest\" -j DROP"])));
        assert!(!shuts(&table(&["-p tcp -m comment --comment \"drop -j\" -j DROP", "-m comment --comment x -m limit --limit 5/min -j DROP"])));
        assert!(shuts(&read("*filter\n:INPUT ACCEPT [0:0]\n:X - [0:0]\n-A X -j DROP\n-A INPUT -j X\nCOMMIT\n")[0]));
    }

    #[test]
    fn what_has_to_be_let_through() {
        const ANSWERS: &str = "-m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT";
        let missing = |rules: &[&str], six| basics(&table(rules), &table(rules).chains[0], six);
        assert_eq!(missing(&[], true), [ANSWERS, "-i lo -j ACCEPT", "-p ipv6-icmp -j ACCEPT", "-s fe80::/10 -p udp -m udp --dport 546 -j ACCEPT"]);
        assert_eq!(missing(&[ANSWERS], false), ["-i lo -j ACCEPT"]);
        assert_eq!(missing(&["! -i lo -j ACCEPT", "-i lo -p tcp -j ACCEPT", ANSWERS], false), ["-i lo -j ACCEPT"]);
        // a ping alone, or one of the messages, isn't enough for IPv6
        let kind = |n: &str| format!("-p ipv6-icmp -m icmp6 --icmpv6-type {n} -j ACCEPT");
        let with = |kinds: &[&str]| {
            let more: Vec<String> = kinds.iter().map(|n| kind(n)).collect();
            missing(
                &[
                    &[ANSWERS, "-i lo -j ACCEPT", "-s fe80::/10 -p udp --dport 546 -j ACCEPT"],
                    &more.iter().map(String::as_str).collect::<Vec<_>>()[..],
                ]
                .concat(),
                true,
            )
            .is_empty()
        };
        assert!(with(&["134", "135", "neighbour-advertisement"]) && !with(&["128"]) && !with(&["135"]) && !with(&["135", "136"]));
        assert!(missing(&[ANSWERS, "-i lo -j ACCEPT", "-p ipv6-icmp -j ACCEPT", "-p udp -m multiport --dports 53,546 -j ACCEPT"], true).is_empty());
        assert!(!missing(&[ANSWERS, "-i lo -j ACCEPT", "-s fe80::/10 -p ipv6-icmp -j ACCEPT"], true).is_empty());
        assert!(missing(&["-j ACCEPT"], true).is_empty());
        // a rule that asks for more than the app knows is only about some
        for rule in [
            "-m pkttype --pkt-type multicast -j ACCEPT",
            "-m set --match-set friends src -j ACCEPT",
            "-m mac --mac-source 02:00:00:00:00:01 -j ACCEPT",
            "-m owner --uid-owner 110 -j ACCEPT",
            "-m conntrack --ctstate RELATED,ESTABLISHED --ctdir REPLY -j ACCEPT",
        ] {
            assert_eq!(missing(&[rule], true).len(), 4, "{rule}");
        }
        assert!(missing(&["-m comment --comment \"all of it\" -j ACCEPT"], true).is_empty());
        // so is one that sends some of it to a chain where all is let in
        let through = |first: &str, last: &str| {
            let text = format!("*filter\n:INPUT ACCEPT [0:0]\n:OK - [0:0]\n-A OK -j LOG\n-A OK {last}\n-A INPUT {first} -j OK\nCOMMIT\n");
            let table = read(&text).remove(0);
            (lets_answers_in(&table, &table.chains[0]), basics(&table, &table.chains[0], false).len())
        };
        assert_eq!(through("-p tcp -m tcp --dport 22", "-j ACCEPT"), (false, 2));
        assert_eq!(through("-m conntrack --ctstate RELATED,ESTABLISHED", "-j ACCEPT"), (true, 1));
        assert_eq!((through("", "-j ACCEPT"), through("", ANSWERS)), ((true, 0), (true, 1)));
        let filter = Table::new("filter");
        assert_eq!(basics(&filter, filter.chain("OUTPUT").unwrap(), false), [ANSWERS, "-o lo -j ACCEPT"]);
    }

    #[test]
    fn the_same_for_ipv6() {
        let six = |text: &str| for_six(&words(text), true).join(" ");
        assert!(for_six(&words("--connlimit-mask 32"), false).contains(&"32".to_string()));
        assert_eq!(six("-p icmp -m icmp --icmp-type 8 -j ACCEPT"), "-p ipv6-icmp -m icmp6 --icmpv6-type 128 -j ACCEPT");
        assert_eq!(six("-j REJECT --reject-with icmp-host-prohibited"), "-j REJECT --reject-with icmp6-adm-prohibited");
        assert_eq!(six("-p icmp -m icmp --icmp-type 3 -j ACCEPT"), "-p ipv6-icmp -m icmp6 --icmpv6-type 1 -j ACCEPT");
        assert_eq!(
            six("-m connlimit --connlimit-above 9 --connlimit-mask 32 -j DROP"),
            "-m connlimit --connlimit-above 9 --connlimit-mask 128 -j DROP"
        );
        assert!(six("-m recent --rcheck --mask 255.255.255.255 -j DROP").contains("--mask ffff:"));
        assert_eq!(six("--protocol=icmp --icmp-type=echo-request -j DROP"), "--protocol ipv6-icmp --icmpv6-type echo-request -j DROP");
        let only = |text: &str| is_only_for_four(&words(text));
        assert!(only("-p icmp -m icmp --icmp-type 13 -j DROP") && only("-p icmp --icmp-type=3/1 -j DROP") && !only("-p icmp --icmp-type 11 -j DROP"));
        for text in [
            "-p tcp -m tcp --dport 8 -j ACCEPT",
            "-p ipv6-icmp -j ACCEPT",
            "-j REJECT --reject-with tcp-reset",
            "-m comment --comment --protocol=icmp",
        ] {
            assert_eq!(six(text), text);
        }
    }
}
