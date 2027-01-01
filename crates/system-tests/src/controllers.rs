// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Game controllers that the kernel makes of what this program tells it: whether their buttons, sticks and motors are understood, and who may use
//! them. It needs a kernel with uinput and uhid, and udev.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

use crew::controllers::live::{Live, layout};
use crew::controllers::{self, All, Controller, Way, allow_raw, allow_virtual, stop_raw};

use crate::bench::{Bench, wait_for};

mod ask {
    use nix::{ioctl_none, ioctl_readwrite_buf, ioctl_write_buf, ioctl_write_int};
    ioctl_none!(create, b'U', 1);
    ioctl_write_buf!(setup, b'U', 3, [u8; 92]);
    ioctl_write_buf!(axis, b'U', 4, [u8; 28]);
    ioctl_write_int!(kind, b'U', 100);
    ioctl_write_int!(key, b'U', 101);
    ioctl_write_int!(turn, b'U', 103);
    ioctl_write_int!(force, b'U', 107);
    ioctl_readwrite_buf!(begin, b'U', 200, [u8; 104]);
    ioctl_write_buf!(end, b'U', 201, [u8; 104]);
}

const KEY: u16 = 1;
const TURN: u16 = 3;
const FORCE: u16 = 21;

/// A controller with two buttons, a stick and a motor.
struct Made {
    file: File,
    /// How strong the two motors are to be.
    strong: Option<(u16, u16)>,
}

impl Made {
    fn new() -> std::io::Result<Made> {
        let file = OpenOptions::new().read(true).write(true).custom_flags(nix::libc::O_NONBLOCK).open("/dev/uinput")?;
        let fd = file.as_raw_fd();
        let mut setup = [0u8; 92];
        for (at, word) in [3u16, 0x045e, 0x028e, 0x0114].into_iter().enumerate() {
            setup[at * 2..at * 2 + 2].copy_from_slice(&word.to_ne_bytes());
        }
        setup[8..19].copy_from_slice(b"Sample Pad\0");
        setup[88..].copy_from_slice(&4u32.to_ne_bytes());
        // SAFETY: each call gets a number or a block of the size that the kernel has for it
        unsafe {
            for kind in [KEY, TURN, FORCE] {
                ask::kind(fd, kind.into())?;
            }
            for key in [0x130, 0x131] {
                ask::key(fd, key)?;
            }
            for axis in [0u16, 1] {
                ask::turn(fd, axis.into())?;
                let mut about = [0u8; 28];
                about[..2].copy_from_slice(&axis.to_ne_bytes());
                for (at, number) in [0i32, -32768, 32767, 0, 0, 0].into_iter().enumerate() {
                    about[4 + at * 4..8 + at * 4].copy_from_slice(&number.to_ne_bytes());
                }
                ask::axis(fd, &[about])?;
            }
            ask::force(fd, 0x50)?;
            ask::setup(fd, &[setup])?;
            ask::create(fd)?;
        }
        Ok(Made { file, strong: None })
    }

    fn says(&mut self, kind: u16, code: u16, value: i32) {
        for (kind, code, value) in [(kind, code, value), (0, 0, 0)] {
            let mut event = vec![0u8; 16];
            event.extend(kind.to_ne_bytes());
            event.extend(code.to_ne_bytes());
            event.extend(value.to_ne_bytes());
            self.file.write_all(&event).expect("the kernel takes it");
        }
    }

    /// Takes an effect from the kernel, as a driver would, and says how strong the two motors are to be. None: nobody wants one.
    fn shaken(&mut self) -> Option<(u16, u16)> {
        let mut event = [0u8; 24];
        while self.file.read_exact(&mut event).is_ok() {
            let word = |at: usize| u16::from_ne_bytes([event[at], event[at + 1]]);
            let fd = self.file.as_raw_fd();
            match (word(16), word(18)) {
                (0x0101, 1) => {
                    let mut upload = [[0u8; 104]];
                    upload[0][..4].copy_from_slice(&event[20..]);
                    // SAFETY: a block of the size that the kernel has for it
                    unsafe {
                        ask::begin(fd, &mut upload).expect("an effect");
                        let part = |at: usize| u16::from_ne_bytes([upload[0][8 + at], upload[0][9 + at]]);
                        self.strong = Some((part(16), part(18)));
                        ask::end(fd, &upload).expect("the end of it");
                    }
                }
                (FORCE, _) if event[20] == 1 => return self.strong,
                _ => (),
            }
        }
        None
    }
}

/// A controller by Bluetooth that speaks HID: 16 buttons and two sticks.
fn by_hid() -> std::io::Result<File> {
    const ABOUT: &[u8] = &[
        0x05, 0x01, 0x09, 0x05, 0xa1, 0x01, 0x05, 0x09, 0x19, 0x01, 0x29, 0x10, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x10, 0x81, 0x02, 0x05,
        0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x33, 0x09, 0x34, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x04, 0x81, 0x02, 0xc0,
    ];
    let mut event = 11u32.to_ne_bytes().to_vec();
    let mut name = b"Sample HID Pad".to_vec();
    name.resize(128 + 64 + 64, 0);
    event.extend(name);
    event.extend((ABOUT.len() as u16).to_ne_bytes());
    event.extend(5u16.to_ne_bytes());
    [0x1234u32, 0x0abc, 1, 0].iter().for_each(|n| event.extend(n.to_ne_bytes()));
    event.extend(ABOUT);
    let mut file = OpenOptions::new().read(true).write(true).open("/dev/uhid")?;
    file.write_all(&event)?;
    Ok(file)
}

fn find(all: &All, name: &str) -> Option<Controller> {
    all.controllers.iter().find(|one| one.pad.name == name).cloned()
}

/// The rights of a device, and what udev thinks of it.
fn rights(b: &Bench, device: &str) -> (u32, bool) {
    let mode = fs::metadata(device).map_or(0, |about| about.permissions().mode() & 0o777);
    (mode, b.sh(&["udevadm", "info", "-q", "property", "-n", device]).contains(":uaccess:"))
}

pub fn run(b: &mut Bench) {
    let (mut made, mut hid) = match (Made::new(), by_hid()) {
        (Ok(made), Ok(hid)) => (made, hid),
        (a, c) => return b.expect("two made-up controllers", false, (a.err(), c.err())),
    };
    let mut all = controllers::read(&b.pc);
    wait_for(20, || {
        all = controllers::read(&b.pc);
        find(&all, "Sample Pad").is_some() && find(&all, "Sample HID Pad").is_some_and(|one| one.raw.is_some())
    });
    println!("{all:#?}");
    let (Some(first), Some(second)) = (find(&all, "Sample Pad"), find(&all, "Sample HID Pad")) else {
        return b.expect("both are found", false, &all);
    };
    b.expect("one is of a program, the other by Bluetooth", (first.pad.way, second.pad.way) == (Way::Program, Way::Bluetooth), (&first, &second));
    let sticks = (layout(&first.pad).sticks, layout(&second.pad).sticks);
    b.expect("their sticks", sticks == (vec![(0, 1)], vec![(0, 1), (3, 4)]), sticks);

    match Live::open(&b.pc, &first.pad, || ()) {
        Ok(mut live) => {
            made.says(KEY, 0x130, 1);
            let pressed = wait_for(5, || live.now().pressed.contains(&0x130));
            b.expect("a button is seen", pressed, live.now().pressed);
            made.says(KEY, 0x130, 0);
            made.says(TURN, 0, 32767);
            let turned = wait_for(5, || live.now().pressed.is_empty() && live.now().stick((0, 1)).0 > 0.99);
            b.expect("a stick is seen", turned, live.now().stick((0, 1)));
            b.expect("it can shake", live.can_rumble(), "");
            // the kernel waits for the answer of the driver, which is this test
            let shaken = std::thread::scope(|threads| {
                let motor = threads.spawn(|| {
                    let mut strong = None;
                    wait_for(10, || {
                        strong = made.shaken();
                        strong.is_some()
                    });
                    strong
                });
                let said = live.rumble();
                (said, motor.join().expect("no panic"))
            });
            b.expect("and does", shaken == (Ok(()), Some((0xbfff, 0xbfff))), shaken);
        }
        Err(why) => b.expect("it can be tried", false, why),
    }
    match Live::open(&b.pc, &second.pad, || ()) {
        Ok(live) => {
            // 16 buttons, of which the second and the fifth are down, and four axes
            let mut event = 12u32.to_ne_bytes().to_vec();
            event.extend(6u16.to_ne_bytes());
            event.extend([0b0001_0010, 0, 0x80, 0x80, 0xff, 0x00]);
            hid.write_all(&event).expect("the kernel takes it");
            let seen = wait_for(5, || live.now().pressed.len() == 2 && live.now().stick((3, 4)) == (1.0, -1.0));
            b.expect("one that speaks HID, too", seen, (live.now().pressed, live.now().stick((3, 4))));
        }
        Err(why) => b.expect("the second can be tried", false, why),
    }

    let raw =
        b.pc.list("/dev").into_iter().map(|path| path.display().to_string()).find(|path| {
            path.starts_with("/dev/hidraw") && b.sh(&["udevadm", "info", "-q", "path", "-n", path]).to_uppercase().contains(":1234:0ABC.")
        });
    let Some(raw) = raw else { return b.expect("its raw device", false, "") };
    println!("{raw}: {:?}, /dev/uinput: {:?}", rights(b, &raw), rights(b, "/dev/uinput"));
    let pads: Vec<_> = controllers::read(&b.pc).controllers.into_iter().filter(|one| one.raw.is_some()).map(|one| one.pad).collect();
    for (what, on, device) in
        [("the user at the PC may use all of it", allow_raw(&pads), &raw[..]), ("and make virtual ones", allow_virtual(true), "/dev/uinput")]
    {
        let (code, said) = b.ask(&on.id);
        println!("{}", said.join("\n"));
        let now = rights(b, device);
        b.expect(what, code == 0 && now == (0o660, true), (code, now));
    }
    let rules = controllers::read(&b.pc).rules;
    b.expect("the page knows about both", rules.makes && rules.raw.contains(&(0x1234, 0x0abc)), &rules);
    let gone: Vec<i32> = [stop_raw(), allow_virtual(false)].iter().map(|fix| b.ask(&fix.id).0).collect();
    let left = fs::exists("/etc/udev/rules.d/70-tux-crew-controllers.rules").unwrap_or(true);
    b.expect("nothing is left of the rules", gone == [0, 0] && !left, (gone, left));
}
