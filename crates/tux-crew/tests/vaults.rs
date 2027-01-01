// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view VeraCrypt of the page Drives, with a program that asks the same things as the real one.

mod common;

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;

use common::{Rig, rig_with};
use crew::secret::Secret;
use crew::vaults::{Key, WEBSITE};
use crew::{base64, stick, veracrypt};
use egui::Key as Press;

const PASS: &str = "correct horse battery";
const INNER: &str = "staple in the rain";
const PIM: &str = "4711";

const LSBLK: &str = r#"{"blockdevices": [
    {"path":"/dev/sda","type":"disk","size":2000000000000,"children":[{"path":"/dev/sda1","type":"part","size":1999000000000,"fstype":"ext4","mountpoints":["/"]}]},
    {"path":"/dev/sdb","type":"disk","size":30752000000,"model":"Example Disk","children":[{"path":"/dev/sdb1","type":"part","size":30750000000}]}]}"#;

fn page(there: bool, drives: bool) -> Rig {
    let mut rig = rig_with(
        |pc| {
            fs::create_dir_all(pc.home.join("Documents")).unwrap();
            if drives {
                stick::made_up::drive(&pc, "sda", "ata1", 3_906_250_000, 1);
                stick::made_up::drive(&pc, "sdb", "ata2", 60_062_500, 1);
                stick::made_up::mounts(&pc, &[]);
            }
            if there {
                let file = pc.put("/usr/bin/veracrypt", format!("#!/bin/sh\n{}\n", veracrypt::made_up::LIKE_VERACRYPT));
                fs::set_permissions(file, Permissions::from_mode(0o755)).unwrap();
                pc.put("/usr/bin/veracrypt.root", "");
                pc.put("/usr/bin/veracrypt.pass", PASS);
            }
            let bin = pc.path("/usr/bin");
            let pc = pc.answers(move |cmd| match cmd {
                ["dnf", ..] => Some((0, "dnf5 version 5.2.0".into())),
                ["lsblk", ..] if drives => Some((0, LSBLK.into())),
                ["mkfs.ext4" | "mkfs.exfat"] => Some((0, String::new())),
                _ => None,
            });
            if there { pc.looking_in(&[bin]) } else { pc }
        },
        1120.0,
        1000.0,
    );
    rig.app().go_to("VERACRYPT");
    rig.read("the page has looked", |_| true);
    rig.until("it is done", |app| app.bridge.free());
    rig.frames(4);
    rig
}

/// Chooses a file in the picker.
fn take_file(rig: &mut Rig, folder: &str, name: &str, button: &str) {
    rig.until("the picker is there", |app| !app.sheets.is_empty());
    let path = rig.pc.home.join(folder).display().to_string();
    rig.frames(20);
    rig.write("Folder", &path);
    rig.key(Press::Enter);
    if button == "Save" {
        rig.frames(20);
        rig.write("Name", name);
    } else {
        rig.until_sees(name);
        rig.choose(name);
    }
    rig.until_usable(button);
    rig.press(button);
    rig.until("the picker is gone", |app| app.sheets.is_empty());
    rig.frames(4);
}

fn word(password: &str, pim: &str, files: &[String]) -> String {
    Key { password: Secret::new(password), pim: Secret::new(pim), files: files.to_vec() }.word()
}

fn of(rig: &Rig, path: &str) -> String {
    base64::encode(rig.pc.home.join(path).to_str().unwrap().as_bytes())
}

/// What the program got to read.
fn read(rig: &Rig) -> String {
    let file = rig.pc.path("/usr/bin/veracrypt.read");
    let text = fs::read_to_string(&file).unwrap_or_default();
    let _ = fs::remove_file(file);
    text
}

#[test]
fn without_the_program() {
    let mut rig = page(false, false);
    assert!(rig.sees("This needs the program VeraCrypt. It isn't installed.") && !rig.can_use("New volume…"));
    rig.press("Open its website");
    assert_eq!(rig.app().bridge.opened, [WEBSITE]);
}

#[test]
fn a_file_is_opened_and_closed() {
    let mut rig = page(true, false);
    assert!(rig.sees("No volume is open.") && !rig.buttons().contains(&"Close all…".to_string()));
    fs::write(rig.pc.home.join("Documents/old.hc"), "x").unwrap();
    fs::write(rig.pc.home.join("Documents/my key"), "x").unwrap();
    rig.press("Open a volume…");
    take_file(&mut rig, "Documents", "old.hc", "Open");
    rig.until_sees("Open old.hc");
    rig.press("Open");
    rig.until_sees("Type the password first.");
    rig.write("Password", PASS);
    rig.write("PIM", PIM);
    rig.press("Add a file: Keyfiles");
    take_file(&mut rig, "Documents", "my key", "Open");
    rig.take("How", "Protect the hidden volume in it");
    rig.write("Password of the hidden volume", INNER);
    rig.picture("veracrypt-open");
    let keyfile = rig.pc.home.join("Documents/my key").display().to_string();
    let (path, full) = (of(&rig, "Documents/old.hc"), rig.pc.home.join("Documents/old.hc").display().to_string());
    rig.pc.put("/usr/bin/veracrypt.open", format!("Slot: 1\nVolume: {full}\nVirtual Device: /dev/mapper/veracrypt1\nMount Directory: /mnt/veracrypt1\nSize: 7.8 MiB\nType: Outer\nRead-Only: No\nHidden Volume Protected: Yes\nEncryption Algorithm: AES\nPKCS-5 PRF: HMAC-SHA-512\n"));
    rig.press("Open");
    rig.read("it is open", |lines| lines.iter().any(|line| line.starts_with("old.hc, /mnt/veracrypt1, 7.8 MiB, To read and write")));
    assert_eq!(rig.helper.asked(), [format!("vault-open {path} {} rw {}", word(PASS, PIM, std::slice::from_ref(&keyfile)), word(INNER, "", &[]))]);

    rig.choose("old.hc, ");
    assert!(rig.sees("AES, SHA-512") && rig.sees("The hidden volume in it is protected."));
    rig.picture("veracrypt");
    rig.press("Open its folder");
    assert_eq!(rig.app().bridge.opened, ["/mnt/veracrypt1"]);
    rig.choose("old.hc, ");
    rig.press("Close…");
    rig.asks("Close old.hc?");
    fs::remove_file(rig.pc.path("/usr/bin/veracrypt.open")).unwrap();
    rig.answer("y");
    rig.until_sees("No volume is open.");
    assert_eq!(rig.helper.asked().last().unwrap(), &format!("vault-close {path}"));
    // neither what opens it nor its name is kept
    fs::remove_file(rig.pc.home.join("Documents/old.hc")).unwrap();
    rig.keeps_unseen(&[PASS, PIM, INNER]);
    assert!(!rig.pc.home.join(".config/tux-crew").exists() || !kept(&rig).contains("old.hc"));
}

/// All that the app has written.
fn kept(rig: &Rig) -> String {
    let mut all = String::new();
    let mut folders = vec![rig.pc.home.clone()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap().flatten() {
            match entry.path() {
                path if path.is_dir() => folders.push(path),
                path => all += &String::from_utf8_lossy(&fs::read(path).unwrap()),
            }
        }
    }
    all
}

#[test]
fn a_new_one_in_a_file() {
    let mut rig = page(true, false);
    rig.press("New volume…");
    take_file(&mut rig, "Documents", "new.hc", "Save");
    rig.until_sees("A new volume in the file new.hc");
    rig.press("Make it…");
    rig.until_sees("Write the size with its unit, such as 500 MB or 20 GB.");
    rig.write("Size", "100 MB");
    rig.take("File system", "ext4: only for Linux");
    rig.write("Password", PASS);
    rig.write("The same once more", INNER);
    rig.press("Make it…");
    rig.until_sees("The two passwords aren't the same.");
    rig.write("The same once more", PASS);
    rig.picture("veracrypt-new");
    rig.press("Make it…");
    rig.asks("Make the volume new.hc?");
    assert!(rig.output().contains("Nobody can bring back its files without the password"), "{}", rig.output());
    rig.answer("n");
    rig.until("nothing is made", |app| app.bridge.free());
    // the second step only belongs to the first one
    rig.press("New keyfile…");
    take_file(&mut rig, "Documents", "my key", "Save");
    rig.until("there is a keyfile", |app| app.bridge.pc.home.join("Documents/my key").exists() && app.bridge.free());
    rig.frames(10);
    assert!(rig.helper.asked().is_empty());

    rig.press("New volume…");
    take_file(&mut rig, "Documents", "new.hc", "Save");
    rig.write("Size", "100 MB");
    rig.take("File system", "ext4: only for Linux");
    rig.write("Password", PASS);
    rig.write("The same once more", PASS);
    rig.press("Make it…");
    rig.asks("Make the volume new.hc?");
    rig.answer("y");
    let helper = rig.helper.clone();
    rig.until("it has its file system", |app| !helper.asked().is_empty() && app.bridge.free());
    assert_eq!(rig.helper.asked(), [format!("vault-fill {} {} ext4", of(&rig, "Documents/new.hc"), word(PASS, "", &[]))]);
    assert!(read(&rig).contains(&format!("Re-enter password={PASS}")));
    assert!(rig.keeps_unseen(&[PASS, INNER]) > 0);
}

/// A new one in a file, up to the question.
fn wants_new(rig: &mut Rig) {
    rig.press("New volume…");
    take_file(rig, "Documents", "new.hc", "Save");
    rig.write("Size", "100 MB");
    rig.take("File system", "ext4: only for Linux");
    rig.write("Password", PASS);
    rig.write("The same once more", PASS);
    rig.press("Make it…");
    rig.asks("Make the volume new.hc?");
}

#[test]
fn the_second_step_can_be_done_later() {
    let mut rig = page(true, false);
    wants_new(&mut rig);
    let fill = format!("vault-fill {} {} ext4", of(&rig, "Documents/new.hc"), word(PASS, "", &[]));
    rig.helper.say(&fill, 1, &["no password"]);
    rig.answer("y");
    rig.until_sees("The new volume has no file system yet, so nothing can be written to it.");
    rig.until_usable("Finish the new volume");
    assert_eq!(rig.helper.asked().len(), 1);
    rig.helper.say(&fill, 0, &[]);
    rig.press("Finish the new volume");
    rig.until_sees("No volume is open.");
    assert_eq!(rig.helper.asked(), [fill.clone(), fill]);
    assert!(!rig.buttons().contains(&"Finish the new volume".to_string()));
    assert!(rig.keeps_unseen(&[PASS]) > 0);
}

#[test]
fn a_file_that_is_there_stays() {
    let mut rig = page(true, false);
    fs::write(rig.pc.home.join("Documents/old.hc"), "x").unwrap();
    rig.press("New volume…");
    rig.until("the picker is there", |app| !app.sheets.is_empty());
    rig.frames(20);
    let folder = rig.pc.home.join("Documents");
    rig.write("Folder", folder.to_str().unwrap());
    rig.key(Press::Enter);
    rig.until_sees("old.hc");
    rig.write("Name", "old.hc");
    rig.press("Save");
    rig.until_sees("There is something of that name already: ");
    assert!(!rig.output().contains("Replace it?"));
}

#[test]
fn another_password_and_a_copy_of_the_header() {
    let mut rig = page(true, false);
    fs::write(rig.pc.home.join("Documents/old.hc"), "x").unwrap();
    rig.press("Change a password…");
    take_file(&mut rig, "Documents", "old.hc", "Open");
    rig.write("Password now", PASS);
    rig.write("New password", INNER);
    rig.write("The same once more", INNER);
    rig.take("Hash", "SHA-256");
    rig.picture("veracrypt-password");
    rig.press("Go on…");
    rig.asks("Change the password of old.hc?");
    rig.answer("y");
    rig.idle();
    assert!(read(&rig).contains(&format!("Enter new password={INNER}")) && rig.output().contains("--new-hash=SHA-256"));

    rig.press("Header…");
    take_file(&mut rig, "Documents", "old.hc", "Open");
    rig.write("Password", PASS);
    rig.take("What kind", "There is a hidden volume in it");
    rig.write("Password of the hidden volume", INNER);
    rig.picture("veracrypt-header");
    rig.press("Go on…");
    take_file(&mut rig, "Documents", "old.header", "Save");
    rig.asks("Save the header of old.hc?");
    rig.answer("y");
    rig.idle();
    assert_eq!(fs::read_to_string(rig.pc.home.join("Documents/old.header")).unwrap(), "HEADER\n");
    assert!(read(&rig).contains(&format!("Enter password for the hidden volume={INNER}")));

    rig.press("Header…");
    take_file(&mut rig, "Documents", "old.hc", "Open");
    rig.take("What to do", "Bring it back, from the copy that the volume has at its end");
    rig.write("Password", PASS);
    rig.press("Go on…");
    rig.asks("Bring back the header of old.hc?");
    rig.answer("y");
    rig.idle();
    assert!(read(&rig).starts_with("Select=1") && rig.keeps_unseen(&[PASS, INNER]) > 0);
}

#[test]
fn all_that_are_open_are_closed() {
    let mut rig = page(true, false);
    let about = |nr: u8, path: &str| {
        format!(
            "Slot: {nr}\nVolume: {path}\nVirtual Device: /dev/mapper/veracrypt{nr}\nMount Directory: /media/veracrypt{nr}\nSize: 7.8 MiB\nType: Normal\nRead-Only: No\nHidden Volume Protected: No\nEncryption Algorithm: AES\nPKCS-5 PRF: HMAC-SHA-512\n\n"
        )
    };
    rig.pc.put("/usr/bin/veracrypt.open", about(1, "/srv/a.hc") + &about(2, "/srv/b.hc"));
    rig.press("Rescan");
    rig.until_usable("Close all…");
    rig.press("Close all…");
    rig.asks("Close all volumes of VeraCrypt?");
    rig.answer("y");
    rig.idle();
    assert_eq!(rig.helper.asked(), [format!("vault-close {} {}", base64::encode(b"/srv/a.hc"), base64::encode(b"/srv/b.hc"))]);
}

#[test]
fn on_a_drive() {
    let mut rig = page(true, true);
    rig.press("Open a volume…");
    rig.until_sees("Where is the volume?");
    rig.take("Place", "sdb1, 28.6 GB");
    rig.press("Go on…");
    rig.until_sees("Open sdb1");
    rig.write("Password", PASS);
    rig.take("How", "Only to read");
    rig.press("Open");
    let helper = rig.helper.clone();
    rig.until("it is opened", |app| !helper.asked().is_empty() && app.bridge.free());
    assert_eq!(rig.helper.asked(), [format!("vault-open {} {} ro -", base64::encode(b"/dev/sdb1"), word(PASS, "", &[]))]);

    rig.press("New volume…");
    rig.until_sees("Where does the new volume go?");
    rig.take("Place", "This drive, which is erased: Example Disk (sdb), 28.6 GB");
    rig.press("Go on…");
    rig.until_sees("A new volume on Example Disk (sdb)");
    rig.take("What kind", "One with a hidden volume in it");
    rig.write("Password", PASS);
    rig.write("The same once more", PASS);
    rig.write("Size of the hidden volume", "10 GB");
    rig.write("Password of the hidden volume", PASS);
    rig.picture("veracrypt-drive");
    rig.press("Make it…");
    rig.until_sees("The hidden volume needs another password than the one around it.");
    // VeraCrypt uses this PIM by itself, so it is the same key
    rig.write("PIM", "485");
    rig.press("Make it…");
    rig.until_sees("The hidden volume needs another password than the one around it.");
    rig.write("Password of the hidden volume", INNER);
    rig.press("Make it…");
    rig.until_sees("The hidden volume: The two passwords aren't the same.");
}
