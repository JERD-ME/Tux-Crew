// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
use std::fs;
use std::os::unix::fs::symlink;
use std::time::{Duration, UNIX_EPOCH};

use super::*;
use crate::pc::{Emit, Stopper};
use crate::steam::appinfo::NEW;
use crate::steam::samples::{ANN, HOME, app, appinfo as made, furnish, play, process, saved_in};
use crate::step::ended;
use crate::{copies, keep};

const BIG: &str = "/mnt/big disk/steamapps/compatdata/1091500/pfx/drive_c";

struct Player {
    _folder: tempfile::TempDir,
    pc: Pc,
}

impl Player {
    fn new() -> Player {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        furnish(&pc);
        Player { _folder: folder, pc }
    }

    fn put(&self, path: &str, text: &str) -> PathBuf {
        self.pc.put(path, text.as_bytes());
        let path = self.pc.path(path);
        fs::File::options().write(true).open(&path).unwrap().set_modified(UNIX_EPOCH + Duration::from_secs(1_790_000_000)).unwrap();
        path
    }

    fn games(&self) -> Vec<Game> {
        look(&self.pc, &|| false)
    }

    fn game(&self, id: &str) -> Game {
        self.games().into_iter().find(|game| game.id == id).unwrap()
    }

    fn files(&self, id: &str) -> Vec<String> {
        let game = self.game(id);
        game.files.iter().map(|file| format!("{}: {}", game.roots[file.root].name, file.path.display())).collect()
    }

    /// A folder for the copies.
    fn place(&self) -> PathBuf {
        let folder = self.pc.path("/mnt/stick");
        fs::create_dir_all(&folder).unwrap();
        set_place(&self.pc, &folder).unwrap();
        place(&self.pc).unwrap()
    }

    fn save(&self, id: &str) -> (i32, String) {
        let mut said = vec![];
        let end = back_up(&self.pc, &place(&self.pc).unwrap(), id, &mut said, &Stopper::default());
        (end.code, said.join("\n"))
    }

    fn back(&self, copy: &Copy) -> (i32, String) {
        let mut said = vec![];
        let end = back(&self.pc, &place(&self.pc).unwrap(), copy, &mut said, &Stopper::default());
        (end.code, said.join("\n"))
    }
}

#[test]
fn what_a_game_for_windows_keeps() {
    let p = Player::new();
    for name in ["Documents/My Games/Neon Town/one.sav", "Saved Games/Neon/two.dat", "AppData/LocalLow/Neon Inc/Neon Town/prefs"] {
        p.put(&format!("{BIG}/users/steamuser/{name}"), "x");
    }
    p.put(&format!("{BIG}/users/Public/Documents/Neon/all.sav"), "x");
    p.put(&format!("{BIG}/Program Files (x86)/Ubisoft/Ubisoft Game Launcher/savegames/ab/1.save"), "x");
    // made by itself, or Windows' own
    for name in [
        "AppData/Local/Temp/a",
        "AppData/Local/Microsoft/Windows/x",
        "AppData/Local/Neon Town/ShaderCache/x",
        "AppData/Local/Neon Town/Saved/Logs/x",
        "AppData/Local/Neon Town/game.log",
        "AppData/Local/openvr/openvrpaths.vrpath",
        "Documents/desktop.ini",
        "Contacts/x",
    ] {
        p.put(&format!("{BIG}/users/steamuser/{name}"), "x");
    }
    p.put(&format!("{BIG}/windows/system32/x.dll"), "x");
    // links lead to files of others
    p.put("/home/alex/Documents/letter.txt", "x");
    symlink(p.pc.path("/home/alex/Documents"), p.pc.path(format!("{BIG}/users/steamuser/My Documents"))).unwrap();
    symlink(p.pc.path("/home/alex/Documents"), p.pc.path(format!("{BIG}/users/steamuser/Documents/all"))).unwrap();
    assert_eq!(
        p.files("1091500"),
        [
            "windows: Program Files (x86)/Ubisoft/Ubisoft Game Launcher/savegames/ab/1.save",
            "windows: users/Public/Documents/Neon/all.sav",
            "windows: users/steamuser/AppData/LocalLow/Neon Inc/Neon Town/prefs",
            "windows: users/steamuser/Documents/My Games/Neon Town/one.sav",
            "windows: users/steamuser/Saved Games/Neon/two.dat",
        ]
    );
    let game = p.game("1091500");
    assert_eq!((&game.name[..], game.installed, game.cloud, game.size(), game.newest()), ("Neon Town", true, false, 5, Some(1_790_000_000)));
    let folders = game.folders();
    assert!(folders.contains(&"Documents/My Games/Neon Town".to_string()) && folders.contains(&"Saved Games/Neon".into()), "{folders:?}");
    // one that isn't installed any more still has its folder
    p.put("/mnt/big disk/steamapps/compatdata/77/pfx/drive_c/users/steamuser/Documents/a.sav", "x");
    p.put("/mnt/big disk/steamapps/compatdata/0/pfx/drive_c/users/steamuser/Documents/a.sav", "x");
    let gone = p.game("77");
    assert_eq!((&gone.name[..], gone.installed, gone.files.len(), gone.folders()), ("Game 77", false, 1, vec!["Documents".to_string()]));
    assert!(p.games().iter().all(|game| game.id != "0"));
}

#[test]
fn what_a_game_for_linux_keeps() {
    let p = Player::new();
    let apps = [
        (
            440,
            saved_in(
                "Hats",
                &[("WinMyDocuments", "", "*.HAT", true), ("gameinstall", "CFG/{Steam3AccountID}", "*.cfg", false), ("gameinstall", "", "*", true)],
            ),
        ),
        (1_091_500, app("Neon Town", "Game", "windows")),
        play(),
    ];
    p.pc.put(&format!("{HOME}/appcache/appinfo.vdf"), made(NEW, &apps));
    p.put("/home/alex/.config/unity3d/Hat Makers/Hats/save.dat", "x");
    p.put("/home/alex/.config/unity3d/Hat Makers/Other/save.dat", "x");
    p.put("/home/alex/.hats/one.sav", "x");
    p.put("/home/alex/hats/mine.txt", "x"); // a folder of the user
    p.put("/home/alex/.local/share/hats/cap.hat", "x"); // by its name, and by what the game says
    p.put(&format!("{HOME}/steamapps/common/Hats/cfg/{ANN}/a.cfg"), "x");
    p.put(&format!("{HOME}/steamapps/common/Hats/cfg/{ANN}/b.txt"), "x");
    p.put(&format!("{HOME}/steamapps/common/Hats/data/Save Games/1.sav"), "x");
    p.put(&format!("{HOME}/steamapps/common/Hats/hats.bin"), "x");
    p.put(&format!("{HOME}/userdata/{ANN}/440/remote/cloud.log"), "x");
    p.put(&format!("{HOME}/userdata/{ANN}/440/remotecache.vdf"), "x");
    assert_eq!(
        p.files("440"),
        [
            format!("steam/{ANN}: remote/cloud.log"),
            "home: .config/unity3d/Hat Makers/Hats/save.dat".into(),
            "home: .hats/one.sav".into(),
            "home: .local/share/hats/cap.hat".into(),
            format!("game: cfg/{ANN}/a.cfg"),
            "game: data/Save Games/1.sav".into(),
        ]
    );
    let game = p.game("440");
    assert!(game.cloud && game.folders().contains(&"Steam's own folder".to_string()), "{:?}", game.folders());
}

#[test]
fn names_and_patterns() {
    for (pattern, name, good) in
        [("*.sav", "A.SAV", true), ("*.sav", "a.save", false), ("save?.*", "save1.dat", true), ("*", "x", true), ("", "x", false)]
    {
        assert_eq!(fits(pattern, name), good, "{pattern} {name}");
    }
    assert!(!fits(&"*a".repeat(40), &"a".repeat(200))); // no pattern keeps the app busy for ever
    let folder = tempfile::tempdir().unwrap();
    fs::create_dir_all(folder.path().join("My Games/Neon")).unwrap();
    assert_eq!(as_written(folder.path(), "/my games\\NEON/"), Some("My Games/Neon".into()));
    assert_eq!((as_written(folder.path(), "../x"), as_written(folder.path(), "none")), (None, None));
}

#[test]
fn a_copy_and_the_way_back() {
    let p = Player::new();
    let save = p.put(&format!("{BIG}/users/steamuser/Saved Games/Neon/one.sav"), "level 5");
    let cloud = p.put(&format!("{HOME}/userdata/{ANN}/1091500/remote/two.sav"), "level 6");
    assert!(step(&p.pc).is_none());
    let place = p.place();
    let (code, said) = p.save("1091500");
    assert_eq!(code, ended::DONE, "{said}");
    assert!(said.starts_with("Neon Town: 2 files, 14 B -> ") && said.contains("/mnt/stick/Tux Crew game saves/Neon Town (1091500)/20"), "{said}");
    let game = p.game("1091500");
    let copy = copies(&place, &game).remove(0);
    assert_eq!((&copy.name[..], &copy.id[..], state(&game, std::slice::from_ref(&copy), &[])), ("Neon Town", "1091500", State::Same));
    assert_eq!(list(&place), [vec![copy.clone()]]);
    let (code, said) = p.save("1091500");
    assert!(code == ended::DONE && said.contains("nothing has changed since the copy of 20"), "{said}");
    // lost and changed
    fs::remove_file(&save).unwrap();
    fs::write(&cloud, "level 1").unwrap();
    let new = p.put(&format!("{BIG}/users/steamuser/Saved Games/Neon/new.sav"), "x");
    std::thread::sleep(Duration::from_millis(1100)); // the name of a copy has the second in it
    let (code, said) = p.back(&copy);
    assert_eq!(code, ended::DONE, "{said}");
    assert!(
        said.contains("First a copy of what is there now.\nNeon Town: 2 files, 8 B -> ") && said.contains("2 files are back as they were on"),
        "{said}"
    );
    assert!(said.contains("choose the ones on this PC"), "{said}");
    assert_eq!((fs::read_to_string(&save).unwrap(), fs::read_to_string(&cloud).unwrap()), ("level 5".into(), "level 6".into()));
    assert!(new.exists());
    assert_eq!(copies(&place, &game).len(), 2);
    fs::remove_file(new).unwrap();
    assert_eq!(p.game("1091500").digest(), game.digest()); // also the times are as they were
}

#[test]
fn on_another_pc() {
    let p = Player::new();
    p.put(&format!("{BIG}/users/steamuser/Saved Games/Neon/one.sav"), "level 5");
    p.put(&format!("{HOME}/userdata/{ANN}/1091500/remote/two.sav"), "level 6");
    p.place();
    p.save("1091500");
    let other = Player::new();
    let folder = other.pc.path("/mnt/stick");
    fs::create_dir_all(folder.join("Tux Crew game saves/Neon Town (1091500)")).unwrap();
    let copy = list(&place(&p.pc).unwrap()).remove(0).remove(0);
    let file = folder.join("Tux Crew game saves/Neon Town (1091500)").join(copy.file.file_name().unwrap());
    fs::copy(&copy.file, file).unwrap();
    set_place(&other.pc, &folder.join("Tux Crew game saves")).unwrap(); // the folder itself is as good
    let copy = list(&place(&other.pc).unwrap()).remove(0).remove(0);
    // it was never started here
    let (code, said) = other.back(&copy);
    assert_eq!((code, &said[..]), (ended::BLOCKED, "Start Neon Town once and close it, so that Steam makes its folder. Then bring its saves back."));
    fs::create_dir_all(other.pc.path(BIG).join("users/steamuser")).unwrap();
    // it runs
    process(&other.pc, 70, "reaper", &["reaper", "SteamLaunch", "AppId=1091500", "--"], "");
    assert_eq!(other.back(&copy), (ended::BLOCKED, "Neon Town is running. Close it first.".into()));
    fs::remove_dir_all(other.pc.path("/proc/70")).unwrap();
    // a link where the folder should be
    let elsewhere = other.pc.path("/home/alex/elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    symlink(&elsewhere, other.pc.path(BIG).join("users/steamuser/Saved Games")).unwrap();
    let (code, said) = other.back(&copy);
    assert!(code == ended::PARTLY && said.contains("a link or a file is in the way") && in_folder(&elsewhere).is_empty(), "{said}");
    fs::remove_file(other.pc.path(BIG).join("users/steamuser/Saved Games")).unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    let (code, said) = other.back(&copy);
    assert_eq!(code, ended::DONE, "{said}");
    assert_eq!(fs::read_to_string(other.pc.path(BIG).join("users/steamuser/Saved Games/Neon/one.sav")).unwrap(), "level 5");
    assert_eq!(fs::read_to_string(other.pc.path(format!("{HOME}/userdata/{ANN}/1091500/remote/two.sav"))).unwrap(), "level 6");
    // a game that isn't there, and an account that isn't
    let gone = Copy { id: "9".into(), number: 9, name: "Gone".into(), ..copy.clone() };
    assert!(other.back(&gone).1.starts_with("Gone isn't installed here."));
}

#[test]
fn all_of_them_and_only_what_has_changed() {
    let p = Player::new();
    let mut said = vec![];
    assert_eq!(run_all(&p.pc, &mut said, &Stopper::default()).code, ended::FAILED);
    let save = p.put(&format!("{BIG}/users/steamuser/Saved Games/Neon/one.sav"), "level 5");
    p.put("/home/alex/.config/unity3d/Hat Makers/Hats/save.dat", "x");
    let place = p.place();
    let all = |p: &Player| {
        let mut said = vec![];
        let end = run_all(&p.pc, &mut said, &Stopper::default());
        (end.code, end.words.unwrap_or_default(), said.join("\n"))
    };
    let (code, note, said) = all(&p);
    assert_eq!((code, &note[..]), (ended::DONE, "the saves of 2 games were copied"), "{said}");
    fs::write(&save, "level 6").unwrap();
    process(&p.pc, 70, "reaper", &["reaper", "SteamLaunch", "AppId=1091500", "--"], "");
    assert_eq!(all(&p).1, "the saves of 0 games were copied, 1 has not changed, 1 is running");
    fs::remove_dir_all(p.pc.path("/proc/70")).unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    assert_eq!(all(&p).1, "the saves of 1 game were copied, 1 has not changed");
    assert_eq!(list(&place).len(), 2);
    assert!(step(&p.pc).unwrap().note.contains("/mnt/stick/Tux Crew game saves"));
    // the drive isn't connected
    fs::rename(p.pc.path("/mnt/stick"), p.pc.path("/mnt/away")).unwrap();
    fs::create_dir(p.pc.path("/mnt/stick")).unwrap();
    let (code, note, said) = all(&p);
    assert!(said.contains("Is the drive connected?")); // the place isn't for a notification
    assert!(code == ended::HELD && note == "the drive for the copies isn't connected" && !p.pc.exists("/mnt/stick/Tux Crew game saves"), "{note}");
}

#[test]
fn old_copies_go_but_not_all() {
    let p = Player::new();
    let save = p.put(&format!("{BIG}/users/steamuser/Saved Games/Neon/one.sav"), "level 5");
    let place = p.place();
    let folder = place.join("Neon Town (1091500)");
    fs::create_dir_all(&folder).unwrap();
    for day in ["2024-01-01", "2025-11-02", "2025-11-30", "2025-12-01", "2025-12-02", "2025-12-03", "2025-12-04", "2025-12-05"] {
        fs::write(folder.join(format!("{day} 10.00.00.tar.gz")), "x").unwrap();
    }
    fs::write(folder.join("mine.txt"), "x").unwrap();
    fs::write(folder.join("2024-01-02 my own.tar.gz"), "x").unwrap();
    let (code, said) = p.save("1091500");
    assert_eq!(code, ended::DONE, "{said}");
    let left: Vec<String> = in_folder(&folder).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(left.len(), 9, "{left:?}");
    for (name, stays) in
        [("2024-01-01", true), ("2025-11-02", false), ("2025-11-30", true), ("2025-12-01", false), ("2025-12-02", true), ("mine.txt", true)]
    {
        assert_eq!(left.iter().any(|one| one.starts_with(name)), stays, "{name}: {left:?}");
    }
    assert!(said.matches("An old copy went: ").count() == 2, "{said}");
    // a file that can't be read is said, and the others are saved
    if nix::unistd::getuid().is_root() {
        return;
    }
    let shut = p.put(&format!("{BIG}/users/steamuser/Saved Games/Neon/shut.sav"), "x");
    fs::set_permissions(&shut, std::os::unix::fs::PermissionsExt::from_mode(0o0)).unwrap();
    fs::write(&save, "level 6").unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    let (code, said) = p.save("1091500");
    assert!(code == ended::PARTLY && said.contains("shut.sav can't be read, so it is left out."), "{said}");
}

#[test]
fn damaged_archives() {
    let p = Player::new();
    p.put(&format!("{BIG}/users/steamuser/Saved Games/Neon/one.sav"), &"level 5 ".repeat(5000));
    let place = p.place();
    p.save("1091500");
    let copy = list(&place).remove(0).remove(0);
    let whole = fs::read(&copy.file).unwrap();
    fs::write(&copy.file, &whole[..whole.len() - 30]).unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    let (code, said) = p.back(&copy);
    assert!(code == ended::FAILED && said.contains("The copy is damaged"), "{said}");
    let save = p.pc.path(format!("{BIG}/users/steamuser/Saved Games/Neon/one.sav"));
    assert_eq!(fs::read_to_string(save).unwrap().len(), 40_000); // the one that is there stays whole
    fs::write(&copy.file, "x").unwrap();
    assert!(list(&place).iter().flatten().all(|one| one.file != copy.file));
}

/// An archive that somebody else has made.
fn strange(p: &Player, files: &[(&str, &str)]) -> Copy {
    use flate2::{Compression, write::GzEncoder};
    let place = p.place();
    let folder = place.join("Hats \"and\" More (440)");
    fs::create_dir_all(&folder).unwrap();
    let file = folder.join("2026-01-01 10.00.00.tar.gz");
    let mut archive = tar::Builder::new(GzEncoder::new(fs::File::create(&file).unwrap(), Compression::default()));
    let mut put = |name: &str, text: &str| {
        let mut head = tar::Header::new_gnu();
        head.set_size(text.len() as u64);
        head.set_mode(0o777);
        if name.ends_with("far.sav") {
            head.set_mtime(u64::MAX - 5);
        }
        archive.append_data(&mut head, name, text.as_bytes()).unwrap();
    };
    let roots: BTreeSet<&str> = files.iter().map(|(name, _)| name.split('/').next().unwrap()).collect();
    put("tux-crew.json", &serde_json::json!({ "id": "440", "number": 440, "name": "Hats", "digest": "x", "roots": roots }).to_string());
    files.iter().for_each(|(name, text)| put(name, text));
    archive.into_inner().unwrap().finish().unwrap();
    list(&place).remove(0).remove(0)
}

fn listed(p: &Player, copy: &Copy) -> (i32, String) {
    let mut said = vec![];
    let fix = bring_back(&place(&p.pc).unwrap(), copy, "Hats");
    let end = fix.preview.unwrap()(&p.pc, &mut said);
    (end.code, said.join("\n"))
}

#[test]
fn a_copy_only_goes_where_saves_are() {
    let p = Player::new();
    p.pc.put(&format!("{HOME}/appcache/appinfo.vdf"), made(NEW, &[(440, saved_in("Hats", &[("linuxhome", "Own/Hat", "*.hat", false)]))]));
    let at = |path: &str| p.pc.path(format!("/home/alex/{path}"));
    let evil = [
        "home/.bashrc",
        "home/.config/autostart/x.desktop",
        "home/.config/unity3d/Hat Makers/Other/a.sav",
        "home/Own/Hat/run.sh",
        "home/Own/Hat/deep/a.hat",
        "home/.local/share/applications/hats.desktop",
        "home/.hats/desktop.ini",
        "game/hats.bin",
        "windows/windows/system32/x.dll",
    ];
    let good = ["home/.hats/one.sav", "home/own/hat/a.HAT", "home/.config/unity3d/Hat Makers/Hats/a.sav", "game/data/Save Games/1.sav"];
    let game = p.pc.path(format!("{HOME}/steamapps/common/Hats"));
    fs::create_dir_all(&game).unwrap();
    fs::create_dir_all(p.pc.path(format!("{HOME}/steamapps/compatdata/440/pfx/drive_c/users/steamuser"))).unwrap();
    let files: Vec<(&str, &str)> = evil.iter().chain(&good).map(|name| (*name, "theirs")).collect();
    let copy = strange(&p, &files);
    let (code, said) = listed(&p, &copy);
    assert!(code == ended::DONE && said.contains("4 files are made anew:") && said.contains("9 files are left out:"), "{said}");
    assert!(said.contains("~/.bashrc: this game isn't known to keep saves there"), "{said}");
    let (code, said) = p.back(&copy);
    assert!(code == ended::PARTLY && said.contains("4 files are back") && said.contains("9 files were left out."), "{said}");
    assert!(!at(".bashrc").exists() && !at(".config/autostart").exists() && !game.join("hats.bin").exists() && !at("Own/Hat/run.sh").exists());
    assert!(at(".hats/one.sav").exists() && at("own/hat/a.HAT").exists() && game.join("data/Save Games/1.sav").exists());
    use std::os::unix::fs::MetadataExt;
    assert_eq!(at(".hats/one.sav").metadata().unwrap().mode() & 0o777, 0o644); // nothing that could be run
    // nothing in it has a place
    fs::remove_file(&copy.file).unwrap();
    let copy = strange(&p, &[("home/.bashrc", "x"), ("home/../x", "x")][..1]);
    assert_eq!(listed(&p, &copy).0, ended::BLOCKED);
}

/// The folder for documents has another name in most languages, and both it and others can be links to another drive.
#[test]
fn documents_with_another_name_and_behind_a_link() {
    let mut p = Player::new();
    let (home, drive) = (p.pc.path("/home/alex"), p.pc.path("/mnt/data"));
    let documents = home.join("Dokumente").display().to_string();
    p.pc = p.pc.clone().programs(&[("xdg-user-dir DOCUMENTS", 0, &documents)]);
    for name in ["docs", "settings"] {
        fs::create_dir_all(drive.join(name)).unwrap();
    }
    symlink(drive.join("docs"), home.join("Dokumente")).unwrap();
    let one = p.put("/home/alex/Dokumente/My Games/Hats/one.sav", "level 5");
    p.put("/home/alex/Documents/Hats/two.sav", "level 6");
    assert_eq!(p.files("440"), ["home: Documents/Hats/two.sav", "home: Dokumente/My Games/Hats/one.sav"]);
    let place = p.place();
    assert_eq!(p.save("440").0, ended::DONE);
    let copy = list(&place).remove(0).remove(0);
    fs::remove_dir_all(drive.join("docs/My Games")).unwrap();
    let (code, said) = listed(&p, &copy);
    assert!(code == ended::DONE && said.contains("1 file is made anew:") && !said.contains("left out"), "{said}");
    let (code, said) = p.back(&copy);
    assert_eq!(code, ended::DONE, "{said}");
    assert!(one.exists() && drive.join("docs/My Games/Hats/one.sav").exists(), "{said}");
    // a link further down isn't one that the user needs for that, and the list says it before
    fs::rename(drive.join("docs/My Games/Hats"), drive.join("elsewhere")).unwrap();
    symlink(drive.join("elsewhere"), drive.join("docs/My Games/Hats")).unwrap();
    let (_, said) = listed(&p, &copy);
    assert!(said.contains("1 file is left out:") && said.contains("one.sav: a link or a file is in the way"), "{said}");
    assert_eq!(p.back(&copy).0, ended::PARTLY);
}

#[test]
fn what_has_no_copy_is_not_replaced() {
    let p = Player::new();
    p.put("/home/alex/.hats/one.sav", "mine 1");
    p.put("/home/alex/.hats/two.sav", "mine 2");
    let copy = strange(&p, &[("home/.hats/one.sav", "old 1"), ("home/.hats/two.sav", "old 2"), ("home/.hats/three.sav", "old 3")]);
    // the search leaves links out, so it isn't in the copy of today
    let two = p.pc.path("/home/alex/.hats/two.sav");
    fs::rename(&two, p.pc.path("/home/alex/two")).unwrap();
    symlink(p.pc.path("/home/alex/two"), &two).unwrap();
    let (_, said) = listed(&p, &copy);
    assert!(
        said.contains("1 file is replaced.") && said.contains("1 file is made anew:") && said.contains("two.sav: what is there now has no copy"),
        "{said}"
    );
    let (code, said) = p.back(&copy);
    assert_eq!(code, ended::PARTLY, "{said}");
    let read = |name: &str| fs::read_to_string(p.pc.path(format!("/home/alex/.hats/{name}.sav"))).unwrap();
    assert_eq!([read("one"), read("two"), read("three")], ["old 1", "mine 2", "old 3"]);
}

#[test]
fn a_folder_that_a_game_has_made_for_itself() {
    let p = Player::new();
    p.put(&format!("{BIG}/users/steamuser/Zomboid/Saves/one.bin"), "x");
    p.put(&format!("{BIG}/users/steamuser/Downloads/setup.exe"), "x");
    p.put(&format!("{BIG}/users/steamuser/Temp/a"), "x");
    p.put(&format!("{BIG}/users/Public/Games/a"), "x");
    assert_eq!(p.files("1091500"), ["windows: users/steamuser/Zomboid/Saves/one.bin"]);
    let game = p.game("1091500");
    for (path, good) in [
        ("users/steamuser/Zomboid/Saves/one.bin", true),
        ("users/steamuser/Documents/a.sav", true),
        ("users/steamuser/AppData/Roaming/Microsoft/Windows/Start Menu/Programs/Startup/a.exe", false),
        ("users/steamuser/Desktop/a", false),
        ("users/steamuser/a", false),
        ("users/Public/Documents/a.sav", true),
        ("users/Public/a/b", false),
        ("windows/system32/a.dll", false),
    ] {
        assert_eq!(game.rules.allow("windows", Path::new(path)), good, "{path}");
    }
    assert!(game.rules.allow("steam/7", Path::new("remote/a")) && !game.rules.allow("steam/7", Path::new("config/a")));
}

#[test]
fn two_kinds_of_steam_keep_their_copies_apart() {
    let p = Player::new();
    let flatpak = "/home/alex/.var/app/com.valvesoftware.Steam/.local/share/Steam";
    p.pc.put(&format!("{flatpak}/steamapps/appmanifest_1091500.acf"), "\"AppState\"\n{\n\t\"name\"\t\t\"Neon Town\"\n}\n");
    p.put(&format!("{flatpak}/steamapps/compatdata/1091500/pfx/drive_c/users/steamuser/Saved Games/a.sav"), "of the Flatpak");
    p.put(&format!("{BIG}/users/steamuser/Saved Games/a.sav"), "of the package");
    let text = |id: &str| {
        let game = p.game(id);
        (game.title(), fs::read_to_string(game.path(&game.files[0])).unwrap())
    };
    let (own, other) = ("Neon Town, Steam".to_string(), "Neon Town, Steam (Flatpak)".to_string());
    for last in [HOME, flatpak, HOME] {
        // whichever was used last
        for (home, time) in [(HOME, 1), (flatpak, 1), (last, 2)] {
            let file = p.pc.path(format!("{home}/config/config.vdf"));
            if !file.exists() {
                p.pc.put(&format!("{home}/config/config.vdf"), "");
            }
            fs::File::options().write(true).open(file).unwrap().set_modified(UNIX_EPOCH + Duration::from_secs(1_790_000_000 + time)).unwrap();
        }
        assert_eq!(text("1091500"), (own.clone(), "of the package".into()));
        assert_eq!(text("1091500-flatpak"), (other.clone(), "of the Flatpak".into()));
    }
    let place = p.place();
    assert_eq!(p.save("1091500-flatpak").0, ended::DONE);
    let copy = list(&place).remove(0).remove(0);
    fs::write(p.pc.path(format!("{flatpak}/steamapps/compatdata/1091500/pfx/drive_c/users/steamuser/Saved Games/a.sav")), "x").unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    assert_eq!(p.back(&copy).0, ended::DONE);
    assert_eq!((text("1091500").1, text("1091500-flatpak").1), ("of the package".into(), "of the Flatpak".into()));
}

/// The Flatpak was there alone, and its game had the plain number. Then the package of the distribution came, which gets that one.
#[test]
fn a_second_steam_that_comes_later() {
    let p = Player::new();
    let own = p.pc.path(HOME);
    let flatpak = "/home/alex/.var/app/com.valvesoftware.Steam/.local/share/Steam";
    p.pc.put(&format!("{flatpak}/steamapps/appmanifest_1091500.acf"), "\"AppState\"\n{\n\t\"name\"\t\t\"Neon Town\"\n}\n");
    p.put(&format!("{flatpak}/steamapps/compatdata/1091500/pfx/drive_c/users/steamuser/Saved Games/a.sav"), "of the Flatpak");
    p.put(&format!("{BIG}/users/steamuser/Saved Games/a.sav"), "of the package");
    let away = p.pc.path("/away");
    fs::rename(&own, &away).unwrap();
    let place = p.place();
    assert_eq!(p.save("1091500").0, ended::DONE);
    fs::rename(&away, &own).unwrap();
    let (first, other) = (p.game("1091500"), p.game("1091500-flatpak"));
    assert_eq!((copies(&place, &first).len(), copies(&place, &other).len()), (0, 1));
    assert_eq!(state(&other, &copies(&place, &other), &[]), State::Same);
    let file = p.pc.path(format!("{flatpak}/steamapps/compatdata/1091500/pfx/drive_c/users/steamuser/Saved Games/a.sav"));
    fs::write(&file, "x").unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    let copy = copies(&place, &other).remove(0);
    let (code, said) = p.back(&copy);
    assert_eq!((code, fs::read_to_string(&file).unwrap()), (ended::DONE, "of the Flatpak".to_string()), "{said}");
    assert_eq!(fs::read_to_string(p.pc.path(format!("{BIG}/users/steamuser/Saved Games/a.sav"))).unwrap(), "of the package");
    // on a PC that has only the other kind, it is a copy of the game there
    let alone = Player::new();
    assert_eq!(copies(&place, &alone.game("1091500")).len(), 1);
}

/// The Flatpak was removed, which leaves its data, and the game was installed in the Steam that came after it.
#[test]
fn a_move_from_one_steam_to_another() {
    let p = Player::new();
    let own = p.pc.path(HOME);
    let flatpak = "/home/alex/.var/app/com.valvesoftware.Steam/.local/share/Steam";
    p.pc.put(&format!("{flatpak}/steamapps/appmanifest_1091500.acf"), "\"AppState\"\n{\n\t\"name\"\t\t\"Neon Town\"\n}\n");
    p.put(&format!("{flatpak}/steamapps/compatdata/1091500/pfx/drive_c/users/steamuser/Saved Games/a.sav"), "of the Flatpak");
    let save = p.put(&format!("{BIG}/users/steamuser/Saved Games/a.sav"), "new");
    let away = p.pc.path("/away");
    fs::rename(&own, &away).unwrap();
    let place = p.place();
    assert_eq!(p.save("1091500").0, ended::DONE);
    fs::rename(&away, &own).unwrap();
    let copy = list(&place).remove(0).remove(0);
    // its folder of Proton is still there, and then nothing of it
    fs::remove_file(p.pc.path(format!("{flatpak}/steamapps/appmanifest_1091500.acf"))).unwrap();
    for folder in ["nothing", "compatdata"] {
        let _ = fs::remove_dir_all(p.pc.path(format!("{flatpak}/steamapps/{folder}")));
        fs::write(&save, "new").unwrap();
        std::thread::sleep(Duration::from_millis(1100));
        let (code, said) = p.back(&copy);
        assert_eq!((code, fs::read_to_string(&save).unwrap()), (ended::DONE, "of the Flatpak".to_string()), "{said}");
    }
}

/// Such as when two PCs share the folder, and the clock of one is wrong.
#[test]
fn a_new_copy_that_looks_old() {
    let p = Player::new();
    let save = p.put(&format!("{BIG}/users/steamuser/Saved Games/Neon/one.sav"), "level 5");
    let folder = p.place().join("Neon Town (1091500)");
    fs::create_dir_all(&folder).unwrap();
    for month in 1..=12 {
        fs::write(folder.join(format!("2097-{month:02}-01 10.00.00.tar.gz")), "x").unwrap();
    }
    let (code, said) = p.save("1091500");
    assert!(code == ended::DONE && !said.contains("An old copy went"), "{said}");
    assert_eq!(in_folder(&folder).len(), 13);
    drop(save);
}

/// SteamTinkerLaunch can start a game with Wine, which gets a drive C: of its own, and can put the folder of the user somewhere else.
#[test]
fn what_steamtinkerlaunch_puts_elsewhere() {
    let p = Player::new();
    p.put(&format!("{BIG}/users/steamuser/Saved Games/a.sav"), "with Proton");
    let wine = BIG.replace("pfx", "wfx");
    let save = p.put(&format!("{wine}/users/alex/Saved Games/a.sav"), "with Wine");
    assert_eq!(p.files("1091500"), ["windows: users/steamuser/Saved Games/a.sav", "wine: users/alex/Saved Games/a.sav"]);
    assert_eq!(p.game("1091500").folders(), ["Saved Games"]);
    let place = p.place();
    assert_eq!(p.save("1091500").0, ended::DONE);
    fs::write(&save, "x").unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    let (code, said) = p.back(&list(&place).remove(0).remove(0));
    assert_eq!((code, fs::read_to_string(&save).unwrap()), (ended::DONE, "with Wine".to_string()), "{said}");

    // Wine makes this folder a link to the real one, where only the name of the game tells what is of it
    assert!(!p.game("1091500").own);
    p.put("/home/alex/Documents/Neon Town/b.sav", "x");
    p.put("/home/alex/Documents/The Makers/Neon Town/c.sav", "x");
    symlink(p.pc.path("/home/alex/Documents"), p.pc.path(format!("{wine}/users/alex/Documents"))).unwrap();
    let game = p.game("1091500");
    assert!(game.own && !game.linked && game.files.len() == 3, "{game:?}");
    assert!(p.save("1091500").1.starts_with("Neon Town: in its Windows data, folders such as Documents are your own ones."));

    let p = Player::new();
    let user = p.pc.path(format!("{BIG}/users/steamuser"));
    let elsewhere = p.pc.path("/home/alex/.config/steamtinkerlaunch/proton/steamuser");
    p.put("/home/alex/.config/steamtinkerlaunch/proton/steamuser/Saved Games/a.sav", "x");
    let _ = fs::remove_dir_all(&user);
    fs::create_dir_all(user.parent().unwrap()).unwrap();
    symlink(&elsewhere, &user).unwrap();
    let game = p.game("1091500");
    assert!(game.linked && game.files.is_empty(), "{game:?}");
    p.place();
    let mut said = vec![];
    let end = run_all(&p.pc, &mut said, &Stopper::default());
    assert!(
        end.words.as_deref().is_some_and(|words| words.contains("1 saves somewhere else"))
            && said.iter().any(|line| line.starts_with("Neon Town: what it saves")),
        "{end:?} {said:?}"
    );
    let (code, said) = p.save("1091500");
    assert!(code == ended::PARTLY && said.starts_with("Neon Town: what it saves") && !said.contains("no saves were found"), "{said}");
    // a second name for the same folder is none of that
    fs::remove_file(&user).unwrap();
    p.put(&format!("{BIG}/users/alex/Saved Games/a.sav"), "x");
    symlink("alex", &user).unwrap();
    assert!(!p.game("1091500").linked);
}

#[test]
fn games_with_the_same_windows_data() {
    let p = Player::new();
    let save = p.put(&format!("{BIG}/users/steamuser/Saved Games/a.sav"), "level 5");
    let folder = |number: u32| p.pc.path(format!("/mnt/big disk/steamapps/compatdata/{number}"));
    symlink(folder(1_091_500), folder(77)).unwrap();
    assert_eq!(p.game("1091500").shared, [(77, "Game 77".to_string())]);
    assert_eq!(p.game("77").shared, [(1_091_500, "Neon Town".to_string())]);
    let place = p.place();
    assert_eq!(p.save("1091500").0, ended::DONE);
    fs::write(&save, "level 6").unwrap();
    let copy = list(&place).remove(0).remove(0);
    let (code, said) = listed(&p, &copy);
    assert!(code == ended::DONE && said.contains("the same Windows data as Game 77."), "{said}");
    process(&p.pc, 70, "reaper", &["reaper", "SteamLaunch", "AppId=77", "--"], "");
    let (code, said) = p.save("1091500");
    assert_eq!((code, &said[..]), (ended::BLOCKED, "Game 77 is running. Close it first, so that its saves are complete."));
    let (code, said) = p.back(&copy);
    assert_eq!((code, &said[..]), (ended::BLOCKED, "Game 77 is running. Close it first."));
}

#[test]
fn links_that_the_search_goes_through() {
    let p = Player::new();
    let data = p.pc.path("/mnt/data");
    for name in ["remote", "company"] {
        fs::create_dir_all(data.join(name)).unwrap();
    }
    let own = p.pc.path(format!("{HOME}/userdata/{ANN}/440"));
    fs::create_dir_all(&own).unwrap();
    let _ = fs::remove_dir_all(own.join("remote"));
    symlink(data.join("remote"), own.join("remote")).unwrap();
    fs::create_dir_all(p.pc.path("/home/alex/.config/unity3d")).unwrap();
    symlink(data.join("company"), p.pc.path("/home/alex/.config/unity3d/Company")).unwrap();
    p.put(&format!("{HOME}/userdata/{ANN}/440/remote/one.sav"), "level 5");
    p.put("/home/alex/.config/unity3d/Company/Hats/two.sav", "level 5");
    let place = p.place();
    assert_eq!(p.save("440").0, ended::DONE);
    let copy = list(&place).remove(0).remove(0);
    let saves = [data.join("remote/one.sav"), data.join("company/Hats/two.sav")];
    saves.iter().for_each(|save| fs::write(save, "x").unwrap());
    std::thread::sleep(Duration::from_millis(1100));
    let (code, said) = p.back(&copy);
    assert_eq!(code, ended::DONE, "{said}");
    assert!(saves.iter().all(|save| fs::read_to_string(save).unwrap() == "level 5"), "{said}");
}

/// Archives can hold any number as the time of a file.
#[test]
fn a_time_that_no_clock_knows() {
    let p = Player::new();
    p.put("/home/alex/.hats/one.sav", "mine");
    let copy = strange(&p, &[("home/.hats/far.sav", "old 1"), ("home/.hats/one.sav", "old 2")]);
    let (code, said) = p.back(&copy);
    assert_eq!(code, ended::DONE, "{said}");
    let read = |name: &str| fs::read_to_string(p.pc.path(format!("/home/alex/.hats/{name}.sav"))).unwrap();
    assert_eq!([read("far"), read("one")], ["old 1", "old 2"]);
}

#[test]
fn a_second_folder_of_proton() {
    let p = Player::new();
    p.put(&format!("{BIG}/users/steamuser/Saved Games/a.sav"), "now");
    p.put(&format!("{HOME}/steamapps/compatdata/1091500/pfx/drive_c/users/steamuser/Saved Games/a.sav"), "before");
    let all: Vec<Game> = p.games().into_iter().filter(|game| game.number == 1_091_500).collect();
    let (first, second) = (&all[0], &all[1]);
    assert_eq!((all.len(), &first.id[..], first.second, &first.title()[..]), (2, "1091500", false, "Neon Town"));
    assert!(second.second && second.title() == "Neon Town, ~/.local/share/Steam" && second.id.starts_with("1091500-"), "{second:?}");
    assert_eq!(fs::read_to_string(first.path(&first.files[0])).unwrap(), "now");
    // games that share an id with nobody
    assert!(p.games().iter().all(|game| p.games().iter().filter(|one| one.id == game.id).count() == 1));
}

#[test]
fn one_folder_with_two_names() {
    let p = Player::new();
    // as Debian's package has it
    let (own, debian) = (p.pc.path("/home/alex/.local/share/Steam"), p.pc.path("/home/alex/.steam/debian-installation"));
    fs::create_dir_all(debian.parent().unwrap()).unwrap();
    fs::rename(&own, &debian).unwrap();
    symlink(&debian, p.pc.path("/home/alex/.steam/steam")).unwrap();
    let list = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"/home/alex/.steam/debian-installation\"\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"/mnt/big disk\"\n\t}\n}\n";
    fs::write(debian.join("steamapps/libraryfolders.vdf"), list).unwrap();
    p.put("/home/alex/.steam/debian-installation/steamapps/compatdata/440/pfx/drive_c/users/steamuser/Saved Games/a.sav", "x");
    let of = |number: u32| p.games().into_iter().filter(|game| game.number == number).map(|game| game.title()).collect::<Vec<_>>();
    assert_eq!(of(440), ["Hats"]);
    // and a drive with NTFS, on which the folder for Proton is a link
    let big = p.pc.path("/mnt/big disk/steamapps/compatdata");
    fs::remove_dir_all(&big).unwrap();
    symlink(debian.join("steamapps/compatdata"), &big).unwrap();
    assert_eq!(of(440), ["Hats"]);
}

#[test]
fn copies_of_another_steam_with_all_their_days() {
    let p = Player::new();
    let save = p.put(&format!("{BIG}/users/steamuser/Saved Games/Neon/one.sav"), "level 5");
    let place = p.place();
    assert_eq!(p.save("1091500").0, ended::DONE);
    fs::write(&save, "level 6").unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    assert_eq!(p.save("1091500").0, ended::DONE);
    let all = list(&place);
    assert_eq!((all.len(), all[0].len()), (1, 2));
    assert!(all[0][0].day > all[0][1].day);
    // the state of an older one is no reason for another copy, as with two PCs that share the folder
    p.put(&format!("{BIG}/users/steamuser/Saved Games/Neon/one.sav"), "level 5");
    let game = p.game("1091500");
    assert_eq!(state(&game, &copies(&place, &game), &[]), State::Same);
    let (code, said) = p.save("1091500");
    assert!(code == ended::DONE && said.contains(&all[0][1].day), "{said}");
}

#[test]
fn a_game_that_is_started_while_its_saves_come_back() {
    struct Starts<'a>(&'a Pc, Vec<String>);
    impl Emit for Starts<'_> {
        fn line(&mut self, text: &str) {
            if text.starts_with("First a copy") {
                process(self.0, 70, "reaper", &["reaper", "SteamLaunch", "AppId=1091500", "--"], "");
            }
            self.1.push(text.into());
        }
    }
    let p = Player::new();
    let save = p.put(&format!("{BIG}/users/steamuser/Saved Games/Neon/one.sav"), "level 5");
    let place = p.place();
    p.save("1091500");
    fs::write(&save, "level 6").unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    p.save("1091500");
    let old = copies(&place, &p.game("1091500")).pop().unwrap();
    let mut said = Starts(&p.pc, vec![]);
    let end = back(&p.pc, &place, &old, &mut said, &Stopper::default());
    assert_eq!((end.code, fs::read_to_string(&save).unwrap()), (ended::BLOCKED, "level 6".to_string()), "{:?}", said.1);
    assert!(said.1.last().unwrap().contains("nothing was changed"), "{:?}", said.1);
}

#[test]
fn what_a_run_that_was_cut_off_has_left() {
    let p = Player::new();
    p.put(&format!("{BIG}/users/steamuser/Saved Games/Neon/one.sav"), "level 5");
    p.put(&format!("{BIG}/users/steamuser/Saved Games/Neon/.tux-crew-99.part"), "lev");
    assert_eq!(p.files("1091500").len(), 1, "{:?}", p.files("1091500"));
    let folder = p.place().join("Neon Town (1091500)");
    fs::create_dir_all(&folder).unwrap();
    for name in [".4711.part", ".mine.part", ".4712.part"] {
        fs::write(folder.join(name), "x").unwrap();
    }
    let old = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    for name in [".4711.part", ".mine.part"] {
        fs::File::options().write(true).open(folder.join(name)).unwrap().set_modified(old).unwrap();
    }
    assert_eq!(p.save("1091500").0, ended::DONE);
    // another PC can be writing the last one at this moment
    assert_eq!([".4711.part", ".mine.part", ".4712.part"].map(|name| folder.join(name).exists()), [false, true, true]);
}

#[test]
fn copies_that_have_to_stay() {
    let p = Player::new();
    p.put(&format!("{BIG}/users/steamuser/Saved Games/Neon/one.sav"), "level 5");
    let place = p.place();
    let folder = place.join("Neon Town (1091500)");
    fs::create_dir_all(&folder).unwrap();
    for n in 1..9 {
        fs::write(folder.join(format!("2025-12-0{n} 10.00.00.tar.gz")), "x").unwrap();
    }
    keep::save(&p.pc, &[keep::folder(&p.pc.path("/mnt/stick"))]).unwrap();
    let (code, said) = p.save("1091500");
    assert!(code == ended::DONE && !said.contains("An old copy went") && in_folder(&folder).len() == 9, "{said}");
    // a list that can't be read is no empty one
    fs::write(keep::file(&p.pc), "x").unwrap();
    p.put(&format!("{BIG}/users/steamuser/Saved Games/Neon/one.sav"), "level 66");
    std::thread::sleep(Duration::from_millis(1100));
    let (code, said) = p.save("1091500");
    assert!(code == ended::DONE && said.contains("The old copies stay: ") && in_folder(&folder).len() == 10, "{said}");
}

#[test]
fn a_folder_that_a_backup_keeps_its_copy_in() {
    let p = Player::new();
    let (from, drive) = (p.pc.path("/home/alex/Documents"), p.pc.path("/mnt/stick"));
    fs::create_dir_all(&from).unwrap();
    fs::create_dir_all(drive.join("Documents")).unwrap();
    let backup = copies::Backup {
        id: "a".into(),
        name: "Papers".into(),
        from,
        to: copies::Place::Folder(drive.clone()),
        gone: copies::Gone::Follows,
        skip: vec![],
        no_caches: false,
        last: None,
        good: None,
        marked: false,
        through: false,
        clean: true,
        inside: vec![],
    };
    copies::add(&p.pc, backup).unwrap();
    assert!(set_place(&p.pc, &drive.join("Documents")).unwrap_err().contains("Papers"));
    assert!(!drive.join("Documents/Tux Crew game saves").exists());
    set_place(&p.pc, &drive).unwrap();
}
