// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Where this PC gets its software from: every source that the package manager and Flatpak ask, who runs it, and whether its packages are checked
//! before they are installed.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::net::IpAddr;
use std::path::Path;
use std::sync::LazyLock;

use crew_base::typed::without_passwords;
use regex::Regex;

use crate::odd;
use crate::pc::Pc;
use crate::system::{self, Pm};
use crate::text::printable;

/// The servers that the distributions run themselves, or name in the lists that they come with.
#[rustfmt::skip]
const OWN_HOSTS: [&str; 25] = [
    "ubuntu.com", "debian.org", "fedoraproject.org", "almalinux.org", "rockylinux.org", "centos.org", "redhat.com", "opensuse.org", "suse.com",
    "linuxmint.com", "pop-os.org", "system76.com", "archlinux.org", "cachyos.org", "manjaro.org", "endeavouros.com", "nobaraproject.org",
    "zorinos.com", "elementary.io", "neon.kde.org", "kali.org", "mxlinux.org", "raspberrypi.com", "raspberrypi.org", "archlinuxarm.org",
];
#[rustfmt::skip]
const OWN_PACMAN: [&str; 13] = [
    "core", "extra", "multilib", "community", "testing", "core-testing", "extra-testing", "multilib-testing", "gnome-unstable", "kde-unstable",
    "endeavouros", "garuda", "alarm",
];
/// Spaces that anybody can open and fill.
const PRIVATE: [&str; 5] = ["copr.fedorainfracloud.org", "copr-be.", "ppa.launchpad", "/home:", "/repositories/home:"];

/// Letters that are shown of a name and of an address.
const LONGEST: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tool {
    Dnf,
    Zypper,
    Apt,
    Pacman,
    Flatpak,
}

impl Tool {
    /// As the admin helper is told.
    pub fn word(self) -> &'static str {
        match self {
            Tool::Dnf => "dnf",
            Tool::Zypper => "zypper",
            Tool::Apt => "apt",
            Tool::Pacman => "pacman",
            Tool::Flatpak => "flatpak",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Tool::Dnf => "DNF",
            Tool::Zypper => "Zypper",
            Tool::Apt => "APT",
            Tool::Pacman => "Pacman",
            Tool::Flatpak => "Flatpak",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub tool: Tool,
    pub id: String,
    pub name: String,
    pub address: String,
    pub on: bool,
    /// Packages have to be signed.
    pub checked: bool,
    /// The distribution's own.
    pub ours: bool,
    /// One person can put anything in there.
    pub private: bool,
    /// Where it is set up, or "".
    pub file: String,
    /// Only for this account.
    pub mine: bool,
    /// What the admin helper is told, to turn it on or off. None: it can't, or it shouldn't.
    pub switch: Option<String>,
    /// What it is told to remove the source. None: it can't.
    pub remove: Option<String>,
    /// How many sources go with it, because all of them stand in one file. 1: only this one.
    pub together: usize,
    /// Is one of them not checked?
    pub loose: bool,
    /// What was installed from it, as far as that keeps it from being removed.
    pub used: usize,
}

impl Source {
    fn new(tool: Tool, id: &str, name: &str, address: &str) -> Source {
        let address = bare(address);
        // Fedora's volunteers make EPEL for other systems, and many programs hand out their packages for all of them on openSUSE's build service
        let of_others = address.contains("opensuse.org/repositories/") || tool == Tool::Dnf && ["epel", "epel-next", "epel-testing"].contains(&id);
        let private = PRIVATE.iter().any(|part| address.contains(part)) || id.starts_with("copr:");
        Source {
            tool,
            name: printable(if name.is_empty() { id } else { name }, LONGEST),
            ours: !private && !of_others && host(&address).is_some_and(|host| of_distribution(&host)),
            private,
            address: printable(&address, LONGEST),
            id: id.into(),
            on: true,
            checked: true,
            file: String::new(),
            mine: false,
            switch: None,
            remove: None,
            together: 1,
            loose: false,
            used: 0,
        }
    }

    /// With the way to turn it on or off. Turning off what the distribution itself runs would end all updates.
    fn switched(self) -> Source {
        let switch = (!(self.ours && self.on) && self.can_be_told()).then(|| self.told(&self.id));
        Source { switch, ..self }
    }

    /// zypper takes a name of digits for the number of a source, and that could be another one.
    pub fn can_be_told(&self) -> bool {
        can_be_told(&self.id) && !(self.tool == Tool::Zypper && self.id.bytes().all(|b| b.is_ascii_digit()))
    }

    fn told(&self, name: &str) -> String {
        format!("source {} {} {name}", self.tool.word(), if self.on { "off" } else { "on" })
    }

    fn removable(self) -> Source {
        let remove = self.can_be_told().then(|| format!("source {} remove {}", self.tool.word(), self.id));
        Source { remove, ..self }
    }

    /// Removes a source that only this account has. None: it isn't one of those, or something was installed from it.
    pub fn own_removal(&self) -> Option<Vec<String>> {
        let fits = self.tool == Tool::Flatpak && self.mine && self.used == 0 && can_be_told(&self.id);
        fits.then(|| ["flatpak", "remote-delete", "--user", &self.id].map(String::from).into())
    }

    /// Turns a source on or off that only this account has. None: it isn't one of those.
    pub fn own_command(&self) -> Option<Vec<String>> {
        let switch = if self.on { "--disable" } else { "--enable" };
        let fits = self.tool == Tool::Flatpak && self.mine && can_be_told(&self.id);
        fits.then(|| ["flatpak", "remote-modify", "--user", switch, &self.id].map(String::from).into())
    }
}

/// The admin helper takes the same names. Nothing of them can be read as an option, a path or a second word.
fn can_be_told(name: &str) -> bool {
    name.len() <= 201
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._:@+~-".contains(&b))
}

/// What stands between the // and the path.
fn authority(address: &str) -> Option<(usize, usize)> {
    let begin = address.find("//")? + 2;
    Some((begin, address[begin..].find(['/', '?', '#']).map_or(address.len(), |n| begin + n)))
}

/// Without the name, the password and the key that some have in them.
pub fn bare(address: &str) -> String {
    let address = &without_passwords(address.trim())[..];
    match authority(address).and_then(|(begin, end)| Some((begin, begin + address[begin..end].rfind('@')? + 1))) {
        Some((begin, end)) => format!("{}{}", &address[..begin], &address[end..]),
        None => address.into(),
    }
}

/// The name of the server.
pub fn host(address: &str) -> Option<String> {
    let (begin, end) = authority(address)?;
    let host = address[begin..end].rsplit_once(':').map_or(&address[begin..end], |(host, _)| host);
    Some(host.trim_end_matches('.').to_ascii_lowercase()).filter(|host| !host.is_empty() && host.parse::<IpAddr>().is_err())
}

fn of_distribution(host: &str) -> bool {
    OWN_HOSTS.iter().any(|own| host.strip_suffix(own).is_some_and(|more| more.is_empty() || more.ends_with('.')))
}

/// The words that these programs know for no. All else means yes, or what is usual.
pub fn says_no(value: &str) -> bool {
    ["0", "no", "false", "off", "without", "disable"].iter().any(|word| value.trim().eq_ignore_ascii_case(word))
}

pub fn says_yes(value: &str) -> bool {
    ["1", "yes", "true", "on", "with", "enable"].iter().any(|word| value.trim().eq_ignore_ascii_case(word))
}

/// What dnf says about its sources (version 4 and 5).
pub fn dnf(text: &str) -> Vec<Source> {
    static HEAD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"^=+ (?:repo: (\S+)|"([^"]+)" repository configuration:?) =+$"#).expect("a pattern"));
    // of all that it says, only this is kept: there can be a password in it
    const WANTED: [&str; 7] = ["name", "baseurl", "metalink", "mirrorlist", "enabled", "gpgcheck", "pkg_gpgcheck"];
    let mut parts: Vec<(&str, HashMap<&str, &str>)> = vec![];
    for line in text.lines() {
        if let Some(id) = HEAD.captures(line).and_then(|m| m.get(1).or(m.get(2))) {
            parts.push((id.as_str(), HashMap::new()));
        } else if let (Some((_, said)), Some((key, value))) = (parts.last_mut(), line.split_once(" ="))
            && WANTED.contains(&key)
        {
            said.insert(key, value.trim());
        }
    }
    let source = |(id, said): (&str, HashMap<&str, &str>)| {
        let get = |key: &str| said.get(key).copied().unwrap_or_default();
        let address = [get("baseurl").split([',', ' ']).next().unwrap_or_default(), get("metalink"), get("mirrorlist")];
        let address = address.into_iter().find(|a| !a.is_empty()).unwrap_or_default();
        let checked = said.get("pkg_gpgcheck").or(said.get("gpgcheck")).is_none_or(|value| !says_no(value));
        Source { on: get("enabled") == "1", checked, ..Source::new(Tool::Dnf, id, get("name"), address) }.switched()
    };
    parts.into_iter().map(source).collect()
}

/// The parts of a file such as those of zypper, each with its name. Lines with a space in front belong to the one before.
pub fn sections(text: &str) -> Vec<(String, HashMap<String, String>)> {
    let mut found: Vec<(String, HashMap<String, String>)> = vec![];
    let mut last = String::new();
    for line in text.lines().filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with(['#', ';'])) {
        let head = line.trim().strip_prefix('[').and_then(|rest| rest.split_once(']'));
        if let Some((name, _)) = head.filter(|(_, rest)| rest.is_empty() || rest.trim_start().starts_with(['#', ';'])) {
            found.push((name.into(), HashMap::new()));
            last.clear();
            continue;
        }
        let Some((_, said)) = found.last_mut() else { continue };
        if line.starts_with([' ', '\t']) && !last.is_empty() {
            if let Some(value) = said.get_mut(&last) {
                value.extend([" ", line.trim()]);
            }
        } else if let Some((key, value)) = line.split_once('=') {
            last = key.trim().to_ascii_lowercase();
            said.insert(last.clone(), value.trim().into());
        }
    }
    found
}

pub fn zypper(pc: &Pc) -> Vec<Source> {
    repo_files(pc, "/etc/zypp/repos.d", Tool::Zypper).into_iter().map(Source::switched).collect()
}

/// dnf doesn't say in which file a source stands. One that is also in a folder of packages, or in none of these, comes back, so it can't be removed.
fn with_files(pc: &Pc, found: Vec<Source>) -> Vec<Source> {
    let files = |folder: &str| -> HashMap<String, String> { repo_files(pc, folder, Tool::Dnf).into_iter().map(|s| (s.id, s.file)).collect() };
    let (own, fixed) = (files(DNF_FILES), DNF_FIXED.map(files));
    let known = |s: Source| {
        let again = fixed.iter().find_map(|files| files.get(&s.id));
        let Some(file) = own.get(&s.id).or(again).cloned() else { return s };
        // the subscription of a RHEL writes this one anew
        let stays = again.is_some() || file.ends_with("/redhat.repo");
        let s = Source { file, ..s };
        if stays { s } else { s.removable() }
    };
    found.into_iter().map(known).collect()
}

const DNF_FILES: &str = "/etc/yum.repos.d";
/// Where distributions put their own ones, for dnf 5. Those belong to packages.
pub const DNF_FIXED: [&str; 2] = ["/etc/distro.repos.d", "/usr/share/dnf5/repos.d"];

/// dnf 4 without its extra commands, as on a small RHEL, can't be asked. It couldn't turn a source on or off either.
fn dnf_files(pc: &Pc) -> Vec<Source> {
    let main = sections(&pc.read("/etc/dnf/dnf.conf").unwrap_or_default()).into_iter().find(|(name, _)| name == "main");
    let checks = main.is_none_or(|(_, said)| said.get("gpgcheck").is_none_or(|value| !says_no(value)));
    let release = system::os_release(pc).get("VERSION_ID").map(|v| v.split('.').next().unwrap_or_default().to_string()).unwrap_or_default();
    let filled = |text: &str| text.replace("$releasever", &release).replace("$basearch", std::env::consts::ARCH);
    let source = |s: Source| Source { checked: s.checked && checks, name: filled(&s.name), address: filled(&s.address), ..s };
    repo_files(pc, DNF_FILES, Tool::Dnf).into_iter().map(source).collect()
}

fn repo_files(pc: &Pc, folder: &str, tool: Tool) -> Vec<Source> {
    let files = pc.list(folder).into_iter().filter(|file| file.extension() == Some(OsStr::new("repo")));
    let of_file = |file: std::path::PathBuf| {
        let shown = printable(&pc.shown(&file).to_string_lossy(), LONGEST);
        let source = move |(id, said): (String, HashMap<String, String>)| {
            let get = |key: &str| said.get(key).map(String::as_str).unwrap_or_default();
            let address = ["baseurl", "metalink", "mirrorlist"].into_iter().find_map(|key| get(key).split([' ', ',']).find(|a| !a.is_empty()));
            let checked = !says_no(get("gpgcheck")) && !says_no(get("pkg_gpgcheck")) || says_yes(get("repo_gpgcheck")) && tool == Tool::Zypper;
            let on = !says_no(get("enabled"));
            let found = Source { on, checked, file: shown.clone(), ..Source::new(tool, &id, get("name"), address.unwrap_or_default()) };
            // one of a service comes back when zypper asks that service again
            if tool == Tool::Zypper && get("service").is_empty() { found.removable() } else { found }
        };
        sections(&read_file(&file)).into_iter().map(source).collect::<Vec<_>>()
    };
    files.flat_map(of_file).collect()
}

/// "" when it can't be read.
pub fn read_file(file: &Path) -> String {
    std::fs::read(file).map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).unwrap_or_default()
}

/// The newer form: parts with a line for each thing, and more lines of it with a space in front.
fn apt_stanzas(text: &str) -> Vec<HashMap<String, String>> {
    let mut found: Vec<HashMap<String, String>> = vec![HashMap::new()];
    let mut last = String::new();
    for line in text.lines().filter(|line| !line.starts_with('#')) {
        if line.trim().is_empty() {
            found.push(HashMap::new());
            last.clear();
            continue;
        }
        let Some(said) = found.last_mut() else { continue };
        if line.starts_with([' ', '\t']) {
            if let Some(value) = said.get_mut(&last) {
                value.extend([" ", line.trim()]);
            }
        } else if let Some((key, value)) = line.split_once(':') {
            last = key.trim().to_ascii_lowercase();
            said.insert(last.clone(), value.split_whitespace().collect::<Vec<_>>().join(" "));
        }
    }
    found
}

/// What a file of apt says. on: apt looks at this file.
fn apt_file(id: &str, base: &str, text: &str, on: bool) -> Vec<Source> {
    static LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*deb(?:-src)?\s+(?:\[([^\]]*)\]\s*)?(\S+)\s+([^#]*)").expect("a pattern"));
    let mut found = vec![];
    if base.ends_with(".sources") {
        for said in apt_stanzas(text) {
            let get = |key: &str| said.get(key).map(String::as_str).unwrap_or_default();
            let name = format!("{} {}", get("suites"), get("components"));
            let checked = !says_yes(get("trusted")) && !says_yes(get("allow-insecure"));
            let source = |address| Source { on: on && !says_no(get("enabled")), checked, ..Source::new(Tool::Apt, id, name.trim(), address) };
            found.extend(get("uris").split_whitespace().filter(|address| !address.starts_with("cdrom:")).map(source));
        }
    } else {
        for m in text.lines().filter_map(|line| LINE.captures(line)).filter(|m| !m[2].starts_with("cdrom:")) {
            let options = m.get(1).map_or("", |options| options.as_str());
            let unsafe_one = |(key, value): (&str, &str)| ["trusted", "allow-insecure"].contains(&key) && says_yes(value);
            let checked = !options.split_whitespace().filter_map(|option| option.split_once('=')).any(unsafe_one);
            found.push(Source { on, checked, ..Source::new(Tool::Apt, id, m[3].trim(), &m[2]) });
        }
    }
    found
}

pub fn apt(pc: &Pc) -> Vec<Source> {
    let mut found = vec![];
    let more = pc.list("/etc/apt/sources.list.d");
    for (file, alone) in std::iter::once((pc.path("/etc/apt/sources.list"), false)).chain(more.into_iter().map(|file| (file, true))) {
        let id = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let base = id.strip_suffix(".disabled").unwrap_or(&id);
        if !base.ends_with(".list") && !base.ends_with(".sources") {
            continue;
        }
        let on = base == id;
        let mut here: Vec<Source> = vec![];
        for s in apt_file(&id, base, &read_file(&file), on) {
            let s = Source { file: printable(&pc.shown(&file).to_string_lossy(), LONGEST), ..s };
            if !here.contains(&s) {
                here.push(s);
            }
        }
        // apt has no command to switch one off. It leaves out a file whose name ends in .disabled. The admin helper doesn't rename links
        let whole = !here.iter().any(|s| s.ours) && (!on || here.iter().all(|s| s.on));
        if alone && can_be_told(&id) && file.symlink_metadata().is_ok_and(|m| m.is_file()) {
            let switch = whole.then(|| format!("source apt {} {id}", if on { "off" } else { "on" }));
            // not somebody else's together with those of the distribution
            let alike = here.iter().all(|s| s.ours) || !here.iter().any(|s| s.ours);
            let (together, loose) = (here.len(), here.iter().any(|s| !s.checked));
            here = here.into_iter().map(|s| Source { switch: switch.clone(), together, loose, ..s }).collect();
            if alike {
                here = here.into_iter().map(Source::removable).collect();
            }
        }
        found.append(&mut here);
    }
    found
}

const PACMAN_FILE: &str = "/etc/pacman.conf";

/// What pacman asks of a package. None: nothing is said about it, and then the general setting counts.
#[derive(Default, Clone, Copy)]
struct Signed {
    needed: Option<bool>,
    /// Only by keys that somebody trusts.
    trusted: Option<bool>,
}

impl Signed {
    /// Later words win. Those for the database alone don't count.
    fn add(&mut self, words: &str) {
        for word in words.split_whitespace() {
            match word.strip_prefix("Package").unwrap_or(word) {
                "Never" | "Optional" => self.needed = Some(false),
                "Required" => self.needed = Some(true),
                "TrustAll" => self.trusted = Some(false),
                "TrustedOnly" => self.trusted = Some(true),
                _ => {}
            }
        }
    }

    /// Without a word about it, pacman also takes packages without a signature, but none with a bad one.
    fn holds(self, usual: Signed) -> bool {
        self.needed.or(usual.needed).unwrap_or(false) && self.trusted.or(usual.trusted).unwrap_or(true)
    }
}

pub fn pacman(text: &str) -> Vec<Source> {
    let mut found: Vec<(Source, Signed)> = vec![];
    let mut usual = Signed::default();
    for line in text.lines().map(str::trim).filter(|line| !line.starts_with('#')) {
        if let Some(part) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            // [options] is in the list for now, so that what stands below it doesn't count for the one before
            let ours = OWN_PACMAN.contains(&part) || ["cachyos", "jupiter", "holo"].iter().any(|first| part.starts_with(first));
            found.push((Source { ours, file: PACMAN_FILE.into(), ..Source::new(Tool::Pacman, part, part, "") }, Signed::default()));
            continue;
        }
        let (key, value) = line.split_once('=').map_or((line, ""), |(key, value)| (key.trim(), value.trim()));
        let last = found.last_mut().filter(|(s, _)| s.id != "options");
        match (key, last) {
            ("SigLevel", None) => usual.add(value),
            ("SigLevel", Some((_, signed))) => signed.add(value),
            ("Server", Some((s, _))) if s.address.is_empty() => s.address = printable(&bare(value), LONGEST),
            _ => {}
        }
    }
    let whole = |(s, signed): (Source, Signed)| {
        // some have a name that says nothing, but come from a server of the distribution
        let ours = s.ours || !s.private && host(&s.address).is_some_and(|host| of_distribution(&host));
        Source { checked: signed.holds(usual), ours, ..s }
    };
    found.into_iter().filter(|(s, _)| s.id != "options").map(whole).collect()
}

/// Only what stands in the file itself, and not in one that it includes.
fn in_main_file(pc: &Pc, found: Vec<Source>) -> Vec<Source> {
    let text = read_file(&pc.path(PACMAN_FILE));
    let there: HashSet<&str> = text.lines().filter_map(|line| line.trim().strip_prefix('[')?.strip_suffix(']')).collect();
    found.into_iter().map(|s| if there.contains(&s.id[..]) { s.removable() } else { s }).collect()
}

/// The file with what others it includes, in their place: whole sources can stand in one, and their servers do.
fn pacman_text(pc: &Pc, file: &Path, depth: u32) -> String {
    let mut all = String::new();
    for line in read_file(file).lines() {
        match line.trim().split_once('=').filter(|(key, _)| key.trim() == "Include" && depth < 5) {
            Some((_, path)) => included(pc, Path::new(path.trim())).iter().for_each(|file| all += &pacman_text(pc, file, depth + 1)),
            None => all.extend([line, "\n"]),
        }
    }
    all
}

/// The files of such a path. Its last part can have a * in it.
fn included(pc: &Pc, path: &Path) -> Vec<std::path::PathBuf> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name().and_then(OsStr::to_str)) else { return vec![] };
    let Some((first, last)) = name.split_once('*') else { return vec![pc.path(path)] };
    let fits = |name: &str| name.len() >= first.len() + last.len() && name.starts_with(first) && name.ends_with(last) && !name.starts_with('.');
    pc.list(folder).into_iter().filter(|file| file.file_name().and_then(OsStr::to_str).is_some_and(fits)).collect()
}

/// installed: of each thing that is there, where it came from, and whether it is the user's own or the system's.
pub fn flatpak(text: &str, installed: &str) -> Vec<Source> {
    let source = |line: &str| {
        let mut fields = line.split('\t');
        let id = fields.next().filter(|id| !id.is_empty())?;
        let [name, address, options] = [(); 3].map(|()| fields.next().unwrap_or_default());
        let said: Vec<&str> = options.split(',').map(str::trim).collect();
        let s = Source {
            on: !said.contains(&"disabled"),
            checked: !said.contains(&"no-gpg-verify"),
            mine: said.contains(&"user"),
            used: installed
                .lines()
                .filter(|line| line.split_once('\t').is_some_and(|(from, place)| from == id && said.contains(&place.trim())))
                .count(),
            ..Source::new(Tool::Flatpak, id, if name == "-" { "" } else { name }, address)
        };
        // "system (games)" is another installation, and the admin helper only knows the usual one
        let usual = !s.mine && !said.iter().any(|word| word.starts_with("system ("));
        let s = if usual { s.switched() } else { s };
        Some(if usual && s.used == 0 { s.removable() } else { s })
    };
    text.lines().filter_map(source).collect()
}

/// Files with sources that this account can't read. They often have a password in them.
fn closed_files(pc: &Pc, pm: Pm) -> Vec<String> {
    let (folder, main, ends): (&str, &str, &[&str]) = match pm {
        Pm::Dnf => ("/etc/yum.repos.d", "", &["repo"]),
        Pm::Zypper => ("/etc/zypp/repos.d", "", &["repo"]),
        Pm::Apt => ("/etc/apt/sources.list.d", "/etc/apt/sources.list", &["list", "sources"]),
        Pm::Pacman => ("/etc/pacman.d", PACMAN_FILE, &["conf"]),
        Pm::None => return vec![],
    };
    let shown = |path: &Path| printable(&pc.shown(path).to_string_lossy(), LONGEST);
    let top = pc.path(folder);
    if top.is_dir() && std::fs::read_dir(&top).is_err() {
        return vec![shown(&top)];
    }
    let more = pc.list(folder).into_iter().filter(|file| file.extension().is_some_and(|end| ends.iter().any(|word| end == *word)));
    let all = (!main.is_empty()).then(|| pc.path(main)).into_iter().chain(more);
    all.filter(|file| file.is_file() && std::fs::File::open(file).is_err()).map(|file| shown(&file)).collect()
}

pub fn read(pc: &Pc, pm: Pm) -> Vec<Source> {
    read_all(pc, pm).0
}

/// The sources, and what couldn't be read, so that it may have more of them.
pub fn read_all(pc: &Pc, pm: Pm) -> (Vec<Source>, Vec<String>) {
    let mut closed = closed_files(pc, pm);
    let mut found = match pm {
        Pm::Dnf => {
            let (code, out) = pc.run_for(60.0, ["dnf", "--dump-repo-config=*"]);
            let found = dnf(&if code == 0 { out } else { pc.run_for(60.0, ["dnf", "-q", "config-manager", "--dump", "*"]).1 });
            with_files(pc, if found.is_empty() { dnf_files(pc) } else { found })
        }
        Pm::Zypper => zypper(pc),
        Pm::Apt => apt(pc),
        Pm::Pacman => in_main_file(pc, pacman(&pacman_text(pc, &pc.path(PACMAN_FILE), 0))),
        Pm::None => vec![],
    };
    if pc.have("flatpak") {
        let cmd = ["flatpak", "remotes", "--show-disabled", "--columns=name,title,url,options"];
        let fits = |out: &str| out.is_empty() || out.contains('\t');
        let remotes = odd::ask(pc, &["SOFTWARE SOURCES"], 30.0, &cmd, |out| fits(out).then(|| out.to_string()));
        closed.extend(remotes.is_none().then(|| "Flatpak".into()));
        let remotes = remotes.unwrap_or_default();
        let installed =
            if remotes.is_empty() { String::new() } else { pc.run_for(30.0, ["flatpak", "list", "--all", "--columns=origin,installation"]).1 };
        found.extend(flatpak(&remotes, &installed));
    }
    (found, closed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DNF5: &str = r#"======== "fedora" repository configuration: ========
baseurl =
enabled = 1
gpgcheck = 1
metalink = https://mirrors.fedoraproject.org/metalink?repo=fedora-45&arch=x86_64
name = Fedora 45 - x86_64
password = secret
pkg_gpgcheck = 1
======== "copr:copr.fedorainfracloud.org:someone:thing" repository configuration: ========
baseurl = https://download.copr.fedorainfracloud.org/results/someone/thing/fedora-45-x86_64/
enabled = 1
name = Copr repo for thing owned by someone
pkg_gpgcheck = 1
======== "tool" repository configuration: ========
baseurl = http://user:pw@tool.example/rpm
enabled = 1
name = Tool
pkg_gpgcheck = 0
"#;
    const DNF4: &str = "================================= repo: baseos =================================
baseurl =
enabled = 1
gpgcheck = 1
mirrorlist = https://mirrors.almalinux.org/mirrorlist/10/baseos
name = AlmaLinux 10 - BaseOS
=================================== repo: two ===================================
baseurl = https://example.org/two
enabled = 0
gpgcheck = 0
name = Two
";

    fn by<'a>(found: &'a [Source], id: &str) -> &'a Source {
        found.iter().find(|s| s.id == id).unwrap()
    }

    fn told(s: &Source) -> &str {
        s.switch.as_deref().unwrap_or_default()
    }

    #[test]
    fn dnf5() {
        let found = dnf(DNF5);
        let [a, b, c] = &found[..] else { panic!("{found:?}") };
        assert_eq!((&a.id[..], &a.name[..], a.on, a.checked, a.ours, told(a)), ("fedora", "Fedora 45 - x86_64", true, true, true, ""));
        assert_eq!((b.ours, b.private, told(b)), (false, true, "source dnf off copr:copr.fedorainfracloud.org:someone:thing"));
        assert_eq!((c.checked, c.ours, &c.address[..], c.private), (false, false, "http://tool.example/rpm", false));
        assert!(!format!("{found:?}").contains("secret"));
    }

    #[test]
    fn dnf4() {
        let found = dnf(DNF4);
        let [a, b] = &found[..] else { panic!("{found:?}") };
        assert_eq!((&a.id[..], a.on, a.checked, a.ours), ("baseos", true, true, true));
        assert_eq!((&b.id[..], b.on, b.checked, b.ours, told(b)), ("two", false, false, false, "source dnf on two"));
    }

    #[test]
    fn dnf_without_its_extra_commands() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).programs(&[("dnf", 1, "No such command: config-manager.")]);
        pc.put("/etc/os-release", "ID=rocky\nVERSION_ID=\"9.9\"\n");
        pc.put("/etc/yum.repos.d/rocky.repo", "[baseos]\nname=Rocky Linux $releasever - BaseOS\nmirrorlist=https://mirrors.rockylinux.org/mirrorlist?arch=$basearch&repo=BaseOS-$releasever\n#baseurl=http://x\ngpgcheck=1\nenabled=1\n");
        pc.put(
            "/etc/yum.repos.d/other.repo",
            "[two]\nname=Two\nbaseurl=\n  https://example.org/a\n  https://example.org/b\nenabled=0\ngpgcheck=0\nrepo_gpgcheck=1\n",
        );
        let mut found = read(&pc, Pm::Dnf);
        found.sort_by_key(|s| s.id.clone());
        let [a, b] = &found[..] else { panic!("{found:?}") };
        assert_eq!((&a.id[..], &a.name[..], a.on, a.checked, a.ours, a.switch.clone()), ("baseos", "Rocky Linux 9 - BaseOS", true, true, true, None));
        assert_eq!(a.address, "https://mirrors.rockylinux.org/mirrorlist?arch=x86_64&repo=BaseOS-9");
        assert_eq!(
            (&b.id[..], &b.address[..], b.on, b.checked, b.ours, b.switch.clone()),
            ("two", "https://example.org/a", false, false, false, None)
        );
        pc.put("/etc/dnf/dnf.conf", "[main]\ngpgcheck=0\n");
        assert!(read(&pc, Pm::Dnf).iter().all(|s| !s.checked));
    }

    /// The words that remove each source, or "" where it can't be removed.
    fn removals(found: &[Source]) -> Vec<(&str, &str)> {
        found.iter().map(|s| (&s.id[..], s.remove.as_deref().unwrap_or_default())).collect()
    }

    #[test]
    fn what_can_be_removed() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).programs(&[("dnf", 0, DNF5)]);
        pc.put("/etc/yum.repos.d/fedora.repo", "[fedora]\n[fedora-source]\n");
        pc.put("/etc/yum.repos.d/redhat.repo", "[tool]\n");
        let found = read(&pc, Pm::Dnf);
        assert_eq!((removals(&found)[0], &found[0].file[..]), (("fedora", "source dnf remove fedora"), "/etc/yum.repos.d/fedora.repo"));
        assert_eq!(removals(&found)[1..], [("copr:copr.fedorainfracloud.org:someone:thing", ""), ("tool", "")]);
        pc.put("/usr/share/dnf5/repos.d/fedora.repo", "[fedora]\n");
        assert_eq!(removals(&read(&pc, Pm::Dnf))[0], ("fedora", ""), "the one of the package would take its place");
        std::fs::remove_file(pc.path("/etc/yum.repos.d/fedora.repo")).unwrap();
        assert_eq!(read(&pc, Pm::Dnf)[0].file, "/usr/share/dnf5/repos.d/fedora.repo");

        pc.put("/etc/zypp/repos.d/a.repo", "[own]\nbaseurl=https://a/\n[of-service]\nbaseurl=https://b/\nservice=openSUSE\n[a b]\n");
        assert_eq!(removals(&zypper(&pc)), [("own", "source zypper remove own"), ("of-service", ""), ("a b", "")]);

        pc.put("/etc/pacman.conf", "[options]\n[core]\n#[off]\nInclude = /etc/pacman.d/*.conf\n");
        pc.put("/etc/pacman.d/more.conf", "[more]\n");
        assert_eq!(removals(&read(&pc, Pm::Pacman)), [("core", "source pacman remove core"), ("more", "")]);

        let own = "deb http://deb.debian.org/debian trixie main\n";
        let (tool, more) = ("deb https://tool.example/apt stable main\n", "deb https://tool.example/more stable main\n");
        let found = of_apt(&[
            ("sources.list", &format!("{own}{tool}")),
            ("sources.list.d/a.list", &format!("{tool}{more}")),
            ("sources.list.d/b.list.disabled", tool),
            ("sources.list.d/mixed.list", &format!("{own}{tool}")),
            ("sources.list.d/own.list", own),
        ]);
        let mut all: Vec<(&str, &str, usize)> = found.iter().map(|s| (&s.id[..], s.remove.as_deref().unwrap_or_default(), s.together)).collect();
        all.sort_unstable();
        assert_eq!(
            all,
            [
                ("a.list", "source apt remove a.list", 2),
                ("a.list", "source apt remove a.list", 2),
                ("b.list.disabled", "source apt remove b.list.disabled", 1),
                ("mixed.list", "", 2),
                ("mixed.list", "", 2),
                ("own.list", "source apt remove own.list", 1),
                ("sources.list", "", 1),
                ("sources.list", "", 1),
            ]
        );
    }

    /// Whoever sets up a source writes its address and its name.
    #[test]
    fn who_runs_it_cannot_be_feigned() {
        let ours = |address: &str| Source::new(Tool::Apt, "x", "", address).ours;
        for address in ["http://ubuntu.com", "https://a.b.debian.org:8080/x", "https://me:pw@deb.debian.org/x", "tor+http://DEB.Debian.org./x"] {
            assert!(ours(address), "{address}");
        }
        // of the same distributions for ARM
        for address in
            ["http://ports.ubuntu.com/ubuntu-ports", "http://archive.raspberrypi.com/debian/", "http://mirror.archlinuxarm.org/aarch64/core"]
        {
            assert!(ours(address), "{address}");
        }
        for address in [
            "https://evil.example/x//ubuntu.com/",
            "https://ubuntu.com@evil.example/",
            "https://me@ubuntu.com:pw@evil.example/",
            "https://evil.example?//ubuntu.com/",
            "https://notubuntu.com/",
            "https://ubuntu.com.evil.example/",
            "file:///ubuntu.com/",
            "ubuntu.com",
            "",
        ] {
            assert!(!ours(address), "{address}");
        }
        assert_eq!(bare(" https://me:p@ss@evil.example/a@b "), "https://evil.example/a@b");
        assert_eq!(bare("https://example.org/a?x=1&token=word"), "https://example.org/a?x=1&token=…");
        let odd = Source::new(Tool::Dnf, "x", "a\u{202e}b\n\x1b[1m", "http://a/\x07");
        assert_eq!((&odd.name[..], &odd.address[..]), ("a b [1m", "http://a/"));
    }

    /// Their servers belong to a distribution, but what is in there is made for others, by others.
    #[test]
    fn the_build_service_and_epel_are_not_the_distributions() {
        let fish = "https://download.opensuse.org/repositories/shells:/fish:/release:/4/Debian_13/";
        let found = of_apt(&[("sources.list.d/fish.list", &format!("deb {fish} /\n"))]);
        assert!(!found[0].ours && !found[0].private && found[0].switch.is_some());
        let of = |id: &str, address: &str| Source::new(Tool::Dnf, id, "", address);
        assert!(!of("epel", "https://mirrors.fedoraproject.org/metalink?repo=epel-10").ours);
        assert!(!of("epel-next", "https://mirrors.fedoraproject.org/metalink?repo=epel-next").ours);
        assert!(of("fedora", "https://mirrors.fedoraproject.org/metalink?repo=fedora").ours);
        assert!(Source::new(Tool::Zypper, "oss", "", "http://download.opensuse.org/tumbleweed/repo/oss/").ours);
    }

    #[test]
    fn a_name_never_becomes_an_option() {
        for id in ["-x", "a b", "", "a/b", "$(id)", "é", "a;b"] {
            let s = Source { mine: true, ..Source::new(Tool::Flatpak, id, "", "") };
            assert_eq!((s.own_command(), s.switched().switch), (None, None), "{id}");
        }
    }

    #[test]
    fn repositories_of_zypper() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        let put = |name: &str, text: &[u8]| drop(pc.put(&format!("/etc/zypp/repos.d/{name}"), text));
        put("oss.repo", b"[repo-oss]\nname=openSUSE-Tumbleweed-Oss\nenabled=1\nbaseurl=http://download.opensuse.org/tumbleweed/repo/oss/\n");
        put(
            "x.repo",
            b"[home_x]\nname=home:x\nenabled=1\nbaseurl=https://download.opensuse.org/repositories/home:/x/openSUSE_Tumbleweed/\ngpgcheck=0\n\
              [more]\nBaseURL = https://a.example\n  https://b.example\n# enabled=0\n[off]\nenabled=False\ngpgcheck=off\n[signed]\ngpgcheck=0\nrepo_gpgcheck=1\n[123]\nname=x\n",
        );
        put("broken.repo", b"no section\n\xff");
        put("old.repo.bak", b"[bak]\n");
        let found = zypper(&pc);
        assert_eq!(found.len(), 6);
        // the helper refuses this name, because zypper would take it for the number of a source
        assert!(by(&found, "123").switch.is_none() && by(&found, "123").remove.is_none() && by(&found, "more").remove.is_some());
        assert_eq!((by(&found, "repo-oss").ours, by(&found, "repo-oss").checked), (true, true));
        let home = by(&found, "home_x");
        assert_eq!((home.ours, home.private, home.checked, &home.file[..]), (false, true, false, "/etc/zypp/repos.d/x.repo"));
        let more = by(&found, "more");
        assert_eq!((&more.name[..], more.on, &more.address[..], told(more)), ("more", true, "https://a.example", "source zypper off more"));
        assert_eq!((by(&found, "off").on, by(&found, "off").checked, by(&found, "signed").checked), (false, false, true));
    }

    fn of_apt(files: &[(&str, &str)]) -> Vec<Source> {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        files.iter().for_each(|(name, text)| drop(pc.put(&format!("/etc/apt/{name}"), text)));
        apt(&pc)
    }

    #[test]
    fn the_newer_form_of_apt() {
        let text = "Types: deb\nURIs: http://archive.ubuntu.com/ubuntu/ http://security.ubuntu.com/ubuntu\nSuites: noble noble-updates\n\
                    Components: main\nSigned-By:\n -----BEGIN\n .\n xx\n\n# a remark\nEnabled: no\nTypes: deb\n\
                    URIs: https://ppa.launchpadcontent.net/x/ppa/ubuntu/\nSuites: noble\nTrusted: yes\nComponents: main\n";
        let found = of_apt(&[("sources.list.d/ubuntu.sources", text), ("sources.list.d/x.sources", "Enabled: off\nURIs: cdrom:[x] https://a/\n")]);
        let [a, _, b, c] = &found[..] else { panic!("{found:?}") };
        assert_eq!((a.ours, a.on, a.checked, told(a), &a.name[..]), (true, true, true, "", "noble noble-updates main"));
        assert_eq!((b.ours, b.on, b.checked, b.private, &b.name[..]), (false, false, false, true, "noble main"));
        assert_eq!((c.on, &c.address[..], &c.name[..]), (false, "https://a/", "x.sources"));
    }

    #[test]
    fn the_older_form_of_apt() {
        let found = of_apt(&[
            (
                "sources.list",
                "deb http://deb.debian.org/debian trixie main\n# deb-src http://deb.debian.org/debian trixie main\ndeb cdrom:[Debian]/ trixie main\n",
            ),
            (
                "sources.list.d/tool.list",
                "deb [arch=amd64 trusted=yes signed-by=/x] https://tool.example/apt stable main # why\n\
                 deb [arch=amd64 trusted=yes signed-by=/x] https://tool.example/apt stable main\n",
            ),
            ("sources.list.d/near.list", "deb [allow-insecure=Yes]https://near.example/ ./\n"),
            ("sources.list.d/old.list.disabled", "deb https://old.example/apt ./\n"),
            ("sources.list.d/a b.list", "deb https://odd.example/apt ./\n"),
            ("sources.list.d/notes.txt", "deb https://no.example/apt ./\n"),
        ]);
        let by = |address: &str| found.iter().find(|s| s.address == address).unwrap();
        assert_eq!((found.len(), by("http://deb.debian.org/debian").ours, by("http://deb.debian.org/debian").checked), (5, true, true));
        let (tool, old, near) = (by("https://tool.example/apt"), by("https://old.example/apt"), by("https://near.example/"));
        assert_eq!((tool.checked, tool.on, told(tool), &tool.name[..]), (false, true, "source apt off tool.list", "stable main"));
        assert_eq!((old.on, told(old), near.checked), (false, "source apt on old.list.disabled", false));
        assert_eq!(told(by("https://odd.example/apt")), "");
    }

    #[test]
    fn a_file_with_the_distributions_own_is_not_switched() {
        let text = "deb http://deb.debian.org/debian trixie main\ndeb https://tool.example/apt stable main\n";
        assert_eq!(of_apt(&[("sources.list.d/mixed.list", text)]).iter().map(told).collect::<Vec<_>>(), ["", ""]);
    }

    #[test]
    fn repositories_of_pacman() {
        let text = "[options]\nSigLevel    = Required DatabaseOptional\nLocalFileSigLevel = Optional\n[core]\nInclude = /etc/pacman.d/mirrorlist\n\
                    #[testing]\n[chaotic-aur]\nServer = https://cdn.example/$repo\n[own]\nSigLevel = Optional TrustAll\nServer = file:///srv/x\n";
        let found = pacman(text);
        let [a, b, c] = &found[..] else { panic!("{found:?}") };
        assert_eq!((&a.id[..], a.ours, a.checked), ("core", true, true));
        assert_eq!((&b.id[..], b.ours, b.checked, &b.address[..], told(b)), ("chaotic-aur", false, true, "https://cdn.example/$repo", ""));
        assert_eq!((&c.id[..], c.checked), ("own", false));
        let checked = |text: &str| pacman(text)[0].checked;
        assert!(!checked("[options]\nSigLevel = Never\n[core]\n"));
        // the usual thing is "Optional", and whose key it is counts in any order
        assert!(!checked("[options]\n[core]\n") && !checked("[core]\nSigLevel = TrustAll Required\n"));
        assert!(checked("[core]\nSigLevel = PackageRequired\n") && checked("[core]\n[options]\nSigLevel = Required\n"));
    }

    #[test]
    fn what_pacman_includes() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        pc.put("/etc/pacman.conf", "[options]\nSigLevel = Required\n[core]\nInclude = /etc/pacman.d/mirrorlist\nInclude = /etc/pacman.d/*.conf\n");
        pc.put("/etc/pacman.d/mirrorlist", "# x\nServer = https://a.example/$repo\nServer = https://b.example/$repo\n");
        pc.put("/etc/pacman.d/own.conf", "[own]\nSigLevel = Never\nInclude = /etc/pacman.d/own.conf\n");
        let found = read(&pc, Pm::Pacman);
        assert_eq!((&found[0].address[..], found[0].checked), ("https://a.example/$repo", true));
        assert_eq!((&found[1].id[..], found[1].checked), ("own", false));
    }

    #[test]
    fn remotes_of_flatpak() {
        let found = flatpak(
            "flathub\tFlathub\thttps://dl.flathub.org/repo/\tsystem\nbeta\t-\thttps://x.example/\tuser,disabled,no-gpg-verify\n\
             games\tGames\thttps://y.example/\tsystem (games)\n\nshort\n",
            "flathub\tsystem\nflathub\tuser\nflathub\tsystem\nbeta\tsystem\nshort\tgames\n",
        );
        let [a, b, c, d] = &found[..] else { panic!("{found:?}") };
        assert_eq!((&a.name[..], a.on, a.checked, told(a)), ("Flathub", true, true, "source flatpak off flathub"));
        assert_eq!((&b.name[..], b.on, b.checked, b.mine, told(b)), ("beta", false, false, true, ""));
        assert_eq!(b.own_command().unwrap().join(" "), "flatpak remote-modify --user --enable beta");
        assert_eq!((told(c), a.own_command(), told(d)), ("", None, "source flatpak off short"));
        assert_eq!((a.used, a.remove.clone(), b.used, c.remove.clone()), (2, None, 0, None), "what is installed from it needs it");
        assert_eq!((d.remove.as_deref(), a.own_removal()), (Some("source flatpak remove short"), None));
        assert_eq!((b.own_removal().unwrap().join(" "), b.remove.clone()), ("flatpak remote-delete --user beta".into(), None));
        assert_eq!(flatpak("beta\t-\thttps://x/\tuser", "beta\tuser\n")[0].own_removal(), None);
    }

    #[test]
    fn reading_all_of_them() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).programs(&[
            ("dnf", 2, "no"),
            ("dnf -q config-manager --dump *", 0, DNF4),
            ("flatpak", 0, "a\tA\thttps://a/\tsystem"),
        ]);
        assert_eq!(read(&pc, Pm::Dnf).iter().map(|s| &s.id[..]).collect::<Vec<_>>(), ["baseos", "two", "a"]);
        assert_eq!(read(&Pc::pretend(folder.path()), Pm::None), []);
    }
}
