// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Known holes, a view of the page Protection: which installed packages have security holes that the distribution knows about, and for which of them an
//! update is ready.

use crew::holes::{self, Known, Severity, Weak};
use crew::pc::Pc;
use crew::system::Pm;
use crew::{preview, tr, trn};

use super::Pages;
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Found, List, ListPage, Missing, Next, Read, Shade, Thing, Tool, Wide, install_hint};

pub type Holes = ListPage<Weaknesses>;

/// So many packages are named in a line. The rest stands below the list.
const NAMED: usize = 2;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Website,
    Update,
}

#[derive(Default)]
pub struct Weaknesses;

fn short(all: &[String]) -> String {
    let names = all.iter().take(NAMED).cloned().collect::<Vec<_>>().join(", ");
    if all.len() > NAMED { tr!("{names} and {n} more", names, n = all.len() - NAMED) } else { names }
}

fn line(n: usize, one: &Weak) -> Thing<Weaknesses> {
    let shade = match one.severity {
        _ if !one.fixed => Shade::Plain,
        Some(Severity::Critical | Severity::High) => Shade::Fail,
        _ => Shade::Warn,
    };
    let mut more = vec![one.text.clone()];
    if one.packages.len() > NAMED {
        more.push(tr!("Packages: {names}", names = one.packages.join(", ")));
    }
    if one.holes.len() > NAMED {
        more.push(tr!("Holes: {names}", names = one.holes.join(", ")));
    }
    more.retain(|line| !line.is_empty());
    let how_bad = one.severity.map(Severity::word).unwrap_or_default();
    let group = if one.fixed { tr!("An update is ready") } else { tr!("No update yet") };
    let can = if one.website.is_empty() { vec![] } else { vec![Act::Website] };
    let key = format!("{n} {} {}", one.packages.first().map_or("", String::as_str), one.holes.first().map_or("", String::as_str));
    Thing::new(key, [short(&one.packages), short(&one.holes), how_bad]).group(group).shade(shade).more(more.join("\n")).can(one.website.clone(), can)
}

fn note(pc: &Pc, known: &Known) -> String {
    let (ready, open) = (known.fixed(), known.all.len() - known.fixed());
    let mut note = vec![if ready == 0 {
        tr!("No update that closes a known hole waits here.")
    } else {
        trn!("{n} entry is closed by an update that is ready.", "{n} entries are closed by updates that are ready.", ready)
    }];
    if open > 0 {
        note.push(trn!(
            "{n} has no update yet. That is normal: most of them are minor, or hard to use.",
            "{n} have no update yet. That is normal: most of them are minor, or hard to use.",
            open
        ));
    }
    if !known.whole {
        note.push(tr!("Holes without an update aren't in this list."));
    }
    note.extend(known.at.map(|at| tr!("The list is the one that the system fetched {when}.", when = preview::when(pc, at))));
    note.extend(known.gaps.clone());
    note.push(tr!("Source: {source}", source = known.source));
    note.join(" ")
}

impl Tool for Weaknesses {
    type Act = Act;
    type Item = String;
    type Seen = ();

    fn page(pages: &mut Pages) -> &mut Holes {
        &mut pages.holes
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Known security holes"),
            columns: vec![(tr!("Packages"), Wide::Rest(210.0)), (tr!("Holes"), Wide::Rest(230.0)), (tr!("How bad"), Wide::Rest(90.0))],
            lead: tr!(
                "Your distribution keeps a list of security holes. This compares it with the packages on this PC. It only looks. Some distributions keep that list online, others fetch it together with the updates."
            ),
            find: tr!("Package or number"),
            buttons: vec![Button::sometimes(Act::Update, tr!("Go to the updates")), Button::line(Act::Website, tr!("Open its website"))],
        }
    }

    fn read(&self) -> Read<Weaknesses> {
        Box::new(|work, _| {
            let how = holes::lacks(&work.pc, work.system.pm).map(|package| install_hint(work.system.pm, &[(Pm::None, package)]));
            let known = match holes::look(&work.pc, &work.system) {
                Err(what) if how.is_some() => return Ok(Found { missing: how.map(|how| Missing { what, how }), ..Found::default() }),
                known => known?,
            };
            let more = how.map(|command| tr!("With this, the list also has holes without an update: {command}", command));
            let can = if known.fixed() > 0 { vec![Act::Update] } else { vec![] };
            let things = known.all.iter().enumerate().map(|(n, one)| line(n, one)).collect();
            let note = [Some(note(&work.pc, &known)), more].into_iter().flatten().collect::<Vec<_>>().join("\n");
            Ok(Found { things, note, can, whole: true, ..Found::default() })
        })
    }

    fn press(&mut self, act: Act, item: Option<&String>, _: &List<Weaknesses>, bridge: &mut Bridge) -> Next {
        match (act, item) {
            (Act::Update, _) => return Next::Do(Box::new(|app| app.go_to("CHECK-UP"))),
            (Act::Website, Some(website)) => bridge.open(website),
            _ => {}
        }
        Next::Nothing
    }
}
