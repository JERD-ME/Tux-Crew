// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Pages that take the place of the one from the menu until they are closed, so that nothing needs a second window.

use egui::{Key, Modifiers, Ui};

use crate::app::App;
use crate::bridge::Bridge;
use crate::kit;

pub trait Sheet {
    fn title(&self) -> String;
    /// Draws it. True when it wants to close, and has done all it had to do.
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) -> bool;
    /// It was closed without a choice.
    fn cancelled(&mut self, _bridge: &mut Bridge) {}
}

/// The last one is shown.
#[derive(Default)]
pub struct Sheets(Vec<Box<dyn Sheet>>);

impl Sheets {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Draws the one on top, if there is one.
    pub fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) -> bool {
        let Some(sheet) = self.0.last_mut() else { return false };
        let title = sheet.title();
        if !title.is_empty() {
            kit::title(ui, title);
            ui.add_space(6.0);
        }
        let closed = sheet.show(ui, bridge);
        let away = !closed && ui.is_enabled() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        if away {
            sheet.cancelled(bridge);
        }
        if closed || away {
            self.0.pop();
            ui.ctx().request_repaint();
        }
        true
    }

    pub fn close_all(&mut self, bridge: &mut Bridge) {
        while let Some(mut sheet) = self.0.pop() {
            sheet.cancelled(bridge);
        }
    }
}

impl Bridge {
    pub fn show_sheet(&mut self, sheet: impl Sheet + 'static) {
        self.later(move |app: &mut App| app.sheets.0.push(Box::new(sheet)));
    }
}
