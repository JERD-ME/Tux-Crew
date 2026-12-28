// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Runs steps: first the exact lists of what would go, then the question, then step by step with everything in the live output and in a
//! log, and a summary at the end.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crew::diary::{Diary, Log, NoLog};
use crew::download::Explainer;
use crew::history::{self, Kind, Once, Run};
use crew::live::{self, PACKAGE_STEPS, Record, Step, StepOutput, Summary, Watch};
use crew::pc::{Emit, Pc, Stopper};
use crew::settings::Settings;
use crew::sounds::Sound;
use crew::step::{Ended, Fix, Mark, ended, verb};
use crew::{changes, checks, restore, saves, sticks, topgrade, tr};

use crate::app::App;
use crate::bridge::{Bridge, How, Work};
use crate::output::Part;
use crate::prompt::Ask;
use crate::rows::{FixList, PERMANENT};

/// These need the package manager for themselves.
const ALONE: [&str; 6] = ["unneeded", "kernels", "upgrade", "clean", "var-cache", "apt-lists"];

pub fn not_now() -> String {
    tr!("A scheduled run, or a step of a window that was closed, is still at work. Try again when it has finished.")
}

pub fn busy() -> String {
    tr!("Something else is still running. Try again when it has finished.")
}

/// When it was free at the question, and isn't at the answer.
pub fn meanwhile() -> String {
    tr!("Another step has started meanwhile, so nothing was changed. Try again when that is done.")
}

/// A list of tick boxes with its own button that runs what is ticked, and what came out.
pub struct Panel {
    pub list: FixList,
    /// What its runs are called in the history.
    pub kind: Kind,
    /// Of a profile.
    pub name: String,
    pub outcome: String,
    /// Some steps failed, and can be tried again.
    pub again: bool,
    pub run: Option<Run>,
    /// What the page does after a run.
    pub after: fn(&mut App),
}

impl Panel {
    pub fn new(kind: Kind, after: fn(&mut App)) -> Panel {
        Panel { list: FixList::default(), kind, name: String::new(), outcome: String::new(), again: false, run: None, after }
    }
    /// The list was made again, so the last result doesn't belong to it any more.
    pub fn renew(&mut self) {
        self.outcome.clear();
        self.again = false;
    }
    fn state(&mut self, row: usize, mark: Option<Mark>, words: impl Into<String>) {
        if let Some(row) = self.list.rows.get_mut(row) {
            (row.mark, row.state) = (mark, words.into());
        }
    }
}

/// Where a panel is. A job can only find it from the window.
pub type Place = fn(&mut App) -> &mut Panel;
/// How something begins again, once nothing is in the way any more. `apply` is one.
pub type Begin = fn(&mut App, Place);

// ---------- another package manager ----------------------------------------

/// Another package manager is at work. It comes from the helper's "who": name|seconds|whose|what it does.
#[derive(Clone, Debug, PartialEq)]
pub struct InTheWay {
    pub name: String,
    seconds: u64,
    ours: bool,
    downloading: bool,
}
impl InTheWay {
    fn read(line: &str) -> InTheWay {
        let mut parts = line.split('|');
        let mut part = || parts.next().unwrap_or("");
        let name = match part() {
            "packagekitd" => tr!("the software center (PackageKit)"),
            "dnf5daemon-serv" => tr!("the software center (dnf5daemon)"),
            "unattended-upgr" => tr!("the automatic updates"),
            "Zypp-main" => "zypper".into(),
            other => other.into(),
        };
        InTheWay { name, seconds: part().parse().unwrap_or(0), ours: part() == "ours", downloading: part() == "download" }
    }
    fn time(&self) -> String {
        live::minutes(self.seconds as f64)
    }
    fn words(&self) -> String {
        tr!("Already at work: {name}, for {time}.", name = self.name, time = self.time())
    }
}

/// Why a job didn't come to its end.
#[derive(Clone, Debug, PartialEq)]
pub enum Halt {
    InTheWay(InTheWay),
    Words(String),
}
impl From<crew::admin::Trouble> for Halt {
    fn from(why: crew::admin::Trouble) -> Halt {
        Halt::Words(why.words().into())
    }
}
impl std::fmt::Display for Halt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Halt::InTheWay(other) => f.write_str(&other.words()),
            Halt::Words(text) => f.write_str(text),
        }
    }
}

/// Says which other package manager is at work, if there is one.
pub fn look_who(work: &Work) -> Result<(), Halt> {
    let (_, found) = work.admin.ask(&work.pc, "who")?;
    found.first().map_or(Ok(()), |line| Err(Halt::InTheWay(InTheWay::read(line))))
}

// ---------- the lists and the question ---------------------------------------

/// For each step that removes something: what it would remove, or why that can't be said.
#[derive(Default)]
struct Lists {
    shown: BTreeMap<String, Vec<String>>,
    errors: BTreeMap<String, (i32, String)>,
}

/// Runs what is ticked, once the user has seen the lists and said yes.
pub fn apply(app: &mut App, place: Place) {
    if app.bridge.job.is_some() {
        return;
    }
    let panel = place(app);
    let rows: Vec<(usize, Fix)> = panel.list.rows.iter().enumerate().filter(|(_, r)| r.on && !r.done).map(|(n, r)| (n, r.fix.clone())).collect();
    if rows.is_empty() {
        panel.outcome = tr!("Tick at least one box first.");
        return;
    }
    panel.list.rows.iter_mut().for_each(|r| r.reset());
    rows.iter().filter_map(|(_, fix)| fix.stop.as_ref()).for_each(Stopper::renew);
    panel.renew();
    let root = rows.iter().any(|(_, f)| f.root);
    let doing = if root && !app.bridge.admin.running() { tr!("Waiting for your password") } else { tr!("Preparing") };
    let fixes: Vec<Fix> = rows.iter().map(|(_, f)| f.clone()).collect();
    app.bridge.start(
        How::doing(doing),
        move |work| prepare(work, &fixes),
        move |app, result| {
            let halt = match result {
                Ok(Ok(lists)) => return ready(app, place, rows, lists),
                Ok(Err(halt)) => halt,
                Err(why) => Halt::Words(why),
            };
            match halt {
                Halt::InTheWay(other) => in_the_way(app, place, &other, apply),
                Halt::Words(text) => place(app).outcome = text,
            }
        },
    );
}

/// Gets admin rights if needed, then lists what the removal steps would remove.
fn prepare(work: &Work, fixes: &[Fix]) -> Result<Lists, Halt> {
    if fixes.iter().any(|f| f.root) {
        work.admin.start(&work.pc)?;
    }
    if fixes.iter().any(|f| ALONE.contains(&f.id.as_str()) || ["install", "add-source"].contains(&f.verb())) {
        look_who(work)?;
    }
    let mut lists = Lists::default();
    for fix in fixes.iter().filter(|f| f.has_preview) {
        work.doing(tr!("Listing: {title}", title = fix.title));
        let mut lines: Vec<String> = vec![];
        let code = match &fix.preview {
            Some(preview) if !fix.root => preview(&work.pc, &mut lines).code,
            _ => work.admin.act(&work.pc, &format!("preview-{}", fix.id), &mut lines, &mut |_, _| {})?,
        };
        if code == ended::DONE {
            lists.shown.insert(fix.id.clone(), lines);
        } else {
            lists.errors.insert(fix.id.clone(), (code, lines.join("\n")));
        }
    }
    Ok(lists)
}

fn ready(app: &mut App, place: Place, rows: Vec<(usize, Fix)>, lists: Lists) {
    let panel = place(app);
    let (mut todo, mut reasons) = (vec![], vec![]);
    for (n, fix) in rows {
        let (code, text) = lists.errors.get(&fix.id).cloned().unwrap_or_default();
        match code {
            ended::BLOCKED => panel.state(n, Some(Mark::Skip), text),
            ended::LOCKED | ended::KEPT | ended::HELD | ended::BUSY => {
                let (mark, words) = fix.outcome(&code.into());
                panel.state(n, Some(mark), words);
                reasons.push(text);
                if code == ended::BUSY {
                    panel.list.rows[n].failed = true;
                    panel.again = true;
                }
            }
            ended::DONE if fix.has_preview && lists.shown.get(&fix.id).is_none_or(|l| l.is_empty()) => {
                let words = match () {
                    () if fix.deletes => tr!("Nothing to delete"),
                    () if fix.id == "firmware" || fix.verb() == "install" => tr!("Nothing to install"),
                    () if fix.id == topgrade::ID => tr!("Nothing to update"),
                    () => tr!("Nothing to remove"),
                };
                panel.list.rows[n].finish(&Ended::with(ended::DONE, words));
            }
            ended::DONE => todo.push((n, fix)),
            _ => {
                panel.state(n, Some(Mark::Fail), tr!("Couldn't list"));
                reasons.push(tr!("{title}: couldn't make the list.\n{text}", title = fix.title, text));
            }
        }
    }
    let reasons: Vec<Part> = reasons.into_iter().filter(|r| !r.is_empty()).map(Part::Text).collect();
    if todo.is_empty() {
        let real = lists.errors.values().any(|(code, _)| ![ended::BLOCKED, ended::LOCKED, ended::KEPT, ended::HELD].contains(code));
        panel.outcome = match () {
            () if real => tr!("The list couldn't be made. See the live output."),
            () if !lists.errors.is_empty() => tr!("Nothing was changed. The reason is next to each box."),
            () => tr!("Nothing to do."),
        };
        if !reasons.is_empty() {
            app.bridge.tell_all(&tr!("LEFT OUT"), reasons);
        }
        return;
    }
    let fixes: Vec<&Fix> = todo.iter().map(|(_, f)| f).collect();
    let mut ask = what_happens(&app.bridge.pc, &fixes, &lists.shown);
    if !reasons.is_empty() {
        let title = std::mem::replace(&mut ask.title, tr!("LEFT OUT"));
        let parts = std::mem::take(&mut ask.parts);
        ask.parts = reasons.into_iter().chain([Part::Title(title)]).chain(parts).collect();
    }
    app.bridge.ask(ask, move |app, yes| {
        if yes {
            run_fixes(app, place, todo, lists.shown);
        } else {
            place(app).outcome = tr!("Cancelled. Nothing was changed.");
        }
    });
}

/// Says exactly what is about to happen, with the full list of packages and files that would go, and a second question when something can't
/// be brought back.
pub fn what_happens(pc: &Pc, fixes: &[&Fix], lists: &BTreeMap<String, Vec<String>>) -> Ask {
    let mut out = String::new();
    for (n, f) in fixes.iter().enumerate() {
        let _ = writeln!(out, "  {}. {}", n + 1, f.title);
        // whoever says yes to a source says yes to its address and its key, and not only to a name
        for line in f.note.lines().filter(|_| f.verb() == "add-source") {
            let _ = writeln!(out, "     {line}");
        }
    }
    let mut ask = Ask::new("").title(tr!("WHAT WILL HAPPEN")).part(tr!("These steps will run, in this order:")).part(out.trim_end_matches('\n'));
    for f in fixes.iter().filter(|f| !f.confirm.is_empty()) {
        ask = ask.warn(&f.confirm);
    }
    let mut lost: Vec<&str> = fixes.iter().map(|f| &f.lost[..]).filter(|text| !text.is_empty()).collect();
    lost.dedup();
    ask = lost.into_iter().fold(ask, |ask, text| ask.warn(text));
    let listed = |f: &&&Fix| lists.get(&f.id).is_some_and(|l| !l.is_empty());
    let (firmware, others): (Vec<&Fix>, Vec<&Fix>) = fixes.iter().filter(listed).copied().partition(|f| f.id == "firmware" && !f.deletes);
    let (files, others): (Vec<&Fix>, Vec<&Fix>) = others.into_iter().partition(|f| f.deletes);
    let (commands, packages): (Vec<&Fix>, Vec<&Fix>) = others.into_iter().partition(|f| f.id == topgrade::ID);
    let (new, packages): (Vec<&Fix>, Vec<&Fix>) = packages.into_iter().partition(|f| f.verb() == "install");
    if !new.is_empty() {
        ask = ask.part(tr!("These packages will be installed, with all that they need."));
    }
    if !packages.is_empty() {
        ask = ask.part(tr!("These packages will be removed. If you recognize something you use, answer no and untick that step."));
    }
    if !files.is_empty() {
        ask = ask.warn(tr!("Everything listed here will be deleted for good. It does not go to the Trash."));
        ask = ask.part(restore::holds(pc).unwrap_or_default());
    }
    if !firmware.is_empty() {
        ask = ask.part(tr!("Read the notes next to the firmware updates. If one mentions a recovery key, have that key at hand first."));
    }
    if let Some(f) = commands.first() {
        ask = ask.part(tr!("Topgrade runs these commands, with your own rights and not as admin. Some tools look for updates only then, and can do more than what stands here."));
        if let Some(program) = topgrade::asks_for_root(&lists[&f.id]) {
            ask = ask.warn(tr!("Commands with \"{program}\" need admin rights. Topgrade never gets them here, so these will fail.", program));
        }
    }
    let only_files = files.len() == fixes.len();
    for f in new.iter().chain(&packages).chain(&files).chain(&firmware).chain(&commands) {
        let list = &lists[&f.id];
        let mut text = if f.deletes {
            format!("  {}:", f.title)
        } else {
            format!("  {} ({}):", f.title, list.iter().filter(|row| !row.starts_with("# ")).count())
        };
        if f.group == PERMANENT && !f.note.is_empty() {
            let _ = write!(text, "\n    {}", tr!("You lose: {note}", note = f.note));
        }
        for row in list {
            // a name with a line end in it stays below its step
            let _ = write!(text, "\n    {}", row.replace('\n', "\u{fffd}"));
        }
        ask = ask.part(text);
    }
    ask.question = if only_files { tr!("Delete all of this?") } else { tr!("Apply these changes?") };
    let lost: Vec<String> = fixes.iter().filter(|f| f.group == PERMANENT).map(|f| format!("  {}", f.title)).collect();
    if !lost.is_empty() {
        ask.sure = Some(for_good(lost.join("\n")));
    }
    ask
}

/// The second question, for what can't be brought back.
pub fn for_good(list: String) -> (Vec<Part>, String) {
    (vec![Part::Warn(tr!("This can't be brought back:")), list.into()], tr!("Delete it for good?"))
}

/// Only one package manager can work at a time. Never waits for it in silence: says who it is, and lets the user choose.
pub fn in_the_way(app: &mut App, place: Place, other: &InTheWay, begin: Begin) {
    let can_stop = other.ours && other.downloading;
    let mut more = if other.ours { tr!("An earlier Tux Crew window or a scheduled run started it. ") } else { String::new() };
    more += &if can_stop {
        tr!("It is still downloading, so it can be stopped safely.")
    } else {
        tr!("It may be installing right now, so let it finish. If it is an app that you have open, you can also close that app.")
    };
    let ask = Ask::new(tr!("Wait until it has finished?"))
        .title(tr!("SOMETHING ELSE IS UPDATING"))
        .warn(format!("{}{}", other.words(), tr!(" Only one can work at a time.")))
        .part(more);
    let name = other.name.clone();
    app.bridge.ask(ask, move |app, wait| match () {
        () if wait => wait_or_stop(app, place, &name, false, begin),
        () if can_stop => app.bridge.ask(Ask::new(tr!("Stop that download, then?")), move |app, stop| match stop {
            true => wait_or_stop(app, place, &name, true, begin),
            false => place(app).outcome = tr!("Cancelled. Nothing was changed."),
        }),
        () => place(app).outcome = tr!("Cancelled. Nothing was changed."),
    });
}

fn wait_or_stop(app: &mut App, place: Place, name: &str, stop: bool, begin: Begin) {
    let mut how = How::doing(if stop { tr!("Stopping the other download") } else { tr!("Waiting for {name}", name) });
    how.stoppable = !stop;
    let work = move |work: &Work| -> Result<(), String> {
        if stop {
            let (code, said) = work.admin.ask(&work.pc, "stop-download").map_err(|e| e.to_string())?;
            return if code == ended::DONE { Ok(()) } else { Err(said.join(" ")) };
        }
        while !work.stopped() {
            match look_who(work) {
                Ok(()) => return Ok(()),
                Err(Halt::InTheWay(e)) => {
                    let text = tr!("Waiting for {name}, which has been at work for {time}", name = e.name, time = e.time());
                    work.act(move |app| {
                        if let Some(job) = &mut app.bridge.job {
                            job.doing = text;
                        }
                    });
                }
                Err(e) => return Err(e.to_string()),
            }
            for _ in 0..20 {
                if !work.stopped() {
                    work.pc.sleep(0.1);
                }
            }
        }
        Err(tr!("Cancelled. Nothing was changed."))
    };
    app.bridge.start(how, work, move |app, result| match result.and_then(|r| r) {
        Ok(()) => begin(app, place),
        Err(why) => place(app).outcome = why,
    });
    if let Some(job) = &mut app.bridge.job {
        job.stop_words = Some(tr!("Stop waiting"));
    }
}

/// Runs only what failed last time, through the same list and confirmation.
pub fn try_again(app: &mut App, place: Place) {
    for row in &mut place(app).list.rows {
        row.on = row.failed;
    }
    apply(app, place);
}

// ---------- the run ----------------------------------------------------------

/// A step hears itself: what it printed, and what the helper says besides.
fn listen(work: &Work, line: &str) {
    let line = line.to_string();
    work.act(move |app| {
        let now = app.bridge.pc.steady();
        if let Some(job) = &mut app.bridge.job {
            job.heard = Instant::now();
            if let Some(download) = &mut job.download {
                download.line(&line, now);
            }
        }
    });
}

fn news(work: &Work, place: Option<(Place, usize)>, what: &str, value: &str) {
    let (what, value) = (what.to_string(), value.to_string());
    work.act(move |app| {
        let now = app.bridge.pc.steady();
        match what.as_str() {
            "PHASE" => {
                app.bridge.set_phase(&value);
                if let Some((place, row)) = place {
                    let words = if value == "download" { tr!("Downloading…") } else { tr!("Installing…") };
                    place(app).state(row, None, words);
                }
            }
            "GOT" => {
                if let Some(download) = app.bridge.job.as_mut().and_then(|j| j.download.as_mut()) {
                    download.got(value.parse().unwrap_or(0), now);
                }
            }
            "COUNT" => {
                let mut numbers = value.split(' ').map(|n| n.parse::<i64>().unwrap_or(0));
                let (done, total) = (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0));
                if let Some(job) = &mut app.bridge.job {
                    (job.counted, job.heard) = (tr!("{done:,} of {total:,} packages", done, total), Instant::now());
                }
            }
            "TRIAL" => app.bridge.try_out(value.parse().unwrap_or(0)),
            _ => {}
        }
    });
}

/// The window follows the processes of a step from now on.
fn begin(app: &mut App, fix: &Fix, row: Option<(Place, usize)>) {
    if let Some((place, row)) = row {
        place(app).state(row, None, tr!("Running…"));
    }
    app.bridge.set_phase("");
    app.bridge.set_doing(fix.title.clone());
    let root = if fix.root { app.bridge.admin.pid() } else { std::process::id() as i32 };
    let watch = Watch::new(&app.bridge.pc, root, fix.root, Instant::now());
    if let Some(job) = &mut app.bridge.job {
        (job.watch, job.changing, job.root_step) = (Some(watch), true, fix.root);
        job.fix.clone_from(&fix.id);
        job.stop_words = match fix.verb() {
            "scrub" => Some(tr!("Stop the disk check")),
            topgrade::ID => Some(tr!("Stop Topgrade")),
            sticks::WRITE => Some(tr!("Stop writing")),
            // it is stopped in the middle, and not after it
            _ if fix.stop.is_some() && !fix.root => Some(tr!("Stop")),
            _ => None,
        };
        job.follow(fix.stop.clone());
    }
}

fn locked<T>(lock: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a run knows so far. The window writes it down when it is closed before the end.
struct SoFar {
    kind: Kind,
    name: String,
    log: String,
    began: Instant,
    summary: Mutex<Summary>,
    once: Once,
}
impl SoFar {
    fn write(&self, pc: &Pc) -> Run {
        let mut summary = locked(&self.summary);
        if summary.seconds == 0.0 {
            summary.seconds = self.began.elapsed().as_secs_f64();
        }
        let run = history::of(pc, self.kind, &summary, &self.log, &self.name);
        drop(summary);
        self.once.write(pc, run.clone());
        run
    }
    fn cut_short(&self, pc: &Pc, title: &str, cancelled: bool) {
        let mut summary = locked(&self.summary);
        summary.seconds = self.began.elapsed().as_secs_f64();
        let mut run = history::of(pc, self.kind, &summary, &self.log, &self.name);
        drop(summary);
        let text = run.text;
        run.text = if cancelled {
            tr!("{text}\n  CLOSED   {title}: the download was cancelled, so nothing was installed. The steps after it were skipped.", text, title)
        } else {
            tr!("{text}\n  CLOSED   {title}: it finishes in the background. The steps after it were skipped.", text, title)
        };
        run.headline = tr!("The window was closed during this run.");
        if !self.name.is_empty() {
            run.headline = format!("{}: {}", self.name, run.headline);
        }
        self.once.write(pc, run);
    }
}

/// Runs these rows of the panel. What they do was shown and confirmed before. lists: what the user has seen, for the log.
pub fn run_fixes(app: &mut App, place: Place, rows: Vec<(usize, Fix)>, lists: BTreeMap<String, Vec<String>>) {
    if app.bridge.job.is_some() {
        place(app).outcome = meanwhile();
        return;
    }
    if !app.bridge.take_turn() {
        place(app).outcome = not_now();
        return;
    }
    app.bridge.show_output(4); // what was asked stays above what happens now
    let panel = place(app);
    let (kind, name) = (panel.kind, panel.name.clone());
    for (n, _) in &rows {
        panel.state(*n, None, tr!("Waiting"));
    }
    let screen = app.bridge.open_screen();
    let steps = rows.len();
    let verbs: Vec<String> = rows.iter().map(|(_, fix)| fix.verb().to_string()).collect();
    let work = move |work: &Work| {
        let pc = &work.pc;
        let mut log = Log::new(pc, kind.word());
        let so_far = Arc::new(SoFar { kind, name, log: log.place(), began: Instant::now(), summary: Mutex::default(), once: Once::default() });
        // this comes from the window's own thread, while the steps are still at work
        let (theirs, their_pc) = (so_far.clone(), pc.clone());
        let titles: BTreeMap<String, String> =
            rows.iter().map(|(_, f)| (f.id.clone(), f.title.clone())).chain([(restore::ID.to_string(), restore::title())]).collect();
        work.act(move |app| {
            if let Some(job) = &mut app.bridge.job {
                job.changing = true;
            }
            app.bridge.on_close(move |fix, cancelled| {
                theirs.cut_short(&their_pc, titles.get(fix).map_or("", String::as_str), cancelled);
            });
        });
        let ended = crate::bridge::whole(|| steps_of(work, place, &rows, &lists, &so_far, screen, &mut log));
        let run = so_far.write(pc); // also when something broke: what was done until then counts
        ended.map(|()| run)
    };
    app.bridge.start(How::doing(tr!("Starting")).steps(steps).stoppable(), work, move |app, result| {
        let run = match result.and_then(|r| r) {
            Ok(run) => run,
            Err(why) => {
                place(app).outcome = tr!("Stopped: {error}", error = why);
                app.bridge.chime(Sound::Fail);
                return;
            }
        };
        app.pages.changed_by(verbs.iter().map(String::as_str));
        let after = place(app).after;
        after(app);
        let panel = place(app);
        panel.again = panel.list.rows.iter().any(|r| r.failed);
        let failed: Vec<&str> = panel.list.rows.iter().filter(|r| r.failed).map(|r| r.fix.title.as_str()).collect();
        let headline = run.headline.strip_prefix(&format!("{}: ", run.name)).unwrap_or(&run.headline); // its card has the name already
        let mut text = tr!("Finished: {text}.", text = headline.trim_end_matches('.'));
        if !failed.is_empty() {
            text += &tr!(" Failed: {names}. The live output says why.", names = failed.join(", "));
        }
        text += &tr!("\nLog: {path}", path = run.log);
        panel.outcome = text;
        let sound = if failed.is_empty() { Sound::Done } else { Sound::Fail };
        panel.run = Some(run.clone());
        app.bridge.show_summary(run);
        app.bridge.chime(sound);
    });
}

/// Does them one after the other.
fn steps_of(
    work: &Work,
    place: Place,
    rows: &[(usize, Fix)],
    lists: &BTreeMap<String, Vec<String>>,
    so_far: &SoFar,
    screen: Arc<crew::term::Screen>,
    log: &mut Log,
) {
    let pc = &work.pc;
    let packages = rows.iter().any(|(_, f)| PACKAGE_STEPS.contains(&f.verb()));
    let now = changes::Now { pc, pm: work.system.pm };
    let before = live::state(pc, &now, packages);
    let settings = Settings::of(pc);
    let mut todo: BTreeSet<&str> = rows.iter().map(|(_, f)| f.id.as_str()).collect();
    let running = Rc::new(RefCell::new(String::new()));
    let (heard, notes) = (running.clone(), screen.clone());
    let mut explain = Explainer::default();
    // the approved lists are only for the log
    let shared = Rc::new(RefCell::new(log));
    let mut record = Shared(shared.clone());
    let mut emit = StepOutput::new(screen, &mut record, |line| {
        listen(work, line);
        if *heard.borrow() == "upgrade"
            && let Some(note) = explain.explain(line)
        {
            notes.note(&note, crew::term::Style::Plain);
        }
    });
    if work.typed() > 0 {
        emit.line("");
    }
    let mut without_point = false;
    for (n, fix) in rows {
        let row = *n;
        work.heading("");
        if restore::CHANGING.contains(&fix.verb()) && !work.stopped() && restore::wanted(pc, &work.system, &settings, todo.iter()) {
            todo.clear(); // one is enough for the whole run
            let (step, go_on) = restore_point(work, &mut emit);
            locked(&so_far.summary).steps.push(step);
            if !go_on {
                without_point = true;
                work.stop();
            }
        }
        if work.stopped() {
            emit.line(&match without_point {
                true => tr!("== {title}: skipped, because there is no restore point", title = fix.title),
                false => tr!("== {title}: skipped, you pressed Stop", title = fix.title),
            });
            locked(&so_far.summary).steps.push(Step::new(&fix.title, Mark::Skip, tr!("Skipped"), 0.0));
            work.act(move |app| place(app).state(row, Some(Mark::Skip), tr!("Skipped")));
            work.step();
            continue;
        }
        let now = fix.clone();
        work.act(move |app| begin(app, &now, Some((place, row))));
        emit.last.clear();
        emit.line(&format!("== {}", fix.title));
        if let Some(list) = lists.get(&fix.id).filter(|l| !l.is_empty()) {
            let rows: String = list.iter().map(|p| format!("  {p}\n")).collect();
            shared.borrow_mut().write(&(tr!("Approved list:\n") + rows.trim_end()));
        }
        running.replace(fix.id.clone());
        let (begun, typed) = (Instant::now(), work.typed());
        // one broken step must not leave the others without an answer
        let end = crate::bridge::whole(|| run_one(work, fix, &mut emit, Some((place, row)))).unwrap_or_else(|why| {
            emit.line(&why);
            ended::FAILED.into()
        });
        running.replace(String::new());
        if work.typed() == typed && end.code == ended::DONE {
            emit.line(&by_ourselves());
        }
        emit.ended();
        let step = live::ended(fix, &end, begun.elapsed(), &emit);
        let words = match step.kind {
            Mark::Fail if end.words.is_none() => tr!("FAILED (code {code})", code = end.code),
            _ => step.words.clone(),
        };
        locked(&so_far.summary).steps.push(step);
        emit.line(&format!("== {}: {words}\n", fix.title));
        work.act(move |app| {
            if let Some(row) = place(app).list.rows.get_mut(row) {
                row.finish(&end);
            }
        });
        work.step();
    }
    work.heading(&tr!("Making the summary"));
    work.act(|app| {
        app.bridge.set_phase("");
        app.bridge.set_doing(tr!("Making the summary"));
        if let Some(job) = &mut app.bridge.job {
            (job.watch, job.stoppable, job.root_step) = (None, false, false);
        }
    });
    let after = live::state(pc, &now, packages);
    let system = checks::check_system(pc, &work.system);
    let mut summary = locked(&so_far.summary);
    summary.attention.append(&mut emit.needs);
    summary.compare(pc, &before, &after, &system);
    summary.seconds = so_far.began.elapsed().as_secs_f64();
    let text = summary.text(0);
    drop(summary);
    emit.ended();
    drop(emit);
    shared.borrow_mut().write(&text);
}

/// Below a step for which nothing was typed. A shell takes such a line as a remark.
fn by_ourselves() -> String {
    tr!("# Tux Crew did this itself, without a command.")
}

/// The log of a run, for the steps and for what is only written there.
struct Shared<'a>(Rc<RefCell<&'a mut Log>>);
impl Record for Shared<'_> {
    fn write(&mut self, line: &str) {
        self.0.borrow_mut().write(line);
    }
}

fn run_one(work: &Work, fix: &Fix, emit: &mut StepOutput, row: Option<(Place, usize)>) -> Ended {
    let pc = &work.pc;
    let mut tell = |what: &str, value: &str| news(work, row, what, value);
    if let Some(digest) = &fix.digest {
        emit.line(&tr!("Comparing every installed file with its package. Differences are listed at the end."));
        let mut raw: Vec<String> = vec![];
        let (report, code) = match work.admin.act(pc, &fix.id, &mut raw, &mut tell) {
            Ok(ended::DONE) => digest(pc, &raw),
            Ok(code) => (raw, code),
            Err(e) => (vec![e.to_string()], ended::FAILED),
        };
        report.iter().for_each(|line| emit.line(line));
        return code.into();
    }
    if fix.root {
        return match work.admin.act(pc, &fix.id, emit, &mut tell) {
            Ok(code) => code.into(),
            Err(e) => {
                emit.line(e.words());
                ended::FAILED.into()
            }
        };
    }
    fix.job.as_ref().map_or(ended::MISSING.into(), |job| job(pc, emit))
}

/// Right before the first step that changes the system. When it can't be made, the user decides what happens. False: not without one.
fn restore_point(work: &Work, emit: &mut StepOutput) -> (Step, bool) {
    let fix = restore::fix(&work.pc);
    let (begun, now) = (Instant::now(), fix.clone());
    work.act(move |app| {
        begin(app, &now, None);
        if let Some(job) = &mut app.bridge.job {
            job.watch = None;
        }
    });
    emit.line(&format!("== {}", fix.title));
    let mut said: Vec<String> = vec![];
    let code = work.admin.act(&work.pc, "restore-point auto", &mut said, &mut |_, _| {}).unwrap_or_else(|e| {
        said.push(e.to_string());
        ended::FAILED
    });
    said.iter().for_each(|line| emit.line(line));
    emit.ended();
    let mut step = live::ended(&fix, &code.into(), begun.elapsed(), emit);
    let mut go_on = true;
    if code == ended::MISSING {
        // it can't be made here at all, such as with a swap file. No reason to ask every time
        if !said.is_empty() {
            step.words = said.join(" ");
        }
    } else if code != ended::DONE && !work.stopped() {
        let why: Vec<&str> = said.iter().map(|line| line.strip_prefix("Needs you: ").unwrap_or(line)).collect();
        let ask = Ask::new(tr!("No restore point could be made. Go on without one?"))
            .part(why.join(" "))
            .part(tr!("The next steps change system files. Without a restore point, you can't copy the old ones back."));
        go_on = work.ask(ask);
    }
    let words = if step.kind == Mark::Fail { "FAILED".into() } else { step.words.clone() };
    emit.line(&format!("== {}: {words}\n", fix.title));
    (step, go_on)
}

// ---------- one repair, with its own button -----------------------------------

/// Asks first, unless nothing is lost by it, and runs one step. `after` comes whether it worked or not.
pub fn run_one_fix(bridge: &mut Bridge, fix: &Fix, after: impl FnOnce(&mut App) + Send + 'static) {
    if bridge.job.is_some() {
        return;
    }
    match () {
        () if fix.free => start_one(bridge, fix, after),
        () if fix.has_preview => list_first(bridge, fix, after),
        () => ask_first(bridge, fix, vec![], after),
    }
}

/// Finds out what would go, and shows that with the question.
fn list_first(bridge: &mut Bridge, fix: &Fix, after: impl FnOnce(&mut App) + Send + 'static) {
    let doing = if fix.root && !bridge.admin.running() { tr!("Waiting for your password") } else { tr!("Preparing") };
    let (one, fix) = (fix.clone(), fix.clone());
    bridge.start(
        How::doing(doing),
        move |work| prepare(work, std::slice::from_ref(&one)),
        move |app, result| {
            let mut lists = match result {
                Ok(Ok(lists)) => lists,
                Ok(Err(halt)) => return app.bridge.tell(halt.to_string()),
                Err(why) => return app.bridge.tell(why),
            };
            if let Some((code, text)) = lists.errors.remove(&fix.id) {
                let words = fix.outcome(&code.into()).1;
                return app.bridge.tell_all(&fix.title.to_uppercase(), [text, words].into_iter().filter(|t| !t.is_empty()).map(Part::Text).collect());
            }
            match lists.shown.remove(&fix.id).unwrap_or_default() {
                list if list.is_empty() => app.bridge.tell(if fix.deletes { tr!("Nothing to delete") } else { tr!("Nothing to do.") }),
                list => ask_first(&mut app.bridge, &fix, list, after),
            }
        },
    );
}

/// list: what would go, as far as that can be listed.
fn ask_first(bridge: &mut Bridge, fix: &Fix, list: Vec<String>, after: impl FnOnce(&mut App) + Send + 'static) {
    if fix.ask.is_none() {
        return ask_about(bridge, fix, fix.question(&bridge.pc), list, after);
    }
    // it runs other programs to find that out, and the window doesn't wait for them
    let (one, fix) = (fix.clone(), fix.clone());
    bridge.start(
        How::doing(tr!("Preparing")),
        move |work| one.question(&work.pc),
        move |app, about| match about {
            Ok(about) => ask_about(&mut app.bridge, &fix, about, list, after),
            Err(why) => app.bridge.tell(why),
        },
    );
}

fn ask_about(bridge: &mut Bridge, fix: &Fix, about: String, list: Vec<String>, after: impl FnOnce(&mut App) + Send + 'static) {
    let about = if fix.grave { Part::Warn(about) } else { Part::Text(about) };
    let mut ask = Ask::new(format!("{}?", fix.title)).title(fix.title.to_uppercase()).part(about);
    if !list.is_empty() {
        // a name with a line end in it stays in its line
        let rows = list.iter().map(|row| format!("    {}", row.replace('\n', "\u{fffd}"))).collect::<Vec<_>>().join("\n");
        let what = match () {
            () if fix.deletes => tr!("These files go:"),
            () if fix.verb() == "install" => tr!("These packages will be installed:"),
            () if fix.verb() == saves::BACK => tr!("This happens to the files:"),
            () => tr!("This goes:"),
        };
        ask = ask.part(format!("{what}\n{rows}"));
    }
    ask = ask.warn(&fix.lost);
    if fix.root && !bridge.admin.running() {
        ask = ask.part(tr!("This needs your password."));
    }
    if fix.twice {
        ask.sure = Some(for_good(format!("  {}", fix.title)));
    }
    let fix = fix.clone();
    bridge.ask(ask, move |app, yes| {
        if !yes {
        } else if app.bridge.job.is_some() {
            app.bridge.tell(meanwhile());
        } else {
            start_one(&mut app.bridge, &fix, after);
        }
    });
}

/// So many seconds are long enough to go away meanwhile. A shorter step makes no sound.
const LONG: f64 = 10.0;

/// The sound after one step that took so many seconds.
fn sound_after(fix: &Fix, seconds: f64, result: &Result<Result<Ended, String>, String>) -> Option<Sound> {
    match result {
        _ if seconds < LONG => None,
        Ok(Ok(end)) if end.code == ended::STOPPED => None, // the user has just pressed the button
        Ok(Ok(end)) if fix.outcome(end).0 != Mark::Fail => Some(Sound::Done),
        _ => Some(Sound::Fail),
    }
}

fn start_one(bridge: &mut Bridge, fix: &Fix, after: impl FnOnce(&mut App) + Send + 'static) {
    if !bridge.take_turn() {
        bridge.tell(not_now());
        return;
    }
    bridge.show_output(4);
    let screen = bridge.open_screen();
    let waits = fix.root && !bridge.admin.running();
    let mut how = How::doing(if waits { tr!("Waiting for your password") } else { fix.title.clone() });
    how.stoppable = fix.stop.is_some();
    let (stopper, one) = (fix.stop.clone(), fix.clone());
    let begun = Arc::new(Mutex::new(bridge.pc.steady()));
    let started = begun.clone();
    let work = move |work: &Work| -> Result<Ended, String> {
        let pc = &work.pc;
        let fix = &one;
        work.heading("");
        if fix.root {
            work.admin.start(pc).map_err(|e| e.to_string())?;
            *locked(&started) = pc.steady(); // the time at the password window doesn't count
        }
        // while the password window was open. From here on the step itself would have to hear of it
        if work.stopped() {
            return Ok(ended::STOPPED.into());
        }
        let now = fix.clone();
        // not earlier: while the password window is open, closing ends it all
        work.act(move |app| begin(app, &now, None));
        let mut log: Box<dyn Diary> = if fix.record.is_empty() { Box::new(NoLog) } else { Box::new(Log::new(pc, verb(&fix.id))) };
        let once = Arc::new(Once::default());
        let place = log.place();
        let note = {
            let (once, pc, fix) = (once.clone(), pc.clone(), fix.clone());
            move |words: &str, said: &str, needs: &[String], failed: bool| {
                if let Some(kind) = Kind::of(&fix.record) {
                    let mut run = Run::new(&pc, kind, format!("{}: {words}.", fix.title), said, &place);
                    (run.attention, run.failed) = (needs.to_vec(), u64::from(failed));
                    once.write(&pc, run);
                }
            }
        };
        let mut record = Boxed(&mut *log);
        let last = Arc::new(Mutex::new(String::new())); // for when the window closes
        let heard = last.clone();
        let mut emit = StepOutput::new(screen, &mut record, move |line| {
            if !line.trim().is_empty() {
                *locked(&heard) = line.trim().into();
            }
            listen(work, line);
        });
        if restore::wanted(pc, &work.system, &Settings::of(pc), [&fix.id]) {
            if !restore_point(work, &mut emit).1 {
                work.stop();
            }
            if work.stopped() {
                return Ok(ended::STOPPED.into());
            }
            let now = fix.clone();
            work.act(move |app| begin(app, &now, None));
        }
        let closed = note.clone();
        work.act(move |app| {
            app.bridge.on_close(move |_, cancelled| {
                let said = locked(&last).clone();
                let words = if cancelled {
                    tr!("the window was closed, and the download was cancelled, so nothing was installed")
                } else {
                    tr!("the window was closed, and it finishes in the background")
                };
                closed(&words, &said, &[], false);
            });
        });
        emit.line(&format!("== {}", fix.title));
        // some have a part that needs no password, and one that does
        let mut ends: Vec<Ended> = vec![];
        let typed = work.typed();
        let ended = crate::bridge::whole(|| {
            if let Some(job) = &fix.job {
                ends.push(job(pc, &mut emit));
            }
            if fix.root && work.stopped() {
                ends.push(ended::STOPPED.into());
            } else if fix.root {
                let code = work.admin.act(pc, &fix.id, &mut emit, &mut |what, value| news(work, None, what, value));
                ends.push(code.map_err(|e| e.to_string())?.into());
            }
            Ok(())
        });
        if let Err(why) = ended.and_then(|r| r) {
            note(&tr!("failed"), &why, &emit.needs, true);
            return Err(why);
        }
        let mut end = ends.into_iter().max_by_key(|end| end.code).unwrap_or(ended::MISSING.into());
        if work.stopped() && end.code != ended::DONE {
            end = ended::STOPPED.into();
        }
        let said = emit.last.clone();
        if work.typed() == typed && end.code == ended::DONE {
            emit.line(&by_ourselves());
        }
        emit.ended();
        let good = end.code == ended::DONE;
        let (mark, how) = fix.outcome(&end);
        let words = match mark {
            Mark::Fail if end.words.is_none() => tr!("FAILED (code {code})", code = end.code),
            _ if good && end.words.is_none() => tr!("Done"),
            _ => how.clone(),
        };
        emit.line(&format!("== {}: {words}\n", fix.title));
        emit.ended();
        let how = match mark {
            _ if good => tr!("done"),
            Mark::Fail if end.words.is_none() => tr!("failed"),
            _ => how,
        };
        note(&how, &said, &emit.needs, mark == Mark::Fail);
        Ok(end)
    };
    let fix = fix.clone();
    bridge.start(how, work, move |app, result| {
        let seconds = app.bridge.pc.steady() - *locked(&begun);
        if let Some(sound) = sound_after(&fix, seconds, &result) {
            app.bridge.chime(sound);
        }
        app.bridge.worked = matches!(&result, Ok(Ok(end)) if end.code == ended::DONE);
        app.pages.changed_by([fix.verb()]);
        let part = match result.and_then(|r| r) {
            Ok(end) if end.code == ended::STOPPED => {
                Part::Text(if fix.stop.is_some() { tr!("Stopped.") } else { tr!("Stopped. Nothing was changed.") })
            }
            Err(why) => Part::Warn(why),
            Ok(end) if end.code == ended::DONE => {
                let words = match end.words {
                    Some(words) => format!("{words}."),
                    None if !fix.fine.is_empty() => fix.fine.clone(),
                    None => tr!(
                        "Done. {note}",
                        note = if ["nvidia", "boot-image"].contains(&fix.id.as_str()) { tr!("Restart the PC to finish.") } else { String::new() }
                    ),
                };
                Part::Text(words.trim().into())
            }
            Ok(end) => match fix.outcome(&end) {
                (Mark::Fail, _) if end.words.is_none() => Part::Warn(tr!("This didn't work. What stands above says why.")),
                (_, words) if words.ends_with('.') => Part::Warn(words),
                (_, words) => Part::Warn(tr!("{words}. What stands above says why.", words)),
            },
        };
        app.bridge.tell(part);
        after(app);
    });
    if let Some(job) = &mut bridge.job {
        job.stopper = stopper;
        job.stop_words = Some(tr!("Stop"));
    }
}

struct Boxed<'a>(&'a mut dyn Diary);
impl Record for Boxed<'_> {
    fn write(&mut self, line: &str) {
        self.0.write(line);
    }
}

// ---------- one question to the admin helper -----------------------------------

/// Something the admin helper is asked in the background. The live output shows its commands, but it is no step with a result.
pub struct Question {
    pub action: String,
    /// What the line above the live output says meanwhile.
    pub words: String,
    /// It changes something, so no scheduled run may be at work, and it is finished when the window closes.
    pub changes: bool,
}
impl Question {
    pub fn new(action: impl Into<String>, words: impl Into<String>) -> Question {
        Question { action: action.into(), words: words.into(), changes: false }
    }
    pub fn changes(mut self) -> Question {
        self.changes = true;
        self
    }
}

/// `then` hears in the window what came out of it, or a sentence about what went wrong. `digest` works on what the helper said, in the
/// background, also when that was an error and the window was closed meanwhile.
pub fn ask_admin<T: Send + 'static>(
    bridge: &mut Bridge,
    question: Question,
    digest: impl FnOnce(&Pc, Result<Vec<String>, String>) -> Result<T, String> + Send + 'static,
    then: impl FnOnce(&mut App, Result<T, String>) + Send + 'static,
) {
    let refused = if bridge.job.is_some() {
        busy()
    } else if question.changes && !bridge.take_turn() {
        not_now()
    } else {
        let Question { action, words, changes } = question;
        let words = if bridge.admin.running() { words } else { tr!("Waiting for your password") };
        let work = move |work: &Work| {
            let mut lines: Vec<String> = vec![];
            let ended = work.admin.start(&work.pc).and_then(|()| work.admin.act(&work.pc, &action, &mut lines, &mut |_, _| {}));
            let said = match ended {
                Ok(ended::DONE) => Ok(lines),
                Ok(_) => {
                    let why: Vec<&str> = lines.iter().map(|line| line.strip_prefix("Needs you: ").unwrap_or(line)).collect();
                    Err(if why.is_empty() { tr!("That didn't work.") } else { why.join(" ") })
                }
                Err(why) => Err(why.to_string()),
            };
            digest(&work.pc, said)
        };
        bridge.start(How::doing(words), work, move |app, result| then(app, result.and_then(|r| r)));
        if let Some(job) = &mut bridge.job {
            job.changing = changes; // closed now, the process stays until this has ended
        }
        return;
    };
    bridge.later(move |app| then(app, Err(refused)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_long_step_is_heard() {
        let fix = Fix::admin("clean", "Clean", "");
        let heard = |seconds, code: i32| sound_after(&fix, seconds, &Ok(Ok(code.into())));
        assert_eq!((heard(LONG, ended::DONE), heard(LONG - 1.0, ended::DONE)), (Some(Sound::Done), None));
        assert_eq!((heard(60.0, ended::FAILED), heard(1.0, ended::FAILED)), (Some(Sound::Fail), None));
        assert_eq!(heard(60.0, ended::STOPPED), None, "the user has just stopped it");
        assert_eq!(sound_after(&fix, 60.0, &Ok(Err("no password".into()))), Some(Sound::Fail));
    }
}
