// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Addresses that fail2ban and CrowdSec block, and which ones must never be blocked by hand: without them, this PC would lose itself or its network.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::pc::Pc;

/// The actions of the admin helper. What stands behind the second one is in `crew-helper/src/bans.rs`.
pub const LOOK: &str = "look-bans";
pub const ACTION: &str = "bans";

/// What this app sets for fail2ban. Files of this kind are read last, in the order of their names, and the last word counts.
pub const FOLDER: &str = "/etc/fail2ban/jail.d";
pub const FILE: &str = "zz-tux-crew.local";

/// What the list with addresses that are never blocked is called in CrowdSec.
pub const LIST: &str = "tux-crew";

/// One address, or a network.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Range {
    first: IpAddr,
    bits: u8,
}

fn cut(address: IpAddr, bits: u8) -> IpAddr {
    match address {
        IpAddr::V4(a) => Ipv4Addr::from(u32::from(a) & u32::MAX.checked_shl(32 - u32::from(bits)).unwrap_or(0)).into(),
        IpAddr::V6(a) => Ipv6Addr::from(u128::from(a) & u128::MAX.checked_shl(128 - u32::from(bits)).unwrap_or(0)).into(),
    }
}

impl Range {
    /// "203.0.113.7", "203.0.113.0/24" or the same of IPv6. The end of an address that a network doesn't count is left out.
    pub fn of(text: &str) -> Option<Range> {
        let text = text.trim();
        let (address, bits) = text.split_once('/').map_or((text, None), |(address, bits)| (address, Some(bits)));
        let address: IpAddr = address.parse().ok()?;
        let most = if address.is_ipv4() { 32 } else { 128 };
        let bits = match bits {
            Some(bits) if bits.bytes().all(|b| b.is_ascii_digit()) => bits.parse().ok().filter(|bits| *bits <= most)?,
            Some(_) => return None,
            None => most,
        };
        // the same address in the two ways to write it
        match address.to_canonical() {
            short if short.is_ipv4() && address.is_ipv6() => (bits >= 96).then(|| Range { first: cut(short, bits - 96), bits: bits - 96 }),
            _ => Some(Range { first: cut(address, bits), bits }),
        }
    }

    pub fn is_one(&self) -> bool {
        self.bits == if self.first.is_ipv4() { 32 } else { 128 }
    }

    pub fn has(&self, address: IpAddr) -> bool {
        address.is_ipv4() == self.first.is_ipv4() && cut(address, self.bits) == self.first
    }

    /// Do they have an address in common?
    pub fn meets(&self, other: &Range) -> bool {
        self.has(other.first) || other.has(self.first)
    }

    /// More than any one provider has.
    fn is_huge(&self) -> bool {
        self.bits < if self.first.is_ipv4() { 8 } else { 19 }
    }
}

impl fmt::Display for Range {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_one() { self.first.fmt(f) } else { write!(f, "{}/{}", self.first, self.bits) }
    }
}

/// Why an address isn't blocked by hand.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Never {
    /// The PC talks to itself with it, or to all devices at once.
    Special,
    /// It is one of this PC.
    Own,
    /// The router, or the server that finds the addresses of names.
    Network,
    /// Too many at once.
    Huge,
}

const SPECIAL: [&str; 6] = ["127.0.0.0/8", "0.0.0.0/8", "224.0.0.0/3", "::/127", "fe80::/10", "ff00::/8"];

/// The addresses of this PC, as the kernel lists them.
pub fn own(pc: &Pc) -> Vec<IpAddr> {
    let mut all = vec![];
    let mut last = None;
    for line in pc.read("/proc/net/fib_trie").unwrap_or_default().lines() {
        let line = line.trim();
        match line.strip_prefix("|-- ") {
            Some(address) => last = address.parse::<IpAddr>().ok(),
            None if line.starts_with("/32 host LOCAL") => all.extend(last),
            None => (),
        }
    }
    let six = |line: &str| Some(Ipv6Addr::from(u128::from_str_radix(line.split_whitespace().next()?, 16).ok()?).into());
    all.extend(pc.read("/proc/net/if_inet6").unwrap_or_default().lines().filter_map(six).collect::<Vec<IpAddr>>());
    all.sort_unstable();
    all.dedup();
    all
}

/// The routers, and the servers for names.
fn network(pc: &Pc) -> Vec<IpAddr> {
    let word = |line: &str, at: usize| line.split_whitespace().nth(at).map(String::from);
    let four = |line: &str| Some(Ipv4Addr::from(u32::from_str_radix(&word(line, 2)?, 16).ok()?.to_le_bytes()));
    let six = |line: &str| Some(Ipv6Addr::from(u128::from_str_radix(&word(line, 4)?, 16).ok()?));
    let server = |line: &str| line.trim().strip_prefix("nameserver")?.split_whitespace().next()?.split('%').next()?.parse().ok();
    let mut all: Vec<IpAddr> = vec![];
    all.extend(pc.read("/proc/net/route").unwrap_or_default().lines().skip(1).filter_map(four).map(IpAddr::V4));
    all.extend(pc.read("/proc/net/ipv6_route").unwrap_or_default().lines().filter_map(six).map(IpAddr::V6));
    for file in ["/etc/resolv.conf", "/run/systemd/resolve/resolv.conf"] {
        all.extend(pc.read(file).unwrap_or_default().lines().filter_map(server).collect::<Vec<IpAddr>>());
    }
    all.retain(|address| !address.is_unspecified());
    all
}

/// Would this PC lose something that it needs if this was blocked?
pub fn never(pc: &Pc, range: &Range) -> Option<Never> {
    if SPECIAL.iter().filter_map(|text| Range::of(text)).any(|special| special.meets(range)) {
        // a network can be so large that it has such ones in it
        return Some(if range.is_huge() { Never::Huge } else { Never::Special });
    }
    if range.is_huge() {
        return Some(Never::Huge);
    }
    if own(pc).into_iter().any(|address| range.has(address)) {
        return Some(Never::Own);
    }
    network(pc).into_iter().any(|address| range.has(address)).then_some(Never::Network)
}

/// The name of a jail of fail2ban, as it can stand behind a command. "--all" and the like are words of fail2ban itself.
pub fn is_jail(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        && name.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && !["DEFAULT", "INCLUDES"].iter().any(|word| name.eq_ignore_ascii_case(word))
}

/// The name of something from the collection of CrowdSec, such as crowdsecurity/sshd.
pub fn is_part(name: &str) -> bool {
    let is_word = |word: &str| {
        (1..=64).contains(&word.len())
            && word.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            && word.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
    };
    name.split_once('/').is_some_and(|(maker, name)| is_word(maker) && is_word(name))
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    fn range(text: &str) -> Range {
        Range::of(text).unwrap()
    }

    #[test]
    fn what_is_an_address() {
        for (typed, said) in [
            (" 203.0.113.7 ", "203.0.113.7"),
            ("203.0.113.7/24", "203.0.113.0/24"),
            ("203.0.113.7/32", "203.0.113.7"),
            ("2001:DB8::7", "2001:db8::7"),
            ("2001:db8::7/64", "2001:db8::/64"),
            ("::ffff:203.0.113.7", "203.0.113.7"),
            ("::ffff:203.0.113.7/120", "203.0.113.0/24"),
            ("0.0.0.0/0", "0.0.0.0/0"),
            ("::/0", "::/0"),
        ] {
            assert_eq!(range(typed).to_string(), said);
        }
        for wrong in ["", "x", "203.0.113", "203.0.113.7/33", "203.0.113.7/+4", "203.0.113.7/", "::1/129", "::ffff:1.2.3.4/8", "fe80::1%eth0", "-1"] {
            assert_eq!(Range::of(wrong), None, "{wrong}");
        }
        assert!(range("203.0.113.0/24").has("203.0.113.200".parse().unwrap()) && !range("203.0.113.0/24").has("203.0.114.1".parse().unwrap()));
        assert!(!range("0.0.0.0/0").has("::1".parse().unwrap()));
        assert!(range("10.0.0.0/8").meets(&range("10.1.2.3")) && range("10.1.2.3").meets(&range("10.0.0.0/8")));
        assert!(!range("10.1.0.0/16").meets(&range("10.2.0.0/16")));
    }

    fn pc() -> (TempDir, Pc) {
        let top = TempDir::new().unwrap();
        let pc = Pc::pretend(top.path());
        let trie = "Main:\n  +-- 0.0.0.0/0 3 0 5\n     |-- 0.0.0.0\n        /0 universe UNICAST\n     |-- 192.168.1.5\n        /32 host LOCAL\n     |-- 192.168.1.255\n        /32 link BROADCAST\n     |-- 127.0.0.1\n        /32 host LOCAL\n";
        pc.put("/proc/net/fib_trie", trie);
        pc.put("/proc/net/if_inet6", "20010db8000000000000000000000005 02 40 00 80   enp5s0\n");
        let head = "Iface\tDestination\tGateway\tFlags\n";
        pc.put("/proc/net/route", format!("{head}enp5s0\t00000000\t0101A8C0\t0003\nenp5s0\t0001A8C0\t00000000\t0001\n"));
        pc.put("/etc/resolv.conf", "# x\nnameserver 192.0.2.53\noptions edns0\n");
        (top, pc)
    }

    #[test]
    fn what_is_never_blocked() {
        let (_top, pc) = pc();
        for (text, why) in [
            ("127.0.0.1", Never::Special),
            ("127.0.0.0/8", Never::Special),
            ("::1", Never::Special),
            ("fe80::1", Never::Special),
            ("239.1.1.1", Never::Special),
            ("0.0.0.0/0", Never::Huge),
            ("192.0.0.0/7", Never::Huge),
            ("2001::/16", Never::Huge),
            ("::/0", Never::Huge),
            ("192.168.1.5", Never::Own),
            ("192.168.1.0/24", Never::Own),
            ("2001:db8::5", Never::Own),
            ("192.168.1.1", Never::Network),
            ("192.0.2.0/24", Never::Network),
        ] {
            assert_eq!(never(&pc, &range(text)), Some(why), "{text}");
        }
        for fine in ["203.0.113.7", "192.168.1.6", "192.168.1.255", "2001:db8::6", "198.51.100.0/24"] {
            assert_eq!(never(&pc, &range(fine)), None, "{fine}");
        }
        // a PC without a network
        let top = TempDir::new().unwrap();
        assert_eq!(never(&Pc::pretend(top.path()), &range("192.168.1.1")), None);
    }

    #[test]
    fn names_that_can_be_words_of_a_command() {
        assert!(["sshd", "nginx-http-auth", "3proxy", "my_jail.2"].iter().all(|name| is_jail(name)));
        assert!(!["", "--all", "-x", "a b", "a;b", "a/b", "DEFAULT", "default", "includes"].iter().any(|name| is_jail(name)));
        assert!(!is_jail(&"x".repeat(65)));
        assert!(["crowdsecurity/sshd", "crowdsecurity/base-http-scenarios"].iter().all(|name| is_part(name)));
        assert!(!["sshd", "--all/x", "a/-b", "a/b/c", "../x", "a/../b", "/x", "a/"].iter().any(|name| is_part(name)));
    }
}
