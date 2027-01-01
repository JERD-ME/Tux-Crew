// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Health over time in System info, with made-up values of three months.

mod common;

use common::{Rig, rig_with};
use crew::alerts;
use crew::health::{day_with, file, number_of};
use crew::pc::Pc;

const NOW: f64 = 1_798_200_000.0;

fn written(pc: &Pc) {
    let today = number_of(&crew::health::day_of(NOW)).unwrap();
    let days = |step: usize, value: &dyn Fn(f64) -> f64| {
        let rows = (1..=90i64).rev().step_by(step).map(|ago| format!("\"{}\": {}", day_with(today - ago), value(90.0 - ago as f64)));
        rows.collect::<Vec<_>>().join(", ")
    };
    let line = |what: &str, name: &str, full: &str, days: String| {
        format!(r#"{{"what": "{what}", "id": "{name}", "name": "{name}", "full": {full}, "days": {{{days}}}}}"#)
    };
    let lines = [
        line("space", "/", "4000000000000", days(1, &|n| 2.1e12 + n * 9e9 + (n / 5.0).sin() * 2e10)),
        line("wear", "Fast 4TB", "null", days(3, &|n| (2.0 + n / 45.0).floor())),
        line("cpu", "Processor", "null", days(4, &|n| 62.0 + (n * 1.7).sin() * 9.0)),
        line("gpu", "RTX 4070", "null", days(4, &|n| 58.0 + (n * 0.9).cos() * 7.0)),
        line("start", "", "null", days(2, &|n| 24.0 + (n * 2.3).sin() * 5.0)),
    ];
    crew::files::keep_whole(&file(pc), format!(r#"{{"lines": [{}]}}"#, lines.join(", "))).unwrap();
}

fn rig(wide: f32) -> Rig {
    let prepare = |pc: Pc| {
        let pc = pc.at(NOW);
        written(&pc);
        pc
    };
    let mut rig = rig_with(prepare, wide, 900.0);
    rig.app().go_to("SYSTEM INFO");
    rig.frames(3);
    rig.choose("Health over time");
    rig.until("the graphs", |app| app.menu.page() == "SYSTEM INFO");
    rig
}

fn seen(rig: &mut Rig, text: &str) {
    for _ in 0..2000 {
        if rig.sees(text) {
            rig.frames(2);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        rig.frames(1);
    }
    panic!("never saw {text} and {}", rig.output());
}

#[test]
fn a_graph_for_each() {
    let mut rig = rig(1200.0);
    seen(&mut rig, "Space in use on /");
    for name in ["Wear of Fast 4TB", "Temperature: Processor", "Temperature: RTX 4070", "Time to start up"] {
        assert!(rig.sees(name), "{name}");
    }
    rig.picture("health-month");
    rig.press("How far back: One year");
    rig.frames(2);
    assert!(rig.sees("3%, it was 2% on "));
    rig.picture("health");
    rig.press("Delete these values…");
    rig.asks("Delete the values of health over time?");
    assert!(rig.warned("Only the times to start up come back"), "{}", rig.output());
    rig.answer("n");
    rig.frames(3);
    assert!(file(&rig.pc).exists() && rig.sees("Space in use on /"));
    rig.press("Delete these values…");
    rig.asks("Delete the values of health over time?");
    rig.answer("y");
    seen(&mut rig, "Nothing is written down yet.");
    assert!(!file(&rig.pc).exists());
}

#[test]
fn writing_down_while_the_app_is_closed_is_a_choice() {
    let mut rig = rig(1200.0);
    seen(&mut rig, "Space in use on /");
    // this test isn't an AppImage, and says so instead of offering it
    assert!(!alerts::load(&rig.pc).health && !rig.can_use("Also write them down while the app is closed"));
    assert!(rig.sees("This needs the app to run as the AppImage itself."));
}

/// A PC can run for months without a start.
#[test]
fn no_start_in_this_time() {
    let prepare = |pc: Pc| {
        let pc = pc.at(NOW);
        written(&pc);
        let text = std::fs::read_to_string(file(&pc)).unwrap();
        let at = text.find(r#"{"what": "start""#).unwrap();
        crew::files::keep_whole(
            &file(&pc),
            text[..at].to_string() + r#"{"what": "start", "id": "", "name": "", "full": null, "days": {"2026-10-20": 21}}]}"#,
        )
        .unwrap();
        pc
    };
    let mut rig = rig_with(prepare, 1200.0, 900.0);
    rig.app().go_to("SYSTEM INFO");
    rig.frames(3);
    rig.choose("Health over time");
    seen(&mut rig, "Space in use on /");
    assert!(rig.sees("The PC wasn't started in this time.") && !rig.sees("aren't in the system log"), "{:?}", rig.lines());
    rig.press("How far back: One year");
    rig.frames(2);
    assert!(rig.sees("Time to start up") && !rig.sees("wasn't started in this time"));
}
