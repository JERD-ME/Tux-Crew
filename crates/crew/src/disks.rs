// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The disks that are built into the PC, and how full they are. For the check-up and for the alerts.

use std::path::Path;

use crate::files::{mount_table, room};
use crate::pc::Pc;

pub const GIB: f64 = (1u64 << 30) as f64;

/// File systems that are no disk of the user's: they are in the memory, or a file that never changes.
pub const SKIP_FS: [&str; 8] = ["tmpfs", "devtmpfs", "efivarfs", "overlay", "squashfs", "iso9660", "ramfs", "erofs"];
const NETWORK: [&str; 12] = ["nfs", "nfs4", "cifs", "smb3", "smbfs", "9p", "ceph", "glusterfs", "afs", "ncpfs", "coda", "virtiofs"];
const PLUGGED: [&str; 3] = ["/run/media/", "/media/", "/run/mount/"];
/// Of several folders on one disk.
const KNOWN_BEST: [&str; 4] = ["/", "/home", "/var/home", "/var"];

#[derive(Debug, Clone, PartialEq)]
pub struct Disk {
    /// Where it is mounted.
    pub target: String,
    pub total: u64,
    pub free: u64,
    /// How much of the room for files is free, from 0 to 1.
    pub files_free: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Full {
    Fine,
    Nearly,
    /// Almost nothing is left.
    Completely,
}

/// An open volume of VeraCrypt. Nothing notes those by itself: two sizes at one place would show that there is a hidden one in it.
pub fn is_vault(source: &str, target: &str) -> bool {
    let numbered = |name: &str| name.strip_prefix("veracrypt").is_some_and(|nr| !nr.is_empty() && nr.bytes().all(|c| c.is_ascii_digit()));
    source.strip_prefix("/dev/mapper/").is_some_and(numbered) || target.rsplit('/').next().is_some_and(numbered)
}

fn is_disk(kind: &str, source: &str, target: &str) -> bool {
    let elsewhere = SKIP_FS.contains(&kind) || NETWORK.contains(&kind) || kind == "fuse" || kind.starts_with("fuse.");
    !elsewhere
        && !is_vault(source, target)
        && !PLUGGED.iter().any(|p| target.starts_with(p))
        && (source.starts_with("/dev/") || matches!(kind, "zfs" | "bcachefs"))
}

/// What is built into the PC. Drives on the network could hang for minutes, and a full USB stick is normal.
pub fn disks(pc: &Pc) -> Vec<Disk> {
    disks_with(pc, |target| {
        let r = room(&pc.path(target)).ok().filter(|r| !r.read_only)?;
        Some((r.total, r.free, if r.files > 0 { r.files_free as f64 / r.files as f64 } else { 1.0 }))
    })
}

/// ask: the size, the free room and the share of free files of what is mounted there. Nothing when it can't be read or written.
fn disks_with(pc: &Pc, mut ask: impl FnMut(&Path) -> Option<(u64, u64, f64)>) -> Vec<Disk> {
    let rank = |target: &str| KNOWN_BEST.iter().position(|t| *t == target).unwrap_or(9);
    let mut found: Vec<(String, Disk)> = vec![];
    for mount in mount_table(pc) {
        let (target, mut source) = (mount.place.to_string_lossy().into_owned(), mount.source.to_string_lossy().into_owned());
        if !is_disk(&mount.kind, &source, &target) {
            continue;
        }
        if mount.kind == "zfs" {
            source.truncate(source.find('/').unwrap_or(source.len())); // everything in a pool shares its space
        }
        let known = found.iter().position(|(s, _)| *s == source);
        if known.is_some_and(|at| rank(&target) >= rank(&found[at].1.target)) {
            continue;
        }
        let Some((total, free, files_free)) = ask(&mount.place).filter(|(total, ..)| *total > 0) else { continue };
        let disk = Disk { target, total, free, files_free };
        match known {
            Some(at) => found[at].1 = disk,
            None => found.push((source, disk)),
        }
    }
    found.into_iter().map(|(_, disk)| disk).collect()
}

pub fn fullness(d: &Disk) -> Full {
    fullness_with(d, 1.0)
}

/// spare: less than 1 asks what it would be with less room. A tenth of a big disk is still a lot, so there it is less.
pub fn fullness_with(d: &Disk, spare: f64) -> Full {
    let (free, files, total) = (d.free as f64 * spare, d.files_free * spare, d.total as f64);
    if free < (total * 0.02).min(5.0 * GIB) || files < 0.01 {
        Full::Completely
    } else if free < (total * 0.05).max((total * 0.1).min(50.0 * GIB)) || files < 0.05 {
        Full::Nearly
    } else {
        Full::Fine
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(rows: &[(&str, &str, &str)], read_only: &str) -> (Vec<String>, Vec<String>) {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        let row = |(n, (target, kind, source)): (usize, &(&str, &str, &str))| format!("{n} 1 0:{n} / {target} rw - {kind} {source} rw\n");
        pc.put("/proc/self/mountinfo", rows.iter().enumerate().map(row).collect::<String>());
        let mut asked = vec![];
        let found = disks_with(&pc, |target| {
            let target = target.to_str().unwrap();
            asked.push(target.to_string());
            (target != read_only).then_some((100, 50, 1.0))
        });
        (found.into_iter().map(|d| d.target).collect(), asked)
    }

    #[test]
    fn which_disks() {
        let (disks, asked) = found(
            &[
                ("/", "btrfs", "/dev/nvme0n1p3"),
                ("/home", "btrfs", "/dev/nvme0n1p3"),
                ("/tmp", "tmpfs", "tmpfs"),
                ("/mnt/nas", "nfs4", "nas:/x"),
                ("/mnt/my\\040disk", "ext4", "/dev/sda1"),
                ("/run/media/alex/STICK", "vfat", "/dev/sdb1"),
                ("/media/alex/STICK", "vfat", "/dev/sdc1"),
                ("/snap/x", "squashfs", "/dev/loop1"),
                ("/tank", "zfs", "tank/data"),
                ("/home/alex/cloud", "fuse.rclone", "remote:"),
            ],
            "",
        );
        assert_eq!(disks, ["/", "/mnt/my disk", "/tank"]);
        assert!(!asked.contains(&"/mnt/nas".to_string())); // a dead network drive would never answer
    }

    #[test]
    fn one_pool_is_one_disk_and_has_the_name_that_people_know() {
        let rows = [
            ("/", "zfs", "rpool/ROOT/x"),
            ("/home", "zfs", "rpool/home"),
            ("/etc", "btrfs", "/dev/a"),
            ("/var", "btrfs", "/dev/a"),
            ("/var/home", "btrfs", "/dev/a"),
            ("/sysroot", "btrfs", "/dev/a"),
        ];
        assert_eq!(found(&rows, "/sysroot").0, ["/", "/var/home"]);
    }

    /// ntfs-3g and exfat-fuse name their kind "fuseblk".
    #[test]
    fn windows_disks() {
        let rows = [("/", "ext4", "/dev/sda1"), ("/mnt/data", "fuseblk", "/dev/sdb1"), ("/home/alex/x", "fuse.sshfs", "me@pc:/")];
        assert_eq!(found(&rows, "").0, ["/", "/mnt/data"]);
    }

    #[test]
    fn volumes_of_veracrypt_are_left_out() {
        let rows = [("/", "ext4", "/dev/sda1"), ("/srv/x", "ext4", "/dev/mapper/veracrypt1"), ("/mnt/veracrypt2", "vfat", "/dev/loop7")];
        assert_eq!(found(&rows, "").0, ["/"]);
        assert!(!is_vault("/dev/mapper/veracrypt-backup", "/srv/veracrypt"));
    }

    #[test]
    fn the_disk_of_the_tests() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        pc.put("/proc/self/mountinfo", "30 1 0:30 / / rw - ext4 /dev/sda1 rw\n31 1 0:31 / /gone rw - ext4 /dev/sdb1 rw\nodd\n");
        let [disk] = &disks(&pc)[..] else { panic!("one disk") };
        assert!(disk.target == "/" && disk.total >= disk.free && (0.0..=1.0).contains(&disk.files_free));
    }

    #[test]
    fn how_full() {
        let full = |size: f64, free: f64, files_free: f64| {
            fullness(&Disk { target: "/".into(), total: (size * GIB) as u64, free: (free * GIB) as u64, files_free })
        };
        for (size, free, level) in [
            (500.0, 60.0, Full::Fine),
            (500.0, 40.0, Full::Nearly),
            (500.0, 3.0, Full::Completely),
            (4000.0, 300.0, Full::Fine),
            (4000.0, 150.0, Full::Nearly),
            (4000.0, 4.0, Full::Completely),
            (100.0, 12.0, Full::Fine),
            (100.0, 9.0, Full::Nearly),
            (100.0, 1.0, Full::Completely),
            (1.0, 0.5, Full::Fine),
            (1.0, 0.01, Full::Completely),
        ] {
            assert_eq!(full(size, free, 1.0), level, "{size} {free}");
        }
        assert_eq!((full(500.0, 300.0, 0.03), full(500.0, 300.0, 0.9)), (Full::Nearly, Full::Fine)); // no room for more files
    }
}
