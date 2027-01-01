// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Network alerts, a view of the page Firewall: what Suricata has seen on the network that looks like an attack.

use crew::step::Fix;
use crew::suricata::{self, ACTION, Alert, LOOK, Look, Muted, cards};
use crew::text::{date, human};
use crew::{guards, tr};

use super::Pages;
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide, by_admin, closed};

pub type NetAlerts = ListPage<Alerts>;

const NAME: &str = "suricata";

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Mute,
    Unmute,
    Rules,
    Card,
    TurnOn,
    TurnOff,
}

#[derive(Clone)]
pub enum Item {
    Alert(Alert),
    Muted(Muted),
}

#[derive(Default)]
pub struct Alerts {
    look: Look,
    cards: Vec<String>,
}

fn alert(one: &Alert) -> Thing<Alerts> {
    let (group, shade) = match one.severity {
        1 => (tr!("Serious"), Shade::Fail),
        2 => (tr!("Worth a look"), Shade::Warn),
        _ => (tr!("For your information"), Shade::Plain),
    };
    let mut more = vec![tr!("Between {first} and {last}", first = &one.first, last = &one.last)];
    more.extend(Some(&one.kind).filter(|kind| !kind.is_empty()).cloned());
    more.extend(one.pairs.iter().map(|pair| {
        let to = if pair.port.is_empty() { pair.to.clone() } else { format!("{} ({})", pair.to, pair.port) };
        format!("{} → {to}, {}×", pair.from, pair.many)
    }));
    if one.blocked {
        more.push(tr!("Suricata has blocked it."));
    }
    let thing = Thing::new(format!("alert {} {}", one.group, one.signature), [one.text.clone(), format!("{}×", one.many), one.last.clone()]);
    thing.group(group).shade(shade).more(more.join("\n")).can(Item::Alert(one.clone()), [Act::Mute])
}

fn muted(one: &Muted, alerts: &[Alert]) -> Thing<Alerts> {
    let name = alerts.iter().find(|a| (&a.group, &a.signature) == (&one.group, &one.signature)).map(|a| a.text.clone());
    let name = name.unwrap_or_else(|| tr!("Rule {number}", number = &one.signature));
    let about = one.address.as_ref().map_or_else(|| tr!("from everybody"), |address| tr!("from {address}", address));
    let key = format!("muted {} {} {}", one.group, one.signature, one.address.as_deref().unwrap_or_default());
    let thing = Thing::new(key, [name, String::new(), about]).group(tr!("Not reported")).shade(Shade::Dim);
    if one.other {
        thing.more(tr!("Somebody wrote this into the file of Suricata by hand."))
    } else {
        thing.can(Item::Muted(one.clone()), [Act::Unmute])
    }
}

fn note(look: &Look) -> String {
    let mut note = vec![match (look.runs, &look.card) {
        (false, _) => tr!("Suricata doesn't run."),
        (true, Some(card)) => tr!("Suricata looks at the network card {card}.", card),
        (true, None) => tr!("Suricata runs."),
    }];
    if let Some(bytes) = look.memory {
        note.push(tr!("It uses {size} of memory.", size = human(bytes)));
    }
    match look.rules {
        Some((many, at)) if many > 0 => note.push(tr!("It has {count} rules, last renewed {when}.", count = many, when = date(at, "%Y-%m-%d"))),
        _ => note.push(tr!("It has no rules yet, so it finds nothing. Renew the rules first.")),
    }
    if look.inline {
        note.push(tr!("Somebody has set it up so that it can block traffic. This page only changes what it reports."));
    }
    if let Some((all, lost)) = look.counted.filter(|(all, lost)| *lost > all / 100) {
        note.push(tr!("It had no time for {share} % of the traffic.", share = lost * 100 / all.max(1)));
    }
    if look.no_log {
        note.push(tr!("Its log can't be read, so nobody knows here what it has found."));
    } else if look.runs && look.alerts.is_empty() && look.since.is_empty() {
        note.push(tr!("It has reported nothing so far."));
    } else if look.runs && look.alerts.is_empty() {
        note.push(tr!("It has reported nothing since {when}.", when = look.since));
    } else if !look.since.is_empty() {
        note.push(tr!("This is what its log says since {when}.", when = look.since));
    }
    if look.runs && !look.starts {
        note.push(tr!("It doesn't run after the next start."));
    }
    note.join(" ")
}

fn change(words: String, title: String, note: String) -> Next {
    by_admin(format!("{ACTION} {words}"), title, note).into()
}

/// The helper refuses it without this, because it can take the network away.
fn told(fix: Fix, note: String) -> Fix {
    Fix { id: format!("{} {}", fix.id, guards::TOLD), grave: true, note, ..fix }
}

impl Tool for Alerts {
    type Act = Act;
    type Item = Item;
    type Seen = (Look, Vec<String>);

    fn page(pages: &mut Pages) -> &mut NetAlerts {
        &mut pages.netalerts
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Network alerts"),
            columns: vec![(tr!("Alert"), Wide::Rest(360.0)), (tr!("Times"), Wide::Fixed(70.0)), (tr!("Last seen"), Wide::Rest(150.0))],
            lead: tr!(
                "Suricata compares the traffic of a network card with the patterns of known attacks, and only reports. Many alerts are harmless: look at who talks to whom."
            ),
            find: tr!("Words in an alert"),
            buttons: vec![
                Button::line(Act::Mute, tr!("Don't report it any more…")),
                Button::line(Act::Unmute, tr!("Report it again…")),
                Button::sometimes(Act::Rules, tr!("Renew the rules…")),
                Button::sometimes(Act::Card, tr!("Another network card…")),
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

    fn read(&self) -> Read<Alerts> {
        Box::new(|work, said| {
            let pc = &work.pc;
            let runs = guards::runs(pc, NAME);
            let mut can = vec![];
            can.extend(runs.map(|runs| if runs { Act::TurnOff } else { Act::TurnOn }));
            let Some(said) = said else {
                let state = match runs {
                    Some(true) => tr!("Suricata runs."),
                    Some(false) => tr!("Suricata doesn't run."),
                    None => String::new(),
                };
                return Ok(Found { note: format!("{state} {}", closed()).trim().into(), can, ..Found::default() });
            };
            let look = suricata::read(said);
            let mut things: Vec<_> = look.alerts.iter().map(alert).collect();
            things.extend(look.muted.iter().map(|one| muted(one, &look.alerts)));
            let cards = cards(pc);
            can.extend(pc.have("suricata-update").then_some(Act::Rules));
            can.extend(cards.iter().any(|card| Some(card) != look.card.as_ref()).then_some(Act::Card));
            Ok(Found { things, note: note(&look), can, whole: true, seen: (look, cards), missing: None })
        })
    }

    fn took(&mut self, (look, cards): (Look, Vec<String>)) {
        (self.look, self.cards) = (look, cards);
    }

    fn press(&mut self, act: Act, item: Option<&Item>, _: &List<Alerts>, _: &mut Bridge) -> Next {
        match (act, item) {
            (Act::Mute, Some(Item::Alert(one))) => {
                let mut from: Vec<&str> = one.pairs.iter().map(|pair| pair.from.as_str()).collect();
                from.sort_unstable();
                from.dedup();
                let names = [(tr!("from everybody"), String::new())]
                    .into_iter()
                    .chain(from.iter().map(|one| (tr!("from {address}", address = one), one.to_string())));
                let fields = vec![Field::choice("from", tr!("When it comes"), names.collect())];
                let note = tr!("Suricata goes on looking, but this alert doesn't appear any more.");
                Next::Fill(Form::new(tr!("Don't report: {alert}", alert = &one.text), tr!("Go on…"), fields).note(note))
            }
            (Act::Unmute, Some(Item::Muted(one))) => {
                let address = one.address.as_ref().map(|address| format!(" {address}")).unwrap_or_default();
                let title = tr!("Report rule {number} again", number = &one.signature);
                change(format!("unmute {} {}{address}", one.group, one.signature), title, tr!("The alert appears again when Suricata sees it."))
            }
            (Act::Rules, _) => {
                let note = tr!(
                    "suricata-update fetches the free rules of Emerging Threats, or those that somebody has set up here. That can take some minutes."
                );
                change("rules".into(), tr!("Renew the rules of Suricata"), note)
            }
            (Act::Card, _) => {
                let names = self.cards.iter().map(|card| (card.clone(), card.clone())).collect();
                let field = Field::choice("card", tr!("Network card"), names).value(self.look.card.as_deref().unwrap_or_default());
                Next::Fill(Form::new(tr!("The network card that Suricata looks at"), tr!("Go on…"), vec![field]))
            }
            (Act::TurnOn, _) => {
                let note = tr!(
                    "It then runs now and after each start. With a full set of rules it takes about 500 MB of memory, and more work for the processor during large downloads."
                );
                let mut fix = guards::switch(NAME, "Suricata", true, note);
                if self.look.inline {
                    let note = tr!(
                        "All traffic goes through Suricata here, and its rules decide what gets through. If something doesn't reach the network any more, turn it off again."
                    );
                    fix = told(fix, note);
                }
                fix.into()
            }
            (Act::TurnOff, _) => {
                let mut fix = guards::switch(NAME, "Suricata", false, tr!("Nobody then looks at the traffic of this PC."));
                if self.look.inline {
                    let note = tr!(
                        "All traffic goes through Suricata here. Without it, this PC may have no network until Suricata runs again or somebody changes the rules of the firewall."
                    );
                    fix = told(fix, note);
                }
                fix.into()
            }
            _ => Next::Nothing,
        }
    }

    fn filled(&mut self, act: Act, item: Option<&Item>, form: &Form) -> Next {
        match (act, item) {
            (Act::Card, _) => {
                let card = form.value("card");
                let note = tr!("Suricata starts again. If it doesn't work with this card, the old one comes back.");
                change(format!("card {card}"), tr!("Look at the network card {card}", card), note)
            }
            (Act::Mute, Some(Item::Alert(one))) => {
                let from = Some(form.value("from")).filter(|from| !from.is_empty()).map(|from| format!(" {from}")).unwrap_or_default();
                let title = tr!("Don't report: {alert}", alert = &one.text);
                change(format!("mute {} {}{from}", one.group, one.signature), title, tr!("You can take that back in the list “Not reported”."))
            }
            _ => Next::Nothing,
        }
    }
}
