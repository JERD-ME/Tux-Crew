// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the app says: one action on each line, and while a step is at work "cancel", or "stay" for what it tries out.

use std::os::fd::{AsFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};

/// The longest line. The never-touch list is one of them, and nobody has this many folders on it.
const LONGEST: usize = 4 << 20;

#[derive(Debug, PartialEq)]
pub enum Heard {
    Line(String),
    Nothing,
    /// The app closed its end.
    Gone,
}

pub struct Input {
    from: OwnedFd,
    waiting: Vec<u8>,
    gone: bool,
}

impl Input {
    pub fn new(from: OwnedFd) -> Input {
        Input { from, waiting: Vec::new(), gone: false }
    }

    fn line(&mut self) -> Option<String> {
        let end = self.waiting.iter().position(|b| *b == b'\n')?;
        let line: Vec<u8> = self.waiting.drain(..=end).collect();
        Some(String::from_utf8_lossy(&line[..end]).into_owned())
    }

    /// Waits this long for a line, or for ever. A signal ends the waiting early.
    pub fn hear(&mut self, limit: Option<Duration>) -> Heard {
        let end = limit.map(|l| Instant::now() + l);
        loop {
            if let Some(line) = self.line() {
                return Heard::Line(line);
            }
            if self.gone {
                return Heard::Gone;
            }
            let left = end.map(|e| e.saturating_duration_since(Instant::now()));
            let wait = left.map_or(PollTimeout::NONE, |l| PollTimeout::try_from(l.as_millis().min(60_000) + 1).unwrap_or(PollTimeout::MAX));
            match poll(&mut [PollFd::new(self.from.as_fd(), PollFlags::POLLIN)], wait) {
                Ok(0) if left.is_none_or(|l| !l.is_zero()) => continue,
                Ok(0) | Err(Errno::EINTR) => return Heard::Nothing,
                Ok(_) => {}
                Err(_) => {
                    self.gone = true;
                    continue;
                }
            }
            let mut part = [0; 65536];
            match nix::unistd::read(&self.from, &mut part) {
                Ok(n @ 1..) if self.waiting.len() < LONGEST => self.waiting.extend_from_slice(&part[..n]),
                Err(Errno::EINTR) => return Heard::Nothing,
                _ => self.gone = true,
            }
        }
    }
}

static ENDING: AtomicBool = AtomicBool::new(false);

extern "C" fn told_to_end(_signal: libc::c_int) {
    ENDING.store(true, Ordering::SeqCst);
}

/// Asked to end from outside: by another window, or because the PC shuts down. A download ends then, anything else first finishes. The end of a
/// scheduled run comes as TERM. CONT is how the end of the PC reaches the window's own unit, because it does nothing to the programs in there.
pub fn listen_to_signals() -> &'static AtomicBool {
    use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, sigaction};
    let action = SigAction::new(SigHandler::Handler(told_to_end), SaFlags::empty(), SigSet::empty());
    for signal in [Signal::SIGTERM, Signal::SIGCONT] {
        // SAFETY: the handler only sets a flag
        let _ = unsafe { sigaction(signal, &action) };
    }
    &ENDING
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn lines_come_one_by_one() {
        let (from, mut into) = std::io::pipe().unwrap();
        let mut input = Input::new(from.into());
        let short = Some(Duration::from_millis(30));
        assert_eq!(input.hear(short), Heard::Nothing);
        into.write_all(b"one\ntwo\nhal").unwrap();
        assert_eq!([input.hear(None), input.hear(short), input.hear(short)], [Heard::Line("one".into()), Heard::Line("two".into()), Heard::Nothing]);
        into.write_all(b"f\nthe rest is no line").unwrap();
        drop(into);
        assert_eq!([input.hear(None), input.hear(None), input.hear(short)], [Heard::Line("half".into()), Heard::Gone, Heard::Gone]);
    }

    #[test]
    fn both_signals_are_heard() {
        let ending = listen_to_signals();
        for signal in [libc::SIGTERM, libc::SIGCONT] {
            ending.store(false, Ordering::SeqCst);
            // SAFETY: sends a signal to this very thread, which has a handler for it now
            unsafe { libc::raise(signal) };
            assert!(ending.load(Ordering::SeqCst), "{signal}");
        }
    }
}
