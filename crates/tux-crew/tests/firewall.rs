// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Firewall, with a made-up one. Changes no rules.

mod common;

use std::sync::{Arc, Mutex};

use common::{Rig, rig_with};

const LOOK: &str = "look-firewall";
const REST: &str = "Show the rest, with your password…";
const FIREWALLD: &str = "@@ kind firewalld on
@@ default
public
@@ log
off
@@ now
home
  target: default
  services: ssh samba

public (default, active)
  target: default
  interfaces: enp3s0
  services: dhcpv6-client ssh
  ports: 8080/tcp 1714-1764/udp 22000/tcp
  rich rules: 
\trule family=\"ipv4\" source address=\"192.0.2.0/24\" port port=\"5900\" protocol=\"tcp\" drop

libvirt (active)
  target: ACCEPT
  sources: 10.0.0.0/8
  services: dhcp

mine
  target: DROP
@@ kept
home
  services: ssh samba

public (default)
  services: dhcpv6-client ssh
  ports: 8080/tcp 22000/tcp

libvirt
  services: dhcp

mine
  target: DROP
@@ services
http samba ssh
@@ listens
tcp   LISTEN 0      4096         0.0.0.0:8080       0.0.0.0:*    users:((\"webthing\",pid=1,fd=3))
";
const UFW: &str = "@@ kind ufw on
@@ ufw
Status: active
Logging: on (low)
Default: deny (incoming), allow (outgoing), disabled (routed)
@@ numbered
Status: active
[ 1] 80/tcp                     ALLOW IN    192.0.2.0/24               # web here
[ 2] 25                         DENY OUT    Anywhere                   (out)
@@ apps
Available applications:
  CUPS
  Nginx Full
";
const NFT: &str = "@@ kind nftables on
@@ start /etc/nftables.conf same enabled

@@ ours
inet filter
@@ copies
nftables.conf 1700000000
@@ nft
table inet filter { # handle 1
\tchain input { # handle 1
\t\ttype filter hook input priority filter; policy drop;
\t\tct state { established, related } accept # handle 5
\t\ttcp dport 22 accept # handle 6
\t\tjump more # handle 7
\t}

\tchain more { # handle 2
\t}
}
table ip docker-bridges { # handle 2
\tchain x { # handle 1
\t\tdrop # handle 2
\t}
}
@@ listens
";

const IPTABLES: &str = "@@ kind iptables on
@@ start /etc/iptables/rules.v4,/etc/iptables/rules.v6 same enabled
@@ copies
rules.v4 1700000000
@@ ip4
*filter
:INPUT DROP [0:0]
:FORWARD ACCEPT [0:0]
:OUTPUT ACCEPT [0:0]
:DOCKER - [0:0]
-A INPUT -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT
-A INPUT -p tcp -m tcp --dport 22 -j ACCEPT
-A INPUT -s 192.0.2.7/32 -j DROP
-A FORWARD -j DOCKER
COMMIT
@@ ip6
*filter
:INPUT DROP [0:0]
:FORWARD ACCEPT [0:0]
:OUTPUT ACCEPT [0:0]
-A INPUT -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT
-A INPUT -p tcp -m tcp --dport 22 -j ACCEPT
COMMIT
@@ listens
";

#[derive(Clone, Copy, PartialEq)]
enum There {
    Nothing,
    /// systemd says nothing at all.
    Silent,
    Firewalld {
        on: bool,
    },
}

struct Bench {
    rig: Rig,
    now: Arc<Mutex<There>>,
}

fn page(there: There) -> Bench {
    let now = Arc::new(Mutex::new(there));
    let hears = now.clone();
    let mut rig = rig_with(
        |pc| {
            pc.put("/run/systemd/system/x", "");
            for card in ["enp3s0", "wlp4s0"] {
                std::fs::create_dir_all(pc.path(format!("/sys/class/net/{card}"))).unwrap();
            }
            pc.answers(move |cmd| {
                let now = *hears.lock().unwrap();
                match cmd {
                    ["dnf", ..] => Some((0, "dnf5 version 5.2.0".into())),
                    ["firewall-cmd"] => (now != There::Nothing).then(|| (0, String::new())),
                    ["systemctl", ..] if now == There::Silent => Some((1, String::new())),
                    ["systemctl", "is-active", "firewalld.service"] => {
                        let on = now == There::Firewalld { on: true };
                        Some((if on { 0 } else { 3 }, if on { "active" } else { "inactive" }.into()))
                    }
                    ["systemctl", "is-active", "--quiet", "fail2ban.service"] => Some((0, String::new())),
                    ["systemctl", "show", "-p", "ConsistsOf", ..] => Some((0, "fail2ban.service".into())),
                    ["systemctl", "is-active", ..] => Some((3, "inactive".into())),
                    ["systemctl", ..] => Some((0, String::new())),
                    ["ss", ..] => Some((0, "tcp LISTEN 0 4096 0.0.0.0:631 0.0.0.0:* users:((\"cupsd\",pid=1,fd=3))".into())),
                    ["nft"] => None,
                    ["loginctl", "list-sessions", ..] => Some((0, "3 1000 anna - tty\n5 1000 anna - pts/1".into())),
                    ["loginctl", "show-session", ..] => {
                        Some((0, "Name=anna\nRemote=no\nRemoteHost=\n\nName=anna\nRemote=yes\nRemoteHost=192.0.2.9".into()))
                    }
                    ["ip", ..] => Some((0, "192.168.1.0/24 dev enp3s0 proto kernel src 192.168.1.20".into())),
                    _ => None,
                }
            })
        },
        1120.0,
        1000.0,
    );
    rig.app().go_to("FIREWALL");
    rig.read("the page has looked", |_| true);
    rig.picture("firewall1");
    Bench { rig, now }
}

fn unlocked(says: &str) -> Bench {
    let mut b = page(There::Firewalld { on: true });
    b.rig.helper.say(LOOK, 0, &says.lines().collect::<Vec<_>>());
    b.rig.press(REST);
    b.rig.read("the rules", |lines| lines.len() > 4);
    b
}

impl Bench {
    fn has(&self, line: &str) -> bool {
        self.rig.lines().iter().any(|l| l.starts_with(line))
    }
    fn yes(&mut self, question: &str) {
        let before = self.rig.helper.asked().len();
        self.rig.asks(question);
        self.rig.answer("y");
        let helper = self.rig.helper.clone();
        self.rig.until("the step has run", move |app| helper.asked().len() > before && app.bridge.job.is_none());
        self.rig.read("it was read again", |_| true);
    }
    fn told(&self, action: &str) -> bool {
        self.rig.helper.asked().iter().any(|a| a == action)
    }
}

#[test]
fn without_a_firewall_there_is_only_how_to_get_one() {
    let mut b = page(There::Nothing);
    assert!(b.rig.sees("No firewall is installed on this PC") && b.rig.sees("sudo dnf install firewalld") && b.rig.lines().is_empty());
    for name in ["Let something in…", "Turn on the firewall…", REST] {
        assert!(!b.rig.can_use(name), "{name}");
    }
    let said = |b: &Bench| b.rig.output().matches("sudo dnf install firewalld").count();
    assert!(said(&b) == 1, "{}", b.rig.output());
    b.rig.press("Rescan");
    b.rig.read("it has looked again", |_| true);
    assert_eq!(said(&b), 1); // said once is enough
    *b.now.lock().unwrap() = There::Firewalld { on: false };
    b.rig.press("Rescan");
    b.rig.read("one was installed meanwhile", |lines| lines.iter().any(|l| l.starts_with("firewalld, Off")));
    assert!(b.rig.sees("What may come into this PC from other computers"));
}

#[test]
fn a_reason_when_it_cannot_be_read() {
    let mut b = page(There::Silent);
    assert!(b.rig.sees("The list couldn't be read: systemd didn't answer."));
    assert!(!b.rig.can_use("Turn on the firewall…") && !b.rig.can_use("Turn off the firewall…"));
    *b.now.lock().unwrap() = There::Firewalld { on: true };
    b.rig.press("Rescan");
    b.rig.read("systemd is back", |lines| lines.iter().any(|l| l.starts_with("firewalld, On")));
    assert!(!b.rig.sees("couldn't be read") && b.rig.can_use("Turn off the firewall…"));
    // what it was a while ago is no reason to offer anything
    *b.now.lock().unwrap() = There::Silent;
    b.rig.press("Rescan");
    b.rig.until_sees("The list couldn't be read: systemd didn't answer.");
    assert!(!b.rig.can_use("Turn off the firewall…") && !b.rig.can_use("Let something in…"));
}

#[test]
fn turned_on_from_here() {
    let mut b = page(There::Firewalld { on: false });
    assert!(b.has("firewalld, Off") && b.has("cupsd, tcp port 631"), "{:#?}", b.rig.lines());
    assert!(b.rig.sees("The firewall is off, so its rules don't count."));
    assert!(!b.rig.can_use("Turn off the firewall…") && !b.rig.can_use("Let something in…"));
    b.rig.press("Turn on the firewall…");
    b.rig.asks("Turn on the firewall?");
    assert!(b.rig.output().contains("This turns on firewalld"));
    *b.now.lock().unwrap() = There::Firewalld { on: true };
    b.yes("Turn on the firewall?");
    assert_eq!(b.rig.helper.asked(), ["firewall-on"]);
    assert!(b.has("firewalld, On") && b.rig.sees("Its rules can only be read with your password."));
    assert!(b.rig.can_use("Turn off the firewall…") && !b.rig.can_use("Let something in…"));
}

#[test]
fn what_the_rules_let_in() {
    let mut b = unlocked(FIREWALLD);
    let zone = "firewalld, On, zone public, Lets little in.";
    let lines = [
        zone,
        "Network card enp3s0, Belongs to this zone",
        "ssh, May come in, Everybody",
        "1714-1764/udp, May come in, until the next start, Everybody",
    ];
    let more = [
        "All else, Is refused, except for pings, Everybody",
        "Zone libvirt (3)",
        "Network 10.0.0.0/8, Belongs to this zone",
        "webthing, tcp port 8080",
    ];
    for line in lines.into_iter().chain(more).chain(["5900/tcp, Is blocked, until the next start, 192.0.2.0/24"]) {
        assert!(b.has(line), "{line} in {:#?}", b.rig.lines());
    }
    assert!(!b.rig.sees(REST) && !b.has("Zone home") && !b.has("samba"));
    b.rig.choose("webthing");
    assert!(b.rig.sees("up to the rules above") && !b.rig.can_use("Remove this…"));
    b.rig.choose("5900/tcp");
    assert!(b.rig.sees("rule family=\"ipv4\" source address=\"192.0.2.0/24\" port port=\"5900\" protocol=\"tcp\" drop"));
    b.rig.picture("firewall2");
    b.rig.take("Which zones", "All zones");
    b.rig.read("the others", |lines| lines.iter().any(|l| l.starts_with("Zone home, not in use")));
    b.rig.choose("Zone public (");
    assert!(b.has("samba, May come in"), "{:#?}", b.rig.lines());
    assert!(b.rig.helper.asked().iter().all(|asked| asked == LOOK));
}

#[test]
fn a_rule_goes_after_a_yes_with_the_right_warning() {
    let mut b = unlocked(FIREWALLD);
    for (line, question, words, warns) in [
        ("ssh, ", "Remove the rule ssh?", "you may lock yourself out", true),
        ("5900/tcp", "Remove the rule 5900/tcp?", "This rule blocks something.", true),
        ("22000/tcp", "Remove the rule 22000/tcp?", "What used it can't reach this PC any more.", false),
        ("Network 10.", "Take 10.0.0.0/8 out of the zone?", "up to the zone of the network card", true),
    ] {
        b.rig.choose(line);
        b.rig.press("Remove this…");
        b.rig.asks(question);
        assert!(b.rig.output().contains(words) && b.rig.warned(words) == warns, "{}", b.rig.output());
        b.rig.answer("n");
        b.rig.idle();
    }
    assert_eq!(b.rig.helper.asked(), [LOOK]);
    b.rig.choose("8080/tcp, May");
    b.rig.press("Remove this…");
    b.yes("Remove the rule 8080/tcp?");
    assert_eq!(b.rig.helper.asked(), [LOOK, "firewall remove public port 8080/tcp", LOOK]);
}

/// Two rules can be for the same port. The question says which one it is, and the other one isn't chosen afterwards.
#[test]
fn which_of_two_rules_goes() {
    let two = "[ 1] 80/tcp                     ALLOW IN    192.0.2.0/24
[ 2] 80/tcp                     DENY IN     198.51.100.7
";
    let start = UFW.find("[ 1]").unwrap();
    let end = UFW.find("@@ apps").unwrap();
    let mut b = unlocked(&format!("{}{two}{}", &UFW[..start], &UFW[end..]));
    b.rig.choose("80/tcp, Is blocked");
    b.rig.press("Remove this…");
    b.rig.asks("Remove the rule 80/tcp?");
    assert!(b.rig.output().contains("80/tcp, is blocked, 198.51.100.7"), "{}", b.rig.output());
    let left = two.lines().next().unwrap();
    b.rig.helper.say(LOOK, 0, &format!("{}{left}\n{}", &UFW[..start], &UFW[end..]).lines().collect::<Vec<_>>());
    b.rig.answer("y");
    b.rig.read("it is gone", |lines| !lines.iter().any(|l| l.starts_with("80/tcp, Is blocked")));
    b.rig.idle();
    assert!(b.has("80/tcp, May come in") && !b.rig.can_use("Remove this…"), "the other one isn't chosen now");
}

#[test]
fn something_is_let_in() {
    let mut b = unlocked(FIREWALLD);
    b.rig.press("Let something in…");
    b.rig.picture("firewall3");
    assert!(b.rig.sees("192.168.1.0/24")); // only the own network, unless somebody wants more
    b.rig.press("Let in");
    assert!(b.rig.sees("A port is a number from 1 to 65535"));
    b.rig.write("Port", "53, 8000-8010");
    b.rig.write("Only from", "somewhere");
    b.rig.press("Let in");
    assert!(b.rig.sees("That isn't an address"));
    b.rig.write("Only from", "192.168.1.20");
    b.rig.take("Kind", "Both");
    b.rig.press("Let in");
    b.rig.asks("Let this in?");
    let out = b.rig.output();
    assert!(out.contains("Ports: tcp 53, udp 53, tcp 8000-8010, udp 8000-8010") && out.contains("Only from 192.168.1.20/32."), "{out}");
    b.rig.answer("n");
    b.rig.idle();
    b.rig.press("Let something in…");
    assert!(b.rig.sees("53, 8000-8010")); // nothing of it is lost
    b.rig.take("For what", "Shared printer");
    assert!(!b.rig.can_use("Port") && !b.rig.can_use("Kind"));
    b.rig.write("Only from", " ");
    b.rig.press("Let in");
    b.rig.asks("Let this in?");
    assert!(b.rig.output().contains("From everywhere that can reach this PC."));
    b.yes("Let this in?");
    assert!(b.told("firewall rule allow in tcp:631 any any kept"), "{:?}", b.rig.helper.asked());
    b.rig.press("Let something in…");
    b.rig.take("For what", "A service that firewalld knows");
    b.rig.take("Name", "samba");
    b.rig.take("How", "Not more than 6 times in a minute, all others together");
    b.rig.take("Zone", "home");
    b.rig.press("Also after the next start of the PC");
    b.rig.press("Let in");
    b.rig.asks("Let this in?");
    assert!(b.rig.output().contains("Only until the next start of the PC."));
    b.yes("Let this in?");
    assert!(b.told("firewall rule limit in service=samba 192.168.1.0/24 home now"), "{:?}", b.rig.helper.asked());
}

#[test]
fn something_is_blocked() {
    let mut b = unlocked(UFW);
    b.rig.press("Block something…");
    b.rig.picture("firewall4");
    b.rig.press("Block");
    assert!(b.rig.sees("A port is a number from 1 to 65535"), "nobody blocks everything by accident");
    b.rig.take("For what", "Everything");
    b.rig.press("Block");
    assert!(b.rig.sees("Say from where or to where."));
    b.rig.write("Only from or to", "192.0.2.7");
    b.rig.press("Block");
    b.rig.asks("Block this?");
    assert!(b.rig.warned("you may lock yourself out") && b.rig.output().contains("Only from 192.0.2.7/32."));
    b.yes("Block this?");
    b.rig.press("Block something…");
    b.rig.take("For what", "A port of your choice");
    b.rig.write("Port", "25");
    b.rig.take("How", "Refuse it, and say so");
    b.rig.take("Direction", "From this PC to others");
    b.rig.take("Network card", "enp3s0");
    b.rig.press("Block");
    b.rig.asks("Block this?");
    assert!(b.rig.output().contains("To everywhere.") && !b.rig.warned("lock yourself out"));
    b.yes("Block this?");
    let asked = b.rig.helper.asked();
    assert!(b.told("firewall rule deny in any 192.0.2.7/32 any kept") && b.told("firewall rule reject out tcp:25 any enp3s0 kept"), "{asked:?}");
}

#[test]
fn zones_and_other_changes_of_firewalld() {
    let mut b = unlocked(FIREWALLD);
    b.rig.choose("firewalld, On");
    b.rig.press("Change this…");
    b.rig.press("Change");
    assert!(b.rig.sees("That is so already."));
    b.rig.take("Zone", "home: Lets some more in, for a network you trust");
    b.rig.press("Change");
    b.yes("Use the zone home?");
    b.rig.choose("Network card enp3s0");
    b.rig.press("Change this…");
    b.rig.take("Zone", "mine");
    b.rig.press("Change");
    b.rig.asks("Put enp3s0 into the zone mine?");
    // no rule of that zone lets anybody sign in from another PC
    assert!(b.rig.output().contains("you may lock yourself out"), "{}", b.rig.output());
    b.yes("Put enp3s0 into the zone mine?");
    b.rig.press("Zone public (8)"); // so that the others are in view
    b.rig.choose("All else, May come in");
    b.rig.press("Change this…");
    b.rig.take("All else", "Is blocked");
    b.rig.press("Change");
    b.rig.asks("Change what happens to all else?");
    assert!(b.rig.output().contains("All else in zone libvirt: is blocked") && b.rig.output().contains("loads its rules anew"));
    b.yes("Change what happens to all else?");
    b.rig.press("More changes…");
    b.rig.picture("firewall5");
    b.rig.press("Go on");
    assert!(b.rig.sees("A port is a number"));
    b.rig.write("Port", "80");
    b.rig.write("To address", "192.0.2.5");
    b.rig.press("Go on");
    b.rig.asks("Pass this port on?");
    assert!(b.rig.output().contains("Port 80 goes on to: 192.0.2.5, the same port") && b.rig.output().contains("(masquerading)"));
    b.yes("Pass this port on?");
    b.rig.press("More changes…");
    b.rig.take("What", "Make a zone");
    b.rig.write("Name", "games");
    b.rig.press("Go on");
    b.yes("Make the zone games?");
    b.rig.press("Take back what isn't kept…");
    b.yes("Take back what isn't kept?");
    b.rig.press("Keep for the next start…");
    b.yes("Keep the rules for the next start?");
    let did: Vec<String> = b.rig.helper.asked().into_iter().filter(|a| a != LOOK).collect();
    let wanted = [
        "firewall usual zone=home",
        "firewall card mine enp3s0",
        "firewall target libvirt DROP",
        "firewall forward public tcp:80 any 192.0.2.5 kept",
        "firewall new-zone games",
        "firewall forget",
        "firewall keep",
    ];
    assert_eq!(did, wanted);
}

/// firewalld has no trial, so the question has to say it.
#[test]
fn what_could_shut_out_somebody_who_is_signed_in() {
    let with = |old: &str, new: &str| unlocked(&FIREWALLD.replacen(old, new, 1));
    let warned = |b: &mut Bench, question: &str| {
        b.rig.asks(question);
        let warned = b.rig.output().contains("you may lock yourself out");
        b.rig.answer("n");
        warned
    };
    // a zone that lets all in, without a rule for signing in
    let mut b = with("libvirt (active)\n  target: ACCEPT", "libvirt (active)\n  target: ACCEPT\n  interfaces: wlp4s0");
    b.rig.choose("All else, May come in");
    b.rig.press("Change this…");
    b.rig.take("All else", "Is refused");
    b.rig.press("Change");
    assert!(warned(&mut b, "Change what happens to all else?"));
    b.rig.press("Change this…");
    b.rig.take("All else", "Is refused, except for pings");
    b.rig.press("Change");
    assert!(warned(&mut b, "Change what happens to all else?"));
    // a network goes out of it
    b.rig.choose("Network 10.0.0.0/8");
    b.rig.press("Remove this…");
    assert!(warned(&mut b, "Take 10.0.0.0/8 out of the zone?"));
    // nothing in it lets anybody sign in
    let mut b = with("target: ACCEPT", "target: DROP");
    b.rig.choose("Network 10.0.0.0/8");
    b.rig.press("Remove this…");
    assert!(!warned(&mut b, "Take 10.0.0.0/8 out of the zone?"));
    b.rig.press("Take back what isn't kept…");
    assert!(!warned(&mut b, "Take back what isn't kept?"));
    // what the other zone lets in is only for one address, only about one port over there, or counts later
    for (now, kept) in [
        ("rich rules: \n\trule family=\"ipv4\" source address=\"192.0.2.9\" accept", ""),
        ("rich rules: \n\trule family=\"ipv4\" source address=\"192.0.2.9\" service name=\"ssh\" accept", ""),
        ("source-ports: 5353/udp", ""),
        ("", "\n  services: ssh"),
    ] {
        let look =
            FIREWALLD.replace("DROP\n@@ kept", &format!("DROP\n  {now}\n@@ kept")).replace("DROP\n@@ services", &format!("DROP{kept}\n@@ services"));
        let mut b = unlocked(&look);
        b.rig.choose("Network card enp3s0");
        b.rig.press("Change this…");
        b.rig.take("Zone", "mine");
        b.rig.press("Change");
        assert!(warned(&mut b, "Put enp3s0 into the zone mine?"), "{now}{kept}");
    }
    // a rule that lets everything in, and one for signing in that is only for now
    let mut b = with("source address=\"192.0.2.0/24\" port port=\"5900\" protocol=\"tcp\" drop", "source address=\"192.0.2.0/24\" accept");
    b.rig.choose("Everything, May come in");
    b.rig.press("Remove this…");
    assert!(warned(&mut b, "Remove the rule Everything?"));
    b.rig.press("Take back what isn't kept…");
    assert!(warned(&mut b, "Take back what isn't kept?"));
}

/// Somebody has loaded rules by hand.
#[test]
fn rules_that_nobody_knows_of() {
    let listens = "@@ listens\ntcp LISTEN 0 1 0.0.0.0:80 x users:((\"docker-proxy\",pid=1,fd=3))\ntcp LISTEN 0 1 0.0.0.0:81 x users:((\"rootlessport\",pid=1,fd=3))\ntcp LISTEN 0 1 0.0.0.0:82 x users:((\"conmon\",pid=1,fd=3))\n";
    let mut b = unlocked(&format!("@@ kind firewalld off\n@@ strangers\ninet mine\n{listens}"));
    assert!(b.has("firewalld, Off, but other rules keep things out"));
    assert!(b.rig.sees("so its rules don't count. Rules of nftables are at work that nothing on this page has loaded"));
    b.rig.press("Turn on the firewall…");
    b.rig.asks("Turn on the firewall?");
    assert!(b.rig.output().contains("comes on top of them"), "{}", b.rig.output());
    b.yes("Turn on the firewall?");
    assert!(b.told("firewall-on anyway"));
    // the user's own ones, when the file with them has a mistake by now
    for (state, note) in [("wrong enabled\nError: no", "can't read the file"), ("others enabled", "only has tables with names")] {
        let b = unlocked(&format!(
            "@@ kind nftables off\n@@ start /etc/nftables.conf {state}\n@@ ours\n@@ copies\n@@ nft\n@@ strangers\ninet mine\n{listens}"
        ));
        assert!(b.has("nftables, Off, but other rules keep things out") && b.rig.sees(note), "{state} {:#?}", b.rig.lines());
        assert!(b.rig.sees("Rules of nftables are at work and keep things out: inet mine."), "{state}");
    }
    // ports of containers: only some of them pass by the rules
    b.rig.helper.say(LOOK, 0, &format!("@@ kind firewalld off\n{listens}").lines().collect::<Vec<_>>());
    for (program, words) in
        [("docker-proxy", "the chain DOCKER-USER"), ("rootlessport", "is up to the rules above"), ("conmon", "Podman passes it on before the rules")]
    {
        b.rig.choose(program);
        assert!(b.rig.sees(words), "{program}");
    }
}

#[test]
fn turned_off_from_here() {
    let mut b = unlocked(FIREWALLD);
    b.rig.press("Turn off the firewall…");
    b.rig.asks("Turn off the firewall?");
    assert!(b.rig.warned("can be reached by others") && b.rig.output().contains("fail2ban is stopped with it."));
    b.rig.helper.hold("firewall off");
    b.rig.answer("y");
    let helper = b.rig.helper.clone();
    b.rig.until("it is at work", move |_| helper.asked().contains(&"firewall off".into()));
    for name in ["Turn off the firewall…", "Let something in…", "Change this…"] {
        assert!(!b.rig.can_use(name), "{name}"); // nothing else meanwhile
    }
    b.rig.helper.go_on();
    b.rig.idle();
    b.rig.read("it was read again", |_| true);
    assert!(b.rig.can_use("Let something in…") && b.told("firewall off"));
}

#[test]
fn rules_of_ufw_and_rules_of_a_program_that_the_app_does_not_know() {
    let mut b = unlocked(UFW);
    for line in [
        "ufw, On, Writes into the log: what is blocked",
        "80/tcp (web here), May come in, 192.0.2.0/24",
        "25, Can't go out",
        "All else, Is blocked, Everybody",
    ] {
        assert!(b.has(line), "{line} in {:#?}", b.rig.lines());
    }
    assert!(b.has("All else, May go out") && !b.rig.can_use("More changes…") && b.rig.can_use("Let something in…"));
    b.rig.choose("ufw, On");
    b.rig.press("Change this…");
    b.rig.take("Write into the log", "Nothing");
    b.rig.press("Change");
    b.yes("Change the log of the firewall?");
    b.rig.choose("All else, May go out");
    b.rig.press("Change this…");
    b.rig.take("Going out", "Can't go out");
    b.rig.press("Change");
    b.rig.asks("Change what happens to all else?");
    assert!(b.rig.warned("not even the browser or updates"));
    b.yes("Change what happens to all else?");
    assert!(b.told("firewall usual log=off") && b.told("firewall usual out=deny"), "{:?}", b.rig.helper.asked());
    b.rig.helper.say(LOOK, 0, &["@@ kind own on", "@@ nft", "table inet t {", "\tchain input {", "\t}", "}"]);
    b.rig.choose("25, Can't go out");
    b.rig.press("Remove this…");
    b.yes("Remove the rule 25?");
    b.rig.read("the other rules", |lines| lines.iter().any(|l| l.starts_with("Rules of your own, On")));
    assert!(b.rig.sees("This page only shows them") && !b.rig.can_use("Turn off the firewall…") && !b.rig.can_use("Let something in…"));
    b.rig.choose("Rules of your own");
    assert!(b.rig.sees("chain input {"));
}

// ---------- nftables ----------

/// Presses a button that lists first what changes, and waits for the question.
fn listed(b: &mut Bench, action: &str, lines: &[&str], press: &str, question: &str) {
    b.rig.helper.say(&format!("preview-{action}"), 0, lines);
    b.rig.press(press);
    b.rig.asks(question);
}

#[test]
fn rules_of_nftables() {
    let mut b = unlocked(NFT);
    let lines =
        ["nftables, On, Loaded at every start from /etc/nftables.conf", "inet filter input (4)", "Answers to what this PC asked for, May come in"];
    for line in lines.into_iter().chain([
        "22/tcp, May come in, Everybody",
        "jump more",
        "All else, Is blocked, Everybody",
        "ip docker-bridges, Only shown here",
    ]) {
        assert!(b.has(line), "{line} in {:#?}", b.rig.lines());
    }
    b.rig.choose("Answers to");
    assert!(!b.rig.can_use("Move up…") && b.rig.can_use("Move down…"));
    b.rig.choose("22/tcp");
    assert!(b.rig.sees("tcp dport 22 accept") && b.rig.can_use("Move up…"));
    b.rig.picture("firewall6");
    b.rig.choose("ip docker-bridges");
    assert!(b.rig.sees("chain x {") && !b.rig.can_use("Remove this…") && !b.rig.can_use("Change this…"));
}

#[test]
fn a_change_of_nftables_is_shown_and_tried_first() {
    let mut b = unlocked(NFT);
    b.rig.press("Let something in…");
    b.rig.take("For what", "Web server");
    b.rig.write("Only from or to", " ");
    let action = "firewall rule allow in tcp:80,tcp:443 any any kept";
    listed(&mut b, action, &["@ inet filter input", "+ tcp dport { 80, 443 } accept"], "Let in", "Let this in?");
    let out = b.rig.output();
    for words in ["inet filter input:\n  + tcp dport { 80, 443 } accept", "tried out first", "/etc/nftables.conf is written anew"] {
        assert!(out.contains(words), "{words} in {out}");
    }
    // such a connection goes on, also when the new rules let no other one in
    assert!(b.rig.warned("Signed in from another computer right now: anna from 192.0.2.9.") && out.contains("open a second one"));
    let helper = b.rig.helper.clone();
    helper.news.lock().unwrap().insert(action.into(), vec![("TRIAL".into(), "30".into())]);
    helper.hold(action);
    b.rig.answer("y");
    b.rig.until("it is tried out", |app| app.bridge.prompt.question().is_some_and(|q| q.starts_with("Keep the new settings? ")));
    b.rig.picture("firewall7");
    b.rig.frames(3);
    b.rig.answer("y");
    b.rig.until("the step has run", |app| app.bridge.job.is_none());
    assert!(helper.stays.load(std::sync::atomic::Ordering::SeqCst) && !helper.cancelled.load(std::sync::atomic::Ordering::SeqCst));
}

#[test]
fn no_answer_means_that_the_old_rules_come_back() {
    let mut b = unlocked(NFT);
    let helper = b.rig.helper.clone();
    b.rig.choose("jump more");
    let mark = crew::firewall::read(&NFT.lines().collect::<Vec<_>>()).rules[2].remove.clone().unwrap();
    listed(&mut b, &mark, &["@ inet filter input", "- jump more"], "Remove this…", "Remove the rule jump more?");
    helper.news.lock().unwrap().insert(mark.clone(), vec![("TRIAL".into(), "1".into())]);
    helper.hold(&mark);
    b.rig.answer("y");
    b.rig.until("it is tried out", |app| app.bridge.prompt.question().is_some_and(|q| q.starts_with("Keep the new settings? ")));
    b.rig.until("the question is gone with the time", |app| !app.bridge.prompt.is_open());
    assert!(!helper.stays.load(std::sync::atomic::Ordering::SeqCst)); // the admin helper knows by itself
    helper.go_on();
    b.rig.until("the step is over", |app| app.bridge.job.is_none());
}

#[test]
fn own_words_and_earlier_rules() {
    let mut b = unlocked(NFT);
    b.rig.choose("22/tcp");
    b.rig.press("Change this…");
    b.rig.write("Rule", "accept; drop");
    b.rig.press("Change");
    assert!(b.rig.sees("Write one rule as nft knows it"));
    b.rig.press("Cancel");
    b.rig.press("More changes…");
    b.rig.write("Rule", "tcp dport 25 drop");
    b.rig.take("Where", "inet filter more");
    b.rig.take("Position", "Behind all others");
    b.rig.picture("firewall8");
    let action = format!("firewall nft write inet filter more last {} kept", crew::firewall::base64_word("tcp dport 25 drop"));
    listed(&mut b, &action, &["@ inet filter more", "+ tcp dport 25 drop"], "Go on", "Add this rule?");
    b.rig.answer("n");
    b.rig.idle();
    b.rig.press("More changes…");
    b.rig.take("What", "Go back to rules from before");
    listed(&mut b, "firewall nft back nftables.conf", &["@ inet filter", "- tcp dport 22 accept"], "Go on", "Go back to the rules from before?");
    b.rig.answer("n");
    b.rig.idle();
    b.rig.choose("All else, Is blocked");
    b.rig.press("Change this…");
    b.rig.take("Going out", "Can't go out");
    let lines = ["@ inet filter output", "+ policy drop", "! answers"];
    listed(&mut b, "firewall usual out=deny kept", &lines, "Change", "Change what happens to all else?");
    assert!(b.rig.warned("can't go online with this"));
}

#[test]
fn a_start_file_that_is_wrong_or_differs() {
    let mut b = unlocked(&NFT.replace(" same enabled\n", " other enabled\n"));
    assert!(b.rig.sees("Other rules are at work than the ones in /etc/nftables.conf") && !b.rig.can_use("Load them at every start…"));
    listed(&mut b, "firewall nft save", &["@ inet filter", "+ jump more"], "Keep for the next start…", "Keep the rules for the next start?");
    assert!(!b.rig.output().contains("tried out first"));
    let mut b = unlocked(&NFT.replace(" same enabled\n", " same disabled\n"));
    assert!(b.rig.sees("These rules are gone after the next start"));
    listed(&mut b, "firewall nft on", &["@ nftables.service", "+ enabled"], "Load them at every start…", "Load the rules at every start?");
    assert!(!b.rig.output().contains("tried out first"));
    // the file has others, so that is a change of the rules at work
    let mut b = unlocked(&NFT.replace(" same enabled\n", " other disabled\n"));
    let lines = ["@ inet filter input", "- jump more", "@ nftables.service", "+ enabled", "! includes"];
    listed(&mut b, "firewall nft on", &lines, "Load them at every start…", "Load the rules at every start?");
    assert!(b.rig.output().contains("tried out first") && b.rig.warned("Those files aren't read any more"));
    let mut b = unlocked(
        "@@ kind nftables off\n@@ start /etc/nftables.conf wrong enabled\nError: syntax error\n@@ ours\n@@ copies\n@@ nft\n@@ listens\ntcp LISTEN 0 1 0.0.0.0:80 x users:((\"a\",pid=1,fd=3))\ntcp LISTEN 0 1 0.0.0.0:81 x users:((\"b\",pid=1,fd=3))\n",
    );
    assert!(b.rig.sees("nftables can't read the file /etc/nftables.conf") && !b.rig.can_use("Turn on the firewall…"));
    b.rig.choose("nftables, Off");
    assert!(b.rig.sees("Error: syntax error"));
    // without rules yet it is written, and with tables of other programs only it is left alone
    let listens = "tcp LISTEN 0 1 0.0.0.0:80 x users:((\"a\",pid=1,fd=3))\ntcp LISTEN 0 1 0.0.0.0:81 x users:((\"b\",pid=1,fd=3))\n";
    let off = |state: &str| {
        let start = format!("@@ kind nftables off\n@@ start /etc/nftables.conf {state} disabled\n");
        unlocked(&format!("{start}@@ ours\n@@ copies\n@@ nft\n@@ listens\n{listens}"))
    };
    let mut b = off("empty");
    listed(&mut b, "firewall nft on", &["@ inet filter", "+ table inet filter {"], "Turn on the firewall…", "Turn on the firewall?");
    // its file has rules already, and they are loaded at each start from then on
    let mut b = off("other");
    listed(&mut b, "firewall nft on", &["@ inet filter", "+ table inet filter {"], "Turn on the firewall…", "Turn on the firewall?");
    let out = b.rig.output();
    assert!(out.contains("tried out first") && !out.contains("Only until the next start") && !out.contains("is written anew"), "{out}");
    let b = off("others");
    assert!(b.rig.sees("only has tables with names that iptables or other programs use") && !b.rig.can_use("Turn on the firewall…"));
}

// ---------- iptables ----------

#[test]
fn rules_of_iptables() {
    let mut b = unlocked(IPTABLES);
    for line in [
        "iptables, On, Loaded at every start from /etc/iptables/rules.v4, /etc/iptables/rules.v6",
        "filter INPUT (4)",
        "Answers to what this PC asked for, May come in",
        "22/tcp, May come in, Everybody",
        "Everything, Is blocked, 192.0.2.7",
        "All else, Is blocked, Everybody",
        "-j DOCKER, only IPv4, Only shown here",
        "All else, Is passed on",
        "filter: DOCKER, Only shown here",
    ] {
        assert!(b.has(line), "{line} in {:#?}", b.rig.lines());
    }
    assert!(!b.rig.can_use("Keep for the next start…") && !b.rig.can_use("Load them at every start…"));
    b.rig.choose("22/tcp");
    assert!(b.rig.sees("-p tcp -m tcp --dport 22 -j ACCEPT") && b.rig.can_use("Move up…") && b.rig.can_use("Move down…"));
    b.rig.picture("firewall9");
    b.rig.choose("-j DOCKER");
    assert!(b.rig.sees("makes it anew by itself") && !b.rig.can_use("Remove this…") && !b.rig.can_use("Change this…"));
    // what is passed on is up to the other program, too
    b.rig.choose("All else, Is passed on");
    assert!(!b.rig.can_use("Change this…"));
}

#[test]
fn a_change_of_iptables_is_shown_and_tried_first() {
    let mut b = unlocked(IPTABLES);
    b.rig.press("Let something in…");
    b.rig.take("For what", "Web server");
    b.rig.write("Only from or to", " ");
    let action = "firewall rule allow in tcp:80,tcp:443 any any kept";
    let lines = ["@ filter INPUT (IPv4)", "+ -p tcp -m multiport --dports 80,443 -j ACCEPT"];
    listed(&mut b, action, &lines, "Let in", "Let this in?");
    let out = b.rig.output();
    for words in
        ["filter INPUT (IPv4):\n  + -p tcp -m multiport --dports 80,443 -j ACCEPT", "tried out first", "/etc/iptables/rules.v6, without those of"]
    {
        assert!(out.contains(words), "{words} in {out}");
    }
    b.rig.answer("n");
    b.rig.idle();
    b.rig.choose("All else, Is blocked");
    b.rig.press("Change this…");
    assert!(!b.rig.sees("Passed on"));
    b.rig.take("Going out", "Can't go out");
    listed(
        &mut b,
        "firewall usual out=deny kept",
        &["@ filter OUTPUT (IPv4)", "+ policy DROP", "! answers"],
        "Change",
        "Change what happens to all else?",
    );
    assert!(b.rig.warned("can't go online with this") && b.rig.output().contains("--ctstate ESTABLISHED,RELATED -j ACCEPT"));
    b.rig.answer("n");
    b.rig.idle();
    let look = crew::firewall::read(&IPTABLES.lines().collect::<Vec<_>>());
    let ssh = look.rules.iter().find(|r| r.what == "22/tcp").unwrap();
    b.rig.choose("22/tcp");
    b.rig.press("Change this…");
    b.rig.write("Rule", "-A INPUT -j ACCEPT");
    b.rig.press("Change");
    assert!(b.rig.sees("Write one rule as iptables knows it"));
    b.rig.press("Cancel");
    listed(
        &mut b,
        ssh.remove.as_ref().unwrap(),
        &["@ filter INPUT (IPv4)", "- x", "@ filter INPUT (IPv6)", "- x"],
        "Remove this…",
        "Remove the rule 22/tcp?",
    );
}

#[test]
fn own_words_for_iptables_and_earlier_rules() {
    let mut b = unlocked(IPTABLES);
    b.rig.press("More changes…");
    b.rig.write("Rule", "-p tcp --dport 25 -j DROP");
    b.rig.take("For which addresses", "Only IPv6");
    b.rig.picture("firewall10");
    let action = format!("firewall iptables write filter INPUT 6 first {} kept", crew::firewall::base64_word("-p tcp --dport 25 -j DROP"));
    listed(&mut b, &action, &["@ filter INPUT (IPv6)", "+ -p tcp --dport 25 -j DROP"], "Go on", "Add this rule?");
    b.rig.answer("n");
    b.rig.idle();
    b.rig.press("More changes…");
    b.rig.take("What", "Go back to rules from before");
    assert!(!b.rig.sees("For which addresses") && b.rig.sees("rules.v4: before the change of"));
    listed(&mut b, "firewall iptables back rules.v4", &["@ filter INPUT (IPv4)", "- x"], "Go on", "Go back to the rules from before?");
}

#[test]
fn rules_of_iptables_and_the_next_start() {
    // no program here loads them
    let nothing = IPTABLES.replace("@@ start /etc/iptables/rules.v4,/etc/iptables/rules.v6 same enabled\n", "@@ start  none disabled\n");
    let mut b = unlocked(&nothing);
    assert!(b.rig.sees("Nothing on this PC loads rules of iptables at its start") && b.rig.sees("sudo dnf install iptables-services"));
    assert!(!b.rig.can_use("Keep for the next start…") && !b.rig.can_use("Load them at every start…"));
    b.rig.press("Block something…");
    assert!(!b.rig.sees("Also after the next start of the PC"));
    b.rig.take("For what", "Web server");
    listed(&mut b, "firewall rule deny in tcp:80,tcp:443 any any now", &["@ filter INPUT (IPv4)", "+ x"], "Block", "Block this?");
    assert!(b.rig.output().contains("Only until the next start of the PC."));
    b.rig.answer("n");
    b.rig.idle();
    let lines = ["@ filter INPUT (IPv4)", "- policy DROP", "+ policy ACCEPT", "- -i lo -j ACCEPT"];
    listed(&mut b, "firewall off", &lines, "Turn off the firewall…", "Turn off the firewall?");
    assert!(b.rig.warned("can be reached by others"));
    let out = b.rig.output();
    assert!(
        out.contains("  - -i lo -j ACCEPT")
            && out.contains("A copy of them is kept in /var/lib/tux-crew/iptables.")
            && !out[out.rfind("Looking what this changes").unwrap()..].contains("tried out first")
    );
    let state = |state: &str| IPTABLES.replace(" same enabled\n", &format!(" {state}\n"));
    let mut b = unlocked(&state("other enabled"));
    assert!(b.rig.sees("Other rules are at work than the ones in /etc/iptables/rules.v4"));
    listed(&mut b, "firewall iptables save", &["@ filter (IPv4)", "+ x"], "Keep for the next start…", "Keep the rules for the next start?");
    assert!(!b.rig.output().contains("tried out first"));
    assert!(unlocked(&state("same IPv4")).rig.sees("Only the rules for IPv4 are loaded at the start of the PC."));
    let mut b = unlocked(&state("same disabled"));
    assert!(b.rig.sees("These rules are gone after the next start"));
    listed(&mut b, "firewall iptables on", &["@ iptables.service", "+ enabled"], "Load them at every start…", "Load the rules at every start?");
    let b = unlocked(&state("wrong enabled\n/etc/iptables/rules.v6\niptables-restore: line 3 failed"));
    assert!(b.rig.sees("iptables can't read the file /etc/iptables/rules.v6") && !b.rig.can_use("Let something in…"));
}
