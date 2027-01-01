// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The admin helper with the real package manager of a distribution: what only reads, what may be uninstalled, and the never-touch list.
//! Word: a package with nothing that needs it, for really uninstalling, and what goes with it.

use std::path::Path;

use crew::keep;
use crew::system::System;

use crate::bench::Bench;
use crate::distro::installed;

/// None of these may go, whatever they are called here.
const VITAL: [&str; 16] = [
    "bash",
    "systemd",
    "sudo",
    "glibc",
    "libc6",
    "libc-bin",
    "dnf",
    "dnf5",
    "apt",
    "dpkg",
    "pacman",
    "zypper",
    "rpm",
    "coreutils",
    "util-linux",
    "openSUSE-release",
];

pub fn run(b: &mut Bench) {
    let pm = System::detect(&b.pc).pm;
    let there = installed(b, pm);
    for (action, wanted) in [
        ("ping", &[0][..]),
        ("hardware", &[0]),
        ("energy", &[0, 3]),
        ("network-use", &[0]),
        ("smart", &[0, 1, 3, 5]),
        ("who", &[0]),
        ("preview-kernels", &[0, 3]),
        ("preview-unneeded", &[0, 1, 3]), // 1: dnf 4 wants to load its lists first
        ("restore-sizes", &[0, 3]),
        ("nonsense", &[2]),
        ("", &[2]),
        ("ping more", &[2]),
        ("scheduled 1000", &[2]),
    ] {
        let said = b.ask(action);
        b.expect(&format!("{action:?} ends with one of {wanted:?}"), wanted.contains(&said.0), &said);
    }

    for name in VITAL.iter().filter(|name| there.contains(**name)) {
        let said = b.ask(&format!("preview-uninstall {name}"));
        let text = said.1.join(" ");
        b.expect(&format!("{name} can't be uninstalled"), said.0 == 1 && (text.contains("Refused") || text.contains("can't be uninstalled")), &said);
        let said = b.ask(&format!("uninstall {name}"));
        b.expect("and not without a list", said.0 == 4, &said);
    }
    for name in ["$(touch /opt/ran)", "-y", "--root=/x", "../x", "bash;touch${IFS}/opt/ran", "a b", "*", "\u{1b}[31mbash", ""] {
        let said = b.ask(&format!("preview-uninstall {name}"));
        b.expect(&format!("no name of a package: {name:?}"), said.0 == 2 || said.0 == 1 && said.1.join(" ").contains("Refused"), &said);
    }
    b.expect("none of them ran", !Path::new("/opt/ran").exists(), "");

    let some = ["vim", "nano", "less", "perl", "gnupg", "man", "diff", "curl", "wget", "xz", "lz4", "dejavu"];
    let some: Vec<&String> =
        there.iter().filter(|name| some.iter().any(|word| name.contains(word)) && !VITAL.contains(&&name[..])).take(14).collect();
    let mut can = 0;
    for name in some {
        let said = b.ask(&format!("preview-uninstall {name}"));
        let text = said.1.join(" ");
        can += usize::from(said.0 == 0);
        let fine = if said.0 == 0 {
            said.1.iter().any(|l| l.trim_start().starts_with(&name[..]))
        } else {
            text.contains("Refused") || text.contains("can't be uninstalled")
        };
        b.expect(&format!("{name}: {}", if said.0 == 0 { "its own list names it" } else { "says why not" }), fine, &said);
    }
    println!("{can} of them could go");

    let words = b.words.clone();
    let Some((name, with_it)) = words.split_first().filter(|(name, _)| there.contains(*name)) else { return };
    let files = match pm {
        crew::system::Pm::Apt => b.sh(&["dpkg", "-L", name]),
        crew::system::Pm::Pacman => b.sh(&["pacman", "-Qlq", name]),
        _ => b.sh(&["rpm", "-ql", name]),
    };
    let file = files.lines().find(|path| Path::new(path).is_file()).unwrap_or_default().to_string();
    keep::save(&b.pc, &[keep::folder(Path::new(&file).parent().expect("a folder"))]).expect("the never-touch list");
    let said = b.ask(&format!("preview-uninstall {name}"));
    b.expect(&format!("{name} has something in a folder on the never-touch list, so it stays"), said.0 == 14, &said);
    keep::save(&b.pc, &[]).expect("the never-touch list");

    let said = b.ask(&format!("preview-uninstall {name}"));
    b.expect(&format!("{name} can go"), said.0 == 0 && with_it.iter().all(|w| said.1.iter().any(|l| l.contains(w))), &said);
    let said = b.ask("uninstall bash");
    b.expect("another one than the list was for", said.0 == 4, &said);
    let said = b.ask(&format!("uninstall {name}"));
    let now = installed(b, pm);
    let gone: Vec<_> = there.difference(&now).collect();
    let mut wanted: Vec<_> = words.iter().collect();
    wanted.sort();
    b.expect("it is gone, with what came with it, and nothing else", said.0 == 0 && gone == wanted, (&said, &gone));
}
