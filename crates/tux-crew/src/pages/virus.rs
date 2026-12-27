// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Virus scan: ClamAV looks through chosen files. What it finds is only listed, and moved into quarantine when the user says so.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crew::cleanup::{shown, user_folder};
use crew::pc::Pc;
use crew::step::{Fix, ended, job};
use crew::system::Pm;
use crew::tr;
use crew::virus::{self, Finding, Kept, Scan};

use super::Pages;
use crate::bridge::Bridge;
use crate::picker::Wanted;
use crate::tools::{Button, Face, Found, List, ListPage, Missing, Next, Read, Shade, Thing, Tool, Wide, install_hint};

pub type Virus = ListPage<Viruses>;

/// After so many days, the list of known viruses misses too much.
const OLD: u64 = 7;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Downloads,
    Home,
    Folder,
    File,
    Update,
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
}

fn downloads(pc: &Pc) -> Option<PathBuf> {
    Some(pc.home.join(user_folder(pc, "DOWNLOAD", "Downloads"))).filter(|folder| folder.is_dir())
}

fn found(pc: &Pc, f: &Finding) -> Thing<Viruses> {
    Thing::new(format!("found {}", f.path.display()), [shown(pc, &f.path), f.name.clone(), tr!("Still where it was")])
        .group(tr!("Found by a scan"))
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

fn step(id: &str, title: String, note: String, grave: bool, work: crew::step::Job) -> Next {
    Fix { record: "tool".into(), group: String::new(), grave, ..Fix::own(id, title, note, work) }.into()
}

impl Viruses {
    /// Only looks, so it isn't asked about.
    fn scan(&self, pc: &Pc, scanner: virus::Scanner, paths: &[PathBuf]) -> Fix {
        let scan = Scan::new(scanner, paths);
        let stop = scan.stopper.clone();
        let (scan, last) = (Mutex::new(scan), self.last.clone());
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
        Fix { record: "tool".into(), group: String::new(), free: true, stop: Some(stop), ..Fix::own("virus-scan", title, "", work) }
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
            if failed == 0 { ended::DONE } else { ended::FAILED }
        });
        step("virus-lock", title, note, false, work)
    }
}

impl Tool for Viruses {
    type Act = Act;
    type Item = Item;
    /// What looks through the files, if ClamAV is there.
    type Seen = Option<virus::Scanner>;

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
                Button::sometimes(Act::Update, tr!("Renew the list…")),
                Button::line(Act::Lock, tr!("Into quarantine…")),
                Button::sometimes(Act::LockAll, tr!("All into quarantine…")),
                Button::line(Act::Back, tr!("Put it back…")),
                Button::line(Act::Delete, tr!("Delete for good…")),
            ],
        }
    }

    fn read(&self) -> Read<Viruses> {
        let last = self.last.clone();
        Box::new(move |work, _| {
            let pc = &work.pc;
            let scanner = virus::scanner(pc);
            if scanner.is_none() {
                let what = tr!("ClamAV isn't installed on this PC. It is a free virus scanner, and this page runs it for you.");
                let names = [(Pm::Dnf, "clamav clamav-freshclam"), (Pm::None, "clamav")];
                return Ok(Found { missing: Some(Missing { what, how: install_hint(work.system.pm, &names) }), ..Found::default() });
            }
            let last = {
                let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
                last.retain(virus::is_there); // somebody can have deleted it since
                last.clone()
            };
            let mut things = vec![state(pc)];
            things.extend(last.iter().map(|f| found(pc, f)));
            things.extend(virus::kept(pc).iter().map(|k| kept(pc, k)));
            let mut can = vec![];
            if downloads(pc).is_some() {
                can.push(Act::Downloads);
            }
            if virus::can_update(pc) {
                can.push(Act::Update);
            }
            if last.len() > 1 {
                can.push(Act::LockAll);
            }
            let note = if virus::signatures(pc).is_none() {
                tr!("ClamAV can't find anything before it has its list of known viruses. Renew the list first.")
            } else {
                String::new()
            };
            Ok(Found { things, note, can, seen: scanner, ..Found::default() })
        })
    }

    fn took(&mut self, seen: Option<virus::Scanner>) {
        self.scanner = seen;
    }

    fn press(&mut self, act: Act, item: Option<&Item>, _: &List<Viruses>, bridge: &mut Bridge) -> Next {
        let gone = || Next::Say(tr!("ClamAV isn't there any more."));
        match (act, item) {
            (Act::Downloads | Act::Home, _) => {
                let place = if act == Act::Home { Some(bridge.pc.home.clone()) } else { downloads(&bridge.pc) };
                match (self.scanner, place) {
                    (Some(scanner), Some(place)) => self.scan(&bridge.pc, scanner, &[place]).into(),
                    (Some(_), None) => Next::Say(tr!("The Downloads folder isn't there any more.")),
                    _ => gone(),
                }
            }
            (Act::Folder | Act::File, _) => {
                let home = bridge.pc.home.clone();
                let (title, wanted) =
                    if act == Act::Folder { (tr!("Scan this folder"), Wanted::Folder) } else { (tr!("Scan this file"), Wanted::File(&[])) };
                bridge.pick(&title, wanted, &home, |app, path| {
                    let page = &mut app.pages.virus;
                    match page.tool.scanner {
                        Some(scanner) => {
                            let fix = page.tool.scan(&app.bridge.pc, scanner, &[path]);
                            page.run(&mut app.bridge, fix);
                        }
                        None => page.say(tr!("ClamAV isn't there any more.")),
                    }
                });
                Next::Nothing
            }
            (Act::Update, _) => virus::update().into(),
            (Act::Lock, Some(Item::Found(f))) => self.lock_away(&bridge.pc, vec![f.clone()]),
            (Act::LockAll, _) => self.lock_away(&bridge.pc, self.last.lock().unwrap_or_else(|e| e.into_inner()).clone()),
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
