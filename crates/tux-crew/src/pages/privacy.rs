// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What apps and browsers keep about the user. Nothing is ticked until the user does it.

use std::cell::RefCell;
use std::collections::BTreeSet;

use crew::history::Kind;
use crew::step::Fix;
use crew::text::human;
use crew::{cleanup, keep, privacy, tr};
use egui::Ui;

use super::checkup::low_line;
use super::{Page, rescan, sections, starter};
use crate::app::App;
use crate::bridge::{Bridge, How, Work};
use crate::rows::Group;
use crate::run::Panel;

pub struct Privacy {
    pub panel: Panel,
    pub about: String,
    looked: bool,
}

fn panel(app: &mut App) -> &mut Panel {
    &mut app.pages.privacy.panel
}

impl Privacy {
    pub fn new() -> Privacy {
        let after = |app: &mut App| {
            app.pages.privacy.about = tr!("What is marked DONE was deleted. Rescan to see what is there now. That only looks.");
        };
        let about = tr!("Finds what apps and browsers keep about you, and how much space it takes. Looking changes nothing.");
        Privacy { panel: Panel::new(Kind::Privacy, after), about, looked: false }
    }

    pub fn look(&mut self, bridge: &mut Bridge) {
        if bridge.job.is_some() {
            return;
        }
        self.about = tr!("Looking…");
        let work = |work: &Work| -> Result<Vec<Fix>, String> {
            privacy::available(&work.pc, &work.system, &mut |text| work.doing(tr!("Looking: {text}", text))).map_err(|_| keep::Unreadable.to_string())
        };
        bridge.start(How::doing(tr!("Looking")), work, |app, result| app.pages.privacy.found(&app.bridge, result.and_then(|r| r)));
    }

    fn found(&mut self, bridge: &Bridge, result: Result<Vec<Fix>, String>) {
        let fixes = match result {
            Ok(fixes) => fixes,
            Err(error) => {
                self.about = tr!("The list couldn't be read: {error}", error);
                self.panel.renew();
                self.panel.list.fill(vec![], vec![], &BTreeSet::new());
                return;
            }
        };
        let total: u64 = fixes.iter().map(|f| f.size).sum();
        self.panel.renew();
        let groups = cleanup::Group::ALL.iter().map(|g| {
            let (name, note) = g.words();
            Group::new(g.word(), name, note)
        });
        self.panel.list.fill(fixes, groups.collect(), &BTreeSet::new());
        self.looked = true;
        let kept = keep::load(&bridge.pc).unwrap_or_default();
        let stay: Vec<String> = kept.into_iter().filter(|k| k.kind == keep::Kind::Browser).map(|k| k.name).collect();
        self.about = if self.panel.list.rows.is_empty() {
            tr!("Nothing was found.")
        } else {
            tr!("Found {size}. Nothing is ticked: choose what you want to delete. You see the full list and confirm it first.", size = human(total))
        };
        if !stay.is_empty() {
            self.about += &tr!(" On your never-touch list and left out: {names}.", names = stay.join(", "));
        }
    }

    /// The never-touch list. It holds from now on in any case, but what is listed was measured before.
    pub fn list_changed(&mut self) {
        if !self.panel.list.rows.is_empty() {
            self.about = tr!("Your never-touch list has changed, and it already holds. Rescan to see the new sizes.");
        }
    }
}

impl Default for Privacy {
    fn default() -> Self {
        Privacy::new()
    }
}

impl Page for Privacy {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let (words, about, looked) = (if self.looked { rescan() } else { tr!("Look for traces") }, self.about.clone(), self.looked);
        let mut start = false;
        let this = RefCell::new((&mut self.panel, &mut *bridge));
        sections(
            ui,
            "privacy",
            |ui| start = starter(ui, this.borrow().1, &words, &about),
            Some(&mut |ui| {
                let (list, bridge) = &mut *this.borrow_mut();
                let listed = looked && !list.list.rows.is_empty();
                low_line(ui, bridge, list, panel, &tr!("Delete…"), listed);
            }),
            |ui| {
                let (list, bridge) = &mut *this.borrow_mut();
                let free = bridge.free();
                list.list.show(ui, free);
            },
        );
        if start {
            self.look(bridge);
        }
    }
}
