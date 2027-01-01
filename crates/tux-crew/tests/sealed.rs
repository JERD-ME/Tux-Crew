// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view for encrypted backups, with real folders and a stand-in for restic.

mod common;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use common::{Rig, rig_with};
use crew::pc::Pc;
use crew::sealed::{self, Keep};

const WORDS: &str = "correct horse battery";
const OTHER: &str = "staple in the rain";

struct Bench {
    rig: Rig,
    /// What restic was asked to do.
    asked: Arc<Mutex<Vec<String>>>,
    /// The password isn't the right one.
    wrong: Arc<AtomicBool>,
}

/// Behaves as restic does, for one folder with one letter in it.
fn restic(pc: Pc, asked: Arc<Mutex<Vec<String>>>, wrong: Arc<AtomicBool>) -> Pc {
    let letter = pc.home.join("Documents/letter.odt");
    let home = pc.home.display().to_string();
    let tag = Mutex::new("none".to_string());
    pc.answers(move |cmd| match cmd {
        ["dnf"] | ["have", "restic" | "rclone" | "rsync"] => Some((0, String::new())),
        ["rclone", .., "listremotes"] => Some((0, "drive:\n".into())),
        ["restic", "-r", place, words @ ..] => {
            asked.lock().unwrap().push(words.join(" ").replace(&home, "~"));
            if wrong.load(Ordering::Relaxed) {
                return Some((12, "Fatal: wrong password or no key found".into()));
            }
            Some(match words[0] {
                "init" => {
                    std::fs::create_dir_all(Path::new(place).join("data")).unwrap();
                    std::fs::create_dir_all(Path::new(place).join("keys")).unwrap();
                    std::fs::write(Path::new(place).join("config"), "x").unwrap();
                    (0, "created restic repository".into())
                }
                "backup" => {
                    *tag.lock().unwrap() = words[2].into();
                    (0, "snapshot aaaaaaaa saved".into())
                }
                "snapshots" => {
                    let path = letter.parent().unwrap().display();
                    let tag = tag.lock().unwrap();
                    let one = |time: &str, id: &str| format!(r#"{{"time":"{time}","paths":["{path}"],"tags":["{tag}"],"id":"{id}"}}"#);
                    (0, format!("[{},{}]", one("2026-12-30T09:00:00Z", "aaaaaaaabbbb"), one("2026-12-31T09:00:00Z", "ccccccccdddd")))
                }
                "ls" => (0, format!(r#"{{"type":"file","path":"{}","size":8}}"#, letter.display())),
                "find" => (0, format!("Found matching entries in snapshot aaaaaaaa\n{}", letter.display())),
                "restore" => {
                    let to = Path::new(words[3]).join(letter.strip_prefix("/").unwrap());
                    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
                    std::fs::copy(&letter, &to).unwrap();
                    std::fs::File::options().write(true).open(to).unwrap().set_modified(letter.metadata().unwrap().modified().unwrap()).unwrap();
                    (0, "restored".into())
                }
                _ => (0, String::new()),
            })
        }
        _ => None,
    })
}

fn open() -> Bench {
    let (asked, wrong): (Arc<Mutex<Vec<String>>>, Arc<AtomicBool>) = Default::default();
    let (heard, other) = (asked.clone(), wrong.clone());
    let mut rig = rig_with(
        |pc| {
            for folder in ["Documents", "Music", "drive/Documents"] {
                std::fs::create_dir_all(pc.home.join(folder)).unwrap();
            }
            std::fs::write(pc.home.join("Documents/letter.odt"), "Dear you").unwrap();
            restic(pc, heard, other)
        },
        1120.0,
        1000.0,
    );
    rig.app().go_to("ENCRYPTED BACKUPS");
    rig.read("the page has looked", |_| true);
    Bench { rig, asked, wrong }
}

const ASK: &str = "Ask me for the password";
const KEEP: &str = "Remember the password on this PC, so the schedule can use it";

impl Bench {
    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }

    /// Makes one of Documents on the drive.
    fn make(&mut self, name: &str, next_time: &str) {
        self.make_in("drive", name, next_time);
    }

    fn make_in(&mut self, folder: &str, name: &str, next_time: &str) {
        let rig = &mut self.rig;
        rig.press("New, to a drive…");
        rig.pick("Documents");
        rig.pick(folder);
        rig.until("the fields are there", |app| app.sheets.is_empty());
        rig.frames(4);
        rig.write("Name", name);
        rig.write("Password", WORDS);
        rig.write("The same once more", OTHER);
        rig.take("Next time", next_time);
        rig.picture("sealed-new");
        rig.press("Make it…");
        rig.until_sees("The two passwords aren't the same.");
        rig.write("The same once more", WORDS);
        rig.press("Make it…");
        rig.asks(&format!("Make the encrypted backup {name}?"));
        assert!(rig.output().contains("Without it, nobody can open the backup any more"), "{}", rig.output());
        rig.answer("y");
        rig.read("it is in the list", |lines| lines.iter().any(|l| l.starts_with(&format!("{name}, "))));
        rig.idle();
    }

    /// What the line of Papers says.
    fn line(&self) -> String {
        self.rig.lines().into_iter().find(|l| l.starts_with("Papers, ")).unwrap_or_default()
    }
}

#[test]
fn a_new_one_a_run_and_a_trial() {
    let mut b = open();
    assert!(b.rig.sees("There is no encrypted backup yet. The buttons below make one."));
    b.make("Papers", ASK);
    assert_eq!((b.line(), b.asked()), ("Papers, ~/Documents, ~/drive/Encrypted backup, Never, Never".into(), vec!["init".to_string()]));
    assert!(sealed::remembered(&b.rig.pc, &sealed::load(&b.rig.pc).unwrap()[0].id).is_none());

    // the password that was just typed is still known
    b.rig.choose("Papers, ");
    b.rig.press("Back up now…");
    b.rig.asks("Back up Papers?");
    assert!(b.rig.output().contains("Older versions are deleted, except for these"), "{}", b.rig.output());
    b.rig.answer("y");
    b.rig.read("it has run", |lines| lines.iter().any(|l| l.starts_with("Papers, ") && !l.ends_with("Never, Never")));
    b.rig.idle();
    let asked = b.asked();
    assert!(asked[0].starts_with("backup ") && asked[1].starts_with("forget "), "{asked:?}");

    b.rig.choose("Papers, ");
    assert!(b.rig.sees("Nobody has tried yet whether files come back. \"Can it be restored?…\" does that."));
    b.rig.picture("sealed");
    b.rig.press("Can it be restored?…");
    b.rig.take("How much", "Read every byte of it, and bring some files back");
    b.rig.press("Try it");
    b.rig.read("it was tried", |lines| lines.iter().any(|l| l.starts_with("Papers, ") && !l.ends_with("Never")));
    b.rig.idle();
    assert!(b.rig.output().contains("1 file came back and is the same as the one here."), "{}", b.rig.output());
    assert!(b.asked().iter().any(|cmd| cmd == "check --read-data"));
    assert!(b.rig.keeps_unseen(&[WORDS, OTHER]) > 0);
}

#[test]
fn a_file_comes_back() {
    let mut b = open();
    b.make("Papers", KEEP);
    b.rig.choose("Papers, ");
    b.rig.press("Find a file…");
    b.rig.press("Find");
    b.rig.until_sees("Write a name, or a part of it.");
    b.rig.write("Name", "letter");
    b.rig.press("Find");
    b.rig.until("it is found", |app| app.bridge.free());
    b.rig.frames(4);
    assert!(b.rig.output().contains("letter.odt"), "{}", b.rig.output());

    b.rig.choose("Papers, ");
    b.rig.press("Bring files back…");
    b.rig.until_sees("Bring files of Papers back");
    b.rig.write("Only this file or folder", "letter.odt");
    b.rig.picture("sealed-back");
    b.rig.press("Go on");
    b.rig.asks("Bring files of Papers back?");
    let out = b.rig.output();
    assert!(out.contains("letter.odt comes into the new folder ~/Papers, restored 20") && out.contains("(cccccccc)"), "{out}");
    b.rig.answer("y");
    b.rig.idle();
    let back =
        std::fs::read_dir(&b.rig.pc.home).unwrap().flatten().find(|e| e.file_name().to_string_lossy().starts_with("Papers, restored ")).unwrap();
    assert_eq!(std::fs::read_to_string(back.path().join("Documents/letter.odt")).unwrap(), "Dear you");
    assert!(b.asked().last().unwrap().starts_with("restore ccccccccdddd "));
}

#[test]
fn a_password_that_is_not_right_any_more() {
    let mut b = open();
    b.make("Papers", KEEP);
    let id = sealed::load(&b.rig.pc).unwrap()[0].id.clone();
    assert!(sealed::remembered(&b.rig.pc, &id).is_some());
    b.wrong.store(true, Ordering::Relaxed);
    b.rig.choose("Papers, ");
    b.rig.press("Back up now…");
    b.rig.asks("Back up Papers?");
    b.rig.answer("y");
    b.rig.until("it was refused", |app| app.bridge.free());
    assert!(b.rig.output().contains("This isn't the password of this backup."), "{}", b.rig.output());
    assert!(sealed::remembered(&b.rig.pc, &id).is_some(), "it can be another drive, or one that is failing");

    // it is asked for, and then the button does what it is for
    b.wrong.store(false, Ordering::Relaxed);
    b.rig.read("the list is read again", |lines| lines.iter().any(|l| l.starts_with("Papers, ")));
    b.rig.choose("Papers, ");
    b.rig.press("Back up now…");
    b.rig.until_sees("The password of Papers");
    assert!(b.rig.sees("The one that is remembered on this PC didn't open it."));
    b.rig.press("Go on");
    b.rig.until_sees("Type the password first.");
    b.rig.write("Password", OTHER);
    b.rig.press("Go on");
    b.rig.asks("Back up Papers?");
    b.rig.answer("n");
    b.rig.idle();
    // and with the other buttons, their own fields come next
    sealed::remember(&b.rig.pc, &id, None).unwrap();
    b.rig.app().pages.sealed.tool.forget_typed();
    b.rig.press("Find a file…");
    b.rig.until_sees("The password of Papers");
    b.rig.press("Go on");
    b.rig.until_sees("Type the password first.");
    b.rig.write("Password", OTHER);
    b.rig.press("Go on");
    b.rig.until_sees("Find a file in Papers");
    b.rig.write("Name", "letter");
    b.rig.press("Find");
    b.rig.until("it is found", |app| app.bridge.free());
    b.rig.frames(4);
    assert!(b.rig.output().contains("letter.odt"), "{}", b.rig.output());
    assert!(b.rig.keeps_unseen(&[WORDS, OTHER]) > 0);
    // what is in an encrypted backup doesn't get into a file that is open to all
    let mut todo = vec![b.rig.pc.home.join("Documents/maintenance-logs"), crew::names::config(&b.rig.pc)];
    while let Some(path) = todo.pop() {
        if let Ok(inside) = std::fs::read_dir(&path) {
            todo.extend(inside.flatten().map(|entry| entry.path()));
        } else if let Ok(text) = std::fs::read_to_string(&path) {
            assert!(!text.contains("letter"), "{}", path.display());
        }
    }
}

#[test]
fn a_change_and_the_end() {
    let mut b = open();
    b.make("Papers", ASK);
    b.rig.choose("Papers, ");
    b.rig.press("Change…");
    b.rig.write("Name", "Paper");
    b.rig.take("Versions that stay", &Keep::Few.words());
    b.rig.take("Next time", KEEP);
    b.rig.press("Save");
    b.rig.until_sees("Type the password first.");
    // a wrong one would only be noticed when the schedule fails
    b.wrong.store(true, Ordering::Relaxed);
    b.rig.write("The password", OTHER);
    b.rig.press("Save");
    b.rig.until("it was refused", |app| app.bridge.free());
    b.rig.frames(4);
    let id = sealed::load(&b.rig.pc).unwrap()[0].id.clone();
    assert!(sealed::remembered(&b.rig.pc, &id).is_none() && b.rig.output().contains("This isn't the password of this backup."));
    b.wrong.store(false, Ordering::Relaxed);
    b.rig.choose("Papers, ");
    b.rig.press("Change…");
    b.rig.write("Name", "Paper");
    b.rig.take("Versions that stay", &Keep::Few.words());
    b.rig.take("Next time", KEEP);
    b.rig.write("The password", WORDS);
    b.rig.press("Save");
    b.rig.read("it has changed", |lines| lines.iter().any(|l| l.starts_with("Paper, ")));
    let one = sealed::load(&b.rig.pc).unwrap().remove(0);
    assert_eq!((one.keep, sealed::remembered(&b.rig.pc, &one.id).is_some()), (Keep::Few, true));

    // taking it away again is asked, and the one that is there stays without a word
    b.rig.choose("Paper, ");
    b.rig.press("Change…");
    b.rig.press("Save");
    b.rig.read("nothing has changed", |lines| lines.iter().any(|l| l.starts_with("Paper, ")));
    assert!(sealed::remembered(&b.rig.pc, &one.id).is_some());
    b.rig.choose("Paper, ");
    b.rig.press("Change…");
    b.rig.take("Next time", ASK);
    b.rig.press("Save");
    b.rig.asks("Change Paper?");
    assert!(b.rig.output().contains("The app forgets its password, and only you know it then."), "{}", b.rig.output());
    b.rig.answer("n");
    b.rig.idle();
    assert!(sealed::remembered(&b.rig.pc, &one.id).is_some());

    b.rig.choose("Paper, ");
    b.rig.press("Add a folder…");
    b.rig.pick("Music");
    b.rig.read("it has two", |lines| lines.iter().any(|l| l.starts_with("Paper, ~/Documents, ~/Music, ")));

    b.rig.choose("Paper, ");
    b.rig.press("Take off the list…");
    b.rig.asks("Take Paper off the list?");
    assert!(b.rig.output().contains("The app forgets its password, and only you know it then."), "{}", b.rig.output());
    b.rig.answer("y");
    b.rig.read("it is gone", |lines| lines.is_empty());
    assert!(sealed::remembered(&b.rig.pc, &one.id).is_none());
    assert!(b.rig.pc.home.join("drive/Encrypted backup/config").exists());
}

/// The next run of a plain copy would take away what it doesn't know.
#[test]
fn a_plain_copy_to_the_same_place() {
    let mut b = open();
    b.make_in("drive/Documents", "Papers", ASK);
    b.rig.app().go_to("BACKUPS");
    b.rig.read("the page has looked", |_| true);
    b.rig.press("New, to a drive…");
    b.rig.pick("Documents");
    b.rig.pick("drive");
    b.rig.until("the fields are there", |app| app.sheets.is_empty());
    b.rig.frames(4);
    b.rig.press("Add it to the list");
    b.rig.until_sees("Your encrypted backup \"Papers\" is at this place, and the copy would take it away. Choose another place.");
}
