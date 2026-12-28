// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Writing an image to a USB stick, for real. It needs an emulated PC with a stick of at least 128 MB in it, whose first partition has ext4, and a
//! built-in drive of another kind. Everything on the stick is lost.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crew::base64;
use crew::drives;
use crew::step::ended;
use crew::stick::{self, No};
use crew::sticks::{self, Row};
use nix::fcntl::OFlag;

use crate::bench::{Bench, put, wait_for};

/// The last piece of it is a small one.
const SIZE: usize = (48 << 20) + 3 * 2048;
// how the helper ends when it refuses, and when something is different from what the window saw
const WRONG: i32 = 2;
const CHANGED: i32 = 4;

/// An image as it is for a stick, with a table of partitions and without anything that repeats.
fn an_image(path: &Path, size: usize) -> Vec<u8> {
    let mut bytes = vec![0; size];
    File::open("/dev/urandom").and_then(|mut from| from.read_exact(&mut bytes)).expect("random bytes");
    bytes[446..510].fill(0);
    bytes[446..462].copy_from_slice(&[0x80, 0, 0, 0, 0x17, 0, 0, 0, 0, 0, 0, 0, 0, 0x40, 1, 0]);
    bytes[510..512].copy_from_slice(&[0x55, 0xaa]);
    bytes[0x8001..0x8006].copy_from_slice(b"CD001");
    bytes[0x8050..0x8054].copy_from_slice(&((size / 2048) as u32).to_le_bytes());
    put(path, &bytes, 0o600);
    std::os::unix::fs::chown(path, Some(1000), Some(1000)).expect("the image of the user");
    bytes
}

fn start_of(name: &str, size: usize) -> Vec<u8> {
    let mut bytes = vec![0; size];
    File::open(format!("/dev/{name}")).and_then(|mut from| from.read_exact(&mut bytes)).expect("the stick can be read");
    bytes
}

fn the_stick(b: &Bench) -> Option<Row> {
    sticks::read(&b.pc).into_iter().next()
}

pub fn run(b: &mut Bench) {
    let there = wait_for(30, || stick::all(&b.pc).first().is_some_and(|stick| Path::new(&format!("/dev/{}1", stick.name)).exists()));
    let all: Vec<String> = fs::read_dir("/sys/block").into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into()).collect();
    b.expect("the stick is there", there, &all);
    let Some(row) = the_stick(b) else { return };
    println!("{all:?}\n{row:?}");
    let name = row.stick.name.clone();
    b.expect("and is the only one that is offered", stick::all(&b.pc).len() == 1 && all.iter().any(|other| other.starts_with("vd")), &all);

    fs::create_dir_all("/home/tester").and_then(|()| std::os::unix::fs::chown("/home/tester", Some(1000), Some(1000))).expect("a home");
    let path = PathBuf::from("/home/tester/a new system.iso");
    let bytes = an_image(&path, SIZE);
    let line = |mark: &str, name: &str| format!("write-stick {name} {mark} {SIZE} {}", base64::encode(path.to_str().unwrap().as_bytes()));

    // ---------- what is refused
    let before = start_of(&name, 1 << 20);
    for inside in all.iter().filter(|other| other.starts_with("vd")) {
        let (code, said) = b.ask(&line(&row.stick.mark, inside));
        b.expect("no drive that is built in", code == WRONG && said.concat().contains("there is no USB stick"), &said);
    }
    let (code, said) = b.ask(&line("b3RoZXI=", &name));
    b.expect("no other stick than the one that was chosen", code == CHANGED, &said);
    let part = format!("/dev/{name}1");
    fs::create_dir_all("/boot").expect("a folder");
    b.expect("mounted for the system", b.pc.run(["mount", &part, "/boot"]).0 == 0, ());
    let used = the_stick(b).map(|row| row.stick.no);
    b.expect("the list says so", used == Some(Some(No::Used("/boot".into()))), &used);
    let (code, said) = b.ask(&line(&row.stick.mark, &name));
    b.expect("nothing that the system uses", code == WRONG && said.concat().contains("the system uses it, at /boot"), &said);
    b.pc.run(["umount", "/boot"]);
    {
        let _held = File::options().read(true).custom_flags(OFlag::O_EXCL.bits()).open(&part).expect("held");
        let (code, said) = b.ask(&line(&row.stick.mark, &name));
        b.expect("nothing that somebody else holds", code == ended::HELD, &said);
    }
    b.expect("and nothing was written", start_of(&name, 1 << 20) == before, ());

    // ---------- all of the way, as from the window
    let place = "/run/media/tester/OLD";
    fs::create_dir_all(place).expect("a folder");
    b.expect("mounted for the user", b.pc.run(["mount", &part, place]).0 == 0, ());
    let blocks = drives::read(&b.pc).unwrap_or_default();
    let whole = blocks.iter().find(|block| block.path == format!("/dev/{name}"));
    let inside = whole.is_some_and(|whole| whole.inside.iter().any(|one| one.path == part && one.places == [place] && one.plugged));
    b.expect(
        "the page Drives knows what is inside of what",
        !b.pc.have("lsblk") || inside && !blocks.iter().any(|block| block.path == part),
        &blocks,
    );
    let _ = fs::write(format!("{place}/letter"), "dear");
    let row = the_stick(b).expect("the stick");
    let fix = sticks::image(&path).and_then(|image| sticks::write(&b.pc, &image, &row));
    b.expect("there is a step", fix.is_ok(), fix.as_ref().err());
    let Ok(fix) = fix else { return };
    println!("{}\n{}\n{}", fix.title, fix.note, fix.lost);
    let (code, said) = b.ask(&fix.id);
    println!("{}", said.join("\n"));
    b.expect("written", code == ended::DONE, &said);
    b.expect("it isn't mounted any more", !fs::read_to_string("/proc/mounts").unwrap_or_default().contains(place), ());
    b.expect("the stick has the image", start_of(&name, SIZE) == bytes, ());
    let seen = b.pc.run(["blockdev", "--rereadpt", &format!("/dev/{name}")]).0;
    b.expect("nobody holds it any more", seen == 0 && Path::new(&part).exists(), seen);

    // ---------- the image goes wrong on its way, and the stick is pulled out
    let mut other = File::options().write(true).open(&path).expect("the image");
    other.set_len(SIZE as u64 / 2).expect("shorter");
    let row = the_stick(b).expect("the stick");
    let (code, said) = b.ask(&line(&row.stick.mark, &name));
    b.expect("an image that has become shorter", code == ended::FAILED && said.concat().contains("isn't as long"), &said);
    other.set_len(SIZE as u64).and_then(|()| other.seek(SeekFrom::Start(0))).and_then(|_| other.write_all(&bytes)).expect("whole again");
    let (delete, device) = (format!("/sys/block/{name}/device/delete"), format!("/dev/{name}"));
    let puller = std::thread::spawn(move || {
        // as soon as the first of it is on the stick
        let begun = wait_for(60, || start_of(device.trim_start_matches("/dev/"), 4096)[..446] != [0; 446]);
        std::thread::sleep(Duration::from_millis(300));
        begun && fs::write(delete, "1").is_ok()
    });
    let mut wipe = File::options().write(true).open(format!("/dev/{name}")).expect("the stick");
    wipe.write_all(&[0; 4096]).and_then(|()| wipe.sync_all()).expect("an empty beginning");
    drop(wipe);
    let row = the_stick(b).expect("the stick");
    let (code, said) = b.ask(&line(&row.stick.mark, &name));
    println!("{}", said.join("\n"));
    let pulled = puller.join().unwrap_or(false);
    b.expect("pulled out while it was written", pulled && code == ended::FAILED && said.concat().contains("only a part"), (pulled, code, &said));
    b.expect("and the list is empty", the_stick(b).is_none(), ());
}
