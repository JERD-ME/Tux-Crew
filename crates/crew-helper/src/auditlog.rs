// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The log of the kernel's audit, which auditd writes. What is watched stands in a file of its own next to the other rules, and the tools of the audit
//! put them together.

use std::collections::HashMap;
use std::fmt::Write;

use crew_base::auditlog::{FILE, FOLDER, KEY, OWN, SETS, Set, can_watch};
use crew_base::text::reason;
use crew_base::{base64, ended};

use crate::helper::{Helper, Step, WRONG};
use crate::own::Own;
use crate::run::How;

/// What is worth a look. Services that start and stop, and each program that asks for a password and gets it right, would fill the list.
const KINDS: &str = "USER_LOGIN,USER_AUTH,USER_CMD,ADD_USER,DEL_USER,ADD_GROUP,DEL_GROUP,USER_MGMT,USER_CHAUTHTOK,GRP_MGMT,GRP_CHAUTHTOK,ACCT_LOCK,\
     ACCT_UNLOCK,CONFIG_CHANGE,DAEMON_END,MAC_STATUS,MAC_CONFIG_CHANGE,ANOM_PROMISCUOUS,ANOM_LOGIN_FAILURES,ANOM_ROOT_TRANS,SYSCALL";
/// Older versions don't know all of the names above.
const FEWER_KINDS: &str = "USER_LOGIN,USER_AUTH,USER_CMD,ADD_USER,DEL_USER,ADD_GROUP,DEL_GROUP,USER_CHAUTHTOK,CONFIG_CHANGE,DAEMON_END,MAC_STATUS,\
     ANOM_PROMISCUOUS,ANOM_LOGIN_FAILURES,SYSCALL";
/// What stands in the first line of the answer.
const COLUMNS: &str = "NODE,EVENT,DATE,TIME,YEAR,MONTH,DAY,WEEKDAY,HOUR,MILLI,GMT_OFFSET,SERIAL_NUM,EVENT_KIND,SESSION,SUBJ_PRIME,SUBJ_SEC,SUBJ_KIND,\
     ACTION,RESULT,OBJ_PRIME,OBJ_SEC,OBJ_KIND,HOW,KEY";
/// What the kind of an object can be there, as far as a program can have to do with it.
const OBJECTS: [&str; 12] =
    ["file", "directory", "symlink", "socket", "fifo", "process", "service", "account", "user-session", "file-system", "software", "system"];
/// The app shows no more lines than this.
const MOST: usize = 1500;

/// All rules of the folder put together.
const WHOLE: &str = "/etc/audit/audit.rules";

/// What this app watches.
#[derive(Default, Debug, PartialEq)]
struct Watched {
    sets: Vec<&'static str>,
    /// Each with whether reading counts, too.
    own: Vec<(String, bool)>,
}

impl Watched {
    fn of(text: &str) -> Watched {
        let mut all = Watched::default();
        for line in text.lines().filter(|line| !line.starts_with('#')) {
            let field = |name: &str| line.split_whitespace().find_map(|word| word.strip_prefix(name)?.strip_prefix('='));
            let Some(name) = field("key").and_then(|key| key.strip_prefix(KEY)) else { continue };
            if name == OWN {
                let Some(path) = field("path").or(field("dir")).filter(|path| can_watch(path)) else { continue };
                all.own.push((path.into(), field("perm") == Some("rwa")));
            } else if let Some(set) = SETS.iter().find(|set| set.name == name && !all.sets.contains(&set.name)) {
                all.sets.push(set.name);
            }
        }
        all
    }

    fn is_empty(&self) -> bool {
        self.sets.is_empty() && self.own.is_empty()
    }

    /// blind: another file switches the watching of programs off, which is the usual state on Fedora.
    fn rules(&self, h: &Helper, blind: bool) -> String {
        let mut text = String::from("## Written by Tux Crew: what its page \"Audit log\" watches. The page changes this file.\n");
        // a rule that the kernel refuses must not keep the others from being loaded, or the audit from starting
        text += "-i\n";
        if blind {
            text += "-d task,never\n";
        }
        let mut watch = |path: &str, reads: bool, name: &str| {
            // the kernel doesn't follow a link, and would only see that the link itself changes
            let real = real(h, path);
            let path = real.as_deref().filter(|real| can_watch(real)).unwrap_or(path);
            let kind = if h.pc.path(path).is_dir() { "dir" } else { "path" };
            let path = if path.len() > 1 { path.trim_end_matches('/') } else { path };
            let _ = writeln!(text, "-a always,exit -F {kind}={path} -F perm={} -F key={KEY}{name}", if reads { "rwa" } else { "wa" });
        };
        let there = |set: &&'static Set| self.sets.contains(&set.name);
        for set in SETS.iter().filter(there) {
            set.paths.iter().filter(|path| h.pc.exists(path)).for_each(|path| watch(path, false, set.name));
        }
        self.own.iter().for_each(|(path, reads)| watch(path, *reads, OWN));
        for set in SETS.iter().filter(there).filter(|set| !set.calls.is_empty()) {
            let calls: String = set.calls.iter().map(|call| format!(" -S {call}")).collect();
            for arch in if cfg!(target_arch = "x86_64") { &["b64", "b32"][..] } else { &["b64"] } {
                let _ = writeln!(text, "-a always,exit -F arch={arch}{calls} -F auid>=1000 -F auid!=unset -F key={KEY}{}", set.name);
            }
        }
        text
    }
}

/// Where a path leads to.
fn real(h: &Helper, path: &str) -> Option<String> {
    let real = std::fs::canonicalize(h.pc.path(path)).ok()?;
    h.pc.shown(&real).to_str().map(String::from)
}

fn ours(h: &Helper) -> String {
    Own::open(&h.pc, FOLDER).and_then(|folder| folder.read(FILE)).unwrap_or_default()
}

/// Do the other rules switch the watching of programs off?
fn is_blind(h: &Helper) -> bool {
    let rules = |path: &std::path::PathBuf| path.extension().is_some_and(|end| end == "rules") && path.file_name().is_none_or(|name| name != FILE);
    let line = |line: &str| {
        let words: Vec<&str> = line.split_whitespace().collect();
        words.len() == 2 && ["-a", "-A"].contains(&words[0]) && ["task,never", "never,task"].contains(&words[1])
    };
    h.pc.list(FOLDER).iter().filter(|path| rules(path)).any(|path| h.pc.read(h.pc.shown(path)).is_some_and(|text| text.lines().any(line)))
}

/// 0: off. 1: on. 2: on, and nothing can be changed before the next start. None: the kernel doesn't answer.
fn state(h: &Helper) -> Option<(u32, String)> {
    let said = h.ask(&["auditctl", "-s"]);
    let text = said.text();
    let on = text.lines().find_map(|line| line.trim().strip_prefix("enabled ")?.trim().parse().ok()).filter(|_| said.worked())?;
    Some((on, text))
}

/// look-audit: what it watches, and what happened in the last seven days.
pub fn look(h: &mut Helper, _: &[&str]) -> Step {
    match state(h) {
        None => h.say("@@ silent"),
        Some((on, text)) => {
            h.say(format!("@@ state {on}"));
            for line in text.lines().filter(|line| ["lost ", "backlog "].iter().any(|word| line.starts_with(word))) {
                h.say(line);
            }
            let rules = h.ask(&["auditctl", "-l"]);
            let there: Vec<String> = rules.lines();
            let has = |line: &str, key: &str| line.split_whitespace().any(|word| word.strip_prefix("key=").or(word.strip_prefix("-k")) == Some(key));
            let watched = Watched::of(&ours(h));
            // "-w /etc/passwd -p wa -k key" in older versions: there, the key is a word of its own
            let is_in = |line: &str, key: &str| has(line, key) || line.split_whitespace().any(|word| word == key);
            let gone = |key: &str| rules.worked() && !there.iter().any(|line| is_in(line, key));
            watched.sets.iter().filter(|name| gone(&format!("{KEY}{name}"))).for_each(|name| h.say(format!("@@ missing {name}")));
            let own = format!("{KEY}{OWN}");
            let names = |line: &str, path: &str| {
                line.split_whitespace().any(|word| word.strip_prefix("path=").or(word.strip_prefix("dir=")).unwrap_or(word) == path)
            };
            let refused = |path: &&(String, bool)| !there.iter().any(|line| is_in(line, &own) && names(line, &path.0));
            let refused: Vec<_> = watched.own.iter().filter(refused).filter(|_| rules.worked()).collect();
            if !refused.is_empty() {
                h.say("@@ refused");
                refused.iter().for_each(|(path, _)| h.row(&[path]));
            }
            let others = there.iter().filter(|line| line.starts_with('-') && !line.contains(KEY)).count();
            h.say(format!("@@ others {others}"));
        }
    }
    if !h.systemd_says("is-active", "auditd.service") {
        h.say("@@ off");
    }
    let watched = Watched::of(&ours(h));
    h.say("@@ sets");
    watched.sets.iter().for_each(|name| h.say(name));
    h.say("@@ own");
    watched.own.iter().for_each(|(path, reads)| h.row(&[if *reads { "all" } else { "changes" }, path]));
    events(h);
    Ok(())
}

/// Things that are the same are one line: how often, and when for the first and the last time.
struct Event {
    many: u32,
    first: i64,
    last: i64,
}

fn events(h: &Helper) {
    let ask = |kinds: &str| {
        let how = How { limit: 120.0, ends_with_pc: true, ..How::default() };
        h.ask_how(&["ausearch", "--input-logs", "--format", "csv", "--extra-keys", "--extra-time", "-ts", "week-ago", "-m", kinds], how)
    };
    let mut said = ask(KINDS);
    if !said.worked() && said.text().trim().is_empty() {
        said = ask(FEWER_KINDS);
    }
    let text = said.text();
    let mut lines = text.lines();
    if !lines.next().is_some_and(|line| line.trim() == COLUMNS) {
        // without anything to find, there isn't even the first line. It ends in the same way when it can't read the log
        let nothing = said.code == 1 && String::from_utf8_lossy(&said.errors).contains("<no matches>");
        return h.say(if nothing { "@@ events" } else { "@@ no-events" });
    }
    if !said.worked() {
        h.say("@@ cut"); // it begins with the oldest, so the newest are missing
    }
    h.say("@@ events");
    let mut found: HashMap<[&str; 8], Event> = HashMap::new();
    for line in lines {
        let Some((what, at)) = event(line) else { continue };
        let one = found.entry(what).or_insert(Event { many: 0, first: at, last: at });
        (one.many, one.first, one.last) = (one.many + 1, one.first.min(at), one.last.max(at));
    }
    let mut all: Vec<_> = found.into_iter().collect();
    all.sort_by(|a, b| b.1.last.cmp(&a.1.last).then(a.0.cmp(&b.0)));
    for (what, event) in all.iter().take(MOST) {
        let numbers = [event.many.to_string(), event.first.to_string(), event.last.to_string()];
        h.row(&numbers.iter().map(String::as_str).chain(what.iter().copied()).collect::<Vec<_>>());
    }
    if all.len() > MOST {
        h.say(format!("@@ more {}", all.len() - MOST));
    }
}

/// Kind, who, with whose rights, what, how it ended, to what, with what, and the name of the rule. Nothing is quoted in these lines, so a comma in the
/// name of a file looks like the end of a column. There can only be one in the middle: the columns before and after it have none.
fn event(line: &str) -> Option<([&str; 8], i64)> {
    const BEFORE: usize = 19;
    const AFTER: usize = 4;
    let before: Vec<&str> = line.splitn(BEFORE + 1, ',').collect();
    let rest = *before.get(BEFORE)?;
    let mut after: Vec<&str> = rest.rsplitn(AFTER + 1, ',').collect();
    if after.len() <= AFTER {
        return None;
    }
    after.reverse();
    let [mut object, _, _, mut how, key] = after[..] else { return None };
    // somebody can put commas into the name of their own program, so that another one seems to have done it. Then all of it is shown as it is
    let commas: Vec<&str> = object.split(',').collect();
    if commas.iter().zip(commas.iter().skip(1)).any(|(kind, next)| OBJECTS.contains(kind) && next.starts_with('/')) {
        (object, how) = (rest, "");
    }
    let (kind, who, right, action, result) = (before[1], before[14], before[15], before[17], before[18]);
    // that one asked for the password and got it right is part of what comes next: a sign-in or a command
    let dull = kind == "USER_AUTH" && result == "success" || kind == "SYSCALL" && key.trim().is_empty();
    (!dull).then(|| time(&before)).flatten().map(|at| ([kind, who, right, action, result, object.trim(), how.trim(), key.trim()], at))
}

/// In seconds since 1970.
fn time(columns: &[&str]) -> Option<i64> {
    let number = |text: &str| text.trim().parse::<i64>().ok();
    let (year, month, day) = (number(columns[4])?, number(columns[5])?, number(columns[6])?);
    let mut clock = columns[3].split(':').map(number);
    let seconds = clock.next()?? * 3600 + clock.next()?? * 60 + clock.next()??;
    let zone = columns[10].trim();
    let (hours, minutes) = zone.trim_start_matches(['+', '-']).split_once(':')?;
    let zone = (number(hours)? * 3600 + number(minutes)? * 60) * if zone.starts_with('-') { -1 } else { 1 };
    // the days since 1970, with the years beginning in March: then the odd day is at the end
    let (year, month) = if month <= 2 { (year - 1, month + 9) } else { (year, month - 3) };
    let days = 365 * year + year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400) + (153 * month + 2) / 5 + day - 1 - 719_468;
    Some(days * 86400 + seconds - zone)
}

/// audit set <name> <on|off> | audit path <path in base64> <changes|all|off> | audit nothing
pub fn change(h: &mut Helper, words: &[&str]) -> Step {
    h.needs(&["auditctl", "augenrules"])?;
    let before = ours(h);
    let mut watched = Watched::of(&before);
    match *words {
        ["nothing"] => watched = Watched::default(),
        ["set", name, on @ ("on" | "off")] => {
            let Some(set) = SETS.iter().find(|set| set.name == name) else { return h.unsupported() };
            watched.sets.retain(|one| *one != name);
            if on == "on" {
                watched.sets.push(set.name);
            }
        }
        ["path", path, what @ ("changes" | "all" | "off")] => {
            let path = base64::decode(path).and_then(|path| String::from_utf8(path).ok());
            let Some(path) = path.filter(|path| can_watch(path)) else {
                return h.end(WRONG, "Refused: the audit can't watch that. Its path has a space or a special character, or it is a place where something changes all the time.");
            };
            let path = match real(h, &path) {
                _ if what == "off" => path,
                None => return h.end(ended::MISSING, format!("{path} isn't there.")),
                Some(real) if !can_watch(&real) => return h.end(WRONG, format!("Refused: {path} leads to {real}, and the audit can't watch that.")),
                Some(real) => {
                    if real != path.trim_end_matches('/') {
                        h.say(format!("{path} leads to {real}."));
                    }
                    real
                }
            };
            watched.own.retain(|(one, _)| *one != path);
            if what != "off" {
                watched.own.push((path, what == "all"));
            }
        }
        _ => return h.unsupported(),
    }
    let blind = is_blind(h);
    store(h, (!watched.is_empty()).then(|| watched.rules(h, blind)), &before)?;
    if state(h).is_some_and(|(on, _)| on == 2) {
        h.say("The audit is locked until the PC starts again. What was changed here counts from then on.");
    } else if blind && !watched.is_empty() && !before.contains("\n-d task,never") {
        h.say("The rules of your system didn't let the audit look at programs until now. Those that run already are only watched after the next start of the PC.");
    }
    Ok(())
}

/// Writes the file and loads all rules again. If that fails, everything is as it was before. None: the file goes away.
fn store(h: &Helper, text: Option<String>, before: &str) -> Step {
    let shown = format!("{FOLDER}/{FILE}");
    let folder = Own::open(&h.pc, FOLDER).or_else(|e| h.end(ended::FAILED, format!("{FOLDER}: {}. Nothing has changed.", reason(&e))))?;
    h.spare(&[shown.as_ref()])?;
    // the audit's own tool writes its file anew from that folder, and only keeps one copy of what was there
    let by_hand = |text: String| {
        !text.starts_with("## This file is automatically generated")
            && text.lines().any(|line| line.trim_start().starts_with("-a") || line.trim_start().starts_with("-w"))
    };
    if before.is_empty() && h.pc.read(WHOLE).is_some_and(by_hand) {
        let why = format!("{WHOLE} has rules that somebody wrote by hand, and loading others from {FOLDER} would overwrite them.");
        return h.end(ended::KEPT, format!("{why} Nothing has changed. Move them into a file in {FOLDER} first."));
    }
    let write = |text: Option<&str>| match text {
        Some(text) => folder.put(FILE, 0o640, text),
        None if folder.has(FILE) => folder.remove(FILE),
        None => Ok(()),
    };
    if let Err(e) = write(text.as_deref()) {
        return h.end(ended::FAILED, format!("{shown}: {}. Nothing has changed.", reason(&e)));
    }
    h.say(format!("{} {shown}", if text.is_some() { "Written:" } else { "Not there any more:" }));
    if h.run(&["augenrules", "--load"]) {
        return Ok(());
    }
    let back = write(Some(before).filter(|text| !text.is_empty())).is_ok() && h.run(&["augenrules", "--load"]);
    h.end(
        ended::FAILED,
        if back {
            "The audit can't use that. It watches the same as before."
        } else {
            "The audit can't use that, and going back didn't work, either."
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    const HEAD: &str = "NODE,EVENT,DATE,TIME,YEAR,MONTH,DAY,WEEKDAY,HOUR,MILLI,GMT_OFFSET,SERIAL_NUM,EVENT_KIND,SESSION,SUBJ_PRIME,SUBJ_SEC,SUBJ_KIND,ACTION,RESULT,OBJ_PRIME,OBJ_SEC,OBJ_KIND,HOW,KEY";

    fn line(kind: &str, clock: &str, end: &str) -> String {
        format!(",{kind},12/31/26,{clock},2026,12,31,4,15,300,+00:00,160,x,3,{end}")
    }

    #[test]
    fn times() {
        let at = |line: &str| time(&line.split(',').collect::<Vec<_>>());
        assert_eq!(at(",USER_AUTH,12/31/26,15:13:30,2026,12,31,4,15,200,+00:00"), Some(1_798_730_010));
        assert_eq!(at(",USER_AUTH,12/31/26,09:13:30,2026,12,31,4,9,200,-06:00"), Some(1_798_730_010));
        assert_eq!(at(",X,02/29/28,00:00:00,2028,02,29,2,0,0,+05:30"), Some(1_835_395_200 - 19800));
        assert_eq!(at(",X,,,,,,,,,"), None);
    }

    #[test]
    fn commas_in_the_middle() {
        let text = line("USER_CMD", "15:13:30", "alex,alex,user-acct,ran-command,success,cut -d, -f1,2 a,,process,/usr/bin/sudo,");
        let (what, _) = event(&text).unwrap();
        assert_eq!(what, ["USER_CMD", "alex", "alex", "ran-command", "success", "cut -d, -f1,2 a", "/usr/bin/sudo", ""]);
        assert!(event("a,b,c").is_none() && event("").is_none());
        // the program is called "/tmp/x,,user-session,/usr/bin/su"
        let text = line("SYSCALL", "15:13:30", "alex,alex,user-acct,opened-file,success,/etc/shadow,77,file,/tmp/x,,user-session,/usr/bin/su,key");
        let (what, _) = event(&text).unwrap();
        assert_eq!((what[5], what[6]), ("/etc/shadow,77,file,/tmp/x,,user-session,/usr/bin/su,key", ""));
    }

    #[test]
    fn what_happened() {
        let b = Bench::new();
        let mut h = b.helper();
        let same = "alex,root,privileged-acct,opened-file,success,/etc/sudoers.d/x,77,file,/usr/bin/vim,tux-crew-admin";
        let rows = [
            HEAD.to_string(),
            line("USER_AUTH", "15:13:30", "alex,alex,user-acct,authenticated,success,alex,,user-session,/usr/bin/sudo,"),
            line("SYSCALL", "15:14:00", same),
            line("SYSCALL", "15:14:09", same),
            line("SYSCALL", "15:14:10", "alex,root,privileged-acct,opened-file,success,/x,77,file,/usr/bin/vim,"),
            line("USER_AUTH", "15:15:00", "system,root,privileged-acct,authenticated,failed,alex,,user-session,/usr/sbin/sshd,"),
        ];
        b.pc.put("/rows", rows.join("\n"));
        b.program("auditctl", "case $1 in -s) echo 'enabled 1'; echo 'failure 1'; echo 'lost 3';; -l) echo '-w /etc/passwd -p wa -k tux-crew-accounts'; echo '-a always,exit -S all -F key=x';; esac");
        b.program("ausearch", &format!("/bin/cat {}", b.pc.path("/rows").display()));
        b.program("systemctl", "exit 3");
        b.pc.put(
            "/etc/audit/rules.d/tux-crew.rules",
            "-a always,exit -F path=/etc/passwd -F perm=wa -F key=tux-crew-accounts\n-a always,exit -F dir=/srv -F perm=rwa -F key=tux-crew-own\n",
        );
        h.act("look-audit").unwrap();
        assert_eq!(
            b.said(),
            "@@ state 1\nlost 3\n@@ refused\n/srv\n@@ others 1\n@@ off\n@@ sets\naccounts\n@@ own\nall\t/srv\n@@ events\n\
             1\t1798730100\t1798730100\tUSER_AUTH\tsystem\troot\tauthenticated\tfailed\talex\t/usr/sbin/sshd\t\n\
             2\t1798730040\t1798730049\tSYSCALL\talex\troot\topened-file\tsuccess\t/etc/sudoers.d/x\t/usr/bin/vim\ttux-crew-admin\n"
        );
        // the rules are there, and it took too long
        b.program("auditctl", "case $1 in -s) echo 'enabled 1';; -l) echo '-a always,exit -F dir=/srv -F perm=rwa -F key=tux-crew-own';; esac");
        b.program("ausearch", &format!("/bin/cat {}; exit 1", b.pc.path("/rows").display()));
        h.act("look-audit").unwrap();
        let said = b.said();
        assert!(said.starts_with("@@ state 1\n@@ missing accounts\n@@ others 0\n") && said.contains("\n@@ cut\n@@ events\n1\t"), "{said}");
        b.program("auditctl", "exit 255");
        b.program("ausearch", "echo '<no matches>' >&2; exit 1");
        h.act("look-audit").unwrap();
        assert_eq!(b.said(), "@@ silent\n@@ off\n@@ sets\naccounts\n@@ own\nall\t/srv\n@@ events\n");
        b.program("ausearch", "echo 'Error opening config file (Permission denied)' >&2; exit 1");
        h.act("look-audit").unwrap();
        assert!(b.said().ends_with("\n@@ no-events\n"));
    }

    const OURS: &str = "/etc/audit/rules.d/tux-crew.rules";

    fn bench() -> Bench {
        let b = Bench::new();
        b.pc.put("/etc/audit/rules.d/audit.rules", "-D\n-a task,never\n");
        b.pc.put("/etc/passwd", "");
        b.pc.put("/etc/sudoers.d/x", "");
        b.program("auditctl", "echo 'enabled 1'");
        b.program("augenrules", "echo LOADED");
        b
    }

    #[test]
    fn sets_and_paths() {
        let b = bench();
        let mut h = b.helper();
        let rules = || b.pc.read(OURS).unwrap_or_default();
        assert_eq!(h.act("audit set accounts on"), Ok(()));
        let said = b.said();
        assert!(said.contains("LOADED") && said.contains("after the next start"), "{said}");
        assert!(rules().ends_with("\n-i\n-d task,never\n-a always,exit -F path=/etc/passwd -F perm=wa -F key=tux-crew-accounts\n"), "{}", rules());
        assert_eq!(h.act("audit set admin on"), Ok(()));
        assert!(rules().contains("-F dir=/etc/sudoers.d -F") && !rules().contains("/etc/doas.conf") && !b.said().contains("after the next start"));
        assert_eq!(h.act("audit set modules on"), Ok(()));
        assert!(rules().contains(
            "-a always,exit -F arch=b64 -S init_module -S finit_module -S delete_module -F auid>=1000 -F auid!=unset -F key=tux-crew-modules\n"
        ));
        let path = |path: &str| base64::encode(path.as_bytes());
        assert_eq!(h.act(&format!("audit path {} all", path("/etc/sudoers.d/x"))), Ok(()));
        assert!(rules().contains("-F path=/etc/sudoers.d/x -F perm=rwa -F key=tux-crew-own\n"));
        assert_eq!(h.act(&format!("audit path {} changes", path("/etc/sudoers.d/x"))), Ok(()));
        assert_eq!(Watched::of(&rules()), Watched { sets: vec!["accounts", "admin", "modules"], own: vec![("/etc/sudoers.d/x".into(), false)] });
        assert_eq!(h.act(&format!("audit path {} all", path("/gone"))), Err(ended::MISSING));
        // a link: what it leads to is watched
        b.link("/srv/link", b.pc.path("/etc/sudoers.d"));
        b.link("/srv/bad", b.pc.path("/etc/audit/../../proc/x"));
        b.pc.put("/proc/x", "");
        assert_eq!(h.act(&format!("audit path {} changes", path("/srv/link"))), Ok(()));
        assert!(
            rules().contains("-F dir=/etc/sudoers.d -F perm=wa -F key=tux-crew-own\n") && b.said().contains("/srv/link leads to /etc/sudoers.d.")
        );
        assert_eq!(h.act(&format!("audit path {} changes", path("/srv/bad"))), Err(WRONG));
        assert_eq!(h.act(&format!("audit path {} off", path("/etc/sudoers.d"))), Ok(()));
        for wrong in ["/a b", "/proc", "/x\n-D"] {
            assert_eq!(h.act(&format!("audit path {} all", path(wrong))), Err(WRONG));
        }
        for wrong in ["set x on", "set accounts", "path", ""] {
            assert!(h.act(&format!("audit {wrong}")).is_err());
        }
        assert_eq!(h.act(&format!("audit path {} off", path("/etc/sudoers.d/x"))), Ok(()));
        assert!(!rules().contains("tux-crew-own"));
        assert_eq!(h.act("audit nothing"), Ok(()));
        assert!(!b.pc.exists(OURS));
    }

    #[test]
    fn a_refusal_changes_nothing() {
        let b = bench();
        let mut h = b.helper();
        b.pc.put("/count", "");
        let count = b.pc.path("/count").display().to_string();
        b.program("augenrules", &format!("echo x >> {count}; [ $(/usr/bin/wc -l < {count}) -gt 1 ]"));
        assert_eq!(h.act("audit set accounts on"), Err(ended::FAILED));
        assert!(!b.pc.exists(OURS) && b.said().contains("watches the same as before"));
    }

    #[test]
    fn rules_that_somebody_wrote_by_hand() {
        let b = bench();
        b.pc.put("/etc/audit/audit.rules", "# mine\n-D\n-w /srv -p wa -k srv\n");
        assert_eq!(b.helper().act("audit set accounts on"), Err(ended::KEPT));
        let said = b.said();
        assert!(!b.pc.exists(OURS) && said.contains("wrote by hand") && !said.contains("LOADED"), "{said}");
        b.pc.put("/etc/audit/audit.rules", "## This file is automatically generated from /etc/audit/rules.d\n-w /srv -p wa -k srv\n");
        assert_eq!(b.helper().act("audit set accounts on"), Ok(()));
    }

    #[test]
    fn a_locked_audit() {
        let b = bench();
        b.program("auditctl", "echo 'enabled 2'");
        assert_eq!(b.helper().act("audit set accounts on"), Ok(()));
        assert!(b.pc.exists(OURS) && b.said().contains("locked until the PC starts again"));
    }
}
