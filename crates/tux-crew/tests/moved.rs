// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The first start on a PC with files under the other name.

mod common;

use common::{Rig, rig_with};
use crew::moving::{self, Brought};

/// admin_part: the schedule has steps that run as root.
fn with_other_files(admin_part: bool) -> Rig {
    let mut rig = rig_with(
        |pc| {
            pc.put(".config/linux-janitor/x", "");
            if admin_part {
                pc.put(&format!("/var/lib/linux-janitor/{}/plan", pc.uid), "time 12:00\nweekday 1\nmonthday 1\nstep upgrade weekly\n");
            }
            pc
        },
        1000.0,
        760.0,
    );
    rig.app().bridge.settings.turn("startup-screen", false);
    rig.app().brought = Some(Brought { names: vec!["settings".into(), "the history".into()], failed: vec!["profiles".into()] });
    rig.app().begin();
    rig.frames(3);
    rig
}

#[test]
fn it_says_what_came_along() {
    let mut rig = with_other_files(false);
    let said = rig.output();
    assert!(said.contains("Your settings were taken over") && said.contains("settings, the history"), "{said}");
    assert!(rig.warned("profiles") && !rig.app().bridge.prompt.is_open());
}

#[test]
fn the_admin_part_of_the_schedule_waits_for_a_yes() {
    let mut rig = with_other_files(true);
    rig.asks("Take over the admin steps of your schedule?");
    rig.answer("n");
    rig.idle();
    assert_eq!(rig.helper.asked(), [""; 0]);
    rig.app().go_to("SCHEDULE");
    rig.until("the page to say it", |app| moving::waits(&app.bridge.pc));
    rig.frames(20);
    rig.app().begin(); // the next start doesn't ask again
    rig.frames(3);
    assert!(!rig.app().bridge.prompt.is_open());
}

#[test]
fn a_yes_hands_it_to_the_helper() {
    let mut rig = with_other_files(true);
    rig.helper.say("move-in", 0, &["The schedule was carried over."]);
    rig.asks("Take over the admin steps of your schedule?");
    rig.answer("y");
    rig.idle();
    assert_eq!(rig.helper.asked(), ["move-in"]);
    assert!(rig.output().contains("was carried over"));
}

#[test]
fn trouble_is_shown() {
    let mut rig = with_other_files(true);
    rig.helper.say("move-in", 1, &["It goes on as it was."]);
    rig.asks("Take over the admin steps of your schedule?");
    rig.answer("y");
    rig.idle();
    assert!(rig.warned("It goes on as it was."));
}
