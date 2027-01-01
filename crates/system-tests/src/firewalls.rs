// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Firewall with the real ufw, firewalld, nftables and iptables: each rule is made by the admin helper, read by the app, and tried with a
//! connection from another network. For a system with systemd and a network of its own. The words say which of them it has. Without words: all.

use std::fs::File;
use std::net::TcpListener;
use std::time::{Duration, Instant};

use crew::admin::Admin;
use crew::firewall::{
    self, About, Family, Forward, Kept, Kind, Look, Protocol, Rule, Target, Verdict, Way, Wish, Written, base64_word, save, turn_on,
};
use crew::step::ended;
use nix::sched::{CloneFlags, setns};

use crate::bench::{Bench, wait_for};

const HERE: &str = "10.99.0.1";
const THERE: &str = "10.99.0.2";
/// The same for IPv6, where the kernel has that.
const HERE_6: &str = "fd99::1";
const THERE_6: &str = "fd99::2";
const PORT: &str = "8099";
const BASE: Wish = Wish { verdict: Verdict::Allow, way: Way::In, about: About::Ports(PORT, Protocol::Tcp), who: "", card: "", kept: true };

fn look(b: &Bench) -> Look {
    firewall::read(&b.ask(firewall::LOOK).1)
}

/// Another PC gets through to this port.
fn comes_in(b: &Bench, address: &str, port: &str) -> bool {
    let connect = format!("exec 3<>/dev/tcp/{address}/{port}");
    b.pc.run_for(5.0, ["ip", "netns", "exec", "peer", "timeout", "1", "bash", "-c", &connect]).0 == 0
}

fn has_six(b: &Bench) -> bool {
    b.pc.exists("/proc/sys/net/ipv6")
}

/// Waits for connections in the network of the other PC. A socket stays in the network where it was made.
fn waits_there(address: &'static str) -> TcpListener {
    let made = std::thread::spawn(move || {
        setns(File::open("/run/netns/peer").expect("the other network"), CloneFlags::CLONE_NEWNET).expect("the other network");
        TcpListener::bind(address).expect("a port there")
    });
    made.join().expect("a port there")
}

fn goes_out(b: &Bench) -> bool {
    b.pc.run_for(5.0, ["timeout", "1", "bash", "-c", &format!("exec 3<>/dev/tcp/{THERE}/8098")]).0 == 0
}

fn does(b: &mut Bench, what: &str, action: &str) {
    let (code, lines) = b.ask(action);
    b.expect(what, code == ended::DONE, (action, code, lines));
}

fn wish(b: &mut Bench, what: &str, wish: Wish) {
    let look = look(b);
    match wish.ask(&look) {
        Ok(asked) if look.kind.list().is_some() => tried(b, what, &asked.action, true),
        Ok(asked) => does(b, what, &asked.action),
        Err(why) => b.expect(what, false, why),
    }
}

/// The first rule that the page shows like this. Zones that nothing uses have some of their own.
fn find(look: &Look, what: &str) -> Option<Rule> {
    let used = |r: &&Rule| look.zones.is_empty() || look.zones.iter().any(|z| z.used && z.name == r.place);
    look.rules.iter().filter(used).find(|r| r.what == what).cloned()
}

/// Takes the rule away that the page shows like this.
fn gone(b: &mut Bench, what: &str) {
    let found = find(&look(b), what);
    match found.as_ref().and_then(|r| r.remove.clone()) {
        Some(remove) if found.is_some_and(|r| r.mine.is_some()) => tried(b, &format!("without {what}"), &remove, true),
        Some(remove) => does(b, &format!("without {what}"), &remove),
        None => b.expect(&format!("the rule {what} is there"), false, look(b).rules),
    }
    let left = find(&look(b), what);
    b.expect(&format!("{what} is gone"), left.is_none(), left);
}

pub fn run(b: &mut Bench) {
    b.sh(&["ip", "netns", "add", "peer"]);
    b.sh(&["ip", "link", "add", "wlp0s20f3", "type", "veth", "peer", "name", "crew1", "netns", "peer"]);
    b.sh(&["ip", "addr", "add", &format!("{HERE}/24"), "dev", "wlp0s20f3"]);
    b.sh(&["ip", "link", "set", "wlp0s20f3", "up"]);
    let inside = format!("ip link set lo up; ip addr add {THERE}/24 dev crew1; ip link set crew1 up; ip route add default via {HERE}");
    b.sh(&["ip", "netns", "exec", "peer", "sh", "-c", &inside]);
    let _here = TcpListener::bind(format!("0.0.0.0:{PORT}")).expect("a port");
    let _other = TcpListener::bind("0.0.0.0:8097").expect("a port");
    let _there = waits_there("0.0.0.0:8098");
    let _here_6 = has_six(b).then(|| {
        b.sh(&["ip", "-6", "addr", "add", &format!("{HERE_6}/64"), "dev", "wlp0s20f3", "nodad"]);
        b.sh(&["ip", "netns", "exec", "peer", "ip", "-6", "addr", "add", &format!("{THERE_6}/64"), "dev", "crew1", "nodad"]);
        TcpListener::bind(format!("[{HERE_6}]:{PORT}")).expect("a port")
    });
    let ready = wait_for(10, || comes_in(b, HERE, PORT) && goes_out(b));
    b.expect("both ways are open without a firewall", ready, b.sh(&["ip", "-br", "addr"]));
    let parts: [(&str, fn(&mut Bench)); 4] = [("ufw", ufw), ("firewalld", firewalld), ("nftables", nftables), ("iptables", iptables)];
    let wanted = b.words.clone();
    for (n, (name, part)) in parts.into_iter().enumerate().filter(|(_, (name, _))| wanted.is_empty() || wanted.iter().any(|w| w == name)) {
        println!("---- {name}");
        // the app takes the first one that is there
        for (at, program) in ["/usr/sbin/ufw", "/usr/bin/firewall-cmd"].into_iter().enumerate() {
            let away = format!("{program}.away");
            let _ = if at < n { std::fs::rename(program, away) } else { std::fs::rename(away, program) };
        }
        part(b);
    }
    b.sh(&["ip", "link", "del", "wlp0s20f3"]); // at once. With the namespace alone, it can still be there when the next test begins
    b.sh(&["ip", "netns", "del", "peer"]);
}

fn ufw(b: &mut Bench) {
    let begin = look(b);
    b.expect("ufw is the one with settings", (begin.kind, begin.on) == (Kind::Ufw, false), &begin);
    let app = "[Crew Test]\ntitle=A test\ndescription=A test\nports=8099/tcp\n";
    b.pc.put("/etc/ufw/applications.d/crew-test", app);
    does(b, "ufw: on", "firewall-on");
    let now = look(b);
    b.expect("ufw: it is on, and what it does with all else", now.on && now.usual.len() == 3 && !now.log.is_empty(), &now);
    b.expect("ufw: all is shut", !comes_in(b, HERE, PORT) && goes_out(b), &now);
    wish(b, "ufw: a port is opened", BASE);
    let rule = find(&look(b), "8099/tcp");
    b.expect("ufw: the rule is shown once", rule.is_some() && look(b).rules.len() == 1, look(b).rules);
    b.expect("ufw: it counts", comes_in(b, HERE, PORT) && !comes_in(b, HERE, "8097"), ());
    wish(b, "ufw: an address is blocked", Wish { verdict: Verdict::Deny, about: About::Everything, who: THERE, ..BASE });
    b.expect("ufw: in front of what lets it in", !comes_in(b, HERE, PORT), b.sh(&["ufw", "status", "numbered"]));
    gone(b, "Everything");
    b.expect("ufw: open again", comes_in(b, HERE, PORT), ());
    wish(b, "ufw: what is open is blocked", Wish { verdict: Verdict::Deny, ..BASE });
    b.expect("ufw: it is shut", !comes_in(b, HERE, PORT) && look(b).rules.len() == 1, look(b).rules);
    wish(b, "ufw: one address may come in all the same", Wish { who: THERE, ..BASE });
    b.expect("ufw: it does", comes_in(b, HERE, PORT) && look(b).rules.len() == 2, look(b).rules);
    let from = look(b).rules.into_iter().find(|r| r.who.as_deref() == Some(THERE)).and_then(|r| r.remove).unwrap_or_default();
    does(b, "ufw: without that address", &from);
    wish(b, "ufw: what is blocked is opened", BASE);
    b.expect("ufw: open for everybody", comes_in(b, HERE, PORT) && look(b).rules.len() == 1, look(b).rules);
    gone(b, "8099/tcp");
    b.sh(&["ufw", "allow", "8099"]);
    wish(b, "ufw: not too often, though a rule lets it in", Wish { verdict: Verdict::Limit, ..BASE });
    let many = (0..9).filter(|_| comes_in(b, HERE, PORT)).count();
    b.expect("ufw: that counts, too", (1..9).contains(&many), many);
    gone(b, "8099/tcp");
    b.sh(&["ufw", "--force", "delete", "allow", "8099"]);
    wish(b, "ufw: not too often, on one card", Wish { verdict: Verdict::Limit, card: "wlp0s20f3", ..BASE });
    let many = (0..9).filter(|_| comes_in(b, HERE, PORT)).count();
    b.expect("ufw: a few come in, and then no more", (1..9).contains(&many), many);
    gone(b, "8099/tcp on wlp0s20f3");
    wish(b, "ufw: a program by its name", Wish { about: About::Named("Crew Test"), ..BASE });
    b.expect("ufw: its port is open", comes_in(b, HERE, PORT), look(b).rules);
    gone(b, "Crew Test");
    wish(b, "ufw: refused on the way out", Wish { verdict: Verdict::Reject, way: Way::Out, about: About::Ports("8098", Protocol::Tcp), ..BASE });
    b.expect("ufw: it can't go out", !goes_out(b) && look(b).rules[0].how.unwrap().1 == Way::Out, look(b).rules);
    gone(b, "8098/tcp");
    let now = look(b);
    let usual = firewall::usual(&now, &[(Way::In, Verdict::Allow), (Way::Out, Verdict::Reject)], "off").unwrap_or_default();
    does(b, "ufw: all else", &usual);
    let new = look(b);
    let is = |way, verdict| new.usual.iter().any(|u| (u.way, u.verdict) == (way, verdict));
    b.expect("ufw: it is shown", is(Way::In, Verdict::Allow) && is(Way::Out, Verdict::Reject) && new.log == "off", &new);
    b.expect("ufw: it counts, too", comes_in(b, HERE, PORT) && !goes_out(b), ());
    does(b, "ufw: as before", "firewall usual in=deny out=allow log=low");
    does(b, "ufw: off", firewall::OFF);
    b.expect("ufw: open", !look(b).on && comes_in(b, HERE, PORT), look(b));
}

fn firewalld(b: &mut Bench) {
    b.expect("without ufw it is firewalld", look(b).kind == Kind::Firewalld, look(b));
    does(b, "firewalld: on", "firewall-on");
    let now = look(b);
    let home = now.zones.iter().find(|z| z.name == now.zone);
    b.expect(
        "firewalld: its zones and services",
        now.on && home.is_some_and(|z| z.used && z.built_in) && now.names.iter().any(|n| n == "samba"),
        &now,
    );
    b.expect("firewalld: only the zone in use is marked", now.zones.iter().filter(|z| z.used).count() == 1 && !now.is_loose(), &now.zones);
    b.expect("firewalld: all is shut", !comes_in(b, HERE, PORT) && goes_out(b), ());
    wish(b, "firewalld: a port is opened for now", Wish { kept: false, ..BASE });
    b.expect("firewalld: it counts", comes_in(b, HERE, PORT), ());
    b.expect(
        "firewalld: it is marked as not kept",
        find(&look(b), "8099/tcp").is_some_and(|r| r.kept == Kept::Now) && look(b).is_loose(),
        look(b).rules,
    );
    does(b, "firewalld: take it back", firewall::FORGET);
    b.expect("firewalld: shut again", !comes_in(b, HERE, PORT) && !look(b).is_loose(), look(b).rules);
    wish(b, "firewalld: once more for now", Wish { kept: false, ..BASE });
    does(b, "firewalld: keep it", firewall::KEEP);
    b.expect("firewalld: it is kept", find(&look(b), "8099/tcp").is_some_and(|r| r.kept == Kept::Always), look(b).rules);
    wish(b, "firewalld: an address is blocked", Wish { verdict: Verdict::Deny, about: About::Everything, who: THERE, ..BASE });
    b.expect("firewalld: whatever else is let in", !comes_in(b, HERE, PORT), look(b).rules);
    gone(b, "Everything");
    b.expect("firewalld: open again", comes_in(b, HERE, PORT), ());
    wish(b, "firewalld: not too often", Wish { verdict: Verdict::Limit, ..BASE });
    let rules: Vec<_> = look(b).rules.into_iter().filter(|r| r.what == "8099/tcp").collect();
    b.expect("firewalld: the plain rule is gone", rules.len() == 1 && rules[0].how.unwrap().0 == Verdict::Limit, &rules);
    let many = (0..12).filter(|_| comes_in(b, HERE, PORT)).count();
    b.expect("firewalld: a few come in, and then no more", (1..12).contains(&many), many);
    gone(b, "8099/tcp");
    wish(b, "firewalld: a service, and only from one network", Wish { about: About::Named("samba"), who: "10.99.0.0/24", card: &now.zone, ..BASE });
    gone(b, "samba");
    let forward = Forward { zone: &now.zone, port: "80", protocol: Protocol::Tcp, to_port: PORT, to: "", kept: true };
    does(b, "firewalld: a port goes on to another one", &forward.ask().unwrap());
    b.expect("firewalld: it gets there", comes_in(b, HERE, "80"), look(b).rules);
    let passed = look(b).rules.iter().find(|r| r.what.starts_with("Passed on")).map_or(String::new(), |r| r.what.clone());
    gone(b, &passed);
    does(
        b,
        "firewalld: a rule of one's own",
        &firewall::rich(&now.zone, "rule port port=\"8099\" protocol=\"tcp\" log prefix=\"x\" accept", true).unwrap(),
    );
    b.expect("firewalld: that one counts, too", comes_in(b, HERE, PORT), look(b).rules);
    let own = look(b).rules.iter().find(|r| r.what.contains("prefix")).map_or(String::new(), |r| r.what.clone());
    gone(b, &own);
    zones(b, &now.zone);
    does(b, "firewalld: off", firewall::OFF);
    b.expect("firewalld: open", !look(b).on && comes_in(b, HERE, PORT), look(b).kind);
    if b.pc.have("fail2ban-client") {
        with_fail2ban(b);
    }
}

/// fail2ban blocks with rules of firewalld that only count for now. firewalld forgets them when it loads its rules, and stopping it stops both.
fn with_fail2ban(b: &mut Bench) {
    b.pc.put("/etc/fail2ban/jail.d/crew-test.local", "[sshd]\nenabled = true\nbackend = systemd\nport = 8099\nbantime = 1h\n");
    b.sh(&["systemctl", "enable", "fail2ban"]);
    does(b, "fail2ban: firewalld on", "firewall-on");
    let runs = |b: &Bench| b.pc.run_for(5.0, ["fail2ban-client", "ping"]).0 == 0;
    b.expect("fail2ban: it comes with firewalld", wait_for(20, || runs(b)), b.sh(&["systemctl", "status", "fail2ban"]));
    wish(b, "fail2ban: a port is opened", BASE);
    b.expect("fail2ban: it counts", comes_in(b, HERE, PORT), ());
    does(b, "fail2ban: an address is blocked", &format!("bans fail2ban block sshd {THERE}"));
    let blocked = |b: &Bench| wait_for(10, || !comes_in(b, HERE, PORT));
    b.expect("fail2ban: it is kept out", blocked(b), b.sh(&["firewall-cmd", "--list-all"]));
    b.expect("fail2ban: that is nothing to keep", !look(b).is_loose(), look(b).rules);
    wish(b, "fail2ban: a port for now", Wish { about: About::Ports("8097", Protocol::Tcp), kept: false, ..BASE });
    b.expect("fail2ban: that one could be kept", look(b).is_loose(), look(b).rules);
    does(b, "fail2ban: it is kept", firewall::KEEP);
    let kept = b.sh(&["firewall-cmd", "--permanent", "--list-all"]);
    b.expect("fail2ban: but not the block", kept.contains("8097/tcp") && !kept.contains(THERE), kept);
    wish(b, "fail2ban: another one for now", Wish { about: About::Ports("8096", Protocol::Tcp), kept: false, ..BASE });
    does(b, "fail2ban: firewalld loads its rules", firewall::FORGET);
    b.expect("fail2ban: the block is there again", blocked(b), b.sh(&["firewall-cmd", "--list-all"]));
    does(b, "fail2ban: firewalld off", firewall::OFF);
    b.expect("fail2ban: both are off", !look(b).on && !runs(b), b.sh(&["systemctl", "status", "fail2ban"]));
    does(b, "fail2ban: firewalld on again", "firewall-on");
    b.expect("fail2ban: and it blocks again", wait_for(20, || runs(b)) && blocked(b), b.sh(&["firewall-cmd", "--list-all"]));
    does(b, "fail2ban: the address may come in again", &format!("bans fail2ban free {THERE}"));
    b.expect("fail2ban: it does", wait_for(10, || comes_in(b, HERE, PORT)), b.sh(&["firewall-cmd", "--list-all"]));
    for what in ["8099/tcp", "8097/tcp"] {
        gone(b, what);
    }
    does(b, "fail2ban: all off", firewall::OFF);
}

fn zones(b: &mut Bench, first: &str) {
    does(b, "firewalld: a new zone", &firewall::new_zone(&look(b), "crewzone").unwrap());
    let zone = |b: &Bench| look(b).zones.into_iter().find(|z| z.name == "crewzone").unwrap_or_default();
    b.expect("firewalld: it is there, and nothing uses it", !zone(b).used && !zone(b).built_in && zone(b).delete().is_some(), zone(b));
    does(b, "firewalld: it lets all in", &zone(b).change(Target::Accept));
    does(b, "firewalld: a network goes into it", &firewall::source("crewzone", "10.99.0.0/24").unwrap());
    b.expect("firewalld: that counts", zone(b).target == Target::Accept && zone(b).used && comes_in(b, HERE, PORT), zone(b));
    let out = zone(b).without("10.99.0.0/24").unwrap();
    does(b, "firewalld: the network goes out of it", &out);
    b.expect("firewalld: shut", !comes_in(b, HERE, PORT) && zone(b).networks.is_empty(), zone(b));
    does(b, "firewalld: a network card goes into it", &firewall::card("crewzone", "wlp0s20f3"));
    b.expect("firewalld: open through the card", zone(b).cards == ["wlp0s20f3"] && comes_in(b, HERE, PORT), zone(b));
    does(b, "firewalld: the card goes back", &firewall::card(first, "wlp0s20f3"));
    does(b, "firewalld: another zone for all, and the log", &firewall::main_zone(&look(b), "crewzone", "unicast").unwrap());
    let now = look(b);
    b.expect("firewalld: both are shown", now.zone == "crewzone" && now.log == "unicast", (&now.zone, &now.log));
    does(b, "firewalld: back again", &firewall::main_zone(&now, first, "off").unwrap());
    let delete = zone(b).delete().unwrap_or_default();
    does(b, "firewalld: the zone goes", &delete);
    b.expect("firewalld: it is gone", look(b).zones.iter().all(|z| z.name != "crewzone"), ());
}

// ---------- nftables ----------

/// Lists what a step would change, does it, and answers in time. stay: the new rules are to stay.
fn tried(b: &mut Bench, what: &str, action: &str, stay: bool) {
    let (code, lines) = b.ask(&format!("preview-{action}"));
    if code != ended::DONE || lines.is_empty() {
        return b.expect(what, false, (action, code, lines));
    }
    let helper = b.helper.clone();
    let mut said: Vec<String> = vec![];
    let mut asked = false;
    let end = helper.act(&b.pc, action, &mut said, &mut |word, _| {
        if word == "TRIAL" {
            asked = true;
            if stay { helper.stay() } else { helper.cancel() }
        }
    });
    let wanted = if stay { ended::DONE } else { ended::STOPPED };
    b.expect(what, end.as_ref().is_ok_and(|code| *code == wanted) && asked, (action, end, said, lines));
}

/// Lists what goes, and turns it off.
fn off(b: &mut Bench, what: &str) {
    let (code, lines) = b.ask(&format!("preview-{}", firewall::OFF));
    b.expect(&format!("{what}: what goes is listed first"), code == ended::DONE && lines.iter().any(|line| line.starts_with("- ")), &lines);
    does(b, what, firewall::OFF);
}

/// A rule of one's own, as the page asks for it.
fn own(place: &str, first: bool, rule: &str, kind: Kind) -> String {
    Written { place, family: Family::Both, first, rule, kept: true }.ask(kind).unwrap_or_default()
}

fn nftables(b: &mut Bench) {
    let nft_on = turn_on(Kind::Nft).unwrap_or_default();
    // the table of another program. It has to stay as it is through all of this
    b.sh(&["nft", "add table ip docker-bridges; add chain ip docker-bridges x; add rule ip docker-bridges x drop"]);
    let theirs = |b: &Bench| look(b).others.iter().find(|o| o.name == "ip docker-bridges").map(|o| o.text.clone());
    b.expect("without both it is nftables", (look(b).kind, look(b).on) == (Kind::Nft, false), look(b));
    let before = b.sh(&["cat", "/etc/nftables.conf"]);
    b.sh(&["sh", "-c", "printf '#!/usr/sbin/nft -f\\nflush ruleset\\n' >/etc/nftables.conf"]); // nothing yet: the app has rules to begin with
    tried(b, "nftables: on, but not wanted", &nft_on, false);
    b.expect("nftables: nothing is left of it", !look(b).on && comes_in(b, HERE, PORT) && theirs(b).is_some(), look(b));
    tried(b, "nftables: on", &nft_on, true);
    let now = look(b);
    b.expect("nftables: at work, loaded at the start and the same as the file", now.on && now.start.on && now.start.same && !now.is_loose(), &now);
    b.expect("nftables: the rules in words", now.rules.iter().filter(|r| r.how.is_some()).count() >= 4, &now.rules);
    b.expect("nftables: all is shut", !comes_in(b, HERE, PORT) && goes_out(b), ());
    wish(b, "nftables: a port is opened", BASE);
    b.expect("nftables: it counts and is kept", comes_in(b, HERE, PORT) && look(b).start.same && find(&look(b), "8099/tcp").is_some(), look(b));
    wish(b, "nftables: an address is blocked", Wish { verdict: Verdict::Deny, about: About::Everything, who: THERE, ..BASE });
    b.expect("nftables: in front of what lets it in", !comes_in(b, HERE, PORT), look(b).rules);
    let blocks = look(b).rules.into_iter().find(|r| r.who.as_deref() == Some(THERE));
    match blocks.and_then(|r| Some((r.mine?, r.remove?))) {
        Some((mine, remove)) => {
            tried(b, "nftables: that rule moves down", &mine.down.unwrap_or_default(), true);
            b.expect("nftables: the number in the page is out of date", b.ask(&format!("preview-{remove}")).0 != ended::DONE, &remove);
        }
        None => b.expect("nftables: the block is shown", false, look(b).rules),
    }
    let again = look(b).rules.into_iter().find(|r| r.who.as_deref() == Some(THERE)).and_then(|r| r.remove).unwrap_or_default();
    tried(b, "nftables: without the block", &again, true);
    b.expect("nftables: open again", comes_in(b, HERE, PORT), look(b).rules);
    let mine = find(&look(b), "8099/tcp").and_then(|r| r.mine).unwrap_or_default();
    tried(b, "nftables: another port in that rule, not wanted", &mine.replace(Kind::Nft, "tcp dport 8097 accept").unwrap(), false);
    b.expect("nftables: the old one is back", comes_in(b, HERE, PORT) && !comes_in(b, HERE, "8097") && look(b).start.same, look(b).rules);
    gone(b, "8099/tcp");
    wish(b, "nftables: not too often", Wish { verdict: Verdict::Limit, card: "wlp0s20f3", kept: false, ..BASE });
    b.expect("nftables: only for now", look(b).is_loose(), look(b).start);
    let many = (0..12).filter(|_| comes_in(b, HERE, PORT)).count();
    b.expect("nftables: a few come in, and then no more", (1..12).contains(&many), many);
    let (code, _) = b.ask(&format!("preview-{}", save(Kind::Nft)));
    does(b, "nftables: keep it", &save(Kind::Nft));
    b.expect("nftables: it is kept", code == ended::DONE && look(b).start.same, look(b).start);
    let usual = firewall::usual(&look(b), &[(Way::Out, Verdict::Deny)], "").unwrap_or_default();
    tried(b, "nftables: nothing goes out, for now", &format!("{usual} now"), true);
    let place = look(b).chains.first().cloned().unwrap_or_default();
    let lets_in = Written { place: &place, family: Family::Both, first: true, rule: "tcp dport 8099 accept", kept: false };
    tried(b, "nftables: a rule for now", &lets_in.ask(Kind::Nft).unwrap_or_default(), true);
    // the rule for the answers came with it
    b.expect("nftables: that counts, but not for the answers of this PC", !goes_out(b) && comes_in(b, HERE, PORT), look(b).usual);
    tried(b, "nftables: all goes out again", "firewall usual out=allow now", true);
    let oldest = look(b).start.copies.last().map(|(name, _)| name.clone()).unwrap_or_default();
    tried(b, "nftables: a rule of one's own", &own(&place, true, "tcp dport 8099 accept comment \"mine\"", Kind::Nft), true);
    b.expect("nftables: it stands first, with its comment", look(b).rules[0].note == "mine" && comes_in(b, HERE, PORT), look(b).rules);
    b.expect(
        "nftables: what nft doesn't know is refused before it happens",
        b.ask(&format!("preview-{}", own(&place, true, "nonsense 5", Kind::Nft))).0 == ended::FAILED,
        (),
    );
    no_answer(b, &own(&place, true, "tcp dport 8099 drop", Kind::Nft), &[]);
    tried(b, "nftables: back to the first file", &firewall::back(Kind::Nft, &oldest), true);
    b.expect("nftables: which had no rules", !look(b).on, look(b));
    b.expect("nftables: the table of the other program is as it was", theirs(b).is_some_and(|text| text.contains("drop")), look(b).others);
    b.pc.put("/etc/nftables.conf", &before);
    tried(b, "nftables: on with the file of the system", &nft_on, true);
    off(b, "nftables: off");
    b.expect(
        "nftables: open, and not loaded at the start",
        !look(b).on && !look(b).start.on && comes_in(b, HERE, PORT) && theirs(b).is_some(),
        look(b),
    );
}

/// Nobody answers, and then the window is gone. meanwhile: what another program does in this time.
fn no_answer(b: &mut Bench, action: &str, meanwhile: &[&str]) {
    let begun = Instant::now();
    let _ = b.ask(&format!("preview-{action}"));
    let helper = b.helper.clone();
    let mut shut = false;
    let pc = b.pc.clone();
    let end = helper.act(&b.pc, action, &mut vec![], &mut |word, _| {
        let connect = format!("exec 3<>/dev/tcp/{HERE}/{PORT}");
        shut |= word == "TRIAL" && pc.run_for(5.0, ["ip", "netns", "exec", "peer", "timeout", "1", "bash", "-c", &connect]).0 != 0;
        if word == "TRIAL" && !meanwhile.is_empty() {
            pc.run(meanwhile);
        }
    });
    let time = begun.elapsed();
    let right = shut && end.is_ok_and(|code| code == ended::STOPPED) && (Duration::from_secs(28)..Duration::from_secs(45)).contains(&time);
    b.expect("without an answer the old rules come back after half a minute", right && comes_in(b, HERE, PORT), (shut, time));
}

// ---------- iptables ----------

/// The connections that get through to the port of this test: with IPv4 and with IPv6.
fn both(b: &Bench) -> (bool, bool) {
    let four = comes_in(b, HERE, PORT);
    (four, if has_six(b) { comes_in(b, HERE_6, PORT) } else { four })
}

fn iptables(b: &mut Bench) {
    let on = turn_on(Kind::Iptables).unwrap_or_default();
    // rules of other programs, the way Docker and fail2ban make them. They have to stay as they are through all of this
    for rule in [
        "-N DOCKER-USER",
        "-A DOCKER-USER -j RETURN",
        "-A FORWARD -j DOCKER-USER",
        "-P FORWARD DROP",
        "-N f2b-sshd",
        "-A f2b-sshd -j RETURN",
        "-I INPUT -p tcp -m multiport --dports 22 -j f2b-sshd",
        "-t nat -N DOCKER",
        "-t nat -A PREROUTING -m addrtype --dst-type LOCAL -j DOCKER",
    ] {
        b.sh(&["sh", "-c", &format!("iptables -w {rule}")]);
    }
    let theirs = |b: &Bench| b.sh(&["sh", "-c", "iptables-save | grep -E 'DOCKER|f2b|:FORWARD'"]);
    let before = theirs(b);
    b.expect("the rules of the other programs are there", before.lines().count() == 9, &before);
    let begin = look(b);
    b.expect("without the others it is iptables", (begin.kind, begin.on) == (Kind::Iptables, false) && !begin.start.path.is_empty(), &begin);
    tried(b, "iptables: on, but not wanted", &on, false);
    b.expect("iptables: nothing is left of it", !look(b).on && both(b) == (true, true) && theirs(b) == before, look(b));
    tried(b, "iptables: on", &on, true);
    let now = look(b);
    b.expect("iptables: at work, loaded at the start and the same as the file", now.on && now.start.on && now.start.same && !now.is_loose(), &now);
    b.expect("iptables: the rules in words", now.rules.iter().filter(|r| r.how.is_some()).count() >= 4, &now.rules);
    let shown = now.others.iter().any(|o| o.name.contains("DOCKER")) && now.rules.iter().any(|r| r.taken && r.mine.is_none());
    b.expect("iptables: those of other programs are only shown", shown, &now);
    b.expect("iptables: all is shut", both(b) == (false, false) && goes_out(b), ());
    wish(b, "iptables: a port is opened", BASE);
    let rule = find(&look(b), "8099/tcp");
    b.expect("iptables: one line for both kinds of addresses", rule.is_some_and(|r| r.only.is_none()), look(b).rules);
    b.expect("iptables: it counts and is kept", both(b) == (true, true) && look(b).start.same, look(b));
    wish(b, "iptables: an address is blocked", Wish { verdict: Verdict::Deny, about: About::Everything, who: THERE, ..BASE });
    b.expect("iptables: in front of what lets it in, and only for that kind", both(b) == (false, has_six(b)), look(b).rules);
    let block = |b: &Bench| look(b).rules.into_iter().find(|r| r.who.as_deref() == Some(THERE));
    let first = block(b).and_then(|r| r.remove).unwrap_or_default();
    for n in 0..9 {
        let Some(down) = block(b).and_then(|r| r.mine?.down) else { break };
        tried(b, &format!("iptables: that rule moves down ({n})"), &down, true);
    }
    b.expect("iptables: behind the other one it blocks nothing any more", both(b) == (true, true), look(b).rules);
    let (code, _) = b.ask(&format!("preview-{first}"));
    b.expect("iptables: it is found although its number is another one now", code == ended::DONE, &first);
    let again = block(b).and_then(|r| r.remove).unwrap_or_default();
    tried(b, "iptables: without the block", &again, true);
    b.expect("iptables: which is gone then", b.ask(&format!("preview-{again}")).0 == ended::FAILED && block(b).is_none(), look(b).rules);
    let mine = find(&look(b), "8099/tcp").and_then(|r| r.mine).unwrap_or_default();
    let other = mine.replace(Kind::Iptables, "-p tcp --dport 8097 -j ACCEPT").unwrap_or_default();
    tried(b, "iptables: another port in that rule, not wanted", &other, false);
    b.expect("iptables: the old one is back", both(b) == (true, true) && !comes_in(b, HERE, "8097") && look(b).start.same, look(b).rules);
    gone(b, "8099/tcp");
    wish(b, "iptables: not too often", Wish { verdict: Verdict::Limit, card: "wlp0s20f3", kept: false, ..BASE });
    b.expect("iptables: only for now", look(b).is_loose(), look(b).start);
    let many = (0..12).filter(|_| comes_in(b, HERE, PORT)).count();
    b.expect("iptables: a few come in, and then no more", (1..12).contains(&many), many);
    let (code, _) = b.ask(&format!("preview-{}", save(Kind::Iptables)));
    does(b, "iptables: keep it", &save(Kind::Iptables));
    b.expect("iptables: it is kept", code == ended::DONE && look(b).start.same, look(b).start);
    iptables_more(b, &theirs, &before);
}

fn iptables_more(b: &mut Bench, theirs: &dyn Fn(&Bench) -> String, before: &str) {
    let usual = firewall::usual(&look(b), &[(Way::Out, Verdict::Deny)], "").unwrap_or_default();
    tried(b, "iptables: nothing goes out, for now", &format!("{usual} now"), true);
    let place = "filter INPUT";
    let lets_in = Written { place, family: Family::Both, first: true, rule: "-p tcp --dport 8099 -j ACCEPT", kept: false };
    tried(b, "iptables: a rule for now", &lets_in.ask(Kind::Iptables).unwrap_or_default(), true);
    // the rule for the answers came with it
    b.expect("iptables: that counts, but not for the answers of this PC", !goes_out(b) && both(b) == (true, true), look(b).usual);
    tried(b, "iptables: all goes out again", "firewall usual out=allow now", true);
    let four = Written { place, family: Family::Four, first: true, rule: "-s 10.99.0.2,10.99.0.3 -p tcp --dport 8099 -j ACCEPT", kept: true };
    tried(b, "iptables: a rule of one's own for two addresses", &four.ask(Kind::Iptables).unwrap(), true);
    let two = look(b).rules.iter().filter(|r| r.what == "8099/tcp" && r.who.is_some()).count();
    b.expect("iptables: it becomes two", two == 2 && comes_in(b, HERE, PORT), look(b).rules);
    let mine = own(place, true, "-p tcp --dport 8099 -m comment --comment \"mine; here\" -j ACCEPT", Kind::Iptables);
    tried(b, "iptables: a rule of one's own", &mine, true);
    b.expect("iptables: it stands first, with its comment", look(b).rules[0].note == "mine; here" && both(b) == (true, true), look(b).rules);
    let refused = |b: &Bench, rule: &str| b.ask(&format!("preview-firewall iptables write {place} both first {} kept", base64_word(rule))).0;
    for rule in ["-j NONSENSE", "-m nonsense -j DROP", "-p tcp --dport 8099 --modprobe=/bin/true -j DROP", "-j DROP -F", "-t nat -j ACCEPT"] {
        b.expect(&format!("iptables: refused before it happens: {rule}"), ![ended::DONE, -1].contains(&refused(b, rule)), rule);
    }
    let drop = own(place, true, "-p tcp --dport 8099 -j DROP", Kind::Iptables);
    no_answer(b, &drop, &["iptables", "-w", "-I", "f2b-sshd", "-s", "192.0.2.9", "-j", "DROP"]);
    b.expect("iptables: what another program did meanwhile stays", theirs(b).contains("192.0.2.9"), theirs(b));
    b.sh(&["iptables", "-w", "-D", "f2b-sshd", "-s", "192.0.2.9", "-j", "DROP"]);
    // Docker keeps this chain for the user, and ends it with a rule that goes back
    let four = Written { place: "filter DOCKER-USER", family: Family::Four, first: false, rule: "-s 192.0.2.9/32 -j DROP", kept: true };
    tried(b, "iptables: a rule in the chain that Docker has for the user", &four.ask(Kind::Iptables).unwrap(), true);
    let there = theirs(b);
    let (rule, back) = (there.find("-A DOCKER-USER -s 192.0.2.9/32 -j DROP"), there.find("-A DOCKER-USER -j RETURN"));
    b.expect("iptables: in front of Docker's own one", rule.is_some() && rule < back && look(b).start.same, there);
    let remove =
        look(b).rules.into_iter().find(|r| r.place == "filter DOCKER-USER" && r.who.as_deref() == Some("192.0.2.9") || r.what.contains("192.0.2.9"));
    tried(b, "iptables: that rule goes again", &remove.and_then(|r| r.remove).unwrap_or_default(), true);
    b.expect("iptables: the rules of the other programs are as they were", theirs(b) == before, theirs(b));
    // what the distribution itself makes of the files at the start of the PC
    let rules = |b: &Bench| look(b).rules.into_iter().filter(|r| !r.taken).map(|r| (r.place, r.text, r.only)).collect::<Vec<_>>();
    let kept = rules(b);
    for tool in ["iptables", "ip6tables"] {
        b.sh(&[
            "sh",
            "-c",
            &format!("{tool} -w -P INPUT ACCEPT; {tool} -w -P FORWARD ACCEPT; {tool} -w -F; {tool} -w -X; {tool} -w -t nat -F; {tool} -w -t nat -X"),
        ]);
    }
    b.expect("iptables: all rules are gone", !look(b).on, look(b));
    for unit in ["netfilter-persistent", "iptables", "ip6tables"] {
        b.sh(&["systemctl", "restart", unit]);
    }
    let now = look(b);
    let again = rules(b);
    b.expect(
        "iptables: the services load the same rules again",
        now.on && now.start.same && again == kept && !kept.is_empty(),
        (&kept, &again, &now),
    );
    let saved = b.sh(&["iptables-save"]);
    b.expect("iptables: and none of other programs", !saved.contains("DOCKER") && both(b) == (true, true), saved);
    let copies = look(b).start.copies;
    let name = |end: &str| copies.iter().rev().map(|(name, _)| name).find(|name| name.contains(end)).cloned();
    let oldest = name("v4").or_else(|| name("iptables")).unwrap_or_default();
    tried(b, "iptables: back to the first file", &firewall::back(Kind::Iptables, &oldest), true);
    b.expect("iptables: without the rules since then", look(b).rules.iter().all(|r| r.what != "8099/tcp" || r.only == Some("IPv6")), look(b).rules);
    // the old kind of iptables doesn't find such a rule again by its words
    let recent = "-p tcp --dport 8099 -m recent --name bad --rcheck --seconds 60 -j DROP";
    tried(b, "iptables: a rule with a memory", &own(place, true, recent, Kind::Iptables), true);
    let found = |b: &Bench| look(b).rules.into_iter().find(|r| r.text.contains("--rcheck") || r.what.contains("--rcheck"));
    let remove = found(b).and_then(|r| r.remove).unwrap_or_default();
    tried(b, "iptables: that rule goes again", &remove, true);
    b.expect("iptables: it is gone", !remove.is_empty() && found(b).is_none(), look(b).rules);
    let refused = b.ask(&format!("preview-{}", own("filter FORWARD", true, "-i docker0 -j DROP", Kind::Iptables))).0;
    b.expect("iptables: no rule that would be one of another program", refused != ended::DONE, refused);
    let more = "iptables -w -N DOCKER-USER; iptables -w -A FORWARD -j DOCKER-USER; iptables -w -N MINE; iptables -w -A MINE -j RETURN; \
                iptables -w -N LONE; iptables -w -A INPUT -j LONE; iptables -w -A DOCKER-USER -j LONE; \
                iptables -w -N f2b-x; iptables -w -A f2b-x -j MINE; iptables -w -N TCP; iptables -w -A INPUT -p tcp -j TCP; iptables -w -A TCP -p tcp --dport 22 -j f2b-x; \
                iptables -w -A TCP -p tcp --dport 8099 -j ACCEPT";
    b.sh(&["sh", "-c", more]);
    off(b, "iptables: off");
    let chains = b.sh(&["iptables-save"]);
    b.expect("iptables: a chain that another program leads to stays", chains.contains(":MINE ") && !chains.contains(":LONE "), &chains);
    let jumps = chains.contains("-A INPUT -p tcp -j TCP") && chains.contains("--dport 22 -j f2b-x") && !chains.contains("--dport 8099");
    b.expect("iptables: and what another program has put into a chain of the user", jumps, &chains);
    let now = look(b);
    b.expect("iptables: open, and not loaded at the start", !now.on && !now.start.on && both(b) == (true, true), &now);
    b.expect("iptables: the rules of the other program are still there", theirs(b).contains("-j DOCKER-USER"), theirs(b));
    // a rule of nft in the same table, which iptables can't show: then nobody knows what else is there
    if b.sh(&["iptables", "--version"]).contains("nf_tables") && b.pc.have("nft") {
        b.sh(&["nft", "add", "rule", "ip", "filter", "INPUT", "ct", "state", "new", "tcp", "dport", "443", "accept"]);
        b.expect("iptables: it says that it can't show a table", b.sh(&["iptables-save"]).contains("incompatible"), b.sh(&["iptables-save"]));
        b.expect("iptables: which is not read as empty", look(b).kind != Kind::Iptables, look(b));
    }
}
