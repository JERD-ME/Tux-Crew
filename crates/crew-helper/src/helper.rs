// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! One session: what the helper knows, and how it hears an action, runs it and says how it ended.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crew_base::pc::Pc;
use crew_base::system::{self, Pm};
use crew_base::{ended, files, names};
use nix::fcntl::{AtFlags, OFlag};
use nix::sys::stat::Mode;
use nix::unistd::UnlinkatFlags;

use crate::actions;
use crate::firmware::Update;
use crate::goback;
use crate::guard::Never;
use crate::input::{Heard, Input};
use crate::out::{Out, Relay, record};
use crate::removals::Package;

/// How a step ends: well, or with one of the numbers in `ended` or below. What a program itself ends with never gets here, because its 3 can mean
/// something else than ours.
pub type Step = Result<(), i32>;

/// Refused: there is no such action, or what stands behind it makes no sense.
pub const WRONG: i32 = 2;
/// Refused: the list was not shown first, or it is another one now.
pub const CHANGED: i32 = 4;

/// Only one of us changes things at a time: the helper of an open window or a scheduled run. /run belongs to root. The
/// file has the other name, so that a scheduled run under that one keeps out of the way, too.
const LOCK: &str = "/run/linux-janitor.lock";

/// Without one of these, a list could miss what has to stay. So then nothing starts at all.
const NEEDS: [&str; 1] = ["getent"];

/// Until it is dropped, this is the only one of us that changes something.
pub struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock(); // closing alone is not enough while a program that is just being started still has the file, too
    }
}

pub struct Helper {
    pub pc: Pc,
    pub pm: Pm,
    /// Where the output of the step goes.
    pub out: Out,
    /// The app itself, for records. None: nobody watches.
    pub app: Option<File>,
    /// In front of what tells the app which commands are typed, see `crew_base::typed`. None: nobody wants to know.
    pub token: Option<String>,
    /// What the app says. None: nobody watches.
    pub input: Option<Input>,
    /// Seconds, for commands that only list something.
    pub limit: f64,
    /// A scheduled run: nobody sees what a step says until it is over.
    pub unwatched: bool,
    /// The user who typed the password.
    pub user: Option<u32>,
    /// The never-touch list. None: not known, so nothing is deleted.
    pub never: Option<Never>,
    pub shown: Shown,
    /// The file of this very program, for root's own copy.
    pub program: PathBuf,
    ending: &'static AtomicBool,
}

/// All that programs get to see. `Pc` adds the home folder and the language.
pub fn environment() -> Vec<(OsString, OsString)> {
    [
        ("PATH", "/usr/sbin:/usr/bin:/sbin:/bin"),
        ("USER", "root"),
        ("LOGNAME", "root"),
        ("SHELL", "/bin/sh"),
        ("DEBIAN_FRONTEND", "noninteractive"),
        ("NEEDRESTART_MODE", "l"),
        ("DNF5_FORCE_COLUMNS", "100"),
    ]
    .map(|(name, value)| (name.into(), value.into()))
    .into()
}

/// A word that no program can guess.
pub fn secret(pc: &Pc) -> Option<String> {
    let mut word = [0; 16];
    File::open(pc.path("/dev/urandom")).and_then(|mut from| from.read_exact(&mut word)).ok()?;
    Some(word.iter().map(|b| format!("{b:02x}")).collect())
}

/// pkexec says who typed the password. The app can't change that.
pub fn who_asked(said: Option<&str>) -> Option<u32> {
    said.filter(|s| s.bytes().all(|b| b.is_ascii_digit()) && !s.starts_with('0'))?.parse().ok()
}

/// Deletes the folder that the loader has made for this program, and nothing else: it must have the loader's kind of name, belong to root alone, and
/// this program must lie in it.
pub fn leave(pc: &Pc, folder: &Path, program: &Path) -> Result<(), String> {
    let other = || format!("Refused: {} isn't the folder that this program was started from.", folder.display());
    let (Some(place), Some(name)) = (folder.parent(), folder.file_name().and_then(|n| n.to_str())) else { return Err(other()) };
    let ending = name.strip_prefix("tux-crew.").unwrap_or_default();
    let known = ["/run", "/var/lib", "/var/tmp"].iter().any(|p| folder.as_os_str() == Path::new(p).join(name).as_os_str());
    if !known || ending.len() != 10 || !ending.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(other());
    }
    let flags = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC;
    let look = || -> io::Result<_> {
        let place = nix::fcntl::open(&pc.path(place), flags, Mode::empty())?;
        let inside = nix::fcntl::openat(&place, name, flags | OFlag::O_NOFOLLOW, Mode::empty())?;
        let (about, file) = (nix::sys::stat::fstat(&inside)?, nix::sys::stat::fstatat(&inside, "helper", AtFlags::AT_SYMLINK_NOFOLLOW)?);
        let us = std::fs::metadata(program)?;
        let mine = about.st_uid == nix::unistd::geteuid().as_raw() && about.st_mode & 0o077 == 0;
        Ok((mine && (file.st_dev, file.st_ino) == (us.dev(), us.ino())).then_some((place, inside)))
    };
    let Ok(Some((place, inside))) = look() else { return Err(other()) };
    // if that doesn't work, there is something small left over, which is no reason to stop
    if nix::unistd::unlinkat(&inside, "helper", UnlinkatFlags::NoRemoveDir).is_ok() {
        let _ = nix::unistd::unlinkat(&place, name, UnlinkatFlags::RemoveDir);
    }
    Ok(())
}

impl Helper {
    pub fn new(pc: Pc, ending: &'static AtomicBool) -> io::Result<Helper> {
        let nowhere = Out::to(File::options().write(true).open("/dev/null")?);
        Ok(Helper {
            pm: system::package_manager(&pc),
            pc,
            out: nowhere,
            app: None,
            token: None,
            input: None,
            limit: 180.0,
            unwatched: false,
            user: None,
            never: None,
            shown: Shown::default(),
            program: "/proc/self/exe".into(),
            ending,
        })
    }

    /// Tells the app something that isn't output, such as ("PHASE", "download"). It goes past the relay, so it can't land inside a line of a program.
    pub fn tell(&self, word: &str, value: &str) {
        if let Some(app) = &self.app {
            record(app, word, value);
        }
    }

    pub fn say(&self, text: impl AsRef<[u8]>) {
        self.out.line(text);
    }

    /// The last words of a step, and how it ends.
    pub fn end<T>(&self, code: i32, text: impl AsRef<[u8]>) -> Result<T, i32> {
        self.out.end(code, text)
    }

    pub fn unsupported<T>(&self) -> Result<T, i32> {
        self.end(ended::MISSING, "Not available on this system.")
    }

    /// Without one of these programs, a step ends here, and says which one it is.
    pub fn needs(&self, programs: &[&str]) -> Step {
        match programs.iter().find(|name| !self.have(name)) {
            Some(name) => self.end(ended::MISSING, format!("The program {name} isn't there.")),
            None => Ok(()),
        }
    }

    /// Asked to end from outside: what can stop half way does so, and nothing new starts.
    pub fn ending(&self) -> bool {
        self.ending.load(Ordering::SeqCst)
    }

    /// dnf 4 and 5 differ in some words.
    pub fn dnf5(&self) -> bool {
        self.ask(&["dnf", "--version"]).text().starts_with("dnf5")
    }

    /// The approval that the user gave to a list. It is good for one time.
    pub fn approved(&mut self, key: &str) -> Result<List, i32> {
        match self.shown.take(key) {
            Some(list) => Ok(list),
            None => self.end(CHANGED, "Refused: this list was not shown first."),
        }
    }

    /// None: another one of us is at work.
    pub fn lock(&self) -> Option<Lock> {
        files::hold(&self.pc.path(LOCK)).map(Lock)
    }

    /// Runs one line of the app. Whoever has the lock already calls `actions::find` instead.
    pub fn act(&mut self, line: &str) -> Step {
        let Some((action, words)) = actions::find(line) else { return self.end(WRONG, "Unknown action.") };
        let _lock = if action.is_free() {
            None
        } else {
            match self.lock() {
                None => {
                    let text = format!(
                        "Another step of {} is still at work: of a scheduled run, of another account, or of a window that was closed. So this one didn't start. Try again when it has finished.",
                        names::NAME
                    );
                    return self.end(ended::BUSY, text);
                }
                held => {
                    goback::tidy(self);
                    held
                }
            }
        };
        action.run(self, &words)
    }

    /// One action with all that belongs to it. False: nobody listens any more.
    fn answer(&mut self, line: &str) -> bool {
        let Some(app) = self.app.as_ref().and_then(|app| app.try_clone().ok()) else { return false };
        let code = match Relay::start(&app) {
            Ok((out, relay)) => {
                let before = std::mem::replace(&mut self.out, out);
                self.tell_what_is_read();
                let ended = self.act(line);
                self.out = before;
                self.tell_what_is_read(); // now nothing has the pipe any more, which ends the relay
                relay.finish();
                ended.err().unwrap_or(ended::DONE)
            }
            Err(_) => ended::FAILED,
        };
        record(&app, "END", &code.to_string())
    }

    /// Out of the user's session. Signing out ends everything in there two minutes later, also in the middle of an installation. When the PC shuts
    /// down, an installation may finish first: 18 is CONT, which does nothing to what runs, and after 20 minutes everything is killed. The app
    /// closing its end of the pipe ends this helper anyway.
    fn leave_the_session(&self) {
        if !system::has_systemd(&self.pc) {
            return;
        }
        let pid = std::process::id().to_string();
        let (unit, about) = (format!("{}-window-{pid}.scope", names::ID), format!("{}, admin steps", names::NAME));
        let manager = ["org.freedesktop.systemd1", "/org/freedesktop/systemd1", "org.freedesktop.systemd1.Manager"];
        let mut cmd = vec!["busctl", "call"];
        cmd.extend(manager);
        cmd.extend(["StartTransientUnit", "ssa(sv)a(sa(sv))", &unit, "fail", "5", "Description", "s", &about, "PIDs", "au", "1", &pid]);
        cmd.extend(["KillMode", "s", "control-group", "KillSignal", "i", "18", "TimeoutStopUSec", "t", "1200000000", "0"]);
        self.ask(&cmd);
    }

    /// Is everything there without which nothing may start?
    pub fn ready(&self) -> Result<(), String> {
        let lacks: Vec<&str> = NEEDS.into_iter().filter(|name| !self.have(name)).collect();
        if lacks.is_empty() {
            return Ok(());
        }
        let lacks = lacks.join(" ");
        self.tell("LACKS", &lacks);
        Err(format!("Nothing was started: these programs are missing: {lacks}"))
    }

    /// Runs what the app says until it goes away.
    pub fn session(&mut self) -> Result<(), String> {
        self.ready()?;
        self.leave_the_session();
        self.token = secret(&self.pc);
        self.tell("READY", [self.pm.word(), self.token.as_deref().unwrap_or_default()].join(" ").trim_end());
        while let Some(input) = self.input.as_mut() {
            let line = match input.hear(None) {
                Heard::Line(line) if ["cancel", "stay"].contains(&line.as_str()) => continue, // too late: that step is over
                Heard::Line(line) => line,
                Heard::Nothing if !self.ending() => continue,
                Heard::Nothing | Heard::Gone => break,
            };
            if !self.answer(&line) || self.ending() {
                break;
            }
        }
        Ok(())
    }
}

/// What a preview has shown, in the form in which the removal needs it.
pub enum List {
    /// What a package manager removes. more: what it installs instead.
    Packages {
        list: Vec<Package>,
        more: Vec<String>,
    },
    /// Folders and files.
    Paths(Vec<PathBuf>),
    /// What nobody has used since this moment, in seconds since 1970.
    Old {
        since: i64,
        paths: Vec<PathBuf>,
    },
    /// Old versions of snaps: the name and the revision.
    Snaps(Vec<(String, String)>),
    Firmware(Vec<Update>),
    /// All of what a step would do, in words of its own.
    Text(String),
}

impl List {
    /// There is nothing to do then.
    pub fn is_empty(&self) -> bool {
        match self {
            List::Packages { list, .. } => list.is_empty(),
            List::Paths(paths) | List::Old { paths, .. } => paths.is_empty(),
            List::Snaps(list) => list.is_empty(),
            List::Firmware(list) => list.is_empty(),
            List::Text(text) => text.is_empty(),
        }
    }
}

/// What the last preview of each kind listed.
#[derive(Default)]
pub struct Shown(HashMap<String, List>);

impl Shown {
    pub fn put(&mut self, key: &str, list: List) {
        self.0.insert(key.into(), list);
    }

    pub fn take(&mut self, key: &str) -> Option<List> {
        self.0.remove(key)
    }

    /// Did the preview list nothing, or wasn't there any?
    pub fn is_empty(&self, key: &str) -> bool {
        self.0.get(key).is_none_or(List::is_empty)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn who_typed_the_password() {
        assert_eq!(who_asked(Some("1000")), Some(1000));
        for said in [None, Some(""), Some("0"), Some("01000"), Some("+5"), Some("-1"), Some("1000 "), Some("99999999999"), Some("$(id)")] {
            assert_eq!(who_asked(said), None, "{said:?}");
        }
    }

    fn loaded(b: &Bench, folder: &str) -> PathBuf {
        let program = b.pc.put(&format!("{folder}/helper"), "the program");
        std::fs::set_permissions(b.pc.path(folder), std::fs::Permissions::from_mode(0o700)).unwrap();
        program
    }

    #[test]
    fn only_the_folder_of_the_loader_is_deleted() {
        let b = Bench::new();
        let good = "/run/tux-crew.aB3dE6gH1j";
        let program = loaded(&b, good);
        b.pc.put("/run/other/file", "");
        assert_eq!(leave(&b.pc, Path::new(good), &program), Ok(()));
        assert!(!b.pc.exists(good) && b.pc.exists("/run/other/file"));

        for folder in
            ["/run/tux-crew.aB3dE6gH1", "/run/tux-crew.aB3dE6gH1jk", "/run/tux-crew.aB3dE6gH1-", "/run/other.aB3dE6gH1j", "/etc/tux-crew.aB3dE6gH1j"]
        {
            let program = loaded(&b, folder);
            assert!(leave(&b.pc, Path::new(folder), &program).is_err() && program.exists(), "{folder}");
        }
        for folder in ["/run/x/../tux-crew.aB3dE6gH1j", "/run//tux-crew.aB3dE6gH1j", "run/tux-crew.aB3dE6gH1j", "/", ""] {
            let program = loaded(&b, good);
            assert!(leave(&b.pc, Path::new(folder), &program).is_err() && program.exists(), "{folder}");
        }
    }

    #[test]
    fn a_folder_with_another_program_or_open_to_others_stays() {
        let b = Bench::new();
        let (folder, other) = ("/var/tmp/tux-crew.aB3dE6gH1j", b.pc.put("/elsewhere", "the program"));
        let program = loaded(&b, folder);
        assert!(leave(&b.pc, Path::new(folder), &other).is_err() && program.exists());
        std::fs::set_permissions(b.pc.path(folder), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(leave(&b.pc, Path::new(folder), &program).is_err() && program.exists());
        std::fs::set_permissions(b.pc.path(folder), std::fs::Permissions::from_mode(0o700)).unwrap();
        let link = "/var/tmp/tux-crew.bB3dE6gH1j";
        std::os::unix::fs::symlink(b.pc.path(folder), b.pc.path(link)).unwrap();
        assert!(leave(&b.pc, Path::new(link), &program).is_err() && program.exists());
        assert!(leave(&b.pc, Path::new(folder), &program).is_ok() && !program.exists());
    }

    #[test]
    fn a_session_as_the_app_sees_it() {
        let b = Bench::new();
        assert_eq!(
            b.session(&["ping", "nonsense", "ping x", "cancel", "ping"]),
            "@READY none\nok\n@END 0\nUnknown action.\n@END 2\nUnknown action.\n@END 2\nok\n@END 0\n"
        );
    }

    #[test]
    fn what_root_only_reads_is_told_in_a_session() {
        let b = Bench::new();
        b.pc.put("/dev/urandom", "0123456789abcdef");
        b.program("rpm", "echo tree-1-1");
        b.program("dnf", "echo dnf5 5.2");
        b.pc.put("/etc/os-release", "ID=fedora\n");
        let begun = std::time::Instant::now();
        let said = b.session(&["preview-earlier 2026-12-26T00:50:14", "ping"]);
        assert!(said.contains("$ sudo rpm -qa"), "{said}"); // through `Pc`, not through this helper
        assert!(begun.elapsed().as_secs_f64() < 1.5); // nobody waits for the end of the pipe
    }

    #[test]
    fn nothing_starts_without_a_program_that_it_needs() {
        let b = Bench::new();
        std::fs::remove_file(b.bin().join("getent")).unwrap();
        assert_eq!(b.session(&["ping"]), "@LACKS getent\n");
    }

    #[test]
    fn the_helper_leaves_the_users_session() {
        let b = Bench::new();
        b.program("busctl", &format!("echo \"$*\" >{}", b.pc.path("/called").display()));
        b.session(&[]);
        assert!(!b.pc.exists("/called")); // without systemd
        std::fs::create_dir_all(b.pc.path("/run/systemd/system")).unwrap();
        assert_eq!(b.session(&["ping"]), "@READY none\nok\n@END 0\n");
        let called = b.pc.word("/called");
        let pid = std::process::id();
        assert!(
            called.contains("Manager StartTransientUnit") && called.contains(&format!(" tux-crew-window-{pid}.scope fail 5 Description s ")),
            "{called}"
        );
        assert!(called.contains(&format!(" PIDs au 1 {pid} ")), "{called}");
        // "mixed" would kill everything in it at once, because a scope has no main process
        assert!(called.contains(" KillMode s control-group KillSignal i 18 TimeoutStopUSec t 1200000000 0"), "{called}");
        b.program("busctl", "exit 1");
        assert_eq!(b.session(&["ping"]), "@READY none\nok\n@END 0\n");
    }

    #[test]
    fn the_app_hears_what_is_typed_behind_a_secret_word() {
        let b = Bench::new();
        b.pc.put("/dev/urandom", [0xab; 40]);
        let said = b.session(&["ping", "firmware-refresh"]);
        assert!(said.starts_with(&format!("@READY none {}\nok\n@END 0\n", "ab".repeat(16))), "{said}");
        let mut h = b.helper();
        assert!(h.token.is_none()); // a scheduled run has nobody who wants to know
        h.act("ping").unwrap();
        assert_eq!(b.said(), "ok\n");
    }

    #[test]
    fn one_of_us_at_a_time() {
        let b = Bench::new();
        let mut h = b.helper();
        let other = b.helper();
        let held = other.lock();
        assert!(held.is_some());
        assert_eq!(h.act("unneeded"), Err(ended::BUSY));
        assert!(b.said().contains("Another step of Tux Crew is still at work: of a scheduled run"));
        assert_eq!(h.act("ping"), Ok(())); // changes nothing
        drop(held);
        assert_ne!(h.act("unneeded"), Err(ended::BUSY));
        assert!(h.lock().is_some()); // free again after the step
    }

    #[test]
    fn asked_to_end() {
        let b = Bench::new();
        let mut h = b.helper();
        b.end();
        b.says("ping");
        b.says("ping");
        h.session().unwrap();
        assert_eq!(b.said().matches("@END").count() + b.told().matches("END").count(), 1); // what was asked before still gets its answer
    }
}
