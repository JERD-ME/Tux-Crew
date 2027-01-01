// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Timers: what runs by itself at set times, with systemd or cron.

use crew::security;
use crew::step::Fix;
use crew::text::capital;
use crew::timers::{self, New, Often, Timer, Whose};
use crew::units::{is_vital, never_start};
use crew::{names, tr};

use super::Pages;
use crate::bridge::Bridge;
use crate::output::Part;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Missing, Next, Read, Shade, Thing, Tool, Wide, by_admin, by_commands};

pub type Timers = ListPage<Clocks>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    New,
    Now,
    On,
    Off,
    Remove,
}

#[derive(Default)]
pub struct Clocks {
    systemd: bool,
    cron: bool,
}

/// The schedule of this app has a page of its own.
fn of_the_app(timer: &Timer) -> bool {
    [names::ID, names::OTHER_ID].iter().any(|id| timer.unit.strip_prefix(id).is_some_and(|rest| rest.starts_with(['-', '.'])))
}

fn thing(t: &Timer) -> Thing<Clocks> {
    let group = match (t.whose, t.cron) {
        (Whose::Mine, false) => tr!("Yours"),
        (Whose::Mine, true) => tr!("Yours, with cron"),
        (Whose::System, false) => tr!("Of the system"),
        (Whose::System, true) => tr!("Of the system, with cron"),
    };
    let name = if t.about.is_empty() || t.cron { t.about.clone() } else { format!("{} ({})", t.about, t.unit.trim_end_matches(".timer")) };
    let next = match () {
        () if !t.on => tr!("Off"),
        () if !t.never.is_empty() => tr!("Never"),
        () if t.next.is_empty() => String::new(),
        () => t.next.clone(),
    };
    let mut more: Vec<String> = Some(t.never.clone()).filter(|why| !why.is_empty()).into_iter().collect();
    if !t.does.is_empty() && t.does != t.about {
        more.push(tr!("It starts {what}.", what = t.does));
    }
    if !t.last.is_empty() {
        more.push(tr!("It ran last on {time}.", time = t.last));
    }
    if !t.file.is_empty() {
        more.push(tr!("Written down in {file}.", file = t.file));
    }
    let mut can = vec![];
    if of_the_app(t) {
        more.push(tr!("This one belongs to the page Schedule. Change it there."));
    } else {
        // the admin helper doesn't start what holds the system together, or what turns the PC off
        let refused = t.whose == Whose::System && (is_vital(&t.does) || never_start(&t.does));
        if !t.cron && t.does.ends_with(".service") && !refused {
            can.push(Act::Now);
        }
        if t.switch {
            can.push(if t.on { Act::Off } else { Act::On });
        }
        if t.ours {
            can.push(Act::Remove);
        }
    }
    Thing::new(format!("{:?} {} {}", t.whose, t.file, t.unit), [name, capital(&t.when), next])
        .group(group)
        .shade(if t.on && t.never.is_empty() { Shade::Plain } else { Shade::Dim })
        .more(more.join("\n"))
        .can(t.clone(), can)
}

fn often(word: &str) -> Often {
    match word {
        "start" => Often::Start,
        "hour" => Often::Hour,
        "week" => Often::Week,
        "month" => Often::Month,
        _ => Often::Day,
    }
}

impl Clocks {
    fn form(&self) -> Form {
        let named = |names: Vec<(String, &str)>| names.into_iter().map(|(name, value)| (name, value.to_string())).collect();
        let times = vec![
            (tr!("Every day"), "day"),
            (tr!("Every hour"), "hour"),
            (tr!("Every Monday"), "week"),
            (tr!("On the first of the month"), "month"),
            (tr!("After each start"), "start"),
        ];
        let mut fields = vec![
            Field::text("name", tr!("Name")).hint(tr!("Copy my photos")),
            Field::text("command", tr!("Command")).hint("/home/me/copy.sh"),
            Field::choice("often", tr!("When"), named(times)),
            Field::text("at", tr!("At")).hint("18:30").value("12:00"),
        ];
        if self.systemd && self.cron {
            fields.push(Field::choice("with", tr!("With"), named(vec![("systemd".into(), "systemd"), ("cron".into(), "cron")])));
        }
        Form::new(tr!("A new job that runs by itself"), tr!("Make it…"), fields)
    }

    fn make(&self, form: &Form) -> Next {
        let often = often(form.value("often"));
        let at = timers::clock(form.value("at"));
        if at.is_none() && !matches!(often, Often::Start | Often::Hour) {
            return Next::Say(tr!("Write the time as hours and minutes, such as 18:30."));
        }
        let cron = if self.systemd && self.cron { form.value("with") == "cron" } else { !self.systemd };
        let new = New { name: form.value("name").into(), command: form.value("command").into(), often, at: at.unwrap_or_default(), cron };
        if let Some(why) = timers::wrong(&new) {
            return Next::Say(why);
        }
        let mut note = tr!("It runs this with your own rights, without asking:\n{command}", command = new.command.trim());
        if !cron {
            note += "\n\n";
            note += &match often {
                Often::Start => tr!("It also runs once right away if you have been signed in for more than a minute."),
                _ => tr!("It only runs while you are signed in. What it missed, it does at the next login."),
            };
        }
        let title = tr!("Make the job {name}", name = new.name.trim());
        own_step("timer-new", title, note, timers::add(new))
    }
}

fn own_step(id: &str, title: String, note: String, work: crew::step::Job) -> Next {
    Fix { record: "tool".into(), group: String::new(), ..Fix::own(id, title, note, work) }.into()
}

impl Tool for Clocks {
    type Act = Act;
    type Item = Timer;
    type Seen = (bool, bool);

    fn page(pages: &mut Pages) -> &mut Timers {
        &mut pages.timers
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Timers"),
            columns: vec![(tr!("What"), Wide::Rest(300.0)), (tr!("When"), Wide::Rest(190.0)), (tr!("Next time"), Wide::Fixed(150.0))],
            lead: tr!("What runs by itself at set times, started by systemd or cron."),
            find: tr!("Find in the list"),
            buttons: vec![
                Button::sometimes(Act::New, tr!("New job…")),
                Button::line(Act::Now, tr!("Run it now…")),
                Button::line(Act::On, tr!("Turn on…")),
                Button::line(Act::Off, tr!("Turn off…")),
                Button::line(Act::Remove, tr!("Remove…")),
            ],
        }
    }

    fn read(&self) -> Read<Clocks> {
        Box::new(|work, _| {
            let look = timers::read(&work.pc);
            if !look.systemd && !look.cron && look.timers.is_empty() {
                let what = tr!("Neither systemd nor cron runs on this PC, so nothing is started at set times.");
                return Ok(Found { missing: Some(Missing { what, how: String::new() }), ..Found::default() });
            }
            let can = if look.systemd || look.cron { vec![Act::New] } else { vec![] };
            Ok(Found { things: look.timers.iter().map(thing).collect(), note: look.note, can, seen: (look.systemd, look.cron), ..Found::default() })
        })
    }

    fn took(&mut self, seen: (bool, bool)) {
        (self.systemd, self.cron) = seen;
    }

    fn press(&mut self, act: Act, item: Option<&Timer>, _: &List<Clocks>, _: &mut Bridge) -> Next {
        let Some(t) = item else { return if act == Act::New { Next::Fill(self.form()) } else { Next::Nothing } };
        // logs and the history keep this one, and a line of cron can have a password in it
        let program = t.cron.then(|| security::program_of(&t.does)).filter(|name| !name.is_empty());
        let name = program.unwrap_or_else(|| {
            if t.cron {
                "cron".into()
            } else if t.about.is_empty() {
                t.unit.clone()
            } else {
                t.about.clone()
            }
        });
        let whole = |note: String| if t.cron { format!("{note}\n{}", t.does) } else { note };
        let mine = t.whose == Whose::Mine;
        match act {
            Act::New => Next::Fill(self.form()),
            Act::Now => {
                let title = tr!("Run {name} now", name);
                let note = tr!("It starts {what} once. The times it runs at stay as they are.", what = t.does);
                if mine {
                    let cmd = ["systemctl", "--user", "start", "--no-block", "--", &t.does].map(String::from).to_vec();
                    return by_commands("timer-now", title, note, vec![cmd]).into();
                }
                by_admin(format!("service start {}", t.does), title, note).into()
            }
            Act::On | Act::Off => {
                let on = act == Act::On;
                let title = if on { tr!("Turn on {name}", name) } else { tr!("Turn off {name}", name) };
                let note = if on && !t.never.is_empty() {
                    t.never.clone()
                } else if on && t.cron {
                    tr!("From then on it runs by itself: {when}.", when = t.when)
                } else if on {
                    tr!("From then on it runs by itself: {when}.", when = t.when)
                        + " "
                        + &tr!("If it has missed a time while it was off, it can make up for that right away.")
                } else {
                    tr!("What it does then no longer happens by itself. You can turn it on again here.")
                };
                if mine {
                    own_step("timer-switch", title, whole(note), timers::switch(t, on))
                } else {
                    let what = if on { "enable" } else { "disable" };
                    by_admin(format!("service {what} {}", t.unit), title, if on { note.into() } else { Part::Warn(note) }).into()
                }
            }
            Act::Remove => {
                let note = tr!("The job is gone then. What it runs, such as a script, stays:\n{command}", command = t.does);
                own_step("timer-remove", tr!("Remove the job {name}", name), note, timers::remove(t))
            }
        }
    }

    fn filled(&mut self, _: Act, _: Option<&Timer>, form: &Form) -> Next {
        self.make(form)
    }
}
