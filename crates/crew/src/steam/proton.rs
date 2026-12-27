// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The latest GE-Proton from its page on GitHub, for one Steam. It is only unpacked when its checksum is right, and it is put in its place as a
//! whole. The versions that are there stay.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, BufReader, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use flate2::read::MultiGzDecoder;
use nix::errno::Errno;
use nix::sys::signal::kill;
use nix::unistd::Pid;
use serde_json::Value as Json;
use sha2::{Digest, Sha512};
use tar::{Archive, EntryType};

use super::library::{self, Place, Tool};
use crate::cleanup::shown;
use crate::download::{Download, fetch};
use crate::files::room;
use crate::pc::{Emit, Pc, Stopper};
use crate::step::{Fix, ended, job};
use crate::text::{human, printable, reason};
use crate::{tr, web};

const PAGE: &str = "https://github.com/GloriousEggroll/proton-ge-custom";
const QUESTION: &str = "https://api.github.com/repos/GloriousEggroll/proton-ge-custom/releases?per_page=15";
/// Where a made-up PC asks, in tests.
pub const RELEASES: &str = "GE_RELEASES";
/// Seconds for a question.
const SHORT: u64 = 30;
/// Bytes of an answer, and of an archive.
const ANSWER: u64 = 8 << 20;
const LARGEST: u64 = 4 << 30;
/// Unpacked, it is about three times as large.
const GROWS: u64 = 4;
/// What its makers write into the title of a release that turned out to be bad.
const WARNINGS: [&str; 8] = ["do not use", "don't use", "dont use", "do not download", "don't download", "bugged", "withdrawn", "is broken"];
const FOLDER: &str = "compatibilitytools.d";
const PART: &str = ".tux-crew-";

/// A version of GE-Proton for this kind of processor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// Such as "GE-Proton10-15".
    pub tag: String,
    pub day: String,
    pub size: u64,
    file: String,
    address: String,
    sums: String,
}

impl Release {
    /// What its folder is called.
    fn stem(&self) -> &str {
        self.file.strip_suffix(".tar.gz").unwrap_or(&self.file)
    }

    /// Which one of these it is, if it is on this PC already.
    pub fn among<'a>(&self, tools: &'a [Tool]) -> Option<&'a Tool> {
        let folder = |tool: &Tool| tool.folder.as_ref().and_then(|folder| folder.file_name()?.to_str().map(String::from));
        tools.iter().find(|tool| [&*self.tag, self.stem()].iter().any(|name| tool.id == *name || folder(tool).as_deref() == Some(name)))
    }
}

/// The one to take, and newer ones that it is better to leave, with what their makers say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub release: Release,
    pub skipped: Vec<(String, String)>,
}

/// The archive of a release for this processor. Its name says which one that is. For the usual processor there can also be one without that.
fn archive(release: &Json, files: &str, processor: &str) -> Option<Release> {
    let word = |of: &Json, name: &str| Some(of.get(name)?.as_str()?.to_string());
    let tag = word(release, "tag_name")?;
    let assets = release.get("assets")?.as_array()?;
    let named = |wanted: &str| assets.iter().find(|file| word(file, "name").as_deref() == Some(wanted));
    let address = |file: &Json| word(file, "browser_download_url").filter(|address| address.starts_with(files));
    let mut stems = vec![format!("{tag}-{processor}")];
    if processor == "x86_64" {
        stems.push(tag.clone());
    }
    stems.iter().find_map(|stem| {
        let (file, sums) = (format!("{stem}.tar.gz"), named(&format!("{stem}.sha512sum"))?); // its own checksum, not the one of another archive
        let one = named(&file)?;
        let size = one.get("size")?.as_u64().filter(|size| (1..=LARGEST).contains(size))?;
        let day = word(release, "published_at")?.get(..10)?.to_string();
        // the name becomes the name of a folder
        let plain = stem.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) && !stem.starts_with('.');
        plain.then_some(Release { tag: tag.clone(), day, size, file, address: address(one)?, sums: address(sums)? })
    })
}

fn choose(releases: &Json, files: &str, processor: &str) -> Result<Offer, String> {
    let unreadable = || tr!("The answer couldn't be read. If this network has a sign-in page, sign in first.");
    let mut skipped = vec![];
    for release in releases.as_array().ok_or_else(unreadable)? {
        let is = |name: &str| release.get(name).and_then(Json::as_bool) == Some(true);
        if is("draft") || is("prerelease") {
            continue;
        }
        let Some(found) = archive(release, files, processor) else { continue };
        let title = release.get("name").and_then(Json::as_str).unwrap_or_default();
        let lower = title.to_lowercase().replace('’', "'");
        if WARNINGS.iter().any(|warning| lower.contains(warning)) {
            skipped.push((found.tag, printable(title, 200)));
            continue;
        }
        return Ok(Offer { release: found, skipped });
    }
    Err(match skipped.first() {
        Some((tag, title)) => tr!("There is none that its makers recommend right now. About {tag} they write: “{title}”", tag, title),
        None => tr!("There is no GE-Proton for this kind of processor right now."),
    })
}

fn ask(pc: &Pc, address: &str, most: u64) -> Result<String, String> {
    let agent =
        web::agent(pc, web::host_of(address), SHORT, |config| config.https_only(address.starts_with("https:"))).map_err(|_| web::bad_proxy())?;
    let answer = agent.get(address).call().and_then(|mut answer| answer.body_mut().with_config().limit(most).read_to_string());
    answer.map_err(|error| tr!("GitHub couldn't be asked: {error}", error = error.to_string()))
}

/// Asks GitHub for the latest version that can be used.
pub fn look(pc: &Pc) -> Result<Offer, String> {
    let own = pc.env(RELEASES).filter(|_| pc.made_up());
    let (question, files) =
        own.map_or_else(|| (QUESTION.to_string(), format!("{PAGE}/releases/download/")), |base| (format!("{base}/releases"), base));
    let answer = serde_json::from_str(&ask(pc, &question, ANSWER)?).unwrap_or_default();
    choose(&answer, &files, std::env::consts::ARCH)
}

fn question(pc: &Pc, place: &Place, offer: &Offer) -> String {
    let one = &offer.release;
    let mut all = vec![tr!(
        "{tag} from {day}, {size}, from its page on GitHub. It goes into {folder}, where it takes about {room}. The versions that you have stay.",
        tag = one.tag,
        day = one.day,
        size = human(one.size),
        folder = shown(pc, &place.home.join(FOLDER)),
        room = human(one.size * 3)
    )];
    for (tag, title) in &offer.skipped {
        all.push(tr!("{tag} is newer, but its makers write about it: “{title}”. So it is left out.", tag, title));
    }
    all.push(tr!(
        "The checksum comes from the same place as the file. It shows that nothing was damaged on the way, but not whether somebody else got into the project's page."
    ));
    all.join("\n")
}

/// The checksum that the list has for this file.
fn listed(sums: &str, file: &str) -> Option<String> {
    let of = |line: &str| {
        let (hash, name) = line.split_once(' ')?;
        let name = name.trim_start_matches([' ', '*']).trim_end();
        let fits = name.rsplit('/').next() == Some(file) && hash.len() == 128 && hash.bytes().all(|b| b.is_ascii_hexdigit());
        fits.then(|| hash.to_lowercase())
    };
    sums.lines().find_map(of)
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
            std::os::unix::fs::symlink(target()?, &place)?;
        } else if kind.is_hard_link() {
            links.push((inside(&target()?).ok_or_else(|| odd(&raw))?, place));
        } else if kind.is_file() || kind.is_contiguous() || kind.is_gnu_sparse() {
            let mode = if entry.header().mode()? & 0o111 != 0 { 0o755 } else { 0o644 };
            let mut file = OpenOptions::new().write(true).create_new(true).mode(mode).open(&place)?;
            io::copy(&mut entry, &mut file)?;
            // Wine compares these times to see whether its folders are up to date
            if let Ok(seconds) = entry.header().mtime() {
                let _ = file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds));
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

fn sum_of(file: &Path, stop: &dyn Fn() -> bool) -> io::Result<String> {
    let (mut file, mut sum, mut piece) = (File::open(file)?, Sha512::new(), vec![0; 1 << 20]);
    loop {
        if stop() {
            return Err(io::Error::other("stopped"));
        }
        match file.read(&mut piece)? {
            0 => return Ok(sum.finalize().iter().map(|b| format!("{b:02x}")).collect()),
            n => sum.update(&piece[..n]),
        }
    }
}

/// Fetches it, checks it and puts it in its place, whose folder comes back.
fn install(pc: &Pc, place: &Place, one: &Release, say: &mut dyn FnMut(Now), stop: &dyn Fn() -> bool) -> Result<PathBuf, String> {
    let folder = place.home.join(FOLDER);
    let failed = |e: io::Error| tr!("It couldn't be put in place: {error}", error = reason(&e));
    // the list of versions didn't have it, so what is there has no name that Steam could read
    let taken = |path: &Path| {
        path.symlink_metadata().is_ok().then(|| {
            tr!("{path} is there already, but Steam can't use it as it is. Delete that folder yourself, then try again.", path = shown(pc, path))
        })
    };
    taken(&folder.join(one.stem())).map_or(Ok(()), Err)?;
    fs::create_dir_all(&folder).map_err(failed)?;
    tidy(&folder);
    if room(&folder).is_ok_and(|r| r.free < one.size * GROWS) {
        return Err(tr!(
            "There isn't enough space in {folder}: {size} are needed.",
            folder = folder.display().to_string(),
            size = human(one.size * GROWS)
        ));
    }
    let hash = listed(&ask(pc, &one.sums, 1 << 16)?, &one.file)
        .ok_or_else(|| tr!("This release has no checksum, so nobody could tell whether the file is right."))?;
    let work = Work(folder.join(format!("{PART}{}", std::process::id())));
    fs::create_dir(&work.0).map_err(failed)?;
    fs::set_permissions(&work.0, Permissions::from_mode(0o700)).map_err(failed)?;
    let archive = work.0.join("archive");
    let mut file = OpenOptions::new().write(true).create_new(true).open(&archive).map_err(failed)?;
    fetch(pc, &one.address, one.size, &mut file, &mut |size| say(Now::Loads(size)), stop)?;
    file.flush().map_err(failed)?;
    drop(file);
    say(Now::Checks);
    if sum_of(&archive, stop).map_err(failed)? != hash {
        return Err(tr!("The checksum isn't right, so the file is damaged or isn't the one of this release. It was deleted."));
    }
    let inside = work.0.join("new");
    fs::create_dir(&inside).map_err(failed)?;
    let from = Counted { from: BufReader::with_capacity(1 << 18, File::open(&archive).map_err(failed)?), count: 0, say, stop };
    let top = unpack(BufReader::with_capacity(1 << 18, MultiGzDecoder::new(from)), &inside).map_err(failed)?;
    let new = inside.join(&top);
    if !new.join("compatibilitytool.vdf").is_file() || !new.join("proton").is_file() {
        return Err(tr!("This isn't a version of Proton, so it was deleted."));
    }
    let end = folder.join(&top);
    if stop() {
        return Err(tr!("Stopped by you"));
    }
    taken(&end).map_or(Ok(()), Err)?;
    // or a power failure could leave empty files under the right name
    File::open(&inside).and_then(|folder| nix::unistd::syncfs(&folder).map_err(Into::into)).map_err(failed)?;
    fs::rename(&new, &end).map_err(failed)?;
    Ok(end)
}

/// Asks with what is known about it, and then does it all.
pub fn fix(pc: &Pc, place: &Place, offer: &Offer) -> Fix {
    let stopper = Stopper::default();
    let (home, one, stop) = (place.clone(), offer.release.clone(), stopper.clone());
    let work = job(move |pc, emit| run(pc, &home, &one, emit, &stop));
    let title = tr!("Download {tag}", tag = offer.release.tag);
    Fix { record: "tool".into(), group: String::new(), stop: Some(stopper), ..Fix::own("steam-ge-proton", title, question(pc, place, offer), work) }
}

fn run(pc: &Pc, place: &Place, one: &Release, emit: &mut dyn Emit, stop: &Stopper) -> i32 {
    let mut load = Download::new(pc.steady());
    load.total = one.size;
    load.got(0, pc.steady());
    emit.line(&tr!("Downloading {file}", file = one.address));
    let (mut said, mut unpacks) = (0.0, false);
    let clear = if emit.draws() { "\r\x1b[K" } else { "" };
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
                draw(load.text(at));
            }
            Now::Checks => {
                emit.draw(clear);
                emit.line(&tr!("Checking the file"));
            }
            Now::Unpacks(size) => {
                if !std::mem::replace(&mut unpacks, true) {
                    emit.line(&tr!("Unpacking"));
                } else {
                    draw(tr!("{size} of {size2}", size = human(size), size2 = human(one.size)));
                }
            }
        }
    };
    let end = install(pc, place, one, &mut say, &|| stop.stopped());
    if unpacks {
        emit.draw(clear);
    }
    match end {
        Ok(folder) => {
            emit.line(&tr!("{tag} is in {folder}.", tag = one.tag, folder = shown(pc, &folder)));
            emit.line(&if library::open(pc, place) {
                tr!("Steam only sees it once it was closed and opened again. If you choose it for games here, that happens anyway.")
            } else {
                tr!("Tick games and press “Proton version…” to use it for them.")
            });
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

    use serde_json::json;

    use super::super::library::look as shelf;
    use super::super::samples::Packed::{File as Text, Folder, Hard, Link, Pipe};
    use super::super::samples::{GitHub, HOME, archive_of, furnish, good, sum};
    use super::*;
    use crate::pc::Each;

    const TAG: &str = "GE-Proton11-19";
    const ARCH: &str = std::env::consts::ARCH;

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
        fn place(&self) -> Place {
            library::places(&self.pc).remove(0)
        }
        fn run(&self, offer: &Offer) -> (i32, String) {
            let mut said = String::new();
            let fix = fix(&self.pc, &self.place(), offer);
            let end = (fix.job.unwrap())(&self.pc, &mut Each(|line: &str| said.push_str(&format!("{line}\n"))));
            (end.code, said)
        }
        fn folder(&self) -> PathBuf {
            self.pc.path(format!("{HOME}/{FOLDER}"))
        }
        fn names(&self) -> Vec<String> {
            let mut all: Vec<String> = fs::read_dir(self.folder()).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
            all.sort();
            all
        }
    }

    #[test]
    fn the_latest_one_is_put_in_place() {
        let b = bench();
        let stem = format!("{TAG}-{ARCH}");
        // the other processor's archive and a second one are there, too
        let files = [(format!("{TAG}-other"), vec![1, 2, 3]), (TAG.to_string(), vec![4, 5]), (stem.clone(), good(&stem, TAG))];
        b.web.publish(vec![b.web.release(TAG, "GE-Proton11-19 Released", &files)]);
        let offer = look(&b.pc).unwrap();
        assert_eq!((&offer.release.tag[..], offer.release.stem(), &offer.release.day[..]), (TAG, &stem[..], "2026-12-20"));
        assert_eq!(offer.release.among(&shelf(&b.pc, None, None).unwrap().tools), None);
        let asked = question(&b.pc, &b.place(), &offer);
        assert!(asked.contains("~/.local/share/Steam/compatibilitytools.d"), "{asked}");

        let (code, said) = b.run(&offer);
        assert_eq!(code, ended::DONE, "{said}");
        let there = b.folder().join(&stem);
        assert_eq!(there.join("proton").metadata().unwrap().mode() & 0o7777, 0o755); // no special rights
        assert_eq!(there.join("version").metadata().unwrap().mtime(), 1_700_000_000);
        assert_eq!(fs::read_link(there.join("files/share/default_pfx/dosdevices/z:")).unwrap(), Path::new("/"));
        assert_eq!(there.join("files/bin/wine64").metadata().unwrap().ino(), there.join("files/bin/wine").metadata().unwrap().ino());
        assert_eq!(b.names(), ["GE-Proton10-15", "GE-Proton10-9", &stem, "GE-Proton9-20"]); // nothing of ours is left
        let tools = shelf(&b.pc, None, None).unwrap().tools;
        assert_eq!((&tools[0].id[..], &tools[0].name[..], tools[0].major), (&stem[..], TAG, Some(11)));
        assert_eq!(offer.release.among(&tools), Some(&tools[0]));
        // a second time
        let (code, said) = b.run(&offer);
        assert_eq!(code, ended::FAILED);
        assert!(said.contains("is there already"), "{said}");
    }

    #[test]
    fn a_release_that_its_makers_warn_about() {
        let b = bench();
        let stem = |tag: &str| format!("{tag}-{ARCH}");
        let bad = b.web.release("GE-Proton11-18", "GE-Proton11-18 Released - bugged, do not use.", &[(stem("GE-Proton11-18"), good("x", TAG))]);
        let fine = b.web.release("GE-Proton11-17", "GE-Proton11-17 Released", &[(stem("GE-Proton11-17"), good("y", TAG))]);
        b.web.publish(vec![bad.clone(), fine]);
        let offer = look(&b.pc).unwrap();
        assert_eq!(offer.release.tag, "GE-Proton11-17");
        assert!(question(&b.pc, &b.place(), &offer).contains("GE-Proton11-18 is newer, but its makers write about it"));
        b.web.publish(vec![bad]);
        assert!(look(&b.pc).unwrap_err().contains("bugged, do not use"));
        b.web.publish(vec![]);
        assert!(look(&b.pc).unwrap_err().contains("no GE-Proton for this kind of processor"));
        b.web.says.lock().unwrap().insert("/releases".into(), b"<html>sign in".to_vec());
        assert!(look(&b.pc).unwrap_err().contains("couldn't be read"));
        b.web.says.lock().unwrap().clear();
        assert!(look(&b.pc).unwrap_err().contains("404"));
    }

    #[test]
    fn which_archive() {
        let asset = |name: &str| json!({"name": name, "size": 5, "browser_download_url": format!("https://x/{name}")});
        let release = |names: &[&str]| json!({"tag_name": "GE-1", "name": "", "published_at": "2026-12-20T10:00:00Z", "assets": names.iter().map(|n| asset(n)).collect::<Vec<_>>()});
        let of = |names: &[&str], processor: &str| archive(&release(names), "https://x/", processor).map(|one| (one.file, one.sums));
        let both = ["GE-1-aarch64.tar.gz", "GE-1-aarch64.sha512sum", "GE-1-x86_64.tar.gz", "GE-1-x86_64.sha512sum", "GE-1.tar.gz", "GE-1.sha512sum"];
        assert_eq!(of(&both, "x86_64"), Some(("GE-1-x86_64.tar.gz".into(), "https://x/GE-1-x86_64.sha512sum".into())));
        assert_eq!(of(&both, "aarch64").unwrap().0, "GE-1-aarch64.tar.gz");
        assert_eq!(of(&both[4..], "x86_64").unwrap().0, "GE-1.tar.gz");
        assert_eq!(of(&both[4..], "aarch64"), None);
        // without a checksum of its own, it isn't taken
        assert_eq!(of(&["GE-1-x86_64.tar.gz", "GE-1.sha512sum"], "x86_64"), None);
        assert_eq!(archive(&release(&both), "https://github.com/", "x86_64"), None); // from somewhere else
        let mut odd = release(&["../x-x86_64.tar.gz", "../x-x86_64.sha512sum"]);
        odd["tag_name"] = "../x".into();
        assert_eq!(archive(&odd, "https://x/", "x86_64"), None);
    }

    #[test]
    fn a_damaged_download() {
        let b = bench();
        let stem = format!("{TAG}-{ARCH}");
        b.web.publish(vec![b.web.release(TAG, "", &[(stem.clone(), good(&stem, TAG))])]);
        let offer = look(&b.pc).unwrap();
        let before = b.names();
        let archive = format!("/{TAG}/{stem}.tar.gz");
        let whole = b.web.says.lock().unwrap()[&archive].clone();
        let mut other = whole.clone();
        other[40] ^= 1;
        for (bytes, why) in [(other, "checksum isn't right"), (whole[..whole.len() - 1].to_vec(), "isn't complete"), (vec![], "isn't complete")] {
            b.web.says.lock().unwrap().insert(archive.clone(), bytes);
            let (code, said) = b.run(&offer);
            assert_eq!(code, ended::FAILED);
            assert!(said.contains(why), "{said}");
            assert_eq!(b.names(), before);
        }
        // the sum of another file
        b.web.says.lock().unwrap().insert(format!("/{TAG}/{stem}.sha512sum"), format!("{}  {TAG}.tar.gz\n", sum(&whole)).into_bytes());
        b.web.says.lock().unwrap().insert(archive, whole);
        assert!(b.run(&offer).1.contains("no checksum"));
        assert_eq!(b.names(), before);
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
            let archive = archive_of(&all);
            assert!(unpack(MultiGzDecoder::new(&archive[..]), &to).is_err(), "{what}");
            assert_eq!(fs::read_dir(&outside).unwrap().count(), 1, "{what}");
        }
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 12);
    }

    #[test]
    fn what_was_cut_off_goes() {
        let b = bench();
        // no process has the first number, and the second one is ours
        for name in [format!("{PART}999999999"), format!("{PART}{}", std::process::id()), format!("{PART}x")] {
            fs::create_dir_all(b.folder().join(name).join("new")).unwrap();
        }
        tidy(&b.folder());
        assert_eq!(b.names().iter().filter(|name| name.starts_with(PART)).count(), 2);
    }

    #[test]
    fn stopped_in_the_middle() {
        let b = bench();
        let stem = format!("{TAG}-{ARCH}");
        b.web.publish(vec![b.web.release(TAG, "", &[(stem.clone(), good(&stem, TAG))])]);
        let offer = look(&b.pc).unwrap();
        let before = b.names();
        for at in [Now::Checks, Now::Unpacks(0)] {
            let now = std::cell::Cell::new(false);
            let mut say = |one: Now| now.set(now.get() || std::mem::discriminant(&one) == std::mem::discriminant(&at));
            assert!(install(&b.pc, &b.place(), &offer.release, &mut say, &|| now.get()).is_err());
            assert_eq!(b.names(), before);
        }
        // not a version of Proton
        b.web.publish(vec![b.web.release(TAG, "", &[(stem.clone(), archive_of(&[("a/readme", Text("x", 0o644))]))])]);
        assert!(b.run(&look(&b.pc).unwrap()).1.contains("isn't a version of Proton"));
        assert_eq!(b.names(), before);
    }
}
