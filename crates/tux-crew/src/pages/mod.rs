// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The pages of the menu.

pub mod accounts;
pub mod alerts;
pub mod atstart;
pub mod auditlog;
pub mod backups;
pub mod bans;
pub mod bigfiles;
pub mod bluetooth;
pub mod boxed;
pub mod capture;
pub mod changed;
pub mod checks;
pub mod checkup;
pub mod clipboard;
pub mod clock;
pub mod confine;
pub mod containers;
pub mod controllers;
pub mod crashes;
pub mod defaults;
pub mod devfiles;
pub mod drives;
pub mod duplicates;
pub mod extensions;
pub mod firewall;
pub mod firmware;
pub mod gaming;
pub mod guide;
pub mod helpreport;
pub mod history;
pub mod holes;
pub mod info;
pub mod keep;
pub mod kernel;
pub mod launchers;
pub mod leaks;
pub mod logs;
pub mod loose;
pub mod modems;
pub mod netalerts;
pub mod netcheck;
pub mod netscan;
pub mod network;
pub mod newapps;
pub mod newpc;
pub mod oldgames;
pub mod online;
pub mod permissions;
pub mod photos;
pub mod points;
pub mod power;
pub mod printers;
pub mod privacy;
pub mod profiles;
pub mod raids;
pub mod recordings;
pub mod recover;
pub mod repairs;
mod rollback;
pub mod saves;
pub mod schedule;
pub mod sealed;
pub mod secureboot;
pub mod security;
pub mod serverdrives;
pub mod services;
pub mod settings;
pub mod sleep;
pub mod sources;
pub mod startup;
pub mod sticks;
pub mod sysaudit;
pub mod tasks;
pub mod timers;
pub mod tinker;
pub mod tricks;
pub mod tuning;
pub mod undoing;
pub mod uninstall;
pub mod usbguard;
pub mod vaults;
pub mod virus;

use std::collections::HashMap;

use crew::live::PACKAGE_STEPS;
use crew::pc::Pc;
use crew::step::Mark;
use crew::system::Pm;
use crew::{odd, tr, words};
use egui::{Frame, Panel, Ui};

use crate::bridge::Bridge;
use crate::kit;
use crate::look::worn;

pub trait Page {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge);
    /// It comes into view.
    fn opened(&mut self, _bridge: &mut Bridge) {}
    /// Another page comes into view.
    fn left(&mut self, _bridge: &mut Bridge) {}
    /// Which of its views is open, for a page with several, and how many there are.
    fn view(&mut self) -> Option<(&mut usize, usize)> {
        None
    }
    /// A job has ended while this page is in view.
    fn ran(&mut self, _bridge: &mut Bridge) {}
    /// The app ends. What is at work here has to be finished or left in a good state.
    fn finish(&mut self, _bridge: &mut Bridge) {}
}

/// The pages with several views, and what is in them. Every other page is one part of the same name.
const JOINED: &[(&str, &[&str])] = &[
    ("CRASHES AND LOGS", &["CRASHES", "LOGS"]),
    ("FIX SOMETHING", &["WHAT IS WRONG", "REPAIRS", "HELP REPORT", "RESTORE POINTS", "UNDO AN UPDATE", "SECURE BOOT"]),
    ("PRIVACY", &["CLEAN UP", "CLIPBOARD", "PHOTOS"]),
    ("FILES", &["BIG FILES", "DUPLICATES", "LOOSE ENDS", "CONTAINERS", "DEVELOPER FILES"]),
    ("APPS & SOURCES", &["INSTALLED APPS", "GET NEW APPS", "SANDBOXES", "SOFTWARE SOURCES", "MOVE TO A NEW PC"]),
    (
        "SECURITY",
        &[
            "SECURITY CHECK",
            "VIRUS SCAN",
            "BLOCKED PROGRAMS",
            "KNOWN HOLES",
            "FIRMWARE SECURITY",
            "USB DEVICES",
            "CHANGED FILES",
            "AUDIT LOG",
            "SYSTEM AUDIT",
            "CAMERA AND MIC",
            "APP PERMISSIONS",
            "BROWSER EXTENSIONS",
        ],
    ),
    ("FIREWALL", &["FIREWALL", "BLOCKED ADDRESSES", "ONLINE ACCESS", "NETWORK ALERTS"]),
    ("ACCOUNTS", &["ACCOUNTS", "LEAKED PASSWORDS"]),
    ("STARTUP", &["STARTUP", "TIMERS", "DEFAULT APPS"]),
    ("POWER", &["POWER", "SLEEP"]),
    ("CONNECTIONS", &["NETWORK", "NETWORK CHECK", "DEVICES & PORTS", "MOBILE MODEM", "BLUETOOTH", "PRINTERS"]),
    ("SCHEDULE", &["SCHEDULE", "PROFILES"]),
    ("BACKUPS", &["BACKUPS", "ENCRYPTED BACKUPS"]),
    ("DRIVES", &["DRIVES", "AT EACH START", "RAID", "SERVER DRIVES", "VERACRYPT", "RECOVER FILES", "WRITE A USB STICK"]),
    ("GAMING", &["GAMES", "CONTROLLERS", "PERFORMANCE", "WINETRICKS", "STEAMTINKERLAUNCH", "GAME SAVES", "LEFTOVER GAME DATA", "MEMORY & LIMITS"]),
    ("SYSTEM INFO", &["SYSTEM INFO", "KERNEL SETTINGS"]),
];

/// All parts of all pages, also those that are of no use on this PC.
pub fn every_part() -> Vec<&'static str> {
    let parts = |page| JOINED.iter().find(|(name, _)| *name == page).map_or_else(|| vec![page], |(_, parts)| parts.to_vec());
    crate::menu::pages(|_| true).into_iter().flat_map(|(_, page)| parts(page)).collect()
}

/// The parts that the pages of the menu consist of. Each is a page of its own to the code, whether it stands alone or beside others.
pub struct Pages {
    pub checkup: checkup::CheckUp,
    pub crashes: crashes::Crashes,
    pub logs: logs::Logs,
    pub guide: guide::Guide,
    pub repairs: repairs::Repairs,
    pub helpreport: helpreport::HelpReport,
    pub points: Option<points::Points>,
    pub privacy: privacy::Privacy,
    pub clipboard: clipboard::Clipboard,
    pub photos: photos::Photos,
    pub bigfiles: bigfiles::BigFiles,
    pub duplicates: duplicates::Duplicates,
    pub loose: loose::LooseEnds,
    pub containers: containers::Containers,
    pub devfiles: devfiles::DevFiles,
    pub uninstall: uninstall::Uninstall,
    pub newapps: newapps::NewApps,
    pub newpc: newpc::NewPc,
    pub security: security::Security,
    pub virus: virus::Virus,
    pub confine: confine::Confine,
    pub capture: capture::Capture,
    pub permissions: permissions::Permissions,
    pub firewall: firewall::Firewall,
    pub bans: bans::Bans,
    pub online: online::Online,
    pub netalerts: netalerts::NetAlerts,
    pub holes: holes::Holes,
    pub firmware: firmware::Firmware,
    pub usbguard: usbguard::UsbDevices,
    pub changed: changed::ChangedFiles,
    pub auditlog: auditlog::AuditLog,
    pub sysaudit: sysaudit::SystemAudit,
    pub accounts: accounts::Accounts,
    pub sources: sources::Sources,
    pub keep: keep::Keep,
    pub tasks: tasks::Tasks,
    pub info: info::Info,
    pub kernel: kernel::Kernel,
    pub alerts: alerts::Alerts,
    pub startup: startup::Startup,
    pub timers: timers::Timers,
    pub gaming: gaming::Gaming,
    pub saves: saves::Saves,
    pub oldgames: oldgames::OldGames,
    pub recordings: recordings::Recordings,
    pub controllers: controllers::Controllers,
    pub tricks: tricks::Tricks,
    pub tinker: tinker::Tinker,
    pub tuning: tuning::Tuning,
    pub power: power::Power,
    pub sleep: sleep::Sleep,
    pub drives: drives::Drives,
    pub atstart: atstart::AtStart,
    pub raids: raids::Raids,
    pub serverdrives: serverdrives::ServerDrives,
    pub recover: recover::RecoverFiles,
    pub vaults: vaults::VeraCrypt,
    pub netscan: netscan::DevicesAndPorts,
    pub modems: modems::MobileModems,
    pub sticks: sticks::Sticks,
    pub network: network::Network,
    pub netcheck: netcheck::NetCheck,
    pub bluetooth: bluetooth::Blue,
    pub defaults: defaults::Defaults,
    pub extensions: extensions::Extensions,
    pub leaks: leaks::Leaks,
    pub printers: printers::Printers,
    pub undoing: undoing::Undoing,
    pub secureboot: secureboot::SecureBoot,
    pub clock: clock::Time,
    pub schedule: schedule::SchedulePage,
    pub profiles: profiles::Profiles,
    pub backups: backups::Backups,
    pub sealed: sealed::EncryptedBackups,
    pub boxed: boxed::Sandboxes,
    pub history: history::History,
    pub settings: settings::SettingsPage,
    /// The parts that are of no use on this PC.
    left_out: Vec<&'static str>,
    /// What is chosen on each of the pages with several views.
    chosen: HashMap<&'static str, &'static str>,
    /// The part that knows that it is in view.
    told: Option<&'static str>,
    /// Other parts can be of use now, so the menu may have to change.
    pub fitted: bool,
}

impl Pages {
    pub fn new(bridge: &Bridge) -> Pages {
        let mut pages = Pages {
            checkup: checkup::CheckUp::new(bridge),
            crashes: crashes::Crashes::new(),
            logs: logs::Logs::new(bridge),
            guide: guide::Guide::new(),
            repairs: repairs::Repairs::default(),
            helpreport: helpreport::HelpReport::new(),
            points: points::Points::new(bridge),
            privacy: privacy::Privacy::new(),
            clipboard: clipboard::Clipboard::new(bridge),
            photos: photos::Photos::new(bridge),
            bigfiles: bigfiles::BigFiles::new(bridge),
            duplicates: duplicates::Duplicates::new(),
            loose: loose::LooseEnds::new(bridge),
            containers: containers::Containers::new(),
            devfiles: devfiles::DevFiles::new(),
            uninstall: uninstall::Uninstall::new(bridge),
            newapps: newapps::NewApps::new(bridge),
            newpc: newpc::NewPc::default(),
            security: security::Security::new(),
            virus: virus::Virus::new(bridge),
            confine: confine::Confine::new(bridge),
            capture: capture::Capture::default(),
            permissions: permissions::Permissions::default(),
            firewall: firewall::Firewall::new(bridge),
            bans: bans::Bans::new(bridge),
            online: online::Online::new(bridge),
            netalerts: netalerts::NetAlerts::new(bridge),
            holes: holes::Holes::new(bridge),
            firmware: firmware::Firmware::new(bridge),
            usbguard: usbguard::UsbDevices::new(bridge),
            changed: changed::ChangedFiles::new(bridge),
            auditlog: auditlog::AuditLog::new(bridge),
            sysaudit: sysaudit::SystemAudit::new(bridge),
            accounts: accounts::Accounts::new(bridge),
            sources: sources::Sources::new(bridge),
            keep: keep::Keep::new(bridge),
            tasks: tasks::Tasks::new(bridge),
            info: info::Info::new(bridge),
            kernel: kernel::Kernel::new(bridge),
            alerts: alerts::Alerts::new(bridge),
            startup: startup::Startup::new(bridge),
            timers: timers::Timers::new(bridge),
            gaming: gaming::Gaming::default(),
            power: power::Power::new(bridge),
            sleep: sleep::Sleep::new(bridge),
            drives: drives::Drives::new(bridge),
            atstart: atstart::AtStart::new(bridge),
            raids: raids::Raids::new(bridge),
            serverdrives: serverdrives::ServerDrives::new(bridge),
            netscan: netscan::DevicesAndPorts::new(bridge),
            modems: modems::MobileModems::new(bridge),
            sticks: sticks::Sticks::new(bridge),
            network: network::Network::new(bridge),
            netcheck: netcheck::NetCheck::new(),
            bluetooth: bluetooth::Blue::new(bridge),
            defaults: defaults::Defaults::new(bridge),
            extensions: extensions::Extensions::new(bridge),
            leaks: leaks::Leaks::new(bridge),
            printers: printers::Printers::new(bridge),
            undoing: undoing::Undoing::new(bridge),
            secureboot: secureboot::SecureBoot::new(bridge),
            clock: clock::Time::new(bridge),
            schedule: schedule::SchedulePage::new(bridge),
            profiles: profiles::Profiles::new(bridge),
            backups: backups::Backups::new(bridge),
            sealed: sealed::EncryptedBackups::new(bridge),
            boxed: boxed::Sandboxes::new(bridge),
            saves: saves::Saves::new(bridge),
            oldgames: oldgames::OldGames::default(),
            recordings: recordings::Recordings::default(),
            controllers: controllers::Controllers::new(bridge),
            recover: recover::RecoverFiles::new(bridge),
            vaults: vaults::VeraCrypt::new(bridge),
            tricks: tricks::Tricks::default(),
            tinker: tinker::Tinker::default(),
            tuning: tuning::Tuning::new(bridge),
            history: history::History::new(bridge),
            settings: settings::SettingsPage::new(bridge),
            left_out: vec![],
            chosen: HashMap::new(),
            told: None,
            fitted: false,
        };
        pages.fit(&bridge.pc, bridge.system.pm);
        pages
    }

    /// Finds out which parts are of use on this PC. What was installed meanwhile has one, too, and what is in view stays.
    pub fn fit(&mut self, pc: &Pc, pm: Pm) {
        self.left_out = left_out(pc, pm, self);
        let in_view = self.told.into_iter().chain(self.chosen.values().copied()).collect::<Vec<_>>();
        self.left_out.retain(|part| !in_view.contains(part));
        self.fitted = true;
        self.security.parts = every_part().into_iter().filter(|part| !self.left_out.contains(part)).collect();
    }

    /// The parts of a page that are of use on this PC.
    pub fn parts(&self, page: &'static str) -> Vec<&'static str> {
        let all = JOINED.iter().find(|(name, _)| *name == page).map_or_else(|| vec![page], |(_, parts)| parts.to_vec());
        all.into_iter().filter(|part| !self.left_out.contains(part)).collect()
    }

    /// The page that a part is on.
    pub fn page_of(&self, part: &'static str) -> &'static str {
        JOINED.iter().find(|(_, parts)| parts.contains(&part)).map_or(part, |(page, _)| page)
    }

    /// The part of a page that is in view.
    pub fn in_view(&self, page: &'static str) -> &'static str {
        let parts = self.parts(page);
        // where none is of use any more, the first one says so
        let first = || parts.first().or_else(|| JOINED.iter().find(|(name, _)| *name == page)?.1.first()).copied();
        self.chosen.get(page).copied().filter(|part| parts.contains(part)).or_else(first).unwrap_or(page)
    }

    /// Chooses a part on its page, which is what comes back. With the name of a page, that page as it was left.
    pub fn turn_to(&mut self, name: &'static str) -> &'static str {
        let page = self.page_of(name);
        // what leads somewhere also gets there: a page that seemed to be of no use here can have something to say
        if name != "RESTORE POINTS" || self.points.is_some() {
            self.left_out.retain(|part| *part != name);
        }
        if self.parts(page).contains(&name) {
            self.chosen.insert(page, name);
        }
        page
    }

    pub fn part(&mut self, name: &str) -> &mut dyn Page {
        match name {
            "CHECK-UP" => &mut self.checkup,
            "CRASHES" => &mut self.crashes,
            "LOGS" => &mut self.logs,
            "WHAT IS WRONG" => &mut self.guide,
            "REPAIRS" => &mut self.repairs,
            "HELP REPORT" => &mut self.helpreport,
            "RESTORE POINTS" if self.points.is_some() => self.points.as_mut().expect("it is there"),
            "CLEAN UP" => &mut self.privacy,
            "CLIPBOARD" => &mut self.clipboard,
            "PHOTOS" => &mut self.photos,
            "BIG FILES" => &mut self.bigfiles,
            "DUPLICATES" => &mut self.duplicates,
            "LOOSE ENDS" => &mut self.loose,
            "CONTAINERS" => &mut self.containers,
            "DEVELOPER FILES" => &mut self.devfiles,
            "UNDO AN UPDATE" => &mut self.undoing,
            "SECURE BOOT" => &mut self.secureboot,
            "INSTALLED APPS" => &mut self.uninstall,
            "GET NEW APPS" => &mut self.newapps,
            "MOVE TO A NEW PC" => &mut self.newpc,
            "SECURITY CHECK" => &mut self.security,
            "VIRUS SCAN" => &mut self.virus,
            "BLOCKED PROGRAMS" => &mut self.confine,
            "CAMERA AND MIC" => &mut self.capture,
            "APP PERMISSIONS" => &mut self.permissions,
            "FIREWALL" => &mut self.firewall,
            "BLOCKED ADDRESSES" => &mut self.bans,
            "ONLINE ACCESS" => &mut self.online,
            "NETWORK ALERTS" => &mut self.netalerts,
            "KNOWN HOLES" => &mut self.holes,
            "FIRMWARE SECURITY" => &mut self.firmware,
            "USB DEVICES" => &mut self.usbguard,
            "CHANGED FILES" => &mut self.changed,
            "AUDIT LOG" => &mut self.auditlog,
            "SYSTEM AUDIT" => &mut self.sysaudit,
            "ACCOUNTS" => &mut self.accounts,
            "SOFTWARE SOURCES" => &mut self.sources,
            "NEVER TOUCH" => &mut self.keep,
            "TASK MANAGER" => &mut self.tasks,
            "SYSTEM INFO" => &mut self.info,
            "KERNEL SETTINGS" => &mut self.kernel,
            "ALERTS" => &mut self.alerts,
            "STARTUP" => &mut self.startup,
            "BROWSER EXTENSIONS" => &mut self.extensions,
            "LEAKED PASSWORDS" => &mut self.leaks,
            "DEFAULT APPS" => &mut self.defaults,
            "TIMERS" => &mut self.timers,
            "GAMES" => &mut self.gaming,
            "GAME SAVES" => &mut self.saves,
            "LEFTOVER GAME DATA" => &mut self.oldgames,
            "PERFORMANCE" => &mut self.recordings,
            "CONTROLLERS" => &mut self.controllers,
            "WINETRICKS" => &mut self.tricks,
            "STEAMTINKERLAUNCH" => &mut self.tinker,
            "MEMORY & LIMITS" => &mut self.tuning,
            "POWER" => &mut self.power,
            "SLEEP" => &mut self.sleep,
            "DRIVES" => &mut self.drives,
            "AT EACH START" => &mut self.atstart,
            "RAID" => &mut self.raids,
            "RECOVER FILES" => &mut self.recover,
            "VERACRYPT" => &mut self.vaults,
            "SERVER DRIVES" => &mut self.serverdrives,
            "WRITE A USB STICK" => &mut self.sticks,
            "NETWORK" => &mut self.network,
            "NETWORK CHECK" => &mut self.netcheck,
            "DEVICES & PORTS" => &mut self.netscan,
            "MOBILE MODEM" => &mut self.modems,
            "BLUETOOTH" => &mut self.bluetooth,
            "PRINTERS" => &mut self.printers,
            "DATE & TIME" => &mut self.clock,
            "SCHEDULE" => &mut self.schedule,
            "PROFILES" => &mut self.profiles,
            "BACKUPS" => &mut self.backups,
            "ENCRYPTED BACKUPS" => &mut self.sealed,
            "SANDBOXES" => &mut self.boxed,
            "HISTORY" => &mut self.history,
            "SETTINGS" => &mut self.settings,
            _ => unreachable!("every part of a page is listed here"),
        }
    }

    /// What was in view before is told that it no longer is, and what is there now that it is.
    pub fn settle(&mut self, page: &'static str, bridge: &mut Bridge) {
        let now = self.in_view(page);
        if self.told != Some(now) {
            if let Some(before) = self.told.replace(now) {
                self.part(before).left(bridge);
            }
            self.part(now).opened(bridge);
        }
    }

    /// Draws a page, with a button for each of its views if there are several.
    pub fn show(&mut self, page: &'static str, ui: &mut Ui, bridge: &mut Bridge) {
        let parts = self.parts(page);
        if parts.len() > 1 {
            let now = self.in_view(page);
            let mut at = parts.iter().position(|part| *part == now).unwrap_or(0);
            let names: Vec<String> = parts.iter().map(|part| words::page_name(part)).collect();
            kit::views(ui, &mut at, &names);
            self.turn_to(parts[at]);
            self.settle(page, bridge);
        }
        let part = self.in_view(page);
        not_understood(ui, bridge, part);
        self.part(part).show(ui, bridge);
    }

    /// A job has ended.
    pub fn ran(&mut self, page: &'static str, bridge: &mut Bridge) {
        self.part(self.in_view(page)).ran(bridge);
    }

    /// These steps have run. What lists apps or sources reads them again when it comes into view.
    pub fn changed_by<'a>(&mut self, bridge: &Bridge, verbs: impl IntoIterator<Item = &'a str>) {
        if verbs.into_iter().any(|verb| PACKAGE_STEPS.contains(&verb) || verb.contains("source") || verb.contains("codecs")) {
            self.uninstall.forget();
            self.newapps.forget();
            self.sources.forget();
            self.security.forget();
            self.holes.forget();
            self.fit(&bridge.pc, bridge.system.pm); // a tool that is new or gone has a page or none
        }
    }

    pub fn finish(&mut self, bridge: &mut Bridge) {
        for name in ["TASK MANAGER", "APP PERMISSIONS", "STARTUP", "CONTROLLERS"] {
            self.part(name).finish(bridge);
        }
    }
}

/// Says above a page when a program behind it answered in a way that nobody here understands. Otherwise the page would be empty or wrong
/// without a word.
fn not_understood(ui: &mut Ui, bridge: &mut Bridge, part: &str) {
    let programs = odd::at(&bridge.pc, part);
    if programs.is_empty() {
        return;
    }
    let program = programs.join(", ");
    ui.horizontal_top(|ui| {
        kit::mark(ui, Some(Mark::Warn));
        ui.vertical(|ui| {
            kit::text(
                ui,
                tr!(
                    "Tux Crew doesn't understand what {program} says, so something can be missing or wrong here. A newer version of Tux Crew may know it. The help report has the answer in it.",
                    program
                ),
            );
            if kit::button(&tr!("Open the help report")).small().show(ui).clicked() {
                bridge.later(|app| app.go_to("HELP REPORT"));
            }
        });
    });
    ui.add_space(worn(ui).px(8.0));
}

fn left_out(pc: &Pc, pm: Pm, pages: &Pages) -> Vec<&'static str> {
    let games = crew::gametools::any(pc);
    let useful = [
        ("CLIPBOARD", crew::clipboard::any(pc)),
        ("CONTAINERS", crew::containers::any(pc)),
        ("DEVELOPER FILES", crew::devfiles::any(pc)),
        ("BLUETOOTH", !pc.list("/sys/class/bluetooth").is_empty()),
        ("PRINTERS", crew::printers::any(pc)),
        ("GAMES", games),
        ("PERFORMANCE", games || pc.have(crew::recordings::PROGRAM)),
        ("CONTROLLERS", games || crew::controllers::any(pc)),
        ("WINETRICKS", crew::tricks::any(pc)),
        ("STEAMTINKERLAUNCH", crew::steam::library::any(pc)),
        ("MEMORY & LIMITS", games),
        ("GAME SAVES", crew::steam::library::any(pc)),
        ("LEFTOVER GAME DATA", crew::steam::left::any(pc)),
        ("RESTORE POINTS", pages.points.is_some()),
        ("UNDO AN UPDATE", crew::undoing::any(pc, pm)),
        ("SECURE BOOT", crew::signing::any(pc)),
        ("GET NEW APPS", crew::newapps::any(pc)),
        ("APP PERMISSIONS", pc.have("flatpak") || pc.have("snap")),
        ("BLOCKED PROGRAMS", crew::confine::state(pc).is_some()),
        ("BLOCKED ADDRESSES", crew::bans::any(pc)),
        ("ONLINE ACCESS", crew::snitch::any(pc)),
        ("NETWORK ALERTS", crew::suricata::any(pc)),
        ("KNOWN HOLES", crew::holes::any(pc, pm)),
        ("FIRMWARE SECURITY", crew::hsi::any(pc)),
        ("USB DEVICES", crew::usb::any(pc)),
        ("CHANGED FILES", crew::aide::any(pc)),
        ("AUDIT LOG", crew::auditlog::any(pc)),
        ("SYSTEM AUDIT", crew::lynis::any(pc)),
    ];
    useful.into_iter().filter(|(_, useful)| !useful).map(|(part, _)| part).collect()
}

/// What most pages look like: a line that stays at the top, one that stays at the bottom, and between them what scrolls.
pub fn sections(ui: &mut Ui, name: &str, top: impl FnOnce(&mut Ui), low: Option<&mut dyn FnMut(&mut Ui)>, middle: impl FnOnce(&mut Ui)) {
    around(ui, name, top, low, |ui| kit::scroll(ui, name, middle));
}

/// The same around something that scrolls by itself, such as a table. Where too little room is left for that, such as above a high live output,
/// all of it scrolls together.
pub fn around(ui: &mut Ui, name: &str, top: impl FnOnce(&mut Ui), low: Option<&mut dyn FnMut(&mut Ui)>, middle: impl FnOnce(&mut Ui)) {
    let mut top = Some(top);
    let mut top = |ui: &mut Ui| top.take().into_iter().for_each(|top| top(ui));
    between(ui, name, Some(&mut top), low, middle);
}

type Draw<'a> = &'a mut dyn FnMut(&mut Ui);

/// The same with only one of both.
pub fn between(ui: &mut Ui, name: &str, mut top: Option<Draw>, low: Option<Draw>, middle: impl FnOnce(&mut Ui)) {
    let look = worn(ui);
    let id = ui.scope_id().with((name, "both ends"));
    let room = ui.available_height();
    let tight = |ends: f32| room - ends < look.px(130.0);
    // there was too little room of this height, and how high both ends were when all of it scrolled
    let before = ui.data(|d| d.get_temp::<(f32, Option<f32>)>(id)).filter(|(old, _)| *old == room);
    let ends = std::cell::Cell::new(0.0);
    let measured = |ui: &mut Ui, draw: &mut dyn FnMut(&mut Ui)| {
        let drawn = ui.scope(|ui| draw(ui)).response.rect;
        ends.set(ends.get() + drawn.height());
    };
    let (has_top, has_low) = (top.is_some(), low.is_some());
    let mut draw_top = |ui: &mut Ui| {
        if let Some(top) = &mut top {
            top(ui);
            ui.add_space(look.px(6.0));
        }
    };
    let mut low = low;
    let mut draw_low = |ui: &mut Ui| {
        if let Some(low) = &mut low {
            ui.add_space(look.px(6.0));
            low(ui);
        }
    };
    if before.is_some() {
        kit::scroll(ui, &format!("{name}, all of it"), |ui| {
            measured(ui, &mut draw_top);
            let size = egui::vec2(ui.available_width(), look.px(230.0));
            ui.allocate_ui(size, |ui| {
                ui.set_min_size(size);
                middle(ui);
            });
            measured(ui, &mut draw_low);
        });
    } else {
        let bare = |panel: Panel| panel.frame(Frame::NONE).show_separator_line(false).resizable(false).min_size(0.0);
        if has_top {
            bare(Panel::top(egui::Id::unique((name, "top")))).show(ui, |ui| measured(ui, &mut draw_top));
        }
        if has_low {
            bare(Panel::bottom(egui::Id::unique((name, "low")))).show(ui, |ui| measured(ui, &mut draw_low));
        }
        middle(ui);
    }
    // The ends aren't equally high in both ways, so it only goes back when they got lower. Otherwise it could change in every frame.
    let ends = ends.get();
    let next = match before {
        Some((_, Some(old))) if ends < old - 0.5 && !tight(ends) => None,
        Some(_) => Some((room, Some(ends))),
        None => tight(ends).then_some((room, None)),
    };
    if next != before {
        ui.data_mut(|d| {
            if let Some(next) = next {
                d.insert_temp(id, next);
            } else {
                d.remove::<(f32, Option<f32>)>(id);
            }
        });
    }
    if next.is_some() != before.is_some() {
        ui.ctx().request_discard("the ends of the page have another height");
    }
}

/// A button and beside it what came of it, such as "Rescan" and "Checked at 10:24".
pub fn starter(ui: &mut Ui, bridge: &Bridge, words: &str, about: &str) -> bool {
    head(ui, bridge.free(), words, about)
}

/// The first line of a page: the button that looks again, and a hint. can: it can be pressed now.
pub fn head(ui: &mut Ui, can: bool, words: &str, about: &str) -> bool {
    let beside = ui.available_width() - kit::wide(ui, words) - worn(ui).px(32.0);
    if kit::wide(ui, about) > beside * 3.0 {
        // in a narrow window it would be a long and thin column
        let pressed = kit::button(words).show_if(ui, can).clicked();
        kit::dim(ui, about);
        return pressed;
    }
    let mut pressed = false;
    ui.horizontal_top(|ui| {
        pressed = kit::button(words).show_if(ui, can).clicked();
        ui.vertical(|ui| {
            ui.add_space(worn(ui).px(3.0));
            kit::dim(ui, about);
        });
    });
    pressed
}

/// Beside a list from which the search field has taken everything.
pub fn nothing_fits() -> String {
    tr!("Nothing in the list fits what you typed.")
}

/// The button of a page that has a list already.
pub fn rescan() -> String {
    tr!("Rescan")
}
