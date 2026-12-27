// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! How well the PC is protected.

use crew::looks::Look;
use crew::report::Report;
use crew::{security, tr};
use egui::Ui;

use super::checks::{Checks, follow};
use super::{Page, rescan, sections, starter};
use crate::app::App;
use crate::bridge::Bridge;

pub struct Security {
    checks: Checks,
}

impl Default for Security {
    fn default() -> Self {
        Self::new()
    }
}

impl Security {
    pub fn new() -> Security {
        let about = tr!("The check only looks. Where it can fix something, a button says first what it changes.");
        Security { checks: Checks::new(|app| &mut app.pages.security.checks, "security", about) }
    }

    pub fn found(&self) -> &[Report] {
        &self.checks.found
    }

    pub fn run(&mut self, bridge: &mut Bridge) {
        self.checks.run(bridge, security::checks().into_iter().map(Look::check).collect(), None);
    }
}

impl Page for Security {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let words = if self.checks.ran { rescan() } else { tr!("Run security check") };
        let (about, free) = (self.checks.about.clone(), bridge.free());
        let (mut start, mut pressed) = (false, None);
        sections(ui, "security", |ui| start = starter(ui, bridge, &words, &about), None, |ui| pressed = self.checks.list(ui, free));
        if start {
            self.run(bridge);
        }
        if let Some(pressed) = pressed {
            follow(bridge, pressed, |app: &mut App| app.pages.security.run(&mut app.bridge));
        }
    }
}
