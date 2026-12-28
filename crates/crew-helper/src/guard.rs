// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The never-touch list: folders and packages of the user that must stay. The app sends it before the first action, and a schedule has its own copy.
//! Nothing here deletes or removes anything before the list is known, and every deletion asks it right before. It can only make this helper do less.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use crew_base::system::Pm;
use crew_base::{base64, ended, files};

use crate::helper::{Helper, Step};
use crate::out::name_of;
use crate::removals::Package;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Never {
    folders: Vec<PathBuf>,
    packages: BTreeSet<String>,
    /// As it came, for the copy of a schedule.
    pub words: String,
}

impl Never {
    /// words: "-" for an empty list, or base64 of "f/a/folder" and "pname", with a zero byte after each. None: it is damaged, and that must never
    /// count as empty.
    pub fn read(words: &str) -> Option<Never> {
        let mut list = Never { words: words.into(), ..Never::default() };
        if words == "-" {
            return Some(list);
        }
        let bytes = base64::decode(words)?;
        for entry in bytes.strip_suffix(b"\0")?.split(|b| *b == 0) {
            match entry {
                [b'f', path @ ..] => {
                    let path = Path::new(OsStr::from_bytes(path));
                    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
                        return None;
                    }
                    list.folders.push(path.into());
                }
                [b'p', name @ ..] if !name.is_empty() => {
                    list.packages.insert(std::str::from_utf8(name).ok()?.into());
                }
                _ => return None,
            }
        }
        Some(list)
    }

    /// Is this path in one of the folders, or one of them in it?
    fn touches(&self, path: &Path) -> bool {
        self.folders.iter().any(|f| path.starts_with(f) || f.starts_with(path))
    }

    pub fn folders(&self) -> impl Iterator<Item = &Path> {
        self.folders.iter().map(PathBuf::as_path)
    }

    pub fn has_package(&self, name: &str) -> bool {
        self.packages.contains(name)
    }
}

/// keep <words>
pub fn keep(h: &mut Helper, words: &[&str]) -> Step {
    h.never = match words {
        [words] => Never::read(words),
        _ => None,
    };
    if h.never.is_none() { h.end(ended::FAILED, "The never-touch list can't be read.") } else { Ok(()) }
}

/// /lib and /usr/lib are the same folder now, but some packages still write the old name.
fn merged(path: &Path) -> PathBuf {
    let mut parts = path.components().skip(1);
    match parts.next().and_then(|first| first.as_os_str().to_str()) {
        Some("bin" | "sbin" | "lib" | "lib64") => Path::new("/usr").join(path.strip_prefix("/").unwrap_or(path)),
        _ => path.into(),
    }
}

impl Helper {
    pub fn known_list(&self) -> Result<&Never, i32> {
        match &self.never {
            Some(list) => Ok(list),
            None => self.end(ended::KEPT, "Your never-touch list can't be read, so nothing is deleted."),
        }
    }

    /// Must this stay? Also through links: the app sends where the folders on the list really are.
    pub fn keeps(&self, path: &Path) -> Result<bool, i32> {
        let list = self.known_list()?;
        if list.folders.is_empty() {
            return Ok(false);
        }
        let real = self.pc.shown(&files::real_path(&self.pc.path(path)));
        Ok(list.touches(path) || list.touches(&real))
    }

    /// Says so and fails if one of them must stay.
    pub fn spare(&self, paths: &[&Path]) -> Step {
        let mut end = Ok(());
        self.known_list()?;
        for path in paths {
            if self.keeps(path)? {
                self.say(format!("{} stays: it is on your never-touch list, or a part of it is.", name_of(path)));
                end = Err(ended::KEPT);
            }
        }
        end
    }

    /// A removal goes as a whole or not at all, because a package can need another one on the list.
    pub fn spare_packages(&self, going: &[Package]) -> Step {
        let list = self.known_list()?;
        let stop = |what: &str| {
            self.end(ended::KEPT, format!("Nothing is removed: the package manager would also remove {what}, which is on your never-touch list."))
        };
        if let Some(package) = going.iter().find(|p| list.has_package(p.bare(self.pm))) {
            return stop(package.bare(self.pm));
        }
        if list.folders.is_empty() || going.is_empty() {
            return Ok(());
        }
        let kept: BTreeSet<PathBuf> = list.folders.iter().map(|f| merged(f)).collect();
        let Some(files) = self.package_files(going) else {
            return self.end(
                ended::KEPT,
                "Nothing is removed: it couldn't be checked whether one of the packages has files in a folder on your never-touch list.",
            );
        };
        let in_kept = |path: &&PathBuf| path.is_absolute() && merged(path).ancestors().any(|p| kept.contains(p));
        match files.iter().find(in_kept) {
            Some(file) => stop(&name_of(&merged(file))),
            None => Ok(()),
        }
    }

    /// What these packages have installed. None: the package manager didn't say it for all of them.
    fn package_files(&self, packages: &[Package]) -> Option<Vec<PathBuf>> {
        let mut cmd = match self.pm {
            Pm::Dnf | Pm::Zypper => vec!["rpm", "-ql", "--"],
            Pm::Apt => vec!["dpkg-query", "-L", "--"],
            Pm::Pacman => vec!["pacman", "-Qlq", "--"],
            Pm::None => return None,
        };
        cmd.extend(packages.iter().map(|p| p.name.as_str()));
        let said = self.ask(&cmd);
        said.worked().then(|| said.out.split(|b| *b == b'\n').map(|line| PathBuf::from(OsStr::from_bytes(line))).collect())
    }

    /// A snap takes old versions of its data along, also those in home folders.
    pub fn keeps_snap(&self, name: &str) -> Result<bool, i32> {
        let list = self.known_list()?;
        if list.has_package(name) {
            return Ok(true);
        }
        if list.folders.is_empty() {
            return Ok(false);
        }
        // an account from the network isn't always in the list of accounts
        let has = |folder: &PathBuf| {
            let parts: Vec<&OsStr> = folder.iter().collect();
            parts.windows(2).any(|two| two[0] == "snap" && two[1] == name)
        };
        if list.folders.iter().any(has) {
            return Ok(true);
        }
        let Some(accounts) = self.accounts() else { return Ok(true) };
        let homes = accounts.into_iter().map(|a| a.home).filter(|home| home.is_absolute() && *home != Path::new("/")).map(|home| home.join("snap"));
        for folder in ["/var/snap", "/snap", "/var/lib/snapd/snap"].into_iter().map(PathBuf::from).chain(homes) {
            if self.keeps(&folder.join(name))? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Bench, words};

    #[test]
    fn a_damaged_list_is_never_an_empty_one() {
        let list = Never::read(&words(&["f/home/alex/odd \u{1f427}\n name", "f/", "pgimp"])).unwrap();
        assert_eq!(list.folders, [Path::new("/home/alex/odd \u{1f427}\n name"), Path::new("/")]);
        assert!(list.has_package("gimp") && !list.has_package("gim"));
        assert_eq!(Never::read("-").unwrap().folders.len(), 0);
        // "Zg==": without the zero byte at the end, a part of it is missing
        for bad in [
            "",
            "?",
            "--",
            "Zg==",
            "Zg=",
            "$(id)",
            &words(&["x/a"]),
            &words(&["fa"]),
            &words(&["f"]),
            &words(&["p"]),
            &words(&["", "f/a"]),
            &words(&["f/a/../b"]),
        ] {
            assert_eq!(Never::read(bad), None, "{bad}");
        }
    }

    #[test]
    fn nothing_is_deleted_while_it_is_unknown() {
        let b = Bench::new();
        let mut h = b.helper();
        assert_eq!(h.act(&format!("keep {}", words(&["f/a"]))), Ok(()));
        assert_eq!(h.spare(&[Path::new("/b")]), Ok(()));
        for line in ["keep ?", "keep", "keep - -", "keep Zg"] {
            h.never = Some(Never::default());
            assert_eq!(h.act(line), Err(ended::FAILED));
            assert_eq!(b.said(), "The never-touch list can't be read.\n");
            assert_eq!(
                (h.spare(&[Path::new("/b")]), h.spare(&[]), h.spare_packages(&[])),
                (Err(ended::KEPT), Err(ended::KEPT), Err(ended::KEPT)),
                "{line}"
            );
            assert_eq!(b.said().matches("Your never-touch list can't be read, so nothing is deleted.").count(), 3);
        }
    }

    #[test]
    fn folders_through_links_and_both_ways() {
        let b = Bench::new();
        let mut h = b.helper();
        b.pc.put("/data/cache/x", "");
        std::fs::create_dir_all(b.pc.path("/var")).unwrap();
        std::os::unix::fs::symlink(b.pc.path("/data"), b.pc.path("/var/lib")).unwrap();
        h.never = Never::read(&words(&["f/data/cache", "f/home/alex/my files/"]));
        let keeps = |path: &str| h.keeps(Path::new(path)).unwrap();
        assert!(
            ["/data/cache", "/data", "/data/cache/x/y", "/var/lib/cache", "/var/lib/cache/not there", "/home/alex", "/home/alex/my files/a", "/"]
                .into_iter()
                .all(keeps)
        );
        assert!(!["/data/cache2", "/data/x", "/var/lib/x", "/home/alex/my", "/home/alexander"].into_iter().any(keeps));
        assert_eq!(h.spare(&[Path::new("/data/x"), Path::new("/var/lib/cache/a\nb")]), Err(ended::KEPT));
        assert_eq!(b.said(), "/var/lib/cache/a?b stays: it is on your never-touch list, or a part of it is.\n");
    }

    #[test]
    fn packages_with_a_file_in_a_kept_folder() {
        let b = Bench::new();
        let mut h = b.helper();
        h.pm = Pm::Apt;
        let list = [Package::new("libfoo:i386", "1.0"), Package::new("gimp", "3")];
        b.program("dpkg-query", "[ \"$*\" = '-L -- libfoo:i386 gimp' ] && printf '/.\\n/lib\\n/lib/x/foo.so\\n/opt/gimp/a\\n'");
        for (kept, what) in
            [("f/usr/lib/x", "/usr/lib/x/foo.so"), ("f/opt/gimp/a", "/opt/gimp/a"), ("f/", "/."), ("plibfoo", "libfoo"), ("pgimp", "gimp")]
        {
            h.never = Never::read(&words(&[kept]));
            assert_eq!(h.spare_packages(&list), Err(ended::KEPT), "{kept}");
            assert_eq!(b.said(), format!("Nothing is removed: the package manager would also remove {what}, which is on your never-touch list.\n"));
        }
        for free in [&["f/usr/lib/xy", "f/opt/gimp/a/b", "pfoo"][..], &[]] {
            h.never = if free.is_empty() { Some(Never::default()) } else { Never::read(&words(free)) };
            assert_eq!(h.spare_packages(&list), Ok(()));
        }
        // a list that can't be checked is no list without kept files
        b.program("dpkg-query", "echo /usr/x; exit 1");
        h.never = Never::read(&words(&["f/a"]));
        assert_eq!(h.spare_packages(&list), Err(ended::KEPT));
        assert!(b.said().contains("couldn't be checked"));
    }

    #[test]
    fn data_of_snaps() {
        let b = Bench::new();
        let mut h = b.helper();
        for (kept, stays) in [
            ("pgimp", true),
            ("f/home/alex/snap/gimp", true),
            ("f/net/home/snap/gimp/x", true),
            ("f/var/snap", true),
            ("f/home/alex/snap/gimp2", false),
            ("f/home/alex/x", false),
        ] {
            h.never = Never::read(&words(&[kept]));
            assert_eq!(h.keeps_snap("gimp"), Ok(stays), "{kept}");
        }
        b.program("getent", "exit 1");
        assert_eq!(h.keeps_snap("gimp"), Ok(true)); // nobody knows whose data it is
        h.never = None;
        assert_eq!(h.keeps_snap("gimp"), Err(ended::KEPT));
    }
}
