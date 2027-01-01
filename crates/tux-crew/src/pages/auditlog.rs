// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Audit log, a view of the page Protection: what the kernel's audit has written down, and what it watches.

use crew::auditlog::{self, ACTION, Event, Group, LOOK, Look, SETS, can_watch, set_name, set_parts};
use crew::text::date;
use crew::{base64, guards, tr, trn};

use super::Pages;
use crate::bridge::Bridge;
use crate::picker::Wanted;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide, by_admin, closed};

pub type AuditLog = ListPage<Events>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Watch,
    Leave,
    File,
    Folder,
    Nothing,
    Start,
}

#[derive(Clone)]
pub enum Item {
    Set(&'static str),
    Own(String),
}

#[derive(Default)]
pub struct Events {
    /// What was picked, and is asked about.
    path: String,
}

fn group(group: Group) -> String {
    match group {
        Group::Failed => tr!("Wrong passwords"),
        Group::Watched => tr!("Changes to what is watched"),
        Group::Accounts => tr!("Changes to accounts"),
        Group::Itself => tr!("Protection turned on or off"),
        Group::Commands => tr!("Commands run as administrator"),
        Group::SignIns => tr!("Sign-ins"),
    }
}

fn event(n: usize, one: &Event) -> Thing<Events> {
    let when = date(one.last, "%Y-%m-%d %H:%M");
    let what = if one.many > 1 { format!("{} ({}×)", one.what(), one.many) } else { one.what() };
    let mut more = vec![];
    if one.many > 1 {
        more.push(tr!("Between {first} and {last}", first = date(one.first, "%Y-%m-%d %H:%M"), last = &when));
    }
    more.extend(Some(one.how.clone()).filter(|how| !how.is_empty()).map(|program| tr!("Program: {program}", program)));
    more.extend(Some(one.why()).filter(|why| !why.is_empty()).map(|why| tr!("Watched because: {why}", why)));
    let shade = if one.group() == Group::Failed { Shade::Warn } else { Shade::Plain };
    Thing::new(format!("event {n} {} {}", one.last, one.what()), [what, one.by(), when]).group(group(one.group())).shade(shade).more(more.join("\n"))
}

fn watched(look: &Look) -> Vec<Thing<Events>> {
    let mut all = vec![];
    for set in &SETS {
        let on = look.sets.iter().any(|name| name == set.name);
        let waits = on && look.missing.iter().any(|name| name == set.name);
        let state = match (on, waits) {
            (_, true) => tr!("After the next start"),
            (true, _) => tr!("On"),
            _ => tr!("Off"),
        };
        let thing = Thing::new(format!("set {}", set.name), [set_name(set.name), String::new(), state]).group(tr!("What is watched"));
        let can = if on { Act::Leave } else { Act::Watch };
        all.push(thing.shade(if on { Shade::Plain } else { Shade::Dim }).more(set_parts(set.name)).can(Item::Set(set.name), [can]));
    }
    for (path, reads) in &look.own {
        let how = if *reads { tr!("Reading and changing") } else { tr!("Changes") };
        let refused = look.refused.contains(path);
        let state = if refused { tr!("Not watched now") } else { how };
        let mut thing = Thing::new(format!("own {path}"), [path.clone(), String::new(), state]).group(tr!("What is watched"));
        if refused {
            thing = thing.shade(Shade::Warn).more(tr!(
                "The kernel doesn't watch it now. Either it wasn't there when the rules were loaded, such as a drive that is connected later, or the audit is locked until the next start."
            ));
        }
        all.push(thing.can(Item::Own(path.clone()), [Act::Leave]));
    }
    all
}

fn note(look: &Look) -> String {
    let mut note = vec![match look.state {
        _ if !look.writes => tr!("The service that writes the log doesn't run."),
        None => tr!("The kernel doesn't say whether its audit is on."),
        Some(0) => tr!("The audit is off in the kernel."),
        Some(1) => tr!("The audit is on."),
        Some(_) => tr!("The audit is on, and locked until the next start: changes count from then on."),
    }];
    if look.others > 0 {
        note.push(trn!("{n} rule is from somebody else.", "{n} rules are from somebody else.", look.others));
    }
    if look.lost > 0 {
        note.push(trn!(
            "{n} event was lost because too much happened at once.",
            "{n} events were lost because too much happened at once.",
            look.lost as usize
        ));
    }
    match &look.events {
        None => note.push(tr!("Its log can't be read.")),
        Some(_) if look.cut => note.push(tr!("The log is so large that only a part of it could be read: the newest events are missing.")),
        // otherwise it is empty because nobody writes it
        Some(events) if events.is_empty() && look.writes && look.state.is_some_and(|state| state > 0) => {
            note.push(tr!("The last week has nothing worth a look."))
        }
        Some(_) if look.more > 0 => note.push(trn!("{n} line more isn't shown.", "{n} lines more aren't shown.", look.more)),
        Some(_) => {}
    }
    note.join(" ")
}

fn change(words: String, title: String, note: String) -> Next {
    by_admin(format!("{ACTION} {words}"), title, note).into()
}

/// Asks how to watch what was picked.
fn picked(app: &mut crate::app::App, path: &std::path::Path) {
    let page = &mut app.pages.auditlog;
    let Some(path) = path.to_str().filter(|path| can_watch(path)).map(String::from) else {
        return page.say(tr!(
            "The audit can't watch that. Its path has a space or a special character, or it is a place where something changes all the time."
        ));
    };
    let what = vec![(tr!("Who changes it"), "changes".into()), (tr!("Who changes or reads it"), "all".into())];
    let form = Form::new(tr!("Watch {name}", name = &path), tr!("Go on…"), vec![Field::choice("what", tr!("What"), what)]);
    page.tool.path = path;
    page.fill(&app.bridge, Act::File, form);
}

impl Tool for Events {
    type Act = Act;
    type Item = Item;
    type Seen = ();

    fn page(pages: &mut Pages) -> &mut AuditLog {
        &mut pages.auditlog
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Audit log"),
            columns: vec![(tr!("What"), Wide::Rest(330.0)), (tr!("Who"), Wide::Rest(130.0)), (tr!("When"), Wide::Rest(140.0))],
            lead: tr!("The kernel can write down who changes important files, and the system who signs in. The list has the last seven days."),
            find: tr!("Words in the log"),
            buttons: vec![
                Button::line(Act::Watch, tr!("Watch it…")),
                Button::line(Act::Leave, tr!("Stop watching it…")),
                Button::sometimes(Act::File, tr!("Watch a file…")),
                Button::sometimes(Act::Folder, tr!("Watch a folder…")),
                Button::sometimes(Act::Nothing, tr!("Stop watching all of it…")),
                Button::sometimes(Act::Start, tr!("Turn on the service…")),
            ],
        }
    }

    fn unlock(&self) -> Option<String> {
        Some(LOOK.into())
    }

    fn wants_rest(&self) -> bool {
        true
    }

    fn read(&self) -> Read<Events> {
        Box::new(|work, said| {
            let Some(said) = said else { return Ok(Found { note: closed(), ..Found::default() }) };
            let look = auditlog::read(said);
            let mut things: Vec<_> = look.events.iter().flatten().enumerate().map(|(n, one)| event(n, one)).collect();
            things.extend(watched(&look));
            let mut can = vec![Act::File, Act::Folder];
            can.extend((!look.sets.is_empty() || !look.own.is_empty()).then_some(Act::Nothing));
            can.extend((!look.writes && !guards::services(&work.pc, "auditd").is_empty()).then_some(Act::Start));
            Ok(Found { things, note: note(&look), can, whole: true, ..Found::default() })
        })
    }

    fn press(&mut self, act: Act, item: Option<&Item>, _: &List<Events>, bridge: &mut Bridge) -> Next {
        let writes = tr!("Each change is then in the log, with the time, the user and the program.");
        match (act, item) {
            (Act::Watch, Some(Item::Set(name))) => change(format!("set {name} on"), tr!("Watch {name}", name = set_name(name)), writes),
            (Act::Leave, Some(item)) => {
                let (words, name) = match item {
                    Item::Set(name) => (format!("set {name} off"), set_name(name)),
                    Item::Own(path) => (format!("path {} off", base64::encode(path.as_bytes())), path.clone()),
                };
                change(words, tr!("Stop watching {name}", name), tr!("Changes to it aren't written down any more."))
            }
            (Act::File | Act::Folder, _) => {
                let wanted = if act == Act::File { Wanted::File(&[]) } else { Wanted::Folder };
                let title = if act == Act::File { tr!("The file to watch") } else { tr!("The folder to watch") };
                let start = bridge.pc.home.clone();
                bridge.pick(&title, wanted, &start, |app, path| picked(app, &path));
                Next::Nothing
            }
            (Act::Nothing, _) => {
                change("nothing".into(), tr!("Stop watching all of it"), tr!("Only takes away what was chosen here. Rules from somebody else stay."))
            }
            (Act::Start, _) => guards::switch("auditd", "auditd", true, tr!("It then runs now and after each start.")).into(),
            _ => Next::Nothing,
        }
    }

    fn filled(&mut self, _: Act, _: Option<&Item>, form: &Form) -> Next {
        let words = format!("path {} {}", base64::encode(self.path.as_bytes()), form.value("what"));
        let note = tr!("Whoever does that is then in the log, with the time and the program. A folder counts with all that is in it.");
        change(words, tr!("Watch {name}", name = &self.path), note)
    }
}
