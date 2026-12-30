// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view Move to a new PC of the page Apps & Sources, with a list from a made-up PC.

mod common;

use common::{Rig, alive, rig_with};
use crew::pc::Pc;

const REPOS: &str = "[one]\nname=One\nbaseurl=https://example.org/one\ngpgcheck=1\ngpgkey=https://example.org/k\n";

/// new: with a source and without the apps.
fn on(new: bool) -> impl Fn(Pc) -> Pc {
    move |pc| {
        alive(&pc);
        pc.put("/etc/os-release", "ID=fedora\nPRETTY_NAME=\"Fedora Linux 45\"\nVERSION_ID=45\n");
        if !new {
            pc.put("/etc/yum.repos.d/one.repo", REPOS);
        }
        let arch = std::env::consts::ARCH;
        let apps = format!("system\torg.example.Paint/{arch}/stable\tflathub\tPaint\n");
        let here = if new { "bash\n" } else { "bash\nhtop\nmc\nvim-enhanced\n" };
        let apps = if new { "" } else { &apps };
        pc.programs(&[
            ("dnf", 0, ""),
            ("dnf -C -q repoquery --userinstalled", 0, here),
            ("rpm -qa", 0, here),
            ("rpm", 0, ""),
            ("flatpak", 0, ""),
            ("flatpak list --app", 0, apps),
            ("flatpak remotes", 0, "flathub\tFlathub\thttps://dl.flathub.org/repo/\tsystem\n"),
        ])
    }
}

/// Saves a list on one PC and gives it to the other.
fn moved() -> Rig {
    let mut old = rig_with(on(false), 1120.0, 800.0);
    old.app().go_to("MOVE TO A NEW PC");
    old.frames(2);
    assert!(old.sees("Your files, your settings and your passwords aren't in it."));
    old.press("Save a list of your apps…");
    old.until_usable("Save");
    old.press("Save");
    old.until_sees("tux-crew-apps.json: 4 packages, 1 Flatpak app, 2 sources of software.");
    let file = std::fs::read_to_string(old.pc.home.join("tux-crew-apps.json")).unwrap();
    assert!(file.contains("\"htop\"") && !file.contains("alex"), "{file}");

    let mut new = rig_with(on(true), 1120.0, 900.0);
    new.pc.put("/home/alex/list.json", &file);
    new.app().go_to("MOVE TO A NEW PC");
    new.frames(2);
    assert!(!new.can_use("Install…"));
    new.press("Open a saved list…");
    new.frames(3);
    new.until_sees("list.json, ");
    let name = new.buttons().into_iter().find(|name| name.starts_with("list.json, ")).expect("it is listed");
    new.press(&name);
    new.press("Open");
    new.until_sees("Nothing is ticked: choose what you want to have here, too. 1 thing of the list is here already.");
    new
}

#[test]
fn from_one_pc_to_another() {
    let mut rig = moved();
    assert!(rig.sees("Fedora Linux 45, saved on ") && rig.sees("https://example.org/one"));
    rig.press("Install…");
    rig.frames(2);
    assert!(rig.sees("Tick at least one box first."));
    rig.press("The whole list, closed");
    rig.frames(2);
    rig.picture("newpc");
    // the source first, and what was ticked besides waits for it
    rig.press("Set up One");
    rig.press("htop");
    rig.press("vim-enhanced");
    rig.press("Install Paint");
    rig.press("Install…");
    rig.asks("Apply these changes?");
    let said = rig.output();
    let whole = "1. Set up One\n     https://example.org/one\n     Its key is loaded from https://example.org/k.";
    assert!(said.contains(whole) && !said.contains("Install Paint"), "{said}");
    rig.pc.put("/etc/yum.repos.d/one.repo", REPOS);
    rig.answer("y");
    rig.until_sees("What you ticked besides the sources is still ticked. Press \"Install…\" again to go on.");
    assert!(rig.helper.asked().iter().any(|a| a.starts_with("add-source dnf id=one name=T25l baseurl=https://example.org/one signed=packages key=")));
    rig.idle();
    rig.helper.say("preview-install htop vim-enhanced", 0, &["htop  3.4", "vim-enhanced  9", "libncurses  6"]);
    rig.press("Install…");
    rig.asks("Apply these changes?");
    let said = rig.output();
    assert!(
        said.contains("These packages will be installed, with all that they need.") && said.contains("Install 2 packages (3):\n    htop  3.4"),
        "{said}"
    );
    assert!(said.contains("2. Install Paint"), "{said}");
    rig.answer("y");
    rig.idle();
    let asked = rig.helper.asked();
    let place = |action: &str| asked.iter().position(|a| a == action).unwrap_or_else(|| panic!("{action}: {asked:?}"));
    let app = format!("flatpak-app install flathub org.example.Paint/{}/stable", std::env::consts::ARCH);
    // what is ticked stays so after a new look, and that is all that is said about it
    rig.press("mc");
    rig.press("Rescan");
    rig.until_sees("2 things of the list are here already.");
    assert!(!rig.sees("What you ticked besides"));
    assert!(place("preview-install htop vim-enhanced") < place("install htop vim-enhanced") && place("install htop vim-enhanced") < place(&app));
}

/// Whoever opens another list sees nothing of the one before.
#[test]
fn one_list_after_the_other() {
    let mut rig = moved();
    let other = rig.pc.read("/home/alex/list.json").unwrap().replace("htop", "btop").replace("Fedora Linux 45", "Fedora Linux 44");
    rig.pc.put("/home/alex/second.json", &other);
    rig.press("The whole list, closed");
    rig.frames(2);
    rig.press("htop");
    rig.press("Open a saved list…");
    rig.frames(3);
    rig.until_sees("second.json, ");
    let name = rig.buttons().into_iter().find(|name| name.starts_with("second.json, ")).expect("it is listed");
    rig.press(&name);
    rig.press("Open");
    rig.until_sees("Fedora Linux 44, saved on ");
    rig.until_sees("Nothing is ticked: choose what you want to have here, too. 1 thing of the list is here already.");
    assert!(!rig.sees("htop"));
}

#[test]
fn a_file_that_is_something_else() {
    let mut rig = rig_with(on(true), 1120.0, 800.0);
    rig.pc.put("/home/alex/other.json", "{}");
    rig.app().go_to("MOVE TO A NEW PC");
    rig.frames(2);
    rig.press("Open a saved list…");
    rig.frames(3);
    rig.until_sees("other.json, ");
    let name = rig.buttons().into_iter().find(|name| name.starts_with("other.json, ")).expect("it is listed");
    rig.press(&name);
    rig.press("Open");
    rig.until_sees("The list couldn't be opened: this isn't a list of apps that this app has saved");
}

/// Whoever says yes to a source says yes to its address. And ten apps from one source need the same warning only once.
#[test]
fn what_is_asked_before_the_steps() {
    use crew::step::Fix;
    use std::collections::BTreeMap;
    use tux_crew::output::Part;
    let folder = tempfile::tempdir().unwrap();
    let pc = Pc::pretend(folder.path());
    let step =
        |id: &str, note: &str, confirm: &str| Fix { confirm: confirm.into(), lost: "Gone.".into(), ..Fix::admin(id, format!("Title of {id}"), note) };
    let fixes = [
        step("flatpak-remote one", "https://example.org/one.flatpakrepo", ""),
        step("flatpak-install one a", "a note", "Nobody has checked it."),
        Fix { lost: "Gone for good.".into(), ..step("flatpak-install two b", "", "Another one.") },
        step("flatpak-install one c", "", "Nobody has checked it."),
    ];
    let ask = tux_crew::run::what_happens(&pc, &fixes.iter().collect::<Vec<_>>(), &BTreeMap::new());
    let warned: Vec<&str> = ask.parts.iter().filter_map(|part| if let Part::Warn(text) = part { Some(&text[..]) } else { None }).collect();
    assert_eq!(warned, ["Nobody has checked it.", "Another one.", "Gone.", "Gone for good."]);
    let all = format!("{:?}", ask.parts);
    assert!(all.contains("https://example.org/one.flatpakrepo") && !all.contains("a note"), "{all}");
}
