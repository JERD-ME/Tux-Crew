// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The PC that the app runs on: its files, its programs and the user's folders. Everything that looks at the system or starts a program
//! does it through here, so the tests can give it a made-up PC instead: see `Pc::pretend`.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, IntoRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::fcntl::OFlag;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::pty::{Winsize, grantpt, posix_openpt, ptsname_r, unlockpt};

use crate::apart;
use crate::secret::Secret;
use crate::talk::{Heard, Reply, Talk};
use crate::term::Screen;
use crate::text::{self, Decoder};
use crate::typed::{self, Answer, NoAnswer, Typist};

/// Answers of `Pc::run` that no program gives.
pub const MISSING: i32 = 127;
pub const TOO_SLOW: i32 = 124;

/// Takes what a step says, line by line.
pub trait Emit {
    fn line(&mut self, text: &str);
    /// Can it show a program that draws, such as a progress bar? Then it gets the bytes as they come, with `draw`.
    fn draws(&self) -> bool {
        false
    }
    fn draw(&mut self, _text: &str) {}
    /// Does somebody get to see these lines? Otherwise the live output shows them as the answer to a question.
    fn shown(&self) -> bool {
        true
    }
}
impl Emit for Vec<String> {
    fn line(&mut self, text: &str) {
        self.push(text.into());
    }
    fn shown(&self) -> bool {
        false
    }
}
impl<E: Emit + ?Sized> Emit for &mut E {
    fn line(&mut self, text: &str) {
        (**self).line(text);
    }
    fn draws(&self) -> bool {
        (**self).draws()
    }
    fn draw(&mut self, text: &str) {
        (**self).draw(text);
    }
    fn shown(&self) -> bool {
        (**self).shown()
    }
}
/// A function that gets each line.
pub struct Each<F: FnMut(&str)>(pub F);
impl<F: FnMut(&str)> Emit for Each<F> {
    fn line(&mut self, text: &str) {
        (self.0)(text);
    }
}
/// The same for one that only counts them, so nobody has seen them yet.
pub struct Counts<F: FnMut(&str)>(pub F);
impl<F: FnMut(&str)> Emit for Counts<F> {
    fn line(&mut self, text: &str) {
        (self.0)(text);
    }
    fn shown(&self) -> bool {
        false
    }
}
/// For what is said and nobody wants to hear.
pub struct Silence;
impl Emit for Silence {
    fn line(&mut self, _text: &str) {}
    fn shown(&self) -> bool {
        false
    }
}

/// Passes everything on, and hands each line to somebody else as well, also of what is drawn.
pub struct Along<'a, F: FnMut(&str)> {
    emit: &'a mut dyn Emit,
    hear: F,
    /// The beginning of a line that is drawn.
    rest: String,
}
impl<'a, F: FnMut(&str)> Along<'a, F> {
    pub fn new(emit: &'a mut dyn Emit, hear: F) -> Along<'a, F> {
        Along { emit, hear, rest: String::new() }
    }
}
impl<F: FnMut(&str)> Emit for Along<'_, F> {
    fn line(&mut self, text: &str) {
        (self.hear)(text);
        self.emit.line(text);
    }
    fn shown(&self) -> bool {
        self.emit.shown()
    }
    fn draws(&self) -> bool {
        self.emit.draws()
    }
    fn draw(&mut self, text: &str) {
        self.rest += text;
        while let Some(at) = self.rest.find(['\n', '\r']) {
            let line: String = self.rest.drain(..=at).collect();
            (self.hear)(&line);
        }
        if self.rest.len() > 1 << 16 {
            self.rest.clear();
        }
        self.emit.draw(text);
    }
}

/// Keeps what the program says, for the one who shows what is typed.
struct Kept<'a> {
    emit: &'a mut dyn Emit,
    answer: Answer,
    /// For what is drawn as on a terminal.
    screen: Screen,
}
impl Kept<'_> {
    fn answer(mut self, cmd: &[OsString]) -> Answer {
        for (line, _) in self.screen.for_window().map(|(_, lines)| lines).unwrap_or_default().iter().filter(|(line, _)| !line.is_empty()) {
            self.answer.line(line);
        }
        match typed::is_private(cmd) && !self.answer.lines.is_empty() {
            true => Answer { private: true, ..Answer::default() },
            false => self.answer,
        }
    }
}
impl Emit for Kept<'_> {
    fn line(&mut self, text: &str) {
        if !text.is_empty() {
            self.answer.line(text);
        }
        self.emit.line(text);
    }
    fn draws(&self) -> bool {
        self.emit.draws()
    }
    fn draw(&mut self, text: &str) {
        self.screen.feed(text);
        self.emit.draw(text);
    }
}

/// Ends a running command before its time, from another thread. One for each step: after `stop`, nothing new starts with it.
#[derive(Clone, Default)]
pub struct Stopper(Arc<Mutex<Stopping>>);
#[derive(Default)]
struct Stopping {
    group: Option<i32>,
    stopped: bool,
    /// Not by the user: see `cut`.
    cut: bool,
}
/// How long a stopped command has for its end.
const PATIENCE: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 20 });
/// The same for what is left once the command itself has ended.
const REST: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 3000 });
impl Stopping {
    fn end(&self, group: i32) {
        // SAFETY: only sends a signal. The group is there as long as the command wasn't waited for
        unsafe { libc::killpg(group, libc::SIGTERM) };
    }
}
impl Stopper {
    fn lock(&self) -> std::sync::MutexGuard<'_, Stopping> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// For another run of the same step: that this one was stopped doesn't count for it.
    pub fn renew(&self) {
        self.lock().stopped = false;
    }
    /// Ends the command, and everything it has started itself. What doesn't listen to that gets no choice a while later.
    pub fn stop(&self) {
        self.end(|s| s.stopped = true);
    }
    /// The same for a command that the app itself gives up. The step can go on with another one, unless the user has stopped it as well.
    pub fn cut(&self) {
        self.end(|s| s.cut = true);
    }
    fn end(&self, how: fn(&mut Stopping)) {
        let mut s = self.lock();
        how(&mut s);
        if let Some(group) = s.group {
            s.end(group);
            let later = self.clone();
            std::thread::spawn(move || {
                std::thread::sleep(PATIENCE);
                let s = later.lock();
                if s.group == Some(group) {
                    // SAFETY: only sends a signal. The group is there as long as the command wasn't waited for
                    unsafe { libc::killpg(group, libc::SIGKILL) };
                }
            });
        }
    }
    pub fn stopped(&self) -> bool {
        self.lock().stopped
    }
    fn holds(&self, child: &Child) {
        let mut s = self.lock();
        (s.group, s.cut) = (Some(child.id() as i32), false);
        let stopped = s.stopped;
        drop(s);
        if stopped {
            self.stop(); // it was pressed in this moment
        }
    }
    /// Waits for the command to end. From then on its number can belong to another one.
    fn wait(&self, child: &mut Child) -> i32 {
        let id = child.id() as i32;
        // SAFETY: only waits, and leaves the result for the real wait below
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            while libc::waitid(libc::P_PID, id as u32, &mut info, libc::WEXITED | libc::WNOWAIT) != 0
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
            {}
        }
        let ended = {
            let s = self.lock();
            s.stopped || s.cut
        };
        if ended {
            end_others(id);
        }
        self.lock().group = None;
        child.wait().map_or(MISSING, code_of)
    }
}

/// Ends what a stopped command has left behind. Its own number is still taken, so the group can't belong to somebody else.
fn end_others(group: i32) {
    let there = || {
        in_folder(Path::new("/proc")).iter().filter(|p| !p.ends_with(group.to_string())).any(|process| {
            let stat = fs::read_to_string(process.join("stat")).unwrap_or_default();
            // behind the name: state, parent, group
            let mut words = stat.rsplit_once(") ").map_or("", |(_, rest)| rest).split(' ');
            words.next().is_some_and(|state| state != "Z") && words.nth(1).is_some_and(|its| its == group.to_string())
        })
    };
    let begun = Instant::now();
    while there() {
        if begun.elapsed() > REST {
            // SAFETY: only sends a signal
            unsafe { libc::killpg(group, libc::SIGKILL) };
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn code_of(status: ExitStatus) -> i32 {
    status.code().unwrap_or_else(|| -status.signal().unwrap_or(1))
}

/// What types to a command. Its input ends when this does.
pub type Types = Box<dyn FnOnce(ChildStdin) -> std::io::Result<()> + Send>;

/// Types these words and nothing more, but the input only ends with the command. Some take its end for their own.
pub fn stays_open(words: &str) -> Types {
    let words = words.to_owned();
    Box::new(move |mut to| {
        to.write_all(words.as_bytes())?;
        // it is asked for nothing, and then it only says when nobody is left who could read
        while poll(&mut [PollFd::new(to.as_fd(), PollFlags::empty())], PollTimeout::NONE) == Err(Errno::EINTR) {}
        Ok(())
    })
}

type Answers = Arc<dyn Fn(&[String]) -> Option<(i32, String)> + Send + Sync>;
type Errors = Arc<dyn Fn(&[&str]) -> String + Send + Sync>;

/// What a command said, with its words about problems apart.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Said {
    pub code: i32,
    pub out: String,
    pub errors: String,
}

/// An answer of a program that nobody here understood.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Odd {
    /// The parts of the window that need the answer.
    pub parts: &'static [&'static str],
    pub program: String,
    /// "" when it isn't known.
    pub version: String,
    /// How the answer begins.
    pub said: String,
}

#[derive(Clone)]
pub struct Pc {
    /// "/", or the folder with the files of a made-up PC.
    pub root: PathBuf,
    pub home: PathBuf,
    pub uid: u32,
    env: BTreeMap<OsString, OsString>,
    answers: Option<Answers>,
    errors: Option<Errors>,
    time: Option<f64>,
    clock: Option<Clock>,
    calendar: Option<Clock>,
    /// By question. All copies share it.
    pub odd: Arc<Mutex<BTreeMap<String, Odd>>>,
    /// Hears about every command, and what came out of it.
    pub typist: Option<Arc<dyn Typist>>,
    /// Commands speak the language of the user, and not English.
    own_language: bool,
    /// Commands get no keys of the session, and with true, no sockets without a file.
    cut_off: Option<bool>,
}

/// A clock for tests that only moves on when it is told to, or when somebody sleeps by it.
#[derive(Clone, Default)]
pub struct Clock(Arc<Mutex<f64>>);
impl Clock {
    pub fn forward(&self, seconds: f64) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) += seconds;
    }
    pub fn time(&self) -> f64 {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// What an AppImage of the older kind adds, and what would change the language of a program.
const NOT_FOR_PROGRAMS: [&str; 8] = ["APPDIR", "APPIMAGE", "ARGV0", "OWD", "LD_LIBRARY_PATH", "PYTHONHOME", "PYTHONPATH", "LANGUAGE"];

impl Pc {
    pub fn real() -> Pc {
        let env: BTreeMap<_, _> = std::env::vars_os().collect();
        // SAFETY: only asks for a number
        let uid = unsafe { libc::getuid() };
        let home = std::env::home_dir().filter(|h| h.is_absolute()).unwrap_or_else(|| "/".into());
        Pc {
            root: "/".into(),
            home,
            uid,
            env,
            answers: None,
            errors: None,
            time: None,
            clock: None,
            calendar: None,
            odd: Arc::default(),
            typist: None,
            own_language: false,
            cut_off: None,
        }
    }

    /// A made-up PC in this folder, for tests. It has no programs and no settings until the test adds some.
    pub fn pretend(folder: &Path) -> Pc {
        let home = folder.join("home/alex");
        fs::create_dir_all(&home).expect("a folder for the test");
        let answers: Answers = Arc::new(|_| None);
        Pc {
            root: folder.into(),
            home,
            uid: 1000,
            env: BTreeMap::new(),
            answers: Some(answers),
            errors: None,
            time: None,
            clock: None,
            calendar: None,
            odd: Arc::default(),
            typist: None,
            own_language: false,
            cut_off: None,
        }
    }

    /// Programs of the made-up PC: gets the whole command, and says its exit code and output. None: there is no such program.
    pub fn answers(mut self, how: impl Fn(&[&str]) -> Option<(i32, String)> + Send + Sync + 'static) -> Pc {
        self.answers = Some(Arc::new(move |cmd| how(&cmd.iter().map(String::as_str).collect::<Vec<_>>())));
        self
    }

    /// What the programs of the made-up PC say about problems. Only `ask` hears that.
    pub fn errors(mut self, how: impl Fn(&[&str]) -> String + Send + Sync + 'static) -> Pc {
        self.errors = Some(Arc::new(how));
        self
    }

    /// Programs of the made-up PC as a list: the first words of a command, its exit code and its output.
    pub fn programs(self, list: &[(&str, i32, &str)]) -> Pc {
        let list: Vec<(String, i32, String)> = list.iter().map(|(a, b, c)| (a.to_string(), *b, c.to_string())).collect();
        self.answers(move |cmd| {
            let whole = cmd.join(" ");
            let fits = |words: &str| whole == words || whole.starts_with(words) && whole[words.len()..].starts_with(' ');
            list.iter().filter(|(words, ..)| fits(words)).max_by_key(|(words, ..)| words.len()).map(|(_, code, out)| (*code, out.clone()))
        })
    }

    pub fn with_env(mut self, name: &str, value: impl AsRef<OsStr>) -> Pc {
        self.env.insert(name.into(), value.as_ref().into());
        self
    }

    pub fn without_env(mut self, name: &str) -> Pc {
        self.env.remove(OsStr::new(name));
        self
    }

    /// The same PC, whose commands get no keys of the session. sockets: and no sockets without a file, see `apart.rs`.
    pub fn cut_off(mut self, sockets: bool) -> Pc {
        self.cut_off = Some(sockets);
        self
    }

    /// Does the same for a command that somebody else has made.
    pub fn limit(&self, command: &mut Command) {
        if let Some(sockets) = self.cut_off {
            apart::cut_off(command, sockets);
        }
    }

    /// The same PC, where programs are looked for in these folders too, after the usual ones.
    pub fn looking_in(self, folders: &[PathBuf]) -> Pc {
        let more = folders.iter().filter_map(|f| f.to_str()).filter(|f| !f.contains(':'));
        let path = more.fold(self.search_path(), |path, folder| if path.split(':').any(|p| p == folder) { path } else { path + ":" + folder });
        self.with_env("PATH", path)
    }

    /// Programs get nothing but these variables. For the admin helper, which believes nothing that it was started with.
    pub fn with_only(mut self, env: impl IntoIterator<Item = (OsString, OsString)>) -> Pc {
        self.env = env.into_iter().collect();
        self
    }

    /// Stops the clock of the made-up PC.
    pub fn at(mut self, time: f64) -> Pc {
        self.time = Some(time);
        self
    }

    /// Gives the made-up PC a clock for `steady` and `sleep` that the test moves.
    pub fn with_clock(mut self, clock: &Clock) -> Pc {
        self.clock = Some(clock.clone());
        self
    }

    /// The same for `now`: its time is in seconds since 1970.
    pub fn with_calendar(mut self, clock: &Clock) -> Pc {
        self.calendar = Some(clock.clone());
        self
    }

    /// The same PC, and somebody shows what is typed on it.
    pub fn typing(mut self, typist: Option<Arc<dyn Typist>>) -> Pc {
        self.typist = typist;
        self
    }

    /// For who starts a program by itself, and reads what it says or lets it go.
    pub fn types<S: AsRef<OsStr>>(&self, cmd: &[S]) {
        if let Some(typist) = &self.typist {
            typist.end(typist.begin(&typed::line(cmd, false), false), None);
        }
    }

    fn begin(&self, cmd: &[OsString], asks: bool) -> Option<u64> {
        self.typist.as_ref().map(|typist| typist.begin(&typed::line(cmd, false), asks))
    }

    fn end(&self, number: Option<u64>, answer: impl FnOnce() -> Option<Answer>) {
        if let (Some(typist), Some(number)) = (&self.typist, number) {
            typist.end(number, answer());
        }
    }

    /// Is this one of the PCs that `pretend` makes?
    pub fn made_up(&self) -> bool {
        self.answers.is_some()
    }

    /// Writes a file of the made-up PC, such as "/proc/uptime".
    pub fn put(&self, path: &str, text: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path(path);
        fs::create_dir_all(path.parent().expect("a file is in a folder")).expect("a folder for the test");
        fs::write(&path, text).expect("a file for the test");
        path
    }

    /// Seconds since 1970.
    pub fn now(&self) -> f64 {
        self.calendar.as_ref().map(Clock::time).or(self.time).unwrap_or_else(text::now)
    }

    /// Seconds of a clock that never jumps, to measure how long something takes. Its number alone means nothing.
    pub fn steady(&self) -> f64 {
        static BEGUN: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
        self.clock.as_ref().map_or_else(|| BEGUN.elapsed().as_secs_f64(), Clock::time)
    }

    pub fn sleep(&self, seconds: f64) {
        match &self.clock {
            Some(clock) => clock.forward(seconds),
            None => std::thread::sleep(Duration::from_secs_f64(seconds)),
        }
    }

    /// Where a file of the system is: "/proc/uptime" on a real PC, and in the folder of a made-up one.
    pub fn path(&self, path: impl AsRef<Path>) -> PathBuf {
        let path = path.as_ref();
        self.root.join(path.strip_prefix("/").unwrap_or(path))
    }

    /// The other way round, for what is shown.
    pub fn shown(&self, path: &Path) -> PathBuf {
        match path.strip_prefix(&self.root) {
            Ok(inside) if self.root != Path::new("/") => Path::new("/").join(inside),
            _ => path.into(),
        }
    }

    /// The text of a file of the system. None when it isn't there or can't be read.
    pub fn read(&self, path: impl AsRef<Path>) -> Option<String> {
        fs::read(self.path(path)).ok().map(|bytes| String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
    }

    /// The same for a file with one short value, without the spaces around it. "" when there is none.
    pub fn word(&self, path: impl AsRef<Path>) -> String {
        self.read(path).map(|text| text.trim().to_string()).unwrap_or_default()
    }

    pub fn exists(&self, path: impl AsRef<Path>) -> bool {
        self.path(path).exists()
    }

    /// What is in a folder of the system, sorted by name. Nothing when it can't be read.
    pub fn list(&self, folder: impl AsRef<Path>) -> Vec<PathBuf> {
        in_folder(&self.path(folder))
    }

    /// A variable of the user's session. "" counts as none.
    pub fn env(&self, name: &str) -> Option<String> {
        self.env.get(OsStr::new(name)).map(|v| v.to_string_lossy().into_owned()).filter(|v| !v.is_empty())
    }

    /// The path in a variable, also one that isn't text. None: it isn't set, or doesn't begin at the top.
    pub fn env_path(&self, name: &str) -> Option<PathBuf> {
        self.env.get(OsStr::new(name)).map(PathBuf::from).filter(|p| p.is_absolute())
    }

    fn folder_in(&self, name: &str, usual: &str) -> PathBuf {
        self.env_path(name).unwrap_or_else(|| self.home.join(usual))
    }

    /// Where programs keep their data: the menu, the icons and the Trash follow this setting, on the few PCs that have it.
    pub fn data_home(&self) -> PathBuf {
        self.folder_in("XDG_DATA_HOME", ".local/share")
    }

    /// The same for their settings, and for what starts with the session.
    pub fn config_home(&self) -> PathBuf {
        self.folder_in("XDG_CONFIG_HOME", ".config")
    }

    /// The environment for system commands: without what an AppImage adds, and in English.
    pub fn child_env(&self) -> BTreeMap<OsString, OsString> {
        let mut env = self.env.clone();
        env.retain(|k, _| !NOT_FOR_PROGRAMS.iter().any(|n| k == n));
        env.insert("PATH".into(), self.search_path().into());
        env.insert("LC_ALL".into(), "C.UTF-8".into());
        env.insert("LANG".into(), "C.UTF-8".into()); // some only look at this one, such as VeraCrypt
        env.insert("HOME".into(), self.home.clone().into());
        env
    }

    /// The one for what the user will work with: in the language of the user. The other one is for commands whose answers are read.
    pub fn env_of_user(&self) -> BTreeMap<OsString, OsString> {
        let mut env = self.child_env();
        for name in ["LC_ALL", "LANGUAGE", "LANG"] {
            env.remove(OsStr::new(name));
            env.extend(self.env(name).map(|value| (name.into(), value.into())));
        }
        env
    }

    /// The same PC for commands whose windows the user will work with. Nothing can be read from what they say.
    pub fn in_own_language(&self) -> Pc {
        Pc { own_language: true, ..self.clone() }
    }

    fn search_path(&self) -> String {
        let path = self.env("PATH").unwrap_or_else(|| if self.answers.is_some() { String::new() } else { "/usr/bin:/bin".into() });
        let mut folders: Vec<&str> = path.split(':').collect();
        if self.answers.is_none() {
            for more in ["/usr/sbin", "/sbin"] {
                if !folders.contains(&more) {
                    folders.push(more);
                }
            }
        }
        folders.join(":")
    }

    /// The file of a program.
    pub fn which(&self, name: &str) -> Option<PathBuf> {
        let runs = |p: &Path| p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
        if name.contains('/') {
            return Some(self.path(name)).filter(|p| runs(p));
        }
        self.search_path().split(':').filter(|f| !f.is_empty()).map(|f| Path::new(f).join(name)).find(|p| runs(p))
    }

    pub fn have(&self, name: &str) -> bool {
        self.which(name).is_some() || self.answers.as_ref().is_some_and(|a| a(&[name.into()]).is_some() || a(&["have".into(), name.into()]).is_some())
    }

    /// Runs a command quietly. Says its exit code and output: MISSING if there is no such program, TOO_SLOW after a minute.
    pub fn run<S: AsRef<OsStr>>(&self, cmd: impl IntoIterator<Item = S>) -> (i32, String) {
        self.run_for(60.0, cmd)
    }

    /// The same with another limit, in seconds.
    pub fn run_for<S: AsRef<OsStr>>(&self, limit: f64, cmd: impl IntoIterator<Item = S>) -> (i32, String) {
        let (code, out) = self.run_bytes(limit, cmd);
        (code, String::from_utf8_lossy(&out).trim().to_string())
    }

    /// The same for output that isn't text, such as names of files that end with a zero byte.
    pub fn run_bytes<S: AsRef<OsStr>>(&self, limit: f64, cmd: impl IntoIterator<Item = S>) -> (i32, Vec<u8>) {
        let cmd: Vec<OsString> = cmd.into_iter().map(|s| s.as_ref().to_owned()).collect();
        if let Some((code, out)) = self.pretended(&cmd) {
            if code != MISSING {
                let number = self.begin(&cmd, true);
                self.end(number, || Some(Answer::of(&cmd, &[out.as_bytes()])));
            }
            return (code, out.into_bytes());
        }
        let Some(mut command) = self.command(&cmd) else { return (MISSING, vec![]) };
        let number = self.begin(&cmd, true);
        // what it says about problems is only for the one who shows it
        let problems = if number.is_some() { Stdio::piped() } else { Stdio::null() };
        let started = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(problems).process_group(0).spawn();
        let ((code, out, errors), none) = match started.map(|child| gather(child, limit)) {
            Ok(Some(said)) => (said, None),
            Ok(None) => ((TOO_SLOW, vec![], vec![]), Some(NoAnswer::TooSlow(limit as u64))),
            Err(_) => ((MISSING, vec![], vec![]), Some(NoAnswer::NotStarted)),
        };
        self.end(number, || Some(Answer { none, ..Answer::of(&cmd, &[&out, &errors]) }));
        (code, out)
    }

    /// For whoever has to understand a program: its output as it is, and apart from that what it says about problems. more: variables for it.
    /// It gets no input and no terminal, so a hidden question can't wait for an answer. After the limit, everything that it started ends too.
    pub fn ask<S: AsRef<OsStr>>(&self, limit: f64, more: &[(&str, &OsStr)], cmd: impl IntoIterator<Item = S>) -> Said {
        let cmd: Vec<OsString> = cmd.into_iter().map(|s| s.as_ref().to_owned()).collect();
        if let Some((code, out)) = self.pretended(&cmd) {
            let words: Vec<_> = cmd.iter().map(|w| w.to_string_lossy()).collect();
            let errors = self.errors.as_ref().map(|how| how(&words.iter().map(|w| &**w).collect::<Vec<_>>())).unwrap_or_default();
            if code != MISSING {
                let number = self.begin(&cmd, true);
                self.end(number, || Some(Answer::of(&cmd, &[out.as_bytes(), errors.as_bytes()])));
            }
            return Said { code, out, errors };
        }
        let nothing = |code| Said { code, ..Said::default() };
        let Some(mut command) = self.command(&cmd) else { return nothing(MISSING) };
        command.envs(more.iter().copied()).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let number = self.begin(&cmd, true);
        let said = own_session(&mut command).spawn().map(|child| gather(child, limit));
        self.end(number, || {
            Some(match &said {
                Ok(Some((_, out, errors))) => Answer::of(&cmd, &[out, errors]),
                Ok(None) => Answer { none: Some(NoAnswer::TooSlow(limit as u64)), ..Answer::default() },
                Err(_) => Answer { none: Some(NoAnswer::NotStarted), ..Answer::default() },
            })
        });
        let text = |all: Vec<u8>| String::from_utf8_lossy(&all).into_owned();
        let Ok(said) = said else { return nothing(MISSING) };
        match said {
            Some((code, out, errors)) => Said { code, out: text(out), errors: text(errors) },
            None => nothing(TOO_SLOW),
        }
    }

    /// The answer of a made-up PC. None: this command really runs.
    fn pretended(&self, cmd: &[OsString]) -> Option<(i32, String)> {
        let answers = self.answers.as_ref()?;
        let words: Vec<String> = cmd.iter().map(|w| w.to_string_lossy().into_owned()).collect();
        match answers(&words) {
            None if self.which(&words[0]).is_some() => None,
            found => Some(found.unwrap_or((MISSING, String::new()))),
        }
    }

    /// A command with the right environment, for whoever needs more than `run` and `stream`. None: there is no such program.
    pub fn command<S: AsRef<OsStr>>(&self, cmd: &[S]) -> Option<Command> {
        let program = self.which(cmd.first()?.as_ref().to_str()?)?;
        let mut command = Command::new(program);
        let env = if self.own_language { self.env_of_user() } else { self.child_env() };
        command.arg0(cmd[0].as_ref()).args(&cmd[1..]).env_clear().envs(env);
        self.limit(&mut command);
        Some(command)
    }

    /// Runs a command and passes on each line it prints. Says its exit code.
    pub fn stream<S: AsRef<OsStr>>(&self, cmd: &[S], emit: &mut dyn Emit) -> i32 {
        self.stream_with(cmd, emit, None, &Stopper::default())
    }

    /// The same with something to read for the command, and with a way to stop it.
    ///
    /// If emit can draw, the command gets a terminal of its own, because many programs say much less without one. Its input is always empty
    /// and it can't reach the user's terminal, so a hidden question can never make it wait.
    pub fn stream_with<S: AsRef<OsStr>>(&self, cmd: &[S], emit: &mut dyn Emit, input: Option<&str>, stopper: &Stopper) -> i32 {
        let types = input.map(str::to_owned).map(|words| Box::new(move |mut to: ChildStdin| to.write_all(words.as_bytes())) as Types);
        self.stream_typed(cmd, emit, types, stopper)
    }

    /// The same for a command that is typed to while it runs: `types` does so in a thread of its own.
    pub fn stream_typed<S: AsRef<OsStr>>(&self, cmd: &[S], emit: &mut dyn Emit, types: Option<Types>, stopper: &Stopper) -> i32 {
        self.stream_as(cmd, emit, types, false, stopper)
    }

    /// The same for a command that reads a password from its input and nothing else. If emit can draw, it still gets a terminal for what it says.
    pub fn stream_told<S: AsRef<OsStr>>(&self, cmd: &[S], emit: &mut dyn Emit, password: &Secret, stopper: &Stopper) -> i32 {
        let words = format!("{}\n", password.bare());
        self.stream_as(cmd, emit, Some(Box::new(move |mut to| to.write_all(words.as_bytes()))), true, stopper)
    }

    /// The same for a command that asks one thing after the other: see `talk`. It reads what is typed from a pipe.
    pub fn talk<S: AsRef<OsStr>>(&self, cmd: &[S], emit: &mut dyn Emit, asked: &mut dyn FnMut(&str, &str) -> Reply, stopper: &Stopper) -> i32 {
        if stopper.stopped() {
            return -libc::SIGTERM;
        }
        let words: Vec<OsString> = cmd.iter().map(|s| s.as_ref().to_owned()).collect();
        let number = self.begin(&words, false);
        let mut kept = Kept { emit, answer: Answer::default(), screen: Screen::default() };
        let code = match (self.pretended(&words), self.command(&words)) {
            (Some((code, out)), _) => {
                out.lines().for_each(|line| kept.line(line));
                code
            }
            (None, Some(mut command)) => in_talk(&mut command, &mut kept, asked, stopper),
            (None, None) => {
                kept.line(&not_there(&words[0]));
                MISSING
            }
        };
        let shown = kept.emit.shown();
        self.end(number, || (!shown).then(|| kept.answer(&words)));
        code
    }

    /// draws: also with something to type, it gets a terminal for what it says.
    fn stream_as<S: AsRef<OsStr>>(&self, cmd: &[S], emit: &mut dyn Emit, types: Option<Types>, draws: bool, stopper: &Stopper) -> i32 {
        if stopper.stopped() {
            return -libc::SIGTERM;
        }
        let words: Vec<OsString> = cmd.iter().map(|s| s.as_ref().to_owned()).collect();
        let number = self.begin(&words, false);
        if number.is_none() || emit.shown() {
            let code = self.stream_words(&words, emit, types, draws, stopper);
            self.end(number, || None);
            return code;
        }
        let mut kept = Kept { emit, answer: Answer::default(), screen: Screen::default() };
        let code = self.stream_words(&words, &mut kept, types, draws, stopper);
        self.end(number, || Some(kept.answer(&words)));
        code
    }

    fn stream_words(&self, words: &[OsString], emit: &mut dyn Emit, types: Option<Types>, draws: bool, stopper: &Stopper) -> i32 {
        let Some(first) = words.first() else { return MISSING };
        if let Some((code, out)) = self.pretended(words) {
            if code == MISSING {
                emit.line(&not_there(first));
            }
            out.lines().for_each(|line| emit.line(line));
            return code;
        }
        let Some(mut command) = self.command(words) else {
            emit.line(&not_there(first));
            return MISSING;
        };
        if emit.draws() && (draws || types.is_none()) {
            return in_terminal(&mut command, emit, types, stopper);
        }
        in_pipe(&mut command, &mut |line| emit.line(&text::clean_line(&String::from_utf8_lossy(line))), types, stopper)
    }

    /// The same for output with names of files, which can hold anything: passes on each line as it is, without its end. It gets no terminal.
    pub fn stream_bytes<S: AsRef<OsStr>>(&self, cmd: &[S], each: &mut dyn FnMut(&[u8]), stopper: &Stopper) -> i32 {
        if stopper.stopped() {
            return -libc::SIGTERM;
        }
        let words: Vec<OsString> = cmd.iter().map(|s| s.as_ref().to_owned()).collect();
        let number = self.begin(&words, false);
        let code = self.bytes_of(&words, each, stopper);
        self.end(number, || None);
        code
    }

    fn bytes_of(&self, words: &[OsString], each: &mut dyn FnMut(&[u8]), stopper: &Stopper) -> i32 {
        let Some(first) = words.first() else { return MISSING };
        if let Some((code, out)) = self.pretended(words) {
            if code == MISSING {
                each(not_there(first).as_bytes());
            }
            out.lines().for_each(|line| each(line.as_bytes()));
            return code;
        }
        match self.command(words) {
            Some(mut command) => in_pipe(&mut command, each, None, stopper),
            None => {
                each(not_there(first).as_bytes());
                MISSING
            }
        }
    }

    /// Where the records of the runs are.
    pub fn log_dir(&self) -> PathBuf {
        self.documents().unwrap_or_else(|| self.home.join("Documents")).join("maintenance-logs")
    }

    /// The folder for documents, which has another name in each language. It is read here and not with xdg-user-dir, because the window
    /// wants to know it while it draws. None: the settings of the desktop don't name one, or only the home folder.
    fn documents(&self) -> Option<PathBuf> {
        let said = fs::read_to_string(self.config_home().join("user-dirs.dirs")).ok()?;
        let named = |line: &str| Some(line.trim().strip_prefix("XDG_DOCUMENTS_DIR=\"")?.strip_suffix('"')?.replace('\\', ""));
        let named = said.lines().rev().find_map(named)?;
        let folder = named.strip_prefix("$HOME").map_or_else(|| named.clone().into(), |rest| self.home.join(rest.trim_start_matches('/')));
        (folder.is_absolute() && folder != self.home).then_some(folder)
    }
}

fn not_there(program: &OsStr) -> String {
    format!("{}: {}", program.to_string_lossy(), text::reason(&std::io::Error::from_raw_os_error(libc::ENOENT)))
}

/// What is in a folder, sorted by name. Nothing when it can't be read.
pub fn in_folder(folder: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(folder).map(|d| d.flatten().map(|f| f.path()).collect()).unwrap_or_default();
    found.sort_by(|a, b| a.as_os_str().as_bytes().cmp(b.as_os_str().as_bytes()));
    found
}

/// Its own session: it can't ask on the user's terminal, and it can be ended together with all that it started.
fn own_session(command: &mut Command) -> &mut Command {
    // SAFETY: setsid is allowed between fork and exec
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        })
    }
}

/// How long what a program said is waited for after its end. Something that it left running in the background can keep its output open.
const LATE: Duration = Duration::from_secs(1);
/// The most of an answer that is kept. Nothing that is asked here says so much, but a program with an error can.
const MOST: usize = 256 << 20;
/// The same for one line.
const LONG_LINE: usize = 1 << 20;

/// Has it ended? Its number stays its own until it is waited for.
fn has_ended(child: &Child) -> bool {
    // SAFETY: only looks, and leaves the result for the real wait
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        let known = libc::waitid(libc::P_PID, child.id(), &mut info, libc::WEXITED | libc::WNOWAIT | libc::WNOHANG) == 0;
        known && info.si_pid() != 0
    }
}

/// Listens to a program.
struct Ear<'a> {
    child: &'a Child,
    /// When it was seen that it has ended.
    gone: Option<Instant>,
    /// The time is over then.
    end: Option<Instant>,
}
impl<'a> Ear<'a> {
    fn new(child: &'a Child, end: Option<Instant>) -> Ear<'a> {
        Ear { child, gone: None, end }
    }

    /// Waits until some of these have something to read, or are closed. None: nothing of the program comes any more, or the time is over.
    fn wait(&mut self, files: &[BorrowedFd]) -> Option<Vec<bool>> {
        loop {
            if self.gone.is_none() && has_ended(self.child) {
                self.gone = Some(Instant::now());
            }
            let left = self.end.map_or(Duration::MAX, |end| end.saturating_duration_since(Instant::now()));
            if left.is_zero() || self.gone.is_some_and(|at| at.elapsed() >= LATE) {
                return None;
            }
            let mut all: Vec<PollFd> = files.iter().map(|file| PollFd::new(*file, PollFlags::POLLIN)).collect();
            match poll(&mut all, PollTimeout::from(left.as_millis().clamp(1, 200) as u16)) {
                Ok(0) | Err(Errno::EINTR) => {}
                Ok(_) => return Some(all.iter().map(|file| file.revents().is_some_and(|what| !what.is_empty())).collect()),
                Err(_) => return None,
            }
        }
    }
}

/// Reads all that a program says, and waits for its end. None: that took too long, so it was ended with all that it had started.
fn gather(mut child: Child, limit: f64) -> Option<(i32, Vec<u8>, Vec<u8>)> {
    let end = Instant::now() + Duration::from_secs_f64(limit);
    let ends = [child.stdout.take().map(OwnedFd::from), child.stderr.take().map(OwnedFd::from)];
    let mut open: Vec<(usize, File)> = ends.into_iter().enumerate().filter_map(|(n, end)| Some((n, File::from(end?)))).collect();
    let (mut said, mut buffer) = ([vec![], vec![]], vec![0; 65536]);
    let mut ear = Ear::new(&child, Some(end));
    while !open.is_empty() {
        let Some(ready) = ear.wait(&open.iter().map(|(_, file)| file.as_fd()).collect::<Vec<_>>()) else { break };
        let mut ready = ready.into_iter();
        open.retain_mut(|(n, file)| {
            !ready.next().unwrap_or_default()
                || match file.read(&mut buffer) {
                    Ok(read @ 1..) => {
                        let room = MOST - said[*n].len();
                        said[*n].extend_from_slice(&buffer[..read.min(room)]);
                        true
                    }
                    Err(e) => e.kind() == std::io::ErrorKind::Interrupted,
                    Ok(0) => false,
                }
        });
    }
    // it can go on without them
    let mut nap = Duration::from_micros(200);
    let ended = loop {
        match child.try_wait() {
            Ok(None) if Instant::now() < end => {
                std::thread::sleep(nap);
                nap = (nap * 2).min(Duration::from_millis(20));
            }
            Ok(status) => break status,
            Err(_) => break None,
        }
    };
    let [out, errors] = said;
    match ended {
        Some(status) => Some((code_of(status), out, errors)),
        None => {
            // SAFETY: only sends a signal, to a group that is still there because nobody waited for it
            unsafe { libc::killpg(child.id() as i32, libc::SIGKILL) };
            let _ = child.wait();
            None
        }
    }
}

fn in_pipe(command: &mut Command, each: &mut dyn FnMut(&[u8]), types: Option<Types>, stopper: &Stopper) -> i32 {
    let (reader, writer) = match std::io::pipe() {
        Ok(ends) => ends,
        Err(e) => {
            each(text::reason(&e).as_bytes());
            return MISSING;
        }
    };
    let errors = match writer.try_clone() {
        Ok(w) => w,
        Err(e) => {
            each(text::reason(&e).as_bytes());
            return MISSING;
        }
    };
    command.stdin(if types.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(writer).stderr(errors);
    let started = own_session(command).spawn();
    command.stdout(Stdio::null()).stderr(Stdio::null()); // closes our own ends, or the pipe would never end
    let mut child = match started {
        Ok(child) => child,
        Err(e) => {
            each(text::reason(&e).as_bytes());
            return MISSING;
        }
    };
    stopper.holds(&child);
    if let (Some(pipe), Some(types)) = (child.stdin.take(), types) {
        std::thread::spawn(move || types(pipe)); // it can end without reading all of it
    }
    let (mut reader, mut line, mut buffer) = (File::from(OwnedFd::from(reader)), vec![], vec![0; 65536]);
    let mut ear = Ear::new(&child, None);
    while ear.wait(&[reader.as_fd()]).is_some() {
        let read = match reader.read(&mut buffer) {
            Ok(read @ 1..) => read,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            _ => break,
        };
        for part in buffer[..read].split_inclusive(|b| *b == b'\n') {
            line.extend_from_slice(part);
            if line.ends_with(b"\n") || line.len() > LONG_LINE {
                each(line.strip_suffix(b"\n").unwrap_or(&line));
                line.clear();
            }
        }
    }
    if !line.is_empty() {
        each(&line);
    }
    stopper.wait(&mut child)
}

/// Passes on what a command says, and its questions to `asked`.
fn in_talk(command: &mut Command, emit: &mut dyn Emit, asked: &mut dyn FnMut(&str, &str) -> Reply, stopper: &Stopper) -> i32 {
    let draws = emit.draws();
    let mut said = |what: Heard| match what {
        Heard::Line(line) if draws => emit.draw(&format!("{line}\r\n")),
        Heard::Now(line) if draws => emit.draw(&format!("{line}\r")),
        Heard::Line(line) => emit.line(&text::clean_line(line)),
        Heard::Now(_) => {}
    };
    let started = std::io::pipe().and_then(|(reader, writer)| {
        command.stdin(Stdio::piped()).stdout(writer.try_clone()?).stderr(writer);
        let started = own_session(command).spawn();
        command.stdout(Stdio::null()).stderr(Stdio::null()); // closes our own ends, or the pipe would never end
        Ok((File::from(OwnedFd::from(reader)), started?))
    });
    let (mut reader, mut child) = match started {
        Ok(started) => started,
        Err(e) => {
            said(Heard::Line(&text::reason(&e)));
            return MISSING;
        }
    };
    stopper.holds(&child);
    let (mut talk, mut buffer) = (Talk::with(child.stdin.take()), vec![0; 65536]);
    let mut ear = Ear::new(&child, None);
    while ear.wait(&[reader.as_fd()]).is_some() {
        match reader.read(&mut buffer) {
            Ok(read @ 1..) => talk.hear(&buffer[..read], asked, &mut said),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            _ => break,
        }
    }
    talk.end(&mut said);
    stopper.wait(&mut child)
}

/// A terminal: our end of it, and the other one twice. Other programs that start at the same moment get none of them, or it would stay open.
fn terminal() -> std::io::Result<(File, File, File)> {
    let ours = posix_openpt(OFlag::O_RDWR | OFlag::O_NOCTTY | OFlag::O_CLOEXEC)?;
    grantpt(&ours)?;
    unlockpt(&ours)?;
    let size = Winsize { ws_row: crate::term::HEIGHT, ws_col: crate::term::WIDTH as u16, ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: only sets the size of a terminal that was opened here
    if unsafe { libc::ioctl(ours.as_raw_fd(), libc::TIOCSWINSZ, &size) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let theirs = File::options().read(true).write(true).custom_flags(libc::O_NOCTTY).open(ptsname_r(&ours)?)?;
    // SAFETY: the number belongs to nobody else from here on
    let ours = unsafe { OwnedFd::from_raw_fd(ours.into_raw_fd()) };
    Ok((ours.into(), theirs.try_clone()?, theirs))
}

fn in_terminal(command: &mut Command, emit: &mut dyn Emit, types: Option<Types>, stopper: &Stopper) -> i32 {
    let (mut ours, out, errors) = match terminal() {
        Ok(ends) => ends,
        Err(e) => {
            emit.draw(&format!("{}\n", text::reason(&e)));
            return MISSING;
        }
    };
    for (name, value) in [("TERM", "xterm"), ("GIT_TERMINAL_PROMPT", "0"), ("SSH_ASKPASS_REQUIRE", "never"), ("GIT_PAGER", "cat"), ("PAGER", "cat")] {
        command.env(name, value);
    }
    command.stdin(if types.is_some() { Stdio::piped() } else { Stdio::null() });
    let started = own_session(command.stdout(out).stderr(errors)).spawn();
    command.stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = match started {
        Ok(child) => child,
        Err(e) => {
            emit.draw(&format!("{}\n", text::reason(&e)));
            return MISSING;
        }
    };
    stopper.holds(&child);
    if let (Some(pipe), Some(types)) = (child.stdin.take(), types) {
        std::thread::spawn(move || types(pipe));
    }
    let (mut decoder, mut buffer) = (Decoder::default(), vec![0; 65536]);
    let mut ear = Ear::new(&child, None);
    while ear.wait(&[ours.as_fd()]).is_some() {
        match ours.read(&mut buffer) {
            Ok(read @ 1..) => emit.draw(&decoder.feed(&buffer[..read])),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            _ => break, // an error is the way Linux says that everyone has closed the terminal
        }
    }
    stopper.wait(&mut child)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn the_folder_for_documents() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        let named = |text: &str| {
            fs::create_dir_all(pc.config_home()).unwrap();
            fs::write(pc.config_home().join("user-dirs.dirs"), text).unwrap();
            pc.log_dir()
        };
        assert_eq!(pc.log_dir(), pc.home.join("Documents/maintenance-logs"));
        let german = "# a note\nXDG_MUSIC_DIR=\"$HOME/Musik\"\nXDG_DOCUMENTS_DIR=\"$HOME/Dokumente \\\"neu\\\"\"\n";
        assert_eq!(named(german), pc.home.join("Dokumente \"neu\"/maintenance-logs"));
        assert_eq!(named("XDG_DOCUMENTS_DIR=\"/data/papers\"\n"), Path::new("/data/papers/maintenance-logs"));
        for nothing in ["XDG_DOCUMENTS_DIR=\"$HOME/\"\n", "XDG_DOCUMENTS_DIR=\"papers\"\n", "XDG_DOCUMENTS_DIR=\n", ""] {
            assert_eq!(named(nothing), pc.home.join("Documents/maintenance-logs"), "{nothing}");
        }
    }

    #[derive(Default)]
    struct Drawn(Vec<(Option<Instant>, String)>);
    impl Emit for Drawn {
        fn line(&mut self, text: &str) {
            self.0.push((None, text.into()));
        }
        fn draws(&self) -> bool {
            true
        }
        fn draw(&mut self, text: &str) {
            self.0.push((Some(Instant::now()), text.into()));
        }
    }

    /// What a typist hears, one line for each beginning and end.
    #[derive(Default)]
    struct Notes(Mutex<Vec<String>>);
    impl Typist for Notes {
        fn begin(&self, command: &str, asks: bool) -> u64 {
            self.0.lock().unwrap().push(format!("{command}{}", if asks { " ?" } else { "" }));
            0
        }
        fn end(&self, _number: u64, answer: Option<Answer>) {
            self.0.lock().unwrap().push(answer.map_or("shown".into(), |a| if a.private { "private".into() } else { a.lines.join("|") }));
        }
    }

    #[test]
    fn somebody_shows_what_is_typed() {
        let folder = tempfile::tempdir().unwrap();
        let made_up = Pc::pretend(folder.path()).programs(&[("rpm", 1, "a\nb"), ("crontab", 0, "x")]).errors(|_| "why".into());
        for pc in [Pc::real(), made_up] {
            let real = !pc.made_up();
            let notes = Arc::new(Notes::default());
            let pc = pc.typing(Some(notes.clone()));
            let heard = || std::mem::take(&mut *notes.0.lock().unwrap());
            let cmd: &[&str] = if real { &["sh", "-c", "echo a; echo b; echo why >&2; exit 1"] } else { &["rpm", "-q", "x"] };
            let line = if real { "$ sh -c 'echo a; echo b; echo why >&2; exit 1'" } else { "$ rpm -q x" };
            assert_eq!(pc.run(cmd), (1, "a\nb".into()));
            assert_eq!(heard(), [format!("{line} ?"), if real { "a|b|why" } else { "a|b" }.into()]);
            assert_eq!(pc.ask(5.0, &[], cmd).errors.trim(), "why");
            assert_eq!(heard(), [format!("{line} ?"), "a|b|why".into()]);
            let (mut list, all) = (vec![], if real { "a|b|why" } else { "a|b" });
            pc.stream(cmd, &mut list);
            assert_eq!((list.len(), heard()), (all.split('|').count(), vec![line.to_string(), all.into()]));
            pc.stream(cmd, &mut Each(|_: &str| {}));
            pc.stream_bytes(cmd, &mut |_| {}, &Stopper::default());
            pc.types(cmd);
            assert_eq!(heard(), [line, "shown", line, "shown", line, "shown"]);
            // it only finds out whether something is there, and a step says what is missing, like a terminal
            assert_eq!(pc.run(["no-such-tool"]).0, MISSING);
            assert_eq!(pc.ask(5.0, &[], ["no-such-tool"]).code, MISSING);
            assert!(heard().is_empty());
            assert_eq!(pc.stream(&["no-such-tool"], &mut Silence), MISSING);
            assert_eq!(heard(), ["$ no-such-tool", "no-such-tool: No such file or directory"]);
        }
        let notes = Arc::new(Notes::default());
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).programs(&[("crontab", 0, "x")]).typing(Some(notes.clone()));
        pc.run(["crontab", "-l"]);
        pc.stream(&["crontab", "-l"], &mut Silence);
        assert_eq!(*notes.0.lock().unwrap(), ["$ crontab -l ?", "private", "$ crontab -l", "private"]);
    }

    /// Something that draws like on a terminal, for itself alone.
    #[test]
    fn a_terminal_that_nobody_sees() {
        struct Hidden(String);
        impl Emit for Hidden {
            fn line(&mut self, text: &str) {
                self.0 += text;
            }
            fn draws(&self) -> bool {
                true
            }
            fn draw(&mut self, text: &str) {
                self.0 += text;
            }
            fn shown(&self) -> bool {
                false
            }
        }
        let (notes, mut hidden) = (Arc::new(Notes::default()), Hidden(String::new()));
        let cmd = ["sh", "-c", "[ -t 1 ] && printf '10%%\\r99%%\\nend\\n'"];
        assert_eq!(Pc::real().typing(Some(notes.clone())).stream(&cmd, &mut hidden), 0);
        assert!(hidden.0.contains("10%\r99%"));
        assert_eq!(notes.0.lock().unwrap()[1], "99%|end");
    }

    #[test]
    fn a_made_up_pc() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).programs(&[("dnf", 0, "dnf5"), ("dnf check", 1, "bad"), ("systemctl --user", 3, "")]);
        pc.put("/proc/uptime", "12.5 3\n");
        assert_eq!((pc.word("/proc/uptime"), pc.read("/nothing"), pc.word("/nothing")), ("12.5 3".into(), None, String::new()));
        assert_eq!(
            (pc.run(["dnf", "check", "-q"]), pc.run(["dnf", "checks"]), pc.run(["rpm"])),
            ((1, "bad".into()), (0, "dnf5".into()), (MISSING, String::new()))
        );
        assert!(pc.have("dnf") && !pc.have("rpm") && !pc.have("sh"));
        assert_eq!(pc.shown(&pc.path("/etc/fstab")), Path::new("/etc/fstab"));
        assert_eq!(pc.data_home(), pc.home.join(".local/share"));
        assert_eq!(pc.with_env("XDG_DATA_HOME", "/data").data_home(), Path::new("/data"));
    }

    #[test]
    fn programs_run_in_english_and_without_what_the_app_was_started_with() {
        let pc = Pc::real().with_env("LANGUAGE", "de").with_env("APPIMAGE", "/x").with_env("LC_ALL", "de_DE.UTF-8");
        let (code, out) = pc.run(["sh", "-c", "echo \"$LC_ALL/$LANGUAGE/$APPIMAGE/$PATH\"; exit 3"]);
        assert_eq!(code, 3);
        assert!(out.starts_with("C.UTF-8///") && out.contains("/usr/sbin"), "{out}");
        assert_eq!(pc.run(["no-such-program-here"]).0, MISSING);
    }

    #[test]
    fn more_folders_with_programs() {
        let pc = Pc::real().with_env("PATH", "/bin:/a").without_env("HOME");
        let more = pc.clone().looking_in(&["/a".into(), "/b".into(), "/c:d".into()]);
        assert_eq!(more.search_path(), "/bin:/a:/usr/sbin:/sbin:/b");
        assert_eq!((pc.env("HOME"), pc.search_path().as_str()), (None, "/bin:/a:/usr/sbin:/sbin"));
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(Pc::pretend(folder.path()).without_env("PATH").looking_in(&["/b".into()]).search_path(), ":/b");
    }

    #[test]
    fn a_slow_program_is_ended_with_all_that_it_started() {
        let begun = Instant::now();
        assert_eq!(Pc::real().run_for(0.3, ["sh", "-c", "sleep 20 & sleep 20"]).0, TOO_SLOW);
        assert!(begun.elapsed().as_secs() < 5);
    }

    /// The shell of a user doesn't listen to the first signal, and it isn't the program that was started.
    #[test]
    fn what_a_stopped_program_leaves_behind_is_ended_too() {
        let folder = tempfile::tempdir().unwrap();
        let mark = folder.path().join("mark");
        let script = format!("(trap '' TERM; sleep 2; echo late > {}) & exec sleep 20", mark.display());
        let stopper = Stopper::default();
        let late = stopper.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            late.stop();
        });
        let begun = Instant::now();
        Pc::real().stream_with(&["sh", "-c", &script], &mut Silence, None, &stopper);
        assert!(begun.elapsed().as_millis() < 2000);
        std::thread::sleep(Duration::from_millis(2500));
        assert!(!mark.exists());
    }

    /// A service that a program starts keeps its output open. That is no reason to wait for the service.
    #[test]
    fn what_goes_on_in_the_background_is_not_waited_for() {
        let (begun, pc) = (Instant::now(), Pc::real());
        let cmd = ["sh", "-c", "sleep 30 & echo one; echo $! >&2; exit 3"];
        assert_eq!(pc.run_for(20.0, cmd), (3, "one".into()));
        let said = pc.ask(20.0, &[], cmd);
        assert_eq!((said.code, said.out.as_str()), (3, "one\n"));
        let mut lines: Vec<String> = vec![];
        assert_eq!((pc.stream(&cmd, &mut lines), lines[0].as_str()), (3, "one"));
        let mut drawn = Drawn::default();
        assert_eq!(pc.stream(&["sh", "-c", "trap '' HUP; sleep 30 & echo one; exit 3"], &mut drawn), 3);
        assert!(drawn.0[0].1.starts_with("one"));
        assert!(begun.elapsed().as_secs() < 15);
    }

    #[test]
    fn what_ignores_the_end_is_ended_anyway() {
        for draws in [false, true] {
            let (begun, stopper) = (Instant::now(), Stopper::default());
            let other = stopper.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                other.stop();
            });
            let cmd = ["sh", "-c", "trap '' TERM; while :; do sleep 0.1; done"];
            let code = match draws {
                true => Pc::real().stream_with(&cmd, &mut Drawn::default(), None, &stopper),
                false => Pc::real().stream_with(&cmd, &mut Silence, None, &stopper),
            };
            assert!(code == -libc::SIGKILL && begun.elapsed().as_secs() < 10, "{code}");
        }
    }

    fn ask(limit: f64, script: &str) -> Said {
        Pc::real().with_env("LANGUAGE", "de").with_env("LANG", "de_DE.UTF-8").ask(limit, &[("EXTRA", OsStr::new("x"))], ["sh", "-c", script])
    }

    #[test]
    fn asking_gives_all_of_the_answer() {
        let said = |code, out: &str, errors: &str| Said { code, out: out.into(), errors: errors.into() };
        assert_eq!(ask(20.0, "echo ' a '; echo b >&2; exit 4"), said(4, " a \n", "b\n"));
        assert_eq!(ask(20.0, "echo $LC_ALL $LANG ${LANGUAGE-none} $EXTRA"), said(0, "C.UTF-8 C.UTF-8 none x\n", ""));
        assert_eq!(ask(20.0, "exec >&- 2>&-; sleep 0.2; exit 3"), said(3, "", ""));
        let much = ask(20.0, "yes | head -c 300000 >&2; yes | head -c 300000");
        assert_eq!((much.out.len(), much.errors.len()), (300_000, 300_000));
        assert_eq!(Pc::real().ask(20.0, &[], ["no-such-program-here"]).code, MISSING);
    }

    #[test]
    fn asking_never_waits_for_the_user() {
        assert_eq!(Pc::real().ask(20.0, &[], ["cat"]), Said::default());
        assert!(!matches!(ask(20.0, "(read x </dev/tty)").code, 0 | TOO_SLOW));
    }

    #[test]
    fn asking_too_long_ends_all_that_was_started() {
        let folder = tempfile::tempdir().unwrap();
        let (begun, note) = (Instant::now(), folder.path().join("pid"));
        assert_eq!(ask(0.5, &format!("sleep 30 & echo $! >{}; wait", note.display())), Said { code: TOO_SLOW, ..Said::default() });
        assert_eq!(ask(0.5, "exec >&- 2>&-; sleep 30").code, TOO_SLOW);
        assert!(begun.elapsed().as_secs() < 5);
        std::thread::sleep(Duration::from_millis(200));
        let stat = fs::read_to_string(format!("/proc/{}/stat", fs::read_to_string(note).unwrap().trim())).unwrap_or_default();
        assert!(stat.is_empty() || stat.contains(") Z "), "{stat}");
    }

    #[test]
    fn lines_arrive_clean_with_errors_and_input() {
        let mut out: Vec<String> = vec![];
        let code = Pc::real().stream_with(
            &["sh", "-c", "read -r a; printf 'a\\rb\\033[1mc\\n'; echo \"err $a\" >&2; exit 4"],
            &mut out,
            Some("n\nn\n"),
            &Stopper::default(),
        );
        assert_eq!((code, out), (4, vec!["bc".to_string(), "err n".to_string()]));
    }

    #[test]
    fn typing_while_it_runs() {
        let (hear, heard) = mpsc::channel::<()>();
        let types: Types = Box::new(move |mut to| {
            to.write_all(b"one\n")?;
            heard.recv().expect("the answer to the first line");
            to.write_all(b"two\n")
        });
        let mut out = vec![];
        let mut each = Each(|line: &str| {
            out.push(line.to_string());
            let _ = hear.send(());
        });
        let code = Pc::real().stream_typed(&["sed", "-u", "s/^/got /"], &mut each, Some(types), &Stopper::default());
        assert_eq!((code, out), (0, vec!["got one".to_string(), "got two".to_string()]));
    }

    #[test]
    fn an_input_that_stays_open() {
        // timeout says 124 if it had to end cat, which waits for more
        let ask = |types: Types| {
            let mut out: Vec<String> = vec![];
            Pc::real().stream_typed(&["sh", "-c", "timeout 0.5 cat; echo $?"], &mut out, Some(types), &Stopper::default());
            out
        };
        assert_eq!(ask(Box::new(|mut to| to.write_all(b"one\n"))), ["one", "0"]);
        let ((tell, told), begun) = (mpsc::channel(), Instant::now());
        let types = stays_open("one\n");
        let out = ask(Box::new(move |to| {
            let end = types(to);
            let _ = tell.send(end.is_ok());
            end
        }));
        assert_eq!(out, ["one", "124"]);
        // and whoever types ends with the command
        assert_eq!((told.recv_timeout(Duration::from_secs(5)), begun.elapsed().as_secs() < 5), (Ok(true), true));
    }

    #[test]
    fn lines_as_they_are() {
        let mut out: Vec<Vec<u8>> = vec![];
        let script = "printf 'a\\r\\033[1m\\377\\n\\nb'; read -r x; echo \"$x\" >&2; exit 4";
        let code = Pc::real().stream_bytes(&["sh", "-c", script], &mut |line| out.push(line.into()), &Stopper::default());
        assert_eq!((code, out), (4, vec![b"a\r\x1b[1m\xff".to_vec(), vec![], b"b".to_vec()]));
        let mut out = String::new();
        let code = Pc::real().stream_bytes(&["no-such-program-here"], &mut |line| out += &String::from_utf8_lossy(line), &Stopper::default());
        assert_eq!((code, &out[..]), (MISSING, "no-such-program-here: No such file or directory"));
    }

    #[test]
    fn programs_get_a_terminal_but_no_input() {
        let (mut out, begun) = (Drawn::default(), Instant::now());
        let script = "[ -t 1 ] && echo terminal; read -r x; echo \"got:$x\"; read -r y </dev/tty; echo end; exit 3";
        assert_eq!(Pc::real().stream(&["bash", "-c", script], &mut out), 3);
        assert!(begun.elapsed().as_secs() < 5);
        let all: String = out.0.iter().map(|(_, t)| t.as_str()).collect();
        assert!(all.contains("terminal\r\n") && all.contains("got:\r\n") && all.contains("end\r\n"), "{all}");
    }

    /// A password goes in over a pipe, and the progress is drawn all the same.
    #[test]
    fn a_command_that_asks() {
        let script = "printf 'Your word: '; read -r a; printf '\\nDone 1%%\\rDone 2%%\\nlong: %s\\n' ${#a}; printf 'More? '; read -r b || exit 4";
        let mut ask = |_: &str, line: &str| match line {
            "Your word: " => Reply::Hidden(Secret::new("two words")),
            "More? " => Reply::Hang,
            _ => Reply::Wait,
        };
        let mut lines = vec![];
        let code = Pc::real().talk(&["sh", "-c", script], &mut Each(|line: &str| lines.push(line.to_string())), &mut ask, &Stopper::default());
        assert_eq!((code, lines.join("|").as_str()), (4, "Your word: |Done 2%|long: 9|More? "));
        // what a program leaves running doesn't hold it up
        let begun = Instant::now();
        let code = Pc::real().talk(&["sh", "-c", "sleep 9 & echo done"], &mut Silence, &mut ask, &Stopper::default());
        assert!(code == 0 && begun.elapsed() < Duration::from_secs(6));
        assert_eq!(Pc::real().talk(&["not-there-at-all"], &mut Silence, &mut ask, &Stopper::default()), MISSING);
    }

    #[test]
    fn a_program_that_is_told_a_password() {
        let script = "[ -t 1 ] && echo terminal; [ -t 0 ] || echo pipe; read -r x; echo \"got:$x\"; read -r y; echo \"then:$y\"; exit 3";
        let told = |emit: &mut dyn Emit| Pc::real().stream_told(&["bash", "-c", script], emit, &Secret::new("two words"), &Stopper::default());
        let (mut drawn, mut lines, mut heard) = (Drawn::default(), Vec::<String>::new(), vec![]);
        assert_eq!(told(&mut Along::new(&mut drawn, |line: &str| heard.push(line.trim().to_string()))), 3);
        let all: String = drawn.0.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(all, "terminal\r\npipe\r\ngot:two words\r\nthen:\r\n");
        heard.retain(|line| !line.is_empty());
        assert_eq!(heard, ["terminal", "pipe", "got:two words", "then:"]);
        assert_eq!((told(&mut lines), &lines[..]), (3, &["pipe", "got:two words", "then:"].map(String::from)[..]));
    }

    #[test]
    fn output_arrives_at_once() {
        let mut out = Drawn::default();
        Pc::real().stream(&["sh", "-c", "printf half; sleep 0.6; echo done"], &mut out);
        assert_eq!(out.0[0].1, "half");
        assert!((out.0.last().unwrap().0.unwrap() - out.0[0].0.unwrap()).as_secs_f64() > 0.4);
    }

    #[test]
    fn stopping_ends_what_it_started_as_well() {
        for draws in [false, true] {
            let stopper = Stopper::default();
            let other = stopper.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                other.stop();
            });
            let begun = Instant::now();
            let (mut lines, mut drawn): (Vec<String>, Drawn) = Default::default();
            let emit: &mut dyn Emit = if draws { &mut drawn } else { &mut lines };
            let code = Pc::real().stream_with(&["sh", "-c", "sleep 20 & sleep 20"], emit, None, &stopper);
            assert_eq!(code, -libc::SIGTERM);
            assert!(begun.elapsed().as_secs() < 5 && stopper.stopped());
        }
    }

    /// The app gives a command up, and tries another way. That isn't the user's Stop.
    #[test]
    fn a_command_that_the_app_gives_up() {
        struct Cut<'a>(&'a Stopper);
        impl Emit for Cut<'_> {
            fn line(&mut self, _: &str) {
                self.0.cut();
            }
        }
        let (stopper, begun) = (Stopper::default(), Instant::now());
        let run = |script: &str| Pc::real().stream_with(&["sh", "-c", script], &mut Cut(&stopper), Some(""), &stopper);
        assert_eq!((run("echo x; sleep 20"), stopper.stopped()), (-libc::SIGTERM, false));
        assert_eq!((run("true"), stopper.stopped()), (0, false));
        stopper.stop(); // between two of them
        assert_eq!((run("sleep 20"), stopper.stopped()), (-libc::SIGTERM, true));
        assert!(begun.elapsed().as_secs() < 5);
    }
}
