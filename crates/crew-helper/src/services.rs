// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Services and programs that don't belong to the user: starting, stopping, and whether they start with the PC. The app asks first, and this has the
//! last word on what holds the system together.

use crew_base::units::{is_usb_guard, is_vital, is_vital_program, never_enable, never_start};
use crew_base::wake::SAVERS;
use crew_base::{ended, names, system, units};
use nix::errno::Errno;
use nix::sys::signal::Signal;

use crate::busy::BEGAN;
use crate::firewall;
use crate::helper::{Helper, Step, WRONG};
use crate::own::Own;
use crate::pattern::{is_name, is_number};

/// Only root can write here.
const ROOM: &str = "/var/lib/tux-crew";
const TURNED_OFF: &str = "turned-off";

impl Helper {
    /// One property of a unit.
    pub fn unit(&self, property: &str, unit: &str) -> String {
        self.ask(&["systemctl", "show", "-p", property, "--value", "--", unit]).word()
    }

    /// Does systemd say yes to this question, such as "is-active"?
    pub fn systemd_says(&self, what: &str, unit: &str) -> bool {
        self.ask(&["systemctl", what, "--quiet", unit]).worked()
    }

    /// Has somebody with rights set up this instance, such as sync@bob.service? systemd makes one up for every name that anybody thinks of, and the
    /// part behind the "@" can be a path into somebody's home that the service then uses.
    fn is_set_up(&self, unit: &str) -> bool {
        if !unit.contains('@') {
            return true;
        }
        const BY: [&str; 4] = ["WantedBy", "RequiredBy", "UpheldBy", "TriggeredBy"];
        let mut cmd = vec!["systemctl", "show", "-p", "ActiveState"];
        BY.iter().for_each(|by| cmd.extend(["-p", by]));
        cmd.extend(["-p", "UnitFileState", "--", unit]);
        let used = |row: &String| {
            row.split_once('=').is_some_and(|(key, value)| match key {
                "ActiveState" => !matches!(value, "" | "inactive"),
                "UnitFileState" => value.starts_with("enabled"),
                _ => !value.is_empty(),
            })
        };
        self.ask(&cmd).lines().iter().any(used) || self.turned_off().iter().any(|one| one == unit)
    }

    /// The instances that were turned off here: systemd then forgets that they have ever been there.
    fn turned_off(&self) -> Vec<String> {
        let text = Own::open(&self.pc, ROOM).and_then(|room| room.read(TURNED_OFF)).unwrap_or_default();
        text.lines().map(String::from).collect()
    }

    fn remember_turned_off(&self, unit: &str) -> std::io::Result<()> {
        let mut all = self.turned_off();
        if !all.iter().any(|one| one == unit) {
            all.push(unit.into());
            let newest = &all[all.len().saturating_sub(200)..];
            Own::made(&self.pc, ROOM)?.put(TURNED_OFF, 0o644, newest.join("\n") + "\n")?;
        }
        Ok(())
    }

    fn vital<T>(&self, what: &str) -> Result<T, i32> {
        self.end(ended::FAILED, format!("Refused: {what} holds the system or a session together."))
    }

    /// Runs a command, and says this if it worked.
    pub fn step_saying(&self, cmd: &[&str], text: impl AsRef<[u8]>) -> Step {
        self.step(cmd)?;
        self.say(text);
        Ok(())
    }
}

/// service <start|stop|restart|kill|enable|disable|log> <unit>, or enable|disable of a timer, which then also counts right away.
pub fn service(h: &mut Helper, words: &[&str]) -> Step {
    let known = |what, unit: &str| match unit.rsplit_once('.') {
        Some((name, "service")) => !name.is_empty() && ["start", "stop", "restart", "kill", "enable", "disable", "log"].contains(&what),
        Some((name, "timer")) => !name.is_empty() && ["enable", "disable"].contains(&what),
        _ => false,
    };
    let (what, unit) = match words {
        [what, unit] if known(*what, unit) && is_name(unit, "", "@_.:\\-", 255) => (*what, *unit),
        _ => return h.end(WRONG, "Refused: that isn't a service."),
    };
    if !system::has_systemd(&h.pc) {
        return h.unsupported();
    }
    if what == "log" {
        let read = h.show(&["journalctl", "-u", unit, "-b", "-q", "--no-pager", "--no-hostname", "-n", "40"]);
        return if read { Ok(()) } else { Err(ended::FAILED) };
    }
    // a service can have other names
    let others = format!("{} {}", h.unit("Id", unit), h.unit("Names", unit));
    for name in std::iter::once(unit).chain(others.split_whitespace()) {
        if is_vital(name) {
            return h.vital(unit);
        }
        if what == "start" && never_start(name) || what == "enable" && never_enable(name) {
            return h.end(ended::FAILED, format!("Refused: {unit} can end the session or open the PC for others."));
        }
        if is_usb_guard(name) {
            return h.end(
                ended::FAILED,
                "Refused: without its rules, USBGuard blocks the keyboard and the mouse as well. The page “USB devices” turns it on and off.",
            );
        }
    }
    if ["start", "enable"].contains(&what)
        && let Some(rival) = std::iter::once(unit).chain(others.split_whitespace()).find_map(|name| firewall::beside(h, name))
    {
        let why = format!(
            "Refused: {rival} is at work or turned on for the start of the PC, and two firewalls get in each other's way. Turn that one off first."
        );
        return h.end(ended::FAILED, why);
    }
    // the note about what was turned off here must not take in a name that nobody has set up
    if ["start", "enable", "disable"].contains(&what) && !h.is_set_up(unit) {
        return h.end(ended::FAILED, format!("Refused: nothing on this PC uses {unit}."));
    }
    match what {
        "start" => return h.step(&["systemctl", "start", "--no-block", "--", unit]), // one that works for hours must not block the helper
        "enable" | "disable" => {
            // systemd forgets a unit file that is a link, and can only put back what the file itself says
            let file = h.unit("FragmentPath", unit);
            let is_link = h.pc.path(&file).is_symlink();
            let says_when = || h.pc.read(&file).is_some_and(|text| text.lines().any(|line| line.starts_with("[Install]")));
            if file.is_empty() || is_link || !says_when() {
                return h.end(ended::FAILED, "Refused: there would be no way back.");
            }
            if what == "disable" && unit.contains('@') && h.remember_turned_off(unit).is_err() {
                return h.end(ended::FAILED, "Refused: there would be no way back.");
            }
            if unit.ends_with(".timer") {
                h.step(&["systemctl", what, "--now", "--", unit])?;
            } else {
                h.step(&["systemctl", what, "--", unit])?;
            }
            // systemd says yes and leaves a link of the package itself where it is
            let by = if what == "disable" { h.unit("WantedBy", unit) } else { String::new() };
            return match by.split_whitespace().find(|name| name.ends_with(".target")) {
                Some(by) => h.end(ended::FAILED, format!("The system brings {unit} along as a part of {by}, so it starts again with the PC.")),
                None => Ok(()),
            };
        }
        _ => {}
    }
    if !units::at_work(&h.unit("ActiveState", unit)) {
        return h.end(ended::FAILED, format!("{unit} isn't running any more."));
    }
    if what == "restart" {
        return h.step_saying(&["systemctl", "restart", "--no-block", "--", unit], format!("{unit} is restarted."));
    }
    if what == "kill" {
        let mut ask = |words: &[&str]| h.ask(&[&["systemctl"], words].concat()).word();
        if !units::force_stop(unit, &mut ask, &|seconds| h.pc.sleep(seconds)) {
            return h.end(ended::FAILED, format!("{unit} is still there. The kernel can't end a program while it waits for a disk or a driver."));
        }
        h.say(format!("{unit} was stopped."));
        return Ok(());
    }
    h.step_saying(&["systemctl", "stop", "--", unit], format!("{unit} was stopped."))
}

/// nvidia-sleep: turns on what saves the memory of an NVIDIA card while the PC sleeps.
pub fn graphics(h: &mut Helper, _: &[&str]) -> Step {
    let there: Vec<&str> = SAVERS.into_iter().filter(|unit| h.unit("LoadState", unit) == "loaded").collect();
    if there.is_empty() {
        return h.end(ended::FAILED, "Refused: the driver of NVIDIA has no services for sleep here.");
    }
    there.into_iter().try_for_each(|unit| service(h, &["enable", unit]))
}

/// A signal for exactly the process that was looked at: its number can belong to another one a moment later. still: asks again whether it is the
/// same.
fn send(pid: i32, signal: Signal, still: &dyn Fn() -> bool) -> Result<(), Errno> {
    #[cfg(test)]
    assert!(is_our_child(pid), "a test must never end anything but what it has started itself");
    // SAFETY: only calls of the kernel with numbers. The file that the first one opens is closed at the end
    unsafe {
        let door = libc::syscall(libc::SYS_pidfd_open, pid, 0) as i32;
        if door < 0 {
            return match Errno::last() {
                Errno::ENOSYS if still() => Errno::result(libc::kill(pid, signal as i32)).map(drop),
                Errno::ENOSYS => Err(Errno::ESRCH),
                e => Err(e),
            };
        }
        let done = if still() {
            Errno::result(libc::syscall(libc::SYS_pidfd_send_signal, door, signal as i32, std::ptr::null::<libc::siginfo_t>(), 0)).map(drop)
        } else {
            Err(Errno::ESRCH)
        };
        libc::close(door);
        done
    }
}

#[cfg(test)]
fn is_our_child(pid: i32) -> bool {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    stat.rsplit_once(") ").and_then(|(_, rest)| rest.split(' ').nth(1)?.parse().ok()) == Some(std::process::id())
}

/// process <TERM|KILL> <pid> <when it started, in ticks>: the time makes sure that it is still the same process.
pub fn process(h: &mut Helper, words: &[&str]) -> Step {
    let parts = || {
        let [signal, pid, began] = words else { return None };
        let signal = match *signal {
            "TERM" => Signal::SIGTERM,
            "KILL" => Signal::SIGKILL,
            _ => return None,
        };
        let pid = Some(*pid).filter(|pid| is_number(pid, 10) && !pid.starts_with('0'))?.parse::<i32>().ok()?;
        is_number(began, 20).then_some((signal, pid, *began))
    };
    let Some((signal, pid, began)) = parts() else { return h.end(WRONG, "Refused: that isn't a process.") };
    let process = h.process(pid);
    let is_it = |rest: &[String]| rest.get(BEGAN).is_some_and(|at| at == began);
    let Some((name, rest)) = process.stat().filter(|(_, rest)| is_it(rest)) else {
        h.say("It has already ended.");
        return Ok(());
    };
    let groups = process.text("cgroup");
    let (unit, _) = units::unit_of(&groups);
    let of_the_kernel = pid <= 2 || rest.get(1).is_some_and(|parent| parent == "2");
    if of_the_kernel || pid == std::process::id() as i32 || is_vital_program(&name) || is_vital(unit) {
        return h.vital(&name.chars().map(|c| if crew_base::text::is_printable(c) { c } else { '?' }).collect::<String>());
    }
    if h.helper_of(pid).is_some() {
        return h.end(ended::FAILED, format!("Refused: this is a step of {}. Use the button next to the live output.", names::NAME));
    }
    match send(pid, signal, &|| process.stat().is_some_and(|(_, rest)| is_it(&rest))) {
        Ok(()) | Err(Errno::ESRCH) => Ok(()),
        Err(_) => h.end(ended::FAILED, "It couldn't be stopped."),
    }
}

pub fn ssh_off(h: &mut Helper, _: &[&str]) -> Step {
    if !system::has_systemd(&h.pc) {
        return h.unsupported();
    }
    let (mut done, mut end) = (vec![], Ok(()));
    // the sockets first, or they start the service again
    for unit in ["sshd.socket", "ssh.socket", "dropbear.socket", "sshd.service", "ssh.service", "dropbear.service"] {
        let id = h.unit("Id", unit); // sshd.service is another name of ssh.service on Debian, and systemd refuses to turn off a name
        if id.is_empty() || done.contains(&id) || !h.ask(&["systemctl", "cat", "--", &id]).worked() {
            continue;
        }
        if !h.run(&["systemctl", "disable", "--now", "--", &id]) {
            end = Err(ended::FAILED);
        }
        if h.systemd_says("is-active", &id) {
            h.say(format!("{id} still runs."));
            end = Err(ended::FAILED);
        }
        done.push(id);
    }
    if done.is_empty() {
        return h.end(ended::FAILED, "No SSH service was found here, so nothing was turned off.");
    }
    if end.is_ok() {
        h.say("The SSH server is off. Connections that are open now stay open.");
    }
    end
}

pub fn network(h: &mut Helper, _: &[&str]) -> Step {
    h.step_saying(&["systemctl", "restart", "NetworkManager"], "NetworkManager restarted.")
}

/// Only the helper service of the app stores. Never in the middle of an installation.
pub fn store_reset(h: &mut Helper, _: &[&str]) -> Step {
    h.alone()?;
    h.step_saying(&["systemctl", "stop", "packagekit.service"], "PackageKit starts fresh when it is needed.")
}

pub fn reset_failed(h: &mut Helper, _: &[&str]) -> Step {
    h.step_saying(&["systemctl", "reset-failed"], "Cleared.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;
    use std::process::{Child, Command};

    /// A process that really runs, and stands in the list of the made-up PC under this name.
    struct Sleeper(Child);
    impl Sleeper {
        fn new(b: &Bench, name: &str) -> Sleeper {
            let child = Command::new("/bin/sleep").arg("60").spawn().unwrap();
            b.process(child.id() as i32, 1, name, "/usr/bin/x", &["x"]);
            Sleeper(child)
        }
        fn runs(&mut self) -> bool {
            self.0.try_wait().unwrap().is_none()
        }
    }
    impl Drop for Sleeper {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn exactly_the_process_that_was_meant() {
        use std::os::unix::process::ExitStatusExt;
        let b = Bench::new();
        let mut h = b.helper();
        let mut p = Sleeper::new(&b, "sleep (1) x");
        let pid = p.0.id();
        assert_eq!((h.act(&format!("process KILL {pid} 501")), b.said()), (Ok(()), "It has already ended.\n".into()));
        assert!(p.runs());
        assert_eq!((h.act(&format!("process TERM {pid} 500")), b.said()), (Ok(()), "".into()));
        assert_eq!(p.0.wait().unwrap().signal(), Some(15));
        let mut p = Sleeper::new(&b, "sleep");
        let pid = p.0.id() as i32;
        assert_eq!(send(pid, Signal::SIGKILL, &|| false), Err(Errno::ESRCH)); // became another one meanwhile
        assert!(p.runs());
    }

    #[test]
    fn processes_that_hold_the_system_together() {
        let b = Bench::new();
        let mut h = b.helper();
        for name in ["systemd", "dbus-broker-lau", "Xorg", "gnome-session-b", "startplasma-way", "(sd-pam)"] {
            let mut p = Sleeper::new(&b, name);
            assert_eq!(h.act(&format!("process KILL {} 500", p.0.id())), Err(ended::FAILED));
            assert_eq!(b.said(), format!("Refused: {name} holds the system or a session together.\n"));
            assert!(p.runs());
        }
        for (unit, stays) in [
            ("/system.slice/sddm.service", true),
            ("/user.slice/user-1000.slice/user@1000.service/app.slice/x.service", false),
            ("/init.scope", true),
        ] {
            let mut p = Sleeper::new(&b, "some\u{1b}thing");
            b.pc.put(&format!("/proc/{}/cgroup", p.0.id()), format!("1:name=systemd:/dbus.service\n0::{unit}\n"));
            assert_eq!(h.act(&format!("process TERM {} 500", p.0.id())).is_err(), stays, "{unit}");
            assert_eq!(b.said().contains("some?thing"), stays);
            std::thread::sleep(std::time::Duration::from_millis(100));
            assert_eq!(p.runs(), stays);
        }
        assert_eq!(h.act("process TERM 1 0"), Ok(())); // not the same one
        assert_eq!(h.act("process TERM 1 500"), Err(ended::FAILED));
        // a service can sort its processes into groups below its own
        for (group, stays) in [("/system.slice/systemd-udevd.service/udev", true), ("/user.slice/user@1000.service/app.slice/app-x.scope", false)] {
            let mut p = Sleeper::new(&b, "thing");
            b.pc.put(&format!("/proc/{}/cgroup", p.0.id()), format!("0::{group}\n"));
            assert_eq!(h.act(&format!("process KILL {} 500", p.0.id())).is_err(), stays, "{group}");
            std::thread::sleep(std::time::Duration::from_millis(100));
            assert_eq!(p.runs(), stays);
        }
        b.process(77, 2, "kworker/0:1", "/x", &[]);
        assert_eq!(h.act("process KILL 77 500"), Err(ended::FAILED));
    }

    #[test]
    fn our_own_steps_are_ended_in_another_way() {
        let b = Bench::new();
        let mut h = b.helper();
        let mut p = Sleeper::new(&b, "dnf5");
        b.process(4000, 1, "helper", "/run/tux-crew.aB3dE6gH1j/helper (deleted)", &["helper"]);
        b.process(p.0.id() as i32, 4000, "dnf5", "/usr/bin/dnf5", &["dnf5"]);
        assert_eq!(h.act(&format!("process TERM {} 500", p.0.id())), Err(ended::FAILED));
        assert!(b.said().contains("this is a step of Tux Crew") && p.runs());
        let old = ["/usr/bin/bash", "/var/lib/linux-janitor/1000/helper.sh", "scheduled", "1000"];
        b.process(4000, 1, "bash", "/usr/bin/bash", &old);
        assert_eq!(h.act(&format!("process TERM {} 500", p.0.id())), Err(ended::FAILED));
        assert!(p.runs());
    }

    #[test]
    fn nonsense_is_refused() {
        let b = Bench::new();
        std::fs::create_dir_all(b.pc.path("/run/systemd/system")).unwrap();
        b.tells(&["systemctl", "journalctl"]);
        let mut h = b.helper();
        for words in [
            "HUP 5 5",
            "KILL -1 5",
            "KILL 5",
            "KILL 5 5;id",
            "KILL $(id) 5",
            "KILL 0 5",
            "KILL 05 5",
            "KILL 99999999999 5",
            "KILL 4294967295 5",
            "TERM 5 5 5",
            "",
        ] {
            assert_eq!(h.act(&format!("process {words}")), Err(WRONG), "{words}");
            assert_eq!(b.said(), "Refused: that isn't a process.\n");
        }
        for words in [
            "stop x.target",
            "stop -x.service",
            "stop x.service y.service",
            "stop ../x.service",
            "stop a/x.service",
            "mask x.service",
            "start x.timer",
            "stop x.timer",
            "enable .timer",
            "stop .service",
            "stop",
            "",
        ] {
            assert_eq!(h.act(&format!("service {words}")), Err(WRONG), "{words}");
            assert_eq!(b.said(), "Refused: that isn't a service.\n");
        }
    }

    /// systemctl: "show" answers with the name, this state and this file, and everything else is told.
    fn systemd(b: &Bench, state: &str, file: &str) {
        std::fs::create_dir_all(b.pc.path("/run/systemd/system")).unwrap();
        b.program(
            "systemctl",
            &format!(
                "case \"$*\" in 'show -p Id '*) echo \"$6\" ;; *ActiveState*) echo {state} ;; *FragmentPath*) echo {file} ;; show*) ;; *) echo \"DID $*\" ;; esac"
            ),
        );
    }

    #[test]
    fn starting_and_the_start_of_the_pc() {
        let b = Bench::new();
        let (real, link, bare) = ("/usr/lib/real", "/etc/link", "/usr/lib/bare");
        b.pc.put(real, "[Unit]\n[Install]\nWantedBy=multi-user.target\n");
        b.pc.put(bare, "[Unit]\n");
        b.link(link, b.pc.path(real));
        let mut h = b.helper();
        for (words, file, did) in [
            ("start cups.service", real, "DID start --no-block -- cups.service\n"),
            ("start dbus.service", real, ""),
            ("start debug-shell.service", real, ""),
            ("start usbguard.service", real, ""),
            ("enable usbguard.service", real, ""),
            ("stop usbguard.service", real, ""),
            ("start usbguard-dbus.service", real, ""),
            ("start systemd-poweroff.service", real, ""),
            ("start my-reboot.service", real, ""),
            ("start nvidia-suspend.service", real, ""),
            ("disable nvidia-suspend.service", real, "DID disable -- nvidia-suspend.service\n"),
            ("enable nvidia-suspend.service", real, "DID enable -- nvidia-suspend.service\n"),
            ("disable debug-shell.service", real, "DID disable -- debug-shell.service\n"),
            ("enable debug-shell.service", real, ""),
            ("enable my-reboot.service", real, ""),
            ("enable cups.service", bare, ""),
            ("enable cups.service", real, "DID enable -- cups.service\n"),
            ("disable cups.service", real, "DID disable -- cups.service\n"),
            ("disable cups.service", link, ""),
            ("disable cups.service", bare, ""),
            ("disable fstrim.timer", real, "DID disable --now -- fstrim.timer\n"),
            ("enable fstrim.timer", real, "DID enable --now -- fstrim.timer\n"),
            ("disable tux-crew-1000.timer", real, ""),
            ("disable systemd-tmpfiles-clean.timer", real, ""),
            ("disable cups.service", "", ""),
            ("disable dbus.service", real, ""),
            ("disable sddm.service", real, ""),
            ("disable tux-crew-1000.service", real, ""),
            ("restart cups.service", real, ""),
        ] {
            systemd(&b, "inactive", file);
            assert_eq!(h.act(&format!("service {words}")).is_ok(), !did.is_empty(), "{words} {file}");
            let said = b.said();
            assert!(if did.is_empty() { !said.contains("DID") && !said.is_empty() } else { said == did }, "{words} {file}: {said}");
        }
    }

    #[test]
    fn what_nvidia_needs_for_sleep() {
        let b = Bench::new();
        let real = "/usr/lib/real";
        b.pc.put(real, "[Unit]\n[Install]\nWantedBy=systemd-suspend.service\n");
        std::fs::create_dir_all(b.pc.path("/run/systemd/system")).unwrap();
        let answers = |there: &str| {
            format!(
                "case \"$*\" in *LoadState*{there}*) echo loaded ;; *LoadState*) echo not-found ;; *FragmentPath*) echo {real} ;; show*) ;; *) echo \"DID $*\" ;; esac"
            )
        };
        let mut h = b.helper();
        b.program("systemctl", &answers("nothing"));
        assert!(h.act("nvidia-sleep").is_err());
        b.said();
        b.program("systemctl", &answers("nvidia-"));
        assert_eq!(h.act("nvidia-sleep"), Ok(()));
        assert_eq!(b.said(), "DID enable -- nvidia-suspend.service\nDID enable -- nvidia-hibernate.service\nDID enable -- nvidia-resume.service\n");
    }

    /// One of them can empty the rules of the other.
    #[test]
    fn never_a_second_firewall() {
        let b = Bench::new();
        let real = "/usr/lib/real";
        b.pc.put(real, "[Install]\nWantedBy=multi-user.target\n");
        b.program("ufw", "echo 'Status: active'");
        // which one runs or comes with the PC
        let is = |unit: &str| {
            systemd(&b, "inactive", real);
            let script = format!(
                "case \"$*\" in *is-*{unit}*) ;; *is-*) exit 3 ;; 'show -p Id '*) echo \"$6\" ;; *ActiveState*) echo inactive ;; *FragmentPath*) echo {real} ;; \
                 show*) ;; *) echo \"DID $*\" ;; esac"
            );
            b.program("systemctl", &script);
        };
        is("nothing");
        b.pc.put("/etc/ufw/ufw.conf", "ENABLED=yes\n");
        let mut h = b.helper();
        for unit in ["nftables", "firewalld", "shorewall", "iptables"] {
            for what in ["start", "enable"] {
                assert_eq!(h.act(&format!("service {what} {unit}.service")), Err(ended::FAILED), "{what} {unit}");
                let said = b.said();
                assert!(said.starts_with("Refused: ufw is at work or turned on") && !said.contains("DID"), "{said}");
            }
        }
        for words in ["start ufw.service", "enable ufw.service", "start cups.service", "disable nftables.service"] {
            assert_eq!(h.act(&format!("service {words}")), Ok(()), "{words}");
        }
        b.said();
        b.pc.put("/etc/ufw/ufw.conf", "ENABLED=no\n");
        b.program("ufw", "echo 'Status: inactive'");
        assert_eq!(h.act("service start nftables.service"), Ok(()));
        b.said();
        // rules that somebody has loaded by hand block as well as those of a service
        b.program("iptables-restore", "true");
        b.program("iptables-save", "printf '*filter\\n:INPUT DROP [0:0]\\n:FORWARD ACCEPT [0:0]\\n:OUTPUT ACCEPT [0:0]\\nCOMMIT\\n'");
        assert_eq!(h.act("service start firewalld.service"), Err(ended::FAILED));
        assert!(b.said().starts_with("Refused: iptables is at work"));
        assert_eq!(h.act("service start iptables.service"), Ok(()));
        b.program("iptables-save", "true");
        b.said();
        // a PC of Docker's has such a policy, too, and no firewall
        let docker =
            "*filter\\n:INPUT ACCEPT [0:0]\\n:FORWARD DROP [0:0]\\n:OUTPUT ACCEPT [0:0]\\n:DOCKER - [0:0]\\n-A FORWARD -j DOCKER\\nCOMMIT\\n";
        b.program("iptables-save", &format!("printf '%b' '{docker}'"));
        assert_eq!(h.act("service start firewalld.service"), Ok(()));
        b.said();
        // starting nftables could also take them away
        b.program(
            "nft",
            "printf 'table inet mine { # handle 1\\n\\tchain input { # handle 1\\n\\t\\ttype filter hook input priority filter; policy drop;\\n\\t}\\n}\\n'",
        );
        for unit in ["firewalld", "nftables"] {
            assert_eq!(h.act(&format!("service start {unit}.service")), Err(ended::FAILED));
            assert!(b.said().starts_with("Refused: the table inet mine of nftables is at work"));
        }
        b.program("nft", "true");
        is("firewalld");
        assert_eq!(h.act("service start nftables.service"), Err(ended::FAILED));
        assert!(b.said().starts_with("Refused: firewalld is at work"));
        assert_eq!(h.act("service start firewalld.service"), Ok(()));
    }

    /// A package can bring the link that starts a timer, and systemd leaves that where it is.
    #[test]
    fn what_starts_again_all_the_same() {
        let b = Bench::new();
        b.pc.put("/usr/lib/real", "[Unit]\n[Install]\nWantedBy=timers.target\n");
        std::fs::create_dir_all(b.pc.path("/run/systemd/system")).unwrap();
        b.program(
            "systemctl",
            "case \"$*\" in *FragmentPath*) echo /usr/lib/real ;; *WantedBy*) echo timers.target ;; show*) ;; *) echo \"DID $*\" ;; esac",
        );
        let mut h = b.helper();
        assert_eq!(h.act("service disable man-db.timer"), Err(ended::FAILED));
        let words = "The system brings man-db.timer along as a part of timers.target, so it starts again with the PC.\n";
        assert_eq!(b.said(), format!("DID disable --now -- man-db.timer\n{words}"));
        assert_eq!(h.act("service enable man-db.timer"), Ok(()));
    }

    /// foo@bar.service: systemd makes one up for every name that somebody thinks of, and the name can be a path that the service then uses.
    #[test]
    fn only_instances_that_somebody_with_rights_made() {
        let b = Bench::new();
        let real = "/usr/lib/sync@.service";
        b.pc.put(real, "[Unit]\n[Install]\nWantedBy=multi-user.target\n");
        std::fs::create_dir_all(b.pc.path("/run/systemd/system")).unwrap();
        std::fs::create_dir_all(b.pc.path("/var/lib")).unwrap();
        let bench = |state: &str, wanted: &str| {
            b.program(
                "systemctl",
                &format!(
                    "case \"$*\" in 'show -p Id '*) echo \"$6\" ;; 'show -p ActiveState -p'*) printf 'ActiveState={state}\\nWantedBy={wanted}\\nTriggeredBy=\\n' ;; \
                     *ActiveState*) echo {state} ;; *FragmentPath*) echo {real} ;; show*) ;; *) echo \"DID $*\" ;; esac"
                ),
            );
        };
        let mut h = b.helper();
        let unit = "sync@-home-alex-evil.service";
        for what in ["start", "enable", "disable"] {
            bench("inactive", "");
            b.said();
            assert_eq!(h.act(&format!("service {what} {unit}")), Err(ended::FAILED));
            assert_eq!(b.said(), format!("Refused: nothing on this PC uses {unit}.\n"));
            for (state, wanted) in [("failed", ""), ("active", ""), ("inactive", "multi-user.target")] {
                bench(state, wanted);
                assert_eq!(h.act(&format!("service {what} {unit}")), Ok(()), "{what} {state} {wanted}");
            }
        }
        // what was turned off here can be turned on again, also after the next start of the PC
        b.said();
        bench("active", "multi-user.target");
        assert_eq!(h.act("service disable sync@bob.service"), Ok(()));
        bench("inactive", "");
        assert_eq!(b.helper().act("service enable sync@bob.service"), Ok(()));
        assert_eq!(b.said(), "DID disable -- sync@bob.service\nDID enable -- sync@bob.service\n");
        assert_eq!(h.act("service enable sync@ann.service"), Err(ended::FAILED));
        // but not when somebody else could have written that down
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(b.pc.path("/var/lib/tux-crew/turned-off"), PermissionsExt::from_mode(0o666)).unwrap();
        assert_eq!(h.act("service enable sync@bob.service"), Err(ended::FAILED));
    }

    #[test]
    fn stopping() {
        let b = Bench::new();
        let mut h = b.helper();
        systemd(&b, "active", "");
        for (what, did) in [
            ("restart", "DID restart --no-block -- cups.service\ncups.service is restarted.\n"),
            ("stop", "DID stop -- cups.service\ncups.service was stopped.\n"),
        ] {
            assert_eq!((h.act(&format!("service {what} cups.service")), b.said()), (Ok(()), did.into()));
        }
        // at once: first systemd hears that it should stay stopped, or it starts it again
        let file = b.pc.path("/asked");
        let log = file.display();
        let state = format!("if /bin/grep -q '^kill' {log}; then echo inactive; else echo active; fi");
        b.program("systemctl", &format!("case \"$*\" in *ActiveState*) {state} ;; show*) ;; *) echo \"$*\" >>{log} ;; esac"));
        assert_eq!((h.act("service kill cups.service"), b.said()), (Ok(()), "cups.service was stopped.\n".into()));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "stop --no-block -- cups.service\nkill --signal=KILL -- cups.service\nreset-failed -- cups.service\n"
        );
        systemd(&b, "active", "");
        h.pc = h.pc.clone().with_clock(&crew_base::pc::Clock::default());
        assert_eq!(h.act("service kill cups.service"), Err(ended::FAILED));
        assert!(b.said().starts_with("cups.service is still there."));
        // another name of something that must run
        b.program("systemctl", "case \"$*\" in *Names*) echo a.service display-manager.service ;; show*) ;; *) echo DID ;; esac");
        assert_eq!(h.act("service stop a.service"), Err(ended::FAILED));
        assert_eq!(b.said(), "Refused: a.service holds the system or a session together.\n");
    }

    #[test]
    fn the_log_is_only_read() {
        let b = Bench::new();
        systemd(&b, "active", "");
        b.tells(&["journalctl"]);
        let mut h = b.helper();
        assert_eq!(h.act("service log dbus.service"), Ok(()));
        assert_eq!(b.said(), "RAN journalctl -u dbus.service -b -q --no-pager --no-hostname -n 40\n");
    }

    #[test]
    fn the_ssh_server() {
        let b = Bench::new();
        let mut h = b.helper();
        assert_eq!(h.act("ssh-off"), Err(ended::MISSING));
        b.said();
        std::fs::create_dir_all(b.pc.path("/run/systemd/system")).unwrap();
        let systemctl = |still: i32| {
            b.program(
                "systemctl",
                &format!(
                    "case \"$*\" in 'show -p Id '*) case \"$6\" in sshd.service) echo ssh.service ;; *) echo \"$6\" ;; esac ;;\n\
                     cat*) case \"$3\" in ssh.*) ;; *) exit 1 ;; esac ;; is-active*) exit {still} ;; *) echo \"DID $*\" ;; esac"
                ),
            )
        };
        systemctl(3);
        assert_eq!(h.act("ssh-off"), Ok(()));
        let end = "The SSH server is off. Connections that are open now stay open.\n";
        assert_eq!(b.said(), format!("DID disable --now -- ssh.socket\nDID disable --now -- ssh.service\n{end}"));
        systemctl(0);
        assert_eq!(h.act("ssh-off"), Err(ended::FAILED));
        assert!(b.said().ends_with("ssh.service still runs.\n"));
    }

    #[test]
    fn small_ones() {
        let b = Bench::new();
        let mut h = b.helper();
        b.tells(&["systemctl"]);
        for (line, said) in [
            ("network", "RAN systemctl restart NetworkManager\nNetworkManager restarted.\n"),
            ("store-reset", "RAN systemctl stop packagekit.service\nPackageKit starts fresh when it is needed.\n"),
            ("reset-failed", "RAN systemctl reset-failed\nCleared.\n"),
        ] {
            assert_eq!((h.act(line), b.said()), (Ok(()), said.into()));
        }
        b.program("systemctl", "exit 5");
        for line in ["network", "store-reset", "reset-failed"] {
            assert_eq!((h.act(line), b.said()), (Err(ended::FAILED), "".into()));
        }
        b.process(300, 1, "dnf5", "/usr/bin/dnf5", &["dnf5", "upgrade"]);
        assert_eq!(h.act("store-reset"), Err(ended::BUSY));
    }
}
