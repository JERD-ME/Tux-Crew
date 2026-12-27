// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Steps of the pages for the system's own tools. What these pages do with their lists is in the tests of each page.

mod common;

use common::{Rig, rig};
use crew::history;
use crew::step::Fix;
use tux_crew::output::Part;
use tux_crew::run;
use tux_crew::tools::by_commands;

fn start(rig: &mut Rig, fix: &Fix) {
    run::run_one_fix(&mut rig.app().bridge, fix, |app| app.bridge.append("and read again"));
    rig.frames(2);
}

fn shell(words: &str) -> Vec<String> {
    ["sh", "-c", words].map(String::from).to_vec()
}

fn logs(rig: &Rig) -> usize {
    let runs = history::runs(&rig.pc);
    runs.iter().filter(|r| std::path::Path::new(&r.log).exists()).count()
}

#[test]
fn asked_with_the_warning_and_kept_in_the_history() {
    let mut rig = common::rig_with(|pc| pc.answers(|cmd| (cmd[0] == "sh").then(|| (0, "it is off now".into()))), 1120.0, 800.0);
    let mut fix = by_commands("off thing", "Turn off Alpha", Part::Warn("It is important.".into()), vec![shell("off")]);
    fix.record = "tool".into();
    start(&mut rig, &fix);
    rig.asks("Turn off Alpha?");
    assert!(rig.warned("It is important."), "{}", rig.output());
    rig.answer("n");
    rig.idle();
    assert!(!rig.output().contains("it is off now") && history::runs(&rig.pc).is_empty());
    start(&mut rig, &fix);
    rig.asks("Turn off Alpha?");
    rig.answer("y");
    rig.idle();
    assert!(rig.output().contains("it is off now") && rig.output().contains("and read again"), "{}", rig.output());
    let runs = history::runs(&rig.pc);
    assert_eq!((runs.len(), runs[0].headline.as_str(), logs(&rig)), (1, "Turn off Alpha: done.", 1));
}

#[test]
fn what_is_harmless_is_not_asked_and_leaves_nothing_behind() {
    let mut rig = common::rig_with(|pc| pc.answers(|cmd| (cmd[0] == "sh").then(|| (0, "it is on now".into()))), 1120.0, 800.0);
    let fix = Fix { free: true, ..by_commands("on thing", "Turn on Gamma", "", vec![shell("on")]) };
    start(&mut rig, &fix);
    rig.until("it has ended", |app| app.bridge.out.text().contains("and read again"));
    assert!(rig.output().contains("it is on now") && !rig.output().contains("[y/N]"), "{}", rig.output());
    assert!(history::runs(&rig.pc).is_empty());
}

#[test]
fn it_can_be_stopped() {
    let mut rig = rig();
    let never = rig.pc.path("/never");
    let words = [shell("echo begun; sleep 60"), vec!["touch".into(), never.to_string_lossy().into_owned()]];
    // the made-up PC has no shell, so this one step runs on the real one
    let real = crew::pc::Pc::real();
    let one = by_commands("slow", "Something slow", "", words.to_vec());
    let job = one.job.clone().unwrap();
    let fix = Fix { free: true, job: Some(std::sync::Arc::new(move |_, emit| job(&real, emit))), ..one };
    start(&mut rig, &fix);
    rig.until("it runs", |app| app.bridge.out.text().contains("begun"));
    rig.press("Stop after this step");
    rig.idle();
    assert!(rig.output().contains("Stopped.") && !never.exists(), "{}", rig.output());
}
