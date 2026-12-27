// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The firewall that this PC has: firewalld, ufw, nftables or iptables, whichever is in charge. Rules of shorewall are only shown.

use std::fmt::Write;
use std::net::IpAddr;

use crew_base::{base64, ended, system, units};
use sha2::{Digest, Sha256};

use crate::helper::{Helper, Step, WRONG};
use crate::pattern::{is_name, is_number};
use crate::run::How;
use crate::{iptables, nft};

/// Virtual machines and containers make these zones for themselves, and the last ones are open or shut on purpose. None of our business.
const NOT_OURS: [&str; 7] = ["libvirt", "docker", "podman", "nm-shared", "trusted", "drop", "block"];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Firewalld,
    Ufw,
    Nft,
    Iptables,
    OwnRules,
    None,
}

/// Which one it is, whether it is on, and what there is of iptables where somebody had to look.
struct Found {
    kind: Kind,
    on: bool,
    iptables: Option<iptables::Now>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Way {
    In,
    Out,
}

/// What a new rule is about.
pub enum What<'a> {
    All,
    Ports(Vec<Port<'a>>),
    /// One of the services that firewalld knows.
    Service(&'a str),
    /// One of the programs that ufw knows.
    App(String),
}

/// A rule that the user wants.
pub struct Wish<'a> {
    /// "allow", "limit", "deny" or "reject".
    pub how: &'a str,
    pub way: Way,
    pub what: What<'a>,
    /// An address or a network, and its kind. None: everybody.
    pub who: Option<(&'a str, &'static str)>,
    /// A network card. For firewalld a zone.
    pub card: Option<&'a str>,
    /// Also after the next start.
    pub kept: bool,
}

fn is_zone(name: &str) -> bool {
    is_name(name, "_-", "", 40)
}

/// The zones that networks are in.
fn active_zones(text: &str) -> Vec<String> {
    let name = |line: &str| line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')).next().unwrap_or_default().to_string();
    text.lines().map(name).filter(|name| is_zone(name)).collect()
}

/// A rule without its number, and what the app calls it: rules move up when another one is deleted.
pub fn mark(line: &str) -> String {
    let line = line.trim();
    let bare = numbered(line).map_or(line, |(_, rest)| rest.trim());
    Sha256::digest(bare).iter().take(8).fold(String::new(), |mut all, byte| {
        let _ = write!(all, "{byte:02x}");
        all
    })
}

fn is_mark(word: &str) -> bool {
    word.len() == 16 && word.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The number and the rest of a rule of ufw, such as "[ 1] 22/tcp ALLOW IN Anywhere".
fn numbered(line: &str) -> Option<(&str, &str)> {
    let (number, rest) = line.strip_prefix('[')?.split_once(']')?;
    let number = number.trim_start_matches(' ');
    (is_number(number, 5) && rest.starts_with(' ')).then_some((number, rest))
}

pub struct Port<'a> {
    pub protocol: &'a str,
    /// One, or the first and the last one with a "-" between them.
    pub ports: &'a str,
}

fn port(text: &str) -> Option<Port<'_>> {
    let (protocol, ports) = text.split_once(':')?;
    let is_port = |text: &str| is_number(text, 5) && text.parse::<u16>().is_ok_and(|n| n > 0);
    let sound = ports.split_once('-').map_or_else(|| is_port(ports), |(first, last)| is_port(first) && is_port(last));
    (["tcp", "udp"].contains(&protocol) && sound).then_some(Port { protocol, ports })
}

/// Is this an address or a network?
fn family(text: &str) -> Option<&'static str> {
    let (address, size) = text.split_once('/').map_or((text, None), |(address, size)| (address, Some(size)));
    let address: IpAddr = address.parse().ok()?;
    let most = if address.is_ipv4() { 32 } else { 128 };
    let sound = size.is_none_or(|size| is_number(size, 3) && size.parse::<u8>().is_ok_and(|n| n <= most));
    sound.then_some(if address.is_ipv4() { "ipv4" } else { "ipv6" })
}

/// "allow in tcp:22,udp:53 192.0.2.0/24 any kept"
fn wish<'a>(words: &[&'a str]) -> Option<Wish<'a>> {
    let [how, way, what, who, card, time] = *words else { return None };
    let any = |word: &'a str| Some(word).filter(|w| *w != "any");
    let what = match what.split_once('=') {
        Some(("service", name)) if is_name(name, "", "._+-", 101) => What::Service(name),
        Some(("app", name)) => {
            let name = base64::decode(name).and_then(|name| String::from_utf8(name).ok())?;
            What::App(Some(name).filter(|name| is_name(name, "", " ._()+/-", 100))?)
        }
        Some(_) => return None,
        None if what == "any" => What::All,
        None => What::Ports(what.split(',').map(port).collect::<Option<Vec<Port>>>()?),
    };
    let wish = Wish {
        how: ["allow", "limit", "deny", "reject"].contains(&how).then_some(how)?,
        way: match way {
            "in" => Way::In,
            "out" => Way::Out,
            _ => return None,
        },
        what,
        who: match any(who) {
            Some(who) => Some((who, family(who)?)),
            None => None,
        },
        card: match any(card) {
            Some(card) => Some(Some(card).filter(|card| is_name(card, "_", "_.:@-", 40))?),
            None => None,
        },
        kept: match time {
            "kept" => true,
            "now" => false,
            _ => return None,
        },
    };
    // a rule about everything is what "usual" is for
    let narrow = !matches!(wish.what, What::All) || wish.who.is_some() || wish.card.is_some();
    narrow.then_some(wish)
}

impl Helper {
    fn ufw_is_on(&self) -> bool {
        self.ask(&["ufw", "status"]).lines().iter().any(|line| line.starts_with("Status: active"))
    }

    /// Which of these services is on.
    fn own_rules(&self, of: &[&'static str]) -> Option<&'static str> {
        let on = |unit: &&str| self.systemd_says("is-active", &format!("{unit}.service"));
        of.iter().copied().filter(|_| system::has_systemd(&self.pc)).find(on)
    }

    fn firewall(&self) -> Found {
        let only = |kind, on| Found { kind, on, iptables: None };
        if self.ask(&["firewall-cmd", "--state"]).worked() {
            return only(Kind::Firewalld, true);
        }
        if self.ufw_is_on() {
            return only(Kind::Ufw, true);
        }
        if self.own_rules(&[units::SHOREWALL]).is_some() {
            return only(Kind::OwnRules, true);
        }
        let iptables = self.iptables();
        if iptables.is_none() && self.own_rules(&units::OWN_RULES).is_some() {
            return only(Kind::OwnRules, true);
        }
        let start = self.nft_start();
        let nft_is_on = start.as_ref().is_some_and(|start| self.nft_is_on(start));
        // With rules in both, it is the one whose service is on. And the start file of nftables can fill the tables that iptables shows, too.
        let decides = |now: &iptables::Now| {
            let from_nft = !now.starts() && start.as_ref().is_some_and(|start| !start.others.is_empty());
            now.is_on() && !from_nft && (!nft_is_on || self.own_rules(&units::OWN_RULES).is_some())
        };
        let is_chosen = |now: &iptables::Now| now.starts() && now.is_chosen(self);
        let (kind, on) = if iptables.as_ref().is_some_and(decides) {
            (Kind::Iptables, true)
        } else if nft_is_on {
            (Kind::Nft, true)
        } else if self.have("firewall-cmd") && !(self.have("ufw") && self.pc.exists("/etc/ufw/ufw.conf")) {
            (Kind::Firewalld, false)
        } else if self.have("ufw") {
            (Kind::Ufw, false)
        } else if iptables.as_ref().is_some_and(is_chosen) {
            (Kind::Iptables, false)
        } else if start.is_some() {
            (Kind::Nft, false)
        } else if iptables.as_ref().is_some_and(iptables::Now::starts) {
            (Kind::Iptables, false)
        } else {
            (Kind::None, false)
        };
        Found { kind, on, iptables }
    }

    fn default_zone(&self) -> String {
        self.ask(&["firewall-cmd", "--get-default-zone"]).word()
    }

    /// Now, and after the next start.
    fn in_zone(&self, zone: &str, rule: &str, kept: bool) -> Step {
        let zone = format!("--zone={zone}");
        if kept {
            self.step(&["firewall-cmd", "--permanent", &zone, rule])?;
        }
        self.step(&["firewall-cmd", &zone, rule])
    }

    /// Does the user want to go on? What was only for now is gone after this.
    fn reload(&self) -> Step {
        self.step(&["firewall-cmd", "--reload"])
    }
}

/// Another firewall that is turned on for the next start of the PC, besides nftables or iptables. The two would get in each other's way there.
pub fn rival(h: &Helper) -> Option<String> {
    let ufw = h.have("ufw") && h.pc.read("/etc/ufw/ufw.conf").is_some_and(|text| text.lines().any(|line| line.trim() == "ENABLED=yes"));
    if ufw {
        return Some("ufw".into());
    }
    let units = ["firewalld.service".to_string(), format!("{}.service", units::SHOREWALL)];
    units.into_iter().find(|unit| h.systemd_says("is-enabled", unit))
}

/// Why nothing is turned on next to it.
pub fn two(rival: &str) -> String {
    format!("Refused: {rival} is turned on for the start of the PC, and two firewalls get in each other's way there. Turn that one off first.")
}

/// look-firewall: all rules, in the words of the program itself. The app sorts and explains them.
pub fn look(h: &mut Helper, _: &[&str]) -> Step {
    let Found { kind, on, iptables } = h.firewall();
    let word = match kind {
        Kind::Firewalld => "firewalld",
        Kind::Ufw => "ufw",
        Kind::Nft => "nftables",
        Kind::Iptables => "iptables",
        Kind::OwnRules => "own",
        Kind::None => "none",
    };
    h.say(format!("@@ kind {word} {}", if on { "on" } else { "off" }));
    let part = |name: &str, cmd: &[&str]| {
        h.say(format!("@@ {name}"));
        h.show(cmd);
    };
    match (kind, on) {
        (Kind::Ufw, true) => {
            part("ufw", &["ufw", "status", "verbose"]);
            part("numbered", &["ufw", "status", "numbered"]);
            part("apps", &["ufw", "app", "list"]);
        }
        (Kind::Ufw, false) => part("added", &["ufw", "show", "added"]),
        (Kind::Firewalld, true) => {
            part("default", &["firewall-cmd", "--get-default-zone"]);
            part("log", &["firewall-cmd", "--get-log-denied"]);
            part("now", &["firewall-cmd", "--list-all-zones"]);
            part("kept", &["firewall-cmd", "--permanent", "--list-all-zones"]);
            part("services", &["firewall-cmd", "--get-services"]);
        }
        (Kind::Nft, _) => nft::look(h, h.nft_start().as_ref())?,
        (Kind::Iptables, _) => iptables.iter().try_for_each(|now| iptables::look(h, now))?,
        (Kind::OwnRules, _) if h.have("nft") => nft::look(h, None)?,
        (Kind::OwnRules, _) => {
            let text = h.ask_how(&["iptables-save"], How { join: true, ..How::default() }).text();
            let lines = iptables::short(&text);
            if lines.len() > nft::MOST {
                return h.end(ended::FAILED, nft::too_many(lines.len()));
            }
            h.say("@@ nft");
            h.out.lines(lines);
        }
        _ => {}
    }
    h.say("@@ listens");
    h.out.lines(h.ask(&["ss", "-Htulnp"]).lines());
    Ok(())
}

/// Turns the one on that is installed.
pub fn on(h: &mut Helper, _: &[&str]) -> Step {
    let whose = match h.firewall() {
        Found { kind: Kind::OwnRules, .. } => h.own_rules(&units::OWN_RULES),
        Found { kind: Kind::Nft, on: true, .. } => Some("nftables"),
        Found { kind: Kind::Iptables, on: true, .. } => Some("iptables"),
        _ => None,
    };
    if let Some(whose) = whose {
        return h.end(ended::FAILED, format!("Refused: a firewall with its own rules is on already ({whose})."));
    }
    let first = h.have("firewall-cmd") && !(h.have("ufw") && h.pc.exists("/etc/ufw/ufw.conf"));
    if first && h.ask(&["systemctl", "cat", "firewalld.service"]).worked() {
        h.step(&["systemctl", "enable", "--now", "firewalld.service"])?;
        if !h.systemd_says("is-active", "firewalld.service") {
            return Err(ended::FAILED);
        }
        h.say(format!("firewalld is on. Its zone: {}", h.default_zone()));
    } else if h.have("ufw") {
        h.step(&["ufw", "--force", "enable"])?;
        if system::has_systemd(&h.pc) {
            h.step(&["systemctl", "enable", "--now", "ufw.service"])?; // or its rules are gone after the next start
        }
        if !h.ufw_is_on() {
            return Err(ended::FAILED);
        }
        h.say("ufw is on.");
    } else {
        return h.unsupported();
    }
    Ok(())
}

/// preview-firewall, with the words of `change`: only for nftables and iptables, where a change is shown and tried first.
pub fn preview(h: &mut Helper, words: &[&str]) -> Step {
    let asked = match words {
        ["rule", rest @ ..] => match wish(rest) {
            Some(wish) => Some(wish),
            None => return h.end(WRONG, "Refused: that isn't a rule."),
        },
        _ => None,
    };
    match h.firewall() {
        Found { kind: Kind::Nft, .. } => nft::preview(h, words, asked.as_ref()),
        Found { kind: Kind::Iptables, iptables: Some(now), .. } => iptables::preview(h, &now, words, asked.as_ref()),
        _ => h.end(ended::FAILED, "Another firewall has taken over. Look at the list again."),
    }
}

/// For all of them:
/// rule <allow|limit|deny|reject> <in|out> <any|tcp:port[-port],...|service=name|app=name> <any|network> <any|card or zone> <kept|now>
/// usual <in|out|routed|log|zone>=<word>... [kept|now] | off
/// For ufw: remove <mark>...
/// For firewalld: remove <zone> <what> <value> | new-zone <name> | delete-zone <name> | card <zone> <card> | source <zone> <network>
/// | target <zone> <word> | forward <zone> <tcp|udp:port> <port|any> <address|any> <kept|now> | rich <zone> <rule> <kept|now> | keep | forget
/// For nftables: see `nft::change`. For iptables: see `iptables::change`. For these two also "off" has to be shown first.
pub fn change(h: &mut Helper, words: &[&str]) -> Step {
    let Found { kind, on, iptables } = h.firewall();
    if !on && !matches!(kind, Kind::Nft | Kind::Iptables) || matches!(kind, Kind::OwnRules | Kind::None) {
        return h.end(ended::FAILED, "The firewall isn't on.");
    }
    let asked = match words {
        ["rule", rest @ ..] => match wish(rest) {
            Some(wish) => Some(wish),
            None => return h.end(WRONG, "Refused: that isn't a rule."),
        },
        _ => None,
    };
    match (kind, words, &asked) {
        (Kind::Nft, ..) => nft::run(h, words, asked.as_ref()),
        (Kind::Iptables, ..) => match iptables {
            Some(now) => iptables::run(h, &now, words, asked.as_ref()),
            None => h.unsupported(),
        },
        (Kind::Ufw, _, Some(asked)) => add_ufw(h, asked),
        (Kind::Ufw, ["remove", marks @ ..], _) => remove_ufw(h, marks),
        (Kind::Ufw, ["usual", all @ ..], _) => usual_ufw(h, all),
        (Kind::Ufw, ["off"], _) => h.step(&["ufw", "--force", "disable"]),
        (Kind::Firewalld, _, Some(asked)) => add_firewalld(h, asked),
        (Kind::Firewalld, ["remove", rest @ ..], _) => remove_firewalld(h, rest),
        (Kind::Firewalld, ["off"], _) => h.step_saying(&["systemctl", "disable", "--now", "firewalld.service"], "firewalld is off."),
        (Kind::Firewalld, _, _) => zones(h, words),
        _ => h.end(WRONG, "Unknown action."),
    }
}

// ---------- ufw ----------

/// The first rule that fits is the one that counts, so what is to be blocked goes to the front.
fn add_ufw(h: &Helper, wish: &Wish) -> Step {
    if !wish.kept {
        return h.end(WRONG, "Refused: ufw keeps all of its rules.");
    }
    let mut rule: Vec<String> = vec![wish.how.into(), if wish.way == Way::In { "in" } else { "out" }.into()];
    rule.extend(wish.card.iter().flat_map(|card| ["on".into(), card.to_string()]));
    let who = wish.who.map_or("any", |(who, _)| who);
    let (from, to) = if wish.way == Way::In { (who, "any") } else { ("any", who) };
    let whole = |more: Vec<String>, protocol: Option<&str>| {
        let mut rule = rule.clone();
        rule.extend(protocol.iter().flat_map(|p| ["proto".into(), p.to_string()]));
        rule.extend(["from", from, "to", to].map(String::from));
        rule.extend(more);
        rule
    };
    let rules = match &wish.what {
        What::All => vec![whole(vec![], None)],
        What::App(name) => vec![whole(vec!["app".into(), name.clone()], None)],
        What::Ports(all) => all.iter().map(|p| whole(vec!["port".into(), p.ports.replace('-', ":")], Some(p.protocol))).collect(),
        What::Service(_) => return h.end(WRONG, "Refused: that isn't a port."),
    };
    let first = ["deny", "reject"].contains(&wish.how).then(|| front(h, wish.who.map(|(_, kind)| kind)));
    for rule in rules {
        let mut cmd: Vec<&str> = vec!["ufw"];
        cmd.extend(first.iter().flatten().map(String::as_str));
        cmd.extend(rule.iter().map(String::as_str));
        h.step(&cmd)?;
    }
    Ok(())
}

/// The words that put a rule in front of all others. Before 0.36, ufw only knew a number for that, and has the ones for IPv6 behind the others.
fn front(h: &Helper, kind: Option<&str>) -> Vec<String> {
    let version = h.ask(&["ufw", "--version"]).word();
    let number = version.split(|c: char| !c.is_ascii_digit() && c != '.').find(|part| part.contains('.')).unwrap_or_default();
    let mut numbers = number.split('.').map(|n| n.parse::<u32>().unwrap_or(0));
    if (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0)) >= (0, 36) {
        return vec!["prepend".into()];
    }
    let rules = h.ask(&["ufw", "status", "numbered"]).text();
    let found = rules.lines().filter_map(numbered).find(|(_, rule)| kind != Some("ipv6") || rule.contains("(v6)"));
    found.map_or(vec![], |(number, _)| vec!["insert".into(), number.trim().into()])
}

fn usual_ufw(h: &Helper, all: &[&str]) -> Step {
    let mut steps = vec![];
    for one in all.iter().filter(|word| **word != "kept") {
        steps.push(match one.split_once('=') {
            Some(("log", level @ ("off" | "low" | "medium" | "high" | "full"))) => ["ufw", "logging", level, ""],
            Some((way @ ("in" | "out" | "routed"), how @ ("allow" | "deny" | "reject"))) => [
                "ufw",
                "default",
                how,
                if way == "in" {
                    "incoming"
                } else if way == "out" {
                    "outgoing"
                } else {
                    way
                },
            ],
            _ => return h.end(WRONG, "Unknown action."),
        });
    }
    if steps.is_empty() {
        return h.end(WRONG, "Unknown action.");
    }
    steps.iter().try_for_each(|cmd| h.step(if cmd[3].is_empty() { &cmd[..3] } else { cmd }))
}

fn remove_ufw(h: &Helper, marks: &[&str]) -> Step {
    if marks.is_empty() || !marks.iter().all(|mark| is_mark(mark)) {
        return h.end(WRONG, "Refused: that isn't a rule.");
    }
    for wanted in marks {
        let rules = h.ask(&["ufw", "status", "numbered"]).text(); // each time, because the numbers change
        match rules.lines().find_map(|line| numbered(line).filter(|_| mark(line) == *wanted)) {
            Some((number, _)) => h.step(&["ufw", "--force", "delete", number])?,
            None => h.say("This rule isn't there any more."),
        }
    }
    Ok(())
}

// ---------- firewalld ----------

fn add_firewalld(h: &Helper, wish: &Wish) -> Step {
    if wish.way == Way::Out {
        return h.end(WRONG, "Refused: firewalld doesn't look at what goes out.");
    }
    let zones = match wish.card {
        Some(zone) => vec![zone.to_string()],
        None => {
            let mut zones = active_zones(&h.ask(&["firewall-cmd", "--get-active-zones"]).text());
            zones.retain(|zone| !NOT_OURS.iter().enumerate().any(|(n, other)| if n < 3 { zone.starts_with(other) } else { zone == other }));
            if zones.is_empty() { vec![h.default_zone()] } else { zones }
        }
    };
    if !zones.iter().all(|zone| is_zone(zone)) {
        return h.end(ended::FAILED, "The firewall didn't answer.");
    }
    // the plain names, and the same in the rich language
    let parts: Vec<(String, String)> = match &wish.what {
        What::All => vec![(String::new(), String::new())],
        What::Service(name) => vec![(format!("service={name}"), format!(" service name=\"{name}\""))],
        What::Ports(all) => {
            let one =
                |Port { protocol, ports }: &Port| (format!("port={ports}/{protocol}"), format!(" port port=\"{ports}\" protocol=\"{protocol}\""));
            all.iter().map(one).collect()
        }
        What::App(_) => return h.end(WRONG, "Refused: that isn't a port."),
    };
    let who = wish.who.map(|(who, family)| format!(" family=\"{family}\" source address=\"{who}\"")).unwrap_or_default();
    let how = match wish.how {
        "allow" => "accept",
        "limit" => "accept limit value=\"6/m\"",
        "deny" => "drop",
        _ => "reject",
    };
    if wish.how == "limit" && matches!(wish.what, What::All) {
        return h.end(WRONG, "Refused: that isn't a port.");
    }
    if wish.who.is_none() && matches!(wish.what, What::All) {
        return h.end(WRONG, "Refused: firewalld has no rule for everything from everybody. That is what the usual answer of a zone is for.");
    }
    for (plain, rich) in parts {
        let rule =
            if wish.how == "allow" && wish.who.is_none() { format!("--add-{plain}") } else { format!("--add-rich-rule=rule{who}{rich} {how}") };
        for zone in &zones {
            h.in_zone(zone, &rule, wish.kept)?;
            // it would come in through the plain one as often as it likes
            for more in ["", "--permanent"].iter().filter(|more| wish.how == "limit" && (wish.kept || more.is_empty())) {
                let cmd = |what: &str| ["firewall-cmd", more, &format!("--zone={zone}"), &format!("--{what}-{plain}")].map(String::from);
                let words = |cmd: &[String; 4]| cmd.iter().filter(|w| !w.is_empty()).cloned().collect::<Vec<_>>();
                let (query, remove) = (words(&cmd("query")), words(&cmd("remove")));
                if h.ask(&query.iter().map(String::as_str).collect::<Vec<_>>()).worked() {
                    h.step(&remove.iter().map(String::as_str).collect::<Vec<_>>())?;
                }
            }
        }
    }
    Ok(())
}

/// The kinds of rules that a zone holds, with the option for each and the letters that a value can have besides letters and digits.
const PARTS: [(&str, &str, &str); 9] = [
    ("service", "service", "._+-"),
    ("port", "port", "/-"),
    ("protocol", "protocol", "-"),
    ("source-port", "source-port", "/-"),
    ("icmp-block", "icmp-block", "-"),
    ("source", "source", ".:/_-"),
    ("card", "interface", "_.:@-"),
    ("rich", "rich-rule", ""),
    ("forward", "forward-port", ""),
];

fn remove_firewalld(h: &Helper, words: &[&str]) -> Step {
    let gone = |rule: String| -> Step {
        let zone = format!("--zone={}", words[0]);
        // it can be there only now, or only from the next start on
        let forever = h.run(&["firewall-cmd", "--permanent", &zone, &rule]);
        let now = h.run(&["firewall-cmd", &zone, &rule]);
        if forever || now { Ok(()) } else { Err(ended::FAILED) }
    };
    match *words {
        [zone, "masquerade"] if is_zone(zone) => gone("--remove-masquerade".into()),
        [zone, what, value] if is_zone(zone) => {
            let Some((_, option, letters)) = PARTS.into_iter().find(|(name, ..)| *name == what) else {
                return h.end(WRONG, "Refused: that isn't a rule.");
            };
            if !letters.is_empty() {
                return match is_name(value, if what == "source" { ":" } else { "" }, letters, 101) {
                    true => gone(format!("--remove-{option}={value}")),
                    false => h.end(WRONG, "Refused: that isn't a rule."),
                };
            }
            let this = format!("--zone={zone}");
            let list = format!("--list-{option}s");
            let (now, forever) = (h.ask(&["firewall-cmd", &this, &list]).text(), h.ask(&["firewall-cmd", "--permanent", &this, &list]).text());
            match now.lines().chain(forever.lines()).find(|line| is_mark(value) && mark(line) == value) {
                Some(line) => gone(format!("--remove-{option}={line}")),
                None => h.end(ended::FAILED, "This rule isn't there any more."),
            }
        }
        _ => h.end(WRONG, "Refused: that isn't a rule."),
    }
}

/// What firewalld has besides rules.
fn zones(h: &Helper, words: &[&str]) -> Step {
    let kept = |time: &str| ["kept", "now"].contains(&time).then_some(time == "kept");
    match *words {
        ["new-zone" | "delete-zone" | "card" | "source" | "target" | "forward" | "rich", zone, ..] if !is_zone(zone) => {
            h.end(WRONG, "Refused: that isn't a zone.")
        }
        ["usual", ref all @ ..] if !all.is_empty() => {
            let option = |word: &str| match word.split_once('=')? {
                ("zone", zone) if is_zone(zone) => Some(format!("--set-default-zone={zone}")),
                ("log", who @ ("off" | "all" | "unicast" | "broadcast" | "multicast")) => Some(format!("--set-log-denied={who}")),
                _ => None,
            };
            let Some(options) = all.iter().map(|word| option(word)).collect::<Option<Vec<_>>>() else { return h.end(WRONG, "Unknown action.") };
            options.iter().try_for_each(|option| h.step(&["firewall-cmd", option]))
        }
        ["new-zone", zone] if zone.len() <= 17 => {
            h.step(&["firewall-cmd", "--permanent", &format!("--new-zone={zone}")])?;
            h.reload()
        }
        ["delete-zone", zone] => {
            h.step(&["firewall-cmd", "--permanent", &format!("--delete-zone={zone}")])?;
            h.reload()
        }
        ["card", zone, card] if is_name(card, "_", "_.:@-", 40) => {
            let rule = format!("--change-interface={card}");
            let zone = format!("--zone={zone}");
            // where NetworkManager has the card, it is told, and there is nothing else to write down
            h.step(&["firewall-cmd", "--permanent", &zone, &rule])?;
            h.step(&["firewall-cmd", &zone, &rule])
        }
        ["source", zone, network] if family(network).is_some() => h.in_zone(zone, &format!("--add-source={network}"), true),
        ["target", zone, target @ ("default" | "ACCEPT" | "DROP" | "REJECT")] => {
            let target = if target == "REJECT" { "%%REJECT%%" } else { target };
            h.step(&["firewall-cmd", "--permanent", &format!("--zone={zone}"), &format!("--set-target={target}")])?;
            h.reload()
        }
        ["forward", zone, from, to_port, to, time] => {
            let to_port = if to_port == "any" { Some("") } else { Some(to_port).filter(|p| port(&format!("tcp:{p}")).is_some()) };
            let to = if to == "any" { Some("") } else { Some(to).filter(|to| family(to).is_some() && !to.contains('/')) };
            let (Some(from), Some(to_port), Some(to), Some(kept)) = (port(from), to_port, to, kept(time)) else {
                return h.end(WRONG, "Refused: that isn't a port.");
            };
            if to_port.is_empty() && to.is_empty() {
                return h.end(WRONG, "Refused: that isn't a port.");
            }
            let mut rule = format!("--add-forward-port=port={}:proto={}", from.ports, from.protocol);
            let _ = write!(rule, "{}{to_port}{}{to}", if to_port.is_empty() { "" } else { ":toport=" }, if to.is_empty() { "" } else { ":toaddr=" });
            h.in_zone(zone, &rule, kept)?;
            // the answers of the other PC have to come back through this one
            if to.is_empty() { Ok(()) } else { h.in_zone(zone, "--add-masquerade", kept) }
        }
        ["rich", zone, rule, time] => {
            let rule = base64::decode(rule).and_then(|rule| String::from_utf8(rule).ok()).map(|rule| rule.trim().to_string());
            let sound = |rule: &String| rule.starts_with("rule") && rule.len() <= 1000 && !rule.chars().any(char::is_control);
            match (rule.filter(sound), kept(time)) {
                (Some(rule), Some(kept)) => h.in_zone(zone, &format!("--add-rich-rule={rule}"), kept),
                _ => h.end(WRONG, "Refused: that isn't one rule."),
            }
        }
        ["keep"] => h.step(&["firewall-cmd", "--runtime-to-permanent"]),
        ["forget"] => h.reload(),
        _ => h.end(WRONG, "Unknown action."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    /// firewalld is on. Everything that changes something is told.
    fn firewalld(b: &Bench) {
        b.program(
            "firewall-cmd",
            "case \"$*\" in --state) ;; --get-default-zone) echo public ;; --get-active-zones) \
             printf 'home (default)\\n  interfaces: eth0\\nlibvirt-x\\n  interfaces: virbr0\\ntrusted\\n  interfaces: y\\n' ;; \
             --get-*|*--list-all-zones) echo \"SHOW $*\" ;; '--zone=home --list-rich-rules') echo 'rule family=\"ipv4\" accept' ;; \
             '--permanent --zone=home --list-forward-ports') echo port=80:proto=tcp:toport=81:toaddr= ;; \
             *--list-*) ;; *--query-service=ssh) ;; *--query-*) exit 1 ;; *) echo \"DID $*\" ;; esac",
        );
    }

    fn ufw(b: &Bench, status: &str) {
        b.program(
            "ufw",
            &format!(
                "case \"$*\" in status) echo 'Status: {status}' ;; 'status numbered') printf 'Status: {status}\\n\\n[ 1] 22/tcp    ALLOW IN    Anywhere   \\n\
                 [12] 80/tcp    ALLOW IN    10.0.0.0/8\\n[13] 22/tcp (v6)    ALLOW IN    Anywhere (v6)\\n' ;; --version) echo 'ufw 0.36.2' ;; \
                 status*|show*|app*) echo \"SHOW $*\" ;; *) echo \"DID $*\" ;; esac"
            ),
        );
    }

    fn does(b: &Bench, line: &str) -> (Step, String) {
        (b.helper().act(line), b.said())
    }

    /// "a kept" of firewalld is done two times.
    fn both(zone: &str, rule: &str) -> String {
        format!("DID --permanent --zone={zone} {rule}\nDID --zone={zone} {rule}\n")
    }

    #[test]
    fn what_a_rule_is_called() {
        // the app works out the same: the first letters of the sha256 of the rule without its number and spaces around it
        assert_eq!(mark("[ 1] 22/tcp    ALLOW IN    Anywhere   "), mark("  22/tcp    ALLOW IN    Anywhere"));
        assert_eq!(mark("abc"), "ba7816bf8f01cfea");
        assert_ne!(mark("[x] a"), mark("a"));
    }

    #[test]
    fn turning_it_on() {
        let b = Bench::new();
        assert_eq!(does(&b, "firewall-on"), (Err(ended::MISSING), "Not available on this system.\n".into()));
        let others = "case \"$*\" in *tables*|*netfilter*|*shorewall*) exit 3 ;; cat*|is-active*) ;; *) echo \"DID $*\" ;; esac";
        b.program("systemctl", others);
        b.program("ufw", "[ \"$1\" = status ] && echo 'Status: active' || echo \"UFW $*\"");
        assert_eq!(does(&b, "firewall-on"), (Ok(()), "UFW --force enable\nufw is on.\n".into()));
        std::fs::create_dir_all(b.pc.path("/run/systemd/system")).unwrap();
        assert_eq!(does(&b, "firewall-on"), (Ok(()), "UFW --force enable\nDID enable --now ufw.service\nufw is on.\n".into()));
        firewalld(&b);
        assert_eq!(does(&b, "firewall-on"), (Ok(()), "DID enable --now firewalld.service\nfirewalld is on. Its zone: public\n".into()));
        // with both here, the one that has settings
        b.pc.put("/etc/ufw/ufw.conf", "");
        assert_eq!(does(&b, "firewall-on"), (Ok(()), "UFW --force enable\nDID enable --now ufw.service\nufw is on.\n".into()));
        b.program("systemctl", "case \"$*\" in *tables*|*netfilter*|*shorewall*) exit 3 ;; enable*) exit 1 ;; esac");
        assert_eq!(does(&b, "firewall-on"), (Err(ended::FAILED), "UFW --force enable\n".into()));
        b.program("systemctl", "echo \"DID $*\"");
        ufw(&b, "inactive");
        b.program("firewall-cmd", "exit 252");
        assert_eq!(does(&b, "firewall-on"), (Err(ended::FAILED), "Refused: a firewall with its own rules is on already (shorewall).\n".into()));
    }

    #[test]
    fn looking() {
        let b = Bench::new();
        b.tells(&["ss"]);
        let end = "@@ listens\nRAN ss -Htulnp\n";
        assert_eq!(does(&b, "look-firewall"), (Ok(()), format!("@@ kind none off\n{end}")));
        ufw(&b, "inactive");
        assert_eq!(does(&b, "look-firewall").1, format!("@@ kind ufw off\n@@ added\nSHOW show added\n{end}"));
        ufw(&b, "active");
        let said = does(&b, "look-firewall").1;
        assert!(said.starts_with("@@ kind ufw on\n@@ ufw\nSHOW status verbose\n@@ numbered\nStatus: active\n"), "{said}");
        assert!(said.ends_with(&format!("@@ apps\nSHOW app list\n{end}")), "{said}");
        firewalld(&b);
        let parts = "@@ default\npublic\n@@ log\nSHOW --get-log-denied\n@@ now\nSHOW --list-all-zones\n@@ kept\n\
                     SHOW --permanent --list-all-zones\n@@ services\nSHOW --get-services\n";
        assert_eq!(does(&b, "look-firewall").1, format!("@@ kind firewalld on\n{parts}{end}"));
        // installed both, and neither is on: the one with settings
        b.program("firewall-cmd", "exit 252");
        ufw(&b, "inactive");
        assert!(does(&b, "look-firewall").1.starts_with("@@ kind firewalld off\n"));
        b.pc.put("/etc/ufw/ufw.conf", "");
        assert!(does(&b, "look-firewall").1.starts_with("@@ kind ufw off\n"));
        // rules of iptables that can only be read
        std::fs::create_dir_all(b.pc.path("/run/systemd/system")).unwrap();
        b.program("systemctl", "[ \"$*\" = 'is-active --quiet iptables.service' ]");
        b.program("iptables-save", "/usr/bin/seq 1 3000");
        let said = does(&b, "look-firewall").1;
        assert!(said.starts_with("@@ kind own on\n@@ nft\n1\n") && said.contains("\n3000\n@@ listens"), "{said}");
        b.program("iptables-save", "/usr/bin/seq 1 4001");
        let many = "@@ kind own on\nThere are 4001 lines of rules. This page shows 4000 at most, so it shows none of them.\n";
        assert_eq!(does(&b, "look-firewall"), (Err(ended::FAILED), many.into()));
        assert_eq!(does(&b, "firewall off"), (Err(ended::FAILED), "The firewall isn't on.\n".into()));
    }

    #[test]
    fn rules_for_ufw() {
        let b = Bench::new();
        assert_eq!(does(&b, "firewall rule allow in tcp:80 any any kept").0, Err(ended::FAILED));
        ufw(&b, "active");
        for (words, did) in [
            (
                "allow in tcp:80,udp:5000-5010 any any",
                "allow in proto tcp from any to any port 80\nDID allow in proto udp from any to any port 5000:5010",
            ),
            ("limit in tcp:22 10.0.0.0/8 eth0", "limit in on eth0 proto tcp from 10.0.0.0/8 to any port 22"),
            ("deny in any 192.0.2.7 any", "prepend deny in from 192.0.2.7 to any"),
            ("reject out tcp:25 192.0.2.0/24 any", "prepend reject out proto tcp from any to 192.0.2.0/24 port 25"),
            ("allow in app=TmdpbnggRnVsbA== any any", "allow in from any to any app Nginx Full"),
            ("deny in any any wg0", "prepend deny in on wg0 from any to any"),
        ] {
            assert_eq!(does(&b, &format!("firewall rule {words} kept")), (Ok(()), format!("DID {did}\n")), "{words}");
        }
        for words in [
            "",
            "allow in tcp any any kept",
            "allow in tcp:0 any any kept",
            "allow in tcp:65536 any any kept",
            "allow in tcp:80- any any kept",
            "allow in sctp:80 any any kept",
            "allow in tcp:80, any any kept",
            "allow in tcp:80 x any kept",
            "allow in tcp:80 10.0.0.1/33 any kept",
            "allow in tcp:80 ::1/129 any kept",
            "allow in TCP:80 any any kept",
            "allow in tcp:80;id any any kept",
            "allow in tcp:80 any -x kept",
            "allow in tcp:80 any any",
            "allow in tcp:80 any any for-ever",
            "allow up tcp:80 any any kept",
            "maybe in tcp:80 any any kept",
            "deny in any any any kept",
            "allow in app=LXg= any any kept",
            "allow in app=? any any kept",
            "allow in other=x any any kept",
        ] {
            assert_eq!(does(&b, &format!("firewall rule {words}")), (Err(WRONG), "Refused: that isn't a rule.\n".into()), "{words}");
        }
        assert_eq!(does(&b, "firewall rule allow in tcp:80 any any now").0, Err(WRONG));
        assert_eq!(does(&b, "firewall rule allow in service=ssh any any kept").0, Err(WRONG));
        assert_eq!(
            does(&b, "firewall usual in=deny out=allow log=low"),
            (Ok(()), "DID default deny incoming\nDID default allow outgoing\nDID logging low\n".into())
        );
        for words in ["", "in=maybe", "in=deny log=x", "up=deny", "in"] {
            assert_eq!(does(&b, &format!("firewall usual {words}")), (Err(WRONG), "Unknown action.\n".into()), "{words}");
        }
    }

    #[test]
    fn an_older_ufw_knows_numbers_only() {
        let b = Bench::new();
        ufw(&b, "active");
        let script = std::fs::read_to_string(b.bin().join("ufw")).unwrap();
        b.program("ufw", &script.replace("ufw 0.36.2", "ufw 0.35"));
        assert_eq!(does(&b, "firewall rule deny in any 192.0.2.7 any kept").1, "DID insert 1 deny in from 192.0.2.7 to any\n");
        assert_eq!(does(&b, "firewall rule deny in any 2001:db8::7 any kept").1, "DID insert 13 deny in from 2001:db8::7 to any\n");
        b.program("ufw", &script.replace("ufw 0.36.2", "ufw 0.35").replace("[", "("));
        assert_eq!(does(&b, "firewall rule deny in any 192.0.2.7 any kept").1, "DID deny in from 192.0.2.7 to any\n");
    }

    #[test]
    fn rules_for_firewalld() {
        let b = Bench::new();
        firewalld(&b);
        let add = |words: &str| does(&b, &format!("firewall rule {words}"));
        assert_eq!(add("allow in tcp:80,udp:1-2 any any kept"), (Ok(()), both("home", "--add-port=80/tcp") + &both("home", "--add-port=1-2/udp")));
        assert_eq!(add("allow in service=http any work now"), (Ok(()), "DID --zone=work --add-service=http\n".into()));
        let rich = |rule: &str| both("home", &format!("--add-rich-rule=rule {rule}"));
        let rule = "family=\"ipv6\" source address=\"fe80::/10\" port port=\"80\" protocol=\"tcp\" accept";
        assert_eq!(add("allow in tcp:80 fe80::/10 any kept"), (Ok(()), rich(rule)));
        assert_eq!(add("deny in any 192.0.2.7 any kept"), (Ok(()), rich("family=\"ipv4\" source address=\"192.0.2.7\" drop")));
        assert_eq!(add("reject in service=http any any kept"), (Ok(()), rich("service name=\"http\" reject")));
        // the plain rule goes, or it would still let everything in
        let limit = rich("service name=\"ssh\" accept limit value=\"6/m\"");
        let gone = "DID --zone=home --remove-service=ssh\nDID --permanent --zone=home --remove-service=ssh\n";
        assert_eq!(add("limit in service=ssh any any kept"), (Ok(()), limit + gone));
        for words in ["allow out tcp:80 any any kept", "allow in app=TmdpbnggRnVsbA== any any kept", "limit in any 10.0.0.1 any kept"] {
            assert_eq!((add(words).0, b.said()), (Err(WRONG), String::new()), "{words}");
        }
        b.program(
            "firewall-cmd",
            "case \"$*\" in --state) ;; --get-active-zones) echo docker ;; --get-default-zone) echo work ;; *) echo \"DID $*\"; exit 1 ;; esac",
        );
        assert_eq!(add("allow in tcp:80 any any kept"), (Err(ended::FAILED), "DID --permanent --zone=work --add-port=80/tcp\n".into()));
    }

    #[test]
    fn removing_a_rule() {
        let b = Bench::new();
        ufw(&b, "active");
        let (first, second) = (mark("22/tcp    ALLOW IN    Anywhere"), mark("80/tcp    ALLOW IN    10.0.0.0/8"));
        assert_eq!(does(&b, &format!("firewall remove {second} {first}")), (Ok(()), "DID --force delete 12\nDID --force delete 1\n".into()));
        assert_eq!(does(&b, "firewall remove 0123456789abcdef"), (Ok(()), "This rule isn't there any more.\n".into()));
        for words in ["", "1", "0123456789ABCDEF", &format!("{first} 1"), "home port 80/tcp"] {
            assert_eq!(does(&b, &format!("firewall remove {words}")), (Err(WRONG), "Refused: that isn't a rule.\n".into()), "{words}");
        }
        firewalld(&b);
        for (words, rule) in [
            ("service ssh", "service=ssh"),
            ("port 80-90/tcp", "port=80-90/tcp"),
            ("protocol gre", "protocol=gre"),
            ("source-port 5/udp", "source-port=5/udp"),
            ("icmp-block echo-request", "icmp-block=echo-request"),
            ("source 2001:db8::/32", "source=2001:db8::/32"),
            ("card enp3s0", "interface=enp3s0"),
            ("masquerade", "masquerade"),
            (&format!("rich {}", mark("rule family=\"ipv4\" accept")), "rich-rule=rule family=\"ipv4\" accept"),
            (&format!("forward {}", mark("port=80:proto=tcp:toport=81:toaddr=")), "forward-port=port=80:proto=tcp:toport=81:toaddr="),
        ] {
            assert_eq!(does(&b, &format!("firewall remove home {words}")), (Ok(()), both("home", &format!("--remove-{rule}"))));
        }
        for words in ["home rich 0123456789abcdef", "home rich *", "home forward x"] {
            let end = (Err(ended::FAILED), "This rule isn't there any more.\n".to_string());
            assert_eq!(does(&b, &format!("firewall remove {words}")), end, "{words}");
        }
        for words in
            ["home", "home port 80/tcp x", "ho;me port 80/tcp", "home service -x", "home port 80;id", "home what ssh", "home source $(id)", &first]
        {
            assert_eq!(does(&b, &format!("firewall remove {words}")), (Err(WRONG), "Refused: that isn't a rule.\n".into()), "{words}");
        }
    }

    #[test]
    fn zones_and_what_else_firewalld_has() {
        let b = Bench::new();
        firewalld(&b);
        b.tells(&["systemctl"]);
        let kept = |rule: &str| format!("DID --permanent {rule}\nDID --reload\n");
        for (words, did) in [
            ("usual zone=home log=off", "DID --set-default-zone=home\nDID --set-log-denied=off\n".to_string()),
            ("new-zone mine", kept("--new-zone=mine")),
            ("delete-zone mine", kept("--delete-zone=mine")),
            ("card home enp3s0", both("home", "--change-interface=enp3s0")),
            ("source home 10.0.0.0/8", both("home", "--add-source=10.0.0.0/8")),
            ("target home DROP", kept("--zone=home --set-target=DROP")),
            ("target home REJECT", kept("--zone=home --set-target=%%REJECT%%")),
            ("forward home tcp:80 8080 any now", "DID --zone=home --add-forward-port=port=80:proto=tcp:toport=8080\n".into()),
            (
                "forward home udp:1-2 any 192.0.2.5 kept",
                both("home", "--add-forward-port=port=1-2:proto=udp:toaddr=192.0.2.5") + &both("home", "--add-masquerade"),
            ),
            ("rich home cnVsZSBhY2NlcHQ= kept", both("home", "--add-rich-rule=rule accept")),
            ("keep", "DID --runtime-to-permanent\n".into()),
            ("forget", "DID --reload\n".into()),
            ("usual log=all", "DID --set-log-denied=all\n".into()),
            ("off", "RAN systemctl disable --now firewalld.service\nfirewalld is off.\n".into()),
        ] {
            assert_eq!(does(&b, &format!("firewall {words}")), (Ok(()), did), "{words}");
        }
        for words in [
            "usual",
            "usual zone=home log=x",
            "usual zone=$(id)",
            "new-zone a-name-that-is-too-long",
            "card home -x",
            "source home x",
            "target home x",
            "forward home tcp:80 any any kept",
            "forward home tcp:80 0 any kept",
            "forward home tcp:80 8080 10.0.0.0/8 kept",
            "forward home tcp:80 8080 any",
            "rich home eA== kept",
            "rich home ? kept",
            "usual log=x",
            "usual in=deny",
            "nft on",
            "off now",
            "",
            "reload",
        ] {
            let (end, said) = does(&b, &format!("firewall {words}"));
            assert!(end == Err(WRONG) && !said.contains("DID") && !said.contains("RAN"), "{words}: {said}");
        }
        ufw(&b, "active");
        std::fs::remove_file(b.bin().join("firewall-cmd")).unwrap();
        assert_eq!(does(&b, "firewall new-zone home").0, Err(WRONG));
        assert_eq!(does(&b, "firewall off"), (Ok(()), "DID --force disable\n".into()));
        assert_eq!(does(&b, "preview-firewall off").0, Err(ended::FAILED));
    }
}
