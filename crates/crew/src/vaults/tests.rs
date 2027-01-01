// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.

use std::fs;

use crew_base::secret::Secret;
use crew_base::stick::made_up;
use crew_base::veracrypt::made_up::LIKE_VERACRYPT;

use super::*;
use crate::cleanup::made_up::Home;

const PASS: &str = "a long and fine one";
const INNER: &str = "the one inside of it";

const LSBLK: &str = r#"{"blockdevices": [
    {"path":"/dev/sda","type":"disk","size":2000000000000,"children":[{"path":"/dev/sda1","type":"part","size":1999000000000,"fstype":"ext4","mountpoints":["/"]}]},
    {"path":"/dev/sdb","type":"disk","size":30752000000,"model":"Example Disk","children":[
      {"path":"/dev/sdb1","type":"part","size":20000000000},
      {"path":"/dev/sdb2","type":"part","size":1000000},
      {"path":"/dev/sdb4","type":"part","size":1048576},
      {"path":"/dev/sdb3","type":"part","size":9000000000,"fstype":"vfat"}]}]}"#;

fn key(password: &str, pim: &str, files: &[&str]) -> Key {
    Key { password: Secret::new(password), pim: Secret::new(pim), files: files.iter().map(|file| file.to_string()).collect() }
}

/// With a program that asks the same things as the real one.
fn pc() -> (Home, Pc) {
    let home = Home::new();
    for (name, text) in [("veracrypt", LIKE_VERACRYPT), ("mkfs.ext4", "")] {
        let file = home.pc.put(&format!("/usr/bin/{name}"), format!("#!/bin/sh\n{text}\n"));
        fs::set_permissions(file, Permissions::from_mode(0o755)).unwrap();
    }
    home.pc.put("/usr/bin/veracrypt.root", "");
    home.pc.put("/usr/bin/veracrypt.pass", PASS);
    let pc = home.pc.clone().looking_in(&[home.pc.path("/usr/bin")]);
    (home, pc)
}

fn run(pc: &Pc, fix: &Fix) -> (i32, String, String) {
    let mut lines: Vec<String> = vec![];
    let end = fix.job.as_ref().unwrap()(pc, &mut lines);
    (end.code, end.words.clone().unwrap_or_default(), lines.join("\n"))
}

/// What it got to read.
fn read(pc: &Pc) -> Vec<String> {
    let file = pc.path("/usr/bin/veracrypt.read");
    let text = fs::read_to_string(&file).unwrap_or_default();
    let _ = fs::remove_file(file);
    text.lines().map(String::from).collect()
}

fn plain(size: u64) -> Wish {
    Wish { kind: "fat".into(), cipher: "AES".into(), hash: "SHA-512".into(), size, ..Wish::default() }
}

/// A file in the home folder.
fn at(pc: &Pc, name: &str) -> String {
    pc.home.join(name).display().to_string()
}

const NAME: &str = "my files.hc";

fn file(pc: &Pc) -> Where {
    Where::File(at(pc, NAME).into())
}

#[test]
fn sizes_as_people_write_them() {
    let all = ["500 MB", "20 GB", "1.5g", "1,5 GiB", "2 TB", "12", "x", "", "-1 GB", "0 MB", "500 Mo"].map(size_of);
    assert_eq!(all, [500 * MB, 20 << 30, 3 << 29, 3 << 29, 2 << 40, 0, 0, 0, 0, 0, 500 * MB]);
}

#[test]
fn what_opens_a_volume() {
    let (_home, pc) = pc();
    let (there, gone) = (at(&pc, "key"), at(&pc, "gone"));
    fs::write(&there, "x").unwrap();
    let right = |password: &str, pim: &str, files: &[&str]| right(&key(password, pim, files)).err().unwrap_or_default();
    assert_eq!(right("short", "", &[]) + &right("", "1", &[there.as_str()]), "");
    for (password, pim, files, part) in [
        ("", "", &[][..], "Type the password"),
        ("a", "", &[gone.as_str()], "There is no keyfile "),
        ("a", "x", &[], "A PIM is a number"),
        (&"a".repeat(129), "", &[], "so long"),
    ] {
        assert!(right(password, pim, files).contains(part), "{part}");
    }
    let agreed = |one: Key, again: &str| agreed(&one, &Secret::new(again)).err().unwrap_or_default();
    assert_eq!(agreed(key(PASS, "", &[]), PASS) + &agreed(key("", "", &[there.as_str()]), ""), "");
    assert!(agreed(key(PASS, "", &[]), "other").contains("aren't the same"));
    assert!(agreed(key("short", "", &[]), "short").contains("at least 8"));
    assert!(agreed(key("", "", &[there.as_str()]), "x").contains("first"));
    // for one that is there, VeraCrypt knows which PIM is too low
    assert_eq!(agreed(key("nine and x", "100", &[]), "nine and x"), "");
    assert!(for_new(&key("nine and x", "100", &[]), &Secret::new("nine and x")).unwrap_err().contains("can't be below 485"));
    assert!(for_new(&key(PASS, "", &[]), &Secret::new("other")).unwrap_err().contains("aren't the same"));
}

#[test]
fn a_new_volume_in_a_file() {
    let (_home, pc) = pc();
    let (fix, second) = in_file(&pc, Path::new(&at(&pc, NAME)), &key(PASS, "500", &["/k"]), &plain(20 * MB)).unwrap();
    assert!(second.is_none() && !fix.root && fix.record.is_empty() && !fix.free);
    assert!(fix.note.contains("my files.hc gets 20.0 MB") && !fix.note.contains(PASS), "{}", fix.note);
    let (code, words, said) = run(&pc, &fix);
    assert_eq!((code, words.as_str()), (ended::DONE, ""), "{said}");
    assert!(said.contains("/my files.hc --volume-type=normal --size=20M --encryption=AES --hash=SHA-512 --filesystem=FAT"), "{said}");
    assert!(!said.contains(PASS) && !said.contains("500") && !said.contains("/k\n"), "{said}");
    assert_eq!(read(&pc)[..3], [format!("Enter password={PASS}"), format!("Re-enter password={PASS}"), "Enter PIM=500".into()]);
    assert_eq!(Path::new(&at(&pc, NAME)).metadata().unwrap().permissions().mode() & 0o777, 0o600);
    // it never takes the place of a file
    assert!(in_file(&pc, Path::new(&at(&pc, NAME)), &key(PASS, "", &[]), &plain(20 * MB)).unwrap_err().contains("something of that name already"));
    let (code, words, _) = run(&pc, &fix);
    assert!(code == ended::FAILED && words.contains("something of that name already") && read(&pc).is_empty());
    assert_eq!(fs::read_to_string(at(&pc, NAME)).unwrap(), "volume\n");
}

#[test]
fn a_hidden_one_in_it() {
    let (_home, pc) = pc();
    let wish = |kind: &str, size: u64, inner: u64| Wish { kind: kind.into(), hidden: Some((inner, key(INNER, "", &[]))), ..plain(size) };
    let of = |wish: &Wish| in_file(&pc, Path::new(&at(&pc, NAME)), &key(PASS, "", &[]), wish);
    assert!(of(&wish("fat", 100 * MB, 95 * MB)).unwrap_err().contains("90.0 MB at most"));
    assert!(of(&wish("btrfs", 200 * MB, 100 * MB)).unwrap_err().contains("at least 128.0 MB"));
    assert!(of(&plain(5 * MB)).unwrap_err().contains("at least 10.0 MB"));
    assert!(of(&plain(3 << 40)).unwrap_err().contains("larger than 2.0 TB"));
    let (fix, second) = of(&wish("ext4", 100 * MB, 50 * MB)).unwrap();
    assert!(fix.note.contains("opened once as the administrator") && fix.note.contains("can destroy the hidden one"));
    assert!(fix.note.contains("The outer one gets FAT") && !of(&wish("fat", 100 * MB, 50 * MB)).unwrap().0.note.contains("The outer one gets FAT"));
    let (code, _, said) = run(&pc, &fix);
    let made: Vec<&str> = said.lines().filter(|line| line.contains("--create")).collect();
    assert!(code == ended::DONE && made.len() == 2, "{said}");
    assert!(made[0].contains("--volume-type=normal --size=100M") && made[0].contains("--filesystem=FAT"));
    assert!(made[1].contains("--volume-type=hidden --size=50M") && made[1].contains("--filesystem=none"));
    let typed = read(&pc);
    assert!(typed.contains(&format!("Enter password={PASS}")) && typed.contains(&format!("Enter password={INNER}")));
    // the one that matters gets the file system
    let second = second.unwrap();
    assert!(second.root && second.free && second.record.is_empty());
    assert_eq!(second.id, format!("vault-fill {} {} ext4", base64::encode(at(&pc, NAME).as_bytes()), key(INNER, "", &[]).word()));
}

#[test]
fn one_that_was_not_made_leaves_nothing() {
    let (_home, pc) = pc();
    let (fix, _) = in_file(&pc, Path::new(&at(&pc, NAME)), &key(PASS, "", &[]), &plain(20 * MB)).unwrap();
    pc.put("/usr/bin/veracrypt.full", "");
    let (code, words, said) = run(&pc, &fix);
    assert_eq!((code, words.as_str()), (ended::FAILED, "There is no new volume."));
    assert!(said.ends_with("The unfinished file was deleted.") && !Path::new(&at(&pc, NAME)).exists(), "{said}");
    let text = pc.read("/usr/bin/veracrypt").unwrap();
    fs::write(pc.path("/usr/bin/veracrypt"), text.replace("ask 'Re-enter password'", "ask 'Something else'")).unwrap();
    let (code, words, said) = run(&pc, &fix);
    assert_eq!(code, ended::FAILED);
    assert_eq!(words, "There is no new volume. VeraCrypt asked something that this app has no answer to.");
    assert!(!said.contains("deleted") && !Path::new(&at(&pc, NAME)).exists(), "{said}");
}

#[test]
fn a_file_of_somebody_else_stays() {
    let (_home, pc) = pc();
    // it gets there after the last look
    let (fix, _) = in_file(&pc, Path::new(&at(&pc, NAME)), &key(PASS, "", &[]), &plain(20 * MB)).unwrap();
    pc.put("/usr/bin/veracrypt.late", "a letter");
    let (code, _, said) = run(&pc, &fix);
    assert!(code == ended::FAILED && !said.contains("deleted"), "{said}");
    assert_eq!(fs::read_to_string(at(&pc, NAME)).unwrap(), "a letter");
}

#[test]
fn it_speaks_english() {
    let (_home, pc) = pc();
    let text = "echo \"Error: $LANG $LC_ALL ${LANGUAGE-none} $XDG_CONFIG_HOME\"; exit 1";
    pc.put("/usr/bin/veracrypt", format!("#!/bin/sh\n{text}\n"));
    let pc = pc.with_env("LANG", "de_DE.UTF-8").with_env("LC_ALL", "de_DE.UTF-8").with_env("LANGUAGE", "de");
    let said = volumes(&pc).unwrap_err();
    assert!(said.ends_with("Error: C.UTF-8 C.UTF-8 none /run/tux-crew-no-settings"), "{said}");
}

#[test]
fn open_and_closed() {
    let (_home, pc) = pc();
    let path = base64::encode(at(&pc, NAME).as_bytes());
    let fix = open(&file(&pc), &key(PASS, "", &[]), &How::Read).unwrap();
    assert!(fix.root && fix.free && fix.record.is_empty() && fix.title == "Open my files.hc");
    assert_eq!(fix.id, format!("vault-open {path} {} ro -", key(PASS, "", &[]).word()));
    let fix = open(&file(&pc), &key(PASS, "", &[]), &How::Protect(key(INNER, "", &[]))).unwrap();
    assert!(fix.id.ends_with(&format!(" rw {}", key(INNER, "", &[]).word())));
    assert!(open(&Where::File("/home/alex/a\nb".into()), &key(PASS, "", &[]), &How::Write).unwrap_err().contains("letters that VeraCrypt"));
    assert_eq!(volumes(&pc), Ok(vec![]));
    pc.put(
        "/usr/bin/veracrypt.open",
        format!("Slot: 1\nVolume: {}\nVirtual Device: /dev/mapper/veracrypt1\nMount Directory: /mnt/veracrypt1\n", at(&pc, NAME)),
    );
    let all = volumes(&pc).unwrap();
    assert_eq!((all.len(), all[0].place.as_str()), (1, "/mnt/veracrypt1"));
    let fix = close(&all);
    assert!(fix.id == format!("vault-close {path}") && fix.title == "Close my files.hc" && !fix.free);
    let two = [all[0].clone(), Volume { path: "/dev/sdb1".into(), ..Volume::default() }];
    assert_eq!(close(&two).id, format!("vault-close {path} {}", base64::encode(b"/dev/sdb1")));
    // nothing changes the password of one that is open
    let fix = change(&pc, &file(&pc), &key(PASS, "", &[]), &key(INNER, "", &[]), "").unwrap();
    assert_eq!(run(&pc, &fix).0, ended::HELD);
    let broken = pc.clone().answers(|_| Some((1, String::new()))).errors(|_| "veracrypt: no such library".into());
    assert!(volumes(&broken).unwrap_err().ends_with("no such library"));
}

#[test]
fn another_password_and_copies_of_the_header() {
    let (_home, pc) = pc();
    let (old, new) = (key(PASS, "", &[]), key(INNER, "600", &[]));
    assert_eq!(change(&pc, &file(&pc), &old, &old, "").unwrap_err(), "Both passwords are the same.");
    assert!(change(&pc, &file(&pc), &old, &key(PASS, "485", &[]), "").is_err());
    let only_hash = change(&pc, &file(&pc), &old, &old, "Streebog").unwrap();
    assert_eq!(only_hash.note, "Its header is made anew with Streebog.");
    let (code, _, said) = run(&pc, &change(&pc, &file(&pc), &old, &new, "SHA-256").unwrap());
    assert!(code == ended::DONE && said.contains("/my files.hc --random-source=/dev/urandom --new-hash=SHA-256"), "{said}");
    assert!(read(&pc).contains(&format!("Enter new password={INNER}")));
    let (code, words, _) = run(&pc, &change(&pc, &file(&pc), &new, &old, "").unwrap());
    assert_eq!(
        (code, words.as_str()),
        (ended::LOCKED, "Nothing was changed. The password, the PIM or the keyfiles aren't right, or it isn't a volume of VeraCrypt.")
    );
    read(&pc);

    let copy = at(&pc, "header");
    let copy = Path::new(&copy);
    let fix = save_header(&pc, &file(&pc), &old, Some(&new), copy).unwrap();
    assert_eq!(run(&pc, &fix).0, ended::DONE);
    let typed = read(&pc);
    assert!(typed.contains(&"Does the volume contain a hidden volume? (y=Yes/n=No) [No]=y".into()));
    assert!(typed.last().unwrap().starts_with("Enter filename=") && !typed.last().unwrap().contains(&copy.display().to_string()));
    assert_eq!((copy.metadata().unwrap().permissions().mode() & 0o777, fs::read_to_string(copy).unwrap()), (0o600, "HEADER\n".into()));
    // something has got that name meanwhile
    fs::write(copy, "a letter").unwrap();
    let (code, words, _) = run(&pc, &fix);
    assert!(code == ended::FAILED && words.contains("something of that name already"), "{words}");
    assert!(put_new(copy, &copy.display().to_string()).is_err() && fs::read_to_string(copy).unwrap() == "a letter");
    read(&pc);
    assert!(save_header(&pc, &file(&pc), &old, None, copy).is_err());
    let fix = bring_header(&pc, &file(&pc), &old, Some(copy)).unwrap();
    assert!(fix.grave && run(&pc, &fix).0 == ended::DONE && read(&pc)[0] == "Select=2");
    assert!(run(&pc, &bring_header(&pc, &file(&pc), &old, None).unwrap()).0 == ended::DONE && read(&pc)[0] == "Select=1");
}

#[test]
fn a_keyfile() {
    let (_home, pc) = pc();
    let path = at(&pc, "key");
    let path = Path::new(&path);
    let fix = new_keyfile(path).unwrap();
    let (code, _, said) = run(&pc, &fix);
    assert!(fix.free && code == ended::DONE && said.contains("Keep a copy of it") && !said.contains(at(&pc, "key").as_str()), "{said}");
    assert!(path.metadata().unwrap().permissions().mode() & 0o777 == 0o600 && new_keyfile(path).is_err());
}

#[test]
fn a_drive() {
    let home = Home::new();
    made_up::drive(&home.pc, "sda", "ata1", 3_906_250_000, 1);
    made_up::drive(&home.pc, "sdb", "ata2", 60_062_500, 4);
    made_up::mounts(&home.pc, &[]);
    let pc = home.pc.clone().answers(|cmd| (cmd[0] == "lsblk").then(|| (0, LSBLK.into())));
    let all = unknown(&drives::read(&pc).unwrap());
    assert_eq!(all.iter().map(|b| b.path.as_str()).collect::<Vec<_>>(), ["/dev/sdb1", "/dev/sdb4"]);
    let at = Where::Drive(Box::new(all[0].clone()));
    let mark = disk::one(&pc, "sdb1").unwrap().mark;
    let (old, new) = (key(PASS, "", &[]), key(INNER, "", &[]));
    assert_eq!(open(&at, &old, &How::Write).unwrap().id, format!("vault-open {} {} rw -", base64::encode(b"/dev/sdb1"), old.word()));
    let fix = change(&pc, &at, &old, &new, "").unwrap();
    assert!(fix.root && !fix.free && fix.id == format!("vault-change sdb1 {mark} {} {} -", old.word(), new.word()));
    let copy = Path::new("/home/alex/header");
    let file = base64::encode(b"/home/alex/header");
    assert_eq!(save_header(&pc, &at, &old, None, copy).unwrap().id, format!("vault-save sdb1 {mark} {file} {} -", old.word()));
    assert_eq!(bring_header(&pc, &at, &old, None).unwrap().id, format!("vault-bring sdb1 {mark} - {}", old.word()));
    let other = Where::Drive(Box::new(Block { size: 5, ..all[0].clone() }));
    assert!(change(&pc, &other, &old, &new, "").unwrap_err().starts_with("Another drive is in its place now"));

    let whole = disk::one(&pc, "sdb").unwrap().mark;
    let wish = Wish { quick: true, ..plain(0) };
    let fix = on_drive(&pc, &format!("sdb {whole}"), &old, &wish).unwrap();
    assert_eq!(fix.id, format!("vault-make sdb {whole} AES SHA-512 fat quick {} - -", old.word()));
    assert!(fix.twice && fix.root && fix.record.is_empty() && fix.lost.contains("Example Disk (sdb)") && fix.note.contains("could still be found"));
    let wish = Wish { hidden: Some((1 << 30, new.clone())), ..wish };
    let fix = on_drive(&pc, &format!("sdb {whole}"), &old, &wish).unwrap();
    assert!(fix.id.ends_with(&format!(" {} 1073741824 {}", old.word(), new.word())) && fix.note.contains("takes hours"));
    assert!(on_drive(&pc, "sda 1", &old, &wish).is_err(), "the PC runs from it");
}
