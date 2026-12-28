// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Leaked passwords, a view of the page Accounts: is a password in a known leak? What is typed stays in this field, and goes when the answer is there
//! or another page is opened. It never gets into the live output, a log or the history.

use crew::leaks::{self, Sum};
use crew::secret::Secret;
use crew::{tr, trn};
use egui::{Id, Key, Ui};

use super::{Page, sections};
use crate::bridge::Bridge;
use crate::kit::{self, Edge, button};
use crate::look::worn;

pub struct Leaks {
    /// Who is asked.
    pub address: String,
    password: String,
    /// The answer of this question is waited for.
    waits: Option<usize>,
    asked: usize,
    /// What came out: whether it is bad, and the words for it.
    said: Option<(Edge, String)>,
}

impl Leaks {
    pub fn new(_bridge: &Bridge) -> Leaks {
        Leaks { address: leaks::address(), password: String::new(), waits: None, asked: 0, said: None }
    }

    fn field() -> Id {
        Id::unique("a password to look up")
    }

    fn wipe(&mut self, bridge: &Bridge) {
        self.password.clear();
        kit::forget(bridge.hand.ctx(), Self::field());
    }

    pub fn answer(&self) -> Option<&str> {
        self.said.as_ref().map(|(_, words)| &words[..])
    }

    fn look_up(&mut self, bridge: &mut Bridge) {
        let sum = Sum::of(&Secret::new(&self.password));
        self.wipe(bridge);
        self.said = None;
        self.asked += 1;
        let mine = self.asked;
        self.waits = Some(mine);
        let address = self.address.clone();
        bridge.aside(
            move |work| leaks::look_up(&work.pc, &address, &sum),
            move |app, found| {
                let page = &mut app.pages.leaks;
                if page.waits.take_if(|asked| *asked == mine).is_none() {
                    return; // the page was left
                }
                page.said = Some(match found.and_then(|found| found) {
                    Ok(0) => (
                        Edge::Plain,
                        tr!("This password isn't in any known leak. That alone doesn't make it a good one: long, and used in one place only, is what counts."),
                    ),
                    Ok(n) => {
                        let times = trn!("This password was found {n:,} time in leaks.", "This password was found {n:,} times in leaks.", n as usize);
                        (Edge::Permanent, times + " " + &tr!("Attackers try such passwords first. Change it everywhere you use it, and use another one in each place."))
                    }
                    Err(why) => (Edge::Notice, tr!("It couldn't be looked up: {why}", why)),
                });
            },
        );
    }
}

impl Page for Leaks {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let look = worn(ui);
        sections(
            ui,
            "leaks",
            |ui| {
                kit::dim(ui, tr!("Is a password of yours known to attackers? This looks it up in the leaks that “Have I Been Pwned” has collected."));
            },
            None,
            |ui| {
                let mut start = false;
                let free = self.waits.is_none();
                ui.add_space(look.px(4.0));
                kit::flow(ui, |ui| {
                    let wide = look.px(260.0).min(ui.available_width());
                    let name = tr!("Password to look up");
                    kit::text(ui, format!("{name}:"));
                    let field = kit::secret(ui, Self::field(), &mut self.password, &name, "", wide);
                    if field.changed() {
                        (self.said, self.waits) = (None, None); // that was about another password, also an answer that comes later
                    }
                    start = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    start |= button(&tr!("Look it up")).main().show_if(ui, free && !self.password.is_empty()).clicked();
                });
                ui.add_space(look.px(8.0));
                if !free {
                    kit::text(ui, tr!("Asking…"));
                } else if let Some((edge, words)) = &self.said {
                    kit::boxed(ui, *edge, |ui| {
                        kit::text(ui, words);
                    });
                }
                ui.add_space(look.px(8.0));
                kit::title(ui, tr!("What leaves this PC"));
                kit::dim(
                    ui,
                    tr!(
                        "Nothing before you press the button. Then a checksum of the password is made here, and the first 5 of its 40 characters are sent to {host}. The answer has the checksums of about a thousand leaked passwords that begin like that, and this PC looks whether yours is one of them.",
                        host = leaks::HOST
                    ),
                );
                ui.add_space(look.px(4.0));
                kit::dim(
                    ui,
                    tr!("The password itself is never sent, saved or shown, and it is gone from this field as soon as you press the button."),
                );
                if start && free && !self.password.is_empty() {
                    self.look_up(bridge);
                }
            },
        );
    }

    /// Nobody finds a password here later.
    fn left(&mut self, bridge: &mut Bridge) {
        self.wipe(bridge);
        (self.waits, self.said) = (None, None);
    }
}
