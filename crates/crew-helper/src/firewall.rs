// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The firewall that this PC has: firewalld, ufw, nftables or iptables, whichever is in charge. Rules of shorewall are only shown.

use std::fmt::Write;
use std::net::IpAddr;

use crew_base::{base64, ended, system, units};
use sha2::{Digest, Sha256};

use crate::helper::{Helper, Step, WRONG};
use crate::pattern::{is_name, is_number};
use crate::run::How;
use crate::{bans, iptables, nft};

/// Virtual machines and containers make zones for themselves whose names begin like this. None of our business.
const OF_PROGRAMS: [&str; 3] = ["libvirt", "docker", "podman"];
/// These are open or shut on purpose, so nothing is let in there that isn't asked for. But what is blocked has to be blocked there, too.
const ON_PURPOSE: [&str; 4] = ["nm-shared", "trusted", "drop", "block"];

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
        } else if iptables.is_none() && self.iptables_hides_some() {
            (Kind::OwnRules, true)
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
        self.step(&["firewall-cmd", "--reload"])?;
        bans::write_again(self)
    }

    /// The rich rules of firewalld with their zones.
    fn rich_rules(&self, kept: bool) -> Vec<(String, String)> {
        let (mut all, mut zone) = (vec![], String::new());
        for line in self.ask(&firewall_cmd(kept, &["--list-all-zones"])).text().lines() {
            if !line.starts_with([' ', '\t']) {
                zone = line.split(' ').next().unwrap_or_default().into();
            } else if line.trim_start().starts_with("rule ") && is_zone(&zone) {
                all.push((zone.clone(), line.trim().into()));
            }
        }
        all
    }
}

/// The blocks of fail2ban, which it writes as rich rules that only count for now, and takes back by itself.
fn of_fail2ban(h: &Helper) -> Vec<(String, String)> {
    let mut all = h.rich_rules(false);
    all.retain(|(_, rule)| rule.contains(" reject") || rule.contains(" drop"));
    if all.is_empty() {
        return all;
    }
    let (out, kept) = (bans::kept_out(h), h.rich_rules(true));
    let who = |rule: &str| rule.split_once("source address=\"").and_then(|(_, rest)| crew_base::bans::Range::of(rest.split('"').next()?));
    all.retain(|one| who(&one.1).is_some_and(|who| out.contains(&who)) && !kept.contains(one));
    all
}

/// The zone of firewalld that has all blocks of fail2ban in it, if nothing uses that zone: then they keep nobody out.
pub fn idle_zone(h: &Helper) -> Option<String> {
    if !h.have("firewall-cmd") || !h.ask(&["firewall-cmd", "--state"]).worked() {
        return None;
    }
    let zones: Vec<String> = of_fail2ban(h).into_iter().map(|(zone, _)| zone).collect();
    let mut used = active_zones(&h.ask(&["firewall-cmd", "--get-active-zones"]).text());
    used.push(h.default_zone());
    zones.first().filter(|_| !zones.iter().any(|zone| used.contains(zone))).cloned()
}

const FAIL2BAN: &str = "fail2ban.service";

/// systemd stops fail2ban together with firewalld, and doesn't start it with it.
fn off_firewalld(h: &Helper) -> Step {
    let (ran, needs) = (h.systemd_says("is-active", FAIL2BAN), !bans::through_firewalld(h).is_empty());
    h.step_saying(&["systemctl", "disable", "--now", "firewalld.service"], "firewalld is off.")?;
    if !ran || h.systemd_says("is-active", FAIL2BAN) {
        return Ok(());
    }
    if needs {
        h.say("fail2ban was stopped with it: it blocks with the help of firewalld. It is started again when you turn firewalld on here.");
        return Ok(());
    }
    h.say("fail2ban was stopped with it, but it doesn't need firewalld.");
    h.step(&["systemctl", "start", FAIL2BAN])
}

fn fail2ban_again(h: &Helper) -> Step {
    if h.systemd_says("is-active", FAIL2BAN) {
        return bans::write_again(h);
    }
    if comes(h, FAIL2BAN) {
        h.say("fail2ban didn't run, although it is turned on. It is started, too.");
        return h.step(&["systemctl", "start", FAIL2BAN]);
    }
    Ok(())
}

/// Another firewall that is turned on for the next start of the PC, besides nftables or iptables. The two would get in each other's way there.
pub fn rival(h: &Helper) -> Option<String> {
    ufw_comes(h).then(|| "ufw".into()).or_else(|| ["firewalld.service", SHOREWALL].into_iter().find(|unit| comes(h, unit)).map(String::from))
}

const SHOREWALL: &str = "shorewall.service";

fn ufw_comes(h: &Helper) -> bool {
    h.have("ufw") && h.pc.read("/etc/ufw/ufw.conf").is_some_and(|text| text.lines().any(|line| line.trim() == "ENABLED=yes"))
}

fn comes(h: &Helper, unit: &str) -> bool {
    h.systemd_says("is-enabled", unit)
}

/// The same for firewalld and ufw: the other one of the two, or rules that nftables or iptables load at the start.
fn rival_of(h: &Helper, firewalld: bool, iptables: Option<&iptables::Now>) -> Option<String> {
    let other = if firewalld { ufw_comes(h).then_some("ufw") } else { comes(h, "firewalld.service").then_some("firewalld") };
    let nft = || h.nft_start().is_some_and(|start| start.does_something()) && comes(h, "nftables.service");
    let rest = || match () {
        () if comes(h, SHOREWALL) => Some(units::SHOREWALL),
        () if iptables.is_some_and(|now| now.loads_rules(h)) => Some("iptables"),
        () if nft() => Some("nftables"),
        () => None,
    };
    other.or_else(rest).map(String::from)
}

/// The firewall that is at work or comes with the PC while the service of another one is to be started. None: this unit is no firewall, or there is
/// no other.
pub fn beside(h: &Helper, unit: &str) -> Option<String> {
    let own = match unit.strip_suffix(".service")? {
        "iptables" | "ip6tables" | "netfilter-persistent" => "iptables",
        name @ ("firewalld" | "ufw" | "nftables" | "shorewall" | "SuSEfirewall2") => name,
        _ => return None,
    };
    let here = |unit: &str| comes(h, unit) || h.systemd_says("is-active", unit);
    let nft = || h.nft_start().is_some_and(|start| start.does_something()) && here("nftables.service");
    let now = h.firewall();
    let at_work = match now.kind {
        _ if !now.on => None,
        Kind::Firewalld => Some("firewalld"),
        Kind::Ufw => Some("ufw"),
        Kind::Nft => Some("nftables"),
        Kind::Iptables => Some("iptables"),
        Kind::OwnRules | Kind::None => None,
    };
    if let Some(name) = at_work.filter(|name| *name != own) {
        return Some(name.into());
    }
    // somebody has loaded these by hand. The start file of nftables can begin with taking away all that is there
    let strangers = if now.on { vec![] } else { h.nft_strangers(|_| false) };
    if !strangers.is_empty() {
        return Some(format!("the table {} of nftables", strangers.join(", ")));
    }
    let rivals: [(&str, &dyn Fn() -> bool); 5] = [
        ("ufw", &|| ufw_comes(h)),
        ("firewalld", &|| here("firewalld.service")),
        ("shorewall", &|| here(SHOREWALL)),
        ("iptables", &|| now.iptables.as_ref().is_some_and(|now| now.loads_rules(h))),
        ("nftables", &nft),
    ];
    rivals.into_iter().find(|(name, is_here)| *name != own && is_here()).map(|(name, _)| name.to_string())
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
            let banned = of_fail2ban(h);
            if !banned.is_empty() {
                h.say("@@ banned");
                banned.iter().for_each(|(zone, rule)| h.say(format!("{zone}\t{rule}")));
            }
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
    let strangers = if on { vec![] } else { h.nft_strangers(|_| false) };
    if !strangers.is_empty() {
        h.say("@@ strangers");
        strangers.iter().for_each(|name| h.say(name));
    }
    if (kind, on) == (Kind::Firewalld, true) && system::has_systemd(&h.pc) && !comes(h, "firewalld.service") {
        h.say("@@ once");
    }
    h.say("@@ listens");
    h.out.lines(h.ask(&["ss", "-Htulnp"]).lines());
    Ok(())
}

/// firewall-on [anyway]. Turns the one on that is installed. anyway: the user knows that other rules are at work already.
pub fn on(h: &mut Helper, words: &[&str]) -> Step {
    if !matches!(words, [] | ["anyway"]) {
        return h.end(WRONG, "Unknown action.");
    }
    let found = h.firewall();
    let whose = match found {
        Found { kind: Kind::OwnRules, .. } => h.own_rules(&units::OWN_RULES).or(Some("rules of iptables")),
        Found { kind: Kind::Nft, on: true, .. } => Some("nftables"),
        Found { kind: Kind::Iptables, on: true, .. } => Some("iptables"),
        _ => None,
    };
    if let Some(whose) = whose {
        return h.end(ended::FAILED, format!("Refused: a firewall with its own rules is on already ({whose})."));
    }
    let first = h.have("firewall-cmd") && !(h.have("ufw") && h.pc.exists("/etc/ufw/ufw.conf"));
    let firewalld = first && h.ask(&["systemctl", "cat", "firewalld.service"]).worked();
    if (found.kind, found.on) == (Kind::Firewalld, true) && !firewalld {
        return h.end(ended::FAILED, "Refused: firewalld is on already, and two firewalls get in each other's way.");
    }
    if (firewalld || h.have("ufw"))
        && let Some(rival) = rival_of(h, firewalld, found.iptables.as_ref())
    {
        return h.end(ended::FAILED, two(&rival));
    }
    let strangers = if found.on || words == ["anyway"] { vec![] } else { h.nft_strangers(|_| false) };
    if !strangers.is_empty() && (firewalld || h.have("ufw")) {
        let text = format!(
            "Nothing was changed: rules of nftables are at work already, and they keep things out ({}). A firewall that is turned on now comes on top of them. To see them, and to turn it on all the same, choose \"Show the rest, with your password…\" on the page Firewall first.",
            strangers.join(", ")
        );
        return h.end(ended::FAILED, text);
    }
    if firewalld {
        h.step(&["systemctl", "enable", "--now", "firewalld.service"])?;
        if !h.systemd_says("is-active", "firewalld.service") {
            return Err(ended::FAILED);
        }
        h.say(format!("firewalld is on. Its zone: {}", h.default_zone()));
        fail2ban_again(h)?;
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
        found if is_for_another(words, found.kind) => h.end(ended::FAILED, ANOTHER),
        Found { kind: Kind::Nft, .. } => nft::preview(h, words, asked.as_ref()),
        Found { kind: Kind::Iptables, iptables: Some(now), .. } => iptables::preview(h, &now, words, asked.as_ref()),
        _ => h.end(ended::FAILED, ANOTHER),
    }
}

const ANOTHER: &str = "Another firewall has taken over. Look at the list again.";

/// What only nftables or only iptables has begins with its name. Without the password, the window can't always tell which of the two it is.
fn is_for_another(words: &[&str], kind: Kind) -> bool {
    match words {
        ["nft", ..] => kind != Kind::Nft,
        ["iptables", ..] => kind != Kind::Iptables,
        _ => false,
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
    if is_for_another(words, kind) {
        return h.end(ended::FAILED, ANOTHER);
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
        (Kind::Firewalld, ["off"], _) => off_firewalld(h),
        (Kind::Firewalld, _, _) => zones(h, words),
        _ => h.end(WRONG, "Unknown action."),
    }
}

// ---------- ufw ----------

/// The first rule that fits is the one that counts. So what is to be blocked goes to the front, and what is let in goes in front of a rule that would
/// already decide about it.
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
        What::All => vec![(whole(vec![], None), None)],
        What::App(name) => vec![(whole(vec!["app".into(), name.clone()], None), Some(ports_of_app(h, name)))],
        What::Ports(all) => {
            let rule = |p: &Port| whole(vec!["port".into(), p.ports.replace('-', ":")], Some(p.protocol));
            all.iter().map(|p| (rule(p), Some(ports_of(&format!("{}/{}", p.ports.replace('-', ":"), p.protocol)).unwrap_or_default()))).collect()
        }
        What::Service(_) => return h.end(WRONG, "Refused: that isn't a port."),
    };
    rules.iter().try_for_each(|(rule, ports)| add_ufw_rule(h, wish, rule, ports.as_deref()))
}

/// ports: None for all.
fn add_ufw_rule(h: &Helper, wish: &Wish, rule: &[String], ports: Option<&[Span]>) -> Step {
    // ufw knows only one rule for the same thing, whether it lets in or blocks. It leaves that one where it is, and still ends well
    let tell = |words: &[&str], rule: &[String]| {
        let cmd: Vec<&str> = ["ufw"].iter().chain(words).copied().chain(rule.iter().map(String::as_str)).collect();
        let said = h.ask_how(&cmd, How { join: true, ..How::default() });
        h.shown(&said);
        said
    };
    for again in [false, true] {
        let place = if ["deny", "reject"].contains(&wish.how) { front(h, wish.who.map(|(_, kind)| kind)) } else { ahead(h, wish, ports) };
        let said = tell(&place.iter().map(String::as_str).collect::<Vec<_>>(), rule);
        if !said.worked() {
            return Err(ended::FAILED);
        }
        if !said.text().contains("Skipping inserting existing rule") {
            return Ok(());
        }
        if !again {
            for how in ["allow", "limit", "deny", "reject"] {
                tell(&["--force", "delete", how], &rule[1..]);
            }
        }
    }
    h.end(ended::FAILED, "ufw has another rule for the same thing. Remove that one first.")
}

/// The first and the last port, and the protocol. None: both.
type Span = (u16, u16, Option<String>);

/// "22/tcp", "80,443/tcp", "5000:5010/udp" or "22". None: that isn't a list of ports.
fn ports_of(text: &str) -> Option<Vec<Span>> {
    let (list, protocol) = text.split_once('/').map_or((text, None), |(list, protocol)| (list, Some(protocol.to_string())));
    let span = |one: &str| {
        let (first, last) = one.split_once(':').unwrap_or((one, one));
        Some((first.parse().ok()?, last.parse().ok()?, protocol.clone()))
    };
    list.split(',').map(span).collect()
}

/// The ports of a program that ufw knows.
fn ports_of_app(h: &Helper, name: &str) -> Vec<Span> {
    let said = h.ask(&["ufw", "app", "info", name]).text();
    said.lines().skip_while(|line| !line.starts_with("Port")).skip(1).filter_map(|line| ports_of(line.trim())).flatten().collect()
}

/// A numbered rule of ufw.
struct Row {
    number: String,
    /// Such as "22/tcp", "Anywhere" or the name of a program.
    to: String,
    from: String,
    card: Option<String>,
    /// "ALLOW", "LIMIT", "DENY" or "REJECT".
    how: String,
    way: String,
    six: bool,
}

fn row(line: &str) -> Option<Row> {
    let (number, rest) = numbered(line)?;
    let words: Vec<&str> = rest.split_whitespace().take_while(|word| !word.starts_with('#')).collect();
    let at = words.windows(2).position(|two| ["ALLOW", "LIMIT", "DENY", "REJECT"].contains(&two[0]) && ["IN", "OUT", "FWD"].contains(&two[1]))?;
    let side = |words: &[&str]| {
        let all: Vec<&str> =
            words.iter().filter(|word| !["(v6)", "(log)", "(log-all)", "(out)", "(log,", "(log-all,", "out)"].contains(word)).copied().collect();
        match all[..] {
            [ref place @ .., "on", card] => (place.join(" "), Some(card.to_string())),
            _ => (all.join(" "), None),
        }
    };
    let ((to, into), (from, out)) = (side(&words[..at]), side(&words[at + 2..]));
    let six = words.contains(&"(v6)");
    Some(Row { number: number.into(), to, from, card: into.or(out), how: words[at].into(), way: words[at + 1].into(), six })
}

/// The words that put a rule in front of the first one that decides about all of the same for everybody. Behind that one it would never count.
fn ahead(h: &Helper, wish: &Wish, ports: Option<&[Span]>) -> Vec<String> {
    let others: &[&str] = if wish.how == "limit" { &["ALLOW", "DENY", "REJECT"] } else { &["DENY", "REJECT", "LIMIT"] };
    let way = if wish.way == Way::In { "IN" } else { "OUT" };
    let decides = |row: &Row| {
        let place = row.card.is_none() || row.card.as_deref() == wish.card;
        // for what goes out, the address of the others stands in front of the port: "192.0.2.0/24 25/tcp"
        let (first, rest) = row.to.split_once(' ').unwrap_or((&row.to, "Anywhere"));
        let (address, to) = if row.way == "OUT" && family(first).is_some() { (first, rest) } else { ("Anywhere", &row.to[..]) };
        // one for all of these addresses, too
        let covers = |theirs: &str| theirs == "Anywhere" || wish.who.is_some_and(|(who, _)| crew_base::nft::within(who, theirs));
        let about = if row.way == "OUT" { row.from == "Anywhere" && covers(address) } else { covers(&row.from) };
        if !place || !about || row.way != way || !others.contains(&&row.how[..]) {
            return false;
        }
        let (Some(ports), false) = (ports, to == "Anywhere") else { return to == "Anywhere" };
        if matches!(&wish.what, What::App(name) if *name == to) {
            return true;
        }
        let is_app = to.starts_with(|c: char| c.is_alphabetic()) && is_name(to, "", " ._()+/-", 100);
        let theirs = if is_app { ports_of_app(h, to) } else { ports_of(to).unwrap_or_default() };
        let within = |(first, last, protocol): &Span| theirs.iter().any(|(f, l, p)| f <= first && last <= l && (p.is_none() || p == protocol));
        !ports.is_empty() && ports.iter().all(within)
    };
    let text = h.ask(&["ufw", "status", "numbered"]).text();
    let kind = wish.who.map(|(_, kind)| kind);
    let mut rows: Vec<Row> = text.lines().filter_map(row).filter(|row| kind.is_none_or(|kind| row.six == (kind == "ipv6"))).collect();
    rows.sort_by_key(|row| row.six);
    rows.into_iter().find(decides).map_or(vec![], |row| vec!["insert".into(), row.number])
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
    let lets = ["allow", "limit"].contains(&wish.how);
    let zones = match wish.card {
        Some(zone) => vec![zone.to_string()],
        None => {
            let mut zones = active_zones(&h.ask(&["firewall-cmd", "--get-active-zones"]).text());
            zones.retain(|zone| !OF_PROGRAMS.iter().any(|name| zone.starts_with(name)) && !(lets && ON_PURPOSE.contains(&zone.as_str())));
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
    let mut gone = vec![];
    for zone in &zones {
        for kept in [false, true].into_iter().filter(|kept| wish.kept || !kept) {
            let rich = h.ask(&firewall_cmd(kept, &[&format!("--zone={zone}"), "--list-rich-rules"])).text();
            let wanted = if rich.trim().is_empty() { vec![] } else { wanted_ports(h, wish, kept) };
            for rule in rich.lines().map(str::trim) {
                if !lets {
                    if comes_first(rule, wish, &wanted, |service| ports_of_service(h, service, kept)) {
                        let text = format!(
                            "Refused: a rule of the zone {zone} lets this in, and its priority puts it before the ones that block. Remove it first: {rule}"
                        );
                        return h.end(ended::FAILED, text);
                    }
                    continue;
                }
                match rich_about(rule, wish, &wanted, |service| ports_of_service(h, service, kept)) {
                    Some(Rich::Blocks) => {
                        let text = format!(
                            "Refused: a rule of the zone {zone} blocks this, and such a rule goes before all that let something in. Remove it first: {rule}"
                        );
                        return h.end(ended::FAILED, text);
                    }
                    Some(Rich::Lets { all: true }) if wish.how == "limit" => gone.push((zone, kept, format!("rich-rule={rule}"))),
                    Some(Rich::Lets { .. }) if wish.how == "limit" => {
                        let text = format!("Refused: a rule of the zone {zone} lets this in without a limit. Remove it first: {rule}");
                        return h.end(ended::FAILED, text);
                    }
                    _ => {}
                }
            }
            if wish.how == "limit" {
                gone.extend(unlimited(h, zone, wish, kept)?.into_iter().map(|rule| (zone, kept, rule)));
            }
        }
    }
    if wish.card.is_none() {
        h.say(format!("Zones: {}", zones.join(", ")));
    }
    for (plain, rich) in parts {
        let rule =
            if wish.how == "allow" && wish.who.is_none() { format!("--add-{plain}") } else { format!("--add-rich-rule=rule{who}{rich} {how}") };
        zones.iter().try_for_each(|zone| h.in_zone(zone, &rule, wish.kept))?;
    }
    for (zone, kept, rule) in gone {
        h.step(&firewall_cmd(kept, &[&format!("--zone={zone}"), &format!("--remove-{rule}")]))?;
    }
    Ok(())
}

fn firewall_cmd<'a>(kept: bool, words: &[&'a str]) -> Vec<&'a str> {
    ["firewall-cmd"].into_iter().chain(kept.then_some("--permanent")).chain(words.iter().copied()).collect()
}

/// The first and the last port of "22/tcp" or "1-2/udp", and the protocol.
fn range(text: &str) -> Option<(u16, u16, &str)> {
    let (ports, protocol) = text.split_once('/')?;
    let (first, last) = ports.split_once('-').unwrap_or((ports, ports));
    Some((first.parse().ok()?, last.parse().ok()?, protocol))
}

/// What a rich rule does.
enum Rich {
    /// all: it lets nothing else in, and nobody else.
    Lets {
        all: bool,
    },
    Blocks,
}

/// The ports of a service, as "22/tcp". It can bring other services along.
fn ports_of_service(h: &Helper, service: &str, kept: bool) -> Vec<String> {
    let (mut names, mut ports, mut at) = (vec![service.to_string()], vec![], 0);
    while let Some(name) = names.get(at).cloned() {
        at += 1;
        let said = h.ask(&firewall_cmd(kept, &[&format!("--info-service={name}")])).lines();
        let words = |of: &str| said.iter().find_map(|line| line.trim().strip_prefix(of)).unwrap_or_default().split_whitespace();
        ports.extend(words("ports:").map(String::from));
        let more: Vec<String> = words("includes:").filter(|name| !names.iter().any(|one| one == name)).map(String::from).collect();
        names.extend(more);
    }
    ports
}

/// The ports that the user wants to let in.
fn wanted_ports(h: &Helper, wish: &Wish, kept: bool) -> Vec<String> {
    match &wish.what {
        What::Ports(all) => all.iter().map(|Port { protocol, ports }| format!("{ports}/{protocol}")).collect(),
        What::Service(name) => ports_of_service(h, name, kept),
        What::All | What::App(_) => vec![],
    }
}

type Range<'a> = (u16, u16, &'a str);

fn is_within(one: &Range, all: &[Range]) -> bool {
    all.iter().any(|other| one.2 == other.2 && other.0 <= one.0 && one.1 <= other.1)
}

fn meets(one: &Range, all: &[Range]) -> bool {
    all.iter().any(|other| one.2 == other.2 && one.0 <= other.1 && other.0 <= one.1)
}

fn ranges(ports: &[String]) -> Vec<Range<'_>> {
    ports.iter().filter_map(|port| range(port)).collect()
}

/// What a rich rule writes into the logs: "log prefix="ssh" level="notice" limit value="1/m" accept" leaves "accept".
fn without_log(mut rest: &str) -> &str {
    while let Some(more) = ["log", "nflog", "audit"].iter().find_map(|word| rest.strip_prefix(word)) {
        rest = more.trim_start();
        let names = ["prefix", "level", "group", "queue-size", "limit value"];
        while let Some((_, more)) = names.iter().find_map(|name| rest.strip_prefix(name)?.strip_prefix("=\"")?.split_once('"')) {
            rest = more.trim_start();
        }
    }
    rest
}

/// The words of a rich rule: "rule family="ipv4" source address="192.0.2.0/24" port port="22" protocol="tcp" accept".
struct Written<'a> {
    place: i32,
    kind: Option<String>,
    from: Option<String>,
    service: Option<String>,
    /// "22/tcp"
    port: Option<String>,
    /// What it does, and what the app doesn't know.
    does: &'a str,
}

fn written(rule: &str) -> Option<Written<'_>> {
    let mut rest = rule.strip_prefix("rule")?.trim();
    let mut take = |name: &str| {
        let (value, more) = rest.strip_prefix(name)?.strip_prefix("=\"")?.split_once('"')?;
        rest = more.trim_start();
        Some(value.to_string())
    };
    let place = take("priority").and_then(|n| n.parse::<i32>().ok()).unwrap_or(0);
    let kind = take("family");
    let from = take("source address");
    let service = take("service name");
    let port = take("port port").zip(take("protocol")).map(|(port, protocol)| format!("{port}/{protocol}"));
    Some(Written { place, kind, from, service, port, does: without_log(rest) })
}

/// Does this rule let something in that the user wants to block, before any other one is asked? wanted: the ports of the wish.
fn comes_first(rule: &str, wish: &Wish, wanted: &[String], ports_of: impl Fn(&str) -> Vec<String>) -> bool {
    let Some(Written { place, kind, from, service, port, does }) = written(rule) else { return false };
    let of_them = |from: &String| wish.who.is_none_or(|(who, _)| crew_base::nft::meet(who, from));
    if place >= 0
        || !does.starts_with("accept")
        || !kind.is_none_or(|kind| wish.who.is_none_or(|(_, who)| who == kind))
        || !from.as_ref().is_none_or(of_them)
    {
        return false;
    }
    let theirs = service.as_ref().map_or_else(|| port.clone().into_iter().collect(), |name| ports_of(name));
    matches!(&wish.what, What::Service(name) if service.as_deref() == Some(name))
        || matches!(wish.what, What::All)
        || service.is_none() && port.is_none()
        || ranges(&theirs).iter().any(|one| meets(one, &ranges(wanted)))
}

/// Does this rich rule decide about something that the user wants to let in? One with something else in it is passed over: it can be about less. A
/// service can stand there under its name or with its ports. wanted: the ports of the wish.
fn rich_about(rule: &str, wish: &Wish, wanted: &[String], ports_of: impl Fn(&str) -> Vec<String>) -> Option<Rich> {
    let Written { place, kind, from, service, port, does } = written(rule)?;
    let lets = match does {
        "accept" => true,
        _ if does == "drop" || does == "reject" || does.starts_with("reject type") && !does.contains(" limit ") => false,
        _ => return None,
    };
    let who = wish.who.map(|(who, _)| who);
    // one that blocks and comes behind the plain rules leaves in what they let in
    if !lets && place > 0
        || !kind.as_ref().is_none_or(|kind| wish.who.is_none_or(|(_, who)| who == kind))
        || !from.as_ref().is_none_or(|from| who.is_some_and(|who| crew_base::nft::within(who, from)))
    {
        return None;
    }
    let same_name = matches!(&wish.what, What::Service(name) if service.as_deref() == Some(name));
    let every_port = service.is_none() && port.is_none();
    let theirs = service.as_ref().map_or_else(|| port.into_iter().collect(), |name| ports_of(name));
    let (its, wanted) = (ranges(&theirs), ranges(wanted));
    if !lets {
        return (same_name || every_port || wanted.iter().any(|one| is_within(one, &its))).then_some(Rich::Blocks);
    }
    let nothing_else = same_name || !its.is_empty() && its.iter().all(|one| is_within(one, &wanted));
    let all = nothing_else && from.as_deref() == who && (kind.is_none() || who.is_some());
    (same_name || every_port || its.iter().any(|one| meets(one, &wanted))).then_some(Rich::Lets { all })
}

/// The plain rules of a zone that let the same in as often as it likes, such as "service=ssh" for port 22. They have to go, or a limit does nothing.
fn unlimited(h: &Helper, zone: &str, wish: &Wish, kept: bool) -> Result<Vec<String>, i32> {
    let place = format!("--zone={zone}");
    let wanted = wanted_ports(h, wish, kept);
    let wanted = ranges(&wanted);
    let mut found = vec![];
    for port in h.ask(&firewall_cmd(kept, &[&place, "--list-ports"])).word().split_whitespace() {
        let Some(its) = range(port) else { continue };
        if is_within(&its, &wanted) {
            found.push(format!("port={port}"));
        } else if meets(&its, &wanted) {
            let text = format!(
                "Refused: the rule for the ports {port} of the zone {zone} lets this in without a limit, and other ports, too. Remove that rule first."
            );
            return h.end(ended::FAILED, text);
        }
    }
    for service in h.ask(&firewall_cmd(kept, &[&place, "--list-services"])).word().split_whitespace() {
        let ports = ports_of_service(h, service, kept);
        let its = ranges(&ports);
        if matches!(wish.what, What::Service(name) if name == service) || !its.is_empty() && its.iter().all(|one| is_within(one, &wanted)) {
            found.push(format!("service={service}"));
        } else if its.iter().any(|one| meets(one, &wanted)) {
            let text = format!(
                "Refused: the service {service} of the zone {zone} lets this in without a limit, and other ports, too. Remove that rule first."
            );
            return h.end(ended::FAILED, text);
        }
    }
    if wish.who.is_some() && !found.is_empty() {
        let text = format!(
            "Refused: the zone {zone} already lets this in from everywhere, without a limit, so one for a few addresses would change nothing. Leave the field for the addresses empty, or remove that rule first."
        );
        return h.end(ended::FAILED, text);
    }
    Ok(found)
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
        let (zone, there) = (format!("--zone={}", words[0]), rule.replacen("--remove-", "--query-", 1));
        // it can be there only now, or only from the next start on. NO: it isn't there
        const NO: i32 = 1;
        let goes = |kept: bool| h.run(&firewall_cmd(kept, &[&zone, &rule])) || h.ask(&firewall_cmd(kept, &[&zone, &there])).code == NO;
        let (forever, now) = (goes(true), goes(false));
        match (forever, now) {
            (true, true) => Ok(()),
            (false, true) => h.end(ended::FAILED, "It only went for now: firewalld still has this rule for the next start of the PC."),
            (true, false) => h.end(ended::FAILED, "It only goes with the next start of the PC: until then, firewalld still has this rule."),
            (false, false) => Err(ended::FAILED),
        }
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
        ["keep"] => {
            let blocks = of_fail2ban(h);
            h.step(&["firewall-cmd", "--runtime-to-permanent"])?;
            // fail2ban would only take them back for now, and nobody else ever
            let stays = |(zone, rule): &&(String, String)| {
                !h.run(&["firewall-cmd", "--permanent", &format!("--zone={zone}"), &format!("--remove-rich-rule={rule}")])
            };
            if blocks.iter().filter(stays).count() > 0 {
                return h.end(ended::PARTLY, "Addresses that fail2ban blocks for a while are blocked for good now. Remove those rules in the list.");
            }
            if !blocks.is_empty() {
                h.say("The addresses that fail2ban blocks now aren't among them: it takes care of those itself.");
            }
            Ok(())
        }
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
             --get-*|*--list-all-zones) echo \"SHOW $*\" ;; '--zone=home --list-rich-rules') echo 'rule family=\"ipv4\" source address=\"192.168.0.0/16\" accept' ;; \
             '--permanent --zone=home --list-forward-ports') echo port=80:proto=tcp:toport=81:toaddr= ;; \
             *--list-services) echo 'ssh samba' ;; '--zone=home --list-ports') echo '8000-8010/tcp 9005/tcp 9000-9100/udp' ;; *--list-*) ;; *--info-service=ssh) printf 'ssh\\n  ports: 22/tcp\\n  protocols: \\n' ;; \
             *--info-service=samba) printf 'samba\\n  ports: 139/tcp 445/tcp\\n  includes: samba-client\\n' ;; \
             *--info-service=samba-client) printf 'samba-client\\n  ports: 137/udp 138/udp\\n  includes: samba\\n' ;; *--info-*) ;; \
             *--query-*) exit 1 ;; *) echo \"DID $*\" ;; esac",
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
        let others = "case \"$*\" in *tables*|*netfilter*|*shorewall*|is-enabled*) exit 3 ;; cat*|is-active*) ;; *) echo \"DID $*\" ;; esac";
        b.program("systemctl", others);
        b.program("ufw", "[ \"$1\" = status ] && echo 'Status: active' || echo \"UFW $*\"");
        assert_eq!(does(&b, "firewall-on"), (Ok(()), "UFW --force enable\nufw is on.\n".into()));
        std::fs::create_dir_all(b.pc.path("/run/systemd/system")).unwrap();
        assert_eq!(does(&b, "firewall-on"), (Ok(()), "UFW --force enable\nDID enable --now ufw.service\nufw is on.\n".into()));
        firewalld(&b);
        assert_eq!(does(&b, "firewall-on"), (Ok(()), "DID enable --now firewalld.service\nfirewalld is on. Its zone: public\n".into()));
        // with both here, the one that has settings, but never two of them
        b.pc.put("/etc/ufw/ufw.conf", "");
        let (end, said) = does(&b, "firewall-on");
        assert!(end == Err(ended::FAILED) && said.starts_with("Refused: firewalld is on already"), "{said}");
        b.program("firewall-cmd", "exit 252");
        assert_eq!(does(&b, "firewall-on"), (Ok(()), "UFW --force enable\nDID enable --now ufw.service\nufw is on.\n".into()));
        b.program("systemctl", "case \"$*\" in *tables*|*netfilter*|*shorewall*|is-enabled*) exit 3 ;; enable*) exit 1 ;; esac");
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
            ("limit in tcp:22 10.0.0.0/8 eth0", "insert 1 limit in on eth0 proto tcp from 10.0.0.0/8 to any port 22"),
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
    fn a_rule_for_ufw_goes_where_it_counts() {
        let b = Bench::new();
        let rows = |rows: &str| {
            b.pc.put("/rows", format!("Status: active\n\n{rows}"));
            let rows = b.pc.path("/rows").display().to_string();
            b.program(
                "ufw",
                &format!(
                    "case \"$*\" in status*) /bin/cat {rows} ;; --version) echo 'ufw 0.36.2' ;; \
                     'app info OpenSSH') printf 'Profile: OpenSSH\\nTitle: x\\n\\nPort:\\n  22/tcp\\n' ;; \
                     'app info Many') printf 'Ports:\\n  80,443/tcp\\n  137:138/udp\\n' ;; *) echo \"DID $*\" ;; esac"
                ),
            );
        };
        let place = |words: &str| {
            let (end, said) = does(&b, &format!("firewall rule {words} kept"));
            assert_eq!(end, Ok(()), "{words}: {said}");
            said.lines().next().unwrap().trim_start_matches("DID ").split(" in ").next().unwrap().split(" out ").next().unwrap().to_string()
        };
        rows(
            "[ 1] Anywhere                   DENY IN     192.0.2.7                 \n\
             [ 2] 22                         ALLOW IN    Anywhere                   (log)\n\
             [ 3] 80/tcp on eth0             DENY IN     Anywhere                  \n\
             [ 4] 5000:5010/udp              REJECT IN   Anywhere                   # not 7000\n\
             [ 5] 25/tcp                     DENY OUT    Anywhere                   (out)\n\
             [ 6] 22 (v6)                    ALLOW IN    Anywhere (v6)             \n\
             [ 7] 443/tcp (v6)               DENY IN     Anywhere (v6)             \n\
             [ 8] 631/tcp                    LIMIT IN    192.168.0.0/16            \n",
        );
        for (words, first) in [
            ("allow in tcp:631 192.168.1.5 any", "insert 8 allow"), // one that only counts how often decides, too
            ("limit in tcp:631 192.168.1.5 any", "limit"),
            ("limit in tcp:22 any any", "insert 2 limit"),
            ("limit in tcp:22 2001:db8::/64 any", "insert 6 limit"),
            ("allow in tcp:22 10.0.0.0/8 any", "allow"),
            ("allow in tcp:80 any any", "allow"),
            ("allow in tcp:80 any eth0", "insert 3 allow"),
            ("allow in udp:5001-5002 any any", "insert 4 allow"),
            ("allow in udp:5001-5011 any any", "allow"),
            ("allow in tcp:5001 any any", "allow"),
            ("allow out tcp:25 192.0.2.9 any", "insert 5 allow"),
            ("allow in tcp:25 any any", "allow"),
            ("allow in tcp:443 any any", "insert 7 allow"),
            ("allow in any 10.0.0.1 any", "allow"),
            ("limit in app=T3BlblNTSA== any any", "insert 2 limit"),
            ("allow in tcp:22 192.0.2.7 any", "insert 1 allow"),
            ("allow in tcp:22 192.0.2.0/24 any", "allow"),
        ] {
            assert_eq!(place(words), first, "{words}");
        }
        rows(
            "[ 1] 192.0.2.0/24               DENY OUT    Anywhere                   (out)\n[ 2] 10.0.0.0/8 25/tcp          REJECT OUT  Anywhere                   (out)\n",
        );
        for (words, first) in [
            ("allow out tcp:443 192.0.2.7 any", "insert 1 allow"),
            ("allow out tcp:443 198.51.100.7 any", "allow"),
            ("allow out tcp:443 any any", "allow"),
            ("allow out tcp:25 10.1.0.0/16 any", "insert 2 allow"),
            ("allow out tcp:26 10.1.0.0/16 any", "allow"),
        ] {
            assert_eq!(place(words), first, "{words}");
        }
        rows("[ 1] 22/tcp                     ALLOW IN    192.168.1.0/24\n[ 2] 3389                       DENY IN     192.168.0.0/16\n");
        for (words, first) in [
            ("limit in tcp:22 192.168.1.0/24 any", "insert 1 limit"),
            ("limit in tcp:22 192.168.1.9 any", "insert 1 limit"),
            ("limit in tcp:22 any any", "limit"),
            ("allow in tcp:3389 192.168.1.0/24 any", "insert 2 allow"),
        ] {
            assert_eq!(place(words), first, "{words}");
        }
        rows(
            "[ 1] OpenSSH                    DENY IN     Anywhere\n[ 2] Many                       DENY IN     Anywhere\n[ 3] Anywhere                   DENY IN     Anywhere\n",
        );
        for (words, first) in [
            ("allow in tcp:22 any any", "insert 1 allow"),
            ("allow in udp:137 any any", "insert 2 allow"),
            ("allow in app=TWFueQ== any any", "insert 2 allow"),
            ("allow in udp:22 any any", "insert 3 allow"),
            ("allow in any 10.0.0.1 any", "insert 3 allow"),
        ] {
            assert_eq!(place(words), first, "{words}");
        }
    }

    #[test]
    fn ufw_knows_only_one_rule_for_the_same_thing() {
        let b = Bench::new();
        let script = "case \"$*\" in status) echo 'Status: active' ;; status*) ;; --version) echo 'ufw 0.36.2' ;; *delete*) echo \"DID $*\"; GONE ;; \
                      *) [ -e $0.gone ] && echo \"DID $*\" || echo 'Skipping inserting existing rule' ;; esac";
        b.program("ufw", &script.replace("GONE", ": > $0.gone"));
        let same = "in proto tcp from any to any port 22";
        let gone: String = ["allow", "limit", "deny", "reject"].iter().map(|how| format!("DID --force delete {how} {same}\n")).collect();
        let block = "firewall rule deny in tcp:22 any any kept";
        assert_eq!(does(&b, block), (Ok(()), format!("Skipping inserting existing rule\n{gone}DID prepend deny {same}\n")));
        // one that writes into the log is something else for "delete"
        b.program("ufw", &script.replace("GONE", ":").replace("$0.gone", "/not/there"));
        let (end, said) = does(&b, block);
        assert!(end == Err(ended::FAILED) && said.ends_with("Remove that one first.\n"), "{said}");
        b.program("ufw", "case \"$*\" in status) echo 'Status: active' ;; --version) echo 0.36 ;; *) echo ERROR: no >&2; exit 1 ;; esac");
        assert_eq!(does(&b, block), (Err(ended::FAILED), "ERROR: no\n".into()));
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

    const NFT: &str = "table inet mine { # handle 1\n\tchain input { # handle 1\n\t\ttype filter hook input priority filter; policy drop;\n\t}\n}\n";

    /// Somebody has loaded rules by hand, while the firewall that the app knows is off.
    #[test]
    fn rules_that_nobody_knows_of() {
        let b = Bench::new();
        ufw(&b, "inactive");
        b.pc.put("/live", NFT);
        b.program("nft", &format!("case \"$*\" in *list*) /bin/cat {} ;; esac", b.pc.path("/live").display()));
        assert!(does(&b, "look-firewall").1.contains("@@ strangers\ninet mine\n"));
        let (end, said) = does(&b, "firewall-on");
        assert!(end == Err(ended::FAILED) && !said.contains("DID"), "{said}");
        assert!(said.starts_with("Nothing was changed: rules of nftables are at work already, and they keep things out (inet mine)."), "{said}");
        assert!(does(&b, "firewall-on anyway").1.starts_with("DID --force enable\n"));
        assert_eq!(does(&b, "firewall-on x"), (Err(WRONG), "Unknown action.\n".into()));
        // under a name of iptables as well
        b.pc.put("/live", NFT.replace("inet mine", "ip filter").replace("chain input", "chain INPUT"));
        assert!(does(&b, "look-firewall").1.contains("@@ strangers\nip filter\n"));
        b.pc.put("/live", NFT.replace("policy drop", "policy accept"));
        assert!(!does(&b, "look-firewall").1.contains("@@ strangers"));
        assert!(does(&b, "firewall-on").1.starts_with("DID --force enable\n"));
    }

    /// iptables can't show one of its tables, because nft has something in it. What it does show keeps things out.
    #[test]
    fn iptables_shows_only_a_part() {
        let b = Bench::new();
        ufw(&b, "inactive");
        b.tells(&["iptables-restore"]);
        let shows = |policy: &str| {
            let text = format!("*filter\\n:INPUT {policy} [0:0]\\n:FORWARD ACCEPT [0:0]\\n:OUTPUT ACCEPT [0:0]\\nCOMMIT\\n");
            b.program("iptables-save", &format!("printf \"{text}# Table \\`nat' contains incompatible base-chains, use 'nft' tool.\\n\""));
        };
        shows("DROP");
        let said = does(&b, "look-firewall").1;
        assert!(said.starts_with("@@ kind own on\n"), "{said}");
        let refused = "Refused: a firewall with its own rules is on already (rules of iptables).\n";
        assert_eq!(does(&b, "firewall-on"), (Err(ended::FAILED), refused.into()));
        shows("ACCEPT");
        assert!(does(&b, "look-firewall").1.starts_with("@@ kind ufw off\n"));
    }

    /// Rules in the rich language that already decide about the same.
    #[test]
    fn rich_rules_of_firewalld_that_are_there() {
        let b = Bench::new();
        let with = |rich: &str| {
            let script = "case \"$*\" in --state) ;; --get-active-zones) printf 'home\\n  interfaces: eth0\\n' ;; *--list-rich-rules) echo 'RICH' ;; \
                          *--list-*|*--info-*) ;; *) echo \"DID $*\" ;; esac";
            b.program("firewall-cmd", &script.replace("RICH", rich));
        };
        let own = "rule family=\"ipv4\" source address=\"192.168.1.0/24\" port port=\"3389\" protocol=\"tcp\" accept";
        with(own);
        let limit = "firewall rule limit in tcp:3389 192.168.1.0/24 any now";
        let (end, said) = does(&b, limit);
        assert_eq!(end, Ok(()));
        assert!(
            said.ends_with(&format!("DID --zone=home --add-rich-rule={own} limit value=\"6/m\"\nDID --zone=home --remove-rich-rule={own}\n")),
            "{said}"
        );
        for (there, words, does_it) in [
            (own.replace("192.168.1.0/24", "192.168.0.0/16"), limit, false),
            (own.replace("3389", "3000-4000"), limit, false),
            (own.replace("192.168.1.0/24", "10.0.0.0/8"), limit, true),
            (own.replace("accept", "accept limit value=\"6/m\""), limit, true),
            (own.replace("accept", "drop"), limit, false),
            (own.replace("accept", "reject type=\"tcp-reset\""), "firewall rule allow in tcp:3389 192.168.1.7 any now", false),
            (own.replace("accept", "drop"), "firewall rule allow in tcp:3389 any any now", true),
            (own.replace("accept", "drop"), "firewall rule deny in tcp:3389 192.168.1.7 any now", true),
        ] {
            with(&there);
            let (end, said) = does(&b, words);
            assert_eq!((end.is_ok(), said.contains("DID")), (does_it, does_it), "{there}: {said}");
            assert!(does_it || said.contains(&there), "{said}");
        }
    }

    /// For everybody with one kind of address, with a note in the logs, or with a place in the order.
    #[test]
    fn rich_rules_with_more_in_them() {
        let b = Bench::new();
        let ssh = "port port=\"22\" protocol=\"tcp\"";
        for (there, wish, does_it) in [
            (format!("rule family=\"ipv4\" {ssh} accept"), "limit", false),
            (format!("rule family=\"ipv6\" {ssh} drop"), "allow", false),
            (format!("rule {ssh} log prefix=\"in \" level=\"notice\" limit value=\"1/m\" accept"), "limit", true),
            (format!("rule {ssh} nflog group=\"2\" audit limit value=\"1/m\" drop"), "allow", false),
            (format!("rule priority=\"-5\" {ssh} reject"), "allow", false),
            (format!("rule priority=\"5\" {ssh} accept"), "limit", true),
            // it comes behind all that let something in, or it has a limit of its own
            (format!("rule priority=\"5\" {ssh} drop"), "allow", true),
            (format!("rule family=\"ipv4\" {ssh} log accept limit value=\"3/m\""), "limit", true),
            (format!("rule family=\"ipv4\" {ssh} mark set=\"7\""), "limit", true),
        ] {
            let script = "case \"$*\" in --state) ;; --get-active-zones) printf 'home\\n  interfaces: eth0\\n' ;; *--list-rich-rules) echo 'RICH' ;; \
                          *--list-*|*--info-*) ;; *) echo \"DID $*\" ;; esac";
            b.program("firewall-cmd", &script.replace("RICH", &there));
            let (end, said) = does(&b, &format!("firewall rule {wish} in tcp:22 any any now"));
            assert_eq!((end.is_ok(), said.contains("DID")), (does_it, does_it), "{there}: {said}");
            // the limit takes the place of the same rule without one
            let goes = wish == "limit" && does_it && there.ends_with(" accept");
            assert_eq!((said.contains(&there), said.contains("--remove-rich-rule")), (!does_it || goes, goes), "{said}");
        }
    }

    /// A rule that is asked before the ones that block lets it in all the same.
    #[test]
    fn a_rich_rule_that_comes_before_the_block() {
        let b = Bench::new();
        let ssh = "port port=\"22\" protocol=\"tcp\"";
        for (there, wish, does_it) in [
            (format!("rule priority=\"-5\" {ssh} accept"), "deny in tcp:22 any any", false),
            (format!("rule priority=\"-5\" {ssh} log accept limit value=\"3/m\""), "reject in tcp:20-30 any any", false),
            ("rule priority=\"-1\" family=\"ipv4\" source address=\"192.0.2.0/24\" accept".into(), "deny in tcp:22 192.0.2.7 any", false),
            ("rule priority=\"-1\" family=\"ipv4\" source address=\"192.0.2.7\" accept".into(), "deny in any 192.0.2.0/24 any", false),
            ("rule priority=\"-1\" service name=\"ssh\" accept".into(), "deny in tcp:22 any any", false),
            ("rule priority=\"-1\" service name=\"ssh\" accept".into(), "deny in service=ssh any any", false),
            // about something else, or asked only after the ones that block
            ("rule priority=\"-1\" service name=\"ssh\" accept".into(), "deny in tcp:23 any any", true),
            ("rule priority=\"-1\" family=\"ipv6\" accept".into(), "deny in tcp:22 192.0.2.7 any", true),
            ("rule priority=\"-1\" family=\"ipv4\" source address=\"198.51.100.0/24\" accept".into(), "deny in tcp:22 192.0.2.7 any", true),
            (format!("rule priority=\"-5\" {ssh} drop"), "reject in tcp:22 any any", true),
            (format!("rule {ssh} accept"), "deny in tcp:22 any any", true),
        ] {
            let script = "case \"$*\" in --state) ;; --get-active-zones) printf 'home\n  interfaces: eth0\n' ;; *--list-rich-rules) echo 'RICH' ;; \
                          *=ssh) printf 'ssh\n  ports: 22/tcp\n' ;; *--list-*|*--info-*) ;; *) echo \"DID $*\" ;; esac";
            b.program("firewall-cmd", &script.replace("RICH", &there));
            let (end, said) = does(&b, &format!("firewall rule {wish} now"));
            assert_eq!((end.is_ok(), said.contains("DID"), said.contains(&there)), (does_it, does_it, !does_it), "{there}, {wish}: {said}");
        }
    }

    /// A service is the same as its ports.
    #[test]
    fn rich_rules_under_another_name() {
        let b = Bench::new();
        let with = |rich: &str| {
            let script = "case \"$*\" in --state) ;; --get-active-zones) printf 'home\\n  interfaces: eth0\\n' ;; *--list-rich-rules) echo 'RICH' ;; \
                          *=http) printf 'http\\n  ports: 80/tcp\\n' ;; *=ssh) printf 'ssh\\n  ports: 22/tcp\\n' ;; \
                          *=samba) printf 'samba\\n  ports: 139/tcp 445/tcp\\n' ;; *--list-*|*--info-*) ;; *) echo \"DID $*\" ;; esac";
            b.program("firewall-cmd", &script.replace("RICH", rich));
        };
        let of = |what: &str, does: &str| format!("rule family=\"ipv4\" source address=\"192.168.1.0/24\" {what} {does}");
        let port = |port: &str| format!("port port=\"{port}\" protocol=\"tcp\"");
        let service = |name: &str| format!("service name=\"{name}\"");
        // it goes, because the limit says all of it
        for (there, words) in [
            (of(&service("http"), "accept"), "limit in tcp:80,tcp:443 192.168.1.0/24"),
            (of(&port("22"), "accept"), "limit in service=ssh 192.168.1.0/24"),
            (of(&port("22"), "accept"), "limit in tcp:20-30 192.168.1.0/24"),
        ] {
            with(&there);
            let (end, said) = does(&b, &format!("firewall rule {words} any now"));
            assert!(end == Ok(()) && said.ends_with(&format!("DID --zone=home --remove-rich-rule={there}\n")), "{there}: {said}");
        }
        for (there, words, does_it) in [
            // it lets in more than that, or more people
            (of(&service("samba"), "accept"), "limit in tcp:445 192.168.1.0/24", false),
            (of(&service("ssh"), "accept"), "limit in tcp:22 192.168.1.7", false),
            (of(&service("ssh"), "drop"), "allow in tcp:22 192.168.1.0/24", false),
            (of(&port("22"), "drop"), "allow in service=ssh 192.168.1.7", false),
            (of(&service("ssh"), "drop"), "allow in tcp:80 192.168.1.0/24", true),
            (of(&service("ssh"), "accept"), "limit in tcp:80 192.168.1.0/24", true),
            (of(&service("unknown"), "drop"), "allow in service=unknown 192.168.1.0/24", false),
        ] {
            with(&there);
            let (end, said) = does(&b, &format!("firewall rule {words} any now"));
            assert_eq!((end.is_ok(), said.contains("DID")), (does_it, does_it), "{there}, {words}: {said}");
        }
    }

    /// Its file can't be written, or it doesn't let the rule go.
    #[test]
    fn a_rule_that_only_goes_on_one_side() {
        let b = Bench::new();
        let with = |fails: &str, code: i32| {
            let script = format!(
                "case \"$*\" in --state) ;; {fails}--zone=home\\ --remove-*) echo no >&2; exit 5 ;; *--query-*) exit {code} ;; *) echo \"DID $*\" ;; esac"
            );
            b.program("firewall-cmd", &script);
            does(&b, "firewall remove home service ssh")
        };
        let (end, said) = with("--permanent\\ ", 0);
        assert!(end == Err(ended::FAILED) && said.ends_with("firewalld still has this rule for the next start of the PC.\n"), "{said}");
        let (end, said) = with("", 0);
        assert!(end == Err(ended::FAILED) && said.ends_with("until then, firewalld still has this rule.\n"), "{said}");
        // it wasn't there
        assert_eq!(with("--permanent\\ ", 1).0, Ok(()));
        assert_eq!(with("*", 252).0, Err(ended::FAILED));
    }

    #[test]
    fn rules_for_firewalld() {
        let b = Bench::new();
        firewalld(&b);
        let add = |words: &str| {
            let (end, said) = does(&b, &format!("firewall rule {words}"));
            (end, said.trim_start_matches("Zones: home\n").to_string())
        };
        assert_eq!(add("allow in tcp:80,udp:1-2 any any kept"), (Ok(()), both("home", "--add-port=80/tcp") + &both("home", "--add-port=1-2/udp")));
        assert_eq!(add("allow in service=http any work now"), (Ok(()), "DID --zone=work --add-service=http\n".into()));
        let rich = |rule: &str| both("home", &format!("--add-rich-rule=rule {rule}"));
        let rule = "family=\"ipv6\" source address=\"fe80::/10\" port port=\"80\" protocol=\"tcp\" accept";
        assert_eq!(add("allow in tcp:80 fe80::/10 any kept"), (Ok(()), rich(rule)));
        // what is let in stays out of the zone where everything gets in. What is blocked is blocked there, too
        let everywhere = |rule: &str| format!("Zones: home, trusted\n{}{}", both("home", rule), both("trusted", rule));
        let deny = "--add-rich-rule=rule family=\"ipv4\" source address=\"192.0.2.7\" drop";
        assert_eq!(add("deny in any 192.0.2.7 any kept"), (Ok(()), everywhere(deny)));
        assert_eq!(add("reject in service=http any any kept"), (Ok(()), everywhere("--add-rich-rule=rule service name=\"http\" reject")));
        // the plain rule goes, or it would still let everything in
        let limit = rich("service name=\"ssh\" accept limit value=\"6/m\"");
        let gone = "DID --zone=home --remove-service=ssh\nDID --permanent --zone=home --remove-service=ssh\n";
        assert_eq!(add("limit in service=ssh any any kept"), (Ok(()), limit + gone));
        // a service that is open has the same port
        let limit = rich("port port=\"22\" protocol=\"tcp\" accept limit value=\"6/m\"");
        assert_eq!(add("limit in tcp:22 any any kept"), (Ok(()), limit + gone));
        let limit = "DID --zone=home --add-rich-rule=rule port port=\"8000-8010\" protocol=\"tcp\" accept limit value=\"6/m\"\n";
        assert_eq!(add("limit in tcp:8000-8010 any any now"), (Ok(()), format!("{limit}DID --zone=home --remove-port=8000-8010/tcp\n")));
        // also when only a part of them is open
        let limit = "DID --zone=home --add-rich-rule=rule port port=\"9000-9010\" protocol=\"tcp\" accept limit value=\"6/m\"\n";
        assert_eq!(add("limit in tcp:9000-9010 any any now"), (Ok(()), format!("{limit}DID --zone=home --remove-port=9005/tcp\n")));
        for (words, why) in [
            ("limit in tcp:445 any any kept", "the service samba of the zone home lets this in without a limit, and other ports, too"),
            ("limit in udp:137 any any kept", "the service samba of the zone home lets this in without a limit, and other ports, too"),
            (
                "limit in tcp:8005 any any now",
                "the rule for the ports 8000-8010/tcp of the zone home lets this in without a limit, and other ports, too",
            ),
            ("limit in tcp:22 fe80::/10 any kept", "already lets this in from everywhere"),
            (
                "limit in tcp:22 192.168.1.0/24 any kept",
                "lets this in without a limit. Remove it first: rule family=\"ipv4\" source address=\"192.168.0.0/16\" accept",
            ),
        ] {
            let (end, said) = add(words);
            assert!(end == Err(ended::FAILED) && said.contains(why) && !said.contains("DID"), "{said}");
        }
        for words in ["allow out tcp:80 any any kept", "allow in app=TmdpbnggRnVsbA== any any kept", "limit in any 10.0.0.1 any kept"] {
            assert_eq!((add(words).0, b.said()), (Err(WRONG), String::new()), "{words}");
        }
        b.program(
            "firewall-cmd",
            "case \"$*\" in --state) ;; --get-active-zones) echo docker ;; --get-default-zone) echo work ;; *) echo \"DID $*\"; exit 1 ;; esac",
        );
        assert_eq!(add("allow in tcp:80 any any kept"), (Err(ended::FAILED), "Zones: work\nDID --permanent --zone=work --add-port=80/tcp\n".into()));
    }

    #[test]
    fn another_one_comes_with_the_next_start() {
        let b = Bench::new();
        std::fs::create_dir_all(b.pc.path("/run/systemd/system")).unwrap();
        let on = |enabled: &str| {
            let show = "ExecStart={ path=/usr/sbin/nft ; argv[]=/usr/sbin/nft -f /etc/nftables.conf ; }";
            let text =
                format!("case \"$*\" in 'is-enabled --quiet {enabled}') ;; is-*) exit 1 ;; show*) echo '{show}' ;; *) echo \"DID $*\" ;; esac");
            b.program("systemctl", &text);
        };
        b.pc.put("/etc/nftables.conf", "flush ruleset\n");
        b.tells(&["nft"]);
        ufw(&b, "inactive");
        for (unit, name) in [("firewalld.service", "firewalld"), ("shorewall.service", "shorewall"), ("nftables.service", "nftables")] {
            on(unit);
            let (end, said) = does(&b, "firewall-on");
            assert_eq!(end, Err(ended::FAILED), "{said}");
            assert!(said.ends_with(&format!("{}\n", two(name))) && !said.contains("enable\n"), "{said}");
        }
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
        let rich = "rule family=\"ipv4\" source address=\"192.168.0.0/16\" accept";
        for (words, rule) in [
            ("service ssh", "service=ssh"),
            ("port 80-90/tcp", "port=80-90/tcp"),
            ("protocol gre", "protocol=gre"),
            ("source-port 5/udp", "source-port=5/udp"),
            ("icmp-block echo-request", "icmp-block=echo-request"),
            ("source 2001:db8::/32", "source=2001:db8::/32"),
            ("card enp3s0", "interface=enp3s0"),
            ("masquerade", "masquerade"),
            (&format!("rich {}", mark(rich)), &format!("rich-rule={rich}")),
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

    const ALL: &str = "FedoraWorkstation (default, active)\n  services: ssh\n  rich rules: \n";
    const BANNED: &str =
        "rule family=\"ipv4\" source address=\"203.0.113.9\" port port=\"ssh\" protocol=\"tcp\" reject type=\"icmp-port-unreachable\"";

    /// fail2ban blocks one address through firewalld, in this zone. The user blocks another one for now.
    fn with_fail2ban(zone: &str) -> Bench {
        let b = Bench::new();
        let own = "rule family=\"ipv4\" source address=\"203.0.113.5\" drop";
        let now = match zone {
            "public" => format!("{ALL}\t{own}\npublic\n  rich rules: \n\t{BANNED}\n"),
            _ => format!("{ALL}\t{own}\n\t{BANNED}\n"),
        };
        b.program(
            "firewall-cmd",
            &format!(
                "case \"$*\" in --state) ;; --get-default-zone) echo FedoraWorkstation ;; --get-active-zones) printf 'FedoraWorkstation\\n  interfaces: eth0\\n' ;;
--list-all-zones) /bin/cat <<'E'\n{now}\nE\n;; '--permanent --list-all-zones') /bin/cat <<'E'\n{ALL}\nE\n;; *) echo \"DID $*\" ;; esac"
            ),
        );
        b.program(
            "fail2ban-client",
            "case \"$*\" in banned) echo \"[{'sshd': ['203.0.113.9']}, {'ftp': []}]\" ;; status) printf '`- Jail list:\\tsshd, ftp\\n' ;; \
             'get sshd actions') printf 'The jail sshd has the following actions:\\nfirewallcmd-rich-rules\\n' ;; \
             'get ftp actions') printf 'The jail ftp has the following actions:\\nnftables-multiport\\n' ;; *) echo \"RAN $*\" ;; esac",
        );
        b
    }

    /// What fail2ban blocks for ten minutes must not become a rule for good, and firewalld must not forget it.
    #[test]
    fn blocks_of_fail2ban_stay_its_own() {
        let b = with_fail2ban("");
        let gone = format!("DID --permanent --zone=FedoraWorkstation --remove-rich-rule={BANNED}\n");
        let (end, said) = does(&b, "firewall keep");
        assert_eq!(end, Ok(()));
        assert!(said.starts_with(&format!("DID --runtime-to-permanent\n{gone}")) && said.contains("takes care of those itself"), "{said}");
        for action in ["forget", "new-zone x"] {
            let (end, said) = does(&b, &format!("firewall {action}"));
            assert!(end == Ok(()) && said.ends_with("DID --reload\nRAN reload --restart sshd\n"), "{said}");
        }
        assert!(does(&b, "look-firewall").1.contains(&format!("@@ banned\nFedoraWorkstation\t{BANNED}\n@@")));
        assert!(!does(&b, "look-bans").1.contains("@@ idle"));
        assert!(does(&with_fail2ban("public"), "look-bans").1.contains("@@ idle public\n"));
    }

    /// systemd stops fail2ban together with firewalld, and never starts the two together.
    #[test]
    fn fail2ban_goes_and_comes_with_it() {
        let b = with_fail2ban("");
        let systemctl = "u=$0.fail2ban; case \"$*\" in 'is-active --quiet fail2ban.service'|'is-active fail2ban.service') [ -e $u ] ;; \
             'disable --now firewalld.service') echo \"DID $*\"; /bin/rm -f $u ;; 'start fail2ban.service') echo \"DID $*\"; : > $u ;; \
             'is-enabled --quiet fail2ban.service'|'is-enabled fail2ban.service') ;; is-enabled*) exit 1 ;; *) ;; esac";
        b.program("systemctl", systemctl);
        b.pc.put("/run/systemd/system/x", "");
        let mut h = b.helper();
        assert_eq!(h.act("firewall off"), Ok(()));
        assert!(!b.said().contains("fail2ban"), "it didn't run");
        h.run(&["systemctl", "start", "fail2ban.service"]);
        b.said();
        assert_eq!(h.act("firewall off"), Ok(()));
        assert!(b.said().contains("is started again when you turn firewalld on here"));
        assert_eq!(h.act("firewall-on"), Ok(()));
        assert!(b.said().ends_with("It is started, too.\nDID start fail2ban.service\n"));
        // one that blocks in another way doesn't need firewalld
        b.program("fail2ban-client", "case \"$*\" in status) printf '`- Jail list:\\tsshd\\n' ;; *) ;; esac");
        assert_eq!(h.act("firewall off"), Ok(()));
        assert!(b.said().ends_with("doesn't need firewalld.\nDID start fail2ban.service\n"));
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
            "off now",
            "",
            "reload",
        ] {
            let (end, said) = does(&b, &format!("firewall {words}"));
            assert!(end == Err(WRONG) && !said.contains("DID") && !said.contains("RAN"), "{words}: {said}");
        }
        let another = (Err(ended::FAILED), format!("{ANOTHER}\n"));
        for line in ["firewall nft on", "firewall iptables on", "preview-firewall nft on", "preview-firewall iptables on"] {
            assert_eq!(does(&b, line), another, "{line}");
        }
        ufw(&b, "active");
        std::fs::remove_file(b.bin().join("firewall-cmd")).unwrap();
        assert_eq!(does(&b, "firewall new-zone home").0, Err(WRONG));
        assert_eq!(does(&b, "firewall off"), (Ok(()), "DID --force disable\n".into()));
        assert_eq!(does(&b, "preview-firewall off").0, Err(ended::FAILED));
    }
}
