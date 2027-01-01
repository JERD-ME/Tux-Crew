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
use crate::{codecs, support, tr};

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
    /// Somebody has set what may come from there.
    Limits,
    /// It isn't a source, but a file of them that only the administrator can read.
    Closed,
    /// apt refuses two with the same address and suite, if their keys are in different files.
    Twice,
    Other,
}

const WHYS: [(Why, &str); 10] = [
    (Why::Password, "password"),
    (Why::Key, "key"),
    (Why::Address, "address"),
    (Why::Unsigned, "unsigned"),
    (Why::Extra, "extra"),
    (Why::Version, "version"),
    (Why::Limits, "limits"),
    (Why::Closed, "closed"),
    (Why::Twice, "twice"),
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
            Why::Limits => tr!("its settings say which packages may come from there, or before which others, and this list doesn't keep that"),
            Why::Closed => tr!("only the administrator could read it"),
            Why::Twice => {
                tr!("there is one with this address already, and with two of them apt may not work any more. Add what is missing to that one")
            }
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

/// An ID that the admin helper takes, too. The package managers allow others, such as "Packman Repository".
fn plain(id: &str) -> String {
    let fits = |c: char| c.is_ascii_alphanumeric() || "._:@+~-".contains(c);
    let id: String = id.chars().take(90).map(|c| if fits(c) { c } else { '-' }).collect();
    let odd = !id.starts_with(|c: char| c.is_ascii_alphanumeric()) || id.bytes().all(|b| b.is_ascii_digit()) || id == "main";
    if odd { format!("source-{}", id.trim_start_matches(|c: char| !c.is_ascii_alphanumeric())) } else { id }
}

/// Bytes of a name that the admin helper takes.
const LONGEST_NAME: usize = 200;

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
        let id = text("id").filter(|id| !id.is_empty()).map(|id| plain(&id))?;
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

    /// For apt: which parts of what is at the address, as they stand behind it in a file.
    pub fn parts(&self) -> Vec<&str> {
        let of = |what: &'static str| self.how.iter().flatten().filter_map(move |word| word.strip_prefix(what)).flat_map(|all| all.split(','));
        of("suites=").chain(of("parts=")).collect()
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
            None => {
                let name = &self.name[..self.name.floor_char_boundary(LONGEST_NAME)];
                format!("add-source {} id={} name={} {}", self.tool.word(), self.id, base64::encode(name.as_bytes()), words.join(" "))
            }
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
            Tool::Apt if self.how == Err(Why::Extra) => {
                if !other.ours {
                    return false; // others have parts of these names, too
                }
                let mut wanted = self.name.split_whitespace().filter_map(extra).peekable();
                wanted.peek().is_some() && wanted.all(|kind| here.iter().any(|suite| extra(suite) == Some(kind)))
            }
            Tool::Apt => self.is_at(&other.address) && [words("suites="), words("parts=")].concat().iter().all(|word| here.contains(word)),
            _ => plain(&other.id) == self.id || !self.address.is_empty() && other.address == self.address,
        }
    }

    /// For apt, a slash at the end makes no difference.
    fn is_at(&self, address: &str) -> bool {
        !self.address.is_empty() && address.trim_end_matches('/') == self.address.trim_end_matches('/')
    }

    /// The suites of a source for apt.
    fn suites(&self) -> Vec<&str> {
        self.how.iter().flatten().filter_map(|word| word.strip_prefix("suites=")).flat_map(|all| all.split(',')).collect()
    }

    /// apt would read a source with the same address and suite beside it. here: those that are on. set_up: those that this list brings.
    pub fn is_twice(&self, here: &[Source], set_up: &[Place]) -> bool {
        let of_here = || here.iter().filter(|other| other.tool == Tool::Apt && other.on && self.is_at(&other.address));
        let suites = self.suites();
        self.tool == Tool::Apt
            && (of_here().any(|other| other.name.split_whitespace().any(|word| suites.contains(&word)))
                || set_up.iter().any(|other| self.is_at(&other.address) && other.suites().iter().any(|suite| suites.contains(suite))))
    }

    /// For another version of the system and another kind of processor.
    pub fn moved(mut self, old: &Home, new: &Home) -> Place {
        let (address, is_apt) = (self.target(), self.tool == Tool::Apt);
        // for apt, a part of the version says nothing: "node_24.x" isn't for Ubuntu 24.04
        let named = |home: &Home| names(address, &home.version) || names(address, home.base());
        let other = if is_apt { named(old) && !named(new) } else { is_for(address, &old.version, &new.version) };
        if self.how.is_ok() && self.collection().is_none() && old.version != new.version && !new.version.is_empty() && other {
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
        // such as "https://apt.llvm.org/bookworm/ llvm-toolchain-bookworm-19"
        let words = self.how.iter().flatten().filter(|word| word.starts_with("uri=") || word.starts_with("suites="));
        if is_apt && !new.codename.is_empty() && old.codename != new.codename && words.into_iter().any(|word| has_word(word, &old.codename)) {
            self.how = Err(Why::Version);
        }
        self
    }
}

/// Which part of the servers of Debian and Ubuntu it is, if it is one that is only there because somebody wanted it. The rest of the name changes
/// with the version.
fn extra(suite: &str) -> Option<&'static str> {
    const ENDS: [&str; 4] = ["-backports", "-backports-sloppy", "-proposed", "-proposed-updates"];
    const WHOLE: [(&str, &str); 5] =
        [("sid", "sid"), ("unstable", "sid"), ("testing", "testing"), ("experimental", "experimental"), ("rc-buggy", "experimental")];
    let end = ENDS.into_iter().find(|end| suite.ends_with(end));
    end.or_else(|| WHOLE.iter().find(|(name, _)| *name == suite).map(|(_, kind)| *kind))
}

/// Is this one of the words of the text, and not a part of a longer one?
fn has_word(text: &str, word: &str) -> bool {
    let letter = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let alone = |(at, _): (usize, &str)| !letter(text[..at].chars().last()) && !letter(text[at + word.len()..].chars().next());
    !word.is_empty() && text.match_indices(word).any(alone)
}

/// Does this address have this version in it?
fn names(address: &str, version: &str) -> bool {
    let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    let point = |c: Option<char>| c == Some('.');
    // "node_22.x" and "9.x" are versions of a program, and "el9.x86_64" isn't
    let of_a_program = |after: &str| after.strip_prefix(".x").is_some_and(|rest| !digit(rest.chars().next()));
    !version.is_empty()
        && address.match_indices(version).any(|(at, _)| {
            let (before, after) = (&address[..at], &address[at + version.len()..]);
            !digit(before.chars().last())
                && !digit(after.chars().next())
                && !of_a_program(after)
                && !(point(before.chars().last()) || point(after.chars().next()) && digit(after.chars().nth(1)))
        })
}

/// Does this address name the old version of the system, and not the new one? "15.6" and "16.0", or only "9" and "10".
fn is_for(address: &str, old: &str, new: &str) -> bool {
    let names = |version: &str| names(address, version);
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

    /// The version of Ubuntu that it is made from: Linux Mint and others count in their own way.
    fn base(&self) -> &str {
        support::BASES.iter().find(|(name, _)| *name == self.codename).map_or("", |(_, version)| version)
    }
}

/// One for dnf that the distribution has a way of its own for, but that is only there because somebody wanted it.
fn is_extra(s: &Source) -> bool {
    // the one of Cisco comes along with EPEL
    let known = ["crb", "powertools", "epel"].contains(&&s.id[..]) || s.id.starts_with("codeready-builder");
    s.tool == Tool::Dnf && (known || s.ours && s.id.ends_with("-testing"))
}

/// All of this kind among those of the distribution.
fn extras(all: &[Source], home: &Home) -> Vec<Place> {
    let mut found: Vec<Place> = all.iter().filter(|s| is_extra(s)).map(|s| by_hand(s.clone(), Why::Extra)).collect();
    let suites: Vec<(&Source, &str)> =
        all.iter().filter(|s| s.tool == Tool::Apt).flat_map(|s| s.name.split_whitespace().map(move |word| (s, word))).collect();
    // Ubuntu itself turns its backports on
    let wanted = |suite: &str| extra(suite).filter(|kind| home.id == "debian" || kind.starts_with("-proposed"));
    // where there is nothing else, it is the system itself
    let of_system = |suite: &str| !home.codename.is_empty() && suite.starts_with(&home.codename) || ["stable", "oldstable"].contains(&suite);
    if suites.iter().any(|(_, suite)| extra(suite).is_none() && of_system(suite)) {
        let some = suites.iter().filter(|(_, suite)| wanted(suite).is_some());
        found.extend(some.map(|(s, suite)| Place { name: suite.to_string(), ..by_hand((*s).clone(), Why::Extra) }));
    }
    found.dedup_by(|a, b| (&a.id, &a.name) == (&b.id, &b.name));
    found
}

/// Every source that is turned on and doesn't come with the system.
pub fn read(pc: &Pc, pm: Pm) -> Vec<Place> {
    let home = Home::of(pc);
    let (all, closed) = sources::read_all(pc, pm);
    let (ours, all): (Vec<Source>, Vec<Source>) = all.into_iter().filter(|s| s.on).partition(|s| s.ours || is_extra(s));
    let (remotes, others): (Vec<Source>, Vec<Source>) = all.into_iter().partition(|s| s.tool == Tool::Flatpak);
    let mut found = match pm {
        Pm::Dnf => rpm(pc, &[&["/etc/yum.repos.d"], &sources::DNF_FIXED[..]].concat(), others),
        Pm::Zypper => rpm(pc, &["/etc/zypp/repos.d"], others),
        Pm::Apt => apt(pc, &others),
        Pm::Pacman | Pm::None => others.into_iter().map(|s| by_hand(s, Why::Other)).collect(),
    };
    found.extend(remotes.into_iter().map(|s| by_hand(s, Why::Other)));
    found.extend(extras(&ours, &home));
    // who somebody is can stand in the path of one on the own disk
    let own = pc.home.to_string_lossy();
    for place in &mut found {
        place.id = plain(&place.id);
        if place.address.starts_with("file:") {
            place.address = place.address.replace(&own[..], "~");
        }
    }
    let tool = match pm {
        Pm::Dnf => Tool::Dnf,
        Pm::Zypper => Tool::Zypper,
        Pm::Pacman => Tool::Pacman,
        Pm::Apt | Pm::None => Tool::Apt,
    };
    let file = |name: String| {
        let id = plain(name.rsplit('/').next().unwrap_or_default());
        Place { tool, id, name, address: String::new(), how: Err(Why::Closed) }
    };
    found.extend(closed.into_iter().filter(|name| name.starts_with('/')).map(file)); // Flatpak has no files here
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
    let mut known: HashMap<String, HashMap<String, String>> = files.flat_map(|file| sources::sections(&sources::read_file(&file))).collect();
    // what "dnf config-manager setopt" writes counts more than the file of the source. The IDs there can have a * in them
    let mut over = pc.list("/etc/dnf/repos.override.d");
    over.sort();
    for (which, said) in over.iter().filter(|_| folders.contains(&"/etc/yum.repos.d")).flat_map(|file| sources::sections(&sources::read_file(file))) {
        let fits = |id: &str| match which.split_once('*') {
            Some((first, last)) => id.len() >= first.len() + last.len() && id.starts_with(first) && id.ends_with(last),
            None => id == which,
        };
        known.iter_mut().filter(|(id, _)| fits(id)).for_each(|(_, all)| all.extend(said.clone()));
    }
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
    if limited || !["", "99"].contains(&get("priority")) || sources::says_yes(get("module_hotfixes")) {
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
        if many("types").iter().any(|kind| kind == "deb") && !sources::says_no(get("enabled")) {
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

/// The file in which apt keeps what it has loaded from an address.
fn name_of_list(address: &str) -> String {
    let sign = |c: char| match c {
        '/' => "_".to_string(),
        c if "\\|{}[]<>\"^~_=!@#$%&*".contains(c) => format!("%{:02x}", u32::from(c)),
        c => c.to_string(),
    };
    address.chars().map(sign).collect()
}

/// What the settings of apt prefer or keep back.
#[derive(Default)]
struct Pinned {
    servers: Vec<String>,
    /// By what a source says about itself: its maker and its label, or only one of them.
    makers: Vec<[Option<String>; 2]>,
}

impl Pinned {
    fn read(pc: &Pc) -> Pinned {
        let files = std::iter::once(pc.path("/etc/apt/preferences")).chain(pc.list("/etc/apt/preferences.d"));
        let text: String = files.map(|file| sources::read_file(&file) + "\n").collect();
        let mut found = Pinned::default();
        for pin in text.lines().filter_map(|line| line.trim().strip_prefix("Pin:")).map(str::trim) {
            let bare = |word: &str| Some(word.trim().trim_matches('"').to_string()).filter(|word| !word.is_empty());
            if let Some(server) = pin.strip_prefix("origin") {
                found.servers.extend(bare(server));
            } else if let Some(says) = pin.strip_prefix("release") {
                let of = |key: &str| says.split(',').find_map(|word| bare(word.trim().strip_prefix(key)?));
                let maker = [of("o="), of("l=")];
                found.makers.extend(maker.iter().any(Option::is_some).then_some(maker));
            }
        }
        found
    }

    fn has(&self, pc: &Pc, entry: &Entry, address: &str) -> bool {
        if sources::host(address).is_some_and(|host| self.servers.contains(&host)) {
            return true;
        }
        if self.makers.is_empty() {
            return false;
        }
        // the lists that apt has loaded from there say it
        let bare = address.split_once("://").map_or(address, |(_, rest)| rest).trim_end_matches('/');
        let files = entry.suites.iter().flat_map(|suite| {
            let part = match suite.strip_suffix('/') {
                Some("") => String::new(),
                Some(folder) => format!("/{folder}"),
                None => format!("/dists/{suite}"),
            };
            ["InRelease", "Release"].map(|end| format!("/var/lib/apt/lists/{}", name_of_list(&format!("{bare}{part}/{end}"))))
        });
        let says = |text: &str, key: &str| text.lines().take(40).find_map(|line| line.strip_prefix(key)).map(|word| word.trim().to_string());
        let mut known: Vec<[Option<String>; 2]> =
            files.map(|file| sources::read_file(&pc.path(file))).map(|text| [says(&text, "Origin:"), says(&text, "Label:")]).collect();
        // "ppa.launchpadcontent.net/owner/name/ubuntu"
        if let ["ppa.launchpadcontent.net" | "ppa.launchpad.net", owner, name, ..] = bare.split('/').collect::<Vec<_>>()[..] {
            known.push([Some(if name == "ppa" { format!("LP-PPA-{owner}") } else { format!("LP-PPA-{owner}-{name}") }), None]);
        }
        let fits = |wanted: &Option<String>, says: &Option<String>| match (wanted, says) {
            (None, _) => true,
            (Some(wanted), Some(says)) => wanted.strip_suffix('*').map_or(wanted == says, |first| says.starts_with(first)),
            (Some(_), None) => false,
        };
        self.makers.iter().any(|[maker, label]| known.iter().any(|[own, name]| fits(maker, own) && fits(label, name)))
    }
}

fn apt(pc: &Pc, all: &[Source]) -> Vec<Place> {
    let mut found: Vec<Place> = vec![];
    let pinned = Pinned::read(pc);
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
            let is_pinned = pinned.has(pc, &entry, &address);
            let how = entry.words(pc).and_then(|words| if is_pinned { Err(Why::Limits) } else { Ok(words) });
            found.push(Place { tool: Tool::Apt, name: id.clone(), id, address, how });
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
        // the admin helper takes 200 bytes
        let long = Place { name: "я".repeat(150), ..of("one").clone() };
        assert!(long.action().unwrap().contains(&format!(" name={} ", base64::encode("я".repeat(100).as_bytes()))));
        let long = Place { name: format!("a{}", "я".repeat(150)), ..of("one").clone() };
        assert!(long.action().unwrap().contains(&format!(" name={} ", base64::encode(format!("a{}", "я".repeat(99)).as_bytes()))));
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
        pc.put("/etc/os-release", "ID=fedora\nVERSION_ID=45\n");
        pc.put("/etc/yum.repos.d/a.repo", ["fedora", "updates", "updates-testing"].map(one).concat());
        assert_eq!(read(&pc, Pm::Dnf).iter().map(|p| (&p.id[..], &p.how)).collect::<Vec<_>>(), [("updates-testing", &Err(Why::Extra))]);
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
                assert_eq!(place.name, "trixie-backports");
                // in a list from before, the name was the whole line
                assert!(Place { name: "trixie trixie-backports main".into(), ..place.clone() }.is(&here("forky-backports main")));
            }
        }
        let (_room, pc) = bench();
        let extras = |id: &str, suites: &str| {
            pc.put("/etc/os-release", format!("ID={id}\nVERSION_CODENAME=trixie\n"));
            let server = if id == "debian" { "deb.debian.org/debian" } else { "archive.ubuntu.com/ubuntu" };
            pc.put("/etc/apt/sources.list", suites.split(' ').map(|suite| format!("deb http://{server} {suite} main\n")).collect::<String>());
            read(&pc, Pm::Apt).into_iter().map(|place| place.name).collect::<Vec<_>>()
        };
        assert_eq!(extras("debian", "trixie trixie-updates sid experimental"), ["sid", "experimental"]);
        assert_eq!(extras("debian", "stable trixie-proposed-updates"), ["trixie-proposed-updates"]);
        assert!(extras("debian", "testing").is_empty(), "there it is the system itself");
        assert_eq!(extras("ubuntu", "trixie trixie-backports trixie-proposed"), ["trixie-proposed"]);
        // the other name of the same one
        let sid = Place { tool: Tool::Apt, id: "a".into(), name: "sid".into(), address: "x".into(), how: Err(Why::Extra) };
        let here = |name: &str| Source { name: name.into(), ..sources::read(&pc, Pm::Apt)[0].clone() };
        assert_eq!((sid.is(&here("unstable main")), sid.is(&here("testing main"))), (true, false));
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

    /// zypper takes a name with a blank in it, and one source must not make the whole list unreadable.
    #[test]
    fn sources_with_unusual_names() {
        let (_room, pc) = bench();
        pc.put("/etc/os-release", "ID=opensuse-tumbleweed\nVERSION_ID=20261225\n");
        let one = |id: &str, n: u8| format!("[{id}]\nname=N\nbaseurl=https://example.org/{n}/\nenabled=1\ngpgcheck=1\n");
        let packman = "[Packman Repository]\nname=P\nbaseurl=https://ftp.gwdg.de/pub/linux/misc/packman/suse/openSUSE_Tumbleweed/\nenabled=1\n";
        pc.put("/etc/zypp/repos.d/a.repo", format!("{packman}{}{}{}{}", one("My (new) tools/x", 1), one("7", 2), one("-é", 3), one("main", 4)));
        let found = read(&pc, Pm::Zypper);
        assert_eq!(
            found.iter().map(|place| &place.id[..]).collect::<Vec<_>>(),
            ["Packman-Repository", "My--new--tools-x", "source-7", "source-", "source-main"]
        );
        let here = sources::read(&pc, Pm::Zypper);
        for (place, source) in found.iter().zip(&here) {
            assert_eq!(Place::read(&place.written()).as_ref(), Some(place));
            assert!(place.is(&Source { address: "https://moved.example.org".into(), ..source.clone() }) || place.collection().is_some());
        }
        // a list from a file that has them as they are
        let mut old = found[1].written();
        old["id"] = json!("My (new) tools/x");
        assert_eq!(Place::read(&old).as_ref(), Some(&found[1]));
    }

    #[test]
    fn what_only_the_administrator_can_read() {
        use std::os::unix::fs::PermissionsExt;
        let (_room, pc) = bench();
        let file = pc.put("/etc/apt/sources.list.d/work.list", "deb https://me:word@example.org/w stable main\n");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::File::open(&file).is_ok() {
            return; // root can read everything
        }
        let found = read(&pc, Pm::Apt);
        assert_eq!(
            found,
            [Place {
                tool: Tool::Apt,
                id: "work.list".into(),
                name: "/etc/apt/sources.list.d/work.list".into(),
                address: String::new(),
                how: Err(Why::Closed)
            }]
        );
        assert_eq!(Place::read(&found[0].written()).as_ref(), Some(&found[0]));
    }

    #[test]
    fn limits_that_stand_elsewhere() {
        let (_room, pc) = bench();
        pc.put("/etc/os-release", "ID=fedora\nVERSION_ID=45\n");
        let one =
            |id: &str, more: &str| format!("[{id}]\nname=N\nbaseurl=https://example.org/{id}\ngpgcheck=1\ngpgkey=https://example.org/k\n{more}\n");
        let all = [one("one", ""), one("two", ""), one("three", "module_hotfixes=1"), one("four", ""), one("fine", "module_hotfixes=0")];
        pc.put("/etc/yum.repos.d/a.repo", all.concat());
        pc.put("/etc/dnf/repos.override.d/50-mine.repo", "[one]\npriority=5\n[fine]\nenabled=1\n");
        pc.put("/etc/dnf/repos.override.d/99-config_manager.repo", "[tw*]\nexcludepkgs=a,b\n[four]\ngpgcheck=0\n");
        let how = |id: &str| read(&pc, Pm::Dnf).into_iter().find(|place| place.id == id).unwrap().how;
        assert_eq!(["one", "two", "three"].map(how), [Err(Why::Limits), Err(Why::Limits), Err(Why::Limits)]);
        assert_eq!((how("four"), how("fine").is_ok()), (Err(Why::Unsigned), true));
        let (_room, pc) = bench();
        pc.put("/usr/share/keyrings/one.gpg", "key");
        let one = |host: &str| format!("deb [signed-by=/usr/share/keyrings/one.gpg] https://{host}/apt stable main\n");
        pc.put("/etc/apt/sources.list.d/a.list", ["packages.example.com", "example.com", "example.net"].map(one).concat());
        pc.put("/etc/apt/preferences.d/x", "Package: *\nPin: origin packages.example.com\nPin-Priority: 1000\n");
        pc.put("/etc/apt/preferences", "Package: x\nPin:  origin \"example.net\"\nPin-Priority: 1\n");
        let found = read(&pc, Pm::Apt);
        assert_eq!(found.iter().map(|place| place.how.is_ok()).collect::<Vec<_>>(), [false, true, false]);
        assert_eq!(found[0].how, Err(Why::Limits));
        // or by the name that the source gives itself
        std::fs::remove_file(pc.path("/etc/apt/preferences")).unwrap();
        let ppa = |name: &str| format!("deb [signed-by=/usr/share/keyrings/one.gpg] https://ppa.launchpadcontent.net/{name}/ubuntu noble main\n");
        pc.put(
            "/etc/apt/sources.list.d/a.list",
            [one("example.com"), one("example.net"), ppa("team/ppa"), ppa("team/other"), ppa("else/ppa")].concat(),
        );
        pc.put("/etc/apt/preferences.d/x", "Package: *\nPin: release o=LP-PPA-team\nPin-Priority: 1001\n");
        let fits = || read(&pc, Pm::Apt).iter().map(|place| place.how.is_ok()).collect::<Vec<_>>();
        assert_eq!(fits(), [true, true, false, true, true]);
        pc.put("/etc/apt/preferences.d/x", "Package: *\nPin: release a=noble, o=LP-PPA-team*\nPin-Priority: 1001\n");
        assert_eq!(fits(), [true, true, false, false, true]);
        pc.put("/etc/apt/preferences.d/x", "Package: *\nPin: release o=Example Company,l=Tool\nPin-Priority: 1001\n");
        pc.put(
            "/var/lib/apt/lists/example.net_apt_dists_stable_InRelease",
            "-----BEGIN PGP SIGNED MESSAGE-----\n\nOrigin: Example Company\nLabel: Tool\n",
        );
        pc.put("/var/lib/apt/lists/example.com_apt_dists_stable_InRelease", "Origin: Example Company\nLabel: Other\n");
        assert_eq!(fits(), [true, false, true, true, true]);
        pc.put("/etc/apt/preferences.d/x", "Package: *\nPin: release a=stable\nPin-Priority: 700\n");
        assert_eq!(fits(), [true; 5]);
        // the same for sources without "dists", which have their packages right in a folder
        let flat = |rest: &str| format!("deb [signed-by=/usr/share/keyrings/one.gpg] https://{rest}\n");
        pc.put(
            "/etc/apt/sources.list.d/a.list",
            [flat("pkg.example.org/debian-stable binary/"), flat("example.org/home:/x~y/xUbuntu_24.04/ ./"), flat("example.org/z/ /")].concat(),
        );
        for (n, file) in
            ["pkg.example.org_debian-stable_binary", "example.org_home:_x%7ey_xUbuntu%5f24.04_.", "example.org_z"].into_iter().enumerate()
        {
            pc.put(&format!("/var/lib/apt/lists/{file}_InRelease"), format!("Origin: Maker {n}\n"));
            pc.put("/etc/apt/preferences.d/x", format!("Package: *\nPin: release o=Maker {n}\nPin-Priority: 700\n"));
            assert_eq!(fits(), [0, 1, 2].map(|one| one != n), "{file}");
        }
    }

    /// The address or the suite says which system it was made for.
    #[test]
    fn sources_of_apt_for_another_version() {
        let home = |version: &str, codename: &str| Home { version: version.into(), codename: codename.into(), ..Home::default() };
        let place = |address: &str, suites: &str| Place {
            tool: Tool::Apt,
            id: "a".into(),
            name: "A".into(),
            address: address.into(),
            how: Ok(vec![format!("uri={address}"), format!("suites={suites}"), "keytext=aw==".into()]),
        };
        let (old, new) = (home("12", "bookworm"), home("13", "trixie"));
        let (noble, resolute) = (home("24.04", "noble"), home("26.04", "resolute"));
        for (address, suites, old, new, fits) in [
            ("https://download.example.org/home:/x/Debian_12/", "./", &old, &new, false),
            ("https://download.example.org/home:/x/xUbuntu_24.04/", "./", &noble, &resolute, false),
            ("https://apt.example.org/bookworm/", "llvm-toolchain-bookworm-19", &old, &new, false),
            ("https://apt.example.org/", "llvm-toolchain-bookworm-19", &old, &new, false),
            ("https://packages.example.com/ubuntu/24.04/prod", "noble", &noble, &resolute, false),
            ("https://example.org/node_24.x", "nodistro", &noble, &resolute, true),
            ("https://example.org/node_22.x", "nodistro", &home("22", "noble"), &home("22.3", "noble"), true),
            ("https://example.org/node_22.x", "nodistro", &home("22", "noble"), &home("23", "resolute"), true),
            ("https://example.org/debian", "bookworm,bookworm-updates", &old, &new, true),
            ("https://example.org/bookworms/", "stable", &old, &new, true),
            ("https://download.example.org/home:/x/Debian_12/", "./", &old, &old, true),
            ("https://example.org/", "stable", &home("", ""), &new, true),
            // Linux Mint has numbers of its own, and the address that of Ubuntu
            ("https://download.example.org/home:/x/xUbuntu_24.04/", "./", &home("22.3", "noble"), &home("23", "resolute"), false),
            ("https://download.example.org/home:/x/xUbuntu_24.04/", "./", &home("22.2", "noble"), &home("22.3", "noble"), true),
            ("https://download.example.org/home:/x/xUbuntu_24.04/", "./", &noble, &home("22.3", "noble"), true),
            ("https://download.example.org/home:/x/xUbuntu_24.04/", "./", &home("22.3", "noble"), &home("26.10", "later"), false),
        ] {
            let moved = place(address, suites).moved(old, new);
            assert_eq!(moved.how.is_ok(), fits, "{address} {suites}");
            assert!(fits || moved.how == Err(Why::Version));
        }
    }

    #[test]
    fn a_part_that_is_turned_off_stays_off() {
        let (_room, pc) = bench();
        pc.put("/usr/share/keyrings/one.gpg", "key");
        let one =
            |more: &str| format!("Types: deb\nURIs: https://example.org/apt\n{more}\nComponents: main\nSigned-By: /usr/share/keyrings/one.gpg\n");
        pc.put("/etc/apt/sources.list.d/tool.sources", format!("{}\n{}", one("Suites: stable"), one("Suites: testing\nEnabled: no")));
        let found = read(&pc, Pm::Apt);
        assert_eq!(found.iter().map(|place| (&place.id[..], how(place)[1])).collect::<Vec<_>>(), [("tool", "suites=stable")]);
    }

    #[test]
    fn what_cannot_be_a_source() {
        let fine = json!({"tool": "dnf", "id": "a", "name": "A", "address": "https://example.org", "how": ["baseurl=https://example.org"]});
        assert!(Place::read(&fine).is_some());
        for (key, value) in [
            ("tool", json!("rm")),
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
