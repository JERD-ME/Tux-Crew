// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The check-up: how the PC is, with a line for each of its parts, a button to the page that knows more, and below it what can be done.

use std::collections::BTreeSet;

use crew::diary::Log;
use crew::history::Kind;
use crew::live::Record;
use crew::looks;
use crew::preview::{self, Preview};
use crew::report::Report;
use crew::step::{Fix, Mark, ended};
use crew::system::{Pm, System};
use crew::text::date;
use crew::{checks, dashboard, fixes, schedrun, tr};
use egui::Ui;

use super::checks::look;
use super::{Page, rescan, sections, starter};
use crate::app::App;
use crate::bridge::{Bridge, How, Work};
use crate::kit::{self, button};
use crate::look::worn;
use crate::output::Part;
use crate::rows::{self, Group};
use crate::run::{self, Halt, Panel};

pub struct CheckUp {
    pub panel: Panel,
    pub results: Vec<Report>,
    open: BTreeSet<String>,
    pub about: String,
    ran: bool,
    /// When all of it was looked at.
    at: f64,
    /// Disk health needs the password.
    needs_password: bool,
}

fn panel(app: &mut App) -> &mut Panel {
    &mut app.pages.checkup.panel
}

struct Found {
    smart: Option<Report>,
    fixes: Vec<Fix>,
    ticked: BTreeSet<String>,
}

fn smart(work: &Work) -> Option<Report> {
    let (code, out) = work.admin.ask(&work.pc, "smart").ok()?;
    smart_answer(code, &out)
}

/// None: it couldn't look, which isn't the same as disks that say nothing.
fn smart_answer(code: i32, out: &[String]) -> Option<Report> {
    (code == ended::DONE).then(|| checks::smart_result(&out.join("\n")))
}

impl CheckUp {
    pub fn new(bridge: &Bridge) -> CheckUp {
        let mut panel = Panel::new(Kind::Fixes, |app| {
            app.pages.checkup.about = tr!("What is marked DONE has been run. Rescan to see the new state. That only looks.");
        });
        panel.list.bare = true;
        let about = if bridge.settings.on("check-up-at-start", true) {
            tr!("The check-up only looks. It changes nothing.")
        } else {
            tr!("Press the button to start. The check-up only looks. It changes nothing.")
        };
        CheckUp { panel, results: vec![], open: BTreeSet::new(), about, ran: false, at: 0.0, needs_password: false }
    }

    pub fn run(&mut self, bridge: &mut Bridge) {
        if bridge.job.is_some() {
            return;
        }
        self.results.clear();
        self.needs_password = false; // an old answer about the disks must not look like a new one
        self.about = tr!("Checking. This changes nothing and takes about a minute.");
        let all = schedrun::checks_of("check-up");
        let how = How::doing(tr!("Starting")).steps(all.len());
        let work = move |work: &Work| {
            let mut log = Log::new(&work.pc, "check-up");
            let mut found = vec![];
            for one in all {
                work.doing(tr!("Checking: {item}", item = one.name));
                let new = look(work, one, Some(&mut log));
                found.extend(new.clone());
                work.act(move |app| app.pages.checkup.results.extend(new));
                work.step();
            }
            // without the password there is a button for it instead
            let smart = work.admin.running().then(|| smart(work)).flatten();
            if let Some(report) = &smart {
                log.write(&report.record());
            }
            found.extend(smart.clone());
            let (fixes, ticked) = fixes::available_fixes(&work.pc, &work.system, &found);
            Found { smart, fixes, ticked }
        };
        bridge.start(how, work, |app, result| app.pages.checkup.done(&app.bridge, result));
    }

    fn done(&mut self, bridge: &Bridge, result: Result<Found, String>) {
        let found = match result {
            Ok(found) => found,
            Err(error) => {
                self.panel.list.rows.clear(); // they were for the results of the last one
                self.about = tr!("The check-up stopped: {error}", error);
                return;
            }
        };
        match found.smart {
            Some(report) => self.results.push(report),
            None if bridge.pc.have("smartctl") => self.needs_password = true,
            None if bridge.system.pm != Pm::None => {
                self.results.push(Report::new(tr!("Disk health"), Mark::Info, tr!("Install the package \"smartmontools\" to check this")));
            }
            None => {}
        }
        looks::worst_first(&mut self.results);
        (self.ran, self.at) = (true, bridge.pc.now());
        self.count();
        self.panel.renew();
        // the head of the first group stands on the page
        let groups = vec![Group::new("main", "", ""), Group::new("slow", tr!("Slow checks"), "")];
        self.panel.list.fill(found.fixes, groups, &found.ticked);
        // next to the updates: what they would change
        let updates = ["upgrade", "flatpak-update"].into_iter().find(|id| self.panel.list.rows.iter().any(|r| r.fix.id == *id));
        for row in &mut self.panel.list.rows {
            row.more = (Some(row.fix.id.as_str()) == updates).then(|| tr!("What would change?"));
        }
    }

    fn count(&mut self) {
        let time = date(self.at, "%H:%M");
        self.about = tr!("Last check-up at {time}: {found}.", time, found = dashboard::verdict(&self.results));
    }

    fn check_smart(&mut self, bridge: &mut Bridge) {
        let work = |work: &Work| -> Result<Report, String> {
            let (code, out) = work.admin.ask(&work.pc, "smart").map_err(|e| e.to_string())?;
            smart_answer(code, &out).ok_or_else(|| tr!("The disks' health couldn't be read."))
        };
        bridge.start(How::doing(tr!("Waiting for your password, then reading disk health")), work, |app, result| {
            let page = &mut app.pages.checkup;
            match result.and_then(|r| r) {
                Ok(report) => {
                    page.results.push(report);
                    looks::worst_first(&mut page.results);
                    page.count();
                    page.needs_password = false;
                }
                Err(error) => page.panel.outcome = error,
            }
        });
    }

    fn show_low(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let listed = !self.panel.list.rows.is_empty();
        low_line(ui, bridge, &mut self.panel, panel, &tr!("Apply…"), listed);
    }
}

/// What the waiting updates would change. Only openSUSE needs the password for that.
fn preview_updates(bridge: &mut Bridge) {
    let zypper = bridge.system.pm == Pm::Zypper;
    let asking = tr!("Asking what the updates would change");
    let how = How::doing(if zypper && !bridge.admin.running() { tr!("Waiting for your password") } else { asking.clone() });
    let work = move |work: &Work| -> Result<Preview, Halt> {
        let (mut shown, mut lacks) = (vec![], false);
        if zypper {
            work.admin.start(&work.pc)?;
            run::look_who(work)?;
            work.doing(asking);
            let (code, out) = work.admin.ask(&work.pc, "preview-upgrade")?;
            // zypper also ends like this when the packages don't fit together, and then its answer says why
            if code != ended::DONE && !out.iter().any(|line| line.contains("<stream>")) {
                let first = out[..out.len().min(6)].join("\n");
                return Err(Halt::Words(if first.is_empty() { tr!("What the updates would change couldn't be found out.") } else { first }));
            }
            (shown, lacks) = (out, code == ended::PARTLY);
        }
        let mut found = preview::look(&work.pc, &work.system, &shown.join("\n"));
        if lacks && !found.notes.contains(&preview::some_sources()) {
            found.notes.push(preview::some_sources());
        }
        Ok(found)
    };
    bridge.start(how, work, |app, result| match result {
        Ok(Ok(found)) => show_updates(&mut app.bridge, &found),
        Ok(Err(why)) => app.pages.checkup.panel.outcome = why.to_string(),
        Err(why) => app.pages.checkup.panel.outcome = why,
    });
}

fn show_updates(bridge: &mut Bridge, found: &Preview) {
    let (summary, details) = (found.summary(), found.details());
    let more = details.strip_prefix(&summary).unwrap_or(&details).trim_matches('\n').to_string();
    let end = if found.packages.is_empty() {
        tr!("Nothing was installed.")
    } else {
        tr!("Nothing was installed. Tick \"Install system updates\" and press \"Apply…\" to do that.")
    };
    let parts: Vec<Part> = [summary, more, end].into_iter().filter(|t| !t.is_empty()).map(Part::Text).collect();
    bridge.show_text(&tr!("WHAT THE UPDATES WOULD CHANGE"), parts, 6);
}

/// The line below a list: what came out, and the buttons for it.
pub fn low_line(ui: &mut Ui, bridge: &mut Bridge, panel: &mut Panel, place: run::Place, words: &str, listed: bool) {
    end_line(ui, bridge, panel, place, words, listed, true);
}

/// saved: what is ticked can be kept as a profile. That is of no use for things that are there only once.
pub fn end_line(ui: &mut Ui, bridge: &mut Bridge, panel: &mut Panel, place: run::Place, words: &str, listed: bool, saved: bool) {
    let look = worn(ui);
    let free = bridge.free();
    let (outcome, again, run) = (panel.outcome.clone(), panel.again, panel.run.clone());
    let save: Vec<(String, String)> = panel.list.ticked().map(|r| (r.fix.id.clone(), r.fix.title.clone())).collect();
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
            ui.add_enabled_ui(free, |ui| {
                if listed && button(words).main().show(ui).clicked() {
                    bridge.later(move |app| run::apply(app, place));
                }
                if listed && saved {
                    let response = button(&tr!("Save as a profile…")).show(ui);
                    let about = tr!("Keeps what is ticked under a name, to run it again with one click on the page Schedule, under Profiles");
                    if response.on_hover_text(about).clicked() {
                        bridge.later(move |app| app.new_profile(save));
                    }
                }
                if again && button(&tr!("Try failed steps again")).show(ui).clicked() {
                    bridge.later(move |app| run::try_again(app, place));
                }
                if let Some(run) = run
                    && button(&tr!("Summary")).show(ui).clicked()
                {
                    bridge.show_summary(run);
                }
            });
        },
    );
}

impl Page for CheckUp {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let free = bridge.free();
        let (mut start, mut smart, mut look_first, mut go) = (false, false, false, None);
        let (words, about) = (if self.ran { rescan() } else { tr!("Run check-up") }, self.about.clone());
        // both ends of the page are drawn before the middle, which gets the rest
        let this = std::cell::RefCell::new((self, bridge));
        sections(
            ui,
            "check-up",
            |ui| start = starter(ui, this.borrow().1, &words, &about),
            Some(&mut |ui| {
                let (page, bridge) = &mut *this.borrow_mut();
                page.show_low(ui, bridge);
            }),
            |ui| {
                let (page, bridge) = &mut *this.borrow_mut();
                let (results, open) = (&page.results, &mut page.open);
                for (n, report) in results.iter().enumerate() {
                    if ui.push_id(n, |ui| rows::result_with(ui, report, open, free, None)).inner.go {
                        go.clone_from(&report.go);
                    }
                }
                if page.needs_password {
                    let waiting = Report::new(tr!("Disk health"), Mark::Info, tr!("Needs your password to read"));
                    smart = rows::result_with(ui, &waiting, open, free, Some(&tr!("Check disk health…"))).pressed;
                }
                if !page.panel.list.rows.is_empty() {
                    ui.add_space(10.0);
                    kit::title(ui, tr!("Fixes"));
                    kit::dim(ui, tr!("Ticked: the check-up found a reason for it. Nothing changes until you press \"Apply…\" and confirm."));
                    page.panel.list.show(ui, bridge.free());
                    look_first = page.panel.list.rows.iter_mut().any(|r| std::mem::take(&mut r.pressed));
                }
            },
        );
        let (page, bridge) = this.into_inner();
        if start {
            page.run(bridge);
        }
        if smart {
            page.check_smart(bridge);
        }
        if look_first {
            preview_updates(bridge);
        }
        if let Some(go) = go {
            bridge.later(move |app| app.go(&go));
        }
    }
}

/// For what is said about a system without a known package manager.
pub fn known(system: &System) -> bool {
    system.pm != Pm::None
}
