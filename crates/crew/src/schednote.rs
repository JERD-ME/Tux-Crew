// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What a scheduled run says and leaves behind: the notifications, the results of past runs, and the notes by which the run and the window talk about
//! the password. Nobody watches a run, so everything that matters has to be in one of these.

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::{Value, json};

use crate::admin::{Admin, Trouble};
use crate::files::keep_private;
use crate::history::{self, Run, born, interim};
use crate::live::Summary;
use crate::menuentry::menu_target;
use crate::names;
use crate::notices;
use crate::pc::{Pc, in_folder};
use crate::schedule::{self, Plan, State, delete, json_of, write_json};
use crate::step::Mark;
use crate::words::some_of;
use crate::{tr, trn};

/// So many past runs are kept.
const KEEP_RUNS: usize = 30;

// ---------- the notifications ---------------------------------------------------------

/// result: a click opens the summary.
pub(crate) fn notify(pc: &Pc, title: &str, text: &str, result: bool) -> bool {
    let app = menu_target(pc).filter(|_| result);
    notices::send(pc, title, text, app.as_deref().and_then(Path::to_str), false)
}

/// Privacy items are only counted: others can be looking at the screen, or it is locked.
fn named(titles: &[String], private: &HashSet<String>) -> Vec<String> {
    let (hidden, mut shown): (Vec<_>, Vec<_>) = titles.iter().cloned().partition(|title| private.contains(title));
    if !hidden.is_empty() {
        shown.push(trn!("{n} privacy item", "{n} privacy items", hidden.len()));
    }
    shown
}

/// asks: the steps that need the password.
pub(crate) fn start_words(names: &[String], asks: &[String], private: &HashSet<String>) -> String {
    let password = if asks.is_empty() { String::new() } else { tr!(" Your password is needed.") };
    some_of(&named(&[names, asks].concat(), private), 3) + "." + &password + &tr!(" You can keep using the PC.")
}

/// Title and text of the notification: what was done, and what needs attention. What failed or was skipped does.
pub(crate) fn end_words(summary: &Summary, private: &HashSet<String>) -> (String, String) {
    let told = |kind: Mark| {
        let steps = summary.steps.iter().filter(move |s| s.kind == kind && !private.contains(&s.title));
        steps.map(|s| format!("{}: {}", s.title, s.words)).collect::<Vec<_>>()
    };
    let left = summary.steps.iter().filter(|s| matches!(s.kind, Mark::Fail | Mark::Skip) && private.contains(&s.title)).count();
    let mut needs = [told(Mark::Fail), summary.attention.clone(), told(Mark::Skip)].concat();
    if left > 0 {
        needs.push(trn!("{n} privacy item was not deleted", "{n} privacy items were not deleted", left));
    }
    let done: Vec<String> = summary.steps.iter().filter(|s| matches!(s.kind, Mark::Ok | Mark::Warn)).map(|s| s.title.clone()).collect();
    let mut lines = vec![];
    if !done.is_empty() {
        lines.push(tr!("Done: {names}.", names = some_of(&named(&done, private), 4)));
    }
    if needs.is_empty() {
        lines.push(tr!("Nothing was found that needs your attention."));
        return (tr!("Scheduled run finished"), lines.join("\n"));
    }
    let short = |text: &String| if text.chars().count() <= 140 { text.clone() } else { text.chars().take(139).chain(['…']).collect() };
    lines.push(tr!("Needs attention:"));
    lines.extend(needs.iter().take(3).map(|need| format!("- {}", short(need))));
    if needs.len() > 3 {
        lines.push(format!("- {}", tr!("and {n} more in the summary", n = needs.len() - 3)));
    }
    let title = trn!("Scheduled run finished: {n} thing needs your attention", "Scheduled run finished: {n} things need your attention", needs.len());
    (title, lines.join("\n"))
}

// ---------- the results -----------------------------------------------------------------

/// Writes down what a run did. done: false while it still works, for the case that something ends it. Says which file it is.
pub(crate) fn remember(pc: &Pc, summary: &Summary, log: &str, manual: bool, done: bool) -> io::Result<PathBuf> {
    let folder = history::results(pc);
    let file = |at: i64| folder.join(format!("{at}.json"));
    let now = pc.now() as i64;
    let at = (now..).find(|at| !file(*at).exists()).unwrap_or(now);
    let mut result = json!({
        "at": at, "manual": manual, "headline": summary.headline(), "attention": summary.attention, "text": summary.short(), "log": log,
        "freed": summary.freed, "failed": summary.count(Mark::Fail),
    });
    if !done {
        let pid = std::process::id() as i32;
        result["interim"] = json!({"pid": pid, "born": born(pc, pid)});
    }
    write_json(&file(at), &result)?;
    let all = files(pc);
    all[..all.len().saturating_sub(KEEP_RUNS)].iter().for_each(|old| drop(delete(old)));
    Ok(file(at))
}

/// The oldest first.
fn files(pc: &Pc) -> Vec<PathBuf> {
    let is_result =
        |p: &PathBuf| p.file_name().and_then(|n| n.to_str()?.strip_suffix(".json")).is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()));
    in_folder(&history::results(pc)).into_iter().filter(is_result).collect()
}

/// What is in the files of past runs, for `history::take_over`. Newest first.
pub fn past(pc: &Pc) -> Vec<Value> {
    files(pc).iter().rev().map(|path| json_of(path)).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Past {
    /// Started with the button "Run now".
    pub manual: bool,
    pub run: Run,
}

/// Newest first, and without what a run that is still at work has written down in between: that would look as if it had failed.
pub fn past_runs(pc: &Pc) -> Vec<Past> {
    let finished = past(pc).into_iter().filter(|result| !interim(pc, result));
    finished.filter_map(|result| Some(Past { manual: result["manual"].as_bool().unwrap_or(false), run: history::scheduled(pc, &result)? })).collect()
}

/// The newest result, if no notification could tell the user about it.
pub fn untold(pc: &Pc) -> Option<Past> {
    if !State::read(pc).untold || schedule::running(pc) {
        return None;
    }
    past_runs(pc).into_iter().next()
}

/// The user has seen it now.
pub fn told(pc: &Pc) {
    let state = State::read(pc);
    if state.untold {
        let _ = State { untold: false, ..state }.write(pc); // on a full disk it is told once more
    }
}

// ---------- waiting for the password ------------------------------------------------------

/// While a run waits for the password.
fn waiting_file(pc: &Pc) -> PathBuf {
    names::data(pc).join("waiting.json")
}

/// What the user chose for it.
fn answer_file(pc: &Pc) -> PathBuf {
    names::data(pc).join("answer")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    /// Its password window is open.
    pub asking: bool,
    /// Why there is none, in words for the user.
    pub why: String,
}

/// For the window: the run that waits for the password now.
pub fn waiting(pc: &Pc) -> Option<Waiting> {
    let data = json_of(&waiting_file(pc));
    let pid = data["pid"].as_i64().and_then(|n| i32::try_from(n).ok())?;
    let alive = data["born"].as_str().is_some_and(|start| !start.is_empty() && start == born(pc, pid));
    alive.then(|| Waiting { asking: data["asking"].as_bool().unwrap_or(false), why: data["why"].as_str().unwrap_or_default().into() })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// Ask for the password again.
    Go,
    /// Do this run without the admin steps.
    Skip,
}

/// Tells the run that waits. It looks for this every two seconds.
pub fn answer(pc: &Pc, answer: Answer) -> io::Result<()> {
    keep_private(&answer_file(pc), if answer == Answer::Go { "go" } else { "skip" })
}

fn hear(pc: &Pc) -> Option<Answer> {
    let word = fs::read_to_string(answer_file(pc)).ok()?;
    delete(&answer_file(pc)).ok()?;
    match word.as_str() {
        "go" => Some(Answer::Go),
        "skip" => Some(Answer::Skip),
        _ => None,
    }
}

/// Says whether anything could show it.
fn ask_again(pc: &Pc, reason: &str) -> bool {
    let text = tr!("{reason}\nThe admin steps start when you enter it. You can also do that in Tux Crew, Schedule page.", reason);
    let enter = tr!("Enter password");
    let buttons = [("default", &enter[..]), ("go", &enter), ("skip", &tr!("Skip this run"))];
    let own = pc.clone();
    notices::ask(pc, &tr!("A scheduled run waits for your password"), &text, &buttons, move |word| {
        let _ = match word {
            "default" | "go" => answer(&own, Answer::Go),
            "skip" => answer(&own, Answer::Skip),
            _ => Ok(()),
        };
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    /// Nobody was asked yet.
    Before,
    Asking,
    Closed,
    Given,
    Skipped,
}

struct Shown {
    stage: Stage,
    why: String,
    /// Nothing could show the password window.
    no_agent: bool,
}

/// How the waiting ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Given,
    Skipped,
    /// Root does these steps by itself from now on.
    Alone,
    /// They were taken off the schedule.
    Changed,
    /// The next run is due. It takes the steps over.
    Newer,
}

impl Outcome {
    /// What the summary says about the steps that didn't run.
    pub fn words(self) -> String {
        match self {
            Outcome::Given => String::new(),
            Outcome::Skipped => tr!("Skipped by you"),
            Outcome::Changed => tr!("Taken off the schedule"),
            Outcome::Alone => tr!("Runs without asking from now on, at its next time"),
            Outcome::Newer => tr!("Waits for your password, together with the run that starts now"),
        }
    }
}

/// Opens the system's password window, and remembers how that ended. The password itself never comes near this app.
pub(crate) struct Password {
    pc: Pc,
    pub helper: Arc<dyn Admin>,
    shown: Arc<Mutex<Shown>>,
    /// When the user was reminded.
    reminded: Option<f64>,
    tried: Option<f64>,
    /// How often it came too early, before the desktop was ready.
    early: u32,
}

/// Seconds until the next reminder.
const REMIND: f64 = 86400.0;

impl Password {
    pub fn new(pc: &Pc, helper: Arc<dyn Admin>) -> Password {
        let shown = Arc::new(Mutex::new(Shown { stage: Stage::Before, why: String::new(), no_agent: false }));
        Password { pc: pc.clone(), helper, shown, reminded: None, tried: None, early: 0 }
    }

    fn shown(&self) -> MutexGuard<'_, Shown> {
        self.shown.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn stage(&self) -> Stage {
        self.shown().stage
    }

    pub fn ask(&mut self) {
        let _ = delete(&answer_file(&self.pc)); // a choice for an earlier run
        *self.shown() = Shown { stage: Stage::Asking, why: String::new(), no_agent: false };
        (self.reminded, self.tried) = (None, Some(self.pc.steady()));
        self.write();
        let (pc, helper, shown) = (self.pc.clone(), self.helper.clone(), self.shown.clone());
        std::thread::spawn(move || {
            let end = helper.start(&pc);
            let mut shown = shown.lock().unwrap_or_else(|e| e.into_inner());
            if shown.stage == Stage::Skipped {
                return helper.close(); // chosen while the password window was open
            }
            *shown = match end {
                Ok(()) => Shown { stage: Stage::Given, why: String::new(), no_agent: false },
                Err(e) => Shown { stage: Stage::Closed, why: e.to_string(), no_agent: matches!(e, Trouble::NoAgent(_)) },
            };
        });
    }

    /// For the window, so that it can offer the password too. On a full disk it can't, but the question comes all the same.
    pub fn write(&self) {
        let pid = std::process::id() as i32;
        let (asking, why) = (self.stage() == Stage::Asking, self.shown().why.clone());
        let _ = write_json(&waiting_file(&self.pc), &json!({"pid": pid, "born": born(&self.pc, pid), "asking": asking, "why": why}));
    }

    /// What the user chose meanwhile, in the notification or in the window.
    fn hear(&mut self) {
        let answer = hear(&self.pc);
        let mut stage = self.stage();
        if answer == Some(Answer::Skip) && stage != Stage::Given {
            self.shown().stage = Stage::Skipped;
            self.helper.close(); // closes the password window, if it is open
            return;
        } else if answer == Some(Answer::Go) && stage == Stage::Closed {
            self.early = 0;
            self.ask();
            stage = self.stage();
        }
        let now = self.pc.steady();
        let pause = (30.0 * 2f64.powi(self.early.min(10) as i32)).min(3600.0);
        if stage != Stage::Closed || self.early > 0 && self.tried.is_some_and(|tried| now - tried < pause) {
            return;
        }
        if self.shown().no_agent && self.early < 4 {
            self.early += 1; // nobody has seen a password window yet
            self.ask();
        } else if self.reminded.is_none_or(|at| now - at > REMIND) {
            (self.tried, self.early) = (Some(now), self.early.saturating_add(1));
            self.write();
            let why = self.shown().why.clone();
            if ask_again(&self.pc, &why) {
                (self.reminded, self.early) = (Some(now), 0);
                self.shown().no_agent = false;
            }
        }
    }

    /// Until the password is there, or how it ended without. Holds no lock meanwhile, and doesn't let runs pile up: when the next one is due, that
    /// one takes the steps over. since: when this run began.
    pub fn wait(&mut self, steps: &BTreeSet<String>, mut since: f64, pause: &mut dyn FnMut(f64)) -> Outcome {
        let mut plan = schedule::whole_plan(&self.pc);
        loop {
            // somebody can change the schedule meanwhile. What would have been due before that isn't
            let now = schedule::whole_plan(&self.pc);
            if now != plan {
                (plan, since) = (now, self.pc.now());
            }
            self.hear();
            match self.stage() {
                Stage::Given => return Outcome::Given,
                Stage::Skipped => return Outcome::Skipped,
                _ => {}
            }
            let any_in = |plan: Plan| steps.iter().any(|id| plan.often.contains_key(id));
            if !any_in(schedule::my_plan(&self.pc)) {
                return if any_in(schedule::root_plan(&self.pc)) { Outcome::Alone } else { Outcome::Changed };
            }
            if plan.used().into_iter().any(|often| plan.moment(often, self.pc.now()) > since) {
                return Outcome::Newer;
            }
            pause(2.0);
        }
    }

    /// It is known how the waiting ended.
    pub fn over(&self) {
        let _ = delete(&waiting_file(&self.pc));
    }
}

impl Drop for Password {
    fn drop(&mut self) {
        self.over();
        self.helper.close();
    }
}

#[cfg(test)]
#[path = "schedule/notes.rs"]
mod tests;
