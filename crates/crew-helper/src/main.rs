// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The admin helper: a root process that the app starts once, through pkexec, which is the password window. It reads one action on each line of its
//! input, and only runs those in `actions`: it never runs text that the app sends it. It ends when the app closes its end of the pipe.

mod accounts;
mod actions;
mod aide;
mod auditlog;
mod bans;
mod board;
mod busy;
mod carried;
mod confine;
mod containers;
mod crashes;
mod crowdsec;
mod delete;
mod disks;
mod drivers;
mod earlier;
mod encrypt;
mod erase;
mod firewall;
mod firmware;
mod fstab;
mod gear;
mod goback;
mod gpt;
mod guard;
mod guards;
mod helper;
mod in_use;
mod input;
mod installs;
mod iptables;
mod iscsi;
mod jails;
mod kernel;
mod look;
mod lynis;
mod newsources;
mod nft;
mod out;
mod own;
mod packages;
mod pattern;
mod points;
mod printers;
mod privacy;
mod raid;
mod realtime;
mod recover;
mod removals;
mod rescue;
mod rules;
mod run;
mod sandboxes;
mod scan;
mod schedule;
mod services;
mod signing;
mod snitch;
mod sources;
mod startmenu;
mod sticks;
mod suricata;
#[cfg(test)]
mod testing;
mod traffic;
mod uninstall;
mod updates;
mod usb;
mod users;
mod vault;
mod virus;
mod vital;
mod watch;

use std::ffi::OsStr;
use std::fs::File;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::process::ExitCode;

use crew_base::pc::Pc;

use crate::helper::Helper;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let args: Vec<&OsStr> = args.iter().map(|a| a.as_os_str()).collect();
    let ended = match args[..] {
        // the loader asks whether programs may run in the folder where it has put this one
        [what] if what == "--can-run" => Ok(()),
        [what, folder] if what == "--session" => session(Path::new(folder)),
        // root's own copy, which the timer of a schedule starts
        [what, uid] if what == "scheduled" => scheduled(uid.to_str()),
        _ => Err("This is the admin helper of Tux Crew. The app starts it.".into()),
    };
    match ended {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}

/// A helper that believes nothing that it was started with.
fn prepared() -> Result<Helper, String> {
    if !nix::unistd::geteuid().is_root() {
        return Err("The admin helper needs admin rights.".into());
    }
    let mut pc = Pc::real().with_only(helper::environment());
    pc.home = "/root".into();
    std::env::set_current_dir("/").map_err(|e| e.to_string())?;
    // root may do everything without them, but what is done as a user would have them, too
    let _ = nix::unistd::setgroups(&[]);
    nix::sys::stat::umask(nix::sys::stat::Mode::from_bits_truncate(0o022));
    Helper::new(pc, input::listen_to_signals()).map_err(|e| e.to_string())
}

fn ours(fd: BorrowedFd) -> Result<OwnedFd, String> {
    fd.try_clone_to_owned().map_err(|e| e.to_string())
}

/// folder: where the loader has put this program. Nothing is left on the disk from here on.
fn session(folder: &Path) -> Result<(), String> {
    let mut h = prepared()?;
    helper::leave(&h.pc, folder, Path::new("/proc/self/exe"))?;
    h.app = Some(File::from(ours(std::io::stdout().as_fd())?));
    h.input = Some(input::Input::new(ours(std::io::stdin().as_fd())?));
    h.user = helper::who_asked(std::env::var("PKEXEC_UID").ok().as_deref());
    h.session()
}

fn scheduled(uid: Option<&str>) -> Result<(), String> {
    let mut h = prepared()?;
    let uid = helper::who_asked(uid).ok_or("That isn't a user.")?;
    h.out = out::Out::to(File::from(ours(std::io::stdout().as_fd())?));
    h.ready()?;
    schedule::scheduled(&mut h, uid)
}
