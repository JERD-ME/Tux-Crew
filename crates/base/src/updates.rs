// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What earlier updates changed, from the histories that the package managers keep. Only reads. The window shows it, and the admin helper reads it
//! again by itself before it puts something back.

use std::collections::BTreeMap;

use crate::pc::Pc;
use crate::system::Pm;

/// The helper's action that puts earlier versions back. Behind it: the id of the update, and packages if it isn't all of them.
pub const EARLIER: &str = "earlier";
/// The one that adds Fedora's archive of earlier updates.
pub const ARCHIVE: &str = "fedora-archive";

/// So many of the last changes are read.
const MOST: usize = 60;
/// Such a log grows for years.
const TAIL: usize = 6_000_000;

/// One package that got another version.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Change {
    pub name: String,
    /// "" where the history doesn't tell.
    pub arch: String,
    /// "" when it isn't known any more.
    pub old: String,
    pub new: String,
}

impl Change {
    /// What tells it from the others of an update, also from the same package for another architecture.
    pub fn key(&self) -> String {
        if self.arch.is_empty() { self.name.clone() } else { format!("{}.{}", self.name, self.arch) }
    }
}

/// One run of a package manager.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Update {
    pub id: String,
    /// "2026-12-24 18:30", in the time of the PC.
    pub at: String,
    pub changed: Vec<Change>,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// It only put earlier versions in. dnf goes the other way with another word.
    pub back: bool,
}

impl Update {
    fn new(id: impl Into<String>, at: &str) -> Update {
        Update { id: id.into(), at: at.into(), ..Update::default() }
    }

    fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.added.is_empty() && self.removed.is_empty()
    }
}

/// The last changes, the newest first. None: there is no history that can be read.
pub fn read(pc: &Pc, pm: Pm) -> Option<Vec<Update>> {
    let mut all = match pm {
        Pm::Dnf => {
            let (code, list) = pc.run_for(60.0, ["dnf", "history", "list"]);
            let ids: Vec<&str> = list.lines().filter_map(|l| l.split_whitespace().next()).filter(|id| id.parse::<u64>().is_ok()).take(MOST).collect();
            if code != 0 {
                return None;
            }
            if ids.is_empty() {
                return Some(vec![]);
            }
            let (code, said) = pc.run_for(120.0, ["dnf", "history", "info"].iter().chain(&ids));
            Some(dnf(&(said + "\n"))).filter(|found| code == 0 || !found.is_empty())?
        }
        Pm::Apt => {
            let mut text = pc.read("/var/log/apt/history.log")?;
            for old in ["/var/log/apt/history.log.1.gz", "/var/log/apt/history.log.2.gz"] {
                if pc.exists(old) {
                    let path = pc.path(old);
                    text = pc.run_for(20.0, ["gzip".as_ref(), "-dc".as_ref(), path.as_os_str()]).1 + "\n\n" + &text;
                }
            }
            apt(&text)
        }
        Pm::Pacman => pacman(tail(&pc.read("/var/log/pacman.log")?)),
        Pm::Zypper => zypper(&pc.read("/var/log/zypp/history")?),
        Pm::None => return None,
    };
    all.retain(|update| !update.is_empty());
    all.sort_by(|a, b| b.at.cmp(&a.at)); // keeps the order of those in the same minute
    all.truncate(MOST);
    Some(all)
}

fn tail(text: &str) -> &str {
    let from = (text.len().saturating_sub(TAIL)..text.len()).find(|at| text.is_char_boundary(*at)).unwrap_or(0);
    if from == 0 { text } else { text[from..].split_once('\n').map_or("", |(_, rest)| rest) }
}

/// name-1:2.3-4.fc45.x86_64 as name, arch and version. An epoch of 0 is left out, as dnf 4 does.
pub fn nevra(word: &str) -> Option<(&str, &str, &str)> {
    let (rest, arch) = word.rsplit_once('.')?;
    let (at, _) = rest.rmatch_indices('-').nth(1)?;
    let (name, version) = (&rest[..at], &rest[at + 1..]);
    (!name.is_empty() && !version.is_empty()).then(|| (name, arch, version.strip_prefix("0:").unwrap_or(version)))
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// dnf 5 writes "2026-11-01 06:47:33" and dnf 4 "Mon Nov 16 17:33:01 2026".
fn moment(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    if let [_, month, day, time, year, ..] = words[..]
        && let Some(n) = MONTHS.iter().position(|m| *m == month)
    {
        return format!("{year}-{:02}-{day:0>2} {}", n + 1, time.get(..5).unwrap_or(time));
    }
    text.get(..16).unwrap_or(text).replace('T', " ")
}

/// Both generations of dnf write blocks of "Name : value", and the packages below "Packages altered:".
fn dnf(said: &str) -> Vec<Update> {
    let mut all: Vec<Update> = vec![];
    // the versions that went, with a package of the same name or without one
    let mut gone: Vec<(String, String, String)> = vec![];
    let finish = |all: &mut Vec<Update>, gone: &mut Vec<(String, String, String)>| {
        let Some(update) = all.last_mut() else { return };
        for (name, arch, version) in gone.drain(..) {
            let open = |c: &Change| c.name == name && c.old.is_empty();
            // for another kind of processor than before, such as "noarch", it can't be put back. But it isn't gone
            let is_there = update.changed.iter().any(open);
            match update.changed.iter_mut().find(|c| open(c) && c.arch == arch) {
                Some(change) => change.old = version,
                None if is_there => {}
                None => update.removed.push(name),
            }
        }
    };
    for line in said.lines() {
        if let Some((name, value)) = line.split_once(" : ").filter(|_| !line.starts_with(' ')) {
            match name.trim() {
                "Transaction ID" => {
                    finish(&mut all, &mut gone);
                    all.push(Update::new(value.trim(), ""));
                }
                "Begin time" => all.last_mut().into_iter().for_each(|u| u.at = moment(value.trim())),
                _ => {}
            }
            continue;
        }
        let mut words = line.split_whitespace();
        let (Some(action), Some(package), true) = (words.next(), words.next(), line.starts_with(' ')) else { continue };
        let (Some((name, arch, version)), Some(update)) = (nevra(package), all.last_mut()) else { continue };
        match action {
            "Upgrade" | "Downgrade" => {
                update.back = action == "Downgrade" && (update.back || update.changed.is_empty());
                update.changed.push(Change { name: name.into(), arch: arch.into(), old: String::new(), new: version.into() });
            }
            "Upgraded" | "Downgraded" | "Replaced" | "Obsoleted" => gone.push((name.into(), arch.into(), version.into())),
            "Install" | "Dep-Install" => update.added.push(name.into()),
            "Removed" | "Remove" | "Erase" => update.removed.push(name.into()),
            _ => {}
        }
    }
    finish(&mut all, &mut gone);
    all
}

/// apt writes blocks of "Name: value", such as "Upgrade: libc6:amd64 (2.41-1, 2.41-2), …".
fn apt(text: &str) -> Vec<Update> {
    let mut all: Vec<Update> = vec![];
    let packages = |list: &str| -> Vec<(String, String, String)> {
        let one = |part: &str| {
            let (package, about) = part.trim().trim_end_matches(')').split_once(" (")?;
            let (name, arch) = package.split_once(':').unwrap_or((package, ""));
            Some((name.to_string(), arch.to_string(), about.to_string()))
        };
        list.split("),").filter_map(one).collect()
    };
    for line in text.lines() {
        let Some((what, value)) = line.split_once(": ") else { continue };
        if what == "Start-Date" {
            let at = value.split_whitespace().collect::<Vec<_>>().join(" ");
            let twins = all.iter().filter(|u| u.id.starts_with(&at.replace(' ', "T"))).count();
            let id = at.replace(' ', "T") + &if twins == 0 { String::new() } else { format!(".{twins}") };
            all.push(Update::new(id, at.get(..16).unwrap_or(&at)));
            continue;
        }
        let Some(update) = all.last_mut() else { continue };
        match what {
            "Upgrade" | "Downgrade" => {
                let change = |(name, arch, about): (String, String, String)| {
                    let (old, new) = about.split_once(", ")?;
                    Some(Change { name, arch, old: old.into(), new: new.into() })
                };
                update.changed.extend(packages(value).into_iter().filter_map(change));
            }
            "Install" => update.added.extend(packages(value).into_iter().map(|p| p.0)),
            "Remove" | "Purge" => update.removed.extend(packages(value).into_iter().map(|p| p.0)),
            _ => {}
        }
    }
    all.reverse();
    all
}

/// "[2026-12-26T00:50:14+0000] [ALPM] upgraded pcm-up (1-1 -> 2-1)", between lines about the start and the end of each transaction.
fn pacman(text: &str) -> Vec<Update> {
    let mut all: Vec<Update> = vec![];
    for line in text.lines() {
        let Some((at, rest)) = line.strip_prefix('[').and_then(|l| l.split_once("] [ALPM] ")) else { continue };
        if rest == "transaction started" {
            let time = at.get(..19).unwrap_or(at);
            let twins = all.iter().rev().take_while(|u| u.id.starts_with(time)).count();
            all.push(Update::new(if twins == 0 { time.to_string() } else { format!("{time}.{twins}") }, &moment(at)));
            continue;
        }
        let Some(update) = all.last_mut() else { continue };
        let Some((what, (name, about))) = rest.split_once(' ').and_then(|(what, rest)| Some((what, rest.split_once(" (")?))) else { continue };
        match (what, about.trim_end_matches(')').split_once(" -> ")) {
            ("upgraded" | "downgraded", Some((old, new))) => {
                update.changed.push(Change { name: name.into(), arch: String::new(), old: old.into(), new: new.into() });
            }
            ("installed", _) => update.added.push(name.into()),
            ("removed", _) => update.removed.push(name.into()),
            _ => {}
        }
    }
    all.reverse();
    all
}

/// zypper writes only the version that comes. The one before it is what an earlier line brought.
fn zypper(text: &str) -> Vec<Update> {
    let mut all: Vec<Update> = vec![];
    let mut known: BTreeMap<(String, String), String> = BTreeMap::new();
    for line in text.lines().filter(|line| !line.starts_with('#')) {
        let words: Vec<&str> = line.split('|').collect();
        let [at, what, rest @ ..] = &words[..] else { continue };
        if *what == "command" {
            let id = at.replace(' ', "T");
            let twins = all.iter().rev().take_while(|u| u.id.starts_with(&id)).count();
            all.push(Update::new(if twins == 0 { id } else { format!("{id}.{twins}") }, at.get(..16).unwrap_or(at)));
            continue;
        }
        let [name, version, arch, ..] = rest else { continue };
        let key = (name.to_string(), arch.to_string());
        match what.trim() {
            "install" => {
                let before = known.insert(key, version.to_string());
                let Some(update) = all.last_mut() else { continue };
                match before {
                    Some(old) if old != *version => {
                        update.changed.push(Change { name: name.to_string(), arch: arch.to_string(), old, new: version.to_string() });
                    }
                    Some(_) => {}
                    None => update.added.push(name.to_string()),
                }
            }
            "remove" => {
                known.remove(&key);
                all.last_mut().into_iter().for_each(|u| u.removed.push(name.to_string()));
            }
            _ => {}
        }
    }
    all.reverse();
    all
}

/// The versions that are installed now, by name and architecture. A kernel can be there several times.
#[derive(Debug, Default)]
pub struct Installed(BTreeMap<String, Vec<(String, String)>>);

impl Installed {
    /// None: the package manager doesn't answer.
    pub fn read(pc: &Pc, pm: Pm) -> Option<Installed> {
        let cmd: &[&str] = match pm {
            Pm::Dnf | Pm::Zypper => &["rpm", "-qa", "--qf", "%{name} %{arch} %|epoch?{%{epoch}:}:{}|%{version}-%{release}\\n"],
            Pm::Apt => &["dpkg-query", "-W", "-f", "${db:Status-Status} ${Package} ${Architecture} ${Version}\\n"],
            Pm::Pacman => &["pacman", "-Q"],
            Pm::None => return None,
        };
        let (code, out) = pc.run_for(60.0, cmd);
        let mut all: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for line in out.lines() {
            let line = if pm == Pm::Apt { line.strip_prefix("installed ") } else { Some(line) };
            let words: Vec<&str> = line.unwrap_or_default().split_whitespace().collect();
            let (name, arch, version) = match words[..] {
                [name, arch, version] => (name, arch, version),
                [name, version] => (name, "", version),
                _ => continue,
            };
            all.entry(name.into()).or_default().push((arch.into(), version.strip_prefix("0:").unwrap_or(version).into()));
        }
        (code == 0 && !all.is_empty()).then_some(Installed(all))
    }

    /// The version that is there now, if it is one.
    pub fn version(&self, name: &str, arch: &str) -> Option<&str> {
        let fits = |a: &str| arch.is_empty() || a.is_empty() || a == arch || matches!(a, "all" | "noarch");
        self.0.get(name)?.iter().find(|(a, _)| fits(a)).map(|(_, version)| version.as_str())
    }

    /// Is what the update brought still what is there? If not, it was changed again since, or removed.
    pub fn still(&self, change: &Change) -> bool {
        let fits = |(arch, version): &&(String, String)| {
            // apt's history calls a package for every architecture by that of the PC
            (change.arch.is_empty() || arch.is_empty() || *arch == change.arch || matches!(arch.as_str(), "all" | "noarch")) && *version == change.new
        };
        self.0.get(&change.name).is_some_and(|versions| versions.iter().any(|one| fits(&one)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(name: &str, arch: &str, old: &str, new: &str) -> Change {
        Change { name: name.into(), arch: arch.into(), old: old.into(), new: new.into() }
    }

    fn made(answers: impl Fn(&[&str]) -> Option<(i32, String)> + Send + Sync + 'static) -> (tempfile::TempDir, Pc) {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).answers(answers);
        (folder, pc)
    }

    #[test]
    fn names_of_rpm() {
        assert_eq!(nevra("bash-0:5.3.15-2.fc45.x86_64"), Some(("bash", "x86_64", "5.3.15-2.fc45")));
        assert_eq!(nevra("java-25-openjdk-1:25.0.1.0.8-2.el10.x86_64"), Some(("java-25-openjdk", "x86_64", "1:25.0.1.0.8-2.el10")));
        assert!(["", "bash", "bash-5.3.x86_64", "-1-1.noarch"].iter().all(|word| nevra(word).is_none()));
    }

    #[test]
    fn both_generations_of_dnf() {
        const FIVE: &str = "Transaction ID : 4\nBegin time     : 2026-12-26 00:50:14\nUser           : 0 Super User <root>\nDescription    : dnf -y \
            upgrade\nPackages altered:\n  Action   Package                   Reason Repository\n  Upgrade  firefox-0:146.0-1.fc45.x86_64 User   updates\n  \
            Install  kernel-core-0:6.17.9-300.fc45.x86_64 Dependency updates\n  Replaced firefox-0:145.0-2.fc45.x86_64 User   @System\n  Replaced \
            old-name-0:1-1.fc45.noarch User   @System\n\nTransaction ID : 3\nBegin time     : 2026-12-20 10:00:00\nPackages altered:\n  Action Package Reason \
            Repository\n  Install htop-0:3.4-1.fc45.x86_64 User fedora\n";
        let list = " ID Command line  Date and time       Action(s) Altered\n  4 dnf -y upgrade 2026-12-26 00:50:14        3\n  3 dnf install htop";
        let (_folder, pc) = made(move |cmd| match cmd {
            ["dnf", "history", "list"] => Some((0, list.into())),
            ["dnf", "history", "info", "4", "3"] => Some((0, FIVE.into())),
            _ => None,
        });
        let all = read(&pc, Pm::Dnf).unwrap();
        assert_eq!((all.len(), all[0].id.as_str(), all[0].at.as_str()), (2, "4", "2026-12-26 00:50"));
        assert_eq!(all[0].changed, [change("firefox", "x86_64", "145.0-2.fc45", "146.0-1.fc45")]);
        assert_eq!((&all[0].added[..], &all[0].removed[..]), (&["kernel-core".to_string()][..], &["old-name".to_string()][..]));
        let four = "Transaction ID : 4\nBegin time     : Sat Dec  6 00:50:14 2026\nReturn-Code    : Success\nPackages Altered:\n    Upgrade  \
                    dbus-1:1.14-2.noarch @l\n    Upgraded dbus-1:1.14-1.noarch @@System\n";
        let all = dnf(four);
        assert_eq!((all[0].at.as_str(), &all[0].changed[..]), ("2026-12-06 00:50", &[change("dbus", "noarch", "1:1.14-1", "1:1.14-2")][..]));
        // it was for one kind of processor before, and is for all of them now
        let all = dnf(&format!("{}    Upgrade  a-2-1.noarch @l\n    Replaced a-1-1.x86_64 @@System\n", four.split("    Upgrade").next().unwrap()));
        assert_eq!((&all[0].changed[..], all[0].removed.len()), (&[change("a", "noarch", "", "2-1")][..], 0));
        // one that put earlier versions back
        let back = |more: &str| {
            dnf(&format!("Transaction ID : 5\n  Downgrade a-0:1-1.fc45.noarch User updates\n{more}  Replaced a-0:2-1.fc45.noarch User x\n"))
        };
        assert!(!all[0].back && back("")[0].back && back("  Downgrade b-0:1-1.fc45.noarch User updates\n")[0].back);
        assert!(!back("  Upgrade b-0:3-1.fc45.noarch User updates\n")[0].back);
        assert_eq!(back("")[0].changed, [change("a", "noarch", "2-1.fc45", "1-1.fc45")]);
    }

    #[test]
    fn a_history_that_cant_be_read() {
        let (_folder, pc) = made(|cmd| (cmd[0] == "dnf").then(|| (1, "You don't have access to the history DB".into())));
        for pm in [Pm::Dnf, Pm::Apt, Pm::Pacman, Pm::Zypper, Pm::None] {
            assert_eq!(read(&pc, pm), None, "{pm:?}");
        }
        let (_folder, pc) = made(|cmd| match cmd {
            ["dnf", "history", "list"] => Some((0, "  4 dnf -y upgrade 2026-12-26 00:50:14 3".into())),
            ["dnf", ..] => Some((1, "database is locked".into())),
            _ => None,
        });
        assert_eq!(read(&pc, Pm::Dnf), None);
    }

    #[test]
    fn apts_log() {
        let (_folder, pc) =
            made(|cmd| (cmd[0] == "gzip").then(|| (0, "Start-Date: 2026-11-01  08:00:00\nRemove: tree:amd64 (2.1)\nEnd-Date: x".into())));
        pc.put(
            "/var/log/apt/history.log",
            "\nStart-Date: 2026-12-26  00:50:14\nCommandline: apt-get -y upgrade\nInstall: libnew:amd64 (1.0, automatic)\nUpgrade: libc6:amd64 (2.41-1, \
             2.41-2), libc6:i386 (2.41-1, 2.41-2), pcm-up:amd64 (1:1, 1:2)\nEnd-Date: 2026-12-26  00:50:14\n\nStart-Date: 2026-12-26  \
             00:50:14\nDowngrade: pcm-up:amd64 (1:2, 1:1)\nEnd-Date: 2026-12-26  00:50:15\n",
        );
        pc.put("/var/log/apt/history.log.1.gz", "x");
        let all = read(&pc, Pm::Apt).unwrap();
        assert_eq!(all.iter().map(|u| u.id.as_str()).collect::<Vec<_>>(), ["2026-12-26T00:50:14.1", "2026-12-26T00:50:14", "2026-11-01T08:00:00"]);
        assert_eq!((all[1].at.as_str(), &all[1].added[..]), ("2026-12-26 00:50", &["libnew".to_string()][..]));
        assert_eq!(
            all[1].changed,
            [change("libc6", "amd64", "2.41-1", "2.41-2"), change("libc6", "i386", "2.41-1", "2.41-2"), change("pcm-up", "amd64", "1:1", "1:2")]
        );
        assert_eq!(all[2].removed, ["tree"]);
    }

    #[test]
    fn pacmans_log() {
        let (_folder, pc) = made(|_| None);
        pc.put(
            "/var/log/pacman.log",
            "[2026-12-26T00:50:14+0000] [PACMAN] Running 'pacman -Syu'\n[2026-12-26T00:50:14+0000] [ALPM] transaction started\n\
             [2026-12-26T00:50:14+0000] [ALPM] upgraded linux (6.17.8.arch1-1 -> 6.17.9.arch1-1)\n[2026-12-26T00:50:14+0000] [ALPM] installed zlib-ng (2-1)\n\
             [2026-12-26T00:50:14+0000] [ALPM] transaction completed\n[2026-12-26T00:50:14+0000] [ALPM] running '35-systemd-update.hook'...\n",
        );
        let all = read(&pc, Pm::Pacman).unwrap();
        assert_eq!(
            (all[0].id.as_str(), all[0].at.as_str(), &all[0].added[..]),
            ("2026-12-26T00:50:14", "2026-12-26 00:50", &["zlib-ng".to_string()][..])
        );
        assert_eq!(all[0].changed, [change("linux", "", "6.17.8.arch1-1", "6.17.9.arch1-1")]);
        assert_eq!(tail("abc"), "abc");
    }

    #[test]
    fn zyppers_log_names_only_what_comes() {
        let (_folder, pc) = made(|_| None);
        pc.put(
            "/var/log/zypp/history",
            "# 2026\n2026-12-01 09:00:00|command|root@box|'zypper' 'in' 'pcm-up'|\n2026-12-01 09:00:01|install|pcm-up|1-1|noarch|root@box|l|37|\n\
             2026-12-26 00:50:14|command|root@box|'zypper' 'up'|\n2026-12-26 00:50:14|install|pcm-up|2-1|noarch||l|fb|\n\
             2026-12-26 00:50:15|install|from-the-image|7-1|x86_64||l|fb|\n",
        );
        let all = read(&pc, Pm::Zypper).unwrap();
        assert_eq!((all.len(), &all[0].changed[..]), (2, &[change("pcm-up", "noarch", "1-1", "2-1")][..]));
        assert_eq!(all[0].added, ["from-the-image"]);
    }

    #[test]
    fn what_is_there_now() {
        let (_folder, pc) = made(|cmd| match cmd[0] {
            "dpkg-query" => {
                Some((0, "installed libc6 amd64 2.41-2\ninstalled libc6 i386 2.41-1\nconfig-files old all 1\ninstalled pcm-up all 2".into()))
            }
            "rpm" => Some((0, "bash x86_64 5.3-2\nkernel-core x86_64 6.1-1\nkernel-core x86_64 6.2-1".into())),
            _ => None,
        });
        let now = Installed::read(&pc, Pm::Apt).unwrap();
        assert!(now.still(&change("libc6", "amd64", "2.41-1", "2.41-2")) && !now.still(&change("libc6", "i386", "2.41-1", "2.41-2")));
        assert!(now.still(&change("pcm-up", "amd64", "1", "2")) && !now.still(&change("old", "amd64", "0", "1")));
        let now = Installed::read(&pc, Pm::Dnf).unwrap();
        assert!(now.still(&change("bash", "x86_64", "5.3-1", "5.3-2")) && !now.still(&change("bash", "x86_64", "5.3-0", "5.3-1")));
        assert!(Installed::read(&pc, Pm::Pacman).is_none());
    }
}
