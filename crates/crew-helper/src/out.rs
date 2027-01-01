// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the app gets to see: the output of a step, and the records in between.
//!
//! A record is a mark, a word, a value and a line end. Everything else is the output of a step, as the programs print it. It goes through a relay:
//! if the app is gone, the relay goes on reading. Otherwise the broken pipe would end a package installation half way.

use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const MARK: u8 = 0x1e;

/// Every user can choose file names, in /tmp for one. Control characters in them could look like a line of ours to the app.
pub fn plain(text: &[u8]) -> Vec<u8> {
    text.iter().map(|b| if matches!(b, 1..=8 | 11..=31 | 127) { b'?' } else { *b }).collect()
}

/// A name in a sentence: on one line, without anything that can't be seen.
pub fn name_of(path: &std::path::Path) -> String {
    path.to_string_lossy().chars().map(|c| if c.is_control() { '?' } else { c }).collect()
}

/// Where the output of a step goes: to the app, or into the result of a scheduled run.
#[derive(Clone)]
pub struct Out(Arc<File>);

impl Out {
    pub fn to(file: impl Into<File>) -> Out {
        Out(Arc::new(file.into()))
    }

    pub fn line(&self, text: impl AsRef<[u8]>) {
        let mut line = plain(text.as_ref());
        line.push(b'\n');
        self.bytes(&line);
    }

    pub fn lines<T: AsRef<[u8]>>(&self, lines: impl IntoIterator<Item = T>) {
        lines.into_iter().for_each(|line| self.line(line));
    }

    /// As it is. An error is no news: when the app is gone, the work goes on.
    pub fn bytes(&self, bytes: &[u8]) {
        let _ = (&*self.0).write_all(bytes);
    }

    /// The last words of a step.
    pub fn end<T>(&self, code: i32, text: impl AsRef<[u8]>) -> Result<T, i32> {
        self.line(text);
        Err(code)
    }

    /// For a thread that passes something on.
    pub fn again(&self) -> Option<File> {
        self.0.try_clone().ok()
    }

    /// For a program that prints right into it.
    pub fn stdio(&self) -> Stdio {
        self.0.try_clone().map_or_else(|_| Stdio::null(), Stdio::from)
    }
}

/// One record. False: nobody listens any more.
pub fn record(to: &File, word: &str, value: &str) -> bool {
    let mut line = vec![MARK];
    line.extend(plain(word.as_bytes()));
    if !value.is_empty() {
        line.push(b' ');
        line.extend(plain(value.as_bytes()));
    }
    line.push(b'\n');
    let mut to = to;
    to.write_all(&line).is_ok()
}

/// A process of its own that passes on what arrives, the moment it arrives, also half a line. It outlives this program if it has to: an update can
/// start a service in the background that keeps the pipe open.
pub struct Relay(libc::pid_t);

impl Relay {
    pub fn start(to: &File) -> io::Result<(Out, Relay)> {
        let (from, into) = io::pipe()?;
        let (from, into) = (OwnedFd::from(from), OwnedFd::from(into));
        let (source, target) = (from.as_raw_fd(), to.as_raw_fd());
        // SAFETY: the new process only calls functions of the kernel, which is allowed also when other threads were at work, and never comes back
        match unsafe { libc::fork() } {
            -1 => Err(io::Error::last_os_error()),
            // SAFETY: both numbers are open files in the new process, and nothing else runs in it
            0 => unsafe { pass_on(source, target) },
            pid => Ok((Out::to(File::from(into)), Relay(pid))),
        }
    }

    /// Gives the last lines time to arrive, but doesn't wait for ever.
    pub fn finish(self) {
        let end = Instant::now() + Duration::from_secs(2);
        let mut nap = Duration::from_micros(200);
        // SAFETY: only asks about a child of this process that nobody else waits for
        while unsafe { libc::waitpid(self.0, std::ptr::null_mut(), libc::WNOHANG) } == 0 && Instant::now() < end {
            std::thread::sleep(nap);
            nap = (nap * 2).min(Duration::from_millis(30));
        }
    }
}

/// The work of the relay. A mark in the output of a program can't be a record: only this helper writes those, and not through here.
///
/// # Safety
/// Only for a process that was just made for it: it closes every other file and never returns.
unsafe fn pass_on(source: RawFd, target: RawFd) -> ! {
    // SAFETY: nothing but calls of the kernel, with a buffer of this function
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        libc::signal(libc::SIGTERM, libc::SIG_IGN);
        libc::signal(libc::SIGCONT, libc::SIG_DFL);
        for fd in 0..1024 {
            if fd != source && fd != target {
                libc::close(fd);
            }
        }
        let mut buffer = [0u8; 16384];
        let mut listens = true;
        loop {
            let n = libc::read(source, buffer.as_mut_ptr().cast(), buffer.len());
            if n < 0 && *libc::__errno_location() == libc::EINTR {
                continue;
            }
            if n <= 0 {
                libc::_exit(0);
            }
            let part = &mut buffer[..n as usize];
            part.iter_mut().filter(|b| **b == MARK).for_each(|b| *b = b'?');
            let mut done = 0;
            while listens && done < part.len() {
                let n = libc::write(target, part.as_ptr().add(done).cast(), part.len() - done);
                if n >= 0 {
                    done += n as usize;
                } else if *libc::__errno_location() != libc::EINTR {
                    listens = false; // the app is gone: go on reading
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn names_cant_look_like_a_record() {
        assert_eq!(plain(b"/tmp/a\x1eEND 0\tb\x7f\xc3\xa9\n"), b"/tmp/a?END 0\tb?\xc3\xa9\n");
        assert_eq!(name_of(std::path::Path::new("/tmp/a\n\x1eb")), "/tmp/a??b");
    }

    #[test]
    fn the_relay_passes_on_everything_but_marks() {
        let (mut from, into) = io::pipe().unwrap();
        let into = File::from(OwnedFd::from(into));
        let (out, relay) = Relay::start(&into).unwrap();
        out.line("one");
        out.bytes(b"\x1eEND 0\nhalf");
        drop(out);
        relay.finish();
        assert!(record(&into, "END", "0"));
        drop(into);
        let mut all = Vec::new();
        from.read_to_end(&mut all).unwrap();
        assert_eq!(all, b"one\n?END 0\nhalf\x1eEND 0\n");
    }

    #[test]
    fn the_work_goes_on_when_the_app_is_gone() {
        let (from, into) = io::pipe().unwrap();
        let into = File::from(OwnedFd::from(into));
        let (out, relay) = Relay::start(&into).unwrap();
        drop(from);
        let done = std::process::Command::new("/bin/sh")
            .args(["-c", "i=0; while [ $i -lt 3000 ]; do echo a long line that nobody reads any more; i=$((i+1)); done; exit 7"])
            .stdout(out.stdio())
            .status()
            .unwrap();
        assert_eq!(done.code(), Some(7)); // and not a signal
        drop(out);
        relay.finish();
        assert!(!record(&into, "END", "0"));
    }

    #[test]
    fn a_service_that_keeps_the_pipe_open_is_not_waited_for() {
        let (_from, into) = io::pipe().unwrap();
        let (out, relay) = Relay::start(&File::from(OwnedFd::from(into))).unwrap();
        let begun = Instant::now();
        let mut service = std::process::Command::new("/bin/sleep").arg("20").stdout(out.stdio()).spawn().unwrap();
        drop(out);
        relay.finish();
        assert!(begun.elapsed().as_secs_f64() > 1.5 && begun.elapsed().as_secs() < 10);
        service.kill().unwrap();
        service.wait().unwrap();
    }
}
