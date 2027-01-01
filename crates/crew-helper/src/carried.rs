// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Setting up a source of software that another PC had: add-source <dnf|zypper|apt> <what>=<value>... Everything is looked at before a file is
//! written: the address has to be a safe one, there has to be a key, and what comes from there has to be signed with it. The file is made here, line
//! by line, and is gone again if the source can't be read.

use std::path::Path;

use crew_base::system::{self, Pm};
use crew_base::typed::without_passwords;
use crew_base::{base64, ended};

use crate::helper::{Helper, Step, WRONG};
use crate::newsources::{Keys, fetch, fingerprints, is_there};
use crate::own::Own;
use crate::pattern::is_name;
use crate::sources::{APT, DNF, ROOM, ZYPPER, apt_trouble, done, holding, says};
use crate::updates::zypper_worked;

const NO_SOURCE: &str = "Refused: that isn't a source.";
const RPM_KEYS: &str = "/etc/pki/rpm-gpg";
const APT_KEYS: &str = "/etc/apt/keyrings";
/// So many keys can a source have, and so many bytes one of them.
const KEYS: usize = 5;
const KEY: usize = 200_000;

/// What has to be signed.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Signed {
    Packages,
    Lists,
    Both,
}

#[derive(Debug, Clone, PartialEq)]
enum Key {
    Address(String),
    Text(Vec<u8>),
}

#[derive(Debug, PartialEq)]
struct Carried<'a> {
    tool: &'a str,
    id: &'a str,
    name: String,
    /// "baseurl", "metalink", "mirrorlist" or, for apt, "uri".
    kind: &'a str,
    address: &'a str,
    signed: Signed,
    suites: Vec<&'a str>,
    parts: Vec<&'a str>,
    arch: Vec<&'a str>,
    keys: Vec<Key>,
}

/// https, without a name, a password or a key, and without anything that could end the line or begin a second address. The words that dnf, zypper
/// and apt fill in are allowed.
fn is_address(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?']).next().unwrap_or_default();
    let of_host = |b: u8| b.is_ascii_alphanumeric() || b".-:".contains(&b);
    let of_path = |b: u8| b.is_ascii_alphanumeric() || b"-._~:/?&=%$+@{}".contains(&b);
    text.len() < 1000 && without_passwords(text) == text && host.contains('.') && host.bytes().all(of_host) && rest.bytes().all(of_path)
}

/// A word in a line of apt.
fn is_word(text: &str, more: &[u8]) -> bool {
    (1..=100).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric() || more.contains(&b)) && !text.starts_with('-')
}

impl<'a> Carried<'a> {
    fn read(words: &[&'a str]) -> Option<Carried<'a>> {
        let (tool, rest) = words.split_first().map(|(tool, rest)| (*tool, rest)).filter(|(tool, _)| ["dnf", "zypper", "apt"].contains(tool))?;
        let (mut id, mut name, mut place, mut signed) = (None, None, None, Signed::Packages);
        let (mut suites, mut parts, mut arch, mut keys) = (vec![], vec![], vec![], vec![]);
        let list = |value: &'a str| value.split(',').collect::<Vec<_>>();
        for word in rest {
            let (what, value) = word.split_once('=')?;
            match what {
                "id" if id.is_none() => id = Some(value),
                "name" if name.is_none() => name = Some(String::from_utf8(base64::decode(value)?).ok()?),
                "baseurl" | "metalink" | "mirrorlist" if tool != "apt" && place.is_none() => place = Some((what, value)),
                "uri" if tool == "apt" && place.is_none() => place = Some((what, value)),
                "signed" if tool != "apt" => {
                    signed = match value {
                        "packages" => Signed::Packages,
                        "lists" => Signed::Lists,
                        "both" => Signed::Both,
                        _ => return None,
                    }
                }
                "suites" if tool == "apt" => suites = list(value),
                "parts" if tool == "apt" => parts = list(value),
                "arch" if tool == "apt" => arch = list(value),
                "key" if is_address(value) => keys.push(Key::Address(value.into())),
                "keytext" => keys.push(Key::Text(base64::decode(value).filter(|text| (1..=KEY).contains(&text.len()))?)),
                _ => return None,
            }
        }
        let (kind, address) = place?;
        let found = Carried { tool, id: id?, name: name?, kind, address, signed, suites, parts, arch, keys };
        found.is_sound().then_some(found)
    }

    fn is_sound(&self) -> bool {
        // apt passes over files with other letters in their names
        let more = if self.tool == "apt" { "._-" } else { "._:@+~-" };
        let words = |list: &[&str], more: &[u8]| list.len() <= 20 && list.iter().all(|word| is_word(word, more));
        let flat = !self.suites.is_empty() && self.suites.iter().all(|suite| suite.ends_with('/'));
        is_name(self.id, "", more, 100)
            && !(self.tool == "zypper" && self.id.bytes().all(|b| b.is_ascii_digit()))
            && self.id != "main"
            && (1..=200).contains(&self.name.len())
            && !self.name.chars().any(char::is_control)
            && is_address(self.address)
            && (1..=KEYS).contains(&self.keys.len())
            && (self.tool != "apt" || words(&self.suites, b"._/-") && !self.suites.is_empty() && flat == self.parts.is_empty())
            && words(&self.parts, b"._/-")
            && words(&self.arch, b"-")
    }

    /// keys: where each one is, as it is written into the file.
    fn repo(&self, keys: &[String]) -> String {
        let switch = |on: bool| u8::from(on);
        let mut text = format!("[{}]\nname={}\n{}={}\nenabled=1\n", self.id, self.name, self.kind, self.address);
        if self.tool == "zypper" {
            text += "autorefresh=1\ntype=rpm-md\n";
        }
        let (packages, lists) = (self.signed != Signed::Lists, self.signed != Signed::Packages);
        // to zypper, the first one means both, and the others only one of them
        let main = packages || self.tool == "zypper";
        text += &format!("gpgcheck={}\nrepo_gpgcheck={}\n", switch(main), switch(lists));
        text + &format!("gpgkey={}\n", keys.join("\n       "))
    }

    fn stanza(&self, key: &str) -> String {
        let mut text = format!("Types: deb\nURIs: {}\nSuites: {}\n", self.address, self.suites.join(" "));
        for (name, words) in [("Components", &self.parts), ("Architectures", &self.arch)] {
            if !words.is_empty() {
                text += &format!("{name}: {}\n", words.join(" "));
            }
        }
        text + &format!("Signed-By: {key}\n")
    }
}

/// The address with what the package manager would put in for the version and the kind of processor.
fn filled(h: &Helper, address: &str) -> Result<String, i32> {
    let version = system::os_release(&h.pc).remove("VERSION_ID").filter(|v| v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.'));
    let version = version.unwrap_or_default();
    let major = version.split('.').next().unwrap_or_default();
    // on AlmaLinux 10.1, dnf takes "10" for it, and zypper takes "16.0" on Leap
    let version = if h.pm == Pm::Dnf { major } else { &version };
    let known = |word: &str| match word {
        "releasever_major" => Some(major),
        "releasever" => Some(version),
        "basearch" => Some(std::env::consts::ARCH),
        _ => None,
    };
    let mut parts = address.split('$');
    let mut whole = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let (word, rest) = match part.strip_prefix('{') {
            Some(part) => part.split_once('}').unwrap_or_default(),
            None => part.split_at(part.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(part.len())),
        };
        let Some(value) = known(word) else {
            return h.end(ended::FAILED, format!("Nothing was set up: the address {address} has a word in it that isn't known here."));
        };
        whole.extend([value, rest]);
    }
    Ok(whole)
}

/// The keys as files in a folder that is only for them, each looked at.
fn load(h: &Helper, folder: &Own, keys: &[Key]) -> Result<Vec<(String, Vec<u8>)>, i32> {
    let mut found = vec![];
    for (n, key) in keys.iter().enumerate() {
        let file = format!("key{n}");
        match key {
            Key::Address(address) => fetch(h, folder, &file, &filled(h, address)?)?,
            Key::Text(text) => done(h, folder.put(&file, 0o600, text))?,
        }
        let prints = fingerprints(h, folder, &file)?;
        if prints.is_empty() {
            return h.end(ended::FAILED, "Nothing was set up: what should be the key of this source isn't one.");
        }
        prints.iter().for_each(|print| h.say(format!("Its key has the fingerprint {print}.")));
        let bytes = done(h, std::fs::read(h.pc.path(folder.path.join(&file))))?;
        found.push((file, bytes));
    }
    Ok(found)
}

/// What was written for a source, so that it can go again.
struct Written(Vec<(Own, String)>);

impl Written {
    fn put(&mut self, h: &Helper, folder: Own, name: &str, text: &[u8]) -> Step {
        if folder.has(name) {
            return h.end(ended::FAILED, format!("Nothing was set up: there is already a file {}.", folder.path.join(name).display()));
        }
        done(h, folder.put(name, 0o644, text))?;
        h.say(format!("Written: {}", folder.path.join(name).display()));
        self.0.push((folder, name.into()));
        Ok(())
    }

    /// The file of a key can be left from a source that was removed since.
    fn put_key(&mut self, h: &Helper, folder: Own, name: &str, text: &[u8], sources: &[&str]) -> Step {
        if folder.has(name) {
            if folder.bytes(name).is_ok_and(|there| there == text) {
                return Ok(());
            }
            let named = |place: &&&str| {
                let names = |folder: Own| folder.names().iter().any(|file| folder.read(file).is_ok_and(|text| text.contains(name)));
                Own::open(&h.pc, place).is_ok_and(names)
            };
            if folder.is_file(name) && !sources.iter().any(|place| named(&place)) {
                done(h, folder.remove(name))?;
            }
        }
        self.put(h, folder, name, text)
    }

    fn undo(&self) {
        self.0.iter().for_each(|(folder, name)| drop(folder.remove(name)));
    }
}

/// add-source <dnf|zypper|apt> <what>=<value>...
pub fn add(h: &Helper, words: &[&str]) -> Step {
    let Some(source) = Carried::read(words) else { return h.end(WRONG, NO_SOURCE) };
    if (h.pm, source.tool) != (Pm::Dnf, "dnf") && (h.pm, source.tool) != (Pm::Zypper, "zypper") && (h.pm, source.tool) != (Pm::Apt, "apt") {
        return h.unsupported();
    }
    let online = source.keys.iter().any(|key| matches!(key, Key::Address(_)));
    let needed = if online { &["curl", "gpg"][..] } else { &["gpg"] };
    if let Some(missing) = needed.iter().find(|name| !h.have(name)) {
        return h.end(ended::FAILED, format!("Nothing was set up: this needs the program {missing}."));
    }
    let mut written = Written(vec![]);
    let folder = done(h, Own::made(&h.pc, ROOM).and_then(|room| room.made_folder("new-source")))?;
    let clean = || folder.names().iter().for_each(|name| drop(folder.remove(name)));
    clean();
    let trusted = (source.tool != "apt").then(|| Keys::now(h));
    let mut work = || {
        let keys = load(h, &folder, &source.keys)?;
        if source.tool == "apt" { for_apt(h, &source, &keys, &mut written) } else { for_rpm(h, &source, &folder, &keys, &mut written) }
    };
    let end = work();
    clean();
    if end.is_err() {
        written.undo();
        trusted.iter().for_each(|keys| keys.undo(h));
    }
    end?;
    h.say("It is set up.");
    Ok(())
}

fn for_rpm(h: &Helper, source: &Carried, folder: &Own, keys: &[(String, Vec<u8>)], written: &mut Written) -> Step {
    let place = if source.tool == "dnf" { DNF } else { ZYPPER };
    let sources = done(h, Own::found(&h.pc, place))?;
    let files = holding(&sources, source.id);
    // is there one like this in the file, and is it on?
    let like = |file: &String| {
        let text = sources.read(file).ok()?;
        let said = says(&text, source.id);
        let get = |what: &str| said.iter().rfind(|(key, _)| key.eq_ignore_ascii_case(what)).map(|(_, value)| *value);
        let same = get(source.kind)?.split([',', ' ']).any(|address| address == source.address);
        same.then(|| get("enabled").is_none_or(|on| ["1", "yes", "true", "on"].iter().any(|yes| on.eq_ignore_ascii_case(yes))))
    };
    match files.iter().find_map(like) {
        Some(true) => {
            h.say("There is a source of this name and with this address already.");
            return Ok(());
        }
        Some(false) => {
            return h.end(ended::FAILED, "Nothing was set up: there is already a source of this name and with this address, but it is turned off.");
        }
        None => {}
    }
    if !files.is_empty() || source.tool == "dnf" && is_there(h, source.id) {
        return h.end(ended::FAILED, "Nothing was set up: there is already a source of this name.");
    }
    let mut lines = vec![];
    for (n, (key, (file, text))) in source.keys.iter().zip(keys).enumerate() {
        match key {
            Key::Address(address) => lines.push(address.clone()),
            Key::Text(_) => {
                let name = format!("RPM-GPG-KEY-{}-{n}", source.id.replace([':', '@', '~', '+'], "_"));
                let keys = done(h, Own::found(&h.pc, "/etc/pki").and_then(|pki| pki.found_folder("rpm-gpg")))?;
                written.put_key(h, keys, &name, text, &[place])?;
                lines.push(format!("file://{RPM_KEYS}/{name}"));
            }
        }
        h.step(&["rpm", "--import", &h.pc.path(folder.path.join(file)).to_string_lossy()])?;
    }
    // dnf's own command for Copr finds its files by this name
    let first = if source.id.starts_with("copr:") { "_" } else { "" };
    let text = source.repo(&lines);
    written.put(h, sources, &format!("{first}{}.repo", source.id), text.as_bytes())?;
    h.out.lines(text.lines());
    let worked = match source.tool {
        // Fedora turns this on for all sources, and then dnf also says that it worked when it couldn't read them
        "dnf" => {
            h.run_code(&["dnf", "-y", &format!("--repo={}", source.id), &format!("--setopt={}.skip_if_unavailable=0", source.id), "makecache"]) == 0
        }
        _ => {
            let code = h.run_code(&["zypper", "--non-interactive", "refresh", source.id]);
            zypper_worked(code)
        }
    };
    if worked { Ok(()) } else { unread(h) }
}

fn for_apt(h: &Helper, source: &Carried, keys: &[(String, Vec<u8>)], written: &mut Written) -> Step {
    let [(_, key)] = keys else { return h.end(WRONG, NO_SOURCE) };
    let name = format!("tux-crew-{}.asc", source.id);
    let folder = done(h, Own::found(&h.pc, "/etc/apt").and_then(|apt| apt.found_folder("keyrings")))?;
    written.put_key(h, folder, &name, key, &[APT, "/etc/apt"])?;
    let text = source.stanza(&format!("{APT_KEYS}/{name}"));
    let file = format!("{}.sources", source.id);
    let folder = done(h, Own::found(&h.pc, APT))?;
    if [".list", ".list.disabled", ".sources.disabled"].iter().any(|end| folder.has(&format!("{}{end}", source.id))) {
        return h.end(ended::FAILED, "Nothing was set up: there is already a source of this name.");
    }
    let fine = apt_trouble(h).is_none();
    written.put(h, folder, &file, text.as_bytes())?;
    h.out.lines(text.lines());
    if let Some(why) = fine.then(|| apt_trouble(h)).flatten() {
        return h.end(ended::FAILED, format!("Nothing was set up, because with this source apt can't read its sources any more. {why}"));
    }
    // only this one, and the lists of the others stay
    let only = format!("Dir::Etc::sourcelist={}", Path::new(APT).join(&file).display());
    let rest = ["-o", "Dir::Etc::sourceparts=-", "-o", "APT::Get::List-Cleanup=0", "-o", "APT::Update::Error-Mode=any"];
    let cmd: Vec<&str> = ["apt-get", "update", "-o", &only].into_iter().chain(rest).collect();
    if h.run_code(&cmd) == 0 { Ok(()) } else { unread(h) }
}

fn unread(h: &Helper) -> Step {
    h.end(ended::FAILED, "Nothing was set up: the new source couldn't be read. The lines above say why.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    const PRINT: &str = "0123456789ABCDEF0123456789ABCDEF01234567";

    fn on(pm: Pm) -> (Bench, Helper) {
        let b = Bench::new();
        for folder in ["/etc/yum.repos.d", "/etc/zypp/repos.d", "/etc/apt/sources.list.d", "/etc/pki", "/var/lib/rpm"] {
            std::fs::create_dir_all(b.pc.path(folder)).unwrap();
        }
        b.tells(&["dnf", "rpm", "zypper", "apt-get"]);
        b.program("curl", "echo \"$*\" > \"$7\"");
        // it finds the whole file fine
        let script = format!(
            "for f; do :; done; case \"$*\" in *import-export*) /usr/bin/cat \"$f\" ;; *) printf 'pub:-:4096:1:1:1:::::::\\nfpr:::::::::{PRINT}:\\n' ;; esac"
        );
        b.program("gpg", &script);
        let mut h = b.helper();
        h.pm = pm;
        (b, h)
    }

    fn b64(text: &str) -> String {
        base64::encode(text.as_bytes())
    }

    fn dnf(more: &str) -> String {
        format!("add-source dnf id=fine name={} baseurl=https://example.org/$releasever/$basearch/ {more}", b64("A fine one"))
    }

    #[test]
    fn a_source_for_dnf() {
        let (b, mut h) = on(Pm::Dnf);
        assert_eq!(h.act(&dnf("key=https://example.org/key.asc")), Ok(()));
        let file = "[fine]\nname=A fine one\nbaseurl=https://example.org/$releasever/$basearch/\nenabled=1\ngpgcheck=1\nrepo_gpgcheck=0\ngpgkey=https://example.org/key.asc\n";
        assert_eq!(b.pc.read("/etc/yum.repos.d/fine.repo").as_deref(), Some(file));
        let said = b.said();
        assert!(said.starts_with(&format!("Its key has the fingerprint {PRINT}.\nRAN rpm --import ")), "{said}");
        assert!(
            said.ends_with(&format!(
                "Written: /etc/yum.repos.d/fine.repo\n{file}RAN dnf -y --repo=fine --setopt=fine.skip_if_unavailable=0 makecache\nIt is set up.\n"
            )),
            "{said}"
        );
        assert!(b.pc.list("/var/lib/tux-crew/new-source").is_empty());
        // not twice, and what is there stays as it is
        assert_eq!(h.act(&dnf("key=https://example.org/k").replace("example.org/$releasever", "example.org/other")), Err(ended::FAILED));
        assert_eq!(
            (b.said().ends_with("there is already a source of this name.\n"), b.pc.read("/etc/yum.repos.d/fine.repo").as_deref()),
            (true, Some(file))
        );
    }

    /// rpm finds a key where gpg passes over it, so it only gets what gpg has seen.
    #[test]
    fn a_key_that_gpg_does_not_see() {
        let (b, mut h) = on(Pm::Dnf);
        let script = format!(
            "for f; do :; done; case \"$*\" in *import-export*) /usr/bin/grep seen \"$f\" ;; *) printf 'pub:-:4096:1:1:1:::::::\\nfpr:::::::::{PRINT}:\\n' ;; esac"
        );
        b.program("gpg", &script);
        b.program("rpm", "case \"$*\" in --import*) echo \"KEYS $(/usr/bin/cat \"$2\")\" ;; esac");
        assert_eq!(h.act(&dnf(&format!("keytext={}", b64("the seen one\n -----BEGIN another\n")))), Ok(()));
        let said = b.said();
        assert!(said.contains("KEYS the seen one\n") && !said.contains("another"), "{said}");
        assert_eq!(b.pc.read("/etc/pki/rpm-gpg/RPM-GPG-KEY-fine-0").as_deref(), Some("the seen one\n"));
    }

    #[test]
    fn a_source_with_this_name() {
        let (b, mut h) = on(Pm::Dnf);
        let one = dnf("key=https://example.org/k");
        let address = "https://example.org/$releasever/$basearch/";
        for (file, says) in [
            (format!("[fine]\nbaseurl={address}\nenabled=0\n"), "it is turned off"),
            (format!("[fine]\nbaseurl={address}more\n"), "already a source of this name"),
            (format!("[fine]\nbaseurl=https://example.com/\n[other] # mine\nbaseurl={address}\n"), "already a source of this name"),
        ] {
            b.pc.put("/etc/yum.repos.d/x.repo", &file);
            assert_eq!(h.act(&one), Err(ended::FAILED), "{file}");
            assert!(b.said().contains(says), "{file}");
        }
        b.pc.put("/etc/yum.repos.d/x.repo", format!("[fine]\nbaseurl={address}\n"));
        assert_eq!(h.act(&one), Ok(()));
        assert!(b.said().contains("with this address already"));
    }

    #[test]
    fn a_key_that_came_along() {
        let (b, mut h) = on(Pm::Zypper);
        let key = "-----BEGIN PGP PUBLIC KEY BLOCK-----\n";
        let one = format!("add-source zypper id=copr:a:b name={} mirrorlist=https://example.org/list signed=lists keytext={}", b64("B"), b64(key));
        assert_eq!(h.act(&one), Ok(()));
        assert_eq!(b.pc.read("/etc/pki/rpm-gpg/RPM-GPG-KEY-copr_a_b-0").as_deref(), Some(key));
        let text = b.pc.read("/etc/zypp/repos.d/_copr:a:b.repo").unwrap();
        assert!(text.contains("mirrorlist=https://example.org/list\n") && text.contains("gpgcheck=1\nrepo_gpgcheck=1\n"), "{text}");
        assert!(text.ends_with("gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-copr_a_b-0\n"), "{text}");
        assert!(b.said().contains("RAN zypper --non-interactive refresh copr:a:b\n"));
    }

    #[test]
    fn a_source_for_apt() {
        let (b, mut h) = on(Pm::Apt);
        let one = format!(
            "add-source apt id=fine name={} uri=https://example.org/deb suites=stable parts=main,more arch=amd64 keytext={}",
            b64("F"),
            b64("k")
        );
        assert_eq!(h.act(&one), Ok(()));
        let file = "Types: deb\nURIs: https://example.org/deb\nSuites: stable\nComponents: main more\nArchitectures: amd64\nSigned-By: /etc/apt/keyrings/tux-crew-fine.asc\n";
        assert_eq!(b.pc.read("/etc/apt/sources.list.d/fine.sources").as_deref(), Some(file));
        assert_eq!(b.pc.read("/etc/apt/keyrings/tux-crew-fine.asc").as_deref(), Some("k"));
        assert!(b.said().contains("RAN apt-get update -o Dir::Etc::sourcelist=/etc/apt/sources.list.d/fine.sources -o Dir::Etc::sourceparts=- "));
        // the same address and suite with another key
        let place = b.pc.path("/etc/apt/sources.list.d/twice.sources");
        b.program("apt-get", &format!("[ ! -e {} ] || {{ echo 'E: Conflicting values set for option Signed-By' >&2; exit 100; }}", place.display()));
        assert_eq!(h.act(&one.replace("id=fine", "id=twice")), Err(ended::FAILED));
        assert!(b.said().ends_with("apt can't read its sources any more. E: Conflicting values set for option Signed-By\n"));
        assert!(!place.exists() && b.pc.read("/etc/apt/keyrings/tux-crew-twice.asc").is_none());
        b.pc.put("/etc/apt/sources.list.d/old.list", "deb x");
        assert_eq!(h.act(&one.replace("id=fine", "id=old")), Err(ended::FAILED));
        assert!(b.pc.read("/etc/apt/keyrings/tux-crew-old.asc").is_none());
        // without parts, the suite has to be a folder
        assert_eq!(h.act(&one.replace("id=fine", "id=flat").replace("suites=stable parts=main,more", "suites=./")), Ok(()));
        assert_eq!(h.act(&one.replace("id=fine", "id=no").replace(" parts=main,more", "")), Err(WRONG));
    }

    #[test]
    fn words_of_the_package_manager_in_an_address() {
        let (b, h) = on(Pm::Dnf);
        b.pc.put("/etc/os-release", "ID=fedora\nVERSION_ID=45\n");
        let arch = std::env::consts::ARCH;
        assert_eq!(filled(&h, "https://example.org/$releasever/$basearch/k"), Ok(format!("https://example.org/45/{arch}/k")));
        assert_eq!(filled(&h, "https://example.org/$releasever_minor/k"), Err(ended::FAILED));
        assert_eq!(filled(&h, "https://example.org/$infra/k"), Err(ended::FAILED));
        assert!(b.said().contains("has a word in it that isn't known here"));
        b.pc.put("/etc/os-release", "ID=almalinux\nVERSION_ID=10.1\n");
        let all = "https://example.org/$releasever/${releasever}/$releasever_major/${basearch}/k";
        assert_eq!(filled(&h, all), Ok(format!("https://example.org/10/10/10/{arch}/k")));
        let (b, h) = on(Pm::Zypper);
        b.pc.put("/etc/os-release", "ID=opensuse-leap\nVERSION_ID=16.0\n");
        assert_eq!(filled(&h, "https://example.org/$releasever/$releasever_major"), Ok("https://example.org/16.0/16".into()));
    }

    #[test]
    fn once_more_after_it_was_removed() {
        let (b, mut h) = on(Pm::Apt);
        let one = |id: &str, key: &str| {
            format!("add-source apt id={id} name={} uri=https://example.org/deb suites=stable parts=main keytext={}", b64("F"), b64(key))
        };
        let key = "/etc/apt/keyrings/tux-crew-fine.asc";
        assert_eq!(h.act(&one("fine", "k")), Ok(()));
        assert_eq!(h.act("source apt remove fine.sources"), Ok(()));
        assert_eq!(b.pc.read(key).as_deref(), Some("k"));
        assert_eq!(h.act(&one("fine", "k")), Ok(()));
        assert_eq!(h.act("source apt remove fine.sources"), Ok(()));
        assert_eq!(h.act(&one("fine", "other")), Ok(()));
        assert_eq!(b.pc.read(key).as_deref(), Some("other"));
        // but not one that something else is checked with
        assert_eq!(h.act("source apt remove fine.sources"), Ok(()));
        b.pc.put("/etc/apt/sources.list", format!("deb [signed-by={key}] https://example.org/b x y\n"));
        b.said();
        assert_eq!(h.act(&one("fine", "third")), Err(ended::FAILED));
        assert!(b.said().ends_with(&format!("Nothing was set up: there is already a file {key}.\n")));
        assert_eq!(b.pc.read(key).as_deref(), Some("other"));
        // the same for dnf, and one that is there with this address is fine
        let (b, mut h) = on(Pm::Dnf);
        let with = |key: &str| dnf(&format!("keytext={}", b64(key)));
        assert_eq!(h.act(&with("k")), Ok(()));
        std::fs::remove_file(b.pc.path("/etc/yum.repos.d/fine.repo")).unwrap();
        assert_eq!(h.act(&with("other")), Ok(()));
        assert_eq!(b.pc.read("/etc/pki/rpm-gpg/RPM-GPG-KEY-fine-0").as_deref(), Some("other"));
        b.said();
        assert_eq!(h.act(&with("other")), Ok(()));
        let said = b.said();
        assert!(
            said.ends_with("There is a source of this name and with this address already.\nIt is set up.\n") && !said.contains("makecache"),
            "{said}"
        );
        // one that came with a package
        b.pc.put("/usr/share/dnf5/repos.d/x.repo", "[theirs]\nbaseurl=https://example.org/other\n");
        assert_eq!(h.act(&with("k").replace("id=fine", "id=theirs")), Err(ended::FAILED));
        assert!(b.said().ends_with("there is already a source of this name.\n"));
    }

    #[test]
    fn nothing_stays_of_one_that_does_not_work() {
        let (b, mut h) = on(Pm::Dnf);
        b.program("dnf", "echo no; exit 1");
        assert_eq!(h.act(&dnf(&format!("keytext={}", b64("k")))), Err(ended::FAILED));
        assert!(b.said().ends_with("no\nNothing was set up: the new source couldn't be read. The lines above say why.\n"));
        assert_eq!((b.pc.list("/etc/yum.repos.d").len(), b.pc.list("/etc/pki/rpm-gpg").len()), (0, 0));
        b.program("gpg", ":");
        assert_eq!(h.act(&dnf("key=https://example.org/key.asc")), Err(ended::FAILED));
        assert_eq!(b.said(), "Nothing was set up: what should be the key of this source isn't one.\n");
        b.program("curl", "exit 6");
        assert_eq!(h.act(&dnf("key=https://example.org/key.asc")), Err(ended::NOT_LOADED));
        assert!(b.pc.list("/etc/yum.repos.d").is_empty());
    }

    #[test]
    fn nothing_else_gets_into_the_file() {
        let (b, mut h) = on(Pm::Dnf);
        let key = "key=https://example.org/k";
        let fine = dnf(key);
        let name = b64("A fine one");
        for (what, other) in [
            ("https://example.org/$releasever", "http://example.org/$releasever"),
            ("https://example.org/$releasever", "https://me:word@example.org/$releasever"),
            ("https://example.org/$releasever", "https://example.org/a\"b"),
            ("https://example.org/$releasever", "https://example.org/a,http://example.org/b"),
            ("https://example.org/$releasever", "https://example.org/?token=word&a="),
            ("https://example.org/$releasever", "file:///home/x"),
            ("id=fine", "id=../fine"),
            ("id=fine", "id=main"),
            ("id=fine", "id=fine id=two"),
            ("id=fine", "id="),
            ("id=fine ", ""),
            ("baseurl=", "exec="),
            ("add-source dnf", "add-source pacman"),
            (key, ""),
            (key, "key=http://example.org/k"),
            (key, "keytext="),
            (key, "keytext=###"),
            (key, "key=https://example.org/k signed=no"),
            (key, "key=https://example.org/k suites=x"),
            (&name, &b64("a\n[other]\ngpgcheck=0")),
            (&name, ""),
        ] {
            assert_eq!(h.act(&fine.replace(what, other)), Err(WRONG), "{what} -> {other}");
        }
        assert_eq!(h.act(&fine.replace("add-source dnf", "add-source zypper")), Err(ended::MISSING));
        assert_eq!(h.act(&fine.replace("key=https", &format!("{key} {key} {key} {key} {key} key=https"))), Err(WRONG));
        assert!(b.pc.list("/etc/yum.repos.d").is_empty() && !b.said().contains("RAN"));
        let apt = format!("add-source apt id=a name={name} uri=https://example.org/ suites=x parts=main keytext={}", b64("k"));
        let (_b, mut h) = on(Pm::Apt);
        for (what, other) in
            [("suites=x", "suites=x\u{a0}y"), ("suites=x", "suites=-x"), ("parts=main", "parts="), ("id=a", "id=a:b"), ("uri=", "baseurl=")]
        {
            assert_eq!(h.act(&apt.replace(what, other)), Err(WRONG), "{what} -> {other}");
        }
    }
}
