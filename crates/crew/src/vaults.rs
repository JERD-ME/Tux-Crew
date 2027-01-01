// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Volumes of VeraCrypt: files and drives whose content nobody can read without the password. Its command line version does the work. What it takes
//! no administrator for, runs with the rights of the user: a new volume in a file, its password, its header and keyfiles.
//!
//! None of these steps leaves a log or a line in the history: which volumes there are is the business of their owner.

use std::fs::{OpenOptions, Permissions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crew_base::veracrypt::{self, Answers, New, Trouble, USUAL_PIM};
pub use crew_base::veracrypt::{CIPHERS, HASHES, Key, LONGEST, MAKE, PROGRAM, Volume};
use crew_base::{base64, disk};

use crate::cleanup::shown;
use crate::drives::{self, Block};
use crate::encrypt;
use crate::erase::{self, Around};
use crate::files;
use crate::pc::{Emit, Pc, Stopper};
use crate::step::{Closing, Ended, Fix, ended};
use crate::text::{human, reason};
use crate::tr;

/// Where its makers have it, with packages for the distros that don't.
pub const WEBSITE: &str = "https://www.veracrypt.io/en/Downloads.html";

const MB: u64 = 1 << 20;
/// FAT has no room for more.
const LARGEST_FAT: u64 = 2 << 40;

fn needs(kind: &str) -> u64 {
    if kind == "btrfs" { 128 * MB } else { 10 * MB }
}

/// A file, or a drive without anything that Linux knows.
#[derive(Debug, Clone, PartialEq)]
pub enum Where {
    File(PathBuf),
    Drive(Box<Block>),
}

impl Where {
    /// As people know it.
    pub fn name(&self) -> String {
        match self {
            Where::File(path) => path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned(),
            Where::Drive(drive) => drives::name(drive),
        }
    }

    fn path(&self) -> Result<String, String> {
        match self {
            Where::File(path) => text_of(path),
            Where::Drive(drive) => Ok(drive.path.clone()),
        }
    }
}

fn text_of(path: &Path) -> Result<String, String> {
    path.to_str().filter(|path| veracrypt::is_path(path)).map(String::from).ok_or_else(|| {
        let name = path.to_string_lossy().into_owned();
        tr!("The name {name} has letters that VeraCrypt doesn't take.", name)
    })
}

/// "20 GB" or "500 MB", in bytes. 0 when it can't be that.
pub fn size_of(text: &str) -> u64 {
    let text = text.trim().replace(',', ".");
    let at = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
    let (number, unit) = text.split_at(at);
    // in French, a byte is an octet
    let unit = match unit.trim().to_lowercase().trim_end_matches(['b', 'o']).trim_end_matches('i') {
        "m" => 20,
        "g" => 30,
        "t" => 40,
        _ => return 0,
    };
    let bytes = number.parse::<f64>().unwrap_or_default() * (1u64 << unit) as f64;
    bytes as u64 / MB * MB
}

/// The file systems that a new volume can get here, each with what it is good for.
pub fn kinds(pc: &Pc) -> Vec<(String, String)> {
    let all = [
        ("fat", tr!("FAT: for Linux, Windows and macOS. A file in it can have up to 4 GB")),
        ("exfat", tr!("exFAT: for Linux, Windows and macOS, also for larger files")),
        ("ext4", tr!("ext4: only for Linux")),
        ("btrfs", tr!("btrfs: only for Linux, notices damaged files")),
    ];
    let there = |kind: &str| veracrypt::KINDS.iter().any(|(one, program)| *one == kind && (program.is_empty() || pc.have(program)));
    all.into_iter().filter(|(kind, _)| there(kind)).map(|(kind, words)| (words, kind.to_string())).collect()
}

fn own(pc: &Pc) -> Pc {
    pc.clone().with_env("XDG_CONFIG_HOME", veracrypt::NO_SETTINGS)
}

/// The volumes that are open now.
pub fn volumes(pc: &Pc) -> Result<Vec<Volume>, String> {
    let said = own(pc).ask(20.0, &[], veracrypt::look());
    let all = veracrypt::volumes(&said.out);
    if said.code != 0 && all.is_empty() && !format!("{}{}", said.out, said.errors).contains("No volumes mounted") {
        let why = said.errors.lines().chain(said.out.lines()).map(str::trim).find(|line| !line.is_empty()).unwrap_or_default().to_string();
        return Err(tr!("VeraCrypt doesn't say which volumes are open: {why}", why));
    }
    Ok(all)
}

/// The drives that could be a volume: VeraCrypt leaves nothing that tells one from noise.
pub fn unknown(all: &[Block]) -> Vec<Block> {
    let could = |b: &&Block| {
        let blank = b.holds.is_empty() && b.inside.is_empty() && b.places.is_empty();
        blank && !b.busy && b.size >= veracrypt::SMALLEST && b.plain().is_some()
    };
    all.iter().flat_map(Block::all).filter(could).cloned().collect()
}

/// What was typed for a volume that is there. Err: why that can't open it.
pub fn right(key: &Key) -> Result<(), String> {
    if key.password.is_empty() && key.files.is_empty() {
        return Err(tr!("Type the password first."));
    }
    if let Some(file) = key.files.iter().find(|file| !Path::new(file).metadata().is_ok_and(|about| about.is_file())) {
        return Err(tr!("There is no keyfile {file}.", file));
    }
    if key.password.bare().len() > LONGEST {
        return Err(tr!("VeraCrypt takes no password that is so long."));
    }
    if !key.is_right() {
        return Err(tr!("This can't be a password or a PIM of VeraCrypt. A PIM is a number."));
    }
    Ok(())
}

/// The same for a new password, which is typed twice.
pub fn agreed(key: &Key, again: &crate::secret::Secret) -> Result<(), String> {
    if key.files.is_empty() || !key.password.is_empty() || !again.is_empty() {
        encrypt::agreed(&key.password, again)?;
    }
    right(key)
}

/// The same for a new volume. Where one is there, VeraCrypt knows best which PIM is too low for it.
pub fn for_new(key: &Key, again: &crate::secret::Secret) -> Result<(), String> {
    agreed(key, again)?;
    if key.is_too_quick() {
        let (least, usual) = (veracrypt::LONG_ENOUGH, USUAL_PIM);
        return Err(tr!(
            "With a password of less than {least} letters, the PIM can't be below {usual}. Leave it empty, or take a longer password.",
            least,
            usual
        ));
    }
    Ok(())
}

/// What a new volume is like.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Wish {
    pub kind: String,
    pub cipher: String,
    pub hash: String,
    /// Only for a file: a drive is used as a whole.
    pub size: u64,
    /// Only for a drive: what was on it before isn't written over.
    pub quick: bool,
    /// How large the one inside of it is, and what opens that.
    pub hidden: Option<(u64, Key)>,
}

impl Wish {
    /// Why it can't be made with this size.
    fn problem(&self, size: u64) -> Option<String> {
        let inner = self.hidden.as_ref().map(|(size, _)| *size);
        let (own, least) = (inner.unwrap_or(size), needs(&self.kind));
        match () {
            () if inner.is_some_and(|inner| inner > size / 10 * 9) => Some(tr!(
                "The hidden volume can have {most} at most, so that the one around it has room for some files.",
                most = human(size / 10 * 9)
            )),
            () if own < least => Some(tr!("It needs at least {least} for that.", least = human(least))),
            () if size > LARGEST_FAT && (self.kind == "fat" || inner.is_some()) => {
                Some(tr!("With FAT, a volume can't be larger than {most}.", most = human(LARGEST_FAT)))
            }
            () => None,
        }
    }

    /// What to know about it, before it is made.
    fn about(&self) -> Vec<String> {
        let mut all = vec![tr!(
            "Nobody can bring back its files without the password, and the PIM and keyfiles if it has some. No program can help then, and this one keeps none of them."
        )];
        if self.hidden.is_some() {
            all.push(tr!(
                "Two passwords, two volumes: the one you type decides which of them opens. What you write to the outer one later can destroy the hidden one, unless you open it with \"Protect the hidden volume in it\"."
            ));
            if self.kind != "fat" {
                all.push(tr!(
                    "The file system {kind} is for the hidden one. The outer one gets FAT, where a file can have up to 4 GB.",
                    kind = self.kind
                ));
            }
        }
        all
    }
}

/// A step that leaves no trace.
fn quiet(fix: Fix) -> Fix {
    Fix { record: String::new(), group: String::new(), ..fix }
}

fn admin(words: String, title: String, note: String) -> Fix {
    quiet(Fix::admin(words, title, note))
}

/// It is never stopped in the middle: half of a header opens nothing.
fn step(title: String, note: String, work: impl Fn(&Pc, &mut dyn Emit) -> Ended + Send + Sync + 'static) -> Fix {
    quiet(Fix::own("vault", title, note, Arc::new(work)))
}

/// Lets VeraCrypt ask, and gives it these answers. what: how things are when it didn't work.
fn talk(pc: &Pc, cmd: &[String], answers: &mut Answers, what: &str, emit: &mut dyn Emit, stopper: &Stopper) -> Result<(), Ended> {
    let code = own(pc).talk(cmd, emit, &mut |before, line| answers.asked(before, line), stopper);
    if code == 0 {
        return Ok(());
    }
    let (code, why) = match &answers.trouble {
        _ if stopper.stopped() => (ended::STOPPED, String::new()),
        Some(Trouble::Wrong) => (ended::LOCKED, tr!("The password, the PIM or the keyfiles aren't right, or it isn't a volume of VeraCrypt.")),
        Some(Trouble::WrongHidden) => (ended::LOCKED, tr!("What was typed for the hidden volume isn't right, or there is none in it.")),
        Some(Trouble::Pim) => (ended::FAILED, tr!("VeraCrypt doesn't take this PIM with this password.")),
        Some(Trouble::Question(_)) => (ended::FAILED, tr!("VeraCrypt asked something that this app has no answer to.")),
        None => (ended::FAILED, String::new()),
    };
    Err(Ended::with(code, [what, &why].join(" ").trim()))
}

fn bad(why: impl Into<String>) -> Ended {
    Ended::with(ended::FAILED, why.into())
}

/// Nothing may be there: VeraCrypt would write over it without a word.
fn is_new(path: &str) -> Result<(), String> {
    match Path::new(path).symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(tr!("There is something of that name already: {path}. Take another name.", path)),
    }
}

/// Nobody else may read it.
fn private(path: &str) {
    let _ = std::fs::set_permissions(path, Permissions::from_mode(0o600));
}

/// What was begun and isn't of use.
fn tidy(path: &str, emit: &mut dyn Emit) {
    let path = Path::new(path);
    if path.symlink_metadata().is_ok_and(|about| about.is_file()) && std::fs::remove_file(path).is_ok() {
        emit.line(&tr!("The unfinished file was deleted."));
    }
}

/// How it is opened.
#[derive(Debug, Clone, PartialEq)]
pub enum How {
    Write,
    Read,
    /// With what opens the hidden volume, which can't be damaged then.
    Protect(Key),
}

pub fn open(at: &Where, key: &Key, how: &How) -> Result<Fix, String> {
    let (word, hidden) = match how {
        How::Write => ("rw", "-".to_string()),
        How::Read => ("ro", "-".to_string()),
        How::Protect(key) => ("rw", key.word()),
    };
    let action = format!("{} {} {} {word} {hidden}", veracrypt::OPEN, base64::encode(at.path()?.as_bytes()), key.word());
    Ok(Fix { free: true, ..admin(action, tr!("Open {name}", name = at.name()), String::new()) })
}

/// Only these: other people on this PC can have some of their own.
pub fn close(volumes: &[Volume]) -> Fix {
    let title = match volumes {
        [one] => tr!("Close {name}", name = Path::new(&one.path).file_name().unwrap_or_default().to_string_lossy()),
        _ => tr!("Close all volumes of VeraCrypt"),
    };
    let words: Vec<String> = volumes.iter().map(|one| base64::encode(one.path.as_bytes())).collect();
    let note = tr!("Close its files first. After that, it takes its password to open it again.");
    admin(format!("{} {}", veracrypt::CLOSE, words.join(" ")), title, note)
}

/// A new one in a file. The second step gives it its file system, where VeraCrypt itself can't.
pub fn in_file(pc: &Pc, path: &Path, key: &Key, wish: &Wish) -> Result<(Fix, Option<Fix>), String> {
    let text = text_of(path)?;
    is_new(&text)?;
    if let Some(why) = wish.problem(wish.size) {
        return Err(why);
    }
    let folder = path.parent().unwrap_or(path);
    let room = files::room(folder).map_err(|e| format!("{}: {}", folder.display(), reason(&e)))?;
    if !pc.made_up() && room.free < wish.size {
        return Err(tr!("There is only room for {free} in this folder.", free = human(room.free)));
    }
    let size = human(wish.size);
    let mut note =
        vec![tr!("The new file {path} gets {size}, and looks like noise to everybody without the password.", path = shown(pc, path), size)];
    let filled = wish.kind != "fat";
    if filled {
        note.push(tr!("To give it the file system {kind}, it is opened once as the administrator, and closed again.", kind = wish.kind));
    }
    note.extend(wish.about());
    let name = Where::File(path.into()).name();
    let inner = wish.hidden.as_ref().map_or(key, |(_, inner)| inner);
    let words = [veracrypt::FILL, &base64::encode(text.as_bytes()), &inner.word(), &wish.kind].join(" ");
    let second = filled.then(|| Fix { free: true, ..admin(words, tr!("Give {name} its file system", name), String::new()) });
    let (key, wish) = (key.clone(), wish.clone());
    let stopper = Stopper::default();
    let stop = Some(stopper.clone());
    let first = step(tr!("Make the volume {name}", name), note.join("\n"), move |pc, emit| {
        if let Err(why) = is_new(&text) {
            return bad(why);
        }
        done(made(pc, &text, &key, &wish, emit, &stopper))
    });
    let first = Fix { stop, closing: Closing::Stops, ..first };
    Ok((first, second))
}

fn made(pc: &Pc, path: &str, key: &Key, wish: &Wish, emit: &mut dyn Emit, stopper: &Stopper) -> Result<(), Ended> {
    let what = tr!("There is no new volume.");
    let (cipher, hash) = (wish.cipher.as_str(), wish.hash.as_str());
    let fat = wish.kind == "fat";
    // what shows from outside always has a file system that everybody can open
    let outer = New { path, size: Some(wish.size), hidden: false, cipher, hash, fat: fat || wish.hidden.is_some(), quick: false };
    let mut answers = Answers::of(path, key.clone());
    if let Err(end) = talk(pc, &outer.command(), &mut answers, &what, emit, stopper) {
        // it has asked everything before it begins with the file. Otherwise it is somebody else's, who was faster
        if answers.trouble.is_none() {
            tidy(path, emit);
        }
        return Err(end);
    }
    private(path);
    let Some((size, inner)) = &wish.hidden else { return Ok(()) };
    emit.line(&tr!("Now the hidden volume in it."));
    let inside = New { size: Some(*size), hidden: true, fat, ..outer };
    let inside = talk(pc, &inside.command(), &mut Answers::of(path, inner.clone()), &what, emit, stopper);
    if inside.is_err() {
        tidy(path, emit);
    }
    inside
}

/// A new one on a drive, which is erased. words: those of `Target::words`.
pub fn on_drive(pc: &Pc, words: &str, key: &Key, wish: &Wish) -> Result<Fix, String> {
    let target = erase::chosen(pc, &Around::of(pc), words)?;
    if target.disk.size < disk::SMALLEST {
        return Err(tr!("{name} is too small for that.", name = target.name));
    }
    if let Some(why) = wish.problem(target.disk.size) {
        return Err(why);
    }
    let mut note = vec![tr!("The drive becomes a volume of VeraCrypt with an empty file system of the kind {kind}.", kind = wish.kind)];
    note.push(if wish.quick && wish.hidden.is_none() {
        tr!("It is done quickly, without writing over all of it: what was on the drive before could still be found with special programs.")
    } else {
        tr!("All of it is written over, which takes hours with a large drive.")
    });
    note.extend(wish.about());
    let (size, hidden) = wish.hidden.as_ref().map_or(("-".into(), "-".into()), |(size, key)| (size.to_string(), key.word()));
    let how = if wish.quick { "quick" } else { "all" };
    let action = [veracrypt::MAKE, &target.words(), &wish.cipher, &wish.hash, &wish.kind, how, &key.word(), &size, &hidden].join(" ");
    Ok(quiet(Fix { closing: Closing::Stops, ..erase::step(action, tr!("Make a volume of {name}", name = target.name), note.join("\n"), &[&target]) }))
}

/// The name of this drive and its mark, if it is still the one that was chosen.
fn still(pc: &Pc, drive: &Block) -> Result<String, String> {
    let name = drive.plain().unwrap_or_default();
    let disk = disk::one(pc, name).ok_or_else(|| tr!("It isn't there any more."))?;
    let now = drives::read(pc).unwrap_or_default();
    let same = now.iter().flat_map(Block::all).any(|now| now.path == drive.path && drives::is_same(now, drive));
    if same { Ok(format!("{name} {}", disk.mark)) } else { Err(drives::other()) }
}

fn is_closed(pc: &Pc, path: &str) -> Result<(), Ended> {
    match volumes(pc) {
        Ok(all) if all.iter().any(|one| one.path == path) => Err(Ended::with(ended::HELD, tr!("It is open. Close it first."))),
        Ok(_) => Ok(()),
        Err(why) => Err(bad(why)),
    }
}

/// hash: "" keeps the one that it has.
pub fn change(pc: &Pc, at: &Where, key: &Key, new: &Key, hash: &str) -> Result<Fix, String> {
    let same = key.is_same(new);
    if same && hash.is_empty() {
        return Err(tr!("Both passwords are the same."));
    }
    let title = tr!("Change the password of {name}", name = at.name());
    let mut note = vec![];
    if !hash.is_empty() {
        note.push(tr!("Its header is made anew with {hash}.", hash));
    }
    if !same {
        note.push(tr!("The old password doesn't open it after that. Its files stay as they are."));
        note.push(tr!("A copy of its header from before still opens with the old one, so delete such copies and make a new one."));
    }
    let note = note.join("\n");
    if let Where::Drive(drive) = at {
        let hash = if hash.is_empty() { "-" } else { hash };
        let action = [veracrypt::CHANGE, &still(pc, drive)?, &key.word(), &new.word(), hash].join(" ");
        return Ok(admin(action, title, note));
    }
    let (path, key, new, hash) = (at.path()?, key.clone(), new.clone(), hash.to_string());
    Ok(step(title, note, move |pc, emit| {
        let work = is_closed(pc, &path).and_then(|()| {
            let mut answers = Answers::of(&path, key.clone()).and_new(new.clone());
            talk(pc, &veracrypt::change(&path, &hash), &mut answers, &tr!("Nothing was changed."), emit, &Stopper::default())
        });
        done(work)
    }))
}

fn done(how: Result<(), Ended>) -> Ended {
    how.map_or_else(|end| end, |()| ended::DONE.into())
}

/// Saves what the password opens: without this small part, a damaged volume is lost. hidden: what opens the one in it.
pub fn save_header(pc: &Pc, at: &Where, key: &Key, hidden: Option<&Key>, to: &Path) -> Result<Fix, String> {
    let to = text_of(to)?;
    is_new(&to)?;
    let title = tr!("Save the header of {name}", name = at.name());
    let note = [
        tr!("The copy goes into the new file {path}. Keep it on another drive.", path = to),
        tr!("With it, the volume can be opened again after its beginning was damaged. It opens with the password that is right now."),
    ]
    .join("\n");
    if let Where::Drive(drive) = at {
        let hidden = hidden.map_or("-".into(), Key::word);
        let action = [veracrypt::SAVE, &still(pc, drive)?, &base64::encode(to.as_bytes()), &key.word(), &hidden].join(" ");
        return Ok(admin(action, title, note));
    }
    let (path, key, hidden) = (at.path()?, key.clone(), hidden.cloned());
    Ok(step(title, note, move |pc, emit| {
        let what = tr!("There is no copy of the header.");
        if let Err(why) = is_new(&to) {
            return bad(why);
        }
        // VeraCrypt would write over what has got that name meanwhile
        let room = match tempfile::Builder::new().prefix("tux-crew-").tempdir() {
            Ok(room) => room,
            Err(e) => return bad(reason(&e)),
        };
        let copy = room.path().join("header");
        done(is_closed(pc, &path).and_then(|()| {
            let mut answers = Answers::of(&path, key.clone()).and_hidden(hidden.clone()).and_file(&copy.to_string_lossy());
            talk(pc, &veracrypt::save(&path), &mut answers, &what, emit, &Stopper::default())?;
            put_new(&copy, &to).map_err(|e| bad(format!("{what} {to}: {}", reason(&e))))?;
            emit.line(&tr!("The copy of the header is in {path}.", path = to));
            Ok(())
        }))
    }))
}

/// Only under a name that is free.
fn put_new(from: &Path, to: &str) -> std::io::Result<()> {
    let all = std::fs::read(from)?;
    let mut new = OpenOptions::new().write(true).create_new(true).mode(0o600).open(to)?;
    new.write_all(&all).and_then(|()| new.sync_all()).inspect_err(|_| drop(std::fs::remove_file(to)))
}

/// from: a copy in a file. None: the one that each volume has at its end.
pub fn bring_header(pc: &Pc, at: &Where, key: &Key, from: Option<&Path>) -> Result<Fix, String> {
    let from = from.map(text_of).transpose()?;
    let title = tr!("Bring back the header of {name}", name = at.name());
    let note = [
        match &from {
            Some(path) => tr!("The header in {path} takes the place of the one that the volume has now.", path),
            None => tr!("The copy at the end of the volume takes the place of the header that it has now."),
        },
        tr!("After that, it opens with the password that was right when the copy was made. With a copy of another volume, its files are lost."),
    ]
    .join("\n");
    if let Where::Drive(drive) = at {
        let file = from.map_or("-".into(), |path| base64::encode(path.as_bytes()));
        let action = [veracrypt::BRING, &still(pc, drive)?, &file, &key.word()].join(" ");
        return Ok(Fix { grave: true, ..admin(action, title, note) });
    }
    let (path, key) = (at.path()?, key.clone());
    let fix = step(title, note, move |pc, emit| {
        let work = is_closed(pc, &path).and_then(|()| {
            let mut answers = Answers::of(&path, key.clone()).and_file(from.as_deref().unwrap_or_default());
            talk(pc, &veracrypt::bring(&path), &mut answers, &tr!("The header is as it was."), emit, &Stopper::default())
        });
        done(work)
    });
    Ok(Fix { grave: true, ..fix })
}

/// A file of noise that a volume can ask for, beside its password or instead of it.
pub fn new_keyfile(path: &Path) -> Result<Fix, String> {
    let path = text_of(path)?;
    is_new(&path)?;
    let fix = step(tr!("Make a keyfile"), String::new(), move |pc, emit| {
        if let Err(why) = is_new(&path) {
            return bad(why);
        }
        if let Err(end) = talk(pc, &veracrypt::keyfile(), &mut Answers::default().and_file(&path), "", emit, &Stopper::default()) {
            return end;
        }
        private(&path);
        emit.line(&tr!("Keep a copy of it where you don't keep the volume. If it is lost or changes, whatever it opens stays shut for good."));
        ended::DONE.into()
    });
    Ok(Fix { free: true, ..fix })
}

#[cfg(test)]
mod tests;
