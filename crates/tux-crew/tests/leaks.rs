// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view Leaked passwords of the page Accounts, with a server that this test runs. What is typed must stay on that page.

mod common;

use std::io::{Read, Write};
use std::net::TcpListener;

use common::rig_with;

#[test]
fn a_password_is_looked_up_and_forgotten() {
    let mut rig = rig_with(|pc| pc, 1120.0, 800.0);
    let door = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://127.0.0.1:{}/range/", door.local_addr().unwrap().port());
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let mut asked = vec![];
        // the checksum of "password" is 5BAA6 1E4C9B93F3F0682250B6CF8331B7EE68FD8
        let other = "0018A45C4D1DEF81644B54AB7F969B88D65:1\r\n";
        for (n, says) in ["1E4C9B93F3F0682250B6CF8331B7EE68FD8:1234567\r\n", other, other].into_iter().enumerate() {
            let (mut line, _) = door.accept().unwrap();
            let mut text = [0; 4096];
            let size = line.read(&mut text).unwrap();
            asked.push(String::from_utf8_lossy(&text[..size]).into_owned());
            if n == 2 {
                wait.recv().unwrap();
            }
            write!(line, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{says}", says.len()).unwrap();
        }
        asked
    });
    rig.app().go_to("LEAKED PASSWORDS");
    rig.app().pages.leaks.address = address;
    rig.frames(3);
    assert!(!rig.can_use("Look it up"));
    assert!(rig.sees("the first 5 of its 40 characters are sent to api.pwnedpasswords.com"));
    rig.write("Password to look up", "password");
    assert!(rig.can_use("Look it up"));
    rig.press("Look it up");
    rig.until("there is an answer", |app| app.pages.leaks.answer().is_some());
    rig.frames(3);
    assert!(rig.sees("This password was found 1,234,567 times in leaks."), "{:?}", rig.app().pages.leaks.answer());
    assert!(!rig.can_use("Look it up"), "the field is empty again");
    rig.picture("leaks");
    rig.write("Password to look up", "another one");
    assert!(rig.app().pages.leaks.answer().is_none(), "that was about the first one");
    rig.press("Look it up");
    rig.until("there is an answer", |app| app.pages.leaks.answer().is_some_and(|a| a.contains("isn't in any known leak")));
    // an answer that comes while the next one is typed isn't about that one
    rig.write("Password to look up", "one more");
    rig.press("Look it up");
    rig.write("Password to look up", "a good one");
    go.send(()).unwrap();
    let asked = server.join().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    rig.frames(5);
    assert!(rig.app().pages.leaks.answer().is_none() && rig.can_use("Look it up"));
    assert!(asked[0].starts_with("GET /range/5BAA6 ") && !asked.concat().contains("password") && !asked.concat().contains("another"));
    // it is nowhere else
    rig.write("Password to look up", "a third one");
    rig.app().go_to("ACCOUNTS");
    rig.frames(3);
    rig.app().go_to("LEAKED PASSWORDS");
    rig.frames(3);
    assert!(!rig.can_use("Look it up") && rig.app().pages.leaks.answer().is_none());
    assert!(!rig.output().contains("password") && crew::history::runs(&rig.pc).is_empty());
}
