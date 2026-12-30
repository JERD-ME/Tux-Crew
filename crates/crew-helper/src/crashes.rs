// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the system keeps about programs that crashed: pictures of their memory, and reports with them.

use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crew_base::crashes::{ALL, FILES, FOLDERS, REPORTS};
use crew_base::{base64, ended};

use crate::delete::{Folder, Found, Kind, Tally};
use crate::helper::{Helper, Step, WRONG};
use crate::own::reach;
use crate::privacy::{end_with, short};

/// Which program a report of ABRT is about.
fn program(h: &Helper, folder: &str, name: &OsStr) -> Option<Vec<u8>> {
    let file = reach(&h.pc.path(folder), &Path::new(name).join("executable"), false).ok()?;
    let mut text = vec![];
    std::fs::File::from(file).take(8192).read_to_end(&mut text).ok()?;
    Some(text.trim_ascii_end().to_vec())
}

/// Ubuntu puts these next to a report once it was sent.
fn with_marks(name: &OsStr) -> Vec<OsString> {
    let mut all = vec![name.to_os_string()];
    if let Some(stem) = name.as_bytes().strip_suffix(b".crash") {
        all.extend([&b".upload"[..], b".uploaded"].map(|end| OsStr::from_bytes(&[stem, end].concat()).to_os_string()));
    }
    all
}

/// crash-records all, or as one word of `base64` "f" and where it is for each file, and "p" and where that is for each program, each with a zero
/// behind it. Nothing outside the folders for this can be named.
pub fn delete(h: &mut Helper, words: &[&str]) -> Step {
    let all = words == [ALL];
    let (mut files, mut programs) = (vec![], vec![]);
    let list = if let ([one], false) = (words, all) { base64::decode(one).unwrap_or_default() } else { vec![] };
    for entry in list.split(|b| *b == 0).filter(|entry| !entry.is_empty()) {
        match entry.split_first() {
            Some((b'f', path)) => files.push(PathBuf::from(OsStr::from_bytes(path))),
            Some((b'p', path)) if path.starts_with(b"/") => programs.push(path.to_vec()),
            _ => return h.end(WRONG, "Refused: that is no crash report."),
        }
    }
    let known = |file: &PathBuf| FILES.iter().any(|folder| file.parent() == Some(Path::new(folder))) && file.file_name().is_some();
    if !all && files.is_empty() && programs.is_empty() || !files.iter().all(known) {
        return h.end(WRONG, "Refused: that is no crash report.");
    }
    h.known_list()?;
    let mounts = h.mounts()?;
    let (mut stays, mut any) = (None, false);
    for place in FOLDERS {
        let path = Path::new(place);
        let Ok(folder) = Folder::open(&h.pc, path) else { continue };
        let there = folder.names().unwrap_or_default();
        let wanted: Vec<OsString> = match () {
            () if all && !REPORTS.contains(&place) => there,
            // beside its reports, ABRT has files of its own there
            () if REPORTS.contains(&place) => {
                let is_report = |name: &OsString| {
                    folder.look(name).is_ok_and(|seen| seen.kind == Kind::Folder)
                        && (all || program(h, place, name).is_some_and(|program| programs.contains(&program)))
                };
                there.into_iter().filter(is_report).collect()
            }
            () => files.iter().filter(|file| file.parent() == Some(path)).filter_map(|file| file.file_name()).flat_map(with_marks).collect(),
        };
        if wanted.is_empty() {
            continue;
        }
        if h.spare(&[path]).is_err() {
            stays = stays.or(Some(ended::KEPT));
            continue;
        }
        if mounts.iter().any(|m| m.place != path && m.place.starts_with(path)) {
            h.say(format!("Left alone: something is mounted in {place}."));
            stays = stays.or(Some(ended::HELD));
            continue;
        }
        let (mut tally, mut bytes) = (Tally::default(), 0);
        for name in &wanted {
            folder.walk(name, &mut |folder, name, path, found| {
                let done = match found {
                    Found::Thing(seen) if seen.kind == Kind::Folder => folder.rmdir(name),
                    Found::Thing(seen) => {
                        let done = folder.unlink(name);
                        bytes += if done.is_ok() && seen.kind == Kind::File { seen.bytes } else { 0 };
                        done
                    }
                    Found::Shut => Err(std::io::ErrorKind::Other.into()),
                };
                tally.count(path, done);
                true
            });
        }
        if tally.gone > 0 {
            any = true;
            h.say(format!("{place}: {} deleted", short(bytes)));
        }
        if let Err(code) = tally.end(h) {
            stays = stays.filter(|code| *code == ended::FAILED).or(Some(code));
        }
    }
    if !any && stays.is_none() {
        h.say("There was nothing left to delete.");
    }
    end_with(any, stays)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Bench, words};

    fn bench() -> Bench {
        let b = Bench::new();
        for (path, text) in [
            ("/var/crash/_usr_bin_foo.1000.crash", "report"),
            ("/var/crash/_usr_bin_foo.1000.upload", ""),
            ("/var/crash/_usr_bin_bar.1000.crash", "x"),
            ("/var/crash/202512010101/vmcore", "kernel"),
            ("/var/lib/systemd/coredump/core.foo.1000.aa.77.1.zst", "memory"),
            ("/var/lib/systemd/coredump/core.bar.1000.aa.78.1.zst", "memory"),
            ("/var/spool/abrt/last-ccpp", "own"),
            ("/var/spool/abrt/ccpp-1/executable", "/usr/bin/foo\n"),
            ("/var/spool/abrt/ccpp-1/coredump", "memory"),
            ("/var/spool/abrt/ccpp-2/executable", "/usr/bin/bar"),
            ("/etc/passwd", "root"),
        ] {
            b.pc.put(path, text);
        }
        b
    }

    fn left(b: &Bench) -> Vec<String> {
        let inside = |folder: &str| b.pc.list(folder).iter().map(|p| b.pc.shown(p).display().to_string()).collect::<Vec<_>>();
        FOLDERS.iter().flat_map(|folder| inside(folder)).collect()
    }

    #[test]
    fn of_one_program() {
        let b = bench();
        let mut h = b.helper();
        let line = words(&["f/var/crash/_usr_bin_foo.1000.crash", "f/var/lib/systemd/coredump/core.foo.1000.aa.77.1.zst", "p/usr/bin/foo"]);
        assert_eq!(h.act(&format!("crash-records {line}")), Ok(()));
        assert_eq!(b.said(), "/var/crash: 4.0KB deleted\n/var/lib/systemd/coredump: 4.0KB deleted\n/var/spool/abrt: 8.0KB deleted\n");
        assert_eq!(
            left(&b),
            [
                "/var/crash/202512010101",
                "/var/crash/_usr_bin_bar.1000.crash",
                "/var/lib/systemd/coredump/core.bar.1000.aa.78.1.zst",
                "/var/spool/abrt/ccpp-2",
                "/var/spool/abrt/last-ccpp"
            ]
        );
        assert_eq!((h.act(&format!("crash-records {line}")), b.said()), (Ok(()), "There was nothing left to delete.\n".into()));
    }

    #[test]
    fn all_of_them() {
        let b = bench();
        std::os::unix::fs::symlink("/etc", b.pc.path("/var/crash/link")).unwrap();
        assert_eq!(b.helper().act("crash-records all"), Ok(()));
        assert_eq!(left(&b), ["/var/spool/abrt/last-ccpp"]);
        assert!(b.pc.exists("/etc/passwd"));
    }

    #[test]
    fn what_is_refused() {
        let b = bench();
        let mut h = b.helper();
        for line in [
            "f/etc/passwd",
            "f/var/crash/../../etc/passwd",
            "f/var/crash/202512010101/vmcore",
            "f/var/crash",
            "f/var/spool/abrt/last-ccpp",
            "x",
            "",
            "pfoo",
        ] {
            assert_eq!(h.act(&format!("crash-records {}", words(&[line]))), Err(WRONG), "{line}");
        }
        assert_eq!(h.act("crash-records"), Err(WRONG));
        h.act(&format!("keep {}", words(&["f/var/crash/_usr_bin_bar.1000.crash"]))).unwrap();
        b.said();
        assert_eq!(h.act("crash-records all"), Err(ended::PARTLY)); // the rest went
        assert!(b.pc.exists("/var/crash/_usr_bin_foo.1000.crash") && !b.pc.exists("/var/spool/abrt/ccpp-1"));
        h.never = None;
        assert_eq!(h.act("crash-records all"), Err(ended::KEPT));
    }
}
