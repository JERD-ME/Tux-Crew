// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Firmware security, a view of the page Protection: which protections of the hardware and its firmware are on, as fwupd sees them. View only: nearly
//! all of them are settings of the PC itself.

use crew::hsi::{self, Point, meaning};
use crew::text::capital;
use crew::{tr, trn};

use super::Pages;
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide};

pub type Firmware = ListPage<Points>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Website,
}

#[derive(Default)]
pub struct Points;

/// "not-enabled" as "Not enabled". These are fwupd's own words.
fn words(result: &str) -> String {
    capital(&result.replace('-', " "))
}

fn line(one: &Point) -> Thing<Points> {
    let (group, shade) = match one.good {
        Some(false) => (tr!("Not protected"), Shade::Warn),
        None => (tr!("The PC doesn't say"), Shade::Dim),
        Some(true) => (tr!("Protected"), Shade::Plain),
    };
    let level = one.level.map_or_else(|| tr!("Running system"), |level| tr!("Level {n}", n = level));
    let mut more = vec![one.text.clone()];
    if one.good == Some(false) && !one.wanted.is_empty() {
        more.push(tr!("It is: {now}. It should be: {wanted}.", now = words(&one.is), wanted = words(&one.wanted)));
    }
    if one.good == Some(false) && one.in_setup {
        more.push(tr!("The setup of the PC, which you reach with a key at its start, has a setting for it."));
    }
    more.retain(|line| !line.is_empty());
    let can = if one.website.is_empty() { vec![] } else { vec![Act::Website] };
    let thing = Thing::new(&one.id, [one.name.clone(), words(&one.is), level]).group(group).shade(shade);
    thing.more(more.join("\n")).can(one.website.clone(), can)
}

impl Tool for Points {
    type Act = Act;
    /// The address of the page that explains it.
    type Item = String;
    type Seen = ();

    fn page(pages: &mut Pages) -> &mut Firmware {
        &mut pages.firmware
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Firmware security"),
            columns: vec![(tr!("Protection"), Wide::Rest(280.0)), (tr!("State"), Wide::Rest(150.0)), (tr!("Counts for"), Wide::Rest(120.0))],
            lead: tr!(
                "fwupd checks how well the firmware of this PC is protected against changes. This only looks. Updates of the firmware are on the page Check-up."
            ),
            find: String::new(),
            buttons: vec![Button::line(Act::Website, tr!("Open its website"))],
        }
    }

    fn read(&self) -> Read<Points> {
        Box::new(|work, _| {
            let report = hsi::look(&work.pc)?;
            let mut note = vec![meaning(report.level)];
            if report.weakened {
                note.push(tr!("Something about the running system makes that weaker."));
            }
            match (report.bad().count(), report.unknown()) {
                (0, 0) => note.push(tr!("Nothing is open.")),
                (0, _) => {}
                (n, _) => note.push(trn!("{n} protection is missing.", "{n} protections are missing.", n)),
            }
            if report.unknown() > 0 {
                note.push(trn!(
                    "For {n} protection, this PC doesn't say how it stands.",
                    "For {n} protections, this PC doesn't say how it stands.",
                    report.unknown()
                ));
            }
            Ok(Found { things: report.points.iter().map(line).collect(), note: note.join(" "), whole: true, ..Found::default() })
        })
    }

    fn press(&mut self, _: Act, item: Option<&String>, _: &List<Points>, bridge: &mut Bridge) -> Next {
        item.iter().for_each(|website| bridge.open(website));
        Next::Nothing
    }
}
