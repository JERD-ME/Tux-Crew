// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Copying a drive that is failing, with ddrescue: into a file, or to another drive.

use std::path::Path;

use crew_base::disk::{self, No};
use crew_base::{base64, files};

use crate::cleanup::shown;
use crate::drives::{self, Block};
use crate::erase::{self, Around, Target};
use crate::pc::{Pc, Stopper};
use crate::step::{self, Closing, Fix};
use crate::text::human;
use crate::tr;

/// The action of the admin helper.
pub const RESCUE: &str = "rescue";
/// A file on a drive with the file system vfat can't be larger.
const LARGEST_ON_VFAT: u64 = (4 << 30) - 1;

/// Why no copy can be made of this one while this system runs.
pub fn refused(pc: &Pc, block: &Block) -> Option<String> {
    match disk::one(pc, block.plain()?)?.no? {
        No::Used(place) => Some(tr!(
            "The system uses it, at {place}. What changes while it is copied doesn't fit together. Start the PC from a USB stick with Linux, and copy the drive from there.",
            place = shown(pc, &place)
        )),
        no @ (No::Swap | No::Held(_) | No::Raid(_)) => Some(drives::why_not(pc, &no)),
        _ => None,
    }
}

/// The drive as it is now, if a copy of it can be made.
fn source(pc: &Pc, old: &Block) -> Result<(Block, disk::Disk), String> {
    let all = drives::read(pc).unwrap_or_default();
    let now = all.iter().flat_map(Block::all).find(|now| now.path == old.path).ok_or_else(|| tr!("It isn't there any more."))?;
    if !drives::is_same(now, old) {
        return Err(drives::other());
    }
    let disk = disk::one(pc, now.plain().unwrap_or_default()).ok_or_else(|| tr!("It isn't there any more."))?;
    refused(pc, now).map_or_else(|| Ok((now.clone(), disk)), Err)
}

/// The drives that are large enough for a copy of this one.
pub fn targets(pc: &Pc, block: &Block, free: &[Target]) -> Vec<Target> {
    let Some(from) = block.plain().and_then(|name| disk::one(pc, name)) else { return vec![] };
    free.iter().filter(|to| to.disk.drive != from.drive && to.disk.size >= from.size).cloned().collect()
}

/// goes_on: the helper only keeps the map of what is copied when it can know the drives again.
fn first_words(size: u64, goes_on: bool) -> Vec<String> {
    let size = human(size);
    vec![
        tr!("ddrescue first copies all that can be read well, and then tries the bad places several times. The failing drive is only read."),
        if goes_on {
            tr!(
                "For {size}, that can take from some minutes to days. You can stop it at any time: start the same copy again, and it goes on there.",
                size
            )
        } else {
            tr!(
                "For {size}, that can take from some minutes to days. Don't stop it before it is done: there is no serial number to know the drive by, so a copy that was stopped has to begin again.",
                size
            )
        },
    ]
}

fn step(from: &Block, action: String, note: Vec<String>, goes_on: bool) -> Fix {
    let title = tr!("Copy {name} with ddrescue", name = drives::name(from));
    // a copy can take days
    let closing = if goes_on { Closing::Pauses } else { Closing::Stops };
    Fix {
        record: "tool".into(),
        group: String::new(),
        partly: step::in_part(),
        stop: Some(Stopper::default()),
        closing,
        ..Fix::admin(action, title, note.join("\n"))
    }
}

/// Copies it into this file.
pub fn to_file(pc: &Pc, block: &Block, path: &Path) -> Result<Fix, String> {
    let (from, disk) = source(pc, block)?;
    let folder = path.parent().filter(|folder| folder.is_dir()).ok_or_else(|| tr!("This folder isn't there."))?;
    let real = std::fs::canonicalize(folder).map_err(|e| crate::text::reason(&e))?;
    let place = pc.shown(&real);
    if disk.places.iter().any(|own| place.starts_with(own)) || disk::drives_of(pc, &place).contains(&disk.drive) {
        return Err(tr!("This folder is on the failing drive itself. Take one on another drive."));
    }
    let table = files::mount_table(pc);
    let mount = table.iter().filter(|m| place.starts_with(&m.place)).max_by_key(|m| m.place.components().count());
    if mount.is_some_and(|m| m.kind == "vfat") && disk.size > LARGEST_ON_VFAT {
        return Err(tr!("The drive with this folder is formatted with FAT, where a file can't be larger than 4 GB. Take a folder on another drive."));
    }
    let there = path.symlink_metadata().map(|about| std::os::unix::fs::MetadataExt::blocks(&about) * 512).unwrap_or_default();
    let free = files::room(&real).map(|room| room.free).unwrap_or(u64::MAX);
    if free < disk.size.saturating_sub(there) {
        return Err(tr!("The file needs {size}, and there are only {free} free.", size = human(disk.size - there), free = human(free)));
    }
    let path = real.join(path.file_name().unwrap_or_default());
    let path = path.to_str().ok_or_else(|| tr!("The name of this file isn't text."))?;
    let goes_on = !disk.id.is_empty();
    let mut note = first_words(disk.size, goes_on);
    note.push(tr!("The copy goes into {file}. It is an image of the whole drive, with the file system in it.", file = shown(pc, Path::new(path))));
    let action = format!("{RESCUE} {} {} file {}", disk.name, disk.mark, base64::encode(path.as_bytes()));
    Ok(step(&from, action, note, goes_on))
}

/// Copies it to another drive. words: what `Target::words` says of that one.
pub fn to_drive(pc: &Pc, block: &Block, words: &str) -> Result<Fix, String> {
    let (from, disk) = source(pc, block)?;
    let to = erase::chosen(pc, &Around::of(pc), words)?;
    if to.disk.drive == disk.drive {
        return Err(tr!("Both are on the same drive."));
    }
    if to.disk.size < disk.size {
        return Err(tr!("This drive is too small for it."));
    }
    let goes_on = !disk.id.is_empty() && !to.disk.id.is_empty();
    let mut note = first_words(disk.size, goes_on);
    note.push(tr!("After that, both drives have the same ids. Take the failing one out before the next start, or the PC can mix them up."));
    let action = format!("{RESCUE} {} {} drive {}", disk.name, disk.mark, to.words());
    let fix = step(&from, action, note, goes_on);
    Ok(Fix { lost: erase::lost(&[&to]), twice: true, ..fix })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;
    use crew_base::stick::made_up;

    const LSBLK: &str = r#"{"blockdevices": [
        {"path":"/dev/sda","type":"disk","size":2000000000000,"children":[{"path":"/dev/sda1","type":"part","size":1999000000000,"fstype":"ext4","mountpoints":["/"]}]},
        {"path":"/dev/sdb","type":"disk","size":30752000000,"model":"Example Disk","children":[
          {"path":"/dev/sdb1","type":"part","size":30750000000,"fstype":"ntfs","label":"Old","mountpoints":["/run/media/alex/Old"]}]}]}"#;

    fn pc(blocks: u64) -> (Home, Pc, Block) {
        let home = Home::new();
        made_up::drive(&home.pc, "sda", "ata1", 3_906_250_000, 1);
        made_up::drive(&home.pc, "sdb", "ata2", blocks, 1);
        made_up::drive(&home.pc, "sdc", "ata3", 60_062_500, 0);
        made_up::drive(&home.pc, "sdd", "ata4", 600, 0);
        made_up::mounts(&home.pc, &[("8:17", "/dev/sdb1", "/run/media/alex/Old")]);
        let pc = home.pc.clone().answers(|cmd| (cmd[0] == "lsblk").then(|| (0, LSBLK.into())));
        let block = drives::read(&pc).unwrap().iter().find(|b| b.path == "/dev/sdb").unwrap().clone();
        (home, pc, block)
    }

    #[test]
    fn into_a_file() {
        let (_home, pc, block) = pc(2048);
        pc.put("/home/alex/x", "");
        pc.put("/run/media/alex/Old/x", "");
        let path = pc.path("/home/alex/old drive.img");
        let fix = to_file(&pc, &block, &path).unwrap();
        let mark = disk::one(&pc, "sdb").unwrap().mark;
        assert_eq!(fix.id, format!("rescue sdb {mark} file {}", base64::encode(path.to_str().unwrap().as_bytes())));
        assert!(fix.stop.is_some() && !fix.twice && fix.lost.is_empty() && fix.note.contains("~/old drive.img"), "{}", fix.note);
        let of = |path: &str| to_file(&pc, &block, &pc.path(path)).unwrap_err();
        assert!(of("/run/media/alex/Old/x.img").contains("on the failing drive itself"));
        assert_eq!(of("/nowhere/x.img"), "This folder isn't there.");
        let system = drives::read(&pc).unwrap().iter().find(|b| b.path == "/dev/sda").unwrap().clone();
        assert!(to_file(&pc, &system, &path).unwrap_err().contains("Start the PC from a USB stick"));
        let old = Block { size: 7, ..block };
        assert!(to_file(&pc, &old, &path).unwrap_err().starts_with("Another drive"));
    }

    /// Its map isn't kept, because nobody could say which drive it belongs to.
    #[test]
    fn a_drive_without_a_serial_number() {
        let (_home, pc, block) = pc(2048);
        pc.put("/home/alex/x", "");
        let file = |pc: &Pc| to_file(pc, &block, &pc.path("/home/alex/x.img")).unwrap();
        let drive = |pc: &Pc| to_drive(pc, &block, &targets(pc, &block, &Around::of(pc).free(pc, false))[0].words()).unwrap();
        for fix in [file(&pc), drive(&pc)] {
            assert!(fix.note.contains("has to begin again") && !fix.note.contains("goes on there"), "{}", fix.note);
            assert_eq!(fix.closing, Closing::Stops);
        }
        pc.put("/run/udev/data/b8:16", "E:ID_SERIAL=Example_1\n");
        assert!(file(&pc).note.contains("goes on there") && file(&pc).closing == Closing::Pauses);
        assert!(drive(&pc).note.contains("has to begin again"));
        pc.put("/run/udev/data/b8:32", "E:ID_SERIAL=Example_2\n");
        assert!(drive(&pc).note.contains("goes on there"));
    }

    #[test]
    fn too_little_room() {
        let (_home, pc, block) = pc(1 << 50);
        pc.put("/home/alex/x", "");
        let why = to_file(&pc, &block, &pc.path("/home/alex/x.img")).unwrap_err();
        assert!(why.starts_with("The file needs"), "{why}");
    }

    #[test]
    fn to_another_drive() {
        let (_home, pc, block) = pc(2048);
        let all = targets(&pc, &block, &Around::of(&pc).free(&pc, false));
        assert_eq!(all.iter().map(|t| t.disk.name.as_str()).collect::<Vec<_>>(), ["sdc"], "sdd is too small, and the system uses sda");
        let fix = to_drive(&pc, &block, &all[0].words()).unwrap();
        let mark = disk::one(&pc, "sdb").unwrap().mark;
        assert_eq!(fix.id, format!("rescue sdb {mark} drive {}", all[0].words()));
        assert!(fix.twice && fix.lost.contains("sdc") && fix.note.contains("the same ids"));
        assert!(to_drive(&pc, &block, "sdc x").unwrap_err().starts_with("Another drive"));
    }
}
