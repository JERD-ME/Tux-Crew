// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The lists that several pages have: what a check found, and what can be done about it.

use std::collections::BTreeSet;

use crew::report::Report;
use crew::step::{Ended, Fix, Mark, verbless};
use crew::text::human;
use crew::tr;
use crew::words;
use egui::{Ui, vec2};

use crate::kit::{self, Edge, button};
use crate::look::worn;
use crate::search;

/// The group whose items can't be brought back.
pub const PERMANENT: &str = "permanent";

/// What was done with a row.
#[derive(Default)]
pub struct Touched {
    /// Its button was pressed.
    pub pressed: bool,
    /// The one that leads to the page with more about it.
    pub go: bool,
}

/// One check: a mark, a title, a one-line answer, and the full numbers behind it.
pub fn result(ui: &mut Ui, report: &Report, open: &mut BTreeSet<String>) {
    result_with(ui, report, open, true, None);
}

/// The same with a button: the one for the fix that comes with the report, or `own`. usable: it can be pressed now.
pub fn result_with(ui: &mut Ui, report: &Report, open: &mut BTreeSet<String>, usable: bool, own: Option<&str>) -> Touched {
    let look = worn(ui);
    let mut touched = Touched::default();
    ui.add_space(look.px(3.0));
    kit::two_ends(
        ui,
        ("result", &report.title),
        look.px(420.0),
        |ui| {
            let beside = ui.available_width() > look.px(480.0);
            ui.horizontal_top(|ui| {
                kit::mark(ui, Some(report.status));
                ui.vertical(|ui| {
                    ui.add_space(2.0);
                    if !beside {
                        kit::title(ui, &report.title); // not in a line of its own: there it would not wrap
                        kit::text(ui, &report.summary);
                        return;
                    }
                    ui.horizontal_top(|ui| {
                        let start = ui.cursor().left();
                        kit::title(ui, &report.title);
                        let gap = look.px(210.0) - (ui.cursor().left() - start);
                        ui.add_space(gap.max(look.px(8.0)));
                        ui.vertical(|ui| kit::text(ui, &report.summary));
                    });
                });
            });
        },
        |ui| {
            let words =
                own.map(String::from).or_else(|| report.fix.as_ref().map(|fix| if fix.free { fix.title.clone() } else { format!("{}…", fix.title) }));
            if let Some(words) = words {
                touched.pressed = ui.add_enabled_ui(usable, |ui| button(&words).small().show(ui)).inner.clicked();
            }
            if let Some(go) = &report.go {
                let name = go.name.clone().unwrap_or_else(|| words::page_name(go.part));
                let about = tr!("Open {page}, which has more about: {title}", page = name, title = report.title);
                touched.go = button(&name).small().name(&about).show(ui).on_hover_text(tr!("Goes to the page that has more about it")).clicked();
            }
            if !report.details.is_empty() {
                let shown = open.contains(&report.title);
                let name = tr!("Details: {title}", title = report.title);
                if button(&tr!("Details")).small().on(shown).name(&name).show(ui).clicked() && !open.remove(&report.title) {
                    open.insert(report.title.clone());
                }
            }
        },
    );
    if !report.details.is_empty() && open.contains(&report.title) {
        ui.indent(("details", &report.title), |ui| kit::printed(ui, &report.title, &report.details, 14));
    }
    ui.add_space(look.px(3.0));
    touched
}

/// One thing to run. When it is finished, it stays in the list as done, and can't be ticked again until the next look.
pub struct FixRow {
    pub fix: Fix,
    /// Shorter than the name of the fix, below the name of its app.
    pub title: String,
    pub on: bool,
    pub mark: Option<Mark>,
    pub state: String,
    pub done: bool,
    pub failed: bool,
    /// The text of another button in this line, and whether it was pressed.
    pub more: Option<String>,
    pub pressed: bool,
    /// The choice that is in use, for a fix with options.
    now: usize,
}

impl FixRow {
    pub fn new(fix: Fix, on: bool, title: Option<String>) -> FixRow {
        let title = title.unwrap_or_else(|| fix.title.clone());
        let mut row = FixRow {
            now: fix.now,
            on: on && fix.options.is_empty(),
            title,
            fix,
            mark: None,
            state: String::new(),
            done: false,
            failed: false,
            more: None,
            pressed: false,
        };
        row.reset();
        row
    }

    /// What it says before anything ran.
    pub fn reset(&mut self) {
        if self.done {
            return;
        }
        self.failed = false;
        (self.mark, self.state) = match () {
            () if !self.fix.blocked.is_empty() => (Some(Mark::Skip), self.fix.blocked.clone()),
            () if self.fix.size > 0 => (None, human(self.fix.size)),
            () => (None, String::new()),
        };
    }

    /// Shows how it ended. Only what was done completely can't be run again.
    pub fn finish(&mut self, end: &Ended) -> Mark {
        let (mut mark, words) = self.fix.outcome(end);
        self.failed = mark == Mark::Fail;
        self.done = matches!(mark, Mark::Ok | Mark::Warn);
        self.state = words;
        if self.done {
            self.on = false;
            if mark == Mark::Ok {
                mark = Mark::Done;
            }
            // the mark says already that it is done
            if end.words.is_none() {
                let done = tr!("Done");
                let more = if self.state == done { "" } else { self.state.strip_prefix(&format!("{done}, ")).unwrap_or(&self.state) };
                self.state = capital_first(more);
            }
            self.now = self.fix.now; // so that the one from before can be chosen right away
        }
        self.mark = Some(mark);
        mark
    }

    fn pick(&mut self, n: usize) {
        let (options, app, group) = (self.fix.options.clone(), self.fix.app.clone(), self.fix.group.clone());
        self.fix = Fix { options: options.clone(), app, group, now: n, ..options[n].clone() };
        self.on = n != self.now;
        (self.failed, self.done) = (false, false);
        self.reset();
    }

    pub fn show(&mut self, ui: &mut Ui, usable: bool) {
        let look = worn(ui);
        let options: Vec<String> = self.fix.options.iter().map(|o| verbless(&o.id).to_string()).collect();
        let mut picked = self.fix.now;
        let can = usable && !self.done && (options.is_empty() || picked != self.now);
        let (mark, state) = (self.mark, self.state.clone());
        let note = if options.is_empty() {
            self.fix.note.clone()
        } else {
            let now = tr!("In use now: {profile}", profile = options[self.now]);
            [now, self.fix.note.clone()]
                .iter()
                .filter(|t| !t.is_empty())
                .map(|t| format!("{}.", t.trim_end_matches('.')))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let (title, name) = (self.title.clone(), self.fix.id.clone());
        let (on, more, pressed) = (&mut self.on, &self.more, &mut self.pressed);
        kit::two_ends(
            ui,
            ("fix", &name),
            look.px(300.0),
            |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add_enabled_ui(can, |ui| kit::tick(ui, on, &title));
                if !note.is_empty() {
                    ui.horizontal_top(|ui| {
                        ui.add_space(look.px(26.0));
                        ui.vertical(|ui| kit::dim(ui, &note));
                    });
                }
            },
            |ui| {
                if !state.is_empty() {
                    kit::text(ui, &state);
                }
                if mark.is_some() {
                    kit::mark(ui, mark);
                }
                if !options.is_empty() {
                    ui.add_enabled_ui(usable, |ui| kit::choice(ui, &title, &mut picked, &options));
                }
                if let Some(more) = more {
                    ui.add_enabled_ui(usable, |ui| *pressed |= button(more).small().show(ui).clicked());
                }
            },
        );
        ui.add_space(look.px(4.0));
        if picked != self.fix.now {
            self.pick(picked);
        }
    }
}

pub fn capital_first(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |c| c.to_uppercase().chain(letters).collect())
}

/// A group of fixes. Without a name it has no head.
#[derive(Clone)]
pub struct Group {
    pub key: String,
    pub name: String,
    pub note: String,
}
impl Group {
    pub fn new(key: &str, name: impl Into<String>, note: impl Into<String>) -> Group {
        Group { key: key.into(), name: name.into(), note: note.into() }
    }
}

/// Ticks them all, or none if all are. What is done stays as it is.
fn tick_all<'a>(rows: impl Iterator<Item = &'a mut FixRow>) {
    let mut rows: Vec<&mut FixRow> = rows.filter(|r| !r.done).collect();
    let on = !rows.iter().all(|r| r.on);
    rows.iter_mut().for_each(|r| r.on = on);
}

/// A list of tick boxes, group by group, with what belongs to one app folded into one line.
#[derive(Default)]
pub struct FixList {
    pub rows: Vec<FixRow>,
    groups: Vec<Group>,
    /// The names of the groups have no button.
    pub bare: bool,
    /// The apps that are open, and whether that is in the permanent group.
    open: BTreeSet<(String, bool)>,
}

impl FixList {
    /// What was open stays open.
    pub fn fill(&mut self, fixes: Vec<Fix>, groups: Vec<Group>, ticked: &BTreeSet<String>) {
        self.groups = groups;
        let several = |fix: &Fix| fixes.iter().filter(|f| (&f.app, &f.group) == (&fix.app, &fix.group)).count() > 1;
        let short = |fix: &Fix| {
            let folded = !fix.app.is_empty() && several(fix);
            folded.then(|| capital_first(fix.title.strip_prefix(&format!("{}: ", fix.app)).unwrap_or(&fix.title)))
        };
        self.rows = fixes.iter().map(|f| FixRow::new(f.clone(), ticked.contains(&f.id) && f.group != PERMANENT, short(f))).collect();
    }

    pub fn ticked(&self) -> impl Iterator<Item = &FixRow> {
        self.rows.iter().filter(|r| r.on && !r.done)
    }

    /// Opens each app in which something is ticked.
    pub fn open_ticked(&mut self) {
        let ticked = self.rows.iter().filter(|r| r.on && !r.fix.app.is_empty());
        self.open.extend(ticked.map(|r| (r.fix.app.clone(), r.fix.group == PERMANENT)));
    }

    pub fn show(&mut self, ui: &mut Ui, usable: bool) {
        for Group { key: group, name, note } in self.groups.clone() {
            if !self.rows.iter().any(|r| r.fix.group == group) {
                continue;
            }
            self.head(ui, &group, &name, &note, usable);
            let mut seen: Vec<String> = vec![];
            for n in 0..self.rows.len() {
                let app = self.rows[n].fix.app.clone();
                if self.rows[n].fix.group != group || seen.contains(&app) {
                    continue;
                }
                if app.is_empty() || self.rows.iter().filter(|r| r.fix.group == group && r.fix.app == app).count() == 1 {
                    self.rows[n].show(ui, usable);
                } else {
                    self.fold(ui, &group, &app, usable);
                    seen.push(app);
                }
            }
        }
    }

    fn head(&mut self, ui: &mut Ui, group: &str, name: &str, note: &str, usable: bool) {
        let look = worn(ui);
        if name.is_empty() {
            return;
        }
        ui.add_space(look.px(8.0));
        if group == PERMANENT {
            // no button for these: each of them has to be ticked by hand
            kit::boxed(ui, Edge::Permanent, |ui| {
                ui.horizontal_top(|ui| {
                    kit::mark(ui, Some(Mark::Warn));
                    ui.vertical(|ui| {
                        kit::title(ui, name);
                        if !note.is_empty() {
                            kit::text(ui, note);
                        }
                    });
                });
            });
        } else {
            let mut all = false;
            let words = |ui: &mut Ui| {
                kit::title(ui, name);
                if !note.is_empty() {
                    kit::dim(ui, note);
                }
            };
            if self.bare {
                words(ui);
                return;
            }
            kit::two_ends(ui, ("group", group), look.px(200.0), words, |ui| {
                let button_name = tr!("Tick all: {name}", name);
                ui.add_enabled_ui(usable, |ui| all = button(&tr!("Tick all")).small().name(&button_name).show(ui).clicked());
            });
            if all {
                tick_all(self.rows.iter_mut().filter(|r| r.fix.group == group));
            }
        }
        ui.add_space(look.px(2.0));
    }

    fn fold(&mut self, ui: &mut Ui, group: &str, app: &str, usable: bool) {
        let look = worn(ui);
        let permanent = group == PERMANENT;
        let key = (app.to_string(), permanent);
        let mine = |r: &&mut FixRow| r.fix.group == group && r.fix.app == app;
        if search::wanted_in(ui, app) {
            self.open.insert(key.clone());
        }
        let opened = self.open.contains(&key) || search::hunting(ui);
        let (mark, words) = summary(&self.rows.iter().filter(|r| r.fix.group == group && r.fix.app == app).collect::<Vec<_>>());
        let (mut turn, mut all) = (false, false);
        let line = |ui: &mut Ui| {
            kit::flow(ui, |ui| {
                turn = fold_button(ui, app, opened);
                kit::text(ui, &words);
                if mark.is_some() {
                    kit::mark(ui, mark);
                }
            });
        };
        kit::two_ends(ui, ("app", group, app), look.px(260.0), line, |ui| {
            if !permanent {
                let name = tr!("Tick all: {name}", name = app);
                ui.add_enabled_ui(usable, |ui| all = button(&tr!("Tick all")).small().name(&name).show(ui).clicked());
            }
        });
        if all {
            tick_all(self.rows.iter_mut().filter(mine));
        }
        if turn && !self.open.remove(&key) {
            self.open.insert(key);
        }
        if opened {
            ui.horizontal_top(|ui| {
                ui.add_space(look.px(18.0));
                search::inside(ui, app, |ui| ui.vertical(|ui| self.rows.iter_mut().filter(mine).for_each(|r| r.show(ui, usable))));
            });
        }
    }
}

/// An arrow and a name, such as that of an app: opens and closes what stands below it.
pub fn fold_button(ui: &mut Ui, name: &str, opened: bool) -> bool {
    let look = worn(ui);
    let before = look.px(18.0);
    let mut job = egui::text::LayoutJob::simple_singleline(name.into(), look.strong(), egui::Color32::PLACEHOLDER);
    job.wrap = egui::text::TextWrapping::truncate_at_width((ui.available_width() - before - 5.0).max(look.px(80.0)));
    let text = ui.painter().layout_job(job);
    let cut = text.elided;
    let (rect, response) = ui.allocate_exact_size(vec2(before + text.size().x + 4.0, look.line + 4.0).ceil(), egui::Sense::click());
    let state = if opened { tr!("open") } else { tr!("closed") };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::DisclosureTriangle, true, format!("{name}, {state}")));
    let shade = look.shades.hi;
    let at = rect.min + vec2(before + 2.0, 2.0);
    kit::arrow(ui, rect.left_center() + vec2(before / 2.0, 0.0), look.px(12.0), opened, shade);
    if response.hovered() || response.has_focus() {
        let y = at.y + text.size().y;
        ui.painter().hline(at.x..=at.x + text.size().x, y, egui::Stroke::new(1.0, shade));
    }
    ui.painter().galley_with_override_text_color(at, text, shade);
    search::met(ui, &response, name, "");
    let pressed = response.clicked();
    if cut {
        response.on_hover_text(name);
    }
    pressed
}

/// A mark, and what is in a fold: "5 items, 1.2 GB, 2 ticked".
fn summary(rows: &[&FixRow]) -> (Option<Mark>, String) {
    let left: Vec<&&FixRow> = rows.iter().filter(|r| !r.done).collect();
    let size: u64 = left.iter().map(|r| r.fix.size).sum();
    let mut words = vec![tr!("{n} items", n = rows.len())];
    if size > 0 {
        words.push(human(size));
    }
    let failed = rows.iter().filter(|r| r.failed).count();
    for (n, what) in [(rows.iter().filter(|r| r.on).count(), tr!("ticked")), (rows.len() - left.len(), tr!("done")), (failed, tr!("failed"))] {
        if n > 0 {
            words.push(format!("{n} {what}"));
        }
    }
    let same = rows.iter().all(|r| r.fix.blocked == rows[0].fix.blocked) && !rows[0].fix.blocked.is_empty(); // such as an open browser
    let mark = match () {
        () if failed > 0 => Some(Mark::Fail),
        () if left.is_empty() => Some(Mark::Done),
        () if same => Some(Mark::Skip),
        () => None,
    };
    (mark, words.join(", ") + &if same { format!(". {}", rows[0].fix.blocked) } else { String::new() })
}

/// The name of a page or a section. The crew belongs to the old screen, so without that the sections have ordinary names. One of them is that of
/// a page, too, so that has another one then.
pub fn name_in(look: &crate::look::Look, name: &str) -> String {
    match name {
        _ if look.retro => words::page_name(name),
        "DOCTOR" => tr!("Health"),
        "JANITOR" => tr!("Cleanup"),
        "GUARD" => tr!("Security"),
        "SECURITY" => tr!("Protection"),
        "WATCHMAN" => tr!("Monitoring"),
        "MECHANIC" => tr!("System"),
        "OPERATOR" => tr!("Network and time"),
        "BUTLER" => tr!("Automation"),
        _ => words::page_name(name),
    }
}

/// The same as the look writes it.
pub fn page_name(look: &crate::look::Look, name: &str) -> String {
    look.loud(&name_in(look, name))
}
