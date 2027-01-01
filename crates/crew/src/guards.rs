// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The security tools that this PC has, and what all of them say in one place: the page Dashboard. Each area of it has the checks that belong there. An
//! area that nothing looks after is called so, and never good.

pub use crew_base::guards::{ACTION, LOOK, TOLD, services};

use crate::pc::Pc;
use crate::security;
use crate::step::Fix;
use crate::{tr, trn};

/// Does this tool run now? The first of its services is the one that counts, the others only help it. None: it has no service here, or systemd
/// doesn't answer.
pub fn runs(pc: &Pc, name: &str) -> Option<bool> {
    active(pc, services(pc, name).first()?)
}

/// Is this unit of systemd active? None: it doesn't answer.
pub fn active(pc: &Pc, unit: &str) -> Option<bool> {
    security::active(pc, unit).ok()
}

/// Turns a tool that runs in the background on or off, now and for each start.
pub fn switch(name: &str, shown: &str, on: bool, note: impl Into<String>) -> Fix {
    let title = if on { tr!("Turn on {name}", name = shown) } else { tr!("Turn off {name}", name = shown) };
    Fix { record: "tool".into(), ..Fix::admin(format!("{ACTION} {name} {}", if on { "on" } else { "off" }), title, note) }
}

/// "10 minutes", "1 hour", "7 days". Only the largest part: nobody needs more to know how long a block lasts.
pub fn span(seconds: i64) -> String {
    let n = |of: i64| ((seconds + of / 2) / of) as usize;
    match seconds {
        ..0 => tr!("for good"),
        0..120 => trn!("{n} second", "{n} seconds", n(1)),
        120..7200 if seconds != 3600 => trn!("{n} minute", "{n} minutes", n(60)),
        0..172_800 if seconds != 86_400 => trn!("{n} hour", "{n} hours", n(3600)),
        _ => trn!("{n} day", "{n} days", n(86_400)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_runs() {
        let top = tempfile::tempdir().unwrap();
        let pc =
            Pc::pretend(top.path()).answers(|cmd| Some(if cmd.last()?.contains("bouncer") { (0, "active".into()) } else { (3, "failed".into()) }));
        pc.put("/run/systemd/system/x", "");
        assert_eq!(runs(&pc, "crowdsec"), None);
        for unit in ["crowdsec", "crowdsec-firewall-bouncer"] {
            pc.put(&format!("/usr/lib/systemd/system/{unit}.service"), "");
        }
        assert_eq!(runs(&pc, "crowdsec"), Some(false), "the bouncer alone notices nobody");
    }

    #[test]
    fn how_long() {
        let all: Vec<String> = [-1, 60, 600, 3600, 7200, 14_400, 86_400, 604_800].into_iter().map(span).collect();
        assert_eq!(all, ["for good", "60 seconds", "10 minutes", "1 hour", "2 hours", "4 hours", "1 day", "7 days"]);
    }
}
