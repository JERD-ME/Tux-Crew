// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The top of the window: the crew, the name of the app and of the system, and what the app is doing.

use crew::names;
use crew::system::{Pm, System};
use crew::{tr, words};
use egui::{FontId, RichText, Ui};

use crate::look::worn;
use crate::{kit, logo};

/// What the app is doing.
#[derive(Clone, Copy, PartialEq)]
pub enum State {
    Ready,
    Working,
    Asking,
}

fn said(state: State) -> String {
    match state {
        State::Ready => tr!("Ready"),
        State::Working => tr!("Working"),
        State::Asking => tr!("Waiting for your answer"),
    }
}

fn about(system: &System) -> String {
    let name = &system.name;
    match system.pm {
        Pm::None => tr!("{name}, its package manager is not supported", name),
        pm => tr!("{name}, packages: {pm}", name, pm = pm.word()),
    }
}

/// section: the one that is open. page: its name, where the menu doesn't show it. right: what stands at the end of the last line.
pub fn show(ui: &mut Ui, system: &System, section: &str, page: Option<&str>, state: State, right: impl FnOnce(&mut Ui)) {
    let look = worn(ui);
    let s = look.shades;
    let window = ui.ctx().content_rect().height();
    ui.horizontal_top(|ui| {
        let high = (window / 8.0).round().clamp(look.px(72.0), look.px(100.0));
        logo::show(ui, &look, section, high);
        ui.add_space(look.px(4.0));
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add_space(((high - look.line * 3.6) / 2.0).max(0.0));
            kit::flow(ui, |ui| {
                ui.spacing_mut().item_spacing.x = look.px(16.0);
                ui.label(RichText::new(names::NAME).font(FontId::new(look.letters * 1.6, look.strong().family)).color(s.fg));
                if let Some(page) = page {
                    ui.label(RichText::new(words::page_name(page)).font(FontId::new(look.letters * 1.2, look.strong().family)).color(s.fg));
                }
            });
            kit::dim(ui, about(system));
            kit::two_ends(
                ui,
                "state",
                look.px(200.0),
                |ui| {
                    ui.horizontal(|ui| ui.label(RichText::new(said(state)).color(s.fg)));
                },
                right,
            );
        });
    });
    ui.add_space(4.0);
    kit::rule(ui);
}
