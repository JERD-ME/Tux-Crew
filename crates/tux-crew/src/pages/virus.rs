// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Virus scan: ClamAV looks through chosen files. What it finds is only listed, and moved into quarantine when the user says so.
//! Another button compares a download with its checksums and signatures, which needs no scanner.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crew::cleanup::{shown, user_place};
use crew::pc::Pc;
use crew::realtime::{self, Setup};
use crew::step::{Closing, Fix, Job, ended, job};
use crew::sticks;
use crew::system::Pm;
use crew::text::printable;
use crew::verify::{self, Pasted};
use crew::virus::{self, Finding, Kept, Scan};
use crew::{alerts, tr};

use super::Pages;
use crate::app::App;
use crate::bridge::{Bridge, Work};
use crate::picker::{DOWNLOADS, Wanted};
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Missing, Next, Read, Shade, Thing, Tool, Wide, by_admin, install_hint};

pub type Virus = ListPage<Viruses>;

/// After so many days, the list of known viruses misses too much.
const OLD: u64 = 7;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Downloads,
    Home,
    Folder,
    File,
    Check,
    Write,
    Update,
    Watch,
    Unwatch,
    Lock,
    LockAll,
    Back,
    Delete,
}

#[derive(Clone)]
pub enum Item {
    Found(Finding),
    Kept(Kept),
}

/// What the scans have found, until it is moved away.
type Last = Arc<Mutex<Vec<Finding>>>;

#[derive(Default)]
pub struct Viruses {
    last: Last,
    /// None: ClamAV isn't there.
    scanner: Option<virus::Scanner>,
    /// The download that is to be checked.
    download: Option<PathBuf>,
    /// The one that was checked last and is right, if it can be written to a USB stick, and how it looked then.
    right: Arc<Mutex<Option<(PathBuf, Stamp)>>>,
    /// Files are looked at as they are opened.
    setup: Option<Setup>,
    /// What the last scan and the look at opened files have found.
    found: Vec<Finding>,
    /// Somebody wants to be told about what is found then. Once the step has worked, that is turned on, too.
    tells: bool,
}

/// Number, size and time of a file: another one under the same name has others.
type Stamp = (u64, u64, i64, i64);

fn stamp(path: &Path) -> Option<Stamp> {
    let about = std::fs::metadata(path).ok()?;
    Some((about.ino(), about.len(), about.ctime(), about.ctime_nsec()))
}

fn downloads(pc: &Pc) -> Option<PathBuf> {
    Some(user_place(pc, "DOWNLOAD", "Downloads")).filter(|folder| folder.is_dir())
}

fn found(pc: &Pc, f: &Finding, group: String) -> Thing<Viruses> {
    Thing::new(format!("found {}", f.path.display()), [shown(pc, &f.path), f.name.clone(), tr!("Still where it was")])
        .group(group)
        .shade(Shade::Fail)
        .more(tr!(
            "ClamAV calls this file {name}. It can be wrong: search the web for that name if you know the file.\n{path}",
            name = f.name,
            path = shown(pc, &f.path)
        ))
        .can(Item::Found(f.clone()), [Act::Lock])
}

fn kept(pc: &Pc, k: &Kept) -> Thing<Viruses> {
    let day = crew::text::date(k.at as f64, "%Y-%m-%d %H:%M");
    Thing::new(format!("kept {}", k.file.display()), [shown(pc, &k.path), k.name.clone(), tr!("Locked away on {day}", day)])
        .group(tr!("In quarantine"))
        .more(tr!("In quarantine nothing can start this file. You can put it back where it was, or delete it for good."))
        .can(Item::Kept(k.clone()), [Act::Back, Act::Delete])
}

/// How fresh the list of known viruses is.
fn state(pc: &Pc) -> Thing<Viruses> {
    let updater = virus::updater(pc);
    let by_itself = match updater {
        Some((_, true)) => tr!("Renewed by itself"),
        Some((unit, false)) => tr!("Nothing renews it: {unit} is off", unit),
        None => String::new(),
    };
    let (text, shade) = match virus::signatures(pc) {
        None => (tr!("Not there yet"), Shade::Fail),
        Some(s) if s.age(pc) > OLD => (tr!("{n} days old", n = s.age(pc)), Shade::Warn),
        Some(s) => (tr!("Fresh, version {version}", version = s.version), Shade::Plain),
    };
    Thing::new("list", [tr!("List of known viruses"), text, by_itself]).group(tr!("Now")).shade(shade)
}

/// Whether ClamAV looks at files as they are opened, and what keeps it from that. None: it can't do that here.
fn watching(state: &realtime::State) -> Thing<Viruses> {
    let name = tr!("Files as they are opened");
    let Some(setup) = &state.setup else {
        let more = tr!("ClamAV can also look at each file in the moment when a program opens it, such as a download.");
        return Thing::new("watching", [name, tr!("Not looked at"), String::new()]).group(tr!("Now")).shade(Shade::Dim).more(more);
    };
    let (text, shade) = match (state.runs, setup.blocks) {
        (false, _) => (tr!("ClamAV doesn't run"), Shade::Fail),
        (_, true) => (tr!("Looked at, viruses stay closed"), Shade::Plain),
        _ => (tr!("Looked at, viruses are reported"), Shade::Plain),
    };
    let mut more = vec![tr!("In these folders: {names}", names = setup.folders.join(", "))];
    if !state.runs {
        more.push(tr!(
            "Nothing is looked at while it doesn't run. Turn it on again here, or see what the system messages say about {unit}.",
            unit = realtime::UNIT
        ));
    }
    if state.closed {
        more.push(tr!("Somebody else turned it on, so only they can see what it finds."));
    }
    Thing::new("watching", [name, text, String::new()]).group(tr!("Now")).shade(shade).more(more.join("\n"))
}

/// Which folders, and what happens to a file with a virus.
fn watch_form(pc: &Pc, setup: Option<&Setup>, can_tell: bool) -> Form {
    let usual = || {
        let all = [("DOWNLOAD", "Downloads"), ("DESKTOP", "Desktop"), ("DOCUMENTS", "Documents")].map(|(key, name)| user_place(pc, key, name));
        all.iter().filter(|path| path.is_dir() && **path != pc.home).map(|path| path.display().to_string()).collect::<Vec<_>>()
    };
    let folders = setup.map_or_else(usual, |setup| setup.folders.clone());
    let what = vec![(tr!("Nobody can open it"), "block".into()), (tr!("It is only reported"), "tell".into())];
    let mut fields = vec![
        Field::text("folders", tr!("Folders, one in each line")).value(&folders.join("\n")).rows(3),
        Field::choice("what", tr!("A file with a virus"), what).value(if setup.is_none_or(|setup| setup.blocks) { "block" } else { "tell" }),
    ];
    if can_tell {
        fields.push(Field::tick("tell", tr!("Show me a notification when it finds something")).value("yes"));
    }
    let note = tr!(
        "The list of known viruses then stays in memory, which takes about 1.3 GB, and opening files takes a little longer. Files larger than {n} MB aren't looked at.",
        n = realtime::largest_mb(pc)
    );
    Form::new(tr!("Look at files as they are opened"), tr!("Go on…"), fields).note(note)
}

/// Works through these files one by one.
fn each<T: Clone + Send + Sync + 'static>(
    all: Vec<T>,
    name: fn(&Pc, &T) -> String,
    does: fn(&Pc, &T) -> Result<(), String>,
    done: String,
) -> crew::step::Job {
    job(move |pc, emit| {
        let mut failed = 0;
        for one in &all {
            match does(pc, one) {
                Ok(()) => emit.line(&format!("{}: {done}", name(pc, one))),
                Err(why) => {
                    failed += 1;
                    emit.line(&format!("{}: {why}", name(pc, one)));
                }
            }
        }
        if failed == 0 { ended::DONE } else { ended::FAILED }
    })
}

/// Asks what there is to compare this download with.
pub fn check_this(app: &mut App, path: PathBuf) {
    let file = path.clone();
    let look = move |_: &Work| verify::near(&file).names();
    app.bridge.aside(look, move |app, near| {
        let page = &mut app.pages.virus;
        let form = about_download(&app.bridge.pc, &path, &near.unwrap_or_default());
        page.tool.download = Some(path);
        page.fill(&app.bridge, Act::Check, form);
    });
}

/// near: the names of the files next to it that say something about it.
fn about_download(pc: &Pc, file: &Path, near: &[String]) -> Form {
    let note = if near.is_empty() {
        tr!(
            "No checksum or signature lies next to this file. Paste the checksum from its maker's website here, or save the file with it into the same folder and choose the download again."
        )
    } else {
        tr!("This lies next to it and is compared: {names}. You can also paste the checksum from its maker's website.", names = near.join(", "))
    };
    let field = Field::text("sum", tr!("Checksum from the website")).hint(tr!("can stay empty")).long();
    Form::new(tr!("Check {file}", file = shown(pc, file)), tr!("Check it"), vec![field]).note(note)
}

fn step(id: &str, title: String, note: String, grave: bool, work: crew::step::Job) -> Next {
    Fix { record: "tool".into(), group: String::new(), grave, partly: crew::step::in_part(), ..Fix::own(id, title, note, work) }.into()
}

/// Only looks, so it isn't asked about.
fn scan(last: Last, pc: &Pc, scanner: virus::Scanner, paths: &[PathBuf]) -> Fix {
    let scan = Scan::new(scanner, paths);
    let stop = scan.stopper.clone();
    let scan = Mutex::new(scan);
    let work = job(move |pc, emit| {
        let mut scan = scan.lock().unwrap_or_else(|e| e.into_inner());
        let code = scan.work(pc, emit);
        let mut all = last.lock().unwrap_or_else(|e| e.into_inner());
        // what an earlier scan found is still there, unless this one has looked at it again
        all.retain(|f| virus::is_there(f) && !scan.found.iter().any(|new| new.path == f.path) && !scan.has_looked_at(&f.path));
        all.append(&mut scan.found);
        code
    });
    let names: Vec<String> = paths.iter().map(|p| shown(pc, p)).collect();
    let title = tr!("Scan for viruses: {names}", names = names.join(", "));
    Fix {
        record: "tool".into(),
        group: String::new(),
        free: true,
        stop: Some(stop),
        closing: Closing::Stops,
        ..Fix::own("virus-scan", title, "", work)
    }
}

impl Viruses {
    fn right(&self) -> std::sync::MutexGuard<'_, Option<(PathBuf, Stamp)>> {
        self.right.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_away(&self, pc: &Pc, all: Vec<Finding>) -> Next {
        let note = tr!("The files go into a folder that only you can open, and lose the right to run. You can put each of them back.");
        let title = match &all[..] {
            [one] => tr!("Move {file} into quarantine", file = shown(pc, &one.path)),
            _ => crew::trn!("Move {n} file into quarantine", "Move {n} files into quarantine", all.len()),
        };
        let note =
            if all.len() > 1 { all.iter().map(|f| format!("  {}", shown(pc, &f.path))).chain([note]).collect::<Vec<_>>().join("\n") } else { note };
        let last = self.last.clone();
        let work = job(move |pc, emit| {
            let mut failed = 0;
            for one in &all {
                match virus::lock_away(pc, one) {
                    Ok(()) => {
                        last.lock().unwrap_or_else(|e| e.into_inner()).retain(|f| f != one);
                        emit.line(&format!("{}: {}", shown(pc, &one.path), tr!("in quarantine now")));
                    }
                    Err(why) => {
                        failed += 1;
                        emit.line(&format!("{}: {why}", shown(pc, &one.path)));
                    }
                }
            }
            crew::step::of_many(failed, all.len())
        });
        step("virus-lock", title, note, false, work)
    }
}

impl Tool for Viruses {
    type Act = Act;
    type Item = Item;
    /// What looks through the files, if ClamAV is there.
    /// What it has been told to look after as it is opened, and all that was found and is still there.
    type Seen = (Option<virus::Scanner>, Option<Setup>, Vec<Finding>);

    fn page(pages: &mut Pages) -> &mut Virus {
        &mut pages.virus
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Virus scan"),
            columns: vec![(tr!("File"), Wide::Rest(300.0)), (tr!("What ClamAV says"), Wide::Rest(190.0)), (tr!("State"), Wide::Rest(170.0))],
            lead: tr!("ClamAV looks through your files for known viruses. It only looks: what happens to a file it finds is up to you."),
            find: String::new(),
            buttons: vec![
                Button::sometimes(Act::Downloads, tr!("Scan Downloads")),
                Button::always(Act::Home, tr!("Scan all my files")),
                Button::always(Act::Folder, tr!("Scan a folder…")),
                Button::always(Act::File, tr!("Scan a file…")),
                Button::always(Act::Check, tr!("Check a download…"))
                    .tip(tr!("Is it what its maker has put online? Compares a file with its checksum or signature."))
                    .alone(),
                Button::sometimes(Act::Write, tr!("Write it to a USB stick…")).tip(tr!("The download that was just checked")).alone(),
                Button::sometimes(Act::Update, tr!("Renew the list…")),
                Button::sometimes(Act::Watch, tr!("Look at files as they are opened…")),
                Button::sometimes(Act::Unwatch, tr!("Stop looking at opened files…")),
                Button::line(Act::Lock, tr!("Into quarantine…")),
                Button::sometimes(Act::LockAll, tr!("All into quarantine…")),
                Button::line(Act::Back, tr!("Put it back…")),
                Button::line(Act::Delete, tr!("Delete for good…")),
            ],
        }
    }

    fn read(&self) -> Read<Viruses> {
        let (last, right) = (self.last.clone(), self.right().is_some());
        Box::new(move |work, _| {
            let pc = &work.pc;
            let mut can = if right { vec![Act::Write] } else { vec![] };
            let scanner = virus::scanner(pc);
            let locked = virus::kept(pc);
            if scanner.is_none() {
                let what = tr!("ClamAV isn't installed on this PC. It is a free virus scanner, and this page runs it for you.");
                let names = [(Pm::Dnf, "clamav clamav-freshclam"), (Pm::None, "clamav")];
                let how = install_hint(work.system.pm, &names);
                if locked.is_empty() {
                    return Ok(Found { missing: Some(Missing { what, how }), can, ..Found::default() });
                }
                // nobody needs a scanner to put these back
                let things = locked.iter().map(|k| kept(pc, k)).collect();
                return Ok(Found { things, note: format!("{what}\n{how}"), can, ..Found::default() });
            }
            let last = {
                let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
                last.retain(virus::is_there); // somebody can have deleted it since
                last.clone()
            };
            let mut things = vec![state(pc)];
            let mut setup = None;
            let mut all = last.clone();
            if realtime::can(pc) {
                let now = realtime::state(pc);
                things.push(watching(&now));
                can.extend([Act::Watch].into_iter().chain(now.setup.is_some().then_some(Act::Unwatch)));
                let there: Vec<Finding> = now.there.into_iter().filter(|one| !last.iter().any(|f| f.path == one.path)).collect();
                things.extend(there.iter().map(|f| found(pc, f, tr!("Found as files were opened"))));
                all.extend(there);
                setup = now.setup;
            }
            things.extend(last.iter().map(|f| found(pc, f, tr!("Found by a scan"))));
            things.extend(locked.iter().map(|k| kept(pc, k)));
            if downloads(pc).is_some() {
                can.push(Act::Downloads);
            }
            if virus::can_update(pc) {
                can.push(Act::Update);
            }
            if all.len() > 1 {
                can.push(Act::LockAll);
            }
            let note = if virus::signatures(pc).is_none() {
                tr!("ClamAV can't find anything before it has its list of known viruses. Renew the list first.")
            } else {
                String::new()
            };
            Ok(Found { things, note, can, seen: (scanner, setup, all), ..Found::default() })
        })
    }

    fn took(&mut self, (scanner, setup, found): Self::Seen) {
        (self.scanner, self.setup, self.found) = (scanner, setup, found);
    }

    fn after(app: &mut App) {
        if std::mem::take(&mut app.pages.virus.tool.tells) && app.bridge.worked {
            let pc = app.bridge.pc.clone();
            app.bridge.finish_first(move || {
                // what goes wrong with it stands on the page Alerts
                let _ = alerts::save(&pc, &alerts::Config { viruses: true, ..alerts::load(&pc) }, true);
            });
        }
    }

    fn filled(&mut self, act: Act, _: Option<&Item>, form: &Form) -> Next {
        self.tells = false; // the question before this one got a no, and this form can come from another page
        if act == Act::Watch {
            let folders: Vec<PathBuf> = form.value("folders").lines().map(str::trim).filter(|line| !line.is_empty()).map(PathBuf::from).collect();
            if folders.is_empty() {
                return Next::Say(tr!("Name at least one folder."));
            }
            if let Some(wrong) = folders.iter().find(|path| !realtime::can_watch(&path.to_string_lossy()) || !path.is_dir()) {
                let path = printable(&wrong.to_string_lossy(), 200);
                return Next::Say(tr!(
                    "ClamAV can't look after {path}. It has to be a folder with your own files, and not a place of the system.",
                    path
                ));
            }
            self.tells = form.ticked("tell");
            let (tells, blocks) = (self.tells, form.value("what") == "block");
            return Next::Later(Box::new(move |pc| {
                let names: Vec<String> = folders.iter().map(|path| format!("  {}", shown(pc, path))).collect();
                let mut note = vec![names.join("\n")];
                if blocks {
                    note.push(tr!("ClamAV can be wrong. A file that it takes for a virus can't be opened then, until you turn this off or only have it reported."));
                }
                if pc.exists("/sys/fs/selinux/enforce") {
                    note.push(tr!("SELinux gets a setting that lets ClamAV read the files of users. Turning this off takes it back."));
                }
                note.push(tr!("If ClamAV's service stops, files open as always and nothing is looked at."));
                if tells {
                    note.push(tr!("For the notification, a small part of Tux Crew runs from now on whenever you are signed in. The page “Alerts” turns it off again."));
                }
                Ok(by_admin(realtime::turn_on(pc, &folders, blocks), tr!("Look at files as they are opened"), note.join("\n")))
            }));
        }
        let Some(file) = self.download.clone().filter(|_| act == Act::Check) else { return Next::Nothing };
        let pasted = form.value("sum").trim();
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let sums = if pasted.is_empty() { Pasted::One(vec![]) } else { verify::typed(pasted, &name) };
        match sums {
            Pasted::One(sums) => {
                let right = self.right.clone();
                Next::Later(Box::new(move |pc| {
                    let mut fix = verify::check(pc, &file, sums);
                    fix.job = fix.job.take().map(|check| -> Job {
                        Arc::new(move |pc, emit| {
                            let before = stamp(&file);
                            let end = check(pc, emit);
                            let fits = end.code == ended::DONE && sticks::image(&file).is_ok();
                            *right.lock().unwrap_or_else(|e| e.into_inner()) = before.filter(|_| fits).map(|stamp| (file.clone(), stamp));
                            end
                        })
                    });
                    Ok(fix)
                }))
            }
            Pasted::Many => {
                let name = printable(&name, 60);
                Next::Say(tr!(
                    "There is more than one checksum in that, and it isn't clear which one is right for this file. Paste only the one of {file}.",
                    file = name
                ))
            }
            Pasted::Nothing => {
                Next::Say(tr!("That isn't a checksum. It has 32 to 128 characters, and only the digits 0 to 9 and the letters a to f."))
            }
        }
    }

    fn press(&mut self, act: Act, item: Option<&Item>, _: &List<Viruses>, bridge: &mut Bridge) -> Next {
        let gone = || Next::Say(tr!("ClamAV isn't there."));
        self.tells = false; // the question before this one got a no
        match (act, item) {
            (Act::Downloads | Act::Home, _) => {
                let Some(scanner) = self.scanner else { return gone() };
                let last = self.last.clone();
                Next::Later(Box::new(move |pc| {
                    let place = if act == Act::Home { Some(pc.home.clone()) } else { downloads(pc) };
                    let place = place.ok_or_else(|| tr!("The Downloads folder isn't there any more."))?;
                    Ok(scan(last, pc, scanner, &[place]))
                }))
            }
            (Act::Folder | Act::File, _) => {
                let home = bridge.pc.home.clone();
                let (title, wanted) =
                    if act == Act::Folder { (tr!("Scan this folder"), Wanted::Folder) } else { (tr!("Scan this file"), Wanted::File(&[])) };
                bridge.pick(&title, wanted, &home, |app, path| {
                    let page = &mut app.pages.virus;
                    match page.tool.scanner {
                        Some(scanner) => {
                            let fix = scan(page.tool.last.clone(), &app.bridge.pc, scanner, &[path]);
                            page.run(&mut app.bridge, fix);
                        }
                        None => page.say(tr!("ClamAV isn't there.")),
                    }
                });
                Next::Nothing
            }
            (Act::Check, _) => {
                bridge.pick_in(&tr!("Check this download"), Wanted::File(&[]), DOWNLOADS, check_this);
                Next::Nothing
            }
            (Act::Write, _) => {
                if let Some((path, then)) = self.right().clone() {
                    if stamp(&path) != Some(then) {
                        return Next::Say(tr!("This file isn't the one that was checked any more. Check it again first."));
                    }
                    bridge.later(move |app| {
                        app.go_to("WRITE A USB STICK");
                        super::sticks::take(app, &path);
                    });
                }
                Next::Nothing
            }
            (Act::Update, _) => virus::update().into(),
            (Act::Watch, _) => {
                let can_tell = alerts::why_not(&bridge.pc).is_none() && !alerts::load(&bridge.pc).viruses;
                Next::Fill(watch_form(&bridge.pc, self.setup.as_ref(), can_tell))
            }
            (Act::Unwatch, _) => {
                let note = tr!("Files are then only looked at by a scan. What was changed in the system for this is taken back.");
                by_admin(format!("{} off", realtime::ACTION), tr!("Stop looking at files as they are opened"), note).into()
            }
            (Act::Lock, Some(Item::Found(f))) => self.lock_away(&bridge.pc, vec![f.clone()]),
            (Act::LockAll, _) => self.lock_away(&bridge.pc, self.found.iter().filter(|one| virus::is_there(one)).cloned().collect()),
            (Act::Back, Some(Item::Kept(k))) => {
                let note = tr!("ClamAV called this file {name}. Only put it back if you are sure that it does no harm.", name = k.name);
                let work = each(vec![k.clone()], |pc, k| shown(pc, &k.path), virus::put_back, tr!("back where it was"));
                step("virus-back", tr!("Take {file} out of quarantine", file = shown(&bridge.pc, &k.path)), note, true, work)
            }
            (Act::Delete, Some(Item::Kept(k))) => {
                let work = each(vec![k.clone()], |pc, k| shown(pc, &k.path), virus::delete, tr!("deleted"));
                step("virus-delete", tr!("Delete {file} for good", file = shown(&bridge.pc, &k.path)), tr!("This can't be undone."), true, work)
            }
            _ => Next::Nothing,
        }
    }
}
