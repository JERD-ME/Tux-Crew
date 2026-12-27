// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The settings of the running kernel (sysctl), which file sets them, and the security chip. Only to look at: a wrong value can keep a PC from
//! starting.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::{Page, Section, folder, joined, name_of, text};
use crate::pc::Pc;
use crate::word;

/// The first one counts when two hold a file with the same name.
const PLACES: [&str; 5] = ["/etc/sysctl.d", "/run/sysctl.d", "/usr/local/lib/sysctl.d", "/usr/lib/sysctl.d", "/lib/sysctl.d"];

type Meanings = &'static [(&'static str, &'static str)];
/// The name, what it is about, and what its values mean.
type Known = &'static [(&'static str, &'static str, Meanings)];

const PROTECTION: Known = &[
    ("kernel.randomize_va_space", word!("Memory of programs in random places"), &[("0", "off"), ("1", "partly"), ("2", "on")]),
    ("kernel.kptr_restrict", word!("Kernel addresses hidden"), &[("0", "no"), ("1", "from normal programs"), ("2", "from all")]),
    ("kernel.dmesg_restrict", word!("Kernel messages only for the administrator"), &[("0", "no"), ("1", "yes")]),
    (
        "kernel.yama.ptrace_scope",
        word!("Programs may look into other programs"),
        &[("0", "all of the same user"), ("1", "only into those they started"), ("2", "only the administrator"), ("3", "never")],
    ),
    (
        "kernel.unprivileged_bpf_disabled",
        word!("Small programs in the kernel (BPF) only for the administrator"),
        &[("0", "no"), ("1", "yes, until the next start"), ("2", "yes")],
    ),
    ("kernel.unprivileged_userns_clone", word!("Sandboxes without the administrator"), &[("0", "not allowed"), ("1", "allowed")]),
    ("kernel.apparmor_restrict_unprivileged_userns", word!("Sandboxes only for programs that AppArmor knows"), &[("0", "no"), ("1", "yes")]),
    ("kernel.kexec_load_disabled", word!("Starting another kernel from this one"), &[("0", "allowed"), ("1", "not allowed")]),
    ("kernel.sysrq", word!("Emergency keys (SysRq)"), &[("0", "off"), ("1", "all on")]),
    ("fs.protected_symlinks", word!("Protection against planted links"), &[("0", "off"), ("1", "on")]),
    ("fs.protected_hardlinks", word!("Protection against planted hard links"), &[("0", "off"), ("1", "on")]),
    ("fs.suid_dumpable", word!("Crash files of programs with more rights"), &[("0", "never"), ("1", "always"), ("2", "only for the administrator")]),
    ("net.ipv4.tcp_syncookies", word!("Protection against floods of connections"), &[("0", "off"), ("1", "when needed"), ("2", "always")]),
    (
        "net.ipv4.conf.all.rp_filter",
        word!("Checks where packets come from"),
        &[("0", "off, or set for each network card"), ("1", "strictly"), ("2", "loosely")],
    ),
    ("net.ipv4.conf.all.accept_redirects", word!("Others may change the route"), &[("0", "no"), ("1", "yes")]),
    (
        "net.ipv4.ip_forward",
        word!("Passes on packets of other devices"),
        &[("0", "no"), ("1", "yes, as virtual machines, containers and hotspots need it")],
    ),
];

const SPEED: Known = &[
    ("vm.swappiness", word!("How early memory moves to swap (0 to 200)"), &[]),
    ("vm.vfs_cache_pressure", word!("How early the memory of file names is freed"), &[]),
    ("vm.dirty_ratio", word!("Unwritten data before programs wait, in % of the memory"), &[]),
    ("vm.dirty_background_ratio", word!("Unwritten data before writing starts, in % of the memory"), &[]),
    ("vm.dirty_bytes", word!("Unwritten data before programs wait, in bytes"), &[("0", "the % counts")]),
    ("vm.dirty_background_bytes", word!("Unwritten data before writing starts, in bytes"), &[("0", "the % counts")]),
    ("vm.overcommit_memory", word!("Programs may ask for more memory than there is"), &[("0", "within reason"), ("1", "always"), ("2", "no")]),
    ("vm.max_map_count", word!("Pieces of memory for one program (some games need many)"), &[]),
    ("kernel.sched_autogroup_enabled", word!("Each terminal gets its own share of the processor"), &[("0", "off"), ("1", "on")]),
    ("kernel.split_lock_mitigate", word!("Slows down programs with split locks (some old games)"), &[("0", "off"), ("1", "on")]),
    ("kernel.numa_balancing", word!("Moves memory closer to the processor that uses it"), &[("0", "off"), ("1", "on")]),
    ("kernel.nmi_watchdog", word!("Notices when a core hangs"), &[("0", "off"), ("1", "on")]),
    ("kernel.pid_max", word!("Most processes and threads"), &[]),
    ("fs.file-max", word!("Most open files"), &[("9223372036854775807", "no limit")]),
    ("fs.inotify.max_user_watches", word!("Files that the programs of one user can watch"), &[]),
    ("net.ipv4.tcp_congestion_control", word!("How connections find their speed"), &[]),
    ("net.core.default_qdisc", word!("How packets wait in line"), &[]),
];

/// The file of a setting. As in the files of sysctl: when a slash comes first, the dots belong to the names.
fn place(name: &str) -> PathBuf {
    let swapped = |c: char| match c {
        '.' => '/',
        '/' => '.',
        c => c,
    };
    let by_dots = name.find(['.', '/']).is_none_or(|at| name[at..].starts_with('.'));
    if by_dots { name.chars().map(swapped).collect::<String>().into() } else { name.into() }
}

/// The other way round.
fn name(place: &Path) -> String {
    let swapped = |part: std::path::Component| part.as_os_str().to_string_lossy().replace('.', "/");
    place.components().map(swapped).collect::<Vec<_>>().join(".")
}

fn plain(value: &str) -> String {
    value.lines().map(|line| line.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(", ")
}

/// What it is now. None: it isn't there, or only the administrator can see it.
fn now(pc: &Pc, place: &Path) -> Option<String> {
    let file = pc.path("/proc/sys").join(place);
    // some of them do something when they are read or written, and a mount point would be mounted by it
    std::fs::read(file).ok().map(|bytes| plain(&String::from_utf8_lossy(&bytes)))
}

/// By setting: the value and the file that has the last word.
fn chosen(pc: &Pc) -> BTreeMap<PathBuf, (String, PathBuf)> {
    let mut files: BTreeMap<String, PathBuf> = BTreeMap::new();
    for place in PLACES {
        for file in folder(&pc.path(place)).into_iter().filter(|f| f.extension().is_some_and(|e| e == "conf")) {
            files.entry(name_of(&file)).or_insert_with(|| Path::new(place).join(name_of(&file)));
        }
    }
    let mut order: Vec<PathBuf> = files.into_values().collect();
    let main = PathBuf::from("/etc/sysctl.conf");
    let linked = order.iter().any(|f| pc.path(f).canonicalize().is_ok_and(|to| to.ends_with("etc/sysctl.conf")));
    if !linked && !pc.exists("/run/systemd/system") {
        order.push(main); // systemd only reads it where a link in the folders leads to it
    }
    let mut found = BTreeMap::new();
    for file in order {
        for line in pc.read(&file).unwrap_or_default().lines().map(str::trim).filter(|l| !l.starts_with(['#', ';'])) {
            let Some((name, value)) = line.split_once('=') else { continue };
            found.insert(place(name.trim().trim_start_matches('-')), (plain(value), file.clone()));
        }
    }
    found
}

fn meaning(value: String, meanings: Meanings) -> String {
    match meanings.iter().find(|(word, _)| *word == value) {
        Some((_, says)) => format!("{value} ({says})"),
        None => value,
    }
}

/// Names that say who or where this PC is.
fn private(name: &str) -> bool {
    ["hostname", "domainname", "nodename", "uuid", "boot_id", "secret", "_key"].iter().any(|word| name.contains(word))
}

/// Every setting below a folder. What belongs to single network cards is left out: it is the same for all of them nearly always.
fn below(top: &Path, at: &Path, found: &mut Vec<PathBuf>) {
    for path in folder(&top.join(at)) {
        let here = at.join(name_of(&path));
        let parent = name_of(at);
        let one_card = matches!(parent.as_str(), "conf" | "neigh") && !matches!(name_of(&path).as_str(), "all" | "default");
        match path.symlink_metadata() {
            Ok(about) if about.is_dir() && !one_card && name_of(&path) != "binfmt_misc" => below(top, &here, found),
            Ok(about) if about.is_file() => found.push(here),
            _ => {}
        }
    }
}

pub fn kernel_pages(pc: &Pc) -> Vec<Page> {
    let mut page = Page::new("System", "Kernel settings");
    let s = page.section("Set by a file");
    let from_files = chosen(pc);
    for (place, (value, file)) in &from_files {
        let file = file.display();
        let says = match now(pc, place) {
            _ if place.to_string_lossy().contains(['*', '?', '[']) => format!("{value}, for all that fit, from {file}"),
            Some(now) if now == *value => format!("{now}, from {file}"),
            Some(now) => format!("{now} now, but {file} says {value}"),
            None if pc.path("/proc/sys").join(place).exists() => format!("{value}, from {file}. What it is now, only the administrator can see"),
            None => format!("This kernel doesn't have it. {file} says {value}"),
        };
        if private(&name(place)) { s.add_private(name(place), says) } else { s.add(name(place), says) }
    }
    for (title, known) in [("Protection", PROTECTION), ("Speed and limits", SPEED)] {
        let s = page.section(title);
        for (name, about, meanings) in known {
            if let Some(value) = now(pc, &place(name)).filter(|v| !v.is_empty()) {
                s.add(*about, format!("{}, {name}", meaning(value, meanings)));
            }
        }
    }

    let mut all = Page::new("System", "All kernel settings");
    let top = pc.path("/proc/sys");
    for part in folder(&top).into_iter().filter(|p| p.is_dir()) {
        let mut found = vec![];
        below(&top, Path::new(&name_of(&part)), &mut found);
        let s = all.section(name_of(&part));
        for place in found {
            let value = now(pc, &place).filter(|v| !v.is_empty());
            if private(&name(&place)) { s.add_private(name(&place), value) } else { s.add(name(&place), value) }
        }
    }
    vec![page, all]
}

// ---------- the security chip ---------------------------------------------------

/// "INTC" and other short names that makers write into the chip.
const MAKERS: [(&str, &str); 14] = [
    ("AMD", "AMD"),
    ("ATML", "Atmel"),
    ("BRCM", "Broadcom"),
    ("GOOG", "Google"),
    ("HPE", "HPE"),
    ("IBM", "IBM"),
    ("IFX", "Infineon"),
    ("INTC", "Intel"),
    ("MSFT", "Microsoft"),
    ("NTC", "Nuvoton"),
    ("NTZ", "Nationz"),
    ("QCOM", "Qualcomm"),
    ("STM", "STMicroelectronics"),
    ("SMSN", "Samsung"),
];

/// What tpm2_getcap prints: names with a raw value and a readable one below.
fn properties(out: &str) -> BTreeMap<String, (String, String)> {
    let mut found: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut at = String::new();
    for line in out.lines() {
        let Some((name, value)) = line.split_once(':') else { continue };
        let value = value.trim().trim_matches('"').trim();
        match name.trim() {
            "raw" => found.entry(at.clone()).or_default().0 = value.into(),
            "value" => found.entry(at.clone()).or_default().1 = value.into(),
            name => at = name.into(),
        }
    }
    found
}

pub(super) fn security_chip(pc: &Pc, page: &mut Page) {
    let chip = pc.path("/sys/class/tpm/tpm0");
    let s = page.section("Security chip (TPM)");
    if !chip.exists() {
        s.add("Version", "None found, or off in the BIOS");
        return;
    }
    s.add_always(
        "Version",
        Some(text(&chip.join("tpm_version_major"))).filter(|v| !v.is_empty()).map(|v| if v == "1" { "1.2".into() } else { v + ".0" }),
    );
    let out = if pc.have("tpm2_getcap") { pc.run_for(10.0, ["tpm2_getcap", "properties-fixed"]) } else { (1, String::new()) };
    if out.0 == 0 {
        let known = properties(&out.1);
        let get = |name: &str| known.get(name).map(|(_, value)| value.as_str()).unwrap_or_default();
        let raw = |name: &str| known.get(name).and_then(|(raw, _)| u32::from_str_radix(raw.trim_start_matches("0x"), 16).ok());
        let maker = get("TPM2_PT_MANUFACTURER");
        s.add("Maker", MAKERS.iter().find(|(short, _)| *short == maker).map_or(maker, |(_, name)| name));
        s.add("Model", (1..=4).map(|n| get(&format!("TPM2_PT_VENDOR_STRING_{n}"))).collect::<String>());
        let parts = |n: u32| format!("{}.{}", n >> 16, n & 0xFFFF);
        s.add("Firmware", joined(["TPM2_PT_FIRMWARE_VERSION_1", "TPM2_PT_FIRMWARE_VERSION_2"].iter().filter_map(|n| raw(n)).map(parts), "."));
    }
    s.add("Connected as", text(&chip.join("device/description")));
    s.add("Driver", super::link(&chip.join("device/driver")));
    let banks: Vec<PathBuf> = folder(&chip).into_iter().filter(|f| name_of(f).starts_with("pcr-")).collect();
    s.add("Checksums it can make", joined(banks.iter().map(|b| name_of(b)[4..].to_uppercase()), ", "));
    let unlocks = pc.read("/etc/crypttab").unwrap_or_default().lines().any(|l| !l.trim_start().starts_with('#') && l.contains("tpm2-device="));
    s.add("Unlocks an encrypted drive", unlocks.then_some("Yes, at the start"));

    let Some(bank) = banks.iter().find(|b| name_of(b) == "pcr-sha256").or(banks.last()) else { return };
    measurements(page.section("What it measured at the start (PCR)"), bank);
}

fn measurements(s: &mut Section, bank: &Path) {
    const ABOUT: [(&str, &str); 9] = [
        ("0", "firmware"),
        ("1", "firmware settings"),
        ("2", "firmware of cards"),
        ("4", "boot loader"),
        ("5", "partition table"),
        ("7", "Secure Boot"),
        ("8", "boot loader's commands"),
        ("9", "files the boot loader read"),
        ("14", "keys of the owner (MOK)"),
    ];
    let about: BTreeMap<&str, &str> = ABOUT.into_iter().collect();
    let unused = |value: &str| value.bytes().collect::<BTreeSet<u8>>().len() < 2;
    for file in folder(bank) {
        let (name, value) = (name_of(&file), text(&file).to_lowercase());
        if !unused(&value) {
            let about = about.get(name.as_str()).map(|about| format!(", {about}")).unwrap_or_default();
            s.add_private(format!("PCR {name}{about}"), value); // together they tell this PC from others
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::fake::{bare, made};
    use super::*;

    #[test]
    fn names_and_places() {
        for (name_, path) in [("net.ipv4.ip_forward", "net/ipv4/ip_forward"), ("net/ipv4/conf/eth0.1/forwarding", "net/ipv4/conf/eth0.1/forwarding")]
        {
            assert_eq!(place(name_), Path::new(path));
        }
        assert_eq!(place("net.ipv4.conf.eth0/1.forwarding"), Path::new("net/ipv4/conf/eth0.1/forwarding"));
        assert_eq!(name(Path::new("net/ipv4/conf/eth0.1/forwarding")), "net.ipv4.conf.eth0/1.forwarding");
    }

    #[test]
    fn what_files_say_and_what_is() {
        let made = bare();
        for (file, value) in [
            ("vm/swappiness", "60\n"),
            ("kernel/sysrq", "16\n"),
            ("kernel/dmesg_restrict", "1\n"),
            ("kernel/hostname", "sample-pc\n"),
            ("net/ipv4/tcp_rmem", "4096\t131072\t6291456\n"),
            ("net/ipv4/conf/all/rp_filter", "2\n"),
            ("net/ipv4/conf/enp5s0/rp_filter", "2\n"),
        ] {
            made.put(&format!("/proc/sys/{file}"), value);
        }
        made.put(
            "/usr/lib/sysctl.d/10-a.conf",
            "# a remark\nvm.swappiness = 10\n-kernel.sysrq=16\nnet.ipv4.conf.*.rp_filter = 2\n-net.ipv4.conf.lo\n",
        );
        made.put("/usr/lib/sysctl.d/50-b.conf", "vm.swappiness = 20\n");
        made.put("/etc/sysctl.d/50-b.conf", "vm.swappiness = 30\nkernel.gone = 1\nkernel.dmesg_restrict=1\n");
        let pages = kernel_pages(&made.pc);
        let get = |name: &str| pages[0].value(None, name).unwrap_or_default();
        assert_eq!(get("vm.swappiness"), "60 now, but /etc/sysctl.d/50-b.conf says 30");
        assert_eq!(get("kernel.sysrq"), "16, from /usr/lib/sysctl.d/10-a.conf");
        assert_eq!(get("kernel.gone"), "This kernel doesn't have it. /etc/sysctl.d/50-b.conf says 1");
        assert_eq!(get("net.ipv4.conf.*.rp_filter"), "2, for all that fit, from /usr/lib/sysctl.d/10-a.conf");
        assert_eq!(get("Kernel messages only for the administrator"), "1 (yes), kernel.dmesg_restrict");
        assert_eq!(get("How early memory moves to swap (0 to 200)"), "60, vm.swappiness");
        assert_eq!(pages[1].value(Some("net"), "net.ipv4.tcp_rmem"), Some("4096 131072 6291456"));
        assert_eq!(pages[1].value(Some("net"), "net.ipv4.conf.enp5s0.rp_filter"), None);
        assert!(pages[1].sections.iter().flat_map(|s| &s.rows).any(|r| r.name == "kernel.hostname" && r.private));
    }

    #[test]
    fn the_security_chip() {
        let made = made();
        for (file, text) in [
            ("device/description", "TPM 2.0 Device"),
            ("pcr-sha1/0", &"0".repeat(40)),
            ("pcr-sha256/0", &"AB".repeat(32)),
            ("pcr-sha256/16", &"0".repeat(64)),
        ] {
            made.put(&format!("/sys/class/tpm/tpm0/{file}"), text);
        }
        let out = "TPM2_PT_MANUFACTURER:\n  raw: 0x4E544300\n  value: \"NTC\"\nTPM2_PT_VENDOR_STRING_1:\n  raw: 0x4E504354\n  value: \"NPCT\"\n\
                   TPM2_PT_VENDOR_STRING_2:\n  raw: 0x37357800\n  value: \"75x\"\nTPM2_PT_FIRMWARE_VERSION_1:\n  raw: 0x70002\nTPM2_PT_FIRMWARE_VERSION_2:\n  raw: 0x20000\n";
        let pc = made.pc.clone().programs(&[("tpm2_getcap", 0, ""), ("tpm2_getcap properties-fixed", 0, out)]);
        let mut page = Page::new("Motherboard", "Motherboard");
        security_chip(&pc, &mut page);
        let get = |name: &str| page.value(None, name).unwrap_or_default();
        assert_eq!((get("Version"), get("Maker"), get("Model"), get("Firmware")), ("2.0", "Nuvoton", "NPCT75x", "7.2.2.0"));
        assert_eq!((get("Checksums it can make"), get("Unlocks an encrypted drive")), ("SHA1, SHA256", "Yes, at the start"));
        assert_eq!(page.sections[1].rows.len(), 1);
        assert!(page.sections[1].rows[0].name == "PCR 0, firmware" && page.sections[1].rows[0].private);
    }
}
