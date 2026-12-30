// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What a PC can't do without: to start, to sign in, to show a desktop, to get online and to repair itself. Every removal of packages asks this.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crew_base::goback::{self, State};
use crew_base::system::{self, Pm};
use crew_base::{ended, files};

use crate::helper::{Helper, Step};
use crate::pattern::fits;
use crate::removals::{Kind, Package, on_the_disk};

/// Never removed without a person looking at the list. On purpose too wide rather than too narrow.
const PROTECTED: [&str; 11] = [
    "tar|gzip|xz|xz-utils|findutils|grep|sed|gawk|mawk|netcfg|timezone|tzdata|sysuser.*|filesystem|basesystem|setup|base|base-files|glibc.*|libc6|libc-bin|bash|dash|coreutils.*|util-linux.*|systemd.*|libsystemd.*|udev|init|dbus.*|pam|libpam.*|shadow.*|passwd|login|sssd.*|winbind|samba-winbind.*|sudo.*|polkit.*|policykit.*|pkexec|(open)?doas|ca-certificates.*|crypto-policies|openssl|selinux-policy.*|apparmor|.*-release(-.*)?|.*-keyring",
    "dnf.*|libdnf.*|yum|rpm|rpm-.*|librpm.*|apt|apt-.*|libapt-pkg.*|dpkg|pacman.*|zypper|libzypp|snapd|flatpak|packagekit.*|fwupd.*",
    "grub.*|shim.*|efibootmgr|mokutil|sdbootutil.*|refind|limine.*|syslinux.*|dracut.*|initramfs-tools.*|mkinitcpio.*|plymouth.*|linux-firmware.*|firmware-.*|.*-firmware|.*-ucode.*|.*microcode.*|cryptsetup.*|lvm2|mdadm|btrfs-?progs|e2fsprogs|xfsprogs|bcachefs-tools|f2fs-tools|zfs.*",
    "kernel|kernel-(core|modules.*|uek.*|rt.*|default.*|longterm.*|firmware.*|(ml|lt|surface|cachyos|vanilla|zen|xanmod|lqx|bazzite|fsync|azure|kvmsmall)(-.*)?)|patterns-(base|kde|gnome|xfce|desktop|yast|microos|sway|lxqt|mate|budgie|cosmic)-.*|aaa_base.*|python3|python3[.0-9]*|python3[.0-9]*-(base|minimal)|libpython3.*|linux|linux[0-9]+|linux-(lts|zen|hardened|rt|cachyos|generic|image|headers|modules|xanmod|surface|lqx|liquorix|mainline|bazzite|clear|libre|tkg|ck|g14|amd|asahi|raspi|oem|virtual|lowlatency).*",
    "booster|bcmwl-.*|broadcom-.*|.*-dkms(-git)?",
    "raspberrypi-(kernel|bootloader|firmware|sys-mods).*|rpi-eeprom.*|u-?boot.*|flash-kernel|m1n1.*|asahi-.*|kernel-[0-9]+k.*|linux-(aarch64|rpi).*",
    ".*nvidia.*|akmod.*|kmod-.*|dkms|xorg-x11-(drv|server).*|xserver-xorg.*|xorg-server.*|xorg-xwayland|xwayland|mesa.*|libgl1-mesa.*|vulkan-(radeon|intel).*|egl-wayland.*|amdgpu.*|xf86-video-.*",
    "plasma-.*|kwin.*|sddm.*|gdm.*|lightdm.*|gnome-(shell|session|settings-daemon|control-center).*|mutter.*|cinnamon.*|mate-(session|panel|settings-daemon).*|mint-meta-.*|lxdm.*|greetd.*|xfce4-(session|panel|settings).*|xfwm4|xfdesktop.*|lxqt-(session|panel).*|hyprland|sway|swayfx|i3|i3-wm|niri|river|labwc|wayfire|openbox|fluxbox|icewm|awesome|bspwm|qtile|dwm|herbstluftwm",
    "lxsession.*|gala|pantheon-.*|dde-(session|daemon|shell).*|startdde|deepin-(kwin|session).*|enlightenment|ly|slim|xdm|seatd|cosmic-.*|budgie-.*|[a-z]*ubuntu-(desktop|minimal|standard|session).*|.*-desktop|.*-desktop-environment|task-.*|xdg-desktop-portal.*",
    "openrc.*|runit.*|s6|s6-.*|dinit.*|elogind|sysvinit.*|consolekit.*|pipewire.*|wireplumber.*|pulseaudio.*",
    "networkmanager.*|network-manager.*|wpa_?supplicant|iwd|wicked.*|connman.*|ifupdown.*|netplan.*|netctl.*|dhcpcd.*|isc-dhcp-client|modemmanager.*|bluez.*|firewalld.*|ufw|nftables|iptables.*|openssh-server|openresolv|resolvconf",
];

/// The same for removals that a person has seen, so without what is often left over in a harmless way, such as headers, firmware and an old version
/// of Python.
const NEEDED: [&str; 8] = [
    "systemd|systemd-(sysv|udev|boot|networkd|resolved)|udev|openrc|runit|elogind|sudo|(open)?doas|polkit|polkitd|policykit-1|pkexec|dnf|dnf5|apt|dpkg|rpm|pacman|zypper",
    "grub|grub2?-(efi|pc|common|tools|x86_64-efi|arm64-efi|i386-pc).*|shim.*|limine|refind|sdbootutil|dracut|mkinitcpio|initramfs-tools|cryptsetup|cryptsetup-initramfs|lvm2|mdadm|btrfs-?progs|e2fsprogs",
    "networkmanager|networkmanager-wifi|network-manager|wpa_?supplicant|iwd|wicked|connman|ifupdown|netplan.io|netctl|dhcpcd|modemmanager|bluez|booster",
    "bcmwl-kernel-source|broadcom-(wl|sta)(-dkms)?|akmod-wl|(rtl|r8)[0-9][0-9a-z]*(-.*)?-dkms(-git)?",
    "plasma-(desktop|workspace)|kwin|kwin-(wayland|x11)|sddm|gdm3?|lightdm|lxdm|greetd|gnome-(shell|session|session-bin|settings-daemon|control-center)|mutter|cinnamon|cinnamon-session|mate-(session-manager|panel)|xfce4-(session|panel)|xfwm4|lxqt-(session|panel)|cosmic-(comp|session)|budgie-desktop",
    "nvidia|nvidia-(open|dkms|open-dkms|utils|driver.*)|akmod-nvidia.*|xorg-x11-drv-nvidia.*|xserver-xorg|xserver-xorg-core|xorg-server|xorg-x11-server-xorg|xwayland|xorg-xwayland|xorg-x11-server-xwayland|pipewire|pipewire-pulse|wireplumber|pulseaudio",
    "kernel|kernel-(core|default)|linux|linux-(lts|zen|hardened|cachyos|generic.*|image-(generic|amd64|arm64|raspi|rpi-).*)",
    "kernel-[0-9]+k(-core)?|linux-(aarch64|rpi(-16k)?|asahi|raspi)|raspi-firmware|raspberrypi-(kernel|bootloader|firmware)|u-boot-.*|flash-kernel|m1n1",
];

/// Telegram, Signal and others end like this too, so for an app that a person has named, only these count as desktops.
const EVERYDAY: &str = ".*-desktop";
const DESKTOPS: &str = "(([a-z]*ubuntu|kde|plasma|gnome|cinnamon|mate|xfce4?|lxqt|lxde|budgie|cosmic|deepin|pantheon|elementary|pop|unity|mint|enlightenment|endeavouros|manjaro|cachyos|garuda)(-.*)?-desktop)";

/// More than this at once is not normal housekeeping.
const MOST_PACKAGES: usize = 40;

const UNSURE: &str = "the list couldn't be checked";
const UNKNOWN: &str = "something that couldn't be checked";
const FOR_THE_OTHER: &str = "the other system may still need the older kernels";

type Names = BTreeSet<String>;

/// Why kernels have to stay.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Stays {
    Unsure,
    Running,
    Fallback,
}

impl Stays {
    fn why(self) -> &'static str {
        match self {
            Stays::Unsure => UNSURE,
            Stays::Running => "it contains the kernel that is running now",
            Stays::Fallback => "fewer than two kernels would be left, so there would be nothing to fall back on",
        }
    }
}

fn among(patterns: &[&str], name: &str) -> bool {
    patterns.iter().any(|p| fits(p, name))
}

/// The first few, for a sentence.
fn some_of(names: &Names) -> String {
    names.iter().take(8).map(String::as_str).collect::<Vec<_>>().join(" ")
}

/// Those that are on the list.
fn listed(list: &[Package], packages: &Names) -> Names {
    list.iter().map(|p| p.known().to_string()).filter(|name| packages.contains(name)).collect()
}

/// Is this version in the text, as a whole number? 6.8.0-4 must not cover 6.8.0-41.
fn has_version(text: &str, version: &str) -> bool {
    let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    text.match_indices(version).any(|(at, _)| !digit(text[..at].chars().next_back()) && !digit(text[at + version.len()..].chars().next()))
}

/// What of the list isn't part of these kernels. Their modules and their graphics drivers go with them.
fn beside(list: &[Package], kernels: &[String]) -> Vec<Package> {
    let versions: Vec<&str> = kernels.iter().filter_map(|image| kernel_version(image)).collect();
    list.iter().filter(|p| !versions.iter().any(|v| has_version(&p.line(), v))).cloned().collect()
}

/// The version of a kernel, from the name of its package.
fn kernel_version(image: &str) -> Option<&str> {
    let version = if image.starts_with("kernel-") {
        image.rsplit_once("-core-").map_or(image, |(_, version)| version)
    } else {
        let version = image.strip_prefix("linux-image-")?;
        let version = version.strip_prefix("unsigned-").unwrap_or(version);
        match version.rsplit_once('-') {
            Some((version, kind)) if !kind.is_empty() && kind.bytes().all(|b| b.is_ascii_lowercase()) => version,
            _ => version,
        }
    };
    let digit = |b: &u8| b.is_ascii_digit();
    version.as_bytes().windows(3).any(|w| digit(&w[0]) && w[1] == b'.' && digit(&w[2])).then_some(version)
}

// Each of these gives None when it couldn't be found out. That never counts as "nothing".
impl Helper {
    /// The packages that these files are from, written in the way that the lists write them.
    fn owners(&self, files: &[String]) -> Option<Names> {
        let files: Vec<&str> = files.iter().map(String::as_str).filter(|f| self.pc.exists(f)).collect();
        if files.is_empty() {
            return Some(Names::new());
        }
        let mut cmd = match self.pm {
            Pm::Dnf => vec!["rpm", "-qf", "--qf", "%{name}-%{version}-%{release}.%{arch}\\n", "--"],
            Pm::Zypper => vec!["rpm", "-qf", "--qf", "%{name}\\n", "--"],
            Pm::Apt => vec!["dpkg-query", "-S", "--"],
            Pm::Pacman => vec!["pacman", "-Qqo", "--"],
            Pm::None => return None,
        };
        cmd.extend(files);
        let said = self.ask(&cmd); // it fails when one of the files belongs to no package
        if said.silent() {
            return None;
        }
        let names = said.lines().into_iter().flat_map(|line| match self.pm {
            Pm::Apt => match line.split_once(": /") {
                Some((names, _)) => names.split(',').map(|n| n.trim().split(':').next().unwrap_or_default().to_string()).collect(),
                None => vec![],
            },
            _ => vec![line],
        });
        Some(names.filter(|n| !n.is_empty() && !n.contains(' ')).collect()) // with a space it is a remark
    }

    /// Nobody can name all kernels. Their files are always in the same places. The folder itself also belongs to the headers.
    fn running_kernel(&self) -> Option<Names> {
        let version = Some(system::kernel(&self.pc)).filter(|v| !v.is_empty())?;
        let modules = ["/lib/modules", "/usr/lib/modules"]
            .into_iter()
            .flat_map(|top| ["/vmlinuz", "/modules.order", "/kernel"].map(|file| format!("{top}/{version}{file}")));
        self.owners(&modules.chain(["vmlinuz", "vmlinux"].map(|name| format!("/boot/{name}-{version}"))).collect::<Vec<_>>())
    }

    fn what_starts(&self) -> Option<Names> {
        let mut files = ["/sbin/init", "/usr/sbin/init", "/lib/systemd/systemd", "/usr/lib/systemd/systemd"].map(String::from).to_vec();
        let screen = self.pc.shown(&files::real_path(&self.pc.path("/etc/systemd/system/display-manager.service")));
        // dpkg only knows a file by the name that it has in the package, and there many are still in /lib
        let screen = screen.to_string_lossy().into_owned();
        files.extend(screen.strip_prefix("/usr/lib/").map(|rest| format!("/lib/{rest}")));
        files.push(screen);
        self.owners(&files)
    }

    fn session_files(&self) -> Vec<String> {
        let all = ["/usr/share/xsessions", "/usr/share/wayland-sessions"].into_iter().flat_map(|folder| self.pc.list(folder));
        let all = all.filter(|f| f.extension().is_some_and(|e| e == "desktop"));
        all.map(|f| self.pc.shown(&f).to_string_lossy().into_owned()).collect()
    }

    fn start_and_desktop(&self) -> Option<Names> {
        let (mut all, more) = (self.what_starts()?, self.owners(&self.session_files())?);
        all.extend(more);
        Some(all)
    }

    /// The packages of the desktops that are open now. Some apps, such as Kodi, bring a session of their own. All desktops count when it can't be
    /// told which one is open, or when none would be left.
    fn desktops_in_use(&self, list: &[Package]) -> Option<Names> {
        let files = self.session_files();
        let sessions = self.ask(&["loginctl", "--no-legend", "list-sessions"]).lines();
        let open = sessions.iter().filter_map(|row| row.split_whitespace().next());
        let open: Vec<String> =
            open.map(|name| self.ask(&["loginctl", "show-session", name, "-p", "Desktop", "--value"]).word().to_lowercase()).collect();
        let is_open = |file: &&String| {
            let text = self.pc.read(file).unwrap_or_default();
            let called = text.lines().filter_map(|line| line.strip_prefix("DesktopNames=")).flat_map(|names| names.split([';', ':']));
            let name = Path::new(file).file_stem().unwrap_or_default().to_string_lossy();
            called.chain([&*name]).any(|name| !name.is_empty() && open.contains(&name.to_lowercase()))
        };
        let used: Vec<String> = files.iter().filter(is_open).cloned().collect();
        let all = self.owners(&files)?;
        let one_stays = all.iter().any(|package| !list.iter().any(|p| p.known() == package));
        if used.is_empty() || !one_stays { Some(all) } else { self.owners(&used) }
    }

    /// What dpkg itself calls essential.
    fn essential(&self, list: &[Package]) -> Option<Names> {
        if self.pm != Pm::Apt || list.is_empty() {
            return Some(Names::new());
        }
        let mut cmd = vec!["dpkg-query", "-W", "-f", "${Essential} ${Package}\\n", "--"];
        cmd.extend(list.iter().map(|p| p.bare(self.pm)));
        let said = self.ask(&cmd);
        (!said.silent()).then(|| said.lines().iter().filter_map(|line| Some(line.strip_prefix("yes ")?.trim().to_string())).collect())
    }

    /// The packages that are a kernel you can start, as "name-version" (dnf) or "name" (apt and pacman).
    fn kernel_images(&self) -> Option<Vec<String>> {
        if self.pm == Pm::Pacman {
            // each has a folder with its file in it, and the name of its package
            let started = |folder: &PathBuf| folder.join("vmlinuz").is_file().then(|| std::fs::read_to_string(folder.join("pkgbase")).ok()).flatten();
            let names = self.pc.list("/usr/lib/modules").iter().filter_map(started).map(|name| name.trim().to_string()).collect::<Names>();
            return Some(names.into_iter().filter(|name| !name.is_empty()).collect());
        }
        let cmd = match self.pm {
            Pm::Dnf => ["rpm", "-qa", "--qf", "%{name}-%{version}-%{release}.%{arch}\\n", "kernel*-core"],
            Pm::Apt => ["dpkg-query", "-W", "-f", "${db:Status-Abbrev} ${Package}\\n", "linux-image-*"],
            _ => return Some(vec![]),
        };
        let said = self.ask(&cmd);
        if !matches!(said.code, 0 | 1) {
            return None; // 1: there are none
        }
        let image = |line: String| match self.pm {
            Pm::Apt => {
                // on hold as well, but not one that is only half there
                let name = on_the_disk(&line).filter(|_| ["i ", "W ", "t "].iter().any(|state| line[1..].starts_with(state)))?;
                let version = name.strip_prefix("linux-image-")?;
                let version = version.strip_prefix("unsigned-").unwrap_or(version);
                version.starts_with(|c: char| c.is_ascii_digit()).then(|| name.to_string())
            }
            _ => (!line.contains("-modules-") && !line.contains(' ')).then_some(line),
        };
        Some(said.lines().into_iter().filter_map(image).collect())
    }

    /// The kernels on the list, and how many others there are. Raspberry Pi OS has each one twice, for older and for newer boards.
    fn kernels_on(&self, list: &[Package]) -> Option<(Vec<String>, usize)> {
        let (gone, left): (Vec<String>, Vec<String>) = self.kernel_images()?.into_iter().partition(|image| list.iter().any(|p| p.known() == image));
        let left: BTreeSet<&str> = left.iter().map(|image| image.split("-rpi-").next().unwrap_or(image)).collect();
        Some((gone, left.len()))
    }

    /// The kernels on the list, or why they have to stay.
    fn kernels_that_go(&self, list: &[Package]) -> Result<Vec<String>, Stays> {
        let running = system::kernel(&self.pc);
        let owned = self.running_kernel().ok_or(Stays::Unsure)?;
        if running.is_empty() || list.is_empty() {
            return Err(Stays::Unsure);
        }
        if list.iter().any(|p| p.line().contains(&running)) || !listed(list, &owned).is_empty() {
            return Err(Stays::Running);
        }
        let (gone, left) = self.kernels_on(list).ok_or(Stays::Unsure)?;
        if !gone.is_empty() && left < 2 {
            return Err(Stays::Fallback);
        }
        Ok(gone)
    }

    /// Why nobody should remove this list without looking at it. None: it is fine.
    pub fn too_risky(&self, list: &[Package]) -> Option<String> {
        if list.len() > MOST_PACKAGES {
            return Some(format!("the list is unusually long ({} packages)", list.len()));
        }
        let gone = match self.kernels_that_go(list) {
            Ok(gone) => gone,
            Err(stays) => return Some(stays.why().into()),
        };
        if self.takes_from_the_other(&gone) {
            return Some(FOR_THE_OTHER.into());
        }
        let mut bad: Names = beside(list, &gone).iter().map(|p| p.bare(self.pm)).filter(|name| among(&PROTECTED, name)).map(String::from).collect();
        let Some(parts) = self.start_and_desktop() else { return Some(UNSURE.into()) };
        bad.extend(listed(list, &parts));
        (!bad.is_empty()).then(|| format!("it contains important parts of the system: {}", some_of(&bad)))
    }

    /// For a list that a person will see. Says why nothing of it is removed.
    pub fn spare_the_pc(&self, kind: Kind, list: &[Package]) -> Step {
        if list.is_empty() {
            return Ok(());
        }
        let stop = |why: &str| self.end(ended::HELD, format!("Needs you: nothing is removed, because {why}"));
        let rest = match kind {
            // all but two of them can go. What isn't a part of them is looked at like any other package
            Kind::Kernels => match self.kernels_that_go(list) {
                Ok(gone) => beside(list, &gone),
                Err(Stays::Running) => return stop("the list has the kernel that is running now. Restart the PC, and look again."),
                Err(stays) => return stop(&format!("{}.", stays.why())),
            },
            Kind::Unneeded => {
                let Some((gone, left)) = self.kernels_on(list) else { return stop(&format!("{UNSURE}.")) };
                if self.takes_from_the_other(&gone) {
                    return stop(&format!("{FOR_THE_OTHER}. Decide about that system first, under Restore points."));
                }
                if !gone.is_empty() && left < 2 {
                    let (gone, how) = (gone.join(" "), self.how_to_keep());
                    return stop(&format!("{}: {gone}. To keep it for good: {how} {gone}", Stays::Fallback.why()));
                }
                list.to_vec()
            }
        };
        let list = &rest[..];
        let parts = || Some([self.running_kernel()?, self.start_and_desktop()?, self.essential(list)?]);
        let Some([kernel, parts, essential]) = parts() else { return stop(&format!("{UNSURE}.")) };
        let mut bad: Names = list.iter().map(|p| p.bare(self.pm)).filter(|name| among(&NEEDED, name)).map(String::from).collect();
        bad.extend(listed(list, &kernel).into_iter().chain(listed(list, &parts)).chain(essential));
        if bad.is_empty() {
            return Ok(());
        }
        let (bad, how) = (some_of(&bad), self.how_to_keep());
        if kind == Kind::Kernels {
            return stop(&format!("something that this PC needs to start, to sign in or to get online would go with an old kernel: {bad}"));
        }
        let why = "This happens when the package that asked for them is gone.";
        stop(&format!(
            "the package manager would also remove what this PC needs to start, to sign in or to get online: {bad}. {why} To keep them for good: {how} {bad}"
        ))
    }

    fn how_to_keep(&self) -> &'static str {
        match self.pm {
            Pm::Dnf if self.dnf5() => "sudo dnf mark user",
            Pm::Dnf => "sudo dnf mark install",
            Pm::Apt => "sudo apt-mark manual",
            _ => "sudo pacman -D --asexplicit",
        }
    }

    /// Would a kernel go that the system may need which was kept when the user went back to a restore point?
    fn takes_from_the_other(&self, gone: &[String]) -> bool {
        !gone.is_empty() && matches!(goback::state(&self.pc), State::After(_))
    }

    /// For one app that a person wants to uninstall: what on the list holds the system together. None: nothing does.
    pub fn vital_among(&self, list: &[Package]) -> Option<String> {
        let parts = || Some([self.running_kernel()?, self.what_starts()?, self.desktops_in_use(list)?]);
        let (Some(parts), Some(essential)) = (parts(), self.essential(list)) else { return Some(UNKNOWN.into()) };
        let vital = |name: &&str| among(&PROTECTED, name) && (!fits(EVERYDAY, name) || fits(DESKTOPS, name));
        let mut bad: Names = list.iter().map(|p| p.bare(self.pm)).filter(vital).map(String::from).collect();
        bad.extend(parts.iter().flat_map(|names| listed(list, names)).chain(essential));
        match self.kernels_on(list) {
            Some((gone, left)) if left < 2 => bad.extend(gone), // the last one to fall back on
            Some(_) => {}
            None if list.iter().any(|p| ["linux", "kernel"].iter().any(|start| p.name.starts_with(start))) => return Some(UNKNOWN.into()),
            None => {}
        }
        (!bad.is_empty()).then(|| some_of(&bad))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    const KERNELS: [&str; 3] = ["kernel-core-7.0.8-300.fc45.x86_64", "kernel-core-7.0.10-300.fc45.x86_64", "kernel-core-7.1.2-300.fc45.x86_64"];

    /// "name more" or just a name for each package.
    fn packages(rows: &[&str]) -> Vec<Package> {
        rows.iter().map(|row| row.split_once(' ').unwrap_or((row, ""))).map(|(name, more)| Package::new(name, more.trim())).collect()
    }

    fn old() -> Vec<String> {
        ["kernel", "kernel-core", "kernel-modules", "kernel-modules-core", "kernel-modules-extra"]
            .map(|n| format!("{n}-7.0.8-300.fc45.x86_64"))
            .into()
    }

    /// A PC with these kernels. No file belongs to any package yet.
    fn pc(pm: Pm, running: &str, kernels: &[&str]) -> (Bench, Helper) {
        let b = Bench::new();
        b.pc.put("/proc/sys/kernel/osrelease", format!("{running}\n"));
        let rows: String = kernels.iter().map(|k| if pm == Pm::Apt { format!("ii  {k}\\n") } else { format!("{k}\\n") }).collect();
        for program in ["rpm", "dpkg-query"] {
            b.program(program, &format!("case \"$1\" in -qa|-W) case \"$*\" in *Essential*) ;; *) printf '{rows}' ;; esac ;; *) exit 1 ;; esac"));
        }
        b.program("pacman", "exit 1");
        let mut h = b.helper();
        h.pm = pm;
        (b, h)
    }

    fn risky(rows: &[&str], pm: Pm, running: &str, kernels: &[&str]) -> String {
        pc(pm, running, kernels).1.too_risky(&packages(rows)).unwrap_or("fine".into())
    }

    fn risky_fedora<S: AsRef<str>>(rows: &[S]) -> String {
        risky(&rows.iter().map(AsRef::as_ref).collect::<Vec<_>>(), Pm::Dnf, "7.1.2-300.fc45.x86_64", &KERNELS)
    }

    #[test]
    fn ordinary_leftovers_go() {
        assert_eq!(risky_fedora(&["libfoo-1.2-3.fc45.x86_64", "python3-bar-0.9-1.fc45.noarch"]), "fine");
        assert_eq!(risky(&["libfoo2", "gir1.2-bar-1.0"], Pm::Apt, "6.8.0-1-generic", &["linux-image-6.8.0-1-generic"]), "fine");
    }

    #[test]
    fn an_old_kernel_goes_with_its_own_graphics_module() {
        let with = |more: &str| risky_fedora(&[old(), vec![more.into()]].concat());
        assert_eq!(with("kmod-nvidia-7.0.8-300.fc45.x86_64-580.1-1.fc45.x86_64"), "fine");
        assert!(with("kmod-nvidia-7.1.1-300.fc45.x86_64-580.1-1.fc45.x86_64").contains("important"));
        let ubuntu = ["linux-image-6.8.0-40-generic", "linux-image-6.8.0-41-generic", "linux-image-6.8.0-45-generic"];
        let gone = ["linux-image-6.8.0-40-generic", "linux-modules-6.8.0-40-generic", "linux-headers-6.8.0-40-generic"];
        assert_eq!(risky(&gone, Pm::Apt, "6.8.0-45-generic", &ubuntu), "fine");
    }

    #[test]
    fn running_and_fallback_kernels_stay() {
        let old = old();
        let old: Vec<&str> = old.iter().map(String::as_str).collect();
        assert!(risky(&old, Pm::Dnf, "7.0.8-300.fc45.x86_64", &KERNELS).contains("running now"));
        assert!(risky(&old, Pm::Dnf, "7.1.2-300.fc45.x86_64", &[KERNELS[0], KERNELS[2]]).contains("fall back"));
        assert!(risky_fedora(&[&old[..], &[KERNELS[1]]].concat()).contains("fall back"));
        // the versions share a beginning
        let two = ["linux-image-6.8.0-4-generic", "linux-image-6.8.0-45-generic"];
        assert!(risky(&two[..1], Pm::Apt, "6.8.0-45-generic", &two).contains("fall back"));
    }

    /// The one that runs is on hold, and there is another one besides the one that goes.
    #[test]
    fn a_kernel_on_hold() {
        let all = ["linux-image-6.8.0-40-generic", "linux-image-6.8.0-41-generic", "linux-image-6.8.0-45-generic"];
        let with = |state: &str| {
            let (b, h) = pc(Pm::Apt, "6.8.0-45-generic", &all);
            let rows = format!("ii  {}\\nii  {}\\n{state}{}\\n", all[0], all[1], all[2]);
            b.program("dpkg-query", &format!("case \"$*\" in *Essential*) ;; *-W*) printf '{rows}' ;; *) exit 1 ;; esac"));
            h.kernels_on(&packages(&all[..1])).unwrap()
        };
        assert_eq!(with("hi  "), (vec![all[0].to_string()], 2));
        assert_eq!(with("rc  "), (vec![all[0].to_string()], 1));
        assert_eq!(with("iU  "), (vec![all[0].to_string()], 1));
    }

    /// For the lists that a person sees.
    #[test]
    fn what_goes_with_an_old_kernel() {
        let spare = |kind: Kind, pm: Pm, running: &str, kernels: &[&str], rows: &[&str]| {
            let (b, h) = pc(pm, running, kernels);
            (h.spare_the_pc(kind, &packages(rows)), b.said())
        };
        let (old, own) = (old(), "kmod-nvidia-7.0.8-300.fc45.x86_64-580.1-1.fc45.x86_64");
        let old: Vec<&str> = old.iter().map(String::as_str).chain([own]).collect();
        let fedora = |more: &[&str]| spare(Kind::Kernels, Pm::Dnf, "7.1.2-300.fc45.x86_64", &KERNELS, &[&old[..], more].concat());
        assert_eq!(fedora(&["libfoo-1-1.fc45.x86_64"]), (Ok(()), String::new()));
        let (end, said) = fedora(&["xorg-x11-drv-nvidia-580.1-1.fc45.x86_64", "gnome-shell-50.1-1.fc45.x86_64"]);
        assert!(end == Err(ended::HELD) && said.contains("would go with an old kernel: gnome-shell xorg-x11-drv-nvidia"), "{said}");

        // kernels that nobody asked for by name
        let cachyos = ["kernel-cachyos-core-7.0.1-1.x86_64", "kernel-cachyos-core-7.1.1-1.x86_64"];
        let (end, said) = spare(Kind::Unneeded, Pm::Dnf, "7.1.1-1.x86_64", &cachyos, &cachyos[..1]);
        assert!(end == Err(ended::HELD) && said.contains("nothing to fall back on: kernel-cachyos-core-7.0.1"), "{said}");
        let with_pacman = |kernels: &[&str]| {
            let (b, h) = pc(Pm::Pacman, "6.6.119-1-MANJARO", &[]);
            for name in kernels {
                b.pc.put(&format!("/usr/lib/modules/{name}/vmlinuz"), "");
                b.pc.put(&format!("/usr/lib/modules/{name}/pkgbase"), format!("{name}\n"));
            }
            b.pc.put("/usr/lib/modules/left/modules.dep", "");
            (h.spare_the_pc(Kind::Unneeded, &packages(&["linux612 6.12.63-1"])), b.said())
        };
        let (end, said) = with_pacman(&["linux66", "linux612"]);
        assert!(
            end == Err(ended::HELD) && said.ends_with("fall back on: linux612. To keep it for good: sudo pacman -D --asexplicit linux612\n"),
            "{said}"
        );
        assert_eq!(with_pacman(&["linux66", "linux612", "linux618"]).0, Ok(()));
    }

    /// Raspberry Pi OS installs each version twice, and a board can start only one of the two.
    #[test]
    fn kernels_and_the_start_of_arm() {
        let names = |versions: &[&str]| versions.iter().flat_map(|v| ["v8", "2712"].map(|for_| format!("linux-image-{v}+rpt-rpi-{for_}"))).collect();
        let go = |versions: &[&str]| {
            let (all, old): (Vec<String>, Vec<String>) = (names(versions), names(&versions[..1]));
            risky(
                &old.iter().map(String::as_str).collect::<Vec<_>>(),
                Pm::Apt,
                "6.12.62+rpt-rpi-v8",
                &all.iter().map(String::as_str).collect::<Vec<_>>(),
            )
        };
        assert!(go(&["6.12.47", "6.12.62"]).contains("fall back"));
        assert_eq!(go(&["6.12.34", "6.12.47", "6.12.62"]), "fine");
        for name in ["raspi-firmware", "rpi-eeprom", "raspberrypi-bootloader", "u-boot-rpi", "uboot-tools", "flash-kernel", "m1n1", "asahi-scripts"] {
            assert!(among(&PROTECTED, name), "{name}");
        }
        for name in [
            "grub-efi-arm64",
            "grub2-efi-aa64",
            "grub2-arm64-efi",
            "shim-aa64",
            "raspi-firmware",
            "raspberrypi-firmware",
            "raspberrypi-bootloader",
            "u-boot-rpi",
            "flash-kernel",
            "m1n1",
            "kernel-16k",
            "kernel-64k-core",
            "linux-aarch64",
            "linux-rpi",
            "linux-rpi-16k",
            "linux-asahi",
            "linux-raspi",
            "linux-image-arm64",
            "linux-image-raspi",
            "linux-image-rpi-v8",
            "linux-image-rpi-2712",
        ] {
            assert!(among(&PROTECTED, name) && among(&NEEDED, name), "{name}");
        }
        assert!(!among(&PROTECTED, "rpi-imager") && !among(&NEEDED, "rpi-imager"));
    }

    #[test]
    fn a_longer_version_number_is_another_kernel() {
        let kernels = ["linux-image-6.8.0-4-generic", "linux-image-6.8.0-41-generic", "linux-image-6.8.0-45-generic"];
        let go = |rows: &[&str]| risky(rows, Pm::Apt, "6.8.0-45-generic", &kernels);
        assert!(go(&["linux-image-6.8.0-4-generic", "linux-headers-6.8.0-41"]).contains("important"));
        assert_eq!(go(&["linux-image-6.8.0-4-generic", "linux-headers-6.8.0-4", "linux-headers-6.8.0-4-generic"]), "fine");
    }

    #[test]
    fn long_lists_wait() {
        let many = |n: usize| (0..n).map(|n| format!("lib{n}-1-1.x86_64")).collect::<Vec<_>>();
        assert_eq!(risky_fedora(&many(40)), "fine");
        assert_eq!(risky_fedora(&many(41)), "the list is unusually long (41 packages)");
    }

    #[test]
    fn a_kernel_is_known_by_its_files() {
        // pacman writes its version in another way than the running kernel does, and there are more kernels than anybody can name
        let go = |pm: Pm, rows: &[&str], owner: &str| {
            let (b, h) = pc(pm, "6.12.4-somebody1-1", &[]);
            b.pc.put("/usr/lib/modules/6.12.4-somebody1-1/vmlinuz", "");
            for program in ["rpm", "pacman"] {
                let folder = "case \"$* \" in *modules/6.12.4-somebody1-1\\ *) echo linux-odd-headers ;; esac";
                b.program(program, &format!("{folder}; case \"$*\" in *modules/6.12.4-somebody1-1/vmlinuz*) echo {owner} ;; esac"));
            }
            h.too_risky(&packages(rows)).unwrap_or("fine".into())
        };
        assert!(go(Pm::Pacman, &["libfoo 1-1", "linux-somebody 6.12.4.somebody1-1"], "linux-somebody").contains("running now"));
        assert!(go(Pm::Dnf, &["kernel-odd-6.12.4-1.x86_64 1 M"], "kernel-odd-6.12.4-1.x86_64").contains("running now"));
        assert_eq!(go(Pm::Pacman, &["libfoo 1-1"], "linux-somebody"), "fine");
        // the headers have the folder, too, but nothing in there that the PC starts with
        assert_eq!(go(Pm::Pacman, &["libfoo 1-1", "linux-odd-headers 1-1"], "linux-somebody"), "fine");
    }

    #[test]
    fn desktops_and_the_start_of_the_pc_are_known_by_their_files() {
        for file in ["/usr/share/wayland-sessions/odd.desktop", "/usr/sbin/init"] {
            let (b, h) = pc(Pm::Apt, "6.1", &[]);
            b.pc.put(file, "");
            b.program(
                "dpkg-query",
                &format!(
                    "case \"$1 $*\" in '-S '*{file}*) echo 'x-diverted by odd-shell from: /x'; echo 'odd-shell, other:amd64: {file}'; exit 1 ;; esac"
                ),
            );
            let list = packages(&["libfoo 1", "odd-shell 2"]);
            assert_eq!(h.too_risky(&list).unwrap(), "it contains important parts of the system: odd-shell");
            assert_eq!(h.spare_the_pc(Kind::Unneeded, &list), Err(ended::HELD));
        }
    }

    #[test]
    fn a_check_that_does_not_work_is_a_risk() {
        let (b, h) = pc(Pm::Dnf, "7.1.2-300.fc45.x86_64", &KERNELS);
        let list = packages(&["libfoo-1-1.x86_64 1 M"]);
        assert_eq!(h.too_risky(&list), None);
        assert_eq!(h.too_risky(&[]).as_deref(), Some(UNSURE));
        b.program("rpm", "exit 2"); // the list of kernels
        assert_eq!(h.too_risky(&list).as_deref(), Some(UNSURE));
        b.pc.put("/usr/sbin/init", "");
        b.program("rpm", "case \"$1\" in -qa) ;; *) kill -9 $$ ;; esac"); // whose files they are
        assert_eq!(h.too_risky(&list).as_deref(), Some(UNSURE));
        assert_eq!(h.spare_the_pc(Kind::Unneeded, &list), Err(ended::HELD));
        assert_eq!(b.said(), "Needs you: nothing is removed, because the list couldn't be checked.\n");
        assert_eq!(h.vital_among(&list).as_deref(), Some("something that couldn't be checked"));
    }

    #[test]
    fn names_that_are_protected() {
        for name in "linux-xanmod linux-surface linux-lqx linux-mainline i3-wm niri openbox lxsession gala dde-session startdde enlightenment ly slim xdm wicked \
                     connman ifupdown netplan.io netctl openrc runit elogind xf86-video-amdgpu sysvinit-core seatd linux linux-lts linux-cachyos nvidia-open-dkms \
                     plasma-meta mkinitcpio pacman networkmanager base kernel-rt-core kernel-ml-core kernel-lt kernel-surface-core kernel-cachyos-core kernel-longterm \
                     akmod-nvidia nvidia-driver-libs xorg-x11-drv-nvidia xorg-x11-drv-nvidia-cuda plasma-desktop plasma-workspace kwin sddm gdm NetworkManager \
                     NetworkManager-wifi wpa_supplicant grub2-efi-x64 shim-x64 systemd systemd-udev dnf5 sudo polkit dracut linux-firmware iwlwifi-mvm-firmware \
                     mesa-dri-drivers btrfs-progs cryptsetup fedora-release-kde glibc kernel-core kernel gnome-shell pipewire bluez selinux-policy-targeted bash flatpak \
                     ubuntu-desktop kubuntu-desktop network-manager nvidia-driver-580 linux-image-generic linux-generic grub-efi-amd64 shim-signed libc6 apt \
                     xserver-xorg-core task-kde-desktop gdm3 wpasupplicant firmware-iwlwifi init"
            .split_whitespace()
        {
            assert!(among(&PROTECTED, name), "{name}");
        }
        assert!(["doas", "opendoas"].iter().all(|name| among(&PROTECTED, name) && among(&NEEDED, name)));
        for name in ["kernel-devel", "kernel-headers", "linuxdoc-tools", "openboxthemes", "libfoo", "kernelshark"] {
            assert!(!among(&PROTECTED, name), "{name}");
        }
        assert_eq!(risky(&["linux-lts 1.0-1"], Pm::Pacman, "6.1", &[]), "it contains important parts of the system: linux-lts");
        assert!(risky_fedora(&["akmod-nvidia-1.0-1.fc45.x86_64"]).ends_with(": akmod-nvidia"));
    }

    #[test]
    fn network_drivers_that_are_built_on_the_pc() {
        // without them, many laptops have no network after the next start
        for name in [
            "bcmwl-kernel-source",
            "broadcom-sta-dkms",
            "broadcom-wl",
            "broadcom-wl-dkms",
            "rtl8821ce-dkms",
            "rtl8821ce-dkms-git",
            "r8168-dkms",
            "akmod-wl",
            "booster",
        ] {
            assert!(among(&PROTECTED, name) && among(&NEEDED, name), "{name}");
        }
    }

    /// files: the name of the session, the package that it is from, and what the desktop calls itself.
    fn vital(package: &str, files: &[(&str, &str, &str)], open: &str) -> String {
        let (b, h) = pc(Pm::Pacman, "6.1", &[]);
        let mut owners = String::new();
        for (name, owner, called) in files {
            b.pc.put(&format!("/usr/share/xsessions/{name}.desktop"), format!("[Desktop Entry]\nName=x\nDesktopNames={called}\n"));
            owners += &format!("case \"$*\" in *xsessions/{name}.desktop*) echo {owner} ;; esac\n");
        }
        b.program("pacman", &owners);
        b.program("loginctl", &format!("case \"$*\" in *list-sessions*) echo '2 1000 x seat0' ;; 'show-session 2 '*) echo '{open}' ;; esac"));
        h.vital_among(&packages(&[package])).unwrap_or("fine".into())
    }

    #[test]
    fn an_app_with_a_session_of_its_own() {
        let both = [("odd", "odd-shell", "Odd"), ("media", "media-player", "MEDIA")];
        assert_eq!(vital("media-player", &both, "odd"), "fine");
        assert_eq!(vital("odd-shell", &both, "odd"), "odd-shell");
        assert_eq!(vital("odd-shell", &[("odd", "odd-shell", "Strange:Odd"), both[1]], "strange"), "odd-shell");
        assert_eq!(vital("odd-shell", &both[..1], "something"), "odd-shell"); // the last one stays
        for open in ["", "something"] {
            assert_eq!(vital("media-player", &both, open), "media-player"); // it isn't known which one is open
        }
    }

    #[test]
    fn apps_whose_name_ends_like_a_desktop() {
        let (_b, h) = pc(Pm::Pacman, "6.1", &[]);
        for (name, stays) in [
            ("telegram-desktop", false),
            ("signal-desktop", false),
            ("plasma-desktop", true),
            ("ubuntu-desktop", true),
            ("gnome-x-desktop", true),
            ("sudo", true),
        ] {
            assert_eq!(h.vital_among(&packages(&[name])).is_some(), stays, "{name}");
        }
    }

    #[test]
    fn versions_of_kernels() {
        for (image, version) in [
            ("kernel-core-7.0.8-300.fc45.x86_64", Some("7.0.8-300.fc45.x86_64")),
            ("kernel-rt-core-6.1-1.x86_64", Some("6.1-1.x86_64")),
            ("linux-image-6.8.0-40-generic", Some("6.8.0-40")),
            ("linux-image-unsigned-6.8.0-40-generic", Some("6.8.0-40")),
            ("linux-image-6.1.0-13-amd64", Some("6.1.0-13-amd64")),
            ("linux-image-6", None),
            ("vmlinuz", None),
        ] {
            assert_eq!(kernel_version(image), version, "{image}");
        }
    }
}
