// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the tests for every distribution share: an ordinary user, and what the system's own tools say.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::chown;
use std::path::Path;

use crew::system::Pm;

use crate::bench::{Bench, put};

/// The made-up user. Some images have a user 1000 already.
pub const USER: &str = "alex";
pub const UID: u32 = 1234;

/// An account with a home folder. Without `useradd`, as in some small images, it is written by hand.
pub fn account(name: &str, uid: u32) {
    let taken = |file: &str, id: String| fs::read_to_string(file).unwrap_or_default().lines().any(|l| l.split(':').nth(2) == Some(&id));
    if taken("/etc/passwd", uid.to_string()) {
        return;
    }
    let add = |file: &str, line: String| {
        let text = fs::read_to_string(file).unwrap_or_default();
        fs::write(file, format!("{}\n{line}\n", text.trim_end())).unwrap_or_else(|e| panic!("{file}: {e}"));
    };
    add("/etc/group", format!("{name}:x:{uid}:"));
    add("/etc/passwd", format!("{name}:x:{uid}:{uid}:{name}:/home/{name}:/bin/bash"));
    add("/etc/shadow", format!("{name}:!:20000:0:99999:7:::"));
    fs::create_dir_all(format!("/home/{name}")).expect("a home folder");
    chown(format!("/home/{name}"), Some(uid), Some(uid)).expect("a home folder");
}

/// A file of this user, with the folders above it.
pub fn own_file(uid: u32, path: &str, text: impl AsRef<[u8]>) {
    let path = Path::new(path);
    let new: Vec<_> = path.ancestors().skip(1).take_while(|folder| !folder.exists()).collect();
    fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
    put(path, text, 0o644);
    for made in new.into_iter().chain([path]) {
        chown(made, Some(uid), Some(uid)).expect("its owner");
    }
}

/// The names of all installed packages.
pub fn installed(b: &Bench, pm: Pm) -> BTreeSet<String> {
    let said = match pm {
        Pm::Dnf | Pm::Zypper => b.sh(&["rpm", "-qa", "--qf", "%{NAME}\\n"]),
        Pm::Apt => b.sh(&["sh", "-c", "dpkg-query -W -f '${db:Status-Status} ${Package}\\n' | sed -n 's/^installed //p'"]),
        Pm::Pacman => b.sh(&["pacman", "-Qq"]),
        Pm::None => String::new(),
    };
    said.lines().filter(|name| *name != "gpg-pubkey").map(String::from).collect()
}
