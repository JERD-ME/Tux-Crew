// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Old kernels and packages that nothing needs any more: listed first, and then removed only if nothing new is on the list.

use crew_base::ended;
use crew_base::system::{self, Pm};

use crate::helper::{CHANGED, Helper, List, Step};
use crate::run::{How, Said};

/// One row of the list of what a package manager would remove.
#[derive(Debug, Clone, PartialEq)]
pub struct Package {
    /// With rpm this is the whole name with its version, and with apt there can be an architecture behind it: "libfoo:i386".
    pub name: String,
    /// What the user gets to see behind it: the size with dnf, else the version.
    pub more: String,
}

impl Package {
    pub fn new(name: impl Into<String>, more: impl Into<String>) -> Package {
        Package { name: name.into(), more: more.into() }
    }

    pub fn line(&self) -> String {
        format!("{}  {}", self.name, self.more)
    }

    /// Without the architecture that apt can add.
    pub fn known(&self) -> &str {
        self.name.split(':').next().unwrap_or_default()
    }

    /// The name alone.
    pub fn bare(&self, pm: Pm) -> &str {
        let name = self.known();
        match pm {
            Pm::Dnf => name.rsplitn(3, '-').nth(2).unwrap_or(name),
            _ => name,
        }
    }

    /// Names go to programs, so one that looks like an option or a path was misread.
    pub fn is_sound(&self) -> bool {
        let plain = self.name.bytes().all(|b| b.is_ascii_graphic() && b != b'/');
        plain && self.name.starts_with(|c: char| c.is_ascii_alphanumeric()) && !self.name.ends_with(':')
    }
}

/// None as soon as one of them can't be a package.
pub fn sound(list: Vec<Package>) -> Option<Vec<Package>> {
    list.iter().all(Package::is_sound).then_some(list)
}

/// The names that weren't on the list that the user has seen, as sentences. Fails when there are some.
pub fn nothing_new<'a>(h: &Helper, shown: &[&str], now: impl Iterator<Item = &'a str>, again: &str) -> Step {
    let mut new: Vec<&str> = now.filter(|name| !shown.contains(name)).collect();
    if new.is_empty() {
        return Ok(());
    }
    new.sort_unstable();
    new.dedup();
    h.say("Stopped: the list changed since you approved it. New on the list:");
    h.out.lines(new);
    h.end(CHANGED, format!("Nothing was removed. {again} to see the new list."))
}

/// The table that dnf prints before it asks. None: it has a row that can't be read.
fn dnf_table(text: &str) -> Option<Vec<Package>> {
    let (mut list, mut on, mut held) = (Vec::new(), false, None);
    for line in text.lines() {
        if line.starts_with("Transaction Summary") {
            on = false;
        } else if line.starts_with(|c: char| c.is_ascii_uppercase()) && line.ends_with(':') {
            on = line.starts_with("Removing");
        } else if on {
            let mut words: Vec<&str> = line.split_whitespace().collect();
            match words[..] {
                [] => continue,
                [name] => {
                    held = Some(name); // dnf 4 puts the rest of the row on the next line when the name is long
                    continue;
                }
                _ => words.splice(..0, held.take()),
            };
            let [name, arch, version, rest @ ..] = &words[..] else { return None };
            let is_number = |word: &str| word.starts_with(|c: char| c.is_ascii_digit());
            let size = match rest {
                [.., size] if is_number(size) => format!("{size} B"), // dnf 4 gives no unit for something tiny
                [.., size, unit] if is_number(size) => format!("{size} {unit}"),
                _ => return None,
            };
            let version = version.split_once(':').map_or(*version, |(_, version)| version);
            list.push(Package::new(format!("{name}-{version}.{arch}"), size));
        }
    }
    if held.is_some() { None } else { sound(list) }
}

/// What apt says in a trial run.
pub fn apt_table(text: &str) -> Option<Vec<Package>> {
    let row = |line: &str| {
        let mut words = line.split_whitespace();
        let (what, name, version) = (words.next()?, words.next()?, words.next().unwrap_or_default());
        matches!(what, "Remv" | "Purg").then(|| Package::new(name, version.replace(['[', ']'], "")))
    };
    sound(text.lines().filter_map(row).collect())
}

/// Rows of a name and a version.
pub fn table(text: &str) -> Option<Vec<Package>> {
    let row = |line: &str| {
        let mut words = line.split_whitespace();
        Some(Package::new(words.next()?, words.next().unwrap_or_default()))
    };
    sound(text.lines().filter_map(row).collect())
}

/// What stands behind the letters of `${db:Status-Abbrev}`, if that package is on the disk: "ii ", or "hi " for one on hold, and "iW " or "iU " for
/// one that isn't done yet. The second letter counts, and with "n" and "c" there is nothing of it, or only its settings.
pub fn on_the_disk(line: &str) -> Option<&str> {
    let state = line.chars().nth(1).filter(|state| state.is_ascii_alphabetic() && !['n', 'c'].contains(state));
    state.and_then(|_| line.get(3..)).map(str::trim)
}

/// What a program said, for the user, when it didn't answer the question.
pub fn trouble(said: &Said) -> Vec<u8> {
    [&said.out[..], &said.errors].concat()
}

/// pacman goes on when a file of its own can't be read, and then takes what that package needs for unneeded.
pub fn is_whole(said: &Said) -> bool {
    !String::from_utf8_lossy(&said.errors).lines().any(|line| line.starts_with("error:"))
}

impl Helper {
    /// What a command of dnf would remove. The error is what dnf says.
    pub fn dnf_removals(&self, words: &[&str]) -> Result<Vec<Package>, Vec<u8>> {
        let said = self.ask_how(&[&["dnf"], words, &["--assumeno"]].concat(), How { join: true, wide: true, ..How::default() });
        let text = said.text();
        if said.silent() {
            return Err(trouble(&said));
        }
        if text.lines().any(|l| l.starts_with("Removing")) {
            return dnf_table(&text).ok_or_else(|| trouble(&said));
        }
        if text.to_lowercase().contains("nothing to do") { Ok(vec![]) } else { Err(trouble(&said)) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Kernels,
    Unneeded,
}

impl Kind {
    fn key(self) -> &'static str {
        match self {
            Kind::Kernels => "kernels",
            Kind::Unneeded => "unneeded",
        }
    }
}

/// What would go, and the command that does it.
struct Plan {
    list: Vec<Package>,
    cmd: Vec<String>,
}

fn plan(cmd: &[&str], more: &[String], list: Vec<Package>) -> Plan {
    Plan { list, cmd: cmd.iter().map(|w| w.to_string()).chain(more.iter().cloned()).collect() }
}

/// What dnf has to be told to remove so that two kernels stay.
fn old_kernels(h: &Helper) -> Result<Vec<String>, Vec<u8>> {
    if h.dnf5() {
        return Ok(["--oldinstallonly", "--setopt=installonly_limit=2"].map(String::from).into());
    }
    // dnf 4 ignores the limit here and would keep only one, so name the packages. Never those of the running kernel
    let said = h.ask(&["dnf", "-q", "repoquery", "--installonly", "--latest-limit=-2", "--qf", "%{name}-%{version}-%{release}.%{arch}"]);
    if !said.worked() {
        return Err(trouble(&said));
    }
    let running = system::kernel(&h.pc);
    let running = format!("-{}", running.split_once('+').map_or(running.as_str(), |(version, _)| version)); // "+64k" isn't in the name
    let names = said.lines().into_iter().map(|l| l.trim().to_string()).filter(|name| !name.ends_with(&running));
    let list = sound(names.map(|name| Package::new(name, "")).collect()).ok_or_else(|| trouble(&said))?;
    Ok(list.into_iter().map(|p| p.name).collect())
}

fn plan_for(h: &Helper, kind: Kind) -> Result<Option<Plan>, Vec<u8>> {
    let nothing = || plan(&[], &[], vec![]);
    Ok(Some(match (kind, h.pm) {
        (Kind::Kernels, Pm::Dnf) => {
            let old = old_kernels(h)?;
            if old.is_empty() {
                return Ok(Some(nothing()));
            }
            let words: Vec<&str> = ["remove"].into_iter().chain(old.iter().map(String::as_str)).collect();
            plan(&["dnf", "-y", "remove"], &old, h.dnf_removals(&words)?)
        }
        (Kind::Unneeded, Pm::Dnf) => plan(&["dnf", "-y", "autoremove"], &[], h.dnf_removals(&["autoremove"])?),
        (Kind::Unneeded, Pm::Apt) => {
            let said = h.ask_how(&["apt-get", "-s", "autoremove"], How { join: true, ..How::default() });
            let list = if said.worked() { apt_table(&said.text()) } else { None };
            plan(&["apt-get", "-y", "autoremove"], &[], list.ok_or_else(|| trouble(&said))?)
        }
        (Kind::Unneeded, Pm::Pacman) => {
            let said = h.ask(&["pacman", "-Qdtq"]); // fails when there are none
            let orphans = if said.silent() || !is_whole(&said) { None } else { table(&said.text()) };
            let orphans: Vec<String> = orphans.ok_or_else(|| trouble(&said))?.into_iter().map(|p| p.name).collect();
            if orphans.is_empty() {
                return Ok(Some(nothing()));
            }
            let mut cmd = vec!["pacman", "-Rs", "--print", "--print-format", "%n  %v", "--"];
            cmd.extend(orphans.iter().map(String::as_str));
            let said = h.ask(&cmd);
            let list = if said.worked() && is_whole(&said) { table(&said.text()) } else { None };
            let list = list.ok_or_else(|| match trouble(&said) {
                text if String::from_utf8_lossy(&text).contains("HoldPkg") => {
                    b"The list has a package that pacman protects (HoldPkg), so nothing can be removed this way.".to_vec()
                }
                text => text,
            })?;
            plan(&["pacman", "-Rs", "--noconfirm", "--"], &orphans, list)
        }
        _ => return Ok(None),
    }))
}

/// What would go right now, if all of it may go. Says why not, and what the package manager says when it can't tell.
fn checked_plan(h: &Helper, kind: Kind) -> Result<Plan, i32> {
    h.known_list()?;
    let plan = match plan_for(h, kind) {
        Ok(Some(plan)) => plan,
        Ok(None) => return h.unsupported(),
        Err(text) => return h.end(ended::FAILED, String::from_utf8_lossy(&text).trim_end()),
    };
    let fine = h.spare_packages(&plan.list).and_then(|()| h.spare_the_pc(kind, &plan.list));
    if let Err(code) = fine {
        if h.unwatched {
            h.say("It was going to remove:"); // nobody sees such a run, so this must be in its log
            h.out.lines(plan.list.iter().map(Package::line));
        }
        return Err(code);
    }
    Ok(plan)
}

pub fn preview(h: &mut Helper, kind: Kind) -> Step {
    h.shown.take(kind.key());
    let plan = checked_plan(h, kind)?;
    h.out.lines(plan.list.iter().map(Package::line));
    h.shown.put(kind.key(), List::Packages { list: plan.list, more: vec![] });
    Ok(())
}

pub fn remove(h: &mut Helper, kind: Kind) -> Step {
    let List::Packages { list: shown, .. } = h.approved(kind.key())? else { return Err(CHANGED) };
    let plan = checked_plan(h, kind)?;
    if plan.list.is_empty() {
        h.say("Nothing to remove.");
        return Ok(());
    }
    let shown: Vec<&str> = shown.iter().map(|p| p.name.as_str()).collect();
    nothing_new(h, &shown, plan.list.iter().map(|p| p.name.as_str()), "Apply again")?;
    h.step(&plan.cmd.iter().map(String::as_str).collect::<Vec<_>>())
}

/// For scheduled runs, where nobody sees the list. All of it is in the log, and anything out of the ordinary waits for a person.
pub fn remove_alone(h: &mut Helper, kind: Kind) -> Step {
    h.alone()?;
    let list = checked_plan(h, kind)?.list;
    if list.is_empty() {
        h.say("Nothing to remove.");
        return Ok(());
    }
    let lines: Vec<String> = list.iter().map(Package::line).collect();
    if let Some(why) = h.too_risky(&list) {
        h.say(format!("Needs you: nothing was removed, because {why}. Look at the list on the Check-up page and decide there."));
        h.say("It was going to remove:");
        h.out.lines(lines);
        return Err(ended::HELD);
    }
    h.say("Removing:");
    h.out.lines(lines);
    h.shown.put(kind.key(), List::Packages { list, more: vec![] });
    remove(h, kind)
}

pub fn preview_kernels(h: &mut Helper, _: &[&str]) -> Step {
    h.alone()?;
    preview(h, Kind::Kernels)
}
pub fn preview_unneeded(h: &mut Helper, _: &[&str]) -> Step {
    h.alone()?;
    preview(h, Kind::Unneeded)
}
pub fn kernels(h: &mut Helper, _: &[&str]) -> Step {
    h.alone()?;
    remove(h, Kind::Kernels)
}
pub fn unneeded(h: &mut Helper, _: &[&str]) -> Step {
    h.alone()?;
    remove(h, Kind::Unneeded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::Never;
    use crate::testing::{Bench, words};

    /// A PC on which nothing needs these packages any more. owned: the package of the program that starts the PC.
    fn pc(pm: Pm, want: &str, owned: &str) -> (Bench, Helper) {
        let b = Bench::new();
        match pm {
            Pm::Apt => b.program(
                "apt-get",
                &format!("case \"$*\" in '-s autoremove') for p in {want}; do echo \"Remv $p [1.0] [x:amd64 ]\"; done ;; *) echo \"REALLY RAN $*\" ;; esac"),
            ),
            Pm::Dnf => b.program(
                "dnf",
                &format!(
                    "case \"$*\" in --version) echo dnf5 version 5.2 ;; *--assumeno*) echo Removing:; for p in {want}; do echo \" $p x86_64 0:1.0-1 fedora 1 M\"; done; \
                     echo; echo 'Transaction Summary:'; echo ' Removing: 3 packages'; exit 1 ;; *) echo \"REALLY RAN $*\" ;; esac"
                ),
            ),
            _ => b.program(
                "pacman",
                &format!(
                    "case \"$1 $2\" in '-Qdtq '*) printf '%s\\n' {want} ;; '-Rs --print') for p in {want}; do echo \"$p  1.0-1\"; done ;; \
                     -Q*) printf '%s\\n' {owned} ;; *) echo \"REALLY RAN $*\" ;; esac"
                ),
            ),
        }
        b.pc.put("/usr/sbin/init", "");
        b.program("rpm", &format!("case \"$1\" in -qf) printf '%s\\n' {owned} ;; esac"));
        b.program("dpkg-query", &format!("case \"$1\" in -S) echo '{owned}: /usr/sbin/init' ;; esac"));
        let mut h = b.helper();
        h.pm = pm;
        (b, h)
    }

    fn go(pm: Pm, want: &str, owned: &str) -> (Step, String) {
        let (b, mut h) = pc(pm, want, owned);
        (h.act("preview-unneeded").and_then(|()| h.act("unneeded")), b.said())
    }

    #[test]
    fn what_the_pc_needs_stays() {
        for (pm, name) in [
            (Pm::Apt, "network-manager"),
            (Pm::Apt, "gnome-shell"),
            (Pm::Apt, "grub-efi-amd64"),
            (Pm::Dnf, "NetworkManager"),
            (Pm::Dnf, "plasma-workspace"),
            (Pm::Pacman, "networkmanager"),
            (Pm::Pacman, "sddm"),
            (Pm::Pacman, "mkinitcpio"),
            (Pm::Apt, "sudo"),
            (Pm::Apt, "nvidia-driver-580"),
        ] {
            let (b, mut h) = pc(pm, &format!("libfoo {name} libbar"), "nothing");
            assert_eq!(h.act("preview-unneeded"), Err(ended::HELD), "{name}");
            let said = b.said();
            assert!(said.starts_with("Needs you: nothing is removed, because the package manager would also remove what this PC needs"), "{said}");
            assert!(said.contains(name) && !said.contains("libfoo") && !said.contains("It was going to"), "{said}");
            assert_eq!(h.act("unneeded"), Err(CHANGED));
            assert_eq!(b.said(), "Refused: this list was not shown first.\n");
        }
    }

    #[test]
    fn a_kernel_or_desktop_nobody_knows_by_name() {
        for (pm, name, owned) in [
            (Pm::Pacman, "linux-somebody", "linux-somebody"),
            (Pm::Apt, "odd-shell", "odd-shell"),
            (Pm::Dnf, "odd-session", "odd-session-1.0-1.x86_64"),
        ] {
            let (end, said) = go(pm, &format!("libfoo {name}"), owned);
            assert!(end.is_err() && said.contains("Needs you") && !said.contains("REALLY RAN"), "{said}");
        }
    }

    #[test]
    fn ordinary_leftovers_go() {
        for (pm, want, ran) in [
            (
                Pm::Apt,
                "libfoo libpython3.11 linux-headers-6.8.0-40 linux-image-6.8.0-40-generic libnvidia-gl-575 nvidia-firmware-575-575.64 mesa-vulkan-drivers",
                "-y autoremove",
            ),
            (Pm::Dnf, "libfoo python3.11 mesa-libGLU kernel-devel", "-y autoremove"),
            (Pm::Pacman, "libfoo linux-headers dkms python-build", "-Rs --noconfirm -- libfoo linux-headers dkms python-build"),
        ] {
            let (end, said) = go(pm, want, "nothing");
            assert_eq!(end, Ok(()), "{said}");
            assert!(said.ends_with(&format!("REALLY RAN {ran}\n")), "{said}");
        }
        assert!(go(Pm::Dnf, "libfoo", "nothing").1.starts_with("libfoo-1.0-1.x86_64  1 M\n"));
        assert_eq!(go(Pm::Apt, "", "nothing"), (Ok(()), "Nothing to remove.\n".into()));
        assert_eq!(go(Pm::Zypper, "", "nothing").0, Err(ended::MISSING));
    }

    #[test]
    fn it_says_how_to_keep_them() {
        for (pm, command) in
            [(Pm::Apt, "sudo apt-mark manual sudo\n"), (Pm::Dnf, "sudo dnf mark user sudo\n"), (Pm::Pacman, "sudo pacman -D --asexplicit sudo\n")]
        {
            let said = go(pm, "sudo", "nothing").1;
            assert!(said.contains(command), "{said}");
        }
    }

    #[test]
    fn a_list_that_changed_is_shown_again() {
        let (b, mut h) = pc(Pm::Apt, "libfoo libbar", "nothing");
        assert_eq!(h.act("preview-unneeded"), Ok(()));
        let more = "for p in libfoo libnew; do echo \"Remv $p [1.0]\"; done; echo REALLY RAN >&2";
        b.program("apt-get", &format!("[ \"$1\" = -s ] && {{ {}; }}", more.replace("; echo REALLY RAN >&2", "")));
        b.said();
        assert_eq!(h.act("unneeded"), Err(CHANGED));
        assert_eq!(
            b.said(),
            "Stopped: the list changed since you approved it. New on the list:\nlibnew\nNothing was removed. Apply again to see the new list.\n"
        );
        assert_eq!(h.act("unneeded"), Err(CHANGED)); // one approval is good for one removal
        assert_eq!(b.said(), "Refused: this list was not shown first.\n");
    }

    #[test]
    fn old_kernels_go_but_never_the_running_one() {
        let go = |running: &str, kernels: &str| {
            let (b, mut h) = pc(Pm::Dnf, "kernel kernel-core kernel-modules", "nothing");
            b.pc.put("/proc/sys/kernel/osrelease", running);
            b.program("rpm", &format!("case \"$1\" in -qa) printf '%s\\n' {kernels} ;; esac"));
            let first = h.act("preview-kernels");
            (first, h.act("kernels"), b.said())
        };
        let three = "kernel-core-1.0-1.x86_64 kernel-core-2.0-1.x86_64 kernel-core-3.0-1.x86_64";
        let (first, then, said) = go("3.0-1.x86_64", three);
        assert_eq!((first, then), (Ok(()), Ok(())), "{said}");
        assert!(said.ends_with("REALLY RAN -y remove --oldinstallonly --setopt=installonly_limit=2\n"), "{said}");
        let (first, _, said) = go("1.0-1.x86_64", three);
        assert_eq!(first, Err(ended::HELD));
        assert!(said.contains("because the list has the kernel that is running now. Restart the PC, and look again.\n"), "{said}");
        assert!(!said.contains("To keep them") && !said.contains("REALLY RAN"));
        let (first, _, said) = go("3.0-1.x86_64", "kernel-core-1.0-1.x86_64 kernel-core-3.0-1.x86_64");
        assert_eq!(first, Err(ended::HELD));
        assert!(said.contains("nothing to fall back on") && !said.contains("REALLY RAN"), "{said}");
        assert_eq!(Bench::new().helper().act("preview-kernels"), Err(ended::MISSING));
    }

    #[test]
    fn old_kernels_with_dnf_4() {
        let (b, mut h) = pc(Pm::Dnf, "", "nothing");
        b.pc.put("/proc/sys/kernel/osrelease", "1.0-1.x86_64");
        let dnf = |query: &str| {
            format!(
                "case \"$*\" in --version) echo 4.14 ;; '-q repoquery --installonly --latest-limit=-2 '*) {query} ;; *--assumeno*) echo Removing:; \
                 echo ' kernel-core x86_64 2.0-1 @updates 70 M'; echo 'Transaction Summary'; exit 1 ;; *) echo \"REALLY RAN $*\" ;; esac"
            )
        };
        b.program("rpm", "case \"$1\" in -qa) for n in 1 2 3 4; do echo kernel-core-$n.0-1.x86_64; done ;; esac");
        b.program("dnf", &dnf("echo kernel-core-1.0-1.x86_64; echo kernel-core-2.0-1.x86_64"));
        assert_eq!((h.act("preview-kernels"), h.act("kernels")), (Ok(()), Ok(())));
        assert_eq!(b.said(), "kernel-core-2.0-1.x86_64  70 M\nREALLY RAN -y remove kernel-core-2.0-1.x86_64\n");
        b.program("dnf", &dnf("echo kernel-core-1.0-1.x86_64")); // the running one is the only old one
        assert_eq!((h.act("preview-kernels"), h.act("kernels"), b.said()), (Ok(()), Ok(()), "Nothing to remove.\n".into()));
        // a kernel of its own, such as that with large pages on ARM, says so at the end of its version
        b.pc.put("/proc/sys/kernel/osrelease", "1.0-1.aarch64+64k");
        b.program("dnf", &dnf("echo kernel-64k-core-1.0-1.aarch64"));
        assert_eq!((h.act("preview-kernels"), h.act("kernels"), b.said()), (Ok(()), Ok(()), "Nothing to remove.\n".into()));
        b.pc.put("/proc/sys/kernel/osrelease", "1.0-1.x86_64");
        b.program("dnf", &dnf("echo no network >&2; exit 1"));
        assert_eq!((h.act("preview-kernels"), b.said()), (Err(ended::FAILED), "no network\n".into()));
        b.program("dnf", &dnf("echo --installroot=/x"));
        assert_eq!(h.act("preview-kernels"), Err(ended::FAILED));
    }

    #[test]
    fn the_table_of_dnf() {
        let four = "Dependencies resolved.\n=====\n Package   Arch  Version  Repository  Size\n=====\nRemoving:\n foo  x86_64  2:1.0-1.fc45  @fedora  1.2 M\n \
                    a-very-long-name-that-goes-on\n      noarch  3-1  @updates  0  \nRemoving unused dependencies:\n bar  noarch  1-1  @fedora  10 k\n\nTransaction Summary\n=====\nRemove  3 Packages\n";
        let names = |text: &str| dnf_table(text).map(|l| l.iter().map(Package::line).collect::<Vec<_>>());
        assert_eq!(names(four).unwrap(), ["foo-1.0-1.fc45.x86_64  1.2 M", "a-very-long-name-that-goes-on-3-1.noarch  0 B", "bar-1-1.noarch  10 k"]);
        assert_eq!(names("Removing:\n foo x86_64 1-1 repo\n"), None); // a row that is cut off must not go unseen
        assert_eq!(names("Removing:\n foo\n"), None);
        assert_eq!(names("Removing:\n --x x86_64 1-1 repo 1 M\n"), None);
        assert_eq!(names("Upgrading:\n foo x86_64 1-1 repo 1 M\nRemoving:\n\n"), Some(vec![]));
    }

    #[test]
    fn what_the_package_manager_says_when_it_cannot_tell() {
        let (b, mut h) = pc(Pm::Dnf, "", "nothing");
        b.program("dnf", "echo 'Nothing to do.'; exit 0");
        assert_eq!((h.act("preview-unneeded"), b.said()), (Ok(()), String::new()));
        b.program("dnf", "echo 'Error: broken' >&2; exit 1");
        assert_eq!((h.act("preview-unneeded"), b.said()), (Err(ended::FAILED), "Error: broken\n".into()));
        h.limit = 0.3;
        b.program("dnf", "echo Removing:; echo ' foo x86_64 1-1 repo 1 M'; exec /bin/sleep 20"); // half a list is none
        assert_eq!(h.act("preview-unneeded"), Err(ended::FAILED));
        assert!(b.said().contains("gave no answer"));
        let (b, mut h) = pc(Pm::Pacman, "", "nothing");
        b.program("pacman", "case \"$1\" in -Qdtq) echo base ;; *) echo ':: base is designated as a HoldPkg.'; exit 1 ;; esac");
        assert_eq!(h.act("preview-unneeded"), Err(ended::FAILED));
        assert_eq!(b.said(), "The list has a package that pacman protects (HoldPkg), so nothing can be removed this way.\n");
    }

    /// When a file of pacman's own is damaged, it doesn't know any more what that package needs, and goes on.
    #[test]
    fn a_damaged_list_of_packages() {
        for (first, second) in [("-Qdtq", ""), ("-Rs", ""), ("-Qdtq", "exit 1")] {
            let (b, mut h) = pc(Pm::Pacman, "", "nothing");
            let error = "echo 'error: could not open file /var/lib/pacman/local/x-1/desc: No such file or directory' >&2";
            let end = if second.is_empty() { "echo 'libx  1-1'" } else { second };
            b.program("pacman", &format!("[ \"$1\" != {first} ] || {error}; {end}"));
            assert_eq!(h.act("preview-unneeded"), Err(ended::FAILED), "{first} {second}");
            assert!(b.said().contains("error: could not open file"));
        }
    }

    #[test]
    fn with_nobody_watching() {
        let many = |n: usize| (0..n).map(|n| format!("lib{n}")).collect::<Vec<_>>().join(" ");
        let run = |want: &str, never: Option<Never>| {
            let (b, mut h) = pc(Pm::Apt, want, "nothing");
            (h.unwatched, h.never) = (true, never);
            (remove_alone(&mut h, Kind::Unneeded), b.said())
        };
        let none = || Some(Never::default());
        let (end, said) = run(&many(40), none());
        assert!(end.is_ok() && said.starts_with("Removing:\nlib0  1.0\n") && said.contains("REALLY RAN -y autoremove"), "{said}");
        let (end, said) = run(&many(41), none());
        assert_eq!(end, Err(ended::HELD));
        assert!(said.starts_with("Needs you: nothing was removed, because the list is unusually long (41 packages). Look at the list on"), "{said}");
        assert!(!said.contains("REALLY RAN"));
        // whatever has stopped it, the list is in the log
        let list = "It was going to remove:\nlibfoo  1.0\nwpasupplicant  1.0\nlibbar  1.0\n";
        for (never, code) in [(none(), ended::HELD), (Never::read(&words(&["plibbar"])), ended::KEPT)] {
            let (end, said) = run("libfoo wpasupplicant libbar", never);
            assert_eq!(end, Err(code));
            assert!(said.contains(list) && !said.contains("REALLY RAN"), "{said}");
        }
        assert_eq!(run("libfoo", None).0, Err(ended::KEPT));
        assert_eq!(run("", none()), (Ok(()), "Nothing to remove.\n".into()));
        // too wide for a person who looks at the list, but not for this
        let (end, said) = run("libfoo linux-headers-6.8.0-40", none());
        assert_eq!(end, Err(ended::HELD));
        assert!(said.contains("it contains important parts of the system: linux-headers-6.8.0-40"), "{said}");
    }

    #[test]
    fn names_of_packages() {
        let names = |name: &str, pm| Package::new(name, "").bare(pm).to_string();
        assert_eq!(names("kernel-core-7.0.8-300.fc45.x86_64", Pm::Dnf), "kernel-core");
        assert_eq!((names("libfoo:i386", Pm::Apt), names("a-b-c", Pm::Pacman)), ("libfoo".into(), "a-b-c".into()));
        assert_eq!(sound(vec![Package::new("a", ""), Package::new("-a", "")]), None);
        assert_eq!(sound(vec![Package::new("../a", "")]), None);
    }
}
