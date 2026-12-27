// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The welcome screen at the first start: what the app does, how the screen should look, where things are, and what can be turned on.
//! Settings opens it again.

use crew::settings::Settings;
use crew::words::page_name;
use crew::{tr, words};
use egui::{Rect, Ui, UiBuilder, pos2};

use crate::app::App;
use crate::bridge::Bridge;
use crate::kit::{self, button};
use crate::look::{self, worn};
use crate::pages::settings as choices;
use crate::sheet::Sheet;
use crate::{menu, rows};

const SEEN: &str = "welcomed";

pub fn seen(settings: &Settings) -> bool {
    settings.on(SEEN, false)
}

pub struct Welcome {
    at: usize,
    /// The first start waits with the check-up until this is closed.
    first: bool,
}

impl App {
    /// Shows it. first: at the first start, and not from the settings.
    pub fn tour(&mut self, first: bool) {
        self.bridge.show_sheet(Welcome { at: 0, first });
    }
}

impl Welcome {
    fn leave(&self, bridge: &mut Bridge, page: Option<&'static str>) {
        bridge.settings.turn(SEEN, true);
        let first = self.first;
        bridge.later(move |app| {
            if let Some(page) = page {
                app.go_to(page);
            }
            if first && app.bridge.settings.on("check-up-at-start", true) {
                app.pages.checkup.run(&mut app.bridge);
            }
        });
    }
}

fn parts(ui: &mut Ui, all: &[(String, String)]) {
    let look = worn(ui);
    for (title, text) in all {
        kit::title(ui, title);
        kit::dim(ui, text);
        ui.add_space(look.px(8.0));
    }
}

fn first(ui: &mut Ui, bridge: &mut Bridge) {
    if words::languages().len() > 1 {
        choices::language_choice(ui, bridge);
        ui.add_space(8.0);
    }
    parts(
        ui,
        &[
            (
                tr!("It looks first"),
                tr!("The check-up reads what your PC says about itself and changes nothing. Then you see which steps would help."),
            ),
            (
                tr!("You decide"),
                tr!(
                    "Before something is deleted or removed, you see what it is and are asked. Scheduled runs do what you chose beforehand. What can't be undone is marked, and never ticked for you."
                ),
            ),
            (tr!("It isn't a backup"), tr!("What is deleted is gone, there is no undo. Make a backup of what you can't lose before you start.")),
            (
                tr!("It stays on your PC"),
                tr!(
                    "Tux Crew collects nothing about you or your PC. It only goes online to look for updates, and for checks that you start yourself."
                ),
            ),
        ],
    );
}

fn screen(ui: &mut Ui, bridge: &mut Bridge) {
    let retro = look::retro(&bridge.settings);
    choices::retro_choice(ui, bridge);
    ui.add_space(8.0);
    if retro {
        kit::dim(ui, tr!("Color"));
        choices::colour_choice(ui, bridge);
        ui.add_space(8.0);
    }
    kit::dim(ui, tr!("Text size"));
    choices::size_choice(ui, bridge);
    ui.add_space(8.0);
    if retro {
        kit::dim(ui, tr!("Scan lines and dark corners of an old screen"));
        choices::effects_choice(ui, bridge);
        ui.add_space(8.0);
        choices::start_choices(ui, bridge);
    }
    kit::dim(ui, tr!("All of this is in Settings as well."));
}

fn places(ui: &mut Ui) {
    let look = worn(ui);
    let crew: Vec<(String, String)> = menu::SECTIONS.iter().map(|name| (rows::page_name(&look, name), menu::about(name))).collect();
    parts(ui, &crew);
    kit::text(ui, tr!("The box above the menu, or Ctrl+F, finds any setting, fix or check by its name."));
}

fn extras(ui: &mut Ui, bridge: &mut Bridge) -> Option<&'static str> {
    let look = worn(ui);
    choices::check_up_choice(ui, bridge);
    kit::dim(ui, tr!("Your package manager and firmware service go online then to look for updates."));
    choices::news_choice(ui, bridge);
    kit::dim(ui, tr!("For this app and the tools it works with. Nothing is installed before you say so."));
    ui.add_space(8.0);
    kit::text(ui, tr!("These are off until you turn them on:"));
    let mut go = None;
    for (page, words) in [
        ("SCHEDULE", tr!("Runs the steps you choose daily, weekly or monthly")),
        ("ALERTS", tr!("Warns you when a disk is nearly full or failing, or something is too hot")),
        ("NEVER TOUCH", tr!("Folders, apps and browsers that must never be deleted")),
    ] {
        ui.horizontal_top(|ui| {
            let name = page_name(page);
            let about = tr!("Close this and open the page {name}", name);
            if button(&name).least(look.px(140.0)).name(&about).show(ui).clicked() {
                go = Some(page);
            }
            ui.vertical(|ui| {
                ui.add_space(look.px(3.0));
                kit::dim(ui, words);
            });
        });
    }
    go
}

impl Sheet for Welcome {
    fn title(&self) -> String {
        let titles = [tr!("Welcome to Tux Crew"), tr!("How should the screen look?"), tr!("Where things are"), tr!("What you can turn on")];
        tr!("{titles} ({n} of {count})", titles = titles[self.at], n = self.at + 1, count = titles.len())
    }

    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) -> bool {
        let look = worn(ui);
        let all = ui.available_rect_before_wrap();
        let low = all.bottom() - look.line - look.px(18.0);
        let mut go = None;
        ui.scope_builder(UiBuilder::new().max_rect(Rect::from_min_max(all.min, pos2(all.right(), low))).id_salt(self.at), |ui| {
            kit::scroll(ui, "welcome", |ui| match self.at {
                0 => first(ui, bridge),
                1 => screen(ui, bridge),
                2 => places(ui),
                _ => go = extras(ui, bridge),
            });
        });
        if go.is_some() {
            self.leave(bridge, go);
            return true;
        }
        let end = Rect::from_min_max(pos2(all.left(), low + look.px(8.0)), all.max);
        let mut turn = 0;
        let mut skip = false;
        ui.scope_builder(UiBuilder::new().max_rect(end).id_salt("turn"), |ui| {
            kit::two_ends(
                ui,
                "turn",
                look.px(100.0),
                |ui| skip = button(&tr!("Skip")).show(ui).clicked(),
                |ui| {
                    let words = if self.at == 3 { tr!("Start") } else { tr!("Next") };
                    let next = button(&words).main().show(ui);
                    if ui.memory(|m| m.focused().is_none()) {
                        next.request_focus();
                    }
                    if next.clicked() {
                        turn = 1;
                    }
                    if ui.add_enabled_ui(self.at > 0, |ui| button(&tr!("Back")).show(ui)).inner.clicked() {
                        turn = -1;
                    }
                },
            );
        });
        self.at = self.at.saturating_add_signed(turn);
        if skip || self.at > 3 {
            self.at = self.at.min(3);
            self.leave(bridge, None);
            return true;
        }
        false
    }

    fn cancelled(&mut self, bridge: &mut Bridge) {
        if bridge.refusing {
            return; // the app ends. The next time, it is there again
        }
        self.leave(bridge, None);
    }
}
