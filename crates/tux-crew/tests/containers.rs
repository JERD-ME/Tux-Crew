// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What Docker, Podman and Distrobox keep: the page on a made-up PC. Its programs only answer, nothing is deleted.

mod common;

use std::sync::{Arc, Mutex};

use common::{Rig, rig, rig_with};
use crew::containers::{LOOK, samples};

type Said = Vec<(String, i32, String)>;

/// The programs that answer, and what else they were told.
fn page(said: Said, wide: f32, high: f32) -> (Rig, Arc<Mutex<Vec<String>>>) {
    let told = Arc::new(Mutex::new(vec![]));
    let heard = told.clone();
    let mut rig = rig_with(
        |pc| {
            common::alive(&pc);
            std::fs::create_dir_all(pc.data_home().join("containers/storage")).unwrap();
            pc.answers(move |cmd| {
                let whole = cmd.join(" ");
                let fits = |words: &str| if words.contains(' ') { whole.starts_with(words) } else { whole == words };
                let found = said.iter().filter(|(words, ..)| fits(words)).max_by_key(|(words, ..)| words.len());
                let found = found.map(|(_, code, out)| (*code, out.clone()));
                if found.is_none() && ["podman", "docker"].contains(&cmd[0]) && cmd.contains(&"rm") {
                    heard.lock().unwrap().push(whole);
                    return Some((0, String::new()));
                }
                found
            })
        },
        wide,
        high,
    );
    rig.app().go_to("CONTAINERS");
    rig.frames(2);
    (rig, told)
}

fn has(name: &str) -> (String, i32, String) {
    (name.into(), 0, String::new())
}

fn podman() -> Said {
    let mut said = samples::podman();
    said.extend([
        has("podman"),
        has("podman ps --quiet"),
        has("podman ps --all --quiet --filter"),
        has("podman image inspect"),
        ("podman info --format {{.Store.GraphRoot}}".into(), 0, "/home/alex/.local/share/containers/storage\n".into()),
        ("podman volume inspect --format {{.Mountpoint}} wiki_db".into(), 0, "/volumes/wiki_db\n".into()),
    ]);
    said
}

fn looked(rig: &mut Rig) {
    rig.press("Look for containers");
    rig.until("it has looked", |app| app.bridge.free());
    rig.frames(2);
}

#[test]
fn only_where_there_are_any() {
    let mut rig = rig();
    assert!(!rig.app().all_parts().contains(&"CONTAINERS"));
}

#[test]
fn from_the_list_to_the_question() {
    let (mut rig, told) = page(podman(), 1120.0, 900.0);
    rig.picture("containers1");
    looked(&mut rig);
    assert!(rig.sees("Found 3 containers, 4 images, 3 volumes"));
    rig.picture("containers2");
    assert!(rig.sees("Exists only here") && rig.sees("In use, so it stays") && rig.sees("Podman containers: web, 1 KB"));
    assert!(!rig.sees("Save as a profile…"));
    rig.press("Podman images, closed");
    rig.picture("containers3");
    rig.press("Tick all: Can be made or downloaded again");
    rig.press("Delete…");
    rig.asks("Delete all of this?");
    rig.picture("containers4");
    rig.answer("y");
    rig.idle();
    assert!(rig.sees("What is marked DONE was deleted."), "{}", rig.output());
    let told = told.lock().unwrap();
    assert!(told.len() == 2 && told[0] == format!("podman image rm {}", samples::NONE), "{told:?}");
    rig.picture("containers5");
}

#[test]
fn what_only_the_administrator_sees() {
    let mut said = samples::podman();
    said.iter_mut().filter(|(cmd, ..)| !cmd.starts_with("podman info")).for_each(|(.., out)| out.clear());
    said.push(has("podman"));
    let (mut rig, _) = page(said, 1120.0, 900.0);
    rig.pc.put("/var/lib/containers/storage/db.sql", "");
    looked(&mut rig);
    assert!(rig.sees("Nothing was found."));
    let samples = samples::podman();
    let parts = ["containers", "images", "volumes", "unused", "sizes"];
    let lines: Vec<String> =
        parts.iter().zip(&samples).flat_map(|(part, (_, _, out))| [format!("@@ podman {part}"), out.trim_end().to_string()]).collect();
    let lines: Vec<&str> = lines.iter().flat_map(|text| text.lines()).collect();
    rig.helper.say(LOOK, 0, &lines);
    rig.press("Show the containers of the system, with your password…");
    rig.until("it has looked", |app| app.bridge.free());
    rig.frames(2);
    rig.press("Podman (system) volumes, closed");
    assert!(!rig.can_use("Show the containers of the system, with your password…"));
    // each of them is asked for once more by the helper itself
    rig.press("Wiki_db");
    rig.helper.say("preview-container podman volume wiki_db", 0, &["wiki_db", "  In it: a, b"]);
    rig.press("Delete…");
    rig.asks("Delete all of this?");
    rig.answer("y");
    rig.asks("Delete it for good?");
    rig.answer("y");
    rig.idle();
    let asked = rig.helper.asked();
    assert_eq!(asked[1..], ["preview-container podman volume wiki_db", "container podman volume wiki_db"]);
}
