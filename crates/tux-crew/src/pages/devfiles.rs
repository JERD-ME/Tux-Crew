// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Developer files, a view of the page Files: packages that build tools have downloaded, and what was built in projects. Nothing is ticked.

use std::cell::RefCell;
use std::collections::BTreeSet;

use crew::cleanup;
use crew::devfiles::{self, BUILDS, Found};
use crew::history::Kind;
use crew::text::human;
use crew::{tr, trn};
use egui::Ui;

use super::checkup::end_line;
use super::{Page, rescan, sections, starter};
use crate::app::App;
use crate::bridge::{Bridge, How, Work};
use crate::rows::{Group, PERMANENT};
use crate::run::Panel;

pub struct DevFiles {
    panel: Panel,
    about: String,
    looked: bool,
}

fn panel(app: &mut App) -> &mut Panel {
    &mut app.pages.devfiles.panel
}

impl Default for DevFiles {
    fn default() -> Self {
        DevFiles::new()
    }
}

impl DevFiles {
    pub fn new() -> DevFiles {
        let after = |app: &mut App| {
            app.pages.devfiles.about = tr!("What is marked DONE was deleted. Rescan to see what is there now. That only looks.");
        };
        let about = tr!(
            "Finds packages that build tools have downloaded, and what was built in the projects in your home folder. Source code is never listed. Looking changes nothing."
        );
        DevFiles { panel: Panel::new(Kind::Tool, after), about, looked: false }
    }

    fn look(&mut self, bridge: &mut Bridge) {
        if bridge.job.is_some() {
            return;
        }
        self.about = tr!("Looking…");
        let work = |work: &Work| (devfiles::look(&work.pc, &|| work.stopped()), work.stopped());
        bridge.start(How::doing(tr!("Looking")).stoppable(), work, |app, result| {
            let page = &mut app.pages.devfiles;
            match result {
                Ok((_, true)) => page.about = tr!("Stopped. Nothing was changed."),
                Ok((Ok(found), _)) => page.found(found),
                Ok((Err(why), _)) => page.failed(&why.to_string()),
                Err(error) => page.failed(&error),
            }
        });
    }

    /// What was there a while ago is no reason to delete anything.
    fn failed(&mut self, error: &str) {
        self.about = tr!("The list couldn't be read: {error}", error);
        self.panel.renew();
        self.panel.list.fill(vec![], vec![], &BTreeSet::new());
    }

    fn found(&mut self, found: Found) {
        self.panel.renew();
        let groups = vec![
            Group::new(
                cleanup::Group::default().word(),
                tr!("Downloaded packages"),
                tr!("Build tools get these again when a project needs them. It only costs time and data."),
            ),
            Group::new(BUILDS, tr!("Built in projects"), tr!("Made from the source code beside it, which stays. The largest first.")),
            Group::new(PERMANENT, tr!("Can hold something that exists only here"), tr!("Once deleted, nothing brings that back.")),
        ];
        self.about = if found.fixes.is_empty() {
            tr!("Nothing was found.")
        } else {
            tr!(
                "Found {size}. Nothing is ticked: choose what you want to delete. You see the full list and confirm it first.",
                size = human(found.size)
            )
        };
        if found.kept > 0 {
            let kept = trn!(
                "{n} build folder isn't listed, because there can be work of yours in it, such as a repository or files that no build makes.",
                "{n} build folders aren't listed, because there can be work of yours in them, such as a repository or files that no build makes.",
                found.kept
            );
            self.about += &format!(" {kept}");
        }
        if found.more > 0 {
            self.about += &format!(" {}", trn!("{n} small one isn't listed.", "{n} small ones aren't listed.", found.more));
        }
        self.panel.list.fill(found.fixes, groups, &BTreeSet::new());
        self.looked = true;
    }
}

impl Page for DevFiles {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let (words, about, looked) = (if self.looked { rescan() } else { tr!("Look for developer files") }, self.about.clone(), self.looked);
        let mut start = false;
        let this = RefCell::new((&mut *self, &mut *bridge));
        sections(
            ui,
            "developer files",
            |ui| start = starter(ui, this.borrow().1, &words, &about),
            Some(&mut |ui| {
                let (page, bridge) = &mut *this.borrow_mut();
                let listed = looked && !page.panel.list.rows.is_empty();
                end_line(ui, bridge, &mut page.panel, panel, &tr!("Delete…"), listed, false);
            }),
            |ui| {
                let (page, bridge) = &mut *this.borrow_mut();
                let free = bridge.free();
                page.panel.list.show(ui, free);
            },
        );
        if start {
            self.look(bridge);
        }
    }
}
