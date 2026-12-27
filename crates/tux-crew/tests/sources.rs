// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Software Sources, with made-up sources. Turns none of them on or off.

mod common;

use std::sync::{Arc, Mutex};

use common::{Rig, rig_with};
use crew::history;

/// Its id, name, address, and whether it is on and checked.
type Repo = (&'static str, &'static str, &'static str, bool, bool);
const FEDORA: Repo = ("fedora", "Fedora 45", "https://mirrors.fedoraproject.org/45/", true, true);
const COPR: Repo =
    ("copr:copr.fedorainfracloud.org:someone:thing", "Copr thing", "https://download.copr.fedorainfracloud.org/results/someone/thing/", true, true);
const LOOSE: Repo = ("loose", "Loose things", "http://packages.example.org/", true, false);
const RESTS: Repo = ("rests", "Old things", "https://old.example.org/", false, false);

#[derive(Default)]
struct There {
    repos: Vec<Repo>,
    flatpak: String,
    ran: Vec<String>,
    fails: bool,
}
impl There {
    fn dnf(&self) -> String {
        let one = |(id, name, address, on, checked): &Repo| {
            let (on, checked) = (u8::from(*on), u8::from(*checked));
            format!(
                "======== \"{id}\" repository configuration: ========\nbaseurl = {address}\nenabled = {on}\ngpgcheck = {checked}\nname = {name}\npkg_gpgcheck = {checked}\n"
            )
        };
        self.repos.iter().map(one).collect()
    }
}

/// Each one in a file of its own, as dnf has them.
fn put(pc: &crew::pc::Pc, repos: &[Repo]) {
    for (id, ..) in repos {
        pc.put(&format!("/etc/yum.repos.d/{}.repo", id.replace(':', "-")), format!("[{id}]\n"));
    }
}

fn page(repos: &[Repo], flatpak: &str) -> (Rig, Arc<Mutex<There>>) {
    let there = Arc::new(Mutex::new(There { repos: repos.to_vec(), flatpak: flatpak.into(), ..There::default() }));
    let hears = there.clone();
    let mut rig = rig_with(
        |pc| {
            put(&pc, repos);
            pc.answers(move |cmd| {
                let mut there = hears.lock().unwrap();
                match cmd {
                    ["dnf", "--dump-repo-config=*"] => Some((0, there.dnf())),
                    ["dnf", ..] => Some((0, "dnf5 version 5.2.0".into())),
                    ["flatpak", "remotes", ..] => Some((0, there.flatpak.clone())),
                    ["flatpak", "list", ..] => Some((0, "flathub\tsystem\nflathub\tsystem\n".into())),
                    ["flatpak", "remote-modify" | "remote-delete", ..] => {
                        there.ran.push(cmd.join(" "));
                        Some((i32::from(there.fails), if there.fails { "error: no such luck".into() } else { String::new() }))
                    }
                    ["flatpak"] => Some((0, String::new())),
                    _ => None,
                }
            })
        },
        1120.0,
        1000.0,
    );
    rig.app().go_to("SOFTWARE SOURCES");
    rig.read("the page has looked", |_| true);
    rig.picture("sources1");
    (rig, there)
}

#[test]
fn who_runs_them_and_which_are_checked() {
    let (mut rig, _) = page(&[FEDORA, RESTS, LOOSE, COPR], "");
    let lines = rig.lines();
    let starts = [
        "Run by somebody else (2)",
        "Copr thing, Anybody can offer packages like this, https://download.copr",
        "Loose things, Packages aren't checked, not encrypted, http://packages.example.org/",
        "Run by the distribution (1)",
        "Fedora 45, Signed packages, https://",
        "Turned off (1)",
        "Old things, Packages aren't checked, https://old.example.org/",
    ];
    assert!(lines.len() == starts.len() && lines.iter().zip(starts).all(|(line, start)| line.starts_with(start)), "{lines:#?}");
    assert!(rig.sees("1 source sends packages that nobody checks.") && rig.sees("Whoever runs a source can put anything on this PC"));
    rig.choose("Loose things");
    assert!(rig.sees("Packages from here are installed without a check of who made them."));
    assert!(rig.can_use("Turn off…") && !rig.can_use("Turn on…"));
    rig.choose("Fedora 45"); // without it there would be no more updates
    assert!(!rig.can_use("Turn off…"));
    rig.choose("Old things");
    assert!(!rig.can_use("Turn off…") && rig.can_use("Turn on…"));
}

#[test]
fn nothing_is_turned_off_or_on_without_a_yes() {
    let (mut rig, there) = page(&[FEDORA, RESTS, LOOSE, COPR], "");
    rig.choose("Copr thing");
    rig.press("Turn off…");
    rig.asks("Turn off Copr thing?");
    assert!(rig.output().contains("What you installed from there stays, but gets no more updates."));
    rig.answer("n");
    rig.idle();
    assert!(rig.helper.asked().is_empty());
    rig.press("Turn off…");
    rig.asks("Turn off Copr thing?");
    there.lock().unwrap().repos[3].3 = false;
    rig.answer("y");
    rig.read("it is off", |lines| lines.contains(&"Turned off (2)".into()));
    rig.picture("sources2");
    assert_eq!(rig.helper.asked(), [format!("source dnf off {}", COPR.0)]);
    assert!(rig.can_use("Turn on…")); // it is still the chosen one, in its new place
    rig.press("Turn on…");
    rig.asks("Turn on Copr thing?");
    assert!(!rig.warned("Its packages") && rig.output().contains("come with the next updates"));
    rig.answer("n");
    rig.choose("Old things");
    rig.press("Turn on…");
    rig.asks("Turn on Old things?");
    assert!(rig.warned("Its packages aren't checked."));
    rig.answer("n");
    assert_eq!(history::runs(&rig.pc).len(), 1);
}

#[test]
fn a_flatpak_source_of_the_user_needs_no_administrator() {
    let flathub = "flathub\tFlathub\thttps://dl.flathub.org/repo/\tsystem\nmine\tMy apps\thttps://apps.example.org/\tuser\n";
    let (mut rig, there) = page(&[FEDORA], flathub);
    assert!(rig.lines().iter().any(|l| l == "Flatpak (2)") && rig.sees("All sources that are turned on have signed packages."), "{:#?}", rig.lines());
    rig.choose("My apps");
    rig.press("Turn off…");
    rig.asks("Turn off My apps?");
    there.lock().unwrap().fails = true;
    rig.answer("y");
    rig.idle();
    assert!(rig.output().contains("error: no such luck") && rig.output().contains("This didn't work."), "{}", rig.output());
    rig.read("it was read again", |_| true);
    rig.picture("sources3");
    there.lock().unwrap().fails = false;
    rig.press("Turn off…");
    rig.asks("Turn off My apps?");
    rig.answer("y");
    rig.idle();
    assert_eq!(there.lock().unwrap().ran, ["flatpak remote-modify --user --disable mine"; 2]);
    assert!(rig.helper.asked().is_empty());
    let runs = history::runs(&rig.pc);
    assert_eq!(runs.iter().map(|r| r.headline.as_str()).collect::<Vec<_>>(), ["Turn off My apps: done.", "Turn off My apps: failed."]);
    rig.choose("Flathub");
    rig.press("Turn off…");
    rig.asks("Turn off Flathub?");
    rig.answer("y");
    rig.idle();
    assert_eq!(rig.helper.asked(), ["source flatpak off flathub"]);
}

fn one_line(rig: &Rig) -> String {
    rig.output().split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn removing_one() {
    let (mut rig, there) = page(&[FEDORA, RESTS, LOOSE, COPR], "");
    assert!(!rig.can_use("Remove…"));
    rig.choose("Copr thing");
    rig.press("Remove…");
    rig.asks("Remove Copr thing?");
    let copy = "a copy of the old file is kept in /var/lib/tux-crew/removed-sources.";
    assert!(one_line(&rig).contains("What you installed from there stays, but gets no more updates.") && one_line(&rig).contains(copy));
    assert!(!one_line(&rig).contains("your distribution"));
    rig.answer("n");
    rig.idle();
    assert!(rig.helper.asked().is_empty());
    // the distribution's own only with a warning
    rig.choose("Fedora 45");
    assert!(!rig.can_use("Turn off…"));
    rig.press("Remove…");
    rig.asks("Remove Fedora 45?");
    assert!(rig.warned("It belongs to your distribution."), "{}", rig.output());
    rig.picture("sources4");
    rig.answer("n");
    rig.choose("Copr thing");
    rig.press("Remove…");
    rig.asks("Remove Copr thing?");
    there.lock().unwrap().repos.pop();
    rig.answer("y");
    rig.read("it is gone", |lines| lines.contains(&"Run by somebody else (1)".into()));
    assert_eq!(rig.helper.asked(), [format!("source dnf remove {}", COPR.0)]);
    assert!(!rig.can_use("Remove…"), "nothing is chosen now");
    assert_eq!(history::runs(&rig.pc)[0].headline, "Remove Copr thing: done.");
}

#[test]
fn removing_one_of_flatpak() {
    let all = "flathub\tFlathub\thttps://dl.flathub.org/repo/\tsystem\nbeta\tBeta\thttps://b.example.org/\tsystem\nmine\tMy apps\thttps://apps.example.org/\tuser\n";
    let (mut rig, there) = page(&[FEDORA], all);
    rig.choose("Flathub");
    assert!(!rig.can_use("Remove…") && rig.can_use("Turn off…"));
    assert!(rig.sees("2 apps and parts of apps were installed from here. Uninstall them first, then the source can be removed."));
    for name in ["My apps", "Beta"] {
        rig.choose(name);
        rig.press("Remove…");
        rig.asks(&format!("Remove {name}?"));
        assert!(one_line(&rig).contains("you have to set it up again."), "{}", rig.output());
        rig.answer("y");
        rig.idle();
        rig.read("it was read again", |_| true);
    }
    assert_eq!(there.lock().unwrap().ran, ["flatpak remote-delete --user mine"]);
    assert_eq!(rig.helper.asked(), ["source flatpak remove beta"]);
}

#[test]
fn nothing_there() {
    let (mut rig, _) = page(&[], "");
    assert!(rig.sees("No sources found.") && rig.lines().is_empty());
    assert!(!rig.can_use("Turn off…"));
    rig.press("Rescan");
    rig.read("it has looked again", |_| true);
}
