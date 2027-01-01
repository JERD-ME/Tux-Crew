// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What a program in a sandbox gets from the one that starts it, and Bubblewrap doesn't take away: the keys that the kernel keeps for a session, and
//! sockets that have a name but no file. The screen of X11 has one of those, and they belong to the network: a program that may go online finds it.

use std::io;
use std::os::unix::process::CommandExt;
use std::process::Command;

/// From here on, Landlock can keep a program from sockets without a file. That is Linux 6.12.
const SHUTS: libc::c_long = 6;
const ASK_VERSION: libc::c_uint = 1;
const SOCKETS_WITHOUT_FILE: u64 = 1;
const JOIN_SESSION_KEYRING: libc::c_long = 1;

/// The rules for Landlock, as the kernel reads them.
#[repr(C)]
struct Rules {
    files: u64,
    ports: u64,
    scoped: u64,
}

/// Can this kernel keep a program from sockets that have no file?
pub fn can_shut() -> bool {
    // SAFETY: only asks for a number
    unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, std::ptr::null::<Rules>(), 0_usize, ASK_VERSION) >= SHUTS }
}

fn worked(answer: libc::c_long) -> io::Result<libc::c_long> {
    if answer < 0 { Err(io::Error::last_os_error()) } else { Ok(answer) }
}

/// The program that this command starts gets no keys of the session. sockets: and it can't reach sockets without a file that others have opened. It
/// doesn't start at all if that fails.
pub fn cut_off(command: &mut Command, sockets: bool) {
    let limits = move || {
        // SAFETY: only calls of the kernel with numbers, and with rules that are there until the end
        unsafe {
            // a kernel without keys has none to hide
            libc::syscall(libc::SYS_keyctl, JOIN_SESSION_KEYRING, std::ptr::null::<libc::c_char>());
            if sockets {
                let rules = Rules { files: 0, ports: 0, scoped: SOCKETS_WITHOUT_FILE };
                let file = worked(libc::syscall(libc::SYS_landlock_create_ruleset, &raw const rules, size_of::<Rules>(), 0_u32))? as libc::c_int;
                worked(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0).into())?;
                let limited = worked(libc::syscall(libc::SYS_landlock_restrict_self, file, 0_u32));
                libc::close(file);
                limited?;
            }
        }
        Ok(())
    };
    // SAFETY: between fork and exec, it only calls the kernel
    unsafe { command.pre_exec(limits) };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program that connects to a socket without a file, which this test has opened.
    #[test]
    fn a_socket_without_a_file() {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
        const NAME: &str = "TUX_CREW_TEST_SOCKET";
        if let Ok(name) = std::env::var(NAME) {
            let reached = UnixStream::connect_addr(&SocketAddr::from_abstract_name(name).unwrap()).is_ok();
            std::process::exit(if reached { 40 } else { 41 });
        }
        let name = format!("tux-crew-test-{}", std::process::id());
        let _open = UnixListener::bind_addr(&SocketAddr::from_abstract_name(&name).unwrap()).unwrap();
        let reaches = |sockets: bool| {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command.args(["--exact", "apart::tests::a_socket_without_a_file", "--nocapture"]).env(NAME, &name);
            cut_off(&mut command, sockets);
            command.output().unwrap().status.code()
        };
        assert_eq!(reaches(false), Some(40));
        if can_shut() {
            assert_eq!(reaches(true), Some(41));
        }
    }

    #[test]
    fn keys_of_the_session() {
        const SESSION: libc::c_long = -3;
        const SEARCH: libc::c_long = 10;
        const LOOKS: &str = "TUX_CREW_TEST_KEY";
        let (kind, name) = (c"user".as_ptr(), c"tux-crew-test".as_ptr());
        if std::env::var(LOOKS).is_ok() {
            // SAFETY: only asks for the number of a key
            let found = unsafe { libc::syscall(libc::SYS_keyctl, SEARCH, SESSION, kind, name, 0) } >= 0;
            std::process::exit(if found { 40 } else { 41 });
        }
        // SAFETY: a ring of this thread alone, with a made-up key
        let made = unsafe {
            libc::syscall(libc::SYS_keyctl, JOIN_SESSION_KEYRING, std::ptr::null::<libc::c_char>()) >= 0
                && libc::syscall(libc::SYS_add_key, kind, name, c"x".as_ptr(), 1_usize, SESSION) >= 0
        };
        if !made {
            return; // a kernel without keys
        }
        let finds = |cut: bool| {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command.args(["--exact", "apart::tests::keys_of_the_session", "--nocapture"]).env(LOOKS, "1");
            if cut {
                cut_off(&mut command, false);
            }
            command.output().unwrap().status.code()
        };
        assert_eq!((finds(false), finds(true)), (Some(40), Some(41)));
    }
}
