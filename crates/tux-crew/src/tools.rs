// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the pages for the system's own tools share: a list in groups, text about the chosen line, buttons for it, and fields for what needs
//! more than a yes.
//!
//! A page is a `Tool`. It says how its list is read and what its buttons do, and `ListPage` does the rest. Everything a button starts runs in
//! the live output, where it is asked for first if it changes something.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crew::pc::{Pc, Stopper};
use crew::secret::Secret;
use crew::step::{Fix, ended, job};
use crew::system::Pm;
use crew::tr;
use egui::{Id, Key, Rect, Ui, pos2};

use crate::app::App;
use crate::bridge::{Again, Bridge, How, Work};
use crate::kit::{self, Edge, button};
use crate::look::worn;
use crate::output::Part;
use crate::pages::{Page, Pages, around, head, nothing_fits, rescan};
use crate::picker::Wanted;
use crate::run::{self, Question};
use crate::search;
use crate::table::{Cell, Column, Line, Table};

/// After this time, a page reads its list again when it is opened.
pub const STALE: Duration = Duration::from_secs(30);
/// What is read faster than this needs no word about it.
const SHORT: Duration = Duration::from_millis(300);
/// Lines of the text below the list.
const TALLEST: f32 = 8.0;

// ---------- what a page says ----------

/// One of these pages.
pub trait Tool: Default + 'static {
    /// Its buttons.
    type Act: Copy + PartialEq + Send + 'static;
    /// What a line is about.
    type Item: Clone + Send + 'static;
    /// What else was read.
    type Seen: Default + Send + 'static;
    /// For what changes by itself: the time between two readings while somebody looks.
    const EVERY: Option<Duration> = None;

    /// Where the page is. What was done in the background comes back there.
    fn page(pages: &mut Pages) -> &mut ListPage<Self>;
    fn face(&self) -> Face<Self::Act>;
    /// What reads the list in the background. It gets what the admin helper said to `unlock`, if that was asked.
    fn read(&self) -> Read<Self>;
    /// The action of the admin helper that reads the rest.
    fn unlock(&self) -> Option<String> {
        None
    }
    fn took(&mut self, _seen: Self::Seen) {}
    /// The list changes by itself right now, so it is read again after this time while somebody looks.
    fn soon(&self) -> Option<Duration> {
        None
    }
    /// What "Rescan" does, where it is more than reading the list again.
    fn again(&self) -> Option<Self::Act> {
        None
    }
    /// Where its program can be had, for a button while it isn't there.
    fn website(&self) -> Option<&'static str> {
        None
    }
    /// What the last step did can only be seen with the rest, so the admin helper is asked for that, too.
    fn wants_rest(&self) -> bool {
        false
    }
    /// A button was pressed. item: what the chosen line is about, for a button that belongs to one.
    fn press(&mut self, act: Self::Act, item: Option<&Self::Item>, list: &List<Self>, bridge: &mut Bridge) -> Next;
    /// The fields that this button asked for are filled in.
    fn filled(&mut self, _act: Self::Act, _item: Option<&Self::Item>, _form: &Form) -> Next {
        Next::Nothing
    }
    /// A step has run. For other pages whose lists aren't right any more.
    fn after(_app: &mut App) {}
    /// Another page comes into view. True: the list doesn't show the same any more.
    fn left(&mut self) -> bool {
        false
    }
    /// `above` draws something.
    fn has_fields(&self) -> bool {
        false
    }
    /// Fields of its own above the list. True: other things are wanted from now on.
    fn above(&mut self, _ui: &mut Ui) -> bool {
        false
    }
}

pub type Read<T> = Box<dyn FnOnce(&Work, Option<&[String]>) -> Result<Found<T>, String> + Send>;

/// What of a page stays the same.
pub struct Face<A> {
    /// What is listed, for people who can't see it.
    pub name: String,
    pub columns: Vec<(String, Wide)>,
    /// What stands above the list.
    pub lead: String,
    /// The hint of the line that shortens the list. Empty: there is none.
    pub find: String,
    pub buttons: Vec<Button<A>>,
}

/// The width of a column, in points of the usual text size.
#[derive(Clone, Copy)]
pub enum Wide {
    Fixed(f32),
    /// At least this, and a share of what is left over.
    Rest(f32),
}

#[derive(Clone, Copy, PartialEq)]
enum When {
    /// It is about the chosen line.
    Line,
    Always,
    Sometimes,
}

pub struct Button<A> {
    act: A,
    title: String,
    when: When,
    tip: String,
    /// It works without the tool, too.
    alone: bool,
}
impl<A> Button<A> {
    /// One that is about the chosen line.
    pub fn line(act: A, title: String) -> Button<A> {
        Button { act, title, when: When::Line, tip: String::new(), alone: false }
    }
    pub fn always(act: A, title: String) -> Button<A> {
        Button { when: When::Always, ..Button::line(act, title) }
    }
    /// One that is only there while `Found::can` has it.
    pub fn sometimes(act: A, title: String) -> Button<A> {
        Button { when: When::Sometimes, ..Button::line(act, title) }
    }
    pub fn tip(mut self, tip: String) -> Button<A> {
        self.tip = tip;
        self
    }
    /// It is also there when the tool that the page is for isn't.
    pub fn alone(mut self) -> Button<A> {
        self.alone = true;
        self
    }
}

/// What a button leads to.
pub enum Next {
    Nothing,
    /// Nothing happens, and this is why.
    Say(String),
    /// Only lines with these words stay in the list.
    Find(String),
    /// The list is read again.
    Again,
    /// This step. It is asked about first, unless it is free.
    Run(Box<Fix>),
    /// The same, for a step that takes a moment to make.
    Later(Make),
    /// A step of the admin helper that lists first what it would do.
    Listed(Box<Listed>),
    /// There is something to fill in first.
    Fill(Form),
    /// Something else has to be chosen first, such as a file or on another page.
    Do(Box<dyn FnOnce(&mut App)>),
}

/// A step, and what is asked once its list is there.
pub struct Listed {
    pub fix: Fix,
    /// What stands in the live output while the list is made.
    pub wait: String,
    /// Makes the question from the list.
    pub note: Box<dyn FnOnce(Vec<String>) -> Part + Send>,
}
pub type Make = Box<dyn FnOnce(&Pc) -> Result<Fix, String> + Send>;

impl From<Fix> for Next {
    fn from(fix: Fix) -> Next {
        Next::Run(Box::new(fix))
    }
}

/// How a line looks. What it means also has to stand there in words.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum Shade {
    #[default]
    Plain,
    Warn,
    Fail,
    Dim,
}

/// One line of the list.
pub struct Thing<T: Tool> {
    /// Stays the same when the list is read again.
    key: String,
    cells: Vec<String>,
    group: String,
    shade: Shade,
    more: String,
    can: Vec<T::Act>,
    item: Option<T::Item>,
}
impl<T: Tool> Thing<T> {
    pub fn new(key: impl Into<String>, cells: impl Into<Vec<String>>) -> Thing<T> {
        Thing { key: key.into(), cells: cells.into(), group: String::new(), shade: Shade::Plain, more: String::new(), can: vec![], item: None }
    }
    pub fn group(mut self, group: impl Into<String>) -> Self {
        self.group = group.into();
        self
    }
    pub fn shade(mut self, shade: Shade) -> Self {
        self.shade = shade;
        self
    }
    /// What stands below the list when it is chosen.
    pub fn more(mut self, more: impl Into<String>) -> Self {
        self.more = more.into();
        self
    }
    /// What it is about, and the buttons that make sense for it.
    pub fn can(mut self, item: T::Item, can: impl Into<Vec<T::Act>>) -> Self {
        (self.item, self.can) = (Some(item), can.into());
        self
    }
    /// Without this button.
    pub fn cannot(&mut self, act: T::Act) {
        self.can.retain(|one| *one != act);
    }
    fn has(&self, wanted: &str) -> bool {
        wanted.is_empty() || search::fits(&format!("{} {}", self.cells.join(" "), self.more).to_lowercase(), wanted)
    }
}

/// A tool that isn't there, and how to get it. Without it, only the buttons are of use that are `alone`.
pub struct Missing {
    pub what: String,
    pub how: String,
}

/// What a reading found.
pub struct Found<T: Tool> {
    pub things: Vec<Thing<T>>,
    /// What else there is to say.
    pub note: String,
    pub missing: Option<Missing>,
    /// Buttons that aren't always there, and are now.
    pub can: Vec<T::Act>,
    /// The administrator couldn't see more either.
    pub whole: bool,
    pub seen: T::Seen,
}
impl<T: Tool> Default for Found<T> {
    fn default() -> Found<T> {
        Found { things: vec![], note: String::new(), missing: None, can: vec![], whole: false, seen: T::Seen::default() }
    }
}

// ---------- steps ----------

/// A step of the admin helper. note: what the question says. A `Part::Warn` stands out.
pub fn by_admin(action: impl Into<String>, title: impl Into<String>, note: impl Into<Part>) -> Fix {
    let note = note.into();
    Fix { record: "tool".into(), grave: matches!(note, Part::Warn(_)), ..Fix::admin(action, title, note.text()) }
}

/// A step that runs one command after the other with the user's own rights, until one fails. It can be stopped, and leaves nothing in the
/// history unless it gets a `record`.
pub fn by_commands(id: &str, title: impl Into<String>, note: impl Into<Part>, commands: Vec<Vec<String>>) -> Fix {
    let stopper = Stopper::default();
    let stop = stopper.clone();
    let work = job(move |pc, emit| {
        for command in &commands {
            if !stopper.stopped() && pc.stream_with(command, emit, None, &stopper) != 0 && !stopper.stopped() {
                return ended::FAILED;
            }
        }
        if stopper.stopped() { ended::STOPPED } else { ended::DONE }
    });
    Fix { root: false, job: Some(work), stop: Some(stop), record: String::new(), ..by_admin(id, title, note) }
}

/// What a page says before the password was given.
pub fn closed() -> String {
    tr!("More can only be read with your password.")
}

/// How to get a tool, in the words of this system's package manager. names: the package. `Pm::None` is for all that aren't named.
pub fn install_hint(pm: Pm, names: &[(Pm, &str)]) -> String {
    let of = |pm| names.iter().find(|(one, _)| *one == pm).map(|(_, name)| *name);
    let Some(name) = of(pm).or_else(|| of(Pm::None)) else { return String::new() };
    match pm {
        Pm::Dnf => format!("sudo dnf install {name}"),
        Pm::Apt => format!("sudo apt install {name}"),
        Pm::Pacman => format!("sudo pacman -S {name}"),
        Pm::Zypper => format!("sudo zypper install {name}"),
        Pm::None => tr!("the package “{name}”", name),
    }
}

// ---------- something to fill in ----------

enum Kind {
    Text(String),
    Secret(String),
    /// Paths of files, one on each line.
    Files(String),
    /// Names, each with what it stands for, and which one is chosen.
    Choice(Vec<(String, String)>, usize),
    Tick(bool),
}

type Name = Cow<'static, str>;

pub struct Field {
    id: Name,
    title: String,
    hint: String,
    kind: Kind,
    /// Only there while this other choice has one of these values.
    only_if: Option<(&'static str, Vec<&'static str>)>,
    /// It takes a whole line.
    long: bool,
    /// So many lines can be written in it. 0: only one, which has no line ends.
    rows: usize,
    /// A new line starts with it.
    below: bool,
}
impl Field {
    fn new(id: impl Into<Name>, title: String, kind: Kind) -> Field {
        Field { id: id.into(), title, hint: String::new(), kind, only_if: None, long: false, rows: 0, below: false }
    }
    pub fn text(id: impl Into<Name>, title: String) -> Field {
        Field::new(id, title, Kind::Text(String::new()))
    }
    /// A password. It can't be read on the screen, and is gone when the fields are closed.
    pub fn secret(id: impl Into<Name>, title: String) -> Field {
        Field::new(id, title, Kind::Secret(String::new()))
    }
    /// Files that can be chosen one after the other, or written down. They are gone when the fields are closed, like a password.
    pub fn files(id: impl Into<Name>, title: String) -> Field {
        Field { rows: 2, long: true, ..Field::new(id, title, Kind::Files(String::new())) }
    }
    /// names: what is shown, and what it stands for.
    pub fn choice(id: impl Into<Name>, title: String, names: Vec<(String, String)>) -> Field {
        Field::new(id, title, Kind::Choice(names, 0))
    }
    pub fn tick(id: impl Into<Name>, title: String) -> Field {
        Field::new(id, title, Kind::Tick(false))
    }
    pub fn hint(mut self, hint: impl Into<String>) -> Field {
        self.hint = hint.into();
        self
    }
    pub fn value(mut self, value: &str) -> Field {
        match &mut self.kind {
            Kind::Text(text) | Kind::Secret(text) | Kind::Files(text) => *text = value.into(),
            Kind::Choice(names, at) => *at = names.iter().position(|(_, one)| one == value).unwrap_or(0),
            Kind::Tick(on) => *on = !value.is_empty(),
        }
        self
    }
    /// More than one value of the same choice: this more than once.
    pub fn only_if(mut self, other: &'static str, value: &'static str) -> Field {
        self.only_if.get_or_insert((other, vec![])).1.push(value);
        self
    }
    pub fn long(mut self) -> Field {
        self.long = true;
        self
    }
    /// Text of more than one line.
    pub fn rows(self, rows: usize) -> Field {
        Field { rows, ..self.long().below() }
    }
    pub fn below(mut self) -> Field {
        self.below = true;
        self
    }
    fn place(&self) -> Id {
        Id::unique(("something to fill in", &*self.id))
    }
}

/// Fields above the list, for what needs more than a yes.
pub struct Form {
    title: String,
    /// What to know before anything is filled in.
    note: String,
    ok: String,
    fields: Vec<Field>,
    /// Why it isn't right yet.
    why: String,
    /// The field that one more file is wanted for.
    adds: Option<Name>,
}
impl Form {
    /// ok: the words of its button.
    pub fn new(title: String, ok: String, fields: Vec<Field>) -> Form {
        Form { title, note: String::new(), ok, fields, why: String::new(), adds: None }
    }
    pub fn note(mut self, note: impl Into<String>) -> Form {
        self.note = note.into();
        self
    }
    /// Says what isn't right yet.
    pub fn wrong(&mut self, why: impl Into<String>) {
        self.why = why.into();
    }
    fn field(&self, id: &str) -> Option<&Kind> {
        self.fields.iter().find(|f| f.id == id).map(|f| &f.kind)
    }
    /// What was written there, or what the choice stands for. A field for a password has none, see `secret`.
    pub fn value(&self, id: &str) -> &str {
        match self.field(id) {
            Some(Kind::Text(text)) => text,
            Some(Kind::Choice(names, at)) => names.get(*at).map_or("", |(_, value)| value),
            _ => "",
        }
    }

    pub fn secret(&self, id: &str) -> Secret {
        match self.field(id) {
            Some(Kind::Secret(text)) => Secret::new(text),
            _ => Secret::default(),
        }
    }
    pub fn files(&self, id: &str) -> Vec<String> {
        match self.field(id) {
            Some(Kind::Files(text)) => text.lines().filter(|line| !line.trim().is_empty()).map(String::from).collect(),
            _ => vec![],
        }
    }
    fn add(&mut self, id: &str, file: &str) {
        if let Some(Kind::Files(text)) = self.fields.iter_mut().find(|f| f.id == id).map(|f| &mut f.kind) {
            *text = text.lines().filter(|line| !line.trim().is_empty() && *line != file).chain([file]).collect::<Vec<_>>().join("\n");
        }
    }
    /// Does it ask for this?
    pub fn asks(&self, id: &str) -> bool {
        self.field(id).is_some()
    }
    pub fn ticked(&self, id: &str) -> bool {
        matches!(self.field(id), Some(Kind::Tick(true)))
    }

    /// It belongs to another choice than the one that was made, or to a field that isn't there itself.
    fn hides(&self, field: &Field) -> bool {
        let Some((id, all)) = &field.only_if else { return false };
        !all.contains(&self.value(id)) || self.fields.iter().any(|other| other.id == *id && self.hides(other))
    }

    /// Draws it. True: it is filled in. False: it was given up.
    pub fn show(&mut self, ui: &mut Ui, free: bool, fresh: bool) -> Option<bool> {
        let look = worn(ui);
        let mut end = None;
        kit::boxed(ui, Edge::Question, |ui| {
            kit::title(ui, &self.title);
            if !self.note.is_empty() {
                kit::dim(ui, &self.note);
            }
            kit::flow(ui, |ui| {
                ui.spacing_mut().item_spacing.x = look.px(12.0);
                let hidden: Vec<bool> = self.fields.iter().map(|field| self.hides(field)).collect();
                let mut first = fresh;
                for (field, _) in self.fields.iter_mut().zip(hidden).filter(|(_, hidden)| !hidden) {
                    let id = field.place();
                    let begun = |ui: &Ui| ui.cursor().left() > ui.max_rect().left() + 1.0;
                    if field.below && begun(ui) {
                        ui.end_row();
                    }
                    let mut title = (!matches!(field.kind, Kind::Tick(_))).then(|| format!("{}:", field.title));
                    // above it, where both don't fit next to each other
                    let wanted = look.px(match field.kind {
                        _ if field.long => 520.0,
                        Kind::Choice(..) => 190.0,
                        _ => 170.0,
                    });
                    if let Some(above) = title.take_if(|title| kit::wide(ui, title) + look.px(6.0) + wanted > ui.max_rect().width()) {
                        if begun(ui) {
                            ui.end_row();
                        }
                        kit::text(ui, above);
                        ui.end_row();
                    }
                    let response = kit::together(ui, ("field", field.id.clone()), |ui| {
                        ui.spacing_mut().item_spacing.x = look.px(6.0);
                        if let Some(title) = title {
                            kit::text(ui, title);
                        }
                        let wide = wanted.min(ui.available_width());
                        match &mut field.kind {
                            Kind::Text(text) if field.rows > 0 => {
                                let room = |ui: &mut Ui| kit::pad(ui, &field.title, text, &field.hint, field.rows);
                                Some(ui.allocate_ui(egui::vec2(wide, 0.0), room).inner)
                            }
                            Kind::Files(text) => {
                                ui.vertical(|ui| {
                                    ui.set_width(wide);
                                    kit::pad_of(ui, id, &field.title, text, &field.hint, field.rows);
                                    if button(&tr!("Add a file…")).name(&tr!("Add a file: {name}", name = field.title)).small().show(ui).clicked() {
                                        self.adds = Some(field.id.clone());
                                    }
                                });
                                None
                            }
                            Kind::Text(text) => Some(kit::named_entry(ui, id, text, &field.title, &field.hint, wide)),
                            Kind::Secret(text) => Some(kit::secret(ui, id, text, &field.title, &field.hint, wide)),
                            Kind::Choice(names, at) => {
                                let names: Vec<String> = names.iter().map(|(name, _)| name.clone()).collect();
                                kit::choice(ui, &field.title, at, &names);
                                None
                            }
                            Kind::Tick(on) => {
                                kit::tick(ui, on, &field.title);
                                None
                            }
                        }
                    });
                    let Some(response) = response else { continue };
                    if std::mem::take(&mut first) {
                        response.request_focus();
                    }
                    if field.rows == 0 && response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        end = Some(true);
                    }
                }
                if button(&self.ok).main().show_if(ui, free).clicked() {
                    end = Some(true);
                }
                if button(&tr!("Cancel")).show_if(ui, true).clicked() {
                    end = Some(false);
                }
            });
            if !self.why.is_empty() {
                kit::text(ui, &self.why);
            }
        });
        end.filter(|done| free || !done)
    }

    /// Nobody finds a password here later.
    fn wipe(&mut self, bridge: &Bridge) {
        for field in &mut self.fields {
            match &mut field.kind {
                Kind::Secret(text) | Kind::Files(text) => {
                    text.clear();
                    kit::forget(bridge.hand.ctx(), field.place());
                }
                _ => {}
            }
        }
    }

    /// Takes over what was written before.
    fn fill_from(&mut self, old: Form) {
        for (field, old) in self.fields.iter_mut().zip(old.fields).filter(|(new, old)| new.id == old.id) {
            match (&mut field.kind, old.kind) {
                (Kind::Text(text), Kind::Text(old)) => *text = old,
                (Kind::Tick(on), Kind::Tick(old)) => *on = old,
                (Kind::Choice(names, at), Kind::Choice(all, was)) => {
                    let same = all.get(was).and_then(|(_, value)| names.iter().position(|(_, one)| one == value));
                    *at = same.unwrap_or(*at);
                }
                _ => {}
            }
        }
    }
}

/// A form with the button that it belongs to, and the line.
struct Open<T: Tool> {
    form: Form,
    act: T::Act,
    key: String,
    item: Option<T::Item>,
    /// It takes the keyboard.
    fresh: bool,
}

// ---------- the list ----------

/// One line on the screen.
enum At {
    Head { group: String, count: usize, open: bool },
    Thing(usize),
}

#[derive(Clone, PartialEq)]
enum Pick {
    /// The heading of a group, on the way with the arrow keys.
    Head(String),
    Thing(String),
}

pub struct List<T: Tool> {
    things: Vec<Thing<T>>,
    lines: Vec<At>,
    chosen: Option<Pick>,
    /// Groups that don't show their lines.
    folded: HashSet<String>,
    wanted: String,
    /// Scrolls to the chosen line, because it went to another place.
    reveal: bool,
}
impl<T: Tool> List<T> {
    /// What the lines are about that can be seen now, also those further down.
    pub fn shown(&self) -> impl Iterator<Item = &T::Item> {
        self.things.iter().filter(|t| t.has(&self.wanted)).filter_map(|t| t.item.as_ref())
    }

    fn chosen(&self) -> Option<&Thing<T>> {
        let Some(Pick::Thing(key)) = &self.chosen else { return None };
        self.things.iter().find(|t| t.key == *key)
    }

    fn fill(&mut self, things: Vec<Thing<T>>) {
        let before = self.at();
        self.things = things;
        // two can be the same in every word
        let mut seen: HashMap<String, usize> = HashMap::new();
        for thing in &mut self.things {
            let n = seen.entry(thing.key.clone()).or_default();
            *n += 1;
            if *n > 1 {
                thing.key += &format!(" #{n}");
            }
        }
        if self.chosen().is_none() {
            self.chosen = None; // it is gone. The one next to it must not get the next click
        }
        self.arrange();
        self.reveal = self.at() != before;
    }

    fn filter(&mut self, wanted: &str) {
        self.wanted = wanted.trim().to_lowercase();
        self.arrange();
    }

    /// Puts the lines into their groups, and leaves out what isn't looked for.
    fn arrange(&mut self) {
        let mut names: Vec<&str> = vec![];
        let mut groups: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (n, thing) in self.things.iter().enumerate().filter(|(_, t)| t.has(&self.wanted)) {
            let group = groups.entry(&thing.group).or_default();
            if group.is_empty() {
                names.push(&thing.group);
            }
            group.push(n);
        }
        let mut lines = vec![];
        for name in names {
            let group = groups.remove(name).unwrap_or_default();
            // what is looked for isn't hidden
            let open = name.is_empty() || !self.wanted.is_empty() || !self.folded.contains(name);
            if !name.is_empty() {
                lines.push(At::Head { group: name.into(), count: group.len(), open });
            }
            if open {
                lines.extend(group.into_iter().map(At::Thing));
            }
        }
        self.lines = lines;
        if self.at().is_none() {
            self.chosen = None; // the buttons don't work on what nobody sees
        }
    }

    fn pick(&self, line: usize) -> Option<Pick> {
        Some(match self.lines.get(line)? {
            At::Head { group, .. } => Pick::Head(group.clone()),
            At::Thing(n) => Pick::Thing(self.things[*n].key.clone()),
        })
    }

    /// The line on the screen that is chosen.
    fn at(&self) -> Option<usize> {
        let chosen = self.chosen.as_ref()?;
        self.lines.iter().position(|line| match (line, chosen) {
            (At::Head { group, .. }, Pick::Head(name)) => group == name,
            (At::Thing(n), Pick::Thing(key)) => self.things[*n].key == *key,
            _ => false,
        })
    }

    /// True when another line was chosen. menu: what the right mouse button offers for the chosen one.
    fn show(&mut self, ui: &mut Ui, name: &str, columns: &[(String, Wide)], menu: &mut dyn FnMut(&mut Ui, &Thing<T>)) -> bool {
        let look = worn(ui);
        let columns: Vec<Column> = columns
            .iter()
            .map(|(name, wide)| match wide {
                Wide::Fixed(wide) => Column::new(name, *wide),
                Wide::Rest(least) => Column::rest(name, *least),
            })
            .collect();
        let chosen = self.at();
        let line = |n: usize| match &self.lines[n] {
            At::Head { open, .. } => Line { head: true, open: Some(*open), depth: 0 },
            At::Thing(_) => Line { depth: 1, ..Line::default() },
        };
        // the right mouse button has chosen the line
        let mut menu = |ui: &mut Ui, _: usize| {
            if let Some(thing) = self.chosen() {
                menu(ui, thing);
            }
        };
        let none = if self.things.is_empty() { String::new() } else { nothing_fits() };
        let mut table = Table::new(name, &columns, self.lines.len(), chosen).reveal(self.reveal).none(&none).menu(&mut menu);
        if self.lines.iter().any(|line| matches!(line, At::Head { .. })) {
            table = table.lines(&line);
        }
        let touched = search::quiet(ui, |ui| {
            table.show(ui, |n, column| match &self.lines[n] {
                At::Head { group, count, .. } => Cell::new(format!("{group} ({count})")),
                At::Thing(at) => {
                    let thing = &self.things[*at];
                    let cell = Cell::new(thing.cells.get(column).map_or("", String::as_str));
                    let shades = look.shades;
                    match thing.shade {
                        // on a ground of its own, so that it doesn't only stand out by its colour
                        Shade::Fail if column == 1 => cell.shade(shades.on_fail).ground(move |ui, place, _| {
                            ui.painter().rect_filled(Rect::from_min_max(place.min, pos2(place.right() - 2.0, place.bottom())), 0.0, shades.fail);
                        }),
                        Shade::Warn if column == 1 && chosen != Some(n) => cell.shade(shades.warn),
                        Shade::Dim => cell.dim(),
                        _ => cell,
                    }
                }
            })
        });
        self.reveal = false;
        let turned = touched.turned.map(|(n, _)| n).or(touched.entered);
        if let Some(At::Head { group, .. }) = turned.and_then(|n| self.lines.get(n)) {
            let group = group.clone();
            if !self.folded.remove(&group) {
                self.folded.insert(group);
            }
            self.arrange();
        }
        let Some(pick) = touched.chosen.and_then(|n| self.pick(n)) else { return false };
        let new = self.chosen.as_ref() != Some(&pick);
        self.chosen = Some(pick);
        new
    }
}

// ---------- the page ----------

#[derive(Clone, Copy)]
enum Pressed<A> {
    Act(A, bool),
    Unlock,
    Again,
}

pub struct ListPage<T: Tool> {
    pub tool: T,
    pub list: List<T>,
    /// What stands in the line that shortens the list.
    typed: String,
    form: Option<Open<T>>,
    /// What was filled in last. If nothing came of it, it is there again.
    draft: Option<Open<T>>,
    /// Each step that is being made has a number. Only the last one counts.
    turn: usize,
    making: bool,
    reading: bool,
    /// Something has changed while it was reading.
    again: bool,
    /// Since when the user waits for the list. None: it is read again by itself, and nobody has to know.
    since: Option<Instant>,
    /// It has just come into view.
    fresh: bool,
    /// When the list was read.
    read: Instant,
    known: bool,
    /// What is read right now has an answer of the admin helper with it that is from before a step.
    old_rest: bool,
    clock: Option<Again>,
    in_view: bool,
    note: String,
    /// What a button said. It stays until the next one is pressed.
    said: String,
    missing: Option<Missing>,
    told: bool,
    can: Vec<T::Act>,
    whole: bool,
    /// What the admin helper said, and to which action.
    secret: Option<(String, Arc<Vec<String>>)>,
}

impl<T: Tool> ListPage<T> {
    pub fn new(_bridge: &Bridge) -> ListPage<T> {
        ListPage {
            tool: T::default(),
            list: List { things: vec![], lines: vec![], chosen: None, folded: HashSet::new(), wanted: String::new(), reveal: false },
            typed: String::new(),
            form: None,
            draft: None,
            turn: 0,
            making: false,
            reading: false,
            again: false,
            since: None,
            fresh: false,
            read: Instant::now(),
            known: false,
            old_rest: false,
            clock: None,
            in_view: false,
            note: String::new(),
            said: String::new(),
            missing: None,
            told: false,
            can: vec![],
            whole: false,
            secret: None,
        }
    }

    // ---------- reading ----------

    pub fn reload(&mut self, bridge: &mut Bridge) {
        self.look(bridge, false);
    }

    /// Something else has changed what is listed here, so it is read again when the page is opened, or right after the step if it is open.
    pub fn forget(&mut self) {
        self.known = false;
        self.again |= self.reading; // what is on its way may be from before
    }

    /// The clock says that it is time to look again. The first time after a page has come into view is what the user has asked for.
    pub fn tick(&mut self, bridge: &mut Bridge) {
        let repeat = !std::mem::take(&mut self.fresh);
        self.look(bridge, repeat);
    }

    /// repeat: the clock asks, and not the user. Every few seconds, that would soon fill the live output.
    fn look(&mut self, bridge: &mut Bridge, repeat: bool) {
        if std::mem::replace(&mut self.reading, true) {
            self.again |= !repeat;
            return;
        }
        let repeat = !std::mem::take(&mut self.again) && repeat;
        self.since = (!repeat).then(Instant::now);
        let (read, action) = (self.tool.read(), self.tool.unlock());
        // an answer to another question says nothing about this one
        let secret = self.secret.as_ref().filter(|(asked, _)| Some(asked) == action.as_ref()).map(|(_, lines)| lines.clone());
        let work = move |work: &Work| read(work, secret.as_deref().map(Vec::as_slice));
        let done = |app: &mut App, result: Result<_, String>| T::page(&mut app.pages).take(&mut app.bridge, result.and_then(|r| r));
        if repeat { bridge.quietly(work, done) } else { bridge.aside(work, done) }
    }

    fn take(&mut self, bridge: &mut Bridge, result: Result<Found<T>, String>) {
        self.reading = false;
        if self.again {
            return self.reload(bridge); // this answer is about what was wanted before
        }
        self.read = Instant::now();
        // what the admin helper said earlier isn't what it says after the step that ran meanwhile
        self.known = !std::mem::take(&mut self.old_rest);
        match result {
            Err(error) => {
                self.note = tr!("The list couldn't be read: {error}", error);
                // what was there a while ago is no reason to change anything
                self.list.fill(vec![]);
                self.can.clear();
                (self.whole, self.missing) = (false, None);
            }
            Ok(found) => {
                (self.note, self.can, self.whole, self.missing) = (found.note, found.can, found.whole, found.missing);
                self.list.fill(found.things);
                // nobody asked for that, and somebody may be reading further down
                self.list.reveal &= self.since.is_some();
                self.tool.took(found.seen);
                if let Some(missing) = &self.missing {
                    let how = Some(&missing.how).filter(|how| !how.is_empty()).map(|how| format!("\n    {how}")).unwrap_or_default();
                    if self.in_view && !std::mem::replace(&mut self.told, true) {
                        bridge.tell(format!("{}{how}", missing.what));
                    }
                    let alone = |act| self.tool.face().buttons.iter().any(|b| b.alone && b.act == act);
                    if !self.form.as_ref().is_some_and(|open| alone(open.act)) {
                        self.shut(bridge);
                    }
                }
            }
        }
        if !self.known && T::EVERY.is_none() && bridge.free() {
            self.renew(bridge, false); // the step ended before this was read
        }
    }

    /// Asks the admin helper for the rest.
    fn unlock(&mut self, bridge: &mut Bridge) {
        let Some(action) = self.tool.unlock() else { return };
        let question = Question::new(&action, tr!("Reading what only the administrator may see"));
        run::ask_admin(
            bridge,
            question,
            |_, said| said,
            move |app, result| {
                let page = T::page(&mut app.pages);
                match result {
                    Ok(lines) => page.secret = Some((action, Arc::new(lines))),
                    // what was read before is old by now
                    Err(why) => (page.secret, page.said) = (None, why),
                }
                page.reload(&mut app.bridge);
            },
        );
    }

    /// The same next to everything else, while the helper runs. No job, and nothing in the live output.
    fn unlock_again(&mut self, bridge: &mut Bridge) {
        let Some(action) = self.tool.unlock().filter(|_| !std::mem::replace(&mut self.reading, true)) else { return };
        let asked = action.clone();
        let work = move |work: &Work| {
            let mut lines = vec![];
            // it isn't started here: that could ask for the password
            let ended = work.admin.act(&work.pc, &asked, &mut lines, &mut |_, _| {});
            ended.ok().filter(|code| *code == ended::DONE).map(|_| lines)
        };
        bridge.quietly(work, move |app, said| {
            let page = T::page(&mut app.pages);
            page.reading = false;
            page.secret = said.ok().flatten().map(|lines| (action, Arc::new(lines)));
            page.look(&mut app.bridge, true);
        });
    }

    /// Reads all of it again. What the admin helper said is old by now, so it is asked once more, if that needs no new password.
    fn renew(&mut self, bridge: &mut Bridge, repeat: bool) {
        let running = bridge.admin.running();
        if (self.secret.is_some() || self.tool.wants_rest()) && running && bridge.free() {
            return if repeat { self.unlock_again(bridge) } else { self.unlock(bridge) };
        }
        if !running {
            self.secret = None;
        }
        self.old_rest |= self.secret.is_some();
        self.look(bridge, repeat);
    }

    /// What changes by itself right now is read again.
    pub fn repeat(&mut self, bridge: &mut Bridge) {
        self.renew(bridge, true);
    }

    // ---------- the buttons ----------

    /// Says it where the user looks: at the fields, or below the list.
    pub fn say(&mut self, text: impl Into<String>) {
        match &mut self.form {
            Some(open) => open.form.wrong(text),
            None => self.said = text.into(),
        }
    }

    /// Fields for a button that first asked for something else, such as a folder.
    pub fn fill(&mut self, bridge: &Bridge, act: T::Act, form: Form) {
        self.shut(bridge);
        self.form = Some(Open { form, act, key: String::new(), item: None, fresh: true });
    }

    /// The same for a button of a line.
    pub fn fill_for(&mut self, bridge: &Bridge, act: T::Act, form: Form, (key, item): (&str, T::Item)) {
        self.fill(bridge, act, form);
        if let Some(open) = &mut self.form {
            (open.key, open.item) = (key.into(), Some(item));
        }
    }

    fn pressed(&mut self, bridge: &mut Bridge, what: Pressed<T::Act>) {
        self.said.clear();
        let (act, of_line) = match what {
            Pressed::Again => match self.tool.again().filter(|_| self.missing.is_none()) {
                Some(act) => (act, false),
                None => return self.renew(bridge, false),
            },
            Pressed::Unlock => return self.unlock(bridge),
            Pressed::Act(act, of_line) => (act, of_line),
        };
        self.shut(bridge);
        let thing = self.list.chosen().filter(|_| of_line);
        let (key, item) = (thing.map(|t| t.key.clone()).unwrap_or_default(), thing.and_then(|t| t.item.clone()));
        match self.tool.press(act, item.as_ref(), &self.list, bridge) {
            Next::Fill(mut form) => {
                if let Some(old) = self.draft.take().filter(|old| old.act == act && old.key == key) {
                    form.fill_from(old.form);
                }
                self.form = Some(Open { form, act, key, item, fresh: true });
            }
            next => self.go(bridge, next),
        }
    }

    /// What was filled in has been used.
    pub fn close(&mut self, bridge: &Bridge) {
        self.shut(bridge);
        self.draft = None;
    }

    fn filled(&mut self, bridge: &mut Bridge) {
        let Some(open) = self.form.as_mut().filter(|_| !self.making) else { return };
        open.form.why.clear();
        let next = self.tool.filled(open.act, open.item.as_ref(), &open.form);
        self.go(bridge, next);
    }

    pub fn go(&mut self, bridge: &mut Bridge, next: Next) {
        match next {
            Next::Nothing => {}
            Next::Say(why) => self.say(why),
            Next::Find(words) => {
                self.typed = words;
                self.list.filter(&self.typed);
            }
            Next::Again => self.reload(bridge),
            Next::Run(fix) => self.run(bridge, *fix),
            Next::Later(make) => {
                self.turn += 1;
                self.making = true;
                let turn = self.turn;
                bridge.aside(
                    move |work| make(&work.pc),
                    move |app, result| {
                        let page = T::page(&mut app.pages);
                        if page.turn != turn {
                            return; // it was given up meanwhile
                        }
                        page.making = false;
                        match result.and_then(|r| r) {
                            Err(why) => page.say(why),
                            Ok(fix) => page.run(&mut app.bridge, fix),
                        }
                    },
                );
            }
            Next::Listed(listed) => self.list_first(bridge, *listed),
            Next::Do(work) => bridge.later(work),
            Next::Fill(form) => {
                if let Some(open) = &mut self.form {
                    (open.form, open.fresh) = (form, true);
                }
            }
        }
    }

    /// Has the admin helper list what a step would do, asks about that, and then does it. Making the list changes nothing.
    fn list_first(&mut self, bridge: &mut Bridge, listed: Listed) {
        if !bridge.free() {
            return self.say(run::busy());
        }
        self.shut(bridge);
        let Listed { mut fix, wait, note } = listed;
        let action = format!("preview-{}", fix.id);
        let doing = if bridge.admin.running() { fix.title.clone() } else { tr!("Waiting for your password") };
        let title = fix.title.clone();
        bridge.tell_all(&fix.title.to_uppercase(), vec![wait.into()]);
        let work = move |work: &Work| -> Result<(i32, Vec<String>), String> {
            work.admin.start(&work.pc).map_err(|e| e.to_string())?;
            work.doing(title);
            let mut lines: Vec<String> = vec![];
            let code = work.admin.act(&work.pc, &action, &mut lines, &mut |_, _| {}).map_err(|e| e.to_string())?;
            Ok((code, lines))
        };
        bridge.start(How::doing(doing), work, move |app, said| match said.and_then(|said| said) {
            Err(why) => app.bridge.tell(why),
            Ok((ended::DONE, lines)) => {
                let note = note(lines);
                (fix.grave, fix.note) = (matches!(note, Part::Warn(_)), note.text().into());
                T::page(&mut app.pages).run(&mut app.bridge, fix);
            }
            Ok((_, lines)) => app.bridge.tell_all("", vec![lines.join("\n").into(), tr!("Nothing was changed.").into()]),
        });
    }

    /// Asks about a step, and then does it.
    pub fn run(&mut self, bridge: &mut Bridge, fix: Fix) {
        if !bridge.free() {
            return self.say(run::busy());
        }
        self.shut(bridge);
        run::run_one_fix(bridge, &fix, |app| {
            let page = T::page(&mut app.pages);
            if app.bridge.worked {
                page.draft = None;
            }
            page.renew(&mut app.bridge, false);
            T::after(app);
        });
    }

    /// Closes the fields.
    fn shut(&mut self, bridge: &Bridge) {
        self.turn += 1;
        self.making = false;
        if let Some(mut open) = self.form.take() {
            open.form.wipe(bridge);
            self.draft = Some(open);
        }
    }

    // ---------- drawing ----------

    fn show_low(&self, ui: &mut Ui, bridge: &Bridge, buttons: &[Button<T::Act>], most: usize) -> Option<Pressed<T::Act>> {
        let chosen = self.list.chosen();
        let (free, absent) = (bridge.free(), self.missing.is_some());
        if let Some(thing) = chosen.filter(|t| !t.more.is_empty() && !absent) {
            kit::told(ui, thing.cells.first().map_or("", String::as_str), &thing.more, most);
            ui.add_space(worn(ui).px(6.0));
        }
        let note = match &self.missing {
            _ if !self.said.is_empty() => self.said.clone(),
            Some(_) => String::new(),
            None if self.reading && self.since.is_some_and(|at| !self.known || at.elapsed() >= SHORT) => tr!("Looking…"),
            None => self.note.clone(),
        };
        if !note.is_empty() {
            kit::text(ui, note);
        }
        let mut pressed = None;
        let narrow = ui.available_width() < worn(ui).px(560.0); // there, a button that doesn't fit the line would only take room from the list
        let row = |ui: &mut Ui| {
            for one in buttons.iter().filter(|b| !absent || b.alone) {
                let there = match one.when {
                    When::Line => self.list.things.iter().any(|t| t.can.contains(&one.act)),
                    When::Always => true,
                    When::Sometimes => self.can.contains(&one.act),
                };
                let of_line = one.when == When::Line;
                let fits = !of_line || chosen.is_some_and(|t| t.can.contains(&one.act));
                if !there || (narrow && !fits) {
                    continue;
                }
                let can = free && !self.making && fits;
                let mut response = button(&one.title).show_if(ui, can);
                if !one.tip.is_empty() {
                    response = response.on_hover_text(&one.tip);
                }
                if response.clicked() {
                    pressed = Some(Pressed::Act(one.act, of_line));
                }
            }
            let asked = self.secret.as_ref().map(|(action, _)| action);
            let locked = !absent && !self.whole && self.tool.unlock().is_some_and(|action| Some(&action) != asked);
            if locked && button(&tr!("Show the rest, with your password…")).show_if(ui, free).clicked() {
                pressed = Some(Pressed::Unlock);
            }
        };
        kit::steady(ui, "buttons", |ui| kit::flow(ui, row));
        pressed
    }
}

impl<T: Tool> Page for ListPage<T> {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let look = worn(ui);
        if let Some(wait) = self.tool.soon().filter(|_| !self.reading && self.form.is_none() && !bridge.prompt.is_open() && !search::hunting(ui)) {
            match wait.checked_sub(self.read.elapsed()) {
                Some(left) => ui.ctx().request_repaint_after(left),
                None if bridge.free() => self.repeat(bridge),
                None => {}
            }
        }
        if let Some(left) = self.since.filter(|_| self.reading).and_then(|at| SHORT.checked_sub(at.elapsed())) {
            ui.ctx().request_repaint_after(left);
        }
        let Face { name, columns, lead, find, buttons } = self.tool.face();
        let absent = self.missing.is_some();
        // the list keeps some lines in a low window
        let most = ((ui.available_height() - look.px(230.0)) / look.line).clamp(2.0, TALLEST) as usize;
        let (mut anew, mut end, mut pressed, mut other) = (false, None, None, false);
        let (mut again, mut web, mut adds) = (false, None, None);
        // while a step runs, the admin helper can't be asked, and its old answer would look like a new one
        let may_look = !self.reading && (bridge.free() || self.secret.is_none());
        let calm = !bridge.prompt.is_open();
        let hunting = search::hunting(ui);
        let can = bridge.free() && !self.making && !absent;
        let mut offered = None;
        let mut menu = |ui: &mut Ui, thing: &Thing<T>| {
            for one in buttons.iter().filter(|b| b.when == When::Line && thing.can.contains(&b.act)) {
                if kit::offer(ui, &one.title, can) {
                    offered = Some(Pressed::Act(one.act, true));
                }
            }
        };
        let this = RefCell::new(self);
        let top = |ui: &mut Ui| {
            let page = &mut **this.borrow_mut();
            if let Some(missing) = &page.missing {
                again = head(ui, may_look, &rescan(), &lead);
                kit::text(ui, &missing.what);
                kit::text(ui, &missing.how);
                if let Some(link) = page.tool.website() {
                    web = button(&tr!("Open its website")).show(ui).clicked().then_some(link);
                }
            } else if !lead.is_empty() {
                again = head(ui, may_look, &rescan(), &lead);
            }
            if let Some(open) = page.form.as_mut().filter(|_| !hunting) {
                end = open.form.show(ui, calm && !page.making, std::mem::take(&mut open.fresh));
            }
            if let Some(id) = page.form.as_mut().and_then(|open| open.form.adds.take()) {
                adds = Some(id);
            }
            if page.missing.is_some() {
                return;
            }
            if !page.tool.has_fields() && find.is_empty() && !lead.is_empty() {
                return;
            }
            kit::flow(ui, |ui| {
                if lead.is_empty() {
                    again = button(&rescan()).show_if(ui, may_look).clicked();
                }
                anew = page.tool.has_fields() && page.tool.above(ui);
                if !find.is_empty() {
                    let id = Id::unique("what shortens the list of a tool");
                    let wide = look.px(160.0);
                    if ui.available_size_before_wrap().x < wide + look.px(17.0) {
                        ui.end_row();
                    }
                    let room = ui.available_size_before_wrap().x - look.px(17.0);
                    let field = kit::entry(ui, id, &mut page.typed, &find, room.max(wide));
                    search::met(ui, &field, &find, "");
                    if field.changed() {
                        page.list.filter(&page.typed);
                    }
                }
            });
        };
        let mut low = |ui: &mut Ui| pressed = this.borrow().show_low(ui, bridge, &buttons, most);
        around(ui, "tool", top, Some(&mut low), |ui| {
            if !absent {
                other = this.borrow_mut().list.show(ui, &name, &columns, &mut menu);
            }
        });
        let page = this.into_inner();
        if other {
            page.said.clear();
        }
        if let Some(link) = web {
            bridge.open(link);
        }
        if let Some(id) = adds {
            let home = bridge.pc.home.clone();
            bridge.pick(&tr!("Choose a file"), Wanted::File(&[]), &home, move |app, path| {
                if let Some(open) = &mut T::page(&mut app.pages).form {
                    match path.to_str().filter(|path| !path.contains(char::is_control)) {
                        Some(path) => open.form.add(&id, path),
                        // it would be another file in the field
                        None => open
                            .form
                            .wrong(tr!("The name {name} has letters that can't be passed on.", name = crate::picker::plain(&path.to_string_lossy()))),
                    }
                }
            });
        }
        match end {
            Some(true) => page.filled(bridge),
            Some(false) => page.close(bridge),
            None => {}
        }
        if anew {
            page.said.clear(); // that was about something else
            page.renew(bridge, false);
        }
        if let Some(what) = again.then_some(Pressed::Again).or(pressed).or(offered) {
            page.pressed(bridge, what);
        }
    }

    fn opened(&mut self, bridge: &mut Bridge) {
        self.in_view = true;
        self.said.clear();
        self.fresh = true;
        if let Some(every) = T::EVERY {
            self.clock = Some(bridge.again(
                every,
                |_| (),
                |app, ()| {
                    if app.bridge.hand.ctx().input(|i| i.viewport().minimized) != Some(true) {
                        T::page(&mut app.pages).tick(&mut app.bridge);
                    }
                },
            ));
        } else if !self.reading && (!self.known || self.read.elapsed() > STALE) {
            self.renew(bridge, false);
        }
    }

    fn ran(&mut self, bridge: &mut Bridge) {
        if !self.known && !self.reading && T::EVERY.is_none() {
            self.renew(bridge, false);
        }
    }

    fn left(&mut self, bridge: &mut Bridge) {
        self.in_view = false;
        self.clock = None;
        if let Some(open) = &mut self.form {
            open.form.wipe(bridge);
        }
        if self.tool.left() {
            self.list.fill(vec![]);
            self.again |= self.reading; // the answer that is on its way shows it all
            self.look(bridge, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crew::step::Fix;

    #[derive(Default)]
    struct MadeUp;
    impl Tool for MadeUp {
        type Act = u8;
        type Item = &'static str;
        type Seen = ();
        fn page(_: &mut Pages) -> &mut ListPage<Self> {
            unreachable!("it is on no page")
        }
        fn face(&self) -> Face<u8> {
            Face { name: String::new(), columns: vec![], lead: String::new(), find: String::new(), buttons: vec![] }
        }
        fn read(&self) -> Read<Self> {
            Box::new(|_, _| Ok(Found::default()))
        }
        fn press(&mut self, _: u8, _: Option<&&'static str>, _: &List<Self>, _: &mut Bridge) -> Next {
            Next::Nothing
        }
    }

    fn thing(key: &'static str, name: &str, group: &str) -> Thing<MadeUp> {
        Thing::new(key, [name.to_string()]).group(group).more(format!("All about {name}")).can(key, [1])
    }

    fn list() -> List<MadeUp> {
        let mut list = List { things: vec![], lines: vec![], chosen: None, folded: HashSet::new(), wanted: String::new(), reveal: false };
        list.fill(vec![thing("a", "Alpha", "First"), thing("c", "Gamma", "Second"), thing("b", "Beta", "First")]);
        list
    }

    fn lines(list: &List<MadeUp>) -> Vec<String> {
        let line = |line: &At| match line {
            At::Head { group, count, .. } => format!("{group} ({count})"),
            At::Thing(n) => list.things[*n].key.clone(),
        };
        list.lines.iter().map(line).collect()
    }

    #[test]
    fn lines_stand_in_their_groups() {
        let mut list = list();
        assert_eq!(lines(&list), ["First (2)", "a", "b", "Second (1)", "c"]);
        list.folded.insert("First".into());
        list.arrange();
        assert_eq!(lines(&list), ["First (2)", "Second (1)", "c"]);
        list.filter(" BET ");
        assert_eq!(lines(&list), ["First (1)", "b"]); // what is looked for isn't hidden
        assert_eq!(list.shown().collect::<Vec<_>>(), [&"b"]);
        list.filter("about gam");
        assert_eq!(lines(&list), ["Second (1)", "c"]);
        list.fill(vec![Thing::new("x", ["about gammas".to_string()])]);
        assert_eq!(lines(&list), ["x"]); // without a group there is no heading
    }

    #[test]
    fn the_chosen_one_stays_and_no_other_takes_its_place() {
        let mut list = list();
        list.chosen = list.pick(1);
        assert!(list.chosen().is_some_and(|t| t.key == "a"));
        list.fill(vec![thing("c", "Gamma", "Second"), thing("a", "Alpha, changed", "First")]);
        assert!(list.chosen().is_some_and(|t| t.cells[0] == "Alpha, changed") && list.reveal);
        list.fill(vec![thing("c", "Gamma", "Second")]);
        assert!(list.chosen.is_none() && list.at().is_none());
        list.chosen = list.pick(0);
        assert!(list.chosen().is_none() && list.at() == Some(0)); // a heading is about nothing
    }

    #[test]
    fn what_nobody_sees_is_not_chosen() {
        let mut list = list();
        list.chosen = list.pick(1);
        list.filter("gamma");
        assert!(list.chosen.is_none() && list.chosen().is_none());
        list.filter("");
        list.chosen = list.pick(1);
        list.folded.insert("First".into());
        list.arrange();
        assert!(list.chosen.is_none());
    }

    #[test]
    fn two_that_are_the_same_in_every_word() {
        let mut list = list();
        list.fill(vec![thing("a", "Alpha", "First"), thing("a", "Alpha", "First")]);
        list.chosen = list.pick(2);
        assert_eq!(list.at(), Some(2), "the second one is chosen, not the first");
    }

    fn done(fix: &Fix, pc: &Pc) -> (i32, Vec<String>) {
        let mut said: Vec<String> = vec![];
        let code = fix.job.as_ref().map(|job| job(pc, &mut said).code);
        (code.unwrap(), said)
    }

    #[test]
    fn commands_run_until_one_fails_or_somebody_stops_them() {
        let home = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(home.path()).programs(&[("one", 0, "first"), ("two", 3, "broken"), ("three", 0, "never")]);
        let fix = |names: &[&str]| by_commands("made-up", "Do it", "", names.iter().map(|n| vec![n.to_string()]).collect());
        assert_eq!(done(&fix(&["one", "three"]), &pc), (ended::DONE, vec!["first".into(), "never".into()]));
        assert_eq!(done(&fix(&["one", "two", "three"]), &pc), (ended::FAILED, vec!["first".into(), "broken".into()]));
        let fix = fix(&["one", "three"]);
        let stop = fix.stop.clone().unwrap();
        let pc = pc.answers(move |cmd| {
            (cmd == ["one"]).then(|| {
                stop.stop();
                (0, "first".into())
            })
        });
        assert_eq!(done(&fix, &pc), (ended::STOPPED, vec!["first".into()]));
        assert!(!fix.root && fix.record.is_empty() && !fix.grave);
    }

    #[test]
    fn how_to_get_a_tool() {
        let names = [(Pm::Dnf, "firewalld"), (Pm::None, "ufw")];
        assert_eq!(install_hint(Pm::Dnf, &names), "sudo dnf install firewalld");
        assert_eq!(install_hint(Pm::Pacman, &names), "sudo pacman -S ufw");
        assert_eq!(install_hint(Pm::None, &names), "the package “ufw”");
        assert_eq!(install_hint(Pm::Apt, &names[..1]), "");
    }

    #[test]
    fn a_form_keeps_all_but_its_passwords() {
        let fields = || {
            let names = ["a", "b"].map(|n| (n.to_uppercase(), n.to_string())).to_vec();
            vec![
                Field::text("name", "Name".into()),
                Field::secret("word", "Password".into()),
                Field::choice("one", "One".into(), names),
                Field::tick("on", "On".into()),
            ]
        };
        let [name, word, one, on]: [Field; 4] = fields().try_into().ok().unwrap();
        let old = Form::new("New".into(), "Go".into(), vec![name.value("carl"), word.value("correct horse"), one.value("b"), on.value("yes")]);
        assert!((old.secret("word"), old.value("word"), old.value("one"), old.ticked("on")) == (Secret::new("correct horse"), "", "b", true));
        let mut new = Form::new("New".into(), "Go".into(), fields());
        new.fill_from(old);
        assert!((new.value("name"), new.secret("word"), new.value("one"), new.ticked("on")) == ("carl", Secret::default(), "b", true));
        assert!((new.value("nothing"), new.secret("name"), new.ticked("name")) == ("", Secret::default(), false));
    }
}
