// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! A window on a made-up PC, used the way a person or a screen reader does: by the names of its buttons.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crew::admin::{Admin, News, Trouble};
use crew::base64;
use crew::desk::Desk;
use crew::pc::{Emit, Pc};
use crew::settings::Settings;
use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use tux_crew::app::App;

/// What the made-up PC has, if a test doesn't say anything else.
pub const PROGRAMS: &[(&str, i32, &str)] = &[("dnf", 0, ""), ("dnf --version", 0, "dnf5 version 5.2.0")];

/// Holding this one keeps the password window open.
pub const PASSWORD: &str = "the password";

/// An admin helper that only says what it was told to.
#[derive(Default)]
pub struct Helper {
    pub answers: Mutex<BTreeMap<String, (i32, Vec<String>)>>,
    pub news: Mutex<BTreeMap<String, Vec<(String, String)>>>,
    pub asked: Mutex<Vec<String>>,
    pub started: AtomicBool,
    pub cancelled: AtomicBool,
    /// Somebody said that what was tried out stays.
    pub stays: AtomicBool,
    /// An action waits for as long as its name stands here.
    pub waits: Mutex<Vec<String>>,
    pub refuses: Mutex<Option<String>>,
    /// Why root's copy of it is an old one.
    pub old_copy: Mutex<String>,
}
impl Helper {
    pub fn say(&self, action: &str, code: i32, lines: &[&str]) {
        self.answers.lock().unwrap().insert(action.into(), (code, lines.iter().map(|l| l.to_string()).collect()));
    }
    pub fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
    pub fn hold(&self, action: &str) {
        self.waits.lock().unwrap().push(action.into());
    }
    pub fn go_on(&self) {
        self.waits.lock().unwrap().clear();
    }
}
impl Admin for Helper {
    fn start(&self, _pc: &Pc) -> Result<(), Trouble> {
        if let Some(why) = self.refuses.lock().unwrap().clone() {
            return Err(Trouble::Other(why));
        }
        while self.waits.lock().unwrap().iter().any(|a| a == PASSWORD) {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.started.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn act(&self, _pc: &Pc, action: &str, emit: &mut dyn Emit, news: News) -> Result<i32, Trouble> {
        self.asked.lock().unwrap().push(action.into());
        let (code, lines) = self.answers.lock().unwrap().get(action).cloned().unwrap_or_default();
        for (what, value) in self.news.lock().unwrap().get(action).cloned().unwrap_or_default() {
            news(&what, &value);
        }
        while self.waits.lock().unwrap().iter().any(|a| a == action) && !self.cancelled.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        lines.iter().for_each(|line| emit.line(line));
        Ok(if self.cancelled.load(Ordering::SeqCst) { crew::step::ended::STOPPED } else { code })
    }
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
    fn stay(&self) {
        self.stays.store(true, Ordering::SeqCst);
        self.go_on();
    }
    fn running(&self) -> bool {
        self.started.load(Ordering::SeqCst)
    }
    fn pid(&self) -> i32 {
        0
    }
    fn close(&self) {}
    fn old_copy(&self) -> String {
        self.old_copy.lock().unwrap().clone()
    }
}

pub struct Rig {
    pub window: Harness<'static, App>,
    pub helper: Arc<Helper>,
    pub pc: Pc,
    _home: tempfile::TempDir,
}

pub fn rig() -> Rig {
    rig_with(|pc| pc, 1120.0, 800.0)
}

/// prepare: puts files and programs on the made-up PC.
pub fn rig_with(prepare: impl FnOnce(Pc) -> Pc, wide: f32, high: f32) -> Rig {
    let home = tempfile::tempdir().unwrap();
    let pc = Pc::pretend(home.path());
    std::fs::create_dir_all(&pc.home).unwrap();
    std::fs::create_dir_all(pc.path("/usr/bin")).unwrap();
    pc.put("/etc/os-release", "NAME=Fedora\nPRETTY_NAME=\"Fedora Linux 45\"\nID=fedora\n");
    let pc = prepare(pc.programs(PROGRAMS));
    let settings = Settings::of(&pc);
    if settings.get("welcomed").is_none() {
        settings.turn("welcomed", true);
        settings.turn("check-up-at-start", false);
    }
    let helper = Arc::new(Helper::default());
    let (admin, there) = (helper.clone(), pc.clone());
    let window = Harness::builder().with_size(vec2(wide, high)).with_step_dt(0.1).with_max_steps(20).build_eframe_like(there, admin);
    let mut rig = Rig { window, helper, pc, _home: home };
    rig.frames(3);
    rig
}

/// Shows a program that runs and what is mounted. Without that, nothing is deleted.
pub fn alive(pc: &Pc) {
    pc.put("/proc/self/mountinfo", "20 1 8:1 / / rw - ext4 /dev/sda1 rw\n");
    pc.put("/proc/100/status", "Name:\tdesktop\nUmask:\t0022\nUid:\t1000\t1000\t1000\t1000\n");
    pc.put("/proc/100/maps", "5500-5501 r-xp 00000000 08:01 11   /usr/bin/desktop\n");
    std::fs::create_dir_all(pc.path("/proc/100/fd")).unwrap();
}

trait Build {
    fn build_eframe_like(self, pc: Pc, admin: Arc<Helper>) -> Harness<'static, App>;
}
impl Build for egui_kittest::HarnessBuilder<App> {
    fn build_eframe_like(self, pc: Pc, admin: Arc<Helper>) -> Harness<'static, App> {
        // the app needs the context of the window, which there is only once the window is there
        let ctx = egui::Context::default();
        let app = App::new(pc, admin, Desk::default(), &ctx);
        let mut dressed = false;
        self.build_ui_state(
            move |ui, app: &mut App| {
                if !std::mem::replace(&mut dressed, true) {
                    app.dress(ui.ctx());
                    return;
                }
                app.think(ui.ctx());
                app.draw(ui);
            },
            app,
        )
    }
}

impl Rig {
    /// The window as it is now, in another size. The size of the text stays.
    pub fn stage(&mut self, size: &str, wide: f32, high: f32) -> tux_crew::picture::Stage {
        let app = self.window.state_mut();
        app.bridge.settings.set(crew::carry::SIZE, size);
        if app.bridge.system.pm == crew::system::Pm::None {
            app.bridge.system.pm = crew::system::Pm::Dnf; // the test has replaced all programs, and the picture would say so at the top
        }
        let ctx = egui::Context::default();
        app.dress(&ctx);
        let desk = Desk { files: crew::desk::font_files(&Pc::real(), "", ""), ..Desk::default() };
        ctx.set_fonts(tux_crew::look::fonts(&desk));
        let mut stage = tux_crew::picture::Stage::new(ctx, wide, high, 1.0);
        (0..12).for_each(|_| stage.frame(vec![], |ui| app.draw(ui)));
        stage
    }

    /// Chooses a folder of the home folder in the picker.
    pub fn pick(&mut self, folder: &str) {
        self.until("the picker is there", |app| !app.sheets.is_empty());
        let path = self.pc.home.join(folder).display().to_string();
        self.frames(20);
        self.write("Folder", &path);
        self.key(Key::Enter);
        for _ in 0..200 {
            if self.sees("There is nothing to choose in this folder.") || self.sees("Documents/") && self.can_use("Choose") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            self.frames(1);
        }
        self.press("Choose");
    }

    /// Draws the window as it is now: wide, narrow, and with big letters. No line of text may stand on top of another one.
    /// If TUX_CREW_PICTURES names a folder, the pictures are kept there, to look at.
    pub fn picture(&mut self, name: &str) {
        let folder = std::env::var_os("TUX_CREW_PICTURES").map(std::path::PathBuf::from);
        // what the page read before stays in English. The tests of the same file have to run one after the other then
        let language = std::env::var("TUX_CREW_LANGUAGE").ok().filter(|_| folder.is_some());
        language.iter().for_each(|language| crew::words::choose_now(language));
        let before = self.window.state().bridge.settings.get(crew::carry::SIZE);
        let mut muddled = vec![];
        for (kind, size, wide, high) in [("wide", "20", 1120.0, 800.0), ("narrow", "20", 540.0, 960.0), ("big", "28", 1300.0, 900.0)] {
            let stage = self.stage(size, wide, high);
            muddled.extend(stage.muddled().into_iter().map(|what| format!("{name}, {kind}: {what}")));
            muddled.extend(stage.cut_off().into_iter().map(|what| format!("{name}, {kind}: cut off: {what}")));
            if let Some(folder) = &folder {
                stage.save(&folder.join(format!("{name}-{kind}.ppm"))).unwrap();
            }
        }
        if language.is_some() {
            crew::words::choose_now(crew::words::ENGLISH);
        }
        let settings = &self.window.state().bridge.settings;
        match &before {
            Some(size) => settings.set(crew::carry::SIZE, size),
            None => settings.forget(crew::carry::SIZE),
        }
        self.frames(2); // in its own language and size again
        assert!(muddled.is_empty(), "{} lines on top of others, or cut off:\n{}", muddled.len(), muddled.join("\n"));
    }
    /// The right mouse button at a place of the window, as `picture` draws it, and what then opens.
    pub fn picture_of_menu(&mut self, name: &str, at: egui::Pos2) {
        let Some(folder) = std::env::var_os("TUX_CREW_PICTURES").map(std::path::PathBuf::from) else { return };
        let mut stage = self.stage("20", 1120.0, 800.0);
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() };
        for events in [vec![egui::Event::PointerMoved(at)], vec![button(true)], vec![button(false)], vec![], vec![]] {
            stage.frame(events, |ui| self.window.state_mut().draw(ui));
        }
        stage.save(&folder.join(format!("{name}-wide.ppm"))).unwrap();
        self.frames(2);
    }
    /// A click with this button of the mouse.
    pub fn click_with(&mut self, at: egui::Pos2, button: egui::PointerButton) {
        self.window.input_mut().events.push(egui::Event::PointerMoved(at));
        self.frames(1);
        for pressed in [true, false] {
            self.window.input_mut().events.push(egui::Event::PointerButton { pos: at, button, pressed, modifiers: Default::default() });
            self.frames(1);
        }
        self.frames(2);
    }
    /// The same, once the graphs had so many seconds to grow. Without a folder for the pictures, nothing is waited for.
    pub fn picture_later(&mut self, name: &str, seconds: u64) {
        if std::env::var_os("TUX_CREW_PICTURES").is_some() {
            let end = Instant::now() + Duration::from_secs(seconds);
            while Instant::now() < end {
                std::thread::sleep(Duration::from_millis(40));
                self.frames(1);
            }
            self.picture(name);
        }
    }
    pub fn app(&mut self) -> &mut App {
        self.window.state_mut()
    }
    pub fn frames(&mut self, count: usize) {
        for _ in 0..count {
            self.window.step();
        }
    }
    /// Draws until this is true.
    pub fn until(&mut self, what: &str, mut test: impl FnMut(&mut App) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !test(self.window.state_mut()) {
            assert!(Instant::now() < end, "still not: {what}\n{}", self.output());
            std::thread::sleep(Duration::from_millis(5));
            self.window.step();
        }
        self.frames(2);
    }
    /// Waits for a text that comes from the background.
    pub fn until_sees(&mut self, text: &str) {
        let end = Instant::now() + Duration::from_secs(20);
        while !self.sees(text) {
            assert!(Instant::now() < end, "still not there: {text}\n{}", self.output());
            std::thread::sleep(Duration::from_millis(5));
            self.frames(1);
        }
    }
    /// Draws until a button with this name can be used.
    pub fn until_usable(&mut self, name: &str) {
        let end = Instant::now() + Duration::from_secs(20);
        while !self.can_use(name) {
            assert!(Instant::now() < end, "still can't be used: {name}\n{}", self.output());
            std::thread::sleep(Duration::from_millis(5));
            self.frames(1);
        }
    }
    /// Draws until there is no button with this name any more.
    pub fn until_gone(&mut self, name: &str) {
        let end = Instant::now() + Duration::from_secs(20);
        while self.buttons().iter().any(|one| one == name) {
            assert!(Instant::now() < end, "still there: {name}\n{}", self.output());
            std::thread::sleep(Duration::from_millis(5));
            self.frames(1);
        }
    }
    pub fn idle(&mut self) {
        self.until("the job has ended", |app| app.bridge.job.is_none());
    }
    pub fn asks(&mut self, question: &str) {
        let wanted = question.to_string();
        self.until(&format!("asks {question}"), move |app| app.bridge.prompt.question() == Some(wanted.as_str()));
        // until it takes an answer; a question that nobody here has started waits longer
        let count = if self.app().bridge.prompt.lapse().is_some() { 24 } else { 10 };
        self.frames(count);
    }
    pub fn answer(&mut self, text: &str) {
        self.window.input_mut().events.push(Event::Text(text.into()));
        self.frames(1);
        self.key(Key::Enter);
        self.frames(2);
    }
    pub fn key(&mut self, key: Key) {
        for pressed in [true, false] {
            let event = Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
            self.window.input_mut().events.push(event);
            self.window.step();
        }
    }
    /// The names of the pages in the menu.
    fn menu(&self) -> Vec<String> {
        self.window.state().menu.pages().iter().map(|(_, page)| crew::words::page_name(page)).collect()
    }
    /// Something on the page comes before a line of the menu with the same name.
    fn button<'a>(&'a self, name: &'a str) -> egui_kittest::Node<'a> {
        let in_menu = self.menu().iter().any(|page| page == name);
        let all = self.window.query_all_by_label(name).filter(|n| n.accesskit_node().role() != Role::Label);
        let node = all.min_by_key(|n| in_menu && n.accesskit_node().role() == Role::ListBoxOption);
        node.unwrap_or_else(|| panic!("no button {name} among {:?}", self.buttons()))
    }
    /// Presses a button, a tick box or a line of a list by its name. Scrolls there first, if it is out of view.
    pub fn press(&mut self, name: &str) {
        self.button(name).scroll_to_me();
        self.frames(5);
        self.button(name).click();
        self.frames(4);
    }
    pub fn place_of(&self, name: &str) -> egui::Rect {
        self.button(name).rect()
    }
    /// What has the keyboard.
    pub fn focused(&self) -> String {
        let mut all = self.window.query_all_by(|n| n.is_focused() && n.role() != Role::Window);
        all.find_map(|n| n.accesskit_node().label()).unwrap_or_default()
    }
    /// Goes to a button with the keyboard, and presses it.
    pub fn enter(&mut self, name: &str) {
        self.button(name).focus();
        self.frames(3);
        self.key(Key::Enter);
        self.frames(4);
    }
    /// Writes this into a line, instead of what is there.
    pub fn write(&mut self, name: &str, text: &str) {
        self.button(name).focus();
        self.frames(2);
        let all = Event::Key { key: Key::A, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::CTRL | Modifiers::COMMAND };
        self.window.input_mut().events.push(all);
        self.frames(1);
        let none = Event::Key { key: Key::Backspace, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        self.window.input_mut().events.push(if text.is_empty() { none } else { Event::Text(text.into()) });
        self.frames(2);
    }
    /// The names of everything that can be used.
    pub fn buttons(&self) -> Vec<String> {
        let all = self.window.query_all_by(|n| n.role() != Role::Label && n.label().is_some());
        all.filter_map(|n| n.accesskit_node().label()).collect()
    }
    pub fn sees(&self, text: &str) -> bool {
        let has = |words: Option<String>| words.is_some_and(|w| w.contains(text));
        self.window.query_all_by(|n| has(n.label()) || has(n.value())).next().is_some()
    }
    pub fn can_use(&self, name: &str) -> bool {
        let mut all = self.window.query_all_by_label(name);
        all.any(|n| !n.accesskit_node().is_disabled())
    }
    pub fn output(&self) -> String {
        self.window.state().bridge.out.text()
    }
    /// None of these is in the live output, nor in a file that the app has written, such as its logs and the history. Also not in base64, as the
    /// admin helper gets them. Says how many files there are.
    pub fn keeps_unseen(&mut self, secrets: &[&str]) -> usize {
        self.idle();
        let mut texts = vec![("the live output".to_string(), self.output())];
        let mut folders = vec![self.pc.home.clone()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).unwrap().flatten() {
                match entry.file_type().unwrap() {
                    kind if kind.is_dir() => folders.push(entry.path()),
                    kind if kind.is_file() => {
                        let content = std::fs::read(entry.path()).unwrap();
                        texts.push((entry.path().display().to_string(), String::from_utf8_lossy(&content).into_owned()));
                    }
                    _ => {}
                }
            }
        }
        for (place, text) in &texts {
            assert!(!secrets.iter().any(|one| text.contains(one) || text.contains(&base64::encode(one.as_bytes()))), "{place}");
        }
        texts.len() - 1
    }
    /// The live output has a line with this that stands out as a warning, below what was answered last.
    pub fn warned(&self, text: &str) -> bool {
        let lines = self.window.state().bridge.out.lines();
        let new = lines.iter().rposition(|l| l.text.contains(" [y/N] ")).map_or(0, |n| n + 1);
        lines[new..].iter().any(|l| l.kind == tux_crew::output::Kind::Warn && l.text.contains(text))
    }

    // ---------- the pages for the system's own tools ----------

    /// The lines of the list, without those of the menu.
    pub fn lines(&self) -> Vec<String> {
        let menu = self.menu();
        let all = self.window.query_all_by(|n| n.role() == Role::ListBoxOption);
        all.filter_map(|n| n.accesskit_node().label()).filter(|line| !menu.contains(line)).collect()
    }
    /// Draws until the list was read and is like this.
    pub fn read(&mut self, what: &str, test: impl Fn(&[String]) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        self.frames(1);
        while !test(&self.lines()) || !self.can_use("Rescan") {
            assert!(Instant::now() < end, "still not: {what}\n{:#?}\n{}", self.lines(), self.output());
            std::thread::sleep(Duration::from_millis(5));
            self.frames(1);
        }
        self.frames(1);
    }
    /// Chooses the line that has this in it.
    pub fn choose(&mut self, part: &str) {
        let end = Instant::now() + Duration::from_secs(20);
        let line = loop {
            if let Some(line) = self.lines().into_iter().find(|l| l.contains(part)) {
                break line;
            }
            assert!(Instant::now() < end, "no {part} in {:#?}", self.lines());
            std::thread::sleep(Duration::from_millis(5));
            self.frames(1);
        };
        self.press(&line);
    }
    /// Takes another one of a list that opens.
    pub fn take(&mut self, name: &str, one: &str) {
        self.press(name);
        self.until_usable(one);
        self.press(one);
    }
}
