// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Answers a program that asks one thing after the other, as if somebody sat in front of it. It reads over a pipe and not from a terminal, so nobody
//! sees what is typed.

use std::io::Write;
use std::process::ChildStdin;

use crate::secret::Secret;

/// What to do about the last thing it said.
#[derive(Debug, PartialEq)]
pub enum Reply {
    /// That isn't a question, or not the whole one yet.
    Wait,
    /// Types this, and Enter. Nobody sees it.
    Hidden(Secret),
    /// The same for what may be seen, as on a terminal.
    Plain(String),
    /// Nobody here knows the answer, or it has asked for the same thing again. It gets no more to read, and ends with that.
    Hang,
}

/// What it says, for whoever shows it.
#[derive(Debug, PartialEq)]
pub enum Heard<'a> {
    Line(&'a str),
    /// Takes the place of what was said last with this one: how far it is.
    Now(&'a str),
}

/// This much of what stands before a question helps to understand it.
const ENOUGH: usize = 4096;

pub struct Talk {
    /// None: it gets no more to read.
    to: Option<ChildStdin>,
    /// The line that it is at.
    line: Vec<u8>,
    /// What it has said since the last answer.
    before: String,
    /// What was typed doesn't end its line. The program does that itself, or not.
    typed: bool,
}

impl Talk {
    pub fn with(to: Option<ChildStdin>) -> Talk {
        Talk { to, line: vec![], before: String::new(), typed: false }
    }

    /// bytes: what it has just said. asked: gets all that it has said since the last answer, and then the line that it is at.
    pub fn hear(&mut self, bytes: &[u8], asked: &mut dyn FnMut(&str, &str) -> Reply, said: &mut dyn FnMut(Heard)) {
        for byte in bytes {
            match byte {
                b'\n' if self.typed && self.line.is_empty() => {} // stands behind what was typed
                b'\n' => self.ends(said),
                b'\r' => {
                    said(Heard::Now(&String::from_utf8_lossy(&self.line)));
                    self.line.clear();
                }
                _ => self.line.push(*byte),
            }
            self.typed &= self.line.is_empty() && *byte != b'\n';
        }
        // a letter can still lack its second half
        let Ok(line) = std::str::from_utf8(&self.line) else { return };
        if line.trim().is_empty() {
            return;
        }
        let (words, shown) = match asked(&self.before, line) {
            Reply::Wait => return,
            Reply::Hang => {
                self.to = None;
                return;
            }
            Reply::Hidden(words) => (words, String::new()),
            Reply::Plain(words) => (Secret::new(&words), words),
        };
        said(Heard::Line(&format!("{line}{shown}")));
        self.line.clear();
        self.before.clear();
        self.typed = true;
        if self.to.as_mut().is_some_and(|to| to.write_all(format!("{}\n", words.bare()).as_bytes()).is_err()) {
            self.to = None; // it has ended
        }
    }

    fn ends(&mut self, said: &mut dyn FnMut(Heard)) {
        let line = String::from_utf8_lossy(&self.line).into_owned();
        self.line.clear();
        said(Heard::Line(&line));
        self.before += &line;
        self.before.push('\n');
        if let Some(from) = self.before.len().checked_sub(ENOUGH) {
            let from = (from..self.before.len()).find(|at| self.before.is_char_boundary(*at)).unwrap_or_default();
            self.before.drain(..from);
        }
    }

    /// It says nothing more.
    pub fn end(mut self, said: &mut dyn FnMut(Heard)) {
        if !self.line.is_empty() {
            self.ends(said);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::process::{Command, Stdio};

    /// Lets this script talk, and gives back what was seen of it.
    fn talk(script: &str, asked: &mut dyn FnMut(&str, &str) -> Reply) -> Vec<String> {
        let mut child = Command::new("/bin/sh").args(["-c", script]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let (mut talk, mut seen) = (Talk::with(child.stdin.take()), vec![]);
        let mut note = |said: Heard| {
            seen.push(match said {
                Heard::Line(line) => line.to_string(),
                Heard::Now(line) => format!("now {line}"),
            })
        };
        let (mut from, mut buffer) = (child.stdout.take().unwrap(), [0; 64]);
        while let Ok(read @ 1..) = from.read(&mut buffer) {
            talk.hear(&buffer[..read], asked, &mut note);
        }
        talk.end(&mut note);
        child.wait().unwrap();
        seen
    }

    #[test]
    fn it_gets_its_answers() {
        let script = "printf 'Warning: old\\nYour name: '; read -r a; printf '\\nYour word: '; read -r b; printf '\\ngot %s %s\\n\\rDone 1%%\\rDone 2%%\\nend' \"$a\" ${#b}";
        let seen = talk(script, &mut |before, line| match line {
            "Your name: " => {
                assert_eq!(before, "Warning: old\n");
                Reply::Plain("Alex".into())
            }
            "Your word: " => {
                assert_eq!(before, "");
                Reply::Hidden(Secret::new("größer"))
            }
            _ => Reply::Wait,
        });
        assert_eq!(seen, ["Warning: old", "Your name: Alex", "Your word: ", "got Alex 8", "now ", "now Done 1%", "Done 2%", "end"]);
    }

    #[test]
    fn nobody_knows_the_answer() {
        let script = "printf 'What now? '; if read -r a; then echo got; else echo; echo gives up; fi";
        assert_eq!(talk(script, &mut |_, line| if line.ends_with("? ") { Reply::Hang } else { Reply::Wait }), ["What now? ", "gives up"]);
    }

    #[test]
    fn an_empty_line_of_its_own_stays() {
        let script = "printf 'One: '; read -r a; printf '\\n\\nTwo'";
        let mut asked = |_: &str, line: &str| if line == "One: " { Reply::Hidden(Secret::default()) } else { Reply::Wait };
        assert_eq!(talk(script, &mut asked), ["One: ", "", "Two"]);
    }
}
