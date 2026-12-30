// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Setting the whole system back to a restore point, in words: where that isn't offered and why, what would be different, and which of the two systems
//! this is afterwards. How it works is told in `crew_base::goback`, and the admin helper does it.

use std::path::PathBuf;

use crate::goback::{Mark, Not, State};
use crate::restore::{Point, moment};
use crate::tr;

/// Why the whole system can't be set back here.
pub fn why_not(not: &Not) -> String {
    let what = match not {
        Not::Image => return tr!("This system is replaced as a whole with each update, and keeps its older version itself."),
        Not::Home => tr!("the home folders are in the same part of the disk as the system, so your own files would go back, too"),
        Not::Part => tr!("the system isn't in a btrfs part of its own at the top of the disk"),
        Not::Name => tr!("the system isn't started by the name of its btrfs part"),
        Not::Boot => tr!("the kernels aren't in a /boot of their own with a start menu like Fedora's"),
        Not::Apart(place) => tr!("{place} is kept apart from the rest of the system", place = place.display().to_string()),
    };
    tr!(
        "The whole system can only be set back where that was tried with real restarts, and that is the way Fedora's installer sets up a disk. Here {what}.",
        what
    )
}

/// What the admin helper found out before the question.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Facts {
    /// The one that will start.
    pub kernel: String,
    /// Kernels that the system of that time doesn't know.
    pub aside: Vec<String>,
    /// The user's password was another one.
    pub password: bool,
    /// The user was no administrator.
    pub no_admin: bool,
    /// Accounts that didn't exist yet.
    pub accounts: Vec<String>,
    /// Those that were deleted, locked or changed since, and are as they were.
    pub again: Vec<String>,
    /// The list of disks was another one.
    pub disks: bool,
    /// An attempt before this one was cut off.
    pub leftover: bool,
}

impl Facts {
    pub fn of(lines: &[String]) -> Facts {
        let all = |name: &str| lines.iter().filter_map(|l| l.strip_prefix(name)?.strip_prefix(' ')).map(String::from).collect::<Vec<_>>();
        let is = |name: &str| lines.iter().any(|l| l == name);
        Facts {
            kernel: all("kernel").pop().unwrap_or_default(),
            aside: all("aside"),
            password: is("password"),
            no_admin: is("no-admin"),
            accounts: all("account"),
            again: all("again"),
            disks: is("disks"),
            leftover: !all("leftover").is_empty(),
        }
    }

    /// apart: system folders that aren't in a restore point. updates: the schedule installs updates.
    pub fn words(&self, apart: &[PathBuf], updates: bool) -> Vec<String> {
        let mut all = vec![
            tr!(
                "At the next start, everything outside /home is as it was then: programs, updates, settings in /etc, and what lies in /var, /opt, /srv and /root, such as databases, virtual machines and Flatpak apps for all users. Your files in /home stay as they are now."
            ),
            tr!("It starts with kernel {version}.", version = self.kernel),
        ];
        if !self.aside.is_empty() {
            all.push(tr!("Newer kernels leave the start menu, because that system has no drivers for them: {list}.", list = self.aside.join(", ")));
        }
        let never = ["/home", "/boot", "/boot/efi", "/efi"];
        let apart: Vec<String> = apart.iter().map(|p| p.display().to_string()).filter(|p| !never.contains(&p.as_str())).collect();
        if !apart.is_empty() {
            all.push(tr!("Kept apart from the system, so they stay as they are now: {names}.", names = apart.join(", ")));
        }
        if !self.accounts.is_empty() {
            all.push(tr!(
                "These accounts didn't exist yet, so they will be gone. Their files in /home stay: {names}.",
                names = self.accounts.join(", ")
            ));
        }
        if !self.again.is_empty() {
            all.push(tr!(
                "These accounts are as they were then, also if you have deleted or locked them since, or have changed their password or admin rights: {names}.",
                names = self.again.join(", ")
            ));
        }
        if updates {
            all.push(tr!(
                "Your schedule stays as it is now, and it installs updates, so it brings the newer versions back at its next time. Take the updates off the schedule first if one of them is the reason."
            ));
        }
        if self.disks {
            all.push(tr!("The list of disks in /etc/fstab was another one. Today's list is used."));
        }
        if self.leftover {
            all.push(tr!("An earlier attempt was cut off. What it left on the disk is deleted."));
        }
        all.push(tr!(
            "Your own settings can then be newer than the programs. Some programs, such as Firefox, don't open them until they are updated again."
        ));
        all.push(tr!(
            "The system of today isn't lost. It becomes a restore point, and it also stays as a whole until you delete it. If the PC doesn't start well afterwards, choose \"System kept by Tux Crew\" in the menu at the start. The next start shows that menu for 10 seconds. Later, hold the Shift key while the PC starts."
        ));
        all.push(tr!("Nothing changes until you restart the PC, and until then you can call it off."));
        all
    }
}

/// Which of two systems this is. None: there is only one.
pub fn about(state: &State) -> Option<String> {
    let then = |mark: &Mark| Point::of(&mark.point).map_or_else(|| tr!("an earlier time"), |p| p.when());
    let at = |mark: &Mark| moment(mark.at as f64);
    Some(match state {
        State::Plain => return None,
        State::Waiting(mark) if mark.back => tr!(
            "Restart the PC to get the system of {when}. Until then nothing has changed. Don't install updates or programs before the restart, with this app or another one: they would go into the system that is left, and a new kernel would not fit the one that comes. What you set outside /home until then will not be in it, either.",
            when = then(mark)
        ),
        State::Waiting(_) => tr!(
            "Restart the PC to get the other system. Until then nothing has changed. Don't install updates or programs before the restart, with this app or another one: they would go into the system that is left, and a new kernel would not fit the one that comes. What you set outside /home until then will not be in it, either."
        ),
        State::Inside(_) => tr!(
            "This system was kept, and you chose it in the menu at the start. That counts for this one time: the next start takes the other system, unless you make this one the usual system. Updates and removals of programs wait until that is decided."
        ),
        State::After(mark) if mark.back => tr!(
            "This is the system of {when}. You went back to it on {at}. The one from before is still there, and holds on to the space of everything that is different.",
            when = then(mark),
            at = at(mark)
        ),
        State::After(mark) => tr!(
            "You returned to this system on {at}. The system of {when} is still there, and holds on to the space of everything that is different.",
            when = then(mark),
            at = at(mark)
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_will_be_different() {
        let lines: Vec<String> =
            ["kernel 7.2.11", "aside 7.3.11", "password", "no-admin", "account later", "again kim", "disks"].map(String::from).to_vec();
        let facts = Facts::of(&lines);
        assert_eq!((facts.kernel.as_str(), &facts.aside[..], facts.leftover), ("7.2.11", &["7.3.11".to_string()][..], false));
        assert!(facts.password && facts.no_admin);
        let words = facts.words(&["/boot".into(), "/home".into(), "/var/log".into()], true).join("\n");
        for part in [
            "kernel 7.2.11.",
            "for them: 7.3.11.",
            "as they are now: /var/log.",
            "stay: later.",
            "admin rights: kim.",
            "off the schedule",
            "Today's list",
        ] {
            assert!(words.contains(part), "{part}");
        }
        let words = Facts::of(&["kernel 7.2.11".into()]).words(&["/home".into()], false).join("\n");
        assert!(
            !words.contains("schedule") && !words.contains("Newer kernels") && !words.contains("Kept apart") && !words.contains("cut off"),
            "{words}"
        );
    }

    #[test]
    fn which_one_this_is() {
        let mark = Mark { point: "20261225-120000-auto".into(), at: 1_798_248_600, back: true, ..Mark::default() };
        assert_eq!(about(&State::Plain), None);
        let words = about(&State::After(mark.clone())).unwrap();
        assert!(words.starts_with("This is the system of 2026-12-25 12:00. You went back to it on 2026-12-26"), "{words}");
        assert!(about(&State::After(Mark { back: false, ..mark.clone() })).unwrap().starts_with("You returned to this system on"));
        assert!(about(&State::Waiting(mark)).unwrap().contains("system of 2026-12-25 12:00"));
        assert!(about(&State::Inside(Mark::default())).is_some());
        assert!(why_not(&Not::Apart("/var".into())).ends_with("Here /var is kept apart from the rest of the system."));
    }
}
