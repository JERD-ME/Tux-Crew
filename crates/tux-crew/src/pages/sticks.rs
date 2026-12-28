// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Writing an image to a USB stick, a view of the page Drives.

use std::path::Path;
use std::time::Duration;

use crew::cleanup::{shown, user_folder};
use crew::sticks::{self, Image, Row};
use crew::text::human;
use crew::tr;

use super::Pages;
use crate::app::App;
use crate::bridge::{Bridge, Work};
use crate::picker::Wanted;
use crate::tools::{Button, Face, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide};

pub type Sticks = ListPage<Writer>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Image,
    Check,
    Write,
}

#[derive(Default)]
pub struct Writer {
    image: Option<Image>,
}

/// Looks at this file, and takes it as the image if it can be one.
pub fn take(app: &mut App, path: &Path) {
    let path = path.to_path_buf();
    app.bridge.aside(
        move |_: &Work| sticks::image(&path),
        |app, looked| {
            let page = &mut app.pages.sticks;
            match looked.and_then(|r| r) {
                Ok(image) => {
                    page.tool.image = Some(image);
                    page.reload(&mut app.bridge);
                }
                Err(why) => page.say(why),
            }
        },
    );
}

fn line(row: &Row, ready: bool) -> Thing<Writer> {
    let holds = if row.no.is_empty() { row.holds.join("; ") } else { row.no.clone() };
    let more = [&row.holds[..], &row.cautions[..], std::slice::from_ref(&row.no)].concat();
    let more: Vec<String> = more.into_iter().filter(|text| !text.is_empty()).collect();
    let shade = match () {
        () if !row.no.is_empty() => Shade::Dim,
        () if !row.cautions.is_empty() => Shade::Warn,
        () => Shade::Plain,
    };
    let can = if ready && row.no.is_empty() { vec![Act::Write] } else { vec![] };
    Thing::new(&row.stick.mark, [row.name(), human(row.stick.size), holds]).shade(shade).more(more.join("\n")).can(row.clone(), can)
}

impl Tool for Writer {
    type Act = Act;
    type Item = Row;
    type Seen = ();
    const EVERY: Option<Duration> = Some(Duration::from_secs(3)); // a stick that was just plugged in appears by itself

    fn page(pages: &mut Pages) -> &mut Sticks {
        &mut pages.sticks
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("USB sticks"),
            columns: vec![(tr!("Drive"), Wide::Rest(230.0)), (tr!("Size"), Wide::Fixed(90.0)), (tr!("What is on it"), Wide::Rest(320.0))],
            lead: tr!(
                "Makes a stick that a PC can start a Linux system from. Choose the image that you have downloaded, then the drive, then write it. Only what is plugged in is listed, never a drive that is built in."
            ),
            find: String::new(),
            buttons: vec![
                Button::always(Act::Image, tr!("Choose the image…")),
                Button::sometimes(Act::Check, tr!("Check the image…"))
                    .tip(tr!("Is it what its maker has put online? Compares a file with its checksum or signature.")),
                Button::line(Act::Write, tr!("Erase and write…")),
            ],
        }
    }

    fn read(&self) -> Read<Writer> {
        let image = self.image.clone();
        Box::new(move |work, _| {
            let pc = &work.pc;
            let rows = sticks::read(pc);
            let mut note = match &image {
                None => tr!("No image is chosen yet. It is a file that ends with .iso or .img."),
                Some(image) => tr!("The image: {file}, {size}.", file = shown(pc, &image.path), size = human(image.size)),
            };
            if rows.is_empty() {
                note += " ";
                note += &tr!("No USB stick or memory card is plugged in.");
            }
            let can = if image.is_some() { vec![Act::Check] } else { vec![] };
            Ok(Found { things: rows.iter().map(|row| line(row, image.is_some())).collect(), note, can, ..Found::default() })
        })
    }

    fn press(&mut self, act: Act, item: Option<&Row>, _: &List<Writer>, bridge: &mut Bridge) -> Next {
        match (act, item, &self.image) {
            (Act::Image, ..) => {
                let downloads = bridge.pc.home.join(user_folder(&bridge.pc, "DOWNLOAD", "Downloads"));
                let place = if downloads.is_dir() { downloads } else { bridge.pc.home.clone() };
                bridge.pick(&tr!("Choose this image"), Wanted::File(&["iso", "img", "raw"]), &place, |app, path| take(app, &path));
                Next::Nothing
            }
            (Act::Check, _, Some(image)) => {
                let path = image.path.clone();
                bridge.later(move |app| {
                    app.go_to("VIRUS SCAN");
                    super::virus::check_this(app, path);
                });
                Next::Nothing
            }
            (Act::Write, Some(row), Some(image)) => {
                let (chosen, path) = (row.stick.mark.clone(), image.path.clone());
                Next::Later(Box::new(move |pc| {
                    // as they are now: the image can still have been growing, and somebody can have used the stick
                    let image = sticks::image(&path)?;
                    let gone = || tr!("This drive isn't there any more, or another one is in its place.");
                    let row = sticks::read(pc).into_iter().find(|row| row.stick.mark == chosen).ok_or_else(gone)?;
                    sticks::write(pc, &image, &row)
                }))
            }
            _ => Next::Nothing,
        }
    }

    fn after(app: &mut App) {
        super::drives::forget_others(app, "WRITE A USB STICK");
    }
}
