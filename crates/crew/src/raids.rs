// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Software RAIDs: several drives that work as one. What there is comes from the kernel, and mdadm does the work.

use crew_base::disk::{self, No, Shut};
use crew_base::raid::{self, LEVELS, Member, Raid, State};

use crate::drives::{self, Block};
use crate::erase::{self, Around, Target};
use crate::pc::Pc;
use crate::step::Fix;
use crate::text::human;
use crate::tr;

/// The name that somebody has given it, such as "files (md127)".
pub fn name(pc: &Pc, raid: &Raid) -> String {
    let is_it = |link: &std::path::PathBuf| std::fs::read_link(link).is_ok_and(|to| to.file_name().is_some_and(|one| one == raid.name.as_str()));
    let known = pc.list("/dev/md").into_iter().find(is_it).and_then(|link| Some(link.file_name()?.to_str()?.to_string()));
    match known.map(|known| known.rsplit(':').next().unwrap_or_default().to_string()) {
        Some(known) if known != raid.name && !known.bytes().all(|b| b.is_ascii_digit()) => format!("{known} ({})", raid.name),
        _ => raid.name.clone(),
    }
}

/// What a kind is good for. level: such as "1".
fn good_for(level: &str) -> String {
    match level {
        "0" => tr!("RAID 0: fast, but when one drive breaks, all files are gone"),
        "1" => tr!("RAID 1: the same on each drive"),
        "5" => tr!("RAID 5: one drive can break"),
        "6" => tr!("RAID 6: two drives can break"),
        "10" => tr!("RAID 10: fast, and one drive can break"),
        "linear" => tr!("Drives one after the other. When one breaks, files are gone"),
        other => format!("RAID {other}"),
    }
}

/// The same for one that is there.
pub fn about(raid: &Raid) -> String {
    good_for(raid.level.strip_prefix("raid").unwrap_or(&raid.level))
}

/// The kinds that can be made, and what each is called for mdadm.
pub fn levels() -> Vec<(String, String)> {
    let needs = |level: &str, fewest: usize| tr!("{kind} (from {n} drives on)", kind = good_for(level), n = fewest);
    LEVELS.iter().map(|(level, fewest)| (needs(level, *fewest), (*level).to_string())).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Whole,
    /// It works without one of its drives, or without several.
    Lacks,
    Stopped,
}

pub fn health(raid: &Raid) -> Health {
    match () {
        () if !raid.runs => Health::Stopped,
        () if raid.missing > 0 || raid.members.iter().any(|m| m.state == State::Broken) => Health::Lacks,
        () => Health::Whole,
    }
}

/// What the kernel writes about it: the lines below its name.
pub fn lines(pc: &Pc, raid: &Raid) -> Vec<String> {
    let text = pc.read("/proc/mdstat").unwrap_or_default();
    let start = format!("{} : ", raid.name);
    let below = text.lines().skip_while(|line| !line.starts_with(&start)).skip(1).take_while(|line| line.starts_with(' '));
    below.map(|line| line.trim().to_string()).filter(|line| !line.is_empty()).collect()
}

/// "12.6%", and how many minutes are left, from a line such as "[==>....]  recovery = 12.6% (37043392/292945152) finish=127.5min speed=33440K/sec".
fn progress(lines: &[String]) -> Option<(String, Option<u64>)> {
    let words = |line: &String| line.split_whitespace().map(String::from).collect::<Vec<_>>();
    let line = lines.iter().map(words).find(|line| line.iter().any(|word| word.ends_with('%')))?;
    let left = line.iter().find_map(|word| word.strip_prefix("finish=")?.strip_suffix("min")?.parse::<f64>().ok());
    Some((line.into_iter().find(|word| word.ends_with('%'))?, left.map(|n| n.round().max(1.0) as u64)))
}

/// How it is, in words. lines: what `lines` found.
pub fn state(raid: &Raid, lines: &[String]) -> String {
    let mut parts = vec![match health(raid) {
        Health::Stopped => tr!("Not started"),
        Health::Lacks if raid.can_lose() > 0 => tr!("{n} of {all} drives missing. It still works", n = raid.missing.max(1), all = raid.drives),
        Health::Lacks => tr!("{n} of {all} drives missing. If another one breaks, files are gone", n = raid.missing.max(1), all = raid.drives),
        Health::Whole => tr!("Whole"),
    }];
    let doing = match raid.doing.as_str() {
        "check" => tr!("it is being checked"),
        "resync" => tr!("its drives are being compared"),
        "recover" => tr!("a drive is being filled"),
        "repair" => tr!("it is being repaired"),
        "reshape" => tr!("it is being rebuilt"),
        _ => String::new(),
    };
    if !doing.is_empty() {
        parts.push(match progress(lines) {
            Some((done, Some(left))) => tr!("{doing}: {done}, about {n} minutes left", doing, done, n = left),
            Some((done, None)) => format!("{doing}: {done}"),
            None => doing,
        });
    }
    parts.join("; ")
}

pub fn member_state(raid: &Raid, member: &Member) -> String {
    match member.state {
        State::Broken => tr!("Broken, or it didn't answer any more"),
        _ if !raid.runs => tr!("Belongs to it"), // the kernel doesn't say more of one that doesn't run
        State::Whole => tr!("Works"),
        State::Journal => tr!("Keeps the journal of the RAID"),
        State::Spare if raid.missing > 0 && raid.is_busy() => tr!("Is being filled"),
        State::Spare => tr!("Waits as a spare"),
    }
}

/// Drives that belong to a RAID which hasn't started.
pub fn waiting(blocks: &[Block], raids: &[Raid]) -> Vec<Block> {
    let of_raid = |b: &&Block| b.holds == "linux_raid_member" && b.inside.is_empty();
    let known = |b: &Block| raids.iter().any(|raid| raid.members.iter().any(|m| Some(m.name.as_str()) == b.plain()));
    blocks.iter().flat_map(Block::all).filter(of_raid).filter(|b| !known(b)).cloned().collect()
}

// ---------- the steps -------------------------------------------------------------

fn step(action: String, title: String, note: String) -> Fix {
    Fix { record: "tool".into(), group: String::new(), ..Fix::admin(format!("{} {action}", raid::ACTION), title, note) }
}

/// Such as "USB": a cable that comes loose is like a drive that breaks.
fn plugged(around: &Around, target: &Target) -> bool {
    around.block(&target.disk.name).is_some_and(|b| b.plugged)
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Wish {
    pub name: String,
    pub level: String,
    /// The file system on it, or "-".
    pub kind: String,
    /// What `Target::words` says of each drive.
    pub drives: Vec<String>,
}

pub fn make(pc: &Pc, wish: &Wish) -> Result<Fix, String> {
    let around = Around::of(pc);
    let name = wish.name.trim();
    if !raid::is_name(name) {
        return Err(tr!("The name can have letters, numbers and hyphens, and starts with a letter."));
    }
    if pc.path(format!("/dev/md/{name}")).symlink_metadata().is_ok() {
        return Err(tr!("There is a RAID of that name already."));
    }
    let fewest = LEVELS.iter().find(|(level, _)| *level == wish.level).map_or(2, |(_, fewest)| *fewest);
    if wish.drives.len() < fewest {
        return Err(tr!("This kind needs at least {n} drives.", n = fewest));
    }
    let mut all: Vec<Target> = vec![];
    for words in &wish.drives {
        let target = erase::chosen(pc, &around, words)?;
        if all.iter().any(|other| other.disk.drive == target.disk.drive) {
            return Err(tr!("Two of them are on the same drive. When that one breaks, both are gone."));
        }
        if target.disk.size < disk::SMALLEST {
            return Err(tr!("{name} is too small for that.", name = target.name));
        }
        all.push(target);
    }
    let sizes: Vec<u64> = all.iter().map(|target| target.disk.size).collect();
    let (least, most) = (sizes.iter().min().copied().unwrap_or_default(), sizes.iter().max().copied().unwrap_or_default());
    let mut note = vec![good_for(&wish.level) + ".", tr!("There will be about {size} for files.", size = human(raid::size(&wish.level, &sizes)))];
    if wish.level != "0" {
        note.push(tr!("Its drives are compared once in the background, which can take hours. The RAID can be used meanwhile."));
        if most - least > most / 50 {
            note.push(tr!("The drives aren't of the same size. Of the larger ones, a part stays unused."));
        }
    }
    if all.iter().any(|target| plugged(&around, target)) {
        note.push(tr!("At least one of them is plugged in from outside. A loose cable is then like a drive that breaks."));
    }
    note.push(tr!("A RAID isn't a backup: what is deleted or damaged is so on all drives at once."));
    let words: Vec<String> = all.iter().map(Target::words).collect();
    let action = format!("{} new {name} {} {} {}", raid::ACTION, wish.level, wish.kind, words.join(" "));
    Ok(erase::step(action, tr!("Make the RAID {name}", name), note.join("\n"), &all.iter().collect::<Vec<_>>()))
}

/// The drives that this one could take.
pub fn fits(pc: &Pc, raid: &Raid, free: &[Target]) -> Vec<Target> {
    let bare = raid.is_bare(pc);
    let own: Vec<&str> = raid.members.iter().map(|m| m.name.as_str()).collect();
    let is_own = |target: &Target| own.iter().any(|name| *name == target.disk.name || disk::first_part(&target.disk.drive) == *name);
    free.iter().filter(|target| raid.has_room_on(&target.disk, bare) && !is_own(target)).cloned().collect()
}

/// words: what `Target::words` says of the drive.
pub fn add(pc: &Pc, raid: &Raid, words: &str) -> Result<Fix, String> {
    let around = Around::of(pc);
    let target = erase::chosen(pc, &around, words)?;
    let note = match raid.missing {
        0 => tr!("It becomes a spare: when another drive breaks, the RAID takes this one by itself."),
        _ => tr!("The RAID fills it with data in the background, which can take hours. The PC can be used meanwhile."),
    };
    let action = format!("{} add {} {} {}", raid::ACTION, raid.name, raid.mark, target.words());
    Ok(erase::step(action, tr!("Add {drive} to the RAID {name}", drive = target.name, name = name(pc, raid)), note, &[&target]))
}

pub fn out(pc: &Pc, raid: &Raid, member: &Member) -> Result<Fix, String> {
    if !raid.can_go(&member.name) {
        return Err(match () {
            () if !raid.runs => tr!("The RAID doesn't run. Start it first."),
            () if member.state == State::Journal => {
                tr!("All that is written to this RAID goes through this drive first. Without it, nothing more could be written.")
            }
            () if raid.is_busy() => tr!("The RAID is at work. Wait until that is done."),
            () if !raid.has_spares() => tr!("All drives of this kind of RAID are needed for its files."),
            () => tr!("Without this drive, files would be gone. Add another one first, and wait until it is filled."),
        });
    }
    let note = match member.state {
        State::Whole if raid.can_lose() < 2 => tr!("After that, no other drive may break until the RAID has a new one."),
        State::Whole => tr!("After that, the RAID has one drive less."),
        _ => tr!("The files of the RAID stay as they are."),
    };
    let title = tr!("Take {drive} out of the RAID {name}", drive = member.name, name = name(pc, raid));
    let grave = member.state == State::Whole;
    Ok(Fix { grave, ..step(format!("out {} {} {} -", raid.name, raid.mark, member.name), title, note) })
}

pub fn start() -> Fix {
    step("start".into(), tr!("Start the RAIDs that wait"), tr!("mdadm looks at all drives, and puts together those that belong to each other."))
}

fn simple(raid: &Raid, how: &str, title: String, note: String) -> Fix {
    step(format!("{how} {} {}", raid.name, raid.mark), title, note)
}

/// Starts one that waits because a drive is missing.
pub fn run(pc: &Pc, raid: &Raid) -> Fix {
    let note = tr!("It didn't start by itself, most of the time because a drive is missing. If you can plug that one in again, do so first.");
    simple(raid, "run", tr!("Start the RAID {name}", name = name(pc, raid)), note)
}

pub fn check(pc: &Pc, raid: &Raid) -> Fix {
    let note = tr!(
        "All drives are read and compared, in the background. That finds places that can't be read before a drive breaks. It can take hours, and the PC is a little slower meanwhile."
    );
    simple(raid, "check", tr!("Check the RAID {name}", name = name(pc, raid)), note)
}

pub fn stop_check(pc: &Pc, raid: &Raid) -> Fix {
    simple(raid, "stop-check", tr!("Stop the check of the RAID {name}", name = name(pc, raid)), String::new())
}

pub fn stop(pc: &Pc, raid: &Raid) -> Result<Fix, String> {
    if let Some(no @ (No::Used(_) | No::Swap | No::Held(_))) = disk::one(pc, &raid.name).and_then(|disk| disk.no) {
        return Err(drives::why_not(pc, &no));
    }
    let note = tr!("Its files can't be opened after that, but they stay. It starts again with the PC, or here. Close its files first.");
    Ok(simple(raid, "stop", tr!("Stop the RAID {name}", name = name(pc, raid)), note))
}

pub fn delete(pc: &Pc, raid: &Raid) -> Result<Fix, String> {
    let around = Around::of(pc);
    let target = around.target(pc, &raid.name);
    if let Some(target) = target.as_ref().filter(|target| !target.about.no.is_empty()) {
        return Err(target.about.no.clone());
    }
    // it doesn't run, so nobody can look into it
    let unknown = around.about(pc, &raid.name, &[], &[Shut::default()], None);
    if target.is_none() && !unknown.no.is_empty() {
        return Err(unknown.no);
    }
    let mut lost = vec![tr!("The RAID is taken apart, and nothing brings back what is on it now:")];
    lost.push(format!("  {}", name(pc, raid)));
    if let Some(target) = &target {
        lost.extend(target.about.holds.iter().map(|line| format!("    {line}")));
        lost.extend(target.about.cautions.iter().cloned());
    } else {
        lost.push(format!("    {}", tr!("It couldn't be found out what is on it.")));
        lost.push(tr!("The RAID doesn't run, so nobody can look into it. It can have files, also some that this PC needs at each start."));
    }
    let drives: Vec<&str> = raid.members.iter().map(|m| m.name.as_str()).collect();
    let note = tr!("Its drives are free after that: {names}.", names = drives.join(", "));
    let fix = simple(raid, "delete", tr!("Delete the RAID {name}", name = name(pc, raid)), note);
    Ok(Fix { lost: lost.join("\n"), twice: true, ..fix })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;
    use crew_base::raid::made_up;
    use crew_base::stick;

    fn pc() -> Home {
        let home = Home::new();
        for (name, port, blocks) in [("sdb", "ata1", 9 << 20), ("sdc", "ata2", 8 << 20), ("sdd", "ata3", 8 << 20), ("sde", "ata4", 6 << 20)] {
            stick::made_up::drive(&home.pc, name, port, blocks, 1);
        }
        home
    }

    #[test]
    fn a_new_one() {
        let home = pc();
        let free = Around::of(&home.pc).free(&home.pc, false);
        assert_eq!(free.iter().map(|t| t.disk.name.as_str()).collect::<Vec<_>>(), ["sdb", "sdc", "sdd", "sde"]);
        let words: Vec<String> = free.iter().map(Target::words).collect();
        let wish = |name: &str, level: &str, drives: &[&String]| Wish {
            name: name.into(),
            level: level.into(),
            kind: "ext4".into(),
            drives: drives.iter().map(|words| (*words).clone()).collect(),
        };
        let fix = make(&home.pc, &wish("files", "5", &[&words[0], &words[1], &words[2]])).unwrap();
        assert_eq!(fix.id, format!("raid new files 5 ext4 {} {} {}", words[0], words[1], words[2]));
        assert!(fix.twice && fix.note.contains("about 8.0 GB") && fix.note.contains("stays unused") && !fix.note.contains("cable"), "{}", fix.note);
        let of = |name: &str, level: &str, drives: &[&String]| make(&home.pc, &wish(name, level, drives)).unwrap_err();
        assert_eq!(of("files", "5", &[&words[0], &words[1]]), "This kind needs at least 3 drives.");
        assert!(of("my files", "1", &[&words[0], &words[1]]).starts_with("The name can have"));
        assert!(of("files", "1", &[&words[0], &words[0]]).starts_with("Two of them"));
        assert!(of("files", "1", &[&words[0], &"sdc other".to_string()]).starts_with("Another drive"));
        assert_eq!(levels().len(), 5);
    }

    #[test]
    fn one_that_is_there() {
        let home = pc();
        made_up::raid(&home.pc, "md0", "raid1", 2, &[("sdb1", "in_sync"), ("sdc1", "in_sync")]);
        let one = || raid::one(&home.pc, "md0").unwrap();
        let mark = one().mark;
        assert_eq!((state(&one(), &[]), health(&one()), about(&one())), ("Whole".into(), Health::Whole, "RAID 1: the same on each drive".into()));
        let member = |n: usize| one().members[n].clone();
        let fix = out(&home.pc, &one(), &member(0)).unwrap();
        assert_eq!((fix.id, fix.grave), (format!("raid out md0 {mark} sdb1 -"), true));
        let free = fits(&home.pc, &one(), &Around::of(&home.pc).free(&home.pc, false));
        assert_eq!(free.iter().map(|t| t.disk.name.as_str()).collect::<Vec<_>>(), ["sdd", "sde"]);
        let fix = add(&home.pc, &one(), &free[0].words()).unwrap();
        assert!(fix.id.starts_with(&format!("raid add md0 {mark} sdd ")) && fix.twice && fix.note.contains("spare"));
        let fix = delete(&home.pc, &one()).unwrap();
        assert!(fix.twice && fix.id == format!("raid delete md0 {mark}") && fix.note.contains("sdb1, sdc1"), "{}", fix.note);
        assert_eq!(check(&home.pc, &one()).id, format!("raid check md0 {mark}"));
        // one is gone, and another one is being filled
        made_up::raid(&home.pc, "md0", "raid1", 2, &[("sdb1", "in_sync"), ("sdc1", "spare")]);
        home.pc.put("/sys/block/md0/md/sync_action", "recover\n");
        home.pc.put(
            "/proc/mdstat",
            "md0 : active raid1 sdc1[2] sdb1[0]\n      292945152 blocks [2/1] [U_]\n      [==>....]  recovery = 12.6% (37043392/292945152) finish=127.5min speed=33440K/sec\n\nunused devices: <none>\n",
        );
        let said = state(&one(), &lines(&home.pc, &one()));
        assert_eq!(said, "1 of 2 drives missing. If another one breaks, files are gone; a drive is being filled: 12.6%, about 128 minutes left");
        assert_eq!((member_state(&one(), &member(1)), health(&one())), ("Is being filled".into(), Health::Lacks));
        assert!(out(&home.pc, &one(), &member(0)).unwrap_err().contains("at work"));
        home.pc.put("/sys/block/md0/md/sync_action", "idle\n");
        assert!(out(&home.pc, &one(), &member(0)).unwrap_err().contains("files would be gone"));
    }

    #[test]
    fn what_it_is_called() {
        let home = pc();
        made_up::raid(&home.pc, "md127", "raid1", 2, &[("sdb1", "in_sync"), ("sdc1", "in_sync")]);
        let one = raid::one(&home.pc, "md127").unwrap();
        assert_eq!(name(&home.pc, &one), "md127");
        std::fs::create_dir_all(home.pc.path("/dev/md")).unwrap();
        std::os::unix::fs::symlink("../md127", home.pc.path("/dev/md/pc:files")).unwrap();
        assert_eq!(name(&home.pc, &one), "files (md127)");
    }
}
