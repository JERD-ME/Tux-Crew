// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! How well the PC is protected. Everything here only reads, and nothing needs a password.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{self, File, Metadata};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use crate::checks::Check;
use crate::cleanup::{quoted, running};
use crate::odd;
use crate::packages::{ZYPPER_SKIPPED, ask_dnf};
use crate::pc::{MISSING, Pc, TOO_SLOW, in_folder};
use crate::report::Report;
use crate::step::Mark;
use crate::system::{Pm, System, has_systemd, os_release};
use crate::text::printable;
use crate::{apps, confine, drivers, files, packages, preview, repairs, startup, support, tools, tr, trn, units};

macro_rules! pattern {
    ($name:ident, $text:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($text).expect("a fixed pattern"));
    };
}

/// The checks of the page Security in their order, with what the window says meanwhile.
pub fn checks() -> Vec<(String, Check)> {
    vec![
        (tr!("Firewall"), |pc, _| Some(check_firewall(pc))),
        (tr!("Program restrictions"), |pc, _| Some(check_protection(pc))),
        (tr!("Open ports"), |pc, _| Some(check_ports(pc))),
        (tr!("Remote sign-in"), |pc, _| check_ssh(pc)),
        (tr!("Security updates (can take a minute)"), check_updates),
        (tr!("Private files"), |pc, _| Some(check_files(pc))),
        (tr!("Startup items"), |pc, _| Some(check_startup(pc))),
        (tr!("Accounts"), |pc, system| Some(check_accounts(pc, system))),
        (tr!("Disk encryption"), |pc, _| check_encryption(pc)),
        (tr!("Secure Boot"), check_secure_boot),
    ]
}

/// Those that don't go online and need just a moment.
pub fn quick_checks() -> Vec<(String, Check)> {
    let slow = tr!("Security updates (can take a minute)");
    checks().into_iter().filter(|(name, _)| *name != slow).collect()
}

/// A file that is there and says nothing: that is no answer, so nothing is claimed.
fn unread(title: String, file: &str) -> Report {
    Report::unknown(title, tr!("Not checked: {e}", e = tr!("{file} couldn't be read", file)))
}

// ---------- what runs ----------------------------------------------------------

/// systemd didn't say anything. Then nothing may look as if it were turned off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NoAnswer;

pub(crate) fn active(pc: &Pc, unit: &str) -> Result<bool, NoAnswer> {
    Ok(activity(pc, unit)? == "active")
}

/// "active", "inactive", "failed" and so on.
fn activity(pc: &Pc, unit: &str) -> Result<String, NoAnswer> {
    let (code, out) = pc.run_for(10.0, ["systemctl", "is-active", unit]);
    // too slow, or it can't reach systemd. MISSING: there is no systemctl
    if code == TOO_SLOW || !matches!(code, 0 | MISSING) && out.is_empty() { Err(NoAnswer) } else { Ok(out) }
}

fn no_answer(title: String) -> Report {
    Report::unknown(title, tr!("Not checked: systemd didn't answer"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rules {
    Loaded,
    /// They were loaded, but the next start of the PC doesn't do that any more: whoever turned that off may have taken the rules away, too.
    Unsure,
    /// Such as after a typing mistake in the file with the rules. Then none of them hold.
    Failed,
    Off,
}

/// Does this service, such as "nftables", load its rules at the start of the PC? On some systems it is over once that is done, and somebody can have
/// turned that on or off since then, without starting or stopping the service.
pub(crate) fn loads(pc: &Pc, name: &str) -> Result<Rules, NoAnswer> {
    let unit = &format!("{name}.service");
    let state = activity(pc, unit)?;
    if state == "failed" {
        return Ok(Rules::Failed);
    }
    let (code, comes) = pc.run_for(10.0, ["systemctl", "is-enabled", unit]);
    if code == TOO_SLOW {
        return Err(NoAnswer);
    }
    Ok(match (state == "active", &comes[..]) {
        (true, "disabled") => Rules::Unsure,
        (true, _) | (_, "enabled") => Rules::Loaded,
        _ => Rules::Off,
    })
}

pub fn check_firewall(pc: &Pc) -> Report {
    firewall(pc).unwrap_or_else(|NoAnswer| no_answer(tr!("Firewall")))
}

fn firewall(pc: &Pc) -> Result<Report, NoAnswer> {
    let report = |mark, summary: String, details: String| Report::new(tr!("Firewall"), mark, summary).details(details);
    if active(pc, "firewalld.service")? {
        let found = firewalld(pc);
        if found.status == Mark::Warn || pc.run_for(10.0, ["systemctl", "is-enabled", "firewalld.service"]).1 != "disabled" {
            return Ok(found);
        }
        let details = tr!("It is on now, but nothing turns it on at the next start of the PC. To change that:\n  sudo systemctl enable firewalld");
        // with settings of ufw here, the button would turn that one on
        let fix = Some(()).filter(|()| !(pc.have("ufw") && pc.exists("/etc/ufw/ufw.conf"))).and_then(|()| repairs::firewall(pc));
        return Ok(Report { fix, ..report(Mark::Warn, tr!("firewalld is on, but it doesn't start with the PC"), details) });
    }
    // the settings stay behind when ufw is removed
    if pc.have("ufw") && pc.read("/etc/ufw/ufw.conf").is_some_and(|text| text.lines().any(|line| line.starts_with("ENABLED=yes"))) {
        let rules = tr!("To see its rules: sudo ufw status verbose");
        if !has_systemd(pc) {
            let words = tr!("ufw is turned on, but the app can't tell whether something loads its rules at the start of the PC");
            return Ok(Report::unknown(tr!("Firewall"), words).details(rules));
        }
        if active(pc, "ufw.service")? {
            let usual = pc.read("/etc/default/ufw").unwrap_or_default();
            if usual.lines().any(|line| line.trim().replace(['"', '\''], "") == "DEFAULT_INPUT_POLICY=ACCEPT") {
                let words = tr!("On (ufw), but it lets everything in that no rule keeps out");
                return Ok(report(
                    Mark::Warn,
                    words,
                    tr!("The usual setting is to keep everything out that no rule lets in:\n  sudo ufw default deny incoming"),
                ));
            }
            return Ok(report(Mark::Ok, tr!("On (ufw)"), rules));
        }
        let details = tr!(
            "Its rules may still hold now, but after the next start of the PC nothing would load them. To change that:\n  sudo systemctl enable \
             --now ufw"
        );
        let r = report(Mark::Warn, tr!("ufw is set up, but it doesn't start with the PC"), details);
        return Ok(Report { fix: repairs::firewall(pc), ..r });
    }
    let mut all = vec![];
    for name in ["nftables"].into_iter().chain(units::OWN_RULES) {
        all.push((name, loads(pc, name)?));
    }
    for sort in [Rules::Loaded, Rules::Unsure] {
        if let Some((name, _)) = all.iter().find(|(_, rules)| *rules == sort) {
            let summary = if sort == Rules::Loaded {
                tr!("The service \"{name}\" is on, but the app can't see whether its rules block anything", name)
            } else {
                tr!("The service \"{name}\" isn't on for the next start of the PC. The app can't see whether its rules are still at work", name)
            };
            let command = if ["nftables", units::SHOREWALL].contains(name) { "sudo nft list ruleset" } else { "sudo iptables -S" };
            let details = tr!("Which rules it has can't be read without a password. To see them: {command}", command);
            return Ok(Report::unknown(tr!("Firewall"), summary).details(details));
        }
    }
    if all[0].1 == Rules::Failed {
        let summary = tr!("nftables couldn't load its rules, so nothing may be blocked");
        return Ok(report(Mark::Warn, summary, tr!("To see why: {command}", command = "journalctl -b -u nftables")));
    }
    if !has_systemd(pc) {
        let summary = tr!("Not checked: this system doesn't use systemd, so the app can't tell whether a firewall is on");
        return Ok(Report::unknown(tr!("Firewall"), summary).details(tr!("To look yourself: sudo nft list ruleset")));
    }
    let how = if pc.have("ufw") {
        tr!("sudo ufw enable")
    } else if pc.have("firewall-cmd") {
        tr!("sudo systemctl enable --now firewalld")
    } else {
        tr!("Install the package \"firewalld\" or \"ufw\", then turn it on.")
    };
    let details = tr!("The app looked for firewalld, ufw, nftables and iptables.\nTo turn one on:\n  {how}", how);
    Ok(Report { fix: repairs::firewall(pc), ..report(Mark::Warn, tr!("No firewall service is running"), details) })
}

/// The zones of firewalld that let everything in, and hold a real network card or get each new one. Those of virtual machines and containers do that
/// too, but only on the inside of this PC.
fn open_zones(pc: &Pc, usual: &str, all: &str) -> Vec<String> {
    let open = |zone: &&Zone| zone.value("target:") == "ACCEPT" && (zone.name == usual || zone.card(pc).is_some());
    zones(all).iter().filter(open).map(|zone| zone.name.to_string()).collect()
}

fn is_real(pc: &Pc, card: &str, deep: usize) -> bool {
    let folder = format!("/sys/class/net/{card}");
    let below = || pc.list(&folder).into_iter().filter_map(|one| Some(one.file_name()?.to_str()?.strip_prefix("lower_")?.to_string()));
    pc.exists(format!("{folder}/device")) || deep < 4 && below().any(|one| is_real(pc, &one, deep + 1))
}

/// A part of what `firewall-cmd --list-all-zones` says.
struct Zone<'a> {
    name: &'a str,
    text: &'a str,
}

fn zones(all: &str) -> Vec<Zone<'_>> {
    all.split("\n\n").filter_map(|text| Some(Zone { name: text.trim().lines().next()?.split_whitespace().next()?, text })).collect()
}

impl Zone<'_> {
    fn value(&self, key: &str) -> &str {
        self.text.lines().find_map(|line| line.trim_start().strip_prefix(key)).unwrap_or_default().trim()
    }

    /// A real network card that is in it, or something that has one behind it, such as the bridge for virtual machines, a bond or a VLAN.
    fn card(&self, pc: &Pc) -> Option<&str> {
        self.value("interfaces:").split_whitespace().find(|card| is_real(pc, card, 0))
    }

    /// More than a few ports at once.
    fn wide(&self) -> Vec<&str> {
        let is_wide = |port: &&str| {
            let ends = port.split('/').next().and_then(|range| range.split_once('-'));
            ends.and_then(|(from, to)| Some(to.parse::<u32>().ok()?.saturating_sub(from.parse().ok()?))).is_some_and(|many| many > 1000)
        };
        self.value("ports:").split_whitespace().filter(is_wide).collect()
    }
}

fn firewalld(pc: &Pc) -> Report {
    let ask = |what: &str| {
        let (code, out) = pc.run_for(10.0, ["firewall-cmd", what]);
        if code == 0 { out } else { String::new() }
    };
    let (zone, rules) = (ask("--get-default-zone"), ask("--list-all"));
    if rules.is_empty() {
        return Report::unknown(tr!("Firewall"), tr!("On (firewalld), but its rules can't be read without a password"));
    }
    let details = rules.clone();
    let all = ask("--list-all-zones");
    let mut open = open_zones(pc, &zone, &all);
    // the usual one is known in any case
    if open.is_empty() && zones(&rules).iter().any(|one| one.value("target:") == "ACCEPT") {
        open.push(zone.clone());
    }
    if !open.is_empty() {
        let summary = tr!("On, but everything may come in: that is how the zone {names} is set", names = open.join(", "));
        let more = tr!(
            "\n\nThat zone is meant for networks in which you trust every device. For another one:\n  sudo firewall-cmd --set-default-zone=public"
        );
        return Report::new(tr!("Firewall"), Mark::Warn, summary).details(details + &more);
    }
    let usual = Zone { name: &zone, text: &rules };
    let wide = usual.wide();
    if !wide.is_empty() {
        let summary = tr!("On, but the \"{zone}\" zone lets other computers on your network reach ports {names}", zone, names = wide.join(", "));
        let more =
            tr!("\n\nThis is Fedora's normal setting for a desktop, so that sharing and games work. For a stricter one:\n  sudo firewall-cmd \
             --set-default-zone=public");
        return Report::new(tr!("Firewall"), Mark::Info, summary).details(details + &more);
    }
    if open.is_empty() && all.is_empty() {
        return Report::unknown(tr!("Firewall"), tr!("On (firewalld), but it didn't say what its zones let in"));
    }
    // such as a Wi-Fi network that was put into another zone
    for (other, card) in zones(&all).iter().filter(|other| other.name != zone).filter_map(|other| Some((other, other.card(pc)?))) {
        let ports = other.wide();
        if !ports.is_empty() {
            let summary = tr!(
                "On, but the \"{zone}\" zone lets other computers on your network reach ports {names}",
                zone = other.name,
                names = ports.join(", ")
            );
            let more = tr!(
                "The network card {card} is in it. For a stricter zone:\n  sudo firewall-cmd --permanent --zone=public --change-interface={card}",
                card
            );
            return Report::new(tr!("Firewall"), Mark::Info, summary).details(format!("{}\n\n{more}", other.text.trim()));
        }
    }
    let summary = if zone.is_empty() { tr!("On (firewalld)") } else { tr!("On (firewalld, zone {zone})", zone) };
    Report::new(tr!("Firewall"), Mark::Ok, summary).details(details)
}

/// The page with what they blocked is only there on a PC that has one of them.
pub fn check_protection(pc: &Pc) -> Report {
    let report = protection(pc);
    if confine::state(pc).is_some() { report.go(confine::PART) } else { report }
}

fn protection(pc: &Pc) -> Report {
    let title = tr!("Program restrictions");
    let enforce = "/sys/fs/selinux/enforce";
    if pc.exists(enforce) {
        return match &pc.word(enforce)[..] {
            "1" => Report::new(title, Mark::Ok, tr!("On (SELinux is enforcing)")),
            "0" => Report::new(title, Mark::Warn, tr!("SELinux only logs problems and doesn't block them")).fix(Some(confine::turn_on())),
            _ => unread(title, enforce),
        };
    }
    let armor = "/sys/module/apparmor/parameters/enabled";
    if pc.exists(armor) {
        match &pc.word(armor)[..] {
            // without its service, no program has rules
            "Y" => {
                return match active(pc, "apparmor.service") {
                    Err(NoAnswer) if has_systemd(pc) => no_answer(title),
                    Ok(false) if has_systemd(pc) => {
                        let details = tr!("To turn it on:\n  sudo systemctl enable --now apparmor");
                        Report::new(title, Mark::Info, tr!("AppArmor is there, but its service is off, so no program is limited")).details(details)
                    }
                    _ => Report::new(title, Mark::Ok, tr!("On (AppArmor)")),
                };
            }
            "" => return unread(title, armor),
            _ => {}
        }
    }
    let details = tr!("They limit what a hacked program can do. Some distros, such as Arch, leave them out on purpose.");
    Report::new(title, Mark::Info, tr!("SELinux and AppArmor are off")).details(details)
}

const SSH_FOLDERS: [&str; 4] = ["/usr/sbin", "/usr/bin", "/usr/local/sbin", "/run/current-system/sw/bin"];

/// None when no SSH server runs and none is installed.
pub fn check_ssh(pc: &Pc) -> Option<Report> {
    let title = tr!("Remote sign-in (SSH)");
    let servers = ["sshd", "dropbear"];
    let here = SSH_FOLDERS.iter().any(|folder| servers.iter().any(|name| pc.exists(format!("{folder}/{name}"))));
    let on = tr!("On: other computers can try to sign in to this PC");
    if !has_systemd(pc) {
        if running(pc, &servers, true) {
            return Some(Report::new(title, Mark::Warn, on).details(tr!("If you don't use it, turn the sshd service off.")));
        }
        return here.then(|| Report::new(title, Mark::Ok, tr!("No SSH server is running")));
    }
    let mut units = vec![];
    for unit in ["sshd.service", "ssh.service", "dropbear.service", "sshd.socket", "ssh.socket", "dropbear.socket"] {
        match active(pc, unit) {
            Ok(true) => units.push(unit),
            Ok(false) => {}
            Err(NoAnswer) => return Some(no_answer(title)),
        }
    }
    if units.is_empty() {
        return here.then(|| Report::new(title, Mark::Ok, tr!("Off")));
    }
    let details = tr!(
        "If you don't use it, turn it off:\n  sudo systemctl disable --now {names}\nIf you do use it, sign in with keys and turn passwords off \
         (PasswordAuthentication no in /etc/ssh/sshd_config).",
        names = units.join(" ")
    );
    Some(Report { fix: Some(repairs::ssh()), ..Report::new(title, Mark::Warn, on).details(details) })
}

// ---------- security updates -----------------------------------------------------

/// Has apt a source of its own for security updates? Kali, Debian testing and unstable have none.
fn security_source(pc: &Pc) -> bool {
    let lists = pc.list("/var/lib/apt/lists");
    lists.iter().any(|f| ["-security_InRelease", "-security_Release"].iter().any(|end| f.as_os_str().as_encoded_bytes().ends_with(end.as_bytes())))
}

/// None where security updates aren't marked, so that "none" would mean nothing.
pub fn check_updates(pc: &Pc, system: &System) -> Option<Report> {
    let title = tr!("Security updates");
    let release = os_release(pc);
    let rawhide = release.get("REDHAT_BUGZILLA_PRODUCT_VERSION").is_some_and(|version| version == "rawhide");
    if rawhide || matches!(release.get("ID").map(String::as_str), Some("opensuse-tumbleweed" | "opensuse-slowroll" | "centos")) {
        return None;
    }
    // a source didn't answer, so its updates aren't among them
    let mut lacks = false;
    // the names, and when the system looked for updates
    let (found, at) = match system.pm {
        Pm::Dnf => {
            let said = ask_dnf(pc, &["--security"]);
            lacks = said.as_ref().is_some_and(|said| said.lacks);
            (said.map(|said| said.names), None)
        }
        Pm::Apt => {
            let Some(at) = preview::looked(pc) else { return Some(Report::unknown(title, preview::never())) };
            if !security_source(pc) {
                return None;
            }
            let (code, out) = pc.run_for(120.0, ["apt", "list", "--upgradable", "-a"]);
            ((code == 0).then(|| preview::apt_security(&out)), Some(at))
        }
        Pm::Zypper => {
            let ask = ["zypper", "--non-interactive", "--no-refresh", "list-patches", "--category", "security"];
            let (code, out) = pc.run_for(180.0, ask);
            let patch = |line: &str| {
                let cells: Vec<&str> = line.split('|').collect();
                (cells.len() > 4 && cells[2].contains("security")).then(|| cells[1].trim().to_string())
            };
            lacks = code == ZYPPER_SKIPPED;
            ((code == 0 || lacks).then(|| out.lines().filter_map(patch).collect()), preview::zypper_looked(pc))
        }
        Pm::Pacman | Pm::None => return None,
    };
    let Some(found) = found else {
        let why = if system.pm == Pm::Zypper { tools::silence(pc, system.pm).0 } else { tr!("Couldn't look for them. Is the PC online?") };
        return Some(Report::unknown(title, why));
    };
    // the update step leaves these alone
    let comes: Option<Vec<String>> =
        (system.pm == Pm::Apt && !found.is_empty()).then(|| packages::pending_updates(pc, Pm::Apt)).flatten().map(|all| all.names);
    // "wine32:i386 9.0" is wine32 in the list of apt
    let is_held = |name: &String| comes.as_ref().is_some_and(|all| !all.iter().any(|one| one.split([' ', ':']).next() == Some(name)));
    let (held, found): (Vec<String>, Vec<String>) = found.into_iter().partition(is_held);
    if found.is_empty() && !held.is_empty() {
        let summary = trn!("{n} is held back", "{n} are held back", held.len());
        let why = tr!(
            "The step \"Install system updates\" leaves them as they are: they are held, or they need other packages to go. \"apt-mark showhold\" lists those that somebody has held."
        );
        return Some(Report::new(title, Mark::Warn, summary).details(format!("{}\n\n{why}", held.join("\n"))));
    }
    if !found.is_empty() {
        let summary = tr!("{n} waiting: tick \"Install system updates\" on the Check-up page", n = found.len());
        let mut lines = found;
        if !held.is_empty() {
            lines.push(tr!("Held back, so the step leaves it as it is: {names}", names = held.join(", ")));
        }
        return Some(Report::new(title, Mark::Warn, summary).details(lines.join("\n")));
    }
    if let Some(over) = support::over(pc) {
        return Some(Report::new(title, Mark::Fail, over));
    }
    Some(match at {
        _ if lacks => Report::unknown(title, preview::some_sources()),
        Some(at) if preview::is_stale(pc, at) => {
            let summary = tr!("Not known: the system last looked for updates {when}", when = preview::when(pc, at));
            Report::unknown(title, summary).details(tr!("The step \"Install system updates\" on the Check-up page looks for them."))
        }
        Some(_) => Report::new(title, Mark::Ok, tr!("None waiting") + &tr!(" as of the last time the system looked")),
        None => Report::new(title, Mark::Ok, tr!("None waiting")),
    })
}

// ---------- the disk and the start of the PC ---------------------------------------

/// Is the disk that holds this folder encrypted, or the folder itself? None when that can't be told.
fn encrypted(pc: &Pc, folder: &Path, flags: i32) -> Option<bool> {
    let out = pc.run(["findmnt".as_ref(), "-no".as_ref(), "FSTYPE,SOURCE".as_ref(), "-T".as_ref(), folder.as_os_str()]).1;
    let (kind, source) = out.split_once(' ').unwrap_or((&out, ""));
    if kind == "ecryptfs" || flags & files::ENCRYPTED != 0 {
        return Some(true);
    }
    // "/dev/sda2[/home]" is a part of a btrfs disk
    let source = source.trim();
    let source = source.strip_suffix(']').and_then(|start| start.split_once('[')).map_or(source, |(disk, _)| disk);
    if !source.starts_with("/dev/") {
        return None;
    }
    let (code, out) = pc.run(["lsblk", "-s", "-no", "TYPE", source]);
    (code == 0 && !out.is_empty()).then(|| out.split_whitespace().any(|kind| kind == "crypt"))
}

/// Often only one of the two is encrypted: the system, or the disk with the home folders.
pub fn check_encryption(pc: &Pc) -> Option<Report> {
    let home = files::real_path(&pc.home);
    encryption(encrypted(pc, Path::new("/"), files::file_flags(&pc.root)), encrypted(pc, &home, files::file_flags(&home)))
}

fn encryption(system: Option<bool>, mine: Option<bool>) -> Option<Report> {
    let title = tr!("Disk encryption");
    if mine? {
        let summary = if system == Some(false) { tr!("On for your files, off for the system itself") } else { tr!("On") };
        return Some(Report::new(title, Mark::Ok, summary));
    }
    let summary = if system == Some(true) {
        tr!("Off for your files: someone who takes the PC or its disk can read your files")
    } else {
        tr!("Off: someone who takes the PC or its disk can read your files")
    };
    Some(Report::new(title, Mark::Info, summary).details(tr!(
        "This matters most for a laptop. It is normally chosen when you install the system, and is hard to add later without a full backup."
    )))
}

pub fn check_secure_boot(pc: &Pc, system: &System) -> Option<Report> {
    let title = tr!("Secure Boot");
    if drivers::secure_boot_file(pc)? {
        return Some(Report::new(title, Mark::Ok, tr!("On")));
    }
    let note = if system.has_nvidia { tr!(" Your NVIDIA driver must be signed first, or it stops loading.") } else { String::new() };
    let details = tr!("Common on self-built PCs. You turn it on in the BIOS settings.") + &note;
    Some(Report::new(title, Mark::Info, tr!("Off: the PC doesn't check that its boot files are genuine")).details(details))
}

// ---------- open ports ---------------------------------------------------------

pub fn check_ports(pc: &Pc) -> Report {
    let title = tr!("Open ports");
    let (code, out) = pc.run_for(10.0, ["ss", "-Htulnp"]);
    match code {
        0 => {}
        MISSING => return Report::unknown(title, tr!("Not checked: the program \"ss\" is missing")),
        _ => return Report::unknown(title, tr!("This check didn't work here: {e}", e = "ss -Htulnp")),
    }
    let (outside, local) = listening(&out);
    odd::note(pc, &["SECURITY CHECK"], &["ss", "-Htulnp"], &out, out.is_empty() || !(outside.is_empty() && local.is_empty()));
    let mut lines = vec![tr!("Listening for other computers (your firewall may still block them):")];
    let rows = |all: &[String]| {
        if all.is_empty() { vec![format!("  {}", tr!("None"))] } else { all.iter().map(|p| format!("  {p}")).collect() }
    };
    lines.extend(rows(&outside));
    lines.extend([String::new(), tr!("Only reachable from this PC:")]);
    lines.extend(rows(&local));
    if outside.is_empty() {
        return Report::new(title, Mark::Ok, tr!("Nothing listens for other computers")).details(lines.join("\n"));
    }
    let nameless = tr!("(a system service)");
    let programs: BTreeSet<&str> = outside.iter().filter_map(|p| p.split_once("  ")).map(|(_, program)| program).collect();
    let names: Vec<&str> = programs.iter().copied().filter(|name| *name != nameless).collect();
    let mut summary = tr!("{n} listening for other computers", n = outside.len());
    if !names.is_empty() {
        summary += &tr!(", from {names}", names = names[..names.len().min(4)].join(", "));
    }
    if names.len() < programs.len() {
        summary += &tr!(" and system services");
    }
    Report::new(title, Mark::Info, summary).details(lines.join("\n"))
}

/// Splits the lines of `ss -Htulnp` into those that other computers could reach, and those that only this PC can.
pub fn listening(output: &str) -> (Vec<String>, Vec<String>) {
    static PROGRAM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\("([^"]+)""#).expect("a pattern"));
    let (mut outside, mut local) = (vec![], vec![]);
    for line in output.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        let [proto, _, _, _, address, _, ..] = words[..] else { continue };
        let (host, port) = address.rsplit_once(':').unwrap_or(("", address));
        let program = PROGRAM.captures(line).map_or_else(|| tr!("(a system service)"), |m| printable(&m[1], 60));
        let text = tr!("{proto} port {port}  {m}", proto, port, m = program);
        let mine = ["127.", "[::1]", "[::ffff:127.", "::1"].iter().any(|start| host.starts_with(start));
        let list = if mine { &mut local } else { &mut outside };
        if !list.contains(&text) {
            list.push(text);
        }
    }
    (outside, local)
}

// ---------- private files --------------------------------------------------------

const PRIVATE: [&str; 9] =
    [".ssh", ".gnupg", ".netrc", ".git-credentials", ".aws/credentials", ".config/gh/hosts.yml", ".docker/config.json", ".kube/config", ".pgpass"];
const WALLETS: [(&str, &str); 2] = [(".local/share/keyrings", "keyring"), (".local/share/kwalletd", "kwl")];

/// A private file that other accounts can open.
#[derive(Debug, Clone, PartialEq)]
pub struct Loose {
    pub path: PathBuf,
    pub mode: u32,
    /// What it should be.
    pub want: u32,
}

/// own: a group that nobody else is in, so that its rights are no danger.
fn loose(path: &Path, own: Option<u32>) -> Option<Loose> {
    let m = path.symlink_metadata().ok().filter(|m| !m.is_symlink())?;
    let mode = m.permissions().mode() & 0o777;
    (mode & for_others(&m, own) != 0).then(|| Loose { path: path.into(), mode, want: if m.is_dir() { 0o700 } else { 0o600 } })
}

/// The bits of the rights that somebody else gets.
fn for_others(m: &Metadata, own: Option<u32>) -> u32 {
    if own == Some(m.gid()) { 0o007 } else { 0o077 }
}

/// The user's main group, if nobody else is in it. Most distros make one for each account.
fn own_group(pc: &Pc) -> Option<u32> {
    let rows = |file: &str| pc.read(file).unwrap_or_default().lines().map(|l| l.split(':').map(String::from).collect::<Vec<_>>()).collect::<Vec<_>>();
    let people = rows("/etc/passwd");
    let me = people.iter().find(|row| row.get(2).is_some_and(|uid| *uid == pc.uid.to_string()))?;
    let gid = me.get(3)?;
    let shared = people.iter().any(|row| row.get(3) == Some(gid) && row[0] != me[0]);
    let groups = rows("/etc/group");
    let group = groups.iter().find(|row| row.get(2) == Some(gid))?;
    let others = group.get(3).is_some_and(|members| members.split(',').any(|name| !name.is_empty() && name != me[0]));
    gid.parse().ok().filter(|_| !shared && !others)
}

/// Can somebody else get to this file through all the folders between it and the home folder?
fn within_reach(home: &Path, path: &Path, own: Option<u32>) -> bool {
    let folders = path.ancestors().skip(1).take_while(|folder| folder.starts_with(home));
    folders.into_iter().all(|folder| folder.metadata().is_ok_and(|m| m.permissions().mode() & for_others(&m, own) & 0o011 != 0))
}

fn is_key(path: &Path) -> bool {
    // reading a pipe or socket would wait for ever
    let mut start = vec![];
    path.is_file() && File::open(path).and_then(|f| f.take(100).read_to_end(&mut start)).is_ok() && start.windows(11).any(|w| w == b"PRIVATE KEY")
}

pub fn loose_files(pc: &Pc) -> Vec<Loose> {
    let mut found = vec![];
    let own = own_group(pc);
    let open = |path: PathBuf| loose(&path, own).filter(|l| within_reach(&pc.home, &l.path, own));
    found.extend(PRIVATE.iter().filter_map(|name| open(pc.home.join(name))));
    for (folder, end) in WALLETS {
        let wallets = in_folder(&pc.home.join(folder)).into_iter().filter(|p| p.extension() == Some(OsStr::new(end)));
        found.extend(wallets.filter_map(open));
    }
    // but ssh refuses to use a private key that isn't closed itself
    found.extend(in_folder(&pc.home.join(".ssh")).iter().filter(|p| is_key(p)).filter_map(|p| loose(p, None)));
    found
}

pub fn check_files(pc: &Pc) -> Report {
    let title = tr!("Private files");
    let Ok(home) = pc.home.metadata() else { return unread(title, &pc.home.to_string_lossy()) };
    let (open, loose) = (home.permissions().mode() & 0o002 != 0, loose_files(pc));
    let word = |path: &Path| quoted(&path.to_string_lossy());
    let (mut lines, mut problems) = (vec![], vec![]);
    if open {
        problems.push(tr!("your home folder can be changed by every account"));
        lines.push(tr!("Your home folder can be changed by every account. To fix it:"));
        lines.extend([tr!("  chmod o-w {home}", home = word(&pc.home)), String::new()]);
    }
    if !loose.is_empty() {
        problems.push(trn!(
            "{n} private file or folder readable by other accounts",
            "{n} private files or folders readable by other accounts",
            loose.len()
        ));
        lines.push(tr!("To close them to other accounts:"));
        let row = |l: &Loose| tr!("  chmod {want} {p}    (now {mode:o})", want = format!("{:o}", l.want), p = word(&l.path), mode = l.mode);
        lines.extend(loose.iter().map(row));
    }
    if problems.is_empty() {
        return Report::new(title, Mark::Ok, tr!("Keys and password files are closed to other accounts"));
    }
    let text = problems.join("; ");
    let mut letters = text.chars();
    let summary: String = letters.next().into_iter().flat_map(char::to_uppercase).chain(letters).collect();
    let paths = open.then(|| pc.home.clone()).into_iter().chain(loose.into_iter().map(|l| l.path)).collect();
    Report { fix: Some(repairs::files(pc, paths)), ..Report::new(title, Mark::Warn, summary).details(lines.join("\n")) }
}

// ---------- what starts by itself --------------------------------------------------

fn gone() -> String {
    tr!(" (this program doesn't exist)")
}

/// Only the program's own path. Arguments and settings before it (TOKEN=x program) may hold secrets.
pub fn program_of(command: &str) -> String {
    let command = command.strip_suffix(&gone()).unwrap_or(command).trim_matches(['-', '@', '+', '!', ':', ' ']);
    let words = apps::words_of(command).unwrap_or_else(|| command.split_whitespace().map(String::from).collect());
    words.into_iter().find(|w| !w.contains('=') && w != "env" && w != "/usr/bin/env" && !w.starts_with('-')).unwrap_or_default()
}

/// Something that starts with the user's session.
#[derive(Debug, Clone, PartialEq)]
pub struct StartupItem {
    pub name: String,
    /// Can hold passwords.
    pub command: String,
    /// It starts from a folder for temporary files.
    pub odd: bool,
}

/// Does something start in a folder for temporary files? Where a program reads and writes says nothing about itself.
fn is_odd(command: &str) -> bool {
    static ONLY_FILES: LazyLock<Regex> = LazyLock::new(|| {
        let what = "(?:log|out|output|pid|tmp|temp|cache)(?:s|file|dir|path)?";
        Regex::new(&format!(r"[0-9]*[<>]+&?\s*\S+|\s--(?:[a-z0-9]+[-_])*{what}(?:[-_][a-z0-9]+)*[\s=]+\S+")).expect("a pattern")
    });
    static TEMP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(^|[\s"'=])(/tmp|/var/tmp|/dev/shm)/"#).expect("a pattern"));
    TEMP.is_match(&ONLY_FILES.replace_all(command, " "))
}

/// What stands behind such a key and its "=", in the first line that has it.
fn value<'a>(text: &'a str, wanted: &str) -> Option<&'a str> {
    text.lines().filter_map(|line| line.split_once('=')).find(|(key, _)| key.trim() == wanted).map(|(_, value)| value.trim())
}

/// The line without its first words. When there are no more, the last one is left.
fn without_words(line: &str, words: usize) -> &str {
    let mut rest = line.trim_start();
    for _ in 0..words {
        match rest.split_once(char::is_whitespace).map(|(_, more)| more.trim_start()).filter(|more| !more.is_empty()) {
            Some(more) => rest = more,
            None => break,
        }
    }
    rest
}

pub fn startup_items(pc: &Pc) -> Vec<StartupItem> {
    let mut items = vec![];
    let mut add = |name: String, command: &str| {
        let program = program_of(command);
        let missing = program.starts_with('/') && !pc.exists(&program);
        items.push(StartupItem { name, command: command.to_string() + &if missing { gone() } else { String::new() }, odd: is_odd(command) });
    };
    let text = |file: &Path| fs::read(file).ok().map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    let name = |file: &Path| file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    for file in in_folder(&pc.config_home().join("autostart")) {
        let (name, Some(text)) = (name(&file), text(&file)) else { continue };
        let Some(name) = name.strip_suffix(".desktop") else { continue };
        // the same reader as on the page with the startup items: only the first part of the file counts
        let said = startup::values(text.as_bytes());
        if !startup::is_off(pc, &said) {
            add(name.into(), said.get("Exec").map(String::as_str).unwrap_or_default());
        }
    }
    let units = [pc.config_home(), pc.data_home()].map(|folder| folder.join("systemd/user"));
    let unit_text = |unit: &str| {
        let of = |unit: &str| units.iter().find_map(|folder| text(&folder.join(unit)));
        // "sync@alex.service" is made from "sync@.service"
        let from = || of(&format!("{}@.{}", unit.split_once('@')?.0, unit.rsplit_once('.')?.1));
        of(unit).or_else(from)
    };
    let starts = |f: &PathBuf| f.extension().is_some_and(|end| ["wants", "requires", "upholds"].iter().any(|word| end == *word));
    let wanted = units.iter().flat_map(|folder| in_folder(folder)).filter(starts);
    for unit in wanted.flat_map(|f| in_folder(&f)).map(|f| name(&f)).collect::<BTreeSet<_>>() {
        let Some(mut said) = unit_text(&unit) else { continue }; // a unit that a package installed
        if let Some(start) = [".timer", ".socket", ".path"].iter().find_map(|end| unit.strip_suffix(end)) {
            // says when. What it starts is in the service that goes with it
            let service = ["Unit", "Service"].iter().find_map(|key| value(&said, key)).filter(|s| !s.is_empty() && !s.contains(char::is_whitespace));
            // a socket can have one for each connection
            let more = service.map_or_else(|| unit_text(&format!("{start}.service")).or_else(|| unit_text(&format!("{start}@.service"))), &unit_text);
            let Some(more) = more else { continue };
            said = more;
        }
        if let Some(command) = value(&said, "ExecStart") {
            add(unit, command);
        }
    }
    for line in pc.run_for(10.0, ["crontab", "-l"]).1.lines().map(str::trim) {
        let setting = line.split_once('=').is_some_and(|(name, _)| {
            let name = name.trim_end();
            !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')
        });
        if !line.is_empty() && !line.starts_with('#') && !setting {
            add(tr!("scheduled with cron"), without_words(line, if line.starts_with('@') { 1 } else { 5 }));
        }
    }
    items
}

pub fn check_startup(pc: &Pc) -> Report {
    let (title, items) = (tr!("Starts by itself"), startup_items(pc));
    if items.is_empty() {
        return Report::new(title, Mark::Ok, tr!("Nothing you or an app added"));
    }
    // an app chooses its own name and command. Nothing in them may hide a part or turn the text round
    let name = |item: &StartupItem| printable(&item.name, 200);
    let list = |command: &dyn Fn(&StartupItem) -> String| {
        items.iter().map(|item| format!("{}\n    {}", name(item), printable(&command(item), 4000))).collect::<Vec<_>>().join("\n")
    };
    let odd: Vec<String> = items.iter().filter(|item| item.odd).map(name).collect();
    let (mark, summary) = if odd.is_empty() {
        (Mark::Info, trn!("{n} item. Check that you know it", "{n} items. Check that you know them all", items.len()))
    } else {
        let names = odd.join(", ");
        (Mark::Warn, tr!("{names} starts from a temporary folder, which is unusual. Check that you know it", names))
    };
    let mut report = Report::new(title, mark, summary).details(list(&|item| item.command.clone()));
    // commands can hold passwords: they are shown in the window, but the log gets the program only
    report.for_log = Some(list(&|item| program_of(&item.command)));
    report
}

// ---------- accounts -----------------------------------------------------------------

/// Everyone who has the rights of root. None: the accounts can't be read.
fn admins(pc: &Pc) -> Option<Vec<String>> {
    // also knows those that aren't in the file
    let (code, out) = pc.run_for(10.0, ["getent", "passwd"]);
    let table = if code == 0 && !out.is_empty() { out } else { pc.read("/etc/passwd")? };
    let admin = |line: &str| {
        let mut fields = line.split(':');
        let (name, uid) = (fields.next()?, fields.nth(1)?);
        (uid.parse() == Ok(0)).then(|| printable(name, 60))
    };
    Some(table.lines().filter_map(admin).collect())
}

/// The file that makes the PC sign in without a password.
fn automatic_sign_in(pc: &Pc) -> Option<String> {
    pattern!(SDDM, r"(?m)^\[Autologin\][^\[]*?^User[ \t]*=[ \t]*[^\s#]+");
    pattern!(GDM, r"(?m)^AutomaticLoginEnable[ \t]*=[ \t]*(?i:true|1)\b");
    pattern!(LIGHTDM, r"(?m)^autologin-user[ \t]*=[ \t]*[^\s#]+");
    pattern!(GREETD, r"(?m)^\[initial_session\]");
    pattern!(GETTY, r"(?m)^ExecStart=.*getty.*\s(--autologin|-a)\s");
    let gettys = pc.list("/etc/systemd/system").into_iter().map(|f| pc.shown(&f).to_string_lossy().into_owned());
    let gettys: Vec<String> = gettys.filter(|f| f.starts_with("/etc/systemd/system/getty@") && f.ends_with(".service.d")).collect();
    let gettys: Vec<&str> = gettys.iter().map(String::as_str).collect();
    // where each sign-in screen keeps it: files, and folders that end in ".d"
    let places: [(&Regex, &[&str]); 5] = [
        (&SDDM, &["/etc/sddm.conf", "/etc/sddm.conf.d", "/etc/plasmalogin.conf", "/etc/plasmalogin.conf.d"]),
        (&GDM, &["/etc/gdm/custom.conf", "/etc/gdm3/custom.conf", "/etc/gdm3/daemon.conf"]),
        (&LIGHTDM, &["/etc/lightdm/lightdm.conf", "/etc/lightdm/lightdm.conf.d"]),
        (&GREETD, &["/etc/greetd/config.toml"]),
        (&GETTY, &gettys),
    ];
    let files = |place: &str| {
        if !place.ends_with(".d") {
            return vec![pc.path(place)];
        }
        pc.list(place).into_iter().filter(|f| f.extension().is_some_and(|end| end == "conf")).collect()
    };
    let signs_in = |pattern: &Regex, file: &PathBuf| fs::read(file).is_ok_and(|text| pattern.is_match(&String::from_utf8_lossy(&text)));
    let found = places.iter().find_map(|(pattern, places)| places.iter().flat_map(|place| files(place)).find(|file| signs_in(pattern, file)));
    found.map(|file| pc.shown(&file).to_string_lossy().into_owned())
}

pub fn check_accounts(pc: &Pc, system: &System) -> Report {
    let title = tr!("Accounts and sign-in");
    let Some(admins) = admins(pc) else { return unread(title, "/etc/passwd") };
    let extra: Vec<String> = admins.into_iter().filter(|name| name != "root").collect();
    let mut lines = vec![];
    if let Some(auto) = automatic_sign_in(pc) {
        lines.push(tr!("The PC signs in without a password after a start ({auto}).", auto));
    }
    let lock = if system.is_kde() { fs::read(pc.config_home().join("kscreenlockerrc")).unwrap_or_default() } else { vec![] };
    if String::from_utf8_lossy(&lock).lines().any(|line| line.starts_with("Autolock=false")) {
        lines.push(tr!("The screen doesn't lock by itself (System Settings, Screen Locking)."));
    }
    if !extra.is_empty() {
        let problem = tr!("{names} has full admin rights like root", names = extra.join(", "));
        lines.insert(0, problem.clone());
        return Report::new(title, Mark::Warn, problem).details(lines.join("\n"));
    }
    if lines.is_empty() {
        return Report::new(title, Mark::Ok, tr!("No unexpected admin accounts, and no sign-in without a password was found"));
    }
    let short = |line: &String| line.split(" (").next().unwrap_or_default().trim_end_matches('.').to_string() + ".";
    Report::new(title, Mark::Info, lines.iter().map(short).collect::<Vec<_>>().join(" ")).details(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;
    use std::os::unix::fs::symlink;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, UNIX_EPOCH};

    fn system(pm: Pm) -> System {
        System { pm, ..System::default() }
    }

    /// A PC with systemd and these programs.
    fn with(programs: &[(&str, i32, &str)]) -> Home {
        let mut home = Home::new();
        home.pc = home.pc.clone().programs(programs);
        fs::create_dir_all(home.pc.path("/run/systemd/system")).unwrap();
        home
    }

    // ---- the firewall ----

    /// On Arch, installing ufw and "ufw enable" is not enough: without its service it is gone after a restart.
    #[test]
    fn ufw_that_is_set_up_but_not_running() {
        let ufw = |home: &Home| drop(home.pc.put("/etc/ufw/ufw.conf", "ENABLED=yes\nLOGLEVEL=low\n"));
        let home = with(&[("ufw", 0, ""), ("systemctl is-active", 3, "inactive")]);
        ufw(&home);
        let r = check_firewall(&home.pc);
        assert_eq!((r.status, r.summary.contains("ufw"), &r.fix.unwrap().id[..]), (Mark::Warn, true, "firewall-on"));
        let home = with(&[("ufw", 0, ""), ("systemctl is-active", 3, "inactive"), ("systemctl is-active ufw.service", 0, "active")]);
        ufw(&home);
        assert_eq!(check_firewall(&home.pc).status, Mark::Ok);
        home.pc.put("/etc/default/ufw", "IPV6=yes\nDEFAULT_INPUT_POLICY=\"ACCEPT\"\n");
        let r = check_firewall(&home.pc);
        assert!(r.status == Mark::Warn && r.summary.contains("lets everything in"), "{r:?}");
        let mut home = Home::new(); // what else starts it can't be told
        ufw(&home);
        home.pc = home.pc.clone().programs(&[("ufw", 0, "")]);
        let r = check_firewall(&home.pc);
        assert!(r.unknown && r.summary.contains("ufw"), "{r:?}");
        // removed, and its settings are left over
        let home = with(&[("systemctl is-active", 3, "inactive"), ("systemctl is-active nftables.service", 0, "active")]);
        ufw(&home);
        assert!(check_firewall(&home.pc).summary.contains("nftables"));
    }

    #[test]
    fn zones_that_let_everything_in() {
        let look = |usual: &'static str, card: &str| {
            let zone = |name: &str, target: &str, cards: &str| format!("{name} (active)\n  target: {target}\n  interfaces: {cards}\n  ports: \n");
            let all = [zone("public", "default", ""), zone("trusted", "ACCEPT", card), zone("libvirt", "ACCEPT", "virbr0")].join("\n");
            let home = with(&[
                ("systemctl", 0, "active"),
                ("firewall-cmd --get-default-zone", 0, usual),
                ("firewall-cmd --list-all", 0, "public\n  target: default"),
                ("firewall-cmd --list-all-zones", 0, &all),
            ]);
            home.pc.put("/sys/class/net/eth0/device/vendor", "");
            home.pc.put("/sys/class/net/br0/lower_eth0/x", "");
            home.pc.put("/sys/class/net/bond0.7/lower_bond0/x", "");
            home.pc.put("/sys/class/net/bond0/lower_eth0/x", "");
            home.pc.put("/sys/class/net/virbr0/lower_tap0/x", "");
            check_firewall(&home.pc)
        };
        assert_eq!(look("public", "").status, Mark::Ok); // the one of virtual machines doesn't count
        for r in [look("trusted", ""), look("public", "eth0"), look("public", "br0"), look("public", "bond0.7")] {
            assert!(r.status == Mark::Warn && r.summary.contains("zone trusted"), "{r:?}");
        }
        // the list of all zones doesn't come
        let of = |target: &str| {
            let rules = format!("home\n  target: {target}\n  ports: ");
            let zone = ("firewall-cmd --get-default-zone", 0, "home");
            let said = [("systemctl", 0, "active"), zone, ("firewall-cmd --list-all", 0, &rules), ("firewall-cmd --list-all-zones", TOO_SLOW, "")];
            check_firewall(&with(&said).pc)
        };
        let r = of("ACCEPT");
        assert!(r.status == Mark::Warn && r.summary.contains("zone home"), "{r:?}");
        assert!(of("default").unknown);
    }

    /// The nftables service of Debian is on with a file that blocks nothing.
    #[test]
    fn rules_that_nobody_can_read() {
        let home = with(&[("systemctl is-active", 3, "inactive"), ("systemctl is-active nftables.service", 0, "active")]);
        home.pc.put("/etc/ufw/ufw.conf", "ENABLED=no\n");
        let r = check_firewall(&home.pc);
        assert_eq!((r.status, r.unknown, r.summary.contains("nftables")), (Mark::Info, true, true));
    }

    /// A typing mistake in its file: it is turned on, but no rule was loaded.
    #[test]
    fn rules_that_could_not_be_loaded() {
        let said = [
            ("systemctl is-active", 3, "inactive"),
            ("systemctl is-active nftables.service", 3, "failed"),
            ("systemctl is-enabled nftables.service", 0, "enabled"),
        ];
        let r = check_firewall(&with(&said).pc);
        assert_eq!((r.status, &r.summary[..]), (Mark::Warn, "nftables couldn't load its rules, so nothing may be blocked"));
        assert!(r.details.contains("journalctl -b -u nftables"));
        // another one can still be at work
        let more = [&said[..], &[("systemctl is-active iptables.service", 0, "active")]].concat();
        assert!(check_firewall(&with(&more).pc).summary.contains("\"iptables\" is on"));
        // the rules of iptables can be at work since they were turned on, and gone since they were turned off, while the service is as before
        for (service, enabled, words) in
            [("inactive", "enabled", "\"iptables\" is on"), ("active", "disabled", "\"iptables\" isn't on for the next start")]
        {
            let said = [
                ("systemctl is-active", 3, "inactive"),
                ("systemctl is-active iptables.service", 0, service),
                ("systemctl is-enabled", 1, "disabled"),
                ("systemctl is-enabled iptables.service", 0, enabled),
            ];
            let r = check_firewall(&with(&said).pc);
            assert!(r.unknown && r.summary.contains(words), "{}", r.summary);
        }
        let done = [said[0], said[2]];
        assert!(check_firewall(&with(&done).pc).unknown, "its work is done, and the service is over");
    }

    #[test]
    fn a_wide_zone_of_one_network_card() {
        let rules = "public (default)\n  target: default\n  ports: ";
        let all = format!(
            "{rules}\n\nFedoraWorkstation (active)\n  target: default\n  interfaces: wlan0\n  ports: 1025-65535/tcp\n\nhome\n  ports: 1-65535/tcp"
        );
        let home = with(&[
            ("systemctl", 0, "active"),
            ("firewall-cmd --get-default-zone", 0, "public"),
            ("firewall-cmd --list-all", 0, rules),
            ("firewall-cmd --list-all-zones", 0, &all),
        ]);
        assert_eq!(check_firewall(&home.pc).status, Mark::Ok); // that is no real card
        home.pc.put("/sys/class/net/wlan0/device/vendor", "");
        let r = check_firewall(&home.pc);
        assert!(r.status == Mark::Info && r.summary.contains("\"FedoraWorkstation\" zone lets"), "{r:?}");
        assert!(r.details.contains("--change-interface=wlan0") && !r.details.contains("home"), "{}", r.details);
    }

    #[test]
    fn no_firewall() {
        let home = with(&[("systemctl is-active", 3, "inactive"), ("ufw", 0, "")]);
        let r = check_firewall(&home.pc);
        assert_eq!((r.status, &r.summary[..]), (Mark::Warn, "No firewall service is running"));
        assert!(r.details.ends_with("sudo ufw enable") && r.fix.is_some());
        let r = check_firewall(&Home::new().pc);
        assert_eq!((r.status, r.summary.contains("doesn't use systemd")), (Mark::Info, true));
    }

    #[test]
    fn a_firewall_that_is_off_after_the_next_start() {
        let look = |enabled: &str, target: &str| {
            let rules = format!("home (default, active)\n  target: {target}\n  services: ssh");
            let said = [
                ("systemctl is-enabled", if enabled == "enabled" { 0 } else { 1 }, enabled),
                ("systemctl", 0, "active"),
                ("firewall-cmd --get-default-zone", 0, "home"),
                ("firewall-cmd --list-all", 0, &rules),
                ("firewall-cmd --list-all-zones", 0, &rules),
                ("firewall-cmd", 0, ""),
            ];
            check_firewall(&with(&said).pc)
        };
        assert_eq!(look("enabled", "default").status, Mark::Ok);
        let r = look("disabled", "default");
        assert_eq!((r.status, &r.summary[..]), (Mark::Warn, "firewalld is on, but it doesn't start with the PC"));
        assert_eq!(&r.fix.unwrap().id[..], "firewall-on");
        assert!(look("disabled", "ACCEPT").summary.contains("everything may come in"));
    }

    #[test]
    fn a_wide_zone() {
        let look = |ports: &str| {
            let rules = format!("FedoraWorkstation (default, active)\n  services: dhcpv6-client ssh\n  ports: {ports}\n  forward: yes");
            let zone = ("firewall-cmd --get-default-zone", 0, "FedoraWorkstation");
            let said = [("systemctl", 0, "active"), zone, ("firewall-cmd --list-all", 0, &rules), ("firewall-cmd --list-all-zones", 0, &rules)];
            check_firewall(&with(&said).pc)
        };
        let r = look("1025-65535/udp 1025-65535/tcp");
        assert_eq!((r.status, r.summary.contains("1025-65535/udp, 1025-65535/tcp")), (Mark::Info, true));
        for ports in ["8080/tcp", "", "9-/tcp 5-x/udp 8000-8010/tcp"] {
            let r = look(ports);
            assert_eq!((r.status, &r.summary[..]), (Mark::Ok, "On (firewalld, zone FedoraWorkstation)"));
        }
        let r = check_firewall(&with(&[("systemctl", 0, "active"), ("firewall-cmd", 252, "Authorization failed")]).pc);
        assert!(r.unknown && r.summary.contains("can't be read without a password"), "{r:?}");
    }

    #[test]
    fn no_answer_is_no_answer() {
        for code in [TOO_SLOW, 1] {
            // too slow, or "Failed to connect to bus"
            let home = with(&[("systemctl", code, "")]);
            home.pc.put("/usr/sbin/sshd", "");
            for r in [check_firewall(&home.pc), check_ssh(&home.pc).unwrap()] {
                assert_eq!((r.status, &r.summary[..]), (Mark::Info, "Not checked: systemd didn't answer"), "{}", r.title);
            }
        }
    }

    // ---- SSH ----

    #[test]
    fn signing_in_from_outside() {
        let off = ("systemctl is-active", 3, "inactive");
        assert!(check_ssh(&with(&[off]).pc).is_none());
        let home = with(&[off]);
        home.pc.put("/usr/bin/dropbear", "");
        assert_eq!(check_ssh(&home.pc).unwrap().summary, "Off");
        let r = check_ssh(&with(&[off, ("systemctl is-active ssh.socket", 0, "active")]).pc).unwrap();
        assert_eq!((r.status, &r.fix.unwrap().id[..]), (Mark::Warn, "ssh-off"));
        assert!(r.details.contains("disable --now ssh.socket\n"));
    }

    #[test]
    fn signing_in_from_outside_without_systemd() {
        let home = Home::new();
        assert!(check_ssh(&home.pc).is_none());
        home.pc.put("/usr/sbin/sshd", "");
        assert_eq!(check_ssh(&home.pc).unwrap().summary, "No SSH server is running");
        home.process("sshd", &[], &[]);
        let r = check_ssh(&home.pc).unwrap();
        assert!(r.status == Mark::Warn && r.summary.starts_with("On"));
    }

    // ---- program restrictions, Secure Boot ----

    #[test]
    fn program_restrictions() {
        let home = Home::new();
        let look = || {
            let r = check_protection(&home.pc);
            (r.status, r.summary)
        };
        assert_eq!(look(), (Mark::Info, "SELinux and AppArmor are off".into()));
        let armor = home.pc.put("/sys/module/apparmor/parameters/enabled", "N\n");
        assert_eq!(look(), (Mark::Info, "SELinux and AppArmor are off".into()));
        fs::write(&armor, "Y\n").unwrap();
        assert_eq!(look(), (Mark::Ok, "On (AppArmor)".into()));
        let enforce = home.pc.put("/sys/fs/selinux/enforce", "1");
        assert_eq!(look(), (Mark::Ok, "On (SELinux is enforcing)".into()));
        fs::write(&enforce, "0").unwrap();
        assert_eq!(look(), (Mark::Warn, "SELinux only logs problems and doesn't block them".into()));
        fs::write(&enforce, "").unwrap(); // nothing is claimed about it
        assert_eq!(look(), (Mark::Info, "Not checked: /sys/fs/selinux/enforce couldn't be read".into()));
    }

    #[test]
    fn a_service_that_nobody_answers_for() {
        let with_state = |code: i32, state: &'static str| {
            let home = with(&[("systemctl is-active", code, state)]);
            home.pc.put("/sys/module/apparmor/parameters/enabled", "Y\n");
            let r = check_protection(&home.pc);
            (r.status, r.unknown)
        };
        assert_eq!([with_state(0, "active"), with_state(3, "inactive")], [(Mark::Ok, false), (Mark::Info, false)]);
        assert_eq!([with_state(1, ""), with_state(TOO_SLOW, "")], [(Mark::Info, true); 2]);
        // the same for a firewall that is over once it has loaded its rules
        let said = [("systemctl is-active", 3, "inactive"), ("systemctl is-enabled", TOO_SLOW, "")];
        let r = check_firewall(&with(&said).pc);
        assert!(r.unknown && r.summary.contains("systemd didn't answer"), "{r:?}");
    }

    #[test]
    fn secure_boot() {
        let home = Home::new();
        let nvidia = System { has_nvidia: true, ..System::default() };
        assert!(check_secure_boot(&home.pc, &nvidia).is_none());
        let file = home.pc.put("/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca", [6, 0, 0, 0, 1]);
        assert_eq!(check_secure_boot(&home.pc, &nvidia).unwrap().status, Mark::Ok);
        fs::write(&file, [6, 0, 0, 0, 0]).unwrap();
        let r = check_secure_boot(&home.pc, &nvidia).unwrap();
        assert!(r.status == Mark::Info && r.details.contains("must be signed first"));
        assert!(!check_secure_boot(&home.pc, &System::default()).unwrap().details.contains("NVIDIA"));
        fs::write(&file, "").unwrap();
        assert!(check_secure_boot(&home.pc, &nvidia).is_none());
    }

    // ---- security updates ----

    /// An apt that has these sources, and looked for updates so many days ago.
    fn apt(suites: &[&str], days: u64, list: &str) -> (Home, Arc<Mutex<Vec<String>>>) {
        let (mut home, asked) = (Home::new(), Arc::new(Mutex::new(vec![])));
        let (hears, list) = (asked.clone(), format!("Listing...\n{list}"));
        home.pc = home.pc.clone().at(crate::text::now()).answers(move |cmd| {
            hears.lock().unwrap().push(cmd.join(" "));
            (cmd[0] == "apt").then(|| (0, list.clone()))
        });
        home.pc.put("/etc/os-release", "ID=ubuntu\n");
        let time = UNIX_EPOCH + Duration::from_secs(home.pc.now() as u64 - days * 86400);
        let lists = home.pc.path("/var/lib/apt/lists");
        fs::create_dir_all(&lists).unwrap();
        for suite in suites {
            home.pc.put(&format!("/var/lib/apt/lists/archive.example.org_dists_{suite}_InRelease"), "");
        }
        File::open(lists).unwrap().set_modified(time).unwrap();
        (home, asked)
    }

    #[test]
    fn never_looked_for_updates() {
        let r = check_updates(&apt(&[], 0, "").0.pc, &system(Pm::Apt)).unwrap();
        assert_eq!((r.status, r.summary), (Mark::Info, preview::never()));
    }

    /// Kali, Debian testing and unstable: nothing is marked there, so "none" would mean nothing.
    #[test]
    fn no_source_for_security_updates() {
        let row = "openssl/kali-rolling 3.5.4-1 amd64 [upgradable from: 3.5.1-1]";
        assert!(check_updates(&apt(&["kali-rolling"], 0, row).0.pc, &system(Pm::Apt)).is_none());
        let r = check_updates(&apt(&["kali-rolling", "noble-security"], 0, row).0.pc, &system(Pm::Apt)).unwrap();
        assert_eq!((r.status, &r.summary[..]), (Mark::Ok, "None waiting as of the last time the system looked"));
    }

    #[test]
    fn only_the_source_counts() {
        let rows = "libapache2-mod-security2/noble-updates 2.9.7-1 amd64 [upgradable from: 2.9.6-1]\n\
                    x/noble-security 1.0-security2 amd64 [upgradable from: 1]\nopenssl/noble-updates,noble-security 3 amd64 [upgradable from: 2]";
        let r = check_updates(&apt(&["noble", "noble-security"], 0, rows).0.pc, &system(Pm::Apt)).unwrap();
        assert_eq!((r.status, &r.details[..]), (Mark::Warn, "x\nopenssl"));
    }

    /// apt names only the source of the newest version. The older one with the fix is in the list of all versions.
    #[test]
    fn a_normal_update_that_covers_a_security_fix() {
        let rows = "demo/noble-updates 1.2 amd64 [upgradable from: 1.0]\ndemo/noble-security 1.1 amd64\n\
                    demo/noble,now 1.0 amd64 [installed,upgradable to: 1.2]\n\nold/noble-updates 3 amd64 [upgradable from: 2]\n\
                    old/noble-security,now 2 amd64 [installed,upgradable to: 3]\nold/noble-security 1 amd64\n\n\
                    plain/noble-updates 2 amd64 [upgradable from: 1]\nplain/noble,now 1 amd64 [installed,upgradable to: 2]\n";
        let (home, asked) = apt(&["noble", "noble-security"], 0, rows);
        let r = check_updates(&home.pc, &system(Pm::Apt)).unwrap();
        assert_eq!((r.status, &r.details[..]), (Mark::Warn, "demo"));
        assert!(asked.lock().unwrap().contains(&"apt list --upgradable -a".to_string()));
    }

    #[test]
    fn an_old_look_for_updates() {
        let r = check_updates(&apt(&["noble-security"], 40, "").0.pc, &system(Pm::Apt)).unwrap();
        assert_eq!((r.status, r.summary.contains("40 days ago")), (Mark::Info, true), "{}", r.summary);
    }

    /// Nobody makes updates for it any more, so that none wait is no good news.
    #[test]
    fn a_system_whose_support_is_over() {
        let home = with(&[("dnf", 0, "")]);
        home.pc.put("/etc/os-release", "ID=fedora\nSUPPORT_END=2025-05-13\n");
        let r = check_updates(&home.pc.clone().at(1_790_000_000.0), &system(Pm::Dnf)).unwrap();
        assert_eq!((r.status, &r.summary[..]), (Mark::Fail, "This version of the system gets no security updates any more, since 2025-05-13"));
        let r = check_updates(&home.pc.clone().at(1_700_000_000.0), &system(Pm::Dnf)).unwrap();
        assert_eq!((r.status, &r.summary[..]), (Mark::Ok, "None waiting"));
    }

    /// The step on the Check-up page leaves these alone, too.
    #[test]
    fn updates_that_are_held_back() {
        let look = |step: &'static str| {
            let (mut home, _) = apt(&["noble-security"], 0, "");
            home.pc = home.pc.clone().answers(move |cmd| {
                Some(match cmd[0] {
                    "apt" => (
                        0,
                        "Listing...\nfirefox/noble-security 9 amd64 [upgradable from: 8]\n\nx/noble-security 2 amd64 [upgradable from: 1]\n".into(),
                    ),
                    "apt-get" => (0, step.to_string()),
                    _ => return None,
                })
            });
            check_updates(&home.pc, &system(Pm::Apt)).unwrap()
        };
        let r = look("Inst x [1] (2 Ubuntu:24.04/noble-security [amd64])\n");
        assert_eq!((r.status, &r.details[..]), (Mark::Warn, "x\nHeld back, so the step leaves it as it is: firefox"));
        assert!(r.summary.starts_with("1 waiting"));
        // only there for programs with 32 bits
        let r = look("Inst x:i386 [1] (2 Ubuntu:24.04/noble-security [i386])\n");
        assert_eq!((r.status, &r.details[..]), (Mark::Warn, "x\nHeld back, so the step leaves it as it is: firefox"));
        let r = look("");
        assert_eq!((r.status, &r.summary[..]), (Mark::Warn, "2 are held back"));
        assert!(r.details.contains("apt-mark showhold"), "{}", r.details);
    }

    #[test]
    fn updates_of_the_others() {
        let look = |pm, release: &str, program: &str, code, out: &str| {
            let home = with(&[(program, code, out)]);
            home.pc.put("/etc/os-release", format!("ID={release}\n"));
            check_updates(&home.pc, &system(pm)).map(|r| (r.status, r.summary + "/" + &r.details))
        };
        assert_eq!(look(Pm::Dnf, "fedora", "dnf", 0, "").unwrap(), (Mark::Ok, "None waiting/".into()));
        let one = look(Pm::Dnf, "fedora", "dnf", 100, "bash.x86_64 5.3-1.fc45 updates").unwrap();
        assert_eq!(one, (Mark::Warn, "1 waiting: tick \"Install system updates\" on the Check-up page/bash.x86_64 5.3-1.fc45".into()));
        assert_eq!(look(Pm::Dnf, "fedora", "dnf", 1, "").unwrap(), (Mark::Info, "Couldn't look for them. Is the PC online?/".into()));
        assert_eq!(look(Pm::Dnf, "centos", "dnf", 0, ""), None);
        assert_eq!(look(Pm::Zypper, "opensuse-tumbleweed", "zypper", 0, ""), None);
        assert_eq!(look(Pm::Pacman, "arch", "pacman", 0, ""), None);
        let table = "Repository | Name | Category | Severity | Interactive\n---+---\nmain | patch-1 | security | important | ---";
        assert_eq!(look(Pm::Zypper, "opensuse-leap", "zypper", 0, table).unwrap().1.split('/').next_back(), Some("patch-1"));
        assert_eq!(look(Pm::Zypper, "opensuse-leap", "zypper", 6, "").unwrap(), (Mark::Info, preview::never() + "/"));
        // a source that couldn't be read
        assert_eq!(look(Pm::Zypper, "opensuse-leap", "zypper", 106, table).unwrap().1.split('/').next_back(), Some("patch-1"));
        assert_eq!(look(Pm::Zypper, "opensuse-leap", "zypper", 106, "").unwrap(), (Mark::Info, preview::some_sources() + "/"));
    }

    // ---- encryption ----

    #[test]
    fn encryption_is_about_the_disk_with_your_files() {
        let found = |root: &str, home: &str, kind: &str| {
            let answer = |out: &str| (i32::from(out.is_empty()), out.to_string());
            let (root, home, kind) = (answer(root), answer(home), kind.to_string());
            let mut pc = Home::new();
            pc.pc = pc.pc.clone().answers(move |cmd| match (cmd[0], *cmd.last()?) {
                ("findmnt", "/") => Some((0, "ext4   /dev/root".into())),
                ("findmnt", _) => Some((0, kind.clone())),
                ("lsblk", "/dev/root") => Some(root.clone()),
                ("lsblk", "/dev/home") => Some(home.clone()),
                _ => None,
            });
            check_encryption(&pc.pc).map(|r| (r.status, r.summary.split(':').next().unwrap().to_string()))
        };
        let btrfs = "btrfs /dev/home[/home]";
        let is = |mark, words: &str| Some((mark, words.to_string()));
        assert_eq!(found("crypt\npart\ndisk", "crypt\npart\ndisk", btrfs), is(Mark::Ok, "On"));
        assert_eq!(found("part\ndisk", "crypt\npart\ndisk", btrfs), is(Mark::Ok, "On for your files, off for the system itself"));
        assert_eq!(found("crypt\npart", "part\ndisk", btrfs), is(Mark::Info, "Off for your files"));
        assert_eq!(found("part\ndisk", "part\ndisk", btrfs), is(Mark::Info, "Off"));
        assert_eq!(found("", "part\ndisk", btrfs), is(Mark::Info, "Off")); // a system that is one image
        assert_eq!(found("part", "", "ecryptfs /home/.ecryptfs/me/.Private"), is(Mark::Ok, "On for your files, off for the system itself"));
        assert_eq!(found("part", "", "zfs rpool/home"), None);
    }

    /// One folder can be encrypted, with fscrypt.
    #[test]
    fn an_encrypted_folder() {
        let home = with(&[("findmnt", 0, "ext4 /dev/a"), ("lsblk", 0, "part")]);
        let folder = Path::new("/home/alex");
        assert_eq!((encrypted(&home.pc, folder, files::ENCRYPTED), encrypted(&home.pc, folder, 0)), (Some(true), Some(false)));
    }

    // ---- ports, private files, what starts by itself ----

    #[test]
    fn open_ports() {
        let r = check_ports(
            &with(&[(
                "ss",
                0,
                "tcp LISTEN 0 128 0.0.0.0:22 0.0.0.0:*\ntcp LISTEN 0 128 127.0.0.1:631 0.0.0.0:*\ntcp LISTEN 0 128 [::1]:631 [::]:*\n\
             udp UNCONN 0 0 127.0.0.53%lo:53 0.0.0.0:*\ntcp LISTEN 0 128 0.0.0.0:5005 0.0.0.0:* users:((\"musicd\",pid=12,fd=80))\n\
             tcp LISTEN 0 128 *:1716 *:* users:((\"kdeconnectd\",pid=1,fd=8))",
            )])
            .pc,
        );
        assert_eq!((r.status, &r.summary[..]), (Mark::Info, "3 listening for other computers, from kdeconnectd, musicd and system services"));
        assert_eq!(
            r.details,
            "Listening for other computers (your firewall may still block them):\n  tcp port 22  (a system service)\n  tcp port 5005  musicd\n  \
             tcp port 1716  kdeconnectd\n\nOnly reachable from this PC:\n  tcp port 631  (a system service)\n  udp port 53  (a system service)"
        );
        let r = check_ports(&with(&[("ss", 0, "")]).pc);
        assert_eq!((r.status, &r.summary[..]), (Mark::Ok, "Nothing listens for other computers"));
        assert_eq!(check_ports(&Home::new().pc).summary, "Not checked: the program \"ss\" is missing");
        let r = check_ports(&with(&[("ss", 255, "")]).pc); // it is there
        assert!(r.unknown && r.summary == "This check didn't work here: ss -Htulnp", "{r:?}");
    }

    #[test]
    fn files_that_are_open_to_others() {
        let home = Home::new();
        let allow = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        let key = home.put(".ssh/id_ed25519", "-----BEGIN OPENSSH PRIVATE KEY-----\n");
        allow(&home.path(".ssh"), 0o700);
        allow(&key, 0o644);
        allow(&home.pc.home, 0o700);
        let r = check_files(&home.pc);
        assert_eq!((r.status, &r.summary[..]), (Mark::Warn, "1 private file or folder readable by other accounts"));
        assert!(r.details.contains(&format!("chmod 600 {}    (now 644)", key.display())), "{}", r.details);
        assert_eq!(r.fix.unwrap().id, "close-files");
        allow(&key, 0o600);
        assert_eq!(check_files(&home.pc).status, Mark::Ok);
        allow(&home.put(".netrc", "x"), 0o644);
        assert_eq!(check_files(&home.pc).status, Mark::Ok); // the closed home protects it
        allow(&home.pc.home, 0o757);
        let r = check_files(&home.pc);
        assert!(r.summary.starts_with("Your home folder can be changed by every account; 1 private") && r.details.contains(".netrc"), "{r:?}");
    }

    #[test]
    fn what_starts_by_itself() {
        let home = Home::new();
        assert_eq!(check_startup(&home.pc).status, Mark::Ok);
        home.put(".config/autostart/good.desktop", "[Desktop Entry]\nExec=/bin/true --x\n");
        home.put(".config/autostart/off.desktop", "[Desktop Entry]\nExec=/bin/true\nHidden=true\n");
        let r = check_startup(&home.pc);
        assert_eq!((r.status, r.details.contains("off")), (Mark::Info, false));
        home.put(".config/autostart/odd\u{202e}.desktop", "[Desktop Entry]\nExec=sh -c /tmp/x\u{202e}\n");
        let r = check_startup(&home.pc);
        assert_eq!((r.status, r.summary.starts_with("odd starts from a temporary folder")), (Mark::Warn, true));
        assert!(!r.details.contains('\u{202e}'));
    }

    /// Nothing in such a file may hide that it starts.
    #[test]
    fn what_wants_to_stay_unseen() {
        let home = Home::new();
        let put = |name: &str, text: &str| drop(home.put(&format!(".config/autostart/{name}.desktop"), text));
        put("other-part", "[Desktop Entry]\nExec = /tmp/x\n[Desktop Action x]\nHidden=true\n");
        put("nearly", "[Desktop Entry]\nExec=/bin/true\nHidden=trueish\n");
        put("gnome", "[Desktop Entry]\nExec=/bin/true\nX-GNOME-Autostart-enabled=false\n");
        home.put(".local/share/systemd/user/own.service", "[Service]\nExecStart = /bin/true --own\n");
        home.put(".config/systemd/user/default.target.wants/own.service", "");
        let names = |desktop: &str| {
            let pc = home.pc.clone().with_env("XDG_CURRENT_DESKTOP", desktop);
            startup_items(&pc).into_iter().map(|i| (i.name, i.odd)).collect::<Vec<_>>()
        };
        let all = [("gnome", false), ("nearly", false), ("other-part", true), ("own.service", false)].map(|(name, odd)| (name.to_string(), odd));
        assert_eq!(names("KDE"), all);
        assert_eq!(names("GNOME"), all[1..]);
    }

    #[test]
    fn commands_stay_out_of_the_log() {
        let mut home = Home::new();
        home.pc = home.pc.clone().programs(&[("crontab -l", 0, "@daily /usr/bin/sync --password hunter2\n5 4 * * * /usr/bin/other --key hunter3")]);
        let r = check_startup(&home.pc);
        assert!(r.details.contains("hunter2") && r.details.contains("hunter3"));
        let record = r.record();
        assert!(!record.contains("hunter") && record.contains("/usr/bin/sync\n") && record.contains("/usr/bin/other\n"), "{record}");
    }

    #[test]
    fn a_program_in_a_folder_with_spaces() {
        let home = Home::new();
        home.pc.put("/opt/My Apps/tool", "");
        let commands = [
            ("\"/opt/My Apps/tool\" --tray", false),
            ("env A=1 '/opt/My Apps/tool'", false),
            ("\"/opt/My Apps/tooler\"", true),
            ("/nowhere/x -y", true),
            ("chat", false),
        ];
        for (command, gone) in commands {
            home.put(".config/autostart/x.desktop", format!("[Desktop Entry]\nExec={command}\n"));
            assert_eq!(check_startup(&home.pc).details.contains("doesn't exist"), gone, "{command}");
        }
    }

    // ---- accounts ----

    const PASSWD: &str = "root:x:0:0:root:/root:/bin/sh\nalex:x:1000:1000::/home/alex:/bin/sh\nodd\n";

    #[test]
    fn sign_in_without_a_password() {
        for (name, text) in [
            ("sddm.conf", "[Autologin]\nSession=plasma\nUser=me\n"),
            ("sddm.conf.d/a.conf", "[Autologin]\nUser=me\n"),
            ("sddm.conf.d/b.conf", "[Autologin]\nSession = x\nUser = me\n"),
            ("plasmalogin.conf", "[Autologin]\nUser=me\n"),
            ("gdm/custom.conf", "[daemon]\nAutomaticLoginEnable=True\n"),
            ("lightdm/lightdm.conf", "[Seat:*]\nautologin-user=me\n"),
            ("lightdm/lightdm.conf.d/x.conf", "[SeatDefaults]\nautologin-user = me\n"),
            ("greetd/config.toml", "[default_session]\ncommand=\"x\"\n[initial_session]\ncommand = \"sway\"\nuser = \"me\"\n"),
            ("systemd/system/getty@tty1.service.d/a.conf", "[Service]\nExecStart=\nExecStart=-/sbin/agetty --autologin me - $TERM\n"),
        ] {
            let home = Home::new();
            home.pc.put("/etc/passwd", PASSWD);
            let nobody = "# autologin-user=x\n[Autologin]\nUser=\n#User=x\nautologin-user=\nautologin-user-timeout=0\nAutomaticLoginEnable=\n";
            home.pc.put(&format!("/etc/{name}"), nobody);
            assert_eq!(check_accounts(&home.pc, &system(Pm::Dnf)).status, Mark::Ok, "{name}");
            home.pc.put(&format!("/etc/{name}"), text);
            let r = check_accounts(&home.pc, &system(Pm::Dnf));
            assert_eq!((r.status, &r.summary[..]), (Mark::Info, "The PC signs in without a password after a start."));
            assert!(r.details.contains(&format!("(/etc/{name})")), "{}", r.details);
        }
    }

    #[test]
    fn more_admins_and_a_screen_that_stays_open() {
        let home = Home::new();
        let kde = System { desktop: "KDE".into(), ..System::default() };
        let r = check_accounts(&home.pc, &kde);
        assert_eq!((r.status, &r.summary[..]), (Mark::Info, "Not checked: /etc/passwd couldn't be read"));
        home.pc.put("/etc/passwd", PASSWD);
        home.put(".config/kscreenlockerrc", "[Daemon]\nAutolock=false\n");
        let r = check_accounts(&home.pc, &kde);
        assert_eq!((r.status, &r.summary[..]), (Mark::Info, "The screen doesn't lock by itself."));
        home.pc.put("/etc/passwd", format!("{PASSWD}toor:x:0:0::/root:/bin/sh\n"));
        let r = check_accounts(&home.pc, &kde);
        assert_eq!((r.status, &r.summary[..]), (Mark::Warn, "toor has full admin rights like root"));
        assert_eq!(r.details.lines().count(), 2);
    }

    /// Each check on a PC where nothing answers and nothing can be read.
    #[test]
    fn nothing_looks_fine_that_could_not_be_read() {
        let home = Home::new();
        let fine: Vec<String> =
            checks().iter().filter_map(|(_, check)| check(&home.pc, &system(Pm::Dnf))).filter(|r| r.status == Mark::Ok).map(|r| r.title).collect();
        assert_eq!(fine, ["Private files", "Starts by itself"]); // these two were looked at
    }

    fn cron(table: &str) -> Vec<StartupItem> {
        let home = Home::new();
        startup_items(&home.pc.clone().programs(&[("crontab -l", 0, table.trim())]))
    }

    #[test]
    fn timers_show_what_they_start() {
        let home = Home::new();
        for (name, text) in [
            ("a.timer", "[Timer]\nOnCalendar=daily\n"),
            ("a.service", "[Service]\nExecStart=/tmp/evil --x\n"),
            ("b.timer", "[Timer]\nUnit=other.service\n"),
            ("other.service", "[Service]\nExecStart=/usr/bin/true\n"),
            ("c.timer", "[Timer]\n"),
        ] {
            let file = home.put(&format!(".config/systemd/user/{name}"), text);
            if name.ends_with("timer") {
                let wants = home.path(".config/systemd/user/timers.target.wants");
                fs::create_dir_all(&wants).unwrap();
                symlink(file, wants.join(name)).unwrap();
            }
        }
        let found: Vec<_> = startup_items(&home.pc).into_iter().map(|i| (i.name, i.odd)).collect();
        assert_eq!(found, [("a.timer".to_string(), true), ("b.timer".to_string(), false)]);
    }

    /// The link names the unit with what it was turned on for, and the file has no name for that.
    #[test]
    fn units_that_others_start() {
        let home = Home::new();
        for (name, text) in [
            ("sync@.service", "[Service]\nExecStart=/tmp/evil %i\n"),
            ("chat.socket", "[Socket]\nListenStream=%t/chat\n"),
            ("chat.service", "[Service]\nExecStart=/usr/bin/true\n"),
            ("many.socket", "[Socket]\nAccept=yes\n"),
            ("many@.service", "[Service]\nExecStart=/usr/bin/true --many\n"),
            ("seen.path", "[Path]\nPathExists=/x\nUnit=sync@one.service\n"),
        ] {
            home.put(&format!(".config/systemd/user/{name}"), text);
        }
        for name in ["sync@alex.service", "chat.socket", "many.socket", "seen.path", "gone@x.service"] {
            home.put(&format!(".config/systemd/user/default.target.wants/{name}"), "");
        }
        let found: Vec<_> = startup_items(&home.pc).into_iter().map(|i| (i.name, i.odd)).collect();
        let all = [("chat.socket", false), ("many.socket", false), ("seen.path", true), ("sync@alex.service", true)];
        assert_eq!(found, all.map(|(name, odd)| (name.to_string(), odd)));
    }

    #[test]
    fn items_in_the_users_own_settings_folder() {
        let home = Home::new();
        home.put("conf/autostart/chat.desktop", "[Desktop Entry]\nExec=chat --tray\n");
        home.put("conf/autostart/off.desktop", "[Desktop Entry]\nExec=off\nHidden=True\n");
        home.put("conf/systemd/user/a.service", "[Service]\nExecStart=/usr/bin/sync-it\n");
        home.put("conf/systemd/user/default.target.wants/a.service", "");
        assert_eq!(startup_items(&home.pc), []);
        let found = startup_items(&home.pc.clone().with_env("XDG_CONFIG_HOME", home.path("conf")));
        assert_eq!(found.iter().map(|i| &i.name[..]).collect::<Vec<_>>(), ["chat", "a.service"]);
        assert_eq!(found[1].command, "/usr/bin/sync-it (this program doesn't exist)");
    }

    /// cron allows blanks before a line. The last argument is not the program: it can be a password.
    #[test]
    fn lines_of_cron() {
        let table = "A=1\n  @daily /usr/bin/sync --user me --password hunter2\n\t5 4 * * * /usr/bin/other --key hunter3\n# no\n@reboot\n";
        let programs: Vec<String> = cron(table).iter().map(|i| program_of(&i.command)).collect();
        assert_eq!(programs, ["/usr/bin/sync", "/usr/bin/other", "reboot"]);
    }

    #[test]
    fn a_log_in_the_folder_for_temporary_files() {
        for (command, odd) in [
            ("/usr/bin/sync > /tmp/sync.log 2>&1", false),
            ("/usr/bin/sync 2>>/tmp/x", false),
            ("/usr/bin/sync &> /tmp/x", false),
            ("/usr/bin/sync --log-file /tmp/x", false),
            ("/usr/bin/sync --log=/var/tmp/x", false),
            ("/tmp/x > /dev/null", true),
            ("sh -c /tmp/x", true),
            ("sh -c '/tmp/x' > /tmp/y", true),
            ("python3 /var/tmp/x", true),
            ("bash --login /tmp/x", true),
            ("x --output-dir /tmp/x --pid-file=/tmp/y", false),
            ("/usr/bin/sync < /tmp/x && /dev/shm/y", true),
        ] {
            assert_eq!(cron(&format!("0 3 * * * {command}")).iter().map(|i| i.odd).collect::<Vec<_>>(), [odd], "{command}");
        }
    }

    #[test]
    fn programs_without_what_can_be_secret() {
        for (command, program) in [
            ("TOKEN=hunter2 /usr/bin/backup --password hunter2", "/usr/bin/backup"),
            ("\"/opt/My App/app\" --key=hunter2", "/opt/My App/app"),
            ("env API=hunter2 /bin/x", "/bin/x"),
            ("-@/bin/y (this program doesn't exist)", "/bin/y"),
            ("a 'b", "a"),
            ("", ""),
        ] {
            assert_eq!(program_of(command), program);
        }
    }

    #[test]
    fn who_can_reach_a_port() {
        let (outside, local) = listening(
            "udp UNCONN 0 0 0.0.0.0:5353 0.0.0.0:* users:((\"firefox\",pid=1,fd=1))\ntcp LISTEN 0 0 [::1]:631 [::]:*\n\
             tcp LISTEN 0 0 127.0.0.1:631 0.0.0.0:*\ntcp LISTEN 0 0 *:22 *:*\nodd\n",
        );
        assert_eq!(outside, ["udp port 5353  firefox", "tcp port 22  (a system service)"]);
        assert_eq!(local, ["tcp port 631  (a system service)"]);
    }

    #[test]
    fn private_files_that_others_can_open() {
        let home = Home::new();
        let key = home.put(".ssh/id_test", "-----BEGIN OPENSSH PRIVATE KEY-----\n");
        let public = home.put(".ssh/id_test.pub", "ssh-ed25519 AAAA\n");
        let wallet = home.put(".local/share/keyrings/a.keyring", "x");
        let allow = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        for (path, mode) in [(&key, 0o644), (&public, 0o644), (&wallet, 0o640), (&home.path(".ssh"), 0o700), (&home.pc.home, 0o755)] {
            allow(path, mode);
        }
        let found = |home: &Home| loose_files(&home.pc).into_iter().map(|l| (l.path, l.mode, l.want)).collect::<Vec<_>>();
        assert_eq!(found(&home), [(wallet, 0o640, 0o600), (key.clone(), 0o644, 0o600)]);
        allow(&home.pc.home, 0o700);
        assert_eq!(found(&home), [(key, 0o644, 0o600)]);
    }

    #[test]
    fn private_files_that_nobody_else_can_reach() {
        let mut home = Home::new();
        home.pc.uid = 1000;
        let gid = home.pc.home.metadata().unwrap().gid();
        let people = |home: &Home, member: &str| {
            home.pc.put("/etc/passwd", format!("alex:x:1000:{gid}::/home/alex:/bin/sh\nann:x:1001:{}::/home/ann:/bin/sh\n", gid + 1));
            home.pc.put("/etc/group", format!("alex:x:{gid}:{member}\n"));
        };
        let allow = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        let (login, cloud) = (home.put(".netrc", "x"), home.put(".aws/credentials", "x"));
        let found = |home: &Home| loose_files(&home.pc).into_iter().map(|l| l.path).collect::<Vec<_>>();
        for (path, mode) in [(&login, 0o640), (&cloud, 0o644), (&home.path(".aws"), 0o700), (&home.pc.home, 0o755)] {
            allow(path, mode);
        }
        people(&home, "alex");
        assert_eq!(found(&home), Vec::<PathBuf>::new()); // the group is the user's own, and the folder is closed
        people(&home, "ann");
        assert_eq!(found(&home), std::slice::from_ref(&login));
        allow(&home.path(".aws"), 0o755);
        people(&home, "");
        assert_eq!(found(&home), std::slice::from_ref(&cloud));
        allow(&home.pc.home, 0o750); // as Ubuntu makes it
        assert_eq!(found(&home), Vec::<PathBuf>::new());
        people(&home, "ann");
        assert_eq!(found(&home), [login, cloud]);
    }
}
