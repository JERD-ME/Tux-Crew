// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! A made-up PC for the tests: with files in a temporary folder and small scripts as its programs, so that nothing real is ever touched.

use std::cell::RefCell;
use std::fs::{self, File};
use std::io::{PipeWriter, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crew_base::pc::Pc;

use crate::helper::{Helper, environment};
use crate::input::Input;
use crate::out::Out;

pub struct Bench {
    pub pc: Pc,
    top: tempfile::TempDir,
    /// Where the app speaks from.
    app: RefCell<Option<PipeWriter>>,
    ending: &'static AtomicBool,
}

impl Bench {
    /// A PC without a package manager. The only accounts are root and alex, and nothing is mounted but the disk.
    pub fn new() -> Bench {
        let top = tempfile::tempdir().unwrap();
        let place = fs::canonicalize(top.path()).unwrap();
        fs::create_dir_all(place.join("bin")).unwrap();
        fs::create_dir_all(place.join("pc/run")).unwrap();
        let pc = Pc::pretend(&place.join("pc")).with_only(environment()).with_env("PATH", place.join("bin"));
        let b = Bench { pc, top, app: RefCell::new(None), ending: Box::leak(Box::new(AtomicBool::new(false))) };
        b.program("getent", "printf 'root:x:0:0:root:/root:/bin/sh\\nalex:x:1000:1000:Alex:/home/alex:/bin/sh\\n'");
        b.pc.put("/proc/self/mountinfo", "22 1 8:1 / / rw - ext4 /dev/sda1 rw\n");
        b.pc.put("/proc/sys/kernel/osrelease", "7.1.2-300.fc45.x86_64\n");
        b.pc.put("/proc/uptime", "1000.5 9\n");
        b.process(1, 0, "systemd", "/usr/lib/systemd/systemd", &["/sbin/init"]);
        b
    }

    pub fn bin(&self) -> PathBuf {
        fs::canonicalize(self.top.path()).unwrap().join("bin")
    }

    fn file_of(&self, name: &str, text: &str) -> PathBuf {
        let file = fs::canonicalize(self.top.path()).unwrap().join(name);
        fs::write(&file, text).unwrap();
        file
    }

    /// A program of this PC, as the inside of a shell script. It finds other programs only by their whole path.
    pub fn program(&self, name: &str, script: &str) {
        let file = self.bin().join(name);
        fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A program that does nothing but say how it was called.
    pub fn tells(&self, names: &[&str]) {
        names.iter().for_each(|name| self.program(name, &format!("echo \"RAN {name} $*\"")));
    }

    pub fn link(&self, path: &str, to: impl AsRef<Path>) {
        let path = self.pc.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let _ = fs::remove_file(&path);
        std::os::unix::fs::symlink(to, path).unwrap();
    }

    /// Something that runs as root since five seconds after the start of the PC.
    pub fn process(&self, pid: i32, parent: i32, name: &str, program: &str, args: &[&str]) {
        let put = |file: &str, text: String| self.pc.put(&format!("/proc/{pid}/{file}"), text);
        put("comm", format!("{name}\n"));
        put("cmdline", args.iter().map(|a| format!("{a}\0")).collect());
        put("status", format!("Name:\t{name}\nPPid:\t{parent}\nUid:\t0\t0\t0\t0\nNSpid:\t{pid}\n"));
        put("stat", format!("{pid} ({name}) S {parent}{} 500 0", " 0".repeat(17)));
        self.link(&format!("/proc/{pid}/exe"), program);
    }

    fn file(&self, name: &str) -> File {
        File::options().create(true).append(true).open(self.top.path().join(name)).unwrap()
    }

    /// A helper that knows an empty never-touch list, with an app that listens and says nothing yet.
    pub fn helper(&self) -> Helper {
        let mut h = Helper::new(self.pc.clone(), self.ending).unwrap();
        let (from, into) = std::io::pipe().unwrap();
        *self.app.borrow_mut() = Some(into);
        h.out = Out::to(self.file("said"));
        h.app = Some(self.file("told"));
        h.input = Some(Input::new(from.into()));
        h.never = Some(Default::default());
        h.program = self.file_of("the-helper", "#!/bin/sh\n[ \"$*\" = --can-run ]\n");
        h
    }

    pub fn says(&self, line: &str) {
        self.app.borrow_mut().as_mut().unwrap().write_all(format!("{line}\n").as_bytes()).unwrap();
    }

    /// The app closes its end.
    pub fn leaves(&self) {
        *self.app.borrow_mut() = None;
    }

    pub fn ending(&self) -> &'static AtomicBool {
        self.ending
    }

    /// A signal comes, such as at the end of the PC.
    pub fn end(&self) {
        self.ending.store(true, Ordering::SeqCst);
    }

    fn take(&self, name: &str) -> String {
        let file = self.top.path().join(name);
        let text = String::from_utf8_lossy(&fs::read(&file).unwrap_or_default()).into_owned();
        let _ = File::options().write(true).truncate(true).open(file);
        text
    }

    /// The output since the last time.
    pub fn said(&self) -> String {
        self.take("said")
    }

    /// The records since the last time, each with a "@" instead of its mark.
    pub fn told(&self) -> String {
        self.take("told").replace('\x1e', "@")
    }

    /// A whole session with these lines, as the app gets to see it.
    pub fn session(&self, lines: &[&str]) -> String {
        let mut h = self.helper();
        lines.iter().for_each(|line| self.says(line));
        self.leaves();
        self.told();
        let _ = h.session();
        self.told()
    }
}

/// The never-touch list in the words of the app: "f/a/folder" and "pname".
pub fn words(entries: &[&str]) -> String {
    let bytes: Vec<u8> = entries.iter().flat_map(|e| e.bytes().chain([0])).collect();
    crew_base::base64::encode(&bytes)
}
