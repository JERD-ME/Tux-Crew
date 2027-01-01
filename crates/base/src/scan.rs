// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What nmap is asked to do: which devices and which ports it looks at. What a user types gets here before it becomes a word of a command, so that
//! nothing else than an address, a name or a number can come out of it.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// The action of the admin helper.
pub const ACTION: &str = "scan";
/// The largest network that is searched for devices, and the most devices whose ports are looked at in one go.
pub const MOST: u32 = 1 << 16;
pub const MOST_WITH_PORTS: u32 = 1024;
/// Letters of a list of ports.
const LONGEST: usize = 200;

/// Devices: one, or some that follow each other.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// With both ends. Written as "192.168.1.0/24" or "192.168.1.10-50".
    Many {
        text: String,
        first: Ipv4Addr,
        last: Ipv4Addr,
    },
    One(Ipv4Addr),
    /// The network card belongs to it for an address that only counts behind one: "fe80::1%enp3s0".
    Six(Ipv6Addr, Option<String>),
    Name(String),
}

impl Target {
    /// None: that is no address and no name.
    pub fn read(text: &str) -> Option<Target> {
        let text = text.trim();
        if let Ok(one) = text.parse::<Ipv4Addr>() {
            return Some(Target::One(one));
        }
        if let Some((start, size)) = text.split_once('/') {
            let (start, size) = (start.parse::<Ipv4Addr>().ok()?, size.parse::<u8>().ok().filter(|size| (8..=32).contains(size))?);
            return Some(Target::net(start, size));
        }
        if let Some((first, last)) = text.split_once('-').and_then(|(first, last)| Some((first.parse::<Ipv4Addr>().ok()?, last.trim()))) {
            let [a, b, c, start] = first.octets();
            // the end is written with its last number only, or as a whole
            let end = match last.parse::<u8>() {
                Ok(end) => end,
                Err(_) => last.parse::<Ipv4Addr>().ok().map(|end| end.octets()).filter(|end| end[..3] == [a, b, c])?[3],
            };
            return (end >= start).then(|| Target::Many { text: format!("{first}-{end}"), first, last: Ipv4Addr::new(a, b, c, end) });
        }
        if text.contains(':') {
            let (address, card) = text.split_once('%').map_or((text, None), |(address, card)| (address, Some(card)));
            let is_card = |card: &str| (1..=15).contains(&card.len()) && card.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
            return Some(Target::Six(
                address.parse().ok()?,
                card.map(|card| is_card(card).then(|| card.to_string())).map_or(Some(None), |c| c.map(Some))?,
            ));
        }
        // nmap would take numbers alone for a part of an address, and both take 0x7f.1 for one
        let hex = |part: &str| part.strip_prefix("0x").or(part.strip_prefix("0X")).is_some_and(|n| n.bytes().all(|b| b.is_ascii_hexdigit()));
        let is_number = |part: &str| hex(part) || part.bytes().all(|b| b.is_ascii_digit());
        let is_name = (1..254).contains(&text.len())
            && !text.split('.').all(is_number)
            && !text.starts_with(['-', '.'])
            && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            && text.bytes().any(|b| b.is_ascii_alphabetic());
        is_name.then(|| Target::Name(text.into()))
    }

    /// The network of this size that the address belongs to.
    pub fn net(address: Ipv4Addr, size: u8) -> Target {
        if size >= 32 {
            return Target::One(address);
        }
        let mask = u32::MAX.checked_shl(32 - u32::from(size)).unwrap_or(0);
        let first = Ipv4Addr::from(u32::from(address) & mask);
        Target::Many { text: format!("{first}/{size}"), first, last: Ipv4Addr::from(u32::from(address) | !mask) }
    }

    pub fn count(&self) -> u32 {
        match self {
            Target::Many { first, last, .. } => (u32::from(*last) - u32::from(*first)).saturating_add(1),
            _ => 1,
        }
    }

    pub fn has(&self, address: IpAddr) -> bool {
        match (self, address) {
            (Target::Many { first, last, .. }, IpAddr::V4(address)) => (*first..=*last).contains(&address),
            (Target::One(one), IpAddr::V4(address)) => *one == address,
            (Target::Six(one, _), IpAddr::V6(address)) => *one == address,
            _ => false,
        }
    }

    /// Does it only reach this PC and the networks around it? Everything else belongs to somebody else, most likely.
    pub fn is_near(&self) -> bool {
        let near = |a: Ipv4Addr| a.is_private() || a.is_loopback() || a.is_link_local();
        match self {
            // each of these networks is in one piece, and none is next to another
            Target::Many { first, last, .. } => near(*first) && near(*last) && u32::from(*last) - u32::from(*first) < 1 << 24,
            Target::One(one) => near(*one),
            Target::Six(one, _) => one.is_loopback() || one.is_unicast_link_local() || one.is_unique_local(),
            Target::Name(name) => {
                let name = name.trim_end_matches('.').to_ascii_lowercase();
                !name.contains('.')
                    || name == "fritz.box"
                    || [".local", ".lan", ".home", ".internal", ".home.arpa", ".fritz.box"].iter().any(|end| name.ends_with(end))
            }
        }
    }
}

impl std::fmt::Display for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Target::Many { text, .. } | Target::Name(text) => f.write_str(text),
            Target::One(one) => one.fmt(f),
            Target::Six(one, None) => one.fmt(f),
            Target::Six(one, Some(card)) => write!(f, "{one}%{card}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Ports {
    /// The 1,000 that are used most, as nmap knows them, and the 100.
    Usual,
    Few,
    All,
    /// "22,80,8000-8100"
    These(String),
}

impl Ports {
    /// "usual", "few", "all", or numbers as somebody types them. None: something in it is no port.
    pub fn read(text: &str) -> Option<Ports> {
        match text.trim() {
            "usual" => return Some(Ports::Usual),
            "few" => return Some(Ports::Few),
            "all" => return Some(Ports::All),
            _ => {}
        }
        let one = |part: &str| match part.split_once('-') {
            None => port(part).map(|n| n.to_string()),
            Some((from, to)) => port(from).zip(port(to)).filter(|(from, to)| from <= to).map(|(from, to)| format!("{from}-{to}")),
        };
        let parts = text.split([',', ' ', ';']).filter(|part| !part.is_empty()).map(one).collect::<Option<Vec<String>>>()?;
        let list = parts.join(",");
        (1..=LONGEST).contains(&list.len()).then_some(Ports::These(list))
    }

    pub fn word(&self) -> &str {
        match self {
            Ports::Usual => "usual",
            Ports::Few => "few",
            Ports::All => "all",
            Ports::These(list) => list,
        }
    }
}

pub fn port(text: &str) -> Option<u16> {
    text.parse().ok().filter(|n| *n > 0 && text.bytes().all(|b| b.is_ascii_digit()))
}

/// A look at the ports of one or more devices.
#[derive(Debug, Clone, PartialEq)]
pub struct Scan {
    pub target: Target,
    pub ports: Ports,
    /// UDP rather than TCP. Only root may do that.
    pub udp: bool,
    /// Asks what answers there for its name and version.
    pub versions: bool,
    /// Guesses the system from the way it answers. Only root may do that.
    pub system: bool,
    /// Looks at the ports without waiting for a sign that somebody is there.
    pub silent: bool,
}

/// How often nmap says how far it is.
const STATS: [&str; 2] = ["--stats-every", "5s"];

impl Scan {
    pub fn needs_root(&self) -> bool {
        self.udp || self.system
    }

    /// The words behind `ACTION`.
    pub fn words(&self) -> String {
        let flags = [(self.udp, "udp"), (self.versions, "versions"), (self.system, "system"), (self.silent, "silent")];
        let flags = flags.iter().filter(|(on, _)| *on).map(|(_, word)| format!(" {word}")).collect::<String>();
        format!("{} {}{flags}", self.target, self.ports.word())
    }

    pub fn of(words: &[&str]) -> Option<Scan> {
        let [target, ports, flags @ ..] = words else { return None };
        if !flags.iter().all(|flag| ["udp", "versions", "system", "silent"].contains(flag)) {
            return None;
        }
        let on = |word: &str| flags.contains(&word);
        let (target, ports) = (Target::read(target)?, Ports::read(ports)?);
        Some(Scan { target, ports, udp: on("udp"), versions: on("versions"), system: on("system"), silent: on("silent") })
            .filter(|scan| scan.target.count() <= MOST_WITH_PORTS)
    }

    /// names: looks up what the devices are called.
    pub fn command(&self, root: bool, names: bool) -> Vec<String> {
        let mut cmd: Vec<&str> = vec!["nmap", "-T4"];
        cmd.extend(STATS);
        if matches!(self.target, Target::Six(..)) {
            cmd.push("-6");
        }
        if !names {
            cmd.push("-n");
        }
        if self.silent {
            cmd.push("-Pn");
        }
        cmd.push(match (self.udp, root) {
            (true, _) => "-sU",
            (false, true) => "-sS",
            (false, false) => "-sT",
        });
        if self.versions {
            cmd.push("-sV");
        }
        if self.system {
            cmd.push("-O");
        }
        match &self.ports {
            Ports::Usual => {}
            Ports::Few => cmd.push("-F"),
            Ports::All => cmd.push("-p-"),
            Ports::These(list) => cmd.extend(["-p", list]),
        }
        let target = self.target.to_string();
        cmd.push(&target);
        cmd.into_iter().map(String::from).collect()
    }
}

/// Which devices are there.
pub fn find(target: &Target, names: bool) -> Vec<String> {
    let six = matches!(target, Target::Six(..));
    let target = target.to_string();
    let mut cmd = vec!["nmap", "-T4", STATS[0], STATS[1], "-sn"];
    cmd.extend(six.then_some("-6"));
    if !names {
        cmd.push("-n");
    }
    cmd.push(&target);
    cmd.into_iter().map(String::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> String {
        Target::read(text).map_or("-".into(), |t| format!("{t} {}", t.count()))
    }

    #[test]
    fn numbers_are_no_names() {
        // the programs take these as addresses
        for text in ["0x08080808", "0x8.8.8.8", "0x7f.1", "0X7F000001"] {
            assert_eq!(read(text), "-", "{text}");
        }
        for text in ["0xcafe-pc", "10x", "4th.lan", "face.b00c"] {
            assert_eq!(read(text), format!("{text} 1"));
        }
    }

    #[test]
    fn devices_with_ipv6() {
        assert_eq!(find(&Target::read("fe80::1%enp3s0").unwrap(), true).join(" "), "nmap -T4 --stats-every 5s -sn -6 fe80::1%enp3s0");
    }

    #[test]
    fn what_can_be_scanned() {
        for (typed, is) in [
            (" 192.168.1.5 ", "192.168.1.5 1"),
            ("192.168.1.77/24", "192.168.1.0/24 256"),
            ("10.0.0.0/8", "10.0.0.0/8 16777216"),
            ("192.168.1.7/32", "192.168.1.7 1"),
            ("192.168.1.10-50", "192.168.1.10-50 41"),
            ("192.168.1.10-192.168.1.50", "192.168.1.10-50 41"),
            ("fd00::5", "fd00::5 1"),
            ("fe80::1%enp3s0", "fe80::1%enp3s0 1"),
            ("nas", "nas 1"),
            ("my-nas_2.local", "my-nas_2.local 1"),
            // names can begin with a number, or have a "-" that is no range
            ("3com-switch.lan", "3com-switch.lan 1"),
        ] {
            assert_eq!(read(typed), is, "{typed}");
        }
        for typed in [
            "",
            "-iL",
            "--script=x",
            "a b",
            "192.168.1.50-10",
            "192.168.1.10-192.168.2.50",
            "192.168.1.5/33",
            "192.168.1.5/",
            "0.0.0.0/0",
            "nas/24",
            "192.168.1",
            "1.2.3.4.5",
            "192.168.1.*",
            "192.168.1-3.5",
            "5",
            "fd00::/64",
            "fe80::1%",
            "fe80::1%a b",
            "fe80::1%-x;",
            "::x",
            "a;b",
            "$(x)",
            "ex\u{e4}mple",
            ".local",
        ] {
            assert_eq!(read(typed), "-", "{typed}");
        }
        assert_eq!(read(&"a".repeat(254)), "-");
    }

    #[test]
    fn whose_devices_they_are() {
        let near = |text: &str| Target::read(text).unwrap().is_near();
        for text in [
            "192.168.1.0/24",
            "10.0.0.0/8",
            "172.16.3.4",
            "127.0.0.1",
            "169.254.3.3",
            "::1",
            "fe80::1%eth0",
            "fd00::5",
            "nas",
            "NAS.Local",
            "tv.fritz.box.",
            "fritz.box",
        ] {
            assert!(near(text), "{text}");
        }
        for text in [
            "1.1.1.1",
            "192.168.0.0/15",
            "172.32.0.1",
            "9.255.255.0/8",
            "2606:4700::1111",
            "example.org",
            "local.example.org",
            "notlocal.example",
            "notfritz.box",
        ] {
            assert!(!near(text), "{text}");
        }
        let net = Target::read("192.168.1.0/24").unwrap();
        assert!(net.has("192.168.1.255".parse().unwrap()) && !net.has("192.168.2.0".parse().unwrap()) && !net.has("::1".parse().unwrap()));
    }

    #[test]
    fn ports() {
        let list = |text: &str| Ports::read(text).map_or("-".into(), |p| p.word().to_string());
        assert_eq!([list("22, 80 8000-8100"), list("all"), list(" usual "), list("65535")], ["22,80,8000-8100", "all", "usual", "65535"]);
        for text in ["", ",", "0", "65536", "80-22", "-", "1-", "-5", "+5", "http", "U:53", "22,x", "1-2-3"] {
            assert_eq!(list(text), "-", "{text}");
        }
        assert_eq!(list(&vec!["10000"; 40].join(",")), "-");
        assert_eq!(list("٣"), "-");
    }

    #[test]
    fn the_words_of_nmap() {
        let mut scan =
            Scan { target: Target::read("192.168.1.5").unwrap(), ports: Ports::Usual, udp: false, versions: false, system: false, silent: false };
        assert!(!scan.needs_root());
        assert_eq!(scan.command(false, true).join(" "), "nmap -T4 --stats-every 5s -sT 192.168.1.5");
        assert_eq!(scan.words(), "192.168.1.5 usual");
        scan = Scan { ports: Ports::read("22,80").unwrap(), udp: true, versions: true, system: true, silent: true, ..scan };
        assert!(scan.needs_root());
        assert_eq!(scan.words(), "192.168.1.5 22,80 udp versions system silent");
        assert_eq!(scan.command(true, false).join(" "), "nmap -T4 --stats-every 5s -n -Pn -sU -sV -O -p 22,80 192.168.1.5");
        let six = Scan { target: Target::read("fe80::1%eth0").unwrap(), ports: Ports::All, udp: false, system: true, ..scan.clone() };
        assert_eq!(six.command(true, false).join(" "), "nmap -T4 --stats-every 5s -6 -n -Pn -sS -sV -O -p- fe80::1%eth0");
        // and back
        for scan in [scan, six] {
            assert_eq!(Scan::of(&scan.words().split(' ').collect::<Vec<_>>()), Some(scan));
        }
        for words in ["", "192.168.1.5", "-iL usual", "192.168.1.5 -oN", "192.168.1.5 usual script", "10.0.0.0/16 usual"] {
            assert_eq!(Scan::of(&words.split(' ').collect::<Vec<_>>()), None, "{words}");
        }
        assert_eq!(find(&Target::read("192.168.1.9/24").unwrap(), true).join(" "), "nmap -T4 --stats-every 5s -sn 192.168.1.0/24");
    }
}
