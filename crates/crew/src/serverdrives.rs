// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Drives of a server that come over the network with iSCSI, such as from a NAS. iscsiadm does the work.

use crew_base::base64;
use crew_base::iscsi::{self, ACTION, Target};
use crew_base::secret::Secret;

use crate::pc::Pc;
use crate::step::{self, Fix};
use crate::tr;

/// Drives that this PC knows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Known {
    pub target: Target,
    /// The drives that came with it, such as "sdb". None: it isn't connected.
    pub disks: Option<Vec<String>>,
    /// It is connected at each start of the PC. None: only the administrator can see that.
    pub start: Option<bool>,
}

/// said: what the admin helper says to `iscsi::LOOK`, if it was asked. What comes back first is the name of this PC for the servers.
pub fn all(pc: &Pc, said: &[String]) -> (String, Vec<Known>) {
    let name = said.iter().find_map(|line| line.strip_prefix("name ")).unwrap_or_default().trim().to_string();
    let one = |line: &String| match line.split_whitespace().collect::<Vec<_>>()[..] {
        [name, portal, start @ ("start" | "-")] if iscsi::is_target(name) => {
            Some(Known { target: Target { name: name.into(), portal: portal.into() }, disks: None, start: Some(start == "start") })
        }
        _ => None,
    };
    let mut all: Vec<Known> = said.iter().filter_map(one).collect();
    for session in iscsi::sessions(pc) {
        match all.iter_mut().find(|known| known.target == session.target) {
            Some(known) => known.disks = Some(session.disks),
            None => all.push(Known { target: session.target, disks: Some(session.disks), start: None }),
        }
    }
    all.sort_by(|a, b| (a.disks.is_none(), &a.target.name).cmp(&(b.disks.is_none(), &b.target.name)));
    (name, all)
}

fn step(action: String, title: String, note: impl Into<String>) -> Fix {
    Fix { record: "tool".into(), group: String::new(), partly: step::in_part(), ..Fix::admin(format!("{ACTION} {action}"), title, note.into()) }
}

fn of(target: &Target) -> String {
    format!("{} {}", target.name, target.portal)
}

/// address: what somebody has typed.
pub fn find(address: &str) -> Result<Fix, String> {
    let address = iscsi::address(address).ok_or_else(|| tr!("Type the address of the server, such as 192.168.1.5 or nas.local."))?;
    let note = tr!("The server is asked which drives it has for this PC. Nothing is connected yet.");
    Ok(step(format!("find {address}"), tr!("Look for drives on {server}", server = address), note))
}

/// name, password: "" when the server asks for none.
pub fn connect(target: &Target, start: bool, name: &str, password: &Secret) -> Result<Fix, String> {
    let plain = |text: &str| text.len() <= 255 && !text.contains(char::is_control) && text.trim() == text;
    if name.is_empty() != password.is_empty() {
        return Err(tr!("Type both, the name and the password, or none of them."));
    }
    if !plain(name) || !plain(password.bare()) {
        return Err(tr!("The name and the password can't start or end with a blank."));
    }
    let mut note = vec![tr!("Its drives appear on the page “Drives” after that, and can be used like those in the PC.")];
    note.push(tr!("Only one PC at a time may use such a drive, unless its file system is made for several. Otherwise its files get damaged."));
    if !name.is_empty() {
        note.push(tr!("The password is kept in a file that only the administrator can read."));
    }
    let mut action = format!("in {} {}", of(target), if start { "start" } else { "-" });
    if !name.is_empty() {
        action += &format!(" {} {}", base64::encode(name.as_bytes()), password.word());
    }
    Ok(step(action, tr!("Connect the drives {name}", name = target.name), note.join("\n")))
}

pub fn disconnect(target: &Target) -> Fix {
    let note = tr!("What is mounted of them is unmounted first. Close their files before that.");
    step(format!("out {}", of(target)), tr!("Disconnect the drives {name}", name = target.name), note)
}

pub fn at_start(target: &Target, on: bool) -> Fix {
    if on {
        return step(format!("start {}", of(target)), tr!("Connect {name} at each start", name = target.name), "");
    }
    step(format!("no-start {}", of(target)), tr!("Don't connect {name} at the start any more", name = target.name), "")
}

pub fn forget(target: &Target) -> Fix {
    let note = tr!("The PC doesn't know these drives any more, nor the password for them. On the server, nothing changes.");
    step(format!("forget {}", of(target)), tr!("Forget the drives {name}", name = target.name), note)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;

    #[test]
    fn what_is_known() {
        let home = Home::new();
        let target = |name: &str| Target { name: format!("iqn.2003-01.org.example:{name}"), portal: "192.168.1.5:3260".into() };
        iscsi::made_up::session(&home.pc, 3, &target("music"), &["sdb"]);
        iscsi::made_up::session(&home.pc, 4, &target("new"), &[]);
        let said = [
            "name iqn.1994-05.com.example:pc",
            "iqn.2003-01.org.example:files 192.168.1.5:3260 -",
            "iqn.2003-01.org.example:music 192.168.1.5:3260 start",
            "x",
        ];
        let (name, all) = super::all(&home.pc, &said.map(String::from));
        assert_eq!(name, "iqn.1994-05.com.example:pc");
        assert_eq!(
            all,
            [
                Known { target: target("music"), disks: Some(vec!["sdb".into()]), start: Some(true) },
                Known { target: target("new"), disks: Some(vec![]), start: None },
                Known { target: target("files"), disks: None, start: Some(false) },
            ]
        );
    }

    #[test]
    fn the_steps() {
        let target = Target { name: "iqn.2003-01.org.example:files".into(), portal: "192.168.1.5:3260".into() };
        assert_eq!(find(" nas ").unwrap().id, "iscsi find nas:3260");
        assert!(find("a b").is_err());
        let connect = |start: bool, name: &str, word: &str| connect(&target, start, name, &Secret::new(word));
        assert_eq!(connect(false, "", "").unwrap().id, "iscsi in iqn.2003-01.org.example:files 192.168.1.5:3260 -");
        let fix = connect(true, "alex", "secret words").unwrap();
        assert_eq!(fix.id, "iscsi in iqn.2003-01.org.example:files 192.168.1.5:3260 start YWxleA== c2VjcmV0IHdvcmRz");
        assert!(!format!("{}{}", fix.title, fix.note).contains("secret words"));
        assert!(connect(true, "alex", "").is_err() && connect(true, "alex", " x").is_err());
        assert_eq!(at_start(&target, false).id, "iscsi no-start iqn.2003-01.org.example:files 192.168.1.5:3260");
    }
}
