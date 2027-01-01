// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The way to the admin helper: one root process for each session of the app, so the password is asked for once.
//!
//! The helper is a small program inside this one. It goes in over a pipe, and root puts it into a folder of its own and starts it there. Another
//! program of the same user could change what waits in the pipe while the password window is open, so root compares it with a fingerprint first,
//! which nobody can change once the command has started.
//!
//! An action is one line. What it prints comes back as it is. In between, there are records: a mark, a word, a value and a line end. "END" ends
//! the action and says how. Which commands the helper types stands in the output itself, see `typed::Listener`.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

use sha2::{Digest, Sha256};

use crate::pc::{Emit, Pc, Silence};
use crate::step::ended;
use crate::text::{Decoder, clean_line};
use crate::typed::Listener;
use crate::{keep, names, tr};

pub const MARK: char = '\x1e';

/// Why an admin step can't run, in words for the user.
#[derive(Debug, Clone, PartialEq)]
pub enum Trouble {
    /// Nothing could show the password window. Right after signing in, the desktop may still be starting it.
    NoAgent(String),
    Other(String),
}
impl Trouble {
    pub fn words(&self) -> &str {
        match self {
            Trouble::NoAgent(text) | Trouble::Other(text) => text,
        }
    }
}
impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.words())
    }
}

/// Hears what isn't output, such as ("PHASE", "download") or ("GOT", bytes).
pub type News<'a> = &'a mut dyn FnMut(&str, &str);

pub trait Admin: Send + Sync {
    /// Asks for the password if that wasn't done yet.
    fn start(&self, pc: &Pc) -> Result<(), Trouble>;
    /// Runs one action and says how it ended, as in `step::ended`.
    fn act(&self, pc: &Pc, action: &str, emit: &mut dyn Emit, news: News) -> Result<i32, Trouble>;
    /// Asks the running action to stop. Those that can be stopped in the middle listen to this.
    fn cancel(&self);
    /// What the running action tries out can stay. Without this, it takes it back by itself.
    fn stay(&self) {}
    fn running(&self) -> bool;
    fn pid(&self) -> i32;
    /// Never waits.
    fn close(&self);
    /// Why root's own copy of the helper, for scheduled runs, is still the one of another version of the app. "": it isn't.
    fn old_copy(&self) -> String {
        String::new()
    }

    /// Starts the helper if needed, runs an action and gives back all it printed.
    fn ask(&self, pc: &Pc, action: &str) -> Result<(i32, Vec<String>), Trouble> {
        self.start(pc)?;
        let mut lines = Vec::new();
        let code = self.act(pc, action, &mut lines, &mut |_, _| {})?;
        Ok((code, lines))
    }
}

pub struct Helper {
    program: &'static [u8],
    /// What the helper prints. Whoever holds this has its attention.
    talk: Mutex<Option<Talk>>,
    /// What it reads. Apart, so that `cancel` reaches it during an action.
    door: Mutex<Option<ChildStdin>>,
    /// Its number, or 0.
    pid: AtomicI32,
    /// The command that shows the password window, while that is open.
    opening: AtomicI32,
    old_copy: Mutex<String>,
}

struct Talk {
    child: Child,
    output: BufReader<ChildStdout>,
    /// The never-touch list as this session knows it.
    told: Option<String>,
    /// The word in front of what it says about the commands that it types.
    token: String,
}

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(|e| e.into_inner())
}

/// What root runs: takes the program out of the pipe, checks it, and starts it from the first folder where that is allowed. The program
/// deletes its folder as soon as it runs.
fn loader(program: &[u8]) -> String {
    let sum: String = Sha256::digest(program).iter().map(|b| format!("{b:02x}")).collect();
    format!(
        r#"umask 077; f=; for p in /run /var/lib /var/tmp; do r=$(stat -f -c '%a*%S' "$p" 2>/dev/null) && [ $(($r)) -lt {need} ] && continue
d=$(mktemp -d "$p/tux-crew.XXXXXXXXXX") || continue
if [ "$f" ]; then cp "$f" "$d/helper" || {{ rm -r "$d"; continue; }}; rm -r "${{f%/*}}"
else head -c {size} >"$d/helper" || {{ rm -r "$d"; echo "There is no room in $p for the admin helper." >&2; exit 1; }}; fi
f="$d/helper"; chmod 700 "$f"
echo "{sum}  $f" | sha256sum -c >/dev/null 2>&1 || {{ rm -r "$d"; echo "The admin helper was changed on its way, so it was not started." >&2; exit 1; }}
"$f" --can-run 2>/dev/null && exec "$f" --session "$d"; done; [ "$f" ] && rm -r "${{f%/*}}"; echo "No folder to start the admin helper from." >&2; exit 1"#,
        size = program.len(),
        need = program.len() + 1_000_000
    )
}

/// The pipe to the admin helper belongs to this process. Other programs of the same user could open it through /proc and send actions of their
/// own once the password was entered. This shuts them out, and keeps debuggers out as well.
fn keep_to_ourselves() {
    // SAFETY: only sets a mark on this process
    unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) };
}

impl Helper {
    pub fn new(program: &'static [u8]) -> Helper {
        Helper {
            program,
            talk: Mutex::new(None),
            door: Mutex::new(None),
            pid: AtomicI32::new(0),
            opening: AtomicI32::new(0),
            old_copy: Mutex::default(),
        }
    }

    fn launch(&self, pc: &Pc) -> Result<Talk, Trouble> {
        let other = |text: String| Err(Trouble::Other(text));
        if !pc.have("pkexec") {
            return other(tr!(
                "The password pop-up isn't available: the program \"pkexec\" is missing. Install the package \"pkexec\" (Debian, Ubuntu) or \"polkit\" (other systems)."
            ));
        }
        keep_to_ourselves(); // here, because scheduled runs start it too, without a window
        let shell = if std::path::Path::new("/bin/sh").exists() { "/bin/sh" } else { "sh" };
        let Some(mut command) = pc.command(&["pkexec", shell, "-c", &loader(self.program), names::NAME]) else {
            return other(tr!("No admin rights, so nothing was changed."));
        };
        command.current_dir("/").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // SAFETY: setsid is allowed between fork and exec
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                Ok(())
            })
        };
        let mut child =
            command.spawn().map_err(|e| Trouble::Other(tr!("No admin rights, so nothing was changed.") + "\n" + &crate::text::reason(&e)))?;
        self.opening.store(child.id() as i32, Ordering::SeqCst);
        let (Some(mut input), Some(output), Some(mut errors)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
            return other(tr!("No admin rights, so nothing was changed."));
        };
        // all of what it says about problems is read, so it can never wait because nobody does. Only the start of it is kept
        let said = Arc::new(Mutex::new(Vec::new()));
        let hears = said.clone();
        let reader = std::thread::spawn(move || {
            let mut part = [0; 4096];
            while let Ok(n @ 1..) = errors.read(&mut part) {
                let mut said = lock(&hears);
                if said.len() < 20_000 {
                    said.extend_from_slice(&part[..n]);
                }
            }
        });
        let _ = input.write_all(self.program).and_then(|()| input.flush()); // it fails when there are no admin rights: handled below
        let mut output = BufReader::with_capacity(65536, output);
        let mut first = Vec::new();
        let _ = (&mut output).take(4000).read_until(b'\n', &mut first);
        self.opening.store(0, Ordering::SeqCst);
        let first = String::from_utf8_lossy(&first).into_owned();
        let words = first.strip_prefix(MARK).unwrap_or_default();
        if words.starts_with("READY") {
            *lock(&self.door) = Some(input);
            self.pid.store(child.id() as i32, Ordering::SeqCst);
            let token = words.split_whitespace().nth(2).unwrap_or_default().into();
            return Ok(Talk { child, output, told: None, token });
        }
        drop(input);
        let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(1);
        let _ = reader.join();
        let errors = String::from_utf8_lossy(&lock(&said)).trim().to_string();
        if let Some(missing) = words.strip_prefix("LACKS ") {
            let names = missing.split_whitespace().collect::<Vec<_>>().join(", ");
            return other(tr!(
                "Nothing was changed. The admin steps need programs that this system doesn't have, or only in a smaller version: {names}. Install them with your package manager.",
                names
            ));
        }
        if code == 126 {
            return other(tr!("You closed the password pop-up, so nothing was changed."));
        }
        if errors.contains("authentication agent") {
            return Err(Trouble::NoAgent(tr!(
                "The password pop-up couldn't open, so nothing was changed. No \"polkit agent\" is running: the program that asks for the password. KDE, GNOME and most desktops start one by themselves. On Sway, Hyprland, i3 and similar, install one and start it with your desktop, such as lxqt-policykit, mate-polkit or hyprpolkitagent."
            )));
        }
        if errors.contains("Not authorized") {
            return other(tr!("The password wasn't accepted, or your account may not do this, so nothing was changed."));
        }
        other(tr!("No admin rights, so nothing was changed.") + &if errors.is_empty() { String::new() } else { format!("\n{errors}") })
    }

    fn say(&self, line: &str) -> std::io::Result<()> {
        match lock(&self.door).as_mut() {
            Some(door) => door.write_all(format!("{line}\n").as_bytes()).and_then(|()| door.flush()),
            None => Err(std::io::ErrorKind::BrokenPipe.into()),
        }
    }

    /// One action. If emit can draw, it gets everything at once, else whole lines.
    fn one(&self, pc: &Pc, talk: &mut Talk, action: &str, emit: &mut dyn Emit, news: News) -> Result<i32, Trouble> {
        if self.say(&action.replace('\n', " ")).is_err() {
            return Err(Trouble::Other(tr!("The admin helper stopped.")));
        }
        let mut typed = Listener::new(pc.typist.as_deref(), &talk.token, emit.shown());
        let mut pass_on = PassOn { emit, decoder: Decoder::default(), half: Vec::new() };
        loop {
            let waiting = match talk.output.fill_buf() {
                Ok(part) if !part.is_empty() => part,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                _ => break,
            };
            let before = waiting.iter().position(|b| *b == MARK as u8).unwrap_or(waiting.len());
            if before > 0 {
                typed.feed(&waiting[..before], &mut |typed, part| pass_on.bytes(part, typed));
                talk.output.consume(before);
                continue;
            }
            let mut record = Vec::new();
            if (&mut talk.output).take(4000).read_until(b'\n', &mut record).is_err() || record.last() != Some(&b'\n') {
                break;
            }
            let record = String::from_utf8_lossy(&record[1..]).trim().to_string();
            let (what, value) = record.split_once(' ').unwrap_or((&record, ""));
            if what == "END" {
                pass_on.end();
                typed.end();
                return Ok(value.parse().unwrap_or(1));
            }
            news(what, value);
        }
        typed.end();
        Err(Trouble::Other(tr!("The admin helper stopped before the step finished.")))
    }

    fn gone(&self) {
        self.pid.store(0, Ordering::SeqCst);
        *lock(&self.door) = None;
    }
}

struct PassOn<'a> {
    emit: &'a mut dyn Emit,
    decoder: Decoder,
    half: Vec<u8>,
}
impl PassOn<'_> {
    /// part: empty when a command is over.
    fn bytes(&mut self, part: &[u8], typed: &mut Listener) {
        if part.is_empty() {
            if !self.emit.draws() && !self.half.is_empty() {
                self.bytes(b"\n", typed);
            }
            return;
        }
        if self.emit.draws() {
            let text = self.decoder.feed(part);
            self.emit.draw(&text);
            return;
        }
        self.half.extend_from_slice(part);
        while let Some(end) = self.half.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.half.drain(..=end).collect();
            let line = clean_line(&String::from_utf8_lossy(&line));
            typed.hear(&line);
            self.emit.line(&line);
        }
    }

    fn end(&mut self) {
        if !self.half.is_empty() {
            let line = std::mem::take(&mut self.half);
            self.emit.line(&clean_line(&String::from_utf8_lossy(&line)));
        }
    }
}

/// Nobody waits for a helper that is ending, but it must not stay behind as a dead process.
fn wait_in_background(talk: Option<Talk>) {
    if let Some(mut talk) = talk {
        std::thread::spawn(move || talk.child.wait());
    }
}

impl Admin for Helper {
    fn start(&self, pc: &Pc) -> Result<(), Trouble> {
        let mut talk = lock(&self.talk); // two pages asking at once must not show two password windows
        if let Some(t) = talk.as_mut() {
            // one that was told to close may still be on its way out
            if self.running() && t.child.try_wait().is_ok_and(|ended| ended.is_none()) {
                return Ok(());
            }
            self.gone();
            wait_in_background(talk.take());
        }
        *talk = Some(self.launch(pc)?);
        drop(talk);
        // Root's own copy of the helper, for scheduled runs, must not stay behind when the app is updated
        if std::fs::read(pc.path(format!("/var/lib/{}/{}/helper", names::ID, pc.uid))).is_ok_and(|copy| copy != self.program) {
            let mut said: Vec<String> = vec![];
            let code = self.act(pc, "schedule-refresh", &mut said, &mut |_, _| {})?;
            if code != ended::DONE {
                said.push(tr!("(code {code})", code));
                *lock(&self.old_copy) = said.join(" ");
            }
        }
        Ok(())
    }

    /// Before the action, the helper hears about the never-touch list if that is new. It deletes nothing without it.
    fn act(&self, pc: &Pc, action: &str, emit: &mut dyn Emit, news: News) -> Result<i32, Trouble> {
        let mut guard = match self.talk.try_lock() {
            Ok(free) => free,
            Err(TryLockError::Poisoned(broken)) => broken.into_inner(),
            Err(TryLockError::WouldBlock) => {
                if emit.shown() {
                    emit.line(&tr!("Waiting until the admin helper is done with what it was asked before…"));
                }
                lock(&self.talk)
            }
        };
        let Some(talk) = guard.as_mut() else { return Err(Trouble::Other(tr!("The admin helper stopped."))) };
        let result = (|| {
            let words = keep::for_admin(pc);
            if talk.told.as_ref() != Some(&words) {
                talk.told = None;
                if self.one(pc, talk, &format!("keep {words}"), &mut Silence, &mut |_, _| {})? == 0 {
                    talk.told = Some(words);
                }
            }
            self.one(pc, talk, action, emit, news)
        })();
        if matches!(result, Ok(ended::DONE | ended::PARTLY))
            && ["schedule-set", "schedule-remove", "schedule-refresh"].iter().any(|one| action.starts_with(one))
        {
            lock(&self.old_copy).clear();
        }
        if result.is_err() {
            self.gone();
            wait_in_background(guard.take());
        }
        result
    }

    fn cancel(&self) {
        let _ = self.say("cancel");
    }

    fn stay(&self) {
        let _ = self.say("stay");
    }

    fn running(&self) -> bool {
        self.pid() != 0
    }

    fn pid(&self) -> i32 {
        self.pid.load(Ordering::SeqCst)
    }

    fn close(&self) {
        let opening = self.opening.load(Ordering::SeqCst);
        if opening > 0 {
            // SAFETY: only sends a signal, to a child that nobody has waited for yet. It closes the password window. When the password was accepted
            // just now, this isn't allowed any more, and the helper ends together with this app
            unsafe { libc::kill(opening, libc::SIGTERM) };
        }
        self.gone();
    }

    fn old_copy(&self) -> String {
        lock(&self.old_copy).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    // A shell script in the place of the helper: the loader starts whatever it was given
    const SAMPLE: &[u8] = b"#!/bin/sh
[ \"$1\" = --can-run ] && exit 0
rm -r \"$2\"
printf '\\036READY dnf t0k\\n'
while read -r line; do
  case \"$line\" in
    keep*) echo \"$line\" >>\"$HOME/told\"; code=0 ;;
    count) printf 'one\\n\\036GOT 5\\ntw'; sleep 0.1; printf 'o\\nhalf'; code=5 ;;
    typed)
      printf '\\035t0k C$ sudo tool\\nout\\n\\035t0k Z\\nmine\\n\\035t0k Q$ sudo ask\\n\\035t0k Aone\\n\\035t0k M3\\n\\035t0k Z\\n\\035other C$ no\\n'; code=0 ;;
    letters) printf 'a\\303'; sleep 0.1; printf '\\251'; code=0 ;;
    die) exit 1 ;;
    schedule-refresh) echo 'No space left'; code=1 ;;
    schedule-set*) code=0 ;;
    wait) read -r line; echo \"$line\"; code=6 ;;
  esac
  printf '\\036END %s\\n' $code
done
";

    fn pc(pkexec: &str) -> (tempfile::TempDir, Pc) {
        let folder = tempfile::tempdir().unwrap();
        let bin = folder.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("pkexec"), format!("#!/bin/sh\n{pkexec}\n")).unwrap();
        std::fs::set_permissions(bin.join("pkexec"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let pc = Pc::pretend(folder.path()).with_env("PATH", format!("{}:/usr/bin:/bin", bin.display()));
        (folder, pc)
    }

    /// The loader makes its folders in places of the system, so the made-up pkexec gives it others.
    fn redirected() -> String {
        "loader=$(printf %s \"$3\" | sed \"s#/run /var/lib /var/tmp#$HOME/no $HOME#\"); exec \"$1\" -c \"$loader\" \"$4\"".into()
    }

    #[test]
    fn a_session() {
        let (_folder, pc) = pc(&redirected());
        let helper = Helper::new(SAMPLE);
        helper.start(&pc).unwrap();
        assert!(helper.running() && helper.pid() > 0);
        let (mut lines, mut news) = (Vec::new(), Vec::new());
        let code = helper.act(&pc, "count", &mut lines, &mut |a, b| news.push(format!("{a}={b}"))).unwrap();
        assert_eq!((code, lines, news), (5, vec!["one".to_string(), "two".into(), "half".into()], vec!["GOT=5".to_string()]));
        assert_eq!(helper.ask(&pc, "letters").unwrap(), (0, vec!["aé".to_string()]));
        assert_eq!(std::fs::read_to_string(pc.home.join("told")).unwrap(), "keep -\n"); // once is enough
        assert!(!std::fs::read_dir(&pc.home).unwrap().flatten().any(|f| f.file_name().to_string_lossy().starts_with("tux-crew")));
        assert_eq!(helper.ask(&pc, "die").unwrap_err().words(), "The admin helper stopped before the step finished.");
        assert!(!helper.running());
        assert_eq!(helper.act(&pc, "count", &mut Silence, &mut |_, _| {}).unwrap_err().words(), "The admin helper stopped.");
        assert_eq!(helper.ask(&pc, "letters").unwrap().0, 0); // and starts again
        for _ in 0..5 {
            helper.close();
            assert_eq!(helper.ask(&pc, "letters").unwrap().0, 0); // also while the last one is still ending
        }
    }

    /// Somebody sees these lines.
    #[derive(Default)]
    struct Seen(Vec<String>);
    impl Emit for Seen {
        fn line(&mut self, text: &str) {
            self.0.push(text.into());
        }
    }

    #[test]
    fn a_step_says_that_it_has_to_wait() {
        let (_folder, pc) = pc(&redirected());
        let helper = Helper::new(SAMPLE);
        helper.start(&pc).unwrap();
        std::thread::scope(|scope| {
            let first = lock(&helper.talk);
            let step = scope.spawn(|| {
                let mut seen = Seen::default();
                (helper.act(&pc, "count", &mut seen, &mut |_, _| {}).unwrap(), seen.0)
            });
            let quiet = scope.spawn(|| helper.ask(&pc, "letters").unwrap().1);
            std::thread::sleep(std::time::Duration::from_millis(200));
            drop(first);
            let (code, seen) = step.join().unwrap();
            assert_eq!((code, seen.len()), (5, 4), "{seen:?}");
            assert!(seen[0].starts_with("Waiting until the admin helper"));
            assert_eq!(quiet.join().unwrap(), ["aé"]);
        });
        let mut seen = Seen::default();
        helper.act(&pc, "count", &mut seen, &mut |_, _| {}).unwrap();
        assert_eq!(seen.0.len(), 3);
    }

    #[test]
    fn what_the_helper_types() {
        #[derive(Default)]
        struct Notes(Mutex<Vec<String>>);
        impl crate::typed::Typist for Notes {
            fn begin(&self, command: &str, asks: bool) -> u64 {
                lock(&self.0).push(format!("{command} {asks}"));
                7
            }
            fn end(&self, number: u64, answer: Option<crate::typed::Answer>) {
                lock(&self.0).push(format!("{number} {:?}", answer.map(|a| (a.lines, a.left))));
            }
        }
        let (_folder, pc) = pc(&redirected());
        let helper = Helper::new(SAMPLE);
        let output = ["out", "mine", "\u{1d}other C$ no"];
        let notes = Arc::new(Notes::default());
        let typing = pc.clone().typing(Some(notes.clone()));
        assert_eq!(helper.ask(&typing, "typed").unwrap().1, output); // a list stays as it is
        let asked = "7 Some(([\"one\"], 3))";
        assert_eq!(*lock(&notes.0), ["$ sudo tool false", "7 Some(([\"out\"], 0))", "$ sudo ask true", asked]);
        lock(&notes.0).clear();
        let mut seen = Seen::default();
        helper.act(&typing, "typed", &mut seen, &mut |_, _| {}).unwrap();
        assert_eq!(seen.0, output);
        assert_eq!(*lock(&notes.0), ["$ sudo tool false", "7 None", "$ sudo ask true", asked]);
        assert_eq!(helper.ask(&pc, "typed").unwrap().1, output); // also when nobody wants to know
    }

    #[test]
    fn a_copy_of_root_that_stays_old_is_no_secret() {
        let (_folder, pc) = pc(&redirected());
        let helper = Helper::new(SAMPLE);
        helper.start(&pc).unwrap();
        assert_eq!(helper.old_copy(), "");
        // after an update of the app
        pc.put(&format!("/var/lib/{}/{}/helper", names::ID, pc.uid), "of another version");
        let helper = Helper::new(SAMPLE);
        helper.start(&pc).unwrap();
        assert_eq!(helper.old_copy(), "No space left (code 1)");
        assert_eq!(helper.ask(&pc, "schedule-set x").unwrap().0, 0);
        assert_eq!(helper.old_copy(), "");
    }

    #[test]
    fn stopping_an_action_from_another_thread() {
        let (_folder, pc) = pc(&redirected());
        let helper = Arc::new(Helper::new(SAMPLE));
        helper.start(&pc).unwrap();
        let other = helper.clone();
        let stop = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            other.cancel();
        });
        assert_eq!(helper.ask(&pc, "wait").unwrap(), (6, vec!["cancel".to_string()]));
        stop.join().unwrap();
    }

    #[test]
    fn a_changed_helper_is_not_started() {
        let (_folder, pc) = pc(&(format!("head -c {} | tr o 0 >\"$HOME/x\"; exec <\"$HOME/x\"; ", SAMPLE.len()) + &redirected()));
        let said = Helper::new(SAMPLE).start(&pc).unwrap_err();
        assert!(said.words().contains("was changed on its way"), "{said}");
        assert!(!pc.home.join("told").exists());
    }

    #[test]
    fn why_there_are_no_admin_rights() {
        let said = |script: &str| Helper::new(SAMPLE).start(&pc(script).1).unwrap_err();
        assert!(said("exit 126").words().starts_with("You closed the password pop-up"));
        assert!(
            said("echo 'Error executing command as another user: Not authorized' >&2; exit 127").words().starts_with("The password wasn't accepted")
        );
        assert!(matches!(said("echo 'Error executing command as another user: No authentication agent found.' >&2; exit 127"), Trouble::NoAgent(_)));
        assert_eq!(said("echo odd >&2; exit 3").words(), "No admin rights, so nothing was changed.\nodd");
        assert!(said("printf '\\036LACKS setpriv xargs\\n'; exit 1").words().contains("setpriv, xargs. Install"));
        let folder = tempfile::tempdir().unwrap();
        assert!(Helper::new(SAMPLE).start(&Pc::pretend(folder.path())).unwrap_err().words().contains("\"pkexec\" is missing"));
    }

    #[test]
    fn closing_never_waits_for_the_password() {
        let (_folder, pc) = pc("exec sleep 20");
        let helper = Arc::new(Helper::new(SAMPLE));
        let other = helper.clone();
        let begun = std::time::Instant::now();
        let waiting = std::thread::spawn(move || other.start(&pc));
        std::thread::sleep(std::time::Duration::from_millis(300));
        helper.close();
        assert!(waiting.join().unwrap().is_err());
        assert!(begun.elapsed().as_secs() < 5);
    }
}
