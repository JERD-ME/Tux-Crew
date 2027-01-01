// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Online access, a view of the page Firewall: which programs OpenSnitch lets go online. While the window is open, it can answer the questions of
//! OpenSnitch, too.

use std::path::Path;
use std::time::Duration;

use crew::snitch::serve::{Event, Teller, Trouble};
use crew::snitch::{ACTION, LOOK, Look, Rule, count, is_host, read};
use crew::{base64, guards, tr};
use egui::Ui;

use super::{Page, Pages};
use crate::answers::{ABOUT, ADDRESS, LASTS, name_of, scopes, times};
use crate::bridge::Bridge;
use crate::picker::Wanted;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide, by_admin, closed};

/// So many of the last connections are listed.
const LATELY: usize = 100;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Allow,
    Block,
    Use,
    Rest,
    Delete,
    New,
    Questions,
    Unasked,
    TurnOn,
    TurnOff,
}

#[derive(Clone)]
pub enum Item {
    Rule(Rule),
    Event(Event),
}

#[derive(Default)]
pub struct Access {
    /// Set while the questions are answered here.
    teller: Option<Teller>,
    /// They should be answered here, and where OpenSnitch looks for that.
    address: String,
    trouble: Option<Trouble>,
    look: Look,
    /// The step that is asked about now changes what happens without an answer.
    unasked: bool,
}

pub struct Online {
    pub list: ListPage<Access>,
}

impl Online {
    pub fn new(bridge: &Bridge) -> Online {
        Online { list: ListPage::new(bridge) }
    }

    /// True: that has changed.
    fn follow(&mut self, bridge: &Bridge) -> bool {
        let tool = &mut self.list.tool;
        let before = (tool.teller.is_some(), tool.trouble.take(), std::mem::take(&mut tool.address));
        (tool.teller, tool.trouble) = (bridge.answers.teller(), bridge.answers.trouble.clone());
        tool.address = bridge.settings.or(ADDRESS, "");
        before != (tool.teller.is_some(), tool.trouble.clone(), tool.address.clone())
    }
}

impl Page for Online {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        if self.follow(bridge) {
            self.list.reload(bridge);
        }
        self.list.show(ui, bridge);
    }

    fn opened(&mut self, bridge: &mut Bridge) {
        bridge.answer_opensnitch(); // the other window can be closed by now
        self.follow(bridge);
        self.list.opened(bridge);
    }

    fn left(&mut self, bridge: &mut Bridge) {
        self.list.left(bridge);
    }

    fn ran(&mut self, bridge: &mut Bridge) {
        self.list.ran(bridge);
    }
}

fn word(allows: bool) -> String {
    if allows { tr!("Allowed") } else { tr!("Blocked") }
}

fn rule(one: &Rule) -> Thing<Access> {
    let name = one.program().map_or_else(|| tr!("All programs"), name_of);
    let state = if one.on { word(one.allows) } else { tr!("Off") };
    let mut more = vec![one.about(), tr!("Name of the rule: {name}", name = one.name)];
    more.extend(Some(one.note.clone()).filter(|note| !note.is_empty()));
    if !one.is_always() {
        more.push(tr!("It counts for a while: {time}", time = one.lasts));
    }
    if one.first {
        more.push(tr!("It counts before all other rules."));
    }
    let shade = match (one.on, one.allows) {
        (false, _) => Shade::Dim,
        (_, true) => Shade::Plain,
        _ => Shade::Warn,
    };
    let can = vec![if one.on { Act::Rest } else { Act::Use }, Act::Delete];
    Thing::new(format!("rule {}", one.file), [name, one.places(), state])
        .group(tr!("Rules"))
        .shade(shade)
        .more(more.join("\n"))
        .can(Item::Rule(one.clone()), can)
}

fn event(one: &Event) -> Thing<Access> {
    let to = one.connection.to();
    let mut more = vec![one.connection.program.clone(), tr!("Last time: {time}", time = one.at)];
    more.extend(Some(&one.rule).filter(|rule| !rule.is_empty()).map(|rule| tr!("Decided by the rule {name}", name = rule)));
    let key = format!("event {} {to} {}", one.connection.program, one.allowed);
    let thing = Thing::new(key, [name_of(&one.connection.program), to, word(one.allowed)]).group(tr!("Since Tux Crew was opened"));
    let can = if one.connection.program.is_empty() { vec![] } else { vec![Act::Allow, Act::Block] };
    thing.shade(if one.allowed { Shade::Plain } else { Shade::Warn }).more(more.join("\n")).can(Item::Event(one.clone()), can)
}

/// The newest first, and what happens again and again only once.
fn lately(teller: &Teller) -> Vec<Thing<Access>> {
    let mut seen = std::collections::HashSet::new();
    let told = teller.told();
    let new = told.recent.iter().rev().filter(|one| seen.insert((one.connection.program.clone(), one.connection.to(), one.allowed)));
    new.take(LATELY).map(event).collect()
}

/// What is asked before a rule is written.
fn rule_form(program: &str, host: &str, allow: bool) -> Form {
    let what = vec![(tr!("allow it"), "allow".into()), (tr!("block it"), "deny".into())];
    let fields = vec![
        Field::text("program", tr!("Program")).value(program).long(),
        Field::choice("what", tr!("Rule"), what).value(if allow { "allow" } else { "deny" }),
        Field::text("host", tr!("Only for this name or address")).value(host).hint("example.org"),
    ];
    Form::new(tr!("New rule for {name}", name = name_of(program)), tr!("Go on…"), fields)
        .note(tr!("Without a name or an address, the rule counts wherever the program goes."))
}

fn change(words: String, title: String, note: String) -> Next {
    by_admin(format!("{ACTION} {words}"), title, note).into()
}

impl Tool for Access {
    type Act = Act;
    type Item = Item;
    type Seen = Look;

    fn page(pages: &mut Pages) -> &mut ListPage<Access> {
        &mut pages.online.list
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Online access"),
            columns: vec![(tr!("Program"), Wide::Rest(180.0)), (tr!("Where to"), Wide::Rest(240.0)), (tr!("State"), Wide::Rest(100.0))],
            lead: tr!("OpenSnitch asks before a program goes online for the first time, and keeps your answers as rules."),
            find: tr!("Find a program or an address"),
            buttons: vec![
                Button::line(Act::Allow, tr!("Allow it…")),
                Button::line(Act::Block, tr!("Block it…")),
                Button::line(Act::Use, tr!("Use the rule…")),
                Button::line(Act::Rest, tr!("Stop using the rule…")),
                Button::line(Act::Delete, tr!("Delete the rule…")),
                Button::sometimes(Act::New, tr!("New rule…")),
                Button::sometimes(Act::Questions, tr!("Who answers its questions…")),
                Button::sometimes(Act::Unasked, tr!("When nobody answers…")),
                Button::sometimes(Act::TurnOn, tr!("Turn on…")),
                Button::sometimes(Act::TurnOff, tr!("Turn off…")),
            ],
        }
    }

    fn unlock(&self) -> Option<String> {
        Some(LOOK.into())
    }

    /// What goes online changes all the time.
    fn soon(&self) -> Option<Duration> {
        self.teller.as_ref().map(|_| Duration::from_secs(3))
    }

    fn read(&self) -> Read<Access> {
        let (teller, trouble, address) = (self.teller.clone(), self.trouble.clone(), self.address.clone());
        Box::new(move |work, said| {
            let look = said.map(read).unwrap_or_default();
            let runs = guards::runs(&work.pc, "opensnitch");
            let mut note = vec![match (runs, &teller) {
                (Some(true), Some(teller)) if teller.told().connected => {
                    tr!("OpenSnitch is on, and its questions are answered here while Tux Crew is open.")
                }
                (Some(true), Some(_)) => tr!("OpenSnitch is on. Its questions are answered here as soon as it has found Tux Crew."),
                (Some(true), None) => match &trouble {
                    Some(Trouble::Taken) => tr!("OpenSnitch is on, and another window answers its questions. Close that one to answer them here."),
                    Some(Trouble::Elsewhere) => {
                        tr!("OpenSnitch is on, but it sends its questions to {address}. Tux Crew can only answer at a socket of this PC.", address)
                    }
                    Some(Trouble::Failed(why)) => tr!("OpenSnitch is on, but its questions can't be answered here: {why}", why),
                    None => tr!("OpenSnitch is on, and its questions aren't answered here."),
                },
                (Some(false), _) => tr!("OpenSnitch is off, so every program can go online."),
                (None, _) => tr!("Whether OpenSnitch runs can't be told here."),
            }];
            let mut can: Vec<Act> = runs.map(|runs| if runs { Act::TurnOff } else { Act::TurnOn }).into_iter().collect();
            if said.is_some() {
                can.extend([Act::New, Act::Questions, Act::Unasked]);
                note.push(if look.allows {
                    tr!("When nobody answers, a program may go online.")
                } else {
                    tr!("When nobody answers, a program is blocked.")
                });
                note.push(format!("{}.", count(&look.rules)));
                note.push(look.gaps());
            } else {
                // to end that, nobody needs the password
                can.extend((!address.is_empty()).then_some(Act::Questions));
                note.push(closed());
            }
            let mut things: Vec<_> = teller.iter().flat_map(lately).collect();
            things.extend(look.rules.iter().map(rule));
            Ok(Found { things, note: note.join(" ").trim_end().into(), can, whole: said.is_some(), seen: look, ..Found::default() })
        })
    }

    fn took(&mut self, look: Look) {
        let before = std::mem::replace(&mut self.look, look);
        if self.look.address.is_empty() {
            self.look.address = before.address; // read without the password this time
        }
    }

    fn wants_rest(&self) -> bool {
        true
    }

    fn after(app: &mut crate::app::App) {
        if std::mem::take(&mut app.pages.online.list.tool.unasked) {
            app.bridge.answers.meet_again();
        }
    }

    fn press(&mut self, act: Act, item: Option<&Item>, _: &List<Access>, bridge: &mut Bridge) -> Next {
        self.unasked = false; // the question before this one got a no
        match (act, item) {
            (Act::Allow | Act::Block, Some(Item::Event(one))) => {
                let to = if one.connection.host.is_empty() { &one.connection.address } else { &one.connection.host };
                Next::Fill(rule_form(&one.connection.program, to, act == Act::Allow))
            }
            (Act::Use | Act::Rest | Act::Delete, Some(Item::Rule(one))) => {
                let file = base64::encode(one.file.as_bytes());
                let (word, title) = match act {
                    Act::Use => ("on", tr!("Use the rule {name}", name = one.name)),
                    Act::Rest => ("off", tr!("Stop using the rule {name}", name = one.name)),
                    _ => ("delete", tr!("Delete the rule {name}", name = one.name)),
                };
                let note =
                    if act == Act::Use { one.about() } else { format!("{}\n{}", one.about(), tr!("Without the rule, OpenSnitch asks again.")) };
                change(format!("rule {file} {word}"), title, note)
            }
            (Act::New, _) => {
                bridge.pick(&tr!("The program that the rule is for"), Wanted::File(&[]), Path::new("/usr/bin"), |app, path| {
                    app.pages.online.list.fill(&app.bridge, Act::New, rule_form(&path.to_string_lossy(), "", true));
                });
                Next::Nothing
            }
            (Act::Questions, _) => {
                let who = vec![(tr!("Tux Crew, while it is open"), "here".into()), (tr!("the window of OpenSnitch, or nobody"), String::new())];
                let fields = vec![
                    Field::choice("who", tr!("Who answers"), who).value(if bridge.settings.or(ADDRESS, "").is_empty() { "" } else { "here" }),
                    Field::choice("lasts", tr!("An answer counts"), times()).value(&bridge.settings.or(LASTS, "")).only_if("who", "here"),
                    Field::choice("about", tr!("It counts for"), scopes()).value(&bridge.settings.or(ABOUT, "")).only_if("who", "here"),
                ];
                let note = tr!(
                    "A question waits in the live output for two minutes. OpenSnitch asks one question at a time: until it is answered, and while Tux Crew is closed, its own settings decide about everything else that is new."
                );
                Next::Fill(Form::new(tr!("Who answers the questions of OpenSnitch"), tr!("Save"), fields).note(note))
            }
            (Act::Unasked, _) => {
                let what = vec![(tr!("the program may go online"), "allow".into()), (tr!("the program is blocked"), "deny".into())];
                let field = Field::choice("what", tr!("Without an answer"), what).value(if self.look.allows { "allow" } else { "deny" });
                Next::Fill(Form::new(tr!("When nobody answers"), tr!("Go on…"), vec![field]))
            }
            (Act::TurnOn, _) => {
                let note = tr!(
                    "From then on, programs without a rule have to be allowed before they can go online. What happens when nobody answers is up to its settings."
                );
                guards::switch("opensnitch", "OpenSnitch", true, note).into()
            }
            (Act::TurnOff, _) => {
                guards::switch("opensnitch", "OpenSnitch", false, tr!("Every program can then go online. The rules are kept for later.")).into()
            }
            _ => Next::Nothing,
        }
    }

    fn filled(&mut self, act: Act, item: Option<&Item>, form: &Form) -> Next {
        match act {
            Act::Questions => {
                let here = form.value("who") == "here";
                let address = match (here, self.look.address.is_empty()) {
                    (false, _) => String::new(),
                    (_, false) => self.look.address.clone(),
                    _ => self.address.clone(),
                };
                if here && address.is_empty() {
                    return Next::Say(tr!("The settings of OpenSnitch don't say where it looks for a window that answers."));
                }
                let (lasts, about) = (form.value("lasts").to_string(), form.value("about").to_string());
                Next::Do(Box::new(move |app| {
                    let settings = &app.bridge.settings;
                    settings.set(ADDRESS, &address);
                    if !address.is_empty() {
                        settings.set(LASTS, &lasts);
                        settings.set(ABOUT, &about);
                    }
                    app.bridge.answer_opensnitch();
                    let page = &mut app.pages.online;
                    page.follow(&app.bridge);
                    page.list.close(&app.bridge);
                    page.list.reload(&mut app.bridge);
                }))
            }
            Act::Unasked => {
                self.unasked = true;
                let allow = form.value("what") == "allow";
                let (title, note) = if allow {
                    (tr!("Allow what nobody has answered"), tr!("Programs without a rule can then go online while no window is open."))
                } else {
                    let note = tr!("Programs without a rule can't go online then while no window is open. That can also stop updates and the clock.");
                    (tr!("Block what nobody has answered"), note)
                };
                change(format!("default {}", form.value("what")), title, note)
            }
            Act::Allow | Act::Block | Act::New => {
                let (program, host) = (form.value("program").trim(), form.value("host").trim());
                if !program.starts_with('/') {
                    return Next::Say(tr!("Write the whole path of the program, such as /usr/bin/curl."));
                }
                if !host.is_empty() && !is_host(host) {
                    return Next::Say(tr!("That is no name and no address of a computer."));
                }
                let (name, what) = (name_of(program), form.value("what"));
                let title = if what == "allow" { tr!("Allow {name} to go online", name) } else { tr!("Block {name} from going online", name) };
                let note = if host.is_empty() { tr!("Wherever it goes.") } else { tr!("Only for {host}.", host) };
                let mut lines = vec![program.to_string(), note];
                if what == "allow" {
                    lines.push(tr!("A rule that blocks exactly this is switched off."));
                }
                let forgets = |one: &Event| !one.allowed && !one.rule.is_empty() && !self.look.rules.iter().any(|rule| rule.name == one.rule);
                if what == "allow" && self.look.runs && matches!(item, Some(Item::Event(one)) if forgets(one)) {
                    lines.push(tr!(
                        "An answer that counts until OpenSnitch starts again blocked it. That answer counts more: turn OpenSnitch off and on again to end it."
                    ));
                }
                let host = if host.is_empty() { String::new() } else { format!(" {}", base64::encode(host.as_bytes())) };
                change(format!("add {what} {}{host}", base64::encode(program.as_bytes())), title, lines.join("\n"))
            }
            _ => Next::Nothing,
        }
    }
}
