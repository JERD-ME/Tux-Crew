// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Files, folders and disks.

use std::ffi::{CString, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::pc::Pc;
use crate::text::bytes_without_escapes;

static COUNT: AtomicU32 = AtomicU32::new(0);

/// The new text is there completely or not at all: a full disk or a power cut must not leave an empty file.
pub fn write_whole(path: &Path, text: impl AsRef<[u8]>) -> io::Result<()> {
    replace(path, text.as_ref(), 0o666)
}

fn replace(path: &Path, text: &[u8], mode: u32) -> io::Result<()> {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.into()); // the link stays, if it is one
    // hidden, and a name that nobody else uses: "NAME.part" could be somebody's download
    let mut name = OsString::from(".");
    name.push(path.file_name().ok_or(io::ErrorKind::InvalidInput)?);
    name.push(format!(".{}-{}.part", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
    let part = path.with_file_name(name);
    let mut file = OpenOptions::new().write(true).create_new(true).mode(mode).open(&part)?;
    let done = file.write_all(text).and_then(|()| file.sync_all()).and_then(|()| fs::rename(&part, &path));
    if done.is_err() {
        let _ = fs::remove_file(&part);
    }
    done
}

/// The same, with the folder it belongs in. Only the user can look into a new folder.
pub fn keep_whole(path: &Path, text: impl AsRef<[u8]>) -> io::Result<()> {
    make_folder_of(path)?;
    write_whole(path, text)
}

/// The same for what nobody else may read, whatever the folder allows.
pub fn keep_private(path: &Path, text: impl AsRef<[u8]>) -> io::Result<()> {
    make_folder_of(path)?;
    replace(path, text.as_ref(), 0o600)
}

fn make_folder_of(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    match path.parent().filter(|f| !f.exists()) {
        Some(folder) => fs::DirBuilder::new().recursive(true).mode(0o700).create(folder),
        None => Ok(()),
    }
}

/// What is in an ordinary file, as far as this many bytes. Links are followed. A pipe or a device in its place gives nothing, where simply opening
/// it could wait for ever.
pub fn content(path: &Path, most: u64) -> Option<Vec<u8>> {
    let file = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY).open(path).ok()?;
    if !file.metadata().is_ok_and(|about| about.is_file()) {
        return None;
    }
    let mut all = vec![];
    file.take(most).read_to_end(&mut all).ok()?;
    Some(all)
}

/// One row of the table of mounts. The paths are as they are on the disk, also when they aren't text.
#[derive(Debug, Clone, PartialEq)]
pub struct Mount {
    /// The number of the file system, such as "8:1".
    pub disk: String,
    /// Which folder of it.
    pub root: PathBuf,
    pub place: PathBuf,
    /// Such as "ext4". "" when the row doesn't say it.
    pub kind: String,
    /// What is mounted, such as "/dev/sda1".
    pub source: PathBuf,
    /// The options of the file system itself, such as "rw,discard".
    pub options: String,
    /// Nothing can be written through this place, whatever the file system itself allows.
    pub read_only: bool,
}

impl Mount {
    /// Nobody else can look into it, not even root: a file system of a program of the user, such as a network drive that was opened in the file
    /// manager.
    pub fn is_private(&self) -> bool {
        (self.kind == "fuse" || self.kind.starts_with("fuse.")) && !self.options.split(',').any(|option| option == "allow_other")
    }
}

/// What is mounted, in the order in which it was. Nothing when the table can't be read.
pub fn mount_table(pc: &Pc) -> Vec<Mount> {
    mounts_of(&fs::read(pc.path("/proc/self/mountinfo")).unwrap_or_default())
}

/// The rows of such a table, which every process has: programs in a container see other mounts.
pub fn mounts_of(table: &[u8]) -> Vec<Mount> {
    let path = |field: &[u8]| PathBuf::from(OsString::from_vec(bytes_without_escapes(field)));
    let text = |field: &[u8]| String::from_utf8_lossy(field).into_owned();
    let row = |row: &[u8]| {
        let fields: Vec<&[u8]> = row.split(|b| *b == b' ').collect();
        let mut more = fields.iter().skip(5).skip_while(|f| **f != b"-").skip(1);
        let kind = more.next().map(|f| text(f)).unwrap_or_default();
        let source = more.next().map(|f| path(f)).unwrap_or_default();
        let options = more.next().map(|f| text(f)).unwrap_or_default();
        let read_only = fields.get(5).is_some_and(|f| f.split(|b| *b == b',').any(|o| o == b"ro"));
        Some(Mount { disk: text(fields.get(2)?), root: path(fields.get(3)?), place: path(fields.get(4)?), kind, source, options, read_only })
    };
    table.split(|b| *b == b'\n').filter_map(row).collect()
}

/// The places where something is mounted.
pub fn mount_points(pc: &Pc) -> Vec<PathBuf> {
    mount_table(pc).into_iter().map(|m| m.place).collect()
}

/// Is something mounted at this path or below it? Not only a disk or a network drive: it can also be another folder of the same disk, and
/// then the device number is the same.
pub fn mounted_in(pc: &Pc, path: &Path) -> bool {
    let real = real_path(path);
    mount_points(pc).iter().any(|place| place.starts_with(&real))
}

/// The path with all links followed. What isn't there stays as it is written.
pub fn real_path(path: &Path) -> PathBuf {
    if let Ok(real) = fs::canonicalize(path) {
        return real;
    }
    match (path.parent(), path.file_name()) {
        (Some(folder), Some(name)) if folder != path => real_path(folder).join(name),
        _ => path.into(),
    }
}

pub const IMMUTABLE: i32 = 0x10;
pub const APPEND_ONLY: i32 = 0x20;
/// The mark of a folder that is encrypted by itself, with fscrypt.
pub const ENCRYPTED: i32 = 0x800;

/// The attributes that chattr sets and lsattr shows. Nothing on a file system that has none, or for what can't be opened.
pub fn file_flags(path: &Path) -> i32 {
    if !path.metadata().is_ok_and(|m| m.is_file() || m.is_dir()) {
        return 0;
    }
    let Ok(file) = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW).open(path) else { return 0 };
    let mut flags: libc::c_long = 0;
    // SAFETY: the kernel writes a number into a place that is large enough for it
    let code = unsafe { libc::ioctl(file.as_raw_fd(), libc::FS_IOC_GETFLAGS as _, &mut flags) };
    if code == 0 { flags as i32 } else { 0 }
}

/// Two things of one folder take each other's name, in one moment: nobody ever sees one of the names missing.
pub fn exchange(folder: &Path, one: &str, other: &str) -> io::Result<()> {
    let folder = File::open(folder)?;
    let (one, other) = (CString::new(one)?, CString::new(other)?);
    let (fd, how) = (folder.as_raw_fd(), libc::RENAME_EXCHANGE);
    // SAFETY: both names end with a zero byte and live until the call is over. The kernel only reads them
    let code = unsafe { libc::syscall(libc::SYS_renameat2, fd, one.as_ptr(), fd, other.as_ptr(), how) };
    if code == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// How much a folder takes on the disk. 0 when that can't be found out.
pub fn folder_size(pc: &Pc, path: &Path) -> u64 {
    let (_, out) = pc.run_for(300.0, [&"du".into(), &"-s".into(), &"-B1".into(), &"-x".into(), &path.as_os_str().to_owned()] as [&OsString; 5]);
    out.split_whitespace().next().and_then(|n| n.parse().ok()).unwrap_or(0)
}

/// Deletes a folder that this app has made, with everything in it, also where a folder in it can't be written to. It follows no link, and it is fine
/// if nothing is there.
pub fn remove_made(folder: &Path) -> io::Result<()> {
    if !folder.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return match fs::remove_file(folder) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let mut todo = vec![folder.to_path_buf()];
    while let Some(folder) = todo.pop() {
        if folder.metadata().is_ok_and(|m| m.permissions().mode() & 0o700 != 0o700) {
            let _ = fs::set_permissions(&folder, fs::Permissions::from_mode(0o700));
        }
        let inside = fs::read_dir(&folder).into_iter().flatten().flatten();
        todo.extend(inside.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir())).map(|entry| entry.path()));
    }
    fs::remove_dir_all(folder)
}

/// What a file system says about its room.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Room {
    pub total: u64,
    /// For the user, without what is kept for root.
    pub free: u64,
    pub files: u64,
    pub files_free: u64,
    pub read_only: bool,
}

pub fn room(folder: &Path) -> io::Result<Room> {
    let path = CString::new(folder.as_os_str().as_bytes())?;
    // SAFETY: the kernel fills a structure that belongs to this function
    let s = unsafe {
        let mut s: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(path.as_ptr(), &mut s) != 0 {
            return Err(io::Error::last_os_error());
        }
        s
    };
    let size = s.f_frsize as u64;
    Ok(Room {
        total: s.f_blocks * size,
        free: s.f_bavail * size,
        files: s.f_files,
        files_free: s.f_ffree,
        read_only: s.f_flag & libc::ST_RDONLY != 0,
    })
}

pub fn read_only(folder: &Path) -> bool {
    room(folder).is_ok_and(|r| r.read_only)
}

/// A lock that ends when it is dropped, or with the program.
#[derive(Debug)]
pub struct Hold(File);

impl Drop for Hold {
    /// A program that is just being started has all open files for a moment, and would keep the lock until then.
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// None: someone else has it.
pub fn hold(path: &Path) -> Option<Hold> {
    let file = OpenOptions::new().append(true).create(true).mode(0o600).open(path).ok()?;
    file.try_lock().is_ok().then_some(Hold(file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_replaced_whole_and_a_link_stays() {
        let folder = tempfile::tempdir().unwrap();
        let (file, link) = (folder.path().join("a"), folder.path().join("link"));
        write_whole(&file, "one").unwrap();
        std::os::unix::fs::symlink("a", &link).unwrap();
        write_whole(&link, "two").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "two");
        assert!(link.is_symlink());
        assert!(write_whole(&folder.path().join("no/b"), "x").is_err());
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
    }

    #[test]
    fn what_is_mounted_below() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        let place = fs::canonicalize(folder.path()).unwrap().join("my disk");
        fs::create_dir(&place).unwrap();
        pc.put(
            "/proc/self/mountinfo",
            format!("22 1 0:21 / / rw - ext4 a rw\n23 1 0:22 / {} rw - ext4 b rw\n", place.display().to_string().replace(' ', "\\040")),
        );
        assert!(mounted_in(&pc, folder.path()) && mounted_in(&pc, &place));
        assert!(!mounted_in(&pc, &folder.path().join("my")) && !mounted_in(&pc, &place.join("x")));
    }

    #[test]
    fn a_mount_in_a_folder_whose_name_is_not_text() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        let mut row = b"31 30 8:1 /some\\040where ".to_vec();
        let odd = fs::canonicalize(folder.path()).unwrap().join(OsString::from_vec(b"odd \xff".to_vec()));
        fs::create_dir(&odd).unwrap();
        row.extend(odd.as_os_str().as_bytes().iter().flat_map(|b| if *b == b' ' { b"\\040".to_vec() } else { vec![*b] }));
        row.extend(b" rw shared:1 - fuse.sshfs me@pc:/ rw\nodd\n");
        pc.put("/proc/self/mountinfo", row);
        let [found] = &mount_table(&pc)[..] else { panic!("one row") };
        assert_eq!((&found.disk[..], &found.root, &found.place, &found.kind[..]), ("8:1", &"/some where".into(), &odd, "fuse.sshfs"));
        assert_eq!((&found.source, &found.options[..], found.read_only), (&"me@pc:/".into(), "rw", false));
        assert!(mounted_in(&pc, &odd));
    }

    #[test]
    fn locks() {
        let folder = tempfile::tempdir().unwrap();
        let first = hold(&folder.path().join("l"));
        assert!(first.is_some() && hold(&folder.path().join("l")).is_none());
        // what a program has that starts right now
        let copy = first.as_ref().unwrap().0.try_clone();
        drop(first);
        assert!(hold(&folder.path().join("l")).is_some());
        drop(copy);
    }

    #[test]
    fn room_on_a_disk() {
        let r = room(Path::new("/")).unwrap();
        assert!(r.total > r.free && !read_only(&std::env::temp_dir()));
        assert!(room(Path::new("/not/there")).is_err());
        assert_eq!(file_flags(Path::new("/not/there")), 0);
    }
}
