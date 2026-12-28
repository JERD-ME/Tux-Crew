// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Other package managers. Only one can work at a time. A second one waits, so this finds out first who is at work, and says so.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crew_base::system::Pm;
use crew_base::{ended, names};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

use crate::helper::{Helper, Step};
use crate::pattern::fits;

/// Programs that nobody knows by name, such as Synaptic or the services of Pamac and Linux Mint, show themselves by the lock of the package
/// database: these are locked ...
const LOCKS: [&str; 6] = [
    "/var/lib/dpkg/lock-frontend",
    "/var/lib/dpkg/lock",
    "/var/lib/apt/lists/lock",
    "/var/cache/apt/archives/lock",
    "/usr/lib/sysimage/rpm/.rpm.lock",
    "/var/lib/rpm/.rpm.lock",
];
/// ... and this one is only there while someone works.
const PACMAN_LOCK: &str = "/var/lib/pacman/db.lck";

const MANAGERS: &str = "dnf|dnf5|dnf-3|yum|microdnf|apt|apt-get|aptitude|dpkg|pacman|zypper|zypp-main|rpm|unattended-upgr|rpm-ostree";
/// What the program file of one of them is called. Some are scripts.
const PROGRAMS: &str = "dnf.*|yum.*|microdnf|apt|apt-get|aptitude.*|dpkg|pacman.*|zypper|rpm|rpm-ostree|python.*|perl.*|bash|dash|sh";

/// Another package manager at work.
#[derive(Debug, Clone, PartialEq)]
pub struct Other {
    pub pid: i32,
    pub name: String,
    pub seconds: u64,
    /// Started by this app, in another window or a scheduled run.
    pub ours: bool,
    /// It only downloads, so it can be stopped.
    pub downloads: bool,
}

/// Where in `Process::stat` stands when it was started, in ticks since the start of the PC.
pub const BEGAN: usize = 19;

/// What /proc says about one process. What isn't there any more is empty.
pub struct Process<'a> {
    h: &'a Helper,
    folder: PathBuf,
}

impl Process<'_> {
    pub fn text(&self, name: &str) -> String {
        std::fs::read(self.folder.join(name)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
    }

    /// The words of a line of "status".
    fn status(&self, name: &str) -> Vec<i64> {
        let text = self.text("status");
        let line = text.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(':'));
        line.unwrap_or_default().split_whitespace().filter_map(|w| w.parse().ok()).collect()
    }

    fn runs_as_root(&self) -> bool {
        self.status("Uid").get(1) == Some(&0)
    }

    fn args(&self) -> Vec<String> {
        self.text("cmdline").split_terminator('\0').map(str::to_string).collect()
    }

    /// The file of the program. This can't be made up, unlike its name and its words.
    fn program(&self) -> PathBuf {
        let link = std::fs::read_link(self.folder.join("exe")).unwrap_or_default();
        link.to_str().and_then(|l| l.strip_suffix(" (deleted)")).map(PathBuf::from).unwrap_or(link)
    }

    fn holds_a_lock(&self, pid: i32) -> bool {
        let pid = pid.to_string();
        let row = |row: &str| {
            let words: Vec<&str> = row.split_whitespace().collect();
            words.get(3) == Some(&"WRITE") && words.get(4) == Some(&&pid[..])
        };
        self.h.pc.read("/proc/locks").unwrap_or_default().lines().any(row)
    }

    /// Its name, and what "stat" says behind that: what it does, its parent and so on. None: it isn't there any more.
    pub fn stat(&self) -> Option<(String, Vec<String>)> {
        let stat = self.text("stat");
        let (name, rest) = stat.split_once('(')?.1.rsplit_once(')')?;
        Some((name.into(), rest.split_whitespace().map(str::to_string).collect()))
    }

    fn seconds(&self) -> u64 {
        let began = self.stat().and_then(|(_, rest)| rest.get(BEGAN)?.parse::<f64>().ok());
        // SAFETY: only asks for a number
        let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
        let up = self.h.pc.word("/proc/uptime").split_whitespace().next().and_then(|w| w.parse::<f64>().ok());
        began.zip(up).map_or(0, |(began, up)| (up - began / ticks).max(0.0) as u64)
    }

    /// Is this process one of our helpers? Under the other name it is a script, which shows in its words.
    fn is_a_helper(&self) -> bool {
        if !self.runs_as_root() {
            return false;
        }
        let program = self.program();
        let folder = |place: &str| program.strip_prefix(place).ok().and_then(|p| p.iter().next()?.to_str().map(str::to_string));
        let ours = |name: String| name == names::ID || name.starts_with(&format!("{}.", names::ID));
        if program.ends_with("helper") && ["/run", "/var/lib", "/var/tmp"].into_iter().filter_map(folder).any(ours) {
            return true;
        }
        let args = self.args();
        let scheduled = args.windows(2).any(|w| w[0].contains("/linux-janitor/") && w[0].ends_with("helper.sh") && w[1] == "scheduled");
        scheduled || args.last().is_some_and(|a| a == names::OTHER_NAME) || args.get(3..5).is_some_and(|w| w == ["linux-janitor", "unattended"])
    }
}

impl Helper {
    pub fn process(&self, pid: i32) -> Process<'_> {
        Process { h: self, folder: self.pc.path(format!("/proc/{pid}")) }
    }

    /// The numbers of all processes.
    pub fn processes(&self) -> Vec<i32> {
        self.pc.list("/proc").iter().filter_map(|p| p.file_name()?.to_str()?.parse().ok()).collect()
    }

    /// The helper that has started this process, if one of ours did.
    pub fn helper_of(&self, pid: i32) -> Option<i32> {
        let mut pid = pid;
        for _ in 0..100 {
            if pid <= 1 {
                return None;
            }
            let process = self.process(pid);
            if process.is_a_helper() {
                return Some(pid);
            }
            pid = *process.status("PPid").first()? as i32;
        }
        None
    }

    /// Who has the package database open in a way that keeps others out.
    fn lock_holders(&self) -> BTreeSet<i32> {
        let holds = |pid: &i32| {
            let open: Vec<PathBuf> = self.pc.list(format!("/proc/{pid}/fd")).iter().filter_map(|f| std::fs::read_link(f).ok()).collect();
            open.iter().any(|f| f == Path::new(PACMAN_LOCK))
                || open.iter().any(|f| LOCKS.iter().any(|l| f == Path::new(l))) && self.process(*pid).holds_a_lock(*pid)
        };
        let mut found: BTreeSet<i32> = self.processes().into_iter().filter(holds).collect();
        if self.pm == Pm::Zypper {
            found.extend(self.pc.word("/run/zypp.pid").parse::<i32>().ok()); // YaST writes its number here
        }
        found
    }

    fn other(&self, pid: i32, holders: &BTreeSet<i32>) -> Option<Other> {
        let process = self.process(pid);
        let name = process.text("comm").trim_end_matches('\n').to_string();
        let program = process.program();
        let program = program.file_name().unwrap_or_default().to_string_lossy();
        let works = match &name[..] {
            // these run all the time, and are only in the way while they hold a lock
            "packagekitd" | "dnf5daemon-serv" => process.holds_a_lock(pid),
            // the name alone proves nothing: any account can start "su" through a link that is called "apt"
            _ => fits(MANAGERS, &name) && fits(PROGRAMS, &program) || holders.contains(&pid),
        };
        // with a number of its own in a container, it works on the container's packages, not on the PC's
        if !works || !process.runs_as_root() || process.status("NSpid").len() > 1 {
            return None;
        }
        let args = process.args().join(" ");
        let only_reads = name == "rpm" && [" -q", " -V", " --query"].iter().any(|w| args.contains(w));
        let waits_for_the_end = name == "unattended-upgr" && args.contains("shutdown");
        if args.is_empty() || only_reads || waits_for_the_end {
            return None;
        }
        let helper = self.helper_of(pid);
        if helper == Some(std::process::id() as i32) {
            return None;
        }
        let args = format!("{args} ");
        let downloads = ["--downloadonly", "--download-only", " -Syuw ", " -Sw "].iter().any(|w| args.contains(w))
            || args.ends_with(" refresh ") // of all sources. With a name behind it, one is set up
            || args.split_once("apt-get ").is_some_and(|(_, rest)| rest.contains(" update "));
        Some(Other {
            pid,
            name: name.replace('|', " "),
            seconds: process.seconds(),
            ours: helper.is_some(),
            downloads: helper.is_some() && downloads,
        })
    }

    /// The one that has been at work for the longest time: the others wait for it.
    pub fn busy(&self) -> Option<Other> {
        let holders = self.lock_holders();
        let mut all: Vec<Other> = self.processes().into_iter().filter_map(|pid| self.other(pid, &holders)).collect();
        all.sort_by_key(|o| std::cmp::Reverse(o.seconds));
        all.into_iter().next()
    }

    /// For the beginning of a step that needs the package manager.
    pub fn alone(&self) -> Step {
        if let Some(other) = self.busy() {
            let time = if other.seconds >= 120 { format!("{} min", other.seconds / 60) } else { format!("{} s", other.seconds) };
            let text =
                format!("Another package manager is at work: {}, for {time}. Only one can work at a time, so this step didn't start.", other.name);
            return self.end(ended::BUSY, text);
        }
        if self.pm == Pm::Pacman && self.pc.exists(PACMAN_LOCK) {
            self.say("pacman's lock file is left over from an update that was cut off, for example by a power failure, and pacman won't start.");
            return self.end(ended::FAILED, "If you are sure that nothing else is updating the PC, delete it with: sudo rm /var/lib/pacman/db.lck");
        }
        Ok(())
    }
}

/// For the app: who is in the way? "name|seconds|ours or other|download or work", or nothing.
pub fn who(h: &mut Helper, _: &[&str]) -> Step {
    if let Some(o) = h.busy() {
        let (whose, what) = (if o.ours { "ours" } else { "other" }, if o.downloads { "download" } else { "work" });
        h.say(format!("{}|{}|{whose}|{what}", o.name, o.seconds));
    }
    Ok(())
}

/// Stops an update that an earlier window or a scheduled run of this app is downloading. Decided here, not by the app.
pub fn stop_download(h: &mut Helper, _: &[&str]) -> Step {
    let Some(other) = h.busy() else {
        h.say("It has already ended.");
        return Ok(());
    };
    let Some(helper) = h.helper_of(other.pid).filter(|_| other.downloads) else {
        return h.end(ended::FAILED, format!("Left alone: it wasn't started by {}, or it is already installing.", names::NAME));
    };
    let _ = kill(Pid::from_raw(helper), Signal::SIGTERM); // ends the download properly and doesn't start it again
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        if !h.pc.exists(format!("/proc/{}", other.pid)) {
            if h.busy().is_some_and(|now| h.helper_of(now.pid) == Some(helper) && !now.downloads) {
                return h.end(ended::FAILED, "The download had just ended, so it is installing now. Let it finish.");
            }
            h.say("The other download was stopped. Nothing was installed.");
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    h.end(ended::FAILED, "The other download didn't stop.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    fn who_is(h: &Helper) -> Option<(String, u64, bool, bool)> {
        h.busy().map(|o| (o.name, o.seconds, o.ours, o.downloads))
    }

    #[test]
    fn a_package_manager() {
        let b = Bench::new();
        let mut h = b.helper();
        assert_eq!((h.act("who"), b.said()), (Ok(()), "".into()));
        b.process(50, 1, "zypper", "/usr/bin/zypper", &["zypper", "up"]);
        b.process(51, 1, "Zypp-main", "/usr/bin/zypper", &["zypper", "up"]);
        b.pc.put("/proc/50/stat", format!("50 (a) b) S 1{} 90100 0", " 0".repeat(17)));
        b.pc.put("/proc/51/stat", format!("51 (a) b) S 1{} 90000 0", " 0".repeat(17))); // it has been at work for longer
        assert_eq!((h.act("who"), b.said()), (Ok(()), "Zypp-main|100|other|work\n".into()));
        assert_eq!(h.alone(), Err(ended::BUSY));
        assert_eq!(b.said(), "Another package manager is at work: Zypp-main, for 100 s. Only one can work at a time, so this step didn't start.\n");
        b.pc.put("/proc/uptime", "1200.5 9\n");
        assert_eq!(h.alone(), Err(ended::BUSY));
        assert!(b.said().contains(" for 5 min. "));
    }

    #[test]
    fn what_only_looks_like_one() {
        let b = Bench::new();
        let h = b.helper();
        b.process(50, 1, "apt", "/usr/bin/su", &["apt"]); // started through a link of that name
        b.process(51, 1, "rpm", "/usr/bin/rpm", &["rpm", "-qa"]);
        b.process(52, 1, "unattended-upgr", "/usr/bin/python3.12", &["python3", "/usr/share/unattended-upgrades/unattended-upgrade-shutdown"]);
        b.process(53, 1, "dnf", "/usr/bin/dnf5", &["dnf", "search", "x"]);
        b.pc.put("/proc/53/status", "Name:\tdnf\nPPid:\t1\nUid:\t1000\t1000\t1000\t1000\nNSpid:\t53\n"); // only root's are in the way
        b.process(54, 1, "zypper", "/usr/bin/zypper", &["zypper", "up"]);
        b.pc.put("/proc/54/status", "Name:\tzypper\nPPid:\t1\nUid:\t0\t0\t0\t0\nNSpid:\t54\t7\n"); // in a container
        b.process(55, 1, "packagekitd", "/usr/libexec/packagekitd", &["packagekitd"]);
        b.process(56, 1, "dpkg", "/usr/bin/dpkg", &[]); // has just ended
        assert_eq!(h.busy(), None);
        b.pc.put("/proc/locks", "1: -> POSIX  ADVISORY  WRITE 55 08:02:1 0 EOF\n2: POSIX  ADVISORY  WRITE 55 08:02:1 0 EOF\n");
        assert_eq!(who_is(&h), Some(("packagekitd".into(), 995, false, false)));
        b.process(57, 1, "dnf", "/usr/bin/python3.12", &["/usr/bin/python3", "/usr/bin/dnf", "upgrade"]); // a script
        b.pc.put("/proc/locks", "");
        assert_eq!(who_is(&h).unwrap().0, "dnf");
    }

    #[test]
    fn a_program_nobody_knows_by_name_but_with_the_lock() {
        let b = Bench::new();
        let mut h = b.helper();
        b.process(60, 1, "syn|aptic", "/usr/sbin/synaptic", &["synaptic"]);
        b.link("/proc/60/fd/3", "/var/lib/dpkg/lock-frontend");
        assert_eq!(h.busy(), None); // only looks at it
        b.pc.put("/proc/locks", "1: POSIX  ADVISORY  WRITE 60 08:02:1 0 EOF\n");
        assert_eq!(who_is(&h), Some(("syn aptic".into(), 995, false, false)));
        b.pc.put("/proc/locks", "");
        b.process(61, 1, "y2base", "/usr/bin/perl", &["y2base"]);
        b.pc.put("/run/zypp.pid", "61\n");
        assert_eq!(h.busy(), None);
        h.pm = Pm::Zypper;
        assert_eq!(who_is(&h).unwrap().0, "y2base");
    }

    #[test]
    fn pacmans_lock_file() {
        let b = Bench::new();
        let mut h = b.helper();
        h.pm = Pm::Pacman;
        assert_eq!(h.alone(), Ok(()));
        b.pc.put(PACMAN_LOCK, "");
        assert_eq!(h.alone(), Err(ended::FAILED));
        assert!(b.said().starts_with("pacman's lock file is left over from an update that was cut off"));
        b.process(60, 1, "pamac-daemon", "/usr/bin/pamac-daemon", &["pamac-daemon"]); // it has another name and holds the file open
        b.link("/proc/60/fd/5", PACMAN_LOCK);
        assert_eq!(h.alone(), Err(ended::BUSY));
    }

    #[test]
    fn who_started_it() {
        let b = Bench::new();
        let h = b.helper();
        b.process(80, 70, "dnf5", "/usr/bin/dnf5", &["dnf", "-y", "upgrade", "--refresh", "--downloadonly"]);
        let ours = |program: &str, args: &[&str]| {
            b.process(70, 1, "helper", program, args);
            who_is(&h).map(|(_, _, ours, downloads)| (ours, downloads)).unwrap()
        };
        assert_eq!(ours("/run/tux-crew.aB3dE6gH1j/helper (deleted)", &["x"]), (true, true));
        assert_eq!(ours("/var/lib/tux-crew/1000/helper", &["x"]), (true, true));
        assert_eq!(ours("/usr/bin/bash", &["bash", "/var/lib/linux-janitor/1000/helper.sh", "scheduled", "1000"]), (true, true));
        assert_eq!(ours("/usr/bin/bash", &["bash", "-c", "...", "Linux Janitor"]), (true, true));
        assert_eq!(ours("/usr/bin/bash", &["bash", "-c", "...", "linux-janitor", "unattended", "upgrade"]), (true, true));
        assert_eq!(ours("/usr/bin/bash", &["/run/tux-crew.aB3dE6gH1j/helper"]), (false, false)); // its words can be made up
        assert_eq!(ours("/tmp/tux-crew.aB3dE6gH1j/helper", &["x"]), (false, false));
        b.pc.put("/proc/70/status", "PPid:\t1\nUid:\t1000\t1000\t1000\t1000\n");
        assert!(!who_is(&h).unwrap().2);
        ours("/run/tux-crew.aB3dE6gH1j/helper (deleted)", &["x"]);
        b.process(80, 70, "dnf5", "/usr/bin/dnf5", &["dnf", "-y", "-C", "upgrade"]);
        assert_eq!(who_is(&h).map(|w| (w.2, w.3)), Some((true, false)));
        for (args, downloads) in [
            (&["pacman", "-Sw", "--needed", "--noconfirm", "--", "gimp"][..], true),
            (&["pacman", "-Syuw", "--noconfirm"], true),
            (&["pacman", "-S", "--needed", "--noconfirm", "--", "gimp"], false),
            (&["zypper", "--non-interactive", "refresh"], true),
            (&["zypper", "--non-interactive", "refresh", "packman"], false),
        ] {
            b.process(80, 70, args[0], &format!("/usr/bin/{}", args[0]), args);
            assert_eq!(who_is(&h).map(|w| (w.2, w.3)), Some((true, downloads)), "{args:?}");
        }
        // our own work isn't in the way
        let me = std::process::id() as i32;
        b.process(me, 1, "helper", "/run/tux-crew.aB3dE6gH1j/helper (deleted)", &["x"]);
        b.process(80, me, "dnf5", "/usr/bin/dnf5", &["dnf", "-y", "upgrade"]);
        assert_eq!(h.busy(), None);
    }

    #[test]
    fn only_our_own_download_is_stopped() {
        let b = Bench::new();
        let mut h = b.helper();
        assert_eq!((h.act("stop-download"), b.said()), (Ok(()), "It has already ended.\n".into()));
        // a program of this test, so that no other one can get the signal
        let mut helper = std::process::Command::new("/bin/sleep").arg("60").spawn().unwrap();
        let pid = helper.id() as i32;
        b.process(pid, 1, "helper", "/run/tux-crew.aB3dE6gH1j/helper (deleted)", &["x"]);
        b.process(1_999_999_999, pid, "apt-get", "/usr/bin/apt-get", &["apt-get", "-y", "upgrade"]);
        assert_eq!(h.act("stop-download"), Err(ended::FAILED));
        assert_eq!(b.said(), "Left alone: it wasn't started by Tux Crew, or it is already installing.\n");
        assert!(helper.try_wait().unwrap().is_none());
        b.process(1_999_999_999, pid, "apt-get", "/usr/bin/apt-get", &["apt-get", "-o", "APT::Update::Error-Mode=any", "update"]);
        let gone = b.pc.path("/proc/1999999999");
        let watch = std::thread::spawn(move || {
            let ended = helper.wait().unwrap();
            std::fs::remove_dir_all(gone).unwrap();
            ended
        });
        assert_eq!((h.act("stop-download"), b.said()), (Ok(()), "The other download was stopped. Nothing was installed.\n".into()));
        assert_eq!(std::os::unix::process::ExitStatusExt::signal(&watch.join().unwrap()), Some(libc::SIGTERM));
    }
}
