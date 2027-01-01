// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The rules of the firewall that this PC has: ufw, firewalld, nftables or iptables, whichever is in charge. Rules of Shorewall are only shown.

mod change;
mod iptables;
mod nft;
#[cfg(test)]
mod tests;
pub(crate) mod zones;

use sha2::{Digest, Sha256};

pub use change::*;
pub use zones::{is_zone, zone_note};

use crate::accounts::sections;
use crate::odd;
use crate::pc::Pc;
use crate::security::{self, NoAnswer, Rules};
use crate::text::printable;
use crate::{tr, units};

/// Letters that are shown of a rule.
const LONGEST: usize = 500;
/// A rule can be longer, and what it does stands at its end. The admin helper doesn't take a longer one, either.
const RULE: usize = 1000;

/// The actions that `read` needs, and that turns it off. `repairs::firewall` turns it on, and for nftables and iptables `turn_on` does.
pub const LOOK: &str = "look-firewall";
pub const OFF: &str = "firewall off";

macro_rules! pattern {
    ($text:expr) => {{
        static PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new($text).expect("a fixed pattern"));
        &*PATTERN
    }};
}
use pattern;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    Ufw,
    Firewalld,
    Nft,
    Iptables,
    /// Rules that a program makes that this app doesn't know.
    Own,
    #[default]
    None,
}

impl Kind {
    pub fn title(self) -> String {
        match self {
            Kind::Ufw => "ufw".into(),
            Kind::Firewalld => "firewalld".into(),
            Kind::Nft => "nftables".into(),
            Kind::Iptables => "iptables".into(),
            Kind::Own => tr!("Rules of your own"),
            Kind::None => String::new(),
        }
    }

    /// The word for the admin helper, of those whose rules are lists that people write themselves. There, a change is shown and tried first.
    pub fn list(self) -> Option<&'static str> {
        match self {
            Kind::Nft => Some("nft"),
            Kind::Iptables => Some("iptables"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    /// Only so many times in a while.
    Limit,
    Deny,
    /// The same, and whoever asks is told.
    Reject,
}

impl Verdict {
    /// For the admin helper.
    pub fn word(self) -> &'static str {
        match self {
            Verdict::Allow => "allow",
            Verdict::Limit => "limit",
            Verdict::Deny => "deny",
            Verdict::Reject => "reject",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    In,
    Out,
    /// From one network to another.
    Through,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct How(pub Verdict, pub Way);

impl How {
    pub fn text(self) -> String {
        match self {
            How(Verdict::Allow, Way::In) => tr!("may come in"),
            How(Verdict::Limit, Way::In) => tr!("may come in, but not too often"),
            How(Verdict::Deny, Way::In) => tr!("is blocked"),
            How(Verdict::Reject, Way::In) => tr!("is refused"),
            How(Verdict::Allow, Way::Out) => tr!("may go out"),
            How(Verdict::Limit, Way::Out) => tr!("may go out, but not too often"),
            How(Verdict::Deny | Verdict::Reject, Way::Out) => tr!("can't go out"),
            How(Verdict::Allow | Verdict::Limit, Way::Through) => tr!("is passed on"),
            How(Verdict::Deny | Verdict::Reject, Way::Through) => tr!("isn't passed on"),
        }
    }

    /// Without this rule, something may come through.
    pub fn blocks(self) -> bool {
        matches!(self.0, Verdict::Deny | Verdict::Reject)
    }
}

/// When a rule counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kept {
    #[default]
    Always,
    /// Until the next start of the PC.
    Now,
    /// Only from the next start on.
    Later,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Rule {
    pub what: String,
    /// None: the rule says it in its own words.
    pub how: Option<How>,
    /// None: everybody.
    pub who: Option<String>,
    pub note: String,
    /// The zone of firewalld, or the table and the chain of nftables or iptables.
    pub place: String,
    /// "IPv4" or "IPv6", if it is only for one of them and nothing else says so.
    pub only: Option<&'static str>,
    /// Another program has made it, so it is only shown.
    pub taken: bool,
    pub kept: Kept,
    /// The rule as the firewall writes it, where `what` is shorter.
    pub text: String,
    /// What the admin helper is told, to take it away.
    pub remove: Option<String>,
    /// How else the admin helper can change a rule of nftables or iptables.
    pub mine: Option<Mine>,
}

/// A rule in a list that can be changed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Mine {
    change: String,
    /// What the admin helper is told, to move it. None: it is the first or the last one there.
    pub up: Option<String>,
    pub down: Option<String>,
}

impl Rule {
    /// For whom it counts, in words.
    pub fn from(&self) -> String {
        match (&self.who, self.how) {
            (Some(who), _) => who.clone(),
            (None, Some(How(_, Way::In))) => tr!("Everybody who can reach this PC"),
            (None, _) => String::new(),
        }
    }
}

/// What happens to all that no rule is about.
#[derive(Debug, Clone, PartialEq)]
pub struct Usual {
    pub way: Way,
    pub verdict: Verdict,
    /// The table and the chain of nftables or iptables.
    pub place: String,
    /// "IPv4" or "IPv6", if the two don't do the same.
    pub only: Option<&'static str>,
    /// It can't be changed here.
    pub fixed: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Zone {
    pub name: String,
    pub cards: Vec<String>,
    /// Networks that belong to it, whatever the card.
    pub networks: Vec<String>,
    pub target: Target,
    /// It counts for something now.
    pub used: bool,
    /// Its rules can come from somebody else: firewalld has it ready made.
    pub built_in: bool,
}

/// What a zone does with all that no rule is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Target {
    #[default]
    Usual,
    Accept,
    Drop,
    Reject,
}

/// The file that nftables loads its rules from at the start of the PC, or the two of iptables.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Start {
    /// Empty: nothing loads such rules on this PC.
    pub path: String,
    /// The rules at work are the ones in it.
    pub same: bool,
    /// Why nft or iptables can't read it.
    pub wrong: String,
    /// There are no rules in it yet, so turning it on writes some.
    pub empty: bool,
    /// It only makes tables with the names of iptables or other programs, so nothing in it can be changed from here.
    pub foreign: bool,
    /// It is loaded at the start of the PC.
    pub on: bool,
    /// Only the one for this is: "IPv4" or "IPv6".
    pub half: Option<&'static str>,
    /// Copies from before a change, and when each was made.
    pub copies: Vec<(String, i64)>,
}

/// A table of nftables that isn't the user's, or what programs have in one of iptables.
#[derive(Debug, Clone, PartialEq)]
pub struct Other {
    pub name: String,
    pub text: String,
    /// It can keep something out by itself. The chains of iptables only count where a rule leads to them.
    pub counts: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Look {
    pub kind: Kind,
    pub on: bool,
    /// Whether it is on can only be known with the password.
    pub unsure: bool,
    /// The rules could be read.
    pub known: bool,
    pub usual: Vec<Usual>,
    /// What of the blocked things is written into the log. "": nobody knows.
    pub log: String,
    /// The zone for all that isn't in another one.
    pub zone: String,
    pub zones: Vec<Zone>,
    pub rules: Vec<Rule>,
    /// Services that firewalld knows, or programs that ufw knows.
    pub names: Vec<String>,
    /// Chains of nftables or iptables, as "inet filter input" or "filter INPUT".
    pub chains: Vec<String>,
    /// For which addresses iptables has rules here: "IPv4", "IPv6".
    pub families: Vec<&'static str>,
    /// iptables: no rule of the user and no policy keeps out what comes in.
    pub lets_in: bool,
    /// iptables: "IPv4" or "IPv6", if what no rule is about comes in only over that.
    pub open_for: Option<&'static str>,
    pub start: Start,
    pub others: Vec<Other>,
    /// Rules that somebody else takes care of.
    pub text: String,
    /// Programs that wait for other computers.
    pub listens: Vec<String>,
    /// Firewalls of nftables at work that somebody else has loaded, while the one of this page is off.
    pub strangers: Vec<String>,
    /// It is on, but the next start of the PC doesn't turn it on.
    pub once: bool,
}

impl Look {
    /// The rules of nftables or iptables are at work and keep nothing out, as in the file that Debian brings along.
    pub fn is_open(&self) -> bool {
        let usual = self.usual.iter().any(|u| u.way == Way::In && How(u.verdict, u.way).blocks());
        let rule = || self.rules.iter().any(|r| r.how.is_none_or(|how| how.1 == Way::In && how.blocks()));
        let other = || self.others.iter().any(|o| o.counts);
        if self.kind == Kind::Iptables {
            return self.on && self.known && self.lets_in && !other();
        }
        self.kind.list().is_some() && self.on && self.known && self.text.is_empty() && !other() && !usual && !rule()
    }

    /// Something at work is gone after the next start, or comes only then.
    pub fn is_loose(&self) -> bool {
        match self.kind {
            Kind::Nft | Kind::Iptables => self.on && self.known && !self.start.same && self.start.wrong.is_empty(),
            _ => self.rules.iter().any(|r| r.kept != Kept::Always && !r.taken),
        }
    }
}

/// A rule on one line, and whether that is all of it, as it is. Only then can it be changed here.
fn one_line(rule: &str) -> (String, bool) {
    let mut text = printable(rule, RULE + 1);
    let whole = text == rule && text.len() <= RULE;
    if text.chars().count() > RULE {
        text = text.chars().take(RULE - 1).chain(['…']).collect();
    }
    (text, whole)
}

/// So that the admin helper takes away exactly the rule that was shown, and not one that has its number by now. Without that number.
fn mark(line: &str) -> String {
    let bare = pattern!(r"^\[ *[0-9]+\] ").replace(line.trim(), "");
    Sha256::digest(bare.trim()).iter().take(8).map(|byte| format!("{byte:02x}")).collect()
}

/// What ufw calls "Anywhere".
fn everything(what: &str) -> String {
    what.strip_prefix("Anywhere").map_or_else(|| what.to_string(), |rest| tr!("Everything") + rest)
}

/// "Default: deny (incoming), allow (outgoing), disabled (routed)"
fn ufw_usual(line: &str) -> Vec<Usual> {
    let one = |m: regex::Captures| {
        let way = match &m[2] {
            "incoming" => Way::In,
            "outgoing" => Way::Out,
            _ => Way::Through,
        };
        let verdict = match &m[1] {
            "allow" => Verdict::Allow,
            "reject" => Verdict::Reject,
            _ => Verdict::Deny,
        };
        Usual { way, verdict, place: String::new(), only: None, fixed: false }
    };
    pattern!(r"([a-z]+) \((incoming|outgoing|routed)\)").captures_iter(line).map(one).collect()
}

/// One of ufw's numbered rules. None: it isn't written as this app knows it.
fn ufw_rule(line: &str) -> Option<Rule> {
    // "To" gets 26 letters, and one that is longer only has a single blank behind it
    const RULE: &str = r"^\[ *[0-9]+\] (.+?)\s+(ALLOW|DENY|REJECT|LIMIT)(?: (IN|OUT|FWD))?\s+(.+)";
    let m = pattern!(RULE).captures(line)?;
    let (who, note) = m[4].split_once('#').unwrap_or((&m[4], ""));
    let who = pattern!(r"\((?:out|log|log-all|v6)(?:, (?:out|log|log-all))*\)").replace_all(who, "");
    let verdict = match &m[2] {
        "ALLOW" => Verdict::Allow,
        "LIMIT" => Verdict::Limit,
        "DENY" => Verdict::Deny,
        _ => Verdict::Reject,
    };
    let way = match m.get(3).map(|way| way.as_str()) {
        Some("OUT") => Way::Out,
        Some("FWD") => Way::Through,
        _ => Way::In,
    };
    Some(Rule {
        what: everything(&printable(&m[1].replace(" (v6)", ""), LONGEST)),
        how: Some(How(verdict, way)),
        who: Some(printable(&who, LONGEST)).filter(|who| who != "Anywhere"),
        note: printable(note, LONGEST),
        remove: Some(format!("firewall remove {}", mark(line))),
        ..Rule::default()
    })
}

/// The numbered rules of ufw. It has the same rule once more for IPv6, and here the two are one.
fn ufw_rules(lines: &[&str]) -> Vec<Rule> {
    let mut found: Vec<Rule> = vec![];
    for line in lines.iter().filter(|line| line.starts_with('[')) {
        let Some(rule) = ufw_rule(line) else {
            found.push(Rule { what: printable(line, LONGEST), ..Rule::default() }); // it is there, so it is shown
            continue;
        };
        match found.iter_mut().find(|r| (&r.what, r.how, &r.who, &r.note) == (&rule.what, rule.how, &rule.who, &rule.note)) {
            Some(same) => same.remove = same.remove.take().map(|remove| format!("{remove} {}", mark(line))),
            None => found.push(rule),
        }
    }
    found
}

/// What the admin helper says to `LOOK`.
pub fn read<S: AsRef<str>>(lines: &[S]) -> Look {
    let parts = sections(lines);
    let part = |wanted: &str| parts.iter().find(|(name, _)| *name == wanted).map_or(&[][..], |(_, body)| body);
    let words = |wanted: &str| part(wanted).iter().flat_map(|line| line.split_whitespace()).map(String::from).collect::<Vec<_>>();
    let mut look = Look { known: true, ..Look::default() };
    for (name, body) in &parts {
        let (word, rest) = name.split_once(' ').unwrap_or((name, ""));
        match word {
            "kind" => {
                let (kind, on) = rest.split_once(' ').unwrap_or((rest, ""));
                look.on = on == "on";
                look.kind = match kind {
                    "ufw" => Kind::Ufw,
                    "firewalld" => Kind::Firewalld,
                    "nftables" => Kind::Nft,
                    "iptables" => Kind::Iptables,
                    "own" => Kind::Own,
                    _ => Kind::None,
                };
            }
            "ufw" => {
                look.usual = body.iter().find_map(|line| line.strip_prefix("Default:")).map_or(vec![], ufw_usual);
                let log = body.iter().find_map(|line| line.strip_prefix("Logging:")).unwrap_or_default();
                look.log = pattern!(r"off|low|medium|high|full").find(log).map_or(String::new(), |m| m.as_str().into());
            }
            "numbered" => look.rules = ufw_rules(body),
            "apps" => look.names = body.iter().filter_map(|line| line.strip_prefix("  ")).map(String::from).filter(|n| change::is_app(n)).collect(),
            "added" => {
                let plain = |line: &&str| Rule { what: printable(line, LONGEST), ..Rule::default() };
                look.rules = body.iter().filter(|line| line.starts_with("ufw ")).map(plain).collect();
            }
            "log" => look.log = body.first().map_or(String::new(), |line| printable(line, LONGEST)),
            "default" => look.zone = printable(&body.join(" "), LONGEST),
            "now" => {
                (look.zones, look.rules) = zones::read(&words("default").join(" "), body, part("kept"), part("banned"));
                look.known &= !look.zones.is_empty(); // it always has some
            }
            "services" => {
                look.names = body.iter().flat_map(|line| line.split_whitespace()).filter(|n| zones::is_service(n)).map(String::from).collect()
            }
            "start" => look.start = nft::start(rest, body, part("copies")),
            // with its tabs, which show what belongs together
            "nft" if look.kind == Kind::Nft => nft::read(&mut look, body, part("ours")),
            "ip4" => {
                let six = parts.iter().find(|(name, _)| *name == "ip6").map(|(_, body)| &body[..]);
                iptables::read(&mut look, Some(body), six, &words("cards").join(" "));
            }
            "tables" => iptables::of_nftables(&mut look, body, rest == "own"),
            "legacy4" | "legacy6" => iptables::of_the_old_kind(&mut look, &word[6..], body),
            "nft" => look.text = body.iter().map(|line| shown(line)).collect::<Vec<_>>().join("\n").trim().into(),
            "strangers" => look.strangers = body.iter().map(|line| printable(line, LONGEST)).filter(|name| !name.is_empty()).collect(),
            "once" => look.once = true,
            "listens" => look.listens = security::listening(&body.join("\n")).0,
            _ => {}
        }
    }
    look
}

/// Was what the firewall itself said understood? lines: what `read` made this of.
pub fn understood<S: AsRef<str>>(pc: &Pc, lines: &[S], look: &Look) {
    let parts = sections(lines);
    let part = |wanted: &str| parts.iter().find(|(name, _)| *name == wanted).map_or(&[][..], |(_, body)| body);
    let tell = |cmd: &[&str], body: &[&str], fits: bool| odd::note(pc, &["FIREWALL"], cmd, &body.join("\n"), fits);
    let (state, numbered, now, nft) = (part("ufw"), part("numbered"), part("now"), part("nft"));
    let starts = |body: &[&str], word: &str| body.iter().any(|line| line.trim_start().starts_with(word));
    match look.kind {
        Kind::Ufw if !state.is_empty() => {
            let active = starts(state, "Status: active");
            tell(&["ufw", "status", "verbose"], state, active && !look.usual.is_empty() || starts(state, "Status: inactive"));
            tell(&["ufw", "status", "numbered"], numbered, numbered.iter().all(|line| !line.starts_with('[') || ufw_rule(line).is_some()));
        }
        Kind::Firewalld if look.on => tell(&["firewall-cmd", "--list-all-zones"], now, !look.zones.is_empty()),
        Kind::Nft if !nft.is_empty() => tell(&["nft", "list", "ruleset"], nft, starts(nft, "table ")),
        Kind::Iptables => {
            let known = |line: &&str| line.is_empty() || line.starts_with(['*', ':', '[']) || line.starts_with("-A ") || line == &"COMMIT";
            for (cmd, name) in [("iptables-save", "ip4"), ("ip6tables-save", "ip6")] {
                let body: Vec<&str> = part(name).iter().copied().filter(|line| !line.starts_with("# ")).collect();
                tell(&[cmd], part(name), body.iter().all(known));
            }
        }
        _ => {}
    }
}

fn shown(line: &str) -> String {
    let words = line.trim_start_matches('\t');
    "\t".repeat(line.len() - words.len()) + &printable(words, 2000)
}

/// What can be known without the password. The admin helper asks in the same order, but it also looks at the rules themselves.
pub fn outside(pc: &Pc) -> Result<Look, String> {
    let (code, out) = pc.run_for(10.0, ["ss", "-Htulnp"]);
    let listens = if code == 0 { security::listening(&out).0 } else { vec![] };
    let (kind, on) = which(pc).map_err(|NoAnswer| tr!("systemd didn't answer."))?;
    Ok(Look { kind, on: on == Some(true), unsure: on.is_none(), listens, ..Look::default() })
}

/// The firewall in charge, and whether it is on, if that can be known.
fn which(pc: &Pc) -> Result<(Kind, Option<bool>), NoAnswer> {
    if security::active(pc, "firewalld.service")? {
        return Ok((Kind::Firewalld, Some(true)));
    }
    let (ufw, settings) = (pc.have("ufw"), pc.read("/etc/ufw/ufw.conf"));
    if ufw && settings.as_ref().is_some_and(|text| text.lines().any(|line| line.starts_with("ENABLED=yes"))) {
        return Ok((Kind::Ufw, Some(true)));
    }
    let mut unsure = None;
    for name in units::OWN_RULES.into_iter().chain(["nftables"]) {
        let kind = match name {
            "nftables" => Kind::Nft,
            units::SHOREWALL => Kind::Own,
            _ if !pc.have("iptables-save") => Kind::Own,
            _ => Kind::Iptables,
        };
        match security::loads(pc, name)? {
            Rules::Loaded => return Ok((kind, Some(true))),
            Rules::Unsure => unsure = unsure.or(Some(kind)),
            Rules::Failed | Rules::Off => {}
        }
    }
    if let Some(kind) = unsure {
        return Ok((kind, None));
    }
    let unit = |name: &str| ["/usr/lib", "/lib", "/etc"].iter().any(|top| pc.exists(format!("{top}/systemd/system/{name}.service")));
    let nft = || pc.have("nft") && unit("nftables");
    let iptables = || pc.have("iptables-save") && units::OWN_RULES.into_iter().any(|name| name != units::SHOREWALL && unit(name));
    let kind = match (pc.have("firewall-cmd"), ufw) {
        (true, false) => Kind::Firewalld,
        (true, true) if settings.is_none() => Kind::Firewalld,
        (_, true) => Kind::Ufw,
        (false, false) if nft() => Kind::Nft,
        (false, false) if iptables() => Kind::Iptables,
        (false, false) => Kind::None,
    };
    Ok((kind, Some(false)))
}
