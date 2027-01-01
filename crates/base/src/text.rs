// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Small things about texts: sizes, dates, versions, and what programs print.

use std::cmp::Ordering;
use std::io;

/// 1536 as "2 KB", 1610612736 as "1.5 GB"
pub fn human(bytes: impl Into<Bytes>) -> String {
    let mut n = bytes.into().0;
    for unit in ["B", "KB", "MB", "GB"] {
        if n < 1024.0 {
            return if matches!(unit, "B" | "KB") { format!("{n:.0} {unit}") } else { format!("{n:.1} {unit}") };
        }
        n /= 1024.0;
    }
    format!("{n:.1} TB")
}

pub struct Bytes(f64);
macro_rules! bytes { ($($kind:ty),+) => { $(impl From<$kind> for Bytes { fn from(n: $kind) -> Bytes { Bytes(n as f64) } })+ }; }
bytes!(u8, u16, u32, u64, usize, i32, i64, isize, f32, f64);

/// The words of the system for what went wrong: "No such file or directory"
pub fn reason(e: &io::Error) -> String {
    match e.raw_os_error() {
        Some(_) => {
            let text = e.to_string();
            text.rfind(" (os error ").map_or(text.clone(), |at| text[..at].into())
        }
        None => e.to_string(),
    }
}

unsafe extern "C" {
    /// Looks which time zone is set. The C library only does that once by itself, and somebody can change it while the app is open.
    fn tzset();
}

/// Seconds since 1970, in the time zone of the PC, such as `date(at, "%Y-%m-%d %H:%M")`.
pub fn date(at: f64, form: &str) -> String {
    let at = at.floor() as i64;
    let Ok(form) = std::ffi::CString::new(form) else { return String::new() };
    let mut out = [0u8; 256];
    // SAFETY: both structures belong to this function, and strftime writes at most as much as it is told. tzset can be called at any time
    let n = unsafe {
        tzset();
        let mut tm = std::mem::zeroed();
        if libc::localtime_r(&at, &mut tm).is_null() {
            return String::new();
        }
        libc::strftime(out.as_mut_ptr().cast(), out.len(), form.as_ptr(), &tm)
    };
    String::from_utf8_lossy(&out[..n]).into_owned()
}

/// The moment at which a clock on the wall here shows what a clock in Greenwich shows at this one.
pub fn as_local(at: f64) -> f64 {
    let wall = at.floor() as i64;
    // SAFETY: both structures belong to this function. tzset can be called at any time
    let moment = unsafe {
        tzset();
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::gmtime_r(&wall, &mut tm).is_null() {
            return at;
        }
        tm.tm_isdst = -1; // whatever holds on that day
        libc::mktime(&mut tm)
    };
    if moment == -1 { at } else { moment as f64 }
}

/// Year, month, day, hour, minute, second and the day of the week (0 is Sunday), in the time zone of the PC.
pub fn parts_of(at: f64) -> [i32; 7] {
    let at = at.floor() as i64;
    // SAFETY: the structure belongs to this function. tzset can be called at any time
    let tm = unsafe {
        tzset();
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&at, &mut tm);
        tm
    };
    [tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec, tm.tm_wday]
}

/// The other way round, for a time in the time zone of the PC. Days past the end of a month go on in the next one.
pub fn moment(year: i32, month: i32, day: i32, hour: i32, minute: i32, second: i32) -> f64 {
    // SAFETY: the structure belongs to this function
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        (tm.tm_year, tm.tm_mon, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec, tm.tm_isdst) = (year - 1900, month - 1, day, hour, minute, second, -1);
        libc::mktime(&mut tm) as f64
    }
}

/// "2026-12-31T20:00:00.5Z" or the same with "+01:00" at its end, as programs write a moment for others. A second isn't cut any finer.
pub fn utc(text: &str) -> Option<f64> {
    let number = |at: std::ops::Range<usize>| text.get(at)?.parse::<i32>().ok().filter(|n| *n >= 0);
    let signs: &[(usize, &[u8])] = &[(4, b"-"), (7, b"-"), (10, b"Tt "), (13, b":"), (16, b":")];
    let is_right = signs.iter().all(|(at, signs)| text.as_bytes().get(*at).is_some_and(|sign| signs.contains(sign)));
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    let zone = text.get(19..)?.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let ahead = match zone.split_at_checked(1)? {
        ("Z" | "z", "") => 0,
        (sign @ ("+" | "-"), rest) => {
            let (hours, minutes) = rest.split_once(':')?;
            (hours.parse::<i64>().ok()? * 3600 + minutes.parse::<i64>().ok()? * 60) * if sign == "-" { -1 } else { 1 }
        }
        _ => return None,
    };
    if !is_right {
        return None;
    }
    // SAFETY: the structure belongs to this function
    let at = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        (tm.tm_year, tm.tm_mon, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec) = (year - 1900, month - 1, day, hour, minute, second);
        libc::timegm(&mut tm)
    };
    Some((at - ahead) as f64)
}

/// Seconds since 1970.
pub fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// A line that a program printed, as it would stand on a terminal in the end: what comes after the last \r, without colours.
pub fn clean_line(line: &str) -> String {
    let line = line.trim_end_matches(['\r', '\n']);
    without_colours(line.rsplit('\r').next().unwrap_or_default())
}

pub fn without_colours(text: &str) -> String {
    let out = once_without_colours(text);
    // what is left on both sides of a code can be the next one, as often as somebody likes. Without its first sign, it is none
    if out.contains("\x1b[") { out.replace('\x1b', "") } else { out }
}

fn once_without_colours(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("\x1b[") {
        out.push_str(&rest[..at]);
        let code = &rest[at + 2..];
        let end = code.find(|c: char| !(c.is_ascii_digit() || c == ';' || c == '?')).unwrap_or(code.len());
        match code[end..].chars().next() {
            Some(c) if c.is_ascii_alphabetic() => rest = &code[end + 1..],
            _ => rest = code,
        }
    }
    out + rest
}

/// Can it be seen as one letter? Not what controls a terminal or a line, and not what hides text or turns its direction round.
pub fn is_printable(c: char) -> bool {
    !(c.is_control()
        || c.is_whitespace() && c != ' '
        || matches!(c, '\u{ad}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}' | '\u{890}'..='\u{891}' | '\u{8e2}' | '\u{180e}')
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}')
        || matches!(c, '\u{110bd}' | '\u{110cd}' | '\u{13430}'..='\u{1343f}' | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}')
        || matches!(c, '\u{e000}'..='\u{f8ff}' | '\u{e0000}'..='\u{10ffff}'))
}

/// Names of apps and devices come from other people. This takes out what could move the text around or hide some of it. most: letters.
pub fn printable(text: &str, most: usize) -> String {
    let plain: String = text.chars().map(|c| if is_printable(c) { c } else { ' ' }).collect();
    plain.split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ").chars().take(most).collect()
}

/// Tables of the kernel and fstab write a space in a path as \040.
pub fn without_escapes(text: &str) -> String {
    String::from_utf8(bytes_without_escapes(text.as_bytes())).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// The same for names of files, which don't have to be text.
pub fn bytes_without_escapes(bytes: &[u8]) -> Vec<u8> {
    let (mut out, mut at) = (Vec::with_capacity(bytes.len()), 0);
    while at < bytes.len() {
        match bytes.get(at..at + 4) {
            Some([b'\\', a @ b'0'..=b'3', b @ b'0'..=b'7', c @ b'0'..=b'7']) => {
                out.push((a - b'0') * 64 + (b - b'0') * 8 + (c - b'0'));
                at += 4;
            }
            _ => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    out
}

/// A version in its parts, so that 6.10 comes after 6.9. A number counts more than a word: 1.0 comes after 1.rc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version(Vec<Result<u64, String>>);

impl Version {
    pub fn of(text: &str) -> Version {
        let mut parts = Vec::new();
        let mut rest = text;
        while let Some(first) = rest.chars().next() {
            let end = |test: fn(&char) -> bool| rest.find(|c| !test(&c)).unwrap_or(rest.len());
            let size = if first.is_ascii_digit() {
                end(char::is_ascii_digit)
            } else if first.is_ascii_alphabetic() {
                end(char::is_ascii_alphabetic)
            } else {
                rest = &rest[first.len_utf8()..];
                continue;
            };
            parts.push(if first.is_ascii_digit() { Ok(rest[..size].parse().unwrap_or(u64::MAX)) } else { Err(rest[..size].into()) });
            rest = &rest[size..];
        }
        Version(parts)
    }
}
impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        for (a, b) in self.0.iter().zip(&other.0) {
            let order = match (a, b) {
                (Ok(a), Ok(b)) => a.cmp(b),
                (Err(a), Err(b)) => a.cmp(b),
                (Ok(_), Err(_)) => Ordering::Greater,
                (Err(_), Ok(_)) => Ordering::Less,
            };
            if order != Ordering::Equal {
                return order;
            }
        }
        self.0.len().cmp(&other.0.len())
    }
}
impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Bytes that arrive in pieces, as text. A letter can be cut in two between them.
#[derive(Default)]
pub struct Decoder {
    rest: Vec<u8>,
}

impl Decoder {
    pub fn feed(&mut self, bytes: &[u8]) -> String {
        self.rest.extend_from_slice(bytes);
        let mut out = String::new();
        loop {
            match std::str::from_utf8(&self.rest) {
                Ok(text) => {
                    out.push_str(text);
                    self.rest.clear();
                    return out;
                }
                Err(e) => {
                    out.push_str(std::str::from_utf8(&self.rest[..e.valid_up_to()]).unwrap_or_default());
                    match e.error_len() {
                        Some(bad) => {
                            out.push('\u{fffd}');
                            self.rest.drain(..e.valid_up_to() + bad);
                        }
                        None => {
                            self.rest.drain(..e.valid_up_to());
                            return out;
                        }
                    }
                }
            }
        }
    }
}

/// With a capital letter at the start: for a word that stands alone, such as in a cell of a list. In a sentence it stays as it is.
pub fn capital(words: &str) -> String {
    let mut letters = words.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
}

/// With a full stop at the end, if it has no other end: notes come from many places, and stand below each other.
pub fn sentence(words: &str) -> String {
    let ended = words.trim_end().trim_end_matches([')', '"', '”']).ends_with(['.', '!', '?', ':', '…']);
    if words.is_empty() || ended { words.into() } else { format!("{words}.") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moment_that_a_program_wrote() {
        for (text, at) in [
            ("1970-01-01T00:00:00Z", 0.0),
            ("2026-07-15T14:34:56Z", 1_784_126_096.0),
            ("2026-07-15T14:34:56.123456789Z", 1_784_126_096.0),
            ("2026-07-15T16:34:56+02:00", 1_784_126_096.0),
            ("2026-07-15 09:04:56-05:30", 1_784_126_096.0),
        ] {
            assert_eq!(utc(text), Some(at), "{text}");
        }
        assert!(utc("0001-01-01T00:00:00Z").unwrap() < 0.0);
        for wrong in [
            "",
            "2026-07-15",
            "2026-07-15T14:34:56",
            "2026-07-15T14:34:56 Z",
            "2026/07/15T14:34:56Z",
            "2026-07-15T14:34:56+0200",
            "2026-07-15T14:34:5€Z",
        ] {
            assert_eq!(utc(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_code_inside_a_code() {
        for hidden in ["a\x1b[\x1b[0m2Jb", "a\x1b\x1b[0m[2Jb", "a\x1b\x1b\x1b[0m[0m[2Jb"] {
            let clean = without_colours(hidden);
            assert!(!clean.contains("\x1b[") && clean.starts_with('a') && clean.ends_with('b'), "{clean:?}");
        }
        // somebody at the other end of a connection can send a line like that, and it has to be read in no time
        let (n, begun) = (300_000, std::time::Instant::now());
        let clean = without_colours(&("\x1b".repeat(n) + &"[m".repeat(n)));
        assert!(!clean.contains('\x1b') && begun.elapsed().as_secs() < 5);
    }

    /// Runs in a process of its own: the time zone counts for all of it.
    #[test]
    fn another_time_zone_counts_at_once() {
        const CHILD: &str = "TUX_CREW_TEST_OF_THE_TIME_ZONE";
        if std::env::var_os(CHILD).is_none() {
            let name = "text::tests::another_time_zone_counts_at_once";
            let ended = std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", name]).env(CHILD, "1").output().unwrap();
            assert!(ended.status.success(), "{}", String::from_utf8_lossy(&ended.stdout));
            return;
        }
        let set = |zone: &str| {
            // SAFETY: no other thread of this process reads or changes its environment
            unsafe { std::env::set_var("TZ", zone) };
            (date(0.0, "%H:%M"), parts_of(0.0)[3])
        };
        assert_eq!(set("AAA-3"), ("03:00".into(), 3));
        assert_eq!(as_local(86_400.0), 86_400.0 - 3.0 * 3600.0);
        assert_eq!(set("BBB-9"), ("09:00".into(), 9));
    }

    #[test]
    fn a_note_ends_like_a_sentence() {
        for (note, whole) in [
            ("Nothing is lost", "Nothing is lost."),
            ("Nothing is lost.", "Nothing is lost."),
            ("Why?", "Why?"),
            ("These:", "These:"),
            ("and more…", "and more…"),
            ("It runs \"fwupdmgr update\"", "It runs \"fwupdmgr update\"."),
            ("Some (not all.)", "Some (not all.)"),
            ("", ""),
        ] {
            assert_eq!(sentence(note), whole);
        }
    }

    #[test]
    fn what_stands_alone_starts_with_a_capital_letter() {
        assert_eq!(
            ["is blocked", "Is blocked", "évité", "3 days", "~/a", ""].map(capital),
            ["Is blocked", "Is blocked", "Évité", "3 days", "~/a", ""]
        );
    }

    #[test]
    fn sizes() {
        assert_eq!(
            [human(0), human(1023), human(1536), human(1u64 << 20), human(1610612736u64), human(3u64 << 40)],
            ["0 B", "1023 B", "2 KB", "1.0 MB", "1.5 GB", "3.0 TB"]
        );
    }

    #[test]
    fn versions() {
        assert!(Version::of("6.10.3") > Version::of("6.9.12"));
        assert!(Version::of("1.0") > Version::of("1.rc1"));
        assert!(Version::of("1.0.1") > Version::of("1.0"));
        assert_eq!(Version::of("6-1"), Version::of("6.1"));
    }

    #[test]
    fn what_a_line_looks_like_in_the_end() {
        assert_eq!(clean_line("10%\r50%\r\x1b[1;32mdone\x1b[0m\r\n"), "done");
        assert_eq!(clean_line("a\x1b[?25lb\x1b[é"), "abé");
    }

    #[test]
    fn spaces_in_tables() {
        assert_eq!(without_escapes("/mnt/my\\040disk\\303\\251 \\9"), "/mnt/my diské \\9");
    }

    #[test]
    fn names_that_other_people_chose() {
        assert_eq!(printable(" Evil\x1b[2J\nna\u{202e}me\u{a0}é 日 ", 90), "Evil [2J na me é 日");
        assert_eq!(printable("ééé", 2), "éé");
    }

    #[test]
    fn a_letter_in_two_pieces() {
        let mut d = Decoder::default();
        assert_eq!([d.feed(b"a\xc3"), d.feed(b"\xa9b\xffc"), d.feed(b"\xf0\x9f"), d.feed(b"\x90\xa7")], ["a", "éb\u{fffd}c", "", "🐧"]);
    }

    #[test]
    fn dates() {
        let at = moment(2026, 2, 31, 14, 5, 9);
        assert_eq!(date(at, "%Y-%m-%d %H:%M:%S"), "2026-03-03 14:05:09");
        assert_eq!(parts_of(at), [2026, 3, 3, 14, 5, 9, 2]);
    }

    #[test]
    fn errors_in_plain_words() {
        assert_eq!(reason(&std::fs::read("/not/there").unwrap_err()), "No such file or directory");
        assert_eq!(reason(&io::Error::other("odd")), "odd");
    }
}
