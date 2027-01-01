// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What every security tool and every check of the app says, in one place and sorted by what it protects. Where nothing looks after something, that is
//! said, too: it must never look as if all were fine.

use crate::guards::{active, runs, span};
use crate::looks::{self, Look};
use crate::pc::Pc;
use crate::report::{Cover, Report};
use crate::step::{Fix, Mark};
use crate::system::{Pm, System, has_systemd, os_release};
use crate::text::date;
use crate::{aide, auditlog, backups, bans, codecs, holes, hsi, lynis, realtime, security, snitch, support, suricata, tr, trn, usb, virus};

/// After so many days, the list of known viruses misses too much.
pub const OLD: u64 = 7;
const DAY: f64 = 86_400.0;
/// Somebody mistypes a password now and then. More than that is worth a look.
const WRONG_PASSWORDS: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Area {
    Viruses,
    Network,
    Apps,
    Accounts,
    Device,
    Updates,
    System,
}

impl Area {
    pub const ALL: [Area; 7] = [Area::Viruses, Area::Network, Area::Apps, Area::Accounts, Area::Device, Area::Updates, Area::System];

    pub fn name(self) -> String {
        match self {
            Area::Viruses => tr!("Viruses"),
            Area::Network => tr!("Firewall and network"),
            Area::Apps => tr!("Apps and what they reach"),
            Area::Accounts => tr!("Accounts and private files"),
            Area::Device => tr!("Device and firmware"),
            Area::Updates => tr!("Updates and known holes"),
            Area::System => tr!("Changes to the system"),
        }
    }

    /// The parts of the app that are about it.
    pub fn parts(self) -> &'static [&'static str] {
        match self {
            Area::Viruses => &["VIRUS SCAN"],
            Area::Network => &["FIREWALL", "BLOCKED ADDRESSES", "NETWORK ALERTS", "DEVICES & PORTS"],
            Area::Apps => &["ONLINE ACCESS", "BLOCKED PROGRAMS", "SANDBOXES", "APP PERMISSIONS", "CAMERA AND MIC", "BROWSER EXTENSIONS"],
            Area::Accounts => &["ACCOUNTS", "LEAKED PASSWORDS", "BACKUPS"],
            Area::Device => &["FIRMWARE SECURITY", "USB DEVICES", "SECURE BOOT"],
            Area::Updates => &["KNOWN HOLES", "CHECK-UP", "SOFTWARE SOURCES"],
            Area::System => &["CHANGED FILES", "AUDIT LOG", "SYSTEM AUDIT", "STARTUP"],
        }
    }
}

/// When it is looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pace {
    /// It takes a moment.
    Now,
    /// Some seconds, so it only runs where somebody looks at the answer.
    Soon,
    /// It can go online and take a minute, so somebody has to ask for it.
    Slow,
}

/// What the admin helper said about the tools that only talk to root. None: it wasn't asked.
pub type Said<'a> = Option<&'a [String]>;
type Check = fn(&Pc, &System, Said) -> Option<Report>;

pub struct Item {
    pub area: Area,
    pub pace: Pace,
    /// What the window says meanwhile, with the title of the report in front.
    pub name: String,
    pub check: Check,
}

impl Item {
    /// What it says before it was looked at.
    pub fn pending(&self) -> Report {
        let name = self.name.split(" (").next().unwrap_or(&self.name);
        Report { cover: Cover::Later, ..Report::new(name, Mark::Info, tr!("Not looked at yet, because it can take a minute")) }
    }
}

/// All of it, in the order of the page.
pub fn items() -> Vec<Item> {
    use Area::*;
    use Pace::*;
    let all: [(Area, Pace, String, Check); 23] = [
        (Viruses, Now, tr!("Virus scanner"), |pc, system, _| Some(scanner(pc, system))),
        (Viruses, Now, tr!("Files as they are opened"), |pc, system, _| opened(pc, system)),
        (Network, Now, tr!("Firewall"), |pc, _, _| Some(security::check_firewall(pc).go("FIREWALL"))),
        (Network, Now, tr!("Open ports"), |pc, _, _| Some(security::check_ports(pc))),
        (Network, Now, tr!("Remote sign-in"), |pc, _, _| security::check_ssh(pc)),
        (Network, Now, tr!("Blocked addresses"), attackers),
        (Network, Now, tr!("Attacks on the network"), traffic),
        (Apps, Now, tr!("Program restrictions"), |pc, _, _| Some(security::check_protection(pc))),
        (Apps, Now, tr!("Online access"), online),
        (Accounts, Now, tr!("Accounts"), |pc, system, _| Some(security::check_accounts(pc, system).go("ACCOUNTS"))),
        (Accounts, Now, tr!("Private files"), |pc, _, _| Some(security::check_files(pc))),
        // what a program that locks the files for money can't take
        (Accounts, Now, tr!("Backups"), |pc, system, _| Some(backups::check(pc, system))),
        (Device, Now, tr!("Disk encryption"), |pc, _, _| security::check_encryption(pc)),
        (Device, Now, tr!("Secure Boot"), |pc, system, _| security::check_secure_boot(pc, system)),
        (Device, Now, tr!("USB devices"), devices),
        (Device, Soon, tr!("Firmware security"), |pc, system, _| firmware(pc, system)),
        (Updates, Now, tr!("Support for this version"), |pc, _, _| supported(pc)),
        (Updates, Slow, tr!("Security updates (can take a minute)"), |pc, system, _| updates(pc, system)),
        (Updates, Slow, tr!("Known security holes (can take a minute)"), |pc, system, _| known(pc, system)),
        (System, Now, tr!("Startup items"), |pc, _, _| Some(security::check_startup(pc).go("STARTUP"))),
        (System, Now, tr!("Changed files"), changed),
        (System, Now, tr!("Audit log"), logged),
        (System, Now, tr!("System audit"), audited),
    ];
    all.into_iter().map(|(area, pace, name, check)| Item { area, pace, name, check }).collect()
}

/// The same for whoever only wants to know what is wrong: without the tools that aren't here, and without what needs the password. A tool that is here
/// and doesn't run is told. pace: nothing that takes longer than that.
pub fn checks(pace: Pace) -> Vec<Look> {
    let counts = |report: &Report| report.cover == Cover::Looked || (report.cover == Cover::Nothing && report.go.is_some());
    let run = |item: Item| {
        let check = item.check;
        Look::new(item.name, move |pc, system| check(pc, system, None).into_iter().filter(counts).collect())
    };
    // the check-up looks at the backups, too
    let backups = tr!("Backups");
    items().into_iter().filter(|item| item.pace <= pace && item.name != backups).map(run).collect()
}

/// Is there a tool with more to say, once it is asked with the password?
pub fn any_locked(pc: &Pc) -> bool {
    [bans::any, suricata::any, usb::any, snitch::any, aide::any, auditlog::any, lynis::any].iter().any(|any| any(pc))
}

/// What the admin helper said about this tool.
fn part<'a>(said: Said<'a>, name: &str) -> Said<'a> {
    let said = said?;
    let is_start = |line: &String, of: &str| line.strip_prefix("@@@ ").is_some_and(|one| of.is_empty() || one == of);
    let from = said.iter().position(|line| is_start(line, name))? + 1;
    let long = said[from..].iter().position(|line| is_start(line, "")).unwrap_or(said.len() - from);
    Some(&said[from..from + long])
}

// ---------- what is missing --------------------------------------------------------------

/// Red Hat's system and those that are built from its sources have fewer packages than Fedora and its relatives.
fn is_enterprise(pc: &Pc) -> bool {
    let release = os_release(pc);
    let is = |key: &str, all: &[&str]| release.get(key).is_some_and(|value| all.iter().any(|one| value.starts_with(one)));
    is("PLATFORM_ID", &["platform:el"]) || is("ID", &["rhel", "centos", "almalinux", "rocky", "ol"])
}

/// A step that installs the package. Otherwise why there is none, and sometimes a step that comes first.
fn get(pc: &Pc, system: &System, shown: &str, package: &'static str, note: String) -> (String, Option<Fix>) {
    let release = os_release(pc);
    let is = |name: &str| release.get("ID").is_some_and(|id| id == name);
    let none = || (tr!("Your distribution has no package for {name}.", name = shown), None);
    let names: &[&str] = match (system.pm, package) {
        // also a system that comes as a whole image, where programs aren't installed one by one
        (Pm::None, _) => return (tr!("This app can't install {name} on this system.", name = shown), None),
        (Pm::Pacman, "aide" | "suricata") | (Pm::Dnf | Pm::Zypper, "opensnitch") => return none(),
        (Pm::Zypper, "suricata") if is("opensuse-leap") => return none(),
        (Pm::Dnf, "clamav" | "clamd" | "fail2ban" | "suricata" | "lynis") if is_enterprise(pc) && !pc.exists("/etc/yum.repos.d/epel.repo") => {
            let about = tr!("Packages that Fedora's volunteers build for this system. It comes with a package of the distribution.");
            let first = ["almalinux", "rocky", "centos"].iter().any(|name| is(name));
            let first = first.then(|| codecs::install(&["epel-release".into()], None, tr!("Set up {name}", name = "EPEL"), about));
            return (tr!("{name} is in EPEL, a source with more packages for this system. That isn't set up yet.", name = shown), first);
        }
        (Pm::Dnf, "clamav") => &["clamav", "clamav-freshclam"],
        (Pm::Apt, "audit") => &["auditd"],
        _ => &[package],
    };
    let names: Vec<String> = names.iter().map(|name| name.to_string()).collect();
    (String::new(), Some(codecs::install(&names, None, tr!("Install {name}", name = shown), note)))
}

/// Nothing looks after it, because the program isn't here.
fn absent(pc: &Pc, system: &System, title: String, (shown, package): (&str, &'static str), what: String) -> Report {
    let more = tr!("Once it is installed, it has a page of its own here.");
    let (details, fix) = get(pc, system, shown, package, more);
    Report::gap(title, what).details(details).fix(fix)
}

/// The program is here, and doesn't run.
fn off(title: String, shown: &str, part: &'static str) -> Report {
    Report::gap(title, tr!("{name} is installed, but off.", name = shown)).go(part)
}

/// It runs, or can only be asked with the password.
fn locked(title: String, part: &'static str) -> Report {
    Report { cover: Cover::Locked, ..Report::new(title, Mark::Info, tr!("More can only be read with your password.")) }.go(part)
}

/// What a tool with a service says from outside.
fn outside(pc: &Pc, title: String, runs: Option<bool>, shown: &str, part: &'static str) -> Report {
    match runs {
        Some(true) => Report {
            cover: Cover::Locked,
            ..Report::new(title, Mark::Info, tr!("{name} is on. More can only be read with your password.", name = shown))
        }
        .go(part),
        Some(false) => off(title, shown, part),
        None if !has_systemd(pc) => {
            Report::unknown(title, tr!("Not checked: this app only knows {name} as a service of systemd.", name = shown)).go(part)
        }
        None => Report::unknown(title, tr!("Not checked: systemd didn't answer")).go(part),
    }
}

/// The program is there and gave no answer, so nothing is known.
fn silent(title: String, shown: &str, part: &'static str) -> Report {
    Report::unknown(title, tr!("{name} didn't say what it knows", name = shown)).go(part)
}

// ---------- viruses --------------------------------------------------------------

fn scanner(pc: &Pc, system: &System) -> Report {
    let title = tr!("Virus scanner");
    if virus::scanner(pc).is_none() {
        return absent(pc, system, title, ("ClamAV", "clamav"), tr!("ClamAV looks for viruses in files."));
    }
    let fix = || virus::can_update(pc).then(virus::update);
    match virus::signatures(pc) {
        None => Report::new(title, Mark::Warn, tr!("ClamAV has no list of known viruses yet, so it finds nothing")).fix(fix()),
        Some(list) if list.age(pc) > OLD => {
            let words = trn!("The list of known viruses is {n} day old", "The list of known viruses is {n} days old", list.age(pc) as usize);
            Report::new(title, Mark::Warn, words).fix(fix())
        }
        Some(list) => Report::new(title, Mark::Ok, tr!("ClamAV is ready, with the list of {when}", when = date(list.at as f64, "%Y-%m-%d"))),
    }
    .go("VIRUS SCAN")
}

fn opened(pc: &Pc, system: &System) -> Option<Report> {
    let title = tr!("Files as they are opened");
    let state = realtime::state(pc);
    let there = state.there.len();
    let report = match &state.setup {
        None if virus::scanner(pc).is_none() => return None, // that line says it already
        None => {
            let gap = Report::gap(title, tr!("Files are only looked at when you scan them."));
            let note =
                tr!("ClamAV's service keeps the list of known viruses in memory, which takes about 1.3 GB. After that, turn it on under Virus scan.");
            match realtime::lacks(pc, system.pm).map(|package| get(pc, system, &tr!("the service of ClamAV"), package, note)) {
                None => gap,
                Some((why, fix)) => gap.details(why).fix(fix),
            }
        }
        Some(_) if there > 0 => {
            Report::new(title, Mark::Fail, trn!("{n} file with a virus is still there", "{n} files with a virus are still there", there))
        }
        Some(_) if !state.runs => Report::new(title, Mark::Warn, tr!("ClamAV should look at them, but it doesn't run")),
        Some(_) if state.closed => Report::unknown(title, tr!("Somebody else turned it on, so only they can see what it finds.")),
        Some(setup) => {
            let words = if setup.blocks { tr!("Looked at, viruses stay closed") } else { tr!("Looked at, viruses are reported") };
            Report::new(title, Mark::Ok, words).details(tr!("In these folders: {names}", names = setup.folders.join(", ")))
        }
    };
    Some(report.go("VIRUS SCAN"))
}

// ---------- the network --------------------------------------------------------------

/// fail2ban and CrowdSec.
fn attackers(pc: &Pc, system: &System, said: Said) -> Option<Report> {
    const PART: &str = "BLOCKED ADDRESSES";
    let title = tr!("Blocked addresses");
    if !bans::any(pc) {
        // nobody can try passwords where nobody can sign in
        let open = security::check_ssh(pc).is_some_and(|ssh| ssh.status == Mark::Warn);
        return open.then(|| absent(pc, system, title, ("fail2ban", "fail2ban"), tr!("fail2ban blocks whoever tries many passwords.")));
    }
    let Some(lines) = part(said, "bans") else {
        let on = |name| runs(pc, name) == Some(true);
        let (name, shown) =
            if pc.have("fail2ban-client") && (on("fail2ban") || !on("crowdsec")) { ("fail2ban", "fail2ban") } else { ("crowdsec", "CrowdSec") };
        return Some(outside(pc, title, runs(pc, name), shown, PART));
    };
    let look = bans::read(lines);
    let watches = look.fail2ban.as_ref().filter(|one| one.on);
    let decides = look.crowdsec.as_ref().filter(|one| one.on);
    let old = look.fail2ban.as_ref().is_some_and(|one| one.old);
    let report = match (watches, decides) {
        (None, None) => return Some(off(title, if look.fail2ban.is_some() { "fail2ban" } else { "CrowdSec" }, PART)),
        (_, Some(crowdsec)) if crowdsec.only_decides() => {
            Report::new(title, Mark::Warn, tr!("CrowdSec notices attackers, but nothing here blocks them")).details(tr!(
                "CrowdSec only decides. Nothing on this PC carries that out: that takes a bouncer, such as the package crowdsec-firewall-bouncer."
            ))
        }
        _ if watches.is_some_and(|one| one.silent) => return Some(silent(title, "fail2ban", PART)),
        _ if decides.is_some_and(|one| one.silent || one.bouncers.is_none()) => return Some(silent(title, "CrowdSec", PART)),
        (Some(fail2ban), None) if fail2ban.jails.is_empty() => Report::new(title, Mark::Warn, tr!("fail2ban runs, but watches nothing")),
        _ if watches.is_some_and(|one| one.idle.is_some()) => {
            Report::new(title, Mark::Warn, tr!("fail2ban notices attackers, but the firewall doesn't keep them out"))
        }
        _ if old => Report::new(title, Mark::Warn, tr!("fail2ban doesn't know the newest list of addresses that are never blocked")),
        _ => Report::new(
            title,
            Mark::Ok,
            match look.blocked() {
                0 => tr!("Nobody has to be blocked now"),
                n if look.cut => trn!("At least {n} address is blocked now", "At least {n} addresses are blocked now", n),
                n => trn!("{n} address is blocked now", "{n} addresses are blocked now", n),
            },
        ),
    };
    Some(report.go(PART))
}

fn traffic(pc: &Pc, system: &System, said: Said) -> Option<Report> {
    const PART: &str = "NETWORK ALERTS";
    let title = tr!("Attacks on the network");
    if !suricata::any(pc) {
        let what = tr!("Suricata looks for attacks in what goes over the network. It takes about 500 MB of memory for that.");
        return Some(absent(pc, system, title, ("Suricata", "suricata"), what));
    }
    let Some(lines) = part(said, "suricata") else { return Some(outside(pc, title, runs(pc, "suricata"), "Suricata", PART)) };
    let look = suricata::read(lines);
    let bad = look.alerts.iter().filter(|one| one.severity == 1).count();
    let report = match look.rules {
        _ if !look.runs => return Some(off(title, "Suricata", PART)),
        None | Some((0, _)) => Report::new(title, Mark::Warn, tr!("Suricata has no rules yet, so it finds nothing")),
        _ if bad > 0 => {
            let list = look.alerts.iter().filter(|one| one.severity == 1).map(|one| one.text.as_str()).collect::<Vec<_>>().join("\n");
            let report = Report::new(title, Mark::Warn, trn!("{n} serious alert", "{n} serious alerts", bad)).details(list);
            Report { for_log: Some(String::new()), ..report } // only root can read them where they come from
        }
        _ if look.no_log => Report::unknown(title, tr!("Suricata runs, but its list of alerts can't be read")),
        _ if !look.starts => Report::new(title, Mark::Warn, tr!("Suricata is on, but it doesn't start with the PC")),
        _ if look.alerts.is_empty() => Report::new(title, Mark::Ok, tr!("Suricata has reported nothing")),
        _ => Report::new(title, Mark::Ok, trn!("{n} alert, and it isn't serious", "{n} alerts, and none is serious", look.alerts.len())),
    };
    Some(report.go(PART))
}

// ---------- apps --------------------------------------------------------------

fn online(pc: &Pc, system: &System, said: Said) -> Option<Report> {
    const PART: &str = "ONLINE ACCESS";
    let title = tr!("Online access");
    if !snitch::any(pc) {
        return Some(absent(
            pc,
            system,
            title,
            ("OpenSnitch", "opensnitch"),
            tr!("OpenSnitch asks before a program goes online for the first time."),
        ));
    }
    let Some(lines) = part(said, "snitch") else { return Some(outside(pc, title, runs(pc, "opensnitch"), "OpenSnitch", PART)) };
    let look = snitch::read(lines);
    if !look.runs {
        return Some(off(title, "OpenSnitch", PART));
    }
    let asks = if look.allows { tr!("When nobody answers, a program may go online.") } else { tr!("When nobody answers, a program is blocked.") };
    let gaps = look.gaps();
    if !gaps.is_empty() {
        return Some(
            Report::new(title, Mark::Warn, tr!("OpenSnitch runs, but not all of its rules can be seen here"))
                .details(format!("{gaps}\n{asks}"))
                .go(PART),
        );
    }
    Some(Report::new(title, Mark::Ok, format!("OpenSnitch: {}", snitch::count(&look.rules))).details(asks).go(PART))
}

// ---------- the device --------------------------------------------------------------

fn devices(pc: &Pc, system: &System, said: Said) -> Option<Report> {
    const PART: &str = "USB DEVICES";
    let title = tr!("USB devices");
    if !usb::any(pc) {
        let mut report = absent(pc, system, title, ("USBGuard", "usbguard"), tr!("USBGuard only lets USB devices work that you have allowed."));
        if let Some(fix) = report.fix.as_mut().filter(|_| system.pm == Pm::Apt) {
            fix.grave = true;
            fix.note = tr!(
                "Your distribution turns it on at once: what is plugged in now stays allowed, and everything else is blocked until you allow it here. So plug in your keyboard and mouse first."
            );
        }
        return Some(report);
    }
    let Some(lines) = part(said, "usb") else { return Some(outside(pc, title, active(pc, usb::UNIT), "USBGuard", PART)) };
    let look = usb::read(lines);
    let report = match look.blocked() {
        _ if !look.runs => return Some(off(title, "USBGuard", PART)),
        _ if look.silent => return Some(silent(title, "USBGuard", PART)),
        _ if look.open => Report::new(title, Mark::Info, tr!("The settings of USBGuard let in what no rule names, so a new device works, too.")),
        _ if !look.starts => Report::new(title, Mark::Warn, tr!("USBGuard is on, but it doesn't start with the PC")),
        0 => Report::new(title, Mark::Ok, tr!("Only devices that you have allowed work")),
        n => Report::new(title, Mark::Info, trn!("{n} connected device is blocked", "{n} connected devices are blocked", n)),
    };
    Some(report.go(PART))
}

fn firmware(pc: &Pc, system: &System) -> Option<Report> {
    let title = tr!("Firmware security");
    if !hsi::any(pc) {
        let what = tr!("fwupd checks how well the firmware is protected, and has updates for it.");
        return pc.exists("/sys/firmware/efi").then(|| absent(pc, system, title, ("fwupd", "fwupd"), what));
    }
    let report = match hsi::look(pc) {
        Err(why) => Report::unknown(title, why),
        Ok(found) => {
            let bad: Vec<&str> = found.bad().map(|point| point.name.as_str()).collect();
            // few of them can be changed by anybody but the maker, so this is no reason for an alarm
            let mark = if bad.is_empty() && found.level.is_some_and(|level| level > 0) { Mark::Ok } else { Mark::Info };
            Report::new(title, mark, hsi::meaning(found.level)).details(bad.join("\n"))
        }
    };
    Some(report.go("FIRMWARE SECURITY"))
}

// ---------- updates --------------------------------------------------------------

fn supported(pc: &Pc) -> Option<Report> {
    let until = support::of(pc)?.until;
    let report = Report::new(tr!("Support for this version"), Mark::Ok, tr!("Security updates until {until}", until));
    Some(support::judge(pc, report))
}

/// Where the list of the distribution names the holes that its updates close, that page has more about it.
fn updates(pc: &Pc, system: &System) -> Option<Report> {
    let report = security::check_updates(pc, system)?;
    Some(if report.status == Mark::Warn && report.fix.is_none() { report.go("CHECK-UP") } else { report.go("KNOWN HOLES") })
}

/// Holes for which there is no update yet. Where no list has those, the security updates say all there is.
fn known(pc: &Pc, system: &System) -> Option<Report> {
    let title = tr!("Known security holes");
    if let Some(program) = holes::lacks(pc, system.pm) {
        let what = tr!("{program} knows the holes of the programs on this PC, also those without an update.", program);
        return Some(absent(pc, system, title, (program, program), what));
    }
    // where the list only has what an update closes, the line above says the same
    if !holes::is_whole(pc, system.pm) && system.pm != Pm::None {
        return (!security::marks_updates(pc, system.pm)).then(|| Report::gap(title, holes::none()));
    }
    if !holes::any(pc, system.pm) {
        return Some(Report::gap(title, holes::none()));
    }
    let report = match holes::look(pc, system) {
        Err(why) => Report::unknown(title, why),
        Ok(list) => match (list.fixed(), list.all.len()) {
            (_, 0) if list.whole => Report::new(title, Mark::Ok, tr!("None in what is installed")),
            (_, 0) => Report::new(title, Mark::Ok, tr!("None that an update closes")),
            (0, n) => Report::new(title, Mark::Info, trn!("{n} without an update", "{n} without an update", n)),
            (fixed, n) => Report::new(title, Mark::Warn, tr!("{n}, and updates for {fixed} of them", n, fixed)),
        },
    };
    Some(report.go("KNOWN HOLES"))
}

// ---------- the system --------------------------------------------------------------

fn changed(pc: &Pc, system: &System, said: Said) -> Option<Report> {
    const PART: &str = "CHANGED FILES";
    let title = tr!("Changed files");
    if !aide::any(pc) {
        let what = tr!("AIDE notices when programs and settings of the system change without an update.");
        return Some(absent(pc, system, title, ("AIDE", "aide"), what));
    }
    let Some(lines) = part(said, "aide") else { return Some(locked(title, PART)) };
    let mut look = aide::read(lines);
    aide::explain(pc, system.pm, &mut look);
    let report = match (&look.last, look.unexplained(), look.unclear()) {
        _ if look.settings == aide::Settings::Missing => {
            return Some(Report::gap(title, tr!("AIDE has no settings on this PC, so it doesn't know which files to look after.")).go(PART));
        }
        _ if look.settings == aide::Settings::Elsewhere => {
            Report::unknown(title, tr!("The settings of AIDE keep what it knows in a place that this app can't use."))
        }
        _ if look.known.is_none() => return Some(Report::gap(title, tr!("AIDE is installed, but doesn't know the files yet.")).go(PART)),
        (None, ..) => Report::new(title, Mark::Info, tr!("AIDE knows the files, but never compared them since then")),
        (Some(last), ..) if last.unread => Report::new(title, Mark::Warn, tr!("AIDE found changes that this app can't read")),
        (_, n, _) if n > 0 => {
            Report::new(title, Mark::Warn, trn!("{n} is different, and no update explains it", "{n} are different, and no update explains it", n))
        }
        (_, _, n) if n > 0 => Report::new(
            title,
            Mark::Info,
            trn!("{n} is different, perhaps because of an update", "{n} are different, perhaps because of an update", n),
        ),
        (Some(last), ..) => {
            let days = ((pc.now() - last.at) / DAY).max(0.0);
            let words = tr!("Nothing suspicious in the check of {when}", when = date(last.at, "%Y-%m-%d"));
            Report::new(title, if days > 31.0 { Mark::Info } else { Mark::Ok }, words)
        }
    };
    Some(report.go(PART))
}

fn logged(pc: &Pc, system: &System, said: Said) -> Option<Report> {
    const PART: &str = "AUDIT LOG";
    let title = tr!("Audit log");
    if !auditlog::any(pc) {
        return Some(absent(pc, system, title, ("auditd", "audit"), tr!("The audit of the kernel writes down who changes important files.")));
    }
    let Some(lines) = part(said, "audit") else { return Some(outside(pc, title, runs(pc, "auditd"), "auditd", PART)) };
    let look = auditlog::read(lines);
    let wrong = look.wrong_passwords();
    let report = match look.state {
        _ if !look.writes => return Some(off(title, "auditd", PART)),
        None | Some(0) => return Some(Report::gap(title, tr!("The audit is off in the kernel.")).go(PART)),
        _ if !look.missing.is_empty() || !look.refused.is_empty() => Report::new(title, Mark::Warn, tr!("Some of what you chose isn't watched now")),
        _ if look.events.is_none() => Report::unknown(title, tr!("The audit is on, but its log can't be read.")),
        _ if wrong >= WRONG_PASSWORDS => Report::new(title, Mark::Warn, tr!("{n} wrong passwords in {span}", n = wrong, span = span(7 * DAY as i64))),
        _ => Report::new(title, Mark::Ok, tr!("The audit is on.")),
    };
    Some(report.go(PART))
}

fn audited(pc: &Pc, system: &System, said: Said) -> Option<Report> {
    const PART: &str = "SYSTEM AUDIT";
    let title = tr!("System audit");
    if !lynis::any(pc) {
        return Some(absent(pc, system, title, ("Lynis", "lynis"), tr!("Lynis says which settings of the system could be safer.")));
    }
    let Some(lines) = part(said, "lynis") else { return Some(locked(title, PART)) };
    let audit = lynis::read(lines);
    let of_then = audit.at < date(pc.now() - 180.0 * DAY, "%Y-%m-%d");
    let day = audit.at.get(..10).unwrap_or(&audit.at);
    let report = match (audit.score, audit.warnings.len()) {
        (None, _) if !audit.at.is_empty() => Report::gap(title, tr!("The last audit was stopped before its end.")),
        (None, _) => Report::gap(title, tr!("There was no audit yet. It takes about a minute, and only looks.")),
        (Some(_), 0) if of_then => Report::new(title, Mark::Info, tr!("The last audit was on {day}. Since then, much can have changed", day)),
        (Some(score), 0) => Report::new(title, Mark::Ok, tr!("Lynis warns of nothing, and gives {score} of 100 points", score)),
        (_, n) => {
            let list = audit.warnings.iter().map(|one| one.text.as_str()).collect::<Vec<_>>().join("\n");
            let what = match of_then {
                true => trn!("Lynis warned of {n} thing on {day}", "Lynis warned of {n} things on {day}", n, day),
                false => trn!("Lynis warns of {n} thing", "Lynis warns of {n} things", n),
            };
            let report = Report::new(title, Mark::Warn, what).details(list);
            Report { for_log: Some(String::new()), ..report } // only root can read its report
        }
    };
    Some(report.go(PART))
}

// ---------- in short --------------------------------------------------------------

/// All lines in short. What nobody has looked at must not seem fine.
pub fn verdict(all: &[Report]) -> String {
    let count = |fits: &dyn Fn(&Report) -> bool| all.iter().filter(|one| fits(one)).count();
    let left = [
        (count(&|one| one.cover == Cover::Later), (|n| tr!("not looked at yet: {n}", n)) as fn(usize) -> String),
        (count(&|one| one.cover == Cover::Locked), |n| tr!("only with your password: {n}", n)),
        (count(&|one| one.unknown), |n| tr!("couldn't be checked: {n}", n)),
        (count(&|one| one.cover == Cover::Nothing), |n| tr!("not covered: {n}", n)),
    ];
    let left: Vec<String> = left.into_iter().filter(|(n, _)| *n > 0).map(|(n, words)| words(n)).collect();
    let first = if looks::problems(all) == 0 && !left.is_empty() { tr!("nothing found in what was looked at") } else { looks::count(all) };
    [vec![first], left].concat().join("; ")
}

/// What the lines of an area come down to: a mark, and some words.
pub fn state(all: &[&Report]) -> (Option<Mark>, String) {
    let with = |cover| all.iter().filter(|one| one.cover == cover).count();
    let bad = all.iter().filter(|one| looks::is_problem(one)).count();
    let gaps = with(Cover::Nothing);
    let worst = if all.iter().any(|one| one.status == Mark::Fail) { Mark::Fail } else { Mark::Warn };
    match () {
        () if all.is_empty() => (None, String::new()),
        () if bad > 0 => (Some(worst), trn!("{n} thing to look at", "{n} things to look at", bad)),
        () if gaps == all.len() => (Some(Mark::Info), tr!("Not covered")),
        () if all.iter().any(|one| one.unknown) => (Some(Mark::Info), tr!("Not everything could be checked")),
        () if gaps > 0 => (Some(Mark::Info), trn!("Nothing found, {n} thing not covered", "Nothing found, {n} things not covered", gaps)),
        () if with(Cover::Later) > 0 => (Some(Mark::Info), tr!("Not all of it was looked at")),
        () if with(Cover::Locked) > 0 => (Some(Mark::Info), tr!("More with your password")),
        () => (Some(Mark::Ok), tr!("Nothing needs your attention")),
    }
}

#[cfg(test)]
mod tests;
