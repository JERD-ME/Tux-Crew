// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Bluetooth: finding, pairing, connecting and forgetting devices.

use crew::bluetooth::{self, Bluetooth, Device, Radio};
use crew::pc::Stopper;
use crew::step::{self, Fix, Job};
use crew::system::Pm;
use crew::text::capital;
use crew::tr;

use super::Pages;
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Found, List, ListPage, Missing, Next, Read, Shade, Thing, Tool, Wide, by_admin, install_hint};

pub type Blue = ListPage<Teeth>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Search,
    Pair,
    Connect,
    Disconnect,
    Trust,
    Doubt,
    Forget,
    On,
    Off,
    Service,
}

#[derive(Default)]
pub struct Teeth;

/// How near it is, as far as its signal tells.
fn near(signal: i32) -> String {
    match signal {
        -60.. => tr!("very near"),
        -80.. => tr!("near"),
        _ => tr!("far away"),
    }
}

fn line(d: &Device) -> Thing<Teeth> {
    let state = match () {
        () if d.connected => tr!("Connected"),
        () if d.paired => tr!("Not connected"),
        () => tr!("Not paired"),
    };
    let mut more: Vec<String> = d.battery.map(|n| tr!("Battery {n} %", n)).into_iter().collect();
    more.extend(d.signal.filter(|_| !d.paired).map(near));
    if d.blocked {
        more.push(tr!("blocked"));
    }
    let mut can = match (d.connected, d.paired) {
        (true, _) => vec![Act::Disconnect],
        (false, true) => vec![Act::Connect],
        (false, false) => vec![Act::Pair],
    };
    if d.paired {
        can.extend([if d.trusted { Act::Doubt } else { Act::Trust }, Act::Forget]);
    }
    let about = if d.trusted {
        tr!("It may connect by itself. Address: {address}", address = d.address)
    } else {
        tr!("Address: {address}", address = d.address)
    };
    Thing::new(&d.address, [format!("{} ({})", d.name, bluetooth::kind(d)), state, capital(&more.join(", "))])
        .group(if d.paired { tr!("Your devices") } else { tr!("Found nearby") })
        .shade(if d.connected { Shade::Plain } else { Shade::Dim })
        .more(about)
        .can(d.clone(), can)
}

fn found(radio: &Radio) -> Found<Teeth> {
    let things = radio.devices.iter().map(line).collect();
    let note = match () {
        () if !radio.on => tr!("Bluetooth is off."),
        () if radio.visible => tr!("Others can find this PC right now, as {name}.", name = radio.name),
        () if radio.devices.is_empty() => tr!("No device is paired. Switch one to pairing, and look for it."),
        () => String::new(),
    };
    Found { things, note, can: if radio.on { vec![Act::Search, Act::Off] } else { vec![Act::On] }, ..Found::default() }
}

/// What somebody may be typing or pointing with right now.
fn is_needed(d: &Device) -> bool {
    d.connected && d.icon.starts_with("input-")
}

fn stops_working() -> String {
    tr!("It stops working right away. Have another keyboard or mouse at hand.")
}

fn step(title: String, note: String, work: Job, stop: Option<Stopper>) -> Fix {
    Fix { record: "tool".into(), group: String::new(), stop, partly: step::in_part(), ..Fix::own("bluetooth", title, note, work) }
}

/// One that changes nothing that matters, so it isn't asked about.
fn at_once(title: String, work: Job, stop: Option<Stopper>) -> Next {
    Fix { free: true, record: String::new(), ..step(title, String::new(), work, stop) }.into()
}

impl Tool for Teeth {
    type Act = Act;
    type Item = Device;
    type Seen = ();

    fn page(pages: &mut Pages) -> &mut Blue {
        &mut pages.bluetooth
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: "Bluetooth".into(),
            columns: vec![(tr!("Device"), Wide::Rest(300.0)), (tr!("State"), Wide::Rest(150.0)), (tr!("More"), Wide::Rest(200.0))],
            lead: tr!("Headphones, controllers, keyboards and phones without a cable."),
            find: String::new(),
            buttons: vec![
                Button::sometimes(Act::Search, tr!("Look for devices")),
                Button::line(Act::Pair, tr!("Pair…")),
                Button::line(Act::Connect, tr!("Connect")),
                Button::line(Act::Disconnect, tr!("Disconnect")),
                Button::line(Act::Trust, tr!("Let it connect by itself…")),
                Button::line(Act::Doubt, tr!("Don't let it connect by itself…")),
                Button::line(Act::Forget, tr!("Forget…")),
                Button::sometimes(Act::On, tr!("Turn Bluetooth on")),
                Button::sometimes(Act::Off, tr!("Turn Bluetooth off…")),
                Button::sometimes(Act::Service, tr!("Start its service…")),
            ],
        }
    }

    fn read(&self) -> Read<Teeth> {
        Box::new(|work, _| {
            Ok(match bluetooth::read(&work.pc) {
                Bluetooth::Here(radio) => found(&radio),
                Bluetooth::Off => {
                    Found { note: tr!("This PC has Bluetooth, but the service for it is off."), can: vec![Act::Service], ..Found::default() }
                }
                Bluetooth::Silent => {
                    Found { note: tr!("The Bluetooth service runs, but it didn't answer. Press Rescan to ask again."), ..Found::default() }
                }
                Bluetooth::None => Found { note: tr!("This PC has no Bluetooth, or its driver doesn't work."), ..Found::default() },
                Bluetooth::Missing => {
                    let packages = [(Pm::Pacman, "bluez-utils"), (Pm::None, "bluez")];
                    let missing =
                        Missing { what: tr!("This page needs bluetoothctl, which isn't installed."), how: install_hint(work.system.pm, &packages) };
                    Found { missing: Some(missing), ..Found::default() }
                }
            })
        })
    }

    fn press(&mut self, act: Act, item: Option<&Device>, _: &List<Teeth>, _: &mut Bridge) -> Next {
        let stopper = Stopper::default();
        let stop = Some(stopper.clone());
        match (act, item) {
            (Act::Search, _) => at_once(tr!("Look for devices"), bluetooth::search(stopper), stop),
            (Act::On, _) => at_once(tr!("Turn Bluetooth on"), bluetooth::switch(true), None),
            (Act::Off, _) => {
                step(tr!("Turn Bluetooth off"), tr!("A mouse or a keyboard that uses it stops working right away."), bluetooth::switch(false), None)
                    .into()
            }
            (Act::Service, _) => {
                by_admin("service enable bluetooth.service", tr!("Start the Bluetooth service"), tr!("It also starts with the PC from now on."))
                    .into()
            }
            (Act::Connect, Some(d)) => at_once(tr!("Connect {name}", name = d.name), bluetooth::connect(d.address.clone(), stopper), stop),
            (Act::Disconnect, Some(d)) if is_needed(d) => {
                let step = step(tr!("Disconnect {name}", name = d.name), stops_working(), bluetooth::disconnect(d.address.clone()), None);
                Fix { grave: true, ..step }.into()
            }
            (Act::Disconnect, Some(d)) => at_once(tr!("Disconnect {name}", name = d.name), bluetooth::disconnect(d.address.clone()), None),
            (Act::Pair, Some(d)) => {
                let note =
                    tr!("Only pair what is yours. It may connect by itself from then on, and some devices can type and move the mouse on this PC.");
                step(tr!("Pair with {name}", name = d.name), note, bluetooth::pair(d.clone(), stopper), stop).into()
            }
            (Act::Trust, Some(d)) => {
                let note = tr!("It is connected as soon as it is on, without a question.");
                step(tr!("Let {name} connect by itself", name = d.name), note, bluetooth::trust(d.address.clone(), true), None).into()
            }
            (Act::Doubt, Some(d)) => {
                let note = tr!("After that you connect it here, or your desktop asks each time.");
                step(tr!("Don't let {name} connect by itself", name = d.name), note, bluetooth::trust(d.address.clone(), false), None).into()
            }
            (Act::Forget, Some(d)) => {
                let note = tr!("To use it again, it has to be paired again.");
                let note = if is_needed(d) { format!("{} {note}", stops_working()) } else { note };
                Fix { grave: is_needed(d), ..step(tr!("Forget {name}", name = d.name), note, bluetooth::forget(d.address.clone()), None) }.into()
            }
            _ => Next::Nothing,
        }
    }
}
