// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Files that are there more than once. Two are only the same if all of their content is. Nothing is chosen for the user, one of each always
//! stays, and the others go into the Trash.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::cleanup::{self, Programs, Stat, blind, shown};
use crate::copies::{self, Backup, Place};
use crate::files;
use crate::keep::{self, stays};
use crate::launchers;
use crate::loose::{self, THEIRS};
use crate::pc::{Emit, Pc, in_folder};
use crate::step::{self, Fix, ended, job};
use crate::text::{human, reason};
use crate::{saves, sealed};
use crate::{tr, trn};

/// Smaller ones aren't worth the time.
pub const LEAST: u64 = 1 << 20;
/// First only the start and the end of a file are compared. Most that differ do so there.
const ENDS: u64 = 64 * 1024;
/// Folders in which a program needs each file where it is.
const GAMES: [&str; 4] = ["steamapps", "compatdata", "Program Files", "Program Files (x86)"];
/// Here a copy can share its space with the first one.
const SHARING: [&str; 4] = ["btrfs", "xfs", "bcachefs", "zfs"];

#[derive(Debug, Clone, PartialEq)]
pub struct Copy {
    pub path: PathBuf,
    /// As it was when it was compared.
    st: Stat,
}

impl Copy {
    /// When its content was changed the last time, in seconds since 1970.
    pub fn changed(&self) -> f64 {
        self.st.mtime
    }

    /// Nothing was written to it since then.
    fn is_as_it_was(&self) -> bool {
        Stat::of(&self.path).is_ok_and(|now| as_before(&self.st, &now))
    }
}

fn as_before(before: &Stat, now: &Stat) -> bool {
    now.is_file() && (now.id(), now.size, now.mtime, now.ctime) == (before.id(), before.size, before.mtime, before.ctime)
}

/// Files with the same content, the oldest first.
#[derive(Debug, Clone, PartialEq)]
pub struct Same {
    /// Of one of them.
    pub size: u64,
    pub copies: Vec<Copy>,
}

impl Same {
    /// What all but one of them take.
    pub fn spare(&self) -> u64 {
        self.size * (self.copies.len() as u64 - 1)
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Found {
    /// The ones that take the most space first.
    pub all: Vec<Same>,
    /// How many files were looked at.
    pub count: u64,
    /// Copies can share their space here, so less may become free.
    pub shares: bool,
}

/// What is going on.
#[derive(Debug, Clone, PartialEq)]
pub enum Now {
    /// The number of files so far, and where it is.
    Looks(u64, PathBuf),
    /// The bytes that were compared, and all there are.
    Compares(u64, u64),
}

/// A folder whose files are needed where they are, by its name.
fn is_theirs(name: &OsStr) -> bool {
    name.as_bytes().starts_with(b".") || THEIRS.iter().chain(&GAMES).any(|one| name == *one)
}

/// Why nothing is looked for in this folder. None: it is.
pub fn why_not(pc: &Pc, start: &Path) -> Option<String> {
    let inside = start.strip_prefix(&pc.home).or_else(|_| start.strip_prefix(pc.path("/"))).unwrap_or(start);
    let real = files::real_path(start);
    let games = match of_games(pc) {
        Ok(games) => games,
        Err(why) => return Some(tr!("It isn't known which files belong to games, so nothing is looked for: {why}", why)),
    };
    if inside.iter().any(is_theirs) || games.iter().any(|folder| real.starts_with(folder)) {
        return Some(tr!("This folder belongs to a program, which needs each of its files where it is. Nothing to look for here."));
    }
    let wanted = match copies::load(pc).and_then(|all| Ok((all, sealed::load(pc)?))) {
        Ok((all, _)) => wanted(pc, &all),
        Err(why) => return Some(tr!("It isn't known which files are copies of your backups, so nothing is looked for: {why}", why)),
    };
    wanted
        .iter()
        .any(|copy| real.starts_with(copy))
        .then(|| tr!("This is the copy of a backup. Each file in it is wanted, so nothing is looked for."))
}

/// The copies that the user's own backups make on this PC, the encrypted ones, and those of game saves, as real paths.
fn wanted(pc: &Pc, all: &[Backup]) -> Vec<PathBuf> {
    let shut = sealed::load(pc).unwrap_or_default();
    let shut = shut.into_iter().filter_map(|b| if let Place::Folder(to) = b.to { Some(to) } else { None });
    all.iter().flat_map(Backup::copies).chain(shut).chain(saves::place(pc)).map(|path| files::real_path(&path)).collect()
}

/// Where Lutris and Heroic have games, as real paths.
fn of_games(pc: &Pc) -> Result<Vec<PathBuf>, String> {
    Ok(launchers::folders(pc)?.iter().map(|path| files::real_path(path)).collect())
}

/// The folders below this one that aren't looked into, because of games or the user's own backups. The place of a backup counts as a whole, unless the user has
/// chosen it, or a folder in it. Then the copies in it still do.
fn left_out(pc: &Pc, start: &Path) -> HashSet<PathBuf> {
    // when one of these can't be read, `why_not` has said so
    let (all, games) = (copies::load(pc).unwrap_or_default(), of_games(pc).unwrap_or_default());
    let places = all.iter().filter_map(|b| if let Place::Folder(to) = &b.to { Some(files::real_path(to)) } else { None });
    let whole = files::real_path(start);
    let here = |path: PathBuf| path.strip_prefix(&whole).ok().map(|rest| start.join(rest));
    places.chain(wanted(pc, &all)).chain(games).filter_map(here).collect()
}

fn shares(pc: &Pc, start: &Path) -> bool {
    let table = files::mount_table(pc);
    let around = table.iter().filter(|m| start.starts_with(&m.place)).max_by_key(|m| m.place.as_os_str().len());
    around.is_some_and(|m| SHARING.contains(&m.kind.as_str()))
}

/// The user's own files below a folder, by their size.
fn by_size(pc: &Pc, start: &Path, tell: &mut dyn FnMut(Now), stop: &dyn Fn() -> bool) -> Option<(HashMap<u64, Vec<Copy>>, u64)> {
    let (mut all, mut count): (HashMap<u64, Vec<Copy>>, u64) = (HashMap::new(), 0);
    let Ok(disk) = start.metadata().map(|m| m.dev()) else { return Some((all, 0)) };
    let me = nix::unistd::geteuid().as_raw();
    let (left_out, mut mounted) = (left_out(pc, start), cleanup::mounts(pc));
    mounted.extend(files::mount_points(pc)); // those elsewhere, too
    // nothing may be moved if the list can't be read, and then the step says so
    let never = keep::guard(pc).unwrap_or_default();
    let mut todo = vec![start.to_path_buf()];
    while let Some(folder) = todo.pop() {
        if stop() {
            return None;
        }
        tell(Now::Looks(count, folder.clone()));
        for path in in_folder(&folder) {
            let (Ok(m), Some(name)) = (path.symlink_metadata(), path.file_name()) else { continue };
            if m.is_dir() {
                // another disk, a snapshot of this one, or a folder that is also there under another name
                if m.dev() == disk && !mounted.contains(&path) && !is_theirs(name) && !left_out.contains(&path) && !never.covers(&path) {
                    todo.push(path);
                }
                continue;
            }
            if !m.is_file() || name.as_bytes().starts_with(b".") {
                continue;
            }
            count += 1;
            // with a second name, its space stays taken when one of them goes
            if m.len() >= LEAST && m.nlink() == 1 && m.uid() == me && !never.near(&path) {
                all.entry(m.len()).or_default().push(Copy { path, st: (&m).into() });
            }
        }
    }
    all.retain(|_, copies| copies.len() > 1);
    Some((all, count))
}

/// Reads without leaving a trace: when a file was used the last time is nothing that this may change.
fn open(path: &Path) -> io::Result<File> {
    let with = |more: i32| OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | more).open(path);
    with(libc::O_NOATIME).or_else(|_| with(0))
}

type Sum = [u8; 32];

/// The start and the end of a file.
fn ends(copy: &Copy) -> io::Result<Sum> {
    let mut file = open(&copy.path)?;
    let mut sum = Sha256::new();
    let mut part = vec![];
    (&mut file).take(ENDS).read_to_end(&mut part)?;
    sum.update(&part);
    part.clear();
    file.seek(SeekFrom::Start(copy.st.size.saturating_sub(ENDS).max(ENDS.min(copy.st.size))))?;
    file.take(ENDS).read_to_end(&mut part)?;
    sum.update(&part);
    Ok(sum.finalize().into())
}

/// All of a file. None: it was stopped. read: hears how much more was read.
fn whole(copy: &Copy, read: &mut dyn FnMut(u64), stop: &dyn Fn() -> bool) -> Option<io::Result<Sum>> {
    let mut file = match open(&copy.path) {
        Ok(file) => file,
        Err(e) => return Some(Err(e)),
    };
    let (mut sum, mut part) = (Sha256::new(), vec![0; 1 << 20]);
    loop {
        if stop() {
            return None;
        }
        match file.read(&mut part) {
            Ok(0) => return Some(Ok(sum.finalize().into())),
            Ok(n) => {
                sum.update(&part[..n]);
                read(n as u64);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Some(Err(e)),
        }
    }
}

fn groups(copies: Vec<(Sum, Copy)>) -> Vec<Vec<Copy>> {
    let mut all: HashMap<Sum, Vec<Copy>> = HashMap::new();
    for (sum, copy) in copies {
        all.entry(sum).or_default().push(copy);
    }
    all.into_values().filter(|copies| copies.len() > 1).collect()
}

/// Looks for files with the same content below a folder. None if it was stopped.
pub fn look(pc: &Pc, start: &Path, tell: &mut dyn FnMut(Now), stop: &dyn Fn() -> bool) -> Option<Found> {
    let (sizes, count) = by_size(pc, start, tell, stop)?;
    let mut alike = vec![];
    for copies in sizes.into_values() {
        if stop() {
            return None;
        }
        // what can't be read isn't the same as anything
        alike.extend(groups(copies.into_iter().filter_map(|copy| Some((ends(&copy).ok()?, copy))).collect()));
    }
    let of = alike.iter().flatten().map(|copy| copy.st.size).sum();
    let mut done = 0;
    let mut all = vec![];
    for copies in alike {
        let mut sums = vec![];
        for copy in copies {
            let until = done + copy.st.size;
            let mut read = |more: u64| {
                done = (done + more).min(until);
                tell(Now::Compares(done, of));
            };
            let sum = whole(&copy, &mut read, stop)?;
            done = until;
            // it may have been written to while it was read
            if let Some(sum) = sum.ok().filter(|_| copy.is_as_it_was()) {
                sums.push((sum, copy));
            }
        }
        all.extend(groups(sums));
    }
    let mut all: Vec<Same> = all
        .into_iter()
        .map(|mut copies| {
            copies.sort_by(|a, b| a.changed().total_cmp(&b.changed()).then_with(|| a.path.cmp(&b.path)));
            Same { size: copies[0].st.size, copies }
        })
        .collect();
    all.sort_by(|a, b| b.spare().cmp(&a.spare()).then_with(|| a.copies[0].path.cmp(&b.copies[0].path)));
    Some(Found { all, count, shares: shares(pc, start) })
}

/// Some of the copies of a file, which should go. The others stay.
#[derive(Debug, Clone)]
pub struct Chosen {
    pub go: Vec<Copy>,
    pub stay: Vec<Copy>,
}

/// Moves one copy, if it is still what was shown, and if one that stays is too.
fn away(pc: &Pc, copy: &Copy, stay: &[Copy], now: &Programs) -> Result<(), String> {
    let never = keep::guard(pc).map_err(|e| e.to_string())?;
    if never.near(&copy.path) {
        return Err(stays());
    }
    if !copy.is_as_it_was() {
        return Err(tr!("it isn't what it was in the list any more"));
    }
    if !stay.iter().any(|other| other.st.id() != copy.st.id() && other.is_as_it_was()) {
        return Err(tr!("it stays, because no other copy of it is left as it was"));
    }
    if now.in_use().contains(&copy.st.id()) {
        return Err(tr!("it stays, because a program has it open"));
    }
    loose::into_trash(pc, &copy.path).map_err(|e| reason(&e))
}

fn move_all(pc: &Pc, all: &[Chosen], emit: &mut dyn Emit) -> i32 {
    let now = Programs::now(pc);
    if let Some(why) = blind(pc, &now) {
        emit.line(&why);
        return ended::FAILED;
    }
    let (mut done, mut failed) = (0, 0);
    for Chosen { go, stay } in all {
        for copy in go {
            let said = away(pc, copy, stay, &now);
            if said.is_ok() {
                done += 1
            } else {
                failed += 1
            }
            emit.line(&format!("{}: {}", shown(pc, &copy.path), said.map_or_else(|why| why, |()| tr!("in the Trash now"))));
        }
    }
    step::of_many(failed, done + failed)
}

/// The step that moves them into the Trash. None: there is nothing to move, or no copy of one of them would be left.
pub fn fix(pc: &Pc, chosen: Vec<Chosen>) -> Option<Fix> {
    let chosen: Vec<Chosen> = chosen.into_iter().filter(|one| !one.go.is_empty()).collect();
    if chosen.is_empty() || chosen.iter().any(|one| one.stay.is_empty()) {
        return None;
    }
    let paths: Vec<String> = chosen.iter().flat_map(|one| &one.go).map(|copy| shown(pc, &copy.path)).collect();
    let size: u64 = chosen.iter().flat_map(|one| &one.go).map(|copy| copy.st.size).sum();
    let mut note = paths.iter().map(|path| format!("  {path}")).collect::<Vec<_>>().join("\n");
    note += &format!(
        "\n{} {}",
        tr!("At least one copy of each stays. You can put these back from the Trash with your file manager."),
        tr!("The room of {size} is only free once the Trash is emptied.", size = human(size))
    );
    let title = trn!("Move {n} duplicate into the Trash", "Move {n} duplicates into the Trash", paths.len());
    let all = Arc::new(chosen);
    let work = job(move |pc, emit| move_all(pc, &all, emit));
    Some(Fix { record: "tool".into(), group: String::new(), partly: step::in_part(), ..Fix::own("duplicates", title, note, work) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::{Home, act};
    use std::fs;
    use std::os::unix::fs::symlink;

    fn big(fill: u8) -> Vec<u8> {
        vec![fill; LEAST as usize]
    }

    fn find(home: &Home) -> Found {
        look(&home.pc, &home.pc.home, &mut |_| {}, &|| false).unwrap()
    }

    fn names(home: &Home, found: &Found) -> Vec<Vec<String>> {
        let name = |copy: &Copy| copy.path.strip_prefix(&home.pc.home).unwrap().display().to_string();
        found.all.iter().map(|same| same.copies.iter().map(name).collect()).collect()
    }

    fn chosen(same: &Same, go: &[usize]) -> Chosen {
        let (go, stay): (Vec<_>, Vec<_>) = same.copies.iter().cloned().enumerate().partition(|(n, _)| go.contains(n));
        let only = |all: Vec<(usize, Copy)>| all.into_iter().map(|(_, copy)| copy).collect();
        Chosen { go: only(go), stay: only(stay) }
    }

    #[test]
    fn only_what_is_the_same_all_through() {
        let home = Home::new();
        let old = home.put("Pictures/a.raw", big(1));
        home.age(&old, 9.0);
        home.put("a (copy).raw", big(1));
        home.put("Videos/b", [big(2), big(2)].concat());
        home.put("Videos/c", [big(2), big(2)].concat());
        // the same size, and the same start and end
        let mut inside = [big(2), big(2)].concat();
        inside[LEAST as usize] = 7;
        home.put("Videos/d", inside);
        home.put("Videos/e", big(3));
        home.put("small", "x");
        home.put("small too", "x");
        let found = find(&home);
        assert_eq!(names(&home, &found), [vec!["Videos/b", "Videos/c"], vec!["Pictures/a.raw", "a (copy).raw"]]);
        assert_eq!((found.count, found.all[0].size, found.all[0].spare()), (8, 2 * LEAST, 2 * LEAST));
    }

    #[test]
    fn what_is_needed_twice_is_left_out() {
        let home = Home::new();
        let one = home.put("one", big(1));
        for name in ["project/.git/x", "project/node_modules/x", ".config/x", ".x", "Games/steamapps/common/g/x", "wine/drive_c/x"] {
            home.put(name, big(1));
        }
        fs::hard_link(home.put("two names", big(5)), home.path("another name")).unwrap();
        home.put("same as two names", big(5));
        symlink(&one, home.path("link")).unwrap();
        assert_eq!(names(&home, &find(&home)), Vec::<Vec<String>>::new());
        for (folder, theirs) in [("Games/steamapps/common/g", true), (".config", true), ("Games", false), ("", false)] {
            assert_eq!(why_not(&home.pc, &home.path(folder)).is_some(), theirs, "{folder}");
        }
        // the place of a backup
        home.put("Backup/one", big(1));
        assert_eq!(names(&home, &find(&home)), [["one", "Backup/one"]]);
        let backup = copies::Backup {
            id: "1".into(),
            name: "Mine".into(),
            from: home.path("Pictures"),
            to: Place::Folder(home.path("Backup")),
            gone: copies::Gone::Kept,
            skip: vec![],
            no_caches: true,
            last: None,
            good: None,
            marked: false,
            through: false,
            clean: false,
            inside: vec![],
        };
        copies::put(&home.pc, backup).unwrap();
        assert!(find(&home).all.is_empty());
        // an encrypted one
        home.put("Shut/data/one", big(1));
        assert_eq!(names(&home, &find(&home)).len(), 1);
        let row = format!(
            r#"[{{"id": "1", "name": "Shut", "from": ["/x"], "kind": "folder", "folder": {:?}, "skip": [], "no caches": true, "keep": "all"}}]"#,
            home.path("Shut")
        );
        home.put(".config/tux-crew/encrypted-backups.json", row);
        assert!(find(&home).all.is_empty() && why_not(&home.pc, &home.path("Shut/data")).is_some());
        // and the copies of game saves
        home.put("Saves/one", big(1));
        assert_eq!(names(&home, &find(&home)).len(), 1);
        saves::set_place(&home.pc, &home.path("Saves")).unwrap();
        fs::rename(home.path("Saves/one"), saves::place(&home.pc).unwrap().join("one")).unwrap();
        assert!(find(&home).all.is_empty());
    }

    #[test]
    fn it_can_be_stopped_and_says_what_it_does() {
        let home = Home::new();
        home.put("a", big(1));
        home.put("b", big(1));
        let mut said = vec![];
        look(&home.pc, &home.pc.home, &mut |now| said.push(now), &|| false).unwrap();
        assert_eq!((&said[0], said.last().unwrap()), (&Now::Looks(0, home.pc.home.clone()), &Now::Compares(2 * LEAST, 2 * LEAST)));
        assert_eq!(look(&home.pc, &home.pc.home, &mut |_| {}, &|| true), None);
        let asked = std::cell::Cell::new(0);
        let later = || asked.replace(asked.get() + 1) > 2;
        assert_eq!(look(&home.pc, &home.pc.home, &mut |_| {}, &later), None);
    }

    #[test]
    fn the_chosen_ones_go_into_the_trash() {
        let home = Home::new();
        for name in ["a", "b", "c"] {
            home.put(name, big(1));
        }
        let found = find(&home);
        let step = fix(&home.pc, vec![chosen(&found.all[0], &[0, 2])]).unwrap();
        assert!(!step.root && !step.free && step.note.starts_with("  ~/a\n  ~/c\nAt least one copy of each stays."), "{}", step.note);
        let (code, said) = act(&home.pc, &step);
        assert_eq!((code, said.len()), (ended::DONE, 2));
        assert!(!home.path("a").exists() && home.path("b").exists() && !home.path("c").exists());
        assert_eq!(fs::read(home.path(".local/share/Trash/files/a")).unwrap(), big(1));
    }

    #[test]
    fn one_of_them_always_stays() {
        let home = Home::new();
        for name in ["a", "b", "c"] {
            home.put(name, big(1));
        }
        let found = find(&home);
        assert!(fix(&home.pc, vec![chosen(&found.all[0], &[0, 1, 2])]).is_none() && fix(&home.pc, vec![chosen(&found.all[0], &[])]).is_none());
        // the one that should stay was changed meanwhile, so the other two are all that is left
        let step = fix(&home.pc, vec![chosen(&found.all[0], &[0, 1])]).unwrap();
        home.put("c", "something new");
        let (code, said) = act(&home.pc, &step);
        assert_eq!(code, ended::FAILED);
        assert_eq!(said[0], "~/a: it stays, because no other copy of it is left as it was");
        assert!(home.path("a").exists() && home.path("b").exists());
    }

    /// Also when the search starts right at them.
    #[test]
    fn games_of_other_programs() {
        let home = Home::new();
        launchers::samples::heroic(&home.pc);
        launchers::samples::lutris(&home.pc);
        for file in ["Games/Heroic/Quail/data", "Games/Heroic/Saves_Backup/Quail/save", "Games/lake/data", "Downloads/one", "Games/gone/two"] {
            home.put(file, big(1));
        }
        let found = find(&home);
        assert_eq!(names(&home, &found), [["Downloads/one", "Games/gone/two"]]);
        for (folder, yes) in [("Games/lake", true), ("Games/Heroic/Saves_Backup", true), ("Games", false), ("Downloads", false)] {
            assert_eq!(why_not(&home.pc, &home.pc.home.join(folder)).is_some(), yes, "{folder}");
        }
        assert!(launchers::folders(&home.pc).unwrap().contains(&home.pc.path("/mnt/games/Quail")));
        home.put(&format!("{}/pga.db", launchers::samples::LUTRIS), "no database");
        let why = why_not(&home.pc, &home.pc.home).unwrap();
        assert!(why.starts_with("It isn't known which files belong to games, so nothing is looked for: The list of games of Lutris"), "{why}");
    }

    #[test]
    fn copies_of_a_backup_are_wanted() {
        let home = Home::new();
        for name in ["USB/Documents/a", "USB/Documents, older versions/a", "USB/own/a", "USB/own/b"] {
            home.put(name, big(1));
        }
        let file = home.put(".config/tux-crew/backups.json", "[]");
        let backup = copies::Backup {
            id: "a".into(),
            name: "A".into(),
            from: home.path("Documents"),
            to: Place::Folder(home.path("USB")),
            gone: copies::Gone::Kept,
            skip: vec![],
            no_caches: true,
            last: None,
            good: None,
            marked: false,
            through: false,
            clean: false,
            inside: vec![],
        };
        copies::put(&home.pc, backup).unwrap();
        let found = |start: &str| look(&home.pc, &home.path(start), &mut |_| {}, &|| false).unwrap();
        assert_eq!(names(&home, &found("USB")), [vec!["USB/own/a", "USB/own/b"]]);
        for (start, why) in [("USB", false), ("USB/Documents", true), ("USB/Documents, older versions", true), ("USB/own", false)] {
            assert_eq!(why_not(&home.pc, &home.path(start)).is_some(), why, "{start}");
        }
        fs::write(&file, "x").unwrap();
        assert!(why_not(&home.pc, &home.path("USB")).unwrap().contains("the list of backups is damaged"));
    }

    #[test]
    fn what_must_stay_stays() {
        let home = Home::new();
        for name in ["keep/a", "b", "c", "d", "e"] {
            home.put(name, big(1));
        }
        let found = find(&home);
        assert_eq!(names(&home, &found)[0].len(), 5);
        let at = |name: &str| found.all[0].copies.iter().position(|copy| copy.path == home.path(name)).unwrap();
        let step = fix(&home.pc, vec![chosen(&found.all[0], &[at("keep/a"), at("b"), at("c"), at("d")])]).unwrap();
        home.keep(&["keep"]);
        home.put("b", big(2));
        home.process("player", &[&home.path("c")], &[]);
        let (code, mut said) = act(&home.pc, &step);
        said.sort();
        assert_eq!(code, ended::PARTLY);
        assert!(
            said[0].starts_with("~/b: it isn't what it was") && said[1].contains("a program has it open") && said[2] == "~/d: in the Trash now",
            "{said:?}"
        );
        assert!(home.path("keep/a").exists() && home.path("c").exists() && !home.path("d").exists());
        home.damage();
        assert_eq!(act(&home.pc, &fix(&home.pc, vec![chosen(&found.all[0], &[at("c")])]).unwrap()).0, ended::FAILED);
        assert!(home.path("c").exists());
    }
}
