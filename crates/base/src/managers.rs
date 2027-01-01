// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Programs that install, update and remove packages, by the names of their processes. The app and its helper have to mean the same ones.

use crate::pc::Pc;

/// Everything that they are started for changes something, except for what `only_looks` knows.
const MANAGERS: [&str; 15] = [
    "dnf",
    "dnf5",
    "dnf-3",
    "yum",
    "microdnf",
    "apt",
    "apt-get",
    "aptitude",
    "dpkg",
    "pacman",
    "zypper",
    "Zypp-main",
    "rpm",
    "unattended-upgrade",
    "rpm-ostree",
];
/// These work for a software center. They run all the time, and are only at work while they hold a lock.
const SERVICES: [&str; 2] = ["packagekitd", "dnf5daemon-server"];

/// Is it one of these? Linux only keeps 15 letters of a name, and not every program says the rest.
pub fn one_of(names: &[&str], name: &str) -> bool {
    names.iter().any(|n| *n == name || n.get(..15) == Some(name))
}

pub fn is_manager(name: &str) -> bool {
    one_of(&MANAGERS, name)
}

pub fn is_service(name: &str) -> bool {
    one_of(&SERVICES, name)
}

/// It asks for something, or waits for the PC to be turned off.
pub fn only_looks(name: &str, args: &[String]) -> bool {
    let says = |wanted: &[&str]| args.iter().skip(1).any(|arg| wanted.iter().any(|w| arg.starts_with(w)));
    match name {
        "rpm" => says(&["-q", "-V", "--query"]),
        _ if one_of(&["unattended-upgrade"], name) => args.iter().any(|arg| arg.contains("shutdown")),
        _ => false,
    }
}

/// A lock that keeps others out. Every account can read who has one.
pub fn holds_a_lock(pc: &Pc, pid: i32) -> bool {
    let pid = pid.to_string();
    let row = |row: &str| {
        let words: Vec<&str> = row.split_whitespace().collect();
        words.get(3) == Some(&"WRITE") && words.get(4) == Some(&&pid[..])
    };
    pc.read("/proc/locks").unwrap_or_default().lines().any(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_linux_has_cut() {
        assert!(is_manager("unattended-upgr") && is_manager("unattended-upgrade") && is_manager("Zypp-main") && !is_manager("unattended"));
        assert!(is_service("dnf5daemon-serv") && is_service("dnf5daemon-server") && is_service("packagekitd") && !is_service("dnf5"));
    }

    #[test]
    fn what_only_looks() {
        let looks = |name: &str, args: &str| only_looks(name, &args.split(' ').map(String::from).collect::<Vec<_>>());
        assert!(
            looks("rpm", "rpm -qa") && looks("rpm", "rpm --root /x -V bash") && !looks("rpm", "rpm -U x-q.rpm") && !looks("dnf", "dnf -q upgrade")
        );
        assert!(looks("unattended-upgr", "/usr/bin/python3 /usr/share/unattended-upgrades/unattended-upgrade-shutdown --wait-for-signal"));
        assert!(!looks("unattended-upgr", "/usr/bin/python3 /usr/bin/unattended-upgrade"));
    }
}
