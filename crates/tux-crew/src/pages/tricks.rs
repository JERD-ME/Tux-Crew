// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view Winetricks & Protontricks of the page Gaming: installs components, fonts and settings of Windows for a game of Steam or for data of
//! Wine, and opens the windows of Wine that belong to them. Nothing is ticked to begin with.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use crew::cleanup::shown;
use crew::codecs;
use crew::system::Pm;
use crew::tr;
use crew::tricks::{self, Kind, OVERRIDES, Target, Toolbox, Verb, Window};
use egui::{Id, Ui};

use super::{Page, nothing_fits, rescan, sections};
use crate::app::App;
use crate::bridge::Bridge;
use crate::kit::{self, button};
use crate::look::worn;
use crate::picker::{DOWNLOADS, Wanted};
use crate::run;
use crate::tools::{Field, Form, install_hint};

/// What Wine can start.
const PROGRAMS: &[&str] = &["exe", "msi", "bat", "lnk"];

#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Dll,
    New,
}

#[derive(Default)]
pub struct Tricks {
    tools: Toolbox,
    /// None: Winetricks isn't here, or it says nothing that makes sense.
    verbs: Option<Vec<Verb>>,
    targets: Vec<Target>,
    /// What Winetricks has installed, by the folder of the data.
    installed: HashMap<PathBuf, BTreeSet<String>>,
    /// The folder of the chosen data. None: nobody has chosen yet, so it is the first one.
    at: Option<PathBuf>,
    /// One that somebody has looked for, beside those that the app finds.
    other: Option<Target>,
    /// This game of Steam should be chosen: its number, its name, and the folder of its Steam.
    wanted: Option<(u32, String, PathBuf)>,
    looked: bool,
    looking: bool,
    once_more: bool,
    error: String,
    /// 0: what games need most often.
    kind: usize,
    ticked: BTreeSet<String>,
    filter: String,
    /// The installers show their windows.
    windows: bool,
    form: Option<(Ask, Form)>,
    fresh: bool,
    text: String,
}

struct Found {
    tools: Toolbox,
    verbs: Option<Vec<Verb>>,
    targets: Vec<Target>,
    installed: HashMap<PathBuf, BTreeSet<String>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Look,
    Target(usize),
    Kind(usize),
    Untick,
    Install,
    Get,
    Flathub,
    Open(Window),
    Start,
    Folder,
    Other,
    Fill(Ask),
}

fn dll_form() -> Form {
    let how = |how: &str| match how {
        "native" => tr!("The file beside the game (native)"),
        "builtin" => tr!("Wine's own (builtin)"),
        "disabled" => tr!("None (disabled)"),
        _ => tr!("As usual (default)"),
    };
    let fields = vec![
        Field::text("dll", tr!("Name of the DLL")).hint("dinput8"),
        Field::choice("how", tr!("What to take"), OVERRIDES.iter().map(|one| (how(one), (*one).into())).collect()),
    ];
    Form::new(tr!("A DLL of a mod"), tr!("Go on…"), fields)
        .note(tr!("Many mods come as a DLL that is put beside the game, such as dinput8.dll or winhttp.dll. Wine only takes it when it is told so."))
}

fn new_form() -> Form {
    Form::new(tr!("New Windows data"), tr!("Go on…"), vec![Field::text("name", tr!("Name")).hint("office")])
        .note(tr!("A folder with a Windows of its own, for programs that aren't from Steam."))
}

impl Tricks {
    /// Another page wants to see the data of this game.
    pub fn show_game(&mut self, number: u32, name: &str, home: &Path) {
        self.wanted = Some((number, name.into(), home.into()));
        self.text.clear();
        self.form = None;
    }

    pub fn look(&mut self, bridge: &mut Bridge) {
        if self.looking {
            self.once_more = true;
            return;
        }
        self.looking = true;
        let (before, verbs, other) = (self.tools.clone(), self.verbs.clone(), self.other.clone());
        bridge.aside(
            move |work| {
                let tools = Toolbox::look(&work.pc);
                // the list takes a moment, and only another Winetricks has another one
                let verbs = verbs.filter(|_| tools == before).or_else(|| tools.verbs(&work.pc));
                let mut targets = tricks::targets(&work.pc);
                // its launcher can start it with another version meanwhile
                let other = other.filter(|other| targets.iter().all(|one| one.folder != other.folder));
                targets.extend(other.and_then(|other| tricks::chosen(&work.pc, &other.folder, &targets).ok()));
                let installed = targets.iter().map(|one| (one.folder.clone(), tricks::installed(one))).collect();
                Found { tools, verbs, targets, installed }
            },
            |app, found| app.pages.tricks.found(&mut app.bridge, found),
        );
    }

    fn found(&mut self, bridge: &mut Bridge, found: Result<Found, String>) {
        (self.looking, self.looked) = (false, true);
        if std::mem::take(&mut self.once_more) {
            return self.look(bridge);
        }
        self.error.clear();
        match found {
            Ok(Found { tools, verbs, targets, installed }) => {
                (self.tools, self.verbs, self.targets, self.installed) = (tools, verbs, targets, installed);
            }
            Err(error) => {
                self.error = tr!("The list couldn't be read: {error}", error);
                self.targets.clear();
            }
        }
        if let Some((number, name, home)) = self.wanted.take() {
            match self.targets.iter().find(|one| one.game.as_ref().is_some_and(|game| game.number == number && game.home == home)) {
                Some(target) => self.at = Some(target.folder.clone()),
                None => {
                    // not those of another game
                    self.at = Some(PathBuf::new());
                    self.text = tr!("{name} has no Windows data yet, or it runs with its version for Linux. Start it once with Proton first.", name)
                }
            }
        }
        let known: BTreeSet<&str> = self.verbs.iter().flatten().map(|verb| &verb.key[..]).collect();
        self.ticked.retain(|key| known.contains(&key[..]));
    }

    fn target(&self) -> Option<(usize, &Target)> {
        let at = self.at.as_ref().map_or(Some(0), |at| self.targets.iter().position(|one| one.folder == *at))?;
        self.targets.get(at).map(|one| (at, one))
    }

    /// The tools can work on these data.
    fn fits(&self, target: &Target) -> bool {
        target.unfit().is_none() && self.tools.missing(target).is_empty()
    }

    fn there(&self, key: &str) -> bool {
        self.target().and_then(|(_, one)| self.installed.get(&one.folder)).is_some_and(|all| all.contains(key))
    }

    fn chosen(&self) -> Vec<&Verb> {
        self.verbs.iter().flatten().filter(|verb| self.ticked.contains(&verb.key)).collect()
    }

    /// What is in the list, each part with its heading. What is looked for can be of any kind.
    fn listed(&self) -> Vec<(String, Vec<&Verb>)> {
        let all = self.verbs.as_deref().unwrap_or_default();
        let typed = self.filter.trim().to_lowercase();
        if typed.is_empty() {
            let list = match self.kind.checked_sub(1).and_then(|n| Kind::ALL.get(n)) {
                Some(kind) => all.iter().filter(|verb| verb.kind == *kind).collect(),
                None => tricks::often(all),
            };
            return vec![(String::new(), list)];
        }
        let fits = |verb: &&Verb| {
            let words = format!("{} {}", verb.key, verb.about).to_lowercase();
            typed.split_whitespace().all(|word| words.contains(word))
        };
        let of = |kind: &Kind| (kind.word(), all.iter().filter(|verb| verb.kind == *kind).filter(fits).collect::<Vec<_>>());
        Kind::ALL.iter().map(of).filter(|(_, list)| !list.is_empty()).collect()
    }

    // ---------- drawing ----------

    /// Which programs are missing, and how to get them.
    fn missing(&self, ui: &mut Ui, target: &Target, pm: Pm, flatpak: bool, free: bool) -> Option<Act> {
        let missing = self.tools.missing(target);
        let first = missing.first()?;
        let mut act = None;
        let words = tr!("This isn't installed, and it is needed here: {programs}.", programs = missing.join(", "));
        let how = install_hint(pm, &[(Pm::None, &missing.join(" "))]);
        kit::text(ui, format!("{words} {}", tr!("How to get it: {how}", how)));
        if pm == Pm::Apt {
            kit::dim(ui, tr!("On Debian it is in the part “contrib” of the sources, and on Ubuntu in “universe” or “multiverse”."));
        } else if pm == Pm::Pacman && missing.contains(&tricks::PROTONTRICKS) {
            kit::dim(ui, tr!("Arch itself doesn't have Protontricks, only its AUR and Flathub do. Some systems that are based on it have it."));
        }
        kit::flow(ui, |ui| {
            if pm != Pm::None && button(&tr!("Install it…")).show_if(ui, free).clicked() {
                act = Some(Act::Get);
            }
            if *first == tricks::PROTONTRICKS && flatpak && button(&tr!("Look for it on Flathub")).show_if(ui, free).clicked() {
                act = Some(Act::Flathub);
            }
        });
        act
    }

    fn top(&mut self, ui: &mut Ui, bridge: &Bridge, free: bool) -> Option<Act> {
        let look = worn(ui);
        let mut act = None;
        kit::dim(
            ui,
            tr!(
                "Some games and programs need parts of Windows that Proton and Wine don't have. Winetricks gets them. For games of Steam, Protontricks does that with their own version of Proton."
            ),
        );
        let target = self.target().map(|(at, one)| (at, one.clone()));
        kit::flow(ui, |ui| {
            if button(&rescan()).show_if(ui, free).clicked() {
                act = Some(Act::Look);
            }
            if !self.targets.is_empty() {
                kit::together(ui, "for", |ui| {
                    let title = tr!("Windows data of");
                    kit::text(ui, format!("{title}:"));
                    let empty = target.is_none().then(|| tr!("Nothing chosen"));
                    let more = usize::from(empty.is_some());
                    let mut now = target.as_ref().map_or(0, |(at, _)| *at);
                    let names: Vec<String> = empty.into_iter().chain(self.targets.iter().map(|one| one.name.clone())).collect();
                    if kit::choice_if(ui, free, &title, &mut now, &names) && now >= more {
                        act = Some(Act::Target(now - more));
                    }
                });
            }
            if button(&tr!("Another folder…")).show_if(ui, free).clicked() {
                act = Some(Act::Other);
            }
            if self.tools.wine && button(&tr!("New…")).name(&tr!("New Windows data…")).show_if(ui, free).clicked() {
                act = Some(Act::Fill(Ask::New));
            }
        });
        let status = match () {
            () if !self.looked => tr!("Looking…"),
            () if !self.error.is_empty() => self.error.clone(),
            () if target.is_none() && !self.targets.is_empty() => tr!("Choose the Windows data that you want to change."),
            () if target.is_none() => {
                tr!("There are no Windows data here yet. A game of Steam gets them when it starts with Proton for the first time.")
            }
            () => String::new(),
        };
        if !status.is_empty() {
            kit::dim(ui, status);
        }
        if !self.text.is_empty() {
            kit::text(ui, &self.text);
        }
        let Some((_, target)) = target else { return act };
        if let Some(wine) = &target.wine {
            kit::dim(
                ui,
                tr!("These data belong to a version of Wine of their own, so that one works on them: {file}", file = shown(&bridge.pc, wine)),
            );
        }
        let unfit = target.unfit();
        let missing = match &unfit {
            Some(why) => {
                kit::text(ui, why);
                None
            }
            None => self.missing(ui, &target, bridge.system.pm, bridge.pc.have("flatpak"), free),
        };
        let ready = free && self.fits(&target);
        if ready || !free || unfit.is_some() {
            kit::steady(ui, "windows", |ui| {
                kit::flow(ui, |ui| {
                    for (title, what) in [
                        (tr!("Wine's settings"), Act::Open(Window::Settings)),
                        (tr!("Registry"), Act::Open(Window::Registry)),
                        (tr!("Uninstall programs"), Act::Open(Window::Programs)),
                        (tr!("Run a program…"), Act::Start),
                        (tr!("DLL of a mod…"), Act::Fill(Ask::Dll)),
                    ] {
                        if button(&title).show_if(ui, ready).clicked() {
                            act = Some(what);
                        }
                    }
                    if button(&tr!("Open the folder")).show_if(ui, target.folder.is_dir()).clicked() {
                        act = Some(Act::Folder);
                    }
                });
            });
        }
        if self.verbs.is_some() {
            ui.add_space(look.px(4.0));
            kit::flow(ui, |ui| {
                kit::together(ui, "kind", |ui| {
                    let title = tr!("Show");
                    kit::text(ui, format!("{title}:"));
                    let mut names = vec![tr!("What games need most often")];
                    names.extend(Kind::ALL.map(Kind::word));
                    let mut now = self.kind;
                    if kit::choice(ui, &title, &mut now, &names) {
                        act = Some(Act::Kind(now));
                    }
                });
                kit::entry(ui, Id::unique("windows parts to find"), &mut self.filter, &tr!("Find a component"), look.px(260.0));
            });
        } else if self.looked && self.tools.missing(&target).is_empty() {
            kit::text(ui, tr!("Winetricks doesn't say what it can install."));
        }
        act.or(missing)
    }

    fn list(&mut self, ui: &mut Ui) {
        let look = worn(ui);
        let mut ticked = std::mem::take(&mut self.ticked);
        let listed = self.listed();
        if self.verbs.is_some() && listed.is_empty() {
            kit::dim(ui, nothing_fits());
        }
        for (title, list) in listed {
            if !title.is_empty() {
                kit::title(ui, title);
            }
            for verb in list {
                let mut on = ticked.contains(&verb.key);
                let there = if self.there(&verb.key) { tr!(" (installed)") } else { String::new() };
                if kit::tick(ui, &mut on, &format!("{}{there}: {}", verb.key, verb.about)).changed() {
                    if on {
                        ticked.insert(verb.key.clone());
                    } else {
                        ticked.remove(&verb.key);
                    }
                }
            }
            ui.add_space(look.px(8.0));
        }
        self.ticked = ticked;
    }

    fn low(&mut self, ui: &mut Ui, free: bool) -> Option<Act> {
        let ready = free && self.target().is_some_and(|(_, target)| self.fits(target));
        let any = !self.ticked.is_empty();
        let chosen: Vec<&str> = self.ticked.iter().map(String::as_str).collect();
        kit::dim(ui, if any { tr!("Ticked: {names}", names = chosen.join(", ")) } else { tr!("Tick what you want to install.") });
        let act = std::cell::Cell::new(None);
        let windows = &mut self.windows;
        kit::two_ends(
            ui,
            "low",
            worn(ui).px(200.0),
            |ui| {
                kit::flow(ui, |ui| {
                    if button(&tr!("Untick all")).show_if(ui, any).clicked() {
                        act.set(Some(Act::Untick));
                    }
                    kit::tick(ui, windows, &tr!("Show the windows of the installers"));
                });
            },
            |ui| {
                if button(&tr!("Install…")).main().show_if(ui, ready && any).clicked() {
                    act.set(Some(Act::Install));
                }
            },
        );
        act.get()
    }

    // ---------- doing ----------

    fn act(&mut self, bridge: &mut Bridge, act: Act) {
        self.text.clear();
        let target = self.target().map(|(_, one)| one.clone());
        match (act, target) {
            (Act::Look, _) => self.look(bridge),
            (Act::Target(at), _) => (self.at, self.form) = (self.targets.get(at).map(|one| one.folder.clone()), None),
            (Act::Kind(at), _) => (self.kind, self.filter) = (at, String::new()),
            (Act::Untick, _) => self.ticked.clear(),
            (Act::Install, Some(target)) => {
                let fix = target.install(&self.tools, &self.chosen(), self.windows);
                run::run_one_fix(bridge, &fix, |app| {
                    let page = &mut app.pages.tricks;
                    if app.bridge.worked {
                        page.ticked.clear();
                    }
                    page.look(&mut app.bridge);
                });
            }
            (Act::Get, Some(target)) => {
                let names: Vec<String> = self.tools.missing(&target).into_iter().map(String::from).collect();
                let title = tr!("Install {name}", name = names.join(", "));
                let fix = codecs::install(&names, None, title, tr!("It comes from the sources of your system."));
                run::run_one_fix(bridge, &fix, |app| {
                    app.pages.uninstall.forget();
                    app.pages.tricks.look(&mut app.bridge);
                });
            }
            (Act::Flathub, _) => bridge.later(|app| {
                app.pages.newapps.tool.find(tricks::PROTONTRICKS);
                app.pages.newapps.forget();
                app.go_to("GET NEW APPS");
            }),
            (Act::Open(window), Some(target)) => run::run_one_fix(bridge, &target.open(&self.tools, window), again),
            (Act::Start, Some(target)) => {
                bridge.pick_in(&tr!("A program for Windows"), Wanted::File(PROGRAMS), DOWNLOADS, move |app, file| {
                    let fix = target.start(&app.bridge.pc, &app.pages.tricks.tools, &file);
                    run::run_one_fix(&mut app.bridge, &fix, again);
                });
            }
            (Act::Folder, Some(target)) => bridge.open(&target.folder),
            (Act::Other, _) => {
                let home = bridge.pc.home.clone();
                bridge.pick(&tr!("The folder with the Windows data"), Wanted::Folder, &home, |app, folder| {
                    app.pages.tricks.take(&mut app.bridge, &folder);
                });
            }
            (Act::Fill(ask), _) => (self.form, self.fresh) = (Some((ask, if ask == Ask::Dll { dll_form() } else { new_form() })), true),
            _ => {}
        }
    }

    /// Somebody has chosen this folder.
    pub fn take(&mut self, bridge: &mut Bridge, folder: &Path) {
        // whatever comes out, nothing may go to the data of another game
        (self.at, self.form) = (Some(PathBuf::new()), None);
        self.text.clear();
        let folder = folder.to_path_buf();
        bridge.aside(
            move |work| tricks::chosen(&work.pc, &folder, &tricks::targets(&work.pc)),
            |app, found| {
                let page = &mut app.pages.tricks;
                match found.unwrap_or_else(|error| Err(tr!("The list couldn't be read: {error}", error))) {
                    Ok(target) => {
                        page.at = Some(target.folder.clone());
                        page.other = Some(target);
                        page.look(&mut app.bridge);
                    }
                    Err(why) => page.text = why,
                }
            },
        );
    }

    fn filled(&mut self, bridge: &mut Bridge) {
        let (target, tools) = (self.target().map(|(_, one)| one.clone()), self.tools.clone());
        let Some((ask, form)) = &mut self.form else { return };
        form.wrong("");
        let fix = match (*ask, target) {
            (Ask::Dll, Some(target)) => {
                target.override_dll(&tools, form.value("dll"), form.value("how"), self.verbs.as_deref().unwrap_or_default()).map(|fix| (None, fix))
            }
            (Ask::New, _) => tricks::create(&bridge.pc, form.value("name")).map(|(target, fix)| (Some(target.folder), fix)),
            _ => return,
        };
        match fix {
            Err(why) => form.wrong(why),
            Ok((folder, fix)) => run::run_one_fix(bridge, &fix, move |app| {
                let page = &mut app.pages.tricks;
                if app.bridge.worked {
                    (page.form, page.at) = (None, folder.or(page.at.take()));
                }
                page.look(&mut app.bridge);
            }),
        }
    }
}

fn again(app: &mut App) {
    app.pages.tricks.look(&mut app.bridge);
}

impl Page for Tricks {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let free = bridge.free() && !self.looking;
        let look = worn(ui);
        let (mut above, mut below, mut done) = (None, None, None);
        let listed = self.verbs.is_some() && self.target().is_some();
        let this = std::cell::RefCell::new(&mut *self);
        let mut low = |ui: &mut Ui| below = this.borrow_mut().low(ui, free);
        sections(
            ui,
            "tricks",
            |ui| {
                let mut page = this.borrow_mut();
                above = page.top(ui, bridge, free);
                let fresh = std::mem::take(&mut page.fresh);
                if let Some((_, form)) = &mut page.form {
                    ui.add_space(look.px(4.0));
                    done = form.show(ui, free, fresh);
                }
            },
            if listed { Some(&mut low) } else { None },
            |ui| {
                if listed {
                    this.borrow_mut().list(ui);
                }
            },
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

    /// A game can have started for the first time meanwhile.
    fn opened(&mut self, bridge: &mut Bridge) {
        self.look(bridge);
    }
}
