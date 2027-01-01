// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What all tests share: saying what is right and wrong, asking the real admin helper, and waiting.

use std::fmt::Debug;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crew::admin::{Admin, Helper};
use crew::pc::Pc;

pub struct Bench {
    pub pc: Pc,
    /// What stands behind the name of the test.
    pub words: Vec<String>,
    pub helper: Arc<Helper>,
    wrong: Vec<String>,
}

impl Bench {
    /// The helper is the file that HELPER names. Instead of the password window there is a stand-in: sudo without a password for a user, nothing for
    /// root. AS is the user that root's stand-in names.
    pub fn new(words: Vec<String>) -> Bench {
        let file = std::env::var("HELPER").expect("HELPER names the admin helper");
        let program: &'static [u8] = fs::read(&file).unwrap_or_else(|e| panic!("{file}: {e}")).leak();
        let folder = tempfile::Builder::new().prefix("stand-in.").tempdir().expect("a folder").keep();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).expect("a folder");
        let stand_in = if nix::unistd::geteuid().is_root() {
            "#!/bin/sh\nPKEXEC_UID=${AS-1000} exec \"$@\"\n"
        } else {
            "#!/bin/sh\nexec sudo -n PKEXEC_UID=$(id -u) \"$@\"\n"
        };
        put(&folder.join("pkexec"), stand_in, 0o755);
        let path = format!("{}:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin", folder.display());
        Bench { pc: Pc::real().with_env("PATH", path), words, helper: Arc::new(Helper::new(program)), wrong: vec![] }
    }

    pub fn expect(&mut self, what: &str, ok: bool, else_say: impl Debug) {
        if ok {
            println!("PASS {what}");
        } else {
            println!("FAIL {what} {}", format!("{else_say:?}").chars().take(3000).collect::<String>());
            self.wrong.push(what.into());
        }
    }

    /// One action of the admin helper: how it ended, and what it said.
    pub fn ask(&self, action: &str) -> (i32, Vec<String>) {
        self.helper.ask(&self.pc, action).unwrap_or_else(|why| (-1, vec![why.words().to_string()]))
    }

    /// The same. told: hears what the helper says besides its output.
    pub fn ask_told(&self, action: &str, told: &mut dyn FnMut(&str, &str)) -> (i32, Vec<String>) {
        let mut said = vec![];
        let ended = self.helper.start(&self.pc).and_then(|()| self.helper.act(&self.pc, action, &mut said, told));
        (
            ended.unwrap_or_else(|why| {
                said.push(why.words().to_string());
                -1
            }),
            said,
        )
    }

    /// The output of a program, without the line end.
    pub fn sh(&self, cmd: &[&str]) -> String {
        self.pc.run(cmd).1.trim().to_string()
    }

    pub fn end(self) -> ExitCode {
        self.helper.close();
        println!("{} wrong{}", self.wrong.len(), self.wrong.iter().map(|w| format!("\n  {w}")).collect::<String>());
        if self.wrong.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
    }
}

pub fn put(path: &Path, text: impl AsRef<[u8]>, mode: u32) {
    fs::write(path, text)
        .and_then(|()| fs::set_permissions(path, fs::Permissions::from_mode(mode)))
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
}

/// Waits until it is so, at most this many seconds. False: it never was.
pub fn wait_for(seconds: u64, mut what: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(seconds);
    loop {
        if what() {
            return true;
        }
        if Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
