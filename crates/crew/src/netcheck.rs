// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Why there is no internet, or a bad one: follows the way out step by step, from this PC over the router and the provider to the names and the web
//! pages, and says at which of them it ends. It changes nothing, and works with and without NetworkManager.

use std::io::{self, Read};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, UdpSocket};
use std::sync::{Arc, LazyLock, Mutex, mpsc};
use std::time::{Duration, Instant};

use regex::Regex;

use crate::looks::{Look, Verdict};
use crate::pc::{MISSING, Pc};
use crate::report::Report;
use crate::step::Mark;
use crate::{live, text, tr, web};

/// Two well-known DNS servers that answer to everybody, from different companies.
pub const OUTSIDE: [Ipv4Addr; 2] = [Ipv4Addr::new(1, 1, 1, 1), Ipv4Addr::new(9, 9, 9, 9)];
const OUTSIDE_V6: Ipv6Addr = Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111);
/// GNOME keeps this page for the question whether a network has a sign-in page. It always says the same.
pub const PAGE_HOST: &str = "nmcheck.gnome.org";
const PAGE: &str = "/check_network_status.txt";
const PAGE_SAYS: &str = "NetworkManager is online";
/// Another name to look up. The app asks there for new releases too.
pub const OTHER_NAME: &str = "github.com";

/// Packets for one address.
const TIMES: u32 = 10;
/// From here on, the way is slow: milliseconds to the router, to the outside, and for a name.
const SLOW_ROUTER: f64 = 60.0;
const SLOW_OUTSIDE: f64 = 200.0;
const SLOW_NAME: f64 = 1000.0;
/// Weaker than this (dBm), Wi-Fi gets slow and loses packets.
const WEAK: f64 = -75.0;
/// Seconds that the clock can be off before secure pages refuse.
const CLOCK_OFF: f64 = 300.0;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
enum Answers {
    #[default]
    Unknown,
    Well,
    /// Some packets get lost, or it takes long.
    Badly,
    No,
}

/// How far it got, for the steps after it and for the verdict.
#[derive(Debug, Clone, Default)]
struct Way {
    card: Option<Card>,
    /// The router, and the card that leads to it.
    gateway: Option<IpAddr>,
    /// There is a way out at all.
    route: bool,
    vpn: Option<String>,
    router: Answers,
    outside: Answers,
    names: Answers,
    /// Names are found when another server is asked than the one that is set.
    names_elsewhere: bool,
    page: Option<Page>,
    /// Names are found, but not the one of the page that is there for this question. Filters against trackers do that.
    page_blocked: bool,
    clock: Option<f64>,
    /// The session goes online over a proxy.
    proxy: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
struct Card {
    name: String,
    wifi: bool,
    up: bool,
    /// Megabits.
    speed: Option<i64>,
    /// dBm.
    signal: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Page {
    Right,
    /// Something else came: most likely a page to sign in.
    Other,
    None,
}

/// A way out: the card, the router if there is one, and how much it is preferred.
#[derive(Debug, Clone, PartialEq)]
struct Route {
    card: String,
    gateway: Option<IpAddr>,
    metric: u32,
}

// ---------- what can be read ----------

fn routes(pc: &Pc) -> Vec<Route> {
    let mut found = vec![];
    for row in pc.read("/proc/net/route").unwrap_or_default().lines().skip(1) {
        let words: Vec<&str> = row.split_whitespace().collect();
        let [card, "00000000", gateway, flags, _, _, metric, "00000000", ..] = words[..] else { continue };
        let flags = u32::from_str_radix(flags, 16).unwrap_or(0);
        if flags & 1 == 0 || flags & 0x200 != 0 {
            continue; // not in use, or there to refuse
        }
        // the bytes stand the wrong way round
        let gateway = u32::from_str_radix(gateway, 16).map(|n| Ipv4Addr::from(n.swap_bytes())).ok().filter(|a| !a.is_unspecified());
        found.push(Route { card: card.into(), gateway: gateway.map(IpAddr::V4), metric: metric.parse().unwrap_or(0) });
    }
    found.sort_by_key(|r| r.metric);
    let mut newer: Vec<Route> = vec![];
    for row in pc.read("/proc/net/ipv6_route").unwrap_or_default().lines() {
        let words: Vec<&str> = row.split_whitespace().collect();
        let [to, "00", _, _, gateway, metric, _, _, flags, card] = words[..] else { continue };
        let refuses = u32::from_str_radix(flags, 16).unwrap_or(0) & 0x200 != 0;
        if card == "lo" || refuses || to.bytes().any(|b| b != b'0') {
            continue;
        }
        let gateway = u128::from_str_radix(gateway, 16).map(Ipv6Addr::from).ok().filter(|a| !a.is_unspecified());
        newer.push(Route { card: card.into(), gateway: gateway.map(IpAddr::V6), metric: u32::from_str_radix(metric, 16).unwrap_or(0) });
    }
    newer.sort_by_key(|r| r.metric);
    found.extend(newer);
    found
}

/// The cards that lead to the internet, without tunnels.
pub fn ways_out(pc: &Pc) -> Vec<String> {
    routes(pc).into_iter().map(|way| way.card).filter(|card| !is_tunnel(pc, card)).collect()
}

/// The routers that they lead to.
pub fn routers(pc: &Pc) -> Vec<IpAddr> {
    routes(pc).into_iter().filter(|way| !is_tunnel(pc, &way.card)).filter_map(|way| way.gateway).collect()
}

/// A tunnel, such as that of a VPN.
fn is_tunnel(pc: &Pc, card: &str) -> bool {
    let at = pc.path("/sys/class/net").join(card);
    at.join("tun_flags").exists()
        || std::fs::read_to_string(at.join("uevent")).is_ok_and(|text| text.contains("DEVTYPE=wireguard"))
        || ["wg", "tun", "ppp", "proton", "nordlynx", "tailscale"].iter().any(|start| card.starts_with(start))
}

fn cards(pc: &Pc) -> Vec<Card> {
    let strengths = pc.read("/proc/net/wireless").unwrap_or_default();
    let strength = |name: &str| {
        let row = strengths.lines().find_map(|row| row.trim_start().strip_prefix(name)?.strip_prefix(':'))?;
        row.split_whitespace().nth(2)?.trim_end_matches('.').parse::<f64>().ok().filter(|v| (-120.0..0.0).contains(v))
    };
    let mut all = vec![];
    for at in pc.list("/sys/class/net") {
        let word = |name: &str| std::fs::read_to_string(at.join(name)).map(|t| t.trim().to_string()).unwrap_or_default();
        let name = at.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if !at.join("device").exists() {
            continue; // made by a program
        }
        let wifi = at.join("wireless").exists() || at.join("phy80211").exists();
        let up = word("operstate") == "up" || word("operstate") == "unknown" && word("carrier") == "1";
        let speed = word("speed").parse().ok().filter(|n| *n > 0 && up && !wifi);
        all.push(Card { signal: strength(&name).filter(|_| wifi && up), name, wifi, up, speed });
    }
    all
}

/// Is Wi-Fi switched off, by a key or in the settings? None: it isn't.
fn wifi_blocked(pc: &Pc) -> Option<bool> {
    let of = |at: &std::path::Path, name: &str| std::fs::read_to_string(at.join(name)).map(|t| t.trim().to_string()).unwrap_or_default();
    let all: Vec<_> = pc.list("/sys/class/rfkill").into_iter().filter(|at| of(at, "type") == "wlan").collect();
    if all.iter().any(|at| of(at, "hard") == "1") {
        return Some(true);
    }
    all.iter().any(|at| of(at, "soft") == "1").then_some(false)
}

/// The DNS servers that are set, where the PC says it.
fn servers(pc: &Pc) -> Vec<String> {
    let of = |text: String| -> Vec<String> {
        text.lines().filter_map(|row| row.trim().strip_prefix("nameserver ")).map(|s| s.trim().to_string()).collect()
    };
    let named = of(pc.read("/etc/resolv.conf").unwrap_or_default());
    if named.iter().any(|s| s == "127.0.0.53" || s == "127.0.0.54") {
        // systemd-resolved stands between, and writes down whom it asks
        let behind = of(pc.read("/run/systemd/resolve/resolv.conf").unwrap_or_default());
        if !behind.is_empty() {
            return behind;
        }
    }
    named
}

// ---------- what only the network can answer ----------

#[derive(Debug, Clone, PartialEq, Default)]
struct Pinged {
    sent: u32,
    came: u32,
    /// Milliseconds: the usual time, and how much it changes.
    usual: Option<f64>,
    changes: Option<f64>,
}

impl Pinged {
    fn lost(&self) -> u32 {
        self.sent.saturating_sub(self.came)
    }
    fn judge(&self, slow: f64) -> Answers {
        match () {
            () if self.sent == 0 => Answers::Unknown,
            () if self.came == 0 => Answers::No,
            () if self.lost() * 100 >= self.sent * 20 || self.usual.is_some_and(|ms| ms > slow) => Answers::Badly,
            () => Answers::Well,
        }
    }
    fn words(&self) -> String {
        let time = self.usual.map(milliseconds).unwrap_or_default();
        match (self.lost(), time.is_empty()) {
            (0, false) => time,
            (0, true) => tr!("it answers"),
            (n, true) => tr!("{n} of {all} packets got lost", n, all = self.sent),
            (n, false) => tr!("{n} of {all} packets got lost, {time}", n, all = self.sent, time),
        }
    }
}

fn milliseconds(ms: f64) -> String {
    if ms < 10.0 { format!("{ms:.1} ms") } else { format!("{ms:.0} ms") }
}

/// What `ping` prints at its end, from iputils and from busybox.
fn ping_said(out: &str) -> Pinged {
    static COUNTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+) packets transmitted, (\d+) (?:packets )?received").expect("a good pattern"));
    static TIMES: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"min/avg/max(?:/mdev)? = [\d.]+/([\d.]+)/[\d.]+(?:/([\d.]+))?").expect("a good pattern"));
    let Some(counts) = COUNTS.captures(out) else { return Pinged::default() };
    let times = TIMES.captures(out);
    let time = |n: usize| times.as_ref().and_then(|t| t.get(n)).and_then(|t| t.as_str().parse().ok());
    Pinged { sent: counts[1].parse().unwrap_or(0), came: counts[2].parse().unwrap_or(0), usual: time(1), changes: time(2) }
}

/// Without `ping`, or where it isn't allowed: nothing was sent.
fn ping(pc: &Pc, to: &IpAddr, card: Option<&str>) -> Pinged {
    let mut address = to.to_string();
    if let (IpAddr::V6(v6), Some(card)) = (to, card)
        && v6.segments()[0] & 0xffc0 == 0xfe80
    {
        address += &format!("%{card}"); // such an address is only valid behind one card
    }
    let times = TIMES.to_string();
    let (code, out) = pc.run_for(20.0, ["ping", "-n", "-q", "-c", &times, "-i", "0.2", "-W", "2", &address]);
    if code == MISSING { Pinged::default() } else { ping_said(&out) }
}

/// Milliseconds until something answered there. A refusal is an answer too.
fn connect(pc: &Pc, to: SocketAddr) -> Option<f64> {
    if pc.made_up() {
        let (code, out) = pc.run(["connect", &to.to_string()]);
        return out.parse().ok().filter(|_| code == 0);
    }
    let begun = Instant::now();
    match TcpStream::connect_timeout(&to, Duration::from_secs(3)) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {}
        Err(_) => return None,
    }
    Some(begun.elapsed().as_secs_f64() * 1000.0)
}

/// Looks up a name the way every program does. How long it took, or nothing when it wasn't found.
fn look_up(pc: &Pc, name: &'static str) -> Option<f64> {
    let begun = pc.steady();
    let took = || (pc.steady() - begun) * 1000.0;
    let (code, out) = pc.run_for(12.0, ["getent", "ahosts", name]);
    if code != MISSING || pc.made_up() {
        return (code == 0 && !out.is_empty()).then(took);
    }
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        use std::net::ToSocketAddrs;
        let _ = send.send((name, 443).to_socket_addrs().is_ok_and(|mut all| all.next().is_some()));
    });
    receive.recv_timeout(Duration::from_secs(12)).unwrap_or(false).then(took)
}

/// A question for the address of a name, as it goes over the line.
fn question(id: u16, name: &str) -> Vec<u8> {
    let mut out = id.to_be_bytes().to_vec();
    out.extend([1, 0, 0, 1, 0, 0, 0, 0, 0, 0]); // one question, and whoever is asked may ask others
    for part in name.split('.') {
        out.push(part.len() as u8);
        out.extend(part.bytes());
    }
    out.extend([0, 0, 1, 0, 1]); // an IPv4 address on the internet
    out
}

/// Is this the answer to that question, with something in it?
fn answered(id: u16, answer: &[u8]) -> bool {
    answer.len() > 12 && answer[..2] == id.to_be_bytes() && answer[2] & 0x80 != 0 && answer[3] & 0x0f == 0 && answer[6..8] != [0, 0]
}

/// Asks one DNS server directly, past everything that is set on this PC.
fn ask_server(pc: &Pc, server: IpAddr, name: &str) -> bool {
    if pc.made_up() {
        return pc.run(["ask", &server.to_string(), name]).0 == 0;
    }
    let id = (std::process::id() as u16) ^ (Instant::now().elapsed().subsec_nanos() as u16) ^ 0x5a5a;
    let ask = || -> io::Result<bool> {
        let socket = UdpSocket::bind(if server.is_ipv4() { SocketAddr::from(([0; 4], 0)) } else { SocketAddr::from(([0u16; 8], 0)) })?;
        socket.set_read_timeout(Some(Duration::from_secs(3)))?;
        socket.connect((server, 53))?;
        socket.send(&question(id, name))?;
        let mut answer = [0; 1500];
        let n = socket.recv(&mut answer)?;
        Ok(answered(id, &answer[..n]))
    };
    ask().unwrap_or(false) || ask().unwrap_or(false)
}

/// Opens the page that always says the same. With the time that its server has.
fn open_page(pc: &Pc) -> (Page, Option<f64>) {
    // a page to sign in comes in place of the right one, or the way to it does. An error is only that
    let judge = |status: u16, body: &str| match status {
        204 => Page::Right,
        200 if body.contains(PAGE_SAYS) => Page::Right,
        200 | 300..400 | 511 => Page::Other,
        _ => Page::None,
    };
    if pc.made_up() {
        let (code, out) = pc.run(["page", PAGE_HOST]);
        let (date, body) = out.split_once('\n').unwrap_or(("", &out));
        return if code == 0 {
            (judge(pc.env("PAGE_CODE").and_then(|code| code.parse().ok()).unwrap_or(200), body), date.parse().ok())
        } else {
            (Page::None, None)
        };
    }
    let Ok(agent) =
        web::agent(pc, PAGE_HOST, 10, |config| config.https_only(false).max_redirects(0).max_redirects_will_error(false).http_status_as_error(false))
    else {
        return (Page::None, None);
    };
    let Ok(mut answer) = agent.get(format!("http://{PAGE_HOST}{PAGE}")).call() else { return (Page::None, None) };
    let date = answer.headers().get("date").and_then(|d| d.to_str().ok()).and_then(web::http_date);
    let mut body = String::new();
    let _ = answer.body_mut().as_reader().take(4096).read_to_string(&mut body);
    (judge(answer.status().as_u16(), &body), date)
}

// ---------- the steps ----------

type Shared = Arc<Mutex<Way>>;

fn know(way: &Shared) -> std::sync::MutexGuard<'_, Way> {
    way.lock().unwrap_or_else(|e| e.into_inner())
}

fn this_pc(pc: &Pc, way: &mut Way) -> Report {
    let title = tr!("This PC");
    let (all, routes) = (cards(pc), routes(pc));
    let real = |r: &&Route| !is_tunnel(pc, &r.card);
    // a PC that dials in by itself has nothing else
    let dials = |r: &&Route| r.card.starts_with("ppp");
    let first = routes.iter().find(|r| r.gateway.is_some() && real(r)).or_else(|| routes.iter().find(real)).or_else(|| routes.iter().find(dials));
    way.route = !routes.is_empty();
    way.vpn = pc.list("/sys/class/net").iter().filter_map(|at| at.file_name()?.to_str().map(String::from)).find(|name| {
        is_tunnel(pc, name)
            && first.is_none_or(|r| r.card != *name)
            && pc.word(format!("/sys/class/net/{name}/operstate")) != "down"
            && pc.word(format!("/sys/class/net/{name}/carrier")) != "0"
    });
    way.gateway = first.and_then(|r| r.gateway);
    way.card = first
        .and_then(|r| all.iter().find(|c| c.name == r.card).cloned().or_else(|| Some(Card { name: r.card.clone(), up: true, ..Card::default() })));
    let mut details: Vec<String> = all
        .iter()
        .map(|c| {
            let kind = if c.wifi { tr!("Wi-Fi") } else { tr!("Cable") };
            let state = if c.up { tr!("connected") } else { tr!("not connected") };
            format!("{} ({kind}): {state}", c.name)
        })
        .collect();
    let named = servers(pc);
    if !named.is_empty() {
        details.push(tr!("DNS servers: {list}", list = named.join(", ")));
    }
    if let Some(gateway) = way.gateway {
        details.push(tr!("Router: {gateway}", gateway = gateway.to_string()));
    }
    if let Some(vpn) = &way.vpn {
        details.push(tr!("A VPN or another tunnel is on: {vpn}", vpn));
    }
    let report = |mark, words: String| Report::new(title.clone(), mark, words).details(details.join("\n")).go("NETWORK");
    let Some(card) = &way.card else {
        let words = match (all.iter().any(|c| c.up), all.iter().any(|c| c.wifi), wifi_blocked(pc)) {
            (true, ..) => tr!("It is connected, but got no address and no way out from the router"),
            (_, true, Some(true)) => tr!("No cable, and Wi-Fi is switched off by a key or a switch on the PC"),
            (_, true, Some(false)) => tr!("No cable, and Wi-Fi is switched off in the settings"),
            (_, true, None) => tr!("Not connected: no cable is plugged in, and Wi-Fi has joined no network"),
            (_, false, _) if all.is_empty() => tr!("No network card was found. Its driver may be missing"),
            _ => tr!("Not connected: no cable is plugged in"),
        };
        return report(Mark::Warn, words);
    };
    let name = &card.name;
    let (mark, words) = match (card.wifi, card.signal, card.speed) {
        (true, Some(signal), _) if signal < WEAK => {
            (Mark::Warn, tr!("Connected by Wi-Fi ({name}), but the signal is weak: {signal} dBm", name, signal))
        }
        (true, Some(signal), _) => (Mark::Ok, tr!("Connected by Wi-Fi ({name}), signal {signal} dBm", name, signal)),
        (true, ..) => (Mark::Ok, tr!("Connected by Wi-Fi ({name})", name)),
        (false, _, Some(speed)) if speed <= 100 => (
            Mark::Info,
            tr!("Connected by cable ({name}), but only with {speed} Mbit/s. A damaged cable or an old socket can cause that", name, speed),
        ),
        (false, _, Some(speed)) => (Mark::Ok, tr!("Connected by cable ({name}), {speed} Mbit/s", name, speed)),
        _ => (Mark::Ok, tr!("Connected ({name})", name)),
    };
    report(mark, words)
}

fn router(pc: &Pc, way: &mut Way) -> Option<Report> {
    let card = way.card.clone()?;
    let title = tr!("Router");
    let Some(gateway) = way.gateway else {
        return Some(Report::new(title, Mark::Info, tr!("The way out doesn't lead over a router here ({name})", name = card.name)));
    };
    let said = ping(pc, &gateway, Some(&card.name));
    way.router = said.judge(SLOW_ROUTER);
    let mut asked_otherwise = false;
    if said.came == 0 && [53, 80, 443].iter().any(|port| connect(pc, SocketAddr::new(gateway, *port)).is_some()) {
        (way.router, asked_otherwise) = (Answers::Well, true);
    }
    // some never answer to a ping. The PC still knows whether the card of the router is there
    let there = known_neighbour(pc, &gateway);
    if way.router != Answers::Well && said.came == 0 && there {
        (way.router, asked_otherwise) = (Answers::Unknown, true);
    } else if way.router == Answers::Unknown && said.sent == 0 {
        way.router = Answers::No; // without ping. The ports have asked for its card by now
    }
    let mut details = vec![tr!("Asked: {address}", address = gateway.to_string())];
    if said.sent > 0 {
        details.push(tr!("{came} of {sent} packets came back.", came = said.came, sent = said.sent));
    }
    details.extend(said.changes.map(|ms| tr!("The time changes by {time}.", time = milliseconds(ms))));
    let (mark, words) = match way.router {
        Answers::Well if asked_otherwise => (Mark::Ok, tr!("It is there")),
        Answers::Well => (Mark::Ok, tr!("It answers: {words}", words = said.words())),
        Answers::Badly if card.wifi => {
            (Mark::Warn, tr!("The connection to it is bad: {words}. Try it closer to the router or with a cable", words = said.words()))
        }
        Answers::Badly => (Mark::Warn, tr!("The connection to it is bad: {words}. Try another cable or socket", words = said.words())),
        Answers::Unknown => (Mark::Info, tr!("It is there, but doesn't answer to a ping. Many are set like that")),
        Answers::No => (Mark::Warn, tr!("It doesn't answer")),
    };
    Some(Report::new(title, mark, words).details(details.join("\n")))
}

/// Did the card with this address say hello lately?
fn known_neighbour(pc: &Pc, address: &IpAddr) -> bool {
    let table = pc.read("/proc/net/arp").unwrap_or_default();
    let old = table.lines().skip(1).map(|row| row.split_whitespace().collect::<Vec<_>>()).any(|row| {
        // 2: it is complete
        row.first() == Some(&address.to_string().as_str()) && row.get(2) == Some(&"0x2") && row.get(3).is_some_and(|mac| *mac != "00:00:00:00:00:00")
    });
    old || address.is_ipv6() && {
        let (code, out) = pc.run_for(5.0, ["ip", "-6", "neigh", "show", &address.to_string()]);
        code == 0 && out.contains("lladdr") && !out.contains("FAILED")
    }
}

fn outside(pc: &Pc, way: &mut Way) -> Option<Report> {
    if !way.route {
        return None;
    }
    let title = tr!("Internet connection");
    let said: Vec<(Ipv4Addr, Pinged)> = std::thread::scope(|scope| {
        let all = OUTSIDE.map(|to| (to, scope.spawn(move || ping(pc, &IpAddr::V4(to), None))));
        all.into_iter().map(|(to, thread)| (to, thread.join().unwrap_or_default())).collect()
    });
    let mut details: Vec<String> = vec![];
    for (to, one) in &said {
        details.push(if one.sent > 0 { format!("{to}: {}", if one.came > 0 { one.words() } else { tr!("no answer") }) } else { format!("{to}: -") });
    }
    // the better one counts: a single server can have a bad day
    let better = |a: &&Pinged, b: &&Pinged| {
        let slow = |one: &Pinged| one.usual.unwrap_or(f64::MAX);
        b.came.cmp(&a.came).then(slow(a).total_cmp(&slow(b)))
    };
    let best = said.iter().map(|(_, one)| one).min_by(better).cloned().unwrap_or_default();
    way.outside = best.judge(SLOW_OUTSIDE);
    let mut otherwise = None;
    let mut newer = routes(pc).iter().any(|r| matches!(r.gateway, Some(IpAddr::V6(_))));
    if best.came == 0 {
        otherwise = OUTSIDE.iter().find_map(|to| connect(pc, SocketAddr::from((*to, 443))));
        if otherwise.is_none() && newer {
            otherwise = connect(pc, SocketAddr::from((OUTSIDE_V6, 443)));
            if otherwise.is_some() {
                newer = false; // it is known already
                details.push(tr!("Only IPv6 works here."));
            }
        }
        way.outside = if otherwise.is_some() { Answers::Well } else { Answers::No };
    }
    let mut mark = Mark::Ok;
    let mut words = match (way.outside, otherwise) {
        (Answers::Well | Answers::Unknown, Some(ms)) => tr!("It works: {words}", words = milliseconds(ms)),
        (Answers::Well | Answers::Unknown, None) => tr!("It works: {words}", words = best.words()),
        (Answers::Badly, _) => {
            mark = Mark::Warn;
            tr!("It works badly: {words}", words = best.words())
        }
        (Answers::No, _) => {
            mark = Mark::Warn;
            tr!("Nothing behind the router answers")
        }
    };
    if way.outside != Answers::No && newer {
        if connect(pc, SocketAddr::from((OUTSIDE_V6, 443))).is_some() {
            details.push(tr!("IPv6 works too."));
        } else {
            mark = Mark::Warn;
            words += &tr!(". IPv6 is set up but doesn't work, so pages can open slowly");
        }
    }
    if way.outside == Answers::No || way.outside == Answers::Badly {
        let (code, out) = pc.run_for(20.0, ["tracepath", "-n", "-m", "6", &OUTSIDE[0].to_string()]);
        if code != MISSING && !out.is_empty() {
            details.extend([String::new(), tr!("The way there, as far as it can be seen:"), out]);
        }
    }
    Some(Report::new(title, mark, words).details(details.join("\n")))
}

fn names(pc: &Pc, way: &mut Way) -> Option<Report> {
    if !way.route {
        return None;
    }
    let title = tr!("Names (DNS)");
    let asked = [PAGE_HOST, OTHER_NAME];
    let took: Vec<Option<f64>> = asked.iter().map(|name| look_up(pc, name)).collect();
    let set = servers(pc);
    let mut details = vec![];
    if !set.is_empty() {
        details.push(tr!("DNS servers: {list}", list = set.join(", ")));
    }
    for (name, ms) in asked.iter().zip(&took) {
        details.push(format!("{name}: {}", ms.map_or_else(|| tr!("not found"), milliseconds)));
    }
    let slowest = took.iter().flatten().copied().fold(0.0, f64::max);
    if took.iter().any(Option::is_some) {
        let slow = slowest > SLOW_NAME;
        way.names = if slow { Answers::Badly } else { Answers::Well };
        way.page_blocked = took[0].is_none();
        let words = if slow {
            tr!("Finding the address of a page takes long: {time}. Another DNS server can help", time = milliseconds(slowest))
        } else if way.page_blocked {
            tr!("Addresses of pages are found, but not that of the test page. A DNS filter can block it")
        } else {
            tr!("Addresses of pages are found")
        };
        return Some(Report::new(title, if slow { Mark::Warn } else { Mark::Ok }, words).details(details.join("\n")).go("NETWORK"));
    }
    way.names = Answers::No;
    way.names_elsewhere = OUTSIDE.iter().any(|to| ask_server(pc, IpAddr::V4(*to), OTHER_NAME));
    let (mark, words) = match (way.names_elsewhere, way.outside) {
        (true, _) => {
            (Mark::Warn, tr!("The DNS server that is set finds no addresses, but another one does. Choose another one on the page Connections"))
        }
        (false, Answers::No) => (Mark::Info, tr!("Nothing can be found without a connection")),
        _ => (Mark::Warn, tr!("No DNS server answers. A firewall, a VPN or the router can block them")),
    };
    Some(Report::new(title, mark, words).details(details.join("\n")).go("NETWORK"))
}

fn pages(pc: &Pc, way: &mut Way) -> Option<Report> {
    way.proxy = web::has_proxy(pc, PAGE_HOST);
    if !way.route || way.names == Answers::No {
        return None;
    }
    let title = tr!("Web pages");
    if way.page_blocked {
        return Some(Report::new(title, Mark::Info, tr!("Not tried, because the address of the test page isn't found")));
    }
    let (page, at) = open_page(pc);
    way.page = Some(page);
    way.clock = at.map(|at| pc.now() - at).filter(|off| off.abs() > CLOCK_OFF);
    let (mark, words) = match (page, way.clock) {
        (Page::Right, Some(off)) => {
            let time = text::date(pc.now(), "%Y-%m-%d %H:%M");
            let much = live::minutes(off.abs());
            let words = tr!("They open, but the clock of this PC is {much} off: it says {time}. Secure pages refuse then", much, time);
            return Some(Report::new(title, Mark::Warn, words).go("DATE & TIME"));
        }
        (Page::Right, None) => (Mark::Ok, tr!("They open")),
        (Page::Other, _) => (
            Mark::Warn,
            tr!("Another page came than the one that was asked for. This network most likely wants you to sign in: open any page in your browser"),
        ),
        (Page::None, _) => (Mark::Warn, tr!("They don't open. A firewall, a VPN or a proxy can be in the way")),
    };
    Some(Report::new(title, mark, words).details(tr!("Asked: {address}", address = format!("http://{PAGE_HOST}{PAGE}"))))
}

/// All steps, and what they come to.
pub fn looks() -> (Vec<Look>, Verdict) {
    let way = Shared::default();
    let step = |name: String, run: fn(&Pc, &mut Way) -> Option<Report>| {
        let way = way.clone();
        Look::new(name, move |pc, _| {
            let mut now = know(&way).clone();
            let found = run(pc, &mut now);
            *know(&way) = now;
            found.into_iter().collect()
        })
    };
    let all = vec![
        step(tr!("This PC"), |pc, way| Some(this_pc(pc, way))),
        step(tr!("Router"), router),
        step(tr!("Internet connection"), outside),
        step(tr!("Names (DNS)"), names),
        step(tr!("Web pages"), pages),
    ];
    let end = way.clone();
    (all, Box::new(move |_| Some(verdict(&know(&end)))))
}

fn verdict(way: &Way) -> Report {
    let wrong = |words: String| Report::new(tr!("What it comes to"), Mark::Warn, words);
    let vpn = |words: String| if way.vpn.is_some() { words + " " + &tr!("A VPN is on: try it without.") } else { words };
    let wifi = way.card.as_ref().is_some_and(|c| c.wifi);
    let weak = way.card.as_ref().and_then(|c| c.signal).is_some_and(|signal| signal < WEAK);
    match way {
        Way { card: None, route: false, .. } => wrong(tr!("The trouble is at this PC: it isn't connected to a network. The line below says why.")),
        Way { page: Some(Page::Other), .. } => {
            wrong(tr!("The connection works, but this network wants you to sign in first. Open any page in your browser."))
        }
        Way { page: Some(Page::Right), clock: Some(_), .. } => {
            wrong(tr!("The connection works, but the clock of this PC is wrong. Set it on the page Date & Time."))
        }
        Way { page: Some(Page::Right), router: Answers::Badly, .. } => wrong(if wifi {
            tr!("The internet works, but the Wi-Fi between this PC and the router is bad.")
        } else {
            tr!("The internet works, but the connection between this PC and the router is bad.")
        }),
        Way { page: Some(Page::Right), outside: Answers::Badly, .. } => {
            wrong(vpn(tr!("Up to the router all is well. Behind it packets get lost or are slow: that is the router's line or the provider.")))
        }
        Way { page: Some(Page::Right), names: Answers::Badly, .. } => {
            wrong(tr!("The connection works, but the DNS server is slow. Another one can help."))
        }
        Way { page: Some(Page::Right), .. } if weak => wrong(tr!("The internet works, but the Wi-Fi signal is weak.")),
        Way { page: Some(Page::Right), .. } => {
            let words = tr!("The network works. If one site or one app doesn't, the trouble is there, or a firewall blocks it.");
            Report::new(tr!("What it comes to"), Mark::Ok, words)
        }
        Way { router: Answers::No, outside: Answers::No, .. } => {
            wrong(tr!("The trouble is between this PC and the router, or the router hangs. Switch it off for ten seconds, then on again."))
        }
        Way { proxy: true, .. } => {
            let words = tr!(
                "This session goes online through a proxy, and this check can't look through it. If websites open in your browser, all is well. If not, ask whoever runs the proxy."
            );
            Report::new(tr!("What it comes to"), Mark::Info, words)
        }
        Way { outside: Answers::No, .. } => {
            wrong(vpn(tr!("The router is there, but the internet behind it isn't. Restart the router. If that doesn't help, it is the provider.")))
        }
        Way { names: Answers::No, names_elsewhere: true, .. } => {
            wrong(tr!("The connection works, but the DNS server that is set doesn't. Choose another one on the page Connections."))
        }
        Way { names: Answers::No, .. } => {
            wrong(vpn(tr!("The connection works, but no DNS server can be reached. A firewall or the router can block them.")))
        }
        Way { page_blocked: true, names: Answers::Badly, .. } => {
            wrong(tr!("The connection works, but the DNS server is slow. Another one can help."))
        }
        Way { page_blocked: true, .. } => {
            let words = tr!("The network works as far as this can tell. Only the test page is blocked, most likely by a DNS filter.");
            Report::new(tr!("What it comes to"), Mark::Ok, words)
        }
        _ => wrong(vpn(tr!("The connection works, but web pages don't open. A firewall or a proxy can be in the way."))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::System;
    use tempfile::TempDir;

    const PINGED: &str = "PING 192.168.1.1 (192.168.1.1) 56(84) bytes of data.\n\n--- 192.168.1.1 ping statistics ---\n10 packets transmitted, 10 received, 0% packet loss, time 1810ms\nrtt min/avg/max/mdev = 0.412/0.533/0.702/0.081 ms";
    const LOSSY: &str = "10 packets transmitted, 6 received, 40% packet loss, time 1810ms\nrtt min/avg/max/mdev = 4.4/85.5/240.7/60.1 ms";
    const LOST: &str = "10 packets transmitted, 0 received, 100% packet loss, time 9200ms";
    const GATEWAY: &str = "192.168.1.1";

    /// What a made-up network answers. Everything works until it is changed.
    #[derive(Clone)]
    struct Net {
        router: &'static str,
        outside: &'static str,
        connects: &'static [&'static str],
        names: bool,
        blocked: &'static str,
        asked: bool,
        page: Option<String>,
    }
    fn works() -> Net {
        let page = Some(format!("1000000000\n{PAGE_SAYS}"));
        Net { router: PINGED, outside: PINGED, connects: &[], names: true, blocked: "", asked: true, page }
    }

    fn pc(net: Net, route: bool) -> (Pc, TempDir) {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).at(1e9).answers(move |cmd| {
            let last = *cmd.last()?;
            Some(match cmd[0] {
                "ping" => {
                    let said = if last == GATEWAY { net.router } else { net.outside };
                    if said.is_empty() { return None } else { (i32::from(said == LOST), said.into()) }
                }
                "connect" => (i32::from(!net.connects.iter().any(|to| last.starts_with(to))), "12.5".into()),
                "getent" if net.names && last != net.blocked => (0, "192.0.2.7 STREAM".into()),
                "getent" => (2, String::new()),
                "ask" => (i32::from(!net.asked), String::new()),
                "page" => (i32::from(net.page.is_none()), net.page.clone().unwrap_or_default()),
                "tracepath" => (0, " 1:  192.168.1.1  0.5ms\n 2:  no reply".into()),
                _ => return None,
            })
        });
        pc.put("/sys/class/net/enp5s0/device/vendor", "0x8086");
        pc.put("/sys/class/net/enp5s0/operstate", "up\n");
        pc.put("/sys/class/net/enp5s0/speed", "1000\n");
        pc.put("/etc/resolv.conf", "nameserver 192.168.1.1\n");
        let head = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n";
        let way = if route { "enp5s0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0\n" } else { "" };
        pc.put("/proc/net/route", format!("{head}{way}enp5s0\t0001A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0\n"));
        (pc, folder)
    }

    fn all(pc: &Pc) -> (Vec<Report>, Report) {
        let (looks, end) = looks();
        let found: Vec<Report> = looks.into_iter().flat_map(|look| (look.run)(pc, &System::default())).collect();
        let verdict = end(&found).unwrap();
        (found, verdict)
    }

    fn marks(found: &[Report]) -> Vec<(&str, Mark)> {
        found.iter().map(|r| (r.title.as_str(), r.status)).collect()
    }

    #[test]
    fn everything_works() {
        let (pc, _folder) = pc(works(), true);
        let (found, verdict) = all(&pc);
        let ok = |name| (name, Mark::Ok);
        assert_eq!(marks(&found), [ok("This PC"), ok("Router"), ok("Internet connection"), ok("Names (DNS)"), ok("Web pages")], "{found:?}");
        assert_eq!(found[0].summary, "Connected by cable (enp5s0), 1000 Mbit/s");
        assert_eq!(found[1].summary, "It answers: 0.5 ms");
        assert!(found[0].details.contains("Router: 192.168.1.1") && found[0].details.contains("DNS servers: 192.168.1.1"));
        assert!(verdict.status == Mark::Ok && verdict.summary.starts_with("The network works."));
    }

    #[test]
    fn not_connected() {
        let (pc, _folder) = pc(works(), false);
        std::fs::remove_file(pc.path("/proc/net/route")).unwrap();
        pc.put("/sys/class/net/enp5s0/operstate", "down\n");
        let (found, verdict) = all(&pc);
        assert_eq!(marks(&found), [("This PC", Mark::Warn)]);
        assert!(found[0].summary.ends_with("no cable is plugged in") && verdict.summary.contains("at this PC"), "{}", found[0].summary);
        // with Wi-Fi that is switched off
        pc.put("/sys/class/net/wlan0/device/vendor", "0x8086");
        pc.put("/sys/class/net/wlan0/phy80211/name", "phy0");
        pc.put("/sys/class/rfkill/rfkill0/type", "wlan\n");
        pc.put("/sys/class/rfkill/rfkill0/soft", "1\n");
        assert!(all(&pc).0[0].summary.contains("switched off in the settings"));
        pc.put("/sys/class/rfkill/rfkill0/hard", "1\n");
        assert!(all(&pc).0[0].summary.contains("by a key or a switch"));
        // plugged in, but nobody gave it an address
        pc.put("/sys/class/net/enp5s0/operstate", "up\n");
        assert!(all(&pc).0[0].summary.contains("no way out"));
    }

    #[test]
    fn weak_wifi() {
        let (pc, _folder) = pc(works(), true);
        let route = pc.read("/proc/net/route").unwrap().replace("enp5s0", "wlan0");
        pc.put("/proc/net/route", route);
        pc.put("/sys/class/net/wlan0/device/vendor", "0x8086");
        pc.put("/sys/class/net/wlan0/phy80211/name", "phy0");
        pc.put("/sys/class/net/wlan0/operstate", "up\n");
        pc.put("/proc/net/wireless", "Inter-| sta-|   Quality        |\n face | tus | link level noise |\n wlan0: 0000   28.  -82.  -256        0\n");
        let (found, verdict) = all(&pc);
        assert_eq!((found[0].status, found[0].summary.as_str()), (Mark::Warn, "Connected by Wi-Fi (wlan0), but the signal is weak: -82 dBm"));
        assert!(verdict.summary.contains("signal is weak"));
    }

    #[test]
    fn the_router_is_silent() {
        let (pc, _folder) = pc(Net { router: LOST, outside: LOST, names: false, asked: false, page: None, ..works() }, true);
        let (found, verdict) = all(&pc);
        let warn = |name| (name, Mark::Warn);
        assert_eq!(marks(&found)[1..], [warn("Router"), warn("Internet connection"), ("Names (DNS)", Mark::Info)]);
        assert!(verdict.summary.starts_with("The trouble is between this PC and the router"));
        assert!(found[2].details.contains("no reply"));
        // it never answers to a ping, but its card is known
        pc.put("/proc/net/arp", "IP address HW type Flags HW address Mask Device\n192.168.1.1 0x1 0x2 aa:bb:cc:dd:ee:ff * enp5s0\n");
        let (found, verdict) = all(&pc);
        assert_eq!(marks(&found)[1], ("Router", Mark::Info));
        assert!(verdict.summary.starts_with("The router is there, but the internet behind it isn't"));
    }

    #[test]
    fn the_provider_is_down() {
        let (pc, _folder) = pc(Net { outside: LOST, names: false, asked: false, page: None, ..works() }, true);
        let (found, verdict) = all(&pc);
        assert_eq!((marks(&found)[1], marks(&found)[2]), (("Router", Mark::Ok), ("Internet connection", Mark::Warn)));
        assert!(verdict.status == Mark::Warn && verdict.summary.contains("it is the provider"));
    }

    /// Lists of trackers have the page that is there for this question.
    #[test]
    fn a_filter_blocks_the_test_page() {
        let (pc, _folder) = pc(Net { blocked: PAGE_HOST, page: None, ..works() }, true);
        let (found, verdict) = all(&pc);
        assert_eq!(marks(&found)[3..], [("Names (DNS)", Mark::Ok), ("Web pages", Mark::Info)], "{found:?}");
        assert!(found[3].summary.contains("DNS filter") && verdict.status == Mark::Ok && verdict.summary.contains("Only the test page is blocked"));
    }

    #[test]
    fn nobody_answers_to_a_ping_but_pages_open() {
        let (pc, _folder) = pc(Net { outside: LOST, router: LOST, connects: &["1.1.1.1:443", "192.168.1.1:80"], ..works() }, true);
        let (found, verdict) = all(&pc);
        assert_eq!((found[1].summary.as_str(), found[2].summary.as_str()), ("It is there", "It works: 12 ms"));
        assert_eq!(verdict.status, Mark::Ok);
    }

    #[test]
    fn without_ping() {
        let (pc, _folder) = pc(Net { outside: "", router: "", connects: &["9.9.9.9:443"], ..works() }, true);
        let (found, verdict) = all(&pc);
        assert_eq!(verdict.status, Mark::Ok, "{found:?}");
    }

    #[test]
    fn neither_ping_nor_a_router() {
        let silent = Net { router: "", outside: "", names: false, asked: false, page: None, connects: &[], ..works() };
        let (pc, _folder) = pc(silent, true);
        let (found, verdict) = all(&pc);
        assert_eq!((found[1].status, found[1].summary.as_str()), (Mark::Warn, "It doesn't answer"));
        assert!(verdict.summary.starts_with("The trouble is between this PC and the router"), "{verdict:?}");
    }

    /// There, only the proxy knows the names from outside.
    #[test]
    fn a_network_with_a_proxy() {
        for names in [false, true] {
            let (pc, _folder) = pc(Net { names, asked: names, page: None, ..works() }, true);
            let (_, verdict) = all(&pc.with_env("https_proxy", "http://proxy.lan:3128"));
            assert!(verdict.status == Mark::Info && verdict.summary.contains("through a proxy"), "{verdict:?}");
        }
        let (pc, _folder) = pc(works(), true);
        assert_eq!(all(&pc.with_env("https_proxy", "http://proxy.lan:3128")).1.status, Mark::Ok);
    }

    #[test]
    fn packets_get_lost() {
        let (pc, _folder) = pc(Net { router: LOSSY, outside: LOSSY, ..works() }, true);
        let (found, verdict) = all(&pc);
        assert_eq!(found[1].summary, "The connection to it is bad: 4 of 10 packets got lost, 86 ms. Try another cable or socket");
        assert!(verdict.summary.contains("between this PC and the router is bad"));
        let (pc, _folder) = super::tests::pc(Net { outside: LOSSY, ..works() }, true);
        assert!(all(&pc).1.summary.starts_with("Up to the router all is well."));
    }

    #[test]
    fn names_are_not_found() {
        let (pc, _folder) = pc(Net { names: false, page: None, ..works() }, true);
        let (found, verdict) = all(&pc);
        assert!(found[3].summary.contains("another one does") && found.len() == 4);
        assert!(verdict.summary.contains("Choose another one"));
        let (pc, _folder) = super::tests::pc(Net { names: false, asked: false, page: None, ..works() }, true);
        assert!(all(&pc).1.summary.contains("no DNS server can be reached"));
    }

    #[test]
    fn a_page_to_sign_in_and_a_wrong_clock() {
        let (pc, _folder) = pc(Net { page: Some("1000000000\n<html>Welcome to the hotel".into()), ..works() }, true);
        assert!(all(&pc).1.summary.contains("sign in first"));
        let (pc, _folder) = super::tests::pc(Net { page: Some(format!("{}\n{PAGE_SAYS}", 1e9 + 7200.0)), ..works() }, true);
        let (found, verdict) = all(&pc);
        assert!(found[4].summary.contains("2 h 0 min off") && verdict.summary.contains("clock of this PC is wrong"), "{}", found[4].summary);
    }

    #[test]
    fn an_error_is_no_page_to_sign_in() {
        for (code, signs_in) in [("503", false), ("404", false), ("302", true), ("511", true)] {
            let (pc, _folder) = pc(Net { page: Some("1000000000\nhello".into()), ..works() }, true);
            assert_eq!(all(&pc.with_env("PAGE_CODE", code)).1.summary.contains("sign in"), signs_in, "{code}");
        }
    }

    #[test]
    fn a_vpn_is_named() {
        let (pc, _folder) = pc(Net { outside: LOST, names: false, asked: false, page: None, ..works() }, true);
        let route = pc.read("/proc/net/route").unwrap() + "wg0\t00000000\t00000000\t0001\t0\t0\t50\t00000000\t0\t0\t0\n";
        pc.put("/proc/net/route", route);
        pc.put("/sys/class/net/wg0/uevent", "DEVTYPE=wireguard\nINTERFACE=wg0\n");
        pc.put("/sys/class/net/wg0/operstate", "unknown\n");
        let (found, verdict) = all(&pc);
        assert!(found[0].details.contains("wg0") && found[1].details.contains(GATEWAY)); // the router is still the real one
        assert!(verdict.summary.ends_with("A VPN is on: try it without."));
    }

    #[test]
    fn what_ping_prints() {
        let of = |out| ping_said(out);
        assert_eq!(of(PINGED), Pinged { sent: 10, came: 10, usual: Some(0.533), changes: Some(0.081) });
        let busybox = "10 packets transmitted, 9 packets received, 10% packet loss\nround-trip min/avg/max = 0.4/0.6/0.9 ms";
        assert_eq!(of(busybox), Pinged { sent: 10, came: 9, usual: Some(0.6), changes: None });
        assert_eq!(of("ping: socket: Operation not permitted"), Pinged::default());
    }

    #[test]
    fn a_question_and_its_answer() {
        let asked = question(0x1234, "github.com");
        assert_eq!(asked[..4], [0x12, 0x34, 1, 0]);
        assert_eq!(asked[12..], *b"\x06github\x03com\x00\x00\x01\x00\x01");
        let mut answer = asked.clone();
        (answer[2], answer[3], answer[7]) = (0x81, 0x80, 1);
        assert!(answered(0x1234, &answer) && !answered(0x1235, &answer) && !answered(0x1234, &asked));
        answer[3] = 0x83; // there is no such name
        assert!(!answered(0x1234, &answer));
    }

    #[test]
    fn the_way_over_ipv6() {
        let (pc, _folder) = pc(works(), false);
        let zero = "0".repeat(32);
        let rows = [
            format!("{zero} 00 {zero} 00 fe80000000000000021122fffe334455 00000400 00000001 00000000 00000003 enp5s0"),
            format!("{zero} 00 {zero} 00 {zero} ffffffff 00000001 00000000 00200200 lo"),
        ];
        pc.put("/proc/net/ipv6_route", rows.join("\n"));
        let found = routes(&pc);
        assert_eq!(found, [Route { card: "enp5s0".into(), gateway: Some("fe80::211:22ff:fe33:4455".parse().unwrap()), metric: 1024 }]);
        let (found, _) = all(&pc);
        assert!(found[2].summary.contains("IPv6 is set up but doesn't work"), "{}", found[2].summary);
        // and with nothing else
        let six = pc.clone().answers(|cmd| match cmd[0] {
            "ping" => Some((1, LOST.into())),
            "connect" => Some((i32::from(!cmd.last()?.contains("::")), "12.5".into())),
            _ => None,
        });
        let found = outside(&six, &mut Way { route: true, ..Way::default() }).unwrap();
        assert!(found.status == Mark::Ok && found.summary == "It works: 12 ms" && found.details.contains("Only IPv6 works"), "{found:?}");
    }

    #[test]
    fn the_better_server_counts() {
        let (pc, _folder) = pc(works(), true);
        let said = |ms: u32| format!("10 packets transmitted, 10 received, 0% packet loss\nrtt min/avg/max/mdev = {ms}.0/{ms}.0/{ms}.0/1.0 ms");
        for (first, second) in [(20, 900), (900, 20)] {
            let pc = pc.clone().answers(move |cmd| match cmd {
                ["ping", .., last] => Some((0, said(if *last == OUTSIDE[0].to_string() { first } else { second }))),
                _ => None,
            });
            assert_eq!(outside(&pc, &mut Way { route: true, ..Way::default() }).unwrap().summary, "It works: 20 ms");
        }
    }

    #[test]
    fn a_pc_that_dials_in() {
        let (pc, _folder) = pc(works(), true);
        let route = pc.read("/proc/net/route").unwrap().replace("enp5s0\t00000000\t0101A8C0", "ppp0\t00000000\t00000000");
        pc.put("/proc/net/route", route);
        pc.put("/sys/class/net/ppp0/operstate", "unknown\n");
        let mut way = Way::default();
        let found = this_pc(&pc, &mut way);
        assert_eq!((found.status, found.summary.as_str(), way.vpn), (Mark::Ok, "Connected (ppp0)", None));
    }
}
