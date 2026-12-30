// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Devices and ports, a view of the page Connections: who is in the network, and which ports are open there, with nmap and ncat.

use std::sync::Arc;

use crew::netscan::{self, Here, Host, How, Known, Port};
use crew::scan::{Ports, Scan, Target};
use crew::step::Fix;
use crew::system::Pm;
use crew::{tr, trn};

use super::Pages;
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Missing, Next, Read, Shade, Thing, Tool, Wide, install_hint};

pub type DevicesAndPorts = ListPage<Scanner>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Find,
    Scan,
    ScanThis,
    Try,
    TryThis,
    Browser,
    Wait,
    Forget,
}

/// A device, or one of its ports.
#[derive(Clone)]
pub struct Item {
    host: Arc<Host>,
    port: Option<Port>,
}

#[derive(Default)]
pub struct Scanner {
    known: Known,
    here: Here,
}

fn host_line(host: &Host, here: &Here) -> Thing<Scanner> {
    let mut state = match () {
        () if !host.up => tr!("No answer the last time"),
        () if host.silent => tr!("Online, but keeps quiet"),
        () => tr!("Online"),
    };
    if host.tcp.is_some() || host.udp.is_some() {
        state = trn!("{state}, {n} open port", "{state}, {n} open ports", host.open(), state);
    }
    let role = here.role(host.address);
    let name: Vec<String> = [Some(host.name.clone()).filter(|name| !name.is_empty()), role].into_iter().flatten().collect();
    let facts = [
        (tr!("Address"), host.address.to_string()),
        (tr!("Name"), host.name.clone()),
        (tr!("Its network card (MAC address)"), host.mac.clone()),
        (tr!("Maker"), host.maker.clone()),
        (tr!("System, as nmap guesses it"), host.system.clone()),
    ];
    let mut more: Vec<String> = facts.iter().filter(|(_, value)| !value.is_empty()).map(|(name, value)| format!("{name}: {value}")).collect();
    if host.is_made_up() {
        more.push(tr!("The MAC address is made up. Phones and laptops do that, so that nobody recognises them."));
    }
    for (looked, kind) in [(&host.tcp, "TCP"), (&host.udp, "UDP")] {
        let Some(looked) = looked else { continue };
        let which = match &looked.ports {
            Ports::Usual => tr!("the 1,000 that are used most"),
            Ports::Few => tr!("the 100 that are used most"),
            Ports::All => tr!("all"),
            Ports::These(list) => list.clone(),
        };
        let mut line = tr!("{kind} ports that were looked at: {which}", kind, which);
        let rest: Vec<String> = looked.rest.iter().map(|(n, state)| format!("{n} × {}", netscan::how(state))).collect();
        if !rest.is_empty() {
            line = line + ". " + &tr!("Not in the list: {rest}", rest = rest.join(", "));
        }
        more.push(line);
    }
    Thing::new(format!("host {}", host.address), [host.address.to_string(), state, name.join(", "), host.maker.clone()])
        .group(tr!("Devices"))
        .shade(if host.up { Shade::Plain } else { Shade::Dim })
        .more(more.join("\n"))
        .can(Item { host: Arc::new(host.clone()), port: None }, [Act::ScanThis])
}

fn port_line(host: &Arc<Host>, port: &Port) -> Thing<Scanner> {
    let mut can = vec![Act::ScanThis];
    if port.state.starts_with("open") {
        can.push(Act::TryThis);
    }
    if port.page(host).is_some() {
        can.push(Act::Browser);
    }
    let more = [port.about(), port.version.clone()].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n");
    Thing::new(format!("port {} {}", host.address, port.name()), [port.name(), port.how(), port.service.clone(), port.version.clone()])
        .group(tr!("Ports of {device}", device = host.title()))
        .shade(if port.state.starts_with("open") { Shade::Plain } else { Shade::Dim })
        .more(more)
        .can(Item { host: host.clone(), port: Some(port.clone()) }, can)
}

fn list(hosts: &[Host], here: &Here) -> Vec<Thing<Scanner>> {
    // each line has all that is known of its device, and that can be thousands of ports
    let ports = hosts.iter().flat_map(|host| {
        let host = Arc::new(host.clone());
        host.ports.iter().map(|port| port_line(&host, port)).collect::<Vec<_>>()
    });
    hosts.iter().map(|host| host_line(host, here)).chain(ports).collect()
}

const OTHER: &str = "other";

fn find_form(here: &Here) -> Form {
    let mut nets = vec![];
    for net in &here.nets {
        let whole = net.whole();
        if let Some(part) = net.part() {
            nets.push((tr!("{network}, the part around this PC", network = part.to_string()), part.to_string()));
        }
        if whole.count() <= crew::scan::MOST {
            nets.push((format!("{whole} ({})", net.card), whole.to_string()));
        }
    }
    let example = || "192.168.1.0/24";
    let mut fields = vec![];
    if nets.is_empty() {
        fields.push(Field::text("target", tr!("Network")).hint(example()));
    } else {
        nets.push((tr!("Another one"), OTHER.into()));
        fields.push(Field::choice("net", tr!("Network"), nets));
        fields.push(Field::text("target", tr!("Which one")).hint(example()).only_if("net", OTHER));
    }
    Form::new(tr!("Find devices"), tr!("Find"), fields).note(tr!("nmap calls at every address of the network and sees who answers."))
}

fn scan_form(target: &str) -> Form {
    let ports = vec![
        (tr!("The 1,000 that are used most"), "usual".to_string()),
        (tr!("The 100 that are used most"), "few".into()),
        (tr!("All 65,535"), "all".into()),
        (tr!("Only these"), "these".into()),
        (tr!("None, only find devices"), "none".into()),
    ];
    let kinds = vec![("TCP".to_string(), "tcp".to_string()), (tr!("UDP, with your password"), "udp".into())];
    let fields = vec![
        Field::text("target", tr!("Device or network")).value(target).hint("192.168.1.5"),
        Field::choice("ports", tr!("Ports"), ports),
        Field::text("list", tr!("Which ones")).hint("22,80,8000-8100").only_if("ports", "these"),
        Field::choice("kind", tr!("Kind"), kinds),
        Field::tick("versions", tr!("Find out which programs answer")).below(),
        Field::tick("system", tr!("Guess the system, with your password")),
        Field::tick("silent", tr!("Also what seems to be off")),
    ];
    let note = tr!(
        "An address, a name, a range such as {range}, or a network such as {network}. The more ports and devices, the longer it takes, and UDP takes longest.",
        range = "192.168.1.10-20",
        network = "192.168.1.0/24"
    );
    Form::new(tr!("Scan ports"), tr!("Scan"), fields).note(note)
}

fn try_form(item: Option<&Item>) -> Form {
    let (host, port) = (item.map(|i| i.host.place()), item.and_then(|i| i.port.as_ref()));
    let page = item.zip(port).and_then(|(i, port)| port.page(&i.host));
    let kind = match port {
        Some(port) if port.udp => "udp",
        _ if page.as_ref().is_some_and(|page| page.starts_with("https:")) => "tls",
        _ => "tcp",
    };
    let kinds = vec![("TCP".to_string(), "tcp".to_string()), (tr!("TCP, encrypted (TLS)"), "tls".into()), ("UDP".into(), "udp".into())];
    let what = vec![(tr!("Only see whether it answers"), "check".to_string()), (tr!("Send text, and show what comes back"), "talk".into())];
    // a question that every web page answers
    let text = if page.is_some() { "HEAD / HTTP/1.0\n\n" } else { "" };
    let fields = vec![
        Field::text("host", tr!("Device")).value(&host.unwrap_or_default()).hint("192.168.1.5"),
        Field::text("port", tr!("Port")).value(&port.map(|port| port.number.to_string()).unwrap_or_default()).hint("80"),
        Field::choice("kind", tr!("Kind"), kinds).value(kind),
        Field::choice("what", tr!("What to do"), what).value(if port.is_some() { "talk" } else { "check" }),
        Field::text("text", tr!("Text to send")).value(text).hint(tr!("Empty: it only listens")).rows(4).only_if("what", "talk"),
        Field::tick("crlf", tr!("Line ends as web and mail servers want them (CR LF)")).value("yes").only_if("what", "talk"),
    ];
    let note =
        tr!("ncat connects to it. What you send stands in the live output, so don't send a password. With TLS, the certificate isn't checked.");
    Form::new(tr!("Try a port"), tr!("Connect"), fields).note(note)
}

fn wait_form() -> Form {
    let kinds = vec![("TCP".to_string(), "tcp".to_string()), ("UDP".into(), "udp".into())];
    let fields = vec![
        Field::text("port", tr!("Port")).value("5000"),
        Field::choice("kind", tr!("Kind"), kinds),
        Field::text("from", tr!("Only from")).hint(tr!("empty: from everybody")),
    ];
    let note = tr!(
        "ncat takes connections to this port, and shows what others send, until you stop it. That shows whether something gets through to this PC."
    );
    Form::new(tr!("Wait for a connection"), tr!("Go on…"), fields).note(note)
}

/// The step, or why there is none.
fn next(fix: Result<Fix, String>) -> Next {
    fix.map_or_else(Next::Say, Next::from)
}

fn read_target(text: &str) -> Result<Target, String> {
    Target::read(text).ok_or_else(|| {
        tr!(
            "This is no address, name or network. It looks like {address}, {name}, {range} or {network}.",
            address = "192.168.1.5",
            name = "nas.local",
            range = "192.168.1.10-20",
            network = "192.168.1.0/24"
        )
    })
}

fn missing(pm: Pm, source: Option<String>, nmap: bool) -> Missing {
    let (what, names) = if nmap {
        let names = [(Pm::Dnf, "nmap nmap-ncat"), (Pm::Apt, "nmap ncat"), (Pm::Zypper, "nmap ncat"), (Pm::Pacman, "nmap"), (Pm::None, "nmap")];
        (tr!("Devices and ports are found with the program nmap, and it isn't installed."), names)
    } else {
        let names = [(Pm::Dnf, "nmap-ncat"), (Pm::Apt, "ncat"), (Pm::Zypper, "ncat"), (Pm::Pacman, "nmap"), (Pm::None, "ncat")];
        (tr!("Single ports are tried with the program ncat, and it isn't installed."), names)
    };
    let mut how = install_hint(pm, &names);
    if let Some(source) = source.filter(|_| pm == Pm::Zypper) {
        how = format!("sudo zypper modifyrepo --enable {source} && {how}");
    }
    Missing { what, how }
}

impl Tool for Scanner {
    type Act = Act;
    type Item = Item;
    type Seen = Here;

    fn page(pages: &mut Pages) -> &mut DevicesAndPorts {
        &mut pages.netscan
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Devices and ports"),
            columns: vec![
                (tr!("Address or port"), Wide::Rest(150.0)),
                (tr!("State"), Wide::Rest(190.0)),
                (tr!("Name or service"), Wide::Rest(190.0)),
                (tr!("Maker or program"), Wide::Rest(230.0)),
            ],
            lead: tr!(
                "Who is in your network, and which ports are open there. What is found stays until the window is closed. The open ports of this PC are also in the security check."
            ),
            find: tr!("Find a device or a port"),
            buttons: vec![
                Button::always(Act::Find, tr!("Find devices")),
                Button::always(Act::Scan, tr!("Scan ports…")),
                Button::line(Act::ScanThis, tr!("Scan this device…")),
                Button::line(Act::TryThis, tr!("Talk to this port…")),
                Button::line(Act::Browser, tr!("Open in the browser")),
                Button::sometimes(Act::Try, tr!("Try a port…")).alone(),
                Button::sometimes(Act::Wait, tr!("Wait for a connection…")).alone(),
                Button::sometimes(Act::Forget, tr!("Clear the list")),
            ],
        }
    }

    fn read(&self) -> Read<Scanner> {
        let known = self.known.clone();
        Box::new(move |work, _| {
            let pc = &work.pc;
            let (nmap, ncat) = (pc.have("nmap"), pc.have("ncat"));
            let mut can = if ncat { vec![Act::Try, Act::Wait] } else { vec![] };
            let absent = |nmap| missing(work.system.pm, netscan::closed_source(pc), nmap);
            if !nmap {
                return Ok(Found { missing: Some(absent(true)), can, ..Found::default() });
            }
            let (hosts, here) = (known.all(), Here::look(pc));
            let mut things = list(&hosts, &here);
            if !ncat {
                things.iter_mut().for_each(|thing| thing.cannot(Act::TryThis));
            }
            if !hosts.is_empty() {
                can.push(Act::Forget);
            }
            let mut note = match here.plain() {
                _ if !hosts.is_empty() => String::new(),
                Some(net) => tr!("“Find devices” looks at your network, {network}.", network = net.to_string()),
                None if here.nets.is_empty() && here.is_somewhere() => {
                    tr!("There is no network here that can be searched. “Scan ports…” looks at single addresses.")
                }
                None if here.nets.is_empty() => tr!("This PC isn't in a network right now."),
                None => tr!("“Find devices” asks which of your networks to look at."),
            };
            if !ncat {
                let Missing { what, how } = absent(false);
                note = [note, what, tr!("How to get it: {how}", how)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
            }
            Ok(Found { things, note, can, seen: here, ..Found::default() })
        })
    }

    /// Once there is a list, only another search makes a new one.
    fn again(&self) -> Option<Act> {
        (!self.known.all().is_empty()).then_some(Act::Find)
    }

    fn took(&mut self, here: Here) {
        self.here = here;
    }

    fn press(&mut self, act: Act, item: Option<&Item>, _: &List<Scanner>, bridge: &mut Bridge) -> Next {
        match act {
            Act::Find => match self.here.plain() {
                // the PC can be in another network since the list was made
                Some(net) => {
                    let known = self.known.clone();
                    Next::Later(Box::new(move |pc| match Here::look(pc).plain() {
                        Some(now) => netscan::find(now, &known),
                        None => Err(tr!(
                            "This PC isn't in {network} any more. “Scan ports…” can look for devices in another one.",
                            network = net.to_string()
                        )),
                    }))
                }
                None => Next::Fill(find_form(&self.here)),
            },
            Act::Scan => Next::Fill(scan_form(&self.here.plain().map(|net| net.to_string()).unwrap_or_default())),
            Act::ScanThis => match item {
                Some(item) => Next::Fill(scan_form(&item.host.place())),
                None => Next::Nothing,
            },
            Act::Try => Next::Fill(try_form(None)),
            Act::TryThis => Next::Fill(try_form(item)),
            Act::Browser => {
                if let Some(page) = item.and_then(|item| item.port.as_ref()?.page(&item.host)) {
                    bridge.open(page);
                }
                Next::Nothing
            }
            Act::Wait => Next::Fill(wait_form()),
            Act::Forget => {
                self.known.forget();
                Next::Again
            }
        }
    }

    fn filled(&mut self, act: Act, _: Option<&Item>, form: &Form) -> Next {
        let text = |id: &str| form.value(id);
        match act {
            Act::Find => {
                let net = if matches!(text("net"), "" | OTHER) { text("target") } else { text("net") };
                next(read_target(net).and_then(|target| netscan::find(target, &self.known)))
            }
            Act::Scan | Act::ScanThis => next(read_target(text("target")).and_then(|target| {
                if text("ports") == "none" {
                    return netscan::find(target, &self.known);
                }
                let ports = if text("ports") == "these" { text("list") } else { text("ports") };
                let ports = Ports::read(ports).ok_or_else(|| tr!("These are no ports. They look like {example}.", example = "22,80,8000-8100"))?;
                let on = |id| form.ticked(id);
                let scan = Scan { target, ports, udp: text("kind") == "udp", versions: on("versions"), system: on("system"), silent: on("silent") };
                netscan::ports(scan, &self.known)
            })),
            Act::Try | Act::TryThis => {
                let how = match text("kind") {
                    "tls" => How::Tls,
                    "udp" => How::Udp,
                    _ => How::Tcp,
                };
                next(match text("what") {
                    "talk" => netscan::talk(text("host"), text("port"), how, text("text"), form.ticked("crlf")),
                    _ => netscan::check(text("host"), text("port"), how, &self.known),
                })
            }
            Act::Wait => next(netscan::listen(text("port"), text("kind") == "udp", text("from"))),
            Act::Browser | Act::Forget => Next::Nothing,
        }
    }
}
