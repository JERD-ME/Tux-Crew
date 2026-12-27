// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The top of the window: the crew, the name of the app and of the system, and what the app is doing.

use crew::names;
use crew::system::{Pm, System};
use crew::tr;
use egui::{FontId, Rect, RichText, Sense, Ui, WidgetText, vec2};

use crate::look::{Effects, Look, worn};
use crate::{kit, logo};

/// What the app is doing.
#[derive(Clone, Copy, PartialEq)]
pub enum State {
    Ready,
    Working,
    Asking,
}

fn words(look: &Look, state: State) -> String {
    match (look.retro, state) {
        (true, State::Ready) => tr!("> READY"),
        (true, State::Working) => tr!("> WORKING"),
        (true, State::Asking) => tr!("> YOUR ANSWER, Y OR N?"),
        (false, State::Ready) => tr!("Ready"),
        (false, State::Working) => tr!("Working"),
        (false, State::Asking) => tr!("Waiting for your answer"),
    }
}

fn about(look: &Look, system: &System) -> String {
    let (name, known) = (&system.name, system.pm != Pm::None);
    let pm = system.pm.word();
    match look.retro {
        true => {
            tr!("{upper}  /  PACKAGES: {pm}", upper = name.to_uppercase(), pm = if known { pm.to_uppercase() } else { tr!("NOT SUPPORTED HERE") })
        }
        false if known => tr!("{name}, packages: {pm}", name, pm),
        false => tr!("{name}, its package manager is not supported", name),
    }
}

/// section: the one that is open. page: its name, where the menu doesn't show it. right: what stands at the end of the last line.
pub fn show(ui: &mut Ui, system: &System, section: &str, page: Option<&str>, state: State, right: impl FnOnce(&mut Ui)) {
    let look = worn(ui);
    let s = look.shades;
    let window = ui.ctx().content_rect().height();
    ui.horizontal_top(|ui| {
        let high = (window / 8.0).round().clamp(look.px(72.0), look.px(100.0));
        if look.retro {
            logo::show(ui, &look, section, high);
            ui.add_space(look.px(4.0));
        }
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if look.retro {
                ui.add_space(((high - look.line * 3.6) / 2.0).max(0.0));
            }
            kit::flow(ui, |ui| {
                ui.spacing_mut().item_spacing.x = look.px(16.0);
                ui.label(RichText::new(look.loud(names::NAME)).font(FontId::new(look.letters * 1.6, look.strong().family)).color(s.hi));
                if let Some(page) = page {
                    ui.label(
                        RichText::new(crate::rows::page_name(&look, page)).font(FontId::new(look.letters * 1.2, look.strong().family)).color(s.fg),
                    );
                }
                let job = logo::job(section);
                if !job.is_empty() && look.retro {
                    let text = WidgetText::from(RichText::new(format!("{}: {job}", crew::words::page_name(section))).color(s.dim));
                    let text = text.into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body);
                    // in a narrow window there is no line for it
                    if text.size().x <= ui.available_size_before_wrap().x {
                        ui.label(text);
                    }
                }
            });
            kit::dim(ui, about(&look, system));
            kit::two_ends(
                ui,
                "state",
                look.px(200.0),
                |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = look.px(6.0);
                        ui.label(RichText::new(words(&look, state)).color(s.fg));
                        if look.retro {
                            cursor(ui, &look);
                        }
                    });
                },
                right,
            );
        });
    });
    ui.add_space(4.0);
    kit::rule(ui);
}

/// The block after the last word. It blinks only while the window is in front.
fn cursor(ui: &mut Ui, look: &Look) {
    let (rect, _) = ui.allocate_exact_size(vec2(look.line / 2.0, look.line - 4.0), Sense::hover());
    let front = ui.input(|i| i.viewport().focused.unwrap_or(true)) && look.effects != Effects::Off;
    let half = 0.6;
    let time = ui.input(|i| i.time);
    if !front || ((time / half) as u64).is_multiple_of(2) {
        ui.painter().rect_filled(Rect::from_min_size(rect.min, rect.size()), 0.0, look.shades.fg);
    }
    if front {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(half - time % half + 0.01));
    }
}
