// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! USB devices, a view of the page Protection: USBGuard only lets those work that somebody has allowed. A stick that types like a keyboard then does
//! nothing.

use std::time::Duration;

use crew::usb::{self, ACTION, LOOK, Look, Rule, Target, kinds};
use crew::{base64, guards, tr, trn};

use super::Pages;
use crate::bridge::Bridge;
use crate::output::Part;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide, by_admin, closed};

pub type UsbDevices = ListPage<Devices>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Allow,
    Block,
    Forget,
    TurnOn,
    TurnOff,
}

#[derive(Clone)]
pub enum Item {
    Device(Rule),
    Rule(Rule),
}

#[derive(Default)]
pub struct Devices {
    /// What it says about the devices is there, so a new one appears by itself.
    known: bool,
}

fn name(device: &Rule) -> String {
    Some(device.text("name")).filter(|name| !name.trim().is_empty()).unwrap_or_else(|| tr!("A device without a name"))
}

fn about(one: &Rule) -> String {
    let mut more = vec![tr!("Maker and model: {id}", id = one.text("id"))];
    more.extend(Some(one.text("serial")).filter(|serial| !serial.is_empty()).map(|serial| tr!("Serial number: {serial}", serial)));
    if one.has_kind("03:") && one.has_kind("08:") {
        more.push(tr!("It is storage and can also type. That can be a trick: only allow it if you know why."));
    }
    more.join("\n")
}

fn device(one: &Rule, look: &Look) -> Thing<Devices> {
    let (state, shade) = match one.target {
        _ if !look.runs => (tr!("Works"), Shade::Plain),
        Target::Allow => (tr!("Allowed"), Shade::Plain),
        _ => (tr!("Blocked"), Shade::Warn),
    };
    let can = match one.target {
        _ if !look.runs => vec![],
        Target::Allow if one.is_controller() => vec![],
        Target::Allow => vec![Act::Block],
        _ => vec![Act::Allow],
    };
    let key = format!("device {} {}", one.text("hash"), one.number.unwrap_or(0));
    Thing::new(key, [name(one), kinds(one), state]).group(tr!("Connected now")).shade(shade).more(about(one)).can(Item::Device(one.clone()), can)
}

fn rule(n: usize, one: &Rule, look: &Look) -> Thing<Devices> {
    let state = if one.target == Target::Allow { tr!("Allowed") } else { tr!("Blocked") };
    let connected = look.devices.iter().any(|device| one.could_be(device));
    let thing = Thing::new(format!("rule {n} {}", one.line()), [name(one), kinds(one), state]).group(tr!("Rules"));
    // without the rule for what is connected now, it would be blocked at the next start
    let can = if look.runs && !look.silent && !connected { vec![Act::Forget] } else { vec![] };
    let more = if connected { format!("{}\n{}", about(one), tr!("It is connected now, so its rule stays.")) } else { about(one) };
    thing.more(more).can(Item::Rule(one.clone()), can)
}

fn note(look: &Look) -> String {
    let mut note = vec![match (look.runs, look.blocked()) {
        (false, _) => tr!("USBGuard is off, so every USB device works as soon as it is plugged in."),
        (true, _) if look.silent => tr!("USBGuard is on, but it doesn't say what is connected or allowed."),
        (true, 0) if look.open => {
            tr!("USBGuard is on, but it stops nothing new: its settings let in every device that no rule names.")
        }
        (true, _) if look.throws => tr!(
            "USBGuard is on. Its settings (ImplicitPolicyTarget=reject) throw out each new device, so it doesn't appear here, and you can't allow it here. To allow one, turn USBGuard off, plug the device in, and turn it on again."
        ),
        (true, 0) => tr!("USBGuard is on. All connected devices are allowed, and a new one is blocked until you allow it here."),
        (true, n) => trn!("USBGuard is on, and {n} connected device is blocked.", "USBGuard is on, and {n} connected devices are blocked.", n),
    }];
    if look.runs && look.open && look.blocked() > 0 {
        note.push(tr!("Its settings let in every new device that no rule names."));
    }
    if look.unreadable {
        note.push(tr!("The file with its rules can't be read, so they aren't listed."));
    }
    if look.runs && !look.starts {
        note.push(tr!("It doesn't run after the next start."));
    }
    note.join(" ")
}

fn change(words: String, title: String, note: impl Into<Part>) -> Next {
    by_admin(format!("{ACTION} {words}"), title, note).into()
}

impl Tool for Devices {
    type Act = Act;
    type Item = Item;
    type Seen = bool;

    fn page(pages: &mut Pages) -> &mut UsbDevices {
        &mut pages.usbguard
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("USB devices"),
            columns: vec![(tr!("Device"), Wide::Rest(250.0)), (tr!("What it can do"), Wide::Rest(180.0)), (tr!("State"), Wide::Rest(110.0))],
            lead: tr!("A USB stick can pretend to be a keyboard and type commands. USBGuard only lets devices work that you have allowed."),
            find: String::new(),
            buttons: vec![
                Button::line(Act::Allow, tr!("Allow it…")),
                Button::line(Act::Block, tr!("Block it…")),
                Button::line(Act::Forget, tr!("Delete the rule…")),
                Button::sometimes(Act::TurnOn, tr!("Turn on…")),
                Button::sometimes(Act::TurnOff, tr!("Turn off…")),
            ],
        }
    }

    fn unlock(&self) -> Option<String> {
        Some(LOOK.into())
    }

    fn wants_rest(&self) -> bool {
        true
    }

    fn soon(&self) -> Option<Duration> {
        self.known.then_some(Duration::from_secs(3))
    }

    fn took(&mut self, known: bool) {
        self.known = known;
    }

    fn read(&self) -> Read<Devices> {
        Box::new(|work, said| {
            let runs = guards::active(&work.pc, usb::UNIT);
            let switch = |runs: bool| if runs { Act::TurnOff } else { Act::TurnOn };
            let Some(said) = said else {
                let state = match runs {
                    Some(true) => tr!("USBGuard is on."),
                    Some(false) => note(&Look::default()),
                    None => tr!("Whether USBGuard runs can't be seen here."),
                };
                return Ok(Found { note: format!("{state} {}", closed()), can: runs.map(switch).into_iter().collect(), ..Found::default() });
            };
            let look = usb::read(said);
            let mut devices: Vec<&Rule> = look.devices.iter().collect();
            devices.sort_by_key(|one| (one.target == Target::Allow, one.is_controller()));
            let mut things: Vec<_> = devices.into_iter().map(|one| device(one, &look)).collect();
            things.extend(look.rules.iter().enumerate().map(|(n, one)| rule(n, one, &look)));
            Ok(Found { things, note: note(&look), can: vec![switch(look.runs)], whole: true, seen: true, ..Found::default() })
        })
    }

    fn press(&mut self, act: Act, item: Option<&Item>, _: &List<Devices>, _: &mut Bridge) -> Next {
        match (act, item) {
            (Act::TurnOn, _) => {
                let note = tr!(
                    "What is connected now is allowed for good, also after a restart. Everything else is blocked when it is plugged in, until you allow it here. Plug in what you use every day first, such as a second keyboard. If something stops working, wait: without your answer, it is turned off again by itself."
                );
                change("on".into(), tr!("Turn on {name}", name = "USBGuard"), Part::Warn(note))
            }
            (Act::TurnOff, _) => {
                let note = tr!("Every USB device then works as soon as it is plugged in. The rules are kept for later.");
                change("off".into(), tr!("Turn off {name}", name = "USBGuard"), note)
            }
            (Act::Allow | Act::Block, Some(Item::Device(one))) => {
                let title = if act == Act::Allow { tr!("Allow {name}", name = name(one)) } else { tr!("Block {name}", name = name(one)) };
                let how = vec![(tr!("until it is unplugged or the PC restarts"), "once".into()), (tr!("always"), "always".into())];
                // a keyboard that doesn't work after the next start can't be allowed again
                let usual = if act == Act::Allow && one.is_needed() { "always" } else { "once" };
                let form = Form::new(title, tr!("Go on…"), vec![Field::choice("how", tr!("How long"), how).value(usual)]);
                let note = if act == Act::Allow {
                    tr!(
                        "What it can do: {list}. Is that what you plugged in? \"Always\" means at the same hub: at another one, it asks for a yes again.",
                        list = kinds(one)
                    )
                } else if one.is_needed() {
                    tr!("This can be your keyboard, your mouse or what they are connected to. Without your answer it is allowed again by itself.")
                } else {
                    String::new()
                };
                Next::Fill(form.note(note))
            }
            (Act::Forget, Some(Item::Rule(one))) => {
                let words = format!("forget {} {}", one.number.unwrap_or(0), base64::encode(one.line().as_bytes()));
                change(words, tr!("Delete the rule for {name}", name = name(one)), tr!("The next time it is plugged in, you decide again."))
            }
            _ => Next::Nothing,
        }
    }

    fn filled(&mut self, act: Act, item: Option<&Item>, form: &Form) -> Next {
        let Some(Item::Device(one)) = item else { return Next::Nothing };
        let (what, title, note) = if act == Act::Allow {
            ("allow", tr!("Allow {name}", name = name(one)), tr!("It works at once."))
        } else {
            (
                "block",
                tr!("Block {name}", name = name(one)),
                tr!("It stops working at once. Take a stick out of use first, so that nothing on it is lost."),
            )
        };
        change(format!("device {} {} {what} {}", one.number.unwrap_or(0), one.text("hash"), form.value("how")), title, note)
    }
}
