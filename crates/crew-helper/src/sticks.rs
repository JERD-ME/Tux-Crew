// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Writes an image to a USB stick or a memory card, which erases all of it. Which drives that may be, `crew_base::stick` says, and it is asked
//! again here. The kernel gives the drive to nobody else meanwhile, and gives it to nobody at all as long as something uses it.

use std::fs::File;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use crew_base::stick::{self, No, Stick};
use crew_base::text::{human, reason};
use crew_base::typed::{self, Said};
use crew_base::{base64, ended};
use nix::errno::Errno;
use nix::fcntl::{OFlag, PosixFadviseAdvice, open, posix_fadvise};
use nix::sys::signal::Signal;
use nix::sys::stat::Mode;

use crate::helper::{CHANGED, Helper, Step, WRONG};
use crate::out::name_of;
use crate::run::{end_group, start};
use crate::watch::Why;

const IN_USE: &str = "Something still uses this drive, so nothing was written to it. Close what is open on it, and try again.";

/// The group that the user's own files belong to. Without one, only the user's own rights count.
fn group_of(h: &Helper, uid: u32) -> u32 {
    let known = nix::unistd::User::from_uid(uid.into()).ok().flatten().map(|user| user.gid.as_raw());
    // accounts of a network are in no file, but the folder of the session is theirs
    known.or_else(|| h.pc.path(format!("/run/user/{uid}")).metadata().ok().map(|about| about.gid())).filter(|gid| *gid != 0).unwrap_or(65534)
}

/// Whose rights a program has.
#[derive(Clone, Copy, PartialEq)]
enum Rights {
    /// Those of the user who typed the password: it can't read any file for them that isn't theirs to read.
    User,
    Admin,
}

/// How two programs ended that were run together.
struct Ended {
    /// The first one went well.
    first: bool,
    code: i32,
    stopped: bool,
}

impl Helper {
    fn with(&self, rights: Rights, cmd: &[&str]) -> Option<Command> {
        let mut command = self.command(cmd)?;
        if let Some(uid) = self.user.filter(|_| rights == Rights::User) {
            command.gid(group_of(self, uid)).uid(uid); // this also takes away all other groups
        }
        command.stderr(self.out.stdio()).process_group(0);
        Some(command)
    }

    /// Runs two programs, the second one with what comes out of the first, like "one | other" in a terminal.
    fn passes(&mut self, from: (Rights, &[&str]), to: (Rights, &[&str]), news: &mut dyn FnMut(&Helper)) -> Result<Ended, i32> {
        let (Some(mut gives), Some(mut takes)) = (self.with(from.0, from.1), self.with(to.0, to.1)) else { return Err(ended::MISSING) };
        let line = |(rights, cmd): (Rights, &[&str])| typed::line(cmd, rights == Rights::Admin);
        // only one "$ " for both
        self.types(Said::Command(&format!("{} | {}", line(from), line(to).trim_start_matches("$ "))));
        let failed = |h: &Helper, name: &str, e: std::io::Error| {
            h.types(Said::Ended(None));
            h.end(ended::FAILED, format!("{name}: {}", reason(&e)))
        };
        let mut first = match start(gives.stdout(Stdio::piped())) {
            Ok(first) => first,
            Err(e) => return failed(self, from.1[0], e),
        };
        if let Some(pipe) = first.stdout.take() {
            takes.stdin(pipe);
        }
        let second = start(&mut takes);
        drop(takes); // with its end of the pipe
        let ended = match second {
            Ok(mut second) => {
                let stop = &mut |_: &Helper, child: &std::process::Child, why| {
                    if why == Why::Gone {
                        return false; // the window is closed: half an image is of no use to anybody
                    }
                    end_group(child, Signal::SIGTERM);
                    true
                };
                Ok(self.watch(&mut second, Duration::from_secs(1), &mut |h, _| news(h), stop))
            }
            Err(e) => Err(e),
        };
        if !matches!(ended, Ok((0, false))) {
            let _ = first.kill(); // nobody listens to it any more
        }
        let first = first.wait().is_ok_and(|status| status.success());
        match ended {
            Ok((code, stopped)) => Ok(Ended { first, code, stopped }),
            Err(e) => failed(self, to.1[0], e),
        }
    }
}

/// How many bytes went from this drive and to it since it is there. None: the kernel doesn't count that.
fn traffic(h: &Helper, name: &str) -> Option<(u64, u64)> {
    let of = |file: &str| h.pc.read(format!("/sys/block/{name}/{file}"));
    let counts = of("stat").filter(|_| of("queue/iostats").is_none_or(|on| on.trim() != "0"))?;
    let bytes = |place: usize| counts.split_whitespace().nth(place)?.parse::<u64>().ok()?.checked_mul(512);
    Some((bytes(2)?, bytes(6)?))
}

/// This drive, if it is still the one that was chosen and nothing speaks against it.
fn chosen(h: &Helper, name: &str, mark: &str) -> Result<Stick, i32> {
    let Some(stick) = stick::one(&h.pc, name) else { return h.end(WRONG, "Refused: there is no USB stick or memory card of that name.") };
    if stick.mark != mark {
        return h.end(CHANGED, "Another drive is in its place now, so nothing was written. Rescan first.");
    }
    let why = match &stick.no {
        None => return Ok(stick),
        Some(No::ReadOnly) => "nothing can be written to it. Some have a switch for that".into(),
        Some(No::Used(place)) => format!("the system uses it, at {}", name_of(place)),
        Some(No::Swap) => "the system uses it as swap space".into(),
        Some(No::Held(what)) => format!("something on it is at work: {what}"),
        Some(No::AtStart(file)) => format!("{file} names it, so it belongs to this PC"),
    };
    h.end(WRONG, format!("Refused: {why}."))
}

/// Takes the drive, so that nobody else can use or mount it.
fn taken(h: &Helper, stick: &Stick) -> Result<File, i32> {
    let path = h.pc.path(format!("/dev/{}", stick.name));
    let flags = OFlag::O_RDWR | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let file = match open(&path, flags, Mode::empty()) {
        Ok(file) => File::from(file),
        Err(Errno::EBUSY) => return h.end(ended::HELD, IN_USE),
        Err(Errno::EROFS) => return h.end(WRONG, "Refused: nothing can be written to it. Some have a switch for that."),
        Err(e) => return h.end(ended::FAILED, format!("The drive can't be opened: {}.", reason(&e.into()))),
    };
    let about = file.metadata().map_err(|_| ended::FAILED)?;
    let number = format!("{}:{}", libc::major(about.rdev()), libc::minor(about.rdev()));
    if !h.pc.made_up() && (!about.file_type().is_block_device() || number != stick.number) {
        return h.end(CHANGED, "Another drive is in its place now, so nothing was written. Rescan first.");
    }
    Ok(file)
}

fn unmount(h: &Helper, stick: &Stick) -> Step {
    if let Some(folder) = h.known_list()?.folders().find(|folder| stick::is_away(&h.pc, folder) && stick.could_have(&h.pc, folder)) {
        let why = "is on your never-touch list, isn't there now, and could be on this drive. Mount it first.";
        return h.end(ended::KEPT, format!("{} {why}", name_of(folder)));
    }
    h.spare(&stick.places.iter().map(|place| place.as_path()).collect::<Vec<_>>())?;
    for place in &stick.places {
        let Some(place) = place.to_str() else { return h.end(ended::HELD, "Unmount it first: the name of its folder isn't text.") };
        if !h.run(&["umount", place]) {
            return h.end(ended::HELD, IN_USE);
        }
    }
    Ok(())
}

/// write-stick <drive> <its mark> <bytes of the image> <path of the image, in base64>
pub fn write_stick(h: &mut Helper, words: &[&str]) -> Step {
    let [name, mark, size, image] = words else { return h.unsupported() };
    let image = base64::decode(image).and_then(|path| String::from_utf8(path).ok()).filter(|path| Path::new(path).is_absolute());
    let size: Option<u64> = size.parse().ok().filter(|n| *n > 0 && *n % 512 == 0);
    let (Some(image), Some(size)) = (image, size) else { return h.end(WRONG, "Refused: that isn't an image of a drive.") };
    if !["cat", "dd", "umount"].iter().all(|name| h.have(name)) {
        return h.unsupported();
    }
    if h.user.is_none() && !h.pc.made_up() {
        return h.end(WRONG, "Refused: it isn't known who asks for this.");
    }
    let stick = chosen(h, name, mark)?;
    if size > stick.size {
        return h.end(WRONG, format!("Refused: the image has {}, and the drive only {}.", human(size), human(stick.size)));
    }
    unmount(h, &stick)?;
    let drive = taken(h, &stick)?;
    // it can't be another one any more from here on
    if !chosen(h, name, mark)?.places.is_empty() {
        return h.end(ended::HELD, IN_USE);
    }
    write(h, &image, &stick, &drive, size)?;
    compare(h, &image, &stick, &drive, size)
}

/// Here and below, the file is only opened with the rights of the user, and the drive only with those of the administrator.
fn write(h: &mut Helper, image: &str, stick: &Stick, drive: &File, size: u64) -> Step {
    let to = format!("of={}", h.pc.path(format!("/dev/{}", stick.name)).display());
    // past the memory of the PC and right to the drive: otherwise the progress would be that of the memory
    let dd = ["dd", &to, "bs=4M", "iflag=fullblock", "oflag=direct", "conv=nocreat,fsync", "status=progress"];
    let before = traffic(h, &stick.name);
    let ended = h.passes((Rights::User, &["cat", image]), (Rights::Admin, &dd), &mut |_| ())?;
    let good = ended.code == 0 && ended.first && drive.sync_all().is_ok();
    let there = before.zip(traffic(h, &stick.name)).map(|((_, before), (_, after))| after.saturating_sub(before));
    // the end of it can go there as a whole page of memory, which some processors have up to 64 KB large
    let whole = there.is_none_or(|there| (size..size + (1 << 16)).contains(&there));
    if good && whole && !ended.stopped {
        return Ok(());
    }
    if there == Some(0) {
        return h.end(if ended.stopped { ended::STOPPED } else { ended::FAILED }, "Nothing was written to the drive.");
    }
    if good && !whole {
        h.say("The image isn't as long as it was before: maybe it is still being downloaded.");
    }
    let half = "The drive has only a part of the image now, and what was on it before is gone. Write the image again.";
    h.end(if ended.stopped { ended::STOPPED } else { ended::FAILED }, half)
}

/// Cheap sticks can say that they are larger than they are, and old ones lose what is written to them. Only reading it back shows that.
fn compare(h: &mut Helper, image: &str, stick: &Stick, drive: &File, size: u64) -> Step {
    if !h.have("cmp") || !h.have("head") {
        h.say("The image was written. It couldn't be read back and compared, because the program cmp isn't there. It is in the package diffutils.");
        return Ok(());
    }
    let _ = posix_fadvise(drive, 0, 0, PosixFadviseAdvice::POSIX_FADV_DONTNEED); // from the drive itself, not from the memory of the PC
    h.say("Reading it back and comparing it with the image…");
    let (whole, bytes, path) = (human(size), size.to_string(), h.pc.path(format!("/dev/{}", stick.name)).display().to_string());
    let (before, mut last) = (traffic(h, &stick.name), String::new());
    let ended = h.passes((Rights::Admin, &["head", "-c", &bytes, &path]), (Rights::User, &["cmp", image, "-"]), &mut |h| {
        let Some(((before, _), (now, _))) = before.zip(traffic(h, &stick.name)) else { return };
        let now = human(now.saturating_sub(before).min(size));
        if now != last {
            h.out.bytes(format!("\r{now} of {whole} read").as_bytes());
            last = now;
        }
    });
    if !last.is_empty() {
        h.out.bytes(b"\n");
    }
    let ended = ended?;
    if ended.stopped {
        return h.end(ended::STOPPED, "The image was written, but it wasn't compared to its end.");
    }
    if ended.code != 0 || !ended.first {
        let text = "What the drive gives back isn't what was written to it. It is broken, or smaller than it says. Don't rely on it.";
        return h.end(ended::FAILED, text);
    }
    h.say("The drive has the whole image, and everything on it was read back and is right. You can take it out now.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Bench, words};
    use crew_base::stick::made_up;
    use std::fs;

    const BLOCKS: u64 = 8192;

    struct Desk {
        b: Bench,
        image: std::path::PathBuf,
    }

    impl Desk {
        fn new() -> Desk {
            let b = Bench::new();
            made_up::drive(&b.pc, "sda", "ata1", 9 * BLOCKS, 1);
            made_up::drive(&b.pc, "sdb", "usb1/1-4/1-4:1.0", BLOCKS, 1);
            b.pc.put("/dev/sda", "the system");
            b.pc.put("/dev/sdb", vec![7; BLOCKS as usize * 512]);
            let image = b.pc.put("/home/alex/my linux.iso", (0..2_000_896u32).map(|n| (n * 7 / 3) as u8).collect::<Vec<_>>());
            for name in ["cat", "cmp", "head"] {
                b.program(name, &format!("exec /usr/bin/{name} \"$@\""));
            }
            let d = Desk { b, image };
            d.dd("");
            d.b.tells(&["umount"]);
            d
        }
        /// With what the kernel would count. first: what it does before.
        fn dd(&self, first: &str) {
            let stat = self.b.pc.put("/sys/block/sdb/stat", " 9 0 8 0 9 0 24 0 0 0 0\n");
            let (stat, image) = (stat.display(), self.image.display());
            let count = format!("n=$(/usr/bin/stat -c %s '{image}'); echo \" 9 0 8 0 9 0 $((24 + (n + 4095) / 4096 * 8)) 0 0 0 0\" > {stat}");
            self.b.program("dd", &format!("{first}\n/usr/bin/dd \"$@\" conv=notrunc || exit 1; {count}"));
        }
        fn mark(&self) -> String {
            stick::one(&self.b.pc, "sdb").unwrap().mark
        }
        fn line(&self) -> String {
            format!("write-stick sdb {} 2000896 {}", self.mark(), base64::encode(self.image.to_str().unwrap().as_bytes()))
        }
        fn drive(&self) -> Vec<u8> {
            fs::read(self.b.pc.path("/dev/sdb")).unwrap()
        }
        fn untouched(&self) -> bool {
            self.drive().iter().all(|b| *b == 7) && fs::read(self.b.pc.path("/dev/sda")).unwrap() == b"the system"
        }
    }

    #[test]
    fn the_whole_image_and_nothing_behind_it() {
        let d = Desk::new();
        let mut h = d.b.helper();
        assert_eq!(h.act(&d.line()), Ok(()));
        let (drive, image, said) = (d.drive(), fs::read(&d.image).unwrap(), d.b.said());
        assert!(drive[..image.len()] == image && drive[image.len()..].iter().all(|b| *b == 7) && drive.len() == BLOCKS as usize * 512);
        for part in ["2000896 bytes", "Reading it back and comparing", "everything on it was read back and is right"] {
            assert!(said.contains(part), "{part}: {said}");
        }
        assert!(!said.contains("RAN umount"));
    }

    #[test]
    fn only_the_one_that_was_chosen() {
        let d = Desk::new();
        let mut h = d.b.helper();
        let (line, mark) = (d.line(), d.mark());
        for (line, code) in [
            (line.replace("sdb", "sda"), WRONG),
            (line.replace("sdb", "sdb1"), WRONG),
            (line.replace("sdb", "../sdb"), WRONG),
            (line.replace(&mark, "eA=="), CHANGED),
            (line.replace("2000896", "2000897"), WRONG),
            (line.replace("2000896", "0"), WRONG),
            (line.replace("2000896", "5120000"), WRONG),
            (format!("write-stick sdb {mark} 512 {}", base64::encode(b"my linux.iso")), WRONG),
            (format!("write-stick sdb {mark} 512"), ended::MISSING),
        ] {
            assert_eq!(h.act(&line), Err(code), "{line}");
        }
        // plugged in again
        d.b.pc.put("/sys/block/sdb/diskseq", "300\n");
        assert_eq!(h.act(&line), Err(CHANGED));
        assert!(d.untouched() && d.b.said().contains("Another drive is in its place now"));
    }

    #[test]
    fn what_is_mounted_is_unmounted_first() {
        let d = Desk::new();
        let mut h = d.b.helper();
        made_up::mounts(&d.b.pc, &[("8:17", "/dev/sdb1", "/run/media/alex/A")]);
        // it can't
        d.b.program("umount", "echo \"umount: $1: target is busy.\"; exit 32");
        assert_eq!(h.act(&d.line()), Err(ended::HELD));
        assert!(d.untouched() && d.b.said().contains("target is busy."));
        // it says that it did, but it is still there
        d.b.tells(&["umount"]);
        assert_eq!(h.act(&d.line()), Err(ended::HELD));
        assert!(d.untouched() && d.b.said().contains("RAN umount /run/media/alex/A\n"));
        // on the never-touch list
        h.never = crate::guard::Never::read(&words(&["f/run/media/alex/A/photos"]));
        assert_eq!(h.act(&d.line()), Err(ended::KEPT));
        assert!(d.untouched() && !d.b.said().contains("RAN umount"));
        // or it could be, because it isn't mounted
        made_up::mounts(&d.b.pc, &[]);
        assert_eq!(h.act(&d.line()), Err(ended::KEPT));
        assert!(d.untouched() && d.b.said().contains("/run/media/alex/A/photos is on your never-touch list, isn't there now"));
        h.never = Some(Default::default());
        // the system uses it
        made_up::mounts(&d.b.pc, &[("8:17", "/dev/sdb1", "/run/media/alex/A"), ("8:17", "/dev/sdb1", "/boot")]);
        assert_eq!(h.act(&d.line()), Err(WRONG));
        assert!(d.untouched() && d.b.said() == "Refused: the system uses it, at /boot.\n");
        // it goes
        made_up::mounts(&d.b.pc, &[("8:17", "/dev/sdb1", "/run/media/alex/A")]);
        let (table, empty) = (d.b.pc.path("/proc/self/mountinfo"), d.b.pc.put("/tmp/empty", "22 1 8:1 / / rw - ext4 /dev/sda1 rw\n"));
        d.b.program("umount", &format!("/bin/cp {} {}", empty.display(), table.display()));
        assert_eq!(h.act(&d.line()), Ok(()));
        assert!(!d.untouched());
    }

    #[test]
    fn an_image_that_the_user_cannot_read() {
        let d = Desk::new();
        let mut h = d.b.helper();
        d.b.program("cat", "echo \"cat: $1: Permission denied\" >&2; exit 1");
        d.b.program("dd", "/usr/bin/cat > /dev/null");
        assert_eq!(h.act(&d.line()), Err(ended::FAILED));
        let said = d.b.said();
        assert!(d.untouched() && said.contains("Permission denied") && said.contains("Nothing was written to the drive."), "{said}");
    }

    #[test]
    fn a_broken_stick_is_noticed() {
        let d = Desk::new();
        let mut h = d.b.helper();
        // what comes back isn't what was written
        d.b.program("cmp", "echo '- /x differ: byte 5, line 1'; exit 1");
        assert_eq!(h.act(&d.line()), Err(ended::FAILED));
        assert!(d.b.said().contains("isn't what was written to it. It is broken"));
        // it can't take it
        let part = format!("echo ' 9 0 8 0 9 0 88 0 0 0 0' > {}", d.b.pc.path("/sys/block/sdb/stat").display());
        d.dd(&format!("{part}; echo 'dd: error writing: Input/output error' >&2; exit 1"));
        assert_eq!(h.act(&d.line()), Err(ended::FAILED));
        let said = d.b.said();
        assert!(said.contains("Input/output error") && said.contains("only a part of the image now"), "{said}");
        // a shorter image than it was
        d.dd("");
        fs::write(&d.image, vec![1; 1_000_448]).unwrap();
        assert_eq!(h.act(&d.line()), Err(ended::FAILED));
        assert!(d.b.said().contains("maybe it is still being downloaded"));
        // without cmp it says that nothing was compared
        fs::write(&d.image, vec![1; 2_000_896]).unwrap();
        fs::remove_file(d.b.bin().join("cmp")).unwrap();
        d.dd("");
        assert_eq!(h.act(&d.line()), Ok(()));
        assert!(d.b.said().contains("couldn't be read back and compared"));
    }

    #[test]
    fn it_can_be_stopped_and_says_what_that_means() {
        let d = Desk::new();
        let mut h = d.b.helper();
        d.dd("exec /bin/sleep 20");
        d.b.says("cancel");
        let begun = std::time::Instant::now();
        assert_eq!(h.act(&d.line()), Err(ended::STOPPED));
        assert!(d.b.said().contains("Nothing was written to the drive.") && d.untouched() && begun.elapsed().as_secs() < 10);
        // closing the window doesn't stop it
        d.dd("/bin/sleep 0.4");
        d.b.leaves();
        assert_eq!(h.act(&d.line()), Ok(()));
        assert!(d.b.said().contains("everything on it was read back"));
    }
}
