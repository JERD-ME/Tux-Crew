// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What a program would have drawn on a terminal, as a list of lines.
//!
//! Knows just enough: new lines, going back to the start of a line or some lines up to draw a progress bar again, and clearing.
//! Colours are dropped. The window shows the lines, the log gets each one once it can't change any more.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use crate::typed::without_passwords;

/// What the helper tells dnf, and `Pc::stream` every other program.
pub const WIDTH: usize = 100;
/// So many rows fit into the terminal that programs get. None of them can go back further than this.
pub const HEIGHT: u16 = 50;
/// No code moves the cursor further to the right than this.
const FURTHEST: usize = 1000;
/// Where a line goes on in the next one when the output doesn't know how wide the terminal is.
const LONGEST: usize = 100_000;
/// The window doesn't show more lines than this. Older ones are forgotten once they are in the log.
const MOST: usize = 20_000;
/// And not more letters. Whoever is on the other end of a connection can send lines of any length.
const LETTERS: usize = 20_000_000;
/// So many parts of a line that isn't finished yet are held back from the log. A line without an end doesn't wait forever.
const PARTS: usize = 20;

/// What a line is, for the window.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Style {
    #[default]
    Plain,
    /// A command of the app. A program can print a line that looks the same.
    Command,
    /// It has to stand out.
    Warning,
}

#[derive(Default)]
pub struct Screen(Mutex<Inside>);

struct Inside {
    lines: Vec<Vec<char>>,
    /// Lines that go on from the one before, because it was too long.
    joined: BTreeSet<usize>,
    /// Lines that only the window shows.
    unlogged: BTreeSet<usize>,
    /// Those that aren't plain.
    styles: BTreeMap<usize, Style>,
    /// No code goes back above this line: a program can't wipe out the command that started it.
    floor: usize,
    row: usize,
    col: usize,
    /// Only for output that knows how wide the terminal is.
    wraps: bool,
    /// The highest line that a progress display went back to, once there is one. It can only be one that the terminal still shows.
    safe: Option<usize>,
    logged: usize,
    /// Letters that came since they were counted, and how many may be there.
    came: usize,
    room: usize,
    /// For the window: the first line that changed, and how many lines it has.
    dirty: usize,
    shown: usize,
    rest: Vec<char>,
    /// Every line that was ended, for whoever wants to understand them.
    heard: Vec<String>,
}

impl Default for Inside {
    fn default() -> Self {
        Inside {
            lines: vec![vec![]],
            joined: BTreeSet::new(),
            unlogged: BTreeSet::new(),
            styles: BTreeMap::new(),
            floor: 0,
            row: 0,
            col: 0,
            wraps: false,
            safe: None,
            logged: 0,
            came: 0,
            room: LETTERS,
            dirty: 0,
            shown: 0,
            rest: vec![],
            heard: vec![],
        }
    }
}

enum Piece<'a> {
    Code(&'a [char], char),
    Control(char),
    Text(&'a [char]),
    Nothing,
}

fn is_control(c: char) -> bool {
    c < ' ' || c == '\x7f'
}

/// The first piece of a text that isn't empty, and how long it is.
fn first_piece(s: &[char]) -> (Piece<'_>, usize) {
    if s[0] == '\x1b' {
        match s.get(1) {
            Some('[') => {
                let end = s[2..].iter().position(|c| !matches!(c, ' '..='?')).map_or(s.len(), |n| n + 2);
                return match s.get(end) {
                    Some(&c @ '@'..='~') => (Piece::Code(&s[2..end], c), end + 1),
                    _ => (Piece::Nothing, 1),
                };
            }
            Some(']') => {
                let end = s[2..].iter().position(|c| matches!(c, '\x07' | '\x1b')).map_or(s.len(), |n| n + 2);
                return match (s.get(end), s.get(end + 1)) {
                    (Some('\x07'), _) => (Piece::Nothing, end + 1),
                    (Some('\x1b'), Some('\\')) => (Piece::Nothing, end + 2),
                    _ => (Piece::Nothing, 1),
                };
            }
            // these say what the next letter is about, such as which letters the terminal has
            Some(' '..='/') => return (Piece::Nothing, s.len().min(3)),
            Some(_) => return (Piece::Nothing, 2),
            None => return (Piece::Nothing, 1),
        }
    }
    if is_control(s[0]) {
        return (Piece::Control(s[0]), 1);
    }
    let end = s.iter().position(|c| is_control(*c)).unwrap_or(s.len());
    (Piece::Text(&s[..end]), end)
}

/// Where a code begins that isn't complete yet.
fn unfinished(s: &[char]) -> usize {
    let from = s.len().saturating_sub(300);
    for at in from..s.len() {
        if s[at] != '\x1b' {
            continue;
        }
        let rest = &s[at + 1..];
        let open = match rest.first() {
            None => true,
            Some(' '..='/') => rest.len() == 1,
            Some('[') => rest[1..].iter().all(|c| matches!(c, ' '..='?')),
            Some(']') => {
                let words = rest[1..].strip_suffix(&['\x1b']).unwrap_or(&rest[1..]);
                words.len() <= 200 && !words.iter().any(|c| matches!(c, '\x07' | '\x1b'))
            }
            _ => false,
        };
        if open {
            return at;
        }
    }
    s.len()
}

impl Inside {
    fn feed(&mut self, text: &str) {
        let mut all = std::mem::take(&mut self.rest);
        self.came += text.len();
        all.extend(text.chars());
        self.rest = all.split_off(unfinished(&all));
        let mut at = 0;
        while at < all.len() {
            let (piece, size) = first_piece(&all[at..]);
            match piece {
                Piece::Code(numbers, kind) => self.code(numbers, kind),
                Piece::Control(c) => self.control(c),
                Piece::Text(s) => self.write(s),
                Piece::Nothing => {}
            }
            at += size;
        }
    }

    fn control(&mut self, c: char) {
        match c {
            '\n' => {
                let mut first = self.row;
                while self.joined.contains(&first) {
                    first -= 1;
                }
                let line: String = self.lines[first..=self.row].iter().flatten().collect();
                self.heard.push(without_passwords(line.trim_end()).into());
                self.down();
            }
            '\r' => self.col = 0,
            '\x08' => self.col = self.col.saturating_sub(1),
            '\t' => self.write(&vec![' '; 8 - self.col % 8]),
            _ => {}
        }
    }

    fn code(&mut self, numbers: &[char], kind: char) {
        let words: String = numbers.iter().take(9).collect();
        let n = if !numbers.is_empty() && numbers.iter().all(char::is_ascii_digit) { words.parse::<usize>().unwrap_or(0).min(100_000) } else { 0 };
        let steps = n.max(1);
        let known = numbers.iter().all(|c| c.is_ascii_digit() || *c == ';') || numbers == ['?', '2', '5'];
        match kind {
            _ if !known => {}
            'A' | 'F' => {
                self.wraps = true;
                self.row = self.row.saturating_sub(steps).max(self.logged).max(self.floor).max(self.highest());
                self.safe = Some(self.safe.map_or(self.row, |safe| self.row.min(safe)));
                if kind == 'F' {
                    self.col = 0;
                }
            }
            'B' | 'E' => {
                self.row = (self.row + steps).min(self.lines.len() - 1);
                if kind == 'E' {
                    self.col = 0;
                }
            }
            'C' => self.col = (self.col + steps).min(FURTHEST),
            'G' => self.col = steps.min(FURTHEST) - 1,
            'K' => {
                let line = &self.lines[self.row];
                let new = match n {
                    2 => vec![],
                    1 => vec![' '; self.col].into_iter().chain(line.iter().skip(self.col).copied()).collect(),
                    _ => line[..self.col.min(line.len())].to_vec(),
                };
                self.set(self.row, new);
            }
            'J' if n == 0 => {
                let line = &self.lines[self.row];
                let kept = line[..self.col.min(line.len())].to_vec();
                self.set(self.row, kept);
                self.lines.truncate(self.row + 1);
                self.joined.split_off(&(self.row + 1));
                self.unlogged.split_off(&(self.row + 1));
                self.styles.split_off(&(self.row + 1));
                // these lines are gone, so nothing can begin there
                self.safe = self.safe.map(|safe| safe.min(self.row));
            }
            'h' | 'l' if numbers == ['?', '2', '5'] => {
                self.wraps = true; // hides the cursor while it draws a progress display
                self.safe = (kind == 'l').then_some(self.row);
            }
            _ => {}
        }
    }

    fn set(&mut self, row: usize, line: Vec<char>) {
        self.lines[row] = line;
        self.dirty = self.dirty.min(row);
    }

    /// The first row that the terminal still shows.
    fn highest(&self) -> usize {
        self.lines.len().saturating_sub(HEIGHT.into())
    }

    fn down(&mut self) {
        (self.row, self.col) = (self.row + 1, 0);
        if self.row == self.lines.len() {
            self.lines.push(vec![]);
            self.safe = self.safe.map(|safe| safe.max(self.highest()));
            self.dirty = self.dirty.min(self.row);
        }
    }

    fn write(&mut self, mut s: &[char]) {
        let width = if self.wraps { WIDTH } else { LONGEST };
        while !s.is_empty() {
            if self.col >= width {
                self.down();
                self.joined.insert(self.row);
            }
            let size = s.len().min(width - self.col);
            let line = &mut self.lines[self.row];
            if line.len() < self.col {
                line.resize(self.col, ' ');
            }
            let end = (self.col + size).min(line.len());
            line.splice(self.col..end, s[..size].iter().copied());
            self.dirty = self.dirty.min(self.row);
            self.col += size;
            s = &s[size..];
        }
    }
}

impl Inside {
    /// The first part of the line that this one belongs to.
    fn first_of(&self, row: usize) -> usize {
        (row.saturating_sub(PARTS)..=row).rev().find(|row| !self.joined.contains(row)).unwrap_or(row)
    }

    fn mark(&mut self, row: usize, style: Style) {
        if style != Style::Plain {
            self.styles.insert(row, style);
        }
    }

    /// Puts a line above the progress display, and says where that is.
    fn insert(&mut self, text: &str) -> usize {
        // a display can write any of its rows again, also a single one. And not into the middle of a line that was too long
        let at = self.first_of(self.safe.map_or(self.row, |safe| safe.min(self.row))).max(self.logged);
        self.lines.insert(at, text.chars().map(|c| if c == '\t' { ' ' } else { c }).collect());
        let next = |row: usize| row + usize::from(row >= at);
        for rows in [&mut self.joined, &mut self.unlogged] {
            *rows = rows.iter().map(|row| next(*row)).collect();
        }
        self.styles = self.styles.iter().map(|(row, style)| (next(*row), *style)).collect();
        self.row += usize::from(self.row >= at);
        self.floor += usize::from(self.floor >= at);
        self.safe = self.safe.map(|safe| safe + usize::from(safe >= at));
        self.dirty = self.dirty.min(at);
        at
    }

    /// Nothing goes back above this point any more.
    fn end_step(&mut self) {
        if self.lines.last().is_some_and(|l| !l.is_empty()) {
            self.lines.push(vec![]);
            self.dirty = self.dirty.min(self.lines.len() - 1);
        }
        (self.row, self.col, self.safe, self.wraps) = (self.lines.len() - 1, 0, None, false);
        self.floor = self.row;
        self.rest.clear();
    }

    /// Forgets lines that are in the log and in the window, when there are many.
    fn forget(&mut self) {
        let mut many = if self.lines.len() < 2 * MOST { 0 } else { self.lines.len() - MOST };
        if self.came > self.room / 4 {
            self.came = 0;
            let mut letters: usize = self.lines.iter().map(Vec::len).sum();
            if letters > self.room {
                let fits = |line: &Vec<char>| {
                    letters -= line.len();
                    letters <= self.room / 2
                };
                many = many.max(self.lines.iter().position(fits).map_or(0, |row| row + 1));
            }
        }
        let many = [many, self.logged, self.shown, self.dirty, self.row].into_iter().chain(self.safe).min().unwrap_or(0);
        if many == 0 {
            return;
        }
        self.lines.drain(..many);
        self.joined = self.joined.iter().filter_map(|row| row.checked_sub(many)).filter(|row| *row > 0).collect();
        self.unlogged = self.unlogged.iter().filter_map(|row| row.checked_sub(many)).collect();
        self.styles = self.styles.iter().filter_map(|(row, style)| Some((row.checked_sub(many)?, *style))).collect();
        self.floor = self.floor.saturating_sub(many);
        let less = |row: &mut usize| *row -= many;
        [&mut self.logged, &mut self.shown, &mut self.dirty, &mut self.row].into_iter().for_each(less);
        self.safe.iter_mut().for_each(less);
    }
}

fn text(line: &[char]) -> String {
    line.iter().collect()
}

/// The parts of one line, without a password that begins in one and goes on in the next.
fn cleaned(parts: &[Vec<char>]) -> Vec<String> {
    let whole: String = parts.iter().flatten().collect();
    let Cow::Owned(clean) = without_passwords(&whole) else { return parts.iter().map(|part| text(part)).collect() };
    let mut rest = clean.chars();
    let mut found: Vec<String> = parts.iter().map(|part| rest.by_ref().take(part.len()).collect()).collect();
    if let Some(last) = found.last_mut() {
        last.push_str(rest.as_str());
    }
    found
}

impl Screen {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inside> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn feed(&self, text: &str) {
        self.lock().feed(text);
    }

    /// A whole line from the app itself.
    pub fn line(&self, text: &str) {
        let mut s = self.lock();
        if s.col > 0 {
            s.feed("\n");
        }
        s.feed(text);
        s.feed("\n");
    }

    /// What was typed, or what came back: not from a step, so nobody hears it. The next program begins below it. logged: not only for the window.
    pub fn typed(&self, text: &str, style: Style, logged: bool) {
        let mut s = self.lock();
        s.end_step();
        let row = s.row;
        if !logged {
            s.unlogged.insert(row);
        }
        s.mark(row, style);
        s.set(row, text.chars().map(|c| if c == '\t' { ' ' } else { c }).collect());
        s.down();
        s.floor = s.row;
    }

    /// The same for what isn't from the running step, while that may be drawing. Only the window shows it. Returns how far from the end it is now.
    pub fn aside(&self, text: &str, style: Style) -> usize {
        let mut s = self.lock();
        let at = s.insert(text);
        s.unlogged.insert(at);
        s.mark(at, style);
        s.lines.len() - at
    }

    pub fn new_lines(&self) -> Vec<String> {
        std::mem::take(&mut self.lock().heard)
    }

    /// A line from the app while a program is drawing. It goes above the progress display, which counts its own lines. Returns how far from the
    /// end it is now.
    pub fn note(&self, text: &str, style: Style) -> usize {
        let mut s = self.lock();
        let at = s.insert(text);
        s.mark(at, style);
        s.lines.len() - at
    }

    /// Nothing goes back above this point any more.
    pub fn step_ended(&self) {
        self.lock().end_step();
    }

    /// The lines that are final now and were not handed out before.
    pub fn for_log(&self) -> Vec<String> {
        let mut s = self.lock();
        let end = s.first_of(s.safe.map_or(s.row, |safe| s.row.min(safe)));
        let mut found: Vec<String> = vec![];
        while s.logged < end {
            let line = text(&s.lines[s.logged]);
            match found.last_mut() {
                _ if s.unlogged.contains(&s.logged) => {}
                Some(last) if s.joined.contains(&s.logged) => last.push_str(&line),
                _ => found.push(line),
            }
            s.logged += 1;
        }
        found.iter().map(|line| without_passwords(line.trim_end()).into_owned()).collect()
    }

    /// How many of the last lines in the window have to go, and what comes instead.
    pub fn for_window(&self) -> Option<(usize, Vec<(String, Style)>)> {
        let mut s = self.lock();
        if s.dirty >= s.lines.len() && s.shown == s.lines.len() {
            return None;
        }
        let start = s.first_of(s.dirty.min(s.shown));
        let mut lines = vec![];
        while start + lines.len() < s.lines.len() {
            let first = start + lines.len();
            let end = (first + 1..s.lines.len()).find(|row| !s.joined.contains(row)).unwrap_or(s.lines.len());
            let style = |row| s.styles.get(&row).copied().unwrap_or_default();
            lines.extend(cleaned(&s.lines[first..end]).into_iter().zip((first..).map(style)));
        }
        let result = (s.shown - start, lines);
        (s.dirty, s.shown) = (s.lines.len(), s.lines.len());
        s.forget();
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Follows a Screen the way the live output does.
    #[derive(Default)]
    struct Window {
        screen: Screen,
        lines: Vec<String>,
        log: Vec<String>,
    }

    impl Window {
        fn feed(&mut self, text: &str) -> &mut Self {
            self.screen.feed(text);
            self.log.extend(self.screen.for_log());
            if let Some((gone, new)) = self.screen.for_window() {
                self.lines.truncate(self.lines.len() - gone);
                self.lines.extend(new.into_iter().map(|(line, _)| line));
            }
            self
        }
    }

    #[test]
    fn plain_lines_are_never_broken() {
        let mut w = Window::default();
        w.feed(&("x".repeat(300) + "\nhalf"));
        assert_eq!(w.lines, ["x".repeat(300), "half".into()]);
        assert_eq!(w.log, ["x".repeat(300)]);
    }

    #[test]
    fn progress_is_drawn_in_place() {
        let mut w = Window::default();
        w.feed("start\n\x1b[?25l[1/2] a 10%\n[2/2] b  0%");
        for n in [20, 60, 100] {
            w.feed(&format!("\x1b[1A\r\x1b[0J[1/2] a {n}%\n[2/2] b {n}%"));
        }
        assert_eq!(w.lines, ["start", "[1/2] a 100%", "[2/2] b 100%"]);
        assert_eq!(w.log, ["start"]); // the rest could still change
        w.screen.step_ended();
        w.feed("");
        assert_eq!(w.log, ["start", "[1/2] a 100%", "[2/2] b 100%"]);
    }

    #[test]
    fn a_command_of_the_app_stays() {
        let mut w = Window::default();
        w.screen.typed("$ sudo tool", Style::Command, true);
        w.feed("\x1b[5A\x1b[0Jfirst\n$ rm -r /home\n");
        assert_eq!(w.lines, ["$ sudo tool", "first", "$ rm -r /home", ""]);
        w.screen.step_ended();
        w.feed("");
        assert_eq!(w.log, ["$ sudo tool", "first", "$ rm -r /home"]);
        // only what the app has typed is one of its commands
        w.screen.lock().dirty = 0;
        w.screen.aside("$ rm -r /home", Style::Plain); // from an answer
        w.screen.note("Careful.", Style::Warning);
        let styles = w.screen.for_window().unwrap().1.into_iter().map(|(_, style)| style).collect::<Vec<_>>();
        assert_eq!(styles, [Style::Command, Style::Plain, Style::Plain, Style::Plain, Style::Warning, Style::Plain]);
    }

    #[test]
    fn what_another_page_does_goes_above_the_progress_display() {
        let mut w = Window::default();
        w.screen.typed("$ sudo dnf upgrade", Style::Command, true);
        w.feed("\x1b[?25l[1/2] a 10%\n[2/2] b  0%");
        w.screen.aside("$ systemctl --user restart x", Style::Command);
        w.feed("\x1b[1A\r\x1b[0J[1/2] a 90%\n[2/2] b 80%");
        assert_eq!(w.lines, ["$ sudo dnf upgrade", "$ systemctl --user restart x", "[1/2] a 90%", "[2/2] b 80%"]);
        w.screen.step_ended();
        w.feed("");
        assert_eq!(w.log, ["$ sudo dnf upgrade", "[1/2] a 90%", "[2/2] b 80%"]);
    }

    #[test]
    fn a_password_in_an_address_is_left_out() {
        let mut w = Window::default();
        w.feed("Cannot open https://alex:hunter2@repo.example/x (401)\nhalf ftp://a:b@c");
        assert_eq!(w.lines, ["Cannot open https://alex:…@repo.example/x (401)", "half ftp://a:…@c"]);
        assert_eq!((&w.log[..], w.screen.new_lines()), (&w.lines[..1], w.lines[..1].to_vec()));
    }

    /// The line is broken in the middle of it, and comes in two pieces.
    #[test]
    fn a_password_in_a_long_line_is_left_out() {
        for pieces in [&["https://alex:hunter2hunter2@repo.example/x (401)\n"][..], &["https://alex:hunter2hun", "ter2@repo.example/x (401)\n"]] {
            let mut w = Window::default();
            w.feed(&format!("\x1b[?25l1%\x1b[?25h\n{}", "a".repeat(80)));
            for piece in pieces {
                w.feed(piece);
            }
            let whole = format!("{}https://alex:…@repo.example/x (401)", "a".repeat(80));
            assert_eq!((w.lines[1..].concat(), w.lines[1].chars().count()), (whole.clone(), 100));
            assert_eq!(w.log[1..], [whole]);
        }
    }

    #[test]
    fn a_note_never_gets_into_a_long_line() {
        let mut w = Window::default();
        w.feed(&format!("\x1b[?25l1%\x1b[?25h\n{}", "a".repeat(120)));
        w.screen.note("NOTE", Style::Plain);
        w.feed("zzz\n");
        assert_eq!(w.log, ["1%".to_string(), "NOTE".into(), "a".repeat(120) + "zzz"]);
        assert_eq!(w.screen.new_lines()[1], "a".repeat(120) + "zzz");
        assert_eq!(w.lines, ["1%".to_string(), "NOTE".into(), "a".repeat(100), "a".repeat(20) + "zzz", String::new()]);
    }

    #[test]
    fn carriage_return_and_split_codes() {
        let mut w = Window::default();
        for part in ["10%\r", "100%\x1b", "[3", "2m!\x1b[0m\n", "\x1b]9;4;1;5", "0\x1b\\ok\n"] {
            w.feed(part);
        }
        assert_eq!(w.lines, ["100%!", "ok", ""]);
    }

    /// They count as two on a real terminal, and the program goes up by that many.
    #[test]
    fn long_lines_of_a_progress_display() {
        let (mut w, long) = (Window::default(), "e".repeat(150));
        w.feed(&format!("\x1b[?25lbar 1%\n{long}"));
        w.feed(&format!("\x1b[2A\r\x1b[0Jbar 9%\n{long}\n"));
        assert_eq!(w.lines, ["bar 9%".to_string(), "e".repeat(100), "e".repeat(50), String::new()]);
        assert!(w.screen.new_lines().contains(&long));
        w.screen.step_ended();
        w.feed("");
        assert_eq!(w.log, ["bar 9%".to_string(), long]);
    }

    #[test]
    fn what_is_typed() {
        let mut w = Window::default();
        w.feed("half");
        w.screen.typed("$ dnf upgrade", Style::Command, true);
        w.feed("\x1b[?25l[1/1] a 10%");
        w.feed("\r[1/1] a 100%");
        w.screen.typed("$ rpm -q a", Style::Command, true);
        w.screen.typed("a-1\t2", Style::Plain, false);
        w.feed("next\n");
        assert_eq!(w.lines, ["half", "$ dnf upgrade", "[1/1] a 100%", "$ rpm -q a", "a-1 2", "next", ""]);
        assert_eq!(w.log, ["half", "$ dnf upgrade", "[1/1] a 100%", "$ rpm -q a", "next"]);
        assert_eq!(w.screen.new_lines(), ["next"]);
        w.screen.typed("a-2", Style::Plain, false);
        w.screen.note("a note", Style::Plain); // it goes above what comes next, and not into the answer
        w.feed("end\n");
        assert_eq!((w.lines[6..].join("|"), w.log[5..].join("|")), ("a-2|a note|end|".into(), "a note|end".into()));
    }

    #[test]
    fn a_note_goes_above_the_progress() {
        let mut w = Window::default();
        w.feed("a\n\x1b[?25lbar 1%\nbar 1%");
        w.screen.note("note", Style::Plain);
        w.feed("\x1b[1A\r\x1b[0Jbar 2%\nbar 2%");
        assert_eq!(w.lines, ["a", "note", "bar 2%", "bar 2%"]);
    }

    /// The display goes up to draw again, and only then the note comes.
    #[test]
    fn a_note_in_the_middle_of_a_progress() {
        let mut w = Window::default();
        w.feed("start\na 0%\nb 0%\n\x1b[?25l\x1b[2A");
        w.screen.note("note", Style::Plain);
        w.feed("a 9%\nb 9%\n");
        let lines = |w: &Window| w.lines.iter().filter(|l| !l.is_empty()).cloned().collect::<Vec<_>>();
        assert_eq!(lines(&w), ["start", "note", "a 9%", "b 9%"]);
        // what comes next is no redraw
        w.feed("done\n");
        assert_eq!(lines(&w), ["start", "note", "a 9%", "b 9%", "done"]);
    }

    /// It goes up to the one row that has changed, and down again.
    #[test]
    fn a_note_in_a_progress_of_single_rows() {
        let (mut w, names) = (Window::default(), ["aaa", "bbb", "ccc"]);
        let row = |n: usize, what: &str| format!("\x1b[{0}A\x1b[2K\r{1}: {what}\r\x1b[{0}B", 3 - n, names[n]);
        w.feed("Pulling\n");
        names.iter().for_each(|name| _ = w.feed(&format!("\n\x1b[1A\x1b[2K\r{name}: waits\r\x1b[1B")));
        (0..3).for_each(|n| _ = w.feed(&row(n, "10%")));
        w.screen.aside("$ bluetoothctl show", Style::Command);
        w.screen.note("note", Style::Plain);
        (0..3).for_each(|n| _ = w.feed(&row(n, "complete")));
        w.feed("Done\n");
        w.screen.step_ended();
        w.feed("");
        let rows = ["aaa: complete", "bbb: complete", "ccc: complete", "Done"];
        assert_eq!(w.lines[..7], [&["Pulling", "$ bluetoothctl show", "note"][..], &rows[..]].concat());
        assert_eq!(w.log, [&["Pulling", "note"][..], &rows[..]].concat());
    }

    /// One command can be many programs, one after the other, and the first of them draws something.
    #[test]
    fn a_note_long_after_a_display() {
        let mut w = Window::default();
        w.feed("a\nb\nc\n\x1b[3Aa: done\n\x1b[2B");
        (0..3000).for_each(|n| _ = w.feed(&format!("line {n}\n")));
        assert!(w.log.len() > 2900 && w.log[..3] == ["a: done", "b", "c"], "{}", w.log.len());
        assert!(w.screen.note("note", Style::Plain) <= 1 + usize::from(HEIGHT));
        // a display can go back as far as the terminal is high, and no further
        w.feed("\x1b[500Ahighest");
        let at = w.lines.iter().position(|line| line.starts_with("highest")).unwrap();
        assert_eq!(w.lines.len() - at, usize::from(HEIGHT));
        w.feed("\x1b[500B\n");
        for _ in 0..100 {
            w.feed(&"x\n".repeat(1000));
        }
        assert!(w.screen.lock().lines.len() < 2 * MOST + 1000); // old ones are forgotten all the same
    }

    #[test]
    fn long_lines_are_forgotten_sooner() {
        let mut w = Window::default();
        w.screen.lock().room = 100_000;
        for n in 0..500 {
            w.feed(&format!("{n} {}\n", "x".repeat(2000)));
            assert!(w.screen.lock().lines.iter().map(Vec::len).sum::<usize>() < 140_000);
        }
        assert!(w.log.len() == 500 && w.lines.len() == 501 && w.lines[499].starts_with("499 x"));
        // and a line that never ends
        (0..60).for_each(|_| _ = w.feed(&"y".repeat(LONGEST / 2)));
        assert!(w.screen.lock().lines.iter().map(Vec::len).sum::<usize>() < 25 * LONGEST);
    }

    #[test]
    fn a_note_after_lines_were_taken_away() {
        let mut w = Window::default();
        w.feed("a\nb\n\x1b[?25l\x1b[2A\x1b[2B\x1b[?25lc\x1b[2A\x1b[0J");
        w.screen.note("note", Style::Plain);
        w.feed("d\n");
        assert!(w.lines.contains(&"note".to_string()), "{:?}", w.lines);
    }

    #[test]
    fn codes_leave_nothing_behind() {
        let mut w = Window::default();
        for text in ["\x1b(Ba", "\x1b[>4;2mb", "\x1b[1 qc", "\x1b(", "Bd", "\x1b[>4", ";2me\n", "\x1b[?2004hf\x1b7g\x1b#8h"] {
            w.feed(text);
        }
        assert_eq!(w.lines, ["abcde", "fgh"]);
        w.feed("\n1\n2\x1b[2A\x1b[2Ex");
        assert_eq!(w.lines[2..], ["1", "x"]);
    }

    #[test]
    fn old_lines_are_forgotten() {
        let mut w = Window::default();
        for n in 0..3 * MOST {
            w.feed(&format!("{n}\n"));
        }
        w.feed("\x1b[?25l1%\x1b[1A\r\x1b[0J2%");
        assert!(w.screen.lock().lines.len() < 2 * MOST && w.log.len() == 3 * MOST);
        assert_eq!((w.lines.len(), w.lines[5].as_str(), w.lines[3 * MOST].as_str()), (3 * MOST + 1, "5", "2%"));
        // one line without an end
        let mut w = Window::default();
        (0..5).for_each(|_| _ = w.feed(&"x".repeat(LONGEST)));
        assert_eq!(w.lines.len(), 5);
        w.feed("\n");
        assert!(w.log.concat() == "x".repeat(5 * LONGEST));
    }

    #[test]
    fn random_input_keeps_window_and_screen_equal() {
        let bits = [
            "\n",
            "\r",
            "abc",
            "\x1b[2A",
            "\x1b[0J",
            "\x1b[K",
            "\x1b[?25l",
            "\x1b[?25h",
            &"y".repeat(130),
            "\x1b[1B",
            "\x1b[5G",
            "\x1b[2K",
            "\t",
            "\x08",
            "\x1b[3",
            "\x1b[2E",
            "\x1b[>4;2m",
            "\x1b(",
        ];
        let mut seed = 1u64;
        let mut dice = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        for _ in 0..3000 {
            let mut w = Window::default();
            for _ in 0..60 {
                w.feed(bits[dice(bits.len())]);
                match dice(60) {
                    0..6 => _ = w.screen.note("n", Style::Plain),
                    6 => w.screen.step_ended(),
                    _ => {}
                }
            }
            w.feed("");
            assert_eq!(w.lines, w.screen.lock().lines.iter().map(|l| text(l)).collect::<Vec<_>>());
        }
    }
}
