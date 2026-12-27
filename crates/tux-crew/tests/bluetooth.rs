// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Bluetooth, on a made-up PC.

mod common;

use std::sync::{Arc, Mutex};

use common::{Rig, rig_with};

fn page(service: bool) -> (Rig, Arc<Mutex<Vec<String>>>) {
    let did = Arc::new(Mutex::new(vec![]));
    let log = did.clone();
    let mut rig = rig_with(
        move |pc| {
            pc.put("/sys/class/bluetooth/hci0/x", "");
            pc.put("/run/systemd/system/x", "");
            pc.answers(move |cmd| {
                let out = match cmd {
                    ["systemctl", "is-active", "bluetooth.service"] => return Some((if service { 0 } else { 3 }, String::new())),
                    ["bluetoothctl"] => "",
                    ["bluetoothctl", "show"] => "Controller 00:11:22:33:44:55 (public)\n\tAlias: pc\n\tPowered: yes\n\tDiscoverable: no\n",
                    ["bluetoothctl", "devices"] => "Device AA:BB:CC:00:00:02 Example Keys\nDevice AA:BB:CC:00:00:01 Phones\n",
                    ["bluetoothctl", "info", "AA:BB:CC:00:00:01"] => {
                        "Icon: audio-headset\nPaired: yes\nTrusted: yes\nConnected: yes\nBattery Percentage: 0x50 (80)\n"
                    }
                    ["bluetoothctl", "info", _] => "Icon: input-keyboard\nPaired: no\nRSSI: 0xffffffce (-50)\n",
                    ["bluetoothctl", "--agent", "DisplayOnly"] => "[agent] Passkey: 004711\nPairing successful\n",
                    ["bluetoothctl", ..] => {
                        log.lock().unwrap().push(cmd[1..].join(" "));
                        ""
                    }
                    _ => return None,
                };
                Some((0, out.into()))
            })
        },
        1120.0,
        1000.0,
    );
    rig.app().go_to("BLUETOOTH");
    rig.read("the page has looked", |_| true);
    rig.picture("bluetooth1");
    (rig, did)
}

#[test]
fn pairing_and_forgetting() {
    let (mut rig, did) = page(true);
    for line in ["Phones (Headphones), Connected, Battery 80 %", "Example Keys (Keyboard), Not paired, Very near"] {
        assert!(rig.lines().iter().any(|l| l.starts_with(line)), "{line} in {:#?}", rig.lines());
    }
    rig.choose("Example Keys");
    assert!(!rig.can_use("Forget…"));
    rig.press("Pair…");
    rig.asks("Pair with Example Keys?");
    assert!(rig.output().contains("It may connect by itself from then on"));
    rig.answer("y");
    rig.until("it is paired", |_| did.lock().unwrap().contains(&"trust AA:BB:CC:00:00:02".into()));
    rig.idle();
    assert!(rig.output().contains("Type this code on the device, and press Enter there: 004711"));
    did.lock().unwrap().clear();
    rig.choose("Phones");
    rig.press("Disconnect");
    rig.until("it is gone", |_| did.lock().unwrap().contains(&"disconnect AA:BB:CC:00:00:01".into()));
    rig.idle();
    rig.choose("Phones");
    rig.press("Forget…");
    rig.asks("Forget Phones?");
    rig.answer("y");
    rig.until("it is forgotten", |_| did.lock().unwrap().contains(&"remove AA:BB:CC:00:00:01".into()));
}

#[test]
fn a_service_that_is_off() {
    let (mut rig, _) = page(false);
    assert!(rig.sees("This PC has Bluetooth, but the service for it is off."));
    assert!(!rig.can_use("Look for devices"));
    rig.press("Start its service…");
    rig.asks("Start the Bluetooth service?");
    rig.answer("y");
    let helper = rig.helper.clone();
    rig.until("the helper was asked", |_| helper.asked().contains(&"service enable bluetooth.service".into()));
}
