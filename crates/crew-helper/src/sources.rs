// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Where software comes from: turning a source on or off, removing it, and repairing what Flatpak has installed for everybody.

use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crew_base::ended;
use crew_base::system::Pm;

use crate::helper::{Helper, Step, WRONG};
use crate::own::Own;
use crate::pattern::is_name;

pub const APT: &str = "/etc/apt/sources.list.d";
pub const DNF: &str = "/etc/yum.repos.d";
/// Those of packages can be in the other two. dnf reads all of them.
pub const DNF_FOLDERS: [&str; 3] = [DNF, "/etc/distro.repos.d", "/usr/share/dnf5/repos.d"];
/// What `dnf config-manager setopt` writes down, such as that a source is off.
const DNF_CHANGES: &str = "/etc/dnf/repos.override.d";
pub const ZYPPER: &str = "/etc/zypp/repos.d";
/// The files as they were before a source was removed.
pub const ROOM: &str = "/var/lib/tux-crew";
pub const REMOVED: &str = "removed-sources";

const NO_SOURCE: &str = "Refused: that isn't a source.";

/// source <dnf|zypper|apt|flatpak> <on|off> <name>, and source <dnf|zypper|apt|pacman|flatpak> remove <name>: only one that is there. What was
/// installed from it stays.
pub fn source(h: &mut Helper, words: &[&str]) -> Step {
    h.alone()?;
    if let ["zypper", _, name] = *words
        && !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_digit())
    {
        return h.end(ended::FAILED, "Refused: zypper takes this name for the number of a source, and that could be another one.");
    }
    let (tool, on, name) = match *words {
        [tool, how @ ("on" | "off" | "remove"), name] if is_name(name, "", "._:@+~-", 201) => match how {
            "remove" => return remove(h, tool, name),
            _ => (tool, how == "on", name),
        },
        _ => return h.end(WRONG, NO_SOURCE),
    };
    let switch = if on { "--enable" } else { "--disable" };
    match tool {
        "flatpak" if h.have("flatpak") => h.step(&["flatpak", "remote-modify", "--system", switch, name])?,
        "dnf" if h.pm == Pm::Dnf && h.dnf5() => h.step(&["dnf", "config-manager", "setopt", &format!("{name}.enabled={}", u8::from(on))])?,
        "dnf" if h.pm == Pm::Dnf => h.step(&["dnf", "-q", "config-manager", if on { "--set-enabled" } else { "--set-disabled" }, name])?,
        "zypper" if h.pm == Pm::Zypper => h.step(&["zypper", "--non-interactive", "modifyrepo", switch, name])?,
        "apt" if h.pm == Pm::Apt => apt_source(h, on, name)?,
        _ => return h.unsupported(),
    }
    h.say(if on { "It is turned on." } else { "It is turned off." });
    Ok(())
}

/// Why apt can't read its sources. None: it can. Two of them with the same address and suite, but with another key, are enough for that, and then
/// nothing can be installed or updated any more. This reads all of them, without the network.
pub fn apt_trouble(h: &Helper) -> Option<String> {
    let said = h.ask(&["apt-get", "indextargets"]);
    let why = || String::from_utf8_lossy(&said.errors).lines().find(|line| line.starts_with("E:")).unwrap_or_default().to_string();
    (!said.worked()).then(why)
}

/// apt passes over a file whose name ends in another way.
fn apt_source(h: &Helper, on: bool, name: &str) -> Step {
    let bare = name.strip_suffix(".disabled");
    let to = if on { bare.map(str::to_string) } else { Some(format!("{name}.disabled")) };
    let is_list = [".list", ".sources"].iter().any(|end| bare.unwrap_or(name).ends_with(end));
    let folder = h.pc.path(APT);
    let there = folder.join(name).symlink_metadata().is_ok_and(|m| m.is_file());
    let Some(to) = to.filter(|_| is_list && there) else { return h.end(WRONG, NO_SOURCE) };
    if folder.join(&to).symlink_metadata().is_ok() {
        return h.end(ended::FAILED, format!("There is already a file of the name {to}."));
    }
    let fine = on && apt_trouble(h).is_none();
    if let Err(e) = std::fs::rename(folder.join(name), folder.join(&to)) {
        return h.end(ended::FAILED, crew_base::text::reason(&e));
    }
    if let Some(why) = fine.then(|| apt_trouble(h)).flatten() {
        done(h, std::fs::rename(folder.join(&to), folder.join(name)))?;
        return h.end(ended::FAILED, format!("It stays turned off, because with it apt can't read its sources any more. {why}"));
    }
    Ok(())
}

// ---------- removing one ----------

fn remove(h: &mut Helper, tool: &str, name: &str) -> Step {
    match tool {
        // Without --force it keeps one that something is installed from
        "flatpak" if h.have("flatpak") => h.step(&["flatpak", "remote-delete", "--system", name])?,
        "dnf" if h.pm == Pm::Dnf => {
            cut_out(h, DNF, name)?;
            forget_changes(h, name);
        }
        "zypper" if h.pm == Pm::Zypper => {
            let files = files_with(h, ZYPPER, name)?;
            for file in &files {
                h.spare(&[&Path::new(ZYPPER).join(file)])?;
                keep_copy(h, REMOVED, ZYPPER, file)?;
            }
            h.step(&["zypper", "--non-interactive", "removerepo", name])?;
        }
        "pacman" if h.pm == Pm::Pacman && name != "options" => cut_out_of(h, "/etc", "pacman.conf", name, false)?,
        "apt" if h.pm == Pm::Apt => {
            let is_list = [".list", ".sources"].iter().any(|end| name.strip_suffix(".disabled").unwrap_or(name).ends_with(end));
            let folder = open(h, APT)?;
            if !is_list || !folder.is_file(name) {
                return h.end(WRONG, NO_SOURCE);
            }
            h.spare(&[&Path::new(APT).join(name)])?;
            keep_copy(h, REMOVED, APT, name)?;
            done(h, folder.remove(name))?;
        }
        _ => return h.unsupported(),
    }
    h.say("It is removed.");
    Ok(())
}

pub fn done<T>(h: &Helper, result: io::Result<T>) -> Result<T, i32> {
    result.or_else(|e| h.end(ended::FAILED, crew_base::text::reason(&e)))
}

fn open(h: &Helper, folder: &str) -> Result<Own, i32> {
    match Own::open(&h.pc, folder) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => h.end(WRONG, NO_SOURCE),
        opened => done(h, opened),
    }
}

/// The name in a line that begins a source.
fn head(line: &str) -> Option<&str> {
    let (name, rest) = line.trim().strip_prefix('[')?.split_once(']')?;
    let rest = rest.trim_start();
    (rest.is_empty() || rest.starts_with(['#', ';'])).then_some(name)
}

/// What a file says about a source, line by line.
pub fn says<'a>(text: &'a str, name: &str) -> Vec<(&'a str, &'a str)> {
    let of_it = text.lines().skip_while(|line| head(line) != Some(name)).skip(1).take_while(|line| head(line).is_none());
    of_it
        .filter(|line| !line.trim_start().starts_with(['#', ';']))
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim(), value.trim()))
        .collect()
}

/// The text without what belongs to this source, or None if there is no such one in it. What was turned into a remark below it stays, because it
/// can belong to the next one.
fn without(text: &str, name: &str) -> Option<String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let (mut left, mut found, mut n) = (String::with_capacity(text.len()), false, 0);
    while n < lines.len() {
        if head(lines[n]) != Some(name) {
            left += lines[n];
            n += 1;
            continue;
        }
        found = true;
        let end = (n + 1..lines.len()).find(|n| head(lines[*n]).is_some()).unwrap_or(lines.len());
        let says = |line: &str| !line.trim().is_empty() && !line.trim_start().starts_with(['#', ';']);
        n = (n..end).rfind(|n| says(lines[*n])).map_or(end, |last| last + 1);
    }
    found.then_some(left)
}

/// The files of a folder that have this source in them.
pub fn holding(folder: &Own, name: &str) -> Vec<String> {
    let has = |file: &String| file.ends_with(".repo") && folder.read(file).is_ok_and(|text| without(&text, name).is_some());
    folder.names().into_iter().filter(has).collect()
}

fn files_with(h: &Helper, folder: &str, name: &str) -> Result<Vec<String>, i32> {
    let files = holding(&open(h, folder)?, name);
    if files.is_empty() { h.end(WRONG, NO_SOURCE) } else { Ok(files) }
}

fn cut_out(h: &Helper, folder: &str, name: &str) -> Step {
    for file in files_with(h, folder, name)? {
        // A file of a package that is gone comes back with the next update of that package, but not one that was changed
        let said = h.ask(&["rpm", "-qf", &format!("{folder}/{file}")]);
        let owned = said.worked() || said.silent();
        cut_out_of(h, folder, &file, name, !owned)?;
    }
    Ok(())
}

/// whole: a file in which no other source is left goes, too.
fn cut_out_of(h: &Helper, folder: &str, file: &str, name: &str, whole: bool) -> Step {
    let own = open(h, folder)?;
    let text = done(h, own.read(file))?;
    let Some(left) = without(&text, name) else { return h.end(WRONG, NO_SOURCE) };
    h.spare(&[&Path::new(folder).join(file)])?;
    let mode = keep_copy(h, REMOVED, folder, file)?;
    let last = !left.lines().any(|line| head(line).is_some());
    done(h, if whole && last { own.remove(file) } else { own.put(file, mode, left) })
}

/// So that it can be brought back. Returns the rights of the file. A password can be in it, so only root can read the copy. to: the folder for them.
pub fn keep_copy(h: &Helper, to: &str, folder: &str, file: &str) -> Result<u32, i32> {
    let own = done(h, Own::open(&h.pc, folder))?;
    let bytes = done(h, own.bytes(file))?;
    let mode = done(h, h.pc.path(format!("{folder}/{file}")).symlink_metadata())?.permissions().mode() & 0o777;
    let path = keep(h, to, file, &bytes)?;
    h.say(format!("The file as it was is kept: {path}"));
    Ok(mode)
}

/// Puts something with the old files, under this name or that and a number. Returns where it is.
pub fn keep(h: &Helper, to: &str, file: &str, bytes: &[u8]) -> Result<String, i32> {
    let room = done(h, Own::made(&h.pc, ROOM).and_then(|room| room.made_folder(to)))?;
    let names = std::iter::once(file.to_string()).chain((2..1000).map(|n| format!("{file}.{n}")));
    let Some(name) = names.into_iter().find(|name| !room.has(name)) else {
        return h.end(ended::FAILED, format!("There are too many old files in {ROOM}/{to}. Delete some of them first."));
    };
    done(h, room.put(&name, 0o600, bytes))?;
    Ok(format!("{ROOM}/{to}/{name}"))
}

/// Or a source of the same name that is set up later would be off from the beginning.
fn forget_changes(h: &Helper, name: &str) {
    let Ok(own) = Own::open(&h.pc, DNF_CHANGES) else { return };
    for file in own.names().into_iter().filter(|file| file.ends_with(".repo")) {
        let Some(left) = own.read(&file).ok().and_then(|text| without(&text, name)) else { continue };
        let last = !left.lines().any(|line| head(line).is_some());
        let path = Path::new(DNF_CHANGES).join(&file);
        if h.spare(&[&path]).is_err() {
            continue;
        }
        // a password can be in it
        let mode = h.pc.path(&path).symlink_metadata().map_or(0o600, |about| about.permissions().mode() & 0o777);
        if let Err(e) = if last { own.remove(&file) } else { own.put(&file, mode, left) } {
            h.say(format!("{DNF_CHANGES}/{file}: {}", crew_base::text::reason(&e)));
        }
    }
}

/// The name in a line that begins a further installation of Flatpak, which only the administrator can add.
fn installation(line: &str) -> Option<&str> {
    line.trim().strip_prefix("[Installation \"")?.strip_suffix("\"]").filter(|name| is_name(name, "_.", "-", 200))
}

pub fn flatpak_repair(h: &mut Helper, _: &[&str]) -> Step {
    if !h.have("flatpak") {
        return h.unsupported();
    }
    h.spare(&[Path::new("/var/lib/flatpak")])?;
    let mut fine = h.run(&["flatpak", "repair"]);
    for file in h.pc.list("/etc/flatpak/installations.d").iter().filter(|file| file.extension().is_some_and(|e| e == "conf")) {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        for name in text.lines().filter_map(installation) {
            h.say(format!("Installation {name}:"));
            fine &= h.run(&["flatpak", "repair", &format!("--installation={name}")]);
        }
    }
    if fine { Ok(()) } else { Err(ended::FAILED) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::Never;
    use crate::testing::{Bench, words};

    #[test]
    fn a_source_of_each_kind() {
        let b = Bench::new();
        let mut h = b.helper();
        b.tells(&["dnf", "zypper", "flatpak"]);
        for (pm, tool, on, off) in [
            (Pm::Dnf, "dnf", "RAN dnf -q config-manager --set-enabled copr:x@y", "RAN dnf -q config-manager --set-disabled copr:x@y"),
            (
                Pm::Zypper,
                "zypper",
                "RAN zypper --non-interactive modifyrepo --enable copr:x@y",
                "RAN zypper --non-interactive modifyrepo --disable copr:x@y",
            ),
            (Pm::Apt, "flatpak", "RAN flatpak remote-modify --system --enable copr:x@y", "RAN flatpak remote-modify --system --disable copr:x@y"),
        ] {
            h.pm = pm;
            assert_eq!((h.act(&format!("source {tool} on copr:x@y")), b.said()), (Ok(()), format!("{on}\nIt is turned on.\n")));
            assert_eq!((h.act(&format!("source {tool} off copr:x@y")), b.said()), (Ok(()), format!("{off}\nIt is turned off.\n")));
        }
        b.program("dnf", "[ \"$1\" = --version ] && echo dnf5 version 5 || echo \"RAN $*\"");
        h.pm = Pm::Dnf;
        assert_eq!((h.act("source dnf off fedora"), b.said()), (Ok(()), "RAN config-manager setopt fedora.enabled=0\nIt is turned off.\n".into()));
        for line in ["dnf on", "dnf on -x", "dnf maybe x", "dnf on a b", "dnf on a/b", "dnf on $(id)", "", "dnf on *"] {
            assert_eq!((h.act(&format!("source {line}")), b.said()), (Err(WRONG), "Refused: that isn't a source.\n".into()), "{line}");
        }
        for tool in ["zypper", "apt", "pacman", "none", "sh"] {
            assert_eq!(h.act(&format!("source {tool} on x")), Err(ended::MISSING), "{tool}");
        }
        b.program("dnf", "exit 3");
        b.said();
        assert_eq!((h.act("source dnf on x"), b.said()), (Err(ended::FAILED), "".into()));
        b.process(300, 1, "dnf5", "/usr/bin/dnf5", &["dnf5", "upgrade"]);
        assert_eq!(h.act("source dnf on x"), Err(ended::BUSY));
    }

    #[test]
    fn a_source_of_apt_is_a_file() {
        let b = Bench::new();
        let mut h = b.helper();
        h.pm = Pm::Apt;
        b.pc.put(&format!("{APT}/my.list"), "deb x");
        b.pc.put(&format!("{APT}/notes.txt"), "");
        b.link(&format!("{APT}/link.list"), "my.list");
        assert_eq!((h.act("source apt off my.list"), b.said()), (Ok(()), "It is turned off.\n".into()));
        assert!(b.pc.exists(format!("{APT}/my.list.disabled")) && !b.pc.exists(format!("{APT}/my.list")));
        for line in ["off my.list", "on my.list", "off notes.txt", "off link.list", "on no.list.disabled", "off ../x.list", "on .disabled"] {
            assert_eq!((h.act(&format!("source apt {line}")), b.said()), (Err(WRONG), "Refused: that isn't a source.\n".into()), "{line}");
        }
        b.pc.put(&format!("{APT}/my.list"), "another");
        assert_eq!(
            (h.act("source apt on my.list.disabled"), b.said()),
            (Err(ended::FAILED), "There is already a file of the name my.list.\n".into())
        );
        std::fs::remove_file(b.pc.path(format!("{APT}/my.list"))).unwrap();
        // another file has the same source with another key
        let place = b.pc.path(APT);
        b.program(
            "apt-get",
            &format!("[ ! -e {}/my.list ] || {{ echo 'E: Conflicting values set for option Signed-By' >&2; exit 100; }}", place.display()),
        );
        assert_eq!(h.act("source apt on my.list.disabled"), Err(ended::FAILED));
        assert!(b.said().ends_with("apt can't read its sources any more. E: Conflicting values set for option Signed-By\n"));
        assert!(b.pc.exists(format!("{APT}/my.list.disabled")) && !b.pc.exists(format!("{APT}/my.list")));
        // that isn't its fault if it was so before
        b.program("apt-get", "exit 100");
        assert_eq!(h.act("source apt on my.list.disabled"), Ok(()));
        assert_eq!(b.pc.word(format!("{APT}/my.list")), "deb x");
    }

    #[test]
    fn a_remark_behind_the_head() {
        let text = "[one]\nname=One\n[two] # mine\nname=Two\n";
        assert_eq!(without(text, "one").as_deref(), Some("[two] # mine\nname=Two\n"));
        assert_eq!(says(text, "two"), [("name", "Two")]);
        assert_eq!(head("[a] b"), None);
    }

    const TWO: &str = "# made by hand\n[one]\nname=One\n#baseurl=http://x\nbaseurl=https://one.example/\n  https://two.example/\n\n# the second\n\
                       [two]\nname=Two\nenabled=0\n; the end\n";

    #[test]
    fn a_source_is_cut_out_of_a_text() {
        assert_eq!(without(TWO, "one").unwrap(), "# made by hand\n\n# the second\n[two]\nname=Two\nenabled=0\n; the end\n");
        assert_eq!(without(TWO, "two").unwrap(), TWO.replace("[two]\nname=Two\nenabled=0\n", ""));
        assert_eq!((without(TWO, "three"), without("one\n", "one"), without("#[one]\nx=1\n", "one")), (None, None, None));
        assert_eq!(without("[one]", "one").unwrap(), "");
        assert_eq!(without("[one]\n# only this\n[two]\n", "one").unwrap(), "# only this\n[two]\n");
        assert_eq!(without("[one]\na=1\n[two]\nb=2\n[one]\nc=3", "one").unwrap(), "[two]\nb=2\n");
    }

    #[test]
    fn removing_a_source_of_dnf() {
        let b = Bench::new();
        let mut h = b.helper();
        h.pm = Pm::Dnf;
        b.pc.put("/var/lib/here", "");
        b.program("rpm", "case $2 in */fedora.repo) echo fedora-repos;; *) exit 1;; esac");
        let file = |name: &str| format!("{DNF}/{name}");
        b.pc.put(&file("two.repo"), TWO);
        std::fs::set_permissions(b.pc.path(file("two.repo")), PermissionsExt::from_mode(0o640)).unwrap();
        b.pc.put(&file("fedora.repo"), "[fedora]\nname=Fedora\n");
        b.pc.put(&file("notes.txt"), "[two]\n");
        b.pc.put(&format!("{DNF_CHANGES}/99-config_manager.repo"), "[two]\nenabled=1\n[fedora]\nenabled=1\n");
        let kept = "The file as it was is kept: /var/lib/tux-crew/removed-sources/";
        assert_eq!((h.act("source dnf remove two"), b.said()), (Ok(()), format!("{kept}two.repo\nIt is removed.\n")));
        assert_eq!(b.pc.word(file("two.repo")), without(TWO, "two").unwrap().trim());
        let mode = |path: String| b.pc.path(path).metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(file("two.repo")), mode(format!("{ROOM}/{REMOVED}/two.repo"))), (0o640, 0o600));
        assert_eq!(b.pc.word(format!("{DNF_CHANGES}/99-config_manager.repo")), "[fedora]\nenabled=1");
        // the last one in its file takes the file with it, and the copy before stays
        assert_eq!((h.act("source dnf remove one"), b.said()), (Ok(()), format!("{kept}two.repo.2\nIt is removed.\n")));
        assert!(!b.pc.exists(file("two.repo")) && b.pc.word(format!("{ROOM}/{REMOVED}/two.repo")) == TWO.trim());
        // but a file of a package stays, or its next update would bring all of it back
        assert_eq!(h.act("source dnf remove fedora"), Ok(()));
        assert!(b.pc.exists(file("fedora.repo")) && b.pc.word(file("fedora.repo")).is_empty());
        assert!(!b.pc.exists(format!("{DNF_CHANGES}/99-config_manager.repo")));
        b.said();
        for name in ["two", "../two", "*", "-x", ""] {
            assert_eq!((h.act(&format!("source dnf remove {name}")), b.said()), (Err(WRONG), format!("{NO_SOURCE}\n")), "{name}");
        }
    }

    #[test]
    fn a_source_is_not_removed_without_a_copy_or_against_the_list() {
        let b = Bench::new();
        let mut h = b.helper();
        h.pm = Pm::Dnf;
        b.tells(&["rpm"]);
        b.pc.put("/var/lib/here", "");
        let file = format!("{DNF}/two.repo");
        b.pc.put(&file, TWO);
        h.never = Never::read(&words(&["f/etc/yum.repos.d"]));
        assert_eq!(h.act("source dnf remove two"), Err(ended::KEPT));
        h.never = Never::read("-");
        b.pc.put(&format!("{ROOM}/{REMOVED}"), "a file where the folder should be");
        assert_eq!(h.act("source dnf remove two"), Err(ended::FAILED));
        assert_eq!(b.pc.word(&file), TWO.trim());
        // through a link it would be another file
        std::fs::remove_file(b.pc.path(format!("{ROOM}/{REMOVED}"))).unwrap();
        std::fs::rename(b.pc.path(&file), b.pc.path("/etc/elsewhere")).unwrap();
        b.link(&file, b.pc.path("/etc/elsewhere"));
        assert_eq!(h.act("source dnf remove two"), Err(WRONG));
        assert_eq!(b.pc.word("/etc/elsewhere"), TWO.trim());
    }

    #[test]
    fn removing_a_source_of_the_others() {
        let b = Bench::new();
        let mut h = b.helper();
        b.tells(&["zypper", "flatpak"]);
        h.pm = Pm::Zypper;
        b.pc.put("/var/lib/here", "");
        b.pc.put(&format!("{ZYPPER}/two.repo"), TWO);
        let kept = "The file as it was is kept: /var/lib/tux-crew/removed-sources";
        assert_eq!(
            (h.act("source zypper remove two"), b.said()),
            (Ok(()), format!("{kept}/two.repo\nRAN zypper --non-interactive removerepo two\nIt is removed.\n"))
        );
        assert_eq!((h.act("source zypper remove three"), b.said()), (Err(WRONG), format!("{NO_SOURCE}\n")));
        for how in ["on", "off", "remove"] {
            assert!(h.act(&format!("source zypper {how} 2")) == Err(ended::FAILED) && b.said().starts_with("Refused: zypper takes this name"));
        }
        assert_eq!((h.act("source flatpak remove beta"), b.said()), (Ok(()), "RAN flatpak remote-delete --system beta\nIt is removed.\n".into()));

        h.pm = Pm::Pacman;
        b.pc.put("/etc/pacman.conf", "[options]\nSigLevel = Required\n\n[core]\nInclude = /etc/pacman.d/mirrorlist\n\n[own]\nServer = https://x/\n");
        assert_eq!((h.act("source pacman remove own"), b.said()), (Ok(()), format!("{kept}/pacman.conf\nIt is removed.\n")));
        assert_eq!(b.pc.word("/etc/pacman.conf"), "[options]\nSigLevel = Required\n\n[core]\nInclude = /etc/pacman.d/mirrorlist");
        assert_eq!((h.act("source pacman remove options"), b.said()), (Err(ended::MISSING), "Not available on this system.\n".into()));
        assert_eq!((h.act("source pacman remove own"), b.said()), (Err(WRONG), format!("{NO_SOURCE}\n")));

        h.pm = Pm::Apt;
        b.pc.put(&format!("{APT}/my.list"), "deb x");
        b.pc.put(&format!("{APT}/old.sources.disabled"), "URIs: x");
        b.pc.put(&format!("{APT}/notes.txt"), "");
        b.link(&format!("{APT}/link.list"), "my.list");
        for name in ["notes.txt", "link.list", "no.list", ".disabled", "../my.list"] {
            assert_eq!((h.act(&format!("source apt remove {name}")), b.said()), (Err(WRONG), format!("{NO_SOURCE}\n")), "{name}");
        }
        for name in ["my.list", "old.sources.disabled"] {
            assert_eq!((h.act(&format!("source apt remove {name}")), b.said()), (Ok(()), format!("{kept}/{name}\nIt is removed.\n")));
            assert!(!b.pc.exists(format!("{APT}/{name}")) && b.pc.exists(format!("{ROOM}/{REMOVED}/{name}")));
        }
        b.process(300, 1, "apt-get", "/usr/bin/apt-get", &["apt-get", "upgrade"]);
        b.pc.put(&format!("{APT}/my.list"), "deb x");
        assert_eq!(h.act("source apt remove my.list"), Err(ended::BUSY));
        assert!(b.pc.exists(format!("{APT}/my.list")));
    }

    #[test]
    fn repairing_flatpak() {
        let b = Bench::new();
        let mut h = b.helper();
        assert_eq!(h.act("flatpak-repair"), Err(ended::MISSING));
        b.said();
        b.program("flatpak", "echo \"RAN $*\"; [ \"$2\" != --installation=games ]");
        b.pc.put(
            "/etc/flatpak/installations.d/a.conf",
            "# x\n [Installation \"more\"] \nPath=/x\n[Installation \"a b\"]\n[Installation \"-x\"]\n[Other]\n",
        );
        assert_eq!((h.act("flatpak-repair"), b.said()), (Ok(()), "RAN repair\nInstallation more:\nRAN repair --installation=more\n".into()));
        b.pc.put("/etc/flatpak/installations.d/b.conf", "[Installation \"games\"]\n");
        b.pc.put("/etc/flatpak/installations.d/c.old", "[Installation \"old\"]\n");
        assert_eq!(h.act("flatpak-repair"), Err(ended::FAILED));
        assert!(b.said().ends_with("RAN repair --installation=games\n"));
        h.never = Never::read(&words(&["f/var/lib/flatpak/app"]));
        assert_eq!(h.act("flatpak-repair"), Err(ended::KEPT));
        assert!(!b.said().contains("RAN"));
    }
}
