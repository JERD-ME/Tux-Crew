// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Answers the questions of OpenSnitch while the window is open: who wants to go online, and where to, stands in the live output, and one line waits
//! for y or n. Only one window can do that at a time, so nothing happens here until the user wants it.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crew::snitch::serve::{About, Answer, Lasts, Question, Server, Teller, Trouble};
use crew::{notices, tr};

use crate::bridge::Bridge;
use crate::output::Part;
use crate::prompt::{Ask, Lapse};

/// Settings: where OpenSnitch looks for a window that answers. Empty: it isn't this one.
pub const ADDRESS: &str = "opensnitch-address";
/// How long an answer counts, and for what.
pub const LASTS: &str = "opensnitch-lasts";
pub const ABOUT: &str = "opensnitch-about";

/// How long an answer counts, as it stands in the settings and on the screen. The usual one first.
pub fn times() -> Vec<(String, String)> {
    vec![(tr!("until OpenSnitch starts again"), "restart".into()), (tr!("always"), "always".into()), (tr!("only this time"), "once".into())]
}

/// What an answer is about, in the same way.
pub fn scopes() -> Vec<(String, String)> {
    vec![(tr!("the program, wherever it goes"), "program".into()), (tr!("the program and this place"), "place".into())]
}

/// Which of them the settings have.
fn chosen(bridge: &Bridge, name: &str, all: Vec<(String, String)>) -> (String, String) {
    let now = bridge.settings.or(name, "");
    let at = all.iter().position(|(_, value)| *value == now).unwrap_or(0);
    all.into_iter().nth(at).expect("there are some")
}

/// The other window can be closed by now, so it is tried again after so many seconds.
const AGAIN: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct Answers {
    server: Option<Server>,
    /// Why it can't answer, although it should.
    pub trouble: Option<Trouble>,
    /// When this was tried or looked at the last time. None: the questions aren't answered here.
    tried: Option<Instant>,
}

impl Answers {
    /// What OpenSnitch tells, while it is answered here.
    pub fn teller(&self) -> Option<Teller> {
        self.server.as_ref().filter(|server| server.is_heard()).map(Server::teller)
    }

    /// What OpenSnitch does without an answer has changed.
    pub fn meet_again(&self) {
        self.server.iter().for_each(Server::meet_again);
    }
}

/// These run what somebody else has written, so a rule for one of them counts for all of that.
fn runs_others(name: &str) -> bool {
    let name = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    ["python", "bash", "sh", "dash", "zsh", "fish", "perl", "ruby", "node", "java", "php", "lua", "wine", "wine64-preloader", "wine-preloader"]
        .contains(&name)
}

/// What it runs, if that is a file with its whole path. The rest of a command can have a password in it. Looking for the file can take long when it is
/// on a drive in the network, so this isn't for the thread of the window.
fn script(args: &[String]) -> Option<String> {
    args.iter().skip(1).find(|word| word.starts_with('/') && Path::new(word).is_file()).cloned()
}

/// The name of a program without its folder.
pub fn name_of(path: &str) -> String {
    let name = Path::new(path).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    if name.is_empty() { tr!("An unknown program") } else { name }
}

impl Bridge {
    /// Answers here if the settings say so, and stops if they don't.
    pub fn answer_opensnitch(&mut self) {
        let address = self.settings.or(ADDRESS, "");
        if address.is_empty() {
            self.answers = Answers::default();
        } else if self.answers.teller().is_none() {
            self.answers = Answers::default(); // first, or it would find itself there
            let hand = self.hand.clone();
            let hear = move |question: Question| {
                let runs = script(&question.connection.args);
                hand.act(|app| app.bridge.put_question(question, runs))
            };
            match Server::start(&address, Arc::new(hear)) {
                Ok(server) => self.answers.server = Some(server),
                Err(why) => self.answers.trouble = Some(why),
            }
        }
        self.answers.tried = (!address.is_empty()).then(Instant::now);
    }

    /// Another window may have gone, or taken over.
    pub fn try_opensnitch(&mut self) {
        let Some(tried) = self.answers.tried else { return };
        if tried.elapsed() >= AGAIN {
            self.answer_opensnitch();
        }
        self.hand.ctx().request_repaint_after(AGAIN);
    }

    /// runs: the script that the program works through.
    fn put_question(&mut self, question: Question, runs: Option<String>) {
        let connection = &question.connection;
        let (name, place) = (name_of(&connection.program), connection.to());
        let ((lasts, how), (about, what)) = (chosen(self, LASTS, times()), chosen(self, ABOUT, scopes()));
        let mut lines = vec![
            tr!("Program: {path}", path = if connection.program.is_empty() { &name } else { &connection.program }),
            tr!("Where to: {place} ({protocol})", place, protocol = connection.protocol),
        ];
        lines.extend(runs.map(|file| tr!("It runs: {file}", file)));
        if !connection.host.is_empty() {
            lines.push(tr!("Address: {address}", address = connection.address));
        }
        lines.push(tr!("Process: {n}", n = connection.pid));
        let mut ask = Ask::new(tr!("Let {name} go online?", name)).title(tr!("OpenSnitch asks")).part(lines.join("\n")).part(tr!(
            "Your answer counts for {about}, {lasts}. The page “Online access” can change that.",
            about,
            lasts
        ));
        if runs_others(&name) && what == "program" {
            ask = ask.part(Part::Warn(tr!("{name} runs programs that others wrote, so this answer counts for all of them.", name)));
        }
        ask.lapse = Some(Lapse { over: question.over(), words: tr!("There was no answer, so OpenSnitch did what its own settings say.") });
        if !self.hand.ctx().input(|i| i.focused) {
            // where to only stands in the window: others can see a notification, too
            let text = format!("{}\n{}", tr!("{name} wants to go online.", name), tr!("Answer in the window of Tux Crew."));
            self.quietly(move |work| notices::send(&work.pc, &tr!("OpenSnitch asks"), &text, None, false), |_, _| ());
        }
        self.ask(ask, move |_, allow| {
            let lasts = match how.as_str() {
                "always" => Lasts::Always,
                "once" => Lasts::Once,
                _ => Lasts::Restart,
            };
            question.answer(Answer { allow, lasts, about: if what == "place" { About::Place } else { About::Program } });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs() {
        assert!(runs_others("python3.14") && runs_others("bash") && !runs_others("firefox") && !runs_others("7z"));
        let args = |all: &[&str]| all.iter().map(|word| word.to_string()).collect::<Vec<_>>();
        assert_eq!(script(&args(&["python3", "--password", "Cargo.toml", "/proc/self/status"])).as_deref(), Some("/proc/self/status"));
        assert_eq!(script(&args(&["/proc/self/status", "x", "/none"])), None);
        assert_eq!((name_of("/usr/bin/curl").as_str(), name_of("").as_str()), ("curl", "An unknown program"));
    }
}
