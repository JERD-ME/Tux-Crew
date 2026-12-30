// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Accounts, with made-up accounts. Changes none.

mod common;

use common::{Rig, rig_with};
use crew::accounts;
use crew::secret::Secret;
use egui::{Event, Key, Modifiers};

const PASSWD: &str = "root:x:0:0:root:/root:/bin/bash\nalex:x:1000:1000:Alex:/home/alex:/bin/bash\n\
    ann:x:1500:1500:Ann Example:/home/ann:/bin/bash\nbob:x:1501:1501:Bob:/home/bob:/bin/bash\n";
const GROUP: &str = "root:x:0:\nwheel:x:10:alex,bob\ndocker:x:990:bob\nann:x:1500:\nfamily:x:1600:ann\n";
const LOOK: &str = "look-accounts";
const REST: &str = "Show the rest, with your password…";
const PASSWORD: &str = "correct horse";

fn said(at: i64, name: &str, text: &str) -> String {
    format!(r#"{{"__REALTIME_TIMESTAMP":"{}","SYSLOG_IDENTIFIER":"{name}","MESSAGE":"{text}"}}"#, (1_790_000_000 + at) * 1_000_000)
}

fn session() -> String {
    said(50, "systemd-logind", "New session 3 of user ann.")
}

/// What the admin helper says.
fn rest(rig: &Rig) {
    let journal = (0..25).map(|n| said(n, "sshd", &format!("Failed password for invalid user admin from 198.51.100.4 port {n} ssh2")));
    let lines = ["@@ rules /etc/sudoers", "%wheel ALL=(ALL) ALL", "bob ALL=(ALL) NOPASSWD: ALL", "@@ states", "root locked", "alex set", "ann set"];
    let mut lines: Vec<String> = lines.into_iter().chain(["bob locked", "@@ log"]).map(String::from).collect();
    lines.extend(journal.chain([session()]));
    rig.helper.say(LOOK, 0, &lines.iter().map(String::as_str).collect::<Vec<_>>());
}

fn page_with(passwd: &str, group: &str) -> Rig {
    let (passwd, group) = (passwd.to_string(), group.to_string());
    let mut rig = rig_with(
        |pc| {
            pc.put("/usr/bin/journalctl", "");
            pc.answers(move |cmd| match cmd {
                ["getent", "passwd"] => Some((0, passwd.clone())),
                ["getent", "group"] => Some((0, group.clone())),
                ["journalctl", ..] => Some((0, session())),
                _ => None,
            })
        },
        1120.0,
        1300.0,
    );
    rest(&rig);
    rig.app().go_to("ACCOUNTS");
    rig.read("the accounts", |lines| lines.iter().any(|l| l.starts_with("root, ")));
    rig.picture("accounts1");
    rig
}

fn page() -> Rig {
    page_with(PASSWD, GROUP)
}

fn unlocked() -> Rig {
    let mut rig = page();
    rig.press(REST);
    rig.read("the rules", |lines| lines.iter().any(|l| l.contains("NOPASSWD") || l.contains("Without a password")));
    rig.picture("accounts2");
    rig
}

fn has(rig: &Rig, line: &str) -> bool {
    rig.lines().iter().any(|l| l.starts_with(line))
}

/// Answers the question, and waits until the list was read again.
fn yes(rig: &mut Rig, question: &str) {
    let before = rig.helper.asked().len();
    rig.asks(question);
    rig.answer("y");
    let helper = rig.helper.clone();
    rig.until("the step has run, and the list was read again", move |app| helper.asked().len() == before + 2 && app.bridge.job.is_none());
}

#[test]
fn who_there_is_and_what_needs_the_password() {
    let mut rig = page();
    assert!(has(&rig, "ann, Account, Ann Example") && has(&rig, "alex, Administrator, you, Alex"), "{:#?}", rig.lines());
    assert!(has(&rig, "docker, Its members can take over the PC, bob") && has(&rig, "family, Group, ann") && has(&rig, "People (4)"));
    assert!(rig.sees("need your password") && !rig.sees("198.51"));
    rig.press(REST);
    rig.read("the rest", |lines| lines.iter().any(|l| l.starts_with("198.51.100.4, 25 tries, the last one ")));
    rig.picture("accounts3");
    assert!(has(&rig, "ann, Normal account, Ann Example"), "{:#?}", rig.lines()); // now the rules are known
    assert!(has(&rig, "bob, Without a password, ALL") && has(&rig, "Group wheel, With a password, ALL"), "{:#?}", rig.lines());
    assert!(!rig.sees("need your password") && !rig.sees(REST) && !rig.output().contains("NOPASSWD"));
    rig.choose("bob, Without");
    assert!(rig.sees("/etc/sudoers:\nbob ALL=(ALL) NOPASSWD: ALL\nAny program that this account runs"));
}

#[test]
fn groups_of_the_list_can_be_folded() {
    let mut rig = page();
    rig.choose("Ann Example");
    rig.key(Key::ArrowLeft); // up to the heading, and that closes with the next one
    assert!(!rig.can_use("Delete account…"));
    rig.key(Key::ArrowLeft);
    assert!(has(&rig, "People (4)") && !has(&rig, "ann, Account") && has(&rig, "family, "), "{:#?}", rig.lines());
    rig.press("Rescan");
    rig.read("the list", |lines| lines.len() > 3);
    assert!(!has(&rig, "ann, Account"));
    rig.press("People (4)");
    assert!(has(&rig, "ann, Account"));
}

#[test]
fn buttons_fit_the_account() {
    let mut rig = unlocked();
    assert!(!rig.can_use("Change password…") && rig.can_use("New account…"));
    rig.choose("Ann Example");
    for name in ["Change password…", "Make administrator…", "Put into a group…", "Take out of a group…", "Lock account…", "Delete account…"]
    {
        assert!(rig.can_use(name), "{name}");
    }
    assert!(!rig.can_use("Take admin rights away…") && !rig.can_use("Unlock account…"));
    rig.choose("you"); // nobody locks themselves out
    for name in ["Lock account…", "Delete account…", "Take admin rights away…", "Make administrator…", "Take out of a group…"] {
        assert!(!rig.can_use(name), "{name}");
    }
    assert!(rig.can_use("Change password…"));
    rig.choose("root, ");
    assert!(!rig.can_use("Change password…") && !rig.can_use("Delete account…"));
    rig.choose("bob, Administrator, locked");
    assert!(rig.can_use("Unlock account…") && !rig.can_use("Lock account…") && rig.can_use("Take admin rights away…"));
}

/// Such as one that is only for SSH keys. It isn't locked.
#[test]
fn an_account_without_a_password_can_still_be_locked() {
    let mut rig = page();
    rig.helper.say(LOOK, 0, &["@@ states", "ann closed", "@@ log"]);
    rig.press(REST);
    rig.read("the rest", |lines| lines.iter().any(|l| l.starts_with("ann, Normal account, no sign-in with a password")));
    rig.choose("Ann Example");
    assert!(rig.can_use("Unlock account…") && rig.can_use("Lock account…") && rig.sees("An SSH key can still open it."));
}

#[test]
fn an_administrator_only_after_a_yes() {
    let mut rig = unlocked();
    rig.choose("Ann Example");
    rig.press("Make administrator…");
    rig.asks("Make ann an administrator?");
    assert!(rig.warned("everything on this PC") && !rig.warned("aren't read yet") && !rig.can_use("Delete account…"));
    rig.answer("n");
    rig.idle();
    assert_eq!(rig.helper.asked(), [LOOK]);
    rig.press("Make administrator…");
    yes(&mut rig, "Make ann an administrator?");
    assert_eq!(rig.helper.asked(), [LOOK, "account join ann wheel", LOOK]);
    rig.choose("bob, Administrator");
    rig.press("Take admin rights away…");
    rig.asks("Take the admin rights of bob away?");
    assert!(rig.warned("in /etc/sudoers still gives this account all rights"), "{}", rig.output());
    yes(&mut rig, "Take the admin rights of bob away?");
    assert!(rig.helper.asked().contains(&"account leave bob wheel".into()));
    rig.choose("bob, Administrator");
    rig.press("Unlock account…");
    rig.asks("Unlock the account bob?");
    assert!(!rig.output().contains("old password"));
    yes(&mut rig, "Unlock the account bob?");
    rig.press("Delete account…");
    rig.asks("Delete the account bob?");
    assert!(rig.warned("files stay in /home/bob") && rig.warned("can get the same number"));
    yes(&mut rig, "Delete the account bob?");
    let asked = rig.helper.asked();
    assert!(asked.contains(&"account unlock bob".into()) && asked.contains(&"account delete bob".into()), "{asked:?}");
}

/// As long as nobody has read the rules, the page can't say what else gives an account these rights.
#[test]
fn admin_rights_while_the_rules_are_not_known() {
    let mut rig = page();
    rig.choose("bob, Administrator");
    rig.press("Take admin rights away…");
    rig.asks("Take the admin rights of bob away?");
    assert!(rig.warned("The rules for administrators aren't read yet, and one of them can still give this account all rights."), "{}", rig.output());
    rig.answer("n");
    rig.idle();
    rig.choose("Ann Example");
    rig.press("Make administrator…");
    rig.asks("Make ann an administrator?");
    assert!(rig.warned("so it isn't sure that the group wheel gives these rights."), "{}", rig.output());
    rig.answer("n");
}

/// Everybody's main group is the same on some systems, and nobody can be taken out of it.
#[test]
fn not_out_of_the_main_group() {
    let mut rig = page_with("root:x:0:0:root:/root:/bin/bash\nann:x:1500:100:Ann Example:/home/ann:/bin/bash\n", "root:x:0:\nusers:x:100:\n");
    rig.choose("Ann Example");
    assert!(rig.sees("Groups: users") && rig.can_use("Change password…") && !rig.can_use("Take out of a group…"));
    let (passwd, group) = ("root:x:0:0:root:/root:/bin/bash\nbob:x:1501:10:Bob:/home/bob:/bin/bash\n", "root:x:0:\nwheel:x:10:\n");
    let mut rig = page_with(passwd, group);
    rig.choose("bob, Administrator");
    assert!(rig.can_use("Lock account…") && !rig.can_use("Take admin rights away…"));
}

/// Some accounts may read the log of the system, and a PC that others try to get into has long lists.
#[test]
fn sign_ins_without_the_password() {
    let from = |n: i64, place: i64| said(n, "sshd", &format!("Failed password for root from 198.51.{}.{} port 1 ssh2", place / 200, place % 200));
    // one place tried it often, and long ago
    let log: Vec<String> = (0..30).map(|n| from(n, 1)).chain((0..220).map(|n| from(100 + n, 2 + n))).chain([session()]).collect();
    let log = log.join("\n");
    let mut rig = rig_with(
        |pc| {
            pc.put("/usr/bin/journalctl", "");
            pc.put("/var/log/journal/x/system.journal", "x");
            pc.answers(move |cmd| match cmd {
                ["getent", "passwd"] => Some((0, PASSWD.into())),
                ["getent", "group"] => Some((0, GROUP.into())),
                ["journalctl", ..] => Some((0, log.clone())),
                _ => None,
            })
        },
        1120.0,
        1300.0,
    );
    rig.app().go_to("ACCOUNTS");
    rig.read("the accounts", |lines| lines.iter().any(|l| l.starts_with("root, ")));
    assert!(rig.sees("The rules for administrators and the keys of other accounts need your password."), "{:?}", rig.lines());
    assert!(rig.sees("21 more places with failed sign-ins aren't shown."));
    assert!(has(&rig, "Failed sign-ins of the last 30 days (200)"));
    rig.choose("198.51.0.1, 30 tries");
}

#[test]
fn into_a_group_and_out_of_one() {
    let mut rig = unlocked();
    rig.choose("Ann Example");
    rig.press("Put into a group…");
    assert!(rig.sees("Put ann into a group"));
    rig.press("Group");
    assert!(has(&rig, "docker") && rig.lines().contains(&"wheel".into()) && !rig.lines().contains(&"family".into()), "{:#?}", rig.lines());
    rig.press("docker");
    rig.press("Go on");
    rig.asks("Put ann into the group docker?");
    assert!(rig.warned("take over the PC") && !rig.sees("Go on"));
    yes(&mut rig, "Put ann into the group docker?");
    rig.press("Take out of a group…");
    rig.press("Go on");
    yes(&mut rig, "Take ann out of the group family?");
    let asked = rig.helper.asked();
    assert!(asked.contains(&"account join ann docker".into()) && asked.contains(&"account leave ann family".into()), "{asked:?}");
    rig.press("New group…");
    rig.write("Name", "family");
    rig.key(Key::Enter);
    assert!(rig.sees("There is already one of that name."));
    rig.write("Name", "friends");
    rig.key(Key::Enter);
    yes(&mut rig, "Create the group friends?");
    rig.choose("family, ");
    rig.press("Delete group…");
    yes(&mut rig, "Delete the group family?");
    let asked = rig.helper.asked();
    assert!(asked.contains(&"group add friends".into()) && asked.contains(&"group delete family".into()), "{asked:?}");
}

#[test]
fn a_new_account_and_its_password_stays_unseen() {
    let mut rig = unlocked();
    rig.press("New account…");
    rig.write("Name", "Carl");
    rig.press("Create");
    assert!(rig.sees("A name begins with a small letter"));
    rig.write("Name", "carl");
    rig.write("Full name", "Carl  Example");
    rig.write("Password", "short");
    rig.press("Create");
    wait_for(&mut rig, "A password needs at least 8 characters.");
    rig.write("Password", PASSWORD);
    rig.write("The same again", "correct hoarse");
    rig.press("Create");
    wait_for(&mut rig, "The two passwords aren't the same.");
    rig.write("The same again", PASSWORD);
    assert!(!rig.sees(PASSWORD)); // not even for a screen reader
    rig.press("Create");
    rig.asks("Create the account carl?");
    assert!(!rig.sees("The same again"));
    rig.answer("n");
    rig.idle();
    // the names are still there, and the password isn't
    rig.press("New account…");
    assert!(rig.sees("Carl  Example"));
    rig.press("Create");
    wait_for(&mut rig, "A password needs at least 8 characters.");
    rig.write("Password", PASSWORD);
    rig.write("The same again", PASSWORD);
    rig.press("Create");
    yes(&mut rig, "Create the account carl?");
    let sent = rig.helper.asked().into_iter().find(|a| a.starts_with("account add")).unwrap();
    let words: Vec<&str> = sent.split(' ').collect();
    assert!(
        words[..3] == ["account", "add", "carl"]
            && words[4..] == ["-", "Carl", "Example"]
            && accounts::fits(&Secret::new(PASSWORD), &Secret::new(words[3])),
        "{sent}"
    );
    assert!(rig.keeps_unseen(&[PASSWORD, words[3], "account add"]) > 0, "the history is written");
    assert!(crew::history::runs(&rig.pc)[0].headline.contains("Create the account carl: done"));
    rig.press("New account…"); // after it was made, nothing is left of it
    assert!(!rig.sees("Carl  Example"));
}

fn wait_for(rig: &mut Rig, text: &str) {
    for _ in 0..400 {
        if rig.sees(text) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        rig.frames(1);
    }
    panic!("nowhere: {text}");
}

#[test]
fn a_password_is_gone_when_the_page_is_left_or_the_fields_are_closed() {
    let mut rig = unlocked();
    rig.choose("Ann Example");
    rig.press("Change password…");
    assert!(rig.sees("New password for ann"));
    let fill = |rig: &mut Rig| {
        rig.write("Password", PASSWORD);
        rig.write("The same again", PASSWORD);
    };
    fill(&mut rig);
    rig.app().go_to("LOGS");
    rig.frames(3);
    rig.app().go_to("ACCOUNTS");
    rig.frames(3);
    rig.press("Change");
    wait_for(&mut rig, "A password needs at least 8 characters.");
    fill(&mut rig);
    rig.press("Cancel");
    assert!(!rig.sees("New password for ann"));
    rig.press("Change password…");
    for name in ["Password", "The same again"] {
        rig.press(name);
        let modifiers = Modifiers::CTRL | Modifiers::COMMAND;
        rig.window.input_mut().events.push(Event::Key { key: Key::Z, physical_key: None, pressed: true, repeat: false, modifiers });
        rig.frames(2);
    }
    rig.press("Change");
    wait_for(&mut rig, "A password needs at least 8 characters.");
    fill(&mut rig);
    rig.key(Key::Enter);
    rig.asks("Change the password of ann?");
    assert!(rig.sees("Saved passwords in KDE Wallet"));
    yes(&mut rig, "Change the password of ann?");
    assert!(rig.helper.asked().iter().any(|a| a.starts_with("account password ann $")));
}

#[test]
fn what_is_wrong_with_the_accounts_stands_out() {
    let mut rig = page_with(&format!("{PASSWD}toor:x:0:0::/root:/bin/sh\nold user:x:1502:1502::/home/old:/bin/sh\n"), "root:x:0:\n");
    assert!(rig.sees("More than one account has the rights of root: root, toor."));
    if rig.lines().iter().any(|l| l.starts_with("old user")) {
        rig.choose("old user"); // the admin helper would refuse such a name
        assert!(!rig.can_use("Delete account…") && !rig.can_use("Change password…"));
    }
    rig.choose("Ann Example");
    rig.press("Put into a group…");
    assert!(rig.sees("There is no other group. Make a new one first."));
    rig.press("New account…");
    rig.write("Name", "carl");
    rig.press("May administer this PC");
    rig.press("Create");
    assert!(rig.sees("This system has no group for administrators."));
}
