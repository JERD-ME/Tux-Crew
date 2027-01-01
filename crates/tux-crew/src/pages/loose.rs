// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Loose ends: old installers, and links and menu entries that lead nowhere. They go into the Trash, never away for good.

use crew::cleanup::shown;
use crew::loose::{self, Loose, Use, What};
use crew::pc::Pc;
use crew::step::{self, Fix, job};
use crew::text::human;
use crew::{tr, trn};

use super::Pages;
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide};

pub type LooseEnds = ListPage<Ends>;

/// Installers from the last weeks may still be wanted.
const DAYS: i64 = 30;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Away,
    Installers,
    Broken,
}

#[derive(Default)]
pub struct Ends {
    now: i64,
}

fn age(days: i64) -> String {
    match days {
        ..=0 => tr!("today"),
        n => trn!("{n} day ago", "{n} days ago", n),
    }
}

fn thing(pc: &Pc, one: &Loose) -> Thing<Ends> {
    let place = shown(pc, &one.path);
    let key = format!("{:?} {place}", one.what);
    let days = (pc.now() as i64 - one.at) / 86400;
    if one.what == What::Installer {
        let name = one.path.file_name().map(|name| shown(pc, name.as_ref())).unwrap_or_default();
        let thing = Thing::new(key, [name, one.says.clone(), format!("{}, {}", human(one.size), age(days))]).group(tr!("Installers in Downloads"));
        let more = match &one.used {
            None => return thing.more(&place).can(one.clone(), [Act::Away]),
            Some(Use::Entry(name)) => tr!("{place}\nThe menu entry {name} starts this file, so it is in use.", place, name),
            Some(Use::Sandbox(name)) => tr!("{place}\nThe sandbox {name} starts this file, so it is in use.", place, name),
            Some(Use::Unknown(why)) => tr!("{place}\nIt isn't known whether a sandbox needs this file, so it stays: {why}", place, why),
        };
        return thing.shade(Shade::Dim).more(more);
    }
    let link = one.what == What::Link;
    let (name, group) =
        if link { (place.clone(), tr!("Links that lead nowhere")) } else { (one.name.clone(), tr!("Menu entries without their program")) };
    let state = if one.away { tr!("Maybe on a drive that isn't plugged in") } else { tr!("Not there any more") };
    let more = if link { tr!("It leads to {target}.", target = one.says) } else { tr!("{place}\nIt needs {target}.", place, target = one.says) };
    Thing::new(key, [name, one.says.clone(), state])
        .group(group)
        .shade(if one.away { Shade::Dim } else { Shade::Plain })
        .more(more)
        .can(one.clone(), [Act::Away])
}

fn is_old(one: &Loose, now: i64) -> bool {
    one.what == What::Installer && one.used.is_none() && one.at < now - DAYS * 86400
}

fn is_broken(one: &Loose) -> bool {
    one.what != What::Installer && !one.away
}

fn into_trash(pc: &Pc, title: String, all: Vec<Loose>) -> Next {
    let size: u64 = all.iter().map(|one| one.size).sum();
    let mut note = all.iter().map(|one| format!("  {}\n", shown(pc, &one.path))).collect::<String>();
    note += &tr!("You can put it back from the Trash with your file manager.");
    if size > 0 {
        note += &format!(" {}", tr!("The room of {size} is only free once the Trash is emptied.", size = human(size)));
    }
    let work = job(move |pc, emit| {
        let mut failed = 0;
        for one in &all {
            let said = loose::away(pc, one);
            failed += usize::from(said.is_err());
            emit.line(&format!("{}: {}", shown(pc, &one.path), said.map_or_else(|why| why, |()| tr!("in the Trash now"))));
        }
        step::of_many(failed, all.len())
    });
    Fix { record: "tool".into(), group: String::new(), partly: step::in_part(), ..Fix::own("loose-ends", title, note, work) }.into()
}

impl Tool for Ends {
    type Act = Act;
    type Item = Loose;
    type Seen = i64;

    fn page(pages: &mut Pages) -> &mut LooseEnds {
        &mut pages.loose
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Loose ends"),
            columns: vec![(tr!("Name"), Wide::Rest(280.0)), (tr!("What"), Wide::Rest(210.0)), (tr!("State"), Wide::Rest(180.0))],
            lead: tr!(
                "Installers that were used once, and shortcuts whose program or file is gone. Nothing here is deleted: it goes into the Trash."
            ),
            find: tr!("Find in the list"),
            buttons: vec![
                Button::line(Act::Away, tr!("Into the Trash…")),
                Button::sometimes(Act::Installers, tr!("Installers older than {n} days…", n = DAYS)),
                Button::sometimes(Act::Broken, tr!("All broken shortcuts…")),
            ],
        }
    }

    fn read(&self) -> Read<Ends> {
        Box::new(|work, _| {
            let pc = &work.pc;
            let mut all = loose::installers(pc);
            all.extend(loose::entries(pc));
            let (links, whole) = loose::links(pc, &|| work.stopped());
            all.extend(links);
            let now = pc.now() as i64;
            let mut can = vec![];
            if all.iter().any(|one| is_old(one, now)) {
                can.push(Act::Installers);
            }
            if all.iter().any(is_broken) {
                can.push(Act::Broken);
            }
            let note = match () {
                () if !whole => tr!("There are too many files to look at all of them, so there can be more links that lead nowhere."),
                () if all.is_empty() => tr!("There is nothing left lying around."),
                () => String::new(),
            };
            Ok(Found { things: all.iter().map(|one| thing(pc, one)).collect(), note, can, seen: now, ..Found::default() })
        })
    }

    fn took(&mut self, now: i64) {
        self.now = now;
    }

    fn press(&mut self, act: Act, item: Option<&Loose>, list: &List<Ends>, bridge: &mut Bridge) -> Next {
        // what the line for finding something hides stays where it is
        let all = |test: &dyn Fn(&Loose) -> bool| list.shown().filter(|one| test(one)).cloned().collect::<Vec<_>>();
        let nothing = || Next::Say(tr!("None of them is in the list right now."));
        match (act, item) {
            (Act::Away, Some(one)) => {
                into_trash(&bridge.pc, tr!("Move {name} into the Trash", name = shown(&bridge.pc, &one.path)), vec![one.clone()])
            }
            (Act::Away, None) => Next::Nothing,
            (Act::Installers, _) => match all(&|one| is_old(one, self.now)) {
                all if all.is_empty() => nothing(),
                all => into_trash(&bridge.pc, trn!("Move {n} installer into the Trash", "Move {n} installers into the Trash", all.len()), all),
            },
            (Act::Broken, _) => match all(&is_broken) {
                all if all.is_empty() => nothing(),
                all => into_trash(
                    &bridge.pc,
                    trn!("Move {n} broken shortcut into the Trash", "Move {n} broken shortcuts into the Trash", all.len()),
                    all,
                ),
            },
        }
    }
}
