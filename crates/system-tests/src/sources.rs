// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Software sources with the real package manager: what the page offers for each one, and removing one of somebody else and one of the distribution.

use std::fs;
use std::path::Path;

use crew::sources::{self, Source, Tool};
use crew::system::{Pm, System};

use crate::bench::{Bench, put};

const KEPT: &str = "/var/lib/tux-crew/removed-sources";

/// What the package manager itself says about its sources, the ones that are off included.
fn known(b: &Bench, pm: Pm) -> String {
    match pm {
        Pm::Dnf => b.sh(&["dnf", "-q", "repolist", "--all"]),
        Pm::Zypper => b.sh(&["zypper", "--non-interactive", "--no-refresh", "repos", "--uri"]),
        Pm::Pacman => b.sh(&["pacman-conf", "--repo-list"]),
        _ => b.sh(&["apt-get", "update", "--print-uris"]),
    }
}

fn read(b: &Bench, pm: Pm) -> Vec<Source> {
    let mut found = sources::read(&b.pc, pm);
    found.sort_by(|a, z| (&a.id, &a.address).cmp(&(&z.id, &z.address)));
    found
}

pub fn run(b: &mut Bench) {
    if b.pc.which("flatpak").is_some() {
        flatpak(b);
    }
    let pm = System::detect(&b.pc).pm;
    let two = |head: &str| format!("# of somebody else\n[tux-one]\n{head}://one.example/\n\n[tux-two]\n{head}://two.example/\n");
    let (file, names, text) = match pm {
        Pm::Dnf => ("/etc/yum.repos.d/tux.repo", ["tux-one", "tux-two"], two("enabled=0\ngpgcheck=0\nname=Tux\nbaseurl=https")),
        Pm::Zypper => ("/etc/zypp/repos.d/tux.repo", ["tux-one", "tux-two"], two("enabled=0\ntype=rpm-md\nname=Tux\nbaseurl=https")),
        Pm::Pacman => ("/etc/pacman.conf", ["tux-one", "tux-two"], fs::read_to_string("/etc/pacman.conf").unwrap() + "\n" + &two("Server = https")),
        _ => ("/etc/apt/sources.list.d/tux.list", ["tux.list", "tux.list"], "deb https://one.example/ ./\ndeb https://two.example/ ./\n".into()),
    };
    put(Path::new(file), &text, 0o644);
    let before = read(b, pm);
    for s in &before {
        println!("{} | {} | {} | ours {} | on {} | {:?} | {:?}", s.id, s.name, s.file, s.ours, s.on, s.switch, s.remove);
    }
    let word = match pm {
        Pm::Dnf => "dnf",
        Pm::Zypper => "zypper",
        Pm::Pacman => "pacman",
        _ => "apt",
    };
    b.expect("each one of a file says in which", before.iter().all(|s| s.tool == Tool::Flatpak || !s.file.is_empty()), &before);
    let ask = |name: &str| format!("source {word} remove {name}");
    let same = known(b, pm);
    b.expect(
        "the package manager knows both",
        ["one", "two"].iter().all(|n| same.contains(&format!("tux-{n}")) || same.contains(&format!("{n}.example"))),
        &same,
    );
    for name in names {
        let offered = before.iter().find(|s| s.id == name).and_then(|s| s.remove.clone());
        b.expect(&format!("{name} can be removed"), offered == Some(ask(name)), &offered);
    }

    for name in names {
        let said = b.ask(&ask(name));
        let again = names[0] == names[1] && name == names[1] && !Path::new(file).exists() && said.0 == 2;
        b.expect(&format!("{name} is removed, with a copy"), said.0 == 0 && said.1.join(" ").contains(KEPT) || again, &said);
        if again {
            continue;
        }
        let left = read(b, pm);
        let wanted: Vec<&Source> = before.iter().filter(|s| left.iter().any(|l| l.id == s.id) || !s.id.starts_with("tux")).collect();
        b.expect("all others are as they were", left.iter().map(|s| (&s.id, s.on)).eq(wanted.iter().map(|s| (&s.id, s.on))), (&left, &wanted));
        b.expect("and it isn't in the list any more", !left.iter().any(|s| s.id == name), &left);
    }
    let now = known(b, pm);
    b.expect("the package manager doesn't know them either", !now.contains("tux-") && !now.contains(".example"), &now);
    let copy = Path::new(KEPT).join(Path::new(file).file_name().unwrap());
    b.expect("the copy is the file as it was", fs::read_to_string(&copy).is_ok_and(|t| t == text), &copy);

    // One of the distribution, and back again with the copy
    let Some(own) = before.iter().find(|s| s.ours && s.remove.is_some()) else {
        return println!("None of the distribution's own can be removed here");
    };
    let was = known(b, pm);
    let mode = |path: &str| fs::metadata(path).map(|m| (m.len(), std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o777));
    let before = (fs::read_to_string(&own.file).unwrap(), mode(&own.file).unwrap());
    let said = b.ask(own.remove.as_deref().unwrap());
    b.expect(&format!("{} of the distribution is removed", own.id), said.0 == 0, &said);
    b.expect("it isn't in the list any more", !read(b, pm).iter().any(|s| s.id == own.id), &own.id);
    b.expect("the package manager got the message", known(b, pm) != was, &was);
    let kept = said.1.iter().find_map(|l| l.split_once(": ").filter(|(_, path)| path.starts_with(KEPT))).map(|(_, path)| path.to_string());
    b.expect("a copy was named", kept.is_some(), &said);
    if let Some(kept) = kept {
        put(Path::new(&own.file), fs::read_to_string(&kept).unwrap(), before.1.1);
        b.expect("with the copy everything is as before", known(b, pm) == was && fs::read_to_string(&own.file).unwrap() == before.0, known(b, pm));
    }
    for wrong in ["../tux", "$(touch /opt/ran)", "*", "no-such-one", "options"] {
        let said = b.ask(&ask(wrong));
        b.expect(&format!("no source: {wrong}"), said.0 != 0 && !said.1.join(" ").contains(KEPT), &said);
    }
    b.expect("none of them ran", !Path::new("/opt/ran").exists(), "");
}

/// One that nothing was installed from.
fn flatpak(b: &mut Bench) {
    for name in ["tux-one", "tux-two"] {
        b.sh(&["flatpak", "remote-add", "--system", "--no-gpg-verify", name, &format!("https://{name}.example/repo/")]);
    }
    b.sh(&["flatpak", "remote-add", "--user", "--no-gpg-verify", "tux-mine", "https://mine.example/repo/"]);
    let list = |b: &Bench| sources::read(&b.pc, Pm::None).into_iter().filter(|s| s.id.starts_with("tux-")).collect::<Vec<_>>();
    let there = list(b);
    b.expect("Flatpak has all three", there.len() == 3, &there);
    let one = there.iter().find(|s| s.id == "tux-one").and_then(|s| s.remove.clone());
    b.expect("one for everybody is removed by the administrator", one.as_deref() == Some("source flatpak remove tux-one"), &one);
    let said = b.ask("source flatpak remove tux-one");
    b.expect("and it is gone", said.0 == 0 && !list(b).iter().any(|s| s.id == "tux-one"), &said);
    let own = there.iter().find_map(Source::own_removal).unwrap_or_default();
    let said = b.pc.run(&own);
    b.expect("one of the user goes without", said.0 == 0 && list(b).iter().map(|s| &s.id[..]).eq(["tux-two"]), (&own, &said));
    let said = b.ask("source flatpak remove tux-one");
    b.expect("a second time it says so", said.0 != 0, &said);
}
