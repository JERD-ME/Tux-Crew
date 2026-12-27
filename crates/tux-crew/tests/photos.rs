// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Photos, with real files in a made-up home folder.

mod common;

use common::rig_with;

/// The smallest thing that is built like a JPEG, with a text in it or without.
fn jpeg(text: &str) -> Vec<u8> {
    let part = |mark: u8, body: &[u8]| [&[0xFF, mark][..], &((body.len() + 2) as u16).to_be_bytes(), body].concat();
    let text = if text.is_empty() { vec![] } else { part(0xFE, text.as_bytes()) };
    [&[0xFF, 0xD8][..], &text, &part(0xDA, &[1, 1, 0, 0, 63, 0]), &[5, 6, 7, 0xFF, 0xD9]].concat()
}

#[test]
fn a_folder_is_cleaned() {
    let mut rig = rig_with(
        |pc| {
            for (name, data) in [("a.jpg", jpeg("hello")), ("b.jpg", jpeg("")), ("c.jpg", b"text".to_vec()), ("d.jpg", jpeg("you"))] {
                let file = pc.home.join("Pictures").join(name);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, data).unwrap();
            }
            pc
        },
        1120.0,
        1000.0,
    );
    let folder = rig.pc.home.join("Pictures");
    rig.app().go_to("PHOTOS");
    rig.read("the page has looked", |_| true);
    rig.picture("photos1");
    assert!(rig.sees("The list is empty. Nothing is looked at before you add it.") && !rig.can_use("Clean all in the list…"));
    rig.press("Add a folder…");
    rig.until("the picker is there", |app| !app.sheets.is_empty());
    rig.frames(20);
    rig.press("Choose");
    rig.read("the pictures are there", |lines| lines.len() > 4);
    rig.picture("photos2");
    assert!(!rig.sees("Looking for pictures in this folder…"));
    let lines = rig.lines();
    assert_eq!(lines[0], "Tell something about you (2)");
    for line in ["a.jpg, Other hidden data, ", "b.jpg, Nothing hidden, ", "c.jpg, Can't be cleaned here, "] {
        assert!(lines.iter().any(|l| l.starts_with(line)), "{line} in {lines:#?}");
    }
    rig.choose("d.jpg, ");
    rig.press("Take off the list");
    rig.read("it is gone", |lines| !lines.iter().any(|l| l.starts_with("d.jpg")));
    rig.picture("photos3");
    rig.press("Clean all in the list…");
    rig.asks("Clean ~/Pictures/a.jpg?");
    rig.answer("y");
    rig.read("it is clean", |lines| lines.iter().any(|l| l.starts_with("a.jpg, Nothing hidden")));
    assert!(rig.output().contains("1 picture is clean now."));
    assert_eq!(std::fs::read(folder.join("a.jpg")).unwrap(), jpeg(""));
    assert_eq!(std::fs::read(folder.join("d.jpg")).unwrap(), jpeg("you"));
    assert!(!rig.can_use("Clean all in the list…"));
    rig.press("Empty the list");
    rig.read("it is empty", |lines| lines.is_empty());
}
