// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Fetches a file, says how far a download is, and what the messages about it mean.

use std::collections::HashSet;
use std::io::{self, Read, Write};
use std::sync::LazyLock;
use std::sync::mpsc::{RecvTimeoutError, sync_channel};
use std::time::{Duration, Instant};

use regex::Regex;

use crate::pc::Pc;
use crate::text::{human, reason};
use crate::{tr, web};

/// Seconds for a whole file, and time without a single byte of it.
const LONG: u64 = 4 * 3600;
const STALLED: Duration = Duration::from_secs(60);

/// Follows a download. Package managers print next to nothing when they don't write to a terminal. All times are seconds of any clock that
/// doesn't jump, such as `Pc::steady`.
#[derive(Debug, Clone)]
pub struct Download {
    /// Bytes, once the package manager has said it.
    pub total: u64,
    /// What was in the folder when it did.
    start: Option<u64>,
    size: u64,
    /// When the last byte arrived.
    moved: f64,
    history: Vec<(f64, u64)>,
}

/// The bytes that such a line names as the size of the whole download.
fn total_in(line: &str) -> Option<u64> {
    static TOTAL: LazyLock<Regex> = LazyLock::new(|| {
        let words = "Need to download|Need to get|Total download size:|Overall download size:|Package download size:";
        Regex::new(&format!(r"(?i)(?:{words})\s+([0-9.,]+)\s*([kMGT]?)(i?)(B?)\b")).expect("a pattern")
    });
    let found = TOTAL.captures(line)?;
    let unit = &found[2];
    // "MB" are millions, "MiB" and the "M" of dnf 4 are not
    let step: f64 = if unit == "k" || matches!(unit, "M" | "G") && found[3].is_empty() && &found[4] == "B" { 1000.0 } else { 1024.0 };
    let power = " KMGT".find(&unit.to_uppercase()).filter(|_| !unit.is_empty()).unwrap_or(0);
    Some((found[1].replace(',', "").parse::<f64>().ok()? * step.powi(power as i32)) as u64)
}

/// Does this line name the size of the whole download?
pub fn names_size(line: &str) -> bool {
    total_in(line).is_some()
}

impl Download {
    /// Seconds without a byte before the window says so.
    pub const QUIET: f64 = 20.0;

    pub fn new(now: f64) -> Download {
        Download { total: 0, start: None, size: 0, moved: now, history: vec![] }
    }

    /// Something that the package manager printed.
    pub fn line(&mut self, text: &str, now: f64) {
        if let Some(total) = total_in(text) {
            *self = Download { total, size: self.size, ..Download::new(now) };
        }
    }

    /// So much is in the folder now.
    pub fn got(&mut self, size: u64, now: f64) {
        if size != self.size {
            self.moved = now;
        }
        self.size = size;
        if self.total > 0 {
            self.start = Some(self.start.map_or(size, |start| start.min(size)));
            self.history.retain(|(at, _)| now - at < 15.0);
            self.history.push((now, size));
        }
    }

    pub fn done(&self) -> u64 {
        self.start.map_or(0, |start| self.size.saturating_sub(start).min(self.total))
    }

    /// Bytes in a second, once it runs long enough to say.
    fn speed(&self) -> Option<f64> {
        let ((begun, first), (now, last)) = (self.history.first()?, self.history.last()?);
        let gap = now - begun;
        Some((*last as f64 - *first as f64) / gap).filter(|speed| gap >= 3.0 && *speed > 0.0)
    }

    pub fn text(&self, now: f64) -> String {
        let silent = || tr!(", nothing new for {now} s", now = (now - self.moved) as i64);
        if self.total == 0 {
            return tr!("Looking for updates") + &if self.quiet(now) { silent() } else { String::new() };
        }
        let words = tr!("{size} of {size2}", size = human(self.done()), size2 = human(self.total));
        if self.quiet(now) {
            return words + &silent();
        }
        let Some(speed) = self.speed() else { return words };
        let minutes = (self.total - self.done()) as f64 / speed / 60.0;
        let left = match minutes {
            ..1.0 => tr!("under a minute"),
            ..90.0 => tr!("about {minutes:.0f} min", minutes),
            _ => tr!("about {minutes:.0f} h", minutes = minutes / 60.0),
        };
        words + &tr!(", {size}/s, {left} left", size = human(speed), left)
    }

    /// Has nothing happened for so long that it is worth a word?
    pub fn quiet(&self, now: f64) -> bool {
        if self.total == 0 {
            return now - self.moved >= 60.0; // looking can take a while without a sound
        }
        self.done() < self.total && now - self.moved >= Self::QUIET
    }
}

/// What is known about the size of a file before it is here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Exactly(u64),
    /// Nobody says it. More than this isn't taken.
    AtMost(u64),
}

/// Fetches a file. got: hears how many bytes are there.
pub fn fetch(pc: &Pc, address: &str, size: Size, to: &mut dyn Write, got: &mut dyn FnMut(u64), stop: &dyn Fn() -> bool) -> Result<(), String> {
    let address = address.to_string();
    let agent =
        web::agent(pc, web::host_of(&address), LONG, |config| config.https_only(address.starts_with("https:"))).map_err(|_| web::bad_proxy())?;
    let (send, hear) = sync_channel::<io::Result<Vec<u8>>>(8);
    // in a thread of its own, because nothing else can end it when the network goes silent
    std::thread::spawn(move || {
        let mut answer = match agent.get(&address).call() {
            Ok(answer) => answer,
            Err(e) => return drop(send.send(Err(e.into_io()))),
        };
        let mut body = answer.body_mut().as_reader();
        loop {
            let mut piece = vec![0; 1 << 16];
            let read = body.read(&mut piece);
            let end = !matches!(read, Ok(1..));
            let said = read.map(|n| {
                piece.truncate(n);
                piece
            });
            if send.send(said).is_err() || end {
                return;
            }
        }
    });
    let failed = |e: io::Error| tr!("The download failed: {error}", error = reason(&e));
    let (Size::Exactly(most) | Size::AtMost(most)) = size;
    let (mut now, mut last) = (0, Instant::now());
    loop {
        if stop() {
            return Err(tr!("Stopped by you"));
        }
        match hear.recv_timeout(Duration::from_millis(250)) {
            Ok(Ok(piece)) if piece.is_empty() => break,
            Ok(Ok(piece)) => {
                (now, last) = (now + piece.len() as u64, Instant::now());
                if now > most {
                    break;
                }
                to.write_all(&piece).map_err(failed)?;
                got(now);
            }
            Ok(Err(e)) => return Err(failed(e)),
            Err(RecvTimeoutError::Timeout) if last.elapsed() < STALLED => {}
            Err(RecvTimeoutError::Timeout) => return Err(tr!("The download failed: nothing came for a minute.")),
            Err(RecvTimeoutError::Disconnected) => return Err(tr!("The download failed: it ended too early.")),
        }
    }
    match size {
        Size::Exactly(whole) if now != whole => {
            Err(tr!("The download isn't complete, or it isn't the file of this release: it should have {size}.", size = human(whole)))
        }
        Size::AtMost(most) if now > most => Err(tr!("The file is larger than {size}, so it isn't what it should be.", size = human(most))),
        _ => Ok(()),
    }
}

/// Says in plain words what a line about a download means. Once for each mirror.
#[derive(Debug, Default)]
pub struct Explainer {
    said: HashSet<(String, String)>,
}

impl Explainer {
    /// The line to show below this one, if there is something to explain.
    pub fn explain(&mut self, line: &str) -> Option<String> {
        static HOST: LazyLock<[Regex; 2]> =
            LazyLock::new(|| [r"https?://([^/\s:]+)", r" from ([\w.-]+)(?::[0-9]+)? :"].map(|p| Regex::new(p).expect("a pattern")));
        static GONE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"Status code: 404|returned error: 404|\b404  ?Not Found|not found on medium").expect("a pattern"));
        static REFUSED: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"Status code: (403|5[0-9][0-9])|returned error: (403|5[0-9][0-9])").expect("a pattern"));
        static SLOW: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"Curl error \(28\)|Operation too slow|Connection timed out|Timeout was reached").expect("a pattern"));
        static NO_ADDRESS: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)Could ?n[o']t resolve host|Temporary failure resolving|Curl error \(6\)").expect("a pattern"));
        let mut host = HOST.iter().find_map(|p| p.captures(line)).map(|c| c[1].to_string()).unwrap_or_default();
        let where_ = if host.is_empty() { tr!("The mirror") } else { tr!("The mirror {host}", host) };
        let note = if GONE.is_match(line) {
            tr!(
                "{where} doesn't have this file. It is probably out of date. Your PC is fine, and another mirror is used if there is one.",
                r#where = where_
            )
        } else if REFUSED.is_match(line) {
            tr!("{where} refused or has a problem. Your PC is fine, and another mirror is used if there is one.", r#where = where_)
        } else if SLOW.is_match(line) {
            tr!("{where} didn't answer or is too slow. Another mirror is used if there is one.", r#where = where_)
        } else if NO_ADDRESS.is_match(line) {
            host.clear();
            tr!("The PC couldn't look up an internet address. Check that it is online.")
        } else {
            return None;
        };
        let text = format!("   ^ {note}");
        self.said.insert((host, note)).then_some(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_of_a_download() {
        const MIB: f64 = 1048576.0;
        for (line, size) in [
            ("Total size of inbound packages is 222 MiB. Need to download 222 MiB.", 222.0 * MIB), // dnf 5
            ("Total download size: 114 M", 114.0 * MIB),                                           // dnf 4
            ("Need to get 12.5 MB/45.0 MB of archives.", 12_500_000.0),
            ("Need to get 0 B/120 MB of archives.", 0.0),
            ("Need to get 1,234 kB of archives.", 1_234_000.0),
            ("Total Download Size:  57.22 MiB", 57.22 * MIB),                    // pacman
            ("Overall download size: 4.2 MiB. Already cached: 0 B.", 4.2 * MIB), // zypper
            ("Package download size:   114.5 MiB", 114.5 * MIB),
            ("Installed size: 5 MiB", 0.0),
            ("Need to get 1.2.3 MB of archives.", 0.0),
        ] {
            let mut d = Download::new(0.0);
            d.line(line, 0.0);
            assert_eq!(d.total, size as u64, "{line}");
        }
    }

    #[test]
    fn progress_of_a_download() {
        let mut d = Download::new(0.0);
        assert_eq!(d.text(1.0), "Looking for updates");
        assert_eq!(d.text(61.0), "Looking for updates, nothing new for 61 s");
        d.got(5000, 1.0); // package lists, or what an earlier try left behind
        d.line("Need to download 100 MiB.", 2.0);
        for second in 3..14u32 {
            d.got(5000 + u64::from(second - 3) * 1048576, second.into());
        }
        assert_eq!(d.text(13.0), "10.0 MB of 100.0 MB, 1.0 MB/s, about 2 min left");
        assert!(!d.quiet(20.0));
        assert!(d.text(43.0).contains("nothing new for 30 s"));
    }

    #[test]
    fn lines_about_mirrors_are_explained_once() {
        let mut explainer = Explainer::default();
        let mut explain = |line: &str| explainer.explain(line).unwrap_or_default();
        let address = "https://sjc.mirror.example.com/f/kernel.rpm";
        let line = format!(">>> Status code: 404 for {address} (IP: 1.2.3.4) - {address}");
        assert!(explain(&line).contains("mirror sjc.mirror.example.com doesn't have this file"));
        assert_eq!(explain(&line), "");
        let line = "error: failed retrieving file 'x' from a.example.com : The requested URL returned error: 404";
        assert!(explain(line).contains("a.example.com"));
        assert!(explain("  404  Not Found [IP: 1.2.3.4 80]").contains("doesn't have"));
        assert!(explain(">>> Curl error (28): Timeout was reached for http://b.example.com/x.rpm [Operation too slow.]").contains("too slow"));
        assert!(explain("Could not resolve host: c.example.com").starts_with("   ^ The PC couldn't look up"));
        for normal in ["[404/900] foo-1-1.x86_64 100% | 1 MiB/s", "Upgrading: bar-404-1.noarch", "Complete!"] {
            assert_eq!(explain(normal), "", "{normal}");
        }
    }
}
