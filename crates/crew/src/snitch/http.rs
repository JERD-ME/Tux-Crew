// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The side of HTTP/2 that answers (RFC 9113), for calls of gRPC: each has a name and one message, and gets one message and a number back. The service of
//! OpenSnitch gives the path of the socket as the name of the server, which isn't one, so nothing here looks at that name.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::hpack::Table;

/// No message is this long.
const LONGEST: usize = 16 << 20;
/// The largest frame that both sides understand without having said so.
const FRAME: usize = 16_384;
/// So much may be sent before the other side makes room for more.
const ROOM: i64 = 65_535;
const HELLO: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
/// Longer than this nobody waits for room.
const SLOW: Duration = Duration::from_secs(10);

const DATA: u8 = 0;
const HEADERS: u8 = 1;
const RESET: u8 = 3;
const SETTINGS: u8 = 4;
const PING: u8 = 6;
const WINDOW: u8 = 8;
const MORE: u8 = 9;

const LAST: u8 = 1;
const ANSWERED: u8 = 1;
const ALL: u8 = 4;
const PADDED: u8 = 8;
const RANKED: u8 = 32;

/// How a call ends that nobody wanted to answer.
pub const CANCELLED: u8 = 1;
/// There is no such call.
pub const UNKNOWN: u8 = 12;

struct Out {
    stream: UnixStream,
    room: i64,
    /// What a new call gets.
    first: i64,
    /// The calls that are open, each with its room.
    calls: HashMap<u32, i64>,
}

impl Out {
    fn frame(&mut self, kind: u8, flags: u8, call: u32, body: &[u8]) -> std::io::Result<()> {
        let mut all = (body.len() as u32).to_be_bytes()[1..].to_vec();
        all.extend([kind, flags]);
        all.extend(call.to_be_bytes());
        all.extend(body);
        self.stream.write_all(&all)
    }
}

struct Line {
    out: Mutex<Out>,
    changed: Condvar,
}

impl Line {
    fn out(&self) -> MutexGuard<'_, Out> {
        self.out.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// None: the other side doesn't want it any more.
    fn data(&self, call: u32, mut bytes: &[u8]) -> Option<()> {
        let mut out = self.out();
        while !bytes.is_empty() {
            let room = out.room.min(*out.calls.get(&call)?);
            if room <= 0 {
                let waited = self.changed.wait_timeout(out, SLOW).unwrap_or_else(PoisonError::into_inner);
                if waited.1.timed_out() {
                    return None;
                }
                out = waited.0;
                continue;
            }
            let (now, rest) = bytes.split_at(bytes.len().min(FRAME).min(room as usize));
            out.frame(DATA, 0, call, now).ok()?;
            out.room -= now.len() as i64;
            *out.calls.get_mut(&call)? -= now.len() as i64;
            bytes = rest;
        }
        Some(())
    }
}

/// Somebody waits for an answer.
pub struct Call {
    /// The last part of its path, such as "Ping".
    pub what: String,
    pub message: Vec<u8>,
    number: u32,
    line: Arc<Line>,
}

/// ":status: 200" and "content-type: application/grpc"
const BEGIN: &[u8] = b"\x88\x0f\x10\x10application/grpc";

impl Call {
    /// Nobody waits any more.
    pub fn is_over(&self) -> bool {
        !self.line.out().calls.contains_key(&self.number)
    }

    /// The answer has begun, and nothing of it is there yet. For calls that stay open.
    pub fn begin(&self) {
        let _ = self.line.out().frame(HEADERS, ALL, self.number, BEGIN);
    }

    pub fn answer(self, message: Result<Vec<u8>, u8>) {
        if self.is_over() {
            return;
        }
        self.begin();
        let code = match message {
            Err(code) => code,
            Ok(message) => {
                let frame = [&[0][..], &(message.len() as u32).to_be_bytes(), &message].concat();
                if self.line.data(self.number, &frame).is_none() {
                    return;
                }
                0
            }
        };
        let code = code.to_string();
        let end = [&b"\x00\x0bgrpc-status"[..], &[code.len() as u8], code.as_bytes()].concat();
        let mut out = self.line.out();
        let _ = out.frame(HEADERS, LAST | ALL, self.number, &end);
        out.calls.remove(&self.number);
    }
}

#[derive(Default)]
struct Asked {
    what: String,
    bytes: Vec<u8>,
}

/// The first whole message in there. Err: that isn't one.
fn message(bytes: &mut Vec<u8>) -> Result<Option<Vec<u8>>, ()> {
    let Some((head, rest)) = bytes.split_at_checked(5) else { return Ok(None) };
    let long = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if head[0] > 1 || long > LONGEST {
        return Err(());
    }
    let Some(body) = rest.get(..long) else { return Ok(None) };
    let body = if head[0] == 0 {
        body.to_vec()
    } else {
        let mut plain = vec![];
        flate2::read::GzDecoder::new(body).take(LONGEST as u64).read_to_end(&mut plain).map_err(drop)?;
        plain
    };
    bytes.drain(..5 + long);
    Ok(Some(body))
}

/// Without what fills it up, and without its rank.
fn body(flags: u8, bytes: &[u8]) -> Option<&[u8]> {
    let (padding, rest) = if flags & PADDED != 0 { bytes.split_first().map(|(n, rest)| (usize::from(*n), rest))? } else { (0, bytes) };
    let rest = &rest[..rest.len().checked_sub(padding)?];
    if flags & RANKED != 0 { rest.get(5..) } else { Some(rest) }
}

/// Hears calls until the other side goes. Nothing is read while `hear` works, also not that there is room again, so an answer that can be long has to
/// come from another thread.
pub fn serve(stream: UnixStream, hear: &mut dyn FnMut(Call)) {
    let Ok(mut reads) = stream.try_clone() else { return };
    let _ = stream.set_write_timeout(Some(SLOW));
    let line = Arc::new(Line { out: Mutex::new(Out { stream, room: ROOM, first: ROOM, calls: HashMap::new() }), changed: Condvar::new() });
    let _ = listen(&mut reads, &line, hear);
    line.out().calls.clear();
    line.changed.notify_all();
    let _ = reads.shutdown(Shutdown::Both);
}

fn listen(reads: &mut UnixStream, line: &Arc<Line>, hear: &mut dyn FnMut(Call)) -> Option<()> {
    let mut hello = [0; HELLO.len()];
    reads.read_exact(&mut hello).ok().filter(|()| hello == HELLO)?;
    {
        // a call may send a whole message at once: "initial window size" is setting 4
        let mut out = line.out();
        out.frame(SETTINGS, 0, 0, &[&[0, 4][..], &(LONGEST as u32).to_be_bytes()].concat()).ok()?;
        out.frame(WINDOW, 0, 0, &(LONGEST as u32).to_be_bytes()).ok()?;
    }
    let mut table = Table::default();
    let mut open: HashMap<u32, Asked> = HashMap::new();
    // a call whose headers go on in the next frame, and whether it has a message
    let mut half: Option<(u32, Vec<u8>, bool)> = None;
    loop {
        let mut head = [0; 9];
        reads.read_exact(&mut head).ok()?;
        let long = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
        let (kind, flags, number) = (head[3], head[4], u32::from_be_bytes([head[5] & 127, head[6], head[7], head[8]]));
        if long > FRAME || half.as_ref().is_some_and(|(call, ..)| kind != MORE || *call != number) {
            return None;
        }
        let mut bytes = vec![0; long];
        reads.read_exact(&mut bytes).ok()?;
        match kind {
            HEADERS | MORE => {
                let (_, mut block, _) = half.take().filter(|_| kind == MORE).unwrap_or_default();
                block.extend(if kind == HEADERS { body(flags, &bytes)? } else { &bytes });
                if flags & ALL == 0 {
                    half = Some((number, block, true)).filter(|(_, block, _)| block.len() < LONGEST);
                    half.as_ref()?;
                    continue;
                }
                let headers = table.read(&block)?;
                // more headers at the end of a call say nothing here
                if let Some((_, path)) = headers.iter().find(|(name, _)| name == b":path") {
                    let what = String::from_utf8_lossy(path).rsplit('/').next().unwrap_or_default().to_string();
                    open.insert(number, Asked { what, bytes: vec![] });
                    let mut out = line.out();
                    let first = out.first;
                    out.calls.insert(number, first);
                }
            }
            DATA => {
                if long > 0 {
                    let mut out = line.out();
                    for call in [0, number] {
                        out.frame(WINDOW, 0, call, &(long as u32).to_be_bytes()).ok()?;
                    }
                }
                let Some(asked) = open.get_mut(&number) else { continue };
                asked.bytes.extend(body(flags & !RANKED, &bytes)?);
                loop {
                    match message(&mut asked.bytes) {
                        Ok(Some(message)) => hear(Call { what: asked.what.clone(), message, number, line: line.clone() }),
                        Ok(None) if asked.bytes.len() <= LONGEST => break,
                        _ => return None,
                    }
                }
                if flags & LAST != 0 {
                    open.remove(&number);
                }
            }
            RESET => {
                open.remove(&number);
                line.out().calls.remove(&number);
                line.changed.notify_all();
            }
            SETTINGS if flags & ANSWERED == 0 => {
                let mut out = line.out();
                for one in bytes.chunks_exact(6).filter(|one| one[..2] == [0, 4]) {
                    let first = i64::from(u32::from_be_bytes([one[2], one[3], one[4], one[5]]));
                    let more = first - out.first;
                    out.first = first;
                    out.calls.values_mut().for_each(|room| *room += more);
                }
                out.frame(SETTINGS, ANSWERED, 0, &[]).ok()?;
                line.changed.notify_all();
            }
            PING if flags & ANSWERED == 0 => line.out().frame(PING, ANSWERED, 0, &bytes).ok()?,
            WINDOW => {
                let more = i64::from(u32::from_be_bytes(bytes.try_into().ok()?) & i32::MAX as u32);
                let mut out = line.out();
                if number == 0 {
                    out.room += more;
                } else if let Some(room) = out.calls.get_mut(&number) {
                    *room += more;
                }
                line.changed.notify_all();
            }
            _ => {} // how important a call is, that the other side will go, and what is new since then
        }
    }
}

/// Asks, for tests.
#[cfg(test)]
pub mod asking {
    use super::*;

    pub struct Client {
        stream: UnixStream,
        next: u32,
        table: Table,
    }

    impl Client {
        pub fn new(stream: UnixStream) -> Client {
            let mut client = Client { stream, next: 1, table: Table::default() };
            client.stream.write_all(HELLO).unwrap();
            client.send(SETTINGS, 0, 0, &[]);
            client
        }

        pub fn send(&mut self, kind: u8, flags: u8, call: u32, body: &[u8]) {
            let head = [&(body.len() as u32).to_be_bytes()[1..], &[kind, flags], &call.to_be_bytes()].concat();
            self.stream.write_all(&[&head, body].concat()).unwrap();
        }

        pub fn frame(&mut self) -> (u8, u8, u32, Vec<u8>) {
            let mut head = [0; 9];
            self.stream.read_exact(&mut head).unwrap();
            let mut body = vec![0; u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize];
            self.stream.read_exact(&mut body).unwrap();
            (head[3], head[4], u32::from_be_bytes([head[5], head[6], head[7], head[8]]), body)
        }

        /// Begins a call, with the name of the server that OpenSnitch gives.
        pub fn begin(&mut self, what: &str) -> u32 {
            let call = self.next;
            self.next += 2;
            let path = format!("/protocol.UI/{what}");
            let block = [&[0x83, 0x86, 0x04, path.len() as u8][..], path.as_bytes(), &[0x01, 5], b"%2Ftmp"[..5].as_ref()].concat();
            // in two parts, the first of them filled up
            self.send(HEADERS, PADDED, call, &[&[2][..], &block[..3], &[0, 0]].concat());
            self.send(MORE, ALL, call, &block[3..]);
            call
        }

        /// The answer and the number at its end. None: there was no message.
        pub fn end(&mut self, call: u32) -> (Option<Vec<u8>>, String) {
            let mut said = vec![];
            loop {
                let (kind, flags, number, body) = self.frame();
                if number != call {
                    continue;
                }
                match kind {
                    DATA => said.extend(body),
                    HEADERS if flags & LAST == 0 => assert_eq!(self.table.read(&body).unwrap()[0], (b":status".to_vec(), b"200".to_vec())),
                    HEADERS => {
                        let end = self.table.read(&body).unwrap();
                        assert_eq!(end[0].0, b"grpc-status");
                        return (message(&mut said).unwrap(), String::from_utf8_lossy(&end[0].1).into());
                    }
                    _ => {}
                }
            }
        }

        pub fn call(&mut self, what: &str, message: &[u8]) -> (Option<Vec<u8>>, String) {
            let call = self.begin(what);
            self.send(DATA, LAST, call, &[&[0][..], &(message.len() as u32).to_be_bytes(), message].concat());
            self.end(call)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::asking::Client;
    use super::*;

    fn pair(mut hear: impl FnMut(Call) + Send + 'static) -> (Client, std::thread::JoinHandle<()>) {
        let (ours, theirs) = UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(SLOW)).unwrap();
        (Client::new(ours), std::thread::spawn(move || serve(theirs, &mut hear)))
    }

    fn echo(call: Call) {
        match call.what.as_str() {
            "Open" => call.begin(),
            "No" => call.answer(Err(CANCELLED)),
            _ => {
                let message = call.message.clone();
                call.answer(Ok(message));
            }
        }
    }

    #[test]
    fn a_message_there_and_back() {
        let (mut client, _) = pair(echo);
        assert_eq!(client.call("Ping", b"abc"), (Some(b"abc".to_vec()), "0".into()));
        assert_eq!(client.call("Ping", b""), (Some(vec![]), "0".into()));
        assert_eq!(client.call("No", b"abc"), (None, "1".into()));
        // a message in pieces, packed, while another call stays open
        let open = client.begin("Open");
        client.send(DATA, 0, open, &[0, 0, 0, 0, 0]);
        let mut pack = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
        pack.write_all(b"hello").unwrap();
        let packed = pack.finish().unwrap();
        let call = client.begin("Ping");
        client.send(DATA, 0, call, &[&[1][..], &(packed.len() as u32).to_be_bytes()[..2]].concat());
        client.send(DATA, 0, call, &(packed.len() as u32).to_be_bytes()[2..]);
        client.send(DATA, LAST, call, &packed);
        assert_eq!(client.end(call), (Some(b"hello".to_vec()), "0".into()));
        client.send(PING, 0, 0, b"12345678");
        let answer = std::iter::from_fn(|| Some(client.frame())).find(|frame| frame.0 == PING).unwrap();
        assert_eq!((answer.1, answer.3), (ANSWERED, b"12345678".to_vec()));
    }

    #[test]
    fn a_long_answer_waits_for_room() {
        let (mut client, _) = pair(|call| drop(std::thread::spawn(|| echo(call))));
        let long = vec![7; 100_000];
        let call = client.begin("Ping");
        let frame = [&[0][..], &(long.len() as u32).to_be_bytes(), &long].concat();
        frame.chunks(FRAME).for_each(|part| client.send(DATA, 0, call, part));
        let mut got = 0;
        while got < ROOM as usize {
            let (kind, _, _, body) = client.frame();
            got += if kind == DATA { body.len() } else { 0 };
        }
        assert_eq!(got, ROOM as usize);
        client.send(WINDOW, 0, 0, &100_000u32.to_be_bytes());
        client.send(SETTINGS, 0, 0, &[&[0, 4][..], &200_000u32.to_be_bytes()].concat());
        while got < frame.len() {
            let (kind, _, _, body) = client.frame();
            got += if kind == DATA { body.len() } else { 0 };
        }
        assert_eq!(client.end(call).1, "0");
    }

    #[test]
    fn whoever_does_not_wait_any_more() {
        let (tell, hears) = std::sync::mpsc::channel();
        let (mut client, server) = pair(move |call| tell.send(call).unwrap());
        let call = client.begin("Ask");
        client.send(DATA, LAST, call, &[0, 0, 0, 0, 1, 9]);
        let asked = hears.recv().unwrap();
        assert!((asked.what.as_str(), asked.message.as_slice(), asked.is_over()) == ("Ask", &[9][..], false));
        client.send(RESET, 0, call, &8u32.to_be_bytes());
        client.send(PING, 0, 0, b"12345678");
        while client.frame().0 != PING {}
        assert!(asked.is_over());
        asked.answer(Ok(vec![])); // goes nowhere
        client.send(DATA, 0, 1, &[9; 20]); // no message begins like this, but the call is gone
        let call = client.begin("Ask");
        client.send(DATA, 0, call, &[9; 20]);
        server.join().unwrap();
    }

    #[test]
    fn nonsense() {
        for wrong in
            [&b"GET / HTTP/1.1\r\n\r\n      "[..], &[HELLO, &[0xff; 20]].concat(), &[HELLO, &[0, 0, 1, HEADERS, ALL, 0, 0, 0, 1, 0x80]].concat()]
        {
            let (mut ours, theirs) = UnixStream::pair().unwrap();
            let server = std::thread::spawn(move || serve(theirs, &mut |_| panic!("there was no call")));
            ours.write_all(wrong).unwrap();
            server.join().unwrap();
        }
    }
}
