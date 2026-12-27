// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Power: the power profile, batteries and where charging stops, TLP, what keeps the PC awake, and what powertop measures.

use crew::energy::{self, Awake, LOOK, Measured};
use crew::loads::{self, Part};
use crew::power;
use crew::step::Fix;
use crew::system::Pm;
use crew::text::capital;
use crew::tr;

use super::Pages;
use crate::bridge::Bridge;
use crate::output;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide, by_admin, install_hint};

pub type Power = ListPage<Watts>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Profile,
    Limit,
    Mains,
    Battery,
    Fitting,
}

#[derive(Clone)]
pub enum Item {
    /// The step with a profile for each choice.
    Profile(Box<Fix>),
    /// The name of the battery for the kernel, and its limit.
    Battery(String, u32),
    Tlp,
}

#[derive(Default)]
pub struct Watts {
    powertop: bool,
}

fn battery(part: &Part, limit: Option<u32>) -> Thing<Watts> {
    let figure = |name: String| part.figures.iter().find(|(one, _)| *one == name).map(|(_, value)| value.clone()).filter(|value| !value.is_empty());
    let mut state: Vec<String> = [figure(tr!("Charge")), figure(tr!("State"))].into_iter().flatten().collect();
    state.extend(figure(tr!("Time left")).map(|time| tr!("{time} left", time)));
    state.extend(figure(tr!("Time until full")).map(|time| tr!("full in {time}", time)));
    let stops = limit.map(|n| if n < 100 { tr!("Charging stops at {n} %", n) } else { tr!("Charged to the full") }).unwrap_or_default();
    let more: Vec<String> = part.figures.iter().map(|(name, value)| format!("{name}: {value}")).collect();
    let id = part.key.split_once(' ').map_or(part.key.as_str(), |(_, id)| id).to_string();
    let title = if part.name.is_empty() { part.title.clone() } else { format!("{}: {}", part.title, part.name) };
    let thing = Thing::new(&part.key, [title, capital(&state.join(", ")), stops]).group(tr!("Batteries")).more(more.join("\n"));
    match limit {
        Some(limit) => thing.can(Item::Battery(id, limit), [Act::Limit]),
        None => thing,
    }
}

fn keeps_awake(a: &Awake) -> Thing<Watts> {
    let more = tr!(
        "{who} (process {pid}) says why: {why}. Close it, or what it is doing, and the PC can rest again.",
        who = a.who,
        pid = a.pid,
        why = a.why
    );
    Thing::new(format!("awake {} {}", a.pid, a.what), [a.who.clone(), capital(&tr!("prevents: {what}", what = a.what)), a.why.clone()])
        .group(tr!("What keeps the PC awake"))
        .more(more)
}

fn measured(found: &Measured) -> Vec<Thing<Watts>> {
    let mut things = vec![];
    for (n, [about, usage, events]) in found.consumers.iter().enumerate() {
        let wakes = tr!("wakes the processor {n} times each second", n = events);
        things.push(
            Thing::new(format!("uses {n} {about}"), [about.clone(), capital(&wakes), usage.clone()])
                .group(tr!("What keeps the processor busy (powertop)")),
        );
    }
    for [about, command] in &found.settings {
        let more = tr!(
            "powertop would set this:\n{command}\nThis page only shows it. On a desktop PC it saves little, and a mouse, a sound card or a network card can start to misbehave.",
            command
        );
        things.push(
            Thing::new(format!("could {about} {command}"), [about.clone(), String::new(), String::new()])
                .group(tr!("Settings that could save power (powertop)"))
                .more(more),
        );
    }
    things
}

impl Tool for Watts {
    type Act = Act;
    type Item = Item;
    type Seen = bool;

    fn page(pages: &mut Pages) -> &mut Power {
        &mut pages.power
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Power"),
            columns: vec![(tr!("What"), Wide::Rest(250.0)), (tr!("State"), Wide::Rest(250.0)), (tr!("More"), Wide::Rest(170.0))],
            lead: tr!("Where the power goes, and how fast or quiet the PC runs."),
            find: String::new(),
            buttons: vec![
                Button::line(Act::Profile, tr!("Change the profile…")),
                Button::line(Act::Limit, tr!("Where charging stops…")),
                Button::line(Act::Mains, tr!("Settings for mains power…")),
                Button::line(Act::Battery, tr!("Settings for battery…")),
                Button::line(Act::Fitting, tr!("Let TLP choose…")),
            ],
        }
    }

    fn unlock(&self) -> Option<String> {
        self.powertop.then(|| LOOK.into())
    }

    fn read(&self) -> Read<Watts> {
        Box::new(|work, secret| {
            let pc = &work.pc;
            let mut things = vec![];
            let now = tr!("Speed and quiet");
            let profiles = power::look(pc);
            if let Some(p) = &profiles {
                let about = p.profiles.iter().find(|one| one.name == p.now).map(|one| one.about.clone()).unwrap_or_default();
                let thing = Thing::new("profile", [tr!("Power profile"), p.now.clone(), String::new()]).group(&now).more(about);
                things.push(match power::step(p) {
                    Some(step) => thing.can(Item::Profile(Box::new(step)), [Act::Profile]),
                    None => thing,
                });
            }
            if let Some(tlp) = energy::tlp(pc) {
                let state = if tlp.on { tr!("On") } else { tr!("Installed, but off") };
                let mode = if tlp.mode.is_empty() { String::new() } else { tr!("set for: {mode}", mode = tlp.mode) };
                let more = tr!(
                    "TLP saves power on laptops. It chooses its settings by itself when the charger is plugged in or out; the buttons do it by hand."
                );
                things.push(
                    Thing::new("tlp", ["TLP".into(), state, mode])
                        .group(&now)
                        .shade(if tlp.on { Shade::Plain } else { Shade::Dim })
                        .more(more)
                        .can(Item::Tlp, if tlp.on { vec![Act::Mains, Act::Battery, Act::Fitting] } else { vec![] }),
                );
            }
            if let Some(on) = energy::thermald(pc) {
                let state = if on { tr!("On") } else { tr!("Off") };
                let more =
                    tr!("thermald keeps Intel processors from getting too hot. Turn it on or off on the page Task Manager, with the other services.");
                things.push(Thing::new("thermald", ["thermald".into(), state, String::new()]).group(&now).more(more));
            }
            if let Some(how) = energy::processor(pc) {
                let more = tr!("The driver of the processor, the rule it follows, and what it prefers. The power profile sets these.");
                things.push(Thing::new("processor", [tr!("Processor"), how, String::new()]).group(&now).more(more));
            }
            things.extend(loads::batteries(pc).iter().map(|part| {
                let id = part.key.split_once(' ').map_or("", |(_, id)| id);
                battery(part, energy::limit(pc, id))
            }));
            things.extend(energy::awake(pc).unwrap_or_default().iter().map(keeps_awake));
            let powertop = pc.have("powertop");
            things.extend(secret.map(energy::measured).iter().flat_map(measured));
            let note = match () {
                () if powertop && secret.is_none() => tr!("With your password, powertop also measures for ten seconds what uses power."),
                () if !powertop => {
                    tr!("To see what uses power, install powertop: {how}", how = install_hint(work.system.pm, &[(Pm::None, "powertop")]))
                }
                () => String::new(),
            };
            Ok(Found { things, note, whole: !powertop || secret.is_some(), seen: powertop, ..Found::default() })
        })
    }

    fn took(&mut self, powertop: bool) {
        self.powertop = powertop;
    }

    fn press(&mut self, act: Act, item: Option<&Item>, _: &List<Watts>, _: &mut Bridge) -> Next {
        let by_hand = |what: &str, title: String| {
            by_admin(
                format!("tlp {what}"),
                title,
                tr!("This holds until TLP chooses by itself again, such as when the charger is plugged in or out."),
            )
            .into()
        };
        match (act, item) {
            (Act::Profile, Some(Item::Profile(step))) => {
                let name = |fix: &Fix| {
                    let name = crew::step::verbless(&fix.id).to_string();
                    (if fix.note.is_empty() { name.clone() } else { format!("{name}: {}", fix.note) }, name)
                };
                let now = step.options.get(step.now).map(|fix| name(fix).1).unwrap_or_default();
                let field = Field::choice("profile", tr!("Profile"), step.options.iter().map(name).collect()).value(&now);
                Next::Fill(Form::new(tr!("Power profile"), tr!("Use it"), vec![field]))
            }
            (Act::Limit, Some(Item::Battery(_, now))) => {
                // the one that counts now can be of another program
                let mut all = vec![60, 70, 80, 90, 100, i64::from(*now)];
                all.sort_unstable();
                all.dedup();
                let names =
                    all.into_iter().map(|n| (if n == 100 { tr!("100 %, as it was made") } else { format!("{n} %") }, n.to_string())).collect();
                let field = Field::choice("limit", tr!("Stop at"), names).value(&now.to_string());
                Next::Fill(Form::new(tr!("Where charging stops"), tr!("Set it"), vec![field]))
            }
            (Act::Mains, _) => by_hand("ac", tr!("Use the settings for mains power")),
            (Act::Battery, _) => by_hand("bat", tr!("Use the settings for the battery")),
            (Act::Fitting, _) => {
                by_admin("tlp start", tr!("Let TLP choose"), tr!("It looks whether the charger is plugged in, and uses the settings for that."))
                    .into()
            }
            _ => Next::Nothing,
        }
    }

    fn filled(&mut self, _: Act, item: Option<&Item>, form: &Form) -> Next {
        match item {
            Some(Item::Profile(step)) => {
                let name = form.value("profile");
                match step.options.iter().enumerate().find(|(_, fix)| crew::step::verbless(&fix.id) == name) {
                    Some((n, _)) if n == step.now => Next::Say(tr!("This profile is in use already.")),
                    Some((_, fix)) => {
                        let grave = !fix.confirm.is_empty();
                        Fix { record: "tool".into(), group: String::new(), grave, ..fix.clone() }.into()
                    }
                    None => Next::Nothing,
                }
            }
            Some(Item::Battery(name, now)) => {
                let limit = form.value("limit");
                if limit == now.to_string() {
                    return Next::Say(tr!("It stops there already."));
                }
                let note: output::Part = if limit == "100" {
                    tr!("The battery is charged to the full again, which makes it age faster when it is always plugged in.").into()
                } else {
                    tr!("A battery that isn't always full lasts for more years. In return, the PC runs for a shorter time without its charger.")
                        .into()
                };
                by_admin(format!("battery-limit {name} {limit}"), tr!("Stop charging at {limit} %", limit), note).into()
            }
            _ => Next::Nothing,
        }
    }
}
