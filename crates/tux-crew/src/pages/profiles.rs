// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Saved sets of choices, each with a button that runs it, and the place to make or change one.

use std::collections::{BTreeMap, BTreeSet};

use crew::history::{self, Kind};
use crew::profiles::{self, LONGEST, Profile};
use crew::step::Fix;
use crew::text::is_printable;
use crew::words::Moment;
use crew::{cleanup, tr, trn};
use egui::{Id, Key, Role, Ui, WidgetInfo};

use super::{Page, sections, starter};
use crate::app::App;
use crate::bridge::{Bridge, How, Work};
use crate::kit::{self, button};
use crate::look::worn;
use crate::prompt::Ask;
use crate::rows::{FixList, FixRow, Group, PERMANENT};
use crate::run::{self, Panel};
use crate::search;
use crate::sheet::Sheet;

/// Without line breaks and signs that turn the text around. The two joiners belong to the spelling of some languages.
fn plain(text: &str) -> String {
    text.chars().map(|c| if is_printable(c) || matches!(c, '\u{200c}' | '\u{200d}') { c } else { '?' }).collect()
}

fn names(of: impl IntoIterator<Item = String>) -> String {
    plain(&of.into_iter().collect::<Vec<_>>().join(", "))
}

/// One profile. Its steps appear below it when it runs, or when the user wants to see them.
struct Card {
    profile: Profile,
    name: String,
    /// The steps of the last run, and what came out.
    panel: Panel,
    /// Steps that this PC doesn't have at the moment.
    missing: Vec<String>,
    about: String,
    open: bool,
    /// Steps whose tick somebody took away. They stay without it the next time.
    off: BTreeSet<String>,
}

impl Card {
    fn new(profile: Profile) -> Card {
        let mut panel = Panel::new(Kind::Profile, |app| app.pages.profiles.say_when(&app.bridge));
        let name = plain(&profile.name);
        panel.name.clone_from(&name);
        Card { profile, name, panel, missing: vec![], about: String::new(), open: false, off: BTreeSet::new() }
    }

    fn rename(&mut self, name: String) {
        self.name = plain(&name);
        self.panel.name.clone_from(&self.name);
        self.profile.name = name;
    }
}

/// What somebody wants with a card.
enum Wish {
    Run,
    Change,
    Delete,
    Again,
}

pub struct Profiles {
    cards: Vec<Card>,
    /// The card that runs or ran last.
    at: usize,
    /// In the place of a card that is gone.
    spare: Panel,
    /// The file was read at least once.
    known: bool,
    damaged: bool,
    /// It couldn't be read again, because something was running.
    late: bool,
    pub text: String,
}

fn panel(app: &mut App) -> &mut Panel {
    let page = &mut app.pages.profiles;
    page.cards.get_mut(page.at).map_or(&mut page.spare, |card| &mut card.panel)
}

impl Profiles {
    pub fn new(_bridge: &Bridge) -> Profiles {
        let spare = Panel::new(Kind::Profile, |_| {});
        Profiles { cards: vec![], at: 0, spare, known: false, damaged: false, late: false, text: String::new() }
    }

    /// said: what the last action did.
    fn refresh(&mut self, bridge: &Bridge, said: String) {
        if self.known && bridge.job.is_some() {
            self.late = true; // the job may belong to one of the cards
            return;
        }
        self.late = false;
        let Ok(now) = profiles::load(&bridge.pc) else {
            (self.known, self.damaged, self.cards) = (false, true, vec![]);
            self.text = tr!("The file with your profiles is damaged. You can start again without them. The old file is kept next to the new one.");
            return;
        };
        if !self.known || !now.iter().eq(self.cards.iter().map(|c| &c.profile)) {
            // otherwise what a profile did stays visible
            let mut off: BTreeMap<String, BTreeSet<String>> =
                std::mem::take(&mut self.cards).into_iter().map(|card| (card.profile.name, card.off)).collect();
            self.cards = now.into_iter().map(Card::new).collect();
            for card in &mut self.cards {
                card.off = off.remove(&card.profile.name).unwrap_or_default();
                card.off.retain(|id| card.profile.steps.iter().any(|(step, _)| step == id));
            }
        }
        (self.known, self.damaged) = (true, false);
        self.say_when(bridge);
        self.text = match () {
            () if !said.is_empty() || !self.cards.is_empty() => said,
            () => {
                tr!("There are none yet. Press the button, or tick something on the page Check-up or Privacy and choose \"Save as a profile\" there.")
            }
        };
    }

    /// How many steps each has, and when it ran last, from the history.
    fn say_when(&mut self, bridge: &Bridge) {
        let runs = history::runs(&bridge.pc);
        for card in &mut self.cards {
            card.about = trn!("{n} step", "{n} steps", card.profile.steps.len());
            if let Some(run) = runs.iter().find(|r| r.kind == Kind::Profile && r.name == card.name) {
                card.about += &tr!(". Last run: {at:%Y-%m-%d, %H:%M}", at = Moment(run.at as f64));
            }
        }
    }

    // ---------- running one ----------

    fn start(&mut self, bridge: &mut Bridge, n: usize) {
        let Some(card) = self.cards.get(n).filter(|_| bridge.job.is_none()) else { return };
        self.at = n;
        let profile = card.profile.clone();
        let work = move |work: &Work| profiles::steps(&work.pc, &profile, &work.system).map_err(|e| e.to_string());
        bridge.start(How::doing(tr!("Looking at what there is to do")), work, |app, result| ready(app, result.and_then(|r| r)));
    }

    // ---------- making and changing ----------

    /// Shows the steps to choose from. old: the one to change, or an empty one. ticked: the id and the title of each step.
    pub fn ask(&mut self, bridge: &mut Bridge, old: Profile, ticked: Vec<(String, String)>) {
        if bridge.job.is_some() {
            return;
        }
        let Ok(mut others) = profiles::load(&bridge.pc) else {
            bridge.later(|app| app.go_to("PROFILES")); // says what is wrong, and offers a way out
            self.refresh(bridge, String::new());
            return;
        };
        others.retain(|p| p.name != old.name);
        let ids: BTreeSet<String> = ticked.iter().map(|(id, _)| id.clone()).collect();
        let work = move |work: &Work| profiles::possible(&work.pc, &work.system, &ids).map_err(|e| e.to_string());
        bridge.start(How::doing(tr!("Looking at what this PC has")), work, move |app, result| match result.and_then(|r| r) {
            Ok(fixes) => app.bridge.show_sheet(Edit::new(old, &ticked, fixes, others)),
            Err(error) => {
                app.go_to("PROFILES");
                app.pages.profiles.text = error;
            }
        });
    }

    fn delete(&self, bridge: &mut Bridge, n: usize) {
        let Some(card) = self.cards.get(n) else { return };
        let (real, name) = (card.profile.name.clone(), card.name.clone());
        let ask = Ask::new(tr!("Delete the profile \"{name}\"?", name)).part(tr!("Only the saved choices go. Nothing else on this PC changes."));
        bridge.ask(ask, move |app, yes| {
            if yes {
                let said = match profiles::remove(&app.bridge.pc, &real) {
                    Ok(()) => tr!("\"{name}\" is deleted.", name),
                    Err(_) => tr!("It couldn't be deleted."),
                };
                app.pages.profiles.refresh(&app.bridge, said);
            }
        });
    }

    fn start_over(bridge: &mut Bridge) {
        let ask = Ask::new(tr!("Start with an empty list of profiles?")).part(tr!("The damaged file stays next to the new one, under another name."));
        bridge.ask(ask, |app, yes| {
            let page = &mut app.pages.profiles;
            match yes.then(|| profiles::start_over(&app.bridge.pc)) {
                None => {}
                Some(Ok(_)) => page.refresh(&app.bridge, String::new()),
                Some(Err(e)) => page.text = tr!("The old file couldn't be moved: {strerror}.", strerror = crew::text::reason(&e)),
            }
        });
    }

    // ---------- the page ----------

    fn card(&mut self, ui: &mut Ui, bridge: &mut Bridge, n: usize) -> Option<Wish> {
        let look = worn(ui);
        let free = bridge.free();
        let card = &mut self.cards[n];
        let name = &card.name;
        let mut wish = None;
        let mut turned = false;
        ui.add_space(look.px(6.0));
        let words = |ui: &mut Ui| {
            kit::title(ui, name);
            kit::dim(ui, &card.about);
        };
        kit::two_ends(ui, ("profile", n), look.px(220.0), words, |ui| {
            // a part that can't be used would not go to the next line by itself, so all of them are in one
            ui.add_enabled_ui(free, |ui| {
                if button(&tr!("Run…")).small().name(&tr!("Run the profile {name}", name)).show(ui).clicked() {
                    wish = Some(Wish::Run);
                }
                if button(&tr!("Delete…")).small().name(&tr!("Delete the profile {name}", name)).show(ui).clicked() {
                    wish = Some(Wish::Delete);
                }
                if button(&tr!("Change…")).small().name(&tr!("Change the profile {name}", name)).show(ui).clicked() {
                    wish = Some(Wish::Change);
                }
                turned = button(&tr!("Steps")).small().on(card.open).name(&tr!("Show the steps of {name}", name)).show(ui).clicked();
            });
        });
        card.open ^= turned;
        if card.open {
            ui.horizontal_top(|ui| {
                ui.add_space(look.px(26.0));
                ui.vertical(|ui| {
                    if card.panel.list.rows.is_empty() {
                        for (_, title) in &card.profile.steps {
                            kit::dim(ui, plain(title));
                        }
                    }
                    for row in &mut card.panel.list.rows {
                        let before = row.on;
                        row.show(ui, free);
                        match (before, row.on) {
                            (true, false) => drop(card.off.insert(row.fix.id.clone())),
                            (false, true) => drop(card.off.remove(&row.fix.id)),
                            _ => {}
                        }
                    }
                    if !card.off.is_empty() {
                        kit::dim(ui, tr!("A step without a tick is left out until you close the app. \"Change…\" takes it out of the profile."));
                    }
                    if !card.missing.is_empty() {
                        let names = names(card.missing.clone());
                        kit::dim(ui, tr!("Left out, because they aren't on this PC now or are on your never-touch list: {names}.", names));
                    }
                });
            });
        }
        let Panel { outcome, again, run, .. } = &card.panel;
        if !outcome.is_empty() || *again || run.is_some() {
            let said = |ui: &mut Ui| drop(kit::text(ui, outcome));
            kit::two_ends(ui, ("said", n), look.px(260.0), said, |ui| {
                ui.add_enabled_ui(free, |ui| {
                    if *again && button(&tr!("Try failed steps again")).show(ui).clicked() {
                        wish = Some(Wish::Again);
                    }
                    if let Some(run) = run
                        && button(&tr!("Summary")).show(ui).clicked()
                    {
                        bridge.show_summary(run.clone());
                    }
                });
            });
        }
        ui.add_space(look.px(6.0));
        wish
    }
}

fn ready(app: &mut App, result: Result<(Vec<Fix>, Vec<String>), String>) {
    let page = &mut app.pages.profiles;
    let Some(card) = page.cards.get_mut(page.at) else { return };
    card.panel.renew();
    let (fixes, missing) = match result {
        Ok(found) => found,
        Err(error) => {
            card.panel.outcome = error;
            return;
        }
    };
    (card.open, card.missing) = (true, missing);
    card.panel.list.rows = fixes.into_iter().map(|f| FixRow::new(f.clone(), !card.off.contains(&f.id), None)).collect();
    if card.panel.list.rows.is_empty() {
        card.panel.outcome = tr!("None of its steps apply to this PC right now.");
    } else {
        run::apply(app, panel);
    }
}

impl Page for Profiles {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let look = worn(ui);
        let (mut new, mut over, mut wish) = (false, false, None);
        let hint =
            tr!("A profile is a set of steps under a name. Run starts all of them. You still see what would be removed or deleted, and confirm it.");
        let this = std::cell::RefCell::new((self, bridge));
        sections(
            ui,
            "profiles",
            |ui| {
                let (page, bridge) = &*this.borrow();
                new = ui.add_enabled_ui(!page.damaged, |ui| starter(ui, bridge, &tr!("New profile…"), &hint)).inner;
                if !page.text.is_empty() {
                    ui.add_space(look.px(4.0));
                    kit::text(ui, &page.text);
                }
            },
            None,
            |ui| {
                let (page, bridge) = &mut *this.borrow_mut();
                if page.damaged {
                    over = button(&tr!("Start again…")).show(ui).clicked();
                }
                search::quiet(ui, |ui| {
                    for n in 0..page.cards.len() {
                        if n > 0 {
                            kit::rule(ui);
                        }
                        let said = ui.push_id(n, |ui| page.card(ui, bridge, n)).inner;
                        wish = said.map(|w| (n, w)).or(wish.take());
                    }
                });
            },
        );
        let (page, bridge) = this.into_inner();
        if new {
            page.ask(bridge, Profile::default(), vec![]);
        }
        if over {
            Profiles::start_over(bridge);
        }
        match wish {
            Some((n, Wish::Run)) => page.start(bridge, n),
            Some((n, Wish::Delete)) => page.delete(bridge, n),
            Some((n, Wish::Again)) => {
                page.at = n;
                bridge.later(|app| run::try_again(app, panel));
            }
            Some((n, Wish::Change)) => {
                let old = page.cards[n].profile.clone();
                page.ask(bridge, old.clone(), old.steps);
            }
            None => {}
        }
    }

    fn opened(&mut self, bridge: &mut Bridge) {
        self.refresh(bridge, String::new());
    }

    fn ran(&mut self, bridge: &mut Bridge) {
        if self.late {
            self.refresh(bridge, String::new());
        }
    }
}

// ---------- making or changing one ---------------------------------------------

struct Edit {
    old: Profile,
    others: Vec<Profile>,
    list: FixList,
    name: String,
    /// What isn't here right now stays in the profile, or changing it once would lose it.
    gone: Vec<(String, String)>,
    /// What was ticked, and can't be part of a profile.
    lost: Vec<String>,
    begun: bool,
}

impl Edit {
    fn new(old: Profile, ticked: &[(String, String)], fixes: Vec<Fix>, others: Vec<Profile>) -> Edit {
        let gone = old.steps.iter().filter(|(id, _)| !fixes.iter().any(|f| f.id == *id)).cloned().collect();
        let lost = profiles::lost(ticked, &fixes);
        let groups = [("main", tr!("Updates and upkeep")), ("slow", tr!("Slow checks"))].map(|(key, name)| Group::new(key, name, ""));
        let traces = cleanup::Group::ALL.iter().map(|g| {
            let (name, note) = g.words();
            Group::new(g.word(), name, note)
        });
        let mut list = FixList::default();
        list.fill(fixes, groups.into_iter().chain(traces).collect(), &BTreeSet::new());
        for row in &mut list.rows {
            row.on = ticked.iter().any(|(id, _)| *id == row.fix.id);
        }
        list.open_ticked();
        let name = plain(&old.name);
        Edit { old, others, list, name, gone, lost, begun: false }
    }

    fn profile(&self) -> Profile {
        let steps = self.list.ticked().map(|r| (r.fix.id.clone(), r.fix.title.clone())).chain(self.gone.iter().cloned());
        Profile { name: self.name.trim().into(), steps: steps.collect() }
    }

    fn save(&self, bridge: &mut Bridge, new: Profile) {
        let instead_of = (!self.old.name.is_empty()).then(|| self.old.name.clone());
        bridge.later(move |app| {
            let (name, now) = (plain(&new.name), new.name.clone());
            let said = match profiles::put(&app.bridge.pc, new, instead_of.as_deref()) {
                Ok(()) => {
                    // the ticks that were taken away go with it to its new name
                    let mut cards = app.pages.profiles.cards.iter_mut();
                    if let Some(card) = cards.find(|card| Some(&card.profile.name) == instead_of.as_ref()) {
                        card.rename(now);
                    }
                    tr!("\"{name}\" is saved.", name)
                }
                Err(x) => tr!("It couldn't be saved: {x}.", x),
            };
            app.go_to("PROFILES");
            app.pages.profiles.refresh(&app.bridge, said);
        });
    }
}

impl Sheet for Edit {
    fn title(&self) -> String {
        if self.old.name.is_empty() { tr!("New profile") } else { tr!("Change the profile") }
    }

    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) -> bool {
        let look = worn(ui);
        let now = self.profile();
        let problem = profiles::problem(&now, &self.others);
        let mut words = problem.clone().unwrap_or_else(|| trn!("{n} step ticked.", "{n} steps ticked.", now.steps.len()));
        if problem.is_none() && self.list.ticked().any(|r| r.fix.group == PERMANENT) {
            words += &tr!(" Some of them can't be undone. You are asked about those at every run.");
        }
        let left_out = match () {
            () if !self.gone.is_empty() => {
                let names = names(self.gone.iter().map(|(_, title)| title.clone()));
                tr!("Not on this PC now or on your never-touch list, and kept in the profile: {names}.", names)
            }
            () if !self.lost.is_empty() => {
                tr!("These steps can't be part of a profile, and are left out: {names}.", names = names(self.lost.clone()))
            }
            () => String::new(),
        };
        let (mut entered, mut save, mut close) = (false, false, false);
        let (name, begun, list) = (&mut self.name, &mut self.begun, &mut self.list);
        sections(
            ui,
            "one profile",
            |ui| {
                kit::flow(ui, |ui| {
                    kit::text(ui, tr!("Name"));
                    let title = tr!("Name of the profile");
                    let field = kit::entry(ui, Id::unique("the name of the profile"), name, &tr!("For example: Weekend"), look.px(320.0));
                    field.widget_info(|| {
                        let mut info = WidgetInfo::labeled(Role::TextInput, ui.is_enabled(), &title);
                        info.current_text_value = Some(name.clone());
                        info
                    });
                    if field.changed() && name.chars().count() > LONGEST {
                        *name = name.chars().take(LONGEST).collect();
                    }
                    if !std::mem::replace(begun, true) {
                        field.request_focus();
                    }
                    entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                });
            },
            Some(&mut |ui| {
                if !left_out.is_empty() {
                    kit::dim(ui, &left_out);
                }
                let said = |ui: &mut Ui| drop(kit::text(ui, &words));
                kit::two_ends(ui, "end", look.px(220.0), said, |ui| {
                    close = button(&tr!("Cancel")).show(ui).clicked();
                    save = ui.add_enabled_ui(problem.is_none(), |ui| button(&tr!("Save")).main().show(ui)).inner.clicked();
                });
            }),
            |ui| list.show(ui, true),
        );
        save |= entered && problem.is_none();
        if save {
            self.save(bridge, now);
        }
        save || close
    }
}
