// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! App permissions, a view of the page Security: what each Flatpak and Snap app may reach, with a switch for each permission.

use std::collections::HashSet;
use std::time::Instant;

use crew::pc::Pc;
use crew::permissions::{self, App, Level, Permission};
use crew::step::Mark;
use crew::{snapperms, tr, trn};
use egui::Ui;

use super::{Page, rescan, sections};
use crate::bridge::{Begun, Bridge};
use crate::kit::{self, button};
use crate::look::worn;
use crate::rows::fold_button;
use crate::tools::STALE;
use crate::{run, search};

/// snaps: there are some of these, too. weak: and this system can't hold them back in everything.
fn hint(snaps: bool, weak: bool) -> String {
    if snaps {
        let text = tr!(
            "What your Flatpak and Snap apps may reach. Take a tick away to forbid it, and tick it again to undo that. It counts from the app's next start. Snap apps need your password for that."
        );
        let less =
            tr!("This system doesn't have all that Snap needs for its sandboxes, so a Snap app can still reach some of what you take from it.");
        return if weak { text + " " + &less } else { text };
    }
    tr!(
        "What your Flatpak apps may reach. Take a tick away to forbid it, and tick it again to undo that. It counts from the app's next start, and needs no password."
    )
}

struct Seen {
    apps: Vec<App>,
    /// Snap is there, but it didn't answer.
    no_snap: bool,
    weak: bool,
}

fn all(pc: &Pc) -> Result<Seen, String> {
    let (mut apps, snaps) = (permissions::apps(pc)?, snapperms::apps(pc));
    let no_snap = snaps.is_none();
    let weak = snaps.as_ref().is_some_and(|all| !all.is_empty()) && snapperms::is_weak(pc);
    apps.extend(snaps.into_iter().flatten());
    Ok(Seen { apps, no_snap, weak })
}

/// One app: a line that opens its permissions.
struct Card {
    app: App,
    open: bool,
}
impl Card {
    /// The far-reaching ones that it has.
    fn wide(&self) -> impl Iterator<Item = &Permission> {
        self.app.permissions.iter().filter(|p| p.allowed && p.level == Level::High)
    }

    fn reach(&self) -> String {
        let wide: Vec<&str> = self.wide().map(|p| p.title.as_str()).collect();
        let other = self.app.permissions.iter().filter(|p| p.allowed).count() - wide.len();
        if let [only] = &self.app.permissions[..]
            && only.key == snapperms::UNKNOWN
        {
            return only.title.clone();
        }
        let text = match (wide.is_empty(), other) {
            (true, 0) => tr!("Nothing that is listed here"),
            (true, _) => trn!("{n} permission", "{n} permissions", other),
            (false, 0) => tr!("Reaches a lot: {names}", names = wide.join(", ")),
            (false, _) => tr!("Reaches a lot: {names}", names = wide.join(", ")) + &tr!(", and {other} more", other),
        };
        if self.app.mine { text + &tr!(". Changed by you") } else { text }
    }
}

/// A switch that was pressed.
#[derive(Clone)]
struct Pressed {
    /// Which card, and the key of the permission.
    card: usize,
    key: String,
    on: bool,
    /// It had the keyboard.
    chosen: bool,
}

#[derive(Default)]
pub struct Permissions {
    /// Instead of the hint.
    text: String,
    /// What the last change came to.
    note: String,
    cards: Vec<Card>,
    reading: bool,
    /// When it was read last.
    looked: Option<Instant>,
    begun: Begun,
    /// What is being changed now.
    now: Option<Pressed>,
    /// It gets the keyboard back.
    again: Option<Pressed>,
    /// Another page has asked for this app. It stands first, and is open.
    wanted: Option<String>,
    /// This system can't hold Snap apps back in everything.
    weak: bool,
}

fn page(app: &mut crate::app::App) -> &mut Permissions {
    &mut app.pages.permissions
}

impl Permissions {
    fn busy(&self) -> bool {
        self.reading || self.begun.is_busy()
    }

    /// Shows this app first. id: that of Flatpak, or the name of a Snap app.
    pub fn show_app(&mut self, id: &str) {
        self.wanted = Some(id.into());
        self.cards.clear(); // so that they are read when the page comes into view
    }

    pub fn has_read(&self) -> bool {
        !self.cards.is_empty()
    }

    fn read(&mut self, bridge: &mut Bridge) {
        if self.busy() {
            return;
        }
        self.reading = true;
        self.looked = Some(Instant::now());
        self.text = tr!("Looking…");
        bridge.aside(
            |work| all(&work.pc),
            |app, result| {
                page(app).show_all(result.and_then(|r| r));
            },
        );
    }

    fn show_all(&mut self, seen: Result<Seen, String>) {
        self.reading = false;
        self.note.clear();
        let before = std::mem::take(&mut self.cards);
        let mut open: HashSet<(&str, bool)> = before.iter().filter(|c| c.open).map(|c| (c.app.id.as_str(), c.app.user_install)).collect();
        let wanted = std::mem::take(&mut self.wanted);
        open.extend(wanted.as_deref().map(|id| [(id, true), (id, false)]).into_iter().flatten());
        match seen {
            Err(error) => self.text = tr!("The list couldn't be read: {error}", error),
            Ok(Seen { apps, no_snap, weak }) => {
                self.weak = weak;
                self.text = match () {
                    () if no_snap => tr!("Snap didn't answer, so its apps are missing here."),
                    () if apps.is_empty() => tr!("No Flatpak or Snap apps are installed."),
                    () => String::new(),
                };
                self.cards = apps.into_iter().map(|app| Card { open: open.contains(&(app.id.as_str(), app.user_install)), app }).collect();
                self.cards.sort_by_cached_key(|c| (Some(&c.app.id) != wanted.as_ref(), c.wide().next().is_none(), c.app.name.to_lowercase()));
            }
        }
    }

    /// Flatpak may have to be asked, so this happens away from the window. The same app can be installed twice, and the change counts for both.
    fn change(&mut self, bridge: &mut Bridge, pressed: Pressed) {
        let Some(card) = self.cards.get(pressed.card).filter(|_| !self.busy()) else { return };
        let app = card.app.clone();
        if snapperms::is_snap(&app) {
            let Some(p) = app.permissions.iter().find(|p| p.key == pressed.key) else { return };
            return run::run_one_fix(bridge, &snapperms::change(&app, p, pressed.on), |app| {
                app.pages.permissions.read(&mut app.bridge);
            });
        }
        let Some(title) = app.permissions.iter().find(|p| p.key == pressed.key).map(|p| p.title.clone()) else { return };
        let same: Vec<App> = self.cards.iter().filter(|c| c.app.id == app.id).map(|c| c.app.clone()).collect();
        let (name, on, key) = (app.name.clone(), pressed.on, pressed.key.clone());
        self.now = Some(pressed);
        self.begun.start(
            bridge,
            move |work| {
                let done = permissions::set_allowed(&work.pc, &app, &key, on);
                (done, same.iter().map(|a| permissions::again(&work.pc, a)).collect::<Result<Vec<App>, String>>())
            },
            move |app, result| {
                let page = &mut app.pages.permissions;
                page.begun.ended();
                if page.cards.is_empty() {
                    page.read(&mut app.bridge); // another page has asked for an app meanwhile
                }
                page.again = page.now.take().filter(|p| p.chosen);
                let (done, now) = match result {
                    Ok(both) => both,
                    Err(error) => {
                        page.note = tr!("That didn't work: {error}", error);
                        return;
                    }
                };
                page.note = match (done, &now) {
                    (Err(problem), _) => tr!("{name} wasn't changed. {problem}", name, problem),
                    (Ok(()), Err(error)) => tr!("{name} was changed, but it couldn't be read again: {error}. Press Rescan.", name, error),
                    (Ok(()), Ok(_)) if on => tr!("{name}: \"{title}\" is allowed again. Restart the app to make it count.", name, title),
                    (Ok(()), Ok(_)) => {
                        tr!("{name}: \"{title}\" is taken away. Restart the app to make it count.", name, title)
                            + &tr!(" If something in it stops working, tick it again.")
                    }
                };
                for new in now.unwrap_or_default() {
                    let mine = |c: &&mut Card| (c.app.id.as_str(), c.app.user_install) == (new.id.as_str(), new.user_install);
                    if let Some(card) = page.cards.iter_mut().find(mine) {
                        card.app = new;
                    }
                }
            },
        );
    }

    /// bridge_free: a step can be started, which changing a Snap app is.
    fn card(&mut self, ui: &mut Ui, n: usize, bridge_free: bool) -> Option<Pressed> {
        let look = worn(ui);
        let free = !self.busy() && (bridge_free || !snapperms::is_snap(&self.cards[n].app));
        let card = &mut self.cards[n];
        let name = card.app.name.clone();
        if search::wanted_in(ui, &name) {
            card.open = true;
        }
        let opened = card.open || search::hunting(ui);
        let wide = card.wide().next().is_some();
        let mut turn = false;
        ui.add_space(look.px(3.0));
        kit::two_ends(
            ui,
            "card",
            look.px(160.0),
            |ui| turn = fold_button(ui, &name, opened),
            |ui| {
                if wide {
                    kit::mark(ui, Some(Mark::Warn));
                }
            },
        );
        card.open ^= turn;
        let mut pressed = None;
        ui.horizontal_top(|ui| {
            ui.add_space(look.px(26.0));
            ui.vertical(|ui| {
                kit::dim(ui, card.reach()).on_hover_text(format!("{name}\n{}", card.app.id));
                if !opened {
                    return;
                }
                search::inside(ui, &name, |ui| {
                    for p in &card.app.permissions {
                        let is_it = |other: &Option<Pressed>| other.as_ref().is_some_and(|o| o.card == n && o.key == p.key);
                        let mut on = p.allowed != is_it(&self.now); // while it is being changed, what it will be
                        let tick = ui.push_id(&p.key, |ui| switch(ui, p, &mut on, free)).inner;
                        if free && is_it(&self.again) {
                            self.again = None;
                            tick.request_focus();
                        }
                        if tick.changed() {
                            pressed = Some(Pressed { card: n, key: p.key.clone(), on, chosen: tick.has_focus() });
                        }
                    }
                });
            });
        });
        ui.add_space(look.px(3.0));
        pressed
    }
}

fn switch(ui: &mut Ui, p: &Permission, on: &mut bool, free: bool) -> egui::Response {
    let look = worn(ui);
    let mut words = vec![p.about.clone()];
    match &p.locked {
        Some(why) => words.push(why.clone()),
        None if p.allowed == p.default => {}
        None if p.allowed => words.push(tr!("The app doesn't ask for this.")),
        None => words.push(tr!("The app asks for this, and it is taken away.")),
    }
    words.retain(|w| !w.is_empty());
    let words = words.join(" ");
    let tick = ui.add_enabled_ui(free && p.locked.is_none(), |ui| kit::tick(ui, on, &p.title)).inner;
    ui.ctx().accesskit_node_builder(tick.id, |node| node.set_description(words.as_str()));
    ui.horizontal_top(|ui| {
        ui.add_space(look.px(26.0));
        ui.vertical(|ui| kit::dim(ui, words));
    });
    ui.add_space(look.px(4.0));
    tick
}

impl Page for Permissions {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let (free, text, note) = (!self.busy(), self.text.clone(), self.note.clone());
        let (snaps, weak) = (self.cards.iter().any(|c| snapperms::is_snap(&c.app)), self.weak);
        let (mut read, mut pressed) = (false, None);
        let mut low = |ui: &mut Ui| drop(kit::text(ui, &note));
        sections(
            ui,
            "app permissions",
            |ui| {
                ui.horizontal_top(|ui| {
                    read = button(&rescan()).show_if(ui, free).clicked();
                    ui.vertical(|ui| {
                        ui.add_space(worn(ui).px(3.0));
                        kit::dim(ui, if text.is_empty() { hint(snaps, weak) } else { text });
                    });
                });
            },
            if note.is_empty() { None } else { Some(&mut low) },
            |ui| {
                for n in 0..self.cards.len() {
                    let id = (self.cards[n].app.id.clone(), self.cards[n].app.user_install);
                    pressed = ui.push_id(id, |ui| self.card(ui, n, bridge.free())).inner.or(pressed.take());
                }
                if self.cards.is_empty() {
                    return;
                }
                ui.add_space(worn(ui).px(10.0));
                kit::title(ui, tr!("Good to know"));
                for words in permissions::notes() {
                    kit::dim(ui, words);
                }
            },
        );
        if read {
            self.read(bridge);
        }
        if let Some(pressed) = pressed {
            self.change(bridge, pressed);
        }
    }

    fn opened(&mut self, bridge: &mut Bridge) {
        // an app can be installed or changed meanwhile
        if self.cards.is_empty() || self.looked.is_none_or(|at| at.elapsed() > STALE) {
            self.read(bridge);
        }
    }

    /// What is being written has to be whole.
    fn finish(&mut self, bridge: &mut Bridge) {
        self.begun.finish(bridge);
    }
}
