// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Get new apps, with made-up stores. Nothing is downloaded or installed.

mod common;

use std::sync::{Arc, Mutex};

use common::{Rig, rig_with};
use crew::history;

const FLATHUB: &str = "flathub\tFlathub\thttps://dl.flathub.org/repo/\tsystem\n";
const DRAW: &str = "Draw\tDraw pictures with many brushes\torg.example.Draw\t2.1\tstable\tflathub\n";
const PAINT: &str = "Paint\tPaint over photos\torg.example.Paint\t0.9\tstable\tflathub\n";
const INFO: &str = "\nDraw - Draw pictures\n\n        ID: org.example.Draw\n       Ref: app/org.example.Draw/x86_64/stable\n   Version: 2.1\n   \
                    License: GPL-3.0-or-later\n  Download: 5.0 MB\n Installed: 12.0 MB\n   Runtime: org.gnome.Platform/x86_64/49\n";
const SNAPS: &str = "Name  Version  Publisher  Notes  Summary\ndraw-it  5.1  someone  -  Draws lines\ncode  1.9  microsoft**  classic  Write code\n";
const SNAP: &str = "name:      code\npublisher: Microsoft**\nlicense:   unset\nchannels:\n  latest/stable:    1.9 2026-01-02 (7) 300MB classic\n";

#[derive(Default)]
struct There {
    remotes: String,
    /// The apps that are installed, as Flatpak lists them.
    apps: String,
    ran: Vec<String>,
    /// Snap's store can't be reached.
    silent: bool,
}

fn page(remotes: &str, snap: bool) -> (Rig, Arc<Mutex<There>>) {
    let there = Arc::new(Mutex::new(There { remotes: remotes.into(), ..There::default() }));
    let hears = there.clone();
    let mut rig = rig_with(
        |pc| {
            let list = format!("/var/lib/flatpak/appstream/flathub/{}/active/appstream.xml", std::env::consts::ARCH);
            pc.put(&list, "<components></components>\n");
            pc.with_env("XDG_DATA_DIRS", "/var/lib/flatpak/exports/share").answers(move |cmd| {
                let mut there = hears.lock().unwrap();
                there.ran.push(cmd.join(" "));
                match cmd {
                    ["snap", ..] if !snap => None,
                    ["flatpak", "remotes", ..] => Some((0, there.remotes.clone())),
                    ["flatpak", "search", .., "draw"] => Some((0, format!("{DRAW}{PAINT}"))),
                    ["flatpak", "search", ..] => Some((0, "No matches found\n".into())),
                    ["flatpak", "list", "--app", "--columns=application,branch"] => Some((0, there.apps.clone())),
                    ["flatpak", "remote-info", _, "--show-metadata", ..] => Some((0, "[Application]\nname=x\n\n[Context]\nshared=network;\n".into())),
                    ["flatpak", "remote-info", ..] => Some((0, INFO.into())),
                    ["flatpak", "install", ..] => {
                        there.apps = "org.example.Draw\tstable\n".into();
                        Some((0, "Installing org.example.Draw".into()))
                    }
                    ["flatpak", ..] => Some((0, String::new())),
                    ["snap", "find", ..] if there.silent => Some((1, String::new())),
                    ["snap", "find", .., "draw"] => Some((0, SNAPS.into())),
                    ["snap", "info", ..] => Some((0, SNAP.into())),
                    ["snap", ..] => Some((0, String::new())),
                    _ => None,
                }
            })
        },
        1120.0,
        1000.0,
    );
    rig.app().go_to("GET NEW APPS");
    rig.read("the page has looked", |_| true);
    (rig, there)
}

fn look_for(rig: &mut Rig, words: &str) {
    rig.write("Find a new app", words);
    rig.press("Find apps");
    rig.frames(2);
    rig.read("the stores have answered", |_| true);
}

fn asked(there: &Arc<Mutex<There>>, begins: &str) -> Vec<String> {
    there.lock().unwrap().ran.iter().filter(|cmd| cmd.starts_with(begins)).cloned().collect()
}

#[test]
fn nothing_is_asked_before_somebody_searches() {
    let (mut rig, there) = page(FLATHUB, true);
    assert!(rig.sees("Write above what you are looking for") && !rig.can_use("Find apps"));
    assert!(asked(&there, "flatpak search").is_empty() && asked(&there, "snap find").is_empty());
    rig.write("Find a new app", "draw");
    rig.frames(3);
    assert!(rig.can_use("Find apps") && asked(&there, "snap find").is_empty(), "not while somebody writes");
    look_for(&mut rig, "draw");
    let lines = rig.lines();
    for words in ["Draw", "Draw pictures with many brushes", "2.1", "Paint over photos", "draw-it", "microsoft, checked"] {
        assert!(lines.iter().any(|line| line.contains(words)), "{words} in {lines:#?}");
    }
    assert!(rig.sees("Flatpak, from Flathub") && !rig.sees("Add Flathub…"));
    rig.picture("newapps");
    look_for(&mut rig, "nothing like it");
    assert!(rig.sees("Nothing was found for “nothing like it”."), "{:#?}", rig.lines());
}

/// The words only go to Snap's store when somebody presses the button.
#[test]
fn a_renewed_list_doesnt_ask_the_store_again() {
    let (mut rig, there) = page(FLATHUB, true);
    look_for(&mut rig, "draw");
    let count = |there: &Arc<Mutex<There>>| (asked(there, "snap find").len(), asked(there, "flatpak search").len());
    assert_eq!(count(&there), (1, 1));
    rig.choose("Draw pictures");
    rig.helper.say("flatpak-app install flathub org.example.Draw/x86_64/stable", 0, &["Installing"]);
    rig.press("Install…");
    rig.asks("Install Draw?");
    there.lock().unwrap().apps = "org.example.Draw\tstable\n".into();
    rig.answer("y");
    rig.idle();
    rig.read("the list knows it", |lines| lines.iter().any(|line| line.contains("Draw, installed")));
    rig.app().go_to("SOFTWARE SOURCES");
    rig.frames(2);
    rig.app().go_to("GET NEW APPS");
    rig.press("Rescan");
    rig.read("it is renewed", |lines| lines.iter().any(|line| line.contains("draw-it")));
    assert_eq!(count(&there), (1, 1), "{:#?}", there.lock().unwrap().ran);
    // another source is looked through, which stays on this PC
    there.lock().unwrap().remotes = format!("{FLATHUB}shop\tShop\thttps://shop.example/repo\tsystem\n");
    rig.press("Rescan");
    rig.until("the new source is looked through", |_| asked(&there, "flatpak search").len() == 2);
    look_for(&mut rig, "draw");
    assert_eq!(count(&there).0, 2, "the button was pressed again");
}

#[test]
fn a_store_that_doesnt_answer() {
    let (mut rig, there) = page("", true);
    there.lock().unwrap().silent = true;
    look_for(&mut rig, "draw");
    assert!(rig.sees("Snap's store couldn't be asked") && !rig.sees("Nothing was found"), "{:#?}", rig.lines());
}

/// An installation is mostly a download, and those can be stopped.
#[test]
fn an_installation_for_everybody_can_be_stopped() {
    let (mut rig, _there) = page(FLATHUB, false);
    look_for(&mut rig, "draw");
    rig.choose("Draw pictures");
    let action = format!("flatpak-app install flathub org.example.Draw/{}/stable", std::env::consts::ARCH);
    rig.helper.hold(&action);
    rig.press("Install…");
    rig.asks("Install Draw?");
    rig.answer("y");
    let helper = rig.helper.clone();
    rig.until("the step runs", |_| helper.asked().contains(&action));
    rig.app().bridge.set_phase("load");
    rig.frames(2);
    assert!(rig.can_use("Stop the installation"), "{:#?}", rig.lines());
    rig.press("Stop the installation");
    assert!(rig.helper.cancelled.load(std::sync::atomic::Ordering::SeqCst));
    rig.helper.go_on();
    rig.idle();
}

#[test]
fn installing_for_everybody() {
    let (mut rig, there) = page(FLATHUB, false);
    look_for(&mut rig, "draw");
    rig.choose("Draw pictures");
    rig.helper.say("flatpak-app install flathub org.example.Draw/x86_64/stable", 0, &["Installing"]);
    rig.press("Install…");
    rig.asks("Install Draw?");
    let output = rig.output();
    for words in ["Version: 2.1, Licence: GPL-3.0-or-later", "Download: 5.0 MB, on the disk: 12.0 MB", "Everybody on this PC gets it."] {
        assert!(output.contains(words), "{words} in {output}");
    }
    assert!(rig.helper.asked().is_empty(), "nothing before the answer");
    there.lock().unwrap().apps = "org.example.Draw\tstable\n".into();
    rig.answer("y");
    rig.idle();
    assert_eq!(rig.helper.asked(), ["flatpak-app install flathub org.example.Draw/x86_64/stable"]);
    rig.read("the list knows it", |lines| lines.iter().any(|line| line.contains("Draw, installed")));
    rig.choose("Draw, installed");
    assert!(!rig.can_use("Install…") && rig.can_use("Open its web page"));
    assert_eq!(history::runs(&rig.pc)[0].headline, "Install Draw: done.");
}

#[test]
fn installing_only_for_me() {
    let both = format!("{FLATHUB}{}", FLATHUB.replace("system", "user"));
    let (mut rig, there) = page(&both, false);
    look_for(&mut rig, "draw");
    rig.choose("Draw pictures");
    rig.press("Install…");
    rig.frames(2);
    rig.take("For whom", "Only me");
    rig.press("Install…");
    rig.asks("Install Draw?");
    assert!(rig.output().contains("Only your account gets it."));
    rig.answer("y");
    rig.idle();
    assert_eq!(asked(&there, "flatpak install"), ["flatpak install --user -y --noninteractive flathub app/org.example.Draw/x86_64/stable"]);
    assert!(rig.helper.asked().is_empty());
}

#[test]
fn a_snap_without_a_sandbox_is_warned_about() {
    let (mut rig, there) = page("", true);
    look_for(&mut rig, "draw");
    rig.choose("Write code");
    assert!(rig.sees("It runs without a sandbox"));
    rig.press("Install…");
    rig.asks("Install code?");
    assert!(rig.warned("It runs without a sandbox, so it can reach everything that you can."), "{}", rig.output());
    rig.answer("n");
    rig.idle();
    assert!(rig.helper.asked().is_empty() && asked(&there, "snap install").is_empty());
}

#[test]
fn adding_flathub() {
    let (mut rig, there) = page("", false);
    assert!(rig.sees("Flatpak has no store here yet."));
    rig.helper.say("flatpak-app flathub", 0, &[]);
    rig.press("Add Flathub…");
    rig.frames(2);
    rig.press("Add…");
    rig.asks("Add Flathub?");
    assert!(rig.output().contains("https://flathub.org"));
    there.lock().unwrap().remotes = FLATHUB.into();
    rig.answer("y");
    rig.idle();
    assert_eq!(rig.helper.asked(), ["flatpak-app flathub"]);
    rig.read("it is there now", |_| true);
    assert!(!rig.sees("Flatpak has no store here yet.") && !rig.can_use("Add Flathub…"));
}

#[test]
fn without_either_program_there_is_no_such_page() {
    let mut rig = rig_with(|pc| pc.answers(|_| None), 1120.0, 800.0);
    rig.app().go_to("INSTALLED APPS");
    rig.frames(3);
    assert!(rig.sees("Software sources") && !rig.sees("Get new apps"));
}
