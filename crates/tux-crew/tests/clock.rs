// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Date & Time, on a made-up PC.

mod common;

use common::{Rig, rig_with};

fn page(ntp: &'static str) -> Rig {
    page_in("America/Chicago", ntp)
}

fn page_in(zone: &'static str, ntp: &'static str) -> Rig {
    let mut rig = rig_with(
        move |pc| {
            pc.put("/run/systemd/system/x", "");
            pc.answers(move |cmd| {
                Some(match cmd {
                    ["timedatectl", "show"] => (0, format!("Timezone={zone}\nLocalRTC=no\nCanNTP=yes\nNTP={ntp}\nNTPSynchronized=no\n")),
                    ["timedatectl", "list-timezones"] => (0, "America/Chicago\nAmerica/New_York\nEurope/Berlin\nEurope/London\nUTC\n".into()),
                    ["timedatectl", ..] => (0, String::new()),
                    _ => return None,
                })
            })
        },
        1120.0,
        1000.0,
    );
    rig.app().go_to("DATE & TIME");
    rig.read("the page has looked", |lines| lines.len() > 3);
    rig.picture("clock1");
    rig
}

fn asked(rig: &mut Rig, action: &str) {
    rig.answer("y");
    let helper = rig.helper.clone();
    rig.until(action, |_| helper.asked().contains(&action.to_string()));
    rig.idle();
}

#[test]
fn another_time_zone() {
    let mut rig = page("yes");
    assert!(rig.lines().contains(&"Set over the network, On, but no time server has answered yet".to_string()), "{:#?}", rig.lines());
    rig.choose("Date and time, ");
    assert!(!rig.can_use("Set the clock…")); // the network would set it back
    rig.choose("Time zone, America/Chicago");
    rig.press("Change the time zone…");
    rig.press("Use it");
    assert!(rig.sees("This time zone is in use already."));
    rig.take("Region", "Europe");
    rig.take("Place", "London");
    rig.press("Use it");
    rig.asks("Change the time zone to Europe/London?");
    asked(&mut rig, "time zone Europe/London");
}

/// None of these is in the list.
#[test]
fn a_time_zone_without_a_region_or_with_an_old_name() {
    for zone in ["CET", "Europe/Old_Town"] {
        let mut rig = page_in(zone, "yes");
        rig.choose(&format!("Time zone, {zone}"));
        rig.press("Change the time zone…");
        rig.press("Use it");
        assert!(rig.sees("This time zone is in use already."), "{zone}");
    }
}

/// It looks every ten seconds. Told each time, that would push everything else out of the live output.
#[test]
fn only_the_first_look_is_told() {
    let mut rig = page("yes");
    let told = |rig: &Rig| rig.output().matches("timedatectl list-timezones").count();
    assert_eq!(told(&rig), 1, "{}", rig.output());
    for _ in 0..3 {
        let app = rig.app();
        app.pages.clock.tick(&mut app.bridge);
        rig.read("it has looked again", |lines| lines.len() > 3);
    }
    assert_eq!(told(&rig), 1, "{}", rig.output());
    rig.press("Rescan");
    rig.read("it has looked again", |lines| lines.len() > 3);
    assert_eq!(told(&rig), 2, "{}", rig.output());
}

#[test]
fn by_hand() {
    let mut rig = page("no");
    rig.choose("Date and time, ");
    rig.press("Set the clock…");
    rig.write("Time", "8pm");
    rig.press("Set it");
    assert!(rig.sees("Write them like 2026-12-31 and 18:30."));
    rig.write("Date", "2026-12-31");
    rig.write("Time", "20:15");
    rig.press("Set it");
    rig.asks("Set the clock to 2026-12-31, 20:15?");
    asked(&mut rig, "time set 2026-12-31 20:15");
    rig.choose("Set over the network, Off");
    rig.press("Set it over the network…");
    rig.asks("Set the clock over the network?");
    asked(&mut rig, "time ntp on");
}
