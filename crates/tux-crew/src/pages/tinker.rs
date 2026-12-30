// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view SteamTinkerLaunch of the page Gaming: all of its settings for a game or for itself, whether a game starts with it, and its windows.
//! Nothing is written before "Save…" and a question that shows it.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crew::steam::tinker::{self, Desk, Entry, NAME, PROGRAM, Sort, State, Whose, Window};
use crew::system::Pm;
use crew::{codecs, tr, trn};
use egui::{Id, Ui};

use super::{Page, nothing_fits, rescan, sections};
use crate::app::App;
use crate::bridge::Bridge;
use crate::kit::{self, button};
use crate::look::worn;
use crate::run;
use crate::tools::install_hint;

/// Which of its settings are in the list.
#[derive(Clone, Copy, Default, PartialEq)]
enum Show {
    #[default]
    Often,
    Different,
    All,
}

const SHOWS: [Show; 3] = [Show::Often, Show::Different, Show::All];

#[derive(Default)]
pub struct Tinker {
    desk: Option<Desk>,
    /// Which Steam, if somebody has chosen, and which of its accounts.
    place: Option<PathBuf>,
    account: Option<u32>,
    whose: Whose,
    settings: Vec<Entry>,
    /// What isn't saved yet, by the name of the setting.
    new: BTreeMap<String, String>,
    /// The same for all games that it has settings for.
    all: bool,
    show: Show,
    filter: String,
    /// This game should be chosen: its number and its name.
    wanted: Option<(u32, String)>,
    looked: bool,
    looking: bool,
    once_more: bool,
    error: String,
    text: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Look,
    Place(usize),
    Whose(Whose),
    Show(Show),
    Get,
    Helpers,
    Yad,
    Prepare,
    Register,
    With(bool),
    Open(Window),
    Folder,
    Forget,
    Save,
}

impl Tinker {
    /// Another page wants to see the settings for this game.
    pub fn show_game(&mut self, number: u32, name: &str, home: PathBuf, account: Option<u32>) {
        if self.desk.as_ref().is_some_and(|desk| desk.shelf.place.home != home) {
            self.leave();
        }
        self.wanted = Some((number, name.into()));
        (self.place, self.account) = (Some(home), account);
        self.text.clear();
    }

    /// Forgets the settings that are shown, for those of another Steam.
    fn leave(&mut self) {
        self.settings.clear();
        self.new.clear();
        self.all = false;
    }

    pub fn look(&mut self, bridge: &mut Bridge) {
        if self.looking {
            self.once_more = true;
            return;
        }
        self.looking = true;
        let (place, account) = (self.place.clone(), self.account);
        bridge.aside(move |work| tinker::look(&work.pc, place.as_deref(), account), |app, found| app.pages.tinker.found(&mut app.bridge, found));
    }

    fn found(&mut self, bridge: &mut Bridge, found: Result<Option<Desk>, String>) {
        (self.looking, self.looked) = (false, true);
        if std::mem::take(&mut self.once_more) {
            return self.look(bridge);
        }
        self.error.clear();
        self.desk = found.unwrap_or_else(|error| {
            self.error = tr!("The list couldn't be read: {error}", error);
            None
        });
        let Some(desk) = &self.desk else { return };
        let games = &desk.shelf.games;
        let first = || games.iter().find(|game| tinker::uses(game)).or(games.first()).map_or(Whose::Program, |game| Whose::Game(game.number));
        let there = |whose: Whose| whose == Whose::Program || desk.game(whose).is_some();
        let wanted = self.wanted.take();
        if let Some((_, name)) = wanted.as_ref().filter(|(number, _)| !there(Whose::Game(*number))) {
            self.text = tr!("{name} isn't among the games of this Steam any more.", name);
        }
        let next = match wanted.map(|(number, _)| Whose::Game(number)) {
            Some(whose) if there(whose) => whose,
            _ if self.settings.is_empty() || !there(self.whose) => first(),
            _ => self.whose,
        };
        self.turn_to(next);
    }

    /// Shows the settings of this one. What was changed for another one and not saved is gone.
    fn turn_to(&mut self, whose: Whose) {
        if whose != self.whose {
            self.new.clear();
            self.all = false;
        }
        self.whose = whose;
        self.settings = self.desk.as_ref().map(|desk| desk.settings(whose)).unwrap_or_default();
        self.new.retain(|name, value| self.settings.iter().any(|one| one.name == *name && one.value != *value));
    }

    /// It is here with all that it needs, and has made its settings.
    fn ready(&self) -> Option<&Desk> {
        self.desk.as_ref().filter(|desk| desk.usable())
    }

    fn listed(&self) -> Vec<&Entry> {
        let typed = self.filter.trim().to_lowercase();
        if !typed.is_empty() {
            let fits = |one: &&Entry| {
                let words = format!("{} {}", one.name, one.title()).to_lowercase();
                typed.split_whitespace().all(|word| words.contains(word))
            };
            return self.settings.iter().filter(fits).collect();
        }
        match self.show {
            // of its own ones, nobody knows which are needed most
            Show::Often if self.whose == Whose::Program => self.settings.iter().collect(),
            Show::Often => tinker::often(&self.settings),
            Show::Different => self.settings.iter().filter(|one| one.value != one.usual || self.new.contains_key(&one.name)).collect(),
            Show::All => self.settings.iter().collect(),
        }
    }

    // ---------- drawing ----------

    /// What is in the way, and what helps.
    fn hurdle(&self, ui: &mut Ui, desk: &Desk, pm: Pm, free: bool) -> Option<Act> {
        let mut act = None;
        let mut offer = |ui: &mut Ui, words: String, title: String, what: Act| {
            kit::text(ui, words);
            if button(&title).main().show_if(ui, free).clicked() {
                act = Some(what);
            }
        };
        match () {
            () if desk.state == State::Never => {
                kit::text(
                    ui,
                    tr!("The Snap of Steam can't use {program}: it runs programs of your system, and a Snap can't reach those.", program = NAME),
                );
            }
            () if desk.state == State::Missing => {
                let words = tr!("{program} isn't here yet. The app can download it as a compatibility tool.", program = NAME);
                offer(ui, words, tr!("Get it…"), Act::Get);
            }
            () if !desk.lacks.is_empty() => {
                let words = tr!("This isn't installed, and it is needed here: {programs}.", programs = desk.lacks.join(", "));
                let how = install_hint(pm, &[(Pm::None, &desk.lacks.join(" "))]);
                kit::text(ui, format!("{words} {}", tr!("How to get it: {how}", how)));
                if pm != Pm::None && button(&tr!("Install it…")).show_if(ui, free).clicked() {
                    act = Some(Act::Helpers);
                }
            }
            () if desk.old_yad.is_some() => {
                let version = desk.old_yad.clone().unwrap_or_default();
                let words = tr!(
                    "{program} needs yad 7.2 or newer for everything that it does, and here it is {version}. Until then, no game starts with it.",
                    program = NAME,
                    version
                );
                if desk.newer_yad().is_some() {
                    offer(ui, words, tr!("Let it download one…"), Act::Yad);
                } else {
                    kit::text(ui, words);
                }
            }
            () if !desk.ready => {
                let words = tr!("{program} is here, but hasn't run yet, so it has no settings.", program = NAME);
                offer(ui, words, tr!("Let it make them…"), Act::Prepare);
            }
            () => {}
        }
        act
    }

    /// Which Steam, and whose settings.
    fn choices(&self, ui: &mut Ui, free: bool) -> Option<Act> {
        let desk = self.desk.as_ref()?;
        let shelf = &desk.shelf;
        let mut act = None;
        let mut pick = |ui: &mut Ui, title: String, names: &[String], at: usize, make: &dyn Fn(usize) -> Act| {
            kit::together(ui, title.clone(), |ui| {
                kit::text(ui, format!("{title}:"));
                let mut at = at;
                if kit::choice_if(ui, free, &title, &mut at, names) {
                    act = Some(make(at));
                }
            });
        };
        if shelf.places.len() > 1 {
            let at = shelf.places.iter().position(|place| *place == shelf.place).unwrap_or(0);
            pick(ui, tr!("Where"), &shelf.place_names, at, &Act::Place);
        }
        if self.ready().is_some() {
            let all: Vec<Whose> = shelf.games.iter().map(|game| Whose::Game(game.number)).chain([Whose::Program]).collect();
            let mut names: Vec<String> = shelf.games.iter().map(|game| game.name.clone()).collect();
            names.push(tr!("{program} itself, for all games", program = NAME));
            let at = all.iter().position(|one| *one == self.whose).unwrap_or(0);
            pick(ui, tr!("Settings for"), &names, at, &|at| Act::Whose(all[at]));
        }
        act
    }

    fn top(&mut self, ui: &mut Ui, pm: Pm, free: bool) -> Option<Act> {
        let look = worn(ui);
        let mut act = None;
        kit::dim(
            ui,
            tr!(
                "{program} runs between Steam and a game. It has many settings for each game, tools such as ReShade and Special K, and programs for mods.",
                program = NAME
            ),
        );
        kit::flow(ui, |ui| {
            if button(&rescan()).show_if(ui, free).clicked() {
                act = Some(Act::Look);
            }
            act = self.choices(ui, free).or(act);
        });
        let status = match () {
            () if !self.looked => tr!("Looking…"),
            () if !self.error.is_empty() => self.error.clone(),
            () if self.desk.is_none() => tr!("Steam wasn't found on this PC."),
            () => String::new(),
        };
        if !status.is_empty() {
            kit::dim(ui, status);
        }
        if !self.text.is_empty() {
            kit::text(ui, &self.text);
        }
        if let Some(desk) = &self.desk {
            act = act.or(self.hurdle(ui, desk, pm, free));
        }
        let Some(desk) = self.ready() else { return act };
        let game = desk.game(self.whose);
        if let Some(game) = game {
            let with = tinker::uses(game);
            kit::flow(ui, |ui| {
                let words = if with {
                    tr!("{game} starts with {program}.", game = game.name, program = NAME)
                } else {
                    tr!("{game} starts without {program}, so its settings do nothing yet.", game = game.name, program = NAME)
                };
                kit::text(ui, words);
                let (title, what) = match () {
                    () if with => (tr!("Start it without…"), Act::With(false)),
                    () if desk.unknown() && game.native != Some(true) => (tr!("Make Steam know it…"), Act::Register),
                    () => (tr!("Start it with it…"), Act::With(true)),
                };
                if button(&title).show_if(ui, free).clicked() {
                    act = Some(what);
                }
            });
        }
        kit::steady(ui, "windows", |ui| {
            kit::flow(ui, |ui| {
                for (title, what) in [
                    (tr!("Its own menu"), Act::Open(Window::Menu(self.whose))),
                    ("Vortex…".into(), Act::Open(Window::Vortex)),
                    ("Mod Organizer 2…".into(), Act::Open(Window::Organizer)),
                ] {
                    if button(&title).show_if(ui, free).clicked() {
                        act = Some(what);
                    }
                }
                if button(&tr!("Open the folder")).show(ui).clicked() {
                    act = Some(Act::Folder);
                }
            });
        });
        ui.add_space(look.px(4.0));
        let shows = if game.is_some() { &SHOWS[..] } else { &SHOWS[2..] };
        kit::flow(ui, |ui| {
            if shows.len() > 1 {
                kit::together(ui, "show", |ui| {
                    let title = tr!("Show");
                    kit::text(ui, format!("{title}:"));
                    let names: Vec<String> = shows
                        .iter()
                        .map(|show| match show {
                            Show::Often => tr!("What is changed most often"),
                            Show::Different => tr!("What isn't as usual"),
                            Show::All => tr!("All of them"),
                        })
                        .collect();
                    let mut at = shows.iter().position(|show| *show == self.show).unwrap_or(0);
                    if kit::choice(ui, &title, &mut at, &names) {
                        act = Some(Act::Show(shows[at]));
                    }
                });
            }
            kit::entry(ui, Id::unique("settings of the launcher to find"), &mut self.filter, &tr!("Find a setting"), look.px(260.0));
        });
        act
    }

    fn list(&mut self, ui: &mut Ui) {
        let look = worn(ui);
        let protons = self.ready().map(|desk| desk.protons.clone()).unwrap_or_default();
        let mut new = std::mem::take(&mut self.new);
        let listed = self.listed();
        if listed.is_empty() {
            let nothing = self.filter.trim().is_empty() && self.show == Show::Different;
            kit::dim(ui, if nothing { tr!("All of them are as usual.") } else { nothing_fits() });
        }
        for one in listed {
            let title = if one.title() == one.name { one.name.clone() } else { format!("{} ({})", one.title(), one.name) };
            let before = new.get(&one.name).unwrap_or(&one.value).clone();
            let mut now = before.clone();
            let mut sort = one.sort(&protons);
            if let Sort::Choice(all) = &mut sort
                && !all.contains(&now)
            {
                all.push(now.clone());
            }
            match sort {
                Sort::Tick => {
                    let mut on = now == "1";
                    kit::tick(ui, &mut on, &title);
                    now = if on { "1" } else { "0" }.into();
                }
                Sort::Choice(all) => kit::two_ends(
                    ui,
                    &one.name,
                    look.px(220.0),
                    |ui| drop(kit::text(ui, format!("{title}:"))),
                    |ui| {
                        let names: Vec<String> = all.iter().map(|value| if value.is_empty() { tr!("Automatic") } else { value.clone() }).collect();
                        let mut at = all.iter().position(|value| *value == now).unwrap_or(0);
                        if kit::choice(ui, &title, &mut at, &names) {
                            now.clone_from(&all[at]);
                        }
                    },
                ),
                Sort::Text => kit::two_ends(
                    ui,
                    &one.name,
                    look.px(220.0),
                    |ui| drop(kit::text(ui, format!("{title}:"))),
                    |ui| {
                        drop(kit::named_entry(
                            ui,
                            Id::unique(("launcher", &one.name)),
                            &mut now,
                            &title,
                            if one.plain { "" } else { &one.usual },
                            look.px(280.0),
                        ))
                    },
                ),
            }
            if now != before {
                if now == one.value {
                    new.remove(&one.name);
                } else {
                    new.insert(one.name.clone(), now);
                }
            }
            ui.add_space(look.px(2.0));
        }
        self.new = new;
    }

    fn low(&mut self, ui: &mut Ui, free: bool) -> Option<Act> {
        let any = !self.new.is_empty();
        let names: Vec<&str> = self.new.keys().map(String::as_str).collect();
        kit::dim(
            ui,
            if any {
                tr!("Not saved yet: {names}", names = names.join(", "))
            } else {
                tr!("What you change here is only written with “Save…”.")
            },
        );
        let others = self.ready().filter(|_| self.whose != Whose::Program).map_or(0, |desk| desk.others(self.whose));
        let act = std::cell::Cell::new(None);
        let all = &mut self.all;
        kit::two_ends(
            ui,
            "low",
            worn(ui).px(200.0),
            |ui| {
                kit::flow(ui, |ui| {
                    if button(&tr!("Don't change them")).show_if(ui, any).clicked() {
                        act.set(Some(Act::Forget));
                    }
                    if others > 0 {
                        let words =
                            trn!("The same for the {n} other game that has settings", "The same for the {n} other games that have settings", others);
                        kit::tick(ui, all, &words);
                    }
                });
            },
            |ui| {
                if button(&tr!("Save…")).main().show_if(ui, free && any).clicked() {
                    act.set(Some(Act::Save));
                }
            },
        );
        act.get()
    }

    // ---------- doing ----------

    fn act(&mut self, bridge: &mut Bridge, act: Act) {
        self.text.clear();
        match act {
            Act::Look => return self.look(bridge),
            Act::Whose(whose) => return self.turn_to(whose),
            Act::Show(show) => {
                (self.show, self.filter) = (show, String::new());
                return;
            }
            Act::Forget => return self.new.clear(),
            Act::Get => {
                return bridge.later(|app| {
                    app.pages.gaming.offer(PROGRAM);
                    app.go_to("GAMES");
                });
            }
            _ => {}
        }
        let Some(desk) = &self.desk else { return self.look(bridge) };
        let fix = match act {
            Act::Place(at) => {
                (self.place, self.account) = (desk.shelf.places.get(at).map(|place| place.home.clone()), None);
                self.leave();
                return self.look(bridge);
            }
            Act::Helpers => {
                let names: Vec<String> = desk.lacks.iter().map(ToString::to_string).collect();
                let title = tr!("Install {name}", name = names.join(", "));
                Ok(codecs::install(&names, None, title, tr!("It comes from the sources of your system.")))
            }
            Act::Yad => match desk.newer_yad() {
                Some(fix) => Ok(fix),
                None => return,
            },
            Act::Prepare => Ok(desk.prepare(&bridge.pc)),
            Act::Register => Ok(desk.register()),
            Act::With(on) => match desk.game(self.whose) {
                Some(game) => desk.plan(game, on).map(|plan| plan.fix(&bridge.pc)),
                None => return,
            },
            Act::Open(window) => Ok(desk.open(window)),
            Act::Folder => return bridge.open(desk.folder()),
            Act::Save => desk.save(self.whose, &self.new, self.all),
            _ => return,
        };
        match fix {
            Err(why) => self.text = why,
            Ok(fix) => run::run_one_fix(bridge, &fix, move |app| done(app, act)),
        }
    }
}

fn done(app: &mut App, act: Act) {
    match act {
        Act::Helpers => app.pages.uninstall.forget(),
        Act::With(_) => app.pages.gaming.look(&mut app.bridge),
        _ => {}
    }
    app.pages.tinker.look(&mut app.bridge);
}

impl Page for Tinker {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let free = bridge.free() && !self.looking;
        let (mut above, mut below) = (None, None);
        let listed = self.ready().is_some();
        let this = std::cell::RefCell::new(&mut *self);
        let mut low = |ui: &mut Ui| below = this.borrow_mut().low(ui, free);
        sections(
            ui,
            "tinker",
            |ui| above = this.borrow_mut().top(ui, bridge.system.pm, free),
            if listed { Some(&mut low) } else { None },
            |ui| {
                if listed {
                    this.borrow_mut().list(ui);
                }
            },
        );
        if let Some(act) = above.or(below) {
            self.act(bridge, act);
        }
    }

    /// Its own windows can have changed something meanwhile.
    fn opened(&mut self, bridge: &mut Bridge) {
        self.look(bridge);
    }
}
