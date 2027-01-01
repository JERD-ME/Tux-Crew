// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The programs of others that the pages work with: which of them are here, and whether the sources of this system have a newer version.
//! It asks the package manager and Snap, never the makers: what those have published can't be installed from here anyway.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::packages::pending_updates;
use crate::pc::Pc;
use crate::settings::Settings;
use crate::step::Fix;
use crate::system::{Pm, System};
use crate::text::printable;
use crate::{apps, fixes, gametools, odd, preview, topgrade, tr, trn, updates, words};

/// Letters of a name or a version.
const LONGEST: usize = 60;

pub struct Tool {
    pub name: &'static str,
    /// One of these is there when it is installed.
    programs: &'static [&'static str],
    /// The part of the window that needs it most. "": many of them.
    pub part: &'static str,
    /// What its makers show to everybody: their website, or its page where they work on it.
    pub link: &'static str,
    /// Worth a word when it is missing. The others come with the system, or belong to somebody who wants them.
    offered: bool,
    /// The check for updates names it. The rest is a part of every system, or too small for a row of its own.
    watched: bool,
}

const fn tool(name: &'static str, programs: &'static [&'static str], part: &'static str, link: &'static str) -> Tool {
    Tool { name, programs, part, link, offered: false, watched: true }
}
const fn offered(tool: Tool) -> Tool {
    Tool { offered: true, ..tool }
}
const fn small(name: &'static str, programs: &'static [&'static str], part: &'static str, link: &'static str) -> Tool {
    Tool { watched: false, ..tool(name, programs, part, link) }
}

const TOPGRADE: &str = "Topgrade";

/// All programs of others that this app starts. What it can download for games is in `gametools`.
pub const TOOLS: &[Tool] = &[
    offered(tool("ClamAV", &["clamscan", "clamdscan"], "VIRUS SCAN", "https://www.clamav.net/")),
    tool("firewalld", &["firewall-cmd"], "FIREWALL", "https://firewalld.org/"),
    tool("ufw", &["ufw"], "FIREWALL", "https://launchpad.net/ufw"),
    tool("nftables", &["nft"], "FIREWALL", "https://www.netfilter.org/projects/nftables/"),
    tool("iptables", &["iptables"], "FIREWALL", "https://www.netfilter.org/projects/iptables/"),
    small("ipset", &["ipset"], "FIREWALL", "https://ipset.netfilter.org/"),
    offered(tool("smartmontools", &["smartctl"], "DRIVES", "https://www.smartmontools.org/")),
    tool("UDisks", &["udisksctl"], "DRIVES", "https://github.com/storaged-project/udisks"),
    tool("cryptsetup", &["cryptsetup"], "DRIVES", "https://gitlab.com/cryptsetup/cryptsetup"),
    tool("VeraCrypt", &["veracrypt"], "VERACRYPT", "https://veracrypt.io/"),
    tool("GNU ddrescue", &["ddrescue"], "DRIVES", "https://www.gnu.org/software/ddrescue/"),
    tool("TestDisk", &["testdisk"], "RECOVER FILES", "https://www.cgsecurity.org/wiki/TestDisk"),
    small("PhotoRec", &["photorec"], "RECOVER FILES", "https://www.cgsecurity.org/wiki/PhotoRec"),
    tool("mdadm", &["mdadm"], "RAID", "https://github.com/md-raid-utilities/mdadm"),
    tool("Open-iSCSI", &["iscsiadm"], "SERVER DRIVES", "https://github.com/open-iscsi/open-iscsi"),
    tool("btrfs-progs", &["btrfs"], "RESTORE POINTS", "https://github.com/kdave/btrfs-progs"),
    small("e2fsprogs", &["mkfs.ext4"], "DRIVES", "https://e2fsprogs.sourceforge.net/"),
    small("xfsprogs", &["mkfs.xfs"], "DRIVES", "https://git.kernel.org/pub/scm/fs/xfs/xfsprogs-dev.git/"),
    small("exfatprogs", &["mkfs.exfat"], "VERACRYPT", "https://github.com/exfatprogs/exfatprogs"),
    small("NTFS-3G", &["ntfs-3g", "mount.ntfs-3g"], "AT EACH START", "https://github.com/tuxera/ntfs-3g"),
    small("LVM", &["lvs"], "DRIVES", "https://sourceware.org/lvm2/"),
    tool("Snapper", &["snapper"], "RESTORE POINTS", "http://snapper.io/"),
    tool("Timeshift", &["timeshift"], "BACKUPS", "https://github.com/linuxmint/timeshift"),
    offered(tool("rsync", &["rsync"], "BACKUPS", "https://rsync.samba.org/")),
    offered(tool("rclone", &["rclone"], "BACKUPS", "https://rclone.org/")),
    tool("restic", &["restic"], "ENCRYPTED BACKUPS", "https://restic.net/"),
    small("UrBackup", &["urbackupclientctl"], "BACKUPS", "https://www.urbackup.org/"),
    small("Veeam Agent", &["veeamconfig"], "BACKUPS", "https://www.veeam.com/products/free/linux.html"),
    small("OpenSSH", &["ssh"], "BACKUPS", "https://www.openssh.org/"),
    tool("NetworkManager", &["nmcli"], "NETWORK", "https://networkmanager.dev/"),
    tool("ModemManager", &["mmcli"], "MOBILE MODEM", "https://modemmanager.org/"),
    tool("Nmap", &["nmap"], "DEVICES & PORTS", "https://nmap.org/"),
    tool("Ncat", &["ncat"], "DEVICES & PORTS", "https://nmap.org/ncat/"),
    small("iproute2", &["ip"], "NETWORK", "https://wiki.linuxfoundation.org/networking/iproute2"),
    small("iputils", &["ping"], "NETWORK", "https://github.com/iputils/iputils"),
    small("iw", &["iw"], "NETWORK", "https://wireless.docs.kernel.org/en/latest/en/users/documentation/iw.html"),
    tool("BlueZ", &["bluetoothctl"], "BLUETOOTH", "https://www.bluez.org/"),
    tool("CUPS", &["lpstat"], "PRINTERS", "https://openprinting.github.io/cups/"),
    tool("chrony", &["chronyc"], "DATE & TIME", "https://chrony-project.org/"),
    tool("TuneD", &["tuned-adm"], "POWER", "https://tuned-project.org/"),
    tool("power-profiles-daemon", &["powerprofilesctl"], "POWER", "https://gitlab.freedesktop.org/upower/power-profiles-daemon"),
    tool("TLP", &["tlp-stat"], "POWER", "https://linrunner.de/tlp/"),
    small("thermald", &["thermald"], "POWER", "https://github.com/intel/thermal_daemon"),
    offered(tool("PowerTOP", &["powertop"], "POWER", "https://github.com/fenrus75/powertop")),
    tool("PipeWire", &["pw-dump"], "CAMERA AND MIC", "https://pipewire.org/"),
    small("WirePlumber", &["wpctl"], "SYSTEM INFO", "https://pipewire.pages.freedesktop.org/wireplumber/"),
    small("PulseAudio", &["pactl"], "CAMERA AND MIC", "https://www.freedesktop.org/wiki/Software/PulseAudio/"),
    tool("Flatpak", &["flatpak"], "INSTALLED APPS", "https://flatpak.org/"),
    tool("Snap", &["snap"], "INSTALLED APPS", "https://snapcraft.io/"),
    tool("Docker", &["docker"], "CONTAINERS", "https://www.docker.com/"),
    tool("Distrobox", &["distrobox"], "CONTAINERS", "https://distrobox.it/"),
    tool("Podman", &["podman"], "CONTAINERS", "https://podman.io/"),
    small("Git", &["git"], "DEVELOPER FILES", "https://git-scm.com/"),
    offered(tool("fwupd", &["fwupdmgr"], "CHECK-UP", "https://fwupd.org/")),
    offered(tool(TOPGRADE, &[topgrade::ID], "CHECK-UP", topgrade::LINK)),
    tool("systemd", &["systemctl"], "STARTUP", "https://systemd.io/"),
    small("cronie", &["crontab"], "TIMERS", "https://github.com/cronie-crond/cronie"),
    tool("fail2ban", &["fail2ban-client"], "BLOCKED ADDRESSES", "https://github.com/fail2ban/fail2ban"),
    tool("CrowdSec", &["cscli"], "BLOCKED ADDRESSES", "https://www.crowdsec.net/"),
    tool("OpenSnitch", &["opensnitchd"], "ONLINE ACCESS", "https://github.com/evilsocket/opensnitch"),
    tool("Suricata", &["suricata"], "NETWORK ALERTS", "https://suricata.io/"),
    small("suricata-update", &["suricata-update"], "NETWORK ALERTS", "https://github.com/OISF/suricata-update"),
    tool("USBGuard", &["usbguard"], "USB DEVICES", "https://usbguard.github.io/"),
    tool("AIDE", &["aide"], "CHANGED FILES", "https://aide.github.io/"),
    tool("Lynis", &["lynis"], "SYSTEM AUDIT", "https://cisofy.com/lynis/"),
    tool("Linux Audit", &["auditctl"], "AUDIT LOG", "https://github.com/linux-audit/audit-userspace"),
    small("debsecan", &["debsecan"], "KNOWN HOLES", "https://salsa.debian.org/debian/debsecan"),
    small("arch-audit", &["arch-audit"], "KNOWN HOLES", "https://gitlab.archlinux.org/archlinux/arch-audit"),
    small("Gentoolkit", &["glsa-check"], "KNOWN HOLES", "https://wiki.gentoo.org/wiki/Gentoolkit"),
    tool("Bubblewrap", &["bwrap"], "SANDBOXES", "https://github.com/containers/bubblewrap"),
    tool("SELinux tools", &["semanage"], "BLOCKED PROGRAMS", "https://github.com/SELinuxProject/selinux"),
    tool("AppArmor", &["aa-status"], "BLOCKED PROGRAMS", "https://apparmor.net/"),
    small("GnuPG", &["gpg"], "VIRUS SCAN", "https://gnupg.org/"),
    small("curl", &["curl"], "SOFTWARE SOURCES", "https://curl.se/"),
    tool("DNF", &["dnf"], "CHECK-UP", "https://github.com/rpm-software-management/dnf5"),
    small("RPM", &["rpm"], "CHECK-UP", "https://rpm.org/"),
    small("rpm-ostree", &["rpm-ostree"], "CHECK-UP", "https://coreos.github.io/rpm-ostree/"),
    tool("APT", &["apt-get"], "CHECK-UP", "https://salsa.debian.org/apt-team/apt"),
    small("dpkg", &["dpkg-query"], "CHECK-UP", "https://www.dpkg.org/"),
    tool("Pacman", &["pacman"], "CHECK-UP", "https://pacman.archlinux.page/"),
    small("pacman-contrib", &["checkupdates"], "CHECK-UP", "https://gitlab.archlinux.org/pacman/pacman-contrib"),
    tool("Zypper", &["zypper"], "CHECK-UP", "https://github.com/openSUSE/zypper"),
    small("apk", &["apk"], "SYSTEM INFO", "https://gitlab.alpinelinux.org/alpine/apk-tools"),
    small("XBPS", &["xbps-query"], "SYSTEM INFO", "https://github.com/void-linux/xbps"),
    small("NVIDIA driver", &["nvidia-smi"], "SYSTEM INFO", "https://www.nvidia.com/en-us/drivers/unix/"),
    small("Mesa demos", &["glxinfo"], "SYSTEM INFO", "https://gitlab.freedesktop.org/mesa/demos"),
    small("Vulkan-Tools", &["vulkaninfo"], "SYSTEM INFO", "https://github.com/KhronosGroup/Vulkan-Tools"),
    small("dmidecode", &["dmidecode"], "SYSTEM INFO", "https://www.nongnu.org/dmidecode/"),
    small("tpm2-tools", &["tpm2_getcap"], "DRIVES", "https://github.com/tpm2-software/tpm2-tools"),
    small("mokutil", &["mokutil"], "SECURE BOOT", "https://github.com/lcp/mokutil"),
    small("akmods", &["akmods"], "SECURE BOOT", "https://rpmfusion.org/Packaging/KernelModules/Akmods"),
    small("DKMS", &["dkms"], "SECURE BOOT", "https://github.com/dkms-project/dkms"),
    small("dracut", &["dracut"], "REPAIRS", "https://github.com/dracut-ng/dracut-ng"),
    small("mkinitcpio", &["mkinitcpio"], "REPAIRS", "https://gitlab.archlinux.org/archlinux/mkinitcpio/mkinitcpio"),
    small("initramfs-tools", &["update-initramfs"], "REPAIRS", "https://salsa.debian.org/kernel-team/initramfs-tools"),
    small("sdbootutil", &["sdbootutil"], "REPAIRS", "https://github.com/openSUSE/sdbootutil"),
    small("limine-entry-tool", &["limine-mkinitcpio"], "REPAIRS", "https://gitlab.com/Zesko/limine-entry-tool"),
    small("GRUB", &["grub2-editenv"], "RESTORE POINTS", "https://www.gnu.org/software/grub/"),
    small("grubby", &["grubby"], "SYSTEM INFO", "https://github.com/rhboot/grubby"),
    small("kmod", &["modinfo"], "SECURE BOOT", "https://github.com/kmod-project/kmod"),
    small("shadow", &["useradd"], "ACCOUNTS", "https://github.com/shadow-maint/shadow"),
    small("acl", &["setfacl"], "VIRUS SCAN", "https://savannah.nongnu.org/projects/acl/"),
    small("CopyQ", &["copyq"], "CLIPBOARD", "https://hluk.github.io/CopyQ/"),
    small("cliphist", &["cliphist"], "CLIPBOARD", "https://github.com/sentriz/cliphist"),
    small("clipman", &["clipman"], "CLIPBOARD", "https://github.com/chmouel/clipman"),
    small("GPaste", &["gpaste-client"], "CLIPBOARD", "https://github.com/Keruspe/GPaste"),
    small("Qt", &["qdbus6", "qdbus-qt6", "qdbus"], "CLIPBOARD", "https://www.qt.io/"),
    small("Azure CLI", &["az"], "CLEAN UP", "https://github.com/Azure/azure-cli"),
    small("Baloo", &["balooctl6", "balooctl"], "CHECK-UP", "https://invent.kde.org/frameworks/baloo"),
    small("KScreen", &["kscreen-doctor"], "SYSTEM INFO", "https://invent.kde.org/plasma/libkscreen"),
    small("Xfconf", &["xfconf-query"], "SYSTEM INFO", "https://docs.xfce.org/xfce/xfconf/start"),
    small("Steam", &["steam"], "GAMES", "https://store.steampowered.com/about/"),
    small("Lutris", &["lutris"], "GAMES", "https://lutris.net/"),
    small("Heroic", &["heroic"], "GAMES", "https://heroicgameslauncher.com/"),
    small("Bottles", &["bottles"], "GAMES", "https://usebottles.com/"),
    small("Wine", &["wine"], "WINETRICKS", "https://www.winehq.org/"),
    tool("Winetricks", &["winetricks"], "WINETRICKS", "https://github.com/Winetricks/winetricks"),
    tool("Protontricks", &["protontricks"], "WINETRICKS", "https://github.com/Matoking/protontricks"),
    tool("gamescope", &["gamescope"], "GAMES", "https://github.com/ValveSoftware/gamescope"),
    tool("MangoHud", &["mangohud"], "PERFORMANCE", "https://github.com/flightlessmango/MangoHud"),
    small("YAD", &["yad"], "GAMES", "https://github.com/v1cont/yad"),
    small("GameMode", &["gamemoderun"], "GAMES", "https://github.com/FeralInteractive/gamemode"),
    small("polkit", &["pkexec"], "", "https://github.com/polkit-org/polkit"),
    small("D-Bus", &["dbus-send"], "", "https://www.freedesktop.org/wiki/Software/dbus/"),
    small("GLib", &["gdbus"], "", "https://gitlab.gnome.org/GNOME/glib"),
    small("util-linux", &["lsblk"], "", "https://github.com/util-linux/util-linux"),
    small("GNU coreutils", &["cat"], "", "https://www.gnu.org/software/coreutils/"),
    small("GNU C Library", &["getent"], "", "https://www.gnu.org/software/libc/"),
    small("GNU diffutils", &["cmp"], "WRITE A USB STICK", "https://www.gnu.org/software/diffutils/"),
    small("gzip", &["gzip"], "UNDO AN UPDATE", "https://www.gnu.org/software/gzip/"),
    small("procps-ng", &["sysctl"], "KERNEL SETTINGS", "https://gitlab.com/procps-ng/procps"),
    small("libnotify", &["notify-send"], "ALERTS", "https://gitlab.gnome.org/GNOME/libnotify"),
    small("fontconfig", &["fc-match"], "", "https://www.freedesktop.org/wiki/Software/fontconfig/"),
    small("xdg-utils", &["xdg-open"], "", "https://www.freedesktop.org/wiki/Software/xdg-utils/"),
    small("xdg-user-dirs", &["xdg-user-dir"], "", "https://www.freedesktop.org/wiki/Software/xdg-user-dirs/"),
    small("desktop-file-utils", &["update-desktop-database"], "SETTINGS", "https://www.freedesktop.org/wiki/Software/desktop-file-utils/"),
    small("KService", &["kbuildsycoca6", "kbuildsycoca5"], "SETTINGS", "https://invent.kde.org/frameworks/kservice"),
    small("Zenity", &["zenity"], "", "https://gitlab.gnome.org/GNOME/zenity"),
    small("KDialog", &["kdialog"], "", "https://invent.kde.org/utilities/kdialog"),
    small("xmessage", &["xmessage"], "", "https://gitlab.freedesktop.org/xorg/app/xmessage"),
];

/// What is inside the app itself. All its parts are in its list of licenses.
const INSIDE: &[(&str, &str)] = &[
    ("Rust", "https://www.rust-lang.org/"),
    ("egui", "https://github.com/emilk/egui"),
    ("SQLite", "https://sqlite.org/"),
    ("AWS-LC", "https://github.com/aws/aws-lc"),
    ("musl", "https://musl.libc.org/"),
    ("DejaVu", "https://dejavu-fonts.github.io/"),
];

/// A program of others in the list for everybody.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub name: &'static str,
    /// Where the app uses it, in the language of the user.
    pub place: String,
    pub link: &'static str,
}

/// Everything of others that the app uses, by name.
pub fn all() -> Vec<Listed> {
    let place = |part: &str| if part.is_empty() { tr!("Several pages") } else { words::page_name(part) };
    let own = TOOLS.iter().map(|tool| Listed { name: tool.name, place: place(tool.part), link: tool.link });
    let games = gametools::ALL.iter().map(|item| Listed { name: item.name, place: words::page_name("GAMES"), link: item.page });
    let inside = INSIDE.iter().map(|(name, link)| Listed { name, place: tr!("Inside the app"), link });
    let mut all: Vec<Listed> = own.chain(games).chain(inside).collect();
    all.sort_by_key(|one| one.name.to_lowercase());
    all
}

/// Who brings it up to date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum From {
    System,
    Snap,
    /// Nobody here: it was put there by hand, or came with the image of the system.
    Nobody,
}

impl From {
    fn words(self, pm: Pm) -> String {
        match self {
            From::System => pm.word().into(),
            From::Snap => "Snap".into(),
            From::Nobody if pm == Pm::None => tr!("part of the system"),
            From::Nobody => tr!("not from a package"),
        }
    }
    fn letter(self) -> &'static str {
        match self {
            From::System => "system",
            From::Snap => "snap",
            From::Nobody => "",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Here {
    pub name: &'static str,
    pub part: &'static str,
    /// "" when nobody knows.
    pub version: String,
    /// The version that waits. "": none.
    pub newer: String,
    pub from: From,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Looked {
    pub tools: Vec<Here>,
    /// Names of some that aren't here, and what they would be for.
    pub missing: Vec<(&'static str, &'static str)>,
    /// Why nobody knows about newer ones, for each source that didn't say.
    pub notes: Vec<String>,
    /// One of them could answer later, such as when the PC is online again.
    pub again: bool,
}

fn watched() -> impl Iterator<Item = &'static Tool> {
    TOOLS.iter().filter(|tool| tool.watched)
}

fn named(name: &str) -> Option<&'static Tool> {
    TOOLS.iter().find(|tool| tool.name == name)
}

/// Without the number in front that only sorts versions: "1:2.4-1".
fn plain(version: &str) -> String {
    let version = version.split_once(':').filter(|(epoch, _)| epoch.bytes().all(|b| b.is_ascii_digit())).map_or(version, |(_, rest)| rest);
    printable(version, LONGEST)
}

/// The versions of installed packages.
fn versions(pc: &Pc, pm: Pm, packages: &BTreeSet<&str>) -> BTreeMap<String, String> {
    let ask: &[&str] = match pm {
        Pm::Dnf | Pm::Zypper | Pm::None => &["rpm", "-q", "--qf", "%{NAME} %{VERSION}-%{RELEASE}\n"],
        Pm::Apt => &["dpkg-query", "-W", "-f", "${Package} ${Version}\n"],
        Pm::Pacman => &["pacman", "-Q"],
    };
    if packages.is_empty() {
        return BTreeMap::new();
    }
    let out = pc.run_for(30.0, ask.iter().chain(packages)).1;
    let rows = out.lines().filter_map(|line| line.split_once(' ')).filter(|(name, _)| packages.contains(name));
    rows.map(|(name, version)| (name.into(), plain(version.trim()))).collect()
}

/// What waits, by the name of the package. The lines are "name.arch version", "name version" or "name old -> new".
fn waiting(lines: &[String], pm: Pm) -> BTreeMap<String, String> {
    let one = |line: &String| {
        let mut words = line.split_whitespace();
        let (name, version) = (words.next()?, words.next_back()?);
        let name = if pm == Pm::Dnf { name.rsplit_once('.')?.0 } else { name.split(':').next()? };
        Some((name.to_string(), plain(version)))
    };
    lines.iter().filter_map(one).collect()
}

/// The packages that wait, and their new versions, and whether some can be missing. None: nobody knows.
pub fn newer(pc: &Pc, pm: Pm) -> Option<(BTreeMap<String, String>, bool)> {
    pending_updates(pc, pm).map(|all| (waiting(&all.names, pm), all.lacks))
}

/// The names in the first column of a table of snapd, and the versions in the second.
fn of_snap(out: &str) -> BTreeMap<String, String> {
    let row = |line: &str| {
        let mut words = line.split_whitespace();
        Some((words.next()?.to_string(), plain(words.next()?)))
    };
    out.lines().skip(1).filter_map(row).collect()
}

/// The snap behind a program, whose file is only a link to "snap" itself.
fn snap_of(path: &Path) -> Option<String> {
    let folder = path.parent()?.to_str()?;
    (folder.ends_with("/snap/bin") || folder.ends_with("/snapd/bin")).then(|| path.file_name()?.to_str()?.split('.').next().map(String::from))?
}

/// Why the package manager didn't say what waits, and whether it can say so later.
pub(crate) fn silence(pc: &Pc, pm: Pm) -> (String, bool) {
    match pm {
        Pm::Pacman if !pc.have("checkupdates") => {
            (tr!("Pacman can't look for updates without your password. The package \"pacman-contrib\" adds that."), false)
        }
        Pm::Zypper if preview::zypper_looked(pc).is_none() => (preview::never(), false),
        Pm::Zypper => (tr!("Zypper didn't answer. Most of the time another program is using it at that moment."), true),
        Pm::Apt if preview::looked(pc).is_none() => (preview::never(), false),
        Pm::None if preview::one_image(pc).is_none() => (preview::unknown(), false),
        Pm::None => (tr!("On this system the tools come with the image of the whole system, and are updated with it."), false),
        _ => (preview::offline(), true),
    }
}

/// Only root can ask for news with these two, so what they say can be old.
fn age(pc: &Pc, pm: Pm) -> Option<String> {
    let at = match pm {
        Pm::Apt => preview::looked(pc),
        Pm::Zypper => preview::zypper_looked(pc),
        _ => return None,
    };
    let Some(at) = at else { return Some(preview::never()) };
    let when = preview::when(pc, at);
    (pc.now() - at >= 86400.0).then(|| {
        tr!("This is as of the last time the system looked for updates: {when}. The update step looks again first, so there can be more.", when)
    })
}

/// What is here, without a question to anybody else.
fn here(pc: &Pc, pm: Pm) -> Vec<(Here, String)> {
    let wider = topgrade::wider(pc);
    let from = |tool: &Tool| if tool.name == TOPGRADE { &wider } else { pc };
    let paths: Vec<(&Tool, PathBuf)> = watched().filter_map(|t| Some((t, t.programs.iter().find_map(|name| from(t).which(name))?))).collect();
    let files: Vec<PathBuf> = paths.iter().filter(|(_, path)| snap_of(path).is_none()).map(|(_, path)| path.clone()).collect();
    // the image of a system is made of packages of rpm too, but nobody updates them one by one
    let owners = apps::packages_of(pc, &files, if pm == Pm::None && pc.have("rpm") { Pm::Dnf } else { pm });
    let known = versions(pc, pm, &owners.values().map(String::as_str).collect());
    let snaps = if paths.iter().any(|(_, path)| snap_of(path).is_some()) { of_snap(&pc.run_for(30.0, ["snap", "list"]).1) } else { BTreeMap::new() };
    let mut found = vec![];
    for (tool, path) in &paths {
        let one = |version: Option<&String>, from| Here {
            name: tool.name,
            part: tool.part,
            version: version.cloned().unwrap_or_default(),
            newer: String::new(),
            from,
        };
        found.push(match (snap_of(path), owners.get(path)) {
            (Some(snap), _) => (one(snaps.get(&snap), From::Snap), snap),
            (None, Some(package)) => (one(known.get(package), if pm == Pm::None { From::Nobody } else { From::System }), package.clone()),
            (None, None) => {
                let program = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
                (one(Some(&odd::version(from(tool), &program)), From::Nobody), program)
            }
        });
    }
    found
}

/// Looks for all of them, and asks for newer versions. That goes online and can take a minute.
pub fn look(pc: &Pc, system: &System) -> Looked {
    let pm = system.pm;
    let (mut found, mut notes, mut again) = (here(pc, pm), vec![], false);
    let from = |found: &[(Here, String)], from| found.iter().any(|(tool, _)| tool.from == from);
    let mut news: BTreeMap<From, BTreeMap<String, String>> = BTreeMap::new();
    if from(&found, From::System) || pm == Pm::None {
        match newer(pc, pm) {
            Some((all, lacks)) => {
                news.insert(From::System, all);
                notes.extend(age(pc, pm));
                notes.extend(lacks.then(preview::some_sources));
                again |= lacks;
            }
            None => {
                let (why, later) = silence(pc, pm);
                notes.push(why);
                again |= later;
            }
        }
    }
    if from(&found, From::Snap) {
        let (code, out) = pc.run_for(60.0, ["snap", "refresh", "--list"]);
        match code {
            0 => drop(news.insert(From::Snap, of_snap(&out))),
            _ => {
                notes.push(tr!("Snap updates couldn't be looked up."));
                again = true;
            }
        }
    }
    for (tool, package) in &mut found {
        let newer = news.get(&tool.from).and_then(|all| all.get(package)).cloned();
        tool.newer = newer.unwrap_or_default();
    }
    let unknown: Vec<&str> = found.iter().filter(|(tool, _)| tool.from == From::Nobody && pm != Pm::None).map(|(tool, _)| tool.name).collect();
    if found.len() > 3 && unknown.len() == found.len() {
        // not even one of the system's own programs: it didn't answer
        notes.push(tr!("The package manager didn't say which packages these tools come from, so nothing is known about newer ones."));
        again = true;
    } else if !unknown.is_empty() {
        notes.push(tr!("Not from a package, so nobody here knows whether there is a newer one: {names}.", names = unknown.join(", ")));
    }
    if found.iter().any(|(tool, _)| tool.from == From::Snap && !tool.newer.is_empty()) {
        notes.push(tr!("Snap installs its updates by itself."));
    }
    let missing = |tool: &&Tool| tool.offered && !found.iter().any(|(here, _)| here.name == tool.name);
    let missing = TOOLS.iter().filter(missing).map(|tool| (tool.name, tool.part)).collect();
    let mut tools: Vec<Here> = found.into_iter().map(|(tool, _)| tool).collect();
    tools.sort_by_key(|tool| (tool.newer.is_empty(), tool.name.to_lowercase()));
    Looked { tools, missing, notes, again }
}

impl Here {
    /// "ClamAV 1.4.3 -> 1.4.4"
    pub fn change(&self) -> String {
        match self.version.as_str() {
            "" => format!("{} -> {}", self.name, self.newer),
            version => format!("{} {version} -> {}", self.name, self.newer),
        }
    }
}

impl Looked {
    pub fn newer(&self) -> impl Iterator<Item = &Here> {
        self.tools.iter().filter(|tool| !tool.newer.is_empty())
    }

    /// In a sentence or two.
    pub fn summary(&self) -> String {
        let (all, newer) = (self.tools.len(), self.newer().map(Here::change).collect::<Vec<_>>());
        let mut text = match () {
            () if all == 0 => tr!("None of the tools that Tux Crew works with was found."),
            () if !newer.is_empty() => {
                let head = trn!(
                    "{n} of the {all} tools that Tux Crew works with has an update:",
                    "{n} of the {all} tools that Tux Crew works with have an update:",
                    newer.len(),
                    all
                );
                format!("{head} {}.", newer.join(", "))
            }
            () if self.notes.is_empty() => {
                trn!("The only tool here that Tux Crew works with is up to date.", "The {n} tools that Tux Crew works with are up to date.", all)
            }
            () => trn!("{n} tool that Tux Crew works with is installed.", "{n} tools that Tux Crew works with are installed.", all),
        };
        for note in &self.notes {
            text += " ";
            text += note;
        }
        text
    }

    /// All of them, one in a line.
    pub fn details(&self, pm: Pm) -> String {
        let line = |tool: &Here| {
            let what = match (tool.newer.is_empty(), tool.version.as_str()) {
                (false, _) => tool.change(),
                (true, version) => format!("{} {version}", tool.name).trim_end().to_string(),
            };
            format!("  {what} ({}, {})", words::page_name(tool.part), tool.from.words(pm))
        };
        let mut lines = vec![];
        for (title, waits) in [(tr!("With an update:"), true), (tr!("Installed:"), false)] {
            let rows: Vec<String> = self.tools.iter().filter(|tool| tool.newer.is_empty() != waits).map(line).collect();
            if !rows.is_empty() {
                lines.extend([vec![title], rows, vec![String::new()]].concat());
            }
        }
        if !self.missing.is_empty() {
            lines.push(tr!("Not installed. Tux Crew works without them, only these pages can do less:"));
            lines.extend(self.missing.iter().map(|(name, part)| {
                let link = if *name == TOPGRADE { format!(": {}", topgrade::LINK) } else { String::new() }; // few systems have a package of it
                format!("  {name} ({}){link}", words::page_name(part))
            }));
        }
        lines.join("\n").trim_end().into()
    }

    /// The steps that bring them up to date. Single packages can't be updated without the rest: on some systems that breaks others.
    pub fn steps(&self, pc: &Pc, system: &System) -> Vec<Fix> {
        let all = fixes::available_fixes(pc, system, &[]).0;
        let names: Vec<String> = self.newer().filter(|tool| tool.from == From::System).map(|tool| format!("  {}", tool.change())).collect();
        let note = tr!(
            "This installs all updates that wait on this system, not only those of the tools, because single ones could break others. Among them:"
        );
        let fix = all.into_iter().find(|fix| fix.id == "upgrade").filter(|_| !names.is_empty());
        fix.map(|fix| Fix { confirm: format!("{note}\n\n{}", names.join("\n")), ..fix }).into_iter().collect()
    }
}

// ---------- once a day ------------------------------------------------------------

/// Names of settings: when they were looked at the last time, and what was found.
const ASKED: &str = "tools-asked";
const FOUND: &str = "tools-found";

/// Goes with the question for a new version of Tux Crew.
pub fn due(settings: &Settings, now: f64) -> bool {
    updates::due_since(settings, ASKED, now)
}

pub fn remember(settings: &Settings, looked: &Looked, now: f64) {
    if !looked.again {
        settings.set(ASKED, &(now as i64).to_string());
    }
    let mut rows: Vec<Value> = looked.newer().map(|t| json!([t.name, t.version, t.newer, t.from.letter()])).collect();
    if looked.again {
        // somebody didn't answer, which is no reason to forget what was known
        let old = found(settings).into_iter().filter(|old| !looked.newer().any(|t| t.name == old[0]));
        rows.extend(old.map(|old| json!(old)));
    }
    settings.set(FOUND, &if rows.is_empty() { String::new() } else { Value::from(rows).to_string() });
}

/// What was found before.
pub type Found = Vec<[String; 4]>;

pub fn found(settings: &Settings) -> Found {
    settings.get(FOUND).and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

/// What of it still waits. The updates can have been installed elsewhere meanwhile.
pub fn known(pc: &Pc, system: &System, rows: Found) -> Looked {
    let mut tools: Vec<Here> = here(pc, system.pm).into_iter().map(|(tool, _)| tool).collect();
    for [name, old, new, from] in rows {
        let same = |tool: &&mut Here| named(&name).is_some_and(|t| t.name == tool.name) && tool.version == old && tool.from.letter() == from;
        if let Some(tool) = tools.iter_mut().find(same) {
            tool.newer = printable(&new, LONGEST);
        }
    }
    tools.sort_by_key(|tool| (tool.newer.is_empty(), tool.name.to_lowercase()));
    Looked { tools, ..Looked::default() }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::cleanup::made_up::Home;

    type Programs = Vec<(&'static str, i32, &'static str)>;

    /// A PC with these programs in /usr/bin, or where their name says, and these answers.
    fn pc(files: &[&str], answers: Programs) -> (Home, Pc, Arc<Mutex<Vec<String>>>) {
        let home = Home::new();
        let mut folders = BTreeSet::from([home.pc.path("/usr/bin")]);
        for file in files {
            let file = if file.starts_with('/') { home.pc.path(file) } else { home.pc.path("/usr/bin").join(file) };
            folders.insert(file.parent().unwrap().into());
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "#!/bin/sh\nexit 1\n").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let asked = Arc::new(Mutex::new(vec![]));
        let log = asked.clone();
        let pc = home.pc.clone().with_env("PATH", std::env::join_paths(folders).unwrap()).answers(move |cmd| {
            let whole = cmd.join(" ");
            log.lock().unwrap().push(whole.clone());
            // who has a file: the package is called like the program
            if whole.starts_with("rpm -qf") {
                let names =
                    cmd[4..].iter().map(|path| path.rsplit_once('/').unwrap().1.replace("firewall-cmd", "firewalld").replace("clamscan", "clamav"));
                return Some((0, names.map(|name| name + "\n").collect()));
            }
            answers.iter().find(|(start, ..)| whole.starts_with(start)).map(|(_, code, out)| (*code, out.to_string()))
        });
        (home, pc, asked)
    }

    fn on(pm: Pm) -> System {
        System { pm, ..System::default() }
    }

    const FEDORA: [(&str, i32, &str); 2] = [
        ("rpm -q --qf", 0, "clamav 1.4.3-1.fc45\nfirewalld 2.4.1-1.fc45\ndnf 5.4.10.0-1.fc45\n"),
        ("dnf check-upgrade", 100, "clamav.x86_64      1.4.4-1.fc45     updates\nkernel.x86_64    7.0.1-1.fc45  updates\n"),
    ];

    #[test]
    fn what_waits_for_them_in_the_sources_of_the_system() {
        let (_home, pc, _) = pc(&["clamscan", "firewall-cmd", "dnf"], FEDORA.into());
        let looked = look(&pc, &on(Pm::Dnf));
        assert_eq!(
            looked.tools.iter().map(|t| (t.name, &t.version[..], &t.newer[..])).collect::<Vec<_>>(),
            [("ClamAV", "1.4.3-1.fc45", "1.4.4-1.fc45"), ("DNF", "5.4.10.0-1.fc45", ""), ("firewalld", "2.4.1-1.fc45", "")]
        );
        assert_eq!(looked.summary(), "1 of the 3 tools that Tux Crew works with has an update: ClamAV 1.4.3-1.fc45 -> 1.4.4-1.fc45.");
        let details = looked.details(Pm::Dnf);
        assert!(
            details.starts_with(
                "With an update:\n  ClamAV 1.4.3-1.fc45 -> 1.4.4-1.fc45 (Virus scan, dnf)\n\nInstalled:\n  DNF 5.4.10.0-1.fc45 (Check-up, dnf)"
            ),
            "{details}"
        );
        assert!(details.contains("Not installed.") && details.contains("  smartmontools (Drives)"), "{details}");
        assert!(details.contains("  Topgrade (Check-up): https://github.com/topgrade-rs/topgrade"), "{details}");
        let steps = looked.steps(&pc, &on(Pm::Dnf));
        assert_eq!(steps.iter().map(|fix| &fix.id[..]).collect::<Vec<_>>(), ["upgrade"]);
        assert!(steps[0].confirm.contains("not only those of the tools") && steps[0].confirm.ends_with("\n  ClamAV 1.4.3-1.fc45 -> 1.4.4-1.fc45"));
    }

    #[test]
    fn nothing_waits_and_nobody_answers() {
        let mut answers: Programs = FEDORA.into();
        answers[1] = ("dnf check-upgrade", 0, "");
        let (_home, one, _) = pc(&["clamscan", "firewall-cmd", "dnf"], answers.clone());
        let looked = look(&one, &on(Pm::Dnf));
        assert_eq!(looked.summary(), "The 3 tools that Tux Crew works with are up to date.");
        assert!(looked.steps(&one, &on(Pm::Dnf)).is_empty());
        answers[1] = ("dnf check-upgrade", 1, "");
        let (_home, two, _) = pc(&["clamscan", "firewall-cmd", "dnf"], answers);
        let summary = look(&two, &on(Pm::Dnf)).summary();
        assert_eq!(summary, format!("3 tools that Tux Crew works with are installed. {}", preview::offline()));
        assert!(look(&two, &on(Pm::Dnf)).again);
        let (_home, none, _) = pc(&[], vec![]);
        assert!(look(&none, &on(Pm::Dnf)).summary().starts_with("None of the tools"));
    }

    #[test]
    fn from_snap_and_by_hand() {
        let answers = vec![
            ("snap list", 0, "Name    Version  Rev  Tracking       Publisher  Notes\ndocker  28.4     100  latest/stable  canonical  -\n"),
            ("snap refresh --list", 0, "Name    Version  Rev  Size  Publisher  Notes\ndocker  29.1     120  100MB  canonical  -\n"),
            ("rclone --version", 0, "rclone v1.71.2\n- os/version: x\n"),
            ("dpkg-query -S", 1, ""),
            ("apt-get -s", 0, ""),
        ];
        let (_home, pc, _) = pc(&["flatpak", "/snap/bin/docker", "/usr/local/bin/rclone"], answers);
        let looked = look(&pc, &on(Pm::Apt));
        let all: Vec<_> = looked.tools.iter().map(|t| (t.name, &t.version[..], &t.newer[..], t.from)).collect();
        assert_eq!(all, [("Docker", "28.4", "29.1", From::Snap), ("Flatpak", "", "", From::Nobody), ("rclone", "1.71.2", "", From::Nobody)]);
        let end = "Not from a package, so nobody here knows whether there is a newer one: rclone, Flatpak. Snap installs its updates by itself.";
        assert!(looked.summary().ends_with(end) && !looked.again, "{}", looked.summary());
        assert!(looked.steps(&pc, &on(Pm::Apt)).is_empty()); // Snap does it by itself
    }

    /// Sessions of a desktop often don't know the folder that Cargo puts programs into.
    #[test]
    fn topgrade_from_cargo() {
        let (home, pc, _) = pc(&["apt-get"], vec![("dpkg-query -S", 1, ""), ("topgrade --version", 0, "topgrade 17.6.2\n")]);
        let file = home.put(".cargo/bin/topgrade", "#!/bin/sh\n");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        let found = here(&pc, Pm::Apt).into_iter().map(|(tool, _)| (tool.name, tool.version, tool.from)).collect::<Vec<_>>();
        assert!(found.contains(&("Topgrade", "17.6.2".into(), From::Nobody)), "{found:?}");
    }

    #[test]
    fn old_lists_are_no_answer_of_today() {
        let (_home, pc, _) = pc(&["clamscan"], vec![]);
        let pc = pc.answers(|cmd| match cmd[..2] {
            ["dpkg-query", "-S"] => Some((0, format!("clamav: {}\n", cmd[2]))),
            ["dpkg-query", "-W"] => Some((0, "clamav 1.4.3\n".into())),
            ["apt-get", "-s"] => Some((0, String::new())),
            _ => None,
        });
        assert!(look(&pc, &on(Pm::Apt)).summary().contains("hasn't looked for updates yet"));
        pc.put("/var/lib/apt/lists/x_Packages", "");
        assert!(look(&pc.clone().at(Pc::real().now()), &on(Pm::Apt)).summary().ends_with("is up to date."));
        let said = look(&pc.clone().at(Pc::real().now() + 10.5 * 86400.0), &on(Pm::Apt)).summary();
        assert!(said.contains("looked for updates: 10 days ago") && !said.contains("up to date"), "{said}");
    }

    #[test]
    fn a_system_with_a_package_manager_that_is_not_known() {
        let (_home, pc, _) = pc(&["firewall-cmd"], vec![]);
        assert!(look(&pc, &on(Pm::None)).summary().contains("doesn't know its package manager"));
    }

    #[test]
    fn a_system_that_is_one_image() {
        let (_home, pc, asked) = pc(&["firewall-cmd", "rpm", "bootc"], vec![("rpm -q --qf", 0, "firewalld 2.4.1-1.fc45\n")]);
        pc.put("/run/ostree-booted", "");
        let looked = look(&pc, &on(Pm::None));
        assert_eq!((looked.tools[0].name, &looked.tools[0].version[..], looked.tools[0].from), ("firewalld", "2.4.1-1.fc45", From::Nobody));
        assert!(looked.summary().contains("come with the image of the whole system"), "{}", looked.summary());
        assert!(looked.steps(&pc, &on(Pm::None)).is_empty() && !asked.lock().unwrap().iter().any(|cmd| cmd.contains("check-upgrade")));
    }

    #[test]
    fn lines_of_each_package_manager() {
        let of = |line: &str, pm| waiting(&[line.to_string()], pm).into_iter().next().unwrap();
        let two = |name: &str, version: &str| (name.to_string(), version.to_string());
        assert_eq!(of("python3.11.x86_64 2:3.11.9-1", Pm::Dnf), two("python3.11", "3.11.9-1"));
        assert_eq!(of("smartmontools:amd64 7.5-1", Pm::Apt), two("smartmontools", "7.5-1"));
        assert_eq!(of("clamav 1.4.3-1 -> 1.4.4-1", Pm::Pacman), two("clamav", "1.4.4-1"));
        assert_eq!(of("ufw 0.36-1", Pm::Zypper), two("ufw", "0.36-1"));
        assert!(waiting(&["alone".into()], Pm::Apt).is_empty());
    }

    #[test]
    fn what_was_found_is_forgotten_once_it_is_installed() {
        let (_home, one, _) = pc(&["clamscan", "firewall-cmd", "dnf"], FEDORA.into());
        let (settings, system) = (Settings::of(&one), on(Pm::Dnf));
        assert!(!due(&settings, 1e6));
        settings.turn(updates::AUTO, true);
        assert!(due(&settings, 1e6));
        remember(&settings, &look(&one, &system), 1e6);
        assert!(!due(&settings, 1e6 + 80_000.0) && due(&settings, 1e6 + 90_000.0));
        let again = known(&one, &system, found(&settings));
        assert_eq!(again.newer().map(Here::change).collect::<Vec<_>>(), ["ClamAV 1.4.3-1.fc45 -> 1.4.4-1.fc45"]);
        let mut answers: Programs = FEDORA.into();
        answers[0].2 = "clamav 1.4.4-1.fc45\nfirewalld 2.4.1-1.fc45\n";
        let (_home, two, _) = pc(&["clamscan", "firewall-cmd"], answers);
        assert_eq!(known(&two, &system, found(&settings)).newer().count(), 0);
        let before = found(&settings);
        remember(&settings, &Looked { again: true, ..Looked::default() }, 2e6); // nobody answered
        assert!(before.len() == 1 && found(&settings) == before && due(&settings, 2e6));
        remember(&settings, &Looked::default(), 2e6);
        assert!(found(&settings).is_empty());
    }

    #[test]
    fn each_part_exists() {
        let names: BTreeSet<&str> = TOOLS.iter().map(|tool| tool.name).collect();
        assert_eq!(names.len(), TOOLS.len());
        assert!(TOOLS.iter().all(|tool| tool.part.is_empty() || words::page_name(tool.part) != tool.part || tool.part == "RAID"));
        assert!(TOOLS.iter().all(|tool| !tool.part.is_empty() || !tool.watched));
    }

    #[test]
    fn everybody_finds_the_makers() {
        let all = all();
        let of = |name: &str| all.iter().find(|one| one.name == name).map(|one| (one.place.as_str(), one.link));
        assert_eq!(of("restic"), Some(("Encrypted backups", "https://restic.net/")));
        assert_eq!(of("GLib"), Some(("Several pages", "https://gitlab.gnome.org/GNOME/glib")));
        assert_eq!(of("GE-Proton"), Some(("Games", "https://github.com/GloriousEggroll/proton-ge-custom")));
        assert_eq!(of("egui"), Some(("Inside the app", "https://github.com/emilk/egui")));
        let names: BTreeSet<String> = all.iter().map(|one| one.name.to_lowercase()).collect();
        assert!(names.len() == all.len() && all.is_sorted_by_key(|one| one.name.to_lowercase()));
        let odd: Vec<&Listed> =
            all.iter().filter(|one| !one.link.starts_with("http") || one.link.contains([' ', '|']) || one.name.contains('|')).collect();
        assert!(odd.is_empty(), "{odd:?}");
    }

    /// A program that the source asks for by name, and that isn't in the list: somebody would look for it there.
    #[test]
    fn no_program_is_missing() {
        // other names of some in the list, and what is only asked about to find out what kind of system this is
        const KNOWN: &[&str] = &[
            // kinds of systems and desktops, and what else may be there
            "abroot",
            "transactional-update",
            "bootc",
            "clevis",
            "cron",
            "crond",
            "gnome-shell",
            "plasmashell",
            "xfce4-popup-clipman",
            "python3",
            // coreutils, util-linux, systemd
            "df",
            "head",
            "blkid",
            "findmnt",
            "fstrim",
            "mount",
            "rfkill",
            "sfdisk",
            "umount",
            "unshare",
            "busctl",
            "coredumpctl",
            "journalctl",
            "timedatectl",
            "udevadm",
            // apparmor, audit, lvm, dpkg, clamav, selinux, iptables, akmods, cups, pacman-contrib, tlp
            "apparmor_parser",
            "augenrules",
            "dmsetup",
            "dpkg",
            "freshclam",
            "getsebool",
            "restorecon",
            "setsebool",
            "iptables-save",
            "kmodgenca",
            "lpq",
            "paccache",
            "tlp",
            // more of apt, coreutils, cups, glib, iproute2, iputils, kmod, pacman, pipewire, selinux, shadow, systemd, util-linux
            "apt",
            "apt-config",
            "apt-mark",
            "chown",
            "cp",
            "sync",
            "cancel",
            "cupsenable",
            "gsettings",
            "ss",
            "tracepath",
            "modprobe",
            "pacman-conf",
            "vercmp",
            "pw-metadata",
            "pw-top",
            "setenforce",
            "gpasswd",
            "usermod",
            "bootctl",
            "loginctl",
            "resolvectl",
            "systemd-detect-virt",
            "systemd-escape",
            "lscpu",
            "wipefs",
            // only looked for: what Lutris starts a game with when it is there
            "umu-run",
            // questions of the network check, which aren't programs
            "ask",
            "connect",
            "page",
        ];
        let mut lacking = BTreeSet::new();
        let asks = regex::Regex::new(
            r#"(?x)\b(?:h|pc|self\.pc|bridge\.pc)\.have\("([a-z][\w.+-]*)"\)
            | \bneeds\(&\[([^\]]*)\]
            | \.(?:ask|run|run_for|step|stream)\((?:[\d.]+,\s*(?:&\[\],\s*)?)?&?\[("[a-z][\w.+-]*")"#,
        )
        .unwrap();
        let word = regex::Regex::new(r#""([a-z][\w.+-]*)""#).unwrap();
        let mut folders =
            vec!["base", "crew", "crew-helper", "tux-crew"].into_iter().map(|one| Path::new("..").join(one).join("src")).collect::<Vec<_>>();
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    folders.push(path);
                } else if path.extension().is_some_and(|end| end == "rs") && !path.ends_with("tests.rs") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    let text = text.split("#[cfg(test)]\nmod tests {").next().unwrap();
                    for found in asks.captures_iter(text) {
                        let names = found.get(2).or(found.get(3)).map_or_else(
                            || vec![&found[1]],
                            |all| word.captures_iter(all.as_str()).map(|one| one.get(1).unwrap().as_str()).collect(),
                        );
                        lacking.extend(
                            names
                                .into_iter()
                                .filter(|name| !KNOWN.contains(name) && !TOOLS.iter().any(|tool| tool.programs.contains(name)))
                                .map(String::from),
                        );
                    }
                }
            }
        }
        assert!(lacking.is_empty(), "{lacking:?}");
    }

    #[test]
    fn the_docs_have_the_same_list() {
        let rows: String = all().iter().map(|one| format!("| [{}]({}) | {} |\n", one.name, one.link, one.place)).collect();
        let docs = std::fs::read_to_string("../../docs/tools.md").unwrap_or_default();
        assert!(docs.ends_with(&format!("| Tool | Where the app uses it |\n|---|---|\n{rows}")), "docs/tools.md should end with these rows:\n{rows}");
    }
}
