// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What has to be known before a drive is erased: what is on it, which copies of this app would go with it, and what speaks against it. The admin
//! helper has the last word.

use std::path::{Path, PathBuf};

use crew_base::disk::{self, Disk, MAKES, No, Shut};

use crate::copies::{self, Place};
use crate::drives::{self, Block};
use crate::keep::{self, Guard, Unreadable};
use crate::pc::Pc;
use crate::step::Fix;
use crate::text::human;
use crate::{files, saves, sealed, tr};

/// What is the same for all drives that are looked at.
pub struct Around {
    pub blocks: Vec<Block>,
    guard: Result<Guard, Unreadable>,
    /// The name of each and where it is.
    backups: Result<Vec<(String, Place)>, String>,
}

/// What is on a drive, and what to know about it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct About {
    /// One line for each part with something in it.
    pub holds: Vec<String>,
    /// What to know before it is erased.
    pub cautions: Vec<String>,
    /// Why it can't be chosen. "" when it can.
    pub no: String,
}

impl Around {
    pub fn of(pc: &Pc) -> Around {
        Around::with(pc, drives::read(pc).unwrap_or_default())
    }

    /// blocks: all drives, when they were just read.
    pub fn with(pc: &Pc, blocks: Vec<Block>) -> Around {
        let plain = copies::load(pc).map(|all| all.into_iter().map(|b| (b.name, b.to)));
        let shut = sealed::load(pc).map(|all| all.into_iter().map(|b| (b.name, b.to)));
        let backups = plain.and_then(|plain| Ok(plain.chain(shut?).collect()));
        Around { blocks, guard: keep::guard(pc), backups }
    }

    pub fn block(&self, name: &str) -> Option<&Block> {
        let path = format!("/dev/{name}");
        self.blocks.iter().flat_map(Block::all).find(|b| b.path == path)
    }

    /// places: where something on it is mounted. shut: what of it isn't.
    pub fn about(&self, pc: &Pc, name: &str, places: &[PathBuf], shut: &[Shut], no: Option<&No>) -> About {
        let block = self.block(name);
        let parts: Vec<&Block> = block.map(|b| b.all().into_iter().filter(|one| one.inside.is_empty()).collect()).unwrap_or_default();
        let empty = |b: &&Block| b.kind == "disk" && b.holds.is_empty();
        let mut holds: Vec<String> = parts.into_iter().filter(|b| !empty(b)).map(|b| format!("{}: {}", drives::name(b), drives::words(b))).collect();
        if holds.is_empty() {
            let is_part = |entry: &PathBuf| entry.file_name().is_some_and(|one| one.to_string_lossy().starts_with(name));
            let parts = pc.list(format!("/sys/block/{name}")).iter().any(is_part);
            let known = block.is_some() && !parts && places.is_empty();
            holds.push(if known { tr!("Nothing that this PC can read.") } else { tr!("It couldn't be found out what is on it.") });
        }
        let on_it = |path: &Path| places.iter().any(|place| pc.shown(&files::real_path(path)).starts_with(place));
        let could = |path: &Path| disk::is_away(pc, &pc.shown(path)) && disk::could_have(pc, shut, &pc.shown(path));
        let mut cautions = vec![];
        if let Err(why) = &self.backups {
            cautions.push(tr!("Nobody can say whether a backup of yours is on it: {why}", why));
        }
        for (name, place) in self.backups.iter().flatten() {
            match place {
                Place::Folder(to) if on_it(to) => cautions.push(tr!("Your backup \"{name}\" is on it.", name)),
                Place::Folder(to) if could(to) => cautions.push(tr!("Not all of it is mounted now. Your backup \"{name}\" could be on it.", name)),
                _ => {}
            }
        }
        match saves::place(pc) {
            Some(place) if on_it(&place) => cautions.push(tr!("The copies of your game saves are on it.")),
            Some(place) if could(&place) => cautions.push(tr!("Not all of it is mounted now. The copies of your game saves could be on it.")),
            _ => {}
        }
        let no = match (no, &self.guard) {
            (Some(no), _) => drives::why_not(pc, no),
            (_, Ok(guard)) if places.iter().any(|place| guard.near(&pc.path(place))) => tr!("It is on your never-touch list, or a folder on it is."),
            (_, Ok(guard)) if guard.paths.iter().any(|path| could(path)) => {
                tr!("A folder on your never-touch list isn't there now, and could be on this drive. Mount it first, so that the app can look.")
            }
            (_, Err(error)) => error.to_string(),
            (_, Ok(_)) => String::new(),
        };
        About { holds, cautions, no }
    }

    /// None: there is no such drive, or it is one that is never erased.
    pub fn target(&self, pc: &Pc, name: &str) -> Option<Target> {
        Some(self.target_of(pc, disk::one(pc, name)?))
    }

    /// A drive that is named for each start, where nothing else speaks against erasing it.
    pub fn at_start(&self, pc: &Pc, name: &str) -> Option<Target> {
        let disk = disk::one(pc, name).filter(|disk| matches!(disk.no, Some(No::AtStart(_))))?;
        Some(self.target_of(pc, Disk { no: None, ..disk })).filter(|target| target.about.no.is_empty())
    }

    fn target_of(&self, pc: &Pc, disk: Disk) -> Target {
        let name = disk.name.as_str();
        let mut about = self.about(pc, name, &disk.places, &disk.shut, disk.no.as_ref());
        if disk.starts {
            about.cautions.push(tr!("A PC can start from it. If it is this one, it won't start any more."));
        }
        let label = self.block(name).map(drives::name).unwrap_or_else(|| name.into());
        Target { disk, name: label, about }
    }

    /// All that could be erased, whole drives and their parts. RAIDs too, if they are wanted. The only part of a drive is left out when the whole
    /// drive is there.
    pub fn free(&self, pc: &Pc, raids: bool) -> Vec<Target> {
        let all: Vec<Disk> = disk::all(pc).into_iter().filter(|disk| raids || !disk.name.starts_with("md")).collect();
        let is_only = |one: &Disk| {
            !one.whole
                && all.iter().filter(|other| !other.whole && other.drive == one.drive).count() == 1
                && all.iter().any(|other| other.name == one.drive && other.no.is_none())
        };
        let wanted = all.iter().filter(|disk| disk.no.is_none() && !is_only(disk));
        wanted.filter_map(|disk| self.target(pc, &disk.name)).filter(|target| target.about.no.is_empty()).collect()
    }
}

/// A whole drive, a part of one or a RAID that somebody wants to erase.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Target {
    pub disk: Disk,
    /// Such as "Example Disk (sdb)".
    pub name: String,
    pub about: About,
}

impl Target {
    /// "Example Disk (sdb), 1.8 TB"
    pub fn label(&self) -> String {
        format!("{}, {}", self.name, human(self.disk.size))
    }

    /// The words by which the admin helper knows it.
    pub fn words(&self) -> String {
        format!("{} {}", self.disk.name, self.disk.mark)
    }
}

/// This one, as it is now, if it can be erased. The list can be older than the drive that is in the PC now, and that has the same name.
pub fn still(pc: &Pc, old: &Block) -> Result<(Around, Target), String> {
    let around = Around::of(pc);
    let name = old.plain().unwrap_or_default();
    let target = around.target(pc, name).ok_or_else(|| tr!("It isn't there any more."))?;
    if !around.block(name).is_some_and(|now| drives::is_same(now, old)) {
        return Err(drives::other());
    }
    if target.about.no.is_empty() { Ok((around, target)) } else { Err(target.about.no) }
}

/// The one that somebody chose by these words of `Target::words`.
pub fn chosen(pc: &Pc, around: &Around, words: &str) -> Result<Target, String> {
    let (name, mark) = words.split_once(' ').unwrap_or_default();
    let target = around.target(pc, name).filter(|target| target.disk.mark == mark).ok_or_else(drives::other)?;
    if target.about.no.is_empty() { Ok(target) } else { Err(target.about.no) }
}

/// The file systems that can be made here, each with what it is good for.
pub fn kinds(pc: &Pc) -> Vec<(String, String)> {
    let all = [
        ("ext4", tr!("ext4: the usual one, every Linux knows it")),
        ("btrfs", tr!("btrfs: notices damaged files, and can have snapshots")),
        ("xfs", tr!("xfs: fast with large files")),
    ];
    let there = |kind: &str| MAKES.iter().any(|(one, cmd, _)| *one == kind && pc.have(cmd[0]));
    all.into_iter().filter(|(kind, _)| there(kind)).map(|(kind, words)| (words, kind.to_string())).collect()
}

/// Why a file system of this kind can't be called that.
pub fn wrong_name(kind: &str, label: &str) -> Option<String> {
    let longest = MAKES.iter().find(|(one, ..)| *one == kind).map_or(0, |(.., longest)| *longest);
    if label.len() > longest {
        return Some(too_long(kind, longest));
    }
    (!disk::takes_name(kind, label)).then(|| tr!("The name can't have a slash in it, or start with a hyphen or a blank."))
}

pub fn too_long(kind: &str, longest: usize) -> String {
    tr!("The name is too long. With {kind}, it can have {n} letters.", kind, n = longest)
}

/// What goes with these, for the second question.
pub fn lost(all: &[&Target]) -> String {
    let mut lines = vec![match all {
        [one] if one.disk.whole => tr!("The whole drive is erased, and nothing brings back what is on it now:"),
        [_] => tr!("This part of the drive is erased, and nothing brings back what is on it now:"),
        _ => tr!("These drives are erased, and nothing brings back what is on them now:"),
    }];
    for one in all {
        lines.push(format!("  {}", one.label()));
        lines.extend(one.about.holds.iter().map(|line| format!("    {line}")));
        lines.extend(one.about.cautions.iter().cloned());
    }
    lines.join("\n")
}

/// A step of the admin helper that erases these. It is asked for twice.
pub fn step(action: String, title: String, note: String, all: &[&Target]) -> Fix {
    Fix { record: "tool".into(), group: String::new(), lost: lost(all), twice: true, ..Fix::admin(action, title, note) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;
    use crew_base::stick::made_up;

    const LSBLK: &str = r#"{"blockdevices": [
        {"path":"/dev/sda","type":"disk","size":2000000000000,"children":[{"path":"/dev/sda1","type":"part","size":1999000000000,"fstype":"ext4","mountpoints":["/"]}]},
        {"path":"/dev/sdb","type":"disk","size":30752000000,"model":"Example Disk","children":[
          {"path":"/dev/sdb1","type":"part","size":15000000000,"fstype":"ext4","label":"Photos","mountpoints":["/run/media/alex/Photos"],"fsused":"1073741824"},
          {"path":"/dev/sdb2","type":"part","size":15000000000}]}]}"#;

    fn pc() -> (Home, Pc) {
        let home = Home::new();
        made_up::drive(&home.pc, "sda", "ata1", 3_906_250_000, 1);
        made_up::drive(&home.pc, "sdb", "ata2", 60_062_500, 2);
        made_up::mounts(&home.pc, &[("8:17", "/dev/sdb1", "/run/media/alex/Photos")]);
        let pc = home.pc.clone().answers(|cmd| (cmd[0] == "lsblk").then(|| (0, LSBLK.into())));
        (home, pc)
    }

    #[test]
    fn what_can_go_and_what_goes_with_it() {
        let (_home, pc) = pc();
        let around = Around::of(&pc);
        let free = around.free(&pc, false);
        assert_eq!(free.iter().map(|t| t.label()).collect::<Vec<_>>(), ["Example Disk (sdb), 28.6 GB", "Photos (sdb1), 14.3 GB", "sdb2, 14.3 GB"]);
        assert_eq!(
            lost(&[&free[0]]),
            "The whole drive is erased, and nothing brings back what is on it now:\n  Example Disk (sdb), 28.6 GB\n    Photos (sdb1): ext4, 1.0 GB of 14.0 GB in use\n    sdb2: 14.0 GB"
        );
        assert!(lost(&[&free[1]]).starts_with("This part of the drive is erased"));
        assert_eq!(around.target(&pc, "sda").unwrap().about.no, "The system uses it, at /.");
        assert!(around.target(&pc, "sdx").is_none());
        let fix = step("x y".into(), "Erase".into(), "note".into(), &[&free[0], &free[1]]);
        assert!(fix.twice && fix.root && fix.lost.starts_with("These drives are erased"));
    }

    /// Then nobody warns of a backup that is on it.
    #[test]
    fn a_list_of_backups_that_cant_be_read() {
        let (_home, pc) = pc();
        let folder = crew_base::names::config(&pc);
        std::fs::create_dir_all(&folder).unwrap();
        for list in ["backups.json", "encrypted-backups.json"] {
            std::fs::write(folder.join(list), "[").unwrap();
            let target = Around::of(&pc).free(&pc, false).remove(0);
            assert!(target.about.cautions.iter().any(|line| line.starts_with("Nobody can say whether a backup")), "{:?}", target.about);
            std::fs::write(folder.join(list), "[]").unwrap();
        }
    }

    #[test]
    fn the_never_touch_list_counts() {
        let (_home, pc) = pc();
        pc.put("/run/media/alex/Photos/one.jpg", "x");
        keep::save(&pc, &[keep::folder(&pc.path("/run/media/alex/Photos"))]).unwrap();
        let around = Around::of(&pc);
        assert_eq!(around.free(&pc, false).iter().map(|t| t.disk.name.as_str()).collect::<Vec<_>>(), ["sdb2"]);
        assert_eq!(around.target(&pc, "sdb").unwrap().about.no, "It is on your never-touch list, or a folder on it is.");
    }
}
