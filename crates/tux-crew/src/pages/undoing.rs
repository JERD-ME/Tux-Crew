// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Undoing an update, a view of the page Fix something: what each update changed, and earlier versions back where they can still be had. What can't
//! be is said before anything starts.

use crew::system::Pm;
use crew::undoing::{self, ARCHIVE, Change, EARLIER, Past};
use crew::{tr, trn};

use super::Pages;
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Listed, Next, Read, Shade, Thing, Tool, Wide, by_admin};

pub type Undoing = ListPage<Updates>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    All,
    One,
    Archive,
}

#[derive(Default)]
pub struct Updates;

fn versions(c: &Change) -> String {
    let old = if c.old.is_empty() { "?" } else { &c.old };
    format!("{}  {old}  ->  {}", c.name, c.new)
}

/// What stands below the list when it is chosen.
fn about(past: &Past) -> String {
    let (u, still) = (&past.update, past.still.len());
    let unknown = u.changed.iter().filter(|c| c.old.is_empty()).count();
    let mut about = vec![match still {
        _ if u.back => tr!("This put earlier versions back. The usual update brings the newer ones again."),
        0 if unknown == u.changed.len() => tr!("Its earlier versions aren't known, so there is nothing to put back."),
        0 => tr!("All of it was changed again since then, so there is nothing to put back."),
        n if n == u.changed.len() => tr!("All of it is still as this update left it."),
        n if n + unknown == u.changed.len() => trn!("{n} package can be put back.", "{n} packages can be put back.", n),
        n => trn!(
            "{n} package is still as this update left it. The others were changed again since then, and stay as they are.",
            "{n} packages are still as this update left them. The others were changed again since then, and stay as they are.",
            n
        ),
    }];
    if unknown > 0 && unknown < u.changed.len() && !u.back {
        about.push(trn!(
            "The earlier version of {n} package isn't known, so it stays.",
            "The earlier versions of {n} packages aren't known, so they stay.",
            unknown
        ));
    }
    about.extend(u.changed.iter().map(versions));
    if !u.added.is_empty() {
        about.push(tr!("Added, and they stay: {names}", names = u.added.join(", ")));
    }
    if !u.removed.is_empty() {
        about.push(tr!("Removed, and they stay away: {names}", names = u.removed.join(", ")));
    }
    about.join("\n")
}

fn line(past: &Past) -> Thing<Updates> {
    let (u, still) = (&past.update, past.still.len());
    let mut what = vec![trn!("{n} changed", "{n} changed", u.changed.len())];
    if !u.added.is_empty() {
        what.push(trn!("{n} added", "{n} added", u.added.len()));
    }
    if !u.removed.is_empty() {
        what.push(trn!("{n} removed", "{n} removed", u.removed.len()));
    }
    let names: Vec<&str> = u.changed.iter().map(|c| c.name.as_str()).collect();
    let can: &[Act] = match still {
        _ if u.back => &[],
        0 => &[],
        1 => &[Act::All],
        _ => &[Act::All, Act::One],
    };
    Thing::new(u.id.clone(), [u.at.clone(), what.join(", "), names.join(", ")])
        .shade(if still == 0 { Shade::Dim } else { Shade::Plain })
        .more(about(past))
        .can(past.clone(), can)
}

/// words: the update, and one package if it isn't all of them.
fn put_back(words: &str, title: String) -> Next {
    let note = |lines: Vec<String>| {
        let (remarks, packages): (Vec<String>, Vec<String>) = lines.into_iter().partition(|line| line.starts_with("# "));
        let mut note = vec![trn!("{n} package gets its earlier version back:", "{n} packages get their earlier versions back:", packages.len())];
        note.extend(packages.iter().map(|line| format!("  {line}")));
        note.extend(remarks.iter().map(|line| line[2..].to_string()));
        note.push(tr!(
            "Earlier versions can have security holes that the update closed. The next update installs the newer versions again. A restart may be needed for all of it to count."
        ));
        note.join("\n").into()
    };
    let wait = tr!("Finding out which earlier versions can still be had. This changes nothing, but it can take some minutes and can't be stopped.");
    Next::Listed(Box::new(Listed { fix: by_admin(format!("{EARLIER} {words}"), title, ""), wait, note: Box::new(note) }))
}

impl Tool for Updates {
    type Act = Act;
    type Item = Past;
    type Seen = ();

    fn page(pages: &mut Pages) -> &mut Undoing {
        &mut pages.undoing
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Updates"),
            columns: vec![(tr!("When"), Wide::Fixed(160.0)), (tr!("What"), Wide::Fixed(200.0)), (tr!("Packages"), Wide::Rest(150.0))],
            lead: tr!(
                "When something stopped working after an update, put the earlier versions back. Before anything starts, you see what can still be had and what would change. New kernels don't replace the older ones: choose one of those in the menu at the start of the PC."
            ),
            find: tr!("Find a package"),
            buttons: vec![
                Button::line(Act::All, tr!("Undo this update…")),
                Button::line(Act::One, tr!("Only one package…")),
                Button::sometimes(Act::Archive, tr!("Add Fedora's archive…"))
                    .tip(tr!("Fedora's usual servers keep only the last version of each update. Its archive has all of them.")),
            ],
        }
    }

    fn read(&self) -> Read<Updates> {
        Box::new(|work, _| {
            let pm = work.system.pm;
            let Some(all) = undoing::look(&work.pc, pm) else {
                return Err(tr!("The history of the package manager can't be read."));
            };
            let can = if undoing::wants_archive(&work.pc, pm) { vec![Act::Archive] } else { vec![] };
            let mut note = vec![match all.len() {
                0 => tr!("No updates are in the history of the package manager."),
                n => trn!("{n} update is in the history of the package manager.", "The last {n} updates.", n),
            }];
            if !can.is_empty() {
                note.push(tr!("Fedora's usual servers keep only the last version of each update. With its archive, more can be put back."));
            }
            if pm == Pm::Pacman {
                note.push(tr!("Only versions that are still in pacman's cache can be put back."));
            }
            Ok(Found { things: all.iter().map(line).collect(), note: note.join(" "), can, ..Found::default() })
        })
    }

    fn press(&mut self, act: Act, item: Option<&Past>, _: &List<Updates>, _: &mut Bridge) -> Next {
        match (act, item) {
            (Act::All, Some(past)) => put_back(&past.update.id, tr!("Undo the update of {when}", when = past.update.at)),
            (Act::One, Some(past)) => {
                let names = past.still.iter().map(|c| (tr!("{name}, back to {version}", name = c.name, version = c.old), c.key())).collect();
                let title = tr!("Put one package back");
                Next::Fill(Form::new(title, tr!("Look it up…"), vec![Field::choice("package", tr!("Package"), names)]))
            }
            (Act::Archive, _) => {
                let note = tr!(
                    "This installs the package \"fedora-repos-archive\" from Fedora. It adds a package source with all updates that Fedora ever had. It is only asked when you put an earlier version back."
                );
                by_admin(ARCHIVE, tr!("Add Fedora's archive"), note).into()
            }
            _ => Next::Nothing,
        }
    }

    fn filled(&mut self, _: Act, item: Option<&Past>, form: &Form) -> Next {
        let Some(change) = item.and_then(|past| Some((past, past.still.iter().find(|c| c.key() == form.value("package"))?))) else {
            return Next::Nothing;
        };
        let (past, change) = change;
        put_back(&format!("{} {}", past.update.id, change.key()), tr!("Put back {name} {version}", name = change.name, version = change.old))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_earlier_version_that_nobody_knows() {
        let change = |name: &str, old: &str| Change { name: name.into(), arch: "noarch".into(), old: old.into(), new: "2".into() };
        let about = |changed: Vec<Change>, still: usize| {
            let still = changed[..still].to_vec();
            let update = crew::undoing::Update { changed, ..Default::default() };
            super::about(&Past { update, still })
        };
        assert!(about(vec![change("a", "")], 0).starts_with("Its earlier versions aren't known, so there is nothing to put back.\n"));
        let both = about(vec![change("a", "1"), change("b", "")], 1);
        assert!(both.starts_with("1 package can be put back.\nThe earlier version of 1 package isn't known, so it stays.\na  1  ->  2"), "{both}");
        assert!(about(vec![change("a", "1")], 1).starts_with("All of it is still as this update left it.\na"));
    }
}
