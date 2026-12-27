// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The help report: one text about this PC for a forum or an issue. It is shown whole and can be changed before it goes anywhere, and only you send it.

use std::path::PathBuf;

use crew::helpreport::{self, Part};
use crew::text::reason;
use crew::{files, tr};
use egui::Ui;

use super::{Page, sections};
use crate::bridge::{Bridge, How, Work};
use crate::kit::{self, button};
use crate::look::worn;
use crate::picker::Wanted;
use crate::prompt::Ask;

pub struct HelpReport {
    problem: String,
    parts: [bool; Part::ALL.len()],
    /// As it was written, and what was changed by hand.
    pub text: String,
    /// As it was written, before the user changed it.
    written: String,
    said: String,
    /// It is being written right now, and what is in the field goes.
    making: bool,
}

impl Default for HelpReport {
    fn default() -> Self {
        Self::new()
    }
}

impl HelpReport {
    pub fn new() -> HelpReport {
        HelpReport {
            problem: String::new(),
            parts: [true; Part::ALL.len()],
            text: String::new(),
            written: String::new(),
            said: String::new(),
            making: false,
        }
    }

    fn make(&mut self, bridge: &mut Bridge) {
        if bridge.job.is_some() {
            return;
        }
        self.making = true;
        let parts: Vec<Part> = Part::ALL.into_iter().zip(self.parts).filter(|(_, on)| *on).map(|(part, _)| part).collect();
        let (problem, screens) = (self.problem.clone(), (bridge.screens)());
        self.said.clear();
        let how = How::doing(tr!("Starting")).steps(parts.len());
        let work = move |work: &Work| {
            let mut first = true;
            helpreport::write(&work.pc, &work.system, &screens, &problem, &parts, &mut |part| {
                if !std::mem::take(&mut first) {
                    work.step();
                }
                work.doing(tr!("Reading: {name}", name = part));
            })
        };
        bridge.start(how, work, |app, result| {
            let page = &mut app.pages.helpreport;
            page.making = false;
            match result {
                Ok(text) => (page.text, page.written) = (text.clone(), text),
                Err(error) => page.said = tr!("The report couldn't be written: {error}", error),
            }
        });
    }

    fn save(&mut self, bridge: &mut Bridge) {
        let start = bridge.pc.log_dir().with_file_name("tux-crew-help-report.txt");
        bridge.pick(&tr!("Save the help report"), Wanted::Save, &start, |app, path: PathBuf| {
            let text = app.pages.helpreport.text.clone();
            app.bridge.aside(
                move |_| files::write_whole(&path, text).map(|()| path).map_err(|e| reason(&e)),
                |app, result| {
                    app.pages.helpreport.said = match result.and_then(|r| r) {
                        Ok(path) => tr!("Saved as {path}", path),
                        Err(e) => tr!("It couldn't be saved: {e}", e),
                    };
                },
            );
        });
    }
}

impl Page for HelpReport {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let free = bridge.free();
        let (mut make, mut copy, mut save) = (false, false, false);
        let mut text = std::mem::take(&mut self.text);
        let (written, making) = (!self.written.is_empty(), self.making); // emptied by hand, the field stays
        sections(
            ui,
            "help report",
            |ui| {
                kit::text(ui, tr!("What others need to know about this PC to help you, in one text for a forum or an issue on GitHub."));
                kit::dim(
                    ui,
                    tr!(
                        "Your name, the name of the PC, addresses, serial numbers and the names of your files are taken out. No program finds everything, so read it before you share it: you can change the text here. It is sent nowhere."
                    ),
                );
                kit::pad(
                    ui,
                    &tr!("The problem"),
                    &mut self.problem,
                    &tr!("What is wrong, since when, and what did you do before? (you can leave this empty)"),
                    3,
                );
                kit::flow(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = worn(ui).px(18.0);
                    for (part, on) in Part::ALL.into_iter().zip(&mut self.parts) {
                        kit::tick(ui, on, &part.title());
                    }
                });
                kit::flow(ui, |ui| {
                    let words = if written { tr!("Write it again") } else { tr!("Write the report") };
                    let any = self.parts.iter().any(|on| *on);
                    make = button(&words).main().show_if(ui, free && any).clicked();
                    if written {
                        copy = button(&tr!("Copy")).show(ui).clicked();
                        save = button(&tr!("Save as a file…")).show(ui).clicked();
                    }
                    if !self.said.is_empty() {
                        kit::dim(ui, &self.said);
                    }
                });
            },
            None,
            |ui| {
                if written {
                    let look = worn(ui);
                    let line = ui.fonts_mut(|f| f.row_height(&look.fixed()));
                    let rows = text.lines().count().max(((ui.available_height() / line) as usize).saturating_sub(1));
                    ui.add_enabled_ui(!making, |ui| kit::pad(ui, &tr!("The report"), &mut text, "", rows));
                }
            },
        );
        self.text = text;
        if copy {
            ui.ctx().copy_text(self.text.clone());
            self.said = tr!("Copied. Paste it where you ask for help.");
        }
        if make && self.text != self.written {
            let ask = Ask::new(tr!("Write the report again?")).warn(tr!("What you have changed in the text is lost then."));
            bridge.ask(ask, |app, yes| {
                if yes {
                    app.pages.helpreport.make(&mut app.bridge);
                }
            });
        } else if make {
            self.make(bridge);
        }
        if save {
            self.save(bridge);
        }
    }
}
