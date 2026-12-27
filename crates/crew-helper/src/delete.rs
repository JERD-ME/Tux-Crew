// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Deleting files. Works on folders that are open instead of on paths: a program that swaps a folder for a link while this runs can't lead it
//! somewhere else. It never goes through a link, onto another disk or into something that is mounted.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crew_base::ended;
use crew_base::pc::Pc;
use nix::errno::Errno;
use nix::fcntl::{AtFlags, OFlag, openat};
use nix::sys::stat::{FileStat, Mode, fstat, fstatat};
use nix::unistd::{UnlinkatFlags, unlinkat};

use crate::helper::{Helper, Step};
use crate::out::name_of;

const FOLDER: OFlag = OFlag::O_RDONLY.union(OFlag::O_DIRECTORY).union(OFlag::O_NOFOLLOW).union(OFlag::O_CLOEXEC);

/// Folders in folders. Every one of them is an open file here.
const DEEPEST: usize = 200;

pub const DAY: i64 = 86400;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    File,
    Link,
    Folder,
    /// A socket or a pipe. There is a program behind it.
    Door,
    Device,
}

/// What the disk says about something, without following a link.
#[derive(Debug, Clone, Copy)]
pub struct Seen {
    pub kind: Kind,
    /// Which file it is, whatever it is called: the disk and the number on it.
    pub id: (u64, u64),
    /// The space that it takes.
    pub bytes: u64,
    /// Seconds since 1970, and the rest of them.
    read: (i64, i64),
    written: (i64, i64),
    changed: (i64, i64),
}

impl From<FileStat> for Seen {
    fn from(s: FileStat) -> Seen {
        let kind = match s.st_mode & libc::S_IFMT {
            libc::S_IFREG => Kind::File,
            libc::S_IFLNK => Kind::Link,
            libc::S_IFDIR => Kind::Folder,
            libc::S_IFSOCK | libc::S_IFIFO => Kind::Door,
            _ => Kind::Device,
        };
        Seen {
            kind,
            id: (s.st_dev, s.st_ino),
            bytes: s.st_blocks as u64 * 512,
            read: (s.st_atime, s.st_atime_nsec),
            written: (s.st_mtime, s.st_mtime_nsec),
            changed: (s.st_ctime, s.st_ctime_nsec),
        }
    }
}

impl Seen {
    /// Was it written, moved or read after this moment? Linux writes down that a file was read only when the last time was more than a day ago, so
    /// a day is added for that. Every look into a folder reads it, so that doesn't count.
    pub fn used_since(&self, moment: i64) -> bool {
        self.written > (moment, 0) || self.changed > (moment, 0) || self.kind != Kind::Folder && self.read > (moment - DAY, 0)
    }

    /// What is in it hasn't changed since this moment.
    pub fn written_before(&self, moment: i64) -> bool {
        self.written <= (moment, 0)
    }

    pub fn is_file_or_link(&self) -> bool {
        matches!(self.kind, Kind::File | Kind::Link)
    }
}

/// What a walk has come to.
pub enum Found<'a> {
    Thing(&'a Seen),
    /// It can't be looked into: it can't be read, is too deep, or is something that is mounted there.
    Shut,
}

/// Gets the folder that something is in, its name in there, its path, and what it is. False: this is enough.
pub type Each<'a> = &'a mut dyn FnMut(&Folder, &OsStr, &Path, Found) -> bool;

pub struct Folder {
    fd: OwnedFd,
    disk: u64,
    /// The number of the mount. It tells apart what `disk` can't: another folder of the same disk that is mounted here.
    mount: u64,
    pub path: PathBuf,
}

fn number_of_mount(fd: &OwnedFd) -> io::Result<u64> {
    let text = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", fd.as_raw_fd()))?;
    let number = text.lines().find_map(|line| line.strip_prefix("mnt_id:")?.trim().parse().ok());
    number.ok_or_else(|| io::ErrorKind::InvalidData.into())
}

impl Folder {
    fn of(fd: OwnedFd, path: PathBuf) -> io::Result<Folder> {
        Ok(Folder { disk: fstat(&fd)?.st_dev, mount: number_of_mount(&fd)?, fd, path })
    }

    /// Opens a folder of the system. Fails for a link. Only for a path whose way there belongs to root alone, such as /var/tmp.
    pub fn open(pc: &Pc, path: &Path) -> io::Result<Folder> {
        Folder::of(nix::fcntl::open(&pc.path(path), FOLDER, Mode::empty())?, path.into())
    }

    /// Opens the folder that something is in, and gives its name in there.
    pub fn around<'a>(pc: &Pc, path: &'a Path) -> io::Result<(Folder, &'a OsStr)> {
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else { return Err(io::ErrorKind::InvalidInput.into()) };
        Ok((Folder::open(pc, folder)?, name))
    }

    pub fn look(&self, name: &OsStr) -> io::Result<Seen> {
        Ok(fstatat(&self.fd, name, AtFlags::AT_SYMLINK_NOFOLLOW)?.into())
    }

    /// Opens a folder in this one. seen: what it was a moment ago. Fails when it is something else now, or something that is mounted there.
    fn enter(&self, name: &OsStr, seen: &Seen) -> io::Result<Folder> {
        let folder = Folder::of(openat(&self.fd, name, FOLDER, Mode::empty())?, self.path.join(name))?;
        let same = Seen::from(fstat(&folder.fd)?).id == seen.id;
        if same && folder.disk == self.disk && folder.mount == self.mount { Ok(folder) } else { Err(io::Error::from_raw_os_error(libc::EXDEV)) }
    }

    /// What is directly in it, sorted.
    pub fn names(&self) -> io::Result<Vec<OsString>> {
        let mut names = Vec::new();
        for entry in nix::dir::Dir::openat(&self.fd, ".", FOLDER, Mode::empty())? {
            let name = entry?.file_name().to_bytes().to_vec();
            if name != b"." && name != b".." {
                names.push(OsStr::from_bytes(&name).to_owned());
            }
        }
        names.sort_unstable();
        Ok(names)
    }

    /// Deletes a file or a link.
    pub fn unlink(&self, name: &OsStr) -> io::Result<()> {
        Ok(unlinkat(&self.fd, name, UnlinkatFlags::NoRemoveDir)?)
    }

    /// Deletes a folder, if it is empty.
    pub fn rmdir(&self, name: &OsStr) -> io::Result<()> {
        Ok(unlinkat(&self.fd, name, UnlinkatFlags::RemoveDir)?)
    }

    /// Goes through something in this folder and all that is in it, the deepest first. False: `each` has ended it.
    pub fn walk(&self, name: &OsStr, each: Each) -> bool {
        self.walk_down(name, 0, each)
    }

    fn walk_down(&self, name: &OsStr, depth: usize, each: Each) -> bool {
        let path = self.path.join(name);
        let seen = match self.look(name) {
            Ok(seen) if seen.id.0 == self.disk => seen,
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => return true, // gone meanwhile
            _ => return each(self, name, &path, Found::Shut),
        };
        if seen.kind == Kind::Folder {
            let inside = if depth < DEEPEST { self.enter(name, &seen).and_then(|f| Ok((f.names()?, f))) } else { Err(Errno::ELOOP.into()) };
            let Ok((names, folder)) = inside else { return each(self, name, &path, Found::Shut) };
            if !names.iter().all(|name| folder.walk_down(name, depth + 1, each)) {
                return false;
            }
        }
        each(self, name, &path, Found::Thing(&seen))
    }

    /// The same for everything that is in the folder.
    pub fn walk_inside(&self, each: Each) -> io::Result<bool> {
        Ok(self.names()?.iter().all(|name| self.walk(name, each)))
    }
}

/// What was deleted, and what couldn't be.
#[derive(Default)]
pub struct Tally {
    pub gone: usize,
    left: usize,
    example: Option<PathBuf>,
}

impl Tally {
    pub fn count(&mut self, path: &Path, result: io::Result<()>) {
        match result {
            Ok(()) => self.gone += 1,
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => {}
            Err(_) => {
                self.left += 1;
                self.example.get_or_insert_with(|| path.into());
            }
        }
    }

    /// Says what is left. Locks are never taken off.
    pub fn end(&self, h: &Helper) -> Step {
        let Some(example) = &self.example else { return Ok(()) };
        let text = format!("{} file(s) couldn't be deleted, for example {}. They can be locked with chattr.", self.left, name_of(example));
        h.end(if self.gone > 0 { ended::PARTLY } else { ended::FAILED }, text)
    }
}

/// Deletes a folder of this helper's own, with everything in it.
pub fn whole_folder(h: &Helper, path: &Path) -> Step {
    h.spare(&[path])?;
    own_folder(h, path)
}

/// The same for what only root can write to, such as the files of a schedule. It doesn't ask the never-touch list, or somebody with a damaged list
/// could never turn a schedule off again.
pub fn own_folder(h: &Helper, path: &Path) -> Step {
    let mut tally = Tally::default();
    match Folder::around(&h.pc, path) {
        Ok((folder, name)) => {
            folder.walk(name, &mut |folder, name, path, found| {
                let done = match found {
                    Found::Thing(seen) if seen.kind == Kind::Folder => folder.rmdir(name),
                    Found::Thing(_) => folder.unlink(name),
                    Found::Shut => Err(io::ErrorKind::Other.into()),
                };
                // a folder that stays because of what is left in it was counted with that
                let full = matches!(&done, Err(e) if e.raw_os_error() == Some(libc::ENOTEMPTY));
                if !full || tally.left == 0 {
                    tally.count(path, done);
                }
                true
            });
        }
        Err(e) => tally.count(path, Err(e)),
    }
    tally.end(h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::Never;
    use crate::testing::{Bench, words};

    fn everything(folder: &Folder) -> Vec<String> {
        let mut all = vec![];
        folder
            .walk_inside(&mut |_, _, path, found| {
                let what = match found {
                    Found::Thing(seen) => format!("{:?}", seen.kind),
                    Found::Shut => "Shut".into(),
                };
                all.push(format!("{what} {}", path.display()));
                true
            })
            .unwrap();
        all
    }

    #[test]
    fn a_walk_goes_through_no_link() {
        let b = Bench::new();
        b.pc.put("/tmp/a/b/file", "x");
        b.pc.put("/precious/file", "x");
        b.link("/tmp/a/link", b.pc.path("/precious"));
        b.link("/other", b.pc.path("/tmp"));
        nix::unistd::mkfifo(&b.pc.path("/tmp/pipe"), Mode::S_IRWXU).unwrap();
        let folder = Folder::open(&b.pc, Path::new("/tmp")).unwrap();
        assert_eq!(everything(&folder), ["File /tmp/a/b/file", "Folder /tmp/a/b", "Link /tmp/a/link", "Folder /tmp/a", "Door /tmp/pipe"]);
        assert!(Folder::open(&b.pc, Path::new("/other")).is_err());
    }

    #[test]
    fn a_folder_that_is_swapped_for_a_link_leads_nowhere() {
        let b = Bench::new();
        b.pc.put("/tmp/mine/file", "x");
        b.pc.put("/precious/file", "x");
        let folder = Folder::open(&b.pc, Path::new("/tmp")).unwrap();
        let seen = folder.look(OsStr::new("mine")).unwrap();
        let inside = folder.enter(OsStr::new("mine"), &seen).unwrap();
        std::fs::rename(b.pc.path("/tmp/mine"), b.pc.path("/tmp/moved")).unwrap();
        b.link("/tmp/mine", b.pc.path("/precious"));
        assert!(folder.enter(OsStr::new("mine"), &seen).is_err());
        inside.unlink(OsStr::new("file")).unwrap(); // the one in the folder that was opened
        assert!(b.pc.exists("/precious/file") && !b.pc.exists("/tmp/moved/file"));
        std::fs::remove_file(b.pc.path("/tmp/mine")).unwrap();
        std::fs::create_dir(b.pc.path("/tmp/mine")).unwrap();
        assert!(folder.enter(OsStr::new("mine"), &seen).is_err()); // another folder
    }

    #[test]
    fn what_is_too_deep_stays_shut() {
        let b = Bench::new();
        let deep = format!("/tmp{}", "/a".repeat(DEEPEST + 3));
        std::fs::create_dir_all(b.pc.path(&deep)).unwrap();
        let folder = Folder::open(&b.pc, Path::new("/tmp")).unwrap();
        assert!(everything(&folder)[0].starts_with("Shut /tmp/a/a/"));
    }

    #[test]
    fn a_folder_of_our_own() {
        let b = Bench::new();
        let mut h = b.helper();
        let ours = Path::new("/var/lib/dkms-old.x");
        b.pc.put("/var/lib/dkms-old.x/a/b", "");
        b.pc.put("/var/lib/other/a", "");
        b.link("/var/lib/dkms-old.x/link", b.pc.path("/var/lib/other"));
        h.never = Never::read(&words(&["f/var/lib/dkms-old.x/a/b/c"]));
        assert_eq!(whole_folder(&h, ours), Err(ended::KEPT));
        h.never = None;
        assert_eq!(whole_folder(&h, ours), Err(ended::KEPT));
        assert!(b.pc.exists("/var/lib/dkms-old.x/a/b"));
        h.never = Some(Never::default());
        assert_eq!((whole_folder(&h, ours), b.pc.exists(ours)), (Ok(()), false));
        assert_eq!(whole_folder(&h, ours), Ok(())); // it isn't there
        assert!(b.pc.exists("/var/lib/other/a"));
    }
}
