// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What is in use in a folder: by programs, by the kernel, or in a container.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crew_base::ended;
use crew_base::files::{Mount, mount_table, mounts_of};
use crew_base::text::bytes_without_escapes;

use crate::helper::Helper;

/// The names of what is in use directly in each of the folders. A program can't go on with a folder that is only half there, so whatever is used
/// deep in one counts for all of it.
#[derive(Default)]
pub struct InUse {
    names: BTreeMap<PathBuf, BTreeSet<OsString>>,
    /// The files that programs have open, whatever they are called. A container can have the same folder under another name.
    pub open: BTreeSet<(u64, u64)>,
}

impl InUse {
    pub fn has(&self, folder: &Path, name: &OsStr) -> bool {
        self.names.get(folder).is_some_and(|names| names.contains(name))
    }

    /// Remembers this path if it is in one of the folders.
    fn add(&mut self, path: &Path) -> bool {
        let mut found = false;
        for (folder, names) in &mut self.names {
            if let Some(name) = path.strip_prefix(folder).ok().and_then(|rest| rest.iter().next()) {
                names.insert(name.into());
                found = true;
            }
        }
        found
    }
}

/// What of this folder is mounted somewhere else. A container gets a folder of the PC under another name, and the files that are open in there have
/// that name, too.
fn mounted_from(folder: &Path, own: &[Mount], all: &[Mount]) -> Vec<PathBuf> {
    // the last one wins: it was mounted over the others
    let holds = own.iter().filter(|m| folder.starts_with(&m.place)).fold(None, |best: Option<&Mount>, m| match best {
        Some(b) if b.place.as_os_str().len() > m.place.as_os_str().len() => Some(b),
        _ => Some(m),
    });
    let Some(mount) = holds else { return vec![] };
    let root = mount.root.join(folder.strip_prefix(&mount.place).unwrap_or(Path::new("")));
    let inside = |m: &&Mount| m.disk == mount.disk && m.root != root;
    all.iter().filter(inside).filter_map(|m| m.root.strip_prefix(&root).ok()).map(|rest| folder.join(rest)).collect()
}

/// Disk and number of an open file, as this PC knows them. It must not wait for a server that doesn't answer.
fn known(link: &Path) -> Option<(u64, u64)> {
    let link = std::ffi::CString::new(link.as_os_str().as_bytes()).ok()?;
    let mut about = std::mem::MaybeUninit::<libc::statx>::zeroed();
    // SAFETY: the name ends with a zero byte, and there is room for the answer
    let code = unsafe { libc::statx(libc::AT_FDCWD, link.as_ptr(), libc::AT_STATX_DONT_SYNC, libc::STATX_INO, about.as_mut_ptr()) };
    // SAFETY: all zero is a valid answer, too
    let about = unsafe { about.assume_init() };
    (code == 0).then(|| (libc::makedev(about.stx_dev_major, about.stx_dev_minor), about.stx_ino))
}

impl Helper {
    /// What is mounted. Fails when this can't be found out: then nothing can be deleted safely.
    pub fn mounts(&self) -> Result<Vec<Mount>, i32> {
        let mounts = mount_table(&self.pc);
        if mounts.is_empty() || self.processes().is_empty() {
            let text = "This PC doesn't show which programs are running or what is mounted in your folders, so nothing is deleted.";
            return self.end(ended::FAILED, text);
        }
        Ok(mounts)
    }

    /// The tables of mounts of all containers.
    fn mounts_of_others(&self) -> Vec<Mount> {
        let (mut seen, mut all) = (BTreeSet::new(), vec![]);
        for pid in self.processes() {
            let Ok(space) = std::fs::read_link(self.pc.path(format!("/proc/{pid}/ns/mnt"))) else { continue };
            if !seen.contains(&space) {
                // when that process has just ended, another one in the same container can still tell
                let Ok(table) = std::fs::read(self.pc.path(format!("/proc/{pid}/mountinfo"))) else { continue };
                all.extend(mounts_of(&table));
                seen.insert(space);
            }
        }
        all
    }

    pub fn in_use(&self, folders: &[&Path]) -> Result<InUse, i32> {
        let mut now = InUse { names: folders.iter().map(|f| (f.to_path_buf(), BTreeSet::new())).collect(), ..InUse::default() };
        let mounts = self.mounts()?;
        for pid in self.processes() {
            let of = |name: &str| self.pc.path(format!("/proc/{pid}/{name}"));
            let files = ["fd", "map_files"].into_iter().flat_map(|name| self.pc.list(format!("/proc/{pid}/{name}")));
            for link in files.chain(["cwd", "root", "exe"].map(of)) {
                let Ok(path) = std::fs::read_link(&link) else { continue };
                now.add(&path);
                now.open.extend(path.is_absolute().then(|| known(&link)).flatten());
            }
        }
        let mut all = self.mounts_of_others();
        all.extend(mounts.iter().cloned());
        for path in mounts.iter().map(|m| m.place.clone()).chain(folders.iter().flat_map(|f| mounted_from(f, &mounts, &all))) {
            now.add(&path);
        }
        self.held_by_the_kernel().iter().for_each(|path| {
            now.add(path);
        });
        Ok(now)
    }

    /// Disk images that are in use as a disk, and swap files. The kernel holds them, so no program has them open.
    fn held_by_the_kernel(&self) -> Vec<PathBuf> {
        let images = self.pc.list("/sys/block").into_iter().filter_map(|disk| std::fs::read(disk.join("loop/backing_file")).ok());
        let images = images.map(|text| text.strip_suffix(b"\n").unwrap_or(&text).to_vec());
        let swaps = std::fs::read(self.pc.path("/proc/swaps")).unwrap_or_default();
        let first = |row: &[u8]| row.split(|b| matches!(b, b' ' | b'\t')).next().map(bytes_without_escapes);
        let swaps: Vec<Vec<u8>> = swaps.split(|b| *b == b'\n').skip(1).filter_map(first).collect();
        images.chain(swaps).map(|path| PathBuf::from(OsStr::from_bytes(&path))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    fn names(b: &Bench) -> Vec<String> {
        let now = b.helper().in_use(&[Path::new("/tmp")]).unwrap();
        now.names[Path::new("/tmp")].iter().map(|n| n.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn open_files_and_folders() {
        let b = Bench::new();
        for (link, to) in [
            ("fd/3", "/tmp/open/a/b"),
            ("fd/4", "/tmp/deleted/x (deleted)"),
            ("fd/5", "/tmpfiles/x"),
            ("fd/6", "/tmp"),
            ("fd/7", "socket:[123]"),
            ("map_files/7f-80", "/tmp/mapped/lib.so"),
            ("cwd", "/tmp/inside"),
            ("root", "/"),
            ("exe", "/tmp/app/program"),
        ] {
            b.link(&format!("/proc/77/{link}"), to);
        }
        assert_eq!(names(&b), ["app", "deleted", "inside", "mapped", "open"]);
    }

    #[test]
    fn a_file_that_a_container_has_open_under_another_name() {
        let b = Bench::new();
        let file = b.pc.put("/tmp/x", "");
        b.link("/proc/77/fd/3", &file); // a link of the kernel leads to the file, whatever its name says
        let now = b.helper().in_use(&[Path::new("/tmp")]).unwrap();
        let about = file.metadata().unwrap();
        assert!(now.open.contains(&(std::os::unix::fs::MetadataExt::dev(&about), std::os::unix::fs::MetadataExt::ino(&about))));
        assert!(!now.has(Path::new("/tmp"), OsStr::new("x")));
    }

    #[test]
    fn a_mount_with_a_number_behind_the_space() {
        let b = Bench::new();
        let table = "22 1 8:1 / / rw - ext4 x rw\n30 1 0:5 /a /tmp/usb\\0402 rw - ext4 x rw\n31 1 0:5 /b /tmp/usb\\040x/y rw - ext4 x rw\n32 1 0:5 /c /tmpfiles rw - ext4 x rw\n";
        b.pc.put("/proc/self/mountinfo", table);
        assert_eq!(names(&b), ["usb 2", "usb x"]);
    }

    #[test]
    fn disk_images_and_swap_files() {
        let b = Bench::new();
        for (n, file) in ["/tmp/old image.iso", "/home/x/other.iso", "/tmp2/z.iso"].iter().enumerate() {
            b.pc.put(&format!("/sys/block/loop{n}/loop/backing_file"), format!("{file}\n"));
        }
        std::fs::create_dir_all(b.pc.path("/sys/block/sda")).unwrap();
        b.pc.put("/proc/swaps", "Filename Type Size Used Priority\n/tmp/swap\\0401 file 1 0 -2\n/dev/sda2 partition 1 0 -2\n");
        assert_eq!(names(&b), ["old image.iso", "swap 1"]);
    }

    #[test]
    fn a_folder_that_a_container_works_in() {
        // it is mounted there under another name, and nothing on this side shows that
        let b = Bench::new();
        b.pc.put("/proc/self/mountinfo", "30 1 8:1 /@root / rw - btrfs /dev/sda1 rw\n31 30 8:2 / /nowhere rw - ext4 /dev/sdb1 rw\n");
        let theirs = "90 1 0:55 / / rw - overlay overlay rw\n91 90 8:1 /@root/tmp/db /data rw - btrfs /dev/sda1 rw\n\
                      92 90 8:1 /@root/tmp/a\\040b/deep /more rw - btrfs /dev/sda1 rw\n93 90 8:9 /@root/tmp/other /x rw - ext4 /dev/sdc1 rw\n";
        b.link("/proc/50/ns/mnt", "mnt:[7]"); // has just ended, so its table is gone
        b.link("/proc/51/ns/mnt", "mnt:[7]");
        b.pc.put("/proc/51/mountinfo", theirs);
        assert_eq!(names(&b), ["a b", "db"]);
    }

    #[test]
    fn a_pc_that_does_not_show_what_runs() {
        let b = Bench::new();
        std::fs::remove_dir_all(b.pc.path("/proc/1")).unwrap();
        assert_eq!(b.helper().in_use(&[]).err(), Some(ended::FAILED));
        assert!(b.said().contains("so nothing is deleted."));
        b.process(1, 0, "init", "/init", &["init"]);
        assert!(b.helper().in_use(&[]).is_ok());
        b.pc.put("/proc/self/mountinfo", "");
        assert_eq!(b.helper().in_use(&[]).err(), Some(ended::FAILED));
    }
}
