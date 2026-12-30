// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! VLANs and bonds: several networks in one cable, and several cables that work as one. NetworkManager sets them up.

use std::net::Ipv4Addr;

use crate::network::{Connection, Device, Net, commands, connections, is_server, unread};
use crate::pc::{Emit, Pc, Stopper};
use crate::step::{Job, ended, job};
use crate::tr;

/// The longest name that a network device can have.
const LONGEST: usize = 15;
/// How long a connection may take, in seconds: asking for an address alone takes up to 45.
const WAIT: &str = "90";

/// Which address the PC has in this network.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Ip {
    /// The network gives it one.
    #[default]
    Auto,
    /// None at all: only VLANs or virtual machines use it.
    None,
    Own {
        /// "192.168.20.5/24"
        address: String,
        /// "" when there is none.
        gateway: String,
        dns: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Vlan {
    pub name: String,
    /// The device whose cable it is in.
    pub parent: String,
    pub number: u16,
    pub ip: Ip,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Bond {
    pub name: String,
    /// One of `modes`.
    pub mode: String,
    /// The card that is used as long as it works. "": any.
    pub first: String,
    pub cards: Vec<String>,
    pub ip: Ip,
}

/// Only one of the cards works at a time.
pub const BACKUP: &str = "active-backup";

/// How the cards of a bond can share the work: the word for it, and what it means.
pub fn modes() -> Vec<(&'static str, String)> {
    vec![
        (BACKUP, tr!("One works, another takes over when it fails")),
        ("balance-alb", tr!("All share the work, in both directions")),
        ("balance-tlb", tr!("All share what is sent, one receives")),
        ("802.3ad", tr!("LACP: all share the work (set up the switch too)")),
        ("balance-xor", tr!("A fixed cable for each other device (set up the switch too)")),
        ("balance-rr", tr!("In turns, packet by packet (set up the switch too)")),
        ("broadcast", tr!("Everything through all cables (set up the switch too)")),
    ]
}

impl Ip {
    /// From what somebody has typed.
    pub fn own(address: &str, gateway: &str, dns: &str) -> Result<Ip, String> {
        let wrong = || tr!("Write the address with the size of its network, such as {example}", example = "192.168.20.5/24");
        let (address, size) = address.trim().split_once('/').ok_or_else(wrong)?;
        let (Ok(own), Ok(size @ 1..=32)) = (address.trim().parse::<Ipv4Addr>(), size.trim().parse::<u32>()) else { return Err(wrong()) };
        let mask = u32::MAX << (32 - size);
        let gateway = gateway.trim();
        if !gateway.is_empty() {
            let Ok(way) = gateway.parse::<Ipv4Addr>() else {
                return Err(tr!("Write the way out in numbers, such as {example}", example = "192.168.20.1"));
            };
            if way.to_bits() & mask != own.to_bits() & mask || way == own {
                return Err(tr!("The way out has to be another address in the same network."));
            }
        }
        let dns: Vec<String> = dns.split([',', ' ']).filter(|one| !one.is_empty()).map(String::from).collect();
        if !dns.iter().all(|one| is_server(one) && !one.split('#').next().is_some_and(|one| one.contains(':'))) {
            return Err(tr!("Write the DNS in numbers, such as {example}", example = "9.9.9.9"));
        }
        Ok(Ip::Own { address: format!("{own}/{size}"), gateway: gateway.into(), dns })
    }

    /// The settings for it. was: those of a connection that has some already.
    fn words(&self, was: Option<&Connection>) -> Vec<[String; 2]> {
        if was.is_some_and(|c| Ip::of(c) == *self) {
            return vec![]; // there can be more to it than what is shown here
        }
        let set = |key: &str, value: &str| [key.to_string(), value.to_string()];
        let had = |key: &str, value: &str| was.is_some_and(|c| c.get(key) == value);
        // with an own address, the names were looked up at an address of that network
        let nothing =
            if had("ipv4.method", "manual") { ["ipv4.addresses", "ipv4.gateway", "ipv4.dns"].map(|key| set(key, "")).into() } else { vec![] };
        let mut words = match self {
            Ip::Auto => [vec![set("ipv4.method", "auto")], nothing].concat(),
            Ip::None => [vec![set("ipv4.method", "disabled")], nothing, vec![set("ipv6.method", "disabled")]].concat(),
            Ip::Own { address, gateway, dns } => {
                let all: Vec<&str> = std::iter::once(address.as_str()).chain(was.into_iter().flat_map(other_addresses)).collect();
                vec![
                    set("ipv4.method", "manual"),
                    set("ipv4.addresses", &all.join(",")),
                    set("ipv4.gateway", gateway),
                    set("ipv4.dns", &dns.join(" ")),
                ]
            }
        };
        if *self != Ip::None && had("ipv4.method", "disabled") && had("ipv6.method", "disabled") {
            words.push(set("ipv6.method", "auto"));
        }
        words
    }

    fn of(c: &Connection) -> Ip {
        match c.get("ipv4.method") {
            "manual" => Ip::Own {
                address: c.get("ipv4.addresses").split(',').next().unwrap_or_default().trim().into(),
                gateway: c.get("ipv4.gateway").into(),
                dns: c.get("ipv4.dns").split([',', ' ']).filter(|one| !one.is_empty()).map(String::from).collect(),
            },
            "disabled" => Ip::None,
            _ => Ip::Auto,
        }
    }

    fn gateway(&self) -> Option<&str> {
        match self {
            Ip::Own { gateway, .. } if !gateway.is_empty() => Some(gateway),
            _ => None,
        }
    }
}

/// All own addresses but the first one, which is the one that can be changed here.
pub fn other_addresses(c: &Connection) -> Vec<&str> {
    let all = if c.get("ipv4.method") == "manual" { c.get("ipv4.addresses") } else { "" };
    all.split(',').map(str::trim).skip(1).filter(|one| !one.is_empty()).collect()
}

// ---------- what there is ---------------------------------------------------------

impl Connection {
    pub fn vlan(&self) -> bool {
        self.kind == "vlan"
    }
    pub fn bond(&self) -> bool {
        self.kind == "bond"
    }
    /// The device that it makes or uses. "": any that fits.
    pub fn device(&self) -> &str {
        self.get("connection.interface-name")
    }
}

/// The bond that a connection belongs to, as one of its cards.
pub fn bond_of<'a>(net: &'a Net, c: &Connection) -> Option<&'a Connection> {
    let whose = c.get("connection.master");
    let is_it = |bond: &&Connection| bond.bond() && [&bond.uuid, bond.device(), &bond.name].contains(&whose);
    if whose.is_empty() || c.get("connection.slave-type") != "bond" { None } else { net.connections.iter().find(is_it) }
}

/// The connections of the cards of a bond, and the cards. None: it isn't known now which card it is.
fn cards_of<'a>(net: &'a Net, bond: &Connection) -> Vec<(&'a Connection, Option<&'a str>)> {
    let mine = net.connections.iter().filter(|c| bond_of(net, c).is_some_and(|one| one.uuid == bond.uuid));
    let card = |c: &'a Connection| {
        let uses = || net.devices.iter().find(|d| d.kind == "ethernet" && c.is_of(d)).map(|d| d.name.as_str());
        Some(c.device()).filter(|card| !card.is_empty()).or_else(uses)
    };
    mine.map(|c| (c, card(c))).collect()
}

pub fn vlan(net: &Net, c: &Connection) -> Option<Vlan> {
    let parent = c.get("vlan.parent");
    // it can also be the name of a connection
    let of = net.connections.iter().find(|one| one.uuid == parent).map(Connection::device).filter(|name| !name.is_empty());
    let number = c.get("vlan.id").parse().ok()?;
    c.vlan().then(|| Vlan { name: c.name.clone(), parent: of.unwrap_or(parent).into(), number, ip: Ip::of(c) })
}

/// The options of a bond, such as "mode" and "active-backup".
fn options(c: &Connection) -> Vec<(&str, &str)> {
    c.get("bond.options").split(',').filter_map(|one| one.trim().split_once('=')).collect()
}

/// The word for a way of sharing, which can also be a number.
fn mode(word: &str) -> &str {
    const NUMBERS: [&str; 7] = ["balance-rr", BACKUP, "balance-xor", "broadcast", "802.3ad", "balance-tlb", "balance-alb"];
    word.parse().ok().and_then(|n: usize| NUMBERS.get(n).copied()).unwrap_or(word)
}

pub fn bond(net: &Net, c: &Connection) -> Option<Bond> {
    let options = options(c);
    let option = |name: &str| options.iter().find(|(key, _)| *key == name).map_or("", |(_, value)| *value);
    let cards = cards_of(net, c).into_iter().filter_map(|(_, card)| card.map(String::from)).collect();
    let mode = Some(mode(option("mode"))).filter(|mode| !mode.is_empty()).unwrap_or("balance-rr").to_string();
    c.bond().then(|| Bond { name: c.name.clone(), mode, first: option("primary").into(), cards, ip: Ip::of(c) })
}

/// NetworkManager looks after it, and it is no part of a bond or a bridge.
fn is_free(net: &Net, d: &Device) -> bool {
    let is_part = net.connections.iter().any(|c| c.is_of(d) && !c.get("connection.master").is_empty());
    d.state != "unmanaged" && !d.state.contains("external") && !is_part
}

/// The devices that a VLAN can be in. Those that other programs made for themselves aren't among them, nor the cards of a bond.
pub fn parents(net: &Net) -> Vec<String> {
    let fits = |d: &&Device| matches!(d.kind.as_str(), "ethernet" | "bond" | "team" | "bridge") && is_free(net, d);
    let bonds = net.connections.iter().filter(|c| c.bond() && c.on);
    let taken: Vec<&str> = bonds.flat_map(|bond| cards_of(net, bond)).filter_map(|(_, card)| card).collect();
    net.devices.iter().filter(fits).filter(|d| !taken.contains(&d.name.as_str())).map(|d| d.name.clone()).collect()
}

/// The network cards that a bond can have: those that no other one has. mine: the bond, if there is one already.
pub fn cards(net: &Net, mine: Option<&Connection>) -> Vec<String> {
    let of_mine = mine.map(|bond| cards_of(net, bond)).unwrap_or_default();
    let others = net.connections.iter().filter(|c| c.bond() && mine.is_none_or(|mine| mine.uuid != c.uuid));
    let taken: Vec<&str> = others.flat_map(|bond| cards_of(net, bond)).filter_map(|(_, card)| card).collect();
    let there = net.devices.iter().filter(|d| d.kind == "ethernet" && is_free(net, d)).map(|d| d.name.as_str());
    let mut all: Vec<&str> = of_mine.iter().filter_map(|(_, card)| *card).chain(there).filter(|card| !taken.contains(card)).collect();
    all.sort_unstable();
    all.dedup();
    all.into_iter().map(String::from).collect()
}

/// The VLANs that don't work without this connection. A network card itself is there without one, a bond isn't.
pub fn vlans_on<'a>(net: &'a Net, c: &Connection) -> Vec<&'a str> {
    let is_named = |parent: &str| parent == c.uuid || c.bond() && parent == c.device();
    let on = |one: &&Connection| one.vlan() && is_named(one.get("vlan.parent"));
    net.connections.iter().filter(on).map(|one| one.name.as_str()).collect()
}

// ---------- setting them up -------------------------------------------------------

/// What NetworkManager is told.
#[derive(Debug, Clone, PartialEq, Default)]
struct Plan {
    /// "vlan" or "bond".
    kind: &'static str,
    /// The device that it is.
    device: String,
    /// The settings, and what they were before. Without a connection from before: none.
    words: Vec<[String; 2]>,
    back: Vec<[String; 2]>,
    before: Option<Connection>,
    /// Cards that the bond gets.
    more: Vec<String>,
    /// The connections of cards that it loses, each with what it calls the bond.
    less: Vec<[String; 2]>,
    /// The device keeps its name, but has to be made anew.
    anew: bool,
    /// The connections that use these cards now.
    stood: Vec<String>,
    gateway: Option<String>,
}

fn name_of(text: &str, usual: String) -> Result<String, String> {
    let name = text.trim();
    if name.len() > 100 || name.contains(char::is_control) {
        return Err(tr!("Choose a shorter name, in one line."));
    }
    Ok(if name.is_empty() { usual } else { name.into() })
}

fn used(net: &Net, device: &str, but: Option<&Connection>) -> bool {
    let other = |c: &&Connection| but.is_none_or(|but| but.uuid != c.uuid);
    net.devices.iter().any(|d| d.name == device && but.is_none_or(|but| but.device() != device))
        || net.connections.iter().filter(other).any(|c| c.device() == device && (c.vlan() || c.bond()))
}

fn vlan_device(parent: &str, number: u16) -> String {
    let name = format!("{parent}.{number}");
    if name.len() > LONGEST { format!("vlan{number}") } else { name }
}

/// The job for a new VLAN, or for a change of the one that is there.
pub fn set_vlan(net: &Net, was: Option<&Connection>, new: &Vlan, stopper: Stopper) -> Result<Job, String> {
    Ok(work(vlan_plan(net, was, new)?, stopper))
}

fn vlan_plan(net: &Net, was: Option<&Connection>, new: &Vlan) -> Result<Plan, String> {
    readable(was)?;
    if !(1..=4094).contains(&new.number) {
        return Err(tr!("The number has to be between 1 and 4094. The one who runs the network knows it."));
    }
    if new.parent.is_empty() {
        return Err(tr!("Choose the cable that it is in."));
    }
    let name = name_of(&new.name, format!("VLAN {}", new.number))?;
    let old = was.and_then(|c| vlan(net, c));
    // somebody can have given it a name of their own
    let device = match (was, &old) {
        (Some(c), Some(old)) if c.device() != vlan_device(&old.parent, old.number) && !c.device().is_empty() => c.device().to_string(),
        _ => vlan_device(&new.parent, new.number),
    };
    let same = |c: &&Connection| {
        was.is_none_or(|was| was.uuid != c.uuid) && vlan(net, c).is_some_and(|one| (&one.parent, one.number) == (&new.parent, new.number))
    };
    if let Some(other) = net.connections.iter().find(same) {
        return Err(tr!("There is one with this number in this cable already: {name}", name = other.name));
    }
    if used(net, &device, was) {
        return Err(tr!("There is a device with the name {name} already.", name = device));
    }
    let set = |key: &str, value: &str| [key.to_string(), value.to_string()];
    let mut words = vec![set("connection.id", &name), set("connection.interface-name", &device), set("vlan.id", &new.number.to_string())];
    // one that is named by its connection stays like that
    if old.as_ref().is_none_or(|old| old.parent != new.parent) {
        words.push(set("vlan.parent", &new.parent));
    }
    words.extend(new.ip.words(was));
    let anew = was.is_some_and(|c| c.device() == device) && old.is_none_or(|old| (old.parent, old.number) != (new.parent.clone(), new.number));
    Ok(Plan { anew, ..plan("vlan", device, words, was, new.ip.gateway()) })
}

/// Nobody could put back what isn't known.
fn readable(was: Option<&Connection>) -> Result<(), String> {
    if was.is_some_and(|c| c.settings.is_empty()) { Err(unread()) } else { Ok(()) }
}

fn plan(kind: &'static str, device: String, words: Vec<[String; 2]>, was: Option<&Connection>, gateway: Option<&str>) -> Plan {
    let old = |c: &Connection, key: &String| match key.as_str() {
        "connection.id" => c.name.clone(),
        // "-1 (default)"
        "connection.autoconnect-slaves" => c.get(key).split(' ').next().unwrap_or_default().into(),
        _ => c.get(key).to_string(),
    };
    let back = was.map(|c| words.iter().map(|[key, _]| [key.clone(), old(c, key)]).collect()).unwrap_or_default();
    Plan { kind, device, words, back, before: was.cloned(), gateway: gateway.map(String::from), ..Plan::default() }
}

/// The job for a new bond, or for a change of the one that is there.
pub fn set_bond(net: &Net, was: Option<&Connection>, new: &Bond, stopper: Stopper) -> Result<Job, String> {
    Ok(work(bond_plan(net, was, new)?, stopper))
}

fn bond_plan(net: &Net, was: Option<&Connection>, new: &Bond) -> Result<Plan, String> {
    readable(was)?;
    if new.cards.len() < 2 {
        return Err(tr!("A bond needs at least two network cards."));
    }
    if !modes().iter().any(|(word, _)| *word == new.mode) {
        return Err(tr!("Choose how the cards share the work."));
    }
    if net.netplan && !new.first.is_empty() {
        // NetworkManager crashes when it reads that again
        return Err(tr!("This system can't store which card is used first. Choose “{any}”.", any = tr!("Any")));
    }
    let free = || (0..100).map(|n| format!("bond{n}")).find(|name| !used(net, name, None)).unwrap_or_default();
    let device = was.map(|c| c.device().to_string()).filter(|name| !name.is_empty()).unwrap_or_else(free);
    let name = name_of(&new.name, device.clone())?;
    let set = |key: &str, value: &str| [key.to_string(), value.to_string()];
    let mut options: Vec<(String, String)> = vec![("mode".into(), new.mode.clone())];
    let old: Vec<(&str, &str)> = was.map(self::options).unwrap_or_default();
    // the finer ones only fit the way that they were made for
    let same = old.iter().any(|(key, value)| *key == "mode" && mode(value) == new.mode);
    let kept = old.iter().filter(|(key, _)| !matches!(*key, "mode" | "primary") && (same || *key == "miimon"));
    options.extend(kept.map(|(key, value)| (key.to_string(), value.to_string())));
    if !options.iter().any(|(key, _)| matches!(key.as_str(), "miimon" | "arp_interval")) {
        options.push(("miimon".into(), "100".into())); // it looks ten times a second whether a cable still works
    }
    if new.mode == BACKUP && new.cards.contains(&new.first) {
        options.push(("primary".into(), new.first.clone()));
    }
    let options: Vec<String> = options.iter().map(|(key, value)| format!("{key}={value}")).collect();
    let mut words = vec![set("connection.id", &name), set("bond.options", &options.join(",")), set("connection.autoconnect-slaves", "1")];
    if was.is_none_or(|c| c.device().is_empty()) {
        words.push(set("connection.interface-name", &device));
    }
    words.extend(new.ip.words(was));
    let mut plan = plan("bond", device, words, was, new.ip.gateway());
    let had = was.map(|c| cards_of(net, c)).unwrap_or_default();
    plan.more = new.cards.iter().filter(|card| !had.iter().any(|(_, one)| one.is_some_and(|one| one == card.as_str()))).cloned().collect();
    let goes = |card: Option<&str>| card.is_some_and(|card| !new.cards.iter().any(|one| one == card));
    plan.less = had.iter().filter(|(_, card)| goes(*card)).map(|(c, _)| [c.uuid.clone(), c.get("connection.master").to_string()]).collect();
    let uses = |card: &String| {
        let device = net.devices.iter().find(|d| d.name == *card)?;
        net.connections.iter().find(|c| c.is_of(device)).map(|c| c.uuid.clone())
    };
    plan.stood = plan.more.iter().filter_map(uses).collect();
    Ok(plan)
}

/// nmcli with some words, and settings with their values.
pub(crate) fn told(pc: &Pc, emit: &mut dyn Emit, stopper: &Stopper, words: &[&str], set: &[[String; 2]]) -> i32 {
    let words: Vec<&str> = words.iter().copied().chain(set.iter().flatten().map(String::as_str)).collect();
    commands(pc, emit, stopper, &words)
}

/// Does the way out answer? Some don't answer a ping, but then the PC still finds out who they are.
fn answers(pc: &Pc, device: &str, gateway: &str) -> Option<bool> {
    if !pc.have("ping") {
        return None;
    }
    Some((0..3).any(|_| {
        pc.run_for(20.0, ["ping", "-c", "2", "-W", "2", "-I", device, gateway]).0 == 0
            || pc.run_for(10.0, ["ip", "neigh", "show", "to", gateway, "dev", device]).1.contains("lladdr")
    }))
}

/// Sets it up, connects it, and puts everything back if that doesn't work.
fn work(plan: Plan, stopper: Stopper) -> Job {
    job(move |pc, emit| {
        let calm = Stopper::default(); // what tidies up isn't stopped halfway
        let Some(known) = connections(pc).map(|all| all.into_iter().map(|c| c.uuid).collect::<Vec<_>>()) else {
            emit.line(&tr!("NetworkManager doesn't answer right now, so nothing was changed."));
            return ended::FAILED;
        };
        // None: nobody knows, also when one of them doesn't say what it is for
        let new_ones = |pc: &Pc| -> Option<Vec<Connection>> {
            let made = |c: &Connection| (c.kind == plan.kind && c.device() == plan.device) || c.get("connection.master") == plan.device;
            let all = connections(pc)?.into_iter().filter(|c| !known.contains(&c.uuid)).collect::<Vec<_>>();
            all.iter().all(|c| !c.settings.is_empty()).then(|| all.into_iter().filter(made).collect())
        };
        let change = |pc: &Pc, emit: &mut dyn Emit, uuid: &str, set: &[[&str; 2]]| {
            let words: Vec<&str> = ["connection", "modify", "uuid", uuid].into_iter().chain(set.iter().flatten().copied()).collect();
            commands(pc, emit, &calm, &words) == 0
        };
        // none of them connects by itself before it is known to work
        let card = |pc: &Pc, emit: &mut dyn Emit, name: &str| {
            let title = format!("{}: {name}", plan.device);
            let words = [
                "connection",
                "add",
                "type",
                "ethernet",
                "con-name",
                &title,
                "ifname",
                name,
                "connection.master",
                &plan.device,
                "connection.slave-type",
                "bond",
                "connection.autoconnect",
                "no",
                "connection.autoconnect-priority",
                "10",
            ];
            commands(pc, emit, &calm, &words) == 0
        };
        let first = match &plan.before {
            Some(c) => told(pc, emit, &calm, &["connection", "modify", "uuid", &c.uuid], &plan.words),
            None => told(pc, emit, &calm, &["connection", "add", "type", plan.kind, "connection.autoconnect", "no"], &plan.words),
        };
        if first != 0 {
            emit.line(&tr!("NetworkManager didn't take this, so nothing was changed."));
            return ended::FAILED;
        }
        // a card that still belongs to the bond would come up with it
        let made = plan.less.iter().all(|[uuid, _]| change(pc, emit, uuid, &[["connection.master", ""], ["connection.slave-type", ""]]))
            && plan.more.iter().all(|name| card(pc, emit, name));
        let uuid = match &plan.before {
            Some(c) => Some(c.uuid.clone()),
            None => new_ones(pc).into_iter().flatten().find(|c| c.kind == plan.kind).map(|c| c.uuid),
        };
        let goes = |pc: &Pc, emit: &mut dyn Emit, stopper: &Stopper, uuid: &str| {
            commands(pc, emit, stopper, &["--wait", WAIT, "connection", "up", "uuid", uuid]) == 0
        };
        // one that is there with another number or in another cable can't be used for this
        let ends = |pc: &Pc, emit: &mut dyn Emit, uuid: &str| {
            if plan.anew && connections(pc).is_some_and(|all| all.iter().any(|c| c.uuid == uuid && c.on)) {
                commands(pc, emit, &calm, &["--wait", WAIT, "connection", "down", "uuid", uuid]);
            }
        };
        let tries = plan.before.as_ref().is_none_or(|c| c.on);
        let mut why = String::new();
        if let (true, true, Some(uuid)) = (made, tries, &uuid) {
            ends(pc, emit, uuid);
        }
        let works = match &uuid {
            _ if !made => false,
            Some(_) if !tries => true,
            Some(uuid) if !goes(pc, emit, &stopper, uuid) => {
                why = tr!("It didn't connect.");
                false
            }
            Some(_) => plan.gateway.as_ref().is_none_or(|gateway| match answers(pc, &plan.device, gateway) {
                Some(true) => true,
                Some(false) => {
                    why = tr!("The way out, {address}, doesn't answer.", address = gateway);
                    false
                }
                None => {
                    emit.line(&tr!(
                        "Whether the way out, {address}, answers couldn't be checked, because the program ping isn't there.",
                        address = gateway
                    ));
                    true
                }
            }),
            None => false,
        };
        if works {
            let new = new_ones(pc);
            let mut done = new.is_some();
            for c in new.into_iter().flatten() {
                done &= change(pc, emit, &c.uuid, &[["connection.autoconnect", "yes"]]);
            }
            for [old, _] in &plan.less {
                done &= commands(pc, emit, &calm, &["--wait", WAIT, "connection", "delete", "uuid", old]) == 0;
            }
            if !tries {
                emit.line(&tr!("It isn't connected now, so this couldn't be tried out."));
            }
            if !done {
                emit.line(&tr!(
                    "It is set up, but not all of the rest worked: it may not connect by itself, or an old connection is still in the list."
                ));
            }
            return if done { ended::DONE } else { ended::PARTLY };
        }
        // back to how it was
        let new = new_ones(pc);
        let mut back = new.is_some();
        for c in new.into_iter().flatten() {
            back &= commands(pc, emit, &calm, &["--wait", WAIT, "connection", "delete", "uuid", &c.uuid]) == 0;
        }
        for [uuid, bond] in &plan.less {
            back &= change(pc, emit, uuid, &[["connection.master", bond], ["connection.slave-type", "bond"]]);
        }
        if let Some(c) = &plan.before {
            // its cards have to come up with it, also when they didn't by themselves before
            const CARDS: &str = "connection.autoconnect-slaves";
            let cards = plan.back.iter().find(|[key, _]| key == CARDS);
            let words: Vec<[String; 2]> = plan.back.iter().filter(|[key, _]| key != CARDS).cloned().collect();
            ends(pc, emit, &c.uuid);
            back &= told(pc, emit, &calm, &["connection", "modify", "uuid", &c.uuid], &words) == 0;
            if made && c.on {
                back &= goes(pc, emit, &calm, &c.uuid);
            }
            if let Some([key, value]) = cards {
                back &= change(pc, emit, &c.uuid, &[[key, value]]);
            }
        }
        if made {
            for uuid in &plan.stood {
                back &= goes(pc, emit, &calm, uuid);
            }
        }
        let now =
            if back { tr!("Everything is again as it was.") } else { tr!("Not all of it could be put back. Look at the connections in the list.") };
        emit.line(format!("{why} {now}").trim());
        if stopper.stopped() { ended::STOPPED } else { ended::FAILED }
    })
}

/// The words for nmcli that forget a connection, with the cards of a bond.
pub fn forget(net: &Net, c: &Connection) -> Vec<String> {
    // the PC may have to end several connections for it
    let mut words: Vec<String> = ["--wait", WAIT, "connection", "delete", "uuid", &c.uuid].map(String::from).into();
    if c.bond() {
        words.extend(cards_of(net, c).into_iter().flat_map(|(card, _)| ["uuid".to_string(), card.uuid.clone()]));
    }
    words
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::cleanup::made_up::Home;
    use crate::network::{self, ETHERNET};

    const LIST: &str =
        "u1:802-3-ethernet:yes:Wired\nu2:vlan:no:Guests\nu3:bond:yes:Both\nu4:802-3-ethernet:yes:first\nu5:802-3-ethernet:yes:second\n";
    const DEVICES: &str = "enp5s0:ethernet:connected:Wired:u1\nenp6s0:ethernet:connected:first:u4\nenp7s0:ethernet:connected:second:u5\nenp8s0:ethernet:disconnected::\nenp9s0:ethernet:connected (externally):enp9s0:u9\nbond0:bond:connected:Both:u3\nveth1:ethernet:unmanaged::\n";
    const SAVED: &str = "connection.uuid:u1\nconnection.interface-name:enp5s0\nipv4.method:auto\n\nconnection.uuid:u2\nconnection.interface-name:enp5s0.20\nvlan.parent:u1\nvlan.id:20\nipv4.method:manual\nipv4.addresses:192.168.20.5/24, 192.168.20.6/24\nipv4.gateway:192.168.20.1\nipv4.dns:9.9.9.9,1.1.1.1\nipv6.method:auto\n\nconnection.uuid:u3\nconnection.interface-name:bond0\nconnection.autoconnect-slaves:-1 (default)\nbond.options:mode=4,miimon=200,lacp_rate=fast\nipv4.method:disabled\nipv6.method:disabled\n\nconnection.uuid:u4\nconnection.interface-name:enp6s0\nconnection.master:bond0\nconnection.slave-type:bond\n\nconnection.uuid:u5\nconnection.interface-name:\nconnection.master:u3\nconnection.slave-type:bond\n";

    type Did = Arc<Mutex<Vec<String>>>;

    /// A NetworkManager that remembers what was added and deleted. up: does it connect?
    fn made_up(home: &Home, up: impl Fn(&str) -> bool + Send + Sync + 'static) -> (Pc, Did) {
        with_settings(home, up, true)
    }

    /// known: it can say what the new ones are.
    fn with_settings(home: &Home, up: impl Fn(&str) -> bool + Send + Sync + 'static, known: bool) -> (Pc, Did) {
        let did: Did = Did::default();
        let log = did.clone();
        let pc = home.pc.clone().answers(move |cmd| {
            let mut did = log.lock().unwrap();
            let added: Vec<Vec<String>> =
                did.iter().filter_map(|line| line.strip_prefix("add ")).map(|line| line.split('|').map(String::from).collect()).collect();
            let new = |n: usize| !did.iter().any(|line| line.contains(&format!("delete uuid n{n}")));
            let after = |words: &[String], key: &str| words.iter().position(|w| w == key).map_or(String::new(), |at| words[at + 1].clone());
            let out = match cmd {
                ["nmcli"] | ["ping"] | ["ip"] => String::new(),
                ["nmcli", .., "device"] => DEVICES.into(),
                ["nmcli", .., "device", "show"] => String::new(),
                ["nmcli", "-t", .., "connection", "show"] => {
                    let kind = |words: &[String]| if words[0] == "ethernet" { ETHERNET.to_string() } else { words[0].clone() };
                    let more = added.iter().enumerate().filter(|(n, _)| new(*n)).map(|(n, words)| format!("n{n}:{}:no:new {n}\n", kind(words)));
                    LIST.to_string() + &more.collect::<String>()
                }
                ["nmcli", "-t", _, _, _, _, "connection", "show", "uuid", ..] if !added.is_empty() && !known => {
                    return Some((10, String::new()));
                }
                ["nmcli", "-t", _, _, _, _, "connection", "show", "uuid", ..] => {
                    let one = |(n, words): (usize, &Vec<String>)| {
                        let device = after(words, "ifname") + &after(words, "connection.interface-name");
                        format!(
                            "\nconnection.uuid:n{n}\nconnection.interface-name:{device}\nconnection.master:{}\n",
                            after(words, "connection.master")
                        )
                    };
                    SAVED.to_string() + &added.iter().enumerate().filter(|(n, _)| new(*n)).map(one).collect::<String>()
                }
                ["nmcli", "connection", "add", "type", rest @ ..] => {
                    did.push(format!("add {}", rest.join("|")));
                    String::new()
                }
                ["nmcli", "--wait", _, "connection", "up", "uuid", uuid] => {
                    did.push(format!("up {uuid}"));
                    return Some((if up(uuid) { 0 } else { 4 }, String::new()));
                }
                ["nmcli", "connection", rest @ ..] | ["nmcli", "--wait", _, "connection", rest @ ..] => {
                    did.push(rest.join(" "));
                    String::new()
                }
                ["ping", ..] => return Some((1, String::new())),
                ["ip", "neigh", .., "to", gateway, "dev", _] => {
                    (if *gateway == "192.168.20.1" { "192.168.20.1 lladdr 52:54:00:12:34:56 STALE" } else { "" }).into()
                }
                _ => return None,
            };
            Some((0, out))
        });
        (pc, did)
    }

    fn read(pc: &Pc) -> Net {
        network::read(pc).unwrap()
    }

    fn done(pc: &Pc, did: &Did, job: Result<Job, String>) -> (i32, Vec<String>, Vec<String>) {
        did.lock().unwrap().clear();
        let mut out = vec![];
        let code = job.unwrap()(pc, &mut out).code;
        (code, std::mem::take(&mut *did.lock().unwrap()), out)
    }

    #[test]
    fn what_there_is() {
        let home = Home::new();
        let (pc, _) = made_up(&home, |_| true);
        let net = read(&pc);
        let [wired, guests, both, ..] = &net.connections[..] else { panic!() };
        let ip = Ip::Own { address: "192.168.20.5/24".into(), gateway: "192.168.20.1".into(), dns: vec!["9.9.9.9".into(), "1.1.1.1".into()] };
        assert_eq!(vlan(&net, guests), Some(Vlan { name: "Guests".into(), parent: "enp5s0".into(), number: 20, ip }));
        let cards_there = vec!["enp6s0".to_string(), "enp7s0".into()];
        assert_eq!(
            bond(&net, both),
            Some(Bond { name: "Both".into(), mode: "802.3ad".into(), first: String::new(), cards: cards_there, ip: Ip::None })
        );
        assert_eq!((vlan(&net, both), bond(&net, wired)), (None, None));
        assert_eq!(bond_of(&net, &net.connections[4]).map(|c| &*c.uuid), Some("u3"));
        assert_eq!(parents(&net), ["enp5s0", "enp8s0", "bond0"]);
        assert_eq!(cards(&net, None), ["enp5s0", "enp8s0"]);
        assert_eq!(cards(&net, Some(both)), ["enp5s0", "enp6s0", "enp7s0", "enp8s0"]);
        assert_eq!(forget(&net, both).join(" "), "--wait 90 connection delete uuid u3 uuid u4 uuid u5");
        assert_eq!(vlans_on(&net, wired), ["Guests"]);
    }

    #[test]
    fn addresses() {
        let own = |address: &str, gateway: &str| Ip::Own { address: address.into(), gateway: gateway.into(), dns: vec![] };
        assert_eq!(Ip::own(" 10.0.0.5/8 ", "", ""), Ok(own("10.0.0.5/8", "")));
        assert_eq!(Ip::own("10.0.0.5/32", "", ""), Ok(own("10.0.0.5/32", "")));
        assert_eq!(Ip::own("192.168.20.5/24", "192.168.20.1", ""), Ok(own("192.168.20.5/24", "192.168.20.1")));
        for (address, gateway, dns) in [
            ("192.168.20.5", "", ""),
            ("192.168.20.5/0", "", ""),
            ("192.168.20.5/33", "", ""),
            ("300.1.1.1/24", "", ""),
            ("192.168.20.5/24", "192.168.21.1", ""),
            ("192.168.20.5/24", "192.168.20.5", ""),
            ("192.168.20.5/24", "router", ""),
            ("192.168.20.5/24", "", "2620:fe::fe"),
            ("192.168.20.5/24", "", "dns.example"),
        ] {
            assert!(Ip::own(address, gateway, dns).is_err(), "{address} {gateway} {dns}");
        }
    }

    #[test]
    fn a_new_vlan() {
        let home = Home::new();
        let (pc, did) = made_up(&home, |uuid| uuid != "n1");
        let net = read(&pc);
        let new =
            Vlan { name: String::new(), parent: "enp5s0".into(), number: 30, ip: Ip::own("192.168.30.5/24", "192.168.30.1", "9.9.9.9").unwrap() };
        // the way out has no answer
        let (code, did_it, out) = done(&pc, &did, set_vlan(&net, None, &new, Stopper::default()));
        assert_eq!(code, ended::FAILED);
        let add = "add vlan|connection.autoconnect|no|connection.id|VLAN 30|connection.interface-name|enp5s0.30|vlan.id|30|vlan.parent|enp5s0|ipv4.method|manual|ipv4.addresses|192.168.30.5/24|ipv4.gateway|192.168.30.1|ipv4.dns|9.9.9.9";
        assert_eq!(did_it, [add, "up n0", "delete uuid n0"]);
        assert_eq!(out.last().unwrap(), "The way out, 192.168.30.1, doesn't answer. Everything is again as it was.");
        let new = Vlan { ip: Ip::Auto, ..new };
        let (code, did_it, _) = done(&pc, &did, set_vlan(&net, None, &new, Stopper::default()));
        assert_eq!(code, ended::DONE);
        assert_eq!(did_it[1..], ["up n0", "modify uuid n0 connection.autoconnect yes"]);
        let wrong = |new: Vlan| set_vlan(&net, None, &new, Stopper::default()).err().unwrap();
        assert!(wrong(Vlan { number: 20, ..new.clone() }).ends_with("already: Guests"));
        assert!(wrong(Vlan { number: 4095, ..new.clone() }).contains("between 1 and 4094"));
        assert!(wrong(Vlan { parent: String::new(), ..new.clone() }).contains("Choose the cable"));
        assert_eq!(vlan_device("enp0s31f6u1u2", 4094), "vlan4094");
    }

    /// The profile is there, but nobody can say what it is for.
    #[test]
    fn a_new_vlan_without_an_answer() {
        let home = Home::new();
        let (pc, did) = with_settings(&home, |_| true, false);
        let net = read(&pc);
        let new = Vlan { name: String::new(), parent: "enp5s0".into(), number: 30, ip: Ip::Auto };
        let (code, _, out) = done(&pc, &did, set_vlan(&net, None, &new, Stopper::default()));
        assert!(code == ended::FAILED && out.last().unwrap().contains("Not all of it could be put back"), "{out:?}");
    }

    #[test]
    fn a_changed_vlan() {
        let home = Home::new();
        let (pc, did) = made_up(&home, |_| panic!("it isn't connected, and stays like that"));
        let net = read(&pc);
        let was = &net.connections[1];
        let same = vlan(&net, was).unwrap();
        let (code, did_it, _) = done(&pc, &did, set_vlan(&net, Some(was), &Vlan { number: 21, ..same.clone() }, Stopper::default()));
        // the second address, which isn't shown, stays
        assert_eq!(did_it, ["modify uuid u2 connection.id Guests connection.interface-name enp5s0.21 vlan.id 21"]);
        assert_eq!(code, ended::DONE);
        let plan = vlan_plan(&net, Some(was), &Vlan { ip: Ip::Auto, parent: "enp8s0".into(), ..same.clone() }).unwrap();
        let shown = |words: &[[String; 2]]| words.iter().map(|[key, value]| format!("{key}={value}")).collect::<Vec<_>>().join(" ");
        assert_eq!(
            shown(&plan.words),
            "connection.id=Guests connection.interface-name=enp8s0.20 vlan.id=20 vlan.parent=enp8s0 ipv4.method=auto ipv4.addresses= ipv4.gateway= ipv4.dns="
        );
        assert_eq!(
            shown(&plan.back),
            "connection.id=Guests connection.interface-name=enp5s0.20 vlan.id=20 vlan.parent=u1 ipv4.method=manual ipv4.addresses=192.168.20.5/24, 192.168.20.6/24 ipv4.gateway=192.168.20.1 ipv4.dns=9.9.9.9,1.1.1.1"
        );
        // a second address stays, and one with a name of its own has to be made anew
        let words = same.ip.words(Some(was));
        assert!(words.is_empty());
        let Ip::Own { address, gateway, .. } = same.ip.clone() else { panic!() };
        let dns = Ip::Own { address, gateway, dns: vec!["9.9.9.9".into()] };
        assert_eq!(dns.words(Some(was))[1], ["ipv4.addresses", "192.168.20.5/24,192.168.20.6/24"]);
        let mut named = was.clone();
        named.settings.insert("connection.interface-name".into(), "guests0".into());
        let anew = |new: Vlan| vlan_plan(&net, Some(&named), &new).unwrap().anew;
        assert!(anew(Vlan { number: 21, ..same.clone() }) && !anew(Vlan { name: "x".into(), ..same.clone() }));
        let unread = Connection { settings: Default::default(), ..was.clone() };
        assert!(set_vlan(&net, Some(&unread), &Vlan::default(), Stopper::default()).err().unwrap().contains("nothing was changed"));
    }

    #[test]
    fn a_new_bond() {
        let home = Home::new();
        let works = Arc::new(Mutex::new(false));
        let now = works.clone();
        let (pc, did) = made_up(&home, move |uuid| uuid == "u1" || *now.lock().unwrap());
        let net = read(&pc);
        let new = Bond {
            name: "Two cables".into(),
            mode: BACKUP.into(),
            first: "enp5s0".into(),
            cards: vec!["enp5s0".into(), "enp8s0".into()],
            ip: Ip::Auto,
        };
        let steps = [
            "add bond|connection.autoconnect|no|connection.id|Two cables|bond.options|mode=active-backup,miimon=100,primary=enp5s0|connection.autoconnect-slaves|1|connection.interface-name|bond1|ipv4.method|auto",
            "add ethernet|con-name|bond1: enp5s0|ifname|enp5s0|connection.master|bond1|connection.slave-type|bond|connection.autoconnect|no|connection.autoconnect-priority|10",
            "add ethernet|con-name|bond1: enp8s0|ifname|enp8s0|connection.master|bond1|connection.slave-type|bond|connection.autoconnect|no|connection.autoconnect-priority|10",
            "up n0",
        ];
        let (code, did_it, out) = done(&pc, &did, set_bond(&net, None, &new, Stopper::default()));
        assert_eq!((code, &did_it[..4]), (ended::FAILED, &steps.map(String::from)[..]));
        // what the first card did before goes on
        assert_eq!(did_it[4..], ["delete uuid n0", "delete uuid n1", "delete uuid n2", "up u1"]);
        assert_eq!(out.last().unwrap(), "It didn't connect. Everything is again as it was.");
        *works.lock().unwrap() = true;
        let (code, did_it, _) = done(&pc, &did, set_bond(&net, None, &new, Stopper::default()));
        assert_eq!((code, &did_it[4..]), (ended::DONE, &["n0", "n1", "n2"].map(|new| format!("modify uuid {new} connection.autoconnect yes"))[..]));
        // netplan can't store the first one
        std::fs::create_dir_all(pc.path("/etc/netplan")).unwrap();
        let ubuntu = read(&pc);
        assert!(set_bond(&ubuntu, None, &new, Stopper::default()).err().unwrap().contains("Choose “Any”"));
        assert!(set_bond(&ubuntu, None, &Bond { first: String::new(), ..new.clone() }, Stopper::default()).is_ok());
        assert!(set_bond(&net, None, &Bond { cards: vec!["enp5s0".into()], ..new }, Stopper::default()).is_err());
    }

    #[test]
    fn a_changed_bond() {
        let home = Home::new();
        let works = Arc::new(Mutex::new(true));
        let now = works.clone();
        let (pc, did) = made_up(&home, move |_| *now.lock().unwrap());
        let net = read(&pc);
        let was = &net.connections[2];
        let old = bond(&net, was).unwrap();
        let new = Bond { cards: vec!["enp6s0".into(), "enp8s0".into()], ..old.clone() };
        let (code, did_it, _) = done(&pc, &did, set_bond(&net, Some(was), &new, Stopper::default()));
        assert_eq!(
            did_it,
            [
                "modify uuid u3 connection.id Both bond.options mode=802.3ad,miimon=200,lacp_rate=fast connection.autoconnect-slaves 1",
                "modify uuid u5 connection.master  connection.slave-type ",
                "add ethernet|con-name|bond0: enp8s0|ifname|enp8s0|connection.master|bond0|connection.slave-type|bond|connection.autoconnect|no|connection.autoconnect-priority|10",
                "up u3",
                "modify uuid n0 connection.autoconnect yes",
                "delete uuid u5",
            ]
        );
        assert_eq!(code, ended::DONE);
        *works.lock().unwrap() = false;
        let (code, did_it, out) = done(&pc, &did, set_bond(&net, Some(was), &Bond { mode: "balance-alb".into(), ..new }, Stopper::default()));
        assert_eq!(code, ended::FAILED);
        assert!(did_it[0].contains(" mode=balance-alb,miimon=200 "), "{did_it:#?}");
        assert_eq!(
            did_it[3..],
            [
                "up u3",
                "delete uuid n0",
                "modify uuid u5 connection.master u3 connection.slave-type bond",
                "modify uuid u3 connection.id Both bond.options mode=4,miimon=200,lacp_rate=fast",
                "up u3",
                "modify uuid u3 connection.autoconnect-slaves -1",
            ]
        );
        assert_eq!(&*out[0], "It didn't connect. Not all of it could be put back. Look at the connections in the list.");
    }
}
