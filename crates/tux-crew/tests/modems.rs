// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view Mobile modem, on a made-up PC with ModemManager and NetworkManager.

mod common;

use std::sync::{Arc, Mutex};

use common::{Rig, rig_with};
use crew::modem::made_up;

type Did = Arc<Mutex<Vec<String>>>;

/// state: "" when there is no modem.
fn page(tools: bool, state: &'static str, lock: &'static str) -> (Rig, Did) {
    let did = Did::default();
    let log = did.clone();
    let mut rig = rig_with(
        move |pc| {
            pc.answers(move |cmd| {
                let out = match cmd {
                    ["dnf", ..] => "dnf5 version 5.2.0".into(),
                    ["mmcli", ..] if !tools => return None,
                    ["mmcli"] | ["nmcli"] => String::new(),
                    ["mmcli", "-L", "-J"] if state.is_empty() => r#"{"modem-list":[]}"#.into(),
                    ["mmcli", "-L", "-J"] => made_up::LIST.into(),
                    ["mmcli", "-m", _, "-J"] => made_up::modem(state, lock),
                    ["mmcli", "-m", _, "--messaging-list-sms", "-J"] => made_up::MESSAGES.into(),
                    ["mmcli", "-s", path, "-J"] if path.ends_with("/1") => {
                        made_up::message("+15550111", "Your parcel is here.\\nCode: 8264", "2026-12-01T10:11:12+01", "deliver")
                    }
                    ["mmcli", "-s", _, "-J"] => made_up::message("+15550122", "I am on the train", "2026-11-30T08:00:00+01", "submit"),
                    ["nmcli", .., "WWAN", "radio"] => "enabled".into(),
                    ["nmcli", .., "connection", "show"] => {
                        let more = log.lock().unwrap().iter().any(|line| line.contains("connection clone"));
                        format!("u1:gsm:no:Surf\n{}", if more { "u2:gsm:no:Surf\n" } else { "" })
                    }
                    ["nmcli", .., "device", "show"] => String::new(),
                    ["nmcli", .., "device"] => "cdc-wdm0:gsm:disconnected::\n".into(),
                    ["nmcli", .., "uuid", "u1"] | ["nmcli", .., "uuid", "u1", "uuid", _] if cmd.contains(&"show") => {
                        "connection.uuid:u1\nconnection.autoconnect:no\ngsm.apn:web.example\ngsm.username:\ngsm.home-only:yes\n".into()
                    }
                    ["mmcli" | "nmcli" | "org.freedesktop.ModemManager1", ..] => {
                        log.lock().unwrap().push(cmd.join(" "));
                        if cmd.last() == Some(&"Create") { "/org/freedesktop/ModemManager1/SMS/7".into() } else { String::new() }
                    }
                    _ => return None,
                };
                Some((0, out))
            })
        },
        1120.0,
        800.0,
    );
    rig.app().go_to("MOBILE MODEM");
    (rig, did)
}

fn last(rig: &mut Rig, did: &Did) -> String {
    rig.until("something was done", |_| !did.lock().unwrap().is_empty());
    rig.idle();
    std::mem::take(&mut *did.lock().unwrap()).join("\n")
}

#[test]
fn messages_and_networks() {
    let (mut rig, did) = page(true, "registered", "sim-pin2");
    rig.read("the modem is there", |lines| lines.iter().any(|l| l == "Example LTE Stick, In a network, 4G, 55 %, Test: Net, roaming"));
    let lines = rig.lines();
    assert!(lines.contains(&"+15550111, Your parcel is here. Code: 8264, 2026-12-01 10:11".to_string()), "{lines:#?}");
    assert!(lines.contains(&"To +15550122, I am on the train, 2026-11-30 08:00".to_string()));
    rig.picture("modem1");
    // what is in the messages is only on the page
    assert!(!rig.output().contains("parcel") && !rig.output().contains("490154203237518"));
    rig.choose("+15550111");
    rig.press("New message…");
    rig.write("Text", "Thank you, it's fine");
    rig.picture("modem2");
    rig.press("Send…");
    rig.asks("Send a text message?");
    assert!(rig.output().contains("It goes to +15550111."), "{}", rig.output());
    rig.answer("y");
    let all = last(&mut rig, &did);
    assert_eq!(
        all,
        "org.freedesktop.ModemManager1 /org/freedesktop/ModemManager1/Modem/0 Create\nmmcli --timeout=120 -s /org/freedesktop/ModemManager1/SMS/7 --send"
    );
    rig.choose("+15550111");
    rig.press("Delete the message…");
    rig.asks("Delete this message?");
    assert!(rig.output().contains("The message of 2026-12-01 10:11, +15550111"), "{}", rig.output());
    rig.answer("y");
    rig.asks("Delete it for good?");
    rig.answer("y");
    assert!(last(&mut rig, &did).ends_with("--messaging-delete-sms=/org/freedesktop/ModemManager1/SMS/1"));
    // who writes to whom isn't written down
    for run in crew::history::runs(&rig.pc) {
        let log = std::fs::read_to_string(&run.log).unwrap_or_default();
        assert!(![&run.headline, &run.text, &log].iter().any(|text| text.contains("5550111") || text.contains("10:11")), "{run:?}\n{log}");
    }
    rig.choose("Example LTE Stick");
    rig.press("2G to 5G…");
    rig.take("Networks to use", "4G");
    rig.press("Use it");
    rig.asks("Use 4G with Example LTE Stick?");
    rig.answer("y");
    assert!(last(&mut rig, &did).ends_with("--set-allowed-modes=4g --set-preferred-mode=none"));
}

#[test]
fn the_internet() {
    let (mut rig, did) = page(true, "registered", "sim-pin2");
    rig.read("the modem is there", |lines| lines.len() > 2);
    rig.choose("Example LTE Stick");
    rig.press("Connect");
    assert_eq!(last(&mut rig, &did), "nmcli --wait 90 connection up uuid u1 ifname cdc-wdm0");
    rig.choose("Example LTE Stick");
    rig.press("Mobile internet…");
    rig.write("Access point (APN)", "two words");
    rig.press("Go on…");
    assert!(rig.sees("The access point is one word, such as internet.example."));
    rig.write("Access point (APN)", "");
    rig.write("Name", "alex");
    rig.press("Go on…");
    assert!(rig.sees("With a name or a password, the access point (APN) is needed, too."));
    rig.write("Access point (APN)", "new.example");
    rig.write("Name", "alex");
    rig.write("Password", "secret words");
    rig.press("Also abroad (roaming)");
    rig.picture("modem3");
    rig.press("Go on…");
    rig.asks("Connect to the internet over Example LTE Stick?");
    rig.answer("y");
    let all = last(&mut rig, &did);
    assert!(
        all.starts_with("nmcli connection clone uuid u1 Surf\nnmcli connection modify uuid u2 connection.autoconnect no gsm.apn new.example gsm.auto-config no gsm.username alex"),
        "{all}"
    );
    assert!(all.ends_with("nmcli --wait 90 connection up uuid u2 ifname cdc-wdm0 passwd-file /dev/stdin\nnmcli connection delete uuid u1"), "{all}");
    assert!(rig.keeps_unseen(&["secret words"]) > 0, "the history is written");
    rig.press("Turn mobile networks off…");
    rig.asks("Turn mobile networks off?");
    rig.answer("y");
    assert_eq!(last(&mut rig, &did), "nmcli radio wwan off");
}

#[test]
fn the_pin() {
    let (mut rig, did) = page(true, "locked", "sim-pin");
    rig.read("the modem is there", |lines| lines.iter().any(|l| l.starts_with("Example LTE Stick, Locked, the SIM wants its PIN")));
    rig.choose("Example LTE Stick");
    assert!(!rig.can_use("Connect") && !rig.can_use("New message…"));
    rig.press("PIN of the SIM…");
    assert!(rig.sees("After 3 wrong tries, the SIM wants its PUK."));
    rig.write("PIN of the SIM", "47");
    rig.press("Unlock");
    assert!(rig.sees("A PIN has 4 to 8 digits."));
    rig.write("PIN of the SIM", "90817263");
    rig.press("Unlock");
    assert_eq!(last(&mut rig, &did), "org.freedesktop.ModemManager1 /org/freedesktop/ModemManager1/SIM/0 SendPin");
    assert!(rig.output().contains("The SIM is unlocked."), "{}", rig.output());
    rig.keeps_unseen(&["90817263"]);
    let (mut rig, did) = page(true, "registered", "sim-pin2");
    rig.read("the modem is there", |lines| lines.len() > 2);
    rig.choose("Example LTE Stick");
    rig.press("PIN of the SIM…");
    rig.write("PIN of the SIM", "90817263");
    rig.press("Go on…");
    rig.asks("Don't ask for the PIN of the SIM any more?");
    assert!(rig.warned("Whoever finds or steals the SIM can use it then"));
    rig.answer("y");
    assert!(last(&mut rig, &did).ends_with(" EnablePin"));
    rig.choose("Example LTE Stick");
    rig.press("PIN of the SIM…");
    rig.take("What to do", "Change the PIN");
    rig.write("PIN of the SIM", "90817263");
    rig.write("New PIN", "27182818");
    rig.write("New PIN again", "27182881");
    rig.press("Go on…");
    assert!(rig.sees("The new PIN isn't the same both times."));
    rig.write("New PIN again", "27182818");
    rig.picture("modem4");
    rig.press("Go on…");
    rig.asks("Change the PIN of the SIM?");
    rig.answer("y");
    assert!(last(&mut rig, &did).ends_with(" ChangePin\nnmcli connection modify uuid u1 gsm.pin "));
    assert!(rig.keeps_unseen(&["90817263", "27182818"]) > 0, "the history is written");
}

#[test]
fn without_one() {
    let (mut rig, _) = page(true, "", "");
    rig.until_sees("There is no mobile modem in this PC. One that you plug in can take half a minute to appear here.");
    let (mut rig, _) = page(false, "", "");
    rig.until_sees("Mobile modems need the program ModemManager, and it isn't installed.");
    rig.picture("modem5");
}
