// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the app can do for the user, one step at a time, and how a step ends.

use std::sync::Arc;

pub use crew_base::ended;

use crate::pc::{Emit, Pc, Stopper};
use crate::text::sentence;
use crate::tr;

/// Every mark is a word as well as a colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Mark {
    Ok,
    Warn,
    Info,
    Done,
    Fail,
    Skip,
}

impl Mark {
    /// As it stands in the log, the history and the results of scheduled runs.
    pub fn word(self) -> &'static str {
        match self {
            Mark::Ok => "ok",
            Mark::Warn => "warn",
            Mark::Info => "info",
            Mark::Done => "done",
            Mark::Fail => "fail",
            Mark::Skip => "skip",
        }
    }

    pub fn of(word: &str) -> Option<Mark> {
        [Mark::Ok, Mark::Warn, Mark::Info, Mark::Done, Mark::Fail, Mark::Skip].into_iter().find(|m| m.word() == word)
    }
}

/// The end of a step: one of the numbers above, and words for it if the usual ones don't fit.
#[derive(Debug, Clone, PartialEq)]
pub struct Ended {
    pub code: i32,
    pub words: Option<String>,
}
impl From<i32> for Ended {
    fn from(code: i32) -> Ended {
        Ended { code, words: None }
    }
}
impl Ended {
    pub fn with(code: i32, words: impl Into<String>) -> Ended {
        Ended { code, words: Some(words.into()) }
    }
}

/// What a step does. It runs in a thread of its own.
pub type Job = Arc<dyn Fn(&Pc, &mut dyn Emit) -> Ended + Send + Sync>;
/// Gets each line of a step while it runs.
pub type Heard = Arc<dyn Fn(&str) + Send + Sync>;
pub type Told = Arc<dyn Fn(&str, &str) + Send + Sync>;
/// Turns what a step printed into a report, and says how the step ended.
pub type Digest = Arc<dyn Fn(&Pc, &[String]) -> (Vec<String>, i32) + Send + Sync>;

pub fn job(what: impl Fn(&Pc, &mut dyn Emit) -> i32 + Send + Sync + 'static) -> Job {
    Arc::new(move |pc, emit| what(pc, emit).into())
}

/// A command as a step: its own exit code only says whether it worked.
pub fn command<S: AsRef<str>>(cmd: &[S]) -> Job {
    let cmd: Vec<String> = cmd.iter().map(|s| s.as_ref().to_string()).collect();
    job(move |pc, emit| i32::from(pc.stream(&cmd, emit) != 0))
}

/// The end of a program as the end of a step.
pub fn worked(code: i32) -> i32 {
    i32::from(code != 0)
}

/// What closing the window does to a step that runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Closing {
    /// It is finished in the background.
    #[default]
    Finishes,
    /// It is stopped.
    Stops,
    /// It is stopped. Started again, it goes on from there.
    Pauses,
}

/// Says how a step of the helper ended, where its exit code isn't all there is to say.
pub type Tells = Arc<dyn Fn(&Pc, i32) -> Ended + Send + Sync>;

#[derive(Clone, Default)]
pub struct Fix {
    /// A step of the admin helper has the name of its action here, some with what they work on behind it, such as "uninstall gimp".
    pub id: String,
    pub title: String,
    pub note: String,
    /// Runs in the admin helper, under the same id. Otherwise `job` runs.
    pub root: bool,
    pub job: Option<Job>,
    /// Lists what a removal without root would remove.
    pub preview: Option<Job>,
    pub has_preview: bool,
    /// Extra warning before it starts.
    pub confirm: String,
    /// The note is a warning, and stands out where it is asked about.
    pub grave: bool,
    /// What can't be brought back afterwards. It stands out below everything else.
    pub lost: String,
    /// That is so much that it is asked for a second time.
    pub twice: bool,
    /// The same warning as `confirm`, for what has to be looked up when the button is pressed.
    pub ask: Option<Arc<dyn Fn(&Pc) -> String + Send + Sync>>,
    pub digest: Option<Digest>,
    /// What to say when the report found nothing.
    pub fine: String,
    /// What to say when only a part of it is done. "" when the rest is locked, in use or on the never-touch list.
    pub partly: String,
    /// "main" or "slow" on the page Check-up, and the group on other pages.
    pub group: String,
    /// Deletes files for good, rather than removing packages.
    pub deletes: bool,
    pub size: u64,
    /// Why it can't run now, such as an open browser.
    pub blocked: String,
    /// The browser it belongs to: these are shown together.
    pub app: String,
    /// To choose one of. Only the chosen one ever runs, never this step itself.
    pub options: Vec<Fix>,
    /// Which of them is in use already.
    pub now: usize,
    /// Nothing is lost by it, so it isn't asked for first.
    pub free: bool,
    /// The kind of entry in the history. Without one it leaves no log either.
    pub record: String,
    /// Ends it before its time.
    pub stop: Option<Stopper>,
    /// Hears each line that comes out of it.
    pub heard: Option<Heard>,
    pub tells: Option<Tells>,
    /// Hears what the admin helper says besides its output: a word, and what belongs to it.
    pub told: Option<Told>,
    pub closing: Closing,
    /// It only looks at something or waits for others. So nobody has to wait for it, and it may be silent for as long as it likes.
    pub looks: bool,
}

impl std::fmt::Debug for Fix {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // what comes after the first word can be a password
        write!(f, "Fix({:?}, {:?})", verb(&self.id), self.title)
    }
}

/// How it ended for many things of the same kind, each of which was said by itself. Goes with `in_part`.
pub fn of_many(failed: usize, all: usize) -> i32 {
    match failed {
        0 => ended::DONE,
        n if n < all => ended::PARTLY,
        _ => ended::FAILED,
    }
}

/// `Fix::partly` for steps that say the reason themselves.
pub fn in_part() -> String {
    tr!("Done in part. The output says what is missing.")
}

impl Fix {
    /// A step of the admin helper.
    pub fn admin(id: impl Into<String>, title: impl Into<String>, note: impl Into<String>) -> Fix {
        Fix {
            id: id.into(),
            title: title.into(),
            note: sentence(&note.into()),
            root: true,
            group: "main".into(),
            record: "repair".into(),
            ..Fix::default()
        }
    }

    /// A step with the user's own rights.
    pub fn own(id: impl Into<String>, title: impl Into<String>, note: impl Into<String>, job: Job) -> Fix {
        Fix { root: false, job: Some(job), ..Fix::admin(id, title, note) }
    }

    pub fn question(&self, pc: &Pc) -> String {
        let asked = self.ask.as_ref().map_or_else(|| self.confirm.clone(), |ask| ask(pc));
        if asked.is_empty() { self.note.clone() } else { asked }
    }

    /// What kind of step it is, without the name of what it works on.
    pub fn verb(&self) -> &str {
        verb(&self.id)
    }

    /// The mark and the words for how it ended.
    pub fn outcome(&self, end: &Ended) -> (Mark, String) {
        let or = |own: &str, usual: String| if own.is_empty() { usual } else { own.to_string() };
        let (mark, words) = match end.code {
            ended::DONE if self.digest.is_some() => (Mark::Ok, or(&self.fine, tr!("Done, no program files changed"))),
            ended::FOUND if self.digest.is_some() => (Mark::Warn, tr!("Done, found files to look at")),
            ended::STOPPED => (Mark::Skip, tr!("Stopped by you")),
            ended::LOCKED => (Mark::Skip, tr!("Locked, left alone")),
            ended::PARTLY => (Mark::Skip, or(&self.partly, tr!("Done in part, the rest is locked, in use or on your never-touch list"))),
            ended::BLOCKED => (Mark::Skip, or(&self.blocked, tr!("Skipped, the program is open"))),
            ended::BUSY => (Mark::Fail, tr!("Something else is updating")),
            ended::NOT_LOADED => (Mark::Fail, tr!("Download failed")),
            ended::HELD => (Mark::Skip, tr!("Not done, needs you")),
            ended::DAMAGED => (Mark::Warn, tr!("Done, found damaged data")),
            ended::KEPT => (Mark::Skip, tr!("Stays, because of your never-touch list")),
            ended::MISSING => (Mark::Skip, tr!("Not available on this system")),
            ended::DONE => (Mark::Ok, tr!("Done")),
            _ => (Mark::Fail, tr!("Failed")),
        };
        (mark, end.words.clone().unwrap_or(words))
    }
}

pub fn verb(id: &str) -> &str {
    id.split(' ').next().unwrap_or_default()
}

/// The name behind the verb.
pub fn verbless(id: &str) -> &str {
    id.split_once(' ').map_or("", |(_, rest)| rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn how_a_step_ended() {
        let fix = Fix::own("a b c", "A", "note", command(&["true"]));
        assert_eq!((fix.verb(), verbless(&fix.id), fix.question(&Pc::real())), ("a", "b c", "note.".into()));
        assert_eq!(fix.outcome(&0.into()), (Mark::Ok, "Done".into()));
        assert_eq!(fix.outcome(&2.into()), (Mark::Fail, "Failed".into()));
        assert_eq!(fix.outcome(&Ended::with(ended::FOUND, "3 found")), (Mark::Fail, "3 found".into()));
        let report = Fix { digest: Some(Arc::new(|_, _| (vec![], 0))), fine: "All there".into(), ..fix };
        assert_eq!(
            (report.outcome(&0.into()), report.outcome(&ended::FOUND.into())),
            ((Mark::Ok, "All there".into()), (Mark::Warn, "Done, found files to look at".into()))
        );
    }

    #[test]
    fn a_command_as_a_step() {
        let run = |cmd: &[&str]| command(cmd)(&Pc::real(), &mut Vec::new());
        assert_eq!((run(&["true"]), run(&["sh", "-c", "exit 7"])), (0.into(), 1.into()));
    }
}
