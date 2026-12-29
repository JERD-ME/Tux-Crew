// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Setting up a source of software that belongs to other people. The key with which they sign is checked first, against one that the distribution
//! itself hands out or against its fingerprint, which is known here.

use crew_base::ended;
use crew_base::installs::{Collection, PACKMAN};
use crew_base::system::{self, Pm};

use crate::carried;
use crate::helper::{Helper, Step, WRONG};
use crate::own::Own;
use crate::run::How;
use crate::sources::{DNF, DNF_FOLDERS, REMOVED, ROOM, done, holding, keep_copy};
use crate::updates::zypper_worked;

const PACKMAN_PLACE: &str = "https://ftp.gwdg.de/pub/linux/misc/packman/suse";
const PACKMAN_KEY: &str = "F8875B880D518B6B8C530D1345A1D0671ABD1AFB";
/// Seconds for a key.
const ONLINE: f64 = 90.0;

/// add-source <rpmfusion-free|rpmfusion-nonfree|packman>, or one that another PC had, see `carried`.
pub fn add_source(h: &mut Helper, words: &[&str]) -> Step {
    h.alone()?;
    let [word] = *words else { return carried::add(h, words) };
    match Collection::of(word) {
        Some(Collection::Packman) => packman(h),
        Some(fusion) => rpm_fusion(h, fusion.word()),
        None => h.end(WRONG, "Refused: that isn't a source."),
    }
}

/// name: "rpmfusion-free".
fn rpm_fusion(h: &Helper, name: &str) -> Step {
    let release = system::os_release(&h.pc);
    let version = release.get("VERSION_ID").filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()));
    let (Pm::Dnf, Some("fedora"), Some(version)) = (h.pm, release.get("ID").map(String::as_str), version) else { return h.unsupported() };
    // Fedora's own package with the keys of others. So nobody on the way can hand out another one
    h.step(&["dnf", "-y", "install", "distribution-gpg-keys"])?;
    let key = format!("/usr/share/distribution-gpg-keys/rpmfusion/RPM-GPG-KEY-{name}-fedora-{version}");
    if !h.pc.path(&key).is_file() {
        return h.end(ended::FAILED, format!("Nothing was set up: Fedora has no key of RPM Fusion for version {version} yet."));
    }
    let keys = Keys::now(h);
    h.step(&["rpm", "--import", &key])?;
    let folder = name.trim_start_matches("rpmfusion-");
    let package = format!("https://mirrors.rpmfusion.org/{folder}/fedora/{name}-release-{version}.noarch.rpm");
    // dnf doesn't look at the signature of such a file by itself
    let set_up = |how: &str| h.step(&["dnf", "-y", "--setopt=localpkg_gpgcheck=1", how, &package]);
    if set_up("install").is_err() {
        keys.undo(h);
        return Err(ended::FAILED);
    }
    if !is_there(h, name) {
        // the package was here before, but somebody took its source out of the file. rpm only writes that anew when there is no such file
        let sources = done(h, Own::found(&h.pc, DNF))?;
        let file = format!("{name}.repo");
        let old = if sources.is_file(&file) { Some((keep_copy(h, REMOVED, DNF, &file)?, done(h, sources.bytes(&file))?)) } else { None };
        if old.is_some() {
            done(h, sources.remove(&file))?;
        }
        let again = set_up("reinstall");
        if let Some((mode, text)) = old.filter(|_| !sources.has(&file)) {
            done(h, sources.put(&file, mode, text))?;
        }
        if again.is_err() || !is_there(h, name) {
            return h.end(
                ended::FAILED,
                format!("Nothing was set up: the package {name}-release is here, but its source {name} couldn't be brought back."),
            );
        }
    }
    h.say("It is set up.");
    Ok(())
}

/// Is there a source of this name for dnf, turned on or off?
pub fn is_there(h: &Helper, name: &str) -> bool {
    DNF_FOLDERS.iter().any(|folder| Own::open(&h.pc, folder).is_ok_and(|folder| !holding(&folder, name).is_empty()))
}

/// The keys that rpm trusts, so that a new one can go again when nothing was set up with it.
pub struct Keys(Option<Vec<String>>);

impl Keys {
    pub fn now(h: &Helper) -> Keys {
        let said = h.ask(&["rpm", "-q", "gpg-pubkey"]);
        let all: Vec<String> = said.lines().into_iter().filter(|line| line.starts_with("gpg-pubkey-")).collect();
        // it ends with an error when there is none
        Keys((said.worked() && !all.is_empty() || said.text().contains("is not installed")).then_some(all))
    }

    /// Only what has come since. Nothing, if that isn't known.
    pub fn undo(&self, h: &Helper) {
        let (Some(before), Some(now)) = (&self.0, Keys::now(h).0) else { return };
        for key in now.iter().filter(|key| !before.contains(key)) {
            h.run(&["rpm", "-e", key]);
        }
    }
}

/// The fingerprints of the keys in an answer of gpg.
fn prints(text: &str) -> Vec<&str> {
    let mut found = vec![];
    let mut of_key = false; // and not of a part of it
    for line in text.lines() {
        let mut row = line.split(':');
        match row.next() {
            Some("pub") => of_key = true,
            Some("fpr") if of_key => {
                found.extend(row.nth(8));
                of_key = false;
            }
            Some("sub") => of_key = false,
            _ => {}
        }
    }
    found
}

fn packman(h: &Helper) -> Step {
    let release = system::os_release(&h.pc);
    // zypper itself puts the version in, so that the source moves along with a new one
    let (written, now) = match (h.pm, release.get("ID").map(String::as_str), release.get("VERSION_ID")) {
        (Pm::Zypper, Some("opensuse-tumbleweed"), _) => ("openSUSE_Tumbleweed".to_string(), "openSUSE_Tumbleweed".to_string()),
        (Pm::Zypper, Some("opensuse-slowroll"), _) => ("openSUSE_Slowroll".to_string(), "openSUSE_Slowroll".to_string()),
        (Pm::Zypper, Some("opensuse-leap"), Some(v)) if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit() || b == b'.') => {
            ("openSUSE_Leap_$releasever".to_string(), format!("openSUSE_Leap_{v}"))
        }
        _ => return h.unsupported(),
    };
    if !h.have("curl") || !h.have("gpg") {
        return h.end(ended::FAILED, "Nothing was set up: this needs the programs curl and gpg.");
    }
    let folder = done(h, Own::made(&h.pc, ROOM).and_then(|room| room.made_folder("new-source")))?;
    let clean = || folder.names().iter().for_each(|name| drop(folder.remove(name)));
    clean();
    let keys = Keys::now(h);
    let set_up = import(h, &folder, &format!("{PACKMAN_PLACE}/{now}/Essentials/repodata/repomd.xml.key"), PACKMAN_KEY);
    clean();
    let place = format!("{PACKMAN_PLACE}/{written}/Essentials/");
    let add = ["zypper", "--non-interactive", "addrepo", "--refresh", "--priority", "90", "--name", "Packman (Essentials)", &place, PACKMAN];
    if let Err(code) = set_up.and_then(|()| h.step(&add)) {
        keys.undo(h);
        return Err(code);
    }
    let code = h.run_code(&["zypper", "--non-interactive", "refresh", PACKMAN]);
    if !zypper_worked(code) {
        h.run(&["zypper", "--non-interactive", "removerepo", PACKMAN]);
        keys.undo(h);
        return h.end(ended::FAILED, "Nothing was set up: the new source couldn't be read. The lines above say why.");
    }
    h.say("It is set up.");
    Ok(())
}

/// Loads a key into a folder that only root can write to.
pub fn fetch(h: &Helper, folder: &Own, name: &str, address: &str) -> Step {
    let how = How { limit: ONLINE, ..How::default() };
    let file = h.pc.path(folder.path.join(name));
    let said = h.ask_how(&["curl", "-fsSL", "--proto", "=https", "--max-filesize", "200000", "-o", &file.to_string_lossy(), address], how);
    if said.worked() {
        return Ok(());
    }
    h.out.lines(String::from_utf8_lossy(&said.errors).lines());
    h.end(ended::NOT_LOADED, "Nothing was set up: the key of this source couldn't be loaded.")
}

/// The fingerprints of the keys in a file. Afterwards nothing else is in it: rpm also takes a key that gpg passes over, such as one behind a blank,
/// and nobody would have looked at that one. So the file is written anew with what gpg has seen.
pub fn fingerprints(h: &Helper, folder: &Own, name: &str) -> Result<Vec<String>, i32> {
    let (file, home) = (h.pc.path(folder.path.join(name)), h.pc.path(&folder.path));
    let (file, home) = (file.to_string_lossy(), home.to_string_lossy());
    let gpg = |more: &[&str]| {
        let usual = ["gpg", "--batch", "--no-options", "--no-keyring", "--no-autostart", "--trust-model", "always", "--homedir", &home];
        h.ask(&[&usual[..], more].concat())
    };
    let seen = gpg(&["--armor", "--import-options", "import-export", "--import", &file]).out;
    done(h, folder.remove(name).and_then(|()| folder.put(name, 0o600, seen)))?;
    Ok(prints(&gpg(&["--with-colons", "--show-keys", &file]).text()).into_iter().map(String::from).collect())
}

/// Loads a key, looks whether it is the right one, and has rpm trust it.
fn import(h: &Helper, folder: &Own, address: &str, fingerprint: &str) -> Step {
    fetch(h, folder, "key", address)?;
    if fingerprints(h, folder, "key")? != [fingerprint] {
        return h.end(ended::FAILED, "Nothing was set up: the key of this source isn't the one that it should be.");
    }
    h.step(&["rpm", "--import", &h.pc.path(folder.path.join("key")).to_string_lossy()])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    fn on(pm: Pm, release: &str) -> (Bench, Helper) {
        let b = Bench::new();
        b.pc.put("/etc/os-release", release);
        b.pc.put("/var/lib/rpm/x", "");
        b.tells(&["dnf", "rpm", "zypper"]);
        let mut h = b.helper();
        h.pm = pm;
        (b, h)
    }

    #[test]
    fn only_known_ones() {
        let (b, mut h) = on(Pm::Dnf, "ID=fedora\nVERSION_ID=45\n");
        for bad in ["", " rpmfusion", " packman x", " https://example.org"] {
            assert_eq!((h.act(&format!("add-source{bad}")), b.said()), (Err(WRONG), "Refused: that isn't a source.\n".into()), "{bad}");
        }
        assert_eq!(h.act("add-source packman"), Err(ended::MISSING));
        for other in ["ID=rocky\nVERSION_ID=9.9\n", "ID=fedora\nVERSION_ID=../x\n", "ID=fedora\n"] {
            let (_b, mut h) = on(Pm::Dnf, other);
            assert_eq!(h.act("add-source rpmfusion-free"), Err(ended::MISSING), "{other}");
        }
    }

    #[test]
    fn rpm_fusion_only_with_the_key_that_fedora_hands_out() {
        let (b, mut h) = on(Pm::Dnf, "ID=fedora\nVERSION_ID=45\n");
        assert_eq!(h.act("add-source rpmfusion-free"), Err(ended::FAILED));
        assert_eq!(b.said(), "RAN dnf -y install distribution-gpg-keys\nNothing was set up: Fedora has no key of RPM Fusion for version 45 yet.\n");
        let key = "/usr/share/distribution-gpg-keys/rpmfusion/RPM-GPG-KEY-rpmfusion-nonfree-fedora-45";
        b.pc.put(key, "a key");
        b.pc.put("/usr/share/dnf5/repos.d/rpmfusion-nonfree.repo", "[rpmfusion-nonfree]\nenabled=1\n");
        assert_eq!(h.act("add-source rpmfusion-nonfree"), Ok(()));
        let said = b.said();
        assert!(said.contains(&format!("RAN rpm --import {key}\nRAN dnf -y --setopt=localpkg_gpgcheck=1 install https://mirrors.rpmfusion.org/nonfree/fedora/rpmfusion-nonfree-release-45.noarch.rpm\n")), "{said}");
        b.program("rpm", "exit 1");
        assert_eq!(h.act("add-source rpmfusion-nonfree"), Err(ended::FAILED));
        assert!(!b.said().contains("release-45"));
    }

    /// An rpm that keeps its keys in a file.
    fn rpm_with_keys(b: &Bench) {
        b.pc.put("/keys", "gpg-pubkey-old-1\n");
        let keys = b.pc.path("/keys").display().to_string();
        b.program(
            "rpm",
            &format!("case \"$*\" in -q*) /usr/bin/cat {keys} ;; --import*) echo gpg-pubkey-new-1 >> {keys} ;; -e*) echo \"RAN rpm $*\" ;; esac"),
        );
    }

    #[test]
    fn rpm_fusion_again_after_it_was_removed() {
        let (b, mut h) = on(Pm::Dnf, "ID=fedora\nVERSION_ID=45\n");
        b.pc.put("/usr/share/distribution-gpg-keys/rpmfusion/RPM-GPG-KEY-rpmfusion-free-fedora-45", "a key");
        let (file, whole) = ("/etc/yum.repos.d/rpmfusion-free.repo", "[rpmfusion-free]\nenabled=1\n[rpmfusion-free-source]\nenabled=0\n");
        let left = "[rpmfusion-free-source]\nenabled=0\n";
        b.pc.put(file, left);
        let there = b.pc.path(file).display().to_string();
        let script =
            format!("echo \"RAN dnf $*\"; case \"$*\" in *reinstall*) [ -e {there} ] || printf '{}' > {there} ;; esac", whole.replace('\n', "\\n"));
        b.program("dnf", &script);
        assert_eq!(h.act("add-source rpmfusion-free"), Ok(()));
        let said = b.said();
        assert!(said.contains("gpgcheck=1 install https://") && said.contains("gpgcheck=1 reinstall https://"), "{said}");
        assert_eq!(b.pc.read(file).as_deref(), Some(whole));
        assert_eq!(b.pc.read("/var/lib/tux-crew/removed-sources/rpmfusion-free.repo").as_deref(), Some(left));
        // what is there stays when that doesn't work
        b.pc.put(file, left);
        b.program("dnf", "case \"$*\" in *reinstall*) exit 1 ;; esac");
        assert_eq!(h.act("add-source rpmfusion-free"), Err(ended::FAILED));
        assert!(b.said().ends_with("the package rpmfusion-free-release is here, but its source rpmfusion-free couldn't be brought back.\n"));
        assert_eq!(b.pc.read(file).as_deref(), Some(left));
    }

    #[test]
    fn a_new_key_goes_again_with_what_failed() {
        let (b, mut h) = on(Pm::Dnf, "ID=fedora\nVERSION_ID=45\n");
        b.pc.put("/usr/share/distribution-gpg-keys/rpmfusion/RPM-GPG-KEY-rpmfusion-free-fedora-45", "a key");
        rpm_with_keys(&b);
        b.program("dnf", "case \"$*\" in *https:*) echo no; exit 1 ;; esac");
        assert_eq!(h.act("add-source rpmfusion-free"), Err(ended::FAILED));
        assert_eq!(b.said(), "no\nRAN rpm -e gpg-pubkey-new-1\n");
        // without an answer, no key counts as new
        b.program("rpm", "echo \"RAN rpm $*\"; exit 1");
        assert!(Keys::now(&h).0.is_none());
        b.program("rpm", "echo 'package gpg-pubkey is not installed'; exit 1");
        assert_eq!(Keys::now(&h).0, Some(vec![]));
    }

    const RIGHT: &str = "pub:-:4096:1:45A1D0671ABD1AFB:1158608696:1806487733::-:::scSC::::::23::0:\nfpr:::::::::F8875B880D518B6B8C530D1345A1D0671ABD1AFB:\nuid:-::::1::E0::PackMan::::::::::0:\n";

    #[test]
    fn packman_only_with_the_right_key() {
        let (b, mut h) = on(Pm::Zypper, "ID=\"opensuse-leap\"\nVERSION_ID=\"16.0\"\n");
        assert_eq!(
            (h.act("add-source packman"), b.said()),
            (Err(ended::FAILED), "Nothing was set up: this needs the programs curl and gpg.\n".into())
        );
        b.program("curl", "echo \"$*\" > \"$7\"");
        let sub = "sub:-:4096:1:1:1:::::e::::::23:\nfpr:::::::::ABCD:\n";
        gpg(&b, &format!("{RIGHT}{sub}"));
        assert_eq!(h.act("add-source packman"), Ok(()));
        let said = b.said();
        assert!(said.starts_with("RAN rpm --import "), "{said}");
        assert!(
            said.contains("/suse/openSUSE_Leap_$releasever/Essentials/ packman\nRAN zypper --non-interactive refresh packman\nIt is set up.\n"),
            "{said}"
        );
        // nothing is left of the key
        assert!(b.pc.list("/var/lib/tux-crew/new-source").is_empty());
        for bad in [RIGHT.replace("F8875B", "A8875B"), format!("{RIGHT}{RIGHT}"), sub.into(), String::new()] {
            gpg(&b, &bad);
            assert_eq!(h.act("add-source packman"), Err(ended::FAILED));
            assert_eq!(b.said(), "Nothing was set up: the key of this source isn't the one that it should be.\n");
        }
        b.program("curl", "echo 'curl: (6) no such host' >&2; exit 6");
        assert_eq!(h.act("add-source packman"), Err(ended::NOT_LOADED));
        assert_eq!(b.said(), "curl: (6) no such host\nNothing was set up: the key of this source couldn't be loaded.\n");
    }

    /// A gpg that lists `prints`, and that takes only the lines with "seen" out of a file.
    fn gpg(b: &Bench, prints: &str) {
        b.program(
            "gpg",
            &format!("for f; do :; done; case \"$*\" in *import-export*) /usr/bin/grep seen \"$f\" ;; *) printf '%s' '{prints}' ;; esac"),
        );
    }

    /// rpm finds a key where gpg passes over it.
    #[test]
    fn a_key_that_gpg_does_not_see() {
        let (b, mut h) = on(Pm::Zypper, "ID=\"opensuse-tumbleweed\"\n");
        b.program("curl", "printf 'the seen one\\n -----BEGIN another\\n' > \"$7\"");
        gpg(&b, RIGHT);
        b.program("rpm", "case \"$*\" in --import*) echo \"KEYS $(/usr/bin/cat \"$2\")\" ;; esac");
        assert_eq!(h.act("add-source packman"), Ok(()));
        let said = b.said();
        assert!(said.contains("KEYS the seen one\n") && !said.contains("another"), "{said}");
    }

    #[test]
    fn a_key_goes_again_when_the_source_cannot_be_added() {
        let (b, mut h) = on(Pm::Zypper, "ID=\"opensuse-tumbleweed\"\n");
        b.program("curl", "echo seen > \"$7\"");
        gpg(&b, RIGHT);
        rpm_with_keys(&b);
        b.program("zypper", "echo 'System management is locked'; exit 7");
        assert_eq!(h.act("add-source packman"), Err(ended::FAILED));
        assert!(b.said().ends_with("System management is locked\nRAN rpm -e gpg-pubkey-new-1\n"));
    }

    #[test]
    fn a_source_that_cannot_be_read_goes_again() {
        let (b, mut h) = on(Pm::Zypper, "ID=\"opensuse-tumbleweed\"\nVERSION_ID=\"20261225\"\n");
        b.program("curl", ": > \"$7\"");
        gpg(&b, RIGHT);
        b.program("zypper", "echo \"RAN $*\"; [ \"$2\" != refresh ]");
        assert_eq!(h.act("add-source packman"), Err(ended::FAILED));
        let said = b.said();
        assert!(said.contains("openSUSE_Tumbleweed/Essentials/ packman\n") && said.contains("RAN --non-interactive removerepo packman\n"), "{said}");
    }
}
