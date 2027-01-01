// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Network: devices, Wi-Fi in reach, saved connections and VPN, VLANs and bonds, encrypted DNS, and the address that Wi-Fi shows. NetworkManager does it.

use crew::links::{self, BACKUP, Bond, Ip, Vlan};
use crew::network::{self, Connection, Device, Dns, ETHERNET, Net, PROVIDERS, Spot, Tls};
use crew::pc::Stopper;
use crew::secret::Secret;
use crew::step::{self, Fix, Job};
use crew::system::Pm;
use crew::text::capital;
use crew::tr;

use super::Pages;
use crate::app::App;
use crate::bridge::Bridge;
use crate::output::Part;
use crate::picker::{DOWNLOADS, Wanted};
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Missing, Next, Read, Shade, Thing, Tool, Wide, install_hint};

pub type Network = ListPage<Wires>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Connect,
    Disconnect,
    Forget,
    Change,
    Dns,
    Address,
    Hidden,
    Import,
    NewVlan,
    NewBond,
    WifiOn,
    WifiOff,
}

#[derive(Clone)]
pub enum Item {
    Device(Device),
    Spot(Spot),
    Saved(Connection),
}

#[derive(Default)]
pub struct Wires {
    net: Net,
}

fn kind(name: &str) -> String {
    match name {
        "ethernet" | ETHERNET => tr!("Cable"),
        "wifi" | network::WIFI => tr!("Wi-Fi"),
        "vpn" | "wireguard" => "VPN".into(),
        "bridge" => tr!("Bridge for virtual machines"),
        "vlan" => "VLAN".into(),
        "bond" => tr!("Bond"),
        "gsm" | "cdma" => tr!("Mobile network"),
        "bluetooth" | "bt" => "Bluetooth".into(),
        other => other.into(),
    }
}

fn state(d: &Device) -> String {
    match d.state.split(' ').next().unwrap_or_default() {
        "connected" if d.uses.is_empty() => tr!("Connected"),
        "connected" => tr!("Connected: {name}", name = d.uses),
        "connecting" => tr!("Connecting"),
        "disconnected" => tr!("Not connected"),
        "unavailable" if d.kind == "ethernet" => tr!("No cable"),
        "unavailable" => tr!("Off"),
        "unmanaged" => tr!("Left alone by NetworkManager"),
        _ => d.state.clone(),
    }
}

fn device(d: &Device) -> Thing<Wires> {
    let address = d.facts.iter().find(|(name, _)| *name == tr!("Address")).map(|(_, value)| value.clone()).unwrap_or_default();
    let more: Vec<String> = d.facts.iter().map(|(name, value)| format!("{name}: {value}")).collect();
    let connected = d.state == "connected";
    let real = matches!(d.kind.as_str(), "ethernet" | "wifi" | "gsm" | "wireguard" | "tun");
    Thing::new(format!("device {}", d.name), [format!("{} ({})", kind(&d.kind), d.name), state(d), address])
        .group(tr!("Devices"))
        .shade(if connected { Shade::Plain } else { Shade::Dim })
        .more(more.join("\n"))
        .can(Item::Device(d.clone()), if connected && real { vec![Act::Disconnect] } else { vec![] })
}

fn spot(s: &Spot) -> Thing<Wires> {
    let guard = if s.guard.is_empty() { tr!("no password, not encrypted") } else { s.guard.clone() };
    let mut words = vec![guard];
    if s.on {
        words.insert(0, tr!("Connected"));
    } else if s.saved.is_some() {
        words.push(tr!("known"));
    }
    let more = match () {
        () if s.of_a_company() && s.saved.is_none() => {
            tr!("This network wants a name or a certificate too. Connect to it once in the network settings of your desktop.")
        }
        () if s.guard.is_empty() => tr!("Everybody nearby can read along what isn't encrypted by itself. A VPN helps."),
        () if s.guard.contains("WEP") => tr!("WEP was broken long ago: nearly the same as no password."),
        () => String::new(),
    };
    let can = match () {
        () if s.on => vec![Act::Disconnect],
        () if s.of_a_company() && s.saved.is_none() => vec![],
        () => vec![Act::Connect],
    };
    let shade = if s.guard.is_empty() || s.guard == "WEP" { Shade::Warn } else { Shade::Plain };
    Thing::new(format!("spot {}", s.name), [s.name.clone(), capital(&words.join(", ")), format!("{} %", s.signal)])
        .group(tr!("Wi-Fi in reach"))
        .shade(shade)
        .more(more)
        .can(Item::Spot(s.clone()), can)
}

fn addresses_of(dns: &Dns) -> String {
    dns.servers.iter().map(|s| s.split('#').next().unwrap_or(s)).collect::<Vec<_>>().join(", ")
}

/// The provider, or the addresses.
fn servers_of(dns: &Dns) -> String {
    match network::provider(dns) {
        _ if dns.servers.is_empty() => tr!("The one of the network"),
        Some(name) => name.into(),
        None => addresses_of(dns),
    }
}

/// Who looks names up before and after a change. Of one provider, it can be more servers than before, or fewer.
fn who_changes(old: &Dns, new: &Dns) -> [String; 2] {
    let names = [servers_of(old), servers_of(new)];
    if names[0] != names[1] {
        return names;
    }
    let addresses = [addresses_of(old), addresses_of(new)];
    // if only the names behind the addresses are different, those are what changes
    let all = if addresses[0] == addresses[1] { [old, new].map(|dns| dns.servers.join(", ")) } else { addresses };
    [0, 1].map(|at| if names[at] == all[at] { names[at].clone() } else { format!("{} ({})", names[at], all[at]) })
}

fn dns_words(dns: &Dns) -> String {
    let who = (!dns.servers.is_empty()).then(|| servers_of(dns));
    match (dns.ask, who) {
        (Tls::Always, Some(who)) => tr!("DNS encrypted, {who}", who),
        (Tls::Always, None) => tr!("DNS encrypted"),
        (Tls::IfPossible, Some(who)) => tr!("DNS encrypted if possible, {who}", who),
        (Tls::IfPossible, None) => tr!("DNS encrypted if possible"),
        (Tls::No, Some(who)) => tr!("DNS not encrypted, {who}", who),
        (Tls::No, None) => String::new(),
    }
}

fn address_words(c: &Connection) -> String {
    match c.address() {
        "stable" => tr!("made-up address"),
        "random" => tr!("new address each time"),
        "permanent" => tr!("real address"),
        "" | "preserve" => String::new(),
        _ => tr!("address set by hand"),
    }
}

/// What a VLAN or a bond consists of.
fn link_words(net: &Net, c: &Connection) -> String {
    if let Some(vlan) = links::vlan(net, c) {
        return tr!("Number {number} in {device}", number = vlan.number, device = vlan.parent);
    }
    links::bond(net, c).map(|bond| bond.cards.join(" + ")).unwrap_or_default()
}

fn saved(c: &Connection, net: &Net) -> Thing<Wires> {
    let on = if c.on { tr!("Connected") } else { tr!("Not connected") };
    let link = link_words(net, c);
    let all = [link.clone(), dns_words(&c.dns()), if c.wifi() { address_words(c) } else { String::new() }];
    let extra: Vec<String> = all.into_iter().filter(|word| !word.is_empty()).collect();
    let thing = Thing::new(
        format!("saved {}", c.uuid),
        [format!("{} ({})", c.name, kind(&c.kind)), on, if link.is_empty() { capital(&extra.join(", ")) } else { extra.join(", ") }],
    )
    .group(tr!("Saved connections"))
    .shade(if c.on { Shade::Plain } else { Shade::Dim });
    if let Some(bond) = links::bond_of(net, c) {
        return thing.more(tr!("One of the cards of the bond {name}. It is connected, changed and forgotten together with that.", name = bond.name));
    }
    let made = c.vlan() || c.bond();
    let usual = made || c.wifi() || matches!(c.kind.as_str(), ETHERNET | "gsm");
    let mut can = vec![];
    if usual || c.vpn() {
        can.push(if c.on { Act::Disconnect } else { Act::Connect });
        can.push(Act::Forget);
    }
    if made {
        can.push(Act::Change);
    }
    // before 1.34, NetworkManager doesn't know the setting, and then it refuses all of them
    if usual && net.resolved && c.settings.contains_key("connection.dns-over-tls") {
        can.push(Act::Dns);
    }
    if c.wifi() {
        can.push(Act::Address);
    }
    let mode = links::bond(net, c).and_then(|bond| links::modes().into_iter().find(|(word, _)| *word == bond.mode)).map(|(_, words)| words);
    thing.more(mode.unwrap_or_default()).can(Item::Saved(c.clone()), can)
}

/// The fields for the address in a VLAN or of a bond.
fn address_fields(ip: &Ip) -> Vec<Field> {
    let names = vec![
        (tr!("The network gives it one"), "auto".to_string()),
        (tr!("By hand"), "own".into()),
        (tr!("None (only VLANs or virtual machines use it)"), "none".into()),
    ];
    let (now, address, gateway, dns) = match ip {
        Ip::Auto => ("auto", "", "", String::new()),
        Ip::None => ("none", "", "", String::new()),
        Ip::Own { address, gateway, dns } => ("own", &**address, &**gateway, dns.join(" ")),
    };
    let such = |example: &str| tr!("Such as {example}", example);
    vec![
        Field::choice("ip", tr!("Address"), names).value(now).below(),
        Field::text("address", tr!("Address and size")).value(address).hint(such("192.168.20.5/24")).only_if("ip", "own"),
        Field::text("gateway", tr!("Way out")).value(gateway).hint(such("192.168.20.1")).only_if("ip", "own"),
        Field::text("dns", "DNS".into()).value(&dns).hint(such("9.9.9.9")).only_if("ip", "own"),
    ]
}

fn address_of(form: &Form) -> Result<Ip, String> {
    match form.value("ip") {
        "own" => Ip::own(form.value("address"), form.value("gateway"), form.value("dns")),
        "none" => Ok(Ip::None),
        _ => Ok(Ip::Auto),
    }
}

fn vlan_form(net: &Net, was: Option<&Vlan>) -> Form {
    let mut parents = links::parents(net);
    parents.extend(was.map(|vlan| vlan.parent.clone()).filter(|one| !parents.contains(one)));
    let now = was.cloned().unwrap_or_default();
    let number = if was.is_some() { now.number.to_string() } else { String::new() };
    let mut fields = vec![
        Field::choice("parent", tr!("In the cable of"), parents.into_iter().map(|one| (one.clone(), one)).collect()).value(&now.parent),
        Field::text("number", tr!("Number")).value(&number).hint(tr!("1 to 4094")),
        Field::text("name", tr!("Name")).value(&now.name).hint(tr!("such as Guests")),
    ];
    fields.extend(address_fields(&now.ip));
    let title = was.map_or_else(|| tr!("New VLAN"), |vlan| tr!("Change {name}", name = vlan.name));
    Form::new(title, tr!("Go on…"), fields)
        .note(tr!("A network of its own in the same cable. The switch or the router has to know the number too: ask who runs the network."))
}

fn bond_form(net: &Net, was: Option<(&Connection, &Bond)>) -> Form {
    let cards = links::cards(net, was.map(|(c, _)| c));
    let now = was.map(|(_, bond)| bond.clone()).unwrap_or_default();
    let modes = links::modes().into_iter().map(|(word, words)| (words, word.to_string())).collect();
    let first = std::iter::once((tr!("Any"), String::new())).chain(cards.iter().map(|card| (card.clone(), card.clone()))).collect();
    let mut fields = vec![
        Field::text("name", tr!("Name")).value(&now.name).hint(tr!("such as Two cables")),
        Field::choice("mode", tr!("How they share the work"), modes).value(&now.mode),
    ];
    if !net.netplan {
        fields.push(Field::choice("first", tr!("The one to use first"), first).value(&now.first).only_if("mode", BACKUP));
    }
    for (n, card) in cards.iter().enumerate() {
        let tick = Field::tick(format!("card {card}"), card.clone()).value(if now.cards.contains(card) { "yes" } else { "" });
        fields.push(if n == 0 { tick.below() } else { tick });
    }
    fields.extend(address_fields(&now.ip));
    let title = was.map_or_else(|| tr!("New bond"), |(_, bond)| tr!("Change {name}", name = bond.name));
    Form::new(title, tr!("Go on…"), fields).note(tr!("Several network cards that work as one. Tick the cards for it."))
}

/// The step for a VLAN or a bond, new or changed. note: what happens apart from that.
fn made(title: String, note: Vec<String>, grave: bool, work: impl FnOnce(Stopper) -> Result<Job, String>) -> Next {
    let stopper = Stopper::default();
    let note = note.join("\n");
    match work(stopper.clone()) {
        Ok(work) => step(title, if grave { Part::Warn(note) } else { note.into() }, work, Some(stopper)).into(),
        Err(why) => Next::Say(why),
    }
}

/// Addresses that the form doesn't show, in a line for the question.
fn others(was: Option<&Connection>, ip: &Ip) -> Vec<String> {
    let all = was.map(links::other_addresses).unwrap_or_default().join(", ");
    match ip {
        _ if all.is_empty() => vec![],
        Ip::Own { .. } => vec![tr!("Its other addresses stay: {addresses}", addresses = all)],
        _ => vec![tr!("Its other addresses go, too: {addresses}", addresses = all)],
    }
}

fn set_vlan(net: &Net, was: Option<&Connection>, form: &Form) -> Next {
    let number = form.value("number").trim().parse().unwrap_or(0);
    let ip = match address_of(form) {
        Ok(ip) => ip,
        Err(why) => return Next::Say(why),
    };
    let new = Vlan { name: form.value("name").trim().into(), parent: form.value("parent").into(), number, ip };
    if was.is_some_and(|c| links::vlan(net, c).as_ref() == Some(&new)) {
        return Next::Say(tr!("It is set like this already."));
    }
    let title = match was {
        Some(c) => tr!("Change the VLAN {name}", name = c.name),
        None => tr!("Set up the VLAN {number} in {device}", number, device = new.parent),
    };
    let note = match was {
        Some(c) if c.on => tr!("Its connection is gone for a moment. If it doesn't work, everything is put back."),
        Some(_) => tr!("It isn't connected now, so this can't be tried out."),
        None => tr!(
            "It connects right away, and at each start of the PC. If it doesn't work, it is taken away again. The other connections stay as they are."
        ),
    };
    made(title, [vec![note], others(was, &new.ip)].concat(), false, |stopper| links::set_vlan(net, was, &new, stopper))
}

fn set_bond(net: &Net, was: Option<&Connection>, form: &Form) -> Next {
    let ip = match address_of(form) {
        Ok(ip) => ip,
        Err(why) => return Next::Say(why),
    };
    let cards: Vec<String> = links::cards(net, was).into_iter().filter(|card| form.ticked(&format!("card {card}"))).collect();
    let mode = form.value("mode").to_string();
    let first = if mode == BACKUP { form.value("first").to_string() } else { String::new() };
    if !first.is_empty() && !cards.contains(&first) {
        return Next::Say(tr!("Tick {card} too, or choose another one to use first.", card = first));
    }
    let new = Bond { name: form.value("name").trim().into(), mode, first, cards, ip };
    if was.is_some_and(|c| links::bond(net, c).as_ref() == Some(&new)) {
        return Next::Say(tr!("It is set like this already."));
    }
    let title = match was {
        Some(c) => tr!("Change the bond {name}", name = c.name),
        None => tr!("Set up a bond of {cards}", cards = new.cards.join(" + ")),
    };
    let how = links::modes().into_iter().find(|(word, _)| *word == new.mode).map(|(_, words)| words + ".").unwrap_or_default();
    let mut note = vec![how];
    match was {
        Some(c) if !c.on => note.push(tr!("It isn't connected now, so this can't be tried out.")),
        _ => {
            note.push(tr!("The network of this PC is gone meanwhile, and downloads break off. That can take a few minutes if it doesn't work."));
            note.push(tr!("If the bond doesn't connect, everything is put back."));
        }
    }
    note.extend(others(was, &new.ip));
    let grave = was.is_none_or(|c| c.on);
    made(title, note, grave, |stopper| links::set_bond(net, was, &new, stopper))
}

/// A step with the user's own rights. Where they aren't enough, the system asks for the password itself.
fn step(title: String, note: impl Into<Part>, work: Job, stop: Option<Stopper>) -> Fix {
    let note = note.into();
    let grave = matches!(note, Part::Warn(_));
    Fix { record: "tool".into(), group: String::new(), grave, stop, partly: step::in_part(), ..Fix::own("network", title, note.text(), work) }
}

fn run(words: &[&str], title: String, note: impl Into<Part>) -> Next {
    let stopper = Stopper::default();
    step(title, note, network::simple(words, stopper.clone()), Some(stopper)).into()
}

fn connect(name: &str, uuid: &str) -> Next {
    let stopper = Stopper::default();
    let work = network::simple(&["--wait", "60", "connection", "up", "uuid", uuid], stopper.clone());
    Fix { free: true, record: String::new(), ..step(tr!("Connect to {name}", name), String::new(), work, Some(stopper)) }.into()
}

fn join(name: &str, password: Secret, hidden: bool) -> Next {
    let (stopper, open) = (Stopper::default(), password.is_empty());
    let work = network::join(name.into(), password, hidden, stopper.clone());
    let warning = Part::Warn(tr!("This network has no password. Everybody nearby can read along what isn't encrypted by itself."));
    let note = if open { warning } else { String::new().into() };
    Fix { free: !open, record: String::new(), ..step(tr!("Connect to {name}", name), note, work, Some(stopper)) }.into()
}

impl Tool for Wires {
    type Act = Act;
    type Item = Item;
    type Seen = Net;

    fn page(pages: &mut Pages) -> &mut Network {
        &mut pages.network
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Network"),
            columns: vec![(tr!("What"), Wide::Rest(230.0)), (tr!("State"), Wide::Rest(230.0)), (tr!("More"), Wide::Rest(210.0))],
            lead: tr!("How this PC is connected, and who can follow which websites it asks for."),
            find: String::new(),
            buttons: vec![
                Button::line(Act::Connect, tr!("Connect")),
                Button::line(Act::Disconnect, tr!("Disconnect…")),
                Button::line(Act::Dns, tr!("Encrypted DNS…")),
                Button::line(Act::Address, tr!("Wi-Fi address…")),
                Button::line(Act::Change, tr!("Change…")),
                Button::line(Act::Forget, tr!("Forget…")),
                Button::sometimes(Act::WifiOn, tr!("Turn Wi-Fi on")),
                Button::sometimes(Act::WifiOff, tr!("Turn Wi-Fi off…")),
                Button::sometimes(Act::Hidden, tr!("Hidden network…")),
                Button::sometimes(Act::Import, tr!("Add a VPN from a file…")),
                Button::sometimes(Act::NewVlan, tr!("New VLAN…")),
                Button::sometimes(Act::NewBond, tr!("New bond…")),
            ],
        }
    }

    fn read(&self) -> Read<Wires> {
        Box::new(|work, _| {
            let Some(net) = network::read(&work.pc) else {
                let packages = [(Pm::Apt, "network-manager"), (Pm::Pacman, "networkmanager"), (Pm::None, "NetworkManager")];
                let missing = Missing {
                    what: tr!("NetworkManager doesn't connect this PC, and this page only works with it."),
                    how: install_hint(work.system.pm, &packages),
                };
                return Ok(Found { missing: Some(missing), ..Found::default() });
            };
            let mut things: Vec<Thing<Wires>> = net.devices.iter().map(device).collect();
            things.extend(net.spots.iter().map(spot));
            things.extend(net.connections.iter().map(|c| saved(c, &net)));
            let mut can = vec![Act::Import, Act::NewVlan, Act::NewBond];
            can.extend(match net.radio {
                Some(true) => vec![Act::WifiOff, Act::Hidden],
                Some(false) => vec![Act::WifiOn],
                None => vec![],
            });
            let note = if net.resolved {
                String::new()
            } else {
                tr!("Encrypted DNS can't be set up here: it needs systemd-resolved, which doesn't look names up on this PC.")
            };
            Ok(Found { things, note, can, seen: net, ..Found::default() })
        })
    }

    fn took(&mut self, net: Net) {
        self.net = net;
    }

    fn press(&mut self, act: Act, item: Option<&Item>, _: &List<Wires>, bridge: &mut Bridge) -> Next {
        let password = || Field::secret("password", tr!("Password of the network"));
        match (act, item) {
            (Act::Connect, Some(Item::Saved(c))) => connect(&c.name, &c.uuid),
            (Act::Connect, Some(Item::Spot(s))) => match &s.saved {
                Some(uuid) => connect(&s.name, uuid),
                None if s.guard.is_empty() => join(&s.name, Secret::default(), false),
                None => Next::Fill(Form::new(tr!("Connect to {name}", name = s.name), tr!("Connect"), vec![password()])),
            },
            (Act::Disconnect, Some(Item::Saved(c))) => run(
                &["connection", "down", "uuid", &c.uuid],
                tr!("Disconnect {name}", name = c.name),
                tr!("It isn't used again until you connect it, or start the PC again."),
            ),
            (Act::Disconnect, Some(Item::Spot(s))) => match &s.saved {
                Some(uuid) => run(
                    &["connection", "down", "uuid", uuid],
                    tr!("Disconnect {name}", name = s.name),
                    tr!("It isn't used again until you connect it, or start the PC again."),
                ),
                None => Next::Say(tr!("The settings of this connection aren't saved. End it at the line of the network card instead.")),
            },
            (Act::Disconnect, Some(Item::Device(d))) => run(
                &["device", "disconnect", &d.name],
                tr!("Disconnect {name}", name = d.name),
                tr!("It isn't used again until you connect it, or start the PC again."),
            ),
            (Act::NewVlan, _) if links::parents(&self.net).is_empty() => {
                Next::Say(tr!("A VLAN is in the cable of a network card, and this PC has none that NetworkManager looks after."))
            }
            (Act::NewVlan, _) => Next::Fill(vlan_form(&self.net, None)),
            (Act::NewBond, _) => match &links::cards(&self.net, None)[..] {
                [] | [_] => Next::Say(tr!("A bond needs at least two network cards for a cable that no other bond has. This PC doesn't have them.")),
                _ => Next::Fill(bond_form(&self.net, None)),
            },
            (Act::Change, Some(Item::Saved(c))) => match (links::vlan(&self.net, c), links::bond(&self.net, c)) {
                (Some(vlan), _) => Next::Fill(vlan_form(&self.net, Some(&vlan))),
                (_, Some(bond)) => Next::Fill(bond_form(&self.net, Some((c, &bond)))),
                _ => Next::Say(tr!("The settings of this connection couldn't be read. Rescan, then try again.")),
            },
            (Act::Forget, Some(Item::Saved(c))) => {
                let mut note = tr!("Its password and settings are gone after that. This can't be undone.");
                let vlans = links::vlans_on(&self.net, c);
                if !vlans.is_empty() {
                    note = tr!("These VLANs don't work without it: {names}", names = vlans.join(", ")) + "\n" + &note;
                }
                if c.on {
                    note = tr!("You are connected with it now, and that ends right away.") + "\n" + &note;
                }
                let words = links::forget(&self.net, c);
                run(&words.iter().map(String::as_str).collect::<Vec<_>>(), tr!("Forget {name}", name = c.name), Part::Warn(note))
            }
            (Act::Dns, Some(Item::Saved(c))) => {
                let dns = c.dns();
                let who = network::provider(&dns).map_or(if dns.servers.is_empty() { "" } else { "own" }, |name| name);
                let mut names = vec![(tr!("The one of the network"), String::new())];
                names.extend(PROVIDERS.iter().map(|(name, _)| (name.to_string(), name.to_string())));
                names.push((tr!("Another one"), "own".into()));
                let how = vec![
                    (tr!("Always (if that fails, no website opens)"), "always".to_string()),
                    (tr!("If possible"), "maybe".into()),
                    (tr!("No"), "no".into()),
                ];
                let now = match dns.ask {
                    Tls::Always => "always",
                    Tls::IfPossible => "maybe",
                    Tls::No if dns.servers.is_empty() => "always",
                    Tls::No => "no",
                };
                let hint = tr!("Such as {example}", example = "9.9.9.9#dns.quad9.net");
                let fields = vec![
                    Field::choice("who", tr!("Who looks names up"), names).value(who),
                    Field::text("own", tr!("Its address"))
                        .value(&if who == "own" { dns.servers.join(" ") } else { String::new() })
                        .hint(hint)
                        .only_if("who", "own"),
                    Field::choice("how", tr!("Encrypted"), how).value(now),
                ];
                Next::Fill(Form::new(tr!("Encrypted DNS for {name}", name = c.name), tr!("Use it"), fields))
            }
            (Act::Address, Some(Item::Saved(c))) => {
                let names = vec![
                    (tr!("As the system does it"), String::new()),
                    (tr!("A made-up one, always the same for this network"), "stable".to_string()),
                    (tr!("A new one each time"), "random".into()),
                    (tr!("The real one of the card"), "permanent".into()),
                ];
                let field = Field::choice("address", tr!("Address to show"), names).value(c.address());
                Next::Fill(Form::new(tr!("Wi-Fi address in {name}", name = c.name), tr!("Use it"), vec![field]))
            }
            (Act::WifiOn, _) => {
                let stopper = Stopper::default();
                let work = network::simple(&["radio", "wifi", "on"], stopper.clone());
                Fix { free: true, record: String::new(), ..step(tr!("Turn Wi-Fi on"), String::new(), work, Some(stopper)) }.into()
            }
            (Act::WifiOff, _) => run(
                &["radio", "wifi", "off"],
                tr!("Turn Wi-Fi off"),
                tr!("A connection over Wi-Fi ends right away. It stays off, also after the next start, until you turn it on."),
            ),
            (Act::Hidden, _) => Next::Fill(Form::new(
                tr!("Connect to a hidden network"),
                tr!("Connect"),
                vec![Field::text("name", tr!("Name of the network")), password()],
            )),
            (Act::Import, _) => {
                bridge.pick_in(&tr!("Add this VPN"), Wanted::File(&["conf", "ovpn"]), DOWNLOADS, |app, path| {
                    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    let note = tr!("All your traffic can go through its server while it is connected. Only add a VPN that you trust.");
                    let fix = step(tr!("Add the VPN {name}", name), note, network::import(path), None);
                    app.pages.network.run(&mut app.bridge, fix);
                });
                Next::Nothing
            }
            _ => Next::Nothing,
        }
    }

    fn filled(&mut self, act: Act, item: Option<&Item>, form: &Form) -> Next {
        match (act, item) {
            (Act::Connect, Some(Item::Spot(s))) => match form.secret("password") {
                password if password.is_empty() => Next::Say(tr!("Type the password first.")),
                password => join(&s.name, password, false),
            },
            (Act::Hidden, _) => match form.value("name").trim() {
                "" => Next::Say(tr!("Type the name first.")),
                name => join(name, form.secret("password"), true),
            },
            (Act::NewVlan, _) => set_vlan(&self.net, None, form),
            (Act::NewBond, _) => set_bond(&self.net, None, form),
            (Act::Change, Some(Item::Saved(c))) if c.vlan() => set_vlan(&self.net, Some(c), form),
            (Act::Change, Some(Item::Saved(c))) => set_bond(&self.net, Some(c), form),
            (Act::Address, Some(Item::Saved(c))) => {
                let how = form.value("address");
                if how == c.address() {
                    return Next::Say(tr!("It is set like this already."));
                }
                let mut note = match how {
                    "stable" | "random" => tr!(
                        "With a made-up address, nobody can recognise this PC from one place to the next. A network that only lets known devices in then shuts it out."
                    ),
                    "permanent" => tr!("Every network that this PC connects to sees the same address then, and can recognise the PC by it."),
                    _ => tr!("The settings of the system decide then whether the address is a made-up one."),
                };
                if c.on {
                    note = note + " " + &tr!("The connection is gone for a moment.");
                }
                step(tr!("Change the Wi-Fi address in {name}", name = c.name), note, network::set_address(c.clone(), how.into()), None).into()
            }
            (Act::Dns, Some(Item::Saved(c))) => {
                let who = form.value("who");
                let servers: Vec<String> = match PROVIDERS.iter().find(|(name, _)| *name == who) {
                    Some((_, all)) => all.iter().map(|s| s.to_string()).collect(),
                    None if who == "own" => form.value("own").split([',', ' ']).filter(|s| !s.is_empty()).map(String::from).collect(),
                    None => vec![],
                };
                if who == "own" && (servers.is_empty() || !servers.iter().all(|s| network::is_server(s))) {
                    return Next::Say(tr!("Write its address in numbers, such as {example}", example = "9.9.9.9#dns.quad9.net"));
                }
                let ask = match form.value("how") {
                    "always" => Tls::Always,
                    "maybe" => Tls::IfPossible,
                    _ => Tls::No,
                };
                let dns = Dns { servers, ask };
                if dns == c.dns() {
                    return Next::Say(tr!("It is set like this already."));
                }
                let servers = (dns.servers != c.dns().servers).then(|| {
                    let [old, new] = who_changes(&c.dns(), &dns);
                    tr!("Who looks names up now: {old}. Then: {new}.", old, new) + " "
                });
                let mut note = match (ask, dns.servers.is_empty()) {
                    (Tls::No, _) => tr!("Your provider and the network can read which websites you open."),
                    (_, true) => tr!("Few networks can do this by themselves."),
                    _ => tr!(
                        "The names that this PC looks up are hidden from your provider and the network then, but {who} sees them. Your provider still sees which addresses you connect to.",
                        who = if who == "own" { tr!("the one you chose") } else { who.into() }
                    ),
                };
                note += " ";
                note += &if c.on {
                    tr!("The connection is gone for a moment. If no name can be looked up this way, the old setting comes back.")
                } else {
                    tr!(
                        "This connection isn't in use, so this can't be tried now. If no website opens the next time you connect, choose the DNS here again."
                    )
                };
                note = servers.unwrap_or_default() + &note;
                step(tr!("Change the DNS of {name}", name = c.name), note, network::set_dns(c.clone(), dns), None).into()
            }
            _ => Next::Nothing,
        }
    }

    fn after(app: &mut App) {
        // connections of mobile modems are here too
        app.pages.modems.forget();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_looks_names_up() {
        let dns = |servers: &[&str]| Dns { servers: servers.iter().map(|s| s.to_string()).collect(), ask: Tls::Always };
        assert_eq!(who_changes(&dns(&[]), &dns(&["1.1.1.1#cloudflare-dns.com"])), [&tr!("The one of the network"), "Cloudflare"]);
        // one of them before, and two now
        let changes = who_changes(&dns(&["1.1.1.1"]), &dns(&["1.1.1.1#cloudflare-dns.com", "1.0.0.1#cloudflare-dns.com"]));
        assert_eq!(changes, ["Cloudflare (1.1.1.1)", "Cloudflare (1.1.1.1, 1.0.0.1)"]);
        let changes = who_changes(&dns(&["192.168.1.2"]), &dns(&["192.168.1.2#dns.lan"]));
        assert_eq!(changes, ["192.168.1.2", "192.168.1.2 (192.168.1.2#dns.lan)"]);
    }
}
