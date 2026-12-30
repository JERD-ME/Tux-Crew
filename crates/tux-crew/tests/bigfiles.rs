// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Big files, on a made-up disk.

mod common;

use std::io::Write;

use common::{Rig, rig_with};
use crew::pc::Pc;
use egui::Key;

fn write(pc: &Pc, name: &str, kib: usize) {
    let path = pc.home.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut file = std::fs::File::create(path).unwrap();
    file.write_all(&vec![b'x'; kib * 1024]).unwrap();
    file.sync_all().unwrap(); // only then its size on the disk is known
}

fn rig(files: &[(&str, usize)], wide: f32) -> Rig {
    let files: Vec<(String, usize)> = files.iter().map(|(n, s)| (n.to_string(), *s)).collect();
    let prepare = move |pc: Pc| {
        files.iter().for_each(|(name, kib)| write(&pc, name, *kib));
        pc
    };
    let mut rig = rig_with(prepare, wide, 800.0);
    rig.app().go_to("BIG FILES");
    rig.frames(2);
    rig
}

const FILES: &[(&str, usize)] =
    &[("films/film.mkv", 9 * 1024), ("films/short.mkv", 2 * 1024), ("backup.tar", 5 * 1024), ("films/notes", 512), ("films/more", 700)];

fn seen(rig: &mut Rig, text: &str) {
    for _ in 0..1000 {
        if rig.sees(text) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        rig.frames(1);
    }
    panic!("never saw {text} among {:?}", rig.buttons());
}

/// The names in the list, from the top.
fn listed(rig: &Rig) -> Vec<String> {
    let all = rig.buttons();
    let from = all.iter().position(|b| b == "Largest files and folders").expect("the list");
    let known = |b: &&String| b.contains(" MB") || ["Largest files", "Folders"].contains(&b.as_str());
    all[from + 1..].iter().filter(known).map(|b| b.split(", ").next().unwrap_or_default().to_string()).collect()
}

fn line(rig: &Rig, name: &str) -> String {
    rig.buttons().into_iter().find(|b| b.starts_with(name)).unwrap_or_else(|| panic!("no {name} among {:?}", rig.buttons()))
}

#[test]
fn files_and_folders() {
    let mut rig = rig(FILES, 1120.0);
    assert!(rig.sees("It only looks: nothing here deletes anything.") && !rig.can_use("Open folder"));
    rig.press("Look in your home folder");
    seen(&mut rig, " files in your home folder.");
    assert_eq!(listed(&rig), ["Largest files", "film.mkv", "backup.tar", "short.mkv", "Folders", "films/"]);
    let film = line(&rig, "film.mkv");
    assert!(film.ends_with(", ~/films"), "{film}");
    rig.picture("big-files");
    rig.press(&film);
    assert!(rig.sees("~/films/film.mkv. Changed "));
    rig.press("Open folder");
    let films = line(&rig, "films/");
    rig.press(&films);
    rig.press("Open folder");
    let folder = rig.pc.home.join("films").display().to_string();
    assert_eq!(rig.app().bridge.opened, [folder.clone(), folder]);
    // a folder opens and closes with the keyboard
    rig.press(&films);
    rig.key(Key::ArrowRight);
    assert_eq!(listed(&rig)[5..], ["films/", "film.mkv", "short.mkv", "Smaller files and folders"]);
    rig.key(Key::ArrowDown);
    rig.key(Key::ArrowDown);
    assert!(rig.sees("~/films/short.mkv. Changed "));
    rig.key(Key::ArrowDown);
    assert!(!rig.can_use("Open folder"), "what is smaller is no file that could be opened");
    rig.key(Key::ArrowLeft);
    rig.key(Key::ArrowLeft);
    assert_eq!(listed(&rig).len(), 6);
    assert!(rig.sees("~/films"));
    // and so does one of the two parts. What was chosen below it stays chosen
    rig.key(Key::Home);
    rig.key(Key::Enter);
    assert_eq!(listed(&rig), ["Largest files", "Folders", "films/"]);
    assert!(rig.pc.home.join("films/film.mkv").exists());
}

#[test]
fn what_is_gone_meanwhile() {
    let mut rig = rig(FILES, 520.0);
    rig.press("Look in your home folder");
    seen(&mut rig, " files in your home folder.");
    std::fs::remove_dir_all(rig.pc.home.join("films")).unwrap();
    let film = line(&rig, "film.mkv");
    assert!(!film.contains("~/films"), "no room for that column");
    rig.press(&film);
    rig.press("Open folder");
    assert!(rig.sees("It is gone. Look again to see what is there now.") && rig.app().bridge.opened.is_empty());
}

#[test]
fn nothing_large() {
    let mut rig = rig(&[("small", 10)], 1120.0);
    rig.press("Look in your home folder");
    seen(&mut rig, "Nothing here is larger than 1 MB.");
    assert!(!rig.can_use("Open folder"));
    // what was left out is said there, too
    let nas = rig.pc.home.join("nas");
    std::fs::create_dir_all(&nas).unwrap();
    rig.pc.put("/proc/self/mountinfo", format!("1 1 0:1 / {} rw - nfs4 server:/x rw\n", nas.display()));
    rig.press("Look in your home folder");
    seen(&mut rig, "Nothing here is larger than 1 MB. Not on this PC's disks, so left out: ~/nas.");
}

#[test]
fn what_is_left_out_is_said() {
    let mut rig = rig(FILES, 1120.0);
    let pc = rig.pc.clone();
    for n in 0..4 {
        std::fs::create_dir_all(pc.path(format!("/mnt/nas{n}"))).unwrap();
    }
    let row = |n: usize| format!("{n} 1 0:{n} / {} rw - nfs4 server:/x rw\n", pc.path(format!("/mnt/nas{n}")).display());
    pc.put("/proc/self/mountinfo", (0..4).map(row).collect::<String>());
    rig.press("Look in the whole PC");
    seen(&mut rig, " files in the whole PC.");
    assert!(rig.sees("Not on this PC's disks, so left out: ") && rig.sees("nas2 and 1 more."));
}

#[test]
fn it_can_be_stopped() {
    let mut rig = rig(&[], 1120.0);
    for n in 0..4000 {
        std::fs::create_dir_all(rig.pc.home.join(format!("many/{}/{n}", n % 50))).unwrap();
    }
    // on a fast PC it can have ended before the button was pressed
    let stopped = (0..50).any(|_| {
        rig.press("Look in the whole PC");
        if rig.can_use("Stop") {
            assert!(!rig.can_use("Look in your home folder") && !rig.can_use("Look in the whole PC"));
            rig.press("Stop");
        }
        for _ in 0..1000 {
            if rig.can_use("Look in the whole PC") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            rig.frames(1);
        }
        rig.sees("Stopped. Shows the largest files and folders.")
    });
    assert!(stopped);
}

#[test]
fn the_map_of_a_disk() {
    let mut rig = rig(FILES, 1120.0);
    assert!(!rig.can_use("How it is shown: As a map"), "there is nothing to draw yet");
    rig.press("Look in your home folder");
    seen(&mut rig, " files in your home folder.");
    rig.press("How it is shown: As a map");
    let (films, backup) = (line(&rig, "films/"), line(&rig, "backup.tar"));
    assert!(films.contains(" MB") && backup.contains(" MB"), "{films} {backup}");
    rig.picture("disk-map");
    // a click on a file says where it is, and that one opens
    rig.press(&backup);
    assert!(rig.sees("~/backup.tar. Changed "));
    // a click on a folder goes into it
    rig.press(&films);
    assert!(line(&rig, "film.mkv").contains(" MB") && !rig.buttons().contains(&backup));
    assert!(rig.sees("~/films"));
    rig.press("Open folder");
    let folder = rig.pc.home.join("films").display().to_string();
    assert_eq!(rig.app().bridge.opened, [folder]);
    rig.press("Up");
    assert!(rig.buttons().contains(&backup) && !rig.can_use("Up"));
    // the way there leads back too
    rig.press(&films);
    rig.press("Show ~");
    assert!(rig.buttons().contains(&backup));
    // the list is still as it was
    rig.press("How it is shown: As a list");
    assert_eq!(listed(&rig).len(), 6);
}
