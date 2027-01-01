// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Folders and files that belong to root alone, such as those of a schedule. Nothing in here is believed before it is checked: whoever could write to
//! one of them could tell root what to do. Works on folders that are open, and never goes through a link.

use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crew_base::pc::Pc;
use nix::fcntl::{AT_FDCWD, AtFlags, OFlag, openat, renameat};
use nix::sys::stat::{FileStat, Mode, SFlag, fchmod, fstat, fstatat, mkdirat};
use nix::unistd::{Gid, Uid, UnlinkatFlags, fchown, geteuid, linkat, unlinkat};

const FOLDER: OFlag = OFlag::O_RDONLY.union(OFlag::O_DIRECTORY).union(OFlag::O_NOFOLLOW).union(OFlag::O_CLOEXEC);
const FILE: OFlag = OFlag::O_RDONLY.union(OFlag::O_NOFOLLOW).union(OFlag::O_NONBLOCK).union(OFlag::O_CLOEXEC);

/// The longest text that is read. The never-touch list is the only one that can be long.
const LONGEST: u64 = 8 << 20;

pub struct Own {
    fd: OwnedFd,
    pub path: PathBuf,
    /// See `of_service`.
    service: bool,
}

/// People have numbers from here on, and services of the system those below.
const PEOPLE: u32 = 1000;

/// Can only root change it? service: or the account of a service.
fn is_ours(about: &FileStat, service: bool) -> io::Result<()> {
    let fine = (about.st_uid == geteuid().as_raw() || service && about.st_uid < PEOPLE) && about.st_mode & 0o022 == 0;
    if fine { Ok(()) } else { Err(io::ErrorKind::PermissionDenied.into()) }
}

impl Own {
    fn at(from: impl AsFd, path: &Path, shown: PathBuf, service: bool) -> io::Result<Own> {
        let fd = openat(from, path, FOLDER, Mode::empty())?;
        is_ours(&fstat(&fd)?, service)?;
        Ok(Own { fd, path: shown, service })
    }

    /// The settings of a service, which can belong to its account instead of root. Only for what tells that service what to do, and nothing to root.
    pub fn of_service(pc: &Pc, path: impl AsRef<Path>) -> io::Result<Own> {
        Own::at(AT_FDCWD, &pc.path(&path), path.as_ref().into(), true)
    }

    /// Fails for a link, and for a folder that isn't root's alone.
    pub fn open(pc: &Pc, path: impl AsRef<Path>) -> io::Result<Own> {
        Own::at(AT_FDCWD, &pc.path(&path), path.as_ref().into(), false)
    }

    fn made_at(from: impl AsFd, path: &Path, shown: PathBuf) -> io::Result<Own> {
        match mkdirat(&from, path, Mode::from_bits_truncate(0o755)) {
            Ok(()) | Err(nix::Error::EEXIST) => {}
            Err(e) => return Err(e.into()),
        }
        let folder = Own::at(from, path, shown, false)?;
        fchmod(&folder.fd, Mode::from_bits_truncate(0o755))?;
        Ok(folder)
    }

    /// The same, and makes the folder if it isn't there. Everybody can look into it.
    pub fn made(pc: &Pc, path: impl AsRef<Path>) -> io::Result<Own> {
        Own::made_at(AT_FDCWD, &pc.path(&path), path.as_ref().into())
    }

    /// One of the system's own folders. It is only made if it isn't there, and stays as open or closed as it is.
    pub fn found(pc: &Pc, path: impl AsRef<Path>) -> io::Result<Own> {
        match Own::open(pc, &path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Own::made(pc, path),
            found => found,
        }
    }

    /// The same for one in it.
    pub fn found_folder(&self, name: &str) -> io::Result<Own> {
        match self.folder(name) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => self.made_folder(name),
            found => found,
        }
    }

    pub fn folder(&self, name: &str) -> io::Result<Own> {
        Own::at(&self.fd, Path::new(name), self.path.join(name), self.service)
    }

    pub fn made_folder(&self, name: &str) -> io::Result<Own> {
        Own::made_at(&self.fd, Path::new(name), self.path.join(name))
    }

    fn look(&self, name: &str) -> io::Result<FileStat> {
        Ok(fstatat(&self.fd, name, AtFlags::AT_SYMLINK_NOFOLLOW)?)
    }

    /// Is there anything of that name, whatever it is?
    pub fn has(&self, name: &str) -> bool {
        self.look(name).is_ok()
    }

    /// Is there nothing in this folder, whoever has it? Fails for a link, and for anything else that is no folder.
    pub fn is_empty(&self, name: &str) -> io::Result<bool> {
        let mut folder = nix::dir::Dir::openat(&self.fd, name, FOLDER, Mode::empty())?;
        for one in folder.iter() {
            if ![&b"."[..], b".."].contains(&one?.file_name().to_bytes()) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn is_file(&self, name: &str) -> bool {
        self.look(name).is_ok_and(|about| about.st_mode & SFlag::S_IFMT.bits() == SFlag::S_IFREG.bits())
    }

    /// The text of a file that only root can have written.
    pub fn read(&self, name: &str) -> io::Result<String> {
        String::from_utf8(self.bytes(name)?).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.utf8_error()))
    }

    /// The same, but it doesn't have to be text.
    pub fn bytes(&self, name: &str) -> io::Result<Vec<u8>> {
        self.up_to(LONGEST, name)
    }

    /// The same, for a file that can be longer than others.
    pub fn up_to(&self, most: u64, name: &str) -> io::Result<Vec<u8>> {
        let file = std::fs::File::from(openat(&self.fd, name, FILE, Mode::empty())?);
        let about = fstat(&file)?;
        is_ours(&about, self.service)?;
        if about.st_mode & SFlag::S_IFMT.bits() != SFlag::S_IFREG.bits() || about.st_size as u64 > most {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = vec![];
        file.take(most).read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    /// Writes a new file next to the others, and gives its name. It is nothing yet: see `settle`. owner: gives it to this user.
    pub fn part(&self, mode: u32, owner: Option<u32>, from: &mut dyn Read) -> io::Result<String> {
        self.part_of(mode, (owner, None), from)
    }

    fn part_of(&self, mode: u32, (user, group): (Option<u32>, Option<u32>), from: &mut dyn Read) -> io::Result<String> {
        let name = format!(".{}.part", std::process::id());
        let _ = self.remove(&name); // from a run that was cut off
        let flags = OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        let done = openat(&self.fd, &name[..], flags, Mode::from_bits_truncate(0o600)).map_err(io::Error::from).and_then(|fd| {
            let mut file = std::fs::File::from(fd);
            io::copy(from, &mut file)?;
            file.flush()?;
            if user.is_some() || group.is_some() {
                fchown(&file, user.map(Uid::from_raw), group.map(Gid::from_raw))?;
            }
            fchmod(&file, Mode::from_bits_truncate(mode))?;
            file.sync_all() // or a power failure could leave an empty file under the right name
        });
        if done.is_err() {
            let _ = self.remove(&name);
        }
        done.map(|()| name)
    }

    /// Gives a new file its name, in this folder or another one. What had that name before is gone in the same moment.
    pub fn settle(&self, part: &str, folder: &Own, name: &str) -> io::Result<()> {
        let done = renameat(&self.fd, part, &folder.fd, name);
        if done.is_err() {
            let _ = self.remove(part);
        }
        Ok(done?)
    }

    /// Writes a file in one go, so that nobody ever sees half of it.
    pub fn put(&self, name: &str, mode: u32, text: impl AsRef<[u8]>) -> io::Result<()> {
        let part = self.part(mode, None, &mut text.as_ref())?;
        self.settle(&part, self, name)
    }

    /// The same for a file that is there: it stays as open or closed as it is, and with the same owner. Fails for a link, which is open to everybody.
    pub fn replace(&self, name: &str, text: impl AsRef<[u8]>) -> io::Result<()> {
        let old = self.look(name)?;
        if old.st_mode & SFlag::S_IFMT.bits() != SFlag::S_IFREG.bits() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let part = self.part_of(old.st_mode & 0o777, (Some(old.st_uid), Some(old.st_gid)), &mut text.as_ref())?;
        self.settle(&part, self, name)
    }

    /// Writes the same bytes into the file once more, for programs that only see a change when the file itself is written.
    pub fn again(&self, name: &str) -> io::Result<()> {
        let bytes = self.bytes(name)?;
        let flags = OFlag::O_WRONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
        std::fs::File::from(openat(&self.fd, name, flags, Mode::empty())?).write_all(&bytes)
    }

    /// Gives a file of this folder a second name in another one. Neither opens it nor follows it.
    pub fn link(&self, name: &str, other: &Own) -> io::Result<()> {
        match linkat(&self.fd, name, &other.fd, name, AtFlags::empty()) {
            Ok(()) | Err(nix::Error::EEXIST) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// Gives a file of this folder another name. What had that name before is gone in the same moment.
    pub fn rename(&self, name: &str, new: &str) -> io::Result<()> {
        Ok(renameat(&self.fd, name, &self.fd, new)?)
    }

    /// Deletes a file or a link.
    pub fn remove(&self, name: &str) -> io::Result<()> {
        Ok(unlinkat(&self.fd, name, UnlinkatFlags::NoRemoveDir)?)
    }

    /// The names of what is in it, sorted, as far as they are text.
    pub fn names(&self) -> Vec<String> {
        let Ok(mut folder) = nix::dir::Dir::openat(&self.fd, ".", FOLDER, Mode::empty()) else { return vec![] };
        let mut names: Vec<String> = folder.iter().flatten().filter_map(|e| e.file_name().to_str().ok().map(str::to_string)).collect();
        names.retain(|name| name != "." && name != "..");
        names.sort_unstable();
        names
    }
}

/// Opens what is at a place below a folder. Fails for a link anywhere on the way: it could lead out of the folder. `InvalidInput`: it is no file.
pub fn reach(top: &Path, way: &Path, folder: bool) -> io::Result<OwnedFd> {
    let mut at = nix::fcntl::open(top, FOLDER, Mode::empty())?;
    let names: Vec<_> = way.as_os_str().as_bytes().split(|b| *b == b'/').filter(|name| !name.is_empty() && *name != b".").collect();
    if names.contains(&&b".."[..]) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    for (n, name) in names.iter().enumerate() {
        let name = std::ffi::OsStr::from_bytes(name);
        if n + 1 == names.len() && !folder {
            let about = fstatat(&at, name, AtFlags::AT_SYMLINK_NOFOLLOW)?;
            match SFlag::from_bits_truncate(about.st_mode & SFlag::S_IFMT.bits()) {
                SFlag::S_IFREG => {}
                SFlag::S_IFLNK => return Err(nix::Error::ELOOP.into()),
                _ => return Err(io::ErrorKind::InvalidInput.into()), // opening a device can already do something
            }
            at = openat(&at, name, FILE, Mode::empty())?;
        } else {
            at = openat(&at, name, FOLDER, Mode::empty())?;
        }
    }
    Ok(at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    fn mode(path: &Path) -> u32 {
        path.symlink_metadata().unwrap().mode() & 0o7777
    }
    fn set(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn a_replaced_file_stays_as_closed_as_it_was() {
        let b = Bench::new();
        let file = b.pc.put("/etc/x/one", "old");
        set(&file, 0o640);
        let folder = Own::open(&b.pc, "/etc/x").unwrap();
        folder.replace("one", "new").unwrap();
        assert_eq!((folder.read("one").unwrap().as_str(), mode(&file), folder.names()), ("new", 0o640, vec!["one".to_string()]));
        assert!(folder.replace("two", "new").is_err() && !folder.has("two"));
        // a link would hand its own rights on, and everybody has those
        b.link("/etc/x/three", "one");
        assert!(folder.replace("three", "new").is_err() && !folder.is_file("three") && folder.names() == ["one", "three"]);
    }

    #[test]
    fn the_folder_of_a_service() {
        let b = Bench::new();
        let file = b.pc.put("/etc/x/one", "text");
        let there = |pc: &Pc| Own::of_service(pc, "/etc/x").and_then(|folder| folder.read("one")).is_ok();
        assert!(there(&b.pc));
        set(&file, 0o666);
        assert!(!there(&b.pc));
        // only root can give files away
        if geteuid().is_root() {
            for (uid, fine) in [(996, true), (1000, false)] {
                set(&file, 0o600);
                for path in [&file, &b.pc.path("/etc/x")] {
                    std::os::unix::fs::chown(path, Some(uid), None).unwrap();
                }
                assert_eq!((there(&b.pc), Own::open(&b.pc, "/etc/x").is_ok()), (fine, false));
                if fine {
                    Own::of_service(&b.pc, "/etc/x").unwrap().replace("one", "new").unwrap();
                    let about = file.metadata().unwrap();
                    assert_eq!((about.uid(), about.mode() & 0o777), (996, 0o600));
                }
            }
        }
    }

    #[test]
    fn folders_of_the_system_stay_as_closed_as_they_are() {
        let b = Bench::new();
        let (apt, keys) = (b.pc.path("/etc/apt"), b.pc.path("/etc/apt/keyrings"));
        std::fs::create_dir_all(&apt).unwrap();
        set(&apt, 0o700);
        Own::found(&b.pc, "/etc/apt").unwrap().found_folder("keyrings").unwrap();
        assert_eq!((mode(&apt), mode(&keys)), (0o700, 0o755));
        set(&keys, 0o711);
        Own::found(&b.pc, "/etc/apt").unwrap().found_folder("keyrings").unwrap();
        assert_eq!((mode(&apt), mode(&keys)), (0o700, 0o711));
        Own::found(&b.pc, "/etc/new").unwrap();
        assert_eq!(mode(&b.pc.path("/etc/new")), 0o755);
    }

    #[test]
    fn a_file_is_written_whole() {
        let b = Bench::new();
        let own = Own::made(&b.pc, "/run/own").unwrap();
        own.put("plan", 0o644, "one\n").unwrap();
        own.put("plan", 0o600, "two\n").unwrap();
        assert_eq!((own.read("plan").unwrap(), mode(&b.pc.path("/run/own/plan"))), ("two\n".into(), 0o600));
        std::fs::create_dir(b.pc.path("/run/own/folder")).unwrap();
        assert!(own.put("folder", 0o644, "x").is_err());
        assert_eq!(own.names(), ["folder", "plan"]); // nothing half is left
        b.link("/run/own/link", b.pc.put("/precious", "x"));
        own.put("link", 0o644, "new").unwrap(); // takes the place of the link
        assert_eq!((b.pc.word("/precious"), b.pc.word("/run/own/link")), ("x".into(), "new".into()));
    }

    #[test]
    fn what_others_can_write_to_is_not_believed() {
        let b = Bench::new();
        let own = Own::made(&b.pc, "/run/own").unwrap();
        own.put("plan", 0o644, "x").unwrap();
        for wrong in [0o664, 0o646, 0o666] {
            set(&b.pc.path("/run/own/plan"), wrong);
            assert!(own.read("plan").is_err(), "{wrong:o}");
        }
        for wrong in [0o775, 0o757] {
            set(&b.pc.path("/run/own"), wrong);
            assert!(Own::open(&b.pc, "/run/own").is_err() && Own::made(&b.pc, "/run/own").is_err(), "{wrong:o}");
        }
        set(&b.pc.path("/run/own"), 0o755);
        b.link("/run/link", b.pc.path("/run/own"));
        b.link("/run/own/file", "plan");
        nix::unistd::mkfifo(&b.pc.path("/run/own/pipe"), Mode::S_IRWXU).unwrap();
        assert!(Own::open(&b.pc, "/run/link").is_err() && Own::made(&b.pc, "/run/link").is_err());
        assert!(own.read("file").is_err() && own.read("pipe").is_err() && own.read("no").is_err());
        assert!(own.has("file") && !own.is_file("file") && own.is_file("plan"));
        if geteuid().is_root() {
            std::os::unix::fs::chown(b.pc.path("/run/own/plan"), Some(1000), None).unwrap();
            set(&b.pc.path("/run/own/plan"), 0o644);
            assert!(own.read("plan").is_err());
        }
    }

    #[test]
    fn a_way_without_links() {
        let b = Bench::new();
        b.pc.put("/top/a b/file", "x");
        b.pc.put("/secret", "x");
        b.link("/top/out", b.pc.path("/"));
        b.link("/top/a b/link", b.pc.path("/secret"));
        let top = b.pc.path("/top");
        let goes = |way: &str, folder| reach(&top, Path::new(way), folder).is_ok();
        assert!(goes("/", true) && goes("/a b", true) && goes("//./a b/", true) && goes("/a b/file", false));
        for (way, folder) in [("/a b", false), ("/a b/file", true), ("/out", true), ("/out/secret", false), ("/a b/link", false), ("/no", true)] {
            assert!(!goes(way, folder), "{way}");
        }
        assert!(!goes("/..", true) && !goes("/a b/../../secret", false));
    }
}
