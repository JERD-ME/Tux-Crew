// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Undoing an update, in the window. A stand-in answers for dnf, and the admin helper is one, too.

mod common;

use common::rig_with;

const INFO: &str = "Transaction ID : 9\nBegin time     : 2026-12-24 18:30:00\nPackages altered:\n  Action Package Reason Repository\n  Upgrade \
    player-0:2.1-1.fc45.x86_64 User updates\n  Upgrade codecs-0:7.2-1.fc45.x86_64 User updates\n  Upgrade editor-0:4.0-2.fc45.x86_64 User updates\n  \
    Install kernel-core-0:6.17.9-300.fc45.x86_64 User updates\n  Replaced player-0:2.0-3.fc45.x86_64 User @System\n  Replaced codecs-0:7.1-1.fc45.x86_64 \
    User @System\n  Replaced editor-0:4.0-1.fc45.x86_64 User @System\nTransaction ID : 7\nBegin time     : 2026-12-10 09:05:00\nPackages altered:\n  \
    Upgrade editor-0:4.0-1.fc45.x86_64 User updates\n  Replaced editor-0:3.9-1.fc45.x86_64 User @System\nTransaction ID : 5\nBegin time     : \
    2026-12-05 09:05:00\nPackages altered:\n  Downgrade viewer-0:1.0-1.fc45.x86_64 User updates\n  Replaced viewer-0:1.1-1.fc45.x86_64 User @System\n";

fn answer(cmd: &[&str]) -> Option<(i32, String)> {
    Some((
        0,
        match cmd {
            ["dnf"] => String::new(),
            ["dnf", "history", "list"] => "ID Command line\n 9 dnf upgrade\n 7 dnf upgrade\n 5 dnf downgrade viewer".into(),
            ["dnf", "history", "info", ..] => INFO.into(),
            ["rpm", "-qa", ..] => "player x86_64 2.1-1.fc45\ncodecs x86_64 7.2-1.fc45\neditor x86_64 4.0-2.fc45\nviewer x86_64 1.0-1.fc45\n".into(),
            _ => return None,
        },
    ))
}

#[test]
fn what_would_change_is_shown_before_anything_starts() {
    let mut rig = rig_with(
        |pc| {
            pc.put("/usr/lib/sysimage/libdnf5/transaction_history.sqlite", "");
            pc.answers(answer)
        },
        1120.0,
        800.0,
    );
    rig.app().go_to("UNDO AN UPDATE");
    rig.frames(2);
    rig.read("the updates", |lines| lines.iter().any(|l| l.contains("2026-12-24 18:30")));
    assert!(rig.can_use("Add Fedora's archive…"));
    rig.choose("2026-12-10");
    assert!(rig.sees("All of it was changed again since then") && !rig.can_use("Undo this update…"));
    rig.choose("2026-12-05");
    assert!(rig.sees("The usual update brings the newer ones again.") && !rig.can_use("Undo this update…"));
    rig.choose("2026-12-24");
    assert!(rig.sees("player  2.0-3.fc45  ->  2.1-1.fc45") && rig.sees("Added, and they stay: kernel-core"));
    rig.picture("undoing");

    // it can't be done, and that is known before anything starts
    rig.helper.say(
        "preview-earlier 9",
        1,
        &["3 packages stay as they are, because their earlier versions can't be downloaded any more.", "So nothing."],
    );
    rig.press("Undo this update…");
    rig.idle();
    assert!(rig.output().contains("can't be downloaded any more") && rig.output().contains("Nothing was changed."), "{}", rig.output());
    assert_eq!(rig.helper.asked(), ["preview-earlier 9"]);

    // it can be done, for one package
    rig.choose("2026-12-24");
    rig.press("Only one package…");
    rig.frames(2);
    rig.picture("undoing-one");
    let list = ["player  2.1-1.fc45  ->  2.0-3.fc45", "# A remark."];
    rig.helper.say("preview-earlier 9 player.x86_64", 0, &list);
    rig.helper.say("earlier 9 player.x86_64", 0, &["1 package has its earlier version again."]);
    rig.press("Look it up…");
    rig.asks("Put back player 2.0-3.fc45?");
    assert!(rig.output().contains("1 package gets its earlier version back:") && rig.output().contains("A remark."), "{}", rig.output());
    rig.answer("n");
    rig.frames(2);
    assert_eq!(rig.helper.asked(), ["preview-earlier 9", "preview-earlier 9 player.x86_64"]);
    rig.press("Only one package…");
    rig.frames(2);
    rig.press("Look it up…");
    rig.asks("Put back player 2.0-3.fc45?");
    rig.answer("y");
    rig.idle();
    assert_eq!(rig.helper.asked().last().unwrap(), "earlier 9 player.x86_64");
}

#[test]
fn only_where_there_is_a_history() {
    let mut rig = rig_with(|pc| pc.answers(answer), 1120.0, 800.0);
    assert!(!rig.app().all_parts().contains(&"UNDO AN UPDATE"));
}
