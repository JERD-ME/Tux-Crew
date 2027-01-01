// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Software Sources: where programs and updates come from.

use crew::sources::{self, Source, Tool as Manager};
use crew::text::capital;
use crew::{tr, trn};

use super::Pages;
use crate::app::App;
use crate::bridge::Bridge;
use crate::output::Part;
use crate::tools::{Button, Face, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide, by_admin, by_commands};

pub type Sources = ListPage<Places>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Off,
    On,
    Remove,
}

#[derive(Default)]
pub struct Places;

/// The groups, in their order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Others,
    Own,
    Flatpak,
    Off,
}
impl Group {
    fn of(s: &Source) -> Group {
        match () {
            () if !s.on => Group::Off,
            () if s.tool == Manager::Flatpak => Group::Flatpak,
            () if s.ours => Group::Own,
            () => Group::Others,
        }
    }
    fn title(self) -> String {
        match self {
            Group::Others => tr!("Run by somebody else"),
            Group::Own => tr!("Run by the distribution"),
            Group::Flatpak => Manager::Flatpak.title().into(),
            Group::Off => tr!("Turned off"),
        }
    }
}

fn thing(n: usize, s: &Source) -> Thing<Places> {
    let mut facts = vec![];
    let mut more = vec![];
    if !s.checked {
        facts.push(tr!("packages aren't checked"));
        more.push(tr!("Packages from here are installed without a check of who made them. Somebody between you and the server could exchange them."));
    }
    if s.private {
        facts.push(tr!("anybody can offer packages like this"));
        more.push(tr!("One person fills this source, and the distribution doesn't look at what is in it."));
    }
    if !s.ours && !s.checked && s.address.starts_with("http:") {
        facts.push(tr!("not encrypted"));
    }
    if !s.file.is_empty() {
        more.push(s.file.clone());
    }
    match s.tool {
        Manager::Pacman => more.push(tr!("Pacman has no command to turn a source off. That is done in this file.")),
        Manager::Apt if s.remove.is_none() && !s.ours => {
            more.push(tr!("This source can only be turned off or removed by editing the file."));
        }
        Manager::Dnf | Manager::Zypper if !s.can_be_told() => more.push(tr!(
            "Its short name “{id}” can't be passed on without a doubt about which source is meant, so it can only be changed with {program} itself.",
            id = s.id,
            program = s.tool.word()
        )),
        Manager::Dnf | Manager::Zypper if s.remove.is_none() && (s.ours || s.switch.is_some()) => {
            more.push(tr!("Another program sets this source up and would bring it back, so it can't be removed here."));
        }
        Manager::Apt if s.switch.is_none() && !s.ours => {
            more.push(tr!("This file also has other sources in it, so it can't be turned off as a whole."));
        }
        Manager::Flatpak if s.used > 0 => more.push(trn!(
            "{n} app or part of apps was installed from here. Uninstall it first, then the source can be removed.",
            "{n} apps and parts of apps were installed from here. Uninstall them first, then the source can be removed.",
            s.used
        )),
        _ => {}
    }
    if facts.is_empty() {
        facts.push(tr!("signed packages"));
    }
    let shade = match () {
        () if !s.on => Shade::Dim,
        () if !s.checked => Shade::Fail,
        () if s.private => Shade::Warn,
        () => Shade::Plain,
    };
    let turn = (s.switch.is_some() || s.own_command().is_some()).then_some(if s.on { Act::Off } else { Act::On });
    let remove = (s.remove.is_some() || s.own_removal().is_some()).then_some(Act::Remove);
    Thing::new(format!("{} {} {n}", s.tool.word(), s.id), [s.name.clone(), capital(&facts.join(", ")), s.address.clone()])
        .group(Group::of(s).title())
        .shade(shade)
        .more(more.join("\n"))
        .can(s.clone(), turn.into_iter().chain(remove).collect::<Vec<_>>())
}

fn found((all, closed): (Vec<Source>, Vec<String>)) -> Found<Places> {
    let bad = all.iter().filter(|s| s.on && !s.checked).count();
    let note = match () {
        () if bad > 0 => trn!("{n} source sends packages that nobody checks.", "{n} sources send packages that nobody checks.", bad),
        () if !closed.is_empty() => String::new(),
        () if all.iter().any(|s| s.on) => tr!("All sources that are turned on have signed packages."),
        () => tr!("No sources found."),
    };
    let unread = (!closed.is_empty()).then(|| tr!("{names} couldn't be read, so sources can be missing in this list.", names = closed.join(", ")));
    let note = [note].into_iter().chain(unread).filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" ");
    let mut order: Vec<(usize, &Source)> = all.iter().enumerate().collect(); // its number stays the same when it is turned off
    order.sort_by_cached_key(|(_, s)| (Group::of(s), s.name.to_lowercase()));
    Found { things: order.into_iter().map(|(n, s)| thing(n, s)).collect(), note, ..Found::default() }
}

/// "" if it stands alone in its file.
fn together(s: &Source) -> String {
    if s.together > 1 { tr!("All {n} sources in the file {file} go with it.", n = s.together, file = s.file) } else { String::new() }
}

/// What is said before a source is removed.
fn removal(s: &Source) -> Part {
    let mut text: Vec<String> = Some(together(s)).filter(|text| !text.is_empty()).into_iter().collect();
    text.push(tr!("What you installed from there stays, but gets no more updates."));
    text.push(if s.tool == Manager::Flatpak {
        tr!("To get it back, you have to set it up again.")
    } else {
        tr!("There is no button to bring it back, but a copy of the old file is kept in /var/lib/tux-crew/removed-sources.")
    });
    if s.ours && s.on {
        text.insert(0, tr!("It belongs to your distribution. Without it, this PC may get no more updates, not even against security holes, and programs may no longer install."));
        return Part::Warn(text.join(" "));
    }
    Part::Text(text.join(" "))
}

impl Tool for Places {
    type Act = Act;
    type Item = Source;
    type Seen = ();

    fn page(pages: &mut Pages) -> &mut Sources {
        &mut pages.sources
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Third-party package sources"),
            columns: vec![(tr!("Source"), Wide::Rest(210.0)), (tr!("What"), Wide::Rest(320.0)), (tr!("Address"), Wide::Rest(200.0))],
            lead: tr!(
                "Where programs and updates come from. Whoever runs a source can put anything on this PC with the next update, so turn off or remove those you don't need."
            ),
            find: String::new(),
            buttons: vec![
                Button::line(Act::Off, tr!("Turn off…")),
                Button::line(Act::On, tr!("Turn on…")),
                Button::line(Act::Remove, tr!("Remove…")),
            ],
        }
    }

    fn read(&self) -> Read<Places> {
        Box::new(|work, _| Ok(found(sources::read_all(&work.pc, work.system.pm))))
    }

    fn after(app: &mut App) {
        app.pages.newapps.forget();
    }

    fn press(&mut self, act: Act, item: Option<&Source>, _: &List<Places>, _: &mut Bridge) -> Next {
        let Some(s) = item else { return Next::Nothing };
        let name = &s.name;
        let with = |note: String| [together(s), note].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" ");
        let (title, note) = match act {
            Act::Off => {
                let note = tr!("What you installed from there stays, but gets no more updates. You can turn it on again here.");
                (tr!("Turn off {name}", name), Part::Text(with(note)))
            }
            // all that stand in one file come together
            Act::On if s.checked && !s.loose => {
                let note = tr!("Its packages can be installed again, and come with the next updates.");
                (tr!("Turn on {name}", name), Part::Text(with(note)))
            }
            Act::On => {
                let note = tr!("Its packages aren't checked. Whoever controls that server, or the way to it, controls this PC.");
                (tr!("Turn on {name}", name), Part::Warn(with(note)))
            }
            Act::Remove => (tr!("Remove {name}", name), removal(s)),
        };
        let (own, told) = if act == Act::Remove { (s.own_removal(), &s.remove) } else { (s.own_command(), &s.switch) };
        match (own, told) {
            (Some(command), _) => {
                let mut fix = by_commands("flatpak-remote", title, note, vec![command]);
                fix.record = "tool".into();
                fix.into()
            }
            (None, Some(told)) => by_admin(told, title, note).into(),
            (None, None) => Next::Nothing,
        }
    }
}
