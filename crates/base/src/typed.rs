// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the app does with other programs, the way it would look if somebody typed it into a terminal: the command, and below it the answer.
//! What stands there can be typed again: words with a space or a sign in them are in quotes.

use std::borrow::Cow;
use std::ffi::OsStr;

use crate::text::{clean_line, is_printable};

/// Lines of an answer to a question of the app that are shown. The output of what changes something is never cut.
pub const LINES: usize = 100;
/// Letters of a line of such an answer.
const WIDE: usize = 300;
/// Lines with more bytes than this can be a table for a very wide terminal.
const A_TABLE: usize = 150;
/// Letters of a command.
const LONGEST: usize = 3000;
/// Begins a line of the admin helper about what is typed. It comes in the middle of the output, so that it stands in the right place.
pub const MARK: u8 = 0x1d;
/// Bytes of such a line. The kernel never mixes less than 4096 with what others write.
const WHOLE: usize = 4000;

/// Their answers can hold passwords, or what somebody has copied. Only the command is shown. A word stands anywhere in the command.
const PRIVATE: [&[&str]; 24] = [
    &["cliphist"],
    &["gpaste-client"],
    &["copyq"],
    &["clipman"],
    &["org.kde.klipper"],
    &["crontab"],
    &["gsettings", "list-recursively"],
    &["dnf", "--dump-repo-config=*"],
    &["dnf", "config-manager", "--dump"],
    &["systemctl", "cat"],
    &["getent", "shadow"],
    // the start of a container, and where a volume comes from, can have a password in them
    &["podman", "ps", "json"],
    &["podman", "volume", "ls"],
    &["podman", "inspect", "{{json .}}"],
    &["podman", "system", "df"],
    &["docker", "system", "df"],
    &["lastlog2"],
    // who is signed in, and from where
    &["loginctl", "show-session"],
    // the numbers of a modem and its SIM, and text messages
    &["mmcli", "-J"],
    // the keys of what CrowdSec talks to
    &["cscli", "bouncers"],
    &["cscli", "machines"],
    // the names that somebody tried to sign in with, which at times is a password in the wrong field
    &["cscli", "decisions", "json"],
    // who did what on this PC
    &["ausearch"],
    // the name that signs in to a server
    &["iscsiadm", "show"],
];

/// Somebody who shows what is typed, such as the live output.
pub trait Typist: Send + Sync {
    /// A command starts. asks: it only looks something up. Says a number for its end.
    fn begin(&self, command: &str, asks: bool) -> u64;
    /// What it said, unless that was shown already while it ran.
    fn end(&self, number: u64, answer: Option<Answer>);
}

/// Why nothing stands below a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoAnswer {
    /// It was stopped after this many seconds.
    TooSlow(u64),
    /// It couldn't be started.
    NotStarted,
}

/// What a program said to a question.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Answer {
    pub lines: Vec<String>,
    /// So many more lines aren't shown.
    pub left: usize,
    /// It didn't come to an answer.
    pub none: Option<NoAnswer>,
    /// It isn't shown at all, because it can hold something private.
    pub private: bool,
}

impl Answer {
    /// said: its output, and after that what it said about problems.
    pub fn of<S: AsRef<OsStr>>(command: &[S], said: &[&[u8]]) -> Answer {
        if is_private(command) {
            return Answer { private: said.iter().any(|part| !part.is_empty()), ..Answer::default() };
        }
        let mut found = Answer::default();
        for part in said {
            // some lists end each name with a zero byte
            let lines = part.split(|b| matches!(b, b'\n' | 0)).map(<[u8]>::trim_ascii_end).filter(|line| !line.is_empty());
            let mut lines: Vec<Cow<'_, str>> = lines.map(|line| String::from_utf8_lossy(&line[..line.len().min(4 * WIDE)])).collect();
            draw_together(&mut lines);
            lines.iter().for_each(|line| found.line(line));
        }
        found
    }

    pub fn line(&mut self, line: &str) {
        if self.lines.len() == LINES {
            self.left += 1;
            return;
        }
        let fine = |c: char| matches!(c, '\t' | '\u{a0}') || is_printable(c);
        let line: String = without_passwords(&clean_line(line)).chars().map(|c| if fine(c) { c } else { '\u{fffd}' }).collect();
        self.lines.push(if line.chars().count() > WIDE { line.chars().take(WIDE).chain([' ', '…']).collect() } else { line });
    }
}

/// dnf 5 is asked for tables as wide as they can be, so that it doesn't cut names off. Their columns move together here.
fn draw_together(lines: &mut [Cow<'_, str>]) {
    let rows: Vec<Vec<char>> = lines.iter().filter(|line| line.len() > A_TABLE).map(|line| line.chars().collect()).collect();
    if rows.len() < 2 {
        return;
    }
    let widest = rows.iter().map(Vec::len).max().unwrap_or(0);
    let empty: Vec<bool> = (0..widest).map(|at| rows.iter().all(|row| row.get(at).is_none_or(|c| *c == ' '))).collect();
    let stays = |at: usize| at < 2 || !empty[at - 2..=at].iter().all(|empty| *empty);
    for (line, row) in lines.iter_mut().filter(|line| line.len() > A_TABLE).zip(rows) {
        *line = row.into_iter().enumerate().filter(|(at, _)| stays(*at)).map(|(_, c)| c).collect::<String>().into();
    }
}

/// Words before a "=" in an address whose value is as good as a password.
const KEYS: [&str; 15] = [
    "token",
    "access_token",
    "auth",
    "authkey",
    "key",
    "api_key",
    "apikey",
    "password",
    "passwd",
    "pass",
    "pwd",
    "secret",
    "sig",
    "signature",
    "x-amz-signature",
];

/// What is secret at the beginning of what stands behind "://": name:password@place, or token@place.
fn secret_part(after: &str) -> Option<(usize, usize)> {
    let word = &after[..after.find(|c: char| c.is_whitespace() || "<>".contains(c)).unwrap_or(after.len())];
    let place = &word[..word.find(['/', '?', '#', '\'', '"']).unwrap_or(word.len())];
    if let Some(to) = place.rfind('@') {
        let who = &place[..to];
        let token = who.len() > 20 || ["ghp_", "gho_", "ghs_", "glpat-", "github_pat_"].iter().any(|start| who.starts_with(start));
        return who.find(':').map(|colon| colon + 1).or(token.then_some(0)).map(|from| (from, to));
    }
    // a password with a "/" or a quote in it. Behind the name of a place there would be a number
    let colon = place.find(':').filter(|_| !place.starts_with('['))?;
    let port = &place[colon + 1..];
    let to = word[colon..].rfind('@')? + colon;
    (!port.is_empty() && !port.chars().all(|c| c.is_ascii_digit()) || port.is_empty() && !word[place.len()..].starts_with('/'))
        .then_some((colon + 1, to))
}

/// Where the next address begins, which can be a part of this one: "https://proxy/https://host/x".
fn next_address(after: &str) -> usize {
    let name = |c: &char| c.is_ascii_alphanumeric() || "+.-".contains(*c);
    after.find("://").map_or(after.len(), |at| at - after[..at].chars().rev().take_while(name).count())
}

/// How far behind "://" a password can end. Others can send lines of any length, with one address after the other.
const FARTHEST: usize = 2000;

/// Addresses can have a password in them.
pub fn without_passwords(line: &str) -> Cow<'_, str> {
    if !line.contains("://") {
        return Cow::Borrowed(line);
    }
    let (mut found, mut rest) = (String::new(), line);
    while let Some(at) = rest.find("://") {
        let (before, mut after) = rest.split_at(at + 3);
        found += before;
        let near = &after[..after.floor_char_boundary(FARTHEST)];
        let has_one = near.as_bytes().contains(&b'@');
        // a password can have a "://" in it as well
        if let Some((from, to)) = has_one.then(|| secret_part(&near[..next_address(near)]).or_else(|| secret_part(near))).flatten() {
            found += &after[..from];
            found.push('…');
            after = &after[to..];
        }
        // name=value behind a "?"
        let next = next_address(after);
        let end = after[..next].find(|c: char| c.is_whitespace() || "'\"<>".contains(c)).unwrap_or(next);
        let (address, others) = after.split_at(end);
        for (n, part) in address.split_inclusive(['?', '&', ';', '#']).enumerate() {
            match part.split_once('=') {
                Some((name, value)) if n > 0 && KEYS.contains(&name.to_ascii_lowercase().as_str()) => {
                    let sign = value.chars().last().filter(|c| "?&;#".contains(*c));
                    found.extend([name, "=…"]);
                    found.extend(sign);
                }
                _ => found += part,
            }
        }
        rest = others;
    }
    Cow::Owned(found + rest)
}

/// The system log says who signed in, from where, and what somebody typed as a name by mistake. These only show what the kernel says, or no
/// messages at all.
const HARMLESS: [&str; 6] = ["-k", "--disk-usage", "--list-boots", "--rotate", "--flush", "--sync"];

pub fn is_private<S: AsRef<OsStr>>(command: &[S]) -> bool {
    let is = |test: &dyn Fn(&str) -> bool| command.iter().any(|word| word.as_ref().to_str().is_some_and(test));
    let has = |word: &&str| is(&|w| w.rsplit('/').next() == Some(*word) || w == *word);
    let of_the_log = || has(&"journalctl") && !is(&|word| HARMLESS.contains(&word) || word.starts_with("--vacuum-"));
    PRIVATE.iter().any(|words| words.iter().all(has)) || of_the_log()
}

/// The command as it would be typed. admin: with "sudo" in front, because the admin helper runs it.
pub fn line<S: AsRef<OsStr>>(command: &[S], admin: bool) -> String {
    let words = command.iter().map(|word| quoted(&word.as_ref().to_string_lossy()));
    let all = admin.then(|| "sudo".into()).into_iter().chain(words).collect::<Vec<String>>().join(" ");
    let all = without_passwords(&all);
    let long = all.chars().count() > LONGEST;
    let cut: String = if long { all.chars().take(LONGEST).chain([' ', '…']).collect() } else { all.into_owned() };
    format!("$ {cut}")
}

/// A word for a shell.
pub fn quoted(word: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "_@%+=:,./-".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        return word.into();
    }
    if word.chars().all(is_printable) {
        return format!("'{}'", word.replace('\'', r"'\''"));
    }
    let mut inside = String::new();
    for c in word.chars() {
        match c {
            '\n' => inside += r"\n",
            '\t' => inside += r"\t",
            '\r' => inside += r"\r",
            '\'' | '\\' => inside.extend(['\\', c]),
            c if c.is_ascii_control() => inside += &format!(r"\x{:02x}", c as u32),
            c if !is_printable(c) => inside += &format!(r"\U{:08x}", c as u32),
            c => inside.push(c),
        }
    }
    format!("$'{inside}'")
}

// ---------- from the admin helper to the app -------------------------------

/// What the helper says about one command.
pub enum Said<'a> {
    /// Its output comes next.
    Command(&'a str),
    /// The answer comes with `Ended`.
    Question(&'a str),
    Ended(Option<&'a Answer>),
}

impl Said<'_> {
    /// As lines in the output of a step. token: only the app and the helper know it, so no program can write such a line.
    pub fn lines(&self, token: &str) -> Vec<Vec<u8>> {
        let line = |kind: &str, text: &str| {
            let text: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
            let mut line = [&[MARK], token.as_bytes(), b" ", kind.as_bytes(), text.as_bytes()].concat();
            line.truncate(WHOLE);
            line.push(b'\n');
            line
        };
        match self {
            Said::Command(text) => vec![line("C", text)],
            Said::Question(text) => vec![line("Q", text)],
            Said::Ended(None) => vec![line("Z", "")],
            Said::Ended(Some(answer)) => {
                let mut all: Vec<_> = answer.lines.iter().map(|text| line("A", text)).collect();
                all.extend((answer.left > 0).then(|| line("M", &answer.left.to_string())));
                all.extend(answer.private.then(|| line("P", "")));
                all.extend(answer.none.map(|why| match why {
                    NoAnswer::TooSlow(seconds) => line("N", &seconds.to_string()),
                    NoAnswer::NotStarted => line("N", ""),
                }));
                all.push(line("Z", ""));
                all
            }
        }
    }
}

/// Takes these lines out of the output of the helper, and passes them on to the typist.
pub struct Listener<'a> {
    typist: Option<&'a dyn Typist>,
    /// How such a line begins. Empty: this helper doesn't say it.
    mark: Vec<u8>,
    /// What may be the beginning of one.
    held: Vec<u8>,
    /// The command that is at work.
    open: Option<u64>,
    /// None: its output is shown while it runs.
    answer: Option<Answer>,
    /// Its answer isn't for the live output.
    private: bool,
    /// Does somebody get to see the output of the action?
    shown: bool,
}

impl<'a> Listener<'a> {
    pub fn new(typist: Option<&'a dyn Typist>, token: &str, shown: bool) -> Listener<'a> {
        let mark = if token.is_empty() { vec![] } else { [&[MARK], token.as_bytes(), b" "].concat() };
        Listener { typist, mark, held: vec![], open: None, answer: None, private: false, shown }
    }

    /// Everything else goes on.
    pub fn feed(&mut self, mut part: &[u8], pass: &mut dyn FnMut(&mut Self, &[u8])) {
        while !part.is_empty() {
            if self.held.is_empty() {
                let at = part.iter().position(|b| *b == MARK).filter(|_| !self.mark.is_empty()).unwrap_or(part.len());
                if at > 0 {
                    pass(self, &part[..at]);
                }
                part = &part[at..];
                if let Some(rest) = part.strip_prefix(&[MARK]) {
                    self.held.push(MARK);
                    part = rest;
                }
            } else if self.held.len() < self.mark.len() {
                if part[0] == self.mark[self.held.len()] {
                    self.held.push(part[0]);
                    part = &part[1..];
                } else {
                    let held = std::mem::take(&mut self.held); // not one of ours
                    pass(self, &held);
                }
            } else {
                let end = part.iter().position(|b| *b == b'\n');
                self.held.extend_from_slice(&part[..end.unwrap_or(part.len())]);
                part = &part[end.map_or(part.len(), |end| end + 1)..];
                if end.is_some() {
                    let line = std::mem::take(&mut self.held);
                    pass(self, b""); // the command is over, also when its last line has no end
                    self.line(&String::from_utf8_lossy(&line[self.mark.len()..]));
                }
            }
        }
    }

    fn line(&mut self, line: &str) {
        let Some(typist) = self.typist else { return };
        let (kind, text) = line.split_at_checked(1).unwrap_or_default();
        match kind {
            "C" | "Q" => {
                self.end();
                self.open = Some(typist.begin(text, kind == "Q"));
                self.answer = (kind == "Q" || !self.shown).then(Answer::default);
                self.private = is_private(&text.split(' ').map(|word| word.trim_matches('\'')).collect::<Vec<_>>());
            }
            "Z" => self.end(),
            _ => {
                let Some(answer) = &mut self.answer else { return };
                match kind {
                    "A" if self.private => answer.private = true,
                    "A" => answer.line(text),
                    "M" => answer.left = text.parse().unwrap_or(0),
                    "P" => answer.private = true,
                    "N" => answer.none = Some(text.parse().map_or(NoAnswer::NotStarted, NoAnswer::TooSlow)),
                    _ => {}
                }
            }
        }
    }

    /// A line of the output. When nobody sees it otherwise, it is the answer of the command.
    pub fn hear(&mut self, line: &str) {
        if let (Some(answer), false) = (&mut self.answer, line.is_empty()) {
            if self.private { answer.private = true } else { answer.line(line) }
        }
    }

    /// The command is over, or the whole action.
    pub fn end(&mut self) {
        if let (Some(typist), Some(number)) = (self.typist, self.open.take()) {
            typist.end(number, self.answer.take());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Writes down what it hears.
    #[derive(Default)]
    pub struct Notes(Mutex<Vec<String>>);
    impl Typist for Notes {
        fn begin(&self, command: &str, asks: bool) -> u64 {
            let mut all = self.0.lock().unwrap();
            all.push(format!("{}{command}", if asks { "? " } else { "" }));
            all.len() as u64
        }
        fn end(&self, number: u64, answer: Option<Answer>) {
            let answer = answer.map(|a| {
                format!(
                    "{}{}{}",
                    a.lines.join("|"),
                    if a.left > 0 { format!(" +{}", a.left) } else { String::new() },
                    if a.private { " private" } else { "" }
                )
            });
            self.0.lock().unwrap().push(format!("{number}: {answer:?}"));
        }
    }

    /// What passes, and what the typist hears, when it arrives in pieces of this size.
    fn heard(bytes: &[u8], size: usize, shown: bool) -> (String, Vec<String>) {
        let (notes, mut passed) = (Notes::default(), vec![]);
        let mut listener = Listener::new(Some(&notes), "t0k", shown);
        for part in bytes.chunks(size) {
            listener.feed(part, &mut |listener, part| {
                passed.extend_from_slice(part);
                if part.contains(&b'\n') {
                    listener.hear("a line");
                }
            });
        }
        listener.end();
        (String::from_utf8(passed).unwrap(), notes.0.into_inner().unwrap())
    }

    #[test]
    fn what_the_helper_types_comes_out_of_its_output() {
        let answer = Answer { lines: vec!["one\n".into(), "é".into()], left: 7, ..Answer::default() };
        let hidden = Answer { private: true, ..Answer::default() };
        let mut all = b"before\nhalf".to_vec();
        for said in [Said::Question("$ sudo rpm -q a"), Said::Ended(Some(&answer)), Said::Command("$ sudo dnf upgrade"), Said::Ended(None)] {
            said.lines("t0k").iter().for_each(|line| all.extend(line));
            if matches!(said, Said::Command(_)) {
                all.extend(b"out\n\x1dt0 Cno\n\x1d\x1dfake C$ rm\n");
            }
        }
        for said in [Said::Question("$ sudo crontab -l"), Said::Ended(Some(&hidden)), Said::Command("$ sudo x")] {
            said.lines("t0k").iter().for_each(|line| all.extend(line));
        }
        let passes = "before\nhalfout\n\x1dt0 Cno\n\x1d\x1dfake C$ rm\n";
        let mut hears = vec![
            "? $ sudo rpm -q a",
            "1: Some(\"one |é +7\")",
            "$ sudo dnf upgrade",
            "3: None",
            "? $ sudo crontab -l",
            "5: Some(\" private\")",
            "$ sudo x",
            "7: None",
        ];
        for size in [1, 2, 3, 5, 1000] {
            assert_eq!(heard(&all, size, true), (passes.into(), hears.iter().map(|s| s.to_string()).collect()), "{size}");
        }
        // when nobody sees the output of the action, it is the answer
        (hears[3], hears[7]) = ("3: Some(\"a line|a line|a line\")", "7: Some(\"\")");
        assert_eq!(heard(&all, 1000, false).1, hears);
    }

    #[test]
    fn nobody_wants_to_know() {
        let passed = |token: &str| {
            let mut passed = vec![];
            Listener::new(None, token, true).feed(b"a\x1dt0k C$ x\nb", &mut |_, part| passed.extend_from_slice(part));
            passed
        };
        assert_eq!(passed("t0k"), b"ab");
        assert_eq!(passed(""), b"a\x1dt0k C$ x\nb"); // no such word, no such lines
    }

    #[test]
    fn a_password_in_an_address() {
        for (line, safe) in [
            ("device for office: ipp://alex:secret@192.0.2.7/ipp", "device for office: ipp://alex:…@192.0.2.7/ipp"),
            ("a https://x:y:z@b c://d e://f:80/g@h", "a https://x:…@b c://d e://f:80/g@h"),
            ("https://example.org/a:b@c", "https://example.org/a:b@c"),
            ("clone https://ghp_abc123@github.com/x and git@host", "clone https://…@github.com/x and git@host"),
            ("ssh://git@github.com/x", "ssh://git@github.com/x"),
            ("'https://alex:hun\"ter@host/x'", "'https://alex:…@host/x'"),
            ("https://alex:hun/ter@host/x", "https://alex:…@host/x"),
            ("https://host:8080/pkg@1.2", "https://host:8080/pkg@1.2"),
            ("[\"https://host/x\",\"me@mail\"]", "[\"https://host/x\",\"me@mail\"]"),
            ("http://[::1]:80/a@b", "http://[::1]:80/a@b"),
            ("get https://host/x?a=1&token=abc&b=2 (404)", "get https://host/x?a=1&token=…&b=2 (404)"),
            ("https://host/x?Signature=ab%2F&key=1#top", "https://host/x?Signature=…&key=…#top"),
            ("mail@example.org: ok", "mail@example.org: ok"),
            // in another one, or right behind it
            ("https://proxy.example/https://alex:secret@host/x", "https://proxy.example/https://alex:…@host/x"),
            ("http://proxy:3142/https://alex:secret@host/x", "http://proxy:3142/https://alex:…@host/x"),
            ("https://a/x?url=https://alex:secret@b/&key=1", "https://a/x?url=https://alex:…@b/&key=…"),
            ("https://u:p@a/x,https://alex:secret@b/x", "https://u:…@a/x,https://alex:…@b/x"),
            ("https://alex:a://b@host/x", "https://alex:…@host/x"),
            ("a://b://c", "a://b://c"),
        ] {
            assert_eq!(without_passwords(line), safe);
        }
        assert_eq!(line(&["rclone", "copy", "x", "https://a:b@c/"], false), "$ rclone copy x https://a:…@c/");
    }

    #[test]
    fn a_line_of_many_addresses_takes_no_time() {
        let began = std::time::Instant::now();
        for (part, secret) in [("://", false), ("a://b,", false), ("a://b:c@d/", true)] {
            let long = part.repeat((1 << 18) / part.len());
            let safe = without_passwords(&long);
            assert_eq!(safe == long, !secret, "{part}");
        }
        let token = "x".repeat(1500);
        assert_eq!(without_passwords(&format!("https://alex:{token}@host/x")), "https://alex:…@host/x");
        assert!(began.elapsed().as_secs() < 20, "{:?}", began.elapsed());
    }

    #[test]
    fn a_command_can_be_typed_again() {
        assert_eq!(line(&["dnf", "upgrade", "-y"], true), "$ sudo dnf upgrade -y");
        assert_eq!(line(&["rpm", "-q", "--qf", "%{NAME}\n", "it's", ""], false), r"$ rpm -q --qf $'%{NAME}\n' 'it'\''s' ''");
        assert_eq!(line(&["rm", "/home/alex/My Files/é", "a;b", "$(id)"], false), "$ rm '/home/alex/My Files/é' 'a;b' '$(id)'");
        assert_eq!(line(&["x", "\u{202e}\u{1b}\\"], false), r"$ x $'\U0000202e\x1b\\'");
        assert!(line(&["x".repeat(5000)], false).ends_with("x …"));
    }

    /// bash itself is the one who knows.
    #[test]
    fn a_shell_understands_it() {
        for word in ["a b", "it's", "", "%{NAME}\n\t'x'\\n", "$HOME `id` \"q\" !x *", "é\u{202e}\u{7}\u{e0001}a", "~/x", "#a", "-n", "a=b c"] {
            let typed = line(&["printf", "%s", word], false);
            let said = std::process::Command::new("bash").env("LC_ALL", "C.UTF-8").args(["-c", &typed[2..]]).output().unwrap();
            assert_eq!(String::from_utf8(said.stdout).unwrap(), word, "{typed}");
        }
    }

    #[test]
    fn an_answer_is_cut() {
        let long = (0..120).map(|n| format!("line {n}\n")).collect::<String>();
        let answer = Answer::of(&["rpm", "-qa"], &[long.as_bytes(), b"\n\nproblem\n"]);
        assert_eq!((answer.lines.len(), answer.left, answer.lines[99].as_str(), answer.private), (100, 21, "line 99", false));
        assert_eq!(Answer::of(&["x"], &[b"a\0b\x1b[31mc\x1b[0m\r\n", b"problem"]).lines, ["a", "bc", "problem"]);
        assert_eq!(Answer::of(&["x"], &["é".repeat(1000).as_bytes()]).lines[0].chars().count(), WIDE + 2);
        assert_eq!(Answer::of(&["x"], &[b""]), Answer::default());
        assert_eq!(Answer::of(&["x"], &["a\u{202e}b\u{7}\tc".as_bytes()]).lines, ["a\u{fffd}b\u{fffd}\tc"]);
    }

    #[test]
    fn a_table_for_a_very_wide_terminal_is_drawn_together() {
        let row = |a: &str, b: &str, c: &str| format!("{a:<180}{b:<120}{c:<150}l\n");
        let table =
            format!("{}Removing:\n{}{}", row("Package", "Arch", "Version"), row(" tree", "noarch", "0:1-1"), row(" a  b", "x86_64", "0:2.10-3"));
        let said = Answer::of(&["dnf"], &[table.as_bytes()]).lines;
        assert_eq!(said, ["Package  Arch    Version   l", "Removing:", " tree    noarch  0:1-1     l", " a  b    x86_64  0:2.10-3  l"]);
        // nothing of a table is lost, and other long lines stay as they are
        let long = format!("{}   end", "word ".repeat(35));
        assert_eq!(Answer::of(&["x"], &[long.as_bytes()]).lines, [long.as_str()]);
        let two = format!("{long}\n{}\n", "z".repeat(190));
        assert_eq!(Answer::of(&["x"], &[two.as_bytes()]).lines[0], long);
    }

    #[test]
    fn private_things_stay_out() {
        for command in [
            &["crontab", "-l"][..],
            &["cliphist", "list"],
            &["busctl", "--user", "call", "org.kde.klipper", "/klipper"],
            &["/usr/bin/crontab", "-l"],
            &["dnf", "-q", "config-manager", "--dump", "*"],
            &["podman", "system", "df", "-v"],
            &["journalctl", "-u", "sshd.service", "-b", "-q", "-o", "short", "-n", "40"],
            &["journalctl", "-b", "0", "-p", "7", "-r", "-n", "5000", "-o", "json"],
            &["journalctl", "-q", "-n", "1", "-o", "cat", "_TRANSPORT=audit"],
        ] {
            assert_eq!(Answer::of(command, &[b"RESTIC_PASSWORD=hunter2\n"]), Answer { private: true, ..Answer::default() }, "{command:?}");
        }
        assert!(
            is_private(&["iscsiadm", "-m", "node", "-T", "iqn.x", "-p", "nas", "-o", "show"]) && !is_private(&["iscsiadm", "-m", "node", "--login"])
        );
        assert!(!is_private(&["dnf", "config-manager", "setopt", "x.enabled=1"]) && !is_private(&["systemctl", "show"]));
        assert_eq!(Answer::of(&["crontab", "-l"], &[b""]), Answer::default());
        for command in [&["journalctl", "-k", "-b"][..], &["journalctl", "--disk-usage"], &["journalctl", "--rotate", "--vacuum-time=7d"]] {
            assert!(!is_private(command), "{command:?}");
        }
    }
}
