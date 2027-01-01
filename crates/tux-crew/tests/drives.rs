// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Drives: encryption, copies of a failing drive, what is mounted at each start, RAIDs, and drives of a server. All drives are made up,
//! and nothing real is ever written to.

mod common;

use std::sync::atomic::Ordering;

use common::{Rig, alive, rig_with};
use crew::pc::Pc;
use crew::{base64, disk, iscsi, raid, stick};

const LSBLK: &str = r#"{"blockdevices": [
    {"path":"/dev/sda","type":"disk","size":2000000000000,"model":"Example SSD","children":[
      {"path":"/dev/sda1","type":"part","size":1999000000000,"fstype":"ext4","label":"system","uuid":"1111-22","mountpoints":["/"],"fsused":"900000000000"}]},
    {"path":"/dev/sdb","type":"disk","size":30752000000,"model":"Example Disk","children":[
      {"path":"/dev/sdb1","type":"part","size":30750000000,"fstype":"ext4","label":"Photos","uuid":"3333-44","mountpoints":["/run/media/alex/Photos"],"fsused":"1073741824"}]},
    {"path":"/dev/sdc","type":"disk","size":61504000000,"model":"Example Disk","children":[
      {"path":"/dev/sdc1","type":"part","size":61503000000,"fstype":"crypto_LUKS","uuid":"5555-66","mountpoints":[null]}]},
    {"path":"/dev/sdd","type":"disk","size":61504000000,"model":"Example Disk","children":[
      {"path":"/dev/sdd1","type":"part","size":61503000000,"fstype":"linux_raid_member","children":[
        {"path":"/dev/md0","type":"raid1","size":61500000000,"fstype":"ext4","label":"files","uuid":"7777-88","mountpoints":[null]}]}]},
    {"path":"/dev/sde","type":"disk","size":61504000000,"model":"Example Disk","children":[
      {"path":"/dev/sde1","type":"part","size":61503000000,"fstype":"linux_raid_member","children":[
        {"path":"/dev/md0","type":"raid1","size":61500000000,"fstype":"ext4","label":"files","uuid":"7777-88","mountpoints":[null]}]}]},
    {"path":"/dev/sdf","type":"disk","size":61504000000}]}"#;

fn made(pc: Pc) -> Pc {
    alive(&pc);
    for (name, port, blocks) in [
        ("sda", "ata1", 3_906_250_000),
        ("sdb", "ata2", 60_062_500),
        ("sdc", "ata3", 120_125_000),
        ("sdd", "ata4", 120_125_000),
        ("sde", "ata5", 120_125_000),
        ("sdf", "ata6", 120_125_000),
        ("sdg", "ata7", 120_125_000),
    ] {
        stick::made_up::drive(&pc, name, port, blocks, 1);
    }
    raid::made_up::raid(&pc, "md0", "raid1", 2, &[("sdd1", "in_sync"), ("sde1", "in_sync")]);
    stick::made_up::mounts(&pc, &[("8:17", "/dev/sdb1", "/run/media/alex/Photos")]);
    std::fs::create_dir_all(pc.path("/dev/disk/by-uuid")).unwrap();
    for (id, name) in [("1111-22", "sda1"), ("3333-44", "sdb1"), ("7777-88", "md0")] {
        pc.put(&format!("/dev/{name}"), "");
        std::os::unix::fs::symlink(format!("../../{name}"), pc.path(format!("/dev/disk/by-uuid/{id}"))).unwrap();
    }
    pc.put("/etc/fstab", "# made up\nUUID=1111-22 / ext4 defaults 0 1\nUUID=9999-00 /mnt/old ext4 nofail,noatime 0 2\n");
    let target = |name: &str| iscsi::Target { name: format!("iqn.2003-01.org.example:{name}"), portal: "192.168.1.5:3260".into() };
    iscsi::made_up::session(&pc, 3, &target("music"), &["sdh"]);
    pc.answers(|cmd| {
        Some(match cmd {
            ["lsblk", ..] => (0, LSBLK.into()),
            ["udisksctl" | "smartctl" | "cryptsetup" | "ddrescue" | "mdadm" | "iscsiadm" | "mkfs.ext4" | "mkfs.btrfs" | "photorec" | "testdisk"] => {
                (0, String::new())
            }
            ["dnf", ..] => (0, "dnf5 version 5.2.0".into()),
            _ => return None,
        })
    })
}

fn page(name: &'static str) -> Rig {
    let mut rig = rig_with(made, 1120.0, 1000.0);
    rig.app().go_to(name);
    rig.read("the page has looked", |lines| !lines.is_empty());
    rig
}

fn mark(rig: &Rig, name: &str) -> String {
    disk::one(&rig.pc, name).unwrap().mark
}

fn word(text: &str) -> String {
    base64::encode(text.as_bytes())
}

/// The first of two questions is answered.
fn sure(rig: &mut Rig) {
    rig.answer("y");
    rig.asks("Delete it for good?");
}

/// Answers with yes, and waits until the helper was asked for exactly this.
fn does(rig: &mut Rig, line: &str) {
    rig.answer("y");
    let helper = rig.helper.clone();
    let line = line.to_string();
    rig.until("the helper was asked", |_| helper.asked().contains(&line));
    rig.idle();
}

#[test]
fn a_drive_is_encrypted() {
    let mut rig = page("DRIVES");
    rig.picture("drives1");
    rig.choose("system (sda1)");
    rig.press("Encrypt…");
    assert!(rig.sees("The system uses it, at /. A drive can't be encrypted while the system runs from it. That is chosen when Linux is installed."));
    rig.choose("Example Disk (sdb), 28");
    rig.press("Encrypt…");
    rig.write("Name of the drive", "Secrets");
    rig.write("New password", "correct horse");
    rig.write("New password again", "correct house");
    rig.picture("drives2");
    rig.press("Go on…");
    assert!(rig.sees("The two passwords aren't the same."));
    rig.write("New password again", "correct horse");
    rig.press("Go on…");
    rig.asks("Encrypt Example Disk (sdb)?");
    assert!(rig.warned("Photos (sdb1): ext4, 1.0 GB of 28.6 GB in use"), "{}", rig.output());
    rig.picture("drives3");
    let line = format!("encrypt sdb {} ext4 {} {}", mark(&rig, "sdb"), word("Secrets"), word("correct horse"));
    sure(&mut rig);
    assert!(rig.helper.asked().is_empty(), "it is asked for twice");
    does(&mut rig, &line);
    assert!(rig.keeps_unseen(&["correct horse"]) > 0, "the history is written");
}

#[test]
fn the_passwords_of_a_drive() {
    let mut rig = page("DRIVES");
    rig.choose("Photos (sdb1)");
    assert!(!rig.can_use("Passwords…"));
    rig.choose("sdc1");
    rig.press("Passwords…");
    rig.write("Password of the drive", "old words");
    rig.write("New password", "new words here");
    rig.write("New password again", "new words here");
    rig.picture("drives4");
    rig.press("Go on…");
    rig.asks("Change the password of sdc1?");
    let line = format!("drive-password change sdc1 {} {} {}", mark(&rig, "sdc1"), word("old words"), word("new words here"));
    does(&mut rig, &line);
    rig.choose("sdc1");
    rig.press("Passwords…");
    rig.take("What to do", "Remove a password");
    assert!(!rig.sees("New password again"));
    rig.write("Password that goes", "old words");
    rig.write("One that stays", "new words here");
    rig.press("Go on…");
    rig.asks("Remove a password of sdc1?");
    let line = format!("drive-password remove sdc1 {} {} {}", mark(&rig, "sdc1"), word("old words"), word("new words here"));
    does(&mut rig, &line);
    assert!(rig.keeps_unseen(&["old words", "new words here"]) > 0, "the history is written");
}

#[test]
fn the_data_of_a_failing_drive() {
    let mut rig = page("DRIVES");
    rig.choose("Example Disk (sdb), 28");
    rig.press("Rescue its data…");
    rig.picture("drives5");
    rig.take("Copy it to", "This drive, which is erased: sdf, 57.3 GB");
    rig.press("Go on…");
    rig.asks("Copy Example Disk (sdb) with ddrescue?");
    assert!(rig.warned("sdf, 57.3 GB"), "{}", rig.output());
    let line = format!("rescue sdb {} drive sdf {}", mark(&rig, "sdb"), mark(&rig, "sdf"));
    rig.helper.hold(&line);
    sure(&mut rig);
    rig.answer("y");
    rig.until("it copies", |app| app.bridge.stop_words().as_deref() == Some("Stop the copy"));
    rig.frames(2);
    assert!(!rig.helper.cancelled.load(Ordering::SeqCst));
    rig.press("Stop the copy");
    assert!(rig.helper.cancelled.load(Ordering::SeqCst), "the helper hears of it");
    rig.idle();
    assert!(rig.helper.asked().contains(&line));
    // into a file, which is chosen first
    rig.choose("Example Disk (sdb), 28");
    rig.press("Rescue its data…");
    rig.take("Copy it to", "A file on another drive");
    rig.press("Go on…");
    rig.until("the picker is there", |app| !app.sheets.is_empty());
    rig.idle();
    rig.frames(3);
    rig.picture("drives6");
    rig.press("Choose");
    // 28 GB fit on some PCs that run this test, and not on others
    let answered = |rig: &Rig| rig.sees("The file needs 28.6 GB") || rig.output().contains("~/sdb.img");
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !answered(&rig) {
        assert!(std::time::Instant::now() < end, "{}", rig.output());
        std::thread::sleep(std::time::Duration::from_millis(5));
        rig.frames(1);
    }
}

#[test]
fn deleted_files_are_looked_for() {
    let mut rig = page("RECOVER FILES");
    rig.picture("recover1");
    let lines = rig.lines();
    assert!(lines.iter().any(|l| l.starts_with("Photos (sdb1), ext4") && l.contains("Good, if little was written since")), "{lines:#?}");
    assert!(lines.iter().any(|l| l.contains("sdc1") && l.contains("None while it is locked")), "{lines:#?}");
    rig.choose("Photos (sdb1), ext4");
    assert!(!rig.can_use("Look for lost partitions…"), "that is for a whole drive");
    rig.press("Recover deleted files…");
    rig.frames(2);
    rig.picture("recover2");
    for kind in
        ["Pictures: JPG, PNG, GIF, RAW… (HEIC and WebP come with the videos)", "Videos: MP4, MKV, AVI…", "Music and sound: MP3, FLAC, OGG…", "Documents: Word, Excel, OpenDocument, PDF"]
    {
        rig.press(kind);
    }
    rig.press("Choose where they go…");
    assert!(rig.sees("Tick at least one kind of file."));
    rig.press("Pictures: JPG, PNG, GIF, RAW… (HEIC and WebP come with the videos)");
    rig.press("Choose where they go…");
    rig.until("the picker is there", |app| !app.sheets.is_empty());
    rig.idle();
    rig.frames(3);
    rig.press("Choose");
    rig.asks("Recover files from Photos (sdb1)?");
    let said = rig.output();
    assert!(said.contains("no names and no folders any more") && said.contains("They go into a new folder in ~"), "{said}");
    let line = format!("recover-files drive sdb1 {} free pictures {}", mark(&rig, "sdb1"), word("/home/alex"));
    rig.helper.hold(&line);
    rig.answer("y");
    rig.until("it searches", |app| app.bridge.stop_words().as_deref() == Some("Stop the search"));
    rig.press("Stop the search");
    rig.idle();
    assert!(rig.helper.asked().contains(&line));
}

#[test]
fn a_lost_partition_is_found_and_put_back() {
    let mut rig = page("RECOVER FILES");
    rig.choose("sdf, 57");
    rig.press("Look for lost partitions…");
    rig.take("Which search", "Deep: all of the drive. Up to many hours");
    rig.press("Go on…");
    rig.asks("Look for lost partitions on sdf?");
    let mark = mark(&rig, "sdf");
    let line = format!("find-partitions sdf {mark} deep");
    let found = format!("1048576 314572800 vfat {}", word("MY PICTURES"));
    rig.helper.news.lock().unwrap().insert(line, vec![("FOUND".into(), found)]);
    rig.answer("y");
    rig.idle();
    rig.read("the partition is there", |lines| lines.iter().any(|l| l.starts_with("MY PICTURES, vfat, 300.0 MB, 1.0 MB behind the start of")));
    assert!(rig.sees("1 partition was found that isn't in the table of its drive."));
    rig.choose("MY PICTURES, vfat");
    rig.picture("recover3");
    rig.press("Put it back…");
    rig.asks("Put the partition MY PICTURES back?");
    assert!(rig.output().contains("gets a line for it again"));
    let line = format!("put-partition-back sdf {mark} 1048576 314572800");
    does(&mut rig, &line);
}

#[test]
fn what_is_mounted_at_each_start() {
    let mut rig = page("AT EACH START");
    rig.picture("atstart1");
    let lines = rig.lines();
    assert!(lines.iter().any(|l| l.starts_with("system (sda1), /, ext4, defaults")), "{lines:#?}");
    rig.choose("UUID=9999-00, /mnt/old");
    rig.press("Turn off…");
    rig.asks("Don't mount /mnt/old at the start any more?");
    let old = "UUID=9999-00 /mnt/old ext4 nofail,noatime 0 2";
    does(&mut rig, &format!("fstab off {}", word(old)));
    rig.choose("UUID=9999-00, /mnt/old");
    rig.press("Change…");
    rig.write("Options", "noatime");
    rig.press("Go on…");
    rig.until_sees("The option nofail has to stay.");
    rig.write("Options", "nofail,ro");
    rig.press("Go on…");
    rig.asks("Change how /mnt/old is mounted?");
    does(&mut rig, &format!("fstab change {} {}", word(old), word("UUID=9999-00 /mnt/old ext4 nofail,ro 0 2")));
    // a new one, from here
    rig.press("Add a drive…");
    rig.take("Drive", "Photos (sdb1), ext4, 1.0 GB of 28.6 GB in use");
    rig.press("Go on…");
    rig.until_sees("Mount Photos (sdb1) at each start");
    rig.picture("atstart2");
    rig.press("Go on…");
    rig.asks("Mount Photos (sdb1) at each start?");
    let new = "UUID=3333-44 /mnt/Photos ext4 nofail,x-systemd.device-timeout=10s,nosuid,nodev 0 2";
    assert!(rig.output().contains(new), "{}", rig.output());
    rig.picture("atstart3");
    let line = format!("fstab add sdb1 {} {} mine", mark(&rig, "sdb1"), word(new));
    does(&mut rig, &line);
    // and from the list of drives
    rig.app().go_to("DRIVES");
    rig.read("the drives are there", |lines| lines.len() > 3);
    rig.choose("files (md0)");
    rig.press("Mount at each start…");
    rig.until_sees("Mount files (md0) at each start");
    assert_eq!(rig.app().pages.in_view("DRIVES"), "AT EACH START");
    rig.write("Folder", "/home");
    rig.press("Go on…");
    rig.until_sees("Take a folder below /mnt, /media or /srv");
}

/// On many systems, only root can read the list of the encrypted drives.
#[test]
fn a_file_that_only_root_can_read() {
    let made = |pc: Pc| {
        let pc = made(pc);
        std::fs::create_dir_all(pc.path("/etc/crypttab")).unwrap();
        pc
    };
    let mut rig = rig_with(made, 1120.0, 1000.0);
    rig.app().go_to("AT EACH START");
    rig.until_sees("The file /etc/crypttab can't be read, so its lines are missing here:");
    assert!(rig.lines().iter().any(|l| l.starts_with("UUID=9999-00, /mnt/old")));
}

#[test]
fn raids() {
    let mut rig = page("RAID");
    rig.picture("raid1");
    let lines = rig.lines();
    assert!(lines.iter().any(|l| l.starts_with("md0, Whole, RAID 1: the same on each drive, 2.0 GB of each drive")), "{lines:#?}");
    let of_raid = raid::one(&rig.pc, "md0").unwrap().mark;
    rig.choose("sdd1: Example Disk (sdd), Works");
    rig.press("Take the drive out…");
    rig.asks("Take sdd1 out of the RAID md0?");
    assert!(rig.warned("no other drive may break"));
    does(&mut rig, &format!("raid out md0 {of_raid} sdd1 -"));
    rig.choose("md0, Whole");
    rig.press("Check it…");
    rig.asks("Check the RAID md0?");
    does(&mut rig, &format!("raid check md0 {of_raid}"));
    rig.choose("md0, Whole");
    rig.press("Add a drive…");
    assert!(rig.sees("It is erased for that."));
    rig.take("Drive", "sdf, 57.3 GB");
    rig.press("Go on…");
    rig.asks("Add sdf to the RAID md0?");
    let line = format!("raid add md0 {of_raid} sdf {}", mark(&rig, "sdf"));
    sure(&mut rig);
    does(&mut rig, &line);
    rig.choose("md0, Whole");
    rig.press("Delete it…");
    rig.asks("Delete the RAID md0?");
    assert!(rig.warned("nothing brings back"));
    rig.answer("n");
    rig.idle();
    rig.press("New RAID…");
    rig.write("Name", "backup");
    rig.press("Go on…");
    rig.until_sees("This kind needs at least 2 drives.");
    rig.press("sdf, 57.3 GB");
    rig.press("sdg, 57.3 GB");
    rig.picture("raid2");
    rig.press("Go on…");
    rig.asks("Make the RAID backup?");
    rig.picture("raid3");
    let line = format!("raid new backup 1 ext4 sdf {} sdg {}", mark(&rig, "sdf"), mark(&rig, "sdg"));
    sure(&mut rig);
    does(&mut rig, &line);
}

#[test]
fn drives_of_a_server() {
    let mut rig = page("SERVER DRIVES");
    assert!(rig.lines().iter().any(|l| l.starts_with("iqn.2003-01.org.example:music, 192.168.1.5:3260, Connected: sdh")), "{:#?}", rig.lines());
    rig.helper.say(
        "look-iscsi",
        0,
        &[
            "name iqn.1994-05.com.example:pc",
            "iqn.2003-01.org.example:music 192.168.1.5:3260 start",
            "iqn.2003-01.org.example:files 192.168.1.5:3260 -",
        ],
    );
    rig.press("Show the rest, with your password…");
    rig.read("all are there", |lines| lines.iter().any(|l| l.starts_with("iqn.2003-01.org.example:files, 192.168.1.5:3260, Not connected, No")));
    assert!(rig.sees("The servers know this PC as iqn.1994-05.com.example:pc."));
    rig.idle();
    rig.choose("iqn.2003-01.org.example:files");
    rig.press("Connect…");
    rig.write("Name", "alex");
    rig.write("Password", "secret words");
    rig.press("Connect at each start of the PC");
    rig.picture("iscsi1");
    rig.press("Go on…");
    rig.asks("Connect the drives iqn.2003-01.org.example:files?");
    let line = format!("iscsi in iqn.2003-01.org.example:files 192.168.1.5:3260 start {} {}", word("alex"), word("secret words"));
    does(&mut rig, &line);
    assert!(rig.keeps_unseen(&["secret words"]) > 0, "the history is written");
    rig.press("Look on a server…");
    rig.write("Address of the server", "not an address");
    rig.press("Look…");
    assert!(rig.sees("Type the address of the server"));
    rig.write("Address of the server", "nas.local");
    rig.press("Look…");
    rig.asks("Look for drives on nas.local:3260?");
    does(&mut rig, "iscsi find nas.local:3260");
}

#[test]
fn programs_that_are_missing() {
    let mut rig = rig_with(
        |pc| {
            alive(&pc);
            stick::made_up::drive(&pc, "sdb", "ata2", 60_062_500, 1);
            pc.answers(|cmd| {
                Some(match cmd {
                    ["lsblk", ..] => (0, LSBLK.into()),
                    ["apt-get" | "apt", ..] => (0, String::new()),
                    _ => return None,
                })
            })
        },
        1120.0,
        900.0,
    );
    rig.app().go_to("DRIVES");
    rig.read("the drives are there", |lines| lines.len() > 3);
    rig.choose("Example Disk (sdb), 28");
    rig.press("Encrypt…");
    rig.frames(2);
    assert!(rig.sees("Encrypting a drive needs cryptsetup: "));
    rig.press("Rescue its data…");
    assert!(rig.sees("Copying a failing drive needs ddrescue: "));
    rig.app().go_to("RAID");
    rig.until_sees("RAIDs need the program mdadm, and it isn't installed.");
    rig.app().go_to("RECOVER FILES");
    rig.until_sees("This page needs PhotoRec and TestDisk, and they aren't installed.");
    rig.app().go_to("SERVER DRIVES");
    rig.until_sees("iSCSI needs the program iscsiadm, and it isn't installed.");
    rig.picture("iscsi2");
}
