// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Answers the questions of OpenSnitch. Its service runs as root and looks for a window at a socket, to which it speaks gRPC: HTTP/2 with messages in
//! the format of Protocol Buffers. Only as much of both is here as it uses.

use std::collections::VecDeque;
use std::os::fd::AsFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};
use serde_json::{Value, json};

use super::http::{self, CANCELLED, Call, UNKNOWN};
use super::wire::{self, Wire};

/// OpenSnitch waits two minutes for an answer.
pub const PATIENCE: Duration = Duration::from_secs(115);
/// So many connections are kept.
const RECENT: usize = 300;

/// A program that wants to go online.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Connection {
    /// tcp, udp, tcp6 ...
    pub protocol: String,
    pub address: String,
    /// Empty: nobody asked for a name before.
    pub host: String,
    pub port: u32,
    pub user: u32,
    pub pid: u32,
    pub program: String,
    pub args: Vec<String>,
}

impl Connection {
    fn read(bytes: &[u8]) -> Connection {
        let mut all = Connection::default();
        for (field, value) in wire::fields(bytes) {
            match (field, value) {
                (1, Wire::Bytes(b)) => all.protocol = wire::text(b),
                (4, Wire::Bytes(b)) => all.address = wire::text(b),
                (5, Wire::Bytes(b)) => all.host = wire::text(b),
                (6, Wire::Number(n)) => all.port = n as u32,
                (7, Wire::Number(n)) => all.user = n as u32,
                (8, Wire::Number(n)) => all.pid = n as u32,
                (9, Wire::Bytes(b)) => all.program = wire::text(b),
                (11, Wire::Bytes(b)) => all.args.push(wire::text(b)),
                _ => {}
            }
        }
        all
    }

    /// Where it wants to go, for people to read.
    pub fn to(&self) -> String {
        let place = if self.host.is_empty() { &self.address } else { &self.host };
        if place.contains(':') { format!("[{place}]:{}", self.port) } else { format!("{place}:{}", self.port) }
    }
}

/// A connection that was let through or not.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    /// "2026-12-31 21:03:07", as OpenSnitch writes it.
    pub at: String,
    pub connection: Connection,
    /// The rule that decided. Empty: none did.
    pub rule: String,
    pub allowed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lasts {
    Once,
    /// Until OpenSnitch starts again.
    Restart,
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum About {
    /// Wherever the program goes.
    Program,
    /// This program, and only to this place.
    Place,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Answer {
    pub allow: bool,
    pub lasts: Lasts,
    pub about: About,
}

pub struct Question {
    pub connection: Connection,
    answer: Sender<Answer>,
    over: Arc<AtomicBool>,
}

impl Question {
    /// Without an answer, OpenSnitch does what its settings say.
    pub fn answer(self, answer: Answer) {
        let _ = self.answer.send(answer);
    }

    /// Becomes true when OpenSnitch doesn't wait for it any more.
    pub fn over(&self) -> Arc<AtomicBool> {
        self.over.clone()
    }
}

/// What OpenSnitch has told since the server started.
#[derive(Debug, Clone, Default)]
pub struct Told {
    pub connected: bool,
    pub accepted: u64,
    pub dropped: u64,
    /// The newest last.
    pub recent: VecDeque<Event>,
}

type Hear = Arc<dyn Fn(Question) + Send + Sync>;

struct Shared {
    told: Mutex<Told>,
    hear: Hear,
    stop: AtomicBool,
    /// The connections that are open. OpenSnitch opens a new one before it sees that the old one is gone.
    open: Mutex<Vec<UnixStream>>,
}

impl Shared {
    fn told(&self) -> MutexGuard<'_, Told> {
        self.told.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn open(&self) -> MutexGuard<'_, Vec<UnixStream>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Trouble {
    /// Another window answers already.
    Taken,
    /// It is told to look somewhere else than at a socket of this PC.
    Elsewhere,
    Failed(String),
}

/// Answers until it is dropped.
pub struct Server {
    shared: Arc<Shared>,
    path: PathBuf,
    /// The device and the number of the socket.
    own: (u64, u64),
}

/// What it was told, for others.
#[derive(Clone)]
pub struct Teller(Arc<Shared>);

impl Teller {
    pub fn told(&self) -> Told {
        self.0.told().clone()
    }
}

fn number_of(path: &Path) -> std::io::Result<(u64, u64)> {
    std::fs::symlink_metadata(path).map(|file| (file.dev(), file.ino()))
}

impl Server {
    /// address: where OpenSnitch looks for a window, such as "unix:///tmp/osui.sock". hear: gets the questions, in another thread.
    pub fn start(address: &str, hear: Hear) -> Result<Server, Trouble> {
        let path = address.strip_prefix("unix:").map(|rest| format!("/{}", rest.trim_start_matches('/'))).ok_or(Trouble::Elsewhere)?;
        Server::at(Path::new(&path), hear)
    }

    fn at(path: &Path, hear: Hear) -> Result<Server, Trouble> {
        let failed = |e: std::io::Error| Trouble::Failed(crate::text::reason(&e));
        if UnixStream::connect(path).is_ok() {
            return Err(Trouble::Taken);
        }
        // a wrong address in the settings must not cost a file
        if std::fs::symlink_metadata(path).is_ok_and(|there| !there.file_type().is_socket()) {
            return Err(Trouble::Elsewhere);
        }
        // one that nobody listens to is left from a window that was cut off
        if let Err(e) = std::fs::remove_file(path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(failed(e));
        }
        let listener = UnixListener::bind(path).map_err(failed)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(failed)?;
        let own = number_of(path).map_err(failed)?;
        listener.set_nonblocking(true).map_err(failed)?;
        let shared = Arc::new(Shared { told: Mutex::default(), hear, stop: AtomicBool::new(false), open: Mutex::default() });
        let ours = shared.clone();
        std::thread::Builder::new().name("opensnitch".into()).spawn(move || listen(&listener, &ours)).map_err(failed)?;
        Ok(Server { shared, path: path.into(), own })
    }

    pub fn teller(&self) -> Teller {
        Teller(self.shared.clone())
    }

    /// OpenSnitch only reads what it does without an answer when it finds a window. So it has to find this one again.
    pub fn meet_again(&self) {
        self.close();
    }

    fn close(&self) {
        self.shared.open().iter().for_each(|stream| drop(stream.shutdown(std::net::Shutdown::Both)));
    }

    /// False: another window has put its own socket in the place of this one.
    pub fn is_heard(&self) -> bool {
        number_of(&self.path).is_ok_and(|now| now == self.own)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if self.is_heard() {
            let _ = std::fs::remove_file(&self.path);
        }
        // questions that are still open end with them
        self.close();
    }
}

fn listen(listener: &UnixListener, shared: &Arc<Shared>) {
    let own = nix::unistd::getuid().as_raw();
    while !shared.stop.load(Ordering::Relaxed) {
        let _ = poll(&mut [PollFd::new(listener.as_fd(), PollFlags::POLLIN)], PollTimeout::from(1000u16));
        let Ok((stream, _)) = listener.accept() else { continue };
        // the socket is closed to others, and this makes sure of it
        if !getsockopt(&stream, PeerCredentials).is_ok_and(|who| [0, own].contains(&who.uid())) || stream.set_nonblocking(false).is_err() {
            continue;
        }
        let shared = shared.clone();
        let _ = std::thread::Builder::new().name("opensnitch".into()).spawn(move || speak(stream, &shared));
    }
}

fn speak(stream: UnixStream, shared: &Arc<Shared>) {
    use std::os::fd::AsRawFd;
    let Ok(ours) = stream.try_clone() else { return };
    let number = ours.as_raw_fd();
    // both change together: the end of an old connection can come in the same moment as a new one
    let change = |does: &mut dyn FnMut(&mut Vec<UnixStream>)| {
        let mut open = shared.open();
        does(&mut open);
        shared.told().connected = !open.is_empty();
    };
    let mut ours = Some(ours);
    change(&mut |open| open.extend(ours.take()));
    if !shared.stop.load(Ordering::Relaxed) {
        http::serve(stream, &mut |call| answer(call, shared));
    }
    change(&mut |open| open.retain(|one| one.as_raw_fd() != number));
}

fn answer(call: Call, shared: &Arc<Shared>) {
    let number = |field: u32| {
        let id = wire::fields(&call.message).find_map(|(one, value)| if one == field { value.number() } else { None });
        wire::Message::default().number(1, id.unwrap_or(0)).0
    };
    let reply = match &call.what[..] {
        "Ping" => {
            listen_to(&call.message, shared);
            Ok(number(1))
        }
        "PostAlert" => Ok(number(1)),
        "Subscribe" | "AskRule" => {
            let shared = shared.clone();
            let work = move || {
                if call.what == "AskRule" {
                    return ask(call, &shared);
                }
                // its own settings come back, so that the default stays what the user has chosen
                let settings = call.message.clone();
                call.answer(Ok(settings));
            };
            let _ = std::thread::Builder::new().name("opensnitch".into()).spawn(work);
            return;
        }
        // stays open until OpenSnitch goes. Nothing has to be sent: it sees by itself when a rule changes
        "Notifications" => return,
        _ => Err(UNKNOWN),
    };
    call.answer(reply);
}

/// Waits for the answer of the user.
fn ask(call: Call, shared: &Shared) {
    let connection = Connection::read(&call.message);
    let (answer, hears) = channel();
    let over = Arc::new(AtomicBool::new(false));
    (shared.hear)(Question { connection: connection.clone(), answer, over: over.clone() });
    let since = Instant::now();
    let reply = loop {
        match hears.recv_timeout(Duration::from_millis(500)) {
            Ok(said) => break Ok(rule(&connection, said)),
            Err(RecvTimeoutError::Timeout) if !call.is_over() && since.elapsed() < PATIENCE => {}
            Err(_) => break Err(CANCELLED),
        }
    };
    over.store(true, Ordering::Relaxed);
    call.answer(reply);
}

/// Each second, OpenSnitch tells what went online since the last time.
fn listen_to(ping: &[u8], shared: &Shared) {
    let mut told = shared.told();
    let stats = wire::fields(ping).filter(|(field, _)| *field == 2).filter_map(|(_, value)| value.bytes());
    for (field, value) in stats.flat_map(wire::fields) {
        match (field, value) {
            (7, Wire::Number(n)) => told.accepted = n,
            (8, Wire::Number(n)) => told.dropped = n,
            (17, Wire::Bytes(b)) => {
                let one = event(b);
                if !told.recent.contains(&one) {
                    told.recent.push_back(one);
                }
            }
            _ => {}
        }
    }
    while told.recent.len() > RECENT {
        told.recent.pop_front();
    }
}

fn event(bytes: &[u8]) -> Event {
    let mut one = Event { at: String::new(), connection: Connection::default(), rule: String::new(), allowed: true };
    for (field, value) in wire::fields(bytes) {
        match (field, value) {
            (1, Wire::Bytes(b)) => one.at = wire::text(b),
            (2, Wire::Bytes(b)) => one.connection = Connection::read(b),
            (3, Wire::Bytes(b)) => {
                for (field, value) in wire::fields(b) {
                    match (field, value) {
                        (2, Wire::Bytes(b)) => one.rule = wire::text(b),
                        (7, Wire::Bytes(b)) => one.allowed = b == b"allow",
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    one
}

/// The rule that says the same as the answer. Without the name of a program, it would be about all that have none, so it only counts once.
fn rule(connection: &Connection, mut answer: Answer) -> Vec<u8> {
    if connection.program.is_empty() {
        answer.lasts = Lasts::Once;
    }
    let one = |what: &str, value: &str| wire::Message::default().text(1, "simple").text(2, what).text(3, value).0;
    let program = one("process.path", &connection.program);
    let (place, is) = if connection.host.is_empty() { (&connection.address, "dest.ip") } else { (&connection.host, "dest.host") };
    let (operator, more) = match answer.about {
        About::Program => (program, vec![]),
        About::Place => {
            // versions before 1.6 only look for the parts in the third field. Without them, their rule would be about everything
            let part = |what: &str, value: &str| json!({"type": "simple", "operand": what, "data": value, "sensitive": false});
            let old = Value::from(vec![part("process.path", &connection.program), part(is, place)]).to_string();
            let all = wire::Message::default().text(1, "list").text(2, "list").text(3, &old).bytes(5, &program).bytes(5, &one(is, place));
            (all.0, vec![place.as_str()])
        }
    };
    let lasts = match answer.lasts {
        Lasts::Once => "once",
        Lasts::Restart => "until restart",
        Lasts::Always => "always",
    };
    let action = if answer.allow { "allow" } else { "deny" };
    let name = crew_base::snitch::name(&[&[action, lasts, connection.program.as_str()][..], &more].concat());
    wire::Message::default().text(2, &name).number(4, 1).text(7, action).text(8, lasts).bytes(9, &operator).0
}

#[cfg(test)]
mod tests {
    use super::super::http::asking::Client;
    use super::*;
    use std::sync::mpsc;

    fn curl() -> Vec<u8> {
        let all =
            wire::Message::default().text(1, "tcp").text(4, "93.184.216.34").text(5, "example.org").number(6, 443).number(7, 1000).number(8, 77);
        all.text(9, "/usr/bin/curl").text(11, "curl").text(11, "https://example.org").0
    }

    #[test]
    fn questions_and_answers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("osui.sock");
        drop(UnixListener::bind(&path).unwrap()); // left from another time
        let (tell, hear) = mpsc::channel();
        let server = Server::start(&format!("unix://{}", path.display()), Arc::new(move |question| tell.send(question).unwrap())).unwrap();
        assert!(matches!(Server::at(&path, Arc::new(|_| ())), Err(Trouble::Taken)));
        let user = std::thread::spawn(move || {
            let first: Question = hear.recv().unwrap();
            assert_eq!(
                (first.connection.program.as_str(), first.connection.to().as_str(), first.connection.args.len()),
                ("/usr/bin/curl", "example.org:443", 2)
            );
            first.answer(Answer { allow: false, lasts: Lasts::Always, about: About::Place });
            drop(hear.recv().unwrap()); // no answer
            hear.recv().unwrap().answer(Answer { allow: true, lasts: Lasts::Once, about: About::Program });
            hear.recv().unwrap()
        });
        {
            let mut client = Client::new(UnixStream::connect(&path).unwrap());
            let event = wire::Message::default()
                .text(1, "2026-12-31 21:00:00")
                .bytes(2, &curl())
                .bytes(3, &wire::Message::default().text(2, "r").text(7, "deny").0);
            let stats = wire::Message::default().number(7, 5).number(8, 2).bytes(17, &event.0);
            let ping = wire::Message::default().number(1, 1 << 60).bytes(2, &stats.0).0;
            assert_eq!(client.call("Ping", &ping), (Some(wire::Message::default().number(1, 1 << 60).0), "0".into()));
            client.call("Ping", &ping);
            let told = server.teller().told();
            assert_eq!((told.connected, told.accepted, told.dropped, told.recent.len(), told.recent[0].allowed), (true, 5, 2, 1, false));
            assert_eq!(client.call("Subscribe", b"\x0a\x01x"), (Some(b"\x0a\x01x".to_vec()), "0".into()));

            let texts = |rule: &[u8]| wire::fields(rule).filter_map(|(field, value)| Some((field, wire::text(value.bytes()?)))).collect::<Vec<_>>();
            let (said, code) = client.call("AskRule", &curl());
            let said = texts(&said.unwrap());
            assert_eq!(
                (said[0].1.as_str(), said[1].1.as_str(), said[2].1.as_str(), code.as_str()),
                ("deny-always-usr-bin-curl-example-org", "deny", "always", "0")
            );
            assert!(said[3].1.contains("dest.host") && said[3].1.contains("/usr/bin/curl"));
            assert_eq!(client.call("AskRule", &curl()), (None, "1".into()));
            let said = texts(&client.call("AskRule", &curl()).0.unwrap());
            assert_eq!((said[0].1.as_str(), said[2].1.as_str()), ("allow-once-usr-bin-curl", "once"));
            assert_eq!(client.call("Other", b""), (None, "12".into()));
            // one that is still open when the app ends
            let open = client.begin("AskRule");
            client.send(0, 1, open, &[0, 0, 0, 0, 0]);
            let last = user.join().unwrap();
            assert!(!last.over().load(Ordering::Relaxed));
            drop(server);
            let begun = Instant::now();
            while !last.over().load(Ordering::Relaxed) && begun.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(last.over().load(Ordering::Relaxed));
        }
        assert!(!path.exists());
    }

    #[test]
    fn a_rule_for_each_version() {
        let to = Connection { program: "/usr/bin/curl".into(), host: "example.org".into(), ..Connection::default() };
        let texts = |bytes: &[u8]| wire::fields(bytes).filter_map(|(field, value)| Some((field, value.bytes()?.to_vec()))).collect::<Vec<_>>();
        let always = |about| Answer { allow: true, lasts: Lasts::Always, about };
        let operator = texts(&rule(&to, always(About::Place))).into_iter().find(|(field, _)| *field == 9).unwrap().1;
        let parts = texts(&operator);
        assert_eq!(parts.iter().map(|(field, _)| *field).collect::<Vec<_>>(), [1, 2, 3, 5, 5]);
        let old: Value = serde_json::from_slice(&parts[2].1).unwrap();
        assert_eq!((&old[0]["data"], &old[1]["operand"], &old[1]["data"]), (&json!("/usr/bin/curl"), &json!("dest.host"), &json!("example.org")));
        // a program without a name
        let none = Connection { host: "example.org".into(), ..Connection::default() };
        assert!(texts(&rule(&none, always(About::Program))).contains(&(8, b"once".to_vec())));
    }

    #[test]
    fn where_it_looks() {
        assert!(matches!(Server::start("127.0.0.1:50051", Arc::new(|_| ())), Err(Trouble::Elsewhere)));
        // a file of the user's that somebody has written into the settings
        let notes = tempfile::NamedTempFile::new().unwrap();
        assert!(matches!(Server::start(&format!("unix://{}", notes.path().display()), Arc::new(|_| ())), Err(Trouble::Elsewhere)));
        assert!(notes.path().exists());
        assert!(matches!(Server::start("unix:///proc/x.sock", Arc::new(|_| ())), Err(Trouble::Failed(_))));
        let six = Connection { address: "fe80::1".into(), port: 53, ..Connection::default() };
        assert_eq!(six.to(), "[fe80::1]:53");
    }
}
