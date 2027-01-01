// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Encryption, drives at each start, RAIDs, rescuing a failing drive and drives of a server, for real. It needs an emulated PC with a system on
//! /dev/vda, and five more drives, /dev/sda to /dev/sde. Four are of the same size and can be erased. The fifth is smaller, and reading it fails in
//! one place. Everything on them is lost.

use std::fs;
use std::io::Read;
use std::path::Path;

use crew::drives::{self, Block, Can};
use crew::encrypt::{self, How};
use crew::erase::Around;
use crew::raid;
use crew::raids::{self, Health};
use crew::rescue;
use crew::secret::Secret;
use crew::step::{Fix, ended};
use crew::{atstart, iscsi, serverdrives};

use crate::bench::{Bench, put, wait_for};

const FSTAB: &str = "/etc/fstab";

fn block(b: &Bench, name: &str) -> Block {
    let path = format!("/dev/{name}");
    drives::read(&b.pc).unwrap_or_default().iter().flat_map(Block::all).find(|one| one.path == path).cloned().unwrap_or_default()
}

/// The names of the five drives, the failing one at the end. Which of them gets which letter is different from start to start.
fn names() -> [String; 5] {
    let mut names = ["sda", "sdb", "sdc", "sdd", "sde"].map(String::from);
    let size = |name: &String| fs::read_to_string(format!("/sys/block/{name}/size")).ok().and_then(|text| text.trim().parse::<u64>().ok());
    names.sort_by_key(|name| std::cmp::Reverse(size(name)));
    names
}

/// Does what the window would do.
fn go(b: &mut Bench, what: &str, fix: Result<Fix, String>) -> Vec<String> {
    ends(b, what, fix, ended::DONE)
}

fn ends(b: &mut Bench, what: &str, fix: Result<Fix, String>, wanted: i32) -> Vec<String> {
    let fix = match fix {
        Ok(fix) => fix,
        Err(why) => {
            b.expect(what, false, why);
            return vec![];
        }
    };
    println!("== {}\n{}\n{}", fix.title, fix.note, fix.lost);
    let (code, said) = b.ask(&fix.id);
    println!("{}", said.join("\n"));
    b.expect(what, code == wanted, code);
    said
}

fn mounted(b: &Bench, place: &str) -> bool {
    b.pc.run(["findmnt", "-n", place]).0 == 0
}

fn encryption(b: &mut Bench) {
    let [name, ..] = names();
    let (drive, part) = (block(b, &name), format!("{name}1"));
    let path = format!("/dev/{part}");
    let [first, second, third, fourth, wrong] = ["first secret", "second secret", "third secret", "fourth secret", "wrong secret"].map(Secret::new);
    let made = encrypt::set_up(&b.pc, &drive, "ext4", "Safe", &first);
    go(b, "encrypted", made);
    wait_for(10, || block(b, &part).holds == "crypto_LUKS");
    let part = block(b, &part);
    b.expect("the list says so", part.holds == "crypto_LUKS" && part.can_be_set_up().contains(&Can::Passwords), &part);
    let opens = |b: &Bench, password: &str| {
        put(Path::new("/run/key"), password, 0o600);
        let code = b.pc.run(["cryptsetup", "open", "--test-passphrase", "--key-file", "/run/key", &path]).0;
        let _ = fs::remove_file("/run/key");
        code == 0
    };
    b.expect("with this password only", opens(b, "first secret") && !opens(b, "another secret"), ());
    let fix = encrypt::password(&b.pc, &part, How::Change, &first, &second);
    go(b, "another password", fix);
    b.expect("the old one is gone", opens(b, "second secret") && !opens(b, "first secret"), ());
    let fix = encrypt::password(&b.pc, &part, How::Add, &second, &third);
    go(b, "one more", fix);
    b.expect("both work", opens(b, "second secret") && opens(b, "third secret"), ());
    let fix = encrypt::password(&b.pc, &part, How::Remove, &third, &second);
    go(b, "one less", fix);
    b.expect("the other one still works", opens(b, "second secret") && !opens(b, "third secret"), ());
    if let Ok(fix) = encrypt::password(&b.pc, &part, How::Remove, &second, &third) {
        let (code, said) = b.ask(&fix.id);
        b.expect("the last one stays", code != ended::DONE && opens(b, "second secret"), &said);
    }
    if let Ok(fix) = encrypt::password(&b.pc, &part, How::Change, &wrong, &fourth) {
        let (code, said) = b.ask(&fix.id);
        println!("{said:?}");
        b.expect("a wrong password", code != ended::DONE && !opens(b, "fourth secret"), &said);
    }
    // a drive that also opens by itself on this PC, here with a word that the kernel holds: then nobody can check the password that stays
    let fix = encrypt::password(&b.pc, &part, How::Add, &second, &third);
    go(b, "one more again", fix);
    let word = b"second secret";
    let kept = unsafe {
        nix::libc::syscall(
            nix::libc::SYS_add_key,
            c"user".as_ptr(),
            c"tux-crew:test".as_ptr(),
            word.as_ptr(),
            word.len(),
            nix::libc::KEY_SPEC_SESSION_KEYRING, // which the programs below this one see
        )
    };
    let added = b.pc.run(["cryptsetup", "token", "add", "--key-description", "tux-crew:test", &path]);
    b.expect("the drive opens by itself", kept > 0 && added.0 == 0 && opens(b, "nonsense"), &added);
    if let Ok(fix) = encrypt::password(&b.pc, &part, How::Remove, &second, &wrong) {
        let (code, said) = b.ask(&fix.id);
        println!("{said:?}");
        b.expect("no password goes then", code != ended::DONE && said.concat().contains("without a password"), &said);
    }
    let gone = b.pc.run(["cryptsetup", "token", "remove", "--token-id", "0", &path]);
    let fix = encrypt::password(&b.pc, &part, How::Remove, &third, &second);
    go(b, "one less again", fix);
    b.expect("and one after that", gone.0 == 0 && opens(b, "second secret") && !opens(b, "third secret"), &gone);
    // what is in it can be used
    put(Path::new("/run/key"), "second secret", 0o600);
    b.pc.run(["cryptsetup", "open", "--key-file", "/run/key", &path, "safe"]);
    let label = b.sh(&["blkid", "-o", "value", "-s", "LABEL", "/dev/mapper/safe"]);
    b.expect("the files are in it", label == "Safe", &label);
    let drive = block(b, &name);
    let while_open = encrypt::set_up(&b.pc, &drive, "ext4", "", &first).and_then(|fix| match b.ask(&fix.id) {
        (ended::DONE, _) => Ok(()),
        (_, said) => Err(said.concat()),
    });
    b.expect("not while it is open", while_open.is_err(), &while_open);
    println!("{while_open:?}");
    b.pc.run(["cryptsetup", "close", "safe"]);
    let vda = block(b, "vda");
    b.expect("never the system", !vda.path.is_empty() && encrypt::set_up(&b.pc, &vda, "ext4", "", &first).is_err(), &vda);
}

fn at_each_start(b: &mut Bench) {
    let before = fs::read_to_string(FSTAB).unwrap_or_default();
    let [_, name, ..] = names();
    b.pc.run(["mkfs.ext4", "-F", "-q", "-L", "Photos", &format!("/dev/{name}")]);
    b.pc.run(["udevadm", "settle"]);
    let drive = block(b, &name);
    let place = atstart::place(&b.pc, &drive);
    b.expect("a place", place == "/mnt/Photos", &place);
    let wish = atstart::Wish { place: place.clone(), read_only: false, mine: true, more: String::new() };
    let fix = atstart::add(&b.pc, &drive, &wish);
    go(b, "added", fix);
    let text = fs::read_to_string(FSTAB).unwrap_or_default();
    println!("{text}");
    b.expect("the lines from before stay", text.starts_with(&before) && text.len() > before.len(), &text);
    b.expect("and it is mounted", mounted(b, &place), ());
    b.expect("systemd takes the file", b.pc.run(["findmnt", "--verify"]).0 == 0, b.sh(&["findmnt", "--verify"]));
    let line = |b: &Bench| {
        let blocks = drives::read(&b.pc).unwrap_or_default();
        atstart::rows(&b.pc, &blocks).into_iter().find(|row| row.place.starts_with("/mnt/")).and_then(|row| row.line)
    };
    let Some(one) = line(b) else { return b.expect("the line is in the list", false, ()) };
    let fix = atstart::change(&b.pc, &one, "/mnt/pictures", &atstart::options(&one));
    go(b, "at another place", fix);
    b.expect("it is there, and not in both", mounted(b, "/mnt/pictures") && !mounted(b, &place), ());
    let one = line(b).unwrap_or(one);
    let wrong = atstart::change(&b.pc, &one, "/mnt/pictures", "nofail,nonsense=5");
    if let Ok(fix) = wrong {
        let was = fs::read_to_string(FSTAB).unwrap_or_default();
        let (code, said) = b.ask(&fix.id);
        println!("{}", said.join("\n"));
        b.expect("what doesn't work isn't kept", code != ended::DONE && fs::read_to_string(FSTAB).unwrap_or_default() == was, &said);
        b.expect("and it is mounted as before", mounted(b, "/mnt/pictures"), ());
    }
    go(b, "off", Ok(atstart::off(&b.pc, &one)));
    b.expect("it stays mounted for now", mounted(b, "/mnt/pictures"), ());
    let Some(one) = line(b) else { return b.expect("the line is still there", false, ()) };
    go(b, "on", Ok(atstart::on(&b.pc, &one)));
    b.expect("mounted again", mounted(b, "/mnt/pictures"), ());
    let one = line(b).unwrap_or(one);
    go(b, "taken out", Ok(atstart::remove(&one)));
    b.expect("the file is as it was", fs::read_to_string(FSTAB).unwrap_or_default() == before, fs::read_to_string(FSTAB));
}

fn a_raid(b: &mut Bench) {
    let [_, one, two, three, _] = names();
    let find = |b: &Bench| raid::all(&b.pc).into_iter().next();
    let around = Around::of(&b.pc);
    let words = |around: &Around, b: &Bench, name: &str| around.target(&b.pc, name).map(|t| t.words()).unwrap_or_default();
    let drives = vec![words(&around, b, &one), words(&around, b, &two)];
    let fix = raids::make(&b.pc, &raids::Wish { name: "safe".into(), level: "1".into(), kind: "ext4".into(), drives });
    go(b, "made", fix);
    let Some(raid) = find(b) else { return b.expect("there is a RAID", false, b.pc.read("/proc/mdstat")) };
    println!("{raid:?}");
    b.expect("two drives", raid.members.len() == 2 && raid.level == "raid1", &raid);
    let holds = block(b, &raid.name).holds;
    b.expect("with files", holds == "ext4", &holds);
    let whole = |b: &Bench| find(b).is_some_and(|raid| raids::health(&raid) == Health::Whole);
    b.expect("in the end it is whole", wait_for(120, || whole(b)), find(b));
    let raid = find(b).unwrap_or(raid);
    b.expect("its drives are compared", wait_for(280, || find(b).is_some_and(|raid| !raid.is_busy())), find(b));
    let raid = find(b).unwrap_or(raid);
    let member = raid.members.iter().find(|member| member.name.starts_with(&two)).cloned();
    let Some(member) = member else { return b.expect("the second one is in it", false, &raid) };
    let fix = raids::out(&b.pc, &raid, &member);
    go(b, "one is taken out", fix);
    b.expect("the list says that one is missing", !whole(b), find(b));
    let raid = find(b).unwrap_or(raid);
    let around = Around::of(&b.pc);
    let free = around.free(&b.pc, true);
    let fits: Vec<String> = raids::fits(&b.pc, &raid, &free).iter().map(|t| t.disk.name.clone()).collect();
    b.expect("the third one fits", fits.contains(&three), &fits);
    let fix = raids::add(&b.pc, &raid, &words(&around, b, &three));
    go(b, "another one comes in", fix);
    b.expect("it is whole again", wait_for(120, || whole(b)), find(b));
    let raid = find(b).unwrap_or(raid);
    go(b, "a check", Ok(raids::check(&b.pc, &raid)));
    wait_for(120, || b.pc.word(format!("/sys/block/{}/md/sync_action", raid.name)) == "idle");
    go(b, "stopped", raids::stop(&b.pc, &raid));
    b.expect("it is gone from the list", find(b).is_none(), find(b));
    let blocks = drives::read(&b.pc).unwrap_or_default();
    b.expect("its drives wait", raids::waiting(&blocks, &raid::all(&b.pc)).len() == 2, &blocks);
    go(b, "started", Ok(raids::start()));
    let Some(raid) = find(b) else { return b.expect("it is back", false, b.pc.read("/proc/mdstat")) };
    let fix = raids::delete(&b.pc, &raid);
    go(b, "deleted", fix);
    b.expect("nothing of it is left", find(b).is_none() && block(b, &one).holds.is_empty() && block(b, &three).holds.is_empty(), block(b, &one));
}

fn start_of(name: &str, size: usize) -> Vec<u8> {
    let mut bytes = vec![];
    let _ = fs::File::open(name).and_then(|from| from.take(size as u64).read_to_end(&mut bytes));
    bytes
}

fn a_failing_drive(b: &mut Bench) {
    let [_, _, whole, _, name] = names();
    let failing = block(b, &name);
    fs::create_dir_all("/home/tester").and_then(|()| std::os::unix::fs::chown("/home/tester", Some(1000), Some(1000))).expect("a home");
    let path = Path::new("/home/tester/a copy.img");
    let fix = rescue::to_file(&b.pc, &failing, path);
    let said = ends(b, "copied into a file", fix, ended::PARTLY);
    b.expect("it says what is missing", said.iter().any(|line| line.starts_with("1 KB of 200.0 MB couldn't be read")), &said);
    let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    b.expect("as long as the drive", size == failing.size, (size, failing.size));
    b.expect("its beginning is there", start_of(&failing.path, 4096) == start_of(&path.to_string_lossy(), 4096), ());
    let target = Around::of(&b.pc).target(&b.pc, &whole).map(|t| t.words()).unwrap_or_default();
    let fix = rescue::to_drive(&b.pc, &failing, &target);
    ends(b, "copied onto a drive", fix, ended::PARTLY);
    b.expect("the same is on it", start_of(&format!("/dev/{whole}"), 4096) == start_of(&failing.path, 4096), ());
}

/// The server is the kernel of the same PC, with a file as its drive.
fn a_server(b: &mut Bench) {
    const NAME: &str = "iqn.2003-01.org.example:files";
    const PORTAL: &str = "127.0.0.1:3260";
    let modules = ["target_core_mod", "target_core_file", "iscsi_target_mod", "iscsi_tcp"];
    let there = modules.iter().all(|name| b.pc.run(["modprobe", name]).0 == 0);
    let config = "/sys/kernel/config";
    if !Path::new(&format!("{config}/target")).exists() {
        b.pc.run(["mount", "-t", "configfs", "configfs", config]);
    }
    b.expect("the kernel can be a server", there && Path::new(&format!("{config}/target")).exists(), ());
    let write = |file: String, text: &str| fs::write(&file, text).unwrap_or_else(|e| println!("{file}: {e}"));
    let make = |folder: String| fs::create_dir_all(&folder).unwrap_or_else(|e| println!("{folder}: {e}"));
    let _ = fs::File::create("/srv/drive.img").and_then(|file| file.set_len(64 << 20));
    let store = format!("{config}/target/core/fileio_0/files");
    make(store.clone());
    write(format!("{store}/control"), "fd_dev_name=/srv/drive.img,fd_dev_size=67108864");
    write(format!("{store}/enable"), "1");
    let group = format!("{config}/target/iscsi/{NAME}/tpgt_1");
    make(format!("{config}/target/iscsi"));
    make(format!("{config}/target/iscsi/{NAME}"));
    make(group.clone());
    make(format!("{group}/lun/lun_0"));
    let _ = std::os::unix::fs::symlink(&store, format!("{group}/lun/lun_0/files"));
    make(format!("{group}/np/{PORTAL}"));
    // everybody with the name and the password
    for (name, value) in [("authentication", "1"), ("generate_node_acls", "1"), ("demo_mode_write_protect", "0"), ("cache_dynamic_acls", "1")] {
        write(format!("{group}/attrib/{name}"), value);
    }
    write(format!("{group}/param/AuthMethod"), "CHAP");
    write(format!("{group}/auth/userid"), "alex");
    write(format!("{group}/auth/password"), "secret words 123");
    write(format!("{group}/enable"), "1");

    let fix = serverdrives::find("127.0.0.1");
    go(b, "asked", fix);
    let known = |b: &Bench| {
        let (_, said) = b.ask(iscsi::LOOK);
        serverdrives::all(&b.pc, &said)
    };
    let (name, all) = known(b);
    println!("{name}\n{all:?}");
    let Some(target) = all.iter().find(|one| one.target.name == NAME).map(|one| one.target.clone()) else {
        return b.expect("it has a drive for this PC", false, &all);
    };
    b.expect("this PC has a name", name.starts_with("iqn."), &name);
    let wrong = serverdrives::connect(&target, false, "alex", &Secret::new("another password")).map(|fix| b.ask(&fix.id));
    b.expect("not with a wrong password", wrong.as_ref().is_ok_and(|(code, _)| *code != ended::DONE), &wrong);
    println!("{wrong:?}");
    let fix = serverdrives::connect(&target, true, "alex", &Secret::new("secret words 123"));
    go(b, "connected", fix);
    let (_, all) = known(b);
    let one = all.iter().find(|one| one.target == target).cloned().unwrap_or_default();
    b.expect("its drive is there", one.start == Some(true) && one.disks.as_ref().is_some_and(|disks| disks.len() == 1), &one);
    let disk = one.disks.unwrap_or_default().concat();
    b.expect("and in the list of drives", block(b, &disk).size == 64 << 20, block(b, &disk));
    go(b, "not at the start", Ok(serverdrives::at_start(&target, false)));
    b.expect("it says so", known(b).1.iter().any(|one| one.target == target && one.start == Some(false)), ());
    // what is mounted of it goes first
    b.pc.run(["mkfs.ext4", "-F", "-q", &format!("/dev/{disk}")]);
    fs::create_dir_all("/mnt/far").expect("a folder");
    b.pc.run(["mount", &format!("/dev/{disk}"), "/mnt/far"]);
    b.expect("mounted", mounted(b, "/mnt/far"), ());
    go(b, "disconnected", Ok(serverdrives::disconnect(&target)));
    b.expect("nothing is mounted, and the drive is gone", !mounted(b, "/mnt/far") && !Path::new(&format!("/dev/{disk}")).exists(), ());
    go(b, "forgotten", Ok(serverdrives::forget(&target)));
    b.expect("nobody knows it any more", !known(b).1.iter().any(|one| one.target == target), known(b));
}

pub fn run(b: &mut Bench) {
    let there = wait_for(30, || ["sda", "sdb", "sdc", "sdd", "sde"].iter().all(|name| Path::new(&format!("/sys/block/{name}")).exists()));
    b.expect("the drives are there", there, b.sh(&["lsblk"]));
    if !there || !Path::new("/dev/vda").exists() {
        return;
    }
    let chosen = b.words.clone();
    let parts: [(&str, fn(&mut Bench)); 5] =
        [("encryption", encryption), ("fstab", at_each_start), ("raid", a_raid), ("rescue", a_failing_drive), ("iscsi", a_server)];
    for (name, part) in parts {
        if chosen.is_empty() || chosen.iter().any(|one| one == name) {
            println!("\n######## {name}");
            part(b);
        }
    }
}
