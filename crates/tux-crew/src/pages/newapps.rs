// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Get new apps: looks for apps in the sources of Flatpak and in Snap's store, and installs one after a question that says who made it,
//! how large it is and what it may reach.

use crew::apps::Kind;
use crew::newapps::{self, Maker, Offer, Shelf};
use crew::tr;
use egui::{Id, Key, Role, Ui, WidgetInfo};

use super::Pages;
use crate::app::App;
use crate::bridge::Bridge;
use crate::kit::{self, button};
use crate::look::worn;
use crate::search;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide};

pub type NewApps = ListPage<Stores>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Install,
    Page,
    Flathub,
}

#[derive(Default)]
pub struct Stores {
    /// What stands in the field.
    typed: String,
    /// What was looked for.
    wanted: String,
    /// What was found for that. The stores are only asked when the button is pressed, and not each time the list is renewed.
    shelf: Option<Shelf>,
}

impl Stores {
    /// Another page wants to have this looked for.
    pub fn find(&mut self, words: &str) {
        (self.typed, self.wanted, self.shelf) = (words.into(), words.into(), None);
    }
}

fn places() -> Field {
    let names = vec![(tr!("Everybody on this PC"), "all".into()), (tr!("Only me"), "mine".into())];
    Field::choice("place", tr!("For whom"), names)
}

fn thing(offer: &Offer) -> Thing<Stores> {
    let kind = if offer.kind == Kind::Snap { "Snap".to_string() } else { tr!("Flatpak, from {store}", store = offer.shop()) };
    let mut more = vec![offer.about.clone()];
    match &offer.maker {
        Maker::Checked(_) => more.push(tr!("The store has made sure that it comes from its maker.")),
        Maker::Named(_) | Maker::Unchecked => more.push(tr!("The store hasn't checked who put it there.")),
        Maker::Unknown => {}
    }
    if offer.classic {
        more.push(tr!("It runs without a sandbox, so it can reach everything that you can."));
    }
    let name = if offer.there { tr!("{name}, installed", name = offer.name) } else { offer.name.clone() };
    let mut can = vec![];
    if !offer.there {
        can.push(Act::Install);
    }
    if offer.page().is_some() {
        can.push(Act::Page);
    }
    let shade = match () {
        () if offer.there => Shade::Dim,
        () if offer.classic => Shade::Warn,
        () => Shade::Plain,
    };
    let remote = offer.remotes.first().map_or("", |r| &r.name);
    Thing::new(
        format!("{} {} {} {remote}", offer.kind.word(), offer.key, offer.branch),
        [name, offer.about.clone(), offer.version.clone(), offer.maker.words()],
    )
    .group(kind)
    .shade(shade)
    .more(more.join("\n"))
    .can(offer.clone(), can)
}

/// snap: words go to its store. Flatpak looks for them in lists on this PC.
fn found(shelf: Shelf, wanted: String, snap: bool) -> Found<Stores> {
    let mut note: Vec<String> = shelf.problems.iter().map(|(_, problem)| problem.clone()).collect();
    let nowhere = shelf.no_remote && !snap;
    if shelf.no_flathub {
        note.push(if shelf.no_remote {
            tr!("Flatpak has no store here yet. Add Flathub, the usual one, to find its apps.")
        } else {
            tr!("Flathub, the largest store for Flatpak apps, isn't one of the sources here. You can add it.")
        });
    }
    if shelf.flathub_off {
        note.push(tr!("Flathub is turned off on this PC. You can turn it on again on the page Software sources."));
    }
    if wanted.is_empty() {
        note.push(tr!("Write above what you are looking for, such as a name or what the app should do."));
        if snap {
            note.push(tr!("It is sent to Snap's store then."));
        }
    } else if shelf.offers.is_empty() && (nowhere || !shelf.problems.is_empty()) {
        // whether there is something like it isn't known then
    } else if shelf.offers.is_empty() {
        note.push(tr!("Nothing was found for “{words}”. Try fewer or other words, best in English.", words = wanted));
    } else if shelf.cut {
        note.push(tr!("There is more than fits into this list. Another word makes it shorter."));
    }
    let can = if shelf.no_flathub { vec![Act::Flathub] } else { vec![] };
    Found { things: shelf.offers.iter().map(thing).collect(), note: note.join(" "), can, seen: Some((wanted, shelf)), ..Found::default() }
}

fn install(offer: &Offer, mine: bool) -> Next {
    let offer = offer.clone();
    Next::Later(Box::new(move |pc| offer.install(pc, mine)))
}

impl Tool for Stores {
    type Act = Act;
    type Item = Offer;
    /// The words, and what there is for them.
    type Seen = Option<(String, Shelf)>;

    fn page(pages: &mut Pages) -> &mut NewApps {
        &mut pages.newapps
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Apps that you can install"),
            columns: vec![
                (tr!("App"), Wide::Rest(190.0)),
                (tr!("What it is"), Wide::Rest(300.0)),
                (tr!("Version"), Wide::Fixed(110.0)),
                (tr!("Who made it"), Wide::Rest(150.0)),
            ],
            lead: tr!(
                "New Flatpak and Snap apps. Before one is installed, you see who made it, how large it is and, with Flatpak, what it can reach."
            ),
            find: String::new(),
            buttons: vec![
                Button::line(Act::Install, tr!("Install…")),
                Button::line(Act::Page, tr!("Open its web page")),
                Button::sometimes(Act::Flathub, tr!("Add Flathub…")),
            ],
        }
    }

    fn read(&self) -> Read<Stores> {
        let (wanted, before) = (self.wanted.clone(), self.shelf.clone());
        Box::new(move |work, _| {
            let shelf = match before {
                Some(before) => newapps::again(&work.pc, &wanted, before),
                None => newapps::search(&work.pc, &wanted),
            };
            Ok(found(shelf, wanted, work.pc.have("snap")))
        })
    }

    fn took(&mut self, seen: Option<(String, Shelf)>) {
        self.shelf = seen.filter(|(words, _)| *words == self.wanted).map(|(_, shelf)| shelf);
    }

    fn has_fields(&self) -> bool {
        true
    }

    fn above(&mut self, ui: &mut Ui) -> bool {
        let look = worn(ui);
        ui.spacing_mut().item_spacing.x = look.px(8.0);
        let name = tr!("Find a new app");
        let field = kit::entry(ui, Id::unique("a new app"), &mut self.typed, &name, look.px(280.0));
        field.widget_info(|| {
            let mut info = WidgetInfo::labeled(Role::TextInput, ui.is_enabled(), &name);
            info.current_text_value = Some(self.typed.clone());
            info
        });
        search::met(ui, &field, &name, "");
        let entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let typed = self.typed.trim();
        let pressed = button(&tr!("Find apps")).main().show_if(ui, !typed.is_empty()).clicked();
        if !(entered || pressed) || typed.is_empty() {
            return false;
        }
        self.wanted = typed.into();
        self.shelf = None;
        true
    }

    fn press(&mut self, act: Act, item: Option<&Offer>, _: &List<Stores>, bridge: &mut Bridge) -> Next {
        match (act, item) {
            (Act::Install, Some(offer)) if offer.remotes.len() > 1 => {
                let title = tr!("Install {name}", name = offer.name);
                Next::Fill(Form::new(title, tr!("Install…"), vec![places()]))
            }
            (Act::Install, Some(offer)) => install(offer, false),
            (Act::Page, Some(offer)) => {
                if let Some(page) = offer.page() {
                    bridge.open(page);
                }
                Next::Nothing
            }
            (Act::Flathub, _) => {
                let note = tr!("Flathub is the largest store for Flatpak apps.");
                Next::Fill(Form::new(tr!("Add Flathub"), tr!("Add…"), vec![places()]).note(note))
            }
            _ => Next::Nothing,
        }
    }

    fn filled(&mut self, act: Act, item: Option<&Offer>, form: &Form) -> Next {
        let mine = form.value("place") == "mine";
        match (act, item) {
            (Act::Install, Some(offer)) => install(offer, mine),
            (Act::Flathub, _) => newapps::flathub(mine).into(),
            _ => Next::Nothing,
        }
    }

    /// Something is installed now, or there is another source.
    fn after(app: &mut App) {
        app.pages.uninstall.forget();
        app.pages.sources.forget();
    }
}
