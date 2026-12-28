// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What kind of system this is.

use std::collections::BTreeMap;
use std::path::Path;

use crate::files;
use crate::pc::Pc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Pm {
    Dnf,
    Apt,
    Pacman,
    Zypper,
    /// None that the app knows, or a system that updates itself as one image.
    #[default]
    None,
}

impl Pm {
    pub fn word(self) -> &'static str {
        match self {
            Pm::Dnf => "dnf",
            Pm::Apt => "apt",
            Pm::Pacman => "pacman",
            Pm::Zypper => "zypper",
            Pm::None => "none",
        }
    }
}

pub fn os_release(pc: &Pc) -> BTreeMap<String, String> {
    let text = pc.read("/etc/os-release").or_else(|| pc.read("/usr/lib/os-release")).unwrap_or_default();
    text.lines().filter_map(|line| line.split_once('=')).map(|(k, v)| (k.trim().into(), v.trim().trim_matches(['"', '\'']).into())).collect()
}

/// A system that updates itself as one image: changing single packages there fails or gets undone.
pub fn is_one_image(pc: &Pc) -> bool {
    pc.exists("/run/ostree-booted")
        || os_release(pc).get("ID").is_some_and(|id| id == "steamos")
        || pc.have("transactional-update")
        || pc.have("abroot")
        || files::read_only(&pc.path("/usr"))
}

/// Must give the same answer as the admin helper, which asks this as well.
pub fn package_manager(pc: &Pc) -> Pm {
    if is_one_image(pc) {
        return Pm::None;
    }
    let release = os_release(pc);
    let word = |name: &str| release.get(name).cloned().unwrap_or_default();
    for word in format!("{} {}", word("ID"), word("ID_LIKE")).split_whitespace() {
        match word {
            "fedora" | "rhel" | "centos" if pc.have("dnf") => return Pm::Dnf,
            "debian" | "ubuntu" if pc.have("apt-get") => return Pm::Apt,
            "arch" if pc.have("pacman") => return Pm::Pacman,
            _ if (matches!(word, "suse" | "sles") || word.starts_with("opensuse")) && pc.have("zypper") => return Pm::Zypper,
            _ => {}
        }
    }
    Pm::None
}

/// Is this a laptop? A wireless mouse has a battery, too, and some laptops give theirs an odd name.
pub fn own_battery(pc: &Pc) -> bool {
    pc.list("/sys/class/power_supply").iter().any(|d| {
        let says = |name: &str| std::fs::read_to_string(d.join(name)).unwrap_or_default();
        says("type").trim() == "Battery" && says("scope").trim() != "Device"
    })
}

/// Does it run on battery now? A USB port isn't asked, because some say "online" when they charge a phone. While one charges the PC, no battery is
/// discharging.
pub fn on_battery(pc: &Pc) -> bool {
    let says = |folder: &Path, name: &str| std::fs::read_to_string(folder.join(name)).unwrap_or_default().trim().to_string();
    let all = pc.list("/sys/class/power_supply");
    let plugged = all.iter().any(|d| says(d, "type") == "Mains" && says(d, "online") == "1");
    // a wireless mouse has a battery, too
    !plugged && all.iter().any(|d| says(d, "type") == "Battery" && says(d, "scope") != "Device" && says(d, "status") == "Discharging")
}

/// Is there a way to the rest of the world? After sleep it takes the wireless network a while. Unknown counts as yes.
pub fn online(pc: &Pc) -> bool {
    let Some(routes) = pc.read("/proc/net/route") else { return true };
    let v6 = pc.read("/proc/net/ipv6_route").unwrap_or_default();
    let is_way_out = |row: &str| {
        let words: Vec<&str> = row.split_whitespace().collect();
        words.first().is_some_and(|to| to.len() == 32 && to.bytes().all(|b| b == b'0')) && words.get(1) == Some(&"00") && words.last() != Some(&"lo")
    };
    routes.lines().skip(1).any(|row| row.split_whitespace().nth(1) == Some("00000000")) || v6.lines().any(is_way_out)
}

/// Such as "ubuntu:GNOME". A window manager that was started by hand often sets only the second one, or none.
pub fn desktop(pc: &Pc) -> String {
    ["XDG_CURRENT_DESKTOP", "XDG_SESSION_DESKTOP"].iter().filter_map(|name| pc.env(name)).find(|names| !names.is_empty()).unwrap_or_default()
}

pub fn has_systemd(pc: &Pc) -> bool {
    pc.exists("/run/systemd/system")
}

/// The version of the running kernel.
pub fn kernel(pc: &Pc) -> String {
    let said = pc.word("/proc/sys/kernel/osrelease");
    if said.is_empty() { nix::sys::utsname::uname().map(|u| u.release().to_string_lossy().into_owned()).unwrap_or_default() } else { said }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct System {
    pub name: String,
    pub pm: Pm,
    pub desktop: String,
    pub root_fs: String,
    pub has_nvidia: bool,
    pub on_battery_hardware: bool,
}

impl System {
    pub fn detect(pc: &Pc) -> System {
        let text = |file: &Path| std::fs::read_to_string(file).unwrap_or_default();
        let nvidia =
            pc.list("/sys/bus/pci/devices").iter().any(|d| text(&d.join("vendor")).trim() == "0x10de" && text(&d.join("class")).starts_with("0x03"));
        System {
            name: os_release(pc).get("PRETTY_NAME").cloned().unwrap_or_else(|| "Linux".into()),
            pm: package_manager(pc),
            desktop: desktop(pc),
            root_fs: pc.run(["findmnt", "-no", "FSTYPE", "/"]).1,
            has_nvidia: nvidia,
            on_battery_hardware: own_battery(pc),
        }
    }

    pub fn is_kde(&self) -> bool {
        self.desktop.to_uppercase().contains("KDE")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pm(release: &str, programs: &'static [&'static str]) -> Pm {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).answers(move |cmd| programs.contains(&cmd[0]).then(|| (0, String::new())));
        pc.put("/etc/os-release", release);
        std::fs::create_dir_all(pc.path("/usr")).unwrap();
        package_manager(&pc)
    }

    #[test]
    fn package_managers() {
        assert_eq!(pm("ID=fedora\n", &["dnf", "apt-get"]), Pm::Dnf);
        assert_eq!(pm("ID=\"almalinux\"\nID_LIKE=\"rhel centos fedora\"\n", &["dnf"]), Pm::Dnf);
        assert_eq!(pm("ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n", &["apt-get"]), Pm::Apt);
        assert_eq!(pm("ID=cachyos\nID_LIKE=arch\n", &["pacman"]), Pm::Pacman);
        assert_eq!(pm("ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"\n", &["zypper"]), Pm::Zypper);
        assert_eq!(pm("ID=\"opensuse-microos\"\nID_LIKE=\"suse opensuse\"\n", &["zypper", "transactional-update"]), Pm::None);
        assert_eq!(pm("ID=steamos\nID_LIKE=arch\n", &["pacman"]), Pm::None);
        assert_eq!(pm("ID=void\n", &["xbps-install"]), Pm::None);
        assert_eq!(pm("ID=fedora\n", &[]), Pm::None);
    }

    #[test]
    fn laptops() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        pc.put("/sys/class/power_supply/hidpp_0/type", "Battery\n");
        pc.put("/sys/class/power_supply/hidpp_0/scope", "Device\n");
        assert!(!own_battery(&pc));
        pc.put("/sys/class/power_supply/CMB0/type", "Battery\n");
        assert!(own_battery(&pc));
    }

    #[test]
    fn a_route_to_the_world() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        assert!(online(&pc)); // not known: don't wait
        let head = "Iface\tDestination\tGateway\n";
        let zeros = "0".repeat(32);
        let v6 = |on: &str| format!("{zeros} 00 {zeros} 00 {} 00000064 00000001 00000000 00000003 {on}\n", "f".repeat(32));
        for (v4, six, there) in [
            (head.to_string(), String::new(), false),
            (format!("{head}wlan0\t0001A8C0\t0\n"), String::new(), false),
            (format!("{head}wlan0\t00000000\t0101A8C0\n"), String::new(), true),
            (head.to_string(), v6("lo"), false),
            (head.to_string(), v6("wlan0"), true),
        ] {
            pc.put("/proc/net/route", &v4);
            pc.put("/proc/net/ipv6_route", &six);
            assert_eq!(online(&pc), there, "{v4}{six}");
        }
    }

    #[test]
    fn on_battery_or_not() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        let put = |name: &str, files: &[(&str, &str)]| {
            files.iter().for_each(|(file, text)| drop(pc.put(&format!("/sys/class/power_supply/{name}/{file}"), format!("{text}\n"))))
        };
        assert!(!on_battery(&pc));
        put("mouse", &[("type", "Battery"), ("scope", "Device"), ("status", "Discharging")]);
        assert!(!on_battery(&pc));
        put("BAT0", &[("type", "Battery"), ("status", "Discharging")]);
        put("usb", &[("type", "USB"), ("online", "1")]);
        assert!(on_battery(&pc));
        put("AC", &[("type", "Mains"), ("online", "1")]);
        assert!(!on_battery(&pc));
    }
}
