// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Leftover game data, a view of the page Gaming: what games of Steam have left that aren't installed any more. Nothing is ticked, and where there
//! are saves in it, that is said before anything else.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::PathBuf;

use crew::cleanup;
use crew::history::Kind;
use crew::steam::left::{self, Found, Unsure};
use crew::text::human;
use crew::{tr, trn};
use egui::Ui;

use super::checkup::end_line;
use super::{Page, rescan, sections, starter};
use crate::app::App;
use crate::bridge::{Bridge, How, Work};
use crate::kit::{self, button};
use crate::look::worn;
use crate::prompt::Ask;
use crate::rows::{Group, PERMANENT};
use crate::run::Panel;

pub struct OldGames {
    panel: Panel,
    about: String,
    /// So many have saves that no copy has.
    unsaved: usize,
    /// Why nobody knows which have one, if so.
    away: Option<String>,
    /// A library that was there before. Only the user knows whether it comes back.
    gone: Option<PathBuf>,
    looked: bool,
}

fn panel(app: &mut App) -> &mut Panel {
    &mut app.pages.oldgames.panel
}

impl Default for OldGames {
    fn default() -> Self {
        let after = |app: &mut App| {
            app.pages.oldgames.about = tr!("What is marked DONE was deleted. Rescan to see what is there now. That only looks.");
        };
        let about = tr!(
            "Finds what games of Steam have left after you uninstalled them: the folder that Proton made for each, and the shader cache. Connect every drive and memory card with games first: Steam forgets the ones that aren't there. Looking changes nothing."
        );
        OldGames { panel: Panel::new(Kind::Tool, after), about, unsaved: 0, away: None, gone: None, looked: false }
    }
}

impl OldGames {
    fn look(&mut self, bridge: &mut Bridge) {
        if bridge.job.is_some() {
            return;
        }
        self.about = tr!("Looking…");
        let work = |work: &Work| (left::look(&work.pc, &|| work.stopped()), work.stopped());
        bridge.start(How::doing(tr!("Looking")).stoppable(), work, |app, result| {
            let page = &mut app.pages.oldgames;
            match result {
                Ok((_, true)) => page.about = tr!("Stopped. Nothing was changed."),
                Ok((Ok(found), _)) => page.found(found),
                Ok((Err(why), _)) => page.failed(&why),
                Err(error) => page.failed(&error.into()),
            }
        });
    }

    /// When it isn't certain what is installed, nothing is offered.
    fn failed(&mut self, not: &Unsure) {
        self.about = tr!("Nothing is listed, because it isn't certain which games are installed: {error}.", error = not.why);
        (self.unsaved, self.away, self.gone) = (0, None, not.gone.clone());
        self.panel.renew();
        self.panel.list.fill(vec![], vec![], &BTreeSet::new());
    }

    fn found(&mut self, found: Found) {
        self.panel.renew();
        let groups = vec![
            Group::new(cleanup::Group::default().word(), tr!("Shader caches"), tr!("Steam makes these again when it needs them.")),
            Group::new(
                PERMANENT,
                tr!("Folders of Proton: they can hold the only copy of your saves"),
                tr!("Each is a small Windows for one game, with its saves and settings in it. Once deleted, nothing brings them back."),
            ),
        ];
        self.about = if found.fixes.is_empty() {
            tr!("Nothing was found.")
        } else {
            tr!(
                "Found {size}. Nothing is ticked: choose what you want to delete. You see the full list and confirm it first.",
                size = human(found.size)
            )
        };
        if found.kept > 0 {
            let kept = trn!(
                "{n} isn't listed, because it is on your never-touch list or something is mounted in it.",
                "{n} aren't listed, because they are on your never-touch list or something is mounted in them.",
                found.kept
            );
            self.about += &format!(" {kept}");
        }
        (self.unsaved, self.away, self.gone) = (found.unsaved.len(), found.away, None);
        self.panel.list.fill(found.fixes, groups, &BTreeSet::new());
        self.looked = true;
    }
}

/// Asks whether this library doesn't come back, and looks again.
fn forget(app: &mut App, library: PathBuf) {
    let path = cleanup::shown(&app.bridge.pc, &library);
    let words = tr!(
        "Then the games in {path} count as uninstalled, and their folders with saves on this PC are listed here. Answer no if the drive or card can come back.",
        path
    );
    let ask = Ask::new(tr!("Is this library gone for good?")).title(tr!("A LIBRARY THAT ISN'T THERE")).part(words);
    app.bridge.ask(ask, move |app, yes| {
        if !yes {
            return;
        }
        match left::forget(&app.bridge.pc, &library) {
            Ok(()) => app.pages.oldgames.look(&mut app.bridge),
            Err(why) => app.bridge.tell(why),
        }
    });
}

impl Page for OldGames {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let (words, about, looked) = (if self.looked { rescan() } else { tr!("Look for leftover data") }, self.about.clone(), self.looked);
        let (mut start, unsaved, away, gone) = (false, self.unsaved, self.away.clone(), self.gone.clone());
        let this = RefCell::new((&mut *self, &mut *bridge));
        sections(
            ui,
            "leftover game data",
            |ui| {
                start = starter(ui, this.borrow().1, &words, &about);
                if let Some(library) = gone {
                    ui.add_space(worn(ui).px(6.0));
                    if button(&tr!("It is gone for good…")).show(ui).clicked() {
                        this.borrow_mut().1.later(move |app| forget(app, library));
                    }
                }
                if let Some(why) = away {
                    ui.add_space(worn(ui).px(6.0));
                    kit::text(ui, tr!("Which saves have a copy isn't known: {why}", why));
                }
                if unsaved > 0 {
                    ui.add_space(worn(ui).px(6.0));
                    let words = trn!(
                        "{n} game has saves or settings here that have no copy. Copy them first if you may want to play it again.",
                        "{n} games have saves or settings here that have no copy. Copy them first if you may want to play them again.",
                        unsaved
                    );
                    kit::text(ui, words);
                    ui.add_space(worn(ui).px(4.0));
                    if button(&tr!("Back up game saves…")).show(ui).clicked() {
                        this.borrow_mut().1.later(|app| app.go_to("GAME SAVES"));
                    }
                }
            },
            Some(&mut |ui| {
                let (page, bridge) = &mut *this.borrow_mut();
                let listed = looked && !page.panel.list.rows.is_empty();
                end_line(ui, bridge, &mut page.panel, panel, &tr!("Delete…"), listed, false);
            }),
            |ui| {
                let (page, bridge) = &mut *this.borrow_mut();
                let free = bridge.free();
                page.panel.list.show(ui, free);
            },
        );
        if start {
            self.look(bridge);
        }
    }
}
