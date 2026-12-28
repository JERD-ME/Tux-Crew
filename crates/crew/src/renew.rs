// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Puts a newer release in the place of this app. The user is asked first. The file is only taken over when its size and its checksum are those of
//! the release and it runs, and the version before stays beside it until the new one was open once.

use std::fs::{self, File, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use nix::errno::Errno;
use nix::fcntl::{AT_FDCWD, RenameFlags, renameat2};
use nix::sys::signal::kill;
use nix::unistd::{AccessFlags, Pid, access};
use serde_json::{Value as Json, json};

use crate::download::{Download, Size, fetch};
use crate::files::{keep_whole, real_path, room};
use crate::pc::{Pc, Stopper};
use crate::step::{Fix, ended, job};
use crate::tasks::{self, ourselves};
use crate::text::{human, reason};
use crate::updates::{self, Question, hash_of};
use crate::{appimage, names, tr, web};

/// Seconds for a list of checksums.
const SHORT: u64 = 30;
/// No release was ever close to this.
const LARGEST: u64 = 1 << 30;

/// A newer release, and what is known about its file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// Its number, such as "1.2", and the day it was published.
    pub tag: String,
    pub day: String,
    pub size: u64,
    file: String,
    address: String,
    /// The SHA-256 that GitHub has for it.
    hash: Option<String>,
    /// Where the list of checksums is that belongs to the release.
    sums: Option<String>,
}

/// The file of this app, with every link followed. None: it doesn't run as an AppImage.
fn mine(pc: &Pc) -> Option<PathBuf> {
    pc.env_path("APPIMAGE").map(|path| real_path(&path)).filter(|path| path.is_file())
}

/// Why this app can't replace itself.
pub fn why_not(pc: &Pc) -> Option<String> {
    let Some(app) = mine(pc) else { return Some(tr!("This needs the app to run as the AppImage itself.")) };
    let folder = app.parent().unwrap_or(Path::new("/"));
    access(folder, AccessFlags::W_OK | AccessFlags::X_OK).is_err().then(|| {
        tr!(
            "The app is in {folder}, where you can't change files. Download the new version and put it there yourself.",
            folder = folder.display().to_string()
        )
    })
}

fn is_hash(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The file of a release that is for this kind of processor, which its name says. files: what the addresses of its files begin with.
fn offer(release: &Json, files: &str, processor: &str) -> Option<Release> {
    let word = |of: &Json, name: &str| Some(of.get(name)?.as_str()?.to_string());
    let assets = release.get("assets")?.as_array()?;
    let mine = format!("-{processor}.AppImage");
    let app = assets.iter().find(|file| word(file, "name").is_some_and(|name| name.ends_with(&mine)))?;
    let address = |file: &Json| word(file, "browser_download_url").filter(|address| address.starts_with(files));
    let hash = word(app, "digest").and_then(|digest| digest.strip_prefix("sha256:").map(str::to_lowercase)).filter(|hash| is_hash(hash));
    let sums = assets.iter().find(|file| word(file, "name").as_deref() == Some("SHA256SUMS")).and_then(address);
    let size = app.get("size")?.as_u64().filter(|size| (1..=LARGEST).contains(size))?;
    let day = word(release, "published_at")?.get(..10)?.to_string();
    Some(Release { tag: word(release, "tag_name")?, day, size, file: word(app, "name")?, address: address(app)?, hash, sums })
}

fn look_with(question: &Question, files: &str) -> Result<Release, String> {
    let newest = question.newest().map_err(|trouble| trouble.words())?;
    let answer = question.compare(&newest).ok_or_else(|| tr!("The answer couldn't be read. If this network has a sign-in page, sign in first."))?;
    if answer.page.is_none() {
        return Err(answer.text); // nothing newer
    }
    offer(&newest, files, std::env::consts::ARCH)
        .ok_or_else(|| tr!("This release has no file that the app could take over. Open the download page instead."))
}

/// Asks GitHub for a newer release. Otherwise it says why there is none.
pub fn look(pc: &Pc) -> Result<Release, String> {
    let files = format!("{}/releases/download/", names::PROJECT);
    look_with(&Question::new(pc), &if pc.made_up() { pc.env(updates::RELEASES).unwrap_or_default() } else { files })
}

/// What the user is asked.
fn question(pc: &Pc, release: &Release, built: Option<&str>) -> String {
    let place = mine(pc).unwrap_or_default();
    let mut yours = tr!("You have {mine}.", mine = names::VERSION);
    if let Some(day) = built {
        // several builds can have the same number, and then only the day tells them apart
        yours += " ";
        yours += &tr!("Yours was built {mine}.", mine = day);
    }
    [
        tr!("Version {tag} from {day}, {size}, from the project's page on GitHub.", tag = release.tag, day = release.day, size = human(release.size)) + " " + &yours,
        tr!("It replaces {path} once its checksum is right and it runs. The version you have now stays beside it until the new one was open once.", path = place.display().to_string()),
        tr!("The checksum comes from the same place as the file. It shows that nothing was damaged on the way, but not whether somebody else got into the project's page."),
    ]
    .join("\n")
}

/// The checksum that the list has for this file.
fn listed(sums: &str, file: &str) -> Option<String> {
    let of = |line: &str| {
        let (hash, name) = line.split_once(' ')?;
        (name.trim_start_matches([' ', '*']).trim_end() == file && is_hash(hash)).then(|| hash.to_lowercase())
    };
    sums.lines().find_map(of)
}

/// The checksum that the file must have. The two that there can be have to be the same.
fn wanted(pc: &Pc, release: &Release) -> Result<String, String> {
    let ask = |address: &String| -> Result<String, ureq::Error> {
        let agent = web::agent(pc, web::host_of(address), SHORT, |config| config.https_only(address.starts_with("https:")))?;
        agent.get(address).call()?.body_mut().with_config().limit(1 << 16).read_to_string()
    };
    let list = match release.sums.as_ref().map(ask) {
        Some(Ok(text)) => listed(&text, &release.file),
        Some(Err(e)) => return Err(tr!("The list of checksums couldn't be read: {error}", error = e.to_string())),
        None => None,
    };
    match (&release.hash, list) {
        (Some(one), Some(other)) if *one != other => Err(tr!("The two checksums of this release aren't the same, so something is wrong with it.")),
        (Some(hash), _) => Ok(hash.clone()),
        (None, Some(hash)) => Ok(hash),
        (None, None) => Err(tr!("This release has no checksum, so nobody could tell whether the file is right.")),
    }
}

/// A file beside the app that is gone again unless it is kept.
struct Part(Option<PathBuf>);
impl Drop for Part {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

/// Does it start? It only says its name.
fn runs(pc: &Pc, file: &Path) -> bool {
    let (code, out) = pc.run_for(30.0, [file.as_os_str(), "--version".as_ref()]);
    code == 0 && out.starts_with(&format!("{} ", names::NAME))
}

/// Puts the new file in the place of the app, which is there at each moment, also when the power fails. Says where the version before is.
fn exchange(app: &Path, new: &Path, before: &Path) -> io::Result<PathBuf> {
    if renameat2(AT_FDCWD, new, AT_FDCWD, app, RenameFlags::RENAME_EXCHANGE).is_ok() {
        // the new version is in place now, whatever its name does
        return Ok(if fs::rename(new, before).is_ok() { before } else { new }.into());
    }
    // where the file system can't do that
    let _ = fs::remove_file(before); // the one before this one, or nothing
    fs::hard_link(app, before).or_else(|_| fs::copy(app, before).map(|_| ()))?;
    fs::rename(new, app).inspect_err(|_| drop(fs::remove_file(before)))?;
    Ok(before.into())
}

/// What was replaced, until the new version was open once.
fn record(pc: &Pc) -> PathBuf {
    names::data(pc).join("renewed.json")
}

/// The version before this one, if it is still there as it was left.
fn before(pc: &Pc) -> Option<(PathBuf, Json)> {
    let row: Json = serde_json::from_slice(&fs::read(record(pc)).ok()?).ok()?;
    let path = PathBuf::from(row["before"].as_str()?);
    let about = path.symlink_metadata().ok().filter(|about| about.is_file())?;
    let same = row["size"].as_u64() == Some(about.len()) && row["file"].as_u64() == Some(about.ino());
    same.then_some((path, row))
}

/// Where the version before goes. Another file that is there stays.
fn place_beside(pc: &Pc, app: &Path) -> Option<PathBuf> {
    let known = before(pc).map(|(path, _)| path);
    (1..100).find_map(|n| {
        let mut name = app.file_name()?.to_owned();
        name.push(if n == 1 { ".previous".to_string() } else { format!(".previous{n}") });
        let path = app.with_file_name(name);
        (known.as_ref() == Some(&path) || path.symlink_metadata().is_err()).then_some(path)
    })
}

/// The version that was put in the place of the one that runs now, and starts the next time.
pub fn waiting(pc: &Pc) -> Option<String> {
    waiting_for(pc, names::built())
}

fn waiting_for(pc: &Pc, built: Option<&str>) -> Option<String> {
    let (_, row) = before(pc)?;
    let ours = row["built"].as_str() == built && mine(pc).is_some_and(|app| row["app"].as_str() == app.to_str());
    row["tag"].as_str().filter(|_| ours).map(String::from)
}

/// Starts that version. The window of this one has to be closed by then.
pub fn start(pc: &Pc, options: &[&str]) -> io::Result<()> {
    let app = mine(pc).ok_or(io::ErrorKind::NotFound)?;
    tasks::start(pc, &ourselves(&app, options))
}

/// What is going on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Now {
    /// So many bytes are there.
    Loads(u64),
    Checks,
}

/// Fetches the release and puts it in the place of this app. Returns where the version before is.
fn install(pc: &Pc, release: &Release, built: Option<&str>, say: &mut dyn FnMut(Now), stop: &dyn Fn() -> bool) -> Result<PathBuf, String> {
    if let Some(why) = why_not(pc) {
        return Err(why);
    }
    if waiting_for(pc, built).is_some() {
        return Err(tr!("A newer version is in place already. Open the app again first."));
    }
    let app = mine(pc).ok_or_else(|| tr!("This needs the app to run as the AppImage itself."))?;
    let (Some(folder), Some(name), Some(beside)) = (app.parent(), app.file_name(), place_beside(pc, &app)) else {
        return Err(tr!("There is no room for a second file beside the app."));
    };
    if room(folder).is_ok_and(|r| r.free < release.size + (16 << 20)) {
        return Err(tr!(
            "There isn't enough space in {folder}: {size} are needed.",
            folder = folder.display().to_string(),
            size = human(release.size)
        ));
    }
    let hash = wanted(pc, release)?;
    let mut hidden = std::ffi::OsString::from(".");
    hidden.push(name);
    hidden.push(format!(".{}.part", std::process::id()));
    let new = folder.join(hidden);
    let failed = |e: io::Error| tr!("The new version couldn't be put in place: {error}", error = reason(&e));
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new).map_err(failed)?;
    let mut part = Part(Some(new.clone()));
    fetch(pc, &release.address, Size::Exactly(release.size), &mut file, &mut |size| say(Now::Loads(size)), stop)?;
    file.sync_all().map_err(failed)?;
    drop(file);
    say(Now::Checks);
    // read again from the disk, so this also notices when the disk damaged it
    if hash_of(&new).map_err(failed)? != hash {
        return Err(tr!(
            "The checksum isn't right, so the file is damaged or isn't the one of this release. It was deleted, and nothing was replaced."
        ));
    }
    if !File::open(&new).is_ok_and(|file| appimage::is_appimage(&file)) {
        return Err(tr!("The file isn't an AppImage. It was deleted, and nothing was replaced."));
    }
    let old = app.metadata().map_err(failed)?;
    fs::set_permissions(&new, Permissions::from_mode(old.mode() & 0o777 | 0o500)).map_err(failed)?;
    if !runs(pc, &new) {
        return Err(tr!("The new version doesn't start on this PC. It was deleted, and nothing was replaced."));
    }
    if stop() {
        return Err(tr!("Stopped by you"));
    }
    let note = |before: &Path, file: u64| {
        let row = json!({"app": app.to_string_lossy(), "before": before.to_string_lossy(), "size": old.len(), "file": file, "built": built, "tag": release.tag});
        keep_whole(&record(pc), row.to_string())
    };
    note(&beside, old.ino()).map_err(failed)?;
    let place = exchange(&app, &new, &beside).map_err(failed)?;
    part.0 = None;
    let file = place.symlink_metadata().map_or(old.ino(), |about| about.ino());
    if place != beside || file != old.ino() {
        let _ = note(&place, file);
    }
    if let Ok(folder) = File::open(folder) {
        let _ = folder.sync_all();
    }
    Ok(place)
}

/// Asks with what is known about the release, and then does it all.
pub fn fix(pc: &Pc, release: &Release) -> Fix {
    let stopper = Stopper::default();
    let (one, stop) = (release.clone(), stopper.clone());
    let work = job(move |pc, emit| {
        let mut load = Download::new(pc.steady());
        load.total = one.size;
        load.got(0, pc.steady());
        let mut said = 0.0;
        emit.line(&tr!("Downloading {file}", file = one.file));
        let mut say = |now: Now| {
            let at = pc.steady();
            let clear = if emit.draws() { "\r\x1b[K" } else { "" };
            match now {
                Now::Loads(size) => {
                    load.got(size, at);
                    if emit.draws() && at > said + 0.25 {
                        said = at;
                        emit.draw(&format!("{clear}{}", load.text(at)));
                    }
                }
                Now::Checks => {
                    if emit.draws() {
                        emit.draw(clear);
                    }
                    emit.line(&tr!("Checking the file"));
                }
            }
        };
        match install(pc, &one, names::built(), &mut say, &|| stop.stopped()) {
            Ok(beside) => {
                emit.line(&tr!("Version {tag} is in place.", tag = one.tag));
                emit.line(&tr!("The version before is {path}. It goes away once the new one was open.", path = beside.display().to_string()));
                ended::DONE
            }
            Err(_) if stop.stopped() => ended::STOPPED,
            Err(why) => {
                emit.line(&why);
                ended::FAILED
            }
        }
    });
    let title = tr!("Update Tux Crew to {tag}", tag = release.tag);
    Fix { stop: Some(stopper), ..Fix::own("renew", title, question(pc, release, names::built()), work) }
}

/// The window of this version was open, and the user closed it. So the version before isn't needed any more.
pub fn worked(pc: &Pc) {
    worked_as(pc, names::built());
}

fn worked_as(pc: &Pc, built: Option<&str>) {
    let Some((path, row)) = before(pc) else { return };
    let is_new = row["built"].as_str() != built && mine(pc).is_some_and(|app| row["app"].as_str() == app.to_str());
    if is_new && fs::remove_file(path).is_ok() {
        let _ = fs::remove_file(record(pc));
    }
}

/// Removes what a download left that was cut off, for instance because the PC went off.
pub fn tidy(pc: &Pc) {
    let Some(app) = mine(pc) else { return };
    let (Some(folder), Some(name)) = (app.parent(), app.file_name().and_then(|name| name.to_str())) else { return };
    for file in fs::read_dir(folder).into_iter().flatten().flatten() {
        let part = file.file_name();
        let number = part.to_str().and_then(|part| part.strip_prefix(&format!(".{name}."))?.strip_suffix(".part"));
        let ended = |n: i32| n > 0 && kill(Pid::from_raw(n), None) == Err(Errno::ESRCH);
        if number.and_then(|n| n.parse().ok()).is_some_and(ended) && file.file_type().is_ok_and(|kind| kind.is_file()) {
            let _ = fs::remove_file(file.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    use sha2::{Digest, Sha256};

    use super::*;

    const FILE: &str = if cfg!(target_arch = "aarch64") { "Tux_Crew-aarch64.AppImage" } else { "Tux_Crew-x86_64.AppImage" };
    const OLD: Option<&str> = Some("2026-05-01 10:00 UTC");
    const NEW: Option<&str> = Some("2099-06-01 09:00 UTC");

    /// The smallest thing that looks like the app from the outside.
    fn made(code: &str) -> Vec<u8> {
        let mut all = vec![0; 5000];
        all[..5].copy_from_slice(b"\x7fELF\x02");
        all[8..11].copy_from_slice(&appimage::SIGN);
        all[40..48].copy_from_slice(&4872_u64.to_le_bytes());
        all[58..60].copy_from_slice(&64_u16.to_le_bytes());
        all[60..62].copy_from_slice(&2_u16.to_le_bytes());
        all.extend(b"hsqs");
        all.extend(code.as_bytes());
        all
    }

    fn hash(of: &[u8]) -> String {
        Sha256::digest(of).iter().map(|b| format!("{b:02x}")).collect()
    }

    type Answers = Arc<Mutex<HashMap<String, Vec<u8>>>>;

    /// A made-up GitHub on this PC, and an app in a folder. Nothing goes online.
    struct Bench {
        pc: Pc,
        app: PathBuf,
        base: String,
        says: Answers,
        release: Json,
        _folder: tempfile::TempDir,
    }

    fn bench() -> Bench {
        let folder = tempfile::tempdir().unwrap();
        let app = folder.path().join("home/alex/Apps/Tux Crew.AppImage");
        fs::create_dir_all(app.parent().unwrap()).unwrap();
        fs::write(&app, made("old")).unwrap();
        fs::set_permissions(&app, Permissions::from_mode(0o755)).unwrap();
        let says = Answers::default();
        let (door, own) = (TcpListener::bind("127.0.0.1:0").unwrap(), says.clone());
        let base = format!("http://127.0.0.1:{}", door.local_addr().unwrap().port());
        std::thread::spawn(move || {
            for link in door.incoming() {
                let (mut link, mut asked, mut piece) = (link.unwrap(), Vec::new(), [0; 4096]);
                while !asked.ends_with(b"\r\n\r\n") {
                    match link.read(&mut piece) {
                        Ok(n @ 1..) => asked.extend(&piece[..n]),
                        _ => break,
                    }
                }
                let asked = String::from_utf8_lossy(&asked).into_owned();
                let path = asked.split(' ').nth(1).unwrap_or_default().to_string();
                let (status, body) = own.lock().unwrap().get(&path).map_or((404, vec![]), |body| (200, body.clone()));
                let head = format!("HTTP/1.1 {status} Made up\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = link.write_all(&[head.as_bytes(), &body].concat());
            }
        });
        let pc = Pc::pretend(folder.path()).with_env("APPIMAGE", &app).answers(|command| match command {
            [file, "--version"] => {
                assert!(fs::metadata(file).unwrap().mode() & 0o100 != 0);
                let works = !fs::read(file).unwrap().ends_with(b"broken");
                Some(if works { (0, "Tux Crew 9.0".into()) } else { (127, String::new()) })
            }
            _ => None,
        });
        let mut b = Bench { pc, app, base, says, release: Json::Null, _folder: folder };
        b.publish(&made("new"));
        b
    }

    impl Bench {
        fn say(&self, path: &str, body: impl Into<Vec<u8>>) {
            self.says.lock().unwrap().insert(path.into(), body.into());
        }

        /// A release whose checksums are right.
        fn publish(&mut self, app: &[u8]) {
            self.say("/files/9.0/app", app);
            self.say("/files/9.0/sums", format!("{}  other\n{}  {FILE}\n", hash(b"x"), hash(app)));
            let address = |name: &str| format!("{}/files/9.0/{name}", self.base);
            self.release = json!({
                "tag_name": "9.0", "published_at": "2099-06-01T10:00:00Z", "html_url": "https://github.com/JERD-ME/Tux-Crew/releases/tag/9.0",
                "assets": [
                    {"name": "SHA256SUMS", "size": 100, "browser_download_url": address("sums")},
                    {"name": FILE, "size": app.len(), "digest": format!("sha256:{}", hash(app)), "browser_download_url": address("app")},
                ],
            });
        }

        fn look(&self) -> Result<Release, String> {
            self.say("/latest", json!([self.release]).to_string());
            let question = Question { pc: &self.pc, address: format!("{}/latest", self.base), built: OLD, pre: true };
            look_with(&question, &format!("{}/files/", self.base))
        }

        fn install(&self) -> Result<PathBuf, String> {
            install(&self.pc, &self.look()?, OLD, &mut |_| {}, &|| false)
        }

        /// The names in the folder of the app.
        fn there(&self) -> Vec<String> {
            let mut all: Vec<String> =
                fs::read_dir(self.app.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            all.sort();
            all
        }

        /// It didn't work, and all is as before.
        fn fails(&self, why: &str) {
            let said = self.install().unwrap_err();
            assert!(said.contains(why), "{said}");
            assert_eq!((self.there(), fs::read(&self.app).unwrap()), (vec!["Tux Crew.AppImage".to_string()], made("old")));
        }
    }

    #[test]
    fn the_new_one_takes_the_place_of_the_old_one() {
        let b = bench();
        let release = b.look().unwrap();
        assert_eq!((release.tag.as_str(), release.day.as_str(), release.size), ("9.0", "2099-06-01", made("new").len() as u64));
        let asked = question(&b.pc, &release, OLD);
        assert!(asked.contains(&b.app.display().to_string()) && asked.contains(&format!("You have {}. Yours was built ", names::VERSION)), "{asked}");
        let mut said = vec![];
        let old = install(&b.pc, &release, OLD, &mut |now| said.push(now), &|| false).unwrap();
        assert_eq!((fs::read(&b.app).unwrap(), fs::read(&old).unwrap()), (made("new"), made("old")));
        assert_eq!(b.there(), ["Tux Crew.AppImage", "Tux Crew.AppImage.previous"]);
        assert_eq!(fs::metadata(&b.app).unwrap().mode() & 0o777, 0o755);
        assert_eq!((said.first().copied(), said.last().copied()), (Some(Now::Loads(release.size)), Some(Now::Checks)));
        // the old one is still open, and closing it deletes nothing
        assert_eq!((waiting_for(&b.pc, OLD).as_deref(), waiting_for(&b.pc, NEW)), (Some("9.0"), None));
        assert!(install(&b.pc, &release, OLD, &mut |_| {}, &|| false).unwrap_err().contains("in place already"));
        worked_as(&b.pc, OLD);
        assert_eq!(b.there().len(), 2);
        // neither does the old one when somebody opens it at its new place
        worked_as(&b.pc.clone().with_env("APPIMAGE", &old), NEW);
        assert_eq!(b.there().len(), 2);
        worked_as(&b.pc, NEW);
        assert_eq!(b.there(), ["Tux Crew.AppImage"]);
        assert!(!record(&b.pc).exists());
    }

    #[test]
    fn twice_in_a_row_and_a_file_of_the_user() {
        let mut b = bench();
        fs::write(b.app.with_file_name("Tux Crew.AppImage.previous"), "mine").unwrap();
        b.install().unwrap();
        b.publish(&made("newer"));
        install(&b.pc, &b.look().unwrap(), NEW, &mut |_| {}, &|| false).unwrap();
        assert_eq!(b.there(), ["Tux Crew.AppImage", "Tux Crew.AppImage.previous", "Tux Crew.AppImage.previous2"]);
        let read = |name: &str| fs::read(b.app.with_file_name(name)).unwrap();
        assert_eq!((read("Tux Crew.AppImage.previous"), read("Tux Crew.AppImage.previous2")), (b"mine".to_vec(), made("new")));
        // what the user puts there meanwhile stays
        fs::remove_file(b.app.with_file_name("Tux Crew.AppImage.previous2")).unwrap();
        fs::write(b.app.with_file_name("Tux Crew.AppImage.previous2"), "mine too").unwrap();
        worked_as(&b.pc, Some("later"));
        assert_eq!(b.there().len(), 3);
    }

    #[test]
    fn what_was_cut_off_goes_away() {
        let b = bench();
        let beside = |name: String| fs::write(b.app.with_file_name(name), "x").unwrap();
        let mut gone = std::process::Command::new("true").spawn().unwrap();
        gone.wait().unwrap();
        beside(format!(".Tux Crew.AppImage.{}.part", gone.id()));
        beside(format!(".Tux Crew.AppImage.{}.part", std::process::id()));
        beside(".Tux Crew.AppImage.mine.part".into());
        beside(".other.AppImage.99.part".into());
        tidy(&b.pc);
        assert_eq!(b.there().len(), 4);
        assert!(!b.there().contains(&format!(".Tux Crew.AppImage.{}.part", gone.id())));
    }

    #[test]
    fn nothing_wrong_gets_in() {
        let mut b = bench();
        b.say("/files/9.0/app", made("bad"));
        b.fails("The checksum isn't right");
        b.say("/files/9.0/app", &made("new")[..4000]);
        b.fails("isn't complete");
        b.say("/files/9.0/app", [made("new"), vec![0; 100_000]].concat());
        b.fails("isn't complete");
        b.publish(b"#!/bin/sh");
        b.fails("isn't an AppImage");
        b.publish(&made("broken"));
        b.fails("doesn't start on this PC");
        b.publish(&made("new"));
        b.say("/files/9.0/sums", format!("{} *{FILE}\n", hash(b"x")));
        b.fails("aren't the same");
        b.says.lock().unwrap().remove("/files/9.0/sums");
        b.fails("The list of checksums couldn't be read");
        b.publish(&made("new"));
        b.release["assets"][1].as_object_mut().unwrap().remove("digest");
        b.say("/files/9.0/sums", "nothing");
        b.fails("has no checksum");
        b.publish(&made("new"));
        b.release["assets"][1]["browser_download_url"] = json!("https://example.org/app");
        b.fails("has no file that the app could take over");
        b.publish(&made("new"));
        b.says.lock().unwrap().remove("/files/9.0/app");
        b.fails("The download failed");
        b.publish(&made("new"));
        b.release["published_at"] = json!("2026-01-01T10:00:00Z");
        b.fails("Your build is newer than the newest release");
    }

    /// Each release has a file for Intel and AMD, and another one for ARM.
    #[test]
    fn only_the_file_for_this_processor() {
        let file = |name: &str| json!({"name": name, "size": 5000, "browser_download_url": format!("https://x/{name}")});
        let release = |names: &[&str]| {
            let files: Vec<Json> = names.iter().map(|name| file(name)).collect();
            json!({"tag_name": "9.0", "published_at": "2099-06-01T10:00:00Z", "assets": files})
        };
        let got = |names: &[&str], processor: &str| offer(&release(names), "https://x/", processor).map(|r| r.file);
        let (intel, arm) = ("Tux_Crew-x86_64.AppImage", "Tux_Crew-aarch64.AppImage");
        for both in [[intel, arm, "SHA256SUMS"], [arm, "SHA256SUMS", intel]] {
            assert_eq!((got(&both, "x86_64").as_deref(), got(&both, "aarch64").as_deref()), (Some(intel), Some(arm)));
        }
        assert_eq!((got(&[intel], "aarch64"), got(&[arm], "x86_64"), got(&[], "x86_64")), (None, None, None));
    }

    #[test]
    fn one_checksum_is_enough() {
        let mut b = bench();
        b.release["assets"][1].as_object_mut().unwrap().remove("digest");
        b.install().unwrap();
        let mut b = bench();
        b.release["assets"].as_array_mut().unwrap().remove(0);
        b.install().unwrap();
        assert_eq!(fs::read(&b.app).unwrap(), made("new"));
    }

    #[test]
    fn it_can_be_stopped_and_needs_an_app_to_replace() {
        let b = bench();
        assert_eq!(install(&b.pc, &b.look().unwrap(), OLD, &mut |_| {}, &|| true), Err("Stopped by you".into()));
        assert_eq!(b.there(), ["Tux Crew.AppImage"]);
        assert_eq!(why_not(&b.pc), None);
        assert!(why_not(&b.pc.clone().with_env("APPIMAGE", "")).is_some());
        if !nix::unistd::geteuid().is_root() {
            fs::set_permissions(b.app.parent().unwrap(), Permissions::from_mode(0o555)).unwrap();
            assert!(why_not(&b.pc).unwrap().contains("where you can't change files"));
        }
        // through a link, the real file is replaced
        let link = b.pc.home.join("app");
        std::os::unix::fs::symlink(&b.app, &link).unwrap();
        fs::set_permissions(b.app.parent().unwrap(), Permissions::from_mode(0o755)).unwrap();
        install(&b.pc.clone().with_env("APPIMAGE", &link), &b.look().unwrap(), OLD, &mut |_| {}, &|| false).unwrap();
        assert!(link.is_symlink() && fs::read(&b.app).unwrap() == made("new"));
    }
}
