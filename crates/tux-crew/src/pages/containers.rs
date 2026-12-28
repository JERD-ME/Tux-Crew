// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What Docker, Podman and Distrobox keep on the disk. Nothing is ticked, and what exists only here stands apart.

use std::cell::RefCell;
use std::collections::BTreeSet;

use crew::containers::{self, Found, Thing};
use crew::history::Kind;
use crew::text::human;
use crew::tr;
use egui::Ui;

use super::checkup::end_line;
use super::{Page, rescan, sections, starter};
use crate::app::App;
use crate::bridge::{Bridge, How, Work};
use crate::kit::{self, button};
use crate::look::worn;
use crate::rows::{Group, PERMANENT};
use crate::run::{self, Panel, Question};

pub struct Containers {
    panel: Panel,
    about: String,
    notes: Vec<String>,
    /// What something uses now. It can't be ticked.
    busy: Vec<Thing>,
    looked: bool,
    /// More is there, but only the administrator may see it.
    locked: bool,
    /// What only the administrator may see was asked for, so a rescan asks for it, too.
    secret: bool,
}

fn panel(app: &mut App) -> &mut Panel {
    &mut app.pages.containers.panel
}

impl Containers {
    pub fn new() -> Containers {
        let after = |app: &mut App| {
            app.pages.containers.about = tr!("What is marked DONE was deleted. Rescan to see what is there now. That only looks.");
        };
        let about = tr!("Finds what Docker, Podman and Distrobox keep on this PC, and how much space it takes. Looking changes nothing.");
        Containers { panel: Panel::new(Kind::Tool, after), about, notes: vec![], busy: vec![], looked: false, locked: false, secret: false }
    }

    fn look(&mut self, bridge: &mut Bridge) {
        if bridge.job.is_some() {
            return;
        }
        self.about = tr!("Looking…");
        if self.secret {
            let digest = |pc: &crew::pc::Pc, said: Result<Vec<String>, String>| {
                let found = containers::look(pc, said.as_deref().ok());
                Ok((found, said.err()))
            };
            run::ask_admin(bridge, Question::new(containers::LOOK, tr!("Looking")), digest, |app, result| {
                let page = &mut app.pages.containers;
                match result {
                    Ok((found, None)) => page.found(found),
                    Ok((mut found, Some(why))) => {
                        page.secret = false;
                        found.notes.push(why);
                        page.found(found);
                    }
                    Err(why) => page.failed(&why),
                }
            });
        } else {
            let work = |work: &Work| containers::look(&work.pc, None);
            bridge.start(How::doing(tr!("Looking")), work, |app, result| match result {
                Ok(found) => app.pages.containers.found(found),
                Err(error) => app.pages.containers.failed(&error),
            });
        }
    }

    /// What was there a while ago is no reason to delete anything.
    fn failed(&mut self, error: &str) {
        self.about = tr!("The list couldn't be read: {error}", error);
        self.panel.renew();
        self.panel.list.fill(vec![], vec![], &BTreeSet::new());
        self.busy.clear();
    }

    fn found(&mut self, found: Found) {
        self.panel.renew();
        let groups = vec![
            Group::new(
                containers::AGAIN,
                tr!("Can be made or downloaded again"),
                tr!("Images that can be downloaded, and what builds have left behind. It only costs time and data to get it back."),
            ),
            Group::new(
                PERMANENT,
                tr!("Exists only here"),
                tr!(
                    "Volumes hold the data of containers, such as databases. Containers hold what was changed inside them. Once deleted, nothing brings that back."
                ),
            ),
        ];
        self.panel.list.fill(containers::fixes(&found.things), groups, &BTreeSet::new());
        self.about = if found.things.is_empty() {
            tr!("Nothing was found.")
        } else {
            tr!(
                "Found {all}. Nothing is ticked: choose what you want to delete. You see the full list and confirm it first.",
                all = containers::sum(&found.things)
            )
        };
        self.busy = found.things.into_iter().filter(|thing| !thing.busy.is_empty()).collect();
        self.notes = found.notes;
        self.locked = found.locked;
        self.looked = true;
    }

    fn show_busy(&self, ui: &mut Ui) {
        if self.busy.is_empty() {
            return;
        }
        ui.add_space(worn(ui).px(8.0));
        kit::title(ui, tr!("In use, so it stays"));
        for thing in &self.busy {
            let size = if thing.size > 0 { format!(", {}", human(thing.size)) } else { String::new() };
            kit::text(ui, format!("{}{size}", thing.title()));
            kit::dim(ui, &thing.busy);
        }
    }
}

impl Default for Containers {
    fn default() -> Self {
        Containers::new()
    }
}

impl Page for Containers {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let (words, about, looked) = (if self.looked { rescan() } else { tr!("Look for containers") }, self.about.clone(), self.looked);
        let (mut start, mut unlock) = (false, false);
        let (locked, notes) = (self.locked, self.notes.clone());
        let this = RefCell::new((&mut *self, &mut *bridge));
        sections(
            ui,
            "containers",
            |ui| {
                let free = this.borrow().1.free();
                start = starter(ui, this.borrow().1, &words, &about);
                notes.iter().for_each(|note| kit::note(ui, note));
                if locked {
                    unlock = button(&tr!("Show the containers of the system, with your password…")).show_if(ui, free).clicked();
                }
            },
            Some(&mut |ui| {
                let (page, bridge) = &mut *this.borrow_mut();
                let listed = looked && !page.panel.list.rows.is_empty();
                end_line(ui, bridge, &mut page.panel, panel, &tr!("Delete…"), listed, false);
            }),
            |ui| {
                let (page, bridge) = &mut *this.borrow_mut();
                let free = bridge.free();
                page.panel.list.show(ui, free);
                page.show_busy(ui);
            },
        );
        if unlock {
            self.secret = true;
        }
        if start || unlock {
            self.look(bridge);
        }
    }
}
