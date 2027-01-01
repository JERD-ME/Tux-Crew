// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Everything in here works on made-up files in a folder that is only for one test.

use std::os::unix::fs::symlink;

use super::super::samples::{ANN, HOME, furnish, process, shortcuts as programs};
use super::*;
use crate::cleanup::made_up::{act, list};
use crate::pc::Stopper;

const BIG: &str = "/mnt/big disk/steamapps";
const SAVE: &str = "pfx/drive_c/users/steamuser/Saved Games/Old/one.sav";

struct Player {
    folder: tempfile::TempDir,
    pc: Pc,
}

impl Player {
    /// Installed: 440, 1091500 and others. Left over: 77 with saves, 78 without, and a shader cache of 77.
    fn new() -> Player {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        furnish(&pc);
        pc.put("/proc/self/mountinfo", "20 1 8:1 / / rw - ext4 /dev/sda1 rw\n");
        process(&pc, 69, "desktop", &["desktop"], "");
        for file in [
            &format!("compatdata/77/{SAVE}")[..],
            "compatdata/77/pfx/drive_c/windows/a.dll",
            "compatdata/78/pfx/drive_c/windows/a.dll",
            "compatdata/3000000001/pfx/drive_c/windows/a.dll",
            "compatdata/0/pfx/a",
            "compatdata/mine/a",
            "shadercache/77/cache",
            "shadercache/1091500/cache",
        ] {
            pc.put(&format!("{BIG}/{file}"), "x".repeat(5000));
        }
        Player { folder, pc }
    }

    fn look(&self) -> Found {
        look(&self.pc, &|| false).unwrap()
    }

    /// The folders that are offered.
    fn offered(&self) -> Vec<String> {
        let mut all: Vec<String> = self.look().fixes.iter().map(|fix| fix.id.rsplit_once("steamapps/").unwrap().1.to_string()).collect();
        all.sort();
        all
    }

    fn fix(&self, end: &str) -> Fix {
        self.look().fixes.into_iter().find(|fix| fix.id.ends_with(end)).unwrap()
    }

    fn why(&self) -> String {
        look(&self.pc, &|| false).err().unwrap_or_default().why
    }
}

#[test]
fn only_of_games_that_are_not_installed() {
    let p = Player::new();
    assert_eq!(p.offered(), ["compatdata/77", "compatdata/78", "shadercache/77"]);
    let (with, without, shaders) = (p.fix("compatdata/77"), p.fix("compatdata/78"), p.fix("shadercache/77"));
    assert_eq!((&with.title[..], &with.group[..], with.deletes, with.root), ("Game 77: folder of Proton", "permanent", true, false));
    assert!(with.note.contains("Saved Games/Old") && with.note.contains("They have NO copy") && with.lost.contains("lost for good"), "{}", with.note);
    assert!(without.note.contains("No saves were found") && without.lost.is_empty() && without.group == "permanent");
    assert!(shaders.group != "permanent" && shaders.lost.is_empty() && shaders.note.contains("makes it again"));
    assert_eq!((p.look().unsaved, p.look().size >= 20_000), (vec!["77".to_string()], true));
    // the one that was added by hand is taken off Steam's list
    p.pc.put(&format!("{HOME}/userdata/{ANN}/config/shortcuts.vdf"), programs(&[]));
    assert!(p.offered().contains(&"compatdata/3000000001".to_string()));
}

#[test]
fn nothing_when_it_is_not_certain() {
    let p = Player::new();
    let with = |name: &str, text: &str, why: &str| {
        let file = p.pc.path(format!("{HOME}/{name}"));
        let old = fs::read(&file).ok();
        fs::write(&file, text).unwrap();
        assert!(p.why().contains(why), "{name}: {}", p.why());
        match old {
            Some(old) => fs::write(file, old).unwrap(),
            None => fs::remove_file(file).unwrap(),
        }
    };
    with("steamapps/libraryfolders.vdf", "\"libraryfolders\"\n{", "couldn't be read");
    with("steamapps/libraryfolders.vdf", "", "couldn't be read");
    with("config/libraryfolders.vdf", "x", "couldn't be read");
    // the older form, which names a library without "path"
    with(
        "config/libraryfolders.vdf",
        "\"LibraryFolders\"\n{\n\t\"TimeNextStatsReport\"\t\t\"1\"\n\t\"1\"\t\t\"/mnt/games\"\n}\n",
        "couldn't be read",
    );
    with(&format!("userdata/{ANN}/config/shortcuts.vdf"), "x", "shortcuts.vdf couldn't be read");
    let fix = p.fix("compatdata/77");
    assert_eq!(list(&p.pc, &fix).0, ended::DONE);
    // the disk with the games isn't connected
    let (disk, away) = (p.pc.path("/mnt/big disk"), p.pc.path("/mnt/away"));
    fs::rename(&disk, &away).unwrap();
    assert!(p.why().contains("the library") && p.why().contains("Connect its drive"), "{}", p.why());
    fs::create_dir(&disk).unwrap();
    assert!(p.why().contains("Connect its drive"));
    assert_eq!(act(&p.pc, &fix).0, ended::BLOCKED);
    fs::remove_dir(&disk).unwrap();
    fs::rename(&away, &disk).unwrap();
    assert_eq!(p.offered().len(), 3);
    fs::remove_file(p.pc.path(format!("{HOME}/steamapps/libraryfolders.vdf"))).unwrap();
    assert!(p.why().contains("couldn't be read"));
}

#[test]
fn it_goes_and_the_rest_stays() {
    let p = Player::new();
    // files beside it, which links in the game's folder lead to
    let mine = p.folder.path().join("mine");
    fs::create_dir(&mine).unwrap();
    fs::write(mine.join("letter.txt"), "x").unwrap();
    let game = p.pc.path(format!("{BIG}/compatdata/77/pfx"));
    symlink(&mine, game.join("z:")).unwrap();
    symlink(&mine, game.join("drive_c/users/steamuser/Documents")).unwrap();
    let fix = p.fix("compatdata/77");
    assert_eq!(act(&p.pc, &fix).0, ended::BLOCKED); // nobody has seen the list
    let (code, lines) = list(&p.pc, &fix);
    assert!(code == ended::DONE && lines.iter().any(|line| line.contains("They have NO copy")), "{lines:?}");
    // it was installed in the meantime
    let manifest = p.pc.path(format!("{HOME}/steamapps/appmanifest_77.acf"));
    fs::write(&manifest, "").unwrap();
    let (code, lines) = act(&p.pc, &fix);
    assert!(code == ended::BLOCKED && lines[0].contains("is installed now"), "{lines:?}");
    fs::remove_file(manifest).unwrap();
    // a game runs from it
    list(&p.pc, &fix);
    process(&p.pc, 70, "reaper", &["reaper", "SteamLaunch", "AppId=77", "--"], "");
    assert_eq!(act(&p.pc, &fix).0, ended::BLOCKED);
    process(&p.pc, 70, "other", &["other"], "");
    list(&p.pc, &fix);
    let (code, lines) = act(&p.pc, &fix);
    assert_eq!(code, ended::DONE, "{lines:?}");
    assert!(!p.pc.exists(format!("{BIG}/compatdata/77")) && mine.join("letter.txt").exists());
    assert!(p.pc.exists(format!("{BIG}/compatdata/78/pfx/drive_c/windows/a.dll")) && p.pc.exists(format!("{BIG}/compatdata/mine/a")));
    assert_eq!(p.offered(), ["compatdata/78", "shadercache/77"]);
}

#[test]
fn a_copy_of_the_saves_and_the_never_touch_list() {
    let p = Player::new();
    p.pc.put(&format!("{HOME}/userdata/{ANN}/77/remote/a.sav"), "x"); // more than what is in the folder
    let stick = p.pc.path("/mnt/stick");
    fs::create_dir_all(&stick).unwrap();
    saves::set_place(&p.pc, &stick).unwrap();
    let place = saves::place(&p.pc).unwrap();
    let mut said = vec![];
    assert_eq!(saves::back_up(&p.pc, &place, "77", &mut said, &Stopper::default()).code, ended::DONE, "{said:?}");
    let fix = p.fix("compatdata/77");
    assert!(fix.note.contains("They have a copy on the page Game saves") && fix.lost.is_empty() && p.look().unsaved.is_empty(), "{}", fix.note);
    let save = p.pc.path(format!("{BIG}/compatdata/77/{SAVE}"));
    let (old, time) = (fs::read(&save).unwrap(), save.metadata().unwrap().modified().unwrap());
    fs::write(&save, "new").unwrap();
    let fix = p.fix("compatdata/77");
    assert!(fix.note.contains("They have changed since their copy") && !fix.lost.is_empty(), "{}", fix.note);
    // an older copy that has them counts too, as when two PCs share the folder
    let later = p.pc.clone().at(p.pc.now() + 60.0);
    assert_eq!(saves::back_up(&later, &place, "77", &mut said, &Stopper::default()).code, ended::DONE, "{said:?}");
    fs::write(&save, old).unwrap();
    fs::File::options().write(true).open(&save).unwrap().set_modified(time).unwrap();
    let fix = p.fix("compatdata/77");
    assert!(fix.note.contains("They have a copy on the page Game saves") && fix.lost.is_empty(), "{}", fix.note);
    keep::save(&p.pc, &[keep::folder(&p.pc.path(format!("{BIG}/compatdata/77/pfx")))]).unwrap();
    assert_eq!((p.offered(), p.look().kept), (vec!["compatdata/78".to_string(), "shadercache/77".into()], 1));
}

/// SteamTinkerLaunch can start a game with Wine, which gets a drive C: of its own beside that of Proton.
#[test]
fn saves_on_the_drive_of_wine() {
    let p = Player::new();
    let stick = p.pc.path("/mnt/stick");
    fs::create_dir_all(&stick).unwrap();
    saves::set_place(&p.pc, &stick).unwrap();
    let place = saves::place(&p.pc).unwrap();
    assert_eq!(saves::back_up(&p.pc, &place, "77", &mut vec![], &Stopper::default()).code, ended::DONE);
    p.pc.put(&format!("{BIG}/compatdata/77/wfx/drive_c/users/alex/Saved Games/Old/two.sav"), "played later");
    let fix = p.fix("compatdata/77");
    assert!(fix.note.contains("They have changed since their copy") && !fix.lost.is_empty() && p.look().unsaved == ["77"], "{}", fix.note);
    p.pc.put(&format!("{BIG}/compatdata/78/wfx/drive_c/users/alex/Saved Games/Old/two.sav"), "only with Wine");
    let fix = p.fix("compatdata/78");
    assert!(fix.note.contains("They have NO copy") && !fix.lost.is_empty(), "{}", fix.note);
}

#[test]
fn a_folder_that_an_installed_game_uses_through_a_link() {
    let p = Player::new();
    let folder = |name: &str| p.pc.path(format!("{BIG}/compatdata/{name}"));
    let fix = p.fix("compatdata/77");
    assert_eq!(list(&p.pc, &fix).0, ended::DONE);
    // 440 is installed, and shares the whole folder with one that isn't any more
    symlink(folder("77"), folder("440")).unwrap();
    assert_eq!(p.offered(), ["compatdata/78", "shadercache/77"]);
    let (code, lines) = act(&p.pc, &fix);
    assert!(code == ended::BLOCKED && lines[0].contains("An installed game uses"), "{lines:?}");
    // or only what is in it
    fs::remove_file(folder("440")).unwrap();
    fs::create_dir(folder("440")).unwrap();
    symlink(folder("78/pfx"), folder("440/pfx")).unwrap();
    assert_eq!(p.offered(), ["compatdata/77", "shadercache/77"]);
}

#[test]
fn a_memory_card_that_is_taken_out() {
    let p = Player::new();
    let list = p.pc.path(format!("{HOME}/steamapps/libraryfolders.vdf"));
    let before = fs::read_to_string(&list).unwrap();
    p.pc.put("/run/media/alex/card/steamapps/appmanifest_77.acf", "\"AppState\"\n{\n\t\"name\"\t\t\"Old\"\n}\n");
    let card = p.pc.path("/run/media/alex/card");
    let more = "\t\"9\"\n\t{\n\t\t\"path\"\t\t\"/run/media/alex/card\"\n\t}\n}\n".to_string();
    fs::write(&list, before.trim_end().strip_suffix('}').unwrap().to_string() + &more).unwrap();
    assert_eq!(p.offered(), ["compatdata/78"]); // 77 is on the card
    // Steam takes it off its list
    fs::write(&list, &before).unwrap();
    assert_eq!(p.offered(), ["compatdata/78"]);
    fs::rename(&card, p.pc.path("/run/media/alex/away")).unwrap();
    let not = look(&p.pc, &|| false).err().unwrap();
    assert!(not.why.contains("Steam doesn't list it now") && not.gone.as_ref() == Some(&card), "{not:?}");
    forget(&p.pc, &card).unwrap();
    assert_eq!(p.offered(), ["compatdata/77", "compatdata/78", "shadercache/77"]);
}

#[test]
fn another_card_in_the_same_place() {
    let p = Player::new();
    let list = p.pc.path(format!("{HOME}/steamapps/libraryfolders.vdf"));
    let more = "\t\"9\"\n\t{\n\t\t\"path\"\t\t\"/run/media/card\"\n\t}\n}\n";
    let all = fs::read_to_string(&list).unwrap().trim_end().strip_suffix('}').unwrap().to_string() + more;
    fs::write(&list, all).unwrap();
    let about = |number: &str| format!("\"libraryfolder\"\n{{\n\t\"contentid\"\t\t\"{number}\"\n\t\"label\"\t\t\"\"\n}}\n");
    let card = p.pc.path("/run/media/card");
    p.pc.put("/run/media/card/steamapps/appmanifest_77.acf", "x");
    p.pc.put("/run/media/card/libraryfolder.vdf", about("7001"));
    assert_eq!(p.offered(), ["compatdata/78"]);
    // the other one has the same path
    fs::rename(&card, p.pc.path("/run/media/away")).unwrap();
    p.pc.put("/run/media/card/steamapps/appmanifest_12.acf", "x");
    p.pc.put("/run/media/card/libraryfolder.vdf", about("7002"));
    let not = look(&p.pc, &|| false).err().unwrap();
    assert!(not.why.contains("another library was in the place") && not.gone.as_ref() == Some(&card), "{not:?}");
    forget(&p.pc, &card).unwrap();
    assert_eq!(p.offered(), ["compatdata/77", "compatdata/78", "shadercache/77"]);
    fs::remove_dir_all(&card).unwrap();
    assert!(p.why().contains("isn't there. Connect its drive"), "{}", p.why());
}

#[test]
fn the_page_gaming_keeps_libraries_in_mind_too() {
    let p = Player::new();
    crate::steam::library::look(&p.pc, None, None).unwrap();
    assert_eq!(remembered(&p.pc).unwrap().into_keys().collect::<Vec<_>>(), [p.pc.path("/mnt/big disk")]);
    // a list that was written without the numbers of the libraries
    fs::write(memory(&p.pc), "[\"/mnt/gone\"]").unwrap();
    assert_eq!(remembered(&p.pc).unwrap().into_keys().collect::<Vec<_>>(), [PathBuf::from("/mnt/gone")]);
    assert!(p.why().contains("Steam doesn't list it now"), "{}", p.why());
}

#[test]
fn a_link_that_leads_nowhere_is_no_empty_list() {
    let p = Player::new();
    let of_ann = p.pc.path(format!("{HOME}/userdata/{ANN}"));
    for name in ["config", ""] {
        let (here, away) = (of_ann.join(name), p.pc.path("/mnt/away"));
        let here = PathBuf::from(here.to_string_lossy().trim_end_matches('/'));
        fs::rename(&here, &away).unwrap();
        symlink(&away, &here).unwrap();
        assert_eq!(p.offered().len(), 3, "{name}");
        let gone = p.pc.path("/mnt/gone");
        fs::rename(&away, &gone).unwrap();
        assert!(p.why().contains("couldn't be read"), "{name}");
        fs::remove_file(&here).unwrap();
        fs::rename(&gone, &here).unwrap();
    }
    // a whole Steam on a drive that isn't there. One that was removed is no matter
    let place = p.pc.home.join(".steam/root");
    fs::create_dir_all(place.parent().unwrap()).unwrap();
    symlink(p.pc.home.join("gone"), &place).unwrap();
    assert_eq!(p.offered().len(), 3);
    fs::remove_file(&place).unwrap();
    symlink(p.pc.path("/mnt/gone"), &place).unwrap();
    assert!(p.why().contains(".steam/root couldn't be read"), "{}", p.why());
}

#[test]
fn copies_that_nobody_can_look_at_or_that_lack_something() {
    let p = Player::new();
    let stick = p.pc.path("/mnt/stick");
    fs::create_dir_all(&stick).unwrap();
    saves::set_place(&p.pc, &stick).unwrap();
    fs::rename(&stick, p.pc.path("/mnt/away")).unwrap();
    let (found, fix) = (p.look(), p.fix("compatdata/77"));
    assert!(found.unsaved.is_empty() && found.away.is_some_and(|why| why.contains("Is the drive connected?")));
    assert!(fix.note.contains("Whether they have a copy isn't known") && !fix.note.contains("NO copy") && !fix.lost.is_empty(), "{}", fix.note);
    fs::rename(p.pc.path("/mnt/away"), &stick).unwrap();
    if nix::unistd::getuid().is_root() {
        return;
    }
    let shut = p.pc.path(format!("{BIG}/compatdata/77/{SAVE}")).with_file_name("shut.sav");
    fs::write(&shut, "x").unwrap();
    fs::set_permissions(&shut, std::os::unix::fs::PermissionsExt::from_mode(0o0)).unwrap();
    let place = saves::place(&p.pc).unwrap();
    for _ in 0..2 {
        let mut said = vec![];
        assert_eq!(saves::back_up(&p.pc, &place, "77", &mut said, &Stopper::default()).code, ended::PARTLY, "{said:?}");
        let fix = p.fix("compatdata/77");
        assert!(fix.note.contains("isn't complete") && !fix.lost.is_empty() && p.look().unsaved == ["77"], "{}", fix.note);
    }
}
