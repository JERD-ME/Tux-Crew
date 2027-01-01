// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! One scheduled run: does what is due with nobody there to answer anything, waits for the admin part, and tells what became of it all.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use regex::Regex;

use crate::admin::Admin;
use crate::checks::{self, Check, smart_result};
use crate::dashboard::{self, Pace};
use crate::diary::{Diary, Log};
use crate::files::Hold;
use crate::fixes::file_report;
use crate::keep::Unreadable;
use crate::live::{self, Record, Step, Summary, needs_you, package_changes, uptime};
use crate::looks::Look;
use crate::names::NAME;
use crate::pc::{Emit, Pc, Stopper};
use crate::schednote::{Outcome, Password, Stage, end_words, notify, remember, start_words};
use crate::schedule::whole_plan;
use crate::schedule::{
    ADMIN, Group, Item, Often, State, TWO_DAYS, delete, items, looks, my_plan, now_file, results, root_folder, root_plan, root_unit,
};
use crate::settings::Settings;
use crate::step::{Ended, Fix, Mark, ended};
use crate::system::{System, on_battery, online};
use crate::text::{capital, clean_line, reason};
use crate::{changes, copies, crashes, goback, health, instance, looks, restore, saves, sealed, steam, tr, trn};

/// Held by a scheduled run, from its beginning to its end.
const RUN_LOCK: &str = "tux-crew-run.lock";
/// Held by whoever changes something: a scheduled run during the user's own steps, and the window while a job runs.
pub const WORK_LOCK: &str = "tux-crew-work.lock";

/// How long to wait for a window that changes something, in seconds.
const HALF_HOUR: f64 = 1800.0;
/// For the work of one run, without the time that it waits for the password, and without the admin steps after that.
const LIMIT: u32 = 12 * 3600;
/// What can be stopped is stopped so long before that, to have its end told and the steps after it done.
const REST: f64 = 600.0;
/// How long to wait for the admin steps: a disk check can take hours.
const LONGEST: f64 = 6.0 * 3600.0;
/// Does this step of the user need the network?
fn needs_network(pc: &Pc, id: &str) -> bool {
    let far = |place: &copies::Place| !matches!(place, copies::Place::Folder(_));
    match id {
        "flatpak-update" => true,
        copies::STEP => copies::load(pc).is_ok_and(|all| all.iter().any(|b| far(&b.to))),
        sealed::STEP => sealed::load(pc).is_ok_and(|all| all.iter().any(|b| far(&b.to))),
        _ => false,
    }
}

// ---------- what the admin part did -----------------------------------------------------

/// One admin step, as the admin helper wrote it down.
#[derive(Debug, Clone, PartialEq, Default)]
struct Done {
    id: String,
    code: i32,
    seconds: f64,
    /// Why it didn't run. "": it did.
    skipped: String,
    lines: Vec<String>,
    /// "name version" of packages.
    came: Vec<String>,
    went: Vec<String>,
}

fn skipped(why: &str) -> String {
    match why {
        "battery" => tr!("Skipped: the PC runs on battery"),
        "busy" => tr!("Skipped: something else was working for too long"),
        "ended" => tr!("Skipped: the run was ended, because the PC shut down or its download was stopped"),
        _ => tr!("Skipped"),
    }
}

/// Lines end with a line feed and nothing else: names of files can hold other characters that look like an end.
fn parse(text: &str) -> Vec<Done> {
    static END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9]+) ([0-9]+) ?([0-9A-Za-z_]*)$").expect("a fixed pattern"));
    let mut found: Vec<Done> = vec![];
    for line in text.split('\n') {
        if let Some(id) = line.strip_prefix("@@ ") {
            found.push(Done { id: id.trim().into(), code: ended::FAILED, ..Done::default() });
            continue;
        }
        let Some(done) = found.last_mut() else { continue };
        if let Some(end) = line.strip_prefix("@= ").and_then(|rest| END.captures(rest)) {
            done.code = end[1].parse().unwrap_or(ended::FAILED);
            done.seconds = end[2].parse().unwrap_or(0.0);
            done.skipped = end[3].into();
        } else if let Some(package) = line.strip_prefix("@+ ") {
            done.came.push(package.into());
        } else if let Some(package) = line.strip_prefix("@- ") {
            done.went.push(package.into());
        } else if let Some(said) = line.strip_prefix(' ') {
            done.lines.push(clean_line(said));
        }
    }
    for done in &mut found {
        let used = done.lines.iter().rposition(|line| !line.trim().is_empty()).map_or(0, |at| at + 1);
        done.lines.truncate(used);
    }
    found
}

/// Several versions of one package can be installed side by side.
fn versions(rows: &[String]) -> BTreeMap<String, String> {
    let mut found: BTreeMap<String, String> = BTreeMap::new();
    for row in rows {
        let (name, version) = row.split_once(' ').unwrap_or((row, ""));
        found.entry(name.into()).and_modify(|all| all.extend([", ", version])).or_insert_with(|| version.into());
    }
    found
}

/// Is the admin part still at work, or about to start? due: what this run is about.
fn root_busy(pc: &Pc, due: &BTreeSet<Often>, started: f64, manual: bool) -> bool {
    let folder = root_folder(pc);
    if !folder.join("plan").exists() {
        return false;
    }
    let state = || pc.run(["systemctl", "is-active", &root_unit(pc)]).1;
    if folder.join("now").exists() || ["activating", "active", "deactivating"].contains(&&state()[..]) {
        return true;
    }
    if manual || pc.now() - started > 600.0 {
        return false; // its timer goes off at the same moment as ours, so it is not coming
    }
    let Ok(text) = fs::read_to_string(folder.join("last")) else { return false };
    let last = |often: Often| {
        let row = text.lines().filter_map(|line| line.split_once(' ')).find(|(word, _)| *word == often.word());
        row.and_then(|(_, at)| at.trim().parse::<f64>().ok()).unwrap_or(0.0)
    };
    let plan = root_plan(pc);
    plan.used().into_iter().filter(|often| due.contains(often)).any(|often| last(often) < plan.moment(often, pc.now()))
}

/// Gets what the helper sends as it is. It is taken apart later: `clean_line` first would let a name with a \r in it make a line of its own.
#[derive(Default)]
struct Raw(String);
impl Emit for Raw {
    fn line(&mut self, text: &str) {
        self.0.extend([text, "\n"]);
    }
    fn draws(&self) -> bool {
        true
    }
    fn draw(&mut self, text: &str) {
        self.0.push_str(text);
    }
}

// ---------- the parts of a run --------------------------------------------------------------

/// Where the steps print: only into the log. It can't draw, so nothing thinks that a person watches.
struct Output<'a> {
    log: &'a mut Log,
    last: String,
}
impl Emit for Output<'_> {
    fn line(&mut self, text: &str) {
        if !text.trim().is_empty() {
            self.last = text.trim().into();
        }
        self.log.write(text);
    }
}

/// What went wrong inside, for something that must not take the rest of the run with it.
fn whole<T>(work: impl FnOnce() -> T) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(work)).map_err(|e| {
        let words = e.downcast_ref::<String>().map(String::as_str).or_else(|| e.downcast_ref::<&str>().copied());
        words.unwrap_or("error").into()
    })
}

/// The checks behind "check-up" and "security".
pub fn checks_of(item: &str) -> Vec<Look> {
    if item == "security" {
        return dashboard::checks(Pace::Slow);
    }
    let mut all = checks::checks();
    let changed: Check = |pc, system| {
        let _ = health::note(pc, true); // what a check-up measures is also kept for the graphs
        Some(changes::check(pc, system))
    };
    all.insert(1.min(all.len()), (tr!("What changed since the last check-up"), changed));
    all.into_iter().map(Look::check).collect()
}

/// The lock of whoever changes something, as soon as no window has it.
fn wait_turn(pc: &Pc, pause: &mut dyn FnMut(f64)) -> Option<Hold> {
    let mut waited = 0.0;
    loop {
        let turn = instance::hold(pc, WORK_LOCK);
        if turn.is_some() || waited >= HALF_HOUR {
            return turn;
        }
        pause(10.0);
        waited += 10.0;
    }
}

/// Runs one step of the user's own.
fn do_step(pc: &Pc, item: &Item, fix: &Fix, log: &mut Log) -> Step {
    let begun = pc.steady();
    if ["flatpak-update", copies::STEP, sealed::STEP, saves::STEP].contains(&item.id.as_str()) && on_battery(pc) {
        return Step::new(&item.title, Mark::Skip, skipped("battery"), 0.0);
    }
    let mut out = Output { log, last: String::new() };
    let work = || -> Result<Ended, Step> {
        if let Some(preview) = &fix.preview {
            let mut shown: Vec<String> = vec![];
            let end = preview(pc, &mut shown);
            if end.code == ended::BLOCKED {
                let why = if shown.is_empty() { tr!("the program is open") } else { shown.join(" ") };
                return Err(Step::new(&item.title, Mark::Skip, tr!("Skipped: {x}", x = why), 0.0));
            }
            shown.iter().for_each(|line| out.line(line));
            if end.code != ended::DONE {
                return Ok(end);
            }
            if shown.is_empty() {
                return Err(Step::new(&item.title, Mark::Ok, tr!("Nothing to do"), 0.0));
            }
        }
        Ok(fix.job.as_ref().map_or(ended::MISSING.into(), |job| job(pc, &mut out)))
    };
    let end = match whole(work) {
        Ok(Ok(end)) => end,
        Ok(Err(step)) => return step,
        Err(why) => {
            out.line(&why);
            ended::FAILED.into()
        }
    };
    let (kind, words) = fix.outcome(&end);
    let why = if kind == Mark::Fail { out.last.chars().take(200).collect() } else { String::new() };
    Step { why, ..Step::new(&item.title, kind, words, pc.steady() - begun) }
}

/// Stops a step that takes longer than that. True: it was stopped.
fn within<T>(seconds: f64, stop: &Stopper, work: impl FnOnce() -> T) -> (T, bool) {
    let (over, wait) = std::sync::mpsc::channel::<()>();
    let stop = stop.clone();
    let clock = std::thread::spawn(move || {
        let late = wait.recv_timeout(Duration::from_secs_f64(seconds.max(1.0))) == Err(std::sync::mpsc::RecvTimeoutError::Timeout);
        if late {
            stop.stop();
        }
        late
    });
    let end = work();
    drop(over);
    (end, clock.join().unwrap_or(false))
}

// ---------- what a run writes down ------------------------------------------------------------

/// What changes in the state. None stays as it is.
#[derive(Debug, Clone, Default)]
struct Change {
    last: Option<[Option<f64>; 3]>,
    seen: Option<i64>,
    pending: Option<BTreeSet<String>>,
    untold: Option<bool>,
}

/// A full disk must not stop the steps that make room. What couldn't be written is written with the next change.
#[derive(Default)]
struct Notes {
    /// Why the newest one couldn't be written.
    full: Option<String>,
    missed: Change,
    /// What was done until now, for the case that something ends the run.
    interim: Option<PathBuf>,
}

impl Notes {
    fn noted<T>(&mut self, written: io::Result<T>) -> Option<T> {
        self.full = written.as_ref().err().map(reason);
        written.ok()
    }

    fn change(&mut self, pc: &Pc, new: Change) {
        let old = std::mem::take(&mut self.missed);
        let all = Change {
            last: new.last.or(old.last),
            seen: new.seen.or(old.seen),
            pending: new.pending.or(old.pending),
            untold: new.untold.or(old.untold),
        };
        if whole_plan(pc).often.is_empty() {
            return self.full = None; // it was turned off meanwhile, and nothing of it may come back
        }
        let was = State::read(pc);
        let state = State {
            last: all.last.unwrap_or(was.last),
            seen: all.seen.unwrap_or(was.seen),
            pending: all.pending.clone().unwrap_or(was.pending),
            untold: all.untold.unwrap_or(was.untold),
        };
        if self.noted(state.write(pc)).is_none() {
            self.missed = all;
        }
    }

    fn drop_interim(&mut self) {
        if let Some(file) = self.interim.take() {
            let _ = delete(&file);
        }
    }
}

// ---------- one whole run ------------------------------------------------------------------------

/// What the tests put something else in the place of.
struct Tools<'a> {
    items: &'a dyn Fn(&Pc, &System, &BTreeSet<String>) -> Result<Vec<Item>, Unreadable>,
    checks: fn(&str) -> Vec<Look>,
    /// Sleeps so many seconds.
    pause: &'a mut dyn FnMut(f64),
    /// Ends this process after so many seconds. 0: it may go on.
    limit: &'a dyn Fn(u32),
}

/// Ends a run that hangs. The unit has no limit, because of the password.
fn alarm(seconds: u32) {
    // SAFETY: only sets a clock for this process, whose signal ends it
    unsafe { libc::alarm(seconds) };
}

/// Everything that is due. Started by the timer, by "Run now", or right after signing in when a run was missed. Says the exit code of the process.
pub fn run(pc: &Pc, helper: Arc<dyn Admin>) -> i32 {
    let sleeper = pc.clone();
    let mut tools = Tools { items: &items, checks: checks_of, pause: &mut |seconds| sleeper.sleep(seconds), limit: &alarm };
    run_with(pc, helper, &mut tools);
    0
}

fn run_with(pc: &Pc, helper: Arc<dyn Admin>, tools: &mut Tools) {
    let Some(_one) = instance::hold(pc, RUN_LOCK) else { return };
    // nobody is there to answer a question, so make sure that none is asked
    let quiet = [("GIT_TERMINAL_PROMPT", "0"), ("GIT_ASKPASS", "/bin/false"), ("SSH_ASKPASS", "/bin/false"), ("SSH_ASKPASS_REQUIRE", "never")];
    let pc = quiet.into_iter().fold(pc.clone(), |pc, (name, value)| pc.with_env(name, value));
    let mut password = Password::new(&pc, helper);
    (tools.limit)(LIMIT);
    while once(&pc, tools, &mut password) {}
    (tools.limit)(0);
}

/// One run. True if the next one became due while this one waited.
fn once(pc: &Pc, tools: &mut Tools, password: &mut Password) -> bool {
    let manual = now_file(pc).exists();
    if matches!(goback::state(pc), goback::State::Inside(_)) {
        let _ = delete(&now_file(pc)); // that system is started for one time only, and the usual one has the schedule
        return false;
    }
    if !manual && pc.now() < health::TOO_EARLY {
        return false;
    }
    let _ = delete(&now_file(pc));
    while !manual && uptime(pc) < 180.0 {
        (tools.pause)(5.0); // let the PC finish starting first
    }

    let (plan, state, now) = (whole_plan(pc), State::read(pc), pc.now());
    // A time far in the future comes from a clock that was wrong. If it is only some hours ahead, the clock can just as well be wrong now
    let before = |often: Often| state.last[often as usize].filter(|at| *at < now + TWO_DAYS).unwrap_or(now);
    let seen = if (state.seen as f64) < now + TWO_DAYS { state.seen } else { 0 };
    let due: BTreeSet<Often> = plan.used().into_iter().filter(|often| manual || before(*often) < plan.moment(*often, now)).collect();
    let mine = my_plan(pc).often;
    let is_admin = |id: &String| ADMIN.contains(&id.as_str());
    let (mut asks, mut todo): (BTreeSet<_>, BTreeSet<_>) = mine.iter().filter(|(_, o)| due.contains(o)).map(|(id, _)| id.clone()).partition(is_admin);
    asks.extend(state.waiting(pc));
    // written down before the work, so that a run that goes wrong isn't repeated for ever
    let mut notes = Notes::default();
    let last = Often::ALL.map(|often| Some(if due.contains(&often) { now } else { before(often) }));
    notes.change(pc, Change { last: Some(last), seen: Some(seen), pending: Some(asks.clone()), untold: None });
    if todo.remove("remind") {
        notify(pc, NAME, &tr!("Time for a check-up: open Tux Crew from your app menu."), false);
    }
    let news = results(pc).iter().any(|(at, _)| *at > seen);
    let busy = root_busy(pc, &due, now, manual);
    if todo.is_empty() && asks.is_empty() && !news && !busy {
        return false;
    }

    steam::left::remember(pc); // so that a card with games is known before somebody takes it out
    let system = System::detect(pc);
    let mut summary = Summary::default();
    let all = (tools.items)(pc, &system, &mine.keys().cloned().collect());
    let unreadable = all.is_err();
    let mut known = all.unwrap_or_else(|e| {
        summary.attention.push(e.to_string());
        looks(pc)
    });
    known.push(Item::of(restore::fix(pc)));
    // what isn't known is only counted, too: it is called by its id then, and that can name a privacy item
    let root = root_plan(pc).often;
    let all: BTreeSet<&String> = todo.iter().chain(&asks).chain(root.keys()).collect();
    let unknown: Vec<String> = all.into_iter().filter(|id| !known.iter().any(|i| i.id == **id)).cloned().collect();
    let private = known.iter().filter(|i| matches!(i.group, Group::Privacy(_))).map(|i| i.title.clone()).chain(unknown.iter().cloned()).collect();
    let titles = |which: &dyn Fn(&str) -> bool| {
        let known = known.iter().filter(|i| which(&i.id)).map(|i| i.title.clone());
        // the user's own steps that nobody knows don't run
        known.chain(unknown.iter().filter(|id| !todo.contains(*id) && which(id)).cloned()).collect::<Vec<_>>()
    };
    // who pressed "Run now" knows
    if !manual {
        let own = titles(&|id| todo.contains(id) || busy && root.get(id).is_some_and(|often| due.contains(often)));
        let asked = titles(&|id| asks.contains(id));
        if !(own.is_empty() && asked.is_empty()) {
            notify(pc, &tr!("Scheduled run started"), &start_words(&own, &asked, &private), false);
        }
    }
    if !asks.is_empty() {
        match password.stage() {
            Stage::Asking => password.write(), // the run before this one opened the password window
            Stage::Given => {}
            _ => password.ask(),
        }
    }
    let log = Log::new(pc, "scheduled");
    let round = Round {
        pc,
        system,
        manual,
        known,
        unreadable,
        private,
        log,
        summary,
        begun: pc.steady(),
        since: pc.steady(),
        notes,
        warned: BTreeMap::new(),
    };
    round.work(tools, password, &due, now, todo, asks, seen)
}

struct Round<'a> {
    pc: &'a Pc,
    system: System,
    manual: bool,
    known: Vec<Item>,
    /// Nobody knows what is on the never-touch list, so nothing of the user's own steps runs.
    unreadable: bool,
    /// The titles that a notification doesn't name.
    private: HashSet<String>,
    log: Log,
    summary: Summary,
    begun: f64,
    /// Since when the limit of the whole run counts.
    since: f64,
    notes: Notes,
    /// What each check said.
    warned: BTreeMap<&'static str, Vec<String>>,
}

impl Round<'_> {
    fn item(&self, id: &str) -> Option<&Item> {
        self.known.iter().find(|i| i.id == id)
    }

    fn title(&self, id: &str) -> String {
        self.item(id).map_or_else(|| id.into(), |i| i.title.clone())
    }

    fn state(&self) -> live::State {
        live::state(self.pc, &changes::Now { pc: self.pc, pm: self.system.pm }, false)
    }

    /// Puts a step into the summary and its end into the log.
    fn add(&mut self, step: Step) {
        self.log.write(&format!("== {}: {}\n", step.title, step.words));
        self.summary.steps.push(step);
    }

    /// Signing out or a shutdown ends this at once, so what was done until now is written down first. left: the steps that are missing yet.
    fn so_far<'s>(&mut self, left: impl IntoIterator<Item = &'s String>, kind: Mark, words: &str) {
        let mut summary = Summary { seconds: self.pc.steady() - self.begun, ..self.summary.clone() };
        summary.steps.extend(left.into_iter().map(|id| Step::new(self.title(id), kind, words, 0.0)));
        let new = remember(self.pc, &summary, &self.log.place(), self.manual, false);
        // the one before it is better than none, when the disk is full
        if let Some(new) = self.notes.noted(new) {
            self.notes.drop_interim();
            self.notes.interim = Some(new);
        }
    }

    /// Runs one of the checks. Says its mark and words for the summary.
    fn look(&mut self, item: &str, checks: fn(&str) -> Vec<Look>) -> (Mark, String, Vec<String>) {
        let (mut found, mut broken) = (vec![], 0);
        let mut broke = |title: &str, e: String| {
            broken += 1;
            crate::report::Report::new(title, Mark::Info, tr!("This check didn't work here: {e}", e))
        };
        if item == "crashes" {
            match whole(|| crashes::find(self.pc)) {
                Ok((rows, text)) => {
                    self.log.write(&text);
                    found = rows;
                }
                Err(e) => found.push(broke(&self.title(item), e)),
            }
        } else {
            for Look { name, run } in checks(item) {
                // one broken check must not hide the others
                match whole(|| run(self.pc, &self.system)) {
                    Ok(report) => found.extend(report),
                    Err(e) => found.push(broke(name.split(" (").next().unwrap_or_default(), e)),
                }
            }
        }
        found.iter().for_each(|report| self.log.write(&report.record()));
        let bad: Vec<_> = found.iter().filter(|r| looks::is_problem(r)).collect();
        // that there is no backup is true at every run, so it would only be noise
        let attention = bad.iter().filter(|r| r.title != tr!("Backups")).map(|r| format!("{}: {}", r.title, r.summary)).collect();
        let mut said = vec![];
        if !bad.is_empty() {
            said.push(trn!("{n} thing to look at", "{n} things to look at", bad.len()));
        }
        if broken > 0 {
            said.push(trn!("{n} check didn't work here", "{n} checks didn't work here", broken));
        }
        if said.is_empty() { (Mark::Ok, capital(&dashboard::verdict(&found)), attention) } else { (Mark::Warn, said.join(", "), attention) }
    }

    fn look_around(&mut self, todo: &mut BTreeSet<String>, checks: fn(&str) -> Vec<Look>) {
        for name in ["check-up", "security", "crashes"] {
            if !todo.remove(name) {
                continue;
            }
            let (title, begun) = (self.title(name), self.pc.steady());
            self.log.write(&format!("== {title}"));
            let (kind, words, attention) = self.look(name, checks);
            self.summary.attention.extend(attention.iter().cloned());
            self.warned.insert(name, attention);
            self.summary.steps.push(Step::new(title, kind, words, self.pc.steady() - begun));
        }
    }

    /// Turns what the admin helper wrote about one step into a line of the summary.
    fn root_step(&mut self, done: &Done) -> Step {
        let title = self.title(&done.id);
        if !done.skipped.is_empty() {
            return Step::new(title, Mark::Skip, skipped(&done.skipped), 0.0);
        }
        let fix = self.item(&done.id).and_then(|i| i.fix.clone()).unwrap_or_else(|| Fix::admin(&done.id, &title, ""));
        let mut lines = done.lines.clone();
        let (mut kind, mut words) = fix.outcome(&done.code.into());
        if done.code == ended::STOPPED {
            words = tr!("Stopped before it was done");
        } else if done.id == "smart" && done.code == ended::DONE {
            let health = smart_result(&lines.join("\n"));
            (kind, words) = (if health.status == Mark::Warn { Mark::Warn } else { Mark::Ok }, health.summary);
            if kind == Mark::Warn {
                self.summary.attention.push(tr!("Disk health: {summary}", summary = words));
            }
        } else if done.id == "verify" && done.code == ended::DONE {
            let (report, code) = fix.digest.as_ref().map_or_else(|| file_report(self.pc, &lines, true), |digest| digest(self.pc, &lines));
            lines = report;
            (kind, words) = fix.outcome(&code.into());
            if kind == Mark::Warn {
                self.summary.attention.push(tr!("The check of the installed files found files to look at. The log lists them."));
            }
        }
        lines.iter().for_each(|line| self.log.write(line));
        self.summary.attention.extend(lines.iter().filter_map(|line| needs_you(line)));
        self.summary.packages.add(package_changes(&versions(&done.went), &versions(&done.came)));
        let last = lines.iter().map(|line| line.trim()).rfind(|line| !line.is_empty()).unwrap_or_default();
        let why = if kind == Mark::Fail { last.chars().take(200).collect() } else { String::new() };
        Step { why, holds: !live::keeps_all(&done.id), ..Step::new(title, kind, words, done.seconds) }
    }

    fn report(&mut self, done: &Done) {
        self.log.write(&format!("== {} (admin)", self.title(&done.id)));
        let step = self.root_step(done);
        self.add(step);
    }

    /// The steps that run with the user's own rights.
    /// turn: the lock. Without it, an open window is still changing something.
    fn own_steps(&mut self, tools: &mut Tools, todo: &BTreeSet<String>, asks: &BTreeSet<String>, turn: Option<Hold>) {
        let mine: Vec<(Item, Fix)> =
            self.known.iter().filter(|i| todo.contains(&i.id) && !i.root).filter_map(|i| Some((i.clone(), i.fix.clone()?))).collect();
        if !mine.is_empty() {
            self.notes.change(self.pc, Change { untold: Some(true), ..Change::default() });
        }
        let mut waited = 0.0;
        for (n, (item, fix)) in mine.iter().enumerate() {
            let left: BTreeSet<&String> = mine[n..].iter().map(|(i, _)| &i.id).chain(asks).collect();
            self.so_far(left, Mark::Fail, &tr!("The run was cut off, so it isn't known how this ended"));
            while waited < 300.0 && needs_network(self.pc, &item.id) && !online(self.pc) {
                (tools.pause)(5.0);
                waited += 5.0;
            }
            self.log.write(&format!("== {}", item.title));
            let step = if !my_plan(self.pc).often.contains_key(&item.id) {
                Step::new(&item.title, Mark::Skip, Outcome::Changed.words(), 0.0)
            } else if turn.is_some() {
                let left = f64::from(LIMIT) - REST - (self.pc.steady() - self.since);
                match &fix.stop {
                    Some(stop) => {
                        let (step, late) = within(left, stop, || do_step(self.pc, item, fix, &mut self.log));
                        if late {
                            let words = tr!("Stopped after 12 hours. What is done stays, and the next run goes on from there");
                            self.summary.attention.push(format!("{}: {words}", item.title));
                            Step { why: String::new(), ..Step::new(&item.title, Mark::Warn, words, step.seconds) }
                        } else {
                            step
                        }
                    }
                    None => do_step(self.pc, item, fix, &mut self.log),
                }
            } else {
                Step::new(&item.title, Mark::Skip, skipped("busy"), 0.0)
            };
            self.add(step);
        }
    }

    /// Waits for the password and lets the admin helper do the steps that need it.
    fn asked_steps(
        &mut self,
        tools: &mut Tools,
        password: &mut Password,
        now: f64,
        todo: &mut BTreeSet<String>,
        mut asks: BTreeSet<String>,
        disks: &mut live::State,
    ) -> Outcome {
        if password.stage() != Stage::Given {
            self.look_around(todo, tools.checks); // it can take hours, so look around first
        }
        self.summary.seconds = self.pc.steady() - self.begun;
        self.so_far(&asks, Mark::Skip, &tr!("Waits for your password"));
        let then = self.state().disks;
        (tools.limit)(0);
        let end = password.wait(&asks, now, tools.pause);
        (tools.limit)(LIMIT);
        self.since = self.pc.steady();
        for (mount, free) in self.state().disks {
            let was = then.iter().find(|(m, _)| *m == mount);
            if let (Some((_, was)), Some((_, first))) = (was, disks.disks.iter_mut().find(|(m, _)| *m == mount)) {
                *first += free - was; // what changed meanwhile isn't this run's work
            }
        }
        self.begun = self.pc.steady() - self.summary.seconds; // the time that it waited doesn't count
        let given = end == Outcome::Given;
        if given {
            let planned = my_plan(self.pc).often;
            asks.retain(|id| planned.contains_key(id));
        }
        if given && !asks.is_empty() {
            self.so_far(&asks, Mark::Fail, &tr!("The run was cut off during the admin steps, so it isn't known how this ended"));
        }
        if end != Outcome::Newer {
            self.notes.change(self.pc, Change { pending: Some(BTreeSet::new()), untold: given.then_some(true), ..Change::default() });
        }
        password.over();
        if !given {
            let words = end.words();
            let steps: Vec<Step> = asks.iter().map(|id| Step::new(self.title(id), Mark::Skip, &words, 0.0)).collect();
            self.summary.steps.extend(steps);
        } else if !asks.is_empty() {
            self.unattended(tools, password, &asks);
            for (name, said) in std::mem::take(&mut self.warned) {
                if !said.is_empty() {
                    // perhaps that was just taken care of
                    let title = self.title(name);
                    self.summary.attention.retain(|text| !said.contains(text));
                    self.summary.steps.retain(|step| step.title != title);
                    todo.insert(name.into());
                }
            }
        }
        end
    }

    /// One after the other, in the order of the admin helper: the schedule can be turned off or changed while this works.
    fn unattended(&mut self, tools: &Tools, password: &Password, asks: &BTreeSet<String>) {
        let mut point = restore::wanted(self.pc, &self.system, &Settings::of(self.pc), asks);
        let mut broken = false;
        for id in ADMIN.into_iter().filter(|id| asks.contains(*id)) {
            if !my_plan(self.pc).often.contains_key(id) {
                let step = Step::new(self.title(id), Mark::Skip, Outcome::Changed.words(), 0.0);
                self.add(step);
                continue;
            }
            let mut words = vec!["unattended", id];
            if point && restore::CHANGING.contains(&id) {
                point = false;
                words.push(restore::ID); // the helper makes it first
            }
            let mut said = Raw::default();
            // the look at a large disk can take longer than all the rest may, and it goes on by itself when this process ends
            (tools.limit)(0);
            if !broken && let Err(e) = password.helper.act(self.pc, &words.join(" "), &mut said, &mut |_, _| {}) {
                self.summary.attention.push(e.to_string());
                broken = true; // the next one would ask for the password again
            }
            (tools.limit)(LIMIT);
            self.since = self.pc.steady();
            let found = parse(&said.0);
            found.iter().for_each(|done| self.report(done));
            if !found.iter().any(|done| done.id == id) {
                let step = Step::new(self.title(id), Mark::Fail, tr!("It didn't finish"), 0.0);
                self.summary.steps.push(step);
            }
            broken |= found.iter().any(|done| done.skipped == "ended");
        }
    }

    fn work(
        mut self,
        tools: &mut Tools,
        password: &mut Password,
        due: &BTreeSet<Often>,
        now: f64,
        mut todo: BTreeSet<String>,
        asks: BTreeSet<String>,
        mut seen: i64,
    ) -> bool {
        let pc = self.pc;
        let turn = if todo.is_empty() { None } else { wait_turn(pc, tools.pause) };
        let mut flatpaks = None;
        if ["flatpak-update", "flatpak-unused"].iter().any(|id| todo.contains(*id)) {
            flatpaks = changes::flatpaks(pc);
        }
        let mut disks = self.state();
        for id in todo.iter().filter(|id| self.item(id).is_none()).cloned().collect::<Vec<_>>() {
            // an app that is gone, for example
            let gone = || tr!("Not on this PC any more. Save the schedule again to take it off");
            let words = if self.unreadable { tr!("Skipped") } else { gone() };
            self.summary.steps.push(Step::new(id, Mark::Skip, words, 0.0));
        }
        self.own_steps(tools, &todo, &asks, turn);

        let mut waited = 0.0;
        while root_busy(pc, due, now, self.manual) {
            // also before the limit of the whole run ends this without a word
            if waited >= LONGEST || self.pc.steady() - self.since >= f64::from(LIMIT) - REST {
                self.summary.attention.push(tr!("The admin steps are still running. The next run tells you what they did."));
                break;
            }
            (tools.pause)(5.0);
            waited += 5.0;
        }
        let told = seen;
        for (number, path) in results(pc).into_iter().filter(|(number, _)| *number > told) {
            match fs::read(&path) {
                Ok(text) => {
                    seen = number;
                    parse(&String::from_utf8_lossy(&text)).iter().for_each(|done| self.report(done));
                }
                Err(e) => self.log.write(&format!("{}: {}", path.display(), reason(&e))),
            }
        }

        let mut end = None;
        if !asks.is_empty() {
            end = Some(self.asked_steps(tools, password, now, &mut todo, asks, &mut disks));
        }
        self.look_around(&mut todo, tools.checks);
        if self.summary.steps.is_empty() && self.summary.attention.is_empty() {
            return false;
        }
        self.finish(disks, flatpaks, seen);
        end == Some(Outcome::Newer)
    }

    /// Writes down what the run did, and tells it.
    fn finish(mut self, mut disks: live::State, flatpaks: Option<BTreeMap<String, String>>, seen: i64) {
        let pc = self.pc;
        self.summary.seconds = pc.steady() - self.begun;
        let mut after = self.state();
        after.flatpaks = flatpaks.is_some().then(|| changes::flatpaks(pc)).flatten();
        disks.flatpaks = flatpaks;
        self.summary.compare(pc, &disks, &after, &checks::check_system(pc, &self.system));
        let mut told = HashSet::new();
        self.summary.attention.retain(|text| told.insert(text.clone()));
        self.log.write(&format!("\n{}", self.summary.text(0)));
        self.notes.noted(remember(pc, &self.summary, &self.log.place(), self.manual, true));
        match self.notes.full.clone() {
            Some(why) => self.summary.attention.push(tr!("What this run did couldn't be written down: {why}", why)),
            None => self.notes.drop_interim(),
        }
        let (title, text) = end_words(&self.summary, &self.private);
        let shown = notify(pc, &title, &text, true);
        self.notes.change(pc, Change { seen: Some(seen), untold: Some(!shown), ..Change::default() });
    }
}

#[cfg(test)]
mod tests;
