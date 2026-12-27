// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Loose ends, with a made-up home folder.

mod common;

use std::os::unix::fs::symlink;

use common::{Rig, rig_with};

fn page() -> Rig {
    let mut rig = rig_with(
        |pc| {
            let old = pc.put("/home/alex/Downloads/tool.rpm", vec![0; 5000]);
            pc.put("/home/alex/Downloads/new.deb", "x");
            let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(90 * 86400);
            std::fs::File::options().write(true).open(old).unwrap().set_modified(long_ago).unwrap();
            pc.put("/home/alex/Documents/letter", "x");
            symlink("gone", pc.home.join("Documents/broken")).unwrap();
            symlink("/run/media/alex/stick/x", pc.home.join("Documents/stick")).unwrap();
            pc.put("/home/alex/.local/share/applications/old.desktop", "[Desktop Entry]\nName=Old Game\nExec=/opt/old/run\n");
            pc
        },
        1120.0,
        1000.0,
    );
    rig.app().go_to("LOOSE ENDS");
    rig.read("the page has looked", |lines| lines.len() > 4);
    rig.picture("loose1");
    rig
}

#[test]
fn one_by_one_or_all_of_a_kind() {
    let mut rig = page();
    let home = rig.app().bridge.pc.home.clone();
    for line in
        ["tool.rpm, Package, 5 KB, 90 days ago", "Old Game, /opt/old/run, Not there", "~/Documents/stick, /run/media/alex/stick/x, Maybe on a drive"]
    {
        assert!(rig.lines().iter().any(|l| l.starts_with(line)), "{line} in {:#?}", rig.lines());
    }
    rig.press("Installers older than 30 days…");
    rig.asks("Move 1 installer into the Trash?");
    rig.answer("y");
    rig.read("it is gone", |lines| lines.iter().all(|l| !l.starts_with("tool.rpm")));
    rig.picture("loose2");
    assert!(home.join("Downloads/new.deb").exists() && home.join(".local/share/Trash/files/tool.rpm").exists());
    rig.idle();
    rig.press("All broken shortcuts…");
    rig.asks("Move 2 broken shortcuts into the Trash?");
    rig.answer("y");
    rig.read("both are gone", |lines| lines.iter().all(|l| !l.contains("Old Game") && !l.contains("broken")));
    rig.picture("loose3");
    rig.idle();
    assert!(home.join("Documents/stick").is_symlink() && !rig.can_use("All broken shortcuts…"));
    rig.choose("~/Documents/stick");
    rig.press("Into the Trash…");
    rig.asks("Move ~/Documents/stick into the Trash?");
    rig.answer("n");
    rig.idle();
    assert!(home.join("Documents/stick").is_symlink());
}
