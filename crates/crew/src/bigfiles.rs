// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Finds the largest files and folders. It only looks: nothing here changes or deletes anything.
//!
//! A size is the space a file takes on the disk, so a disk image that is mostly empty counts for what is really in it, and a file with
//! several names counts once.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use regex::Regex;

use crate::files::mount_table;
use crate::pc::Pc;

/// What is smaller isn't listed, but it does count for its folder.
pub const SMALL: u64 = 1024 * 1024;
/// So many of the largest files are listed, and so many entries of one folder.
pub const MOST: usize = 100;

/// Only disks of this PC. A network folder can be endless and slow, and its files don't fill this disk.
#[rustfmt::skip]
const LOCAL: [&str; 20] = [
    "ext2", "ext3", "ext4", "btrfs", "xfs", "f2fs", "jfs", "reiserfs", "bcachefs", "zfs", "nilfs2", "ntfs", "ntfs3", "fuseblk", "vfat",
    "msdos", "exfat", "hfsplus", "udf", "fuse.ntfs-3g",
];
const LOCAL_TOO: [&str; 2] = ["fuse.lowntfs-3g", "fuse.exfat"];
const REMOTE: [&str; 11] = ["nfs", "nfs4", "cifs", "smb3", "smbfs", "ceph", "glusterfs", "afs", "9p", "davfs", "davfs2"];
static IMAGES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\Asysroot/ostree/(?:repo|deploy/[^/]+/deploy)\z").expect("a fixed pattern"));
/// These share their space with the files as they are now.
const SNAPSHOTS: [&str; 2] = [".snapshots", "timeshift-btrfs"];

fn is_local(kind: &str) -> bool {
    LOCAL.contains(&kind) || LOCAL_TOO.contains(&kind)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Entry {
    pub path: PathBuf,
    pub size: u64,
    pub folder: bool,
    pub changed: f64,
    pub inside: Vec<Entry>,
}

impl Entry {
    fn folder(path: PathBuf) -> Entry {
        Entry { path, folder: true, ..Entry::default() }
    }

    pub fn name(&self) -> String {
        readable(self.path.file_name().unwrap_or(self.path.as_os_str()))
    }
}

#[derive(Debug, Default)]
pub struct Found {
    pub top: Entry,
    pub files: Vec<Entry>,
    pub count: u64,
    /// Folders that only an administrator can open.
    pub unread: usize,
    /// Network folders and the like.
    pub left_out: Vec<PathBuf>,
    /// Where a system that is an image keeps its versions.
    pub images: Vec<PathBuf>,
    pub snapshots: Vec<PathBuf>,
}

/// A name that can be shown: a sign instead of what isn't text, and of what would change the line it is in.
pub fn readable(name: &OsStr) -> String {
    let hidden = |c: char| {
        c.is_control()
            || c.is_whitespace() && c != ' '
            || matches!(c, '\u{ad}' | '\u{600}'..='\u{605}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}')
            || matches!(c, '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e000}'..='\u{f8ff}' | '\u{e0000}'..='\u{10ffff}')
    };
    name.to_string_lossy().chars().map(|c| if hidden(c) { char::REPLACEMENT_CHARACTER } else { c }).collect()
}

/// What is mounted where, and its kind. Read from the table, because asking a network folder itself can hang.
pub fn mounts(pc: &Pc) -> HashMap<PathBuf, String> {
    mount_table(pc).into_iter().filter(|m| !m.kind.is_empty()).map(|m| (m.place, m.kind)).collect()
}

/// Keeps the largest entries that pass by.
#[derive(Default)]
struct Largest {
    /// The size, and which one it was: of two with the same size, the older one is lost first.
    heap: BinaryHeap<Reverse<(u64, usize)>>,
    kept: HashMap<usize, Entry>,
    n: usize,
}

impl Largest {
    fn add(&mut self, e: impl FnOnce() -> Entry, size: u64) {
        self.n += 1;
        if self.heap.len() >= MOST {
            match self.heap.peek() {
                Some(Reverse((least, _))) if size > *least => {}
                _ => return,
            }
            if let Some(Reverse((_, n))) = self.heap.pop() {
                self.kept.remove(&n);
            }
        }
        self.heap.push(Reverse((size, self.n)));
        self.kept.insert(self.n, e());
    }

    fn list(mut self) -> Vec<Entry> {
        let mut order: Vec<(u64, usize)> = self.heap.into_iter().map(|Reverse(row)| row).collect();
        order.sort_by_key(|(size, n)| (Reverse(*size), *n));
        order.iter().filter_map(|(_, n)| self.kept.remove(n)).collect()
    }
}

/// A folder that isn't done yet, and the folders in it that are still to come.
struct Open {
    entry: Entry,
    folders: Vec<PathBuf>,
    best: Largest,
}

struct Look {
    found: Found,
    files: Largest,
    total: u64,
    /// One folder can be mounted in two places: then only the first one counts.
    twice: HashSet<(u64, u64)>,
    seen: HashSet<(u64, u64)>,
}

impl Look {
    /// Counts the files of a folder, and lists the folders in it.
    fn open(&mut self, path: PathBuf) -> Open {
        let mut open = Open { entry: Entry::folder(path), folders: vec![], best: Largest::default() };
        let id = |m: &Metadata| (m.dev(), m.ino());
        let own = open.entry.path.symlink_metadata();
        if own.as_ref().is_ok_and(|m| self.twice.contains(&id(m)) && !self.seen.insert(id(m))) {
            return open;
        }
        let Ok(items) = own.and_then(|_| fs::read_dir(&open.entry.path)) else {
            self.found.unread += 1;
            return open;
        };
        // what gives an error was deleted a moment ago, and when the folder itself gives one, there is nothing more to come
        for item in items.map_while(io::Result::ok) {
            if item.file_type().is_ok_and(|kind| kind.is_dir()) {
                open.folders.push(item.path());
                continue;
            }
            let Ok(m) = item.metadata() else { continue };
            if m.nlink() > 1 && !self.seen.insert(id(&m)) {
                continue;
            }
            let size = m.blocks() * 512;
            self.found.count += 1;
            self.total += size;
            open.entry.size += size;
            if size >= SMALL {
                let file = || Entry { path: item.path(), size, changed: m.mtime() as f64 + m.mtime_nsec() as f64 / 1e9, ..Entry::default() };
                open.best.add(file, size);
                self.files.add(file, size);
            }
        }
        open
    }

    /// Is this a folder whose files don't belong to the rest? Then it is only named.
    fn is_apart(&mut self, path: &Path, start: &Path, table: &HashMap<PathBuf, String>) -> bool {
        let kind = table.get(path).map_or("", String::as_str);
        if !kind.is_empty() && !is_local(kind) {
            let is_open_app = path.to_string_lossy().contains("/.mount_"); // an AppImage that runs
            if (REMOTE.contains(&kind) || kind.starts_with("fuse")) && !is_open_app {
                self.found.left_out.push(path.into());
            }
            return true;
        }
        let has_images = table.get(start).is_some_and(|kind| kind == "overlay"); // then all files of the system are shown a second time
        if has_images && path.strip_prefix(start).is_ok_and(|p| IMAGES.is_match(&p.to_string_lossy())) {
            self.found.images.push(path.into());
            return true;
        }
        let is_snapshots = path.file_name().is_some_and(|name| SNAPSHOTS.iter().any(|s| name == *s));
        if is_snapshots {
            self.found.snapshots.push(path.into());
        }
        is_snapshots
    }
}

/// Goes through everything below start. None if it was stopped.
/// tell: gets the number of files so far, their size and the folder it is in, no more often than once in `every`.
pub fn look(pc: &Pc, start: &Path, tell: &mut dyn FnMut(u64, u64, &Path), stop: &dyn Fn() -> bool, every: Duration) -> Option<Found> {
    look_with(&mounts(pc), start, tell, stop, every)
}

fn look_with(
    table: &HashMap<PathBuf, String>,
    start: &Path,
    tell: &mut dyn FnMut(u64, u64, &Path),
    stop: &dyn Fn() -> bool,
    every: Duration,
) -> Option<Found> {
    let disks = table.iter().filter(|(_, kind)| is_local(kind)).filter_map(|(place, _)| place.symlink_metadata().ok());
    let twice = disks.map(|m| (m.dev(), m.ino())).collect();
    let mut work = Look { found: Found::default(), files: Largest::default(), total: 0, twice, seen: HashSet::new() };
    let mut said = Instant::now();
    let mut todo = vec![work.open(start.into())];
    let top = loop {
        // a list instead of a function that calls itself, because folders can be very deep
        let Some(path) = todo.last_mut()?.folders.pop() else {
            let Open { mut entry, best, .. } = todo.pop()?;
            entry.inside = best.list();
            let Some(outer) = todo.last_mut() else { break entry };
            outer.entry.size += entry.size;
            if entry.size >= SMALL {
                let size = entry.size;
                outer.best.add(|| entry, size);
            }
            continue;
        };
        if stop() {
            return None;
        }
        if work.is_apart(&path, start, table) {
            continue;
        }
        if said.elapsed() >= every {
            said = Instant::now();
            tell(work.found.count, work.total, &path);
        }
        todo.push(work.open(path));
    };
    let mut found = Found { top, files: work.files.list(), ..work.found };
    found.left_out.sort();
    found.images.sort();
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::fs::File;
    use std::io::Write;
    use std::os::fd::OwnedFd;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::{PermissionsExt, symlink};

    const M: f64 = 1024.0 * 1024.0;

    struct Folder {
        top: PathBuf,
        _folder: tempfile::TempDir,
    }

    impl Folder {
        fn new() -> Folder {
            let folder = tempfile::tempdir().unwrap();
            Folder { top: fs::canonicalize(folder.path()).unwrap(), _folder: folder }
        }

        fn file(&self, name: impl AsRef<Path>, megabytes: f64) -> PathBuf {
            let path = self.top.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let mut file = File::create(&path).unwrap();
            file.write_all(&vec![b'x'; (megabytes * M) as usize]).unwrap();
            file.sync_all().unwrap(); // some file systems only know the size once it is on the disk
            path
        }

        fn look_at(&self, kinds: &[(&str, &str)]) -> Found {
            let table =
                kinds.iter().map(|(name, kind)| (if name.is_empty() { self.top.clone() } else { self.top.join(name) }, kind.to_string())).collect();
            look_with(&table, &self.top, &mut |_, _, _| {}, &|| false, Duration::from_secs(1)).unwrap()
        }

        fn look(&self) -> Found {
            self.look_at(&[])
        }

        fn paths(&self, names: &[&str]) -> Vec<PathBuf> {
            names.iter().map(|n| self.top.join(n)).collect()
        }
    }

    fn round(size: u64) -> u64 {
        (size as f64 / M).round() as u64
    }

    fn names(folder: &Entry) -> Vec<(String, u64)> {
        folder.inside.iter().map(|e| (e.name(), round(e.size))).collect()
    }

    fn row(name: &str, size: u64) -> (String, u64) {
        (name.into(), size)
    }

    #[test]
    fn folders_and_files_by_size() {
        let f = Folder::new();
        for (name, size) in [("games/one/data.bin", 6.0), ("games/two/data.bin", 3.0), ("films/film.mkv", 4.0), ("small.txt", 0.01)] {
            f.file(name, size);
        }
        let found = f.look();
        assert_eq!(names(&found.top), [row("games", 9), row("films", 4)]);
        assert_eq!(names(&found.top.inside[0]), [row("one", 6), row("two", 3)]);
        assert_eq!(
            found.files.iter().map(|e| e.path.clone()).collect::<Vec<_>>(),
            f.paths(&["games/one/data.bin", "films/film.mkv", "games/two/data.bin"])
        );
        assert_eq!(found.files.iter().map(|e| round(e.size)).collect::<Vec<_>>(), [6, 4, 3]);
        assert_eq!((round(found.top.size), found.count), (13, 4));
        assert!(found.files[0].changed > 1e9 && found.top.folder && !found.files[0].folder);
    }

    #[test]
    fn only_the_largest_are_listed() {
        let mut largest = Largest::default();
        for n in 0..MOST as u64 + 5 {
            let size = 10 + n % 3;
            largest.add(|| Entry { size, changed: n as f64, ..Entry::default() }, size);
        }
        let list = largest.list();
        assert_eq!(list.len(), MOST);
        assert!(list.windows(2).all(|two| (two[1].size, two[0].changed) < (two[0].size, two[1].changed) || two[0].size > two[1].size));
        assert_eq!(list.iter().filter(|e| e.size == 10).count(), 30);
    }

    #[test]
    fn counts_what_is_on_the_disk() {
        let f = Folder::new();
        File::create(f.top.join("sparse.img")).unwrap().set_len(900 * SMALL).unwrap();
        f.file("real.img", 2.0);
        assert_eq!(f.look().files.iter().map(|e| e.path.clone()).collect::<Vec<_>>(), f.paths(&["real.img"]));
    }

    #[test]
    fn a_file_with_two_names_counts_once() {
        let f = Folder::new();
        fs::hard_link(f.file("a/file.bin", 3.0), f.top.join("other")).unwrap();
        let found = f.look();
        assert_eq!((round(found.top.size), found.files.len()), (3, 1));
    }

    #[test]
    fn links_are_not_followed() {
        let f = Folder::new();
        f.file("real/file.bin", 3.0);
        symlink(f.top.join("real"), f.top.join("link")).unwrap();
        symlink(&f.top, f.top.join("loop")).unwrap();
        assert_eq!(names(&f.look().top), [row("real", 3)]);
    }

    #[test]
    fn network_folders_and_the_like_are_left_out() {
        let f = Folder::new();
        ["nas", "cloud", "disk", "auto"].iter().for_each(|name| drop(f.file(format!("{name}/film.mkv"), 3.0)));
        f.file("tmp/.mount_app/x", 1.0);
        let found = f.look_at(&[("nas", "nfs4"), ("cloud", "fuse.rclone"), ("disk", "ext4"), ("auto", "autofs"), ("tmp/.mount_app", "fuse.app")]);
        assert_eq!(names(&found.top), [row("disk", 3)]);
        assert_eq!(found.left_out, f.paths(&["cloud", "nas"]));
    }

    #[test]
    fn snapshots_share_their_space() {
        let f = Folder::new();
        f.file("home/file.bin", 3.0);
        f.file(".snapshots/1/snapshot/home/file.bin", 3.0);
        let found = f.look();
        assert_eq!(names(&found.top), [row("home", 3)]);
        assert_eq!(found.snapshots, f.paths(&[".snapshots"]));
    }

    #[test]
    fn says_how_much_could_not_be_read() {
        if nix::unistd::geteuid().is_root() {
            return; // root can read everything
        }
        let f = Folder::new();
        f.file("closed/file.bin", 3.0);
        let rights = |mode| fs::set_permissions(f.top.join("closed"), fs::Permissions::from_mode(mode)).unwrap();
        rights(0);
        let unread = f.look().unread;
        rights(0o700);
        assert_eq!((unread, f.look().unread), (1, 0));
    }

    #[test]
    fn can_be_stopped() {
        let f = Folder::new();
        f.file("1/f", 0.01);
        assert!(look_with(&HashMap::new(), &f.top, &mut |_, _, _| {}, &|| true, Duration::ZERO).is_none());
    }

    #[test]
    fn very_deep_folders() {
        let f = Folder::new();
        let mut here: OwnedFd = File::open(&f.top).unwrap().into();
        for _ in 0..1200 {
            use nix::{fcntl::OFlag, sys::stat::Mode};
            nix::sys::stat::mkdirat(&here, "d", Mode::S_IRWXU).unwrap();
            here = nix::fcntl::openat(&here, "d", OFlag::O_RDONLY | OFlag::O_CLOEXEC, Mode::empty()).unwrap();
        }
        let found = f.look();
        // the temporary folder can't be removed while they are so deep
        let (first, rest) = (f.top.join("d"), f.top.join("rest"));
        while fs::rename(first.join("d"), &rest).is_ok() {
            fs::remove_dir(&first).unwrap();
            fs::rename(&rest, &first).unwrap();
        }
        assert_eq!((found.count, found.unread), (0, 0));
    }

    #[test]
    fn odd_names() {
        let f = Folder::new();
        let path = f.file(OsString::from_vec(b"\xff\nfilm".to_vec()), 2.0);
        let found = &f.look().files[0];
        assert_eq!(found.path, path);
        assert_eq!(found.name(), "\u{fffd}\u{fffd}film");
        assert_eq!(readable(OsStr::from_bytes("a b\u{202e}é\u{200b}ß\u{a0}日".as_bytes())), "a b\u{fffd}é\u{fffd}ß\u{fffd}日");
        assert_eq!(Entry::folder("/".into()).name(), "/");
    }

    /// The files of the system are in the store of the images, and shown again below /usr by an overlay.
    #[test]
    fn a_system_that_is_an_image() {
        let f = Folder::new();
        f.file("usr/bin/tool", 3.0);
        f.file("sysroot/ostree/repo/objects/ab/tool", 3.0);
        f.file("sysroot/ostree/deploy/default/deploy/abc.0/usr/bin/tool", 3.0);
        f.file("sysroot/ostree/deploy/default/var/home/film", 2.0);
        for (kind, size, images) in [("overlay", 5, &["sysroot/ostree/deploy/default/deploy", "sysroot/ostree/repo"][..]), ("btrfs", 11, &[])] {
            let found = f.look_at(&[("", kind)]);
            assert_eq!((round(found.top.size), found.images), (size, f.paths(images)), "{kind}");
        }
    }

    #[test]
    fn progress() {
        let f = Folder::new();
        f.file("a/b", 1.0);
        let mut said = vec![];
        look_with(&HashMap::new(), &f.top, &mut |_, _, place| said.push(place.to_path_buf()), &|| false, Duration::ZERO);
        assert_eq!(said, f.paths(&["a"]));
    }

    #[test]
    fn reads_the_table() {
        let f = Folder::new();
        let pc = Pc::pretend(&f.top);
        assert!(mounts(&pc).is_empty());
        let rows =
            "22 1 0:20 / / rw,relatime shared:1 - btrfs /dev/sda3 rw\n30 22 0:30 / /mnt/my\\040disk rw master:1 - fuse.sshfs me@pc:/ rw\nodd\n";
        pc.put("/proc/self/mountinfo", rows);
        let wanted = [("/", "btrfs"), ("/mnt/my disk", "fuse.sshfs")].map(|(place, kind)| (PathBuf::from(place), kind.to_string()));
        assert_eq!(mounts(&pc), HashMap::from(wanted));
    }
}
