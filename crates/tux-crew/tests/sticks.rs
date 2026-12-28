// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view Write a USB stick of the page Drives, with made-up drives. Nothing real is ever written to.

mod common;

use common::{Rig, alive, rig_with};
use crew::pc::Pc;
use crew::stick::{self, made_up};

const LSBLK: &str = r#"{"blockdevices": [
    {"path":"/dev/sda","type":"disk","size":2000000000000,"model":"Example Disk","tran":"sata","children":[
      {"path":"/dev/sda1","type":"part","size":1999000000000,"fstype":"ext4","label":"system","mountpoints":["/"],"fsused":"900000000000"}]},
    {"path":"/dev/sdb","type":"disk","size":30752000000,"tran":"usb","children":[
      {"path":"/dev/sdb1","type":"part","size":30750000000,"fstype":"vfat","label":"PHOTOS","mountpoints":["/run/media/alex/PHOTOS"],"fsused":"1073741824"}]},
    {"path":"/dev/sdc","type":"disk","size":15376000000,"tran":"usb","children":[
      {"path":"/dev/sdc1","type":"part","size":15375000000,"fstype":"ext4","label":"boot","mountpoints":["/boot"]}]}]}"#;

fn image(starts: bool) -> Vec<u8> {
    let mut bytes = vec![0; 2 << 20];
    bytes[0x8001..0x8006].copy_from_slice(b"CD001");
    if starts {
        bytes[510..512].copy_from_slice(&[0x55, 0xaa]);
    }
    bytes
}

fn made(pc: Pc) -> Pc {
    alive(&pc);
    made_up::drive(&pc, "sda", "ata1", 3_906_250_000, 1);
    made_up::drive(&pc, "sdb", "usb1/1-4/1-4:1.0", 60_062_500, 1);
    made_up::drive(&pc, "sdc", "usb1/1-5/1-5:1.0", 30_031_250, 1);
    made_up::mounts(&pc, &[("8:17", "/dev/sdb1", "/run/media/alex/PHOTOS"), ("8:33", "/dev/sdc1", "/boot")]);
    pc.put("/home/alex/Downloads/linux.iso", image(true));
    pc.put("/home/alex/Downloads/windows.iso", image(false));
    pc.programs(&[("lsblk", 0, LSBLK)])
}

fn page() -> Rig {
    let mut rig = rig_with(made, 1120.0, 800.0);
    rig.app().go_to("WRITE A USB STICK");
    rig.until_sees("SanDisk Ultra Fit (sdb)");
    rig
}

fn choose(rig: &mut Rig, name: &str) {
    rig.press("Choose the image…");
    rig.until("the picker is there", |app| !app.sheets.is_empty());
    rig.until_sees(name);
    rig.choose(name);
    rig.press("Open");
    rig.frames(3);
}

fn line(rig: &Rig) -> String {
    let path = rig.pc.path("/home/alex/Downloads/linux.iso");
    let mark = stick::one(&rig.pc, "sdb").unwrap().mark;
    format!("write-stick sdb {mark} 2097152 {}", crew::base64::encode(path.to_str().unwrap().as_bytes()))
}

#[test]
fn nothing_is_written_before_two_questions() {
    let mut rig = page();
    assert!(!rig.sees("Example Disk") && !rig.sees("(sda)"), "a drive that is built in is never offered");
    assert!(rig.sees("No image is chosen yet."));
    rig.choose("SanDisk Ultra Fit (sdb)");
    assert!(!rig.can_use("Erase and write…"));
    choose(&mut rig, "windows.iso");
    rig.until_sees("Media Creation Tool");
    choose(&mut rig, "linux.iso");
    rig.until_sees("The image: ~/Downloads/linux.iso, 2.0 MB.");
    // what the system uses is there, says why, and can't be chosen
    rig.choose("SanDisk Ultra Fit (sdc)");
    assert!(rig.sees("The system uses it, at /boot.") && !rig.can_use("Erase and write…"));
    rig.choose("SanDisk Ultra Fit (sdb)");
    rig.picture("sticks");
    let line = line(&rig);
    rig.helper.say(&line, 0, &["The drive has the whole image."]);
    rig.press("Erase and write…");
    rig.asks("Erase SanDisk Ultra Fit (sdb) and write linux.iso to it?");
    let said = rig.output();
    assert!(said.contains("The whole drive is erased") && said.contains("PHOTOS (sdb1): vfat, 1.0 GB of 28.6 GB in use"), "{said}");
    rig.picture("sticks-question");
    rig.answer("y");
    rig.asks("Delete it for good?");
    rig.answer("n");
    rig.idle();
    assert!(rig.helper.asked().is_empty(), "{:?}", rig.helper.asked());
    rig.press("Erase and write…");
    rig.asks("Erase SanDisk Ultra Fit (sdb) and write linux.iso to it?");
    rig.answer("y");
    rig.asks("Delete it for good?");
    rig.answer("y");
    rig.idle();
    assert_eq!(rig.helper.asked(), [line]);
    assert!(rig.output().contains("The drive has the whole image."));
}

#[test]
fn another_stick_in_its_place_is_noticed() {
    let mut rig = page();
    choose(&mut rig, "linux.iso");
    rig.until_sees("The image: ~/Downloads/linux.iso");
    rig.choose("SanDisk Ultra Fit (sdb)");
    rig.pc.put("/sys/block/sdb/diskseq", "300\n");
    if rig.can_use("Erase and write…") {
        rig.press("Erase and write…");
        rig.until_sees("another one is in its place");
    }
    assert!(rig.helper.asked().is_empty());
    // it goes, and the list says so by itself
    std::fs::remove_file(rig.pc.path("/sys/block/sdb")).unwrap();
    std::fs::remove_file(rig.pc.path("/sys/block/sdc")).unwrap();
    rig.press("Rescan");
    rig.until_sees("No USB stick or memory card is plugged in.");
}

#[test]
fn writing_can_be_stopped() {
    let mut rig = page();
    choose(&mut rig, "linux.iso");
    rig.until_sees("The image: ~/Downloads/linux.iso");
    rig.choose("SanDisk Ultra Fit (sdb)");
    let line = line(&rig);
    rig.helper.say(&line, 6, &["The drive has only a part of the image now."]);
    rig.helper.hold(&line);
    rig.press("Erase and write…");
    rig.asks("Erase SanDisk Ultra Fit (sdb) and write linux.iso to it?");
    rig.answer("y");
    rig.asks("Delete it for good?");
    rig.answer("y");
    rig.until("it writes", |app| app.bridge.stop_words().as_deref() == Some("Stop writing"));
    rig.frames(2);
    rig.press("Stop writing");
    rig.helper.go_on();
    rig.idle();
    assert!(rig.helper.cancelled.load(std::sync::atomic::Ordering::SeqCst));
    assert!(rig.output().contains("only a part of the image now"), "{}", rig.output());
}

#[test]
fn stopped_at_the_password_window() {
    let mut rig = page();
    choose(&mut rig, "linux.iso");
    rig.until_sees("The image: ~/Downloads/linux.iso");
    rig.choose("SanDisk Ultra Fit (sdb)");
    rig.helper.hold(common::PASSWORD);
    rig.press("Erase and write…");
    rig.asks("Erase SanDisk Ultra Fit (sdb) and write linux.iso to it?");
    rig.answer("y");
    rig.asks("Delete it for good?");
    rig.answer("y");
    rig.until("it waits for the password", |app| app.bridge.job.is_some());
    rig.frames(2);
    rig.press("Stop");
    rig.helper.go_on();
    rig.idle();
    assert!(rig.helper.asked().is_empty(), "{:?}", rig.helper.asked());
}

/// From the checked download to the stick, and back.
#[test]
fn a_right_download_leads_here() {
    let sum = {
        use std::fmt::Write;
        let bytes = <sha2::Sha256 as sha2::Digest>::digest(image(true));
        bytes.iter().fold(String::new(), |mut all, b| {
            let _ = write!(all, "{b:02x}");
            all
        })
    };
    let said = format!("{sum}  linux.iso\n");
    let mut rig = rig_with(move |pc| made(pc).programs(&[("lsblk", 0, LSBLK), ("sha256sum", 0, &said)]), 1120.0, 800.0);
    rig.app().go_to("VIRUS SCAN");
    rig.until("it has looked", |app| app.bridge.free());
    rig.frames(3);
    assert!(!rig.buttons().iter().any(|name| name == "Write it to a USB stick…"));
    rig.app().go_to("WRITE A USB STICK");
    rig.until_sees("SanDisk Ultra Fit (sdb)");
    choose(&mut rig, "linux.iso");
    rig.until_sees("The image: ~/Downloads/linux.iso");
    rig.press("Check the image…");
    rig.until_sees("No checksum or signature lies next to this file.");
    rig.write("Checksum from the website", &sum);
    rig.press("Check it");
    rig.until_sees("Write it to a USB stick…");
    rig.idle();
    let file = rig.pc.path("/home/alex/Downloads/linux.iso");
    let was = std::fs::read(&file).unwrap();
    std::fs::write(&file, "something else").unwrap();
    rig.press("Write it to a USB stick…");
    rig.until_sees("This file isn't the one that was checked any more. Check it again first.");
    std::fs::write(&file, was).unwrap();
    rig.press("Check a download…");
    rig.until_sees("Check this download");
    rig.choose("linux.iso");
    rig.press("Open");
    rig.until_sees("Checksum from the website");
    rig.write("Checksum from the website", &sum);
    rig.press("Check it");
    rig.until("it is checked again", |app| app.bridge.out.text().matches("\n\nThe checksum is right.").count() == 2);
    rig.idle();
    rig.frames(3);
    rig.press("Write it to a USB stick…");
    rig.until("the other view is there", |app| app.pages.in_view("DRIVES") == "WRITE A USB STICK");
    rig.until_sees("The image: ~/Downloads/linux.iso, 2.0 MB.");
}
