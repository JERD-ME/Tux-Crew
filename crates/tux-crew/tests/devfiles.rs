// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view Developer files of the page Files, with made-up projects.

mod common;

use common::{alive, rig, rig_with};
use crew::pc::Pc;

fn made(pc: Pc) -> Pc {
    alive(&pc);
    let big = |name: &str, size: usize| drop(pc.put(&format!("/home/alex/{name}"), "x".repeat(size << 20)));
    big("code/game/target/debug/game", 5);
    big("code/web/node_modules/x/x.js", 3);
    big(".cargo/registry/cache/a.crate", 4);
    big(".m2/repository/a.jar", 2);
    for name in ["code/game/Cargo.toml", "code/game/src/main.rs", "code/game/target/CACHEDIR.TAG", "code/web/package.json", "code/web/yarn.lock"] {
        pc.put(&format!("/home/alex/{name}"), "x");
    }
    pc
}

#[test]
fn only_for_those_who_build_something() {
    assert!(!rig().app().all_parts().contains(&"DEVELOPER FILES"));
}

#[test]
fn nothing_is_ticked_and_only_what_is_goes() {
    let mut rig = rig_with(made, 1120.0, 900.0);
    rig.app().go_to("DEVELOPER FILES");
    rig.frames(2);
    rig.press("Look for developer files");
    rig.until("it has looked", |app| app.bridge.free());
    rig.frames(2);
    assert!(rig.sees("Found 14.0 MB. Nothing is ticked"));
    for text in [
        "Packages of Cargo (Rust)",
        "~/code/game/target (Rust)",
        "~/code/web/node_modules",
        "Packages of Maven (Java)",
        "Can hold something that exists only here",
    ] {
        assert!(rig.sees(text), "{text}: {:?}", rig.buttons());
    }
    rig.picture("devfiles");
    // when it can't be found out what must stay, nothing of before is offered any more
    let list = crew::keep::file(&rig.pc);
    std::fs::create_dir_all(list.parent().unwrap()).unwrap();
    std::fs::write(&list, "{broken").unwrap();
    rig.press("Rescan");
    rig.until("it has looked", |app| app.bridge.free());
    rig.frames(2);
    assert!(rig.sees("The list couldn't be read: Your never-touch list can't be read"), "{:?}", rig.buttons());
    assert!(!rig.sees("Packages of Cargo (Rust)") && !rig.buttons().contains(&"Delete…".to_string()));
    std::fs::remove_file(&list).unwrap();
    rig.press("Rescan");
    rig.until("it has looked", |app| app.bridge.free());
    rig.frames(2);
    rig.press("Tick all: Built in projects");
    rig.press("~/code/web/node_modules (JavaScript)");
    rig.press("Delete…");
    rig.asks("Delete all of this?");
    assert!(rig.output().contains("~/code/game/target  5") && !rig.output().contains("node_modules  3"), "{}", rig.output());
    rig.answer("y");
    rig.idle();
    let there = |name: &str| rig.pc.path(format!("/home/alex/{name}")).exists();
    assert!(
        !there("code/game/target")
            && there("code/game/src/main.rs")
            && there("code/web/node_modules/x/x.js")
            && there(".cargo/registry/cache/a.crate")
    );
    assert!(rig.sees("What is marked DONE was deleted."), "{}", rig.output());
}
