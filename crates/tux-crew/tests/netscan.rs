// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view Devices & ports, on a made-up PC with nmap and ncat.

mod common;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use common::{Rig, rig_with};
use crew::netscan::made_up;

type Did = Arc<Mutex<Vec<String>>>;

/// has: the programs that are installed.
fn page(has: &'static [&'static str]) -> (Rig, Did) {
    let did = Did::default();
    let log = did.clone();
    let mut rig = rig_with(
        move |pc| {
            let pc = pc.answers(move |cmd| {
                let out = match cmd {
                    ["dnf", ..] => "dnf5 version 5.2.0".to_string(),
                    ["ip", "-j", "addr"] => made_up::ADDRESSES.into(),
                    ["ip", "-4", "neigh", "show"] => made_up::NEIGHBOURS.into(),
                    [program @ ("nmap" | "ncat"), rest @ ..] => {
                        if !has.contains(program) {
                            return None;
                        }
                        if rest.is_empty() {
                            return Some((0, String::new()));
                        }
                        log.lock().unwrap().push(cmd.join(" "));
                        match rest {
                            _ if *program == "ncat" && rest.contains(&"-l") => {
                                "Ncat: Listening on 0.0.0.0:5000\nNcat: Connection from 192.168.1.5:40112.\nhello".into()
                            }
                            _ if *program == "ncat" => made_up::OPEN.into(),
                            _ if rest.contains(&"-sn") => made_up::FOUND.into(),
                            _ => made_up::PORTS.into(),
                        }
                    }
                    _ => return None,
                };
                Some((0, out))
            });
            pc.put("/proc/net/route", made_up::ROUTES);
            pc.put("/usr/share/nmap/nmap-mac-prefixes", made_up::MAKERS);
            pc
        },
        1120.0,
        800.0,
    );
    rig.app().go_to("DEVICES & PORTS");
    (rig, did)
}

fn last(rig: &mut Rig, did: &Did) -> String {
    rig.until("something was done", |_| !did.lock().unwrap().is_empty());
    rig.idle();
    did.lock().unwrap().drain(..).collect::<Vec<_>>().join("\n")
}

#[test]
fn who_is_in_the_network() {
    let (mut rig, did) = page(&["nmap", "ncat"]);
    rig.until_sees("“Find devices” looks at your network, 192.168.1.0/24.");
    rig.picture("netscan1");
    rig.press("Find devices");
    // it is the own network, so nobody has to say yes
    assert_eq!(last(&mut rig, &did), "nmap -T4 --stats-every 5s -sn 192.168.1.0/24");
    assert!(rig.output().contains("$ nmap -T4 --stats-every 5s -sn 192.168.1.0/24") && rig.output().contains("4 devices found"), "{}", rig.output());
    rig.until("the list is there", |app| app.pages.netscan.list.shown().count() == 4);
    rig.picture("netscan2");
    let lines = rig.lines();
    for line in [
        "192.168.1.1, Online, router.lan, Router, Example Boxes",
        "192.168.1.5, Online, nas.lan, Example Boxes",
        "192.168.1.9, Online, but keeps quiet",
        "192.168.1.20, Online, This PC",
    ] {
        assert!(lines.iter().any(|l| l.starts_with(line)), "{line}: {lines:#?}");
    }
    rig.choose("192.168.1.9");
    assert!(rig.sees("The MAC address is made up."));
    rig.choose("192.168.1.5");
    rig.press("Scan this device…");
    rig.take("Ports", "Only these");
    rig.write("Which ones", "http");
    rig.press("Scan");
    assert!(rig.sees("These are no ports. They look like 22,80,8000-8100."));
    rig.write("Which ones", "22, 80 8443");
    rig.press("Find out which programs answer");
    rig.picture("netscan3");
    rig.press("Scan");
    assert_eq!(last(&mut rig, &did), "nmap -T4 --stats-every 5s -sT -sV -p 22,80,8443 192.168.1.5");
    assert!(rig.output().contains("2 open ports found"), "{}", rig.output());
    rig.until("the ports are there", |app| app.pages.netscan.list.shown().count() == 8);
    let lines = rig.lines();
    for line in ["192.168.1.5, Online, 2 open ports, nas.lan", "22/tcp, Open, ssh, OpenSSH 9.6", "445/tcp, No answer, most likely a firewall"] {
        assert!(lines.iter().any(|l| l.starts_with(line)), "{line}: {lines:#?}");
    }
    rig.choose("192.168.1.5");
    assert!(rig.sees("995 × Closed, 1 × No answer, most likely a firewall"));
    rig.choose("80/tcp");
    assert!(rig.sees("A web page. Many devices have their settings there."));
    rig.picture("netscan4");
    rig.press("Open in the browser");
    assert_eq!(rig.app().bridge.opened, ["http://192.168.1.5:80/"]);
    rig.press("Talk to this port…");
    rig.picture("netscan5");
    rig.press("Connect");
    assert_eq!(last(&mut rig, &did), "ncat -v -w 10s -i 10s -C 192.168.1.5 80");
    assert!(rig.output().contains("Ncat: Connected to 192.168.1.5:80.\nHEAD / HTTP/1.0\n"), "{}", rig.output());
    rig.press("Rescan");
    assert_eq!(last(&mut rig, &did), "nmap -T4 --stats-every 5s -sn 192.168.1.0/24");
    rig.press("Clear the list");
    rig.idle();
    rig.until_sees("“Find devices” looks at your network");
    // a look at others leaves nothing on the drive
    assert_eq!(crew::history::runs(&rig.app().bridge.pc).len(), 0);
}

#[test]
fn others_and_what_needs_the_password() {
    let (mut rig, did) = page(&["nmap", "ncat"]);
    rig.until_sees("“Find devices” looks at your network");
    rig.press("Scan ports…");
    rig.write("Device or network", "--script=x");
    rig.press("Scan");
    assert!(rig.sees("This is no address, name or network."));
    rig.write("Device or network", "example.org");
    rig.press("Scan");
    rig.asks("Scan the ports of example.org?");
    assert!(rig.warned("This isn't in your own network."), "{}", rig.output());
    rig.answer("n");
    assert!(did.lock().unwrap().is_empty());
    // the admin helper runs this one, and what it says is read along
    let line = "scan 192.168.1.5 few udp";
    let said: Vec<&str> = "Nmap scan report for 192.168.1.5\nHost is up.\nPORT   STATE SERVICE\n53/udp open  domain".lines().collect();
    rig.helper.say(line, 0, &said);
    rig.press("Scan ports…");
    rig.write("Device or network", "192.168.1.5");
    rig.take("Ports", "The 100 that are used most");
    rig.take("Kind", "UDP, with your password");
    rig.press("Scan");
    let helper = rig.helper.clone();
    rig.until("the helper was asked", |_| helper.asked().contains(&line.to_string()));
    rig.idle();
    rig.until("the port is there", |app| app.pages.netscan.list.shown().count() == 2);
    assert!(rig.lines().iter().any(|l| l.starts_with("53/udp, Open, domain")), "{:#?}", rig.lines());
    // and it hears of the stop
    rig.helper.hold(line);
    rig.press("Scan ports…");
    rig.write("Device or network", "192.168.1.5");
    rig.take("Ports", "The 100 that are used most");
    rig.take("Kind", "UDP, with your password");
    rig.press("Scan");
    rig.until("it scans", |app| app.bridge.stop_words().as_deref() == Some("Stop the scan"));
    rig.frames(2);
    rig.press("Stop the scan");
    assert!(rig.helper.cancelled.load(Ordering::SeqCst));
    rig.idle();
}

#[test]
fn a_port_and_waiting_for_others() {
    let (mut rig, did) = page(&["nmap", "ncat"]);
    rig.until_sees("“Find devices” looks at your network");
    rig.press("Try a port…");
    rig.write("Device", "192.168.1.5");
    rig.write("Port", "80");
    rig.press("Connect");
    assert_eq!(last(&mut rig, &did), "ncat -v -z -w 5 192.168.1.5 80");
    assert!(rig.output().contains("Port 80 of 192.168.1.5 is open"), "{}", rig.output());
    rig.until("the port is there", |app| app.pages.netscan.list.shown().count() == 2);
    assert!(rig.lines().iter().any(|l| l.starts_with("80/tcp, Open")), "{:#?}", rig.lines());
    rig.press("Wait for a connection…");
    rig.write("Port", "80");
    rig.press("Go on…");
    assert!(rig.sees("Ports below 1024 belong to the administrator."));
    rig.write("Port", "5000");
    rig.press("Go on…");
    rig.asks("Wait for a connection to port 5000?");
    assert!(rig.warned("Everybody who reaches this PC can connect while this runs."));
    rig.picture("netscan6");
    rig.answer("y");
    assert_eq!(last(&mut rig, &did), "ncat -v -l -k 5000");
    assert!(rig.output().contains("Ncat: Connection from 192.168.1.5:40112.\nhello"), "{}", rig.output());
}

#[test]
fn without_the_programs() {
    let (mut rig, _) = page(&[]);
    rig.until_sees("Devices and ports are found with the program nmap, and it isn't installed.");
    assert!(rig.sees("sudo dnf install nmap nmap-ncat") && !rig.sees("Try a port…"));
    rig.picture("netscan7");
    let (mut rig, _) = page(&["ncat"]);
    rig.until_sees("sudo dnf install nmap nmap-ncat");
    assert!(rig.sees("Try a port…") && !rig.sees("Scan ports…"));
    let (mut rig, did) = page(&["nmap"]);
    rig.until_sees("How to get it: sudo dnf install nmap-ncat");
    assert!(!rig.sees("Try a port…"));
    rig.press("Find devices");
    last(&mut rig, &did);
    assert!(rig.output().contains("4 devices found"));
}
