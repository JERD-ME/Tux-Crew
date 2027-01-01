// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Changed files, a view of the page Protection: AIDE remembers the files of the system, and says later which ones are different.

use crew::aide::{self, ACCEPT, CHECK, Entry, LOOK, Last, Look, REMEMBER, Settings, What, Why};
use crew::pc::Stopper;
use crew::step::{Closing, Fix, ended};
use crew::text::date;
use crew::{tr, trn};

use super::Pages;
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide, by_admin, closed};

pub type ChangedFiles = ListPage<Differences>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Remember,
    Check,
    Accept,
    Show,
}

#[derive(Default)]
pub struct Differences {
    look: Look,
}

fn when(at: f64) -> String {
    date(at, "%Y-%m-%d %H:%M")
}

fn line(entry: &Entry) -> Thing<Differences> {
    let (what, shade) = match entry.what {
        What::Changed => (tr!("Different"), Shade::Warn),
        What::New => (tr!("New"), Shade::Warn),
        What::Gone => (tr!("Gone"), Shade::Warn),
    };
    let (group, shade, with) = match &entry.why {
        Why::Update(package) => (tr!("Its package had an update"), Shade::Plain, package.clone()),
        Why::Nothing => (tr!("No update explains it"), shade, String::new()),
        Why::Unclear => (tr!("Not clear whether an update did it"), shade, String::new()),
    };
    let can = if entry.what == What::Gone { vec![] } else { vec![Act::Show] };
    Thing::new(&entry.path, [entry.path.clone(), what, with]).group(group).shade(shade).more(entry.details.join("\n")).can(entry.clone(), can)
}

fn note(look: &Look) -> String {
    match look.settings {
        Settings::Missing => return tr!("AIDE has no settings on this PC, so it doesn't know which files to look after."),
        Settings::Elsewhere => return tr!("The settings of AIDE keep what it knows in a place that this app can't use."),
        Settings::Fine => {}
    }
    let Some(known) = look.known else {
        return tr!(
            "AIDE knows nothing yet. Let it remember the files at a moment when you trust this PC, best right after installing it: what is wrong by then counts as right."
        );
    };
    let known = tr!("AIDE remembers the files of {when}.", when = when(known));
    let Some(last) = &look.last else { return format!("{known} {}", tr!("They weren't compared since then.")) };
    let found = found(look, last);
    let cut = if last.cut { tr!("The list is cut: there was more than anybody wants to read.") } else { String::new() };
    format!("{known} {} {found} {cut}", tr!("Last check: {when}.", when = when(last.at))).trim().into()
}

/// What the check came to.
fn found(look: &Look, last: &Last) -> String {
    let (wrong, unclear) = (look.unexplained(), look.unclear());
    let mut all = vec![];
    match last.entries.len() {
        _ if last.unread => all.push(tr!("It found differences, but its report can't be read here. The live output of the check has them.")),
        0 => all.push(tr!("Nothing is different.")),
        _ if wrong + unclear == 0 => all.push(tr!("All that is different belongs to packages that had an update.")),
        _ => {}
    }
    if wrong > 0 {
        all.push(trn!("{n} file is different without an update.", "{n} files are different without an update.", wrong));
    }
    if unclear > 0 {
        all.push(trn!("For {n} file, nobody can say whether an update did it.", "For {n} files, nobody can say whether an update did it.", unclear));
    }
    all.join(" ")
}

/// Reads every file of the system and changes nothing, so it isn't asked about.
pub fn check() -> Fix {
    let tells = |code: i32| match code {
        ended::FOUND => Some(tr!("Done, found files to look at")),
        _ => None,
    };
    Fix {
        free: true,
        closing: Closing::Stops,
        stop: Some(Stopper::default()),
        record: String::new(), // the names of the files are for nobody but the user
        tells: Some(std::sync::Arc::new(move |_, code| crew::step::Ended {
            code: if code == ended::FOUND { ended::DONE } else { code },
            words: tells(code),
        })),
        ..by_admin(CHECK, tr!("Compare the files"), "")
    }
}

impl Tool for Differences {
    type Act = Act;
    type Item = Entry;
    type Seen = Look;

    fn page(pages: &mut Pages) -> &mut ChangedFiles {
        &mut pages.changed
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Changed files"),
            columns: vec![(tr!("File"), Wide::Rest(330.0)), (tr!("What"), Wide::Rest(100.0)), (tr!("Package"), Wide::Rest(140.0))],
            lead: tr!(
                "AIDE remembers what the programs and settings of your system look like. A file that is different later, without an update, can be a sign that somebody was there."
            ),
            find: tr!("Words in a path"),
            buttons: vec![
                Button::sometimes(Act::Check, tr!("Compare the files")),
                Button::sometimes(Act::Remember, tr!("Remember the files…")),
                Button::sometimes(Act::Accept, tr!("All of it is right…")),
                Button::line(Act::Show, tr!("Open folder")),
            ],
        }
    }

    fn unlock(&self) -> Option<String> {
        Some(LOOK.into())
    }

    fn wants_rest(&self) -> bool {
        true
    }

    fn read(&self) -> Read<Differences> {
        Box::new(|work, said| {
            let Some(said) = said else { return Ok(Found { note: closed(), ..Found::default() }) };
            let mut look = aide::read(said);
            aide::explain(&work.pc, work.system.pm, &mut look);
            let mut can = vec![];
            if look.settings == Settings::Fine {
                can.extend(look.known.is_some().then_some(Act::Check));
                can.push(Act::Remember);
                can.extend(look.last.as_ref().is_some_and(|last| last.fits && !last.unread && !last.entries.is_empty()).then_some(Act::Accept));
            }
            // what nobody expects comes first
            let entries = look.last.iter().flat_map(|last| &last.entries);
            let mut entries: Vec<&Entry> = entries.collect();
            let order = |why: &Why| match why {
                Why::Nothing => 0,
                Why::Unclear => 1,
                Why::Update(_) => 2,
            };
            entries.sort_by_key(|entry| (order(&entry.why), entry.what));
            Ok(Found { things: entries.into_iter().map(line).collect(), note: note(&look), can, whole: true, seen: look, missing: None })
        })
    }

    fn took(&mut self, look: Look) {
        self.look = look;
    }

    fn press(&mut self, act: Act, item: Option<&Entry>, _: &List<Differences>, bridge: &mut Bridge) -> Next {
        match (act, item) {
            (Act::Check, _) => check().into(),
            (Act::Remember, _) => {
                let again = self.look.known.map_or(String::new(), |at| tr!("What it knows from {when} is replaced.", when = when(at)) + " ");
                let note = again + &tr!("From now on, the files as they are now count as right. That takes several minutes.");
                let stop = Some(Stopper::default());
                Fix { closing: Closing::Stops, stop, record: String::new(), ..by_admin(REMEMBER, tr!("Remember the files"), note) }.into()
            }
            (Act::Accept, _) => {
                let Some(last) = &self.look.last else { return Next::Nothing };
                let count = found(&self.look, last);
                let note = tr!("The files as the check of {when} saw them count as right from now on.", when = when(last.at));
                let more = if last.cut { tr!("There is more than this list shows, and all of that is accepted, too.") } else { String::new() };
                let note = [note, count, more].into_iter().filter(|line| !line.is_empty()).collect::<Vec<_>>().join(" ");
                by_admin(format!("{ACCEPT} {}", last.number), tr!("Accept the changes"), note).into()
            }
            (Act::Show, Some(entry)) => {
                bridge.open(std::path::Path::new(&entry.path).parent().unwrap_or(std::path::Path::new("/")));
                Next::Nothing
            }
            _ => Next::Nothing,
        }
    }
}
