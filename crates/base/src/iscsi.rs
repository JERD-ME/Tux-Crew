// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Drives of a server that come over the network with iSCSI: which are connected, and what their names look like.

use std::fs;

use crate::disk::{names_in, word};
use crate::pc::Pc;

/// The action of the admin helper.
pub const ACTION: &str = "iscsi";
/// The one that says what only root can see.
pub const LOOK: &str = "look-iscsi";
/// Where the server listens, unless it says something else.
const PORT: u16 = 3260;

/// Drives of a server, and where it is.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Target {
    /// Such as "iqn.2003-01.org.example:files".
    pub name: String,
    /// Such as "192.168.1.5:3260".
    pub portal: String,
}

/// One that is connected.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Session {
    pub target: Target,
    /// The drives that came with it, such as "sdb".
    pub disks: Vec<String>,
}

/// Is it a name that the standard allows?
pub fn is_target(name: &str) -> bool {
    let starts = ["iqn.", "eui.", "naa."].iter().any(|start| name.starts_with(start));
    starts && (5..=223).contains(&name.len()) && name.chars().all(|c| c.is_alphanumeric() || ".:-_".contains(c))
}

/// "nas", "192.168.1.5", "fd00::5", "[fd00::5]:3261" as iscsiadm wants to have it. None: that is no address.
pub fn address(text: &str) -> Option<String> {
    let text = text.trim();
    let is_port = |port: &str| port.parse::<u16>().is_ok_and(|n| n > 0);
    let is_six = |host: &str| host.contains(':') && host.parse::<std::net::Ipv6Addr>().is_ok();
    if is_six(text) {
        return Some(format!("[{text}]:{PORT}"));
    }
    if let Some((host, port)) = text.strip_prefix('[').and_then(|rest| rest.split_once(']')) {
        let port = if port.is_empty() { PORT.to_string() } else { port.strip_prefix(':')?.to_string() };
        return (is_six(host) && is_port(&port)).then(|| format!("[{host}]:{port}"));
    }
    let (host, port) = text.split_once(':').map_or((text, PORT.to_string()), |(host, port)| (host, port.to_string()));
    let plain = !host.is_empty() && host.len() < 254 && !host.starts_with(['-', '.']);
    (plain && host.bytes().all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b)) && is_port(&port)).then(|| format!("{host}:{port}"))
}

/// The lines of iscsiadm, such as "192.168.1.5:3260,1 iqn.2003-01.org.example:files".
pub fn listed(text: &str) -> Vec<Target> {
    let one = |line: &str| {
        let (portal, name) = line.trim().split_once(' ')?;
        let portal = address(portal.rsplit_once(',')?.0)?;
        is_target(name).then(|| Target { name: name.into(), portal })
    };
    let mut all: Vec<Target> = text.lines().filter_map(one).collect();
    all.dedup();
    all
}

/// What is connected now.
pub fn sessions(pc: &Pc) -> Vec<Session> {
    let one = |name: &String| {
        let folder = pc.path("/sys/class/iscsi_session").join(name);
        let number = name.strip_prefix("session")?;
        let connection = pc.path(format!("/sys/class/iscsi_connection/connection{number}:0"));
        let host = word(&connection, "persistent_address");
        let host = if host.contains(':') { format!("[{host}]") } else { host };
        let target = Target { name: word(&folder, "targetname"), portal: format!("{host}:{}", word(&connection, "persistent_port")) };
        // each drive lies below the session: device/target3:0:0/3:0:0:1/block/sdb
        let device = fs::canonicalize(folder.join("device")).ok()?;
        let mut disks = vec![];
        for scsi in names_in(&device).into_iter().filter(|name| name.starts_with("target")) {
            for unit in names_in(&device.join(&scsi)) {
                disks.extend(names_in(&device.join(&scsi).join(unit).join("block")));
            }
        }
        is_target(&target.name).then_some(Session { target, disks })
    };
    names_in(&pc.path("/sys/class/iscsi_session")).iter().filter_map(one).collect()
}

/// Made-up sessions for the tests of all parts of the app.
#[doc(hidden)]
pub mod made_up {
    use super::*;

    pub fn session(pc: &Pc, number: usize, target: &Target, disks: &[&str]) {
        let (host, port) = target.portal.rsplit_once(':').unwrap();
        pc.put(&format!("/sys/class/iscsi_session/session{number}/targetname"), format!("{}\n", target.name));
        pc.put(&format!("/sys/class/iscsi_connection/connection{number}:0/persistent_address"), format!("{host}\n"));
        pc.put(&format!("/sys/class/iscsi_connection/connection{number}:0/persistent_port"), format!("{port}\n"));
        let device = pc.path(format!("/sys/devices/session{number}"));
        for (n, disk) in disks.iter().enumerate() {
            fs::create_dir_all(device.join(format!("target9:0:0/9:0:0:{n}/block/{disk}"))).unwrap();
        }
        fs::create_dir_all(&device).unwrap();
        let _ = std::os::unix::fs::symlink(&device, pc.path(format!("/sys/class/iscsi_session/session{number}/device")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_addresses() {
        for (text, is) in [
            (" nas ", Some("nas:3260")),
            ("192.168.1.5", Some("192.168.1.5:3260")),
            ("nas.lan:3261", Some("nas.lan:3261")),
            ("fd00::5", Some("[fd00::5]:3260")),
            ("[fd00::5]", Some("[fd00::5]:3260")),
            ("[fd00::5]:99", Some("[fd00::5]:99")),
            ("", None),
            ("-x", None),
            ("a b", None),
            ("nas:0", None),
            ("nas:99999", None),
            ("[nas]:3", None),
            ("nas;x", None),
        ] {
            assert_eq!(address(text).as_deref(), is, "{text}");
        }
        assert!(is_target("iqn.2003-01.org.example:files.1") && is_target("eui.0123456789ABCDEF"));
        assert!(!["iqn.", "--help", "iqn.2003 x", "iqn.2003/../x", ""].into_iter().any(is_target));
    }

    #[test]
    fn what_iscsiadm_lists() {
        let text = "192.168.1.5:3260,1 iqn.2003-01.org.example:files\n192.168.1.5:3260,2 iqn.2003-01.org.example:files\n[fd00::5]:3260,1 iqn.2003-01.org.example:b\niscsiadm: No records found\n";
        let all: Vec<String> = listed(text).into_iter().map(|t| format!("{} {}", t.portal, t.name)).collect();
        assert_eq!(all, ["192.168.1.5:3260 iqn.2003-01.org.example:files", "[fd00::5]:3260 iqn.2003-01.org.example:b"]);
    }

    #[test]
    fn what_is_connected() {
        let top = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(top.path());
        let target = Target { name: "iqn.2003-01.org.example:files".into(), portal: "192.168.1.5:3260".into() };
        made_up::session(&pc, 3, &target, &["sdb", "sdc"]);
        assert_eq!(sessions(&pc), [Session { target, disks: vec!["sdb".into(), "sdc".into()] }]);
    }
}
