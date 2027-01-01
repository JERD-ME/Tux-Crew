// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Volumes of the real VeraCrypt, in files and, in an emulated PC with more drives, on a drive. What the app does with the rights of the user runs
//! as an ordinary user here, too.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crew::disk;
use crew::drives::{self, Block};
use crew::files::mount_table;
use crew::secret::Secret;
use crew::step::{Fix, ended};
use crew::vaults::{self, How, Key, Volume, Where, Wish};

use crate::bench::{Bench, wait_for};
use crate::distro::{UID, USER, account};

const HOME: &str = "/home/alex";
const AS_USER: &str = "vaults-user";
/// VeraCrypt would ask in the language of the user, and nobody would know its questions.
const GERMAN: &str = "de_DE.UTF-8";
/// So long that it may have a low PIM, with which a try takes less time.
const OUTER: &str = "correct horse battery staple";
const INNER: &str = "a small light in the window ß";
const LATER: &str = "something else for the same door";

fn key(password: &str) -> Key {
    Key { password: Secret::new(password), pim: Secret::new("1"), files: vec![] }
}

/// The one of the small volume: with a keyfile, and the usual PIM.
fn with_file(password: &str) -> Key {
    Key { password: Secret::new(password), pim: Secret::default(), files: vec![format!("{HOME}/my key")] }
}

fn file(name: &str) -> Where {
    Where::File(PathBuf::from(HOME).join(name))
}

fn wish(kind: &str, size: u64) -> Wish {
    Wish { kind: kind.into(), cipher: "AES".into(), hash: "SHA-512".into(), size: size << 20, ..Wish::default() }
}

/// Runs a step of the app itself.
fn own(b: &mut Bench, what: &str, fix: Result<Fix, String>, wanted: i32) -> String {
    let fix = match fix {
        Ok(fix) => fix,
        Err(why) => {
            b.expect(what, false, &why);
            return why;
        }
    };
    println!("== {}\n{}", fix.title, fix.note);
    let mut said: Vec<String> = vec![];
    let end = fix.job.as_ref().expect("a step of the app")(&b.pc, &mut said);
    let said = format!("{}\n{}", said.join("\n"), end.words.unwrap_or_default());
    println!("{said}");
    b.expect(what, end.code == wanted, end.code);
    let hidden = [OUTER, INNER, LATER, "my key"].iter().all(|words| !said.contains(words));
    b.expect("nothing that opens it is shown", hidden || fix.title == "Make a keyfile", ());
    said
}

pub fn as_user(b: &mut Bench) {
    let pc = b.pc.clone();
    let words = b.words.clone();
    match words.first().map(String::as_str).unwrap_or_default() {
        "make" => {
            own(b, "a keyfile", vaults::new_keyfile(Path::new("/home/alex/my key")), ended::DONE);
            let made = fs::metadata(format!("{HOME}/my key"));
            b.expect("only for its owner", made.as_ref().is_ok_and(|about| about.mode() & 0o777 == 0o600 && about.len() > 0), &made);
            let small = vaults::in_file(&pc, Path::new("/home/alex/small one.hc"), &with_file(OUTER), &wish("fat", 20));
            own(b, "a small volume", small.map(|(first, _)| first), ended::DONE);
            let hidden = Wish { hidden: Some((30 << 20, key(INNER))), ..wish("ext4", 60) };
            match vaults::in_file(&pc, Path::new("/home/alex/big.hc"), &key(OUTER), &hidden) {
                Ok((first, Some(then))) => {
                    own(b, "one with a hidden volume", Ok(first), ended::DONE);
                    fs::write(format!("{HOME}/then"), then.id).expect("a file");
                }
                other => b.expect("one with a hidden volume", false, other.map(|_| ())),
            }
            let size = fs::metadata(format!("{HOME}/big.hc")).map(|about| (about.len(), about.mode() & 0o777));
            b.expect("its size", size.as_ref().is_ok_and(|size| *size == (60 << 20, 0o600)), &size);
            let again = vaults::in_file(&pc, Path::new("/home/alex/big.hc"), &key(OUTER), &wish("fat", 20));
            b.expect("never over a file", again.is_err(), ());
            let nowhere = vaults::in_file(&pc, Path::new("/etc/big.hc"), &key(OUTER), &wish("fat", 20));
            own(b, "not without the right to write there", nowhere.map(|(first, _)| first), ended::FAILED);
        }
        "open" => {
            let all = vaults::volumes(&pc);
            b.expect("the user sees what is open", all.as_ref().is_ok_and(|all| all.len() == 1), &all);
            own(b, "no other password while it is open", vaults::change(&pc, &file("big.hc"), &key(INNER), &key(LATER), ""), ended::HELD);
        }
        "save" => {
            let to = Path::new("/home/alex/big.header");
            own(b, "a copy of the header", vaults::save_header(&pc, &file("big.hc"), &key(OUTER), Some(&key(INNER)), to), ended::DONE);
            b.expect("it is there", fs::metadata(to).is_ok_and(|about| about.len() >= 131_072 && about.mode() & 0o777 == 0o600), ());
            let wrong = vaults::save_header(&pc, &file("big.hc"), &key(OUTER), Some(&key(LATER)), Path::new("/home/alex/wrong.header"));
            own(b, "not with a wrong one", wrong, ended::LOCKED);
            b.expect("nothing is left of that", !Path::new("/home/alex/wrong.header").exists(), ());
            own(b, "another password", vaults::change(&pc, &file("big.hc"), &key(INNER), &with_file(LATER), "SHA-256"), ended::DONE);
            own(b, "the old one is gone", vaults::change(&pc, &file("big.hc"), &key(INNER), &key(LATER), ""), ended::LOCKED);
        }
        "bring" => {
            let from = Path::new("/home/alex/big.header");
            own(b, "the header comes back", vaults::bring_header(&pc, &file("big.hc"), &key(INNER), Some(from)), ended::DONE);
            own(b, "and the one of the outer volume", vaults::bring_header(&pc, &file("big.hc"), &key(OUTER), Some(from)), ended::DONE);
            own(b, "one from the volume itself", vaults::bring_header(&pc, &file("small one.hc"), &with_file(OUTER), None), ended::DONE);
            own(b, "not with a wrong one", vaults::bring_header(&pc, &file("big.hc"), &key(LATER), Some(from)), ended::LOCKED);
        }
        other => b.expect("a step", false, other),
    }
}

fn mine(b: &mut Bench, step: &str) {
    let program = std::env::current_exe().expect("this program");
    let ended = Command::new(program)
        .args([AS_USER, step])
        .env("HOME", HOME)
        .env("USER", USER)
        .env("LANG", GERMAN)
        .env("LC_ALL", GERMAN)
        .current_dir(HOME)
        .uid(UID)
        .gid(UID)
        .status();
    b.expect(&format!("as an ordinary user: {step}"), ended.as_ref().is_ok_and(|s| s.success()), &ended);
}

/// Has the admin helper do what the window would ask it for.
fn asked(b: &mut Bench, what: &str, fix: Result<Fix, String>, wanted: i32) -> String {
    let fix = match fix {
        Ok(fix) => fix,
        Err(why) => {
            b.expect(what, false, &why);
            return why;
        }
    };
    println!("== {}\n{}\n{}", fix.title, fix.note, fix.lost);
    let (code, said) = b.ask(&fix.id);
    let said = said.join("\n");
    println!("{said}");
    b.expect(what, code == wanted, code);
    b.expect("nothing that opens it is shown", [OUTER, INNER, LATER, "my key"].iter().all(|words| !said.contains(words)), ());
    said
}

fn as_alex(words: &str) -> bool {
    Command::new("sh").args(["-c", words]).current_dir("/").uid(UID).gid(UID).status().is_ok_and(|s| s.success())
}

/// Opens it, looks whether its owner can write there, and closes it.
fn used(b: &mut Bench, at: &Where, key: &Key, how: How) -> Option<Volume> {
    asked(b, "it opens", vaults::open(at, key, &how), ended::DONE);
    let one = vaults::volumes(&b.pc).unwrap_or_default().pop();
    b.expect("it is in the list", one.as_ref().is_some_and(|one| !one.place.is_empty() && one.read_only == (how == How::Read)), &one);
    let one = one?;
    let writes = as_alex(&format!("echo hello >'{0}/a letter' && grep -q hello '{0}/a letter'", one.place));
    b.expect("its owner can write there", writes == (how != How::Read), &one);
    Some(one)
}

fn closes(b: &mut Bench) {
    asked(b, "it closes", Ok(vaults::close(&vaults::volumes(&b.pc).unwrap_or_default())), ended::DONE);
    let left = vaults::volumes(&b.pc);
    b.expect("nothing is open", left.as_ref().is_ok_and(Vec::is_empty), &left);
}

pub fn run(b: &mut Bench) {
    account(USER, UID);
    let knows = |kind: &str| {
        let _ = Command::new("modprobe").arg(kind).status();
        fs::read_to_string("/proc/filesystems").is_ok_and(|all| all.lines().any(|line| line.trim_start_matches("nodev").trim() == kind))
    };
    let fat = knows("vfat");
    let _ = Command::new("modprobe").arg("dm-crypt").status();
    println!("FAT: {fat}, drives: {}", Path::new("/dev/sda").exists());
    mine(b, "make");
    let then = fs::read_to_string(format!("{HOME}/then")).unwrap_or_default();
    let (code, said) = b.ask(&then);
    println!("{}", said.join("\n"));
    b.expect("the hidden one gets its file system", code == ended::DONE, code);
    let (code, said) = b.ask(&then);
    b.expect("and no second one", code == ended::DONE && said.iter().any(|line| line == "It has its file system already."), (code, said));

    let big = file("big.hc");
    asked(b, "not with a wrong password", vaults::open(&big, &key(LATER), &How::Write), ended::LOCKED);
    if let Some(one) = used(b, &big, &key(INNER), How::Write) {
        b.expect("the hidden one", one.kind == "Hidden", &one);
        mine(b, "open");
        let busy = Command::new("sleep").arg("600").current_dir(&one.place).spawn();
        asked(b, "not while something uses it", Ok(vaults::close(std::slice::from_ref(&one))), ended::HELD);
        busy.into_iter().for_each(|mut busy| drop((busy.kill(), busy.wait())));
    }
    closes(b);
    used(b, &big, &key(INNER), How::Read);
    closes(b);
    if fat {
        used(b, &big, &key(OUTER), How::Protect(key(INNER)));
        let now = vaults::volumes(&b.pc).unwrap_or_default();
        b.expect("the hidden one is protected", now.iter().any(|one| one.protected && one.kind == "Outer"), &now);
        let seen = disk::in_veracrypt(&b.pc, &mount_table(&b.pc));
        b.expect("the app knows which file VeraCrypt has open by itself", seen == Some(vec![format!("{HOME}/big.hc").into()]), &seen);
        closes(b);
        asked(b, "a wrong one for that", vaults::open(&big, &key(OUTER), &How::Protect(key(LATER))), ended::LOCKED);
        used(b, &file("small one.hc"), &with_file(OUTER), How::Write);
        closes(b);
    }
    mine(b, "save");
    used(b, &big, &with_file(LATER), How::Write);
    closes(b);
    mine(b, "bring");
    asked(b, "the one from after that is gone", vaults::open(&big, &with_file(LATER), &How::Write), ended::LOCKED);
    used(b, &big, &key(INNER), How::Write);
    closes(b);
    if Path::new("/dev/sda").exists() {
        drive(b);
    }
}

/// Only the part with the drives: in an emulated PC, VeraCrypt takes very long for each password.
pub fn on_drives(b: &mut Bench) {
    account(USER, UID);
    for kind in ["vfat", "dm-crypt"] {
        let _ = Command::new("modprobe").arg(kind).status();
    }
    drive(b);
}

fn drive(b: &mut Bench) {
    // four of the same size, and a smaller one that fails
    let mut names = ["sda", "sdb", "sdc", "sdd", "sde"];
    let size = |name: &str| fs::read_to_string(format!("/sys/block/{name}/size")).ok().and_then(|text| text.trim().parse::<u64>().ok());
    names.sort_by_key(|name| std::cmp::Reverse(size(name)));
    let words = |b: &Bench, name: &str| format!("{name} {}", disk::one(&b.pc, name).map(|disk| disk.mark).unwrap_or_default());
    let find = |b: &Bench, name: &str| {
        let all = vaults::unknown(&drives::read(&b.pc).unwrap_or_default());
        all.into_iter().find(|one: &Block| one.path == format!("/dev/{name}1")).map(|one| Where::Drive(Box::new(one)))
    };
    let first = words(b, names[0]);
    let made = vaults::on_drive(&b.pc, &first, &key(OUTER), &Wish { quick: true, ..wish("ext4", 0) });
    asked(b, "a volume on a drive", made, ended::DONE);
    wait_for(10, || find(b, names[0]).is_some());
    let Some(at) = find(b, names[0]) else { return b.expect("the list has it", false, drives::read(&b.pc)) };
    used(b, &at, &key(OUTER), How::Write);
    let again = vaults::on_drive(&b.pc, &words(b, names[0]), &key(OUTER), &Wish { quick: true, ..wish("fat", 0) });
    b.expect("it isn't erased while it is open", again.is_err(), ());
    closes(b);
    let copy = Path::new("/home/alex/drive.header");
    let saved = vaults::save_header(&b.pc, &at, &key(OUTER), None, copy);
    asked(b, "a copy of its header", saved, ended::DONE);
    b.expect("it belongs to the user", fs::metadata(copy).is_ok_and(|about| about.uid() == UID && about.mode() & 0o777 == 0o600), ());
    let fix = vaults::change(&b.pc, &at, &key(OUTER), &key(LATER), "");
    asked(b, "another password", fix, ended::DONE);
    asked(b, "the old one is gone", vaults::open(&at, &key(OUTER), &How::Write), ended::LOCKED);
    let fix = vaults::bring_header(&b.pc, &at, &key(OUTER), Some(copy));
    asked(b, "the header comes back", fix, ended::DONE);
    used(b, &at, &key(OUTER), How::Read);
    closes(b);

    let second = words(b, names[1]);
    let hidden = Wish { hidden: Some((100 << 20, key(INNER))), ..wish("fat", 0) };
    let made = vaults::on_drive(&b.pc, &second, &key(OUTER), &hidden);
    asked(b, "a hidden one on a drive", made, ended::DONE);
    wait_for(10, || find(b, names[1]).is_some());
    let Some(at) = find(b, names[1]) else { return b.expect("the list has it", false, drives::read(&b.pc)) };
    if let Some(one) = used(b, &at, &key(INNER), How::Write) {
        b.expect("the hidden one", one.kind == "Hidden", &one);
    }
    closes(b);
    // the kernel doesn't know that VeraCrypt has this one open
    let prepared = vaults::on_drive(&b.pc, &words(b, names[1]), &key(OUTER), &Wish { quick: true, ..wish("fat", 0) });
    used(b, &at, &key(OUTER), How::Protect(key(INNER)));
    let again = vaults::on_drive(&b.pc, &words(b, names[1]), &key(OUTER), &Wish { quick: true, ..wish("fat", 0) });
    b.expect("it isn't offered while it is open", again.is_err(), again.err());
    if let Ok(fix) = prepared {
        let (code, said) = b.ask(&fix.id);
        b.expect("and the admin helper refuses it", code != ended::DONE && said.join("\n").contains("VeraCrypt"), &said);
    }
    closes(b);
    used(b, &at, &key(INNER), How::Read);
    closes(b);
    let system = vaults::on_drive(&b.pc, &words(b, "vda"), &key(OUTER), &wish("ext4", 0));
    b.expect("never the system", system.is_err(), ());
}
