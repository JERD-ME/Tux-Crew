// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Real restore points on a real btrfs, with the real admin helper: / is a subvolume of a disk image, /home another one.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crew::system::System;
use crew::{backups, restore};
use nix::sys::statvfs::statvfs;

use crate::bench::{Bench, put};

const NEW: &str = "/.tux-crew/.snapshots";
const OTHER: &str = "/.linux-janitor/.snapshots";
const MB: u64 = 1 << 20;

fn free(b: &Bench) -> u64 {
    for cmd in [&["btrfs", "filesystem", "sync", "/"][..], &["btrfs", "subvolume", "sync", "/"], &["btrfs", "filesystem", "sync", "/"]] {
        b.sh(cmd);
    }
    let s = statvfs("/").expect("the disk");
    s.blocks_available() * s.fragment_size()
}

fn points(b: &Bench) -> Vec<restore::Point> {
    restore::points(&b.pc)
}

pub fn run(b: &mut Bench) {
    let system = System::detect(&b.pc);
    b.expect("this system can have them", restore::works(&b.pc, &system), &system);
    let out = restore::left_out(&b.pc);
    b.expect("it says what is left out", out.contains(&PathBuf::from("/home")) && !out.contains(&PathBuf::from("/etc")), &out);
    let (conf, secret, big) = (Path::new("/etc/example app.conf"), Path::new("/etc/example-secret"), Path::new("/var/lib/example-big"));
    put(conf, "old\n", 0o644);
    put(secret, "old secret\n", 0o600);
    b.sh(&["dd", "if=/dev/urandom", "of=/var/lib/example-big", "bs=1M", "count=300"]);
    fs::write("/home/mine", "mine").expect("a file");
    b.sh(&["btrfs", "-q", "subvolume", "create", "/srv/apart"]);
    fs::write("/srv/apart/file", "x").expect("a file");

    let said = b.ask("restore-point auto");
    let found = points(b);
    b.expect("one is made", said.0 == 0 && found.len() == 1 && !found[0].by_hand, (&said, &found));
    let Some(first) = found.first().map(|p| p.id.clone()) else { return };
    let place = Path::new(NEW).join(&first);
    let about = place.metadata().map(|m| (m.uid(), m.mode() & 0o777)).ok();
    b.expect("only root can go in", about == Some((0, 0o700)), about);
    let snapshot = place.join("snapshot");
    let fixed = b.sh(&["btrfs", "property", "get", "-ts", &snapshot.display().to_string(), "ro"]);
    b.expect("it can't be changed", fixed.contains("ro=true"), fixed);
    let empty = |folder: &str| fs::read_dir(snapshot.join(folder)).is_ok_and(|mut all| all.next().is_none());
    b.expect("your files and other parts aren't in it", empty("home") && empty("srv/apart"), "");

    put(conf, "new and longer\n", 0o644);
    fs::remove_file(secret).expect("a file");
    let before = free(b);
    fs::remove_file(big).expect("a file");
    let held = free(b);
    b.expect("a deleted file stays in use while the point holds it", held.saturating_sub(before) < 50 * MB, (before, held));
    let said = b.ask(&format!("restore-list {first} {}", restore::coded("/etc")));
    let entries: BTreeMap<String, restore::Entry> =
        restore::listed(&said.1).unwrap_or_default().into_iter().map(|e| (e.name.to_string_lossy().into_owned(), e)).collect();
    let now = |name: &str| entries.get(name).map(|e| format!("{:?}", e.now));
    let words = [now("example app.conf"), now("example-secret"), now("passwd")];
    b.expect(
        "the list says what is different now",
        said.0 == 0 && words.iter().flatten().map(String::as_str).eq(["Changed", "Gone", "Same"]),
        &words,
    );
    let folder = tempfile::tempdir().expect("a folder");
    for (name, text, mode) in [("example app.conf", "old\n", 0o644), ("example-secret", "old secret\n", 0o600)] {
        let said = b.ask(&format!("restore-file {first} {}", restore::coded(format!("/etc/{name}"))));
        let to = folder.path().join(name);
        let saved = restore::save(&said.1, &to, entries.get(name).map_or(0, |e| e.mode));
        let back = (fs::read_to_string(&to).unwrap_or_default(), to.metadata().map_or(0, |m| m.mode() & 0o777));
        b.expect(&format!("the old {name} comes back out"), said.0 == 0 && saved.is_ok() && back == (text.into(), mode), (&saved, &back));
    }
    for odd in ["/etc/../home", "/home", "/etc/shadow/x", "/nowhere"] {
        let said = b.ask(&format!("restore-file {first} {}", restore::coded(odd)));
        b.expect(&format!("no file: {odd}"), said.0 != 0, &said);
    }
    let said = b.ask("restore-sizes");
    let size = said.1.first().and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok());
    b.expect("the space it holds can be measured", said.0 == 0 && size.is_some_and(|s| s > 290 * MB), &said);
    let said = b.ask(&format!("restore-delete {first}"));
    let after = free(b);
    b.expect("deleting it frees that space", said.0 == 0 && points(b).is_empty() && after > held + 250 * MB, (&said, held, after));
    b.expect("nothing is left behind", !Path::new("/.tux-crew").exists(), "");
    let whole =
        fs::read_to_string(conf).is_ok_and(|t| t == "new and longer\n") && Path::new("/srv/apart/file").exists() && Path::new("/home/mine").exists();
    b.expect("the system stayed as it was", whole, "");

    // those in the other place
    b.sh(&["mkdir", "-p", "-m", "700", OTHER]);
    let old = format!("{OTHER}/20250101-101010-hand");
    b.sh(&["mkdir", "-m", "700", &old]);
    b.sh(&["btrfs", "-q", "subvolume", "snapshot", "-r", "/", &format!("{old}/snapshot")]);
    let said = b.ask("restore-sizes");
    let found = points(b);
    b.expect("one in the other place is in the list", found.len() == 1 && found[0].by_hand && found[0].id == "20250101-101010-hand", (&found, &said));
    let said = b.ask(&format!("restore-file 20250101-101010-hand {}", restore::coded("/etc/passwd")));
    let to = folder.path().join("passwd");
    let saved = said.0 == 0 && restore::save(&said.1, &to, 0o644).is_ok();
    b.expect("a file comes out of it", saved && fs::read(&to).ok() == fs::read("/etc/passwd").ok(), said.0);
    let said = b.ask("restore-point auto");
    b.expect("a new one goes next to it", said.0 == 0 && points(b).len() == 2, (&said, points(b)));
    let said = b.ask("restore-delete 20250101-101010-hand");
    b.expect("it can be deleted", said.0 == 0 && points(b).len() == 1 && !Path::new("/.linux-janitor").exists(), (&said, points(b)));

    let mut said = (0, vec![]);
    for _ in 0..12 {
        said = b.ask("restore-point auto");
        std::thread::sleep(Duration::from_millis(1050));
    }
    let most = points(b).len();
    b.expect("only the newest ones are kept", said.0 == 0 && (3..=10).contains(&most), (&said, most));
    let said = b.ask("restore-point hand");
    b.expect("one by hand", said.0 == 0 && points(b).first().is_some_and(|p| p.by_hand), &said);
    let room = free(b).saturating_sub(2 << 30).max(1);
    let filler = fs::File::create("/var/lib/filler").expect("a file");
    nix::fcntl::posix_fallocate(&filler, 0, room as i64).expect("room for it");
    drop(filler);
    let said = b.ask("restore-point auto");
    let left: Vec<bool> = points(b).iter().map(|p| p.by_hand).collect();
    b.expect(
        "not on a full disk, and the old automatic ones make room",
        said.0 != 0 && said.1.iter().any(|l| l.contains("Needs you")) && left == [true, false],
        (&said, &left),
    );
    fs::remove_file("/var/lib/filler").expect("a file");
    free(b);

    b.sh(&["mkdir", "-p", "/etc/snapper/configs", "/etc/systemd/system/timers.target.wants"]);
    put(Path::new("/usr/bin/snapper"), "#!/bin/sh\nexit 1\n", 0o755);
    put(Path::new("/etc/snapper/configs/root"), "SUBVOLUME=\"/\"\nFSTYPE=\"btrfs\"\nTIMELINE_CREATE=\"yes\"\n", 0o640);
    b.expect("snapper that takes none by itself doesn't count", backups::snapshot_tool(&b.pc).is_none(), backups::snapshot_tool(&b.pc));
    let timer = Path::new("/etc/systemd/system/timers.target.wants/snapper-timeline.timer");
    fs::write(timer, "").expect("a file");
    let count = points(b).len();
    let said = b.ask("unattended restore-point");
    b.expect(
        "not next to snapper",
        said.1.join(" ").contains("snapper") && points(b).len() == count && backups::snapshot_tool(&b.pc).as_deref() == Some("snapper"),
        &said,
    );
    for file in ["/etc/snapper/configs/root", "/usr/bin/snapper", "/etc/systemd/system/timers.target.wants/snapper-timeline.timer"] {
        fs::remove_file(file).expect("a file");
    }

    // as if the PC had been started from a snapshot: the restore points in it are empty folders
    let hollow = Path::new(NEW).join("20200101-000000-hand/snapshot");
    fs::create_dir_all(&hollow).expect("a folder");
    let said = b.ask("restore-point hand");
    b.expect(
        "empty folders are cleared away",
        said.0 == 0 && !hollow.exists() && points(b).iter().filter(|p| p.by_hand).count() == 2,
        (&said, points(b)),
    );
    let said = b.ask("unattended restore-point logs");
    b.expect("a scheduled run makes one", said.0 == 0 && said.1.iter().any(|l| l.starts_with("@= 0")), &said);
    for point in points(b) {
        b.ask(&format!("restore-delete {}", point.id));
    }
    b.expect("all can be deleted", points(b).is_empty() && !Path::new("/.tux-crew").exists(), points(b));
}
