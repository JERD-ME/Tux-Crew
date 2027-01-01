// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Checks that an SSD is told regularly which space is free. That is called trim. It keeps the disk fast and makes it last longer.
//!
//! It can happen all the time, with a mount option, or once a week, with a timer that most systems bring along.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::files::{mount_table, real_path};
use crate::pc::Pc;
use crate::report::Report;
use crate::step::Mark;
use crate::system::has_systemd;
use crate::text::bytes_without_escapes;
use crate::tr;

const KINDS: [&str; 8] = ["ext3", "ext4", "btrfs", "xfs", "f2fs", "jfs", "bcachefs", "nilfs2"];

fn read(path: &Path) -> String {
    fs::read(path).map(|bytes| String::from_utf8_lossy(&bytes).trim().to_string()).unwrap_or_default()
}

fn names_in(folder: &Path) -> Vec<String> {
    crate::pc::in_folder(folder).iter().filter_map(|p| Some(p.file_name()?.to_string_lossy().into_owned())).collect()
}

/// The name that the kernel gives to a device. /dev/mapper/home is a link to dm-0 on most systems, but not on all.
fn block_name(pc: &Pc, source: &Path) -> String {
    let source_text = source.to_string_lossy();
    if let Some(name) = source_text.strip_prefix("/dev/mapper/") {
        let class = pc.path("/sys/class/block");
        let known = names_in(&class).into_iter().filter(|n| n.starts_with("dm-")).find(|n| read(&class.join(n).join("dm/name")) == name);
        if let Some(found) = known {
            return found;
        }
    }
    let real = fs::canonicalize(pc.path(source)).ok().and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned()));
    real.unwrap_or_else(|| source_text.strip_prefix("/dev/").unwrap_or(&source_text).to_string()).replace('/', "!")
}

/// Its folder with the settings. A partition has none of its own, only its disk does.
fn device(pc: &Pc, name: &str) -> PathBuf {
    let folder = real_path(&pc.path("/sys/class/block").join(name));
    match folder.parent() {
        Some(disk) if folder.join("partition").exists() => disk.into(),
        _ => folder,
    }
}

fn takes_trim(pc: &Pc, name: &str) -> bool {
    !matches!(&read(&device(pc, name).join("queue/discard_max_bytes"))[..], "" | "0")
}

/// This device and those under it, if it is an encrypted or joined one, down to the disks.
fn with_those_below(pc: &Pc, name: &str) -> Vec<String> {
    let (mut found, mut at) = (vec![name.to_string()], 0);
    while let Some(name) = found.get(at) {
        let below = names_in(&device(pc, name).join("slaves"));
        for n in below {
            if !found.contains(&n) {
                found.push(n);
            }
        }
        at += 1;
    }
    found
}

pub(crate) fn is_ssd(pc: &Pc, name: &str) -> bool {
    with_those_below(pc, name).iter().any(|n| read(&device(pc, n).join("queue/rotational")) == "0" && takes_trim(pc, n))
}

fn encrypted(pc: &Pc, name: &str) -> bool {
    with_those_below(pc, name).iter().any(|n| read(&device(pc, n).join("dm/uuid")).starts_with("CRYPT-"))
}

/// What the timer trims: only what is in fstab. When nothing is in there, it takes everything that is mounted, and this is empty.
fn weekly_places(pc: &Pc) -> HashSet<PathBuf> {
    let table = fs::read(pc.path("/etc/fstab")).unwrap_or_default();
    let mut found = HashSet::new();
    for row in table.split(|b| *b == b'\n') {
        let words: Vec<&[u8]> = row.split(u8::is_ascii_whitespace).filter(|w| !w.is_empty()).collect();
        if let [source, place, _, ..] = words[..]
            && !source.starts_with(b"#")
            && place.starts_with(b"/")
        {
            let place = PathBuf::from(OsStr::from_bytes(&bytes_without_escapes(place)));
            found.insert(pc.shown(&real_path(&pc.path(&place)))); // /home can be a link to /var/home
            found.insert(place);
        }
    }
    found
}

/// Where a file system of an SSD is mounted.
#[derive(Debug, Clone, PartialEq)]
struct Place {
    place: PathBuf,
    kind: String,
    /// Its device.
    name: String,
    /// It is trimmed all the time.
    always: bool,
    /// The weekly run covers it.
    covered: bool,
}

fn places(pc: &Pc) -> Vec<Place> {
    let listed = weekly_places(pc);
    let mut found: Vec<Place> = vec![];
    for m in mount_table(pc) {
        if !KINDS.contains(&&m.kind[..]) || !m.source.starts_with("/dev") || m.read_only {
            continue;
        }
        let name = block_name(pc, &m.source);
        let covered = listed.is_empty() || listed.contains(&m.place);
        if let Some(known) = found.iter_mut().find(|p| p.name == name) {
            known.covered |= covered; // one file system can be mounted in several places
        } else if is_ssd(pc, &name) {
            let always = m.options.split(',').any(|o| o == "discard" || o.starts_with("discard="));
            found.push(Place { place: m.place, kind: m.kind, name, always, covered });
        }
    }
    found
}

pub fn check(pc: &Pc) -> Option<Report> {
    let disks = places(pc);
    if disks.is_empty() {
        return None;
    }
    let show = ["systemctl", "show", "fstrim.timer", "-p", "LoadState,UnitFileState,ActiveState,LastTriggerUSec"];
    let said = if has_systemd(pc) { pc.run_for(10.0, show).1 } else { String::new() };
    let timer: HashMap<&str, &str> = said.lines().filter_map(|line| line.split_once('=')).collect();
    let weekly = timer.get("ActiveState") == Some(&"active");
    let mut lines = vec![tr!("Trim tells an SSD which space is free. That keeps it fast and makes it last longer."), String::new()];
    let (mut held, mut missing, mut apart) = (vec![], vec![], vec![]);
    let (mut by_encryption, mut by_other) = (false, false);
    for d in &disks {
        let place = d.place.display().to_string();
        let how = if !takes_trim(pc, &d.name) {
            held.push(place.clone());
            let crypt = encrypted(pc, &d.name);
            (by_encryption, by_other) = (by_encryption || crypt, by_other || !crypt);
            if crypt { tr!("held back by the disk encryption") } else { tr!("held back by a layer between the file system and the disk") }
        } else if d.always {
            tr!("all the time")
        } else if weekly && d.covered {
            tr!("once a week")
        } else if weekly {
            apart.push(place.clone());
            tr!("not by the weekly run, which only knows what is in /etc/fstab")
        } else {
            missing.push(place.clone());
            tr!("not turned on")
        };
        lines.push(format!("{place} ({}): {how}", d.kind));
    }
    if let Some(last) = timer.get("LastTriggerUSec").filter(|last| weekly && !last.is_empty() && **last != "n/a") {
        lines.push(tr!("Last weekly run: {last}", last));
    }
    let mut suggest = None;
    if !missing.is_empty() {
        if timer.get("LoadState") == Some(&"loaded") {
            suggest = Some("trim");
        } else if pc.have("fstrim") {
            suggest = Some("trim-now");
            lines.extend([
                String::new(),
                tr!(
                    "This system has no timer for it. The fix does it once. Your system may also do it with a job of its own, which can't be seen from here."
                ),
            ]);
        }
    }
    if by_encryption {
        lines.extend([
            String::new(),
            tr!("An encrypted disk only passes trim on when that was allowed. It lets someone who has the disk see how much of it is in use, \
                 so this app doesn't change it. If that is fine with you: \"cryptsetup refresh --allow-discards --persistent NAME\" for LUKS 2, \
                 or the option \"discard\" in /etc/crypttab."),
        ]);
    }
    let only = |some: &[String]| if some.len() < disks.len() { tr!(" for {names}", names = some.join(", ")) } else { String::new() };
    let (mark, words) = if !missing.is_empty() {
        (if suggest == Some("trim") { Mark::Warn } else { Mark::Info }, tr!("Not turned on") + &only(&missing))
    } else if !held.is_empty() {
        let words = match (by_encryption, by_other) {
            (true, false) => tr!("The disk encryption holds it back"),
            _ => tr!("Something between the file system and the disk holds it back, such as a RAID"),
        };
        (Mark::Info, words + &only(&held))
    } else if !apart.is_empty() {
        suggest = pc.have("fstrim").then_some("trim-now");
        (Mark::Info, tr!("On, once a week, but not for {names}", names = apart.join(", ")))
    } else if disks.iter().all(|d| d.always) {
        (Mark::Ok, tr!("On, all the time"))
    } else {
        (Mark::Ok, tr!("On, once a week"))
    };
    Some(Report::new(tr!("SSD trim"), mark, words).details(lines.join("\n")).suggest(suggest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct Disks {
        pc: Pc,
        rows: String,
        _folder: tempfile::TempDir,
    }

    impl Disks {
        fn new() -> Disks {
            let folder = tempfile::tempdir().unwrap();
            let pc = Pc::pretend(&fs::canonicalize(folder.path()).unwrap()).programs(&[("fstrim", 0, "")]);
            pc.put("/run/systemd/system/x", "");
            fs::create_dir_all(pc.path("/sys/class/block")).unwrap();
            Disks { pc, rows: String::new(), _folder: folder }
        }

        /// A disk with these partitions. on: what an encrypted one is on.
        fn disk(&self, name: &str, parts: &[&str], discard: u64, spins: bool, on: &[&str]) {
            let (real, block) = (format!("/sys/devices/{name}"), self.pc.path("/sys/class/block"));
            self.pc.put(&format!("{real}/queue/discard_max_bytes"), format!("{discard}\n"));
            self.pc.put(&format!("{real}/queue/rotational"), format!("{}\n", u8::from(spins)));
            let real = self.pc.path(real);
            fs::create_dir(real.join("slaves")).unwrap();
            for s in on {
                symlink(block.join(s), real.join("slaves").join(s)).unwrap();
            }
            symlink(&real, block.join(name)).unwrap();
            for part in parts {
                fs::create_dir(real.join(part)).unwrap();
                fs::write(real.join(part).join("partition"), "1").unwrap();
                symlink(real.join(part), block.join(part)).unwrap();
            }
        }
        fn ssd(&self, name: &str, parts: &[&str]) {
            self.disk(name, parts, 1 << 31, false, &[]);
        }

        fn mount(&mut self, place: &str, kind: &str, source: &str, options: &str) {
            let (how, options) = options.strip_prefix("ro ").map_or(("rw", options), |rest| ("ro", rest));
            self.rows += &format!("30 1 0:30 / {place} {how},relatime shared:1 - {kind} {source} {options}\n");
        }

        fn timer(&mut self, state: &str, active: &str) {
            let said = format!("LoadState=loaded\nUnitFileState={state}\nActiveState={active}\nLastTriggerUSec=Mon 2026-12-21 00:12:03 UTC");
            self.pc = self.pc.clone().programs(&[("fstrim", 0, ""), ("systemctl show fstrim.timer", 0, &said)]);
        }

        fn check(&self) -> Option<Report> {
            self.pc.put("/proc/self/mountinfo", &self.rows);
            check(&self.pc)
        }
        /// The mark, the summary and the fix.
        fn says(&self) -> (Mark, String, String) {
            let r = self.check().unwrap();
            (r.status, r.summary, r.suggest.into_iter().collect())
        }
    }

    fn says(mark: Mark, summary: &str, fix: &str) -> (Mark, String, String) {
        (mark, summary.into(), fix.into())
    }

    #[test]
    fn nothing_to_say_without_an_ssd() {
        let mut d = Disks::new();
        d.disk("sda", &["sda1"], 0, true, &[]);
        d.mount("/", "ext4", "/dev/sda1", "rw");
        assert!(d.check().is_none());
    }

    #[test]
    fn the_weekly_timer() {
        let mut d = Disks::new();
        d.ssd("nvme0n1", &["nvme0n1p2"]);
        d.mount("/", "ext4", "/dev/nvme0n1p2", "rw");
        d.timer("enabled", "active");
        assert_eq!(d.says(), says(Mark::Ok, "On, once a week", ""));
        assert!(d.check().unwrap().details.contains("2026-12-21"));
        d.timer("enabled", "inactive"); // turned on, but it doesn't run
        assert_eq!(d.says(), says(Mark::Warn, "Not turned on", "trim"));
    }

    #[test]
    fn all_the_time() {
        for (options, summary) in [("rw,ssd,discard=async,space_cache=v2", "On, all the time"), ("rw,nodiscard", "Not turned on")] {
            let mut d = Disks::new();
            d.ssd("nvme0n1", &["nvme0n1p2"]);
            d.mount("/", "btrfs", "/dev/nvme0n1p2", options);
            d.timer("disabled", "inactive");
            assert_eq!(d.says().1, summary);
        }
    }

    #[test]
    fn off() {
        let mut d = Disks::new();
        d.ssd("nvme0n1", &["nvme0n1p2"]);
        d.disk("sda", &["sda1"], 0, true, &[]);
        d.mount("/", "ext4", "/dev/nvme0n1p2", "rw");
        d.mount("/data", "ext4", "/dev/sda1", "rw");
        d.timer("disabled", "inactive");
        assert_eq!(d.says(), says(Mark::Warn, "Not turned on", "trim"));
        assert!(!d.check().unwrap().details.contains("/data"));
    }

    #[test]
    fn off_for_one_of_two() {
        let mut d = Disks::new();
        d.ssd("nvme0n1", &["nvme0n1p2", "nvme0n1p3"]);
        d.mount("/", "btrfs", "/dev/nvme0n1p2", "rw,discard=async");
        d.mount("/games", "ext4", "/dev/nvme0n1p3", "rw");
        d.timer("disabled", "inactive");
        assert_eq!(d.says().1, "Not turned on for /games");
    }

    #[test]
    fn a_raid_that_holds_it_back() {
        let mut d = Disks::new();
        d.ssd("nvme0n1", &["nvme0n1p2"]);
        d.disk("md0", &[], 0, false, &["nvme0n1p2"]);
        d.mount("/", "ext4", "/dev/md0", "rw");
        d.timer("enabled", "active");
        let said = d.check().unwrap();
        assert_eq!((said.status, &said.summary[..]), (Mark::Info, "Something between the file system and the disk holds it back, such as a RAID"));
        assert!(!said.details.contains("cryptsetup") && said.details.contains("held back by a layer"), "{}", said.details);
    }

    #[test]
    fn encrypted_disks() {
        for (discard, wanted) in [(0, says(Mark::Info, "The disk encryption holds it back", "")), (1 << 31, says(Mark::Ok, "On, once a week", ""))] {
            let mut d = Disks::new();
            d.ssd("nvme0n1", &["nvme0n1p2"]);
            d.disk("dm-0", &[], discard, false, &["nvme0n1p2"]);
            d.pc.put("/sys/class/block/dm-0/dm/name", "luks-home\n");
            d.pc.put("/sys/class/block/dm-0/dm/uuid", "CRYPT-LUKS2-abc-luks-home\n");
            d.mount("/", "ext4", "/dev/mapper/luks-home", "rw");
            d.timer("enabled", "active");
            assert_eq!(d.says(), wanted);
            assert_eq!(d.check().unwrap().details.contains("allow-discards"), discard == 0);
        }
    }

    #[test]
    fn devices_that_are_on_each_other() {
        let mut d = Disks::new();
        d.disk("dm-0", &[], 0, true, &["dm-1"]);
        d.disk("dm-1", &[], 0, true, &["dm-0"]);
        d.mount("/", "ext4", "/dev/dm-0", "rw");
        assert!(d.check().is_none());
    }

    #[test]
    fn without_systemd_it_can_be_done_by_hand() {
        let mut d = Disks::new();
        d.ssd("nvme0n1", &["nvme0n1p2"]);
        d.mount("/", "ext4", "/dev/nvme0n1p2", "rw");
        d.timer("enabled", "active");
        fs::remove_dir_all(d.pc.path("/run/systemd")).unwrap();
        assert_eq!(d.says(), says(Mark::Info, "Not turned on", "trim-now"));
        d.pc = d.pc.clone().programs(&[]);
        assert_eq!(d.says(), says(Mark::Info, "Not turned on", ""));
    }

    #[test]
    fn read_only_and_odd_places_are_left_out() {
        let mut d = Disks::new();
        d.ssd("nvme0n1", &["nvme0n1p2"]);
        d.ssd("loop0", &[]);
        d.mount("/snap/core/1", "squashfs", "/dev/loop0", "rw");
        d.mount("/media/stick", "ext4", "/dev/nvme0n1p2", "ro rw");
        d.mount("/odd", "ext4", "/dev/gone", "rw");
        assert!(d.check().is_none());
    }

    /// The timer only trims what is in fstab, and a disk that the desktop mounts isn't.
    #[test]
    fn a_disk_that_the_weekly_run_does_not_know() {
        let mut d = Disks::new();
        d.ssd("sda", &[]);
        d.ssd("sdb", &[]);
        d.mount("/", "ext4", "/dev/sda", "rw");
        d.mount("/run/media/alex/My\\040Games", "ext4", "/dev/sdb", "rw");
        d.timer("enabled", "active");
        d.pc.put("/etc/fstab", "UUID=1 / ext4 defaults 0 1\n");
        assert_eq!(d.says(), says(Mark::Info, "On, once a week, but not for /run/media/alex/My Games", "trim-now"));
        assert!(d.check().unwrap().details.contains("/ (ext4): once a week"));
        d.pc.put("/etc/fstab", "UUID=1 / ext4 defaults 0 1\nLABEL=x /run/media/alex/My\\040Games ext4 defaults 0 2\n");
        assert_eq!(d.says().0, Mark::Ok);
        d.pc.put("/etc/fstab", "# nothing\n\n");
        assert_eq!(d.says().0, Mark::Ok);
        // the other name of a folder, as /home is for /var/home on systems that update as one image
        fs::create_dir_all(d.pc.path("/real/disk")).unwrap();
        symlink("real/disk", d.pc.path("/other")).unwrap();
        d.rows.clear();
        d.mount("/", "ext4", "/dev/sda", "rw");
        d.mount("/real/disk", "ext4", "/dev/sdb", "rw");
        assert_eq!(d.says().0, Mark::Ok);
        d.pc.put("/etc/fstab", "UUID=1 / ext4 defaults 0 1\nLABEL=x /other ext4 defaults 0 2\n");
        assert_eq!(d.says().0, Mark::Ok);
    }
}
