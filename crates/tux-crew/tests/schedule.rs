// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page with the scheduled runs. Its systemd is made up.

mod common;

use std::sync::{Arc, Mutex};

use common::{PROGRAMS, Rig, rig_with};
use crew::pc::Pc;
use crew::schedule::{self, Often};
use crew::step::ended;
use crew::{names, schednote};

/// What systemd says, and what it was asked.
#[derive(Default)]
struct Systemd {
    asked: Vec<String>,
    active: String,
    enabled: String,
    refuses: bool,
}

struct Bench {
    rig: Rig,
    systemd: Arc<Mutex<Systemd>>,
}

fn bench() -> Bench {
    bench_with(|pc| pc)
}

/// A PC with systemd, the AppImage, a shell history and a screenshot.
fn bench_with(prepare: impl FnOnce(Pc) -> Pc) -> Bench {
    let systemd = Arc::new(Mutex::new(Systemd::default()));
    let hears = systemd.clone();
    let rig = rig_with(
        |mut pc| {
            pc.uid = nix::unistd::geteuid().as_raw();
            pc.put("/run/systemd/system/x", "");
            let app = pc.home.join("Tux-Crew");
            std::fs::write(&app, "").unwrap();
            std::fs::write(pc.home.join(".bash_history"), "ls\n").unwrap();
            std::fs::create_dir_all(pc.home.join("Pictures")).unwrap();
            std::fs::write(pc.home.join("Pictures/Screenshot_20260101_010101.png"), "x").unwrap();
            let me = std::process::id();
            pc.put(&format!("/proc/{me}/stat"), format!("{me} (x) S 1 1 1 0 0 0 0 0 0 0 1 1 0 0 20 0 1 0 100 0"));
            let pc = pc.with_env("APPIMAGE", &app).answers(move |cmd| {
                let whole = cmd.join(" ");
                if cmd[0] != "systemctl" {
                    return PROGRAMS.iter().find(|(words, ..)| *words == whole).map(|(_, code, out)| (*code, out.to_string()));
                }
                let mut s = hears.lock().unwrap();
                s.asked.push(whole);
                Some(match cmd {
                    [.., "is-active", _] => (0, s.active.clone()),
                    [.., "is-enabled", _] => (0, s.enabled.clone()),
                    _ => (i32::from(s.refuses), String::new()),
                })
            });
            prepare(pc)
        },
        1120.0,
        800.0,
    );
    let mut bench = Bench { rig, systemd };
    bench.rig.app().go_to("SCHEDULE");
    bench
}

impl Bench {
    fn ready(&mut self) {
        let systemd = self.systemd.clone();
        self.rig.until("systemd was asked", move |_| systemd.lock().unwrap().asked.iter().any(|a| a.contains("is-enabled")));
        self.until_sees("Terminal command history");
    }
    fn until_sees(&mut self, text: &str) {
        for _ in 0..1000 {
            if self.rig.sees(text) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            self.rig.frames(1);
        }
        panic!("never saw {text} among {:?}", self.rig.buttons());
    }
    fn set(&self, how: impl FnOnce(&mut Systemd)) {
        how(&mut self.systemd.lock().unwrap());
    }
    fn did(&self, words: &str) -> bool {
        self.systemd.lock().unwrap().asked.iter().any(|a| a.contains(words))
    }
    /// The page looks again, as it does every few seconds.
    fn look_again(&mut self) {
        self.rig.app().go_to("CHECK-UP");
        self.rig.app().go_to("SCHEDULE");
        self.rig.frames(2);
    }
    /// The live output without its line ends, which are where there was no more room.
    fn output(&self) -> String {
        self.rig.output().split_whitespace().collect::<Vec<_>>().join(" ")
    }
    fn choose(&mut self, list: &str, one: &str) {
        self.rig.press(list);
        self.rig.press(one);
    }
    fn save(&mut self) {
        self.rig.press("Save schedule…");
        self.rig.asks("Save this schedule?");
        self.rig.answer("y");
    }
    /// With a step in it that deletes for good.
    fn save_for_good(&mut self) {
        self.save();
        self.rig.asks("Delete them for good on every run?");
        self.rig.answer("y");
        self.rig.idle();
    }
}

/// Root's part, as the admin helper would have left it.
fn put_root_plan(pc: &Pc, steps: &str) {
    pc.put(&format!("/var/lib/tux-crew/{}/plan", pc.uid), format!("time 12:00\nweekday 1\nmonthday 1\n{steps}"));
}

fn put_run(pc: &Pc, at: i64, attention: &str) {
    let folder = history_folder(pc);
    std::fs::create_dir_all(&folder).unwrap();
    let text = format!(
        r#"{{"at": {at}, "manual": true, "headline": "2 done", "attention": [{attention}], "text": "DONE     Empty the Trash", "log": "", "freed": null, "failed": 0}}"#
    );
    std::fs::write(folder.join(format!("{at}.json")), text).unwrap();
}
fn history_folder(pc: &Pc) -> std::path::PathBuf {
    crew::history::results(pc)
}

#[test]
fn nothing_is_on_until_the_user_turns_it_on() {
    let mut b = bench();
    b.ready();
    b.until_sees("Nothing is scheduled. Tick what should run by itself, then save.");
    assert!(!b.rig.can_use("Run now…") && !b.rig.can_use("Turn off…"));
    b.rig.press("Save schedule…");
    assert!(b.rig.sees("Tick at least one box first, or press Turn off."));
    assert!(!b.did(" enable ") && !b.did("restart"), "{:?}", b.systemd.lock().unwrap().asked);
    assert!(b.rig.sees("Old kernels are removed without asking.") && b.rig.sees("Needs care") && b.rig.sees("Permanent loss"));
    assert!(schedule::whole_plan(&b.rig.pc).often.is_empty());
    // root's part can stay behind after an update
    assert!(!b.rig.sees("couldn't be renewed"));
    *b.rig.helper.old_copy.lock().unwrap() = "No space left (code 1)".into();
    b.rig.frames(2);
    assert!(b.rig.sees("the admin part of the schedule couldn't be renewed") && b.rig.sees("No space left (code 1)"));
}

fn papers(pc: &Pc) -> crew::copies::Backup {
    crew::copies::Backup {
        id: "1".into(),
        name: "Papers".into(),
        from: pc.home.join("Documents"),
        to: crew::copies::Place::Folder(pc.path("/media/usb")),
        gone: crew::copies::Gone::Follows,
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

/// It is on the plan, but there was no backup for a while.
#[test]
fn a_step_that_comes_back_keeps_how_often_it_runs() {
    let often = |all: &[(&str, Often)]| all.iter().map(|(id, often)| (id.to_string(), *often)).collect();
    let mut b = bench_with(|pc| {
        let plan = schedule::Plan { often: often(&[("trash", Often::Weekly), ("backups", Often::Daily)]), ..schedule::Plan::default() };
        schedule::save(&pc, &plan).unwrap();
        pc
    });
    b.ready();
    assert!(!b.rig.sees("Make your backups"));
    crew::copies::put(&b.rig.pc, papers(&b.rig.pc)).unwrap();
    b.look_again();
    b.until_sees("Make your backups");
    b.save_for_good();
    assert_eq!(schedule::my_plan(&b.rig.pc).often, often(&[("trash", Often::Weekly), ("backups", Often::Daily)]), "{}", b.rig.output());
    // saved somewhere else meanwhile: that is what counts, and not what the page had before
    schedule::save(&b.rig.pc, &schedule::Plan { often: often(&[("trash", Often::Monthly)]), ..schedule::Plan::default() }).unwrap();
    b.look_again();
    b.until_sees("Make your backups");
    b.rig.frames(5);
    b.save_for_good();
    assert_eq!(schedule::my_plan(&b.rig.pc).often, often(&[("trash", Often::Monthly)]), "{}", b.rig.output());
}

/// The page Backups sends people here. The app doesn't have to be started again for that.
#[test]
fn a_backup_that_is_new_since_the_last_time() {
    let mut b = bench();
    b.ready();
    b.rig.press("Empty the Trash");
    b.choose("Time", "13:00");
    assert!(!b.rig.sees("Make your backups"));
    crew::copies::put(&b.rig.pc, papers(&b.rig.pc)).unwrap();
    b.look_again();
    b.until_sees("Make your backups");
    assert!(b.rig.sees("replaced or deleted in the copy too, for good and without a question: Papers."));
    b.rig.press("Make your backups");
    b.save();
    let said = b.output();
    assert!(said.contains("at 13:00") && said.contains("Empty the Trash") && said.contains("without a question: Papers."), "{said}");
}

#[test]
fn what_can_do_harm_has_no_button_for_all() {
    let mut b = bench();
    b.ready();
    for name in ["Check and report", "Updates and upkeep", "History and recent files"] {
        b.rig.press(&format!("Tick all: {name}"));
    }
    let buttons = b.rig.buttons();
    assert!(!buttons.iter().any(|n| n == "Tick all: Needs care" || n == "Tick all: Permanent loss"), "{buttons:?}");
    b.rig.press("Save schedule…");
    b.rig.asks("Save this schedule?");
    let text = b.rig.output();
    assert!(text.contains("Check-up") && !text.contains("Only remind me"), "{text}"); // the check-up makes the reminder pointless
    assert!(!text.contains("Remove old kernels") && !text.contains("Screenshots"), "{text}");
    b.rig.answer("n");
}

#[test]
fn saving_says_what_happens_and_asks_twice_for_what_is_lost() {
    let mut b = bench();
    b.ready();
    for step in ["Check-up", "Terminal command history", "Screenshots"] {
        b.rig.press(step);
    }
    b.choose("How often: Check-up", "Daily");
    b.choose("Time", "07:30");
    b.rig.picture("schedule");
    b.rig.press("Save schedule…");
    b.rig.asks("Save this schedule?");
    let text = b.rig.output();
    for part in [
        "From now on these run by themselves. You are not asked again before each run.",
        "  Every day at 07:30\n    Check-up",
        "  Every Monday at 07:30\n    Terminal command history",
        "Deleted for good each time, without the Trash:\n",
    ] {
        assert!(text.contains(part), "{part} is missing in\n{text}");
    }
    assert!(!text.contains("(admin)") && !text.split("without the Trash:").nth(1).unwrap().contains("Screenshots"), "{text}");
    b.rig.answer("y");
    b.rig.asks("Delete them for good on every run?");
    assert!(b.rig.output().contains("Deleted on every run and can't be brought back:\n  Screenshots"), "{}", b.rig.output());
    b.rig.answer("n");
    assert!(b.rig.sees("Not saved.") && schedule::whole_plan(&b.rig.pc).often.is_empty());
    // what was ticked is still there
    b.save();
    b.rig.asks("Delete them for good on every run?");
    b.rig.answer("y");
    b.rig.idle();
    assert!(b.rig.sees("Saved."));
    let plan = schedule::whole_plan(&b.rig.pc);
    assert_eq!((plan.time(), plan.often.len(), plan.often["check-up"]), ("07:30".into(), 3, Often::Daily));
    assert!(b.did("enable tux-crew-schedule.timer") && b.rig.helper.asked().is_empty());
    b.until_sees("3 steps on the schedule. Next run: ");
    assert!(b.rig.can_use("Run now…") && b.rig.can_use("Turn off…"));
}

#[test]
fn admin_steps_ask_each_time_unless_the_user_wants_it_otherwise() {
    let mut b = bench();
    b.ready();
    b.rig.press("Install system updates");
    assert!(b.rig.sees("The admin steps wait until you enter the password."));
    b.rig.press("Save schedule…");
    b.rig.asks("Save this schedule?");
    assert!(b.output().contains("before each run, except for the password of the admin steps."), "{}", b.output());
    b.rig.answer("n");
    b.choose("Admin steps", "Run without asking");
    b.rig.press("Save schedule…");
    b.rig.asks("Save this schedule?");
    let text = b.output();
    assert!(text.contains("before each run.") && text.contains("Only the admin steps in this list can run without it."), "{text}");
    // without the password nothing is saved, and nothing is forgotten
    *b.rig.helper.refuses.lock().unwrap() = Some("Wrong password.".into());
    b.rig.answer("y");
    b.rig.idle();
    assert!(b.rig.sees("Wrong password.") && b.rig.helper.asked().is_empty() && schedule::whole_plan(&b.rig.pc).often.is_empty());
    *b.rig.helper.refuses.lock().unwrap() = None;
    b.rig.helper.say("schedule-set 12:00 1 1 upgrade=weekly", 1, &["No room left."]);
    b.save();
    b.rig.idle();
    assert!(b.rig.sees("No room left.") && schedule::whole_plan(&b.rig.pc).often.is_empty());
    b.rig.helper.say("schedule-set 12:00 1 1 upgrade=weekly", 0, &[]);
    put_root_plan(&b.rig.pc, "step upgrade weekly\n");
    b.save();
    b.rig.idle();
    assert!(b.rig.sees("Saved."));
    assert_eq!(b.rig.helper.asked().last().unwrap(), "schedule-set 12:00 1 1 upgrade=weekly");
    assert!(schedule::my_plan(&b.rig.pc).often.is_empty() && schedule::whole_plan(&b.rig.pc).often.len() == 1);
    // the admin part is saved, and the other one can't be
    let units = b.rig.pc.config_home().join("systemd");
    std::fs::remove_dir_all(&units).unwrap();
    std::fs::write(&units, "x").unwrap();
    b.save();
    b.rig.idle();
    assert!(b.rig.sees("The admin steps are on the schedule. Press \"Turn off…\" to remove them."), "{:?}", b.rig.lines());
}

#[test]
fn the_risk_is_said_again() {
    let mut b = bench();
    b.ready();
    b.rig.press("Remove old kernels, keeping two");
    b.rig.press("Save schedule…");
    b.rig.asks("Save this schedule?");
    assert!(b.output().contains("Remove old kernels, keeping two: Old kernels are removed without asking."), "{}", b.output());
}

#[test]
fn systemd_can_refuse_the_timer_or_have_it_turned_off() {
    let mut b = bench();
    b.ready();
    b.set(|s| s.refuses = true);
    b.rig.press("Security dashboard");
    b.save();
    b.rig.idle();
    assert!(b.rig.sees("systemd didn't accept the part that runs as you"));
    b.set(|s| (s.refuses, s.enabled) = (false, "disabled".into()));
    b.look_again();
    b.until_sees("its timer is turned off in systemd");
}

#[test]
fn the_whole_group_can_have_the_same_time() {
    let mut b = bench();
    b.ready();
    b.rig.press("Tick all: Check and report");
    b.choose("How often: Security dashboard", "Daily");
    b.choose("How often, for the whole group: Check and report", "Monthly");
    b.save();
    b.rig.idle();
    let plan = schedule::whole_plan(&b.rig.pc);
    assert!(plan.often.len() >= 3 && plan.often.values().all(|o| *o == Often::Monthly), "{plan:?}");
}

/// One list at the top sets it for everything, and the days are only asked for where something runs on them.
#[test]
fn one_list_says_how_often_all_of_it_runs() {
    const ALL: &str = "How often does it run?";
    let mut b = bench();
    b.ready();
    let has = |b: &Bench, name: &str| b.rig.lines().iter().any(|line| line == name) || b.rig.sees(name);
    assert!(has(&b, "Weekly on") && !has(&b, "Monthly on day"));
    b.rig.press("Check-up");
    b.choose(ALL, "Daily");
    assert!(!has(&b, "Weekly on") && !has(&b, "Monthly on day"));
    // what is ticked after that follows
    b.rig.press("Security dashboard");
    assert!(b.rig.sees("For everything that you tick below."));
    b.rig.picture("schedule-daily");
    // one of them has a rhythm of its own
    b.choose("How often: Security dashboard", "Monthly");
    assert!(has(&b, "Monthly on day") && b.rig.sees("Not everything that is ticked runs equally often."));
    b.choose("Monthly on day", "15");
    b.rig.picture("schedule-mixed");
    b.save();
    b.rig.idle();
    let plan = schedule::whole_plan(&b.rig.pc);
    assert_eq!((plan.often["check-up"], plan.often["security"], plan.monthday), (Often::Daily, Often::Monthly, 15), "{}", b.rig.output());
    // and back to one for all
    b.choose(ALL, "Monthly");
    b.save();
    b.rig.idle();
    let plan = schedule::whole_plan(&b.rig.pc);
    assert!(plan.often.len() == 2 && plan.often.values().all(|o| *o == Often::Monthly), "{plan:?}");
    assert!(!has(&b, "Weekly on"));
    // what isn't ticked when the page opens follows as well
    b.rig.press("Crash report");
    assert!(b.rig.sees("For everything that you tick below."));
}

#[test]
fn no_run_in_the_system_that_was_kept() {
    let mut b = bench();
    b.ready();
    b.rig.press("Security dashboard");
    b.save();
    b.rig.idle();
    b.rig.pc.put("/proc/self/mountinfo", "20 1 0:30 /root.before-20261226-013000 / rw - btrfs /dev/sda3 rw\n");
    b.rig.press("Run now…");
    assert!(b.rig.sees("Nothing was started: this system runs for this one time only"));
    assert!(!b.rig.output().contains("Run everything on the saved schedule now?") && !b.did("start --no-block"));
}

/// It names what it runs, and says so where it can't.
#[test]
fn a_schedule_with_a_step_that_is_not_known() {
    let mut b = bench();
    b.ready();
    b.rig.press("Security dashboard");
    b.save();
    b.rig.idle();
    let file = crew::names::config(&b.rig.pc).join("schedule.json");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replacen("\"security\"", "\"cache:gone\": \"daily\", \"security\"", 1)).unwrap();
    println!("{}", std::fs::read_to_string(&file).unwrap());
    b.rig.press("Run now…");
    b.rig.asks("Run everything on the saved schedule now?");
    assert!(b.rig.warned("1 of these steps can't be named now."), "{}", b.rig.output());
}

#[test]
fn a_run_starts_waits_and_ends() {
    let mut b = bench();
    b.ready();
    b.rig.press("Security dashboard");
    b.rig.press("Install system updates");
    b.save();
    b.rig.idle();
    b.until_sees("2 steps on the schedule.");
    b.rig.press("Run now…");
    b.rig.asks("Run everything on the saved schedule now?");
    assert!(b.rig.output().contains("That is 2 steps. It runs in the background") && b.rig.output().contains("need your password."));
    assert!(b.rig.output().contains("\n  Security dashboard") && b.rig.output().contains("\n  Install system updates"), "{}", b.rig.output());
    b.rig.answer("y");
    b.rig.idle();
    assert!(b.rig.sees("Started.") && b.did("start --no-block tux-crew-schedule.service"));
    b.set(|s| s.active = "activating".into());
    b.look_again();
    b.until_sees("A scheduled run is at work now.");
    assert!(!b.rig.can_use("Run now…") && b.rig.can_use("Turn off…"));
    // it wants the password
    let (me, folder) = (std::process::id(), names::data(&b.rig.pc));
    std::fs::write(folder.join("waiting.json"), format!(r#"{{"pid": {me}, "born": "100", "asking": false, "why": "You closed it."}}"#)).unwrap();
    b.look_again();
    b.until_sees("A scheduled run waits for your password. You closed it.");
    b.rig.press("Enter password…");
    assert!(b.rig.sees("The password window opens.") && !b.rig.can_use("Skip this run"));
    assert_eq!(std::fs::read_to_string(folder.join("answer")).unwrap(), "go");
    b.look_again();
    b.until_sees("Skip this run");
    b.rig.press("Skip this run");
    assert_eq!(std::fs::read_to_string(folder.join("answer")).unwrap(), "skip");
    b.set(|s| s.active = "inactive".into());
    put_run(&b.rig.pc, 1_780_000_000, "\"Disk space\"");
    b.look_again();
    b.until_sees("The run has finished. Look at Past runs.");
    b.rig.press("Past runs (1)");
    assert!(b.rig.sees("with \"Run now\"") && b.rig.sees("2 done 1 thing needs your attention.") && !b.rig.can_use("Save schedule…"));
    let name = b.rig.buttons().into_iter().find(|n| n.starts_with("Summary of ")).unwrap();
    b.rig.press(&name);
    assert!(b.rig.output().contains("SUMMARY OF THE RUN ON 2026-") && b.rig.output().contains("Empty the Trash"), "{}", b.rig.output());
}

#[test]
fn turning_it_off_takes_all_of_it_away() {
    let mut b = bench();
    b.ready();
    b.rig.press("Security dashboard");
    b.save();
    b.rig.idle();
    put_root_plan(&b.rig.pc, "step clean weekly\n");
    b.set(|s| s.active = "activating".into());
    b.look_again();
    b.until_sees("at work now");
    b.rig.press("Turn off…");
    b.rig.asks("Turn the whole schedule off?");
    let text = b.output();
    assert!(text.contains("It ends after the step that it is doing. Removing the admin steps needs your password."), "{text}");
    b.rig.answer("n");
    assert_eq!(schedule::whole_plan(&b.rig.pc).often.len(), 2);
    // also while a run is at work
    b.rig.press("Turn off…");
    b.rig.asks("Turn the whole schedule off?");
    b.rig.answer("y");
    b.rig.idle();
    assert!(b.rig.sees("The schedule is off."));
    assert_eq!(b.rig.helper.asked(), ["schedule-remove"]);
    assert!(b.did("disable --now tux-crew-schedule.timer") && schedule::my_plan(&b.rig.pc).often.is_empty());
}

/// The admin part is gone here, but a second system on the disk still has its own.
#[test]
fn turning_it_off_when_the_other_system_keeps_its_part() {
    let mut b = bench();
    b.ready();
    b.rig.press("Security dashboard");
    b.save();
    b.rig.idle();
    put_root_plan(&b.rig.pc, "step clean weekly\n");
    b.look_again();
    b.rig.helper.say("schedule-remove", ended::PARTLY, &["This only holds for this system."]);
    b.rig.press("Turn off…");
    b.rig.asks("Turn the whole schedule off?");
    b.rig.answer("y");
    b.rig.idle();
    assert!(b.rig.sees("The schedule is off. This only holds for this system."), "{:?}", b.rig.lines());
    assert!(b.did("disable --now tux-crew-schedule.timer") && schedule::my_plan(&b.rig.pc).often.is_empty());
}

#[test]
fn without_the_appimage_it_says_why() {
    let mut b = bench_with(|pc| pc.with_env("APPIMAGE", "/nowhere"));
    b.until_sees("This needs the app to run as the AppImage itself.");
    b.until_sees("Terminal command history");
    b.rig.frames(3);
    assert!(!b.rig.can_use("Save schedule…") && !b.rig.can_use("Security dashboard") && !b.did("is-enabled"));
}

#[test]
fn a_notification_leads_to_the_past_runs() {
    let mut b = bench_with(|pc| {
        put_run(&pc, 1_780_000_000, "");
        pc
    });
    b.rig.app().go_to("CHECK-UP");
    b.rig.app().show_last_run();
    b.rig.frames(3);
    b.until_sees("Summary");
    assert!(b.rig.sees("2 done") && b.rig.output().contains("SUMMARY OF THE RUN ON"), "{}", b.rig.output());
    assert_eq!(schednote::past_runs(&b.rig.pc).len(), 1);
}
