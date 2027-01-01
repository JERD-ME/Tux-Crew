// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
use super::*;

const UFW: &str = "@@ kind ufw on
@@ ufw
Status: active
Logging: on (low)
Default: deny (incoming), allow (outgoing), disabled (routed)
New profiles: skip

To                         Action      From
@@ numbered
Status: active

     To                         Action      From
     --                         ------      ----
[ 1] 22/tcp                     ALLOW IN    Anywhere                  \n\
[ 2] 80/tcp                     ALLOW IN    192.0.2.0/24               # web here
[ 3] 25                         DENY OUT    Anywhere                   (out)
[ 4] Samba                      LIMIT IN    Anywhere                  \n\
[ 5] 22/tcp (v6)                ALLOW IN    Anywhere (v6)             \n\
[ 6] 192.0.2.1 443/tcp on eth0  ALLOW IN    Anywhere                   (log)
[ 7] Anywhere on wg0            DENY IN     192.0.2.7                 \n\
@@ apps
Available applications:
  CUPS
  Nginx Full
  -x
";
const FIREWALLD: &str = "@@ kind firewalld on
@@ default
public
@@ log
off
@@ now
home
  target: default
  interfaces: 
  services: ssh

public (default, active)
  target: default
  ingress-priority: 0
  icmp-block-inversion: no
  interfaces: enp3s0
  sources: 
  services: dhcpv6-client ssh
  ports: 8080/tcp 1714-1764/udp
  protocols: gre
  forward: yes
  masquerade: no
  forward-ports: 
\tport=5555:proto=tcp:toport=80:toaddr=192.0.2.5
  source-ports: 67/udp
  icmp-blocks: echo-request
  rich rules: 
\trule family=\"ipv4\" source address=\"192.0.2.0/24\" port port=\"5900\" protocol=\"tcp\" accept
\trule service name=\"ssh\" log prefix=\"x\" accept

libvirt (active)
  target: ACCEPT
  interfaces: virbr0
  sources: 10.0.0.0/8
  services: dhcp dns
  ports: 
  masquerade: yes

mine
  target: %%REJECT%%
@@ kept
home
  target: default
  services: ssh

public (default)
  target: default
  services: dhcpv6-client ssh samba
  ports: 8080/tcp
  protocols: gre
  source-ports: 67/udp
  icmp-blocks: echo-request
  forward-ports: 
\tport=5555:proto=tcp:toport=80:toaddr=192.0.2.5
  rich rules: 
@@ services
RH-Satellite-6 ssh samba -x
@@ listens
tcp   LISTEN 0      4096         0.0.0.0:8080       0.0.0.0:*    users:((\"webthing\",pid=1,fd=3))
";
const NFT: &str = "@@ kind nftables on
@@ start /etc/nftables.conf other enabled

@@ ours
inet filter
@@ copies
nftables.conf 1700000000
nftables.conf.2 1700000100
@@ nft
table inet filter { # handle 1
\tchain input { # handle 1
\t\ttype filter hook input priority filter; policy drop;
\t\tct state { established, related } accept # handle 5
\t\tip saddr 192.0.2.7 drop comment \"noisy\" # handle 6
\t\tjump more # handle 7
\t}

\tchain more { # handle 2
\t\ttcp dport 22 accept\u{202e} # handle 9
\t}
}
table ip docker-bridges { # handle 2
\tchain x { # handle 1
\t\ttype filter hook forward priority filter; policy accept;
\t\tdrop # handle 2
\t}
}
@@ listens
";

fn of_text(text: &str) -> Look {
    read(&text.lines().collect::<Vec<_>>())
}

const IN: How = How(Verdict::Allow, Way::In);

// ---- ufw ----

#[test]
fn ufw_is_on() {
    let look = of_text(UFW);
    assert_eq!((look.kind, look.on, look.known, look.log.as_str()), (Kind::Ufw, true, true, "low"));
    let usual: Vec<_> = look.usual.iter().map(|u| (u.way, u.verdict)).collect();
    assert_eq!(usual, [(Way::In, Verdict::Deny), (Way::Out, Verdict::Allow), (Way::Through, Verdict::Deny)]);
    assert_eq!(look.names, ["CUPS", "Nginx Full"]);
    assert!(!look.is_loose());
}

#[test]
fn rules_of_ufw() {
    let look = of_text(UFW);
    let short: Vec<_> = look.rules.iter().map(|r| (&r.what[..], r.how.unwrap(), r.who.as_deref(), &r.note[..])).collect();
    assert_eq!(
        short,
        [
            ("22/tcp", IN, None, ""),
            ("80/tcp", IN, Some("192.0.2.0/24"), "web here"),
            ("25", How(Verdict::Deny, Way::Out), None, ""),
            ("Samba", How(Verdict::Limit, Way::In), None, ""),
            ("192.0.2.1 443/tcp on eth0", IN, None, ""),
            ("Everything on wg0", How(Verdict::Deny, Way::In), Some("192.0.2.7"), ""),
        ]
    );
    assert_eq!((look.rules[1].from(), look.rules[2].how.unwrap().text()), ("192.0.2.0/24".into(), "can't go out".into()));
    assert_eq!(look.rules[2].from(), "");
    assert!(look.rules[2].how.unwrap().blocks() && !IN.blocks());
}

#[test]
fn the_same_for_ipv6_is_one_line() {
    let remove = of_text(UFW).rules[0].remove.clone().unwrap();
    let words: Vec<&str> = remove.split(' ').collect();
    assert_eq!((words.len(), words[..2].join(" ")), (4, "firewall remove".into())); // and two marks
    assert_eq!(words[2], mark("[ 1] 22/tcp                     ALLOW IN    Anywhere"));
    assert_ne!(words[2], words[3]);
    assert_eq!(mark("abc"), "ba7816bf8f01cfea"); // the admin helper works out the same
    assert_eq!(mark("[12] abc "), mark("abc"));
}

#[test]
fn ufw_that_is_turned_off() {
    let look = of_text("@@ kind ufw off\n@@ added\nAdded user rules (see 'ufw status' for running firewall):\nufw allow 22/tcp\n");
    assert!(!look.on);
    let short: Vec<_> = look.rules.iter().map(|r| (&r.what[..], r.remove.clone(), r.how, r.from())).collect();
    assert_eq!(short, [("ufw allow 22/tcp", None, None, String::new())]);
}

// ---- firewalld ----

#[test]
fn zones_of_firewalld() {
    let look = of_text(FIREWALLD);
    assert_eq!((look.kind, look.on, &look.zone[..], &look.log[..]), (Kind::Firewalld, true, "public", "off"));
    let short: Vec<_> = look.zones.iter().map(|z| (&z.name[..], z.cards.join(","), z.networks.join(","), z.target, z.used, z.built_in)).collect();
    assert_eq!(
        short,
        [
            ("home", String::new(), String::new(), Target::Usual, false, true),
            ("public", "enp3s0".into(), String::new(), Target::Usual, true, true),
            ("libvirt", "virbr0".into(), "10.0.0.0/8".into(), Target::Accept, true, true),
            ("mine", String::new(), String::new(), Target::Reject, false, false),
        ]
    );
    assert_eq!(look.names, ["RH-Satellite-6", "ssh", "samba"]);
    assert!(!zone_note(&look.zone).is_empty() && zone_note("mine").is_empty());
}

#[test]
fn rules_of_firewalld() {
    let look = of_text(FIREWALLD);
    let all: Vec<_> = look.rules.iter().filter(|r| r.place == "public").collect();
    let short: Vec<_> = all.iter().map(|r| (&r.what[..], r.how.map(|h| h.0), r.kept, r.remove.as_deref().unwrap_or("-"))).collect();
    let rich = "rule family=\"ipv4\" source address=\"192.0.2.0/24\" port port=\"5900\" protocol=\"tcp\" accept";
    let log = "rule service name=\"ssh\" log prefix=\"x\" accept";
    let forward = "port=5555:proto=tcp:toport=80:toaddr=192.0.2.5";
    let (yes, always) = (Some(Verdict::Allow), Kept::Always);
    let removes = [forward, rich, log].map(mark);
    assert_eq!(
        short,
        [
            ("dhcpv6-client", yes, always, "firewall remove public service dhcpv6-client"),
            ("ssh", yes, always, "firewall remove public service ssh"),
            ("samba", yes, Kept::Later, "firewall remove public service samba"),
            ("8080/tcp", yes, always, "firewall remove public port 8080/tcp"),
            ("1714-1764/udp", yes, Kept::Now, "firewall remove public port 1714-1764/udp"),
            ("gre", yes, always, "firewall remove public protocol gre"),
            ("Everything that comes from port 67/udp", yes, always, "firewall remove public source-port 67/udp"),
            ("ICMP echo-request", Some(Verdict::Deny), always, "firewall remove public icmp-block echo-request"),
            (&format!("Passed on: {forward}"), yes, always, &format!("firewall remove public forward {}", removes[0])),
            ("5900/tcp", yes, Kept::Now, &format!("firewall remove public rich {}", removes[1])),
            (log, yes, Kept::Now, &format!("firewall remove public rich {}", removes[2])),
        ]
    );
    assert_eq!((all[9].text.as_str(), all[9].from(), all[10].text.as_str()), (rich, "192.0.2.0/24".into(), ""));
    let masks = look.rules.iter().find(|r| r.what.contains("go online")).unwrap();
    assert_eq!((masks.place.as_str(), masks.remove.as_deref()), ("libvirt", Some("firewall remove libvirt masquerade")));
    assert!(look.is_loose());
}

/// Such a rule can also shut somebody out.
#[test]
fn what_a_rich_rule_does() {
    let rich = zones::rich;
    let how = |rule| rich(rule).0.map(|how| how.0);
    assert_eq!(how("rule family=\"ipv4\" source address=\"192.0.2.1\" drop"), Some(Verdict::Deny));
    assert_eq!(how("rule service name=\"accept\" log prefix=\"a drop b\" reject type=\"icmp-host-prohibited\""), Some(Verdict::Reject));
    assert_eq!(how("rule service name=\"ssh\" log limit value=\"1/m\" accept"), Some(Verdict::Allow));
    assert_eq!(how("rule service name=\"ssh\" accept limit value=\"2/m\""), Some(Verdict::Limit));
    assert_eq!(rich("rule source NOT address=\"192.0.2.1\" audit"), (None, Some("NOT 192.0.2.1".into())));
    assert_eq!(rich("rule masquerade"), (None, None));
}

/// fail2ban takes its blocks back by itself, so they are nothing that the user hasn't kept yet.
#[test]
fn blocks_of_fail2ban_are_only_shown() {
    let rule = |address: &str| format!("rule family=\"ipv4\" source address=\"{address}\" port port=\"22\" protocol=\"tcp\" reject");
    let text = |own: &str| {
        let now = format!("home (default, active)\n  rich rules: \n\t{}\n{own}", rule("203.0.113.9"));
        of_text(&format!("@@ kind firewalld on\n@@ default\nhome\n@@ now\n{now}@@ kept\nhome\n@@ banned\nhome\t{}\n", rule("203.0.113.9")))
    };
    let look = text("");
    assert!(look.rules.len() == 1 && look.rules[0].taken && look.rules[0].remove.is_none() && !look.is_loose(), "{:?}", look.rules);
    let look = text(&format!("\t{}\n", rule("203.0.113.5")));
    assert!(look.rules.len() == 2 && !look.rules[1].taken && look.rules[1].remove.is_some() && look.is_loose());
}

#[test]
fn a_name_never_becomes_a_second_word() {
    let look =
        of_text("@@ kind firewalld on\n@@ now\na;b\n  services: ssh\nhome\n  services: -x ssh;id\n  ports: 80 x/tcp 80/icmp\n  protocols: -x\n");
    assert!(look.rules.len() == 6 && look.zones.len() == 1 && look.rules.iter().all(|r| r.remove.is_none()), "{:?}", look.rules);
}

#[test]
fn who_listens() {
    assert_eq!(of_text(FIREWALLD).listens, ["tcp port 8080  webthing"]);
}

// ---- nftables ----

/// The file that Debian brings along: three chains, and none of them keeps anything out.
#[test]
fn nftables_without_a_real_rule() {
    let text = |rules: &str| {
        let chain = |name: &str, policy: &str, rules: &str| {
            format!("\tchain {name} {{\n\t\ttype filter hook {name} priority filter; policy {policy};\n{rules}\t}}\n")
        };
        format!(
            "@@ kind nftables on\n@@ ours\ninet filter\n@@ nft\ntable inet filter {{\n{}{}}}\n",
            chain("input", "accept", rules),
            chain("output", "accept", "")
        )
    };
    assert!(of_text(&text("")).is_open() && of_text(&text("\t\ttcp dport 22 accept # handle 4\n")).is_open());
    assert!(!of_text(&text("\t\ttcp dport 22 drop # handle 4\n")).is_open());
    assert!(!of_text(&text("").replacen("policy accept", "policy drop", 1)).is_open());
    assert!(!of_text(NFT).is_open() && !of_text(FIREWALLD).is_open());
    // the table of a program makes it no safer, unless it blocks all else
    let program = |policy: &str| {
        let chain = format!("\tchain filter_input {{\n\t\ttype filter hook input priority filter; policy {policy};\n\t}}\n");
        format!("{}table inet opensnitch {{\n{chain}}}\n", text(""))
    };
    assert!(of_text(&program("accept")).is_open() && !of_text(&program("drop")).is_open());
}

#[test]
fn rules_of_nftables() {
    let look = of_text(NFT);
    assert_eq!((look.kind, look.on, look.start.path.as_str(), look.start.same, look.start.on), (Kind::Nft, true, "/etc/nftables.conf", false, true));
    assert_eq!(look.start.copies.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["nftables.conf.2", "nftables.conf"]);
    assert_eq!(look.usual, [Usual { way: Way::In, verdict: Verdict::Deny, place: "inet filter input".into(), only: None, fixed: false }]);
    assert_eq!(look.chains, ["inet filter input", "inet filter more"]);
    let short: Vec<_> = look.rules.iter().map(|r| (&r.what[..], r.how, r.who.as_deref(), &r.note[..], &r.text[..])).collect();
    assert_eq!(
        short,
        [
            ("Answers to what this PC asked for", Some(IN), None, "", "ct state { established, related } accept"),
            ("Everything", Some(How(Verdict::Deny, Way::In)), Some("192.0.2.7"), "noisy", "ip saddr 192.0.2.7 drop comment \"noisy\""),
            ("jump more", None, None, "", ""),
            ("tcp dport 22 accept", None, None, "", ""), // where it counts is up to who leads here
        ]
    );
    let mine: Vec<_> = look.rules.iter().map(|r| r.mine.clone().map(|m| (m.up.is_none(), m.down.is_none())).unwrap()).collect();
    assert_eq!(mine, [(true, false), (false, false), (false, true), (true, true)]);
    assert_eq!(look.rules[2].remove.clone().unwrap(), format!("firewall nft remove inet filter input 7 {}", mark("jump more")));
    assert!(look.others.len() == 1 && look.others[0].name == "ip docker-bridges" && look.others[0].text.contains("\n\t\tdrop\n"));
    assert!(look.is_loose());
}

#[test]
fn a_rule_of_nftables_is_changed() {
    let mine = of_text(NFT).rules[2].mine.clone().unwrap();
    let words = format!("inet filter input 7 {}", mark("jump more"));
    assert_eq!(mine.up, Some(format!("firewall nft move {words} up")));
    assert_eq!(mine.down, None, "it is the last one");
    assert!(of_text(NFT).rules[0].mine.as_ref().is_some_and(|m| m.up.is_none() && m.down.as_ref().is_some_and(|d| d.ends_with(" down"))));
    let text = base64_word("tcp dport 23 accept");
    assert_eq!(mine.replace(Kind::Nft, " tcp dport 23 accept "), Ok(format!("firewall nft replace {words} {text}")));
    let write = |first, rule, kept| Written { place: "inet filter more", family: Family::Both, first, rule, kept }.ask(Kind::Nft);
    assert_eq!(write(true, "tcp dport 23 accept", false), Ok(format!("firewall nft write inet filter more first {text} now")));
    assert_eq!(back(Kind::Nft, "nftables.conf.2"), "firewall nft back nftables.conf.2");
    for rule in ["", " ", "accept; drop", "accept\ndrop", "accept # x", "a \"b", "a $x"] {
        assert!(write(false, rule, true).is_err(), "{rule}");
    }
    assert!(write(false, "accept comment \"a; b\"", true).is_ok());
}

#[test]
fn what_changes_in_words() {
    let lines = |all: &[&str]| changes(Kind::Nft, &all.iter().map(|l| l.to_string()).collect::<Vec<_>>());
    assert_eq!(
        lines(&["@ inet filter input", "- drop", "+ accept", "^ tcp dport 22 accept", "  drop"]),
        ("inet filter input:\n  - drop\n  + accept\n  up: tcp dport 22 accept\n    drop".into(), false)
    );
    let (text, careful) = lines(&["@ inet filter input", "+ policy drop", "! answers"]);
    assert!(careful && text.contains("can't go online"));
    for (line, words) in [
        ("! strangers inet mine, ip filter", "keep things out: inet mine, ip filter. A firewall that you turn on here comes on top"),
        ("! others inet filter other, inet mine input", "What inet filter other, inet mine input lets in has to stand here, too"),
        ("! left ip filter", "The table ip filter is in your file, but iptables or another program uses it, too."),
    ] {
        let (text, careful) = lines(&[line]);
        assert!(careful && text.contains(words), "{text}");
    }
}

// ---- iptables ----

const IPTABLES: &str = "@@ kind iptables on
@@ start /etc/iptables/rules.v4,/etc/iptables/rules.v6 other enabled
@@ copies
rules.v4 100
rules.v6 200
@@ ip4
# Generated by iptables-save v1.8.13
*nat
:PREROUTING ACCEPT [0:0]
:DOCKER - [0:0]
-A PREROUTING -m addrtype --dst-type LOCAL -j DOCKER
-A PREROUTING -p tcp -m tcp --dport 80 -j REDIRECT --to-ports 8080
COMMIT
*filter
:INPUT DROP [0:0]
:FORWARD DROP [0:0]
:OUTPUT ACCEPT [0:0]
:DOCKER-USER - [0:0]
:MINE - [0:0]
:f2b-sshd - [0:0]
-A INPUT -p tcp -m multiport --dports 22 -j f2b-sshd
-A INPUT -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT
-A INPUT -i lo -j ACCEPT
-A INPUT -p icmp -j ACCEPT
-A INPUT -s 192.0.2.7/32 -j DROP
-A INPUT -p tcp -m tcp --dport 2222 -m conntrack --ctstate NEW -m hashlimit --hashlimit-above 6/min --hashlimit-burst 6 --hashlimit-mode srcip --hashlimit-name crew-1 -j DROP
-A INPUT -i eth0 -p tcp -m multiport --dports 1714:1764,2222 -m comment --comment \"my phone\" -j ACCEPT
-A INPUT -p udp -m udp --dport 53 -j ACCEPT
-A INPUT -p tcp -m string --string x -j MINE
-A FORWARD -j DOCKER-USER
-A DOCKER-USER -j RETURN
-A MINE -j REJECT --reject-with icmp-port-unreachable
COMMIT
@@ ip6
*filter
:INPUT DROP [0:0]
:FORWARD ACCEPT [0:0]
:OUTPUT DROP [0:0]
-A INPUT -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT
-A INPUT -i lo -j ACCEPT
-A INPUT -p ipv6-icmp -j ACCEPT
-A INPUT -p udp -m udp --dport 546 -j ACCEPT
-A INPUT -i eth0 -p tcp -m multiport --dports 1714:1764,2222 -m comment --comment \"my phone\" -j ACCEPT
COMMIT
@@ tables own
table ip filter {
\tchain INPUT {
\t\ttype filter hook input priority filter; policy drop;
\t}
}
table ip docker-bridges {
}
@@ legacy4
*filter
-A INPUT -j DROP
COMMIT
@@ listens
";

#[test]
fn rules_of_iptables_in_words() {
    let look = of_text(IPTABLES);
    assert_eq!((look.kind, look.on, look.is_open(), look.is_loose()), (Kind::Iptables, true, false, true));
    assert_eq!(look.start.path, "/etc/iptables/rules.v4, /etc/iptables/rules.v6");
    assert_eq!(look.start.copies[0], ("rules.v6".into(), 200));
    assert_eq!(look.families, ["IPv4", "IPv6"]);
    let of = |place: &str| -> Vec<(String, Option<&str>, Option<String>, bool)> {
        let all = look.rules.iter().filter(|r| r.place == place);
        all.map(|r| (r.what.clone(), r.only, r.who.clone().or(r.how.map(|h| h.text())), r.taken)).collect()
    };
    let row = |what: &str, only, about: Option<&str>, taken| (what.to_string(), only, about.map(String::from), taken);
    let (four, six) = (Some("IPv4"), Some("IPv6"));
    assert_eq!(
        of("filter INPUT"),
        [
            row("-p tcp -m multiport --dports 22 -j f2b-sshd", four, None, true),
            row("Answers to what this PC asked for", None, Some("may come in"), false),
            row("What this PC says to itself", None, Some("may come in"), false),
            row("Ping and other messages of the network (ICMP)", None, Some("may come in"), false),
            row("Everything", None, Some("192.0.2.7"), false),
            row("2222/tcp, more often than 6/minute", four, Some("is blocked"), false),
            row("546/udp", six, Some("may come in"), false),
            row("1714-1764, 2222/tcp on eth0", None, Some("may come in"), false),
            row("53/udp", four, Some("may come in"), false),
            row("-p tcp -m string --string x -j MINE", four, None, false),
        ]
    );
    assert_eq!(look.rules.iter().find(|r| r.note == "my phone").map(|r| r.how), Some(Some(How(Verdict::Allow, Way::In))));
    assert_eq!(of("filter FORWARD"), [row("-j DOCKER-USER", four, None, true)]);
    assert_eq!(of("filter MINE"), [row("-j REJECT --reject-with icmp-port-unreachable", four, None, false)]);
    assert_eq!(of("nat PREROUTING").iter().map(|r| r.3).collect::<Vec<_>>(), [true, false]);
    // chains to write into: none of a program
    assert_eq!(look.chains[..5], ["filter INPUT", "filter FORWARD", "filter OUTPUT", "filter DOCKER-USER", "filter MINE"]);
    assert!(look.chains.contains(&"nat POSTROUTING".to_string()) && !look.chains.iter().any(|c| c == "nat DOCKER" || c.contains("mangle")));
}

#[test]
fn the_rest_of_iptables() {
    let look = of_text(IPTABLES);
    let usual: Vec<_> = look.usual.iter().map(|u| (u.way, u.verdict, u.only, u.fixed)).collect();
    let (four, six) = (Some("IPv4"), Some("IPv6"));
    assert_eq!(
        usual,
        [
            (Way::In, Verdict::Deny, None, false),
            (Way::Through, Verdict::Deny, four, true),
            (Way::Through, Verdict::Allow, six, true),
            (Way::Out, Verdict::Allow, four, false),
            (Way::Out, Verdict::Deny, six, false),
        ]
    );
    let others: Vec<_> = look.others.iter().map(|o| (o.name.as_str(), o.counts)).collect();
    let programs = [("filter: f2b-sshd", false), ("nat: DOCKER", false)];
    assert_eq!(others, [programs[0], programs[1], ("ip docker-bridges", false), ("iptables-legacy, IPv4", true)]);
    assert_eq!(look.others[0].text, "IPv4:\n-N f2b-sshd");
    // the two differ, so there is something to change
    assert_eq!(super::usual(&look, &[(Way::Out, Verdict::Allow)], "").unwrap(), "firewall usual out=allow");
    // without IPv6 nothing is only for the other one
    let alone = of_text(&IPTABLES.replace("@@ ip6\n", "@@ x\n"));
    assert!(alone.rules.iter().all(|r| r.only.is_none()) && alone.families == ["IPv4"]);
    assert_eq!(of_text(&IPTABLES.replace("other enabled", "same IPv6")).start.half, Some("IPv6"));
}

#[test]
fn a_firewall_of_iptables_that_blocks_nothing() {
    let rules = |more: &str| format!("@@ kind iptables on\n@@ ip4\n*filter\n:INPUT ACCEPT [0:0]\n:DOCKER - [0:0]\n{more}COMMIT\n");
    assert!(of_text(&rules("-A INPUT -p tcp -m tcp --dport 22 -j ACCEPT\n-A FORWARD -j DOCKER\n")).is_open());
    // what only lets something in, what is about something else, and what a program does about a few addresses
    for rule in [
        "-A INPUT -m string --string x -j ACCEPT\n",
        "-A OUTPUT -p tcp -m tcp --dport 25 -j DROP\n",
        ":f2b-sshd - [0:0]\n-A INPUT -p tcp -m multiport --dports 22 -j f2b-sshd\n-A f2b-sshd -s 192.0.2.7/32 -j REJECT\n",
        "COMMIT\n*mangle\n:PREROUTING ACCEPT [0:0]\n-A PREROUTING -m conntrack --ctstate INVALID -j DROP\n",
    ] {
        assert!(of_text(&rules(rule)).is_open(), "{rule}");
    }
    for rule in ["-A INPUT -j DROP\n", ":MINE - [0:0]\n-A INPUT -j MINE\n-A MINE -p tcp -j REJECT\n"] {
        assert!(!of_text(&rules(rule)).is_open(), "{rule}");
    }
    // both kinds of addresses count: what is shut for one of them only is said above the page
    let both = |six: &str| of_text(&(rules("-A INPUT -j DROP\n") + &format!("@@ ip6\n*filter\n:INPUT ACCEPT [0:0]\n{six}COMMIT\n"))).open_for;
    assert_eq!((both(""), both("-A INPUT -j DROP\n"), of_text(&rules("-A INPUT -j DROP\n")).open_for), (Some("IPv6"), None, None));
    assert!(!of_text(&rules("").replace("INPUT ACCEPT", "INPUT DROP")).is_open());
    // the old kind can block, too
    assert!(!of_text(&(rules("") + "@@ legacy4\n*filter\n-A INPUT -j DROP\nCOMMIT\n")).is_open());
    assert_eq!(of_text("@@ kind iptables on\n@@ tables other\ntable ip filter {\n\tchain INPUT {\n\t}\n}").others.len(), 1);
}

#[test]
fn a_table_of_nftables_for_one_kind_of_address() {
    let table = |family: &str, policy: &str| {
        let head = format!(
            "table {family} filter {{ # handle 1\n\tchain input {{ # handle 1\n\t\ttype filter hook input priority filter; policy {policy};\n"
        );
        format!("{head}\t\ttcp dport 22 accept # handle 2\n\t}}\n}}\n")
    };
    let look = |tables: &str| {
        of_text(&format!(
            "@@ kind nftables on\n@@ start /etc/nftables.conf same enabled\n@@ ours\nip filter\nip6 filter\ninet filter\n@@ nft\n{tables}"
        ))
    };
    let four = look(&table("ip", "drop"));
    assert_eq!((four.rules[0].only, four.usual[0].only, four.open_for), (Some("IPv4"), Some("IPv4"), Some("IPv6")));
    assert_eq!(look(&(table("ip", "drop") + &table("ip6", "accept"))).open_for, Some("IPv6"));
    assert_eq!(look(&(table("ip", "drop") + &table("ip6", "drop"))).open_for, None);
    let both = look(&table("inet", "drop"));
    assert_eq!((both.rules[0].only, both.usual[0].only, both.open_for), (None, None, None));
    assert_eq!(look(&table("ip", "accept")).open_for, None); // nothing is kept out at all
    // one that iptables uses as well isn't the user's any more, but it goes on to keep things out
    let shared =
        |tables: &str| of_text(&format!("@@ kind nftables on\n@@ start /etc/nftables.conf same enabled\n@@ ours\nip6 filter\n@@ nft\n{tables}"));
    assert_eq!(shared(&(table("ip", "drop") + &table("ip6", "drop"))).open_for, None);
    let open = shared(&(table("ip", "accept") + &table("arp", "drop") + &table("ip6", "drop")));
    assert_eq!(open.open_for, Some("IPv4"));
    // its own answer is "deny" already, and the one that is missing can still be made
    assert_eq!(usual(&open, &[(Way::In, Verdict::Deny)], "").unwrap(), "firewall usual in=deny");
    assert_eq!(usual(&look(&table("inet", "drop")), &[(Way::In, Verdict::Deny)], ""), None);
}

#[test]
fn a_rule_of_iptables_is_changed() {
    let look = of_text(IPTABLES);
    let find = |what: &str| look.rules.iter().find(|r| r.what.starts_with(what)).unwrap();
    let phone = "-i eth0 -p tcp -m multiport --dports 1714:1764,2222 -m comment --comment \"my phone\" -j ACCEPT";
    let words = format!("filter INPUT 4:7:{} 6:5:{}", mark(phone), mark(phone));
    let rule = find("1714");
    assert_eq!(rule.remove, Some(format!("firewall iptables remove {words}")));
    let text = "-p tcp --dport 23 -j ACCEPT";
    let mine = rule.mine.as_ref().unwrap();
    assert_eq!(mine.replace(Kind::Iptables, text), Ok(format!("firewall iptables replace {words} {}", base64_word(text))));
    // the line above is only for IPv6, and the one below only for IPv4: only that one goes past it
    assert_eq!(mine.up, Some(format!("firewall iptables move filter INPUT 6:5:{} up", mark(phone))));
    assert_eq!(mine.down, Some(format!("firewall iptables move filter INPUT 4:7:{} down", mark(phone))));
    // past one that is for the other kind, to the next that is for this one
    let dns = "-p udp -m udp --dport 53 -j ACCEPT";
    assert_eq!(find("53/udp").mine.as_ref().unwrap().up, Some(format!("firewall iptables move filter INPUT 4:8:{} up", mark(dns))));
    assert_eq!(find("-p tcp -m string").mine.as_ref().unwrap().down, None);
    let taken = find("-p tcp -m multiport --dports 22");
    assert_eq!((&taken.remove, &taken.mine), (&None, &None));
    // a new one
    let base = Written { place: "filter INPUT", family: Family::Four, first: true, rule: text, kept: true };
    assert_eq!(base.ask(Kind::Iptables), Ok(format!("firewall iptables write filter INPUT 4 first {} kept", base64_word(text))));
    for rule in ["! -i lo -j DROP", "-m comment --comment \"-A x; y\" -j DROP"] {
        assert!(Written { rule, ..base }.ask(Kind::Iptables).is_ok(), "{rule}");
    }
    let wrong =
        ["", "iptables -A INPUT -j DROP", "-A INPUT -j DROP", "-t nat -j DROP", "-j DROP\n-j ACCEPT", "-j \"DROP", "-j DROP --modprobe=x", "-jDROP"];
    for rule in wrong {
        assert!(Written { rule, ..base }.ask(Kind::Iptables).is_err(), "{rule}");
    }
    assert_eq!((turn_on(Kind::Iptables).unwrap().as_str(), turn_on(Kind::Ufw)), ("firewall iptables on", None));
    assert_eq!((save(Kind::Iptables).as_str(), back(Kind::Iptables, "x").as_str()), ("firewall iptables save", "firewall iptables back x"));
    let (text, careful) = changes(Kind::Iptables, &["! answers".to_string()]);
    assert!(careful && text.ends_with("-m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT"));
    let several =
        ["@ filter INPUT (IPv4)", "+ policy DROP", "+ -i lo -j ACCEPT", "! needs", "! file", "@ filter INPUT (IPv4)", "- x", "! nofile IPv6"];
    let (text, careful) = changes(Kind::Iptables, &several.map(String::from));
    let at = |words: &str| text.find(words).unwrap_or_else(|| panic!("{words} in {text}"));
    assert!(careful && at("+ -i lo") < at("come with it by themselves") && at("by themselves") < at("this also changes in what is loaded"));
    assert!(at("is loaded at the start") < at("  - x") && at("Nothing on this PC loads rules for IPv6 at its start") > at("  - x"));
    let (text, careful) = changes(Kind::Iptables, &["! open IPv6".to_string()]);
    assert!(careful && text == "No rule keeps out what comes in over IPv6, so there everything still gets through.");
    let (text, careful) = changes(Kind::Iptables, &["! sets bad-ones".to_string()]);
    assert!(careful && text.starts_with("One of your rules looks into the set bad-ones. "));
}

#[test]
fn bridges_and_long_chains_of_docker() {
    let many: String = (0..250).map(|n| format!("-A DOCKER -d 172.18.0.{n}/32 ! -i lan5 -o lan5 -p tcp -j ACCEPT\n")).collect();
    let look = of_text(&format!(
        "@@ kind iptables on\n@@ cards\ndocker0 lan5\n@@ ip4\n*filter\n:FORWARD DROP [0:0]\n:DOCKER - [0:0]\n-A FORWARD -i lan5 ! -o lan5 -j ACCEPT\n{many}COMMIT\n\
         @@ ip6\n*filter\n:FORWARD DROP [0:0]\n-A FORWARD -i lan5 -o eth0 -j ACCEPT\nCOMMIT\n"
    ));
    // the admin helper says whose this bridge is, for IPv6 too
    assert!(look.rules.len() == 2 && look.rules.iter().all(|r| r.taken && r.remove.is_none()));
    let text: Vec<&str> = look.others[0].text.lines().collect();
    assert_eq!((text.len(), text.last()), (2 + 200 + 1, Some(&"…")));
}

/// The app writes two rules for a limit, one for each kind of address.
#[test]
fn a_limit_of_nftables_for_each_address() {
    let one = |kind: &str, ip: &str| format!("ct state new add @crew-{kind}-0011aaff {{ {ip} saddr limit rate over 6/minute burst 6 packets }} drop");
    let look = of_text(&NFT.replace("jump more #", &format!("{} # handle 90\n\t\t{} #", one("4", "ip"), one("6", "ip6"))));
    let limits: Vec<_> = look.rules.iter().filter(|r| r.text.contains("@crew-")).map(|r| (r.what.as_str(), r.only, r.remove.is_some())).collect();
    let what = "Everything, more often than 6/minute";
    assert_eq!(limits, [(what, Some("IPv4"), true), (what, Some("IPv6"), true)]);
}

#[test]
fn a_rule_that_is_too_long_or_has_odd_signs() {
    let long = format!("-p tcp -m comment --comment {} -j DROP", "x".repeat(1000));
    let odd = "-p tcp -m comment --comment \"a\u{202e}b\" -j DROP";
    let look = of_text(&format!(
        "@@ kind iptables on\n@@ ip4\n*filter\n:INPUT ACCEPT [0:0]\n-A INPUT {long}\n-A INPUT {odd}\n-A INPUT -p tcp -j DROP\nCOMMIT\n"
    ));
    let rules = &look.rules;
    // it can go away and move, but whoever changes it here would lose what isn't shown
    let can: Vec<_> = rules.iter().map(|r| (r.remove.is_some(), r.mine.as_ref().is_some_and(|m| m.changeable()))).collect();
    assert_eq!(can, [(true, false), (true, false), (true, true)]);
    assert!(rules[0].what.ends_with('…') && rules[0].what.chars().count() == 1000 && !rules[1].what.contains('\u{202e}'), "{rules:#?}");
    let long = format!("tcp dport 23 accept comment \"{}\"", "x".repeat(1000));
    let look = of_text(&NFT.replace("jump more", &long));
    let rule = look.rules.iter().find(|r| r.what == "23/tcp").unwrap();
    assert!(rule.remove.is_some() && !rule.mine.as_ref().unwrap().changeable());
}

// ---- others ----

#[test]
fn rules_of_a_program_that_this_app_does_not_know() {
    let look = of_text("@@ kind own on\n@@ nft\ntable inet t {\n\tchain input {\n\t\ttcp dport 22 accept\u{202e}\n\t}\n}\n");
    assert_eq!((look.kind, look.on), (Kind::Own, true));
    assert_eq!(look.text, "table inet t {\n\tchain input {\n\t\ttcp dport 22 accept\n\t}\n}");
}

#[test]
fn no_firewall() {
    assert_eq!(of_text("@@ kind none off").kind, Kind::None);
}

#[test]
fn what_is_known_without_the_password() {
    let look = |programs: &[(&str, i32, &str)], files: &[(&str, &str)]| {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).programs(&[&[("systemctl", 3, "inactive")], programs].concat());
        files.iter().for_each(|(path, text)| drop(pc.put(path, text)));
        outside(&pc).map(|look| {
            assert!(!look.unsure);
            (look.kind, look.on)
        })
    };
    let (ufw, cmd, nft) = (("ufw", 1, ""), ("firewall-cmd", 252, ""), ("nft", 1, ""));
    let set = |text: &'static str| [("/etc/ufw/ufw.conf", text)];
    let on = |unit| (unit, 0, "active");
    assert_eq!(look(&[], &[]), Ok((Kind::None, false)));
    assert_eq!(look(&[ufw, cmd, on("systemctl is-active firewalld.service")], &set("ENABLED=yes\n")), Ok((Kind::Firewalld, true)));
    assert_eq!(look(&[ufw, cmd], &set("# x\nENABLED=yes\n")), Ok((Kind::Ufw, true)));
    let save = ("iptables-save", 1, "");
    assert_eq!(look(&[ufw, on("systemctl is-active shorewall.service"), save], &set("ENABLED=no\n")), Ok((Kind::Own, true)));
    assert_eq!(look(&[ufw, on("systemctl is-active iptables.service"), save], &set("ENABLED=no\n")), Ok((Kind::Iptables, true)));
    assert_eq!(look(&[on("systemctl is-active netfilter-persistent.service"), save], &[]), Ok((Kind::Iptables, true)));
    assert_eq!(look(&[on("systemctl is-active iptables.service")], &[]), Ok((Kind::Own, true)));
    assert_eq!(look(&[ufw, on("systemctl is-active nftables.service")], &set("ENABLED=no\n")), Ok((Kind::Nft, true)));
    assert_eq!(look(&[("systemctl is-enabled nftables.service", 0, "enabled")], &[]), Ok((Kind::Nft, true)));
    assert_eq!((look(&[ufw, cmd], &[]), look(&[ufw, cmd], &set("ENABLED=no\n"))), (Ok((Kind::Firewalld, false)), Ok((Kind::Ufw, false))));
    assert_eq!((look(&[ufw, nft], &[]), look(&[cmd], &[])), (Ok((Kind::Ufw, false)), Ok((Kind::Firewalld, false))));
    assert_eq!(look(&[nft], &[]), Ok((Kind::None, false))); // it is only there for others
    assert_eq!(look(&[nft], &[("/usr/lib/systemd/system/nftables.service", "")]), Ok((Kind::Nft, false)));
    let loader = ("/usr/lib/systemd/system/iptables.service", "");
    assert_eq!((look(&[save], &[loader]), look(&[save], &[])), (Ok((Kind::Iptables, false)), Ok((Kind::None, false))));
    assert_eq!(look(&[save, nft], &[loader, ("/lib/systemd/system/nftables.service", "")]), Ok((Kind::Nft, false)));
    assert!(look(&[("systemctl", 1, "")], &[]).is_err());
    // turned on from here, and not started by that
    assert_eq!(look(&[("systemctl is-enabled ip6tables.service", 0, "enabled"), save], &[]), Ok((Kind::Iptables, true)));
    // turned off, and not stopped by that
    for (name, kind) in [("netfilter-persistent", Kind::Iptables), ("nftables", Kind::Nft)] {
        let folder = tempfile::tempdir().unwrap();
        let (active, enabled) = (format!("systemctl is-active {name}.service"), format!("systemctl is-enabled {name}.service"));
        let said = [("systemctl", 3, "inactive"), (&active, 0, "active"), (&enabled, 1, "disabled"), save];
        let look = outside(&Pc::pretend(folder.path()).programs(&said)).unwrap();
        assert_eq!((look.kind, look.on, look.unsure), (kind, false, true));
    }
    let folder = tempfile::tempdir().unwrap();
    let ss = "tcp LISTEN 0 128 0.0.0.0:22 0.0.0.0:* users:((\"sshd\",pid=1,fd=3))";
    let look = outside(&Pc::pretend(folder.path()).programs(&[("ss", 0, ss)])).unwrap();
    assert_eq!((look.known, look.listens), (false, vec!["tcp port 22  sshd".into()]));
}

// ---- changing something ----

const WISH: Wish = Wish { verdict: Verdict::Allow, way: Way::In, about: About::Everything, who: "", card: "", kept: true };

#[test]
fn a_rule_for_ports() {
    let look = Look::default();
    let ask = |ports, protocol, who| Wish { about: About::Ports(ports, protocol), who, ..WISH }.ask(&look);
    let asked = ask("53, 8000 - 8010", Protocol::Both, "192.168.1.20/24").unwrap();
    assert_eq!(asked.action, "firewall rule allow in tcp:53,udp:53,tcp:8000-8010,udp:8000-8010 192.168.1.0/24 any kept");
    assert_eq!((asked.what.as_str(), asked.who.as_deref()), ("tcp 53, udp 53, tcp 8000-8010, udp 8000-8010", Some("192.168.1.0/24")));
    for (from, network) in [
        ("192.168.1.20", "192.168.1.20/32"),
        (" 192.168.1.20/24 ", "192.168.1.0/24"),
        ("192.168.1.20/255.255.0.0", "192.168.0.0/16"),
        ("0.0.0.0/0", "0.0.0.0/0"),
        ("fe80::1:2/64", "fe80::/64"),
        ("2001:db8::1", "2001:db8::1/128"),
    ] {
        assert_eq!(ask("1", Protocol::Udp, from).unwrap().action, format!("firewall rule allow in udp:1 {network} any kept"));
    }
    for ports in ["", "0", "70000", "20-10", "ssh", "1;2", "22,", "22 80", "+22", "022", "1-2-3"] {
        assert!(ask(ports, Protocol::Tcp, "").is_err(), "{ports}");
    }
    for from in ["here", "192.0.2.300", "192.0.2.0/33", "0.0.0.0/0 x", "192.0.2.0/255.0.255.0", "::1/129", "::1/255.0.0.0", "192.0.2.0/", "-x"] {
        assert!(ask("22", Protocol::Tcp, from).is_err(), "{from}");
    }
    let other = Wish { verdict: Verdict::Reject, way: Way::Out, about: About::Known("tcp:22"), card: "wg0", kept: false, ..WISH };
    assert_eq!(other.ask(&look).unwrap().action, "firewall rule reject out tcp:22 any wg0 now");
    assert!(Wish { about: About::Known("tcp:22 x"), ..WISH }.ask(&look).is_err());
}

#[test]
fn a_rule_for_a_name_or_for_everything() {
    let (ufw, zones) = (of_text(UFW), of_text(FIREWALLD));
    let named = |name, look| Wish { about: About::Named(name), ..WISH }.ask(look).map(|asked| asked.action);
    assert_eq!(named("Nginx Full", &ufw).unwrap(), "firewall rule allow in app=TmdpbnggRnVsbA== any any kept");
    assert_eq!(named("samba", &zones).unwrap(), "firewall rule allow in service=samba any any kept");
    assert!(named("nobody", &zones).unwrap_err().contains("nobody"));
    assert!(WISH.ask(&ufw).is_err());
    let blocks = Wish { verdict: Verdict::Deny, who: "192.0.2.7", ..WISH };
    assert_eq!(blocks.ask(&ufw).unwrap().action, "firewall rule deny in any 192.0.2.7/32 any kept");
    assert!(Wish { verdict: Verdict::Limit, ..blocks }.ask(&ufw).is_err());
}

#[test]
fn the_known_uses_are_right() {
    for (_, ports) in uses() {
        let sound = |spec: &str| {
            spec.split_once(':').is_some_and(|(kind, ports)| {
                ["tcp", "udp"].contains(&kind) && Wish { about: About::Ports(ports, Protocol::Tcp), ..WISH }.ask(&Look::default()).is_ok()
            })
        };
        assert!(ports.split(',').all(sound), "{ports}");
        assert!(Wish { about: About::Known(ports), ..WISH }.ask(&Look::default()).is_ok());
    }
}

#[test]
fn what_happens_to_all_else() {
    let ufw = of_text(UFW);
    let same = [(Way::In, Verdict::Deny), (Way::Out, Verdict::Allow), (Way::Through, Verdict::Deny)];
    assert_eq!(usual(&ufw, &same, "low"), None);
    let new = [(Way::In, Verdict::Reject), (Way::Out, Verdict::Deny)];
    assert_eq!(usual(&ufw, &new, "off").unwrap(), "firewall usual in=reject out=deny log=off");
    assert_eq!(usual(&ufw, &[], "x"), None);
    let nft = of_text(NFT); // which has nothing yet for what goes out
    assert_eq!(usual(&nft, &[(Way::In, Verdict::Allow), (Way::Out, Verdict::Allow)], "off").unwrap(), "firewall usual in=allow");
    assert_eq!(usual(&nft, &[(Way::Out, Verdict::Deny)], "").unwrap(), "firewall usual out=deny");
    let look = of_text(FIREWALLD);
    assert_eq!(main_zone(&look, "home", "all").unwrap(), "firewall usual zone=home log=all");
    assert_eq!((main_zone(&look, "public", "off"), main_zone(&look, "a b", "x")), (None, None));
}

#[test]
fn more_of_firewalld() {
    let look = of_text(FIREWALLD);
    let base = Forward { zone: "home", port: "80", protocol: Protocol::Tcp, to_port: "8080", to: "", kept: true };
    assert_eq!(base.ask().unwrap(), "firewall forward home tcp:80 8080 any kept");
    let far = Forward { protocol: Protocol::Udp, to_port: "", to: "192.0.2.5", kept: false, ..base };
    assert_eq!(far.ask().unwrap(), "firewall forward home udp:80 any 192.0.2.5 now");
    assert!(Forward { to: "", ..far }.ask().is_err() && Forward { to: "192.0.2.0/24", ..far }.ask().is_err());
    assert_eq!(rich("home", " rule accept ", true).unwrap(), format!("firewall rich home {} kept", base64_word("rule accept")));
    assert!(rich("home", "accept", true).is_err() && rich("home", "rule\naccept", true).is_err());
    assert_eq!(new_zone(&look, "games").unwrap(), "firewall new-zone games");
    for name in ["", "a b", "home", "a-name-that-is-too-long"] {
        assert!(new_zone(&look, name).is_err(), "{name}");
    }
    assert_eq!(
        (card("home", "enp3s0"), source("home", "10.1.2.3/8").unwrap()),
        ("firewall card home enp3s0".into(), "firewall source home 10.0.0.0/8".into())
    );
    assert!(source("home", "").is_err());
    let zone = |name: &str| look.zones.iter().find(|z| z.name == name).unwrap();
    assert_eq!(zone("home").change(Target::Drop), "firewall target home DROP");
    assert_eq!((zone("home").delete(), zone("mine").delete().as_deref()), (None, Some("firewall delete-zone mine")));
    assert_eq!(zone("libvirt").without("10.0.0.0/8").unwrap(), "firewall remove libvirt source 10.0.0.0/8");
    assert_eq!(zone("libvirt").without("x y"), None);
}

#[test]
fn the_network_and_the_cards() {
    let folder = tempfile::tempdir().unwrap();
    let routes = "172.17.0.0/16 dev docker0 proto kernel src 172.17.0.1\n169.254.0.0/16 dev enp3s0 metric 1000\n10.0.0.0/8 dev mine proto kernel\n\
                  192.168.1.1 dev enp3s0\n192.168.1.0/24 dev enp3s0 proto kernel src 192.168.1.5\n";
    let pc = Pc::pretend(folder.path()).programs(&[("ip", 0, routes)]);
    for card in ["mine/bridge", "lo", "wlp2s0", "enp3s0"] {
        std::fs::create_dir_all(pc.path(format!("/sys/class/net/{card}"))).unwrap();
    }
    assert_eq!(own_network(&pc).as_deref(), Some("192.168.1.0/24"));
    assert_eq!(cards(&pc), ["enp3s0", "mine", "wlp2s0"]);
    assert_eq!(own_network(&Pc::pretend(folder.path())), None);
}

#[test]
fn a_firewall_that_says_it_differently() {
    let noted = |text: &str| {
        let top = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(top.path());
        let lines: Vec<&str> = text.lines().collect();
        understood(&pc, &lines, &read(&lines));
        odd::at(&pc, "FIREWALL").len()
    };
    for (text, count) in [
        ("@@ kind ufw on\n@@ ufw\nStatus: active\nDefault: deny (incoming), allow (outgoing), disabled (routed)\n@@ numbered\nStatus: active", 0),
        ("@@ kind ufw off\n@@ ufw\nStatus: inactive", 0),
        ("@@ kind ufw on\n@@ ufw\nFirewall: active", 1),
        (
            "@@ kind ufw on\n@@ ufw\nStatus: active\nDefault: deny (incoming), allow (outgoing), disabled (routed)\n@@ numbered\n[ 1] permits 22/tcp",
            1,
        ),
        ("@@ kind firewalld on\n@@ now\npublic (default, active)\n  target: default\n  services: ssh", 0),
        ("@@ kind firewalld on\n@@ now\n{\"zones\": 1}", 1),
        ("@@ kind nftables on\n@@ nft\ntable inet filter {\n}", 0),
        ("@@ kind nftables on\n@@ nft\n{\"nftables\": []}", 1),
        ("@@ kind nftables on\n@@ nft", 0),
        ("@@ kind iptables on\n@@ ip4\n# x\n*filter\n:INPUT DROP [0:0]\n-A INPUT -j ACCEPT\nCOMMIT\n@@ ip6\n*filter\nCOMMIT", 0),
        ("@@ kind iptables on\n@@ ip4\n*filter\nCOMMIT\n@@ ip6\n{\"tables\": []}", 1),
        ("", 0),
    ] {
        assert_eq!(noted(text), count, "{text}");
    }
}

/// ufw gives "To" 26 letters. One that is longer has a single blank behind it.
#[test]
fn ufw_rules_with_a_long_name() {
    let text = "@@ kind ufw on\n@@ ufw\nStatus: active\nDefault: deny (incoming)\n@@ numbered\nStatus: active\n\n\
        [ 1] 1714:1764/udp on wlp0s20f3 ALLOW IN    Anywhere                  \n\
        [ 2] 1714:1764/tcp on enp3s0    ALLOW IN    Anywhere                  \n\
        [ 3] 1714:1764/udp (v6) on wlp0s20f3 ALLOW IN    Anywhere (v6)             \n\
        [ 4] 1714:1764/tcp (v6) on enp3s0 ALLOW IN    Anywhere (v6)             \n\
        [ 5] something of tomorrow\n";
    let look = read(&text.lines().collect::<Vec<_>>());
    let rows: Vec<_> = look.rules.iter().map(|r| (r.what.as_str(), r.remove.as_ref().map_or(0, |r| r.split(' ').count() - 2))).collect();
    assert_eq!(rows, [("1714:1764/udp on wlp0s20f3", 2), ("1714:1764/tcp on enp3s0", 2), ("[ 5] something of tomorrow", 0)]);
}
