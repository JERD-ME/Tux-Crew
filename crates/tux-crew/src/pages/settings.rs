// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The settings. Each one holds at once.

use crew::pc::Pc;
use crew::sounds::{self, Sound};
use crew::step::Fix;
use crew::system::{Pm, System};
use crew::tools::{self, Looked};
use crew::updates::{self, Heard};
use crew::words::{self, tr as say};
use crew::{carry, menuentry, names, renew, tr};
use egui::Ui;

use super::Page;
use crate::about::{self, Licenses};
use crate::app::App;
use crate::bridge::{Bridge, Work};
use crate::kit::{self, button};
use crate::look::{self, EFFECTS, Effects, SCREENS, SIZES, worn};
use crate::output::Part;
use crate::picker::Wanted;
use crate::prompt::Ask;
use crate::run::run_one_fix;

pub struct SettingsPage {
    /// A newer release, when the user wants to be told.
    pub news: Option<updates::Answer>,
    /// What the question for a new version said.
    note: String,
    link: Option<String>,
    /// A version that was put in the place of this one, and opens the next time.
    waiting: Option<String>,
    asking: bool,
    tools: Tools,
    /// When it was asked by itself the last time in this window.
    looked: f64,
    menu: MenuState,
    /// The entry in the menu is being changed.
    at_menu: bool,
    /// The folder with the logs. A program says which one it is.
    logs: std::path::PathBuf,
}

/// The programs of others that the pages work with.
#[derive(Default)]
struct Tools {
    busy: bool,
    looked: Option<Looked>,
    /// The steps that install what waits.
    steps: Vec<Fix>,
    /// It didn't work.
    why: String,
}

/// Where the app stands in the menu of the desktop.
struct MenuState {
    note: String,
    there: bool,
    can: bool,
    /// There is an entry, also when it starts the app from another place.
    any: bool,
}

impl MenuState {
    fn now(pc: &Pc) -> MenuState {
        let (there, any, target) = (menuentry::in_menu(pc), menuentry::menu_file(pc).exists(), menuentry::menu_target(pc));
        let Some(target) = target else {
            return MenuState { note: tr!("Only when the app is started from its AppImage file."), there, can: false, any };
        };
        let menu_target = target.display().to_string();
        if menuentry::odd_place(pc) {
            let note = tr!(
                "The menu can't start the app from where it is now: a folder's name has a line break or broken letters in it. Rename that folder first."
            );
            return MenuState { note, there, can: false, any };
        }
        let note = if there {
            tr!(
                "It's in your app menu and starts {menu_target}. If you move that file, open it from its new place and press this again.",
                menu_target
            )
        } else {
            tr!("The entry will start {menu_target}, so put the file where you want to keep it first.", menu_target)
        };
        MenuState { note, there, can: true, any }
    }
}

/// Asks about a file with settings, and takes them over.
fn load(bridge: &mut Bridge, path: std::path::PathBuf) {
    bridge.aside(
        move |work| carry::read(&work.pc, &path),
        |app, found| {
            let found = match found.and_then(|found| found) {
                Ok(found) => found,
                Err(e) => return app.bridge.tell(tr!("The settings couldn't be loaded: {e}", e)),
            };
            let ask = Ask::new(tr!("Load these settings?"))
                .title(tr!("Load settings"))
                .part(tr!("In this file: {parts}.", parts = found.about()))
                .part(tr!(
                    "The choices here are replaced, and so are profiles with the same name. What the never-touch list here protects stays protected. The schedule and the alerts don't turn on by themselves."
                ))
                .part(tr!("The settings of now are saved first, in {path}.", path = carry::before(&app.bridge.pc).display().to_string()));
            app.bridge.ask(ask, move |app, yes| {
                if yes {
                    take_over(&mut app.bridge, found);
                }
            });
        },
    );
}

fn take_over(bridge: &mut Bridge, found: carry::Carried) {
    let settings = bridge.settings.all();
    let next = found.clone();
    let work = move |work: &Work| {
        carry::save(&work.pc, &settings, &carry::before(&work.pc))?;
        Ok::<_, String>(found.apply(&work.pc))
    };
    bridge.aside(work, move |app, done| {
        let problems = match done.and_then(|done| done) {
            Ok(problems) => problems,
            Err(e) => return app.bridge.tell(tr!("The settings of now couldn't be saved, so nothing was changed: {e}", e)),
        };
        next.choose(&app.bridge.settings);
        if let Some(code) = next.language.filter(|code| code != words::current()) {
            let _ = words::choose(&names::config(&app.bridge.pc).join("language"), &code);
            words::choose_now(&code);
        }
        let ctx = app.bridge.hand.ctx().clone();
        // a run that has begun meanwhile works with the lists of the pages
        if app.bridge.free() {
            app.speak(&ctx);
            app.bridge.tell(tr!("The settings are loaded."));
        } else {
            app.bridge.tell(tr!("The settings are loaded. Some of them count from the next start of the app on."));
        }
        for problem in problems {
            app.bridge.tell(tr!("Not taken over: {problem}", problem));
        }
    });
}

/// The update has ended, and may have worked.
fn updated(app: &mut App) {
    let page = &mut app.pages.settings;
    page.waiting = renew::waiting(&app.bridge.pc);
    if page.waiting.is_some() {
        (page.news, page.link) = (None, None);
        ask_to_start(&mut app.bridge);
    }
}

fn ask_to_start(bridge: &mut Bridge) {
    let ask = Ask::new(tr!("Start the new version now?")).part(tr!("This window closes, and that of the new version opens."));
    bridge.ask(ask, |app, yes| {
        if yes {
            app.again = true;
            app.close();
        }
    });
}

impl SettingsPage {
    pub fn new(bridge: &Bridge) -> SettingsPage {
        let note = tr!(
            "Asks GitHub for the newest release of Tux Crew, and the sources of your system for newer versions of the tools it works with, such as ClamAV or firewalld. Nothing is installed before you say so."
        );
        let waiting = renew::waiting(&bridge.pc);
        SettingsPage {
            news: None,
            note,
            link: None,
            waiting,
            asking: false,
            tools: Tools::default(),
            looked: -1.0,
            menu: MenuState::now(&bridge.pc),
            at_menu: false,
            logs: bridge.pc.log_dir(),
        }
    }

    /// Once a day, if the user turned it on. Says nothing unless there is something newer.
    pub fn look_for_news(&mut self, bridge: &mut Bridge) {
        let on = bridge.settings.on(updates::AUTO, false);
        self.show_news(updates::known(&bridge.settings).filter(|_| on));
        self.tools_by_themselves(bridge, on);
        if self.asking || !updates::due(&bridge.settings, bridge.pc.now()) {
            return;
        }
        self.asking = true;
        let work = |work: &Work| updates::ask_quietly(&work.pc);
        bridge.aside(work, |app, result: Result<Heard, String>| {
            let (page, b) = (&mut app.pages.settings, &app.bridge);
            page.asking = false;
            let Ok(heard) = result else { return };
            updates::remember(&b.settings, &heard, b.pc.now());
            if b.settings.on(updates::AUTO, false) {
                page.show_news(updates::known(&b.settings));
            }
        });
    }

    fn show_news(&mut self, found: Option<updates::Answer>) {
        let found = found.filter(|_| self.waiting.is_none());
        if let Some(found) = &found {
            (self.note, self.link) = (found.text.clone(), found.page.clone());
        }
        self.news = found;
    }

    fn tools_by_themselves(&mut self, bridge: &mut Bridge, on: bool) {
        if self.tools.busy || !on {
            return;
        }
        if tools::due(&bridge.settings, bridge.pc.now()) {
            return self.look_at_tools(bridge);
        }
        let found = tools::found(&bridge.settings);
        if self.tools.looked.is_none() && !found.is_empty() {
            self.ask_tools(bridge, move |pc, system| tools::known(pc, system, found), |_, _| {});
        }
    }

    /// Which tools are here, and what waits for them.
    fn look_at_tools(&mut self, bridge: &mut Bridge) {
        self.ask_tools(bridge, tools::look, |b, looked| tools::remember(&b.settings, looked, b.pc.now()));
    }

    fn ask_tools(
        &mut self,
        bridge: &mut Bridge,
        ask: impl FnOnce(&Pc, &System) -> Looked + Send + 'static,
        then: impl FnOnce(&Bridge, &Looked) + Send + 'static,
    ) {
        let system = bridge.system.clone();
        self.tools.busy = true;
        let work = move |work: &Work| {
            let looked = ask(&work.pc, &system);
            let steps = looked.steps(&work.pc, &system);
            (looked, steps)
        };
        bridge.aside(work, |app, result| {
            app.pages.settings.tools = match result {
                Ok((looked, steps)) => {
                    then(&app.bridge, &looked);
                    Tools { looked: Some(looked), steps, ..Tools::default() }
                }
                Err(error) => Tools { why: tr!("That didn't work: {error}", error), ..Tools::default() },
            };
        });
    }

    /// How many tools wait for an update, for the button at the top.
    pub fn tools_waiting(&self) -> usize {
        self.tools.looked.as_ref().map_or(0, |looked| looked.newer().count())
    }

    /// The window can stay open for days, so this comes once an hour.
    pub fn think(&mut self, bridge: &mut Bridge, now: f64) {
        if now > 3.0 && (self.looked < 0.0 || now - self.looked > 3600.0) {
            self.looked = now;
            self.look_for_news(bridge);
        }
    }

    fn check(&mut self, bridge: &mut Bridge) {
        (self.asking, self.note) = (true, tr!("Asking GitHub…"));
        bridge.aside(
            |work| updates::check(&work.pc),
            |app, result| {
                let page = &mut app.pages.settings;
                page.asking = false;
                match result {
                    Ok(Ok(answer)) => {
                        page.news = page.news.take().filter(|_| answer.page.is_some());
                        (page.note, page.link) = (answer.text, answer.page);
                    }
                    // what was known before is still true
                    Ok(Err(why)) => page.note = why,
                    Err(error) => page.note = tr!("That didn't work: {error}", error),
                }
            },
        );
    }

    /// The button for it is there.
    pub fn can_update(&self) -> bool {
        self.link.is_some() && !self.asking
    }

    /// Looks at the release once more, because the page can be open for days, and then asks.
    fn update(&mut self, bridge: &mut Bridge) {
        self.asking = true;
        bridge.aside(
            |work| renew::look(&work.pc),
            |app, found| {
                app.pages.settings.asking = false;
                match found.and_then(|found| found) {
                    // another question can be open by now, and its answer mustn't count for this one
                    Ok(_) if !app.bridge.free() => {
                        app.pages.settings.note = tr!("Something else is still open or running. Press \"Update now…\" again when that is done.");
                    }
                    Ok(release) => {
                        let fix = renew::fix(&app.bridge.pc, &release);
                        run_one_fix(&mut app.bridge, &fix, updated);
                    }
                    Err(why) => app.bridge.tell(Part::Warn(why)),
                }
            },
        );
    }

    fn versions(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        head(ui, tr!("New versions"));
        self.own_version(ui, bridge);
        self.draw_tools(ui, bridge);
        news_choice(ui, bridge);
        kit::dim(
            ui,
            tr!("Tux Crew itself and the tools it works with, only while this window is open. If something is found, a button appears at the top."),
        );
    }

    fn own_version(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let busy = self.asking || self.tools.busy;
        if let Some(tag) = &self.waiting {
            kit::text(ui, tr!("Version {tag} is in place. It opens the next time you start Tux Crew.", tag));
            kit::flow(ui, |ui| {
                if button(&tr!("Start the new version…")).show_if(ui, bridge.free()).clicked() {
                    ask_to_start(bridge);
                }
                if button(&tr!("Check for updates")).show_if(ui, !busy).clicked() {
                    self.look_at_tools(bridge);
                }
            });
            return;
        }
        let why_not = self.link.as_ref().and_then(|_| renew::why_not(&bridge.pc));
        kit::flow(ui, |ui| {
            if button(&tr!("Check for updates")).show_if(ui, !busy).clicked() {
                self.check(bridge);
                self.look_at_tools(bridge);
            }
            if self.link.is_some() && why_not.is_none() && button(&tr!("Update now…")).show_if(ui, !self.asking && bridge.free()).clicked() {
                self.update(bridge);
            }
            if let Some(link) = &self.link
                && button(&tr!("Open the download page")).show(ui).clicked()
            {
                bridge.open(link);
            }
        });
        kit::dim(ui, &self.note);
        if let Some(why) = why_not {
            kit::dim(ui, why);
        }
    }

    fn draw_tools(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let mut next = None;
        match &self.tools {
            Tools { busy: true, .. } => drop(kit::dim(ui, tr!("Looking at the tools…"))),
            Tools { looked: Some(looked), steps, .. } => {
                ui.add_space(worn(ui).px(6.0));
                kit::text(ui, looked.summary());
                kit::flow(ui, |ui| {
                    for fix in steps {
                        if button(&format!("{}…", fix.title)).show_if(ui, bridge.free()).clicked() {
                            next = Some(fix.clone());
                        }
                    }
                    if !looked.tools.is_empty() && button(&tr!("List the tools")).show(ui).clicked() {
                        bridge.show_output(4);
                        bridge.tell_all(&tr!("Tools that Tux Crew works with"), vec![looked.details(bridge.system.pm).into()]);
                    }
                });
            }
            Tools { why, .. } if !why.is_empty() => drop(kit::dim(ui, why)),
            _ => {}
        }
        if let Some(fix) = next {
            run_one_fix(bridge, &fix, |app| app.pages.settings.look_at_tools(&mut app.bridge));
        }
    }

    fn carry(&self, ui: &mut Ui, bridge: &mut Bridge) {
        head(ui, tr!("Save and load the settings"));
        let start = bridge.pc.home.join("tux-crew-settings.json");
        ui.add_enabled_ui(bridge.free(), |ui| {
            kit::flow(ui, |ui| {
                if button(&tr!("Save the settings to a file…")).show(ui).clicked() {
                    bridge.pick(&tr!("Save the settings"), Wanted::Save, &start, |app, path| {
                        let settings = app.bridge.settings.all();
                        let work = move |work: &Work| carry::save(&work.pc, &settings, &path).map(|()| path.display().to_string());
                        app.bridge.aside(work, |app, saved| match saved.and_then(|saved| saved) {
                            Ok(path) => app.bridge.tell(tr!("Saved as {path}", path)),
                            Err(e) => app.bridge.tell(tr!("It couldn't be saved: {e}", e)),
                        });
                    });
                }
                if button(&tr!("Load settings from a file…")).show(ui).clicked() {
                    let home = bridge.pc.home.clone();
                    bridge.pick(&tr!("Load settings"), Wanted::File(&["json"]), &home, |app, path| load(&mut app.bridge, path));
                }
            });
        });
        kit::dim(
            ui,
            tr!(
                "For another PC, or before you install the system again: the choices on this page, the never-touch list, the profiles and the temperatures of the alerts. The schedule isn't in it, because it needs your password, and neither are the history and the choice to look for updates once a day. The file names folders and programs you use, so only you can read it."
            ),
        );
    }

    /// The entry in the menu isn't being changed at the moment.
    pub fn can_change_menu(&self) -> bool {
        !self.at_menu
    }

    fn app_menu(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        head(ui, tr!("App menu"));
        let words = if self.menu.there { tr!("Update the app menu entry") } else { tr!("Add Tux Crew to the app menu") };
        let (mut add, mut remove) = (false, false);
        kit::flow(ui, |ui| {
            add = button(&words).show_if(ui, self.menu.can && self.can_change_menu()).clicked();
            if self.menu.any {
                remove = button(&tr!("Remove it from the app menu")).show_if(ui, self.can_change_menu()).clicked();
            }
        });
        if add || remove {
            self.at_menu = true;
            // the desktop is told as well, and some take their time to make their menu again
            let work = move |work: &Work| {
                let done = if add { menuentry::add_to_menu(&work.pc) } else { menuentry::remove_from_menu(&work.pc) };
                (done.map_err(|e| crew::text::reason(&e)), MenuState::now(&work.pc))
            };
            bridge.aside(work, move |app, result| {
                let page = &mut app.pages.settings;
                page.at_menu = false;
                let done = result.and_then(|(done, state)| {
                    page.menu = state;
                    done
                });
                match done {
                    Ok(()) => {}
                    Err(e) if add => app.bridge.tell(tr!("The entry couldn't be added: {e}", e)),
                    Err(e) => app.bridge.tell(tr!("The entry couldn't be removed: {e}", e)),
                }
            });
        }
        kit::dim(ui, &self.menu.note);
        if self.menu.any {
            kit::dim(ui, tr!("Removing only takes the entry and its picture away. The app, your settings, the schedule and the alerts stay."));
        }
    }
}

fn head(ui: &mut Ui, words: String) {
    ui.add_space(worn(ui).px(14.0));
    kit::title(ui, words);
}

/// A tick box for a setting that is on or off. True when it was changed.
fn setting(ui: &mut Ui, bridge: &Bridge, name: &str, usual: bool, words: &str) -> bool {
    let mut on = bridge.settings.on(name, usual);
    let changed = kit::tick(ui, &mut on, words).changed();
    if changed {
        bridge.settings.turn(name, on);
    }
    changed
}

pub fn news_choice(ui: &mut Ui, bridge: &mut Bridge) {
    if setting(ui, bridge, updates::AUTO, false, &tr!("Look for updates once a day")) {
        bridge.later(|app| app.pages.settings.look_for_news(&mut app.bridge));
    }
}

pub fn check_up_choice(ui: &mut Ui, bridge: &Bridge) {
    setting(ui, bridge, "check-up-at-start", true, &tr!("Start a check-up when the app opens"));
}

pub fn retro_choice(ui: &mut Ui, bridge: &mut Bridge) {
    bridge.redress |= setting(ui, bridge, look::RETRO, true, &tr!("Retro look, like an old computer"));
    kit::dim(ui, tr!("Turned off, the app takes the colors, light or dark, the fonts and the window frame from your desktop."));
}

pub fn colour_choice(ui: &mut Ui, bridge: &mut Bridge) {
    let now = look::colour_name(&bridge.settings);
    let names: Vec<String> = SCREENS.iter().map(|s| say(s.1, &[])).collect();
    let at = SCREENS.iter().position(|s| s.0 == now).unwrap_or(0);
    if let Some(n) = kit::one_of_all(ui, &tr!("Screen color"), at, &names, 4) {
        bridge.settings.set(look::COLOUR, SCREENS[n].0);
        bridge.redress = true;
    }
}

pub fn size_choice(ui: &mut Ui, bridge: &mut Bridge) {
    let retro = look::retro(&bridge.settings);
    let now = look::text_size(&bridge.settings, retro);
    let names: Vec<String> = SIZES.iter().map(|s| say(s.1, &[])).collect();
    let at = SIZES.iter().position(|s| s.0 == now).unwrap_or(1);
    if let Some(n) = kit::one_of_all(ui, &tr!("Text size"), at, &names, 5) {
        bridge.settings.set(look::size_name(retro), &SIZES[n].0.to_string());
        bridge.redress = true;
    }
}

pub fn effects_choice(ui: &mut Ui, bridge: &mut Bridge) {
    let now = look::effects(&bridge.settings);
    let names: Vec<String> = Effects::ALL.iter().map(|e| say(e.2, &[])).collect();
    let at = Effects::ALL.iter().position(|e| e.0 == now).unwrap_or(0);
    if let Some(n) = kit::one_of_all(ui, &tr!("Old-screen effects"), at, &names, 3) {
        bridge.settings.set(EFFECTS, Effects::ALL[n].1);
        bridge.redress = true;
    }
}

pub fn start_choices(ui: &mut Ui, bridge: &Bridge) {
    setting(ui, bridge, "startup-screen", true, &tr!("Startup screen"));
    kit::dim(ui, tr!("Two seconds like on an old computer. Any key skips it."));
    if !sounds::possible(&bridge.pc) {
        return;
    }
    let mut on = sounds::chosen(&bridge.settings);
    if kit::tick(ui, &mut on, &tr!("Terminal sounds")).changed() {
        bridge.settings.turn(sounds::SETTING, on);
        sounds::play(&bridge.pc, &bridge.settings, true, Sound::Done); // what it sounds like
    }
    kit::dim(ui, tr!("At the start, when something that took a while is done or has failed, and when a run waits for your answer."));
}

/// Each name in its own language.
pub fn language_choice(ui: &mut Ui, bridge: &mut Bridge) {
    let all = words::languages();
    if all.len() < 2 {
        return;
    }
    let names: Vec<String> = all.iter().map(|l| l.name.clone()).collect();
    let at = all.iter().position(|l| l.code == words::current()).unwrap_or(0);
    // a job that runs would mix the two
    let free = bridge.free();
    let chosen = ui.add_enabled_ui(free, |ui| kit::one_of_all(ui, &tr!("Language"), at, &names, 3)).inner;
    if let Some(n) = chosen {
        let file = names::config(&bridge.pc).join("language");
        match words::choose(&file, all[n].code) {
            Ok(()) => {
                words::choose_now(all[n].code);
                let ctx = ui.ctx().clone();
                bridge.later(move |app| app.speak(&ctx));
            }
            Err(e) => bridge.tell(tr!("That couldn't be saved: {strerror}.", strerror = crew::text::reason(&e))),
        }
    }
    if !all[at].reviewed {
        kit::dim(
            ui,
            tr!(
                "Translated by a program, and not checked by a person yet. If a text is unclear, switch to English before you delete or remove something. The output of system tools and the admin steps stays in English."
            ),
        );
    }
}

impl Page for SettingsPage {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let retro = look::retro(&bridge.settings);
        kit::scroll(ui, "settings", |ui| {
            kit::title(ui, tr!("Screen"));
            retro_choice(ui, bridge);
            if retro {
                colour_choice(ui, bridge);
            }
            kit::dim(ui, tr!("Text size"));
            size_choice(ui, bridge);
            if retro {
                kit::dim(
                    ui,
                    tr!(
                        "Old-screen effects: scan lines, a glow in the middle, dark corners, and the small block after READY at the top of the window blinks."
                    ),
                );
                effects_choice(ui, bridge);
            }
            if words::languages().len() > 1 {
                kit::dim(ui, tr!("Language"));
                language_choice(ui, bridge);
            }
            if retro {
                setting(ui, bridge, "retro-pointer", true, &tr!("Retro mouse pointer in the color of the screen"));
                if bridge.frames && crate::frame::possible(&bridge.system.desktop) {
                    setting(ui, bridge, "retro-frame", true, &tr!("Retro window frame, instead of the one of your desktop"));
                }
                start_choices(ui, bridge);
            }
            if ui.add_enabled_ui(bridge.free(), |ui| button(&tr!("Show the welcome screen again")).show(ui)).inner.clicked() {
                bridge.later(|app| app.tour(false));
            }

            head(ui, tr!("Check-up"));
            check_up_choice(ui, bridge);
            kit::dim(
                ui,
                tr!(
                    "It changes nothing, but your package manager can go online to look for updates. By itself, the app only goes online for new versions, and only if you turn that on below."
                ),
            );

            self.versions(ui, bridge);
            self.app_menu(ui, bridge);
            self.carry(ui, bridge);

            head(ui, tr!("Live output"));
            setting(ui, bridge, crate::bridge::LOOK_UPS, true, &tr!("Also show the commands with which pages look something up"));
            kit::dim(
                ui,
                tr!(
                    "The live output shows each command the app runs and what came back, as if you had typed it in a terminal. Without this, it leaves out what the pages look up when you open them. What the app does again and again, such as the graphs, never appears."
                ),
            );

            head(ui, tr!("Logs"));
            let folder = &self.logs;
            if button(&tr!("Open the logs folder")).show(ui).clicked() {
                match std::fs::create_dir_all(folder) {
                    Ok(()) => bridge.open(folder.display().to_string()),
                    Err(e) => bridge.tell(tr!("The folder couldn't be made: {e}", e = crew::text::reason(&e))),
                }
            }
            kit::dim(ui, tr!("Every run is saved in {log_dir}, with everything each step printed.", log_dir = folder.display().to_string()));

            head(ui, tr!("License"));
            if button(&tr!("Licenses and bundled components")).show(ui).clicked() {
                bridge.show_sheet(Licenses::new());
            }
            kit::dim(ui, about::short());

            ui.add_space(14.0);
            let pm = if bridge.system.pm == Pm::None { tr!("not supported here") } else { bridge.system.pm.word().into() };
            kit::dim(ui, format!("{} {}", names::NAME, crew::diary::build_date()));
            kit::dim(ui, tr!("{name}. Package manager: {pm}.", name = bridge.system.name, pm));
        });
    }

    fn opened(&mut self, bridge: &mut Bridge) {
        self.menu = MenuState::now(&bridge.pc);
        self.logs = bridge.pc.log_dir();
    }
}
