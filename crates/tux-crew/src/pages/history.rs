// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Every past run, what it did, and the space that all of them freed.

use std::path::Path;

use crew::history::{self, Kind, Run};
use crew::step::Mark;
use crew::text::{human, parts_of, reason};
use crew::words::Moment;
use crew::{schednote, tr, trn};
use egui::Ui;

use super::{Page, sections};
use crate::bridge::{Bridge, Work};
use crate::kit::{self, button};
use crate::look::worn;
use crate::prompt::Ask;
use crate::search;

/// Rows. A list of thousands would take long to draw.
const STEP: usize = 50;

/// "Friday 2026-12-25 at 10:24"
pub fn day_and_time(at: f64) -> String {
    let days = [tr!("Sunday"), tr!("Monday"), tr!("Tuesday"), tr!("Wednesday"), tr!("Thursday"), tr!("Friday"), tr!("Saturday")];
    let day = usize::try_from(parts_of(at)[6]).ok().and_then(|n| days.get(n)).cloned().unwrap_or_default();
    tr!("{days} {moment:%Y-%m-%d} at {moment:%H:%M}", days = day, moment = Moment(at))
}

/// A run as it stands in the list.
struct Line {
    kind: Kind,
    at: i64,
    freed: u64,
    mark: Mark,
    when: String,
    words: String,
    details: String,
    log: Option<String>,
    /// Its details are shown.
    open: bool,
}
impl Line {
    fn of(run: Run) -> Line {
        let freed = run.freed.unwrap_or(0);
        let more = if freed > 0 { tr!(" Freed {size}.", size = human(freed)) } else { String::new() };
        let details = run.text.trim_matches('\n');
        Line {
            kind: run.kind,
            at: run.at,
            freed,
            mark: match () {
                () if run.failed > 0 => Mark::Fail,
                () if !run.attention.is_empty() => Mark::Warn,
                () => Mark::Done,
            },
            when: day_and_time(run.at as f64),
            words: format!("{}: {}{more}", run.kind.title(), run.headline),
            details: if details.is_empty() { tr!("It left no details.") } else { details.into() },
            log: Path::new(&run.log).is_file().then_some(run.log),
            open: false,
        }
    }

    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let look = worn(ui);
        ui.add_space(look.px(3.0));
        let (mut turn, mut open_log) = (false, false);
        kit::two_ends(
            ui,
            "run",
            look.px(400.0),
            |ui| {
                ui.horizontal_top(|ui| {
                    kit::mark(ui, Some(self.mark));
                    let beside = ui.available_width() > look.px(520.0);
                    ui.vertical(|ui| {
                        ui.add_space(2.0);
                        if !beside {
                            kit::title(ui, &self.when);
                            kit::text(ui, &self.words);
                            return;
                        }
                        ui.horizontal_top(|ui| {
                            let start = ui.cursor().left();
                            kit::title(ui, &self.when);
                            ui.add_space((look.px(250.0) - (ui.cursor().left() - start)).max(0.0));
                            ui.vertical(|ui| kit::text(ui, &self.words));
                        });
                    });
                });
            },
            |ui| {
                if self.log.is_some() {
                    let name = tr!("Open the log: {when}", when = self.when);
                    open_log = button(&tr!("Open the log")).small().name(&name).show(ui).clicked();
                }
                let name = tr!("Details: {when}", when = self.when);
                turn = button(&tr!("Details")).small().on(self.open).name(&name).show(ui).clicked();
            },
        );
        self.open ^= turn;
        if self.open {
            ui.indent("details", |ui| kit::printed(ui, &self.when, &self.details, 16));
        }
        ui.add_space(look.px(3.0));
        if let (true, Some(log)) = (open_log, &self.log) {
            bridge.open(log);
        }
    }
}

pub struct History {
    /// None: they weren't read yet.
    lines: Option<Vec<Line>>,
    /// 0 for all, and then as in Kind::ALL.
    kind: usize,
    /// Those of this kind.
    found: Vec<usize>,
    shown: usize,
    about: String,
    /// How often they were read. Only the last answer counts.
    asked: usize,
}

impl History {
    pub fn new(_bridge: &Bridge) -> History {
        History { lines: None, kind: 0, found: vec![], shown: STEP, about: tr!("Looking…"), asked: 0 }
    }

    fn refresh(&mut self, bridge: &mut Bridge) {
        self.asked += 1;
        let number = self.asked;
        let work = |work: &Work| {
            history::take_over(&work.pc, &schednote::past(&work.pc));
            history::runs(&work.pc).into_iter().map(Line::of).collect::<Vec<Line>>()
        };
        bridge.aside(work, move |app, result| {
            let page = &mut app.pages.history;
            match result {
                Ok(mut lines) if page.asked == number => {
                    // whoever reads the details of a run goes on reading them
                    let open: Vec<_> = page.lines.iter().flatten().filter(|l| l.open).map(|l| (l.kind, l.at)).collect();
                    lines.iter_mut().for_each(|l| l.open = open.contains(&(l.kind, l.at)));
                    page.lines = Some(lines);
                    page.sort_out();
                }
                Err(error) => page.about = error,
                _ => {}
            }
        });
    }

    /// Only the kind that was chosen, and what stands above them.
    fn sort_out(&mut self) {
        let lines = self.lines.as_deref().unwrap_or_default();
        let kind = self.kind.checked_sub(1).and_then(|n| Kind::ALL.get(n));
        self.found = (0..lines.len()).filter(|n| kind.is_none_or(|k| *k == lines[*n].kind)).collect();
        self.about = if lines.is_empty() {
            tr!("No run yet. Each time you apply fixes or delete something, it is listed here.")
        } else {
            let freed = self.found.iter().fold(0u64, |sum, n| sum.saturating_add(lines[*n].freed));
            trn!("{n:,} run, {size} freed in total.", "{n:,} runs, {size} freed in total.", self.found.len(), size = human(freed))
        };
    }

    fn clear(&self, bridge: &mut Bridge) {
        let all = self.lines.as_ref().map_or(0, Vec::len);
        let all = trn!("{n:,} run is deleted.", "All {n:,} runs of every kind are deleted, not only those that are shown.", all);
        let about = tr!(
            "This also empties Past runs on the Schedule page. The schedule itself stays, and so do the logs, which are files in {log_dir}.",
            log_dir = bridge.pc.log_dir()
        );
        bridge.ask(Ask::new(tr!("Delete the whole history?")).part(all).part(about).warn(tr!("This can't be undone.")), |app, yes| {
            if !yes {
                return;
            }
            app.bridge.aside(
                |work| history::clear(&work.pc).map_err(|e| reason(&e)),
                |app, result| {
                    let page = &mut app.pages.history;
                    match result.and_then(|r| r) {
                        Ok(()) => page.refresh(&mut app.bridge),
                        Err(strerror) => page.about = tr!("It couldn't be deleted: {strerror}.", strerror),
                    }
                },
            );
        });
    }
}

impl Page for History {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let look = worn(ui);
        let kinds: Vec<String> = std::iter::once(tr!("All runs")).chain(Kind::ALL.map(Kind::title)).collect();
        let free = bridge.free() && self.lines.as_ref().is_some_and(|l| !l.is_empty());
        let (mut kind, mut clear) = (self.kind, false);
        let about = &self.about;
        let top = |ui: &mut Ui| {
            kit::two_ends(
                ui,
                "history",
                look.px(300.0),
                |ui| {
                    kit::flow(ui, |ui| {
                        kit::choice(ui, &tr!("Which runs"), &mut kind, &kinds);
                        if kit::wide(ui, about) > ui.available_size_before_wrap().x {
                            ui.end_row();
                        }
                        kit::text(ui, about);
                    });
                },
                |ui| clear = ui.add_enabled_ui(free, |ui| button(&tr!("Delete the whole history…")).show(ui)).inner.clicked(),
            );
        };
        let (lines, found, shown) = (self.lines.as_mut(), &self.found, &mut self.shown);
        sections(ui, "history", top, None, |ui| {
            // the list is another one each time
            search::quiet(ui, |ui| {
                let Some(lines) = lines else { return };
                for n in found.iter().take(*shown) {
                    ui.push_id(n, |ui| lines[*n].show(ui, bridge));
                }
                if found.len() > *shown && button(&tr!("Show older runs")).show(ui).clicked() {
                    *shown += STEP;
                }
            });
            ui.add_space(look.px(8.0));
            kit::dim(
                ui,
                tr!(
                    "Freed is what each disk had more free space after a run than before it. A disk that got fuller, such as with updates, isn't subtracted. What other programs wrote or deleted meanwhile is in it too."
                ),
            );
        });
        if kind != self.kind {
            (self.kind, self.shown) = (kind, STEP);
            self.sort_out();
        }
        if clear {
            self.clear(bridge);
        }
    }

    fn opened(&mut self, bridge: &mut Bridge) {
        self.refresh(bridge);
    }

    fn ran(&mut self, bridge: &mut Bridge) {
        self.refresh(bridge);
    }
}
