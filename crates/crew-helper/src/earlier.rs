// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Putting the versions back that an update replaced. The app only names the update: what it changed is read here again, what can still be had is
//! looked up, and the package manager works out the rest in a trial run, all before anything starts.

use std::collections::BTreeSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crew_base::ended;
use crew_base::system::{self, Pm};
use crew_base::updates::{self, Change, Installed, nevra};
use nix::unistd::geteuid;

use crate::helper::{CHANGED, Helper, List, Step, WRONG};
use crate::removals::{Package, trouble};
use crate::run::{How, Said};
use crate::updates::zypper_did;

/// The source with all updates that Fedora ever had. The usual one holds only the last version of each package.
const ARCHIVE: &str = "updates-archive";
/// Asking for the lists of all sources again can take minutes.
const PATIENCE: f64 = 1200.0;

/// One package: the version that is there, and the one that comes.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    name: String,
    arch: String,
    now: Option<String>,
    then: String,
}

impl Row {
    fn new(name: &str, arch: &str, then: &str, now: &Installed) -> Row {
        let then = then.strip_prefix("0:").unwrap_or(then);
        Row { name: name.into(), arch: arch.into(), now: now.version(name, arch).map(String::from), then: then.into() }
    }

    fn package(&self) -> Package {
        let now = self.now.as_ref().map_or("new:".into(), |now| format!("{now}  ->"));
        Package::new(&self.name, format!("{now}  {}", self.then))
    }
}

struct Plan {
    /// What the package manager is told to install: versions, or files that were downloaded once.
    wanted: Vec<String>,
    rows: Vec<Row>,
    remarks: Vec<String>,
}

fn is_fedora(h: &Helper) -> bool {
    h.pm == Pm::Dnf && system::os_release(&h.pc).get("ID").is_some_and(|id| id == "fedora")
}

fn has_archive(h: &Helper) -> bool {
    let mut files = h.pc.list("/etc/yum.repos.d").into_iter().filter(|f| f.extension().is_some_and(|e| e == "repo"));
    files.any(|f| std::fs::read_to_string(f).is_ok_and(|text| text.lines().any(|line| line.trim() == format!("[{ARCHIVE}]"))))
}

/// The words between "dnf" and what it should do.
fn sources(h: &Helper) -> &'static [&'static str] {
    if has_archive(h) { &["--enablerepo=updates-archive"] } else { &[] }
}

/// The folders with what pacman downloaded.
fn pacman_cache(h: &Helper) -> Vec<String> {
    let said = h.ask(&["pacman-conf", "CacheDir"]).lines();
    let all: Vec<String> = said.into_iter().filter(|line| line.starts_with('/')).collect();
    if all.is_empty() { vec!["/var/cache/pacman/pkg".into()] } else { all }
}

/// Where this file really is, if only root can change it and every folder on the way to it. pacman takes a file without a signature, and what it
/// installs runs as root. A link on the way could lead elsewhere a moment later.
fn roots_own(h: &Helper, file: &Path) -> Option<PathBuf> {
    let (real, top) = (file.canonicalize().ok()?, h.pc.path("/").canonicalize().ok()?);
    let fine = |path: &Path| path.symlink_metadata().is_ok_and(|about| about.uid() == geteuid().as_raw() && about.mode() & 0o022 == 0);
    let fine = real.is_file() && real.starts_with(&top) && real.ancestors().take_while(|path| path.starts_with(&top)).all(fine);
    fine.then(|| Path::new("/").join(real.strip_prefix(&top).unwrap_or(&real)))
}

/// Is this file the package in this version? What stands behind that is the kind of processor and the end of the name.
fn is_package_file(file: &str, start: &str) -> bool {
    let arch = file.strip_prefix(start).and_then(|rest| rest.split_once(".pkg.tar"));
    arch.is_some_and(|(arch, end)| !arch.is_empty() && !arch.contains(['-', '.']) && !end.ends_with(".sig") && !end.ends_with(".part"))
}

/// What to tell the package manager for each of these, if the version can still be had. The error is what it says.
fn still_there(h: &Helper, list: &[Change]) -> Result<Vec<Option<String>>, Vec<u8>> {
    let names: Vec<&str> = list.iter().map(|c| c.name.as_str()).collect::<BTreeSet<_>>().into_iter().collect();
    let ask = |cmd: &[&str]| h.ask_how(cmd, How { limit: PATIENCE, ..How::default() });
    Ok(match h.pm {
        Pm::Dnf => {
            let form = "%{name}-%{epoch}:%{version}-%{release}.%{arch}\\n";
            let said = ask(&[&["dnf", "-q"], sources(h), &["repoquery", "--qf", form], &names].concat());
            if !said.worked() {
                return Err(trouble(&said));
            }
            let lines = said.lines();
            let there: BTreeSet<(&str, &str, &str)> = lines.iter().filter_map(|line| nevra(line.trim())).collect();
            let spec = |c: &Change| there.contains(&(&*c.name, &*c.arch, &*c.old)).then(|| format!("{}-{}.{}", c.name, c.old, c.arch));
            list.iter().map(spec).collect()
        }
        Pm::Apt => {
            let said = ask(&[&["apt-cache", "madison"], &names[..]].concat());
            if said.silent() {
                return Err(trouble(&said));
            }
            let lines = said.lines();
            let row = |line: &'_ str| -> Option<(String, String)> {
                let mut parts = line.split('|').map(str::trim);
                Some((parts.next()?.into(), parts.next()?.into()))
            };
            let there: BTreeSet<(String, String)> = lines.iter().filter_map(|line| row(line)).collect();
            let spec = |c: &Change| {
                if there.contains(&(c.name.clone(), c.old.clone())) {
                    return Some(format!("{}={}", if c.arch.is_empty() { c.name.clone() } else { format!("{}:{}", c.name, c.arch) }, c.old));
                }
                // as apt names the files that it has downloaded
                let version = c.old.replace(':', "%3a");
                let file = [c.arch.as_str(), "all"].map(|arch| format!("/var/cache/apt/archives/{}_{version}_{arch}.deb", c.name));
                file.into_iter().find(|file| h.pc.path(file).is_file())
            };
            list.iter().map(spec).collect()
        }
        Pm::Pacman => {
            let files: Vec<(String, String)> = pacman_cache(h)
                .iter()
                .flat_map(|folder| h.pc.list(folder))
                .filter_map(|f| Some((f.file_name()?.to_str()?.to_string(), h.pc.shown(&f).to_str()?.to_string())))
                .collect();
            let spec = |c: &Change| {
                let start = format!("{}-{}-", c.name, c.old);
                let real = |(file, path): &(String, String)| {
                    if !is_package_file(file, &start) {
                        return None;
                    }
                    let real = roots_own(h, &h.pc.path(path))?;
                    Some(real.to_str()?.to_string()).filter(|real| real.rsplit('/').next() == Some(file))
                };
                files.iter().find_map(real)
            };
            list.iter().map(spec).collect()
        }
        Pm::Zypper => {
            let look = ["zypper", "--non-interactive", "--xmlout", "search", "--details", "--match-exact", "-t", "package", "--"];
            let said = ask(&[&look, &names[..]].concat());
            if said.silent() {
                return Err(trouble(&said));
            }
            let lines = said.lines();
            let solvable = |line: &'_ str| Some([attribute(line, "name")?, attribute(line, "edition")?, attribute(line, "arch")?].map(String::from));
            let there: BTreeSet<[String; 3]> = lines.iter().filter(|l| !l.contains("repository=\"(System")).filter_map(|l| solvable(l)).collect();
            let spec =
                |c: &Change| there.contains(&[c.name.clone(), c.old.clone(), c.arch.clone()]).then(|| format!("{}.{}={}", c.name, c.arch, c.old));
            list.iter().map(spec).collect()
        }
        Pm::None => return Err(vec![]),
    })
}

/// The value of an attribute in a line of XML.
fn attribute<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    line.split_once(&format!(" {name}=\""))?.1.split_once('"').map(|(value, _)| value)
}

/// What a trial run says would come and go.
#[derive(Debug, Default, PartialEq)]
struct Trial {
    /// Name, architecture, version.
    comes: Vec<(String, String, String)>,
    goes: Vec<String>,
}

/// The table that dnf prints before it asks. None: it has a row that can't be read.
fn dnf_trial(text: &str) -> Option<Trial> {
    let (mut trial, mut on, mut held, mut above) = (Trial::default(), None, None, "");
    for line in text.lines() {
        if line.starts_with("Transaction Summary") {
            on = None;
        } else if line.starts_with(|c: char| c.is_ascii_uppercase()) && line.ends_with(':') {
            let goes = line.starts_with("Removing");
            let comes = ["Downgrading", "Installing", "Upgrading", "Reinstalling"].iter().any(|word| line.starts_with(word));
            on = (goes || comes).then_some(goes); // others are about what is skipped
        } else if let Some(goes) = on {
            let mut words: Vec<&str> = line.split_whitespace().collect();
            match words[..] {
                [] => continue,
                // another one goes for it, or only its own version from now
                ["replacing", name, ..] => {
                    let name = if words.len() == 3 { name.rsplit_once('.')?.0 } else { name }; // dnf 4 has the processor behind the name
                    if name != above {
                        trial.goes.push(name.into());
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
            if goes {
                trial.goes.push(name.into());
            } else {
                trial.comes.push((name.into(), arch.into(), version.into()));
            }
        }
    }
    held.is_none().then_some(trial)
}

/// "Inst bash [5.3-2] (5.3-1 Debian:13/stable [amd64])"
fn apt_trial(text: &str) -> Option<Trial> {
    let mut trial = Trial::default();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Inst ") {
            let (package, about) = rest.split_once(' ')?;
            let version = about.split_once('(')?.1.split([' ', ')']).next()?;
            let (name, arch) = package.split_once(':').unwrap_or((package, ""));
            trial.comes.push((name.into(), arch.into(), version.into()));
        } else if let Some(rest) = line.strip_prefix("Remv ").or_else(|| line.strip_prefix("Purg ")) {
            trial.goes.push(rest.split_whitespace().next()?.into());
        }
    }
    Some(trial)
}

fn zypper_trial(text: &str) -> Option<Trial> {
    let (mut trial, mut goes) = (Trial::default(), false);
    for line in text.lines() {
        if line.starts_with("<to-") {
            goes = line.starts_with("<to-remove");
        }
        if !line.starts_with("<solvable type=\"") || attribute(line, "type") != Some("package") {
            continue;
        }
        let name = attribute(line, "name")?;
        if goes {
            trial.goes.push(name.into());
        } else {
            trial.comes.push((name.into(), attribute(line, "arch")?.into(), attribute(line, "edition")?.into()));
        }
    }
    text.contains("<install-summary").then_some(trial)
}

/// Lets the package manager work out all that would happen. It changes nothing. The error is what it says when it can't be done.
fn try_it(h: &Helper, wanted: &[String]) -> Result<Trial, Vec<u8>> {
    let wanted: Vec<&str> = wanted.iter().map(String::as_str).collect();
    let ask = |cmd: &[&str]| h.ask_how(&[cmd, &wanted[..]].concat(), How { join: true, wide: true, limit: PATIENCE, ..How::default() });
    let read = |said: Said, fine: bool, read: fn(&str) -> Option<Trial>| {
        let trial = if fine && !said.silent() { read(&said.text()) } else { None };
        trial.filter(|t| !t.comes.is_empty()).ok_or_else(|| trouble(&said))
    };
    match h.pm {
        Pm::Dnf => {
            // it ends as if it had failed, because the answer to its question is no
            let said = ask(&[&["dnf"], sources(h), &["downgrade", "--assumeno"]].concat());
            let fine = said.text().contains("Transaction Summary");
            read(said, fine, dnf_trial)
        }
        Pm::Apt => {
            let said = ask(&["apt-get", "-s", "-y", "--allow-downgrades", "--no-remove", "install", "--"]);
            let fine = said.worked();
            read(said, fine, apt_trial)
        }
        Pm::Pacman => {
            let said = ask(&["pacman", "-U", "--noconfirm", "--print", "--print-format", "%n %v", "--"]);
            let fine = said.worked();
            read(said, fine, |text| {
                let row = |line: &str| line.split_once(' ').filter(|(_, v)| !v.contains(' ')).map(|(name, v)| (name.into(), String::new(), v.into()));
                Some(Trial { comes: text.lines().filter_map(row).collect(), goes: vec![] })
            })
        }
        Pm::Zypper => {
            let said = ask(&["zypper", "--non-interactive", "--xmlout", "install", "--oldpackage", "--dry-run", "-t", "package", "--"]);
            let fine = zypper_did(said.code);
            read(said, fine, zypper_trial)
        }
        Pm::None => Err(vec![]),
    }
}

/// Some names, for a sentence.
fn some(names: &[&str]) -> String {
    match names.len() {
        0..=8 => names.join(", "),
        n => format!("{} and {} more", names[..6].join(", "), n - 6),
    }
}

/// Finds out what would happen, and says why not when it can't be done.
fn look(h: &Helper, id: &str, only: Option<&str>) -> Result<Plan, i32> {
    let (Some(all), Some(now)) = (updates::read(&h.pc, h.pm), Installed::read(&h.pc, h.pm)) else {
        return if h.pm == Pm::None { h.unsupported() } else { h.end(ended::FAILED, "The history of the package manager can't be read.") };
    };
    let Some(update) = all.into_iter().find(|u| u.id == id) else {
        return h.end(ended::FAILED, "This update isn't in the history of the package manager any more.");
    };
    let all: Vec<Change> = update.changed.into_iter().filter(|c| only.is_none_or(|key| c.key() == key)).collect();
    let (list, later): (Vec<Change>, Vec<Change>) = all.into_iter().partition(|c| now.still(c));
    let (list, unknown): (Vec<Change>, Vec<Change>) = list.into_iter().partition(|c| !c.old.is_empty());
    if !list.iter().all(|c| Package::new(&c.name, "").is_sound() && Package::new(&c.old, "").is_sound()) {
        return h.end(ended::FAILED, "The history has a name that can't be a package, so nothing is done with it.");
    }
    let mut remarks = vec![];
    let mut remark = |list: &[Change], one: &str, more: &str| {
        let names: Vec<&str> = list.iter().map(|c| c.name.as_str()).collect();
        match names.len() {
            0 => {}
            1 => remarks.push(format!("1 package stays as it is, because {one}: {}.", names[0])),
            n => remarks.push(format!("{n} packages stay as they are, because {more}: {}.", some(&names))),
        }
    };
    remark(&later, "it was changed again since or removed", "they were changed again since or removed");
    remark(&unknown, "its earlier version isn't known", "their earlier versions aren't known");
    let said_no = |text: Vec<u8>| {
        h.out.lines(text.split(|b| *b == b'\n').filter(|line| !line.is_empty()));
        ended::FAILED
    };
    let found = if list.is_empty() { vec![] } else { still_there(h, &list).map_err(said_no)? };
    let gone: Vec<Change> = list.iter().zip(&found).filter(|(_, spec)| spec.is_none()).map(|(c, _)| c.clone()).collect();
    remark(&gone, "its earlier version can't be downloaded any more", "their earlier versions can't be downloaded any more");
    if !gone.is_empty() && is_fedora(h) && !has_archive(h) {
        remarks
            .push("Fedora keeps earlier updates in an extra package source, its archive. The button \"Add Fedora's archive\" makes it known.".into());
    }
    let wanted: Vec<String> = found.into_iter().flatten().collect();
    if wanted.is_empty() {
        h.out.lines(remarks);
        return h.end(ended::FAILED, "So there is nothing that can be put back.");
    }
    let trial = try_it(h, &wanted).map_err(|text| {
        h.say("The package manager can't put the earlier versions back:");
        said_no(text);
        h.out.lines(&remarks);
        ended::FAILED
    })?;
    if !trial.goes.is_empty() {
        let goes: Vec<&str> = trial.goes.iter().map(String::as_str).collect();
        return h.end(ended::FAILED, format!("Refused: this would remove other packages: {}.", some(&goes)));
    }
    let rows = trial.comes.iter().map(|(name, arch, version)| Row::new(name, arch, version, &now)).collect();
    Ok(Plan { wanted, rows, remarks })
}

/// The id of an update, and one package if it isn't all of them.
fn which<'a>(h: &Helper, words: &[&'a str]) -> Result<(&'a str, Option<&'a str>), i32> {
    let is_word = |word: &str| word.bytes().all(|b| b.is_ascii_graphic());
    match words {
        [id] if is_word(id) => Ok((id, None)),
        [id, key] if is_word(id) && is_word(key) => Ok((id, Some(key))),
        _ => h.end(WRONG, "Refused: that isn't an update."),
    }
}

/// preview-earlier <update> [package]. Lines with "# " are remarks for the user.
pub fn preview(h: &mut Helper, words: &[&str]) -> Step {
    h.alone()?;
    let (id, only) = which(h, words)?;
    let key = format!("earlier {}", words.join(" "));
    h.shown.take(&key);
    let plan = look(h, id, only)?;
    let list: Vec<Package> = plan.rows.iter().map(Row::package).collect();
    h.out.lines(list.iter().map(Package::line));
    h.out.lines(plan.remarks.iter().map(|text| format!("# {text}")));
    h.shown.put(&key, List::Packages { list, more: plan.wanted });
    Ok(())
}

/// earlier <update> [package]
pub fn earlier(h: &mut Helper, words: &[&str]) -> Step {
    h.alone()?;
    let (id, only) = which(h, words)?;
    let List::Packages { list, more } = h.approved(&format!("earlier {}", words.join(" ")))? else { return Err(CHANGED) };
    let plan = look(h, id, only)?;
    if plan.wanted != more || plan.rows.iter().map(Row::package).collect::<Vec<_>>() != list {
        return h.end(CHANGED, "Stopped: the list changed since you approved it. Nothing was changed. Try again to see the new list.");
    }
    let wanted: Vec<&str> = plan.wanted.iter().map(String::as_str).collect();
    let fine = match h.pm {
        Pm::Dnf => h.run(&[&["dnf", "-y"], sources(h), &["downgrade"], &wanted].concat()),
        Pm::Apt => {
            // apt takes what it is told to install for something that the user wants by itself
            let full = |r: &Row| if r.arch.is_empty() || r.arch == "all" { r.name.clone() } else { format!("{}:{}", r.name, r.arch) };
            let names: Vec<String> = plan.rows.iter().map(full).collect();
            let auto = h.ask(&[&["apt-mark", "showauto"], &names.iter().map(String::as_str).collect::<Vec<_>>()[..]].concat()).lines();
            let settings = ["-o", "Dpkg::Options::=--force-confdef", "-o", "Dpkg::Options::=--force-confold"];
            let fine = h.run(&[&["apt-get", "-y"], &settings[..], &["--allow-downgrades", "--no-remove", "install", "--"], &wanted].concat());
            if !auto.is_empty() {
                h.ask(&[&["apt-mark", "auto"], &auto.iter().map(String::as_str).collect::<Vec<_>>()[..]].concat());
            }
            fine
        }
        Pm::Pacman => h.run(&[&["pacman", "-U", "--noconfirm", "--"], &wanted[..]].concat()),
        Pm::Zypper => {
            let words = ["zypper", "--non-interactive", "install", "--oldpackage", "--auto-agree-with-licenses", "-t", "package", "--"];
            zypper_did(h.run_code(&[&words, &wanted[..]].concat()))
        }
        Pm::None => return h.unsupported(),
    };
    let now = Installed::read(&h.pc, h.pm).unwrap_or_default();
    let missed: Vec<&str> = plan.rows.iter().filter(|r| now.version(&r.name, &r.arch) != Some(&r.then)).map(|r| r.name.as_str()).collect();
    if !missed.is_empty() {
        return h.end(ended::FAILED, format!("Not put back: {}. The lines above say why.", some(&missed)));
    }
    if !fine {
        return h.end(ended::FAILED, "The packages are back, but the package manager reported a problem. The lines above say which.");
    }
    h.say(if plan.rows.len() == 1 {
        "1 package has its earlier version again.".into()
    } else {
        format!("{} packages have their earlier versions again.", plan.rows.len())
    });
    Ok(())
}

/// Adds the package source with Fedora's earlier updates.
pub fn archive(h: &mut Helper, _: &[&str]) -> Step {
    if !is_fedora(h) {
        return h.unsupported();
    }
    h.alone()?;
    let mut quiet = true;
    if !has_archive(h) {
        h.run(&["dnf", "-y", "install", "fedora-repos-archive"]);
        // its list is large, and the usual updates don't need it
        quiet = h.ask(&["dnf", "config-manager", "setopt", "updates-archive.enabled=0"]).worked();
    }
    if !has_archive(h) {
        return h.end(ended::FAILED, "The archive wasn't added. The lines above say why.");
    }
    h.say(if quiet {
        "Fedora's archive is known now. It is only asked when you put an earlier version back."
    } else {
        "Fedora's archive is known now. It couldn't be turned off for the usual updates, so they load its large list, too."
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    const HISTORY: &str = "Transaction ID : 4\\nBegin time     : 2026-12-26 00:50:14\\nPackages altered:\\n  Action Package Reason Repository\\n  \
        Upgrade app-0:2-1.fc45.x86_64 User updates\\n  Upgrade lib-0:2-1.fc45.x86_64 User updates\\n  Upgrade late-0:2-1.fc45.x86_64 User updates\\n  \
        Replaced app-0:1-1.fc45.x86_64 User @System\\n  Replaced lib-0:1-1.fc45.x86_64 User @System\\n  Replaced late-0:1-1.fc45.x86_64 User @System\\n";

    /// Fedora after an update of three packages, one of which was updated again. there: what repoquery lists. table: what the trial run says.
    fn fedora(b: &Bench, there: &str, table: &str) {
        b.pc.put("/etc/os-release", "ID=fedora\n");
        b.pc.put("/state", "2");
        let state = b.pc.path("/state");
        let state = state.display();
        b.program(
            "dnf",
            &format!(
                "case \"$*\" in --version) echo dnf5 version 5.4 ;; 'history list') echo ' 4 dnf upgrade' ;; 'history info 4') printf '{HISTORY}' ;; \
                 *repoquery*) printf '{there}' ;; *--assumeno*) printf '{table}'; exit 1 ;; *) echo \"REALLY RAN $*\"; echo 1 > {state} ;; esac"
            ),
        );
        b.program("rpm", &format!("read v < {state}; echo app x86_64 $v-1.fc45; echo lib x86_64 $v-1.fc45; echo late x86_64 3-1.fc45"));
    }

    const TABLE: &str = "Package Arch Version Repository Size\\nDowngrading:\\n app x86_64 0:1-1.fc45 fedora 2.0 B\\n   replacing app x86_64 0:2-1.fc45 \
        updates 2.0 B\\n lib x86_64 0:1-1.fc45 fedora 2.0 B\\n\\nTransaction Summary:\\n Downgrading: 2 packages\\n";

    fn helper(b: &Bench, pm: Pm) -> Helper {
        let mut h = b.helper();
        h.pm = pm;
        h
    }

    #[test]
    fn earlier_versions_with_dnf() {
        let b = Bench::new();
        fedora(&b, "app-0:1-1.fc45.x86_64\\napp-0:2-1.fc45.x86_64\\nlib-0:1-1.fc45.x86_64\\n", TABLE);
        let mut h = helper(&b, Pm::Dnf);
        assert_eq!(h.act("earlier 4"), Err(CHANGED), "not without the list");
        b.said();
        assert_eq!(h.act("preview-earlier 4"), Ok(()));
        let list = "app  2-1.fc45  ->  1-1.fc45\nlib  2-1.fc45  ->  1-1.fc45\n# 1 package stays as it is, because it was changed again since or removed: late.\n";
        assert_eq!(b.said(), list);
        assert_eq!(h.act("earlier 4"), Ok(()));
        let said = b.said();
        assert!(said.contains("REALLY RAN -y downgrade app-1-1.fc45.x86_64 lib-1-1.fc45.x86_64\n"), "{said}");
        assert!(said.ends_with("2 packages have their earlier versions again.\n"), "{said}");
    }

    #[test]
    fn what_cant_be_downloaded_any_more_is_said_first() {
        let b = Bench::new();
        fedora(&b, "app-0:2-1.fc45.x86_64\\nlib-0:2-1.fc45.x86_64\\n", TABLE);
        let mut h = helper(&b, Pm::Dnf);
        assert_eq!(h.act("preview-earlier 4"), Err(ended::FAILED));
        let said = b.said();
        assert!(said.contains("2 packages stay as they are, because their earlier versions can't be downloaded any more: app, lib.\n"), "{said}");
        assert!(
            said.contains("Add Fedora's archive") && said.ends_with("So there is nothing that can be put back.\n") && !said.contains("REALLY"),
            "{said}"
        );
        // only one of them, and an update or a package that isn't there
        assert_eq!((h.act("preview-earlier 4 late.x86_64"), h.act("preview-earlier 5")), (Err(ended::FAILED), Err(ended::FAILED)));
        assert_eq!((h.act("preview-earlier"), h.act("preview-earlier 4 a b")), (Err(WRONG), Err(WRONG)));
    }

    #[test]
    fn fedoras_archive_is_asked_when_it_is_known() {
        let b = Bench::new();
        fedora(&b, "app-0:1-1.fc45.x86_64\\n", TABLE);
        let mut h = helper(&b, Pm::Dnf);
        assert_eq!(h.act("fedora-archive"), Err(ended::FAILED));
        assert!(b.said().contains("REALLY RAN -y install fedora-repos-archive\n"));
        b.pc.put("/state", "2");
        b.pc.put("/etc/yum.repos.d/fedora-updates-archive.repo", "[updates-archive]\nenabled=0\n");
        assert_eq!(h.act("fedora-archive"), Ok(()));
        assert_eq!((h.act("preview-earlier 4 app.x86_64"), h.act("earlier 4 app.x86_64")), (Ok(()), Ok(())));
        let said = b.said();
        assert!(said.contains("REALLY RAN -y --enablerepo=updates-archive downgrade app-1-1.fc45.x86_64\n"), "{said}");
    }

    #[test]
    fn nothing_starts_when_others_would_go_or_it_cant_be_solved() {
        let b = Bench::new();
        fedora(
            &b,
            "app-0:1-1.fc45.x86_64\\n",
            "Downgrading:\\n app x86_64 0:1-1.fc45 fedora 2 B\\nRemoving:\\n editor x86_64 0:1-1 @System 2 B\\nTransaction Summary:\\n",
        );
        let mut h = helper(&b, Pm::Dnf);
        assert_eq!((h.act("preview-earlier 4"), b.said()), (Err(ended::FAILED), "Refused: this would remove other packages: editor.\n".into()));
        fedora(&b, "app-0:1-1.fc45.x86_64\\n", "Failed to resolve the transaction:\\n nothing provides lib = 1\\n");
        assert_eq!(h.act("preview-earlier 4"), Err(ended::FAILED));
        assert!(b.said().starts_with("The package manager can't put the earlier versions back:\nFailed to resolve"));
        assert_eq!(h.act("earlier 4"), Err(CHANGED));
    }

    #[test]
    fn earlier_versions_with_apt() {
        let b = Bench::new();
        let state = b.pc.path("/state");
        let state = state.display();
        b.pc.put("/state", "2");
        b.pc.put(
            "/var/log/apt/history.log",
            "Start-Date: 2026-12-26  00:50:14\nUpgrade: app:amd64 (1:1, 1:2), lib:i386 (1:1, 1:2), gone:amd64 (1, 2)\nEnd-Date: x\n",
        );
        b.pc.put("/var/cache/apt/archives/lib_1%3a1_i386.deb", "x");
        let row = "installed $p 1:$v";
        b.program("dpkg-query", &format!("read v < {state}; for p in 'app amd64' 'lib i386'; do echo \"{row}\"; done; echo installed gone all 2"));
        b.program("apt-cache", "echo ' app | 1:2 | http://x Packages'; echo ' app | 1:1 | http://x Packages'");
        b.program(
            "apt-get",
            &format!(
                "case \"$1\" in -s) echo 'Inst app [1:2] (1:1 Debian:13/stable [amd64])'; echo 'Inst lib:i386 [1:2] (1:1 local [i386])'; echo 'Conf app (1:1 x)' ;; \
                 *) echo \"REALLY RAN $*\"; echo 1 > {state} ;; esac"
            ),
        );
        b.program("apt-mark", "[ $1 = showauto ] && echo lib || echo marked >&2");
        let mut h = helper(&b, Pm::Apt);
        assert_eq!(h.act("preview-earlier 2026-12-26T00:50:14"), Ok(()), "{}", b.said());
        let said = b.said();
        assert!(said.starts_with("app  1:2  ->  1:1\nlib  1:2  ->  1:1\n# 1 package stays as it is, because its earlier version can't be"), "{said}");
        assert_eq!(h.act("earlier 2026-12-26T00:50:14"), Ok(()));
        let said = b.said();
        assert!(said.contains(" --allow-downgrades --no-remove install -- app:amd64=1:1 /var/cache/apt/archives/lib_1%3a1_i386.deb\n"), "{said}");
    }

    #[test]
    fn earlier_versions_with_pacman() {
        let b = Bench::new();
        let state = b.pc.path("/state");
        let state = state.display();
        b.pc.put("/state", "2");
        let log = "[2026-12-26T00:50:14+0000] [ALPM] ";
        b.pc.put(
            "/var/log/pacman.log",
            format!("{log}transaction started\n{log}upgraded linux (1-1 -> 2-1)\n{log}upgraded lib (1-1 -> 2-1)\n{log}transaction completed\n"),
        );
        for file in
            ["linux-1-1-x86_64.pkg.tar.zst", "linux-1-1-x86_64.pkg.tar.zst.sig", "linux-lts-1-1-x86_64.pkg.tar.zst", "lib-1-12-any.pkg.tar.zst"]
        {
            b.pc.put(&format!("/var/cache/pacman/pkg/{file}"), "x");
        }
        b.program(
            "pacman",
            &format!(
                "read v < {state}; case \"$*\" in -Q) echo linux $v-1; echo lib 2-1 ;; *--print*) echo linux 1-1 ;; *) echo \"REALLY RAN $*\"; echo 1 > {state} ;; esac"
            ),
        );
        let mut h = helper(&b, Pm::Pacman);
        assert_eq!((h.act("preview-earlier 2026-12-26T00:50:14"), h.act("earlier 2026-12-26T00:50:14")), (Ok(()), Ok(())));
        let said = b.said();
        assert!(said.starts_with("linux  2-1  ->  1-1\n# 1 package stays as it is"), "{said}");
        assert!(said.contains("REALLY RAN -U --noconfirm -- /var/cache/pacman/pkg/linux-1-1-x86_64.pkg.tar.zst\n"), "{said}");
        // what somebody else can put there is no package of the distribution
        use std::os::unix::fs::PermissionsExt;
        let is_fine = |file: &str| roots_own(&b.helper(), &b.pc.path(file)).is_some();
        let file = "/var/cache/pacman/pkg/linux-1-1-x86_64.pkg.tar.zst";
        let rights = |path: &str, mode: u32| std::fs::set_permissions(b.pc.path(path), std::fs::Permissions::from_mode(mode)).unwrap();
        assert!(is_fine(file));
        for path in ["/var/cache", file] {
            let before = b.pc.path(path).metadata().unwrap().permissions().mode();
            rights(path, 0o777);
            assert!(!is_fine(file), "{path}");
            rights(path, before);
        }
        std::os::unix::fs::symlink("/etc/hostname", b.pc.path("/var/cache/link")).unwrap();
        assert!(is_fine(file) && !is_fine("/var/cache/link") && !is_fine("/var/cache/missing"));
        std::os::unix::fs::symlink(b.pc.path("/var/cache/pacman"), b.pc.path("/way")).unwrap();
        assert_eq!(roots_own(&b.helper(), &b.pc.path("/way/pkg/linux-1-1-x86_64.pkg.tar.zst")), Some(file.into()));
        b.pc.put("/state", "2");
        rights("/var/cache/pacman/pkg", 0o777);
        let end = h.act("preview-earlier 2026-12-26T00:50:14");
        let said = b.said();
        assert!(end.is_err() && !said.contains("linux  2-1  ->"), "{said}");
    }

    #[test]
    fn what_trial_runs_say() {
        let four = "Dependencies resolved.\n=====\n Package Arch Version Repository Size\n=====\nDowngrading:\n a-very-long-name-that-goes-on\n      noarch  2:1-1  l  \
                    6.0 k\nSkipping packages with conflicts:\n x noarch 1 l 1 k\nTransaction Summary\n=====\nDowngrade  1 Package\n";
        let comes = vec![("a-very-long-name-that-goes-on".to_string(), "noarch".to_string(), "2:1-1".to_string())];
        assert_eq!(dnf_trial(four), Some(Trial { comes, goes: vec![] }));
        assert_eq!(dnf_trial("Downgrading:\n foo x86_64 1-1\n"), None);
        // another package goes for one of them, as dnf 5 and dnf 4 write it
        for old in ["old-foo x86_64 1.2-3 @System 1 k", "old-foo.x86_64 1.2-3"] {
            let table = format!("Downgrading:\n foo x86_64 1-1 updates 6 k\n   replacing foo x86_64 2-1 updates 6 k\n   replacing {old}\n");
            assert_eq!(dnf_trial(&table).unwrap().goes, ["old-foo"], "{old}");
        }
        let xml = "<install-summary download-size=\"6169\">\n<to-downgrade>\n<solvable type=\"package\" name=\"up\" edition=\"1-1\" arch=\"noarch\" \
                   edition-old=\"2-1\">\n</to-downgrade>\n<to-remove>\n<solvable type=\"package\" name=\"x\" edition=\"1\" arch=\"noarch\"/>\n</to-remove>\n";
        let trial = Trial { comes: vec![("up".into(), "noarch".into(), "1-1".into())], goes: vec!["x".into()] };
        assert_eq!((zypper_trial(xml), zypper_trial("<message type=\"error\">No provider</message>")), (Some(trial), None));
    }
}
