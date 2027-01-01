// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Recover files, a view of the page Drives: deleted files with PhotoRec, and lost partitions with TestDisk.

use std::path::PathBuf;

use crew::drives::{self, Block};
use crew::recover::{self, All, EVERYTHING, Lost, Place};
use crew::system::Pm;
use crew::text::human;
use crew::{tr, trn};

use super::Pages;
use crate::app::App;
use crate::bridge::Bridge;
use crate::picker::Wanted;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Missing, Next, Read, Shade, Thing, Tool, Wide, install_hint};

pub type RecoverFiles = ListPage<Searches>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Files,
    Image,
    Partitions,
    PutBack,
}

#[derive(Clone)]
pub enum Row {
    Drive(Block),
    Lost(Lost),
}

#[derive(Default)]
pub struct Searches {
    lost: All,
    /// How to get TestDisk, if it isn't there.
    testdisk: Option<String>,
}

/// What can be ticked, and whether it is at first.
fn kinds() -> [(&'static str, String, bool); 7] {
    [
        ("pictures", tr!("Pictures: JPG, PNG, GIF, RAW… (HEIC and WebP come with the videos)"), true),
        ("videos", tr!("Videos: MP4, MKV, AVI…"), true),
        ("music", tr!("Music and sound: MP3, FLAC, OGG…"), true),
        ("documents", tr!("Documents: Word, Excel, OpenDocument, PDF"), true),
        ("texts", tr!("Plain text, web pages and source code: often very many"), false),
        ("archives", tr!("Archives: ZIP, RAR, 7z, TAR"), false),
        (EVERYTHING, tr!("Every kind of file that PhotoRec knows"), false),
    ]
}

fn kinds_form(title: String, can_look_at_free: bool) -> Form {
    let mut fields: Vec<Field> =
        kinds().into_iter().map(|(id, title, on)| Field::tick(id, title).value(if on { "yes" } else { "" }).below()).collect();
    if can_look_at_free {
        let places = vec![
            (tr!("Only what is free now: what was deleted"), "free".to_string()),
            (tr!("All of it: also finds the files that are still there"), "whole".to_string()),
        ];
        fields.insert(0, Field::choice("where", tr!("Where to look"), places));
    }
    Form::new(title, tr!("Choose where they go…"), fields)
}

fn kinds_of(form: &Form) -> Vec<&'static str> {
    if form.ticked(EVERYTHING) {
        return vec![EVERYTHING];
    }
    kinds().into_iter().map(|(id, ..)| id).filter(|id| form.ticked(id)).collect()
}

/// Asks for the folder that the found files go to, and starts the search.
fn into_folder(app: &mut App, place: Place, kinds: Vec<&'static str>, free: bool) {
    let home = app.bridge.pc.home.clone();
    app.bridge.pick(&tr!("Put the found files into this folder"), Wanted::Folder, &home, move |app, folder: PathBuf| {
        let next = Next::Later(Box::new(move |pc| recover::files(pc, &place, &kinds, free, &folder)));
        app.pages.recover.go(&mut app.bridge, next);
    });
}

fn found_line(lost: &Lost, refused: Option<String>) -> Thing<Searches> {
    let id = format!("{} {} {}", lost.drive.path, lost.place.start, lost.place.size);
    let what = format!("{}, {}", lost.kind, human(lost.place.size));
    let place = tr!("{size} behind the start of {drive}", size = human(lost.place.start), drive = drives::name(&lost.drive));
    let (shade, more) = match refused {
        None => (Shade::Plain, place.clone()),
        Some(why) => (Shade::Dim, format!("{place}\n{why}")),
    };
    Thing::new(id, [lost.name(), what, place]).group(tr!("Found partitions")).shade(shade).more(more).can(Row::Lost(lost.clone()), vec![Act::PutBack])
}

impl Tool for Searches {
    type Act = Act;
    type Item = Row;
    type Seen = Option<String>;

    fn page(pages: &mut Pages) -> &mut RecoverFiles {
        &mut pages.recover
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Drives to search"),
            columns: vec![(tr!("Drive"), Wide::Rest(220.0)), (tr!("What is on it"), Wide::Rest(210.0)), (tr!("Chance"), Wide::Rest(250.0))],
            lead: tr!(
                "Finds deleted files with PhotoRec, and lost partitions with TestDisk. Look into the trash, your backups and restore points first: there, files still have their names. And stop using the drive now, because everything new can go over what was deleted."
            ),
            find: String::new(),
            buttons: vec![
                Button::line(Act::Files, tr!("Recover deleted files…")),
                Button::line(Act::Partitions, tr!("Look for lost partitions…"))
                    .tip(tr!("For a drive whose partitions are gone, such as after a mistake in an installer.")),
                Button::line(Act::PutBack, tr!("Put it back…")).tip(tr!("Writes a line for this partition into the table of the drive again.")),
                Button::sometimes(Act::Image, tr!("Recover from an image…"))
                    .tip(tr!("From a file with all that was on a drive. “Rescue its data…” under “Drives” makes one of a drive that is failing.")),
            ],
        }
    }

    fn took(&mut self, testdisk: Option<String>) {
        self.testdisk = testdisk;
    }

    fn read(&self) -> Read<Searches> {
        let lost = self.lost.clone();
        Box::new(move |work, _| {
            let pc = &work.pc;
            let hint = || install_hint(work.system.pm, &[(Pm::Zypper, "testdisk photorec"), (Pm::None, "testdisk")]);
            if !pc.have("photorec") {
                let missing = Missing { what: tr!("This page needs PhotoRec and TestDisk, and they aren't installed."), how: hint() };
                return Ok(Found { missing: Some(missing), ..Found::default() });
            }
            let all = drives::read(pc).ok_or_else(|| tr!("lsblk gave no answer that can be read."))?;
            let found = recover::still_lost(pc, &all, &lost);
            let mut things: Vec<Thing<Searches>> = found.iter().map(|one| found_line(one, recover::refused(pc, &one.drive))).collect();
            things.extend(recover::places(pc, &all).into_iter().map(|(b, drive)| {
                let mut can = vec![Act::Files];
                can.extend(recover::has_a_table(b).then_some(Act::Partitions));
                Thing::new(&b.path, [drives::name(b), drives::words(b), recover::chance(pc, b)])
                    .group(drive)
                    .more(&b.path)
                    .can(Row::Drive(b.clone()), can)
            }));
            let note = match found.len() {
                0 => String::new(),
                n => trn!(
                    "{n} partition was found that isn't in the table of its drive.",
                    "{n} partitions were found that aren't in the table of their drive.",
                    n
                ),
            };
            Ok(Found { things, note, can: vec![Act::Image], whole: true, seen: (!pc.have("testdisk")).then(hint), ..Found::default() })
        })
    }

    fn press(&mut self, act: Act, item: Option<&Row>, _: &List<Searches>, _: &mut Bridge) -> Next {
        match (act, item) {
            (Act::Image, _) => Next::Fill(kinds_form(tr!("Recover files from an image"), false)),
            (Act::Files, Some(Row::Drive(b))) => {
                Next::Fill(kinds_form(tr!("Recover files from {name}", name = drives::name(b)), recover::can_look_at_free(b)))
            }
            (Act::Partitions, Some(Row::Drive(b))) => {
                if let Some(how) = &self.testdisk {
                    return Next::Say(tr!("Looking for partitions needs TestDisk: {how}", how));
                }
                let kinds = vec![
                    (tr!("Quick: the usual places. A few minutes"), "quick".to_string()),
                    (tr!("Deep: all of the drive. Up to many hours"), "deep".to_string()),
                ];
                let title = tr!("Look for lost partitions on {name}", name = drives::name(b));
                Next::Fill(Form::new(title, tr!("Go on…"), vec![Field::choice("how", tr!("Which search"), kinds)]))
            }
            (Act::PutBack, Some(Row::Lost(lost))) => {
                let lost = lost.clone();
                Next::Later(Box::new(move |pc| recover::put_back(pc, &lost)))
            }
            _ => Next::Nothing,
        }
    }

    fn filled(&mut self, act: Act, item: Option<&Row>, form: &Form) -> Next {
        let kinds = kinds_of(form);
        if act != Act::Partitions && kinds.is_empty() {
            return Next::Say(tr!("Tick at least one kind of file."));
        }
        match (act, item) {
            (Act::Image, _) => Next::Do(Box::new(move |app| {
                let home = app.bridge.pc.home.clone();
                app.bridge.pick(&tr!("Choose this image"), Wanted::File(&["img", "iso", "raw", "dd", "bin"]), &home, move |app, file| {
                    into_folder(app, Place::Image(file), kinds, false);
                });
            })),
            (Act::Files, Some(Row::Drive(b))) => {
                let (place, free) = (Place::Drive(b.clone()), recover::can_look_at_free(b) && form.value("where") == "free");
                Next::Do(Box::new(move |app| into_folder(app, place, kinds, free)))
            }
            (Act::Partitions, Some(Row::Drive(b))) => {
                let (b, deep, all) = (b.clone(), form.value("how") == "deep", self.lost.clone());
                Next::Later(Box::new(move |pc| recover::partitions(pc, &b, deep, &all)))
            }
            _ => Next::Nothing,
        }
    }

    fn after(app: &mut App) {
        super::drives::forget_others(app, "RECOVER FILES");
    }
}
