// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What is mounted at each start of the PC, a view of the page Drives: the files fstab and crypttab.

use std::io::ErrorKind;

use crew::atstart::{self, CRYPTTAB, Row, Wish};
use crew::drives::{self, Block, Can};
use crew::fstab::{FILE, Line, shown};
use crew::pc::Pc;
use crew::{text, tr};

use super::Pages;
use crate::app::App;
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide};

pub type AtStart = ListPage<Table>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Add,
    Change,
    Off,
    On,
    Remove,
}

#[derive(Default)]
pub struct Table {
    /// The drives that could be added.
    drives: Vec<Block>,
    /// The one that was chosen for that, and a folder for it.
    adding: Option<Block>,
}

/// Asks how this drive should be mounted. It was chosen in the list of drives.
pub fn take(app: &mut App, b: Block) {
    app.go_to("AT EACH START");
    let pc = app.bridge.pc.clone();
    // a drive that sleeps, or is failing, can need long for its answer
    app.bridge.aside(
        move |_| (details(&pc, &b), b),
        |app, found| {
            let Ok((form, b)) = found else { return };
            let page = &mut app.pages.atstart;
            page.tool.adding = Some(b);
            page.fill(&app.bridge, Act::Add, form);
        },
    );
}

fn details(pc: &Pc, b: &Block) -> Form {
    let mut fields =
        vec![Field::text("place", tr!("Folder")).value(&atstart::place(pc, b)).long(), Field::tick("read-only", tr!("Only for reading"))];
    if atstart::has_owners(&b.holds) {
        let mine = if atstart::has_a_system(pc, b) { "" } else { "yes" };
        fields.push(Field::tick("mine", tr!("Let me write to it")).value(mine));
    }
    fields.push(Field::text("more", tr!("More options")).hint(tr!("such as noatime")));
    let note = tr!("The drive is mounted in this folder at each start of the PC. The PC also starts when the drive isn't there.");
    Form::new(tr!("Mount {name} at each start", name = drives::name(b)), tr!("Go on…"), fields).note(note)
}

fn line(row: &Row) -> Thing<Table> {
    let what = if row.drive.is_empty() { &row.what } else { &row.drive };
    let how = match () {
        () if !row.on => tr!("Turned off: {how}", how = row.how),
        () if row.gone => format!("{} ({})", row.how, tr!("not there right now")),
        () => row.how.clone(),
    };
    let group = match &row.line {
        Some(_) => tr!("Extra drives"),
        None if row.locked => tr!("Encrypted drives (crypttab)"),
        None => tr!("The system's own"),
    };
    let more = match (&row.line, row.gone) {
        (None, false) if row.locked => tr!("Lines of crypttab are only shown. The page Drives unlocks drives, and can change their passwords."),
        (Some(line), _) if row.by_hand => {
            shown(&line.text)
                + "\n"
                + &tr!(
                    "A folder above it doesn't belong to root alone, so the app can't mount it there. To change this line, edit {file} by hand.",
                    file = FILE
                )
        }
        (Some(line), true) => {
            tr!("This one isn't there, and the PC may wait for it at the next start. Turn the line off, or change it.") + "\n" + &shown(&line.text)
        }
        (Some(line), false) => shown(&line.text),
        (None, true) => tr!("This one isn't there, and the PC may wait for it at the next start."),
        (None, false) => tr!("The system needs this line, so it is only shown: with a mistake in it, the PC may not start any more."),
    };
    let shade = match () {
        () if row.gone => Shade::Warn,
        () if !row.on => Shade::Dim,
        () => Shade::Plain,
    };
    let thing =
        Thing::new(format!("{} {} {}", row.on, row.what, row.place), [what.clone(), row.place.clone(), how]).group(group).shade(shade).more(more);
    match &row.line {
        Some(line) if row.by_hand => thing.can(line.clone(), if row.on { vec![Act::Off, Act::Remove] } else { vec![Act::Remove] }),
        Some(line) if row.on => thing.can(line.clone(), [Act::Change, Act::Off, Act::Remove]),
        Some(line) => thing.can(line.clone(), [Act::On, Act::Remove]),
        None => thing,
    }
}

impl Tool for Table {
    type Act = Act;
    type Item = Line;
    type Seen = Vec<Block>;

    fn page(pages: &mut Pages) -> &mut AtStart {
        &mut pages.atstart
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("What is mounted at each start"),
            columns: vec![(tr!("Drive"), Wide::Rest(230.0)), (tr!("Folder"), Wide::Rest(190.0)), (tr!("How"), Wide::Rest(300.0))],
            lead: tr!(
                "Drives that are mounted by themselves when the PC starts, from the files fstab and crypttab. The lines of the system itself are only shown."
            ),
            find: String::new(),
            buttons: vec![
                Button::always(Act::Add, tr!("Add a drive…")),
                Button::line(Act::Change, tr!("Change…")),
                Button::line(Act::Off, tr!("Turn off…")),
                Button::line(Act::On, tr!("Turn on…")),
                Button::line(Act::Remove, tr!("Take out…")),
            ],
        }
    }

    fn took(&mut self, seen: Vec<Block>) {
        self.drives = seen;
    }

    fn read(&self) -> Read<Table> {
        Box::new(|work, _| {
            let pc = &work.pc;
            let blocks = drives::read(pc).unwrap_or_default();
            let mut rows = atstart::rows(pc, &blocks);
            rows.sort_by_key(|row| row.line.is_none()); // what can be changed comes first
            let missing = |file: &str| match std::fs::read(pc.path(file)) {
                Err(e) if e.kind() != ErrorKind::NotFound => {
                    Some(tr!("The file {file} can't be read, so its lines are missing here: {why}", file = file, why = text::reason(&e)))
                }
                _ => None,
            };
            // the second one belongs to root alone on many systems
            let missing: Vec<String> = [FILE, CRYPTTAB].into_iter().filter_map(missing).collect();
            let note = match () {
                () if !missing.is_empty() => missing.join(" "),
                () if rows.is_empty() => tr!("The file fstab has no lines."),
                () => String::new(),
            };
            let is_free = |b: &&Block| b.can_be_set_up().contains(&Can::AtStart) && b.is_free();
            let known = |b: &Block| rows.iter().any(|row| row.drive == drives::name(b));
            let mut free: Vec<Block> = blocks.iter().flat_map(Block::all).filter(is_free).filter(|b| !known(b)).cloned().collect();
            free.dedup_by(|a, b| a.path == b.path);
            Ok(Found { things: rows.iter().map(line).collect(), note, seen: free, ..Found::default() })
        })
    }

    fn press(&mut self, act: Act, item: Option<&Line>, _: &List<Table>, bridge: &mut Bridge) -> Next {
        match (act, item) {
            (Act::Add, _) => {
                self.adding = None;
                if self.drives.is_empty() {
                    return Next::Say(tr!("There is no other drive with files here. Plug it in first. Encrypted drives can't be added here."));
                }
                let names = self.drives.iter().map(|b| (format!("{}, {}", drives::name(b), drives::words(b)), b.path.clone())).collect();
                Next::Fill(Form::new(tr!("Mount a drive at each start"), tr!("Go on…"), vec![Field::choice("drive", tr!("Drive"), names)]))
            }
            (Act::Change, Some(line)) if shown(&line.options) != line.options => {
                Next::Say(tr!("There is a password in this line. Change it by hand, in the file {file}.", file = FILE))
            }
            (Act::Change, Some(line)) => {
                let fields = vec![
                    Field::text("place", tr!("Folder")).value(&line.place).long(),
                    Field::text("options", tr!("Options")).value(&atstart::options(line)).long(),
                ];
                let note = tr!("The options stand between commas, as in the file. With nofail, the PC also starts when the drive isn't there.");
                Next::Fill(Form::new(tr!("Change how {place} is mounted", place = line.place), tr!("Go on…"), fields).note(note))
            }
            (Act::Off, Some(line)) => atstart::off(&bridge.pc, line).into(),
            (Act::On, Some(line)) => atstart::on(&bridge.pc, line).into(),
            (Act::Remove, Some(line)) => atstart::remove(line).into(),
            _ => Next::Nothing,
        }
    }

    fn filled(&mut self, act: Act, item: Option<&Line>, form: &Form) -> Next {
        let place = form.value("place").to_string();
        if let (Act::Change, Some(line)) = (act, item) {
            let (line, options) = (line.clone(), form.value("options").to_string());
            return Next::Later(Box::new(move |pc| atstart::change(pc, &line, &place, &options)));
        }
        if let Some(b) = self.adding.clone() {
            let wish = Wish { place, read_only: form.ticked("read-only"), mine: form.ticked("mine"), more: form.value("more").into() };
            return Next::Later(Box::new(move |pc| atstart::add(pc, &b, &wish)));
        }
        let Some(b) = self.drives.iter().find(|b| b.path == form.value("drive")).cloned() else { return Next::Nothing };
        Next::Do(Box::new(move |app| take(app, b)))
    }

    fn after(app: &mut App) {
        super::drives::forget_others(app, "AT EACH START");
    }
}
