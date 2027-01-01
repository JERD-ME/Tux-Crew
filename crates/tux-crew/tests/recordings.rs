// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view Performance of the page Gaming, with made-up recordings of MangoHud.

mod common;

use common::{Rig, alive, rig, rig_with};
use crew::recordings::samples;
use crew::steam::samples::furnish;

fn page(with: bool, wide: f32, high: f32) -> Rig {
    let mut rig = rig_with(
        move |pc| {
            alive(&pc);
            furnish(&pc);
            if with {
                samples::furnish(&pc);
                pc.put("/usr/bin/mangohud", "");
            }
            pc
        },
        wide,
        high,
    );
    rig.app().go_to("PERFORMANCE");
    rig.until("it has looked", |app| app.bridge.free());
    rig.frames(3);
    rig
}

#[test]
fn it_is_there_when_somebody_plays() {
    assert!(!rig().app().all_parts().contains(&"PERFORMANCE"));
    let mut rig = page(false, 1120.0, 800.0);
    rig.until_sees("MangoHud can write down how long each frame of a game takes");
    assert!(rig.sees("MangoHud isn't installed. It comes with"), "{:?}", rig.lines());
    assert!(rig.sees("Not set up yet."));
}

#[test]
fn it_is_set_up_after_a_yes() {
    let mut rig = page(true, 1120.0, 900.0);
    rig.until_sees("2 recordings");
    rig.press("Set up recordings…");
    rig.frames(3);
    rig.write("Seconds that a recording takes (empty: until you press the keys again)", "2");
    rig.press("Go on…");
    rig.until_sees("That is too short to say anything");
    rig.write("Seconds that a recording takes (empty: until you press the keys again)", "90");
    rig.press("Go on…");
    rig.asks("Set up recordings for Programs of the system?");
    assert!(rig.output().contains("log_duration=90"), "{}", rig.output());
    rig.answer("y");
    rig.idle();
    rig.until_sees("It starts with the left Shift key and F2. It ends after 90 seconds.");
    let text = std::fs::read_to_string(rig.pc.home.join(".config/MangoHud/MangoHud.conf")).unwrap();
    assert!(text.contains("log_duration=90\n") && !text.contains("autostart_log"), "{text}");
}

#[test]
fn two_are_compared() {
    let mut rig = page(true, 1120.0, 1000.0);
    rig.until_sees("2 recordings");
    let names: Vec<String> = rig.app().pages.recordings.names();
    rig.press(&names[1]);
    rig.until_sees("Frames per second, on average");
    rig.press("Write a note…");
    rig.write("Such as the version of Proton, or what you changed", "Proton 9");
    rig.press("Save");
    rig.until_sees(", Proton 9");
    rig.press(&names[0]);
    rig.until_sees("The second one has 22 % more frames per second. But its slowest frames are slower");
    for words in ["+22 %", "-38 %", "Example GPU 9, NVIDIA 610.43, 7.1.4", "These two are compared above."] {
        assert!(rig.sees(words), "{words}: {:?}", rig.lines());
    }
    rig.picture("performance");
    rig.press("Delete ticked…");
    rig.asks("Delete 2 recordings?");
    assert!(rig.output().contains("redhills_2026-12-30_20-15-00.csv"), "{}", rig.output());
    rig.answer("y");
    rig.idle();
    rig.until_sees("MangoHud can write down");
}

#[test]
fn in_a_narrow_window() {
    let mut rig = page(true, 520.0, 1200.0);
    rig.until_sees("2 recordings");
    for name in rig.app().pages.recordings.names() {
        rig.press(&name);
    }
    rig.until_sees("Hitches in each minute");
    rig.picture("performance-narrow");
}

/// Gaming is the only page that can lose all its parts.
#[test]
fn a_page_whose_last_program_goes() {
    for in_view in [false, true] {
        let mut rig = rig_with(
            |pc| {
                let program = pc.put("/opt/hud/mangohud", "#!/bin/sh\n");
                std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
                pc.looking_in(&[program.parent().unwrap().to_path_buf()])
            },
            1120.0,
            800.0,
        );
        assert!(rig.app().menu.has("GAMING") && rig.app().pages.parts("GAMING") == ["PERFORMANCE"]);
        if in_view {
            rig.app().go_to("GAMING");
            rig.frames(3);
        }
        std::fs::remove_file(rig.pc.path("/opt/hud/mangohud")).unwrap();
        let app = rig.app();
        app.pages.changed_by(&app.bridge, ["uninstall"]);
        rig.frames(3);
        assert_eq!(rig.app().menu.has("GAMING"), in_view);
        // an old link still leads somewhere
        rig.app().go_to("GAMING");
        rig.frames(3);
        rig.app().go_to("SETTINGS");
        // and when it is there again, the menu has it
        let program = rig.pc.put("/opt/hud/mangohud", "#!/bin/sh\n");
        std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let app = rig.app();
        app.pages.changed_by(&app.bridge, ["install"]);
        rig.frames(3);
        assert!(rig.app().menu.has("GAMING"));
    }
}
