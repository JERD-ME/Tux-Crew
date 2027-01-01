// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Programs that work for a long time and can be stopped half way, such as a download, a disk check, a scan of the network or a copy of a failing drive.

use std::io::{BufRead, BufReader, Error, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crew_base::typed::Said;

use crate::helper::Helper;
use crate::input::Heard;
use crate::run::{NOT_THERE, code_of, start};

/// Why such a program should stop.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Why {
    /// The user said so.
    Cancelled,
    /// The app closed its end.
    Gone,
    /// The PC shuts down, or another window wants to begin.
    Ending,
}

impl Helper {
    /// Starts a program with a group of its own, so that what it starts itself stops with it. The app sees what it prints. None: it can't start, and
    /// the app was told why.
    pub fn begin(&self, cmd: &[&str]) -> Option<Child> {
        self.begin_into(cmd, self.out.stdio(), self.out.stdio())
    }

    fn begin_into(&self, cmd: &[&str], out: Stdio, errors: Stdio) -> Option<Child> {
        let started = match self.command(cmd) {
            Some(mut command) => {
                self.types_command(cmd);
                start(command.stdout(out).stderr(errors).process_group(0))
            }
            None => Err(Error::from_raw_os_error(libc::ENOENT)),
        };
        started.map_err(|e| self.say(format!("{}: {}", cmd[0], crew_base::text::reason(&e)))).ok()
    }

    /// The same for a program that only says in its output how it went. What comes back with it: were these words in it?
    pub fn begin_and_hear(&self, cmd: &[&str], words: &'static str) -> Option<(Child, JoinHandle<bool>)> {
        let (from, to) = std::io::pipe().ok()?;
        let child = self.begin_into(cmd, to.try_clone().ok()?.into(), to.into())?;
        let mut app = self.out.again();
        let hears = move || {
            let (mut heard, mut lines, mut line) = (false, BufReader::new(from), vec![]);
            while lines.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                heard |= String::from_utf8_lossy(&line).contains(words);
                let _ = app.as_mut().map(|app| app.write_all(&line)); // it goes on when the app is gone
                line.clear();
            }
            heard
        };
        Some((child, std::thread::spawn(hears)))
    }

    /// Waits for a program, and hears meanwhile whether it should stop. news: called every now and then. stop: does it, and says if it did. Gives
    /// back the exit code of the program, and whether it was stopped.
    pub fn watch(
        &mut self,
        child: &mut Child,
        every: Duration,
        news: &mut dyn FnMut(&Helper, &Child),
        stop: &mut dyn FnMut(&Helper, &Child, Why) -> bool,
    ) -> (i32, bool) {
        let ended = self.watch_it(child, every, news, stop);
        self.types(Said::Ended(None));
        ended
    }

    fn watch_it(
        &mut self,
        child: &mut Child,
        every: Duration,
        news: &mut dyn FnMut(&Helper, &Child),
        stop: &mut dyn FnMut(&Helper, &Child, Why) -> bool,
    ) -> (i32, bool) {
        const SHORT: Duration = Duration::from_millis(100);
        let (mut stopped, mut next, mut listens, mut ending) = (false, Instant::now(), true, false);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return (code_of(status), stopped),
                Err(_) => return (NOT_THERE, stopped),
                Ok(None) => {}
            }
            if Instant::now() >= next {
                news(self, child);
                next = Instant::now() + every;
            }
            let why = if self.ending() && !ending {
                ending = true;
                Some(Why::Ending)
            } else {
                match self.input.as_mut().filter(|_| listens).map(|input| input.hear(Some(SHORT))) {
                    Some(Heard::Line(line)) if line == "cancel" => Some(Why::Cancelled),
                    Some(Heard::Gone) => {
                        listens = false;
                        Some(Why::Gone)
                    }
                    Some(_) => None,
                    None => {
                        std::thread::sleep(SHORT);
                        None
                    }
                }
            };
            if let Some(why) = why.filter(|_| !stopped) {
                stopped = stop(self, child, why);
            }
        }
    }
}
