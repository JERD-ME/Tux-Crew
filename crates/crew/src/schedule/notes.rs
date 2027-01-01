// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What a run says and leaves behind.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::admin::News;
use crate::live::Step;
use crate::pc::Emit;
use crate::schedule::tests::Bench;

fn summary(steps: &[(&str, Mark, &str)], attention: &[&str]) -> Summary {
    let steps = steps.iter().map(|(title, kind, words)| Step::new(*title, *kind, *words, 0.0)).collect();
    Summary { steps, attention: attention.iter().map(|a| a.to_string()).collect(), ..Summary::default() }
}

fn strings(all: &[&str]) -> Vec<String> {
    all.iter().map(|s| s.to_string()).collect()
}

fn nobody() -> HashSet<String> {
    HashSet::new()
}

// ---------- the notifications ----------

#[test]
fn at_the_start() {
    let words = |names: &[&str], asks: &[&str]| start_words(&strings(names), &strings(asks), &nobody());
    assert_eq!(words(&["Install system updates"], &[]), "Install system updates. You can keep using the PC.");
    assert_eq!(words(&["A", "B", "C", "D", "E"], &[]), "A, B, C and 2 more. You can keep using the PC.");
    assert_eq!(words(&["A"], &["Install system updates"]), "A, Install system updates. Your password is needed. You can keep using the PC.");
}

#[test]
fn all_well() {
    let done = summary(&[("Install system updates", Mark::Ok, "Done"), ("Check-up", Mark::Ok, "Nothing needs your attention")], &[]);
    let text = "Done: Install system updates, Check-up.\nNothing was found that needs your attention.";
    assert_eq!(end_words(&done, &nobody()), ("Scheduled run finished".into(), text.into()));
}

#[test]
fn failed_and_skipped_need_attention() {
    let steps = [
        ("Install system updates", Mark::Fail, "Download failed"),
        ("Empty the Trash", Mark::Ok, "Done"),
        ("Brave: cache", Mark::Skip, "Skipped: Brave is open"),
        ("Check-up", Mark::Warn, "1 thing to look at"),
    ];
    let (title, text) = end_words(&summary(&steps, &["Disk space: 95 % full"]), &nobody());
    assert_eq!(title, "Scheduled run finished: 3 things need your attention");
    let expected = [
        "Done: Empty the Trash, Check-up.",
        "Needs attention:",
        "- Install system updates: Download failed",
        "- Disk space: 95 % full",
        "- Brave: cache: Skipped: Brave is open",
    ];
    assert_eq!(text.lines().collect::<Vec<_>>(), expected);
}

/// Others can be looking at the screen.
#[test]
fn privacy_items_are_counted_and_not_named() {
    let steps = [
        ("Some browser: history", Mark::Ok, "Done"),
        ("Some browser: cookies", Mark::Ok, "Done"),
        ("Clear logs", Mark::Ok, "Done"),
        ("Some browser: cache", Mark::Skip, "Skipped: Some browser is open"),
    ];
    let private: HashSet<String> = ["history", "cookies", "cache"].iter().map(|what| format!("Some browser: {what}")).collect();
    let (_, text) = end_words(&summary(&steps, &[]), &private);
    assert_eq!(text, "Done: Clear logs, 2 privacy items.\nNeeds attention:\n- 1 privacy item was not deleted");
    let start = start_words(&strings(&["Clear logs", "Some browser: cache"]), &[], &private);
    assert!(start.starts_with("Clear logs, 1 privacy item."));
}

#[test]
fn long_lists_are_cut() {
    let titles: Vec<String> = (0..20).map(|n| format!("Step {n}")).collect();
    let steps: Vec<_> = titles.iter().map(|title| (&title[..], Mark::Ok, "Done")).collect();
    let things: Vec<String> = (0..20).map(|n| format!("Thing {n} {}", "ü".repeat(300))).collect();
    let (_, text) = end_words(&summary(&steps, &things.iter().map(|t| &t[..]).collect::<Vec<_>>()), &nobody());
    assert!(text.contains("and 16 more") && text.contains("and 17 more in the summary"));
    assert!(text.chars().count() < 700);
}

// ---------- the results ----------

#[test]
fn only_so_many_runs_are_kept() {
    let bench = Bench::new();
    let folder = history::results(&bench.pc);
    fs::create_dir_all(&folder).unwrap();
    (0..80).for_each(|n| fs::write(folder.join(format!("{}.json", 1_700_000_000 + n)), "{}").unwrap());
    fs::write(folder.join("notes.json"), "somebody else's").unwrap();
    let new = remember(&bench.pc, &Summary::default(), "x", false, true).unwrap();
    assert!(new.exists() && folder.join("notes.json").exists());
    assert_eq!(files(&bench.pc).len(), KEEP_RUNS);
    // two in the same second
    assert_ne!(remember(&bench.pc, &Summary::default(), "x", false, true).unwrap(), new);
    assert_eq!(files(&bench.pc).len(), KEEP_RUNS);
}

#[test]
fn what_was_not_told() {
    let bench = Bench::new();
    let done = summary(&[("A", Mark::Fail, "Failed")], &["Look"]);
    remember(&bench.pc, &done, "/log", true, true).unwrap();
    assert_eq!(untold(&bench.pc), None);
    bench.state(|state| state.untold = true);
    let newest = untold(&bench.pc).unwrap();
    assert_eq!((newest.manual, newest.run.failed, &newest.run.log[..], &newest.run.attention[..]), (true, 1, "/log", &strings(&["Look"])[..]));
    bench.answer("is-active", 0, "activating"); // it is still at work
    assert_eq!(untold(&bench.pc), None);
    bench.answer("is-active", 3, "inactive");
    told(&bench.pc);
    assert_eq!(untold(&bench.pc), None);
    // the history takes them over
    history::take_over(&bench.pc, &past(&bench.pc));
    assert_eq!(history::runs(&bench.pc)[0].kind, history::Kind::Scheduled);
}

// ---------- the password ----------

/// The password window can't be shown, or is always closed.
struct Shut {
    no_agent: bool,
    asked: AtomicUsize,
}

impl Admin for Shut {
    fn start(&self, _: &Pc) -> Result<(), Trouble> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        Err(if self.no_agent { Trouble::NoAgent("no agent".into()) } else { Trouble::Other("closed".into()) })
    }
    fn act(&self, _: &Pc, _: &str, _: &mut dyn Emit, _: News) -> Result<i32, Trouble> {
        unreachable!("nobody has the password")
    }
    fn cancel(&self) {}
    fn running(&self) -> bool {
        false
    }
    fn pid(&self) -> i32 {
        0
    }
    fn close(&self) {}
}

/// Listens for more than an hour, and says after how many seconds something was asked: `count` says how often that was until now.
fn times(bench: &Bench, password: &mut Password, mut count: impl FnMut() -> usize) -> Vec<f64> {
    let begun = bench.pc.steady();
    let mut found = vec![];
    for _ in 0..2000 {
        password.hear();
        while password.stage() == Stage::Asking {
            std::thread::yield_now();
        }
        found.resize(count(), bench.pc.steady() - begun);
        bench.clock.forward(2.0);
    }
    found
}

/// Right after signing in, the desktop can't show anything yet.
#[test]
fn a_reminder_that_nobody_saw_comes_again() {
    let bench = Bench::new();
    bench.unseen(3);
    let helper = Arc::new(Shut { no_agent: false, asked: AtomicUsize::new(0) });
    let mut password = Password::new(&bench.pc, helper.clone());
    password.ask();
    let mut tries = 0;
    let shown = times(&bench, &mut password, || {
        tries += bench.asked().iter().filter(|a| a.starts_with("notify-send -a")).count();
        tries
    });
    assert_eq!((shown.len(), helper.asked.load(Ordering::SeqCst)), (4, 1), "{shown:?}");
    assert!(shown[3] < 600.0);
    let (title, text) = &bench.notes()[0];
    assert_eq!(title, "A scheduled run waits for your password");
    assert!(text.starts_with("closed\nThe admin steps start when you enter it."));
}

#[test]
fn the_password_window_is_tried_again_when_nothing_could_show_it() {
    let bench = Bench::new();
    let helper = Arc::new(Shut { no_agent: true, asked: AtomicUsize::new(0) });
    let mut password = Password::new(&bench.pc, helper.clone());
    password.ask();
    let asked = times(&bench, &mut password, || helper.asked.load(Ordering::SeqCst));
    assert!((3..=12).contains(&asked.len()), "{asked:?}");
    assert!(asked.last().is_some_and(|at| *at < 700.0));
}

#[test]
fn the_window_and_the_run_talk_through_files() {
    let bench = Bench::new();
    assert_eq!((waiting(&bench.pc), hear(&bench.pc)), (None, None));
    let mut password = Password::new(&bench.pc, Arc::new(Shut { no_agent: false, asked: AtomicUsize::new(0) }));
    password.ask();
    while password.stage() == Stage::Asking {
        std::thread::yield_now();
    }
    password.write();
    assert_eq!(waiting(&bench.pc), Some(Waiting { asking: false, why: "closed".into() }));
    bench.started("later"); // the number belongs to another process now
    assert_eq!(waiting(&bench.pc), None);
    for word in [Answer::Go, Answer::Skip] {
        answer(&bench.pc, word).unwrap();
        assert_eq!((hear(&bench.pc), hear(&bench.pc)), (Some(word), None));
    }
    drop(password);
    assert!(!waiting_file(&bench.pc).exists());
}
