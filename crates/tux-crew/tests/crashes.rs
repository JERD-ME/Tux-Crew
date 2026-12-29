// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Crashes on a made-up PC: what it shows, and deleting that.

mod common;

use common::{Rig, rig_with};
use crew::pc::Pc;

const CORES: &str = "/var/lib/systemd/coredump";

fn record(name: &str, ago: f64) -> String {
    let at = ((Pc::real().now() - ago) * 1e6) as u64;
    let file = format!("{CORES}/core.{name}.zst");
    format!(
        r#"{{"COREDUMP_EXE":"/usr/bin/{name}","COREDUMP_COMM":"{name}","COREDUMP_SIGNAL":"11","COREDUMP_TIMESTAMP":"{at}","COREDUMP_FILENAME":"{file}"}}"#
    )
}

fn looked() -> Rig {
    let mut rig = rig_with(
        |pc| {
            let rows = [record("notes", 90.0), record("notes", 60.0), record("player", 60.0)];
            for name in ["notes", "player"] {
                pc.put(&format!("{CORES}/core.{name}.zst"), "x".repeat(5000));
            }
            pc.put("/usr/share/applications/org.example.player.desktop", "[Desktop Entry]\nName=Music Box\nExec=player\n");
            pc.programs(&[
                ("journalctl", 0, ""),
                ("journalctl MESSAGE_ID=fc2e22bc6ee647b6b90729ab34a250b1", 0, &rows.join("\n")),
                ("coredumpctl", 0, ""),
            ])
        },
        1120.0,
        900.0,
    );
    rig.app().go_to("CRASHES");
    rig.frames(2);
    rig.press("Look for crashes");
    rig.until("it has looked", |app| app.bridge.free());
    rig.frames(2);
    rig
}

#[test]
fn the_reports_of_one_program() {
    let mut rig = looked();
    assert!(rig.sees("Music Box (player)") && rig.sees("3 crashes of 2 programs"));
    assert!(!rig.can_use("Delete ticked…") && rig.can_use("Delete all…"));
    rig.press("Delete the reports of notes");
    rig.picture("crashes");
    rig.press("Delete ticked…");
    rig.asks("Delete the crash reports of notes?");
    assert!(rig.output().contains("notes: 2 crashes") && !rig.output().contains("player: "));
    rig.answer("n");
    assert!(rig.helper.asked().is_empty() && rig.sees("3 crashes"));
    // what the helper would do
    std::fs::remove_file(rig.pc.path(format!("{CORES}/core.notes.zst"))).unwrap();
    rig.press("Delete ticked…");
    rig.asks("Delete the crash reports of notes?");
    rig.answer("y");
    for _ in 0..1000 {
        if rig.sees("1 crash of 1 program") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        rig.frames(1);
    }
    assert!(rig.sees("1 crash of 1 program") && !rig.can_use("Delete the reports of notes"), "{}", rig.output());
}

#[test]
fn all_of_them() {
    let mut rig = looked();
    rig.helper.say("crash-records all", 1, &["It didn't work."]);
    rig.press("Delete all…");
    rig.asks("Delete all crash reports?");
    rig.answer("y");
    rig.idle();
    rig.until("it has looked again", |app| app.bridge.free());
    rig.frames(20);
    assert_eq!(rig.helper.asked(), ["crash-records all"]);
    assert!(rig.sees("Music Box (player)"), "nothing was deleted, so it is still shown");
}

/// systemd deletes the pictures of the memory after some days. Then there is no file that could still be there.
#[test]
fn a_step_that_was_cancelled_hides_nothing() {
    let mut rig = looked();
    for name in ["notes", "player"] {
        std::fs::remove_file(rig.pc.path(format!("{CORES}/core.{name}.zst"))).unwrap();
    }
    rig.pc.put("/var/spool/abrt/ccpp-1/coredump", "x");
    rig.helper.say("crash-records all", 1, &["It didn't work."]);
    rig.press("Delete all…");
    rig.answer("y");
    rig.idle();
    rig.until("it has looked again", |app| app.bridge.free());
    rig.frames(20);
    assert_eq!(rig.helper.asked(), ["crash-records all"]);
    assert!(rig.sees("3 crashes of 2 programs"), "{}", rig.output());
}
