// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Do the graphics card and the other built-in devices have a working driver? This only reads: it never loads, installs or changes one.
//!
//! Everything comes from files of the kernel and from what is installed. Only when something looks wrong is the kernel log read too. What can't
//! be read is left out, and what is only likely is called likely.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

pub(crate) use crew_base::signing::is_nvidia_module;

use crate::checks::NEWEST;
use crate::fixes::can_rebuild;
use crate::hwinfo::{self, Names, link, name_of};
use crate::pc::{Pc, in_folder};
use crate::report::Report;
use crate::signing;
use crate::step::Mark;
use crate::system::{Pm, System};
use crate::text::{Version, printable};
use crate::{tr, trn};

const MODULES: [&str; 3] = ["/usr/lib/modules", "/lib/modules", "/run/booted-system/kernel-modules/lib/modules"];
const LIBRARIES: [&str; 6] = [
    "/usr/lib64",
    "/usr/lib/x86_64-linux-gnu",
    "/usr/lib/aarch64-linux-gnu",
    "/usr/lib/x86_64-linux-gnu/nvidia/current",
    "/run/opengl-driver/lib",
    "/usr/lib",
];
/// The first one that has a file of a name counts for that name.
const SETTINGS: [&str; 4] = ["/etc/modprobe.d", "/run/modprobe.d", "/usr/lib/modprobe.d", "/lib/modprobe.d"];
const MAKERS: [(&str, &str); 12] = [
    ("10de", "NVIDIA"),
    ("1002", "AMD"),
    ("1022", "AMD"),
    ("8086", "Intel"),
    ("10ec", "Realtek"),
    ("14e4", "Broadcom"),
    ("14c3", "MediaTek"),
    ("168c", "Qualcomm"),
    ("17cb", "Qualcomm"),
    ("1af4", "Red Hat"),
    ("1b36", "Red Hat"),
    ("15ad", "VMware"),
];
/// Graphics cards that only exist inside a virtual machine: Red Hat (virtio, qxl), VMware, Bochs, VirtualBox, Microsoft, Parallels, Xen
const VIRTUAL: [&str; 8] = ["1af4", "1b36", "15ad", "1234", "80ee", "1414", "1ab8", "5853"];
const SET_ASIDE: [&str; 4] = ["vfio-pci", "pci-stub", "xen-pciback", "pciback"];
/// AMD puts this sound helper into most of its laptop chips. Without a microphone behind it, it never gets a driver.
const NEVER_MIND: (&str, &str) = ("1022", "15e2");
/// simpledrm, efidrm, efifb, vesadrm and vesafb go by these names.
const BASIC: [&str; 3] = ["simple-framebuffer", "efi-framebuffer", "vesa-framebuffer"];

macro_rules! pattern {
    ($name:ident, $text:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($text).expect("a fixed pattern"));
    };
}
pattern!(REFUSED, r"Loading of (?:unsigned module|module with .+) is rejected|Lockdown: .*unsigned module loading is restricted");
pattern!(UNSUPPORTED, r"NVRM:.*(?:is not supported by|Legacy drivers|ignoring the legacy GPU)");

fn gone() -> String {
    tr!("The drivers of the running kernel aren't on the disk anymore. Most likely it was replaced by an update.")
}

fn get_nvidia(pm: Pm) -> String {
    match pm {
        Pm::Dnf => {
            tr!("On Fedora, NVIDIA's own driver comes from RPM Fusion, an extra package source. Other systems of this family have their own way.")
        }
        Pm::Apt => tr!("Ubuntu and Linux Mint have a driver tool for it. On Debian it is in the package source \"non-free\"."),
        Pm::Pacman => tr!(
            "It is in the normal package sources. Which package is right depends on the card and on the kernel, so follow your distro's page about \
             NVIDIA."
        ),
        Pm::Zypper => tr!("On openSUSE it comes from NVIDIA's own package source, which you can add in the software settings."),
        Pm::None => tr!("Install it with your distro's driver tool, or see its help pages about NVIDIA."),
    }
}

/// The package with the files for building drivers.
fn headers(pm: Pm) -> String {
    match pm {
        Pm::Dnf => tr!("the package \"kernel-devel\""),
        Pm::Apt => tr!("the \"linux-headers\" package"),
        Pm::Pacman => tr!("the headers package of your kernel, such as \"linux-headers\""),
        Pm::Zypper => tr!("the package \"kernel-default-devel\""),
        Pm::None => tr!("the headers of your kernel"),
    }
}

fn firmware(pm: Pm) -> String {
    match pm {
        Pm::Dnf => tr!("\"linux-firmware\" and packages that end in \"-firmware\""),
        Pm::Apt => tr!("packages that start with \"linux-firmware\" or \"firmware-\""),
        Pm::Pacman => tr!("packages that start with \"linux-firmware\""),
        Pm::Zypper => tr!("packages that start with \"kernel-firmware\""),
        Pm::None => tr!("the firmware packages of your distro"),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub path: PathBuf,
    /// Class, e.g. 0300 for graphics.
    pub kind: String,
    pub vendor: String,
    /// "" when none has taken it.
    pub driver: String,
    pub name: String,
    /// For a virtual machine.
    pub set_aside: bool,
}

impl Device {
    /// The group that the class is in.
    fn group(&self) -> &str {
        group(&self.kind)
    }
    fn is_graphics(&self) -> bool {
        self.group() == "03"
    }
    fn is_wifi(&self) -> bool {
        self.kind == "0280"
    }
    fn has_network(&self) -> bool {
        ["net", "ieee80211"].iter().any(|name| !in_folder(&self.path.join(name)).is_empty())
    }
}

fn group(kind: &str) -> &str {
    kind.get(..2).unwrap_or_default()
}

struct Finding {
    short: String,
    status: Mark,
    lines: Vec<String>,
    /// The fix "nvidia" can help.
    rebuild: bool,
    /// It doesn't work although it has a driver.
    has_driver: bool,
}

impl Finding {
    fn new(short: String, status: Mark, lines: Vec<String>) -> Finding {
        Finding { short, status, lines, rebuild: false, has_driver: false }
    }
}

/// What the kernel said since the start. None: this account can't read it.
type Log<'a> = Option<&'a [String]>;

// ---------- small readers -----------------------------------------------------

/// Names come from the hardware and the log. This takes out what could move the text around or hide some of it.
fn text(path: &Path) -> String {
    printable(&hwinfo::text(path), 90)
}

/// The first way is quicker, but many systems keep it for the admin.
fn kernel_log(pc: &Pc) -> Option<Vec<String>> {
    let journal = [&["journalctl", "-k", "-b"], &NEWEST[..], &["-o", "short-monotonic", "--no-pager", "-q"]].concat();
    [vec!["dmesg"], journal].into_iter().find_map(|cmd| {
        let (code, out) = pc.run_for(10.0, cmd);
        (code == 0 && !out.is_empty()).then(|| out.lines().map(String::from).collect())
    })
}

// ---------- the devices -------------------------------------------------------

/// What a device is called when its model isn't known. None: one that isn't looked at.
fn kind_name(kind: &str) -> Option<String> {
    Some(match group(kind) {
        "01" => tr!("storage controller"),
        "02" => tr!("network card"),
        "03" => tr!("graphics card"),
        "04" => tr!("sound device"),
        _ => return None,
    })
}

fn short_name(vendor: &str, code: &str, kind: &str, names: &Names) -> String {
    pattern!(COMPANY, r",? (?:Corporation|Corp\.?|Inc\.?|Co\.,? Ltd\.?|Ltd\.?|Semiconductor)(?:[ ,].*)?$");
    pattern!(BRACKETS, r"\[(.+)\]");
    pattern!(LAST_BRACKETS, r" \[[^]]*\]$");
    let known = MAKERS.iter().find(|(id, _)| *id == vendor).map(|(_, name)| name.to_string());
    let listed = || names.vendor(vendor).map(|name| COMPANY.replace(name, "").into_owned()).filter(|name| !name.is_empty());
    let maker = known.or_else(listed).unwrap_or_else(|| tr!("Maker {vendor}", vendor));
    let mut model = names.device(vendor, code).unwrap_or_default();
    if group(kind) == "03" {
        model = BRACKETS.captures(model).and_then(|m| m.get(1)).map_or(model, |inside| inside.as_str());
    }
    let model = LAST_BRACKETS.replace(model, "");
    // "GeForce RTX 4070" as "RTX 4070", but "GeForce 210" stays
    let series = |rest: &&str| ["RTX ", "GTX ", "RT ", "GT "].iter().any(|start| rest.starts_with(start));
    let model = model.strip_prefix("GeForce ").filter(series).unwrap_or(&model);
    let whole = if model.is_empty() {
        let x = kind_name(kind).unwrap_or_else(|| tr!("device"));
        tr!("{maker} {x} (device {code})", maker, x, code)
    } else {
        format!("{maker} {model}")
    };
    printable(&whole, 90)
}

/// The devices where a missing driver matters. Bridges, sensors and many small helpers never have one, so they are left out.
pub fn devices(pc: &Pc) -> Vec<Device> {
    let mut rows = vec![];
    for path in pc.list("/sys/bus/pci/devices") {
        let [kind, vendor, code] = ["class", "vendor", "device"].map(|name| {
            let value = text(&path.join(name));
            value.strip_prefix("0x").unwrap_or(&value).to_string()
        });
        let part_of_another = path.join("physfn").is_symlink();
        if kind_name(&kind).is_some() && (&vendor[..], &code[..]) != NEVER_MIND && !part_of_another {
            rows.push((path, kind.chars().take(4).collect::<String>(), vendor, code));
        }
    }
    if rows.is_empty() {
        return vec![];
    }
    let names = Names::read(pc, "pci.ids");
    let device = |(path, kind, vendor, code): (PathBuf, String, String, String)| {
        let driver = printable(&link(&path.join("driver")), 90);
        let wanted = if driver.is_empty() { text(&path.join("driver_override")) } else { driver.clone() };
        Device { name: short_name(&vendor, &code, &kind, &names), set_aside: SET_ASIDE.contains(&&wanted[..]), path, kind, vendor, driver }
    };
    rows.into_iter().map(device).collect()
}

/// The simple picture that is used until a real driver takes over, by the name of what draws it.
fn basic_picture(pc: &Pc) -> Option<String> {
    pattern!(OLDER, r"[0-9]+ (EFI VGA|VESA VGA|simple\w*)");
    let draws = |name: &&&str| pc.list(format!("/sys/bus/platform/drivers/{name}")).iter().any(|entry| name_of(entry).starts_with(**name));
    let found = BASIC.iter().find(draws).map(|name| name.to_string());
    found.or_else(|| OLDER.captures(&text(&pc.path("/proc/fb"))).map(|m| m[1].to_string()))
}

// ---------- kernels and their modules -----------------------------------------

/// The version of the running kernel. "" when it can't be told.
pub(crate) fn running(pc: &Pc) -> String {
    text(&pc.path("/proc/sys/kernel/osrelease"))
}

fn modules_folder(pc: &Pc) -> Option<PathBuf> {
    MODULES.iter().map(|m| pc.path(m)).find(|m| m.is_dir())
}

/// The installed kernels: what an update removed can leave an empty folder behind.
pub(crate) fn kernels(pc: &Pc) -> Vec<PathBuf> {
    let folders = modules_folder(pc).map(|base| in_folder(&base)).unwrap_or_default();
    folders.into_iter().filter(|k| k.join("modules.dep").is_file()).collect()
}

/// The kernels that have NVIDIA's own module.
pub(crate) fn nvidia_kernels(pc: &Pc) -> BTreeSet<String> {
    let has =
        |k: &PathBuf| hwinfo::text(&k.join("modules.dep")).lines().filter_map(|row| row.split_once(':')).any(|(file, _)| is_nvidia_module(file));
    kernels(pc).into_iter().filter(has).map(|k| name_of(&k)).collect()
}

/// The newest of these, if it is newer than the running one.
fn newer_kernel(pc: &Pc, names: &BTreeSet<String>) -> Option<String> {
    let now = Some(running(pc)).filter(|now| !now.is_empty())?;
    names.iter().filter(|n| Version::of(n) > Version::of(&now)).max_by_key(|n| Version::of(n)).cloned()
}

/// Are the files of the running kernel gone, while another kernel is there? Then no further driver can be loaded until a restart.
fn replaced(pc: &Pc) -> bool {
    let (installed, now) = (kernels(pc), running(pc));
    !installed.is_empty() && !now.is_empty() && !installed.iter().any(|k| name_of(k) == now)
}

/// Does the text fit a pattern with "*" and "?", as those of the kernel?
fn fits(pattern: &str, text: &str) -> bool {
    let (pattern, text) = (pattern.as_bytes(), text.as_bytes());
    let (mut p, mut t, mut star) = (0, 0, None);
    while t < text.len() {
        match pattern.get(p) {
            Some(b'*') => {
                star = Some((p, t));
                p += 1;
            }
            Some(b) if *b == b'?' || *b == text[t] => (p, t) = (p + 1, t + 1),
            // the last star takes one letter more
            _ => match star {
                Some((at, from)) => {
                    star = Some((at, from + 1));
                    (p, t) = (at + 1, from + 1);
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|b| *b == b'*')
}

/// The modules of the running kernel that say they are for this device. None if that can't be looked up.
fn known_drivers(pc: &Pc, d: &Device) -> Option<Vec<String>> {
    let (base, alias) = (modules_folder(pc)?, text(&d.path.join("modalias")));
    let rows = hwinfo::text(&base.join(running(pc)).join("modules.alias"));
    if rows.is_empty() || alias.is_empty() {
        return None;
    }
    let same_maker = format!("alias {}", alias.get(..13).unwrap_or(&alias));
    let mut found: Vec<String> = vec![];
    // comparing every line in full would be slow
    for row in rows.lines().filter(|row| row.starts_with(&same_maker) || row.starts_with("alias pci:v*")) {
        if let [_, pattern, name] = row.split_whitespace().collect::<Vec<_>>()[..] {
            let name = printable(name, 90);
            if fits(pattern, &alias) && !name.starts_with("nvidia") && name != "nova_core" && !found.contains(&name) {
                found.push(name);
            }
        }
    }
    Some(found)
}

fn start_options(pc: &Pc) -> Vec<String> {
    hwinfo::text(&pc.path("/proc/cmdline")).split_whitespace().map(String::from).collect()
}

fn no_modes(pc: &Pc) -> bool {
    start_options(pc).iter().any(|word| word == "nomodeset")
}

/// The setting that keeps these modules from being loaded. None if one of them is still allowed: some devices have several to choose from.
fn turned_off(pc: &Pc, names: &[&str]) -> Option<String> {
    let settings: Option<Vec<String>> = names.iter().map(|name| one_off(pc, &name.replace('-', "_"))).collect();
    settings?.into_iter().next()
}

fn one_off(pc: &Pc, name: &str) -> Option<String> {
    for word in start_options(pc) {
        let (key, value) = word.split_once('=').unwrap_or((&word, ""));
        if matches!(key, "modprobe.blacklist" | "module_blacklist") && value.replace('-', "_").split(',').any(|n| n == name) {
            return Some(tr!("the start option \"{key}\"", key));
        }
    }
    let turns_off = |row: &str| {
        let words: Vec<&str> = row.split_whitespace().collect();
        let [what, module, rest @ ..] = &words[..] else { return false };
        module.replace('-', "_") == name
            && match *what {
                "blacklist" => true,
                "alias" => rest == ["off"],
                "install" => rest.first().is_some_and(|program| program.ends_with("/false") || program.ends_with("/true")),
                _ => false,
            }
    };
    let mut files = BTreeMap::new();
    for file in SETTINGS.iter().flat_map(|place| pc.list(place)).filter(|f| f.extension().is_some_and(|end| end == "conf")) {
        files.entry(name_of(&file)).or_insert(file);
    }
    let file = files.into_values().find(|file| hwinfo::text(file).lines().any(turns_off))?;
    Some(tr!("the file /{root}", root = printable(pc.shown(&file).to_string_lossy().trim_start_matches('/'), 90)))
}

// ---------- NVIDIA ------------------------------------------------------------

/// The version of the module that runs now.
fn nvidia_loaded(pc: &Pc) -> Option<String> {
    pattern!(VERSION, r"(?:^|[^0-9A-Za-z_.])([0-9]+(?:\.[0-9]+)+)");
    let mut raw = text(&pc.path("/sys/module/nvidia/version"));
    if raw.is_empty() {
        raw = printable(hwinfo::text(&pc.path("/proc/driver/nvidia/version")).lines().next().unwrap_or_default(), 90);
    }
    VERSION.captures(&raw).map(|m| m[1].to_string())
}

/// The versions of the part that programs use. The links that programs follow count more than files an old version may have left behind.
fn nvidia_libraries(pc: &Pc) -> BTreeSet<String> {
    let version = |name: &str| {
        let version = ["libnvidia-ml.so.", "libGLX_nvidia.so."].iter().find_map(|start| name.strip_prefix(start))?;
        let numbers: Vec<&str> = version.split('.').collect();
        let fine = numbers.len() > 1 && numbers.iter().all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        fine.then(|| version.to_string())
    };
    for place in LIBRARIES {
        let (mut linked, mut files) = (BTreeSet::new(), BTreeSet::new());
        for path in pc.list(place).iter().filter(|p| ["libnvidia-ml.so.", "libGLX_nvidia.so."].iter().any(|start| name_of(p).starts_with(start))) {
            if path.is_symlink() {
                linked.extend(path.canonicalize().ok().and_then(|target| version(&name_of(&target))));
            } else {
                files.extend(version(&name_of(path)));
            }
        }
        if !(linked.is_empty() && files.is_empty()) {
            return if linked.is_empty() { files } else { linked };
        }
    }
    BTreeSet::new()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tool {
    Akmods,
    Dkms,
}

/// Does this tool have an NVIDIA driver to build here?
fn has_sources(pc: &Pc, tool: Tool) -> bool {
    match tool {
        Tool::Akmods => pc.list("/usr/src/akmods").iter().any(|f| name_of(f).contains("nvidia")),
        Tool::Dkms => pc.list("/usr/src").iter().any(|f| name_of(f).starts_with("nvidia") && f.join("dkms.conf").exists()),
    }
}

/// Would the fix "nvidia" have something to build? `fixes` says where it can work, and the admin helper that akmods goes first.
pub fn fix_fits(pc: &Pc, system: &System) -> bool {
    let tool = if pc.have("akmods") { Some(Tool::Akmods) } else { pc.have("dkms").then_some(Tool::Dkms) };
    system.has_nvidia && can_rebuild(pc, system) && tool.is_some_and(|tool| has_sources(pc, tool))
}

/// What the firmware says. None if it can't be told, or if the PC doesn't have it.
pub(crate) fn secure_boot_file(pc: &Pc) -> Option<bool> {
    let file = pc.list("/sys/firmware/efi/efivars").into_iter().find(|f| name_of(f).starts_with("SecureBoot-"))?;
    std::fs::read(file).ok()?.get(4).map(|value| *value == 1)
}

fn secure_boot(pc: &Pc) -> Option<bool> {
    if let Some(on) = secure_boot_file(pc) {
        return Some(on);
    }
    let out = pc.run_for(1.0, ["mokutil", "--sb-state"]).1;
    if out.contains("SecureBoot enabled") { Some(true) } else { out.contains("SecureBoot disabled").then_some(false) }
}

fn to_blue_screen() -> String {
    tr!("Restart the PC and agree on the blue screen. “Secure Boot” on the page “Fix something” says what to press there.")
}

fn to_signing() -> String {
    tr!("“Secure Boot” on the page “Fix something” shows who signed the driver, and helps to sign it and to register the key.")
}

/// Why NVIDIA's own driver isn't used although some of it is there, and what to do about it. And whether the fix "nvidia" can help.
fn why_no_nvidia(pc: &Pc, system: &System, log: Log) -> (Vec<String>, bool) {
    let says = |pattern: &Regex| log.unwrap_or_default().iter().any(|row| pattern.is_match(row));
    let (there, now) = (nvidia_kernels(pc), running(pc));
    if there.contains(&now) {
        // it isn't loaded then, because it goes again when it finds no card that it knows
        if says(&UNSUPPORTED) {
            let text = tr!(
                "The kernel log says that the installed NVIDIA driver doesn't support this card. It may need an older or another kind of NVIDIA \
                 driver, which you choose with your distro's driver tool."
            );
            return (vec![text], false);
        }
        let mut lines = vec![tr!("NVIDIA's driver is installed for this kernel, but not in use.")];
        if secure_boot(pc) != Some(true) {
            lines.push(tr!("Restart the PC once. If that doesn't help, install the driver again with your distro's driver tool."));
            return (lines, false);
        }
        lines.push(if says(&REFUSED) {
            tr!("Secure Boot is on, and the kernel log says that it refused a module without a trusted signature. That was most likely this driver.")
        } else {
            let unsure = if log.is_none() { tr!(" The kernel log couldn't be read, so this isn't certain.") } else { String::new() };
            tr!("Secure Boot is on. It blocks drivers without a trusted signature, so that may be the reason.") + &unsure
        });
        lines.push(to_signing());
        return (lines, false);
    }
    if let Some(newer) = newer_kernel(pc, &there) {
        let first = if replaced(pc) { gone() } else { tr!("NVIDIA's driver isn't there for the running kernel ({now}).", now) };
        let newer = printable(&newer, 90);
        return (vec![tr!("{first} The driver is ready for the newer kernel {newer}. Restart the PC to use both.", first, newer)], false);
    }
    if replaced(pc) {
        let text = tr!("{gone} Restart the PC. If this is still here after that, the driver is missing for the new kernel too.", gone = gone());
        return (vec![text], false);
    }
    let sources = has_sources(pc, Tool::Akmods) || has_sources(pc, Tool::Dkms);
    let first = if !there.is_empty() {
        let names = printable(&there.into_iter().collect::<Vec<_>>().join(", "), 90);
        tr!("NVIDIA's driver is installed only for another kernel ({names}), not for the running one ({now}).", names, now)
    } else if sources {
        tr!("The driver's source is installed, but it wasn't built for the running kernel ({now}).", now)
    } else {
        tr!("Programs have their part of NVIDIA's driver, but the part that belongs to the kernel is missing.")
    };
    let fits = fix_fits(pc, system);
    let next = if !sources {
        tr!("Install the driver for this kernel with your distro's driver tool.")
    } else if !modules_folder(pc).is_some_and(|base| base.join(&now).join("build").exists()) {
        return (
            vec![
                first,
                tr!(
                    "It can't be built yet, because the files for building drivers are missing. Install {pm} in the version of the running kernel. \
                     Most systems then build the driver by themselves.",
                    pm = headers(system.pm)
                ),
            ],
            false,
        );
    } else if fits {
        tr!("\"Rebuild the NVIDIA driver\" on the page \"Fix something\" builds it. Restart the PC after that.")
    } else {
        tr!("Build or install it again with your distro's driver tool.")
    };
    (vec![first, next], sources && fits)
}

/// others: another card draws the picture.
fn nvidia_card(pc: &Pc, system: &System, d: &Device, others: bool, log: Log) -> Finding {
    let name = &d.name;
    if d.driver == "nvidia" {
        let (now, installed) = (nvidia_loaded(pc), nvidia_libraries(pc));
        if let Some(now) = now.as_ref().filter(|now| !installed.is_empty() && !installed.contains(*now)) {
            let names = installed.into_iter().collect::<Vec<_>>().join(", ");
            let lines = vec![
                tr!(
                    "The running driver is version {now}, but version {names} is installed for programs. That is normal right after an update. \
                     Until both are the same, games and video can fail.",
                    now,
                    names
                ),
                tr!("Restart the PC. If this is still here after that, the driver wasn't built for the new version: install it again with your \
                     distro's driver tool."),
            ];
            return Finding::new(tr!("{name}: restart the PC, its driver was changed", name), Mark::Warn, lines);
        }
        if let Some(refused) =
            signing::any(pc).then(|| signing::look(pc, system)).and_then(|look| look.refuses_nvidia().filter(|one| !one.now).cloned())
        {
            if [signing::State::Waiting, signing::State::Maybe].contains(&refused.state) {
                let maybe = || {
                    tr!(
                        "Secure Boot is on, and the PC asks about a key at its next start. Only the administrator can see whether it is that of the driver for the newer kernel {kernel}. If you haven't registered that one, do it first, on the page Secure Boot.",
                        kernel = refused.kernel
                    )
                };
                let sure = || {
                    tr!(
                        "Secure Boot is on, and the key of the driver for the newer kernel {kernel} was registered. The PC asks about it at its next start.",
                        kernel = refused.kernel
                    )
                };
                let lines = vec![if refused.state == signing::State::Maybe { maybe() } else { sure() }, to_blue_screen()];
                return Finding::new(tr!("{name}: restart the PC and agree to its key", name), Mark::Warn, lines);
            }
            let lines = vec![
                tr!(
                    "Secure Boot is on, and the driver for the newer kernel {kernel} has no signature that this PC trusts. After the next restart, the screen can stay black or have a low resolution.",
                    kernel = refused.kernel
                ),
                to_signing(),
                tr!("Do that before you restart."),
            ];
            return Finding::new(tr!("{name}: its driver won't start with the newer kernel", name), Mark::Warn, lines);
        }
        let compared = now.is_some() && !installed.is_empty();
        let mut line = match &now {
            Some(now) => tr!("NVIDIA's own driver is in use, version {now}.", now),
            None => tr!("NVIDIA's own driver is in use."),
        };
        if !compared {
            line += &tr!(" The versions of its parts couldn't be compared.");
        }
        return Finding::new(tr!("{name}: driver {x} works", name, x = now.as_deref().unwrap_or("nvidia")), Mark::Ok, vec![line]);
    }
    let there = !nvidia_kernels(pc).is_empty() || has_sources(pc, Tool::Akmods) || has_sources(pc, Tool::Dkms);
    let setting = if there { turned_off(pc, &["nvidia"]) } else { None };
    if d.driver == "nouveau" {
        let mut lines = vec![tr!(
            "The open driver nouveau is in use. It is a proper driver, but slower in games than NVIDIA's own, and some features are missing."
        )];
        if there && setting.is_none() {
            let (why, rebuild) = why_no_nvidia(pc, system, log);
            lines.extend(why);
            let short = tr!("{name} uses nouveau instead of the installed NVIDIA driver", name);
            return Finding { rebuild, ..Finding::new(short, Mark::Warn, lines) };
        }
        lines.push(match setting {
            Some(setting) => tr!("NVIDIA's own driver is turned off by {setting}.", setting),
            None => tr!("If that is fine for you, there is nothing to do. ") + &get_nvidia(system.pm),
        });
        return Finding::new(tr!("{name} uses the open driver nouveau", name), Mark::Info, lines);
    }
    let without = tr!("{name} runs without its driver", name);
    if let Some(setting) = setting {
        let lines = vec![tr!("Its driver is turned off by {setting}. Some tools do that on laptops, to save power.", setting)];
        return if others {
            Finding::new(tr!("{name} is turned off by a setting", name), Mark::Info, lines)
        } else {
            Finding::new(without, Mark::Warn, lines)
        };
    }
    let (lines, rebuild) = if there || !nvidia_libraries(pc).is_empty() {
        why_no_nvidia(pc, system, log)
    } else if kernels(pc).is_empty() {
        (vec![tr!("Whether NVIDIA's driver is installed can't be seen from here."), get_nvidia(Pm::None)], false)
    } else {
        let why = if no_modes(pc) {
            tr!("the PC was started with the option \"nomodeset\", which turns most graphics drivers off. It is meant for repairs: take it out of \
                 the start options.")
        } else if let Some(off) = turned_off(pc, &["nouveau"]) {
            tr!("the open driver nouveau is turned off by {off}.", off)
        } else {
            tr!("the open driver nouveau isn't in use either.")
        };
        (vec![tr!("NVIDIA's driver isn't installed, and {why}", why), get_nvidia(system.pm)], false)
    };
    Finding { rebuild, ..Finding::new(without, Mark::Warn, lines) }
}

// ---------- everything else ---------------------------------------------------

/// The first file that the kernel didn't find for this device. Drivers also try files that needn't exist, so this alone means nothing.
fn missing_firmware(log: Log, who: &str) -> Option<String> {
    pattern!(MISSING, r"^: (?:Direct firmware load for (.+?) failed|firmware: failed to load (\S+))");
    log?.iter().find_map(|row| {
        let m = row.match_indices(who).find_map(|(at, _)| MISSING.captures(&row[at + who.len()..]))?;
        Some(printable(m.get(1).or_else(|| m.get(2))?.as_str(), 90))
    })
}

fn firmware_words(system: &System, file: &str) -> String {
    tr!(
        "The kernel log says that the file \"{file}\" is missing. It is firmware, which the device needs to start, so that is the likely reason. \
         Firmware comes with {pm}. Restart the PC after installing it.",
        file,
        pm = firmware(system.pm)
    )
}

/// What is known about a device that no driver has taken, and whether a setting turns its driver off.
fn why_no_driver(pc: &Pc, system: &System, d: &Device, log: Log) -> (String, bool) {
    if replaced(pc) {
        return (tr!("{gone} Restart the PC.", gone = gone()), false);
    }
    if d.is_graphics() && no_modes(pc) {
        let text = tr!(
            "The PC was started with the option \"nomodeset\", which turns most graphics drivers off. It is meant for repairs: take it out of the \
             start options."
        );
        return (text, false);
    }
    if let Some(file) = missing_firmware(log, &name_of(&d.path)) {
        return (firmware_words(system, &file), false);
    }
    let Some(drivers) = known_drivers(pc, d) else {
        return (tr!("No driver is in use for it. The reason can't be seen from here."), false);
    };
    if drivers.is_empty() {
        let text =
            tr!("This app found no driver for it in the running kernel. A newer kernel may bring one, or your distro has an extra package for it.");
        return (text, false);
    }
    let names = drivers.join(", ");
    if let Some(setting) = turned_off(pc, &drivers.iter().map(String::as_str).collect::<Vec<_>>()) {
        return (tr!("Its driver ({names}) is turned off by {setting}.", names, setting), true);
    }
    let unsure = if log.is_none() { tr!(" The kernel log couldn't be read, so the reason isn't known.") } else { String::new() };
    let text = tr!(
        "The kernel has a driver for it ({names}), but it isn't in use. Most likely it failed to start. Restart the PC once and install the \
         waiting updates.",
        names
    );
    (text + &unsure, false)
}

fn graphics_card(pc: &Pc, system: &System, d: &Device, others: bool, log: Log) -> Finding {
    let name = &d.name;
    if d.set_aside {
        let lines = vec![tr!("It is reserved for a virtual machine, so this system doesn't use it.")];
        return Finding::new(tr!("{name}: set aside for a virtual machine", name), Mark::Ok, lines);
    }
    let mut found = if d.vendor == "10de" && matches!(&d.driver[..], "" | "nvidia" | "nouveau") {
        nvidia_card(pc, system, d, others, log)
    } else if !d.driver.is_empty() {
        let lines = vec![tr!("The driver {driver} is in use.", driver = d.driver)];
        return Finding::new(tr!("{name}: driver {driver} works", name, driver = d.driver), Mark::Ok, lines);
    } else {
        let (line, by_setting) = why_no_driver(pc, system, d, log);
        if by_setting && others {
            return Finding::new(tr!("{name} is turned off by a setting", name), Mark::Info, vec![line]);
        }
        let mark = if VIRTUAL.contains(&&d.vendor[..]) { Mark::Info } else { Mark::Warn };
        Finding::new(tr!("{name} runs without its driver", name), mark, vec![line])
    };
    if d.driver.is_empty()
        && !others
        && let Some(basic) = basic_picture(pc)
    {
        let line = tr!(
            "You only see a basic picture ({basic}), which the PC sets up at the start. Games and video are slow with it, because the processor \
             most likely does all the work.",
            basic
        );
        found.lines.insert(0, line);
    }
    found
}

/// Only the ones with a problem. sound: another sound device works.
fn other_device(pc: &Pc, system: &System, d: &Device, sound: bool, log: Log) -> Option<Finding> {
    if d.set_aside {
        return None;
    }
    let name = &d.name;
    let mut what = if d.is_wifi() {
        tr!("It is a network card, most likely for Wi-Fi.")
    } else {
        tr!("It is a {kinds}.", kinds = kind_name(&d.kind).unwrap_or_default())
    };
    if !d.driver.is_empty() {
        let file = if d.is_wifi() && !d.has_network() { missing_firmware(log, &name_of(&d.path)) } else { None };
        let lines =
            vec![tr!("{what} The driver {driver} is in use, but offers no connection.", what, driver = d.driver), firmware_words(system, &file?)];
        return Some(Finding { has_driver: true, ..Finding::new(tr!("{name} doesn't work", name), Mark::Warn, lines) });
    }
    let (line, by_setting) = why_no_driver(pc, system, d, log);
    if by_setting {
        return Some(Finding::new(tr!("{name} is turned off by a setting", name), Mark::Info, vec![what, line]));
    }
    let video = matches!(&d.kind[..], "0400" | "0480");
    if video {
        what = tr!("It is a sound or video device, such as a built-in camera or a TV card.");
    }
    let minor = d.group() == "04" && (sound || video);
    let mut lines = vec![what, line];
    if minor && sound {
        lines.push(tr!("Another sound device works."));
    }
    Some(Finding::new(tr!("{name} has no working driver", name), if minor { Mark::Info } else { Mark::Warn }, lines))
}

/// Bluetooth stays in the list of devices when its firmware is missing. So only its own final message counts, unless a later try went well.
fn bluetooth(pc: &Pc, system: &System, log: Log) -> Option<Finding> {
    pattern!(FAILED, r"^: (?:Failed to load (?:Intel )?firmware file(?: ([^\s(]+))?|RTL: firmware file (\S+) not found)");
    const FINE: [&str; 4] = [": Found device firmware", ": Firmware loaded", ": Device booted", ": RTL: fw version"];
    let mut failed: Vec<(&str, Option<String>)> = vec![];
    for row in log.unwrap_or_default() {
        let Some((_, rest)) = row.split_once("Bluetooth: hci") else { continue };
        let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        let (who, said) = rest.split_at(digits);
        if FINE.iter().any(|fine| said.starts_with(fine)) {
            failed.retain(|(other, _)| *other != who);
        } else if let Some(m) = FAILED.captures(said).filter(|_| !who.is_empty() && pc.exists(format!("/sys/class/bluetooth/hci{who}"))) {
            let named = m.get(1).or_else(|| m.get(2)).map(|file| printable(file.as_str(), 90));
            failed.retain(|(other, _)| *other != who);
            failed.push((who, named.or_else(|| missing_firmware(log, &format!("hci{who}")))));
        }
    }
    let (_, file) = failed.into_iter().next()?;
    let line = match file {
        Some(file) => firmware_words(system, &file),
        None => tr!(
            "The kernel log says that its firmware couldn't be loaded. The device needs that to start, so Bluetooth most likely doesn't work. \
             Firmware comes with {pm}.",
            pm = firmware(system.pm)
        ),
    };
    Some(Finding::new(tr!("Bluetooth probably doesn't work"), Mark::Warn, vec![line]))
}

/// None: there is no device where a driver matters.
pub fn check(pc: &Pc, system: &System) -> Option<Report> {
    let found = devices(pc);
    if found.is_empty() {
        return None;
    }
    let works = |d: &Device| !d.driver.is_empty() && !d.set_aside;
    let doubtful = |d: &Device| !d.set_aside && (d.driver.is_empty() || d.driver == "nouveau" || d.is_wifi() && !d.has_network());
    let log = if found.iter().any(doubtful) || !pc.list("/sys/class/bluetooth").is_empty() { kernel_log(pc) } else { None };
    let log = log.as_deref();
    let (cards, rest): (Vec<&Device>, Vec<&Device>) = found.iter().partition(|d| d.is_graphics());
    let another = |d: &Device| cards.iter().any(|c| c.path != d.path && works(c));
    let mut findings: Vec<Finding> = cards.iter().map(|d| graphics_card(pc, system, d, another(d), log)).collect();
    let sound = rest.iter().any(|d| d.group() == "04" && works(d));
    findings.extend(rest.iter().filter_map(|d| other_device(pc, system, d, sound, log)));
    let fine = rest.iter().filter(|d| works(d)).count() - findings.iter().filter(|f| f.has_driver).count();
    findings.extend(bluetooth(pc, system, log));
    let mut lines = vec![tr!("This looks at whether each device has its driver, not at how well the driver does its job.")];
    for f in &findings {
        lines.extend([String::new(), f.short.clone()]);
        lines.extend(f.lines.iter().map(|row| format!("  {row}")));
    }
    if fine > 0 {
        let text = trn!("Network, sound and storage: {n} device has its driver", "Network, sound and storage: {n} devices have their driver", fine);
        lines.extend([String::new(), text]);
    }
    let status = [Mark::Warn, Mark::Info].into_iter().find(|mark| findings.iter().any(|f| f.status == *mark)).unwrap_or(Mark::Ok);
    let named: Vec<&str> = findings.iter().filter(|f| f.status == status).map(|f| &f.short[..]).collect();
    let words = match &named[..] {
        [] => tr!("Every device that was looked at has its driver"),
        _ if status == Mark::Ok => {
            let mut once: Vec<&str> = vec![];
            named.iter().for_each(|short| {
                if !once.contains(short) {
                    once.push(short)
                }
            });
            once.join(", ")
        }
        [first] => first.to_string(),
        [first, more @ ..] => first.to_string() + &trn!(", and {n} more device needs a look", ", and {n} more devices need a look", more.len()),
    };
    let suggest = findings.iter().any(|f| f.rebuild).then_some("nvidia");
    let report = Report::new(tr!("Drivers"), status, words).details(lines.join("\n")).suggest(suggest);
    let unsigned = findings.iter().any(|f| f.lines.contains(&to_signing()) || f.lines.contains(&to_blue_screen()));
    Some(if unsigned { report.go("SECURE BOOT") } else { report })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixes::recovery_fixes;
    use std::collections::HashMap;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::sync::{Arc, Mutex};

    const KERNEL: &str = "6.17.4-200.fc43.x86_64";
    const NEWER: &str = "6.17.10-200.fc43.x86_64";
    const OLDER: &str = "6.16.9-200.fc43.x86_64";
    const IDS: &str = "10de  NVIDIA Corporation
\t2786  AD104 [GeForce RTX 4070]
1002  Advanced Micro Devices, Inc. [AMD/ATI]
\t747e  Navi 32 [Radeon RX 7700 XT / 7800 XT]
\t164e  Raphael
8086  Intel Corporation
\t2725  Wi-Fi 6E(802.11ax) AX210/AX1675* 2x2 [Typhoon Peak]
\t15f3  Ethernet Controller I225-V
1af4  Red Hat, Inc.
\t1050  Virtio 1.0 GPU
1b4b  Marvell Technology Group Ltd.
";
    const ALIASES: &str = "# Aliases extracted from modules themselves.
alias pci:v00001002d*sv*sd*bc03sc00i00* amdgpu
alias pci:v00008086d00002725sv*sd*bc*sc*i* iwlwifi
alias pci:v*d*sv*sd*bc0Csc03i30* xhci_pci
";
    const NVIDIA: (&str, &str) = ("10de", "2786");
    const AMD: (&str, &str) = ("1002", "747e");
    const RYZEN: (&str, &str) = ("1002", "164e");
    const WIFI: (&str, &str) = ("8086", "2725");
    const LAN: (&str, &str) = ("8086", "15f3");
    const WITHOUT: &str = "NVIDIA RTX 4070 runs without its driver";
    const AMD_WITHOUT: &str = "AMD Radeon RX 7700 XT / 7800 XT runs without its driver";
    const REJECTED: &str = "[    5.1] Loading of module with unavailable key is rejected";

    fn system(pm: Pm) -> System {
        System { pm, has_nvidia: true, ..System::default() }
    }

    #[derive(Default)]
    struct Programs {
        /// Those that are only there or not.
        there: BTreeSet<&'static str>,
        answers: HashMap<&'static str, String>,
        /// Which of the three that say something were started.
        asked: Vec<String>,
    }

    struct Made {
        pc: Pc,
        programs: Arc<Mutex<Programs>>,
        _folder: tempfile::TempDir,
    }

    impl Made {
        fn new() -> Made {
            let (folder, programs) = (tempfile::tempdir().unwrap(), Arc::new(Mutex::new(Programs::default())));
            let known = programs.clone();
            let pc = Pc::pretend(folder.path()).answers(move |cmd| {
                let mut known = known.lock().unwrap();
                if !matches!(cmd[0], "dmesg" | "journalctl" | "mokutil") {
                    return known.there.contains(cmd[0]).then(|| (0, String::new()));
                }
                known.asked.push(cmd[0].into());
                Some(known.answers.get(cmd[0]).map_or((1, String::new()), |out| (0, out.clone())))
            });
            pc.put("/proc/sys/kernel/osrelease", format!("{KERNEL}\n"));
            pc.put("/proc/cmdline", "root=/dev/sda1 quiet\n");
            pc.put("/usr/share/hwdata/pci.ids", IDS);
            Made { pc, programs, _folder: folder }
        }

        fn has(&self, tool: &'static str) {
            self.programs.lock().unwrap().there.insert(tool);
        }
        fn says(&self, program: &'static str, out: impl Into<String>) {
            self.programs.lock().unwrap().answers.insert(program, out.into());
        }
        fn asked(&self) -> Vec<String> {
            self.programs.lock().unwrap().asked.clone()
        }

        fn pci(&self, address: &str, kind: &str, (vendor, code): (&str, &str), driver: &str) -> PathBuf {
            let d = format!("/sys/bus/pci/devices/{address}");
            self.pc.put(&format!("{d}/class"), format!("0x{kind}00\n"));
            self.pc.put(&format!("{d}/vendor"), format!("0x{vendor}\n"));
            self.pc.put(&format!("{d}/device"), format!("0x{code}\n"));
            let (maker, model, class, below) = (vendor.to_uppercase(), code.to_uppercase(), kind[..2].to_uppercase(), &kind[2..]);
            let alias = format!("pci:v0000{maker}d0000{model}sv00001462sd00005136bc{class}sc{below}i00\n");
            self.pc.put(&format!("{d}/modalias"), alias);
            let path = self.pc.path(d);
            if !driver.is_empty() {
                symlink(format!("/x/drivers/{driver}"), path.join("driver")).unwrap();
            }
            path
        }

        fn card(&self) -> PathBuf {
            self.pci("0000:01:00.0", "0300", NVIDIA, "")
        }

        /// An installed kernel, with the NVIDIA module under this path.
        fn kernel_with(&self, name: &str, nvidia: &str, headers: bool) {
            let m = format!("/usr/lib/modules/{name}");
            let mut rows =
                "kernel/drivers/platform/x86/nvidia-wmi-ec-backlight.ko.xz:\nkernel/drivers/video/fbdev/nvidia/nvidiafb.ko.xz:\n".to_string();
            if !nvidia.is_empty() {
                rows += &format!("{nvidia}: kernel/drivers/acpi/video.ko.xz\n{}: {nvidia}\n", nvidia.replace(".ko", "-drm.ko"));
            }
            self.pc.put(&format!("{m}/modules.dep"), rows);
            self.pc.put(&format!("{m}/modules.alias"), ALIASES);
            if headers {
                self.pc.put(&format!("{m}/build/Makefile"), "");
            }
        }
        fn kernel(&self) {
            self.kernel_with(KERNEL, "", true);
        }

        fn loaded(&self) {
            self.pc.put("/sys/module/nvidia/version", "580.95.05\n");
        }
        fn library(&self, version: &str, folder: &str) {
            self.pc.put(&format!("{folder}/libnvidia-ml.so.{version}"), "");
            self.pc.put(&format!("{folder}/libGLX_nvidia.so.{version}"), "");
        }
        fn secure_boot(&self, on: bool) {
            self.pc.put("/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca", [6, 0, 0, 0, u8::from(on)]);
        }
        fn rebuildable(&self, tool: &'static str) {
            let akmods = "/usr/src/akmods/nvidia-kmod-580.95.05-1.fc43.src.rpm";
            self.pc.put(if tool == "akmods" { akmods } else { "/usr/src/nvidia-580.95.05/dkms.conf" }, "");
            self.has(tool);
        }

        fn check(&self) -> Report {
            check(&self.pc, &system(Pm::Dnf)).unwrap()
        }
        fn expect(&self, status: Mark, summary: &str, words: &[&str]) -> Report {
            self.expect_on(Pm::Dnf, status, summary, words)
        }
        fn expect_on(&self, pm: Pm, status: Mark, summary: &str, words: &[&str]) -> Report {
            let r = check(&self.pc, &system(pm)).unwrap();
            assert_eq!((&r.title[..], r.status, &r.summary[..]), ("Drivers", status, summary), "{}", r.details);
            words.iter().for_each(|w| assert!(r.details.contains(w), "{w}: {}", r.details));
            r
        }
    }

    fn suggested(r: &Report) -> Vec<&str> {
        r.suggest.iter().map(String::as_str).collect()
    }

    // ---- all is well ----

    #[test]
    fn nothing_to_look_at() {
        let m = Made::new();
        assert!(check(&m.pc, &system(Pm::Dnf)).is_none());
        m.pci("0000:00:00.0", "0600", ("8086", "0d57"), "");
        assert!(check(&m.pc, &system(Pm::Dnf)).is_none());
        assert!(m.asked().is_empty());
    }

    #[test]
    fn nvidia_works() {
        let m = Made::new();
        m.pci("0000:01:00.0", "0300", NVIDIA, "nvidia");
        m.loaded();
        m.expect(Mark::Ok, "NVIDIA RTX 4070: driver 580.95.05 works", &["couldn't be compared"]);
        m.library("580.95.05", "/usr/lib64");
        assert!(!m.expect(Mark::Ok, "NVIDIA RTX 4070: driver 580.95.05 works", &[]).details.contains("compared"));
        assert!(m.asked().is_empty()); // nothing is wrong, so there is no need to read the log
    }

    #[test]
    fn version_from_proc_of_both_kinds_of_module() {
        let m = Made::new();
        assert_eq!(nvidia_loaded(&m.pc), None);
        for line in [
            "NVRM version: NVIDIA UNIX x86_64 Kernel Module  575.64.05  Sat Jul 12 09:21:06 UTC 2025",
            "NVRM version: NVIDIA UNIX Open Kernel Module for x86_64  575.64.05  Release Build  (builder@host)",
        ] {
            m.pc.put("/proc/driver/nvidia/version", format!("{line}\nGCC version:  gcc version 15.1.1 20250719\n"));
            assert_eq!(nvidia_loaded(&m.pc).unwrap(), "575.64.05");
        }
    }

    #[test]
    fn two_cards() {
        let m = Made::new();
        m.pci("0000:01:00.0", "0300", AMD, "amdgpu");
        m.pci("0000:0b:00.0", "0300", RYZEN, "amdgpu");
        m.expect(Mark::Ok, "AMD Radeon RX 7700 XT / 7800 XT: driver amdgpu works, AMD Raphael: driver amdgpu works", &[]);
    }

    #[test]
    fn nouveau_is_a_choice() {
        let m = Made::new();
        m.pci("0000:01:00.0", "0300", NVIDIA, "nouveau");
        m.kernel();
        m.expect(Mark::Info, "NVIDIA RTX 4070 uses the open driver nouveau", &["slower", "RPM Fusion"]);
    }

    #[test]
    fn a_card_for_a_virtual_machine() {
        let m = Made::new();
        m.pci("0000:01:00.0", "0300", NVIDIA, "vfio-pci");
        m.pci("0000:01:00.1", "0403", ("10de", "22bc"), "vfio-pci");
        let lan = m.pci("0000:05:00.0", "0200", LAN, "");
        fs::write(lan.join("driver_override"), "vfio-pci\n").unwrap();
        m.pci("0000:0b:00.0", "0300", RYZEN, "amdgpu");
        let r = m.expect(Mark::Ok, "NVIDIA RTX 4070: set aside for a virtual machine, AMD Raphael: driver amdgpu works", &[]);
        assert!(!r.details.contains("I225"));
    }

    #[test]
    fn inside_a_virtual_machine() {
        let m = Made::new();
        m.pci("0000:00:01.0", "0300", ("1af4", "1050"), "virtio-pci");
        m.expect(Mark::Ok, "Red Hat Virtio 1.0 GPU: driver virtio-pci works", &[]);
        let m = Made::new(); // one without a driver is no failure there
        m.pci("0000:00:01.0", "0300", ("1234", "1111"), "");
        m.kernel();
        m.expect(Mark::Info, "Maker 1234 graphics card (device 1111) runs without its driver", &[]);
    }

    #[test]
    fn only_other_devices() {
        let m = Made::new();
        m.pci("0000:05:00.0", "0200", LAN, "igc");
        m.expect(Mark::Ok, "Every device that was looked at has its driver", &["Network, sound and storage: 1 device has its driver"]);
    }

    #[test]
    fn harmless_devices_without_a_driver() {
        let m = Made::new();
        m.pci("0000:0b:00.0", "0300", RYZEN, "amdgpu");
        let harmless = [
            ("0600", ("1022", "1480")),
            ("0500", ("8086", "a0ef")),
            ("0c80", ("8086", "a0a4")),
            ("1180", ("8086", "9a11")),
            ("0480", ("1022", "15e2")),
        ];
        for (n, (kind, ids)) in harmless.into_iter().enumerate() {
            m.pci(&format!("0000:00:0{n}.0"), kind, ids, "");
        }
        symlink("../0000:05:00.0", m.pci("0000:05:10.0", "0200", LAN, "").join("physfn")).unwrap(); // a share of a card, for a virtual machine
        m.expect(Mark::Ok, "AMD Raphael: driver amdgpu works", &[]);
    }

    // ---- after an update ----

    fn with_nvidia() -> Made {
        let m = Made::new();
        m.pci("0000:01:00.0", "0300", NVIDIA, "nvidia");
        m.loaded();
        m
    }

    #[test]
    fn restart_after_an_update() {
        let m = with_nvidia();
        m.library("585.10", "/usr/lib64");
        let words = ["580.95.05", "585.10", "Restart the PC", "still here"];
        m.expect(Mark::Warn, "NVIDIA RTX 4070: restart the PC, its driver was changed", &words);
    }

    #[test]
    fn the_link_says_which_library_counts() {
        let m = with_nvidia();
        m.library("580.95.05", "/usr/lib64");
        m.library("585.10", "/usr/lib64");
        assert_eq!(m.check().status, Mark::Ok); // one of them fits, so nothing is certain
        symlink("libnvidia-ml.so.585.10", m.pc.path("/usr/lib64/libnvidia-ml.so.1")).unwrap();
        assert_eq!(m.check().status, Mark::Warn);
    }

    #[test]
    fn old_32_bit_libraries_dont_count() {
        let m = with_nvidia();
        m.library("580.95.05", "/usr/lib64");
        m.library("575.1", "/usr/lib");
        assert_eq!(m.check().status, Mark::Ok);
    }

    // ---- NVIDIA's driver is missing ----

    #[test]
    fn not_installed() {
        let m = Made::new();
        m.card();
        m.kernel();
        m.expect(Mark::Warn, WITHOUT, &["isn't installed", "RPM Fusion"]);
        m.expect_on(Pm::None, Mark::Warn, WITHOUT, &["your distro's driver tool"]);
    }

    #[test]
    fn the_start_options_are_the_reason() {
        let m = Made::new();
        m.card();
        m.kernel();
        for (option, words) in [("nomodeset", "nomodeset"), ("modprobe.blacklist=nouveau", "nouveau is turned off by the start option")] {
            m.pc.put("/proc/cmdline", format!("quiet {option}\n"));
            let r = m.expect(Mark::Warn, WITHOUT, &[words, "isn't installed"]);
            assert!(!r.details.contains("isn't in use either"));
        }
    }

    #[test]
    fn nothing_is_claimed_when_the_modules_cant_be_seen() {
        let m = Made::new();
        m.card();
        let r = m.expect(Mark::Warn, WITHOUT, &["can't be seen"]);
        assert!(!r.details.contains("isn't installed"));
    }

    #[test]
    fn a_basic_picture() {
        let m = Made::new();
        m.card();
        m.kernel();
        let basic = || m.check().details.contains("basic picture");
        let folder = m.pc.path("/sys/bus/platform/drivers/simple-framebuffer");
        fs::create_dir_all(&folder).unwrap();
        assert!(!basic());
        symlink("x", folder.join("simple-framebuffer.0")).unwrap();
        assert!(basic());
        m.pci("0000:0b:00.0", "0300", RYZEN, "amdgpu"); // then the picture comes from that one
        assert!(!basic());
    }

    #[test]
    fn the_older_way_to_see_the_basic_picture() {
        let m = Made::new();
        m.pc.put("/proc/fb", "0 EFI VGA\n");
        assert_eq!(basic_picture(&m.pc).unwrap(), "EFI VGA");
        m.pc.put("/proc/fb", "0 amdgpudrmfb\n");
        assert_eq!(basic_picture(&m.pc), None);
    }

    #[test]
    fn the_fix_fits() {
        for tool in ["akmods", "dkms"] {
            let m = Made::new();
            m.card();
            m.kernel_with(OLDER, "extra/nvidia/nvidia.ko.xz", true);
            m.kernel();
            m.rebuildable(tool);
            let r = m.expect(Mark::Warn, WITHOUT, &[OLDER, KERNEL, "Rebuild the NVIDIA driver"]);
            assert_eq!(suggested(&r), ["nvidia"]);
        }
    }

    #[test]
    fn the_fix_is_the_one_that_is_offered() {
        let m = Made::new();
        m.card();
        m.kernel();
        m.rebuildable("akmods");
        let both = |pm| {
            let offered = recovery_fixes(&m.pc, &system(pm)).iter().any(|f| f.id == "nvidia");
            (offered, !check(&m.pc, &system(pm)).unwrap().suggest.is_empty())
        };
        assert_eq!((both(Pm::Dnf), both(Pm::None)), ((true, true), (false, false)));
        m.has("sdbootutil");
        assert_eq!(both(Pm::Zypper), (false, false));
    }

    #[test]
    fn the_fix_would_use_the_other_tool() {
        let m = Made::new();
        m.card();
        m.kernel();
        m.rebuildable("dkms");
        m.has("akmods"); // the fix takes akmods when it's there, and that one has nothing to build
        assert!(m.check().suggest.is_empty());
    }

    #[test]
    fn the_fix_needs_the_kernel_headers() {
        let m = Made::new();
        m.card();
        m.kernel_with(KERNEL, "", false);
        m.rebuildable("akmods");
        assert!(m.expect(Mark::Warn, WITHOUT, &["kernel-devel"]).suggest.is_empty());
    }

    #[test]
    fn only_for_a_newer_kernel() {
        let m = Made::new();
        m.card();
        m.kernel();
        m.kernel_with(NEWER, "extra/nvidia/nvidia.ko.xz", true);
        m.rebuildable("akmods");
        assert!(m.expect(Mark::Warn, WITHOUT, &[NEWER, "Restart the PC"]).suggest.is_empty());
    }

    #[test]
    fn the_running_kernel_was_replaced() {
        let m = Made::new();
        m.card();
        m.kernel_with(NEWER, "extramodules/nvidia.ko.zst", true);
        m.expect_on(Pm::Pacman, Mark::Warn, WITHOUT, &["replaced by an update", "Restart the PC"]);
    }

    #[test]
    fn only_the_libraries() {
        let m = Made::new();
        m.card();
        m.kernel();
        m.library("580.95.05", "/usr/lib64");
        m.expect(Mark::Warn, WITHOUT, &["part that belongs to the kernel is missing"]);
    }

    #[test]
    fn secure_boot_known() {
        let m = Made::new();
        m.card();
        m.kernel_with(KERNEL, "updates/dkms/nvidia.ko.zst", true);
        m.secure_boot(true);
        m.says("dmesg", REJECTED);
        let r = m.expect(Mark::Warn, WITHOUT, &["Secure Boot is on", "refused a module", "most likely"]);
        assert!(!r.details.contains(REJECTED));
    }

    #[test]
    fn secure_boot_possible() {
        let m = Made::new();
        m.card();
        m.kernel_with(KERNEL, "updates/dkms/nvidia.ko.zst", true);
        m.secure_boot(true);
        m.expect(Mark::Warn, WITHOUT, &["Secure Boot is on", "may be the reason", "kernel log couldn't be read, so this isn't certain"]);
        assert_eq!(m.asked(), ["dmesg", "journalctl"]);
        m.says("journalctl", REJECTED);
        assert!(m.check().details.contains("refused a module"));
    }

    #[test]
    fn secure_boot_off_or_unknown() {
        let m = Made::new();
        m.card();
        m.kernel_with(KERNEL, "updates/dkms/nvidia.ko.zst", true);
        m.secure_boot(false);
        let r = m.expect(Mark::Warn, WITHOUT, &["installed for this kernel, but not in use"]);
        assert!(!r.details.contains("Secure Boot"));
        assert_eq!(secure_boot(&m.pc), Some(false));
        m.pc.put("/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca", "");
        assert_eq!(secure_boot(&m.pc), None);
        m.says("mokutil", "SecureBoot enabled");
        assert_eq!(secure_boot(&m.pc), Some(true));
    }

    #[test]
    fn a_warning_before_the_restart() {
        let m = Made::new();
        m.pci("0000:01:00.0", "0300", NVIDIA, "nvidia");
        let check = |signer: &str, new: &str| {
            let pc = signing::samples::pc(m.pc.clone(), signer, "", new);
            check(&pc, &System { has_nvidia: true, ..System::default() }).unwrap()
        };
        for signer in ["box_17", ""] {
            let r = check(signer, "");
            assert!(r.status == Mark::Warn && r.summary.ends_with("its driver won't start with the newer kernel"), "{r:?}");
            assert!(
                r.details.contains(signing::samples::NEWER)
                    && r.details.contains("Do that before you restart.")
                    && r.go.as_ref().is_some_and(|go| go.part == "SECURE BOOT"),
                "{r:?}"
            );
        }
        // the key is registered, so the restart is what is missing
        let r = check("box_17", &signing::samples::certificate(signing::samples::KEY, "box_17"));
        assert!(r.summary.ends_with("restart the PC and agree to its key") && !r.details.contains("Do that before you restart."), "{r:?}");
        assert!(r.details.contains("agree on the blue screen") && r.go.as_ref().is_some_and(|go| go.part == "SECURE BOOT"), "{r:?}");
    }

    #[test]
    fn a_card_the_driver_doesnt_know() {
        let m = Made::new();
        m.card();
        m.kernel_with(KERNEL, "extra/nvidia.ko.xz", true);
        m.secure_boot(true);
        m.says("dmesg", "NVRM: installed in this system is not supported by the\nNVRM: NVIDIA 590.44 driver release.");
        m.expect(Mark::Warn, WITHOUT, &["doesn't support this card"]);
    }

    #[test]
    fn turned_off_on_purpose() {
        let m = Made::new();
        m.card();
        m.kernel_with(KERNEL, "extra/nvidia.ko.xz", true);
        m.pc.put("/etc/modprobe.d/power.conf", "# blacklist nouveau\nblacklist nvidia\n");
        m.expect(Mark::Warn, WITHOUT, &["the file /etc/modprobe.d/power.conf."]);
        m.pci("0000:0b:00.0", "0300", RYZEN, "amdgpu");
        m.expect(Mark::Info, "NVIDIA RTX 4070 is turned off by a setting", &["power.conf"]);
    }

    /// A file in /etc takes the place of one with the same name that a package brought.
    #[test]
    fn a_setting_that_was_taken_back() {
        let m = Made::new();
        for (row, off) in [
            ("install some-driver /bin/false", true),
            ("alias some_driver off", true),
            ("alias x some_driver", false),
            ("options some_driver a=1", false),
        ] {
            m.pc.put("/usr/lib/modprobe.d/a.conf", row);
            assert_eq!(turned_off(&m.pc, &["some-driver"]).is_some(), off, "{row}");
        }
        m.pc.put("/usr/lib/modprobe.d/a.conf", "blacklist some_driver");
        assert_eq!(turned_off(&m.pc, &["some-driver"]).unwrap(), "the file /usr/lib/modprobe.d/a.conf");
        m.pc.put("/etc/modprobe.d/a.conf", "");
        assert_eq!(turned_off(&m.pc, &["some-driver"]), None);
    }

    #[test]
    fn nouveau_although_the_other_one_is_installed() {
        let m = Made::new();
        m.pci("0000:01:00.0", "0300", NVIDIA, "nouveau");
        m.kernel_with(OLDER, "extra/nvidia/nvidia.ko.xz", true);
        m.kernel();
        m.rebuildable("akmods");
        let r = m.expect(Mark::Warn, "NVIDIA RTX 4070 uses nouveau instead of the installed NVIDIA driver", &[OLDER]);
        assert_eq!(suggested(&r), ["nvidia"]);
    }

    #[test]
    fn names_of_modules() {
        let m = Made::new();
        for (name, there) in [
            ("nvidia.ko", true),
            ("nvidia-current.ko.xz", true),
            ("nvidia-legacy-390xx.ko", true),
            ("nvidia-drm.ko", false),
            ("nvidia-current-uvm.ko", false),
            ("nvidia-wmi-ec-backlight.ko.zst", false),
            ("nvidiafb.ko", false),
            ("i2c-nvidia-gpu.ko", false),
        ] {
            let rows = format!("updates/dkms/{name}: a.ko\nkernel/x.ko: updates/dkms/nvidia.ko\n");
            m.pc.put(&format!("/usr/lib/modules/{KERNEL}/modules.dep"), rows);
            assert_eq!(nvidia_kernels(&m.pc).contains(KERNEL), there, "{name}");
        }
    }

    // ---- other devices ----

    #[test]
    fn amd_without_a_driver() {
        let m = Made::new();
        m.pci("0000:03:00.0", "0300", AMD, "");
        m.kernel();
        m.expect(Mark::Warn, AMD_WITHOUT, &["amdgpu", "isn't in use"]);
        m.pc.put("/proc/cmdline", "quiet nomodeset\n");
        assert!(m.check().details.contains("nomodeset"));
    }

    #[test]
    fn firmware_that_is_missing() {
        let m = Made::new();
        m.pci("0000:03:00.0", "0300", AMD, "");
        m.kernel();
        for line in [
            "amdgpu 0000:03:00.0: Direct firmware load for amdgpu/psp_13_0_10_sos.bin failed with error -2",
            "amdgpu 0000:03:00.0: firmware: failed to load amdgpu/psp_13_0_10_sos.bin (-2)",
        ] {
            m.says("dmesg", format!("[ 2.0] {line}"));
            m.expect(Mark::Warn, AMD_WITHOUT, &["\"amdgpu/psp_13_0_10_sos.bin\"", "likely", "linux-firmware"]);
        }
    }

    #[test]
    fn optional_firmware_is_harmless() {
        let m = Made::new();
        m.pci("0000:03:00.0", "0300", AMD, "amdgpu");
        fs::create_dir_all(m.pci("0000:04:00.0", "0280", WIFI, "iwlwifi").join("net/wlan0")).unwrap();
        m.pc.put("/sys/class/bluetooth/hci0/uevent", "");
        m.says(
            "dmesg",
            "amdgpu 0000:03:00.0: Direct firmware load for amdgpu/isp.bin failed with error -2\n\
             iwlwifi 0000:04:00.0: Direct firmware load for iwlwifi-ty-a0-gf-a0-99.ucode failed with error -2\n\
             bluetooth hci0: Direct firmware load for rtl_bt/rtl8761bu_config.bin failed with error -2",
        );
        assert_eq!(m.check().status, Mark::Ok);
    }

    #[test]
    fn wifi_that_never_came_up() {
        let m = Made::new();
        m.pci("0000:04:00.0", "0280", WIFI, "ath11k_pci");
        assert_eq!(m.check().status, Mark::Ok); // no interface alone can have other reasons
        m.says("dmesg", "ath11k_pci 0000:04:00.0: Direct firmware load for ath11k/x/amss.bin failed with error -2");
        let r = m.expect(Mark::Warn, "Intel Wi-Fi 6E(802.11ax) AX210/AX1675* 2x2 doesn't work", &["Wi-Fi", "amss.bin"]);
        assert!(!r.details.contains("Network, sound"));
    }

    #[test]
    fn wifi_without_a_driver() {
        let m = Made::new();
        m.pci("0000:04:00.0", "0280", WIFI, "");
        m.kernel();
        m.expect(Mark::Warn, "Intel Wi-Fi 6E(802.11ax) AX210/AX1675* 2x2 has no working driver", &["iwlwifi"]);
        m.pc.put("/etc/modprobe.d/off.conf", "blacklist iwlwifi\n");
        m.expect(Mark::Info, "Intel Wi-Fi 6E(802.11ax) AX210/AX1675* 2x2 is turned off by a setting", &["off.conf"]);
    }

    #[test]
    fn one_of_two_drivers_turned_off() {
        let m = Made::new();
        m.pci("0000:04:00.0", "0280", WIFI, "");
        m.kernel();
        let more = format!("{ALIASES}alias pci:v00008086d00002725sv*sd*bc*sc*i* other_wifi\n");
        m.pc.put(&format!("/usr/lib/modules/{KERNEL}/modules.alias"), more);
        m.pc.put("/etc/modprobe.d/off.conf", "blacklist other-wifi\n");
        assert_eq!(m.check().status, Mark::Warn);
        m.pc.put("/proc/cmdline", "quiet modprobe.blacklist=iwlwifi,pcspkr\n");
        assert_eq!(m.check().status, Mark::Info);
    }

    #[test]
    fn no_driver_in_this_kernel() {
        let m = Made::new();
        m.pci("0000:05:00.0", "0200", ("10ec", "9999"), "");
        m.kernel();
        m.expect(Mark::Warn, "Realtek network card (device 9999) has no working driver", &["found no driver", "newer kernel"]);
    }

    #[test]
    fn sound() {
        let m = Made::new();
        m.pci("0000:00:1f.3", "0403", ("8086", "a0c8"), "");
        assert_eq!(m.check().status, Mark::Warn);
        m.pci("0000:01:00.1", "0403", ("10de", "22bc"), "snd_hda_intel");
        assert_eq!(m.check().status, Mark::Info);
    }

    #[test]
    fn bluetooth_without_its_firmware() {
        let m = Made::new();
        m.pci("0000:03:00.0", "0300", RYZEN, "amdgpu");
        m.pc.put("/sys/class/bluetooth/hci0/uevent", "");
        let failed = "Bluetooth: hci0: Failed to load Intel firmware file intel/ibt-0041-0041.sfi (-2)";
        m.says("dmesg", failed);
        m.expect(Mark::Warn, "Bluetooth probably doesn't work", &["intel/ibt-0041-0041.sfi", "likely"]);
        m.says("dmesg", format!("{failed}\nBluetooth: hci0: Found device firmware: intel/ibt-0041-0041.sfi"));
        assert_eq!(m.check().status, Mark::Ok);
        for (line, file) in [
            ("Bluetooth: hci0: RTL: firmware file rtl_bt/rtl8761bu_fw not found", "rtl_bt/rtl8761bu_fw"),
            (
                "bluetooth hci0: Direct firmware load for mediatek/x.bin failed with error -2\nBluetooth: hci0: Failed to load firmware file (-2)",
                "mediatek/x.bin",
            ),
            ("Bluetooth: hci0: Failed to load firmware file (-2)", "couldn't be loaded"),
        ] {
            m.says("dmesg", line);
            m.expect(Mark::Warn, "Bluetooth probably doesn't work", &[file]);
        }
        m.says("dmesg", failed.replace("hci0", "hci7")); // not there anymore
        assert_eq!(m.check().status, Mark::Ok);
    }

    #[test]
    fn several_problems() {
        let m = Made::new();
        m.pci("0000:03:00.0", "0300", AMD, "");
        m.pci("0000:04:00.0", "0280", WIFI, "");
        m.pci("0000:05:00.0", "0200", LAN, "");
        m.kernel();
        assert_eq!(m.check().summary, format!("{AMD_WITHOUT}, and 2 more devices need a look"));
    }

    // ---- odd files ----

    #[test]
    fn nothing_is_claimed_about_an_unknown_kernel() {
        let m = Made::new();
        m.card();
        m.kernel_with(KERNEL, "extra/nvidia.ko", true);
        m.pc.put("/proc/sys/kernel/osrelease", "");
        let r = m.check();
        assert!(!r.details.contains("replaced") && !r.details.contains("newer"), "{}", r.details);
    }

    #[test]
    fn names_cant_control_the_window() {
        let m = Made::new();
        m.pc.put("/usr/share/hwdata/pci.ids", "10de  NVIDIA Corporation\n\t2786  AD104 [\x1b[31mBad\u{202e}\x07 Name]\n");
        m.card();
        m.pci("0000:02:00.0", "0200", ("ab\x1b", "\x07zz"), "");
        m.says("dmesg", "x 0000:01:00.0: Direct firmware load for a\x1b[2Jb failed with error -2");
        let r = m.check();
        assert!((r.summary.clone() + &r.details).chars().all(|c| crate::text::is_printable(c) || c == '\n'), "{r:?}");
    }

    #[test]
    fn names_of_devices() {
        let m = Made::new();
        let names = Names::read(&m.pc, "pci.ids");
        assert_eq!(short_name("1b4b", "1", "0100", &names), "Marvell Technology Group storage controller (device 1)");
        assert_eq!(short_name("ffff", "1", "0300", &names), "Maker ffff graphics card (device 1)");
    }

    #[test]
    fn rubbish_everywhere() {
        let m = Made::new();
        m.card();
        m.kernel_with(KERNEL, "extra/nvidia.ko", true);
        m.library("580.95.05", "/usr/lib64");
        m.loaded();
        m.secure_boot(true);
        let (mut files, mut todo) = (vec![], vec![m.pc.root.clone()]);
        while let Some(folder) = todo.pop() {
            for path in in_folder(&folder) {
                if path.is_dir() { todo.push(path) } else { files.push(path) }
            }
        }
        let mut state = 1u64;
        let mut chance = |below: usize| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as usize % below
        };
        for _ in 0..60 {
            let bytes: Vec<u8> = (0..chance(200)).map(|_| chance(256) as u8).collect();
            fs::write(&files[chance(files.len())], bytes).unwrap();
            check(&m.pc, &system(Pm::Dnf));
        }
    }

    #[test]
    fn folders_in_place_of_files() {
        let m = Made::new();
        m.card();
        let dep = format!("/usr/lib/modules/{KERNEL}/modules.dep");
        for name in ["/sys/module/nvidia/version", &dep, "/etc/modprobe.d/a.conf", "/sys/firmware/efi/efivars/SecureBoot-1", "/proc/fb"] {
            fs::create_dir_all(m.pc.path(name)).unwrap();
        }
        assert_eq!(m.check().status, Mark::Warn);
    }

    #[test]
    fn patterns_of_the_kernel() {
        for (pattern, text, yes) in
            [("a*c", "abcbc", true), ("a*c?", "abcbc", false), ("*", "", true), ("a?", "ab", true), ("a", "ab", false), ("a*b*", "acbd", true)]
        {
            assert_eq!(fits(pattern, text), yes, "{pattern} {text}");
        }
    }

    /// With the files of the PC that the tests run on, but without its programs.
    #[test]
    fn this_pc() {
        let folder = tempfile::tempdir().unwrap();
        let mut pc = Pc::pretend(folder.path());
        pc.root = "/".into();
        let begun = std::time::Instant::now();
        assert!(check(&pc, &System::default()).is_none_or(|r| r.title == "Drivers"));
        assert!(begun.elapsed().as_secs() < 2);
    }
}
