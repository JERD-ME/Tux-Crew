// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Installing updates, and the packages that were downloaded for them.

use std::cell::Cell;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crew_base::goback::{self, State};
use crew_base::system::{self, Pm};
use crew_base::{ended, files};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

use crate::helper::{Helper, Step};
use crate::installs::KEEP_SETTINGS;
use crate::run::end_group;

/// So long a cancelled download may clean up after itself.
const PATIENCE: Duration = Duration::from_secs(20);
const UPDATES: &str = "The updates";

/// How much is in a folder.
fn bytes(folder: &Path) -> u64 {
    let Ok(top) = folder.symlink_metadata() else { return 0 };
    let (mut todo, mut all) = (vec![folder.to_path_buf()], top.len());
    while let Some(folder) = todo.pop() {
        for file in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let Ok(about) = file.metadata() else { continue };
            all += about.len();
            if about.is_dir() && about.dev() == top.dev() {
                todo.push(file.path());
            }
        }
    }
    all
}

/// Runs a command that only downloads. It is the part of an update that can be cancelled, because nothing is installed yet. Package managers say
/// little when they don't write to a terminal, so the app is told how much is in the folder.
fn fetch(h: &mut Helper, folder: &str, cmd: &[&str]) -> Step {
    h.tell("GOT", &bytes(&h.pc.path(folder)).to_string());
    let Some(mut child) = h.begin(cmd) else { return Err(ended::FAILED) };
    let stopped_at: Cell<Option<Instant>> = Cell::new(None);
    let (code, stopped) = h.watch(
        &mut child,
        Duration::from_secs(1),
        &mut |h, child| {
            h.tell("GOT", &bytes(&h.pc.path(folder)).to_string());
            if stopped_at.get().is_some_and(|at| at.elapsed() > PATIENCE) {
                end_group(child, Signal::SIGKILL);
            }
        },
        // also when the app is gone: nothing may stay behind and block the next update
        &mut |h, child, _| {
            stopped_at.set(Some(Instant::now()));
            if h.pm == Pm::Pacman {
                let _ = kill(Pid::from_raw(child.id() as i32), Signal::SIGINT); // the only signal after which pacman removes its lock file
            } else {
                end_group(child, Signal::SIGTERM);
            }
            true
        },
    );
    if stopped || h.ending() {
        return h.end(ended::STOPPED, format!("The download was cancelled. Nothing was installed.{}", newer_lists(cmd)));
    }
    let zypper = h.pm == Pm::Zypper && (zypper_worked(code) || code == SKIPPED && !cmd.contains(&"refresh"));
    if code == 0 || zypper { Ok(()) } else { Err(ended::FAILED) }
}

/// zypper says with this that all is done, but that it left out a source that it couldn't read. Its output says which one. For updates that isn't
/// all, because those of that source are missing.
const SKIPPED: i32 = 106;
const SOME: &str = "Some package sources couldn't be read (see above), so updates may be missing.";

/// zypper says with 102 and 103 that all is done, and that the PC or zypper itself should be started again.
pub fn zypper_worked(code: i32) -> bool {
    matches!(code, 0 | 102 | 103)
}

/// The same for packages that were named: they are what they should be, also when it had to leave out a source.
pub fn zypper_did(code: i32) -> bool {
    zypper_worked(code) || code == SKIPPED
}

/// For updates, pacman reads the new lists first. From then on it installs what is made for the updates.
fn newer_lists(cmd: &[&str]) -> &'static str {
    if cmd.contains(&"-Syuw") {
        " pacman may know the newer versions already, so install the updates before you install anything else with it."
    } else {
        ""
    }
}

/// The same with a second try, because the next one often gets a better mirror. what: "The updates".
pub fn download(h: &mut Helper, folder: &str, cmd: &[&str], what: &str) -> Step {
    h.tell("PHASE", "download");
    let mut end = fetch(h, folder, cmd);
    if end == Err(ended::FAILED) {
        h.say("That didn't work. Trying once more.");
        end = fetch(h, folder, cmd);
    }
    if end == Err(ended::FAILED) {
        return h.end(
            ended::NOT_LOADED,
            format!("{what} couldn't be downloaded, so nothing was installed. The lines above say why.{}", newer_lists(cmd)),
        );
    }
    end?;
    if h.ending() {
        return h.end(ended::STOPPED, format!("The download was cancelled. Nothing was installed.{}", newer_lists(cmd)));
    }
    h.tell("PHASE", "install");
    h.say("Downloading is done. Installing what is new.");
    Ok(())
}

fn zypper_verb(h: &Helper) -> &'static str {
    match system::os_release(&h.pc).get("ID").map(String::as_str) {
        Some("opensuse-tumbleweed" | "opensuse-slowroll") => "dup",
        _ => "update",
    }
}

/// What the updates would change, for the only package manager that tells nobody but root. It installs nothing.
/// PARTLY: a source couldn't be read, so something may be missing.
pub fn preview_upgrade(h: &mut Helper, _: &[&str]) -> Step {
    h.alone()?;
    if h.pm != Pm::Zypper {
        return h.unsupported();
    }
    let verb = zypper_verb(h);
    let code =
        h.show_code(&["zypper", "--non-interactive", "--no-refresh", "--xmlout", verb, "--auto-agree-with-licenses", "--dry-run", "--details"]);
    match code {
        SKIPPED => Err(ended::PARTLY),
        code if zypper_worked(code) => Ok(()),
        _ => Err(ended::FAILED),
    }
}

/// Room for one more kernel in /boot, with its start disk and what dracut needs meanwhile.
const KERNEL: u64 = 300 << 20;

pub fn upgrade(h: &mut Helper, _: &[&str]) -> Step {
    h.alone()?;
    match h.pm {
        Pm::Dnf => {
            let cache = if h.dnf5() { "/var/cache/libdnf5" } else { "/var/cache/dnf" };
            // a new kernel makes dnf remove the oldest one, which the system that is kept may need: /boot is the same for both
            let two = matches!(goback::state(&h.pc), State::After(_));
            if two && files::room(&h.pc.path("/boot")).is_ok_and(|room| room.free < KERNEL) {
                let start = if h.unwatched { "Needs you: " } else { "" };
                let text = "Nothing was changed. The other system may still need the older kernels, and /boot has no room for one more. Decide about that system first, under Restore points.";
                return h.end(ended::HELD, format!("{start}{text}"));
            }
            let all: &[&str] = if two { &["--setopt=installonly_limit=0"] } else { &[] };
            download(h, cache, &[&["dnf", "-y"], all, &["upgrade", "--refresh", "--downloadonly"]].concat(), UPDATES)?;
            h.step(&[&["dnf", "-y", "-C"], all, &["upgrade"]].concat())
        }
        Pm::Apt => {
            h.tell("PHASE", "download");
            // apt calls it a success when it can't reach a package source, so ask it to be strict
            let lists = fetch(h, "/var/lib/apt/lists", &["apt-get", "-o", "APT::Update::Error-Mode=any", "update"]);
            if lists == Err(ended::STOPPED) {
                return lists;
            }
            download(h, "/var/cache/apt/archives", &["apt-get", "-y", "--download-only", "upgrade", "--with-new-pkgs"], UPDATES)?;
            h.step(&[&["apt-get", "-y"], &KEEP_SETTINGS[..], &["upgrade", "--with-new-pkgs"]].concat())?;
            if lists.is_err() {
                return h.end(ended::FAILED, SOME);
            }
            Ok(())
        }
        Pm::Pacman => {
            download(h, "/var/cache/pacman/pkg", &["pacman", "-Syuw", "--noconfirm"], UPDATES)?;
            h.step(&["pacman", "-Su", "--noconfirm"])
        }
        Pm::Zypper => {
            let verb = zypper_verb(h);
            h.tell("PHASE", "download");
            match fetch(h, "/var/cache/zypp", &["zypper", "--non-interactive", "refresh"]) {
                Err(ended::FAILED) => {
                    let text = "Not every package source could be read, so nothing was installed. The lines above say which.";
                    return h.end(ended::NOT_LOADED, text);
                }
                other => other?,
            }
            download(
                h,
                "/var/cache/zypp/packages",
                &["zypper", "--non-interactive", verb, "--auto-agree-with-licenses", "--download-only"],
                UPDATES,
            )?;
            match h.run_code(&["zypper", "--non-interactive", verb, "--auto-agree-with-licenses"]) {
                SKIPPED => h.end(ended::FAILED, SOME),
                code if zypper_worked(code) => Ok(()),
                _ => Err(ended::FAILED),
            }
        }
        Pm::None => h.unsupported(),
    }
}

impl Helper {
    /// Are updates ready to be installed at the next restart?
    pub fn update_waits(&self) -> bool {
        // the target of the link can be missing
        ["/system-update", "/etc/system-update", "/var/lib/PackageKit/prepared-update"].iter().any(|f| self.pc.path(f).symlink_metadata().is_ok())
    }
}

/// The value of such a setting, if it is a path.
fn setting(text: &str, names: &[&str]) -> Vec<PathBuf> {
    let row = |line: &str| {
        let (name, value) = line.split_once('=')?;
        let value = value.split('$').next()?.trim(); // dnf puts the version in there
        (names.contains(&name.trim()) && value.starts_with('/')).then(|| value.into())
    };
    text.lines().filter_map(row).collect()
}

/// Where the package manager keeps its downloads, when that is another place than usual.
fn other_caches(h: &Helper) -> Vec<PathBuf> {
    match h.pm {
        Pm::Dnf => setting(&h.pc.read("/etc/dnf/dnf.conf").unwrap_or_default(), &["cachedir", "system_cachedir"]),
        Pm::Apt => {
            let said = h.ask(&["apt-config", "shell", "d", "Dir::Cache::archives/d"]).word();
            let path = said.strip_prefix("d='").and_then(|p| p.strip_suffix('\''));
            path.filter(|p| p.starts_with('/')).map(PathBuf::from).into_iter().collect()
        }
        Pm::Pacman => h.ask(&["pacman-conf", "CacheDir"]).lines().into_iter().filter(|l| l.starts_with('/')).map(PathBuf::from).collect(),
        Pm::Zypper => setting(&h.pc.read("/etc/zypp/zypp.conf").unwrap_or_default(), &["cachedir", "packagesdir"]),
        Pm::None => vec![],
    }
}

pub fn clean(h: &mut Helper, _: &[&str]) -> Step {
    h.alone()?;
    h.known_list()?;
    if h.update_waits() {
        // its packages can be in the same folder
        return h.end(ended::HELD, "Left alone: updates are ready to be installed at the next restart, and they need these packages.");
    }
    let other = other_caches(h);
    let usual = ["/var/cache/dnf", "/var/cache/libdnf5", "/var/cache/yum", "/var/cache/apt/archives", "/var/cache/pacman/pkg", "/var/cache/zypp"];
    h.spare(&usual.iter().map(Path::new).chain(other.iter().map(PathBuf::as_path)).collect::<Vec<_>>())?;
    match h.pm {
        Pm::Dnf => h.step(&["dnf", "clean", "all"]),
        Pm::Apt => {
            h.step(&["apt-get", "clean"])?;
            h.say("Download cache cleared.");
            Ok(())
        }
        Pm::Pacman if h.have("paccache") => h.step(&["paccache", "-rk2"]),
        Pm::Pacman => h.step(&["pacman", "-Sc", "--noconfirm"]),
        Pm::Zypper => h.step(&["zypper", "--non-interactive", "clean"]),
        Pm::None => h.unsupported(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::Never;
    use crate::testing::{Bench, words};

    fn with(pm: Pm) -> (Bench, Helper) {
        let b = Bench::new();
        let mut h = b.helper();
        h.pm = pm;
        (b, h)
    }

    #[test]
    fn updates_in_two_steps() {
        for (pm, ran) in [
            (Pm::Dnf, vec!["dnf -y upgrade --refresh --downloadonly", "dnf -y -C upgrade"]),
            (Pm::Pacman, vec!["pacman -Syuw --noconfirm", "pacman -Su --noconfirm"]),
            (
                Pm::Apt,
                vec![
                    "apt-get -o APT::Update::Error-Mode=any update",
                    "apt-get -y --download-only upgrade --with-new-pkgs",
                    "apt-get -y -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold upgrade --with-new-pkgs",
                ],
            ),
            (
                Pm::Zypper,
                vec![
                    "zypper --non-interactive refresh",
                    "zypper --non-interactive update --auto-agree-with-licenses --download-only",
                    "zypper --non-interactive update --auto-agree-with-licenses",
                ],
            ),
        ] {
            let (b, mut h) = with(pm);
            b.tells(&["pacman", "apt-get", "zypper"]);
            b.program("dnf", "[ \"$1\" = --version ] || echo \"RAN dnf $*\"");
            b.pc.put("/var/cache/dnf/a", "12345");
            assert_eq!(h.act("upgrade"), Ok(()));
            let said = b.said();
            assert_eq!(said.lines().filter_map(|l| l.strip_prefix("RAN ")).collect::<Vec<_>>(), ran);
            let done = said.find("Downloading is done. Installing what is new.").unwrap();
            assert!(done < said.rfind(ran[ran.len() - 1]).unwrap() && done > said.find(ran[ran.len() - 2]).unwrap());
            let told = b.told();
            assert!(told.starts_with("@PHASE download\n") && told.ends_with("@PHASE install\n") && told.contains("@GOT "), "{told}");
        }
        assert_eq!(with(Pm::None).1.act("upgrade"), Err(ended::MISSING));
    }

    #[test]
    fn a_download_that_fails_twice_installs_nothing() {
        let (b, mut h) = with(Pm::Pacman);
        b.program("pacman", "echo \"RAN $*\"; exit 3");
        assert_eq!(h.act("upgrade"), Err(ended::NOT_LOADED));
        let said = b.said();
        assert_eq!(said.matches("RAN -Syuw").count(), 2);
        assert!(said.contains("That didn't work. Trying once more.") && said.contains("so nothing was installed") && !said.contains("-Su "));
        let (_b, mut h) = with(Pm::Pacman); // there is no pacman at all
        assert_eq!(h.act("upgrade"), Err(ended::NOT_LOADED));
        for code in [4, 106] {
            let (b, mut h) = with(Pm::Zypper);
            b.program("zypper", &format!("echo \"RAN $*\"; case \"$*\" in *refresh*) exit {code} ;; esac"));
            assert_eq!(h.act("upgrade"), Err(ended::NOT_LOADED));
            assert!(b.said().ends_with("Not every package source could be read, so nothing was installed. The lines above say which.\n"));
        }
    }

    #[test]
    fn what_the_package_managers_say_at_the_end() {
        let (b, mut h) = with(Pm::Zypper);
        b.program("zypper", "case \"$*\" in *refresh*|*download-only*) exit 0 ;; esac; exit 102");
        assert_eq!(h.act("upgrade"), Ok(())); // done, please reboot
        // a source stopped to answer meanwhile
        b.program("zypper", "echo \"RAN $*\"; case \"$*\" in *' refresh') exit 0 ;; esac; exit 106");
        assert_eq!(h.act("upgrade"), Err(ended::FAILED));
        let said = b.said();
        assert!(said.contains("RAN --non-interactive update --auto-agree-with-licenses\n") && said.ends_with(&format!("{SOME}\n")), "{said}");
        assert_eq!(h.act("preview-upgrade"), Err(ended::PARTLY));
        let (b, mut h) = with(Pm::Apt);
        b.program("apt-get", "echo \"RAN $*\"; case \"$*\" in *' update') exit 100 ;; esac");
        assert_eq!(h.act("upgrade"), Err(ended::FAILED)); // the others are installed
        let said = b.said();
        assert!(said.contains("RAN -y -o Dpkg") && said.ends_with("Some package sources couldn't be read (see above), so updates may be missing.\n"));
        let (b, mut h) = with(Pm::Pacman);
        b.program("pacman", "[ \"$1\" = -Syuw ] || exit 3"); // its own 3 is no answer of ours
        assert_eq!(h.act("upgrade"), Err(ended::FAILED));
    }

    #[test]
    fn a_download_can_be_stopped() {
        // the user, the app that is gone, and the end of the PC
        for how in 0..3 {
            for pm in [Pm::Dnf, Pm::Pacman] {
                let (b, mut h) = with(pm);
                // pacman gets INT, alone. The others get TERM, with what they have started
                let script = "[ \"$1\" = --version ] && exit; echo \"RAN $1\"; trap 'echo INT; exit 1' INT; trap 'echo TERM; exit 1' TERM; /bin/sleep 30 & wait";
                b.program(if pm == Pm::Dnf { "dnf" } else { "pacman" }, script);
                let begun = Instant::now();
                match how {
                    0 => b.says("cancel"),
                    1 => b.leaves(),
                    _ => {
                        let ending = b.ending();
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_millis(400));
                            ending.store(true, std::sync::atomic::Ordering::SeqCst);
                        });
                    }
                }
                assert_eq!(h.act("upgrade"), Err(ended::STOPPED));
                let said = b.said();
                assert_eq!(said.contains("pacman may know the newer versions already"), pm == Pm::Pacman, "{said}");
                assert!(said.contains("The download was cancelled. Nothing was installed.") && said.matches("RAN").count() <= 1, "{said}");
                if how == 2 {
                    assert!(said.contains(if pm == Pm::Dnf { "TERM" } else { "INT" }), "{said}");
                }
                assert!(begun.elapsed().as_secs() < 5);
            }
        }
    }

    #[test]
    fn an_installation_cannot_be_stopped() {
        let (b, mut h) = with(Pm::Pacman);
        b.program("pacman", "[ \"$1\" = -Syuw ] || { /bin/sleep 0.6; echo installed; }");
        let ending = b.ending();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            ending.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        assert_eq!(h.act("upgrade"), Ok(()));
        assert!(b.said().ends_with("installed\n"));
    }

    #[test]
    fn a_dry_run_and_nothing_else() {
        for (id, verb) in [("opensuse-tumbleweed", "dup"), ("opensuse-leap", "update")] {
            let (b, mut h) = with(Pm::Zypper);
            b.pc.put("/etc/os-release", format!("ID=\"{id}\"\n"));
            b.tells(&["zypper"]);
            assert_eq!(h.act("preview-upgrade"), Ok(()));
            assert_eq!(
                b.said(),
                format!("RAN zypper --non-interactive --no-refresh --xmlout {verb} --auto-agree-with-licenses --dry-run --details\n")
            );
        }
        assert_eq!(with(Pm::Dnf).1.act("preview-upgrade"), Err(ended::MISSING));
    }

    #[test]
    fn a_prepared_update_keeps_its_packages() {
        for (pm, ran) in [
            (Pm::Apt, "apt-get clean"),
            (Pm::Dnf, "dnf clean all"),
            (Pm::Zypper, "zypper --non-interactive clean"),
            (Pm::Pacman, "pacman -Sc --noconfirm"),
        ] {
            let (b, mut h) = with(pm);
            b.tells(&["apt-get", "dnf", "zypper", "pacman"]);
            b.link("/system-update", "/nowhere");
            assert_eq!(h.act("clean"), Err(ended::HELD));
            let said = b.said();
            assert!(said.contains("next restart") && !said.contains("RAN"));
            std::fs::remove_file(b.pc.path("/system-update")).unwrap();
            assert_eq!(h.act("clean"), Ok(()));
            assert!(b.said().starts_with(&format!("RAN {ran}\n")));
        }
        let (b, mut h) = with(Pm::Pacman);
        b.tells(&["pacman", "paccache"]);
        assert_eq!((h.act("clean"), b.said()), (Ok(()), "RAN paccache -rk2\n".into()));
        assert_eq!(with(Pm::None).1.act("clean"), Err(ended::MISSING));
    }

    #[test]
    fn a_programs_own_3_is_a_failure() {
        let (b, mut h) = with(Pm::Dnf);
        b.program("dnf", "exit 3");
        assert_eq!(h.act("clean"), Err(ended::FAILED));
    }

    #[test]
    fn a_cache_on_the_never_touch_list_stays() {
        for (pm, kept) in
            [(Pm::Dnf, "f/big/dnf"), (Pm::Apt, "f/big/apt"), (Pm::Pacman, "f/big/pacman/x"), (Pm::Zypper, "f/big/zypp"), (Pm::Dnf, "f/var/cache/apt")]
        {
            let (b, mut h) = with(pm);
            b.tells(&["dnf", "apt-get", "zypper", "pacman"]);
            b.program("apt-config", "echo \"$1='/big/apt/'\" | { read -r x; echo \"d='/big/apt/'\"; }");
            b.program("pacman-conf", "echo /var/cache/pacman/pkg/; echo /big/pacman/");
            b.pc.put("/etc/dnf/dnf.conf", "[main]\n system_cachedir = /big/dnf/$releasever\n");
            b.pc.put("/etc/zypp/zypp.conf", "# cachedir = /x\npackagesdir=/big/zypp\n");
            h.never = Never::read(&words(&[kept]));
            assert_eq!(h.act("clean"), Err(ended::KEPT), "{kept}");
            assert!(!b.said().contains("RAN"));
            h.never = None;
            assert_eq!(h.act("clean"), Err(ended::KEPT));
        }
    }
}
