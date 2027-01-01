// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Sandboxes, a view of the page Apps & sources: a downloaded AppImage or program runs with Bubblewrap, where it finds none of the user's files.

use std::path::PathBuf;
use std::sync::Arc;

use crew::boxed::{self, Boxed, Kind, Windows};
use crew::cleanup::shown;
use crew::files::folder_size;
use crew::pc::{Emit, Pc, Stopper};
use crew::permissions::leads_out;
use crew::step::{Ended, Fix, Job, ended};
use crew::system::Pm;
use crew::text::human;
use crew::tr;

use super::Pages;
use crate::bridge::Bridge;
use crate::picker::{DOWNLOADS, Wanted};
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Missing, Next, Read, Thing, Tool, Wide, install_hint};

pub type Sandboxes = ListPage<Boxes>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    New,
    Start,
    Listen,
    Stop,
    Change,
    Folder,
    Open,
    Menu,
    NoMenu,
    Empty,
    Delete,
}

#[derive(Default)]
pub struct Boxes {
    all: Vec<Boxed>,
    /// Without Wayland, a window needs X11.
    needs_x11: bool,
    /// A program that goes online reaches X11, whatever is ticked.
    leaks: bool,
    /// The file or folder that was chosen last.
    chosen: PathBuf,
}

/// What it may reach, in a few words.
fn reach(b: &Boxed) -> String {
    let mut all = vec![];
    if b.online {
        all.push(tr!("the network"));
    }
    match b.windows {
        Windows::Wayland => all.push(tr!("windows")),
        Windows::X11 => all.push(tr!("windows with X11")),
        Windows::None => {}
    }
    if b.sound {
        all.push(tr!("sound"));
    }
    if b.graphics {
        all.push(tr!("the graphics card"));
    }
    if b.around {
        all.push(tr!("the folder that it is in"));
    }
    match b.reads.len() + b.writes.len() {
        0 => {}
        n => all.push(crew::trn!("{n} folder", "{n} folders", n)),
    }
    if all.is_empty() { tr!("nothing") } else { all.join(", ") }
}

fn line(pc: &Pc, b: &Boxed, runs: bool, leaks: bool) -> Thing<Boxes> {
    let room = boxed::room(pc, &b.id);
    let mut more = vec![];
    if !b.words.is_empty() {
        more.push(tr!("Started with: {words}", words = boxed::line_of(&b.words)));
    }
    for (path, writes, there) in boxed::places(b) {
        let leads_out = leads_out(pc, path, writes);
        let path = shown(pc, path);
        let words = if writes {
            tr!("It can read and change {path}. It finds that at {there}.", path, there)
        } else {
            tr!("It can read {path}. It finds that at {there}.", path, there)
        };
        more.push(if leads_out { words + &tr!(" That can be enough to get around its other limits.") } else { words });
    }
    if leaks && b.online && b.windows != Windows::X11 {
        more.push(boxed::leak_words());
    }
    more.push(if b.keeps {
        tr!("Its own home folder stays: {path}", path = shown(pc, &boxed::home(pc, &b.id)))
    } else {
        tr!("It forgets everything when it ends.")
    });
    let size = if room.is_dir() { folder_size(pc, &room) } else { 0 };
    if size > 0 {
        more.push(tr!("It takes {size} on the disk.", size = human(size)));
    }
    if b.unpacked.is_some() && !b.file.exists() {
        more.push(tr!("Its AppImage isn't there any more. What was unpacked from it goes on working."));
    }
    let in_menu = boxed::in_menu(pc, &b.id);
    if in_menu {
        more.push(tr!("It is in the app menu."));
    }
    let mut can = vec![Act::Change, Act::Folder, if in_menu { Act::NoMenu } else { Act::Menu }];
    can.extend(if runs { [Act::Stop].as_slice() } else { &[Act::Start, Act::Listen, Act::Empty, Act::Delete] });
    if boxed::home(pc, &b.id).is_dir() && b.keeps {
        can.push(Act::Open);
    }
    let state = if runs { tr!("Running") } else { tr!("Not running") };
    Thing::new(&b.id, [b.name.clone(), shown(pc, &b.file), crew::text::capital(&reach(b)), state]).more(more.join("\n")).can(b.clone(), can)
}

/// A step of this page. It changes nothing but the sandbox, so it only asks when something gets lost.
fn step(title: String, stop: bool, work: impl Fn(&Pc, &mut dyn Emit, &Stopper) -> Ended + Send + Sync + 'static) -> Fix {
    let stopper = Stopper::default();
    let stop = stop.then(|| stopper.clone());
    let job: Job = Arc::new(move |pc, emit| work(pc, emit, &stopper));
    Fix { record: "tool".into(), group: String::new(), stop, free: true, ..Fix::own("sandbox", title, String::new(), job) }
}

/// A change that only writes down or deletes something.
fn quick(title: String, change: impl Fn(&Pc) -> Result<(), String> + Send + Sync + 'static) -> Fix {
    let fix = step(title, false, move |pc, emit, _| match change(pc) {
        Ok(()) => ended::DONE.into(),
        Err(why) => {
            emit.line(&why);
            ended::FAILED.into()
        }
    });
    Fix { record: String::new(), ..fix }
}

/// Writes a new one down, or a change of this old one. It looks at folders that can be in the network.
fn keep(title: String, old: Option<&Boxed>, new: Boxed, others: Vec<Boxed>) -> Next {
    let old = old.cloned();
    Next::Later(Box::new(move |pc| {
        if let Some(why) = new.problem(pc, &others) {
            return Err(why);
        }
        Ok(quick(title, move |pc| {
            if let Some(old) = &old {
                return boxed::change(pc, old, &new);
            }
            boxed::add(pc, Boxed { id: format!("{:x}", (pc.now() * 1000.0) as u64), ..new.clone() })
        }))
    }))
}

impl Boxes {
    fn fields(&self, b: &Boxed) -> Vec<Field> {
        let yes = |on: bool| if on { "yes" } else { "" };
        let windows = Windows::ALL.iter().map(|(one, word)| (one.words(), word.to_string())).collect();
        // what an AppImage needs is in itself, and it runs from where it was unpacked
        let image = b.unpacked.is_some() || boxed::kind(&b.file) == Ok(Kind::Image);
        let around = Field::tick("around", tr!("It may read the other files in its folder")).value(yes(b.around));
        let first = vec![
            Field::text("name", tr!("Name")).value(&b.name),
            Field::text("words", tr!("Options")).value(&boxed::line_of(&b.words)).hint(tr!("What is written behind the program, if anything")),
            Field::choice("windows", tr!("Windows"), windows).value(b.windows.word()),
            Field::tick("online", tr!("It may go online")).value(yes(b.online)),
            Field::tick("sound", tr!("It may play sound, use the microphone and hear what other programs play")).value(yes(b.sound)),
            Field::tick("graphics", tr!("It may use the graphics card")).value(yes(b.graphics)),
        ];
        let last = Field::tick("keeps", tr!("Keep what it saves in its own home folder")).value(yes(b.keeps));
        first.into_iter().chain((!image).then_some(around)).chain([last]).collect()
    }

    /// What these fields describe. The error says what isn't right.
    fn described(b: Boxed, form: &Form) -> Result<Boxed, String> {
        Ok(Boxed {
            name: form.value("name").trim().into(),
            words: boxed::words_of(form.value("words"))?,
            windows: Windows::of(form.value("windows")).unwrap_or(b.windows),
            online: form.ticked("online"),
            sound: form.ticked("sound"),
            graphics: form.ticked("graphics"),
            around: form.ticked("around"),
            keeps: form.ticked("keeps"),
            ..b
        })
    }

    fn new_one(&self) -> Boxed {
        let file = self.chosen.clone();
        let name = file.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Boxed {
            id: String::new(),
            name,
            file,
            words: vec![],
            windows: if self.needs_x11 { Windows::X11 } else { Windows::Wayland },
            online: false,
            sound: false,
            graphics: false,
            around: false,
            keeps: true,
            reads: vec![],
            writes: vec![],
            unpacked: None,
        }
    }
}

/// One on each line.
fn folders(text: &str) -> Vec<PathBuf> {
    text.lines().map(str::trim).filter(|line| !line.is_empty()).map(PathBuf::from).collect()
}

fn on_lines(all: &[PathBuf]) -> String {
    all.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>().join("\n")
}

impl Tool for Boxes {
    type Act = Act;
    type Item = Boxed;
    type Seen = (Vec<Boxed>, bool, bool);

    fn page(pages: &mut Pages) -> &mut Sandboxes {
        &mut pages.boxed
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Sandboxes"),
            columns: vec![
                (tr!("Name"), Wide::Rest(150.0)),
                (tr!("Program"), Wide::Rest(220.0)),
                (tr!("What it may reach"), Wide::Rest(220.0)),
                (tr!("State"), Wide::Fixed(110.0)),
            ],
            lead: tr!(
                "Start a downloaded AppImage or program where it finds none of your files: it gets a home folder of its own, and only what you allow. That makes it much harder for a bad program to do harm, but it is no guarantee. Apps from Flathub have such a sandbox already."
            ),
            find: tr!("Find a sandbox"),
            buttons: vec![
                Button::always(Act::New, tr!("New…")).tip(tr!("Choose an AppImage, a program or a script")),
                Button::line(Act::Start, tr!("Start")),
                Button::line(Act::Listen, tr!("Start and listen")).tip(tr!("Shows what the program says. It ends with this app")),
                Button::line(Act::Stop, tr!("Stop")),
                Button::line(Act::Change, tr!("Change…")),
                Button::line(Act::Folder, tr!("Add a folder…")).tip(tr!("Lets the program see one of your folders")),
                Button::line(Act::Open, tr!("Open its home folder")),
                Button::line(Act::Menu, tr!("Add to the app menu")),
                Button::line(Act::NoMenu, tr!("Take out of the app menu")),
                Button::line(Act::Empty, tr!("Empty its home folder…")),
                Button::line(Act::Delete, tr!("Delete…")),
            ],
        }
    }

    fn read(&self) -> Read<Boxes> {
        Box::new(|work, _| {
            let pc = &work.pc;
            let all = boxed::load(pc)?;
            boxed::renew_menu(pc, &all);
            let missing = boxed::why_not(pc).map(|(what, how)| {
                let how = if pc.have(boxed::PROGRAM) { how } else { install_hint(work.system.pm, &[(Pm::None, "bubblewrap")]) };
                Missing { what, how }
            });
            let note = if all.is_empty() { tr!("There is no sandbox yet. \"New…\" makes one.") } else { String::new() };
            let (running, leaks) = (boxed::all_running(pc), boxed::leaks(pc));
            let things = all.iter().map(|b| line(pc, b, running.contains_key(&b.id), leaks)).collect();
            Ok(Found { things, note, missing, seen: (all, boxed::needs_x11(pc), leaks), ..Found::default() })
        })
    }

    fn took(&mut self, (all, needs_x11, leaks): (Vec<Boxed>, bool, bool)) {
        (self.all, self.needs_x11, self.leaks) = (all, needs_x11, leaks);
    }

    fn press(&mut self, act: Act, item: Option<&Boxed>, _list: &List<Boxes>, bridge: &mut Bridge) -> Next {
        if act == Act::New {
            bridge.pick_in(&tr!("The AppImage, program or script"), Wanted::File(&[]), DOWNLOADS, move |app, file| {
                let page = &mut app.pages.boxed;
                page.tool.chosen = file;
                let new = page.tool.new_one();
                let title = tr!("A sandbox for {file}", file = shown(&app.bridge.pc, &new.file));
                let note = tr!("What isn't ticked, the program can't reach. \"Change…\" and \"Add a folder…\" allow it more later.");
                let note = if page.tool.leaks { note + "\n" + &boxed::leak_words() } else { note };
                let form = Form::new(title, tr!("Make it"), page.tool.fields(&new)).note(note);
                page.fill(&app.bridge, act, form);
            });
            return Next::Nothing;
        }
        let Some(b) = item else { return Next::Nothing };
        let (id, name) = (b.id.clone(), b.name.clone());
        match act {
            Act::New => Next::Nothing,
            Act::Start => step(tr!("Start {name} in its sandbox", name), true, move |pc, emit, stopper| boxed::start(pc, &id, emit, stopper)).into(),
            Act::Listen => {
                let fix = step(tr!("Start {name} in its sandbox", name), true, move |pc, emit, stopper| boxed::listen(pc, &id, emit, stopper));
                // it can run for days, and what it says is nobody else's business
                Fix { record: String::new(), ..fix }.into()
            }
            Act::Stop => step(tr!("Stop {name}", name), false, move |pc, emit, _| boxed::stop(pc, &id, emit)).into(),
            Act::Change => {
                let mut all = self.fields(b);
                all.push(Field::text("reads", tr!("It may read these folders")).value(&on_lines(&b.reads)).hint(tr!("One on each line")).rows(2));
                all.push(
                    Field::text("writes", tr!("It may read and change these")).value(&on_lines(&b.writes)).hint(tr!("One on each line")).rows(2),
                );
                Next::Fill(Form::new(tr!("Change {name}", name), tr!("Save"), all).note(tr!("It counts from the next start on.")))
            }
            Act::Folder => {
                let (b, home) = (b.clone(), bridge.pc.home.clone());
                bridge.pick(&tr!("The folder that {name} may see", name), Wanted::Folder, &home, move |app, folder| {
                    let names = vec![(tr!("Only read it"), String::new()), (tr!("Read and change it"), "writes".into())];
                    let title = tr!("What may {name} do in {folder}?", name = b.name, folder = shown(&app.bridge.pc, &folder));
                    app.pages.boxed.tool.chosen = folder;
                    let form = Form::new(title, tr!("Save"), vec![Field::choice("how", tr!("It may"), names)]);
                    app.pages.boxed.fill_for(&app.bridge, act, form, (&b.id, b.clone()));
                });
                Next::Nothing
            }
            Act::Open => {
                bridge.open(boxed::home(&bridge.pc, &id));
                Next::Nothing
            }
            Act::Menu => {
                let b = b.clone();
                quick(tr!("Add {name} to the app menu", name), move |pc| boxed::add_to_menu(pc, &b)).into()
            }
            Act::NoMenu => quick(tr!("Take {name} out of the app menu", name), move |pc| boxed::take_from_menu(pc, &id)).into(),
            Act::Empty => {
                let note =
                    tr!("Everything that the program has saved is deleted for good: {path}", path = shown(&bridge.pc, &boxed::home(&bridge.pc, &id)))
                        + "\n"
                        + &tr!("The next time, it starts like new. Your own folders that it may see stay as they are.");
                Fix { free: false, grave: true, note, ..quick(tr!("Empty the home folder of {name}", name), move |pc| boxed::empty(pc, &id)) }.into()
            }
            Act::Delete => {
                let note = tr!(
                    "The sandbox is deleted for good, with everything that the program has saved there: {path}",
                    path = shown(&bridge.pc, &boxed::room(&bridge.pc, &id))
                ) + "\n"
                    + &tr!("The file {file} and your own folders that it may see stay as they are.", file = shown(&bridge.pc, &b.file));
                Fix { free: false, grave: true, note, ..quick(tr!("Delete the sandbox {name}", name), move |pc| boxed::forget(pc, &id)) }.into()
            }
        }
    }

    fn filled(&mut self, act: Act, item: Option<&Boxed>, form: &Form) -> Next {
        let others = self.all.clone();
        match (act, item) {
            (Act::New, _) => match Boxes::described(self.new_one(), form) {
                Err(why) => Next::Say(why),
                Ok(new) => keep(tr!("Make the sandbox {name}", name = new.name), None, new, others),
            },
            (Act::Change, Some(b)) => match Boxes::described(b.clone(), form) {
                Err(why) => Next::Say(why),
                Ok(new) => {
                    let new = Boxed { reads: folders(form.value("reads")), writes: folders(form.value("writes")), ..new };
                    keep(tr!("Change {name}", name = new.name), item, new, others)
                }
            },
            (Act::Folder, Some(b)) => {
                let (mut new, folder) = (b.clone(), self.chosen.clone());
                new.reads.retain(|path| *path != folder);
                new.writes.retain(|path| *path != folder);
                if form.value("how") == "writes" {
                    new.writes.push(folder)
                } else {
                    new.reads.push(folder)
                }
                keep(tr!("Change {name}", name = new.name), item, new, others)
            }
            _ => Next::Nothing,
        }
    }
}
