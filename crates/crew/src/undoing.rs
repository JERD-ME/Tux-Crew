// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Undoing an update: what each of the last updates changed, and which of that is still as the update left it. The admin helper puts it back.

pub use crew_base::updates::{ARCHIVE, Change, EARLIER, Update};
use crew_base::updates::{Installed, read};

use crate::pc::Pc;
use crate::system::{Pm, os_release};

/// One update of the past.
#[derive(Debug, Clone, PartialEq)]
pub struct Past {
    pub update: Update,
    /// What it changed and nothing has changed since, by the names that the admin helper takes.
    pub still: Vec<Change>,
}

/// Only those that replaced something. What was only added or removed is on other pages.
pub fn look(pc: &Pc, pm: Pm) -> Option<Vec<Past>> {
    let all = read(pc, pm)?;
    let now = Installed::read(pc, pm)?;
    let past = |update: Update| {
        let still = update.changed.iter().filter(|c| !c.old.is_empty() && now.still(c)).cloned().collect();
        Past { update, still }
    };
    Some(all.into_iter().filter(|u| !u.changed.is_empty()).map(past).collect())
}

/// Is there a history on this PC? Systems that update as one image have none of this kind.
pub fn any(pc: &Pc, pm: Pm) -> bool {
    let files: &[&str] = match pm {
        Pm::Dnf => &["/usr/lib/sysimage/libdnf5/transaction_history.sqlite", "/var/lib/dnf/history.sqlite"],
        Pm::Apt => &["/var/log/apt/history.log"],
        Pm::Pacman => &["/var/log/pacman.log"],
        Pm::Zypper => &["/var/log/zypp/history"],
        Pm::None => &[],
    };
    files.iter().any(|file| pc.exists(file))
}

/// Fedora's servers keep only the last version of an update. Its archive has them all, and has to be added first.
pub fn wants_archive(pc: &Pc, pm: Pm) -> bool {
    let known = || pc.list("/etc/yum.repos.d").iter().any(|f| std::fs::read_to_string(f).is_ok_and(|text| text.contains("[updates-archive]")));
    pm == Pm::Dnf && os_release(pc).get("ID").is_some_and(|id| id == "fedora") && !known()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;

    #[test]
    fn what_can_still_be_put_back() {
        let home = Home::new();
        assert!(!any(&home.pc, Pm::Pacman) && look(&home.pc, Pm::Pacman).is_none());
        let log = "[2026-12-26T00:50:14+0000] [ALPM] ";
        home.pc.put(
            "/var/log/pacman.log",
            format!(
                "{log}transaction started\n{log}installed tree (1-1)\n{log}transaction completed\n{log}transaction started\n{log}upgraded linux (1-1 -> \
                 2-1)\n{log}upgraded lib (1-1 -> 2-1)\n{log}transaction completed\n"
            ),
        );
        let pc = home.pc.clone().answers(|cmd| (cmd == ["pacman", "-Q"]).then(|| (0, "linux 2-1\nlib 3-1\ntree 1-1\n".into())));
        let all = look(&pc, Pm::Pacman).unwrap();
        assert!(any(&pc, Pm::Pacman) && all.len() == 1, "{all:?}");
        assert_eq!((all[0].update.changed.len(), all[0].still.len(), all[0].still[0].key().as_str()), (2, 1, "linux"));
    }

    #[test]
    fn only_fedora_has_such_an_archive() {
        let home = Home::new();
        home.pc.put("/etc/os-release", "ID=almalinux\n");
        assert!(!wants_archive(&home.pc, Pm::Dnf));
        home.pc.put("/etc/os-release", "ID=fedora\n");
        assert!(wants_archive(&home.pc, Pm::Dnf));
        home.pc.put("/etc/yum.repos.d/fedora-updates-archive.repo", "[updates-archive]\nenabled=0\n");
        assert!(!wants_archive(&home.pc, Pm::Dnf));
    }
}
