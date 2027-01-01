// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Emptying the Trash, and those that Flatpak and Snap apps have for themselves. Deletes only what its list showed. No window code in here.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, Permissions};
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use nix::fcntl::OFlag;
use nix::sys::stat::Mode;
use nix::unistd::UnlinkatFlags;

use crate::cleanup::{DAY, Disks, Id, Programs, Stat, blind, entries, find, names_in, on_disk, open_folder, shown};
use crate::files::mounted_in;
use crate::keep::{self, Guard};
use crate::pc::{Emit, Pc, in_folder};
use crate::step::{Fix, Job, ended, job};
use crate::text::{human, reason};
use crate::tr;

/// The Trash folders of apps that have a home folder of their own. A link leads to another Trash, such as the user's own.
pub fn of_apps(pc: &Pc) -> Vec<PathBuf> {
    let mut disks = Disks::now(pc);
    let all = [".var/app/*/data/Trash", "snap/*/*/.local/share/Trash"].into_iter().flat_map(|place| find(pc, place));
    all.filter(|t| !t.is_symlink() && !disks.lead_away(&t.join("files"))).collect()
}

/// Those at the top of other drives of this PC, such as a stick, for what was deleted there.
fn of_drives(pc: &Pc) -> Vec<PathBuf> {
    let drives = crate::files::mount_table(pc).into_iter().filter(|mount| mount.source.starts_with("/dev"));
    let places = drives.flat_map(|mount| [format!(".Trash-{}", pc.uid), format!(".Trash/{}", pc.uid)].map(|name| pc.path(mount.place.join(name))));
    let mut all: Vec<PathBuf> = places.collect();
    all.sort();
    all.dedup();
    all
}

/// How many things are in all that a file manager would show.
pub fn count(pc: &Pc) -> usize {
    let all: Vec<PathBuf> = own(pc).into_iter().chain(of_apps(pc)).chain(of_drives(pc)).collect();
    all.iter().map(|trash| inside(trash, "files").len()).sum()
}

/// The Trash of the user, which the file manager shows.
fn own(pc: &Pc) -> Vec<PathBuf> {
    vec![pc.data_home().join("Trash")]
}

/// What is in one of its folders, unless that is a link.
fn inside(trash: &Path, folder: &str) -> Vec<PathBuf> {
    let folder = trash.join(folder);
    if Stat::of(&folder).is_ok_and(|st| st.is_dir()) { in_folder(&folder) } else { vec![] }
}

/// Where each file came from is in a note next to it. The name of the file, for the name of a note.
fn file_of(note: &OsStr) -> Option<&OsStr> {
    note.as_bytes().strip_suffix(b".trashinfo").map(OsStr::from_bytes)
}

fn note_of(file: &OsStr) -> OsString {
    let mut note = file.to_owned();
    note.push(".trashinfo");
    note
}

/// Notes that have lost their file. The note comes first, so a new one can still get its file.
fn lost_notes(pc: &Pc, trash: &Path) -> Vec<PathBuf> {
    let old = |note: &PathBuf| Stat::of(note).is_ok_and(|st| st.mtime < pc.now() - DAY);
    let lost = |note: &PathBuf| note.file_name().and_then(file_of).is_some_and(|file| Stat::of(&trash.join("files").join(file)).is_err());
    inside(trash, "info").into_iter().filter(|note| old(note) && lost(note)).collect()
}

fn size(pc: &Pc, item: &Path) -> u64 {
    entries(pc, item, 0.0).filter_map(|(_, st)| st).map(|st| on_disk(&st)).sum()
}

/// Some games hold read-only folders, and nothing can be deleted in those. Only folders: a file can also have a name outside of the Trash.
fn let_in(parent: BorrowedFd, name: &OsStr, st: &Stat) -> io::Result<()> {
    if st.mode & 0o700 == 0o700 {
        return Ok(());
    }
    // a folder that can't be read can still be held this way, and then its name can't lead to anything else
    let held = nix::fcntl::openat(parent, name, OFlag::O_PATH | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC, Mode::empty())?;
    fs::set_permissions(format!("/proc/self/fd/{}", held.as_raw_fd()), Permissions::from_mode(st.mode & 0o7777 | 0o700))
}

/// Deletes a file, or a folder with all that is in it, from a folder that is open. Stops at the first thing that can't go.
/// device: the disk that everything has to be on.
fn remove(parent: BorrowedFd, name: &OsStr, device: u64) -> io::Result<()> {
    let st = Stat::at(parent, name)?;
    if st.dev != device {
        return Err(io::Error::from_raw_os_error(libc::EXDEV));
    }
    if !st.is_dir() {
        return Ok(nix::unistd::unlinkat(parent, name, UnlinkatFlags::NoRemoveDir)?);
    }
    let_in(parent, name, &st)?;
    let folder = open_folder(parent, name)?;
    for inside in names_in(&folder)? {
        remove(folder.as_fd(), &inside, device)?;
    }
    drop(folder);
    Ok(nix::unistd::unlinkat(parent, name, UnlinkatFlags::RemoveDir)?)
}

/// Opens a folder of a Trash, which must not be a link itself.
fn open_in(trash: &Path, folder: &str) -> io::Result<OwnedFd> {
    let trash = nix::fcntl::open(trash, OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC, Mode::empty())?;
    open_folder(trash.as_fd(), folder.as_ref())
}

/// Removes the note of a file that is gone.
fn remove_note(trash: &Path, note: &OsStr, never: &Guard) -> io::Result<()> {
    if never.covers(&trash.join("info").join(note)) {
        return Ok(());
    }
    match open_in(trash, "info").and_then(|info| Ok(nix::unistd::unlinkat(&info, note, UnlinkatFlags::NoRemoveDir)?)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Something in a Trash that the list showed.
#[derive(Clone)]
struct Item {
    trash: PathBuf,
    path: PathBuf,
    id: Option<Id>,
}

/// What the list showed, and what it left out because of the never-touch list.
#[derive(Default)]
struct Approved {
    items: Vec<Item>,
    staying: Vec<PathBuf>,
}

/// How these Trash folders are listed, and how they are emptied. whole: the list names whole paths.
pub fn steps(places: fn(&Pc) -> Vec<PathBuf>, whole: bool) -> (Job, Job) {
    let approved = Arc::new(Mutex::new(Approved::default()));
    let for_act = approved.clone();
    let preview = job(move |pc, emit| {
        let mut approved = approved.lock().unwrap_or_else(|e| e.into_inner());
        *approved = Approved::default();
        let never = match keep::guard(pc) {
            Ok(never) => never,
            Err(e) => {
                emit.line(&e.to_string());
                return ended::KEPT;
            }
        };
        for trash in places(pc) {
            for path in inside(&trash, "files") {
                if never.near(&path) {
                    approved.staying.push(path);
                    continue;
                }
                let text = shown(pc, &path);
                let text = if whole { &text } else { text.rsplit('/').next().unwrap_or_default() };
                emit.line(&format!("{text}  {}", human(size(pc, &path))));
                approved.items.push(Item { trash: trash.clone(), id: Stat::of(&path).ok().map(|st| st.id()), path });
            }
        }
        if !approved.staying.is_empty() && approved.items.is_empty() {
            emit.line(&tr!("Everything in the Trash is on your never-touch list, so it stays."));
            return ended::KEPT;
        }
        ended::DONE
    });
    let act = job(move |pc, emit| {
        // one approval is good for one time
        let Approved { items, staying } = std::mem::take(&mut *for_act.lock().unwrap_or_else(|e| e.into_inner()));
        empty(pc, &items, &staying, emit)
    });
    (preview, act)
}

#[derive(Default)]
struct Counts {
    done: u32,
    failed: u32,
    spared: u32,
    opened: u32,
    other: u32,
}

fn empty(pc: &Pc, items: &[Item], staying: &[PathBuf], emit: &mut dyn Emit) -> i32 {
    let never = match keep::guard(pc) {
        Ok(never) => never,
        Err(e) => {
            emit.line(&e.to_string());
            return ended::KEPT;
        }
    };
    let now = Programs::now(pc);
    if let Some(why) = blind(pc, &now) {
        emit.line(&why);
        return ended::FAILED;
    }
    let mut n = Counts::default();
    let listed = |path: &Path| tr!("{item} stays: it is on your never-touch list, or a part of it is.", item = shown(pc, path));
    for path in staying {
        n.spared += 1;
        emit.line(&listed(path));
    }
    for Item { trash, path, id } in items {
        let there = Stat::of(path).ok().map(|st| st.id());
        if there != *id {
            if there.is_some() {
                n.other += 1;
                emit.line(&tr!("{item} stays: it isn't the one from the list any more.", item = shown(pc, path)));
            }
            continue;
        }
        if never.near(path) {
            n.spared += 1;
            emit.line(&listed(path));
            continue;
        }
        if entries(pc, path, 0.0).filter_map(|(_, st)| st).any(|st| now.in_use().contains(&st.id())) {
            n.opened += 1;
            emit.line(&tr!("{path} stays: a program has it open.", path = shown(pc, path)));
            continue;
        }
        match remove_item(pc, trash, path, *id, &never) {
            Ok(()) => n.done += 1,
            Err(why) => {
                n.failed += 1;
                if n.failed <= 20 {
                    emit.line(&(tr!("Couldn't delete ") + &why));
                }
            }
        }
    }
    for trash in items.iter().map(|i| &i.trash).collect::<BTreeSet<_>>() {
        tidy(pc, trash, &never);
    }
    match n {
        Counts { failed: 1.., .. } => ended::FAILED,
        Counts { spared: 0, opened: 0, other: 0, .. } => {
            emit.line(&tr!("Trash emptied."));
            ended::DONE
        }
        Counts { done: 0, opened: 0, other: 0, .. } => ended::KEPT,
        Counts { done: 1.., .. } => ended::PARTLY,
        Counts { opened: 1.., .. } => ended::BLOCKED,
        _ => ended::FAILED,
    }
}

/// Deletes one thing from the Trash, and its note. The mistake as words for the user.
fn remove_item(pc: &Pc, trash: &Path, path: &Path, id: Option<Id>, never: &Guard) -> Result<(), String> {
    if !path.is_symlink() && mounted_in(pc, path) {
        return Err(tr!("{item}: a disk, a network drive or another folder is mounted in it", item = shown(pc, path)));
    }
    let name = path.file_name().unwrap_or_default();
    let work = || -> io::Result<()> {
        let files = open_in(trash, "files")?;
        let st = Stat::at(files.as_fd(), name)?;
        if Some(st.id()) != id {
            return Err(io::ErrorKind::NotFound.into());
        }
        remove(files.as_fd(), name, st.dev)?;
        remove_note(trash, &note_of(name), never)
    };
    work().map_err(|e| format!("{}: {}", shown(pc, path), reason(&e)))
}

/// Removes what a Trash doesn't need any more. What can't go is only a leftover note.
fn tidy(pc: &Pc, trash: &Path, never: &Guard) {
    for note in lost_notes(pc, trash) {
        let _ = remove_note(trash, note.file_name().unwrap_or_default(), never);
    }
    let sizes = trash.join("directorysizes");
    if inside(trash, "files").is_empty() && !never.covers(&sizes) {
        let _ = fs::remove_file(sizes);
    }
}

pub fn fix(size: u64) -> Fix {
    let (preview, act) = steps(own, false);
    let size = human(size);
    Fix {
        preview: Some(preview),
        has_preview: true,
        deletes: true,
        confirm: tr!("Emptying the Trash deletes {size} for good.", size),
        ..Fix::own("trash", tr!("Empty the Trash"), tr!("Frees {size}. This can't be undone", size), act)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::{Home, act, list, root};
    use std::os::unix::fs::symlink;

    const FILES: &str = ".local/share/Trash/files";
    const INFO: &str = ".local/share/Trash/info";

    #[test]
    fn the_list_and_only_that() {
        let home = Home::new();
        let (first, note) = (home.put(&format!("{FILES}/old/deep/a"), "x"), home.put(&format!("{INFO}/old.trashinfo"), "x"));
        let sizes = home.put(".local/share/Trash/directorysizes", "");
        let fix = fix(1);
        assert!(fix.has_preview && fix.deletes && !fix.root);
        let (code, shown) = list(&home.pc, &fix);
        assert_eq!((code, shown.len()), (0, 1));
        assert!(shown[0].strip_prefix("old  ").unwrap().as_bytes()[0].is_ascii_digit());
        let (later, later_note) = (home.put(&format!("{FILES}/new"), "x"), home.put(&format!("{INFO}/new.trashinfo"), "x"));
        assert_eq!(act(&home.pc, &fix).0, 0);
        assert!(!first.exists() && !note.exists() && later.exists() && later_note.exists() && sizes.exists());
        assert_eq!(act(&home.pc, &fix).0, 0); // one approval is good for one time
        assert!(later.exists());
    }

    #[test]
    fn what_was_deleted_on_a_stick_counts_too() {
        let home = Home::new();
        assert_eq!(count(&home.pc), 0);
        home.put(&format!("{FILES}/a"), "x");
        home.put(".var/app/org.example.see/data/Trash/files/b", "x");
        home.pc.put("/proc/self/mountinfo", "20 1 8:1 / / rw - ext4 /dev/sda1 rw\n31 20 8:17 / /run/media/alex/A\\040stick rw - vfat /dev/sdb1 rw\n32 20 0:50 / /mnt/nas rw - nfs4 nas:/x rw\n");
        for place in ["/run/media/alex/A stick", "/mnt/nas"] {
            home.pc.put(&format!("{place}/.Trash-{}/files/c", home.pc.uid), "x");
        }
        assert_eq!(count(&home.pc), 3);
    }

    #[test]
    fn something_else_with_the_same_name_stays() {
        let home = Home::new();
        let path = home.put(&format!("{FILES}/a"), "x");
        let fix = fix(1);
        list(&home.pc, &fix);
        fs::rename(&path, path.with_file_name("b")).unwrap();
        home.put(&format!("{FILES}/a"), "x");
        let (code, said) = act(&home.pc, &fix);
        assert_eq!(code, 1);
        assert!(path.exists() && path.with_file_name("b").exists());
        assert!(said.join(" ").contains("isn't the one from the list any more") && !said.contains(&"Trash emptied.".to_string()));
    }

    #[test]
    fn what_somebody_else_deleted_is_no_problem() {
        let home = Home::new();
        let (gone, other) = (home.put(&format!("{FILES}/a"), "x"), home.put(&format!("{FILES}/b"), "x"));
        let fix = fix(1);
        list(&home.pc, &fix);
        fs::remove_file(gone).unwrap();
        assert_eq!(act(&home.pc, &fix).0, 0);
        assert!(!other.exists());
    }

    #[test]
    fn an_open_file_stays_with_its_note() {
        let home = Home::new();
        let (held, note) = (home.put(&format!("{FILES}/film/a.mkv"), "x"), home.put(&format!("{INFO}/film.trashinfo"), "x"));
        let other = home.put(&format!("{FILES}/other"), "x");
        home.process("player", &[&held], &[]);
        let fix = fix(1);
        list(&home.pc, &fix);
        assert_eq!(act(&home.pc, &fix).0, ended::PARTLY);
        assert!(held.exists() && note.exists() && !other.exists());
        list(&home.pc, &fix);
        assert_eq!(act(&home.pc, &fix).0, ended::BLOCKED);
    }

    #[test]
    fn notes_of_files_that_are_gone_go_too() {
        let home = Home::new();
        // a large file that is on its way from another disk has its note first
        let (note, coming) = (home.put(&format!("{INFO}/gone.trashinfo"), "x"), home.put(&format!("{INFO}/coming.trashinfo"), "x"));
        home.age(&note, 2.0);
        home.put(&format!("{FILES}/a"), "x");
        let fix = fix(1);
        list(&home.pc, &fix);
        act(&home.pc, &fix);
        assert!(!note.exists() && coming.exists());
    }

    /// It leads to the user's own Trash, or to another disk. That isn't what this option is about.
    #[test]
    fn the_trash_of_an_app_that_is_a_link() {
        let home = Home::new();
        let (own, goes) = (home.put(&format!("{FILES}/own"), "x"), home.put(".var/app/org.y/data/Trash/files/a", "x"));
        fs::create_dir_all(home.path(".var/app/org.x/data")).unwrap();
        symlink(home.path(".local/share/Trash"), home.path(".var/app/org.x/data/Trash")).unwrap();
        let (code, shown, _) = home.tick("app-trash");
        assert_eq!(code, 0);
        assert_eq!(shown.iter().map(|s| s.split("  ").next().unwrap()).collect::<Vec<_>>(), ["~/.var/app/org.y/data/Trash/files/a"]);
        assert!(own.exists() && !goes.exists());
    }

    #[test]
    fn folders_of_the_trash_that_are_links() {
        let home = Home::new();
        home.put("own/a", "x");
        let (letter, note) = (home.put("own/letter", "x"), home.put("own/a.trashinfo", "x"));
        let goes = home.put(&format!("{FILES}/a"), "x");
        symlink(home.path("own"), home.path(INFO)).unwrap();
        let fix = fix(1);
        assert_eq!(list(&home.pc, &fix).0, 0);
        act(&home.pc, &fix);
        assert!(note.exists() && !goes.exists());
        // and one that became a link after the list was shown
        let path = home.put(&format!("{FILES}/letter"), "x");
        list(&home.pc, &fix);
        fs::rename(home.path(FILES), home.path("moved")).unwrap();
        symlink(home.path("own"), home.path(FILES)).unwrap();
        assert_eq!(act(&home.pc, &fix).0, 1);
        assert!(letter.exists() && path.exists() && home.path("moved/letter").exists());
        assert_eq!(list(&home.pc, &fix).1, [""; 0]);
    }

    #[test]
    fn links_in_the_trash_go_themselves() {
        let home = Home::new();
        let precious = home.put("own/precious", "x");
        fs::create_dir_all(home.path(&format!("{FILES}/folder"))).unwrap();
        symlink(home.path("own"), home.path(&format!("{FILES}/link"))).unwrap();
        symlink(home.path("own"), home.path(&format!("{FILES}/folder/link"))).unwrap();
        let fix = fix(1);
        list(&home.pc, &fix);
        assert_eq!(act(&home.pc, &fix).0, 0);
        assert!(precious.exists() && in_folder(&home.path(FILES)).is_empty());
    }

    #[test]
    fn the_trash_of_an_app_on_another_disk() {
        let home = Home::new();
        let held = home.put(".var/app/org.x/data/Trash/files/a", "x");
        assert_eq!(of_apps(&home.pc).len(), 1);
        home.mounted(&[".var/app/org.x"]);
        assert_eq!(of_apps(&home.pc), [""; 0].map(PathBuf::from));
        assert!(held.exists());
    }

    #[test]
    fn a_folder_that_is_mounted_in_the_trash() {
        let home = Home::new();
        let there = home.put(&format!("{FILES}/a/games/save"), "x");
        let fix = fix(1);
        list(&home.pc, &fix);
        home.mounted(&[&format!("{FILES}/a/games")]);
        let (code, said) = act(&home.pc, &fix);
        assert!(code == 1 && there.exists() && said[0].contains("is mounted in it"), "{said:?}");
    }

    /// Some games have them. A file can be the same as one outside, and must not become writable there.
    #[test]
    fn read_only_folders() {
        let home = Home::new();
        let (deep, outside) = (home.put(&format!("{FILES}/game/a/b"), "x"), home.put("own/file", "x"));
        fs::hard_link(&outside, deep.with_file_name("same")).unwrap();
        fs::set_permissions(&outside, Permissions::from_mode(0o400)).unwrap();
        for folder in [deep.parent().unwrap(), deep.parent().unwrap().parent().unwrap()] {
            fs::set_permissions(folder, Permissions::from_mode(0o500)).unwrap();
        }
        let fix = fix(1);
        list(&home.pc, &fix);
        let (code, said) = act(&home.pc, &fix);
        assert_eq!(code, 0, "{said:?}");
        assert!(!deep.exists());
        assert_eq!(outside.metadata().unwrap().permissions().mode() & 0o777, 0o400);
    }

    #[test]
    fn a_locked_file_is_reported_and_stays() {
        let home = Home::new();
        let held = home.put(&format!("{FILES}/a"), "x");
        let Some(_lock) = home.lock(&held) else { return };
        let fix = fix(1);
        list(&home.pc, &fix);
        let (code, said) = act(&home.pc, &fix);
        assert!(code == 1 && held.exists() && said[0].starts_with("Couldn't delete ~/.local/share/Trash/files/a: "), "{said:?}");
        assert!(root());
    }

    #[test]
    fn the_trash_of_flatpak_and_snap_apps() {
        let home = Home::new();
        let (held, note) = (home.put(".var/app/org.x/data/Trash/files/film", "x"), home.put(".var/app/org.x/data/Trash/info/film.trashinfo", "x"));
        let there = "snap/x/common/.local/share/Trash";
        let (goes, gone) = (home.put(&format!("{there}/files/letter"), "x"), home.put(&format!("{there}/info/letter.trashinfo"), "x"));
        assert_eq!(home.choice("app-trash").group, crate::cleanup::Group::Permanent);
        home.process("player", &[&held], &[]);
        let (code, shown, _) = home.tick("app-trash");
        assert_eq!(code, ended::PARTLY);
        let shown: Vec<_> = shown.iter().map(|s| s.split("  ").next().unwrap()).collect();
        assert_eq!(shown, ["~/.var/app/org.x/data/Trash/files/film", "~/snap/x/common/.local/share/Trash/files/letter"]);
        assert!(held.exists() && note.exists() && !goes.exists() && !gone.exists());
    }

    #[test]
    fn the_never_touch_list() {
        let home = Home::new();
        let (stays, goes) = (home.put(&format!("{FILES}/a/deep/x"), "x"), home.put(&format!("{FILES}/b"), "x"));
        let run = || {
            let fix = fix(1);
            match list(&home.pc, &fix) {
                (0, _) => act(&home.pc, &fix),
                other => other,
            }
        };
        home.keep(&[&format!("{FILES}/a/deep")]);
        assert_eq!(run().0, ended::PARTLY);
        assert!(stays.exists() && !goes.exists());
        home.keep(&[".local/share/Trash"]);
        home.put(&format!("{FILES}/b"), "x");
        assert_eq!(run().0, ended::KEPT);
        assert!(goes.exists());
        // only the notes are on it
        let note = home.put(&format!("{INFO}/b.trashinfo"), "x");
        home.keep(&[INFO]);
        assert_eq!(run().0, 0);
        assert!(!goes.exists() && note.exists());
        // added after the list was shown, and damaged then
        home.put(&format!("{FILES}/b"), "x");
        let fix = fix(1);
        list(&home.pc, &fix);
        home.keep(&[&format!("{FILES}/b")]);
        assert_eq!(act(&home.pc, &fix).0, ended::KEPT);
        home.keep(&[]);
        list(&home.pc, &fix);
        home.damage();
        let (code, said) = act(&home.pc, &fix);
        assert!(code == ended::KEPT && said[0].contains("can't be read") && goes.exists());
        assert_eq!(run().0, ended::KEPT);
    }

    #[test]
    fn a_link_on_the_way() {
        let home = Home::new();
        let disk = home.pc.path("/disk");
        fs::create_dir_all(disk.join("share")).unwrap();
        fs::create_dir_all(home.path(".local")).unwrap();
        symlink(disk.join("share"), home.path(".local/share")).unwrap();
        let stays = home.put(&format!("{FILES}/a"), "x");
        keep::save(&home.pc, &[keep::folder(&disk)]).unwrap();
        assert_eq!(list(&home.pc, &fix(1)).0, ended::KEPT);
        assert!(stays.exists());
    }

    #[test]
    fn the_users_own_data_folder() {
        let home = Home::new();
        let path = home.put("data/Trash/files/a", "x");
        let pc = home.pc.clone().with_env("XDG_DATA_HOME", home.path("data"));
        let fix = fix(1);
        assert_eq!((list(&pc, &fix).0, act(&pc, &fix).0), (0, 0));
        assert!(!path.exists() && !home.path(".local").exists());
    }
}
