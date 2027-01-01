// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! AIDE remembers what the files of the system look like, and says later which ones have changed. A check also writes down how they are now, so that
//! accepting what it found means exactly those files as they were then, and nothing that changed afterwards.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, lchown};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crew_base::aide::SETTINGS;
use crew_base::ended;
use crew_base::text::reason;
use nix::sys::signal::Signal;
use sha2::{Digest, Sha256};

use crate::helper::{Helper, Step, WRONG};
use crate::look::harmless_lines;
use crate::own::Own;
use crate::run::end_group;

/// Only root can look into it: the report says what is on this PC.
const ROOM: &str = "/var/lib/tux-crew";
const REPORT: &str = "aide-report";
/// When the check ran, what it ended with, and which file it wrote.
const RESULT: &str = "aide-result";
/// After a large update, a report names every file that came with it.
const MOST_BYTES: usize = 6 << 20;

/// Where AIDE keeps what it knows.
#[derive(Debug, PartialEq)]
struct Place {
    settings: &'static str,
    known: PathBuf,
    new: PathBuf,
    /// The settings let it say what it found where the app hears it.
    speaks: bool,
    /// What the settings say about the look of a report, and what the app can read instead.
    look: Vec<&'static str>,
}

/// Not every version knows all of them, but one that has it in its settings does.
const LOOKS: [&str; 3] = ["report_level=changed_attributes", "report_format=plain", "report_grouped=yes"];

#[derive(Debug, PartialEq)]
enum Unfit {
    /// There are no settings.
    Nothing,
    /// The place isn't a file, or both aren't in the same folder.
    Elsewhere,
}

fn place(h: &Helper) -> Result<Place, Unfit> {
    let (settings, text) = SETTINGS.iter().find_map(|file| Some((*file, h.pc.read(file)?))).ok_or(Unfit::Nothing)?;
    let mut names: HashMap<String, String> = HashMap::new();
    let whole = |names: &HashMap<String, String>, value: &str| {
        let mut value = value.trim().to_string();
        names.iter().for_each(|(name, stands_for)| value = value.replace(&format!("@@{{{name}}}"), stands_for));
        value
    };
    let (mut known, mut new, mut speaks, mut look) = (None, None, false, vec![]);
    for line in text.lines().map(str::trim) {
        if let Some((name, value)) = line.strip_prefix("@@define ").and_then(|rest| rest.trim_start().split_once(char::is_whitespace)) {
            let value = whole(&names, value);
            names.insert(name.to_string(), value);
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let value = whole(&names, value);
        match key.trim() {
            // the first one counts. The second name is what older versions call it
            "database_in" | "database" => known = known.or(Some(value)),
            "database_out" => new = new.or(Some(value)),
            "report_url" => speaks |= value == "stdout",
            key => look.extend(LOOKS.iter().filter(|one| one.split_once('=').is_some_and(|(name, _)| name == key))),
        }
    }
    let file = |url: Option<String>| {
        let path = PathBuf::from(url?.strip_prefix("file:")?.replacen("///", "/", 1));
        (path.is_absolute() && !path.to_string_lossy().contains("@@") && path.components().all(|part| part.as_os_str() != "..")).then_some(path)
    };
    let (known, new) = file(known).zip(file(new)).filter(|(known, new)| known != new && known.parent() == new.parent()).ok_or(Unfit::Elsewhere)?;
    look.dedup();
    Ok(Place { settings, known, new, speaks, look })
}

fn found(h: &Helper) -> Result<Place, i32> {
    place(h).or_else(|why| match why {
        Unfit::Nothing => h.end(ended::MISSING, "AIDE has no settings on this PC."),
        Unfit::Elsewhere => h.end(ended::MISSING, "The settings of AIDE keep what it knows in a place that this app can't use."),
    })
}

fn sum(file: &Path) -> io::Result<String> {
    let (mut hash, mut file, mut buffer) = (Sha256::new(), fs::File::open(file)?, vec![0; 1 << 16]);
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect()),
            n => hash.update(&buffer[..n]),
        }
    }
}

/// What the last check left behind.
struct Result_ {
    at: String,
    code: String,
    sum: String,
}

fn result(h: &Helper) -> Option<Result_> {
    let text = Own::open(&h.pc, ROOM).and_then(|room| room.read(RESULT)).ok()?;
    let mut words = text.split_whitespace().map(String::from);
    Some(Result_ { at: words.next()?, code: words.next()?, sum: words.next()? })
}

fn forget_report(h: &Helper) {
    if let Ok(room) = Own::open(&h.pc, ROOM) {
        [RESULT, REPORT].iter().filter(|name| room.has(name)).for_each(|name| drop(room.remove(name)));
    }
}

/// look-aide: whether something is remembered, since when, and what the last check found.
pub fn look(h: &mut Helper, _: &[&str]) -> Step {
    let place = match place(h) {
        Ok(place) => place,
        Err(why) => {
            h.say(if matches!(why, Unfit::Nothing) { "@@ no-settings" } else { "@@ elsewhere" });
            return Ok(());
        }
    };
    if let Ok(about) = fs::metadata(h.pc.path(&place.known)) {
        h.say(format!("@@ known {}", about.mtime()));
    }
    let Some(last) = result(h) else { return Ok(()) };
    let fits = sum(&h.pc.path(&place.new)).is_ok_and(|sum| sum == last.sum);
    h.say(format!("@@ report {} {} {}", last.at, last.code, if fits { "can" } else { "old" }));
    let Ok(mut text) = Own::open(&h.pc, ROOM).and_then(|room| room.up_to(1 << 28, REPORT)) else {
        h.say("@@ unreadable");
        return Ok(());
    };
    if text.len() > MOST_BYTES {
        text.truncate(MOST_BYTES);
        h.out.bytes(&harmless_lines(&text));
        h.say("@@ cut");
    } else {
        h.out.bytes(&harmless_lines(&text));
    }
    Ok(())
}

/// Runs it until its end, unless somebody stops it. Gives back what it ended with.
fn run(h: &mut Helper, cmd: &[&str]) -> Result<i32, i32> {
    h.say("AIDE reads every file of the system now. That can take several minutes.");
    let Some(mut child) = h.begin(cmd) else { return Err(ended::FAILED) };
    let stop = &mut |_: &Helper, child: &std::process::Child, _| {
        end_group(child, Signal::SIGTERM);
        true
    };
    match h.watch(&mut child, Duration::from_secs(60), &mut |_, _| (), stop) {
        (_, true) => Err(ended::STOPPED),
        // together, 1, 2 and 4 say what kind of changes there are, and all above are failures
        (code @ 0..=7, _) => Ok(code),
        _ => Err(ended::FAILED),
    }
}

/// What was just written down is what counts from now on. The files keep the owner that the folder has: at Debian, that is an account for AIDE alone.
fn settle(h: &Helper, place: &Place) -> Step {
    let (known, new) = (h.pc.path(&place.known), h.pc.path(&place.new));
    let owner = new.parent().and_then(|folder| folder.symlink_metadata().ok()).map(|about| (about.uid(), about.gid()));
    let done = owner.map_or(Ok(()), |(uid, gid)| lchown(&new, Some(uid), Some(gid))).and_then(|()| fs::rename(&new, &known));
    done.or_else(|e| h.end(ended::FAILED, format!("{}: {}. AIDE still knows what it knew before.", place.known.display(), reason(&e))))
}

/// aide-remember: the files as they are now are the right ones.
pub fn remember(h: &mut Helper, _: &[&str]) -> Step {
    h.needs(&["aide"])?;
    let place = found(h)?;
    h.spare(&[&place.known])?;
    if run(h, &["aide", "--config", place.settings, "--init"])? != 0 || !h.pc.exists(&place.new) {
        return h.end(ended::FAILED, "AIDE didn't write down what it saw.");
    }
    settle(h, &place)?;
    forget_report(h);
    h.say("AIDE remembers the files as they are now.");
    Ok(())
}

/// aide-check: what has changed since then.
pub fn check(h: &mut Helper, _: &[&str]) -> Step {
    h.needs(&["aide"])?;
    let place = found(h)?;
    if !h.pc.exists(&place.known) {
        return h.end(ended::MISSING, "AIDE doesn't remember anything yet, so there is nothing to compare with.");
    }
    forget_report(h);
    let room = Own::made(&h.pc, ROOM).and_then(|room| room.put(REPORT, 0o600, "").map(|()| room));
    let Ok(room) = room else { return h.end(ended::FAILED, format!("There is no place for the report in {ROOM}.")) };
    let file = h.pc.path(ROOM).join(REPORT).display().to_string();
    let look = place.look.iter().map(|one| format!("{one}\n")).collect::<String>();
    let more = format!("{look}report_url=file:{file}{}", if place.speaks { "" } else { "\nreport_url=stdout" });
    let code = run(h, &["aide", "--config", place.settings, "--after", &more, "--update"]).inspect_err(|_| forget_report(h))?;
    let Ok(sum) = sum(&h.pc.path(&place.new)) else {
        return h.end(ended::FAILED, "AIDE didn't write down how the files are now, so nothing can be accepted later.");
    };
    if let Err(e) = room.put(RESULT, 0o600, format!("{} {code} {sum}\n", h.pc.now() as i64)) {
        return h.end(ended::FAILED, format!("{ROOM}/{RESULT}: {}", reason(&e)));
    }
    if code == 0 {
        h.say("Nothing has changed.");
        return Ok(());
    }
    h.end(ended::FOUND, "Something has changed. The list says what.")
}

/// aide-accept <time of the report>
pub fn accept(h: &mut Helper, words: &[&str]) -> Step {
    let [at] = *words else { return h.unsupported() };
    let place = found(h)?;
    h.spare(&[&place.known])?;
    let fits = |last: &Result_| last.at == at && sum(&h.pc.path(&place.new)).is_ok_and(|sum| sum == last.sum);
    if !result(h).as_ref().is_some_and(fits) {
        return h.end(WRONG, "Refused: there was another check meanwhile. Look at the list again.");
    }
    settle(h, &place)?;
    forget_report(h);
    h.say("AIDE takes the files as that check saw them for right from now on.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    const CONF: &str = "@@define DBDIR /var/lib/aide\n@@define LOGDIR /var/log/aide\ndatabase_in=file:@@{DBDIR}/aide.db.gz\ndatabase_out=file:@@{DBDIR}/aide.db.new.gz\nreport_url=file:@@{LOGDIR}/aide.log\nreport_url=stdout\n/bin NORMAL\n";
    const KNOWN: &str = "/var/lib/aide/aide.db.gz";
    const NEW: &str = "/var/lib/aide/aide.db.new.gz";

    /// It writes what the file "now" says, and tells that it differs with what "code" says.
    fn bench() -> Bench {
        let b = Bench::new();
        b.pc.put("/etc/aide.conf", CONF);
        b.pc.put("/var/lib/aide/x", "");
        b.pc.put("/now", "one");
        b.pc.put("/code", "0");
        let at = |path: &str| b.pc.path(path).display().to_string();
        let script = format!(
            "echo \"RAN $*\"; /bin/cat {now} > {new}; read code < {code}
            case \"$*\" in *--init*) exit 0;; esac
            file=\"${{4#*file:}}\"; echo 'f+++: /etc/x' > \"${{file%%
*}}\"; exit $code",
            now = at("/now"),
            new = at(NEW),
            code = at("/code")
        );
        b.program("aide", &script);
        b
    }

    fn known(b: &Bench) -> String {
        b.pc.read(KNOWN).unwrap_or_default()
    }

    #[test]
    fn remembering_checking_and_accepting() {
        let b = bench();
        let mut h = b.helper();
        assert_eq!(h.act("look-aide"), Ok(()));
        assert_eq!(b.said(), "");
        assert_eq!(h.act("aide-check"), Err(ended::MISSING));
        assert!(!b.said().contains("RAN"));
        assert_eq!(h.act("aide-remember"), Ok(()));
        assert!(b.said().contains("RAN --config /etc/aide.conf --init\n"));
        assert_eq!((known(&b), b.pc.exists(NEW)), ("one".into(), false));
        // nothing has changed
        assert_eq!(h.act("aide-check"), Ok(()));
        assert!(b.said().contains("Nothing has changed."));
        // something has
        b.pc.put("/now", "two");
        b.pc.put("/code", "5");
        assert_eq!(h.act("aide-check"), Err(ended::FOUND));
        let said = b.said();
        assert!(said.contains("--after report_url=file:") && !said.contains("stdout"), "{said}");
        assert_eq!(known(&b), "one");
        assert_eq!(h.act("look-aide"), Ok(()));
        let said = b.said();
        let head = said.lines().find(|line| line.starts_with("@@ report ")).unwrap().to_string();
        let words: Vec<&str> = head.split(' ').collect();
        assert_eq!(words[3..], ["5", "can"]);
        assert!(said.starts_with("@@ known ") && said.ends_with("can\nf+++: /etc/x\n"), "{said}");
        let report = b.pc.path(format!("{ROOM}/{REPORT}"));
        let text = std::fs::read(&report).unwrap();
        std::fs::remove_file(&report).unwrap();
        assert_eq!(h.act("look-aide"), Ok(()));
        assert!(b.said().ends_with("can\n@@ unreadable\n"));
        std::fs::write(&report, text).unwrap();
        // another report than the one that was seen
        assert_eq!(h.act("aide-accept 7"), Err(WRONG));
        assert_eq!(known(&b), "one");
        assert_eq!(h.act(&format!("aide-accept {}", words[2])), Ok(()));
        assert_eq!((known(&b), b.pc.exists(NEW)), ("two".into(), false));
        b.said();
        h.act("look-aide").unwrap();
        assert!(!b.said().contains("@@ report"));
    }

    #[test]
    fn only_what_the_check_saw_is_accepted() {
        let b = bench();
        let mut h = b.helper();
        h.act("aide-remember").unwrap();
        b.pc.put("/code", "4");
        assert_eq!(h.act("aide-check"), Err(ended::FOUND));
        b.said();
        // something else wrote a new state after the check, such as a timer
        b.pc.put(NEW, "three");
        h.act("look-aide").unwrap();
        let said = b.said();
        let words: Vec<&str> = said.lines().find(|line| line.starts_with("@@ report ")).unwrap().split(' ').collect();
        assert_eq!(words[4], "old");
        assert_eq!(h.act(&format!("aide-accept {}", words[2])), Err(WRONG));
        assert_eq!(known(&b), "one");
    }

    #[test]
    fn failures_leave_what_is_known() {
        let b = bench();
        let mut h = b.helper();
        h.act("aide-remember").unwrap();
        b.pc.put("/code", "17");
        assert_eq!(h.act("aide-check"), Err(ended::FAILED));
        assert!(!b.pc.exists(format!("{ROOM}/{REPORT}")) && !b.pc.exists(format!("{ROOM}/{RESULT}")));
        b.program("aide", "exit 17");
        assert_eq!(h.act("aide-remember"), Err(ended::FAILED));
        assert_eq!(known(&b), "one");
        b.program("aide", "trap 'exit 25' TERM; while :; do /bin/sleep 0.05; done");
        b.says("cancel");
        assert_eq!(h.act("aide-remember"), Err(ended::STOPPED));
        assert_eq!(known(&b), "one");
    }

    #[test]
    fn where_it_keeps_what_it_knows() {
        let b = bench();
        let h = b.helper();
        let one = |text: &str| {
            b.pc.put("/etc/aide.conf", text);
            place(&h)
        };
        let fine = one(CONF).unwrap();
        assert_eq!((fine.known, fine.new, fine.speaks), (KNOWN.into(), NEW.into(), true));
        let debian = one("database=file:/var/lib/aide/aide.db\ndatabase_out = file:/var/lib/aide/aide.db.new\n").unwrap();
        assert_eq!((debian.known.to_str().unwrap(), debian.speaks, debian.look.len()), ("/var/lib/aide/aide.db", false, 0));
        // names that are made of others, the first of two places, and another look of the report
        let more = "@@define A /var\n@@define B @@{A}/lib\n@@define C @@{B}/aide\ndatabase_in=file:@@{C}/one\ndatabase_in=file:/x/two\n@@define A /y\ndatabase_out=file:@@{C}/new\nreport_level=minimal\nreport_format=json\n";
        let other = one(more).unwrap();
        assert_eq!((other.known, other.new), ("/var/lib/aide/one".into(), "/var/lib/aide/new".into()));
        assert_eq!(other.look, ["report_level=changed_attributes", "report_format=plain"]);
        for text in [
            "database_in=file:/a/db\n",
            "database_in=file:/a/db\ndatabase_out=file:/b/db.new\n",
            "database_in=file:/a/db\ndatabase_out=file:/a/db\n",
            "database_in=https://x/db\ndatabase_out=file:/a/db\n",
            "database_in=file:@@{X}/db\ndatabase_out=file:@@{X}/new\n",
            "database_in=file:/a/../db\ndatabase_out=file:/a/../new\n",
            "",
        ] {
            assert_eq!(one(text), Err(Unfit::Elsewhere), "{text}");
        }
        fs::remove_file(b.pc.path("/etc/aide.conf")).unwrap();
        assert_eq!(place(&h), Err(Unfit::Nothing));
    }
}
