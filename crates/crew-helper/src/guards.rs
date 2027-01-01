// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Turns the security tools that run in the background on and off, and asks all of them at once what they have to say.

use crew_base::guards::{TOLD, services};
use crew_base::{ended, system};

use crate::helper::{Helper, Step};
use crate::{aide, auditlog, bans, lynis, snitch, suricata, usb};

/// look-guards: what each installed tool says, behind a line with its name. The same as their own looks, for whoever wants to see all of them.
pub fn look(h: &mut Helper, _: &[&str]) -> Step {
    let all: [(&str, &[&str], fn(&mut Helper, &[&str]) -> Step); 7] = [
        ("bans", &["fail2ban-client", "cscli"], bans::look),
        ("aide", &["aide"], aide::look),
        ("lynis", &["lynis"], lynis::look),
        ("audit", &["auditctl"], auditlog::look),
        ("suricata", &["suricata"], suricata::look),
        ("usb", &["usbguard"], usb::look),
        ("snitch", &["opensnitchd"], snitch::look),
    ];
    for (name, programs, look) in all {
        if programs.iter().any(|program| h.have(program)) && !h.ending() {
            h.say(format!("@@@ {name}"));
            let _ = look(h, &[]); // one that doesn't answer keeps nobody from seeing the others
        }
    }
    Ok(())
}

/// guard <name> <on|off> [told]. With "told", whoever said yes knows what it can do to the network.
pub fn change(h: &mut Helper, words: &[&str]) -> Step {
    let (name, what, told) = match *words {
        [name, what @ ("on" | "off")] => (name, what, false),
        [name, what @ ("on" | "off"), TOLD] => (name, what, true),
        _ => return h.unsupported(),
    };
    let units = services(&h.pc, name);
    // the log of the system can't be stopped while the PC runs, and an attacker would do it first
    if units.is_empty() || !system::has_systemd(&h.pc) || name == "auditd" && what == "off" {
        return h.unsupported();
    }
    if name == "suricata" && !told && suricata::stands_between(h) {
        let why = "All traffic goes through Suricata here. Turned on it can block some of it, and turned off it can leave this PC without a network.";
        return h
            .end(ended::HELD, format!("{why} Nothing has changed. Press “Show the rest, with your password…” first: then the question says so."));
    }
    let verb = if what == "on" { "enable" } else { "disable" };
    h.step(&[&["systemctl", verb, "--now"], &units[..]].concat())?;
    if let Some(unit) = units.iter().find(|unit| what == "on" && !h.systemd_says("is-active", unit)) {
        h.show(&["journalctl", "-u", unit, "-b", "-q", "--no-pager", "--no-hostname", "-n", "10"]);
        return h.end(ended::FAILED, format!("{unit} ended again at once. What stands above says why."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    #[test]
    fn on_and_off() {
        let b = Bench::new();
        b.pc.put("/run/systemd/system/x", "");
        for name in ["crowdsec", "crowdsec-firewall-bouncer", "suricata", "auditd"] {
            b.pc.put(&format!("/usr/lib/systemd/system/{name}.service"), "");
        }
        b.tells(&["journalctl"]);
        b.program("systemctl", "case \"$*\" in *is-active*suricata*) exit 3;; is-active*) ;; *) echo \"RAN systemctl $*\";; esac");
        let mut h = b.helper();
        assert_eq!(h.act("guard crowdsec off"), Ok(()));
        assert_eq!(b.said(), "RAN systemctl disable --now crowdsec.service crowdsec-firewall-bouncer.service\n");
        assert_eq!(h.act("guard auditd on"), Ok(()));
        assert_eq!(h.act("guard suricata on"), Err(ended::FAILED));
        assert!(b.said().contains("RAN journalctl -u suricata.service"));
        for wrong in ["guard auditd off", "guard fail2ban on", "guard ssh off", "guard suricata", "guard suricata x"] {
            assert_eq!(h.act(wrong), Err(ended::MISSING), "{wrong}");
        }
    }

    /// Rules of the firewall send all traffic to it: without it, nothing gets through.
    #[test]
    fn suricata_in_the_way_of_the_traffic() {
        let b = Bench::new();
        b.pc.put("/run/systemd/system/x", "");
        b.pc.put("/usr/lib/systemd/system/suricata.service", "");
        b.program(
            "systemctl",
            "case \"$*\" in *ExecStart*) echo '{ argv[]=/usr/bin/suricata -q 0 ; }';; is-active*) ;; *) echo \"RAN systemctl $*\";; esac",
        );
        let mut h = b.helper();
        for what in ["on", "off"] {
            assert_eq!(h.act(&format!("guard suricata {what}")), Err(ended::HELD));
            let said = b.said();
            assert!(said.contains("All traffic goes through Suricata here") && !said.contains("RAN"), "{said}");
            assert_eq!(h.act(&format!("guard suricata {what} told")), Ok(()));
            assert!(b.said().contains("able --now suricata.service"));
        }
    }

    #[test]
    fn all_at_once() {
        let b = Bench::new();
        assert_eq!(b.helper().act("look-guards"), Ok(()));
        assert_eq!(b.said(), "");
        b.program("usbguard", "echo '@@@ aide'");
        b.program("systemctl", "exit 1");
        assert_eq!(b.helper().act("look-guards"), Ok(()));
        let said = b.said();
        assert!(said.starts_with("@@@ usb\n@@ state\nruns no\n") && said.contains("\n @@@ aide\n"), "{said}");
    }
}
