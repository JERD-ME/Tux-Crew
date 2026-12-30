// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Software RAIDs with mdadm: making one, which erases its drives, changing a drive, checking, stopping and deleting. A RAID of the mainboard is left
//! alone.

use std::fs;

use crew_base::disk::{self, No, Shut};
use crew_base::ended;
use crew_base::raid::{self, LEVELS, Raid, State};

use crate::erase::{RAID, can_make, emptied, let_go, make, parted, settle, unmount, waits, why};
use crate::helper::{CHANGED, Helper, Step, WRONG};

/// raid new <name> <level> <file system, or -> <drive> <its mark> <drive> <its mark>… | raid start |
/// raid add|out <RAID> <its mark> <drive> <its mark, or -> | raid check|stop-check|stop|run|delete <RAID> <its mark>
pub fn raid(h: &mut Helper, words: &[&str]) -> Step {
    h.needs(&["mdadm"])?;
    match *words {
        ["new", name, level, kind, ref drives @ ..] => new(h, name, level, kind, drives),
        ["start"] => {
            let running = || raid::all(&h.pc).iter().filter(|one| one.runs).count();
            let before = running();
            h.run(&["mdadm", "--assemble", "--scan"]);
            settle(h);
            if running() > before { Ok(()) } else { h.end(ended::FAILED, "No RAID was started.") }
        }
        ["add", name, mark, drive, its] => add(h, &chosen(h, name, mark)?, drive, its),
        ["out", name, mark, member, _] => out(h, &chosen(h, name, mark)?, member),
        ["check", name, mark] => {
            let one = chosen(h, name, mark)?;
            if !one.runs || !one.has_spares() || one.is_busy() || one.missing > 0 {
                return h.end(WRONG, "Refused: it can't be checked now.");
            }
            h.step(&["mdadm", "--action=check", &path(&one)])?;
            h.say("The check runs in the background. The PC can be used meanwhile, and a restart of the PC ends it.");
            Ok(())
        }
        ["stop-check", name, mark] => {
            let one = chosen(h, name, mark)?;
            if one.doing != "check" {
                return h.end(WRONG, "Refused: there is no check to stop.");
            }
            h.step(&["mdadm", "--action=idle", &path(&one)])
        }
        ["run", name, mark] => {
            let one = chosen(h, name, mark)?;
            if one.runs {
                return h.end(WRONG, "Refused: it runs already.");
            }
            h.step(&["mdadm", "--run", &path(&one)])
        }
        ["stop", name, mark] => {
            let one = chosen(h, name, mark)?;
            free(h, &one, true)?;
            h.step(&["mdadm", "--stop", &path(&one)])?;
            h.say("The RAID is stopped. Its files are still there: it starts again with the PC, or here.");
            Ok(())
        }
        ["delete", name, mark] => delete(h, &chosen(h, name, mark)?),
        _ => h.unsupported(),
    }
}

fn path(one: &Raid) -> String {
    format!("/dev/{}", one.name)
}

fn chosen(h: &Helper, name: &str, mark: &str) -> Result<Raid, i32> {
    match raid::one(&h.pc, name) {
        None => h.end(WRONG, "Refused: there is no RAID of that name."),
        Some(one) if one.mark != mark => h.end(CHANGED, "This RAID isn't as it was before, so nothing was changed. Rescan first."),
        Some(one) if one.of_board => h.end(WRONG, "Refused: the mainboard has set up this RAID. Change it in the settings of the mainboard."),
        Some(one) => Ok(one),
    }
}

/// Nothing uses it, or only what comes and goes, and that is unmounted. stays: its files do, so a line in fstab may name it, and so may the
/// never-touch list.
fn free(h: &Helper, one: &Raid, stays: bool) -> Step {
    let look = || disk::one(&h.pc, &one.name);
    let Some(disk) = look() else {
        // it doesn't run, so nobody uses it, and nobody can look into it either
        return if stays { Ok(()) } else { unmount(h, &[], &[Shut::default()]) };
    };
    let speaks = |no: &No| !(matches!(no, No::ReadOnly) || stays && matches!(no, No::AtStart(_)));
    if let Some(no) = disk.no.as_ref().filter(|no| speaks(no)) {
        return h.end(WRONG, format!("Refused: {}.", why(no)));
    }
    if stays {
        let_go(h, &disk.places)?
    } else {
        unmount(h, &disk.places, &disk.shut)?
    }
    if look().is_some_and(|disk| !disk.places.is_empty()) { h.end(ended::HELD, crate::erase::IN_USE) } else { Ok(()) }
}

fn new(h: &Helper, name: &str, level: &str, kind: &str, drives: &[&str]) -> Step {
    let Some((_, fewest)) = LEVELS.iter().find(|(one, _)| *one == level) else { return h.end(WRONG, "Refused: that isn't a kind of RAID.") };
    let pairs: Vec<(&str, &str)> = drives.chunks_exact(2).map(|two| (two[0], two[1])).collect();
    if !raid::is_name(name) || !drives.len().is_multiple_of(2) {
        return h.end(WRONG, "Refused: that can't be its name.");
    }
    if h.pc.path(format!("/dev/md/{name}")).symlink_metadata().is_ok() {
        return h.end(WRONG, "Refused: there is a RAID of that name already.");
    }
    if pairs.len() < *fewest {
        return h.end(WRONG, format!("Refused: this kind needs at least {fewest} drives."));
    }
    if kind != "-" {
        can_make(h, kind, &name[..name.len().min(12)])?;
    }
    h.needs(&["sfdisk"])?;
    // all are looked at before the first one is erased
    let mut all: Vec<String> = vec![];
    for (drive, mark) in &pairs {
        let disk = crate::erase::chosen(h, drive, mark)?;
        if disk.name.starts_with("md") || disk.size < disk::SMALLEST {
            return h.end(WRONG, "Refused: one of them is too small, or a RAID itself.");
        }
        if all.contains(&disk.drive) {
            return h.end(WRONG, "Refused: two of them are on the same drive. When it breaks, both are gone.");
        }
        all.push(disk.drive);
    }
    let mut parts: Vec<String> = vec![];
    for (drive, mark) in &pairs {
        emptied(h, drive, mark)?;
    }
    for (drive, mark) in &pairs {
        match emptied(h, drive, mark).and_then(|disk| parted(h, &disk, RAID)) {
            Ok(part) => parts.push(format!("/dev/{part}")),
            Err(code) if parts.is_empty() => return Err(code),
            Err(code) => return h.end(code, format!("There is no RAID, but these are erased already: {}.", parts.join(", "))),
        }
    }
    let (link, level_word, count) = (format!("/dev/md/{name}"), format!("--level={level}"), format!("--raid-devices={}", parts.len()));
    let mut cmd = vec!["mdadm", "--create", &link, "--run", "--metadata=1.2", &level_word, &count];
    if level != "0" {
        cmd.push("--bitmap=internal"); // after a crash, only what was being written has to be compared again
    }
    cmd.extend(parts.iter().map(String::as_str));
    if !h.run(&cmd) {
        return h.end(ended::FAILED, format!("There is no RAID, but these are erased already: {}.", parts.join(", ")));
    }
    settle(h);
    let real = || fs::read_link(h.pc.path(&link)).ok().and_then(|to| Some(to.file_name()?.to_str()?.to_string()));
    if !waits(&|| real().is_some_and(|one| raid::one(&h.pc, &one).is_some())) {
        return h.end(ended::FAILED, "mdadm made the RAID, but the PC doesn't show it. Look again after the next start of the PC.");
    }
    if kind != "-" && make(h, &format!("/dev/{}", real().unwrap_or_default()), kind, &name[..name.len().min(12)]).is_err() {
        return h.end(ended::FAILED, "The RAID is there, but it has no file system yet.");
    }
    h.say(match level {
        "0" => "The RAID is ready. When one of its drives breaks, all files on it are gone, so keep a backup.",
        _ => "The RAID can be used now. Its drives are still being compared in the background, which can take hours.",
    });
    Ok(())
}

fn add(h: &Helper, one: &Raid, drive: &str, mark: &str) -> Step {
    if !one.runs || !one.has_spares() {
        return h.end(WRONG, "Refused: this RAID can't take another drive.");
    }
    let disk = crate::erase::chosen(h, drive, mark)?;
    let bare = one.is_bare(&h.pc);
    if !one.has_room_on(&disk, bare) {
        return h.end(WRONG, "Refused: it is smaller than the others in this RAID.");
    }
    if one.members.iter().any(|member| disk::one(&h.pc, &member.name).is_some_and(|other| other.drive == disk.drive)) {
        return h.end(WRONG, "Refused: this drive belongs to the RAID already.");
    }
    let disk = emptied(h, drive, mark)?;
    let part = if bare && disk.whole {
        let path = format!("/dev/{}", disk.name);
        h.step(&["wipefs", "--all", &path])?;
        path
    } else {
        format!("/dev/{}", parted(h, &disk, RAID)?)
    };
    h.step(&["mdadm", &path(one), "--add", &part])?;
    h.say(match one.missing {
        0 => "It is a spare now: the RAID takes it by itself when another one breaks.",
        _ => "The RAID fills it with data now, which can take hours. The PC can be used meanwhile.",
    });
    Ok(())
}

fn out(h: &Helper, one: &Raid, member: &str) -> Step {
    if !one.runs {
        return h.end(WRONG, "Refused: the RAID doesn't run.");
    }
    if !one.can_go(member) {
        return h.end(WRONG, "Refused: without this drive, files of the RAID would be gone.");
    }
    // one that was unplugged has no file any more, and mdadm only takes the kernel's name for it
    let (raid, is_there) = (path(one), h.pc.exists(format!("/dev/{member}")));
    let drive = if is_there { format!("/dev/{member}") } else { member.to_string() };
    if one.members.iter().any(|m| m.name == member && m.state != State::Broken) {
        h.step(&["mdadm", &raid, "--fail", &drive])?;
    }
    // it is still busy for a moment
    let gone = (0..5).any(|turn| {
        if turn > 0 {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        h.run(&["mdadm", &raid, "--remove", &drive])
    });
    if !gone {
        return h.end(ended::FAILED, "The RAID still holds it. Try again in a moment.");
    }
    if is_there && !h.run(&["mdadm", "--zero-superblock", &drive]) {
        h.say("It still says of itself that it belongs to the RAID.");
    }
    h.say("The drive doesn't belong to the RAID any more.");
    Ok(())
}

fn delete(h: &Helper, one: &Raid) -> Step {
    free(h, one, false)?;
    h.step(&["mdadm", "--stop", &path(one)])?;
    settle(h);
    let members: Vec<String> = one.members.iter().map(|member| format!("/dev/{}", member.name)).filter(|path| h.pc.exists(path)).collect();
    let cmd: Vec<&str> = ["mdadm", "--zero-superblock"].into_iter().chain(members.iter().map(String::as_str)).collect();
    if !members.is_empty() && !h.run(&cmd) {
        return h.end(ended::FAILED, "The RAID is stopped, but not all of its drives could be cleared.");
    }
    h.say("The RAID is gone, and its drives are free.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;
    use crew_base::stick::made_up as drives;

    /// sda has the system, sdb to sde are free.
    fn bench() -> Bench {
        let b = Bench::new();
        for (n, name) in ["sda", "sdb", "sdc", "sdd", "sde"].iter().enumerate() {
            drives::drive(&b.pc, name, &format!("ata{n}"), 60_062_500, 1);
            b.pc.put(&format!("/dev/{name}"), "");
            b.pc.put(&format!("/dev/{name}1"), "");
        }
        b.tells(&["mkfs.ext4", "mount", "umount", "sfdisk"]);
        let link = b.pc.path("/dev/md");
        fs::create_dir_all(&link).unwrap();
        let folder = b.pc.path("/sys/block/md127/md");
        b.program(
            "mdadm",
            &format!(
                "echo \"RAN mdadm $*\"; [ \"$1\" = --create ] || exit 0; /bin/mkdir -p {0}; echo clean >{0}/array_state; /bin/ln -s ../md127 {1}/Files",
                folder.display(),
                link.display()
            ),
        );
        b
    }

    fn pair(b: &Bench, name: &str) -> String {
        format!("{name} {}", disk::one(&b.pc, name).unwrap().mark)
    }

    fn mark(b: &Bench) -> String {
        raid::one(&b.pc, "md0").unwrap().mark
    }

    #[test]
    fn a_new_one() {
        let b = bench();
        let line = format!("raid new Files 1 ext4 {} {}", pair(&b, "sdb"), pair(&b, "sdc1"));
        assert_eq!(b.helper().act(&line), Ok(()));
        assert_eq!(
            b.said().lines().collect::<Vec<_>>(),
            [
                "RAN sfdisk --wipe always --wipe-partitions always /dev/sdb",
                "RAN mdadm --create /dev/md/Files --run --metadata=1.2 --level=1 --raid-devices=2 --bitmap=internal /dev/sdb1 /dev/sdc1",
                "RAN mkfs.ext4 -F -q -L Files /dev/md127",
                "The RAID can be used now. Its drives are still being compared in the background, which can take hours.",
            ]
        );
    }

    #[test]
    fn what_is_refused_before_anything_is_erased() {
        let b = bench();
        let mut h = b.helper();
        let (one, two, three) = (pair(&b, "sdb"), pair(&b, "sdc"), pair(&b, "sdd"));
        for (line, why) in [
            (format!("raid new Files 5 ext4 {one} {two}"), "at least 3 drives"),
            (format!("raid new Files 1 ext4 {one}"), "at least 2 drives"),
            (format!("raid new Files 1 ext4 {one} {}", pair(&b, "sdb1")), "two of them are on the same drive"),
            (format!("raid new Files 1 ext4 {one} {}", pair(&b, "sda")), "the system uses it"),
            (format!("raid new Files 1 ext4 {one} {}", two.replace("sdc", "sde")), "Another drive is in its place"),
            (format!("raid new ../x 1 ext4 {one} {two}"), "that can't be its name"),
            (format!("raid new Files 2 ext4 {one} {two}"), "that isn't a kind of RAID"),
            (format!("raid new Files 1 xfs {one} {two}"), "The program mkfs.xfs isn't there"),
        ] {
            assert!(h.act(&line).is_err(), "{line}");
            let said = b.said();
            assert!(said.contains(why) && !said.contains("RAN"), "{why}: {said}");
        }
        raid::made_up::raid(&b.pc, "md0", "raid1", 2, &[("sdc1", "in_sync"), ("sde1", "in_sync")]);
        assert_eq!(h.act(&format!("raid new Files 1 ext4 {one} {two}")), Err(WRONG));
        assert_eq!(b.said(), "Refused: it belongs to the RAID md0.\n");
        assert_eq!(h.act(&format!("raid new Files 1 ext4 {one} {three}")), Ok(()));
    }

    #[test]
    fn a_drive_is_changed() {
        let b = bench();
        let mut h = b.helper();
        raid::made_up::raid(&b.pc, "md0", "raid1", 2, &[("sdb1", "in_sync"), ("sdc1", "faulty")]);
        assert_eq!(h.act(&format!("raid out md0 {} sdb1 -", mark(&b))), Err(WRONG));
        assert_eq!(b.said(), "Refused: without this drive, files of the RAID would be gone.\n");
        assert_eq!(h.act(&format!("raid out md0 {} sdc1 -", mark(&b))), Ok(()));
        assert_eq!(
            b.said(),
            "RAN mdadm /dev/md0 --remove /dev/sdc1\nRAN mdadm --zero-superblock /dev/sdc1\nThe drive doesn't belong to the RAID any more.\n"
        );
        assert_eq!(h.act(&format!("raid add md0 {} {}", mark(&b), pair(&b, "sdd"))), Ok(()));
        assert!(b.said().contains("RAN mdadm /dev/md0 --add /dev/sdd1\nThe RAID fills it with data now"));
        for (drive, why) in [("sdb1", "it belongs to the RAID md0"), ("sda", "the system uses it")] {
            assert_eq!(h.act(&format!("raid add md0 {} {}", mark(&b), pair(&b, drive))), Err(WRONG));
            assert!(b.said().contains(why));
        }
        let old = mark(&b);
        raid::made_up::raid(&b.pc, "md0", "raid1", 3, &[("sdb1", "in_sync"), ("sdc1", "in_sync"), ("sdd1", "in_sync")]);
        assert_eq!(h.act(&format!("raid out md0 {old} sdb1 -")), Err(CHANGED));
        b.said();
        assert_eq!(h.act(&format!("raid out md0 {} sdb1 -", mark(&b))), Ok(()));
        assert!(b.said().starts_with("RAN mdadm /dev/md0 --fail /dev/sdb1\nRAN mdadm /dev/md0 --remove /dev/sdb1\n"));
    }

    /// mdadm knows a drive that was unplugged only by the kernel's name for it.
    #[test]
    fn a_drive_that_is_gone() {
        let b = bench();
        raid::made_up::raid(&b.pc, "md0", "raid1", 3, &[("sdb1", "in_sync"), ("sdc1", "in_sync"), ("sdx1", "in_sync")]);
        assert_eq!(b.helper().act(&format!("raid out md0 {} sdx1 -", mark(&b))), Ok(()));
        assert_eq!(b.said(), "RAN mdadm /dev/md0 --fail sdx1\nRAN mdadm /dev/md0 --remove sdx1\nThe drive doesn't belong to the RAID any more.\n");
    }

    #[test]
    fn one_that_is_a_little_too_small() {
        let b = bench();
        raid::made_up::raid(&b.pc, "md0", "raid1", 2, &[("sdb1", "in_sync")]);
        // what it uses of each drive, and the room before that
        let each = 60_062_500 / 2 - 4096;
        b.pc.put("/sys/block/md0/md/component_size", format!("{each}\n"));
        b.pc.put("/sys/block/md0/md/dev-sdb1/offset", "264192\n");
        assert_eq!(b.helper().act(&format!("raid add md0 {} {}", mark(&b), pair(&b, "sdd"))), Err(WRONG));
        assert_eq!(b.said(), "Refused: it is smaller than the others in this RAID.\n");
    }

    /// Nothing is deleted by that.
    #[test]
    fn the_never_touch_list_doesnt_keep_it_running() {
        let b = bench();
        let mut h = b.helper();
        raid::made_up::raid(&b.pc, "md0", "raid1", 2, &[("sdb1", "in_sync"), ("sdc1", "in_sync")]);
        h.act(&format!("keep {}", crate::testing::words(&["f/run/media/alex/A/photos"]))).unwrap();
        let mounted = || drives::mounts(&b.pc, &[("9:0", "/dev/md0", "/run/media/alex/A")]);
        b.program(
            "umount",
            &format!("echo \"RAN umount $*\"; echo '22 1 8:1 / / rw - ext4 /dev/sda1 rw' >{}", b.pc.path("/proc/self/mountinfo").display()),
        );
        mounted();
        assert_eq!(h.act(&format!("raid delete md0 {}", mark(&b))), Err(ended::KEPT));
        assert_eq!(h.act(&format!("raid stop md0 {}", mark(&b))), Ok(()), "{}", b.said());
        assert!(b.said().contains("RAN umount /run/media/alex/A\nRAN mdadm --stop /dev/md0\n"));
    }

    #[test]
    fn one_that_was_there_but_didnt_run() {
        let b = bench();
        raid::made_up::raid(&b.pc, "md0", "raid1", 2, &[("sdb1", "in_sync")]);
        b.pc.put("/sys/block/md0/md/array_state", "inactive\n");
        assert_eq!(b.helper().act("raid start"), Err(ended::FAILED));
        b.program("mdadm", &format!("echo clean >'{}'", b.pc.path("/sys/block/md0/md/array_state").display()));
        assert_eq!(b.helper().act("raid start"), Ok(()));
    }

    #[test]
    fn checked_stopped_and_deleted() {
        let b = bench();
        let mut h = b.helper();
        raid::made_up::raid(&b.pc, "md0", "raid1", 2, &[("sdb1", "in_sync"), ("sdc1", "in_sync")]);
        assert_eq!(h.act(&format!("raid check md0 {}", mark(&b))), Ok(()));
        assert!(b.said().starts_with("RAN mdadm --action=check /dev/md0\n"));
        assert_eq!(h.act(&format!("raid stop-check md0 {}", mark(&b))), Err(WRONG));
        b.pc.put("/sys/block/md0/md/sync_action", "check\n");
        assert_eq!(h.act(&format!("raid stop-check md0 {}", mark(&b))), Ok(()));
        b.said();
        // in use by the system
        drives::mounts(&b.pc, &[("9:0", "/dev/md0", "/srv/files")]);
        for how in ["stop", "delete"] {
            assert_eq!(h.act(&format!("raid {how} md0 {}", mark(&b))), Err(WRONG));
            assert_eq!(b.said(), "Refused: the system uses it, at /srv/files.\n");
        }
        drives::mounts(&b.pc, &[]);
        b.pc.put("/etc/fstab", "/dev/md0 /srv/files ext4 nofail\n");
        assert_eq!(h.act(&format!("raid delete md0 {}", mark(&b))), Err(WRONG));
        assert_eq!(h.act(&format!("raid stop md0 {}", mark(&b))), Ok(()));
        b.pc.put("/etc/fstab", "");
        b.said();
        assert_eq!(h.act(&format!("raid delete md0 {}", mark(&b))), Ok(()));
        assert_eq!(
            b.said(),
            "RAN mdadm --stop /dev/md0\nRAN mdadm --zero-superblock /dev/sdb1 /dev/sdc1\nThe RAID is gone, and its drives are free.\n"
        );
        // one that doesn't run has no size, but can still go
        b.pc.put("/sys/block/md0/size", "0\n");
        b.pc.put("/sys/block/md0/md/array_state", "inactive\n");
        assert_eq!(h.act(&format!("raid run md0 {}", mark(&b))), Ok(()));
        assert_eq!(h.act(&format!("raid delete md0 {}", mark(&b))), Ok(()));
        b.pc.put("/sys/block/md0/md/metadata_version", "external:/md127/0\n");
        b.said();
        assert_eq!(h.act(&format!("raid delete md0 {}", mark(&b))), Err(WRONG));
        assert!(b.said().contains("the mainboard has set up this RAID"));
    }
}
