// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Starting programs. Always a list of words and never a shell, with a fixed PATH and environment, and with nothing to read: so a hidden question can
//! never make a program wait.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crew_base::typed::{self, Answer, NoAnswer, Said as Typed, Typist};
use crew_base::{ended, veracrypt};
use nix::errno::Errno;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;

use crate::helper::{Helper, Step};
use crate::out::Out;

pub const NOT_THERE: i32 = 127;
pub const TOO_SLOW: i32 = 124;

/// What a program said to a question.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Said {
    pub code: i32,
    pub out: Vec<u8>,
    pub errors: Vec<u8>,
}

struct Speaker {
    token: String,
    out: Out,
}
impl Typist for Speaker {
    fn begin(&self, command: &str, asks: bool) -> u64 {
        let command = command.replacen("$ ", "$ sudo ", 1);
        let said = if asks { Typed::Question(&command) } else { Typed::Command(&command) };
        said.lines(&self.token).iter().for_each(|line| self.out.bytes(line));
        0
    }
    fn end(&self, _: u64, answer: Option<Answer>) {
        Typed::Ended(answer.as_ref()).lines(&self.token).iter().for_each(|line| self.out.bytes(line));
    }
}

impl Said {
    pub fn worked(&self) -> bool {
        self.code == 0
    }
    /// It gave no answer at all, so nothing can be concluded from what is missing in it.
    pub fn silent(&self) -> bool {
        self.code == NOT_THERE || self.code == TOO_SLOW || self.code < 0
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.out).into_owned()
    }
    pub fn lines(&self) -> Vec<String> {
        self.text().lines().filter(|l| !l.trim().is_empty()).map(str::to_string).collect()
    }
    /// The first line, without the spaces around it.
    pub fn word(&self) -> String {
        self.text().trim().lines().next().unwrap_or_default().trim().to_string()
    }
}

/// How to ask.
#[derive(Clone, Copy, Default)]
pub struct How<'a> {
    /// What it says about problems belongs to the answer.
    pub join: bool,
    pub input: &'a [u8],
    /// That input is shown, too, as if somebody typed it. Never for one with a secret in it.
    pub tells_input: bool,
    /// Seconds. 0: the usual limit for a list.
    pub limit: f64,
    /// Not the usual width for what draws tables.
    pub wide: bool,
    /// It is ended when the PC shuts down. Only for what doesn't change anything.
    pub ends_with_pc: bool,
}

pub fn code_of(status: std::process::ExitStatus) -> i32 {
    status.code().unwrap_or_else(|| -status.signal().unwrap_or(1))
}

/// Ends a program and what it has started. Only for one with a group of its own that nobody has waited for yet.
pub fn end_group(child: &Child, signal: Signal) {
    let _ = killpg(Pid::from_raw(child.id() as i32), signal);
}

/// A program that was written a moment ago can still be open for writing in a process that is just being started.
pub fn start(command: &mut Command) -> std::io::Result<Child> {
    let mut tries = 0;
    loop {
        match command.spawn() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && tries < 50 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            other => return other,
        }
    }
}

impl Helper {
    pub fn have(&self, name: &str) -> bool {
        self.pc.have(name)
    }

    /// None: there is no such program.
    pub fn command(&self, cmd: &[&str]) -> Option<Command> {
        let mut command = self.pc.command(cmd)?;
        command.stdin(Stdio::null()).current_dir("/");
        // dnf 5 only says what it is doing right now when it thinks a person is watching. The app draws this like a terminal
        command.env("DNF5_FORCE_INTERACTIVE", if self.unwatched { "0" } else { "1" });
        if cmd.first() == Some(&veracrypt::PROGRAM) {
            command.env("XDG_CONFIG_HOME", veracrypt::NO_SETTINGS);
        }
        Some(command)
    }

    /// What reads something for this helper with `Pc` shows its commands, too.
    pub fn tell_what_is_read(&mut self) {
        let speaker = self.token.clone().map(|token| Arc::new(Speaker { token, out: self.out.clone() }) as Arc<dyn Typist>);
        self.pc = self.pc.clone().typing(speaker);
    }

    /// Shows what a program said, for whoever hasn't seen it yet: the app has.
    pub fn shown(&self, said: &Said) {
        if self.token.is_none() {
            self.out.lines(said.lines());
        }
    }

    /// Tells the app what is typed, if it wants to know that.
    pub fn types(&self, said: Typed) {
        if let Some(token) = &self.token {
            said.lines(token).iter().for_each(|line| self.out.bytes(line));
        }
    }

    pub fn types_command(&self, cmd: &[&str]) {
        self.types(Typed::Command(&typed::line(cmd, true)));
    }

    fn not_there(&self, name: &str) -> String {
        format!("{name}: No such file or directory")
    }

    /// Runs a program for as long as it takes. The app sees what it prints.
    pub fn run(&self, cmd: &[&str]) -> bool {
        self.run_code(cmd) == 0
    }

    pub fn run_code(&self, cmd: &[&str]) -> i32 {
        let Some(mut command) = self.command(cmd) else {
            self.out.line(self.not_there(cmd[0]));
            return NOT_THERE;
        };
        self.types_command(cmd);
        let ended = start(command.stdout(self.out.stdio()).stderr(self.out.stdio())).and_then(|mut child| child.wait());
        self.types(Typed::Ended(None));
        match ended {
            Ok(status) => code_of(status),
            Err(e) => {
                self.out.line(format!("{}: {}", cmd[0], crew_base::text::reason(&e)));
                NOT_THERE
            }
        }
    }

    /// The same as the end of a step. The own exit code of a program only says whether it worked: 3 is an unknown error of dnf 4, and damaged data
    /// for btrfs.
    pub fn step(&self, cmd: &[&str]) -> Step {
        if self.run(cmd) { Ok(()) } else { Err(ended::FAILED) }
    }

    /// Runs a program that lists something right into the output. It must never wait for ever, and nobody would see it wait.
    pub fn show(&self, cmd: &[&str]) -> bool {
        self.show_code(cmd) == 0
    }

    pub fn show_code(&self, cmd: &[&str]) -> i32 {
        let Some(mut command) = self.command(cmd) else {
            self.out.line(self.not_there(cmd[0]));
            return NOT_THERE;
        };
        command.env("DNF5_FORCE_INTERACTIVE", "0").process_group(0);
        self.types_command(cmd);
        let mut child = match start(command.stdout(self.out.stdio()).stderr(self.out.stdio())) {
            Ok(child) => child,
            Err(e) => {
                self.types(Typed::Ended(None));
                self.out.line(format!("{}: {}", cmd[0], crew_base::text::reason(&e)));
                return NOT_THERE;
            }
        };
        let end = Instant::now() + Duration::from_secs_f64(self.limit);
        let code = self.wait_until(&mut child, &|| Instant::now() >= end);
        self.types(Typed::Ended(None));
        if code == TOO_SLOW {
            self.out.line(self.gave_no_answer(cmd[0], self.limit));
        }
        code
    }

    fn gave_no_answer(&self, name: &str, limit: f64) -> String {
        format!("Stopped: \"{name}\" gave no answer within {limit:.0} seconds.")
    }

    /// Asks a program something, and gives back what it says. It has the usual limit.
    pub fn ask(&self, cmd: &[&str]) -> Said {
        self.ask_how(cmd, How::default())
    }

    pub fn ask_how(&self, cmd: &[&str], how: How) -> Said {
        let nothing = Said { code: NOT_THERE, errors: self.not_there(cmd[0]).into_bytes(), ..Said::default() };
        let Some(command) = self.command(cmd) else { return nothing };
        self.types(Typed::Question(&typed::line(cmd, true)));
        let typed = if how.tells_input { how.input } else { &[] };
        let said = self.answer_of(cmd[0], command, how).unwrap_or(nothing);
        let none = match said.code {
            TOO_SLOW => Some(NoAnswer::TooSlow(if how.limit > 0.0 { how.limit } else { self.limit } as u64)),
            NOT_THERE => Some(NoAnswer::NotStarted),
            _ => None,
        };
        self.types(Typed::Ended(Some(&Answer { none, ..Answer::of(cmd, &[typed, &said.out, &said.errors]) })));
        said
    }

    /// None: it couldn't be started.
    fn answer_of(&self, name: &str, mut command: Command, how: How) -> Option<Said> {
        command.env("DNF5_FORCE_INTERACTIVE", "0").process_group(0);
        if how.wide {
            command.env("DNF5_FORCE_COLUMNS", "500"); // in a narrow table, dnf 5 cuts long versions off
        }
        let (Ok((out, out_end)), Ok((errors, errors_end))) = (std::io::pipe(), std::io::pipe()) else { return None };
        let joined = if how.join {
            drop(errors_end); // or this pipe would never end
            out_end.try_clone()
        } else {
            Ok(errors_end)
        };
        let errors_end = joined.ok()?;
        command.stdout(out_end).stderr(errors_end);
        if !how.input.is_empty() {
            command.stdin(Stdio::piped());
        }
        let started = start(&mut command);
        drop(command); // closes our own ends, or the pipes would never end
        let mut child = started.ok()?;
        if let Some(mut pipe) = child.stdin.take() {
            let _ = pipe.write_all(how.input); // always short, so it fits into the pipe
        }
        let limit = if how.limit > 0.0 { how.limit } else { self.limit };
        let end = Instant::now() + Duration::from_secs_f64(limit);
        let mut pipes = [(File::from(OwnedFd::from(out)), Vec::new(), true), (File::from(OwnedFd::from(errors)), Vec::new(), true)];
        let over = || Instant::now() >= end || (how.ends_with_pc && self.ending());
        self.collect(&mut child, &mut pipes, end, &over);
        let code = self.wait_until(&mut child, &over);
        let [(_, out, _), (_, mut errors, _)] = pipes;
        if code == TOO_SLOW {
            errors.extend(format!("{}\n", self.gave_no_answer(name, limit)).bytes());
        }
        Some(Said { code, out, errors })
    }

    /// Reads until everybody has closed the pipes, or the time is over. A service that was started in the background can keep them open: what the
    /// program itself had to say is there soon after its end.
    fn collect(&self, child: &mut Child, pipes: &mut [(File, Vec<u8>, bool); 2], end: Instant, over: &dyn Fn() -> bool) {
        let mut gone: Option<Instant> = None;
        let mut buffer = vec![0; 65536];
        while pipes.iter().any(|(_, _, open)| *open) && !over() && gone.is_none_or(|at| at.elapsed().as_secs_f64() < 1.0) {
            if gone.is_none() && matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
                gone = Some(Instant::now());
            }
            let left = end.saturating_duration_since(Instant::now()).as_millis().clamp(1, 200) as u16;
            let ready: Vec<bool> = {
                let mut wait: Vec<PollFd> = pipes.iter().filter(|p| p.2).map(|p| PollFd::new(p.0.as_fd(), PollFlags::POLLIN)).collect();
                match poll(&mut wait, PollTimeout::from(left)) {
                    Ok(_) | Err(Errno::EINTR) => {}
                    Err(_) => return,
                }
                wait.iter().map(|p| p.revents().is_some_and(|r| !r.is_empty())).collect()
            };
            for (pipe, _) in pipes.iter_mut().filter(|p| p.2).zip(ready).filter(|(_, ready)| *ready) {
                match pipe.0.read(&mut buffer) {
                    Ok(n @ 1..) => pipe.1.extend_from_slice(&buffer[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    _ => pipe.2 = false,
                }
            }
        }
    }

    /// Waits for a program with a group of its own, and ends it when the time is over.
    fn wait_until(&self, child: &mut Child, over: &dyn Fn() -> bool) -> i32 {
        let mut nap = Duration::from_micros(200);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return code_of(status),
                Err(_) => return NOT_THERE,
                Ok(None) if !over() => {
                    std::thread::sleep(nap);
                    nap = (nap * 2).min(Duration::from_millis(50));
                }
                Ok(None) => break,
            }
        }
        end_group(child, Signal::SIGTERM);
        let last = Instant::now() + Duration::from_secs(5);
        while Instant::now() < last {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return TOO_SLOW;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        end_group(child, Signal::SIGKILL);
        let _ = child.wait();
        TOO_SLOW
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    #[test]
    fn a_program_gets_a_clean_environment_and_nothing_to_read() {
        let b = Bench::new();
        b.program(
            "tool",
            "read -r x; echo \"$? $LC_ALL $DEBIAN_FRONTEND $NEEDRESTART_MODE $DNF5_FORCE_INTERACTIVE $DNF5_FORCE_COLUMNS $TMPDIR|$SECRET\"; exit 3",
        );
        // SAFETY: the tests don't read this variable anywhere else
        unsafe { std::env::set_var("SECRET", "x") };
        let mut h = b.helper();
        assert_eq!(h.run_code(&["tool"]), 3);
        assert_eq!(b.said(), "1 C.UTF-8 noninteractive l 1 100 |\n");
        h.unwatched = true;
        h.run(&["tool"]);
        assert_eq!(b.said(), "1 C.UTF-8 noninteractive l 0 100 |\n");
    }

    #[test]
    fn answers() {
        let b = Bench::new();
        b.program("tool", "echo \"$1\"; echo problem >&2; [ \"$1\" != in ] || while read -r line; do echo \"got $line\"; done; exit 2");
        let h = b.helper();
        assert_eq!(h.ask(&["tool", "a b;$(id)"]), Said { code: 2, out: b"a b;$(id)\n".to_vec(), errors: b"problem\n".to_vec() });
        let begun = Instant::now();
        assert_eq!(h.ask_how(&["tool", "x"], How { join: true, ..How::default() }).text(), "x\nproblem\n");
        assert!(begun.elapsed().as_secs_f64() < 0.9); // it doesn't wait for a pipe that only this process still has open
        assert_eq!(h.ask_how(&["tool", "in"], How { input: b"me:hash\n", ..How::default() }).text(), "in\ngot me:hash\n");
        assert!(h.ask(&["no-such-tool"]).silent());
        assert!(!h.run(&["no-such-tool"]));
        assert_eq!(b.said(), "no-such-tool: No such file or directory\n");
    }

    #[test]
    fn the_app_gets_to_know_what_is_typed() {
        let b = Bench::new();
        b.program("tool", "echo \"$1\"; echo problem >&2");
        b.program("crontab", "echo secret");
        let mut h = b.helper();
        h.token = Some("t0k".into());
        h.tell_what_is_read();
        h.run(&["tool", "a b"]);
        h.ask(&["tool", "x"]);
        h.show(&["tool", "y"]);
        h.ask(&["crontab", "-l"]);
        h.ask(&["no-such-tool"]);
        assert_eq!(
            b.said().replace("\x1dt0k ", "@"),
            "@C$ sudo tool 'a b'\na b\nproblem\n@Z\n@Q$ sudo tool x\n@Ax\n@Aproblem\n@Z\n@C$ sudo tool y\ny\nproblem\n@Z\n@Q$ sudo crontab -l\n@P\n@Z\n"
        );
    }

    #[test]
    fn a_list_that_never_comes_is_ended() {
        let b = Bench::new();
        b.program("tool", "echo begun; /bin/sleep 30 & wait");
        let mut h = b.helper();
        h.limit = 0.3;
        let begun = Instant::now();
        let said = h.ask(&["tool"]);
        assert_eq!((said.code, said.out), (TOO_SLOW, b"begun\n".to_vec()));
        assert!(String::from_utf8_lossy(&said.errors).contains("Stopped: \"tool\" gave no answer within"));
        assert!(!h.show(&["tool"]));
        assert!(b.said().contains("gave no answer"));
        assert!(begun.elapsed().as_secs() < 5);
    }

    #[test]
    fn a_service_in_the_background_does_not_hold_up_an_answer() {
        let b = Bench::new();
        b.program("tool", "/bin/sleep 20 & echo done");
        let begun = Instant::now();
        assert_eq!(b.helper().ask(&["tool"]).text(), "done\n");
        assert!(begun.elapsed().as_secs() < 5);
    }
}
