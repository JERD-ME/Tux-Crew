// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Why there is no internet, or a bad one: the way out, step by step.

use crew::netcheck::{self, OTHER_NAME, OUTSIDE, PAGE_HOST};
use crew::tr;
use egui::Ui;

use super::checks::{Checks, follow};
use super::{Page, rescan, sections, starter};
use crate::app::App;
use crate::bridge::Bridge;
use crate::kit;

pub struct NetCheck {
    pub checks: Checks,
}

impl Default for NetCheck {
    fn default() -> Self {
        Self::new()
    }
}

impl NetCheck {
    pub fn new() -> NetCheck {
        let about = tr!("Finds out where it hangs: this PC, the router, the provider, DNS or the web. It changes nothing.");
        NetCheck { checks: Checks::new(|app| &mut app.pages.netcheck.checks, "network-check", about) }
    }

    pub fn run(&mut self, bridge: &mut Bridge) {
        let (looks, verdict) = netcheck::looks();
        self.checks.run(bridge, looks, Some(verdict));
    }
}

impl Page for NetCheck {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let words = if self.checks.ran { rescan() } else { tr!("Check the network") };
        let (about, free) = (self.checks.about.clone(), bridge.free());
        let (mut start, mut pressed) = (false, None);
        sections(
            ui,
            "network check",
            |ui| start = starter(ui, bridge, &words, &about),
            None,
            |ui| {
                pressed = self.checks.list(ui, free);
                if self.checks.found.is_empty() {
                    let [one, other] = OUTSIDE.map(|a| a.to_string());
                    let words = tr!(
                        "It asks your router, the public DNS servers {one} and {other}, and a page at {host} that is there for this question. It also looks up {name}. Like every site that you open, they see the address of your connection, and nothing else about you or your PC.",
                        one,
                        other,
                        host = PAGE_HOST,
                        name = OTHER_NAME
                    );
                    kit::dim(ui, words);
                }
            },
        );
        if start {
            self.run(bridge);
        }
        if let Some(pressed) = pressed {
            follow(bridge, pressed, |app: &mut App| app.pages.netcheck.run(&mut app.bridge));
        }
    }
}
