// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Photos: what pictures tell about whoever took them, and taking that out before they are shared.

use std::path::PathBuf;
use std::sync::Arc;

use crew::cleanup::{shown, user_place};
use crew::pc::{Pc, Stopper};
use crew::photos::{self, Picture, Told};
use crew::step::{self, Fix, ended, job};
use crew::text::{capital, human};
use crew::{tr, trn};

use super::Pages;
use crate::app::App;
use crate::bridge::{Bridge, Work};
use crate::picker::Wanted;
use crate::tools::{Button, Face, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide};

pub type Photos = ListPage<Album>;

/// More of them make the list hard to look through.
const MOST: usize = 2000;
const ENDINGS: &[&str] = &["jpg", "jpeg", "png", "webp", "heic", "heif", "avif"];

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    File,
    Folder,
    Clean,
    CleanAll,
    Off,
    Empty,
}

#[derive(Default)]
pub struct Album {
    files: Arc<Vec<PathBuf>>,
    /// There were more in a folder than fit into the list.
    more: bool,
}

/// What a picture tells, the worst first.
fn words(told: &Told) -> Vec<String> {
    let mut all = vec![];
    if told.place.is_some() {
        all.push(tr!("where it was taken"));
    }
    if told.owner {
        all.push(tr!("owner or serial number"));
    }
    if !told.camera.is_empty() {
        all.push(told.camera.clone());
    }
    if !told.taken.is_empty() {
        all.push(tr!("when it was taken"));
    }
    if told.other && all.is_empty() {
        all.push(tr!("other hidden data"));
    }
    all
}

fn line(pc: &Pc, p: &Picture) -> Thing<Album> {
    let place = shown(pc, &p.path);
    let name = p.path.file_name().map(|name| shown(pc, name.as_ref())).unwrap_or_default();
    let cells = |says: String| [name.clone(), capital(&says), human(p.size)];
    let Some(told) = &p.told else {
        let more = tr!("{place}\nIt can't be read, is damaged, or isn't a JPEG, PNG, WebP, HEIC or AVIF picture.", place);
        return Thing::new(&place, cells(tr!("can't be cleaned here")))
            .group(tr!("Can't be cleaned here"))
            .shade(Shade::Dim)
            .more(more)
            .can(p.clone(), [Act::Off]);
    };
    if told.nothing() {
        return Thing::new(&place, cells(tr!("nothing hidden"))).group(tr!("Tell nothing about you")).more(&place).can(p.clone(), [Act::Off]);
    }
    let mut more = vec![place.clone()];
    if let Some((north, east)) = told.place.filter(|place| *place != (0.0, 0.0)) {
        more.push(tr!("Taken at {place}", place = format!("{north:.5}, {east:.5}")));
    }
    if !told.taken.is_empty() {
        more.push(tr!("Taken on {date}", date = told.taken));
    }
    Thing::new(&place, cells(words(told).join(", ")))
        .group(tr!("Tell something about you"))
        .shade(if told.place.is_some() { Shade::Warn } else { Shade::Plain })
        .more(more.join("\n"))
        .can(p.clone(), [Act::Clean, Act::Off])
}

fn clean(pc: &Pc, all: Vec<PathBuf>) -> Next {
    let title = match &all[..] {
        [one] => tr!("Clean {name}", name = shown(pc, one)),
        _ => trn!("Clean {n} picture", "Clean {n} pictures", all.len()),
    };
    let list = all.iter().map(|path| format!("  {}\n", shown(pc, path))).collect::<String>();
    let note = list
        + &tr!(
            "A copy without the hidden data takes the place of each one. The old one goes into the Trash, and still tells everything until you empty it. The picture itself stays exactly the same; only a short film or extra brightness (HDR) that some phones add is lost."
        );
    let stopper = Stopper::default();
    let stop = stopper.clone();
    let work = job(move |pc, emit| {
        let (mut failed, mut done) = (0, 0);
        for path in &all {
            if stopper.stopped() {
                return ended::STOPPED;
            }
            match photos::clean(pc, path) {
                Ok(true) => done += 1,
                Ok(false) => emit.line(&format!("{}: {}", shown(pc, path), tr!("there was nothing to take out"))),
                Err(why) => {
                    failed += 1;
                    emit.line(&format!("{}: {why}", shown(pc, path)));
                }
            }
        }
        emit.line(&trn!("{n} picture is clean now.", "{n} pictures are clean now.", done));
        step::of_many(failed, all.len())
    });
    Fix { record: "tool".into(), group: String::new(), partly: step::in_part(), stop: Some(stop), ..Fix::own("photos", title, note, work) }.into()
}

fn add(app: &mut App, found: photos::InFolder) {
    let page = &mut app.pages.photos;
    let mut said = vec![];
    if found.all.is_empty() {
        said.push(tr!("There are no pictures in this folder."));
    }
    if found.closed > 0 {
        said.push(trn!(
            "{n} folder can't be read, so it isn't known what is in it.",
            "{n} folders can't be read, so it isn't known what is in them.",
            found.closed
        ));
    }
    page.tool.add(found.all, found.more);
    page.reload(&mut app.bridge);
    // also in place of "Looking for pictures…", so that what the list says about itself can be seen
    page.say(said.join(" "));
}

impl Album {
    fn add(&mut self, new: Vec<PathBuf>, more: bool) {
        let mut all = self.files.to_vec();
        for path in new {
            if !all.contains(&path) {
                all.push(path);
            }
        }
        self.more = more || all.len() > MOST;
        all.truncate(MOST);
        self.files = Arc::new(all);
    }
}

impl Tool for Album {
    type Act = Act;
    type Item = Picture;
    type Seen = ();

    fn page(pages: &mut Pages) -> &mut Photos {
        &mut pages.photos
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Photos"),
            columns: vec![(tr!("Picture"), Wide::Rest(230.0)), (tr!("What it tells"), Wide::Rest(330.0)), (tr!("Size"), Wide::Fixed(90.0))],
            lead: tr!(
                "Pictures often tell where and when they were taken, and with which phone. Add those that you want to share, and take that out first."
            ),
            find: tr!("Find in the list"),
            buttons: vec![
                Button::always(Act::File, tr!("Add a picture…")),
                Button::always(Act::Folder, tr!("Add a folder…")),
                Button::line(Act::Clean, tr!("Clean it…")),
                Button::sometimes(Act::CleanAll, tr!("Clean all in the list…")),
                Button::line(Act::Off, tr!("Take off the list")),
                Button::sometimes(Act::Empty, tr!("Empty the list")),
            ],
        }
    }

    fn read(&self) -> Read<Album> {
        let (files, more) = (self.files.clone(), self.more);
        Box::new(move |work, _| {
            let pictures: Vec<Picture> =
                files.iter().filter(|path| path.symlink_metadata().is_ok()).take_while(|_| !work.stopped()).map(|path| photos::look(path)).collect();
            let mut can = vec![];
            if !pictures.is_empty() {
                can.push(Act::Empty);
            }
            if pictures.iter().any(|p| p.told.as_ref().is_some_and(|told| !told.nothing())) {
                can.push(Act::CleanAll);
            }
            let mut things: Vec<Thing<Album>> = pictures.iter().map(|p| line(&work.pc, p)).collect();
            let rank = |p: &Picture| p.told.as_ref().map_or(2, |told| u8::from(told.nothing()));
            let mut order: Vec<u8> = pictures.iter().map(rank).collect();
            // those that tell something stand on top
            let mut both: Vec<(u8, Thing<Album>)> = order.drain(..).zip(things.drain(..)).collect();
            both.sort_by_key(|(rank, _)| *rank);
            let note = match () {
                () if pictures.is_empty() => tr!("The list is empty. Nothing is looked at before you add it."),
                () if more => tr!("There are more pictures in that folder. The list holds {n}.", n = MOST),
                () => String::new(),
            };
            Ok(Found { things: both.into_iter().map(|(_, thing)| thing).collect(), note, can, ..Found::default() })
        })
    }

    fn press(&mut self, act: Act, item: Option<&Picture>, list: &List<Album>, bridge: &mut Bridge) -> Next {
        match (act, item) {
            (Act::File | Act::Folder, _) => {
                let start = user_place(&bridge.pc, "PICTURES", "Pictures");
                let start = if start.is_dir() { start } else { bridge.pc.home.clone() };
                let folder = act == Act::Folder;
                let wanted = if folder { Wanted::Folder } else { Wanted::File(ENDINGS) };
                bridge.pick(&if folder { tr!("Add this folder") } else { tr!("Add this picture") }, wanted, &start, move |app, path| {
                    if folder {
                        // a big one takes a moment
                        app.pages.photos.say(tr!("Looking for pictures in this folder…"));
                        let look = move |_: &Work| photos::in_folder(&path, MOST);
                        app.bridge.aside(look, |app, found| match found {
                            Ok(found) => add(app, found),
                            Err(why) => app.pages.photos.say(why),
                        });
                    } else {
                        add(app, photos::InFolder { all: vec![path], ..photos::InFolder::default() });
                    }
                });
                Next::Nothing
            }
            (Act::Clean, Some(p)) => clean(&bridge.pc, vec![p.path.clone()]),
            (Act::CleanAll, _) => {
                let tells = |p: &&Picture| p.told.as_ref().is_some_and(|told| !told.nothing());
                match list.shown().filter(tells).map(|p| p.path.clone()).collect::<Vec<_>>() {
                    all if all.is_empty() => Next::Say(tr!("None of them is in the list right now.")),
                    all => clean(&bridge.pc, all),
                }
            }
            (Act::Off | Act::Empty, _) => {
                let gone = item.map(|p| p.path.clone()).filter(|_| act == Act::Off);
                self.files = Arc::new(self.files.iter().filter(|path| gone.is_some() && Some(*path) != gone.as_ref()).cloned().collect());
                self.more = false;
                Next::Again
            }
            _ => Next::Nothing,
        }
    }
}
