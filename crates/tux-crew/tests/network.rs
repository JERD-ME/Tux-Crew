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
                        if cmd.contains(&"GENERAL.DEVICES") { "wlan0\n" } else { "" }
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
    rig.keeps_unseen(&["a long secret"]);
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
    assert!(rig.output().contains("Who looks names up now: The one of the network. Then: Quad9."), "{}", rig.output());
    rig.answer("y");
    let all = last(&mut rig, &did);
    assert!(all.starts_with("nmcli connection modify uuid u1 connection.dns-over-tls yes ipv4.dns 9.9.9.9#dns.quad9.net 149"), "{all}");
    assert!(all.ends_with("nmcli --wait 60 connection up uuid u1\nnmcli -g GENERAL.DEVICES connection show uuid u1\nresolvectl query --cache=no --interface=wlan0 example.com"), "{all}");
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

const LINKS: &str = "connection.uuid:u1\nconnection.interface-name:enp5s0\nipv4.method:auto\n\nconnection.uuid:u2\nconnection.interface-name:enp5s0.20\nvlan.parent:enp5s0\nvlan.id:20\nipv4.method:auto\n\nconnection.uuid:u3\nconnection.interface-name:bond0\nbond.options:mode=802.3ad,miimon=100\nipv4.method:auto\n\nconnection.uuid:u4\nconnection.interface-name:enp7s0\nconnection.master:bond0\nconnection.slave-type:bond\n\nconnection.uuid:u5\nconnection.interface-name:enp8s0\nconnection.master:bond0\nconnection.slave-type:bond\n";

/// A PC with a VLAN and a bond. What is set up stays as it is, so the page shows the same afterwards.
fn with_links(cards: &'static str) -> (Rig, Arc<Mutex<Vec<String>>>) {
    let did = Arc::new(Mutex::new(vec![]));
    let log = did.clone();
    let mut rig = rig_with(
        move |pc| {
            pc.answers(move |cmd| {
                let out = match cmd {
                    ["dnf", ..] => "dnf5 version 5.2.0",
                    ["nmcli"] => "",
                    ["nmcli", .., "device"] => cards,
                    ["nmcli", .., "device", "show"] => "",
                    ["nmcli", .., "connection", "show"] => {
                        "u1:802-3-ethernet:yes:Wired\nu2:vlan:no:Guests\nu3:bond:yes:Both\nu4:802-3-ethernet:yes:a\nu5:802-3-ethernet:yes:b\n"
                    }
                    ["nmcli", _, _, _, _, _, _, "show", "uuid", _, "uuid", ..] => LINKS,
                    ["nmcli", ..] => {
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
    rig.read("the page has looked", |lines| lines.len() > 5);
    (rig, did)
}

const CARDS: &str = "enp5s0:ethernet:connected:Wired\nenp6s0:ethernet:unavailable:\nenp7s0:ethernet:connected:a\nenp8s0:ethernet:connected:b\nbond0:bond:connected:Both\n";

#[test]
fn vlans() {
    let (mut rig, did) = with_links(CARDS);
    let lines = rig.lines();
    for line in ["Guests (VLAN), Not connected, Number 20 in enp5s0", "Both (Bond), Connected, enp7s0 + enp8s0", "a (Cable), Connected"] {
        assert!(lines.iter().any(|l| l == line), "{line} in {lines:#?}");
    }
    rig.press("New VLAN…");
    rig.write("Number", "20");
    rig.press("Go on…");
    assert!(rig.sees("There is one with this number in this cable already: Guests"));
    rig.write("Number", "30");
    rig.take("Address", "By hand");
    rig.write("Address and size", "192.168.30.5");
    rig.press("Go on…");
    assert!(rig.sees("Write the address with the size of its network, such as 192.168.20.5/24"));
    rig.write("Address and size", "192.168.30.5/24");
    rig.picture("network-vlan");
    rig.press("Go on…");
    rig.asks("Set up the VLAN 30 in enp5s0?");
    rig.answer("y");
    let all = last(&mut rig, &did);
    assert!(
        all.starts_with("nmcli connection add type vlan connection.autoconnect no connection.id VLAN 30 connection.interface-name enp5s0.30"),
        "{all}"
    );
    rig.choose("Guests (VLAN)");
    rig.press("Change…");
    rig.press("Go on…");
    assert!(rig.sees("It is set like this already."));
    rig.write("Name", "Visitors");
    rig.press("Go on…");
    rig.asks("Change the VLAN Guests?");
    rig.answer("y");
    assert!(last(&mut rig, &did).starts_with("nmcli connection modify uuid u2 connection.id Visitors "));
}

#[test]
fn bonds() {
    let (mut rig, did) = with_links(CARDS);
    rig.choose("a (Cable)");
    assert!(!rig.can_use("Forget…") && rig.sees("One of the cards of the bond Both."));
    rig.press("New bond…");
    rig.press("enp5s0");
    rig.press("Go on…");
    assert!(rig.sees("A bond needs at least two network cards."));
    rig.press("enp6s0");
    rig.take("The one to use first", "enp5s0");
    rig.picture("network-bond");
    rig.press("Go on…");
    rig.asks("Set up a bond of enp5s0 + enp6s0?");
    assert!(rig.warned("The network of this PC is gone meanwhile"));
    rig.answer("y");
    let all = last(&mut rig, &did);
    assert!(all.contains(" bond.options mode=active-backup,miimon=100,primary=enp5s0 "), "{all}");
    rig.choose("Both (Bond)");
    rig.press("Change…");
    rig.take("How they share the work", "All share the work, in both directions");
    rig.press("Go on…");
    rig.asks("Change the bond Both?");
    rig.answer("y");
    assert!(last(&mut rig, &did).starts_with("nmcli connection modify uuid u3 connection.id Both bond.options mode=balance-alb,miimon=100 "));
    rig.choose("Both (Bond)");
    rig.press("Forget…");
    rig.asks("Forget Both?");
    rig.answer("y");
    assert_eq!(last(&mut rig, &did), "nmcli --wait 90 connection delete uuid u3 uuid u4 uuid u5");
    let (mut rig, _) = with_links("enp5s0:ethernet:connected:Wired\nwlan9:wifi:disconnected:\n");
    rig.press("New bond…");
    rig.until_sees("A bond needs at least two network cards for a cable that no other bond has.");
}
