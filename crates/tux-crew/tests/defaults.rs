// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view Default apps of the page Startup.

mod common;

use common::rig_with;
use crew::pc::Pc;

fn made(pc: Pc) -> Pc {
    let entry = |id: &str, name: &str, types: &str| {
        let text = format!("[Desktop Entry]\nType=Application\nName={name}\nExec={id} %U\nMimeType={types};\n");
        pc.put(&format!("/usr/share/applications/{id}.desktop"), text);
    };
    entry("fox", "Fox Browser", "x-scheme-handler/http;x-scheme-handler/https;text/html;application/pdf");
    entry("bird", "Bird", "x-scheme-handler/http;x-scheme-handler/https;text/html;application/xhtml+xml");
    entry("play", "Player", "video/mp4;video/webm;video/x-matroska;audio/mpeg");
    entry("see", "Pictures of the desktop", "image/jpeg;image/png;application/pdf");
    pc.put(
        "/home/alex/.config/mimeapps.list",
        "[Default Applications]\nx-scheme-handler/https=fox.desktop;\nx-scheme-handler/http=fox.desktop;\nimage/jpeg=gone.desktop;\nimage/gif=gone.desktop;\n\
         application/x-thing=other.desktop;\n",
    );
    pc.programs(&[("fox", 0, ""), ("bird", 0, ""), ("play", 0, ""), ("see", 0, "")])
}

#[test]
fn another_app_opens_the_links_and_dead_choices_go() {
    let mut rig = rig_with(made, 1120.0, 800.0);
    rig.app().go_to("DEFAULT APPS");
    rig.read("what opens what", |lines| lines.iter().any(|l| l.contains("Web links")));
    let lines = rig.lines();
    let has = |wanted: &str| lines.iter().any(|l| l.contains(wanted));
    assert!(has("Web links and pages, Fox Browser, some of them Bird, You"), "{lines:#?}");
    assert!(has("Videos, Player, Nobody") && has("PDF files, Not chosen, Nobody") && !has("Archives"), "{lines:#?}");
    assert!(has("gone.desktop, Isn't on this PC any more, 2 types") && has("Choices that lead nowhere"), "{lines:#?}");
    rig.choose("Pictures, Pictures of the desktop");
    assert!(rig.sees("Your choice was gone.desktop, which isn't on this PC any more."));
    rig.picture("defaults");
    rig.choose("Web links and pages, Fox");
    rig.press("Change…");
    rig.frames(2);
    rig.take("Open with", "Bird");
    rig.picture("defaults-change");
    rig.press("Save");
    rig.idle();
    rig.read("the new one", |lines| lines.iter().any(|l| l.contains("Web links and pages, Bird, You")));
    rig.press("Take all of these away…");
    rig.asks("Take away choices that lead nowhere?");
    assert!(rig.output().contains("gone.desktop: image/gif, image/jpeg") && rig.output().contains("other.desktop: application/x-thing"));
    rig.answer("y");
    rig.idle();
    rig.read("the list without them", |lines| !lines.iter().any(|l| l.contains("lead nowhere")));
    let text = std::fs::read_to_string(rig.pc.path("/home/alex/.config/mimeapps.list")).unwrap();
    assert_eq!(
        text,
        "[Default Applications]\nx-scheme-handler/https=bird.desktop;fox.desktop;\nx-scheme-handler/http=bird.desktop;fox.desktop;\n\
         text/html=bird.desktop;\napplication/xhtml+xml=bird.desktop;\n"
    );
}

#[test]
fn a_command_of_plasma_stays_until_something_else_is_taken() {
    let set = "[General]\nBrowserApplication=!fox --private\n";
    let with = |pc: Pc| {
        let pc = made(pc).with_env("XDG_CURRENT_DESKTOP", "KDE");
        pc.put("/home/alex/.config/kdeglobals", set);
        pc
    };
    let mut rig = rig_with(with, 1120.0, 800.0);
    rig.app().go_to("DEFAULT APPS");
    rig.read("what opens what", |lines| lines.iter().any(|l| l.starts_with("Web links and pages, fox --private, You")));
    rig.choose("Web links and pages, fox");
    rig.press("Change…");
    rig.frames(2);
    rig.press("Save");
    rig.idle();
    assert!(rig.sees("This one is in use already."), "{:?}", rig.lines());
    assert_eq!(std::fs::read_to_string(rig.pc.path("/home/alex/.config/kdeglobals")).unwrap(), set);
    rig.take("Open with", "Bird");
    rig.press("Save");
    // the page can't bring the command back, so it asks first
    rig.asks("Open with Bird: Web links and pages?");
    assert_eq!(std::fs::read_to_string(rig.pc.path("/home/alex/.config/kdeglobals")).unwrap(), set);
    rig.answer("y");
    rig.idle();
    rig.read("the new one", |lines| lines.iter().any(|l| l.contains("Web links and pages, Bird, You")));
}
