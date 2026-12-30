// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Mobile modems with a SIM, a view of the page Connections: the internet over them, their PIN, networks, and text messages.

use crew::modem::{self, Internet, Message, Modem, Modems, Pin};
use crew::network::{self, Connection};
use crew::pc::Stopper;
use crew::step::{self, Fix, Job};
use crew::system::Pm;
use crew::{tr, trn};

use super::Pages;
use crate::app::App;
use crate::bridge::Bridge;
use crate::output::Part;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Missing, Next, Read, Shade, Thing, Tool, Wide, install_hint};

pub type MobileModems = ListPage<Mobile>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Internet,
    Connect,
    Disconnect,
    Networks,
    Pin,
    Write,
    Delete,
    On,
    Off,
}

#[derive(Clone)]
pub enum Item {
    Modem(Box<Modem>),
    /// The path of its modem comes first.
    Message(String, Message),
}

#[derive(Default)]
pub struct Mobile {
    /// The saved connections of NetworkManager.
    connections: Vec<Connection>,
}

fn line(m: &Modem, connections: &[Connection]) -> Thing<Mobile> {
    let mut operator = m.operator.clone();
    if m.roaming {
        operator = tr!("{provider}, roaming", provider = operator);
    }
    let left = m.tries.map(|n| n.to_string()).unwrap_or_default();
    let facts = [
        (tr!("Phone number"), &m.own_numbers),
        (tr!("Networks that it uses"), &modem::mode_name(&m.mode)),
        (tr!("Tries left for the PIN or PUK"), &left),
        ("IMEI".into(), &m.imei),
        (tr!("Device"), &m.port),
    ];
    let more: Vec<String> = facts.iter().filter(|(_, value)| !value.is_empty()).map(|(name, value)| format!("{name}: {value}")).collect();
    let saved = m.internet(connections);
    let mut can = vec![];
    if m.works() {
        can.extend(match saved {
            Some(c) if m.is_on(c) => vec![Act::Internet, Act::Disconnect],
            Some(_) => vec![Act::Internet, Act::Connect],
            None => vec![Act::Internet],
        });
        can.push(Act::Write);
        if m.modes.len() > 1 {
            can.push(Act::Networks);
        }
    } else if m.lock == "sim-pin" {
        can.push(Act::Internet);
    }
    if !m.sim.is_empty() && (m.works() || matches!(m.lock.as_str(), "sim-pin" | "sim-puk")) {
        can.push(Act::Pin);
    }
    Thing::new(format!("modem {}", m.path), [m.name.clone(), m.how(), operator])
        .group(tr!("Modem"))
        .shade(if m.works() { Shade::Plain } else { Shade::Warn })
        .more(more.join("\n"))
        .can(Item::Modem(Box::new(m.clone())), can)
}

fn message(modem: &Modem, m: &Message) -> Thing<Mobile> {
    let number = if m.received { m.number.clone() } else { tr!("To {number}", number = m.number) };
    Thing::new(format!("message {}", m.path), [number, m.text.replace('\n', " "), m.time.clone()])
        .group(tr!("Text messages"))
        .more(m.text.clone())
        .can(Item::Message(modem.path.clone(), m.clone()), vec![Act::Write, Act::Delete])
}

/// A step with the user's own rights. Where they aren't enough, the system asks for the password itself.
fn step(title: String, note: impl Into<Part>, work: Job, stop: Option<Stopper>) -> Fix {
    let note = note.into();
    let grave = matches!(note, Part::Warn(_));
    Fix { record: "tool".into(), group: String::new(), grave, stop, partly: step::in_part(), ..Fix::own("modem", title, note.text(), work) }
}

fn run(words: &[&str], title: String, note: String) -> Next {
    let stopper = Stopper::default();
    step(title, note, network::simple(words, stopper.clone()), Some(stopper)).into()
}

fn internet_form(m: &Modem, saved: Option<&Connection>) -> Form {
    let get = |key: &str| saved.map_or("", |c| c.get(key));
    let tick = |on: bool| if on { "yes" } else { "" };
    let password = if get("gsm.username").is_empty() { tr!("if the provider has one") } else { tr!("empty: the saved one stays") };
    let mut fields = vec![
        Field::text("apn", tr!("Access point (APN)")).value(get("gsm.apn")),
        Field::text("user", tr!("Name")).value(get("gsm.username")).hint(tr!("if the provider has one")),
        Field::secret("password", tr!("Password")).hint(password),
    ];
    if m.lock == "sim-pin" {
        fields.push(Field::secret("pin", tr!("PIN of the SIM")));
    }
    fields.push(Field::tick("roaming", tr!("Also abroad (roaming)")).value(tick(saved.is_some() && get("gsm.home-only") != "yes")).below());
    fields.push(Field::tick("start", tr!("Connect by itself")).value(tick(saved.is_some() && get("connection.autoconnect") == "yes")));
    let mut note = tr!("Your provider names the access point. Without one, it is looked up.");
    note = note + " " + &tr!("What goes through it can cost money, above all abroad.");
    if !m.lock.is_empty() {
        note = note + " " + &tries(m);
    }
    Form::new(tr!("Mobile internet"), tr!("Go on…"), fields).note(note)
}

/// What to know before a PIN or PUK is typed.
fn tries(m: &Modem) -> String {
    match (m.tries, m.lock.as_str()) {
        (Some(n), "sim-puk") => {
            trn!("After {n} wrong try, the SIM can never be used again.", "After {n} wrong tries, the SIM can never be used again.", n)
        }
        (Some(n), "" | "sim-pin") => trn!("After {n} wrong try, the SIM wants its PUK.", "After {n} wrong tries, the SIM wants its PUK.", n),
        _ => String::new(),
    }
}

fn pin_form(m: &Modem) -> Form {
    let secret = |id: &'static str, title: String| Field::secret(id, title);
    let twice = || [secret("new", tr!("New PIN")), secret("again", tr!("New PIN again"))];
    let fields = match m.lock.as_str() {
        "sim-pin" => vec![secret("pin", tr!("PIN of the SIM"))],
        "sim-puk" => std::iter::once(secret("puk", "PUK".into())).chain(twice()).collect(),
        _ => {
            let on = if m.asks_pin { (tr!("Don't ask for the PIN any more"), "off") } else { (tr!("Ask for the PIN at each start"), "on") };
            let mut all = vec![(on.0, on.1.to_string())];
            if m.asks_pin {
                all.push((tr!("Change the PIN"), "change".into()));
            }
            let mut fields = vec![Field::choice("what", tr!("What to do"), all), secret("pin", tr!("PIN of the SIM"))];
            if m.asks_pin {
                fields.extend(twice().map(|field| field.only_if("what", "change")));
            }
            fields
        }
    };
    let ok = if m.lock.is_empty() { tr!("Go on…") } else { tr!("Unlock") };
    Form::new(tr!("PIN of the SIM"), ok, fields).note(tries(m))
}

/// The step for what was filled in there.
fn pin(m: &Modem, form: &Form) -> Next {
    let (old, new, puk) = (form.secret("pin"), form.secret("new"), form.secret("puk"));
    let what = form.value("what");
    let changes = m.lock == "sim-puk" || what == "change";
    if (m.lock == "sim-puk" && !modem::is_puk(&puk)) || (m.lock != "sim-puk" && !modem::is_pin(&old)) {
        return Next::Say(if m.lock == "sim-puk" { tr!("A PUK has 8 digits. Your provider has it.") } else { modem::pin_wanted() });
    }
    if changes && !modem::is_pin(&new) {
        return Next::Say(modem::pin_wanted());
    }
    if changes && new != form.secret("again") {
        return Next::Say(tr!("The new PIN isn't the same both times."));
    }
    let (title, note, how) = match () {
        () if m.lock == "sim-puk" => (tr!("Unlock the SIM with its PUK"), String::new(), Pin::Puk(puk, new)),
        () if !m.lock.is_empty() => (tr!("Unlock the SIM"), String::new(), Pin::Unlock(old)),
        () if changes => (tr!("Change the PIN of the SIM"), String::new(), Pin::Change(old, new)),
        () if what == "on" => {
            (tr!("Ask for the PIN of the SIM at each start"), tr!("Whoever finds or steals the SIM can't use it then."), Pin::Ask(old, true))
        }
        () => (
            tr!("Don't ask for the PIN of the SIM any more"),
            tr!("Whoever finds or steals the SIM can use it then, and you pay for it."),
            Pin::Ask(old, false),
        ),
    };
    let (grave, free) = (matches!(how, Pin::Ask(_, false)), !m.lock.is_empty());
    let note = if grave { Part::Warn(note) } else { note.into() };
    Fix { free, ..step(title, note, modem::pin(m.clone(), how), None) }.into()
}

fn write_form(number: &str) -> Form {
    let fields = vec![Field::text("number", tr!("Number")).value(number).hint("+15550100"), Field::text("text", tr!("Text")).long().below()];
    Form::new(tr!("New text message"), tr!("Send…"), fields)
}

impl Tool for Mobile {
    type Act = Act;
    type Item = Item;
    type Seen = Vec<Connection>;

    fn page(pages: &mut Pages) -> &mut MobileModems {
        &mut pages.modems
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Mobile modem"),
            columns: vec![
                (tr!("Modem or number"), Wide::Rest(220.0)),
                (tr!("State or text"), Wide::Rest(320.0)),
                (tr!("Provider or time"), Wide::Rest(150.0)),
            ],
            lead: tr!("The internet and text messages over a modem with a SIM, built in or as a USB stick."),
            find: String::new(),
            buttons: vec![
                Button::line(Act::Internet, tr!("Mobile internet…")),
                Button::line(Act::Connect, tr!("Connect")),
                Button::line(Act::Disconnect, tr!("Disconnect…")),
                Button::line(Act::Networks, tr!("2G to 5G…")),
                Button::line(Act::Pin, tr!("PIN of the SIM…")),
                Button::line(Act::Write, tr!("New message…")),
                Button::line(Act::Delete, tr!("Delete the message…")),
                Button::sometimes(Act::On, tr!("Turn mobile networks on")),
                Button::sometimes(Act::Off, tr!("Turn mobile networks off…")),
            ],
        }
    }

    fn read(&self) -> Read<Mobile> {
        Box::new(|work, _| {
            let pc = &work.pc;
            let missing = |what: String| {
                let how = install_hint(work.system.pm, &[(Pm::Apt, "modemmanager"), (Pm::Pacman, "modemmanager"), (Pm::None, "ModemManager")]);
                Ok(Found { missing: Some(Missing { what, how }), ..Found::default() })
            };
            let modems = match modem::read(pc) {
                Modems::NoTool => return missing(tr!("Mobile modems need the program ModemManager, and it isn't installed.")),
                Modems::Silent => {
                    let note = tr!(
                        "ModemManager doesn't answer. Its service has the name ModemManager.service, and can be started on the page Task Manager, under Services."
                    );
                    return Ok(Found { note, ..Found::default() });
                }
                Modems::There(modems) => modems,
            };
            if modems.is_empty() {
                let note = tr!("There is no mobile modem in this PC. One that you plug in can take half a minute to appear here.");
                return Ok(Found { note, ..Found::default() });
            }
            let connections = network::saved(pc);
            let radio = network::mobile_radio(pc);
            let mut things: Vec<Thing<Mobile>> = modems.iter().map(|m| line(m, &connections)).collect();
            things.extend(modems.iter().flat_map(|m| m.messages.iter().map(|one| message(m, one))));
            let can = match radio {
                Some(true) => vec![Act::Off],
                Some(false) => vec![Act::On],
                None => vec![],
            };
            let note = if modems.iter().any(Modem::works) { tr!("New messages are in the list after a rescan.") } else { String::new() };
            Ok(Found { things, note, can, seen: connections, ..Found::default() })
        })
    }

    fn took(&mut self, connections: Vec<Connection>) {
        self.connections = connections;
    }

    fn press(&mut self, act: Act, item: Option<&Item>, _: &List<Mobile>, _: &mut Bridge) -> Next {
        match (act, item) {
            (Act::Internet, Some(Item::Modem(m))) => Next::Fill(internet_form(m, m.internet(&self.connections))),
            (Act::Connect, Some(Item::Modem(m))) => match m.internet(&self.connections) {
                Some(c) => {
                    let stopper = Stopper::default();
                    let work = network::simple(&m.up(&c.uuid), stopper.clone());
                    Fix { free: true, record: String::new(), ..step(tr!("Connect to {name}", name = c.name), String::new(), work, Some(stopper)) }
                        .into()
                }
                None => Next::Nothing,
            },
            (Act::Disconnect, Some(Item::Modem(m))) => match m.internet(&self.connections) {
                Some(c) => run(
                    &["connection", "down", "uuid", &c.uuid],
                    tr!("Disconnect {name}", name = c.name),
                    tr!("It isn't used again until you connect it, or start the PC again."),
                ),
                None => Next::Nothing,
            },
            (Act::Networks, Some(Item::Modem(m))) => {
                let names = m.modes.iter().map(|mode| (modem::mode_name(mode), mode.clone())).collect();
                let field = Field::choice("mode", tr!("Networks to use"), names).value(&m.mode);
                let note =
                    tr!("With fewer of them, it saves power or stays in the fast ones. Where there is none of these, it has no network at all.");
                Next::Fill(Form::new(tr!("Networks of {name}", name = m.name), tr!("Use it"), vec![field]).note(note))
            }
            (Act::Pin, Some(Item::Modem(m))) => Next::Fill(pin_form(m)),
            (Act::Write, Some(Item::Modem(_))) => Next::Fill(write_form("")),
            (Act::Write, Some(Item::Message(_, one))) => Next::Fill(write_form(&one.number)),
            (Act::Delete, Some(Item::Message(modem, one))) => {
                // the title stands in the log and in the history. Who writes to somebody, and when, is nothing for these
                let title = tr!("Delete this message");
                let note = tr!("The message of {time}, {number}", time = one.time, number = one.number);
                let lost = tr!("It is gone from the modem or the SIM after that. This can't be undone.");
                Fix { lost, twice: true, ..step(title, note, modem::delete(modem.clone(), one.clone()), None) }.into()
            }
            (Act::On, _) => {
                let stopper = Stopper::default();
                let work = network::simple(&["radio", "wwan", "on"], stopper.clone());
                Fix { free: true, record: String::new(), ..step(tr!("Turn mobile networks on"), String::new(), work, Some(stopper)) }.into()
            }
            (Act::Off, _) => run(
                &["radio", "wwan", "off"],
                tr!("Turn mobile networks off"),
                tr!("A connection over them ends right away. They stay off, also after the next start, until you turn them on."),
            ),
            _ => Next::Nothing,
        }
    }

    fn filled(&mut self, act: Act, item: Option<&Item>, form: &Form) -> Next {
        match (act, item) {
            (Act::Internet, Some(Item::Modem(m))) => {
                if m.lock == "sim-pin" && !modem::is_pin(&form.secret("pin")) {
                    return Next::Say(modem::pin_wanted());
                }
                let text = |id: &str| form.value(id).trim().to_string();
                let new = Internet {
                    apn: text("apn"),
                    user: text("user"),
                    password: form.secret("password"),
                    pin: form.secret("pin"),
                    roaming: form.ticked("roaming"),
                    at_start: form.ticked("start"),
                };
                let mut note = vec![tr!("What goes through it can cost money, above all abroad.")];
                if new.roaming {
                    note.push(tr!("Networks of other providers are used too."));
                }
                let stopper = Stopper::default();
                match modem::connect((**m).clone(), m.internet(&self.connections).cloned(), new, stopper.clone()) {
                    Ok(work) => step(tr!("Connect to the internet over {name}", name = m.name), note.join("\n"), work, Some(stopper)).into(),
                    Err(why) => Next::Say(why),
                }
            }
            (Act::Networks, Some(Item::Modem(m))) => {
                let mode = form.value("mode");
                if mode == m.mode {
                    return Next::Say(tr!("It is set like this already."));
                }
                let title = tr!("Use {networks} with {name}", networks = modem::mode_name(mode), name = m.name);
                step(title, tr!("The connection is gone for a moment."), modem::set_mode(m.path.clone(), mode.into()), None).into()
            }
            (Act::Pin, Some(Item::Modem(m))) => pin(m, form),
            (Act::Write, Some(item)) => {
                let modem = match item {
                    Item::Modem(m) => &m.path,
                    Item::Message(modem, _) => modem,
                };
                let number: String = form.value("number").chars().filter(|c| !" -()/".contains(*c)).collect();
                let text = form.value("text").trim();
                if !modem::is_number(&number) {
                    return Next::Say(tr!("Type the number with digits only, such as {example}", example = "+15550100"));
                }
                if text.is_empty() {
                    return Next::Say(tr!("Type the text first."));
                }
                let stopper = Stopper::default();
                let work = modem::send(modem.clone(), number.clone(), text.into(), stopper.clone());
                let note = tr!("It goes to {number}. Your provider may charge for it.", number);
                step(tr!("Send a text message"), note, work, Some(stopper)).into()
            }
            _ => Next::Nothing,
        }
    }

    fn after(app: &mut App) {
        // the saved connections are there too
        app.pages.network.forget();
    }
}
