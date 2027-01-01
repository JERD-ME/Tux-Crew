// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The security tools that run in the background, and what all of them say in one go.

/// What each installed one says, one after another, each behind a line "@@@ name".
pub const LOOK: &str = "look-guards";
/// guard <name> <on|off> [told]
pub const ACTION: &str = "guard";
/// Whoever said yes knows that the network goes through this tool.
pub const TOLD: &str = "told";

/// A tool with the services that belong to it. Not every distribution has all of them.
pub const GUARDS: [(&str, &[&str]); 5] = [
    ("fail2ban", &["fail2ban.service"]),
    ("crowdsec", &["crowdsec.service", "crowdsec-firewall-bouncer.service"]),
    ("suricata", &["suricata.service"]),
    ("auditd", &["auditd.service"]),
    ("opensnitch", &crate::snitch::UNITS),
];

/// Folders with the units of systemd.
const UNITS: [&str; 3] = ["/etc/systemd/system", "/usr/lib/systemd/system", "/lib/systemd/system"];

/// Those of its services that this PC has.
pub fn services(pc: &crate::pc::Pc, name: &str) -> Vec<&'static str> {
    let all = GUARDS.iter().find(|(one, _)| *one == name).map_or(&[][..], |(_, units)| units);
    all.iter().filter(|unit| UNITS.iter().any(|folder| pc.exists(format!("{folder}/{unit}")))).copied().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_there() {
        let top = tempfile::tempdir().unwrap();
        let pc = crate::pc::Pc::pretend(top.path());
        pc.put("/usr/lib/systemd/system/opensnitchd.service", "");
        assert_eq!(services(&pc, "opensnitch"), ["opensnitchd.service"]);
        assert!(services(&pc, "suricata").is_empty() && services(&pc, "x").is_empty());
    }
}
