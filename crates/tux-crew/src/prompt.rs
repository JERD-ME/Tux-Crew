// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Questions, the way a terminal asks them: what is about to happen stands in the live output, and below it one line waits for y or n.
//! Only y, or yes, does it. An empty line, Escape and anything else mean no.
//!
//! A question that somebody else asks can come while the user types something for another place, and there a no does something as well. So that one
//! only takes y or n, everything else is thrown away, and what was typed is never shown in the live output.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use crew::{tr, trn};
use egui::text::{LayoutJob, TextFormat};
use egui::{Context, Event, Id, Key, Role, TextEdit, Ui, WidgetInfo};

use crate::app::App;
use crate::focus::{self, Place};
use crate::kit::{self, button};
use crate::look::worn;
use crate::output::{Output, Part};

/// Seconds until a question takes an answer, so that a key or a click meant for something else isn't one.
pub const CALM: f64 = 0.5;
/// The same for one that nobody expects: it came in the place of another one, which somebody may have been about to answer, or by itself.
const CALMER: f64 = 2.0;
/// Whoever still types something for another place pauses less than this.
const PAUSE: f64 = 0.7;

/// What to ask, and what it is about.
#[derive(Default, Clone)]
pub struct Ask {
    pub title: String,
    pub parts: Vec<Part>,
    pub question: String,
    /// A second question, for what can't be undone.
    pub sure: Option<(Vec<Part>, String)>,
    /// It can't wait until another question is answered.
    pub at_once: bool,
    /// The running job asks. It stands in the log then, together with what the steps print.
    pub of_job: bool,
    /// Whoever asks only waits for a while.
    pub lapse: Option<Lapse>,
}

/// For a question that somebody else asks, who does something without an answer. Then nobody hears one: neither yes nor no.
#[derive(Clone)]
pub struct Lapse {
    /// They don't wait any more.
    pub over: Arc<AtomicBool>,
    /// What stands in the live output then.
    pub words: String,
}
impl Lapse {
    pub fn is_over(&self) -> bool {
        self.over.load(Ordering::Relaxed)
    }
}

impl Ask {
    pub fn new(question: impl Into<String>) -> Ask {
        Ask { question: question.into(), ..Ask::default() }
    }
    pub fn title(mut self, title: impl Into<String>) -> Ask {
        self.title = title.into();
        self
    }
    /// Empty ones are left out.
    pub fn part(mut self, part: impl Into<Part>) -> Ask {
        let part = part.into();
        if !part.text().is_empty() {
            self.parts.push(part);
        }
        self
    }
    pub fn warn(self, text: impl Into<String>) -> Ask {
        self.part(Part::Warn(text.into()))
    }
    pub fn at_once(mut self) -> Ask {
        self.at_once = true;
        self
    }
}

pub type Then = Box<dyn FnOnce(&mut App, bool)>;

struct Open {
    question: String,
    /// What stands above it, for screen readers.
    about: String,
    typed: String,
    /// The time of the first frame that showed it.
    since: Option<f64>,
    calm: f64,
    /// The time of the last key that wasn't meant for it.
    key: f64,
    lapse: Option<Lapse>,
    then: Then,
}

/// The line with the question. One at a time.
#[derive(Default)]
pub struct Prompt {
    open: Option<Open>,
    /// Who had the keyboard before.
    before: Option<Place>,
}

/// The question about something that goes back by itself.
pub fn countdown(until: Instant) -> String {
    let left = until.saturating_duration_since(Instant::now()).as_secs() + 1;
    trn!("Keep the new settings? {n} second left", "Keep the new settings? {n} seconds left", left)
}

pub fn is_yes(text: &str) -> bool {
    let text = text.trim().to_lowercase();
    ["y".into(), "yes".into(), tr!("y").to_lowercase(), tr!("yes").to_lowercase()].contains(&text)
}

fn is_no(text: &str) -> bool {
    let text = text.trim().to_lowercase();
    ["n".into(), "no".into(), tr!("n").to_lowercase(), tr!("No").to_lowercase()].contains(&text)
}

impl Prompt {
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub fn question(&self) -> Option<&str> {
        self.open.as_ref().map(|o| o.question.as_str())
    }

    /// Set for a question that may stay without an answer.
    pub fn lapse(&self) -> Option<&Lapse> {
        self.open.as_ref().and_then(|open| open.lapse.as_ref())
    }

    pub fn lapses(&mut self, lapse: Option<Lapse>) {
        if let Some(open) = &mut self.open {
            open.lapse = lapse;
            if open.lapse.is_some() {
                open.calm = CALMER;
            }
        }
    }

    pub fn open(&mut self, question: String, about: &[Part], then: Then) {
        let about: String = about.iter().map(Part::text).collect::<Vec<_>>().join("\n").chars().take(1000).collect();
        self.open = Some(Open { question, about, typed: String::new(), since: None, calm: CALM, key: 0.0, lapse: None, then });
    }

    /// It came in the place of another one.
    pub fn is_other(&mut self) {
        if let Some(open) = &mut self.open {
            open.calm = CALMER;
        }
    }

    /// Other words for the same question, such as one with the seconds that are left.
    pub fn reword(&mut self, question: String) {
        if let Some(open) = &mut self.open {
            open.question = question;
        }
    }

    /// The line for the live output, and who hears the answer.
    pub fn close(&mut self, yes: bool, typed: &str) -> Option<(String, Then)> {
        let open = self.open.take()?;
        let answer = if !typed.is_empty() {
            typed.to_string()
        } else if yes {
            tr!("y")
        } else {
            tr!("n")
        };
        Some((format!("{} {answer}", asked(&open.question, open.lapse.is_some())), open.then))
    }

    /// After the last question, the keyboard goes back to where it was.
    pub fn give_back(&mut self, ctx: &Context) {
        if self.open.is_none() {
            focus::back_to(ctx, self.before.take());
        }
    }

    /// Draws it, and says what was answered: yes or no, and what was typed.
    pub fn show(&mut self, ui: &mut Ui, out: &mut Output) -> Option<(bool, String)> {
        let look = worn(ui);
        let id = Id::unique("the answer");
        let open = self.open.as_mut()?;
        let now = ui.input(|i| i.time);
        let both = open.lapse.is_some();
        let calm = open.since.is_some_and(|since| now - since >= open.calm) && (!both || now - open.key >= PAUSE);
        if open.since.is_none() {
            open.since = Some(now);
            if let Some(place) = focus::current(ui.ctx()).filter(|place| !place.is(id)) {
                self.before = Some(place); // and not the question before this one
            }
            ui.memory_mut(|m| m.request_focus(id));
        }
        if !calm {
            // typed before anybody could read the question
            let typed = |e: &Event| matches!(e, Event::Key { .. } | Event::Text(_) | Event::Paste(_) | Event::Ime(_));
            if ui.input(|i| i.events.iter().any(typed)) {
                open.key = now;
            }
            ui.input_mut(|i| i.events.retain(|e| !typed(e)));
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
        // the key that pressed the button before can still be held
        ui.input_mut(|i| i.events.retain(|e| !matches!(e, Event::Key { key: Key::Enter | Key::Space, repeat: true, .. })));
        out.scroll_keys(ui);
        // both ends of the line can answer
        let said: std::cell::RefCell<Option<(bool, String)>> = None.into();
        let say = |yes: bool, typed: &str| drop(said.replace(Some((yes, typed.to_string()))));
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            if both { open.typed.clear() } else { say(false, "") }
        }
        if out.more_below {
            kit::dim(ui, tr!("The list goes on below the edge. Page Down shows more."));
        }
        let words = asked(&open.question, both);
        let chooses = std::cell::Cell::new(false);
        let room = ui.available_width();
        let wide = look.px(90.0);
        kit::two_ends(
            ui,
            "answer",
            look.px(240.0),
            |ui| {
                ui.horizontal_top(|ui| {
                    ui.add_space(4.0);
                    let most = (ui.available_width() - wide - look.px(16.0)).max(look.px(120.0)).min(room);
                    let mut job = LayoutJob::single_section(words, TextFormat { font_id: look.fixed(), color: look.shades.fg, ..Default::default() });
                    job.wrap.max_width = most;
                    ui.vertical(|ui| {
                        ui.set_max_width(most);
                        ui.add_space(look.px(4.0));
                        chooses.set(ui.add(egui::Label::new(job).selectable(true)).is_pointer_button_down_on());
                    });
                    let field = TextEdit::singleline(&mut open.typed).id(id).font(look.fixed()).char_limit(12).desired_width(wide);
                    let response = ui.add(field.margin(egui::Margin::symmetric(look.px(6.0) as i8, look.px(3.0) as i8)));
                    response.widget_info(|| {
                        let mut info = WidgetInfo::labeled(Role::TextInput, true, &open.question);
                        info.current_text_value = Some(open.typed.clone());
                        info.hint_text = Some(open.about.clone());
                        info
                    });
                    if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && calm {
                        match is_yes(&open.typed) {
                            yes if !both => say(yes, open.typed.trim()),
                            yes if yes || is_no(&open.typed) => say(yes, ""),
                            _ => open.typed.clear(), // it was meant for something else
                        }
                    } else if !response.has_focus() && ui.memory(|m| m.focused().is_none()) {
                        response.request_focus(); // the rest of the window can't be used until then
                    }
                });
            },
            |ui| {
                let (yes, no) = (tr!("Yes"), tr!("No"));
                ui.add_enabled_ui(calm || !both, |ui| {
                    if button(&no).name(&format!("{no}: {}", open.question)).show(ui).clicked() {
                        say(false, "");
                    }
                });
                ui.add_enabled_ui(calm, |ui| {
                    if button(&yes).name(&format!("{yes}: {}", open.question)).show(ui).clicked() {
                        say(true, "");
                    }
                });
            },
        );
        if chooses.get() {
            out.choose_nothing();
        }
        said.into_inner()
    }
}

/// both: it takes nothing but one of these two. Otherwise everything else is a no.
fn asked(question: &str, both: bool) -> String {
    format!("{question} [{}/{}]", tr!("y"), if both { tr!("n") } else { tr!("N") })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_yes_is_yes() {
        for text in ["y", "Y", " yes ", "YES"] {
            assert!(is_yes(text), "{text}");
        }
        for text in ["", "n", "no", "ye", "yy", "1"] {
            assert!(!is_yes(text), "{text}");
        }
    }

    #[test]
    fn what_stands_in_the_live_output_afterwards() {
        let mut prompt = Prompt::default();
        prompt.open("Go on?".into(), &[], Box::new(|_, _| {}));
        assert_eq!(prompt.close(false, "nope").unwrap().0, "Go on? [y/N] nope");
        assert!(!prompt.is_open() && prompt.close(true, "").is_none());
        prompt.open("Go on?".into(), &[], Box::new(|_, _| {}));
        assert_eq!(prompt.close(true, "").unwrap().0, "Go on? [y/N] y");
    }
}
