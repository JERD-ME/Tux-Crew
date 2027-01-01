// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the kernel's audit has written down in the last days, in words, and what it watches. The log is only for root, so it comes from the admin helper.

pub use crew_base::auditlog::{ACTION, LOOK, SETS, can_watch};
use crew_base::auditlog::{KEY, OWN};

use crate::accounts::sections;
use crate::pc::Pc;
use crate::tr;

/// What an event is about, the most telling ones first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Failed,
    Watched,
    Accounts,
    Itself,
    Commands,
    SignIns,
}

/// The same thing, as often as it happened.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Event {
    pub many: u32,
    pub first: f64,
    pub last: f64,
    kind: String,
    /// Who signed in, also when the command then ran as root.
    pub who: String,
    pub rights: String,
    action: String,
    pub worked: bool,
    pub object: String,
    /// The program.
    pub how: String,
    key: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Look {
    /// 0: off. 1: on. 2: on, and locked until the next start. None: the kernel doesn't answer.
    pub state: Option<u8>,
    /// Events that nobody had time to write down.
    pub lost: u64,
    /// The service that writes the log runs.
    pub writes: bool,
    /// Sets that the kernel doesn't watch, although they are chosen.
    pub missing: Vec<String>,
    /// Files and folders that the kernel doesn't watch, although they were picked.
    pub refused: Vec<String>,
    /// Rules that aren't from here.
    pub others: usize,
    pub sets: Vec<String>,
    /// What the user picked, and whether reading counts, too.
    pub own: Vec<(String, bool)>,
    /// None: the log can't be read.
    pub events: Option<Vec<Event>>,
    /// Reading the log took too long, so the newest are missing.
    pub cut: bool,
    /// So many more are left out.
    pub more: usize,
}

impl Look {
    /// A single wrong password can be written down twice, by the part that checks it and by the program that somebody signs in to.
    pub fn wrong_passwords(&self) -> u32 {
        let of = |kind: &str| self.events.iter().flatten().filter(|one| one.kind == kind && !one.worked).map(|one| one.many).sum();
        ["USER_AUTH", "USER_LOGIN"].map(of).into_iter().max().unwrap_or_default()
    }
}

pub fn any(pc: &Pc) -> bool {
    pc.have("auditctl")
}

/// What a set is about.
pub fn set_name(name: &str) -> String {
    match name {
        "accounts" => tr!("Accounts and passwords"),
        "admin" => tr!("Who may be administrator"),
        "signin" => tr!("How people sign in"),
        "start" => tr!("What starts by itself"),
        "modules" => tr!("Drivers that people load into the kernel"),
        _ => name.into(),
    }
}

/// What it watches, in the words of the system.
pub fn set_parts(name: &str) -> String {
    let Some(set) = SETS.iter().find(|set| set.name == name) else { return String::new() };
    set.paths.iter().chain(set.calls).copied().collect::<Vec<_>>().join(", ")
}

impl Event {
    /// The set that a rule of ours belongs to.
    fn set(&self) -> Option<&str> {
        self.key.split(' ').find_map(|key| key.strip_prefix(KEY))
    }

    pub fn group(&self) -> Group {
        match &self.kind[..] {
            "SYSCALL" => Group::Watched,
            "USER_LOGIN" | "USER_AUTH" | "ANOM_LOGIN_FAILURES" if !self.worked => Group::Failed,
            "USER_LOGIN" | "USER_AUTH" => Group::SignIns,
            "ANOM_LOGIN_FAILURES" => Group::Failed,
            "USER_CMD" => Group::Commands,
            kind if kind.starts_with("ADD_") || kind.starts_with("DEL_") || kind.starts_with("ACCT_") => Group::Accounts,
            "USER_MGMT" | "USER_CHAUTHTOK" | "GRP_MGMT" | "GRP_CHAUTHTOK" => Group::Accounts,
            _ => Group::Itself,
        }
    }

    /// Which set of files or which rule wrote it down.
    pub fn why(&self) -> String {
        match self.set() {
            Some(OWN) => tr!("You chose to watch it."),
            Some(set) => set_name(set),
            None => self.key.clone(),
        }
    }

    pub fn what(&self) -> String {
        let object = &self.object[..];
        let text = match &self.kind[..] {
            "USER_LOGIN" | "USER_AUTH" if !self.worked && !object.is_empty() => tr!("Wrong password, or not allowed: {account}", account = object),
            "USER_LOGIN" | "USER_AUTH" if !self.worked => tr!("Wrong password, or not allowed"),
            "USER_LOGIN" | "USER_AUTH" => tr!("Signed in"),
            "ANOM_LOGIN_FAILURES" => tr!("Too many wrong passwords"),
            "USER_CMD" => object.into(),
            "ADD_USER" => tr!("New account: {account}", account = object),
            "DEL_USER" => tr!("Account deleted: {account}", account = object),
            "ADD_GROUP" => tr!("New group: {group}", group = object),
            "DEL_GROUP" => tr!("Group deleted: {group}", group = object),
            "USER_CHAUTHTOK" => tr!("Password or account changed: {account}", account = object),
            "USER_MGMT" => tr!("Account changed: {account}", account = object),
            "GRP_MGMT" | "GRP_CHAUTHTOK" => tr!("Group changed: {group}", group = object),
            "ACCT_LOCK" => tr!("Account locked: {account}", account = object),
            "ACCT_UNLOCK" => tr!("Account unlocked: {account}", account = object),
            "CONFIG_CHANGE" => tr!("The rules of the audit were changed"),
            "DAEMON_END" => tr!("The audit stopped writing its log"),
            "MAC_STATUS" => tr!("SELinux was turned on or off"),
            "MAC_CONFIG_CHANGE" => tr!("A switch of SELinux was changed"),
            "ANOM_PROMISCUOUS" => tr!("A program listens to all traffic of a network card: {card}", card = object),
            "SYSCALL" => match &self.action[..] {
                "opened-file" | "created-file" => tr!("{file}: opened", file = object),
                "deleted" | "deleted-file" => tr!("{file}: deleted", file = object),
                "renamed" => tr!("{file}: renamed", file = object),
                "changed-file-permissions-of" | "changed-file-ownership-of" | "changed-file-attributes-of" => {
                    tr!("{file}: owner or permissions changed", file = object)
                }
                "loaded-kernel-module" => tr!("Driver loaded: {name}", name = object),
                "unloaded-kernel-module" => tr!("Driver unloaded: {name}", name = object),
                other if object.is_empty() => other.replace('-', " "),
                other => format!("{object}: {}", other.trim_end_matches("-of").replace('-', " ")),
            },
            _ => format!("{} {object}", self.action.replace('-', " ")).trim().into(),
        };
        if self.worked || matches!(self.group(), Group::Failed) { text } else { tr!("{what} (failed)", what = text) }
    }

    /// Who did it. "unset" is a service, or somebody who hasn't signed in yet.
    pub fn by(&self) -> String {
        match &self.who[..] {
            "" | "unset" | "system" => tr!("the system"),
            who if self.rights == "root" && who != "root" => tr!("{who}, as root", who),
            who => who.into(),
        }
    }
}

fn event(line: &str) -> Option<Event> {
    let mut parts = line.split('\t');
    let mut next = || parts.next().unwrap_or_default().to_string();
    let (many, first, last) = (next().parse().ok()?, next().parse().ok()?, next().parse().ok()?);
    let (kind, who, rights, action, result, object, how, key) = (next(), next(), next(), next(), next(), next(), next(), next());
    Some(Event { many, first, last, kind, who, rights, action, worked: result != "failed", object, how, key })
}

pub fn read<S: AsRef<str>>(lines: &[S]) -> Look {
    let mut look = Look { writes: true, ..Look::default() };
    for (name, body) in sections(lines) {
        let (name, about) = name.split_once(' ').unwrap_or((name, ""));
        match name {
            "state" => {
                look.state = about.parse().ok();
                look.lost = body.iter().find_map(|line| line.strip_prefix("lost ")?.trim().parse().ok()).unwrap_or(0);
            }
            "missing" => look.missing.push(about.into()),
            "refused" => look.refused = body.iter().map(|path| path.to_string()).collect(),
            "cut" => look.cut = true,
            "others" => look.others = about.parse().unwrap_or(0),
            "off" => look.writes = false,
            "sets" => look.sets = body.iter().filter(|line| !line.is_empty()).map(|line| line.to_string()).collect(),
            "own" => look.own = body.iter().filter_map(|line| line.split_once('\t')).map(|(how, path)| (path.into(), how == "all")).collect(),
            "events" => look.events = Some(body.iter().filter_map(|line| event(line)).collect()),
            "more" => look.more = about.parse().unwrap_or(0),
            _ => {}
        }
    }
    if let Some(events) = &mut look.events {
        events.sort_by_key(Event::group); // those of the same kind stay in their order
    }
    look
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAID: &str = "@@ state 1\nlost 3\nbacklog 0\n@@ missing accounts\n@@ refused\n/etc/hosts\n@@ cut\n@@ others 2\n@@ sets\naccounts\n@@ own\nall\t/srv/a b\nchanges\t/etc/hosts\n@@ events
4\t100\t200\tUSER_AUTH\tsystem\troot\tauthenticated\tfailed\talex\t/usr/sbin/sshd\t
1\t100\t100\tUSER_CMD\talex\talex\tran-command\tsuccess\tdnf update\t/usr/bin/sudo\t
2\t100\t150\tSYSCALL\talex\troot\topened-file\tsuccess\t/etc/sudoers.d/x\t/usr/bin/vim\ttux-crew-admin
1\t100\t100\tSYSCALL\talex\talex\topened-file\tfailed\t/srv/x\t/usr/bin/cat\ttux-crew-own
1\t100\t100\tADD_USER\talex\troot\tadded-user-account\tsuccess\tbob\t/usr/sbin/useradd\t
1\t100\t100\tANOM_ROOT_TRANS\tunset\troot\tdid-something\tsuccess\tx\t\t
@@ more 7";

    #[test]
    fn a_wrong_password_is_written_down_twice() {
        let of = |kind: &str, many: u32| format!("{many}\t100\t200\t{kind}\tsystem\troot\tx\tfailed\talex\t/usr/sbin/sshd\t\n");
        let look =
            read(&format!("@@ events\n{}{}{}", of("USER_AUTH", 4), of("USER_LOGIN", 3), of("ANOM_LOGIN_FAILURES", 2)).lines().collect::<Vec<_>>());
        assert_eq!(look.wrong_passwords(), 4);
        assert_eq!(read(&["@@ state 1"]).wrong_passwords(), 0);
    }

    #[test]
    fn what_happened() {
        let look = read(&SAID.lines().collect::<Vec<_>>());
        assert_eq!((look.state, look.lost, look.writes, look.others, look.more), (Some(1), 3, true, 2, 7));
        assert_eq!((look.missing, look.refused, look.cut), (vec!["accounts".to_string()], vec!["/etc/hosts".to_string()], true));
        assert_eq!(look.sets, ["accounts"]);
        assert_eq!(look.own, [("/srv/a b".into(), true), ("/etc/hosts".into(), false)]);
        let said: Vec<_> = look.events.unwrap().iter().map(|e| (e.group(), e.many, e.what(), e.by(), e.why())).collect();
        let row = |group, many, what: &str, by: &str, why: &str| (group, many, what.to_string(), by.to_string(), why.to_string());
        let want = [
            row(Group::Failed, 4, "Wrong password, or not allowed: alex", "the system", ""),
            row(Group::Watched, 2, "/etc/sudoers.d/x: opened", "alex, as root", "Who may be administrator"),
            row(Group::Watched, 1, "/srv/x: opened (failed)", "alex", "You chose to watch it."),
            row(Group::Accounts, 1, "New account: bob", "alex, as root", ""),
            row(Group::Itself, 1, "did something x", "the system", ""),
            row(Group::Commands, 1, "dnf update", "alex", ""),
        ];
        assert_eq!(said, want);
    }

    #[test]
    fn an_audit_that_is_off() {
        let look = read(&["@@ silent", "@@ off", "@@ sets", "@@ own", "@@ no-events"]);
        assert_eq!((look.state, look.writes, look.events), (None, false, None));
        assert_eq!(read(&["@@ state 0", "@@ events"]).events, Some(vec![]));
        assert!(set_parts("accounts").starts_with("/etc/passwd, ") && set_parts("modules").starts_with("init_module") && set_parts("x").is_empty());
    }
}
