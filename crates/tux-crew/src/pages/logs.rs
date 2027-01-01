// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Logs: what the system and its programs have written down.

use std::path::Path;

use crew::logs::{self, Entry, Source, Start};
use crew::text::{printable, reason};
use crew::{files, names, tr, trn};
use egui::Ui;

use super::Pages;
use crate::bridge::Bridge;
use crate::kit;
use crate::look::worn;
use crate::picker::Wanted;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide};

/// Letters of a message that stand in its line. All of it is below the list.
const FIRST: usize = 400;
const LEVELS: [u8; 3] = [logs::ERRORS, logs::WARNINGS, logs::EVERYTHING];

pub type Logs = ListPage<Messages>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Only,
    Save,
    Delete,
}

#[derive(Default)]
pub struct Messages {
    /// Which of `LEVELS`, of `Source::ALL` and of the starts is chosen.
    level: usize,
    source: usize,
    start: usize,
    starts: Vec<Start>,
    /// How much room the log takes.
    space: String,
    /// Only the messages of this program.
    only: Option<String>,
}

impl Messages {
    fn start(&self) -> i32 {
        self.starts.get(self.start).map_or(0, |start| start.number)
    }
    fn wanted(&self) -> (i32, u8, Source) {
        (self.start(), LEVELS[self.level.min(LEVELS.len() - 1)], Source::ALL[self.source.min(Source::ALL.len() - 1)])
    }
}

fn thing(e: &Entry) -> Thing<Messages> {
    let first: String = e.text.lines().next().unwrap_or("").chars().take(FIRST).collect();
    let times = if e.count > 1 { format!("({}×) ", e.count) } else { String::new() };
    let mut facts = format!("{}, {}", logs::level_name(e.level), if e.unit.is_empty() { &e.name } else { &e.unit });
    if !e.pid.is_empty() {
        facts += &format!(", PID {}", e.pid);
    }
    if e.count > 1 {
        facts += &format!(". {}", tr!("{n:,} times since {when}", n = e.count, when = logs::moment(e.since)));
    }
    Thing::new(format!("{}:{}", e.at, e.name), [logs::moment(e.at), e.name.clone(), times + &first])
        .shade(if e.level <= logs::ERRORS { Shade::Warn } else { Shade::Plain })
        .more(format!("{}\n{facts}", e.text))
        .can(e.clone(), [Act::Only])
}

fn save(bridge: &mut Bridge, text: String, path: &Path) {
    let (path, there) = (path.to_path_buf(), path.display().to_string());
    let write = move |_: &crate::bridge::Work| files::write_whole(&path, text).map_err(|e| reason(&e));
    bridge.saves(write, move |app, result| {
        app.pages.logs.say(match result.and_then(|r| r) {
            Ok(()) => tr!("Saved as {path}", path = there),
            Err(e) => tr!("It couldn't be saved: {e}", e),
        });
    });
}

impl Tool for Messages {
    type Act = Act;
    type Item = Entry;
    type Seen = (Vec<Start>, String);
    fn has_fields(&self) -> bool {
        true
    }

    fn page(pages: &mut Pages) -> &mut Logs {
        &mut pages.logs
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("System messages"),
            columns: vec![(tr!("When"), Wide::Fixed(180.0)), (tr!("From"), Wide::Fixed(170.0)), (tr!("Message"), Wide::Rest(300.0))],
            lead: String::new(),
            find: tr!("Find in the messages"),
            buttons: vec![
                Button::line(Act::Only, tr!("Only this program")),
                Button::always(Act::Save, tr!("Save as a file…")).tip(tr!("What the list shows now. It can hold names of files and networks.")),
                Button::always(Act::Delete, tr!("Delete logs…")).tip(tr!("Old messages, or all of them. You choose which, and confirm it first.")),
            ],
        }
    }

    fn unlock(&self) -> Option<String> {
        let (start, level, source) = self.wanted();
        Some(logs::action(start, level, source))
    }

    fn read(&self) -> Read<Messages> {
        let ((start, level, source), only) = (self.wanted(), self.only.clone());
        Box::new(move |work, secret| {
            let pc = &work.pc;
            let journal = pc.have("journalctl");
            let starts = if journal { logs::starts(pc) } else { vec![] };
            // the chosen one can be gone, such as after deleting
            let start = if starts.iter().any(|one| one.number == start) { start } else { 0 };
            let all = journal && logs::sees_all(pc);
            let mut found = match secret {
                Some(lines) => logs::from_admin(pc, lines, source),
                None if journal => logs::read(pc, start, level, source).ok_or_else(|| tr!("The log couldn't be read."))?,
                None => vec![],
            };
            let all_of_them = found.len();
            found.retain(|e| only.as_ref().is_none_or(|name| *name == e.name));
            let mut note = match found.len() {
                0 => tr!("No messages of that kind."),
                n if n >= logs::MOST => tr!("The newest {n:,} messages.", n),
                n => trn!("{n:,} message.", "{n:,} messages.", n),
            };
            if only.is_some() && all_of_them >= logs::MOST {
                note += &format!(" {}", tr!("Only the newest {n:,} messages of all programs were looked through.", n = all_of_them));
            }
            if secret.is_none() && !all {
                note += &format!(" {}", tr!("Your account can't see everything that the system wrote."));
            }
            let things = logs::folded(&found).iter().map(thing).collect();
            Ok(Found { things, note, whole: all, seen: if journal { (starts, logs::space(pc)) } else { Default::default() }, ..Found::default() })
        })
    }

    fn took(&mut self, (starts, space): (Vec<Start>, String)) {
        self.space = space;
        if !starts.is_empty() {
            let now = self.start();
            self.start = starts.iter().position(|start| start.number == now).unwrap_or(0);
            self.starts = starts;
        }
    }

    fn press(&mut self, act: Act, item: Option<&Entry>, list: &List<Messages>, bridge: &mut Bridge) -> Next {
        match (act, item) {
            (Act::Only, Some(entry)) => {
                self.only = Some(entry.name.clone());
                return Next::Again;
            }
            (Act::Only, None) => {}
            (Act::Delete, _) => {
                let parts = logs::parts().into_iter().map(|(words, name)| (words, name.to_string())).collect();
                let note = tr!("The system can only delete its log from the oldest message on. Single messages can't be deleted.");
                let fields = vec![Field::choice("part", tr!("What to delete"), parts), Field::tick("files", tr!("Also old text logs in /var/log"))];
                return Next::Fill(Form::new(tr!("Delete logs"), tr!("Delete…"), fields).note(note));
            }
            (Act::Save, _) => {
                let text = logs::as_text(&list.shown().cloned().collect::<Vec<_>>());
                let start = names::data(&bridge.pc).join("system-messages.txt");
                bridge.pick(&tr!("Save the messages"), Wanted::Save, &start, move |app, path| save(&mut app.bridge, text, &path));
            }
        }
        Next::Nothing
    }

    fn filled(&mut self, _: Act, _: Option<&Entry>, form: &Form) -> Next {
        logs::deleting(form.value("part"), form.ticked("files"), &self.space).into()
    }

    fn above(&mut self, ui: &mut Ui) -> bool {
        let mut new = false;
        ui.spacing_mut().item_spacing.x = worn(ui).px(8.0);
        let start = |start: &Start| match start.number {
            0 => tr!("Since the PC started"),
            _ => tr!("Start of {when}", when = logs::moment(start.at).get(..16).unwrap_or_default()),
        };
        kit::together(ui, "first", |ui| {
            kit::text(ui, tr!("Show:"));
            if !self.starts.is_empty() {
                let names: Vec<String> = self.starts.iter().map(start).collect();
                new |= kit::choice(ui, &tr!("From which start"), &mut self.start, &names);
            }
        });
        let levels = [tr!("Errors"), tr!("Errors and warnings"), tr!("All messages")];
        kit::together(ui, "level", |ui| new |= kit::choice(ui, &tr!("How serious"), &mut self.level, &levels));
        let sources = Source::ALL.map(Source::title);
        kit::together(ui, "source", |ui| new |= kit::choice(ui, &tr!("Whose messages"), &mut self.source, &sources));
        if let Some(name) = &self.only {
            let words = tr!("Only {name}: show all again", name = printable(name, 60));
            if kit::button(&words).show(ui).clicked() {
                (self.only, new) = (None, true);
            }
        }
        new
    }
}
