// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use crew_base::secret::Secret;
use crew_base::stick::made_up;
use crew_base::veracrypt::made_up::LIKE_VERACRYPT;

use super::*;
use crate::testing::Bench;

const PASS: &str = "a long and fine one ß";
const INNER: &str = "the one inside of it";

fn bench() -> Bench {
    let b = Bench::new();
    made_up::drive(&b.pc, "sda", "ata1", 60_062_500, 1);
    made_up::drive(&b.pc, "sdb", "ata2", 60_062_500, 2);
    b.pc.put("/dev/sdb", "");
    b.pc.put("/dev/sdb1", "");
    b.pc.put("/home/alex/a b.hc", "");
    b.program("veracrypt", LIKE_VERACRYPT);
    fs::write(b.bin().join("veracrypt.pass"), PASS).unwrap();
    // after that, the kernel has one large part instead of two
    let table = "[ -e sdb2/partition ] && /bin/mv sdb2/partition sdb2/gone; echo 60060000 >sdb1/size";
    b.program("sfdisk", &format!("echo \"RAN sfdisk $*\"; cd '{}'; {table}", b.pc.path("/sys/block/sdb").display()));
    b.program("blkid", "exit 2");
    b.tells(&["mkfs.ext4", "mkfs.exfat", "mount", "umount"]);
    b
}

fn word(text: &str) -> String {
    base64::encode(text.as_bytes())
}

fn key(password: &str, pim: &str, files: &[&str]) -> String {
    Key { password: Secret::new(password), pim: Secret::new(pim), files: files.iter().map(|file| file.to_string()).collect() }.word()
}

/// What it got to read, such as "Enter PIM=500".
fn read(b: &Bench) -> Vec<String> {
    let file = b.bin().join("veracrypt.read");
    let text = fs::read_to_string(&file).unwrap_or_default();
    let _ = fs::remove_file(file);
    text.lines().map(String::from).collect()
}

fn ran(said: &str) -> Vec<&str> {
    said.lines().filter(|line| line.starts_with("RAN") && !line.contains("--volume-properties")).collect()
}

#[test]
fn opening_and_closing() {
    let b = bench();
    let mut h = b.helper();
    let path = word("/home/alex/a b.hc");
    assert_eq!(h.act(&format!("vault-open {path} {} rw -", key(PASS, "500", &["/k"]))), Ok(()));
    let said = b.said();
    assert_eq!(ran(&said), ["RAN veracrypt -t --protect-hidden=no /home/alex/a b.hc"]);
    assert!(
        said.ends_with("Its files are in /mnt/veracrypt1.\n") && !said.contains(PASS) && !said.contains("500") && !said.contains("/k\n"),
        "{said}"
    );
    let of = |ask: &str, answer: &str| format!("{ask}={answer}");
    assert_eq!(
        read(&b),
        [
            of("Enter mount directory [default]", ""),
            of("Enter password for /home/alex/a b.hc", PASS),
            of("Enter PIM for /home/alex/a b.hc", "500"),
            of("Enter keyfile [none]", "/k"),
            of("Enter keyfile [finish]", ""),
        ]
    );
    // it is open now
    assert_eq!(h.act(&format!("vault-open {path} {} rw -", key(PASS, "", &[]))), Ok(()));
    assert!(b.said().ends_with("It is open already. Its files are in /mnt/veracrypt1.\n") && read(&b).is_empty());
    fs::write(b.bin().join("veracrypt.busy"), "").unwrap();
    assert_eq!(h.act(&format!("vault-close {path}")), Err(ended::HELD));
    assert!(b.said().contains("Something still uses it"));
    fs::remove_file(b.bin().join("veracrypt.busy")).unwrap();
    assert_eq!(h.act(&format!("vault-close {path} {}", word("/dev/sdb1"))), Ok(()));
    assert_eq!(ran(&b.said()), ["RAN veracrypt -t -d /home/alex/a b.hc", "RAN veracrypt -t -d /dev/sdb1"]);
    assert_eq!((h.act("vault-close"), h.act("vault-close all")), (Err(WRONG), Err(WRONG)));
}

#[test]
fn what_does_not_open_it() {
    let b = bench();
    let mut h = b.helper();
    let path = word("/home/alex/a b.hc");
    assert_eq!(h.act(&format!("vault-open {path} {} ro -", key("wrong", "", &[]))), Err(ended::LOCKED));
    assert!(b.said().ends_with("It isn't open. The password, the PIM or the keyfiles aren't right, or it isn't a volume of VeraCrypt.\n"));
    for (line, why) in [
        (format!("vault-open {} {} rw -", word("/home/alex/gone"), key(PASS, "", &[])), "/home/alex/gone isn't a file"),
        (format!("vault-open {} {} rw -", word("home"), key(PASS, "", &[])), "that can't be a volume"),
        (format!("vault-open {path} {} rw -", word("no end")), "that can't be a volume"),
        (format!("vault-open {} {} rw -", word("/dev/sda1"), key(PASS, "", &[])), "the system uses it, at /"),
        (format!("vault-open {} {} rw -", word("/dev/mem"), key(PASS, "", &[])), "there is no drive of that name"),
    ] {
        assert_eq!(h.act(&line), Err(WRONG), "{line}");
        let said = b.said();
        assert!(said.contains(why) && !said.contains("RAN"), "{said}");
    }
}

#[test]
fn the_hidden_one_is_protected_and_an_old_kernel_helped() {
    let b = bench();
    fs::write(b.bin().join("veracrypt.old"), "").unwrap();
    let line = format!("vault-open {} {} ro {}", word("/dev/sdb1"), key(PASS, "", &[]), key(INNER, "9", &[]));
    assert_eq!(b.helper().act(&line), Ok(()));
    let said = b.said();
    assert_eq!(
        ran(&said),
        ["RAN veracrypt -t --protect-hidden=yes -m ro /dev/sdb1", "RAN veracrypt -t --protect-hidden=yes -m ro,nokernelcrypto /dev/sdb1"]
    );
    let read = read(&b);
    assert!(read.contains(&format!("Enter password for hidden volume={INNER}")) && read.contains(&"Enter PIM for hidden volume=9".to_string()));
}

#[test]
fn a_new_one_gets_its_file_system() {
    let b = bench();
    let line = |kind: &str| format!("vault-fill {} {} {kind}", word("/home/alex/a b.hc"), key(PASS, "", &[]));
    let mut h = b.helper();
    assert_eq!(h.act(&line("exfat")), Ok(()));
    assert_eq!(
        ran(&b.said()),
        [
            "RAN veracrypt -t --protect-hidden=no --filesystem=none /home/alex/a b.hc",
            "RAN mkfs.exfat /dev/mapper/veracrypt1",
            "RAN veracrypt -t -d /home/alex/a b.hc"
        ]
    );
    assert_eq!(h.act(&line("ext4")), Ok(()));
    assert!(b.said().contains("RAN mkfs.ext4 -F -q /dev/mapper/veracrypt1\n"));
    // something is in it
    b.program("blkid", "echo 'TYPE=\"vfat\"'");
    assert_eq!(h.act(&line("ext4")), Err(ended::FAILED));
    let said = b.said();
    assert!(said.contains("there is something in it already") && !said.contains("mkfs") && said.contains("RAN veracrypt -t -d"), "{said}");
    assert!(h.act(&line("none")).is_err());
    // it is ready, but something looks into it already
    b.program("blkid", "exit 2");
    fs::write(b.bin().join("veracrypt.busy"), "").unwrap();
    assert_eq!(h.act(&line("ext4")), Err(ended::HELD));
    let said = b.said();
    assert!(said.contains("so it is still open") && said.ends_with("ready apart from that.\n") && !said.contains("no file system"), "{said}");
}

#[test]
fn nobody_knows_what_is_open() {
    let b = bench();
    b.program("veracrypt", "echo 'RAN veracrypt'; echo 'Error: no such library'; exit 1");
    let mut h = b.helper();
    let (path, mark) = (word("/dev/sdb1"), disk::one(&b.pc, "sdb1").unwrap().mark);
    for line in [
        format!("vault-open {path} {} rw -", key(PASS, "", &[])),
        format!("vault-fill {path} {} ext4", key(PASS, "", &[])),
        format!("vault-change sdb1 {mark} {} {} -", key(PASS, "", &[]), key(INNER, "", &[])),
        format!("vault-bring sdb1 {mark} - {}", key(PASS, "", &[])),
    ] {
        assert_eq!(h.act(&line), Err(ended::FAILED), "{line}");
        assert!(b.said().ends_with("VeraCrypt doesn't say which volumes are open.\n"));
    }
}

#[test]
fn a_drive_becomes_one() {
    let b = bench();
    let mark = disk::one(&b.pc, "sdb").unwrap().mark;
    let line = format!("vault-make sdb {mark} AES-Twofish SHA-512 ext4 quick {} - -", key(PASS, "", &[]));
    assert_eq!(b.helper().act(&line), Ok(()));
    let said = b.said();
    let ran = ran(&said);
    assert!(ran[0].starts_with("RAN sfdisk") && ran[0].ends_with("/dev/sdb"), "{said}");
    assert_eq!(
        &ran[1..4],
        [
            "RAN veracrypt -t --create /dev/sdb1 --volume-type=normal --encryption=AES-Twofish --hash=SHA-512 --filesystem=none --random-source=/dev/urandom --quick",
            "RAN veracrypt -t --protect-hidden=no --filesystem=none /dev/sdb1",
            "RAN mkfs.ext4 -F -q /dev/mapper/veracrypt1",
        ]
    );
    assert!(said.contains("Done:  50%\rDone: 100%\n"));
}

#[test]
fn a_drive_with_a_hidden_one() {
    let b = bench();
    let mark = disk::one(&b.pc, "sdb").unwrap().mark;
    let line = |size: u64| format!("vault-make sdb {mark} AES SHA-512 fat quick {} {size} {}", key(PASS, "", &[]), key(INNER, "", &[]));
    let mut h = b.helper();
    assert_eq!(h.act(&line(5 << 30)), Ok(()));
    let said = b.said();
    // all of it is written, or everybody could see where the hidden one is
    let made: Vec<&str> = ran(&said).into_iter().filter(|line| line.contains("--create")).collect();
    assert_eq!(
        made,
        [
            "RAN veracrypt -t --create /dev/sdb1 --volume-type=normal --encryption=AES --hash=SHA-512 --filesystem=FAT --random-source=/dev/urandom",
            "RAN veracrypt -t --create /dev/sdb1 --volume-type=hidden --size=5120M --encryption=AES --hash=SHA-512 --filesystem=FAT --random-source=/dev/urandom",
        ]
    );
    let passwords: Vec<String> = read(&b).into_iter().filter(|line| line.starts_with("Enter password=")).collect();
    assert_eq!(passwords, [format!("Enter password={PASS}"), format!("Enter password={INNER}")]);
    assert_eq!(h.act(&line(100 << 30)), Err(WRONG)); // there is no room for it
}

#[test]
fn what_is_never_made_into_one() {
    let b = bench();
    let mut h = b.helper();
    let mark = |name: &str| disk::one(&b.pc, name).unwrap().mark;
    let line = |name: &str, more: &str| format!("vault-make {name} {} {more} {}", mark(name), key(PASS, "", &[]));
    for (line, why) in [
        (format!("{} - -", line("sda", "AES SHA-512 fat all")), "the system uses it, at /"),
        (format!("{} - -", line("sdb", "AES SHA-512 ntfs all")), "that isn't a kind of file system"),
        (format!("{} 9999999999999 {}", line("sdb", "AES SHA-512 fat all"), key(INNER, "", &[])), "it is too small"),
        (format!("vault-make sdb {} AES SHA-512 fat all {} - -", mark("sda"), key(PASS, "", &[])), "Another drive is in its place"),
    ] {
        assert!(h.act(&line).is_err(), "{line}");
        let said = b.said();
        assert!(said.contains(why) && !said.contains("--create") && !said.contains("sfdisk"), "{said}");
    }
    for line in [format!("{} - -", line("sdb", "ROT13 SHA-512 fat all")), format!("{} 5000000 -", line("sdb", "AES SHA-512 fat all"))] {
        assert!(h.act(&line).is_err() && !b.said().contains("--create"), "{line}");
    }
}

#[test]
fn another_password_and_the_header() {
    let b = bench();
    let mut h = b.helper();
    let mark = disk::one(&b.pc, "sdb1").unwrap().mark;
    assert_eq!(h.act(&format!("vault-change sdb1 {mark} {} {} SHA-256", key(PASS, "", &[]), key(INNER, "600", &["/n"]))), Ok(()));
    assert_eq!(ran(&b.said()), ["RAN veracrypt -t --change /dev/sdb1 --random-source=/dev/urandom --new-hash=SHA-256"]);
    assert!(read(&b).contains(&format!("Enter new password={INNER}")));
    assert_eq!(h.act(&format!("vault-change sdb1 {mark} {} {} -", key("wrong", "", &[]), key(INNER, "", &[]))), Err(ended::LOCKED));
    assert!(b.said().contains("Nothing was changed."));
    read(&b);

    b.pc.put("/home/alex/x", "");
    let file = word("/home/alex/a.head");
    let save = format!("vault-save sdb1 {mark} {file} {} {}", key(PASS, "", &[]), key(INNER, "", &[]));
    assert_eq!(h.act(&save), Ok(()));
    let real = b.pc.path("/home/alex/a.head");
    assert_eq!((fs::read_to_string(&real).unwrap().as_str(), real.metadata().unwrap().permissions().mode() & 0o777), ("HEADER\n", 0o600));
    assert!(read(&b).contains(&format!("Enter password for the hidden volume={INNER}")));
    // never over something that is there
    assert_eq!(h.act(&save), Err(ended::FAILED));
    assert!(b.said().contains("There is no copy of the header. /home/alex/a.head: "));
    read(&b);

    assert_eq!(h.act(&format!("vault-bring sdb1 {mark} {file} {}", key(PASS, "", &[]))), Ok(()));
    let got = read(&b);
    assert!(got[0] == "Select=2" && got.contains(&"holds HEADER".to_string()), "{got:?}");
    assert_eq!(h.act(&format!("vault-bring sdb1 {mark} - {}", key(PASS, "", &[]))), Ok(()));
    assert_eq!(read(&b)[0], "Select=1");
    // what it says about every partition
    b.program("blkid", "case \"$*\" in *'-s TYPE -s PTTYPE'*) ;; *) echo 'PART_ENTRY_SCHEME=\"dos\"' ;; esac");
    assert_eq!(h.act(&format!("vault-bring sdb1 {mark} - {}", key(PASS, "", &[]))), Ok(()));
    read(&b);
    assert!(b.pc.list("/run").iter().all(|one| !one.to_string_lossy().contains("tux-crew-header")), "nothing of it stays");

    // what Linux knows isn't a volume
    b.program("blkid", "echo 'TYPE=\"vfat\"'");
    assert_eq!(h.act(&format!("vault-bring sdb1 {mark} {file} {}", key(PASS, "", &[]))), Err(WRONG));
    assert!(b.said().contains("there is something in it already") && read(&b).is_empty());

    // not while it is open
    assert_eq!(h.act(&format!("vault-open {} {} rw -", word("/dev/sdb1"), key(PASS, "", &[]))), Ok(()));
    assert_eq!(h.act(&format!("vault-bring sdb1 {mark} - {}", key(PASS, "", &[]))), Err(ended::HELD));
}

#[test]
fn stopping_it() {
    let b = bench();
    b.program(
        "veracrypt",
        "[ \"$2\" = --volume-properties ] && { echo 'Error: No volumes mounted.'; exit 1; }; printf 'Done: 1%%\\r'; exec /bin/sleep 9",
    );
    let mark = disk::one(&b.pc, "sdb").unwrap().mark;
    let mut h = b.helper();
    b.says("cancel");
    assert_eq!(h.act(&format!("vault-make sdb {mark} AES SHA-512 fat all {} - -", key(PASS, "", &[]))), Err(ended::STOPPED));
    assert!(b.said().ends_with("Stopped. There is no new volume, and what was on the drive before may be gone.\n"));
}
