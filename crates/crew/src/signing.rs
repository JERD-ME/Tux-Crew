// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Secure Boot and the drivers that don't come with the kernel, above all NVIDIA's: who signed them, whether this PC trusts that, and what to do
//! when it doesn't. A driver that isn't trusted isn't loaded, and the screen stays black or has a low resolution, often right after an update.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crew_base::secret::Secret;
use crew_base::signing::{FORGET, LONGEST, REGISTER, SHORTEST, SIGN, certificates, is_fine_password, plain};

use crate::drivers::{self, is_nvidia_module};
use crate::hwinfo::{name_of, text};
use crate::pc::Pc;
use crate::step::Fix;
use crate::system::System;
use crate::text::{Version, printable};
use crate::tr;

/// The keys that the kernel trusts are asked from this.
const TOOL: &str = "mokutil";
/// Drivers per kernel that are looked at.
const MOST: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum State {
    /// The kernel has loaded it, or its key is one that this PC trusts.
    Trusted,
    /// Its key was registered here, and the PC asks about it at the next start.
    Waiting,
    /// The PC asks about some key at the next start, and only root can see about which.
    Maybe,
    /// It has a key that nobody has registered.
    Unknown,
    Unsigned,
    /// Signed, but the lists of trusted keys can't be read, or it comes from the distro and the kernel can know it anyway.
    Unsure,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Driver {
    pub name: String,
    pub kernel: String,
    /// The kernel that runs now, and not a newer one that is waiting for a restart.
    pub now: bool,
    pub signer: String,
    /// The serial number of the key.
    pub key: String,
    /// It is from the package of the driver, and its private half isn't kept here.
    pub of_package: bool,
    pub state: State,
}

impl Driver {
    pub fn is_nvidia(&self) -> bool {
        self.name.starts_with("nvidia")
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Look {
    /// None: the firmware doesn't say.
    pub on: Option<bool>,
    /// The kernel refuses drivers without a trusted signature.
    pub strict: bool,
    /// Keys can be registered: the PC starts with shim, and mokutil is here.
    pub shim: bool,
    pub tool: bool,
    /// The names of the keys that the PC asks about at its next start.
    pub waiting: Vec<String>,
    /// There is a request, but only the administrator can see which keys it is about.
    pub hidden: bool,
    pub drivers: Vec<Driver>,
    /// The NVIDIA driver can be built, and signed, on this PC.
    pub builds: bool,
}

/// Is there anything here that this is about?
pub fn any(pc: &Pc) -> bool {
    drivers::secure_boot_file(pc).is_some() && (pc.have("akmods") || pc.have("dkms") || !drivers::nvidia_kernels(pc).is_empty())
}

fn has_variable(pc: &Pc, start: &str) -> bool {
    pc.list("/sys/firmware/efi/efivars").iter().any(|file| name_of(file).starts_with(start))
}

/// Some systems start with a program that has its own list of trusted keys, next to that of the firmware.
fn has_shim(pc: &Pc) -> bool {
    pc.exists("/sys/firmware/efi/mok-variables") || has_variable(pc, "MokListRT-")
}

fn is_strict(pc: &Pc) -> bool {
    let locked = pc.word("/sys/kernel/security/lockdown");
    matches!(&pc.word("/sys/module/module/parameters/sig_enforce")[..], "Y" | "1") || locked.contains('[') && !locked.contains("[none]")
}

/// None: it can't be read.
fn asked(pc: &Pc, option: &str) -> Option<Vec<(String, String)>> {
    let (code, text) = pc.run_for(5.0, [TOOL, option]);
    (code == 0 || text.contains(" is empty")).then(|| certificates(&text))
}

/// Who signed this file, and the serial number of the key. "": nobody. None: it can't be read.
fn signer(pc: &Pc, file: &Path) -> Option<(String, String)> {
    let file = file.display().to_string();
    // everything at once would print the signature too, and that has hundreds of lines
    let field = |name: &str| {
        let (code, text) = pc.run_for(10.0, ["modinfo", "-F", name, &file]);
        (code == 0).then(|| text.lines().next().unwrap_or_default().trim().to_string())
    };
    let signer = printable(&field("signer")?, 100);
    if signer.is_empty() { Some(Default::default()) } else { Some((signer, plain(&field("sig_key")?).unwrap_or_default())) }
}

/// The drivers of this kernel that don't belong to it: the main one of NVIDIA, and all that were built here.
fn foreign(kernel: &Path) -> (Vec<String>, Option<String>) {
    let text = text(&kernel.join("modules.dep"));
    let files = || text.lines().filter_map(|row| Some(row.split_once(':')?.0));
    let is_foreign = |file: &&str| {
        let built = ["extra/", "updates/", "weak-updates/"].iter().any(|start| file.starts_with(start));
        is_nvidia_module(file) || built && !module_name(file).starts_with("nvidia")
    };
    let mut all: Vec<String> = files().filter(is_foreign).map(String::from).collect();
    all.sort_by_key(|file| (!is_nvidia_module(file), file.clone()));
    all.truncate(MOST);
    (all, files().find(|file| file.starts_with("kernel/") && !is_foreign(file)).map(String::from))
}

fn module_name(file: &str) -> &str {
    file.rsplit('/').next().and_then(|base| base.split_once(".ko")).map_or("", |(name, _)| name)
}

pub fn look(pc: &Pc, system: &System) -> Look {
    let (strict, shim, tool) = (is_strict(pc), has_shim(pc), pc.have(TOOL));
    let ask = |option: &str| if tool { asked(pc, option) } else { None };
    let (listed, new) = if shim { (ask("--list-enrolled"), ask("--list-new").unwrap_or_default()) } else { (Some(vec![]), vec![]) };
    let certain = tool && listed.is_some();
    let mut known = listed.unwrap_or_default();
    known.extend(ask("--db").unwrap_or_default());
    let numbers = |all: &[(String, String)]| all.iter().map(|(number, _)| number.clone()).collect::<BTreeSet<_>>();
    let (known, waiting) = (numbers(&known), numbers(&new));
    // until the next start, only root may read the request
    let hidden = shim && new.is_empty() && has_variable(pc, "MokNew-");
    let now = drivers::running(pc);
    let kernels: BTreeMap<String, _> = drivers::kernels(pc).into_iter().map(|folder| (name_of(&folder), folder)).collect();
    let newest = kernels.keys().max_by_key(|name| Version::of(name)).cloned();
    let loaded = pc.read("/proc/modules").unwrap_or_default();
    let is_loaded = |name: &str| loaded.lines().any(|line| line.split(' ').next() == Some(&name.replace('-', "_")));
    let mut found = vec![];
    for (kernel, folder) in kernels.iter().filter(|(name, _)| **name == now || Some(*name) == newest.as_ref()) {
        let (files, own) = foreign(folder);
        if files.is_empty() {
            continue;
        }
        let own = own.and_then(|file| signer(pc, &folder.join(file)));
        for file in files {
            let name = module_name(&file).to_string();
            let read = signer(pc, &folder.join(&file));
            let unread = read.is_none();
            let (signer, key) = read.unwrap_or_default();
            let of_kernel = own.as_ref().is_some_and(|(_, own)| !key.is_empty() && *own == key);
            let state = match () {
                () if *kernel == now && strict && is_loaded(if is_nvidia_module(&file) { "nvidia" } else { &name }) => State::Trusted,
                () if unread => State::Unsure,
                () if signer.is_empty() => State::Unsigned,
                () if of_kernel || known.contains(&key) => State::Trusted,
                () if waiting.contains(&key) => State::Waiting,
                () if !certain || file.starts_with("kernel/") => State::Unsure,
                () if hidden => State::Maybe,
                () => State::Unknown,
            };
            let of_package = crew_base::signing::is_of_package(pc, &key);
            found.push(Driver { name, kernel: kernel.clone(), now: *kernel == now, signer, key, of_package, state });
        }
    }
    Look {
        on: drivers::secure_boot_file(pc),
        strict,
        shim,
        tool,
        waiting: new.into_iter().map(|(number, name)| if name.is_empty() { number } else { name }).collect(),
        hidden,
        drivers: found,
        builds: drivers::fix_fits(pc, system),
    }
}

impl Look {
    /// Does the PC ask about a key at its next start?
    pub fn waits(&self) -> bool {
        self.hidden || !self.waiting.is_empty()
    }

    /// Would the kernel refuse a driver without a trusted key?
    fn matters(&self) -> bool {
        self.on == Some(true) && self.strict
    }

    /// The first driver that can be helped, with that of NVIDIA first.
    pub fn wants_a_key(&self) -> Option<&Driver> {
        self.drivers.iter().filter(|one| one.state == State::Unknown).max_by_key(|one| one.is_nvidia())
    }

    pub fn wants_a_signature(&self) -> bool {
        self.builds && self.drivers.iter().any(|one| one.is_nvidia() && one.state == State::Unsigned)
    }

    /// What this comes down to, and whether something should be done.
    pub fn result(&self) -> (String, bool) {
        let bad = |state: State| self.drivers.iter().find(|one| one.state == state);
        match () {
            () if self.on.is_none() => (tr!("The firmware of this PC doesn't say whether Secure Boot is on."), false),
            () if self.drivers.is_empty() => (tr!("All drivers here come with the kernel, so there is nothing to sign."), false),
            () if self.waits() => {
                (tr!("A key is waiting. Restart the PC and agree on the blue screen, as described below. Until then, nothing changes."), true)
            }
            () if self.on == Some(false) => {
                (tr!("Secure Boot is off, so drivers start without a signature. What is below only matters when you turn it on."), false)
            }
            () if !self.strict => {
                (tr!("Secure Boot is on, but this kernel also loads drivers without a trusted signature. There is nothing to do."), false)
            }
            () => match (bad(State::Unsigned), bad(State::Unknown)) {
                (Some(one), _) => (
                    tr!("Secure Boot is on, and {name} has no signature. The kernel {kernel} refuses it.", name = shown(one), kernel = one.kernel),
                    true,
                ),
                (_, Some(one)) => (
                    tr!(
                        "Secure Boot is on, and {name} is signed with a key that this PC doesn't trust yet. The kernel {kernel} refuses it.",
                        name = shown(one),
                        kernel = one.kernel
                    ),
                    true,
                ),
                _ if bad(State::Unsure).is_some() => (tr!("Secure Boot is on. Not all keys could be checked, see below."), false),
                _ => (tr!("Secure Boot is on, and this PC trusts all drivers here."), false),
            },
        }
    }

    /// The same for the page "What's wrong?" and the check of the drivers: only if NVIDIA's driver is refused. what: the kernel that it is about.
    pub fn refuses_nvidia(&self) -> Option<&Driver> {
        self.drivers
            .iter()
            .find(|one| self.matters() && one.is_nvidia() && matches!(one.state, State::Unsigned | State::Unknown | State::Waiting | State::Maybe))
    }
}

/// What the driver is called for people.
pub fn shown(driver: &Driver) -> String {
    if driver.is_nvidia() { tr!("the NVIDIA driver") } else { tr!("the driver {name}", name = printable(&driver.name, 60)) }
}

/// A line about it.
pub fn about(driver: &Driver) -> String {
    let words = match driver.state {
        State::Trusted if driver.signer.is_empty() => tr!("The kernel has loaded it."),
        State::Trusted => tr!("Signed by {who}. This PC trusts that key.", who = driver.signer),
        State::Waiting => tr!("Signed by {who}. The PC asks at its next start whether to trust that key.", who = driver.signer),
        State::Maybe => tr!(
            "Signed by {who}. This PC doesn't trust that key yet. It asks about a key at its next start, and only the administrator can see whether it is this one. If you have registered it, it is.",
            who = driver.signer
        ),
        State::Unknown => tr!("Signed by {who}. This PC doesn't trust that key.", who = driver.signer),
        State::Unsigned => tr!("Not signed."),
        State::Unsure if driver.signer.is_empty() => tr!("Its signature couldn't be read."),
        State::Unsure => tr!("Signed by {who}. Whether this PC trusts that key couldn't be checked.", who = driver.signer),
    };
    let kernel =
        if driver.now { tr!("kernel {name}, running", name = driver.kernel) } else { tr!("kernel {name}, at the next start", name = driver.kernel) };
    format!("{words} ({kernel})")
}

/// What happens at the next start, as a list to photograph.
pub fn steps() -> [String; 6] {
    [
        tr!("1. Restart the PC. A blue screen with the title “UEFI key management” appears before the system starts. Press a key within 10 seconds."),
        tr!("2. In the list “Perform MOK management”, choose “Enroll MOK”, then “Continue”, then “Yes”."),
        tr!("3. Type the password that you chose here, and press Enter. The screen shows nothing while you type."),
        tr!("4. Choose “Reboot”."),
        tr!("The screen is in English and uses an American keyboard. Move with the arrow keys."),
        tr!("If you missed it, the PC starts as before, and the key isn't registered. Then do it here once more."),
    ]
}

/// Builds the driver again with a signature.
pub fn sign() -> Fix {
    let note = [
        tr!(
            "The driver is built again for the running and the newest kernel, and signed with a key that belongs to this PC. If there is no key yet, one is made."
        ),
        tr!("That can take 10 minutes. If the list then says that the PC doesn't trust the key yet, press “Register its key…” before you restart."),
        tr!("Don't turn the PC off while the driver and boot image are rebuilt."),
    ];
    let fine = tr!("Done. If the list says that this PC doesn't trust the key yet, register it before you restart.");
    Fix { record: "tool".into(), group: String::new(), fine, ..Fix::admin(SIGN, tr!("Sign the NVIDIA driver"), note.join("\n")) }
}

/// Asks the PC to trust the key of this driver from the next start on.
pub fn register(look: &Look, driver: &Driver, password: &Secret, again: &Secret) -> Result<Fix, String> {
    if !look.shim {
        return Err(tr!("This PC doesn't start with shim, so it has no list for such keys."));
    }
    if driver.key.is_empty() {
        return Err(tr!("The number of the key couldn't be read."));
    }
    if !is_fine_password(password.bare()) {
        return Err(tr!(
            "Take {from} to {to} small letters and digits, such as a word and a number. The blue screen uses an American keyboard, so others could end up as something else.",
            from = SHORTEST,
            to = LONGEST
        ));
    }
    if password != again {
        return Err(tr!("The two passwords aren't the same."));
    }
    let note = [
        tr!(
            "The PC gets a request to trust the key “{who}”. Everything that is signed with it can then run as part of the kernel.",
            who = driver.signer
        ),
        if driver.of_package {
            tr!(
                "This key is from the package that the driver came with. Whoever has its private half, such as the makers of that package, can sign parts of the kernel for this PC. Only go on if you trust them."
            )
        } else {
            tr!(
                "The private half of the key is on this PC, and only the administrator can read it. Somebody who is administrator here can sign drivers with it."
            )
        },
        tr!(
            "Once you have agreed, the PC trusts this key until it is taken out again with “mokutil --delete”, also when the driver or this Linux is gone."
        ),
        tr!("Nothing changes until the next start. Then:"),
    ];
    let note = note.into_iter().chain(steps()).collect::<Vec<_>>().join("\n");
    let action = format!("{REGISTER} {} {}", driver.key, password.word());
    Ok(Fix { record: "tool".into(), group: String::new(), ..Fix::admin(action, tr!("Register the key of the driver"), note) })
}

pub fn forget(look: &Look) -> Fix {
    let mut note = tr!("The PC then doesn't ask about the key at its next start, and doesn't trust it.");
    if look.waiting.is_empty() {
        note += &format!("\n{}", tr!("This holds for all keys that are waiting. Which these are can't be seen before the next start."));
    } else {
        note += &format!("\n{}", tr!("This holds for all keys that are waiting: {names}", names = look.waiting.join(", ")));
    }
    Fix { record: "tool".into(), group: String::new(), ..Fix::admin(FORGET, tr!("Take back the request"), note) }
}

#[cfg(any(test, feature = "testing"))]
pub mod samples {
    pub use crew_base::signing::samples::certificate;

    use super::*;

    pub const KERNEL: &str = "7.1.2-300.fc45.x86_64";
    pub const NEWER: &str = "7.1.4-300.fc45.x86_64";
    const OWN: &str = "53:2C:88";
    pub const KEY: &str = "0A:A7:BF";

    /// Secure Boot is on. signer: of NVIDIA's driver for the newer kernel, or "". enrolled and new: what mokutil lists.
    pub fn pc(pc: Pc, signer: &str, enrolled: &str, new: &str) -> Pc {
        pc.put("/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c", [6, 0, 0, 0, 1]);
        pc.put("/sys/firmware/efi/efivars/MokListRT-605dab50-e046-4300-abb6-3dd810dd8b23", [6, 0, 0, 0, 1]);
        pc.put("/sys/kernel/security/lockdown", "none [integrity] confidentiality\n");
        pc.put("/proc/sys/kernel/osrelease", format!("{KERNEL}\n"));
        pc.put("/proc/modules", "nvidia_drm 1 0 - Live 0x0\nnvidia 2 1 nvidia_drm, Live 0x0 (POE)\n");
        for kernel in [KERNEL, NEWER] {
            let rows = "kernel/fs/ext4/ext4.ko.xz: kernel/fs/jbd2/jbd2.ko.xz\nextra/nvidia/nvidia.ko.xz:\nextra/nvidia/nvidia-drm.ko.xz: extra/nvidia/nvidia.ko.xz\n";
            pc.put(&format!("/usr/lib/modules/{kernel}/modules.dep"), rows);
        }
        let (signer, enrolled, new) = (signer.to_string(), enrolled.to_string(), new.to_string());
        pc.programs(&[("mokutil", 0, ""), ("modinfo", 0, "")]).answers(move |cmd| {
            let last = *cmd.last()?;
            Some((
                0,
                match (cmd[0], cmd.get(2).copied()) {
                    ("mokutil", _) if last == "--list-enrolled" => enrolled.clone(),
                    ("mokutil", _) if last == "--list-new" => new.clone(),
                    ("mokutil", _) => String::new(),
                    ("modinfo", Some("signer")) if last.contains("ext4") => "Example kernel signing key\n".into(),
                    ("modinfo", Some("sig_key")) if last.contains("ext4") => format!("{OWN}\n"),
                    ("modinfo", Some("signer")) => format!("{signer}\n"),
                    ("modinfo", Some("sig_key")) if !signer.is_empty() => format!("{KEY}\n"),
                    _ => return None,
                },
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::samples::*;
    use super::*;

    fn seen(signer: &str, enrolled: &str, new: &str) -> Look {
        let folder = tempfile::tempdir().unwrap();
        let pc = samples::pc(Pc::pretend(folder.path()), signer, enrolled, new);
        look(&pc, &System { has_nvidia: true, ..System::default() })
    }

    fn states(look: &Look) -> Vec<(&str, State)> {
        look.drivers.iter().map(|one| (&one.kernel[..], one.state)).collect()
    }

    #[test]
    fn after_an_update_the_newer_kernel_refuses_it() {
        let look = seen("box_17", "", "");
        assert_eq!(states(&look), [(KERNEL, State::Trusted), (NEWER, State::Unknown)]);
        let (words, bad) = look.result();
        assert!(
            bad && words
                == format!(
                    "Secure Boot is on, and the NVIDIA driver is signed with a key that this PC doesn't trust yet. The kernel {NEWER} refuses it."
                ),
            "{words}"
        );
        assert_eq!(look.refuses_nvidia().map(|one| &one.kernel[..]), Some(NEWER));
        assert_eq!(look.wants_a_key().map(|one| &one.key[..]), Some("AA7BF"));
        assert!(about(look.wants_a_key().unwrap()).starts_with("Signed by box_17. This PC doesn't trust that key."));
    }

    #[test]
    fn registered_waiting_or_not_signed() {
        let look = seen("box_17", &certificate(KEY, "box_17"), "");
        assert_eq!((states(&look)[1].1, look.result().1, look.refuses_nvidia()), (State::Trusted, false, None));
        let look = seen("box_17", "", &certificate(KEY, "box_17"));
        assert_eq!((states(&look)[1].1, &look.waiting[..], look.result().1), (State::Waiting, &["box_17".to_string()][..], true));
        let look = seen("", "", "");
        assert_eq!(states(&look), [(KERNEL, State::Trusted), (NEWER, State::Unsigned)]);
        assert!(look.result().0.contains("has no signature"));
        assert!(!look.wants_a_signature()); // nothing here can build it
    }

    #[test]
    fn a_request_that_only_root_can_read() {
        let folder = tempfile::tempdir().unwrap();
        let pc = samples::pc(Pc::pretend(folder.path()), "box_17", "", "");
        pc.put("/sys/firmware/efi/efivars/MokNew-605dab50-e046-4300-abb6-3dd810dd8b23", [6, 0, 0, 0, 1]);
        let look = look(&pc, &System::default());
        assert_eq!((states(&look)[1].1, look.waits(), look.wants_a_key()), (State::Maybe, true, None));
        assert!(about(&look.drivers[1]).contains("only the administrator can see whether it is this one"));
        assert!(look.result().0.starts_with("A key is waiting."));
        assert!(forget(&look).note.contains("can't be seen before the next start"));
    }

    #[test]
    fn without_the_list_nothing_is_claimed() {
        let folder = tempfile::tempdir().unwrap();
        let pc = samples::pc(Pc::pretend(folder.path()), "box_17", "", "");
        pc.put("/proc/modules", "");
        let answers = |cmd: &[&str]| match cmd[0] {
            "mokutil" => Some((1, "Failed to read MokListRT".into())),
            "modinfo" => Some((0, if cmd[3].contains("ext4") { "11\n" } else { "22\n" }.into())),
            _ => None,
        };
        let one = look(&pc.clone().answers(answers), &System::default());
        assert!(one.drivers.iter().all(|one| one.state == State::Unsure && !one.signer.is_empty()) && !one.result().1, "{one:?}");
        let none = look(&pc.programs(&[("mokutil", 0, ""), ("modinfo", 1, "")]), &System::default());
        assert!(none.drivers.iter().all(|one| one.state == State::Unsure && one.signer.is_empty()), "{none:?}");
    }

    #[test]
    fn where_nothing_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let pc = samples::pc(Pc::pretend(folder.path()), "", "", "");
        assert!(any(&pc));
        pc.put("/sys/kernel/security/lockdown", "[none] integrity confidentiality\n");
        let (words, bad) = look(&pc, &System::default()).result();
        assert!(!bad && words.contains("also loads drivers without a trusted signature"), "{words}");
        pc.put("/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c", [6, 0, 0, 0, 0]);
        let look = look(&pc, &System::default());
        assert!(look.result().0.starts_with("Secure Boot is off") && look.refuses_nvidia().is_none());
        assert!(!any(&Pc::pretend(tempfile::tempdir().unwrap().path())));
    }

    #[test]
    fn what_mokutil_prints() {
        let text = samples::certificate(KEY, "box_17")
            + "\n[key 2]\nCertificate:\n        Serial Number: 1234 (0x4d2)\n        Subject: CN = Example Secure Boot CA\n";
        let all = [("AA7BF".to_string(), "box_17".to_string()), ("4D2".into(), "Example Secure Boot CA".into())];
        assert_eq!(certificates(&text), all);
        assert_eq!(certificates("MokListRT is empty\n"), []);
    }

    #[test]
    fn registering_a_key() {
        let look = seen("box_17", "", "");
        let driver = look.wants_a_key().unwrap();
        let [good, other, bad] = ["green2lion", "green3lion", "Grün"].map(Secret::new);
        let fix = register(&look, driver, &good, &good).unwrap();
        assert!(fix.id.starts_with("register-key AA7BF ") && !fix.id.contains("green") && fix.note.contains("Enroll MOK"), "{}", fix.id);
        let says = |of_package| register(&look, &Driver { of_package, ..driver.clone() }, &good, &good).unwrap().note;
        assert!(says(false).contains("The private half of the key is on this PC") && says(true).contains("Only go on if you trust them"));
        assert!(register(&look, driver, &good, &other).unwrap_err().contains("aren't the same"));
        assert!(register(&look, driver, &bad, &bad).unwrap_err().contains("small letters and digits"));
        assert!(register(&Look { shim: false, ..look.clone() }, driver, &good, &good).unwrap_err().contains("shim"));
    }
}
