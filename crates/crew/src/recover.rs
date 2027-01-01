// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Deleted files, which PhotoRec finds, and lost partitions, which TestDisk finds. Both only read the drive. Only putting a partition back writes to
//! it, and that is one line in its table.

use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crew_base::disk;
use crew_base::recover::{DEEP, FREE, Found, PUT_BACK, QUICK, WHOLE, knows_free_space};
pub use crew_base::recover::{EVERYTHING, RECOVER, SEARCH};
use crew_base::{base64, files};

use crate::cleanup::shown;
use crate::drives::{self, Block};
use crate::pc::{Pc, Stopper};
use crate::step::{self, Closing, Fix};
use crate::text::human;
use crate::{tr, trim};

/// Where to look for deleted files.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    Drive(Block),
    /// A file with all that was on a drive, such as one that ddrescue has made.
    Image(PathBuf),
}

/// A partition that TestDisk has found, and that isn't in the table of its drive.
#[derive(Debug, Clone, PartialEq)]
pub struct Lost {
    pub drive: Block,
    pub place: Found,
    /// Its file system.
    pub kind: String,
}

impl Lost {
    pub fn name(&self) -> String {
        if self.place.label.is_empty() { tr!("Partition without a name") } else { self.place.label.clone() }
    }
}

/// What the searches have found since the app was started.
pub type All = Arc<Mutex<Vec<Lost>>>;

fn locked(all: &All) -> std::sync::MutexGuard<'_, Vec<Lost>> {
    all.lock().unwrap_or_else(|e| e.into_inner())
}

/// The kernel's name of it. None: its bytes can't be read one after the other, or the admin helper doesn't know such a thing.
fn name_of(pc: &Pc, block: &Block) -> Option<String> {
    let name = block.plain().map(str::to_string).or_else(|| disk::mapped(pc, &block.path))?;
    disk::readable(pc, &name).map(|_| name)
}

/// The drives, partitions, volumes and open encrypted ones that can be searched, each with the name of its drive.
pub fn places<'a>(pc: &Pc, all: &'a [Block]) -> Vec<(&'a Block, String)> {
    let mut seen = std::collections::HashSet::new();
    let of = |drive: &'a Block| drive.all().into_iter().map(move |b| (b, drives::name(drive)));
    all.iter().flat_map(of).filter(|(b, _)| b.size > 0 && seen.insert(&b.path) && name_of(pc, b).is_some()).collect()
}

/// Encrypted, and nobody has opened it: all that is on it looks like chance.
fn is_locked(block: &Block) -> bool {
    ["crypto_LUKS", "BitLocker"].contains(&block.holds.as_str()) && block.inside.is_empty()
}

fn is_ssd(pc: &Pc, block: &Block) -> bool {
    name_of(pc, block).is_some_and(|name| trim::is_ssd(pc, &name))
}

/// How likely it is that something can still be found there.
pub fn chance(pc: &Pc, block: &Block) -> String {
    match () {
        () if is_locked(block) => tr!("None while it is locked"),
        () if block.holds == "LVM2_member" || block.holds.ends_with("_raid_member") => tr!("Small: search what is made of it"),
        () if is_ssd(pc, block) => tr!("Small: an SSD empties what was deleted"),
        () => tr!("Good, if little was written since"),
    }
}

/// Can PhotoRec only look at what is free there now?
pub fn can_look_at_free(block: &Block) -> bool {
    knows_free_space(&block.holds)
}

/// The drive as it is now. The list can be older than the stick that is in the PC now.
fn still(pc: &Pc, old: &Block) -> Result<Block, String> {
    let all = drives::read(pc).unwrap_or_default();
    let now = all.iter().flat_map(Block::all).find(|now| now.path == old.path).ok_or_else(|| tr!("It isn't there any more."))?;
    if drives::is_same(now, old) { Ok(now.clone()) } else { Err(drives::other()) }
}

fn step(action: String, title: String, note: &[String]) -> Fix {
    Fix {
        record: "tool".into(),
        group: String::new(),
        partly: step::in_part(),
        stop: Some(Stopper::default()),
        closing: Closing::Stops,
        ..Fix::admin(action, title, note.join("\n"))
    }
}

/// Looks for files. kinds: the names of `crew_base::recover::GROUPS`, or only `EVERYTHING`. into: the folder in which a new one is made for them.
pub fn files(pc: &Pc, place: &Place, kinds: &[&str], free: bool, into: &Path) -> Result<Fix, String> {
    if kinds.is_empty() {
        return Err(tr!("Tick at least one kind of file."));
    }
    if !into.is_dir() {
        return Err(tr!("This folder isn't there."));
    }
    let real = std::fs::canonicalize(into).map_err(|e| crate::text::reason(&e))?;
    let folder = pc.shown(&real);
    if files::read_only(&real) {
        return Err(tr!("Nothing can be written to this folder."));
    }
    if let Some(why) = drives::why_private(pc, &folder) {
        return Err(why);
    }
    let how = tr!("The files have no names and no folders any more: only what is in them can be found. Pieces that were written over are gone.");
    let (title, words, mut note) = match place {
        Place::Drive(block) => {
            let now = still(pc, block)?;
            if is_locked(&now) {
                return Err(tr!("It is encrypted and locked, so nothing can be found in it. Unlock it under “Drives” first."));
            }
            let from = name_of(pc, &now).and_then(|name| disk::readable(pc, &name)).ok_or_else(|| tr!("It isn't there any more."))?;
            if let Some(why) = drives::why_not_there(pc, &folder, &from.drives) {
                return Err(why);
            }
            let name = drives::name(&now);
            let mut note = vec![
                tr!(
                    "PhotoRec reads {name} from its start to its end and looks for what files of these kinds begin with. It only gets the right to read.",
                    name
                ),
                how,
                tr!(
                    "For {size}, that can take from some minutes to many hours. You can stop it: what was found until then stays.",
                    size = human(from.size)
                ),
            ];
            if is_ssd(pc, &now) {
                note.push(tr!("This is an SSD. The system tells it what was deleted, and it soon empties these places, so maybe nothing is found."));
            }
            if now.holds == "btrfs" {
                note.push(tr!("Files that btrfs has compressed can't be found this way. If there are snapshots, look into them first."));
            }
            if now.all().iter().any(|b| !b.places.is_empty()) {
                note.push(tr!("It is in use. Save nothing on it until the search is done: everything new can go over what was deleted."));
            }
            (tr!("Recover files from {name}", name), format!("drive {} {}", from.name, from.mark), note)
        }
        Place::Image(file) => {
            let about = file.metadata().ok().filter(|about| about.is_file()).ok_or_else(|| tr!("This file isn't there."))?;
            let real = std::fs::canonicalize(file).map_err(|e| crate::text::reason(&e))?;
            let note = vec![
                tr!("PhotoRec reads the image {file} and looks for what files of these kinds begin with.", file = shown(pc, file)),
                how,
                tr!(
                    "For {size}, that can take from some minutes to many hours. You can stop it: what was found until then stays.",
                    size = human(about.len())
                ),
            ];
            (tr!("Recover files from an image"), format!("image - {}", base64::encode(real.as_os_str().as_bytes())), note)
        }
    };
    if kinds == [EVERYTHING] {
        note.push(tr!("All kinds together also give very many files that never were any."));
    }
    let free_there = files::room(&real).map(|room| room.free).unwrap_or(u64::MAX);
    note.push(tr!(
        "They go into a new folder in {folder}, where {free} are free. The search ends by itself before that is full.",
        folder = shown(pc, into),
        free = human(free_there)
    ));
    let where_to = if free { FREE } else { WHOLE };
    let action = format!("{RECOVER} {words} {where_to} {} {}", kinds.join(","), base64::encode(folder.as_os_str().as_bytes()));
    Ok(step(action, title, &note))
}

/// Can TestDisk look for partitions there?
pub fn has_a_table(block: &Block) -> bool {
    block.kind == "disk"
}

/// Looks for partitions that aren't in the table, and puts them into the list.
pub fn partitions(pc: &Pc, block: &Block, deep: bool, all: &All) -> Result<Fix, String> {
    let now = still(pc, block)?;
    let disk = now.plain().and_then(|name| disk::one(pc, name)).filter(|disk| disk.whole).ok_or_else(|| tr!("It isn't there any more."))?;
    let name = drives::name(&now);
    let mut note =
        vec![tr!("TestDisk looks on {name} for the beginnings of partitions. It only gets the right to read, so nothing on it changes.", name)];
    note.push(if deep {
        tr!("The deep search reads all of the drive. For {size}, that can take many hours.", size = human(disk.size))
    } else {
        tr!("The quick search only looks at the usual places, and mostly takes a few minutes.")
    });
    note.push(tr!("Let it run to its end: a search that is stopped has no result."));
    note.push(tr!("What is found stands on this page until you close the app, and can be put back."));
    let action = format!("{SEARCH} {} {} {}", disk.name, disk.mark, if deep { DEEP } else { QUICK });
    let (list, drive) = (all.clone(), now);
    let told = move |what: &str, value: &str| {
        if let Some(lost) = (what == "FOUND").then(|| lost(&drive, value)).flatten() {
            let mut list = locked(&list);
            list.retain(|one| one.drive.path != lost.drive.path || one.place.start != lost.place.start); // found once more
            list.push(lost);
        }
    };
    let fix = step(action, tr!("Look for lost partitions on {name}", name), &note);
    Ok(Fix { told: Some(Arc::new(told)), looks: true, ..fix })
}

/// One record of the admin helper.
fn lost(drive: &Block, value: &str) -> Option<Lost> {
    let words: Vec<&str> = value.split(' ').collect();
    let [start, size, kind, label] = words[..] else { return None };
    let label = base64::decode(label).map(|label| String::from_utf8_lossy(&label).into_owned()).unwrap_or_default();
    let place = Found { start: start.parse().ok()?, size: size.parse().ok()?, label, about: String::new() };
    Some(Lost { drive: drive.clone(), place, kind: kind.into() })
}

/// Those that still aren't in the table of their drive. all: what `drives::read` says now.
pub fn still_lost(pc: &Pc, all: &[Block], lost: &All) -> Vec<Lost> {
    let is_missing = |one: &Lost| {
        let number = |part: &Path, file: &str| pc.word(pc.shown(part).join(file)).parse::<u64>().ok().and_then(|n| n.checked_mul(512));
        let same = all.iter().find(|now| now.path == one.drive.path && (now.size, &now.model) == (one.drive.size, &one.drive.model));
        let parts = same.and_then(Block::plain).map(|name| pc.list(format!("/sys/block/{name}")));
        let covers = |part: &PathBuf| number(part, "start").zip(number(part, "size")).is_some_and(|(start, size)| one.place.overlaps(start, size));
        parts.is_some_and(|parts| !parts.iter().any(covers))
    };
    locked(lost).iter().filter(|one| is_missing(one)).cloned().collect()
}

/// Why nothing can be written to the table of this drive now.
pub fn refused(pc: &Pc, drive: &Block) -> Option<String> {
    Some(drives::why_not(pc, &disk::one(pc, drive.plain()?)?.no?))
}

/// Gives it a line in the table of its drive again.
pub fn put_back(pc: &Pc, lost: &Lost) -> Result<Fix, String> {
    let all = drives::read(pc).unwrap_or_default();
    let gone = || tr!("It isn't there any more.");
    let now = all.iter().find(|now| now.path == lost.drive.path).ok_or_else(gone)?;
    if (now.size, &now.model) != (lost.drive.size, &lost.drive.model) {
        return Err(drives::other());
    }
    if let Some(why) = refused(pc, now) {
        return Err(why);
    }
    let disk = now.plain().and_then(|name| disk::one(pc, name)).ok_or_else(gone)?;
    let (name, drive) = (lost.name(), drives::name(now));
    let mut note = vec![
        tr!(
            "{name}, {kind}, {size}: the table of partitions of {drive} gets a line for it again. Nothing in the partition is written or changed.",
            name,
            kind = &lost.kind,
            size = human(lost.place.size),
            drive
        ),
        tr!("What stands at the place of the table now is saved first, and the output says where."),
        tr!("All of this drive is unmounted for it. Close its files first."),
    ];
    if !now.all().iter().any(|b| b.kind == "part") {
        note.push(tr!(
            "Many drives have a second copy of the table at their end. If this partition is in one, all partitions of that copy come back. If not, a new table is written that only has this partition, and you put the others back one after the other."
        ));
    } else {
        note.push(tr!("After that, open it and look whether the files in it are right before you write anything to it."));
    }
    let action = format!("{PUT_BACK} {} {} {} {}", disk.name, disk.mark, lost.place.start, lost.place.size);
    let grave =
        tr!("If there is no good copy of what is on this drive, first copy all of it with “Rescue its data…”: a wrong table can make things worse.");
    Ok(Fix { stop: None, closing: Closing::Finishes, lost: grave, ..step(action, tr!("Put the partition {name} back", name), &note) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;
    use crew_base::stick::made_up;

    const LSBLK: &str = r#"{"blockdevices": [
        {"path":"/dev/sda","type":"disk","size":2000000000000,"children":[
          {"path":"/dev/sda1","type":"part","size":1999000000000,"fstype":"btrfs","mountpoints":["/"]}]},
        {"path":"/dev/sr0","type":"rom","size":700000000,"fstype":"iso9660"},
        {"path":"/dev/sdb","type":"disk","size":314572800,"model":"Example Disk","children":[
          {"path":"/dev/sdb1","type":"part","size":52428800,"fstype":"ext4","label":"Old","mountpoints":["/run/media/alex/Old"]},
          {"path":"/dev/sdb2","type":"part","size":52428800,"fstype":"crypto_LUKS","children":[
            {"path":"/dev/mapper/luks-1","type":"crypt","size":50331648,"fstype":"ext4"}]},
          {"path":"/dev/sdb3","type":"part","size":52428800,"fstype":"crypto_LUKS"}]}]}"#;

    fn pc() -> (Home, Pc) {
        let home = Home::new();
        made_up::drive(&home.pc, "sda", "ata1", 3_906_250_000, 1);
        let real = made_up::drive(&home.pc, "sdb", "ata2", 614_400, 3);
        std::fs::write(real.join("sdb1/start"), "2048\n").unwrap();
        std::fs::write(real.join("sdb1/size"), "102400\n").unwrap();
        for (file, text) in [("dev", "253:0\n"), ("size", "98304\n"), ("dm/name", "luks-1\n"), ("dm/uuid", "CRYPT-1\n"), ("slaves/sdb2/x", "")] {
            home.pc.put(&format!("/sys/block/dm-0/{file}"), text);
        }
        made_up::mounts(&home.pc, &[("8:17", "/dev/sdb1", "/run/media/alex/Old")]);
        let pc = home.pc.clone().answers(|cmd| (cmd[0] == "lsblk").then(|| (0, LSBLK.into())));
        pc.put("/home/alex/x", "");
        pc.put("/run/media/alex/Old/x", "");
        (home, pc)
    }

    fn block(pc: &Pc, path: &str) -> Block {
        drives::read(pc).unwrap().iter().flat_map(Block::all).find(|b| b.path == path).unwrap().clone()
    }

    #[test]
    fn where_files_can_be_looked_for() {
        let (_home, pc) = pc();
        let all = drives::read(&pc).unwrap();
        let found = places(&pc, &all);
        let names: Vec<&str> = found.iter().map(|(b, _)| b.path.as_str()).collect();
        assert_eq!(names, ["/dev/sda", "/dev/sda1", "/dev/sdb", "/dev/sdb1", "/dev/sdb2", "/dev/mapper/luks-1", "/dev/sdb3"]);
        assert_eq!(chance(&pc, &block(&pc, "/dev/sdb3")), "None while it is locked");
        assert!(chance(&pc, &block(&pc, "/dev/sdb1")).starts_with("Good"));
        assert!(can_look_at_free(&block(&pc, "/dev/sdb1")) && !can_look_at_free(&block(&pc, "/dev/sda1")));
    }

    #[test]
    fn files_go_to_another_drive() {
        let (_home, pc) = pc();
        let home = pc.path("/home/alex");
        let from = |path: &str| Place::Drive(block(&pc, path));
        let fix = files(&pc, &from("/dev/sdb1"), &["pictures", "music"], true, &home).unwrap();
        let mark = disk::one(&pc, "sdb1").unwrap().mark;
        assert_eq!(fix.id, format!("recover-files drive sdb1 {mark} free pictures,music {}", base64::encode(b"/home/alex")));
        assert!(fix.root && fix.stop.is_some() && fix.note.contains("It is in use"), "{}", fix.note);
        let open = files(&pc, &from("/dev/mapper/luks-1"), &[EVERYTHING], false, &home).unwrap();
        assert!(open.id.starts_with("recover-files drive dm-0 ") && open.id.contains(" whole everything "), "{}", open.id);
        assert!(open.note.contains("never were any") && !open.note.contains("It is in use"));
        let of = |path: &str, kinds: &[&str], into: &str| files(&pc, &from(path), kinds, false, &pc.path(into)).unwrap_err();
        assert!(of("/dev/sda1", &["pictures"], "/home/alex").starts_with("This folder is on the same drive"));
        assert!(of("/dev/mapper/luks-1", &["pictures"], "/run/media/alex/Old").starts_with("This folder is on the same drive"));
        assert!(of("/dev/sdb3", &["pictures"], "/home/alex").starts_with("It is encrypted and locked"));
        assert_eq!(of("/dev/sdb1", &[], "/home/alex"), "Tick at least one kind of file.");
        assert_eq!(of("/dev/sdb1", &["pictures"], "/nowhere"), "This folder isn't there.");
        let old = Place::Drive(Block { size: 7, ..block(&pc, "/dev/sdb1") });
        assert!(files(&pc, &old, &["pictures"], false, &home).unwrap_err().starts_with("Another drive"));
        // a pool of drives, of which the table of mounts doesn't say where they are, and a folder that isn't for the admin helper
        for (kind, more, why) in [("fuse.mergerfs", ",allow_other", "The app can't tell which drive"), ("fuse.sshfs", "", "Only your own programs")] {
            pc.put("/proc/self/mountinfo", format!("22 1 8:1 / / rw - ext4 /dev/sda1 rw\n41 22 0:51 / /home rw - {kind} a:b rw{more}\n"));
            assert!(of("/dev/sdb1", &["pictures"], "/home/alex").starts_with(why), "{kind}");
        }
    }

    #[test]
    fn files_from_an_image() {
        let (_home, pc) = pc();
        let image = pc.put("/home/alex/old drive.img", "x");
        let fix = files(&pc, &Place::Image(image.clone()), &["pictures"], false, &pc.path("/home/alex")).unwrap();
        assert!(fix.id.starts_with(&format!("recover-files image - {} whole pictures ", base64::encode(image.as_os_str().as_bytes()))), "{}", fix.id);
        std::fs::remove_file(&image).unwrap();
        assert_eq!(files(&pc, &Place::Image(image), &["pictures"], false, &pc.path("/home/alex")).unwrap_err(), "This file isn't there.");
    }

    #[test]
    fn lost_partitions() {
        let (_home, pc) = pc();
        let (all, drive) = (All::default(), block(&pc, "/dev/sdb"));
        let fix = partitions(&pc, &drive, true, &all).unwrap();
        let mark = disk::one(&pc, "sdb").unwrap().mark;
        assert_eq!(fix.id, format!("find-partitions sdb {mark} deep"));
        let tells = |fix: &Fix, words: &str| fix.told.as_ref().unwrap()("FOUND", words);
        tells(&fix, &format!("53477376 104857600 vfat {}", base64::encode(b"MY PICTURES")));
        tells(&fix, "2097152 1048576 ext4 ");
        tells(&fix, "x 1 ext4 ");
        fix.told.as_ref().unwrap()("PHASE", "1 2 ext4 ");
        let now = drives::read(&pc).unwrap();
        let found = still_lost(&pc, &now, &all);
        assert_eq!(found.len(), 1, "the other one is in the table by now: {found:?}");
        assert_eq!((found[0].name().as_str(), found[0].kind.as_str()), ("MY PICTURES", "vfat"));
        let back = put_back(&pc, &found[0]).unwrap();
        assert_eq!(back.id, format!("put-partition-back sdb {mark} 53477376 104857600"));
        assert!(!back.lost.is_empty() && back.stop.is_none() && back.note.contains("100.0 MB"), "{}", back.note);
        // the question for a new search takes nothing away, and what is found again is there once
        let again = partitions(&pc, &drive, false, &all).unwrap();
        assert_eq!(still_lost(&pc, &now, &all), found);
        tells(&again, "53477376 104856576 vfat ");
        assert_eq!(still_lost(&pc, &now, &all).iter().map(|one| one.place.size).collect::<Vec<_>>(), [104_856_576]);
        let system = Lost { drive: block(&pc, "/dev/sda"), ..found[0].clone() };
        assert!(put_back(&pc, &system).unwrap_err().contains("system"));
        assert!(partitions(&pc, &block(&pc, "/dev/sdb1"), false, &all).is_err());
    }
}
