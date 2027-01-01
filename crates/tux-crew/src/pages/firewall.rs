// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Firewall: what may come into this PC and go out, with ufw, firewalld, nftables or iptables, whichever is in charge here.

use crew::firewall::{
    self, About, Family, Forward, How, Kept, Kind, Look, Other, Protocol, Rule, Target, Usual, Verdict, Way, Wish, Written, Zone, zone_note,
};
use crew::logs::moment;
use crew::pc::Pc;
use crew::system::Pm;
use crew::text::capital;
use crew::{repairs, services, tr};
use egui::Ui;

use super::Pages;
use crate::bridge::Bridge;
use crate::kit;
use crate::look::worn;
use crate::output::Part;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Listed, Missing, Next, Read, Shade, Thing, Tool, Wide, by_admin, install_hint};

/// Letters of a rule that still fit into its line.
const FITS: usize = 40;
/// Letters of a rule in the title of a step.
const TITLE: usize = 60;

pub type Firewall = ListPage<Rules>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Remove,
    Change,
    Up,
    Down,
    Open,
    Block,
    More,
    Keep,
    Forget,
    On,
    Off,
}

/// What a line is about.
#[derive(Clone)]
pub enum Item {
    State,
    Rule(Rule),
    /// All that no rule is about.
    Usual,
    Zone(Zone),
    /// A network card in this zone.
    Card(String, String),
    /// A network that belongs to this zone, and what takes it out of there.
    /// zone, network, what takes it away
    Network(String, String, String),
}

/// Lists for the fields, besides what the firewall says.
#[derive(Default)]
pub struct Near {
    /// The network that this PC is in.
    network: String,
    cards: Vec<String>,
    /// Who is signed in from another computer.
    guests: String,
    /// What systemd stops together with firewalld.
    parts: Vec<String>,
}

#[derive(Default)]
pub struct Rules {
    seen: Look,
    near: Near,
    /// Also the zones that nothing uses now.
    all_zones: bool,
}

type Names = Vec<(String, String)>;

fn everybody() -> String {
    tr!("Everybody who can reach this PC")
}

fn none_there(pc: &Pc) -> String {
    if let Some(name) = [("nft", "nftables"), ("iptables-save", "iptables")].into_iter().find(|(program, _)| pc.have(program)).map(|(_, name)| name) {
        return tr!(
            "No firewall that this page knows is in charge here. {name} is there, but no service loads its rules at the start of the PC.",
            name
        );
    }
    tr!("No firewall is installed on this PC: ufw, firewalld, nftables and iptables weren't found.")
}

fn in_zone(zone: &str) -> String {
    tr!("Zone {zone}", zone)
}

// ---------- the list ----------

fn state(look: &Look) -> Thing<Rules> {
    let on = match () {
        () if look.unsure => tr!("Not known without your password"),
        () if look.on => tr!("On"),
        () if !look.strangers.is_empty() => tr!("Off, but other rules keep things out"),
        () => tr!("Off"),
    };
    let start = &look.start;
    let cells = match look.kind {
        _ if !look.zone.is_empty() => [look.kind.title(), format!("{on}, {}", tr!("zone {zone}", zone = look.zone)), zone_note(&look.zone)],
        Kind::Ufw if !look.log.is_empty() => [look.kind.title(), on, tr!("Writes into the log: {level}", level = level(&look.log))],
        _ if look.is_open() => [look.kind.title(), tr!("On, but it lets everything in"), String::new()],
        _ if look.known && look.on && start.on => [look.kind.title(), on, tr!("Loaded at every start from {path}", path = start.path)],
        _ => [look.kind.title(), on, String::new()],
    };
    let can = if look.on && look.known && matches!(look.kind, Kind::Ufw | Kind::Firewalld) { vec![Act::Change] } else { vec![] };
    let more = if start.wrong.is_empty() { &look.text } else { &start.wrong };
    Thing::new("state", cells)
        .group(tr!("Now"))
        .shade(if look.unsure || look.on && !look.is_open() { Shade::Plain } else { Shade::Fail })
        .more(more)
        .can(Item::State, can)
}

/// What a firewall writes into the log, in words.
fn level(word: &str) -> String {
    match word {
        "off" => tr!("nothing"),
        "low" => tr!("what is blocked"),
        "medium" => tr!("what is blocked, and new connections"),
        "high" => tr!("nearly everything"),
        "full" | "all" => tr!("everything"),
        "unicast" => tr!("only what is meant for this PC"),
        "broadcast" => tr!("only what is meant for everybody (broadcast)"),
        "multicast" => tr!("only what is meant for groups (multicast)"),
        _ => word.into(),
    }
}

/// The rule in the words of the list, on one line: there can be several for the same port.
fn told(r: &Rule) -> String {
    let place = if r.place.is_empty() || r.mine.is_some() { r.place.clone() } else { in_zone(&r.place) };
    let words = [r.what.clone(), r.how.map_or_else(String::new, How::text), r.from(), place];
    words.into_iter().filter(|word| !word.is_empty()).collect::<Vec<_>>().join(", ")
}

/// For one kind of address only, if it is so.
fn for_one(what: String, only: Option<&str>) -> String {
    only.map_or(what.clone(), |name| tr!("{what}, only {name}", what, name))
}

fn rule(r: &Rule, group: String) -> Thing<Rules> {
    let what = for_one(if r.note.is_empty() { r.what.clone() } else { format!("{} ({})", r.what, r.note) }, r.only);
    let mut how = r.how.map_or_else(|| if r.taken { tr!("only shown here") } else { String::new() }, How::text);
    match r.kept {
        Kept::Always => {}
        Kept::Now => how += &format!(", {}", tr!("until the next start")),
        Kept::Later => how += &format!(", {}", tr!("only from the next start on")),
    }
    let mut can = vec![];
    can.extend(r.remove.is_some().then_some(Act::Remove));
    if let Some(mine) = &r.mine {
        can.extend(mine.changeable().then_some(Act::Change));
        can.extend(mine.up.is_some().then_some(Act::Up));
        can.extend(mine.down.is_some().then_some(Act::Down));
    }
    let long = if r.what.chars().count() > FITS { r.what.as_str() } else { "" };
    let mut more = if r.text.is_empty() { long } else { &r.text }.to_string();
    if r.taken {
        more =
            format!("{}\n{}", tr!("Another program has made this rule, and makes it anew by itself."), if more.is_empty() { &r.what } else { &more });
    }
    // not its number: the next one gets that when this one goes, and would be chosen then
    let thing = Thing::new(format!("{} {what} {how} {} {}", r.place, r.from(), r.text), [what, capital(&how), capital(&r.from())]);
    thing.group(group).shade(if r.taken { Shade::Dim } else { Shade::Plain }).more(more).can(Item::Rule(r.clone()), can)
}

fn all_else(usual: &Usual, group: String) -> Thing<Rules> {
    let how = How(usual.verdict, usual.way);
    let who = if usual.way == Way::In { everybody() } else { String::new() };
    let can = if usual.fixed { vec![] } else { vec![Act::Change] };
    let cells = [for_one(tr!("All else"), usual.only), capital(&how.text()), who];
    Thing::new(format!("else {} {:?} {:?}", usual.place, usual.way, usual.only), cells).group(group).can(Item::Usual, can)
}

/// A zone of firewalld: what belongs to it, its rules, and what happens to all else.
fn zone_things(look: &Look, zone: &Zone) -> Vec<Thing<Rules>> {
    let group = if zone.used { in_zone(&zone.name) } else { tr!("{zone}, not in use", zone = in_zone(&zone.name)) };
    let belongs = capital(&tr!("belongs to this zone"));
    let card = |card: &String| {
        let cells = [tr!("Network card {card}", card), belongs.clone(), String::new()];
        let item = Item::Card(zone.name.clone(), card.clone());
        Thing::new(format!("card {} {card}", zone.name), cells).group(&group).can(item, vec![Act::Change])
    };
    let network = |network: &String| {
        let cells = [tr!("Network {network}", network), belongs.clone(), String::new()];
        let thing = Thing::new(format!("network {} {network}", zone.name), cells).group(&group);
        match zone.without(network) {
            Some(remove) => thing.can(Item::Network(zone.name.clone(), network.clone(), remove), vec![Act::Remove]),
            None => thing,
        }
    };
    let cells = [tr!("All else"), capital(&zone.target.text()), everybody()];
    let mut can = vec![Act::Change];
    can.extend(zone.delete().map(|_| Act::Remove));
    let rest = Thing::new(format!("else {}", zone.name), cells).group(&group).more(zone_note(&zone.name)).can(Item::Zone(zone.clone()), can);
    let rest = rest.shade(if zone.target == Target::Accept { Shade::Warn } else { Shade::Plain });
    let rules = look.rules.iter().filter(|r| r.place == zone.name).map(|r| rule(r, group.clone()));
    zone.cards.iter().map(card).chain(zone.networks.iter().map(network)).chain(rules).chain([rest]).collect()
}

fn things(look: &Look, all_zones: bool) -> Vec<Thing<Rules>> {
    let listens = |line: &String| {
        let (port, program) = line.split_once("  ").unwrap_or((line, ""));
        Thing::new(format!("listens {line}"), [program.to_string(), port.to_string(), String::new()])
            .group(tr!("Programs that wait for others"))
            .more(match program {
                "docker-proxy" => tr!(
                    "This is a port of a container. Docker passes it on before the rules for what comes in are asked, so a rule of this page can't block it. To keep others out, publish it only for this PC (127.0.0.1:8080:80), or write a rule into the chain DOCKER-USER of iptables."
                ),
                // that is Podman as the administrator. Without that, a program of its own waits for others like any other one
                "conmon" => tr!(
                    "This is a port of a container. Podman passes it on before the rules for what comes in are asked, so a rule of this page can't block it. To keep others out, publish it only for this PC (127.0.0.1:8080:80)."
                ),
                _ => tr!("This program waits for a connection. Whether another computer gets through to it is up to the rules above."),
            })
    };
    let other = |other: &Other| {
        Thing::new(format!("other {}", other.name), [other.name.clone(), capital(&tr!("only shown here")), String::new()])
            .group(tr!("Made by other programs, or by hand"))
            .shade(Shade::Dim)
            .more(&other.text)
    };
    let mut all = vec![state(look)];
    match look.kind {
        Kind::Firewalld => {
            let shown = |zone: &&Zone| all_zones || zone.used;
            let (used, idle): (Vec<_>, Vec<_>) = look.zones.iter().filter(shown).partition(|zone| zone.used);
            all.extend(used.into_iter().chain(idle).flat_map(|zone| zone_things(look, zone)));
        }
        Kind::Nft | Kind::Iptables => {
            for chain in &look.chains {
                let mine = look.rules.iter().filter(|r| r.place == *chain);
                all.extend(mine.map(|r| rule(r, chain.clone())));
                all.extend(look.usual.iter().filter(|u| u.place == *chain).map(|u| all_else(u, chain.clone())));
            }
        }
        _ => {
            all.extend(look.rules.iter().map(|r| rule(r, tr!("Rules"))));
            all.extend(look.usual.iter().map(|u| all_else(u, tr!("Rules"))));
        }
    }
    all.extend(look.others.iter().map(other));
    all.extend(look.listens.iter().map(listens));
    all
}

/// hint: how to have the rules of iptables loaded at the start, where nothing does that.
fn note(look: &Look, hint: &str) -> String {
    let (path, list) = (&look.start.path, look.kind.list().is_some());
    let at_work = |text: String| match look.strangers.is_empty() {
        true => text,
        false => format!("{text} {}", tr!("Rules of nftables are at work and keep things out: {names}.", names = look.strangers.join(", "))),
    };
    match () {
        () if look.kind == Kind::Own => {
            tr!(
                "A script or another program, such as Shorewall, makes the rules on this PC. This page only shows them: a change from here could break them."
            )
        }
        () if !look.start.wrong.is_empty() => {
            let path = if look.kind == Kind::Iptables { look.start.wrong.lines().next().unwrap_or_default() } else { path };
            let program = look.kind.title();
            at_work(tr!(
                "{program} can't read the file {path}, so nothing can be changed from here. Choose the first line to see why.",
                program,
                path
            ))
        }
        () if look.start.foreign => at_work(tr!(
            "The file {path} only has tables with names that iptables or other programs use. This page only shows them: a change from here could break them.",
            path
        )),
        () if !look.on && !look.unsure => {
            let off = tr!("The firewall is off, so its rules don't count.");
            if look.strangers.is_empty() { off } else { format!("{off} {}", firewall::strangers(&look.strangers.join(", "))) }
        }
        () if look.once => tr!("firewalld is on, but the next start of the PC doesn't turn it on."),
        () if !look.known => tr!("Its rules can only be read with your password."),
        () if list && path.is_empty() => {
            let gone = tr!("Nothing on this PC loads rules of iptables at its start, so these are gone then.");
            if hint.is_empty() { gone } else { format!("{gone} {}", tr!("To have them loaded: {how}", how = hint)) }
        }
        () if let Some(name) = look.start.half => tr!("Only the rules for {name} are loaded at the start of the PC.", name),
        () if let Some(name) = look.open_for => firewall::open_for(name),
        () if list && !look.start.on => tr!("These rules are gone after the next start of the PC, because nothing loads them then."),
        () if list && look.is_loose() => {
            tr!("Other rules are at work than the ones in {path}. The ones from there come back at the next start of the PC.", path)
        }
        () => String::new(),
    }
}

fn offers(look: &Look) -> Vec<Act> {
    let mut all = vec![];
    match look.kind {
        Kind::Own | Kind::None => return all,
        Kind::Nft | Kind::Iptables if !look.start.wrong.is_empty() || look.start.foreign => return all,
        _ if look.unsure => return all,
        _ if !look.on => return vec![Act::On],
        _ if !look.known => return vec![Act::Off],
        Kind::Ufw => all.extend([Act::Open, Act::Block]),
        Kind::Firewalld => {
            all.extend([Act::Open, Act::Block, Act::More]);
            all.extend(look.is_loose().then_some([Act::Keep, Act::Forget]).into_iter().flatten());
        }
        Kind::Nft | Kind::Iptables => {
            let loads = !look.start.path.is_empty();
            all.extend([Act::Open, Act::Block, Act::More]);
            all.extend((loads && look.is_loose()).then_some(Act::Keep));
            all.extend((loads && !look.start.on).then_some(Act::On));
        }
    }
    all.push(Act::Off);
    all
}

// ---------- changing something ----------

/// Signing in from another computer goes through this rule: "22/tcp", "20:30/tcp (v6)", "tcp 20-30, udp 53" or "OpenSSH".
fn is_ssh(what: &str) -> bool {
    let mut words = what.split([' ', ',']).filter(|word| !word.is_empty());
    let mut before = "";
    let among = |word: &str| {
        let (first, last) = word.split_once(['-', ':']).unwrap_or((word, word));
        matches!((first.parse::<u16>(), last.parse::<u16>()), (Ok(first), Ok(last)) if (first..=last).contains(&22))
    };
    words.any(|word| {
        let (ports, protocol) = word.split_once('/').unwrap_or((word, std::mem::replace(&mut before, word)));
        word.to_lowercase().contains("ssh") || among(ports) && !["udp", "sctp", "dccp"].contains(&protocol)
    })
}

/// Signing in from another computer can hang on this rule.
fn lets_ssh_in(rule: &Rule) -> bool {
    let all = || rule.what.starts_with(&tr!("Everything"));
    rule.how.is_none_or(|how| how.1 == Way::In && !how.blocks()) && (is_ssh(&rule.what) || all())
}

fn cut_off() -> String {
    tr!("Then nothing on this PC can go online, unless a rule lets it: not even the browser or updates.")
}

fn everybody_in() -> String {
    tr!("Then every program that waits for a connection can be reached by others.")
}

/// Stands out when there is something to warn of.
fn careful(about: String, warn: &str) -> Part {
    if warn.is_empty() { about.into() } else { Part::Warn(format!("{about}\n{warn}")) }
}

fn short(text: &str) -> String {
    if text.chars().count() < TITLE { text.into() } else { text.chars().take(TITLE - 3).chain(['…']).collect() }
}

fn word(p: Protocol) -> &'static str {
    match p {
        Protocol::Tcp => "tcp",
        Protocol::Udp => "udp",
        Protocol::Both => "both",
    }
}

fn protocol(form: &Form) -> Protocol {
    Protocol::ALL.into_iter().find(|p| word(*p) == form.value("protocol")).unwrap_or(Protocol::Tcp)
}

fn verdict(word: &str) -> Verdict {
    [Verdict::Limit, Verdict::Deny, Verdict::Reject].into_iter().find(|v| v.word() == word).unwrap_or(Verdict::Allow)
}

fn same_names(names: &[String]) -> impl Iterator<Item = (String, String)> {
    names.iter().map(|name| (name.clone(), name.clone()))
}

fn keep_field() -> Field {
    Field::tick("kept", tr!("Also after the next start of the PC")).value("yes")
}

fn anew() -> String {
    tr!("For this, firewalld loads its rules anew. Those that only count until the next start are gone then.")
}

impl Rules {
    fn locked_out(&self) -> String {
        let text = tr!("If you are signed in from another computer right now, you may lock yourself out.");
        let guests = &self.near.guests;
        if guests.is_empty() { text } else { format!("{text}\n{}", tr!("Signed in from another computer right now: {names}.", names = guests)) }
    }

    /// Does a rule of this zone let everybody sign in from another computer, now already?
    fn has_ssh(&self, zone: &str) -> bool {
        let counts = |rule: &&Rule| rule.place == zone && rule.who.is_none() && rule.kept != Kept::Later;
        let lets = |rule: &Rule| rule.how.is_some_and(|how| how.1 == Way::In && !how.blocks());
        self.seen.rules.iter().filter(counts).any(|rule| lets(rule) && (is_ssh(&rule.what) || rule.what == tr!("Everything")))
    }

    fn is_open(&self, zone: &str) -> bool {
        self.seen.zones.iter().any(|one| one.name == zone && one.target == Target::Accept)
    }

    /// What a zone does to a card or a network that comes into it.
    fn zone_warning(&self, zone: &str, about: String) -> Part {
        match zone {
            "trusted" => Part::Warn(about), // its note says it
            _ if self.is_open(zone) || self.has_ssh(zone) => about.into(),
            _ => careful(about, &self.locked_out()),
        }
    }

    fn zone_names(&self) -> Names {
        same_names(&self.seen.zones.iter().map(|zone| zone.name.clone()).collect::<Vec<_>>()).collect()
    }

    /// Is there a file that the rules can be kept in?
    fn keeps(&self) -> bool {
        self.seen.kind != Kind::Iptables || !self.seen.start.path.is_empty()
    }

    /// A step of nftables or iptables: it shows first what it changes, and then it tries that out. kept: the start file gets the rules. None: it has
    /// them already.
    fn listed(&self, action: impl Into<String>, title: String, tried: bool, kept: impl Into<Option<bool>>) -> Next {
        let (start, kind, kept) = (self.seen.start.clone(), self.seen.kind, kept.into().map(|kept| kept && self.keeps()));
        let guests = self.near.guests.clone();
        let note = move |lines: Vec<String>| {
            let (mut text, careful) = firewall::changes(kind, &lines);
            let mut add = |more: String| {
                text += "\n\n";
                text += &more;
            };
            if tried {
                add(tr!(
                    "This is tried out first: you are asked for 30 seconds whether it stays. Without a yes, the rules from before come back by themselves."
                ));
            }
            if tried && !guests.is_empty() {
                add(tr!(
                    "Signed in from another computer right now: {names}. Such a connection goes on, even if the new rules don't let a new one in. So open a second one while you are asked whether it stays.",
                    names = guests
                ));
            }
            if tried && kept == Some(false) {
                add(tr!("Only until the next start of the PC."));
            }
            let kept = kept == Some(true);
            if kept && kind == Kind::Iptables {
                add(tr!(
                    "Your rules at work are written into {path}, without those of other programs. What was in there before is kept as a copy.",
                    path = start.path
                ));
            } else if kept {
                add(tr!(
                    "The file {path} is written anew from the rules at work. Comments in it that don't belong to a rule go. The file from before is kept.",
                    path = start.path
                ));
            }
            if careful || tried && !guests.is_empty() { Part::Warn(text) } else { text.into() }
        };
        Next::Listed(Box::new(Listed {
            fix: by_admin(action, title, ""),
            wait: tr!("Looking what this changes. Nothing happens yet."),
            note: Box::new(note),
        }))
    }

    /// The fields for a new rule. block: one that shuts out.
    fn rule_form(&self, block: bool) -> Form {
        let look = &self.seen;
        let firewalld = look.kind == Kind::Firewalld;
        let hows = if block {
            [(tr!("Block it, without an answer"), Verdict::Deny), (tr!("Refuse it, and say so"), Verdict::Reject)]
        } else {
            // ufw has no other measure, and firewalld doesn't count for each address by itself
            let often = match look.kind {
                Kind::Ufw => tr!("Not more than 5 times in 30 seconds"),
                Kind::Firewalld => tr!("Not more than 6 times in a minute, all others together"),
                _ => tr!("Not more than 6 times in a minute"),
            };
            [(tr!("As often as it likes"), Verdict::Allow), (often, Verdict::Limit)]
        };
        let mut uses: Names = vec![(tr!("A port of your choice"), String::new()), (tr!("Everything"), "all".into())];
        if !look.names.is_empty() {
            uses.push((if firewalld { tr!("A service that firewalld knows") } else { tr!("A program that ufw knows") }, "named".into()));
        }
        uses.extend(firewall::uses().into_iter().map(|(name, ports)| (name, ports.to_string())));
        let kinds = Protocol::ALL.map(|p| (p.title(), word(p).to_string())).to_vec();
        let ways = vec![(tr!("From others to this PC"), "in".to_string()), (tr!("From this PC to others"), "out".into())];
        let cards = if firewalld { self.zone_names() } else { same_names(&self.near.cards).collect() };
        let (card, all) = if firewalld { (tr!("Zone"), tr!("All that are in use")) } else { (tr!("Network card"), tr!("All")) };
        let network = if block { "" } else { &self.near.network };
        let mut fields = vec![
            Field::choice("use", tr!("For what"), uses),
            Field::text("ports", tr!("Port")).hint("22, 8000-8010").only_if("use", ""),
            Field::choice("protocol", tr!("Kind"), kinds).only_if("use", ""),
            Field::choice("name", tr!("Name"), same_names(&look.names).collect()).only_if("use", "named"),
            Field::choice("how", tr!("How"), hows.into_iter().map(|(name, v)| (name, v.word().to_string())).collect()),
        ];
        if !firewalld {
            fields.push(Field::choice("way", tr!("Direction"), ways));
        }
        let title = if firewalld { tr!("Only from") } else { tr!("Only from or to") };
        fields.push(Field::text("where", title).hint(tr!("empty: from everywhere")).value(network));
        fields.push(Field::choice("card", card, [(all, String::new())].into_iter().chain(cards).collect()));
        if look.kind != Kind::Ufw && self.keeps() {
            fields.push(keep_field());
        }
        match block {
            true => Form::new(tr!("Block something"), tr!("Block"), fields),
            false => Form::new(tr!("Let something in"), tr!("Let in"), fields),
        }
    }

    fn new_rule(&self, form: &Form, block: bool) -> Next {
        let kept = self.seen.kind == Kind::Ufw || form.ticked("kept");
        let wish = Wish {
            verdict: verdict(form.value("how")),
            way: if form.value("way") == "out" { Way::Out } else { Way::In },
            about: match form.value("use") {
                "" => About::Ports(form.value("ports"), protocol(form)),
                "all" => About::Everything,
                "named" => About::Named(form.value("name")),
                known => About::Known(known),
            },
            who: form.value("where"),
            card: form.value("card"),
            kept,
        };
        let asked = match wish.ask(&self.seen) {
            Ok(asked) => asked,
            Err(why) => return Next::Say(why),
        };
        let title = match (block, wish.way) {
            (true, _) => tr!("Block this"),
            (false, Way::Out) => tr!("Let this out"),
            (false, _) => tr!("Let this in"),
        };
        if self.seen.kind.list().is_some() {
            return self.listed(asked.action, title, true, kept);
        }
        let mut about = vec![if form.value("use").is_empty() { tr!("Ports: {names}", names = asked.what) } else { asked.what.clone() }];
        about.push(match (&asked.who, wish.way) {
            (Some(network), Way::Out) => tr!("Only to {where}.", r#where = network),
            (Some(network), _) => tr!("Only from {where}.", r#where = network),
            (None, Way::Out) => tr!("To everywhere."),
            (None, _) => tr!("From everywhere that can reach this PC. Behind a router that is usually only your own network."),
        });
        if self.seen.kind == Kind::Firewalld && wish.verdict == Verdict::Limit {
            about.push(tr!("Rules of the same zone that let it in without a limit go, or this one would do nothing."));
        }
        if !kept {
            about.push(tr!("Only until the next start of the PC."));
        }
        let about = about.join("\n");
        let shuts_ssh = block && wish.way == Way::In && (is_ssh(&asked.what) || wish.about == About::Everything);
        let cuts_off = block && wish.way == Way::Out && wish.about == About::Everything && asked.who.is_none();
        let warn = if shuts_ssh {
            self.locked_out()
        } else if cuts_off {
            cut_off()
        } else {
            String::new()
        };
        by_admin(asked.action, title, careful(about, &warn)).into()
    }

    fn more_form(&self) -> Form {
        let named = |all: Vec<(String, &str)>| all.into_iter().map(|(name, value)| (name, value.to_string())).collect::<Names>();
        let title = tr!("More changes");
        let rule = |hint: &str| Field::text("rule", tr!("Rule")).hint(hint).long();
        if self.seen.kind.list().is_some() {
            let iptables = self.seen.kind == Kind::Iptables;
            let mut tasks = vec![(tr!("Write a rule of your own"), "write")];
            tasks.extend((self.keeps() && !self.seen.start.copies.is_empty()).then(|| (tr!("Go back to rules from before"), "back")));
            let when = |(name, time): &(String, i64)| {
                let when = tr!("before the change of {when}", when = moment(*time));
                // there is a file for each kind of address
                (if iptables { format!("{name}: {when}") } else { when }, name.clone())
            };
            let sides = named(vec![(tr!("In front of all others"), "first"), (tr!("Behind all others"), "last")]);
            let mut fields = vec![
                Field::choice("do", tr!("What"), named(tasks)),
                Field::choice("place", tr!("Where"), same_names(&self.seen.chains).collect()).only_if("do", "write"),
                Field::choice("side", tr!("Position"), sides).only_if("do", "write"),
            ];
            if self.seen.families.len() == 2 {
                let titles = [tr!("IPv4 and IPv6"), tr!("Only IPv4"), tr!("Only IPv6")];
                let all = titles.into_iter().zip(Family::ALL).map(|(title, family)| (title, family.word().to_string())).collect();
                fields.push(Field::choice("family", tr!("For which addresses"), all).only_if("do", "write"));
            }
            let example = if iptables { "-s 192.168.1.20 -p tcp --dport 22 -j ACCEPT" } else { "ip saddr 192.168.1.20 tcp dport 22 accept" };
            fields.push(rule(example).only_if("do", "write"));
            fields.push(Field::choice("copy", tr!("Which"), self.seen.start.copies.iter().map(when).collect()).only_if("do", "back"));
            fields.extend(self.keeps().then(|| keep_field().only_if("do", "write")));
            return Form::new(title, tr!("Go on"), fields);
        }
        let tasks = vec![
            (tr!("Pass a port on"), "forward"),
            (tr!("Write a rule of your own"), "rich"),
            (tr!("Put a network card into a zone"), "card"),
            (tr!("Put a network into a zone"), "source"),
            (tr!("Make a zone"), "zone"),
        ];
        let kinds = named(vec![(Protocol::Tcp.title(), "tcp"), (Protocol::Udp.title(), "udp")]);
        let fields = vec![
            Field::choice("do", tr!("What"), named(tasks)),
            Field::text("name", tr!("Name")).only_if("do", "zone"),
            Field::choice("card", tr!("Network card"), same_names(&self.near.cards).collect()).only_if("do", "card"),
            Field::text("network", tr!("Network")).hint("192.168.1.0/24").only_if("do", "source"),
            Field::text("port", tr!("Port")).hint("80").only_if("do", "forward"),
            Field::choice("protocol", tr!("Kind"), kinds).only_if("do", "forward"),
            Field::text("to-port", tr!("To port")).hint(tr!("empty: the same")).only_if("do", "forward"),
            Field::text("to", tr!("To address")).hint(tr!("empty: this PC")).only_if("do", "forward"),
            Field::choice("zone", tr!("Zone"), self.zone_names())
                .value(&self.seen.zone)
                .only_if("do", "forward")
                .only_if("do", "rich")
                .only_if("do", "card")
                .only_if("do", "source"),
            rule("rule family=\"ipv4\" source address=\"192.168.1.20\" drop").only_if("do", "rich"),
            keep_field().only_if("do", "forward").only_if("do", "rich"),
        ];
        Form::new(title, tr!("Go on"), fields)
    }

    fn more(&self, form: &Form) -> Next {
        let (zone, kept) = (form.value("zone"), form.ticked("kept"));
        let until = |text: String| if kept { text } else { format!("{text}\n{}", tr!("Only until the next start of the PC.")) };
        let in_zone = in_zone(zone);
        let step = match form.value("do") {
            "write" => {
                let family = Family::ALL.into_iter().find(|f| f.word() == form.value("family")).unwrap_or_default();
                let written = Written { place: form.value("place"), family, first: form.value("side") == "first", rule: form.value("rule"), kept };
                return written.ask(self.seen.kind).map_or_else(Next::Say, |action| self.listed(action, tr!("Add this rule"), true, kept));
            }
            "back" => {
                let action = firewall::back(self.seen.kind, form.value("copy"));
                return self.listed(action, tr!("Go back to the rules from before"), true, true);
            }
            "forward" => {
                let (port, to_port, to) = (form.value("port").trim(), form.value("to-port").trim(), form.value("to").trim());
                let forward = Forward { zone, port, protocol: protocol(form), to_port, to, kept };
                let goal = match (to_port, to) {
                    (port, "") => tr!("port {port} of this PC", port),
                    ("", to) => tr!("{address}, the same port", address = to),
                    (port, to) => tr!("{address}, port {port}", address = to, port),
                };
                let mut about = format!("{in_zone}\n{}", tr!("Port {port} goes on to: {goal}", port, goal));
                if !to.is_empty() {
                    about += &format!(
                        "\n{}",
                        tr!("So that the answers find their way, all that this zone passes on gets the address of this PC (masquerading).")
                    );
                }
                forward.ask().map(|action| by_admin(action, tr!("Pass this port on"), until(about)))
            }
            "rich" => {
                let rule = form.value("rule").trim();
                firewall::rich(zone, rule, kept).map(|action| by_admin(action, tr!("Add this rule"), until(format!("{in_zone}\n{rule}"))))
            }
            "card" => return self.put_card(zone, form.value("card")),
            "source" => {
                let network = form.value("network").trim();
                let about = tr!("All that comes from {network} is then up to the rules of the zone {zone}.", network, zone);
                firewall::source(zone, network).map(|action| by_admin(action, tr!("Put this network into the zone {zone}", zone), about))
            }
            _ => {
                let name = form.value("name").trim();
                let about = tr!("It lets nothing in at first. Then you can put a network card or a network into it, and let something in there.");
                firewall::new_zone(&self.seen, name)
                    .map(|action| by_admin(action, tr!("Make the zone {zone}", zone = name), format!("{about}\n{}", anew())))
            }
        };
        step.map_or_else(Next::Say, Next::from)
    }

    fn put_card(&self, zone: &str, card: &str) -> Next {
        let note = [zone_note(zone), tr!("All that comes in through this card is then up to the rules of this zone, also after the next start.")];
        let note = note.into_iter().filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n");
        let title = tr!("Put {card} into the zone {zone}", card, zone);
        by_admin(firewall::card(zone, card), title, self.zone_warning(zone, note)).into()
    }

    // ---------- the chosen line ----------

    fn change_form(&self, item: &Item) -> Option<Form> {
        let look = &self.seen;
        let ok = tr!("Change");
        Some(match item {
            Item::State if look.kind == Kind::Firewalld => {
                let name =
                    |zone: &Zone| Some(zone_note(&zone.name)).filter(|n| !n.is_empty()).map_or(zone.name.clone(), |n| format!("{}: {n}", zone.name));
                let names = look.zones.iter().map(|zone| (name(zone), zone.name.clone())).collect();
                let logs = firewall::LOGS.map(|word| (capital(&level(word)), word.to_string())).to_vec();
                let fields = vec![
                    Field::choice("zone", tr!("Zone"), names).value(&look.zone),
                    Field::choice("log", tr!("Write what is blocked into the log"), logs).value(&look.log),
                ];
                Form::new(tr!("Zone of the firewall"), ok, fields).note(tr!("It counts for every network card that isn't in another zone."))
            }
            Item::State => {
                let levels = firewall::LEVELS.map(|word| (capital(&level(word)), word.to_string())).to_vec();
                Form::new(tr!("Log of the firewall"), ok, vec![Field::choice("log", tr!("Write into the log"), levels).value(&look.log)])
            }
            Item::Usual => {
                let mut fields = vec![];
                for (id, way, title) in
                    [("in", Way::In, tr!("Coming in")), ("out", Way::Out, tr!("Going out")), ("routed", Way::Through, tr!("Passed on"))]
                {
                    if look.usual.iter().any(|u| u.way == way && u.fixed) || way == Way::Through && look.kind == Kind::Nft {
                        continue;
                    }
                    let mut all = vec![Verdict::Allow, Verdict::Deny];
                    all.extend((look.kind == Kind::Ufw).then_some(Verdict::Reject));
                    let mut names: Names = all.iter().map(|v| (capital(&How(*v, way).text()), v.word().to_string())).collect();
                    let mut now = look.usual.iter().filter(|u| u.way == way).map(|u| u.verdict);
                    let first = now.next().unwrap_or(Verdict::Allow);
                    // such as one answer for IPv4 and another one for IPv6
                    let mixed = now.any(|other| other != first);
                    if mixed {
                        names.insert(0, (tr!("As it is, not everywhere the same"), String::new()));
                    }
                    fields.push(Field::choice(id, title, names).value(if mixed { "" } else { first.word() }));
                }
                if look.kind.list().is_some() && self.keeps() {
                    fields.push(keep_field());
                }
                Form::new(tr!("What happens to all else"), ok, fields)
            }
            Item::Zone(zone) => {
                let names = Target::ALL.map(|t| (capital(&t.text()), t.word().to_string())).to_vec();
                let fields = vec![Field::choice("target", tr!("All else"), names).value(zone.target.word())];
                Form::new(tr!("What the zone {zone} does with all else", zone = zone.name), ok, fields)
            }
            Item::Card(zone, card) => {
                let zones = self.zone_names().into_iter().filter(|(name, _)| name != zone).collect();
                Form::new(tr!("Another zone for {card}", card), ok, vec![Field::choice("zone", tr!("Zone"), zones)])
            }
            Item::Rule(rule) => {
                let text = if rule.text.is_empty() { &rule.what } else { &rule.text };
                Form::new(tr!("Change this rule"), ok, vec![Field::text("rule", tr!("Rule")).value(text).long()])
            }
            Item::Network(..) => return None,
        })
    }

    fn change(&self, item: &Item, form: &Form) -> Next {
        let look = &self.seen;
        let same = || Next::Say(tr!("That is so already."));
        match item {
            Item::State if look.kind == Kind::Firewalld => {
                let (zone, log) = (form.value("zone"), form.value("log"));
                let Some(action) = firewall::main_zone(look, zone, log) else { return same() };
                let mut about = vec![];
                if zone != look.zone {
                    about.push(tr!("The zone {zone} counts for every network card that isn't in another one.", zone));
                    about.push(zone_note(zone));
                }
                if log != look.log {
                    about.push(tr!("Writes into the log: {level}", level = level(log)));
                    about.push(anew());
                }
                about.retain(|line| !line.is_empty());
                let about = about.join("\n");
                let title = if zone == look.zone { tr!("Change the log of the firewall") } else { tr!("Use the zone {zone}", zone) };
                by_admin(action, title, if zone == look.zone { about.into() } else { self.zone_warning(zone, about) }).into()
            }
            Item::State => match firewall::usual(look, &[], form.value("log")) {
                Some(action) => {
                    let about = tr!("Writes into the log: {level}", level = level(form.value("log")));
                    by_admin(action, tr!("Change the log of the firewall"), about).into()
                }
                None => same(),
            },
            Item::Usual => {
                let of =
                    |id: &str, way: Way| Some((way, form.value(id))).filter(|(_, word)| !word.is_empty()).map(|(way, word)| (way, verdict(word)));
                let all: Vec<_> = [of("in", Way::In), of("out", Way::Out), of("routed", Way::Through)].into_iter().flatten().collect();
                let Some(action) = firewall::usual(look, &all, &look.log) else { return same() };
                let title = tr!("Change what happens to all else");
                if look.kind.list().is_some() {
                    let kept = form.ticked("kept");
                    return self.listed(format!("{action} {}", if kept { "kept" } else { "now" }), title, true, kept);
                }
                let words = all.iter().map(|(way, verdict)| How(*verdict, *way).text());
                let about = tr!("All that no rule is about: {list}", list = words.collect::<Vec<_>>().join(", "));
                let now = |way| look.usual.iter().find(|u| u.way == way).map(|u| u.verdict);
                let new = |way| all.iter().find(|(one, _)| *one == way).map(|(_, verdict)| *verdict).filter(|v| Some(*v) != now(way));
                let warn = [
                    new(Way::In).map(|verdict| if verdict == Verdict::Allow { everybody_in() } else { self.locked_out() }),
                    new(Way::Out).filter(|verdict| *verdict != Verdict::Allow).map(|_| cut_off()),
                ];
                by_admin(action, title, careful(about, &warn.into_iter().flatten().collect::<Vec<_>>().join("\n"))).into()
            }
            Item::Zone(zone) => {
                let target = Target::ALL.into_iter().find(|t| t.word() == form.value("target")).unwrap_or_default();
                if target == zone.target {
                    return same();
                }
                let about = format!("{}\n{}", tr!("All else in zone {zone}: {what}", zone = zone.name, what = target.text()), anew());
                let title = tr!("Change what happens to all else");
                let warn = match target {
                    Target::Accept => everybody_in(),
                    Target::Drop | Target::Reject => self.locked_out(),
                    Target::Usual if zone.target == Target::Accept && !self.has_ssh(&zone.name) => self.locked_out(),
                    Target::Usual => String::new(),
                };
                by_admin(zone.change(target), title, careful(about, &warn)).into()
            }
            Item::Card(_, card) => self.put_card(form.value("zone"), card),
            Item::Rule(Rule { mine: Some(mine), .. }) => match mine.replace(look.kind, form.value("rule")) {
                Ok(action) => self.listed(action, tr!("Change this rule"), true, true),
                Err(why) => Next::Say(why),
            },
            Item::Rule(_) | Item::Network(..) => Next::Nothing,
        }
    }

    fn remove(&self, item: &Item) -> Next {
        match item {
            Item::Rule(rule) => {
                let Some(action) = &rule.remove else { return Next::Nothing };
                let title = tr!("Remove the rule {name}", name = short(&rule.what));
                if rule.mine.is_some() {
                    return self.listed(action, title, true, true);
                }
                let note = if lets_ssh_in(rule) {
                    Part::Warn(self.locked_out())
                } else if rule.how.is_some_and(How::blocks) {
                    Part::Warn(tr!("This rule blocks something. Without it, that may come through."))
                } else {
                    tr!("What used it can't reach this PC any more. You can let it in again here.").into()
                };
                let which = told(rule);
                let note = match note {
                    Part::Warn(more) => Part::Warn(format!("{which}\n{more}")),
                    more => format!("{which}\n{}", more.text()).into(),
                };
                by_admin(action, title, note).into()
            }
            Item::Zone(zone) => match zone.delete() {
                Some(action) => {
                    by_admin(action, tr!("Delete the zone {zone}", zone = zone.name), format!("{}\n{}", tr!("Its rules go with it."), anew())).into()
                }
                None => Next::Nothing,
            },
            Item::Network(zone, network, action) => {
                let note = tr!("What comes from there is then up to the zone of the network card.");
                let warn = if self.is_open(zone) || self.has_ssh(zone) { self.locked_out() } else { String::new() };
                by_admin(action, tr!("Take {network} out of the zone", network), careful(note, &warn)).into()
            }
            _ => Next::Nothing,
        }
    }
}

impl Tool for Rules {
    type Act = Act;
    type Item = Item;
    type Seen = (Look, Near);
    fn has_fields(&self) -> bool {
        self.seen.kind == Kind::Firewalld && !self.seen.zones.is_empty()
    }

    fn page(pages: &mut Pages) -> &mut Firewall {
        &mut pages.firewall
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Firewall"),
            columns: vec![(tr!("What"), Wide::Rest(230.0)), (tr!("How"), Wide::Rest(190.0)), (tr!("From where"), Wide::Rest(250.0))],
            lead: tr!(
                "What may come into this PC from other computers, and what may go out. The app finds out by itself which firewall is in charge."
            ),
            find: String::new(),
            buttons: vec![
                Button::line(Act::Remove, tr!("Remove this…")),
                Button::line(Act::Change, tr!("Change this…")),
                Button::line(Act::Up, tr!("Move up…")),
                Button::line(Act::Down, tr!("Move down…")),
                Button::sometimes(Act::Open, tr!("Let something in…")),
                Button::sometimes(Act::Block, tr!("Block something…")),
                Button::sometimes(Act::More, tr!("More changes…")),
                Button::sometimes(Act::Keep, tr!("Keep for the next start…")),
                Button::sometimes(Act::Forget, tr!("Take back what isn't kept…")),
                Button::sometimes(Act::On, if self.seen.on { tr!("Load them at every start…") } else { tr!("Turn on the firewall…") }),
                Button::sometimes(Act::Off, tr!("Turn off the firewall…")),
            ],
        }
    }

    fn unlock(&self) -> Option<String> {
        Some(firewall::LOOK.into())
    }

    /// Whether nftables or iptables is on is a matter of the rules at work. Their services neither start nor stop when they are turned on or off.
    fn wants_rest(&self) -> bool {
        self.seen.kind.list().is_some()
    }

    fn read(&self) -> Read<Rules> {
        let all_zones = self.all_zones;
        Box::new(move |work, secret| {
            let look = secret.map_or_else(|| firewall::outside(&work.pc), |lines| Ok(firewall::read(lines)))?;
            firewall::understood(&work.pc, secret.unwrap_or_default(), &look);
            if look.kind == Kind::None {
                let names = [(Pm::Dnf, "firewalld"), (Pm::Zypper, "firewalld"), (Pm::None, "ufw")];
                let missing = Some(Missing { what: none_there(&work.pc), how: install_hint(work.system.pm, &names) });
                return Ok(Found { missing, seen: (look, Near::default()), ..Found::default() });
            }
            let near = Near {
                network: firewall::own_network(&work.pc).unwrap_or_default(),
                cards: firewall::cards(&work.pc),
                guests: repairs::guests(&work.pc).into_iter().collect::<Vec<_>>().join(", "),
                parts: if look.kind == Kind::Firewalld { services::parts_at_work(&work.pc, "firewalld.service") } else { vec![] },
            };
            let hint = match work.system.pm {
                pm @ Pm::Dnf => install_hint(pm, &[(pm, "iptables-services")]),
                pm @ Pm::Apt => install_hint(pm, &[(pm, "iptables-persistent")]),
                _ => String::new(),
            };
            let (things, note, can) = (things(&look, all_zones), note(&look, &hint), offers(&look));
            Ok(Found { things, note, can, whole: look.known, seen: (look, near), missing: None })
        })
    }

    fn took(&mut self, seen: (Look, Near)) {
        (self.seen, self.near) = seen;
    }

    fn above(&mut self, ui: &mut Ui) -> bool {
        ui.spacing_mut().item_spacing.x = worn(ui).px(8.0);
        let mut at = usize::from(self.all_zones);
        kit::text(ui, tr!("Show:"));
        let new = kit::choice(ui, &tr!("Which zones"), &mut at, &[tr!("Zones that are in use"), tr!("All zones")]);
        self.all_zones = at == 1;
        new
    }

    fn press(&mut self, act: Act, item: Option<&Item>, _: &List<Rules>, _: &mut Bridge) -> Next {
        let kind = self.seen.kind;
        match act {
            Act::Remove => item.map_or(Next::Nothing, |item| self.remove(item)),
            Act::Change => item.and_then(|item| self.change_form(item)).map_or(Next::Nothing, Next::Fill),
            Act::Up | Act::Down => {
                let Some(Item::Rule(Rule { mine: Some(mine), what, .. })) = item else { return Next::Nothing };
                let Some(action) = (if act == Act::Up { &mine.up } else { &mine.down }) else { return Next::Nothing };
                self.listed(action, tr!("Move the rule {name}", name = short(what)), true, true)
            }
            Act::Open => Next::Fill(self.rule_form(false)),
            Act::Block => Next::Fill(self.rule_form(true)),
            Act::More => Next::Fill(self.more_form()),
            Act::Keep if kind.list().is_some() => self.listed(firewall::save(kind), tr!("Keep the rules for the next start"), false, true),
            Act::Keep => {
                let note = tr!("All that firewalld does now also counts after the next start. What it was told only for later is gone.");
                by_admin(firewall::KEEP, tr!("Keep the rules for the next start"), note).into()
            }
            Act::Forget => {
                let note = tr!("firewalld goes back to the rules that it was told to keep. Those that only count until the next start are gone.");
                let ssh = self.seen.rules.iter().any(|rule| rule.kept == Kept::Now && lets_ssh_in(rule));
                let warn = if ssh { self.locked_out() } else { String::new() };
                by_admin(firewall::FORGET, tr!("Take back what isn't kept"), careful(note, &warn)).into()
            }
            Act::On => match firewall::turn_on(kind) {
                Some(action) => {
                    let title = if self.seen.on { tr!("Load the rules at every start") } else { tr!("Turn on the firewall") };
                    // iptables takes what is at work, and nftables what is in its file
                    let others = self.seen.is_loose();
                    let writes = self.seen.start.empty || kind == Kind::Iptables && others;
                    self.listed(action, title, !self.seen.on || kind == Kind::Nft && others, writes.then_some(true))
                }
                None => {
                    let others = self.seen.strangers.join(", ");
                    Next::Later(Box::new(move |pc| {
                        let mut fix = repairs::firewall(pc).ok_or_else(|| none_there(pc))?;
                        if !others.is_empty() {
                            fix.confirm += &format!("\n\n{}", firewall::strangers(&others));
                            fix.id += " anyway"; // the user knows of them now
                        }
                        Ok(fix)
                    }))
                }
            },
            Act::Off => {
                let mut note = tr!(
                    "Then every program that waits for a connection can be reached by others, now and after every start of the PC. You can turn it on again here."
                );
                if kind.list().is_some() {
                    let path = &self.seen.start.path;
                    let file = if path.is_empty() {
                        tr!(
                            "Your rules aren't in any file that is loaded. A copy of them is kept in {path}.",
                            path = format!("/var/lib/tux-crew/{}", if kind == Kind::Nft { "nftables" } else { "iptables" })
                        )
                    } else {
                        tr!("What is in {path} stays as it is, but it isn't loaded any more.", path)
                    };
                    let loose = if !path.is_empty() && self.seen.is_loose() {
                        tr!("The rules at work are others. A copy of them is kept.")
                    } else {
                        String::new()
                    };
                    let lines = [file, loose, tr!("What other programs have made stays, too.")];
                    lines.iter().filter(|line| !line.is_empty()).for_each(|line| note += &format!("\n{line}"));
                    // which rules those are is listed first
                    return Next::Listed(Box::new(Listed {
                        fix: by_admin(firewall::OFF, tr!("Turn off the firewall"), ""),
                        wait: tr!("Looking what this changes. Nothing happens yet."),
                        note: Box::new(move |lines| Part::Warn(format!("{}\n\n{note}", firewall::changes(kind, &lines).0))),
                    }));
                }
                if self.near.parts.iter().any(|name| name == "fail2ban.service") {
                    note += &format!(
                        "\n{}",
                        tr!("fail2ban is stopped with it. If it blocks with the help of firewalld, nobody is blocked until firewalld runs again.")
                    );
                }
                by_admin(firewall::OFF, tr!("Turn off the firewall"), Part::Warn(note)).into()
            }
        }
    }

    fn filled(&mut self, act: Act, item: Option<&Item>, form: &Form) -> Next {
        match act {
            Act::Open | Act::Block => self.new_rule(form, act == Act::Block),
            Act::More => self.more(form),
            _ => item.map_or(Next::Nothing, |item| self.change(item, form)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_ssh;

    #[test]
    fn port_22_in_a_range() {
        for what in
            ["22/tcp", "22", "22,80/tcp", "20:30/tcp (v6)", "192.0.2.1 1:1024/tcp on eth0", "tcp 80, tcp 20-30", "20-30/tcp", "OpenSSH", "ssh"]
        {
            assert!(is_ssh(what), "{what}");
        }
        for what in ["22/udp", "udp 22", "udp 20-30, tcp 80", "2222/tcp", "23:30/tcp", "192.168.22.22", "Everything", "", "80/tcp"] {
            assert!(!is_ssh(what), "{what}");
        }
    }
}
