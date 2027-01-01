// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! How much each program sends and receives. Linux only counts that for a whole network card, so this looks at the first bytes of each packet, where its
//! length and the two ends stand, and then at who has the socket at our end. What a packet carries isn't looked at, and who the other end is never
//! leaves this file: the app only hears numbers.

use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crew_base::pc::Pc;
use crew_base::traffic::{Flow, Report};
use nix::ifaddrs::getifaddrs;
use nix::net::if_::{InterfaceFlags, if_nametoindex};
use nix::sys::socket::{AddressFamily, SockFlag, SockProtocol, SockType, setsockopt, socket, sockopt};
use nix::sys::time::{TimeVal, TimeValLike};

use crate::helper::{Helper, Step};

/// As much of a packet as is looked at: the ends, also behind a few headers in between.
const HEAD: usize = 128;
/// Seconds without a question from the app, after which nothing is counted any more.
const PATIENCE: f64 = 30.0;
/// Seconds between two looks at who has which socket, at the least, and what part of the time they may take at the most.
const PAUSE: f64 = 0.25;
const SHARE: f64 = 10.0;
/// Seconds after which cards, programs and ends that are gone are forgotten.
const TIDY: f64 = 5.0;
/// Seconds without a packet, after which a connection is forgotten.
const QUIET: f64 = 60.0;
/// So many connections are told apart. A program that calls the whole world must not fill the memory.
const MOST: usize = 50_000;

// ---------- a packet ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Tcp,
    Udp,
}

/// None: no ports, such as a ping or the later parts of a packet that was split.
#[derive(Debug, PartialEq)]
struct Packet {
    kind: Option<Kind>,
    from: SocketAddr,
    to: SocketAddr,
    size: u64,
}

fn number(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

/// The first bytes of a packet of the internet protocol.
fn packet(bytes: &[u8]) -> Option<Packet> {
    let (from, to, size, ports) = match bytes.first()? >> 4 {
        4 => {
            let ip = |at: usize| Some(IpAddr::V4(Ipv4Addr::from(<[u8; 4]>::try_from(bytes.get(at..at + 4)?).ok()?)));
            let behind = usize::from(bytes[0] & 15) * 4;
            let first = number(bytes, 6)? & 0x1fff == 0;
            (ip(12)?, ip(16)?, u64::from(number(bytes, 2)?), first.then_some((bytes[9], behind)))
        }
        6 => {
            let ip = |at: usize| Some(IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(bytes.get(at..at + 16)?).ok()?)));
            let (from, to) = (ip(8)?, ip(24)?);
            let (mut next, mut at) = (bytes[6], 40);
            let mut first = true;
            // what can stand in between: for each station, the way, for the end, and the parts of a split one
            while let (true, Some(head)) = ([0, 43, 60, 44].contains(&next), bytes.get(at..at + 8)) {
                first &= next != 44 || number(head, 2)? & 0xfff8 == 0;
                at += if next == 44 { 8 } else { (usize::from(head[1]) + 1) * 8 };
                next = head[0];
            }
            (from, to, u64::from(number(bytes, 4)?) + 40, first.then_some((next, at)))
        }
        _ => return None,
    };
    let kind = ports.and_then(|(protocol, at)| {
        let kind = match protocol {
            6 => Kind::Tcp,
            17 => Kind::Udp,
            _ => return None,
        };
        Some((kind, number(bytes, at)?, number(bytes, at + 2)?))
    });
    let (kind, one, two) = kind.map_or((None, 0, 0), |(kind, one, two)| (Some(kind), one, two));
    Some(Packet { kind, from: SocketAddr::new(from, one), to: SocketAddr::new(to, two), size })
}

// ---------- the network cards ----------

/// Which way a packet goes, as Linux says it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Way {
    ToUs,
    ToAll,
    Out,
}

/// One packet can be seen several times: a bridge, a bond or a VLAN shows it, and the card under it, too.
#[derive(Debug, Default)]
struct Cards {
    loopback: HashSet<usize>,
    own: HashSet<(usize, IpAddr)>,
    all: HashSet<IpAddr>,
    /// Another card stands on this one.
    under: HashSet<usize>,
}

impl Cards {
    fn read(pc: &Pc) -> Cards {
        let mut cards = Cards::default();
        for one in getifaddrs().into_iter().flatten() {
            let Ok(card) = if_nametoindex(one.interface_name.as_str()) else { continue };
            let card = card as usize;
            if one.flags.contains(InterfaceFlags::IFF_LOOPBACK) {
                cards.loopback.insert(card);
            }
            if pc
                .list(format!("/sys/class/net/{}", one.interface_name))
                .iter()
                .any(|at| at.file_name().is_some_and(|n| n.as_encoded_bytes().starts_with(b"upper_")))
            {
                cards.under.insert(card);
            }
            let ip =
                one.address.and_then(|a| a.as_sockaddr_in().map(|a| IpAddr::V4(a.ip())).or_else(|| a.as_sockaddr_in6().map(|a| IpAddr::V6(a.ip()))));
            if let Some(ip) = ip {
                cards.own.insert((card, ip));
                cards.all.insert(ip);
            }
        }
        cards
    }

    /// Is this the place where a packet with this address of ours is counted?
    fn counts(&self, card: usize, ours: IpAddr, way: Way) -> bool {
        !self.loopback.contains(&card)
            && (self.own.contains(&(card, ours)) || !self.under.contains(&card) && (way == Way::ToAll || self.all.contains(&ours)))
    }
}

// ---------- who has a socket ----------

/// A program, and when it started: a number is used again for another one.
type Program = (i32, u64);

/// The sockets of this PC, from the lists of Linux: each with the number of its entry.
#[derive(Default)]
struct Sockets {
    /// By both ends.
    whole: HashMap<(Kind, SocketAddr, SocketAddr), u64>,
    /// By our end: what waits for connections, and what has none.
    open: HashMap<(Kind, SocketAddr), u64>,
}

/// "0100007F:0035", the way Linux writes an address: in groups of four bytes, each as a number of this processor.
pub fn address(text: &str) -> Option<SocketAddr> {
    let (ip, port) = text.split_once(':')?;
    let part = |at: usize| Some(u32::from_str_radix(ip.get(at..at + 8)?, 16).ok()?.to_ne_bytes());
    let ip = match ip.len() {
        8 => IpAddr::V4(Ipv4Addr::from(part(0)?)),
        32 => {
            let all: Vec<u8> = [part(0)?, part(8)?, part(16)?, part(24)?].concat();
            IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(all).ok()?)).to_canonical()
        }
        _ => return None,
    };
    Some(SocketAddr::new(ip, u16::from_str_radix(port, 16).ok()?))
}

impl Sockets {
    fn read(pc: &Pc) -> Sockets {
        let mut all = Sockets::default();
        for (file, kind) in [("tcp", Kind::Tcp), ("tcp6", Kind::Tcp), ("udp", Kind::Udp), ("udp6", Kind::Udp)] {
            for row in pc.read(format!("/proc/net/{file}")).unwrap_or_default().lines().skip(1) {
                let words: Vec<&str> = row.split_whitespace().take(10).collect();
                let [_, ours, theirs, state, .., inode] = words[..] else { continue };
                let (Some(ours), Some(theirs), Some(inode)) = (address(ours), address(theirs), inode.parse().ok().filter(|n| *n != 0)) else {
                    continue;
                };
                all.whole.insert((kind, ours, theirs), inode);
                if kind == Kind::Udp || state == "0A" {
                    all.open.entry((kind, ours)).or_insert(inode);
                }
            }
        }
        all
    }

    fn of(&self, talk: &Talk) -> Option<u64> {
        let port = talk.ours.port();
        let any = [IpAddr::V4(Ipv4Addr::UNSPECIFIED), IpAddr::V6(Ipv6Addr::UNSPECIFIED)];
        let [one, other] = if talk.ours.is_ipv4() { any } else { [any[1], any[0]] };
        let whole = self.whole.get(&(talk.kind, talk.ours, talk.theirs));
        let open = |ip: IpAddr| self.open.get(&(talk.kind, SocketAddr::new(ip, port)));
        whole.or_else(|| open(talk.ours.ip())).or_else(|| open(one)).or_else(|| open(other)).copied()
    }
}

/// When this process started, in clock ticks after the PC did.
fn started(pc: &Pc, pid: i32) -> Option<u64> {
    let stat = std::fs::read(pc.path(format!("/proc/{pid}/stat"))).ok()?;
    let behind = stat.iter().rposition(|b| *b == b')')? + 1;
    std::str::from_utf8(&stat[behind..]).ok()?.split_whitespace().nth(19)?.parse().ok()
}

/// The programs that have these sockets. Of several, the first one: it gave them to the others. But systemd only keeps them for a service.
fn holders(pc: &Pc, wanted: &HashSet<u64>) -> HashMap<u64, Program> {
    let mut found = HashMap::new();
    let mut pids: Vec<i32> = pc.list("/proc").iter().filter_map(|at| at.file_name()?.to_str()?.parse().ok()).collect();
    pids.sort_by_key(|pid| (*pid == 1, *pid));
    for pid in pids {
        if found.len() == wanted.len() {
            break;
        }
        for file in std::fs::read_dir(pc.path(format!("/proc/{pid}/fd"))).into_iter().flatten().flatten() {
            let Ok(to) = std::fs::read_link(file.path()) else { continue };
            let inode = to.to_str().and_then(|to| to.strip_prefix("socket:[")?.strip_suffix(']')?.parse().ok());
            if let Some(inode) = inode.filter(|n| wanted.contains(n) && !found.contains_key(n))
                && let Some(started) = started(pc, pid)
            {
                found.insert(inode, (pid, started));
            }
        }
    }
    found
}

// ---------- the book ----------

/// Two ends that talk with each other. theirs: for UDP always the same, because one socket can talk with thousands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Talk {
    kind: Kind,
    ours: SocketAddr,
    theirs: SocketAddr,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Owner {
    /// How often it was looked for, and what has come together meanwhile.
    Unknown(u8, Flow),
    Program(Program),
    /// Since when.
    Nobody(f64),
}

struct Line {
    owner: Owner,
    used: f64,
}

#[derive(Default)]
struct Book {
    cards: Cards,
    talks: HashMap<Talk, Line>,
    /// Who has a socket. It costs time to find that out.
    sockets: HashMap<u64, Program>,
    programs: HashMap<Program, Flow>,
    nobody: Flow,
    lost: u64,
    /// Somebody has to be looked for.
    asks: bool,
}

impl Book {
    fn write(&mut self, card: usize, way: Way, bytes: &[u8], now: f64) {
        let Some(Packet { kind, from, to, size }) = packet(bytes) else { return };
        let (ours, theirs) = if way == Way::Out { (from, to) } else { (to, from) };
        if !self.cards.counts(card, ours.ip(), way) {
            return;
        }
        let flow = if way == Way::Out { Flow { received: 0, sent: size } } else { Flow { received: size, sent: 0 } };
        let Some(kind) = kind else { return self.nobody.add(flow) };
        let theirs = if kind == Kind::Udp { SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), 0) } else { theirs };
        let talk = Talk { kind, ours, theirs };
        if self.talks.len() >= MOST && !self.talks.contains_key(&talk) {
            return self.nobody.add(flow);
        }
        let line = self.talks.entry(talk).or_insert(Line { owner: Owner::Unknown(0, Flow::default()), used: now });
        line.used = now;
        match &mut line.owner {
            Owner::Program(program) => self.programs.entry(*program).or_default().add(flow),
            Owner::Unknown(_, sofar) => {
                sofar.add(flow);
                self.asks = true;
            }
            // it can have come since
            Owner::Nobody(since) if now - *since > TIDY => {
                line.owner = Owner::Unknown(1, flow);
                self.asks = true;
            }
            Owner::Nobody(_) => self.nobody.add(flow),
        }
    }

    /// Looks for the programs of all ends that aren't known.
    fn look_up(&mut self, pc: &Pc, now: f64) {
        self.asks = false;
        let sockets = Sockets::read(pc);
        let there: HashSet<u64> = sockets.whole.values().copied().collect();
        self.sockets.retain(|inode, _| there.contains(inode));
        let open = || self.talks.iter().filter(|(_, line)| matches!(line.owner, Owner::Unknown(..)));
        let wanted: HashSet<u64> = open().filter_map(|(talk, _)| sockets.of(talk)).filter(|inode| !self.sockets.contains_key(inode)).collect();
        if !wanted.is_empty() {
            self.sockets.extend(holders(pc, &wanted));
        }
        for (talk, line) in &mut self.talks {
            let Owner::Unknown(times, sofar) = line.owner else { continue };
            line.owner = match sockets.of(talk).and_then(|inode| self.sockets.get(&inode)) {
                Some(program) => {
                    self.programs.entry(*program).or_default().add(sofar);
                    Owner::Program(*program)
                }
                None if times > 0 => {
                    self.nobody.add(sofar);
                    Owner::Nobody(now)
                }
                None => {
                    self.asks = true; // a connection can be so new that it isn't in the list yet
                    Owner::Unknown(1, sofar)
                }
            };
        }
    }

    /// Forgets what is gone.
    fn tidy(&mut self, pc: &Pc, now: f64) {
        self.cards = Cards::read(pc);
        let nobody = &mut self.nobody;
        self.talks.retain(|_, line| {
            let quiet = now - line.used > QUIET;
            if let (true, Owner::Unknown(_, sofar)) = (quiet, line.owner) {
                nobody.add(sofar);
            }
            !quiet
        });
        // another program can have the same port now
        for (_, line) in self.talks.iter_mut().filter(|(talk, line)| talk.kind == Kind::Udp && matches!(line.owner, Owner::Program(_))) {
            line.owner = Owner::Unknown(0, Flow::default());
        }
        let known: HashSet<Program> = self.programs.keys().chain(self.sockets.values()).copied().collect();
        let gone: HashSet<Program> = known.into_iter().filter(|(pid, since)| started(pc, *pid) != Some(*since)).collect();
        self.programs.retain(|program, _| !gone.contains(program));
        // what a program that has ended leaves to one that it had started belongs to that one from now on
        self.sockets.retain(|_, program| !gone.contains(program));
        for line in self.talks.values_mut().filter(|line| matches!(line.owner, Owner::Program(program) if gone.contains(&program))) {
            line.owner = Owner::Unknown(0, Flow::default());
        }
    }
}

// ---------- counting ----------

#[derive(Default)]
struct Shared {
    book: Mutex<Book>,
    /// When the app last asked, in thousandths of a second.
    asked: AtomicU64,
}

pub struct Counter {
    shared: Arc<Shared>,
    since: u64,
}

fn thousandths(pc: &Pc) -> u64 {
    (pc.steady() * 1000.0) as u64
}

impl Shared {
    fn book(&self) -> MutexGuard<'_, Book> {
        self.book.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn is_wanted(&self, pc: &Pc) -> bool {
        thousandths(pc).saturating_sub(self.asked.load(Ordering::SeqCst)) as f64 <= PATIENCE * 1000.0
    }
}

/// Hears every packet of all cards, but gets no more than its first bytes.
fn ears() -> io::Result<OwnedFd> {
    let ears = socket(AddressFamily::Packet, SockType::Datagram, SockFlag::SOCK_CLOEXEC, SockProtocol::EthAll)?;
    let keep = [libc::sock_filter { code: (libc::BPF_RET | libc::BPF_K) as u16, jt: 0, jf: 0, k: HEAD as u32 }];
    let program = libc::sock_fprog { len: 1, filter: keep.as_ptr().cast_mut() };
    // SAFETY: Linux copies the program, which lives until then
    let kept = unsafe {
        libc::setsockopt(
            ears.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_ATTACH_FILTER,
            (&raw const program).cast(),
            size_of_val(&program) as libc::socklen_t,
        )
    };
    nix::errno::Errno::result(kept)?;
    // for what comes while it is looked up who has a socket. Without that, a few packets less are counted
    let _ = setsockopt(&ears, sockopt::RcvBufForce, &(16 << 20));
    setsockopt(&ears, sockopt::ReceiveTimeout, &TimeVal::milliseconds((PAUSE * 1000.0) as i64))?;
    Ok(ears)
}

/// None: nothing came for a while.
fn hear(ears: &OwnedFd, bytes: &mut [u8; HEAD]) -> io::Result<Option<(usize, u8, usize)>> {
    // SAFETY: an address that is all zeros is a valid one
    let mut from: libc::sockaddr_ll = unsafe { std::mem::zeroed() };
    let mut size = size_of_val(&from) as libc::socklen_t;
    // SAFETY: Linux writes no more than the sizes that are given with the two places
    let long = unsafe { libc::recvfrom(ears.as_raw_fd(), bytes.as_mut_ptr().cast(), bytes.len(), 0, (&raw mut from).cast(), &mut size) };
    match usize::try_from(long) {
        Ok(long) => Ok(Some((from.sll_ifindex as usize, from.sll_pkttype, long.min(HEAD)))),
        Err(_) => match io::Error::last_os_error() {
            // a card that was switched off is no reason to stop
            e if matches!(e.raw_os_error(), Some(libc::EAGAIN | libc::EINTR | libc::ENETDOWN)) => Ok(None),
            e => Err(e),
        },
    }
}

/// The packets that there was no room for, since the last time.
fn lost(ears: &OwnedFd) -> u64 {
    let mut counts = [0u32; 2];
    let mut size = size_of_val(&counts) as libc::socklen_t;
    // SAFETY: two numbers of 32 bits, as Linux has them
    let got = unsafe { libc::getsockopt(ears.as_raw_fd(), libc::SOL_PACKET, libc::PACKET_STATISTICS, counts.as_mut_ptr().cast(), &mut size) };
    if got == 0 { counts[1].into() } else { 0 }
}

fn count(pc: &Pc, ears: &OwnedFd, shared: &Shared) -> io::Result<()> {
    let mut bytes = [0; HEAD];
    let (mut look, mut tidy) = (0.0, 0.0);
    while shared.is_wanted(pc) {
        let heard = hear(ears, &mut bytes)?;
        let now = pc.steady();
        let mut book = shared.book();
        if now >= tidy {
            book.tidy(pc, now);
            book.lost += lost(ears);
            tidy = now + TIDY;
        }
        if let Some((card, kind, long)) = heard {
            let way = match kind {
                libc::PACKET_HOST => Some(Way::ToUs),
                libc::PACKET_BROADCAST | libc::PACKET_MULTICAST => Some(Way::ToAll),
                libc::PACKET_OUTGOING => Some(Way::Out),
                _ => None, // for another PC
            };
            if let Some(way) = way {
                book.write(card, way, &bytes[..long], now);
            }
        }
        if book.asks && now >= look {
            book.look_up(pc, now);
            let after = pc.steady();
            look = after + PAUSE.max((after - now) * SHARE);
        }
    }
    Ok(())
}

impl Counter {
    fn start(pc: &Pc) -> io::Result<Counter> {
        let ears = ears()?;
        let (shared, since) = (Arc::new(Shared::default()), thousandths(pc));
        shared.asked.store(since, Ordering::SeqCst);
        shared.book().cards = Cards::read(pc);
        let (pc, theirs) = (pc.clone(), shared.clone());
        std::thread::Builder::new().name("network-use".into()).spawn(move || {
            let _ = count(&pc, &ears, &theirs);
        })?;
        Ok(Counter { shared, since })
    }

    /// It has stopped, because nobody asked for a long time or because the network went away.
    fn is_over(&self) -> bool {
        Arc::strong_count(&self.shared) == 1
    }

    fn report(&self, pc: &Pc) -> Report {
        let at = thousandths(pc);
        self.shared.asked.store(at, Ordering::SeqCst);
        let book = self.shared.book();
        Report { since: self.since, at, lost: book.lost, programs: book.programs.clone(), nobody: book.nobody }
    }
}

/// network-use: what each program has sent and received since the first time that this was asked. It ends by itself when nobody asks any more.
pub fn report(h: &mut Helper, _: &[&str]) -> Step {
    if h.counter.as_ref().is_none_or(|c| c.is_over() || !c.shared.is_wanted(&h.pc)) {
        match Counter::start(&h.pc) {
            Ok(counter) => h.counter = Some(counter),
            Err(e) => return h.end(crew_base::ended::FAILED, format!("Linux doesn't let this look at the network: {e}")),
        }
    }
    let lines = h.counter.as_ref().map(|c| c.report(&h.pc).lines()).unwrap_or_default();
    lines.iter().for_each(|line| h.say(line));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    const US: [u8; 4] = [192, 168, 1, 5];
    const WEB: [u8; 4] = [93, 184, 216, 34];

    /// A packet of version 4 with this whole size, of which only the head is there.
    fn four(protocol: u8, from: ([u8; 4], u16), to: ([u8; 4], u16), size: u16) -> Vec<u8> {
        let mut p = vec![0x45, 0];
        p.extend(size.to_be_bytes());
        p.extend([0, 0, 0x40, 0, 64, protocol, 0, 0]);
        p.extend(from.0);
        p.extend(to.0);
        p.extend(from.1.to_be_bytes());
        p.extend(to.1.to_be_bytes());
        p
    }

    fn six(next: u8, between: &[u8], ports: (u16, u16)) -> Vec<u8> {
        let mut p = vec![0x60, 0, 0, 0, 0, 100, next, 64];
        p.extend("fe80::1".parse::<Ipv6Addr>().unwrap().octets());
        p.extend("2001:db8::7".parse::<Ipv6Addr>().unwrap().octets());
        p.extend(between);
        p.extend(ports.0.to_be_bytes());
        p.extend(ports.1.to_be_bytes());
        p
    }

    fn at(ip: [u8; 4], port: u16) -> SocketAddr {
        SocketAddr::new(IpAddr::from(ip), port)
    }

    #[test]
    fn the_ends_of_a_packet() {
        let p = packet(&four(6, (US, 5000), (WEB, 443), 1500)).unwrap();
        assert_eq!(p, Packet { kind: Some(Kind::Tcp), from: at(US, 5000), to: at(WEB, 443), size: 1500 });
        assert_eq!(packet(&four(1, (US, 8), (WEB, 0), 84)).unwrap().kind, None, "a ping");
        let mut later = four(17, (US, 1), (WEB, 2), 1500);
        later[7] = 185; // a later part of one that was split: there are no ports in it
        assert_eq!(packet(&later).unwrap(), Packet { kind: None, from: at(US, 0), to: at(WEB, 0), size: 1500 });
        let mut long = four(17, (US, 9), (WEB, 9), 60);
        long[0] = 0x46; // options in between
        long.splice(20..20, [0, 0, 0, 0]);
        assert_eq!(packet(&long).unwrap().from.port(), 9);

        let p = packet(&six(17, &[], (53, 4000))).unwrap();
        assert_eq!((p.kind, p.size, p.to), (Some(Kind::Udp), 140, "[2001:db8::7]:4000".parse().unwrap()));
        let p = packet(&six(0, &[60, 0, 0, 0, 0, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0], (1, 2))).unwrap();
        assert_eq!((p.kind, p.from.port()), (Some(Kind::Tcp), 1), "behind two others");
        assert_eq!(packet(&six(44, &[17, 0, 0, 1, 0, 0, 0, 0], (1, 2))).unwrap().kind, Some(Kind::Udp), "the first part has them");
        assert_eq!(packet(&six(44, &[17, 0, 0, 8, 0, 0, 0, 0], (1, 2))).unwrap().kind, None);
        for bad in [&[][..], &[0x45], &[0x45; 19], &[0x60; 39], &[0x10; 60]] {
            assert_eq!(packet(bad), None);
        }
        let whole = six(0, &[0; 16], (1, 2));
        (0..whole.len()).for_each(|n| _ = packet(&whole[..n]));
        assert_eq!(packet(&four(6, (US, 5), (WEB, 6), 40)[..22]).unwrap().kind, None, "cut off");
    }

    #[test]
    fn a_packet_counts_in_one_place() {
        let (us, other) = (IpAddr::from(US), IpAddr::from([10, 0, 0, 2]));
        // 1: this PC. 2: a card in the bridge 3. 4: Wi-Fi
        let cards = Cards {
            loopback: [1].into(),
            own: [(1, IpAddr::from([127, 0, 0, 1])), (3, us), (4, other)].into(),
            all: [IpAddr::from([127, 0, 0, 1]), us, other].into(),
            under: [2].into(),
        };
        assert!(cards.counts(3, us, Way::Out) && !cards.counts(2, us, Way::Out), "the bridge, but not the card in it");
        assert!(!cards.counts(1, us, Way::ToUs), "never what stays in the PC");
        assert!(cards.counts(3, other, Way::ToUs), "Linux answers for all its addresses on every card");
        assert!(!cards.counts(3, IpAddr::from([172, 17, 0, 2]), Way::ToUs), "of a container");
        let all = IpAddr::from([224, 0, 0, 251]);
        assert!(cards.counts(3, all, Way::ToAll) && !cards.counts(2, all, Way::ToAll) && !cards.counts(3, all, Way::ToUs));
    }

    const HEADS: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n";

    fn row(ours: &str, theirs: &str, state: &str, inode: u64) -> String {
        format!("   0: {ours} {theirs} {state} 00000000:00000000 00:00000000 00000000  1000        0 {inode} 1 0000 100 0 0 10 0\n")
    }

    fn a_book() -> Book {
        let us = IpAddr::from(US);
        Book { cards: Cards { own: [(2, us)].into(), all: [us].into(), ..Cards::default() }, ..Book::default() }
    }

    /// 40: a browser with a child. 50: a server that systemd holds the door for. 60: a game.
    fn a_bench() -> Bench {
        let b = Bench::new();
        for (pid, parent) in [(1, 0), (40, 1), (41, 40), (50, 1), (60, 1)] {
            b.process(pid, parent, "x) y", "/usr/bin/x", &["x"]);
        }
        for (fd, inode) in [("1/fd/9", 700), ("40/fd/5", 500), ("41/fd/5", 500), ("50/fd/3", 700), ("50/fd/4", 701), ("60/fd/8", 800)] {
            b.link(&format!("/proc/{fd}"), format!("socket:[{inode}]"));
        }
        b.link("/proc/40/fd/1", "/dev/null");
        let tcp = [
            row("0501A8C0:1388", "22D8B85D:01BB", "01", 500), // the browser
            row("00000000:0050", "00000000:0000", "0A", 700), // the server waits
            row("0501A8C0:0050", "22D8B85D:9999", "06", 0),   // over
        ];
        b.pc.put("/proc/net/tcp", format!("{HEADS}{}", tcp.concat()));
        let mapped = row("0000000000000000FFFF00000501A8C0:0050", "0000000000000000FFFF000022D8B85D:0400", "01", 701);
        b.pc.put("/proc/net/tcp6", format!("{HEADS}{mapped}"));
        b.pc.put(
            "/proc/net/udp6",
            format!("{HEADS}{}", row("00000000000000000000000000000000:6987", "00000000000000000000000000000000:0000", "07", 800)),
        );
        b
    }

    #[test]
    fn each_program_gets_what_is_its_own() {
        let b = a_bench();
        let mut book = a_book();
        book.write(2, Way::Out, &four(6, (US, 5000), (WEB, 443), 100), 0.0);
        book.write(2, Way::ToUs, &four(6, (WEB, 443), (US, 5000), 1500), 0.0);
        book.write(2, Way::ToUs, &four(6, (WEB, 1024), (US, 80), 60), 0.0); // a connection of the server
        book.write(2, Way::ToUs, &four(6, (WEB, 1025), (US, 80), 7), 0.0); // one that isn't in the list: who waits at this port
        book.write(2, Way::ToUs, &four(17, (WEB, 1), (US, 0x6987), 50), 0.0);
        book.write(2, Way::ToUs, &four(17, (WEB, 2), (US, 0x6987), 5), 0.0);
        book.write(2, Way::Out, &four(6, (US, 6000), (WEB, 443), 11), 0.0); // nobody has it
        book.write(2, Way::Out, &four(1, (US, 0), (WEB, 0), 84), 0.0); // a ping
        assert!(book.asks && book.programs.is_empty());
        assert_eq!(book.talks.len(), 5, "a game that talks with thousands is one line");
        book.look_up(&b.pc, 0.3);
        let flow = |received, sent| Flow { received, sent };
        let want: HashMap<Program, Flow> = [((40, 500), flow(1500, 100)), ((50, 500), flow(67, 0)), ((60, 500), flow(55, 0))].into();
        assert_eq!(book.programs, want);
        assert_eq!(book.nobody, flow(0, 84));
        assert!(book.asks, "once more for the one that nobody has");
        book.look_up(&b.pc, 0.6);
        assert_eq!((book.nobody, book.asks), (flow(0, 95), false));
        // from now on without looking
        book.write(2, Way::Out, &four(6, (US, 5000), (WEB, 443), 1), 1.0);
        book.write(2, Way::Out, &four(6, (US, 6000), (WEB, 443), 1), 1.0);
        assert_eq!((book.programs[&(40, 500)], book.nobody, book.asks), (flow(1500, 101), flow(0, 96), false));
        // later somebody can have it
        book.write(2, Way::Out, &four(6, (US, 6000), (WEB, 443), 1), 9.0);
        assert!(book.asks);
        book.look_up(&b.pc, 9.0);
        assert_eq!((book.nobody, book.asks), (flow(0, 97), false));
    }

    #[test]
    fn what_is_gone_is_forgotten() {
        let b = a_bench();
        let mut book = a_book();
        book.write(2, Way::ToUs, &four(17, (WEB, 1), (US, 0x6987), 50), 0.0);
        book.write(2, Way::Out, &four(6, (US, 5000), (WEB, 443), 100), 0.0);
        book.look_up(&b.pc, 0.0);
        std::fs::remove_dir_all(b.pc.path("/proc/40")).unwrap();
        book.tidy(&b.pc, 5.0);
        assert_eq!(book.programs.keys().collect::<Vec<_>>(), [&(60, 500)]);
        // the port belongs to another program now
        let us = IpAddr::from(US);
        book.cards = Cards { own: [(2, us)].into(), all: [us].into(), ..Cards::default() };
        b.pc.put(
            "/proc/net/udp6",
            format!("{HEADS}{}", row("00000000000000000000000000000000:6987", "00000000000000000000000000000000:0000", "07", 700)),
        );
        book.write(2, Way::ToUs, &four(17, (WEB, 1), (US, 0x6987), 9), 5.0);
        // and the connection of the browser to its child
        book.write(2, Way::Out, &four(6, (US, 5000), (WEB, 443), 30), 5.0);
        book.look_up(&b.pc, 5.0);
        assert_eq!((book.programs[&(50, 500)].received, book.programs[&(41, 500)].sent), (9, 30));
        book.tidy(&b.pc, 100.0);
        assert!(book.talks.is_empty());
    }

    #[test]
    fn as_linux_writes_an_address() {
        assert_eq!(address("0100007F:0035"), Some("127.0.0.1:53".parse().unwrap()));
        assert_eq!(address("B80D01200000000000000000FFFF0000:0001"), Some("[2001:db8::ffff]:1".parse().unwrap()));
        assert_eq!(address("0000000000000000FFFF00000100007F:0001"), Some("127.0.0.1:1".parse().unwrap()));
        for bad in ["", "x", "0100007F", "010007F:1", "0100007F:xyz", "é100007:0035"] {
            assert_eq!(address(bad), None);
        }
    }
}
