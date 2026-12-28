// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Questions to the package manager that need no password: which updates wait, is its database whole, and which package has a file.

use std::sync::LazyLock;

use regex::Regex;

use crate::pc::{MISSING, Pc, TOO_SLOW};
use crate::preview::{APT_IN, APT_STEP, looked};
use crate::system::Pm;

/// The packages in the table of `dnf check-upgrade`: "name.arch", and the version.
pub(crate) fn dnf_table(out: &str) -> Vec<(String, String)> {
    let mut found = vec![];
    let mut begun: Vec<&str> = vec![];
    for line in out.lines() {
        if line.to_lowercase().starts_with("obsoleting") {
            break;
        }
        if line.contains("B/s |") {
            continue; // how dnf 4 gets its lists. The name of a source can look like one of a package
        }
        let mut parts: Vec<&str> = line.split_whitespace().collect();
        if !begun.is_empty() && line.starts_with(char::is_whitespace) {
            begun.append(&mut parts); // dnf 4 ends the line after a name or a version that is too long for its column
            parts = std::mem::take(&mut begun);
        }
        if let [name, version, _, ..] = parts[..] {
            begun.clear();
            if name.contains('.') && version.starts_with(|c: char| c.is_ascii_digit()) {
                found.push((name.into(), version.into()));
            }
        } else {
            begun = parts;
        }
    }
    found
}

/// The same as "name.arch version".
pub fn dnf_updates(out: &str) -> Vec<String> {
    dnf_table(out).into_iter().map(|(name, version)| format!("{name} {version}")).collect()
}

/// What `dnf check-upgrade` found. None when that isn't clear: 100 means that there are updates, so an empty list would be wrong.
pub fn dnf_answer(code: i32, out: &str) -> Option<Vec<String>> {
    static REPLACES: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?mi)^obsoleting").expect("a fixed pattern"));
    let names = dnf_updates(out);
    match code {
        0 => Some(names),
        100 if !names.is_empty() || REPLACES.is_match(out) => Some(names),
        _ => None,
    }
}

/// Updates that wait.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Waiting {
    pub names: Vec<String>,
    /// A source of packages couldn't be reached, so some of its updates may be missing here.
    pub lacks: bool,
}

/// dnf calls it a success when it leaves out a source that it can't reach, and "-q" would hide that.
pub(crate) fn ask_dnf(pc: &Pc, more: &[&str]) -> Option<Waiting> {
    static GONE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("Usable URL not found|Failed to download|Curl error|Ignoring repositories").expect("a fixed pattern"));
    let said = pc.ask(180.0, &[], [&["dnf", "check-upgrade"], more].concat());
    Some(Waiting { names: dnf_answer(said.code, said.out.trim())?, lacks: GONE.is_match(&said.errors) || GONE.is_match(&said.out) })
}

/// zypper ends with this when it left out a source that it couldn't read. What it says of the others is right.
pub(crate) const ZYPPER_SKIPPED: i32 = 106;

/// Names of waiting system updates, with their new versions. None when that can't be found out without a password.
pub fn pending_updates(pc: &Pc, pm: Pm) -> Option<Waiting> {
    if pm == Pm::Dnf {
        return ask_dnf(pc, &[]);
    }
    let mut lacks = false;
    let names = match pm {
        Pm::Apt => {
            looked(pc)?;
            // what is held back, or handed out to this PC later, isn't waiting for the user
            let (code, out) = pc.run_for(120.0, ["apt-get", "-s"].iter().chain(&APT_STEP));
            if code == 0 {
                Some(out.lines().filter_map(|line| APT_IN.captures(line)).map(|m| format!("{} {}", &m[1], &m[3])).collect())
            } else {
                let (code, out) = pc.run_for(120.0, ["apt", "list", "--upgradable"]);
                let row = |line: &str| Some(format!("{} {}", line.split_once('/')?.0, line.split_whitespace().nth(1)?));
                (code == 0).then(|| out.lines().filter_map(row).collect())
            }
        }
        Pm::Pacman => {
            let (code, out) = pc.run_for(180.0, ["checkupdates"]);
            matches!(code, 0 | 2).then(|| out.lines().map(String::from).collect())
        }
        Pm::Zypper => {
            let (code, out) = pc.run_for(180.0, ["zypper", "--non-interactive", "--no-refresh", "list-updates"]);
            let row = |line: &str| {
                let cells: Vec<&str> = line.split('|').map(str::trim).collect();
                Some(format!("{} {}", cells.get(2)?, cells.get(4)?))
            };
            lacks = code == ZYPPER_SKIPPED;
            (code == 0 || lacks).then(|| out.lines().filter(|line| line.starts_with("v ")).filter_map(row).collect())
        }
        Pm::Dnf | Pm::None => None,
    };
    Some(Waiting { names: names?, lacks })
}

/// What the package manager says about its own records.
#[derive(Debug, Clone, PartialEq)]
pub struct Database {
    pub fine: bool,
    pub report: String,
}

/// None: it can't be told.
pub fn package_database(pc: &Pc, pm: Pm) -> Option<Database> {
    let cmd: &[&str] = match pm {
        Pm::Dnf => &["dnf", "check"],
        Pm::Apt => &["dpkg", "--audit"],
        Pm::Pacman => &["pacman", "-Dk"],
        Pm::Zypper | Pm::None => return None,
    };
    let said = pc.ask(300.0, &[], cmd);
    let errors = if pm == Pm::Pacman { said.errors.trim() } else { "" }; // there it writes what is wrong
    let (code, report) = (said.code, format!("{}\n{errors}", said.out.trim()).trim().to_string());
    // it says nothing about the packages when its own settings are broken
    if matches!(code, TOO_SLOW | MISSING) || code != 0 && report.is_empty() {
        return None;
    }
    Some(Database { fine: code == 0 && !(pm == Pm::Apt && !report.is_empty()), report })
}

/// The package that a file is from.
pub fn file_owner(pc: &Pc, path: &str) -> Option<String> {
    let ask = |cmd: &[&str]| {
        let (code, out) = if pc.have(cmd[0]) { pc.run_for(10.0, cmd) } else { return None };
        // dpkg first says which package has moved the file of another one
        out.lines().find(|line| !line.starts_with("diversion by ")).filter(|_| code == 0).and_then(|line| line.split(':').next()).map(String::from)
    };
    ask(&["rpm", "-qf", "--qf", "%{NAME}\n", path]).or_else(|| ask(&["dpkg", "-S", path]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What dnf 5 and dnf 4 say, with the code for success.
    #[test]
    fn a_source_that_is_gone() {
        for (out, errors) in [
            (
                "",
                "Updating and loading repositories:\n>>> Curl error (7): Could not connect to server for http://192.0.2.1/x\nRepositories loaded.\n",
            ),
            (
                "copr:copr.example.org:one:two            1.2 MB/s |  13 MB     00:01\nLast metadata expiration check: 0:01:00 ago on Sat.\n",
                "Error: Failed to download metadata for repo 'gone': Cannot download repomd.xml\nIgnoring repositories: gone\n",
            ),
        ] {
            let folder = tempfile::tempdir().unwrap();
            let pc = Pc::pretend(folder.path()).answers(|_| Some((0, out.into()))).errors(|_| errors.into());
            assert_eq!(pending_updates(&pc, Pm::Dnf), Some(Waiting { names: vec![], lacks: true }));
        }
    }
    use std::os::unix::fs::PermissionsExt;

    fn pc(programs: &[(&str, i32, &str)]) -> (Pc, tempfile::TempDir) {
        let folder = tempfile::tempdir().unwrap();
        (Pc::pretend(folder.path()).programs(programs), folder)
    }

    #[test]
    fn dnf4_wraps_long_names() {
        let out = "Security: kernel-core-6.1 is an installed security update\n\
                   a-very-long-package-name-that-needs-its-own-line.noarch\n      1.2-3.el10    baseos\nbash.x86_64  5.2-1  baseos\n\
                   Obsoleting Packages\nold.noarch 1 x\n";
        assert_eq!(dnf_updates(out), ["a-very-long-package-name-that-needs-its-own-line.noarch 1.2-3.el10", "bash.x86_64 5.2-1"]);
    }

    /// What doesn't fit into its column ends the line. Versions of modules are longer than any column.
    #[test]
    fn dnf4_wraps_long_versions() {
        let out = "nodejs.x86_64 1:20.18.2-1.module+el9.5.0+22758+4ad2c198\n                                rhel-9-appstream-rpms\n\
                   nodejs-full-i18n-with-a-long-name.x86_64\n              1:20.18.2-1.module+el9.5.0+22758+4ad2c198\n                                rhel-9-appstream-rpms\n\
                   bash.x86_64   5.1.8-9.el9_5   baseos\n";
        assert_eq!(
            dnf_updates(out),
            [
                "nodejs.x86_64 1:20.18.2-1.module+el9.5.0+22758+4ad2c198",
                "nodejs-full-i18n-with-a-long-name.x86_64 1:20.18.2-1.module+el9.5.0+22758+4ad2c198",
                "bash.x86_64 5.1.8-9.el9_5"
            ]
        );
    }

    /// Exit code 100 means that updates wait. "Up to date" would be a lie then.
    #[test]
    fn dnf_says_there_is_something_that_nobody_understands() {
        let waiting = |code, out| pending_updates(&pc(&[("dnf check-upgrade", code, out)]).0, Pm::Dnf).map(|all| all.names);
        assert_eq!(waiting(100, "a new kind of table"), None);
        assert_eq!(waiting(0, ""), Some(vec![]));
        assert_eq!(waiting(100, "Obsoleting packages\nnew.noarch 2 x\n    old.noarch 1 x\n"), Some(vec![]));
        assert_eq!(waiting(100, "bash.x86_64 5.2-1 baseos"), Some(vec!["bash.x86_64 5.2-1".into()]));
        assert_eq!(waiting(1, "bash.x86_64 5.2-1 baseos"), None);
    }

    #[test]
    fn updates_of_pacman_and_zypper() {
        let pacman = |code| pending_updates(&pc(&[("checkupdates", code, "bash 5.2-1 -> 5.2-2")]).0, Pm::Pacman);
        let all = |names: &[&str]| Some(Waiting { names: names.iter().map(|name| name.to_string()).collect(), lacks: false });
        assert_eq!((pacman(0), pacman(1)), (all(&["bash 5.2-1 -> 5.2-2"]), None));
        assert_eq!(pending_updates(&pc(&[]).0, Pm::Pacman), None);
        let table = "S | Repository | Name | Current | Available | Arch\n--+--\nv | Main | bash | 5.2-1 | 5.2-2 | x86_64\nv | odd";
        let zypper = pc(&[("zypper --non-interactive --no-refresh list-updates", 0, table)]).0;
        assert_eq!(pending_updates(&zypper, Pm::Zypper), all(&["bash 5.2-2"]));
        assert_eq!(pending_updates(&zypper, Pm::None), None);
        let some = pc(&[("zypper --non-interactive --no-refresh list-updates", 106, table)]).0;
        assert_eq!(pending_updates(&some, Pm::Zypper), Some(Waiting { names: vec!["bash 5.2-2".into()], lacks: true }));
    }

    #[test]
    fn a_package_database_that_complains() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        let program = pc.put("/bin/pacman", "#!/bin/sh\necho \"error: missing 'foo' dependency for 'bar'\" >&2\nexit 1\n");
        std::fs::set_permissions(program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let pc = pc.with_env("PATH", format!("{}/bin:/usr/bin:/bin", folder.path().display()));
        let found = package_database(&pc, Pm::Pacman).unwrap();
        assert!(!found.fine && found.report.contains("missing 'foo'"), "{found:?}");
    }

    /// Such as dnf with a broken settings file: that says nothing about the database.
    #[test]
    fn a_check_that_failed_without_a_word() {
        let check = |code, out| package_database(&pc(&[("dnf check", code, out)]).0, Pm::Dnf).map(|d| (d.fine, d.report));
        assert_eq!(check(1, ""), None);
        assert_eq!(check(1, "a requires b"), Some((false, "a requires b".into())));
        assert_eq!(check(0, ""), Some((true, String::new())));
        assert_eq!(package_database(&pc(&[]).0, Pm::Dnf), None);
        assert_eq!(package_database(&pc(&[("dpkg --audit", 0, "half installed")]).0, Pm::Apt).map(|d| d.fine), Some(false));
    }

    #[test]
    fn which_package_a_file_is_from() {
        let owner = |programs| file_owner(&pc(programs).0, "/usr/bin/ls");
        assert_eq!(owner(&[("rpm", 1, ""), ("rpm -qf --qf %{NAME}\n /usr/bin/ls", 0, "coreutils\ncoreutils")]), Some("coreutils".into()));
        assert_eq!(
            owner(&[("rpm", 1, "not owned"), ("dpkg", 1, ""), ("dpkg -S /usr/bin/ls", 0, "coreutils: /usr/bin/ls")]),
            Some("coreutils".into())
        );
        assert_eq!(owner(&[]), None);
    }
}
