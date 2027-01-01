// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Only one window at a time. A second start brings the first window to the front and ends.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::Duration;

use crate::files::{self, Hold};
use crate::names;
use crate::pc::Pc;

/// Takes a lock that ends when it is dropped, or with the program. None when someone else has it.
pub fn hold(pc: &Pc, name: &str) -> Option<Hold> {
    files::hold(&names::runtime(pc).join(name))
}

/// Holds a lock file for as long as the window lives. The system drops the lock when the app ends, also after a crash.
#[derive(Default)]
pub struct Only {
    lock: Option<File>,
    door: Option<UnixListener>,
}

fn door(pc: &Pc) -> PathBuf {
    names::runtime(pc).join(format!("{}.socket", names::ID))
}

impl Only {
    /// True when no other window is open, or when that can't be found out.
    pub fn first(&mut self, pc: &Pc) -> bool {
        let Ok(file) = OpenOptions::new().append(true).create(true).mode(0o600).open(names::runtime(pc).join(format!("{}.lock", names::ID))) else {
            return true;
        };
        let taken = matches!(file.try_lock(), Err(TryLockError::WouldBlock));
        self.lock = Some(file);
        !taken
    }

    /// Asks the first window to show itself, and hands over the permission to come to the front (Wayland). wish: an option of this start
    /// that the first window should carry out. Says whether it answered.
    pub fn call_first(&self, pc: &Pc, wish: &str) -> bool {
        let token: String = pc.env("XDG_ACTIVATION_TOKEN").unwrap_or_default().chars().take(500).collect();
        let ask = || -> std::io::Result<bool> {
            let mut s = UnixStream::connect(door(pc))?;
            s.set_read_timeout(Some(Duration::from_secs(3)))?;
            s.set_write_timeout(Some(Duration::from_secs(3)))?;
            s.write_all(format!("{wish} {token}").trim().as_bytes())?;
            s.shutdown(Shutdown::Write)?;
            let mut answer = [0; 2];
            s.read_exact(&mut answer)?;
            Ok(&answer == b"ok")
        };
        ask().unwrap_or(false)
    }

    /// show is called in another thread, with the token.
    pub fn listen(&mut self, pc: &Pc, show: impl Fn(&str) + Send + 'static) {
        let path = door(pc);
        let _ = std::fs::remove_file(&path);
        let Ok(listener) = UnixListener::bind(&path) else { return };
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        let Ok(own) = listener.try_clone() else { return };
        self.door = Some(own);
        std::thread::spawn(move || {
            while let Ok((caller, _)) = listener.accept() {
                let _ = answer(caller, &show);
            }
        });
    }
}

fn answer(mut caller: UnixStream, show: &dyn Fn(&str)) -> std::io::Result<()> {
    caller.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut token = Vec::new();
    (&mut caller).take(600).read_to_end(&mut token)?;
    token.retain(u8::is_ascii);
    show(&String::from_utf8_lossy(&token));
    caller.write_all(b"ok")
}

impl Drop for Only {
    fn drop(&mut self) {
        if let Some(door) = &self.door {
            // SAFETY: only ends the waiting of the thread above, on a socket that is still open
            unsafe { libc::shutdown(door.as_raw_fd(), libc::SHUT_RDWR) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn a_second_start_calls_the_first() {
        let folder = tempfile::tempdir().unwrap();
        let mut pc = Pc::pretend(folder.path()).with_env("XDG_RUNTIME_DIR", folder.path()).with_env("XDG_ACTIVATION_TOKEN", "abc");
        pc.uid = Pc::real().uid;
        let (send, shown) = mpsc::channel();
        let mut first = Only::default();
        assert!(first.first(&pc));
        first.listen(&pc, move |token| send.send(token.to_string()).unwrap());
        let mut second = Only::default();
        assert!(!second.first(&pc));
        assert!(second.call_first(&pc, "") && second.call_first(&pc, "--page=x"));
        let wait = Duration::from_secs(2);
        assert_eq!((shown.recv_timeout(wait), shown.recv_timeout(wait)), (Ok("abc".into()), Ok("--page=x abc".into())));
        drop(first); // the window ended, or crashed: its files stay behind
        assert!(shown.recv_timeout(wait).is_err_and(|e| e == mpsc::RecvTimeoutError::Disconnected)); // and nobody waits at the door
        assert!(!second.call_first(&pc, ""));
        assert!(Only::default().first(&pc));
    }

    #[test]
    fn locks_have_names() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        let one = hold(&pc, "a.lock");
        assert!(one.is_some() && hold(&pc, "a.lock").is_none() && hold(&pc, "b.lock").is_some());
        drop(one);
        assert!(hold(&pc, "a.lock").is_some());
    }
}
