// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Game saves, a view of the page Gaming: copies of what the games of Steam keep for the player, and the way back.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use crew::cleanup::shown;
use crew::pc::Stopper;
use crew::saves::{self, Copy, KEPT, State};
use crew::steam::library::playing;
use crew::step::{Fix, Job, ended, job};
use crew::text::{date, human};
use crew::{tr, trn};

use super::Pages;
use crate::bridge::Bridge;
use crate::picker::Wanted;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide};

pub type Saves = ListPage<Games>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Place,
    Save,
    All,
    Files,
    Back,
    Open,
}

/// A game with saves, with copies of them, or with both.
#[derive(Clone)]
pub struct Item {
    id: String,
    name: String,
    copies: Vec<Copy>,
}

/// What there is to copy, for the question about all of them.
#[derive(Default)]
pub struct Seen {
    place: Option<PathBuf>,
    due: usize,
    size: u64,
    large: Vec<String>,
}

#[derive(Default)]
pub struct Games {
    seen: Seen,
}

/// open: the numbers of the games that run. away: the drive with the copies isn't connected, so nobody knows which there are.
fn line(game: &saves::Game, copies: Vec<Copy>, open: &[u32], away: bool) -> Thing<Games> {
    let state = saves::state(game, &copies, open);
    // the one that has the files as they are now needn't be the newest one
    let told = saves::same(game, &copies).or(copies.first());
    let last = match (state, told) {
        _ if away => tr!("not known"),
        (State::Same, Some(copy)) => copy.day.clone(),
        (_, Some(copy)) => tr!("{day}, older", day = copy.day),
        _ => tr!("none"),
    };
    let mut more = vec![];
    if !game.files.is_empty() {
        let folders = game.folders().iter().take(6).cloned().collect::<Vec<_>>().join(", ");
        more.push(trn!("{n} file: {folders}", "{n} files: {folders}", game.files.len(), folders));
    }
    if game.linked {
        more.push(tr!(
            "What it saves in its Windows data goes to another folder through a link, as SteamTinkerLaunch can set it up. That isn't copied."
        ));
    } else if game.own {
        more.push(tr!(
            "In its Windows data, folders such as Documents are your own ones, as Wine sets them up. There, only a folder with the name of the game is copied."
        ));
    }
    more.push(if game.second {
        tr!("The game is in another library now and has a folder there. This one is from before.")
    } else if game.cloud {
        tr!("Steam Cloud has taken files of it from this PC, too.")
    } else {
        tr!("Steam Cloud has nothing of it from this PC, so a copy here can be the only one.")
    });
    if let Some(without) = told.map(|copy| copy.without).filter(|n| *n > 0) {
        more.push(trn!(
            "{n} file couldn't be read, so the last copy isn't complete.",
            "{n} files couldn't be read, so the last copy isn't complete.",
            without
        ));
    }
    if !game.installed {
        more.push(tr!("The game isn't installed any more. Its files are in the folder that Proton has made for it."));
    }
    match state {
        State::Large => more.push(tr!("That is a lot for saves. There can be mods or downloads in it, so it is only copied when you choose it.")),
        State::TooMany => more.push(tr!("There are too many files for saves alone. The page Backups can copy the whole folder.")),
        State::Open => {
            let name = saves::runs(game, open).unwrap_or(&game.name);
            more.push(tr!("{name} is running. Close it first, so that its saves are complete.", name));
        }
        _ => {}
    }
    if copies.len() > 1 {
        more.push(tr!("Copies: {days}", days = copies.iter().map(|copy| &copy.day[..16.min(copy.day.len())]).collect::<Vec<_>>().join(", ")));
    }
    let mut can = vec![Act::Files];
    if state != State::TooMany {
        can.push(Act::Save);
    }
    if !copies.is_empty() {
        can.extend([Act::Back, Act::Open]);
    }
    let changed = game.newest().map(|at| date(at as f64, "%Y-%m-%d %H:%M")).unwrap_or_default();
    let whole = state == State::Same && !game.linked && !game.own && told.is_none_or(|copy| copy.without == 0);
    let item = Item { id: game.id.clone(), name: game.title(), copies };
    let shade = if whole { Shade::Plain } else { Shade::Warn };
    Thing::new(&game.id, [game.title(), human(game.size()), changed, last]).shade(shade).more(more.join("\n")).can(item, can)
}

/// A step of this page.
fn step(title: String, note: String, stop: Stopper, work: Job) -> Fix {
    Fix { record: "tool".into(), group: String::new(), stop: Some(stop), ..Fix::own("game-saves-page", title, note, work) }
}

impl Games {
    /// Lets the user choose the folder. Nothing is copied by that.
    fn choose(bridge: &mut Bridge) {
        let user = bridge.pc.home.file_name().map(PathBuf::from).unwrap_or_default();
        let places = [bridge.pc.path("/run/media").join(&user), bridge.pc.path("/media").join(&user), bridge.pc.path("/mnt")];
        let start = places.into_iter().find(|p| p.is_dir()).unwrap_or(bridge.pc.home.clone());
        bridge.pick(&tr!("Put the copies of the saves into this folder"), Wanted::Folder, &start, |app, folder| {
            let note = tr!("The copies get a folder of their own there. What is in it already stays.");
            let title = tr!("Keep the copies of game saves in {path}", path = shown(&app.bridge.pc, &folder));
            let work = job(move |pc, emit| match saves::set_place(pc, &folder) {
                Ok(()) => ended::DONE,
                Err(why) => {
                    emit.line(&why);
                    ended::FAILED
                }
            });
            let fix = Fix { free: true, stop: None, record: String::new(), ..step(title, note, Stopper::default(), work) };
            app.pages.saves.run(&mut app.bridge, fix);
        });
    }
}

impl Tool for Games {
    type Act = Act;
    type Item = Item;
    type Seen = Seen;

    fn page(pages: &mut Pages) -> &mut Saves {
        &mut pages.saves
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Game saves"),
            columns: vec![
                (tr!("Game"), Wide::Rest(200.0)),
                (tr!("Size"), Wide::Fixed(100.0)),
                (tr!("Last changed"), Wide::Fixed(160.0)),
                (tr!("Last copy"), Wide::Rest(190.0)),
            ],
            lead: tr!(
                "Saves and settings of your games in Steam, also of those that run with Proton. Many games have no copy of them in the cloud. The page Schedule can copy them by itself."
            ),
            find: tr!("Find a game"),
            buttons: vec![
                Button::always(Act::Place, tr!("Choose the folder for copies…")),
                Button::line(Act::Save, tr!("Back up now…")),
                Button::line(Act::Back, tr!("Bring saves back…")),
                Button::line(Act::Files, tr!("Show the files")),
                Button::line(Act::Open, tr!("Open the copies")),
                Button::sometimes(Act::All, tr!("Back up all…")),
            ],
        }
    }

    fn read(&self) -> Read<Games> {
        Box::new(|work, _| {
            let pc = &work.pc;
            let place = saves::place(pc);
            let away = place.as_ref().and_then(|place| saves::absent(pc, place));
            let there = place.clone().filter(|_| away.is_none());
            let (games, open) = (saves::look(pc, &|| work.stopped()), playing(pc));
            let (mut things, mut none, mut seen) = (vec![], vec![], Seen { place: place.clone(), ..Seen::default() });
            let mut listed = HashSet::new();
            for game in &games {
                let copies = there.as_ref().map(|place| saves::copies(place, game)).unwrap_or_default();
                let state = saves::state(game, &copies, &open);
                match state {
                    State::Nothing if copies.is_empty() && !game.linked => {
                        if game.installed {
                            none.push(game.name.clone());
                        }
                        continue;
                    }
                    State::Due => (seen.due, seen.size) = (seen.due + 1, seen.size + game.size()),
                    State::Large => seen.large.push(game.name.clone()),
                    _ => {}
                }
                listed.extend(copies.iter().map(|copy| copy.file.clone()));
                things.push(line(game, copies, &open, place.is_some() && there.is_none()));
            }
            // those of another PC, or of a game that is gone with all its files
            for mut copies in there.as_ref().map(|place| saves::list(place)).unwrap_or_default() {
                copies.retain(|copy| !listed.contains(&copy.file));
                if let Some(copy) = copies.first() {
                    let cells = [copy.name.clone(), String::new(), String::new(), copy.day.clone()];
                    let other = games.iter().any(|game| game.number == copy.number && game.installed);
                    let more = if other {
                        tr!("These copies were made of this game in another Steam or library. They can go into the one that is here.")
                    } else {
                        tr!("It has copies, but isn't on this PC. Install it in Steam and start it once. Then you can bring its saves back.")
                    };
                    // a game above can have the same number
                    let key = copy.file.parent().unwrap_or(&copy.file).to_string_lossy().into_owned();
                    let item = Item { id: copy.id.clone(), name: copy.name.clone(), copies };
                    things.push(Thing::new(key, cells).more(more).can(item, vec![Act::Back, Act::Open]));
                }
            }
            let mut note = vec![match (&place, away) {
                (_, Some(why)) => why,
                (Some(place), None) => {
                    tr!(
                        "The copies are in {path}. Of each game, the last {n} stay, and one of each month for a year.",
                        path = shown(pc, place),
                        n = KEPT
                    )
                }
                (None, None) => tr!("Choose a folder for the copies first, best on another drive."),
            }];
            if things.is_empty() {
                note.push(tr!("No saves were found."));
            }
            if !none.is_empty() {
                let names = none.iter().take(8).cloned().collect::<Vec<_>>().join(", ");
                let more = if none.len() > 8 { " …" } else { "" };
                note.push(tr!(
                    "Nothing was found for: {names}. They can keep their saves online, or in a place that isn't known here.",
                    names = names + more
                ));
            }
            let can = if seen.due > 0 && there.is_some() { vec![Act::All] } else { vec![] };
            Ok(Found { things, note: note.join(" "), can, seen, ..Found::default() })
        })
    }

    fn took(&mut self, seen: Seen) {
        self.seen = seen;
    }

    fn press(&mut self, act: Act, item: Option<&Item>, _list: &List<Games>, bridge: &mut Bridge) -> Next {
        let stopper = Stopper::default();
        let stop = stopper.clone();
        match (act, item) {
            (Act::Place, _) => Games::choose(bridge),
            (Act::Files, Some(item)) => {
                let (id, title) = (item.id.clone(), tr!("Files of {name}", name = item.name));
                let work = job(move |pc, emit| {
                    let Some(game) = saves::one(pc, &id, &|| stopper.stopped()) else {
                        emit.line(&tr!("It isn't there any more."));
                        return ended::FAILED;
                    };
                    for file in game.files.iter().take(500) {
                        emit.line(&format!("{}  {}  {}", shown(pc, &game.path(file)), human(file.size), date(file.time as f64, "%Y-%m-%d %H:%M")));
                    }
                    if game.files.len() > 500 {
                        emit.line(&trn!("and {n} more", "and {n} more", game.files.len() - 500));
                    }
                    ended::DONE
                });
                return Fix { free: true, record: String::new(), ..step(title, String::new(), stop, work) }.into();
            }
            (Act::Save | Act::All, _) if self.seen.place.is_none() => {
                return Next::Say(tr!("Choose a folder for the copies first, best on another drive."));
            }
            (Act::Save, Some(item)) => {
                let Some(place) = self.seen.place.clone() else { return Next::Nothing };
                let (id, title) = (item.id.clone(), tr!("Back up the saves of {name}", name = item.name));
                let note = tr!("The copy goes to {path}. The files of the game stay as they are.", path = shown(&bridge.pc, &place));
                let work: Job = Arc::new(move |pc, emit| saves::back_up(pc, &place, &id, emit, &stopper));
                return step(title, note, stop, work).into();
            }
            (Act::All, _) => {
                let Some(place) = self.seen.place.clone() else { return Next::Nothing };
                let mut note = vec![trn!(
                    "The saves of {n} game have changed or have no copy yet: {size}. The copies go to {path}.",
                    "The saves of {n} games have changed or have no copy yet: {size}. The copies go to {path}.",
                    self.seen.due,
                    size = human(self.seen.size),
                    path = shown(&bridge.pc, &place)
                )];
                if !self.seen.large.is_empty() {
                    note.push(tr!("Left out, because there is so much: {names}", names = self.seen.large.join(", ")));
                }
                let work: Job = Arc::new(move |pc, emit| saves::run_all(pc, emit, &stopper));
                return step(tr!("Back up your game saves"), note.join("\n"), stop, work).into();
            }
            (Act::Back, Some(item)) => {
                let days = item.copies.iter().map(|copy| (copy.day.clone(), copy.day.clone())).collect();
                let title = tr!("Bring the saves of {name} back", name = item.name);
                return Next::Fill(Form::new(title, tr!("Go on"), vec![Field::choice("day", tr!("As they were on"), days)]));
            }
            (Act::Open, Some(item)) => {
                if let Some(folder) = item.copies.first().and_then(|copy| copy.file.parent()) {
                    bridge.open(folder);
                }
            }
            _ => {}
        }
        Next::Nothing
    }

    fn filled(&mut self, act: Act, item: Option<&Item>, form: &Form) -> Next {
        let (Act::Back, Some(item), Some(place)) = (act, item, self.seen.place.clone()) else { return Next::Nothing };
        let Some(copy) = item.copies.iter().find(|copy| copy.day == form.value("day")).cloned() else { return Next::Nothing };
        Fix { record: "tool".into(), group: String::new(), ..saves::bring_back(&place, &copy, &item.name) }.into()
    }
}
