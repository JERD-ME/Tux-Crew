// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The full record of each run, as a text file in the user's documents.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::live::Record;
use crate::pc::{Pc, in_folder};
use crate::text::{date, reason};
use crate::{keep, names, tr};

/// Of each kind.
pub const KEEP_LOGS: usize = 60;

/// Where a run is written down, and what became of it.
pub trait Diary: Record {
    /// Why it couldn't be written.
    fn problem(&self) -> Option<&str>;
    /// Its file, or why there is none, in words for the user.
    fn place(&self) -> String;
}

/// In the place of a log, for what is nobody's business later: the names of networks, what was looked at.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoLog;
impl Record for NoLog {
    fn write(&mut self, _line: &str) {}
}
impl Diary for NoLog {
    fn problem(&self) -> Option<&str> {
        None
    }
    fn place(&self) -> String {
        String::new()
    }
}

/// The full record of one run: check results and everything each step printed.
///
/// Only the user can read it: it can hold lines from the system log, which other accounts may not see. A full disk must not stop the app that
/// is meant to clean it, so a log that can't be written is left out.
#[derive(Debug)]
pub struct Log {
    pub path: PathBuf,
    file: Result<File, String>,
}

pub fn build_date() -> String {
    names::version() + ", " + &names::built().map_or_else(|| tr!("run from source"), |day| tr!("built ") + day)
}

/// Is this the name of a log of this kind? Only names that the app gives.
fn is_ours(name: &str, kind: &str) -> bool {
    const FORM: &[u8] = b"0000-00-00_000000-";
    let Some((day, rest)) = name.split_at_checked(FORM.len()) else { return false };
    let fits = day.bytes().zip(FORM).all(|(b, form)| if *form == b'0' { b.is_ascii_digit() } else { b == *form });
    fits && rest.strip_suffix(".log") == Some(kind)
}

/// Deletes the oldest logs of this kind. Never in a folder that the user wants to be left alone.
pub fn prune_logs(pc: &Pc, folder: &Path, kind: &str) {
    if keep::guard(pc).map_or(true, |never| never.covers(folder)) {
        return;
    }
    let ours = |p: &PathBuf| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| is_ours(n, kind));
    let logs: Vec<PathBuf> = in_folder(folder).into_iter().filter(ours).collect();
    for old in &logs[..logs.len().saturating_sub(KEEP_LOGS)] {
        if fs::remove_file(old).is_err() {
            return;
        }
    }
}

/// A terminal obeys some of these, and names can come from other people.
fn is_text(c: char) -> bool {
    !c.is_control() || matches!(c, '\t' | '\n')
}

impl Log {
    /// kind: a word for its name, such as "check-up".
    pub fn new(pc: &Pc, kind: &str) -> Log {
        let folder = pc.log_dir();
        let path = folder.join(format!("{}-{kind}.log", date(pc.now(), "%Y-%m-%d_%H%M%S")));
        let open = || -> io::Result<File> {
            DirBuilder::new().recursive(true).create(&folder)?;
            fs::set_permissions(&folder, PermissionsExt::from_mode(0o700))?;
            OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path)
        };
        let file = open().map_err(|e| reason(&e));
        prune_logs(pc, &folder, kind);
        let mut log = Log { path, file };
        log.write(&format!("{} {}\n", names::NAME, build_date()));
        log
    }
}

impl Record for Log {
    fn write(&mut self, line: &str) {
        let Ok(file) = &mut self.file else { return };
        let mut text: String = line.chars().map(|c| if is_text(c) { c } else { char::REPLACEMENT_CHARACTER }).collect();
        text.push('\n');
        if let Err(e) = file.write_all(text.as_bytes()) {
            self.file = Err(reason(&e));
        }
    }
}

impl Diary for Log {
    fn problem(&self) -> Option<&str> {
        self.file.as_ref().err().map(String::as_str)
    }
    fn place(&self) -> String {
        self.problem().map_or_else(|| self.path.display().to_string(), |problem| tr!("Not saved: {problem}", problem))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;
    use crate::live::StepOutput;
    use std::sync::Arc;

    const LOGS: &str = "Documents/maintenance-logs";

    fn count(home: &Home, kind: &str) -> usize {
        home.files().iter().filter(|f| f.starts_with(&format!("{LOGS}/20")) && f.ends_with(&format!("-{kind}.log"))).count()
    }

    #[test]
    fn a_log_is_private() {
        let home = Home::new();
        let mut log = Log::new(&home.pc, "x");
        log.write("bad name: a\u{fffd}");
        let mode = |p: &Path| p.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&log.path), mode(log.path.parent().unwrap())), (0o600, 0o700));
        assert_eq!((log.place(), log.problem()), (log.path.display().to_string(), None));
        assert_eq!(fs::read_to_string(&log.path).unwrap(), format!("Tux Crew {}, run from source\n\nbad name: a\u{fffd}\n", names::version()));
        assert_eq!((NoLog.place(), NoLog.problem()), (String::new(), None));
    }

    #[test]
    fn a_log_that_cannot_be_written() {
        let home = Home::new();
        home.put(LOGS, "a file, not a folder");
        let mut log = Log::new(&home.pc, "x");
        log.write("text");
        assert!(log.place().starts_with("Not saved: "), "{}", log.place());
        let home = Home::new();
        let mut log = Log::new(&home.pc, "x");
        log.file = Ok(OpenOptions::new().write(true).open("/dev/full").unwrap());
        log.write("text");
        log.write("more");
        assert_eq!(log.place(), "Not saved: No space left on device");
    }

    /// Names of files and programs can come from other people, and a terminal obeys some characters.
    #[test]
    fn a_log_can_be_read_in_a_terminal() {
        let home = Home::new();
        let mut log = Log::new(&home.pc, "x");
        log.write("a\x1b]0;title\x07b\u{9b}c\td\ne\r");
        let text = fs::read_to_string(&log.path).unwrap();
        assert!(text.chars().all(is_text) && text.contains("c\td\ne"), "{text}");
    }

    #[test]
    fn old_logs_go() {
        let home = Home::new();
        for year in 0..70 {
            for kind in ["check-up", "scheduled"] {
                home.put(&format!("{LOGS}/20{year:02}-01-01_120000-{kind}.log"), "x");
            }
        }
        home.put(&format!("{LOGS}/my notes-check-up.log"), "x");
        Log::new(&home.pc.clone().at(later_than_all()), "check-up");
        let files = home.files();
        assert!(!files.contains(&format!("{LOGS}/2000-01-01_120000-check-up.log")));
        assert!(files.contains(&format!("{LOGS}/my notes-check-up.log")));
        assert_eq!((count(&home, "check-up"), count(&home, "scheduled")), (KEEP_LOGS, 70));
    }

    fn later_than_all() -> f64 {
        crate::text::moment(2099, 12, 1, 0, 0, 0)
    }

    #[test]
    fn old_logs_in_a_kept_folder_stay() {
        let home = Home::new();
        for n in 0..KEEP_LOGS + 5 {
            home.put(&format!("{LOGS}/2026-01-01_{n:06}-fixes.log"), "");
        }
        let prune = || {
            prune_logs(&home.pc, &home.path(LOGS), "fixes");
            count(&home, "fixes")
        };
        home.keep(&["Documents"]);
        assert_eq!(prune(), KEEP_LOGS + 5);
        home.damage();
        assert_eq!(prune(), KEEP_LOGS + 5);
        home.keep(&[]);
        assert_eq!(prune(), KEEP_LOGS);
    }

    #[test]
    fn which_names_are_ours() {
        assert!(is_ours("2026-01-01_120000-fixes.log", "fixes"));
        for other in ["2026-01-01_120000-fixes.log.txt", "2026-01-01_12000-fixes.log", "2026-01-0é_120000-fixes.log", "x-fixes.log", ""] {
            assert!(!is_ours(other, "fixes"), "{other}");
        }
    }

    #[test]
    fn what_a_step_prints_gets_there() {
        let home = Home::new();
        let mut log = Log::new(&home.pc, "test");
        let mut out = StepOutput::new(Arc::default(), &mut log, |_| {});
        assert_eq!(Pc::real().stream(&["sh", "-c", "[ -t 1 ] && echo terminal; exit 3"], &mut out), 3);
        out.ended();
        drop(out);
        assert!(fs::read_to_string(&log.path).unwrap().contains("terminal\n"));
    }
}
