// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Fetches a gaming tool, checks it, and puts it as a whole where its program looks for it. Nothing from the archive is run.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, BufReader, Read, Write as _};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use flate2::read::MultiGzDecoder;
use lzma_rust2::XzReader;
use nix::errno::Errno;
use nix::sys::signal::kill;
use nix::unistd::Pid;
use ruzstd::decoding::StreamingDecoder;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};
use tar::{Archive, EntryType};

use super::ask::{self, Check, Offer, Release};
use super::{Home, Item, Kind, User, have, next, write_note};
use crate::cleanup::shown;
use crate::download::{Download, Size, fetch};
use crate::files::room;
use crate::pc::{Emit, Pc, Stopper};
use crate::steam::library;
use crate::step::{Fix, ended, job};
use crate::text::{human, printable, reason};
use crate::{keep, tr, web};

/// Memory for unpacking, in kB. The strongest way to pack needs 64 MB.
const MEMORY: u32 = 1 << 20;
const PART: &str = ".tux-crew-";

/// How many times as large it is once it is unpacked. The two newer ways to pack make the same files much smaller.
fn grows(file: &str) -> u64 {
    if file.ends_with(".gz") { 3 } else { 6 }
}

/// A folder that always has the same name, so a new version takes the place of the one before.
pub(super) fn fixed(item: &Item) -> bool {
    matches!(item.id, "steamtinkerlaunch" | "luxtorpeda" | "boxtron" | "roberta" | "steam-play-none")
}

/// Asks with what is known about it.
fn question(pc: &Pc, item: &Item, home: &Home, offer: &Offer) -> String {
    let one = &offer.release;
    let from = one.address.split("/releases/").next().unwrap_or_default();
    let from = from.split("/archive/").next().and_then(|from| from.split("/-/").next()).unwrap_or(from).trim_start_matches("https://");
    let about = [one.day.clone(), one.size.map(human).unwrap_or_default()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ");
    let mut all = vec![if about.is_empty() {
        tr!("{file}, from {address}.", file = one.file, address = from)
    } else {
        tr!("{file} ({about}), from {address}.", file = one.file, about, address = from)
    }];
    let folder = shown(pc, &home.folder);
    all.push(match one.size {
        Some(size) => tr!("It goes into {folder}, where it takes about {room}.", folder, room = human(size * grows(&one.file))),
        None => tr!("It goes into {folder}.", folder),
    });
    let there = have(home, item);
    if fixed(item) && !there.is_empty() {
        all.push(tr!("It takes the place of the version that is there."));
    } else if !there.is_empty() {
        all.push(tr!("The versions that you have stay."));
    }
    all.extend(offer.left_out());
    all.push(item.state());
    let missing = item.missing(pc);
    if !missing.is_empty() {
        all.push(tr!(
            "It needs programs that this PC doesn't have: {names}. Without them, it doesn't work. Your distro has them, some under a slightly different name.",
            names = missing.join(", ")
        ));
    }
    all.push(if one.check == Check::Nothing {
        tr!("The project gives no checksum for it, so nothing but the secure connection to {host} says that it is the right file.", host = web::host_of(&one.address))
    } else {
        tr!(
            "The checksum comes from the same place as the file. It shows that nothing was damaged on the way, but not whether somebody else got into the project's page."
        )
    });
    all.into_iter().filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n")
}

/// What is going on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Now {
    Loads(u64),
    Checks,
    /// So many bytes of the archive are unpacked.
    Unpacks(u64),
}

/// A folder of ours that is gone again at the end.
struct Work(PathBuf);
impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Removes what a download left that was cut off, for instance because the PC went off.
fn tidy(folder: &Path) {
    for one in fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = one.file_name();
        let number = name.to_str().and_then(|name| name.strip_prefix(PART)?.parse::<i32>().ok()).filter(|n| *n > 0);
        let ended = number.is_some_and(|n| kill(Pid::from_raw(n), None) == Err(Errno::ESRCH));
        if ended && one.file_type().is_ok_and(|kind| kind.is_dir()) {
            let _ = fs::remove_dir_all(one.path());
        }
    }
}

/// Counts what goes through, and ends when the user wants that.
struct Counted<'a, R> {
    from: R,
    count: u64,
    say: &'a mut dyn FnMut(Now),
    stop: &'a dyn Fn() -> bool,
}
impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        if (self.stop)() {
            return Err(io::Error::other("stopped"));
        }
        let n = self.from.read(to)?;
        self.count += n as u64;
        (self.say)(Now::Unpacks(self.count));
        Ok(n)
    }
}

fn odd(what: &Path) -> io::Error {
    io::Error::other(tr!("the archive has something in it that doesn't belong there: {name}", name = printable(&what.to_string_lossy(), 200)))
}

/// A path that stays inside: only names, one after the other.
fn inside(path: &Path) -> Option<PathBuf> {
    let mut names = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => names.push(name),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(names)
}

/// Unpacks into an empty folder and says which one folder is in it. Nothing is ever written through a link, wherever that leads, and nothing gets
/// special rights.
fn unpack(from: impl Read, to: &Path) -> io::Result<PathBuf> {
    // the folders that are there, each made by us
    let mut made: HashSet<PathBuf> = HashSet::from([PathBuf::new()]);
    let mut top: Option<PathBuf> = None;
    let mut links = vec![];
    let folder = |path: &Path, made: &mut HashSet<PathBuf>| -> io::Result<()> {
        let mut now = PathBuf::new();
        for name in path.components() {
            now.push(name);
            if !made.contains(&now) {
                fs::create_dir(to.join(&now))?; // fails if something else is there, such as a link
                made.insert(now.clone());
            }
        }
        Ok(())
    };
    for entry in Archive::new(from).entries()? {
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        if matches!(kind, EntryType::XGlobalHeader | EntryType::XHeader) {
            continue;
        }
        let raw = entry.path()?.into_owned();
        let path = inside(&raw).ok_or_else(|| odd(&raw))?;
        let Some(first) = path.components().next().map(|name| PathBuf::from(name.as_os_str())) else { continue };
        if *top.get_or_insert_with(|| first.clone()) != first {
            return Err(odd(&raw));
        }
        let place = to.join(&path);
        if kind.is_dir() {
            folder(&path, &mut made)?;
            continue;
        }
        folder(path.parent().unwrap_or(Path::new("")), &mut made)?;
        let target = || entry.link_name().ok().flatten().map(std::borrow::Cow::into_owned).ok_or_else(|| odd(&raw));
        if kind.is_symlink() {
            // the empty Windows in there has links to the outside on purpose, such as the drive Z:
            symlink(target()?, &place)?;
        } else if kind.is_hard_link() {
            links.push((inside(&target()?).ok_or_else(|| odd(&raw))?, place));
        } else if kind.is_file() || kind.is_contiguous() || kind.is_gnu_sparse() {
            let mode = if entry.header().mode()? & 0o111 != 0 { 0o755 } else { 0o644 };
            let mut file = OpenOptions::new().write(true).create_new(true).mode(mode).open(&place)?;
            io::copy(&mut entry, &mut file)?;
            // Wine compares these times to see whether its folders are up to date
            let time = entry.header().mtime().ok().and_then(|seconds| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds)));
            if let Some(time) = time {
                let _ = file.set_modified(time);
            }
        } else {
            return Err(odd(&raw));
        }
    }
    for (old, new) in links {
        let real = old.ancestors().skip(1).all(|parent| made.contains(parent));
        if !real || !to.join(&old).symlink_metadata()?.is_file() {
            return Err(odd(&old));
        }
        fs::hard_link(to.join(&old), new)?;
    }
    top.ok_or_else(|| io::ErrorKind::UnexpectedEof.into())
}

/// The same for an archive that is packed like this.
fn unpack_as(name: &str, from: impl Read, to: &Path) -> io::Result<PathBuf> {
    let from = BufReader::with_capacity(1 << 18, from);
    if name.ends_with(".xz") {
        unpack(BufReader::with_capacity(1 << 18, XzReader::new_mem_limit(from, true, MEMORY)), to)
    } else if name.ends_with(".zst") {
        unpack(BufReader::with_capacity(1 << 18, StreamingDecoder::new(from).map_err(io::Error::other)?), to)
    } else {
        unpack(BufReader::with_capacity(1 << 18, MultiGzDecoder::new(from)), to)
    }
}

fn hex(sum: &[u8]) -> String {
    sum.iter().fold(String::new(), |mut all, b| {
        let _ = write!(all, "{b:02x}");
        all
    })
}

fn sum_of<D: Digest>(mut sum: D, file: &Path, stop: &dyn Fn() -> bool) -> io::Result<String> {
    let (mut file, mut piece) = (File::open(file)?, vec![0; 1 << 20]);
    loop {
        if stop() {
            return Err(io::Error::other("stopped"));
        }
        match file.read(&mut piece)? {
            0 => return Ok(hex(&sum.finalize())),
            n => sum.update(&piece[..n]),
        }
    }
}

/// Is it the file that the project means?
fn is_right(check: &Check, file: &Path, stop: &dyn Fn() -> bool) -> io::Result<bool> {
    Ok(match check {
        Check::Sha256(sum) => sum_of(Sha256::new(), file, stop)? == *sum,
        Check::Sha512(sum) => sum_of(Sha512::new(), file, stop)? == *sum,
        Check::Git(sum) => {
            let head = format!("blob {}\0", file.metadata()?.len());
            if sum.len() == 40 {
                sum_of(Sha1::new_with_prefix(&head), file, stop)? == *sum
            } else {
                sum_of(Sha256::new_with_prefix(&head), file, stop)? == *sum
            }
        }
        Check::List(_) => false,
        Check::Nothing => true,
    })
}

/// SteamTinkerLaunch as its own installer would do it, only for one user and beside its description for Steam. end: where it will be.
fn tinker(new: &Path, end: &Path) -> io::Result<()> {
    let own = "PREFIX=\"/usr\"\n";
    let path = end.to_str().filter(|path| !path.contains(['"', '$', '`', '\\', '\n'])).ok_or_else(|| odd(end))?;
    let script = fs::read_to_string(new.join("steamtinkerlaunch"))?;
    if !script.contains(own) {
        return Err(odd(Path::new("steamtinkerlaunch")));
    }
    let share = new.join("share/steamtinkerlaunch");
    fs::create_dir_all(&share)?;
    for part in ["collections", "eval", "guicfgs", "lang", "misc"] {
        fs::rename(new.join(part), share.join(part))?;
    }
    fs::create_dir(new.join("bin"))?;
    let program = new.join("bin/steamtinkerlaunch");
    fs::write(&program, script.replacen(own, &format!("PREFIX=\"{path}\"\n"), 1))?;
    fs::set_permissions(&program, Permissions::from_mode(0o755))?;
    fs::remove_file(new.join("steamtinkerlaunch"))?;
    symlink("bin/steamtinkerlaunch", new.join("steamtinkerlaunch"))?;
    let tool = "\"compatibilitytools\"\n{\n  \"compat_tools\"\n  {\n    \"Proton-stl\"\n    {\n      \"install_path\" \".\"\n      \"display_name\" \"SteamTinkerLaunch\"\n      \"from_oslist\" \"windows\"\n      \"to_oslist\" \"linux\"\n    }\n  }\n}\n";
    fs::write(new.join("compatibilitytool.vdf"), tool)?;
    let how = "\"manifest\"\n{\n  \"commandline\" \"/steamtinkerlaunch run\"\n  \"commandline_waitforexitandrun\" \"/steamtinkerlaunch waitforexitandrun\"\n}\n";
    fs::write(new.join("toolmanifest.vdf"), how)
}

/// Is it what it should be? If not, the program couldn't use it.
fn fits(item: &Item, home: &Home, new: &Path) -> bool {
    let there = |name: &str| new.join(name).exists();
    match item.kind {
        Kind::Proton if home.user != User::Steam => there("proton"),
        Kind::Proton => there("proton") && there("compatibilitytool.vdf"),
        Kind::Steam => there("compatibilitytool.vdf") && there("toolmanifest.vdf"),
        Kind::Wine => there("bin/wine"),
        Kind::Dxvk => there("x64/d3d11.dll") && there("x32/d3d11.dll"),
        Kind::Vkd3d => there("x64/d3d12.dll") && (there("x32/d3d12.dll") || there("x86/d3d12.dll")),
    }
}

/// Why the version in this folder can't go for a newer one.
fn stays(pc: &Pc, home: &Home, folder: &Path) -> Option<String> {
    let why = match keep::guard(pc) {
        Err(error) => return Some(error.to_string()),
        Ok(guard) if guard.near(folder) => keep::stays(),
        Ok(_) if home.user == User::Steam && !library::playing(pc).is_empty() => {
            return Some(tr!("A game is running, and it could be using the version that would be replaced. Close the game first, then try again."));
        }
        Ok(_) => return None,
    };
    Some(tr!("{path} stays as it is: {why}.", path = shown(pc, folder), why))
}

/// Fetches it, checks it and puts it in its place, whose folder comes back.
fn install(pc: &Pc, item: &Item, home: &Home, one: &Release, say: &mut dyn FnMut(Now), stop: &dyn Fn() -> bool) -> Result<PathBuf, String> {
    let folder = &home.folder;
    let failed = |e: io::Error| tr!("It couldn't be put in place: {error}", error = reason(&e));
    let taken = |path: &Path| {
        let there =
            path.symlink_metadata().is_ok_and(|about| !(about.is_dir() && fixed(item) && have(home, item).iter().any(|one| one.folder == path)));
        there.then(|| match fits(item, home, path) {
            true => tr!("{path} is there already, so nothing was changed.", path = shown(pc, path)),
            false => tr!("{path} is there already. Delete that folder yourself if you don't need it, then try again.", path = shown(pc, path)),
        })
    };
    taken(&folder.join(one.stem())).map_or(Ok(()), Err)?;
    if fixed(item) {
        // nothing is downloaded in vain
        have(home, item).iter().find_map(|old| stays(pc, home, &old.folder)).map_or(Ok(()), Err)?;
    }
    fs::create_dir_all(folder).map_err(failed)?;
    tidy(folder);
    let (size, needed) = one.size.map_or((Size::AtMost(ask::UNSAID), 256 << 20), |size| (Size::Exactly(size), size * (grows(&one.file) + 1)));
    if room(folder).is_ok_and(|room| room.free < needed) {
        return Err(tr!("There isn't enough space in {folder}: {size} are needed.", folder = folder.display().to_string(), size = human(needed)));
    }
    let check = match &one.check {
        Check::List(address) => ask::listed(&ask::sums(pc, address)?, &one.file)
            .ok_or_else(|| tr!("The list with the checksums has none for this file, so nobody could tell whether it is right."))?,
        other => other.clone(),
    };
    let work = Work(folder.join(format!("{PART}{}", std::process::id())));
    fs::create_dir(&work.0).map_err(failed)?;
    fs::set_permissions(&work.0, Permissions::from_mode(0o700)).map_err(failed)?;
    let archive = work.0.join("archive");
    let mut file = OpenOptions::new().write(true).create_new(true).open(&archive).map_err(failed)?;
    fetch(pc, &one.address, size, &mut file, &mut |size| say(Now::Loads(size)), stop)?;
    file.flush().map_err(failed)?;
    drop(file);
    if check != Check::Nothing {
        say(Now::Checks);
        if !is_right(&check, &archive, stop).map_err(failed)? {
            return Err(tr!("The checksum isn't right, so the file is damaged or isn't the one of this release. It was deleted."));
        }
    }
    let inside = work.0.join("new");
    fs::create_dir(&inside).map_err(failed)?;
    let from = Counted { from: File::open(&archive).map_err(failed)?, count: 0, say, stop };
    let top = unpack_as(&one.file, from, &inside).map_err(failed)?;
    let new = inside.join(&top);
    let end = folder.join(match (item.id, item.kind, home.user) {
        ("steamtinkerlaunch" | "steam-play-none", ..) => Path::new(item.name),
        // Lutris only calls them by their version
        (_, Kind::Dxvk | Kind::Vkd3d, User::Lutris) if item.id != "dxvk-async" => Path::new(&one.tag),
        _ => &top,
    });
    if item.id == "steamtinkerlaunch" {
        tinker(&new, &end).map_err(failed)?;
    }
    if !fits(item, home, &new) {
        return Err(tr!("What was in there isn't {name}, so it was deleted.", name = item.name));
    }
    if item.kind == Kind::Vkd3d && home.user == User::Lutris && new.join("x86").is_dir() {
        fs::rename(new.join("x86"), new.join("x32")).map_err(failed)?;
    }
    write_note(&new, item, &one.tag).map_err(failed)?;
    if stop() {
        return Err(tr!("Stopped by you"));
    }
    taken(&end).map_or(Ok(()), Err)?;
    // or a power failure could leave empty files under the right name
    File::open(&inside).and_then(|folder| nix::unistd::syncfs(&folder).map_err(Into::into)).map_err(failed)?;
    let before = work.0.join("before");
    let old = end.symlink_metadata().is_ok();
    if old {
        stays(pc, home, &end).map_or(Ok(()), Err)?;
        fs::rename(&end, &before).map_err(failed)?;
    }
    if let Err(error) = fs::rename(&new, &end) {
        if old {
            let _ = fs::rename(&before, &end);
        }
        return Err(failed(error));
    }
    Ok(end)
}

/// Asks with what is known about it, and then does it all.
pub fn fix(pc: &Pc, item: &'static Item, home: &Home, offer: &Offer) -> Fix {
    let stopper = Stopper::default();
    let (to, one, stop) = (home.clone(), offer.release.clone(), stopper.clone());
    let work = job(move |pc, emit| run(pc, item, &to, &one, emit, &stop));
    let title = tr!("Download {tag}", tag = offer.release.called(item));
    Fix { record: "tool".into(), group: String::new(), stop: Some(stopper), ..Fix::own("game-tool", title, question(pc, item, home, offer), work) }
}

fn run(pc: &Pc, item: &Item, home: &Home, one: &Release, emit: &mut dyn Emit, stop: &Stopper) -> i32 {
    let mut load = Download::new(pc.steady());
    load.total = one.size.unwrap_or(0);
    load.got(0, pc.steady());
    emit.line(&tr!("Downloading {file}", file = one.address));
    let (mut said, mut unpacks) = (0.0, false);
    let clear = if emit.draws() { "\r\x1b[K" } else { "" };
    let mut whole = one.size;
    let mut say = |now: Now| {
        let at = pc.steady();
        let mut draw = |text: String| {
            if emit.draws() && at > said + 0.25 {
                said = at;
                emit.draw(&format!("{clear}{text}"));
            }
        };
        match now {
            Now::Loads(size) => {
                load.got(size, at);
                if one.size.is_none() {
                    whole = Some(size);
                }
                draw(if one.size.is_some() { load.text(at) } else { human(size) });
            }
            Now::Checks => {
                emit.draw(clear);
                emit.line(&tr!("Checking the file"));
            }
            Now::Unpacks(size) => {
                if !std::mem::replace(&mut unpacks, true) {
                    emit.draw(clear);
                    emit.line(&tr!("Unpacking"));
                } else {
                    draw(tr!("{size} of {size2}", size = human(size), size2 = human(whole.unwrap_or(size))));
                }
            }
        }
    };
    let end = install(pc, item, home, one, &mut say, &|| stop.stopped());
    if unpacks {
        emit.draw(clear);
    }
    match end {
        Ok(folder) => {
            emit.line(&tr!("{tag} is in {folder}.", tag = one.called(item), folder = shown(pc, &folder)));
            emit.line(&next(pc, home, item));
            ended::DONE
        }
        Err(_) if stop.stopped() => ended::STOPPED,
        Err(why) => {
            emit.line(&why);
            ended::FAILED
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;

    use super::super::{ALL, homes, item, newest};
    use super::*;
    use crate::pc::Each;
    use crate::steam::library::look as shelf;
    use crate::steam::samples::Packed::{File as Text, Folder, Hard, Link, Pipe};
    use crate::steam::samples::{GitHub, HOME, archive_of, furnish, good, process, sum, tar_of};

    const TAG: &str = "GE-Proton11-19";
    const ARCH: &str = std::env::consts::ARCH;
    const GE: &str = "/GloriousEggroll/proton-ge-custom/releases/download";
    const LUTRIS: &str = "/home/alex/.local/share/lutris";

    struct Bench {
        pc: Pc,
        web: GitHub,
        _folder: tempfile::TempDir,
    }

    fn bench() -> Bench {
        let folder = tempfile::tempdir().unwrap();
        let web = GitHub::default();
        let pc = web.asked_by(Pc::pretend(folder.path()));
        furnish(&pc);
        Bench { pc, web, _folder: folder }
    }

    impl Bench {
        fn to(&self, id: &str, n: usize) -> (&'static Item, Home) {
            let item = item(id).unwrap();
            (item, homes(&self.pc, item).remove(n))
        }
        fn offer(&self, id: &str) -> Result<Offer, String> {
            let (item, home) = self.to(id, 0);
            ask::look(&self.pc, item, &home)
        }
        fn run(&self, id: &str, offer: &Offer) -> (i32, String) {
            let (item, home) = self.to(id, 0);
            let mut said = String::new();
            let fix = fix(&self.pc, item, &home, offer);
            let end = (fix.job.unwrap())(&self.pc, &mut Each(|line: &str| said.push_str(&format!("{line}\n"))));
            (end.code, said)
        }
        fn names(&self, folder: impl AsRef<Path>) -> Vec<String> {
            let all = fs::read_dir(self.pc.path(folder)).unwrap();
            let mut all: Vec<String> = all.map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
            all.sort();
            all
        }
        fn tools(&self) -> Vec<String> {
            self.names(format!("{HOME}/compatibilitytools.d"))
        }
        /// One release of a project whose only file this is, under the usual question.
        fn publishes(&self, id: &str, tag: &str, file: &str, bytes: Vec<u8>) {
            let item = item(id).unwrap();
            let project = item.page.splitn(4, '/').nth(3).unwrap();
            let ask::Source::Releases { question, .. } = &item.source else { panic!("it has no releases") };
            let release = self.web.release_of(project, tag, tag, &[(file, bytes)]);
            self.web.put(&format!("/{}", question.splitn(4, '/').nth(3).unwrap()), serde_json::json!([release]).to_string());
        }
    }

    #[test]
    fn the_latest_ge_proton_is_put_in_place() {
        let b = bench();
        let stem = format!("{TAG}-{ARCH}");
        // the other processor's archive and a second one are there, too
        let files = [(format!("{TAG}-other"), vec![1, 2, 3]), (TAG.to_string(), vec![4, 5]), (stem.clone(), good(&stem, TAG))];
        b.web.publish(vec![b.web.release(TAG, "GE-Proton11-19 Released", &files)]);
        let offer = b.offer("ge-proton").unwrap();
        assert_eq!((&offer.release.tag[..], offer.release.stem(), &offer.release.day[..]), (TAG, &stem[..], "2026-12-20"));
        let (item, home) = b.to("ge-proton", 0);
        assert!(!have(&home, item).iter().any(|one| offer.release.is(item, one)));
        let asked = question(&b.pc, item, &home, &offer);
        assert!(asked.contains("~/.local/share/Steam/compatibilitytools.d") && asked.contains("The versions that you have stay."), "{asked}");

        let (code, said) = b.run("ge-proton", &offer);
        assert_eq!(code, ended::DONE, "{said}");
        let there = home.folder.join(&stem);
        assert_eq!(there.join("proton").metadata().unwrap().mode() & 0o7777, 0o755); // no special rights
        assert_eq!(there.join("version").metadata().unwrap().mtime(), 1_700_000_000);
        assert_eq!(fs::read_link(there.join("files/share/default_pfx/dosdevices/z:")).unwrap(), Path::new("/"));
        assert_eq!(there.join("files/bin/wine64").metadata().unwrap().ino(), there.join("files/bin/wine").metadata().unwrap().ino());
        assert_eq!(b.tools(), ["GE-Proton10-15", "GE-Proton10-9", &stem, "GE-Proton9-20"]); // nothing of ours is left
        let tools = shelf(&b.pc, None, None).unwrap().tools;
        assert_eq!((&tools[0].id[..], &tools[0].name[..], tools[0].major), (&stem[..], TAG, Some(11)));
        assert!(offer.release.is(item, &have(&home, item)[0]));
        // a second time
        let (code, said) = b.run("ge-proton", &offer);
        assert_eq!(code, ended::FAILED);
        assert!(said.contains("is there already"), "{said}");
    }

    #[test]
    fn a_page_that_says_nothing_useful() {
        let b = bench();
        b.web.publish(vec![]);
        assert!(b.offer("ge-proton").unwrap_err().contains("no GE-Proton for this kind of PC"));
        b.web.says.lock().unwrap().values_mut().for_each(|answer| *answer = b"<html>sign in".to_vec());
        assert!(b.offer("ge-proton").unwrap_err().contains("couldn't be read"));
        b.web.says.lock().unwrap().clear();
        assert!(b.offer("ge-proton").unwrap_err().contains("404"));
    }

    #[test]
    fn a_damaged_download() {
        let b = bench();
        let stem = format!("{TAG}-{ARCH}");
        b.web.publish(vec![b.web.release(TAG, "", &[(stem.clone(), good(&stem, TAG))])]);
        let offer = b.offer("ge-proton").unwrap();
        let before = b.tools();
        let archive = format!("{GE}/{TAG}/{stem}.tar.gz");
        let whole = b.web.says.lock().unwrap()[&archive].clone();
        let mut other = whole.clone();
        other[40] ^= 1;
        for (bytes, why) in [(other, "checksum isn't right"), (whole[..whole.len() - 1].to_vec(), "isn't complete"), (vec![], "isn't complete")] {
            b.web.put(&archive, bytes);
            let (code, said) = b.run("ge-proton", &offer);
            assert_eq!(code, ended::FAILED);
            assert!(said.contains(why), "{said}");
            assert_eq!(b.tools(), before);
        }
        // the sum of another file
        b.web.put(&format!("{GE}/{TAG}/{stem}.sha512sum"), format!("{}  {TAG}.tar.gz\n", sum(&whole)));
        b.web.put(&archive, whole);
        assert!(b.run("ge-proton", &offer).1.contains("has none for this file"));
        assert_eq!(b.tools(), before);
    }

    #[test]
    fn archives_that_reach_outside() {
        let folder = tempfile::tempdir().unwrap();
        let outside = folder.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("secret"), "s").unwrap();
        let (out, new) = (outside.to_str().unwrap(), outside.join("new"));
        let (new, secret) = (new.to_str().unwrap(), format!("{out}/secret"));
        let file = || Text("x", 0o644);
        for (n, (what, all)) in [
            ("a way up", vec![("a/../../outside/new", file())]),
            ("from the top", vec![(new, file())]),
            ("two folders", vec![("a/x", file()), ("b/x", file())]),
            ("through a link", vec![("a/out", Link(out)), ("a/out/new", file())]),
            ("over a link", vec![("a/out", Link(new)), ("a/out", file())]),
            ("a folder that is a link", vec![("a/out", Link(out)), ("a/out", Folder)]),
            ("a file outside under a second name", vec![("a/x", Hard("../outside/secret"))]),
            ("the same from the top", vec![("a/x", Hard(&secret))]),
            ("a file behind a link", vec![("a/out", Link(out)), ("a/x", Hard("a/out/secret"))]),
            ("a pipe", vec![("a/x", Pipe)]),
            ("nothing", vec![]),
        ]
        .into_iter()
        .enumerate()
        {
            let to = folder.path().join(n.to_string());
            fs::create_dir(&to).unwrap();
            assert!(unpack_as("a.tar.gz", &archive_of(&all)[..], &to).is_err(), "{what}");
            assert_eq!(fs::read_dir(&outside).unwrap().count(), 1, "{what}");
        }
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 12);
    }

    #[test]
    fn what_was_cut_off_goes() {
        let b = bench();
        let folder = b.pc.path(format!("{HOME}/compatibilitytools.d"));
        // no process has the first number, and the second one is ours
        for name in [format!("{PART}999999999"), format!("{PART}{}", std::process::id()), format!("{PART}x")] {
            fs::create_dir_all(folder.join(name).join("new")).unwrap();
        }
        tidy(&folder);
        assert_eq!(b.tools().iter().filter(|name| name.starts_with(PART)).count(), 2);
    }

    #[test]
    fn stopped_in_the_middle() {
        let b = bench();
        let stem = format!("{TAG}-{ARCH}");
        b.web.publish(vec![b.web.release(TAG, "", &[(stem.clone(), good(&stem, TAG))])]);
        let offer = b.offer("ge-proton").unwrap();
        let (before, (item, home)) = (b.tools(), b.to("ge-proton", 0));
        for at in [Now::Checks, Now::Unpacks(0)] {
            let now = std::cell::Cell::new(false);
            let mut say = |one: Now| now.set(now.get() || std::mem::discriminant(&one) == std::mem::discriminant(&at));
            assert!(install(&b.pc, item, &home, &offer.release, &mut say, &|| now.get()).is_err());
            assert_eq!(b.tools(), before);
        }
        // not a version of Proton
        b.web.publish(vec![b.web.release(TAG, "", &[(stem.clone(), archive_of(&[("a/readme", Text("x", 0o644))]))])]);
        assert!(b.run("ge-proton", &b.offer("ge-proton").unwrap()).1.contains("isn't GE-Proton"));
        assert_eq!(b.tools(), before);
    }

    fn xz(bytes: &[u8]) -> Vec<u8> {
        let mut packed = lzma_rust2::XzWriter::new(vec![], lzma_rust2::XzOptions::with_preset(1)).unwrap();
        packed.write_all(bytes).unwrap();
        packed.finish().unwrap()
    }

    fn zst(bytes: &[u8]) -> Vec<u8> {
        ruzstd::encoding::compress_to_vec(bytes, ruzstd::encoding::CompressionLevel::Fastest)
    }

    /// The ones for Lutris, each packed in another way, and each in the folder with the name that Lutris looks for.
    #[test]
    fn what_goes_to_lutris() {
        if ARCH != "x86_64" {
            return; // there is no Wine for others
        }
        let b = bench();
        fs::create_dir_all(b.pc.path(LUTRIS)).unwrap();
        let libraries = |top: &str, two: &str, name: &str| {
            tar_of(&[(&format!("{top}/x64/{name}.dll")[..], Text("MZ", 0o644)), (&format!("{top}/{two}/{name}.dll"), Text("MZ", 0o644))])
        };
        b.publishes(
            "kron4ek-wine",
            "11.23",
            "wine-11.23-amd64-wow64.tar.xz",
            xz(&tar_of(&[("wine-11.23-amd64-wow64/bin/wine", Text("ELF", 0o755))])),
        );
        b.publishes("dxvk", "v3.2.1", "dxvk-3.2.1.tar.gz", {
            archive_of(&[("dxvk-3.2.1/x64/d3d11.dll", Text("MZ", 0o644)), ("dxvk-3.2.1/x32/d3d11.dll", Text("MZ", 0o644))])
        });
        b.publishes("vkd3d", "v3.2", "vkd3d-proton-3.2.tar.zst", zst(&libraries("vkd3d-proton-3.2", "x86", "d3d12")));
        for (id, folder, name, inside) in [
            ("kron4ek-wine", "runners/wine", "wine-11.23-amd64-wow64", "bin/wine"),
            ("dxvk", "runtime/dxvk", "v3.2.1", "x32/d3d11.dll"),
            ("vkd3d", "runtime/vkd3d", "v3.2", "x32/d3d12.dll"),
        ] {
            let offer = b.offer(id).unwrap();
            let (code, said) = b.run(id, &offer);
            assert_eq!(code, ended::DONE, "{id}: {said}");
            assert!(said.contains("Open Lutris again."), "{said}");
            assert_eq!(b.names(format!("{LUTRIS}/{folder}")), [name]);
            assert!(b.pc.path(format!("{LUTRIS}/{folder}/{name}/{inside}")).exists(), "{id}");
            let (item, home) = b.to(id, 0);
            assert!(offer.release.is(item, &have(&home, item)[0]), "{id}");
        }
    }

    /// Its number is the one that Git gives to a file with this content.
    #[test]
    fn a_file_out_of_a_folder_on_gitlab() {
        let b = bench();
        fs::create_dir_all(b.pc.path(LUTRIS)).unwrap();
        let name = "dxvk-gplasync-v3.1.1-1";
        let bytes = archive_of(&[(&format!("{name}/x64/d3d11.dll")[..], Text("MZ", 0o644)), (&format!("{name}/x32/d3d11.dll"), Text("MZ", 0o644))]);
        let id = hex(&Sha1::new_with_prefix(format!("blob {}\0", bytes.len())).chain_update(&bytes).finalize());
        let list =
            |id: &str| serde_json::json!([{"id": id, "name": format!("{name}.tar.gz"), "path": format!("releases/{name}.tar.gz"), "type": "blob"}]);
        let question = "/api/v4/projects/Ph42oN%2Fdxvk-gplasync/repository/tree?path=releases&ref=main&per_page=100&page=1";
        b.web.put(&format!("/Ph42oN/dxvk-gplasync/-/raw/main/releases/{name}.tar.gz"), bytes);
        b.web.put(question, list(&id.replace(|c: char| c.is_ascii_digit(), "a")).to_string());
        assert!(b.run("dxvk-async", &b.offer("dxvk-async").unwrap()).1.contains("checksum isn't right"));
        b.web.put(question, list(&id).to_string());
        let (code, said) = b.run("dxvk-async", &b.offer("dxvk-async").unwrap());
        assert_eq!(code, ended::DONE, "{said}");
        assert_eq!(b.names(format!("{LUTRIS}/runtime/dxvk")), [name]);
        // it isn't the plain DXVK
        let (plain, home) = b.to("dxvk", 0);
        assert_eq!((have(&home, plain), have(&home, item("dxvk-async").unwrap()).len()), (vec![], 1));
    }

    const TINKER: &str = "#!/usr/bin/env bash\nPREFIX=\"/usr\"\nPROGNAME=\"SteamTinkerLaunch\"\n";

    /// A state of the project as GitHub packs it, without a word about how large it is or how to check it.
    fn state(b: &Bench, id: &str, commit: &str, files: &[(&str, &str)]) {
        let item = item(id).unwrap();
        let ask::Source::Branch { question } = &item.source else { panic!("it has releases") };
        let (path, project) = (question.splitn(4, '/').nth(3).unwrap(), item.page.splitn(4, '/').nth(3).unwrap());
        b.web.put(&format!("/{path}"), serde_json::json!({"sha": commit, "commit": {"committer": {"date": "2026-11-02T10:00:00Z"}}}).to_string());
        let top = format!("{}-{commit}", project.rsplit('/').next().unwrap());
        let files: Vec<(String, &str)> = files.iter().map(|(name, text)| (format!("{top}/{name}"), *text)).collect();
        let archive = archive_of(&files.iter().map(|(name, text)| (&name[..], Text(text, 0o755))).collect::<Vec<_>>());
        b.web.put(&format!("/{project}/archive/{commit}.tar.gz"), archive);
    }

    #[test]
    fn steamtinkerlaunch_is_laid_out_for_steam_and_replaced_by_a_newer_one() {
        if ARCH != "x86_64" {
            return;
        }
        let b = bench();
        let files = [
            ("steamtinkerlaunch", TINKER),
            ("lang/english.txt", "x"),
            ("misc/a", ""),
            ("eval/b", ""),
            ("guicfgs/c", ""),
            ("collections/d", ""),
            ("Makefile", ""),
        ];
        let (first, second) = ("a1".repeat(20), "b2".repeat(20));
        state(&b, "steamtinkerlaunch", &first, &files);
        let offer = b.offer("steamtinkerlaunch").unwrap();
        let (item, home) = b.to("steamtinkerlaunch", 0);
        let asked = question(&b.pc, item, &home, &offer);
        for part in ["gives no checksum", "It needs programs that this PC doesn't have: yad, git", "2026-11-02"] {
            assert!(asked.contains(part), "{asked}");
        }
        let (code, said) = b.run("steamtinkerlaunch", &offer);
        assert_eq!(code, ended::DONE, "{said}");
        let there = home.folder.join("SteamTinkerLaunch");
        let script = fs::read_to_string(there.join("steamtinkerlaunch")).unwrap();
        assert!(script.contains(&format!("PREFIX=\"{}\"", there.display())), "{script}");
        assert!(there.join("share/steamtinkerlaunch/lang/english.txt").exists());
        let tools = shelf(&b.pc, None, None).unwrap().tools;
        assert!(tools.iter().any(|tool| tool.id == "Proton-stl" && tool.name == "SteamTinkerLaunch"), "{tools:?}");
        assert_eq!(newest(&have(&home, item)), Some(format!("SteamTinkerLaunch ({})", &first[..10])));

        state(&b, "steamtinkerlaunch", &second, &files);
        let offer = b.offer("steamtinkerlaunch").unwrap();
        assert!(question(&b.pc, item, &home, &offer).contains("takes the place of the version that is there"));
        assert_eq!(b.run("steamtinkerlaunch", &offer).0, ended::DONE);
        assert!(offer.release.is(item, &have(&home, item)[0]) && have(&home, item).len() == 1);
        assert_eq!(b.tools(), ["GE-Proton10-15", "GE-Proton10-9", "GE-Proton9-20", "SteamTinkerLaunch"]);
        // it stays when it is on the never-touch list, when nobody knows that, and while a game runs
        state(&b, "steamtinkerlaunch", &first, &files);
        let newer = b.offer("steamtinkerlaunch").unwrap();
        fs::write(there.join("mine.txt"), "x").unwrap();
        let refused = |words: &str| {
            let (code, said) = b.run("steamtinkerlaunch", &newer);
            assert!(code == ended::FAILED && said.contains(words) && there.join("mine.txt").exists(), "{said}");
        };
        for kept in [&home.folder, &there, &there.join("share")] {
            keep::save(&b.pc, &[keep::folder(kept)]).unwrap();
            refused("it is on your never-touch list");
        }
        fs::write(keep::file(&b.pc), "x").unwrap();
        refused("never-touch list can't be read");
        keep::save(&b.pc, &[]).unwrap();
        process(&b.pc, 4242, "reaper", &["reaper", "SteamLaunch", "AppId=440", "--", "x"], "");
        refused("A game is running");
        fs::remove_dir_all(b.pc.path("/proc/4242")).unwrap();
        // its script looks different one day: the one before stays
        state(&b, "steamtinkerlaunch", &first, &[("steamtinkerlaunch", "PREFIX=/opt"), ("lang/x", "")]);
        assert_eq!(b.run("steamtinkerlaunch", &b.offer("steamtinkerlaunch").unwrap()).0, ended::FAILED);
        assert!(offer.release.is(item, &have(&home, item)[0]));
    }

    #[test]
    fn steam_play_none_is_for_versions_for_linux() {
        let b = bench();
        let tool = "\"compatibilitytools\" { \"compat_tools\" { \"Steam-Play-None\" { \"install_path\" \".\" \"display_name\" \"Steam-Play-None\" \"from_oslist\" \"linux\" \"to_oslist\" \"linux\" } } }";
        state(&b, "steam-play-none", &"c3".repeat(20), &[("compatibilitytool.vdf", tool), ("toolmanifest.vdf", "x"), ("launch.sh", "#!/bin/sh")]);
        assert_eq!(b.run("steam-play-none", &b.offer("steam-play-none").unwrap()).0, ended::DONE);
        let shelf = shelf(&b.pc, None, None).unwrap();
        assert!(shelf.tools.iter().any(|tool| tool.id == "Steam-Play-None" && tool.native), "{:?}", shelf.tools);
        assert!(shelf.tools.iter().filter(|tool| tool.native).count() == 1);
    }

    /// By hand, by another program or by Lutris itself.
    #[test]
    fn a_wine_that_somebody_else_has_put_there() {
        if ARCH != "x86_64" {
            return;
        }
        let b = bench();
        fs::create_dir_all(b.pc.path(LUTRIS)).unwrap();
        for (id, tag, folder, other) in [
            ("wine-ge", "GE-Proton8-26", "lutris-GE-Proton8-26-x86_64", "wine-ge-8-26-x86_64"),
            ("lutris-wine", "lutris-wine-7.2-2", "lutris-fshack-7.2-2-x86_64", "lutris-fshack-7.2-2-x86_64"),
        ] {
            b.publishes(id, tag, &format!("wine-{folder}.tar.xz"), xz(&tar_of(&[(&format!("{folder}/bin/wine")[..], Text("ELF", 0o755))])));
            let (offer, (item, home)) = (b.offer(id).unwrap(), b.to(id, 0));
            for name in [folder, other] {
                b.pc.put(&format!("{LUTRIS}/runners/wine/{name}/bin/wine"), "ELF");
                assert!(offer.release.is(item, &have(&home, item)[0]), "{name}");
                fs::remove_dir_all(home.folder.join(name)).unwrap();
            }
            b.pc.put(&format!("{LUTRIS}/runners/wine/{folder}/bin/wine"), "ELF");
            let (code, said) = b.run(id, &offer);
            assert!(code == ended::FAILED && said.contains("is there already, so nothing was changed.") && !said.contains("Delete"), "{said}");
        }
        // an older one of the same start is another one
        b.pc.put(&format!("{LUTRIS}/runners/wine/wine-ge-8-2-x86_64/bin/wine"), "ELF");
        let (item, home) = b.to("wine-ge", 0);
        let older = have(&home, item).into_iter().find(|one| one.name == "wine-ge-8-2-x86_64").unwrap();
        assert!(!b.offer("wine-ge").unwrap().release.is(item, &older));
    }

    /// Boxtron's folder and file are called the same in each version.
    #[test]
    fn a_folder_that_does_not_say_its_version() {
        let b = bench();
        let archive = archive_of(&[("boxtron/compatibilitytool.vdf", Text("new", 0o644)), ("boxtron/toolmanifest.vdf", Text("x", 0o644))]);
        b.publishes("boxtron", "v0.5.4", "boxtron.tar.gz", archive);
        b.pc.put(&format!("{HOME}/compatibilitytools.d/boxtron/compatibilitytool.vdf"), "old");
        let (offer, (item, home)) = (b.offer("boxtron").unwrap(), b.to("boxtron", 0));
        assert!(!offer.release.is(item, &have(&home, item)[0]));
        let (code, said) = b.run("boxtron", &offer);
        assert_eq!((code, fs::read_to_string(home.folder.join("boxtron/compatibilitytool.vdf")).unwrap()), (ended::DONE, "new".into()), "{said}");
        assert!(offer.release.is(item, &have(&home, item)[0]));
    }

    #[test]
    fn what_an_odd_archive_could_do() {
        let b = bench();
        let mut packed = tar::Builder::new(vec![]);
        for (name, text) in [("odd/compatibilitytool.vdf", "x"), ("odd/toolmanifest.vdf", "x")] {
            let mut head = tar::Header::new_gnu();
            head.set_size(text.len() as u64);
            head.set_mode(0o644);
            head.set_mtime(u64::MAX - 5);
            packed.append_data(&mut head, name, text.as_bytes()).unwrap();
        }
        let mut head = tar::Header::new_gnu();
        head.set_entry_type(EntryType::Symlink);
        head.set_size(0);
        packed.append_link(&mut head, "odd/.tux-crew.json", "../../../../../../.bashrc").unwrap();
        let to = b.pc.path("/work");
        fs::create_dir(&to).unwrap();
        assert_eq!(unpack(&packed.into_inner().unwrap()[..], &to).unwrap(), Path::new("odd"));
        let bashrc = b.pc.put("/home/alex/.bashrc", "mine");
        fs::remove_file(to.join("odd/.tux-crew.json")).unwrap();
        symlink(&bashrc, to.join("odd/.tux-crew.json")).unwrap();
        write_note(&to.join("odd"), item("boxtron").unwrap(), "v1").unwrap();
        assert_eq!(fs::read_to_string(bashrc).unwrap(), "mine");
        assert!(fs::read_to_string(to.join("odd/.tux-crew.json")).unwrap().contains("v1"));
    }

    /// A folder with the name of a new version that somebody else has made isn't touched, nor is one that a link stands for.
    #[test]
    fn what_is_in_the_way_stays() {
        let b = bench();
        let archive = || archive_of(&[("boxtron/compatibilitytool.vdf", Text("x", 0o644)), ("boxtron/toolmanifest.vdf", Text("x", 0o644))]);
        b.publishes("boxtron", "v0.5.4", "boxtron.tar.gz", archive());
        let folder = b.pc.path(format!("{HOME}/compatibilitytools.d"));
        symlink("/tmp", folder.join("boxtron")).unwrap();
        let (code, said) = b.run("boxtron", &b.offer("boxtron").unwrap());
        assert_eq!((code, fs::read_link(folder.join("boxtron")).unwrap()), (ended::FAILED, "/tmp".into()), "{said}");
    }

    #[test]
    fn all_of_them_have_a_place_and_words() {
        let b = bench();
        for folder in [".local/share/lutris", ".config/heroic", ".var/app/com.usebottles.bottles/data/bottles"] {
            fs::create_dir_all(b.pc.home.join(folder)).unwrap();
        }
        b.pc.put("/home/alex/.config/lutris/lutris.conf", "[lutris]\nrunner_dir = /games/runners\n[other]\nruntime_dir = /no\n");
        for item in &ALL {
            let homes = homes(&b.pc, item);
            let names: Vec<&str> = homes.iter().map(|home| &home.name[..]).collect();
            let expected: &[&str] = match item.kind {
                Kind::Proton => &["Steam", "Heroic", "Bottles (Flatpak)"],
                Kind::Steam => &["Steam"],
                Kind::Wine => &["Lutris", "Heroic", "Bottles (Flatpak)"],
                Kind::Dxvk | Kind::Vkd3d => &["Lutris", "Bottles (Flatpak)"],
            };
            assert_eq!(names, expected, "{}", item.id);
            assert!(!item.about().is_empty() && item.page.starts_with("https://"), "{}", item.id);
        }
        let folder = |id: &str| b.to(id, 0).1.folder;
        assert_eq!((folder("wine-ge"), folder("dxvk")), (b.pc.path("/games/runners/wine"), b.pc.path(format!("{LUTRIS}/runtime/dxvk"))));
    }
}
