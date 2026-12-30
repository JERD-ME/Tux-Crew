// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Tests that need a real system: a package manager, systemd, a disk with btrfs. They install, remove and delete, so they only run in a throwaway
//! system, which has the file /.dockerenv, or /.throwaway in a virtual machine, where systemd would take the first one for a container. The program runs on every distribution, like the app itself:
//!
//!     cargo zigbuild -p system-tests --target x86_64-unknown-linux-gnu.2.28
//!     # for ARM, the same with aarch64. Without an ARM computer, qemu-user runs it
//!     HELPER=<the finished admin helper> system-tests <name of the test>

mod bench;
mod bluez;
mod booted;
mod codecs;
mod disks;
mod distro;
mod downloads;
mod earlier;
mod finished;
mod firewalls;
mod goback;
mod helper;
mod kernels;
mod links;
mod looks;
mod moving;
mod points;
mod repairs;
mod scans;
mod schedule;
mod scheduled;
mod session;
mod sources;
mod sticks;
mod stores;
mod tools;
mod topgrade;
mod units;

use std::path::Path;
use std::process::ExitCode;

use bench::Bench;

/// The name of a test, who runs it (root, or an ordinary user with a session), and the test.
const TESTS: &[(&str, Who, fn(&mut Bench))] = &[
    // in any system
    ("looks", Who::Root, looks::run),
    ("looks-user", Who::User, looks::as_user),
    ("looks-watch", Who::User, looks::watch),
    ("updates", Who::User, looks::updates),
    ("versions", Who::Root, looks::versions),
    ("helper", Who::Root, helper::run),
    ("kernels", Who::Root, kernels::run),
    ("earlier", Who::Root, earlier::run),
    ("scheduled", Who::Root, scheduled::run_all),
    ("sources", Who::Root, sources::run),
    ("downloads", Who::Root, downloads::run),
    ("downloads-user", Who::User, downloads::as_user),
    ("topgrade", Who::Root, topgrade::run),
    ("topgrade-user", Who::User, topgrade::as_user),
    // on btrfs
    ("points", Who::Root, points::run),
    ("goback", Who::Root, goback::run), // in steps, in a virtual machine
    // with systemd
    ("schedule", Who::Root, schedule::run),
    ("repairs", Who::User, repairs::run),
    ("units", Who::User, units::run),
    ("watching", Who::User, finished::watching),
    ("timers", Who::User, finished::timers),
    ("click", Who::User, finished::click),
    ("session", Who::User, session::run),
    // with the programs that some pages use
    ("firewalls", Who::Root, firewalls::run),
    ("codecs", Who::Root, codecs::run), // needs the internet
    ("moving", Who::Root, moving::run), // the same
    ("sticks", Who::Root, sticks::run), // needs an emulated PC with a USB stick
    ("disks", Who::Root, disks::run),   // needs one with more drives
    ("links", Who::Root, links::run),   // needs one with three network cards
    ("scans", Who::User, scans::run),   // needs nmap, ncat and two other devices
    ("scans-admin", Who::Root, scans::admin),
    ("talks", Who::User, scans::talks),  // the same
    ("stores", Who::Root, stores::run),  // needs the internet
    ("snaps", Who::Root, stores::snaps), // the same
    ("tools", Who::User, tools::run),
    ("bluez", Who::Root, bluez::run), // not a test: it stands in for the Bluetooth service in the one above
];

#[derive(Clone, Copy, PartialEq)]
enum Who {
    Root,
    User,
}

fn main() -> ExitCode {
    let mut words = std::env::args().skip(1);
    let name = words.next().unwrap_or_default();
    let Some((_, who, test)) = TESTS.iter().find(|(known, ..)| *known == name) else {
        eprintln!("Tests: {}", TESTS.iter().map(|(name, ..)| *name).collect::<Vec<_>>().join(" "));
        return ExitCode::from(2);
    };
    if !["/.dockerenv", "/.throwaway"].iter().any(|file| Path::new(file).exists()) {
        eprintln!("Only in a throwaway system: this would change the PC.");
        return ExitCode::from(2);
    }
    if nix::unistd::geteuid().is_root() != (*who == Who::Root) {
        eprintln!("This test needs {}.", if *who == Who::Root { "root" } else { "an ordinary user" });
        return ExitCode::from(2);
    }
    let mut bench = Bench::new(words.collect());
    test(&mut bench);
    bench.end()
}
