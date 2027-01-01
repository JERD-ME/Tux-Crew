// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the admin helper is told, to change something about the firewall. All that somebody has typed is checked here first, so that it says
//! what is wrong in words. The admin helper checks it once more.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::{Kind, Look, Mine, Target, Verdict, Way, Zone, pattern, zones};
use crate::pc::Pc;
use crate::text::printable;
use crate::{base64, tr};

/// Networks of virtual machines, containers and tunnels, which this PC makes for itself.
const INSIDE: [&str; 11] = ["docker", "virbr", "br-", "veth", "tun", "tap", "lxc", "podman", "vmnet", "wg", "tailscale"];

/// What people open a port for, and what that needs.
pub fn uses() -> Vec<(String, &'static str)> {
    vec![
        (tr!("Sign in to this PC from another one (SSH)"), "tcp:22"),
        (tr!("Shared folders for Windows and others (Samba)"), "udp:137-138,tcp:139,tcp:445"),
        (tr!("Phone link (KDE Connect, GSConnect)"), "tcp:1714-1764,udp:1714-1764"),
        (tr!("Steam Remote Play"), "udp:27031-27036,tcp:27036-27037"),
        (tr!("Shared printer"), "tcp:631"),
        (tr!("Find devices in the network (mDNS)"), "udp:5353"),
        (tr!("Web server"), "tcp:80,tcp:443"),
        ("Syncthing".into(), "tcp:22000,udp:22000,udp:21027"),
        (tr!("Remote desktop (RDP)"), "tcp:3389"),
        ("Minecraft".into(), "tcp:25565"),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Tcp,
    Udp,
    Both,
}

impl Protocol {
    pub const ALL: [Protocol; 3] = [Protocol::Tcp, Protocol::Udp, Protocol::Both];

    pub fn title(self) -> String {
        match self {
            Protocol::Tcp => "TCP".into(),
            Protocol::Udp => "UDP".into(),
            Protocol::Both => tr!("Both"),
        }
    }

    fn words(self) -> &'static [&'static str] {
        match self {
            Protocol::Tcp => &["tcp"],
            Protocol::Udp => &["udp"],
            Protocol::Both => &["tcp", "udp"],
        }
    }
}

/// "8000-8010" of such a text, however it is written.
fn range(text: &str) -> Option<String> {
    let port = |text: &str| {
        let text = text.trim();
        text.parse::<u16>().ok().filter(|n| *n > 0 && text.bytes().all(|b| b.is_ascii_digit()) && !text.starts_with('0'))
    };
    match text.split_once('-') {
        None => port(text).map(|n| n.to_string()),
        Some((first, last)) => port(first).zip(port(last)).filter(|(first, last)| first < last).map(|(first, last)| format!("{first}-{last}")),
    }
}

/// An address or a network, without what is of no account in it.
fn network(text: &str) -> Option<String> {
    let (address, size) = text.split_once('/').map_or((text, None), |(address, size)| (address, Some(size)));
    let address: IpAddr = address.parse().ok()?;
    let most: u8 = if address.is_ipv4() { 32 } else { 128 };
    let mask = |text: &str| {
        let bits = u32::from(text.parse::<Ipv4Addr>().ok().filter(|_| address.is_ipv4())?);
        (bits.leading_ones() == bits.count_ones()).then_some(bits.leading_ones() as u8)
    };
    let number = |text: &str| text.parse::<u8>().ok().filter(|n| *n <= most && text.bytes().all(|b| b.is_ascii_digit()));
    let size = size.map_or(Some(most), |size| number(size).or_else(|| mask(size)))?;
    let first: IpAddr = match address {
        IpAddr::V4(ip) => Ipv4Addr::from(u32::from(ip) & u32::MAX.checked_shl(32 - u32::from(size)).unwrap_or(0)).into(),
        IpAddr::V6(ip) => Ipv6Addr::from(u128::from(ip) & u128::MAX.checked_shl(128 - u32::from(size)).unwrap_or(0)).into(),
    };
    Some(format!("{first}/{size}"))
}

/// What a new rule is about.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum About<'a> {
    Everything,
    /// The ports of one of `uses`.
    Known(&'a str),
    Ports(&'a str, Protocol),
    /// One of `Look::names`.
    Named(&'a str),
}

/// A new rule, as somebody has filled it in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wish<'a> {
    pub verdict: Verdict,
    pub way: Way,
    pub about: About<'a>,
    /// An address or a network. Empty: everybody.
    pub who: &'a str,
    /// A network card, or a zone of firewalld. Empty: all of them.
    pub card: &'a str,
    /// Also after the next start of the PC.
    pub kept: bool,
}

/// What the admin helper is told, and what that means.
#[derive(Debug, Clone, PartialEq)]
pub struct Asked {
    pub action: String,
    /// "tcp 53, udp 53", or a name.
    pub what: String,
    /// The network that it is about, without what is of no account in it.
    pub who: Option<String>,
}

fn wrong_port() -> String {
    tr!("A port is a number from 1 to 65535, such as 22, or a range such as 8000-8010.")
}

fn wrong_network() -> String {
    tr!("That isn't an address, such as 192.168.1.20, or a network, such as 192.168.1.0/24.")
}

/// Names of programs that ufw knows.
pub fn is_app(name: &str) -> bool {
    pattern!(r"^[A-Za-z0-9][A-Za-z0-9 ._()+/-]{0,99}$").is_match(name) && !name.ends_with(' ')
}

/// Text that goes as one word.
pub fn base64_word(text: &str) -> String {
    base64::encode(text.trim().as_bytes())
}

fn time(kept: bool) -> &'static str {
    if kept { "kept" } else { "now" }
}

impl Wish<'_> {
    pub fn ask(&self, look: &Look) -> Result<Asked, String> {
        let named = |ports: &str| ports.replace(',', ", ").replace(':', " ");
        let who = match self.who.trim() {
            "" => None,
            who => Some(network(who).ok_or_else(wrong_network)?),
        };
        let (word, what) = match self.about {
            About::Everything if who.is_none() && self.card.is_empty() => {
                return Err(tr!("Say from where or to where. For everything from everybody, choose the line “All else” and press “Change this…”."));
            }
            // it only has a usual answer for a whole zone
            About::Everything if who.is_none() && look.kind == Kind::Firewalld => {
                return Err(tr!("Say from where. For everything from everybody, choose the line “All else” of the zone and press “Change this…”."));
            }
            About::Everything if self.verdict == Verdict::Limit => return Err(tr!("Choose what must not come too often.")),
            About::Everything => ("any".into(), tr!("Everything")),
            About::Known(known) => {
                let ports = uses().iter().find(|(_, ports)| *ports == known).map(|(_, ports)| ports.to_string()).ok_or_else(wrong_port)?;
                let what = named(&ports);
                (ports, what)
            }
            About::Ports(ports, protocol) => {
                let ranges = ports.split(',').map(range).collect::<Option<Vec<_>>>().ok_or_else(wrong_port)?;
                let all = ranges.iter().flat_map(|range| protocol.words().iter().map(move |word| format!("{word}:{range}")));
                let ports = all.collect::<Vec<_>>().join(",");
                let what = named(&ports);
                (ports, what)
            }
            About::Named(name) if !look.names.iter().any(|one| one == name) => return Err(tr!("The firewall doesn't know “{name}”.", name)),
            About::Named(name) if look.kind == Kind::Ufw => (format!("app={}", base64_word(name)), name.into()),
            About::Named(name) => (format!("service={name}"), name.into()),
        };
        let way = if self.way == Way::Out { "out" } else { "in" };
        let or_any = |text: &str| if text.is_empty() { "any".to_string() } else { text.to_string() };
        let (from, card) = (or_any(who.as_deref().unwrap_or_default()), or_any(self.card));
        let action = format!("firewall rule {} {way} {word} {from} {card} {}", self.verdict.word(), time(self.kept));
        Ok(Asked { action, what, who })
    }
}

// ---------- firewalld ----------

/// A port that goes on to another port, another PC, or both.
pub struct Forward<'a> {
    pub zone: &'a str,
    pub port: &'a str,
    pub protocol: Protocol,
    pub to_port: &'a str,
    /// An address. Empty: this PC.
    pub to: &'a str,
    pub kept: bool,
}

impl Forward<'_> {
    pub fn ask(&self) -> Result<String, String> {
        let from = range(self.port).ok_or_else(wrong_port)?;
        let to_port = match self.to_port.trim() {
            "" => "any".into(),
            port => range(port).ok_or_else(wrong_port)?,
        };
        let to = match self.to.trim() {
            "" => "any".into(),
            to => to.parse::<IpAddr>().map(|to| to.to_string()).map_err(|_| wrong_network())?,
        };
        if to_port == "any" && to == "any" {
            return Err(tr!("Say to which port or to which PC it goes on."));
        }
        let protocol = if self.protocol == Protocol::Udp { "udp" } else { "tcp" };
        Ok(format!("firewall forward {} {protocol}:{from} {to_port} {to} {}", self.zone, time(self.kept)))
    }
}

/// A rule in the rich language of firewalld.
pub fn rich(zone: &str, rule: &str, kept: bool) -> Result<String, String> {
    let rule = rule.trim();
    if !rule.starts_with("rule") || rule.len() > 1000 || rule.chars().any(char::is_control) {
        return Err(tr!(
            "Such a rule begins with the word “rule”, for example: {example}",
            example = "rule family=\"ipv4\" source address=\"192.168.1.20\" drop"
        ));
    }
    Ok(format!("firewall rich {zone} {} {}", base64_word(rule), time(kept)))
}

/// The zone for all that isn't in another one, and what is written into the log. None: nothing of it is new.
pub fn main_zone(look: &Look, zone: &str, log: &str) -> Option<String> {
    let zone = Some(zone).filter(|zone| *zone != look.zone && zones::is_zone(zone));
    let log = Some(log).filter(|log| *log != look.log && LOGS.contains(log));
    let words: Vec<String> = zone.map(|zone| format!("zone={zone}")).into_iter().chain(log.map(|log| format!("log={log}"))).collect();
    (!words.is_empty()).then(|| format!("firewall usual {}", words.join(" ")))
}

/// What firewalld can write into the log of what it blocks.
pub const LOGS: [&str; 5] = ["off", "unicast", "broadcast", "multicast", "all"];
/// How much ufw writes into the log.
pub const LEVELS: [&str; 5] = ["off", "low", "medium", "high", "full"];

pub fn new_zone(look: &Look, name: &str) -> Result<String, String> {
    let name = name.trim();
    if !zones::is_zone(name) || name.len() > 17 {
        return Err(tr!("The name of a zone has up to 17 characters: letters from a to z, digits, “-” and “_”."));
    }
    if look.zones.iter().any(|zone| zone.name == name) {
        return Err(tr!("There is a zone of this name already."));
    }
    Ok(format!("firewall new-zone {name}"))
}

/// The card goes from its zone into this one.
pub fn card(zone: &str, card: &str) -> String {
    format!("firewall card {zone} {card}")
}

/// All that comes from this network counts as this zone from now on.
pub fn source(zone: &str, from: &str) -> Result<String, String> {
    Ok(format!("firewall source {zone} {}", network(from.trim()).ok_or_else(wrong_network)?))
}

impl Target {
    pub const ALL: [Target; 4] = [Target::Usual, Target::Accept, Target::Drop, Target::Reject];

    pub fn word(self) -> &'static str {
        match self {
            Target::Usual => "default",
            Target::Accept => "ACCEPT",
            Target::Drop => "DROP",
            Target::Reject => "REJECT",
        }
    }

    pub fn text(self) -> String {
        match self {
            Target::Usual => tr!("is refused, except for pings"),
            Target::Accept => tr!("may come in"),
            Target::Drop => tr!("is blocked"),
            Target::Reject => tr!("is refused"),
        }
    }
}

impl Zone {
    pub fn change(&self, target: Target) -> String {
        format!("firewall target {} {}", self.name, target.word())
    }

    /// None: firewalld doesn't let it go, or something still needs it.
    pub fn delete(&self) -> Option<String> {
        (!self.built_in && !self.used).then(|| format!("firewall delete-zone {}", self.name))
    }

    /// What takes away a network that belongs to it.
    pub fn without(&self, network: &str) -> Option<String> {
        pattern!(r"^[A-Za-z0-9:][A-Za-z0-9.:/_-]{0,100}$").is_match(network).then(|| format!("firewall remove {} source {network}", self.name))
    }
}

/// What firewalld does now stays, or what it was told for later comes back.
pub const KEEP: &str = "firewall keep";
pub const FORGET: &str = "firewall forget";

// ---------- ufw, nftables and iptables ----------

/// What happens to all else. all: a way, and what is wanted for it. log: how much is written down. None: nothing of it is new.
pub fn usual(look: &Look, all: &[(Way, Verdict)], log: &str) -> Option<String> {
    let mut words = vec![];
    for (way, verdict) in all {
        let is = |one: &&super::Usual| one.way == *way;
        let other = look.usual.iter().filter(is).any(|one| one.verdict != *verdict);
        let missing = look.usual.iter().find(is).is_none() || *way == Way::In && look.kind == Kind::Nft && look.open_for.is_some();
        if other || missing && *verdict != Verdict::Allow {
            let way = match way {
                Way::In => "in",
                Way::Out => "out",
                Way::Through => "routed",
            };
            words.push(format!("{way}={}", verdict.word()));
        }
    }
    if look.kind == Kind::Ufw && log != look.log && LEVELS.contains(&log) {
        words.push(format!("log={log}"));
    }
    (!words.is_empty()).then(|| format!("firewall usual {}", words.join(" ")))
}

// ---------- nftables and iptables ----------

/// For which addresses a rule of iptables is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Family {
    #[default]
    Both,
    Four,
    Six,
}

impl Family {
    pub const ALL: [Family; 3] = [Family::Both, Family::Four, Family::Six];

    pub fn word(self) -> &'static str {
        match self {
            Family::Both => "both",
            Family::Four => "4",
            Family::Six => "6",
        }
    }
}

/// A rule in the user's own words.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Written<'a> {
    /// One of `Look::chains`.
    pub place: &'a str,
    pub family: Family,
    /// In front of all others, and else behind them.
    pub first: bool,
    pub rule: &'a str,
    /// Also after the next start of the PC.
    pub kept: bool,
}

impl Written<'_> {
    pub fn ask(&self, kind: Kind) -> Result<String, String> {
        let side = if self.first { "first" } else { "last" };
        let (rule, time) = (one_rule(kind, self.rule)?, time(self.kept));
        Ok(match kind {
            Kind::Iptables => format!("firewall iptables write {} {} {side} {rule} {time}", self.place, self.family.word()),
            _ => format!("firewall nft write {} {side} {rule} {time}", self.place),
        })
    }
}

impl Mine {
    /// Can other words be put in its place here? Not if the page doesn't have all of the rule, as it is.
    pub fn changeable(&self) -> bool {
        !self.change.is_empty()
    }

    pub fn replace(&self, kind: Kind, rule: &str) -> Result<String, String> {
        Ok(format!("{} {}", self.change, one_rule(kind, rule)?))
    }
}

/// What people write wrong most often. The rest is up to the program itself, before anything happens.
fn one_rule(kind: Kind, rule: &str) -> Result<String, String> {
    let rule = rule.trim();
    let bare = pattern!(r#""[^"]*""#).replace_all(rule, "");
    let sound = !rule.is_empty() && rule.len() <= 1000 && !rule.chars().any(char::is_control) && !bare.contains('"');
    if kind == Kind::Iptables {
        // the command itself, or the chain, would be in there two times
        let short = pattern!(r"^-(?:[psdiojgmf]$|-[a-z])");
        let fits = |word: &str| !word.starts_with('-') || short.is_match(word) && !word.starts_with("--mod");
        if !sound || rule.contains('\\') || !rule.starts_with(['-', '!']) || !bare.split_whitespace().all(fits) {
            return Err(tr!(
                "Write one rule as iptables knows it, without the command and without the chain, for example: {example}",
                example = "-s 192.168.1.20 -p tcp --dport 22 -j ACCEPT"
            ));
        }
    } else if !sound || rule.contains(['$', '\\']) || bare.contains([';', '#', '`']) {
        return Err(tr!("Write one rule as nft knows it, for example: {example}", example = "ip saddr 192.168.1.20 tcp dport 22 accept"));
    }
    Ok(base64_word(rule))
}

/// Turns it on with the rules in its start file, and loads them at every start. None: `repairs::firewall` is what does it there.
pub fn turn_on(kind: Kind) -> Option<String> {
    kind.list().map(|word| format!("firewall {word} on"))
}

/// The rules at work go into the start file.
pub fn save(kind: Kind) -> String {
    kind.list().map_or(KEEP.into(), |word| format!("firewall {word} save"))
}

/// The rules of this copy come back.
pub fn back(kind: Kind, copy: &str) -> String {
    format!("firewall {} back {copy}", kind.list().unwrap_or("nft"))
}

/// Rules that this page knows nothing about are at work, while its own firewall is off.
pub fn strangers(names: &str) -> String {
    tr!(
        "Rules of nftables are at work that nothing on this page has loaded, and they keep things out: {names}. A firewall that you turn on here comes on top of them.",
        names
    )
}

/// name: "IPv4" or "IPv6".
pub fn open_for(name: &str) -> String {
    tr!("No rule keeps out what comes in over {name}, so there everything still gets through.", name)
}

/// What the admin helper lists of a change: "@ " before a place, "- " and "+ " before what goes and comes, "^ " and "v " before what moves, and
/// "! " before what to be careful about. In words, and whether it has to stand out.
pub fn changes(kind: Kind, lines: &[String]) -> (String, bool) {
    let mut careful = false;
    let mut text = vec![];
    for line in lines {
        let (sign, rest) = line.split_once(' ').unwrap_or((line, ""));
        let rest = printable(rest, usize::MAX);
        match sign {
            "@" => text.push(format!("{rest}:")),
            "+" => text.push(format!("  + {rest}")),
            "-" => text.push(format!("  - {rest}")),
            "^" => text.push(format!("  {}", tr!("up: {rule}", rule = rest))),
            "v" => text.push(format!("  {}", tr!("down: {rule}", rule = rest))),
            "!" if ["ip", "ip6"].contains(&rest.as_str()) => {
                careful = true;
                let name = if rest == "ip" { "IPv4" } else { "IPv6" };
                text.push(tr!("Your tables aren't for {name}, so with that everything still gets through.", name));
            }
            "!" if ["lost ip", "lost ip6"].contains(&rest.as_str()) => {
                careful = true;
                let name = if rest == "lost ip" { "IPv4" } else { "IPv6" };
                text.push(tr!(
                    "A table that iptables or another program uses lets something in or out over {name}, and that would be blocked, too. So with that everything still gets through there.",
                    name
                ));
            }
            "!" if rest.starts_with("others ") => {
                careful = true;
                text.push(tr!(
                    "Everything has to get through more than one chain, and this one blocks all else now. What {name} lets in has to stand here, too, or it is blocked.",
                    name = &rest[7..]
                ));
            }
            "!" if rest == "file" => {
                text.push(tr!("So that all that is at work is kept, this also changes in what is loaded at the start of the PC:"));
            }
            "!" if rest == "includes" => {
                careful = true;
                text.push(tr!("The rules of the files that it brings in are written into it as well. Those files aren't read any more."));
            }
            "!" if rest == "needs" => text.push(tr!(
                "Some of these rules come with it by themselves: they are for the answers to this PC's own questions, for programs on this PC that talk to each other, and for what IPv6 needs. Without them hardly anything would work."
            )),
            "!" if rest.starts_with("nofile ") => {
                careful = true;
                text.push(tr!("Nothing on this PC loads rules for {name} at its start, so those are gone then.", name = &rest[7..]));
            }
            "!" if rest.starts_with("open ") => {
                careful = true;
                text.push(open_for(&rest[5..]));
            }
            "!" if rest.starts_with("cards ") => {
                careful = true;
                text.push(tr!(
                    "These rules name {name} with \"iif\" or \"oif\". That only works while the network card is there, and the rules are loaded before the network is: if it is missing then, none of them are. Write \"iifname\" or \"oifname\" in its place.",
                    name = &rest[6..]
                ));
            }
            "!" if rest.starts_with("strangers ") => {
                careful = true;
                text.push(strangers(&rest[10..]));
            }
            "!" if rest.starts_with("left ") => {
                careful = true;
                text.push(tr!(
                    "The table {name} is in your file, but iptables or another program uses it, too. So this page leaves it as it is at work, and what it keeps out stays out.",
                    name = &rest[5..]
                ));
            }
            "!" if rest.starts_with("sets ") => {
                careful = true;
                text.push(tr!(
                    "One of your rules looks into the set {name}. iptables doesn't save sets: if nothing else makes this one at the start of the PC, none of the rules in the file are loaded.",
                    name = &rest[5..]
                ));
            }
            "!" => {
                careful = true;
                let rule = match kind {
                    Kind::Iptables => "-m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT",
                    _ => "ct state established,related accept",
                };
                text.push(tr!(
                    "No rule lets the answers to this PC's own questions in, so it can't go online with this. First write the rule: {rule}",
                    rule
                ));
            }
            _ => text.push(format!("    {}", rest.trim())),
        }
    }
    (text.join("\n"), careful)
}

/// The network that this PC is in, if there is one.
pub fn own_network(pc: &Pc) -> Option<String> {
    let out = pc.run(["ip", "-4", "-o", "route", "show", "scope", "link"]).1;
    let network = |line: &str| {
        let words: Vec<&str> = line.split_whitespace().collect();
        let [network, "dev", card, ..] = words[..] else { return None };
        let is_inside = INSIDE.iter().any(|first| card.starts_with(first)) || pc.exists(format!("/sys/class/net/{card}/bridge"));
        // 169.254: what a card gives itself when nobody has an address for it
        (!is_inside && network.contains('/') && !network.starts_with("169.254.")).then(|| self::network(network))?
    };
    out.lines().find_map(network)
}

/// The network cards of this PC, without what it makes for itself.
pub fn cards(pc: &Pc) -> Vec<String> {
    let mut names: Vec<String> = pc.list("/sys/class/net").iter().filter_map(|path| path.file_name()?.to_str().map(String::from)).collect();
    names.retain(|name| name != "lo" && pattern!(r"^[A-Za-z0-9_][A-Za-z0-9_.@-]{0,39}$").is_match(name));
    names.sort();
    names
}
