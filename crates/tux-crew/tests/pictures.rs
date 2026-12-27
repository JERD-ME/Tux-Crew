// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Drawings that other programs brought along. None of them may end the app, stop it or make it read other files.

use std::path::Path;
use std::time::{Duration, Instant};

use tux_crew::image::{Picture, draw_apart};

fn drawing(folder: &Path, inside: &str) -> Option<Picture> {
    let path = folder.join("a.svg");
    let head = r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 128 128">"#;
    std::fs::write(&path, format!("{head}{inside}</svg>")).unwrap();
    Picture::read(&path)
}

#[test]
fn a_drawing_that_cannot_be_drawn_is_only_left_out() {
    draw_apart(env!("CARGO_BIN_EXE_tux-crew"));
    let folder = tempfile::tempdir().unwrap();
    let good = drawing(folder.path(), r#"<rect width="64" height="128" fill="red"/>"#).expect("a picture");
    assert_eq!((good.wide, good.high, good.dots[0], good.dots[255]), (256, 256, [255, 0, 0, 255], [0; 4]));
    let secret = folder.path().join("other.svg");
    std::fs::write(&secret, r#"<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9"><rect width="9" height="9"/></svg>"#).unwrap();
    let other = format!(r#"<image width="64" height="64" xlink:href="{}"/>"#, secret.display());
    // ten times ten times ten …
    let mut many = String::from(r#"<rect id="a0" width="9" height="9"/>"#);
    for n in 1..12 {
        many += &format!(r##"<g id="a{n}">{}</g>"##, format!(r##"<use xlink:href="#a{}"/>"##, n - 1).repeat(10));
    }
    let start = Instant::now();
    for bad in [
        r#"<path d="M54 26V118H20Q1-1e9 118 14z"/>"#,
        r#"<circle cx="60" cy="60" r="99999999999"/>"#,
        r#"<path d="M97 34V112" stroke="red" stroke-width="1e12"/>"#,
        r##"<clipPath id="c"><path d="M54 26V118H20Q1-1e9 118 14z"/></clipPath><rect width="99" height="99" clip-path="url(#c)"/>"##,
        r#"<image width="64" height="64" xlink:href="/dev/zero"/>"#,
        r##"<filter id="f"><feGaussianBlur stdDeviation="1e9"/></filter><rect width="99" height="99" filter="url(#f)"/>"##,
        &other,
        &many,
        "<rect",
    ] {
        assert!(drawing(folder.path(), bad).is_none(), "{:.200}", bad);
    }
    assert!(start.elapsed() < Duration::from_secs(60), "it took {:?}", start.elapsed());
}
