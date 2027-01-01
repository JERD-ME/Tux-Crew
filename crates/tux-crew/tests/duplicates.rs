// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Duplicates, on a made-up disk.

mod common;

use common::{Rig, alive, rig_with};
use crew::pc::Pc;

const MB: usize = 1 << 20;

fn write(pc: &Pc, name: &str, fill: u8, mb: usize) {
    let path = pc.home.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, vec![fill; mb * MB]).unwrap();
}

fn rig(wide: f32) -> Rig {
    let prepare = |pc: Pc| {
        alive(&pc);
        for (name, fill, mb) in [
            ("Videos/holiday.mkv", 1, 3),
            ("Downloads/holiday (1).mkv", 1, 3),
            ("Desktop/holiday.mkv", 1, 3),
            ("Pictures/lake.raw", 2, 2),
            ("Pictures/from the phone/lake.raw", 2, 2),
            ("Documents/other", 3, 2),
        ] {
            write(&pc, name, fill, mb);
        }
        pc
    };
    let mut rig = rig_with(prepare, wide, 800.0);
    rig.app().go_to("DUPLICATES");
    rig.frames(2);
    rig
}

fn seen(rig: &mut Rig, text: &str) {
    for _ in 0..2000 {
        if rig.sees(text) {
            rig.frames(2); // until each line has its place
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        rig.frames(1);
    }
    panic!("never saw {text} among {:?} and {}", rig.buttons(), rig.output());
}

fn there(rig: &Rig, name: &str) -> bool {
    rig.pc.home.join(name).exists()
}

#[test]
fn copies_go_into_the_trash() {
    let mut rig = rig(1120.0);
    assert!(rig.sees("Finds files that are there more than once") && !rig.can_use("Into the Trash…"));
    rig.press("Look in your home folder");
    seen(&mut rig, "8.0 MB more than needed in ~/, among 6 files.");
    assert!(rig.sees(": 3 copies, 3.0 MB each") && rig.sees(": 2 copies, 2.0 MB each"));
    // nothing is ticked to begin with
    assert!(rig.sees("Tick the copies that should go.") && !rig.can_use("Into the Trash…") && !rig.can_use("Untick all"));
    rig.press("~/Downloads/holiday (1).mkv");
    rig.press("~/Desktop/holiday.mkv");
    rig.picture("duplicates");
    assert!(rig.sees("2 files ticked, 6.0 MB") && rig.sees("This one stays") && !rig.can_use("~/Videos/holiday.mkv"));
    // with one of the others back, this one can go
    rig.press("~/Downloads/holiday (1).mkv");
    assert!(rig.can_use("~/Videos/holiday.mkv"));
    rig.press("Into the Trash…");
    rig.asks("Move 1 duplicate into the Trash?");
    rig.answer("n");
    rig.frames(3);
    assert!(there(&rig, "Desktop/holiday.mkv"));
    rig.press("Into the Trash…");
    rig.asks("Move 1 duplicate into the Trash?");
    rig.answer("y");
    rig.idle();
    seen(&mut rig, "5.0 MB more than needed in this list.");
    assert!(!there(&rig, "Desktop/holiday.mkv") && there(&rig, "Videos/holiday.mkv") && there(&rig, "Downloads/holiday (1).mkv"));
    assert!(there(&rig, ".local/share/Trash/files/holiday.mkv"));
    // all at once
    rig.press("Tick all but the oldest");
    assert!(rig.sees("2 files ticked, 5.0 MB"));
    rig.press("Untick all");
    assert!(!rig.can_use("Into the Trash…"));
    rig.press("Tick all but the newest");
    rig.press("Into the Trash…");
    rig.asks("Move 2 duplicates into the Trash?");
    rig.answer("y");
    rig.idle();
    seen(&mut rig, "No duplicates are left in this list.");
    let left = ["Videos/holiday.mkv", "Downloads/holiday (1).mkv", "Pictures/lake.raw", "Pictures/from the phone/lake.raw"];
    assert_eq!(left.iter().filter(|name| there(&rig, name)).count(), 2);
}

#[test]
fn a_folder_can_open() {
    let mut rig = rig(540.0);
    rig.press("Look in your home folder");
    seen(&mut rig, "more than needed");
    rig.press("Open the folder of ~/Videos/holiday.mkv");
    let folder = rig.pc.home.join("Videos").display().to_string();
    assert_eq!(rig.app().bridge.opened, [folder]);
}

#[test]
fn why_nothing_is_looked_for() {
    let mut rig = rig(1120.0);
    let list = rig.pc.config_home().join("tux-crew/backups.json");
    std::fs::create_dir_all(list.parent().unwrap()).unwrap();
    std::fs::write(list, "x").unwrap();
    rig.press("Look in your home folder");
    seen(&mut rig, "It isn't known which files are copies of your backups, so nothing is looked for: the list of backups is damaged");
    assert!(!rig.sees("The list couldn't be read"));
}
