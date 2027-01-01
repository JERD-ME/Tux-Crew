// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view Sleep of the page Power, on a made-up PC that slept twice.

mod common;

use common::{Rig, alive, rig_with};
use crew::sleep::made_up::devices;
use crew::wake::{self, Bus, Known};

const BOOT: &str = "0a1b2c3d4e5f60718293a4b5c6d7e8f9";
const INHIBITORS: &str =
    r#"{"type":"a(ssssuu)","data":[[["idle","Player","Playing a film","block",1000,4321],["sleep","NetworkManager","x","delay",0,1]]]}"#;

/// What systemd writes down before and after, and the kernel in between.
fn log(cmd: &[&str]) -> String {
    let night = |after: bool, at: u64, clock: u64| {
        let id = if after { "8811e6df2a8e40f58a94cea26f8ebf14" } else { "6bbd95ee977941e497c48be27c254128" };
        format!(
            r#"{{"MESSAGE_ID":"{id}","SLEEP":"suspend","PRIORITY":"6","_SOURCE_REALTIME_TIMESTAMP":"{at}000000","__MONOTONIC_TIMESTAMP":"{clock}000","_BOOT_ID":"{BOOT}"}}"#
        )
    };
    let kernel = |text: &str, clock: u64| format!(r#"{{"MESSAGE":"{text}","_SOURCE_MONOTONIC_TIMESTAMP":"{clock}000"}}"#);
    let day = 1_767_200_000;
    let rows = if cmd.contains(&"-k") {
        vec![kernel("PM: suspend entry (deep)", 90_100), kernel("ACPI: PM: Low-level resume complete", 90_400), kernel("PM: suspend exit", 92_000)]
    } else {
        vec![night(false, day, 50_000), night(true, day + 27_000, 52_000), night(false, day + 30_000, 90_000), night(true, day + 30_004, 92_050)]
    };
    rows.join("\n")
}

fn page(wide: f32, high: f32) -> Rig {
    let mut rig = rig_with(
        |pc| {
            alive(&pc);
            devices(&pc);
            pc.put("/run/systemd/system/x", "");
            pc.put("/sys/bus/usb/devices/1-3/1-3:1.0/bInterfaceClass", "03\n");
            pc.put("/usr/share/hwdata/pci.ids", "8086  Intel Corporation\n\ta36d  Sample xHCI\nC 0c  Serial bus controller\n\t03  USB controller\n");
            pc.put("/proc/sys/kernel/random/boot_id", "0a1b2c3d-4e5f-6071-8293-a4b5c6d7e8f9\n");
            pc.put("/proc/driver/nvidia/params", "PreserveVideoMemoryAllocations: 1\nUseKernelSuspendNotifiers: 0\n");
            pc.put("/sys/power/state", "freeze mem disk\n");
            pc.put("/sys/power/mem_sleep", "s2idle [deep]\n");
            for (file, text) in [("name", "1-3"), ("event_count", "1"), ("last_change_ms", "90700")] {
                pc.put(&format!("/sys/class/wakeup/wakeup9/{file}"), text);
            }
            std::os::unix::fs::symlink(pc.path("/sys/bus/usb/devices/1-3"), pc.path("/sys/class/wakeup/wakeup9/device")).unwrap();
            pc.answers(|cmd| {
                Some(match cmd {
                    ["journalctl", ..] => (0, log(cmd)),
                    ["busctl", .., "ListInhibitors"] => (0, INHIBITORS.into()),
                    ["systemctl", "is-enabled", _] => (1, "disabled\n".into()),
                    ["systemctl", "show", .., "*.timer"] => {
                        (0, "Id=backup.timer\nWakeSystem=yes\nActiveState=active\nNextElapseUSecRealtime=Fri 2027-01-01 03:00:00 CET\n".into())
                    }
                    _ => return None,
                })
            })
        },
        wide,
        high,
    );
    rig.app().go_to("SLEEP");
    rig.read("it has looked", |lines| lines.len() > 6);
    rig
}

#[test]
fn what_woke_it_and_what_may() {
    let mut rig = page(1120.0, 900.0);
    for part in [
        ", Awake again after 4 s, Woken by Sample Keyboard",
        ", Slept for 7 h 30 min",
        "Player, Prevents: sleep and the screen turning off by themselves, Playing a film",
        "Sample Keyboard, May wake the PC, Keyboard, mouse or the like",
        "USB controller: Intel Corporation Sample xHCI, May wake the PC",
        "backup.timer, Wakes the PC at a set time, next: Fri 2027-01-01 03:00:00 CET",
        "How this PC sleeps, Deeply (S3)",
        "NVIDIA graphics card, Not set up for sleep",
    ] {
        assert!(rig.lines().iter().any(|line| line.contains(part)), "{part} in {:#?}", rig.lines());
    }
    rig.choose("Sample Keyboard, May");
    rig.picture("sleep");
    rig.helper.say("let-wake usb 1-3 046d:c31c off", 0, &["/sys/bus/usb/devices/1-3/power/wakeup = disabled"]);
    rig.press("Keep it from waking the PC…");
    rig.asks("Keep Sample Keyboard from waking the PC?");
    assert!(rig.output().contains("The power button still wakes the PC."), "{}", rig.output());
    rig.answer("y");
    rig.idle();
    assert!(rig.helper.asked().contains(&"let-wake usb 1-3 046d:c31c off".into()), "{:?}", rig.helper.asked());
}

#[test]
fn a_card_that_isnt_set_up() {
    let mut rig = page(540.0, 1000.0);
    rig.choose("NVIDIA graphics card");
    rig.picture("sleep-narrow");
    rig.helper.say("nvidia-sleep", 0, &[]);
    rig.press("Turn on the services for it…");
    rig.asks("Turn on the services with which NVIDIA cards sleep?");
    rig.answer("y");
    rig.idle();
    assert!(rig.helper.asked().contains(&"nvidia-sleep".into()));
}

/// A system that doesn't answer isn't one where nothing wakes the PC.
#[test]
fn a_silent_system_and_devices_that_are_gone() {
    let mut rig = rig_with(
        |pc| {
            alive(&pc);
            devices(&pc);
            pc.put("/run/systemd/system/x", "");
            let gone = Known { bus: Bus::Usb, place: String::new(), maker: 0x1234, product: 0x5678 };
            pc.put(&format!("/etc/udev/rules.d/{}", wake::RULES), wake::text(&[(gone, false)].into()));
            pc.answers(|cmd| matches!(cmd, ["journalctl" | "busctl" | "systemctl", ..]).then(|| (1, String::new())))
        },
        1120.0,
        900.0,
    );
    rig.app().go_to("SLEEP");
    rig.read("it has looked", |lines| lines.iter().any(|line| line.starts_with("Jobs that wake it, Not known")));
    assert!(rig.lines().iter().any(|line| line.starts_with("Programs, Not known")), "{:#?}", rig.lines());
    assert!(!rig.lines().iter().any(|line| line.contains("clock")), "{:#?}", rig.lines());
    rig.choose("Devices that aren't connected, 1 rule");
    rig.helper.say("forget-wake", 0, &[]);
    rig.press("Take it back…");
    rig.asks("Take back what was set for devices that aren't connected?");
    assert!(rig.output().contains("1234:5678"), "{}", rig.output());
    rig.answer("y");
    rig.idle();
    assert!(rig.helper.asked().contains(&"forget-wake".into()));
}
