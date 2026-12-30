// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The software RAIDs of this PC, as the kernel describes them, and what may be done with each. The window shows what this says, and the admin helper
//! goes by the same rules again.

use std::path::Path;

use crate::base64;
use crate::disk::{self, Disk, names_in, word};
use crate::pc::Pc;

/// The action of the admin helper.
pub const ACTION: &str = "raid";

/// The kinds that can be made here, each with the fewest drives that it needs.
pub const LEVELS: [(&str, usize); 5] = [("1", 2), ("5", 3), ("6", 4), ("10", 4), ("0", 2)];

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Raid {
    /// Such as "md0".
    pub name: String,
    /// Another one has another mark, and so has the same one after a change.
    pub mark: String,
    /// Such as "raid1".
    pub level: String,
    /// It gives its files out.
    pub runs: bool,
    /// How many drives belong to it.
    pub drives: usize,
    pub missing: usize,
    /// How much of each drive it uses, in bytes.
    pub each: u64,
    /// The room before that on its drives, for its own notes.
    pub before: u64,
    pub members: Vec<Member>,
    /// "idle", "check", "resync", "recover", "repair", "reshape", "frozen".
    pub doing: String,
    /// The mainboard has set it up, before Linux starts.
    pub of_board: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Member {
    /// Such as "sdb1".
    pub name: String,
    pub state: State,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum State {
    /// It has all its data.
    #[default]
    Whole,
    /// It waits until another one breaks, or is being filled.
    Spare,
    /// What is written goes through it first. Without it, the RAID takes nothing more.
    Journal,
    Broken,
}

impl Raid {
    /// How many more drives it can lose before its files are gone.
    pub fn can_lose(&self) -> usize {
        let all = match self.level.as_str() {
            "raid1" => self.drives.saturating_sub(1),
            "raid4" | "raid5" | "raid10" => 1, // some of the kind 10 can lose more, but not any two
            "raid6" => 2,
            _ => 0,
        };
        all.saturating_sub(self.missing)
    }

    pub fn has_spares(&self) -> bool {
        self.level.starts_with("raid") && self.level != "raid0"
    }

    pub fn is_busy(&self) -> bool {
        !["idle", "frozen", ""].contains(&self.doing.as_str())
    }

    /// Can this one be taken out, with all files still there? As long as the RAID doesn't run, the kernel doesn't say which ones have data.
    pub fn can_go(&self, member: &str) -> bool {
        let free = |state| match state {
            State::Whole => !self.is_busy() && self.can_lose() > 0,
            State::Journal => false,
            State::Spare | State::Broken => true,
        };
        self.runs && self.members.iter().any(|one| one.name == member && free(one.state))
    }

    /// Does it have whole drives, without a table of partitions?
    pub fn is_bare(&self, pc: &Pc) -> bool {
        !self.members.is_empty() && self.members.iter().all(|one| disk::one(pc, &one.name).is_some_and(|disk| disk.whole))
    }

    /// Is there enough room on this one? bare: it goes in without a table of partitions.
    pub fn has_room_on(&self, disk: &Disk, bare: bool) -> bool {
        // sfdisk leaves the first MiB free, and has a copy of the table behind the last whole one
        let part = || ((disk.size / 512).saturating_sub(40) / 2048).saturating_sub(1) << 20;
        (if disk.whole && !bare { part() } else { disk.size }) >= self.each + self.before
    }
}

pub fn one(pc: &Pc, name: &str) -> Option<Raid> {
    let plain = name.starts_with("md") && name.len() < 30 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b));
    let folder = pc.path(format!("/sys/block/{name}/md"));
    let of = |file: &str| word(&folder, file);
    let state = plain.then(|| of("array_state")).filter(|state| !["", "clear"].contains(&state.as_str()))?;
    let number = |file: &str| of(file).split(' ').next().and_then(|n| n.parse::<u64>().ok()).unwrap_or_default();
    let member = |file: String| {
        let state = word(&folder.join(&file), "state");
        let has = |what: &str| state.split(',').any(|one| one == what);
        let state = match () {
            () if has("faulty") => State::Broken,
            () if has("in_sync") => State::Whole,
            () if has("journal") => State::Journal,
            () => State::Spare,
        };
        Some(Member { name: file.strip_prefix("dev-")?.to_string(), state })
    };
    let members: Vec<Member> = names_in(&folder).into_iter().filter_map(member).collect();
    let offset = |one: &Member| word(&folder, &format!("dev-{}/offset", one.name)).parse::<u64>().ok();
    let numbers = members.iter().map(|one| format!("{} {}", one.name, word(Path::new(&folder), &format!("dev-{}/block/dev", one.name))));
    let mark = [name.to_string(), of("level"), of("component_size"), of("uuid")].into_iter().chain(numbers).collect::<Vec<_>>().join("\n");
    Some(Raid {
        name: name.into(),
        mark: base64::encode(mark.as_bytes()),
        level: of("level"),
        runs: state != "inactive",
        drives: number("raid_disks") as usize,
        missing: number("degraded") as usize,
        each: number("component_size") * 1024,
        before: members.iter().filter_map(offset).max().unwrap_or_default().saturating_mul(512),
        members,
        doing: of("sync_action"),
        of_board: of("metadata_version").starts_with("external:"),
    })
}

pub fn all(pc: &Pc) -> Vec<Raid> {
    names_in(&pc.path("/sys/block")).iter().filter_map(|name| one(pc, name)).collect()
}

/// Can a new one be called this?
pub fn is_name(name: &str) -> bool {
    let first = name.bytes().next().is_some_and(|b| b.is_ascii_alphabetic());
    first && name.len() <= 32 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

/// How much fits on it, with drives of these sizes.
pub fn size(level: &str, drives: &[u64]) -> u64 {
    let (count, least) = (drives.len() as u64, drives.iter().min().copied().unwrap_or_default());
    match level {
        "0" => drives.iter().sum(),
        "1" => least,
        "5" => least * count.saturating_sub(1),
        "6" => least * count.saturating_sub(2),
        "10" => least * count / 2,
        _ => 0,
    }
}

/// Made-up RAIDs for the tests of all parts of the app.
#[doc(hidden)]
pub mod made_up {
    use super::*;

    /// members: a name, and what the kernel says about it, such as "in_sync".
    pub fn raid(pc: &Pc, name: &str, level: &str, drives: usize, members: &[(&str, &str)]) {
        let put = |file: &str, text: String| drop(pc.put(&format!("/sys/block/{name}/{file}"), text + "\n"));
        let whole = members.iter().filter(|(_, state)| state.contains("in_sync")).count();
        put("size", "4096000".into());
        put("dev", format!("9:{}", name.trim_start_matches("md")));
        for (file, text) in
            [("array_state", "clean"), ("level", level), ("component_size", "2048000"), ("metadata_version", "1.2"), ("sync_action", "idle")]
        {
            put(&format!("md/{file}"), text.into());
        }
        put("md/raid_disks", drives.to_string());
        put("md/degraded", drives.saturating_sub(whole).to_string());
        for (member, state) in members {
            put(&format!("md/dev-{member}/state"), (*state).into());
            let drive = member.trim_end_matches(|c: char| c.is_ascii_digit());
            std::fs::create_dir_all(pc.path(format!("/sys/block/{drive}/{member}/holders/{name}"))).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pc() -> (tempfile::TempDir, Pc) {
        let top = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(top.path());
        (top, pc)
    }

    #[test]
    fn what_the_kernel_says() {
        let (_top, pc) = pc();
        made_up::raid(&pc, "md0", "raid5", 3, &[("sdb1", "in_sync"), ("sdc1", "faulty"), ("sdd1", "in_sync,write_mostly"), ("sde1", "spare")]);
        std::fs::create_dir_all(pc.path("/sys/block/sda")).unwrap();
        let found = all(&pc);
        assert_eq!(found.len(), 1);
        let raid = &found[0];
        assert_eq!(
            (raid.level.as_str(), raid.runs, raid.drives, raid.missing, raid.each, raid.of_board),
            ("raid5", true, 3, 1, 2_048_000 << 10, false)
        );
        let states: Vec<_> = raid.members.iter().map(|m| (m.name.as_str(), m.state)).collect();
        assert_eq!(states, [("sdb1", State::Whole), ("sdc1", State::Broken), ("sdd1", State::Whole), ("sde1", State::Spare)]);
        // one is missing already, so only what has no files can go
        assert_eq!(["sdb1", "sdc1", "sdd1", "sde1", "sdx1"].map(|name| raid.can_go(name)), [false, true, false, true, false]);
        // without its journal, nothing more can be written to it
        pc.put("/sys/block/md0/md/dev-sde1/state", "journal\n");
        let raid = one(&pc, "md0").unwrap();
        assert!(raid.members[3].state == State::Journal && !raid.can_go("sde1"));
        pc.put("/sys/block/md0/md/array_state", "clear\n");
        assert_eq!(all(&pc), []);
        for name in ["", "sda", "md0/md", "../md0"] {
            assert_eq!(one(&pc, name), None);
        }
    }

    #[test]
    fn how_many_can_go() {
        let raid = |level: &str, drives, missing| Raid { level: level.into(), drives, missing, runs: true, ..Raid::default() };
        for (level, drives, missing, left) in [
            ("raid0", 2, 0, 0),
            ("raid1", 2, 0, 1),
            ("raid1", 3, 1, 1),
            ("raid1", 2, 1, 0),
            ("raid5", 4, 0, 1),
            ("raid6", 5, 1, 1),
            ("raid10", 6, 0, 1),
            ("linear", 2, 0, 0),
        ] {
            assert_eq!(raid(level, drives, missing).can_lose(), left, "{level} {drives} {missing}");
        }
        let member = Member { name: "sdb1".into(), state: State::Whole };
        let whole = Raid { members: vec![member], doing: "idle".into(), ..raid("raid1", 2, 0) };
        assert!(whole.can_go("sdb1"));
        assert!(!Raid { doing: "resync".into(), ..whole.clone() }.can_go("sdb1") && !Raid { runs: false, ..whole }.can_go("sdb1"));
    }

    /// The parts are as large as sfdisk makes them on drives of the usual sizes.
    #[test]
    fn a_drive_of_the_same_size_fits() {
        let (_top, pc) = pc();
        for (drive, part) in [
            (500_118_192, 500_115_456),
            (976_773_168, 976_771_072),
            (1_953_525_168, 1_953_521_664),
            (3_907_029_168, 3_907_026_944),
            (7_814_037_168, 7_814_033_408),
            (20_971_520, 20_967_424_u64),
        ] {
            crate::stick::made_up::drive(&pc, "sdb", "ata2", drive, 1);
            let disk = disk::one(&pc, "sdb").unwrap();
            let raid = Raid { each: (part - 264_192) * 512, before: 264_192 * 512, ..Raid::default() };
            assert!(raid.has_room_on(&disk, false), "{drive}");
            assert!(!Raid { each: raid.each + 512, ..raid.clone() }.has_room_on(&disk, false), "{drive}");
            assert!(Raid { each: raid.each + 512, ..raid }.has_room_on(&disk, true), "{drive}");
        }
    }

    #[test]
    fn sizes_and_names() {
        let drives = [100, 120, 200, 100];
        assert_eq!(LEVELS.map(|(level, _)| size(level, &drives)), [100, 300, 200, 200, 520]);
        assert!(["a", "My-Files_2"].into_iter().all(is_name));
        assert!(!["", "2a", "-a", "a b", "a/b", "ä", &"a".repeat(33)].into_iter().any(is_name));
    }
}
