// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Shows the commands of the app in the live output, the way they would look if the user typed them: each one behind a "$", and below it what came
//! out. Several can be at work at once, but a terminal has only one end. So one of them stands there, and what the others said comes after it.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};

use crew::term::Screen;
use crew::typed::{Answer, NoAnswer, Typist};
use crew::{tr, trn};

use crate::bridge::Hand;
use crate::output::Kind;

/// A line, and what it is.
pub type Line = (String, Kind);

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(|e| e.into_inner())
}

/// The end of the live output, where everybody types.
#[derive(Clone)]
pub struct Terminal {
    hand: Hand,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    /// What the running steps draw. Lines go right into it, or they would come later than the output of the command.
    screen: Option<Arc<Screen>>,
    /// The command that stands at the end.
    open: Option<u64>,
    /// What was said meanwhile by others. True: it belongs to the running step.
    waiting: Vec<(Line, bool)>,
    numbers: u64,
}

impl Terminal {
    pub fn new(hand: Hand) -> Terminal {
        Terminal { hand, state: Arc::default() }
    }

    /// Steps begin or end to draw.
    pub fn draws(&self, screen: Option<Arc<Screen>>) {
        lock(&self.state).screen = screen;
    }

    /// The job types here. doing: what the commands are for.
    pub fn shell(&self, doing: &str) -> Shell {
        Shell { terminal: self.clone(), job: true, mine: Mutex::new(Mine { title: doing.into(), ..Mine::default() }) }
    }

    /// The same for something that a page has begun next to the job. That doesn't belong into the log of a run.
    pub fn other_shell(&self) -> Shell {
        Shell { job: false, ..self.shell("") }
    }

    /// job: the lines belong to the running step.
    fn put(&self, state: &State, lines: Vec<Line>, job: bool) {
        match &state.screen {
            Some(screen) => lines.iter().for_each(|(text, kind)| screen.typed(text, kind.style(), job && *kind != Kind::Plain)),
            None if lines.is_empty() => {}
            None => self.hand.act(|app| app.bridge.typed(lines)),
        }
    }

    /// Nothing stands at the end any more.
    fn close(&self, state: &mut State) {
        state.open = None;
        for (line, job) in std::mem::take(&mut state.waiting) {
            self.put(state, vec![line], job);
        }
    }
}

pub struct Shell {
    terminal: Terminal,
    /// What it runs belongs to the job.
    job: bool,
    mine: Mutex<Mine>,
}

#[derive(Default)]
struct Mine {
    /// Comes above the next command.
    title: String,
    /// The commands, and whether they stand in the live output already.
    at_work: BTreeMap<u64, (String, bool)>,
    /// What was answered last. The same once more says nothing new.
    known: HashMap<String, Answer>,
    count: usize,
}
impl Mine {
    fn with_title(&mut self, line: String) -> Vec<Line> {
        let title = std::mem::take(&mut self.title);
        (!title.is_empty()).then(|| (format!("== {title}"), Kind::Mark)).into_iter().chain([(line, Kind::Typed)]).collect()
    }
}

impl Shell {
    /// What the next commands are for. "": somebody else has said it.
    pub fn title(&self, text: &str) {
        lock(&self.mine).title = text.into();
    }

    /// What it runs belongs to the job, not to a page.
    pub fn is_job(&self) -> bool {
        self.job
    }

    /// How many commands there were.
    pub fn count(&self) -> usize {
        lock(&self.mine).count
    }

    /// All is over, also what broke off.
    pub fn finish(&self) {
        let numbers = std::mem::take(&mut lock(&self.mine).at_work);
        let mut state = lock(&self.terminal.state);
        if state.open.is_some_and(|open| numbers.contains_key(&open)) {
            self.terminal.close(&mut state);
        }
    }
}

fn lines_of(answer: &Answer) -> Vec<Line> {
    let left = (answer.left > 0).then(|| trn!("… and {n:,} more line", "… and {n:,} more lines", answer.left));
    let private = answer.private.then(|| tr!("(Not shown here, because it can hold something private.)"));
    let none = answer.none.map(|why| match why {
        NoAnswer::TooSlow(n) => trn!("(No answer within {n} second, so it was stopped.)", "(No answer within {n} seconds, so it was stopped.)", n),
        NoAnswer::NotStarted => tr!("(It couldn't be started.)"),
    });
    answer.lines.iter().cloned().chain(left).chain(private).chain(none).map(|text| (text, Kind::Plain)).collect()
}

impl Typist for Shell {
    fn begin(&self, command: &str, asks: bool) -> u64 {
        let (mut mine, mut state) = (lock(&self.mine), lock(&self.terminal.state));
        state.numbers += 1;
        let number = state.numbers;
        mine.count += 1;
        let taken = state.open.is_some_and(|open| !mine.at_work.contains_key(&open));
        let mut there = false;
        if let (false, true, false, Some(screen)) = (asks, taken, self.job, &state.screen) {
            // the running step may be drawing, and goes on after this
            there = true;
            screen.aside(command, Kind::Typed.style());
        } else if !asks || state.open.is_none() && !mine.known.contains_key(command) {
            // what changes something prints by itself, so it can't wait
            there = true;
            state.open = Some(number);
            let lines = mine.with_title(command.into());
            self.terminal.put(&state, lines, self.job);
        }
        mine.at_work.insert(number, (command.into(), there));
        number
    }

    fn end(&self, number: u64, answer: Option<Answer>) {
        let (mut mine, mut state) = (lock(&self.mine), lock(&self.terminal.state));
        let Some((command, there)) = mine.at_work.remove(&number) else { return };
        let stands = state.open == Some(number);
        if let Some(answer) = answer
            && (stands || mine.known.get(&command) != Some(&answer))
        {
            let mut lines = lines_of(&answer);
            if !stands && !there {
                lines.splice(0..0, mine.with_title(command.clone()));
            } else if !stands && !lines.is_empty() {
                // other lines have come in between
                lines.insert(0, (tr!("(The answer to: {command})", command = command.trim_start_matches("$ ")), Kind::Plain));
            }
            mine.known.insert(command, answer);
            if stands || state.open.is_none() {
                self.terminal.put(&state, lines, self.job);
            } else {
                state.waiting.extend(lines.into_iter().map(|line| (line, self.job)));
            }
        }
        if stands {
            self.terminal.close(&mut state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crew::typed::NoAnswer;

    fn answer(line: &str) -> Option<Answer> {
        Some(Answer { lines: vec![line.into()], ..Answer::default() })
    }

    /// Somebody restarts a service while an update draws its progress display.
    #[test]
    fn a_change_on_another_page_during_a_step() {
        let (hand, _acts) = Hand::for_test();
        let (terminal, screen) = (Terminal::new(hand), Arc::new(Screen::default()));
        terminal.draws(Some(screen.clone()));
        let (job, page) = (terminal.shell(""), terminal.other_shell());
        let mut shown: Vec<String> = vec![];
        let mut see = |screen: &Screen| {
            if let Some((gone, new)) = screen.for_window() {
                shown.truncate(shown.len() - gone);
                shown.extend(new.into_iter().map(|(line, _)| line));
            }
            shown.clone()
        };
        let update = job.begin("$ sudo dnf upgrade", false);
        screen.feed("\x1b[?25l[1/2] a 10%\n[2/2] b  0%");
        let restart = page.begin("$ systemctl --user restart x", false);
        page.end(restart, None);
        let look = page.begin("$ systemctl --user show x", true); // it waits for the end of the step's command
        page.end(look, answer("active"));
        let slow = page.begin("$ nmcli", true);
        page.end(slow, Some(Answer { none: Some(NoAnswer::TooSlow(60)), ..Answer::default() }));
        screen.feed("\x1b[1A\r\x1b[0J[1/2] a 99%\n[2/2] b 99%\n");
        assert_eq!(see(&screen), ["$ sudo dnf upgrade", "$ systemctl --user restart x", "[1/2] a 99%", "[2/2] b 99%", ""]);
        job.end(update, None);
        let late = ["$ systemctl --user show x", "active", "$ nmcli", "(No answer within 60 seconds, so it was stopped.)", ""];
        assert_eq!(see(&screen)[4..], late);
        screen.step_ended();
        assert_eq!(screen.for_log(), ["$ sudo dnf upgrade", "[1/2] a 99%", "[2/2] b 99%"], "only the step is in the log of the run");
    }

    /// A step takes the end over while a page waits for its answer.
    #[test]
    fn an_answer_that_comes_later_says_what_it_is_for() {
        let (hand, _acts) = Hand::for_test();
        let (terminal, screen) = (Terminal::new(hand), Arc::new(Screen::default()));
        terminal.draws(Some(screen.clone()));
        let (job, page) = (terminal.shell(""), terminal.other_shell());
        let look = page.begin("$ nmcli device", true);
        let step = job.begin("$ sudo tool", false);
        page.end(look, answer("wlan0"));
        job.end(step, None);
        let lines: Vec<String> = screen.for_window().unwrap().1.into_iter().map(|(line, _)| line).collect();
        assert_eq!(lines, ["$ nmcli device", "$ sudo tool", "(The answer to: nmcli device)", "wlan0", ""]);
    }
}
