// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The network, through NetworkManager's own tool: devices, saved connections, Wi-Fi, VPN, encrypted DNS and the address that Wi-Fi shows.

use std::collections::BTreeMap;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use crew_base::secret::Secret;

use crate::odd;
use crate::pc::{Each, Emit, Pc, Stopper};
use crate::step::{Job, ended, job};
use crate::system::has_systemd;
use crate::{text, tr};

pub const ETHERNET: &str = "802-3-ethernet";
pub const WIFI: &str = "802-11-wireless";

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Device {
    pub name: String,
    /// "ethernet", "wifi", ...
    pub kind: String,
    pub state: String,
    /// The connection that it uses.
    pub uses: String,
    pub uuid: String,
    /// Address, gateway, DNS: a name and its values.
    pub facts: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Connection {
    pub uuid: String,
    pub name: String,
    pub kind: String,
    pub on: bool,
    /// Its settings, as nmcli names them.
    pub settings: BTreeMap<String, String>,
}

impl Connection {
    /// One of the settings that are read, or "".
    pub fn get(&self, key: &str) -> &str {
        self.settings.get(key).map_or("", String::as_str)
    }
    pub fn vpn(&self) -> bool {
        matches!(self.kind.as_str(), "vpn" | "wireguard")
    }
    pub fn wifi(&self) -> bool {
        self.kind == WIFI
    }
    /// Is this device used by it?
    pub fn is_of(&self, device: &Device) -> bool {
        if device.uuid.is_empty() { self.on && self.name == device.uses } else { self.uuid == device.uuid }
    }
    /// The network that it connects to.
    pub fn network(&self) -> &str {
        self.get("802-11-wireless.ssid")
    }
    pub fn dns(&self) -> Dns {
        let servers = [self.get("ipv4.dns"), self.get("ipv6.dns")].join(",");
        let ask = match self.get("connection.dns-over-tls").chars().next() {
            Some('2') => Tls::Always,
            Some('1') => Tls::IfPossible,
            _ => Tls::No,
        };
        Dns { servers: servers.split([',', ' ']).filter(|s| !s.is_empty()).map(String::from).collect(), ask }
    }
    /// What its Wi-Fi card calls itself there: one of the values of `address`.
    pub fn address(&self) -> &str {
        match self.get("802-11-wireless.cloned-mac-address") {
            "stable-ssid" => "stable",
            other => other,
        }
    }
}

/// A Wi-Fi network in reach.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Spot {
    pub name: String,
    pub signal: u32,
    /// "WPA2", "WPA2 WPA3". Empty: anybody can read along.
    pub guard: String,
    pub on: bool,
    /// The saved connection for it.
    pub saved: Option<String>,
}

impl Spot {
    /// Companies and universities: takes more than a password.
    pub fn of_a_company(&self) -> bool {
        self.guard.contains("802.1X")
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Net {
    pub devices: Vec<Device>,
    pub connections: Vec<Connection>,
    pub spots: Vec<Spot>,
    /// Is Wi-Fi on? None: this PC has none.
    pub radio: Option<bool>,
    /// Can names be looked up encrypted here?
    pub resolved: bool,
    /// Ubuntu's NetworkManager writes its connections down for netplan.
    pub netplan: bool,
}

/// A line of `nmcli -t`: a ":" that belongs to the text has a "\" in front.
fn cells(line: &str) -> Vec<String> {
    let (mut all, mut now, mut chars) = (vec![], String::new(), line.chars());
    while let Some(c) = chars.next() {
        match c {
            '\\' => now.extend(chars.next()),
            ':' => all.push(std::mem::take(&mut now)),
            c => now.push(c),
        }
    }
    all.push(now);
    all
}

/// Blocks of "name:value", with an empty line between two of them. The value is as it is, also with a ":" in it.
fn blocks(out: &str) -> Vec<Vec<(String, String)>> {
    let block = |lines: &str| lines.lines().filter_map(|line| line.split_once(':')).map(|(a, b)| (a.to_string(), b.trim().to_string())).collect();
    out.split("\n\n").map(block).filter(|block: &Vec<_>| !block.is_empty()).collect()
}

fn nmcli(pc: &Pc, words: &[&str]) -> Option<String> {
    let cmd: Vec<&str> = ["nmcli", "-t", "-e", "yes"].iter().chain(words).copied().collect();
    // each line has all of the fields that were asked for, and in blocks each has its name
    let fits = |out: &str| out.is_empty() || out.lines().any(|line| line.contains(':')) || !words.iter().any(|word| word.contains(','));
    odd::ask(pc, &["NETWORK"], 30.0, &cmd, |out| fits(out).then(|| out.to_string()))
}

/// None: NetworkManager isn't what connects this PC.
pub fn read(pc: &Pc) -> Option<Net> {
    if !pc.have("nmcli") {
        return None;
    }
    let netplan = pc.path("/etc/netplan").is_dir();
    let mut net = Net { devices: devices(pc)?, connections: connections(pc)?, radio: None, spots: vec![], resolved: resolved(pc), netplan };
    if net.devices.iter().any(|d| d.kind == "wifi") {
        let on = nmcli(pc, &["-f", "WIFI", "radio"]).is_some_and(|out| out.trim() == "enabled");
        net.radio = Some(on);
        if on {
            net.spots = spots(pc, &net.connections);
        }
    }
    Some(net)
}

pub(crate) fn devices(pc: &Pc) -> Option<Vec<Device>> {
    let out = nmcli(pc, &["-f", "DEVICE,TYPE,STATE,CONNECTION,CON-UUID", "device"])?;
    let shown =
        nmcli(pc, &["-f", "GENERAL.DEVICE,IP4.ADDRESS,IP4.GATEWAY,IP4.DNS,IP6.ADDRESS,IP6.GATEWAY,IP6.DNS", "device", "show"]).unwrap_or_default();
    let shown = blocks(&shown);
    let facts = |name: &str| -> Vec<(String, String)> {
        let mut facts: Vec<(String, String)> = vec![];
        let block = shown.iter().find(|block| block.first().is_some_and(|(_, value)| value == name));
        for (key, value) in block.into_iter().flatten().skip(1).filter(|(_, value)| !value.is_empty() && value != "--") {
            let title = match key.split('.').nth(1).unwrap_or_default().split('[').next().unwrap_or_default() {
                "ADDRESS" => tr!("Address"),
                "GATEWAY" => tr!("Way out"),
                _ => "DNS".to_string(),
            };
            match facts.iter_mut().find(|(one, _)| *one == title) {
                Some((_, all)) => *all = format!("{all}, {value}"),
                None => facts.push((title, value.clone())),
            }
        }
        facts
    };
    let one = |line: &str| {
        let mut cells = cells(line).into_iter();
        let [name, kind, state, uses] = [cells.next()?, cells.next()?, cells.next()?, cells.next()?];
        let uuid = cells.next().unwrap_or_default();
        (!matches!(kind.as_str(), "loopback" | "wifi-p2p")).then(|| Device { facts: facts(&name), name, kind, state, uses, uuid })
    };
    Some(out.lines().filter_map(one).collect())
}

/// None: there is no answer. Without settings: nobody knows those of this one.
pub(crate) fn connections(pc: &Pc) -> Option<Vec<Connection>> {
    let out = nmcli(pc, &["-f", "UUID,TYPE,ACTIVE,NAME", "connection", "show"])?;
    let one = |line: &str| {
        let [uuid, kind, on, name] = <[String; 4]>::try_from(cells(line)).ok()?;
        (kind != "loopback").then(|| Connection { uuid, name, kind, on: on == "yes", settings: BTreeMap::new() })
    };
    let mut all: Vec<Connection> = out.lines().filter_map(one).collect();
    const FIELDS: &str = "connection.uuid,connection.dns-over-tls,connection.interface-name,connection.master,connection.slave-type,connection.autoconnect,connection.autoconnect-slaves,ipv4.method,ipv4.addresses,ipv4.gateway,ipv4.dns,ipv4.ignore-auto-dns,ipv6.method,ipv6.dns,ipv6.ignore-auto-dns,802-11-wireless.ssid,802-11-wireless.cloned-mac-address,vlan.parent,vlan.id,bond.options,gsm.apn,gsm.auto-config,gsm.username,gsm.password-flags,gsm.home-only";
    if !all.is_empty() {
        let ask = |fields: &str| {
            let words = ["-f", fields, "connection", "show"].into_iter().chain(all.iter().flat_map(|c| ["uuid", &c.uuid]));
            nmcli(pc, &words.collect::<Vec<_>>())
        };
        // before 1.34 it doesn't know this field, and then it says nothing at all
        let said = ask(FIELDS).or_else(|| ask(&FIELDS.replace("connection.dns-over-tls,", "")));
        for block in blocks(&said.unwrap_or_default()) {
            let settings: BTreeMap<String, String> =
                block.into_iter().map(|(key, value)| (key, if value == "--" { String::new() } else { value })).collect();
            if let Some(c) = all.iter_mut().find(|c| Some(&c.uuid) == settings.get("connection.uuid")) {
                c.settings = settings;
            }
        }
    }
    Some(all)
}

/// The saved connections.
pub fn saved(pc: &Pc) -> Vec<Connection> {
    if pc.have("nmcli") { connections(pc).unwrap_or_default() } else { vec![] }
}

/// Are mobile networks on? None: nobody knows.
pub fn mobile_radio(pc: &Pc) -> Option<bool> {
    let said = if pc.have("nmcli") { nmcli(pc, &["-f", "WWAN", "radio"])? } else { return None };
    match said.trim() {
        "enabled" => Some(true),
        "disabled" => Some(false),
        _ => None,
    }
}

/// Why something isn't changed whose settings are unknown.
pub(crate) fn unread() -> String {
    tr!("The settings of this connection couldn't be read, so nothing was changed. Rescan, then try again.")
}

/// Which ones there are. None: nobody knows, so nothing may be taken for new later.
pub(crate) fn known(pc: &Pc) -> Option<Vec<String>> {
    Some(connections(pc)?.into_iter().map(|c| c.uuid).collect())
}

/// Each network once, with its strongest signal, the strongest first.
fn spots(pc: &Pc, saved: &[Connection]) -> Vec<Spot> {
    let out = nmcli(pc, &["-f", "ACTIVE,SIGNAL,SECURITY,SSID", "device", "wifi", "list"]).unwrap_or_default();
    let mut all: Vec<Spot> = vec![];
    for line in out.lines() {
        let Ok([on, signal, guard, name]) = <[String; 4]>::try_from(cells(line)) else { continue };
        let (on, signal) = (on == "yes", signal.parse().unwrap_or(0));
        if name.is_empty() {
            continue; // a hidden one
        }
        match all.iter_mut().find(|s| s.name == name) {
            Some(spot) => (spot.on, spot.signal) = (spot.on || on, spot.signal.max(signal)),
            None => {
                // there can be several for one network
                let of_it = || saved.iter().filter(|c| c.wifi() && c.network() == name);
                let saved = of_it().find(|c| c.on).or_else(|| of_it().next()).map(|c| c.uuid.clone());
                all.push(Spot { signal, guard: if guard == "--" { String::new() } else { guard }, on, saved, name });
            }
        }
    }
    all.sort_by_key(|s| (!s.on, std::cmp::Reverse(s.signal)));
    all
}

/// Does systemd-resolved look names up for all programs? Without it, nothing here could encrypt that.
fn resolved(pc: &Pc) -> bool {
    let asks = std::fs::read_link(pc.path("/etc/resolv.conf")).is_ok_and(|to| to.to_string_lossy().contains("systemd/resolve"));
    let asks = asks || pc.read("/etc/resolv.conf").unwrap_or_default().lines().any(|line| line.trim() == "nameserver 127.0.0.53");
    asks && has_systemd(pc) && pc.run_for(10.0, ["systemctl", "is-active", "systemd-resolved.service"]).0 == 0
}

// ---------- connecting ------------------------------------------------------------

pub(crate) fn commands(pc: &Pc, emit: &mut dyn Emit, stopper: &Stopper, words: &[&str]) -> i32 {
    let cmd: Vec<&str> = std::iter::once("nmcli").chain(words.iter().copied()).collect();
    match pc.stream_with(&cmd, emit, None, stopper) {
        0 => ended::DONE,
        _ if stopper.stopped() => ended::STOPPED,
        _ => ended::FAILED,
    }
}

pub fn simple(words: &[&str], stopper: Stopper) -> Job {
    let words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
    job(move |pc, emit| commands(pc, emit, &stopper, &words.iter().map(String::as_str).collect::<Vec<_>>()))
}

/// Connects to a Wi-Fi network for the first time. The password goes in over a pipe, because everybody can see the words of a command.
pub fn join(name: String, password: Secret, hidden: bool, stopper: Stopper) -> Job {
    job(move |pc, emit| {
        let before = known(pc);
        let mut cmd = vec!["nmcli"];
        cmd.extend(if password.is_empty() { &[][..] } else { &["--ask"] });
        cmd.extend(["--wait", "60", "device", "wifi", "connect", &name]);
        cmd.extend(if hidden { &["hidden", "yes"][..] } else { &[] });
        let code = {
            let mut each = Each(|line: &str| {
                // the tool may say the password again that it was given
                if !line.starts_with("Password") && (password.is_empty() || !line.contains(password.bare())) {
                    emit.line(line);
                }
            });
            pc.stream_with(&cmd, &mut each, (!password.is_empty()).then(|| format!("{}\n", password.bare())).as_deref(), &stopper)
        };
        if code == 0 {
            return ended::DONE;
        }
        // it saves the connection before it knows whether the password is right, and goes on with it when nobody waits any more
        if let Some((before, now)) = before.zip(connections(pc)) {
            for new in now.iter().filter(|c| c.network() == name && !before.contains(&c.uuid)) {
                let state = nmcli(pc, &["-f", "GENERAL.STATE", "connection", "show", "uuid", &new.uuid]).unwrap_or_default();
                if new.on && state.trim().ends_with(":activated") {
                    return ended::DONE;
                }
                pc.run_for(20.0, ["nmcli", "connection", "delete", "uuid", &new.uuid]);
            }
        }
        if stopper.stopped() {
            return ended::STOPPED;
        }
        emit.line(&tr!("It didn't connect. Most of the time the password is wrong or the signal is too weak."));
        ended::FAILED
    })
}

/// Adds a VPN from the file that a provider hands out, for WireGuard or OpenVPN. It isn't connected by itself.
pub fn import(file: PathBuf) -> Job {
    job(move |pc, emit| {
        let content = match std::fs::read(&file) {
            Ok(content) if content.len() < 1 << 20 => String::from_utf8_lossy(&content).into_owned(),
            Ok(_) => String::new(),
            Err(e) => {
                emit.line(&text::reason(&e));
                return ended::FAILED;
            }
        };
        let has = |start: &str| content.lines().any(|line| line.trim().starts_with(start));
        let kind = match () {
            () if has("[Interface]") => "wireguard",
            () if has("remote ") || has("client") => "openvpn",
            () => {
                emit.line(&tr!("This isn't a file for WireGuard or OpenVPN."));
                return ended::FAILED;
            }
        };
        let Some(before) = known(pc) else {
            emit.line(&tr!("NetworkManager doesn't answer right now, so nothing was added."));
            return ended::FAILED;
        };
        // the name of a WireGuard file becomes the name of its device, which has to be short and simple
        let copy = if kind == "wireguard" { short_copy(pc, &file, &content) } else { Ok(None) };
        let copy = match copy {
            Ok(copy) => copy,
            Err(e) => {
                emit.line(&text::reason(&e));
                return ended::FAILED;
            }
        };
        let from = copy.as_deref().unwrap_or(&file).to_string_lossy().into_owned();
        let code = commands(pc, emit, &Stopper::default(), &["connection", "import", "type", kind, "file", &from]);
        if let Some(copy) = copy {
            let _ = std::fs::remove_file(&copy);
            let _ = copy.parent().map(std::fs::remove_dir);
        }
        if code != 0 {
            if kind == "openvpn" {
                emit.line(&tr!("NetworkManager needs its part for OpenVPN. The package is called NetworkManager-openvpn, network-manager-openvpn or networkmanager-openvpn."));
            }
            return code;
        }
        let Some(now) = connections(pc) else {
            emit.line(&tr!("The VPN was added, but NetworkManager doesn't answer any more. It may connect by itself, so look at it in the list."));
            return ended::PARTLY;
        };
        let mut sure = true;
        for new in now.iter().filter(|c| !before.contains(&c.uuid)) {
            let mut calm = pc.run_for(20.0, ["nmcli", "connection", "modify", "uuid", &new.uuid, "connection.autoconnect", "no"]).0 == 0;
            if new.on {
                calm &= pc.run_for(30.0, ["nmcli", "connection", "down", "uuid", &new.uuid]).0 == 0;
            }
            sure &= calm;
            emit.line(&if calm {
                tr!("{name} is in the list now. It is only used when you connect it.", name = new.name)
            } else {
                tr!(
                    "{name} is in the list now, but it couldn't be set to wait for you. It may connect by itself, so look at it there.",
                    name = new.name
                )
            });
        }
        if sure { ended::DONE } else { ended::PARTLY }
    })
}

/// A copy that only the user can read, if the name of the file doesn't suit.
fn short_copy(pc: &Pc, file: &Path, content: &str) -> std::io::Result<Option<PathBuf>> {
    let name = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let short: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || "-_".contains(*c)).take(15).collect();
    if short == name && file.extension().is_some_and(|e| e == "conf") {
        return Ok(None);
    }
    let base = pc.env_path("XDG_RUNTIME_DIR").filter(|dir| dir.is_dir()).unwrap_or_else(std::env::temp_dir);
    let folder = base.join(format!("tux-crew-vpn-{}-{:x}", std::process::id(), (pc.now() * 1000.0) as u64));
    std::fs::DirBuilder::new().mode(0o700).create(&folder)?;
    let copy = folder.join(format!("{}.conf", if short.is_empty() { "vpn" } else { &short }));
    std::fs::write(&copy, content)?;
    Ok(Some(copy))
}

// ---------- encrypted DNS ---------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Tls {
    #[default]
    No,
    IfPossible,
    Always,
}

impl Tls {
    fn word(self) -> &'static str {
        match self {
            Tls::No => "default",
            Tls::IfPossible => "opportunistic",
            Tls::Always => "yes",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Dns {
    pub servers: Vec<String>,
    pub ask: Tls,
}

/// Who looks names up: a name, and the servers with the name in their certificate.
pub const PROVIDERS: [(&str, &[&str]); 3] = [
    ("Quad9", &["9.9.9.9#dns.quad9.net", "149.112.112.112#dns.quad9.net", "2620:fe::fe#dns.quad9.net", "2620:fe::9#dns.quad9.net"]),
    (
        "Cloudflare",
        &[
            "1.1.1.1#cloudflare-dns.com",
            "1.0.0.1#cloudflare-dns.com",
            "2606:4700:4700::1111#cloudflare-dns.com",
            "2606:4700:4700::1001#cloudflare-dns.com",
        ],
    ),
    ("Mullvad", &["194.242.2.2#dns.mullvad.net", "2a07:e340::2#dns.mullvad.net"]),
];

/// The provider that these servers belong to.
pub fn provider(dns: &Dns) -> Option<&'static str> {
    let same =
        |all: &[&str]| !dns.servers.is_empty() && dns.servers.iter().all(|s| all.iter().any(|one| one.split('#').next() == s.split('#').next()));
    PROVIDERS.iter().find(|(_, all)| same(all)).map(|(name, _)| *name)
}

/// "9.9.9.9#dns.quad9.net": an address, and maybe the name in its certificate.
pub fn is_server(text: &str) -> bool {
    let (address, name) = text.split_once('#').map_or((text, None), |(address, name)| (address, Some(name)));
    let fits = |name: &str| !name.is_empty() && name.len() < 254 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-.".contains(&b));
    address.parse::<std::net::IpAddr>().is_ok() && name.is_none_or(fits)
}

/// The words for `nmcli connection modify`. No servers: those of the network.
fn dns_words(c: &Connection, dns: &Dns) -> Vec<String> {
    let mut words = vec!["connection.dns-over-tls".to_string(), dns.ask.word().into()];
    for (part, six) in [("ipv4", false), ("ipv6", true)] {
        if matches!(c.get(&format!("{part}.method")), "disabled" | "ignore") {
            continue; // it takes none then
        }
        let mine: Vec<&str> =
            dns.servers.iter().map(String::as_str).filter(|s| s.split('#').next().is_some_and(|a| a.contains(':')) == six).collect();
        // without one of this kind, the network could still name one
        let alone = if dns.servers.is_empty() { "no" } else { "yes" };
        words.extend([format!("{part}.dns"), mine.join(" "), format!("{part}.ignore-auto-dns"), alone.into()]);
    }
    words
}

/// The same for what was set before. Own servers can be used next to those of the network.
fn words_before(c: &Connection) -> Vec<String> {
    let mut words = dns_words(c, &c.dns());
    for at in (0..words.len()).step_by(2) {
        let was = c.get(&words[at]).to_string();
        if words[at].ends_with(".ignore-auto-dns") && !was.is_empty() {
            words[at + 1] = was;
        } else if words[at] == "connection.dns-over-tls" && was.starts_with('0') {
            words[at + 1] = "no".into(); // which holds against a setting for the whole system, and "default" doesn't
        }
    }
    words
}

/// Asks over this connection: systemd takes the answer of any other one, too.
fn finds_names(pc: &Pc, uuid: &str) -> bool {
    let devices = pc.run_for(20.0, ["nmcli", "-g", "GENERAL.DEVICES", "connection", "show", "uuid", uuid]).1;
    let device = devices.split([',', ' ', '\n']).find(|name| !name.is_empty()).map(|name| format!("--interface={name}"));
    let ask =
        |fresh: Option<&str>| pc.run_for(20.0, ["resolvectl", "query"].into_iter().chain(fresh).chain(device.as_deref()).chain(["example.com"]));
    let (code, said) = ask(Some("--cache=no"));
    // before systemd 248 it always asks anew
    code == 0 || said.contains("unrecognized option") && ask(None).0 == 0
}

/// Changes who looks names up, tries it, and puts the old way back if nothing is found that way.
pub fn set_dns(c: Connection, dns: Dns) -> Job {
    job(move |pc, emit| {
        if c.settings.is_empty() {
            // nobody knows what to put back
            emit.line(&unread());
            return ended::FAILED;
        }
        let change = |emit: &mut dyn Emit, words: Vec<String>| {
            let mut cmd = vec!["connection", "modify", "uuid", &c.uuid];
            cmd.extend(words.iter().map(String::as_str));
            commands(pc, emit, &Stopper::default(), &cmd)
        };
        let code = change(emit, dns_words(&c, &dns));
        if code != 0 || !c.on {
            return code;
        }
        let up = |emit: &mut dyn Emit| commands(pc, emit, &Stopper::default(), &["--wait", "60", "connection", "up", "uuid", &c.uuid]) == 0;
        let connected = up(emit);
        // right after connecting, the first question can still get lost
        if connected && (0..3).any(|_| finds_names(pc, &c.uuid)) {
            emit.line(&tr!("Names are looked up this way now."));
            return ended::DONE;
        }
        let back = change(emit, words_before(&c)) == 0;
        let again = back && up(emit);
        let why = if connected { tr!("No name could be looked up this way.") } else { tr!("The connection couldn't be made with this setting.") };
        let now = match (back, again) {
            (true, true) => tr!("The old setting is back."),
            (true, false) => tr!("The old setting is back, but the connection isn't. Connect it again on this page."),
            _ => tr!("The old setting couldn't be put back. Choose the DNS of this connection again."),
        };
        emit.line(&format!("{why} {now}"));
        ended::FAILED
    })
}

// ---------- the address that Wi-Fi shows ------------------------------------------

/// What the Wi-Fi card calls itself: "" as the system does it, "stable", "random" or "permanent".
pub fn set_address(c: Connection, how: String) -> Job {
    job(move |pc, emit| {
        let words = ["connection", "modify", "uuid", &c.uuid, "802-11-wireless.cloned-mac-address", &how];
        match commands(pc, emit, &Stopper::default(), &words) {
            0 if c.on => commands(pc, emit, &Stopper::default(), &["--wait", "60", "connection", "up", "uuid", &c.uuid]),
            code => code,
        }
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::cleanup::made_up::Home;

    const SAVED: &str = "connection.uuid:u1\nconnection.dns-over-tls:-1\nipv4.method:auto\nipv4.dns:\nipv6.method:disabled\nipv6.dns:\n\nconnection.uuid:u2\nconnection.dns-over-tls:2\nipv4.method:auto\nipv4.dns:9.9.9.9#dns.quad9.net,149.112.112.112#dns.quad9.net\nipv6.method:auto\nipv6.dns:\n802-11-wireless.ssid:Café: 5G\n802-11-wireless.cloned-mac-address:random\n";

    fn made_up(home: &Home, more: impl Fn(&str) -> Option<(i32, String)> + Send + Sync + 'static) -> (Pc, Arc<Mutex<Vec<String>>>) {
        home.pc.put("/run/systemd/system/x", "");
        home.pc.put("/etc/resolv.conf", "nameserver 127.0.0.53\n");
        let did = Arc::new(Mutex::new(vec![]));
        let log = did.clone();
        let pc = home.pc.clone().answers(move |cmd| {
            let whole = cmd.join(" ");
            if let Some(said) = more(&whole) {
                log.lock().unwrap().push(whole);
                return Some(said);
            }
            let out = match cmd {
                ["nmcli"] | ["systemctl", ..] => "",
                ["nmcli", .., "device"] => "wlan0:wifi:connected:Home\nlo:loopback:unmanaged:\nenp5s0:ethernet:unavailable:\n",
                ["nmcli", .., "device", "show"] => "GENERAL.DEVICE:wlan0\nIP4.ADDRESS[1]:192.0.2.5/24\nIP4.GATEWAY:192.0.2.1\nIP4.DNS[1]:192.0.2.1\nIP4.DNS[2]:192.0.2.2\nIP6.GATEWAY:--\n\nGENERAL.DEVICE:lo\n",
                ["nmcli", .., "radio"] => "enabled",
                ["nmcli", .., "wifi", "list"] => "no:40:WPA2:Other\nyes:71:WPA2 WPA3:Café\\: 5G\nno:80:WPA2 WPA3:Café\\: 5G\nno:90:--:Free\nno:5:WPA2 802.1X:Work\nno:99:WPA2:\n",
                ["nmcli", .., "connection", "show"] => "u1:802-3-ethernet:no:Wired\nu2:802-11-wireless:yes:Home\\: up\nu3:loopback:yes:lo\n",
                ["nmcli", .., "connection", "show", "uuid", "u1", "uuid", "u2"] => SAVED,
                _ => return None,
            };
            Some((0, out.into()))
        });
        (pc, did)
    }

    #[test]
    fn what_nmcli_says() {
        let home = Home::new();
        assert_eq!(read(&home.pc.clone().programs(&[])), None);
        assert_eq!(read(&home.pc.clone().programs(&[("nmcli", 8, "Error: NetworkManager is not running.")])), None);
        let (pc, _) = made_up(&home, |_| None);
        let net = read(&pc).unwrap();
        let fact = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(
            net.devices.iter().map(|d| (&*d.name, &*d.state, &*d.uses)).collect::<Vec<_>>(),
            [("wlan0", "connected", "Home"), ("enp5s0", "unavailable", "")]
        );
        assert_eq!(net.devices[0].facts, [fact("Address", "192.0.2.5/24"), fact("Way out", "192.0.2.1"), fact("DNS", "192.0.2.1, 192.0.2.2")]);
        let spots: Vec<_> = net.spots.iter().map(|s| (&*s.name, s.signal, s.on, s.saved.as_deref())).collect();
        assert_eq!(spots, [("Café: 5G", 80, true, Some("u2")), ("Free", 90, false, None), ("Other", 40, false, None), ("Work", 5, false, None)]);
        assert!(net.spots[3].of_a_company() && net.spots[1].guard.is_empty());
        let [wired, home] = &net.connections[..] else { panic!("{:?}", net.connections) };
        assert_eq!((wired.dns(), &*wired.name, wired.on), (Dns::default(), "Wired", false));
        assert_eq!((home.dns().ask, provider(&home.dns()), home.address(), &*home.name), (Tls::Always, Some("Quad9"), "random", "Home: up"));
        assert!(net.resolved && net.radio == Some(true));
    }

    #[test]
    fn encrypted_dns_and_back() {
        let home = Home::new();
        let works = Arc::new(Mutex::new(true));
        let asked = works.clone();
        // another connection still finds them
        let (pc, did) = made_up(&home, move |cmd| match cmd {
            _ if cmd.contains("GENERAL.DEVICES") => Some((0, "wlan0\n".into())),
            _ if cmd.contains("--cache=no") && *asked.lock().unwrap() => Some((1, "resolvectl: unrecognized option '--cache=no'\n".into())),
            "resolvectl query --interface=wlan0 example.com" => Some((0, String::new())),
            _ if cmd.starts_with("resolvectl") => Some((i32::from(cmd.contains("--interface=wlan0")), String::new())),
            _ if cmd.contains(" modify ") || cmd.contains(" up ") => Some((0, String::new())),
            _ => None,
        });
        let net = read(&pc).unwrap();
        let (wired, wifi) = (net.connections[0].clone(), net.connections[1].clone());
        let dns = Dns { servers: PROVIDERS[1].1.iter().map(|s| s.to_string()).collect(), ask: Tls::Always };
        let mut out = vec![];
        // what can't be put back isn't changed
        let unread = Connection { settings: BTreeMap::new(), ..wired.clone() };
        assert_eq!(set_dns(unread, dns.clone())(&pc, &mut out).code, ended::FAILED);
        assert!(out[0].contains("nothing was changed") && did.lock().unwrap().is_empty());
        // not connected, and without IPv6: nothing to try, and no server for IPv6
        assert_eq!(set_dns(wired, dns.clone())(&pc, &mut out).code, 0);
        let only = "nmcli connection modify uuid u1 connection.dns-over-tls yes ipv4.dns 1.1.1.1#cloudflare-dns.com 1.0.0.1#cloudflare-dns.com ipv4.ignore-auto-dns yes";
        assert_eq!(std::mem::take(&mut *did.lock().unwrap()), [only]);
        assert_eq!((set_dns(wifi.clone(), dns.clone())(&pc, &mut out).code, out.last().unwrap().as_str()), (0, "Names are looked up this way now."));
        *works.lock().unwrap() = false;
        assert_eq!(set_dns(wifi, dns)(&pc, &mut out).code, ended::FAILED);
        assert_eq!(out.last().unwrap(), "No name could be looked up this way. The old setting is back.");
        let did = did.lock().unwrap();
        assert!(
            did[did.len() - 2].starts_with("nmcli connection modify uuid u2 connection.dns-over-tls yes ipv4.dns 9.9.9.9#dns.quad9.net 149.112"),
            "{did:#?}"
        );
        assert_eq!(did[did.len() - 1], "nmcli --wait 60 connection up uuid u2");
    }

    /// Such as in a network that lets no encrypted DNS through, or when the password isn't known.
    #[test]
    fn dns_with_which_no_connection_can_be_made() {
        let home = Home::new();
        let ups = Arc::new(Mutex::new(vec![0, 4])); // the last one comes first
        let (pc, did) = made_up(&home, move |cmd| match cmd {
            _ if cmd.starts_with("resolvectl") => panic!("there is no connection"),
            _ if cmd.contains(" up ") => Some((ups.lock().unwrap().pop().unwrap_or(4), String::new())),
            _ if cmd.contains(" modify ") => Some((0, String::new())),
            _ => None,
        });
        let wifi = read(&pc).unwrap().connections[1].clone();
        let set = || set_dns(wifi.clone(), Dns { servers: vec!["1.1.1.1".into()], ask: Tls::Always });
        let mut out = vec![];
        assert_eq!(set()(&pc, &mut out).code, ended::FAILED);
        assert_eq!(out.last().unwrap(), "The connection couldn't be made with this setting. The old setting is back.");
        assert!(did.lock().unwrap().iter().filter(|cmd| cmd.contains(" modify ")).nth(1).unwrap().contains("9.9.9.9#dns.quad9.net"));
        assert_eq!(set()(&pc, &mut out).code, ended::FAILED);
        assert!(out.last().unwrap().ends_with("The old setting is back, but the connection isn't. Connect it again on this page."));
    }

    #[test]
    fn own_servers_next_to_those_of_the_network() {
        let settings = [("ipv4.method", "auto"), ("ipv4.dns", "9.9.9.9"), ("ipv4.ignore-auto-dns", "no"), ("ipv6.method", "disabled")];
        let c = Connection { settings: settings.map(|(key, value)| (key.into(), value.into())).into(), ..Connection::default() };
        assert_eq!(words_before(&c)[2..], ["ipv4.dns", "9.9.9.9", "ipv4.ignore-auto-dns", "no"]);
        // "never" was somebody's choice, and "as the system does" is another
        for (was, back) in [("0 (no)", "no"), ("0", "no"), ("-1 (default)", "default"), ("2 (yes)", "yes")] {
            let mut c = c.clone();
            c.settings.insert("connection.dns-over-tls".into(), was.into());
            assert_eq!(words_before(&c)[..2], ["connection.dns-over-tls", back]);
        }
    }

    #[test]
    fn a_wrong_password_leaves_nothing() {
        let home = Home::new();
        let tried = Arc::new(Mutex::new(false));
        let (pc, did) = made_up(&home, move |cmd| {
            let mut tried = tried.lock().unwrap();
            match cmd {
                _ if cmd.contains("wifi connect") => {
                    *tried = true;
                    Some((4, "Password: \nError: no secret word here\nError: Connection activation failed.".into()))
                }
                _ if cmd.ends_with("connection show") && *tried => Some((0, "u1:802-3-ethernet:no:Wired\nu9:802-11-wireless:no:Other\n".into())),
                _ if cmd.ends_with("uuid u9") && cmd.contains("show") => Some((0, "connection.uuid:u9\n802-11-wireless.ssid:Other\n".into())),
                _ if cmd.contains("delete") => Some((0, String::new())),
                _ => None,
            }
        });
        let mut out = vec![];
        let done = join("Other".into(), Secret::new("secret word"), true, Stopper::default())(&pc, &mut out);
        assert_eq!(done.code, ended::FAILED);
        assert_eq!(out[0], "Error: Connection activation failed.");
        let did = did.lock().unwrap();
        assert_eq!(
            (&*did[0], &**did.last().unwrap()),
            ("nmcli --ask --wait 60 device wifi connect Other hidden yes", "nmcli connection delete uuid u9")
        );
    }

    /// NetworkManager goes on with it when the time is over, and says that the connection is active while it still tries.
    #[test]
    fn a_network_that_takes_too_long() {
        for (state, code) in [("activating", ended::FAILED), ("activated", ended::DONE)] {
            let home = Home::new();
            let tried = Arc::new(Mutex::new(false));
            let (pc, did) = made_up(&home, move |cmd| match cmd {
                _ if cmd.contains("wifi connect") => {
                    *tried.lock().unwrap() = true;
                    Some((3, "Error: Timeout 60 sec expired.".into()))
                }
                _ if cmd.ends_with("connection show") && *tried.lock().unwrap() => Some((0, "u9:802-11-wireless:yes:Other\n".into())),
                _ if cmd.contains("GENERAL.STATE") => Some((0, format!("GENERAL.STATE:{state}\n"))),
                _ if cmd.ends_with("uuid u9") && cmd.contains("show") => Some((0, "connection.uuid:u9\n802-11-wireless.ssid:Other\n".into())),
                _ if cmd.contains("delete") => Some((0, String::new())),
                _ => None,
            });
            let done = join("Other".into(), Secret::default(), false, Stopper::default())(&pc, &mut vec![]);
            assert_eq!(done.code, code);
            assert_eq!(did.lock().unwrap().iter().any(|cmd| cmd == "nmcli connection delete uuid u9"), code == ended::FAILED, "{state}");
        }
    }

    #[test]
    fn an_older_networkmanager() {
        let home = Home::new();
        let (pc, _) = made_up(&home, |cmd| match cmd {
            _ if cmd.ends_with("connection show") => Some((0, "u9:802-11-wireless:yes:Other\n".into())),
            _ if cmd.contains("dns-over-tls") => Some((2, "Error: invalid field 'connection.dns-over-tls'".into())),
            _ if cmd.ends_with("uuid u9") => Some((0, "connection.uuid:u9\n802-11-wireless.ssid:Other\n".into())),
            _ => None,
        });
        assert_eq!(connections(&pc).unwrap()[0].network(), "Other");
    }

    #[test]
    fn who_looks_names_up() {
        let of = |servers: &[&str]| provider(&Dns { servers: servers.iter().map(|s| s.to_string()).collect(), ask: Tls::No });
        assert_eq!(of(&["1.1.1.1", "1.0.0.1#cloudflare-dns.com"]), Some("Cloudflare"));
        assert_eq!((of(&["192.168.1.2", "1.1.1.1"]), of(&[])), (None, None));
    }

    #[test]
    fn a_vpn_from_a_file() {
        let home = Home::new();
        let there = Arc::new(Mutex::new(false));
        let (pc, did) = made_up(&home, move |cmd| {
            let mut there = there.lock().unwrap();
            match cmd {
                _ if cmd.contains(" import ") => {
                    *there = true;
                    Some((0, String::new()))
                }
                _ if cmd.ends_with("connection show") && *there => Some((0, "u1:802-3-ethernet:no:Wired\nu7:wireguard:yes:myvpnserver-1\n".into())),
                _ if cmd.contains(" modify ") || cmd.contains(" down ") => Some((0, String::new())),
                _ => None,
            }
        });
        let pc = pc.with_env("XDG_RUNTIME_DIR", home.pc.home.join("run"));
        std::fs::create_dir_all(home.pc.home.join("run")).unwrap();
        let file = home.pc.home.join("My VPN server-1.conf");
        std::fs::write(&file, "[Interface]\nPrivateKey = x\n").unwrap();
        let mut out = vec![];
        assert_eq!(import(file)(&pc, &mut out).code, 0);
        assert_eq!(out, ["myvpnserver-1 is in the list now. It is only used when you connect it."]);
        let did = did.lock().unwrap();
        assert!(did[0].starts_with("nmcli connection import type wireguard file ") && did[0].ends_with("/MyVPNserver-1.conf"), "{did:#?}");
        assert!(
            did.contains(&"nmcli connection modify uuid u7 connection.autoconnect no".into())
                && did.contains(&"nmcli connection down uuid u7".into())
        );
        assert_eq!(std::fs::read_dir(home.pc.home.join("run")).unwrap().count(), 0);
        let other = home.pc.home.join("x.conf");
        std::fs::write(&other, "hello").unwrap();
        assert_eq!(import(other)(&pc, &mut out).code, ended::FAILED);
    }

    /// Only once: the question before.
    #[test]
    fn without_the_list_from_before_nothing_counts_as_new() {
        let home = Home::new();
        let first = Arc::new(Mutex::new(true));
        let silent = first.clone();
        let (pc, did) = made_up(&home, move |cmd| match cmd {
            _ if cmd.ends_with("connection show") && std::mem::take(&mut *silent.lock().unwrap()) => Some((8, String::new())),
            _ if cmd.contains("wifi connect") => Some((4, "Error: no".into())),
            _ if cmd.contains("delete") || cmd.contains("modify") || cmd.contains("import") => Some((0, String::new())),
            _ => None,
        });
        let mut out = vec![];
        assert_eq!(join("Café: 5G".into(), Secret::new("x"), false, Stopper::default())(&pc, &mut out).code, ended::FAILED);
        *first.lock().unwrap() = true;
        let file = home.pc.home.join("a.conf");
        std::fs::create_dir_all(&home.pc.home).unwrap();
        std::fs::write(&file, "[Interface]\n").unwrap();
        assert_eq!(import(file)(&pc, &mut out).code, ended::FAILED);
        assert!(out.last().unwrap().contains("nothing was added"));
        let did = did.lock().unwrap();
        assert!(!did.iter().any(|cmd| cmd.contains("delete") || cmd.contains("modify") || cmd.contains("import")), "{did:#?}");
    }

    #[test]
    fn servers() {
        for good in ["9.9.9.9", "9.9.9.9#dns.quad9.net", "2620:fe::fe#dns.quad9.net"] {
            assert!(is_server(good), "{good}");
        }
        for bad in ["", "dns.quad9.net", "9.9.9.9#", "9.9.9.9 8.8.8.8", "9.9.9.9#a b", "1.1.1"] {
            assert!(!is_server(bad), "{bad}");
        }
    }
}
