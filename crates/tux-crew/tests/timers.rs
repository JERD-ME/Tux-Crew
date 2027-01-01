// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Timers, with a made-up systemd and cron. Starts nothing.

mod common;

use std::sync::{Arc, Mutex};

use common::{Rig, rig_with};
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};

const SYSTEM: &str = "TimersCalendar={ OnCalendar=Mon *-*-* 00:00:00 ; next_elapse=(null) }
NextElapseUSecRealtime=Mon 2026-12-28 00:10:05 UTC
LastTriggerUSec=Mon 2026-12-21 00:10:05 UTC
Id=fstrim.timer
Triggers=fstrim.service
Description=Discard unused blocks
ActiveState=active
FragmentPath=/usr/lib/systemd/system/fstrim.timer

Id=tux-crew-1000.timer
Triggers=tux-crew-1000.service
Description=Tux Crew, scheduled
ActiveState=active
FragmentPath=/etc/systemd/system/tux-crew-1000.timer

Id=systemd-tmpfiles-clean.timer
Triggers=systemd-tmpfiles-clean.service
Description=Tidy the temporary folders
ActiveState=active
FragmentPath=/usr/lib/systemd/system/systemd-tmpfiles-clean.timer
";

fn page() -> (Rig, Arc<Mutex<Vec<String>>>) {
    page_with("30 7 * * * /home/alex/tidy\n", Arc::default())
}

/// fails: systemd turns nothing on.
fn page_with(crontab: &'static str, fails: Arc<Mutex<bool>>) -> (Rig, Arc<Mutex<Vec<String>>>) {
    let asked = Arc::new(Mutex::new(vec![]));
    let log = asked.clone();
    let rig = rig_with(
        |pc| {
            pc.put("/run/systemd/system/x", "");
            pc.put("/proc/77/comm", "crond\n");
            pc.put("/usr/lib/systemd/system/fstrim.timer", "[Install]\n");
            pc.answers(move |cmd| {
                log.lock().unwrap().push(cmd.join(" "));
                Some(match cmd {
                    ["crontab"] | ["systemctl"] => (0, String::new()),
                    ["crontab", "-l"] => (0, crontab.into()),
                    ["systemctl", "--system", "list-unit-files", ..] => (0, "[{\"unit_file\":\"fstrim.timer\",\"state\":\"enabled\"}]".into()),
                    ["systemctl", "--system", "show", ..] => (0, SYSTEM.into()),
                    ["systemctl", "--user", "enable", ..] => (i32::from(*fails.lock().unwrap()), String::new()),
                    ["systemctl", ..] => (0, String::new()),
                    _ => return None,
                })
            })
        },
        1120.0,
        1000.0,
    );
    let mut rig = rig;
    rig.app().go_to("TIMERS");
    rig.read("the page has looked", |lines| lines.len() > 3);
    rig.picture("timers1");
    (rig, asked)
}

#[test]
fn what_runs_by_itself() {
    let (mut rig, _) = page();
    for line in ["/home/alex/tidy, Every day at 07:30", "Discard unused blocks (fstrim), Every Monday at 00:00, 2026-12-28 00:10"] {
        assert!(rig.lines().iter().any(|l| l.starts_with(line)), "{line} in {:#?}", rig.lines());
    }
    rig.choose("Tux Crew, scheduled");
    assert!(rig.sees("This one belongs to the page Schedule.") && !rig.can_use("Turn off…"));
    rig.choose("Discard unused blocks");
    rig.press("Turn off…");
    rig.asks("Turn off Discard unused blocks?");
    assert!(rig.warned("no longer happens by itself"));
    rig.answer("y");
    let helper = rig.helper.clone();
    rig.until("the helper was asked", |_| helper.asked() == ["service disable fstrim.timer"]);
    rig.idle();
    rig.choose("Discard unused blocks");
    rig.press("Run it now…");
    rig.asks("Run Discard unused blocks now?");
    rig.answer("y");
    rig.until("and asked again", |_| helper.asked().last().unwrap() == "service start fstrim.service");
    rig.idle();
    rig.choose("Tidy the temporary folders");
    assert!(!rig.can_use("Run it now…"), "the helper refuses that");
}

#[test]
fn a_new_job() {
    let (mut rig, asked) = page();
    rig.press("New job…");
    rig.press("Make it…");
    assert!(rig.sees("Give it a name of up to 80 letters."));
    rig.write("Name", "Tidy");
    rig.write("Command", "/home/alex/tidy --all");
    rig.write("At", "25:00");
    rig.press("Make it…");
    assert!(rig.sees("Write the time as hours and minutes"));
    rig.write("At", "18:30");
    rig.press("Make it…");
    rig.asks("Make the job Tidy?");
    assert!(rig.output().contains("/home/alex/tidy --all") && rig.output().contains("only runs while you are signed in"));
    rig.answer("y");
    let folder = rig.app().bridge.pc.config_home().join("systemd/user");
    rig.until("it is turned on", |_| asked.lock().unwrap().iter().any(|c| c == "systemctl --user enable --now -- own-tidy.timer"));
    assert!(std::fs::read_to_string(folder.join("own-tidy.timer")).unwrap().contains("OnCalendar=*-*-* 18:30:00"));
    assert!(!rig.output().contains("right away"));
}

/// Filling it all in again would be a nuisance.
#[test]
fn what_was_filled_in_is_still_there_after_a_failure() {
    let fails = Arc::new(Mutex::new(true));
    let (mut rig, _) = page_with("30 7 * * * /home/alex/other\n", fails.clone());
    let make = |rig: &mut Rig| {
        rig.press("Make it…");
        rig.asks("Make the job Tidy?");
        rig.answer("y");
        rig.idle();
        rig.frames(3);
        rig.press("New job…");
        rig.frames(2);
        let field = rig.window.query_all_by_label("Command").next().unwrap();
        field.accesskit_node().value().unwrap_or_default()
    };
    rig.press("New job…");
    rig.write("Name", "Tidy");
    rig.write("Command", "/home/alex/tidy --all");
    rig.write("At", "18:30");
    assert_eq!(make(&mut rig), "/home/alex/tidy --all", "{}", rig.output());
    *fails.lock().unwrap() = false;
    assert_eq!(make(&mut rig), "", "{}", rig.output());
}

/// Logs and the history keep the title.
#[test]
fn a_password_in_a_line_of_cron_is_in_no_title() {
    let (mut rig, _) = page_with("0 8 * * * /home/alex/sync --password hunter2\n", Arc::default());
    rig.choose("/home/alex/sync --password hunter2");
    rig.press("Turn off…");
    rig.asks("Turn off /home/alex/sync?");
    assert!(rig.output().contains("--password hunter2"), "{}", rig.output());
    rig.answer("y");
    rig.idle();
    let runs = crew::history::runs(&rig.pc);
    assert!(!runs.is_empty() && !format!("{runs:?}").contains("hunter2"), "{runs:?}");
    assert!(!std::fs::read_to_string(&runs[0].log).unwrap_or_default().contains("hunter2"));
}

/// systemd starts it at once when the time is over already.
#[test]
fn a_job_for_each_start_says_that_it_runs_now() {
    let (mut rig, _asked) = page();
    rig.press("New job…");
    rig.write("Name", "Tidy");
    rig.write("Command", "/home/alex/tidy");
    rig.take("When", "After each start");
    rig.press("Make it…");
    rig.asks("Make the job Tidy?");
    assert!(rig.output().contains("It also runs once right away if you have been signed in for more than a minute."), "{}", rig.output());
    rig.answer("n");
}

#[test]
fn the_right_mouse_button_offers_what_the_buttons_do() {
    let (mut rig, _) = page();
    let row = rig.lines().into_iter().find(|l| l.starts_with("Discard unused blocks")).unwrap();
    let place = rig.window.get_by_role_and_label(Role::ListBoxOption, &row).rect();
    let at = egui::pos2(place.left() + 60.0, place.center().y);
    rig.click_with(at, egui::PointerButton::Secondary);
    let offers = |rig: &Rig| rig.lines().into_iter().filter(|l| l == "Copy" || l.ends_with('…')).collect::<Vec<_>>();
    assert_eq!(offers(&rig), ["Run it now…", "Turn off…", "Copy"]);
    rig.window.get_by_role_and_label(Role::ListBoxOption, "Copy").click();
    rig.window.step();
    let copied = rig.window.output().platform_output.commands.iter().find_map(|c| match c {
        egui::OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    });
    assert!(copied.as_ref().is_some_and(|text| text.starts_with("Discard unused blocks (fstrim)\tEvery Monday at 00:00\t")), "{copied:?}");
    rig.frames(2);
    assert!(offers(&rig).is_empty(), "the menu has closed");
    rig.click_with(at, egui::PointerButton::Secondary);
    rig.window.get_by_role_and_label(Role::ListBoxOption, "Turn off…").click();
    rig.frames(3);
    rig.asks("Turn off Discard unused blocks?");
    assert!(rig.output().contains("This needs your password."), "{}", rig.output());
    rig.answer("n");
}

#[test]
fn a_search_that_finds_nothing_says_so() {
    let (mut rig, _) = page();
    assert!(!rig.sees("Nothing in the list fits what you typed."));
    rig.write("Find in the list", "zzz");
    rig.frames(2);
    assert!(rig.sees("Nothing in the list fits what you typed.") && rig.lines().is_empty());
}
