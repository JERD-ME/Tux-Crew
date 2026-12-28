// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Is a password in one of the known leaks? "Have I Been Pwned" answers that without hearing the password: it gets the first 5 of the 40 characters
//! of its SHA-1 checksum, and sends all checksums that begin like that. Which of them it is, only this PC knows.

use crew_base::secret::Secret;
use sha1::{Digest, Sha1};

use crate::pc::Pc;
use crate::tr;
use crate::web;

pub const HOST: &str = "api.pwnedpasswords.com";
/// So many characters of the checksum are sent.
const SENT: usize = 5;
/// Seconds for an answer.
const PATIENCE: u64 = 20;
/// An answer has some 80 KB.
const MOST: u64 = 4 << 20;

pub fn address() -> String {
    format!("https://{HOST}/range/")
}

/// The checksum of a password. It can't be printed, so that it doesn't get into a message by accident.
pub struct Sum {
    sent: String,
    kept: String,
}

impl Sum {
    pub fn of(password: &Secret) -> Sum {
        // the service has its lists as SHA-1 only. That is no weak spot here: the whole checksum never leaves this PC, and isn't stored
        let whole: String = Sha1::digest(password.bare().as_bytes()).iter().map(|byte| format!("{byte:02X}")).collect();
        let (sent, kept) = whole.split_at(SENT);
        Sum { sent: sent.into(), kept: kept.into() }
    }
}

/// How often the rest stands in the answer. None: this isn't such an answer.
fn times(said: &str, kept: &str) -> Option<u64> {
    let mut any = false;
    for line in said.lines() {
        let (rest, count) = line.trim().split_once(':')?;
        any = true;
        if rest.eq_ignore_ascii_case(kept) {
            return count.trim().parse().ok(); // 0 is one of those that are only there to hide how many there are
        }
    }
    any.then_some(0)
}

/// How often this password was found in leaks. address: `address()`, but for tests.
pub fn look_up(pc: &Pc, address: &str, sum: &Sum) -> Result<u64, String> {
    let host = address.split("://").nth(1).unwrap_or_default().split(['/', ':']).next().unwrap_or_default();
    // the answer gets a random length, so that nobody on the way can guess from it which one it was
    let ask = || -> Result<String, ureq::Error> {
        let agent = web::agent(pc, host, PATIENCE, |config| config.https_only(address.starts_with("https:")))?;
        let mut answer = agent.get(format!("{address}{}", sum.sent)).header("Add-Padding", "true").call()?;
        answer.body_mut().with_config().limit(MOST).read_to_string()
    };
    let said = ask().map_err(|e| match e {
        ureq::Error::StatusCode(code) => tr!("The service answered with the error {code}. Try again later.", code),
        ureq::Error::InvalidProxyUrl => web::bad_proxy(),
        _ => tr!("The service couldn't be reached. Is this PC online?"),
    })?;
    times(&said, &sum.kept).ok_or_else(|| tr!("The service gave an answer that makes no sense. Try again later."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn only_the_beginning_is_sent() {
        let sum = Sum::of(&Secret::new("password"));
        assert_eq!((&sum.sent[..], &sum.kept[..]), ("5BAA6", "1E4C9B93F3F0682250B6CF8331B7EE68FD8"));
        assert_eq!(Sum::of(&Secret::default()).kept.len(), 35);
        let says =
            "003D68EB55068C33ACE09247EE4C639306B:3\r\n1E4C9B93F3F0682250B6CF8331B7EE68FD8:52256179\r\n01330C689E5D64F660D6947A93AD634EF8F:0\r\n";
        assert_eq!(times(says, &sum.kept), Some(52_256_179));
        assert_eq!(
            (times(says, "01330C689E5D64F660D6947A93AD634EF8F"), times(says, "F"), times("", "F"), times("<html>", "F")),
            (Some(0), Some(0), None, None)
        );

        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://127.0.0.1:{}/range/", door.local_addr().unwrap().port());
        let server = std::thread::spawn(move || {
            let mut asked = vec![];
            for code in ["200 OK", "503 Busy"] {
                let (mut line, _) = door.accept().unwrap();
                let mut text = [0; 4096];
                let n = line.read(&mut text).unwrap();
                asked.push(String::from_utf8_lossy(&text[..n]).into_owned());
                write!(line, "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{says}", says.len()).unwrap();
            }
            asked
        });
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        assert_eq!(look_up(&pc, &address, &sum), Ok(52_256_179));
        assert_eq!(look_up(&pc, &address, &sum).unwrap_err(), "The service answered with the error 503. Try again later.");
        let asked = server.join().unwrap();
        assert!(asked[0].starts_with("GET /range/5BAA6 HTTP/1.1\r\n") && asked[0].to_lowercase().contains("add-padding: true"), "{}", asked[0]);
        assert!(!asked[0].to_uppercase().contains("1E4C9") && !asked[0].contains("password"));
        assert_eq!(look_up(&pc, &address, &sum).unwrap_err(), "The service couldn't be reached. Is this PC online?");
    }
}
