// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Volumes of VeraCrypt: what only the administrator can do with them. That is to open and close them, to give a new one its file system, and
//! everything with one that is on a drive. The passwords come over a pipe, and go on over another one.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use crew_base::disk::{self, Disk, No};
use crew_base::talk::{Heard as Said, Talk};
use crew_base::text::reason;
use crew_base::typed::{self, Said as Typed};
use crew_base::veracrypt::{self, Answers, CIPHERS, HASHES, KINDS, Key, New, PROGRAM, Trouble, Volume, is_device, is_path};
use crew_base::{base64, ended};
use nix::errno::Errno;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::signal::Signal;

use crate::erase::{can_make, emptied, make, parted, settle, why};
use crate::helper::{CHANGED, Helper, Step, WRONG};
use crate::input::Heard;
use crate::out::{name_of, plain};
use crate::rescue::as_user;
use crate::run::{How, NOT_THERE, code_of, end_group, start};
use crate::sticks::group_of;

/// The kind of part that Windows looks at, too: VeraCrypt is on both.
const DATA: &str = "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7";
/// A copy of a header is 128 KB.
const LARGEST_HEADER: u64 = 1 << 20;
const OTHER: &str = "Another drive is in its place now, so nothing was changed. Rescan first.";
const STOPPED: i32 = -(Signal::SIGTERM as i32);

/// How it went with a command that asked for passwords.
struct Went {
    code: i32,
    stopped: bool,
    /// The kernel can't decrypt by itself here.
    no_kernel: bool,
}

/// Lets VeraCrypt ask, and gives it these answers. stops: it may end in the middle when the app says so, or is gone. Half of a header opens nothing,
/// so everything else ends by itself.
fn ask(h: &mut Helper, cmd: &[String], answers: &mut Answers, stops: bool) -> Went {
    let words: Vec<&str> = cmd.iter().map(String::as_str).collect();
    let mut went = Went { code: NOT_THERE, stopped: false, no_kernel: false };
    let started = h.command(&words).ok_or(std::io::Error::from_raw_os_error(libc::ENOENT)).and_then(|mut command| {
        let (from, to) = std::io::pipe()?;
        command.stdin(Stdio::piped()).stdout(to.try_clone()?).stderr(to).process_group(0);
        // as sudo does it: the files of a FAT belong to this user then
        if let Some(uid) = h.user {
            command.env("SUDO_UID", uid.to_string()).env("SUDO_GID", group_of(h, uid).to_string());
        }
        h.types(Typed::Command(&typed::line(&words, true)));
        Ok((from, start(&mut command)))
    });
    let (mut from, mut child) = match started {
        Ok((from, Ok(child))) => (from, child),
        Ok((_, Err(e))) => {
            h.types(Typed::Ended(None));
            h.say(format!("{PROGRAM}: {}", reason(&e)));
            return went;
        }
        Err(e) => {
            h.say(format!("{PROGRAM}: {}", reason(&e)));
            return went;
        }
    };
    let out = h.out.clone();
    let mut no_kernel = false;
    let mut said = |what: Said| match what {
        Said::Line(line) => {
            no_kernel |= line.contains("device-mapper");
            out.line(line);
        }
        Said::Now(line) => out.bytes(&[&plain(line.as_bytes())[..], b"\r"].concat()),
    };
    let (mut talk, mut buffer) = (Talk::with(child.stdin.take()), vec![0; 65536]);
    let (mut gone, mut listens): (Option<Instant>, bool) = (None, true);
    // what it leaves behind for the open volume can keep the pipe
    while gone.is_none_or(|at| at.elapsed() < Duration::from_secs(1)) {
        if gone.is_none() && !matches!(child.try_wait(), Ok(None)) {
            gone = Some(Instant::now());
        }
        let ready = poll(&mut [PollFd::new(from.as_fd(), PollFlags::POLLIN)], PollTimeout::from(100u8));
        match ready {
            Ok(1..) => match from.read(&mut buffer) {
                Ok(read @ 1..) => talk.hear(&buffer[..read], &mut |before, line| answers.asked(before, line), &mut said),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                _ => break,
            },
            Ok(_) | Err(Errno::EINTR) => {}
            Err(_) => break,
        }
        if !stops || went.stopped || gone.is_some() {
            continue;
        }
        let heard = h.input.as_mut().filter(|_| listens).map(|input| input.hear(Some(Duration::ZERO)));
        listens &= heard != Some(Heard::Gone);
        if h.ending() || heard == Some(Heard::Gone) || heard == Some(Heard::Line("cancel".into())) {
            end_group(&child, Signal::SIGTERM);
            went.stopped = true;
        }
    }
    talk.end(&mut said);
    let code = child.wait().map_or(NOT_THERE, code_of);
    h.types(Typed::Ended(None));
    Went { code: if went.stopped && code == 0 { STOPPED } else { code }, no_kernel, ..went }
}

/// Why it didn't work, for a person. The end of the step.
fn failed(h: &Helper, went: &Went, answers: &Answers, what: &str) -> Step {
    let text = match &answers.trouble {
        _ if went.stopped => format!("Stopped. {what}"),
        Some(Trouble::Wrong) => {
            return h.end(ended::LOCKED, format!("{what} The password, the PIM or the keyfiles aren't right, or it isn't a volume of VeraCrypt."));
        }
        Some(Trouble::WrongHidden) => {
            return h.end(ended::LOCKED, format!("{what} Those of the hidden volume aren't right, or there is none in it."));
        }
        Some(Trouble::Pim) => format!("{what} VeraCrypt doesn't take this PIM with this password."),
        Some(Trouble::Question(_)) => format!("{what} VeraCrypt asked something that this app has no answer to."),
        None => what.into(),
    };
    h.end(if went.stopped { ended::STOPPED } else { ended::FAILED }, text)
}

/// The volumes that are open now. When VeraCrypt doesn't say it, the step ends: one that is open would be damaged.
fn volumes(h: &Helper) -> Result<Vec<Volume>, i32> {
    let cmd = veracrypt::look();
    let said = h.ask_how(&cmd.iter().map(String::as_str).collect::<Vec<_>>(), How { join: true, ..How::default() });
    let all = veracrypt::volumes(&said.text());
    if said.worked() || !all.is_empty() || said.text().contains("No volumes mounted") {
        return Ok(all);
    }
    h.end(ended::FAILED, "VeraCrypt doesn't say which volumes are open.")
}

fn is_open(h: &Helper, path: &str) -> Result<Option<Volume>, i32> {
    Ok(volumes(h)?.into_iter().find(|one| one.path == path))
}

fn text(word: &str) -> Option<String> {
    String::from_utf8(base64::decode(word)?).ok().filter(|path| is_path(path))
}

/// "-" is none.
fn other_key(word: &str) -> Option<Option<Key>> {
    if word == "-" { Some(None) } else { Key::from_word(word).map(Some) }
}

const NOT_RIGHT: &str = "Refused: that can't be a volume, or what opens one.";

/// A file, or a drive that nothing else uses.
fn usable(h: &Helper, path: &str) -> Step {
    if !is_device(path) {
        let is_file = h.pc.path(path).metadata().is_ok_and(|about| about.is_file());
        return if is_file { Ok(()) } else { h.end(WRONG, format!("Refused: {} isn't a file.", name_of(Path::new(path)))) };
    }
    let Some(disk) = path.strip_prefix("/dev/").and_then(|name| disk::one(&h.pc, name)) else {
        return h.end(WRONG, "Refused: there is no drive of that name.");
    };
    match &disk.no {
        // what is in it stays, or VeraCrypt itself says that it isn't one
        Some(No::AtStart(_) | No::ReadOnly | No::Starts) | None if disk.places.is_empty() => Ok(()),
        Some(no) => h.end(WRONG, format!("Refused: {}.", why(no))),
        None => h.end(ended::HELD, "It is mounted now, so it isn't a volume of VeraCrypt. Unmount it first."),
    }
}

/// vault-open <path> <key> <rw|ro> <key of the hidden volume that is protected, or ->
pub fn open(h: &mut Helper, words: &[&str]) -> Step {
    let [path, key, how @ ("rw" | "ro"), hidden] = *words else { return h.unsupported() };
    let (Some(path), Some(key), Some(hidden)) = (text(path), Key::from_word(key), other_key(hidden)) else { return h.end(WRONG, NOT_RIGHT) };
    h.needs(&[PROGRAM])?;
    if let Some(one) = is_open(h, &path)? {
        return h.end(ended::DONE, format!("It is open already. {}", place(&one))).or(Ok(()));
    }
    usable(h, &path)?;
    opened(h, &path, &key, how == "ro", hidden.as_ref(), false)?;
    if let Some(one) = is_open(h, &path)? {
        h.say(place(&one));
    }
    Ok(())
}

fn place(one: &Volume) -> String {
    match one.place.as_str() {
        "" => format!("It has no file system. Its content is at {}.", one.device),
        place => format!("Its files are in {place}."),
    }
}

/// bare: only its device.
fn opened(h: &mut Helper, path: &str, key: &Key, read_only: bool, hidden: Option<&Key>, bare: bool) -> Step {
    let cmd = veracrypt::open(path, read_only, hidden.is_some(), bare);
    let answers = || Answers::of(path, key.clone()).and_hidden(hidden.cloned());
    let mut one = answers();
    let mut went = ask(h, &cmd, &mut one, false);
    if went.code != 0 && went.no_kernel && !went.stopped {
        h.say("This kernel can't decrypt it by itself. VeraCrypt does it instead, which is slower.");
        let mut cmd = cmd;
        match cmd.iter().position(|word| word == "ro") {
            Some(at) => cmd[at] += ",nokernelcrypto",
            None => drop(cmd.splice(2..2, ["-m".to_string(), "nokernelcrypto".to_string()])),
        }
        one = answers();
        went = ask(h, &cmd, &mut one, false);
    }
    if went.code == 0 { Ok(()) } else { failed(h, &went, &one, "It isn't open.") }
}

/// vault-close <path>…
pub fn close(h: &mut Helper, words: &[&str]) -> Step {
    let paths: Option<Vec<String>> = words.iter().map(|path| text(path)).collect();
    let Some(paths) = paths.filter(|all| !all.is_empty()) else { return h.end(WRONG, NOT_RIGHT) };
    h.needs(&[PROGRAM])?;
    // one that is still in use doesn't keep the others open
    let all: Vec<Step> = paths.iter().map(|path| closed(h, path)).collect();
    all.into_iter().collect()
}

/// Something that still uses it makes VeraCrypt ask whether it should go on anyway. It gets no answer, and leaves it open.
fn closed(h: &Helper, path: &str) -> Step {
    let cmd = veracrypt::close(path);
    let worked = h.run(&cmd.iter().map(String::as_str).collect::<Vec<_>>());
    if is_open(h, path)?.is_some() {
        return h.end(ended::HELD, "Something still uses it, so it is still open. Close its files and folders, and try again.");
    }
    if worked { Ok(()) } else { h.end(ended::FAILED, "VeraCrypt couldn't close it.") }
}

/// Gives a volume that was just made its file system. key: what opens the one that gets it, also when that is the hidden one.
fn filled(h: &mut Helper, path: &str, key: &Key, kind: &str) -> Step {
    opened(h, path, key, false, None, true)?;
    settle(h);
    let done = match is_open(h, path)? {
        Some(one) if h.ask(&["blkid", "-p", "-o", "value", "-s", "TYPE", &one.device]).text().trim() == kind => {
            h.say("It has its file system already.");
            Ok(())
        }
        Some(one) if one.device.starts_with("/dev/") => empty(h, &one.device).and_then(|()| {
            let program = KINDS.iter().find(|(name, _)| *name == kind).map_or("", |(_, program)| *program);
            if kind == "exfat" { h.step(&[program, &one.device]) } else { make(h, &one.device, kind, "") }
        }),
        _ => h.end(ended::FAILED, "VeraCrypt doesn't say where it is."),
    };
    settle(h);
    let closed = closed(h, path);
    done.or_else(|_| h.end(ended::FAILED, "The volume is there, but it isn't ready: it has no file system that can be used."))?;
    closed.inspect_err(|_| h.say("It has its file system, and is ready apart from that."))
}

/// What has a file system already has files in it, perhaps.
fn empty(h: &Helper, device: &str) -> Step {
    // it always has something to say about a partition: where that is. So it is asked for the signs alone
    let said = h.ask(&["blkid", "-p", "-o", "value", "-s", "TYPE", "-s", "PTTYPE", "-s", "USAGE", device]);
    if said.code == 2 || said.worked() && said.text().trim().is_empty() {
        Ok(())
    } else {
        h.end(WRONG, "Refused: there is something in it already, or nobody can say.")
    }
}

fn can_fill(h: &Helper, kind: &str) -> Step {
    match KINDS.iter().find(|(name, _)| *name == kind) {
        Some((_, "")) => Ok(()),
        Some(("exfat", program)) => h.needs(&[program]),
        Some(_) => can_make(h, kind, ""),
        None => h.end(WRONG, "Refused: that isn't a kind of file system that can be made here."),
    }
}

/// vault-fill <path> <key> <file system>: for a new one in a file, which its owner has made.
pub fn fill(h: &mut Helper, words: &[&str]) -> Step {
    let [path, key, kind @ ("exfat" | "ext4" | "btrfs")] = *words else { return h.unsupported() };
    let (Some(path), Some(key)) = (text(path), Key::from_word(key)) else { return h.end(WRONG, NOT_RIGHT) };
    h.needs(&[PROGRAM, "blkid"])?;
    can_fill(h, kind)?;
    if is_open(h, &path)?.is_some() {
        return h.end(WRONG, "Refused: it is open.");
    }
    usable(h, &path)?;
    filled(h, &path, &key, kind)?;
    h.say("The volume is ready.");
    Ok(())
}

/// vault-make <drive> <its mark> <cipher> <hash> <file system> <all|quick> <key> <- | the size of the hidden one in bytes> <- | its key>
pub fn make_it(h: &mut Helper, words: &[&str]) -> Step {
    let [name, mark, cipher, hash, kind, how @ ("all" | "quick"), key, size, hidden] = *words else { return h.unsupported() };
    let (Some(key), Some(hidden)) = (Key::from_word(key), other_key(hidden)) else { return h.end(WRONG, NOT_RIGHT) };
    let size = if size == "-" { None } else { size.parse::<u64>().ok().filter(|size| *size >= veracrypt::SMALLEST) };
    if !CIPHERS.contains(&cipher) || !HASHES.contains(&hash) || size.is_some() != hidden.is_some() {
        return h.unsupported();
    }
    h.needs(&[PROGRAM, "sfdisk", "blkid", "mount", "umount"])?;
    can_fill(h, kind)?;
    let disk = emptied(h, name, mark)?;
    if disk.size < disk::SMALLEST || size.is_some_and(|size| size > disk.size / 10 * 9) {
        return h.end(WRONG, "Refused: it is too small.");
    }
    let part = parted(h, &disk, DATA)?;
    let path = format!("/dev/{part}");
    // what shows from outside always has a file system that everybody can open. The hidden one is at its end
    let fat = kind == "fat" || hidden.is_some();
    let one = New { path: &path, size: None, hidden: false, cipher, hash, fat, quick: how == "quick" && hidden.is_none() };
    created(h, &one, &key)?;
    let inner = hidden.as_ref().zip(size);
    if let Some((inner, size)) = inner {
        created(h, &New { size: Some(size >> 20 << 20), hidden: true, fat: kind == "fat", quick: false, ..one }, inner)?;
    }
    settle(h);
    if !matches!(kind, "fat" | "none") {
        filled(h, &path, hidden.as_ref().unwrap_or(&key), kind)?;
    }
    h.say("The volume is ready. Nobody can bring back its files without what opens it, so keep that safe.");
    Ok(())
}

fn created(h: &mut Helper, one: &New, key: &Key) -> Step {
    let mut answers = Answers::of(one.path, key.clone());
    let went = ask(h, &one.command(), &mut answers, true);
    if went.code == 0 { Ok(()) } else { failed(h, &went, &answers, "There is no new volume, and what was on the drive before may be gone.") }
}

/// The drive that was chosen, which nothing uses and which isn't open.
fn of_drive(h: &Helper, name: &str, mark: &str) -> Result<String, i32> {
    let Some(Disk { mark: now, .. }) = disk::one(&h.pc, name) else { return h.end(WRONG, "Refused: there is no drive of that name.") };
    if now != mark {
        return h.end(CHANGED, OTHER);
    }
    let path = format!("/dev/{name}");
    if is_open(h, &path)?.is_some() {
        return h.end(ended::HELD, "It is open. Close it first.");
    }
    usable(h, &path)?;
    Ok(path)
}

/// vault-change <drive> <its mark> <key> <new key> <new hash, or ->
pub fn change(h: &mut Helper, words: &[&str]) -> Step {
    let [name, mark, key, new, hash] = *words else { return h.unsupported() };
    let (Some(key), Some(new)) = (Key::from_word(key), Key::from_word(new)) else { return h.end(WRONG, NOT_RIGHT) };
    if hash != "-" && !HASHES.contains(&hash) {
        return h.unsupported();
    }
    h.needs(&[PROGRAM])?;
    let path = of_drive(h, name, mark)?;
    let mut answers = Answers::of(&path, key).and_new(new);
    let went = ask(h, &veracrypt::change(&path, hash.trim_matches('-')), &mut answers, false);
    if went.code != 0 {
        return failed(h, &went, &answers, "Nothing was changed.");
    }
    h.say("Only what is new opens the volume now.");
    Ok(())
}

/// A folder that nobody else can look into, for as long as this lives.
struct Room(PathBuf);

impl Room {
    fn new(h: &Helper) -> Result<Room, i32> {
        nix::unistd::mkdtemp(&h.pc.path("/run/tux-crew-header.XXXXXX")).map(Room).map_err(|_| ended::FAILED)
    }

    fn file(&self) -> PathBuf {
        self.0.join("header")
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.file());
        let _ = std::fs::remove_dir(&self.0);
    }
}

fn read_all(file: File) -> std::io::Result<Vec<u8>> {
    let about = file.metadata()?;
    if !about.is_file() || about.file_type().is_block_device() || about.len() > LARGEST_HEADER {
        return Err(std::io::Error::other("it isn't a copy of a header"));
    }
    let mut all = vec![];
    file.take(LARGEST_HEADER).read_to_end(&mut all)?;
    Ok(all)
}

/// vault-save <drive> <its mark> <new file> <key> <key of the hidden volume, or ->
pub fn save(h: &mut Helper, words: &[&str]) -> Step {
    let [name, mark, file, key, hidden] = *words else { return h.unsupported() };
    let (Some(file), Some(key), Some(hidden)) = (text(file), Key::from_word(key), other_key(hidden)) else { return h.end(WRONG, NOT_RIGHT) };
    h.needs(&[PROGRAM])?;
    let path = of_drive(h, name, mark)?;
    let room = Room::new(h)?;
    let mut answers = Answers::of(&path, key).and_hidden(hidden).and_file(&room.file().display().to_string());
    let went = ask(h, &veracrypt::save(&path), &mut answers, false);
    if went.code != 0 {
        return failed(h, &went, &answers, "There is no copy of the header.");
    }
    let real = h.pc.path(&file);
    let copied = File::open(room.file()).and_then(read_all).and_then(|all| {
        as_user(h, || {
            let mut new = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&real)?;
            new.write_all(&all)?;
            new.sync_all()
        })
    });
    match copied {
        Ok(()) => h.say(format!("The copy of the header is in {}.", name_of(Path::new(&file)))),
        Err(e) => return h.end(ended::FAILED, format!("There is no copy of the header. {}: {}", name_of(Path::new(&file)), reason(&e))),
    }
    Ok(())
}

/// vault-bring <drive> <its mark> <file, or - for the copy in the volume itself> <key that was right then>
pub fn bring(h: &mut Helper, words: &[&str]) -> Step {
    let [name, mark, file, key] = *words else { return h.unsupported() };
    let file = if file == "-" { Some(None) } else { text(file).map(Some) };
    let (Some(file), Some(key)) = (file, Key::from_word(key)) else { return h.end(WRONG, NOT_RIGHT) };
    h.needs(&[PROGRAM, "blkid"])?;
    let path = of_drive(h, name, mark)?;
    // VeraCrypt writes the header over whatever is there
    empty(h, &path)?;
    let room = Room::new(h)?;
    let mut answers = Answers::of(&path, key);
    if let Some(file) = file {
        let real = h.pc.path(&file);
        let how = || OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&real).and_then(read_all);
        let copied = as_user(h, how).and_then(|all| std::fs::write(room.file(), all));
        if let Err(e) = copied {
            return h.end(ended::FAILED, format!("Nothing was changed. {}: {}", name_of(Path::new(&file)), reason(&e)));
        }
        answers = answers.and_file(&room.file().display().to_string());
    }
    let went = ask(h, &veracrypt::bring(&path), &mut answers, false);
    if went.code != 0 {
        return failed(h, &went, &answers, "The header is as it was.");
    }
    h.say("The volume has the header of the copy now, and opens with what was right at that time.");
    Ok(())
}

#[cfg(test)]
mod tests;
