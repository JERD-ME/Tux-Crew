// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The accounts of the PC. This program doesn't know accounts from a network by itself, so it asks `getent`.

use std::path::PathBuf;

use crew_base::ended;

use crate::helper::Helper;

#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    pub name: String,
    pub uid: u32,
    /// Its main group. The list of that group's members doesn't name it.
    pub gid: u32,
    pub home: PathBuf,
    /// What starts after signing in. Of some accounts it lets nobody in.
    pub shell: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub name: String,
    pub gid: u32,
    pub members: Vec<String>,
}

fn group(row: &str) -> Option<Group> {
    let fields: Vec<&str> = row.split(':').collect();
    let [name, _, gid, members] = fields[..] else { return None };
    let members = members.split(',').map(str::trim).filter(|m| !m.is_empty()).map(str::to_string).collect();
    Some(Group { name: name.into(), gid: gid.parse().ok()?, members })
}

fn account(row: &str) -> Option<Account> {
    let fields: Vec<&str> = row.split(':').collect();
    let [name, _, uid, gid, _, home, shell] = fields[..] else { return None };
    Some(Account { name: name.into(), uid: uid.parse().ok()?, gid: gid.parse().ok()?, home: home.into(), shell: shell.trim().into() })
}

impl Helper {
    /// All accounts. Those from a network aren't always among them. None: they can't be read.
    pub fn accounts(&self) -> Option<Vec<Account>> {
        let said = self.ask(&["getent", "passwd"]);
        said.worked().then(|| said.lines().iter().filter_map(|row| account(row)).collect())
    }

    /// The account of that name. name: made only of letters that `is_name` lets through.
    pub fn account(&self, name: &str) -> Option<Account> {
        self.ask(&["getent", "passwd", name]).lines().iter().filter_map(|row| account(row)).find(|a| a.name == name)
    }

    /// Whose number is this? None: nobody's, or the network that knows it is out of reach.
    pub fn account_of(&self, uid: u32) -> Option<Account> {
        self.ask(&["getent", "passwd", &uid.to_string()]).lines().iter().filter_map(|row| account(row)).find(|a| a.uid == uid)
    }

    pub fn group(&self, name: &str) -> Option<Group> {
        self.ask(&["getent", "group", name]).lines().iter().filter_map(|row| group(row)).find(|g| g.name == name)
    }

    /// The user who typed the password. pkexec says so, and the app can't change it.
    pub fn known_user(&self) -> Result<u32, i32> {
        match self.user {
            Some(uid) => Ok(uid),
            None => self.end(ended::FAILED, "It isn't clear which user this is for, so nothing was changed."),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    #[test]
    fn accounts() {
        let b = Bench::new();
        let alex = || Account { name: "alex".into(), uid: 1000, gid: 1000, home: "/home/alex".into(), shell: "/bin/sh".into() };
        assert_eq!(b.helper().accounts().unwrap()[1..], [alex()]);
        let mut h = b.helper();
        assert_eq!((h.account("alex"), h.account("ale"), h.account_of(1000), h.account_of(5)), (Some(alex()), None, Some(alex()), None));
        assert_eq!((h.known_user(), b.said().contains("isn't clear")), (Err(ended::FAILED), true));
        h.user = Some(1000);
        assert_eq!(h.known_user(), Ok(1000));
        b.program("getent", "[ \"$1\" = group ] && printf 'wheel:x:10:alex, ann\\nodd\\nmail:x:12:\\n'");
        let wheel = Group { name: "wheel".into(), gid: 10, members: vec!["alex".into(), "ann".into()] };
        assert_eq!((h.group("wheel"), h.group("mail").unwrap().members, h.group("odd")), (Some(wheel), vec![], None));
        b.program("getent", "printf 'odd\\na:b:c:d:e:f:g\\nx:*:5:5::/x:\\n'");
        assert_eq!(b.helper().accounts().unwrap().len(), 1);
        b.program("getent", "echo x:*:5:5::/x:; exit 1");
        assert_eq!(b.helper().accounts(), None);
    }
}
