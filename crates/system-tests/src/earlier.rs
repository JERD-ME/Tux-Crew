// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! "Undo an update" with the real package manager and the made-up package pcm-up, which the script around this has installed as version 1 and
//! updated to version 2. ONLY_NEW: the package source has version 1 no more, so all there is to do is to say so.

use crew::system::System;
use crew::undoing;

use crate::bench::Bench;

pub fn run(b: &mut Bench) {
    let system = System::detect(&b.pc);
    let version = |b: &Bench| {
        let of = b.sh(&[
            "sh",
            "-c",
            "rpm -q --qf '%{version}' pcm-up 2>/dev/null || dpkg-query -W -f '${Version}' pcm-up 2>/dev/null || pacman -Q pcm-up",
        ]);
        of.trim().trim_start_matches("pcm-up ").chars().next().unwrap_or('?')
    };
    b.expect("there is a history", undoing::any(&b.pc, system.pm), system.pm);
    let all = undoing::look(&b.pc, system.pm).unwrap_or_default();
    let Some(last) = all.iter().find(|past| past.still.iter().any(|c| c.name == "pcm-up")) else {
        return b.expect("the history has the update", false, &all);
    };
    let change = last.still.iter().find(|c| c.name == "pcm-up").cloned().unwrap_or_default();
    b.expect("with both versions", change.old.starts_with('1') && change.new.starts_with('2') && version(b) == '2', &change);
    let words = format!("{} {}", last.update.id, change.key());
    if std::env::var_os("ONLY_NEW").is_some() {
        let list = b.ask(&format!("preview-earlier {words}"));
        println!("{list:?}");
        let told = list.1.iter().any(|l| l.contains("can't be downloaded any more: pcm-up"));
        b.expect("that it can't be had any more is said before anything starts", list.0 == 1 && told && version(b) == '2', &list);
        let said = b.ask(&format!("earlier {words}"));
        return b.expect("and then nothing can be started", said.0 == 4 && version(b) == '2', &said);
    }
    for words in [words, last.update.id.clone()] {
        let said = b.ask(&format!("earlier {words}"));
        b.expect("not without the list", said.0 == 4 && version(b) == '2', &said);
        let list = b.ask(&format!("preview-earlier {words}"));
        println!("{list:?}");
        let row = list.1.first().is_some_and(|l| l.starts_with("pcm-up  2") && l.contains("->  1"));
        b.expect("the list says what comes, and nothing has changed", list.0 == 0 && row && version(b) == '2', &list);
        let said = b.ask(&format!("earlier {words}"));
        b.expect("the earlier version is back", said.0 == 0 && version(b) == '1', &said);
        let after = undoing::look(&b.pc, system.pm).unwrap_or_default();
        let fits = after.iter().any(|p| p.update.changed.iter().any(|c| c.name == "pcm-up" && c.old.starts_with('2') && c.new.starts_with('1')));
        b.expect("the history has that, too", fits, &after);
        let up = "zypper -n update pcm-up || dnf -y upgrade pcm-up || apt-get -y install pcm-up=2 || pacman -U --noconfirm /repo/old/pcm-up-2-1-any.pkg.tar.gz";
        b.sh(&["sh", "-c", up]);
        // the same update again: the first one is as it was, so it can be undone once more
        b.expect("the next update brings the newer one again", version(b) == '2', version(b));
    }
}
