// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Questions, steps and summaries, as somebody at the window sees them.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use common::{Rig, rig, rig_with};
use crew::history;
use crew::pc::{Pc, Stopper};
use crew::step::{Closing, Fix, Mark, ended, job};
use crew::topgrade;
use egui::Key;
use egui_kittest::kittest::Queryable;
use tux_crew::bridge::{Begun, How, LOOK_UPS};
use tux_crew::output::Kind;
use tux_crew::prompt::Ask;
use tux_crew::rows::Group;
use tux_crew::run;

fn ask(rig: &mut Rig) {
    rig.app().bridge.ask(Ask::new("Go on?").title("ABOUT").part("Something happens."), |app, yes| app.bridge.append(format!("heard {yes}")));
    rig.asks("Go on?");
}

fn fill(rig: &mut Rig, fixes: Vec<Fix>) {
    let ticked = fixes.iter().map(|f| f.id.clone()).collect();
    rig.app().pages.checkup.panel.list.fill(fixes, vec![Group::new("main", "", "")], &ticked);
    rig.frames(2);
}

fn own(id: &str, code: i32, says: &'static str) -> Fix {
    let mut fix = Fix::own(
        id,
        format!("Step {id}"),
        "",
        job(move |_, emit| {
            emit.line(says);
            code
        }),
    );
    fix.record = String::new();
    fix
}

#[test]
fn a_question_takes_y_and_nothing_else() {
    let mut rig = rig();
    ask(&mut rig);
    assert!(rig.sees("Waiting for your answer") && rig.output().contains("ABOUT\n\nSomething happens."), "{}", rig.output());
    assert!(!rig.can_use("Run check-up"));
    rig.answer("y");
    assert!(rig.output().ends_with("Go on? [y/N] y\nheard true"), "{}", rig.output());
    assert!(rig.can_use("Run check-up"));
    for (typed, shown) in [("n", "n"), ("", "n"), ("maybe", "maybe")] {
        ask(&mut rig);
        rig.answer(typed);
        assert!(rig.output().ends_with(&format!("Go on? [y/N] {shown}\nheard false")), "{typed}: {}", rig.output());
    }
    ask(&mut rig);
    rig.key(Key::Escape);
    rig.frames(2);
    assert!(rig.output().ends_with("heard false"));
    ask(&mut rig);
    rig.press("Yes: Go on?");
    assert!(rig.output().ends_with("heard true"));
}

#[test]
fn what_was_typed_before_the_question_is_no_answer() {
    let mut rig = rig();
    rig.app().bridge.ask(Ask::new("Go on?"), |app, yes| app.bridge.append(format!("heard {yes}")));
    rig.frames(2);
    rig.answer("y");
    assert!(rig.app().bridge.prompt.is_open());
    rig.frames(8);
    rig.key(Key::Enter);
    rig.frames(2);
    assert!(rig.output().ends_with("heard false"), "{}", rig.output()); // the y didn't stay in the line either
}

/// Programs that hang must not hold up the window.
#[test]
fn what_a_question_has_to_look_up_first() {
    let programs: &[(&str, i32, &str)] = &[
        ("loginctl list-sessions", 0, "3 1000 alex seat0 tty2\n7 1000 alex - pts/1"),
        ("loginctl show-session", 0, "Name=alex\nRemote=no\nRemoteHost=\n\nName=alex\nRemote=yes\nRemoteHost=192.0.2.7"),
    ];
    let mut rig = rig_with(|pc| pc.programs(programs), 1120.0, 800.0);
    run::run_one_fix(&mut rig.app().bridge, &crew::repairs::ssh(), |_| {});
    assert!(rig.app().bridge.job.is_some() && !rig.app().bridge.prompt.is_open());
    rig.asks("Turn off SSH?");
    let text = rig.output();
    assert!(text.contains("$ loginctl list-sessions --no-legend\n"), "{text}");
    assert!(text.contains("Signed in from another computer right now: alex from 192.0.2.7."), "{text}");
    rig.answer("n");
    assert!(rig.helper.asked().is_empty());
}

/// Only what the run itself asks and says is in its log.
#[test]
fn the_log_of_a_run_has_nothing_of_other_pages() {
    let mut rig = rig();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let mut fix = own("slow", 0, "");
    fix.job = Some(job(move |_, emit| {
        emit.line("begun");
        let _ = wait.lock().unwrap().recv();
        0
    }));
    fill(&mut rig, vec![fix]);
    rig.press("Apply…");
    rig.asks("Apply these changes?");
    rig.answer("y");
    rig.until("it runs", |app| app.bridge.out.text().contains("begun"));
    rig.app().bridge.ask(Ask::new("Close the game?").part("It is Hats."), |app, _| app.bridge.tell("Closed."));
    rig.asks("Close the game?");
    rig.answer("y");
    rig.until("it is told", |app| app.bridge.out.text().contains("Closed."));
    go.send(()).unwrap();
    rig.idle();
    assert!(rig.output().contains("It is Hats.") && rig.output().contains("Close the game? [y/N] y"), "{}", rig.output());
    let log = std::fs::read_to_string(&history::runs(&rig.pc)[0].log).unwrap();
    assert!(log.contains("begun") && !log.contains("Hats") && !log.contains("Close"), "{log}");
}

#[test]
fn other_lines_wait_until_the_answer() {
    let mut rig = rig();
    ask(&mut rig);
    rig.app().bridge.append("late");
    rig.app().bridge.tell("later");
    rig.frames(2);
    assert!(!rig.output().contains("late"));
    rig.answer("n");
    assert!(rig.output().contains("[y/N] n\nlate\n\nlater\nheard false"), "{}", rig.output());
}

#[test]
fn a_run_from_the_list_to_the_summary() {
    let mut rig = rig();
    let mut broken = own("bad", ended::FAILED, "it broke");
    broken.confirm = "Careful with this one.".into();
    fill(&mut rig, vec![own("good", ended::DONE, "all well"), broken]);
    rig.press("Apply…");
    rig.asks("Apply these changes?");
    let text = rig.output();
    assert!(
        text.starts_with("WHAT WILL HAPPEN\n\nThese steps will run, in this order:\n  1. Step good\n  2. Step bad\n\nCareful with this one."),
        "{text}"
    );
    rig.answer("y");
    rig.idle();
    let text = rig.output();
    // nothing was typed for this one, and it says so
    let good = "== Step good\nall well\n# Tux Crew did this itself, without a command.\n== Step good: Done";
    for part in [good, "== Step bad\nit broke\n== Step bad: FAILED (code 1)", "SUMMARY\n1 done, 1 failed"] {
        assert!(text.contains(part), "{part} is missing in\n{text}");
    }
    let panel = &rig.app().pages.checkup.panel;
    assert_eq!((panel.list.rows[0].mark, panel.list.rows[1].mark), (Some(Mark::Done), Some(Mark::Fail)));
    assert!(panel.outcome.contains("Failed: Step bad."), "{}", panel.outcome);
    let runs = history::runs(&rig.pc);
    assert_eq!((runs.len(), runs[0].failed), (1, 1));
    let log = std::fs::read_to_string(&runs[0].log).unwrap();
    assert!(log.contains("all well") && log.contains("it broke") && log.contains("Step bad"), "{log}");
    // and once more with only the one that failed
    rig.press("Try failed steps again");
    rig.asks("Apply these changes?");
    let text = rig.output();
    assert!(!text[text.rfind("WHAT WILL HAPPEN").unwrap()..].contains("Step good"), "{text}");
    rig.answer("n");
    assert_eq!(rig.app().pages.checkup.panel.outcome, "Cancelled. Nothing was changed.");
    assert_eq!(history::runs(&rig.pc).len(), 1);
}

/// Made with commands, as most steps are.
fn typed(id: &str, commands: &'static [&'static [&'static str]]) -> Fix {
    let work = job(move |pc, emit| {
        pc.run(["rpm", "-q", id_of(commands)]);
        commands.iter().map(|cmd| pc.stream(cmd, emit)).max().unwrap_or(0)
    });
    let mut fix = Fix::own(id, format!("Step {id}"), "", work);
    fix.record = String::new();
    fix
}
fn id_of(commands: &[&'static [&'static str]]) -> &'static str {
    commands[0][commands[0].len() - 1]
}

const TYPING: &[(&str, i32, &str)] =
    &[("rpm -q", 0, "one-1\ntwo-2"), ("flatpak update", 0, "Nothing to do."), ("flatpak repair", 1, "It broke."), ("systemctl", 0, "running")];

#[test]
fn a_step_shows_its_commands_as_if_somebody_typed_them() {
    let mut rig = rig_with(|pc| pc.programs(TYPING), 1120.0, 800.0);
    fill(&mut rig, vec![typed("one", &[&["flatpak", "update", "a b"]]), typed("two", &[&["flatpak", "repair", "c"], &["flatpak", "update", "c"]])]);
    rig.press("Apply…");
    rig.asks("Apply these changes?");
    rig.answer("y");
    rig.idle();
    let text = rig.output();
    for part in [
        "== Step one\n$ rpm -q 'a b'\none-1\ntwo-2\n$ flatpak update 'a b'\nNothing to do.\n== Step one: Done",
        "== Step two\n$ rpm -q c\none-1\ntwo-2\n$ flatpak repair c\nIt broke.\n$ flatpak update c\nNothing to do.\n== Step two: FAILED",
    ] {
        assert!(text.contains(part), "{part} is missing in\n{text}");
    }
    let kind = |rig: &mut Rig, text: &str| rig.app().bridge.out.lines().iter().find(|l| l.text == text).unwrap().kind;
    assert_eq!((kind(&mut rig, "$ flatpak repair c"), kind(&mut rig, "It broke.")), (Kind::Typed, Kind::Plain));
    // the log has the commands and what they printed, and not what the app only looked up
    let log = std::fs::read_to_string(&history::runs(&rig.pc)[0].log).unwrap();
    assert!(log.contains("$ rpm -q 'a b'\n$ flatpak update 'a b'\nNothing to do.") && !log.contains("one-1"), "{log}");
    // the reason of a failure is what the step said
    assert!(text.contains("It broke.\n"), "{text}");
}

#[test]
fn a_job_without_steps_shows_its_commands_too() {
    let mut rig = rig_with(|pc| pc.programs(TYPING), 1120.0, 800.0);
    let work = |work: &tux_crew::bridge::Work| {
        for thing in ["one", "two"] {
            work.doing(format!("Checking: {thing}"));
            (0..2).for_each(|_| drop(work.pc.run(["systemctl", "status", thing])));
        }
        work.doing("Nothing to type");
        work.heading("Private");
        work.pc.run(["crontab", "-l"]);
    };
    rig.app().bridge.append("before");
    rig.app().bridge.start(How::doing("Starting"), work, |_, _| {});
    rig.idle();
    // the same answer once more says nothing new, and there is no crontab
    assert_eq!(rig.output(), "before\n\n== Checking: one\n$ systemctl status one\nrunning\n\n== Checking: two\n$ systemctl status two\nrunning");
}

#[test]
fn what_pages_look_up_is_shown_unless_somebody_turns_it_off() {
    let mut rig = rig_with(|pc| pc.programs(TYPING), 1120.0, 800.0);
    let look = |rig: &mut Rig| {
        let said = Arc::new(Mutex::new(false));
        let done = said.clone();
        rig.app().bridge.aside(|work| work.pc.run(["systemctl", "status"]), move |_, _| *done.lock().unwrap() = true);
        rig.until("it looked", |_| *said.lock().unwrap());
        rig.frames(2);
        rig.output()
    };
    assert_eq!(look(&mut rig), "$ systemctl status\nrunning");
    // after a job the pages look again, but what the job said stays at the end until somebody does something
    rig.app().bridge.start(How::doing("Working"), |_| (), |app, _| app.bridge.append("all done"));
    rig.idle();
    assert!(look(&mut rig).ends_with("running\nall done"), "{}", rig.output());
    rig.window.key_press(egui::Key::End);
    rig.frames(2);
    assert!(look(&mut rig).ends_with("all done\n$ systemctl status\nrunning"), "{}", rig.output());
    // what somebody begins next to the job is shown in any case
    rig.app().bridge.settings.turn(LOOK_UPS, false);
    let before = rig.output();
    assert_eq!(look(&mut rig), before);
    let mut begun = Begun::default();
    begun.start(&mut rig.app().bridge, |work| work.pc.run(["flatpak", "update"]), |_, _| {});
    rig.until("it is there", |app| app.bridge.out.text().contains("Nothing to do."));
    assert!(rig.output().ends_with("\n$ flatpak update\nNothing to do."), "{}", rig.output());
}

#[test]
fn what_was_typed_for_a_list_stays_above_the_question() {
    let mut rig = rig_with(|pc| pc.programs(TYPING), 1120.0, 800.0);
    let mut fix = typed("list", &[&["flatpak", "update"]]);
    fix.has_preview = true;
    fix.preview = Some(job(|pc, emit| pc.stream(&["rpm", "-q", "all"], emit)));
    fill(&mut rig, vec![fix]);
    rig.press("Apply…");
    rig.asks("Apply these changes?");
    let text = rig.output();
    assert!(text.starts_with("== Listing: Step list\n$ rpm -q all\none-1\ntwo-2\n\nWHAT WILL HAPPEN"), "{text}");
    // while it is asked, nothing comes in between
    rig.app().bridge.typed(vec![("$ later".into(), Kind::Typed)]);
    assert!(!rig.output().contains("$ later"));
    rig.answer("n");
    assert!(rig.output().ends_with("$ later"), "{}", rig.output());
}

#[test]
fn copying_from_the_live_output() {
    let mut rig = rig();
    let copied = |rig: &Rig| {
        rig.window.output().platform_output.commands.iter().find_map(|c| match c {
            egui::OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
    };
    let press = |rig: &mut Rig, name: &str| {
        rig.window.get_by_label(name).click();
        rig.window.run_steps(1);
        copied(rig)
    };
    rig.app().bridge.show_output(4);
    rig.frames(2);
    assert!(!rig.buttons().iter().any(|b| b.starts_with("Copy"))); // there is nothing yet
    rig.app().bridge.append("one two\nthree");
    rig.frames(2);
    assert_eq!(press(&mut rig, "Copy everything: Live output").as_deref(), Some("one two\nthree"));
    rig.frames(1);
    assert!(rig.sees("Copied: Live output"));
    // two clicks choose a word, and then only that is copied. Also while a question has the keyboard
    ask(&mut rig);
    let place = rig.window.get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, "Live output").rect();
    let at = place.min + egui::vec2(3.0, 3.0);
    rig.window.event(egui::Event::PointerMoved(at));
    for _ in 0..2 {
        rig.frames(1);
        for pressed in [true, false] {
            rig.window.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
        }
    }
    rig.frames(1);
    rig.window.event(egui::Event::Copy);
    rig.window.run_steps(1);
    assert_eq!(copied(&rig).as_deref(), Some("one"), "{:?}", rig.app().bridge.out.selected());
    // the question can be copied too, and only one of the two is chosen
    let at = rig.window.get_by_label("Go on? [y/N]").rect().left_center() + egui::vec2(1.0, 0.0);
    rig.window.event(egui::Event::PointerMoved(at));
    rig.frames(1);
    rig.window.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    rig.window.event(egui::Event::PointerMoved(at + egui::vec2(500.0, 0.0)));
    rig.frames(2);
    rig.window.event(egui::Event::Copy);
    rig.window.run_steps(1);
    assert_eq!((copied(&rig).as_deref(), rig.app().bridge.out.selected()), (Some("Go on? [y/N]"), None));
    let pos = at + egui::vec2(500.0, 0.0);
    rig.window.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    rig.frames(1);
    rig.answer("y");
    assert!(rig.output().ends_with("heard true"), "{}", rig.output()); // the answer line kept the keyboard
}

#[test]
fn what_is_lost_for_good_is_asked_twice() {
    let mut rig = rig();
    let mut fix = own("lost", ended::DONE, "gone");
    (fix.deletes, fix.has_preview, fix.group, fix.note) = (true, true, "permanent".into(), "Your letters".into());
    fix.preview = Some(job(|_, emit| {
        emit.line("/home/alex/letters");
        0
    }));
    fill(&mut rig, vec![fix]);
    rig.app().pages.checkup.panel.list.rows[0].on = true;
    rig.app().bridge.later(|app| tux_crew::run::apply(app, |app| &mut app.pages.checkup.panel));
    rig.asks("Delete all of this?");
    assert!(rig.output().contains("  Step lost:\n    You lose: Your letters\n    /home/alex/letters"), "{}", rig.output());
    rig.answer("y");
    rig.asks("Delete it for good?");
    assert!(rig.output().contains("This can't be brought back:\n  Step lost"));
    rig.answer("n");
    assert!(!rig.output().contains("gone") && history::runs(&rig.pc).is_empty());
}

#[test]
fn an_admin_step_shows_its_list_and_its_download() {
    let mut rig = rig();
    let mut remove = Fix::admin("unneeded", "Remove packages", "");
    remove.has_preview = true;
    rig.helper.say("preview-unneeded", 0, &["old-lib", "older-lib"]);
    rig.helper.say("unneeded", 0, &["Removed 2 packages"]);
    fill(&mut rig, vec![remove]);
    rig.press("Apply…");
    rig.asks("Apply these changes?");
    assert!(rig.output().contains("  Remove packages (2):\n    old-lib\n    older-lib"), "{}", rig.output());
    rig.answer("y");
    rig.idle();
    assert!(rig.output().contains("Removed 2 packages"));
    assert_eq!(rig.helper.asked(), ["who", "preview-unneeded", "unneeded"]);
}

#[test]
fn an_empty_list_needs_no_question() {
    let mut rig = rig();
    let mut remove = Fix::admin("unneeded", "Remove packages", "");
    remove.has_preview = true;
    fill(&mut rig, vec![remove]);
    rig.press("Apply…");
    rig.idle();
    let panel = &rig.app().pages.checkup.panel;
    assert_eq!((panel.outcome.as_str(), panel.list.rows[0].state.as_str()), ("Nothing to do.", "Nothing to remove"));
}

/// Its commands are read before the question, and it can be stopped at once.
#[test]
fn the_step_of_topgrade() {
    let mut rig = rig();
    let stopper = Stopper::default();
    let (stop, turns) = (stopper.clone(), Arc::new(AtomicUsize::new(0)));
    let turn = turns.clone();
    let work = job(move |_, emit| {
        let real = Pc::real();
        let time = if turn.fetch_add(1, Ordering::SeqCst) == 0 { "30" } else { "0" };
        real.stream_with(&["sleep", time], emit, None, &stopper);
        if stopper.stopped() { ended::STOPPED } else { ended::DONE }
    });
    let list = Arc::new(Mutex::new(vec!["pipx: pipx upgrade-all", "TeX: sudo tlmgr update --all"]));
    let shown = list.clone();
    let preview = job(move |_, emit| {
        shown.lock().unwrap().iter().for_each(|row| emit.line(row));
        ended::DONE
    });
    let fix = Fix::own(topgrade::ID, "Update the rest", "", work);
    let fix = Fix { preview: Some(preview), has_preview: true, confirm: "Take care.".into(), stop: Some(stop), ..fix };
    fill(&mut rig, vec![fix.clone(), own("next", 0, "never")]);
    rig.press("Apply…");
    rig.asks("Apply these changes?");
    let text = rig.output();
    assert!(
        text.contains("Take care.") && text.contains("Topgrade runs these commands, with your own rights") && !text.contains("removed"),
        "{text}"
    );
    assert!(text.contains("  Update the rest (2):\n    pipx: pipx upgrade-all\n    TeX: sudo tlmgr update --all"), "{text}");
    assert!(rig.warned("Commands with \"sudo\" need admin rights."), "{text}");
    rig.answer("y");
    rig.until("the step runs", |_| turns.load(Ordering::SeqCst) == 1);
    rig.press("Stop Topgrade");
    rig.idle();
    let text = rig.output();
    assert!(text.contains("== Update the rest: Stopped by you") && text.contains("== Step next: skipped, you pressed Stop"), "{text}");
    // the next time it runs again, to its end
    list.lock().unwrap().pop();
    rig.app().pages.checkup.panel.list.rows[0].on = true;
    rig.press("Apply…");
    rig.asks("Apply these changes?");
    rig.answer("y");
    rig.idle();
    assert!(rig.app().pages.checkup.panel.list.rows[0].done && turns.load(Ordering::SeqCst) == 2);
    assert!(!rig.output().rsplit("WHAT WILL HAPPEN").next().unwrap().contains("Commands with"));
    list.lock().unwrap().clear();
    fill(&mut rig, vec![fix]);
    rig.press("Apply…");
    rig.idle();
    assert_eq!(rig.app().pages.checkup.panel.list.rows[0].state, "Nothing to update");
}

#[test]
fn without_the_password_nothing_happens() {
    let mut rig = rig();
    *rig.helper.refuses.lock().unwrap() = Some("Wrong password.".into());
    fill(&mut rig, vec![Fix::admin("trim", "Trim", "")]);
    rig.press("Apply…");
    rig.idle();
    assert_eq!(rig.app().pages.checkup.panel.outcome, "Wrong password.");
    assert!(rig.helper.asked().is_empty());
}

#[test]
fn another_package_manager_is_named_and_waited_for() {
    let mut rig = rig();
    rig.helper.say("who", 0, &["packagekitd|65|theirs|install"]);
    fill(&mut rig, vec![Fix::admin("upgrade", "Install updates", "")]);
    rig.press("Apply…");
    rig.asks("Wait until it has finished?");
    let text = rig.output();
    assert!(text.contains("Already at work: the software center (PackageKit), for 1 min 5 s. Only one can work at a time."), "{text}");
    rig.answer("y");
    rig.frames(5);
    assert!(rig.sees("Stop waiting"));
    rig.helper.say("who", 0, &[]);
    rig.asks("Apply these changes?");
    rig.answer("n");
}

#[test]
fn stopping_skips_what_comes_after() {
    let mut rig = rig();
    rig.helper.hold("trim");
    fill(&mut rig, vec![Fix::admin("trim", "Trim", ""), own("next", 0, "never")]);
    rig.press("Apply…");
    rig.asks("Apply these changes?");
    rig.answer("y");
    let helper = rig.helper.clone();
    rig.until("the step runs", |_| helper.asked().contains(&"trim".to_string()));
    rig.press("Stop after this step");
    assert!(!rig.can_use("Stopping…"));
    rig.helper.go_on();
    rig.idle();
    assert!(rig.output().contains("== Step next: skipped, you pressed Stop") && !rig.output().contains("never\n"), "{}", rig.output());
    let run = &history::runs(&rig.pc)[0];
    assert!(run.headline.starts_with("1 done, 1 skipped") && run.attention == [run.headline.clone()], "{run:?}"); // so it isn't called done
}

#[test]
fn a_step_that_breaks_costs_the_others_nothing() {
    let mut rig = rig();
    let broken = Fix::own("broken", "Broken", "", job(|_, _| panic!("a hole in the floor")));
    fill(&mut rig, vec![broken, own("next", 0, "still here")]);
    rig.press("Apply…");
    rig.asks("Apply these changes?");
    rig.answer("y");
    rig.idle();
    let text = rig.output();
    assert!(text.contains("a hole in the floor\n== Broken: FAILED") && text.contains("still here"), "{text}");
}

#[test]
fn closing_during_a_step_is_asked_about() {
    let mut rig = rig();
    rig.helper.hold("trim");
    fill(&mut rig, vec![Fix::admin("trim", "Trim", ""), own("next", 0, "never")]);
    rig.press("Apply…");
    rig.asks("Apply these changes?");
    rig.answer("y");
    let helper = rig.helper.clone();
    rig.until("the step runs", |_| helper.asked().contains(&"trim".to_string()));
    rig.frames(3);
    assert!(!rig.app().may_close());
    rig.asks("Close anyway?");
    assert!(rig.output().replace('\n', " ").contains("the current step finishes in the background and the rest are skipped"), "{}", rig.output());
    rig.answer("n");
    assert!(!rig.app().left && rig.app().bridge.job.is_some());
    rig.app().may_close();
    rig.asks("Close anyway?");
    rig.answer("y");
    assert!(rig.app().left && rig.app().may_close());
    let runs = history::runs(&rig.pc);
    assert_eq!(runs.len(), 1);
    assert_eq!((&runs[0].headline[..], &runs[0].attention[..]), ("The window was closed during this run.", &[runs[0].headline.clone()][..]));
    assert!(runs[0].text.contains("CLOSED   Trim: it finishes in the background."), "{}", runs[0].text);
    rig.helper.go_on();
}

#[test]
fn closing_while_a_question_waits_means_no() {
    let mut rig = rig();
    ask(&mut rig);
    assert!(!rig.app().may_close());
    rig.frames(3);
    assert!(rig.output().ends_with("heard false"));
    assert!(rig.app().may_close());
}

/// Somebody reads one question, and something in the background has another one.
#[test]
fn a_question_from_the_background_waits_for_its_turn() {
    let mut rig = rig();
    ask(&mut rig);
    rig.app().bridge.ask(Ask::new("The other one?"), |app, yes| app.bridge.append(format!("the other heard {yes}")));
    rig.frames(10);
    assert_ne!(rig.app().bridge.prompt.question(), Some("The other one?"));
    rig.answer("y");
    assert!(rig.output().contains("heard true"));
    rig.asks("The other one?");
    assert!(!rig.app().bridge.free());
    rig.answer("n");
    assert!(rig.output().contains("the other heard false") && rig.app().bridge.free());
}

/// One with a time limit can't wait. A y that was meant for the first one must not reach it.
#[test]
fn a_question_that_cant_wait_takes_no_answer_for_a_while() {
    let mut rig = rig();
    ask(&mut rig);
    rig.app().bridge.ask(Ask::new("Right now?").at_once(), |app, yes| app.bridge.append(format!("the other heard {yes}")));
    rig.asks("Right now?");
    assert!(rig.sees("the one before it was answered with no"));
    rig.answer("y");
    assert_eq!(rig.app().bridge.prompt.question(), Some("Right now?"));
    rig.frames(25);
    rig.answer("y");
    assert!(rig.output().contains("heard false") && rig.output().contains("the other heard true"), "{}", rig.output());
}

/// The list of the packages is long, and the size stands behind it.
#[test]
fn a_long_list_before_the_size_of_the_download() {
    let mut rig = rig();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let work = job(move |_, emit| {
        let _ = wait.lock().unwrap().recv();
        (0..5000).for_each(|n| emit.line(&format!(" demo-{n} x86_64 1.0-1 updates 1.0 MiB")));
        emit.line("Total size of inbound packages is 1 GiB. Need to download 1 GiB.");
        let _ = wait.lock().unwrap().recv();
        0
    });
    fill(&mut rig, vec![Fix::own("upgrade", "Install updates", "", work)]);
    rig.press("Apply…");
    rig.asks("Apply these changes?");
    rig.answer("y");
    rig.until("the step runs", |app| app.bridge.job.as_ref().is_some_and(|job| job.changing));
    rig.app().bridge.set_phase("download");
    go.send(()).unwrap();
    rig.until("the size is known", |app| app.bridge.job.as_ref().is_some_and(|job| job.download.as_ref().is_some_and(|d| d.total == 1 << 30)));
    go.send(()).unwrap();
    rig.idle();
}

#[test]
fn stop_a_moment_before_the_download() {
    let mut rig = rig();
    rig.helper.hold("upgrade");
    fill(&mut rig, vec![Fix::admin("upgrade", "Install updates", "")]);
    rig.press("Apply…");
    rig.asks("Apply these changes?");
    rig.answer("y");
    let helper = rig.helper.clone();
    rig.until("the step runs", |_| helper.asked().contains(&"upgrade".to_string()));
    rig.frames(3);
    rig.app().bridge.request_stop();
    assert!(!rig.helper.cancelled.load(std::sync::atomic::Ordering::SeqCst));
    rig.app().bridge.set_phase("download");
    assert!(rig.helper.cancelled.load(std::sync::atomic::Ordering::SeqCst));
    rig.helper.go_on();
    rig.idle();
}

/// Until the step has ended, a scheduled run and a new window have to wait.
#[test]
fn the_turn_is_kept_until_the_step_has_ended() {
    let mut rig = rig();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let wait = std::sync::Mutex::new(wait);
    let slow = Fix::own(
        "slow",
        "Slow",
        "",
        job(move |_, _| {
            let _ = wait.lock().unwrap().recv();
            0
        }),
    );
    fill(&mut rig, vec![slow]);
    rig.press("Apply…");
    rig.asks("Apply these changes?");
    rig.answer("y");
    rig.until("the step runs", |app| app.bridge.job.as_ref().is_some_and(|job| job.changing));
    let free = |rig: &common::Rig| crew::instance::hold(&rig.pc, crew::schedrun::WORK_LOCK).is_some();
    assert!(!free(&rig));
    rig.app().leave();
    assert!(!free(&rig) && rig.app().bridge.is_unfinished());
    go.send(()).unwrap();
    rig.until("the step has ended", |app| !app.bridge.is_unfinished());
    assert!(free(&rig));
}

/// Such as a file on a slow stick.
#[test]
fn what_is_saved_is_finished_before_the_app_ends() {
    let mut rig = rig();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    rig.app().bridge.saves(move |_| wait.recv().is_ok(), |app, done| app.bridge.tell(format!("Saved: {done:?}")));
    assert!(rig.app().bridge.is_unfinished());
    go.send(()).unwrap();
    rig.until("it is saved", |app| !app.bridge.is_unfinished());
    rig.frames(2);
    assert!(rig.output().contains("Saved: Ok(true)"), "{}", rig.output());
}

/// Runs until it is stopped, like a scan or something that waits for others.
fn endless(closing: Closing) -> Fix {
    let stopper = Stopper::default();
    let stop = Some(stopper.clone());
    let work = job(move |_, _| {
        while !stopper.stopped() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        ended::STOPPED
    });
    Fix { free: true, looks: true, record: String::new(), stop, closing, ..Fix::own("endless", "Wait for others", "", work) }
}

#[test]
fn what_only_waits_ends_with_the_window() {
    let mut rig = rig();
    run::run_one_fix(&mut rig.app().bridge, &endless(Closing::Stops), |_| {});
    rig.until("the step runs", |app| app.bridge.job.as_ref().is_some_and(|job| job.changing));
    // nobody has to wait for it, and its silence means nothing
    assert!(crew::instance::hold(&rig.pc, crew::schedrun::WORK_LOCK).is_some());
    assert!(rig.app().bridge.job.as_ref().unwrap().watch.is_none());
    assert!(!rig.app().may_close());
    rig.asks("Close anyway?");
    assert!(rig.output().contains("A step is still running. If you close now, it is stopped.\n"), "{}", rig.output());
    rig.answer("y");
    rig.until("the step has ended", |app| !app.bridge.is_unfinished());
}

#[test]
fn what_the_window_takes_along_is_written_down() {
    let mut rig = rig();
    rig.helper.hold("rescue sdb");
    let fix = Fix { closing: Closing::Pauses, free: true, record: "tool".into(), ..Fix::admin("rescue sdb", "Copy the drive", "") };
    run::run_one_fix(&mut rig.app().bridge, &fix, |_| {});
    let helper = rig.helper.clone();
    rig.until("the step runs", |_| helper.asked().contains(&"rescue sdb".to_string()));
    rig.frames(3);
    assert!(!rig.app().may_close());
    rig.asks("Close anyway?");
    let words = "If you close now, it is stopped. Start it again later, and it goes on from there.";
    assert!(rig.output().contains(words), "{}", rig.output());
    rig.answer("y");
    let run = history::runs(&rig.pc).remove(0);
    assert_eq!((&run.headline[..], run.attention.len()), ("Copy the drive: the window was closed, and it was stopped.", 1));
    rig.helper.go_on();
}

/// The helper forgets a "cancel" that comes before the step has begun there.
#[test]
fn a_stop_is_said_again() {
    let mut rig = rig();
    rig.helper.hold("scrub");
    run::run_one_fix(&mut rig.app().bridge, &Fix { free: true, stop: Some(Stopper::default()), ..Fix::admin("scrub", "Check", "") }, |_| {});
    let helper = rig.helper.clone();
    rig.until("the step runs", |_| helper.asked().contains(&"scrub".to_string()));
    rig.frames(3);
    rig.app().bridge.request_stop();
    // as if it had come too early
    helper.cancelled.store(false, Ordering::SeqCst);
    rig.until("it is told again", |_| helper.cancelled.load(Ordering::SeqCst));
    rig.idle();
}

/// Others can send as much as they like to a port that waits for them.
#[test]
fn fast_output_does_not_pile_up() {
    let mut rig = rig();
    let (said, hear) = std::sync::mpsc::channel::<()>();
    let said = Mutex::new(said);
    let work = job(move |_, emit| {
        (0..60_000).for_each(|_| emit.line("y"));
        let _ = said.lock().unwrap().send(());
        ended::DONE
    });
    run::run_one_fix(&mut rig.app().bridge, &Fix { free: true, record: String::new(), ..Fix::own("much", "Much", "", work) }, |_| {});
    hear.recv().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    rig.frames(5);
    assert!(rig.app().bridge.job.is_none(), "the window is still busy with old lines");
}
