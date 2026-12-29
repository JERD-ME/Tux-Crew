// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Backups, with real folders and a stand-in for rsync and rclone.

mod common;

use common::{Rig, rig_with};
use crew::copies::{self, Gone, Place};
use crew::pc::Pc;

/// Says what it would copy, and that it did.
fn tools(pc: Pc) -> Pc {
    pc.answers(|cmd| match cmd {
        ["dnf"] | ["rsync"] | ["rclone"] => Some((0, String::new())),
        ["rclone", .., "listremotes"] => Some((0, "drive:\nmy nas:\n".into())),
        ["rsync", ..] if cmd.contains(&"--dry-run") => {
            let gone = if cmd.contains(&"--delete") { "*deleting  |0|old\n" } else { "" };
            Some((0, format!("{gone}>f+++++++++|2000|a\n>f.st......|1000|b\nNumber of files: 4 (reg: 3, dir: 1)\n")))
        }
        ["rsync", .., to] => Some((0, format!("copied to {}", to.rsplit_once("home").map_or(*to, |(_, rest)| rest)))),
        _ => None,
    })
}

fn open() -> Rig {
    let mut rig = rig_with(
        |pc| {
            for folder in ["Documents", "drive/Documents"] {
                std::fs::create_dir_all(pc.home.join(folder)).unwrap();
            }
            std::fs::write(pc.home.join("Documents/a"), "a").unwrap();
            tools(pc)
        },
        1120.0,
        1000.0,
    );
    rig.app().go_to("BACKUPS");
    rig.read("the page has looked", |_| true);
    rig
}

/// Chooses a folder of the home folder in the picker.
fn choose(rig: &mut Rig, folder: &str) {
    rig.until("the picker is there", |app| !app.sheets.is_empty());
    let path = rig.pc.home.join(folder).display().to_string();
    rig.frames(20);
    rig.write("Folder", &path);
    rig.key(egui::Key::Enter);
    for _ in 0..200 {
        if rig.sees("There is nothing to choose in this folder.") || rig.sees("Documents/") && rig.can_use("Choose") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        rig.frames(1);
    }
    rig.press("Choose");
}

#[test]
fn a_new_one_and_a_run() {
    let mut rig = open();
    assert!(rig.sees("There is no backup yet. The buttons below make one."));
    rig.press("New, to a drive…");
    choose(&mut rig, "Documents");
    choose(&mut rig, "drive");
    rig.until("the fields are there", |app| app.sheets.is_empty());
    rig.frames(4);
    assert!(rig.sees("Copy ~/Documents to ~/drive/Documents"));
    rig.write("Name", "Papers");
    rig.write("Leave out", "!x");
    rig.press("Add it to the list");
    assert!(rig.sees("\"!x\" can't be left out by this field."));
    rig.write("Leave out", "*.iso");
    rig.picture("backups-new");
    rig.press("Add it to the list");
    rig.read("it is in the list", |lines| lines.iter().any(|l| l == "Papers, ~/Documents, ~/drive/Documents, Never"));

    rig.choose("Papers, ");
    rig.press("What would change?");
    rig.idle();
    let out = rig.output();
    assert!(
        out.contains("+ a") && out.contains("~ b") && out.contains("- old") && out.contains("1 new file, 1 changed file, 1 that is gone here"),
        "{out}"
    );
    rig.press("Back up now…");
    rig.asks("Back up Papers?");
    rig.picture("backups");
    assert!(rig.output().contains("There is a folder with this name there already"), "{}", rig.output());
    rig.answer("y");
    rig.read("it has run", |lines| lines.iter().any(|l| l.starts_with("Papers, ") && !l.ends_with("Never")));
    rig.idle();
    assert!(rig.output().contains("copied to"), "{}", rig.output());
    assert!(copies::load(&rig.pc).unwrap()[0].good.is_some());

    rig.choose("Papers, ");
    rig.press("Bring files back…");
    rig.frames(20);
    rig.press("Go on");
    rig.asks("Bring Papers back?");
    assert!(rig.output().contains("comes into the new folder ~/Documents, restored "), "{}", rig.output());
    rig.answer("n");
    rig.press("Take off the list…");
    rig.asks("Take Papers off the list?");
    rig.answer("y");
    rig.read("it is gone", |lines| lines.is_empty());
    assert!(rig.pc.home.join("drive/Documents").is_dir());
}

#[test]
fn to_a_cloud_and_changed() {
    let mut rig = open();
    rig.press("New, to a cloud…");
    choose(&mut rig, "Documents");
    rig.until("the fields are there", |app| app.sheets.is_empty());
    rig.frames(4);
    rig.take("Storage", "my nas");
    rig.press("Add it to the list");
    rig.read("it is in the list", |lines| lines.iter().any(|l| l == "Documents, ~/Documents, my nas:backup/Documents, Never"));
    rig.choose("Documents, ");
    assert!(!rig.can_use("Open the copy"));
    rig.press("Change…");
    rig.write("Name", " ");
    rig.press("Save");
    rig.until_sees("Give it a name.");
    rig.write("Name", "Far away");
    rig.take("Files that you change or delete", "Delete and replace them, an exact copy");
    rig.press("Save");
    rig.read("it has changed", |lines| lines.iter().any(|l| l.starts_with("Far away, ")));
    let b = &copies::load(&rig.pc).unwrap()[0];
    assert_eq!((b.gone, &b.to), (Gone::Follows, &Place::Cloud("my nas".into(), "backup".into())));
}

/// Nobody is asked before a scheduled run.
#[test]
fn an_exact_copy_that_is_on_the_schedule() {
    let mut rig = open();
    let mine = rig.pc.home.join(".config/tux-crew/schedule.json");
    std::fs::create_dir_all(mine.parent().unwrap()).unwrap();
    std::fs::write(&mine, r#"{"time": "12:00", "often": {"backups": "daily"}}"#).unwrap();
    rig.press("New, to a cloud…");
    choose(&mut rig, "Documents");
    rig.until("the fields are there", |app| app.sheets.is_empty());
    rig.frames(4);
    rig.take("Files that you change or delete", "Delete and replace them, an exact copy");
    rig.press("Add it to the list");
    rig.asks("Add Documents?");
    assert!(rig.warned("Your backups are on the schedule."), "{}", rig.output());
    rig.answer("n");
    assert!(copies::load(&rig.pc).unwrap().is_empty());
}

#[test]
fn all_of_them_say_first_what_will_happen() {
    let mut rig = open();
    let one = |id: &str, name: &str, gone, clean| copies::Backup {
        id: id.into(),
        name: name.into(),
        from: rig.pc.home.join("Documents"),
        to: Place::Folder(rig.pc.home.join(if id == "1" { "drive" } else { "other" })),
        gone,
        skip: vec![],
        no_caches: true,
        last: None,
        good: None,
        marked: clean,
        through: clean,
        clean,
        inside: vec![],
    };
    std::fs::create_dir_all(rig.pc.home.join("other")).unwrap();
    std::fs::write(rig.pc.home.join("drive/.tux-crew-backup"), "").unwrap();
    for b in [one("1", "Known", Gone::Follows, true), one("2", "Foreign", Gone::Follows, false)] {
        copies::put(&rig.pc, b).unwrap();
    }
    rig.press("Rescan");
    rig.read("both are there", |_| true);
    rig.press("Back up all…");
    rig.asks("Make your backups?");
    let said = rig.output();
    assert!(said.contains("What is deleted from the copy can't be brought back."), "{said}");
    assert!(said.contains("with other files in it, so it waits for you") && !said.contains("copied to"), "{said}");
    rig.answer("y");
    rig.idle();
    let said = rig.output();
    assert!(said.contains("copied to") && said.contains("1 backup is up to date, 1 needs you"), "{said}");
}
