// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What several pages do: run some checks one after the other, and list what came out of them. Where something can be fixed, a button says first
//! what it changes, and where another page knows more, a button leads there.

use std::collections::BTreeSet;

use crew::diary::Log;
use crew::live::Record;
use crew::looks::{self, Look, Verdict};
use crew::report::{Go, Report};
use crew::step::Fix;
use crew::text::date;
use crew::tr;
use egui::Ui;

use crate::app::App;
use crate::bridge::{Bridge, How, Work, whole};
use crate::rows;
use crate::run;

/// Where the list is, for what comes back later.
pub type Place = fn(&mut App) -> &mut Checks;

pub struct Checks {
    place: Place,
    /// The name of its log.
    log: &'static str,
    pub found: Vec<Report>,
    open: BTreeSet<String>,
    /// What stands beside the button.
    pub about: String,
    pub ran: bool,
}

/// What was pressed in the list.
pub enum Pressed {
    Fix(Box<Fix>),
    Go(Go),
}

/// Runs a check. A broken one must not hide the others. log: None if nobody asked for the check.
pub fn look(work: &Work, look: Look, log: Option<&mut Log>) -> Vec<Report> {
    let Look { name, run } = look;
    let found = whole(|| run(&work.pc, &work.system)).unwrap_or_else(|e| {
        let name = name.split(" (").next().unwrap_or(&name);
        vec![Report::unknown(name, tr!("This check didn't work here: {e}", e))]
    });
    if let Some(log) = log {
        found.iter().for_each(|report| log.write(&report.record()));
    }
    found
}

impl Checks {
    pub fn new(place: Place, log: &'static str, about: String) -> Checks {
        Checks { place, log, found: vec![], open: BTreeSet::new(), about, ran: false }
    }

    /// Runs all of them. verdict: what stands above the rest at the end.
    pub fn run(&mut self, bridge: &mut Bridge, all: Vec<Look>, verdict: Option<Verdict>) {
        if bridge.job.is_some() {
            return;
        }
        self.found.clear();
        self.about = tr!("Checking. This changes nothing.");
        let (place, log) = (self.place, self.log);
        let how = How::doing(tr!("Starting")).steps(all.len());
        let work = move |work: &Work| {
            let mut log = Log::new(&work.pc, log);
            let mut found = vec![];
            for one in all {
                work.doing(tr!("Checking: {item}", item = one.name));
                let new = look(work, one, Some(&mut log));
                found.extend(new.clone());
                work.act(move |app| place(app).found.extend(new));
                work.step();
            }
            let end = verdict.and_then(|verdict| verdict(&found));
            end.iter().for_each(|report| log.write(&report.record()));
            end
        };
        bridge.start(how, work, move |app, result| {
            let now = date(app.bridge.pc.now(), "%H:%M");
            let page = place(app);
            page.ran = true;
            page.about = match result {
                Err(error) => tr!("The check stopped: {error}", error),
                Ok(verdict) => {
                    let end = looks::count(&page.found);
                    if let Some(verdict) = verdict {
                        page.found.insert(0, verdict);
                    }
                    tr!("Checked at {time}: {found}.", time = now, found = end)
                }
            };
        });
    }

    /// Draws what was found.
    pub fn list(&mut self, ui: &mut Ui, free: bool) -> Option<Pressed> {
        let mut pressed = None;
        for (n, report) in self.found.iter().enumerate() {
            // two can have the same title, such as those about two controllers
            let touched = ui.push_id(n, |ui| rows::result_with(ui, report, &mut self.open, free, None)).inner;
            if touched.pressed {
                pressed = report.fix.clone().map(|fix| Pressed::Fix(Box::new(fix)));
            }
            if touched.go {
                pressed = report.go.clone().map(Pressed::Go);
            }
        }
        pressed
    }
}

/// Does what was pressed. again: what looks anew after a fix.
pub fn follow(bridge: &mut Bridge, pressed: Pressed, again: fn(&mut App)) {
    match pressed {
        Pressed::Fix(fix) => run::run_one_fix(bridge, &fix, again),
        Pressed::Go(go) => bridge.later(move |app| app.go(&go)),
    }
}
