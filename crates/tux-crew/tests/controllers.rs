// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view Controllers of the page Gaming, with made-up controllers. A pipe stands in for the one that is tried.

mod common;

use common::{Rig, alive, rig, rig_with};
use crew::controllers::live::made_up::Pretended;
use crew::controllers::made_up::DEVICES;

const DUAL: &str = "/sys/devices/virtual/misc/uhid/0005:054C:0CE6.0004";

fn page(wide: f32, high: f32) -> Rig {
    let mut rig = rig_with(
        |pc| {
            alive(&pc);
            pc.put("/proc/bus/input/devices", DEVICES);
            pc.put(&format!("{DUAL}/hidraw/hidraw7/dev"), "1:7");
            for (file, text) in [("capacity", "10"), ("status", "Discharging")] {
                pc.put(&format!("{DUAL}/power_supply/ps-controller-battery-x/{file}"), text);
            }
            for (file, text) in [("idVendor", "045e"), ("idProduct", "02e6"), ("product", "XBOX ACC")] {
                pc.put(&format!("/sys/bus/usb/devices/1-7/{file}"), text);
            }
            pc.put("/sys/bus/usb/devices/1-7:1.0/bInterfaceClass", "ff");
            pc
        },
        wide,
        high,
    );
    rig.app().go_to("CONTROLLERS");
    rig.until("it has looked", |app| app.bridge.free());
    rig.frames(3);
    rig
}

#[test]
fn it_is_there_with_a_controller() {
    assert!(!rig().app().all_parts().contains(&"CONTROLLERS"));
    let mut rig = page(1120.0, 800.0);
    rig.until_sees("DualSense Wireless Controller");
    for words in ["10 %", "Microsoft Xbox One S pad", "Made by a program", "Can't be used", "Connected, but not working"] {
        assert!(rig.sees(words), "{words}: {:?}", rig.lines());
    }
    rig.choose("XBOX ACC");
    assert!(rig.sees("This is the wireless adapter for Xbox controllers."));
    rig.picture("controllers");
}

#[test]
fn rights_can_be_taken_back_without_a_controller() {
    let mut rig = rig_with(
        |pc| {
            alive(&pc);
            pc.put(
                "/etc/udev/rules.d/70-tux-crew-controllers.rules",
                r#"KERNEL=="hidraw*", SUBSYSTEM=="hidraw", KERNELS=="*:054C:0CE6.*", MODE="0660", TAG+="uaccess"
KERNEL=="uinput", SUBSYSTEM=="misc", MODE="0660", TAG+="uaccess""#,
            );
            pc
        },
        1120.0,
        800.0,
    );
    assert!(rig.app().all_parts().contains(&"CONTROLLERS"));
    rig.app().go_to("CONTROLLERS");
    rig.until_sees("Full access to controllers");
    for (line, words, action) in [
        ("Full access to controllers", "Take full access back…", "allow-controllers raw off"),
        ("Virtual controllers", "Take it back…", "allow-controllers virtual off"),
    ] {
        rig.choose(line);
        rig.helper.say(action, 0, &[]);
        rig.press(words);
        rig.until("it asks", |app| !app.bridge.free());
        rig.answer("y");
        rig.idle();
        assert!(rig.helper.asked().iter().any(|line| line == action), "{:?}", rig.helper.asked());
    }
}

/// Where no game is installed, the page isn't in the menu until something leads to it.
#[test]
fn a_link_leads_there_all_the_same() {
    let mut rig = rig();
    assert!(!rig.app().menu.has("GAMING") && !rig.app().all_parts().contains(&"CONTROLLERS"));
    rig.app().go_to("CONTROLLERS");
    rig.until_sees("No controller is connected.");
    assert!(rig.app().menu.has("GAMING") && rig.app().menu.page() == "GAMING");
}

#[test]
fn full_access_after_a_yes() {
    let mut rig = page(1120.0, 800.0);
    let _pad = Pretended::new(&rig.pc.clone(), "event14");
    rig.until_sees("DualSense Wireless Controller");
    rig.press("Rescan");
    rig.frames(3);
    rig.idle();
    rig.choose("DualSense Wireless Controller");
    rig.until_sees("Buttons and sticks work. But Steam and some games also want to use the rest of it");
    rig.helper.say("allow-controllers raw on 054c:0ce6", 0, &[]);
    rig.press("Allow full access…");
    rig.asks("Allow full access to the connected controllers?");
    let question = rig.output().split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(question.contains("Controller (054c:0ce6). This is a rule in /etc/udev/rules.d/70-tux-crew-controllers.rules"), "{question}");
    rig.answer("y");
    rig.idle();
    assert!(rig.helper.asked().iter().any(|line| line == "allow-controllers raw on 054c:0ce6"), "{:?}", rig.helper.asked());
}

#[test]
fn a_controller_is_tried() {
    let mut rig = page(1120.0, 900.0);
    let mut pad = Pretended::new(&rig.pc.clone(), "event14");
    rig.until_sees("DualSense Wireless Controller");
    rig.press("Rescan");
    rig.frames(3);
    rig.idle();
    rig.choose("DualSense Wireless Controller");
    rig.until("it can be tried", |_| true);
    rig.press("Try it…");
    rig.until_sees("Press each button once");
    pad.presses(0x130);
    pad.presses(0x133);
    pad.lets_go(0x133);
    pad.turns(&[(3, 9000), (4, -3000), (2, 512)]);
    rig.until_sees("Cross, pressed");
    rig.until_sees("L2: 50 %");
    for words in ["Triangle, works", "Square", "Left stick: 0 % to the right, 0 % down", "Right stick: 27 % to the right, -9 % down"] {
        assert!(rig.sees(words), "{words}: {:?}", rig.lines());
    }
    assert!(rig.sees("2 of 13 buttons were pressed until now."), "{:?}", rig.lines());
    pad.turns(&[(2, 0)]);
    rig.press("Check the sticks for drift");
    rig.until_sees("don't touch it for three seconds");
    rig.until_sees("Right stick: it drifts. Untouched, it stands 29 % from the middle.");
    for words in ["Left stick: fine.", "L2: fine. It goes all the way back.", "Cross: it was pressed all the time."] {
        assert!(rig.sees(words), "{words}: {:?}", rig.lines());
    }
    rig.picture("controller");
    rig.press("Back to the list");
    rig.until_sees("Bluetooth");
}
