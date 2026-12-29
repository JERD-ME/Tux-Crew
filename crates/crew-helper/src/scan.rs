// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Looks at the ports of other devices in the ways that only root may, with nmap. The window reads what it says.

use std::time::Duration;

use crew_base::ended;
use crew_base::scan::Scan;
use nix::sys::signal::Signal;

use crate::helper::{Helper, Step, WRONG};
use crate::run::end_group;

/// scan TARGET PORTS [udp] [versions] [system] [silent]
pub fn scan(h: &mut Helper, words: &[&str]) -> Step {
    let Some(scan) = Scan::of(words).filter(Scan::needs_root) else { return h.end(WRONG, "Not a scan that needs these rights.") };
    h.needs(&["nmap"])?;
    // the names of the devices are left out: some versions wait for them for ever
    let command = scan.command(true, false);
    let command: Vec<&str> = command.iter().map(String::as_str).collect();
    let Some(mut child) = h.begin(&command) else { return Err(ended::FAILED) };
    let stop = &mut |_: &Helper, child: &std::process::Child, _| {
        end_group(child, Signal::SIGINT);
        true
    };
    match h.watch(&mut child, Duration::from_secs(60), &mut |_, _| (), stop) {
        (_, true) => Err(ended::STOPPED),
        (0, _) => Ok(()),
        _ => Err(ended::FAILED),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    #[test]
    fn a_scan_with_all_rights() {
        let b = Bench::new();
        let line = "scan 192.168.1.5 few udp system";
        assert_eq!(b.helper().act(line), Err(ended::MISSING));
        assert_eq!(b.said(), "The program nmap isn't there.\n");
        b.program("nmap", "echo \"RAN nmap $*\"");
        assert_eq!(b.helper().act(line), Ok(()));
        assert_eq!(b.said(), "RAN nmap -T4 --stats-every 5s -n -sU -O -F 192.168.1.5\n");
        assert_eq!(b.helper().act("scan 192.168.1.0/28 22,80-90 system versions silent"), Ok(()));
        assert_eq!(b.said(), "RAN nmap -T4 --stats-every 5s -n -Pn -sS -sV -O -p 22,80-90 192.168.1.0/28\n");
        for line in [
            "scan",
            "scan 192.168.1.5",
            "scan 192.168.1.5 few",
            "scan 192.168.1.5 few versions",
            "scan 192.168.1.5 few udp --script=x",
            "scan --script=x few udp",
            "scan -iL few udp",
            "scan 192.168.1.5 -oN udp",
            "scan 10.0.0.0/8 few udp",
        ] {
            assert_eq!(b.helper().act(line), Err(WRONG), "{line}");
            assert!(!b.said().contains("RAN"), "{line}");
        }
        b.program("nmap", "exit 1");
        assert_eq!(b.helper().act(line), Err(ended::FAILED));
    }

    #[test]
    fn it_can_be_stopped() {
        let b = Bench::new();
        b.program("nmap", "trap 'exit 1' INT; while :; do /bin/sleep 0.05; done");
        let mut h = b.helper();
        b.says("cancel");
        assert_eq!(h.act("scan 192.168.1.5 few udp"), Err(ended::STOPPED));
    }
}
