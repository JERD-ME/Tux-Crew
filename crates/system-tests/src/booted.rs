// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the tests with a running systemd share: things only root can do, the state of units, and the schedule of the user 1000.

use std::fs;
use std::path::{Path, PathBuf};

use crew::keep;
use crew::pc::Pc;

use crate::bench::{Bench, wait_for};

/// Whose schedule it is.
pub const UID: u32 = 1000;
pub const UNITS: &str = "/etc/systemd/system";

impl Bench {
    /// Runs a shell script as root, and stops the test if it goes wrong: nothing after it would mean anything.
    pub fn root(&self, script: &str) -> String {
        let (code, out) = self.try_root(script);
        assert!(code == 0, "{script}: {code} {out}");
        out.trim().to_string()
    }
    pub fn try_root(&self, script: &str) -> (i32, String) {
        let sudo: &[&str] = if nix::unistd::geteuid().is_root() { &[] } else { &["sudo", "-n"] };
        let said = self.pc.ask(120.0, &[], [sudo, &["/bin/sh", "-c", script]].concat());
        (said.code, said.out + &said.errors)
    }
    /// Is it running, and does it start by itself? In the words of systemd.
    pub fn state(&self, unit: &str) -> (String, String) {
        (self.sh(&["systemctl", "is-active", unit]), self.sh(&["systemctl", "is-enabled", unit]))
    }
}

/// The files and units of a schedule that belong to one name of the app.
pub struct Place(pub &'static str);

impl Place {
    pub fn folder(&self) -> PathBuf {
        format!("/var/lib/{}/{UID}", self.0).into()
    }
    pub fn file(&self, name: &str) -> PathBuf {
        self.folder().join(name)
    }
    pub fn service(&self) -> String {
        format!("{}-{UID}.service", self.0)
    }
    pub fn timer(&self) -> String {
        format!("{}-{UID}.timer", self.0)
    }
    pub fn stamp(&self) -> PathBuf {
        format!("/var/lib/systemd/timers/stamp-{}", self.timer()).into()
    }
    /// Everything of it that is on the disk.
    pub fn left(&self) -> Vec<PathBuf> {
        let units = Path::new(UNITS);
        let folder = self.folder();
        let mut all = vec![folder.parent().unwrap_or(&folder).to_path_buf(), folder.clone(), self.stamp()];
        all.extend([units.join(self.service()), units.join(self.timer()), units.join("timers.target.wants").join(self.timer())]);
        all.retain(|path| path.symlink_metadata().is_ok());
        all
    }
    /// What the runs so far have written, the oldest first.
    pub fn results(&self) -> Vec<PathBuf> {
        let mut all = crew::pc::in_folder(&self.file("results"));
        all.sort();
        all
    }
    pub fn last_result(&self) -> String {
        self.results().last().map(text).unwrap_or_default()
    }
    /// Waits for one more result than there were.
    pub fn one_more_than(&self, before: usize) -> bool {
        wait_for(60, || self.results().len() > before)
    }
}

pub fn text(path: impl AsRef<Path>) -> String {
    fs::read(path).map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).unwrap_or_default()
}

/// The names of the steps that a result tells of.
pub fn steps(result: &str) -> Vec<&str> {
    result.lines().filter_map(|line| line.strip_prefix("@@ ")).collect()
}

/// What it says about one step.
pub fn about<'a>(result: &'a str, step: &str) -> &'a str {
    result.split("@@ ").find(|part| part.lines().next() == Some(step)).unwrap_or_default()
}

/// Puts these folders on the never-touch list.
pub fn keep_folders(pc: &Pc, folders: &[&str]) {
    let list: Vec<_> = folders.iter().map(|folder| keep::folder(Path::new(folder))).collect();
    keep::save(pc, &list).expect("the never-touch list");
}
