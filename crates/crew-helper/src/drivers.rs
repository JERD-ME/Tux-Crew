// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Building again what belongs to a kernel: its boot image, and the modules of the NVIDIA driver.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;

use crew_base::ended;
use crew_base::system::{self, Pm};
use crew_base::text::Version;

use crate::delete::whole_folder;
use crate::helper::{Helper, Step};

const TREE: &str = "/var/lib/dkms";
/// How the names of our own copies begin, in /var/lib.
const COPY: &str = "dkms-old.";

/// Without a package manager that we know, the system is one image, or builds its boot image in a way of its own. With these two programs the boot
/// image is in a place that the usual tools don't write to.
fn builds_its_own(h: &Helper) -> bool {
    h.pm == Pm::None || h.have("sdbootutil") || h.have("limine-mkinitcpio")
}

pub fn boot_image(h: &mut Helper, _: &[&str]) -> Step {
    let ways: [&[&str]; 3] = [&["update-initramfs", "-u"], &["mkinitcpio", "-P"], &["dracut", "--force"]];
    match ways.iter().find(|cmd| h.have(cmd[0])) {
        Some(cmd) if !builds_its_own(h) => h.step(cmd),
        _ => h.unsupported(),
    }
}

/// A module, its version, and the kernel that it was built for.
struct Built {
    module: String,
    version: String,
    kernel: String,
}

/// These become parts of paths.
fn is_name(word: &str) -> bool {
    let fine = |b: u8| b.is_ascii_alphanumeric() || b"._+~-".contains(&b);
    word.bytes().all(fine) && word.starts_with(|c: char| c.is_ascii_alphanumeric())
}

impl Built {
    fn new(module: &str, version: &str, kernel: &str) -> Option<Built> {
        let [module, version, kernel] = [module, version, kernel].map(String::from);
        [&module, &version, &kernel].iter().all(|w| is_name(w)).then_some(Built { module, version, kernel })
    }

    fn folder(&self) -> String {
        format!("{TREE}/{}/{}", self.module, self.version)
    }

    /// dkms <what> for exactly this one.
    fn dkms<'a>(&'a self, what: &[&'a str]) -> Vec<&'a str> {
        [&["dkms"], what, &["-m", &self.module, "-v", &self.version, "-k", &self.kernel]].concat()
    }
}

/// The NVIDIA modules in "nvidia/580.1, 6.1.0, x86_64: installed" or, before dkms 3.0, "nvidia, 580.1, 6.1.0, x86_64: installed".
fn nvidia_modules(status: &str) -> BTreeSet<(String, String)> {
    let modules = status.lines().filter(|l| l.starts_with("nvidia")).filter_map(|line| {
        let (module, rest) = line.split_once(['/', ',', ' '])?;
        let version = rest.trim_start_matches(['/', ',', ' ']).split([',', ' ', ':', '/']).next()?;
        Some((module.to_string(), version.to_string()))
    });
    modules.collect()
}

impl Helper {
    fn copy(&self, from: &str, to: &str) -> bool {
        let [from, to] = [from, to].map(|p| self.pc.path(p).display().to_string());
        self.run(&["cp", "-a", "--", &from, &to])
    }

    /// Puts back the modules that `dkms_again` has kept in this folder. The copy only goes when they are in place, or not needed.
    fn dkms_back(&self, old: &str) -> Step {
        // written last. Without it, nothing was taken away yet
        let what = self.pc.read(format!("{old}/what")).unwrap_or_default();
        let words: Vec<&str> = what.split_whitespace().collect();
        let built = if let [module, version, kernel] = words[..] { Built::new(module, version, kernel) } else { None };
        if let Some(b) = built
            && self.pc.exists(format!("/lib/modules/{}", b.kernel)) // a kernel that is gone needs none
            && self.pc.exists(format!("/usr/src/{}-{}", b.module, b.version))
            && !self.ask(&b.dkms(&["status"])).text().contains("installed")
        {
            self.ask(&b.dkms(&["remove"])); // what is only half there
            if !self.pc.path(b.folder()).is_dir() {
                self.run(&["dkms", "add", "-m", &b.module, "-v", &b.version]);
            }
            let place = format!("{}/{}", b.folder(), b.kernel);
            if whole_folder(self, Path::new(&place)).is_err()
                || !self.copy(&format!("{old}/{}", b.kernel), &b.folder())
                || !self.run(&b.dkms(&["install", "--force"]))
            {
                let text = "Needs you: the driver from before couldn't be put back, so it is missing for";
                return self.end(ended::FAILED, format!("{text} {} now. It is kept in {old}, and the next try starts with it.", b.kernel));
            }
            self.say(format!("{} {} from before is in place again for {}.", b.module, b.version, b.kernel));
        }
        whole_folder(self, Path::new(old))
    }

    /// Keeps a copy of what is built now, and gives its folder.
    fn dkms_keep(&self, b: &Built) -> Result<String, i32> {
        let made = nix::unistd::mkdtemp(&self.pc.path(format!("/var/lib/{COPY}XXXXXX"))).map_err(|_| ended::FAILED)?;
        let old = self.pc.shown(&made).display().to_string();
        let sure = || {
            let folder = std::fs::File::open(&made)?;
            nix::unistd::syncfs(&folder)?;
            let mut what = std::fs::File::create_new(made.join("what"))?;
            writeln!(what, "{} {} {}", b.module, b.version, b.kernel)?;
            what.sync_all()
        };
        if self.copy(&format!("{}/{}", b.folder(), b.kernel), &old) && sure().is_ok() {
            return Ok(old);
        }
        let _ = whole_folder(self, Path::new(&old));
        self.end(ended::FAILED, "There is no room for a copy of the driver that is there now, so it wasn't touched.")
    }

    /// Builds NVIDIA's modules once more. "dkms autoinstall" only builds what isn't there, and dkms wants the old ones removed first, so they are
    /// kept aside and put back when the new ones can't be built.
    fn dkms_again(&self, kernel: &str) -> Step {
        self.spare(&[Path::new(TREE)])?;
        for old in self.pc.list("/var/lib") {
            // from a try that was cut off
            let name = old.file_name().unwrap_or_default().to_string_lossy();
            if name.starts_with(COPY) && !old.is_symlink() && old.is_dir() {
                self.dkms_back(&format!("/var/lib/{name}"))?;
            }
        }
        if !self.pc.exists(format!("/lib/modules/{kernel}/build")) {
            let text = format!("The kernel headers for {kernel} are missing, so nothing can be built for it. Install them first.");
            return self.end(ended::FAILED, text);
        }
        let mut end = Ok(());
        for (module, version) in nvidia_modules(&self.ask(&["dkms", "status"]).text()) {
            let Some(b) = Built::new(&module, &version, kernel) else { continue };
            if !self.pc.path(format!("{}/{kernel}", b.folder())).is_dir() {
                continue;
            }
            let old = self.dkms_keep(&b)?;
            if self.run(&b.dkms(&["remove"])) && self.run(&b.dkms(&["install"])) {
                end = whole_folder(self, Path::new(&old)).and(end);
            } else {
                self.say(format!("{module} {version} couldn't be built for {kernel}."));
                end = Err(ended::FAILED);
                self.dkms_back(&old)?;
            }
        }
        self.step(&["dkms", "autoinstall", "-k", kernel]).and(end) // what wasn't there yet
    }

    /// The running kernel, and the newest one: after an update that is the one that needs the driver.
    pub fn kernels_in_use(&self) -> Vec<String> {
        let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let all = ["/usr/lib/modules", "/lib/modules"].iter().flat_map(|top| self.pc.list(top));
        let newest = all.filter(|p| p.join("modules.dep").exists()).map(|p| name(&p)).max_by_key(|v| Version::of(v));
        let mut kernels = vec![system::kernel(&self.pc)];
        kernels.extend(newest.filter(|newest| *newest != kernels[0]));
        kernels.retain(|k| is_name(k) && self.pc.path(format!("/lib/modules/{k}")).is_dir());
        kernels
    }
}

pub fn nvidia(h: &mut Helper, _: &[&str]) -> Step {
    if builds_its_own(h) {
        return h.unsupported();
    }
    let akmods = h.have("akmods");
    let mut end = Ok(());
    for kernel in h.kernels_in_use() {
        h.say(format!("Rebuilding the NVIDIA modules for kernel {kernel}"));
        let done = if akmods {
            h.step(&["akmods", "--force", "--rebuild", "--kernels", &kernel]).and_then(|()| h.step(&["dracut", "--force", "--kver", &kernel]))
        } else if h.have("dkms") {
            h.dkms_again(&kernel)
        } else {
            return h.unsupported();
        };
        end = done.and(end);
    }
    if !akmods && h.have("dkms") { boot_image(h, &[]).and(end) } else { end }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::Never;
    use crate::testing::{Bench, words};

    const NOW: &str = "7.1.2-300.fc45.x86_64";

    #[test]
    fn boot_image_and_driver_are_not_rebuilt() {
        let tools = ["dracut", "dkms", "akmods", "update-initramfs", "mkinitcpio"];
        let b = Bench::new();
        b.tells(&tools);
        b.pc.put(&format!("/lib/modules/{NOW}/modules.dep"), "");
        let mut h = b.helper();
        assert_eq!((h.act("boot-image"), h.act("nvidia")), (Err(ended::MISSING), Err(ended::MISSING)));
        assert!(!b.said().contains("RAN"));
        h.pm = Pm::Apt;
        assert_eq!((h.act("boot-image"), b.said()), (Ok(()), "RAN update-initramfs -u\n".into()));
        for own in ["sdbootutil", "limine-mkinitcpio"] {
            let b = Bench::new();
            b.tells(&tools);
            b.tells(&[own]);
            let mut h = b.helper();
            h.pm = Pm::Pacman;
            assert_eq!((h.act("boot-image"), h.act("nvidia")), (Err(ended::MISSING), Err(ended::MISSING)));
            assert!(!b.said().contains("RAN"));
        }
    }

    #[test]
    fn with_akmods() {
        let b = Bench::new();
        b.tells(&["akmods", "dracut", "dkms"]);
        for kernel in [NOW, "7.1.10-300.fc45.x86_64", "7.1.9-300.fc45.x86_64"] {
            b.pc.put(&format!("/lib/modules/{kernel}/modules.dep"), "");
        }
        b.pc.put("/lib/modules/9.9.9-removed/extra/left", "");
        let mut h = b.helper();
        h.pm = Pm::Dnf;
        assert_eq!(h.act("nvidia"), Ok(()));
        let one = |k: &str| {
            format!("Rebuilding the NVIDIA modules for kernel {k}\nRAN akmods --force --rebuild --kernels {k}\nRAN dracut --force --kver {k}\n")
        };
        assert_eq!(b.said(), one(NOW) + &one("7.1.10-300.fc45.x86_64"));
        b.program("akmods", "exit 1");
        assert_eq!(h.act("nvidia"), Err(ended::FAILED));
        assert!(!b.said().contains("dracut"));
    }

    #[test]
    fn what_dkms_says() {
        let old = "nvidia, 580.1, 6.1.0, x86_64: installed\nnvidia-current/550.2: added\nvirtualbox/7, 6.1.0, x86_64: installed\n";
        let set = |list: &[(&str, &str)]| list.iter().map(|(m, v)| (m.to_string(), v.to_string())).collect::<BTreeSet<_>>();
        assert_eq!(nvidia_modules(old), set(&[("nvidia", "580.1"), ("nvidia-current", "550.2")]));
        assert_eq!(nvidia_modules("nvidia/580.1, 6.1.0, x86_64: installed\nnvidia/580.1, 6.2.0, x86_64: installed\n"), set(&[("nvidia", "580.1")]));
        assert!(
            Built::new("nvidia", "..", NOW).is_none() && Built::new("nvidia", "1/../../x", NOW).is_none() && Built::new("nvidia", "", NOW).is_none()
        );
    }

    /// A PC with dkms, and the driver built for the running kernel. fails: from which "install" on it fails, and how often.
    fn pc(from: u32, times: u32) -> (Bench, Helper) {
        let b = Bench::new();
        let root = b.pc.path("/").display().to_string();
        let tree = format!("{root}/var/lib/dkms/nvidia/580.1");
        b.program("cp", "exec /bin/cp \"$@\"");
        b.program(
            "dkms",
            &format!(
                "case \"$1\" in
                   status) [ ! -e {root}/on ] && state=built || state=installed
                     [ ! -e {tree}/{NOW}/ok ] || echo \"nvidia/580.1, {NOW}, x86_64: $state\" ;;
                   remove) echo \"RAN $*\"; [ -d {tree}/{NOW} ] || exit 3; /bin/rm -rf {tree} {root}/on ;;
                   add) echo \"RAN $*\"; /bin/mkdir -p {tree} ;;
                   install) n=$(/bin/cat {root}/count 2>/dev/null || echo 0); n=$((n+1)); echo $n >{root}/count; echo \"RAN $*\"
                     [ $n -lt {from} ] || [ $n -ge {} ] || {{ /bin/mkdir -p {tree}/{NOW}/build; exit 10; }}
                     /bin/mkdir -p {tree}/{NOW}; [ -e {tree}/{NOW}/ok ] || echo new >{tree}/{NOW}/ok; : >{root}/on ;;
                   *) echo \"RAN $*\" ;;
                 esac",
                from + times
            ),
        );
        b.tells(&["dracut"]);
        b.pc.put(&format!("/var/lib/dkms/nvidia/580.1/{NOW}/ok"), "old\n");
        b.pc.put(&format!("/lib/modules/{NOW}/modules.dep"), "");
        b.pc.put(&format!("/lib/modules/{NOW}/build/Makefile"), "");
        b.pc.put("/usr/src/nvidia-580.1/dkms.conf", "");
        b.pc.put("/on", "");
        let mut h = b.helper();
        h.pm = Pm::Dnf;
        (b, h)
    }

    fn built(b: &Bench) -> String {
        b.pc.word(format!("/var/lib/dkms/nvidia/580.1/{NOW}/ok"))
    }

    fn copies(b: &Bench) -> Vec<String> {
        let names = b.pc.list("/var/lib").into_iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned());
        names.filter(|n| n.starts_with(COPY)).collect()
    }

    #[test]
    fn modules_are_built_again() {
        let (b, mut h) = pc(0, 0);
        assert_eq!(h.act("nvidia"), Ok(()));
        let one = format!("-m nvidia -v 580.1 -k {NOW}");
        let said = b.said();
        assert_eq!(
            said,
            format!(
                "Rebuilding the NVIDIA modules for kernel {NOW}\nRAN remove {one}\nRAN install {one}\nRAN autoinstall -k {NOW}\nRAN dracut --force\n"
            )
        );
        assert_eq!((built(&b), copies(&b)), ("new".into(), vec![]));
    }

    #[test]
    fn the_driver_from_before_comes_back() {
        let (b, mut h) = pc(1, 1);
        assert_eq!(h.act("nvidia"), Err(ended::FAILED));
        let said = b.said();
        assert!(
            said.contains(&format!("nvidia 580.1 couldn't be built for {NOW}.\n")) && said.contains("nvidia 580.1 from before is in place again"),
            "{said}"
        );
        assert_eq!((built(&b), copies(&b)), ("old".into(), vec![]));
        assert!(!b.pc.exists(format!("/var/lib/dkms/nvidia/580.1/{NOW}/build"))); // nothing of the try is left
    }

    #[test]
    fn a_copy_stays_until_it_is_in_place() {
        let (b, mut h) = pc(1, 2);
        assert_eq!(h.act("nvidia"), Err(ended::FAILED));
        let kept = copies(&b);
        assert_eq!(kept.len(), 1);
        assert!(b.said().contains(&format!("is missing for {NOW} now. It is kept in /var/lib/{}, and the next try starts with it.", kept[0])));
        assert_eq!(h.act("nvidia"), Ok(())); // puts it back first, and builds then
        assert!(b.said().contains("from before is in place again"));
        assert_eq!((built(&b), copies(&b)), ("new".into(), vec![]));
    }

    #[test]
    fn a_copy_of_a_driver_that_is_gone_or_was_never_finished() {
        let (b, mut h) = pc(0, 0);
        b.pc.put(&format!("/var/lib/dkms-old.aaaaaa/{NOW}/ok"), "half"); // cut off before anything was taken away
        b.pc.put("/var/lib/dkms-old.bbbbbb/what", format!("nvidia 470.9 {NOW}\n")); // its sources are gone
        b.pc.put("/var/lib/dkms-old.cccccc/what", format!("nvidia ../../../precious {NOW}\n"));
        b.link("/var/lib/dkms-old.dddddd", "/precious");
        assert_eq!(h.act("nvidia"), Ok(()));
        assert_eq!((built(&b), copies(&b)), ("new".into(), vec!["dkms-old.dddddd".to_string()]));
    }

    #[test]
    fn nothing_is_touched_without_headers_or_room_or_when_it_must_stay() {
        let (b, mut h) = pc(0, 0);
        h.never = Never::read(&words(&["f/var/lib/dkms"]));
        assert_eq!(h.act("nvidia"), Err(ended::KEPT));
        h.never = Some(Never::default());
        b.program("cp", "exit 1");
        assert_eq!(h.act("nvidia"), Err(ended::FAILED));
        assert!(b.said().contains("There is no room for a copy of the driver that is there now, so it wasn't touched.\n"));
        std::fs::remove_dir_all(b.pc.path(format!("/lib/modules/{NOW}/build"))).unwrap();
        assert_eq!(h.act("nvidia"), Err(ended::FAILED));
        let said = b.said();
        assert!(said.contains(&format!("The kernel headers for {NOW} are missing")) && !said.contains("RAN remove"), "{said}");
        assert_eq!((built(&b), copies(&b)), ("old".into(), vec![]));
    }
}
