// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The log of the kernel's audit: who signs in, who gets more rights, and who changes the files that it is told to watch.

/// The state of the audit, what it watches, and what the last days had.
pub const LOOK: &str = "look-audit";
/// audit set <name of a set> <on or off> | audit path <path in base64> <changes, all or off> | audit nothing
pub const ACTION: &str = "audit";

pub const FOLDER: &str = "/etc/audit/rules.d";
/// They are read in the order of their names, so this one comes after those of the system.
pub const FILE: &str = "tux-crew.rules";

/// The names that this app gives to its rules begin with this. The log then has them with each event.
pub const KEY: &str = "tux-crew-";
/// The name for what the user picked.
pub const OWN: &str = "own";

pub struct Set {
    pub name: &'static str,
    /// Files and folders. Whoever changes them is written down.
    pub paths: &'static [&'static str],
    /// What programs ask the kernel for. Only counts for people, not for services.
    pub calls: &'static [&'static str],
}

pub const SETS: [Set; 5] = [
    Set { name: "accounts", paths: &["/etc/passwd", "/etc/shadow", "/etc/group", "/etc/gshadow"], calls: &[] },
    Set { name: "admin", paths: &["/etc/sudoers", "/etc/sudoers.d", "/etc/doas.conf", "/etc/polkit-1"], calls: &[] },
    Set { name: "signin", paths: &["/etc/ssh", "/etc/pam.d", "/etc/security", "/etc/login.defs"], calls: &[] },
    Set {
        name: "start",
        paths: &[
            "/etc/systemd/system",
            "/etc/crontab",
            "/etc/cron.d",
            "/etc/cron.hourly",
            "/etc/cron.daily",
            "/etc/cron.weekly",
            "/etc/cron.monthly",
            "/var/spool/cron",
            "/etc/init.d",
            "/etc/rc.local",
            "/etc/profile",
            "/etc/profile.d",
            "/etc/xdg/autostart",
            "/etc/ld.so.preload",
        ],
        calls: &[],
    },
    Set { name: "modules", paths: &[], calls: &["init_module", "finit_module", "delete_module"] },
];

/// Can the audit watch it? A rule is one line of words. What changes all the time, and the log itself, would only fill the log.
pub fn can_watch(path: &str) -> bool {
    let sound = path.starts_with('/') && path.len() <= 1000 && path.chars().all(|c| !c.is_whitespace() && !c.is_control() && !"\\\"'".contains(c));
    // the tools of the audit take these for the comparison itself
    let compares = ["!=", "<=", ">=", "&="].iter().any(|word| path.contains(word));
    let below = |top: &str| path.strip_prefix(top).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    sound
        && !compares
        && !path.contains("//")
        && !["/proc", "/sys", "/dev", "/run", "/var/log"].iter().any(|top| below(top))
        && !["", "/var", "/usr", "/home"].contains(&path.trim_end_matches('/'))
        && !path.split('/').any(|part| part == "." || part == "..")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_can_be_watched() {
        assert!(["/etc/hosts", "/home/alex/keys", "/home/alex/", "/srv/a,b", "/srv/a=b", "/devices"].iter().all(|path| can_watch(path)));
        let wrong = [
            "",
            "/",
            "etc",
            "/home",
            "/usr/",
            "/proc/1",
            "/var/log/audit",
            "/a b",
            "/a\nb",
            "/a\\b",
            "/etc/../proc",
            "/dev",
            "/.",
            "//usr",
            "/home/.",
            "/srv/a!=b",
        ];
        assert!(!wrong.iter().any(|path| can_watch(path)));
        assert!(SETS.iter().flat_map(|set| set.paths).all(|path| can_watch(path)));
    }
}
