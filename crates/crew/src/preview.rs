// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What would the waiting updates change? This only looks: it never installs, removes or asks for a password.
//!
//! Each package manager is asked for a dry run of the same step that the admin helper would run. What can't be understood is left out of the
//! numbers and mentioned. What only root can see is named as such: `look` takes the answer of the helper, if there is one.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::UNIX_EPOCH;

use crew_base::sandboxes;
use regex::Regex;
use serde_json::Value;

use crate::packages::dnf_table;
use crate::pc::{Pc, Said, in_folder};
use crate::system::{Pm, System, os_release};
use crate::text::{human, printable};
use crate::xml::{self, Node};
use crate::{files, tr, trn};

/// Seconds for one question.
const LIMIT: f64 = 180.0;
/// Names of apps and devices are cut off after this many letters.
const LONGEST: usize = 90;
const APT_LISTS: &str = "/var/lib/apt/lists";
const ZYPP_CACHE: &str = "/var/cache/zypp/solv";
/// What it has read from the sources. Its time also changes when it has asked and nothing was new.
const ZYPP_READ: &str = "/var/cache/zypp/raw";
const PACMAN_DB: &str = "/var/lib/pacman";

pub fn offline() -> String {
    tr!("Couldn't look for updates. Is the PC online?")
}
pub fn never() -> String {
    tr!("The system hasn't looked for updates yet, and only the update step can do that.")
}
pub fn some_sources() -> String {
    tr!("Some package sources couldn't be reached, so updates may be missing.")
}
fn needs_root() -> String {
    tr!("What would be removed or added, and the sizes, can't be shown without a password.")
}
fn unmarked() -> String {
    tr!("This distro doesn't mark which updates fix security problems.")
}
fn missing() -> String {
    tr!("something it needs isn't available yet")
}
fn clash() -> String {
    tr!("it conflicts with another package")
}
fn waiting() -> String {
    tr!("something it needs isn't available yet, or another package would have to go")
}
fn phased() -> String {
    tr!("your distro hands it out in steps, and this PC's turn comes later")
}
fn on_purpose() -> String {
    tr!("it was told to stay at this version")
}

/// A pattern that is written in this file.
macro_rules! pattern {
    ($name:ident, $text:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($text).expect("a fixed pattern"));
    };
}

// ---------- what is found -----------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Update,
    New,
    Removed,
    Downgraded,
    /// It waits, but the update step would leave it.
    Held,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Group {
    Kernel,
    Graphics,
    Desktop,
    Base,
    Browsers,
    #[default]
    Rest,
    FlatpakApp,
    FlatpakRuntime,
}

/// Those of packages, in the order in which they are shown.
pub const GROUPS: [Group; 6] = [Group::Kernel, Group::Graphics, Group::Desktop, Group::Base, Group::Browsers, Group::Rest];

impl Group {
    pub fn title(self) -> String {
        match self {
            Group::Kernel => tr!("Kernel and firmware"),
            Group::Graphics => tr!("Graphics driver"),
            Group::Desktop => tr!("Desktop"),
            Group::Base => tr!("System base"),
            Group::Browsers => tr!("Web browsers"),
            Group::Rest => tr!("Everything else"),
            Group::FlatpakApp | Group::FlatpakRuntime => "Flatpak".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Package {
    pub name: String,
    pub kind: Kind,
    pub old: String,
    pub new: String,
    /// To download, in bytes.
    pub size: Option<u64>,
    pub security: bool,
    /// Why it is held back or removed.
    pub note: String,
    pub group: Group,
}

impl Package {
    fn new(name: impl Into<String>, kind: Kind, old: impl Into<String>, new: impl Into<String>) -> Package {
        Package { name: name.into(), kind, old: old.into(), new: new.into(), ..Package::default() }
    }

    fn removed(name: impl Into<String>, version: impl Into<String>, note: impl Into<String>) -> Package {
        Package { note: note.into(), ..Package::new(name, Kind::Removed, version, "") }
    }

    /// With this one version: the one that goes, or else the one that comes.
    fn at(name: impl Into<String>, kind: Kind, version: impl Into<String>) -> Package {
        if kind == Kind::Removed { Package::removed(name, version, "") } else { Package::new(name, kind, "", version) }
    }

    fn note(self, note: impl Into<String>) -> Package {
        Package { note: note.into(), ..self }
    }

    pub fn line(&self) -> String {
        let versions: Vec<&str> = [&self.old, &self.new].into_iter().filter(|v| !v.is_empty()).map(|v| v.as_str()).collect();
        let mut text = format!("{} {}", self.name, versions.join(&tr!(" to "))).trim_end().to_string();
        match self.kind {
            Kind::New => text += &tr!(" (new)"),
            Kind::Downgraded => text += &tr!(" (OLDER than now)"),
            _ => {}
        }
        if let Some(size) = self.size.filter(|size| *size > 0) {
            text += &format!(", {}", human(size));
        }
        if self.security {
            text += &format!(", {}", tr!("security"));
        }
        if self.note.is_empty() { text } else { format!("{text}: {}", self.note) }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Preview {
    /// Could the waiting updates be found out at all?
    pub known: bool,
    pub packages: Vec<Package>,
    pub held: Vec<Package>,
    pub flatpaks: Vec<Package>,
    pub firmware: Vec<Package>,
    /// Packages only. None: not known.
    pub download: Option<u64>,
    /// How much more is used afterwards. Less than 0: space becomes free.
    pub disk: Option<i64>,
    /// Why a restart will be needed.
    pub restart: Vec<String>,
    /// Why signing out is needed, and enough.
    pub sign_out: Vec<String>,
    /// Why the update step would stop and install nothing.
    pub stuck: Option<String>,
    /// Whole sentences: what is missing here, and how old it is.
    pub notes: Vec<String>,
    /// The sentence for the summary when nothing is known.
    pub reason: Option<String>,
    /// Lines that weren't understood.
    pub unclear: usize,
}

fn add_once(all: &mut Vec<String>, text: String) {
    if !all.contains(&text) {
        all.push(text);
    }
}

fn names(rows: &[&Package]) -> String {
    const MOST: usize = 5;
    let shown = rows.iter().take(MOST).map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ");
    if rows.len() > MOST { shown + &tr!(" and {n} more", n = rows.len() - MOST) } else { shown }
}

impl Preview {
    pub fn removed(&self) -> impl Iterator<Item = &Package> {
        self.packages.iter().filter(|p| p.kind == Kind::Removed)
    }

    /// Those that go without anything that takes their place.
    fn lost(&self) -> Vec<&Package> {
        self.removed().filter(|p| p.note.is_empty()).collect()
    }

    fn coming(&self) -> impl Iterator<Item = &Package> {
        self.packages.iter().filter(|p| p.kind != Kind::Removed)
    }

    fn older(&self) -> Vec<&Package> {
        self.packages.iter().filter(|p| p.kind == Kind::Downgraded).collect()
    }

    pub fn groups(&self) -> Vec<(Group, Vec<&Package>)> {
        let of = |group: Group| {
            let mut rows: Vec<&Package> = self.packages.iter().filter(|p| p.group == group).collect();
            rows.sort_by(|a, b| a.name.cmp(&b.name));
            (group, rows)
        };
        GROUPS.into_iter().map(of).filter(|(_, rows)| !rows.is_empty()).collect()
    }

    fn note(&mut self, text: String) {
        add_once(&mut self.notes, text);
    }

    /// Sorts the packages into groups, and finds out what has to be started again.
    fn follow_up(&mut self) {
        let coming: HashSet<String> = self.packages.iter().filter(|p| p.kind == Kind::New).map(|p| p.name.clone()).collect();
        let (mut restart, mut sign_out) = (vec![], vec![]);
        for p in &mut self.packages {
            let sorted = sort(&p.name);
            p.group = sorted.group;
            if p.kind != Kind::Removed {
                restart.extend(sorted.restart);
                sign_out.extend(sorted.sign_out);
            } else if p.group == Group::Kernel && p.note.is_empty() && coming.contains(&p.name) {
                p.note = tr!("an old kernel, newer ones stay");
            }
        }
        if self.stuck.is_none() {
            restart.sort();
            restart.into_iter().for_each(|r| add_once(&mut self.restart, r.words()));
            sign_out.into_iter().for_each(|s| add_once(&mut self.sign_out, s.words()));
        }
    }

    pub fn summary(&self) -> String {
        let restart = match &self.restart[..] {
            [] => String::new(),
            why => tr!(" A restart will be needed: {names}.", names = why.join(", ")),
        };
        let coming = self.coming().count();
        let text = if !self.known {
            self.reason.clone().unwrap_or_else(|| tr!("Couldn't look for updates.")) + &restart
        } else if let Some(stuck) = &self.stuck {
            if coming > 0 {
                trn!(
                    "{n} package has an update, but the update step would stop and install nothing: {why}.",
                    "{n} packages have updates, but the update step would stop and install nothing: {why}.",
                    coming,
                    why = stuck
                )
            } else {
                tr!("The update step would stop and install nothing: {stuck}.", stuck)
            }
        } else if self.packages.is_empty() {
            tr!("No system updates are waiting.") + &self.held_back() + &restart
        } else {
            self.changes(coming) + &self.held_back() + &restart + &self.signing_out()
        };
        text + &self.others()
    }

    fn changes(&self, coming: usize) -> String {
        let mut text = if coming > 0 {
            let size = self.download.filter(|n| *n > 0).map(|n| tr!(", {size} to download", size = human(n))).unwrap_or_default();
            trn!("{n} package", "{n} packages", coming) + &size + "."
        } else {
            tr!("Nothing is updated.")
        };
        let safe = self.coming().filter(|p| p.security).count();
        if safe > 0 {
            text += &trn!(" {n} of them is a security update.", " {n} of them are security updates.", safe);
        }
        let (lost, older) = (self.lost(), self.older());
        if !lost.is_empty() {
            text += &tr!(" {n} will be REMOVED: {names}.", n = lost.len(), names = names(&lost));
        }
        if !older.is_empty() {
            text += &trn!(
                " {n} goes back to an older version: {names}.",
                " {n} go back to an older version: {names}.",
                older.len(),
                names = names(&older)
            );
        }
        text
    }

    fn held_back(&self) -> String {
        if self.held.is_empty() { String::new() } else { trn!(" {n} is held back.", " {n} are held back.", self.held.len()) }
    }

    fn signing_out(&self) -> String {
        if self.sign_out.is_empty() || !self.restart.is_empty() {
            return String::new();
        }
        tr!(" Sign out and in again afterwards: {names}.", names = self.sign_out.join(", "))
    }

    /// What is updated besides the packages of the system.
    fn others(&self) -> String {
        let apps = self.flatpaks.iter().filter(|p| p.group == Group::FlatpakApp).count();
        let runtimes = self.flatpaks.len() - apps;
        let mut more = vec![];
        if apps > 0 {
            more.push(trn!("{n} Flatpak app", "{n} Flatpak apps", apps));
        }
        if runtimes > 0 {
            more.push(trn!("{n} Flatpak runtime", "{n} Flatpak runtimes", runtimes));
        }
        let size = self.flatpaks.iter().filter_map(|p| p.size).fold(0, u64::saturating_add);
        if let Some(last) = more.last_mut().filter(|_| size > 0) {
            *last += &tr!(", {size} to download", size = human(size));
        }
        if !self.firmware.is_empty() {
            more.push(trn!("{n} firmware update", "{n} firmware updates", self.firmware.len()));
        }
        if more.is_empty() { String::new() } else { tr!(" Also {names}.", names = more.join(&tr!(" and "))) }
    }

    /// All of it as text. What could be a bad surprise comes first.
    pub fn details(&self) -> String {
        let mut text = vec![self.summary()];
        let mut part = |title: String, rows: Vec<&Package>, in_groups: bool| {
            if rows.is_empty() {
                return;
            }
            text.extend([String::new(), format!("{title}:")]);
            for p in rows {
                let gone = if in_groups && p.kind == Kind::Removed { tr!(" (REMOVED)") } else { String::new() };
                text.push(format!("  {}{gone}", p.line()));
            }
        };
        part(tr!("Will be REMOVED"), self.lost(), false);
        part(tr!("Goes back to an older version"), self.older(), false);
        self.groups().into_iter().for_each(|(group, rows)| part(group.title(), rows, true));
        part(tr!("Held back"), self.held.iter().collect(), false);
        part("Flatpak".into(), self.flatpaks.iter().collect(), false);
        part(tr!("Firmware"), self.firmware.iter().collect(), false);
        let disk = self.disk.unwrap_or(0);
        if disk > 0 {
            text.extend([String::new(), tr!("{size} of disk space will be used in addition.", size = human(disk))]);
        } else if disk < 0 {
            text.extend([String::new(), tr!("{size} of disk space will become free.", size = human(disk.unsigned_abs()))]);
        }
        if !self.notes.is_empty() {
            text.push(String::new());
            text.extend(self.notes.iter().cloned());
        }
        text.join("\n")
    }
}

// ---------- what matters, by name ---------------------------------------------

/// Why a restart is needed, in the order in which it is said. The list follows dnf's needs-restarting, plus the graphics driver, because its
/// kernel part and the rest must be of one version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Restart {
    Kernel,
    Driver,
    Systemd,
    Glibc,
    Dbus,
    Microcode,
    Firmware,
}

impl Restart {
    pub fn words(self) -> String {
        match self {
            Restart::Kernel => tr!("new kernel"),
            Restart::Driver => tr!("new graphics driver"),
            Restart::Systemd => "systemd".into(),
            Restart::Glibc => tr!("glibc, which every program uses"),
            Restart::Dbus => "D-Bus".into(),
            Restart::Microcode => tr!("processor microcode"),
            Restart::Firmware => tr!("device firmware"),
        }
    }
}

/// Why signing out and in again is enough.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignOut {
    Mesa,
    Desktop,
}

impl SignOut {
    pub fn words(self) -> String {
        match self {
            SignOut::Mesa => tr!("graphics (Mesa)"),
            SignOut::Desktop => tr!("desktop"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Sorted {
    pub group: Group,
    pub restart: Option<Restart>,
    pub sign_out: Option<SignOut>,
}

/// The first line that fits a name counts.
static RULES: LazyLock<Vec<(Regex, Sorted)>> = LazyLock::new(|| {
    let kernel_words = r"headers|devel|tools|docs?|macros|source|syms|srpm|cross|abi|livepatch|debug\w*|hook";
    let plain = |group| Sorted { group, ..Sorted::default() };
    let restart = |group, why| Sorted { restart: Some(why), ..plain(group) };
    let sign_out = |group, why| Sorted { sign_out: Some(why), ..plain(group) };
    let rules = [
        (
            r"(intel|amd64)-microcode|microcode_ctl|(intel|amd)-ucode|ucode-(intel|amd)|amd-ucode-firmware".to_string(),
            restart(Group::Kernel, Restart::Microcode),
        ),
        // the programs that update firmware begin with "firmware-", too: see `sort`
        (r"(linux|kernel)-firmware(-.+)?|firmware-.+|.+-firmware|raspberrypi-bootloader|rpi-eeprom".into(), restart(Group::Kernel, Restart::Firmware)),
        (
            r"(lib32-)?(egl-)?nvidia-(settings|container|prime|persistenced|vaapi|docker|modprobe).*|libnvidia-container.*|mesa-(utils|demos).*"
                .into(),
            plain(Group::Graphics),
        ),
        (r".*nvidia.*|amdgpu-dkms.*".into(), restart(Group::Graphics, Restart::Driver)),
        (
            [
                r"(lib32-|multilib-)?mesa(-.+)?|.+-mesa(-.+|\d+)?|mesa-.+|mesa-vulkan-drivers|(lib32-)?vulkan-(radeon|intel|nouveau)|",
                r"libvulkan_.+|libgbm1",
            ]
            .concat(),
            sign_out(Group::Graphics, SignOut::Mesa),
        ),
        (
            format!(r"kernel-(.+-)?({kernel_words})(-.+)?|linux\d*-(.+-)?headers(-.+)?|linux-(tools|modules-hook).*"),
            plain(Group::Kernel),
        ),
        (
            [
                r"kernel(-.+)?|linux\d*(-rt)?|linux-(image|modules)-.+|",
                r"linux-(lts|zen|hardened|rt|cachyos|mainline|xanmod|tkg|clear|generic|lowlatency|oem|aarch64|rpi|raspi|asahi)(-.+)?|raspberrypi-kernel",
            ]
            .concat(),
            restart(Group::Kernel, Restart::Kernel),
        ),
        (
            [
                r"plasma-(workspace|desktop|shell)|kwin(-(x11|wayland|common))?|gnome-(shell|session)(-(bin|common))?|mutter|cinnamon(-session)?|muffin|",
                r"xfce4-(session|panel)|xfwm4|xfdesktop4?|mate-(session-manager|panel)|marco|lxqt-(session|panel)|budgie-(desktop|core)|",
                r"cosmic-(session|comp|panel)|sway|hyprland|labwc|niri|",
                r"xorg-server|xserver-xorg-core|xorg-x11-server(-Xorg)?|(xorg-)?xwayland|xorg-x11-server-xwayland",
            ]
            .concat(),
            sign_out(Group::Desktop, SignOut::Desktop),
        ),
        (
            [
                r"plasma\d?-.+|kde-.+|kwin.*|gnome-.+|cosmic-.+|xfce4-.+|cinnamon-.+|mate-.+|lxqt-.+|nemo|nautilus|dolphin|sddm.*|gdm3?|lightdm.*|",
                r"xdg-desktop-portal.*",
            ]
            .concat(),
            plain(Group::Desktop),
        ),
        ("systemd".into(), restart(Group::Base, Restart::Systemd)),
        ("glibc|libc6".into(), restart(Group::Base, Restart::Glibc)),
        (r"dbus|dbus-(broker|daemon|1|1-daemon|bin)".into(), restart(Group::Base, Restart::Dbus)),
        (
            [
                r"systemd-.+|libsystemd\d*|libudev\d*|udev|glibc-.+|libc-bin|libc6-.+|dbus-.+|libdbus.+|openssl.*|libssl.+|libopenssl.+|gnutls|",
                r"libgnutls.+|grub.*|shim.*|dracut.*|initramfs-tools.*|mkinitcpio.*|pam|pam-.+|libpam.+|polkit.*|policykit.*|sudo.*|bash|coreutils.*|",
                r"util-linux.*|filesystem|base-files|dnf\d?|dnf-.+|rpm|rpm-.+|libdnf.+|apt|apt-.+|libapt.+|dpkg.*|pacman|pacman-.+|zypper|libzypp|",
                r"NetworkManager|network-manager",
            ]
            .concat(),
            plain(Group::Base),
        ),
        (
            [
                r"(mozilla)?firefox.*|(ungoogled-)?chromium.*|google-chrome.*|brave(-browser.*|-bin|-origin.*)?|microsoft-edge.*|vivaldi.*|opera(-.+)?|",
                r"librewolf.*|zen-browser.*|floorp.*|waterfox.*|epiphany(-browser)?|falkon|konqueror|qutebrowser|mullvad-browser|tor-?browser.*",
            ]
            .concat(),
            plain(Group::Browsers),
        ),
    ];
    rules.into_iter().map(|(words, sorted)| (Regex::new(&format!("(?i)^(?:{words})$")).expect("a fixed pattern"), sorted)).collect()
});

/// The group of a package, and what has to be started again after its update.
pub fn sort(name: &str) -> Sorted {
    pattern!(KIND, r":\w+$|\.(i[3-6]86|x86_64|aarch64|noarch)$");
    pattern!(UPDATER, r"(?i)^firmware-(manager|updater)");
    let plain = KIND.replace(name, "");
    let fits = |(words, sorted): &&(Regex, Sorted)| {
        let is_program = sorted.restart == Some(Restart::Firmware) && UPDATER.is_match(&plain) && !plain.to_lowercase().ends_with("-firmware");
        words.is_match(&plain) && !is_program
    };
    RULES.iter().find(fits).map(|(_, sorted)| *sorted).unwrap_or_default()
}

// ---------- asking ------------------------------------------------------------

fn ask(pc: &Pc, cmd: &[&str]) -> Said {
    pc.ask(LIMIT, &[], cmd)
}

/// "1,234 kB" or "4.9 KiB" as bytes
pub fn size(text: &str) -> Option<u64> {
    pattern!(SIZE, r"([0-9][0-9.,]*)\W*([kKMGT]?)(i?)B\b");
    let m = SIZE.captures(text)?;
    let step: f64 = if m[3].is_empty() { 1000.0 } else { 1024.0 };
    let power = match &m[2] {
        "" => 0,
        "k" | "K" => 1,
        "M" => 2,
        "G" => 3,
        _ => 4,
    };
    Some((m[1].replace(',', "").parse::<f64>().ok()? * step.powi(power)).round_ties_even() as u64)
}

fn signed(bytes: u64) -> i64 {
    i64::try_from(bytes).unwrap_or(i64::MAX)
}

/// One reason in plain words, from what the package manager says about packages that don't fit together.
fn why_stuck(text: &str) -> String {
    pattern!(NOTHING, r"nothing provides '?([^\s',]+)'?.*? needed by (?:the to be installed )?(\S+)");
    pattern!(BREAKS, r"installing (\S+) \(\S+\) breaks dependency '([^']+)' required by (\S+)");
    pattern!(CONFLICT, r":: (\S+)-[^-\s]+-[^-\s]+ and (\S+)-[^-\s]+-[^-\s]+ are in conflict");
    pattern!(VERSION, r"-[^-]+-[^-]+$");
    if let Some(m) = NOTHING.captures(text) {
        return tr!("{x} needs {m}, which isn't available", x = VERSION.replace(&m[2], ""), m = m[1]);
    }
    if let Some(m) = BREAKS.captures(text) {
        return tr!("{m} needs {m2}, and the update brings another {m3}", m = m[3], m2 = m[2], m3 = m[1]);
    }
    if let Some(m) = CONFLICT.captures(text) {
        return tr!("{m} and {m2} can't be installed together", m = m[1], m2 = m[2]);
    }
    tr!("some installed packages don't fit together")
}

fn says(p: &mut Preview, text: &str) {
    let lines: Vec<String> = text.lines().filter(|line| !line.trim().is_empty()).take(12).map(|line| printable(line, 200)).collect();
    if !lines.is_empty() {
        p.note(tr!("The package manager says: ") + &lines.join(" / "));
    }
}

/// The name of a package. Of two kinds of one package, the one for old programs says so.
fn label(name: &str, arch: &str) -> String {
    pattern!(OLD, r"^i[3-6]86$");
    if OLD.is_match(arch) { format!("{name}.{arch}") } else { name.into() }
}

fn no_epoch(version: &str) -> &str {
    version.strip_prefix("0:").unwrap_or(version)
}

/// When the newest of these was changed.
fn newest(places: &[PathBuf]) -> Option<f64> {
    let time = |place: &PathBuf| Some(place.metadata().ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs_f64());
    places.iter().filter_map(time).max_by(f64::total_cmp)
}

/// When apt last asked for news, or None when it has never done that.
pub fn looked(pc: &Pc) -> Option<f64> {
    pattern!(LIST, r"_(Packages|InRelease|Release)(\.|$)");
    let lists = pc.path(APT_LISTS);
    let is_list = |p: &PathBuf| p.file_name().is_some_and(|name| LIST.is_match(&name.to_string_lossy()));
    if !in_folder(&lists).iter().any(is_list) {
        return None;
    }
    newest(&[lists.join("partial"), pc.path("/var/lib/apt/periodic/update-success-stamp"), lists])
}

/// The same for zypper.
pub fn zypper_looked(pc: &Pc) -> Option<f64> {
    let sources = pc.list(ZYPP_CACHE).into_iter().filter(|f| f.file_name().is_some_and(|name| name != "@System"));
    let known = newest(&sources.map(|f| f.join("solv")).collect::<Vec<_>>())?;
    let read = newest(&pc.list(ZYPP_READ).into_iter().map(|f| f.join("repodata/repomd.xml")).collect::<Vec<_>>());
    Some(read.map_or(known, |read| read.max(known)))
}

/// Too long ago for "nothing is waiting" to mean anything.
pub fn is_stale(pc: &Pc, at: f64) -> bool {
    pc.now() - at > 7.0 * 86400.0
}

pub fn when(pc: &Pc, at: f64) -> String {
    match ((pc.now() - at) / 86400.0).floor() as i64 {
        ..1 => tr!("today"),
        1 => tr!("yesterday"),
        days => tr!("{days} days ago", days),
    }
}

/// How old is what the system knows? For the two package managers where only root can ask for news.
fn last_look(pc: &Pc, p: &mut Preview, at: Option<f64>) {
    if let Some(at) = at {
        p.note(tr!(
            "This is as of the last time the system looked for updates: {when}. The update step looks again first, so there can be more.",
            when = when(pc, at)
        ));
    }
}

// ---------- dnf 5 -------------------------------------------------------------

fn dnf5(pc: &Pc, p: &mut Preview) {
    pattern!(GONE, "Usable URL not found|Failed to download|Curl error");
    pattern!(ANSWER, r"(?m)^Upgrading:|Transaction Summary|^(Installing|Removing|Downgrading|Skipping)\b.*:$");
    pattern!(DOWNLOAD, r"Need to download (.+?B)\.");
    pattern!(DISK, r"After this operation, (.+?B) (extra will be used|will be freed)");
    // it cuts long versions off otherwise
    let ask_wide = |how: &str| pc.ask(LIMIT, &[("DNF5_FORCE_COLUMNS", "500".as_ref())], ["dnf", "upgrade", how, "--assumeno"]);
    let answered = |said: &Said| ANSWER.is_match(&said.out);
    let mut said = ask_wide("--refresh");
    let gone = GONE.is_match(&said.errors);
    // without the sources of the distribution, it would have ended with an error
    let nothing = |said: &Said| said.code == 0 && (said.errors.clone() + &said.out).contains("Nothing to do");
    if !answered(&said) && gone && !nothing(&said) {
        said = ask_wide("-C"); // with what it still knows
        if !answered(&said) {
            p.reason = Some(offline());
            return;
        }
    }
    if gone {
        p.note(some_sources());
    }
    let all = said.errors.clone() + &said.out;
    if !answered(&said) {
        if let Some((_, problem)) = all.split_once("Failed to resolve") {
            (p.known, p.stuck) = (true, Some(why_stuck(&all)));
            says(p, problem.split_once('\n').map_or("", |(_, rest)| rest));
            let listed = ask(pc, &["dnf", "-q", "-C", "check-upgrade"]).out;
            let package = |(full, version): (String, String)| {
                let (name, arch) = full.rsplit_once('.').unwrap_or((&full, ""));
                Package::new(label(name, arch), Kind::Update, "", no_epoch(&version))
            };
            p.packages = dnf_table(&listed).into_iter().map(package).collect();
        } else if nothing(&said) {
            p.known = true;
        } else {
            p.reason = Some(offline());
        }
        return;
    }
    p.known = true;
    read_dnf5(p, &said.out);
    p.download = DOWNLOAD.captures(&all).and_then(|m| size(&m[1]));
    p.disk = DISK.captures(&all).map(|m| {
        let bytes = signed(size(&m[1]).unwrap_or(0));
        if m[2].starts_with("extra") { bytes } else { -bytes }
    });

    let coming: HashMap<String, usize> =
        p.packages.iter().enumerate().filter(|(_, x)| x.kind != Kind::Removed).map(|(at, x)| (x.name.clone(), at)).collect();
    if !coming.is_empty() {
        let exact = |x: &Package| match x.name.strip_suffix(".i686") {
            Some(name) => format!("{name}-{}.i686", x.new),
            None => format!("{}-{}.*", x.name, x.new),
        };
        let wanted: Vec<String> = p.coming().map(exact).collect();
        let cmd = ["dnf", "-q", "-C", "repoquery", "--qf", "%{name} %{arch} %{evr} %{downloadsize}\n"];
        let sizes = ask(pc, &cmd.into_iter().chain(wanted.iter().map(String::as_str)).collect::<Vec<_>>()).out;
        for line in sizes.lines() {
            let [name, arch, version, bytes] = line.split_whitespace().collect::<Vec<_>>()[..] else { continue };
            if let (Some(at), Ok(bytes)) = (coming.get(&label(name, arch)), bytes.parse())
                && p.packages[*at].new == no_epoch(version)
            {
                p.packages[*at].size = Some(bytes);
            }
        }
    }
    let said = ask(pc, &["dnf", "-q", "-C", "advisory", "list", "--security", "--json"]);
    let Some(fixes) = (said.code == 0).then(|| advisories(&said.out)).flatten() else {
        p.note(tr!("Security updates couldn't be marked."));
        return;
    };
    for full in fixes {
        let (name, arch) = full.rsplit_once('.').unwrap_or(("", &full));
        if let Some(at) = coming.get(&label(name.rsplitn(3, '-').last().unwrap_or(name), arch)) {
            p.packages[*at].security = true;
        }
    }
}

/// The packages that fix something, such as "firefox-2-1.x86_64".
fn advisories(json: &str) -> Option<Vec<String>> {
    if matches!(json.trim(), "" | "{}") {
        return Some(vec![]);
    }
    let rows: Vec<Value> = serde_json::from_str(json).ok()?;
    rows.iter().map(|row| Some(row.get("nevra")?.as_str()?.to_string())).collect()
}

fn read_dnf5(p: &mut Preview, out: &str) {
    pattern!(SKIP, "(?i)group|module|reason");
    pattern!(VERSION, r"^([0-9]+:)?[\w.+~^]+-[\w.+~^]+$");
    let kinds = [
        ("Installing", Kind::New),
        ("Upgrading", Kind::Update),
        ("Downgrading", Kind::Downgraded),
        ("Removing", Kind::Removed),
        ("Skipping", Kind::Held),
    ];
    let mut found: Vec<Package> = vec![];
    let (mut kind, mut skip, mut why) = (None, true, String::new());
    let mut last: Option<usize> = None; // a line about what is replaced belongs to it
    for line in out.lines() {
        if line.starts_with("Transaction Summary") {
            break;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.is_empty() || line.starts_with("Package ") {
            continue;
        }
        if !line.starts_with(char::is_whitespace) {
            kind = kinds.iter().find(|(start, _)| line.starts_with(start)).map(|(_, kind)| *kind);
            skip = SKIP.is_match(line) || !line.ends_with(':');
            why = if line.contains("conflicts") {
                clash()
            } else if kind == Some(Kind::Held) {
                missing()
            } else if line.contains("unused") {
                tr!("nothing needs it anymore")
            } else {
                String::new()
            };
            last = None;
            continue;
        }
        if skip {
            continue;
        }
        let replaced = words[0] == "replacing";
        let words = &words[usize::from(replaced)..];
        let (Some(kind), [name, arch, version, _, _, ..]) = (kind, words) else {
            p.unclear += 1;
            continue;
        };
        if !VERSION.is_match(version) || replaced && last.is_none() {
            p.unclear += 1;
            continue;
        }
        let (name, version) = (label(name, arch), no_epoch(version));
        let Some(newer) = last.filter(|_| replaced) else {
            found.push(Package::at(name, kind, version).note(why.clone()));
            last = Some(found.len() - 1);
            continue;
        };
        if name == found[newer].name {
            found[newer].old = version.into();
        } else if !found.iter().any(|x| x.kind == Kind::Removed && x.name == name && x.old == version) {
            let note = tr!("replaced by {name}", name = found[newer].name);
            found.push(Package::removed(name, version, note));
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    (p.held, p.packages) = found.into_iter().partition(|x| x.kind == Kind::Held);
}

// ---------- dnf 4 -------------------------------------------------------------

/// One line about each package. The word in front tells them from everything else that dnf says.
const DNF4_ROW: &str = "package %{name} %{arch} %{evr} %{downloadsize} %{installsize}";

/// Of each package and version: how much is to download, and how much it takes on the disk.
type Needs = HashMap<(String, String), (u64, u64)>;

fn dnf4_rows(out: &str) -> impl Iterator<Item = Vec<&str>> {
    out.lines().filter_map(|line| Some(line.strip_prefix("package ")?.split_whitespace().collect()))
}

fn dnf4_needs(out: &str) -> Needs {
    let row = |r: Vec<&str>| {
        let [name, arch, version, down, there] = r[..] else { return None };
        Some(((label(name, arch), no_epoch(version).to_string()), (down.parse().ok()?, there.parse().ok()?)))
    };
    dnf4_rows(out).filter_map(row).collect()
}

/// "RLSA-2026:1 Important/Sec. expat-2.5.0-9.el9.x86_64": the package that this is about.
fn dnf4_fix(line: &str) -> Option<String> {
    let [_, kind, full] = line.split_whitespace().collect::<Vec<_>>()[..] else { return None };
    let (name, arch) = full.rsplit_once('.').filter(|_| kind.ends_with("Sec."))?;
    Some(label(name.rsplitn(3, '-').nth(2)?, arch))
}

/// Where dnf keeps what it loads for this account.
fn dnf4_cache(pc: &Pc) -> Option<PathBuf> {
    let mine = |f: &PathBuf| {
        f.file_name().is_some_and(|name| name.to_string_lossy().starts_with("dnf-"))
            && f.symlink_metadata().is_ok_and(|m| m.is_dir() && m.uid() == nix::unistd::geteuid().as_raw())
    };
    pc.list("/var/tmp").into_iter().filter(mine).max_by_key(|f| f.metadata().and_then(|m| m.modified()).ok())
}

/// What the update step would do there. "dnf upgrade" wants to be root even if it is only asked. In a namespace of its own this account is that, for
/// this one program and without the rights: it works everything out and could change nothing, and the answer to its question is no anyway.
fn dnf4_plan(pc: &Pc, cache: &Path) -> Option<Said> {
    pattern!(ANSWER, r"(?m)^(Dependencies resolved|Nothing to do)\.|^\s*Problem( \d+)?:");
    if !pc.have("unshare") {
        return None;
    }
    let folder = tempfile::Builder::new().prefix("tux-crew-").tempdir().ok()?;
    for name in ["history.sqlite", "history.sqlite-wal"] {
        // which packages somebody asked for. It wants to write there, so it gets a copy
        let _ = fs::copy(pc.path("/var/lib/dnf").join(name), folder.path().join(name));
    }
    let place = |what: &str, at: &Path| format!("--setopt={what}={}", at.display());
    let places = [place("cachedir", cache), place("logdir", folder.path()), place("persistdir", folder.path())];
    let cmd = ["unshare", "-r", "dnf", "-C", "upgrade", "--assumeno"].into_iter().chain(places.iter().map(String::as_str));
    let said = ask(pc, &cmd.collect::<Vec<_>>());
    (ANSWER.is_match(&said.out) || ANSWER.is_match(&said.errors)).then_some(said) // some systems don't allow such a namespace
}

/// The table of what would change. A line that is too long for it goes on in the next one, below the other columns.
fn dnf4_table(out: &str) -> Vec<(&str, Vec<&str>)> {
    let mut rows: Vec<(&str, Vec<&str>)> = vec![];
    let mut title = "";
    for line in out.lines().skip_while(|line| !line.starts_with("Dependencies resolved")).skip(1) {
        if line.starts_with("Transaction Summary") {
            break;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let deep = line.len() - line.trim_start_matches(' ').len();
        match (deep, rows.last_mut()) {
            _ if words.is_empty() || line.starts_with(['=', '(']) || words[0] == "Package" && title.is_empty() => {}
            (0, _) => title = line,
            (2.., Some((_, row))) if words[0] != "replacing" => row.extend(words),
            _ => rows.push((title, words)),
        }
    }
    rows
}

fn dnf4(pc: &Pc, p: &mut Preview) {
    // with what it loaded a moment ago, or some days ago when it is offline now
    let kept = || dnf4_cache(pc).map_or_else(Vec::new, |cache| vec!["-C".to_string(), format!("--setopt=cachedir={}", cache.display())]);
    let query = |how: &[String], what: &[&str]| {
        let how = how.iter().map(String::as_str);
        let said = ask(pc, &["dnf"].into_iter().chain(how).chain(["repoquery"]).chain(what.iter().copied()).collect::<Vec<_>>());
        (said.code == 0).then_some(said)
    };
    let newer = ["--upgrades", "--latest-limit=1", "--qf", DNF4_ROW];
    let fresh = query(&["--refresh".to_string()], &newer);
    let old = fresh.is_none();
    let Some(listed) = fresh.or_else(|| query(&kept(), &newer)) else {
        p.reason = Some(offline());
        return;
    };
    p.known = true;
    let kept = kept();
    let mut needs = dnf4_needs(&listed.out);
    let could: BTreeMap<String, String> = needs.keys().cloned().collect();
    let plan = dnf4_cache(pc).and_then(|cache| dnf4_plan(pc, &cache));
    let skips = |said: &Said| said.errors.contains("Ignoring repositories:") || said.out.contains("Ignoring repositories:");
    if old || skips(&listed) || plan.as_ref().is_some_and(skips) {
        p.note(some_sources());
    }
    // "repoquery --security" would also mark what only follows on a fix that is installed already
    let how = kept.iter().map(String::as_str);
    let said = ask(pc, &["dnf", "-q"].into_iter().chain(how).chain(["updateinfo", "list", "--security", "--updates"]).collect::<Vec<_>>());
    if said.code != 0 {
        p.note(tr!("Security updates couldn't be marked."));
    }
    let fixes: HashSet<String> = said.out.lines().filter_map(dnf4_fix).collect();
    let all_of_them = |p: &mut Preview| {
        let package =
            |(name, version): (&String, &String)| Package { security: fixes.contains(name), ..Package::new(name, Kind::Update, "", version) };
        p.packages = could.iter().map(package).collect();
    };
    if let Some(broken) = plan.as_ref().filter(|said| !said.out.contains("Dependencies resolved.") && !said.out.contains("Nothing to do.")) {
        let all = broken.errors.clone() + &broken.out;
        p.stuck = Some(why_stuck(&all));
        let problem = all.split_once("Error:").map_or("", |(_, rest)| rest);
        says(p, &problem.lines().filter(|line| !line.starts_with('(')).collect::<Vec<_>>().join("\n")); // hints for its command line
        all_of_them(p);
        return;
    }

    let there = ask(pc, &["rpm", "-qa", "--qf", "%{NAME} %{ARCH} %{EPOCHNUM}:%{VERSION}-%{RELEASE} %{LONGSIZE}\n"]).out;
    let mut installed: HashMap<String, Vec<(&str, i64)>> = HashMap::new();
    for line in there.lines() {
        if let [name, arch, version, size] = line.split_whitespace().collect::<Vec<_>>()[..] {
            installed.entry(label(name, arch)).or_default().push((no_epoch(version), size.parse().map_or(0, signed)));
        }
    }
    let mut unsure: Vec<String> = vec![]; // those that come along, with the names by which dnf finds them
    let mut held: HashMap<String, String> = HashMap::new();
    match &plan {
        Some(plan) => read_dnf4(p, &plan.out, &could, &mut unsure, &mut held),
        None => {
            all_of_them(p);
            p.note(tr!("What would be added or removed besides that can't be shown without a password."));
        }
    }
    if !unsure.is_empty() {
        let what: Vec<&str> = ["--qf", DNF4_ROW].into_iter().chain(unsure.iter().map(String::as_str)).collect();
        needs.extend(query(&kept, &what).map(|said| dnf4_needs(&said.out)).unwrap_or_default());
    }
    let (mut download, mut disk) = (0u64, 0i64);
    for x in &mut p.packages {
        let before = installed.get(&x.name).map_or(&[][..], |all| all);
        if x.kind == Kind::Removed {
            disk = disk.saturating_sub(before.iter().find(|(version, _)| *version == x.old).map_or(0, |(_, size)| *size));
            continue;
        }
        x.security = fixes.contains(&x.name);
        if let Some((down, there)) = needs.get(&(x.name.clone(), x.new.clone())) {
            x.size = Some(*down);
            (download, disk) = (download.saturating_add(*down), disk.saturating_add(signed(*there)));
        }
        if let (Kind::Update | Kind::Downgraded, Some((version, size))) = (x.kind, before.last()) {
            x.old = version.to_string();
            disk = disk.saturating_sub(*size);
        }
    }
    (p.download, p.disk) = (Some(download), plan.is_some().then_some(disk));
    let coming: HashSet<&String> = p.packages.iter().filter(|x| x.kind != Kind::Removed).map(|x| &x.name).collect();
    p.held = could
        .iter()
        .filter(|(name, _)| !coming.contains(name))
        .map(|(name, version)| Package::new(name, Kind::Held, "", version).note(held.remove(name).unwrap_or_else(waiting)))
        .collect();
    p.packages.sort_by(|a, b| a.name.cmp(&b.name));
}

/// Takes the packages out of the table. unsure: those of which more has to be asked. held: why one stays as it is.
fn read_dnf4(p: &mut Preview, out: &str, could: &BTreeMap<String, String>, unsure: &mut Vec<String>, held: &mut HashMap<String, String>) {
    pattern!(VERSION, r"^([0-9]+:)?[\w.+~^]+-[\w.+~^]+$");
    for (title, words) in dnf4_table(out) {
        let kind = match title.trim_end_matches(':') {
            "Installing" | "Installing dependencies" | "Installing weak dependencies" => Kind::New,
            "Installing group/module packages" | "Installing group packages" => Kind::New,
            "Upgrading" => Kind::Update,
            "Downgrading" => Kind::Downgraded,
            "Removing" | "Removing dependent packages" | "Removing unused dependencies" => Kind::Removed,
            title if title.starts_with("Skipping packages") => Kind::Held,
            _ => continue, // groups and modules, and what is only installed once more
        };
        if let ["replacing", full, version] = words[..]
            && let (Some((name, arch)), Some(newer)) = (full.rsplit_once('.'), p.packages.last().map(|x| x.name.clone()))
        {
            let (name, version) = (label(name, arch), no_epoch(version));
            if !p.packages.iter().any(|x| x.kind == Kind::Removed && x.name == name && x.old == version) {
                // before the one that takes its place, which can take that of others too
                let last = p.packages.len() - 1;
                p.packages.insert(last, Package::removed(name, version, tr!("replaced by {name}", name = newer)));
            }
            continue;
        }
        let [name, arch, version, _, _, ..] = words[..] else {
            p.unclear += 1;
            continue;
        };
        if !VERSION.is_match(version) {
            p.unclear += 1;
            continue;
        }
        let full = format!("{name}-{version}.{arch}");
        let (name, version) = (label(name, arch), no_epoch(version));
        if kind == Kind::Held {
            held.insert(name, if title.contains("conflicts") { clash() } else { missing() });
            continue;
        }
        if kind != Kind::Removed && could.get(&name).is_none_or(|v| v != version) {
            unsure.push(full);
        }
        let note = if title.contains("unused") { tr!("nothing needs it anymore") } else { String::new() };
        p.packages.push(Package::at(name, kind, version).note(note));
    }
}

fn dnf(pc: &Pc, p: &mut Preview) {
    if pc.ask(30.0, &[], ["dnf", "--version"]).out.starts_with("dnf5") { dnf5(pc, p) } else { dnf4(pc, p) }
}

// ---------- apt ---------------------------------------------------------------

/// What the update step does. `packages::pending_updates` asks for the same.
pub(crate) const APT_STEP: [&str; 4] = ["upgrade", "--with-new-pkgs", "-o", "APT::Get::Show-Versions=0"];
pub(crate) static APT_IN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^Inst (\S+)(?: \[([^\]]+)\])? \((\S+) ([^\[(]*)\[[^\]]+\]\)").expect("a fixed pattern"));

/// The paragraphs of names that apt prints, with their titles.
fn apt_lists(out: &str) -> Vec<(&str, Vec<&str>)> {
    let mut found: Vec<(&str, Vec<&str>)> = vec![];
    let mut open = false;
    for line in out.lines() {
        if line.starts_with("The following") && line.ends_with(':') {
            open = true;
            found.push((line, vec![]));
        } else if let Some((_, names)) = found.last_mut().filter(|_| open && line.starts_with("  ")) {
            names.extend(line.split_whitespace().map(|w| w.trim_end_matches('*')));
        } else {
            open = false;
        }
    }
    found
}

/// The packages for which a security update waits, from "apt list --upgradable -a". A newer normal update can cover it, and then
/// it is only one of the older rows. The rows below the installed version are older than that.
pub fn apt_security(out: &str) -> Vec<String> {
    let (mut found, mut below) = (vec![], false);
    for line in out.lines() {
        match line.split_once('/') {
            Some((name, rest)) if !rest.is_empty() => {
                if rest.contains("[installed") {
                    below = true;
                } else if !below && rest.split(' ').next().is_some_and(|sources| sources.contains("-security")) {
                    add_once(&mut found, name.into());
                }
            }
            _ => below = false, // an empty line comes before the next package
        }
    }
    found
}

fn apt(pc: &Pc, p: &mut Preview) {
    pattern!(OUT, r"^(?:Remv|Purg) (\S+)(?: \[([^\]]+)\])?");
    pattern!(WAITING, r"^([^\s/]+)/\S+ (\S+) \S+ \[upgradable from: ([^\]]+)\]");
    pattern!(FILE, r"(?m)^'[^']*' ([^_\s]+)_[^_\s]+_([^_\s]+)\.deb ([0-9]+)");
    pattern!(DISK, r"(?m)^After this operation, (.+?B) (?:of additional )?disk space will be (used|freed)");
    let Some(at) = looked(pc) else {
        p.reason = Some(never());
        return;
    };
    let ask_step = |how: &str| ask(pc, &["apt-get", how].into_iter().chain(APT_STEP).collect::<Vec<_>>());
    let said = ask_step("-s");
    let every = ask(pc, &["apt", "list", "--upgradable", "-a"]).out;
    // the old and the new version
    let coming: BTreeMap<&str, (&str, &str)> = every
        .lines()
        .filter_map(|line| WAITING.captures(line))
        .filter_map(|m| Some((m.get(1)?.as_str(), (m.get(3)?.as_str(), m.get(2)?.as_str()))))
        .collect();
    let fixes = apt_security(&every);
    last_look(pc, p, Some(at));
    if said.code != 0 {
        if !(said.out.clone() + &said.errors).to_lowercase().contains("unmet dependencies") {
            says(p, &said.errors);
            return;
        }
        (p.known, p.stuck) = (true, Some(why_stuck("")));
        says(p, &said.out.lines().filter(|line| line.starts_with(' ')).collect::<Vec<_>>().join("\n"));
        p.packages = coming.into_iter().map(|(name, (old, new))| Package::new(name, Kind::Update, old, new)).collect();
        return;
    }
    p.known = true;
    let titles = apt_lists(&said.out);
    let older: HashSet<&str> = titles.iter().filter(|(title, _)| title.contains("DOWNGRADED")).flat_map(|(_, names)| names).copied().collect();
    for line in said.out.lines() {
        if let Some(m) = APT_IN.captures(line) {
            let (name, old) = (&m[1], m.get(2).map_or("", |old| old.as_str()));
            let kind = match old {
                _ if older.contains(name) => Kind::Downgraded,
                "" => Kind::New,
                _ => Kind::Update,
            };
            let plain = name.split(':').next().unwrap_or(name);
            let security = m[4].to_lowercase().contains("security") || !old.is_empty() && fixes.iter().any(|f| f == plain);
            p.packages.push(Package { security, ..Package::new(name, kind, old, &m[3]) });
        } else if let Some(m) = OUT.captures(line) {
            p.packages.push(Package::removed(&m[1], m.get(2).map_or("", |old| old.as_str()), ""));
        } else if ["Inst", "Remv", "Purg"].iter().any(|start| line.starts_with(start)) {
            p.unclear += 1;
        }
    }
    let fixed = ask(pc, &["apt-mark", "showhold"]).out;
    for (title, names) in titles.iter().filter(|(title, _)| title.contains("kept back") || title.contains("deferred")) {
        for name in names {
            let (old, new) = coming.get(name).copied().unwrap_or_default();
            let why = if fixed.split_whitespace().any(|f| f == *name) {
                on_purpose()
            } else if title.contains("phasing") {
                phased()
            } else {
                waiting()
            };
            p.held.push(Package::new(*name, Kind::Held, old, new).note(why));
        }
    }
    if p.packages.is_empty() {
        return;
    }
    let said = ask_step("--print-uris");
    let mut files: Vec<((&str, &str), u64)> = vec![];
    for m in FILE.captures_iter(&said.out) {
        let (Some(name), Some(arch), Ok(bytes)) = (m.get(1), m.get(2), m[3].parse()) else { continue };
        let file = (name.as_str(), arch.as_str());
        match files.iter_mut().find(|(f, _)| *f == file) {
            Some(known) => known.1 = bytes,
            None => files.push((file, bytes)),
        }
    }
    if said.code == 0 {
        p.download = Some(files.iter().fold(0, |sum, (_, bytes)| sum.saturating_add(*bytes)));
    }
    p.disk = DISK.captures(&said.out).map(|m| {
        let bytes = signed(size(&m[1]).unwrap_or(0));
        if &m[2] == "used" { bytes } else { -bytes }
    });
    for x in &mut p.packages {
        let (name, arch) = x.name.split_once(':').unwrap_or((&x.name, ""));
        let fits = |a: &str| if arch.is_empty() { matches!(a, "amd64" | "arm64" | "all") } else { a == arch };
        x.size = files.iter().find(|((other, a), _)| *other == name && fits(a)).map(|(_, bytes)| *bytes);
    }
}

// ---------- pacman ------------------------------------------------------------

/// Does this version fit "name", "name<2" or "name>=1.0"?
fn satisfied(pc: &Pc, wanted: &str, version: &str) -> bool {
    pattern!(WANTED, r"^[^<>=]+(<=|>=|<|>|=)(.+)$");
    let Some(m) = WANTED.captures(wanted) else { return true };
    let Ok(order) = pc.ask(10.0, &[], ["vercmp", version, &m[2]]).out.trim().parse::<i64>() else { return false };
    m[1].contains('<') && order < 0 || m[1].contains('>') && order > 0 || m[1].contains('=') && order == 0
}

/// What pacman says about each package, by its name.
fn pacman_info(out: &str) -> HashMap<&str, HashMap<&str, &str>> {
    let mut found = HashMap::new();
    for block in out.split("\n\n") {
        let rows: HashMap<&str, &str> = block.lines().filter_map(|line| line.split_once(" : ")).map(|(k, v)| (k.trim(), v.trim())).collect();
        if let Some(name) = rows.get("Name").copied() {
            found.insert(name, rows);
        }
    }
    found
}

/// How much is on the disk when all of these are installed.
fn installed_size(info: &HashMap<&str, HashMap<&str, &str>>) -> i64 {
    info.values().filter_map(|rows| size(rows.get("Installed Size")?)).fold(0, |sum, bytes| sum.saturating_add(signed(bytes)))
}

fn pacman(pc: &Pc, p: &mut Preview) {
    p.note(unmarked());
    let known = pc.path(PACMAN_DB);
    if !pc.have("checkupdates") {
        read_pacman(pc, p, &known);
        if !p.packages.is_empty() || p.stuck.is_some() {
            p.note(tr!("This is as of the last time the system looked for updates. For the newest state, install the package \"pacman-contrib\"."));
        } else {
            (p.known, p.reason) = (false, Some(tr!("Can't look for new updates without your password.")));
            p.note(tr!("To see them here, install the package \"pacman-contrib\"."));
        }
        return;
    }
    let Ok(folder) = tempfile::Builder::new().prefix("tux-crew-").tempdir() else {
        p.reason = Some(tr!("Couldn't look for updates."));
        return;
    };
    // what is there already doesn't have to be downloaded again
    let copy = folder.path().join("sync");
    if fs::create_dir(&copy).is_ok() {
        for file in in_folder(&known.join("sync")).iter().filter(|f| f.extension().is_some_and(|e| e == "db") && f.is_file()) {
            let _ = file.file_name().map(|name| fs::copy(file, copy.join(name)));
        }
    }
    let said = pc.ask(LIMIT, &[("CHECKUPDATES_DB", folder.path().as_os_str())], ["checkupdates"]);
    if !matches!(said.code, 0 | 2) {
        let bare = said.errors.contains("fakeroot");
        p.reason = Some(if bare { tr!("The program \"fakeroot\" is missing, which looking for updates needs.") } else { offline() });
        return;
    }
    read_pacman(pc, p, folder.path());
}

fn read_pacman(pc: &Pc, p: &mut Preview, folder: &Path) {
    pattern!(WAITING, r"^(\S+) (\S+) -> (\S+)( \[.*\])?$");
    let folder = folder.to_string_lossy();
    let db = ["--dbpath", &folder];
    let said = ask(pc, &["pacman", "-Su", "--print", "--print-format", "%n\t%v\t%s\t%r", "--noconfirm", db[0], db[1]]);
    let list = ask(pc, &["pacman", "-Q"]).out;
    let installed: HashMap<&str, &str> = list.lines().filter_map(|line| line.split_once(' ')).filter(|(_, version)| !version.contains(' ')).collect();
    let list = ask(pc, &["pacman", "-Qu", db[0], db[1]]).out;
    let (ignored, coming): (Vec<_>, Vec<_>) = list.lines().filter_map(|line| WAITING.captures(line)).partition(|m| m.get(4).is_some());
    p.held = ignored.iter().map(|m| Package::new(&m[1], Kind::Held, &m[2], &m[3]).note(on_purpose())).collect();
    if said.code != 0 {
        if !said.errors.contains("failed to prepare transaction") {
            p.reason = Some(tr!("Couldn't look for updates."));
            says(p, &said.errors);
            return;
        }
        (p.known, p.stuck) = (true, Some(why_stuck(&said.out)));
        says(p, &said.out);
        p.packages = coming.iter().map(|m| Package::new(&m[1], Kind::Update, &m[2], &m[3])).collect();
        return;
    }
    p.known = true;
    let mut sources = vec![];
    for line in said.out.lines() {
        if let [name, version, bytes, source] = line.split('\t').collect::<Vec<_>>()[..]
            && let Ok(bytes) = bytes.parse()
        {
            let old = installed.get(name).copied().unwrap_or_default();
            let kind = if old.is_empty() { Kind::New } else { Kind::Update };
            p.packages.push(Package { size: Some(bytes), ..Package::new(name, kind, old, version) });
            sources.push(format!("{source}/{name}"));
        } else if !line.trim().is_empty() && !["::", " there is nothing", "warning:"].iter().any(|start| line.starts_with(start)) {
            p.unclear += 1;
        }
    }
    if sources.is_empty() {
        return;
    }
    p.download = Some(p.packages.iter().filter_map(|x| x.size).fold(0, u64::saturating_add));
    let list = ask(pc, &["pacman", "-Si", db[0], db[1]].into_iter().chain(sources.iter().map(String::as_str)).collect::<Vec<_>>()).out;
    let new = pacman_info(&list);
    let words = |name: &str, what: &str| new.get(name).and_then(|rows| rows.get(what)).map_or("", |words| words).split_whitespace();
    // The dry run names what comes, not what goes. It also skips the look for conflicts, and the real step stops at the first one.
    for name in p.packages.iter().map(|x| x.name.clone()).collect::<Vec<_>>() {
        for wanted in words(&name, "Replaces") {
            let other = wanted.split(['<', '>', '=']).next().unwrap_or_default();
            let Some(version) = installed.get(other) else { continue };
            if other != name && !p.packages.iter().any(|y| y.name == other) && satisfied(pc, wanted, version) {
                p.packages.push(Package::removed(other, *version, tr!("replaced by {name}", name)));
            }
        }
    }
    let gone: HashSet<&str> = p.removed().map(|x| x.name.as_str()).collect();
    let in_the_way = |x: &Package| {
        let other = words(&x.name, "Conflicts With").find(|name| installed.contains_key(name) && *name != x.name && !gone.contains(name))?;
        Some(tr!("{name} and {name2} can't be installed together", name = x.name, name2 = other))
    };
    p.stuck = p.packages.iter().find_map(in_the_way);
    if new.len() == sources.len() {
        let before: Vec<&str> = p.packages.iter().filter(|x| !x.old.is_empty()).map(|x| x.name.as_str()).collect();
        // without a name, pacman would tell about everything that is installed
        let list = if before.is_empty() { String::new() } else { ask(pc, &[&["pacman", "-Qi"], &before[..]].concat()).out };
        p.disk = Some(installed_size(&new).saturating_sub(installed_size(&pacman_info(&list))));
    }
}

// ---------- zypper ------------------------------------------------------------

/// The answer of zypper to a question that needs no root.
fn ask_zypper(pc: &Pc, more: &[&str]) -> Said {
    ask(pc, &[&["zypper", "--non-interactive", "--no-refresh"], more].concat())
}

fn tree(out: &str) -> Option<Node> {
    const END: &str = "</stream>";
    let whole = out.get(out.find("<stream>")?..out.rfind(END)? + END.len())?;
    xml::read(whole)
}

fn zypper_package(x: &Node, kind: Kind) -> Package {
    let get = |name| x.get(name).unwrap_or_default();
    let name = label(x.get("name").unwrap_or("?"), get("arch"));
    if kind == Kind::Removed { Package::removed(name, get("edition"), "") } else { Package::new(name, kind, get("edition-old"), get("edition")) }
}

fn zypper(pc: &Pc, p: &mut Preview, shown: &str) {
    pattern!(PATCH, r"^[\w.:+][\w.:+-]*$");
    pattern!(FIX, r"(?m)^\s+(\S+)\.\w+ < \S+$");
    if !read_zypper(p, shown) {
        let said = ask_zypper(pc, &["--xmlout", "list-updates"]);
        let root = tree(&said.out);
        let Some(listed) = root.as_ref().and_then(|root| root.all("update-list").into_iter().next()) else { return };
        p.packages.extend(listed.all("update").into_iter().map(|x| zypper_package(x, Kind::Update)));
        if said.code != 0 && p.packages.is_empty() {
            p.reason = Some(never());
            return;
        }
        p.known = true;
        if said.code != 0 {
            p.note(some_sources());
        }
        if p.stuck.is_none() {
            p.note(needs_root());
        }
    }
    last_look(pc, p, zypper_looked(pc));
    if os_release(pc).get("ID").is_some_and(|id| matches!(id.as_str(), "opensuse-tumbleweed" | "opensuse-slowroll")) {
        p.note(unmarked());
        return;
    }
    let root = tree(&ask_zypper(pc, &["--xmlout", "list-patches", "--category", "security"]).out);
    let rows = root.as_ref().map(|root| root.all("update")).unwrap_or_default();
    let patches: Vec<&str> =
        rows.into_iter().filter(|x| needed_security(x)).filter_map(|x| x.get("name")).filter(|name| PATCH.is_match(name)).collect();
    if patches.is_empty() {
        return;
    }
    let said = ask_zypper(pc, &[&["info", "-t", "patch"], &patches[..]].concat()).out;
    let fixes: HashSet<&str> = FIX.captures_iter(&said).filter_map(|m| m.get(1)).map(|name| name.as_str()).collect();
    for x in p.packages.iter_mut().filter(|x| x.kind != Kind::Removed) {
        x.security = fixes.contains(x.name.as_str());
    }
}

/// Is a patch in zypper's XML a security patch that this system needs? "list-patches --category security" leaves the
/// others out of its table, but not out of the XML.
pub(crate) fn needed_security(patch: &Node) -> bool {
    patch.get("status").is_none_or(|status| status == "needed") && patch.get("category").is_none_or(|category| category == "security")
}

/// The answer to a dry run, which only root gets. false when it doesn't hold a list.
fn read_zypper(p: &mut Preview, shown: &str) -> bool {
    let Some(root) = tree(shown) else {
        if !shown.is_empty() {
            p.note(tr!("The dry run's answer couldn't be read."));
        }
        return false;
    };
    let Some(summary) = root.child("install-summary") else {
        let problem = root.all("description").iter().map(|x| x.text.as_str()).collect::<Vec<_>>().join("\n");
        if problem.contains("Problem") {
            p.stuck = Some(why_stuck(&problem));
            says(p, &problem);
            return false;
        }
        let failed = root.children.iter().any(|x| x.tag == "message" && x.get("type") == Some("error"));
        p.known = !failed && root.whole_text().contains("Nothing to do");
        return p.known;
    };
    p.known = true;
    for part in &summary.children {
        for x in part.all("solvable").into_iter().filter(|x| x.get("type").is_none_or(|kind| kind == "package")) {
            let kind = match part.tag.as_str() {
                "to-upgrade" => Kind::Update,
                "to-install" => Kind::New,
                "to-remove" => Kind::Removed,
                "to-downgrade" => Kind::Downgraded,
                "to-reinstall" | "to-change-arch" | "to-change-vendor" => continue,
                _ => {
                    p.unclear += 1;
                    continue;
                }
            };
            p.packages.push(zypper_package(x, kind));
        }
    }
    p.download = summary.get("download-size").and_then(|n| n.parse().ok());
    p.disk = summary.get("space-usage-diff").and_then(|n| n.parse().ok());
    if summary.get("need-reboot") == Some("1") && !p.coming().any(|x| sort(&x.name).restart.is_some()) {
        p.restart = vec![tr!("your distro asks for it")];
    }
    true
}

// ---------- one image, Flatpak, firmware --------------------------------------

/// How a system that updates as one image does it. None for all others. The same systems as in `system::package_manager`.
pub(crate) fn one_image(pc: &Pc) -> Option<String> {
    if pc.exists("/run/ostree-booted") {
        Some(tr!("Its software store does that, or the command \"rpm-ostree upgrade\"."))
    } else if os_release(pc).get("ID").is_some_and(|id| id == "steamos") {
        Some(tr!("Steam does that: Settings, System."))
    } else if pc.have("transactional-update") {
        Some(tr!("It usually does that by itself, or with the command \"transactional-update\"."))
    } else if pc.have("abroot") || files::read_only(&pc.path("/usr")) {
        Some(tr!("Its own updater does that."))
    } else {
        None
    }
}

/// A value from somebody else's list, ready to be shown.
fn word(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => printable(text, LONGEST),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// Its packages come from something that this app doesn't know.
pub(crate) fn unknown() -> String {
    tr!("The app can't look for this system's updates, because it doesn't know its package manager.")
}

fn image(pc: &Pc, p: &mut Preview) {
    let Some(how) = one_image(pc) else {
        p.reason = Some(unknown());
        return;
    };
    p.reason = Some(tr!("This system updates as one image, so there is no list of packages. {how}", how));
    if pc.have("rpm-ostree") {
        let status: Value = serde_json::from_str(&pc.ask(30.0, &[], ["rpm-ostree", "status", "--json"]).out).unwrap_or_default();
        let newest = &status["deployments"][0];
        if newest["booted"] == Value::Bool(false) {
            let version = tr!("the new system version {x}", x = word(newest.get("version")));
            p.restart = vec![version.trim_end().to_string() + &tr!(" is ready")];
        }
    }
}

fn flatpak(pc: &Pc, p: &mut Preview) {
    if !pc.have("flatpak") {
        return;
    }
    let question = ["flatpak", "remote-ls", "--updates", "--columns=ref,name,version,origin,download-size"];
    let said = ask(pc, &question);
    let mut out = said.out;
    if said.code != 0 {
        // one dead source spoils the whole answer, so ask one by one
        out = String::new();
        let mut dead = false;
        let sources = ask(pc, &["flatpak", "remotes", "--columns=name,options"]).out;
        for (name, options) in sources.lines().filter_map(|line| line.split_once('\t')) {
            let has = |word| options.split(',').any(|w| w == word);
            if has("disabled") {
                continue;
            }
            let whose = if has("user") { "--user" } else { "--system" };
            let part = pc.ask(60.0, &[], question.into_iter().chain([whose, name]));
            if part.code == 0 {
                out += &part.out;
            } else {
                dead = true;
                p.note(tr!("Flatpak updates from \"{name}\" couldn't be looked up.", name = printable(name, LONGEST)));
            }
        }
        if out.is_empty() && !dead {
            p.note(tr!("Flatpak updates couldn't be looked up."));
        }
    }
    let list = ask(pc, &["flatpak", "list", "--columns=ref,version"]).out;
    let now: HashMap<&str, &str> = list.lines().filter_map(|line| line.split_once('\t')).collect();
    // an update leaves these out, this list doesn't
    let masks = ["--user", "--system"].map(|whose| ask(pc, &["flatpak", "mask", whose]).out).join("\n");
    let stay = sandboxes::masks(&masks);
    for line in out.lines().filter(|line| !line.trim().is_empty()) {
        let words: Vec<&str> = line.split('\t').collect();
        let (kind, app) = words[0].split_once('/').unwrap_or((words[0], ""));
        let ([_, name, version, _, bytes], "app" | "runtime") = (&words[..], kind) else {
            p.unclear += 1;
            continue;
        };
        if stay.iter().any(|mask| sandboxes::holds(mask, kind, app)) {
            continue;
        }
        let name = Some(printable(name, LONGEST)).filter(|n| !n.is_empty()).unwrap_or_else(|| app.into());
        let old = printable(now.get(app).copied().unwrap_or_default(), LONGEST);
        let group = if kind == "app" { Group::FlatpakApp } else { Group::FlatpakRuntime };
        p.flatpaks.push(Package { size: size(bytes), group, ..Package::new(name, Kind::Update, old, printable(version, LONGEST)) });
    }
}

fn firmware(pc: &Pc, p: &mut Preview) {
    if !pc.have("fwupdmgr") {
        return;
    }
    // Without the last option older versions ask whether to go online, and with nobody there they ask for ever.
    let said = pc.ask(60.0, &[], ["fwupdmgr", "get-updates", "--json", "--no-metadata-check"]);
    if said.code == 2 {
        return; // nothing to do
    }
    let answer: Value = serde_json::from_str(&said.out).unwrap_or_default();
    let Some(devices) = answer.get("Devices") else {
        p.note(tr!("The firmware service didn't answer, so firmware updates aren't shown."));
        return;
    };
    for d in devices.as_array().into_iter().flatten() {
        let Some(new) = d.get("Releases").and_then(|all| all.get(0)).filter(|new| new.is_object()) else { continue };
        let restart = d.get("Flags").and_then(Value::as_array).into_iter().flatten().any(|f| f == "needs-reboot" || f == "needs-shutdown");
        let name = Some(word(d.get("Name"))).filter(|n| !n.is_empty()).unwrap_or_else(|| tr!("A device"));
        let fixes = match new.get("Issues") {
            Some(Value::Array(issues)) => !issues.is_empty(),
            Some(Value::String(issue)) => !issue.is_empty(),
            _ => false,
        };
        p.firmware.push(Package {
            size: new.get("Size").and_then(Value::as_u64),
            security: fixes,
            note: if restart { tr!("needs a restart") } else { String::new() },
            ..Package::new(name, Kind::Update, word(d.get("Version")), word(new.get("Version")))
        });
    }
}

// ---------- all together ------------------------------------------------------

/// What the updates would change. Can take minutes, so call it in the background.
///
/// shown: what the helper's dry run printed. Only zypper needs that, because it lets only root do one.
pub fn look(pc: &Pc, system: &System, shown: &str) -> Preview {
    let mut p = Preview::default();
    match system.pm {
        Pm::Dnf => dnf(pc, &mut p),
        Pm::Apt => apt(pc, &mut p),
        Pm::Pacman => pacman(pc, &mut p),
        Pm::Zypper => zypper(pc, &mut p, shown),
        Pm::None => image(pc, &mut p),
    }
    p.follow_up();
    flatpak(pc, &mut p);
    firmware(pc, &mut p);
    if p.unclear > 0 {
        p.note(trn!(
            "{n} line of the answer couldn't be understood and is not counted here.",
            "{n} lines of the answer couldn't be understood and are not counted here.",
            p.unclear
        ));
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    // Answers that the real package managers gave about made-up packages

    const LONG: &str = "demo-a-package-with-a-very-long-name-that-does-not-fit-the-table";
    const DNF5: &str = "Package                                                          Arch   Version Repository      Size
Removing:
 kernel-core                                                     x86_64 0:5.8-1 <unknown>   39.1 KiB
Upgrading:
 demo-a-package-with-a-very-long-name-that-does-not-fit-the-table noarch 0:2-1   demo         4.9 KiB
   replacing demo-a-package-with-a-very-long-name-that-does-not-fit-the-table noarch 0:1-1   <unknown>    4.9 KiB
 demo-app                                                        x86_64 0:2-1   demo       293.0 KiB
   replacing demo-app                                            x86_64 0:1-1   <unknown>    9.8 KiB
 firefox                                                         x86_64 0:2-1   demo         4.9 KiB
   replacing firefox                                             x86_64 0:1-1   <unknown>    4.9 KiB
Installing:
 demo-new                                                        noarch 0:1-1   demo         4.9 KiB
   replacing demo-old                                            noarch 0:1-1   <unknown>    4.9 KiB
 kernel-core                                                     x86_64 0:6.2-1 demo        48.8 KiB
Installing dependencies:
 demo-lib                                                        noarch 0:1-1   demo        19.5 KiB
Skipping packages with conflicts:
 demo-tie                                                        noarch 2-1     demo         4.9 KiB
Skipping packages with broken dependencies:
 demo-held                                                       noarch 2-1     demo         4.9 KiB

Transaction Summary:
 Installing:         3 packages
 Upgrading:          3 packages
 Replacing:          4 packages
 Removing:           1 package
 Skipping:           2 packages
";
    const DNF5_ERR: &str = "Updating and loading repositories:
Repositories loaded.
Problem 1: cannot install the best update candidate for package demo-held-1-1.noarch
  - nothing provides does-not-exist needed by demo-held-2-1.noarch from demo

Total size of inbound packages is 413 KiB. Need to download 413 KiB.
After this operation, 312 KiB extra will be used (install 376 KiB, remove 63 KiB).
Operation aborted by the user.
";
    const ADVISORY: &str = r#"[
  {
    "name":"DEMO-2026-1",
    "type":"security",
    "severity":"Important",
    "nevra":"firefox-2-1.x86_64",
    "buildtime":1796083200
  }
]"#;
    const BROKEN: &str = "Problem 1: cannot install the best update candidate for package demo-held-1-1.noarch
  - nothing provides does-not-exist needed by demo-held-2-1.noarch from demo
";
    const UPGRADE: &str = "dnf upgrade --refresh --assumeno";

    /// Programs that say what a test tells them to.
    #[derive(Clone, Default)]
    struct Programs {
        /// A command is answered by the first of these whose words are all in it.
        answers: Arc<Mutex<Vec<(Vec<String>, Said)>>>,
        there: Arc<Mutex<HashSet<String>>>,
        asked: Arc<Mutex<Vec<String>>>,
    }

    impl Programs {
        fn answer(&self, cmd: &[&str]) -> Option<Said> {
            let there = |name: &str| self.there.lock().unwrap().contains(name);
            if let ["have", name] | [name] = cmd
                && !there(name)
            {
                return None;
            }
            let answers = self.answers.lock().unwrap();
            let found = answers.iter().find(|(words, _)| words.iter().all(|w| cmd.contains(&w.as_str())));
            Some(found.map_or_else(|| Said { code: 1, out: String::new(), errors: "not expected".into() }, |(_, said)| said.clone()))
        }
    }

    struct Fake {
        pc: Pc,
        system: System,
        programs: Programs,
        _folder: tempfile::TempDir,
    }

    impl Fake {
        fn new(pm: Pm) -> Fake {
            let folder = tempfile::tempdir().unwrap();
            let programs = Programs::default();
            let (one, two) = (programs.clone(), programs.clone());
            let pc = Pc::pretend(folder.path())
                .answers(move |cmd| {
                    one.asked.lock().unwrap().push(cmd.join(" "));
                    one.answer(cmd).map(|said| (said.code, said.out))
                })
                .errors(move |cmd| two.answer(cmd).unwrap_or_default().errors);
            for file in ["/var/lib/apt/lists/x_Packages", "/var/cache/zypp/solv/demo/solv", "/var/lib/pacman/sync/demo.db"] {
                pc.put(file, "x");
            }
            Fake { pc, system: System { pm, ..System::default() }, programs, _folder: folder }
        }

        /// Newer answers win, so that a test can change one.
        fn says_all(&self, words: &str, out: &str, code: i32, errors: &str) {
            let words = words.split_whitespace().map(String::from).collect();
            self.programs.answers.lock().unwrap().insert(0, (words, Said { code, out: out.into(), errors: errors.into() }));
        }

        fn says(&self, words: &str, out: &str) {
            self.says_all(words, out, 0, "");
        }

        fn has(&self, program: &str) {
            self.programs.there.lock().unwrap().insert(program.into());
        }

        fn asked(&self) -> Vec<String> {
            self.programs.asked.lock().unwrap().clone()
        }

        fn look(&self) -> Preview {
            look(&self.pc, &self.system, "")
        }
    }

    type Row<'a> = (&'a str, Kind, &'a str, &'a str);

    fn rows(p: &Preview) -> Vec<Row<'_>> {
        let mut rows: Vec<Row> = p.packages.iter().map(|x| (&x.name[..], x.kind, &x.old[..], &x.new[..])).collect();
        rows.sort_by_key(|row| (row.0, row.2));
        rows
    }

    fn noted<'a>(packages: impl IntoIterator<Item = &'a Package>) -> Vec<(&'a str, &'a str, &'a str, &'a str)> {
        packages.into_iter().map(|x| (&x.name[..], &x.old[..], &x.new[..], &x.note[..])).collect()
    }

    fn safe(p: &Preview) -> Vec<&str> {
        p.packages.iter().filter(|x| x.security).map(|x| x.name.as_str()).collect()
    }

    fn sizes(p: &Preview) -> Vec<(&str, u64)> {
        p.packages.iter().filter_map(|x| Some((x.name.as_str(), x.size?))).collect()
    }

    fn has_note(p: &Preview, words: &str) -> bool {
        p.notes.iter().any(|n| n.contains(words))
    }

    use Kind::{Downgraded, New, Removed, Update};

    // ---- dnf 5 ----

    fn with_dnf5() -> Fake {
        let fake = Fake::new(Pm::Dnf);
        fake.says("dnf --version", "dnf5 version 5.4.6.0\ndnf5 plugin API version 2.0");
        fake.says_all(UPGRADE, DNF5, 1, DNF5_ERR);
        fake.says("dnf advisory list --security --json", ADVISORY);
        fake.says("dnf repoquery", "demo-app x86_64 2-1 306394\nkernel-core x86_64 6.2-1 56382\nodd line\n");
        fake
    }

    /// What it knows is only written again when there is something new. When there isn't, it notes the time on what it has read.
    #[test]
    fn zypper_has_looked_and_nothing_was_new() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        let put = |place: &str, days: u64| {
            pc.put(place, "x");
            let at = std::time::SystemTime::now() - std::time::Duration::from_secs(days * 86400);
            std::fs::File::options().write(true).open(pc.path(place)).unwrap().set_modified(at).unwrap();
        };
        put("/var/cache/zypp/raw/main/repodata/repomd.xml", 0);
        assert_eq!(zypper_looked(&pc), None, "nothing is known from it yet");
        put("/var/cache/zypp/solv/@System/solv", 0);
        put("/var/cache/zypp/solv/main/solv", 30);
        assert!(!is_stale(&pc, zypper_looked(&pc).unwrap()));
        put("/var/cache/zypp/raw/main/repodata/repomd.xml", 9);
        assert!(is_stale(&pc, zypper_looked(&pc).unwrap()));
    }

    #[test]
    fn dnf5_all() {
        let p = with_dnf5().look();
        assert!(p.known);
        assert_eq!(
            rows(&p),
            [
                (LONG, Update, "1-1", "2-1"),
                ("demo-app", Update, "1-1", "2-1"),
                ("demo-lib", New, "", "1-1"),
                ("demo-new", New, "", "1-1"),
                ("demo-old", Removed, "1-1", ""),
                ("firefox", Update, "1-1", "2-1"),
                ("kernel-core", New, "", "6.2-1"),
                ("kernel-core", Removed, "5.8-1", "")
            ]
        );
        assert_eq!(
            noted(p.removed()),
            [("demo-old", "1-1", "", "replaced by demo-new"), ("kernel-core", "5.8-1", "", "an old kernel, newer ones stay")]
        );
        assert_eq!(noted(&p.held), [("demo-held", "", "2-1", &missing()[..]), ("demo-tie", "", "2-1", &clash())]);
        assert_eq!((p.download, p.disk), (Some(413 * 1024), Some(312 * 1024)));
        assert_eq!((safe(&p), sizes(&p)), (vec!["firefox"], vec![("demo-app", 306394), ("kernel-core", 56382)]));
        assert_eq!(p.restart, ["new kernel"]);
        assert_eq!(
            p.summary(),
            "6 packages, 413 KB to download. 1 of them is a security update. 2 are held back. A restart will be needed: new kernel."
        );
        assert_eq!(p.groups().iter().map(|(group, _)| *group).collect::<Vec<_>>(), [Group::Kernel, Group::Browsers, Group::Rest]);
    }

    #[test]
    fn dnf5_nothing_to_do() {
        let fake = with_dnf5();
        fake.says_all(UPGRADE, "Nothing to do.\n", 0, "Repositories loaded.");
        let p = fake.look();
        assert_eq!((p.known, &p.summary()[..]), (true, "No system updates are waiting."));
        assert!(p.packages.is_empty() && p.notes.is_empty());
    }

    #[test]
    fn dnf5_without_network() {
        let fake = with_dnf5();
        let gone = "Failed to download metadata (baseurl: \"https://repo.invalid/\") for repository \"x\": Usable URL not found";
        fake.says_all(UPGRADE, "", 1, gone);
        fake.says_all("dnf upgrade -C --assumeno", "", 1, "Cache-only enabled but no cache for repository \"x\"");
        let p = fake.look();
        assert_eq!((p.known, p.summary()), (false, "Couldn't look for updates. Is the PC online?".into()));
        fake.says_all("dnf upgrade -C --assumeno", DNF5, 1, DNF5_ERR); // what it knew before is better than nothing
        let p = fake.look();
        assert!(p.known && p.notes.contains(&some_sources()));
    }

    #[test]
    fn dnf5_one_source_is_gone() {
        let fake = with_dnf5();
        let gone = ">>> Curl error (6): Could not resolve hostname\n>>> Usable URL not found\n";
        fake.says_all(UPGRADE, DNF5, 1, &format!("{gone}{DNF5_ERR}"));
        assert!(fake.look().notes.contains(&some_sources()));
        // an extra source is gone, and nothing waits in the others
        fake.says_all(UPGRADE, "Nothing to do.\n", 0, gone);
        let p = fake.look();
        assert!(p.known && p.packages.is_empty() && p.notes.contains(&some_sources()), "{p:?}");
    }

    #[test]
    fn dnf5_would_not_start() {
        let fake = with_dnf5();
        fake.says_all(UPGRADE, "", 1, &format!("Repositories loaded.\nFailed to resolve the transaction:\n{BROKEN}"));
        fake.says_all("dnf -q -C check-upgrade", "demo-app.x86_64 2-1 demo\n", 100, "");
        let p = fake.look();
        assert_eq!(rows(&p), [("demo-app", Update, "", "2-1")]);
        assert_eq!(p.stuck.as_deref(), Some("demo-held needs does-not-exist, which isn't available"));
        assert_eq!(
            p.summary(),
            "1 package has an update, but the update step would stop and install nothing: demo-held needs does-not-exist, which isn't available."
        );
        assert!(p.restart.is_empty() && has_note(&p, "The package manager says: Problem 1: "), "{p:?}");
    }

    #[test]
    fn dnf5_strange_lines_are_counted_not_guessed() {
        let fake = with_dnf5();
        let odd =
            DNF5.replace("Installing dependencies:", "Teleporting:\n demo-odd noarch 0:1-1 demo 1.0 KiB\nInstalling dependencies:\n what is this");
        fake.says_all(UPGRADE, &odd, 1, DNF5_ERR);
        let p = fake.look();
        let names: Vec<&str> = rows(&p).iter().map(|row| row.0).collect();
        assert!(!names.contains(&"demo-odd") && names.contains(&"demo-lib"));
        assert!(p.notes.iter().any(|n| n.starts_with("2 lines of the answer")), "{:?}", p.notes);
    }

    #[test]
    fn dnf5_a_missing_part_is_only_a_note() {
        let fake = with_dnf5();
        fake.says_all("dnf advisory", "Unknown argument", 2, "");
        fake.says_all("dnf repoquery", "", 1, "");
        let p = fake.look();
        assert_eq!(p.packages.len(), 8);
        assert!(has_note(&p, "Security updates couldn't be marked."));
    }

    #[test]
    fn dnf5_two_kinds_of_one_package() {
        let fake = with_dnf5();
        let table = "Upgrading:\n glibc x86_64 0:2.41-2 u 6 MiB\n   replacing glibc x86_64 0:2.41-1 x 6 MiB\n \
                     glibc i686 0:2.41-2 u 6 MiB\n   replacing glibc i686 0:2.41-1 x 6 MiB\n";
        fake.says_all(UPGRADE, table, 1, "");
        let p = fake.look();
        assert_eq!(rows(&p).iter().map(|row| row.0).collect::<Vec<_>>(), ["glibc", "glibc.i686"]);
        assert_eq!(p.restart, ["glibc, which every program uses"]);
        assert!(fake.asked().iter().any(|a| a.ends_with("glibc-2.41-2.* glibc-2.41-2.i686")), "{:?}", fake.asked());
    }

    // ---- dnf 4 ----

    const DNF4_LIST: &str = "Last metadata expiration check: 0:00:02 ago on Fri Dec 25 22:03:44 2026.\n\
        package demo-app x86_64 2-1 306394 300000\npackage demo-held noarch 2-1 100 100\npackage odd\n";
    const DNF4: &str = "\
Last metadata expiration check: 0:00:02 ago on Fri Dec 25 22:03:44 2026.
Dependencies resolved.
================================================================================
 Package                  Arch     Version                       Repo      Size
================================================================================
Installing:
 kernel-core              x86_64   6.2-1                         baseos    55 k
Upgrading:
 demo-app                 x86_64   2-1                           baseos   299 k
     replacing  demo-old.noarch 1-1
Installing dependencies:
 a-very-long-name-of-a-package-that-has-no-room-in-this-column
                          noarch   1:1-1                         a-source-with-a-long-name
                                                                           11 k
Removing:
 kernel-core              x86_64   5.8-1                         @baseos   39 k
Skipping packages with conflicts:
(add '--best --allowerasing' to command line to force their upgrade):
 demo-held                noarch   2-1                           baseos   100  
Enabling module streams:
 nodejs                            20                                          

Transaction Summary
================================================================================
Install  2 Packages

Total download size: 365 k
Operation aborted.
";
    const DNF4_THERE: &str = "demo-app x86_64 0:1-1 10000\ndemo-old noarch 0:1-1 5000\nkernel-core x86_64 0:5.8-1 40000\n\
        kernel-core x86_64 0:6.1-1 40000\ngpg-pubkey (none) 0:350d275d-6279464b 0\n";

    fn with_dnf4() -> Fake {
        let fake = Fake::new(Pm::Dnf);
        fake.says("dnf --version", "4.20.0\n  Installed: dnf-0:4.20.0-28.el10.noarch");
        fake.says("repoquery --upgrades", DNF4_LIST);
        let fixes = "X-2026:1 Important/Sec. demo-app-2-1.x86_64\nX-2026:2 bugfix demo-held-2-1.noarch\nX-2026:3 Low/Sec. odd\n";
        fake.says("updateinfo --security --updates", fixes);
        fake.says("a-very-long-name-of-a-package-that-has-no-room-in-this-column-1:1-1.noarch", {
            "package a-very-long-name-of-a-package-that-has-no-room-in-this-column noarch 1:1-1 11307 5000\npackage kernel-core x86_64 6.2-1 56382 50000\n"
        });
        fake.says("rpm -qa", DNF4_THERE);
        fake.has("unshare");
        fake.says_all("unshare upgrade --assumeno", DNF4, 1, "");
        fake.pc.put("/var/lib/dnf/history.sqlite", "x");
        fake.pc.put("/var/tmp/dnf-alex-1/x.solv", "x");
        fake
    }

    #[test]
    fn dnf4_all() {
        let fake = with_dnf4();
        let p = fake.look();
        let long = "a-very-long-name-of-a-package-that-has-no-room-in-this-column";
        assert_eq!(
            rows(&p),
            [
                (long, New, "", "1:1-1"),
                ("demo-app", Update, "1-1", "2-1"),
                ("demo-old", Removed, "1-1", ""),
                ("kernel-core", New, "", "6.2-1"),
                ("kernel-core", Removed, "5.8-1", "")
            ]
        );
        assert_eq!(
            noted(p.removed()),
            [("demo-old", "1-1", "", "replaced by demo-app"), ("kernel-core", "5.8-1", "", "an old kernel, newer ones stay")]
        );
        assert_eq!(noted(&p.held), [("demo-held", "", "2-1", &clash()[..])]);
        assert_eq!((p.download, p.disk, safe(&p), p.unclear), (Some(374083), Some(300000), vec!["demo-app"], 0));
        assert!(p.notes.is_empty(), "{:?}", p.notes);
        // it never calls the real step with rights, and everything after the first look comes from what was loaded then
        let asked = fake.asked();
        assert!(!asked.iter().any(|a| a.starts_with("dnf upgrade")));
        let cache = format!("--setopt=cachedir={}", fake.pc.path("/var/tmp/dnf-alex-1").display());
        let later = |a: &&String| a.contains("dnf ") && !a.contains("--refresh") && !a.contains("--version");
        assert_eq!(asked.iter().filter(later).count(), 3);
        assert!(asked.iter().filter(later).all(|a| (a.contains("dnf -C") || a.contains("dnf -q -C")) && a.contains(&cache)), "{asked:#?}");
    }

    #[test]
    fn dnf4_where_nobody_may_be_root_in_a_namespace() {
        for missing in [true, false] {
            let fake = with_dnf4();
            if missing {
                fake.programs.there.lock().unwrap().remove("unshare");
            }
            fake.says_all("unshare upgrade --assumeno", "", 1, "unshare: unshare failed: Operation not permitted\n");
            let p = fake.look();
            assert_eq!(rows(&p), [("demo-app", Update, "1-1", "2-1"), ("demo-held", Update, "", "2-1")]);
            assert_eq!((p.download, p.disk, safe(&p), p.stuck.is_none(), p.held.len()), (Some(306494), None, vec!["demo-app"], true, 0));
            assert!(has_note(&p, "can't be shown without a password"));
        }
    }

    #[test]
    fn dnf4_failures() {
        let fake = with_dnf4();
        fake.says_all(
            "unshare upgrade --assumeno",
            "Last metadata expiration check: 0:00:02 ago\n(try to add '--skip-broken' to skip uninstallable packages)\n",
            1,
            "Error: \n Problem: package demo-held-2-1.noarch from l requires does-not-exist, but none of the providers can be installed\n  \
             - cannot install the best update candidate for package demo-held-1-1.noarch\n  \
             - nothing provides does-not-exist needed by demo-held-2-1.noarch from l\n",
        );
        let p = fake.look();
        assert_eq!(p.stuck.as_deref(), Some("demo-held needs does-not-exist, which isn't available"));
        assert_eq!((rows(&p), safe(&p)), (vec![("demo-app", Update, "", "2-1"), ("demo-held", Update, "", "2-1")], vec!["demo-app"]));
        assert!(has_note(&p, "Problem: package demo-held") && !has_note(&p, "skip-broken"));
        fake.says_all("unshare upgrade --assumeno", "", 1, "Error: \n Problem 1: it is odd\n"); // without a reason that is known
        assert_eq!(fake.look().stuck.as_deref(), Some("some installed packages don't fit together"));

        // offline: with what it still knows
        let fake = with_dnf4();
        fake.says_all("--refresh", "", 1, "Error: Failed to download metadata for repo 'x'");
        let p = fake.look();
        assert_eq!((p.packages.len(), p.notes), (5, vec![some_sources()]));
        // and with nothing at all
        for (code, out) in [(124, ""), (127, ""), (1, "Traceback")] {
            fake.says_all("repoquery --upgrades", out, code, "");
            assert_eq!((fake.look().known, fake.look().summary()), (false, "Couldn't look for updates. Is the PC online?".into()));
        }
        // one of several sources is gone
        let fake = with_dnf4();
        fake.says_all("unshare upgrade --assumeno", DNF4, 1, "Ignoring repositories: gone\n");
        assert_eq!(fake.look().notes, [some_sources()]);
        // nothing waits
        fake.says("repoquery --upgrades", "");
        fake.says("unshare upgrade --assumeno", "Dependencies resolved.\nNothing to do.\nComplete!\n");
        let p = fake.look();
        assert_eq!((p.known, p.packages.len(), p.held.len()), (true, 0, 0));
    }

    #[test]
    fn dnf4_odd_rows_are_counted() {
        let fake = with_dnf4();
        let table = "Dependencies resolved.\nInstalling:\n a\n a noarch 1 baseos 5 k\nRemoving:\n a noarch\nMelting:\n a noarch 1-1 baseos 5 k\n";
        fake.says_all("unshare upgrade --assumeno", table, 1, "");
        let p = fake.look();
        assert_eq!((p.packages.len(), p.unclear), (0, 3));
    }

    // ---- apt ----

    const APT: &str = "NOTE: This is only a simulation!
      apt-get needs root privileges for real execution.
      Keep also in mind that locking is deactivated,
      so don't depend on the relevance to the real current situation!
Reading package lists...
Building dependency tree...
Reading state information...
Calculating upgrade...
The following NEW packages will be installed:
  demo-lib linux-image-6.8.0-51-generic
The following upgrades have been deferred due to phasing:
  demo-phase
The following packages have been kept back:
  demo-back demo-held
  demo-old
The following packages will be upgraded:
  demo-app firefox linux-image-generic
3 upgraded, 2 newly installed, 0 to remove and 4 not upgraded.
Inst demo-lib (1 Ubuntu:24.04/noble-updates [all])
Inst demo-app [1] (2 Ubuntu:24.04/noble-updates [all]) [demo-lib:amd64 on demo-app:amd64] [demo-lib:amd64 ]
Inst firefox [130] (2:140 Ubuntu:24.04/noble-updates, Ubuntu:24.04/noble-security [all])
Inst linux-image-6.8.0-51-generic (6.8.0-51.52 Ubuntu:24.04/noble-updates [all])
Inst linux-image-generic [6.8.0.50] (6.8.0.51 Ubuntu:24.04/noble-updates [all])
Conf demo-lib (1 Ubuntu:24.04/noble-updates [all])
";
    const APT_NOTHING: &str = "Reading package lists...\nCalculating upgrade...\n0 upgraded, 0 newly installed, 0 to remove and 0 not upgraded.\n";
    const URIS: &str = "Need to get 1230 kB of archives.
After this operation, 1239 kB of additional disk space will be used.
'https://example.org/demo-lib_1.deb' demo-lib_1_all.deb 20750 MD5Sum:cdecbd76d0de64b3d608789eac4bfc1f
'https://example.org/demo-app_2.deb' demo-app_2_all.deb 300820 MD5Sum:760fce23ff48b2abe54b9f30622caedb
'https://example.org/firefox_140.deb' firefox_2%3a140_all.deb 5680 MD5Sum:0ee50890fbfcccbf365ac4bc8b5576f8
'https://example.org/linux-image-6.8.0-51-generic_6.8.0-51.52.deb' linux-image-6.8.0-51-generic_6.8.0-51.52_all.deb 901060 MD5Sum:823f
'https://example.org/linux-image-generic_6.8.0.51.deb' linux-image-generic_6.8.0.51_all.deb 1728 MD5Sum:d8397dac195cda237e054c336c3fd1ba
";
    const APT_LIST: &str = "Listing...
demo-app/noble-updates 2 all [upgradable from: 1]
demo-held/noble-updates 2 all [upgradable from: 1]
";
    const APT_BROKEN: &str = "Reading state information...
You might want to run 'apt --fix-broken install' to correct these.
The following packages have unmet dependencies:
 libc6 : Breaks: firefox (< 91~) but 1 is installed
";

    fn with_apt() -> Fake {
        let fake = Fake::new(Pm::Apt);
        fake.says("apt-get -s upgrade --with-new-pkgs", APT);
        fake.says("apt-get --print-uris upgrade --with-new-pkgs", &format!("{APT}{URIS}"));
        fake.says("apt list --upgradable", APT_LIST);
        fake.says("apt-mark showhold", "demo-held\n");
        fake
    }

    #[test]
    fn apt_all() {
        let p = with_apt().look();
        assert_eq!(
            rows(&p),
            [
                ("demo-app", Update, "1", "2"),
                ("demo-lib", New, "", "1"),
                ("firefox", Update, "130", "2:140"),
                ("linux-image-6.8.0-51-generic", New, "", "6.8.0-51.52"),
                ("linux-image-generic", Update, "6.8.0.50", "6.8.0.51")
            ]
        );
        assert_eq!((p.download, p.disk), (Some(1230038), Some(1239000)));
        assert!(sizes(&p).contains(&("firefox", 5680)));
        assert_eq!(safe(&p), ["firefox"]);
        assert_eq!(
            noted(&p.held),
            [
                ("demo-phase", "", "", &phased()[..]),
                ("demo-back", "", "", &waiting()),
                ("demo-held", "1", "2", &on_purpose()),
                ("demo-old", "", "", &waiting())
            ]
        );
        assert_eq!(p.restart, ["new kernel"]);
        assert!(has_note(&p, "This is as of the last time the system looked for updates: today"), "{:?}", p.notes);
    }

    #[test]
    fn apt_a_normal_update_that_covers_a_security_fix() {
        let fake = with_apt();
        let more = "[upgradable from: 1]\ndemo-app/noble-security 1.5 all\ndemo-app/noble,now 1 all [installed,upgradable to: 2]\n\n";
        fake.says("apt list --upgradable", &APT_LIST.replacen("[upgradable from: 1]\n", more, 1));
        let p = fake.look();
        assert_eq!(safe(&p), ["demo-app", "firefox"]);
        assert!(noted(&p.held).contains(&("demo-held", "1", "2", &on_purpose())));
    }

    #[test]
    fn apt_which_rows_are_about_security() {
        let found = apt_security(
            "libapache2-mod-security2/noble-updates 2.9.7-1 amd64 [upgradable from: 2.9.6-1]\nx/noble-security 1.0-security2 amd64 [upgradable from: 1]\n\
             openssl/noble-updates,noble-security 3 amd64 [upgradable from: 2]\n\n\
             old/noble-updates 3 amd64 [upgradable from: 2]\nold/noble-security,now 2 amd64 [installed,upgradable to: 3]\nold/noble-security 1 amd64\n",
        );
        assert_eq!(found, ["x", "openssl"]);
    }

    #[test]
    fn apt_removed_and_downgraded() {
        let fake = with_apt();
        fake.says(
            "apt-get -s upgrade",
            "The following packages will be DOWNGRADED:\n  demo-down\nInst demo-down [3] (2 Debian:12.9/stable [all])\n\
             Remv demo-gone [1.0]\nInst demo:i386 [1] (2 Debian-Security:12/stable-security [i386])\n",
        );
        fake.says(
            "apt-get --print-uris",
            "After this operation, 12.5 MB disk space will be freed.\n'x' demo_2_i386.deb 100 MD5Sum:0\n'x' demo_2_amd64.deb 50 MD5Sum:0\n",
        );
        let p = fake.look();
        assert_eq!(rows(&p), [("demo-down", Downgraded, "3", "2"), ("demo-gone", Removed, "1.0", ""), ("demo:i386", Update, "1", "2")]);
        assert_eq!((p.disk, sizes(&p), safe(&p)), (Some(-12500000), vec![("demo:i386", 100)], vec!["demo:i386"]));
        assert!(p.summary().contains("1 will be REMOVED: demo-gone."), "{}", p.summary());
        assert!(p.summary().contains("1 goes back to an older version: demo-down."), "{}", p.summary());
    }

    #[test]
    fn apt_broken_state() {
        let fake = with_apt();
        let error = "E: Unmet dependencies. Try 'apt --fix-broken install' with no packages (or specify a solution).";
        fake.says_all("apt-get -s upgrade", APT_BROKEN, 100, error);
        let p = fake.look();
        assert_eq!(p.stuck.as_deref(), Some("some installed packages don't fit together"));
        assert_eq!(rows(&p), [("demo-app", Update, "1", "2"), ("demo-held", Update, "1", "2")]);
        assert!(has_note(&p, "libc6 : Breaks: firefox"));
    }

    #[test]
    fn apt_never_looked() {
        let fake = with_apt();
        fs::remove_file(fake.pc.path("/var/lib/apt/lists/x_Packages")).unwrap();
        fake.says("apt-get -s upgrade", APT_NOTHING);
        let p = fake.look();
        assert_eq!((p.known, p.summary()), (false, never()));
    }

    #[test]
    fn apt_nothing() {
        let mut fake = with_apt();
        fake.says("apt-get -s upgrade", APT_NOTHING);
        fake.pc = fake.pc.clone().at(crate::text::now() + 9.0 * 86400.0 + 60.0);
        let p = fake.look();
        assert_eq!(p.summary(), "No system updates are waiting.");
        assert!(has_note(&p, "9 days ago"), "{:?}", p.notes);
        let when = |days: f64| when(&fake.pc, fake.pc.now() - days * 86400.0);
        assert_eq!([when(-1.0), when(0.5), when(1.5), when(2.0)], ["today", "today", "yesterday", "2 days ago"]);
    }

    #[test]
    fn apt_not_understood() {
        let fake = with_apt();
        fake.says("apt-get -s upgrade", "Inst\nInst x y z\nInst demo [1] (2 Debian:12/stable [all])\n");
        let p = fake.look();
        assert_eq!(rows(&p), [("demo", Update, "1", "2")]);
        assert!(p.notes.iter().any(|n| n.starts_with("2 lines")));
    }

    // ---- pacman ----

    const PACMAN: &str = "demo-lib\t1-1\t20466\tdemo\ndemo-app\t2-1\t300538\tdemo\ndemo-new\t1-1\t5453\tdemo\nfirefox\t1:2-1\t5429\tdemo\n\
                          linux\t6.2.arch1-1\t50516\tdemo\n";
    const PACMAN_INSTALLED: &str = "demo-app 1-1\ndemo-held 1-1\ndemo-local 3-1\ndemo-old 1-1\nfirefox 1-1\nlinux 6.1.arch1-1\n";
    const PACMAN_WAITING: &str = "demo-app 1-1 -> 2-1\ndemo-held 1-1 -> 2-1 [ignored]\nfirefox 1-1 -> 1:2-1\nlinux 6.1.arch1-1 -> 6.2.arch1-1\n";

    fn si(name: &str, size: &str, replaces: &str, conflicts: &str) -> String {
        format!(
            "Repository      : demo\nName            : {name}\nDescription     : Test\nConflicts With  : {conflicts}\n\
             Replaces        : {replaces}\nInstalled Size  : {size}\n\n"
        )
    }

    fn all_si(app_conflicts: &str, new_replaces: &str) -> String {
        si("demo-lib", "10.00 KiB", "None", "None")
            + &si("demo-app", "10.00 KiB", "None", app_conflicts)
            + &si("demo-new", "10.00 KiB", new_replaces, "demo-old")
            + &si("firefox", "10.00 KiB", "None", "None")
            + &si("linux", "2.00 MiB", "None", "None")
    }

    fn with_pacman() -> Fake {
        let fake = Fake::new(Pm::Pacman);
        fake.has("checkupdates");
        fake.says("checkupdates", "");
        fake.says("pacman -Su --print", PACMAN);
        fake.says("pacman -Q", PACMAN_INSTALLED);
        fake.says("pacman -Qu", PACMAN_WAITING);
        fake.says("pacman -Si", &all_si("None", "demo-old"));
        fake.says(
            "pacman -Qi",
            "Installed From  : None\nName            : linux\nInstalled Size  : 1.00 MiB\n\nInstalled From  : None\nName            : demo-old\nInstalled Size  : 10.00 KiB\n",
        );
        fake
    }

    #[test]
    fn pacman_all() {
        let fake = with_pacman();
        let p = fake.look();
        assert_eq!(
            rows(&p),
            [
                ("demo-app", Update, "1-1", "2-1"),
                ("demo-lib", New, "", "1-1"),
                ("demo-new", New, "", "1-1"),
                ("demo-old", Removed, "1-1", ""),
                ("firefox", Update, "1-1", "1:2-1"),
                ("linux", Update, "6.1.arch1-1", "6.2.arch1-1")
            ]
        );
        assert_eq!(noted(p.removed()), [("demo-old", "1-1", "", "replaced by demo-new")]);
        assert_eq!(noted(&p.held), [("demo-held", "1-1", "2-1", &on_purpose()[..])]);
        assert_eq!((p.download, p.disk), (Some(382402), Some(1048576 + 30 * 1024)));
        assert_eq!((&p.restart[..], &p.stuck), (&["new kernel".to_string()][..], &None));
        assert!(has_note(&p, "This distro doesn't mark which updates fix security problems."));
        // it never syncs
        let asked = fake.asked();
        assert!(!asked.iter().any(|a| a.starts_with("pacman") && a.contains("-Sy")));
        let of_list = |a: &&String| ["pacman -Su", "pacman -Qu", "pacman -Si"].iter().any(|start| a.starts_with(start));
        assert!(asked.iter().filter(of_list).count() == 3 && asked.iter().filter(of_list).all(|a| a.contains("--dbpath")));
    }

    #[test]
    fn pacman_nothing() {
        let fake = with_pacman();
        fake.says_all("checkupdates", "", 2, "");
        fake.says("pacman -Su --print", "");
        assert_eq!(fake.look().summary(), "No system updates are waiting. 1 is held back.");
    }

    #[test]
    fn pacman_without_network() {
        let fake = with_pacman();
        fake.says_all("checkupdates", "", 1, "==> ERROR: Cannot fetch updates");
        assert_eq!((fake.look().known, fake.look().summary()), (false, "Couldn't look for updates. Is the PC online?".into()));
        fake.says_all("checkupdates", "", 1, "==> ERROR: Cannot find the fakeroot binary.");
        assert!(fake.look().summary().contains("\"fakeroot\" is missing"));
    }

    #[test]
    fn pacman_without_checkupdates() {
        let fake = with_pacman();
        fake.programs.there.lock().unwrap().clear();
        let p = fake.look();
        assert!(p.packages.len() == 6 && has_note(&p, "pacman-contrib"));
        assert!(fake.asked().iter().any(|a| a.starts_with("pacman -Su") && a.ends_with("/var/lib/pacman")));
        fake.says("pacman -Su --print", "");
        assert_eq!((fake.look().known, fake.look().summary()), (false, "Can't look for new updates without your password.".into()));
    }

    #[test]
    fn pacman_a_package_in_the_way() {
        let fake = with_pacman();
        let tied = ":: installing demo-tie (2-1) breaks dependency 'demo-tie=1' required by demo-drop\n";
        fake.says_all("pacman -Su --print", tied, 1, "error: failed to prepare transaction (could not satisfy dependencies)");
        let p = fake.look();
        assert_eq!(p.stuck.as_deref(), Some("demo-drop needs demo-tie=1, and the update brings another demo-tie"));
        assert_eq!(rows(&p).iter().map(|row| row.0).collect::<Vec<_>>(), ["demo-app", "firefox", "linux"]);
        assert_eq!(why_stuck(":: a-b-1.0-1 and c-2-1 are in conflict (c). Remove c? [y/N]"), "a-b and c can't be installed together");
    }

    #[test]
    fn pacman_a_conflict() {
        let fake = with_pacman();
        fake.says("pacman -Si", &all_si("firefox  other<2", "demo-old"));
        assert_eq!(fake.look().stuck.as_deref(), Some("demo-app and firefox can't be installed together"));
    }

    #[test]
    fn pacman_replaces_only_some_versions() {
        let fake = with_pacman();
        fake.says("pacman -Si", &all_si("None", "demo-old<1  firefox<1"));
        fake.says("vercmp", "1");
        assert_eq!(fake.look().removed().count(), 0);
        fake.says("vercmp", "-1");
        assert_eq!(noted(fake.look().removed()), [("demo-old", "1-1", "", "replaced by demo-new")]);
    }

    /// `pacman -Qi` without a name tells about everything that is installed.
    #[test]
    fn pacman_only_new_packages() {
        let fake = with_pacman();
        fake.says("pacman -Su --print", "demo-lib\t1-1\t20466\tdemo\n");
        fake.says("pacman -Si", &si("demo-lib", "10.00 KiB", "None", "None"));
        assert_eq!(fake.look().disk, Some(10 * 1024));
        assert!(!fake.asked().iter().any(|a| a.starts_with("pacman -Qi")));
    }

    // ---- zypper ----

    const ZYPPER: &str = "<?xml version='1.0'?>
<stream>
<message type=\"info\">Loading repository data...</message>
<message type=\"info\">Computing distribution upgrade...</message>
<install-summary download-size=\"445609\" space-usage-diff=\"355000\" space-usage-installed=\"395000\" space-usage-removed=\"40000\" packages-to-change=\"10\" need-restart=\"0\" need-reboot=\"0\">
<to-upgrade>
<solvable type=\"package\" name=\"firefox\" edition=\"2-1\" arch=\"x86_64\" repository=\"demo\" edition-old=\"1-1\" arch-old=\"x86_64\" summary=\"A test package\">
<description>A test package.</description></solvable>
</to-upgrade>
<to-downgrade>
<solvable type=\"package\" name=\"demo-down\" edition=\"2-1\" arch=\"noarch\" repository=\"demo\" edition-old=\"3-1\" arch-old=\"noarch\" summary=\"A test package\">
<description>A test package.</description></solvable>
</to-downgrade>
<to-install>
<solvable type=\"package\" name=\"kernel-default\" edition=\"6.2-1\" arch=\"x86_64\" repository=\"demo\" summary=\"A test package\">
<description>A test package.</description></solvable>
</to-install>
<to-remove>
<solvable type=\"package\" name=\"demo-drop\" edition=\"1-1\" arch=\"noarch\" repository=\"@System\" summary=\"A test package\">
<description>A test package.</description></solvable>
</to-remove>
</install-summary>
<prompt id=\"0\">
<text>Backend:  classic_rpmtrans --dry-run
Continue?</text>
<option default=\"1\" value=\"y\" desc=\"Yes, accept the summary and proceed with installation/removal of packages.\"/>
</prompt>
</stream>
";
    const ZYPPER_PROBLEM: &str = "<?xml version='1.0'?>
<stream>
<prompt id=\"1\">
<description>Problem: 1: Detailed information:
- nothing provides &apos;does-not-exist&apos; needed by the to be installed demo-held-2-1.noarch
 Solution 1: deinstallation of demo-held-1-1.noarch
</description>
<text>Choose from above solutions by number or cancel</text>
</prompt>
</stream>
";
    const ZYPPER_ROWS: &str = "<update kind=\"package\" name=\"firefox\" edition=\"2-1\" arch=\"x86_64\" edition-old=\"1-1\"><summary>A test package</summary><license/></update><update kind=\"package\" name=\"kernel-default\" edition=\"6.2-1\" arch=\"x86_64\" edition-old=\"6.1-1\"><summary>A test package</summary><license/></update>";
    const ZYPPER_PATCH: &str = "Information for patch DEMO-2026-1:
----------------------------------
Status      : needed
Provides    : patch:DEMO-2026-1 = 2.0
Conflicts   : [2]
    firefox.x86_64 < 2-1
    firefox.noarch < 2-1
";

    fn zypper_list(messages: &str, rows: &str) -> String {
        format!(
            "<?xml version='1.0'?>\n<stream>\n{messages}\n<update-status version=\"0.6\">\n<update-list>\n{rows}</update-list>\n</update-status>\n</stream>\n"
        )
    }

    const LOADING: &str = "<message type=\"info\">Loading repository data...</message>";
    const NO_DATA: &str = "<message type=\"error\">Error building the cache:\n[demo|dir:/repo/new] No permission to write repository cache.\n</message>\n\
                           <message type=\"error\">Some of the repositories have not been refreshed because of an error.</message>";

    fn with_zypper() -> Fake {
        let fake = Fake::new(Pm::Zypper);
        fake.pc.put("/etc/os-release", "ID=opensuse-leap\n");
        fake.says("zypper list-updates", &zypper_list(LOADING, ZYPPER_ROWS));
        let patch = "<update kind=\"patch\" name=\"DEMO-2026-1\" edition=\"2.0\" arch=\"noarch\" status=\"needed\" category=\"security\" severity=\"important\" pkgmanager=\"false\" restart=\"false\" interactive=\"false\"><summary>firefox-2-1</summary></update>";
        let plain = patch.replace("DEMO-2026-1", "DEMO-2026-2").replace("\"security\"", "\"recommended\"");
        fake.says("zypper list-patches", &zypper_list("", &format!("{patch}{plain}")));
        fake.says("zypper info -t patch DEMO-2026-1", ZYPPER_PATCH);
        fake.says("zypper info -t patch DEMO-2026-1 DEMO-2026-2", &ZYPPER_PATCH.replace("firefox.noarch", "kernel-default.noarch"));
        fake
    }

    #[test]
    fn zypper_without_a_password() {
        let p = with_zypper().look();
        assert_eq!(rows(&p), [("firefox", Update, "1-1", "2-1"), ("kernel-default", Update, "6.1-1", "6.2-1")]);
        assert_eq!((p.download, p.disk, safe(&p)), (None, None, vec!["firefox"]));
        assert!(p.notes.contains(&needs_root()));
        assert_eq!(p.summary(), "2 packages. 1 of them is a security update. A restart will be needed: new kernel.");
    }

    #[test]
    fn zypper_with_what_root_saw() {
        let fake = with_zypper();
        let p = look(&fake.pc, &fake.system, &format!("Some line of the helper\n{ZYPPER}"));
        assert_eq!(
            rows(&p),
            [
                ("demo-down", Downgraded, "3-1", "2-1"),
                ("demo-drop", Removed, "1-1", ""),
                ("firefox", Update, "1-1", "2-1"),
                ("kernel-default", New, "", "6.2-1")
            ]
        );
        assert_eq!((p.download, p.disk), (Some(445609), Some(355000)));
        assert!(!p.notes.contains(&needs_root()));
        assert!(p.summary().starts_with("3 packages, 435 KB to download."), "{}", p.summary());
        assert!(p.summary().contains("1 will be REMOVED: demo-drop."), "{}", p.summary());
    }

    #[test]
    fn zypper_the_distro_asks_for_a_restart() {
        let fake = with_zypper();
        let asks = ZYPPER.replace("need-reboot=\"0\"", "need-reboot=\"1\"");
        assert_eq!(look(&fake.pc, &fake.system, &asks).restart, ["new kernel"]);
        assert_eq!(look(&fake.pc, &fake.system, &asks.replace("kernel-default", "demo")).restart, ["your distro asks for it"]);
    }

    #[test]
    fn zypper_root_saw_a_problem() {
        let fake = with_zypper();
        let p = look(&fake.pc, &fake.system, ZYPPER_PROBLEM);
        assert_eq!(p.stuck.as_deref(), Some("demo-held needs does-not-exist, which isn't available"));
        assert_eq!(p.packages.len(), 2);
    }

    #[test]
    fn zypper_nothing_to_do() {
        let fake = with_zypper();
        let p = look(&fake.pc, &fake.system, "<stream><message type=\"info\">Nothing to do.</message></stream>");
        assert_eq!((p.known, p.packages.len()), (true, 0));
    }

    #[test]
    fn zypper_no_data() {
        let fake = with_zypper();
        fake.says_all("zypper list-updates", &zypper_list(NO_DATA, ""), 106, "");
        let p = fake.look();
        assert_eq!((p.known, p.summary()), (false, never()));
        fake.says_all("zypper list-updates", &zypper_list(NO_DATA, ZYPPER_ROWS), 106, ""); // only one source without data
        let p = fake.look();
        assert_eq!((p.known, p.packages.len()), (true, 2));
        assert!(p.notes.contains(&some_sources()));
    }

    #[test]
    fn zypper_nonsense() {
        let fake = with_zypper();
        for out in ["", "<stream><broken", "Root privileges are required"] {
            fake.says_all("zypper list-updates", out, 5, "");
            assert!(!fake.look().known);
        }
        assert!(!look(&fake.pc, &fake.system, "<?xml version='1.0'?><stream><broken").known);
    }

    #[test]
    fn tumbleweed() {
        let fake = with_zypper();
        fake.pc.put("/etc/os-release", "ID=\"opensuse-tumbleweed\"\n");
        fake.says("zypper list-patches", &zypper_list("", ""));
        assert!(fake.look().notes.contains(&unmarked()));
    }

    // ---- others ----

    #[test]
    fn an_unknown_system() {
        let p = Fake::new(Pm::None).look();
        assert_eq!((p.known, p.packages.len()), (false, 0));
        assert_eq!(p.summary(), "The app can't look for this system's updates, because it doesn't know its package manager.");
    }

    #[test]
    fn systems_that_are_one_image() {
        let fake = Fake::new(Pm::None);
        fake.has("abroot");
        assert_eq!(fake.look().summary(), "This system updates as one image, so there is no list of packages. Its own updater does that.");
        fake.has("transactional-update");
        assert!(fake.look().summary().contains("the command \"transactional-update\""));
        fake.pc.put("/etc/os-release", "ID=steamos\n");
        assert!(fake.look().summary().contains("Steam does that"));
        fake.pc.put("/run/ostree-booted", "");
        fake.has("rpm-ostree");
        let two = r#"{"deployments": [{"booted": false, "version": "44.20261201.0"}, {"booted": true, "version": "44.2"}]}"#;
        fake.says("rpm-ostree status --json", two);
        let p = fake.look();
        assert_eq!(p.restart, ["the new system version 44.20261201.0 is ready"]);
        assert!(p.summary().contains("A restart will be needed: the new system version 44.20261201.0 is ready."), "{}", p.summary());
        fake.says("rpm-ostree status --json", r#"{"deployments": [{"booted": false}]}"#);
        assert_eq!(fake.look().restart, ["the new system version is ready"]);
        for out in ["", "[]", r#"{"deployments": []}"#, r#"{"deployments": [{"booted": true}]}"#, r#"{"deployments": 5}"#] {
            fake.says("rpm-ostree status --json", out);
            assert!(fake.look().restart.is_empty());
        }
    }

    #[test]
    fn flatpak_apps() {
        let fake = Fake::new(Pm::None);
        fake.has("flatpak");
        fake.says(
            "flatpak remote-ls --updates",
            "app/org.example.App/x86_64/stable\tApp\t2.0\tmade-up\t60.2\u{a0}kB\nruntime/org.example.Platform/x86_64/24\texample platform\t\tmade-up\t150.2?kB\n\
             app/org.example.Stays/x86_64/stable\tStays\t2\tmade-up\t1 MB\n\nodd\n",
        );
        fake.says("flatpak list", "org.example.App/x86_64/stable\t1.0\norg.example.Platform/x86_64/24\t\n");
        fake.says("flatpak mask", "No masked patterns\n");
        fake.says("flatpak mask --user", "  org.example.Stays\n");
        let p = fake.look();
        assert_eq!(noted(&p.flatpaks), [("App", "1.0", "2.0", ""), ("example platform", "", "", "")]);
        assert_eq!(
            p.flatpaks.iter().map(|x| (x.group, x.size)).collect::<Vec<_>>(),
            [(Group::FlatpakApp, Some(60200)), (Group::FlatpakRuntime, Some(150200))]
        );
        assert!(p.summary().ends_with("Also 1 Flatpak app and 1 Flatpak runtime, 205 KB to download."), "{}", p.summary());
        assert_eq!(p.unclear, 1);
    }

    #[test]
    fn flatpak_with_a_dead_source() {
        let fake = Fake::new(Pm::None);
        fake.has("flatpak");
        fake.says_all("flatpak remote-ls --updates", "", 1, "error: Unable to load summary from remote gone");
        fake.says("flatpak remotes --columns=name,options", "gone\tuser\nmade-up\tsystem,no-gpg-verify\noff\tuser,disabled\n");
        fake.says("flatpak remote-ls --updates --system made-up", "app/org.example.App/x86_64/stable\tApp\t2.0\tmade-up\t60.2 kB\n");
        let p = fake.look();
        assert_eq!(noted(&p.flatpaks), [("App", "", "2.0", "")]);
        assert!(has_note(&p, "Flatpak updates from \"gone\" couldn't be looked up."));
        assert!(!fake.asked().iter().any(|a| a.ends_with(" off")));
        fake.says("flatpak remotes", "");
        assert!(has_note(&fake.look(), "Flatpak updates couldn't be looked up."));
    }

    #[test]
    fn firmware_of_devices() {
        let fake = Fake::new(Pm::None);
        fake.has("fwupdmgr");
        let list = r#"{"Devices": [
            {"Name": "Demo SSD", "DeviceId": "aa", "Version": "1.0", "Flags": ["updatable", "needs-reboot"],
             "Releases": [{"Version": "1.2", "Size": 2048000, "Issues": ["CVE-2026-0001"]}, {"Version": "1.1"}]},
            {"Name": "Demo Hub", "Version": "3", "Flags": [], "Releases": [{"Version": "4"}]},
            {"Name": "Nothing new", "Version": "3", "Flags": []}]}"#;
        fake.says("fwupdmgr get-updates --json --no-metadata-check", list);
        let p = fake.look();
        assert_eq!(noted(&p.firmware), [("Demo SSD", "1.0", "1.2", "needs a restart"), ("Demo Hub", "3", "4", "")]);
        assert_eq!(p.firmware.iter().map(|x| (x.size, x.security)).collect::<Vec<_>>(), [(Some(2048000), true), (None, false)]);
        assert!(p.summary().ends_with("Also 2 firmware updates."), "{}", p.summary());
        for (code, out, notes) in
            [(2, "", 0), (1, "", 1), (0, "no json", 1), (0, "[]", 1), (0, r#"{"Devices": [5, {"Releases": 3}]}"#, 0), (124, "", 1)]
        {
            fake.says_all("fwupdmgr get-updates", out, code, "");
            let p = fake.look();
            assert_eq!((p.firmware.len(), p.notes.len()), (0, notes), "{out}");
        }
    }

    #[test]
    fn names_can_not_draw_on_the_screen() {
        let fake = Fake::new(Pm::None);
        fake.has("fwupdmgr");
        fake.says("fwupdmgr get-updates", r#"{"Devices": [{"Name": "Evil\u001b[2J\nname", "Version": "1", "Releases": [{"Version": "2"}]}]}"#);
        assert_eq!(fake.look().firmware[0].name, "Evil [2J name");
    }

    // ---- sorting ----

    #[test]
    fn groups_and_what_follows() {
        use Group::{Base, Browsers, Desktop, Graphics, Kernel, Rest};
        let restart = |group, why| Sorted { group, restart: Some(why), sign_out: None };
        let sign_out = |group, why| Sorted { group, restart: None, sign_out: Some(why) };
        let plain = |group| Sorted { group, ..Sorted::default() };
        for (names, sorted) in [
            (
                "kernel kernel-core kernel-modules-extra kernel-default kernel-cachyos-core linux linux-lts linux-zen linux612 linux-cachyos-bore \
                 linux-image-6.8.0-51-generic linux-image-generic linux-modules-6.8.0-51-generic linux-image-amd64 linux-image-rpi-v8 linux-aarch64 \
                 linux-rpi linux-raspi linux-asahi kernel-16k kernel-16k-core raspberrypi-kernel",
                restart(Kernel, Restart::Kernel),
            ),
            (
                "kernel-headers kernel-devel kernel-tools kernel-default-devel linux-headers linux-lts-headers linux612-headers linux-headers-6.8.0-51",
                plain(Kernel),
            ),
            (
                "linux-firmware linux-firmware-amdgpu kernel-firmware-iwlwifi firmware-iwlwifi amd-gpu-firmware nvidia-gpu-firmware \
                 firmware-manager-firmware raspi-firmware bcm2711-firmware raspberrypi-bootloader rpi-eeprom",
                restart(Kernel, Restart::Firmware),
            ),
            ("intel-microcode amd64-microcode microcode_ctl intel-ucode amd-ucode ucode-intel", restart(Kernel, Restart::Microcode)),
            (
                "nvidia nvidia-open-dkms nvidia-driver-580 akmod-nvidia kmod-nvidia-6.17 xorg-x11-drv-nvidia linux-modules-nvidia-580-generic \
                 libnvidia-gl-580 linux-cachyos-nvidia-open nvidia-driver-G06-kmp-default lib32-nvidia-utils",
                restart(Graphics, Restart::Driver),
            ),
            ("mesa mesa-dri-drivers libgl1-mesa-dri mesa-vulkan-drivers Mesa-dri lib32-mesa vulkan-radeon", sign_out(Graphics, SignOut::Mesa)),
            ("nvidia-settings nvidia-container-toolkit mesa-utils", plain(Graphics)),
            (
                "plasma-workspace kwin gnome-shell mutter cinnamon muffin xfce4-session sway hyprland cosmic-session",
                sign_out(Desktop, SignOut::Desktop),
            ),
            ("kde-cli-tools gnome-terminal plasma-nm sddm gdm3 nemo", plain(Desktop)),
            ("systemd", restart(Base, Restart::Systemd)),
            ("glibc libc6", restart(Base, Restart::Glibc)),
            ("dbus dbus-broker dbus-1", restart(Base, Restart::Dbus)),
            ("libsystemd0 bash openssl-libs libssl3t64 grub2-common dracut pam apt dpkg rpm", plain(Base)),
            (
                "firefox firefox-esr MozillaFirefox chromium google-chrome-stable brave-browser microsoft-edge-stable vivaldi-stable librewolf",
                plain(Browsers),
            ),
            (
                "demo linux-libc-dev linux-atm linuxqq rpi-imager vim python3 kernelshark systemdgenie firmware-manager firmware-updater-gtk",
                plain(Rest),
            ),
        ] {
            for name in names.split_whitespace() {
                for full in [name.to_string(), format!("{name}:i386"), format!("{name}.i686"), format!("{name}.aarch64")] {
                    assert_eq!(sort(&full), sorted, "{full}");
                }
            }
        }
    }

    fn followed(packages: Vec<Package>) -> Preview {
        let mut p = Preview { known: true, packages, ..Preview::default() };
        p.follow_up();
        p
    }

    #[test]
    fn only_what_comes_counts() {
        let p = followed(vec![Package::removed("nvidia", "1", "")]);
        assert_eq!((p.restart.len(), p.packages[0].group), (0, Group::Graphics));
        assert_eq!(p.summary(), "Nothing is updated. 1 will be REMOVED: nvidia.");
    }

    #[test]
    fn signing_out_is_enough() {
        let p = followed(["mesa", "kwin"].map(|name| Package::new(name, Update, "1", "2")).into());
        assert_eq!(p.summary(), "2 packages. Sign out and in again afterwards: graphics (Mesa), desktop.");
    }

    #[test]
    fn reasons_for_a_restart_have_an_order() {
        let p =
            followed(["linux-firmware", "dbus", "nvidia", "linux", "systemd", "linux-lts"].map(|name| Package::new(name, Update, "1", "2")).into());
        assert_eq!(p.restart, ["new kernel", "new graphics driver", "systemd", "D-Bus", "device firmware"]);
    }

    #[test]
    fn groups_come_in_order_and_the_text_has_all() {
        let update = |name| Package { size: Some(1024), security: name == "firefox", ..Package::new(name, Update, "1", "2") };
        let mut packages: Vec<Package> = ["zzz", "firefox", "bash", "sway", "mesa", "linux"].map(update).into();
        packages.push(Package::removed("vim", "1", ""));
        let p = Preview {
            download: Some(5 << 20),
            disk: Some(-(3 << 20)),
            notes: vec!["A note.".into()],
            held: vec![Package::new("demo", Kind::Held, "1", "2").note("because")],
            ..followed(packages)
        };
        let expected = "6 packages, 5.0 MB to download. 1 of them is a security update. 1 will be REMOVED: vim. 1 is held back. \
                        A restart will be needed: new kernel.

Will be REMOVED:
  vim 1

Kernel and firmware:
  linux 1 to 2, 1 KB

Graphics driver:
  mesa 1 to 2, 1 KB

Desktop:
  sway 1 to 2, 1 KB

System base:
  bash 1 to 2, 1 KB

Web browsers:
  firefox 1 to 2, 1 KB, security

Everything else:
  vim 1 (REMOVED)
  zzz 1 to 2, 1 KB

Held back:
  demo 1 to 2: because

3.0 MB of disk space will become free.

A note.";
        assert_eq!(p.details(), expected);
    }

    #[test]
    fn a_line_for_each_kind() {
        assert_eq!(Package::new("a", New, "", "2").line(), "a 2 (new)");
        assert_eq!(Package { size: Some(0), ..Package::new("a", Downgraded, "3", "2").note("why") }.line(), "a 3 to 2 (OLDER than now): why");
        assert_eq!(Package::new("a", Update, "", "").line(), "a");
    }

    #[test]
    fn sizes_in_words() {
        for (text, bytes) in [
            ("413 KiB", Some(413 * 1024)),
            ("8192 B", Some(8192)),
            ("25.4 MB", Some(25_400_000)),
            ("1,234 kB", Some(1_234_000)),
            ("60.2\u{a0}kB", Some(60_200)),
            ("1.5 GiB", Some(1_610_612_736)),
            ("?", None),
            ("", None),
            ("... MB", None),
            ("1.2.3 MB", None),
        ] {
            assert_eq!(size(text), bytes, "{text}");
        }
    }

    /// Whatever this PC is: a sentence. Not where that would go online.
    #[test]
    fn on_this_pc() {
        let pc = Pc::real();
        let system = System::detect(&pc);
        if system.pm != Pm::Dnf && !["flatpak", "fwupdmgr", "checkupdates"].iter().any(|name| pc.have(name)) {
            let p = look(&pc, &system, "");
            assert!(p.summary().ends_with('.') && p.details().starts_with(&p.summary()), "{p:?}");
        }
    }
}
