// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view Games of the page Gaming: the installed games of Steam, their launch options, and the compatibility tool that they run with, for one
//! or for all of them at once. Nothing is ticked to begin with. It can also fetch such tools, and others for Lutris, Heroic and Bottles.

use std::collections::BTreeSet;
use std::path::PathBuf;

use crew::gametools::ask::{self, Offer, Release};
use crew::gametools::{self, Home, Item, Shop, User, install};
use crew::pc::Pc;
use crew::steam::change::{self, How, Plan, What, exact};
use crew::steam::library::{self, Shelf, Title};
use crew::step::Fix;
use crew::text::{human, printable};
use crew::{tr, trn};
use egui::{Id, Ui};

use super::{Page, nothing_fits, rescan, sections};
use crate::appicons::AppIcons;
use crate::bridge::{Bridge, How as Doing, Work};
use crate::kit::{self, button};
use crate::look::worn;
use crate::run;
use crate::tools::{Field, Form};

/// The picture of a game, in points of the usual text size.
const ICON: f32 = 24.0;

/// What to do with the launch options, as the form knows it.
const REPLACE: &str = "replace";
const ADD: &str = "add";
const CLEAR: &str = "clear";

#[derive(Default)]
pub struct Gaming {
    shelf: Option<Shelf>,
    /// The last change the other way round.
    last: Option<Plan>,
    /// It has looked at least once.
    looked: bool,
    looking: bool,
    /// Something has changed while it was looking.
    once_more: bool,
    /// Which Steam and which account, if somebody has chosen.
    place: Option<PathBuf>,
    account: Option<u32>,
    ticked: BTreeSet<u32>,
    filter: String,
    form: Option<(What, Form)>,
    fresh: bool,
    /// What was asked for in the form, which can go once the games have it.
    wanted: Vec<(u32, String)>,
    /// The tools that can be fetched, and where they could go.
    shop: Shop,
    /// Which one of them is chosen, and for which program if somebody has said so.
    tool: usize,
    home: Option<PathBuf>,
    /// It was downloaded a moment ago.
    new: Option<New>,
    text: String,
    /// Why it couldn't look.
    error: String,
    icons: AppIcons,
}

struct New {
    item: &'static Item,
    home: Home,
    /// None: it is an add-on from Flathub.
    release: Option<Release>,
}

impl New {
    /// Its folder, if it really is there now.
    fn folder(&self) -> Option<PathBuf> {
        let release = self.release.as_ref()?;
        gametools::have(&self.home, self.item).into_iter().find(|one| release.is(self.item, one)).map(|one| one.folder)
    }
}

/// What was read in the background.
#[derive(Default)]
struct Found {
    shelf: Option<Shelf>,
    /// The last change the other way round.
    last: Option<Plan>,
    shop: Shop,
}

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Look,
    Place(usize),
    Account(usize),
    Tool(usize),
    For(usize),
    Fetch,
    Web,
    Fill(What),
    Undo,
    Tick(bool),
}

/// What the game has of the two things that can be changed.
fn has(game: &Title, what: What) -> &str {
    if what == What::Options { &game.options } else { &game.tool }
}

/// What the ticked games have, if all of them have the same.
fn same<'a>(games: &[&'a Title], what: What) -> Option<&'a str> {
    let first = has(games.first()?, what);
    games.iter().all(|game| has(game, what) == first).then_some(first)
}

fn options_form(games: &[&Title]) -> Form {
    let ways =
        vec![(tr!("Replace what they have"), REPLACE.into()), (tr!("Add to what they have"), ADD.into()), (tr!("Remove all of them"), CLEAR.into())];
    let line = Field::text("options", tr!("Launch options")).hint("gamemoderun %command%").value(same(games, What::Options).unwrap_or_default());
    let fields = vec![line.long().only_if("how", REPLACE).only_if("how", ADD), Field::choice("how", tr!("What to do"), ways)];
    Form::new(tr!("Launch options of the ticked games"), tr!("Go on…"), fields).note(tr!(
        "Steam puts the game where %command% stands: settings and helpers go before it, options of the game itself after it. Without %command%, all of it goes to the game."
    ))
}

fn tool_form(shelf: &Shelf, games: &[&Title], new: Option<&str>) -> Form {
    let mut names = vec![(tr!("Let Steam decide"), String::new())];
    names.extend(shelf.tools.iter().map(|tool| {
        let name = match () {
            () if !tool.there => tr!("{name} (Steam downloads it)", name = tool.name),
            () if tool.native => tr!("{name} (for versions for Linux)", name = tool.name),
            () => tool.name.clone(),
        };
        (name, tool.id.clone())
    }));
    let newest = shelf.tools.iter().find(|tool| !tool.native).map(|tool| tool.id.as_str());
    let now = new.or_else(|| same(games, What::Tool).filter(|id| !id.is_empty())).or(newest).unwrap_or_default();
    let fields = vec![Field::choice("tool", tr!("Compatibility tool"), names).value(now)];
    Form::new(tr!("Compatibility tool of the ticked games"), tr!("Go on…"), fields)
}

/// How large it is, what it runs with, and how it is started.
fn about(shelf: &Shelf, game: &Title) -> String {
    let tool = match () {
        () if !game.tool.is_empty() => tr!("Runs with {tool}.", tool = printable(&shelf.tool_name(&game.tool), 200)),
        // others are parts for games with a version for Linux
        () if shelf.tools.iter().any(|tool| tool.id == game.steams) => {
            tr!("Steam decides what it runs with: {tool}.", tool = printable(&shelf.tool_name(&game.steams), 200))
        }
        () if game.native == Some(true) => tr!("Runs with its version for Linux."),
        () if game.added => tr!("Added to Steam by hand."),
        () if !game.data.is_empty() => tr!("Steam decides what it runs with, last time {version}.", version = printable(&game.data, 100)),
        () => tr!("Steam decides what it runs with."),
    };
    let options = match () {
        () if shelf.no_options && !game.added => String::new(),
        () if game.options.is_empty() => tr!("No launch options."),
        () => tr!("Launch options: {options}", options = exact(&game.options)),
    };
    let waits = if game.waits { tr!("Steam is still downloading something for it.") } else { String::new() };
    let size = if game.size > 0 { format!("{}.", human(game.size)) } else { String::new() };
    [size, tool, waits, options].iter().filter(|part| !part.is_empty()).cloned().collect::<Vec<_>>().join(" ")
}

impl Gaming {
    pub fn look(&mut self, bridge: &mut Bridge) {
        if self.looking {
            self.once_more = true;
            return;
        }
        self.looking = true;
        let (place, account) = (self.place.clone(), self.account);
        bridge.aside(
            move |work| Found {
                shelf: library::look(&work.pc, place.as_deref(), account),
                last: change::last(&work.pc),
                shop: gametools::shop(&work.pc),
            },
            |app, found| app.pages.gaming.found(&mut app.bridge, found),
        );
    }

    fn found(&mut self, bridge: &mut Bridge, found: Result<Found, String>) {
        (self.looking, self.looked) = (false, true);
        if std::mem::take(&mut self.once_more) {
            return self.look(bridge);
        }
        self.error.clear();
        let Found { shelf, last, shop } = found.unwrap_or_else(|error| {
            self.error = tr!("The list couldn't be read: {error}", error);
            Found::default()
        });
        self.shop = shop;
        self.last = shelf.as_ref().and_then(|shelf| last.map(|last| last.named(shelf)));
        // as long as nobody chooses, it is the one that was used last. The numbers of the games are the same in all of them
        let whose = |shelf: &Shelf| (shelf.place.clone(), shelf.account);
        let moved = self.shelf.as_ref().zip(shelf.as_ref()).is_some_and(|(old, new)| whose(old) != whose(new));
        if moved && (!self.ticked.is_empty() || self.form.is_some()) {
            self.ticked.clear();
            self.form = None;
            self.wanted.clear();
            self.text =
                tr!("Another account or another Steam was used meanwhile, and the page is about that one now. So nothing is ticked any more.");
        }
        self.shelf = shelf;
        self.arrived(&bridge.pc);
        let Some(shelf) = &self.shelf else { return };
        self.ticked.retain(|number| shelf.games.iter().any(|game| game.number == *number));
        if let Some((what, _)) = &self.form
            && !self.wanted.is_empty()
            && self.wanted.iter().all(|(number, new)| shelf.games.iter().any(|game| game.number == *number && has(game, *what) == new))
        {
            self.form = None;
        }
        self.wanted.clear();
    }

    /// Something was fetched. What now?
    fn arrived(&mut self, pc: &Pc) {
        let Some(new) = self.new.take() else { return };
        let folder = new.folder();
        // the games in this list can have it
        let shelf = self.shelf.as_ref().filter(|shelf| new.home.steam.as_ref() == Some(&shelf.place));
        let name = new.item.name.to_lowercase();
        let ours = |tool: &&library::Tool| match new.release {
            Some(_) => folder.is_some() && tool.folder == folder,
            None => tool.folder.is_some() && tool.name.to_lowercase().replace(' ', "").contains(&name),
        };
        let tool = shelf.and_then(|shelf| shelf.tools.iter().find(ours));
        let called = new.release.filter(|_| folder.is_some()).map(|release| release.called(new.item)).or_else(|| tool.map(|_| new.item.name.into()));
        let Some(called) = called else { return };
        self.text = tr!("{tool} is here now.", tool = called);
        if new.home.user != User::Steam {
            self.text += &format!(" {}", gametools::next(pc, &new.home, new.item));
        } else if shelf.is_none() {
            self.text += &format!(" {}", tr!("The list shows the games of another Steam. Choose {steam} above it first.", steam = new.home.name));
        } else if self.ticked.is_empty() || self.form.is_some() {
            self.text += &format!(" {}", tr!("Tick the games that should run with it, and press “Compatibility tool…”."));
        } else if let (Some(shelf), Some(id)) = (shelf, tool.map(|tool| tool.id.clone())) {
            (self.form, self.fresh) = (Some((What::Tool, tool_form(shelf, &self.chosen(shelf), Some(&id)))), true);
        }
    }

    fn chosen<'a>(&self, shelf: &'a Shelf) -> Vec<&'a Title> {
        shelf.games.iter().filter(|game| self.ticked.contains(&game.number)).collect()
    }

    /// The games that fit to what was typed.
    fn fitting<'a>(&self, shelf: &'a Shelf) -> Vec<&'a Title> {
        let typed = self.filter.to_lowercase();
        let fits = |game: &&Title| {
            let name = game.name.to_lowercase();
            typed.split_whitespace().all(|word| name.contains(word))
        };
        shelf.games.iter().filter(fits).collect()
    }

    // ---------- drawing ----------

    fn status(&self) -> String {
        match &self.shelf {
            None if !self.looked => tr!("Looking…"),
            None if !self.error.is_empty() => self.error.clone(),
            None => tr!("Steam isn't on this PC. Its games would be listed here."),
            Some(shelf) if shelf.games.is_empty() => tr!("No installed games were found."),
            Some(shelf) => {
                let size = human(shelf.games.iter().map(|game| game.size).sum::<u64>());
                trn!("{n} installed game, {size}", "{n} installed games, {size}", shelf.games.len(), size)
            }
        }
    }

    fn top(&mut self, ui: &mut Ui, free: bool) -> Option<Act> {
        let look = worn(ui);
        let mut act = None;
        kit::flow(ui, |ui| {
            if button(&rescan()).show_if(ui, free).clicked() {
                act = Some(Act::Look);
            }
            if let Some(shelf) = &self.shelf {
                let mut pick = |ui: &mut Ui, title: String, names: Vec<String>, now: usize, make: fn(usize) -> Act| {
                    if names.len() < 2 {
                        return;
                    }
                    kit::together(ui, ("which", &title), |ui| {
                        kit::text(ui, format!("{title}:"));
                        let mut at = now;
                        if ui.add_enabled_ui(free, |ui| kit::choice(ui, &title, &mut at, &names)).inner {
                            act = Some(make(at));
                        }
                    });
                };
                let now = shelf.places.iter().position(|place| *place == shelf.place).unwrap_or(0);
                pick(ui, tr!("Installed as"), shelf.place_names.clone(), now, Act::Place);
                let now = shelf.accounts.iter().position(|one| Some(one.number) == shelf.account).unwrap_or(0);
                pick(ui, tr!("Account"), shelf.accounts.iter().map(|one| one.name.clone()).collect(), now, Act::Account);
            }
            if self.shelf.is_some() {
                kit::entry(ui, Id::unique("games to find"), &mut self.filter, &tr!("Find a game"), look.px(240.0));
            }
        });
        kit::dim(ui, self.status());
        let act = act.or(self.fetching(ui, free));
        let Some(shelf) = &self.shelf else { return act };
        for (missing, words) in [
            (
                shelf.no_options,
                tr!("The file with the launch options can't be read, so they aren't shown. Steam makes it when you sign in for the first time."),
            ),
            (shelf.no_tools, tr!("Steam's file with the versions of Proton can't be read, so nothing is changed in it.")),
        ] {
            if missing {
                kit::text(ui, words);
            }
        }
        act
    }

    /// The program that the chosen tool would go to: the one that somebody has chosen, or the Steam of this list, or the first one.
    fn target(&self) -> Option<(usize, &Home, Option<&String>)> {
        let homes = &self.shop.0.get(self.tool)?.homes;
        let chosen = self.home.as_ref().and_then(|folder| homes.iter().position(|(home, _)| home.folder == *folder));
        let own = || self.shelf.as_ref().and_then(|shelf| homes.iter().position(|(home, _)| home.steam.as_ref() == Some(&shelf.place)));
        let at = chosen.or_else(own).unwrap_or(0);
        homes.get(at).map(|(home, there)| (at, home, there.as_ref()))
    }

    /// What can be fetched: one list with all of them, and what there is to say about the chosen one.
    fn fetching(&self, ui: &mut Ui, free: bool) -> Option<Act> {
        let (item, offered) = (gametools::ALL.get(self.tool)?, self.shop.0.get(self.tool)?);
        let target = self.target();
        let why = target.and_then(|(_, home, _)| gametools::why_not(item, home));
        let mut act = None;
        ui.add_space(worn(ui).px(4.0));
        kit::flow(ui, |ui| {
            let mut pick = |ui: &mut Ui, title: String, names: Vec<String>, now: usize, make: fn(usize) -> Act| {
                kit::together(ui, ("fetch", &title), |ui| {
                    kit::text(ui, format!("{title}:"));
                    let mut at = now;
                    if ui.add_enabled_ui(free, |ui| kit::choice(ui, &title, &mut at, &names)).inner {
                        act = Some(make(at));
                    }
                });
            };
            let names = gametools::ALL.iter().map(|one| tr!("{name} (for {programs})", name = one.name, programs = one.users()));
            pick(ui, tr!("Get a compatibility tool"), names.collect(), self.tool, Act::Tool);
            if let Some((at, ..)) = target.filter(|_| offered.homes.len() > 1) {
                pick(ui, tr!("Goes to"), offered.homes.iter().map(|(home, _)| home.name.clone()).collect(), at, Act::For);
            }
            if button(&tr!("Download…")).show_if(ui, free && target.is_some() && why.is_none()).clicked() {
                act = Some(Act::Fetch);
            }
            if button(&tr!("Open its web page")).show(ui).clicked() {
                act = Some(Act::Web);
            }
        });
        let there = match target {
            None => tr!("None of the programs that can use it is on this PC: {programs}.", programs = item.users()),
            Some((.., Some(there))) => tr!("The newest one here is {tool}.", tool = there),
            Some(_) => String::new(),
        };
        let words = [item.about(), item.state(), there, why.unwrap_or_default()];
        kit::dim(ui, words.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" "));
        if !self.text.is_empty() {
            kit::text(ui, &self.text);
        }
        act
    }

    fn low(&self, ui: &mut Ui, free: bool) -> Option<Act> {
        let shelf = self.shelf.as_ref()?;
        let fitting = self.fitting(shelf);
        let hidden = self.ticked.iter().filter(|number| fitting.iter().all(|game| game.number != **number)).count();
        let mut words = if self.ticked.is_empty() {
            tr!("Tick the games that you want to change.")
        } else {
            trn!("{n} game ticked", "{n} games ticked", self.ticked.len())
        };
        if hidden > 0 {
            words += &format!(", {}", trn!("{n} of them isn't in the list right now", "{n} of them aren't in the list right now", hidden));
        }
        kit::dim(ui, words);
        let (any, all) = (!self.ticked.is_empty(), fitting.iter().all(|game| self.ticked.contains(&game.number)));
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
                press(ui, button(&tr!("Launch options…")).main(), any && free, Act::Fill(What::Options));
                press(ui, button(&tr!("Compatibility tool…")), any && free && !shelf.no_tools, Act::Fill(What::Tool));
                if self.last.is_some() {
                    press(ui, button(&tr!("Undo the last change…")), free, Act::Undo);
                }
            },
        );
        act.get()
    }

    fn list(&mut self, ui: &mut Ui) {
        let look = worn(ui);
        let Some(shelf) = self.shelf.take() else { return };
        let games = self.fitting(&shelf);
        if games.is_empty() && !shelf.games.is_empty() {
            kit::dim(ui, nothing_fits());
        }
        let picture = if look.retro { 0.0 } else { look.px(ICON) }; // in the retro look everything is made of letters
        for game in games {
            ui.push_id(game.number, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let mut on = self.ticked.contains(&game.number);
                let (response, place) = kit::tick_with(ui, &mut on, &game.name, picture);
                if picture > 0.0 {
                    self.icons.draw(ui, &game.icon, place, look.shades.fg);
                }
                let left = place.left() - response.rect.left();
                if on {
                    self.ticked.insert(game.number);
                } else {
                    self.ticked.remove(&game.number);
                }
                ui.horizontal_top(|ui| {
                    ui.add_space(left + if picture > 0.0 { picture + look.px(10.0) } else { 0.0 });
                    ui.vertical(|ui| kit::dim(ui, about(&shelf, game)));
                });
            });
            ui.add_space(look.px(8.0));
        }
        self.shelf = Some(shelf);
    }

    // ---------- doing ----------

    fn act(&mut self, bridge: &mut Bridge, act: Act) {
        match act {
            Act::Look => {
                self.text.clear();
                return self.look(bridge);
            }
            Act::Tool(at) => {
                self.tool = at;
                return self.text.clear();
            }
            Act::For(at) => {
                self.home = self.shop.0.get(self.tool).and_then(|one| one.homes.get(at)).map(|(home, _)| home.folder.clone());
                return self.text.clear();
            }
            Act::Fetch => return self.fetch(bridge),
            Act::Web => return bridge.open(gametools::ALL[self.tool].page),
            _ => {}
        }
        let Some(shelf) = &self.shelf else { return self.look(bridge) };
        match act {
            Act::Place(at) => {
                (self.place, self.account) = (shelf.places.get(at).map(|place| place.home.clone()), None);
                self.other(bridge);
            }
            Act::Account(at) => {
                self.account = shelf.accounts.get(at).map(|one| one.number);
                self.place = Some(shelf.place.home.clone());
                self.other(bridge);
            }
            Act::Tick(true) => {
                let all: Vec<u32> = self.fitting(shelf).iter().map(|game| game.number).collect();
                self.ticked.extend(all);
            }
            Act::Tick(false) => self.ticked.clear(),
            Act::Fill(what) => {
                let games = self.chosen(shelf);
                let form = if what == What::Options { options_form(&games) } else { tool_form(shelf, &games, None) };
                (self.form, self.fresh) = (Some((what, form)), true);
                self.text.clear();
            }
            Act::Look | Act::Tool(_) | Act::For(_) | Act::Fetch | Act::Web => {}
            Act::Undo => {
                if let Some(plan) = self.last.clone() {
                    self.form = None;
                    Self::start(bridge, plan);
                }
            }
        }
    }

    /// Another Steam, or another account of it.
    fn other(&mut self, bridge: &mut Bridge) {
        self.ticked.clear();
        self.form = None;
        self.text.clear();
        self.look(bridge);
    }

    fn start(bridge: &mut Bridge, plan: Plan) {
        let fix = plan.fix(&bridge.pc);
        run::run_one_fix(bridge, &fix, |app| app.pages.gaming.look(&mut app.bridge));
    }

    /// What was filled in, or why it can't be done like that.
    fn plan(&self) -> Option<Result<Plan, String>> {
        let (shelf, (what, form)) = (self.shelf.as_ref()?, self.form.as_ref()?);
        let games = self.chosen(shelf);
        if games.is_empty() {
            return Some(Err(tr!("Tick the games that you want to change.")));
        }
        Some(match what {
            What::Options => {
                let how = match form.value("how") {
                    ADD => How::Add,
                    CLEAR => How::Clear,
                    _ => How::Replace,
                };
                Plan::options(shelf, &games, how, form.value("options"))
            }
            What::Tool => Plan::tool(shelf, &games, form.value("tool")),
        })
    }

    fn filled(&mut self, bridge: &mut Bridge) {
        match (self.plan(), &mut self.form) {
            (Some(Ok(plan)), Some((_, form))) => {
                form.wrong("");
                self.wanted = plan.rows.iter().map(|row| (row.number, row.new.clone())).collect();
                Self::start(bridge, plan);
            }
            (Some(Err(why)), Some((_, form))) => form.wrong(why),
            _ => {}
        }
    }

    /// Asks the project for the newest version, and then the user.
    fn fetch(&mut self, bridge: &mut Bridge) {
        self.text.clear();
        let Some(home) = self.target().map(|(_, home, _)| home.clone()) else { return };
        let item = &gametools::ALL[self.tool];
        let to = home.clone();
        let work = move |work: &Work| match gametools::add_on(item, &to) {
            Some(id) => gametools::from_flathub(&work.pc, item, id).map(Next::Install),
            None => ask::look(&work.pc, item, &to).map(|offer| {
                let there = gametools::have(&to, item);
                let same = there.iter().any(|one| offer.release.is(item, one));
                if same { Next::Same(offer) } else { Next::Download(offer) }
            }),
        };
        bridge.start(Doing::doing(tr!("Looking for {name}", name = item.name)), work, move |app, result| {
            let (fix, release) = match result.and_then(|found| found) {
                Ok(Next::Install(fix)) => (fix, None),
                Ok(Next::Download(offer)) => (install::fix(&app.bridge.pc, item, &home, &offer), Some(offer.release)),
                Ok(Next::Same(offer)) => {
                    let tool = offer.release.called(item);
                    let mut text = vec![tr!("{tool} is the latest one, and it is here already.", tool)];
                    text.extend(offer.left_out());
                    app.pages.gaming.text = text.join(" ");
                    return;
                }
                Err(why) => {
                    app.pages.gaming.text = why;
                    return;
                }
            };
            run::run_one_fix(&mut app.bridge, &fix, move |app| {
                app.pages.gaming.new = Some(New { item, home, release });
                app.pages.gaming.look(&mut app.bridge);
            });
        });
    }
}

/// What there is to do for a tool.
enum Next {
    Install(Fix),
    Download(Offer),
    Same(Offer),
}

impl Page for Gaming {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let free = bridge.free() && !self.looking;
        let look = worn(ui);
        if let (false, Some(shelf)) = (look.retro, &self.shelf) {
            let names = shelf.games.iter().map(|game| game.icon.as_str());
            self.icons.read(ui.ctx(), bridge, look.px(ICON), names, |app| &mut app.pages.gaming.icons);
        }
        let (mut above, mut below, mut done) = (None, None, None);
        let listed = self.shelf.as_ref().is_some_and(|shelf| !shelf.games.is_empty());
        let this = std::cell::RefCell::new(&mut *self);
        let mut low = |ui: &mut Ui| below = this.borrow().low(ui, free);
        sections(
            ui,
            "gaming",
            |ui| {
                let mut page = this.borrow_mut();
                above = page.top(ui, free);
                let fresh = std::mem::take(&mut page.fresh);
                if let Some((_, form)) = &mut page.form {
                    ui.add_space(look.px(4.0));
                    done = form.show(ui, free, fresh);
                }
            },
            if listed { Some(&mut low) } else { None },
            |ui| this.borrow_mut().list(ui),
        );
        match done {
            Some(true) => self.filled(bridge),
            Some(false) => self.form = None,
            None => {}
        }
        if let Some(act) = above.or(below) {
            self.act(bridge, act);
        }
    }

    /// Steam can have got other games since the last time.
    fn opened(&mut self, bridge: &mut Bridge) {
        self.look(bridge);
    }
}
