// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Move to a new PC, a view of the page Apps & Sources: saves a list of what is installed here, and installs what is missing from such a list.
//! Nothing is ticked.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::PathBuf;

use crew::history::Kind;
use crew::newpc::{self, Missing, Saved};
use crew::{tr, trn};
use egui::Ui;

use super::{Page, rescan, sections};
use crate::app::App;
use crate::bridge::{Bridge, How, Work};
use crate::kit::{self, button};
use crate::look::worn;
use crate::picker::Wanted;
use crate::rows::{FixList, Group};
use crate::run::{self, Panel};

pub struct NewPc {
    about: String,
    /// The list that was opened.
    saved: Option<Saved>,
    /// What isn't here yet, one row each.
    missing: FixList,
    by_hand: Vec<String>,
    /// The steps that are made of what is ticked.
    panel: Panel,
    /// What stays ticked when the list is made anew.
    keeps: BTreeSet<String>,
    /// There is something in it that had to wait for the sources.
    waits: bool,
    /// Goes up with each comparison, so that an answer about another list isn't taken for this one.
    turn: u64,
}

fn panel(app: &mut App) -> &mut Panel {
    &mut app.pages.newpc.panel
}

impl Default for NewPc {
    fn default() -> Self {
        NewPc {
            about: String::new(),
            saved: None,
            missing: FixList::default(),
            by_hand: vec![],
            panel: Panel::new(Kind::Tool, |app| app.pages.newpc.compare(&mut app.bridge)),
            keeps: BTreeSet::new(),
            waits: false,
            turn: 0,
        }
    }
}

impl NewPc {
    fn save(bridge: &mut Bridge) {
        let start = bridge.pc.home.join("tux-crew-apps.json");
        bridge.pick(&tr!("Save the list of your apps"), Wanted::Save, &start, |app, path| {
            let work = move |work: &Work| newpc::save(&work.pc, &work.system, &path).map(|parts| (parts, path.display().to_string()));
            app.bridge.start(How::doing(tr!("Reading what is installed")), work, |app, saved| {
                app.pages.newpc.about = match saved.and_then(|saved| saved) {
                    Ok((parts, path)) => tr!("Saved as {path}: {parts}. Keep it on another drive or in your cloud.", path, parts),
                    Err(e) => tr!("It couldn't be saved: {e}", e),
                };
            });
        });
    }

    fn open(bridge: &mut Bridge) {
        let home = bridge.pc.home.clone();
        bridge.pick(&tr!("Open a list of apps"), Wanted::File(&["json"]), &home, |app, path: PathBuf| {
            app.bridge.start(
                How::doing(tr!("Reading the list")),
                move |_| newpc::open(&path),
                |app, saved| match saved.and_then(|saved| saved) {
                    Ok(saved) => {
                        // nothing of the list before stays
                        app.pages.newpc = NewPc { saved: Some(saved), turn: app.pages.newpc.turn, ..NewPc::default() };
                        app.pages.newpc.compare(&mut app.bridge);
                    }
                    Err(e) => app.pages.newpc.about = tr!("The list couldn't be opened: {e}", e),
                },
            );
        });
    }

    /// Finds out what of the list isn't here.
    fn compare(&mut self, bridge: &mut Bridge) {
        let Some(saved) = self.saved.clone() else { return };
        self.about = tr!("Comparing…");
        self.turn += 1;
        let turn = self.turn;
        bridge.aside(
            move |work| saved.missing(&work.pc, &work.system),
            move |app, found| {
                let page = &mut app.pages.newpc;
                if page.turn != turn {
                    return;
                }
                match found.and_then(|found| found) {
                    Ok(found) => page.found(found),
                    Err(error) => {
                        (page.missing, page.by_hand) = (FixList::default(), vec![]);
                        page.about = tr!("The list couldn't be compared with this PC: {error}", error);
                    }
                }
            },
        );
    }

    fn found(&mut self, found: Missing) {
        let (ticked, waited) = (std::mem::take(&mut self.keeps), std::mem::take(&mut self.waits));
        let packages = if found.other {
            tr!(
                "The list is from another system, where packages can have other names. What doesn't exist here is left out, and you see the full list before anything is installed."
            )
        } else {
            tr!("They are installed in one go, with all that they need. You see the full list first.")
        };
        let groups = vec![
            Group::new(
                newpc::SOURCES,
                tr!("Sources, first"),
                tr!("Whoever runs a source can bring anything onto this PC with an update. Only tick what you still want."),
            ),
            Group::new(newpc::FLATPAKS, tr!("Flatpak apps"), tr!("What each of them can reach is on the page App permissions afterwards.")),
            Group::new(newpc::SNAPS, tr!("Snap apps"), ""),
            Group::new(newpc::APPS, tr!("Apps from packages"), packages),
            Group::new(newpc::PACKAGES, tr!("Other packages"), tr!("Without an entry in the menu, such as tools for the terminal and drivers.")),
        ];
        let here = trn!("{n} thing of the list is here already.", "{n} things of the list are here already.", found.here);
        self.about = match () {
            () if found.fixes.is_empty() => tr!("Nothing is missing that the app could install. {here}", here),
            () if waited => tr!("What you ticked besides the sources is still ticked. Press \"Install…\" again to go on."),
            () if !ticked.is_empty() => here,
            () => tr!("Nothing is ticked: choose what you want to have here, too. {here}", here),
        };
        self.missing.fill(found.fixes, groups, &ticked);
        self.by_hand = found.by_hand;
    }

    fn install(&mut self, bridge: &mut Bridge) {
        let ticked: Vec<_> = self.missing.ticked().map(|row| row.fix.clone()).collect();
        self.panel.renew();
        if ticked.is_empty() {
            self.panel.outcome = tr!("Tick at least one box first.");
            return;
        }
        let (steps, waiting) = newpc::steps(ticked);
        (self.waits, self.keeps) = (!waiting.is_empty(), waiting.into_iter().map(|fix| fix.id).collect());
        let all = steps.iter().map(|fix| fix.id.clone()).collect();
        self.panel.list.fill(steps, vec![], &all);
        bridge.later(|app| run::apply(app, panel));
    }

    fn top(&self, ui: &mut Ui, bridge: &mut Bridge) -> bool {
        let mut again = false;
        ui.add_enabled_ui(bridge.free(), |ui| {
            kit::flow(ui, |ui| {
                if button(&tr!("Save a list of your apps…")).show(ui).clicked() {
                    NewPc::save(bridge);
                }
                if button(&tr!("Open a saved list…")).show(ui).clicked() {
                    NewPc::open(bridge);
                }
                again = self.saved.is_some() && button(&rescan()).show(ui).clicked();
            });
        });
        if !self.about.is_empty() {
            kit::text(ui, &self.about);
        }
        again
    }

    fn low(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let (outcome, run, listed) = (self.panel.outcome.clone(), self.panel.run.clone(), !self.missing.rows.is_empty());
        let (free, mut go) = (bridge.free(), false);
        let words = |ui: &mut Ui| {
            if !outcome.is_empty() {
                kit::text(ui, outcome);
            }
        };
        kit::two_ends(ui, "low", worn(ui).px(260.0), words, |ui| {
            ui.add_enabled_ui(free, |ui| {
                go = listed && button(&tr!("Install…")).main().show(ui).clicked();
                if let Some(run) = run
                    && button(&tr!("Summary")).show(ui).clicked()
                {
                    bridge.show_summary(run);
                }
            });
        });
        if go {
            self.install(bridge);
        }
    }

    fn middle(&mut self, ui: &mut Ui, bridge: &Bridge) {
        let Some(saved) = &self.saved else {
            for text in [
                tr!(
                    "The list holds the names of your packages, Flatpak and Snap apps, and the sources that they came from. Open it on the new PC, or here after you have installed the system again, and tick what you want back."
                ),
                tr!("Your files, your settings and your passwords aren't in it. For those, use the page Backups."),
                tr!(
                    "The address of a source can have a key in its path, which looks like any other folder. If you pay for one, or it is from your work, look through the file before you give it to somebody."
                ),
                tr!(
                    "On the same distribution, nearly everything can be found again. What came from a downloaded file, and AppImages, you have to get yourself. On another one, Flatpak and Snap apps fit, and packages as far as they have the same name there."
                ),
            ] {
                kit::text(ui, text);
                ui.add_space(worn(ui).px(6.0));
            }
            return;
        };
        kit::title(ui, saved.from());
        kit::dim(ui, saved.about());
        self.missing.show(ui, bridge.free());
        if !self.by_hand.is_empty() {
            ui.add_space(worn(ui).px(8.0));
            kit::title(ui, tr!("By hand"));
            for line in &self.by_hand {
                kit::text(ui, line);
            }
        }
    }
}

impl Page for NewPc {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let mut again = false;
        let this = RefCell::new((&mut *self, &mut *bridge));
        sections(
            ui,
            "new pc",
            |ui| {
                let (page, bridge) = &mut *this.borrow_mut();
                again = page.top(ui, bridge);
            },
            Some(&mut |ui| {
                let (page, bridge) = &mut *this.borrow_mut();
                page.low(ui, bridge);
            }),
            |ui| {
                let (page, bridge) = &mut *this.borrow_mut();
                page.middle(ui, bridge);
            },
        );
        if again {
            // what is ticked stays ticked
            self.waits = false;
            self.keeps = self.missing.ticked().map(|row| row.fix.id.clone()).collect();
            self.compare(bridge);
        }
    }
}
