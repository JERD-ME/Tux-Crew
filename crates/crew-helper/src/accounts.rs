// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Changing accounts and groups, with the system's own commands. Accounts of the system can't be touched, and nobody can lock themselves out of this
//! PC.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use crew_base::{ended, files};

use crate::goback;
use crate::helper::{Helper, Step, WRONG};
use crate::look;
use crate::pattern::is_name;
use crate::run::How;
use crate::users::{Account, Group};

/// The numbers that people and their groups have. The others belong to the system.
const PEOPLE: std::ops::RangeInclusive<u32> = 1000..=60000;

/// The groups whose members can administer the PC.
const ADMINS: [&str; 3] = ["sudo", "wheel", "admin"];

/// Without the remark at the end. "#1000" is a number of an account.
fn without_remark(line: &str) -> &str {
    let remark = line.char_indices().find(|(n, c)| {
        let is_sign = |c: char| {
            let (before, after) = (line[..*n].chars().next_back(), line[n + c.len_utf8()..].chars().next());
            before.is_none_or(char::is_whitespace) && !after.is_some_and(|c| c.is_ascii_digit())
        };
        *c == '#' && is_sign(*c)
    });
    line[..remark.map_or(line.len(), |(n, _)| n)].trim()
}

fn names_in(list: &str) -> Vec<String> {
    list.split(',').map(|name| name.trim().to_string()).filter(|name| !name.is_empty()).collect()
}

/// Whom this line of sudo or doas gives all rights to: accounts, groups with a % in front, and names that stand for others.
fn who_has_all(line: &str) -> Vec<String> {
    let line = without_remark(line);
    if let Some(rest) = line.strip_prefix("permit ") {
        let words: Vec<&str> = rest.split_whitespace().collect();
        let limited = words.contains(&"cmd") || words.windows(2).any(|w| w[0] == "as" && w[1] != "root");
        let options = ["nopass", "nolog", "persist", "keepenv"];
        let mut inside = false; // of setenv { … }
        let who = words.iter().find(|word| {
            let skip = inside || options.contains(word) || **word == "setenv";
            inside = (inside || word.starts_with('{')) && !word.ends_with('}');
            !skip && !word.starts_with('{')
        });
        let who = who.filter(|_| !limited).map(|who| who.strip_prefix(':').map_or_else(|| who.to_string(), |group| format!("%{group}")));
        return Vec::from_iter(who);
    }
    let whole = || {
        let (who, what) = line.split_once('=')?;
        let who = who.trim_end().strip_suffix("ALL").filter(|who| who.ends_with(char::is_whitespace))?;
        let what = what.trim();
        let what = match what.strip_prefix('(').and_then(|more| more.split_once(')')) {
            Some((whom, more)) => ["ALL", "root"].contains(&whom.split(':').next().unwrap_or_default().trim()).then_some(more)?,
            None => what,
        };
        // such as NOPASSWD: ALL
        (what.rsplit(':').next()?.trim() == "ALL").then(|| names_in(who))
    };
    whole().unwrap_or_default()
}

/// The names that stand for others in rules of sudo.
fn aliases(line: &str) -> Vec<(String, Vec<String>)> {
    let Some(all) = without_remark(line).strip_prefix("User_Alias").filter(|all| all.starts_with(char::is_whitespace)) else { return vec![] };
    all.split(':').filter_map(|one| one.split_once('=')).map(|(name, all)| (name.trim().into(), names_in(all))).collect()
}

/// A list of the system. Letters in an old encoding don't hide the rest of it. Empty when it can't be read.
pub fn text_of(file: &Path) -> String {
    fs::read(file).map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).unwrap_or_default()
}

/// Everybody whom the system in this folder gives all rights to by a rule of sudo or doas, and the groups that have them without one here.
pub fn have_all(top: &Path) -> BTreeSet<String> {
    // a line can go on behind a backslash
    let texts: Vec<String> = look::rules_in(top).into_iter().map(|file| text_of(&top.join(file)).replace("\\\n", " ")).collect();
    let short: BTreeMap<String, Vec<String>> = texts.iter().flat_map(|text| text.lines()).flat_map(aliases).collect();
    let mut named: Vec<String> = texts.iter().flat_map(|text| text.lines()).flat_map(who_has_all).collect();
    for _ in 0..5 {
        named = named.into_iter().flat_map(|name| short.get(&name).cloned().unwrap_or_else(|| vec![name])).take(1000).collect();
    }
    named.into_iter().filter(|who| is_plain(who.strip_prefix('%').unwrap_or(who))).chain(ADMINS.map(|group| format!("%{group}"))).collect()
}

fn is_plain(name: &str) -> bool {
    is_name(name, "_", "-", 32) && !name.starts_with(|c: char| c.is_ascii_digit()) && !name.bytes().any(|b| b.is_ascii_uppercase())
}

const NOBODY: &str = "Refused: then nobody could administer this PC.";

/// Such as $y$j9T$salt$hash. Anything else could be a second row for chpasswd, or a password that everybody can read.
fn is_hash(text: &str) -> bool {
    let parts = text.strip_prefix('$').and_then(|rest| rest.split_once('$'));
    parts.is_some_and(|(kind, rest)| {
        (1..=8).contains(&kind.len())
            && kind.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            && (8..=400).contains(&rest.len())
            && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b"./$=,-".contains(&b))
    })
}

impl Helper {
    /// An account of a person, and not of the system.
    fn person(&self, name: &str) -> Result<Account, i32> {
        match Some(name).filter(|name| is_plain(name)).and_then(|name| self.account(name)) {
            None => self.end(WRONG, "Refused: there is no such account."),
            Some(account) if !PEOPLE.contains(&account.uid) => self.end(ended::FAILED, format!("Refused: {name} belongs to the system.")),
            Some(account) => Ok(account),
        }
    }

    /// The same, but not the one who is using the app.
    fn other_person(&self, name: &str) -> Result<Account, i32> {
        let account = self.person(name)?;
        if Some(account.uid) == self.user { self.end(ended::FAILED, "Refused: this is the account you are using.") } else { Ok(account) }
    }

    fn known_group(&self, name: &str) -> Result<Group, i32> {
        match Some(name).filter(|name| is_plain(name)).and_then(|name| self.group(name)) {
            None => self.end(WRONG, "Refused: there is no such group."),
            Some(group) => Ok(group),
        }
    }

    /// Can somebody sign in with this account? What isn't known counts as yes, but a name in a group alone is no account.
    fn is_open(&self, name: &str) -> bool {
        let Some(account) = Some(name).filter(|name| is_name(name, "_", "-.@", 64)).and_then(|name| self.account(name)) else { return false };
        if ["/nologin", "/false"].iter().any(|end| account.shell.ends_with(end)) {
            return false;
        }
        self.password(name).is_none_or(|(word, ended)| !word.starts_with(['!', '*']) && !ended)
    }

    /// What stands for the password of this account, and whether the day is past until which it can be used.
    fn password(&self, name: &str) -> Option<(String, bool)> {
        let shadow = self.pc.read("/etc/shadow").unwrap_or_default();
        let row = shadow.lines().map(|l| l.split(':').collect::<Vec<_>>()).find(|row| row[0] == name)?;
        let word = |n: usize| row.get(n).copied().unwrap_or_default();
        Some((word(1).into(), word(7).parse::<f64>().is_ok_and(|day| day * 86400.0 <= self.pc.now())))
    }

    /// Those with the usual names, and those that a rule of sudo or doas gives all rights to.
    pub fn admin_groups(&self) -> Vec<String> {
        self.leaders().iter().filter_map(|who| who.strip_prefix('%')).map(String::from).collect()
    }

    fn leaders(&self) -> BTreeSet<String> {
        have_all(&self.pc.path("/"))
    }

    /// Refuses to go on when this account is the only one that can administer the PC.
    fn not_the_last_administrator(&self, name: &str) -> Step {
        if self.leads_without(Some(name), None) { Ok(()) } else { self.end(ended::FAILED, NOBODY) }
    }

    /// Can somebody administer the PC when this account or this group is gone, or could nobody do it before, either?
    fn leads_without(&self, account: Option<&str>, group: Option<&str>) -> bool {
        let (whole, own): (Vec<String>, Vec<String>) = self.leaders().into_iter().partition(|who| who.starts_with('%'));
        let groups: Vec<Group> = whole.iter().filter_map(|group| self.group(group.trim_start_matches('%'))).collect();
        let accounts = self.accounts().unwrap_or_default();
        let leads = |without: Option<&str>| {
            let groups: Vec<&Group> = groups.iter().filter(|g| Some(&*g.name) != without).collect();
            let mut all: Vec<String> = groups.iter().flat_map(|g| g.members.clone()).collect();
            all.extend(accounts.iter().filter(|a| groups.iter().any(|g| g.gid == a.gid)).map(|a| a.name.clone()));
            all.extend(own.iter().filter(|name| *name != "root").cloned());
            all
        };
        let (now, then) = (leads(None), leads(group));
        let lost = account.is_some_and(|name| now.iter().any(|one| one == name)) || group.is_some() && now.iter().any(|one| self.is_open(one));
        !lost || then.iter().any(|one| Some(&**one) != account && self.is_open(one))
    }

    /// A home folder can be encrypted, usually with this password: only the old one opens its key.
    fn does_not_lock_the_home(&self, account: &Account) -> Step {
        let home = self.pc.path(&account.home);
        let is_locked = files::mount_table(&self.pc).iter().any(|m| m.place == account.home && m.kind == "ecryptfs")
            || self.pc.exists(format!("/home/.ecryptfs/{}", account.name))
            || files::file_flags(&home) & files::ENCRYPTED != 0;
        if !is_locked {
            return Ok(());
        }
        let text = "Not done: the files of {name} are encrypted, and with a new password from here nothing would open them any more. {name} can \
                    change it with the command passwd in a terminal, which asks for the old one and takes the files along.";
        self.end(ended::FAILED, text.replace("{name}", &account.name))
    }

    fn a_hash(&self, text: &str) -> Step {
        if is_hash(text) { Ok(()) } else { self.end(WRONG, "Refused: that isn't a password in the right form.") }
    }

    /// The password goes in over a pipe: everybody can see the words of a command.
    fn set_password(&self, name: &str, hash: &str) -> Step {
        let said = self.ask_how(&["chpasswd", "-e"], How { join: true, input: format!("{name}:{hash}\n").as_bytes(), ..How::default() });
        self.shown(&said);
        if said.worked() { Ok(()) } else { Err(ended::FAILED) }
    }
}

/// Is this, from the list of passwords, one that no password fits, and not one that is only switched off?
pub fn is_bare(word: &str) -> bool {
    !word.is_empty() && matches!(word.trim_start_matches('!'), "" | "*")
}

impl Helper {
    /// The date on which an account ends, if that is still to come.
    fn last_day(&self, name: &str) -> Option<String> {
        let shadow = self.pc.read("/etc/shadow")?;
        let row = shadow.lines().map(|line| line.split(':').collect::<Vec<_>>()).find(|row| row[0] == name)?;
        row.get(7)?.parse::<i64>().ok().filter(|day| *day as f64 * 86400.0 > self.pc.now()).map(date_of)
    }
}

/// The date of a day in the list of passwords, which counts them since 1970 without a time zone. `chage` takes it back in the same way.
fn date_of(day: i64) -> String {
    // years that begin on the 1st of March, so that a leap day is the last one. 400 of them have 146097 days
    let day = day + 719_468;
    let of_era = day.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    let (d, m) = (of_year - (153 * month + 2) / 5 + 1, if month < 10 { month + 3 } else { month - 9 });
    format!("{:04}-{m:02}-{d:02}", year + day.div_euclid(146_097) * 400 + i64::from(m <= 2))
}

/// account add <name> <password, hashed> <admin group or -> [full name] | password <name> <hashed> | lock|unlock|delete <name> |
/// join|leave <name> <group>
pub fn account(h: &mut Helper, words: &[&str]) -> Step {
    goback::lasts(h, "accounts")?;
    match *words {
        ["add", name, hash, group, ref full @ ..] => add(h, name, hash, group, &full.join(" ")),
        ["password", name, hash] => {
            let account = h.person(name)?;
            h.a_hash(hash)?;
            h.does_not_lock_the_home(&account)?;
            h.set_password(name, hash)?;
            h.say(match h.password(name) {
                Some((_, true)) => format!("The new password is set, but the account is still locked. Unlock it to let {name} sign in."),
                _ => "The new password counts from now on.".into(),
            });
            Ok(())
        }
        ["lock", name] => {
            h.other_person(name)?;
            h.not_the_last_administrator(name)?;
            let mut text = format!("{name} can't sign in any more, also not with a key. What it runs right now goes on.");
            if let Some(day) = h.last_day(name) {
                text +=
                    &format!(" The account was to end on {day}. That is lost with the lock. After unlocking it, set it again: chage -E {day} {name}");
            }
            h.step_saying(&["usermod", "-L", "-e", "1", "--", name], text)
        }
        ["unlock", name] => {
            h.person(name)?;
            let (word, ended) = h.password(name).unwrap_or_default();
            // for no password there are "!", "!!" and "*", and usermod says that it has unlocked them
            if is_bare(&word) {
                if !ended {
                    return h.end(ended::FAILED, format!("{name} has no password yet. Set one first."));
                }
                let text = format!("{name} isn't locked any more. It has no password, so it can only sign in with a key.");
                return h.step_saying(&["usermod", "-e", "", "--", name], text);
            }
            // first the password: without one, the account stays as it is
            if !h.run(&["usermod", "-U", "--", name]) {
                return h.end(ended::FAILED, format!("{name} couldn't be unlocked."));
            }
            h.step(&["usermod", "-e", "", "--", name])?;
            h.say(format!("{name} can sign in again."));
            Ok(())
        }
        ["delete", name] => {
            let account = h.other_person(name)?;
            h.not_the_last_administrator(name)?;
            if h.ask(&["loginctl", "show-user", name]).worked() {
                return h.end(ended::FAILED, format!("{name} is signed in right now, or its programs still run."));
            }
            let text = format!("The account is deleted. Its files are still in {}.", account.home.display());
            h.step_saying(&["userdel", "--", name], text)
        }
        ["join", name, group] => {
            h.person(name)?;
            h.known_group(group)?;
            h.step(&["gpasswd", "-a", name, group])
        }
        ["leave", name, group] => {
            h.person(name)?;
            h.known_group(group)?;
            if h.admin_groups().iter().any(|one| one == group) {
                h.other_person(name)?;
                h.not_the_last_administrator(name)?;
            }
            h.step(&["gpasswd", "-d", name, group])
        }
        _ => h.end(WRONG, "Unknown action."),
    }
}

fn add(h: &Helper, name: &str, hash: &str, group: &str, full: &str) -> Step {
    if !is_plain(name) || h.account(name).is_some() {
        return h.end(WRONG, "Refused: that name can't be used.");
    }
    h.a_hash(hash)?;
    if group != "-" {
        h.known_group(group)?;
    }
    if full.contains([':', ',', '=']) || full.chars().count() > 200 {
        return h.end(WRONG, "Refused: a full name can't have : , or = in it.");
    }
    h.step(&["useradd", "-m", "-s", "/bin/bash", "-c", full, "--", name])?;
    // from here on it is there, and a second try would be refused
    if let Err(code) = h.set_password(name, hash) {
        return h.end(code, format!("The account {name} was made, but its password couldn't be set. Set it on this page."));
    }
    if group != "-"
        && let Err(code) = h.step(&["gpasswd", "-a", name, group])
    {
        return h.end(code, format!("The account {name} was made, but it couldn't be put into the group {group}. Do that on this page."));
    }
    h.say(format!("{name} can sign in now."));
    Ok(())
}

/// group add|delete <name>
pub fn group(h: &mut Helper, words: &[&str]) -> Step {
    goback::lasts(h, "groups")?;
    let [what, name] = *words else { return h.end(WRONG, "Refused: that isn't the name of a group.") };
    if !is_plain(name) {
        return h.end(WRONG, "Refused: that isn't the name of a group.");
    }
    match what {
        "add" if h.group(name).is_some() => h.end(ended::FAILED, "Refused: there is already one of that name."),
        "add" => h.step_saying(&["groupadd", "--", name], "The group is there. It counts for its members after they sign in again."),
        "delete" if !PEOPLE.contains(&h.known_group(name)?.gid) => h.end(ended::FAILED, "Refused: this group belongs to the system."),
        "delete" if !h.leads_without(None, Some(name)) => h.end(ended::FAILED, NOBODY),
        "delete" => h.step_saying(&["groupdel", "--", name], "The group is gone."), // it says no if it is the first one of an account
        _ => h.end(WRONG, "Unknown action."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    const HASH: &str = "$y$j9T$saltsalt$hash./hash";

    /// alex uses the app and is an administrator, ann is a person, too, and mail belongs to the system.
    fn bench(admins: &str) -> Bench {
        let b = Bench::new();
        b.program(
            "getent",
            &format!(
                "case \"$1\" in passwd) printf 'root:x:0:0::/root:/bin/sh\\nalex:x:1000:1000::/home/alex:/bin/sh\\nann:x:1001:1001::/home/ann:/bin/sh\\n\
                 mail:x:12:12::/:/x\\nnobody:x:65534:65534::/:/x\\n' ;; *) printf 'wheel:x:10:{admins}\\nfriends:x:1005:\\naudio:x:63:\\n' ;; esac"
            ),
        );
        b.tells(&["useradd", "usermod", "userdel", "gpasswd", "groupadd", "groupdel"]);
        b.program("chpasswd", "echo \"RAN chpasswd $*\"; while read -r line; do echo \"GOT $line\"; done");
        b
    }

    fn does(b: &Bench, line: &str) -> (Step, String) {
        let mut h = b.helper();
        h.user = Some(1000);
        (h.act(line), b.said())
    }

    #[test]
    fn a_new_account() {
        let b = bench("alex");
        let (end, said) = does(&b, &format!("account add bob {HASH} wheel Bob Example-Person"));
        assert_eq!(end, Ok(()));
        assert_eq!(
            said,
            format!(
                "RAN useradd -m -s /bin/bash -c Bob Example-Person -- bob\nRAN chpasswd -e\nGOT bob:{HASH}\nRAN gpasswd -a bob wheel\nbob can sign in now.\n"
            )
        );
        let (_, said) = does(&b, &format!("account add bob {HASH} -"));
        assert!(said.starts_with("RAN useradd -m -s /bin/bash -c  -- bob\n") && !said.contains("gpasswd"));
        for line in [
            &format!("add ann {HASH} -")[..],
            &format!("add Bob {HASH} -"),
            &format!("add -r {HASH} -"),
            &format!("add 1bob {HASH} -"),
            &format!("add b:b {HASH} -"),
            &format!("add bob {HASH} nogroup"),
            &format!("add bob {HASH} - a:b"),
            &format!("add bob {HASH} - a,b"),
            &format!("add bob {HASH} - {}", "a".repeat(201)),
            &format!("add bob {HASH}"),
            "add bob secret -",
            "add bob $y$short -",
            "add bob $Y$12345678 -",
            "add bob $y$12345678:x -",
            "",
            "remove ann",
        ] {
            let (end, said) = does(&b, &format!("account {line}"));
            assert!(end == Err(WRONG) && !said.contains("RAN"), "{line}: {said}");
        }
        b.program("useradd", "echo no; exit 4");
        assert_eq!(does(&b, &format!("account add bob {HASH} wheel")), (Err(ended::FAILED), "no\n".into()));
        // what is there already is told, or a second try would only say that the name is taken
        b.tells(&["useradd"]);
        b.program("gpasswd", "exit 1");
        let (end, said) = does(&b, &format!("account add bob {HASH} wheel"));
        assert!(
            end.is_err() && said.ends_with("The account bob was made, but it couldn't be put into the group wheel. Do that on this page.\n"),
            "{said}"
        );
        b.program("chpasswd", "exit 1");
        let (end, said) = does(&b, &format!("account add bob {HASH} wheel"));
        assert!(end.is_err() && said.ends_with("The account bob was made, but its password couldn't be set. Set it on this page.\n"), "{said}");
    }

    /// The lock goes into the place of the date on which an account ends.
    #[test]
    fn the_end_of_an_account_is_named() {
        let b = bench("alex");
        let end = (b.pc.now() / 86400.0) as u64 + 30;
        b.pc.put("/etc/shadow", format!("ann:$6$y:1:::::{end}:\n"));
        assert_eq!(b.helper().act("account lock ann"), Ok(()));
        let said = b.said();
        assert!(said.contains("was to end on") && said.contains("chage -E") && said.contains(" ann"), "{said}");
        b.pc.put("/etc/shadow", "ann:$6$y:1:::::1:\n");
        assert_eq!(b.helper().act("account lock ann"), Ok(()));
        assert!(!b.said().contains("was to end on"));
    }

    /// The list of passwords counts days in UTC, and so does `chage`.
    #[test]
    fn the_same_day_everywhere() {
        for (day, date) in [(20819, "2027-01-01"), (0, "1970-01-01"), (19782, "2024-02-29"), (20818, "2026-12-31")] {
            assert_eq!(date_of(day), date);
        }
    }

    /// A remark in an old encoding doesn't hide the rule below it.
    #[test]
    fn rules_in_an_old_encoding() {
        let b = bench("alex");
        b.pc.put("/etc/sudoers.d/staff", b"# f\xfcr alle\n%staff ALL=(ALL) ALL\n");
        assert!(have_all(&b.pc.path("/")).contains("%staff"));
    }

    /// Only the old password opens its key, and only `passwd` asks for that.
    #[test]
    fn a_password_that_opens_the_home_folder() {
        let b = bench("alex");
        let change = |b: &Bench| does(b, &format!("account password ann {HASH}"));
        assert_eq!(change(&b).0, Ok(()));
        b.pc.put("/home/.ecryptfs/ann/.ecryptfs/wrapped-passphrase", "x");
        let (end, said) = change(&b);
        assert!(end == Err(ended::FAILED) && said.contains("passwd") && !said.contains("RAN"), "{said}");
        let b = bench("alex");
        b.pc.put("/proc/self/mountinfo", "90 25 0:60 / /home/ann rw - ecryptfs /home/.x/ann rw\n");
        assert_eq!(change(&b).0, Err(ended::FAILED));
    }

    #[test]
    fn locking_and_deleting() {
        let b = bench("alex");
        for (line, did) in [
            ("lock ann", "RAN usermod -L -e 1 -- ann\nann can't sign in any more, also not with a key. What it runs right now goes on.\n"),
            ("unlock ann", "RAN usermod -U -- ann\nRAN usermod -e  -- ann\nann can sign in again.\n"),
            ("delete ann", "RAN userdel -- ann\nThe account is deleted. Its files are still in /home/ann.\n"),
            (&format!("password alex {HASH}"), &format!("RAN chpasswd -e\nGOT alex:{HASH}\nThe new password counts from now on.\n")),
        ] {
            assert_eq!(does(&b, &format!("account {line}")), (Ok(()), did.into()));
        }
        for line in ["lock alex", "delete alex", "lock root", "delete mail", "delete nobody", "unlock root", &format!("password root {HASH}")] {
            let (end, said) = does(&b, &format!("account {line}"));
            assert!(end == Err(ended::FAILED) && said.starts_with("Refused: ") && !said.contains("RAN"), "{line}: {said}");
        }
        for line in ["lock bob", "delete", "delete ann alex", "lock --help", "delete ann;id", "password ann x"] {
            let (end, said) = does(&b, &format!("account {line}"));
            assert!(end == Err(WRONG) && !said.contains("RAN"), "{line}: {said}");
        }
        b.tells(&["loginctl"]);
        assert_eq!(does(&b, "account delete ann"), (Err(ended::FAILED), "ann is signed in right now, or its programs still run.\n".into()));
        // without a password it stays locked, and is told so
        b.program("usermod", "echo \"$1\"; [ \"$1\" = -e ]");
        for word in ["!", "!!", "*", "!*"] {
            b.pc.put("/etc/shadow", format!("ann:{word}:1::::::\n"));
            assert_eq!(does(&b, "account unlock ann"), (Err(ended::FAILED), "ann has no password yet. Set one first.\n".into()));
            // with a key it could sign in until it was locked
            b.pc.put("/etc/shadow", format!("ann:{word}:1:::::1:\n"));
            let text = "-e\nann isn't locked any more. It has no password, so it can only sign in with a key.\n";
            assert_eq!(does(&b, "account unlock ann"), (Ok(()), text.into()));
        }
        // a new password doesn't take the lock away
        let text = "The new password is set, but the account is still locked. Unlock it to let ann sign in.\n";
        assert!(does(&b, &format!("account password ann {HASH}")).1.ends_with(text));
        b.pc.put("/etc/shadow", "ann:!$y$x:1:::::1:\n");
        assert_eq!(does(&b, "account unlock ann"), (Err(ended::FAILED), "-U\nann couldn't be unlocked.\n".into()));
    }

    #[test]
    fn who_has_all_rights() {
        for (line, who) in [
            ("%staff ALL=(ALL) ALL", Some("%staff")),
            ("  %staff\tALL = ( root : ALL ) SETENV: NOPASSWD: ALL ", Some("%staff")),
            ("%staff ALL=ALL", Some("%staff")),
            ("permit persist :staff", Some("%staff")),
            ("permit nopass :staff as root", Some("%staff")),
            ("%staff ALL=(ALL) ALL # everybody here", Some("%staff")),
            ("permit :staff # as root", Some("%staff")),
            ("permit :staff as #1000", None),
            ("# %staff ALL=(ALL) ALL", None),
            ("permit :staff cmd reboot", None),
            ("permit :staff as postgres", None),
            ("%staff ALL=(postgres) ALL", None),
            ("%staff ALL=(ALL) /usr/bin/dnf, /bin/ALL", None),
            ("%staff server=(ALL) ALL", None),
            ("ann ALL=(ALL) ALL", Some("ann")),
            ("permit nopass keepenv setenv { PATH=/bin A } ann", Some("ann")),
            ("permit setenv {-X} :staff", Some("%staff")),
            ("deny ann", None),
            ("Defaults:ann !lecture", None),
            ("User_Alias ALL = ann", None),
            ("# %staff ALL=(ALL) ALL", None),
        ] {
            assert_eq!(who_has_all(line), Vec::from_iter(who), "{line}");
        }
        assert_eq!(who_has_all("%staff , %dev,jürgen ALL=(ALL) ALL"), ["%staff", "%dev", "jürgen"]);
        assert!(who_has_all("Defaults passprompt=\"[sudo] Passwort für %p: \"").is_empty());
    }

    #[test]
    fn names_that_stand_for_others() {
        let b = bench("alex");
        b.pc.put("/etc/sudoers", "User_Alias A = B, %dev : B = \\\n  ann\n");
        b.pc.put("/etc/sudoers.d/x", "Defaults passprompt=\"für %p\"\n%staff, A ALL=(ALL) ALL\n");
        let all = have_all(&b.pc.path("/"));
        assert!(["ann", "%dev", "%staff"].iter().all(|who| all.contains(*who)) && !all.contains("A") && !all.contains("B"), "{all:?}");
    }

    /// Somebody with a rule of its own isn't in any group for it.
    #[test]
    fn an_administrator_by_name() {
        let b = bench("ann");
        b.pc.put("/etc/sudoers", "root ALL=(ALL) ALL\n%wheel ALL=(ALL) ALL\n");
        assert_eq!(does(&b, "account lock ann"), (Err(ended::FAILED), format!("{NOBODY}\n")));
        b.pc.put("/etc/sudoers", "root ALL=(ALL) ALL\nalex ALL=(ALL) ALL\n");
        assert_eq!(does(&b, "account lock ann").0, Ok(()));
    }

    #[test]
    fn somebody_can_always_administer_the_pc() {
        let b = bench("alex,ann");
        assert_eq!(does(&b, "account join ann audio"), (Ok(()), "RAN gpasswd -a ann audio\n".into()));
        assert_eq!(does(&b, "account leave ann wheel"), (Ok(()), "RAN gpasswd -d ann wheel\n".into()));
        assert_eq!(does(&b, "account leave alex audio"), (Ok(()), "RAN gpasswd -d alex audio\n".into()));
        assert_eq!(does(&b, "account leave alex wheel"), (Err(ended::FAILED), "Refused: this is the account you are using.\n".into()));
        assert_eq!(does(&b, "account join ann nogroup"), (Err(WRONG), "Refused: there is no such group.\n".into()));
        let b = bench("ann");
        for line in ["leave ann wheel", "lock ann", "delete ann"] {
            assert_eq!(does(&b, &format!("account {line}")), (Err(ended::FAILED), "Refused: then nobody could administer this PC.\n".into()));
        }
        // a group can have all rights through a rule of its own
        let b = bench("");
        b.program(
            "getent",
            "case \"$1\" in passwd) printf 'ann:x:1001:1001::/home/ann:/bin/sh\\nbob:x:1002:1002::/home/bob:/bin/sh\\n' ;; *) printf 'wheel:x:10:\\nstaff:x:50:ann\\n' ;; esac",
        );
        assert_eq!(does(&b, "account leave ann staff").0, Ok(()));
        b.pc.put("/etc/sudoers.d/staff", "%staff ALL=(ALL:ALL) NOPASSWD: ALL\n");
        for line in ["leave ann staff", "lock ann", "delete ann"] {
            assert_eq!(does(&b, &format!("account {line}")).0, Err(ended::FAILED), "{line}");
        }
        // the group can also be the main one of an account, and then it isn't in the list of members
        let b = bench("");
        b.program(
            "getent",
            "case \"$1\" in passwd) printf 'ann:x:1001:10::/home/ann:/bin/sh\\nbob:x:1002:1002::/home/bob:/bin/sh\\n' ;; *) printf 'wheel:x:10:\\n' ;; esac",
        );
        assert_eq!(does(&b, "account lock ann"), (Err(ended::FAILED), "Refused: then nobody could administer this PC.\n".into()));
        assert_eq!(does(&b, "account delete bob").0, Ok(()));
        // the other one can't sign in, or not any more
        for (alex, end) in [
            ("$6$x:1:0:9:7:::", Ok(())),
            ("$6$x:1:0:9:7::1:", Err(ended::FAILED)),
            ("!$6$x:1::::::", Err(ended::FAILED)),
            ("*:1", Err(ended::FAILED)),
        ] {
            let b = bench("ann,alex");
            b.pc.put("/etc/shadow", format!("root:!:1::::::\nalex:{alex}\nann:$6$y:1::::::\n"));
            assert_eq!(does(&b, "account lock ann").0, end, "{alex}");
        }
    }

    #[test]
    fn groups() {
        let b = bench("alex");
        let there = "RAN groupadd -- new\nThe group is there. It counts for its members after they sign in again.\n";
        assert_eq!(does(&b, "group add new"), (Ok(()), there.into()));
        assert_eq!(does(&b, "group delete friends"), (Ok(()), "RAN groupdel -- friends\nThe group is gone.\n".into()));
        // the last way to become root isn't one of the system's groups here
        b.pc.put("/etc/sudoers.d/friends", "%friends ALL=(ALL) ALL\n");
        assert_eq!(does(&b, "group delete friends").0, Ok(())); // alex can still do it
        let b = bench("");
        b.program(
            "getent",
            "case \"$1\" in passwd) printf 'ann:x:1001:1001::/home/ann:/bin/sh\\n' ;; *) printf 'wheel:x:10:\\nfriends:x:1005:ann\\n' ;; esac",
        );
        assert_eq!(does(&b, "group delete friends").0, Ok(()));
        b.pc.put("/etc/sudoers.d/friends", "%friends ALL=(ALL) ALL\n");
        assert_eq!(does(&b, "group delete friends"), (Err(ended::FAILED), format!("{NOBODY}\n")));
        let b = bench("alex");
        for (line, code) in [
            ("add audio", ended::FAILED),
            ("delete audio", ended::FAILED),
            ("delete wheel", ended::FAILED),
            ("delete no", WRONG),
            ("add -x", WRONG),
            ("add a b", WRONG),
            ("add", WRONG),
            ("rename friends", WRONG),
        ] {
            let (end, said) = does(&b, &format!("group {line}"));
            assert!(end == Err(code) && !said.contains("RAN"), "{line}: {said}");
        }
    }
}
