// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! For when something is broken: one button for each repair.

use crew::step::Fix;
use crew::{fixes, tr};
use egui::Ui;

use super::Page;
use crate::bridge::Bridge;
use crate::kit::{self, button};
use crate::look::worn;
use crate::run;

#[derive(Default)]
pub struct Repairs {
    /// None: not known yet. Err: why they couldn't be found out.
    fixes: Option<Result<Vec<Fix>, String>>,
}

impl Repairs {
    /// What fits changes: a service can have failed since the last look. systemd can take its time, above all on a PC that needs this page.
    fn look(&mut self, bridge: &mut Bridge) {
        bridge.aside(|work| fixes::recovery_fixes(&work.pc, &work.system), |app, found| app.pages.repairs.fixes = Some(found));
    }
}

impl Page for Repairs {
    fn opened(&mut self, bridge: &mut Bridge) {
        self.look(bridge);
    }

    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let look = worn(ui);
        let free = bridge.free();
        let mut wanted = None;
        kit::scroll(ui, "repairs", |ui| {
            kit::dim(ui, tr!("Use these when something is broken. Press one to read what it does. You are asked before it starts."));
            let fixes = match &self.fixes {
                Some(Ok(fixes)) => &fixes[..],
                _ => &[],
            };
            let words = match &self.fixes {
                None => tr!("Looking…"),
                Some(Err(error)) => tr!("The list couldn't be read: {error}", error),
                Some(Ok(fixes)) if fixes.is_empty() => tr!("None of these repairs apply to this system."),
                Some(Ok(_)) => String::new(),
            };
            if !words.is_empty() {
                kit::text(ui, words);
            }
            ui.add_space(look.px(6.0));
            // as wide as the longest one, so that the notes stand in a column where there is room for that
            let widest = fixes.iter().map(|f| button(&f.title).width(ui)).fold(0.0, f32::max);
            let beside = ui.available_width() > widest + look.px(280.0);
            for fix in fixes {
                let mut line = |ui: &mut Ui| {
                    if ui.add_enabled_ui(free, |ui| button(&fix.title).least(widest).show(ui)).inner.clicked() {
                        wanted = Some(fix.clone());
                    }
                    ui.vertical(|ui| {
                        ui.add_space(look.px(3.0));
                        kit::text(ui, &fix.note);
                    });
                };
                if beside {
                    ui.horizontal_top(line).inner
                } else {
                    line(ui)
                }
                ui.add_space(look.px(10.0));
            }
        });
        if let Some(fix) = wanted {
            run::run_one_fix(bridge, &fix, |app| app.pages.repairs.look(&mut app.bridge));
        }
    }
}
