// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Programs on this PC with security holes that everybody knows about, from the lists of the distribution itself. Not every distribution has one, and
//! some only name the holes for which they have an update.

use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::pc::Pc;
use crate::system::{Pm, System, os_release};
use crate::{packages, preview, security, tr, xml};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Low,
    Medium,
    High,
    Critical,
}

impl Severity {
    fn of(word: &str) -> Option<Severity> {
        match word.to_lowercase().trim() {
            "critical" => Some(Severity::Critical),
            "high" | "important" => Some(Severity::High),
            "medium" | "moderate" => Some(Severity::Medium),
            "low" | "minor" => Some(Severity::Low),
            _ => None,
        }
    }

    pub fn word(self) -> String {
        match self {
            Severity::Critical => tr!("critical"),
            Severity::High => tr!("high"),
            Severity::Medium => tr!("medium"),
            Severity::Low => tr!("minor"),
        }
    }
}

/// The holes of one program, or those that one update closes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Weak {
    /// The packages that are installed.
    pub packages: Vec<String>,
    /// Their numbers, such as CVE-2026-1234.
    pub holes: Vec<String>,
    /// The worst of them, if anybody says.
    pub severity: Option<Severity>,
    /// An update closes at least one of them.
    pub fixed: bool,
    pub text: String,
    pub website: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Known {
    pub all: Vec<Weak>,
    /// Holes without an update are in there, too.
    pub whole: bool,
    /// Whose list it is.
    pub source: &'static str,
    /// When the system fetched it. None: just now, if it had to.
    pub at: Option<f64>,
    /// Why it can have gaps.
    pub gaps: Option<String>,
}

impl Known {
    pub fn fixed(&self) -> usize {
        self.all.iter().filter(|one| one.fixed).count()
    }
}

/// Does anything here know the holes of this distribution, or say why nothing does?
pub fn any(pc: &Pc, pm: Pm) -> bool {
    pm != Pm::None || pc.have("glsa-check")
}

/// The program that knows the holes on this distribution and isn't there yet, by the name of its package.
pub fn lacks(pc: &Pc, pm: Pm) -> Option<&'static str> {
    match pm {
        // the list of Debian says nothing about the packages of Ubuntu and its relatives
        Pm::Apt if is_debian(pc) && !pc.have("debsecan") => Some("debsecan"),
        Pm::Pacman if !pc.have("arch-audit") => Some("arch-audit"),
        _ => None,
    }
}

/// Does the list also have the holes without an update?
pub fn is_whole(pc: &Pc, pm: Pm) -> bool {
    match pm {
        Pm::Apt => is_debian(pc) && pc.have("debsecan"),
        Pm::Pacman => pc.have("arch-audit"),
        Pm::Dnf | Pm::Zypper | Pm::None => false,
    }
}

/// Said instead of "none" when nobody looked for updates for days.
fn old(pc: &Pc, at: Option<f64>) -> Option<String> {
    let at = at.filter(|at| preview::is_stale(pc, *at))?;
    Some(tr!("The system last looked for updates {when}, so newer ones are missing here.", when = preview::when(pc, at)))
}

fn is_debian(pc: &Pc) -> bool {
    os_release(pc).get("ID").is_some_and(|id| id == "debian")
}

fn cves(text: &str) -> Vec<String> {
    static CVE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bCVE-[0-9]{4}-[0-9]{4,}\b").expect("a fixed pattern"));
    let mut all: Vec<String> = vec![];
    for one in CVE.find_iter(text) {
        if !all.iter().any(|old| old == one.as_str()) {
            all.push(one.as_str().into());
        }
    }
    all
}

/// Err: why there is no list.
pub fn look(pc: &Pc, system: &System) -> Result<Known, String> {
    if !is_whole(pc, system.pm) && matches!(system.pm, Pm::Dnf | Pm::Zypper | Pm::Apt) && !security::marks_updates(pc, system.pm) {
        return Err(none());
    }
    let mut known = match system.pm {
        Pm::Dnf if pc.run_for(20.0, ["dnf", "--version"]).1.contains("dnf5") => dnf5(pc),
        Pm::Dnf => dnf4(pc),
        Pm::Zypper => zypper(pc),
        Pm::Apt if is_whole(pc, Pm::Apt) => debsecan(pc),
        Pm::Apt => apt(pc),
        Pm::Pacman if pc.have("arch-audit") => arch(pc),
        Pm::Pacman => return Err(tr!("The list of Arch Linux is read by the program arch-audit, which isn't installed.")),
        Pm::None if pc.have("glsa-check") => gentoo(pc),
        Pm::None => Err(none()),
    }?;
    if system.pm == Pm::Dnf && packages::ask_dnf(pc, &["--security"]).is_none_or(|waiting| waiting.lacks) {
        known.gaps = Some(preview::some_sources()); // dnf leaves out a source that it can't reach, and says that only there
    }
    if let Some(why) = known.gaps.clone().filter(|_| known.all.is_empty()) {
        return Err(why); // an empty list would say that all is well
    }
    known.all.sort_by(|a, b| (b.fixed, b.severity, a.packages.first()).cmp(&(a.fixed, a.severity, b.packages.first())));
    Ok(known)
}

pub fn none() -> String {
    tr!("This distribution publishes no list that says which holes the programs on this PC have. Installing all updates is what helps here.")
}

fn dnf5(pc: &Pc) -> Result<Known, String> {
    let ask = |what: &str| {
        let said = pc.ask(180.0, &[], ["dnf", "-q", "advisory", what, "--security", "--json"]);
        if said.code != 0 { None } else { serde_json::from_str::<Value>(if said.out.trim().is_empty() { "[]" } else { &said.out }).ok() }
    };
    // while there are none, dnf writes {} or nothing
    let rows = |all: Value| all.as_array().cloned().unwrap_or_default();
    let list = rows(ask("list").ok_or_else(preview::offline)?);
    let texts = if list.is_empty() { vec![] } else { ask("info").map(rows).unwrap_or_default() };
    let mut all: BTreeMap<String, Weak> = BTreeMap::new();
    for row in &list {
        let get = |name: &str| row[name].as_str().unwrap_or_default();
        let one = all.entry(get("name").into()).or_default();
        one.packages.push(name_of(get("nevra")).into());
        one.severity = Severity::of(get("severity"));
    }
    for text in &texts {
        let Some(one) = text["Name"].as_str().and_then(|name| all.get_mut(name)) else { continue };
        one.holes = cves(&text.to_string());
        one.text = text["Description"].as_str().unwrap_or_default().trim().into();
    }
    Ok(Known { all: updates(pc, all), whole: false, source: "dnf", at: None, gaps: None })
}

/// What stands before the version: "krb5-libs-1.22.3-1.fc45.x86_64" is krb5-libs.
fn name_of(nevra: &str) -> &str {
    nevra.rsplitn(3, '-').last().unwrap_or(nevra)
}

/// A part of an advisory: "       CVEs: CVE-2026-1", and below it "           : CVE-2026-2".
fn part(block: &str, name: &str) -> String {
    let rows = block.lines().skip(1).map_while(|line| line.split_once(':')).map(|(head, text)| (head.trim(), text.strip_prefix(' ').unwrap_or(text)));
    let mut rows = rows.skip_while(|(head, _)| *head != name);
    let first = rows.next().map(|(_, text)| text);
    first.into_iter().chain(rows.take_while(|(head, _)| head.is_empty()).map(|(_, text)| text)).collect::<Vec<_>>().join("\n").trim().to_string()
}

fn updates(pc: &Pc, all: BTreeMap<String, Weak>) -> Vec<Weak> {
    let release = os_release(pc).get("VERSION_ID").and_then(|id| Some(id.split('.').next()?.to_string())).unwrap_or_default();
    let done = |(name, mut one): (String, Weak)| {
        one.website = match name.split_once('-').map(|(start, _)| start) {
            Some("FEDORA") => format!("https://bodhi.fedoraproject.org/updates/{name}"),
            Some("RHSA") => format!("https://access.redhat.com/errata/{name}"),
            Some("RLSA") => format!("https://errata.rockylinux.org/{name}"),
            Some("ALSA") => format!("https://errata.almalinux.org/{release}/{}.html", name.replace(':', "-")),
            _ => String::new(),
        };
        if one.holes.is_empty() {
            one.holes = vec![name];
        }
        one.packages.sort();
        one.packages.dedup();
        one.fixed = true;
        one
    };
    all.into_iter().map(done).collect()
}

/// "RHSA-2026:1234 Important/Sec. openssl-1:3.0.7-1.el9.x86_64", and what "info" says about each of them.
fn dnf4(pc: &Pc) -> Result<Known, String> {
    let ask = |what: &str| pc.ask(180.0, &[], ["dnf", "-q", "updateinfo", what, "--security", "--updates"]);
    let said = ask("list");
    if said.code != 0 {
        return Err(preview::offline());
    }
    let row = |line: &str| {
        let [id, level, package] = line.split_whitespace().collect::<Vec<_>>()[..] else { return None };
        level.contains("Sec.").then(|| (id.to_string(), Severity::of(level.split('/').next().unwrap_or_default()), name_of(package).to_string()))
    };
    let mut all: BTreeMap<String, Weak> = BTreeMap::new();
    for (id, severity, package) in said.out.lines().filter_map(row) {
        let one = all.entry(id).or_default();
        one.packages.push(package);
        one.severity = severity;
    }
    let texts = if all.is_empty() { String::new() } else { ask("info").out };
    for block in texts.split("  Update ID: ").skip(1) {
        let Some(one) = block.lines().next().and_then(|id| all.get_mut(id.trim())) else { continue };
        one.holes = cves(&part(block, "CVEs"));
        one.text = part(block, "Description");
    }
    Ok(Known { all: updates(pc, all), whole: false, source: "dnf", at: None, gaps: None })
}

fn zypper(pc: &Pc) -> Result<Known, String> {
    let said = pc.ask(180.0, &[], ["zypper", "--non-interactive", "--no-refresh", "--xmlout", "list-patches", "--category", "security"]);
    let whole = said.out.find("<stream>").and_then(|at| said.out.get(at..said.out.rfind("</stream>")? + 9)).and_then(xml::read);
    let Some(root) = whole.filter(|_| said.code == 0 || said.code == packages::ZYPPER_SKIPPED) else { return Err(preview::offline()) };
    let weak = |one: &xml::Node| {
        let inside = |tag: &str| one.child(tag).map(|node| node.whole_text().trim().to_string()).unwrap_or_default();
        let issues: Vec<&str> = one.all("issue").iter().filter_map(|issue| issue.get("id")).collect();
        let holes = cves(&format!("{} {}", issues.join(" "), inside("description")));
        // "Security update for openssl-3"
        let summary = inside("summary");
        let package = summary.rsplit_once(" for ").map_or(summary.as_str(), |(_, name)| name).to_string();
        Weak {
            packages: vec![package],
            holes: if holes.is_empty() { vec![one.get("name").unwrap_or_default().into()] } else { holes },
            severity: one.get("severity").and_then(Severity::of),
            fixed: true,
            text: inside("description"),
            website: String::new(),
        }
    };
    let rows = root.all("update");
    let at = preview::zypper_looked(pc);
    let gaps = (said.code == packages::ZYPPER_SKIPPED).then(preview::some_sources).or_else(|| old(pc, at));
    Ok(Known { all: rows.into_iter().filter(|one| preview::needed_security(one)).map(weak).collect(), whole: false, source: "zypper", at, gaps })
}

fn debsecan(pc: &Pc) -> Result<Known, String> {
    let release = os_release(pc);
    let suite = release.get("VERSION_CODENAME").cloned().unwrap_or_else(|| "sid".into());
    let ask = |more: &[&str]| pc.ask(120.0, &[], [&["debsecan", "--suite", suite.as_str()], more].concat());
    let said = ask(&["--format", "detail"]);
    if said.code != 0 {
        return Err(preview::offline());
    }
    let fixed = ask(&["--only-fixed", "--format", "simple"]);
    if fixed.code != 0 {
        return Err(preview::offline()); // all of them would look as if there were no update
    }
    let fixed: HashSet<(&str, &str)> = fixed.out.lines().filter_map(|line| line.trim().split_once(' ')).collect();
    Ok(Known { all: from_debian(&said.out, &fixed), whole: true, source: "debsecan", at: None, gaps: None })
}

/// Blocks such as "CVE-2026-3184 (low urgency)", a text, "installed: bsdutils 1:2.41" and "(built from util-linux 2.41)". fixed: holes with their
/// packages for which an update waits.
fn from_debian(out: &str, fixed: &HashSet<(&str, &str)>) -> Vec<Weak> {
    let mut all: BTreeMap<&str, Weak> = BTreeMap::new();
    for block in out.split("\n\n") {
        let mut lines = block.trim_start_matches('\n').lines();
        let Some(first) = lines.next() else { continue };
        let (hole, how) = first.split_once(" (").unwrap_or((first, ""));
        let rest: Vec<&str> = lines.map(str::trim).collect();
        let Some(package) = rest.iter().find_map(|line| line.strip_prefix("installed: ")?.split(' ').next()) else { continue };
        let source = rest.iter().find_map(|line| line.strip_prefix("(built from ")?.split(' ').next()).unwrap_or(package);
        let one = all.entry(source).or_default();
        if !one.packages.iter().any(|old| old == package) {
            one.packages.push(package.into());
        }
        one.fixed |= fixed.contains(&(hole, package));
        one.severity = one.severity.max(how.split([',', ')']).find_map(|part| Severity::of(part.trim().strip_suffix(" urgency")?)));
        if !one.holes.iter().any(|old| old == hole) {
            one.holes.push(hole.into());
            let text = rest.first().filter(|text| !text.starts_with("installed:")).copied().unwrap_or_default();
            one.text += &format!("{}{hole}: {text}", if one.text.is_empty() { "" } else { "\n" });
        }
    }
    let done = |(source, one): (&str, Weak)| Weak { website: format!("https://security-tracker.debian.org/tracker/source-package/{source}"), ..one };
    all.into_iter().map(done).collect()
}

/// Ubuntu and its relatives: which updates come from the part of the distribution that is for security.
fn apt(pc: &Pc) -> Result<Known, String> {
    let Some(at) = preview::looked(pc) else { return Err(preview::never()) };
    let (code, out) = pc.run_for(120.0, ["apt", "list", "--upgradable", "-a"]);
    if code != 0 {
        return Err(preview::offline());
    }
    let weak = |name: String| Weak { website: String::new(), packages: vec![name], fixed: true, ..Weak::default() };
    let at = Some(at);
    Ok(Known { all: preview::apt_security(&out).into_iter().map(weak).collect(), whole: false, source: "apt", at, gaps: old(pc, at) })
}

fn arch(pc: &Pc) -> Result<Known, String> {
    let said = pc.ask(60.0, &[], ["arch-audit", "--json"]);
    let rows = serde_json::from_str::<Value>(if said.code == 0 && said.out.trim().is_empty() { "[]" } else { &said.out }).ok();
    let Some(rows) = rows.as_ref().and_then(Value::as_array) else { return Err(preview::offline()) };
    let weak = |row: &Value| {
        let text = |name: &str| row[name].as_str().unwrap_or_default();
        let all =
            |name: &str| row[name].as_array().map(|all| all.iter().filter_map(|one| Some(one.as_str()?.to_string())).collect()).unwrap_or_default();
        Weak {
            packages: all("packages"),
            holes: all("issues"),
            severity: Severity::of(text("severity")),
            fixed: text("status") == "Fixed", // otherwise the number is that of an update that is still tried out
            text: text("type").into(),
            website: format!("https://security.archlinux.org/{}", text("name")),
        }
    };
    Ok(Known { all: rows.iter().map(weak).collect(), whole: true, source: "arch-audit", at: None, gaps: None })
}

/// "202412-01 [N] OpenSSL: Multiple Vulnerabilities ( dev-libs/openssl )"
fn gentoo(pc: &Pc) -> Result<Known, String> {
    let said = pc.ask(180.0, &[], ["glsa-check", "-n", "-l", "affected"]);
    if said.code != 0 && !said.out.contains("[N]") {
        return Err(tr!("The list of Gentoo isn't on this PC yet. It comes with the package tree, when that is updated."));
    }
    let weak = |line: &str| {
        let (id, rest) = line.split_once(" [N] ")?;
        let (text, packages) = rest.rsplit_once(" (")?;
        let packages = packages.trim_end_matches([')', ' ']).split_whitespace().filter(|name| *name != "...").map(String::from).collect();
        let website = format!("https://security.gentoo.org/glsa/{id}");
        Some(Weak { packages, holes: vec![format!("GLSA-{id}")], severity: None, fixed: true, text: text.trim().into(), website })
    };
    Ok(Known { all: said.out.lines().filter_map(weak).collect(), whole: false, source: "glsa-check", at: None, gaps: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pc(dir: &tempfile::TempDir, id: &str, programs: &[(&str, i32, &str)]) -> Pc {
        let pc = Pc::pretend(dir.path()).programs(programs);
        pc.put("/etc/os-release", format!("ID={id}\nVERSION_CODENAME=trixie\n"));
        pc
    }

    fn system(pm: Pm) -> System {
        System { pm, ..System::default() }
    }

    #[test]
    fn fedora() {
        let dir = tempfile::tempdir().unwrap();
        let list = r#"[{"name":"FEDORA-2026-1","type":"security","severity":"Low","nevra":"curl-8.21.0-13.fc45.x86_64"},{"name":"FEDORA-2026-1","severity":"Low","nevra":"libcurl-8.21.0-13.fc45.x86_64"},{"name":"FEDORA-2026-2","severity":"Important","nevra":"krb5-libs-1.22.3-1.fc45.x86_64"}]"#;
        let info = r#"[{"Name":"FEDORA-2026-2","Description":"Rebase.","references":[{"Title":"CVE-2026-107778 krb5 and CVE-2026-107708"},{"Title":"CVE-2026-107778"}]}]"#;
        let pc = pc(&dir, "fedora", &[]).answers(move |cmd| {
            let said = if cmd.contains(&"--version") {
                "dnf5 version 5.4"
            } else if cmd.contains(&"list") {
                list
            } else {
                info
            };
            Some((0, said.to_string()))
        });
        let known = look(&pc, &system(Pm::Dnf)).unwrap();
        assert_eq!((known.all.len(), known.fixed(), known.whole), (2, 2, false));
        assert_eq!((known.all[0].packages.join(" "), known.all[0].holes.join(" ")), ("krb5-libs".into(), "CVE-2026-107778 CVE-2026-107708".into()));
        assert_eq!((known.all[1].packages.join(" "), known.all[1].holes.join(" ")), ("curl libcurl".into(), "FEDORA-2026-1".into()));
        assert_eq!(known.all[1].website, "https://bodhi.fedoraproject.org/updates/FEDORA-2026-1");
    }

    #[test]
    fn debian() {
        let out = "CVE-2026-3184 (low urgency)\n  A flaw.\n  installed: bsdutils 1:2.41\n             (built from util-linux 2.41)\n  fixed in unstable: util-linux 2.42 (source package)\n\n\
CVE-2026-3185 (remotely exploitable, high urgency)\n  Another.\n  installed: mount 2.41\n             (built from util-linux 2.41)\n\nCVE-2026-9 \n  Text\n  installed: zlib1g 1\n\n";
        let all = from_debian(out, &HashSet::from([("CVE-2026-3185", "mount")]));
        assert_eq!(all.len(), 2);
        assert_eq!(
            (all[0].packages.join(" "), all[0].holes.len(), all[0].severity, all[0].fixed),
            ("bsdutils mount".into(), 2, Some(Severity::High), true)
        );
        assert_eq!(all[0].text, "CVE-2026-3184: A flaw.\nCVE-2026-3185: Another.");
        assert_eq!((all[1].severity, all[1].fixed), (None, false));
    }

    /// Where nothing can be known, that is said: an empty list would mean that all is well.
    #[test]
    fn no_list_is_no_good_news() {
        let dir = tempfile::tempdir().unwrap();
        let why = |pc: &Pc, pm| look(pc, &system(pm)).unwrap_err();
        // these don't say which updates close a hole
        assert!(why(&pc(&dir, "centos", &[]), Pm::Dnf).contains("publishes no list"));
        let kali = pc(&dir, "kali", &[("apt", 0, ""), ("debsecan", 0, "")]);
        let release = kali.put("/var/lib/apt/lists/x_dists_kali-rolling_InRelease", "x");
        assert!(why(&kali, Pm::Apt).contains("publishes no list"));
        // nobody looked for updates for weeks
        let ubuntu = pc(&dir, "ubuntu", &[("apt", 0, "")]);
        let security = ubuntu.put("/var/lib/apt/lists/x_dists_noble-security_InRelease", "x");
        assert_eq!(look(&ubuntu, &system(Pm::Apt)).unwrap().all, []);
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(20 * 86400);
        for place in [&release, &security, &security.parent().unwrap().to_path_buf()] {
            std::fs::File::open(place).unwrap().set_modified(old).unwrap();
        }
        assert!(why(&ubuntu, Pm::Apt).contains("20 days ago"), "{}", why(&ubuntu, Pm::Apt));
        // a source didn't answer
        let fedora = pc(&dir, "fedora", &[])
            .answers(|cmd| Some((0, if cmd.contains(&"check-upgrade") { "Failed to download metadata".into() } else { "dnf5".into() })));
        assert!(why(&fedora, Pm::Dnf).contains("couldn't be reached") || why(&fedora, Pm::Dnf) == preview::offline());
        // the second question to debsecan
        let debian = pc(&dir, "debian", &[]).answers(|cmd| {
            (cmd[0] == "debsecan")
                .then(|| if cmd.contains(&"--only-fixed") { (1, String::new()) } else { (0, "CVE-2026-9\n  x\n  installed: a 1\n".into()) })
        });
        assert_eq!(why(&debian, Pm::Apt), preview::offline());
    }

    #[test]
    fn others() {
        let dir = tempfile::tempdir().unwrap();
        let json = r#"[{"name":"AVG-2901","packages":["pam"],"type":"arbitrary filesystem access","severity":"High","fixed":null,"issues":["CVE-2025-6020"]},
{"name":"AVG-1","packages":["a"],"status":"Testing","type":"x","severity":"Low","fixed":"2-1","issues":["CVE-2025-1"]},{"name":"AVG-2","packages":["b"],"status":"Fixed","type":"x","severity":"Low","fixed":"2-1","issues":["CVE-2025-2"]}]"#;
        let known = look(&pc(&dir, "arch", &[("arch-audit", 0, json)]), &system(Pm::Pacman)).unwrap();
        let seen: Vec<_> = known.all.iter().map(|one| (one.packages[0].as_str(), one.fixed)).collect();
        assert_eq!((seen, known.whole), (vec![("b", true), ("pam", false), ("a", false)], true));
        let none = pc(&dir, "arch", &[]);
        assert!(look(&none, &system(Pm::Pacman)).is_err() && lacks(&none, Pm::Pacman) == Some("arch-audit"));
        assert_eq!((lacks(&pc(&dir, "ubuntu", &[]), Pm::Apt), lacks(&pc(&dir, "debian", &[]), Pm::Apt)), (None, Some("debsecan")));
        assert!(look(&pc(&dir, "opensuse-tumbleweed", &[]), &system(Pm::Zypper)).is_err());

        let glsa = "[A] means\n202412-01 [N] OpenSSL: Multiple Vulnerabilities ( dev-libs/openssl )\n202412-02 [U] Other ( a/b )\n";
        let known = look(&pc(&dir, "gentoo", &[("glsa-check", 0, glsa)]), &system(Pm::None)).unwrap();
        assert_eq!(
            (known.all.len(), known.all[0].packages.join(" "), known.all[0].website.as_str()),
            (1, "dev-libs/openssl".into(), "https://security.gentoo.org/glsa/202412-01")
        );

        let rows = "RHSA-2026:1 Important/Sec. openssl-1:3.0.7-1.el9.x86_64\nRHSA-2026:1 Important/Sec. openssl-libs-1:3.0.7-1.el9.x86_64\nRLSA-2026:3 Moderate/Sec. openssl-1:3.0.7-2.el9.x86_64\nRHBA-2026:2 bugfix x-1-1.x86_64\n";
        let texts = "====\n  Important: openssl security update\n====\n  Update ID: RHSA-2026:1\n       Type: security\n       CVEs: CVE-2026-1111\n           : CVE-2026-1112\nDescription: OpenSSL is a toolkit.\n           : \n           : Fixes: all (CVE-2026-1111)\n   Severity: Important\n\n====\n  Moderate: openssl security update\n====\n  Update ID: RLSA-2026:3\n       CVEs: CVE-2026-3333\nDescription: Another.\n   Severity: Moderate\n";
        let red = pc(&dir, "rocky", &[]).answers(move |cmd| {
            Some((
                0,
                if cmd.contains(&"--version") {
                    "4.14".into()
                } else if cmd.contains(&"info") {
                    texts.to_string()
                } else {
                    rows.to_string()
                },
            ))
        });
        let known = look(&red, &system(Pm::Dnf)).unwrap();
        assert_eq!(
            (known.all.len(), known.all[0].packages.join(" "), known.all[0].holes.join(" ")),
            (2, "openssl openssl-libs".into(), "CVE-2026-1111 CVE-2026-1112".into())
        );
        assert_eq!(known.all[0].text, "OpenSSL is a toolkit.\n\nFixes: all (CVE-2026-1111)");
        assert_eq!(
            (known.all[1].packages.join(" "), known.all[1].holes.join(" "), known.all[1].website.as_str()),
            ("openssl".into(), "CVE-2026-3333".into(), "https://errata.rockylinux.org/RLSA-2026:3")
        );

        let xml = "<?xml version='1.0'?>\n<stream>\n<update-status version=\"0.6\">\n<update-list>\n<update kind=\"patch\" name=\"openSUSE-Leap-16.0-1\" edition=\"1\" status=\"needed\" category=\"security\" severity=\"important\"><summary>Security update for openssl-3</summary><description>Fixes CVE-2026-2222.</description><issue-list><issue type=\"cve\" id=\"CVE-2026-1111\"><title/></issue></issue-list></update>\n<update kind=\"patch\" name=\"openSUSE-Leap-16.0-2\" edition=\"1\" status=\"needed\" category=\"recommended\" severity=\"critical\"><summary>Recommended update for zypper</summary><description>It stopped.</description></update>\n</update-list>\n</update-status>\n</stream>\n";
        let known = look(&pc(&dir, "opensuse-leap", &[("zypper", 0, xml)]), &system(Pm::Zypper)).unwrap();
        assert_eq!(known.all.len(), 1); // zypper's XML has the patches of every category, whatever was asked
        assert_eq!((known.all[0].packages.join(" "), known.all[0].holes.join(" ")), ("openssl-3".into(), "CVE-2026-1111 CVE-2026-2222".into()));
    }
}
