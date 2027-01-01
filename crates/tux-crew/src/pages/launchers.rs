// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The games of Lutris, Heroic and Bottles on the page Gaming: what each one starts with, and changing that for the ticked ones.

use std::collections::BTreeSet;
use std::path::PathBuf;

use crew::gametools::User;
use crew::launchers::change::{self, Plan, told};
use crew::launchers::{self, Game, Part, Place, Shelf};
use crew::text::human;
use crew::{tr, trn};
use egui::Ui;

use super::nothing_fits;
use crate::appicons::AppIcons;
use crate::bridge::Bridge;
use crate::kit::{self, button};
use crate::look::worn;
use crate::run;
use crate::tools::{Field, Form};

/// Points that the picture of a game is wide.
const ICON: f32 = 24.0;

#[derive(Default)]
pub struct Others {
    pub places: Vec<Place>,
    /// The folder of the one whose games are shown.
    chosen: Option<PathBuf>,
    shelf: Option<Shelf>,
    /// Why there is none.
    error: String,
    /// The last change the other way round.
    last: Option<Plan>,
    looking: bool,
    once_more: bool,
    ticked: BTreeSet<String>,
    form: Option<Form>,
    fresh: bool,
    text: String,
    icons: AppIcons,
}

/// What was read in the background.
#[derive(Default)]
struct Found {
    places: Vec<Place>,
    shelf: Option<Result<Shelf, String>>,
    last: Option<Plan>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Tick(bool),
    Fill,
    Tricks,
    Undo,
}

fn title(part: Part) -> String {
    match part {
        Part::Tool => tr!("Version of Wine or Proton"),
        Part::Options => tr!("Options of the game"),
        Part::Variables => tr!("Variables"),
        Part::Front => tr!("Program in front of it"),
        Part::MangoHud => tr!("MangoHud, numbers over the game"),
        Part::GameMode => tr!("GameMode, more speed while it runs"),
    }
}

/// What the game starts with, in a few sentences.
fn about(shelf: &Shelf, game: &Game) -> String {
    let own = |part: Part| shelf.counts(game, part);
    let mut all = vec![];
    if !game.of.is_empty() {
        all.push(format!("{}.", game.of));
    }
    if game.size > 0 {
        all.push(format!("{}.", human(game.size)));
    }
    if game.unread.is_some() {
        all.push(tr!("A file with its settings can't be read, so what it starts with isn't known."));
        return all.join(" ");
    }
    if let Some(setting) = game.parts.get(&Part::Tool) {
        all.push(tr!("Runs with {tool}.", tool = told(shelf, Part::Tool, setting.own.as_ref(), setting.usual.as_ref())));
    }
    for part in [Part::Options, Part::Variables, Part::Front] {
        let words = shelf.words(part, own(part).as_ref());
        if !words.is_empty() {
            let words = crew::steam::change::exact(&words);
            let own = game.parts.get(&part).is_some_and(|setting| setting.own.is_some());
            let words = if own { words } else { tr!("{value} (as for all games)", value = words) };
            all.push(format!("{}: {words}.", title(part)));
        }
    }
    for (part, name) in [(Part::MangoHud, "MangoHud"), (Part::GameMode, "GameMode")] {
        if shelf.words(part, own(part).as_ref()) == "on" {
            all.push(tr!("With {name}.", name));
        }
    }
    all.join(" ")
}

fn form(shelf: &Shelf, games: &[&Game]) -> Form {
    let parts: Vec<Part> = Part::ALL.into_iter().filter(|part| games.iter().any(|game| game.parts.contains_key(part))).collect();
    let mut fields = vec![Field::choice("part", tr!("What to change"), parts.iter().map(|part| (title(*part), part.word().into())).collect())];
    let program = shelf.place.program();
    let usual = if shelf.place.user == User::Bottles { None } else { Some(tr!("As in the settings of {program} for all games", program)) };
    for part in parts {
        let own: Vec<String> = games.iter().filter_map(|game| game.parts.get(&part)).map(|one| shelf.words(part, one.own.as_ref())).collect();
        let now = own.first().filter(|first| own.iter().all(|one| one == *first)).cloned().unwrap_or_default();
        let nothing = usual.iter().map(|words| (words.clone(), String::new()));
        let field = match part {
            Part::Tool => {
                let names = nothing.chain(shelf.tools.iter().map(|tool| (tool.name.clone(), tool.name.clone())));
                Field::choice(part.word(), title(part), names.collect()).value(&now)
            }
            Part::MangoHud | Part::GameMode => {
                let names = [(tr!("on"), "on".into()), (tr!("off"), "off".into())];
                Field::choice(part.word(), title(part), names.into_iter().chain(nothing).collect()).value(if now == "on" { "off" } else { "on" })
            }
            Part::Options if shelf.place.user == User::Bottles => {
                Field::text(part.word(), title(part)).hint("mangohud %command% -windowed").value(&now).long()
            }
            Part::Options => Field::text(part.word(), title(part)).hint("-windowed").value(&now).long(),
            Part::Variables => Field::text(part.word(), title(part)).hint("PROTON_LOG=1 DXVK_HUD=fps").value(&now).long(),
            Part::Front => Field::text(part.word(), title(part)).hint("gamescope -f --").value(&now).long(),
        };
        fields.push(field.only_if("part", part.word()));
    }
    let empty = match shelf.place.user {
        User::Bottles => tr!("With %command% in the options, variables and helpers can stand before it, as in Steam."),
        user => {
            let words = tr!("An empty line takes the game's own setting away. If {program} has one for all games, that one counts then.", program);
            let more = if user == User::Lutris { tr!("The variables for all games count beside its own ones.") } else { String::new() };
            format!("{words} {more}").trim().to_string()
        }
    };
    Form::new(tr!("Settings of the ticked games"), tr!("Go on…"), fields).note(empty)
}

impl Others {
    /// Is one of them shown, and not Steam? steam: there is one.
    pub fn at(&self, steam: bool) -> Option<usize> {
        match &self.chosen {
            Some(folder) => self.places.iter().position(|place| place.config == *folder),
            None => (!steam && !self.places.is_empty()).then_some(0),
        }
    }

    pub fn place(&self, steam: bool) -> Option<&Place> {
        self.places.get(self.at(steam)?)
    }

    /// None: Steam.
    pub fn choose(&mut self, bridge: &mut Bridge, at: Option<usize>) {
        self.chosen = Some(at.and_then(|at| self.places.get(at)).map(|place| place.config.clone()).unwrap_or_default());
        (self.shelf, self.last, self.form) = (None, None, None);
        self.error.clear();
        self.text.clear();
        self.ticked.clear();
        self.look(bridge);
    }

    pub fn looking(&self) -> bool {
        self.looking
    }

    pub fn look(&mut self, bridge: &mut Bridge) {
        if self.looking {
            self.once_more = true;
            return;
        }
        self.looking = true;
        let chosen = self.chosen.clone();
        bridge.aside(
            move |work| {
                let places = launchers::places(&work.pc);
                let place = match &chosen {
                    Some(folder) => places.iter().find(|place| place.config == *folder),
                    None => places.first(),
                };
                let shelf = place.map(|place| launchers::look(&work.pc, place));
                Found { last: place.and_then(|place| change::last(&work.pc, place)), shelf, places }
            },
            |app, found| app.pages.gaming.others.found(&mut app.bridge, found),
        );
    }

    fn found(&mut self, bridge: &mut Bridge, found: Result<Found, String>) {
        self.looking = false;
        if std::mem::take(&mut self.once_more) {
            return self.look(bridge);
        }
        let error = |error: String| tr!("The list couldn't be read: {error}", error);
        self.error.clear();
        let Found { places, shelf, last } = found.unwrap_or_else(|why| {
            self.error = error(why);
            Found::default()
        });
        (self.places, self.last) = (places, last);
        self.shelf = shelf.and_then(|shelf| shelf.map_err(|why| self.error = why).ok());
        let there = |key: &String| self.shelf.iter().flat_map(|shelf| &shelf.games).any(|game| game.key == *key);
        self.ticked.retain(there);
    }

    fn picked<'a>(&self, shelf: &'a Shelf) -> Vec<&'a Game> {
        shelf.games.iter().filter(|game| self.ticked.contains(&game.key)).collect()
    }

    fn fitting<'a>(shelf: &'a Shelf, typed: &str) -> Vec<&'a Game> {
        let typed = typed.to_lowercase();
        let fits = |game: &&Game| {
            let name = format!("{} {}", game.name, game.of).to_lowercase();
            typed.split_whitespace().all(|word| name.contains(word))
        };
        shelf.games.iter().filter(fits).collect()
    }

    pub fn has_games(&self) -> bool {
        self.shelf.as_ref().is_some_and(|shelf| !shelf.games.is_empty())
    }

    // ---------- drawing ----------

    pub fn status(&self) -> String {
        match &self.shelf {
            _ if !self.error.is_empty() => self.error.clone(),
            None => tr!("Looking…"),
            Some(shelf) if shelf.games.is_empty() => match shelf.place.user {
                User::Bottles => tr!("No programs were found. Add them to a bottle in Bottles first."),
                _ => tr!("No installed games were found."),
            },
            Some(shelf) => trn!("{n} installed game", "{n} installed games", shelf.games.len()),
        }
    }

    /// The form with what to change, and what came out of it. Some(true): it was filled in.
    pub fn form(&mut self, ui: &mut Ui, free: bool) -> Option<bool> {
        if !self.text.is_empty() {
            kit::text(ui, &self.text);
        }
        let fresh = std::mem::take(&mut self.fresh);
        let form = self.form.as_mut()?;
        ui.add_space(worn(ui).px(4.0));
        form.show(ui, free, fresh)
    }

    pub fn low(&self, ui: &mut Ui, free: bool, typed: &str) -> Option<Act> {
        let shelf = self.shelf.as_ref()?;
        let fitting = Others::fitting(shelf, typed);
        let hidden = self.ticked.iter().filter(|key| fitting.iter().all(|game| game.key != **key)).count();
        let mut words = if self.ticked.is_empty() {
            tr!("Tick the games that you want to change.")
        } else {
            trn!("{n} game ticked", "{n} games ticked", self.ticked.len())
        };
        if hidden > 0 {
            words += &format!(", {}", trn!("{n} of them isn't in the list right now", "{n} of them aren't in the list right now", hidden));
        }
        kit::dim(ui, words);
        let picked = self.picked(shelf);
        let (any, all) = (!picked.is_empty(), fitting.iter().all(|game| self.ticked.contains(&game.key)));
        let act = std::cell::Cell::new(None);
        let press = |ui: &mut Ui, one: kit::Button, can: bool, what: Act| {
            if one.show_if(ui, can).clicked() {
                act.set(Some(what));
            }
        };
        kit::two_ends(
            ui,
            "low",
            worn(ui).px(200.0),
            |ui| {
                kit::flow(ui, |ui| {
                    press(ui, button(&tr!("Tick all")), !all, Act::Tick(true));
                    press(ui, button(&tr!("Untick all")), any, Act::Tick(false));
                });
            },
            |ui| {
                press(ui, button(&tr!("Settings of the games…")).main(), any && free, Act::Fill);
                press(ui, button("Winetricks…"), free && matches!(picked[..], [game] if game.windows.is_some()), Act::Tricks);
                if self.last.is_some() {
                    press(ui, button(&tr!("Undo the last change…")), free, Act::Undo);
                }
            },
        );
        act.get()
    }

    pub fn list(&mut self, ui: &mut Ui, bridge: &mut Bridge, typed: &str) {
        let look = worn(ui);
        let Some(shelf) = &self.shelf else { return };
        let names = shelf.games.iter().map(|game| game.icon.as_str());
        self.icons.read(ui.ctx(), bridge, look.px(ICON), names, |app| &mut app.pages.gaming.others.icons);
        let games = Others::fitting(shelf, typed);
        if games.is_empty() && !shelf.games.is_empty() {
            kit::dim(ui, nothing_fits());
        }
        let picture = look.px(ICON);
        for game in games {
            ui.push_id(&game.key, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let mut on = self.ticked.contains(&game.key);
                let (response, place) = kit::tick_with(ui, &mut on, &game.name, picture);
                self.icons.draw(ui, &game.icon, place, look.shades.fg);
                let left = place.left() - response.rect.left();
                if on {
                    self.ticked.insert(game.key.clone());
                } else {
                    self.ticked.remove(&game.key);
                }
                ui.horizontal_top(|ui| {
                    ui.add_space(left + picture + look.px(10.0));
                    ui.vertical(|ui| kit::dim(ui, about(shelf, game)));
                });
            });
            ui.add_space(look.px(8.0));
        }
    }

    // ---------- doing ----------

    fn start(bridge: &mut Bridge, plan: Plan) {
        run::run_one_fix(bridge, &plan.fix(), |app| app.pages.gaming.others.look(&mut app.bridge));
    }

    pub fn act(&mut self, bridge: &mut Bridge, act: Act, typed: &str) {
        let Some(shelf) = &self.shelf else { return };
        match act {
            Act::Tick(true) => {
                let all: Vec<String> = Others::fitting(shelf, typed).iter().map(|game| game.key.clone()).collect();
                self.ticked.extend(all);
            }
            Act::Tick(false) => self.ticked.clear(),
            Act::Fill => (self.form, self.fresh) = (Some(form(shelf, &self.picked(shelf))), true),
            Act::Tricks => {
                if let Some(folder) = self.picked(shelf).first().and_then(|game| game.windows.clone()) {
                    bridge.later(move |app| {
                        app.go_to("WINETRICKS");
                        app.pages.tricks.take(&mut app.bridge, &folder);
                    });
                }
            }
            Act::Undo => {
                if let Some(plan) = self.last.clone() {
                    self.form = None;
                    Others::start(bridge, plan);
                }
            }
        }
    }

    /// done: the form was filled in. Otherwise, it isn't wanted any more.
    pub fn filled(&mut self, bridge: &mut Bridge, done: bool) {
        if !done {
            self.form = None;
            return;
        }
        let (Some(shelf), Some(form)) = (&self.shelf, &mut self.form) else { return };
        let games: Vec<&Game> = shelf.games.iter().filter(|game| self.ticked.contains(&game.key)).collect();
        let Some(part) = Part::of(form.value("part")) else { return };
        if games.is_empty() {
            return form.wrong(tr!("Tick the games that you want to change."));
        }
        match Plan::new(shelf, &games, part, form.value(part.word())) {
            Ok(plan) => {
                form.wrong("");
                Others::start(bridge, plan);
            }
            Err(why) => form.wrong(why),
        }
    }
}
