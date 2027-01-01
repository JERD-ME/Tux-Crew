// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::{Arc, Mutex};

use super::*;
use crate::cleanup::made_up::Home;

const WORDS: &str = "correct horse battery";

/// A PC whose restic answers with `how`, and the commands that it got.
struct Bench {
    home: Home,
    pc: Pc,
    asked: Arc<Mutex<Vec<Vec<String>>>>,
}

impl Bench {
    /// how: gets the words after the place, and whether this is the first time for this one.
    fn new(how: impl Fn(&[&str], usize) -> (i32, String) + Send + Sync + 'static) -> Bench {
        let home = Home::new();
        let asked: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
        let heard = asked.clone();
        let pc = home.pc.clone().answers(move |cmd| match cmd {
            ["restic", "-r", _, words @ ..] => {
                let words = if words[0] == "-o" { &words[2..] } else { words };
                let mut all = heard.lock().unwrap();
                let before = all.iter().filter(|one| one[0] == words[0]).count();
                all.push(words.iter().map(|w| w.to_string()).collect());
                drop(all);
                Some(how(words, before))
            }
            ["have", "restic" | "ssh" | "rclone"] => Some((0, String::new())),
            _ => None,
        });
        home.put("Documents/letter.odt", "Dear you");
        home.put("drive/.keep", "");
        Bench { home, pc, asked }
    }

    fn fine() -> Bench {
        Bench::new(|_, _| (0, String::new()))
    }

    /// The place on the drive, as restic leaves it after "init".
    fn place(&self) -> PathBuf {
        let place = self.home.path("drive").join(LEAF);
        std::fs::create_dir_all(place.join("keys")).unwrap();
        std::fs::create_dir_all(place.join("data")).unwrap();
        std::fs::write(place.join("config"), "x").unwrap();
        place
    }

    fn one(&self) -> Sealed {
        Sealed {
            id: "7a".into(),
            name: "Papers".into(),
            from: vec![self.home.path("Documents")],
            to: Place::Folder(self.home.path("drive").join(LEAF)),
            skip: vec![],
            no_caches: true,
            keep: Keep::Long,
            last: None,
            good: None,
            tried: None,
            tidied: self.pc.now().floor(),
            inside: vec![],
        }
    }

    /// The same, and it is on the list with its place.
    fn listed(&self) -> Sealed {
        self.place();
        let one = self.one();
        save(&self.pc, std::slice::from_ref(&one)).unwrap();
        one
    }

    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().unwrap()).iter().map(|one| one.join(" ")).collect()
    }

    fn now(&self) -> Sealed {
        load(&self.pc).unwrap().remove(0)
    }
}

fn password() -> Secret {
    Secret::new(WORDS)
}

fn ended(pc: &Pc, work: impl FnOnce(&Pc, &mut dyn Emit, &Stopper) -> Ended) -> (i32, String, Vec<String>) {
    let mut said: Vec<String> = vec![];
    let end = work(pc, &mut said, &Stopper::default());
    (end.code, end.words.unwrap_or_default(), said)
}

#[test]
fn they_are_remembered() {
    let b = Bench::fine();
    let run = Last { at: 5.0, worked: false, partly: true };
    let one = Sealed { last: Some(run.clone()), good: Some(5.0), ..b.one() };
    let to = Place::Computer("me@nas".into(), "backups/pc".into());
    let two = Sealed { id: "8".into(), name: "Far".into(), to, keep: Keep::All, tried: Some(run), skip: vec!["*.iso".into()], ..b.one() };
    save(&b.pc, &[one.clone(), two.clone()]).unwrap();
    assert_eq!(load(&b.pc).unwrap(), [one.clone(), two.clone()]);
    // it can have run since the page was read
    change(&b.pc, &Sealed { name: "New".into(), keep: Keep::Few, good: None, last: None, ..one.clone() }).unwrap();
    let all = load(&b.pc).unwrap();
    assert_eq!((&all[0].name[..], all[0].keep, all[0].good), ("New", Keep::Few, Some(5.0)));
    forget(&b.pc, "7a").unwrap();
    assert_eq!(load(&b.pc).unwrap(), [two]);
    assert!(change(&b.pc, &one).unwrap_err().contains("any more"));
    std::fs::write(file(&b.pc), "[{}]").unwrap();
    assert!(load(&b.pc).unwrap_err().contains("damaged") && forget(&b.pc, "8").is_err());
}

#[test]
fn a_password_is_only_kept_when_somebody_wants_that() {
    let b = Bench::fine();
    assert_eq!(remembered(&b.pc, "7a"), None);
    remember(&b.pc, "7a", None).unwrap();
    assert!(!passwords(&b.pc).exists(), "nothing to forget, nothing to write");
    remember(&b.pc, "7a", Some(&password())).unwrap();
    remember(&b.pc, "8", Some(&Secret::new("other words"))).unwrap();
    assert_eq!(remembered(&b.pc, "7a"), Some(password()));
    assert_eq!(passwords(&b.pc).metadata().unwrap().permissions().mode() & 0o777, 0o600);
    b.listed();
    forget(&b.pc, "7a").unwrap();
    assert_eq!((remembered(&b.pc, "7a"), remembered(&b.pc, "8").is_some()), (None, true));
    std::fs::write(passwords(&b.pc), "oh").unwrap();
    assert!(remember(&b.pc, "7a", Some(&password())).unwrap_err().contains("damaged"), "the other ones would be lost");
}

#[test]
fn where_it_is() {
    let b = Bench::fine();
    let drive = b.home.path("drive");
    assert_eq!(in_folder(&drive), drive.join(LEAF));
    let place = b.place();
    assert_eq!(in_folder(&place), place, "somebody has chosen the one that is there");
    let at = |to: Place| Sealed { to, ..b.one() }.command(&["check"]);
    assert_eq!(at(Place::Folder(place.clone())), ["restic", "-r", place.to_str().unwrap(), "check"]);
    let far = at(Place::Computer("me@nas".into(), "~/pc".into()));
    assert_eq!((&far[2][..], &far[3][..], far[4].ends_with("ServerAliveCountMax=6 me@nas -s sftp")), ("sftp:me@nas:pc", "-o", true));
    assert!(far[4].starts_with("sftp.command=ssh -o BatchMode=yes"));
    assert_eq!(at(Place::Computer("me@nas".into(), "/srv/pc".into()))[2], "sftp:me@nas:/srv/pc");
    assert_eq!(at(Place::Cloud("drive".into(), "a b".into()))[2], "rclone:drive:a b");
    // the folder on which a drive is mounted is there without the drive, too
    assert_eq!(b.one().why_not(&b.pc), None);
    std::fs::remove_file(place.join("config")).unwrap();
    assert!(b.one().why_not(&b.pc).unwrap().contains("connected"));
    let bare = b.home.pc.clone().answers(|cmd| (cmd == ["have", "restic"]).then(|| (0, String::new())));
    let cloud = Sealed { to: Place::Cloud("drive".into(), "x".into()), ..b.one() };
    assert!(cloud.why_not(&bare).unwrap().contains("rclone isn't installed"));
    assert!(b.one().why_not(&b.home.pc).unwrap().contains("restic isn't installed"));
}

#[test]
fn what_can_not_be() {
    let b = Bench::fine();
    let good = b.one();
    assert_eq!(good.problem(&[], &[]), None);
    let of = |change: &dyn Fn(&mut Sealed)| {
        let mut one = good.clone();
        change(&mut one);
        one.problem(std::slice::from_ref(&good), &[]).unwrap_or_default()
    };
    assert_eq!(of(&|_| {}), "", "it is the same one");
    assert!(of(&|s| s.id = "8".into()).contains("already"));
    assert!(of(&|s| s.name = " ".into()).contains("name"));
    assert!(of(&|s| s.from.clear()).contains("at least one"));
    assert!(of(&|s| s.from.push("papers".into())).contains("whole path: papers") || of(&|s| s.from.push("papers".into())).contains("papers"));
    assert!(of(&|s| s.from = vec!["/".into()]).contains("as a whole"));
    // in the folder itself, also through a link, and the other way round
    symlink(b.home.path("Documents"), b.home.path("link")).unwrap();
    for to in ["Documents/x", "link/x", "."] {
        assert!(of(&|s| s.to = Place::Folder(b.home.path(to))).contains("inside"), "{to}");
    }
    for who in ["-oProxyCommand=x", "me@nas -x", ""] {
        assert!(of(&|s| s.to = Place::Computer(who.into(), "x".into())).contains("name@computer"), "{who}");
    }
    assert!(of(&|s| s.to = Place::Computer("me@nas".into(), " ".into())).contains("folder"));
    assert!(of(&|s| s.to = Place::Cloud("-x".into(), "x".into())).contains("storage"));
    // the next run of a plain copy would take away what it doesn't know
    let row = json!([{"id": "1", "name": "Plain", "from": b.home.path("Pictures"), "kind": "folder", "folder": b.home.path("drive"), "gone": "keep",
        "skip": [], "no caches": true}]);
    b.home.put(".config/tux-crew/backups.json", row.to_string());
    let plain = copies::load(&b.pc).unwrap();
    assert_eq!(good.problem(&[], &plain), None);
    let inside = Sealed { to: Place::Folder(b.home.path("drive/Pictures/x")), ..good.clone() };
    assert!(inside.problem(&[], &plain).unwrap().contains("\"Plain\""));
    save(&b.pc, &[good.clone(), inside]).unwrap();
    assert!(in_the_way(&b.pc, &plain[0]).unwrap().contains("Papers"));
    // the same on another computer and in a cloud, in every way to write the folder
    let far = |kind: &str, who: &str, folder: &str| match kind {
        "computer" => Place::Computer(who.into(), folder.into()),
        _ => Place::Cloud(who.into(), folder.into()),
    };
    for (kind, who) in [("computer", "me@nas"), ("cloud", "drive")] {
        let row = json!([{"id": "1", "name": "Plain", "from": "/home/alex/Documents", "kind": kind, "who": who, "folder": "~/backup/", "gone": "follow",
            "skip": [], "no caches": true}]);
        b.home.put(".config/tux-crew/backups.json", row.to_string());
        let plain = copies::load(&b.pc).unwrap();
        for folder in ["backup/Documents/safe", "~/backup/documents", "./backup//Documents", "backup/Documents, older versions/x"] {
            let inside = Sealed { to: far(kind, who, folder), ..good.clone() };
            assert!(inside.problem(&[], &plain).is_some_and(|why| why.contains("\"Plain\"")), "{kind} {folder}");
            save(&b.pc, &[inside]).unwrap();
            assert!(in_the_way(&b.pc, &plain[0]).is_some(), "{kind} {folder}");
        }
        for (who, folder) in [(who, "backup/Documents2"), (who, "backup"), (who, "/backup/Documents"), ("other", "backup/Documents")] {
            assert_eq!(Sealed { to: far(kind, who, folder), ..good.clone() }.problem(&[], &plain), None, "{kind} {who} {folder}");
        }
    }
}

#[test]
fn what_is_left_out() {
    let b = Bench::fine();
    let home = b.pc.home.to_string_lossy().into_owned();
    let skip = vec!["*.iso".into(), "Work/old/".into()];
    let whole = Sealed { from: vec![b.pc.home.clone()], skip: skip.clone(), ..b.one() }.left_out(&b.pc);
    assert_eq!(whole[..4], ["*.iso".into(), format!("{home}/Work/old"), ".Trash-[0-9]*".to_string(), format!("{home}/.cache")]);
    assert!(whole.contains(&format!("{home}/.var/app/*/cache")) && whole.contains(&format!("{home}/.local/share/Trash")));
    // the passwords of the other ones
    let passwords = format!("{home}/.config/tux-crew/backup-passwords.json");
    assert!(whole.contains(&passwords));
    let config = Sealed { from: vec![b.home.path(".config")], no_caches: false, ..b.one() };
    assert_eq!(config.left_out(&b.pc), std::slice::from_ref(&passwords));
    // a folder in the home folder, one with a sign of a pattern in its name, and one somewhere else
    let odd = b.home.put(".local/share/x [1]/a", "").parent().unwrap().to_path_buf();
    let from = vec![b.home.path(".local/share"), odd, "/srv".into()];
    let some = Sealed { from, skip, ..b.one() }.left_out(&b.pc);
    let share = format!("{home}/.local/share");
    let wanted = [
        "*.iso".to_string(),
        format!("{share}/Work/old"),
        ".Trash-[0-9]*".into(),
        format!("{share}/Trash"),
        format!("{share}/x \\[1\\]/Work/old"),
        "/srv/Work/old".into(),
    ];
    assert_eq!(some, wanted);
    assert_eq!(Sealed { no_caches: false, ..b.one() }.left_out(&b.pc), Vec::<String>::new());
    // what a program has mounted there isn't copied
    b.pc.put("/proc/self/mountinfo", format!("20 1 8:1 / / rw - ext4 /dev/sda1 rw\n31 20 0:9 / {home}/Cloud rw - fuse.rclone drive: rw\n"));
    let whole = Sealed { from: vec![b.pc.home.clone()], no_caches: false, ..b.one() };
    assert_eq!(whole.left_out(&b.pc), [format!("{home}/Cloud"), passwords]);
}

#[test]
fn a_new_one() {
    let b = Bench::fine();
    let add = |b: &Bench, keep: bool| ended(&b.pc, |pc, emit, stopper| add(pc, &Sealed { tidied: 0.0, ..b.one() }, &password(), keep, emit, stopper));
    assert_eq!(add(&b, true).0, ended::DONE);
    assert_eq!(b.asked(), ["init"]);
    assert_eq!(b.now(), Sealed { tidied: b.now().tidied, ..b.one() });
    assert!(b.now().tidied > 0.0 && remembered(&b.pc, "7a") == Some(password()));

    // there is one at this place, and the password fits
    let b =
        Bench::new(|words, _| (if words[0] == "init" { 1 } else { 0 }, "Fatal: create repository at x failed: config file already exists".into()));
    let (code, _, said) = add(&b, false);
    assert_eq!((code, b.asked()), (ended::DONE, vec!["init".to_string(), "snapshots".into()]));
    assert!(said.iter().any(|line| line.contains("already")) && remembered(&b.pc, "7a").is_none());
    // on a drive that can be seen at once
    let b = Bench::fine();
    b.place();
    assert_eq!((add(&b, false).0, b.asked()), (ended::DONE, vec!["snapshots".to_string()]));

    // it doesn't fit
    let b = Bench::new(|_, _| (12, "Fatal: wrong password or no key found".into()));
    b.place();
    let (code, words, said) = add(&b, true);
    assert_eq!((code, &words[..]), (ended::LOCKED, "The password isn't right"));
    assert!(said.last().unwrap().contains("isn't the password"));
    assert!(load(&b.pc).unwrap().is_empty() && remembered(&b.pc, "7a").is_none());
    // and the place can't be written to
    let b = Bench::new(|_, _| (1, "Fatal: create repository at x failed: permission denied".into()));
    assert_eq!((add(&b, true).0, load(&b.pc).unwrap().len()), (ended::FAILED, 0));
}

/// With a list that can't be read, the place would be made and then be forgotten.
#[test]
fn a_damaged_list_comes_first() {
    for name in [file, passwords] {
        let b = Bench::fine();
        std::fs::create_dir_all(names::config(&b.pc)).unwrap();
        std::fs::write(name(&b.pc), "oh").unwrap();
        let (code, words, _) = ended(&b.pc, |pc, emit, stopper| add(pc, &b.one(), &password(), true, emit, stopper));
        assert_eq!((code, words.contains("damaged"), b.asked().len()), (ended::FAILED, true, 0));
    }
}

#[test]
fn a_version_is_made() {
    let b = Bench::fine();
    let one = b.listed();
    let go = |b: &Bench, one: &Sealed| ended(&b.pc, |pc, emit, stopper| run(pc, one, &password(), emit, stopper));
    assert_eq!(go(&b, &one).0, ended::DONE);
    let docs = b.home.path("Documents");
    let all = b.asked();
    assert!(all[0].starts_with("backup --tag tux-crew-7a --exclude-caches --exclude=.Trash-[0-9]*"), "{all:?}");
    assert!(all[0].ends_with(&format!(" {}", docs.display())));
    assert_eq!(all[1..], ["forget --tag tux-crew-7a --group-by  --keep-within 2d --keep-daily 7 --keep-weekly 5 --keep-monthly 12"]);
    let now = b.now();
    assert!(now.last.unwrap().worked && now.good.is_some() && now.tidied == one.tidied);

    // once a week, what was taken out of the list is deleted
    go(&b, &Sealed { tidied: b.pc.now() - TIDY - 1.0, ..one.clone() });
    assert_eq!(b.asked()[2..], ["prune"]);
    assert!(b.now().tidied >= one.tidied);
    // and never, when all of them stay
    go(&b, &Sealed { keep: Keep::All, tidied: 0.0, ..one.clone() });
    assert_eq!(b.asked().len(), 1);

    // restic saves a link as a link
    symlink(&docs, b.home.path("link")).unwrap();
    go(&b, &Sealed { from: vec![b.home.path("link")], ..one });
    assert!(b.asked()[0].ends_with(&format!(" {}", docs.display())));
}

#[test]
fn not_everything_could_be_saved() {
    let b = Bench::new(|words, _| (if words[0] == "backup" { 3 } else { 0 }, String::new()));
    let one = b.listed();
    let go = |b: &Bench, one: &Sealed| ended(&b.pc, |pc, emit, stopper| run(pc, one, &password(), emit, stopper));
    let (code, words, said) = go(&b, &one);
    // what can't be read any more is only in the old versions
    assert_eq!((code, words.contains("which"), b.asked().len()), (ended::PARTLY, true, 1));
    assert!(said.last().unwrap().contains("Old versions stay"));
    let now = b.now();
    assert!(now.last.is_some_and(|last| last.partly && !last.worked) && now.good.is_some());

    // without one of the folders, the old versions with it stay
    let b = Bench::fine();
    let one = Sealed { from: vec![b.home.path("Documents"), b.home.path("Photos"), b.home.path("Music")], ..b.listed() };
    std::fs::create_dir(b.home.path("Music")).unwrap();
    let (code, _, said) = go(&b, &one);
    assert_eq!((code, b.asked().len()), (ended::PARTLY, 1));
    assert!(said[0].contains("Photos can't be read") && said[1].contains("Music is empty"), "{said:?}");
    // and with none of them there is nothing to do
    let (code, words, _) = go(&b, &Sealed { from: vec![b.home.path("Photos")], ..one.clone() });
    assert_eq!((code, &words[..], b.asked().len()), (ended::FAILED, "There is nothing to save.", 0));

    // the version is there, only the old ones couldn't go
    let b = Bench::new(|words, _| (if words[0] == "forget" { 1 } else { 0 }, String::new()));
    let (code, words, _) = go(&b, &b.listed());
    assert_eq!((code, words.contains("old versions")), (ended::PARTLY, true));
    assert!(b.now().last.unwrap().worked);

    let b = Bench::new(|_, _| (1, "Fatal: no space left on device".into()));
    let one = b.listed();
    assert_eq!((go(&b, &one).0, b.asked().len()), (ended::FAILED, 1));
    assert!(b.now().last.is_some_and(|last| !last.worked && !last.partly) && b.now().good.is_none());
}

/// The folder on which a drive is mounted is there without the drive too, but it is empty then.
#[test]
fn a_drive_in_a_folder_that_is_saved() {
    let b = Bench::fine();
    let one = b.listed();
    let docs = b.home.path("Documents").display().to_string();
    b.home.put("Documents/Videos/film", "x");
    let mounted = |more: &str| b.pc.put("/proc/self/mountinfo", format!("20 1 8:1 / / rw - ext4 /dev/sda1 rw\n{more}"));
    let go = || ended(&b.pc, |pc, emit, stopper| run(pc, &b.now(), &password(), emit, stopper));
    mounted(&format!("31 20 8:17 / {docs}/Videos rw - ext4 /dev/sdb1 rw\n"));
    assert_eq!((go().0, b.asked().len()), (ended::DONE, 2));
    assert_eq!(b.now().inside, [format!("{docs}/Videos")]);
    // without it, the versions that have its files stay
    mounted("");
    let (code, _, said) = go();
    assert_eq!((code, b.asked().len()), (ended::PARTLY, 1));
    assert!(said.iter().any(|line| line.starts_with("The drive that belongs into ~/Documents/Videos isn't mounted")), "{said:?}");
    assert_eq!(b.now().inside.len(), 1);
    // one that waits until somebody needs it is there
    mounted(&format!("31 20 0:9 / {docs}/Videos rw - autofs systemd-1 rw\n"));
    assert_eq!((go().0, b.asked().len()), (ended::DONE, 2));
    mounted("");
    // and somebody can say that it doesn't belong there any more
    for word in ["/Videos", "Videos"] {
        change(&b.pc, &Sealed { skip: vec![word.into()], ..one.clone() }).unwrap();
        assert_eq!((go().0, b.asked().len()), (ended::DONE, 2), "{word}");
    }
}

#[test]
fn the_never_touch_list_counts_for_old_versions() {
    let b = Bench::fine();
    let one = b.listed();
    let go = || ended(&b.pc, |pc, emit, stopper| run(pc, &one, &password(), emit, stopper));
    for folder in ["drive", "drive/Encrypted backup/data"] {
        keep::save(&b.pc, &[keep::folder(&b.home.path(folder))]).unwrap();
        let (code, _, said) = go();
        assert_eq!((code, b.asked().len()), (ended::DONE, 1), "{folder}");
        assert!(said.last().unwrap().contains("never-touch list"));
    }
    std::fs::write(keep::file(&b.pc), "oh").unwrap();
    go();
    assert_eq!(b.asked().len(), 1, "nobody knows what is on it");
    keep::save(&b.pc, &[keep::folder(&b.home.path("Documents"))]).unwrap();
    go();
    assert_eq!(b.asked().len(), 2);
}

/// restic wants to write its lock even if it only reads.
#[test]
fn a_drive_that_can_not_be_written_to() {
    for (words, says) in [("no space left on device", "no room left"), ("read-only file system", "Nothing can be written")] {
        let b = Bench::new(move |cmd, _| {
            let why = format!("Fatal: unable to create lock in backend: open /drive/locks/x: {words}");
            if cmd.contains(&"--no-lock") { (0, NEW.replace('\n', "")) } else { (1, why) }
        });
        let one = b.listed();
        assert_eq!(versions(&b.pc, &one, &password(), &mut vec![], &Stopper::default()).unwrap().len(), 2);
        assert_eq!(b.asked(), ["snapshots --json", "snapshots --no-lock --json"]);
        let (code, _, said) = ended(&b.pc, |pc, emit, stopper| run(pc, &one, &password(), emit, stopper));
        assert_eq!((code, b.asked().len()), (ended::FAILED, 1), "nobody else has a lock there");
        assert!(said.last().unwrap().contains(says), "{said:?}");
    }
    // a file that is saved can also be one that nobody may read
    let mut heard = Heard::default();
    heard.hear("error: open /home/alex/secret: permission denied", Some("/drive/Encrypted backup"));
    assert_eq!(heard, Heard::default());
}

#[test]
fn a_lock_that_nobody_holds() {
    const LOCKED: &str = "unable to create lock in backend: repository is already locked by PID 12 on pc by alex";
    let b = Bench::new(|words, before| if words[0] == "backup" && before == 0 { (1, LOCKED.into()) } else { (0, String::new()) });
    let one = Sealed { keep: Keep::All, ..b.listed() };
    let (code, _, said) = ended(&b.pc, |pc, emit, stopper| run(pc, &one, &password(), emit, stopper));
    let words: Vec<String> = b.asked().iter().map(|cmd| cmd.split(' ').next().unwrap().to_string()).collect();
    assert_eq!((code, words.join(" ")), (ended::DONE, "backup unlock backup".into()));
    assert!(said.iter().any(|line| line.contains("another run")));
    // somebody holds it
    let b = Bench::new(|words, _| if words[0] == "backup" { (11, LOCKED.into()) } else { (0, String::new()) });
    let (code, _, said) = ended(&b.pc, |pc, emit, stopper| run(pc, &b.listed(), &password(), emit, stopper));
    assert_eq!((code, b.asked().len()), (ended::FAILED, 3));
    assert!(said.last().unwrap().contains("right now"));
}

#[test]
fn all_of_them() {
    let b = Bench::fine();
    assert!(step(&b.pc).is_none());
    let one = b.listed();
    let away = Sealed { id: "8".into(), name: "Away".into(), to: Place::Folder(b.home.path("other")), good: Some(b.pc.now()), ..one.clone() };
    let shut = Sealed { id: "9".into(), name: "Shut".into(), ..one.clone() };
    save(&b.pc, &[one, away, shut]).unwrap();
    remember(&b.pc, "7a", Some(&password())).unwrap();
    let fix = step(&b.pc).unwrap();
    assert!(fix.note.contains("Papers, Away, Shut") && fix.id == STEP && !fix.root);
    let mut said: Vec<String> = vec![];
    let end = fix.job.as_ref().unwrap()(&b.pc, &mut said);
    assert_eq!(end.code, ended::HELD);
    assert_eq!(end.words.unwrap(), "1 backup is up to date, 1 needs you, 1 waits for its drive");
    assert!(said.iter().any(|line| line.contains("isn't remembered")) && !said.join("\n").contains(WORDS));
    assert_eq!(b.asked().len(), 2);
    // a good run of one that its trial has found damaged isn't a good one
    let run = || {
        let mut said: Vec<String> = vec![];
        let end = run_all(&b.pc, &mut said, &Stopper::default());
        (end.words.unwrap(), said.join("\n"))
    };
    with(&b.pc, "7a", |b| b.tried = Some(Last { at: 1.0, worked: false, partly: false })).unwrap();
    let (words, said) = run();
    assert!(words.contains("1 didn't work") && said.contains("The backup is damaged"), "{words}");
    std::fs::write(passwords(&b.pc), "oh").unwrap();
    assert!(run().1.contains("The file with the passwords of your backups is damaged"));
}

const NEW: &str = r#"[{"time":"2026-12-30T09:00:00.5+01:00","paths":["/home/old/Pictures"],"hostname":"old","id":"aaaaaaaabbbb","short_id":"aaaaaaaa"},
{"time":"2026-12-31T09:00:00Z","tree":"x","paths":["/home/alex/Documents"],"tags":["tux-crew-7a"],"summary":{"total_bytes_processed":2048},"id":"ccccccccdddd"}]"#;

#[test]
fn versions_and_what_they_are() {
    let b = Bench::new(|_, _| (0, format!("reading repository password from stdin\n{}", NEW.replace('\n', ""))));
    let one = b.listed();
    let of = |b: &Bench, one: &Sealed| versions(&b.pc, one, &password(), &mut vec![], &Stopper::default());
    let all = of(&b, &one).unwrap();
    assert_eq!((&all[0].id[..], all[0].own, all[0].bytes, all[1].own), ("ccccccccdddd", true, Some(2048), false));
    assert_eq!(all[1].at, text::utc("2026-12-30T08:00:00Z").unwrap());
    assert!(all[0].words().ends_with("(cccccccc), 2 KB"), "{}", all[0].words());
    assert!(all[1].words().ends_with("(aaaaaaaa), made by another PC or program, of /home/old/Pictures"));
    // all of them are one line, which comes in pieces when it is very long
    let said = |parts: &[&str]| list_in(&parts.iter().map(|part| part.to_string()).collect::<Vec<_>>());
    let whole = said(&["reading", NEW.split_once('\n').unwrap().0, NEW.split_once('\n').unwrap().1, "and more"]).unwrap();
    assert_eq!(whole.as_array().unwrap().len(), 2);
    assert_eq!((said(&["reading", "[{"]), said(&["Fatal: no"]), said(&["null"])), (None, None, Some(Value::Null)));
    let none = Bench::new(|_, _| (0, "null".into()));
    assert_eq!(of(&none, &none.listed()), Ok(vec![]));
    let wrong = Bench::new(|_, _| (1, "Fatal: wrong password or no key found".into()));
    assert_eq!(of(&wrong, &wrong.listed()).unwrap_err().code, ended::LOCKED);
    let far = Sealed { to: Place::Computer("me@nas".into(), "x".into()), ..b.one() };
    let shut = Bench::new(|_, _| (1, "subprocess ssh: me@nas: Permission denied (publickey).\nFatal: unable to open repository".into()));
    let (code, _, said) = ended(&shut.pc, |pc, emit, stopper| versions(pc, &far, &password(), emit, stopper).unwrap_err());
    assert_eq!((code, said.last().unwrap().contains("ssh-copy-id me@nas")), (ended::FAILED, true));
}

#[test]
fn a_file_is_looked_for() {
    let b = Bench::new(|_, before| {
        (0, if before == 0 { "Found matching entries in snapshot aaaaaaaa\n/home/alex/letter.odt".into() } else { String::new() })
    });
    let one = b.listed();
    let go = |name: &str| ended(&b.pc, |pc, emit, stopper| find(pc, &one, &password(), name, emit, stopper));
    assert_eq!(
        go("letter"),
        (ended::DONE, String::new(), vec!["Found matching entries in snapshot aaaaaaaa".into(), "/home/alex/letter.odt".into()])
    );
    assert!(go("*.odt").1.contains("No version"));
    go("a[1]");
    assert_eq!(b.asked(), ["find --ignore-case -- *letter*", "find --ignore-case -- *.odt", "find --ignore-case -- *a\\[1\\]*"]);
    // versions have the real paths, and the whole ones
    std::fs::create_dir(b.home.path("Real")).unwrap();
    symlink(b.home.path("Real"), b.home.path("Link")).unwrap();
    let home = real_path(&b.pc.home).display().to_string();
    go("~/Link/a.odt");
    go("~/Link");
    assert_eq!(b.asked(), [format!("find --ignore-case -- {home}/Real/a.odt"), format!("find --ignore-case -- {home}/Link {home}/Real")]);
}

#[test]
fn brackets_in_a_name() {
    for (word, wanted) in [
        ("a [1]*", "a [1]*"),
        ("[a-z]?[^x]", "[a-z]?[^x]"),
        ("a [draft", "a \\[draft"),
        ("[]", "\\[]"),
        ("[a-]", "\\[a-]"),
        ("[-a]", "\\[-a]"),
        ("[a-c-e]", "\\[a-c-e]"),
        ("[a] [b", "\\[a] \\[b"),
        ("plain", "plain"),
    ] {
        assert_eq!(pattern(word), wanted);
    }
}

fn version(b: &Bench) -> Version {
    let paths = vec![b.home.path("Documents").to_string_lossy().into_owned()];
    Version { id: "ccccccccdddd".into(), at: 0.0, paths, own: true, bytes: None }
}

/// What restic does for "restore": it puts the file below its whole path.
fn bring(words: &[&str], file: &Path, text: &str) {
    let to = Path::new(words[3]).join(file.strip_prefix("/").unwrap());
    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
    std::fs::write(to, text).unwrap();
}

#[test]
fn files_come_back() {
    let old = Arc::new(Mutex::new(PathBuf::new()));
    let (path, code) = (old.clone(), Arc::new(Mutex::new((0, true))));
    let how = code.clone();
    let b = Bench::new(move |words, _| {
        let (code, some) = *how.lock().unwrap();
        if some {
            bring(words, &path.lock().unwrap(), "Dear you");
        }
        (code, String::new())
    });
    *old.lock().unwrap() = b.home.path("Documents/letter.odt");
    let one = b.listed();
    let new = new_folder(&b.pc, &one);
    assert!(new.file_name().unwrap().to_string_lossy().starts_with("Papers, restored 20"));
    let go = |only: &str| ended(&b.pc, |pc, emit, stopper| restore(pc, &one, &password(), &version(&b), only, &new, emit, stopper));
    let (end, _, said) = go("");
    assert_eq!((end, b.asked()), (ended::DONE, vec![format!("restore ccccccccdddd --target {}", new.display())]));
    assert!(said.last().unwrap().contains("is in"));
    // not below the whole old path
    assert_eq!(std::fs::read_to_string(new.join("Documents/letter.odt")).unwrap(), "Dear you");
    assert_eq!(std::fs::read_dir(&new).unwrap().count(), 1);
    assert_eq!(new.metadata().unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(go("").0, ended::FAILED, "this folder is there already");
    assert!(b.asked().is_empty() && new.join("Documents/letter.odt").exists());

    // only some
    files::remove_made(&new).unwrap();
    *code.lock().unwrap() = (0, false);
    let (end, words, _) = go("~/Documents/a [1]");
    assert_eq!((end, words.contains("no such file"), new.exists()), (ended::FAILED, true, false));
    let path = b.home.path("Documents").display().to_string();
    assert!(b.asked()[0].ends_with(&format!("--include={path}/a [1] --include={path}/a \\[1\\]")));
    go("*.odt");
    assert!(b.asked()[0].ends_with("--include=*.odt --include=\\*.odt"));
    go("a [draft");
    assert!(b.asked()[0].ends_with(&format!("{} --include=a \\[draft", new.display())), "restic takes nothing with a bracket that isn't closed");
    // a part of it is damaged
    *code.lock().unwrap() = (1, true);
    let (end, words, said) = go("");
    assert_eq!((end, words.contains("Not everything")), (ended::PARTLY, true));
    assert!(said.last().unwrap().contains("came back") && new.join("Documents/letter.odt").exists());
    files::remove_made(&new).unwrap();
    *code.lock().unwrap() = (1, false);
    assert_eq!((go("").0, new.exists()), (ended::FAILED, false));
}

#[test]
fn an_empty_folder_comes_back() {
    let code = Arc::new(Mutex::new(0));
    let how = code.clone();
    let b = Bench::new(move |words, _| {
        std::fs::create_dir_all(Path::new(words[3]).join("home/alex/Empty")).unwrap();
        (*how.lock().unwrap(), String::new())
    });
    let one = b.listed();
    let new = new_folder(&b.pc, &one);
    let go = || ended(&b.pc, |pc, emit, stopper| restore(pc, &one, &password(), &version(&b), "Empty", &new, emit, stopper)).0;
    assert_eq!((go(), new.join("home/alex/Empty").is_dir()), (ended::DONE, true));
    files::remove_made(&new).unwrap();
    *code.lock().unwrap() = 1;
    assert_eq!((go(), new.exists()), (ended::FAILED, false), "it was only the way to a file");
}

/// Somebody else can have made a version at a place that several use.
#[test]
fn a_link_in_what_came_back() {
    let b = Bench::fine();
    let new = b.home.path("new");
    std::fs::create_dir_all(new.join("home")).unwrap();
    symlink(&b.pc.home, new.join("home/alex")).unwrap();
    lift(&new, &["/home/alex/Documents".into()]);
    assert!(b.home.path("Documents/letter.odt").exists() && !new.join("Documents").exists());
}

#[test]
fn folders_come_to_the_top() {
    let b = Bench::fine();
    let new = b.home.path("new");
    for name in ["home/alex/Music/a", "home/alex/home/b", "srv/c", "data/Music/d", "home/alex/.hidden"] {
        b.home.put(&format!("new/{name}"), "x");
    }
    lift(&new, &["/home/alex/Music", "/home/alex/home", "/srv", "/data/Music", "/", "/not/there"].map(String::from));
    for name in ["Music/a", "home/alex/home/b", "srv/c", "data/Music/d", "home/alex/.hidden"] {
        assert!(new.join(name).exists(), "{name}");
    }
    assert!(!new.join("home/alex/Music").exists());
}

#[test]
fn folders_on_the_way_that_nobody_may_write_to() {
    let b = Bench::fine();
    b.home.put("new/home/alex/Music/a", "x");
    let new = b.home.path("new");
    for folder in ["home/alex", "home"] {
        std::fs::set_permissions(new.join(folder), std::fs::Permissions::from_mode(0o555)).unwrap();
    }
    lift(&new, &["/home/alex/Music".into()]);
    assert!(new.join("Music/a").exists() && !new.join("home").exists());
}

/// A restic with these files in it.
fn trial(files: &[(&str, &str)], check: (i32, &'static str), restored: i32) -> Bench {
    trial_until(files, check, restored, "")
}

/// unplugged: the drive goes away while restic does this.
fn trial_until(files: &[(&str, &str)], check: (i32, &'static str), restored: i32, unplugged: &'static str) -> Bench {
    let files: Vec<(String, String)> = files.iter().map(|(name, text)| (name.to_string(), text.to_string())).collect();
    let home: Arc<Mutex<PathBuf>> = Arc::default();
    let at = home.clone();
    let b = Bench::new(move |words, _| {
        let home = at.lock().unwrap().clone();
        if words[0] == unplugged {
            std::fs::remove_file(home.join("drive").join(LEAF).join("config")).unwrap();
        }
        match words[0] {
            "snapshots" => (0, NEW.replace('\n', "")),
            "check" => (check.0, check.1.into()),
            "ls" => {
                let row = |(name, text): &(String, String)| json!({"type": "file", "path": home.join(name), "size": text.len()}).to_string();
                let rows: Vec<String> = files.iter().map(row).collect();
                (0, format!("{{\"struct_type\":\"snapshot\"}}\n{{\"type\":\"dir\",\"path\":\"/home\"}}\n{}", rows.join("\n")))
            }
            "restore" => {
                for (name, text) in files.iter().filter(|(name, text)| !name.contains("lost") && !text.is_empty()) {
                    assert!(words.contains(&&*format!("--include={}", home.join(name).display())), "{words:?}");
                    bring(words, &home.join(name), text);
                    let back = Path::new(words[3]).join(home.join(name).strip_prefix("/").unwrap());
                    if let Ok(old) = home.join(name).metadata() {
                        std::fs::File::options().write(true).open(&back).unwrap().set_modified(old.modified().unwrap()).unwrap();
                    }
                }
                (restored, String::new())
            }
            _ => (0, String::new()),
        }
    });
    *home.lock().unwrap() = b.pc.home.clone();
    b.home.put("Documents/b", "second");
    b.listed();
    b
}

fn tried(b: &Bench, all: bool) -> (i32, String, Vec<String>) {
    let end = ended(&b.pc, |pc, emit, stopper| try_it(pc, &b.now(), &password(), all, emit, stopper));
    assert!(!b.home.path(".cache/tux-crew/trial").exists(), "nothing stays behind");
    end
}

#[test]
fn a_trial_that_goes_well() {
    let b = trial(
        &[("Documents/letter.odt", "Dear you"), ("Documents/b", "second"), ("Documents/gone", "was here"), ("empty", "")],
        (0, "no errors were found"),
        0,
    );
    let (code, words, said) = tried(&b, false);
    assert_eq!((code, &words[..]), (ended::DONE, "3 of 3 files came back as they were"));
    assert!(said.contains(&"2 files came back and are the same as the ones here.".to_string()), "{said:?}");
    assert!(said.contains(&"1 more came back whole. The one here was changed or deleted since then.".to_string()));
    let asked = b.asked();
    assert_eq!((&asked[1][..], &asked[2][..]), ("check", "ls --json ccccccccdddd"));
    assert!(b.now().tried.is_some_and(|one| one.worked));
    tried(&b, true);
    assert_eq!(b.asked()[1], "check --read-data");
}

#[test]
fn a_trial_that_finds_something() {
    // this one never comes back
    let b = trial(&[("Documents/letter.odt", "Dear you"), ("Documents/lost", "x")], (0, ""), 0);
    let (code, words, said) = tried(&b, false);
    assert_eq!((code, words.contains("damaged")), (ended::FAILED, true));
    assert!(said.iter().any(|line| line.contains("didn't come back") && line.ends_with("/Documents/lost")));
    assert!(b.now().tried.is_some_and(|one| !one.worked));
    // one of the two drives has lost something
    let b = trial(&[("Documents/b", "sicond")], (0, ""), 0);
    let (code, words, said) = tried(&b, false);
    assert_eq!((code, words.contains("failing")), (ended::PARTLY, true));
    assert!(said.iter().any(|line| line.contains("not the same content")));
    assert!(b.now().tried.is_some_and(|one| one.partly && !one.worked) && !b.now().is_broken());
    // restic itself says so
    let b = trial(&[("Documents/b", "second")], (1, "Fatal: repository contains errors"), 0);
    let (code, words, _) = tried(&b, false);
    assert_eq!((code, words.contains("damaged"), b.asked().len()), (ended::FAILED, true, 2));
    assert!(b.now().tried.is_some_and(|one| !one.worked));
    // the same is said about a drive that was unplugged meanwhile
    for (check, restored, cut) in [((1, "Fatal: repository contains errors"), 0, "check"), ((0, ""), 1, "restore")] {
        let b = trial_until(&[("Documents/b", "second"), ("Documents/lost", "x")], check, restored, cut);
        let (code, words, said) = tried(&b, false);
        assert_eq!((code, words.contains("says nothing"), b.now().tried), (ended::FAILED, true, None), "{said:?}");
        assert!(said.last().unwrap().contains("Is the drive connected?") && !said.join("\n").contains("didn't come back"));
    }
    // a server that doesn't answer says nothing about the backup
    let b = trial(&[("Documents/b", "second")], (1, "Fatal: connection reset by peer"), 0);
    assert_eq!((tried(&b, false).0, b.now().tried), (ended::FAILED, None));
    // and without a version there is nothing to try
    let b = Bench::new(|_, _| (0, "[]".into()));
    b.listed();
    assert!(tried(&b, false).1.contains("no version yet"));
}

#[test]
fn a_few_out_of_many() {
    let mut draw = Draw::new(1_798_761_600.5);
    for n in 0..5000 {
        draw.hear(&json!({"type": "file", "path": format!("/a/{n}"), "size": 1000}).to_string());
    }
    for bad in [
        json!({"type": "file", "path": "/a/\u{fffd}", "size": 5}),
        json!({"type": "file", "path": "/a/big", "size": LARGEST + 1}),
        json!({"type": "symlink", "path": "/l", "size": 5}),
    ] {
        draw.hear(&bad.to_string());
    }
    draw.hear("not json");
    assert_eq!((draw.seen, draw.chosen.len()), (5000, SAMPLE));
    let late = draw.chosen.iter().filter(|one| one.path[3..].parse::<usize>().unwrap() >= 2500).count();
    assert!((4..=21).contains(&late), "{late} are from the second half");
    assert_eq!(draw.take(3500).len(), 3);
}

/// Everybody can see the words of a command, and the plain copies can be read by anyone.
#[test]
fn the_password_stays_in_the_pipe() {
    let b = trial(&[("Documents/letter.odt", "Dear you")], (0, ""), 0);
    let one = b.now();
    remember(&b.pc, &one.id, Some(&password())).unwrap();
    let said = [
        ended(&b.pc, |pc, emit, stopper| run(pc, &one, &password(), emit, stopper)).2,
        tried(&b, true).2,
        ended(&b.pc, |pc, emit, stopper| find(pc, &one, &password(), "x", emit, stopper)).2,
    ];
    assert!(!format!("{said:?} {:?}", b.asked()).contains(WORDS));
    assert!(!std::fs::read_to_string(file(&b.pc)).unwrap().contains(WORDS));
    assert!(alone(&b.pc.clone().with_env("RESTIC_PASSWORD_FILE", "/x")).env("RESTIC_PASSWORD_FILE").is_none());
}
