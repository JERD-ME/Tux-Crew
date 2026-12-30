// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Default apps, a view of the page Startup: which app opens links, videos and documents, another one for them, and choices that lead nowhere.

use crew::defaults::{self, By, Default as Choice, Gone};
use crew::text::{capital, printable};
use crew::{tr, trn};

use super::Pages;
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide};

pub type Defaults = ListPage<Openers>;

/// Letters of a name.
const LONG: usize = 200;
/// Stands for what is in use already, where that is no app.
const SAME: &str = "=";

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Change,
    Repair,
    All,
}

/// What a line is about.
#[derive(Clone)]
pub enum Item {
    Choice(Choice),
    Gone(Gone),
}

#[derive(Default)]
pub struct Openers {
    gone: Vec<Gone>,
}

fn choice(one: &Choice) -> Thing<Openers> {
    let with = match &one.now[..] {
        [] if one.can.is_empty() => capital(&tr!("nothing on this PC")),
        [] => capital(&tr!("not chosen")),
        [app] => app.clone(),
        [app, others @ ..] => tr!("{app}, some of them {others}", app, others = others.join(", ")),
    };
    let by = match one.by {
        By::User => tr!("You"),
        By::System => tr!("Your system"),
        By::Nobody => tr!("Nobody"),
    };
    let mut about = vec![];
    if let Some(gone) = &one.gone {
        about.push(tr!("Your choice was {app}, which isn't on this PC any more.", app = printable(gone, LONG)));
    }
    if one.by == By::Nobody && one.can.len() > 1 {
        about.push(tr!("Nobody has chosen one, so your desktop takes one of those that can."));
    }
    if !one.can.is_empty() {
        about.push(tr!("Can open it: {apps}", apps = one.can.iter().map(|app| &app.name[..]).collect::<Vec<_>>().join(", ")));
    }
    let can = if one.can.is_empty() { vec![] } else { vec![Act::Change] };
    Thing::new(one.key, [defaults::kind_words(one.key), with, by])
        .group(tr!("What opens what"))
        .shade(if one.gone.is_some() { Shade::Warn } else { Shade::Plain })
        .more(about.join("\n"))
        .can(Item::Choice(one.clone()), can)
}

fn gone(one: &Gone) -> Thing<Openers> {
    let count = trn!("{n} type", "{n} types", one.types.len());
    Thing::new(format!("gone {}", one.id), [printable(&one.id, LONG), capital(&tr!("isn't on this PC any more")), count])
        .group(tr!("Choices that lead nowhere"))
        .shade(Shade::Warn)
        .more(defaults::types_words(&one.types))
        .can(Item::Gone(one.clone()), [Act::Repair])
}

impl Tool for Openers {
    type Act = Act;
    type Item = Item;
    type Seen = Vec<Gone>;

    fn page(pages: &mut Pages) -> &mut Defaults {
        &mut pages.defaults
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Default apps"),
            columns: vec![
                (tr!("Files and links"), Wide::Rest(150.0)),
                (tr!("Open with"), Wide::Rest(160.0)),
                (tr!("Decided by"), Wide::Fixed(130.0)),
            ],
            lead: tr!("Which app opens what when you double click it, or follow a link. It counts for your account only."),
            find: String::new(),
            buttons: vec![
                Button::line(Act::Change, tr!("Change…")),
                Button::line(Act::Repair, tr!("Take this choice away…")),
                Button::sometimes(Act::All, tr!("Take all of these away…")).tip(tr!("All choices that lead nowhere.")),
            ],
        }
    }

    fn read(&self) -> Read<Openers> {
        Box::new(|work, _| {
            let state = defaults::read(&work.pc);
            let things = state.all.iter().map(choice).chain(state.gone.iter().map(gone)).collect();
            let note = if state.gone.is_empty() { tr!("All of your choices lead to an app that is there.") } else { String::new() };
            let can = if state.gone.is_empty() { vec![] } else { vec![Act::All] };
            Ok(Found { things, note, can, seen: state.gone, ..Found::default() })
        })
    }

    fn took(&mut self, seen: Vec<Gone>) {
        self.gone = seen;
    }

    fn press(&mut self, act: Act, item: Option<&Item>, _: &List<Openers>, _: &mut Bridge) -> Next {
        match (act, item) {
            (Act::Change, Some(Item::Choice(one))) => {
                let twice = |name: &str| one.can.iter().filter(|app| app.name == name).count() > 1;
                let name = |app: &defaults::Opener| {
                    if twice(&app.name) {
                        format!("{} ({})", app.name, printable(app.id.trim_end_matches(".desktop"), LONG))
                    } else {
                        app.name.clone()
                    }
                };
                let mut names: Vec<(String, String)> = one.can.iter().map(|app| (name(app), app.id.clone())).collect();
                names.push((tr!("Leave it to the system"), String::new()));
                let command = one.by == By::User && one.id.is_empty();
                if command {
                    names.insert(0, (one.now.join(", "), SAME.into())); // Plasma can have a command there, which is no app
                }
                let now = if command {
                    SAME.to_string()
                } else if one.by == By::User || one.can.iter().any(|app| app.id == one.id) {
                    one.id.clone()
                } else {
                    String::new()
                };
                let fields = vec![Field::choice("app", tr!("Open with"), names).value(&now)];
                Next::Fill(Form::new(defaults::kind_words(one.key), tr!("Save"), fields))
            }
            (Act::Repair, Some(Item::Gone(one))) => defaults::repair_step(std::slice::from_ref(one)).into(),
            (Act::All, _) if !self.gone.is_empty() => defaults::repair_step(&self.gone).into(),
            _ => Next::Nothing,
        }
    }

    fn filled(&mut self, _: Act, item: Option<&Item>, form: &Form) -> Next {
        let Some(Item::Choice(one)) = item else { return Next::Nothing };
        if form.value("app") == SAME {
            return Next::Say(tr!("This one is in use already."));
        }
        let app = one.can.iter().find(|app| app.id == form.value("app"));
        defaults::choose_step(one, app).into()
    }
}
