// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Encrypted backups, a view of the page Backups: restic keeps versions of folders that nobody can read without the password, and the app can try
//! out whether they come back.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crew::cleanup::shown;
use crew::copies::{self, Place};
use crew::encrypt::agreed;
use crew::pc::{Emit, Pc, Stopper};
use crew::sealed::{self, Keep, Sealed, Version};
use crew::secret::Secret;
use crew::step::{Ended, Fix, ended};
use crew::system::Pm;
use crew::text::{capital, date};
use crew::{tr, trn};

use super::Pages;
use crate::app::App;
use crate::bridge::Bridge;
use crate::picker::Wanted;
use crate::run;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Missing, Next, Read, Shade, Thing, Tool, Wide, install_hint};

pub type EncryptedBackups = ListPage<Safes>;

const DAY: f64 = 86400.0;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Drive,
    Computer,
    Cloud,
    Run,
    Try,
    Restore,
    Find,
    Open,
    Folder,
    Change,
    Forget,
}

/// The programs that are there, and what rclone knows.
#[derive(Default)]
pub struct Tools {
    restic: bool,
    rclone: bool,
    storages: Vec<String>,
    all: Vec<Sealed>,
    /// Those whose password is remembered.
    known: Vec<String>,
    pm: Option<Pm>,
}

/// The passwords that were typed since the app was started, by the backup. None: the one that is remembered was refused.
type Typed = Arc<Mutex<HashMap<String, Option<Secret>>>>;

#[derive(Default)]
pub struct Safes {
    tools: Tools,
    /// The folders that were chosen for a new one.
    from: PathBuf,
    to: PathBuf,
    typed: Typed,
    /// What the fields for bringing something back are about.
    back: Option<(Sealed, Vec<Version>)>,
}

fn line(pc: &Pc, b: &Sealed, known: bool) -> Thing<Safes> {
    let when = |at: f64| date(at, "%Y-%m-%d %H:%M");
    let (last, mut shade) = match (&b.last, b.good) {
        (Some(last), _) if last.partly => (tr!("without some files, {when}", when = when(last.at)), Shade::Warn),
        (Some(last), _) if !last.worked => (tr!("failed, {when}", when = when(last.at)), Shade::Fail),
        (_, Some(good)) => (when(good), if pc.now() - good > 30.0 * DAY { Shade::Warn } else { Shade::Plain }),
        _ => (tr!("never"), Shade::Warn),
    };
    let tried = match &b.tried {
        Some(one) if one.worked => when(one.at),
        Some(one) if one.partly => {
            shade = if shade == Shade::Fail { shade } else { Shade::Warn };
            tr!("some files differ, {when}", when = when(one.at))
        }
        Some(one) => {
            shade = Shade::Fail;
            tr!("failed, {when}", when = when(one.at))
        }
        None => tr!("never"),
    };
    let mut more =
        vec![tr!("{from}, saved to {to}", from = b.folders(pc), to = b.place(pc)), tr!("Versions that stay: {which}", which = b.keep.words())];
    if !b.skip.is_empty() {
        more.push(tr!("Left out: {names}", names = b.skip.join(", ")));
    }
    if b.no_caches {
        more.push(tr!("Caches and the Trash are left out."));
    }
    more.push(if known {
        tr!("Its password is remembered on this PC, so the schedule can make it, too.")
    } else {
        tr!("Its password isn't remembered on this PC, so the schedule can't make it.")
    });
    if !matches!(b.to, Place::Folder(_)) {
        more.push(tr!("The place, as restic itself wants to have it: {address}", address = b.address()));
    }
    if b.good.is_some() && b.tried.is_none() {
        more.push(tr!("Nobody has tried yet whether files come back. \"Can it be restored?…\" does that."));
    }
    let mut can = vec![Act::Run, Act::Try, Act::Restore, Act::Find, Act::Folder, Act::Change, Act::Forget];
    if matches!(b.to, Place::Folder(_)) {
        can.push(Act::Open);
    }
    Thing::new(&b.id, [b.name.clone(), b.folders(pc), b.place(pc), capital(&last), capital(&tried)])
        .shade(shade)
        .more(more.join("\n"))
        .can(b.clone(), can)
}

/// A step of this page. It can be stopped.
fn step(title: String, note: String, work: impl Fn(&Pc, &mut dyn Emit, &Stopper) -> Ended + Send + Sync + 'static) -> Fix {
    let stopper = Stopper::default();
    let stop = Some(stopper.clone());
    let work = Arc::new(move |pc: &Pc, emit: &mut dyn Emit| work(pc, emit, &stopper));
    Fix { record: "tool".into(), group: String::new(), stop, ..Fix::own("backup", title, note, work) }
}

/// A change of the list: nothing is saved by it.
fn keep(title: String, change: impl Fn(&Pc) -> Result<(), String> + Send + Sync + 'static) -> Fix {
    let fix = step(title, String::new(), move |pc, emit, _| match change(pc) {
        Ok(()) => ended::DONE.into(),
        Err(why) => {
            emit.line(&why);
            ended::FAILED.into()
        }
    });
    Fix { free: true, stop: None, record: String::new(), ..fix }
}

/// Does something with a backup that needs its password. After a wrong one, the next button asks for it. What is remembered on this PC stays: with a
/// failing drive, or another one at the same place, restic says the same about the right one.
fn unlocked(
    title: String,
    b: &Sealed,
    (typed, password): (Typed, Secret),
    work: impl Fn(&Pc, &Sealed, &Secret, &mut dyn Emit, &Stopper) -> Ended + Send + Sync + 'static,
) -> Fix {
    let b = b.clone();
    step(title, String::new(), move |pc, emit, stopper| {
        let end = work(pc, &b, &password, emit, stopper);
        if end.code == ended::LOCKED {
            typed.lock().unwrap_or_else(|e| e.into_inner()).insert(b.id.clone(), None);
        }
        end
    })
}

/// The fields that ask for the password of one that is there.
/// refused: there is one that is remembered, and it was the wrong one.
fn ask(b: &Sealed, refused: bool) -> Form {
    let note = if refused {
        tr!("The one that is remembered on this PC didn't open it. Is the right drive connected? Under \"Change…\", another one can be remembered.")
    } else {
        tr!("The app keeps it until you close it. Under \"Change…\", it can be remembered on this PC.")
    };
    Form::new(tr!("The password of {name}", name = b.name), tr!("Go on"), vec![Field::secret("password", tr!("Password"))]).note(note)
}

fn write_it_down() -> String {
    tr!("Write the password down and keep it away from this PC. Without it, nobody can open the backup any more, not even you.")
}

impl Safes {
    fn hint(&self, tool: &str) -> String {
        let how = install_hint(self.tools.pm.unwrap_or(Pm::None), &[(Pm::None, tool)]);
        tr!("The program {tool} isn't installed. You get it with: {how}", tool, how)
    }

    /// The password, if somebody has typed it or has it remembered.
    fn password(&self, pc: &Pc, id: &str) -> Option<Secret> {
        let typed = self.typed.lock().unwrap_or_else(|e| e.into_inner()).get(id).cloned();
        typed.unwrap_or_else(|| sealed::remembered(pc, id))
    }

    fn ask(&self, b: &Sealed) -> Form {
        ask(b, self.tools.known.contains(&b.id))
    }

    /// As after a new start of the app. For tests.
    pub fn forget_typed(&self) {
        self.typed.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// Lets the user choose the folder, and shows the fields for the rest.
    fn choose(&self, bridge: &mut Bridge, act: Act) {
        let home = bridge.pc.home.clone();
        bridge.pick(&tr!("Save this folder"), Wanted::Folder, &home, move |app, from| {
            app.pages.sealed.tool.from = from;
            if act != Act::Drive {
                return fields(app, act);
            }
            let start = super::backups::drives(&app.bridge.pc);
            app.bridge.pick(&tr!("Put the encrypted backup into this folder"), Wanted::Folder, &start, move |app, to| {
                app.pages.sealed.tool.to = sealed::in_folder(&to);
                fields(app, act);
            });
        });
    }

    fn common(b: &Sealed) -> Vec<Field> {
        let names = Keep::ALL.iter().map(|(keep, word)| (keep.words(), word.to_string())).collect();
        vec![
            Field::text("name", tr!("Name")).value(&b.name),
            Field::choice("keep", tr!("Versions that stay"), names).value(b.keep.word()),
            Field::text("skip", tr!("Leave out"))
                .value(&b.skip.join(", "))
                .hint(tr!("Names or folders in it, with commas between them, such as *.iso, node_modules")),
            Field::tick("caches", tr!("Leave out caches and the Trash")).value(if b.no_caches { "yes" } else { "" }),
        ]
    }

    fn remembering(known: bool) -> Field {
        let names = vec![
            (tr!("Ask me for the password"), String::new()),
            (tr!("Remember the password on this PC, so the schedule can use it"), "yes".into()),
        ];
        Field::choice("keep-password", tr!("Next time"), names).value(if known { "yes" } else { "" })
    }

    /// The backup that these fields describe. The error says what isn't right.
    fn described(b: Sealed, form: &Form) -> Result<Sealed, String> {
        let keep = Keep::of(form.value("keep")).unwrap_or(b.keep);
        let skip = copies::skipped(form.value("skip"))?;
        Ok(Sealed { name: form.value("name").trim().into(), keep, skip, no_caches: form.ticked("caches"), ..b })
    }

    fn backup(&self, to: Place) -> Sealed {
        let from = self.from.clone();
        let name = from.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Sealed {
            id: String::new(),
            name,
            from: vec![from],
            to,
            skip: vec![],
            no_caches: true,
            keep: Keep::Long,
            last: None,
            good: None,
            tried: None,
            tidied: 0.0,
            inside: vec![],
        }
    }

    /// What a button does once the password is known.
    fn go_on(&mut self, bridge: &mut Bridge, act: Act, b: &Sealed, password: Secret) -> Next {
        let key = (self.typed.clone(), password);
        match act {
            Act::Run => {
                let mut note = vec![tr!("From {from} to {to}.", from = b.folders(&bridge.pc), to = b.place(&bridge.pc))];
                note.push(tr!("Only what is new or has changed is saved, as a new version."));
                if b.keep != Keep::All {
                    note.push(tr!("Older versions are deleted, except for these: {which}.", which = b.keep.words()));
                }
                let fix = unlocked(tr!("Back up {name}", name = b.name), b, key, sealed::run);
                Fix { note: note.join("\n"), ..fix }.into()
            }
            Act::Restore => {
                read_versions(bridge, b, key);
                Next::Nothing
            }
            Act::Find => Next::Fill(Form::new(
                tr!("Find a file in {name}", name = b.name),
                tr!("Find"),
                vec![Field::text("name", tr!("Name")).hint(tr!("A part of it is enough, such as letter or *.jpg"))],
            )),
            Act::Try => {
                let names = vec![
                    (tr!("Look through its lists, and bring some files back"), String::new()),
                    (tr!("Read every byte of it, and bring some files back"), "all".to_string()),
                ];
                let note = tr!(
                    "The files that come back are compared with the ones here, and then deleted again. To read every byte takes as long as the first backup did, and a cloud sends all of it."
                );
                let form =
                    Form::new(tr!("Can {name} be restored?", name = b.name), tr!("Try it"), vec![Field::choice("how", tr!("How much"), names)]);
                Next::Fill(form.note(note))
            }
            _ => Next::Nothing,
        }
    }
}

/// Asks for the versions, and then for what has to come back.
fn read_versions(bridge: &mut Bridge, b: &Sealed, key: (Typed, Secret)) {
    let found: Arc<Mutex<Option<Vec<Version>>>> = Arc::default();
    let (kept, one) = (found.clone(), b.clone());
    let fix = unlocked(tr!("Read the versions of {name}", name = b.name), b, key, move |pc, b, password, emit, stopper| {
        match sealed::versions(pc, b, password, emit, stopper) {
            Err(end) => end,
            Ok(all) => {
                let words = trn!("{n} version", "{n} versions", all.len());
                *kept.lock().unwrap_or_else(|e| e.into_inner()) = Some(all);
                Ended::with(ended::DONE, words)
            }
        }
    });
    run::run_one_fix(bridge, &Fix { free: true, record: String::new(), ..fix }, move |app| {
        let Some(all) = found.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
        let page = &mut app.pages.sealed;
        if all.is_empty() {
            return page.say(tr!("There is no version yet. \"Back up now…\" makes the first one."));
        }
        let names = all.iter().map(|version| (version.words(), version.id.clone())).collect();
        let form = Form::new(
            tr!("Bring files of {name} back", name = one.name),
            tr!("Go on"),
            vec![
                Field::choice("version", tr!("Version"), names),
                Field::text("only", tr!("Only this file or folder"))
                    .hint(tr!("Empty: everything. Or a name such as letter.odt or *.jpg, or a whole path")),
            ],
        );
        page.fill(&app.bridge, Act::Restore, form);
        app.pages.sealed.tool.back = Some((one, all));
    });
}

fn fields(app: &mut App, act: Act) {
    let page = &mut app.pages.sealed;
    let tool = &page.tool;
    let place = match act {
        Act::Computer => Place::Computer(String::new(), String::new()),
        Act::Cloud => Place::Cloud(String::new(), String::new()),
        _ => Place::Folder(tool.to.clone()),
    };
    let new = tool.backup(place);
    let mut all = Safes::common(&new);
    let from = shown(&app.bridge.pc, &tool.from);
    let title = match act {
        Act::Computer => {
            all.insert(1, Field::text("who", tr!("Computer")).hint(tr!("such as me@nas. It has to let you in with a key, without a password")));
            all.insert(2, Field::text("folder", tr!("Folder there")).value("encrypted-backup").hint(tr!("It is made if it isn't there")));
            tr!("Save {from} encrypted to another computer", from)
        }
        Act::Cloud => {
            let storages = tool.tools.storages.iter().map(|name| (name.clone(), name.clone())).collect();
            all.insert(1, Field::choice("who", tr!("Storage"), storages));
            all.insert(2, Field::text("folder", tr!("Folder there")).value("encrypted-backup"));
            tr!("Save {from} encrypted to a cloud storage", from)
        }
        _ => tr!("Save {from} encrypted to {to}", from, to = new.place(&app.bridge.pc)),
    };
    all.extend([
        Field::secret("password", tr!("Password")).below(),
        Field::secret("again", tr!("The same once more")),
        Safes::remembering(false).below(),
    ]);
    let note = tr!(
        "{write} If there is an encrypted backup at that place already, its password opens it, and its versions can be brought back.",
        write = write_it_down()
    );
    page.fill(&app.bridge, act, Form::new(title, tr!("Make it…"), all).note(note));
}

impl Tool for Safes {
    type Act = Act;
    type Item = Sealed;
    type Seen = Tools;

    fn page(pages: &mut Pages) -> &mut EncryptedBackups {
        &mut pages.sealed
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Encrypted backups"),
            columns: vec![
                (tr!("Name"), Wide::Rest(130.0)),
                (tr!("Folders"), Wide::Rest(180.0)),
                (tr!("Where to"), Wide::Rest(220.0)),
                (tr!("Last time"), Wide::Fixed(170.0)),
                (tr!("Tried out"), Wide::Fixed(150.0)),
            ],
            lead: tr!(
                "Versions of your folders on another drive, another computer or in a cloud storage that nobody can read without the password. What is the same is only saved once. The page Schedule can make them by itself."
            ),
            find: tr!("Find a backup"),
            buttons: vec![
                Button::always(Act::Drive, tr!("New, to a drive…")),
                Button::always(Act::Computer, tr!("New, to a computer…")).tip(tr!("Through SSH, such as a NAS")),
                Button::always(Act::Cloud, tr!("New, to a cloud…")).tip(tr!("Every storage that rclone knows")),
                Button::line(Act::Run, tr!("Back up now…")),
                Button::line(Act::Try, tr!("Can it be restored?…")).tip(tr!("Brings some files back and compares them with the ones here")),
                Button::line(Act::Restore, tr!("Bring files back…")),
                Button::line(Act::Find, tr!("Find a file…")).tip(tr!("Says which versions have it")),
                Button::line(Act::Folder, tr!("Add a folder…")),
                Button::line(Act::Open, tr!("Open its folder")),
                Button::line(Act::Change, tr!("Change…")),
                Button::line(Act::Forget, tr!("Take off the list…")),
            ],
        }
    }

    fn read(&self) -> Read<Safes> {
        Box::new(|work, _| {
            let pc = &work.pc;
            let all = sealed::load(pc)?;
            let (restic, rclone) = (pc.have("restic"), pc.have("rclone"));
            let pm = work.system.pm;
            let missing = (!restic).then(|| Missing {
                what: tr!("Encrypted backups are made by the program restic. It isn't installed."),
                how: install_hint(pm, &[(Pm::None, "restic")]),
            });
            let note = match sealed::no_passwords(pc) {
                _ if all.is_empty() => tr!("There is no encrypted backup yet. The buttons below make one."),
                why => why.as_deref().map(capital).unwrap_or_default(),
            };
            let known: Vec<String> = all.iter().filter(|b| sealed::remembered(pc, &b.id).is_some()).map(|b| b.id.clone()).collect();
            let things = all.iter().map(|b| line(pc, b, known.contains(&b.id))).collect();
            let storages = if restic && rclone { copies::storages(pc) } else { vec![] };
            Ok(Found { things, note, missing, seen: Tools { restic, rclone, storages, all, known, pm: Some(pm) }, ..Found::default() })
        })
    }

    fn took(&mut self, seen: Tools) {
        self.tools = seen;
    }

    fn press(&mut self, act: Act, item: Option<&Sealed>, _list: &List<Safes>, bridge: &mut Bridge) -> Next {
        match (act, item) {
            (Act::Drive | Act::Computer | Act::Cloud, _) if !self.tools.restic => return Next::Say(self.hint("restic")),
            (Act::Cloud, _) if !self.tools.rclone => return Next::Say(self.hint("rclone")),
            (Act::Cloud, _) if self.tools.storages.is_empty() => return Next::Say(super::backups::no_storage()),
            (Act::Drive | Act::Computer | Act::Cloud, _) => self.choose(bridge, act),
            (Act::Run | Act::Try | Act::Restore | Act::Find, Some(b)) => {
                return match self.password(&bridge.pc, &b.id) {
                    Some(password) => self.go_on(bridge, act, b, password),
                    None => Next::Fill(self.ask(b)),
                };
            }
            (Act::Open, Some(b)) => {
                if let Place::Folder(to) = b.to.clone() {
                    // a drive in the network that doesn't answer can hold this up for minutes
                    bridge.aside(
                        move |_| to.is_dir().then_some(to),
                        |app, there| match there {
                            Ok(Some(folder)) => app.bridge.open(folder),
                            _ => app.pages.sealed.say(tr!("Its folder isn't there. Is the drive connected?")),
                        },
                    );
                }
            }
            (Act::Folder, Some(b)) => {
                let (b, start) = (b.clone(), bridge.pc.home.clone());
                bridge.pick(&tr!("Save this folder, too"), Wanted::Folder, &start, move |app, from| {
                    let (others, title) = (
                        app.pages.sealed.tool.tools.all.clone(),
                        tr!("Save {from} in {name}, too", from = shown(&app.bridge.pc, &from), name = b.name),
                    );
                    let mut new = b;
                    if !new.from.contains(&from) {
                        new.from.push(from);
                    }
                    app.pages.sealed.go(&mut app.bridge, changed(title, new, others, None));
                });
            }
            (Act::Change, Some(b)) => {
                let known = self.tools.known.contains(&b.id);
                let mut all = Safes::common(b);
                let folders: Vec<_> = b.from.iter().map(|path| path.to_string_lossy()).collect();
                all.push(Field::text("from", tr!("Folders")).value(&folders.join("\n")).hint(tr!("One on each line")).rows(3));
                all.push(Safes::remembering(known).below());
                let word = Field::secret("password", tr!("The password")).only_if("keep-password", "yes");
                all.push(if known { word.hint(tr!("Empty: the one that is remembered stays")) } else { word });
                return Next::Fill(Form::new(tr!("Change {name}", name = b.name), tr!("Save"), all));
            }
            (Act::Forget, Some(b)) => {
                let (id, title) = (b.id.clone(), tr!("Take {name} off the list", name = b.name));
                let mut note = tr!("It isn't made any more. The backup stays where it is: {place}", place = b.place(&bridge.pc))
                    + "\n"
                    + &tr!("If you add this place again later, the versions that are there now count as those of another PC and stay for good.");
                if self.tools.known.contains(&b.id) {
                    note += &format!("\n{}", tr!("The app forgets its password, and only you know it then."));
                }
                return Fix { free: false, note, ..keep(title, move |pc| sealed::forget(pc, &id)) }.into();
            }
            _ => {}
        }
        Next::Nothing
    }

    fn filled(&mut self, act: Act, item: Option<&Sealed>, form: &Form) -> Next {
        let word = form.secret("password");
        match (act, item) {
            (Act::Restore, None) => {
                let Some((b, all)) = &self.back else { return Next::Nothing };
                let Some(version) = all.iter().find(|one| one.id == form.value("version")).cloned() else { return Next::Nothing };
                let (b, only, typed) = (b.clone(), form.value("only").trim().to_string(), self.typed.clone());
                Next::Do(Box::new(move |app| {
                    let pc = &app.bridge.pc;
                    let Some(password) = app.pages.sealed.tool.password(pc, &b.id) else { return };
                    let folder = sealed::new_folder(pc, &b);
                    let what = if only.is_empty() { tr!("Everything in this version") } else { only.clone() };
                    let note = tr!("{what} comes into the new folder {new}. Nothing else changes.", what, new = shown(pc, &folder))
                        + &format!("\n{}", tr!("Version: {version}", version = version.words()));
                    let fix =
                        unlocked(tr!("Bring files of {name} back", name = b.name), &b, (typed, password), move |pc, b, password, emit, stopper| {
                            sealed::restore(pc, b, password, &version, &only, &folder, emit, stopper)
                        });
                    app.pages.sealed.run(&mut app.bridge, Fix { note, ..fix });
                }))
            }
            // the password was asked for, and now what the button was for
            (Act::Run | Act::Restore, Some(b)) => self.opened(act, b, word),
            (Act::Try | Act::Find, Some(b)) if form.asks("password") => self.opened(act, b, word),
            (Act::Try | Act::Find, Some(b)) => {
                let (b, all, name, typed) = (b.clone(), form.value("how") == "all", form.value("name").trim().to_string(), self.typed.clone());
                if act == Act::Find && name.is_empty() {
                    return Next::Say(tr!("Write a name, or a part of it."));
                }
                Next::Do(Box::new(move |app| {
                    let Some(password) = app.pages.sealed.tool.password(&app.bridge.pc, &b.id) else {
                        let form = app.pages.sealed.tool.ask(&b);
                        return app.pages.sealed.fill_for(&app.bridge, act, form, (&b.id, b.clone()));
                    };
                    let key = (typed, password);
                    let fix = if act == Act::Try {
                        unlocked(tr!("Try whether {name} can be restored", name = b.name), &b, key, move |pc, b, password, emit, stopper| {
                            sealed::try_it(pc, b, password, all, emit, stopper)
                        })
                    } else {
                        unlocked(tr!("Find \"{what}\" in {name}", what = name, name = b.name), &b, key, move |pc, b, password, emit, stopper| {
                            sealed::find(pc, b, password, &name, emit, stopper)
                        })
                    };
                    // names of files in an encrypted backup have no place in a log that everybody can read
                    app.pages.sealed.run(&mut app.bridge, Fix { free: true, record: String::new(), ..fix });
                }))
            }
            (Act::Change, Some(b)) => {
                let new = match Safes::described(b.clone(), form) {
                    Err(why) => return Next::Say(why),
                    Ok(new) => new,
                };
                let from = form.value("from").lines().map(str::trim).filter(|line| !line.is_empty()).map(PathBuf::from).collect();
                let known = self.tools.known.contains(&b.id);
                let password = match (form.value("keep-password"), known) {
                    ("yes", false) if word.is_empty() => return Next::Say(tr!("Type the password first.")),
                    ("yes", _) if !word.is_empty() => Some(Some(word)),
                    ("", true) => Some(None),
                    _ => None,
                };
                changed(
                    tr!("Change {name}", name = new.name),
                    Sealed { from, ..new },
                    self.tools.all.clone(),
                    password.map(|word| (word, self.typed.clone())),
                )
            }
            (Act::Drive | Act::Computer | Act::Cloud, _) => {
                let place = match act {
                    Act::Computer => Place::Computer(form.value("who").trim().into(), form.value("folder").trim().into()),
                    Act::Cloud => Place::Cloud(form.value("who").into(), form.value("folder").trim().into()),
                    _ => Place::Folder(self.to.clone()),
                };
                let new = match agreed(&word, &form.secret("again")).and_then(|()| Safes::described(self.backup(place), form)) {
                    Err(why) => return Next::Say(why),
                    Ok(new) => new,
                };
                made(new, self.tools.all.clone(), word, form.value("keep-password") == "yes", self.typed.clone())
            }
            _ => Next::Nothing,
        }
    }
}

impl Safes {
    /// The password was typed.
    fn opened(&mut self, act: Act, b: &Sealed, word: Secret) -> Next {
        if word.is_empty() {
            return Next::Say(tr!("Type the password first."));
        }
        self.typed.lock().unwrap_or_else(|e| e.into_inner()).insert(b.id.clone(), Some(word.clone()));
        let b = b.clone();
        Next::Do(Box::new(move |app| {
            app.pages.sealed.close(&app.bridge);
            match app.pages.sealed.tool.go_on(&mut app.bridge, act, &b, word) {
                Next::Fill(form) => app.pages.sealed.fill_for(&app.bridge, act, form, (&b.id, b.clone())),
                next => app.pages.sealed.go(&mut app.bridge, next),
            }
        }))
    }
}

/// The step that makes a new one, or says why it can't be made.
fn made(new: Sealed, others: Vec<Sealed>, word: Secret, keep_password: bool, typed: Typed) -> Next {
    // it looks at the folders of all of them, and one can be on a drive in the network that doesn't answer
    Next::Later(Box::new(move |pc| {
        if let Some(why) = new.problem(&others, &copies::load(pc)?) {
            return Err(why);
        }
        let new = Sealed { id: format!("{:x}", (pc.now() * 1000.0) as u64), ..new };
        let place = tr!("From {from} to {to}.", from = new.folders(pc), to = new.place(pc));
        let address = tr!("Write the place down as well. restic itself wants to have it like this: {address}", address = new.address());
        let note = [vec![place, write_it_down(), address], new.cautions()].concat().join("\n");
        let fix = step(tr!("Make the encrypted backup {name}", name = new.name), note, move |pc, emit, stopper| {
            let end = sealed::add(pc, &new, &word, keep_password, emit, stopper);
            if let ended::DONE | ended::PARTLY = end.code {
                typed.lock().unwrap_or_else(|e| e.into_inner()).insert(new.id.clone(), Some(word.clone()));
            }
            end
        });
        Ok(fix)
    }))
}

/// password: None leaves it as it is, Some(None) forgets it. typed: gets a new one.
fn changed(title: String, new: Sealed, others: Vec<Sealed>, password: Option<(Option<Secret>, Typed)>) -> Next {
    Next::Later(Box::new(move |pc| {
        if let Some(why) = new.problem(&others, &copies::load(pc)?) {
            return Err(why);
        }
        let Some((password, typed)) = password else { return Ok(keep(title, move |pc| sealed::change(pc, &new))) };
        let Some(word) = password else {
            let fix = keep(title, move |pc| {
                sealed::change(pc, &new)?;
                sealed::remember(pc, &new.id, None)
            });
            return Ok(Fix { free: false, note: tr!("The app forgets its password, and only you know it then."), ..fix });
        };
        // a wrong one would only be noticed when the schedule fails
        let fix = step(title, String::new(), move |pc, emit, stopper| {
            if let Err(end) = sealed::versions(pc, &new, &word, emit, stopper) {
                return end;
            }
            match sealed::change(pc, &new).and_then(|()| sealed::remember(pc, &new.id, Some(&word))) {
                Ok(()) => {
                    typed.lock().unwrap_or_else(|e| e.into_inner()).insert(new.id.clone(), Some(word.clone()));
                    ended::DONE.into()
                }
                Err(why) => Ended::with(ended::FAILED, why),
            }
        });
        Ok(Fix { free: true, record: String::new(), ..fix })
    }))
}
