// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Installed apps: what is installed, uninstalling it, with questions that show everything that would go before it does, and for Flatpak and Snap apps
//! older versions, holding updates, the space they take, and for Snap the channel and when it looks for updates.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

use crew::apps;
use crew::cleanup::shown as path_shown;
use crew::history::Kind;
use crew::keep;
use crew::pc::Pc;
use crew::sandboxes::{self, Room};
use crew::step::{Fix, ended};
use crew::system::Pm;
use crew::text::{capital, human, printable};
use crew::uninstall::{self, Item, Left, What};
use crew::{leftovers, restore, tr};
use egui::{Id, Role, Ui, WidgetInfo};

use super::{Page, around, nothing_fits, rescan};
use crate::app::App;
use crate::bridge::{Bridge, How, Work};
use crate::kit::{self, button};
use crate::look::worn;
use crate::prompt::Ask;
use crate::rows::FixRow;
use crate::run::{self, Halt, Panel};
use crate::table::{Cell, Column, Sort, Table};
use crate::tools::{Field, Form};

const NAME: usize = 0;
const SIZE: usize = 3;
/// Only there with Flatpak or Snap apps.
const DATA: usize = 4;
/// Letters of a name.
const LONG: usize = 200;

/// What the table says about an app.
struct Line {
    cells: [String; 4],
    more: String,
    /// What the search box looks through.
    words: String,
}

impl Line {
    fn of(item: &Item) -> Line {
        let kind = if item.kind == apps::Kind::Package { capital(&tr!("package {key}", key = item.key)) } else { item.kind.word().into() };
        let kind = if item.held { kind + &tr!(", updates held") } else { kind };
        let kind = if item.stays.is_some() { kind + &tr!(", never touch") } else { kind };
        let size = if item.size > 0 { human(item.size) } else { String::new() };
        let more = if item.more.is_empty() { String::new() } else { tr!("Also: {names}", names = printable(&item.more.join(", "), LONG)) };
        let words = format!("{} {} {} {}", item.name, item.more.join(" "), item.key, item.kind.word()).to_lowercase();
        Line { cells: [printable(&item.name, LONG), kind, printable(&item.version, LONG), size], more, words }
    }
}

fn is_boxed(item: &Item) -> bool {
    matches!(item.kind, apps::Kind::Flatpak | apps::Kind::Snap)
}

/// Something about one app that has to be looked up before it can be filled in.
#[derive(Clone, Copy, PartialEq)]
enum Look {
    Older,
    Channel,
    Times,
}

/// What to fill in, and the step that comes out of it.
type Filling = (Form, Box<dyn Fn(&Form) -> Fix + Send>);

fn older(pc: &Pc, item: &Item) -> Result<Filling, String> {
    let all = sandboxes::older(pc, item)?;
    let (name, version) = (printable(&item.name, LONG), printable(&item.version, LONG));
    let fields = vec![
        Field::choice("version", tr!("Version"), all.iter().map(|one| (one.words.clone(), one.key.clone())).collect()),
        Field::tick("hold", tr!("Hold its updates, or the next one brings the newer version back")).value("yes"),
    ];
    let mut form = Form::new(tr!("Go back to an older version of {name}", name), tr!("Go back…"), fields);
    if !version.is_empty() {
        form = form.note(tr!("Now it is version {version}.", version));
    }
    let item = item.clone();
    let make = move |form: &Form| {
        let to = all.iter().find(|one| one.key == form.value("version")).unwrap_or(&all[0]);
        sandboxes::back(&item, to, form.ticked("hold"))
    };
    Ok((form, Box::new(make)))
}

fn channel(pc: &Pc, item: &Item) -> Result<Filling, String> {
    let all = sandboxes::channels(pc, item)?;
    let words = |one: &sandboxes::Channel| {
        let now = if one.now { tr!(", now") } else { String::new() };
        format!("{}  {} ({}{now})", one.name, one.version, sandboxes::risk(&one.name))
    };
    let now = all.iter().find(|one| one.now).map(|one| one.name.clone()).unwrap_or_default();
    let fields = vec![Field::choice("channel", tr!("Channel"), all.iter().map(|one| (words(one), one.name.clone())).collect()).value(&now)];
    let title = tr!("The channel of {name}", name = printable(&item.name, LONG));
    let form =
        Form::new(title, tr!("Switch…"), fields).note(tr!("It decides which versions the app gets: finished ones, or newer ones for testing."));
    let item = item.clone();
    let make = move |form: &Form| {
        let to = all.iter().find(|one| one.name == form.value("channel")).unwrap_or(&all[0]);
        sandboxes::switch(&item, to)
    };
    Ok((form, Box::new(make)))
}

fn times(pc: &Pc) -> Filling {
    let now = sandboxes::Times::read(pc);
    let names = |all: &[&str]| all.iter().map(|name| (sandboxes::preset_words(name), name.to_string())).collect();
    let metered = [("keep", tr!("Leave it as it is")), ("wait", tr!("Wait")), ("go", tr!("Update anyway"))];
    let fields = vec![
        Field::choice("when", tr!("When"), names(&sandboxes::PRESETS.map(|(name, _)| name))).value(now.preset().unwrap_or_default()),
        Field::choice(
            "metered",
            tr!("Over a phone or another connection that counts data"),
            metered.map(|(value, name)| (name, value.into())).into(),
        ),
    ];
    let mut note = match now.preset() {
        Some(name) => tr!("Now: {when}.", when = sandboxes::preset_words(name)),
        None if now.timer.is_empty() => tr!("Snap doesn't say what is set now."),
        None => tr!("Now: {when}, set by hand.", when = now.timer),
    };
    let rest = now.words();
    if !rest.is_empty() {
        note += &format!(" {rest}.");
    }
    let form = Form::new(tr!("When Snap looks for updates"), tr!("Save…"), fields).note(note);
    (form, Box::new(|form: &Form| sandboxes::set_times(form.value("when"), form.value("metered"))))
}

pub struct Uninstall {
    /// Its rows are what runs now. They aren't shown.
    pub panel: Panel,
    pub found: Option<Vec<Item>>,
    lines: Vec<Line>,
    /// Which ones are in the list, in this order.
    shown: Vec<usize>,
    chosen: Option<usize>,
    sort: Sort,
    filter: String,
    about: String,
    looking: bool,
    /// The list isn't right any more.
    old: bool,
    /// Something has changed while it was looking.
    once_more: bool,
    reveal: bool,
    /// What the Flatpak and Snap apps take, by the number in the list.
    rooms: HashMap<usize, Room>,
    /// Counts the lists. What was measured for an older one is of no use.
    turn: usize,
    /// It is being looked up. Which question that is, since an earlier one can still get its answer.
    asking: Option<usize>,
    asked: usize,
    filling: Option<Filling>,
    fresh: bool,
    has_snap: bool,
}

fn panel(app: &mut App) -> &mut Panel {
    &mut app.pages.uninstall.panel
}

fn hint() -> String {
    tr!("Pick one to see what would go.")
}

impl Uninstall {
    pub fn new(_bridge: &Bridge) -> Uninstall {
        let after = |app: &mut App| {
            app.pages.newapps.forget();
            let page = &mut app.pages.uninstall;
            if !page.panel.list.rows.iter().any(|r| r.failed) {
                page.filter.clear();
            }
            page.look(&mut app.bridge);
        };
        let (rooms, turn, asking, asked, filling, fresh, has_snap) = Default::default();
        Uninstall {
            panel: Panel::new(Kind::Uninstall, after),
            found: None,
            lines: vec![],
            shown: vec![],
            chosen: None,
            sort: (NAME, true),
            filter: String::new(),
            about: hint(),
            looking: false,
            old: false,
            once_more: false,
            reveal: false,
            rooms,
            turn,
            asking,
            asked,
            filling,
            fresh,
            has_snap,
        }
    }

    // ---------- the list ----------

    pub fn look(&mut self, bridge: &mut Bridge) {
        self.old = false;
        if self.looking {
            self.once_more = true;
            return;
        }
        (self.looking, self.about) = (true, tr!("Looking…"));
        self.has_snap = bridge.pc.have("snap");
        bridge.aside(|work| uninstall::items(&work.pc, &work.system), |app, found| app.pages.uninstall.looked(&mut app.bridge, found));
    }

    fn looked(&mut self, bridge: &mut Bridge, found: Result<Vec<Item>, String>) {
        self.looking = false;
        let old = self.chosen.take().and_then(|n| self.found.as_mut().map(|all| all.swap_remove(n)));
        self.about = match &found {
            Err(error) => tr!("The list couldn't be read: {error}", error),
            Ok(all) if all.is_empty() => tr!("No apps were found."),
            Ok(all) => tr!("{n} apps. {hint}", n = all.len(), hint = hint()),
        };
        let found = found.unwrap_or_default();
        self.chosen =
            old.and_then(|old| found.iter().position(|i| (i.kind, &i.key, &i.place, &i.branch) == (old.kind, &old.key, &old.place, &old.branch)));
        self.lines = found.iter().map(Line::of).collect();
        self.rooms.clear();
        self.turn += 1;
        let boxed: Vec<(usize, Item)> = found.iter().enumerate().filter(|(_, i)| is_boxed(i)).map(|(n, i)| (n, i.clone())).collect();
        if boxed.is_empty() && self.sort.0 == DATA {
            self.sort = (NAME, true);
        }
        self.found = Some(found);
        self.shorten();
        if std::mem::take(&mut self.once_more) {
            self.look(bridge);
        } else if !boxed.is_empty() {
            let turn = self.turn;
            bridge.aside(
                move |work| boxed.into_iter().map(|(n, item)| (n, sandboxes::room(&work.pc, &item))).collect(),
                move |app, rooms| app.pages.uninstall.measured(turn, rooms.unwrap_or_default()),
            );
        }
    }

    fn has_boxed(&self) -> bool {
        self.found.iter().flatten().any(is_boxed)
    }

    /// Something else has installed an app, so the list is read again when the page is opened, or right after the step if it is open.
    pub fn forget(&mut self) {
        self.old = true;
    }

    /// The sizes of the data are there.
    pub fn measured_all(&self) -> bool {
        !self.rooms.is_empty()
    }
    /// Something can be filled in above the list.
    pub fn is_filling(&self) -> bool {
        self.filling.is_some()
    }

    fn measured(&mut self, turn: usize, rooms: HashMap<usize, Room>) {
        if turn != self.turn {
            return;
        }
        self.rooms = rooms;
        if self.sort.0 == DATA {
            self.shorten();
        }
    }

    /// The never-touch list has changed.
    pub fn list_changed(&mut self, bridge: &mut Bridge) {
        if self.found.is_some() {
            self.look(bridge);
        }
    }

    /// What fits to the search box, in order.
    fn shorten(&mut self) {
        let typed = self.filter.to_lowercase();
        let (column, up) = self.sort;
        let fits = |line: &Line| typed.split_whitespace().all(|w| line.words.contains(w));
        let mut shown: Vec<usize> = (0..self.lines.len()).filter(|n| fits(&self.lines[*n])).collect();
        match &self.found {
            Some(found) if column == SIZE => shown.sort_by_key(|n| found[*n].size),
            _ if column == DATA => shown.sort_by_key(|n| self.rooms.get(n).map_or(0, |room| room.data)),
            _ => shown.sort_by_cached_key(|n| self.lines[*n].cells[column].to_lowercase()),
        }
        if !up {
            shown.reverse();
        }
        self.shown = shown;
        self.reveal = true;
    }

    /// The one that is chosen, if it is in the list right now.
    pub fn chosen(&self) -> Option<&Item> {
        let n = self.chosen.filter(|n| self.shown.contains(n))?;
        self.found.as_ref()?.get(n)
    }

    /// Why the one that is chosen can't go.
    fn stays(&self) -> Option<String> {
        let item = self.chosen()?;
        Some(tr!("{name} stays: {stays}.", name = printable(&item.name, LONG), stays = item.stays.as_ref()?))
    }

    // ---------- more for Flatpak and Snap apps ----------

    /// Runs a step, and then reads the list again.
    fn start(bridge: &mut Bridge, fix: &Fix) {
        run::run_one_fix(bridge, fix, |app| {
            app.pages.uninstall.turn_away();
            app.pages.uninstall.look(&mut app.bridge);
        });
    }

    /// The store may have to answer, so what can be chosen comes a moment later.
    fn look_up(&mut self, bridge: &mut Bridge, what: Look) {
        let item = self.chosen().cloned();
        if what != Look::Times && item.is_none() {
            return;
        }
        self.panel.renew();
        self.turn_away();
        self.asked += 1;
        let mine = self.asked;
        (self.asking, self.fresh) = (Some(mine), true);
        bridge.aside(
            move |work| match (what, item) {
                (Look::Older, Some(item)) => older(&work.pc, &item),
                (Look::Channel, Some(item)) => channel(&work.pc, &item),
                _ => Ok(times(&work.pc)),
            },
            move |app, found| {
                let page = &mut app.pages.uninstall;
                if page.asking.take_if(|asked| *asked == mine).is_none() {
                    return; // it was given up, or it is about another app by now
                }
                match found.and_then(|found| found) {
                    Ok(filling) => page.filling = Some(filling),
                    Err(why) => page.panel.outcome = why,
                }
            },
        );
    }

    fn turn_away(&mut self) {
        (self.asking, self.filling) = (None, None);
    }

    fn show_filling(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        if self.asking.is_some() {
            kit::dim(ui, tr!("Looking it up…"));
        }
        let Some((form, make)) = &mut self.filling else { return };
        match form.show(ui, bridge.free(), std::mem::take(&mut self.fresh)) {
            Some(true) => Self::start(bridge, &make(form)),
            Some(false) => self.filling = None,
            None => {}
        }
    }

    /// Below the list, about the app that is chosen.
    fn show_boxed(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let look = worn(ui);
        let Some(item) = self.chosen().filter(|i| is_boxed(i)).cloned() else { return };
        kit::dim(
            ui,
            match self.chosen.and_then(|n| self.rooms.get(&n)) {
                Some(room) => room.words(item.size),
                None => tr!("Measuring what it takes…"),
            },
        );
        ui.add_space(look.px(4.0));
        let snap = item.kind == apps::Kind::Snap;
        let (mut wanted, mut turn, mut rights) = (None, false, false);
        kit::flow(ui, |ui| {
            if sandboxes::is_usual(&item) {
                let free = bridge.free() && self.asking.is_none();
                let words = if item.held { tr!("Allow updates again…") } else { tr!("Hold updates…") };
                wanted = button(&tr!("Older version…")).show_if(ui, free).clicked().then_some(Look::Older);
                turn = button(&words).show_if(ui, free).clicked();
                if snap && button(&tr!("Channel…")).show_if(ui, free).clicked() {
                    wanted = Some(Look::Channel);
                }
            }
            rights = button(&tr!("Permissions")).show_if(ui, true).clicked();
        });
        if !sandboxes::is_usual(&item) {
            kit::dim(ui, tr!("It is in a Flatpak installation of its own, so its version can't be changed here."));
        }
        ui.add_space(look.px(4.0));
        if let Some(what) = wanted {
            self.look_up(bridge, what);
        }
        if turn {
            self.turn_away();
            Self::start(bridge, &sandboxes::hold(&item, !item.held));
        }
        if rights {
            bridge.later(move |app| {
                app.pages.permissions.show_app(&item.key);
                app.go_to("APP PERMISSIONS");
            });
        }
    }

    // ---------- uninstalling ----------

    /// Finds out what would go. The admin helper makes the list of packages, so this can ask for the password.
    fn prepare(&mut self, bridge: &mut Bridge) {
        let Some(item) = self.chosen().filter(|i| i.stays.is_none()).cloned() else { return };
        if bridge.job.is_some() {
            return;
        }
        self.panel.renew();
        let (fix, found) = (uninstall::step(&item), self.found.clone().unwrap_or_default());
        let waits = fix.root && !bridge.admin.running();
        let how = How::doing(if waits { tr!("Waiting for your password") } else { tr!("Finding out what would go") });
        bridge.start(
            how,
            move |work| find_out(work, item, fix, &found),
            |app, result| {
                let halt = match result {
                    Ok(Ok(plan)) => return ask_all(app, plan),
                    Ok(Err(halt)) => halt,
                    Err(why) => Halt::Words(why),
                };
                match halt {
                    Halt::InTheWay(other) => run::in_the_way(app, panel, &other, |app, _| {
                        let page = &mut app.pages.uninstall;
                        if page.chosen().is_none() {
                            // somebody has searched for something else meanwhile
                            page.filter.clear();
                            page.shorten();
                        }
                        page.prepare(&mut app.bridge);
                    }),
                    Halt::Words(text) => panel(app).outcome = text,
                }
            },
        );
    }

    fn show_low(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let look = worn(ui);
        let words = if bridge.system.pm == Pm::None {
            tr!("The programs of this system come as one image, so only Flatpak and Snap apps can be uninstalled here.")
        } else {
            tr!("Apps that you put there by hand, AppImages and games of a launcher aren't listed: nothing on this PC knows which files are theirs.")
        };
        kit::dim(ui, words);
        ui.add_space(look.px(4.0));
        self.show_boxed(ui, bridge);
        let stays = self.stays();
        let can = stays.is_none() && self.chosen().is_some();
        let outcome = stays.clone().unwrap_or_else(|| self.panel.outcome.clone());
        let (mut start, mut hidden) = (false, false);
        kit::two_ends(
            ui,
            "low",
            look.px(260.0),
            |ui| {
                if !outcome.is_empty() {
                    kit::text(ui, outcome);
                }
            },
            |ui| {
                ui.add_enabled_ui(bridge.free(), |ui| {
                    let response = ui.add_enabled_ui(can, |ui| button(&tr!("Uninstall…")).main().show(ui)).inner;
                    start = response.on_disabled_hover_text(stays.unwrap_or_else(hint)).clicked();
                    if self.panel.again
                        && !self.looking
                        && (can || self.chosen().is_none())
                        && button(&tr!("Try failed steps again")).show(ui).clicked()
                    {
                        if can || self.chosen.is_some() {
                            start = true;
                            hidden = !can; // by what stands in the search field
                        } else {
                            // the app itself is gone, and only its files are left
                            bridge.later(|app| run::try_again(app, panel));
                        }
                    }
                    if let Some(run) = &self.panel.run
                        && button(&tr!("Summary")).show(ui).clicked()
                    {
                        bridge.show_summary(run.clone());
                    }
                });
            },
        );
        if hidden {
            self.filter.clear();
            self.shorten();
        }
        if start {
            self.prepare(bridge);
        }
    }

    fn show_list(&mut self, ui: &mut Ui, bridge: &Bridge) {
        let names = [tr!("App"), tr!("Installed as"), tr!("Version"), tr!("Size"), tr!("Its data")];
        let roomy = ui.available_width() > worn(ui).px(660.0);
        let wide = if roomy { [180.0, 230.0, 150.0, 90.0, 90.0] } else { [110.0, 100.0, 90.0, 80.0, 80.0] };
        let mut columns = vec![
            Column::rest(&names[0], wide[0]),
            Column::new(&names[1], wide[1]),
            Column::new(&names[2], wide[2]),
            Column::new(&names[3], wide[3]).right(),
        ];
        if self.has_boxed() {
            columns.push(Column::new(&names[4], wide[4]).right());
        }
        let title = tr!("Installed apps");
        let chosen = self.chosen.and_then(|n| self.shown.iter().position(|s| *s == n));
        let none = if self.lines.is_empty() { String::new() } else { nothing_fits() };
        let table = Table::new(&title, &columns, self.shown.len(), chosen).sorted(self.sort).reveal(std::mem::take(&mut self.reveal)).none(&none);
        let (lines, shown, rooms) = (&self.lines, &self.shown, &self.rooms);
        let touched = ui.add_enabled_ui(bridge.free(), |ui| {
            table.show(ui, |n, at| {
                let line = &lines[shown[n]];
                if at == DATA {
                    return Cell::new(rooms.get(&shown[n]).filter(|room| room.data > 0).map(|room| human(room.data)).unwrap_or_default());
                }
                let cell = Cell::new(&line.cells[at]);
                if at == NAME { cell.tip(&line.more) } else { cell }
            })
        });
        let touched = touched.inner;
        if let Some(n) = touched.chosen.and_then(|n| self.shown.get(n).copied()).filter(|n| Some(*n) != self.chosen) {
            self.chosen = Some(n);
            self.panel.renew(); // that was about another one
            self.turn_away();
        }
        if let Some(sort) = touched.sort {
            self.sort = sort;
            self.shorten();
        }
    }
}

/// Everything about what would go.
struct Plan {
    item: Item,
    fix: Fix,
    /// What the uninstall itself removes, line by line.
    lines: Vec<String>,
    /// What it leaves in the home folder.
    left: Vec<Left>,
    /// Other apps that go with it.
    others: Vec<String>,
    open: bool,
}

fn find_out(work: &Work, item: Item, fix: Fix, found: &[Item]) -> Result<Plan, Halt> {
    let (pc, pm) = (&work.pc, work.system.pm);
    let mut lines: Vec<String> = vec![];
    let code = if fix.root {
        work.admin.start(pc)?;
        if item.kind == apps::Kind::Package {
            run::look_who(work)?;
        }
        work.doing(tr!("Finding out what would go"));
        work.admin.act(pc, &format!("preview-{}", fix.id), &mut lines, &mut |_, _| {})?
    } else {
        fix.preview.as_ref().map_or(ended::MISSING, |preview| preview(pc, &mut lines).code)
    };
    if code != ended::DONE {
        lines.truncate(6);
        return Err(Halt::Words(if lines.is_empty() { tr!("The list couldn't be made.") } else { lines.join("\n") }));
    }
    let left = uninstall::left_by(pc, &item, found, &lines, pm).map_err(|e: keep::Unreadable| Halt::Words(e.to_string()))?;
    let others = if item.kind == apps::Kind::Package { uninstall::also(&item, &lines, found, pm) } else { vec![] };
    let open = uninstall::is_open(pc, &item, pm);
    Ok(Plan { item, fix, lines, left, others, open })
}

/// What the uninstall itself removes, and what it leaves alone.
fn what_goes(pc: &Pc, plan: &Plan, room: Option<Room>) -> Ask {
    let (item, name) = (&plan.item, printable(&plan.item.name, LONG));
    let mut ask = Ask::new(tr!("Uninstall {name}?", name)).title(tr!("UNINSTALL"));
    if plan.open {
        ask = ask.warn(tr!("{name} is open right now. Close it first, or it can write its files again.", name));
    }
    if !plan.others.is_empty() {
        ask = ask.warn(tr!("This also uninstalls: {names}.", names = printable(&plan.others.join(", "), 2000)));
    }
    let (remarks, packages): (Vec<&String>, Vec<&String>) = plan.lines.iter().partition(|line| line.starts_with("# "));
    ask = ask.part(match packages.len() {
        _ if item.kind != apps::Kind::Package => tr!("This {kind} app will be removed:", kind = item.kind.word()),
        0 | 1 => tr!("This package will be removed:"),
        n => tr!("{n} packages will be removed. If you see something that you use, answer no.", n),
    });
    ask = ask.part(packages.iter().map(|p| format!("  {p}")).collect::<Vec<_>>().join("\n"));
    for remark in remarks {
        ask = ask.part(&remark[2..]);
    }
    let folder = pc.home.join("snap").join(&item.key);
    if item.kind == apps::Kind::Snap && folder.is_dir() {
        if leftovers::holds_games(&folder) {
            ask = ask.warn(leftovers::about_games());
        }
        let size = room.filter(|room| room.data > 0).map(|room| format!(" ({})", human(room.data))).unwrap_or_default();
        let folder = path_shown(pc, &folder) + &size;
        ask = ask
            .warn(tr!("Snap deletes the data of the app with it: {folder}. That holds its settings, and can hold work, saves and sign-ins.", folder));
    }
    ask = ask.part(&plan.fix.note);
    if item.kind == apps::Kind::Flatpak {
        ask = ask.part(tr!(
            "What it shared with other Flatpak apps stays. \"Remove unused Flatpak runtimes\" on the Check-up page removes what nothing needs anymore."
        ));
    }
    ask.part(restore::holds(pc).unwrap_or_default())
}

/// A question about files that stay otherwise, and which ones go after a yes.
type Question = (Ask, Vec<Left>);

/// Asks for the uninstall, and then what of the files it leaves behind goes as well.
fn ask_all(app: &mut App, plan: Plan) {
    let (pc, page) = (&app.bridge.pc, &app.pages.uninstall);
    let ask = what_goes(pc, &plan, page.chosen.and_then(|n| page.rooms.get(&n)).copied());
    let row = |x: &Left| format!("{}  {}", path_shown(pc, &x.path), human(x.size));
    let (lost, easy): (Vec<Left>, Vec<Left>) = plan.left.iter().cloned().partition(|x| x.what == What::Data);
    let mut questions: VecDeque<Question> = VecDeque::new();
    if !easy.is_empty() {
        let kind = |x: &Left| if x.what == What::Cache { tr!("Cache") } else { tr!("Entry") };
        let rows: Vec<String> = easy.iter().map(|x| format!("  {}: {}", kind(x), row(x))).collect();
        let ask = Ask::new(tr!("Delete this as well?"))
            .part(tr!("It leaves this in your home folder, found by its name. The app makes a cache again when it needs one:"))
            .part(rows.join("\n"));
        questions.push_back((ask, easy));
    }
    for (n, x) in lost.into_iter().enumerate() {
        let mut ask = Ask::new(tr!("Delete these settings and data for good?"));
        if n == 0 {
            ask = ask.warn(tr!(
                "Settings, work, saves and sign-ins, also found by the name. If they stay, the app is as it was if you ever install it again. Deleted, they can't be brought back."
            ));
        }
        if leftovers::holds_games(&x.path) {
            ask = ask.warn(leftovers::about_games());
        }
        questions.push_back((ask.part(format!("  {}", row(&x))), vec![x]));
    }
    app.bridge.ask(ask, move |app, yes| if yes { ask_next(app, plan, questions, vec![]) } else { cancelled(app) });
}

fn cancelled(app: &mut App) {
    panel(app).outcome = tr!("Cancelled. Nothing was changed.");
}

fn ask_next(app: &mut App, plan: Plan, mut questions: VecDeque<Question>, mut also: Vec<Left>) {
    if app.bridge.refusing {
        return cancelled(app); // the window closes in the middle of the questions
    }
    let Some((ask, left)) = questions.pop_front() else { return go(app, plan, &also) };
    app.bridge.ask(ask, move |app, yes| {
        if yes {
            also.extend(left);
        }
        ask_next(app, plan, questions, also);
    });
}

fn go(app: &mut App, plan: Plan, also: &[Left]) {
    let Plan { item, fix, lines, left, .. } = plan;
    if left.is_empty() {
        let words = match item.kind {
            apps::Kind::Snap if item.classic => {
                tr!(
                    "It is a Snap app without a sandbox. What it keeps in your home folder outside of the folder snap, mostly in .config and .cache, stays."
                )
            }
            apps::Kind::Snap => String::new(), // the question has said it
            _ => tr!("Nothing that clearly belongs only to it was found in your home folder."),
        };
        if !words.is_empty() {
            app.bridge.tell(words);
        }
    }
    let (pc, pm) = (&app.bridge.pc, app.bridge.system.pm);
    let lists = [(fix.id.clone(), lines)].into();
    let fixes: Vec<Fix> = std::iter::once(fix).chain(also.iter().map(|x| uninstall::as_fix(pc, x, &item, pm))).collect();
    panel(app).list.rows = fixes.iter().map(|f| FixRow::new(f.clone(), true, None)).collect();
    run::run_fixes(app, panel, fixes.into_iter().enumerate().collect(), lists);
}

impl Page for Uninstall {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let look = worn(ui);
        let this = RefCell::new((self, bridge));
        around(
            ui,
            "uninstall",
            |ui| {
                let (page, bridge) = &mut *this.borrow_mut();
                kit::flow(ui, |ui| {
                    if ui.add_enabled_ui(!page.looking && bridge.free(), |ui| button(&rescan()).show(ui)).inner.clicked() {
                        page.look(bridge);
                    }
                    let (id, name) = (Id::unique("apps to uninstall"), tr!("Find an app"));
                    let field = kit::entry(ui, id, &mut page.filter, &name, look.px(240.0));
                    field.widget_info(|| {
                        let mut info = WidgetInfo::labeled(Role::TextInput, ui.is_enabled(), &name);
                        info.current_text_value = Some(page.filter.clone());
                        info
                    });
                    if field.changed() {
                        page.shorten();
                    }
                    let free = bridge.free() && page.asking.is_none();
                    if page.has_snap && button(&tr!("Snap update times…")).show_if(ui, free).clicked() {
                        page.look_up(bridge, Look::Times);
                    }
                });
                kit::dim(ui, &page.about);
                page.show_filling(ui, bridge);
            },
            Some(&mut |ui| {
                let (page, bridge) = &mut *this.borrow_mut();
                page.show_low(ui, bridge);
            }),
            |ui| {
                let (page, bridge) = &mut *this.borrow_mut();
                page.show_list(ui, bridge);
            },
        );
    }

    fn opened(&mut self, bridge: &mut Bridge) {
        if self.found.is_none() || std::mem::take(&mut self.old) {
            self.look(bridge);
        }
    }

    fn ran(&mut self, bridge: &mut Bridge) {
        if self.found.is_some() && std::mem::take(&mut self.old) {
            self.look(bridge);
        }
    }
}
