// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Clipboard: what clipboard managers remember, and clearing it. It is only shown when somebody asks for it.

use crew::clipboard::{self, Board, Entry, Manager};
use crew::step::Fix;
use crew::text::capital;
use crew::{tr, trn};

use super::Pages;
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide};

pub type Clipboard = ListPage<Copied>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Show,
    Hide,
    Clear,
    Delete,
}

#[derive(Default)]
pub struct Copied {
    shown: bool,
    /// Which managers have something, and how much. For the question.
    full: Vec<(Manager, usize)>,
}

fn lines(board: &Board, open: bool) -> Vec<Thing<Copied>> {
    let name = board.manager.name();
    let line = |state: String| Thing::new(name, [name.to_string(), capital(&state)]);
    let Some(entries) = &board.entries else {
        return vec![if board.manager.open() {
            line(tr!("isn't running")).shade(Shade::Dim)
        } else {
            line(tr!("can only be cleared in its own menu")).more(tr!("Open it from the panel of your desktop, and clear its history there."))
        }];
    };
    if !open || entries.is_empty() {
        let shade = if entries.is_empty() { Shade::Dim } else { Shade::Plain };
        return vec![line(trn!("{n} entry", "{n} entries", entries.len())).shade(shade)];
    }
    let one = |entry: &Entry| {
        let text = if entry.text.is_empty() { tr!("a picture or something else without text") } else { entry.text.clone() };
        let can = if board.manager.single() { vec![Act::Delete] } else { vec![] };
        // its number stays the same when others go, but the text must not get into the key
        Thing::new(format!("{name} {}", entry.id), [text, String::new()]).group(name).can((board.manager, entry.clone()), can)
    };
    entries.iter().map(one).collect()
}

impl Tool for Copied {
    type Act = Act;
    type Item = (Manager, Entry);
    type Seen = Vec<(Manager, usize)>;

    fn page(pages: &mut Pages) -> &mut Clipboard {
        &mut pages.clipboard
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Clipboard history"),
            columns: vec![(tr!("What was copied"), Wide::Rest(400.0)), (tr!("State"), Wide::Rest(200.0))],
            lead: tr!("Clipboard managers remember what you copied, also passwords. Nothing of it gets into the live output, a log or the history."),
            find: String::new(),
            buttons: vec![
                Button::sometimes(Act::Show, tr!("Show what is in it")),
                Button::sometimes(Act::Hide, tr!("Hide it again")),
                Button::sometimes(Act::Clear, tr!("Delete the whole history…")),
                Button::line(Act::Delete, tr!("Delete this entry…")),
            ],
        }
    }

    fn read(&self) -> Read<Copied> {
        let open = self.shown;
        Box::new(move |work, _| {
            let boards = clipboard::read(&work.pc);
            let any = boards.iter().any(|b| b.entries.as_ref().is_some_and(|all| !all.is_empty()));
            let can = match (any, open) {
                (false, _) => vec![],
                (true, true) => vec![Act::Hide, Act::Clear],
                (true, false) => vec![Act::Show, Act::Clear],
            };
            let note = if boards.is_empty() { tr!("There is no clipboard manager any more.") } else { String::new() };
            let full = boards.iter().filter_map(|board| Some((board.manager, board.entries.as_ref()?.len()))).filter(|(_, n)| *n > 0).collect();
            Ok(Found { seen: full, things: boards.iter().flat_map(|board| lines(board, open)).collect(), note, can, ..Found::default() })
        })
    }

    /// Nobody else should see it when the page is opened again.
    fn left(&mut self) -> bool {
        std::mem::take(&mut self.shown)
    }

    fn took(&mut self, full: Vec<(Manager, usize)>) {
        self.full = full;
    }

    fn press(&mut self, act: Act, item: Option<&(Manager, Entry)>, _: &List<Copied>, _: &mut Bridge) -> Next {
        let step = |title, what: &[(Manager, usize)], work| {
            let what = what.iter().map(|(manager, n)| format!("  {}: {}", manager.name(), trn!("{n} entry", "{n} entries", *n)));
            let note = what.chain([tr!("This can't be undone.")]).collect::<Vec<_>>().join("\n");
            Fix { record: "tool".into(), group: String::new(), grave: true, ..Fix::own("clipboard", title, note, work) }.into()
        };
        match (act, item) {
            (Act::Show | Act::Hide, _) => {
                self.shown = act == Act::Show;
                Next::Again
            }
            (Act::Clear, _) => {
                let full = self.full.iter().map(|(manager, _)| *manager).collect();
                step(tr!("Clear the clipboard history"), &self.full, clipboard::clear(full))
            }
            (Act::Delete, Some((manager, entry))) => {
                step(tr!("Delete one entry of the clipboard history"), &[], clipboard::delete(*manager, entry.clone()))
            }
            _ => Next::Nothing,
        }
    }
}
