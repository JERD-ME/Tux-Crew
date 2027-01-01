// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Which programs crashed, and what to try. It reads this PC's own records, and deletes them when somebody wants that.

use std::collections::BTreeSet;

use crew::crashes::{self, Looked};
use crew::tr;
use egui::Ui;

use super::{Page, rescan, sections, starter};
use crate::bridge::{Bridge, How, Work};
use crate::kit::{self, button};
use crate::look::worn;
use crate::{rows, run};

pub struct Crashes {
    found: Looked,
    open: BTreeSet<String>,
    /// The programs whose reports are to go.
    ticked: BTreeSet<String>,
    about: String,
    looked: bool,
}

impl Crashes {
    pub fn new() -> Crashes {
        let about = tr!(
            "Explains which programs crashed in the last {days} days and what to try. It only reads this PC's own records and sends nothing.",
            days = crashes::DAYS
        );
        Crashes { found: Looked::default(), open: BTreeSet::new(), ticked: BTreeSet::new(), about, looked: false }
    }

    fn look(&mut self, bridge: &mut Bridge) {
        if bridge.job.is_some() {
            self.about = tr!("Another step runs right now. Rescan when it is done, to see what is there then.");
            return;
        }
        self.about = tr!("Looking…");
        let work = |work: &Work| crashes::look(&work.pc);
        bridge.start(How::doing(tr!("Reading crash records")), work, |app, result| {
            let page = &mut app.pages.crashes;
            match result {
                Ok(found) => (page.about, page.found, page.looked) = (found.about.clone(), found, true),
                Err(error) => (page.found, page.about) = (Looked::default(), tr!("The list couldn't be read: {error}", error)),
            }
            let there: BTreeSet<&String> = page.found.programs.values().collect();
            page.ticked.retain(|name| there.contains(name));
        });
    }

    /// Asks about it in the live output first. programs: None for all.
    fn delete(&self, bridge: &mut Bridge, programs: Option<BTreeSet<String>>) {
        let crashes = self.found.crashes.clone();
        let fix = crashes::deleting(&bridge.pc, &crashes, programs.as_ref());
        let there = crashes::files(&bridge.pc, &crashes);
        run::run_one_fix(bridge, &fix, move |app| {
            // what is really gone counts, also when it ended early
            let worked = app.bridge.worked;
            let known =
                move |work: &Work| crashes::deleted(&work.pc, &crashes, programs.as_ref(), worked, &there).map_err(|e| crew::text::reason(&e));
            app.bridge.saves(known, |app, result| {
                if let Err(e) = result.and_then(|r| r) {
                    app.bridge.tell(tr!("The app couldn't write down what was deleted: {e}", e));
                }
                app.pages.crashes.look(&mut app.bridge);
            });
        });
    }
}

impl Default for Crashes {
    fn default() -> Self {
        Crashes::new()
    }
}

impl Page for Crashes {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let words = if self.looked { rescan() } else { tr!("Look for crashes") };
        let (mut start, mut some, mut all) = (false, false, false);
        let free = bridge.free();
        let any = !self.found.programs.is_empty();
        let count = self.ticked.len();
        let about = self.about.clone();
        let mut low = |ui: &mut Ui| {
            let note = |ui: &mut Ui| {
                kit::dim(ui, tr!("Reports can be deleted: those of ticked programs, or all."));
            };
            kit::two_ends(ui, "low", worn(ui).px(260.0), note, |ui| {
                all = button(&tr!("Delete all…")).show_if(ui, free).clicked();
                some = button(&tr!("Delete ticked…")).main().show_if(ui, free && count > 0).clicked();
            });
        };
        sections(
            ui,
            "crashes",
            |ui| start = starter(ui, bridge, &words, &about),
            any.then_some(&mut low),
            |ui| {
                let Crashes { found, open, ticked, .. } = self;
                for (n, report) in found.reports.iter().enumerate() {
                    let Some(program) = found.programs.get(&report.title) else {
                        ui.push_id(n, |ui| rows::result(ui, report, open));
                        continue;
                    };
                    ui.push_id(n, |ui| {
                        ui.horizontal_top(|ui| {
                            let mut on = ticked.contains(program);
                            ui.vertical(|ui| {
                                ui.add_space(worn(ui).px(5.0));
                                if kit::tick_only(ui, &mut on, &tr!("Delete the reports of {name}", name = report.title)).changed() {
                                    if on {
                                        ticked.insert(program.clone())
                                    } else {
                                        ticked.remove(program)
                                    };
                                }
                            });
                            ui.vertical(|ui| rows::result(ui, report, open));
                        })
                    });
                }
            },
        );
        if start {
            self.look(bridge);
        } else if some {
            self.delete(bridge, Some(self.ticked.clone()));
        } else if all {
            self.delete(bridge, None);
        }
    }
}
