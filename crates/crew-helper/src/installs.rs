// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Installing packages from the sources that are set up. What comes with them is worked out and shown first. Nothing is ever removed for it.

use std::collections::BTreeSet;

use crew_base::ended;
use crew_base::sandboxes::is_remote;
use crew_base::system::Pm;

use crate::helper::{CHANGED, Helper, List, Step, WRONG};
use crate::removals::{Package, sound, table, trouble};
use crate::run::{How, Said};
use crate::uninstall::{attribute, is_package, zypper_trouble};
use crate::updates::{download, zypper_did};

/// So often the package manager is asked which of the packages is the one that can't be installed.
const TRIES: usize = 60;
/// Seconds for a trial run.
const LISTS: f64 = 600.0;
/// Without it, apt takes a name with a dot or a plus for a pattern when there is no such package, and installs all that fit.
const EXACT: &str = "APT::Cmd::Pattern-Only=true";
const NO_ANSWER: &str = "Nothing could be looked up: the package manager gave no answer, or couldn't reach its sources.";
/// Files of settings that somebody has changed stay as they are.
pub const KEEP_SETTINGS: [&str; 4] = ["-o", "Dpkg::Options::=--force-confdef", "-o", "Dpkg::Options::=--force-confold"];

/// What an installation would do.
#[derive(Debug, Default, PartialEq)]
struct Plan {
    new: Vec<Package>,
    /// Is there already, and gets another version.
    other: Vec<Package>,
    /// Goes because one of the new ones takes its place.
    gone: Vec<Package>,
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    New,
    Other,
    Gone,
    Off,
}

impl Plan {
    fn put(&mut self, part: Part, package: Package) {
        let list = match part {
            Part::New => &mut self.new,
            Part::Other => &mut self.other,
            Part::Gone => &mut self.gone,
            Part::Off => return,
        };
        if !list.contains(&package) {
            list.push(package);
        }
    }

    /// None as soon as one of them can't be a package.
    fn sound(self) -> Option<Plan> {
        Some(Plan { new: sound(self.new)?, other: sound(self.other)?, gone: sound(self.gone)? })
    }

    fn lines(&self) -> Vec<String> {
        let other = self.other.iter().map(|p| format!("# {} changes to version {}.", p.name, p.more));
        let gone = self.gone.iter().map(|p| format!("# {} goes, because one of the new packages takes its place.", p.name));
        self.new.iter().map(Package::line).chain(other).chain(gone).collect()
    }

    /// All that changes, in a form that can be compared.
    fn names(&self) -> Vec<String> {
        let marked = |sign: &str, list: &[Package]| list.iter().map(|p| format!("{sign}{}", p.name)).collect::<Vec<_>>();
        [marked("", &self.new), marked("~", &self.other), marked("-", &self.gone)].concat()
    }
}

/// The table that dnf prints before it asks. None: it has a row that can't be read.
fn dnf_plan(text: &str) -> Option<Plan> {
    let (mut plan, mut part, mut held, mut above) = (Plan::default(), Part::Off, None, "");
    let whole = |name: &str, arch: &str, version: &str| {
        let version = version.split_once(':').map_or(version, |(_, version)| version);
        (format!("{name}-{version}.{arch}"), version.to_string())
    };
    for line in text.lines() {
        if line.starts_with("Transaction Summary") {
            part = Part::Off;
        } else if line.starts_with(|c: char| c.is_ascii_uppercase()) && line.ends_with(':') {
            part = match line.split([' ', ':']).next().unwrap_or_default() {
                "Installing" | "Reinstalling" => Part::New,
                "Upgrading" | "Downgrading" => Part::Other,
                "Removing" => Part::Gone,
                _ => Part::Off,
            };
        } else if part != Part::Off {
            let mut words: Vec<&str> = line.split_whitespace().collect();
            match words[..] {
                [] => continue,
                ["replacing", name, arch, version, _, ..] => {
                    if name != above {
                        plan.put(Part::Gone, Package::new(whole(name, arch, version).0, "")); // dnf 5
                    }
                    continue;
                }
                ["replacing", name, version] => {
                    let (name, arch) = name.rsplit_once('.')?;
                    if name != above {
                        plan.put(Part::Gone, Package::new(whole(name, arch, version).0, "")); // dnf 4
                    }
                    continue;
                }
                [name] => {
                    held = Some(name); // dnf 4 puts the rest of the row on the next line when the name is long
                    continue;
                }
                _ => words.splice(..0, held.take()),
            };
            let [name, arch, version, _, ..] = words[..] else { return None };
            above = name;
            let (full, version) = whole(name, arch, version);
            // a rule for what may go has to know which one exactly it is
            plan.put(part, if part == Part::Gone { Package::new(full, "") } else { Package::new(name, version) });
        }
    }
    if held.is_some() { None } else { plan.sound() }
}

/// What apt says in a trial run.
fn apt_plan(text: &str) -> Option<Plan> {
    let mut plan = Plan::default();
    for line in text.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        let version = || words.iter().find_map(|w| w.strip_prefix('(')).unwrap_or_default().trim_end_matches(')');
        match words[..] {
            ["Inst", name, now, ..] if now.starts_with('[') => plan.put(Part::Other, Package::new(name, version())),
            ["Inst", name, ..] => plan.put(Part::New, Package::new(name, version())),
            ["Remv" | "Purg", name, ..] => plan.put(Part::Gone, Package::new(name, "")),
            _ => {}
        }
    }
    plan.sound()
}

fn zypper_plan(text: &str) -> Option<Plan> {
    let (mut plan, mut part) = (Plan::default(), Part::Off);
    for line in text.lines() {
        if let Some(name) = line.trim().strip_prefix("<to-") {
            part = match name {
                _ if name.ends_with("/>") => Part::Off,
                _ if name.starts_with("install") => Part::New,
                _ if name.starts_with("remove") => Part::Gone,
                _ => Part::Other,
            };
        } else if line.trim().starts_with("</to-") {
            part = Part::Off;
        } else if line.starts_with("<solvable type=\"package\"")
            && let Some(name) = attribute(line, "name")
        {
            plan.put(part, Package::new(name, attribute(line, "edition").unwrap_or_default()));
        }
    }
    plan.sound()
}

/// What to install, and from where, if not from anywhere.
struct Wish<'a> {
    from: Option<&'a str>,
    names: Vec<&'a str>,
    /// One of the sources couldn't be read just now, and the package can be in there.
    unread: bool,
}

impl<'a> Wish<'a> {
    fn read(h: &Helper, words: &[&'a str]) -> Result<Wish<'a>, i32> {
        let (from, names) = match words {
            [first, rest @ ..] if first.starts_with("from=") => (first.strip_prefix("from="), rest),
            _ => (None, words),
        };
        // apt takes a minus at the end for the wish to remove it
        let fine = !names.is_empty() && names.iter().all(|name| is_package(name) && !name.ends_with('-'));
        if !fine || !from.is_none_or(|from| is_remote(from) && h.pm == Pm::Zypper) {
            return h.end(WRONG, "Refused: that isn't a package.");
        }
        Ok(Wish { from, names: names.to_vec(), unread: false })
    }

    fn key(&self) -> String {
        format!("install {} {}", self.from.unwrap_or_default(), self.names.join(" "))
    }

    fn with(&self, names: &[&'a str]) -> Wish<'a> {
        Wish { from: self.from, names: names.to_vec(), unread: self.unread }
    }

    fn zypper<'b>(&'b self, how: &[&'b str]) -> Vec<&'b str> {
        let from = self.from.map(|from| ["--from", from, "--allow-vendor-change"]);
        let start = ["zypper", "--non-interactive"];
        start.iter().chain(how).copied().chain(from.into_iter().flatten()).chain(["-t", "package", "--"]).chain(self.names.iter().copied()).collect()
    }

    /// A trial run.
    fn plan(&self, h: &Helper) -> Result<Plan, No> {
        // it can begin with loading all lists
        let how = How { join: true, wide: true, limit: LISTS, ends_with_pc: true, ..How::default() };
        let ask = |cmd: &[&str]| h.ask_how(&[cmd, &self.names].concat(), how);
        match h.pm {
            Pm::Dnf => {
                let said = ask(&["dnf", "install", "--assumeno"]);
                let text = said.text();
                if said.silent() {
                    return Err(No::of(&said));
                }
                if text.lines().any(|l| l.starts_with("Installing") || l.starts_with("Upgrading") || l.starts_with("Downgrading")) {
                    return dnf_plan(&text).ok_or_else(|| No::of(&said));
                }
                if text.to_lowercase().contains("nothing to do") { Ok(Plan::default()) } else { Err(No::of(&said)) }
            }
            Pm::Apt => {
                let said = ask(&["apt-get", "-s", "--no-remove", "-o", EXACT, "install", "--"]);
                let plan = if said.worked() { apt_plan(&said.text()) } else { None };
                plan.ok_or_else(|| No::of(&said))
            }
            Pm::Pacman => {
                // a warning beside the answer is no package
                let cmd = [&["pacman", "-S", "--needed", "--print", "--print-format", "%n  %v", "--"], &self.names[..]].concat();
                let said = h.ask_how(&cmd, How { join: false, ..how });
                let new = if said.worked() { table(&said.text()) } else { None };
                let new = new.ok_or_else(|| No::of(&said))?;
                // in a trial run, pacman doesn't look whether they get along with each other and with what is here
                match clashes(h, &new) {
                    of if of.is_empty() => Ok(Plan { new, ..Plan::default() }),
                    of => Err(No { text: of.iter().flat_map(|(_, why)| [why, "\n"]).collect::<String>().into(), of, all: false }),
                }
            }
            Pm::Zypper => {
                let said = h.ask_how(&self.zypper(&["--xmlout", "install", "--dry-run"]), how);
                let text = said.text();
                if !zypper_did(said.code) || !text.contains("<install-summary") {
                    let no = No::of(&said);
                    return Err(if said.silent() { no } else { No { text: zypper_trouble(&text), ..no } });
                }
                zypper_plan(&text).ok_or_else(|| No::of(&said))
            }
            Pm::None => Err(No::default()),
        }
    }

    /// The names of those that can be installed, and what the package manager says about each of the others.
    fn possible(&self, h: &Helper, tries: &mut usize, bad: &mut Vec<(&'a str, Vec<u8>)>) -> Vec<&'a str> {
        let no = match self.plan(h) {
            Ok(_) => return self.names.clone(),
            Err(no) => no,
        };
        if no.all {
            *tries = 0; // the next question would end in the same way
            bad.extend(self.names.iter().map(|name| (*name, vec![])));
            return vec![];
        }
        // most package managers name all those at once that they don't know. The search below is for the others
        let text = String::from_utf8_lossy(&no.text);
        let unknown: BTreeSet<&str> = text.lines().filter_map(unknown_in).flatten().collect();
        let nowhere = if self.unread || is_offline(&text) { "No source that could be read has it." } else { "No source has it." };
        // apt takes a plus at the end for the wish to install it, when there is no such package
        let short = |name: &'a str| name.strip_suffix('+').filter(|_| h.pm == Pm::Apt);
        let reason = |name: &'a str| {
            let told = no.of.iter().find(|(one, _)| one == name).map(|(_, why)| why.as_bytes().to_vec());
            let gone = unknown.contains(name) || short(name).is_some_and(|short| unknown.contains(short));
            told.or_else(|| gone.then(|| nowhere.into()))
        };
        let found: Vec<(&str, Vec<u8>)> = self.names.iter().filter_map(|name| Some((*name, reason(name)?))).collect();
        if let ([name], []) = (&self.names[..], &found[..]) {
            bad.push((name, no.text));
            return vec![];
        }
        if !found.is_empty() {
            let known: Vec<&str> = self.names.iter().copied().filter(|name| !found.iter().any(|(gone, _)| gone == name)).collect();
            bad.extend(found);
            return if known.is_empty() { vec![] } else { self.with(&known).possible(h, tries, bad) };
        }
        let (one, two) = self.names.split_at(self.names.len() / 2);
        let mut good = vec![];
        for part in [one, two] {
            if *tries == 0 || h.ending() {
                bad.extend(part.iter().map(|name| (*name, vec![])));
                continue;
            }
            *tries -= 1;
            good.extend(self.with(part).possible(h, tries, bad));
        }
        good
    }

    /// Nothing that matters may go for it, not even when something else takes its place.
    fn checked(&self, h: &Helper) -> Result<Result<Plan, No>, i32> {
        let plan = match self.plan(h) {
            Ok(plan) => plan,
            Err(no) => return Ok(Err(no)),
        };
        if plan.gone.is_empty() {
            return Ok(Ok(plan));
        }
        if let Some(bad) = h.vital_among(&plan.gone) {
            return h.end(ended::FAILED, format!("Refused: this would replace important parts of the system: {bad}."));
        }
        h.spare_packages(&plan.gone)?;
        Ok(Ok(plan))
    }
}

/// Why a trial run gave no list.
#[derive(Debug, Default)]
struct No {
    /// What the package manager says.
    text: Vec<u8>,
    /// Those of the packages that are known to be at fault, each with the reason.
    of: Vec<(String, String)>,
    /// It isn't about a package: there was no answer, or no way to the sources.
    all: bool,
}

impl No {
    fn of(said: &Said) -> No {
        let text = trouble(said);
        let words = String::from_utf8_lossy(&text);
        let offline = is_offline(&words) && !words.lines().any(|line| unknown_in(line).is_some());
        No { all: said.silent() || offline, of: vec![], text }
    }
}

/// What pacman says about a package.
#[derive(Debug, Default, PartialEq)]
struct Facts {
    name: String,
    provides: Vec<String>,
    /// Only those that mean every version.
    conflicts: Vec<String>,
}

fn facts(text: &str) -> Vec<Facts> {
    let mut found: Vec<Facts> = vec![];
    for line in text.lines() {
        // the lines of a longer value begin with a space
        let Some((key, value)) = line.split_once(" : ").filter(|_| !line.starts_with(' ')) else { continue };
        let words = || value.split_whitespace().filter(|word| *word != "None");
        match (key.trim(), found.last_mut()) {
            ("Name", _) => found.push(Facts { name: value.trim().into(), ..Facts::default() }),
            ("Provides", Some(last)) => last.provides = words().map(|word| word.split('=').next().unwrap_or(word).into()).collect(),
            ("Conflicts With", Some(last)) => last.conflicts = words().filter(|word| !word.contains(['<', '>', '='])).map(String::from).collect(),
            _ => {}
        }
    }
    found
}

/// Those of the new packages that can't be on the PC together with another one, which pacman only finds out when it installs them.
fn clashes(h: &Helper, new: &[Package]) -> Vec<(String, String)> {
    let here = facts(&h.ask(&["pacman", "-Qi"]).text());
    let names: Vec<&str> = new.iter().map(|p| p.name.as_str()).collect();
    let mut coming = if names.is_empty() { vec![] } else { facts(&h.ask(&[&["pacman", "-Si", "--"], &names[..]].concat()).text()) };
    coming.retain(|p| names.contains(&&p.name[..]));
    let bars = |a: &Facts, b: &Facts| a.name != b.name && a.conflicts.iter().any(|name| *name == b.name || b.provides.contains(name));
    let clash = |a: &Facts, b: &Facts| bars(a, b) || bars(b, a);
    let stays = |p: &&Facts| !names.contains(&&p.name[..]);
    let mut found: Vec<(String, String)> = vec![];
    for (n, one) in coming.iter().enumerate() {
        let gone = |name: &str| found.iter().any(|(gone, _)| gone == name);
        let why = match here.iter().filter(stays).find(|other| clash(one, other)) {
            Some(other) => Some(format!("{} is in conflict with {}, which is installed.", one.name, other.name)),
            None => {
                let other = coming[..n].iter().find(|other| !gone(&other.name) && clash(one, other));
                other.map(|other| format!("{} is in conflict with {}, which would be installed, too.", one.name, other.name))
            }
        };
        if let Some(why) = why.filter(|_| !gone(&one.name)) {
            found.push((one.name.clone(), why));
        }
    }
    found
}

/// apt and pacman don't look for newer lists by themselves. Says whether all could be loaded.
fn lists(h: &Helper) -> Result<bool, i32> {
    match h.pm {
        // an old list names versions that can't be loaded any more. If this fails, those that are there have to do
        Pm::Apt => {
            let how = How { join: true, limit: LISTS, ends_with_pc: true, ..How::default() };
            return Ok(h.ask_how(&["apt-get", "update", "-o", "APT::Update::Error-Mode=any"], how).worked());
        }
        Pm::Pacman => {
            let there = h.pc.list("/var/lib/pacman/sync").iter().any(|file| file.extension().is_some_and(|end| end == "db"));
            if !there {
                return h.end(ended::FAILED, "pacman has no lists of packages yet. Install the updates first.");
            }
        }
        _ => {}
    }
    Ok(true)
}

/// The packages of a line that says that no source has them. dnf 5, dnf 4, apt, pacman, zypper.
fn unknown_in(line: &str) -> Option<Vec<&str>> {
    const BEHIND: [&str; 5] =
        ["No match for argument:", "Unable to find a match:", "Unable to locate package ", "target not found:", "No provider of "];
    const BEFORE: [&str; 2] = ["has no installation candidate", "not found in package names"];
    let behind = BEHIND.iter().find_map(|words| line.split_once(words)).map(|(_, names)| words_in(names).collect());
    behind.or_else(|| BEFORE.iter().find_map(|words| line.split_once(words)).map(|(names, _)| words_in(names).last().into_iter().collect()))
}

/// Was there no way to one of the sources?
fn is_offline(text: &str) -> bool {
    const WORDS: [&str; 7] = [
        "curl error",
        "could not resolve host",
        "couldn't resolve host",
        "failed to download metadata",
        "cannot download repomd",
        "download (curl) error",
        "network is unreachable",
    ];
    let text = text.to_lowercase();
    WORDS.iter().any(|words| text.contains(words))
}

fn words_in(line: &str) -> impl Iterator<Item = &str> {
    line.split(|c: char| c.is_whitespace() || "'\",:;()<>".contains(c)).filter(|word| !word.is_empty())
}

/// What a package manager says, without what it says each time.
fn sentences(text: &[u8]) -> Vec<String> {
    const USUAL: [&str; 9] = [
        "Updating and loading repositories",
        "Repositories loaded",
        "Last metadata expiration check",
        "Failed to resolve the transaction:",
        "You can try to add to command line:",
        "--skip-",
        "Reading package lists",
        "Building dependency tree",
        "Reading state information",
    ];
    let text = String::from_utf8_lossy(text);
    text.lines().map(str::trim).filter(|line| !line.is_empty() && !USUAL.iter().any(|usual| line.starts_with(usual))).map(String::from).collect()
}

/// preview-install [from=SOURCE] <package>... Lines with "# " are remarks for the user.
pub fn preview_install(h: &mut Helper, words: &[&str]) -> Step {
    h.alone()?;
    let mut wish = Wish::read(h, words)?;
    if h.pm == Pm::None {
        return h.unsupported();
    }
    h.known_list()?;
    let key = wish.key();
    h.shown.take(&key);
    wish.unread = !lists(h)?;
    let (mut names, mut bad) = (wish.names.clone(), vec![]);
    let plan = match wish.checked(h)? {
        Ok(plan) => plan,
        Err(no) if no.all => {
            h.out.lines(sentences(&no.text));
            return h.end(ended::FAILED, NO_ANSWER);
        }
        Err(no) if names.len() == 1 => {
            h.say(format!("{} can't be installed:", names[0]));
            h.out.lines(sentences(&no.text));
            return Err(ended::FAILED);
        }
        Err(_) => {
            names = wish.possible(h, &mut TRIES.clone(), &mut bad);
            let plan = if names.is_empty() { Err(No::default()) } else { wish.with(&names).checked(h)? };
            let nothing = plan.as_ref().is_ok_and(|plan| plan.names().is_empty());
            match plan {
                Ok(plan) if !nothing => plan,
                no => {
                    h.say(if nothing { "Nothing is left to install:" } else { "These packages can't be installed:" });
                    bad.iter().for_each(|(name, why)| h.say(format!("{name}: {}", sentences(why).join(" "))));
                    h.out.lines(sentences(&no.err().unwrap_or_default().text)); // each one can be installed, but not with the others
                    return Err(ended::FAILED);
                }
            }
        }
    };
    h.out.lines(plan.lines());
    for (name, why) in &bad {
        let why = sentences(why).join(" ");
        h.say(if why.is_empty() { format!("# {name} is left out: it wasn't looked at.") } else { format!("# {name} can't be installed: {why}") });
    }
    let waiting = if h.pm == Pm::Pacman { h.ask(&["pacman", "-Qu"]).lines().iter().filter(|line| !line.ends_with("[ignored]")).count() } else { 0 };
    if waiting > 0 && !plan.names().is_empty() {
        h.say(format!("# pacman knows of newer versions of {waiting} packages. Install the updates first, because these are made for them."));
    }
    let list = names.iter().map(|name| Package::new(*name, "")).collect();
    h.shown.put(&key, List::Packages { list, more: plan.names() });
    Ok(())
}

/// install [from=SOURCE] <package>...
pub fn install(h: &mut Helper, words: &[&str]) -> Step {
    h.alone()?;
    let wish = Wish::read(h, words)?;
    let List::Packages { list, more } = h.approved(&wish.key())? else { return Err(ended::FAILED) };
    let names: Vec<&str> = list.iter().map(|p| p.name.as_str()).collect();
    let wish = Wish { from: wish.from, names, unread: false };
    let plan = match wish.checked(h)? {
        Ok(plan) => plan,
        Err(no) => {
            h.out.lines(sentences(&no.text));
            return h.end(ended::FAILED, "Nothing was installed.");
        }
    };
    let new: Vec<String> = plan.names().into_iter().filter(|name| !more.contains(name)).collect();
    if !new.is_empty() {
        h.say("Stopped: the list changed since you approved it. New on the list:");
        h.out.lines(new.iter().map(|name| name.trim_start_matches(['~', '-'])));
        return h.end(CHANGED, "Nothing was installed. Try again to see the new list.");
    }
    let cmd = |start: &[&'static str]| -> Vec<&str> { start.iter().copied().chain(wish.names.iter().copied()).collect() };
    let (cache, load, go) = match h.pm {
        Pm::Dnf => (
            if h.dnf5() { "/var/cache/libdnf5" } else { "/var/cache/dnf" },
            cmd(&["dnf", "-y", "install", "--downloadonly"]),
            cmd(&["dnf", "-y", "-C", "install"]),
        ),
        Pm::Apt => (
            "/var/cache/apt/archives",
            cmd(&["apt-get", "-y", "--no-remove", "-o", EXACT, "--download-only", "install", "--"]),
            cmd(&[&["apt-get", "-y", "--no-remove", "-o", EXACT], &KEEP_SETTINGS[..], &["install", "--"]].concat()),
        ),
        Pm::Pacman => (
            "/var/cache/pacman/pkg",
            cmd(&["pacman", "-Sw", "--needed", "--noconfirm", "--"]),
            cmd(&["pacman", "-S", "--needed", "--noconfirm", "--"]),
        ),
        Pm::Zypper => ("/var/cache/zypp/packages", wish.zypper(&["install", "--download-only"]), wish.zypper(&["install"])),
        Pm::None => return h.unsupported(),
    };
    download(h, cache, &load, "The packages")?;
    let code = h.run_code(&go);
    if code == 0 || h.pm == Pm::Zypper && zypper_did(code) { Ok(()) } else { Err(ended::FAILED) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::Never;
    use crate::testing::{Bench, words};

    fn with(pm: Pm) -> (Bench, Helper) {
        let b = Bench::new();
        b.tells(&["loginctl"]);
        b.pc.put("/var/lib/pacman/sync/core.db", "");
        let mut h = b.helper();
        h.pm = pm;
        (b, h)
    }

    #[test]
    fn only_names_of_packages() {
        let (b, mut h) = with(Pm::Pacman);
        b.tells(&["pacman"]);
        for bad in ["", " ", " -x", " @group", " a/b", " a;id", " $(id)", " ../x", " foo*", " foo-", " from=x", " from=x a", " é", " https://x"] {
            for action in ["preview-install", "install"] {
                assert_eq!((h.act(&format!("{action}{bad}")), b.said()), (Err(WRONG), "Refused: that isn't a package.\n".into()), "{bad}");
            }
        }
        assert_eq!((h.act("install vlc"), b.said()), (Err(CHANGED), "Refused: this list was not shown first.\n".into()));
        h.pm = Pm::None;
        assert_eq!(h.act("preview-install vlc"), Err(ended::MISSING));
    }

    /// A pacman whose collection has these packages. Each one brings "lib" along.
    fn pacman(b: &Bench, has: &str) {
        let script = "case \"$*\" in -Q*|-Si*) exit 1 ;; *--print*) while [ \"$1\" != -- ]; do shift; done; shift; for p; do case \" HAS \" in *\" $p \"*) ;; \
                      *) echo \"error: it is broken: $p\" >&2; exit 1 ;; esac; done; printf '%s  1-1\\n' lib \"$@\" ;; *) echo \"RAN $*\" ;; esac";
        b.program("pacman", &script.replace("HAS", has));
    }

    #[test]
    fn a_list_first_and_then_exactly_that() {
        let (b, mut h) = with(Pm::Pacman);
        pacman(&b, "vlc mpv");
        assert_eq!((h.act("preview-install vlc mpv"), b.said()), (Ok(()), "lib  1-1\nvlc  1-1\nmpv  1-1\n".into()));
        assert_eq!(h.act("install vlc"), Err(CHANGED)); // another list was shown
        b.said();
        assert_eq!(h.act("install vlc mpv"), Ok(()));
        assert_eq!(
            b.said(),
            "RAN -Sw --needed --noconfirm -- vlc mpv\nDownloading is done. Installing what is new.\nRAN -S --needed --noconfirm -- vlc mpv\n"
        );
        assert_eq!(h.act("install vlc mpv"), Err(CHANGED)); // good for one time
        b.said();
        assert_eq!(h.act("preview-install vlc"), Ok(()));
        b.program("pacman", "case \"$*\" in -Q*|-Si*) exit 1 ;; esac; printf 'vlc  1-1\\nother  1-1\\n'");
        b.said();
        assert_eq!(h.act("install vlc"), Err(CHANGED));
        assert_eq!(
            b.said(),
            "Stopped: the list changed since you approved it. New on the list:\nother\nNothing was installed. Try again to see the new list.\n"
        );
    }

    #[test]
    fn what_cannot_be_installed_is_left_out() {
        let (b, mut h) = with(Pm::Pacman);
        pacman(&b, "a b d e");
        assert_eq!(h.act("preview-install a b c d e f"), Ok(()));
        let said = b.said();
        assert!(said.starts_with("lib  1-1\na  1-1\nb  1-1\nd  1-1\ne  1-1\n# c can't be installed: error: it is broken: c\n# f can't"), "{said}");
        assert_eq!(h.act("install a b c d e f"), Ok(()));
        assert!(b.said().ends_with("RAN -S --needed --noconfirm -- a b d e\n"));
        assert_eq!((h.act("preview-install c"), b.said()), (Err(ended::FAILED), "c can't be installed:\nerror: it is broken: c\n".into()));
        assert_eq!(h.act("preview-install c f"), Err(ended::FAILED));
        assert_eq!(b.said(), "These packages can't be installed:\nc: error: it is broken: c\nf: error: it is broken: f\n");
    }

    /// Answers the question about these packages with this text.
    fn pacman_knows(b: &Bench, here: &str, coming: &str, waiting: &str) {
        for (name, text) in [("here", here), ("coming", coming), ("waiting", waiting)] {
            b.pc.put(&format!("/{name}"), text);
        }
        let cat = |name: &str| format!("/usr/bin/cat {}", b.pc.path(format!("/{name}")).display());
        b.program(
            "pacman",
            &format!(
                "case \"$*\" in -Qi) {} ;; -Si*) {} ;; -Qu) {} ;; *--print*) while [ \"$1\" != -- ]; do shift; done; shift; printf '%s  1-1\\n' \"$@\" ;; \
                 *) echo \"RAN $*\" ;; esac",
                cat("here"),
                cat("coming"),
                cat("waiting")
            ),
        );
    }

    #[test]
    fn what_cannot_be_there_together_with_another_one() {
        let (b, mut h) = with(Pm::Pacman);
        let one = |name: &str, provides: &str, conflicts: &str| {
            format!(
                "Repository      : extra\nName            : {name}\nVersion         : 1 : 2\nProvides        : {provides}\n                  lldb: for scripts\nConflicts With  : {conflicts}\n\n"
            )
        };
        let here = [one("rustup", "rust  cargo", "rust  cargo"), one("jack", "libjack.so=0-64", "None"), one("old", "None", "htop<2")].concat();
        let coming = [
            one("rust", "cargo", "cargo"),
            one("htop", "None", "None"),
            one("vim", "xxd", "None"),
            one("gvim", "vim=9", "vim"),
            one("jack", "None", "None"),
            one("new-jack", "jack=2", "libjack.so"),
        ];
        pacman_knows(&b, &here, &coming.concat(), "");
        assert_eq!(h.act("preview-install rust htop vim gvim jack"), Ok(()));
        assert_eq!(
            b.said(),
            "htop  1-1\nvim  1-1\njack  1-1\n# rust can't be installed: rust is in conflict with rustup, which is installed.\n\
             # gvim can't be installed: gvim is in conflict with vim, which would be installed, too.\n"
        );
        assert_eq!(h.act("install rust htop vim gvim jack"), Ok(()));
        assert!(b.said().ends_with("RAN -S --needed --noconfirm -- htop vim jack\n"));
        assert_eq!(h.act("preview-install rust"), Err(ended::FAILED));
        assert_eq!(b.said(), "rust can't be installed:\nrust is in conflict with rustup, which is installed.\n");
        pacman_knows(&b, &here, &one("new-jack", "jack=2", "libjack.so"), "a 1 -> 2\nb 1 -> 2 [ignored]\n");
        assert_eq!(h.act("preview-install new-jack"), Err(ended::FAILED));
        assert_eq!(b.said(), "new-jack can't be installed:\nnew-jack is in conflict with jack, which is installed.\n");
        pacman_knows(&b, "", "", "a 1 -> 2\nb 1 -> 2 [ignored]\n");
        assert_eq!(h.act("preview-install htop"), Ok(()));
        assert!(
            b.said().ends_with("\n# pacman knows of newer versions of 1 packages. Install the updates first, because these are made for them.\n")
        );
        std::fs::remove_file(b.pc.path("/var/lib/pacman/sync/core.db")).unwrap();
        assert_eq!(
            (h.act("preview-install htop"), b.said()),
            (Err(ended::FAILED), "pacman has no lists of packages yet. Install the updates first.\n".into())
        );
    }

    #[test]
    fn without_an_answer_it_asks_once() {
        for (words, code) in [("Curl error (6): Could not resolve hostname for https://example.org", 1), ("", 124)] {
            let (b, mut h) = with(Pm::Dnf);
            let asked = b.pc.path("/asked");
            b.program("dnf", &format!("echo x >> {}; echo '{words}'; [ {code} != 124 ] || kill -9 $$; exit {code}", asked.display()));
            assert_eq!(h.act("preview-install a b c d e f"), Err(ended::FAILED));
            let said = b.said();
            assert!(said.ends_with(&format!("{NO_ANSWER}\n")) && said.contains(words), "{said}");
            assert_eq!(b.pc.read("/asked").unwrap(), "x\n");
        }
        // one source without a way to it, and a package that no other one has
        assert!(!No::of(&Said { code: 1, out: b"Curl error (6)\nNo match for argument: a\n".to_vec(), ..Said::default() }).all);
    }

    #[test]
    fn apt_takes_no_name_for_a_pattern() {
        let (b, mut h) = with(Pm::Apt);
        b.program(
            "apt-get",
            &format!(
                "case \"$*\" in update*) echo x >> {} ;; *Pattern-Only=true*libsigc++*) echo 'E: Unable to locate package libsigc+' >&2; exit 100 ;; \
                 -s*Pattern-Only=true*) echo 'Inst htop (3.0-1 Debian:13/stable [amd64])' ;; *) echo \"RAN $*\" ;; esac",
                b.pc.path("/renewed").display()
            ),
        );
        assert_eq!(h.act("preview-install htop libsigc++"), Ok(()));
        assert_eq!(b.said(), "htop  3.0-1\n# libsigc++ can't be installed: No source has it.\n");
        assert_eq!(b.pc.read("/renewed").as_deref(), Some("x\n"));
        assert_eq!(h.act("install htop libsigc++"), Ok(()));
        assert!(b.said().lines().filter(|line| line.starts_with("RAN")).all(|line| line.contains(EXACT)));
    }

    #[test]
    fn nothing_is_left() {
        let (b, mut h) = with(Pm::Dnf);
        b.program("dnf", "case \"$*\" in *gone*) echo 'No match for argument: gone'; exit 1 ;; esac; echo 'Nothing to do.'");
        assert_eq!(h.act("preview-install gone htop"), Err(ended::FAILED));
        assert_eq!(b.said(), "Nothing is left to install:\ngone: No source has it.\n");
    }

    #[test]
    fn it_does_not_search_for_ever() {
        let (b, mut h) = with(Pm::Pacman);
        pacman(&b, "p1");
        let all: Vec<String> = (1..200).map(|n| format!("p{n}")).collect();
        assert_eq!(h.act(&format!("preview-install {}", all.join(" "))), Ok(()));
        let said = b.said();
        assert!(
            said.starts_with("lib  1-1\np1  1-1\n# p2 can't be installed") && said.contains("# p199 is left out: it wasn't looked at.\n"),
            "{said}"
        );
    }

    const DNF5: &str = "Updating and loading repositories:\nRepositories loaded.\nPackage                 Arch   Version          Repository      Size\nInstalling:\n mc                     x86_64 1:4.8.33-3.fc45  fedora       7.2 MiB\nUpgrading:\n slang                  x86_64 0:2.3.4-1.fc45   updates      1.5 MiB\n   replacing slang      x86_64 0:2.3.3-10.fc45  fedora       1.5 MiB\nInstalling dependencies:\n gpm-libs               x86_64 0:1.20.7-50.fc45 fedora      27.4 KiB\n   replacing old-gpm    x86_64 2:1.0-1.fc45     fedora       1.5 MiB\nInstalling weak dependencies:\n perl-X                 noarch 0:1.18-527.fc45  fedora      28.3 KiB\n\nTransaction Summary:\n Installing:         3 packages\n Upgrading:          1 package\n\nIs this ok [y/N]: Operation aborted by the user.\n";

    #[test]
    fn the_tables_of_dnf() {
        let plan = dnf_plan(DNF5).unwrap();
        assert_eq!(
            plan.lines(),
            [
                "mc  4.8.33-3.fc45",
                "gpm-libs  1.20.7-50.fc45",
                "perl-X  1.18-527.fc45",
                "# slang changes to version 2.3.4-1.fc45.",
                "# old-gpm-1.0-1.fc45.x86_64 goes, because one of the new packages takes its place."
            ]
        );
        let dnf4 = "Dependencies resolved.\n=====\n Package  Architecture Version Repository Size\n=====\nInstalling:\n a-very-long-name-that-has-no-room\n        x86_64 1:4.8-1.el9 appstream 1.9 M\nInstalling dependencies:\n gpm-libs x86_64 1.20.7-29.el9 appstream 20 k\n     replacing  old-gpm.x86_64 1.0-1.el9\n\nTransaction Summary\n=====\nInstall  2 Packages\n";
        let plan = dnf_plan(dnf4).unwrap();
        assert_eq!(plan.names(), ["a-very-long-name-that-has-no-room", "gpm-libs", "-old-gpm-1.0-1.el9.x86_64"]);
        assert_eq!(dnf_plan("Installing:\n odd row\n"), None);
        assert_eq!(dnf_plan("Installing:\n --odd x86_64 1 fedora 1 M\n"), None);
    }

    #[test]
    fn with_dnf() {
        let (b, mut h) = with(Pm::Dnf);
        b.pc.put("/table", DNF5);
        let table = b.pc.path("/table");
        b.program(
            "dnf",
            &format!("case \"$*\" in --version) echo dnf5 ;; *--assumeno*) /usr/bin/cat {} ; exit 1 ;; *) echo \"RAN $*\" ;; esac", table.display()),
        );
        b.program("rpm", "exit 0");
        assert_eq!(h.act("preview-install mc"), Ok(()));
        assert!(b.said().starts_with("mc  4.8.33-3.fc45\n"));
        assert_eq!(h.act("install mc"), Ok(()));
        assert_eq!(b.said(), "RAN -y install --downloadonly mc\nDownloading is done. Installing what is new.\nRAN -y -C install mc\n");
        // what takes the place of a package on the never-touch list isn't installed
        h.never = Never::read(&words(&["pold-gpm"]));
        assert_eq!(h.act("preview-install mc"), Err(ended::KEPT));
        h.never = Some(Default::default());
        b.pc.put("/table", DNF5.replace("old-gpm", "glibc"));
        b.said();
        assert_eq!(h.act("preview-install mc"), Err(ended::FAILED));
        assert_eq!(b.said(), "Refused: this would replace important parts of the system: glibc.\n");
        b.program("dnf", "echo 'Failed to resolve the transaction:'; echo 'No match for argument: mc'; exit 1");
        assert_eq!((h.act("preview-install mc"), b.said()), (Err(ended::FAILED), "mc can't be installed:\nNo match for argument: mc\n".into()));
        b.program("dnf", "echo 'Package \"mc-1\" is already installed.'; echo; echo 'Nothing to do.'");
        assert_eq!((h.act("preview-install mc"), b.said()), (Ok(()), String::new()));
    }

    #[test]
    fn with_apt() {
        let (b, mut h) = with(Pm::Apt);
        b.program(
            "apt-get",
            "case \"$*\" in -s*) echo 'Reading package lists...'; echo 'Inst libfoo [1.0-1] (1.1-1 Debian:13/stable [amd64])'; echo 'Inst vlc (3.0-1 Debian:13/stable [amd64])'; \
             echo 'Conf vlc (3.0-1 Debian:13/stable [amd64])' ;; *) echo \"RAN $*\" ;; esac",
        );
        assert_eq!((h.act("preview-install vlc"), b.said()), (Ok(()), "vlc  3.0-1\n# libfoo changes to version 1.1-1.\n".into()));
        assert_eq!(h.act("install vlc"), Ok(()));
        assert_eq!(
            b.said(),
            "RAN -y --no-remove -o APT::Cmd::Pattern-Only=true --download-only install -- vlc\nDownloading is done. Installing what is new.\n\
             RAN -y --no-remove -o APT::Cmd::Pattern-Only=true -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold install -- vlc\n"
        );
        b.program("apt-get", "echo 'E: Packages need to be removed but remove is disabled.' >&2; exit 100");
        assert_eq!(h.act("preview-install vlc"), Err(ended::FAILED));
        assert_eq!(b.said(), "vlc can't be installed:\nE: Packages need to be removed but remove is disabled.\n");
    }

    #[test]
    fn with_zypper_and_from_one_source() {
        let (b, mut h) = with(Pm::Zypper);
        let xml = "<install-summary packages-to-change=\"3\">\n<to-upgrade-change_vendor>\n<solvable type=\"package\" name=\"libavcodec61\" edition=\"7.1.5-pm\" arch=\"x86_64\"/>\n</to-upgrade-change_vendor>\n<to-install>\n<solvable type=\"package\" name=\"libx264-165\" edition=\"1-1\" arch=\"x86_64\" summary=\"x\">\n<description>x</description></solvable>\n</to-install>\n<to-remove>\n<solvable type=\"package\" name=\"old\" edition=\"1-1\"/>\n</to-remove>\n</install-summary>\n";
        b.pc.put("/xml", xml);
        b.program(
            "zypper",
            &format!(
                "case \"$*\" in *--dry-run*) /usr/bin/cat {} ;; *--download-only*) echo \"RAN $*\"; exit 106 ;; *) echo \"RAN $*\"; exit 102 ;; esac",
                b.pc.path("/xml").display()
            ),
        );
        b.program("rpm", "exit 0");
        assert_eq!(h.act("preview-install from=packman libavcodec61"), Ok(()));
        assert_eq!(
            b.said(),
            "libx264-165  1-1\n# libavcodec61 changes to version 7.1.5-pm.\n# old goes, because one of the new packages takes its place.\n"
        );
        assert_eq!(h.act("install libavcodec61"), Err(CHANGED)); // not from there
        b.said();
        assert_eq!(h.act("preview-install from=packman libavcodec61"), Ok(()));
        b.said();
        assert_eq!(h.act("install from=packman libavcodec61"), Ok(()));
        let end = "--from packman --allow-vendor-change -t package -- libavcodec61\n";
        assert_eq!(
            b.said(),
            format!(
                "RAN --non-interactive install --download-only {end}Downloading is done. Installing what is new.\nRAN --non-interactive install {end}"
            )
        );
        b.program("zypper", "echo '<stream>'; echo \"<message type=\\\"error\\\">No provider of 'x' found.</message>\"; exit 104");
        assert_eq!((h.act("preview-install x"), b.said()), (Err(ended::FAILED), "x can't be installed:\nNo provider of 'x' found.\n".into()));
    }

    #[test]
    fn names_that_no_source_has() {
        for line in [
            "No match for argument: gone",
            "Error: Unable to find a match: other gone",
            "E: Unable to locate package gone",
            "E: Package 'gone' has no installation candidate",
            "error: target not found: gone",
            "No provider of 'gone' found.",
            "'gone' not found in package names. Trying capabilities.",
        ] {
            assert!(unknown_in(line).is_some_and(|names| names.contains(&"gone")), "{line}");
        }
        assert_eq!(unknown_in("  - nothing provides libgone.so.1 needed by gone-1.0"), None);
        // there is a package of the name "locate"
        assert_eq!(unknown_in("E: Unable to locate package gone"), Some(vec!["gone"]));
        assert_eq!(unknown_in("E: Package 'gone' has no installation candidate"), Some(vec!["gone"]));
        let b = Bench::new();
        b.program("dnf", "case \"$*\" in *gone*) echo 'No match for argument: gone1'; echo 'No match for argument: gone2'; exit 1;; esac; echo 'Installing:'; echo ' htop x86_64 3.4 fedora 1 MiB'; echo 'Transaction Summary:'");
        let mut h = b.helper();
        h.pm = Pm::Dnf;
        assert_eq!(h.act("preview-install gone1 htop gone2"), Ok(()));
        assert_eq!(b.said(), "htop  3.4\n# gone1 can't be installed: No source has it.\n# gone2 can't be installed: No source has it.\n");
        assert_eq!(h.act("preview-install gone1 gone2"), Err(ended::FAILED));
        assert_eq!(b.said(), "These packages can't be installed:\ngone1: No source has it.\ngone2: No source has it.\n");
        // dnf passes over a source that it can't reach, and the package can be there
        b.program(
            "dnf",
            "echo '>>> Curl error (6): Could not resolve hostname'; echo 'No match for argument: gone1'; echo 'No match for argument: gone2'; exit 1",
        );
        assert_eq!(h.act("preview-install gone1 gone2"), Err(ended::FAILED));
        let why = "No source that could be read has it.";
        let both = format!("These packages can't be installed:\ngone1: {why}\ngone2: {why}\n");
        assert_eq!(b.said(), both);
        // apt loads the lists in a step of its own, and says nothing about it in the trial run
        b.program(
            "apt-get",
            "case \"$*\" in update*) exit 100 ;; esac; echo 'E: Unable to locate package gone1'; echo 'E: Unable to locate package gone2'; exit 100",
        );
        h.pm = Pm::Apt;
        assert_eq!((h.act("preview-install gone1 gone2"), b.said()), (Err(ended::FAILED), both.clone()));
        b.program(
            "apt-get",
            "case \"$*\" in update*) exit 0 ;; esac; echo 'E: Unable to locate package gone1'; echo 'E: Unable to locate package gone2'; exit 100",
        );
        assert_eq!(h.act("preview-install gone1 gone2"), Err(ended::FAILED));
        assert_eq!(b.said(), both.replace("No source that could be read has it.", "No source has it."));
        // zypper, in its own words
        const ERROR: &str = "<message type=\"error\">Repository &apos;repo-oss (16.0)&apos; is invalid.\n[repo-oss|http://cdn.opensuse.org/x] Failed to \
                             retrieve new repository metadata.\nHistory:\n - Download (curl) error for &apos;http://cdn.opensuse.org/x/content&apos;:\n   \
                             Error code: Connection failed Curl error (6)\n   Error message: Could not resolve host: cdn.opensuse.org\n</message>\n\
                             <message type=\"warning\">Skipping repository &apos;repo-oss (16.0)&apos; because of the above error.</message>\n";
        let gone = |name: &str| {
            format!(
                "<message type=\"info\">&apos;{name}&apos; not found in package names. Trying capabilities.</message>\n\
                 <message type=\"error\">No provider of &apos;{name}&apos; found.</message>\n"
            )
        };
        let summary =
            "<install-summary>\n<to-install>\n<solvable type=\"package\" name=\"htop\" edition=\"3.4\"/>\n</to-install>\n</install-summary>\n";
        for (name, text) in [("bad", gone("gone1") + &gone("gone2")), ("good", summary.into()), ("error", ERROR.into())] {
            b.pc.put(&format!("/z/{name}"), format!("<stream>\n{text}</stream>\n"));
        }
        let z = b.pc.path("/z").display().to_string();
        let zypper =
            |start: &str| format!("cd {z}; echo \"$*\" >>asked; {start} case \"$*\" in *gone*) /bin/cat bad; exit 104 ;; *) /bin/cat good ;; esac");
        b.program("zypper", &zypper(""));
        h.pm = Pm::Zypper;
        assert_eq!(h.act("preview-install gone1 htop gone2"), Ok(()));
        assert_eq!(b.said(), "htop  3.4\n# gone1 can't be installed: No source has it.\n# gone2 can't be installed: No source has it.\n");
        let asked = b.pc.read("/z/asked").unwrap();
        assert!(asked.lines().all(|line| line.ends_with("-- gone1 htop gone2") || line.ends_with("-- htop")), "it names both at once: {asked}"); // both at once
        b.program("zypper", &zypper("/bin/cat error;"));
        assert_eq!((h.act("preview-install gone1 gone2"), b.said()), (Err(ended::FAILED), both));
        assert_eq!(h.act("preview-install gone1"), Err(ended::FAILED));
        let said = b.said();
        assert!(said.contains("Could not resolve host: cdn.opensuse.org\n") && said.contains("No provider of 'gone1' found."), "{said}");
    }
}
