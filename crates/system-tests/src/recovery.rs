// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Deleted files and lost partitions, for real, with PhotoRec and TestDisk. It needs an emulated PC like the one for the drives. Everything on its
//! drives is lost.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{MetadataExt, chown};
use std::path::{Path, PathBuf};

use crew::admin::Admin;
use crew::drives::{self, Block};
use crew::recover::{self, All, Lost, Place};
use crew::step::{Fix, ended};

use crate::bench::{Bench, wait_for};

/// A picture that is none, but has the form of one. seed: what is in it.
fn picture(seed: u32, size: usize) -> Vec<u8> {
    let crc = |bytes: &[u8]| {
        !bytes
            .iter()
            .fold(u32::MAX, |crc, byte| (0..8).fold(crc ^ u32::from(*byte), |crc, _| if crc & 1 == 1 { crc >> 1 ^ 0xedb8_8320 } else { crc >> 1 }))
    };
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut n = seed.wrapping_mul(2_654_435_761) | 1;
    let noise: Vec<u8> = std::iter::repeat_with(|| {
        n ^= n << 13;
        n ^= n >> 17;
        n ^= n << 5;
        n as u8
    })
    .take(size)
    .collect();
    for (kind, data) in [(&b"IHDR"[..], &[0, 0, 1, 0, 0, 0, 1, 0, 8, 2, 0, 0, 0][..]), (b"IDAT", &noise), (b"IEND", b"")] {
        let piece = [kind, data].concat();
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(&piece);
        out.extend(crc(&piece).to_be_bytes());
    }
    out
}

fn block(b: &Bench, name: &str) -> Block {
    let path = format!("/dev/{name}");
    drives::read(&b.pc).unwrap_or_default().iter().flat_map(Block::all).find(|one| one.path == path).cloned().unwrap_or_default()
}

fn go(b: &mut Bench, what: &str, fix: Result<Fix, String>, wanted: i32) -> String {
    let fix = match fix {
        Ok(fix) => fix,
        Err(why) => {
            b.expect(what, false, &why);
            return why;
        }
    };
    println!("== {}\n{}\n{}", fix.title, fix.note, fix.lost);
    let (code, said) = b.ask_told(&fix.id, &mut |what, value| {
        if let Some(told) = &fix.told {
            told(what, value);
        }
    });
    println!("{}", said.join("\n"));
    b.expect(what, code == wanted, code);
    said.join("\n")
}

/// All files below a folder that aren't PhotoRec's own report.
fn below(folder: &Path) -> Vec<PathBuf> {
    let mut found = vec![];
    for one in fs::read_dir(folder).into_iter().flatten().flatten() {
        if one.path().is_dir() {
            found.extend(below(&one.path()));
        } else if one.file_name() != "report.xml" {
            found.push(one.path());
        }
    }
    found
}

fn contents(files: &[PathBuf]) -> BTreeSet<Vec<u8>> {
    files.iter().filter_map(|file| fs::read(file).ok()).collect()
}

fn mounts(b: &Bench, part: &str, place: &str) {
    let _ = fs::create_dir_all(place);
    b.sh(&["mount", &format!("/dev/{part}"), place]);
}

fn table(b: &mut Bench, name: &str) {
    let script =
        format!("printf 'label: gpt\\nsize=200M\\nsize=100M,type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7\\n' | sfdisk -q --wipe always /dev/{name}");
    b.sh(&["sh", "-c", &script]);
    b.sh(&["udevadm", "settle"]);
    b.sh(&["mkfs.ext4", "-q", "-F", "-b", "4096", "-L", "One", &format!("/dev/{name}1")]);
    b.sh(&["mkfs.vfat", "-F", "32", "-n", "MY PICTURES", &format!("/dev/{name}2")]);
    let kinds = [1, 2].map(|n| b.sh(&["blkid", "-p", "-o", "value", "-s", "TYPE", &format!("/dev/{name}{n}")]));
    b.expect("both file systems are there", kinds == ["ext4", "vfat"], &kinds);
}

pub fn run(b: &mut Bench) {
    let there = wait_for(30, || ["sda", "sdb", "sdc"].iter().all(|name| Path::new(&format!("/sys/block/{name}")).exists()));
    b.expect("the drives are there", there, b.sh(&["lsblk"]));
    let large =
        |name: &&str| fs::read_to_string(format!("/sys/block/{name}/size")).is_ok_and(|size| size.trim().parse::<u64>().is_ok_and(|n| n > 1 << 20));
    let names: Vec<&str> = ["sda", "sdb", "sdc", "sdd", "sde"].into_iter().filter(large).collect();
    let [from, to, ..] = names[..] else { return };
    table(b, from);
    b.sh(&["mkfs.ext4", "-q", "-F", &format!("/dev/{to}")]);
    let (one, two) = (format!("{from}1"), format!("{from}2"));
    mounts(b, to, "/mnt/to");
    let _ = chown("/mnt/to", Some(1000), Some(1000));
    if b.words != ["partitions"] {
        deleted_files(b, from, &one);
    }
    lost_partitions(b, from, &one, &two);
    a_stopped_search(b, from);
    other_tables(b, from);
}

fn deleted_files(b: &mut Bench, from: &str, part: &str) {
    let pictures: Vec<Vec<u8>> = (1..=6).map(|n| picture(n, 700_000 * n as usize)).collect();
    mounts(b, part, "/mnt/from");
    for (n, picture) in pictures.iter().enumerate() {
        let _ = fs::write(format!("/mnt/from/holiday {n}.png"), picture);
    }
    b.sh(&["sync"]);
    for n in 1..pictures.len() {
        let _ = fs::remove_file(format!("/mnt/from/holiday {n}.png"));
    }
    b.sh(&["umount", "/mnt/from"]);
    let into = Path::new("/mnt/to");
    let wanted: BTreeSet<Vec<u8>> = pictures[1..].iter().cloned().collect();
    // what the programs of the same user can do meanwhile
    let tries = "for i in $(seq 600); do d=$(ls -d /dev/tux-crew-*/* 2>/dev/null) && break; ls -d /dev/tux-crew-* 2>/dev/null && break; sleep 0.05; done
        d=$(echo /dev/tux-crew-*); [ -d \"$d\" ] || { echo never seen; exit; }
        setpriv --reuid 1000 --regid 1000 --clear-groups sh -c \"ls $d; cat $d/* | head -c 4\" 2>&1; ls -ln $d
        for p in $(pgrep -u 1000 -f recup_dir); do setpriv --reuid 1000 --regid 1000 --clear-groups sh -c \"ls /proc/$p/fd; head -c 4 /proc/$p/environ\" 2>&1; grep -E '^(Uid|Gid|Groups|CapEff)' /proc/$p/status; done";
    let spy = std::process::Command::new("sh").args(["-c", tries]).stdout(std::process::Stdio::piped()).spawn();
    let place = Place::Drive(block(b, part));
    let free = recover::files(&b.pc, &place, &["pictures"], true, into);
    go(b, "deleted files are found", free, ended::DONE);
    let seen = spy.ok().and_then(|spy| spy.wait_with_output().ok()).map(|out| String::from_utf8_lossy(&out.stdout).into_owned()).unwrap_or_default();
    println!("{seen}");
    b.expect(
        "no other program of the user gets in",
        seen.matches("Permission denied").count() >= 3 && !seen.contains("CapEff:\t0000000000000001"),
        &seen,
    );
    let found = below(into);
    let got = contents(&found);
    b.expect("all of them, and as they were", wanted.is_subset(&got), (found.len(), got.len()));
    b.expect("and not the one that is still there", !got.contains(&pictures[0]), found.len());
    let own = found.iter().all(|file| file.metadata().is_ok_and(|about| about.uid() == 1000 && (1000..100_000).contains(&about.gid())));
    b.expect("they belong to the user", own && !found.is_empty(), b.sh(&["ls", "-lnR", "/mnt/to"]));
    let tidy = !b.sh(&["sh", "-c", "ls -d /dev/tux-crew-* /run/tux-crew-* 2>/dev/null; find /mnt/to -name '*.ses'"]).contains("tux-crew");
    b.expect("nothing else stays", tidy, ());
    let all = recover::files(&b.pc, &Place::Drive(block(b, from)), &["pictures"], false, into);
    let said = go(b, "the whole drive", all, ended::DONE);
    b.expect("all six", said.contains("6 files were found"), &said);
    // a drive that gets full
    let _ = fs::create_dir_all("/mnt/small");
    b.sh(&["mount", "-t", "tmpfs", "-o", "size=9M,mode=0777", "tmpfs", "/mnt/small"]);
    let small = recover::files(&b.pc, &place, &["pictures"], false, Path::new("/mnt/small"));
    go(b, "it ends before the drive is full", small, ended::PARTLY);
    b.sh(&["umount", "/mnt/small"]);
    // from an image that only the user may read
    let image = Path::new("/mnt/to/old drive.img");
    b.sh(&["cp", &format!("/dev/{part}"), &image.display().to_string()]);
    let _ = chown(image, Some(1000), Some(1000));
    let of_image = recover::files(&b.pc, &Place::Image(image.into()), &["pictures"], false, into);
    let said = go(b, "from an image", of_image, ended::DONE);
    b.expect("all six again", said.contains("6 files were found"), &said);
    let _ = chown(image, Some(0), Some(0));
    b.sh(&["chmod", "600", &image.display().to_string()]);
    let locked = recover::files(&b.pc, &Place::Image(image.into()), &["pictures"], false, into);
    let said = go(b, "not from one that the user can't read", locked, ended::FAILED);
    b.expect("nothing from it", said.contains("Nothing was found"), &said);
}

/// TestDisk only takes note of the first signal, and a deep search takes hours.
fn a_stopped_search(b: &mut Bench, from: &str) {
    let Ok(fix) = recover::partitions(&b.pc, &block(b, from), true, &All::default()) else { return b.expect("a deep search", false, ()) };
    let began = std::time::Instant::now();
    let helper = b.helper.clone();
    let stops = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(700));
        helper.cancel();
    });
    let code = b.ask(&fix.id).0;
    let _ = stops.join();
    b.expect("a deep search can be stopped", code == ended::STOPPED && began.elapsed().as_secs() < 12, (code, began.elapsed()));
    b.expect("and TestDisk with it", b.pc.run(["pgrep", "testdisk"]).0 == 1, b.sh(&["pgrep", "-a", "testdisk"]));
}

/// A partition in an extended one, and what is left of a table of the kind GPT.
fn other_tables(b: &mut Bench, name: &str) {
    let device = format!("/dev/{name}");
    let of = |b: &Bench, script: &str| {
        b.sh(&["sh", "-c", &format!("printf '{script}' | sfdisk -q --wipe always --wipe-partitions always {device}")]);
        b.sh(&["udevadm", "settle"]);
    };
    of(b, "label: dos\\n1 : start=2048,size=100M\\n2 : size=300M,type=5\\n5 : size=100M\\n");
    b.expect("a logical partition", Path::new(&format!("/sys/class/block/{name}5")).exists(), b.sh(&["sfdisk", "--dump", &device]));
    // the drive was used before, and TestDisk also finds what is left of that
    b.sh(&["dd", "if=/dev/zero", &format!("of={device}5"), "bs=1M", "count=8", "conv=fsync"]);
    b.sh(&["mkfs.ext4", "-q", "-F", &format!("{device}5")]);
    b.sh(&["sfdisk", "-q", "--delete", &device, "5"]);
    b.sh(&["udevadm", "settle"]);
    let all = All::default();
    let fix = recover::partitions(&b.pc, &block(b, name), true, &all);
    let said = go(b, "a deleted logical partition", fix, ended::DONE);
    b.expect("it is named, but not to be put back", said.contains("\n  ext4, 100.0 MB, ") && said.contains("by hand"), &said);
    of(b, "label: gpt\\nsize=100M\\n");
    b.sh(&["mkfs.ext4", "-q", "-F", "-L", "Last", &format!("{device}1")]);
    let sectors = b.sh(&["cat", &format!("/sys/block/{name}/size")]).trim().parse::<u64>().unwrap_or_default();
    // all but the first sector
    b.sh(&["dd", "if=/dev/zero", &format!("of={device}"), "bs=512", "seek=1", "count=2047"]);
    b.sh(&["dd", "if=/dev/zero", &format!("of={device}"), "bs=512", "count=2048", &format!("seek={}", sectors - 2048)]);
    b.sh(&["blockdev", "--rereadpt", &device]);
    b.sh(&["udevadm", "settle"]);
    println!("{}\n{}", b.sh(&["sfdisk", "--dump", &device]), b.sh(&["blkid", "-p", "-o", "export", &device]));
    let found = find(b, "a search behind what is left of a GPT", name, false);
    let Some(lost) = found.first() else { return b.expect("it is found", false, &found) };
    let said = go(b, "it is put back, too", recover::put_back(&b.pc, lost), ended::DONE);
    b.expect("what was there is saved", said.contains("-start.img and "), &said);
    mounts(b, &format!("{name}1"), "/mnt/from");
    b.expect("and can be opened", Path::new("/mnt/from/lost+found").exists(), b.sh(&["sfdisk", "--dump", &device]));
    b.sh(&["umount", "/mnt/from"]);
}

fn find(b: &mut Bench, what: &str, from: &str, deep: bool) -> Vec<Lost> {
    let all = All::default();
    let fix = recover::partitions(&b.pc, &block(b, from), deep, &all);
    go(b, what, fix, ended::DONE);
    recover::still_lost(&b.pc, &drives::read(&b.pc).unwrap_or_default(), &all)
}

fn lost_partitions(b: &mut Bench, from: &str, one: &str, two: &str) {
    let text = picture(77, 300_000);
    mounts(b, two, "/mnt/from");
    let _ = fs::write("/mnt/from/kept.png", &text);
    b.sh(&["umount", "/mnt/from"]);
    let dump = |b: &Bench| {
        let said = b.sh(&["sfdisk", "--dump", &format!("/dev/{from}")]);
        said.lines()
            .filter(|line| line.starts_with("/dev/"))
            .map(|line| line.split(", uuid=").next().unwrap_or_default().to_string())
            .collect::<Vec<_>>()
    };
    let before = dump(b);
    b.sh(&["sfdisk", "-q", "--delete", &format!("/dev/{from}"), "2"]);
    b.sh(&["udevadm", "settle"]);
    b.expect("it is gone", dump(b).len() == 1 && !Path::new(&format!("/sys/class/block/{two}")).exists(), dump(b));
    let found = find(b, "a quick search", from, false);
    let names: Vec<String> = found.iter().map(|lost| format!("{} {}", lost.name(), lost.kind)).collect();
    b.expect("the lost one, and no other", names == ["MY PICTURES vfat"], &names);
    let Some(lost) = found.first() else { return };
    // the other partition is in use
    mounts(b, one, "/run/media/x/One");
    let back = recover::put_back(&b.pc, lost);
    go(b, "it is put back", back, ended::DONE);
    // the file system ends a few blocks before its partition did, and only the file system is still there to be asked
    let begins = |lines: &[String]| lines.iter().map(|line| line.split(", size=").next().unwrap_or_default().to_string()).collect::<Vec<_>>();
    b.expect("each partition begins where it did", begins(&dump(b)) == begins(&before), (dump(b), &before));
    mounts(b, two, "/mnt/from");
    b.expect("with all that is in it", fs::read("/mnt/from/kept.png").is_ok_and(|now| now == text), b.sh(&["ls", "-l", "/mnt/from"]));
    b.sh(&["umount", "/mnt/from"]);
    // now all of the table, at both ends of the drive
    let sectors = b.sh(&["cat", &format!("/sys/block/{from}/size")]).trim().parse::<u64>().unwrap_or_default();
    let device = format!("of=/dev/{from}");
    b.sh(&["dd", "if=/dev/zero", &device, "bs=512", "count=2048"]);
    b.sh(&["dd", "if=/dev/zero", &device, "bs=512", "count=2048", &format!("seek={}", sectors - 2048)]);
    b.sh(&["blockdev", "--rereadpt", &format!("/dev/{from}")]);
    b.sh(&["udevadm", "settle"]);
    b.expect("all are gone", dump(b).is_empty(), dump(b));
    let found = find(b, "a deep search", from, true);
    b.expect("both are found", found.len() == 2, &found);
    for lost in &found {
        let back = recover::put_back(&b.pc, lost);
        go(b, &format!("{} is put back", lost.name()), back, ended::DONE);
    }
    b.expect("each begins where it did again", begins(&dump(b)) == begins(&before), (dump(b), &before));
    mounts(b, two, "/mnt/from");
    b.expect("with all that is in it, too", fs::read("/mnt/from/kept.png").is_ok_and(|now| now == text), b.sh(&["ls", "-l", "/mnt/from"]));
    b.sh(&["umount", "/mnt/from"]);
    // only the start of the drive: its end still has the names and numbers of all partitions
    let script = "label: gpt\\nstart=2048,size=200M,name=\"First \\\\x22one\\\\x22\",attrs=\"LegacyBIOSBootable GUID:60,63\"\\nsize=100M,type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B\\n";
    b.sh(&["sh", "-c", &format!("printf '{script}' | sfdisk -q --wipe never --wipe-partitions never /dev/{from}")]);
    b.sh(&["udevadm", "settle"]);
    let all = |b: &Bench| b.sh(&["sfdisk", "--dump", &format!("/dev/{from}")]);
    let whole = all(b);
    println!("{whole}");
    b.expect("a table with names", whole.contains("attrs=") && whole.contains("First "), &whole);
    b.sh(&["dd", "if=/dev/zero", &device, "bs=512", "count=2048"]);
    b.sh(&["blockdev", "--rereadpt", &format!("/dev/{from}")]);
    b.sh(&["udevadm", "settle"]);
    b.expect("all are gone again", dump(b).is_empty(), dump(b));
    let found = find(b, "a quick search without a table", from, false);
    let Some(lost) = found.first() else { return b.expect("something is found", false, &found) };
    let said = go(b, "one is put back", recover::put_back(&b.pc, lost), ended::DONE);
    b.expect("from the second copy", said.contains("the whole table is put back from there"), &said);
    b.expect("and all of the table is as it was", all(b) == whole, all(b));
    let checked = b.pc.run(["fsck.ext4", "-fn", &format!("/dev/{one}")]);
    b.expect("nothing in the other one has changed", checked.0 == 0, &checked);
    let system = Lost { drive: block(b, "vda"), ..found[0].clone() };
    b.expect("never on the drive of the system", recover::put_back(&b.pc, &system).is_err(), ());
}
