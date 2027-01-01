// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Whole runs on a made-up PC, with made-up steps and a stand-in for the admin helper.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

use super::*;
use crate::admin::{News, Trouble};
use crate::files::keep_private;
use crate::history;
use crate::names;
use crate::report::Report;
use crate::schednote::{Answer, Past, answer, past, past_runs, told, untold, waiting};
use crate::schedule::tests::Bench;
use crate::schedule::{save, turn_off};
use crate::step::{Job, job};
use crate::system::Pm;
use crate::words::capital;

// ---------- the admin helper ----------

/// What becomes of the password window.
enum Reply {
    Closed,
    /// It stays open until somebody closes it.
    Open,
    /// The same, but in that moment the password was accepted already.
    Accepted,
}

#[derive(Default)]
struct Stand {
    /// For each time that the password is asked for. Afterwards it is entered at once.
    replies: Mutex<VecDeque<Reply>>,
    shut: (Mutex<bool>, Condvar),
    open: AtomicBool,
    asked: Mutex<usize>,
    helped: Mutex<Vec<String>>,
    says: Mutex<Option<String>>,
    /// Called while the steps run.
    during: Mutex<Option<Box<dyn FnMut(&Pc) + Send>>>,
}

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(|e| e.into_inner())
}

impl Admin for Stand {
    fn start(&self, _: &Pc) -> Result<(), Trouble> {
        *lock(&self.asked) += 1;
        let reply = lock(&self.replies).pop_front();
        if matches!(reply, Some(Reply::Open | Reply::Accepted)) {
            self.open.store(true, Ordering::SeqCst);
            let shut = self.shut.1.wait_timeout_while(lock(&self.shut.0), Duration::from_secs(5), |shut| !*shut);
            assert!(!shut.unwrap().1.timed_out());
            self.open.store(false, Ordering::SeqCst);
        }
        match reply {
            Some(Reply::Closed | Reply::Open) => Err(Trouble::Other("You closed the password pop-up, so nothing was changed.".into())),
            _ => Ok(()),
        }
    }
    fn act(&self, pc: &Pc, action: &str, emit: &mut dyn Emit, _: News) -> Result<i32, Trouble> {
        lock(&self.helped).push(action.into());
        if let Some(during) = &mut *lock(&self.during) {
            during(pc);
        }
        assert!(emit.draws()); // or a file with a \r in its name could write lines of its own
        emit.draw(lock(&self.says).as_deref().unwrap_or("@@ upgrade\n@+ mesa 2\n Upgrading\n@= 0 5 \n"));
        Ok(0)
    }
    fn cancel(&self) {}
    fn running(&self) -> bool {
        false
    }
    fn pid(&self) -> i32 {
        0
    }
    fn close(&self) {
        *lock(&self.shut.0) = true;
        self.shut.1.notify_all();
    }
}

// ---------- the steps ----------

type Ran = Arc<Mutex<Vec<String>>>;

fn step(name: &'static str, ran: &Ran, code: i32, more: impl Fn(&Pc) + Send + Sync + 'static) -> Item {
    let ran = ran.clone();
    let act = job(move |pc, emit| {
        lock(&ran).push(name.into());
        more(pc);
        emit.line(&format!("{name} did it"));
        code
    });
    Item::of(Fix::own(name, capital(name), "", act))
}

fn with_preview(mut item: Item, preview: Job) -> Item {
    item.fix.as_mut().unwrap().preview = Some(preview);
    item
}

fn look(id: &str, title: &str) -> Item {
    Item { id: id.into(), group: Group::Look, title: title.into(), note: String::new(), root: false, fix: None, risk: String::new() }
}

fn made_up_checks(item: &str) -> Vec<Look> {
    assert_eq!(item, "security");
    let all: [(String, Check); 3] = [
        ("Firewall".into(), |_, _| Some(Report::new("Firewall", Mark::Warn, "Off"))),
        ("Broken (slow)".into(), |_, _| panic!("a check that is broken")),
        ("Nothing".into(), |_, _| None),
    ];
    all.into_iter().map(Look::check).collect()
}

struct Rig {
    bench: Bench,
    ran: Ran,
    items: Vec<Item>,
    helper: Arc<Stand>,
    checks: fn(&str) -> Vec<Look>,
    limits: RefCell<Vec<u32>>,
}

const DAILY: &str = "daily";

impl Rig {
    fn new() -> Rig {
        let ran = Ran::default();
        let nothing = |_: &Pc| {};
        let items = vec![
            step("good", &ran, 0, nothing),
            step("bad", &ran, 1, nothing),
            with_preview(
                step("open", &ran, 0, nothing),
                job(|_, emit| {
                    emit.line("Close Brave first");
                    ended::BLOCKED
                }),
            ),
            with_preview(step("empty", &ran, 0, nothing), job(|_, _| 0)),
            look("security", "Security dashboard"),
            look("remind", "Remind"),
            Item::of(Fix::admin("upgrade", "Install system updates", "")),
        ];
        Rig { bench: Bench::new(), ran, items, helper: Arc::default(), checks: made_up_checks, limits: RefCell::default() }
    }

    /// The same with a plan from two days ago, of a daily step and a daily step of the admin helper.
    fn asking(replies: impl IntoIterator<Item = Reply>) -> Rig {
        let rig = Rig::new();
        rig.plan(2.0, &["good", "upgrade"]);
        lock(&rig.helper.replies).extend(replies);
        rig
    }

    fn pc(&self) -> &Pc {
        &self.bench.pc
    }

    /// Everything daily.
    fn plan(&self, days_ago: f64, ids: &[&str]) {
        self.bench.plan(days_ago, &ids.iter().map(|id| (*id, DAILY)).collect::<Vec<_>>());
    }

    /// What this step does besides.
    fn during(&mut self, id: &'static str, code: i32, more: impl Fn(&Pc) + Send + Sync + 'static) {
        let place = self.items.iter().position(|i| i.id == id).unwrap();
        self.items[place] = step(id, &self.ran, code, more);
    }

    fn run(&self, pause: &mut dyn FnMut(f64)) {
        let limit = |seconds| self.limits.borrow_mut().push(seconds);
        let mut tools = Tools { items: &|_, _, _| Ok(self.items.clone()), checks: self.checks, pause, limit: &limit };
        run_with(self.pc(), self.helper.clone(), &mut tools);
    }

    fn go(&self) {
        self.run(&mut |_| panic!("it waited"));
    }

    /// Runs, and does one thing each time when it waits for the password: for the window that is open, or for the user to ask again.
    fn wait(&self, moments: &mut [&mut dyn FnMut()]) {
        let mut moments = moments.iter_mut();
        let mut turns = 0;
        self.run(&mut |_| {
            std::thread::sleep(Duration::from_millis(5)); // the password window is asked for in a thread
            turns += 1;
            assert!(turns < 500, "it waits for ever");
            let open = self.helper.open.load(Ordering::SeqCst);
            if waiting(self.pc()).is_some_and(|w| w.asking == open)
                && let Some(moment) = moments.next()
            {
                moment();
            }
        });
        assert!(moments.next().is_none(), "it didn't wait so often");
    }

    fn ran(&self) -> Vec<String> {
        lock(&self.ran).clone()
    }

    fn helped(&self) -> Vec<String> {
        lock(&self.helper.helped).clone()
    }

    fn asked(&self) -> usize {
        *lock(&self.helper.asked)
    }

    fn state(&self) -> State {
        State::read(self.pc())
    }

    fn pending(&self) -> Vec<String> {
        self.state().pending.into_iter().collect()
    }

    fn runs(&self) -> Vec<Past> {
        past_runs(self.pc())
    }

    /// The text of the only run.
    fn text(&self) -> String {
        let runs = self.runs();
        assert_eq!(runs.len(), 1);
        runs[0].run.text.clone()
    }

    fn admin(&self, text: &str, number: i64) {
        self.bench.root("user alex\ntime 12:00\nweekday 1\nmonthday 1\nkeep yes\nstep upgrade daily\n");
        fs::write(root_folder(self.pc()).join(format!("results/{number}")), text).unwrap();
    }

    fn next_day(&self) {
        self.bench.calendar.forward(86400.0);
    }

    fn answer(&self, word: Answer) {
        answer(self.pc(), word).unwrap();
    }
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for path in crate::pc::in_folder(from) {
        let target = to.join(path.file_name().unwrap());
        if path.is_dir() { copy(&path, &target) } else { assert!(fs::copy(&path, &target).is_ok()) }
    }
}

/// What is on the disk at this moment, as if the run ended here: a PC with another home folder.
fn frozen(pc: &Pc) -> Pc {
    let mut then = pc.clone();
    then.home = pc.path("/home/later");
    for folder in [names::data(pc), names::config(pc)] {
        copy(&folder, &then.home.join(folder.strip_prefix(&pc.home).unwrap()));
    }
    then
}

type Frozen = Arc<Mutex<Option<Pc>>>;

/// Freezes the PC while a step works.
fn freezer() -> (Frozen, impl Fn(&Pc) + Send + Sync + 'static) {
    let place = Frozen::default();
    let to = place.clone();
    (place, move |pc: &Pc| *lock(&to) = Some(frozen(pc)))
}

impl Rig {
    /// Goes on with what was on the disk then. The process from before is gone.
    fn thaw(&mut self, frozen: &Frozen) {
        self.bench.pc = lock(frozen).take().unwrap();
        self.bench.started("later");
    }
}

// ---------- what is due ----------

#[test]
fn a_clock_that_was_wrong() {
    let rig = Rig::new();
    rig.plan(-400.0, &["good"]);
    rig.go();
    assert_eq!(rig.ran().len(), 0);
    assert!(rig.state().last[0].unwrap() <= rig.pc().now());
}

/// Without a battery it can start in 1970, or it is some hours off because another system set it. Nothing may run twice for that.
#[test]
fn a_clock_that_is_behind() {
    let rig = Rig::new();
    rig.bench.plan(0.0, &[("good", "monthly")]);
    let (now, before) = (rig.pc().now(), rig.state());
    rig.bench.calendar.forward(40.0 * 86400.0 - now);
    rig.go();
    assert_eq!((rig.ran().len(), rig.state()), (0, before.clone()));
    rig.bench.calendar.forward(now - 7.0 * 3600.0 - 40.0 * 86400.0);
    rig.go();
    assert_eq!((rig.ran().len(), rig.state().last), (0, before.last));
}

#[test]
fn nothing_due_and_nothing_said() {
    let rig = Rig::new();
    rig.plan(0.0, &["good"]);
    rig.go();
    assert_eq!((rig.ran().len(), rig.bench.notes().len(), rig.runs().len()), (0, 0, 0));
    assert!(!rig.pc().home.join("Documents").exists());
}

/// It was started for one time only, and the usual system goes on with the schedule.
#[test]
fn nothing_runs_in_the_system_that_was_kept() {
    let rig = Rig::new();
    rig.plan(9.0, &["good", "upgrade"]);
    rig.pc().put("/proc/self/mountinfo", "20 1 0:30 /root.before-20261226-013000 / rw - btrfs /dev/sda3 rw\n");
    fs::write(now_file(rig.pc()), "").unwrap();
    rig.go();
    assert!(rig.ran().is_empty() && rig.runs().is_empty() && rig.bench.notes().is_empty() && !now_file(rig.pc()).exists());
    rig.pc().put("/proc/self/mountinfo", "");
    rig.wait(&mut []);
    assert_eq!(rig.ran(), ["good"]);
}

#[test]
fn a_missed_run_happens_once() {
    use std::os::unix::fs::PermissionsExt;
    let rig = Rig::new();
    rig.bench.plan(9.0, &[("good", DAILY), ("bad", "weekly"), ("open", "weekly"), ("empty", DAILY), ("security", DAILY)]);
    rig.go();
    rig.go();
    assert_eq!(rig.ran(), ["good", "bad"]);
    let runs = rig.runs();
    let [Past { manual: false, run }] = &runs[..] else { panic!("{runs:?}") };
    assert!(run.headline.starts_with("3 done, 1 failed, 1 skipped in "), "{}", run.headline);
    assert!(run.text.contains("Close Brave first") && run.text.contains("bad did it") && run.text.contains("Empty: Nothing to do"), "{}", run.text);
    assert_eq!((&run.attention[..], run.failed), (&["Firewall: Off".to_string()][..], 1));
    let log = fs::read_to_string(&run.log).unwrap();
    assert!(
        log.contains("== Good\ngood did it\n== Good: Done") && log.contains("[info] Broken: This check didn't work here: a check that is broken")
    );
    let notes = rig.bench.notes();
    let [(start, _), (title, text)] = &notes[..] else { panic!("{notes:?}") };
    assert_eq!(start, "Scheduled run started");
    assert!(title.contains("3 things need your attention"));
    assert!(["Bad: Failed", "Firewall: Off", "Close Brave first"].iter().all(|need| text.contains(need)), "{text}");
    let file = crate::pc::in_folder(&history::results(rig.pc())).remove(0);
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn only_what_is_due() {
    let rig = Rig::new();
    rig.bench.plan(2.0, &[("good", DAILY), ("bad", "monthly"), ("empty", "weekly")]);
    rig.go();
    assert_eq!(rig.ran(), ["good"]);
    assert!(!rig.text().contains("Empty"));
}

#[test]
fn run_now_runs_everything() {
    let rig = Rig::new();
    rig.bench.plan(0.0, &[("good", "monthly"), ("bad", DAILY)]);
    keep_private(&now_file(rig.pc()), "").unwrap();
    rig.go();
    assert_eq!(rig.ran(), ["good", "bad"]);
    assert!(rig.runs()[0].manual && !now_file(rig.pc()).exists());
    assert_eq!(rig.bench.notes().len(), 1); // who pressed the button knows that it started
}

#[test]
fn only_a_reminder() {
    let rig = Rig::new();
    rig.bench.plan(40.0, &[("remind", "monthly")]);
    rig.go();
    assert_eq!(rig.bench.notes(), [("Tux Crew".into(), "Time for a check-up: open Tux Crew from your app menu.".into())]);
    assert_eq!(rig.runs(), []);
}

#[test]
fn one_run_at_a_time_and_not_with_a_busy_window() {
    let rig = Rig::new();
    rig.plan(2.0, &["good"]);
    let first = instance::hold(rig.pc(), RUN_LOCK);
    rig.go();
    assert_eq!((rig.ran().len(), first.is_some()), (0, true));
    drop(first);
    let window = instance::hold(rig.pc(), WORK_LOCK);
    let mut waited = 0.0;
    rig.run(&mut |seconds| waited += seconds);
    assert!(window.is_some() && waited >= HALF_HOUR && rig.ran().is_empty());
    assert!(rig.text().contains("something else was working"));
}

/// The PC finishes starting first.
#[test]
fn right_after_the_start_of_the_pc() {
    let rig = Rig::new();
    rig.plan(2.0, &["good"]);
    rig.pc().put("/proc/uptime", "20.0 1");
    let mut waited = 0.0;
    rig.run(&mut |seconds| {
        waited += seconds;
        rig.pc().put("/proc/uptime", format!("{} 1", 20.0 + waited));
    });
    assert_eq!((waited, rig.ran().len()), (160.0, 1));
}

#[test]
fn it_waits_for_the_network_after_sleep() {
    for wakes in [true, false] {
        let mut rig = Rig::new();
        rig.items.push(step("flatpak-update", &rig.ran, 0, |_| {}));
        rig.plan(2.0, &["flatpak-update"]);
        let route = |to: &str| drop(rig.pc().put("/proc/net/route", format!("Iface\tDestination\nwlan0\t{to}\t0\n")));
        route("0001A8C0");
        let mut waited = 0.0;
        rig.run(&mut |seconds| {
            waited += seconds;
            if wakes && waited >= 20.0 {
                route("00000000");
            }
        });
        assert_eq!((rig.ran().len(), waited), (1, if wakes { 20.0 } else { 300.0 }));
    }
}

#[test]
fn downloads_wait_for_the_charger() {
    let mut rig = Rig::new();
    rig.items.push(step("flatpak-update", &rig.ran, 0, |_| {}));
    rig.plan(2.0, &["flatpak-update", "good"]);
    rig.pc().put("/sys/class/power_supply/BAT0/type", "Battery");
    rig.pc().put("/sys/class/power_supply/BAT0/status", "Discharging");
    rig.go();
    assert_eq!(rig.ran(), ["good"]);
    assert!(rig.text().contains("SKIPPED  Flatpak-update: Skipped: the PC runs on battery"));
}

// ---------- what goes wrong ----------

/// What wasn't started yet must not run any more, and no file of the schedule may come back.
#[test]
fn turned_off_while_it_works() {
    let mut rig = Rig::new();
    rig.plan(2.0, &["good", "empty", "bad", "security"]);
    rig.during("good", 0, |pc| turn_off(pc).unwrap());
    rig.go();
    assert_eq!(rig.ran(), ["good"]);
    assert!(rig.text().contains("Bad: Taken off the schedule"));
    assert!(!names::config(rig.pc()).join("schedule.json").exists() && !names::data(rig.pc()).join("schedule-state.json").exists());
}

#[test]
fn a_note_about_a_run_at_work_is_no_run() {
    let mut rig = Rig::new();
    rig.plan(2.0, &["good", "bad"]);
    let seen = Arc::new(Mutex::new(vec![]));
    let to = seen.clone();
    rig.during("bad", 1, move |pc| lock(&to).push((past_runs(pc), past(pc).iter().map(|r| history::interim(pc, r)).collect::<Vec<_>>(), past(pc))));
    rig.go();
    let seen = lock(&seen);
    let [(listed, interim, notes)] = &seen[..] else { panic!("once") };
    assert_eq!((listed.len(), &interim[..]), (0, &[true][..])); // it would look like a run that failed
    let text = notes[0]["text"].as_str().unwrap();
    assert!(text.contains("Good") && text.contains("Bad: The run was cut off"));
    assert_eq!((rig.runs().len(), past(rig.pc()).len()), (1, 1));
}

#[test]
fn cut_off_during_the_first_steps() {
    let mut rig = Rig::new();
    rig.plan(2.0, &["good", "bad"]);
    let (then, freeze) = freezer();
    rig.during("bad", 0, freeze);
    rig.go();
    rig.bench.pc = lock(&then).clone().unwrap();
    assert_eq!(rig.runs(), []); // its process is this one, so it counts as still at work
    rig.thaw(&then);
    let text = rig.text();
    assert!(text.contains("cut off") && text.contains("Good"));
    assert!(untold(rig.pc()).is_some());
    rig.go();
    assert_eq!(rig.ran(), ["good", "bad"]); // it isn't repeated for ever
}

#[test]
fn a_step_that_breaks_does_not_stop_the_others() {
    let mut rig = Rig::new();
    rig.plan(2.0, &["good", "bad"]);
    rig.during("good", 0, |_| panic!("a step that is broken"));
    rig.go();
    assert_eq!(rig.ran(), ["good", "bad"]);
    assert!(rig.text().contains("FAILED   Good: Failed\n           a step that is broken"), "{}", rig.text());
}

#[test]
fn a_full_disk_does_not_stop_what_makes_room() {
    let rig = Rig::new();
    rig.plan(2.0, &["good", "security"]);
    rig.bench.full(&[names::data(rig.pc()), history::results(rig.pc())], usize::MAX);
    rig.go();
    assert_eq!(rig.ran(), ["good"]);
    let notes = rig.bench.notes();
    assert!(notes.last().unwrap().1.contains("couldn't be written down: No space left"), "{notes:?}");
}

/// The run made room, and then what it knows is written down after all, or it would do the same again and again.
#[test]
fn a_disk_that_was_full_at_the_start() {
    let rig = Rig::new();
    rig.plan(2.0, &["good", "bad"]);
    rig.bench.full(&[names::data(rig.pc()).join("schedule-state.json")], 1);
    rig.go();
    rig.go();
    assert_eq!(rig.ran(), ["good", "bad"]);
}

#[test]
fn a_check_that_broke_is_not_fine() {
    let mut rig = Rig::new();
    rig.plan(2.0, &["security"]);
    rig.checks = |_| {
        vec![Look::new("A", |_, _| panic!("a")), Look::new("B", |_, _| panic!("b")), Look::new("C", |_, _| vec![Report::new("C", Mark::Ok, "Fine")])]
    };
    rig.go();
    assert!(rig.text().contains("2 checks didn't work here") && !rig.text().contains("Nothing needs your attention"));
}

#[test]
fn what_could_not_be_checked_is_not_fine() {
    let mut rig = Rig::new();
    rig.plan(2.0, &["security"]);
    rig.checks =
        |_| vec![Look::new("Firewall", |_, _| vec![Report::unknown("Firewall", "It takes your password"), Report::new("C", Mark::Ok, "Fine")])];
    rig.go();
    assert!(rig.text().contains("Security dashboard: Nothing found in what was looked at; couldn't be checked: 1"), "{}", rig.text());
    assert!(!rig.text().contains("othing needs your attention"));
}

/// Nobody has a backup from one day to the next.
#[test]
fn a_missing_backup_is_not_told_every_time() {
    let mut rig = Rig::new();
    rig.plan(2.0, &["security"]);
    rig.checks = |_| vec![Look::new("Backups", |_, _| vec![Report::new("Backups", Mark::Warn, "None")])];
    rig.go();
    assert!(rig.text().contains("Security dashboard: 1 thing to look at"));
    assert_eq!(rig.runs()[0].run.attention.len(), 0);
}

#[test]
fn a_step_that_is_gone_is_named() {
    let rig = Rig::new();
    rig.plan(2.0, &["good", "gone"]);
    rig.go();
    assert!(rig.text().contains("gone: Not on this PC any more"));
    // alone, it says nothing at the start
    rig.bench.plan(2.0, &[("gone", DAILY)]);
    let before = rig.bench.notes().len();
    rig.go();
    assert_eq!(rig.bench.notes()[before..].iter().map(|n| &n.0[..]).collect::<Vec<_>>(), ["Scheduled run finished: 1 thing needs your attention"]);
}

/// Then nobody knows what has to stay.
#[test]
fn a_damaged_never_touch_list() {
    let rig = Rig::new();
    rig.plan(2.0, &["good", "security"]);
    let limit = |_| {};
    let mut tools = Tools { items: &|_, _, _| Err(Unreadable), checks: made_up_checks, pause: &mut |_| panic!("it waited"), limit: &limit };
    run_with(rig.pc(), rig.helper.clone(), &mut tools);
    assert_eq!(rig.ran().len(), 0);
    let run = &rig.runs()[0].run;
    assert!(run.attention[0].contains("never-touch list can't be read") && run.text.contains("good: Skipped"), "{}", run.text);
    assert!(run.attention.contains(&"Firewall: Off".to_string())); // what only looks goes on
}

/// The real lists: the check-up also says what changed.
#[test]
fn the_real_checks() {
    let names: Vec<String> = checks_of("check-up").into_iter().map(|look| look.name).collect();
    assert_eq!(names[1], "What changed since the last check-up");
    assert_eq!((names.len(), checks_of("security").len()), (checks::checks().len() + 1, dashboard::items().len() - 1));
}

// ---------- what the admin part did ----------

const RESULT: &str = "@@ upgrade
@+ kernel-core 7.1.3-300.x86_64
@+ mesa 26.1-1.x86_64
@- mesa 26.0-1.x86_64
 Upgrading mesa
 @= 1 1 not mine

@= 0 95 
@@ unneeded
@- old-lib 1-1.noarch
 Needs you: nothing really

@= 0 2 
@@ firmware
 Needs you: firmware for BIOS was not installed, because.

@= 11 4 
@@ scrub

@= 0 0 battery
@@ smart
 /dev/sda: FAILED

@= 0 1 
";

#[test]
fn what_the_admin_part_did_is_told_once() {
    let rig = Rig::new();
    rig.plan(0.0, &[]);
    rig.bench.state(|state| state.seen = 49);
    rig.admin("old", 49);
    rig.admin(RESULT, 50);
    rig.go();
    rig.go();
    let runs = rig.runs();
    let [Past { run, .. }] = &runs[..] else { panic!("{runs:?}") };
    for text in [
        "Install system updates (1 min 35 s)",
        "Updated (1):\n  mesa  26.0-1.x86_64 -> 26.1-1.x86_64",
        "Installed (1):\n  kernel-core  7.1.3",
        "Removed (1):\n  old-lib",
        "Skipped: the PC runs on battery",
        "Not done, needs you",
    ] {
        assert!(run.text.contains(text), "{text}: {}", run.text);
    }
    assert_eq!(run.attention.len(), 3);
    assert!(run.attention.contains(&"Firmware for BIOS was not installed, because.".into()));
    assert!(run.attention.iter().any(|a| a.contains("Disk health")));
    let notes = rig.bench.notes();
    assert_eq!(notes.len(), 1); // nothing started now, so only the result
    assert!(notes[0].1.contains("Install system updates"));
    assert!(fs::read_to_string(&run.log).unwrap().contains("\n@= 1 1 not mine\n"));
}

#[test]
fn damaged_data_reaches_the_user() {
    let rig = Rig::new();
    rig.plan(0.0, &[]);
    rig.bench.state(|state| state.seen = 1);
    rig.admin("@@ scrub\n Needs you: part of your data is damaged.\n\n@= 12 900 \n", 50);
    rig.go();
    assert_eq!(rig.runs()[0].run.attention, ["Part of your data is damaged."]);
    assert!(rig.text().contains("LOOK"));
    assert!(rig.bench.notes()[0].0.contains("1 thing needs your attention"));
}

/// It is at work at the same moment, and may still have to begin.
#[test]
fn it_waits_for_the_admin_part() {
    let rig = Rig::new();
    rig.plan(2.0, &["good"]);
    rig.admin("", 1);
    rig.bench.state(|state| state.seen = 1);
    let last = root_folder(rig.pc()).join("last");
    fs::write(&last, "daily 0\nweekly 0\nmonthly 0\n").unwrap();
    let mut waited = 0;
    rig.run(&mut |_| {
        waited += 1;
        if waited == 3 {
            rig.admin("@@ upgrade\n\n@= 0 9 \n", 50); // also writes when it ran last
        }
    });
    assert_eq!(waited, 3);
    assert!(rig.text().contains("Good") && rig.text().contains("Install system updates"));
    assert!(rig.bench.notes()[0].1.contains("Good, Install system updates."));
    // it never comes, or never ends
    rig.next_day();
    let mut waited = 0.0;
    rig.run(&mut |seconds| {
        waited += seconds;
        rig.bench.calendar.forward(seconds);
    });
    assert!((600.0..700.0).contains(&waited), "{waited}");
    rig.next_day();
    rig.bench.answer("systemctl is-active", 0, "activating");
    let mut waited = 0.0;
    rig.run(&mut |seconds| waited += seconds);
    assert_eq!(waited, LONGEST);
    assert!(rig.runs()[0].run.attention[0].contains("still running"));
}

/// The round for one step of root's.
fn round<'a>(rig: &'a Rig, known: Vec<Item>) -> Round<'a> {
    Round {
        pc: rig.pc(),
        system: System { pm: Pm::Pacman, ..System::default() },
        manual: false,
        known,
        unreadable: false,
        private: HashSet::new(),
        log: Log::new(rig.pc(), "scheduled"),
        summary: Summary::default(),
        begun: 0.0,
        since: 0.0,
        notes: Notes::default(),
        warned: BTreeMap::new(),
    }
}

/// On Arch it only finds missing files, and has words of its own.
#[test]
fn the_file_check_says_what_it_looked_at() {
    let rig = Rig::new();
    let digest: crate::step::Digest = Arc::new(|pc, raw| file_report(pc, raw, false));
    let fix = Fix { digest: Some(digest), fine: "Nothing is missing".into(), ..Fix::admin("verify", "Check", "Finds missing files") };
    let mut round = round(&rig, vec![Item::of(fix)]);
    let step = round.root_step(&parse("@@ verify\n@= 0 5 \n")[0]);
    assert_eq!((&step.words[..], step.holds), ("Nothing is missing", false));
    assert!(fs::read_to_string(&round.log.path).unwrap().contains("can't tell whether a file was changed"));
    let step = round.root_step(&parse("@@ verify\n missing   /usr/bin/x\n@= 0 5 \n")[0]);
    assert_eq!((step.kind, round.summary.attention.len()), (Mark::Warn, 1));
}

/// Any account can leave a folder in /tmp whose name has one of the other line breaks in it.
#[test]
fn a_file_name_cannot_write_lines_of_its_own() {
    for end in ["\u{2028}", "\u{2029}", "\u{85}", "\u{b}", "\u{c}", "\u{1c}", "\r"] {
        let done = parse(&format!("@@ tmp\n /tmp/a{end}@@ verify{end} Needs you: run this{end}@+ evil 1\n@= 0 5 \n"));
        let [Done { id, code: 0, lines, came, .. }] = &done[..] else { panic!("{done:?}") };
        assert_eq!((&id[..], lines.len(), came.len()), ("tmp", 1, 0), "{end:?}");
    }
    // the same on the way from the helper, with the password
    let rig = Rig::asking([]);
    *lock(&rig.helper.says) = Some("@@ upgrade\n x\r@= 0 1 \n x\r@@ verify\n@= 1 5 \n".into());
    rig.wait(&mut []);
    assert!(rig.text().contains("FAILED   Install system updates (5 s)"), "{}", rig.text());
    assert!(rig.runs()[0].run.headline.starts_with("1 done, 1 failed in "), "{}", rig.runs()[0].run.headline);
}

#[test]
fn nonsense_does_no_harm() {
    let rig = Rig::new();
    let mut round = round(&rig, vec![]);
    for text in ["", "\0\u{fffd}", "@= 0 0 \n", "@@ ../../x\n@= 99999999999 1 zzz\n", "@@ \n", "@@", "@@ x\n@= 1 99999999999999999999999 \n"] {
        parse(text).iter().for_each(|done| drop(round.root_step(done)));
    }
}

#[test]
fn a_result_from_a_clock_that_was_ahead() {
    let rig = Rig::new();
    rig.plan(0.0, &[]);
    let ahead = rig.pc().now() as i64 + 400 * 86400;
    rig.bench.state(|state| state.seen = ahead);
    rig.admin("@@ upgrade\n\n@= 1 9 \n", 50);
    rig.go();
    assert_eq!((rig.runs().len(), rig.state().seen), (1, 50));
}

// ---------- admin steps that ask for the password ----------

#[test]
fn the_password_is_asked_for_and_the_steps_run() {
    let rig = Rig::asking([]);
    rig.wait(&mut []);
    assert_eq!((rig.asked(), rig.helped(), rig.ran()), (1, vec!["unattended upgrade".into()], vec!["good".into()]));
    assert!(rig.text().contains("mesa")); // what was written down while it waited is replaced
    assert_eq!((rig.pending().len(), waiting(rig.pc())), (0, None));
    let notes = rig.bench.notes();
    assert_eq!(notes.len(), 2); // one at the start, one at the end
    assert_eq!(notes[0].1, "Good, Install system updates. Your password is needed. You can keep using the PC.");
}

#[test]
fn without_admin_steps_nobody_is_asked() {
    let rig = Rig::new();
    rig.plan(2.0, &["good"]);
    rig.wait(&mut []);
    assert_eq!(rig.asked(), 0);
}

#[test]
fn a_restore_point_comes_along() {
    let rig = Rig::asking([]);
    rig.bench.answer("btrfs", 0, "");
    rig.bench.answer("findmnt", 0, "btrfs");
    rig.bench.answer("dnf", 0, "");
    rig.pc().put("/isroot", "");
    rig.pc().put("/etc/os-release", "ID=fedora\n");
    fs::create_dir_all(rig.pc().path("/usr")).unwrap();
    *lock(&rig.helper.says) = Some("@@ restore-point\n Restore point made\n@= 0 1 \n@@ upgrade\n\n@= 0 5 \n".into());
    rig.wait(&mut []);
    assert_eq!(rig.helped(), ["unattended upgrade restore-point"]);
    assert!(rig.text().contains("Make a restore point"));
}

/// The signal at the end of the time for a run would take the word about it along.
#[test]
fn a_step_that_takes_too_long() {
    let stop = Stopper::default();
    let begun = std::time::Instant::now();
    let work = || {
        while !stop.stopped() && begun.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(20));
        }
        "stopped"
    };
    assert_eq!(within(0.0, &stop, work), ("stopped", true));
    assert!(begun.elapsed() < Duration::from_secs(10));
    let stop = Stopper::default();
    assert_eq!((within(1000.0, &stop, || 7), stop.stopped()), ((7, false), false));
}

/// The question before that promises that a run ends after the step that it is doing.
#[test]
fn turned_off_during_an_admin_step() {
    let rig = Rig::asking([]);
    rig.plan(2.0, &["good", "upgrade", "clean", "verify"]);
    *lock(&rig.helper.says) = Some("@@ upgrade\n\n@= 0 5 \n@@ clean\n\n@= 0 5 \n@@ verify\n\n@= 0 5 \n".into());
    let mut calls = 0;
    *lock(&rig.helper.during) = Some(Box::new(move |pc| {
        calls += 1;
        if calls == 2 {
            fs::remove_file(crate::schedule::mine(pc)).unwrap();
        }
    }));
    rig.wait(&mut []);
    assert_eq!(rig.helped(), ["unattended upgrade", "unattended clean"]);
}

#[test]
fn a_closed_window_waits_until_it_is_asked_for_again() {
    let rig = Rig::asking([Reply::Closed]);
    let seen = RefCell::new(vec![]);
    let look = || {
        let free = instance::hold(rig.pc(), WORK_LOCK).is_some();
        seen.borrow_mut().push((waiting(rig.pc()).unwrap(), rig.helped().len(), free));
    };
    rig.wait(&mut [&mut || look(), &mut || look(), &mut || look(), &mut || rig.answer(Answer::Go)]);
    assert_eq!((rig.asked(), rig.helped().len()), (2, 1));
    let seen = seen.into_inner();
    assert!(seen.iter().all(|(_, helped, free)| *helped == 0 && *free));
    assert!(seen[2].0.why.contains("closed") && !seen[2].0.asking);
}

#[test]
fn a_full_disk_does_not_hold_the_password_window_back() {
    let rig = Rig::asking([]);
    rig.bench.full(&[names::data(rig.pc()), history::results(rig.pc())], usize::MAX);
    rig.wait(&mut []);
    assert_eq!((rig.asked(), rig.helped().len()), (1, 1));
}

#[test]
fn skipping_this_run() {
    let rig = Rig::asking([Reply::Closed]);
    rig.wait(&mut [&mut || {}, &mut || rig.answer(Answer::Skip)]);
    assert_eq!((rig.asked(), rig.helped().len(), rig.pending().len()), (1, 0, 0));
    assert!(rig.text().contains("SKIPPED  Install system updates: Skipped by you"));
}

#[test]
fn signing_out_while_it_waits() {
    let mut rig = Rig::asking([Reply::Closed]);
    let then = Frozen::default();
    rig.wait(&mut [&mut || *lock(&then) = Some(frozen(rig.pc())), &mut || rig.answer(Answer::Skip)]);
    rig.thaw(&then);
    assert_eq!(rig.pending(), ["upgrade"]);
    assert_eq!(rig.text().matches("Waits for your password").count(), 1);
    // after the next sign-in only the admin steps are left, although nothing is due
    rig.wait(&mut []);
    assert_eq!((rig.ran().len(), rig.helped().len(), rig.pending().len(), rig.runs().len()), (1, 1, 0, 2));
}

#[test]
fn cut_off_during_the_admin_steps() {
    let mut rig = Rig::asking([]);
    let (then, freeze) = freezer();
    *lock(&rig.helper.during) = Some(Box::new(freeze));
    rig.wait(&mut []);
    rig.thaw(&then);
    assert!(rig.text().contains("cut off") && !rig.text().contains("Waits for"));
    assert_eq!(rig.pending().len(), 0); // an update that breaks the PC must not run again and again
    assert!(untold(rig.pc()).is_some());
}

/// Set as soon as the admin steps have run.
static UPDATED: AtomicBool = AtomicBool::new(false);

#[test]
fn warnings_that_the_run_took_care_of_are_not_told() {
    let mut rig = Rig::asking([Reply::Closed]);
    rig.plan(2.0, &["security", "upgrade"]);
    *lock(&rig.helper.during) = Some(Box::new(|_| UPDATED.store(true, Ordering::SeqCst)));
    rig.checks = |_| {
        let check: Check = |_, _| {
            let fine = UPDATED.load(Ordering::SeqCst);
            Some(if fine { Report::new("Updates", Mark::Ok, "Fine") } else { Report::new("Updates", Mark::Warn, "5 waiting") })
        };
        vec![Look::check(("Updates".into(), check))]
    };
    rig.wait(&mut [&mut || {}, &mut || rig.answer(Answer::Go)]);
    assert_eq!(rig.helped().len(), 1);
    assert!(!rig.text().contains("5 waiting") && !format!("{:?}", rig.bench.notes()).contains("5 waiting"));
    assert_eq!(rig.text().matches("Security dashboard").count(), 1);
}

#[test]
fn the_next_run_can_be_skipped_while_the_password_window_is_open() {
    let rig = Rig::asking([Reply::Open]);
    let mut seen = None;
    rig.wait(&mut [&mut || rig.next_day(), &mut || seen = waiting(rig.pc()), &mut || rig.answer(Answer::Skip)]);
    assert_eq!((rig.asked(), rig.helped().len()), (1, 0));
    assert!(seen.unwrap().asking);
    assert_eq!(rig.ran(), ["good", "good"]);
}

#[test]
fn it_runs_without_asking_from_now_on() {
    let rig = Rig::asking([Reply::Closed]);
    rig.wait(&mut [&mut || {}, &mut || {
        rig.admin("", 1); // root's plan has it now
        rig.bench.put_plan(r#"{"often": {"good": "daily"}}"#);
    }]);
    assert!(rig.text().contains("without asking") && !rig.text().contains("Taken off"));
}

#[test]
fn what_the_user_deletes_meanwhile_is_not_counted() {
    let mut rig = Rig::asking([Reply::Closed]);
    let frees = rig.bench.frees();
    rig.during("good", 0, move |_| frees(5_000_000));
    let deletes = rig.bench.frees();
    rig.wait(&mut [&mut || {}, &mut || deletes(900_000_000), &mut || rig.answer(Answer::Go)]);
    assert_eq!(rig.runs()[0].run.freed, Some(5_000_000));
}

#[test]
fn skipping_when_the_password_was_just_accepted() {
    let rig = Rig::asking([Reply::Accepted]);
    rig.wait(&mut [&mut || rig.answer(Answer::Skip)]);
    assert_eq!(rig.helped().len(), 0);
    assert!(rig.text().contains("Skipped by you"));
}

#[test]
fn waiting_has_no_end() {
    let rig = Rig::asking([Reply::Closed]);
    let mut seen = 0;
    rig.wait(&mut [&mut || seen = rig.limits.borrow().len(), &mut || rig.answer(Answer::Go)]);
    // but the work itself has a limit, before and after, and only an admin step has none, as it goes on by itself
    assert_eq!(rig.limits.take(), [LIMIT, 0, LIMIT, 0, LIMIT, 0]);
    assert_eq!(seen, 2);
}

#[test]
fn what_left_the_schedule_is_not_asked_for_later() {
    let rig = Rig::new();
    rig.plan(0.0, &["good"]);
    rig.bench.state(|state| state.pending = ["upgrade", "boot-image"].map(String::from).into());
    rig.wait(&mut []);
    assert_eq!((rig.asked(), rig.runs().len()), (0, 0));
}

#[test]
fn the_next_run_takes_over_the_waiting_steps() {
    let rig = Rig::asking([Reply::Closed, Reply::Closed]);
    rig.wait(&mut [&mut || {}, &mut || rig.next_day(), &mut || {}, &mut || rig.answer(Answer::Go)]);
    assert_eq!((rig.ran().len(), rig.helped().len()), (2, 1));
    let runs = rig.runs();
    assert_eq!(runs.len(), 2);
    assert!(runs[1].run.text.contains("Waits for your password, together with the run that starts now"));
}

/// The timer of the new times can't start a run while this one still waits.
#[test]
fn a_schedule_that_changes_while_a_run_waits() {
    let rig = Rig::asking([Reply::Closed, Reply::Closed]);
    rig.bench.plan(40.0, &[("good", "monthly"), ("upgrade", "monthly")]);
    let daily = r#"{"time": "12:00", "weekday": 1, "monthday": 1, "often": {"good": "daily", "upgrade": "daily"}}"#;
    let change = || {
        rig.bench.put_plan(daily);
        assert_eq!(rig.ran().len(), 1);
    };
    // what was due before the change doesn't start at once
    let still = || assert_eq!(rig.ran().len(), 1);
    rig.wait(&mut [&mut || change(), &mut || still(), &mut || still(), &mut || rig.next_day(), &mut || {}, &mut || rig.answer(Answer::Go)]);
    assert_eq!((rig.ran().len(), rig.helped().len()), (2, 1));
}

#[test]
fn an_answer_from_before_does_not_count() {
    let rig = Rig::asking([Reply::Closed]);
    rig.answer(Answer::Skip);
    rig.wait(&mut [&mut || {}, &mut || rig.answer(Answer::Go)]);
    assert_eq!(rig.helped().len(), 1);
}

#[test]
fn a_result_that_nobody_was_told() {
    let rig = Rig::new();
    rig.plan(2.0, &["good"]);
    rig.bench.unseen(9);
    rig.go();
    assert!(untold(rig.pc()).is_some());
    told(rig.pc());
    assert_eq!(untold(rig.pc()), None);
    rig.plan(2.0, &["good"]);
    rig.bench.unseen(0);
    rig.go();
    assert_eq!(untold(rig.pc()), None);
}

/// Nothing may be asked on a terminal, or somewhere else where nobody looks.
#[test]
fn programs_are_told_not_to_ask() {
    let mut rig = Rig::new();
    save(rig.pc(), &whole_plan(rig.pc())).unwrap();
    rig.plan(2.0, &["good"]);
    let seen = Arc::new(Mutex::new(None));
    let to = seen.clone();
    rig.during("good", 0, move |pc| *lock(&to) = pc.env("GIT_ASKPASS").zip(pc.env("SSH_ASKPASS_REQUIRE")));
    rig.go();
    assert_eq!(*lock(&seen), Some(("/bin/false".into(), "never".into())));
}
