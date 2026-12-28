// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The update of the app from its own window, against a made-up GitHub.

mod common;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use common::rig_with;
use crew::pc::Pc;
use sha2::{Digest, Sha256};

const FILE: &str = if cfg!(target_arch = "aarch64") { "Tux_Crew-aarch64.AppImage" } else { "Tux_Crew-x86_64.AppImage" };

fn made(code: &str) -> Vec<u8> {
    let mut all = vec![0; 5000];
    all[..5].copy_from_slice(b"\x7fELF\x02");
    all[8..11].copy_from_slice(b"AI\x02");
    all[40..48].copy_from_slice(&4872_u64.to_le_bytes());
    all[58..60].copy_from_slice(&64_u16.to_le_bytes());
    all[60..62].copy_from_slice(&2_u16.to_le_bytes());
    all.extend(b"hsqs");
    all.extend(code.as_bytes());
    all
}

/// Answers with a release whose file is `served` but should be `meant`.
fn github(meant: Vec<u8>, served: Vec<u8>) -> String {
    let door = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}/", door.local_addr().unwrap().port());
    let hash: String = Sha256::digest(&meant).iter().map(|b| format!("{b:02x}")).collect();
    let releases = format!(
        r#"[{{"tag_name": "9.0", "published_at": "2099-06-01T10:00:00Z", "html_url": "https://github.com/JERD-ME/Tux-Crew/releases/tag/9.0", "prerelease": false,
        "assets": [{{"name": "{FILE}", "size": {}, "digest": "sha256:{hash}", "browser_download_url": "{base}app"}}]}}]"#,
        meant.len()
    );
    std::thread::spawn(move || {
        for link in door.incoming() {
            let (mut link, mut asked, mut piece) = (link.unwrap(), Vec::new(), [0; 4096]);
            while !asked.ends_with(b"\r\n\r\n") {
                match link.read(&mut piece) {
                    Ok(n @ 1..) => asked.extend(&piece[..n]),
                    _ => break,
                }
            }
            let body = if asked.starts_with(b"GET /app ") { &served[..] } else { releases.as_bytes() };
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = link.write_all(&[head.as_bytes(), body].concat());
        }
    });
    base
}

fn rig(served: &str) -> (common::Rig, std::path::PathBuf) {
    let base = github(made("new"), made(served));
    let mut place = std::path::PathBuf::new();
    let rig = rig_with(
        |pc| {
            let app = pc.home.join("Apps").join(FILE);
            std::fs::create_dir_all(app.parent().unwrap()).unwrap();
            std::fs::write(&app, made("old")).unwrap();
            std::fs::set_permissions(&app, std::fs::Permissions::from_mode(0o755)).unwrap();
            place = app.clone();
            pc.with_env("APPIMAGE", &app).with_env("RELEASES", &base).answers(|command| match command {
                [_, "--version"] => Some((0, "Tux Crew 9.0".into())),
                _ => None,
            })
        },
        1100.0,
        1000.0,
    );
    (rig, place)
}

#[test]
fn it_updates_itself_after_a_question() {
    let (mut rig, app) = rig("new");
    rig.app().go_to("SETTINGS");
    rig.frames(2);
    assert!(!rig.can_use("Update now…"));
    rig.press("Check for updates");
    rig.until("the answer is there", |app| app.pages.settings.can_update());
    rig.frames(2);
    assert!(rig.sees("There is a newer release, from 2099-06-01."), "{:?}", rig.lines());
    rig.picture("update");
    rig.press("Update now…");
    rig.asks("Update Tux Crew to 9.0?");
    assert!(rig.output().contains("The version you have now stays beside it"), "{}", rig.output());
    rig.answer("n");
    rig.idle();
    rig.frames(3);
    assert_eq!(std::fs::read(&app).unwrap(), made("old"));
    rig.press("Update now…");
    rig.asks("Update Tux Crew to 9.0?");
    rig.answer("y");
    rig.asks("Start the new version now?");
    assert_eq!(std::fs::read(&app).unwrap(), made("new"));
    rig.answer("n");
    rig.frames(3);
    assert!(rig.sees("Version 9.0 is in place.") && !rig.can_use("Update now…") && !rig.app().again);
    rig.picture("updated");
    rig.press("Start the new version…");
    rig.asks("Start the new version now?");
    rig.answer("y");
    rig.frames(3);
    assert!(rig.app().again);
    assert!(app.with_file_name(format!("{FILE}.previous")).exists());
}

#[test]
fn a_damaged_file_replaces_nothing() {
    let (mut rig, app) = rig("bad");
    rig.app().go_to("SETTINGS");
    rig.frames(2);
    rig.press("Check for updates");
    rig.until("the answer is there", |app| app.pages.settings.can_update());
    rig.frames(2);
    rig.press("Update now…");
    rig.asks("Update Tux Crew to 9.0?");
    rig.answer("y");
    rig.idle();
    rig.frames(3);
    assert!(rig.output().contains("The checksum isn't right"), "{}", rig.output());
    assert_eq!(std::fs::read(&app).unwrap(), made("old"));
    assert_eq!(std::fs::read_dir(app.parent().unwrap()).unwrap().count(), 1);
    assert!(rig.can_use("Update now…"));
}

/// A PC with ClamAV, firewalld and Flatpak, where the first and the last can be updated until `done` says otherwise.
fn with_tools(done: Arc<AtomicBool>) -> common::Rig {
    let base = github(made("new"), made("new"));
    let prepare = |pc: Pc| {
        for name in ["clamscan", "firewall-cmd", "flatpak"] {
            let file = pc.path("/usr/bin").join(name);
            std::fs::write(&file, "#!/bin/sh\nexit 1\n").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = pc.path("/usr/bin");
        pc.with_env("PATH", path).with_env("RELEASES", &base).answers(move |command| {
            let (whole, done) = (command.join(" "), done.load(Ordering::SeqCst));
            let (clam, flat) = if done { ("1.4.4-1.fc45", "1.18.3-1.fc45") } else { ("1.4.3-1.fc45", "1.18.2-1.fc45") };
            Some(match &whole {
                all if all.starts_with("rpm -qf") => (0, "clamav\nfirewalld\nflatpak\n".into()),
                all if all.starts_with("rpm -q --qf") => (0, format!("clamav {clam}\nfirewalld 2.4.1-1.fc45\nflatpak {flat}\n")),
                all if all.starts_with("dnf check-upgrade") && !done => (
                    100,
                    "clamav.x86_64  1.4.4-1.fc45  updates\nflatpak.x86_64  1.18.3-1.fc45  updates\nkernel.x86_64  7.0.1-1.fc45  updates\n".into(),
                ),
                all if all.starts_with("dnf") => (0, String::new()),
                _ => return None,
            })
        })
    };
    rig_with(prepare, 1100.0, 1000.0)
}

#[test]
fn the_same_button_checks_the_tools() {
    let done = Arc::new(AtomicBool::new(false));
    let mut rig = with_tools(done.clone());
    rig.helper.say("upgrade", 0, &["Complete!"]);
    rig.app().go_to("SETTINGS");
    rig.frames(2);
    rig.press("Check for updates");
    rig.until("both answers are there", |app| app.pages.settings.tools_waiting() == 2 && app.pages.settings.can_update());
    rig.frames(2);
    assert!(
        rig.sees(
            "2 of the 3 tools that Tux Crew works with have an update: ClamAV 1.4.3-1.fc45 -> 1.4.4-1.fc45, Flatpak 1.18.2-1.fc45 -> 1.18.3-1.fc45."
        ),
        "{:?}",
        rig.lines()
    );
    assert!(!rig.can_use("Updates for 2 tools"), "{:?}", rig.buttons());
    assert!(rig.sees("The newest release is from 2099-06-01."));
    rig.picture("tools");
    rig.press("List the tools");
    rig.frames(2);
    let listed = rig.output();
    assert!(
        listed.contains("firewalld 2.4.1-1.fc45 (Firewall, dnf)") && listed.contains("Flatpak 1.18.2-1.fc45 -> 1.18.3-1.fc45 (Installed apps, dnf)"),
        "{listed}"
    );
    rig.picture("tools-listed");
    rig.press("Install system updates…");
    rig.asks("Install system updates?");
    assert!(rig.output().contains("not only those of the tools") && rig.output().contains("ClamAV 1.4.3-1.fc45 -> 1.4.4-1.fc45"));
    rig.answer("n");
    rig.idle();
    assert!(!rig.helper.asked().contains(&"upgrade".to_string()));
    rig.press("Install system updates…");
    rig.asks("Install system updates?");
    done.store(true, Ordering::SeqCst);
    rig.answer("y");
    rig.until("it has looked again", |app| app.pages.settings.tools_waiting() == 0);
    rig.frames(2);
    assert!(rig.helper.asked().contains(&"upgrade".to_string()));
    assert!(rig.sees("The 3 tools that Tux Crew works with are up to date.") && !rig.can_use("Install system updates…"), "{:?}", rig.lines());
}

#[test]
fn once_a_day_by_itself() {
    let mut rig = with_tools(Arc::default());
    rig.app().go_to("SETTINGS");
    rig.frames(2);
    assert!(!rig.can_use("Updates for 2 tools"));
    rig.press("Look for updates once a day");
    rig.until("the tools were looked at", |app| app.pages.settings.tools_waiting() == 2);
    rig.app().go_to("FILES");
    rig.frames(2);
    // the new version of the app itself comes first
    rig.until("so was the app", |app| app.pages.settings.news.is_some());
    rig.frames(2);
    assert!(rig.can_use("New version of Tux Crew") && !rig.can_use("Updates for 2 tools"));
    let before = crew::settings::Settings::of(&rig.pc).get("tools-asked");
    assert!(before.is_some_and(|at| at.parse::<i64>().is_ok()));
}
