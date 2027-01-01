// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view for sandboxes, with a stand-in for Bubblewrap.

mod common;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use common::{Rig, rig_with};
use crew::boxed::{self, Windows};

type Asked = Arc<Mutex<Vec<String>>>;

/// works: whether Bubblewrap can make a sandbox here.
fn open(works: bool) -> (Rig, Asked) {
    let asked: Asked = Arc::default();
    let heard = asked.clone();
    let mut rig = rig_with(
        |pc| {
            for folder in ["Documents", "Downloads", "Pictures"] {
                std::fs::create_dir_all(pc.home.join(folder)).unwrap();
            }
            std::fs::write(pc.home.join("Downloads/Tool.sh"), "#!/bin/sh\necho hello").unwrap();
            std::fs::write(pc.home.join("Downloads/notes.txt"), "no program").unwrap();
            let home = pc.home.display().to_string();
            pc.put("/run/user/1000/wayland-0", "");
            let runtime = pc.path("/run/user/1000");
            pc.with_env("XDG_RUNTIME_DIR", runtime)
                .with_env("WAYLAND_DISPLAY", "wayland-0")
                .answers(move |cmd| match cmd {
                    ["dnf"] | ["bwrap"] => Some((0, String::new())),
                    _ if cmd.contains(&"bwrap") => {
                        heard.lock().unwrap().push(cmd.join(" ").replace(&home, "~"));
                        let real = cmd[0] == "env";
                        Some(if works { (0, if real { "hello".into() } else { String::new() }) } else { (1, String::new()) })
                    }
                    _ => None,
                })
                .errors(move |cmd| if cmd[0] == "bwrap" && !works { "bwrap: No permissions\n".into() } else { String::new() })
        },
        1120.0,
        1000.0,
    );
    rig.app().go_to("SANDBOXES");
    rig.read("the page has looked", |_| true);
    (rig, asked)
}

fn choose_file(rig: &mut Rig, name: &str) {
    rig.until("the picker is there", |app| !app.sheets.is_empty());
    let path = rig.pc.home.join("Downloads").join(name).display().to_string();
    rig.frames(20);
    rig.write("Folder", &path);
    rig.key(egui::Key::Enter);
    rig.frames(10);
    rig.until_usable("Open");
    rig.press("Open");
    rig.until("the fields are there", |app| app.sheets.is_empty());
    rig.frames(4);
}

#[test]
fn a_new_one_that_says_something() {
    let (mut rig, asked) = open(true);
    assert!(rig.sees("There is no sandbox yet. \"New…\" makes one."));
    rig.press("New…");
    choose_file(&mut rig, "notes.txt");
    rig.press("Make it");
    rig.until_sees("This isn't a program.");
    rig.press("New…");
    choose_file(&mut rig, "Tool.sh");
    assert!(rig.sees("A sandbox for ~/Downloads/Tool.sh"));
    rig.write("Options", "--new \"a");
    rig.press("Make it");
    rig.until_sees("A quotation mark is open in: --new \"a");
    rig.write("Options", "--new \"a b\"");
    rig.press("It may play sound, use the microphone and hear what other programs play");
    rig.picture("sandbox-new");
    rig.press("Make it");
    rig.read("it is in the list", |lines| lines.iter().any(|l| l == "Tool, ~/Downloads/Tool.sh, Windows, sound, Not running"));
    let one = boxed::load(&rig.pc).unwrap().remove(0);
    assert_eq!((one.windows, one.online, one.sound, one.keeps, one.words), (Windows::Wayland, false, true, true, vec!["--new".into(), "a b".into()]));

    asked.lock().unwrap().clear();
    rig.choose("Tool, ");
    rig.press("Start and listen");
    rig.until("it has run", |app| app.bridge.free());
    rig.idle();
    assert!(rig.output().contains("hello"), "{}", rig.output());
    let all = asked.lock().unwrap().clone();
    assert!(all.iter().any(|cmd| cmd.ends_with("/app/Tool.sh --new a b") && !cmd.contains("--share-net")), "{all:?}");

    // one of the user's folders
    rig.choose("Tool, ");
    rig.press("Add a folder…");
    rig.pick("Pictures");
    rig.until("the fields are there", |app| app.sheets.is_empty());
    rig.frames(4);
    assert!(rig.sees("What may Tool do in ~/Pictures?"));
    rig.press("Save");
    rig.read("it has a folder", |lines| lines.iter().any(|l| l == "Tool, ~/Downloads/Tool.sh, Windows, sound, 1 folder, Not running"));
    rig.choose("Tool, ");
    assert!(rig.sees("It can read ~/Pictures. It finds that at /shared/Pictures."));
    assert!(rig.can_use("Start") && !rig.can_use("Stop") && rig.can_use("Add to the app menu") && !rig.can_use("Take out of the app menu"));
    rig.picture("sandbox");
}

#[test]
fn a_change_and_the_end() {
    let (mut rig, _) = open(true);
    rig.press("New…");
    choose_file(&mut rig, "Tool.sh");
    rig.press("Make it");
    rig.read("it is in the list", |lines| lines.iter().any(|l| l.starts_with("Tool, ")));
    rig.choose("Tool, ");
    rig.press("Change…");
    rig.write("Name", "My tool");
    rig.write("It may read and change these", "~/Pictures");
    rig.press("Save");
    rig.until_sees("Write the whole path: ~/Pictures");
    let home = rig.pc.home.display().to_string();
    rig.write("It may read and change these", &home);
    rig.press("Save");
    rig.until_sees("~/ holds your whole home folder, so the program would see all of your files. Choose the folders that it needs.");
    rig.write("It may read and change these", &format!("{home}/Pictures"));
    rig.press("It may go online");
    rig.press("Save");
    rig.read("it has changed", |lines| lines.iter().any(|l| l == "My tool, ~/Downloads/Tool.sh, The network, windows, 1 folder, Not running"));

    let id = boxed::load(&rig.pc).unwrap()[0].id.clone();
    let saved: PathBuf = boxed::home(&rig.pc, &id).join("saved");
    std::fs::create_dir_all(saved.parent().unwrap()).unwrap();
    std::fs::write(&saved, "x").unwrap();
    rig.choose("My tool, ");
    rig.press("Empty its home folder…");
    rig.asks("Empty the home folder of My tool?");
    assert!(rig.warned("Everything that the program has saved is deleted for good"), "{}", rig.output());
    rig.answer("y");
    rig.until("it is empty", |_| !saved.exists());
    rig.idle();
    rig.choose("My tool, ");
    rig.press("Delete…");
    rig.asks("Delete the sandbox My tool?");
    rig.answer("y");
    rig.read("it is gone", |lines| lines.is_empty());
    assert!(!boxed::room(&rig.pc, &id).exists() && rig.pc.home.join("Downloads/Tool.sh").exists());
}

#[test]
fn a_pc_that_allows_none() {
    let (rig, _) = open(false);
    assert!(rig.sees("Bubblewrap can't make a sandbox on this PC: bwrap: No permissions"));
}
