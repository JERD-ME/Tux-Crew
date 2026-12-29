// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The pages that use other programs, with the real ones: what of them is installed is tested.

use std::fs;

use crew::bluetooth;
use crew::copies::{self, Back, Backup, Gone, Place};
use crew::network::{self, Dns, Tls};
use crew::pc::{Pc, Stopper};
use crew::secret::Secret;
use crew::step::{Ended, Job, ended};
use crew::{clock, energy};

use crate::bench::{Bench, put, wait_for};

fn does(b: &Bench, work: Job) -> (i32, String) {
    let mut out = vec![];
    let code = work(&b.pc, &mut out).code;
    (code, out.join("\n"))
}

pub fn run(b: &mut Bench) {
    if b.pc.have("nmcli") {
        connections(b);
    }
    if b.pc.have("timedatectl") {
        time(b);
    }
    if b.pc.have("powertop") || b.pc.have("tlp") {
        power(b);
    }
    if b.pc.have("rsync") {
        there_and_back(b, "rsync");
    }
    if b.pc.have("rclone") {
        there_and_back(b, "rclone");
    }
    if b.pc.have("bluetoothctl") {
        blue(b);
    }
}

fn connections(b: &mut Bench) {
    // a user in front of the PC may do this, but the one of this test only has a session in the background
    b.root(
        "echo 'polkit.addRule(function(a) { if (a.id.indexOf(\"org.freedesktop.NetworkManager.\") == 0) return \"yes\"; });' \
         >/etc/polkit-1/rules.d/00-crew-test.rules; sleep 2",
    );
    let file = b.pc.home.join("My VPN 1.conf");
    let key = |c: char| format!("{}=", c.to_string().repeat(43));
    let text = format!(
        "[Interface]\nPrivateKey = {}\nAddress = 10.9.0.2/32\n[Peer]\nPublicKey = {}\nAllowedIPs = 10.9.0.0/24\nEndpoint = 192.0.2.9:51820\n",
        key('A'),
        key('B').replace("B=", "A=")
    );
    put(&file, text, 0o600);
    let done = does(b, network::import(file.clone()));
    b.expect("a VPN for WireGuard is added", done.0 == 0 && done.1.contains("MyVPN1 is in the list now"), &done);
    b.expect(
        "without a copy of its key left",
        fs::read_dir(b.pc.env_path("XDG_RUNTIME_DIR").unwrap_or("/tmp".into()))
            .is_ok_and(|d| !d.flatten().any(|f| f.file_name().to_string_lossy().starts_with("tux-crew-vpn"))),
        "",
    );
    b.sh(&["nmcli", "connection", "add", "type", "wifi", "con-name", "a: b", "ssid", "Café: 5G", "ifname", "*"]);
    let net = network::read(&b.pc);
    let all = net.as_ref().map(|n| n.connections.clone()).unwrap_or_default();
    let vpn = all.iter().find(|c| c.name == "MyVPN1").cloned().unwrap_or_default();
    let wifi = all.iter().find(|c| c.name == "a: b").cloned().unwrap_or_default();
    b.expect("both are in the list", vpn.vpn() && !vpn.on && wifi.wifi() && wifi.network() == "Café: 5G", &net);
    b.expect(
        "it isn't connected by itself",
        b.sh(&["nmcli", "-g", "connection.autoconnect", "connection", "show", "uuid", &vpn.uuid]).trim() == "no",
        "",
    );
    let dns = Dns { servers: network::PROVIDERS[0].1.iter().map(|s| s.to_string()).collect(), ask: Tls::Always };
    let done = does(b, network::set_dns(wifi.clone(), dns.clone()));
    let again = |b: &Bench| network::read(&b.pc).unwrap_or_default().connections.into_iter().find(|c| c.uuid == wifi.uuid).unwrap_or_default();
    b.expect("DNS is encrypted", done.0 == 0 && again(b).dns() == dns, (&done, again(b)));
    let done = does(b, network::set_dns(wifi.clone(), Dns::default()));
    b.expect("and isn't any more", done.0 == 0 && again(b).dns() == Dns::default(), (&done, again(b)));
    for how in ["random", "stable", "permanent", ""] {
        let done = does(b, network::set_address(wifi.clone(), how.into()));
        b.expect(&format!("the address: {how}"), done.0 == 0 && again(b).address() == how, (&done, again(b)));
    }
    let done = does(b, network::join("nowhere".into(), Secret::new("a secret"), true, Stopper::default()));
    b.expect("no network, no connection", done.0 != 0 && !done.1.contains("a secret"), &done);
    for c in [&vpn, &wifi] {
        let done = does(b, network::simple(&["connection", "delete", "uuid", &c.uuid], Stopper::default()));
        b.expect("forgotten", done.0 == 0, &done);
    }
    let _ = fs::remove_file(file);
}

fn time(b: &mut Bench) {
    let before = clock::read(&b.pc);
    b.expect("the clock can be changed", before.can && !before.zone.is_empty(), &before);
    let zones = clock::zones(&b.pc);
    b.expect("there are time zones", zones.iter().any(|(r, places)| r == "America" && places.iter().any(|p| p == "Chicago")), zones.len());
    let done = b.ask("time zone America/Chicago");
    b.expect("another time zone", done.0 == 0 && clock::read(&b.pc).zone == "America/Chicago", &done);
    let done = b.ask("time zone Moon/Base");
    b.expect("but none that isn't there", done.0 != 0, &done);
    if before.ntp.is_some() {
        for (word, on) in [("off", false), ("on", true)] {
            let done = b.ask(&format!("time ntp {word}"));
            b.expect(&format!("the network sets the clock: {word}"), done.0 == 0 && wait_for(10, || clock::read(&b.pc).ntp == Some(on)), &done);
        }
    }
    b.ask(&format!("time zone {}", before.zone));
    b.expect("the servers can be read", clock::sources(&b.pc).iter().all(|s| !s.name.is_empty()), clock::sources(&b.pc));
}

fn power(b: &mut Bench) {
    if b.pc.have("powertop") {
        let (code, lines) = b.ask(energy::LOOK);
        let found = energy::measured(&lines);
        b.expect("powertop measures", code == 0 && !found.consumers.is_empty() && !found.settings.is_empty(), (code, &lines));
    }
    if b.pc.have("tlp") {
        let done = b.ask("tlp bat");
        b.expect("TLP takes the settings for the battery", done.0 == 0, &done);
        b.expect("TLP says so", energy::tlp(&b.pc).is_some_and(|t| t.mode.contains("battery") || t.mode.contains("BAT")), energy::tlp(&b.pc));
        let done = b.ask("tlp start");
        b.expect("TLP chooses again", done.0 == 0, &done);
    }
    b.expect("what keeps it awake can be read", energy::awake(&b.pc).is_some_and(|all| all.iter().all(|a| !a.who.is_empty())), energy::awake(&b.pc));
    let done = b.ask("look-drives");
    b.expect("LVM and RAID can be read", done.0 == 0, &done);
}

fn blue(b: &mut Bench) {
    let (this, helper) = (std::env::current_exe().expect("this program"), std::env::var("HELPER").expect("the admin helper"));
    b.root(&format!(
        "systemctl reset-failed crew-bluez 2>/dev/null; systemd-run -q --unit crew-bluez --setenv=HELPER={helper} {} bluez",
        this.display()
    ));
    let there = wait_for(15, || bluetooth::radio(&b.pc).is_some());
    let radio = bluetooth::radio(&b.pc).unwrap_or_default();
    b.expect(
        "the adapter",
        there && radio.on && radio.devices.iter().map(|d| &*d.name).eq(["Head: phones"]) && radio.devices[0].battery == Some(80),
        &radio,
    );
    let done = does(b, bluetooth::search(Stopper::default()));
    let radio = bluetooth::radio(&b.pc).unwrap_or_default();
    b.expect("found nearby", done.0 == 0 && radio.devices.len() == 3, (&done, &radio));
    let named = |name: &str| radio.devices.iter().find(|d| d.name.contains(name)).cloned().unwrap_or_default();
    let done = does(b, bluetooth::pair(named("Keyboard"), Stopper::default()));
    b.expect("a keyboard is paired with a code", done.0 == 0 && done.1.contains("press Enter there: 004711"), &done);
    let now = bluetooth::radio(&b.pc).unwrap_or_default();
    b.expect("and trusted", now.devices.iter().any(|d| d.name.contains("Keyboard") && d.paired && d.trusted && d.connected), &now);
    let done = does(b, bluetooth::pair(named("Broken"), Stopper::default()));
    b.expect("another one refuses", done.0 != 0 && !done.1.is_empty(), &done);
    let phones = named("phones").address;
    for (what, work, on) in
        [("connected", bluetooth::connect(phones.clone(), Stopper::default()), true), ("disconnected", bluetooth::disconnect(phones.clone()), false)]
    {
        let done = does(b, work);
        let now = bluetooth::radio(&b.pc).unwrap_or_default();
        b.expect(what, done.0 == 0 && now.devices.iter().any(|d| d.address == phones && d.connected == on), (&done, &now));
    }
    let done = does(b, bluetooth::forget(phones.clone()));
    b.expect("forgotten", done.0 == 0 && !bluetooth::radio(&b.pc).unwrap_or_default().devices.iter().any(|d| d.address == phones), &done);
    let done = does(b, bluetooth::switch(false));
    b.expect("off", done.0 == 0 && bluetooth::radio(&b.pc).is_some_and(|r| !r.on), &done);
    b.root("systemctl stop crew-bluez");
}

fn make(file: &std::path::Path, text: &str, mode: u32) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    put(file, text, mode);
}

/// A folder with all kinds of names, a copy of it, changes, and the way back. Another computer is this one, behind a program called ssh.
fn there_and_back(b: &mut Bench, tool: &str) {
    let top = b.pc.home.join(format!("copies {tool}"));
    let from = top.join("My 'files'");
    let names = ["a", "sub/-b", "sub/é x", "sub/a|b {1}", "sub/line\nbreak", "deep/er/c", ".cache/x", "big.iso"];
    names.iter().for_each(|name| make(&from.join(name), "one", 0o640));
    let _ = std::os::unix::fs::symlink("nowhere", from.join("link"));
    let bin = top.join("bin");
    make(
        &bin.join("ssh"),
        "#!/bin/sh\nwhile [ \"$1\" = -o ] || [ \"$1\" = -l ]; do shift 2; done\n[ \"$1\" = nas ] && shift || exit 255\nexec sh -c \"$*\"\n",
        0o755,
    );
    let mut path = bin.clone().into_os_string();
    path.push(":/usr/bin:/bin");
    let pc = b.pc.clone().with_env("PATH", path);
    b.sh(&["rclone", "config", "create", "crewtest", "alias", &format!("remote={}", top.join("cloud").display())]);
    let there = top.join(if tool == "rsync" { "drive" } else { "cloud/pc" });
    let mut places = vec![];
    if tool == "rsync" {
        fs::create_dir_all(&there).unwrap();
        places.push(Place::Folder(there.clone()));
        places.push(Place::Computer("me@nas".into(), there.to_string_lossy().into_owned()));
    } else {
        fs::create_dir_all(top.join("cloud")).unwrap();
        places.push(Place::Cloud("crewtest".into(), "pc".into()));
        b.expect("rclone's storage is in the list", copies::storages(&pc).contains(&"crewtest".to_string()), copies::storages(&pc));
    }
    for (n, to) in places.into_iter().enumerate() {
        let what = format!("{tool} {}: ", n + 1);
        let copy = there.join("My 'files'");
        let _ = fs::remove_dir_all(&copy);
        let _ = fs::remove_dir_all(there.join("My 'files', older versions"));
        names.iter().for_each(|name| make(&from.join(name), "one", 0o640));
        let _ = fs::remove_file(from.join("new"));
        let one = Backup {
            id: format!("{tool}{n}"),
            name: format!("{tool}{n}"),
            from: from.clone(),
            to,
            gone: Gone::Kept,
            skip: vec!["*.iso".into(), ".cache/".into()],
            no_caches: true,
            last: None,
            good: None,
            marked: false,
            through: false,
            clean: false,
            inside: vec![],
        };
        b.expect(
            &(what.clone() + "nothing is wrong with it"),
            one.problem(&[], None).is_none() && copies::put(&pc, one.clone()).is_ok(),
            one.problem(&[], None),
        );
        let mut test = |words: &str, good: bool, more: &dyn std::fmt::Debug| b.expect(&(what.clone() + words), good, more);
        let plan = |b: &Backup| copies::plan(&pc, b, &Stopper::default()).unwrap_or_default();
        let first = plan(&one);
        test("the plan has every file", (first.new, first.changed, first.gone) == (7, 0, 0) && !copy.exists(), &first);
        let go = |b: &Backup| {
            let mut out: Vec<String> = vec![];
            (copies::run(&pc, b, &plan(b), None, &mut out, &Stopper::default()), out)
        };
        let good = |end: &(Ended, Vec<String>)| end.0.code == ended::DONE;
        let done = go(&one);
        let same = |pc: &Pc, a: &std::path::Path, b: &std::path::Path| {
            pc.run([a.as_os_str(), b.as_os_str()].iter().fold(
                vec!["diff".into(), "-r".into(), "--no-dereference".into(), "-x".into(), "big.iso".into(), "-x".into(), ".cache".into()],
                |mut all: Vec<std::ffi::OsString>, w| {
                    all.push((*w).into());
                    all
                },
            ))
        };
        let left = [copy.join("big.iso"), copy.join(".cache")].iter().any(|p| p.exists());
        let all_there = same(&pc, &from, &copy).0 == 0;
        test("everything is there, but not what is left out", good(&done) && !left && all_there, &(&done, same(&pc, &from, &copy)));
        test("nothing is left to do", plan(&one).nothing(), &plan(&one));

        make(&from.join("a"), "two, longer", 0o640);
        fs::remove_file(from.join("sub/é x")).unwrap();
        fs::remove_file(from.join("sub/line\nbreak")).unwrap();
        make(&from.join("new"), "new", 0o640);
        let stays = Backup { gone: Gone::Stays, ..one.clone() };
        test("a plan that deletes nothing", plan(&stays).gone == 0, &plan(&stays));
        let next = plan(&one);
        test("the plan of the changes", (next.new, next.changed, next.gone) == (1, 1, 2), &next);
        let done = go(&one);
        let older: Vec<_> =
            fs::read_dir(there.join("My 'files', older versions")).map(|d| d.flatten().map(|f| f.path()).collect()).unwrap_or_default();
        let kept = older.first().is_some_and(|day| {
            fs::read_to_string(day.join("a")).is_ok_and(|t| t == "one") && day.join("sub/é x").exists() && day.join("sub/line\nbreak").exists()
        });
        test("the older versions are kept", good(&done) && older.len() == 1 && kept && !copy.join("sub/é x").exists(), &(&done, &older));

        let back = |how: Back| {
            let mut out: Vec<String> = vec![];
            (copies::restore(&pc, &one, how, &copies::new_folder(&pc, &one, how), &mut out, &Stopper::default()), out)
        };
        let done = back(Back::Beside);
        let new = |word: &str| {
            fs::read_dir(&pc.home).unwrap().flatten().map(|f| f.path()).find(|p| p.to_string_lossy().contains(&format!("My 'files', {word}")))
        };
        let folder = new("restored").unwrap_or_default();
        test("it comes back into a new folder", good(&done) && same(&pc, &from, &folder).0 == 0, &(&done, same(&pc, &from, &folder)));
        make(&from.join("a"), "three", 0o640);
        fs::remove_file(from.join("new")).unwrap();
        let done = back(Back::Missing);
        let text = |name: &str| fs::read_to_string(from.join(name)).unwrap_or_default();
        test("only what is missing comes back", good(&done) && text("a") == "three" && text("new") == "new", &done);
        let done = back(Back::Replace);
        let aside = new("replaced").unwrap_or_default();
        let kept = fs::read_to_string(aside.join("a")).unwrap_or_default();
        test("everything comes back, and what was here is kept", good(&done) && text("a") == "two, longer" && kept == "three", &(&done, &kept));
        test("what isn't in the backup stays", from.join("big.iso").exists(), &"");
        for folder in [folder, aside] {
            let _ = fs::remove_dir_all(folder);
        }

        make(&from.join("a"), "four", 0o640);
        let exact = Backup { gone: Gone::Follows, ..one.clone() };
        fs::remove_file(from.join("new")).unwrap();
        let done = go(&exact);
        let days = fs::read_dir(there.join("My 'files', older versions")).map_or(0, |d| d.count());
        test("an exact copy keeps nothing", good(&done) && !copy.join("new").exists() && days == 1, &(&done, days));
        if let Place::Computer(..) = one.to {
            let wrong = Backup { to: Place::Computer("me@other".into(), "x".into()), ..one.clone() };
            let why = copies::plan(&pc, &wrong, &Stopper::default());
            test("a computer that doesn't let us in", why.as_ref().is_err_and(|why| why.contains("ssh-copy-id")), &why);
        }
    }
    let _ = fs::remove_dir_all(&top);
}
