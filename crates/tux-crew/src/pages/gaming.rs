// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view Games of the page Gaming: the installed games of Steam, their launch options, and the compatibility tool that they run with, for one
//! or for all of them at once. Nothing is ticked to begin with. It can also fetch such tools, and others for Lutris, Heroic and Bottles.

use std::collections::BTreeSet;
use std::path::PathBuf;

use crew::gametools::ask::{self, Offer, Release};
use crew::gametools::{self, Home, Item, Shop, User, install};
use crew::pc::{Pc, Stopper};
use crew::steam::change::{self, How, Plan, What, exact};
use crew::steam::gamescope::{self, Scope, State, Window, Wish};
use crew::steam::library::{self, Shelf, Title};
use crew::steam::ratings::{self, Rating, Ratings, Tier};
use crew::step::Fix;
use crew::system::Pm;
use crew::text::{human, printable};
use crew::{tr, trn};
use egui::{Color32, Id, Ui};

use super::launchers::{self, Others};
use super::{Page, nothing_fits, rescan, sections};
use crate::appicons::AppIcons;
use crate::bridge::{Bridge, How as Doing, Work};
use crate::kit::{self, button};
use crate::look::worn;
use crate::run;
use crate::tools::{Field, Form, install_hint};

/// The picture of a game, in points of the usual text size.
const ICON: f32 = 24.0;

/// What to do with the launch options, as the form knows it.
const REPLACE: &str = "replace";
const ADD: &str = "add";
const CLEAR: &str = "clear";
/// And what to do with gamescope.
const WITH: &str = "with";
const WITHOUT: &str = "without";
const FULL: &str = "full";
const BARE: &str = "bare";

/// What the form is about.
#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Options,
    Tool,
    Gamescope,
}

impl Ask {
    /// What it changes.
    fn what(self) -> What {
        if self == Ask::Tool { What::Tool } else { What::Options }
    }
}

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
    form: Option<(Ask, Form)>,
    fresh: bool,
    /// What there is of gamescope for this Steam.
    scope: Scope,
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
    /// What ProtonDB says about the games.
    ratings: Ratings,
    /// So old they can get, in seconds.
    age: f64,
    asking: bool,
    /// Ends that.
    enough: Stopper,
    /// Why there are none.
    unheard: String,
    /// The games of Lutris, Heroic and Bottles.
    pub others: Others,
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
    scope: Scope,
    shop: Shop,
    ratings: Ratings,
}

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Look,
    /// The games of this program: 0 is Steam, then come the others.
    Of(usize),
    Other(launchers::Act),
    Place(usize),
    Account(usize),
    Tool(usize),
    For(usize),
    Fetch,
    Web,
    Fill(Ask),
    /// The view with the Windows components of the ticked game.
    Tricks,
    /// The view with the settings of SteamTinkerLaunch for it.
    Tinker,
    Undo,
    Tick(bool),
    Ratings(bool),
    /// The page of this game on ProtonDB.
    Page(u32),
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

/// Why these games can't start with gamescope, and how to change that.
fn absent(scope: &Scope, pm: Pm) -> Option<String> {
    let flatpak = !scope.add_on.is_empty();
    let (what, how) = match scope.state {
        State::Here => return None,
        State::Never => return Some(tr!("The Snap of Steam has no gamescope in it, and can't use the one of the system.")),
        State::Broken => return Some(tr!("gamescope is installed, but it can't even show its help. No game would start with it either.")),
        State::Missing if flatpak => {
            (tr!("Steam as a Flatpak needs an add-on for gamescope, and it isn't installed."), format!("flatpak install flathub {}", scope.add_on))
        }
        State::Missing => (tr!("gamescope isn't installed."), install_hint(pm, &[(Pm::None, gamescope::PROGRAM)])),
    };
    let some = if pm == Pm::Apt && !flatpak { tr!("Some versions of Debian and Ubuntu don't have it.") } else { String::new() };
    Some([what, tr!("How to get it: {how}", how), some].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" "))
}

fn gamescope_form(scope: &Scope, games: &[&Title], pm: Pm) -> Form {
    let have: Vec<Option<Wish>> = games.iter().map(|game| Wish::read(&game.options)).collect();
    let same = have.first().cloned().flatten().filter(|first| have.iter().all(|one| one.as_ref() == Some(first)));
    let Wish { screen, game, most, idle, window, scaler, filter, sharpness, hdr, sync, overlay, mouse, keys, more } =
        same.unwrap_or_else(|| Wish::usual(scope));
    let absent = absent(scope, pm);
    let first = if absent.is_some() && games.iter().any(|game| gamescope::uses(&game.options)) { WITHOUT } else { WITH };
    let named = |all: &[&str], known: &[String], now: &str, name: fn(&str) -> String| -> Vec<(String, String)> {
        let there = |one: &&&str| **one == all[0] || **one == now || known.is_empty() || known.iter().any(|name| name == **one);
        all.iter().filter(there).map(|one| (name(one), if *one == all[0] { String::new() } else { (*one).into() })).collect()
    };
    let scalers = named(&gamescope::SCALERS, &scope.scalers, &scaler, |one| match one {
        "integer" => tr!("Whole steps only"),
        "fit" => tr!("Fit, with black bars"),
        "fill" => tr!("Fill, edges cut off"),
        "stretch" => tr!("Stretch"),
        _ => tr!("Automatic"),
    });
    let filters = named(&gamescope::FILTERS, &scope.filters, &filter, |one| match one {
        "nearest" => tr!("Hard pixels (nearest)"),
        "fsr" => "FSR".into(),
        "nis" => "NIS".into(),
        "pixel" => tr!("Pixel art"),
        "sgsr" => "SGSR".into(),
        _ => tr!("Smooth (linear)"),
    });
    let windows = vec![(tr!("Fills the display"), FULL.into()), (tr!("Without a frame"), BARE.into()), (tr!("With a frame"), String::new())];
    let window = match window {
        Window::Full => FULL,
        Window::Bare => BARE,
        Window::Framed => "",
    };
    let on = |on: bool| if on { "on" } else { "" };
    let ways = vec![(tr!("Start them with gamescope"), WITH.into()), (tr!("Start them without it"), WITHOUT.into())];
    let sharp = Field::text("sharpness", tr!("Sharpness")).hint(tr!("0 (sharp) to 20 (soft)")).value(&sharpness);
    let mut fields = vec![
        Field::text("screen", tr!("Size on the display")).hint(tr!("empty: {size}", size = "1280x720")).value(&screen).below(),
        Field::text("game", tr!("Size of the game")).hint(tr!("empty: the same")).value(&game),
        Field::text("most", tr!("Frames per second at most")).hint(tr!("empty: no limit")).value(&most),
        Field::text("idle", tr!("At most in the background")).hint(tr!("empty: the same")).value(&idle),
        Field::choice("window", tr!("Window"), windows).value(window),
        Field::choice("scaler", tr!("Scaling"), scalers).value(&scaler),
        Field::choice("filter", tr!("Filter"), filters).value(&filter),
        Field::tick("hdr", "HDR".into()).value(on(hdr)).below(),
        Field::tick("sync", tr!("Variable refresh rate")).value(on(sync)),
        Field::tick("overlay", tr!("Numbers of MangoHud")).value(on(overlay)),
        Field::tick("mouse", tr!("Keep the mouse in the game")).value(on(mouse)),
        Field::tick("keys", tr!("The game gets all keys, also Super")).value(on(keys)),
        Field::text("more", tr!("Other options")).hint("--backend sdl").value(&more).long().below(),
    ];
    fields = fields.into_iter().map(|field| field.only_if("how", WITH)).collect();
    fields.insert(7, gamescope::SHARPEN.into_iter().fold(sharp, |field, filter| field.only_if("filter", filter)));
    fields.insert(0, Field::choice("how", tr!("What to do"), ways).value(first));
    let mut note = vec![tr!(
        "gamescope gives a game a screen of its own. The game can be smaller in there and be scaled up, which is faster. FSR, NIS and SGSR also sharpen it, with the graphics cards of every maker."
    )];
    if scope.state == State::Here && !scope.add_on.is_empty() {
        note.push(tr!("With Steam as a Flatpak, that only works together with compatibility tools from Flathub, say those who make its add-on."));
    }
    if scope.state == State::Here && scope.unsure() {
        note.push(tr!("The app can't ask that gamescope which options it knows."));
    }
    note.extend(absent);
    Form::new(tr!("gamescope for the ticked games"), tr!("Go on…"), fields).note(note.join(" "))
}

fn wish(form: &Form) -> Wish {
    let text = |id: &str| form.value(id).to_string();
    Wish {
        screen: text("screen"),
        game: text("game"),
        most: text("most"),
        idle: text("idle"),
        window: match form.value("window") {
            FULL => Window::Full,
            BARE => Window::Bare,
            _ => Window::Framed,
        },
        scaler: text("scaler"),
        filter: text("filter"),
        sharpness: text("sharpness"),
        hdr: form.ticked("hdr"),
        sync: form.ticked("sync"),
        overlay: form.ticked("overlay"),
        mouse: form.ticked("mouse"),
        keys: form.ticked("keys"),
        more: text("more"),
    }
}

/// The color that ProtonDB has for it.
fn color(tier: Tier) -> Option<Color32> {
    Some(match tier {
        Tier::Platinum => Color32::from_rgb(180, 199, 220),
        Tier::Gold => Color32::from_rgb(207, 181, 59),
        Tier::Silver => Color32::from_rgb(166, 166, 166),
        Tier::Bronze => Color32::from_rgb(205, 127, 50),
        Tier::Borked => Color32::from_rgb(220, 30, 30),
        Tier::Pending | Tier::Silent => return None,
    })
}

fn rated(ui: &mut Ui, rating: &Rating) {
    let Some(tier) = rating.tier else { return };
    let mut words = tier.about();
    if rating.reports > 0 {
        words += &format!(" {}", trn!("{n} report.", "{n} reports.", rating.reports));
    }
    kit::tag_with(ui, &tier.word(), &Tier::ALL.map(Tier::word), color(tier)).on_hover_text(words);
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
    /// Another page wants to have this tool downloaded.
    pub fn offer(&mut self, id: &str) {
        self.tool = gametools::ALL.iter().position(|one| one.id == id).unwrap_or(self.tool);
        self.text.clear();
    }

    pub fn look(&mut self, bridge: &mut Bridge) {
        self.others.look(bridge);
        if self.looking {
            self.once_more = true;
            return;
        }
        self.looking = true;
        let (place, account) = (self.place.clone(), self.account);
        bridge.aside(
            move |work| {
                let shelf = library::look(&work.pc, place.as_deref(), account);
                Found {
                    scope: shelf.as_ref().map(|shelf| gamescope::look(&work.pc, shelf.place.kind)).unwrap_or_default(),
                    shelf,
                    last: change::last(&work.pc),
                    shop: gametools::shop(&work.pc),
                    ratings: ratings::kept(&work.pc),
                }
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
        let Found { shelf, last, scope, shop, ratings } = found.unwrap_or_else(|error| {
            self.error = tr!("The list couldn't be read: {error}", error);
            Found::default()
        });
        (self.shop, self.scope) = (shop, scope);
        if !self.asking {
            self.ratings = ratings;
        }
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
        self.unheard.clear();
        self.rate(bridge);
        self.arrived(&bridge.pc);
        let Some(shelf) = &self.shelf else { return };
        self.ticked.retain(|number| shelf.games.iter().any(|game| game.number == *number));
        if let Some((ask, _)) = &self.form
            && !self.wanted.is_empty()
            && self.wanted.iter().all(|(number, new)| shelf.games.iter().any(|game| game.number == *number && has(game, ask.what()) == new))
        {
            self.form = None;
        }
        self.wanted.clear();
    }

    /// Asks ProtonDB about the games that it has to be asked about, a few at a time, if somebody has turned that on.
    fn rate(&mut self, bridge: &mut Bridge) {
        let Some(shelf) = self.shelf.as_ref().filter(|_| !self.asking && bridge.settings.on(ratings::SHOWN, false)) else { return };
        let numbers = shelf.games.iter().filter(|game| !game.added).map(|game| game.number);
        let mut due = ratings::due(&self.ratings, numbers, bridge.pc.now(), if self.age > 0.0 { self.age } else { ratings::WEEK });
        if due.is_empty() {
            self.age = 0.0;
            return;
        }
        due.truncate(ratings::AT_ONCE);
        self.asking = true;
        self.enough = Stopper::default();
        let enough = self.enough.clone();
        bridge.quietly(
            move |work| ratings::ask(&work.pc, &due, &enough),
            |app, answer| {
                let page = &mut app.pages.gaming;
                page.asking = false;
                if !app.bridge.settings.on(ratings::SHOWN, false) {
                    return; // turned off meanwhile
                }
                let (new, end) = answer.unwrap_or_else(|error| (Ratings::new(), Err(error)));
                page.ratings.extend(new);
                ratings::keep(&app.bridge.pc, &page.ratings);
                match end {
                    Ok(()) => page.rate(&mut app.bridge),
                    Err(why) => (page.unheard, page.age) = (why, 0.0),
                }
            },
        );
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
            (self.form, self.fresh) = (Some((Ask::Tool, tool_form(shelf, &self.chosen(shelf), Some(&id)))), true);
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

    /// The switch for the ratings, and what there is to say about them.
    fn about_ratings(&self, ui: &mut Ui, mut shown: bool) -> Option<Act> {
        self.shelf.as_ref().filter(|shelf| shelf.games.iter().any(|game| !game.added))?;
        let words = match () {
            () if shown && !self.unheard.is_empty() => &self.unheard,
            () if shown && self.asking => &tr!("Asking ProtonDB…"),
            () => {
                &tr!("How well the version for Windows runs on Linux, say players on that website. It gets the number that Steam has for each game.")
            }
        };
        kit::flow(ui, |ui| {
            let changed = kit::tick(ui, &mut shown, &tr!("Show ratings from ProtonDB")).changed();
            kit::note(ui, words);
            changed.then_some(Act::Ratings(shown))
        })
    }

    fn top(&mut self, ui: &mut Ui, free: bool, shown: bool) -> Option<Act> {
        let (look, other) = (worn(ui), self.others.at(self.shelf.is_some()));
        let mut act = None;
        kit::flow(ui, |ui| {
            if button(&rescan()).show_if(ui, free).clicked() {
                act = Some(Act::Look);
            }
            let mut pick = |ui: &mut Ui, title: String, names: Vec<String>, now: usize, make: fn(usize) -> Act| {
                if names.len() < 2 {
                    return;
                }
                kit::together(ui, ("which", &title), |ui| {
                    kit::text(ui, format!("{title}:"));
                    let mut at = now;
                    if kit::choice_if(ui, free, &title, &mut at, &names) {
                        act = Some(make(at));
                    }
                });
            };
            let names = std::iter::once("Steam".into()).chain(self.others.places.iter().map(|place| place.name())).collect();
            pick(ui, tr!("Games of"), names, other.map_or(0, |at| at + 1), Act::Of);
            if let Some(shelf) = self.shelf.as_ref().filter(|_| other.is_none()) {
                let now = shelf.places.iter().position(|place| *place == shelf.place).unwrap_or(0);
                pick(ui, tr!("Installed as"), shelf.place_names.clone(), now, Act::Place);
                let now = shelf.accounts.iter().position(|one| Some(one.number) == shelf.account).unwrap_or(0);
                pick(ui, tr!("Account"), shelf.accounts.iter().map(|one| one.name.clone()).collect(), now, Act::Account);
            }
            if if other.is_some() { self.others.has_games() } else { self.shelf.is_some() } {
                kit::entry(ui, Id::unique("games to find"), &mut self.filter, &tr!("Find a game"), look.px(240.0));
            }
        });
        if other.is_some() {
            kit::dim(ui, self.others.status());
            return act.or(self.fetching(ui, free));
        }
        kit::dim(ui, self.status());
        let act = act.or(self.about_ratings(ui, shown)).or(self.fetching(ui, free));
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
        let own = || match self.others.place(self.shelf.is_some()) {
            Some(place) => homes.iter().position(|(home, _)| home.user == place.user && home.boxed == place.boxed),
            None => self.shelf.as_ref().and_then(|shelf| homes.iter().position(|(home, _)| home.steam.as_ref() == Some(&shelf.place))),
        };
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
                    if kit::choice_if(ui, free, &title, &mut at, &names) {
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
                press(ui, button(&tr!("Launch options…")).main(), any && free, Act::Fill(Ask::Options));
                press(ui, button("Gamescope…"), any && free, Act::Fill(Ask::Gamescope));
                press(ui, button(&tr!("Compatibility tool…")), any && free && !shelf.no_tools, Act::Fill(Ask::Tool));
                press(ui, button("Protontricks…"), self.ticked.len() == 1 && free, Act::Tricks);
                press(ui, button("SteamTinkerLaunch…"), self.ticked.len() == 1 && free, Act::Tinker);
                if self.last.is_some() {
                    press(ui, button(&tr!("Undo the last change…")), free, Act::Undo);
                }
            },
        );
        act.get()
    }

    fn list(&mut self, ui: &mut Ui, shown: bool) -> Option<Act> {
        let look = worn(ui);
        let shelf = self.shelf.take()?;
        let mut act = None;
        let games = self.fitting(&shelf);
        if games.is_empty() && !shelf.games.is_empty() {
            kit::dim(ui, nothing_fits());
        }
        let picture = look.px(ICON);
        for game in games {
            ui.push_id(game.number, |ui| {
                let mut words = |ui: &mut Ui| {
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
                };
                if game.added {
                    return words(ui); // the website doesn't know it
                }
                let rating = self.ratings.get(&game.number).filter(|_| shown);
                kit::two_ends(ui, "game", look.px(260.0), words, |ui| {
                    if button("ProtonDB").small().name(&tr!("Open the page of {name} on ProtonDB", name = game.name)).show(ui).clicked() {
                        act = Some(Act::Page(game.number));
                    }
                    if let Some(rating) = rating {
                        rated(ui, rating);
                    }
                });
            });
            ui.add_space(look.px(8.0));
        }
        self.shelf = Some(shelf);
        act
    }

    // ---------- doing ----------

    fn act(&mut self, bridge: &mut Bridge, act: Act) {
        match act {
            Act::Look => {
                self.text.clear();
                self.age = ratings::HOUR;
                return self.look(bridge);
            }
            Act::Of(at) => {
                (self.home, self.form) = (None, None);
                self.text.clear();
                return self.others.choose(bridge, at.checked_sub(1));
            }
            Act::Other(act) => return self.others.act(bridge, act, &self.filter),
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
            Act::Page(number) => return bridge.open(ratings::page(number)),
            Act::Ratings(on) => {
                bridge.settings.turn(ratings::SHOWN, on);
                self.unheard.clear();
                if !on {
                    self.enough.stop();
                    self.ratings.clear();
                    ratings::forget(&bridge.pc);
                }
                return self.rate(bridge);
            }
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
            Act::Fill(ask) => {
                let games = self.chosen(shelf);
                let form = match ask {
                    Ask::Options => options_form(&games),
                    Ask::Tool => tool_form(shelf, &games, None),
                    Ask::Gamescope => gamescope_form(&self.scope, &games, bridge.system.pm),
                };
                (self.form, self.fresh) = (Some((ask, form)), true);
                self.text.clear();
            }
            Act::Tricks => {
                if let [game] = self.chosen(shelf)[..] {
                    let (number, name, home) = (game.number, game.name.clone(), shelf.place.home.clone());
                    bridge.later(move |app| {
                        app.pages.tricks.show_game(number, &name, &home);
                        app.go_to("WINETRICKS");
                    });
                }
            }
            Act::Tinker => {
                if let [game] = self.chosen(shelf)[..] {
                    let (number, name, home, account) = (game.number, game.name.clone(), shelf.place.home.clone(), shelf.account);
                    bridge.later(move |app| {
                        app.pages.tinker.show_game(number, &name, home, account);
                        app.go_to("STEAMTINKERLAUNCH");
                    });
                }
            }
            Act::Look | Act::Of(_) | Act::Other(_) | Act::Tool(_) | Act::For(_) | Act::Fetch | Act::Web | Act::Page(_) | Act::Ratings(_) => {}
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
    fn plan(&self, pm: Pm) -> Option<Result<Plan, String>> {
        let (shelf, (ask, form)) = (self.shelf.as_ref()?, self.form.as_ref()?);
        let games = self.chosen(shelf);
        if games.is_empty() {
            return Some(Err(tr!("Tick the games that you want to change.")));
        }
        Some(match ask {
            Ask::Options => {
                let how = match form.value("how") {
                    ADD => How::Add,
                    CLEAR => How::Clear,
                    _ => How::Replace,
                };
                Plan::options(shelf, &games, how, form.value("options"))
            }
            Ask::Tool => Plan::tool(shelf, &games, form.value("tool")),
            Ask::Gamescope if form.value("how") == WITHOUT => Plan::gamescope(shelf, &games, None, &self.scope),
            Ask::Gamescope => match absent(&self.scope, pm) {
                Some(why) => Err(why),
                None => wish(form).words(&self.scope).and_then(|words| Plan::gamescope(shelf, &games, Some(&words), &self.scope)),
            },
        })
    }

    fn filled(&mut self, bridge: &mut Bridge) {
        match (self.plan(bridge.system.pm), &mut self.form) {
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
            Some(id) => gametools::from_flathub(&work.pc, item, id).map(|fix| Next::Install(Box::new(fix))),
            None => ask::look(&work.pc, item, &to).map(|offer| {
                let there = gametools::have(&to, item);
                let same = there.iter().any(|one| offer.release.is(item, one));
                if same { Next::Same(offer) } else { Next::Download(offer) }
            }),
        };
        bridge.start(Doing::doing(tr!("Looking for {name}", name = item.name)), work, move |app, result| {
            let (fix, release) = match result.and_then(|found| found) {
                Ok(Next::Install(fix)) => (*fix, None),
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

impl Gaming {
    fn show_others(&mut self, ui: &mut Ui, bridge: &mut Bridge, free: bool) {
        let (mut above, mut below, mut done) = (None, None, None);
        let listed = self.others.has_games();
        let this = std::cell::RefCell::new(&mut *self);
        let mut low = |ui: &mut Ui| {
            let page = this.borrow();
            below = page.others.low(ui, free, &page.filter);
        };
        sections(
            ui,
            "gaming",
            |ui| {
                let mut page = this.borrow_mut();
                above = page.top(ui, free, false);
                done = page.others.form(ui, free);
            },
            if listed { Some(&mut low) } else { None },
            |ui| {
                let page = &mut **this.borrow_mut();
                page.others.list(ui, bridge, &page.filter);
            },
        );
        if let Some(done) = done {
            self.others.filled(bridge, done);
        }
        if let Some(act) = above.or(below.map(Act::Other)) {
            self.act(bridge, act);
        }
    }
}

/// What there is to do for a tool.
enum Next {
    Install(Box<Fix>),
    Download(Offer),
    Same(Offer),
}

impl Page for Gaming {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let free = bridge.free() && !self.looking && !self.others.looking();
        let look = worn(ui);
        if self.others.at(self.shelf.is_some()).is_some() && self.looked {
            return self.show_others(ui, bridge, free);
        }
        if let Some(shelf) = &self.shelf {
            let names = shelf.games.iter().map(|game| game.icon.as_str());
            self.icons.read(ui.ctx(), bridge, look.px(ICON), names, |app| &mut app.pages.gaming.icons);
        }
        let shown = bridge.settings.on(ratings::SHOWN, false);
        let (mut above, mut below, mut inside, mut done) = (None, None, None, None);
        let listed = self.shelf.as_ref().is_some_and(|shelf| !shelf.games.is_empty());
        let this = std::cell::RefCell::new(&mut *self);
        let mut low = |ui: &mut Ui| below = this.borrow().low(ui, free);
        sections(
            ui,
            "gaming",
            |ui| {
                let mut page = this.borrow_mut();
                above = page.top(ui, free, shown);
                let fresh = std::mem::take(&mut page.fresh);
                if let Some((_, form)) = &mut page.form {
                    ui.add_space(look.px(4.0));
                    done = form.show(ui, free, fresh);
                }
            },
            if listed { Some(&mut low) } else { None },
            |ui| inside = this.borrow_mut().list(ui, shown),
        );
        match done {
            Some(true) => self.filled(bridge),
            Some(false) => self.form = None,
            None => {}
        }
        if let Some(act) = above.or(below).or(inside) {
            self.act(bridge, act);
        }
    }

    /// Steam can have got other games since the last time.
    fn opened(&mut self, bridge: &mut Bridge) {
        self.look(bridge);
    }
}
