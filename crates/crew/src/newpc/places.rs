// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The sources of software in the list for a new PC: what the admin helper has to know to set one up again, with its key. A password is never
//! kept.

use std::collections::HashMap;
use std::path::Path;

use crew_base::installs::Collection;
use crew_base::text::printable;
use crew_base::typed::without_passwords;
use crew_base::{base64, system};
use serde_json::{Value, json};

use crate::pc::Pc;
use crate::sources::{self, Source, Tool};
use crate::system::Pm;
use crate::{codecs, tr};

/// Bytes of a key.
const KEY: u64 = 200_000;

/// Why a source can't be set up by the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    Password,
    /// Its key isn't known.
    Key,
    /// Its address has no protection against somebody on the way.
    Address,
    /// Nothing from there is signed.
    Unsigned,
    /// It belongs to the distribution, but is only there when somebody has turned it on.
    Extra,
    /// Its address names the version of the system, and here is another one.
    Version,
    /// Somebody has written into its file what may come from there.
    Limits,
    Other,
}

const WHYS: [(Why, &str); 8] = [
    (Why::Password, "password"),
    (Why::Key, "key"),
    (Why::Address, "address"),
    (Why::Unsigned, "unsigned"),
    (Why::Extra, "extra"),
    (Why::Version, "version"),
    (Why::Limits, "limits"),
    (Why::Other, "other"),
];

impl Why {
    pub fn words(self) -> String {
        match self {
            Why::Password => tr!("it needs a password or a certificate, which isn't in this file"),
            Why::Key => tr!("the key that it signs with isn't known"),
            Why::Address => tr!("its address begins with http and not with https"),
            Why::Unsigned => tr!("its packages aren't signed, so nobody can check them"),
            Why::Extra => tr!("it belongs to the distribution, which doesn't turn it on by itself"),
            Why::Version => tr!("its address is for another version of the system"),
            Why::Limits => tr!("its file says which packages may come from there, or before which others, and this list doesn't keep that"),
            Why::Other => tr!("the app doesn't know how"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub tool: Tool,
    pub id: String,
    pub name: String,
    pub address: String,
    /// What the admin helper is told besides its ID and its name, or the name of a collection that it knows.
    pub how: Result<Vec<String>, Why>,
}

const TOOLS: [Tool; 5] = [Tool::Dnf, Tool::Zypper, Tool::Apt, Tool::Pacman, Tool::Flatpak];

impl Place {
    pub fn written(&self) -> Value {
        let mut all = json!({"tool": self.tool.word(), "id": self.id, "name": self.name, "address": self.address});
        match &self.how {
            Ok(words) => all["how"] = json!(words),
            Err(why) => all["by hand"] = WHYS.iter().find(|(known, _)| known == why).map_or("other", |(_, word)| word).into(),
        }
        all
    }

    /// None: that can't be one. The admin helper looks at every word again.
    pub fn read(all: &Value) -> Option<Place> {
        let text = |key: &str| all[key].as_str().filter(|text| text.len() <= 1000 && printable(text, 1000) == **text).map(String::from);
        let tool = TOOLS.into_iter().find(|tool| all["tool"] == tool.word())?;
        let how = match all["how"].as_array() {
            Some(words) => {
                let word = |word: &Value| word.as_str().filter(|word| !word.is_empty() && !word.contains(char::is_whitespace)).map(String::from);
                Ok(words.iter().map(word).collect::<Option<Vec<String>>>().filter(|words| !words.is_empty())?)
            }
            None => Err(WHYS.iter().find(|(_, word)| all["by hand"] == *word).map_or(Why::Other, |(why, _)| *why)),
        };
        let id = text("id").filter(|id| !id.is_empty() && !id.contains(char::is_whitespace))?;
        Some(Place { tool, name: text("name").filter(|name| !name.is_empty()).unwrap_or_else(|| id.clone()), address: text("address")?, id, how })
    }

    pub fn collection(&self) -> Option<Collection> {
        self.how.as_ref().ok().filter(|words| words.len() == 1).and_then(|words| Collection::of(&words[0]))
    }

    /// The address that is set up. The list has it twice, and somebody can have changed only one of them. In `address`, dnf has put in the version.
    pub fn target(&self) -> &str {
        let of = |word: &'_ String| ["baseurl=", "metalink=", "mirrorlist=", "uri="].iter().any(|kind| word.starts_with(kind));
        let told = self.how.iter().flatten().find(|word| of(word)).and_then(|word| word.split_once('='));
        told.map_or(&self.address, |(_, address)| address)
    }

    /// Did a key of it come along in the file?
    pub fn brings_key(&self) -> bool {
        self.how.iter().flatten().any(|word| word.starts_with("keytext="))
    }

    /// The addresses of its keys. A key that came along in the file has none.
    pub fn keys(&self) -> Vec<&str> {
        self.how.iter().flatten().filter_map(|word| word.strip_prefix("key=")).collect()
    }

    /// The action of the admin helper.
    pub fn action(&self) -> Option<String> {
        let words = self.how.as_ref().ok()?;
        Some(match self.collection() {
            Some(collection) => format!("add-source {}", collection.word()),
            None => format!("add-source {} id={} name={} {}", self.tool.word(), self.id, base64::encode(self.name.as_bytes()), words.join(" ")),
        })
    }

    /// Is it this one? For apt, one address can have many of them.
    pub fn is(&self, other: &Source) -> bool {
        if self.tool != other.tool {
            return false;
        }
        if let Some(collection) = self.collection() {
            return codecs::collection_of(other) == Some(collection);
        }
        let here: Vec<&str> = other.name.split_whitespace().collect();
        let words =
            |what: &str| self.how.iter().flatten().filter_map(|word| word.strip_prefix(what)).flat_map(|all| all.split(',')).collect::<Vec<_>>();
        match self.tool {
            Tool::Apt if self.how == Err(Why::Extra) => here.iter().any(|suite| suite.ends_with(BACKPORTS)),
            Tool::Apt => {
                !self.address.is_empty()
                    && other.address == self.address
                    && [words("suites="), words("parts=")].concat().iter().all(|word| here.contains(word))
            }
            _ => other.id == self.id || !self.address.is_empty() && other.address == self.address,
        }
    }

    /// For another version of the system and another kind of processor.
    pub fn moved(mut self, old: &Home, new: &Home) -> Place {
        if self.how.is_ok() && self.collection().is_none() && self.tool != Tool::Apt && is_for(self.target(), &old.version, &new.version) {
            self.how = Err(Why::Version);
        }
        let suite = |suite: &str| match suite.strip_prefix(&old.codename) {
            Some(rest) if !old.codename.is_empty() && !new.codename.is_empty() && (rest.is_empty() || rest.starts_with('-')) => {
                format!("{}{rest}", new.codename)
            }
            _ => suite.to_string(),
        };
        for word in self.how.iter_mut().flatten() {
            if let Some(suites) = word.strip_prefix("suites=") {
                *word = format!("suites={}", suites.split(',').map(suite).collect::<Vec<_>>().join(","));
            } else if let Some(all) = word.strip_prefix("arch=") {
                let own = |arch| if arch == debian(&old.processor) { debian(&new.processor) } else { arch };
                *word = format!("arch={}", all.split(',').map(own).collect::<Vec<_>>().join(","));
            }
        }
        self
    }
}

const BACKPORTS: &str = "-backports";

/// Does this address name the old version of the system, and not the new one? "15.6" and "16.0", or only "9" and "10".
fn is_for(address: &str, old: &str, new: &str) -> bool {
    let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    let names = |version: &str| {
        !version.is_empty()
            && address.match_indices(version).any(|(at, _)| {
                let (before, after) = (&address[..at], &address[at + version.len()..]);
                let point = |c: Option<char>| c == Some('.');
                !digit(before.chars().last())
                    && !digit(after.chars().next())
                    && !(point(before.chars().last()) || point(after.chars().next()) && digit(after.chars().nth(1)))
            })
    };
    let major = |version: &str| version.split('.').next().unwrap_or_default().to_string();
    let (first, second) = (major(old), major(new));
    old != new && !new.is_empty() && (names(old) && !names(new) || first != second && names(&first) && !names(&second))
}

/// What this kind of processor is called by Debian.
fn debian(processor: &str) -> &str {
    match processor {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    }
}

/// The system that a list was made on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Home {
    /// "fedora"
    pub id: String,
    pub name: String,
    /// "45", "16.0", or "" where there are none.
    pub version: String,
    pub codename: String,
    pub processor: String,
}

impl Home {
    pub fn of(pc: &Pc) -> Home {
        let release = system::os_release(pc);
        let get = |key: &str| release.get(key).cloned().unwrap_or_default();
        let codename = Some(get("UBUNTU_CODENAME")).filter(|name| !name.is_empty()).unwrap_or_else(|| get("VERSION_CODENAME"));
        Home { id: get("ID"), name: get("PRETTY_NAME"), version: get("VERSION_ID"), codename, processor: std::env::consts::ARCH.into() }
    }
}

/// One of the distribution that is only there because somebody wanted it. Those of openSUSE's build service count as sources of other people.
fn is_extra(s: &Source, home: &Home) -> bool {
    match s.tool {
        // the one of Cisco comes along with EPEL
        Tool::Dnf => ["crb", "powertools", "epel"].contains(&&s.id[..]) || s.id.starts_with("codeready-builder"),
        Tool::Apt => home.id == "debian" && s.name.split_whitespace().any(|suite| suite.ends_with(BACKPORTS)),
        _ => false,
    }
}

/// Every source that is turned on and doesn't come with the system.
pub fn read(pc: &Pc, pm: Pm) -> Vec<Place> {
    let home = Home::of(pc);
    let (ours, all): (Vec<Source>, Vec<Source>) = sources::read(pc, pm)
        .into_iter()
        .filter(|s| s.on)
        .partition(|s| s.ours && !(s.tool == Tool::Zypper && s.address.contains("opensuse.org/repositories/")));
    let (remotes, others): (Vec<Source>, Vec<Source>) = all.into_iter().partition(|s| s.tool == Tool::Flatpak);
    let mut found = match pm {
        Pm::Dnf => rpm(pc, &[&["/etc/yum.repos.d"], &sources::DNF_FIXED[..]].concat(), others),
        Pm::Zypper => rpm(pc, &["/etc/zypp/repos.d"], others),
        Pm::Apt => apt(pc, &others),
        Pm::Pacman | Pm::None => others.into_iter().map(|s| by_hand(s, Why::Other)).collect(),
    };
    found.extend(remotes.into_iter().map(|s| by_hand(s, Why::Other)));
    let mut extras: Vec<Place> = ours.into_iter().filter(|s| is_extra(s, &home)).map(|s| by_hand(s, Why::Extra)).collect();
    extras.dedup_by(|a, b| a.id == b.id);
    found.extend(extras);
    // who somebody is can stand in the path of one on the own disk
    let own = pc.home.to_string_lossy();
    for place in found.iter_mut().filter(|place| place.address.starts_with("file:")) {
        place.address = place.address.replace(&own[..], "~");
    }
    found
}

fn by_hand(s: Source, why: Why) -> Place {
    Place { tool: s.tool, id: s.id, name: s.name, address: s.address, how: Err(why) }
}

/// The file of a key as a word for the admin helper.
fn key_of(pc: &Pc, path: &str) -> Result<String, Why> {
    let file = pc.path(path);
    let fits = file.metadata().is_ok_and(|about| about.is_file() && (1..=KEY).contains(&about.len()));
    let bytes = if fits { std::fs::read(&file).ok() } else { None };
    bytes.map(|bytes| format!("keytext={}", base64::encode(&bytes))).ok_or(Why::Key)
}

fn is_safe(address: &str) -> Result<(), Why> {
    let host = address.split_once("//").map_or("", |(_, rest)| rest.split('/').next().unwrap_or_default());
    match () {
        () if host.contains('@') || without_passwords(address) != address => Err(Why::Password),
        () if address.starts_with("https://") && !address.contains(char::is_whitespace) => Ok(()),
        () => Err(Why::Address),
    }
}

// ---------- dnf and zypper ----------

fn rpm(pc: &Pc, folders: &[&str], all: Vec<Source>) -> Vec<Place> {
    let files = folders.iter().flat_map(|folder| pc.list(folder)).filter(|file| file.extension().is_some_and(|end| end == "repo"));
    let known: HashMap<String, HashMap<String, String>> = files.flat_map(|file| sources::sections(&sources::read_file(&file))).collect();
    let release = system::os_release(pc).get("VERSION_ID").cloned().unwrap_or_default();
    let mut there: Vec<Collection> = vec![];
    let place = |s: Source| {
        // a collection can be more than one source, and all of them come with one package
        if let Some(collection) = codecs::collection_of(&s).filter(|one| codecs::set_up(pc, *one).is_some()) {
            if there.contains(&collection) {
                return None;
            }
            there.push(collection);
            let id = if s.tool == Tool::Dnf { collection.word().into() } else { s.id };
            return Some(Place { tool: s.tool, id, name: s.name, address: s.address, how: Ok(vec![collection.word().into()]) });
        }
        let how = known.get(&s.id).ok_or(Why::Other).and_then(|said| words_of(pc, s.tool, said, s.checked, &release));
        Some(Place { tool: s.tool, id: s.id, name: s.name, address: s.address, how })
    };
    all.into_iter().filter_map(place).collect()
}

fn words_of(pc: &Pc, tool: Tool, said: &HashMap<String, String>, checked: bool, release: &str) -> Result<Vec<String>, Why> {
    let get = |key: &str| said.get(key).map(String::as_str).unwrap_or_default();
    if ["username", "password", "sslclientcert", "sslclientkey", "proxy_password"].iter().any(|key| !get(key).is_empty()) {
        return Err(Why::Password);
    }
    let limited = ["includepkgs", "excludepkgs", "exclude"].iter().any(|key| !get(key).is_empty());
    if limited || !["", "99"].contains(&get("priority")) {
        return Err(Why::Limits);
    }
    let first = |text: &str| text.split([' ', ',']).find(|word| !word.is_empty()).map(String::from);
    let (kind, address) = ["baseurl", "metalink", "mirrorlist"].into_iter().find_map(|kind| Some((kind, first(get(kind))?))).ok_or(Why::Other)?;
    is_safe(&address)?;
    // without a word about it, dnf goes by its own settings, and `checked` is what comes out of them
    let packages = if get("gpgcheck").is_empty() { checked } else { sources::says_yes(get("gpgcheck")) };
    let signed = match (packages, sources::says_yes(get("repo_gpgcheck"))) {
        (true, false) => "packages",
        (true, true) => "both",
        (false, true) => "lists",
        (false, false) => return Err(Why::Unsigned),
    };
    let mut words = vec![format!("{kind}={address}"), format!("signed={signed}")];
    for key in get("gpgkey").split([' ', ',']).filter(|key| !key.is_empty()) {
        words.push(match key.strip_prefix("file://") {
            Some(path) => {
                let major = release.split('.').next().unwrap_or_default();
                let filled = |release: &str| path.replace("$releasever", release).replace("$basearch", std::env::consts::ARCH);
                key_of(pc, &filled(release)).or_else(|_| key_of(pc, &filled(major)))?
            }
            None => {
                is_safe(key).map_err(|why| if why == Why::Password { why } else { Why::Key })?;
                format!("key={key}")
            }
        });
    }
    if words.len() == 2 {
        // zypper asks for the key when a source is added, and there it lies beside the list of the packages
        if tool != Tool::Zypper || kind != "baseurl" {
            return Err(Why::Key);
        }
        words.push(format!("key={}/repodata/repomd.xml.key", address.trim_end_matches('/')));
    }
    Ok(words)
}

// ---------- apt ----------

/// One entry in a file of apt.
#[derive(Debug, Default, PartialEq)]
struct Entry {
    address: String,
    suites: Vec<String>,
    parts: Vec<String>,
    arch: Vec<String>,
    /// The file of its key, or the key itself.
    signed: String,
}

fn words(text: &str) -> Vec<String> {
    text.split([' ', '\t', ',']).filter(|word| !word.is_empty()).map(String::from).collect()
}

/// The newer form. A key can stand in it, over many lines.
fn stanzas(text: &str) -> Vec<Entry> {
    let mut found = vec![];
    for part in text.replace("\r\n", "\n").split("\n\n") {
        let mut said: HashMap<String, String> = HashMap::new();
        let mut last = String::new();
        for line in part.lines().filter(|line| !line.starts_with('#')) {
            if line.starts_with([' ', '\t']) {
                if let Some(value) = said.get_mut(&last) {
                    let line = line.trim();
                    value.extend(["\n", if line == "." { "" } else { line }]);
                }
            } else if let Some((key, value)) = line.split_once(':') {
                last = key.trim().to_ascii_lowercase();
                said.insert(last.clone(), value.trim().into());
            }
        }
        let get = |key: &str| said.get(key).map(String::as_str).unwrap_or_default();
        let many = |key: &str| words(&get(key).replace('\n', " "));
        if many("types").iter().any(|kind| kind == "deb") {
            found.extend(many("uris").into_iter().map(|address| Entry {
                address,
                suites: many("suites"),
                parts: many("components"),
                arch: many("architectures"),
                signed: get("signed-by").trim().into(),
            }));
        }
    }
    found
}

/// The older form: one line for each.
fn lines(text: &str) -> Vec<Entry> {
    let entry = |line: &str| {
        let rest = line.split('#').next()?.trim().strip_prefix("deb")?.strip_prefix([' ', '\t'])?.trim();
        let (options, rest) = match rest.strip_prefix('[') {
            Some(rest) => rest.split_once(']')?,
            None => ("", rest),
        };
        let option = |name: &str| options.split_whitespace().find_map(|word| word.strip_prefix(name)?.strip_prefix('=')).unwrap_or_default();
        let mut rest = rest.split_whitespace().map(String::from);
        let (address, suite) = (rest.next()?, rest.next()?);
        Some(Entry { address, suites: vec![suite], parts: rest.collect(), arch: words(option("arch")), signed: option("signed-by").into() })
    };
    text.lines().filter_map(entry).collect()
}

fn apt(pc: &Pc, all: &[Source]) -> Vec<Place> {
    let mut found: Vec<Place> = vec![];
    for file in std::iter::once(pc.path("/etc/apt/sources.list")).chain(pc.list("/etc/apt/sources.list.d")) {
        let id = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let of_file: Vec<&Source> = all.iter().filter(|s| s.id == id && Path::new(&s.file).parent() == pc.shown(&file).parent()).collect();
        if of_file.is_empty() {
            continue;
        }
        let text = sources::read_file(&file);
        let entries = if id.ends_with(".sources") { stanzas(&text) } else { lines(&text) };
        // apt passes over files with other letters in their names
        let stem = id.rsplit_once('.').map_or(&id[..], |(stem, _)| stem).replace(|c: char| !c.is_ascii_alphanumeric() && !"._-".contains(c), "-");
        let mut n = 0;
        for entry in entries {
            let address = sources::bare(&entry.address);
            if !of_file.iter().any(|s| s.address == address) {
                continue; // one of the distribution, or one that is off
            }
            n += 1;
            let id = if n == 1 { stem.to_string() } else { format!("{stem}-{n}") };
            found.push(Place { tool: Tool::Apt, name: id.clone(), id, address, how: entry.words(pc) });
        }
    }
    found
}

impl Entry {
    fn words(&self, pc: &Pc) -> Result<Vec<String>, Why> {
        is_safe(&self.address)?;
        let key = match &self.signed {
            key if key.starts_with("-----BEGIN PGP") => format!("keytext={}", base64::encode(format!("{key}\n").as_bytes())),
            path if path.starts_with('/') && !path.contains([',', ' ', '\n']) => key_of(pc, path)?,
            _ => return Err(Why::Key),
        };
        let list = |name: &str, all: &[String]| (!all.is_empty()).then(|| format!("{name}={}", all.join(",")));
        let more = [list("suites", &self.suites), list("parts", &self.parts), list("arch", &self.arch)];
        Ok([Some(format!("uri={}", self.address))].into_iter().chain(more).chain([Some(key)]).flatten().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bench() -> (tempfile::TempDir, Pc) {
        let room = tempfile::tempdir().expect("a folder");
        let pc = Pc::pretend(room.path());
        (room, pc)
    }

    fn how(place: &Place) -> Vec<&str> {
        place.how.as_ref().expect("it can be set up").iter().map(String::as_str).collect()
    }

    #[test]
    fn sources_of_dnf() {
        let (_room, pc) = bench();
        pc.put("/etc/os-release", "ID=fedora\nVERSION_ID=45\n");
        pc.put("/etc/pki/rpm-gpg/KEY-two-45", "k");
        let own = "[fedora]\nname=Fedora\nmetalink=https://mirrors.fedoraproject.org/metalink?repo=fedora\nenabled=1\n";
        let some = [
            ("one", "baseurl=https://example.org/$basearch\nenabled=1\ngpgcheck=1\ngpgkey=https://example.org/k https://example.org/l"),
            ("two", "metalink=https://example.org/two\ngpgcheck=1\nrepo_gpgcheck=1\ngpgkey=file:///etc/pki/rpm-gpg/KEY-two-$releasever"),
            ("lists", "baseurl=https://example.org/3\ngpgcheck=0\nrepo_gpgcheck=1\ngpgkey=https://example.org/k"),
            ("rpmfusion-free", "metalink=https://mirrors.rpmfusion.org/metalink?repo=free-fedora-$releasever\ngpgcheck=1"),
            ("rpmfusion-free-updates", "metalink=https://mirrors.rpmfusion.org/metalink?repo=free-fedora-updates-released-$releasever\ngpgcheck=1"),
            (
                "rpmfusion-nonfree-updates",
                "metalink=https://mirrors.rpmfusion.org/metalink?repo=nonfree-fedora-updates-released-$releasever\ngpgcheck=1",
            ),
            ("token", "baseurl=https://example.org/?token=word\ngpgcheck=1\ngpgkey=https://example.org/k"),
            ("token2", "baseurl=https://example.org/11\ngpgcheck=1\ngpgkey=https://example.org/k?token=word"),
            ("disk", "baseurl=file:///HOME/repo\ngpgcheck=1\ngpgkey=https://example.org/k"),
            ("secret", "baseurl=https://me:word@example.org/4\ngpgcheck=1\ngpgkey=https://example.org/k"),
            ("secret2", "baseurl=https://example.org/5\npassword=word\ngpgcheck=1\ngpgkey=https://example.org/k"),
            ("open", "baseurl=http://example.org/6\ngpgcheck=1\ngpgkey=https://example.org/k"),
            ("loose", "baseurl=https://example.org/7\ngpgcheck=0"),
            ("keyless", "baseurl=https://example.org/8\ngpgcheck=1"),
            ("gone", "baseurl=https://example.org/9\ngpgcheck=1\ngpgkey=file:///nowhere"),
            ("limited", "baseurl=https://example.org/12\ngpgcheck=1\nincludepkgs=only-this\ngpgkey=https://example.org/k"),
            ("later", "baseurl=https://example.org/13\ngpgcheck=1\npriority=120\ngpgkey=https://example.org/k"),
            ("usual", "baseurl=https://example.org/14\ngpgcheck=1\npriority=99\ngpgkey=https://example.org/k"),
        ];
        let text: String = some.iter().map(|(id, said)| format!("[{id}]\nname=The {id}\n{said}\n\n")).collect();
        pc.put("/etc/yum.repos.d/all.repo", format!("{own}\n{text}[off]\nname=Off\nbaseurl=https://example.org/off\nenabled=0\n"));
        pc.put("/etc/yum.repos.d/home.repo", "");
        let all = pc.read("/etc/yum.repos.d/all.repo").unwrap().replace("/HOME", &pc.home.to_string_lossy());
        pc.put("/etc/yum.repos.d/all.repo", &all);
        pc.put("/usr/share/dnf5/repos.d/x.repo", "[packaged]\nname=P\nbaseurl=https://example.org/p\ngpgcheck=1\ngpgkey=https://example.org/k\n");
        let found = read(&pc, Pm::Dnf);
        let of = |id: &str| found.iter().find(|place| place.id == id).unwrap_or_else(|| panic!("{id}"));
        assert_eq!(found.len(), some.len() - 1, "neither that of the distribution nor the one that is off, and each collection once");
        let two_keys = ["baseurl=https://example.org/$basearch", "signed=packages", "key=https://example.org/k", "key=https://example.org/l"];
        assert_eq!((of("one").name.as_str(), how(of("one"))), ("The one", two_keys.to_vec()));
        assert_eq!(how(of("two")), ["metalink=https://example.org/two", "signed=both", "keytext=aw=="]);
        assert_eq!(how(of("lists"))[1], "signed=lists");
        assert_eq!(of("rpmfusion-free").action().as_deref(), Some("add-source rpmfusion-free"));
        assert_eq!(of("rpmfusion-nonfree").action().as_deref(), Some("add-source rpmfusion-nonfree"));
        assert_eq!(
            ["secret", "secret2", "open", "loose", "keyless", "gone"].map(|id| of(id).how.clone().unwrap_err()),
            [Why::Password, Why::Password, Why::Address, Why::Unsigned, Why::Key, Why::Key]
        );
        assert_eq!((&of("limited").how, &of("later").how), (&Err(Why::Limits), &Err(Why::Limits)));
        assert!(of("usual").how.is_ok());
        assert_eq!(["token", "token2", "disk"].map(|id| of(id).how.clone().unwrap_err()), [Why::Password, Why::Password, Why::Address]);
        assert_eq!((&of("token").address[..], &of("disk").address[..]), ("https://example.org/?token=…", "file://~/repo"));
        assert!(found.iter().all(|place| !place.written().to_string().contains("token=word")));
        assert!(found.iter().all(|place| !place.written().to_string().contains("word@") && !place.written().to_string().contains("me:")));
        assert!(
            of("one").action().unwrap().starts_with("add-source dnf id=one name=VGhlIG9uZQ== baseurl=https://example.org/$basearch signed=packages ")
        );
        for place in &found {
            assert_eq!(Place::read(&place.written()).as_ref(), Some(place));
        }
    }

    #[test]
    fn those_that_the_distribution_has_but_does_not_turn_on() {
        let (_room, pc) = bench();
        pc.put("/etc/os-release", "ID=almalinux\nVERSION_ID=10.1\n");
        let one = |id: &str| format!("[{id}]\nname={id}\nmetalink=https://mirrors.fedoraproject.org/metalink?repo={id}\nenabled=1\ngpgcheck=1\n");
        pc.put("/etc/yum.repos.d/a.repo", ["baseos", "epel", "epel-cisco-openh264", "crb", "rpmfusion-free-updates"].map(one).concat());
        let found = read(&pc, Pm::Dnf);
        assert_eq!(found.iter().map(|p| (&p.id[..], &p.how)).collect::<Vec<_>>(), [("epel", &Err(Why::Extra)), ("crb", &Err(Why::Extra))]);
        assert_eq!(Place::read(&found[0].written()).as_ref(), Some(&found[0]));
        for (id, some) in [("debian", 1), ("ubuntu", 0)] {
            let (_room, pc) = bench();
            pc.put("/etc/os-release", format!("ID={id}\nVERSION_CODENAME=trixie\n"));
            let text = "Types: deb\nURIs: https://deb.debian.org/debian\nSuites: trixie trixie-backports\nComponents: main\n";
            pc.put("/etc/apt/sources.list.d/debian.sources", text);
            let found = read(&pc, Pm::Apt);
            assert_eq!(found.len(), some);
            for place in found {
                assert_eq!(place.how, Err(Why::Extra));
                let here = |name: &str| Source { name: name.into(), address: place.address.clone(), ..sources::read(&pc, Pm::Apt)[0].clone() };
                assert_eq!((place.is(&here("trixie main")), place.is(&here("resolute-backports main"))), (false, true));
            }
        }
    }

    #[test]
    fn for_another_version() {
        for (address, old, new, it_is) in [
            ("https://example.org/openSUSE_Leap_15.6/", "15.6", "16.0", true),
            ("https://example.org/openSUSE_Leap_15.6/", "15.6", "15.6", false),
            ("https://example.org/openSUSE_Leap_$releasever/", "15.6", "16.0", false),
            ("https://example.org/rhel/9/x86_64/", "9.7", "10.1", true),
            ("https://example.org/rhel/9/x86_64/", "9.6", "9.7", false),
            ("https://example.org/el9.x86_64/", "9.7", "10.1", true),
            ("https://example.org/v1.9/", "9.7", "10.1", false),
            ("https://example.org/fedora/44/", "44", "45", true),
            ("https://example.org/fedora/44/", "", "45", false),
            ("https://example.org/fedora/44/", "44", "", false),
            ("https://example.org/fedora/444/", "44", "45", false),
        ] {
            assert_eq!(is_for(address, old, new), it_is, "{address}: {old} -> {new}");
        }
        let home = |version: &str| Home { version: version.into(), ..Home::default() };
        let how = Ok(vec!["baseurl=https://example.org/15.6/".into(), "key=https://example.org/k".into()]);
        let place = Place { tool: Tool::Zypper, id: "a".into(), name: "A".into(), address: "https://example.org/15.6/".into(), how };
        assert_eq!(place.clone().moved(&home("15.6"), &home("16.0")).how, Err(Why::Version));
        assert_eq!(place.clone().moved(&home("15.6"), &home("15.6")), place);
        // dnf has put the version into the address, but its file has a word for it
        let how = Ok(vec!["baseurl=https://example.org/$releasever/".into(), "key=https://example.org/k".into()]);
        let place = Place { tool: Tool::Dnf, address: "https://example.org/45/".into(), how, ..place };
        assert_eq!(place.clone().moved(&home("45"), &home("46")), place);
        assert_eq!(place.target(), "https://example.org/$releasever/");
    }

    #[test]
    fn sources_of_zypper() {
        let (_room, pc) = bench();
        pc.put("/etc/os-release", "ID=opensuse-tumbleweed\nVERSION_ID=20261225\n");
        let build = "[build]\nname=Build\nbaseurl=https://download.opensuse.org/repositories/games/openSUSE_Tumbleweed/\nenabled=1\ngpgcheck=1\n";
        pc.put(
            "/etc/zypp/repos.d/b.repo",
            format!("{build}[oss]\nname=Own\nbaseurl=https://download.opensuse.org/tumbleweed/repo/oss/\nenabled=1\n"),
        );
        let packman = "[packman]\nname=Packman\nbaseurl=https://ftp.gwdg.de/pub/linux/misc/packman/suse/openSUSE_Tumbleweed/\nenabled=1\n";
        pc.put("/etc/zypp/repos.d/a.repo", format!("{packman}\n[games]\nname=Games\nbaseurl=https://example.org/games/\nenabled=1\ngpgcheck=1\n"));
        let found = read(&pc, Pm::Zypper);
        assert_eq!(how(&found[0]), ["packman"]);
        assert_eq!(
            how(&found[1]),
            ["baseurl=https://example.org/games/", "signed=packages", "key=https://example.org/games/repodata/repomd.xml.key"]
        );
        assert_eq!((found.len(), &found[2].id[..], found[2].how.is_ok()), (3, "build", true));
    }

    #[test]
    fn sources_of_apt() {
        let (_room, pc) = bench();
        pc.put("/usr/share/keyrings/one.gpg", "key");
        pc.put("/etc/apt/sources.list", "deb https://deb.debian.org/debian trixie main\n");
        pc.put(
            "/etc/apt/sources.list.d/one.list",
            "# a remark\ndeb [arch=amd64,arm64 signed-by=/usr/share/keyrings/one.gpg] https://example.org/one stable main more # why\ndeb-src https://example.org/one stable main\ndeb https://example.org/two trixie main\ndeb [signed-by=/usr/share/keyrings/one.gpg] http://example.org/three trixie main\n",
        );
        let block = "-----BEGIN PGP PUBLIC KEY BLOCK-----\n .\n abc=\n -----END PGP PUBLIC KEY BLOCK-----";
        pc.put(
            "/etc/apt/sources.list.d/some-ppa.sources",
            format!("Types: deb\nURIs: https://ppa.launchpadcontent.net/some/ppa/ubuntu/\nSuites: noble noble-updates\nComponents: main\nSigned-By: \n {block}\n"),
        );
        pc.put("/etc/apt/sources.list.d/off.sources.disabled", "Types: deb\nURIs: https://example.org/off\nSuites: x\nComponents: y\n");
        let found = read(&pc, Pm::Apt);
        assert_eq!(found.iter().map(|place| &place.id[..]).collect::<Vec<_>>(), ["one", "one-2", "one-3", "some-ppa"]);
        assert_eq!(how(&found[0]), ["uri=https://example.org/one", "suites=stable", "parts=main,more", "arch=amd64,arm64", "keytext=a2V5"]);
        assert_eq!((found[1].how.clone(), found[2].how.clone()), (Err(Why::Key), Err(Why::Address)));
        let ppa = how(&found[3]);
        assert_eq!(ppa[..3], ["uri=https://ppa.launchpadcontent.net/some/ppa/ubuntu/", "suites=noble,noble-updates", "parts=main"]);
        let key = base64::decode(ppa[3].strip_prefix("keytext=").unwrap()).unwrap();
        assert_eq!(String::from_utf8(key).unwrap(), "-----BEGIN PGP PUBLIC KEY BLOCK-----\n\nabc=\n-----END PGP PUBLIC KEY BLOCK-----\n");
        // on a newer Ubuntu, and on another kind of processor
        let home = |codename: &str, processor: &str| Home { codename: codename.into(), processor: processor.into(), ..Home::default() };
        let (old, new) = (home("noble", "x86_64"), home("resolute", "aarch64"));
        assert_eq!(how(&found[3].clone().moved(&old, &new))[1], "suites=resolute,resolute-updates");
        let one = found[0].clone().moved(&old, &new);
        assert_eq!((how(&one)[1], how(&one)[3]), ("suites=stable", "arch=arm64,arm64"));
        assert_eq!(how(&found[3].clone().moved(&old, &home("", "x86_64")))[1], "suites=noble,noble-updates");
        // the same address with another suite is another source
        let there = |name: &str| Source { name: name.into(), address: "https://example.org/one".into(), ..sources::read(&pc, Pm::Apt)[0].clone() };
        assert!(found[0].is(&there("stable main more extra")) && !found[0].is(&there("testing main more")) && !found[0].is(&there("stable main")));
    }

    #[test]
    fn what_cannot_be_a_source() {
        let fine = json!({"tool": "dnf", "id": "a", "name": "A", "address": "https://example.org", "how": ["baseurl=https://example.org"]});
        assert!(Place::read(&fine).is_some());
        for (key, value) in [
            ("tool", json!("rm")),
            ("id", json!("a b")),
            ("id", json!("")),
            ("name", json!("a\nb")),
            ("name", json!("a\u{202e}b")),
            ("address", json!("https://example.org/\u{202e}b")),
            ("how", json!(["a b"])),
            ("how", json!([])),
            ("how", json!([1])),
        ] {
            let mut other = fine.clone();
            other[key] = value.clone();
            let place = Place::read(&other);
            assert!(place.is_none() || key == "name" && place.unwrap().name == "a", "{key}: {value}");
        }
    }
}
