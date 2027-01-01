// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! System audit, a view of the page Protection: Lynis goes through the settings of the system and says what could be safer.

use crew::lynis::{self, Audit, DETAILS, Finding, LOOK, RUN, SKIP};
use crew::pc::Stopper;
use crew::step::{Closing, Fix};
use crew::tr;

use super::Pages;
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide, by_admin, closed};

pub type SystemAudit = ListPage<Hints>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Run,
    Details,
    Website,
    Skip,
    Take,
}

#[derive(Default)]
pub struct Hints;

fn hint(finding: &Finding, group: String, shade: Shade) -> Thing<Hints> {
    let Finding { test, text, details, solution } = finding;
    let more: Vec<String> = [(details, tr!("What it is about")), (solution, tr!("What Lynis advises"))]
        .into_iter()
        .filter(|(text, _)| !text.is_empty())
        .map(|(text, name)| format!("{name}: {text}"))
        .collect();
    // what Lynis says about itself has no test
    let can = if lynis::is_test(test) { vec![Act::Details, Act::Website, Act::Skip] } else { vec![] };
    // the same test can say several things
    Thing::new(format!("{group} {test} {text}"), [text.clone(), test.clone()]).group(group).shade(shade).more(more.join("\n")).can(test.clone(), can)
}

fn things(audit: &Audit) -> Vec<Thing<Hints>> {
    let mut all: Vec<_> = audit.warnings.iter().map(|one| hint(one, tr!("Warnings"), Shade::Warn)).collect();
    all.extend(audit.suggestions.iter().map(|one| hint(one, tr!("Suggestions"), Shade::Plain)));
    let skipped = |test: &String| {
        let thing = Thing::new(format!("skipped {test}"), [tr!("You left it out."), test.clone()]).group(tr!("Left out"));
        thing.shade(Shade::Dim).can(test.clone(), [Act::Take, Act::Website])
    };
    all.extend(audit.skipped.iter().map(skipped));
    all
}

fn note(audit: &Audit) -> String {
    let Some(score) = audit.score else {
        // Lynis empties its report when it begins
        return if audit.at.is_empty() {
            tr!("There was no audit yet. It takes about a minute, and only looks.")
        } else {
            tr!("The last audit was stopped before its end, so there are no points, and much is missing in this list.")
        };
    };
    tr!(
        "The audit of {when} gave {score} of 100 points in {tests} tests. A desktop PC never gets all of them: many hints are for servers.",
        when = audit.at.get(..16).unwrap_or(&audit.at),
        score,
        tests = audit.tests
    )
}

/// Only looks, so it isn't asked about. What it says is for nobody but the user, so it isn't written into a log.
pub fn audit() -> Fix {
    let stop = Some(Stopper::default());
    Fix { free: true, closing: Closing::Stops, stop, record: String::new(), ..by_admin(RUN, tr!("Audit the system"), "") }
}

impl Tool for Hints {
    type Act = Act;
    /// The name of a test.
    type Item = String;
    type Seen = ();

    fn page(pages: &mut Pages) -> &mut SystemAudit {
        &mut pages.sysaudit
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("System audit"),
            columns: vec![(tr!("What Lynis says"), Wide::Rest(420.0)), (tr!("Test"), Wide::Rest(110.0))],
            lead: tr!(
                "Lynis goes through the settings of your system and says what could be safer. It changes nothing. Not every hint fits your PC. It asks online whether there is a newer Lynis."
            ),
            find: tr!("Words in a hint"),
            buttons: vec![
                Button::always(Act::Run, tr!("Audit the system")),
                Button::line(Act::Details, tr!("What Lynis saw")),
                Button::line(Act::Website, tr!("Open its website")),
                Button::line(Act::Skip, tr!("Leave it out…")),
                Button::line(Act::Take, tr!("Take it in again…")),
            ],
        }
    }

    fn unlock(&self) -> Option<String> {
        Some(LOOK.into())
    }

    fn wants_rest(&self) -> bool {
        true
    }

    fn read(&self) -> Read<Hints> {
        Box::new(|_, said| {
            let Some(said) = said else { return Ok(Found { note: closed(), ..Found::default() }) };
            let audit = lynis::read(said);
            Ok(Found { things: things(&audit), note: note(&audit), whole: true, ..Found::default() })
        })
    }

    fn press(&mut self, act: Act, item: Option<&String>, _: &List<Hints>, bridge: &mut Bridge) -> Next {
        let Some(test) = item.filter(|_| act != Act::Run) else { return audit().into() };
        match act {
            Act::Details => {
                Fix { free: true, record: String::new(), ..by_admin(format!("{DETAILS} {test}"), tr!("What Lynis saw: {test}", test), "") }.into()
            }
            Act::Website => {
                bridge.open(lynis::website(test));
                Next::Nothing
            }
            Act::Skip => {
                let note = tr!("The next audit doesn't do this test, and counts no points for it. That changes nothing on your system.");
                by_admin(format!("{SKIP} {test} on"), tr!("Leave out {test}", test), note).into()
            }
            _ => by_admin(format!("{SKIP} {test} off"), tr!("Take in {test} again", test), tr!("The next audit does this test again.")).into(),
        }
    }
}
