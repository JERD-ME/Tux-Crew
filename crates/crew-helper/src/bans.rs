// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Whom fail2ban and CrowdSec block. Both keep their own lists and write their own rules into the firewall, and this only tells them what to do.

use std::collections::HashSet;
use std::io::ErrorKind;
use std::net::IpAddr;
use std::path::Path;

use crew_base::bans::{FILE, FOLDER, Never, Range, is_jail, never};
use crew_base::ended;
use crew_base::text::reason;

use crate::crowdsec;
use crate::firewall;
use crate::helper::{Helper, Step, WRONG};
use crate::jails::{self, Limits};
use crate::look::harmless;
use crate::own::Own;
use crate::run::How;
use crate::traffic;

/// Each question to it takes a moment.
const MOST_JAILS: usize = 40;

/// What stands behind such a name in the tree that fail2ban draws: "|  |- Total failed: 3".
fn part<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.lines().find_map(|line| line.trim_start_matches(['|', '`', '-', ' ']).strip_prefix(name)?.strip_prefix(':')).map(str::trim)
}

/// All addresses and networks in a list that fail2ban draws or prints.
fn ranges(text: &str) -> Vec<Range> {
    text.split([' ', '\t', '\n', ',']).filter_map(Range::of).collect()
}

impl Helper {
    fn jails(&self) -> Option<Vec<String>> {
        let said = self.ask(&["fail2ban-client", "status"]);
        let names = |text: &str| text.split([',', ' ']).filter(|name| is_jail(name)).map(String::from).collect();
        said.worked().then(|| part(&said.text(), "Jail list").map(names).unwrap_or_default())
    }
}

/// Whom fail2ban keeps out now.
pub fn kept_out(h: &Helper) -> Vec<Range> {
    if !h.have("fail2ban-client") {
        return vec![];
    }
    // "[{'sshd': ['192.0.2.7']}]"
    let all = h.ask(&["fail2ban-client", "banned"]);
    if all.worked() {
        return ranges(&all.text().replace(['[', ']', '{', '}', '\''], " "));
    }
    let lists = h.jails().unwrap_or_default().into_iter().map(|name| h.ask(&["fail2ban-client", "get", &name, "banip"]).text());
    lists.flat_map(|list| ranges(&list)).collect()
}

/// What fail2ban watches and blocks with the help of firewalld. firewalld forgets such blocks when it loads its rules anew, and fail2ban doesn't
/// notice that.
pub fn through_firewalld(h: &Helper) -> Vec<String> {
    if !h.have("fail2ban-client") {
        return vec![];
    }
    let uses = |name: &String| {
        let said = h.ask(&["fail2ban-client", "get", name, "actions"]);
        said.worked() && said.text().split([',', ' ', '\n']).any(|word| word.starts_with("firewallcmd"))
    };
    h.jails().unwrap_or_default().into_iter().filter(uses).collect()
}

/// It knows whom it blocks, so it can write that into firewalld once more.
pub fn write_again(h: &Helper) -> Step {
    let all = through_firewalld(h);
    let wrong: Vec<&str> = all.iter().filter(|name| !h.run(&["fail2ban-client", "reload", "--restart", name])).map(String::as_str).collect();
    if wrong.is_empty() {
        return Ok(());
    }
    h.end(ended::PARTLY, format!("firewalld forgot whom fail2ban blocks, and fail2ban didn't tell it again for: {}.", wrong.join(", ")))
}

/// look-bans: whom fail2ban and CrowdSec block, and what they watch.
pub fn look(h: &mut Helper, _: &[&str]) -> Step {
    if h.have("fail2ban-client") {
        h.say("@@ fail2ban");
        match h.jails() {
            None => h.say(if h.systemd_says("is-active", "fail2ban.service") { "@@ fail2ban-silent" } else { "@@ fail2ban-off" }),
            Some(jails) => {
                jails.iter().take(MOST_JAILS).for_each(|jail| look_at(h, jail));
                if jails.len() > MOST_JAILS {
                    h.say("@@ cut");
                }
            }
        }
        h.say("@@ useful");
        jails::useful(&h.pc).iter().for_each(|name| h.say(name));
        h.say("@@ never");
        jails::never(&h.pc).iter().for_each(|range| h.say(range.to_string()));
        h.say("@@ changed");
        jails::changed(&h.pc).iter().for_each(|name| h.say(name));
        if jails::is_old(&h.pc) {
            h.say("@@ old");
        }
        if let Some(zone) = firewall::idle_zone(h) {
            h.say(format!("@@ idle {zone}"));
        }
    }
    if h.have("cscli") {
        crowdsec::look(h);
    }
    Ok(())
}

fn look_at(h: &Helper, jail: &str) {
    let ask = |words: &[&str]| h.ask(&[&["fail2ban-client"], words].concat());
    let said = ask(&["status", jail]);
    if !said.worked() {
        return; // it was turned off meanwhile
    }
    let text = said.text();
    h.say(format!("@@ jail {jail}"));
    for (word, name) in [("failed", "Total failed"), ("now", "Currently failed"), ("ever", "Total banned")] {
        h.say(format!("{word} {}", part(&text, name).unwrap_or_default()));
    }
    for (word, name) in [("tries", "maxretry"), ("within", "findtime"), ("lasts", "bantime")] {
        h.say(format!("{word} {}", ask(&["get", jail, name]).word()));
    }
    // "192.0.2.7 	2026-12-31 20:56:28 + 3600 = 2026-12-31 21:56:28"
    let with_times = ask(&["get", jail, "banip", "--with-time"]);
    let timed: Vec<String> = with_times.lines().into_iter().filter(|_| with_times.worked()).collect();
    for line in &timed {
        let (address, times) = line.split_once('\t').unwrap_or((line, ""));
        let (from, until) = times.split_once(" = ").unwrap_or((times, ""));
        let from = from.split(" + ").next().unwrap_or_default();
        h.say(harmless(format!("ban {}\t{}\t{}", address.trim(), from.trim(), until.trim()).as_bytes()));
    }
    if timed.is_empty() {
        let list = part(&text, "Banned IP list").unwrap_or_default();
        list.split_whitespace().for_each(|address| h.say(harmless(format!("ban {address}\t\t").as_bytes())));
    }
}

/// bans fail2ban block <jail> <address>|free <address>|never <address> <on|off>|again|jail <jail> <on|off> [<tries> <within> <lasts or -1>]
/// bans fail2ban jail <jail> standard
/// bans crowdsec block <address> <seconds>|free <address>|free-number <number>|never <address> <on|off>|watch <collection> <on|off>
pub fn change(h: &mut Helper, words: &[&str]) -> Step {
    let [program, words @ ..] = words else { return h.unsupported() };
    match *program {
        "fail2ban" => {
            h.needs(&["fail2ban-client"])?;
            fail2ban(h, words)
        }
        "crowdsec" => {
            h.needs(&["cscli"])?;
            match *words {
                ["block", address, lasts] => match lasts.parse() {
                    Ok(lasts @ 60..=315_360_000) => crowdsec::block(h, &to_block(h, address)?, lasts),
                    _ => h.end(WRONG, "Refused: that isn't a time."),
                },
                ["free", address] => crowdsec::free(h, &self::address(h, address)?),
                ["free-number", number] if (1..=18).contains(&number.len()) && number.bytes().all(|b| b.is_ascii_digit()) => {
                    crowdsec::free_by_number(h, number)
                }
                ["never", address, on @ ("on" | "off")] => crowdsec::never(h, &self::address(h, address)?, on == "on"),
                ["watch", name, on @ ("on" | "off")] => crowdsec::watch(h, name, on == "on"),
                _ => h.unsupported(),
            }
        }
        _ => h.unsupported(),
    }
}

fn idle(zone: &str) -> String {
    format!("fail2ban writes whom it blocks into the zone \"{zone}\" of firewalld, which nothing uses here. So nobody is kept out.")
}

pub fn address(h: &Helper, text: &str) -> Result<Range, i32> {
    Range::of(text).map_or_else(|| h.end(WRONG, "Refused: that isn't an address."), Ok)
}

/// An address that may be blocked by hand.
fn to_block(h: &Helper, text: &str) -> Result<Range, i32> {
    let range = address(h, text)?;
    match never(&h.pc, &range) {
        None => Ok(()),
        Some(Never::Special) => h.end(WRONG, format!("Refused: this PC talks to itself or to all of its network with {range}.")),
        Some(Never::Own) => h.end(WRONG, format!("Refused: {range} belongs to this PC, or has its address in it.")),
        Some(Never::Network) => {
            h.end(WRONG, format!("Refused: {range} has the router or a server for names in it. Without it, this PC has no network."))
        }
        Some(Never::Huge) => h.end(WRONG, format!("Refused: {range} is too large a part of the internet.")),
    }?;
    match guests(h).into_iter().find(|address| range.has(*address)) {
        None => Ok(range),
        Some(address) => h.end(WRONG, format!("Refused: somebody is signed in to this PC from {address}. End that first if it has to be blocked.")),
    }
}

/// Where people are signed in from now: what the system knows about its sessions, the programs that were started over SSH and still have a connection
/// there, and whoever looks at a screen of this PC.
fn guests(h: &Helper) -> Vec<IpAddr> {
    let mut all: Vec<IpAddr> = vec![];
    let sessions = h.ask(&["loginctl", "list-sessions", "--no-legend"]).lines();
    let ids: Vec<&str> = sessions.iter().filter_map(|line| line.split_whitespace().next()).collect();
    if !ids.is_empty() {
        let said = h.ask(&[&["loginctl", "show-session", "-p", "RemoteHost"], &ids[..]].concat()).lines();
        all.extend(said.iter().filter_map(|line| line.strip_prefix("RemoteHost=")?.parse::<IpAddr>().ok()));
    }
    let (mut connected, mut screens) = (HashSet::new(), vec![]);
    for file in ["/proc/net/tcp", "/proc/net/tcp6"] {
        for row in h.pc.read(file).unwrap_or_default().lines().skip(1) {
            let words: Vec<&str> = row.split_whitespace().take(4).collect();
            let [_, ours, theirs, "01"] = words[..] else { continue };
            let (Some(ours), Some(theirs)) = (traffic::address(ours), traffic::address(theirs)) else { continue };
            connected.insert(theirs.ip());
            if matches!(ours.port(), 3389 | 5900..=5909) {
                screens.push(theirs.ip());
            }
        }
    }
    all.extend(screens);
    for pid in h.processes() {
        let words = std::fs::read(h.pc.path(format!("/proc/{pid}/environ"))).unwrap_or_default();
        let over_ssh = words
            .split(|b| *b == 0)
            .find_map(|pair| std::str::from_utf8(pair.strip_prefix(b"SSH_CONNECTION=")?).ok()?.split(' ').next()?.parse().ok());
        all.extend(over_ssh.map(|address: IpAddr| address.to_canonical()).filter(|address| connected.contains(address)));
    }
    all.iter().map(IpAddr::to_canonical).collect()
}

fn fail2ban(h: &mut Helper, words: &[&str]) -> Step {
    match *words {
        ["block", jail, address] => {
            let range = to_block(h, address)?;
            if !h.jails().is_some_and(|all| all.iter().any(|one| one == jail)) {
                return h.end(ended::FAILED, "Nothing was blocked: fail2ban doesn't run, or doesn't watch this any more.");
            }
            // fail2ban itself would do it all the same
            let list = [ranges(&h.ask(&["fail2ban-client", "get", jail, "ignoreip"]).text()), jails::never(&h.pc)].concat();
            if let Some(one) = list.iter().find(|one| one.meets(&range)) {
                return h.end(WRONG, format!("Refused: {one} is on the list of addresses that are never blocked."));
            }
            h.step(&["fail2ban-client", "set", jail, "banip", &range.to_string()])?;
            if let Some(zone) = firewall::idle_zone(h) {
                return h.end(ended::PARTLY, idle(&zone));
            }
            h.say(format!("fail2ban keeps {range} away from what \"{jail}\" watches now."));
            Ok(())
        }
        ["free", address] => free(h, &self::address(h, address)?),
        ["never", address, on @ ("on" | "off")] => {
            let range = self::address(h, address)?;
            let mut all = jails::never(&h.pc);
            all.retain(|one| *one != range);
            if on == "on" {
                all.push(range);
            }
            store(h, jails::with_never(&h.pc, &all), None)?;
            let Some(names) = h.jails().filter(|_| on == "on") else { return Ok(()) };
            let keeps_to_it = |name: &&String| ranges(&h.ask(&["fail2ban-client", "get", name, "ignoreip"]).text()).contains(&range);
            let wrong: Vec<&str> = names.iter().filter(|name| !keeps_to_it(name)).map(String::as_str).collect();
            let freed = free(h, &range);
            if wrong.is_empty() {
                return freed;
            }
            h.end(ended::PARTLY, format!("fail2ban didn't take the address over for: {}. It can still be blocked there.", wrong.join(", ")))
        }
        // the lists of the other files, as they are now
        ["again"] => store(h, jails::with_never(&h.pc, &jails::never(&h.pc)), None),
        ["jail", name, "standard"] if is_jail(name) => store(h, jails::without(&h.pc, name), None),
        ["jail", name, on @ ("on" | "off"), ref limits @ ..] if is_jail(name) => {
            let on = on == "on";
            let limits = match *limits {
                [] => None,
                [tries, within, lasts] => match (tries.parse(), within.parse(), lasts.parse::<i64>()) {
                    (Ok(tries @ 1..=1000), Ok(within @ 1..=31_536_000), Ok(lasts @ (-1 | 1..=315_360_000))) => {
                        Some(Limits { tries, within, lasts: u64::try_from(lasts).ok() })
                    }
                    _ => return h.end(WRONG, "Refused: that can't be the limits of a jail."),
                },
                _ => return h.unsupported(),
            };
            if on && !jails::useful(&h.pc).iter().any(|one| one == name) && !h.jails().is_some_and(|all| all.iter().any(|one| one == name)) {
                return h.end(WRONG, format!("Refused: there is nothing on this PC that \"{name}\" could watch."));
            }
            store(h, jails::with_jail(&h.pc, name, on, limits), Some((name, on)))
        }
        _ => h.unsupported(),
    }
}

fn free(h: &Helper, range: &Range) -> Step {
    h.step(&["fail2ban-client", "unban", &range.to_string()])?;
    // it can also be in a network that is blocked
    let lists = h.jails().unwrap_or_default().into_iter().map(|name| h.ask(&["fail2ban-client", "get", &name, "banip"]).text());
    match lists.flat_map(|list| ranges(&list)).find(|one| one.meets(range)) {
        Some(one) => h.end(ended::PARTLY, format!("fail2ban still blocks {one}, which has addresses of {range} in it.")),
        None => {
            h.say(format!("fail2ban doesn't block {range} any more."));
            Ok(())
        }
    }
}

/// Writes our file and lets fail2ban read it. If fail2ban can't use it, the file is as it was before. None: it goes away.
fn store(h: &Helper, text: Option<String>, jail: Option<(&str, bool)>) -> Step {
    let shown = Path::new(FOLDER).join(FILE).display().to_string();
    let folder = Own::found(&h.pc, FOLDER).or_else(|e| h.end(ended::FAILED, format!("{FOLDER}: {}. Nothing has changed.", reason(&e))))?;
    h.spare(&[Path::new(&shown)])?;
    let before = match folder.read(FILE) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return h.end(ended::FAILED, format!("{shown}: {}. Nothing has changed.", reason(&e))),
    };
    let write = |text: &Option<String>| match text {
        Some(text) => folder.put(FILE, 0o644, text),
        None if folder.has(FILE) => folder.remove(FILE),
        None => Ok(()),
    };
    if let Err(e) = write(&text) {
        return h.end(ended::FAILED, format!("{shown}: {}. Nothing has changed.", reason(&e)));
    }
    h.say(format!("{} {shown}", if text.is_some() { "Written:" } else { "Not there any more:" }));
    let runs = h.jails().is_some();
    let slow = How { join: true, limit: 60.0, ..How::default() };
    let tell = |cmd: &[&str]| {
        let said = h.ask_how(cmd, slow);
        h.shown(&said);
        said.worked()
    };
    let reload = || tell(&["fail2ban-client", "reload"]);
    let is_as_wanted = || jail.is_none_or(|(name, on)| h.jails().is_some_and(|all| all.iter().any(|one| one == name) == on));
    if tell(&["fail2ban-client", "-t"]) && (!runs || reload() && is_as_wanted()) {
        h.say(if runs { "fail2ban works with that now." } else { "It counts as soon as fail2ban runs." });
        return Ok(());
    }
    let back = write(&before).is_ok() && (!runs || reload());
    h.end(
        ended::FAILED,
        if back { "fail2ban can't use that. It is as it was before." } else { "fail2ban can't use that, and going back didn't work, either." },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    const OURS: &str = "/etc/fail2ban/jail.d/zz-tux-crew.local";

    /// A fail2ban with one jail. It refuses the settings while there is a file "bad", and doesn't run while there is one named "down".
    fn bench() -> Bench {
        let b = Bench::new();
        b.pc.put("/run/systemd/system/x", "");
        b.pc.put("/etc/fail2ban/jail.conf", "[DEFAULT]\nenabled = false\n[sshd]\nlogpath = /var/log/auth.log\n[ftp]\nlogpath = /var/log/ftp.log\n");
        b.pc.put("/var/log/auth.log", "");
        b.pc.put("/etc/fail2ban/jail.d/x.conf", "");
        let (bad, down) = (b.pc.path("/bad"), b.pc.path("/down"));
        let script = format!(
            "case \"$*\" in
-t) [ ! -e {0} ];;
status) [ -e {1} ] && exit 255; printf 'Status\\n|- Number of jail:\\t1\\n`- Jail list:\\tsshd\\n';;
'get sshd ignoreip') printf 'These IP addresses/networks are ignored:\\n|- 192.0.2.0/24\\n`- 203.0.113.7\\n';;
'get sshd banip') echo 198.51.100.0/24;;
*) echo \"RAN $*\";; esac",
            bad.display(),
            down.display()
        );
        b.program("fail2ban-client", &script);
        b.program("systemctl", "[ \"$1\" = is-active ]");
        b
    }

    #[test]
    fn who_is_blocked() {
        let b = bench();
        let mut h = b.helper();
        assert_eq!(h.act("bans fail2ban block sshd 203.0.113.80"), Ok(()));
        assert!(b.said().contains("RAN set sshd banip 203.0.113.80\n"));
        // what stands on the list of those that are never blocked, another jail, and what is no address
        for wrong in ["block sshd 192.0.2.7", "block sshd 203.0.113.0/24", "block sshd 127.0.0.1", "block sshd --all"] {
            assert_eq!(h.act(&format!("bans fail2ban {wrong}")), Err(WRONG), "{wrong}");
        }
        assert_eq!(h.act("bans fail2ban block ftp 203.0.113.80"), Err(ended::FAILED));
        assert!(!b.said().contains("RAN"));
        assert_eq!(h.act("bans fail2ban free 203.0.113.80"), Ok(()));
        assert!(b.said().ends_with("RAN unban 203.0.113.80\nfail2ban doesn't block 203.0.113.80 any more.\n"));
        assert_eq!(h.act("bans fail2ban free 198.51.100.7"), Err(ended::PARTLY));
        assert!(b.said().ends_with("fail2ban still blocks 198.51.100.0/24, which has addresses of 198.51.100.7 in it.\n"));
    }

    const HEADS: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n";

    /// Whoever sits at another PC would lose this one, and with it the way to take it back.
    #[test]
    fn from_where_somebody_is_signed_in() {
        let b = bench();
        b.program(
            "loginctl",
            "case $1 in list-sessions) echo '3 1000 alex - 77 user pts/0';; *) echo RemoteHost=198.18.0.1; echo; echo RemoteHost=; esac",
        );
        // 198.18.0.2 over SSH, 198.18.0.3 looks at the screen, 198.18.0.4 only tries passwords, and 198.18.0.5 has left
        let row = |port: &str, last: u8| format!("   0: 0501A8C0:{port} {last:02X}0012C6:C350 01 0:0 0:0 0 0 0 1\n");
        b.pc.put("/proc/net/tcp", format!("{HEADS}{}{}{}", row("0016", 2), row("170C", 3), row("0016", 4)));
        b.pc.put("/proc/50/environ", "HOME=/home/alex\0SSH_CONNECTION=::ffff:198.18.0.2 50000 192.168.1.5 22\0");
        b.pc.put("/proc/51/environ", "SSH_CONNECTION=198.18.0.5 50000 192.168.1.5 22\0");
        let mut h = b.helper();
        for (last, end) in [(1, Err(WRONG)), (2, Err(WRONG)), (3, Err(WRONG)), (4, Ok(())), (5, Ok(()))] {
            assert_eq!(h.act(&format!("bans fail2ban block sshd 198.18.0.{last}")), end, "{last}: {}", b.said());
        }
        b.said();
        assert_eq!(h.act("bans fail2ban block sshd 198.18.0.0/24"), Err(WRONG));
        assert!(b.said().ends_with("somebody is signed in to this PC from 198.18.0.1. End that first if it has to be blocked.\n"));
    }

    #[test]
    fn who_is_never_blocked() {
        let b = bench();
        let mut h = b.helper();
        std::fs::set_permissions(b.pc.path(FOLDER), std::os::unix::fs::PermissionsExt::from_mode(0o750)).unwrap();
        assert_eq!(h.act("bans fail2ban never 203.0.113.7 on"), Ok(()), "{}", b.said());
        assert!(b.pc.read(OURS).unwrap().ends_with("[DEFAULT]\nignoreip = 203.0.113.7\n"));
        assert!(b.said().contains("RAN unban 203.0.113.7\n"));
        let mode = std::fs::metadata(b.pc.path(FOLDER)).unwrap();
        assert_eq!(std::os::unix::fs::MetadataExt::mode(&mode) & 0o777, 0o750, "the folder isn't ours");
        // this one doesn't get there
        assert_eq!(h.act("bans fail2ban never 203.0.113.9 on"), Err(ended::PARTLY));
        assert!(b.said().ends_with("didn't take the address over for: sshd. It can still be blocked there.\n"));
        // the admin has a list of their own now
        b.pc.put("/etc/fail2ban/jail.local", "[DEFAULT]\nignoreip = 192.0.2.1\n");
        assert_eq!(h.act("look-bans"), Ok(()));
        assert!(b.said().ends_with("\n@@ never\n203.0.113.7\n203.0.113.9\n@@ changed\n@@ old\n"));
        assert_eq!(h.act("bans fail2ban again"), Ok(()));
        assert!(b.pc.read(OURS).unwrap().ends_with("ignoreip = 192.0.2.1 203.0.113.7 203.0.113.9\n"));
        b.said();
        assert_eq!(h.act("look-bans"), Ok(()));
        assert!(b.said().ends_with("@@ changed\n"));
        assert_eq!([h.act("bans fail2ban never 203.0.113.7 off"), h.act("bans fail2ban never 203.0.113.9 off")], [Ok(()), Ok(())]);
        assert!(!b.pc.exists(OURS));
    }

    #[test]
    fn the_limits_of_a_jail() {
        let b = bench();
        let mut h = b.helper();
        assert_eq!(h.act("bans fail2ban jail sshd on 4 1200 -1"), Ok(()), "{}", b.said());
        let text = b.pc.read(OURS).unwrap();
        assert!(text.ends_with("[sshd]\nbantime = -1\nenabled = true\nfindtime = 1200\nmaxretry = 4\n"), "{text}");
        for wrong in ["on 0 1200 60", "on 4 1200 0", "on 4 1200 -2", "on 4 x 60"] {
            assert_eq!(h.act(&format!("bans fail2ban jail sshd {wrong}")), Err(WRONG), "{wrong}");
        }
        assert_eq!(h.act("bans fail2ban jail ftp on"), Err(WRONG), "there is no such log here");
        // fail2ban can't use it, or doesn't do it: then it is as it was
        b.pc.put("/bad", "");
        assert_eq!(h.act("bans fail2ban jail sshd on 5 60 60"), Err(ended::FAILED));
        assert_eq!(b.pc.read(OURS).unwrap(), text);
        std::fs::remove_file(b.pc.path("/bad")).unwrap();
        assert_eq!(h.act("bans fail2ban jail sshd off"), Err(ended::FAILED));
        assert_eq!(b.pc.read(OURS).unwrap(), text);
        assert_eq!(h.act("bans fail2ban jail sshd standard"), Ok(()));
        assert!(!b.pc.exists(OURS));
        // what can't be read stays as it is
        std::fs::write(b.pc.path(OURS), b"[sshd]\n# \xff\n").unwrap();
        b.said();
        assert_eq!(h.act("bans fail2ban jail sshd standard"), Err(ended::FAILED));
        assert!(b.pc.exists(OURS) && b.said().contains("Nothing has changed."));
    }

    #[test]
    fn off_or_silent() {
        let b = bench();
        b.pc.put("/down", "");
        assert_eq!(b.helper().act("look-bans"), Ok(()));
        assert!(b.said().starts_with("@@ fail2ban\n@@ fail2ban-silent\n"));
        b.program("systemctl", "exit 3");
        assert_eq!(b.helper().act("look-bans"), Ok(()));
        assert!(b.said().starts_with("@@ fail2ban\n@@ fail2ban-off\n"));
        // the settings then count from its start on
        assert_eq!(b.helper().act("bans fail2ban jail sshd on"), Ok(()), "{}", b.said());
        assert!(b.said().ends_with("It counts as soon as fail2ban runs.\n"));
    }
}
