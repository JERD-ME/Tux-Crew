// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! ClamAV looking at files as they are opened: is it on, what does it look after, and what has it found? Turning it on and off is for the admin helper.

pub use crew_base::realtime::{ACTION, LOG, PROGRAM, SERVICES, Setup, UNIT, can_watch};

use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crew_base::base64;

use crate::pc::Pc;
use crate::system::{Pm, has_systemd};
use crate::text::moment;
use crate::virus::{self, Finding};

/// So much of the end of its log is read.
const END: u64 = 1 << 20;
const MOST: usize = 200;

#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// Seconds since 1970, if the line has a time.
    pub at: Option<f64>,
    pub path: PathBuf,
    /// What ClamAV calls it.
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// None: it is off.
    pub setup: Option<Setup>,
    /// Both programs that it needs run.
    pub runs: bool,
    /// The newest first, each file once.
    pub found: Vec<Found>,
    /// Those of them that still lie where they were found.
    pub there: Vec<Finding>,
    /// Somebody else turned it on, and only root and they can read what it found.
    pub closed: bool,
}

/// The package with the service that knows the viruses, where that is still missing.
pub fn lacks(pc: &Pc, pm: Pm) -> Option<&'static str> {
    const FOLDERS: [&str; 2] = ["/usr/lib/systemd/system", "/lib/systemd/system"];
    let units = ["clamav-daemon.service", "clamd@.service", "clamd.service"];
    let has_service = units.iter().any(|unit| FOLDERS.iter().any(|folder| pc.exists(format!("{folder}/{unit}"))));
    match pm {
        _ if (has_service && pc.have(PROGRAM)) || !has_systemd(pc) => None,
        Pm::Dnf => Some("clamd"),
        Pm::Apt => Some("clamav-daemon"),
        _ => None,
    }
}

/// Files with more MB than this aren't looked at.
pub fn largest_mb(pc: &Pc) -> u64 {
    crew_base::realtime::largest_mb(&crew_base::realtime::settings(pc).map(|(_, text)| text).unwrap_or_default())
}

/// Can it be turned on here?
pub fn can(pc: &Pc) -> bool {
    pc.have(PROGRAM) && has_systemd(pc)
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// "Thu Dec 31 21:03:07 2026 -> /home/alex/a: Eicar-Test-Signature FOUND"
fn finding(line: &str) -> Option<Found> {
    let (at, rest) = match line.split_once(" -> ") {
        Some((at, rest)) if at.len() <= 30 => (at, rest),
        _ => ("", line),
    };
    let (path, name) = rest.strip_suffix(" FOUND")?.rsplit_once(": ")?;
    let time = || {
        let words: Vec<&str> = at.split_whitespace().collect();
        let [_, month, day, time, year] = words[..] else { return None };
        let month = MONTHS.iter().position(|name| *name == month)? as i32 + 1;
        let [hour, minute, second] = time.split(':').map(|part| part.parse().ok()).collect::<Option<Vec<i32>>>()?[..] else { return None };
        Some(moment(year.parse().ok()?, month, day.parse().ok()?, hour, minute, second))
    };
    path.starts_with('/').then(|| Found { at: time(), path: path.into(), name: name.into() })
}

/// What stands in this log, the newest first. The same file is often looked at many times.
fn findings(text: &str) -> Vec<Found> {
    let mut all: Vec<Found> = vec![];
    for one in text.lines().rev().filter_map(finding) {
        if !all.iter().any(|old| old.path == one.path && old.name == one.name) {
            all.push(one);
        }
        if all.len() == MOST {
            break;
        }
    }
    all
}

fn end_of(file: &mut File) -> std::io::Result<String> {
    let long = file.metadata()?.len();
    file.seek(SeekFrom::Start(long.saturating_sub(END)))?;
    let mut bytes = vec![];
    file.take(END).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn state(pc: &Pc) -> State {
    let setup = Setup::read(pc);
    let active = |unit: &str| pc.run_for(10.0, ["systemctl", "is-active", "--quiet", unit]).0 == 0;
    let runs = setup.is_some() && active(UNIT) && SERVICES.iter().any(|unit| active(unit));
    let (found, closed) = found(pc);
    let there = still_there(pc, &found);
    State { setup, runs, found, there, closed }
}

/// Those whose files are still where they were found.
pub fn still_there(pc: &Pc, found: &[Found]) -> Vec<Finding> {
    let there = found.iter().filter(|one| is_old(one, written(pc))).map(|one| Finding::at(one.path.clone(), one.name.clone()));
    there.filter(virus::is_there).collect()
}

/// Did this file already look like this when it was found? A new one with its name isn't what the log is about. Without a time in the line, the end
/// of the log counts.
fn is_old(one: &Found, written: Option<f64>) -> bool {
    let Some(at) = one.at.or(written) else { return true };
    let Ok(about) = one.path.symlink_metadata() else { return false };
    let since = |time: std::io::Result<SystemTime>| time.ok()?.duration_since(UNIX_EPOCH).ok();
    let times = [since(about.created()), since(about.modified())];
    times.iter().flatten().all(|time| time.as_secs_f64() <= at + 2.0)
}

/// When something was written into its log the last time.
fn written(pc: &Pc) -> Option<f64> {
    let about = pc.path(LOG).metadata().ok()?;
    Some(about.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs_f64())
}

/// What stands in its log, and whether only somebody else may read that.
pub fn found(pc: &Pc) -> (Vec<Found>, bool) {
    let file = File::open(pc.path(LOG));
    let text = match file.and_then(|mut file| end_of(&mut file)) {
        Ok(text) => text,
        Err(e) => return (vec![], e.kind() == ErrorKind::PermissionDenied),
    };
    let mut found = findings(&text);
    if let Some(newest) = found.first_mut().filter(|one| one.at.is_none() && text.trim_end().ends_with(" FOUND")) {
        newest.at = written(pc); // most versions write no times, but this line was the last thing that they wrote
    }
    (found, false)
}

/// The action that turns it on for these folders. What is locked away by this app is left alone.
pub fn turn_on(pc: &Pc, folders: &[PathBuf], blocks: bool) -> String {
    let word = |path: &PathBuf| base64::encode(path.as_os_str().as_encoded_bytes());
    let kept = crate::virus::folder(pc);
    let without: Vec<String> =
        folders.iter().any(|folder| kept.starts_with(folder)).then(|| word(&kept)).into_iter().filter(|_| kept.is_dir()).collect();
    let mut words = vec![ACTION.to_string(), "on".into(), if blocks { "block" } else { "tell" }.into()];
    words.extend(folders.iter().map(word));
    if !without.is_empty() {
        words.push("not".into());
        words.extend(without);
    }
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_it_found() {
        let text = "--------------------------------------\nThu Dec 31 21:03:07 2026 -> /home/alex/a: b.txt: Eicar-Test-Signature FOUND\n\
Thu Dec 31 21:04:07 2026 -> ERROR: Can't connect to clamd\n/srv/x: Win.Test FOUND\nThu Dec 31 21:05:07 2026 -> /home/alex/a: b.txt: Eicar-Test-Signature FOUND\n";
        let all = findings(text);
        assert_eq!(all.len(), 2);
        assert_eq!(
            (all[0].path.to_str().unwrap(), all[0].name.as_str(), all[0].at),
            ("/home/alex/a: b.txt", "Eicar-Test-Signature", Some(moment(2026, 12, 31, 21, 5, 7)))
        );
        assert_eq!((all[1].path.to_str().unwrap(), all[1].at), ("/srv/x", None));
    }

    /// Somebody deleted it and fetched another file that has the same name.
    #[test]
    fn another_file_with_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(dir.path()).programs(&[("systemctl", 0, "")]);
        let file = pc.home.join("setup.exe");
        std::fs::create_dir_all(&pc.home).unwrap();
        std::fs::write(&file, "x").unwrap();
        let log = |day: &str| pc.put(LOG, format!("{day} -> {}: X FOUND\n/srv/gone: Y FOUND\n", file.display()));
        log("Thu Dec 31 21:03:07 2099");
        let now = state(&pc);
        assert_eq!((now.found.len(), now.there.len()), (2, 1));
        assert_eq!((&now.there[0].path, now.there[0].name.as_str()), (&file, "X"));
        log("Thu Dec 31 21:03:07 2020");
        assert!(state(&pc).there.is_empty());
    }

    #[test]
    fn what_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let bare = Pc::pretend(dir.path());
        assert_eq!(lacks(&bare, Pm::Apt), None); // nothing could start it
        bare.put("/run/systemd/system/x", "");
        assert_eq!([Pm::Apt, Pm::Dnf, Pm::Pacman].map(|pm| lacks(&bare, pm)), [Some("clamav-daemon"), Some("clamd"), None]);
        bare.put("/usr/lib/systemd/system/clamd@.service", "");
        assert_eq!(lacks(&bare, Pm::Dnf), Some("clamd"));
        assert_eq!(lacks(&bare.clone().programs(&[(PROGRAM, 0, "")]), Pm::Dnf), None);
    }

    #[test]
    fn on_or_off() {
        let dir = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(dir.path()).programs(&[(PROGRAM, 0, ""), ("systemctl", 0, "")]);
        assert_eq!((can(&pc), state(&pc)), (false, State::default()));
        pc.put("/run/systemd/system/x", "");
        pc.put("/etc/tux-crew/realtime.conf", "OnAccessIncludePath /home/alex/Downloads\nOnAccessPrevention yes\n");
        pc.put(LOG, "/home/alex/Downloads/a: X FOUND\n");
        let now = state(&pc);
        assert!(can(&pc) && now.runs && now.setup.as_ref().is_some_and(|setup| setup.blocks) && now.found.len() == 1 && now.found[0].at.is_some());
        assert_eq!(turn_on(&pc, &["/srv/a b".into()], true), format!("realtime on block {}", base64::encode(b"/srv/a b")));
        let kept = crate::virus::folder(&pc);
        std::fs::create_dir_all(&kept).unwrap();
        assert!(turn_on(&pc, std::slice::from_ref(&pc.home), false).contains(" not "));
    }
}
