// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Renewing the list of known viruses of ClamAV. The app itself does the rest, with the user's own rights.

use std::path::Path;
use std::time::Duration;

use crew_base::ended;
use nix::sys::signal::Signal;

use crate::helper::{Helper, Step};
use crate::run::end_group;

const LIST: &str = "/var/lib/clamav";

/// These services renew it by themselves, several times a day. While one of them runs, it holds the log, and freshclam doesn't start a second time.
/// The app has the same names in its longer list.
const SERVICES: [&str; 2] = ["clamav-freshclam", "freshclam"];

/// virus-update: with the program that ClamAV has for it.
pub fn update(h: &mut Helper, _: &[&str]) -> Step {
    if !h.have("freshclam") {
        return h.unsupported();
    }
    if let Some(name) = SERVICES.iter().find(|name| h.systemd_says("is-active", &format!("{name}.service"))) {
        let text = format!("Nothing to do: the service {name} is on, and it keeps the list of known viruses fresh by itself.");
        return h.end(ended::MISSING, text);
    }
    h.spare(&[Path::new(LIST)])?;
    // it ends well then, too, and nothing was fetched
    let Some((mut child, turned_away)) = h.begin_and_hear(&["freshclam", "--stdout"], "on cool-down until") else { return Err(ended::FAILED) };
    // also when the app is gone: the next one couldn't start before this one has ended
    let (code, stopped) = h.watch(&mut child, Duration::from_secs(9), &mut |_, _| {}, &mut |_, child, _| {
        end_group(child, Signal::SIGTERM);
        true
    });
    let turned_away = turned_away.join().unwrap_or(false);
    if stopped {
        return h.end(ended::STOPPED, "The download was cancelled. The list of known viruses is the one from before.");
    }
    if code != 0 {
        return h.end(ended::FAILED, "The list of known viruses couldn't be renewed. The lines above say why.");
    }
    if turned_away {
        let why = "The server of ClamAV gives this PC nothing for a while, because it was asked too often from here.";
        return h.end(ended::FAILED, format!("{why} The lines above say until when. The list of known viruses is the one from before."));
    }
    h.say("The list of known viruses is up to date.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::Never;
    use crate::testing::{Bench, words};

    #[test]
    fn renewing_the_list() {
        let b = Bench::new();
        let mut h = b.helper();
        assert_eq!((h.act("virus-update"), b.said()), (Err(ended::MISSING), "Not available on this system.\n".into()));
        b.tells(&["freshclam"]);
        let fine = "RAN freshclam --stdout\nThe list of known viruses is up to date.\n";
        assert_eq!((h.act("virus-update"), b.said()), (Ok(()), fine.into()));
        b.program("systemctl", "exit 3");
        assert_eq!((h.act("virus-update"), b.said()), (Ok(()), fine.into()));
        b.program("freshclam", "echo 'ERROR: no'; exit 11");
        let failed = "ERROR: no\nThe list of known viruses couldn't be renewed. The lines above say why.\n";
        assert_eq!((h.act("virus-update"), b.said()), (Err(ended::FAILED), failed.into()));
        assert_eq!(h.act("virus-update --datadir=/x"), Err(crate::helper::WRONG));
        b.program("freshclam", "echo 'WARNING: You are still on cool-down until after: 2027-01-01 03:07:29'");
        assert_eq!(h.act("virus-update"), Err(ended::FAILED));
        assert!(b.said().ends_with("03:07:29\nThe server of ClamAV gives this PC nothing for a while, because it was asked too often from here. The lines above say until when. The list of known viruses is the one from before.\n"));
    }

    #[test]
    fn a_service_does_it() {
        let b = Bench::new();
        let mut h = b.helper();
        b.tells(&["freshclam"]);
        for name in ["clamav-freshclam", "freshclam"] {
            b.program("systemctl", &format!("[ \"$*\" = 'is-active --quiet {name}.service' ]"));
            let text = format!("Nothing to do: the service {name} is on, and it keeps the list of known viruses fresh by itself.\n");
            assert_eq!((h.act("virus-update"), b.said()), (Err(ended::MISSING), text));
        }
    }

    #[test]
    fn a_list_that_must_stay() {
        let b = Bench::new();
        let mut h = b.helper();
        b.tells(&["freshclam"]);
        h.never = Never::read(&words(&["f/var/lib/clamav"]));
        let text = "/var/lib/clamav stays: it is on your never-touch list, or a part of it is.\n";
        assert_eq!((h.act("virus-update"), b.said()), (Err(ended::KEPT), text.into()));
    }

    #[test]
    fn it_can_be_cancelled() {
        let b = Bench::new();
        let mut h = b.helper();
        b.program("freshclam", "echo begun; /usr/bin/sleep 20");
        b.says("cancel");
        let begun = std::time::Instant::now();
        assert_eq!(h.act("virus-update"), Err(ended::STOPPED));
        assert!(b.said().ends_with("The list of known viruses is the one from before.\n") && begun.elapsed().as_secs() < 5);
    }
}
