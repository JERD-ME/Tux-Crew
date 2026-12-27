// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Network, on a made-up PC with NetworkManager.

mod common;

use std::sync::{Arc, Mutex};

use common::{Rig, rig_with};

const SAVED: &str = "connection.uuid:u1\nconnection.dns-over-tls:-1\nipv4.method:auto\nipv4.dns:\nipv6.method:auto\nipv6.dns:\n802-11-wireless.ssid:Home\n802-11-wireless.cloned-mac-address:\n\nconnection.uuid:u2\nconnection.dns-over-tls:-1\nipv4.method:auto\n";

fn page(there: bool) -> (Rig, Arc<Mutex<Vec<String>>>) {
    let did = Arc::new(Mutex::new(vec![]));
    let log = did.clone();
    let mut rig = rig_with(
        move |pc| {
            pc.put("/run/systemd/system/x", "");
            pc.put("/etc/resolv.conf", "nameserver 127.0.0.53\n");
            pc.answers(move |cmd| {
                let out = match cmd {
                    ["dnf", ..] => "dnf5 version 5.2.0",
                    ["systemctl", "is-active", "systemd-resolved.service"] => "active",
                    ["nmcli", ..] if !there => return None,
                    ["nmcli"] => "",
                    ["nmcli", .., "device"] => "wlan0:wifi:connected:Home\nenp5s0:ethernet:unavailable:\n",
                    ["nmcli", .., "device", "show"] => "GENERAL.DEVICE:wlan0\nIP4.ADDRESS[1]:192.0.2.5/24\nIP4.DNS[1]:192.0.2.1\n",
                    ["nmcli", .., "radio"] => "enabled",
                    ["nmcli", .., "wifi", "list"] => "yes:71:WPA2:Home\nno:60:WPA2 WPA3:Next door\nno:50:--:Airport\nno:5:WPA2 802.1X:Work\n",
                    ["nmcli", .., "connection", "show"] => "u1:802-11-wireless:yes:Home\nu2:wireguard:no:away\n",
                    ["nmcli", .., "show", "uuid", "u1", "uuid", "u2"] => SAVED,
                    ["nmcli" | "resolvectl", ..] => {
                        log.lock().unwrap().push(cmd.join(" "));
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
    rig.app().go_to("NETWORK");
    rig.read("the page has looked", |lines| !there || lines.len() > 3);
    rig.picture("network1");
    (rig, did)
}

fn last(rig: &mut Rig, did: &Mutex<Vec<String>>) -> String {
    rig.until("something was done", |_| !did.lock().unwrap().is_empty());
    rig.idle();
    std::mem::take(&mut *did.lock().unwrap()).join("\n")
}

#[test]
fn wifi() {
    let (mut rig, did) = page(true);
    for line in
        ["Wi-Fi (wlan0), Connected: Home, 192.0.2.5/24", "Cable (enp5s0), No cable", "Next door, WPA2 WPA3, 60 %", "away (VPN), Not connected"]
    {
        assert!(rig.lines().iter().any(|l| l.starts_with(line)), "{line} in {:#?}", rig.lines());
    }
    rig.choose("Work, ");
    assert!(!rig.can_use("Connect"));
    rig.choose("Next door, ");
    rig.press("Connect");
    rig.write("Password of the network", "a long secret");
    rig.press("Connect");
    assert_eq!(last(&mut rig, &did), "nmcli --ask --wait 60 device wifi connect Next door");
    assert!(!rig.output().contains("a long secret"));
    rig.choose("Airport, ");
    rig.press("Connect");
    rig.asks("Connect to Airport?");
    assert!(rig.output().contains("Everybody nearby can read along"));
    rig.answer("n");
    rig.choose("away (VPN)");
    assert!(!rig.can_use("Encrypted DNS…") && !rig.can_use("Wi-Fi address…"));
    rig.press("Connect");
    assert_eq!(last(&mut rig, &did), "nmcli --wait 60 connection up uuid u2");
}

#[test]
fn the_connection_in_use_is_forgotten() {
    let (mut rig, did) = page(true);
    rig.choose("Home (Wi-Fi)");
    rig.press("Forget…");
    rig.asks("Forget Home?");
    assert!(rig.warned("You are connected with it now, and that ends right away."), "{}", rig.output());
    rig.answer("n");
    rig.idle();
    assert!(did.lock().unwrap().is_empty());
}

#[test]
fn encrypted_names_and_a_made_up_address() {
    let (mut rig, did) = page(true);
    rig.choose("Home (Wi-Fi)");
    rig.press("Encrypted DNS…");
    rig.take("Who looks names up", "Another one");
    rig.write("Its address", "quad nine");
    rig.press("Use it");
    assert!(rig.sees("Write its address in numbers, such as 9.9.9.9#dns.quad9.net"));
    rig.take("Who looks names up", "Quad9");
    rig.press("Use it");
    rig.asks("Change the DNS of Home?");
    rig.answer("y");
    let all = last(&mut rig, &did);
    assert!(all.starts_with("nmcli connection modify uuid u1 connection.dns-over-tls yes ipv4.dns 9.9.9.9#dns.quad9.net 149"), "{all}");
    assert!(all.ends_with("nmcli --wait 60 connection up uuid u1\nresolvectl query --cache=no example.com"), "{all}");
    rig.choose("Home (Wi-Fi)");
    rig.press("Wi-Fi address…");
    rig.take("Address to show", "A new one each time");
    rig.press("Use it");
    rig.asks("Change the Wi-Fi address in Home?");
    rig.answer("y");
    assert!(last(&mut rig, &did).starts_with("nmcli connection modify uuid u1 802-11-wireless.cloned-mac-address random"));
}

#[test]
fn without_networkmanager() {
    let (rig, _) = page(false);
    assert!(rig.sees("NetworkManager doesn't connect this PC, and this page only works with it."));
}
