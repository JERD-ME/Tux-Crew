// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Which units and programs hold the system together, and ending a service of systemd at once. For the app with the user's own ones and for the admin
//! helper, which has the last word, with those of the system.

use crate::names;

/// Services that load firewall rules of their own.
pub const OWN_RULES: [&str; 4] = [SHOREWALL, "iptables", "ip6tables", "netfilter-persistent"];
/// This one makes its rules out of files that only it understands.
pub const SHOREWALL: &str = "shorewall";

/// Seconds between two looks, and how often.
const PAUSE: f64 = 0.25;
const TIMES: usize = 40;

/// It has something that runs, or is about to.
pub fn at_work(state: &str) -> bool {
    matches!(state.trim(), "active" | "activating" | "reloading" | "deactivating" | "refreshing")
}

/// ask: runs systemctl with these words and gives its answer, or nothing when there is none. True: it has ended, and systemd leaves it at that.
pub fn force_stop(unit: &str, ask: &mut dyn FnMut(&[&str]) -> String, sleep: &dyn Fn(f64)) -> bool {
    // systemd has to know first that it should stay stopped: it starts many services again as soon as they end by themselves
    ask(&["stop", "--no-block", "--", unit]);
    let mut silent = 0;
    for _ in 0..TIMES {
        ask(&["kill", "--signal=KILL", "--", unit]); // more than once: a command of its own for the end can start after the first time
        sleep(PAUSE);
        let state = ask(&["show", "-p", "ActiveState", "--value", "--", unit]);
        if state.trim().is_empty() {
            silent += 1;
            if silent == 3 {
                break; // systemd doesn't answer, so nobody knows
            }
        } else if !at_work(&state) {
            ask(&["reset-failed", "--", unit]); // it would be listed as failed, although somebody wanted this
            return true;
        }
    }
    false
}

/// The unit in the text of /proc/<pid>/cgroup, and whether it belongs to the user's own systemd.
///
/// As systemd does it: only slices can be above a unit. What stands further below, or below something else, is a name from inside of a container,
/// and there can be a service with the same name out here.
pub fn unit_of(cgroup: &str) -> (&str, bool) {
    let group = |kind: &str| cgroup.lines().find_map(|line| line.strip_prefix(kind)).filter(|path| *path != "/");
    // the old cgroups: any number can stand in front
    let old = || cgroup.lines().find_map(|line| line.split_once(":name=systemd:")).map(|(_, path)| path).filter(|path| *path != "/");
    let path = group("0::").or_else(old).unwrap_or_default();
    let first = |path: &'_ str| -> Option<(usize, usize)> {
        let mut at = 0;
        for part in path.split('/') {
            let is = |end: &str| part.len() > end.len() && part.ends_with(end);
            if is(".service") || is(".scope") {
                return Some((at, at + part.len()));
            }
            if !part.is_empty() && !is(".slice") {
                return None;
            }
            at += part.len() + 1;
        }
        None
    };
    let Some((start, end)) = first(path) else { return ("", false) };
    let unit = &path[start..end];
    if !(unit.starts_with("user@") && path.starts_with("/user.slice/")) {
        return (unit, false);
    }
    let below = path[end..].trim_start_matches('/');
    first(below).map_or((unit, false), |(start, end)| (&below[start..end], true))
}

/// Units that hold the system or a session together.
pub fn is_vital(unit: &str) -> bool {
    const SERVICES: [&str; 14] = [
        "dbus",
        "dbus-broker",
        "polkit",
        "display-manager",
        "sddm",
        "gdm",
        "gdm3",
        "lightdm",
        "plasmalogin",
        "greetd",
        "ly",
        "lxdm",
        "emergency",
        "rescue",
    ];
    const EACH: [&str; 5] = ["user", "user-runtime-dir", "getty", "autovt", "ly"];
    match unit {
        "systemd-resolved.service" | "systemd-timesyncd.service" => false,
        "init.scope" => true,
        _ if unit.starts_with("systemd-nspawn@") => false, // a container
        _ => {
            unit.strip_suffix(".service").is_some_and(|name| SERVICES.contains(&name))
                || unit.split_once('@').is_some_and(|(name, _)| EACH.contains(&name))
                || ["systemd", names::ID, names::OTHER_ID].iter().any(|first| unit.strip_prefix(first).is_some_and(|rest| rest.starts_with('-')))
        }
    }
}

/// Programs that do the same, also where there is no systemd.
#[rustfmt::skip]
const VITAL: [&str; 63] = [
    "systemd", "init", "(sd-pam)", "dbus-daemon", "dbus-broker", "dbus-broker-launch", "polkitd", "login", "Xorg", "X", "startplasma-wayland",
    "startplasma-x11", "plasma_session", "ksmserver", "gnome-session-binary", "gnome-session-service", "gnome-session-init-worker",
    "cinnamon-session", "cinnamon-session-binary", "xfce4-session", "mate-session", "lxqt-session", "lxsession", "budgie-session",
    "budgie-session-binary", "cosmic-session", "sddm", "sddm-helper", "gdm", "gdm-session-worker", "gdm-wayland-session", "gdm-x-session", "lightdm",
    "greetd", "elogind", "elogind-daemon", "seatd", "udevd", "eudevd", "systemd-udevd", "systemd-logind", "runit", "runsvdir", "runsv", "s6-svscan",
    "s6-supervise", "supervise-daemon", "dinit", "openrc-init", "x-session-manager", "plasmalogin", "plasmalogin-helper", "lxdm-binary",
    "lxdm-session", "ly", "slim", "xdm", "xinit", "startx", "gdm3", "startdde", "dde-session", "ukui-session",
];

/// Linux only keeps 15 letters of a name, and not every program says the rest.
pub fn is_vital_program(name: &str) -> bool {
    VITAL.iter().any(|vital| *vital == name || vital.get(..15) == Some(name))
}

/// These turn the PC off, restart it, put it to sleep, or open a root shell.
pub fn never_start(unit: &str) -> bool {
    const ANYWHERE: [&str; 13] = [
        "poweroff",
        "reboot",
        "halt",
        "shutdown",
        "kexec",
        "suspend",
        "hibernat",
        "sleep",
        "resume",
        "offline-update",
        "offline-transaction",
        "system-upgrade",
        "autorelabel",
    ];
    const FIRST: [&str; 7] = ["initrd-", "plymouth", "debug-shell", "console-shell", "emergency", "rescue", "systemd-exit"];
    ANYWHERE.iter().any(|word| unit.contains(word)) || FIRST.iter().any(|word| unit.starts_with(word))
}

/// These would do that at each start of the PC. The others only come when it goes to sleep or takes an update, such as those of a graphics driver, and
/// a timer waits for the time that somebody has set.
pub fn never_enable(unit: &str) -> bool {
    let ends = ["poweroff", "reboot", "halt", "kexec"].iter().any(|word| unit.contains(word));
    let opens = ["initrd-", "debug-shell", "console-shell", "emergency", "rescue", "systemd-exit"].iter().any(|word| unit.starts_with(word));
    (ends || opens) && !unit.ends_with(".timer")
}

/// USBGuard blocks all that no rule allows, the keyboard as well, and what it blocked stays so when it ends. So it is only turned on and off where that
/// is taken care of.
pub fn is_usb_guard(unit: &str) -> bool {
    ["usbguard.service", "usbguard-dbus.service"].contains(&unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What only comes when the PC goes to sleep or takes an update can start with the PC.
    #[test]
    fn what_never_starts_with_the_pc() {
        for unit in
            ["debug-shell.service", "emergency.service", "my-reboot.service", "systemd-poweroff.service", "kexec-load.service", "initrd-x.service"]
        {
            assert!(never_enable(unit) && never_start(unit), "{unit}");
        }
        for unit in
            ["nvidia-suspend.service", "nvidia-resume.service", "nvidia-hibernate.service", "tlp-sleep.service", "fwupd-offline-update.service"]
        {
            assert!(!never_enable(unit) && never_start(unit), "{unit}");
        }
    }

    #[test]
    fn the_unit_of_a_process() {
        let mine = |rest: &str| format!("0::/user.slice/user-1000.slice/user@1000.service/{rest}\n");
        for (text, wanted) in [
            (mine("app.slice/app-org.kde.konsole-4711.scope"), ("app-org.kde.konsole-4711.scope", true)),
            (mine("session.slice/plasma-plasmashell.service"), ("plasma-plasmashell.service", true)),
            (mine("app.slice/app-org.gnome.Terminal.slice/vte-spawn-1.scope"), ("vte-spawn-1.scope", true)),
            (mine("init.scope"), ("init.scope", true)),
            ("0::/system.slice/cups.service\n".into(), ("cups.service", false)),
            ("0::/user.slice/user-1000.slice/session-3.scope\n".into(), ("session-3.scope", false)),
            ("0::/init.scope\n".into(), ("init.scope", false)),
            ("0::/\n".into(), ("", false)),
            (String::new(), ("", false)),
            ("12:cpu:/x\n1:name=systemd:/system.slice/sshd.service\n".into(), ("sshd.service", false)),
            // a service can sort its processes into groups below its own
            ("0::/system.slice/docker.service/x\n".into(), ("docker.service", false)),
            // containers with a systemd of their own
            ("0::/lxc.payload.c1/system.slice/cron.service\n".into(), ("", false)),
            ("0::/lxc.payload.c1/user.slice/user-1000.slice/user@1000.service/app.slice/x.service\n".into(), ("", false)),
            ("0::/machine.slice/systemd-nspawn@deb.service/payload/system.slice/cron.service\n".into(), ("systemd-nspawn@deb.service", false)),
            ("0::/system.slice/docker-01.scope/system.slice/containerd.service\n".into(), ("docker-01.scope", false)),
            (mine("user.slice/libpod-01.scope/container/system.slice/cron.service"), ("libpod-01.scope", true)),
        ] {
            assert_eq!(unit_of(&text), wanted, "{text}");
        }
    }

    #[test]
    fn what_must_run() {
        for unit in [
            "dbus.service",
            "systemd-logind.service",
            "systemd-udevd.service",
            "user@1000.service",
            "getty@tty1.service",
            "sddm.service",
            "ly.service",
            "ly@tty1.service",
            "emergency.service",
            "init.scope",
            "tux-crew-1000.service",
            "tux-crew-window-5.scope",
            "linux-janitor-1000.service",
            "linux-janitor-x.timer",
        ] {
            assert!(is_vital(unit), "{unit}");
        }
        for unit in [
            "cups.service",
            "systemd-resolved.service",
            "systemd-timesyncd.service",
            "systemd-nspawn@deb.service",
            "",
            "dbus",
            "users.service",
            "tux-crew.service",
            "my-user@1.service",
        ] {
            assert!(!is_vital(unit), "{unit}");
        }
        for name in [
            "gdm-wayland-ses",
            "gdm-wayland-session",
            "gdm-x-session",
            "elogind-daemon",
            "seatd",
            "runsvdir",
            "(sd-pam)",
            "Xorg",
            "x-session-manag",
            "plasmalogin-hel",
            "startdde",
            "dde-session",
            "ukui-session",
            "gdm3",
        ] {
            assert!(is_vital_program(name), "{name}");
        }
        assert!(!is_vital_program("gdm-way") && !is_vital_program("firefox") && !is_vital_program(""));
    }

    /// needs: how many times it has to be killed.
    fn systemd(needs: usize) -> (bool, Vec<String>) {
        let (mut asked, mut stops, mut killed) = (vec![], false, 0);
        let ended = force_stop(
            "x.service",
            &mut |words| {
                asked.push(words.join(" "));
                match words[0] {
                    "stop" => stops = true,
                    // like one with Restart=always: it only stays away if it was stopped before
                    "kill" if stops => killed += 1,
                    "show" => return if killed >= needs { "inactive\n" } else { "deactivating\n" }.into(),
                    _ => {}
                }
                String::new()
            },
            &|_| {},
        );
        (ended, asked)
    }

    #[test]
    fn no_answer_is_no_success() {
        let mut asked = 0;
        assert!(!force_stop(
            "x.service",
            &mut |_| {
                asked += 1;
                String::new()
            },
            &|_| {}
        ));
        assert!(asked < 10, "{asked}");
    }

    #[test]
    fn it_stays_stopped() {
        let (ended, asked) = systemd(1);
        assert!(ended);
        let show = "show -p ActiveState --value -- x.service";
        assert_eq!(asked, ["stop --no-block -- x.service", "kill --signal=KILL -- x.service", show, "reset-failed -- x.service"]);
        let (ended, asked) = systemd(3);
        assert!(ended && asked.iter().filter(|a| a.starts_with("kill")).count() == 3);
    }

    #[test]
    fn one_that_nothing_can_end() {
        let (ended, asked) = systemd(usize::MAX);
        assert!(!ended && !asked.iter().any(|a| a.starts_with("reset")));
    }
}
