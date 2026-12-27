// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! "What's wrong?": choose what troubles you, and the checks that can explain it run one after the other.

use crew::guide::{self, Trouble};
use crew::tr;
use egui::Ui;

use super::checks::{Checks, follow};
use super::{Page, sections};
use crate::app::App;
use crate::bridge::Bridge;
use crate::kit::{self, button};
use crate::look::worn;

pub struct Guide {
    pub checks: Checks,
    /// Those that this PC can have. Empty: not known yet.
    troubles: Vec<Trouble>,
    /// Until they are there, and when they can't be read.
    said: String,
    chosen: Option<Trouble>,
}

impl Default for Guide {
    fn default() -> Self {
        Self::new()
    }
}

impl Guide {
    pub fn new() -> Guide {
        Guide {
            checks: Checks::new(|app| &mut app.pages.guide.checks, "whats-wrong", String::new()),
            troubles: vec![],
            said: String::new(),
            chosen: None,
        }
    }

    pub fn run(&mut self, bridge: &mut Bridge, trouble: Trouble) {
        if bridge.job.is_some() {
            return;
        }
        self.chosen = Some(trouble);
        let (looks, verdict) = trouble.looks();
        self.checks.run(bridge, looks, Some(verdict));
    }

    fn again(app: &mut App) {
        if let Some(trouble) = app.pages.guide.chosen {
            app.pages.guide.run(&mut app.bridge, trouble);
        }
    }
}

impl Page for Guide {
    fn opened(&mut self, bridge: &mut Bridge) {
        if self.troubles.is_empty() {
            self.said = tr!("Looking…");
            bridge.aside(
                |work| guide::troubles(&work.pc),
                |app, all| {
                    let page = &mut app.pages.guide;
                    (page.troubles, page.said) = match all {
                        Ok(all) => (all, String::new()),
                        Err(error) => (vec![], tr!("The list couldn't be read: {error}", error)),
                    };
                },
            );
        }
    }

    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let free = bridge.free();
        let Some(chosen) = self.chosen else {
            let mut wanted = None;
            kit::scroll(ui, "whats wrong", |ui| {
                let look = worn(ui);
                kit::text(ui, tr!("What troubles you? The checks that can explain it run then. They change nothing, and offer what helps."));
                ui.add_space(look.px(8.0));
                if !self.said.is_empty() {
                    kit::text(ui, &self.said);
                }
                let names: Vec<String> = self.troubles.iter().map(|t| t.title()).collect();
                let widest = names.iter().map(|name| button(name).width(ui)).fold(0.0, f32::max).min(ui.available_width());
                let gap = ui.spacing().item_spacing.x;
                // as many beside each other as there is room for, up to three
                let columns = (((ui.available_width() + gap) / (widest + gap)) as usize).clamp(1, 3);
                for (row, few) in names.chunks(columns).enumerate() {
                    kit::flow(ui, |ui| {
                        for (n, name) in few.iter().enumerate() {
                            if button(name).least(widest).show_if(ui, free).clicked() {
                                wanted = Some(self.troubles[row * columns + n]);
                            }
                        }
                    });
                    ui.add_space(look.px(4.0));
                }
            });
            if let Some(trouble) = wanted {
                self.run(bridge, trouble);
            }
            return;
        };
        let (mut back, mut again, mut pressed) = (false, false, None);
        let about = self.checks.about.clone();
        sections(
            ui,
            "whats wrong, found",
            |ui| {
                kit::title(ui, chosen.title());
                kit::flow(ui, |ui| {
                    back = button(&tr!("Something else")).show_if(ui, free).clicked();
                    again = button(&super::rescan()).show_if(ui, free).clicked();
                    kit::note(ui, &about);
                });
            },
            None,
            |ui| pressed = self.checks.list(ui, free),
        );
        if back {
            self.chosen = None;
        } else if again {
            self.run(bridge, chosen);
        } else if let Some(pressed) = pressed {
            follow(bridge, pressed, Guide::again);
        }
    }
}
