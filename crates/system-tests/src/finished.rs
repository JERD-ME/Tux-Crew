// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the finished AppImage does without a window, with a real systemd: the part that watches, and scheduled runs. APPIMAGE names the file, in a
//! folder of this user.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crew::alerts;
use crew::schedule::{self, Often, Plan};
use crew::settings::Settings;
use crew::system::System;
use crew::text::parts_of;

use crate::bench::{Bench, wait_for};
use crate::booted::{Place, text};

const HERE: Place = Place("tux-crew");
const NOTES: &str = "/tmp/notes";

fn group(pid: i32) -> String {
    text(format!("/proc/{pid}/cgroup")).trim().to_string()
}

pub fn watching(b: &mut Bench) {
    let pc = b.pc.clone();
    let file = pc.env_path("APPIMAGE").expect("APPIMAGE");
    let runs = || alerts::running(&pc).map(|(pid, _)| pid);
    let config = alerts::Config { full: true, hot: true, ..alerts::Config::off(&pc) };
    let saved = alerts::save(&pc, &config, true);
    b.expect("it starts", saved.is_ok() && wait_for(20, || runs().is_some()), &saved);
    let Some(first) = runs() else { return };
    let own = std::process::id() as i32;
    b.expect("in a unit of its own", group(first).ends_with(".scope") && group(first) != group(own), group(first));
    std::thread::sleep(Duration::from_secs(1));
    let size = |pid: i32| {
        text(format!("/proc/{pid}/smaps_rollup")).lines().find_map(|l| l.strip_prefix("Pss:")?.split_whitespace().next()?.parse::<u64>().ok())
    };
    b.expect("it needs little memory", size(first).is_some_and(|kb| kb < 20_000), size(first));
    println!("{:?} KB of memory", size(first));

    // an update: another file takes the place of the old one, which is in use
    let new = file.with_file_name("new");
    fs::copy(&file, &new).and_then(|_| fs::rename(&new, &file)).expect("the file");
    alerts::look_after(&pc).expect("the part that watches");
    b.expect("after an update the new version takes over", wait_for(20, || runs().is_some_and(|now| now != first)), (first, runs()));
    b.expect("and the old one is gone", wait_for(20, || !Path::new(&format!("/proc/{first}")).exists()), "");
    let entry = alerts::entry_file(&pc);
    let line = text(&entry).lines().find(|l| l.starts_with("Exec=")).unwrap_or_default().to_string();
    b.expect("the entry names the file", line.contains("Tux_Crew") && line.ends_with(" --watch"), &line);
    let last = runs().unwrap_or_default();
    let off = alerts::save(&pc, &alerts::Config::off(&pc), true);
    let gone = wait_for(20, || !Path::new(&format!("/proc/{last}")).exists());
    b.expect("off: nothing runs, and nothing is left", off.is_ok() && gone && !entry.exists() && runs().is_none(), &off);
}

fn units(b: &Bench) -> Vec<PathBuf> {
    let all = b.sh(&["find", &b.pc.config_home().join("systemd/user").display().to_string(), "-name", "*tux-crew*"]);
    all.lines().map(PathBuf::from).collect()
}

/// The end of a scheduled run, on a desktop where notifications have buttons.
pub fn click(b: &mut Bench) {
    let notes = "[ \"$1\" = --help ] && exec echo --action --activation-token-fd=FD\nfor w; do echo \"$w\"; done >>/tmp/notes\n";
    let click = "until [ -e /tmp/click ]; do sleep 0.1; done; echo token1; cat /tmp/click";
    b.root(&format!("printf '%s\\n' '#!/bin/sh' '{notes}{click}' >/usr/local/bin/notify-send; chmod 755 /usr/local/bin/notify-send"));
    let can = "case \"$*\" in *GetCapabilities*) echo \"as 2 \\\"actions\\\" \\\"body\\\"\" ;; *) exec /usr/bin/busctl \"$@\" ;; esac";
    b.root(&format!("printf '%s\\n' '#!/bin/sh' '{can}' >/usr/local/bin/busctl; chmod 755 /usr/local/bin/busctl"));
    let pc = b.pc.clone();
    let app = crew::menuentry::menu_target(&pc).expect("the app").display().to_string();
    let unit = |b: &Bench| b.sh(&["systemctl", "--user", "is-active", "tux-crew-notice.service"]);
    let send = |text: &str| crew::notices::send(&pc, "Finished", text, Some(&app), false);
    b.expect("it is shown", send("An older one"), &app);
    b.expect("the app waits for the click", wait_for(20, || text(NOTES).contains("An older one\n")) && unit(b) == "active", unit(b));
    let words = "Done: 100% of $HOME\nNothing was found that needs your attention.";
    b.expect("the next one", send(words), "");
    b.expect("with its text as it is", wait_for(20, || text(NOTES).ends_with(&format!("\nFinished\n{words}\n"))), text(NOTES));
    let waiting = b.sh(&["pgrep", "-fc", "wait-for-click"]);
    b.expect("only the newest one waits", waiting == "1", &waiting);
    // there is no screen here, so the app says that it can't open its window
    let asked = |b: &Bench| b.sh(&["journalctl", "--user", "--no-pager", "-o", "cat"]);
    b.expect("nothing is opened before the click", !asked(b).contains("can't open its window"), "");
    fs::write("/tmp/click", "show\n").expect("the click");
    b.expect("a click opens the summary", wait_for(20, || asked(b).contains("can't open its window")), asked(b));
    b.expect("the log doesn't tell the text", !asked(b).contains("that needs your attention"), asked(b));
    b.expect("and nothing waits any more", wait_for(20, || unit(b) != "active"), unit(b));
}

pub fn timers(b: &mut Bench) {
    b.root("printf '#!/bin/sh\\necho \"$*\" | tr \"\\\\n\" / >>/tmp/notes; echo >>/tmp/notes\\n' >/usr/local/bin/notify-send; chmod 755 /usr/local/bin/notify-send");
    let pc = b.pc.clone();
    let system = System::detect(&pc);
    b.expect("a schedule is possible", schedule::why_not(&pc).is_none(), schedule::why_not(&pc));
    let picture = pc.home.join(".cache/thumbnails/normal/a.png");
    fs::create_dir_all(picture.parent().expect("a folder")).and_then(|()| fs::write(&picture, [7; 9000])).expect("a file");
    let items = schedule::items(&pc, &system, &BTreeSet::new()).unwrap_or_default();
    let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
    println!("{ids:?}");
    b.expect("the steps are there to choose", ["thumbnails", "clean", "upgrade"].iter().all(|id| ids.contains(id)), &ids);

    // in the next minute that is at least ten seconds away
    let at = parts_of(pc.now() + 70.0);
    let often: BTreeMap<String, Often> = ["thumbnails", "clean"].map(|id| (id.to_string(), Often::Daily)).into();
    let plan = Plan { hour: at[3], minute: at[4], often, ..Plan::default() };
    let roots: BTreeSet<String> = ["clean".to_string()].into();
    let settings = Settings::of(&pc);
    let action = schedule::request(&pc, &plan, &roots, &system, &settings);
    let said = action.as_ref().map(|a| b.ask(a));
    b.expect("root's part is set up", said.as_ref().is_some_and(|s| s.0 == 0), (&action, &said));
    let mut own = plan.clone();
    own.often.remove("clean");
    let saved = schedule::save(&pc, &own);
    b.expect("the user's part too", matches!(saved, Ok(true)) && schedule::timer_on(&pc), &saved);
    b.expect("the app reads the same plan", schedule::whole_plan(&pc) == plan, schedule::whole_plan(&pc));
    b.expect("nothing runs before its time", !Path::new(NOTES).exists() && picture.exists() && HERE.results().is_empty(), text(NOTES));

    let ended = wait_for(150, || text(NOTES).lines().count() >= 2 && !schedule::running(&pc));
    println!("{}", text(NOTES));
    b.expect("both timers start it, with a word at the start and at the end", ended, text(NOTES));
    b.expect("the user's step is done", !picture.exists(), "");
    b.expect("root's step too", HERE.results().len() == 1 && HERE.last_result().contains("@@ clean"), HERE.last_result());
    crew::history::take_over(&pc, &crew::schednote::past(&pc)); // as the page History does it
    let runs = crew::history::runs(&pc);
    b.expect("the history tells of the run, once", runs.len() == 1, runs.iter().map(|r| &r.headline).collect::<Vec<_>>());
    std::thread::sleep(Duration::from_secs(5));
    b.expect("once, not twice", text(NOTES).lines().count() == 2 && HERE.results().len() == 1, text(NOTES));

    let removal = schedule::removal(&pc);
    let said = removal.as_ref().map(|a| b.ask(a));
    let off = schedule::turn_off(&pc);
    b.expect("turned off", said.is_some_and(|s| s.0 == 0) && off.is_ok(), &off);
    b.expect("nothing is left of it", HERE.left().is_empty() && units(b).is_empty(), (HERE.left(), units(b)));
    let timers = b.sh(&["systemctl", "--user", "list-timers", "--all"]) + &b.sh(&["systemctl", "list-timers", "--all"]);
    b.expect("and no timer is known", !timers.contains("tux-crew"), &timers);
    let me = pc.home.metadata().map(|m| m.uid()).unwrap_or_default();
    b.expect(
        "nothing in the home folder belongs to root",
        b.sh(&["find", &pc.home.display().to_string(), "!", "-user", &me.to_string()]).is_empty(),
        "",
    );
}
