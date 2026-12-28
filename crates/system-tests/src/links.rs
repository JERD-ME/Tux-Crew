// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! VLANs and bonds with a real NetworkManager. It needs an emulated PC with three network cards, each in a network that gives out addresses.

use std::path::Path;

use crew::links::{self, BACKUP, Bond, Ip, Vlan};
use crew::modem::{self, Internet, Modem};
use crew::network::{self, Connection, Net};
use crew::pc::Stopper;
use crew::secret::Secret;
use crew::step::{Job, ended};

use crate::bench::{Bench, wait_for};

fn net(b: &Bench) -> Net {
    network::read(&b.pc).unwrap_or_default()
}

fn named(b: &Bench, name: &str) -> Option<Connection> {
    net(b).connections.into_iter().find(|c| c.name == name)
}

fn go(b: &mut Bench, what: &str, code: i32, job: Result<Job, String>) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    match job {
        Ok(job) => {
            let done = job(&b.pc, &mut out).code;
            println!("== {what}: {done}\n{}", out.join("\n"));
            b.expect(what, done == code, done);
        }
        Err(why) => b.expect(what, false, why),
    }
    out
}

/// "active-backup" for what the kernel has set up.
fn kernel(b: &Bench, device: &str, what: &str) -> String {
    b.pc.word(format!("/sys/class/net/{device}/bonding/{what}"))
}

pub fn run(b: &mut Bench) {
    let wired = |b: &Bench| net(b).devices.into_iter().filter(|d| d.kind == "ethernet" && d.state == "connected").map(|d| d.name).collect::<Vec<_>>();
    b.expect("three cards are connected", wait_for(90, || wired(b).len() == 3), net(b).devices);
    let cards = wired(b);
    let [one, two, three] = &cards[..] else { return };
    let before: Vec<String> = net(b).connections.into_iter().map(|c| c.uuid).collect();
    let same = |b: &Bench| {
        let now = net(b);
        now.connections.iter().map(|c| &c.uuid).all(|uuid| before.contains(uuid)) && now.connections.len() == before.len()
    };

    // ---------- mobile internet, as far as it goes without a modem
    let modem = Modem { port: "cdc-wdm0".into(), ..Modem::default() };
    let new = Internet {
        apn: "internet.example".into(),
        user: "alex".into(),
        password: Secret::new("not a real one"),
        at_start: true,
        ..Internet::default()
    };
    go(b, "mobile internet without a modem", ended::FAILED, modem::connect(modem.clone(), None, new.clone(), Stopper::default()));
    b.expect("nothing of it stays", same(b), net(b).connections);
    let by_hand = "connection add type gsm con-name Mobile ifname * connection.autoconnect no gsm.apn old.example gsm.username alex gsm.password-flags 0 gsm.password old";
    let added = b.pc.run(std::iter::once("nmcli").chain(by_hand.split(' ')));
    let password = |b: &Bench| b.sh(&["nmcli", "-s", "-g", "gsm.apn,gsm.password", "connection", "show", "Mobile"]);
    let was = named(b, "Mobile");
    b.expect("one that is saved", added.0 == 0 && was.is_some() && password(b) == "old.example\nold", (added, &was));
    if let Some(was) = was {
        let others = [
            ("another access point", Internet { password: Secret::default(), ..new }),
            ("without a name and a password", Internet { apn: "new.example".into(), ..Internet::default() }),
            ("without an access point", Internet::default()),
        ];
        for (what, new) in others {
            go(b, what, ended::FAILED, modem::connect(modem.clone(), Some(was.clone()), new, Stopper::default()));
            let now = net(b).connections;
            let stays = now.len() == before.len() + 1 && now.contains(&was) && password(b) == "old.example\nold";
            b.expect("the one from before stays as it was", stays, (now, password(b)));
        }
        let gone = b.pc.run(["nmcli", "connection", "delete", "uuid", &was.uuid]);
        b.expect("deleted", gone.0 == 0 && same(b), gone);
    }

    // ---------- VLANs
    let new = Vlan { name: String::new(), parent: one.clone(), number: 20, ip: Ip::own("192.168.20.5/24", "192.168.20.1", "").unwrap_or_default() };
    let job = links::set_vlan(&net(b), None, &new, Stopper::default());
    let said = go(b, "a VLAN in which nobody is", ended::FAILED, job);
    b.expect("it says why", said.last().is_some_and(|line| line.contains("doesn't answer")), &said);
    b.expect("nothing of it stays", same(b) && !Path::new(&format!("/sys/class/net/{one}.20")).exists(), net(b).connections);
    let new = Vlan { name: "Guests".into(), ip: Ip::own("192.168.20.5/24", "", "").unwrap_or_default(), ..new };
    let job = links::set_vlan(&net(b), None, &new, Stopper::default());
    go(b, "a VLAN", ended::DONE, job);
    let kernel_says = b.pc.read(format!("/proc/net/vlan/{one}.20")).unwrap_or_default();
    b.expect("the kernel has it", kernel_says.contains("VID: 20"), &kernel_says);
    let there = named(b, "Guests");
    b.expect("it is in the list as it was set up", there.as_ref().and_then(|c| links::vlan(&net(b), c)) == Some(new.clone()), &there);
    let Some(was) = there else { return };
    b.expect("and at each start", was.get("connection.autoconnect") == "yes" && was.on, &was);
    let job = links::set_vlan(&net(b), Some(&was), &Vlan { number: 21, parent: two.clone(), ..new.clone() }, Stopper::default());
    go(b, "another number, in another cable", ended::DONE, job);
    let moved = wait_for(10, || Path::new(&format!("/sys/class/net/{two}.21")).exists() && !Path::new(&format!("/sys/class/net/{one}.20")).exists());
    b.expect("the kernel has the new one only", moved, b.sh(&["ip", "link"]));
    let Some(was) = named(b, "Guests") else { return b.expect("it is still in the list", false, net(b).connections) };
    // nobody gives out addresses there
    let job = links::set_vlan(&net(b), Some(&was), &Vlan { number: 21, parent: two.clone(), ip: Ip::Auto, ..new }, Stopper::default());
    go(b, "without an address by hand", ended::FAILED, job);
    let now = named(b, "Guests");
    b.expect("the old one is back", now.as_ref().is_some_and(|now| now.settings == was.settings && now.on), (&now, &was));
    // one that somebody gave a name of their own, which stays while the number changes
    b.pc.run(["nmcli", "connection", "down", "uuid", &was.uuid]); // the kernel takes a number only once in a cable
    b.pc.run(["nmcli", "connection", "modify", "uuid", &was.uuid, "connection.interface-name", "guests0", "ipv4.method", "manual"]);
    let up = b.pc.run(["nmcli", "--wait", "60", "connection", "up", "uuid", &was.uuid]);
    b.expect("with a name of its own", up.0 == 0 && Path::new("/proc/net/vlan/guests0").exists(), up);
    let Some(was) = named(b, "Guests") else { return b.expect("it is still in the list", false, net(b).connections) };
    let Some(vlan) = links::vlan(&net(b), &was) else { return b.expect("it can be read", false, was) };
    let job = links::set_vlan(&net(b), Some(&was), &Vlan { number: 22, ..vlan.clone() }, Stopper::default());
    go(b, "another number under the same name", ended::DONE, job);
    let kernel_says = b.pc.read("/proc/net/vlan/guests0").unwrap_or_default();
    b.expect("the kernel has the new number", kernel_says.contains("VID: 22"), &kernel_says);
    let Some(was) = named(b, "Guests") else { return b.expect("it is still in the list", false, net(b).connections) };
    let job = links::set_vlan(&net(b), Some(&was), &Vlan { number: 23, ip: Ip::Auto, ..vlan }, Stopper::default());
    go(b, "one that doesn't work", ended::FAILED, job);
    let (kernel_says, now) = (b.pc.read("/proc/net/vlan/guests0").unwrap_or_default(), named(b, "Guests"));
    b.expect(
        "the old number is back",
        kernel_says.contains("VID: 22") && now.is_some_and(|now| now.on && now.settings == was.settings),
        &kernel_says,
    );
    let words = links::forget(&net(b), &was);
    b.expect("forgotten", b.pc.run(std::iter::once("nmcli".to_string()).chain(words)).0 == 0 && same(b), net(b).connections);

    // ---------- bonds
    // Ubuntu's NetworkManager can't store the first one
    let first = if net(b).netplan { String::new() } else { two.clone() };
    let new = Bond { name: "Both".into(), mode: BACKUP.into(), first: first.clone(), cards: vec![one.clone(), two.clone()], ip: Ip::Auto };
    let nobody = Bond { ip: Ip::own("192.168.99.5/24", "192.168.99.1", "").unwrap_or_default(), ..new.clone() };
    let job = links::set_bond(&net(b), None, &nobody, Stopper::default());
    go(b, "a bond that leads nowhere", ended::FAILED, job);
    b.expect("nothing of it stays", same(b), net(b).connections);
    b.expect("the cards are connected as before", wait_for(60, || wired(b).len() == 3), net(b).devices);
    let job = links::set_bond(&net(b), None, &new, Stopper::default());
    go(b, "a bond", ended::DONE, job);
    let ready = |b: &Bench| kernel(b, "bond0", "slaves").split(' ').count() == 2 && (first.is_empty() || kernel(b, "bond0", "active_slave") == first);
    wait_for(30, || ready(b)); // the second card comes in a moment later
    let (mode, active, all) = (kernel(b, "bond0", "mode"), kernel(b, "bond0", "active_slave"), kernel(b, "bond0", "slaves"));
    b.expect(
        "the kernel has it",
        mode.starts_with(BACKUP) && (first.is_empty() || active == first) && all.split(' ').count() == 2,
        (&mode, &active, &all),
    );
    let here = net(b);
    let Some(was) = named(b, "Both") else { return b.expect("it is in the list", false, here.connections) };
    let mut shown = links::bond(&here, &was).unwrap_or_default();
    shown.cards.sort();
    let mut wanted = new.clone();
    wanted.cards.sort();
    b.expect("as it was set up", shown == wanted, (&shown, &wanted));
    b.expect("with an address", here.devices.iter().any(|d| d.name == "bond0" && !d.facts.is_empty()), &here.devices);
    let other = if &active == one { two } else { one };
    b.pc.run(["ip", "link", "set", &active, "down"]);
    b.expect("the other card takes over", wait_for(10, || &kernel(b, "bond0", "active_slave") == other), kernel(b, "bond0", "active_slave"));
    b.pc.run(["ip", "link", "set", &active, "up"]);
    let more = Bond { cards: vec![two.clone(), three.clone()], mode: "balance-alb".into(), first: String::new(), ..new };
    let job = links::set_bond(&here, Some(&was), &more, Stopper::default());
    go(b, "with other cards, and another way", ended::DONE, job);
    let (mode, all) = (kernel(b, "bond0", "mode"), kernel(b, "bond0", "slaves"));
    b.expect("the kernel does it", mode.starts_with("balance-alb") && all.contains(three.as_str()) && !all.contains(one.as_str()), (&mode, &all));
    // back to these when other cards don't work
    let Some(was) = named(b, "Both") else { return b.expect("it is still in the list", false, net(b).connections) };
    let bad = Bond { cards: vec![one.clone(), two.clone()], ip: nobody.ip.clone(), ..more.clone() };
    let job = links::set_bond(&net(b), Some(&was), &bad, Stopper::default());
    go(b, "other cards that lead nowhere", ended::FAILED, job);
    let cards = |b: &Bench| kernel(b, "bond0", "slaves").split(' ').map(String::from).collect::<std::collections::BTreeSet<_>>();
    b.expect("it has the old ones again", wait_for(30, || cards(b) == [two.clone(), three.clone()].into()), kernel(b, "bond0", "slaves"));
    let now = named(b, "Both");
    b.expect("and the old settings", now.as_ref().is_some_and(|now| now.on && now.settings == was.settings), (&now, &was));
    b.expect("the other card works alone again", wait_for(60, || wired(b).contains(one)), net(b).devices);
    // the other ways, one after the other
    for (mode, words) in links::modes().into_iter().filter(|(mode, _)| *mode != "balance-alb") {
        let Some(was) = named(b, "Both") else { return b.expect("it is still in the list", false, mode) };
        let job = links::set_bond(&net(b), Some(&was), &Bond { mode: mode.into(), ip: Ip::None, ..more.clone() }, Stopper::default());
        go(b, &words, ended::DONE, job);
        b.expect("the kernel does this one, too", kernel(b, "bond0", "mode").starts_with(mode), kernel(b, "bond0", "mode"));
    }
    let Some(was) = named(b, "Both") else { return b.expect("it is still in the list", false, ()) };
    let words = links::forget(&net(b), &was);
    let (code, said) = b.pc.run(std::iter::once("nmcli".to_string()).chain(words));
    b.expect("forgotten", code == 0 && same(b), (code, said, net(b).connections));
    b.expect("the cards work alone again", wait_for(60, || wired(b).len() == 3), net(b).devices);
}
