// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The whole system back to a restore point, a part of the view "Restore points": the questions before it, and what can be done as long as there are
//! two systems.

use std::path::PathBuf;

use crew::goback::{self, Not, State};
use crew::history::{self, Kind, Run};
use crew::pc::Pc;
use crew::restore::Point;
use crew::rollback::{self, Facts};
use crew::tr;
use egui::Ui;

use super::points;
use crate::bridge::Bridge;
use crate::kit::{self, button};
use crate::look::worn;
use crate::prompt::Ask;
use crate::run::{self, Question};

/// What the page knows about it.
pub struct Rollback {
    pub state: State,
    can: Result<(), Not>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Press {
    /// The other system comes with the next start, or this one is the usual one again.
    Switch,
    /// The other system is deleted.
    Keep,
}

/// Asks the admin helper for what the user has to know first, then the user, and then does it.
fn first(bridge: &mut Bridge, preview: &str, words: String, ask: impl FnOnce(Vec<String>) -> (Ask, String, String) + Send + 'static) {
    run::ask_admin(
        bridge,
        Question::new(format!("preview-{preview}"), words),
        |_, said| said,
        |app, said| match said {
            Err(why) => points::tell(app, why, false),
            Ok(lines) => {
                let (question, action, headline) = ask(lines);
                app.bridge.ask(question, move |app, yes| {
                    if yes {
                        act(&mut app.bridge, action, headline);
                    }
                });
            }
        },
    );
}

const KEEP: &str = "goback-keep";

/// headline: for the history, which stays with the files in /home.
fn act(bridge: &mut Bridge, action: String, headline: String) {
    let words = match () {
        () if action == KEEP => tr!("Deleting the other system. Don't turn the PC off"),
        () => tr!("Preparing the next start. Don't turn the PC off"),
    };
    act_with(bridge, action, headline, words);
}

fn act_with(bridge: &mut Bridge, action: String, headline: String, words: String) {
    let digest = move |pc: &Pc, said: Result<Vec<String>, String>| {
        let said = said.map(|lines| lines.join(" "));
        let x = if said.is_ok() { tr!("done") } else { tr!("failed") };
        let mut run = Run::new(pc, Kind::Repair, format!("{headline}: {x}."), said.as_ref().unwrap_or_else(|why| why), "");
        run.failed = u64::from(said.is_err());
        history::add(pc, &[run]);
        said
    };
    run::ask_admin(bridge, Question::new(action, words).changes(), digest, |app, said| {
        let fresh = said.is_ok();
        // what it means stands above the list, in the user's language
        points::tell(app, said.err().unwrap_or_default(), fresh);
    });
}

pub fn back_to(bridge: &mut Bridge, point: &Point, apart: Vec<PathBuf>) {
    let (id, when) = (point.id.clone(), point.when());
    let updates = crew::schedule::whole_plan(&bridge.pc).often.contains_key("upgrade");
    first(bridge, &format!("goback {id}"), tr!("Looking at what would be different"), move |lines| {
        let facts = Facts::of(&lines);
        let mut ask = Ask::new(tr!("Set the whole system back to {when}?", when));
        ask = facts.words(&apart, updates).into_iter().fold(ask, Ask::part);
        if facts.password {
            ask = ask.warn(tr!("Your password was another one at that time. You need that one to sign in afterwards, so only go on if you know it."));
        }
        if facts.no_admin {
            ask = ask.warn(tr!("Your account had no admin rights at that time, so this app can't bring you back from there. The way back is then \"System kept by Tux Crew\" in the menu at the start."));
        }
        (ask, format!("goback {id}"), tr!("Set the system back to {when}", when))
    });
}

impl Rollback {
    pub fn look(pc: &Pc) -> Rollback {
        Rollback { state: goback::state(pc), can: goback::layout(pc).map(|_| ()) }
    }

    pub fn offered(&self) -> bool {
        self.can.is_ok() && self.state == State::Plain
    }

    /// For the end of the page.
    pub fn note(&self) -> Option<String> {
        match &self.can {
            Ok(()) => Some(tr!(
                "\"Go back to it\" sets the whole system outside /home back with the next start. The system of today is kept until you delete it, and can be chosen in the menu at the start."
            )),
            // the name is another one as long as the system that is kept runs
            Err(_) if self.state != State::Plain => None,
            Err(not) => Some(rollback::why_not(not)),
        }
    }

    /// As long as there are two systems: which one this is, and what can be done.
    pub fn show(&self, ui: &mut Ui, free: bool) -> Option<Press> {
        let words = rollback::about(&self.state)?;
        let mut pressed = None;
        kit::text(ui, words);
        kit::flow(ui, |ui| {
            let switch = match self.state {
                State::Waiting(_) => tr!("Call it off"),
                State::Inside(_) => tr!("Make this the usual system…"),
                _ => tr!("Switch to the other system…"),
            };
            if button(&switch).main().show_if(ui, free).clicked() {
                pressed = Some(Press::Switch);
            }
            if matches!(self.state, State::After(_)) && button(&tr!("Delete the other system…")).show_if(ui, free).clicked() {
                pressed = Some(Press::Keep);
            }
        });
        ui.add_space(worn(ui).px(8.0));
        pressed
    }

    pub fn pressed(&self, bridge: &mut Bridge, what: Press) {
        const RETURN: &str = "goback-return";
        match (what, &self.state) {
            (Press::Switch, State::Waiting(_)) => {
                act_with(bridge, RETURN.into(), tr!("Call the change of the system off"), tr!("Calling it off. Don't turn the PC off"));
            }
            (Press::Switch, State::Inside(_)) => {
                let ask = Ask::new(tr!("Make this the usual system?"))
                    .part(tr!("From now on, the PC starts this one by itself. The other one stays until you delete it, and can be chosen in the menu at the start."));
                bridge.ask(ask, |app, yes| {
                    if yes {
                        act(&mut app.bridge, RETURN.into(), tr!("Make the kept system the usual one"));
                    }
                });
            }
            (Press::Switch, _) => {
                let ask = Ask::new(tr!("Switch to the other system?")).part(tr!(
                    "The next start takes the other one, as you left it, only with today's list of drives (fstab). This one stays until you delete it, and can be chosen in the menu at the start. Your files in /home stay as they are now. Until you restart the PC, you can call it off."
                ));
                bridge.ask(ask, |app, yes| {
                    if yes {
                        act(&mut app.bridge, RETURN.into(), tr!("Switch to the other system"));
                    }
                });
            }
            (Press::Keep, _) => first(bridge, KEEP, tr!("Looking at what goes with it"), |lines| {
                let kernels: Vec<&str> = lines.iter().filter_map(|l| l.strip_prefix("kernel ")).collect();
                let mut ask = Ask::new(tr!("Delete the other system?"))
                    .part(tr!("This system, your files in /home and the restore points stay."))
                    .warn(tr!("Everything that is only in the other one is deleted for good."));
                if !kernels.is_empty() {
                    ask =
                        ask.part(tr!("These kernels go, too, because only that system has the drivers for them: {list}.", list = kernels.join(", ")));
                }
                ask.sure = Some(run::for_good(format!("  {}", tr!("The other system"))));
                (ask, KEEP.into(), tr!("Delete the other system"))
            }),
        }
    }
}
