// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The window as a whole: the header, the menu on the left, the page, and the live output below it.

use std::sync::Arc;
use std::time::Duration;

use crew::admin::Admin;
use crew::desk::{self, Desk};
use crew::moving::{self, Brought};
use crew::pc::Pc;
use crew::profiles::Profile;
use crew::report::Go;
use crew::{live, names, notices, schednote, steam, tr, trn, updates};
use egui::{
    CentralPanel, Context, Event, Frame, Key, Margin, Modifiers, Panel, Rect, Role, Sense, Stroke, Ui, UiBuilder, ViewportCommand, WidgetInfo, pos2,
    vec2,
};

use crate::bridge::Bridge;
use crate::focus::{self, Place};
use crate::header::{self, State};
use crate::kit::{self, Edge, button};
use crate::look::{self, Look, worn};
use crate::menu::{self, Chosen, Menu};
use crate::output::Part;
use crate::pages::Pages;
use crate::prompt::Ask;
use crate::search::Search;
use crate::sheet::Sheets;
use crate::{frame, run, welcome};

pub const SEARCH: &str = "the search box";
/// The setting that says that the question about the admin part of a schedule under the other name was put.
const ASKED: &str = "asked-to-move-in";

/// How high the line above the live output was in the last frame.
const LOW_ROW: &str = "the line above the live output";

pub struct App {
    /// What was taken over at this start.
    pub brought: Option<Brought>,
    /// What had the keyboard when each of the sheets opened.
    under_sheets: Vec<Option<Place>>,
    /// Someone wants to see the window. With the permission to come to the front that Wayland gave them, or nothing.
    pub permission: Option<String>,
    pub bridge: Bridge,
    pub pages: Pages,
    pub menu: Menu,
    /// The menu is folded away, and only here until a page was chosen.
    peeks: bool,
    pub sheets: Sheets,
    /// What is typed in the search box.
    pub search: String,
    pub finder: Search,
    /// A step from an earlier window that is still running.
    notice: String,
    noticed: f64,
    /// The window is about to close, and this was asked already.
    asks_to_leave: bool,
    /// Closed for good.
    pub left: bool,
    /// The version that was put in the place of this one opens when this window is closed.
    pub again: bool,
    /// When the desktop was asked for its look the last time, and whether it can have another one since then.
    followed: f64,
    follows: bool,
    /// What had the keyboard when Enter or the space bar was pressed.
    pressed_on: Option<egui::Id>,
    /// The time of the last frame, and when it was noticed.
    drawn: (f64, f64),
}

const QUESTION: &str = "height of the question";
/// So long nothing is looked at again.
const PAUSE: Duration = Duration::from_secs(3);

/// Is it too early to look again? before: the time of the last look, from now. Another frame takes the place of one that was asked for, so
/// each asks again.
fn wait(ctx: &Context, before: f64) -> bool {
    let left = PAUSE.as_secs_f64() + before;
    if left > 0.0 {
        ctx.request_repaint_after(Duration::from_secs_f64(left));
    }
    left > 0.0
}

/// How high the question below the live output was in the last frame.
fn question_room(ui: &Ui) -> f32 {
    ui.data(|d| d.get_temp::<f32>(egui::Id::unique(QUESTION))).unwrap_or(worn(ui).line * 2.0)
}

/// Copies what is chosen in the live output, or all of it, and says for a moment that it did.
fn copy_button(ui: &mut Ui, out: &crate::output::Output) {
    const MOMENT: f64 = 1.5;
    let (id, now) = (egui::Id::unique("copied"), ui.input(|i| i.time));
    let copied = ui.data(|d| d.get_temp::<f64>(id)).map(|at| at + MOMENT - now).filter(|left| *left > 0.0);
    let chosen = out.selected();
    let words = match copied {
        Some(_) => tr!("Copied"),
        None if chosen.is_some() => tr!("Copy"),
        None => tr!("Copy everything"),
    };
    if button(&words).small().name(&format!("{words}: {}", tr!("Live output"))).show(ui).clicked() {
        ui.ctx().copy_text(chosen.unwrap_or_else(|| out.text()));
        ui.data_mut(|d| d.insert_temp(id, now));
        ui.ctx().request_repaint();
    }
    if let Some(left) = copied {
        ui.ctx().request_repaint_after(Duration::from_secs_f64(left));
    }
}

fn taken_over() -> String {
    tr!("Your settings were taken over")
}

impl App {
    pub fn new(pc: Pc, admin: Arc<dyn Admin>, desk: Desk, ctx: &Context) -> App {
        let bridge = Bridge::new(pc, admin, desk, ctx.clone());
        let pages = Pages::new(&bridge);
        let menu = Menu::new(&bridge.settings, menu::pages(|page| !pages.parts(page).is_empty()));
        let mut app = App {
            bridge,
            pages,
            menu,
            peeks: false,
            sheets: Sheets::default(),
            search: String::new(),
            finder: Search::default(),
            notice: String::new(),
            noticed: -1000.0,
            asks_to_leave: false,
            left: false,
            again: false,
            brought: None,
            under_sheets: vec![],
            permission: None,
            followed: -1000.0,
            follows: false,
            drawn: (0.0, 0.0),
            pressed_on: None,
        };
        app.dress(ctx);
        app.bridge.answer_opensnitch();
        app
    }

    fn asks_for_schedule(&self) -> bool {
        moving::waits(&self.bridge.pc) && !self.bridge.settings.on(ASKED, false)
    }

    /// What was taken over at the first start, and what wasn't.
    fn what_came_along(&mut self) -> Vec<Part> {
        let mut parts: Vec<Part> = vec![];
        if let Some(Brought { names, failed }) = self.brought.take() {
            if !names.is_empty() {
                parts.push(tr!("This came along: {list}.", list = names.join(", ")).into());
                parts.push(tr!("The files that they came from are deleted after 30 days.").into());
            }
            if !failed.is_empty() {
                parts.push(Part::Warn(tr!("This couldn't be copied: {list}. The files stay where they are.", list = failed.join(", "))));
            }
        }
        parts
    }

    /// What a start by hand begins with. The first one waits with the check-up until the user has read what the app is.
    pub fn begin(&mut self) {
        // so that a card with games is known before somebody takes it out
        let pc = self.bridge.pc.clone();
        std::thread::spawn(move || steam::left::remember(&pc));
        let asks = self.asks_for_schedule();
        if self.brought.is_none() && !asks {
            return self.first_look();
        }
        let mut parts = self.what_came_along();
        let settings = &self.bridge.settings;
        let title = taken_over();
        if !asks {
            self.bridge.tell_all(&title, parts);
            return self.first_look();
        }
        settings.turn(ASKED, true);
        parts.push(tr!("Your schedule has steps that run as administrator. They run with another copy of the admin helper. Tux Crew can take them over with your password. Until then they go on as they are.").into());
        let ask = parts.into_iter().fold(Ask::new(tr!("Take over the admin steps of your schedule?")).title(title), Ask::part);
        self.bridge.ask(ask, |app, yes| {
            if !yes {
                return app.first_look();
            }
            let question = run::Question::new("move-in", tr!("Taking over the schedule")).changes();
            run::ask_admin(
                &mut app.bridge,
                question,
                |_, said| said,
                |app, said| {
                    match said {
                        Ok(lines) => lines.into_iter().for_each(|line| app.bridge.tell(line)),
                        Err(why) => app.bridge.tell(Part::Warn(why)),
                    }
                    app.first_look();
                },
            );
        });
    }

    fn first_look(&mut self) {
        if !welcome::seen(&self.bridge.settings) {
            self.tour(true);
        } else if self.bridge.settings.on("check-up-at-start", true) {
            self.pages.checkup.run(&mut self.bridge);
        }
    }

    /// What the last scheduled run did: after a click on its notification, or because no notification could tell it.
    pub fn show_last_run(&mut self) {
        let last = schednote::past_runs(&self.bridge.pc).into_iter().next();
        schednote::told(&self.bridge.pc);
        self.go_to("SCHEDULE");
        self.pages.schedule.show_past();
        if let Some(past) = last {
            self.bridge.show_past(past.run);
        }
        let parts = self.what_came_along();
        if !parts.is_empty() {
            self.bridge.tell_all(&taken_over(), parts);
        }
    }

    /// The app was started a second time. wish: what for, and the permission to come to the front.
    pub fn come_forward(&mut self, wish: &str) {
        if wish.starts_with(notices::SHOW) && !self.bridge.prompt.is_open() {
            self.show_last_run(); // it would push away what a question is about
        }
        let ctx = self.bridge.hand.ctx();
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        self.permission = Some(wish.split(' ').rfind(|word| !word.starts_with("--")).unwrap_or_default().to_string());
    }

    /// The desktop may have other colours or fonts now, such as the dark ones in the evening.
    pub fn follow(&mut self) {
        self.follows = true;
        self.bridge.hand.ctx().request_repaint();
    }

    /// The time of egui. It stands still while nobody sees the window, so what went by since the last frame is added.
    fn now(&mut self, ctx: &Context) -> f64 {
        let (time, steady) = (ctx.input(|i| i.time), self.bridge.pc.steady());
        if time != self.drawn.0 {
            self.drawn = (time, steady);
        }
        time + steady - self.drawn.1
    }

    /// Asks the desktop for its look. It often says several times that something was changed, so it isn't asked each time, but always once more
    /// after the last one.
    fn look_at_the_desktop(&mut self, ctx: &Context) {
        let now = self.now(ctx);
        if !self.follows || wait(ctx, self.followed - now) {
            return;
        }
        (self.follows, self.followed) = (false, now);
        self.bridge.quietly(
            |work| desk::ask(&work.pc, true),
            |app, found| {
                if let Ok(found) = found
                    && found != app.bridge.desk
                {
                    app.bridge.desk = found;
                    app.bridge.redress = true;
                }
            },
        );
    }

    /// The colours, the letters and the shapes, from the settings and from what the desktop said.
    pub fn dress(&self, ctx: &Context) -> Arc<Look> {
        let b = &self.bridge;
        let look = Look::of(&b.settings, &b.desk, &b.system.desktop);
        ctx.set_fonts(look::fonts(&b.desk));
        look.wear(ctx)
    }

    /// Everything that isn't drawing. Also runs while nobody sees the window.
    pub fn think(&mut self, ctx: &Context) {
        if std::mem::take(&mut self.pages.fitted) {
            self.fit_menu();
        }
        let presses =
            |e: &Event| matches!(e, Event::PointerButton { pressed: true, .. } | Event::Key { pressed: true, .. } | Event::AccessKitActionRequest(_));
        if ctx.input(|i| i.events.iter().any(presses)) {
            self.bridge.settled = false;
        }
        // what is asked for by the answer to something comes in the same frame
        for _ in 0..1000 {
            let Some(act) = self.bridge.waiting() else { break };
            act(self);
        }
        self.bridge.tick();
        if std::mem::take(&mut self.bridge.ended) {
            self.pages.ran(self.menu.page(), &mut self.bridge);
        }
        let now = ctx.input(|i| i.time);
        self.pages.settings.think(&mut self.bridge, now);
        if self.bridge.job.is_some() {
            let drawing = self.bridge.out.screen.is_some();
            ctx.request_repaint_after(Duration::from_millis(if drawing { 100 } else { 1000 }));
        }
        if std::mem::take(&mut self.bridge.redress) {
            self.dress(ctx);
            if self.bridge.desk == Desk::default() {
                self.follow(); // it wasn't needed until now
            }
        }
        self.look_at_the_desktop(ctx);
        self.look_for_left_over(ctx);
    }

    /// A step that an earlier window started can still be running, because installations always finish.
    fn look_for_left_over(&mut self, ctx: &Context) {
        let now = self.now(ctx);
        let changing = self.bridge.job.as_ref().is_some_and(|j| j.changing);
        // at the start, and again and again while there is one
        if changing || (self.notice.is_empty() && self.noticed >= 0.0) || wait(ctx, self.noticed - now) {
            return;
        }
        self.noticed = now;
        let own = Some(self.bridge.admin.pid()).filter(|pid| *pid > 0);
        self.notice = live::left_over(&self.bridge.pc, own).map_or_else(String::new, |(found, seconds)| {
            tr!(
                "A step from an earlier window is still running: \"{found}\", for {time}. It finishes by itself. Until then, updates and package removals have to wait.",
                found,
                time = live::minutes(seconds as f64)
            )
        });
        if !self.notice.is_empty() {
            ctx.request_repaint_after(PAUSE);
        }
    }

    /// What was installed has a page in the menu, and what went has none. The one in view stays.
    fn fit_menu(&mut self) {
        let page = self.menu.page();
        let pages = menu::pages(|one| one == page || !self.pages.parts(one).is_empty());
        if pages != self.menu.pages() {
            self.menu = Menu::new(&self.bridge.settings, pages);
            self.menu.go_to(&self.bridge.settings, page);
            self.finder = Search::default();
        }
    }

    /// Goes to a page, as if somebody had chosen it in the menu, or to one of the views of a page.
    pub fn go_to(&mut self, name: &'static str) {
        let before = self.menu.page();
        let page = self.pages.turn_to(name);
        self.peeks = false;
        self.search.clear(); // the list of what was found would be in front of the page
        if !self.menu.has(page) {
            self.menu = Menu::new(&self.bridge.settings, menu::pages(|page| !self.pages.parts(page).is_empty()));
        }
        self.menu.go_to(&self.bridge.settings, page);
        self.turned(before);
    }

    /// The same for what a report leads to.
    pub fn go(&mut self, to: &Go) {
        self.go_to(to.part);
        if let Some(view) = to.view
            && let Some((at, count)) = self.pages.part(to.part).view()
        {
            *at = view.min(count.saturating_sub(1));
        }
    }

    /// The parts of all pages, in the order of the menu.
    pub fn all_parts(&self) -> Vec<&'static str> {
        self.menu.pages().iter().flat_map(|(_, page)| self.pages.parts(page)).collect()
    }

    /// Another language: texts are made while they are drawn, but what was found is still in the old one.
    pub fn speak(&mut self, ctx: &Context) {
        let checked = !self.pages.checkup.results.is_empty();
        self.pages.finish(&mut self.bridge); // what they have begun is still waited for when the app closes
        self.pages = Pages::new(&self.bridge);
        // some pages aren't there any more when what they are about was removed meanwhile
        let page = self.menu.page();
        self.menu = Menu::new(&self.bridge.settings, menu::pages(|page| !self.pages.parts(page).is_empty()));
        self.menu.go_to(&self.bridge.settings, page);
        self.finder = Search::default();
        self.dress(ctx);
        if checked {
            self.pages.checkup.run(&mut self.bridge);
        }
    }

    /// Keeps steps under a name, on the page Profiles.
    pub fn new_profile(&mut self, steps: Vec<(String, String)>) {
        self.pages.profiles.ask(&mut self.bridge, Profile::default(), steps);
    }

    fn turned(&mut self, before: &'static str) {
        let now = self.menu.page();
        if now != before {
            focus::forget(self.bridge.hand.ctx());
        }
        self.pages.settle(now, &mut self.bridge);
    }

    fn state(&self) -> State {
        match () {
            () if self.bridge.prompt.is_open() => State::Asking,
            () if self.bridge.job.is_some() => State::Working,
            () => State::Ready,
        }
    }

    /// A key that is held doesn't press what has the keyboard only since then, such as what the search has found.
    fn ignore_held(&mut self, ui: &Ui) {
        let focused = ui.memory(|m| m.focused());
        ui.input_mut(|i| {
            i.events.retain(|event| {
                let Event::Key { key: Key::Enter | Key::Space, pressed: true, repeat, .. } = event else { return true };
                if !repeat {
                    self.pressed_on = focused;
                }
                self.pressed_on == focused
            });
        });
    }

    /// The search from anywhere, and from page to page.
    fn keys(&mut self, ui: &Ui) {
        if self.bridge.prompt.is_open() || !self.sheets.is_empty() {
            return;
        }
        let pressed = |modifiers, key| ui.input_mut(|i| i.consume_key(modifiers, key));
        let (ctrl, back) = (Modifiers::CTRL, Modifiers::CTRL | Modifiers::SHIFT);
        if pressed(Modifiers::NONE, Key::F9) {
            self.fold();
        }
        if pressed(ctrl, Key::F) || pressed(ctrl, Key::K) {
            self.peeks = true;
            ui.memory_mut(|m| m.request_focus(egui::Id::unique(SEARCH)));
        }
        // the longer one first: the shorter one would take it too
        let by = if pressed(back, Key::Tab) || pressed(ctrl, Key::PageUp) {
            -1
        } else if pressed(ctrl, Key::Tab) || pressed(ctrl, Key::PageDown) {
            1
        } else {
            return;
        };
        let before = self.menu.page();
        self.search.clear();
        self.menu.step(&self.bridge.settings, by);
        self.turned(before);
    }

    /// The menu is out of the way, as somebody wanted it.
    fn folded(&self) -> bool {
        self.bridge.settings.on(menu::FOLDED, false) && !self.peeks
    }

    /// Folds the menu away, or brings it back. What was found goes with the search box.
    fn fold(&mut self) {
        let away = !self.folded();
        self.bridge.settings.turn(menu::FOLDED, away);
        self.peeks = false;
        if away {
            self.search.clear();
        }
    }

    pub fn draw(&mut self, ui: &mut Ui) {
        let look = worn(ui);
        ui.ctx().accesskit_node_builder(egui::accesskit_root_id(), |node| node.set_label(names::NAME));
        self.ignore_held(ui);
        self.keys(ui);
        let own_frame = frame::wanted(&self.bridge.system.desktop, self.bridge.frames);
        if own_frame {
            frame::bar(ui);
        }
        let edge = if own_frame { frame::EDGE as i8 } else { 0 };
        let bare = Frame::new().fill(look.shades.bg);
        let sides = Margin { left: 12 + edge, right: 12 + edge, top: 8, bottom: 0 };
        let state = self.state();
        let page = self.folded().then(|| self.menu.page());
        let usable = !self.bridge.prompt.is_open() && self.sheets.is_empty();
        Panel::top("header").frame(bare.inner_margin(sides)).show_separator_line(false).show(ui, |ui| {
            let mut news = false;
            header::show(ui, &self.bridge.system, self.menu.section(), page, state, |ui| {
                if !usable {
                    ui.disable();
                }
                if self.pages.settings.news.is_some() {
                    news = button(&tr!("New version of Tux Crew")).small().show(ui).clicked();
                } else if let n @ 1.. = self.pages.settings.tools_waiting()
                    && self.bridge.settings.on(updates::AUTO, false)
                {
                    news = button(&trn!("Update for {n} tool", "Updates for {n} tools", n)).small().show(ui).clicked();
                }
            });
            if news {
                self.go_to("SETTINGS");
            }
            if !self.notice.is_empty() {
                ui.add_space(4.0);
                kit::boxed(ui, Edge::Notice, |ui| kit::text(ui, self.notice.clone()));
            }
        });
        self.bridge.prompt.give_back(ui.ctx());
        while self.under_sheets.len() < self.sheets.len() {
            self.under_sheets.push(focus::current(ui.ctx()));
        }
        while self.under_sheets.len() > self.sheets.len() {
            focus::back_to(ui.ctx(), self.under_sheets.pop().flatten());
        }
        let before = self.menu.page();
        let (folded, strip) = (self.folded(), look.px(14.0).round());
        let left = Margin { left: edge + if folded { 4 } else { 12 }, right: 0, top: 8, bottom: 8 + edge };
        let wide = if folded { strip } else { self.menu.width(ui) + 4.0 + strip };
        Panel::left("menu").frame(bare.inner_margin(left)).show_separator_line(false).resizable(false).exact_size(wide + f32::from(left.left)).show(
            ui,
            |ui| {
                ui.add_enabled_ui(usable, |ui| self.draw_side(ui, folded, strip));
            },
        );
        self.turned(before);
        if self.menu.page() != before {
            self.search.clear(); // also with the arrow keys
        }
        let inner = Margin { left: 4, right: 12 + edge, top: 8, bottom: 8 + edge };
        CentralPanel::default().frame(bare.inner_margin(inner)).show(ui, |ui| self.draw_middle(ui));
        if own_frame {
            frame::edges(ui);
        }
        focus::settle(ui.ctx());
    }

    /// The menu, and beside it the arrow that folds it away.
    fn draw_side(&mut self, ui: &mut Ui, folded: bool, strip: f32) {
        let all = ui.available_rect_before_wrap();
        if !folded {
            let place = all.with_max_x(all.right() - strip - 4.0);
            ui.scope_builder(UiBuilder::new().max_rect(place).id_salt("menu"), |ui| self.draw_menu(ui));
        }
        let name = if folded { tr!("Show the menu (F9)") } else { tr!("Hide the menu (F9)") };
        if kit::folds(ui, all.with_min_x(all.right() - strip), folded, &name).clicked() {
            self.fold();
        }
        let beside = |at| !all.expand(8.0).contains(at);
        if self.peeks && self.search.is_empty() && ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(beside)) {
            self.peeks = false;
        }
    }

    fn draw_menu(&mut self, ui: &mut Ui) {
        let (name, id) = (tr!("Search"), egui::Id::unique(SEARCH));
        if ui.memory(|m| m.has_focus(id)) && !self.search.trim().is_empty() {
            let pressed = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
            self.finder.step += isize::from(pressed(Key::ArrowDown)) - isize::from(pressed(Key::ArrowUp));
            self.finder.enter |= pressed(Key::Enter);
        }
        let field = kit::entry(ui, id, &mut self.search, &name, f32::INFINITY);
        field.widget_info(|| {
            let mut info = WidgetInfo::labeled(Role::SearchInput, ui.is_enabled(), &name);
            info.current_text_value = Some(self.search.clone());
            info
        });
        if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
            self.search.clear();
            self.peeks = false;
        }
        ui.add_space(4.0);
        kit::framed(ui, 1.0, |ui| {
            kit::scroll(ui, "menu", |ui| {
                if let Some(chosen) = self.menu.show(ui, &self.bridge.settings) {
                    self.search.clear(); // also on the page that is open already
                    self.peeks &= chosen == Chosen::Section;
                }
            });
        });
    }

    /// The page, and below it the line that says what is going on, the live output and the question.
    fn draw_middle(&mut self, ui: &mut Ui) {
        let look = worn(ui);
        let all = ui.available_rect_before_wrap();
        let usual = look.line + look.px(8.0);
        let bar = ui.data(|d| d.get_temp::<f32>(egui::Id::unique(LOW_ROW))).unwrap_or(usual).max(usual); // two lines in a narrow window
        let gap = 6.0;
        let low = self.bridge.low;
        let room = all.height() - gap;
        // in a low window there isn't room for the smallest of both: then the page gives way
        let high = if low.shown { (room * low.share).min((room - look.px(90.0)).max(bar)).max((bar + 90.0).min(room)) } else { bar };
        // and as long as there is a question, nothing else can be used
        let asked = if low.shown && self.bridge.prompt.is_open() { bar + question_room(ui) + look.line * 3.0 + 16.0 } else { 0.0 };
        let high = high.max(asked.min(room));
        let split = all.bottom() - high;
        let upper = Rect::from_min_max(all.min, pos2(all.right(), split - gap));
        let lower = Rect::from_min_max(pos2(all.left(), split), all.max);
        let usable = !self.bridge.prompt.is_open();
        ui.scope_builder(UiBuilder::new().max_rect(upper).id_salt("page"), |ui| {
            ui.set_clip_rect(upper.expand(1.0).intersect(ui.clip_rect()));
            if !usable {
                ui.disable();
            }
            kit::framed(ui, look.px(9.0), |ui| {
                if self.sheets.show(ui, &mut self.bridge) {
                } else if self.search.trim().is_empty() {
                    self.pages.show(self.menu.page(), ui, &mut self.bridge);
                } else {
                    crate::search::show(self, ui);
                }
            });
        });
        if low.shown {
            self.handle(ui, all, split, gap);
        }
        ui.scope_builder(UiBuilder::new().max_rect(lower).id_salt("low"), |ui| {
            ui.set_clip_rect(lower.expand(1.0).intersect(ui.clip_rect()));
            self.draw_low(ui);
        });
    }

    /// The gap between the page and the live output can be moved.
    fn handle(&mut self, ui: &Ui, all: Rect, split: f32, gap: f32) {
        if let Some(y) =
            kit::handle(ui, "handle", &tr!("Height of the live output"), Rect::from_min_max(pos2(all.left(), split - gap), pos2(all.right(), split)))
        {
            self.bridge.low.share = ((all.bottom() - y) / (all.height() - gap)).clamp(0.1, 0.9);
        }
    }

    fn draw_low(&mut self, ui: &mut Ui) {
        let look = worn(ui);
        let b = &mut self.bridge;
        let (mut stop, mut open_log, mut turn) = (false, false, false);
        let log = b.out.log().filter(|log| std::path::Path::new(log).is_file()).map(String::from);
        let (busy, share, words) = (b.busy_words(), b.share(), b.stop_words());
        let working = b.job.is_some();
        // a place of its own: words that are too long for a narrow window would push everything below to the left
        let room = ui.available_rect_before_wrap();
        let order = egui::Layout::right_to_left(egui::Align::Center).with_main_wrap(true);
        let mut row = ui.new_child(UiBuilder::new().max_rect(room.with_max_y(room.top() + look.line + look.px(8.0))).layout(order));
        row.add_enabled_ui(!b.prompt.is_open(), |ui| {
            turn = button(&tr!("Live output")).small().on(b.low.shown).show(ui).clicked();
        });
        if log.is_some() {
            open_log = button(&tr!("Open the log")).small().show(&mut row).clicked();
        }
        if b.low.shown && !b.out.is_empty() {
            copy_button(&mut row, &b.out);
        }
        if let Some(words) = words {
            let can = b.job.as_ref().is_some_and(|j| !j.stopping());
            stop = row.add_enabled_ui(can, |ui| button(&words).show(ui)).inner.clicked();
        }
        let left = |row: &Ui| row.available_size_before_wrap().x;
        if working && left(&row) > look.px(130.0) {
            let wide = (left(&row) - look.px(90.0)).min(look.px(120.0));
            kit::progress(&mut row, share, wide);
        }
        if left(&row) > look.px(40.0) {
            row.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let now = ui.add(egui::Label::new(busy).truncate());
                // a screen reader says it when it changes, without going there
                ui.ctx().accesskit_node_builder(now.id, |node| node.set_live(egui::accesskit::Live::Polite));
            });
        }
        let high = row.min_rect().height();
        ui.allocate_exact_size(vec2(room.width(), high), Sense::hover());
        ui.data_mut(|d| d.insert_temp(egui::Id::unique(LOW_ROW), high));
        if stop {
            b.request_stop();
        }
        if turn {
            b.low = if b.low.shown { crate::bridge::Low { shown: false, ..b.low } } else { crate::bridge::Low { shown: true, share: 0.4 } };
        }
        if let (true, Some(log)) = (open_log, log) {
            b.open(&log);
        }
        if !b.low.shown {
            return;
        }
        ui.add_space(4.0);
        // the question stands below it, and takes the room that it needs
        let mut said = None;
        let needed = question_room(ui);
        let room = ui.available_rect_before_wrap();
        let asks = if b.prompt.is_open() { (needed + 6.0).min(room.height()) } else { 0.0 };
        let view = Rect::from_min_max(room.min, pos2(room.right(), room.bottom() - asks));
        ui.scope_builder(UiBuilder::new().max_rect(view), |ui| b.out.show(ui, b.prompt.is_open()));
        let below = Rect::from_min_max(pos2(room.left(), view.bottom() + 4.0), room.max);
        let shown = ui.scope_builder(UiBuilder::new().max_rect(below).id_salt("prompt"), |ui| {
            if !b.prompt.is_open() {
                return None;
            }
            let frame = Frame::new()
                .fill(look.shades.raised)
                .stroke(Stroke::new(1.0, look.shades.bar))
                .corner_radius(look.round())
                .inner_margin(Margin::symmetric(8, 4));
            frame
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    b.prompt.show(ui, &mut b.out)
                })
                .inner
        });
        if b.prompt.is_open() {
            let high = shown.response.rect.height();
            if (high - needed).abs() > 0.5 {
                ui.data_mut(|d| d.insert_temp(egui::Id::unique(QUESTION), high));
                ui.ctx().request_discard("the question needs another height");
            }
        }
        if let Some(answer) = shown.inner {
            said = Some(answer);
        }
        if let Some((yes, typed)) = said {
            b.answer(yes, &typed);
            ui.ctx().request_repaint();
        }
    }

    // ---------- the end ----------

    /// Somebody wants to close the window. True if it can go now.
    pub fn may_close(&mut self) -> bool {
        if self.left {
            return true;
        }
        if self.bridge.prompt.is_open() || !self.sheets.is_empty() {
            // whatever is open ends with no, and then the window closes
            if !self.asks_to_leave {
                self.bridge.refusing = true;
                self.bridge.refuse();
                self.sheets.close_all(&mut self.bridge);
                self.bridge.later(|app| {
                    app.bridge.refusing = false;
                    app.close();
                });
            }
            return false;
        }
        let Some(job) = self.bridge.job.as_ref().filter(|j| j.changing) else {
            self.leave();
            return true;
        };
        let about = job.when_closed();
        self.asks_to_leave = true;
        self.bridge.ask(Ask::new(tr!("Close anyway?")).part(format!("{} {about}", tr!("A step is still running."))), move |app, yes| {
            app.asks_to_leave = false;
            app.again &= yes;
            let now = app.bridge.job.as_ref().map(|job| job.when_closed());
            if yes && now.is_none_or(|now| now == about) {
                app.leave();
                app.close();
            } else if yes {
                app.close(); // the question was about something that ended meanwhile
            }
        });
        false
    }

    /// The window goes. Nothing new begins, and what has begun is finished or written down.
    pub fn leave(&mut self) {
        if std::mem::replace(&mut self.left, true) {
            return;
        }
        self.bridge.refusing = true;
        self.bridge.refuse();
        self.pages.finish(&mut self.bridge);
        self.bridge.leave();
        // what is finished before the app ends can still need it. It ends together with the app
        if !(self.bridge.admin.running() && self.bridge.is_unfinished()) {
            self.bridge.admin.close();
        }
    }

    pub fn close(&mut self) {
        self.bridge.hand.ctx().send_viewport_cmd(ViewportCommand::Close);
    }
}
