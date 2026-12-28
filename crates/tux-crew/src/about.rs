// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The license of the app and of everything that is inside it, to read.

use crew::tr;
use egui::{Rect, Ui, UiBuilder, pos2};

use crate::bridge::Bridge;
use crate::kit::{self, button};
use crate::look::worn;
use crate::sheet::Sheet;

pub fn short() -> String {
    tr!(
        "Copyright (C) 2026 JERD-ME. Tux Crew is free software: you may use, share and change it under the GNU General Public License, version 3 or any later version (GPL-3.0-or-later). It comes without any warranty."
    )
}

/// Title and text of everything there is to read, the app's own license first.
pub fn texts() -> Vec<(String, &'static str)> {
    let mut all = vec![
        ("Tux Crew (GPL-3.0-or-later)".into(), include_str!("../licenses/GPL-3.0.txt")),
        ("DejaVu fonts (Bitstream-Vera)".into(), include_str!("../fonts/DejaVu.txt")),
        ("musl, in the admin helper (MIT)".into(), include_str!("../licenses/musl.txt")),
        ("Zig, small parts of its library (MIT)".into(), include_str!("../licenses/zig.txt")),
        ("LLVM libunwind (Apache-2.0 WITH LLVM-exception)".into(), include_str!("../licenses/llvm.txt")),
    ];
    // made by `cargo xtask build`, empty without it
    let libraries: &str = include_str!(concat!(env!("OUT_DIR"), "/licenses.txt"));
    all.extend(libraries.split('\x1e').filter_map(|one| one.split_once('\x1f')).map(|(title, text)| (title.to_string(), text)));
    all
}

pub struct Licenses {
    at: usize,
}
impl Licenses {
    pub fn new() -> Licenses {
        Licenses { at: 0 }
    }
}
impl Default for Licenses {
    fn default() -> Self {
        Licenses::new()
    }
}

impl Sheet for Licenses {
    fn title(&self) -> String {
        tr!("Licenses")
    }

    fn show(&mut self, ui: &mut Ui, _bridge: &mut Bridge) -> bool {
        let look = worn(ui);
        let texts = texts();
        let all = ui.available_rect_before_wrap();
        let low = all.bottom() - look.line - look.px(16.0);
        // beside each other, or below each other in a narrow window
        let beside = all.width() > look.px(560.0);
        let (list, text) = if beside {
            let x = all.left() + look.px(230.0);
            (Rect::from_min_max(all.min, pos2(x, low)), Rect::from_min_max(pos2(x + 8.0, all.top()), pos2(all.right(), low)))
        } else {
            let y = all.top() + all.height() * 0.3;
            (Rect::from_min_max(all.min, pos2(all.right(), y)), Rect::from_min_max(pos2(all.left(), y + 8.0), pos2(all.right(), low)))
        };
        ui.scope_builder(UiBuilder::new().max_rect(list), |ui| {
            kit::framed(ui, 1.0, |ui| {
                kit::scroll(ui, "titles", |ui| {
                    for (n, (title, _)) in texts.iter().enumerate() {
                        if kit::row(ui, n == self.at, title, 0.0).clicked() {
                            self.at = n;
                        }
                    }
                });
            });
        });
        ui.scope_builder(UiBuilder::new().max_rect(text), |ui| {
            let (title, text) = &texts[self.at.min(texts.len() - 1)];
            kit::printed(ui, title, text, 10_000);
        });
        let end = Rect::from_min_max(pos2(all.left(), low + look.px(8.0)), all.max);
        ui.scope_builder(UiBuilder::new().max_rect(end), |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| button(&tr!("Close")).show(ui).clicked()).inner
        })
        .inner
    }
}
