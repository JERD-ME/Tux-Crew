// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Online access, and the questions of OpenSnitch, which a small stand-in for its service asks here.

mod common;

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use common::{Rig, rig_with};
use crew::base64;
use crew::pc::Pc;
use tux_crew::answers::{ABOUT, ADDRESS, LASTS};

const REST: &str = "Show the rest, with your password…";

/// One part of a message, as OpenSnitch writes it. Only for short ones.
fn part(field: u8, value: &[u8]) -> Vec<u8> {
    let number = if field < 16 { vec![field << 3 | 2] } else { vec![(field & 15) << 3 | 0x82, field >> 4] };
    [&number, &[value.len() as u8][..], value].concat()
}

fn text(field: u8, value: &str) -> Vec<u8> {
    part(field, value.as_bytes())
}

/// A connection of this program.
fn connection(program: &str, args: &[&str]) -> Vec<u8> {
    let mut all =
        [text(1, "tcp"), text(4, "93.184.216.34"), text(5, "example.org"), vec![6 << 3, 0xbb, 3], vec![8 << 3, 77], text(9, program)].concat();
    args.iter().for_each(|arg| all.extend(text(11, arg)));
    all
}

/// Speaks as much HTTP/2 as it needs to ask one thing after the other.
struct Service {
    stream: UnixStream,
    next: u32,
}

impl Service {
    fn new(path: &PathBuf) -> Service {
        let mut service = Service { stream: UnixStream::connect(path).unwrap(), next: 1 };
        service.stream.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        service.stream.write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n").unwrap();
        service.frame(4, 0, 0, &[]);
        service
    }

    fn frame(&mut self, kind: u8, flags: u8, call: u32, body: &[u8]) {
        let head = [&(body.len() as u32).to_be_bytes()[1..], &[kind, flags], &call.to_be_bytes()].concat();
        self.stream.write_all(&[&head, body].concat()).unwrap();
    }

    /// The bytes of the answer. Empty: there was none.
    fn call(&mut self, what: &str, message: &[u8]) -> Vec<u8> {
        let (call, path) = (self.next, format!("/protocol.UI/{what}"));
        self.next += 2;
        self.frame(1, 4, call, &[&[0x83, 0x86, 0x04, path.len() as u8], path.as_bytes()].concat());
        self.frame(0, 1, call, &[&[0][..], &(message.len() as u32).to_be_bytes(), message].concat());
        let mut said = vec![];
        loop {
            let mut head = [0; 9];
            self.stream.read_exact(&mut head).unwrap();
            let mut body = vec![0; u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize];
            self.stream.read_exact(&mut body).unwrap();
            let ours = head[5..] == call.to_be_bytes();
            if ours && head[3] == 0 {
                said.extend(&body);
            }
            if ours && head[4] & 1 != 0 {
                return said;
            }
        }
    }
}

/// Asks in another thread, as the service does, and gives what came back.
fn ask(path: &Path, message: Vec<u8>) -> Receiver<String> {
    let (tell, hear) = channel();
    let path = path.to_path_buf();
    std::thread::spawn(move || tell.send(String::from_utf8_lossy(&Service::new(&path).call("AskRule", &message)).into_owned()));
    hear
}

fn tools(pc: Pc) -> Pc {
    let pc = pc.answers(|cmd| match cmd {
        ["systemctl", "is-active", ..] => Some((0, "active".into())),
        ["opensnitchd", ..] => Some((0, String::new())),
        _ => None,
    });
    pc.put("/run/systemd/system/x", "");
    pc.put("/usr/lib/systemd/system/opensnitch.service", "");
    pc
}

/// The questions come here.
fn answers_here() -> (Rig, PathBuf) {
    let mut rig = rig_with(tools, 1120.0, 1200.0);
    let path = rig.pc.home.join("osui.sock");
    let settings = &rig.app().bridge.settings;
    settings.set(ADDRESS, &format!("unix://{}", path.display()));
    rig.app().bridge.answer_opensnitch();
    assert!(path.exists() && rig.app().bridge.answers.teller().is_some());
    (rig, path)
}

#[test]
fn a_program_wants_to_go_online() {
    let (mut rig, path) = answers_here();
    let said = ask(&path, connection("/usr/bin/curl", &["curl", "--user=me:geheim"]));
    rig.asks("Let curl go online?");
    let output = rig.output();
    for line in
        ["Program: /usr/bin/curl", "Where to: example.org:443 (tcp)", "Address: 93.184.216.34", "Process: 77", "until OpenSnitch starts again"]
    {
        assert!(output.contains(line), "no {line} in {output}");
    }
    assert!(!output.contains("geheim"), "the rest of a command can have a password in it");
    rig.picture("opensnitch-asks");
    rig.answer("y");
    let said = said.recv_timeout(Duration::from_secs(20)).unwrap();
    assert!(said.contains("allow") && said.contains("until restart") && said.contains("/usr/bin/curl") && !said.contains("example.org"), "{said:?}");
    // another answer, only for this place, and for good
    let settings = &rig.app().bridge.settings;
    settings.set(LASTS, "always");
    settings.set(ABOUT, "place");
    let said = ask(&path, connection("/usr/bin/python3.14", &["python3.14"]));
    rig.asks("Let python3.14 go online?");
    rig.answer("n");
    let said = said.recv_timeout(Duration::from_secs(20)).unwrap();
    assert!(said.contains("deny") && said.contains("always") && said.contains("example.org"), "{said:?}");
    assert!(!rig.output().contains("counts for all of them"), "it only counts for this place");
}

/// Somebody types in the live output or somewhere else when the question comes.
#[test]
fn what_was_typed_is_no_answer() {
    let (mut rig, path) = answers_here();
    let said = ask(&path, connection("/usr/bin/curl", &["curl"]));
    rig.asks("Let curl go online?");
    for typed in ["yesterday", "geheim", ""] {
        rig.answer(typed);
        rig.frames(5);
        assert!(rig.app().bridge.prompt.is_open(), "{typed:?} is no answer");
    }
    rig.key(egui::Key::Escape);
    rig.frames(5);
    assert!(rig.app().bridge.prompt.is_open());
    assert!(!rig.output().contains("geheim") && !rig.output().contains("yesterday"), "it can be a password: {}", rig.output());
    rig.answer("y");
    assert!(said.recv_timeout(Duration::from_secs(20)).unwrap().contains("allow"));
}

/// The settings say the same after an answer as before, so nothing of another job may take the question away.
#[test]
fn stop_leaves_the_question() {
    let (mut rig, path) = answers_here();
    let _said = ask(&path, connection("/usr/bin/curl", &["curl"]));
    rig.asks("Let curl go online?");
    rig.app().bridge.request_stop();
    rig.frames(3);
    assert!(rig.app().bridge.prompt.is_open());
}

#[test]
fn somebody_else_answers() {
    let mut rig = rig_with(tools, 1120.0, 1200.0);
    let path = rig.pc.home.join("osui.sock");
    let other = std::os::unix::net::UnixListener::bind(&path).unwrap();
    rig.app().bridge.settings.set(ADDRESS, &format!("unix://{}", path.display()));
    rig.app().bridge.answer_opensnitch();
    rig.app().go_to("ONLINE ACCESS");
    rig.until_sees("another window answers its questions");
    // no password is needed to end that
    assert!(rig.can_use("Who answers its questions…"));
    drop(other);
    let _ = std::fs::remove_file(&path);
    rig.until("it listens", |app| app.bridge.answers.teller().is_some());
}

#[test]
fn one_answer_for_all_scripts() {
    let (mut rig, path) = answers_here();
    let _said = ask(&path, connection("/usr/bin/python3.14", &["python3.14"]));
    rig.asks("Let python3.14 go online?");
    assert!(rig.warned("python3.14 runs programs that others wrote"));
}

#[test]
fn nobody_waits_for_the_answer_any_more() {
    let (mut rig, path) = answers_here();
    let mut service = Service::new(&path);
    let message = connection("/usr/bin/curl", &["curl"]);
    let head = format!("/protocol.UI/{}", "AskRule");
    service.frame(1, 4, 1, &[&[0x83, 0x86, 0x04, head.len() as u8], head.as_bytes()].concat());
    service.frame(0, 1, 1, &[&[0][..], &(message.len() as u32).to_be_bytes(), &message].concat());
    rig.asks("Let curl go online?");
    drop(service); // it was stopped
    rig.until("the question goes away", |app| !app.bridge.prompt.is_open());
    rig.frames(2);
    assert!(rig.output().contains("There was no answer, so OpenSnitch did what its own settings say."), "{}", rig.output());
}

#[test]
fn the_window_closes_without_an_answer() {
    let (mut rig, path) = answers_here();
    let said = ask(&path, connection("/usr/bin/curl", &["curl"]));
    rig.asks("Let curl go online?");
    rig.app().bridge.refuse();
    rig.frames(2);
    // neither yes nor no: it does what its own settings say
    assert_eq!(said.recv_timeout(Duration::from_secs(20)).unwrap(), "");
}

#[test]
fn rules_and_who_answers() {
    let mut rig = rig_with(tools, 1120.0, 1200.0);
    let path = rig.pc.home.join("osui.sock");
    rig.app().go_to("ONLINE ACCESS");
    rig.until_usable(REST);
    rig.until_sees("OpenSnitch is on, and its questions aren't answered here.");
    let address = format!("address unix://{}", path.display());
    let rule = r#"{"name":"no-curl","action":"deny","duration":"always","enabled":true,"operator":{"type":"simple","operand":"process.path","data":"/usr/bin/curl"}}"#;
    let line = format!("no-curl.json\t{rule}");
    rig.helper.say("look-snitch", 0, &["@@ state", "runs yes", "starts yes", &address, "default allow", "@@ rules", &line]);
    rig.press(REST);
    rig.idle();
    rig.read("the rules are there", |lines| lines.iter().any(|line| line.starts_with("curl, ")));
    assert!(rig.sees("When nobody answers, a program may go online. 1 rule, 1 of them blocks"), "{:?}", rig.lines());
    rig.choose("curl, ");
    rig.press("Stop using the rule…");
    rig.asks("Stop using the rule no-curl?");
    rig.answer("y");
    rig.idle();
    let wanted = format!("snitch rule {} off", base64::encode(b"no-curl.json"));
    assert!(rig.helper.asked().contains(&wanted), "{:?}", rig.helper.asked());
    // from now on, this window answers
    rig.press("Who answers its questions…");
    rig.take("Who answers", "Tux Crew, while it is open");
    rig.take("An answer counts", "always");
    rig.press("Save");
    rig.until("it listens", |app| app.bridge.answers.teller().is_some());
    assert_eq!(rig.app().bridge.settings.or(LASTS, ""), "always");
    // what went online since then is in the list, and can become a rule
    let event = [text(1, "2026-12-31 21:00:00"), part(2, &connection("/usr/bin/wget", &[]))].concat();
    let ping = part(2, &part(17, &event));
    let mut service = Service::new(&path);
    service.call("Ping", &ping);
    rig.until_sees("its questions are answered here while Tux Crew is open");
    rig.read("the new one is there", |lines| lines.iter().any(|line| line.starts_with("wget, example.org:443, Allowed")));
    rig.picture("online-access");
    rig.choose("wget, example.org:443");
    rig.press("Block it…");
    rig.press("Go on…");
    rig.asks("Block wget from going online?");
    rig.answer("y");
    rig.idle();
    let wanted = format!("snitch add deny {} {}", base64::encode(b"/usr/bin/wget"), base64::encode(b"example.org"));
    assert!(rig.helper.asked().contains(&wanted), "{:?}", rig.helper.asked());
    rig.choose("wget, example.org:443");
    rig.press("Allow it…");
    rig.press("Go on…");
    rig.asks("Allow wget to go online?");
    assert!(rig.output().contains("A rule that blocks exactly this is switched off."));
    rig.answer("n");
    rig.press("When nobody answers…");
    rig.take("Without an answer", "the program is blocked");
    rig.press("Go on…");
    rig.asks("Block what nobody has answered?");
    assert!(rig.output().replace('\n', " ").contains("That can also stop updates and the clock."));
    rig.answer("n");
    // and back: the socket goes
    rig.press("Who answers its questions…");
    rig.take("Who answers", "the window of OpenSnitch, or nobody");
    rig.press("Save");
    rig.until("it stops", |app| app.bridge.answers.teller().is_none());
    assert!(!path.exists());
}
