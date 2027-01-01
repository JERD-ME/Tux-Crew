// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Backups: copies of folders with rsync and rclone, and the way back.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crew::cleanup::shown;
use crew::copies::{self, Back, Backup, Gone, Place, Plan};
use crew::pc::{Pc, Stopper};
use crew::step::{Fix, Job, ended, job};
use crew::system::Pm;
use crew::text::{capital, date};
use crew::{schedule, tr, trn};

use super::Pages;
use crate::bridge::Bridge;
use crate::picker::Wanted;
use crate::run;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Missing, Next, Read, Shade, Thing, Tool, Wide, install_hint};

pub type Backups = ListPage<Copies>;

const DAY: f64 = 86400.0;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Drive,
    Computer,
    Cloud,
    Look,
    Run,
    All,
    Restore,
    Open,
    Change,
    Forget,
}

/// The programs that are there, and what rclone knows.
#[derive(Default)]
pub struct Tools {
    rsync: bool,
    rclone: bool,
    storages: Vec<String>,
    all: Vec<Backup>,
    pm: Option<Pm>,
}

#[derive(Default)]
pub struct Copies {
    tools: Tools,
    /// The folders that were chosen for a new one.
    from: PathBuf,
    to: PathBuf,
}

fn gone_words(gone: Gone) -> String {
    match gone {
        Gone::Kept => tr!("Keep the old ones in a folder beside the copy"),
        Gone::Stays => tr!("Leave deleted files in the copy, replace changed ones"),
        Gone::Follows => tr!("Delete and replace them, an exact copy"),
    }
}

fn line(pc: &Pc, b: &Backup) -> Thing<Copies> {
    let when = |at: f64| date(at, "%Y-%m-%d %H:%M");
    let (last, shade) = match (&b.last, b.good) {
        (Some(last), _) if last.partly => (tr!("without some files, {when}", when = when(last.at)), Shade::Warn),
        (Some(last), _) if !last.worked => (tr!("failed, {when}", when = when(last.at)), Shade::Fail),
        (_, Some(good)) => (when(good), if pc.now() - good > 30.0 * DAY { Shade::Warn } else { Shade::Plain }),
        _ => (tr!("never"), Shade::Warn),
    };
    let mut more = vec![
        tr!("{from}, copied to {to}", from = shown(pc, &b.from), to = b.place(pc)),
        tr!("Files that you change or delete: {what}", what = gone_words(b.gone)),
    ];
    if !b.skip.is_empty() {
        more.push(tr!("Left out: {names}", names = b.skip.join(", ")));
    }
    if b.no_caches {
        more.push(tr!("Caches and the Trash are left out."));
    }
    if let (Some(good), Some(last)) = (b.good, &b.last)
        && !last.worked
        && !last.partly
    {
        more.push(tr!("Last time that went well: {when}", when = when(good)));
    }
    let mut can = vec![Act::Look, Act::Run, Act::Restore, Act::Change, Act::Forget];
    if matches!(b.to, Place::Folder(_)) {
        can.push(Act::Open);
    }
    Thing::new(&b.id, [b.name.clone(), shown(pc, &b.from), b.place(pc), capital(&last)]).shade(shade).more(more.join("\n")).can(b.clone(), can)
}

/// A step of this page.
fn step(title: String, note: String, stop: Stopper, work: Job) -> Fix {
    Fix { record: "tool".into(), group: String::new(), stop: Some(stop), ..Fix::own("backup", title, note, work) }
}

/// What the comparison has found, and what has to be said about it in the question.
type Answer = (Plan, Vec<String>);

/// Asks rsync or rclone first, and says what would happen. `keep` gets the answer.
fn ask_first(b: &Backup, list: bool, keep: impl Fn(Answer) + Send + Sync + 'static) -> Fix {
    let stopper = Stopper::default();
    let (stop, b, title) = (stopper.clone(), b.clone(), tr!("Compare {name} with its copy", name = b.name));
    let work = job(move |pc, emit| {
        emit.line(&tr!("Comparing. With many files this takes a while."));
        match copies::plan(pc, &b, &stopper) {
            Err(_) if stopper.stopped() => ended::STOPPED,
            Err(why) => {
                emit.line(&why);
                ended::FAILED
            }
            Ok(plan) => {
                if list {
                    plan.lines.iter().for_each(|line| emit.line(line));
                    let more = (plan.new + plan.changed + plan.gone).saturating_sub(plan.lines.len());
                    if more > 0 {
                        emit.line(&trn!("and {n} more", "and {n} more", more));
                    }
                    if !plan.nothing() {
                        emit.line("");
                        emit.line(&tr!("+ is new, ~ has changed, - is gone here"));
                    }
                }
                emit.line(&plan.words(b.gone));
                if plan.nothing() || list {
                    copies::gaps(&plan).iter().for_each(|line| emit.line(line));
                }
                if plan.nothing() && !list {
                    copies::note_same(pc, &b, &plan);
                }
                let cautions = copies::cautions(pc, &b, &plan); // here, because a network drive that is gone answers late
                let code = if plan.nothing() && !plan.trouble.is_empty() { ended::PARTLY } else { ended::DONE };
                keep((plan, cautions));
                code
            }
        }
    });
    Fix { free: true, record: String::new(), ..step(title, String::new(), stop, work) }
}

fn make(pc: &Pc, b: &Backup, (plan, cautions): Answer) -> Fix {
    let mut note = vec![plan.words(b.gone), tr!("From {from} to {to}.", from = shown(pc, &b.from), to = b.place(pc))];
    let grave = !cautions.is_empty();
    note.extend(cautions);
    let stopper = Stopper::default();
    let (stop, title, b) = (stopper.clone(), tr!("Back up {name}", name = b.name), b.clone());
    let work: Job = Arc::new(move |pc, emit| copies::run(pc, &b, &plan, Some(plan.going()), emit, &stopper));
    Fix { grave, ..step(title, note.join("\n"), stop, work) }
}

/// Compares, and then asks whether to go on.
fn run_now(bridge: &mut Bridge, b: &Backup) {
    let answer: Arc<Mutex<Option<Answer>>> = Arc::default();
    let (kept, one) = (answer.clone(), b.clone());
    let compare = ask_first(b, false, move |said| *kept.lock().unwrap_or_else(|e| e.into_inner()) = Some(said));
    run::run_one_fix(bridge, &compare, move |app| {
        let said = answer.lock().unwrap_or_else(|e| e.into_inner()).take();
        match said.filter(|(plan, _)| !plan.nothing()) {
            Some(said) => app.bridge.later(move |app| {
                let fix = make(&app.bridge.pc, &one, said);
                app.pages.backups.run(&mut app.bridge, fix);
            }),
            None => app.pages.backups.reload(&mut app.bridge),
        }
    });
}

/// Compares all of them, and then asks once.
fn run_all_now(bridge: &mut Bridge) {
    let answer: Arc<Mutex<(Vec<String>, copies::Seen)>> = Arc::default();
    let (kept, stopper) = (answer.clone(), Stopper::default());
    let stop = stopper.clone();
    let work: Job = Arc::new(move |pc, emit| {
        emit.line(&tr!("Comparing. With many files this takes a while."));
        let (mut said, mut seen) = (Vec::<String>::new(), copies::Seen::new());
        let end = copies::look_at_all(pc, &mut seen, &mut said, &stopper);
        if end.code == ended::DONE {
            *kept.lock().unwrap_or_else(|e| e.into_inner()) = (said, seen);
        }
        end
    });
    let compare = Fix { free: true, record: String::new(), ..step(tr!("Compare the folders with their copies"), String::new(), stop, work) };
    run::run_one_fix(bridge, &compare, move |app| {
        let (said, seen) = std::mem::take(&mut *answer.lock().unwrap_or_else(|e| e.into_inner()));
        if let Some(all) = copies::step_after(&app.bridge.pc, Some(seen)).filter(|_| !said.is_empty()) {
            let note = format!("{}\n\n{}", said.join("\n"), tr!("What waits for you isn't touched."));
            let fix = Fix { record: "tool".into(), group: String::new(), grave: true, note, ..all };
            app.bridge.later(move |app| app.pages.backups.run(&mut app.bridge, fix));
        }
    });
}

fn back(pc: &Pc, b: &Backup, how: Back) -> Result<Fix, String> {
    if let Some(why) = copies::why_not_back(pc, b, how) {
        return Err(why);
    }
    let from = shown(pc, &b.from);
    let folder = copies::new_folder(pc, b, how);
    let new = shown(pc, &folder);
    let note = match how {
        Back::Beside => tr!("Everything in the copy comes into the new folder {new}. Nothing else changes.", new),
        Back::Missing => tr!("Only files that aren't in {from} any more come back. Nothing there is replaced.", from),
        Back::Replace => {
            tr!("Files in {from} become as they are in the copy. What is replaced goes into {new}. Files that aren't in the copy stay.", from, new)
        }
    };
    let stopper = Stopper::default();
    let (stop, title, b) = (stopper.clone(), tr!("Bring {name} back", name = b.name), b.clone());
    let work: Job = Arc::new(move |pc, emit| copies::restore(pc, &b, how, &folder, emit, &stopper));
    Ok(step(title, note, stop, work))
}

/// Where drives are mounted.
pub fn drives(pc: &Pc) -> PathBuf {
    let user = pc.home.file_name().map(PathBuf::from).unwrap_or_default();
    let places = [pc.path("/run/media").join(&user), pc.path("/media").join(&user), pc.path("/mnt")];
    places.into_iter().find(|p| p.is_dir()).unwrap_or(pc.home.clone())
}

pub fn no_storage() -> String {
    tr!(
        "rclone knows no storage yet. Type \"rclone config\" in a terminal: it asks for the kind of storage and signs you in. Then press \"Rescan\" here."
    )
}

impl Copies {
    fn hint(&self, tool: &str) -> String {
        let how = install_hint(self.tools.pm.unwrap_or(Pm::None), &[(Pm::None, tool)]);
        tr!("The program {tool} isn't installed. You get it with: {how}", tool, how)
    }

    /// Lets the user choose the folder, and shows the fields for the rest.
    fn choose(&self, bridge: &mut Bridge, act: Act) {
        let home = bridge.pc.home.clone();
        bridge.pick(&tr!("Save this folder"), Wanted::Folder, &home, move |app, from| {
            app.pages.backups.tool.from = from;
            if act != Act::Drive {
                return fields(app, act);
            }
            let start = drives(&app.bridge.pc);
            app.bridge.pick(&tr!("Put the copy into this folder"), Wanted::Folder, &start, move |app, to| {
                app.pages.backups.tool.to = to;
                fields(app, act);
            });
        });
    }

    fn common(b: &Backup) -> Vec<Field> {
        let names = [Gone::Kept, Gone::Stays, Gone::Follows].map(|gone| (gone_words(gone), gone.word().to_string())).to_vec();
        vec![
            Field::text("name", tr!("Name")).value(&b.name),
            Field::choice("gone", tr!("Files that you change or delete"), names).value(b.gone.word()),
            Field::text("skip", tr!("Leave out"))
                .value(&b.skip.join(", "))
                .hint(tr!("Names or folders in it, with commas between them, such as *.iso, node_modules")),
            Field::tick("caches", tr!("Leave out caches and the Trash")).value(if b.no_caches { "yes" } else { "" }),
        ]
    }

    /// The backup that these fields describe. The error says what isn't right.
    fn described(b: Backup, form: &Form) -> Result<Backup, String> {
        let gone = Gone::of(form.value("gone")).unwrap_or(b.gone);
        let skip = copies::skipped(form.value("skip"))?;
        Ok(Backup { name: form.value("name").trim().into(), gone, skip, no_caches: form.ticked("caches"), ..b })
    }

    fn backup(&self, to: Place) -> Backup {
        let from = self.from.clone();
        let name = from.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Backup {
            id: String::new(),
            name,
            from,
            to,
            gone: Gone::Kept,
            skip: vec![],
            no_caches: true,
            last: None,
            good: None,
            marked: false,
            through: false,
            clean: false,
            inside: vec![],
        }
    }
}

fn fields(app: &mut crate::app::App, act: Act) {
    let page = &mut app.pages.backups;
    let tool = &page.tool;
    let place = match act {
        Act::Computer => Place::Computer(String::new(), String::new()),
        Act::Cloud => Place::Cloud(String::new(), String::new()),
        _ => Place::Folder(tool.to.clone()),
    };
    let new = tool.backup(place);
    let mut all = Copies::common(&new);
    let title = match act {
        Act::Computer => {
            all.insert(1, Field::text("who", tr!("Computer")).hint(tr!("such as me@nas. It has to let you in with a key, without a password")));
            all.insert(2, Field::text("folder", tr!("Folder there")).hint(tr!("It has to be there already")));
            tr!("Copy {from} to another computer", from = shown(&app.bridge.pc, &new.from))
        }
        Act::Cloud => {
            let storages = tool.tools.storages.iter().map(|name| (name.clone(), name.clone())).collect();
            all.insert(1, Field::choice("who", tr!("Storage"), storages));
            all.insert(2, Field::text("folder", tr!("Folder there")).value("backup"));
            tr!("Copy {from} to a cloud storage", from = shown(&app.bridge.pc, &new.from))
        }
        _ => tr!("Copy {from} to {to}", from = shown(&app.bridge.pc, &new.from), to = new.place(&app.bridge.pc)),
    };
    page.fill(&app.bridge, act, Form::new(title, tr!("Add it to the list"), all));
}

/// A change of the list: nothing is copied by it.
fn keep(title: String, change: impl Fn(&Pc) -> Result<(), String> + Send + Sync + 'static) -> Fix {
    let work = job(move |pc, emit| match change(pc) {
        Ok(()) => ended::DONE,
        Err(why) => {
            emit.line(&why);
            ended::FAILED
        }
    });
    Fix { free: true, stop: None, record: String::new(), ..step(title, String::new(), Stopper::default(), work) }
}

impl Tool for Copies {
    type Act = Act;
    type Item = Backup;
    type Seen = Tools;

    fn page(pages: &mut Pages) -> &mut Backups {
        &mut pages.backups
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Backups"),
            columns: vec![
                (tr!("Name"), Wide::Rest(150.0)),
                (tr!("Folder"), Wide::Rest(200.0)),
                (tr!("Where to"), Wide::Rest(260.0)),
                (tr!("Last time"), Wide::Fixed(170.0)),
            ],
            lead: tr!(
                "Copies of your folders on another drive, another computer or in a cloud storage, as normal files. The page Schedule can make them by itself. Saves of games have a view of their own on the page Gaming."
            ),
            find: tr!("Find a backup"),
            buttons: vec![
                Button::always(Act::Drive, tr!("New, to a drive…")),
                Button::always(Act::Computer, tr!("New, to a computer…")).tip(tr!("Through SSH, such as a NAS")),
                Button::always(Act::Cloud, tr!("New, to a cloud…")).tip(tr!("Every storage that rclone knows")),
                Button::line(Act::Run, tr!("Back up now…")),
                Button::line(Act::Look, tr!("What would change?")),
                Button::line(Act::Restore, tr!("Bring files back…")),
                Button::line(Act::Open, tr!("Open the copy")),
                Button::line(Act::Change, tr!("Change…")),
                Button::line(Act::Forget, tr!("Take off the list…")),
                Button::sometimes(Act::All, tr!("Back up all…")),
            ],
        }
    }

    fn read(&self) -> Read<Copies> {
        Box::new(|work, _| {
            let pc = &work.pc;
            let all = copies::load(pc)?;
            let (rsync, rclone) = (pc.have("rsync"), pc.have("rclone"));
            let pm = work.system.pm;
            let missing = (!rsync && !rclone).then(|| Missing {
                what: tr!("Backups are made by the program rsync, or rclone for cloud storages. Neither is installed."),
                how: install_hint(pm, &[(Pm::None, "rsync")]),
            });
            let note = if all.is_empty() { tr!("There is no backup yet. The buttons below make one.") } else { String::new() };
            let things = all.iter().map(|b| line(pc, b)).collect();
            let can = if all.len() > 1 { vec![Act::All] } else { vec![] };
            let storages = if rclone { copies::storages(pc) } else { vec![] };
            Ok(Found { things, note, missing, can, seen: Tools { rsync, rclone, storages, all, pm: Some(pm) }, ..Found::default() })
        })
    }

    fn took(&mut self, seen: Tools) {
        self.tools = seen;
    }

    fn press(&mut self, act: Act, item: Option<&Backup>, _list: &List<Copies>, bridge: &mut Bridge) -> Next {
        match (act, item) {
            (Act::Drive | Act::Computer, _) if !self.tools.rsync => return Next::Say(self.hint("rsync")),
            (Act::Cloud, _) if !self.tools.rclone => return Next::Say(self.hint("rclone")),
            (Act::Cloud, _) if self.tools.storages.is_empty() => return Next::Say(no_storage()),
            (Act::Drive | Act::Computer | Act::Cloud, _) => self.choose(bridge, act),
            (Act::Look, Some(b)) => return ask_first(b, true, |_| {}).into(),
            (Act::Run, Some(b)) => run_now(bridge, b),
            (Act::All, _) => {
                run_all_now(bridge);
            }
            (Act::Restore, Some(b)) => {
                let names = vec![
                    (tr!("Into a new folder"), "beside".to_string()),
                    (tr!("Into the old place, only what is missing there"), "missing".into()),
                    (tr!("Into the old place, and replace what is different"), "replace".into()),
                ];
                let form = Form::new(tr!("Bring {name} back", name = b.name), tr!("Go on"), vec![Field::choice("how", tr!("Where to"), names)]);
                return Next::Fill(form);
            }
            (Act::Open, Some(b)) => {
                if let Place::Folder(to) = &b.to {
                    // a drive in the network that doesn't answer can hold this up for minutes
                    let copy = to.join(b.leaf());
                    bridge.aside(
                        move |_| copy.is_dir().then_some(copy),
                        |app, there| match there {
                            Ok(Some(copy)) => app.bridge.open(copy),
                            _ => app.pages.backups.say(tr!("There is no copy yet, or its drive isn't connected.")),
                        },
                    );
                }
            }
            (Act::Change, Some(b)) => return Next::Fill(Form::new(tr!("Change {name}", name = b.name), tr!("Save"), Copies::common(b))),
            (Act::Forget, Some(b)) => {
                let (id, title) = (b.id.clone(), tr!("Take {name} off the list", name = b.name));
                let note = tr!("It isn't made any more. The copy stays where it is: {place}", place = b.place(&bridge.pc));
                return Fix { free: false, note, ..keep(title, move |pc| copies::forget(pc, &id)) }.into();
            }
            _ => {}
        }
        Next::Nothing
    }

    fn filled(&mut self, act: Act, item: Option<&Backup>, form: &Form) -> Next {
        let old = match (act, item) {
            (Act::Restore, Some(b)) => {
                let how = match form.value("how") {
                    "missing" => Back::Missing,
                    "replace" => Back::Replace,
                    _ => Back::Beside,
                };
                let b = b.clone();
                return Next::Later(Box::new(move |pc| back(pc, &b, how)));
            }
            (Act::Change, Some(b)) => b.clone(),
            (Act::Computer, _) => self.backup(Place::Computer(form.value("who").trim().into(), form.value("folder").trim().into())),
            (Act::Cloud, _) => self.backup(Place::Cloud(form.value("who").into(), form.value("folder").trim().into())),
            (Act::Drive, _) => self.backup(Place::Folder(self.to.clone())),
            _ => return Next::Nothing,
        };
        let new = match Copies::described(old, form) {
            Err(why) => return Next::Say(why),
            Ok(new) => new,
        };
        let others = self.tools.all.clone();
        let was = item.filter(|_| act == Act::Change).map(|b| b.gone);
        // it looks at the folders of all of them, and one can be on a drive in the network that doesn't answer
        Next::Later(Box::new(move |pc| {
            if let Some(why) = new.problem(&others, crew::saves::place(pc).as_deref()).or_else(|| crew::sealed::in_the_way(pc, &new)) {
                return Err(why);
            }
            let title = if new.id.is_empty() { tr!("Add {name}", name = new.name) } else { tr!("Change {name}", name = new.name) };
            // nobody is asked before a scheduled run, so this is the moment for it
            let alone = new.gone == Gone::Follows && was != Some(Gone::Follows) && schedule::my_plan(pc).often.contains_key(copies::STEP);
            let fix = keep(title, move |pc| {
                if !new.id.is_empty() {
                    return copies::change(pc, &new);
                }
                copies::add(pc, Backup { id: format!("{:x}", (pc.now() * 1000.0) as u64), ..new.clone() })
            });
            if !alone {
                return Ok(fix);
            }
            let note = tr!(
                "Your backups are on the schedule. So what you change or delete in this folder is replaced or deleted in the copy too, for good and without another question."
            );
            Ok(Fix { free: false, grave: true, note, ..fix })
        }))
    }
}
