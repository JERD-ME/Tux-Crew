// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Secure Boot and the drivers that are built on the PC: with which key one was signed, and where the systems keep these keys.

use std::path::{Path, PathBuf};

use crate::pc::{Pc, in_folder};
use crate::text::printable;

/// Actions of the admin helper: signs the driver, registers the key, and takes the request back.
pub const SIGN: &str = "sign-driver";
pub const REGISTER: &str = "register-key";
pub const FORGET: &str = "forget-key-request";

/// The public halves of the keys that sign drivers here, as files or as folders with such files. Only root can write there.
const PLACES: [&str; 6] = [
    "/etc/pki/akmods/certs",     // akmods
    "/var/lib/dkms/mok.pub",     // DKMS
    "/var/lib/shim-signed/mok",  // DKMS on Ubuntu
    "/usr/share/nvidia-pubkeys", // openSUSE
    "/var/lib/nvidia-pubkeys",   // openSUSE
    "/etc/pki/elrepo",           // drivers from ELRepo
];

/// The password for the blue screen: that takes letters as on an American keyboard, so only simple ones are safe.
pub const SHORTEST: usize = 8;
pub const LONGEST: usize = 16;

pub fn is_fine_password(typed: &str) -> bool {
    (SHORTEST..=LONGEST).contains(&typed.len()) && typed.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Where DKMS was told to keep its key. The files are read by a shell, so a name that is put together from others can't be known here.
fn set_for_dkms(pc: &Pc) -> Vec<String> {
    let mut files = vec![pc.path("/etc/dkms/framework.conf")];
    files.extend(in_folder(&pc.path("/etc/dkms/framework.conf.d")).into_iter().filter(|file| file.extension().is_some_and(|end| end == "conf")));
    let of = |file: &PathBuf| {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let place = text.lines().rev().find_map(|line| line.trim().strip_prefix("mok_certificate="))?.trim_matches(['"', '\'']).to_string();
        (place.starts_with('/') && !place.contains(['$', '`', '"', '\'', ' '])).then_some(place)
    };
    files.iter().filter_map(of).collect()
}

/// The places with keys that a package brought or made. This PC doesn't keep their private half.
const OF_PACKAGES: [&str; 3] = ["/usr/share/nvidia-pubkeys", "/var/lib/nvidia-pubkeys", "/etc/pki/elrepo"];

/// Is the key of this number one of a package? The files of akmods can only be seen by root, so one that isn't found is this PC's own.
pub fn is_of_package(pc: &Pc, serial: &str) -> bool {
    key(pc, serial).is_some_and(|file| OF_PACKAGES.iter().any(|place| file.starts_with(pc.path(place))))
}

/// The files with public keys. Root sees all of them, others only some.
pub fn keys(pc: &Pc) -> Vec<PathBuf> {
    let is_key = |file: &PathBuf| file.extension().is_some_and(|end| end == "der" || end == "pub" || end == "cer" || end == "crt");
    let mut all = vec![];
    for place in PLACES.map(String::from).into_iter().chain(set_for_dkms(pc)) {
        let place = pc.path(place);
        if place.is_dir() {
            // public_key.der of akmods is a link to another one there
            all.extend(in_folder(&place).into_iter().filter(|file| is_key(file) && !file.is_symlink() && file.is_file()));
        } else if place.is_file() {
            all.push(place);
        }
    }
    all
}

/// The key with this serial number.
pub fn key(pc: &Pc, serial: &str) -> Option<PathBuf> {
    keys(pc).into_iter().find(|file| self::serial(file).as_deref() == Some(serial))
}

pub fn serial(file: &Path) -> Option<String> {
    let size = file.metadata().ok()?.len();
    if size > 64 << 10 {
        return None;
    }
    serial_in(&std::fs::read(file).ok()?)
}

/// The content of the first part of the data, if it is of this kind, and what comes after it. That is how DER is written.
fn part(data: &[u8], kind: u8) -> Option<(&[u8], &[u8])> {
    let (&[first, size], rest) = data.split_first_chunk::<2>()?;
    if first != kind {
        return None;
    }
    let (size, rest) = if size < 0x80 {
        (usize::from(size), rest)
    } else {
        let (digits, rest) = rest.split_at_checked(usize::from(size & 0x7f)).filter(|(digits, _)| (1..=4).contains(&digits.len()))?;
        (digits.iter().fold(0, |all, digit| all << 8 | usize::from(*digit)), rest)
    };
    rest.split_at_checked(size)
}

/// The serial number of a certificate, as in `plain`.
fn serial_in(data: &[u8]) -> Option<String> {
    let (whole, _) = part(data, 0x30)?;
    let (inside, _) = part(whole, 0x30)?;
    let after_version = part(inside, 0xa0).map_or(inside, |(_, rest)| rest);
    let (number, _) = part(after_version, 0x02)?;
    plain(&number.iter().map(|b| format!("{b:02x}")).collect::<String>())
}

/// "0A:A7:BF" or "0aa7bf" as "AA7BF", so that numbers from different programs can be compared. None: it isn't one.
pub fn plain(number: &str) -> Option<String> {
    let digits: String = number.chars().filter(|c| *c != ':').collect::<String>().trim_start_matches('0').to_uppercase();
    (!digits.is_empty() && digits.len() <= 80 && digits.bytes().all(|b| b.is_ascii_hexdigit())).then_some(digits)
}

/// The serial numbers and names of the certificates in what mokutil prints.
pub fn certificates(text: &str) -> Vec<(String, String)> {
    let mut all = vec![];
    let mut lines = text.lines().map(str::trim);
    while let Some(line) = lines.next() {
        if let Some(rest) = line.strip_prefix("Serial Number:") {
            // short ones as "1234 (0x4d2)", long ones in a line of their own as "0a:a7:bf"
            let number = match rest.split_once("(0x") {
                Some((_, number)) => number.trim_end_matches(')'),
                None if rest.trim().is_empty() => lines.next().unwrap_or_default(),
                None => rest.trim(),
            };
            all.extend(plain(number).map(|number| (number, String::new())));
        } else if let Some(name) = line.strip_prefix("Subject:")
            && let Some(last) = all.last_mut()
        {
            let common = name.split(',').find_map(|one| one.trim().strip_prefix("CN")).map(|name| name.trim_start_matches([' ', '=']));
            last.1 = printable(common.unwrap_or(name).trim(), 100);
        }
    }
    all
}

/// Made-up keys for the tests of all parts of the app.
#[doc(hidden)]
pub mod samples {
    /// A certificate as mokutil prints it.
    pub fn certificate(number: &str, name: &str) -> String {
        let number = number.to_lowercase();
        format!(
            "[key 1]\nSHA1 Fingerprint: 54:f4\nCertificate:\n    Data:\n        Version: 3 (0x2)\n        Serial Number:\n            {number}\n        Issuer: O=box, CN=other\n        Subject: O=box, L=None, CN={name}\n"
        )
    }

    /// The beginning of a certificate with this serial number, which is all that is read here.
    pub fn key(number: &[u8]) -> Vec<u8> {
        let mut inside = vec![0xa0, 3, 2, 1, 2, 2, number.len() as u8];
        inside.extend(number);
        inside.extend([0x30, 0x82, 1, 0]);
        inside.extend([0; 256]);
        let long = |inside: Vec<u8>| [&[0x30, 0x82, (inside.len() >> 8) as u8, inside.len() as u8][..], &inside].concat();
        long(long(inside))
    }
}

/// Debian calls it nvidia-current. Its helpers and the kernel's own small NVIDIA modules don't count.
pub fn is_nvidia_module(file: &str) -> bool {
    let name = file.rsplit('/').next().and_then(|base| base.split_once(".ko")).map_or("", |(name, _)| name);
    let main = name == "nvidia" || ["nvidia-current", "nvidia-legacy", "nvidia-tesla"].iter().any(|start| name.starts_with(start));
    main && !["-drm", "-modeset", "-uvm", "-peermem"].iter().any(|end| name.ends_with(end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_number_of_a_key() {
        let number = [0x0a, 0xa7, 0xbf, 0x39];
        assert_eq!(serial_in(&samples::key(&number)).as_deref(), Some("AA7BF39"));
        assert_eq!(serial_in(&samples::key(&[0, 0xff, 1])).as_deref(), Some("FF01")); // a zero in front says that it isn't negative
        assert_eq!((plain("0A:A7:BF:39").as_deref(), plain("00"), plain("xy"), plain("")), (Some("AA7BF39"), None, None, None));
        for cut in [0, 1, 3, 5, 9, 14] {
            assert_eq!(serial_in(&samples::key(&number)[..cut]), None);
        }
        for other in [&b"-----BEGIN CERTIFICATE-----"[..], &[0x30, 0x84, 255, 255, 255, 255, 0x30], &[0x30, 0xff, 1]] {
            assert_eq!(serial_in(other), None);
        }
    }

    #[test]
    fn finds_it_among_the_keys_of_the_system() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        pc.put("/etc/pki/akmods/certs/box_1.der", samples::key(&[1, 2]));
        std::os::unix::fs::symlink("box_1.der", pc.path("/etc/pki/akmods/certs/public_key.der")).unwrap();
        pc.put("/var/lib/dkms/mok.pub", samples::key(&[3, 4]));
        pc.put("/var/lib/shim-signed/mok/MOK.priv", "secret");
        assert_eq!(keys(&pc).len(), 2);
        assert_eq!(key(&pc, "102"), Some(pc.path("/etc/pki/akmods/certs/box_1.der")));
        assert_eq!((key(&pc, "304"), key(&pc, "5")), (Some(pc.path("/var/lib/dkms/mok.pub")), None));
        pc.put("/etc/pki/elrepo/SECURE-BOOT-KEY-elrepo.org.der", samples::key(&[5, 6]));
        assert_eq!(["506", "102", "7"].map(|serial| is_of_package(&pc, serial)), [true, false, false]);
    }

    #[test]
    fn passwords_that_can_be_typed_at_the_start() {
        assert!(is_fine_password("green2lion") && is_fine_password("12345678"));
        for not in ["short", "Green2lion", "grün2löwe", "with space", "a-very-good-one", "abcdefghijklmnopq", ""] {
            assert!(!is_fine_password(not), "{not}");
        }
    }
}
