// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Which devices are in the network, and which of their ports are open. nmap finds that out, and ncat tries single ports. What they found is kept
//! for as long as the window is open, and nowhere else.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use crew_base::scan::{self, Ports, Scan, Target};
use regex::Regex;
use serde_json::Value;

use crate::pc::{Emit, Pc, Stopper, stays_open};
use crate::step::{Closing, Ended, Fix, ended};
use crate::text::printable;
use crate::{netcheck, odd, tr, trn};

const PAGES: &[&str] = &["DEVICES & PORTS"];
/// Letters of what a device says about itself.
const LONGEST: usize = 120;
/// A network with more addresses isn't searched without a question.
const SMALL: u32 = 4096;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Port {
    pub number: u16,
    pub udp: bool,
    /// As nmap says it: "open", "closed", "filtered", "open|filtered".
    pub state: String,
    pub service: String,
    pub version: String,
}

impl Port {
    pub fn is_open(&self) -> bool {
        self.state == "open"
    }

    pub fn name(&self) -> String {
        format!("{}/{}", self.number, if self.udp { "udp" } else { "tcp" })
    }

    pub fn how(&self) -> String {
        how(&self.state)
    }

    /// The address for a browser, if a web page is behind it.
    pub fn page(&self, host: &Host) -> Option<String> {
        let web = self.service.contains("http") || matches!(self.number, 80 | 443 | 8080 | 8443);
        if self.udp || !self.is_open() || !web {
            return None;
        }
        let safe = ["https", "ssl/http"].iter().any(|word| self.service.contains(word)) || matches!(self.number, 443 | 8443);
        let address = match host.address {
            IpAddr::V4(address) => address.to_string(),
            // a browser can't open one that only counts behind one network card
            IpAddr::V6(address) if address.is_unicast_link_local() => return None,
            IpAddr::V6(address) => format!("[{address}]"),
        };
        Some(format!("{}://{address}:{}/", if safe { "https" } else { "http" }, self.number))
    }

    /// What such a port is there for, as far as the number says it.
    pub fn about(&self) -> String {
        match (self.udp, self.number) {
            (false, 20 | 21) => tr!("Files (FTP). Names and passwords go through the network unencrypted."),
            (false, 22) => tr!("Sign-in from another device, encrypted (SSH)."),
            (false, 23) => tr!("Sign-in from another device without encryption (Telnet). Better turned off."),
            (false, 25 | 465 | 587) => tr!("Takes mail (SMTP)."),
            (_, 53) => tr!("Looks up names (DNS). A router has this."),
            (false, 80 | 443 | 8000 | 8080 | 8443) => tr!("A web page. Many devices have their settings there."),
            (false, 111 | 2049) => tr!("Shared folders (NFS)."),
            (false, 139 | 445) => tr!("Shared folders (Windows or Samba)."),
            (false, 515 | 631 | 9100) => tr!("A printer."),
            (false, 554 | 8554) => tr!("Video, such as that of a camera (RTSP)."),
            (true, 1900) => tr!("Devices find each other, and can open ports in the router (UPnP)."),
            (false, 1883 | 8883) => tr!("Messages between the devices of a smart home (MQTT)."),
            (false, 1433 | 3306 | 5432 | 6379 | 27017) => tr!("A database. The whole network shouldn't reach it."),
            (false, 3389) => tr!("The desktop from another device (RDP)."),
            (false, 5900..=5903) => tr!("The desktop from another device (VNC)."),
            (true, 5353) => tr!("Devices find each other by name (mDNS)."),
            (false, 7000 | 8009) => tr!("Takes music and video from other devices."),
            _ => String::new(),
        }
    }
}

/// The state of a port, in our words.
pub fn how(state: &str) -> String {
    match state {
        // on buttons, the word means something else
        "open" => tr!("Open (port)").replace(" (port)", ""),
        "closed" => tr!("Closed"),
        "filtered" => tr!("No answer, most likely a firewall"),
        QUIET => tr!("Open, or a firewall keeps quiet"),
        other => other.into(),
    }
}

/// An open one that doesn't answer looks the same as one behind a firewall.
const QUIET: &str = "open|filtered";

/// How the ports of a device were looked at.
#[derive(Debug, Clone, PartialEq)]
pub struct Looked {
    pub ports: Ports,
    /// What isn't in the list: how many, and how they are, such as (997, "closed").
    pub rest: Vec<(u32, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Host {
    pub address: IpAddr,
    /// The network card of this PC that an address belongs to which only counts behind one.
    card: Option<String>,
    pub name: String,
    /// Of its network card.
    pub mac: String,
    pub maker: String,
    /// It answered the last time.
    pub up: bool,
    /// It doesn't answer programs, but the network knows that it is there.
    pub silent: bool,
    pub system: String,
    pub ports: Vec<Port>,
    pub tcp: Option<Looked>,
    pub udp: Option<Looked>,
}

impl Host {
    pub fn new(address: IpAddr) -> Host {
        Host {
            address,
            card: None,
            name: String::new(),
            mac: String::new(),
            maker: String::new(),
            up: true,
            silent: false,
            system: String::new(),
            ports: vec![],
            tcp: None,
            udp: None,
        }
    }

    /// "nas.lan, 192.168.1.5"
    pub fn title(&self) -> String {
        if self.name.is_empty() { self.address.to_string() } else { format!("{}, {}", self.name, self.address) }
    }

    /// How a program finds it: "192.168.1.5", or "fe80::1%enp3s0".
    pub fn place(&self) -> String {
        self.card.as_ref().map_or_else(|| self.address.to_string(), |card| format!("{}%{card}", self.address))
    }

    pub fn open(&self) -> usize {
        self.ports.iter().filter(|p| p.is_open()).count()
    }

    /// TCP comes first, and both are in the order of their numbers.
    fn put(&mut self, port: Port) {
        match self.ports.binary_search_by_key(&(port.udp, port.number), |p| (p.udp, p.number)) {
            Ok(n) => self.ports[n] = port,
            Err(n) => self.ports.insert(n, port),
        }
    }

    /// With another network card, it is another device: what was known of the old one goes. named: the name comes from the new one.
    /// udp: such ports of the new one were just looked at, or the others. None: no ports were.
    fn wears(&mut self, mac: String, named: bool, udp: Option<bool>) {
        if !self.mac.is_empty() && self.mac != mac {
            if !named {
                self.name.clear();
            }
            self.maker.clear();
            self.ports.retain(|port| Some(port.udp) == udp);
            if udp != Some(false) {
                self.tcp = None;
            }
            if udp != Some(true) {
                self.udp = None;
            }
            if udp.is_none() {
                self.system.clear();
            }
        }
        self.mac = mac;
    }

    /// The address of its network card is a made-up one, as phones have it so that nobody recognises them.
    pub fn is_made_up(&self) -> bool {
        self.maker.is_empty() && u8::from_str_radix(self.mac.get(..2).unwrap_or_default(), 16).is_ok_and(|first| first & 2 != 0)
    }
}

/// All that was found. Whoever has a copy sees the same.
#[derive(Debug, Clone, Default)]
pub struct Known(Arc<Mutex<Vec<Host>>>);

impl Known {
    fn lock(&self) -> MutexGuard<'_, Vec<Host>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn all(&self) -> Vec<Host> {
        self.lock().clone()
    }

    pub fn forget(&self) {
        self.lock().clear();
    }

    fn with(&self, address: IpAddr, change: impl FnOnce(&mut Host)) {
        let mut all = self.lock();
        let n = match all.binary_search_by_key(&address, |host| host.address) {
            Ok(n) => n,
            Err(n) => {
                all.insert(n, Host::new(address));
                n
            }
        };
        change(&mut all[n]);
    }
}

// ---------- what nmap says ----------

static REPORT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^Nmap scan report for (?:(\S+) \(([^()\s]+)\)|(\S+))(?: \[host down.*\])?$").expect("a good pattern"));
static PORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d+)/(tcp|udp)\s+(\S+)\s+(\S+)(?:\s+(.*))?$").expect("a good pattern"));
static REST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+) (open\|filtered|closed|filtered|unfiltered)").expect("a good pattern"));
/// How an older nmap says that all of them are alike, such as "All 1000 scanned ports on nas.lan (192.168.1.5) are closed (998) or filtered (2)".
static ALIKE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:The|All) (\d+) scanned ports? on .+ (?:is|are) (.+)$").expect("a good pattern"));
static STATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(open\|filtered|closed|filtered|unfiltered)(?: \((\d+)\))?$").expect("a good pattern"));
static DONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^Nmap done: \d+ IP address(?:es)? \((\d+) hosts? up\)").expect("a good pattern"));

/// How many ports aren't listed one by one, and how they are.
fn unlisted(line: &str) -> Option<Vec<(u32, String)>> {
    if let Some(rest) = line.strip_prefix("Not shown: ") {
        return Some(REST.captures_iter(rest).filter_map(|one| Some((one[1].parse().ok()?, one[2].to_string()))).collect());
    }
    let found = ALIKE.captures(line)?;
    let one = |part: &str| {
        let state = STATE.captures(part)?;
        Some((state.get(2).map_or(&found[1], |n| n.as_str()).parse().ok()?, state[1].to_string()))
    };
    found[2].split(" or ").map(one).collect()
}

/// Understands the output of nmap, line by line, and puts it with what is known.
struct Reader {
    known: Known,
    /// None: it only looks for devices. True: UDP.
    ports: Option<(Ports, bool)>,
    now: Option<IpAddr>,
    seen: HashSet<IpAddr>,
    named: HashSet<IpAddr>,
    /// Devices that it said something about.
    reports: usize,
    /// It says of every address that somebody is there. So only a port that answers shows that, and until then these lines wait.
    silent: bool,
    held: Vec<String>,
    /// How many devices answered. None: it didn't come to an end.
    up: Option<u32>,
    unknown_name: bool,
    /// How often in a row it said that it waits for names and gets nowhere.
    waits: u32,
}

impl Reader {
    fn new(known: &Known, ports: Option<(Ports, bool)>) -> Reader {
        Reader {
            known: known.clone(),
            ports,
            now: None,
            seen: HashSet::new(),
            named: HashSet::new(),
            reports: 0,
            silent: false,
            held: vec![],
            up: None,
            unknown_name: false,
            waits: 0,
        }
    }

    fn of(scan: &Scan, known: &Known) -> Reader {
        Reader { silent: scan.silent, ..Reader::new(known, Some((scan.ports.clone(), scan.udp))) }
    }

    fn udp(&self) -> Option<bool> {
        self.ports.as_ref().map(|(_, udp)| *udp)
    }

    fn line(&mut self, line: &str) {
        let line = line.trim_end();
        if !self.silent {
            return self.take(line);
        }
        let begins = REPORT.is_match(line);
        if begins || DONE.is_match(line) {
            self.held.clear();
            self.reports += usize::from(begins);
            self.now = None;
        }
        if !begins && self.held.is_empty() {
            return self.take(line);
        }
        self.held.push(line.to_string());
        let answers = |state: &str| ["open", "closed", "unfiltered"].contains(&state);
        let port = PORT.captures(line).is_some_and(|found| answers(&found[3]));
        // even if every port keeps quiet, its network card has answered
        let card = line.starts_with("MAC Address: ");
        if port || card || unlisted(line).is_some_and(|all| all.iter().any(|(_, state)| answers(state))) {
            let held = std::mem::take(&mut self.held);
            self.reports -= 1; // it is counted there
            held.iter().for_each(|line| self.take(line));
        }
    }

    fn take(&mut self, line: &str) {
        if line.contains("DNS resolution") && line.contains("About 0.00% done") {
            self.waits += 1;
        } else if !line.starts_with("Stats: ") {
            self.waits = 0;
        }
        if let Some(found) = REPORT.captures(line) {
            let word = |n: usize| found.get(n).map_or("", |m| m.as_str());
            let (name, address) = if word(2).is_empty() { ("", word(3)) } else { (word(1), word(2)) };
            let (address, card) = address.split_once('%').map_or((address, None), |(address, card)| (address, Some(card)));
            let address = address.parse::<IpAddr>().ok().filter(|_| !line.contains("[host down"));
            self.now = address;
            self.reports += 1;
            if let Some(address) = address {
                self.begin(address, name, card);
            }
            return;
        }
        if let Some(done) = DONE.captures(line) {
            (self.now, self.up) = (None, done[1].parse().ok());
        }
        self.unknown_name |= line.starts_with("Failed to resolve ");
        let Some(now) = self.now else { return };
        let (looked, named) = (self.udp(), self.named.contains(&now));
        self.known.with(now, |host| {
            if let Some(found) = PORT.captures(line) {
                let word = |n: usize| found.get(n).map_or(String::new(), |m| printable(m.as_str(), LONGEST));
                let service = Some(word(4)).filter(|name| name != "unknown").unwrap_or_default();
                let Ok(number) = found[1].parse() else { return };
                host.put(Port { number, udp: &found[2] == "udp", state: word(3), service, version: word(5) });
            } else if let Some(card) = line.strip_prefix("MAC Address: ") {
                let (mac, maker) = card.split_once(" (").unwrap_or((card, ""));
                host.wears(mac.to_uppercase(), named, looked);
                host.maker = Some(printable(maker.trim_end_matches(')'), LONGEST)).filter(|maker| maker != "Unknown").unwrap_or_default();
            } else if let Some(rest) = unlisted(line) {
                if let Some(looked) = if looked == Some(true) { &mut host.udp } else { &mut host.tcp } {
                    looked.rest = rest;
                }
            } else if let Some(system) = line.strip_prefix("OS details: ") {
                host.system = printable(system, LONGEST);
            } else if let Some(guesses) = line.strip_prefix("Aggressive OS guesses: ") {
                host.system = printable(guesses.split("%)").next().unwrap_or_default(), LONGEST) + "%)";
            } else if let Some(about) = line.strip_prefix("Service Info: ").filter(|_| host.system.is_empty()) {
                let system = about.split("; ").find_map(|part| part.strip_prefix("OS: ").or_else(|| part.strip_prefix("OSs: ")));
                host.system = printable(system.unwrap_or_default(), LONGEST);
            }
        });
    }

    fn begin(&mut self, address: IpAddr, name: &str, card: Option<&str>) {
        self.seen.insert(address);
        if !name.is_empty() {
            self.named.insert(address);
        }
        self.known.with(address, |host| {
            (host.up, host.silent) = (true, false);
            if !name.is_empty() {
                host.name = printable(name, LONGEST);
            }
            if let Some(card) = card {
                host.card = Some(printable(card, LONGEST));
            }
            if let Some((ports, udp)) = &self.ports {
                host.ports.retain(|port| port.udp != *udp);
                let looked = Some(Looked { ports: ports.clone(), rest: vec![] });
                if *udp {
                    host.udp = looked
                } else {
                    host.tcp = looked
                }
                host.system.clear();
            }
        });
    }
}

/// Passes the output on and reads along. Some versions of nmap wait for ever for the names of the devices when nobody answers that. Then it is ended.
struct Ears<'a> {
    emit: &'a mut dyn Emit,
    reader: &'a mut Reader,
    stopper: &'a Stopper,
    hangs: bool,
}

/// Lines about it that come in a row, one every five seconds. With a server that keeps quiet, it gives up by itself before that.
const PATIENCE: u32 = 5;

impl Emit for Ears<'_> {
    fn line(&mut self, text: &str) {
        self.emit.line(text);
        self.reader.line(text);
        if self.reader.waits >= PATIENCE && !self.hangs && !self.stopper.stopped() {
            self.hangs = true;
            self.stopper.cut();
        }
    }
}

/// Runs it, and once more without the names of the devices if they are what it stumbles over. Says its exit code.
fn nmap(pc: &Pc, emit: &mut dyn Emit, reader: &mut Reader, command: &dyn Fn(bool) -> Vec<String>, stopper: &Stopper) -> i32 {
    let mut ears = Ears { emit, reader, stopper, hangs: false };
    // it gets no terminal: what a device says about itself shouldn't draw on one
    let code = pc.stream_with(&command(true), &mut ears, Some(""), stopper);
    if stopper.stopped() || code >= 0 && !ears.hangs {
        return code;
    }
    ears.emit.line(&tr!("The names of the devices can't be looked up. Once more, without them."));
    ears.reader.waits = 0;
    pc.stream_with(&command(false), &mut ears, Some(""), stopper)
}

fn note_odd(pc: &Pc, reader: &Reader) {
    let fits = reader.up.unwrap_or(0) == 0 || reader.reports > 0;
    odd::note(pc, PAGES, &["nmap"], &format!("{:?} devices, {} understood", reader.up, reader.reports), fits);
}

// ---------- what the network itself knows ----------

/// A network that this PC is in.
#[derive(Debug, Clone, PartialEq)]
pub struct Net {
    pub card: String,
    pub address: Ipv4Addr,
    pub size: u8,
    /// The way to the internet goes through it.
    pub out: bool,
}

impl Net {
    pub fn whole(&self) -> Target {
        Target::net(self.address, self.size)
    }

    /// The part of a large network that is around this PC.
    pub fn part(&self) -> Option<Target> {
        (self.whole().count() > SMALL).then(|| Target::net(self.address, 24))
    }
}

/// Those with a way out first. cards: from ip.
fn nets(cards: &Value, out: &[String]) -> Vec<Net> {
    let mut all: Vec<Net> = vec![];
    for card in cards.as_array().into_iter().flatten() {
        let name = card["ifname"].as_str().unwrap_or_default();
        for a in card["addr_info"].as_array().into_iter().flatten() {
            let (Some(address), Some(size)) = (a["local"].as_str().and_then(|a| a.parse::<Ipv4Addr>().ok()), a["prefixlen"].as_u64()) else {
                continue;
            };
            // from 31 on, there is nobody else in it
            if name == "lo" || address.is_loopback() || address.is_link_local() || !(8..31).contains(&size) {
                continue;
            }
            let net = Net { card: name.into(), address, size: size as u8, out: out.contains(&name.to_string()) };
            // a PC can be in the same one twice, with a cable and with Wi-Fi
            match all.iter_mut().find(|other| other.whole() == net.whole()) {
                Some(other) => other.out |= net.out,
                None => all.push(net),
            }
        }
    }
    all.sort_by_key(|net| !net.out);
    all
}

/// Where this PC is.
#[derive(Debug, Clone, Default)]
pub struct Here {
    /// What can be searched. Those with IPv6 are too large for that.
    pub nets: Vec<Net>,
    own: Vec<IpAddr>,
    routers: Vec<IpAddr>,
}

impl Here {
    pub fn look(pc: &Pc) -> Here {
        let cards = odd::json(pc, PAGES, 10.0, &["ip", "-j", "addr"], |said| odd::rows_with(said, "ifname")).unwrap_or_default();
        let addresses = cards.as_array().into_iter().flatten().flat_map(|card| card["addr_info"].as_array().into_iter().flatten());
        let own = addresses.filter_map(|a| a["local"].as_str()?.parse().ok()).collect();
        Here { nets: nets(&cards, &netcheck::ways_out(pc)), own, routers: netcheck::routers(pc) }
    }

    /// It has an address that others can reach.
    pub fn is_somewhere(&self) -> bool {
        self.own.iter().any(|a| !a.is_loopback())
    }

    /// What nmap can't know about a device.
    pub fn role(&self, address: IpAddr) -> Option<String> {
        match () {
            () if self.own.contains(&address) => Some(tr!("This PC")),
            () if self.routers.contains(&address) => Some(tr!("Router")),
            () => None,
        }
    }

    /// The network that can be searched without a question: there is only one, and it isn't large.
    pub fn plain(&self) -> Option<Target> {
        let mut out = self.nets.iter().filter(|net| net.out);
        let net = out.next().filter(|net| net.part().is_none())?.whole();
        out.next().is_none().then_some(net)
    }
}

/// The packages with nmap and ncat are in a source of Zypper that is off. Its name.
pub fn closed_source(pc: &Pc) -> Option<String> {
    let mut files = pc.list("/etc/zypp/repos.d").into_iter().filter(|file| file.to_string_lossy().ends_with("non-oss.repo"));
    files.find_map(|file| {
        let text = std::fs::read_to_string(file).ok()?;
        let off = text.lines().any(|line| line.trim() == "enabled=0");
        let name = text.lines().find_map(|line| line.trim().strip_prefix('[')?.strip_suffix(']'))?;
        (off && name.bytes().all(|b| b.is_ascii_alphanumeric() || b":-_.".contains(&b))).then(|| name.to_string())
    })
}

/// Who this PC has just heard of: address, that of the network card, and how sure that is.
fn neighbours(pc: &Pc) -> Vec<(IpAddr, String, String)> {
    let one = |line: &str| {
        let words: Vec<&str> = line.split_whitespace().collect();
        let mac = words.iter().skip_while(|word| **word != "lladdr").nth(1)?;
        Some((words.first()?.parse().ok()?, mac.to_uppercase(), words.last()?.to_string()))
    };
    pc.run_for(5.0, ["ip", "-4", "neigh", "show"]).1.lines().filter_map(one).collect()
}

/// The makers of these network cards, from the list that comes with nmap.
fn makers(pc: &Pc, macs: &[String]) -> Vec<String> {
    let list = pc.read("/usr/share/nmap/nmap-mac-prefixes").unwrap_or_default();
    let digits: Vec<String> = macs.iter().map(|mac| mac.replace(':', "")).collect();
    let mut found = vec![(0, String::new()); macs.len()];
    for (start, name) in list.lines().filter(|line| !line.starts_with('#')).filter_map(|line| line.split_once(' ')) {
        for (n, mac) in digits.iter().enumerate() {
            // a maker can have a part of a larger block
            if start.len() >= 6 && start.len() > found[n].0 && mac.starts_with(start) {
                found[n] = (start.len(), printable(name, LONGEST));
            }
        }
    }
    found.into_iter().map(|(_, name)| name).collect()
}

/// Adds what the PC learned when it called at every address: the network cards of the devices, and those that didn't answer nmap.
fn add_neighbours(pc: &Pc, target: &Target, reader: &mut Reader, stopper: &Stopper) {
    let mut all = neighbours(pc);
    let new = |all: &[(IpAddr, String, String)], seen: &HashSet<IpAddr>, states: &[&str]| -> Vec<IpAddr> {
        let fits =
            |(address, _, state): &&(IpAddr, String, String)| target.has(*address) && !seen.contains(address) && states.contains(&state.as_str());
        all.iter().filter(fits).map(|(address, ..)| *address).collect()
    };
    // it asks once more whether these are still there
    let mut tries = 0;
    while tries < 8 && !stopper.stopped() && !new(&all, &reader.seen, &["DELAY", "PROBE"]).is_empty() {
        pc.sleep(1.0);
        all = neighbours(pc);
        tries += 1;
    }
    for address in new(&all, &reader.seen, &["REACHABLE", "STALE"]) {
        if reader.silent {
            reader.begin(address, "", None); // its ports were looked at, and none of them answered
        }
        reader.seen.insert(address);
        reader.known.with(address, |host| (host.up, host.silent) = (true, true));
    }
    add_cards(pc, all, reader);
}

/// The network cards of the devices that it found, and who made them.
fn add_cards(pc: &Pc, all: Vec<(IpAddr, String, String)>, reader: &Reader) {
    let found: Vec<_> = all.into_iter().filter(|(address, ..)| reader.seen.contains(address)).collect();
    let macs: Vec<String> = found.iter().map(|(_, mac, _)| mac.clone()).collect();
    for ((address, mac, _), maker) in found.into_iter().zip(makers(pc, &macs)) {
        reader.known.with(address, |host| {
            host.wears(mac, reader.named.contains(&address), reader.udp());
            host.maker = maker;
        });
    }
}

// ---------- the steps ----------

fn step(title: String, note: String, stop: &Stopper, work: impl Fn(&Pc, &mut dyn Emit) -> Ended + Send + Sync + 'static) -> Fix {
    Fix {
        record: String::new(),
        group: String::new(),
        free: note.is_empty(),
        grave: !note.is_empty(),
        stop: Some(stop.clone()),
        closing: Closing::Stops,
        looks: true,
        ..Fix::own("net-scan", title, note, Arc::new(work))
    }
}

/// "" when only this PC and the networks around it are looked at.
fn warning(target: &Target) -> String {
    if target.is_near() {
        return String::new();
    }
    tr!(
        "This isn't in your own network. Only scan what is yours, or whose owner agreed: others can take a scan as an attack, and in many countries it isn't allowed."
    )
}

/// The same for a single port.
fn warning_of_one(target: &Target) -> String {
    if target.is_near() {
        return String::new();
    }
    tr!("This isn't in your own network. Only connect to what is meant for you or everybody, or whose owner agreed: others can take it as an attack.")
}

fn end_of(code: i32, reader: &Reader, target: &Target, stopper: &Stopper) -> Option<Ended> {
    Some(match () {
        () if stopper.stopped() => ended::STOPPED.into(),
        () if reader.unknown_name => {
            let words = match target {
                Target::Six(_, Some(card)) => tr!("This PC has no network card with the name {card} now", card),
                _ => tr!("Nobody knows an IPv4 address for {name}", name = target.to_string()),
            };
            Ended::with(ended::FAILED, words)
        }
        () if code != 0 => ended::FAILED.into(),
        () => return None,
    })
}

/// Looks for devices.
pub fn find(target: Target, known: &Known) -> Result<Fix, String> {
    if target.count() > scan::MOST {
        return Err(tr!("That is too much for one go. Take a part of it, such as {example}", example = part_of(&target)));
    }
    let (stopper, known) = (Stopper::default(), known.clone());
    let (stop, title, note) = (stopper.clone(), tr!("Find devices in {network}", network = target.to_string()), warning(&target));
    Ok(step(title, note, &stop, move |pc, emit| {
        let mut reader = Reader::new(&known, None);
        let code = nmap(pc, emit, &mut reader, &|names| scan::find(&target, names), &stopper);
        note_odd(pc, &reader);
        if let Some(end) = end_of(code, &reader, &target, &stopper) {
            return end;
        }
        let place = by_address(pc, &target, &reader);
        add_neighbours(pc, &place, &mut reader, &stopper);
        nobody_else(&place, &reader);
        let words = match reader.seen.len() {
            0 => tr!("Nothing answered there"),
            n => trn!("{n} device found", "{n} devices found", n),
        };
        Ended::with(ended::DONE, words)
    }))
}

/// A device that was looked for by its name and didn't answer, by its address: only that one is in the lists.
fn by_address(pc: &Pc, target: &Target, reader: &Reader) -> Target {
    let Target::Name(name) = target else { return target.clone() };
    if !reader.seen.is_empty() {
        return target.clone();
    }
    let (code, said) = pc.run_for(10.0, ["getent", "ahostsv4", name]);
    let first = said.split_whitespace().next().filter(|_| code == 0).and_then(|word| word.parse().ok());
    first.map_or_else(|| target.clone(), Target::One)
}

/// Whoever was looked for and didn't answer isn't there now.
fn nobody_else(target: &Target, reader: &Reader) {
    for host in reader.known.lock().iter_mut().filter(|host| target.has(host.address) && !reader.seen.contains(&host.address)) {
        host.up = false;
    }
}

fn part_of(target: &Target) -> String {
    match target {
        Target::Many { first, .. } => Target::net(*first, 24).to_string(),
        other => other.to_string(),
    }
}

/// Looks at ports.
pub fn ports(scan: Scan, known: &Known) -> Result<Fix, String> {
    if scan.target.count() > scan::MOST_WITH_PORTS {
        let example = part_of(&scan.target);
        return Err(tr!("That is too much for one go. Take a part of it, such as {example}", example));
    }
    let (title, note) = (tr!("Scan the ports of {device}", device = scan.target.to_string()), warning(&scan.target));
    let known = known.clone();
    if scan.needs_root() {
        // the helper runs nmap, and what it says is read along here
        let reader = Arc::new(Mutex::new(Reader::of(&scan, &known)));
        let (hears, stopper) = (reader.clone(), Stopper::default());
        let heard = move |line: &str| hears.lock().unwrap_or_else(|e| e.into_inner()).line(line);
        let (id, stop) = (format!("{} {}", scan::ACTION, scan.words()), stopper.clone());
        let tells = move |pc: &Pc, code: i32| match code {
            ended::DONE => scanned(pc, code, &mut reader.lock().unwrap_or_else(|e| e.into_inner()), &scan, &stopper),
            _ => code.into(),
        };
        return Ok(Fix {
            record: String::new(),
            group: String::new(),
            free: note.is_empty(),
            grave: !note.is_empty(),
            stop: Some(stop),
            heard: Some(Arc::new(heard)),
            tells: Some(Arc::new(tells)),
            closing: Closing::Stops,
            looks: true,
            ..Fix::admin(id, title, note)
        });
    }
    let stopper = Stopper::default();
    let stop = stopper.clone();
    Ok(step(title, note, &stop, move |pc, emit| {
        let mut reader = Reader::of(&scan, &known);
        let code = nmap(pc, emit, &mut reader, &|names| scan.command(false, names), &stopper);
        scanned(pc, code, &mut reader, &scan, &stopper)
    }))
}

/// How a look at ports ended.
fn scanned(pc: &Pc, code: i32, reader: &mut Reader, scan: &Scan, stopper: &Stopper) -> Ended {
    note_odd(pc, reader);
    if let Some(end) = end_of(code, reader, &scan.target, stopper) {
        return end;
    }
    let answered = reader.seen.len();
    let place = by_address(pc, &scan.target, reader);
    if scan.needs_root() {
        // it called by itself then, so the PC knows nothing new
        add_cards(pc, neighbours(pc), reader);
    } else {
        add_neighbours(pc, &place, reader, stopper);
    }
    nobody_else(&place, reader);
    let counts = |port: &&Port| port.udp == scan.udp && port.is_open();
    let open: usize = reader.known.lock().iter().filter(|h| reader.seen.contains(&h.address)).map(|h| h.ports.iter().filter(counts).count()).sum();
    // usual for UDP, where an open port needn't answer
    let quiet_of = |host: &Host| {
        let listed = host.ports.iter().filter(|port| port.udp == scan.udp && port.state == QUIET).count();
        let looked = if scan.udp { &host.udp } else { &host.tcp };
        listed + looked.iter().flat_map(|looked| &looked.rest).filter(|(_, state)| state == QUIET).map(|(n, _)| *n as usize).sum::<usize>()
    };
    let quiet: usize = reader.known.lock().iter().filter(|h| reader.seen.contains(&h.address)).map(quiet_of).sum();
    let words = match (reader.seen.len(), open) {
        (0, _) if scan.silent || scan.target.count() > 1 => tr!("Nothing answered there"),
        (0, _) => {
            tr!("Nothing answered there. The device is off, or it keeps quiet. The tick “Also what seems to be off” looks at its ports anyway")
        }
        // ports that are known from earlier don't count
        _ if answered == 0 && !scan.silent => {
            tr!("What is there keeps quiet, so its ports weren't looked at. The tick “Also what seems to be off” does that")
        }
        (_, 0) if quiet > 0 => trn!(
            "No open port is certain. {n} port gave no answer: it is open, or a firewall keeps quiet",
            "No open port is certain. {n} ports gave no answer: they are open, or a firewall keeps quiet",
            quiet
        ),
        (_, 0) => tr!("No open port found"),
        (_, n) => trn!("{n} open port found", "{n} open ports found", n),
    };
    Ended::with(ended::DONE, words)
}

// ---------- single ports, with ncat ----------

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum How {
    Tcp,
    /// TCP, encrypted.
    Tls,
    Udp,
}

/// Seconds that it waits for a connection, and for more to come.
const WAIT: u32 = 10;
/// The first port that everybody may listen on.
const FREE: u16 = 1024;

fn one_place(host: &str, port: &str) -> Result<(Target, u16), String> {
    let target = Target::read(host).filter(|target| !matches!(target, Target::Many { .. }));
    let target = target.ok_or_else(|| tr!("Type one address or name, such as {address} or {name}", address = "192.168.1.5", name = "nas.local"))?;
    let port = scan::port(port.trim()).ok_or_else(|| tr!("A port is a number from 1 to 65535."))?;
    Ok((target, port))
}

/// What came of the try to connect.
#[derive(Debug, Clone, PartialEq)]
enum Way {
    Open(Option<IpAddr>),
    Refused,
    Silent,
    Unreachable,
    UnknownName,
    Else,
}

/// Passes on what ncat says, and what the user sends behind it. A terminal would have both, too.
struct Talk<'a> {
    emit: &'a mut dyn Emit,
    sends: &'a str,
    udp: bool,
    way: Way,
    idle: bool,
    in_use: bool,
}

impl<'a> Talk<'a> {
    fn new(emit: &'a mut dyn Emit, sends: &'a str, udp: bool) -> Talk<'a> {
        Talk { emit, sends, udp, way: Way::Else, idle: false, in_use: false }
    }
}

impl Emit for Talk<'_> {
    fn line(&mut self, text: &str) {
        self.emit.line(text);
        // the last thing that came doesn't have to end with a new line
        self.idle |= text.ends_with(" ms).") && text.contains("Ncat: Idle timeout expired (");
        // once it is connected over TCP, only the other end still says something new
        let Some(said) = text.strip_prefix("Ncat: ").filter(|_| self.udp || !matches!(self.way, Way::Open(_))) else { return };
        if matches!(self.way, Way::Open(_)) && said.starts_with("Connected to ") {
            return;
        }
        if let Some(place) = said.strip_prefix("Connected to ").or_else(|| said.strip_prefix("SSL connection to ")) {
            let address = place.split(' ').next().unwrap_or_default().trim_end_matches('.').rsplit_once(':').map_or("", |(address, _)| address);
            self.way = Way::Open(address.trim_matches(['[', ']']).split('%').next().and_then(|a| a.parse().ok()));
            self.sends.lines().for_each(|line| self.emit.line(line));
            return;
        }
        let has = |words: &[&str]| words.iter().any(|word| said.contains(word));
        self.in_use |= has(&["Address already in use"]);
        // a name can have several addresses, and it tries one after the other. What says the most about the port counts
        self.way = match () {
            () if has(&["Connection refused"]) => Way::Refused,
            () if self.way == Way::Refused => return,
            () if has(&["TIMEOUT", "timed out"]) => Way::Silent,
            () if self.way == Way::Silent => return,
            () if has(&["No route to host", "unreachable"]) => Way::Unreachable,
            () if has(&["Could not resolve hostname"]) => Way::UnknownName,
            () => return,
        };
    }
}

fn verdict(way: &Way, port: u16, device: &str) -> Option<String> {
    Some(match way {
        Way::Open(_) => tr!("Port {port} of {device} is open: something there answers", port, device),
        Way::Refused => tr!("Port {port} of {device} is closed: the device is there, but nothing on it takes a connection", port, device),
        Way::Silent => tr!("Port {port} of {device} doesn't answer: a firewall keeps quiet, or the device is off", port, device),
        Way::Unreachable => tr!("{device} can't be reached from here: it is off, or in another network", device),
        Way::UnknownName => tr!("Nobody knows the name {name}", name = device),
        Way::Else => return None,
    })
}

/// Finds out whether a port answers. Over UDP, that takes one byte.
pub fn check(host: &str, port: &str, how: How, known: &Known) -> Result<Fix, String> {
    let (target, port) = one_place(host, port)?;
    let (stopper, known, udp) = (Stopper::default(), known.clone(), how == How::Udp);
    let (stop, device) = (stopper.clone(), target.to_string());
    let title = tr!("Check port {port} of {device}", port, device = device.as_str());
    Ok(step(title, warning_of_one(&target), &stop, move |pc, emit| {
        let number = port.to_string();
        let mut cmd = vec!["ncat", "-v", "-z", "-w", "5"];
        cmd.extend(udp.then_some("-u"));
        cmd.extend([device.as_str(), &number]);
        let mut talk = Talk::new(emit, "", udp);
        let code = pc.stream_with(&cmd, &mut talk, Some(""), &stopper);
        if stopper.stopped() {
            return ended::STOPPED.into();
        }
        if let (true, Way::Open(_)) = (udp, &talk.way) {
            let words = tr!("UDP port {port} of {device} didn't refuse. It is open, or a firewall keeps quiet: UDP doesn't say more", port, device);
            return Ended::with(ended::DONE, words);
        }
        if let (0, Way::Open(Some(address))) = (code, &talk.way) {
            known.with(*address, |host| {
                (host.up, host.silent) = (true, false);
                if matches!(target, Target::Name(_)) {
                    host.name.clone_from(&device);
                }
                if !host.ports.iter().any(|p| (p.number, p.udp, p.is_open()) == (port, false, true)) {
                    host.put(Port { number: port, state: "open".into(), ..Port::default() });
                }
            });
        }
        if talk.way == Way::Refused && !udp {
            let mut all = known.lock();
            let ports = all.iter_mut().filter(|host| target.has(host.address)).flat_map(|host| host.ports.iter_mut());
            ports.filter(|p| (p.number, p.udp) == (port, false)).for_each(|p| p.state = "closed".into());
        }
        match verdict(&talk.way, port, &device) {
            Some(words) => Ended::with(if talk.way == Way::UnknownName { ended::FAILED } else { ended::DONE }, words),
            None => i32::from(code != 0).into(),
        }
    }))
}

/// Connects, sends this text, and shows what comes back. crlf: the lines end as the web and mail want it.
pub fn talk(host: &str, port: &str, how: How, text: &str, crlf: bool) -> Result<Fix, String> {
    let (target, port) = one_place(host, port)?;
    let stopper = Stopper::default();
    let (stop, device) = (stopper.clone(), target.to_string());
    let title = tr!("Connect to port {port} of {device}", port, device = device.as_str());
    let text = if text.is_empty() || text.ends_with('\n') { text.to_string() } else { format!("{text}\n") };
    Ok(step(title, warning_of_one(&target), &stop, move |pc, emit| {
        let (number, wait) = (port.to_string(), format!("{WAIT}s"));
        let mut cmd = vec!["ncat", "-v", "-w", &wait, "-i", &wait];
        cmd.extend(crlf.then_some("-C"));
        cmd.extend(match how {
            How::Tcp => None,
            How::Tls => Some("--ssl"),
            How::Udp => Some("-u"),
        });
        cmd.extend([device.as_str(), &number]);
        let mut talk = Talk::new(emit, &text, how == How::Udp);
        // at the end of its input, ncat hangs up, over UDP even before an answer can come
        let code = pc.stream_typed(&cmd, &mut talk, Some(stays_open(&text)), &stopper);
        match (&talk.way, code) {
            _ if stopper.stopped() => ended::STOPPED.into(),
            _ if talk.idle => Ended::with(ended::DONE, trn!("Nothing more came for {n} second", "Nothing more came for {n} seconds", WAIT)),
            (_, 0) => Ended::with(ended::DONE, tr!("The connection is closed again")),
            (Way::Open(_) | Way::Else, _) => ended::FAILED.into(),
            (way, _) => Ended { code: ended::FAILED, words: verdict(way, port, &device) },
        }
    }))
}

/// Waits for others to connect, and shows what they send, until it is stopped. from: who may do so, or "".
pub fn listen(port: &str, udp: bool, from: &str) -> Result<Fix, String> {
    let port = scan::port(port.trim()).ok_or_else(|| tr!("A port is a number from 1 to 65535."))?;
    if port < FREE {
        return Err(tr!(
            "Ports below {first} belong to the administrator. Take a higher one, such as {example}",
            first = FREE.to_string(),
            example = "5000"
        ));
    }
    let from = match from.trim() {
        "" => None,
        from => Some(
            Target::read(from)
                .filter(|t| !matches!(t, Target::Name(_)))
                .ok_or_else(|| tr!("Type an address in numbers, such as {address}", address = "192.168.1.5"))?,
        ),
    };
    let who = match &from {
        Some(from) => tr!("Only {address} may connect while this runs", address = from.to_string()),
        None => tr!("Everybody who reaches this PC can connect while this runs"),
    };
    let note = tr!(
        "{who}. What comes is shown here and goes nowhere else. The firewall of this PC may keep it out: open the port on the page Firewall for that time.",
        who
    );
    // its -k, for one after the other, is only for TCP
    let first = tr!("Over UDP, it stays with the first one who sends something.");
    let note = if udp { format!("{note} {first}") } else { note };
    let (stopper, title) = (Stopper::default(), tr!("Wait for a connection to port {port}", port));
    let (stop, grave) = (stopper.clone(), from.is_none());
    let fix = step(title, note, &stop, move |pc, emit| {
        let (number, from) = (port.to_string(), from.as_ref().map(Target::to_string));
        let mut cmd = vec!["ncat", "-v", "-l", if udp { "-u" } else { "-k" }];
        cmd.extend(from.iter().flat_map(|from| ["--allow", from]));
        cmd.push(&number);
        let mut talk = Talk::new(emit, "", udp);
        // without an end of the input, those who connect aren't told that nothing more comes
        let code = pc.stream_typed(&cmd, &mut talk, Some(stays_open("")), &stopper);
        match code {
            _ if stopper.stopped() => ended::STOPPED.into(),
            0 => ended::DONE.into(),
            _ if talk.in_use => Ended::with(ended::FAILED, tr!("Another program on this PC uses port {port} already", port)),
            _ => ended::FAILED.into(),
        }
    });
    Ok(Fix { grave, ..fix })
}

/// Answers as the programs give them, for the tests of the window too.
#[doc(hidden)]
pub mod made_up {
    pub const ADDRESSES: &str = r#"[{"ifname":"lo","addr_info":[{"family":"inet","local":"127.0.0.1","prefixlen":8},{"family":"inet6","local":"::1","prefixlen":128}]},
        {"ifname":"docker0","addr_info":[{"family":"inet","local":"172.17.0.1","prefixlen":16}]},
        {"ifname":"enp3s0","addr_info":[{"family":"inet","local":"192.168.1.20","prefixlen":24}]}]"#;
    /// The router is 192.168.1.1, behind enp3s0.
    pub const ROUTES: &str = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
        enp3s0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0\n";
    pub const NEIGHBOURS: &str = "192.168.1.1 dev enp3s0 lladdr 00:00:5e:00:53:01 REACHABLE\n192.168.1.5 dev enp3s0 lladdr 00:00:5e:00:53:05 STALE\n\
        192.168.1.9 dev enp3s0 lladdr 02:1a:2b:3c:4d:5e REACHABLE\n192.168.1.30 dev enp3s0 FAILED\n172.17.0.2 dev docker0 lladdr 02:42:ac:11:00:02 REACHABLE\n";
    pub const MAKERS: &str = "# a list\n00005E Example Networks\n00005E005 Example Boxes\nFFFFFF Nobody\n";
    pub const FOUND: &str = "Starting Nmap 7.92 ( https://nmap.org ) at 2026-12-29 07:56 UTC\n\
        Stats: 0:00:05 elapsed; 0 hosts completed (0 up), 256 undergoing Ping Scan\nPing Scan Timing: About 40.00% done; ETC: 07:56 (0:00:07 remaining)\n\
        Nmap scan report for router.lan (192.168.1.1)\nHost is up (0.00020s latency).\nNmap scan report for nas.lan (192.168.1.5)\nHost is up (0.00014s latency).\n\
        Nmap scan report for 192.168.1.20\nHost is up (0.000080s latency).\nNmap done: 256 IP addresses (3 hosts up) scanned in 2.42 seconds\n";
    pub const PORTS: &str = "Starting Nmap 7.92 ( https://nmap.org ) at 2026-12-29 07:56 UTC\nNmap scan report for nas.lan (192.168.1.5)\n\
        Host is up (0.000060s latency).\nNot shown: 995 closed tcp ports (conn-refused), 1 filtered tcp port (no-response)\n\
        PORT     STATE    SERVICE    VERSION\n22/tcp   open     ssh        OpenSSH 9.6 (protocol 2.0)\n80/tcp   open     http       example/1.0\n\
        445/tcp  filtered microsoft-ds\n8443/tcp closed   https-alt\n1 service unrecognized despite returning data.\n\
        SF-Port80-TCP:V=7.92%I=7%D=12/29%Time=6B3367AA%P=x86_64-redhat-linux-gnu%r\n22/tcp:x\nService Info: OS: Linux; CPE: cpe:/o:linux:linux_kernel\n\n\
        Service detection performed. Please report any incorrect results at https://nmap.org/submit/ .\nNmap done: 1 IP address (1 host up) scanned in 3.33 seconds\n";
    pub const OPEN: &str =
        "Ncat: Version 7.92 ( https://nmap.org/ncat )\nNcat: Connected to 192.168.1.5:80.\nNcat: 0 bytes sent, 0 bytes received in 0.00 seconds.\n";
}

#[cfg(test)]
mod tests {
    use super::made_up::*;
    use super::*;
    use crate::cleanup::made_up::Home;

    type Did = Arc<Mutex<Vec<String>>>;

    /// say: the code and the words of nmap and ncat.
    fn home(say: impl Fn(&[&str]) -> (i32, String) + Send + Sync + 'static) -> (Home, Did) {
        let (mut home, did) = (Home::new(), Did::default());
        let log = did.clone();
        home.pc = home.pc.clone().answers(move |cmd| match cmd {
            ["ip", "-j", "addr"] => Some((0, ADDRESSES.into())),
            ["ip", "-4", "neigh", "show"] => Some((0, NEIGHBOURS.into())),
            ["getent", "ahostsv4", "nas.lan"] => Some((0, "192.168.1.40    STREAM nas.lan\n192.168.1.40    DGRAM\n".into())),
            ["nmap" | "ncat", ..] => {
                log.lock().unwrap().push(cmd.join(" "));
                Some(say(cmd))
            }
            _ => None,
        });
        home.pc.put("/proc/net/route", ROUTES);
        home.pc.put("/usr/share/nmap/nmap-mac-prefixes", MAKERS);
        (home, did)
    }

    fn does(home: &Home, fix: &Fix) -> (i32, String, String) {
        let mut out: Vec<String> = vec![];
        let end = (fix.job.as_ref().unwrap())(&home.pc, &mut out);
        (end.code, end.words.unwrap_or_default(), out.join("\n"))
    }

    fn target(text: &str) -> Target {
        Target::read(text).unwrap()
    }

    fn scan_of(text: &str) -> Scan {
        Scan { target: target(text), ports: Ports::Usual, udp: false, versions: false, system: false, silent: false }
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn the_networks_of_this_pc() {
        let (home, _) = home(|_| (0, String::new()));
        let here = Here::look(&home.pc);
        let shown: Vec<_> = here.nets.iter().map(|n| (n.card.as_str(), n.whole().to_string(), n.part().map(|p| p.to_string()), n.out)).collect();
        assert_eq!(
            shown,
            [("enp3s0", "192.168.1.0/24".into(), None, true), ("docker0", "172.17.0.0/16".into(), Some("172.17.0.0/24".into()), false)]
        );
        assert_eq!(here.plain(), Some(target("192.168.1.0/24")));
        let roles = ["192.168.1.20", "192.168.1.1", "192.168.1.5"].map(|a| here.role(ip(a)).unwrap_or_default());
        assert_eq!(roles, ["This PC", "Router", ""]);
        // with two ways out, or a large network, somebody has to choose
        let two = ROUTES.to_string() + "docker0\t00000000\t010011AC\t0003\t0\t0\t600\t00000000\t0\t0\t0\n";
        home.pc.put("/proc/net/route", two);
        assert_eq!(Here::look(&home.pc).plain(), None);
    }

    #[test]
    fn a_source_that_is_off() {
        let (home, _) = home(|_| (0, String::new()));
        let repo = |on: u8| format!("# by a service\n[openSUSE:repo-non-oss]\nname=repo-non-oss\nenabled={on}\n");
        assert_eq!(closed_source(&home.pc), None);
        home.pc.put("/etc/zypp/repos.d/openSUSE:repo-non-oss-debug.repo", repo(0));
        home.pc.put("/etc/zypp/repos.d/openSUSE:repo-non-oss.repo", repo(1));
        assert_eq!(closed_source(&home.pc), None);
        home.pc.put("/etc/zypp/repos.d/openSUSE:repo-non-oss.repo", repo(0));
        assert_eq!(closed_source(&home.pc).as_deref(), Some("openSUSE:repo-non-oss"));
    }

    #[test]
    fn devices_in_the_network() {
        let (home, did) = home(|_| (0, FOUND.into()));
        let known = Known::default();
        // this one was there a while ago, and that one is somewhere else
        known.with(ip("192.168.1.77"), |host| host.name = "old.lan".into());
        known.with(ip("10.0.0.1"), |_| {});
        let fix = find(target("192.168.1.0/24"), &known).unwrap();
        assert!(fix.free && fix.record.is_empty() && fix.stop.is_some());
        let (code, words, out) = does(&home, &fix);
        assert_eq!((code, words.as_str()), (0, "4 devices found"));
        assert!(out.contains("Nmap done: 256"));
        assert_eq!(*did.lock().unwrap(), ["nmap -T4 --stats-every 5s -sn 192.168.1.0/24"]);
        let all = known.all();
        let shown: Vec<_> = all.iter().map(|h| (h.address.to_string(), h.name.as_str(), h.maker.as_str(), h.up, h.silent, h.is_made_up())).collect();
        assert_eq!(
            shown,
            [
                ("10.0.0.1".into(), "", "", true, false, false),
                ("192.168.1.1".into(), "router.lan", "Example Boxes", true, false, false),
                ("192.168.1.5".into(), "nas.lan", "Example Boxes", true, false, false),
                ("192.168.1.9".into(), "", "", true, true, true), // only the network has heard of it
                ("192.168.1.20".into(), "", "", true, false, false),
                ("192.168.1.77".into(), "old.lan", "", false, false, false),
            ]
        );
        assert_eq!(all[1].mac, "00:00:5E:00:53:01");
        assert!(find(target("10.0.0.0/8"), &known).unwrap_err().contains("10.0.0.0/24"));
        let fix = find(target("1.1.1.0/24"), &known).unwrap();
        assert!(!fix.free && fix.grave && fix.note.starts_with("This isn't in your own network."));
    }

    /// A firewall there keeps quiet, but its network card has to answer.
    #[test]
    fn a_quiet_device() {
        let down = "Note: Host seems down. If it is really up, but blocking our ping probes, try -Pn\nNmap done: 1 IP address (0 hosts up) scanned in 3.04 seconds";
        let filtered = "Nmap scan report for 192.168.1.9\nHost is up.\nAll 1000 scanned ports on 192.168.1.9 are in ignored states.\nNot shown: 1000 filtered tcp ports (no-response)\n";
        let card = "MAC Address: 02:1A:2B:3C:4D:5E (Unknown)\n";
        let done = "\nNmap done: 1 IP address (1 host up) scanned in 201.33 seconds";
        for (silent, udp, out, words, ports) in [
            (false, false, down.to_string(), "What is there keeps quiet, so its ports weren't looked at", 1),
            (true, false, format!("{filtered}{done}"), "No open port found", 0),
            // as administrator, only nmap itself knows it
            (true, true, format!("{filtered}{card}{done}"), "No open port found", 1),
            (
                true,
                true,
                format!("{filtered}{card}{done}").replace("filtered", "open|filtered"),
                "No open port is certain. 1000 ports gave no answer",
                1,
            ),
        ] {
            let (home, _) = home(move |_| (0, out.clone()));
            let known = Known::default();
            known.with(ip("192.168.1.9"), |host| host.put(Port { number: 21, state: "open".into(), ..Port::default() }));
            let scan = Scan { silent, udp, ..scan_of("192.168.1.9") };
            let mut reader = Reader::of(&scan, &known);
            let code = 0;
            home.pc.run(["nmap"]).1.lines().for_each(|line| reader.line(line));
            let end = scanned(&home.pc, code, &mut reader, &scan, &Stopper::default());
            assert!(end.words.as_deref().unwrap_or_default().starts_with(words), "{silent} {udp}: {end:?}");
            let host = &known.all()[0];
            assert_eq!((host.up, host.ports.len()), (true, ports), "{silent} {udp}");
        }
    }

    /// nmap before 7.92 says it in another way.
    #[test]
    fn ports_that_are_all_alike() {
        let some = |all: &[(u32, &str)]| Some(all.iter().map(|(n, state)| (*n, state.to_string())).collect::<Vec<_>>());
        for (line, right) in [
            ("All 1000 scanned ports on 192.168.1.5 are closed", some(&[(1000, "closed")])),
            ("All 1000 scanned ports on nas.lan (192.168.1.5) are closed (998) or filtered (2)", some(&[(998, "closed"), (2, "filtered")])),
            ("The 1 scanned port on 192.168.1.5 is open|filtered", some(&[(1, "open|filtered")])),
            ("Not shown: 997 closed tcp ports (conn-refused), 3 filtered tcp ports (no-response)", some(&[(997, "closed"), (3, "filtered")])),
            ("All 1000 scanned ports on 192.168.1.5 are in ignored states.", None),
            ("Host is up (0.0010s latency).", None),
        ] {
            assert_eq!(unlisted(line), right, "{line}");
        }
        let known = Known::default();
        let mut reader = Reader::of(&Scan { silent: true, ..scan_of("192.168.1.5") }, &known);
        let _ = ["Nmap scan report for 192.168.1.5", "Host is up.", "All 1000 scanned ports on 192.168.1.5 are closed"].map(|line| reader.line(line));
        assert!(known.all()[0].up && reader.seen.len() == 1);
    }

    #[test]
    fn many_open_ports() {
        let mut host = Host::new(ip("192.168.1.5"));
        for number in (1..=2000).rev().chain(500..=600) {
            host.put(Port { number, udp: number % 2 == 0, state: format!("open {number}"), ..Port::default() });
        }
        assert_eq!(host.ports.len(), 2000);
        assert!(host.ports.is_sorted_by_key(|p| (p.udp, p.number)));
    }

    #[test]
    fn makers_with_a_part_of_a_block() {
        let (home, _) = home(|_| (0, String::new()));
        home.pc.put("/usr/share/nmap/nmap-mac-prefixes", "00005E00530 Part\n00005E Whole\n0000 Short\n");
        assert_eq!(makers(&home.pc, &["00:00:5E:00:53:01".into(), "00:00:5E:11:53:01".into(), "00:00:11:11:53:01".into()]), ["Part", "Whole", ""]);
    }

    #[test]
    fn ports_of_a_device() {
        let (home, did) = home(|_| (0, PORTS.into()));
        let known = Known::default();
        known.with(ip("192.168.1.5"), |host| host.put(Port { number: 53, udp: true, state: "open".into(), ..Port::default() }));
        known.with(ip("192.168.1.5"), |host| host.put(Port { number: 21, state: "open".into(), ..Port::default() }));
        let fix = ports(Scan { versions: true, ..scan_of("192.168.1.5") }, &known).unwrap();
        assert_eq!(fix.title, "Scan the ports of 192.168.1.5");
        assert_eq!(does(&home, &fix).1, "2 open ports found");
        assert_eq!(*did.lock().unwrap(), ["nmap -T4 --stats-every 5s -sT -sV 192.168.1.5"]);
        let host = &known.all()[0];
        assert_eq!((host.title().as_str(), host.system.as_str()), ("nas.lan, 192.168.1.5", "Linux"));
        let shown: Vec<_> = host.ports.iter().map(|p| format!("{} {} {} {}", p.name(), p.state, p.service, p.version)).collect();
        // what was known of UDP stays, and TCP is as it is now
        assert_eq!(
            shown,
            [
                "22/tcp open ssh OpenSSH 9.6 (protocol 2.0)",
                "80/tcp open http example/1.0",
                "445/tcp filtered microsoft-ds ",
                "8443/tcp closed https-alt ",
                "53/udp open  "
            ]
        );
        assert_eq!(host.tcp, Some(Looked { ports: Ports::Usual, rest: vec![(995, "closed".into()), (1, "filtered".into())] }));
        let pages: Vec<_> = host.ports.iter().map(|p| p.page(host)).collect();
        assert_eq!(pages, [None, Some("http://192.168.1.5:80/".into()), None, None, None]);
        assert!(ports(scan_of("10.0.0.0/16"), &known).is_err());
        assert!(!ports(scan_of("example.org"), &known).unwrap().free);
    }

    #[test]
    fn what_only_the_administrator_may_scan() {
        let known = Known::default();
        let fix = ports(Scan { udp: true, system: true, ports: Ports::Few, ..scan_of("192.168.1.5") }, &known).unwrap();
        assert!(fix.root && fix.free && fix.job.is_none());
        assert_eq!(fix.id, "scan 192.168.1.5 few udp system");
        let heard = fix.heard.unwrap();
        let said = "Nmap scan report for 192.168.1.5\nHost is up.\nNot shown: 98 closed udp ports (port-unreach)\nPORT    STATE         SERVICE\n\
            53/udp  open          domain\n137/udp open|filtered netbios-ns\nMAC Address: 00:00:5E:00:53:05 (Example Networks (Inc))\n\
            Aggressive OS guesses: Linux 5.0 - 5.14 (96%), Linux 4.15 (95%)\n";
        said.lines().for_each(|line| heard(line));
        let host = &known.all()[0];
        assert_eq!((host.maker.as_str(), host.system.as_str(), host.ports.len()), ("Example Networks (Inc", "Linux 5.0 - 5.14 (96%)", 2));
        assert_eq!((host.ports[1].how().as_str(), host.udp.as_ref().unwrap().rest[0].0), ("Open, or a firewall keeps quiet", 98));
    }

    #[test]
    fn nothing_there() {
        let none = "Note: Host seems down. If it is really up, but blocking our ping probes, try -Pn\nNmap done: 1 IP address (0 hosts up) scanned in 3.04 seconds";
        let (home, _) = self::home(move |cmd| match cmd.last() {
            Some(name @ (&"nosuch" | &"fe80::5%eth9")) => {
                (0, format!("Failed to resolve \"{name}\".\nNmap done: 0 IP addresses (0 hosts up) scanned in 0.02 seconds"))
            }
            Some(&"192.168.1.8") => (1, "nmap: something".into()),
            _ => (0, none.into()),
        });
        let known = Known::default();
        let end = |text: &str| does(&home, &ports(scan_of(text), &known).unwrap());
        assert!(end("192.168.1.7").1.contains("The device is off, or it keeps quiet"));
        assert_eq!((end("nosuch").0, end("nosuch").1.as_str()), (1, "Nobody knows an IPv4 address for nosuch"));
        assert_eq!((end("192.168.1.8").0, end("192.168.1.8").1.as_str()), (1, ""));
        assert_eq!(end("fe80::5%eth9").1, "This PC has no network card with the name eth9 now");
        assert!(known.all().is_empty());
    }

    #[test]
    fn names_that_nobody_can_look_up() {
        // one version of nmap waits for them for ever, another one breaks down
        let waits = "Stats: 0:00:05 elapsed; 0 hosts completed (0 up), 15 undergoing ARP Ping Scan\nParallel DNS resolution of 2 hosts. Timing: About 0.00% done\n";
        for (code, first) in [(-15, waits.repeat(5)), (-6, "nmap: massdns.cc:772: Assertion failed.\n".into())] {
            let (home, did) = self::home(move |cmd| if cmd.contains(&"-n") { (0, FOUND.into()) } else { (code, first.clone()) });
            let known = Known::default();
            let end = does(&home, &find(target("192.168.1.0/24"), &known).unwrap());
            assert_eq!((end.0, end.1.as_str()), (0, "4 devices found"), "{code}");
            assert_eq!(did.lock().unwrap()[1], "nmap -T4 --stats-every 5s -sn -n 192.168.1.0/24");
        }
        // whoever presses Stop in that moment gets no second scan
        let held: Arc<Mutex<Option<Stopper>>> = Arc::default();
        let (user, first) = (held.clone(), waits.repeat(5));
        let (home, did) = self::home(move |_| {
            user.lock().unwrap().as_ref().unwrap().stop();
            (-15, first.clone())
        });
        let fix = find(target("192.168.1.0/24"), &Known::default()).unwrap();
        *held.lock().unwrap() = fix.stop.clone();
        assert_eq!((does(&home, &fix).0, did.lock().unwrap().len()), (ended::STOPPED, 1));
        // when it gets on with it, it may take its time
        let slow = format!("{}Nmap scan report for 192.168.1.1\n{}{FOUND}", waits.repeat(4), waits.repeat(4));
        let (home, did) = self::home(move |_| (0, slow.clone()));
        assert_eq!(does(&home, &find(target("192.168.1.0/24"), &Known::default()).unwrap()).0, 0);
        assert_eq!(did.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_single_port() {
        let (home, did) = home(|cmd| match cmd[cmd.len() - 1] {
            "80" => (0, OPEN.into()),
            "81" => (1, "Ncat: Version 7.92 ( https://nmap.org/ncat )\nNcat: Connection refused.".into()),
            "82" => (1, "Ncat: TIMEOUT.".into()),
            "83" => (1, "Ncat: No route to host.".into()),
            "84" => (2, "Ncat: Could not resolve hostname \"nas.lan\": Name or service not known. QUITTING.".into()),
            "85" => (1, "Ncat: something else".into()),
            // one address of the name after the other
            "86" => {
                (1, "Ncat: Connection to 192.168.1.5 failed: Connection refused.\nNcat: Trying next address...\nNcat: Network is unreachable.".into())
            }
            "87" => (1, "Ncat: Connection to 192.168.1.5 failed: TIMEOUT.\nNcat: Trying next address...\nNcat: No route to host.".into()),
            _ => (0, "Ncat: Connected to 192.168.1.5:53.\nNcat: UDP packet sent successfully".into()),
        });
        let known = Known::default();
        let end = |port: &str, how| {
            let end = does(&home, &check("nas.lan", port, how, &known).unwrap());
            format!("{} {}", end.0, end.1)
        };
        assert_eq!(end("80", How::Tcp), "0 Port 80 of nas.lan is open: something there answers");
        assert_eq!(did.lock().unwrap()[0], "ncat -v -z -w 5 nas.lan 80");
        let all = known.all();
        assert_eq!((all[0].title().as_str(), all[0].ports[0].name().as_str()), ("nas.lan, 192.168.1.5", "80/tcp"));
        assert!(end("81", How::Tcp).starts_with("0 Port 81 of nas.lan is closed"));
        assert!(end("82", How::Tcp).contains("doesn't answer"));
        assert!(end("83", How::Tcp).contains("can't be reached"));
        assert_eq!(end("84", How::Tcp), "1 Nobody knows the name nas.lan");
        assert_eq!(end("85", How::Tcp), "1 ");
        assert!(end("86", How::Tcp).contains("is closed") && end("87", How::Tcp).contains("doesn't answer"));
        assert!(end("53", How::Udp).starts_with("0 UDP port 53 of nas.lan didn't refuse"));
        assert_eq!(did.lock().unwrap().last().unwrap(), "ncat -v -z -w 5 -u nas.lan 53");
        assert_eq!(known.all()[0].ports.len(), 1);
        for (host, port) in [("192.168.1.0/24", "80"), ("-e", "80"), ("", "80"), ("nas", "0"), ("nas", "x"), ("nas", "")] {
            assert!(check(host, port, How::Tcp, &known).is_err() && talk(host, port, How::Tcp, "", false).is_err(), "{host} {port}");
        }
    }

    #[test]
    fn a_talk() {
        let (home, did) = home(|cmd| match cmd[cmd.len() - 1] {
            "80" => (0, "Ncat: Connected to 192.168.1.5:80.\nHTTP/1.0 200 OK\n\nNcat: 18 bytes sent, 62 bytes received in 0.00 seconds.".into()),
            "443" => (1, "Ncat: SSL connection to 192.168.1.5:443. Example\nNcat: Idle timeout expired (10000 ms).".into()),
            "81" => (1, "Ncat: Connection refused.".into()),
            _ => (1, "Ncat: Input/output error.".into()),
        });
        let end = |port: &str, how, text: &str, crlf| does(&home, &talk("192.168.1.5", port, how, text, crlf).unwrap());
        let (code, words, out) = end("80", How::Tcp, "GET / HTTP/1.0\n\n", true);
        assert_eq!((code, words.as_str()), (0, "The connection is closed again"));
        // what is sent stands where it would in a terminal
        assert!(out.starts_with("Ncat: Connected to 192.168.1.5:80.\nGET / HTTP/1.0\n\nHTTP/1.0 200 OK"), "{out}");
        assert_eq!((end("443", How::Tls, "x", false).0, end("443", How::Tls, "x", false).1.as_str()), (0, "Nothing more came for 10 seconds"));
        assert!(end("81", How::Udp, "", false).1.contains("is closed"));
        assert_eq!((end("82", How::Tcp, "", false).0, end("82", How::Tcp, "", false).1.as_str()), (1, ""));
        let did = did.lock().unwrap();
        assert_eq!(did[0], "ncat -v -w 10s -i 10s -C 192.168.1.5 80");
        assert_eq!(did[1], "ncat -v -w 10s -i 10s --ssl 192.168.1.5 443");
        assert_eq!(did[3], "ncat -v -w 10s -i 10s -u 192.168.1.5 81");
    }

    #[test]
    fn nobody_hangs_up_before_the_answer() {
        let mut home = Home::new();
        let folder = home.pc.home.join("programs");
        // like the real one, it hangs up when its input ends
        let ncat =
            "#!/bin/sh\necho Ncat: Connected to 192.168.1.5:53.\nif said=$(timeout 0.5 cat); then echo hung up; else echo \"hello $said\"; fi\n";
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("ncat"), ncat).unwrap();
        std::fs::set_permissions(folder.join("ncat"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        home.pc = home.pc.clone().with_env("PATH", format!("{}:/usr/bin:/bin", folder.display()));
        for how in [How::Tcp, How::Tls, How::Udp] {
            let out = does(&home, &talk("192.168.1.5", "53", how, "you", false).unwrap()).2;
            assert_eq!(out, "Ncat: Connected to 192.168.1.5:53.\nyou\nhello you", "{how:?}");
        }
        // nor is anybody sent away who connects to this PC
        assert!(does(&home, &listen("5000", false, "").unwrap()).2.ends_with("hello "));
    }

    #[test]
    fn single_ports_of_somebody_else() {
        let known = Known::default();
        for (host, asks) in [("192.168.1.5", false), ("nas.lan", false), ("8.8.8.8", true), ("example.org", true), ("0x08080808.lan", false)] {
            for fix in [check(host, "443", How::Tcp, &known).unwrap(), talk(host, "443", How::Tls, "", false).unwrap()] {
                assert_eq!((!fix.free, fix.grave, fix.note.starts_with("This isn't in your own network.")), (asks, asks, asks), "{host}");
            }
        }
    }

    /// With "Also what seems to be off", nmap says of every address that it is up.
    #[test]
    fn what_only_seems_to_be_there() {
        const SAID: &str = "Nmap scan report for 192.168.1.6\nHost is up (0.0000010s latency).\nAll 100 scanned ports on 192.168.1.6 are in ignored states.\n\
            Not shown: 100 filtered tcp ports (no-response)\n\nNmap scan report for quiet.lan (192.168.1.7)\nHost is up (0.00010s latency).\n\
            Not shown: 98 filtered tcp ports (no-response)\nPORT    STATE    SERVICE\n25/tcp  filtered smtp\n443/tcp open     https\n\n\
            Nmap scan report for 192.168.1.8\nHost is up.\nNot shown: 100 closed tcp ports (conn-refused)\n\nNmap done: 3 IP addresses (3 hosts up) scanned in 2 seconds\n";
        let (home, _) = home(|_| (0, SAID.into()));
        let known = Known::default();
        known.with(ip("192.168.1.6"), |host| host.name = "old.lan".into());
        let scan = Scan { silent: true, ports: Ports::Few, ..scan_of("192.168.1.6-8") };
        assert_eq!(does(&home, &ports(scan, &known).unwrap()).1, "1 open port found");
        let shown: Vec<_> = known.all().iter().map(|h| format!("{} {} {}", h.title(), h.up, h.ports.len())).collect();
        assert_eq!(shown, ["old.lan, 192.168.1.6 false 0", "quiet.lan, 192.168.1.7 true 2", "192.168.1.8 true 0"]);
        // and that is no output that nobody understands
        assert!(odd::all(&home.pc).is_empty());
        let (home, _) =
            self::home(|_| (0, SAID.split("\n\n").next().unwrap().to_string() + "\nNmap done: 1 IP address (1 host up) scanned in 2 seconds"));
        let scan = Scan { silent: true, ports: Ports::Few, ..scan_of("192.168.1.6") };
        assert_eq!(does(&home, &ports(scan, &Known::default()).unwrap()).1, "Nothing answered there");
    }

    #[test]
    fn another_device_with_the_same_address() {
        let (home, _) = home(|cmd| (0, if cmd.contains(&"-sn") { FOUND } else { PORTS }.into()));
        let known = Known::default();
        let old = |known: &Known, mac: &str| {
            known.forget();
            for address in ["192.168.1.9", "192.168.1.5"] {
                known.with(ip(address), |host| {
                    (host.name, host.mac, host.system) = ("old.lan".into(), mac.into(), "Linux".into());
                    host.udp = Some(Looked { ports: Ports::Few, rest: vec![] });
                    host.put(Port { number: 53, udp: true, state: "open".into(), ..Port::default() });
                });
            }
        };
        let shown = |known: &Known, address: &str| {
            let host = known.all().into_iter().find(|h| h.address == ip(address)).unwrap();
            format!("{} {} {} {} {}", host.name, host.mac, host.system, host.ports.len(), host.udp.is_some())
        };
        old(&known, "00:00:5E:00:53:99");
        does(&home, &find(target("192.168.1.0/24"), &known).unwrap());
        assert_eq!(shown(&known, "192.168.1.9"), " 02:1A:2B:3C:4D:5E  0 false");
        assert_eq!(shown(&known, "192.168.1.5"), "nas.lan 00:00:5E:00:53:05  0 false");
        // what was just found stays
        old(&known, "00:00:5E:00:53:99");
        does(&home, &ports(Scan { versions: true, ..scan_of("192.168.1.5") }, &known).unwrap());
        assert_eq!(shown(&known, "192.168.1.5"), "nas.lan 00:00:5E:00:53:05 Linux 4 false");
        // the same one keeps everything
        old(&known, "02:1A:2B:3C:4D:5E");
        does(&home, &find(target("192.168.1.0/24"), &known).unwrap());
        assert_eq!(shown(&known, "192.168.1.9"), "old.lan 02:1A:2B:3C:4D:5E Linux 1 true");
    }

    #[test]
    fn a_device_that_is_gone() {
        let (home, _) = home(|cmd| match cmd {
            ["ncat", ..] => (1, "Ncat: Connection refused.".into()),
            _ => (0, "Nmap done: 1 IP address (0 hosts up) scanned in 3.04 seconds".into()),
        });
        let known = Known::default();
        known.with(ip("192.168.1.40"), |host| host.put(Port { number: 80, state: "open".into(), ..Port::default() }));
        does(&home, &check("192.168.1.40", "80", How::Tcp, &known).unwrap());
        assert_eq!((known.all()[0].up, known.all()[0].ports[0].state.as_str()), (true, "closed"));
        does(&home, &ports(scan_of("192.168.1.40"), &known).unwrap());
        assert!(!known.all()[0].up);
        // the same when it is looked for by its name
        known.with(ip("192.168.1.40"), |host| host.up = true);
        does(&home, &ports(scan_of("nas.lan"), &known).unwrap());
        assert!(!known.all()[0].up);
    }

    /// What is at the other end can say what it likes.
    #[test]
    fn a_device_that_speaks_like_ncat() {
        let (home, _) = home(|cmd| match cmd[cmd.len() - 1] {
            "23" => (1, "Ncat: Connected to 192.168.1.5:23.\nlogin: Ncat: Idle timeout expired (10000 ms).".into()),
            _ => (0, "Ncat: Connected to 192.168.1.5:80.\nNcat: Connected to 192.168.1.6:80.\nNcat: Connection refused.\nbye".into()),
        });
        let end = |port: &str| does(&home, &talk("192.168.1.5", port, How::Tcp, "once", false).unwrap());
        assert_eq!((end("23").0, end("23").1.as_str()), (0, "Nothing more came for 10 seconds"));
        let (code, words, out) = end("80");
        assert_eq!((code, words.as_str(), out.matches("once").count()), (0, "The connection is closed again", 1));
    }

    #[test]
    fn a_device_behind_one_network_card() {
        let (home, _) =
            home(|_| (0, "Nmap scan report for fe80::5%enp3s0\nHost is up.\nNmap done: 1 IP address (1 host up) scanned in 1 second".into()));
        let known = Known::default();
        does(&home, &find(target("fe80::5%enp3s0"), &known).unwrap());
        assert_eq!((known.all()[0].title().as_str(), known.all()[0].place().as_str()), ("fe80::5", "fe80::5%enp3s0"));
        does(&home, &ports(scan_of("fe80::5%enp3s0"), &known).unwrap());
        assert_eq!(known.all()[0].place(), "fe80::5%enp3s0");
    }

    #[test]
    fn what_the_administrator_found_is_said() {
        let known = Known::default();
        let end = |said: &str, code: i32| {
            let fix = ports(Scan { udp: true, ..scan_of("192.168.1.5") }, &known).unwrap();
            said.lines().for_each(|line| (fix.heard.as_ref().unwrap())(line));
            let (home, _) = home(|_| (0, String::new()));
            let end = (fix.tells.as_ref().unwrap())(&home.pc, code);
            (end.code, end.words.unwrap_or_default())
        };
        let found = "Nmap scan report for 192.168.1.5\nHost is up.\nPORT   STATE SERVICE\n53/udp open  domain\nNmap done: 1 IP address (1 host up) scanned in 1 second";
        assert_eq!(end(found, 0), (0, "1 open port found".into()));
        assert!(end("Nmap done: 1 IP address (0 hosts up) scanned in 3.04 seconds", 0).1.starts_with("Nothing answered there."));
        assert_eq!(end("Failed to resolve \"nas\".\nNmap done: 0 IP addresses (0 hosts up) scanned in 0.02 seconds", 0).0, ended::FAILED);
        assert_eq!(end("", ended::FAILED), (ended::FAILED, String::new()));
        assert_eq!(end("", ended::STOPPED), (ended::STOPPED, String::new()));
    }

    #[test]
    fn waiting_for_others() {
        let (home, did) = home(|_| (2, "Ncat: bind to 0.0.0.0:5000: Address already in use. QUITTING.".into()));
        let fix = listen("5000", false, "").unwrap();
        assert!(!fix.free && fix.grave && fix.note.starts_with("Everybody who reaches this PC"));
        assert_eq!(does(&home, &fix).1, "Another program on this PC uses port 5000 already");
        let fix = listen(" 5000 ", true, "192.168.1.0/24").unwrap();
        assert!(!fix.free && !fix.grave && fix.note.starts_with("Only 192.168.1.0/24 may connect") && fix.note.contains("the first one"));
        does(&home, &fix);
        assert_eq!(*did.lock().unwrap(), ["ncat -v -l -k 5000", "ncat -v -l -u --allow 192.168.1.0/24 5000"]);
        for (port, from) in [("80", ""), ("0", ""), ("", ""), ("5000", "nas"), ("5000", "-e")] {
            assert!(listen(port, false, from).is_err(), "{port} {from}");
        }
    }
}
