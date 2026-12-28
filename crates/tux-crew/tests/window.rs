// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The menu, the search, the settings and the pages that check something.

mod common;

use common::{Rig, rig, rig_with};
use crew::settings::Settings;
use crew::step::Mark;
use crew::{history, names};
use egui::{Event, Key, Modifiers};

impl Rig {
    fn page(&mut self) -> &'static str {
        self.app().menu.page()
    }
    fn hold(&mut self, modifiers: Modifiers, key: Key) {
        self.window.key_press_modifiers(modifiers, key);
        self.frames(2);
    }
    fn look_for(&mut self, text: &str) {
        self.app().search.clear();
        self.hold(Modifiers::CTRL, Key::F);
        self.window.input_mut().events.push(Event::Text(text.into()));
        self.frames(3);
    }
}

// ---------- the menu ----------

#[test]
fn the_menu_opens_and_closes_and_remembers() {
    let mut rig = rig();
    assert_eq!(rig.page(), "CHECK-UP");
    assert!(rig.sees("Doctor: finds out what's wrong, and fixes it") && !rig.can_use("PRIVACY"));
    rig.press("Janitor, closed");
    assert!(rig.can_use("PRIVACY") && rig.page() == "CHECK-UP");
    rig.press("FILES");
    assert_eq!(rig.page(), "FILES");
    rig.press("Janitor, open");
    assert!(!rig.can_use("PRIVACY") && rig.page() == "FILES");
    assert_eq!(rig.app().bridge.settings.get("menu-open").as_deref(), Some("DOCTOR"));
    rig.app().go_to("SCHEDULE");
    rig.frames(2);
    assert!(rig.can_use("SCHEDULE") && rig.can_use("Butler, open"));
}

#[test]
fn without_the_old_screen_the_sections_have_ordinary_names() {
    let mut rig = rig();
    rig.app().bridge.settings.set(tux_crew::look::RETRO, "no");
    rig.app().bridge.redress = true;
    rig.frames(3);
    for (closed, page) in [
        ("Cleanup, closed", "Privacy"),
        ("Security, closed", "Protection"),
        ("Monitoring, closed", "Task Manager"),
        ("System, closed", "Startup"),
        ("Network and time, closed", "Connections"),
        ("Automation, closed", "Schedule"),
    ] {
        rig.press(closed);
        assert!(rig.can_use(page), "{closed}");
    }
    assert!(rig.can_use("Health, open") && !rig.buttons().iter().any(|name| name.contains("Doctor") || name.contains("Guard")));
    // both names lead there
    for (text, page) in [("guard", "Firewall"), ("butler", "Backups"), ("cleanup", "Files")] {
        rig.write("Search", text);
        rig.frames(3);
        assert!(rig.sees(page), "{text}");
    }
}

#[test]
fn the_keyboard_goes_through_the_menu() {
    let mut rig = rig();
    rig.press("CHECK-UP");
    rig.key(Key::ArrowDown);
    rig.frames(2);
    assert_eq!(rig.page(), "FIX SOMETHING");
    rig.key(Key::ArrowLeft); // to its section
    rig.key(Key::ArrowLeft);
    rig.frames(2);
    assert!(rig.can_use("Doctor, closed") && !rig.can_use("FIX SOMETHING"));
    rig.key(Key::ArrowRight);
    rig.frames(2);
    assert!(rig.can_use("Doctor, open"));
    rig.app().go_to("SETTINGS");
    rig.hold(Modifiers::CTRL, Key::Tab);
    assert_eq!(rig.page(), "CHECK-UP");
    rig.hold(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab);
    assert_eq!(rig.page(), "SETTINGS");
    rig.hold(Modifiers::CTRL, Key::PageUp);
    assert_eq!(rig.page(), "HISTORY");
}

/// A low window with all sections open: the menu has to scroll to the page that is open.
#[test]
fn the_page_that_is_open_can_be_seen_in_the_menu() {
    let mut rig = rig_with(|pc| pc, 1000.0, 520.0);
    for page in ["PRIVACY", "SECURITY", "TASK MANAGER", "STARTUP", "SCHEDULE", "SETTINGS", "CHECK-UP", "HISTORY", "CRASHES AND LOGS"] {
        rig.app().go_to(page);
        rig.frames(3);
        let place = rig.place_of(page);
        assert!(place.bottom() < 512.0 && place.top() > 100.0, "{page}: {place:?}");
    }
}

#[test]
fn the_menu_folds_away() {
    let mut rig = rig();
    let wide = rig.place_of("Run check-up").left();
    let arrow = rig.place_of("Hide the menu (F9)");
    rig.press("Hide the menu (F9)");
    rig.frames(2);
    assert!(!rig.can_use("FIX SOMETHING") && !rig.can_use("Janitor, closed") && !rig.can_use("Search"));
    assert!(rig.place_of("Run check-up").left() < wide - 100.0, "the page takes the room");
    assert_eq!(rig.app().bridge.settings.get("menu-folded").as_deref(), Some("yes"));
    let folded = rig.place_of("Show the menu (F9)");
    assert!((folded.center().y - arrow.center().y).abs() < 1.0 && folded.left() < 20.0, "{folded:?}");
    rig.picture("menu folded");
    // what leads to other pages goes on as before
    rig.app().go_to("FILES");
    rig.frames(2);
    assert!(rig.page() == "FILES" && !rig.can_use("PRIVACY") && rig.sees("FILES"), "the top says where we are");
    rig.hold(Modifiers::CTRL, Key::Tab);
    assert_ne!(rig.page(), "FILES");
    // the search brings it back until something was chosen, or until nobody wants it any more
    rig.look_for("firewall");
    assert!(rig.can_use("Search") && rig.can_use("Janitor, open"));
    rig.window.key_press(Key::Enter);
    rig.frames(3);
    assert!(rig.page() == "FIREWALL" && rig.can_use("Show the menu (F9)") && !rig.can_use("Search"));
    rig.hold(Modifiers::CTRL, Key::K);
    assert!(rig.can_use("Search"));
    rig.press("Butler, closed");
    assert!(rig.can_use("Search"), "a section only opens");
    rig.press("HISTORY");
    assert!(rig.page() == "HISTORY" && !rig.can_use("Search"));
    rig.hold(Modifiers::CTRL, Key::K);
    rig.window.key_press(Key::Escape);
    rig.frames(2);
    assert!(!rig.can_use("Search"));
    rig.window.key_press(Key::F9);
    rig.frames(2);
    assert!(rig.can_use("Butler, open") && rig.can_use("Hide the menu (F9)"));
    assert_eq!(rig.app().bridge.settings.get("menu-folded").as_deref(), Some("no"));
}

#[test]
fn a_folded_menu_stays_folded_on_a_narrow_screen() {
    let mut rig = rig_with(|pc| pc, 700.0, 1100.0);
    rig.app().bridge.settings.turn("menu-folded", true);
    rig.frames(2);
    assert!(rig.can_use("Show the menu (F9)") && !rig.can_use("Search"));
    rig.picture("menu folded on a narrow screen");
}

/// Also with all that a page says before it knows anything.
#[test]
fn no_text_lies_on_other_text_on_any_page() {
    let mut rig = rig();
    let parts = rig.app().all_parts();
    assert!(parts.len() > 25, "{parts:?}");
    for part in parts {
        rig.app().go_to(part);
        rig.frames(2);
        rig.picture(&format!("first look at {}", part.to_lowercase()));
    }
}

// ---------- pages with several views ----------

#[test]
fn a_page_with_several_views() {
    let mut rig = rig();
    rig.app().go_to("LOOSE ENDS");
    rig.frames(2);
    assert_eq!((rig.page(), rig.app().pages.in_view("FILES")), ("FILES", "LOOSE ENDS"));
    assert!(rig.can_use("Big files") && !rig.can_use("Look in your home folder"), "{:?}", rig.buttons());
    rig.press("Big files");
    assert!(rig.can_use("Look in your home folder"), "{:?}", rig.buttons());
    // the menu goes to what was open last
    rig.app().go_to("LOOSE ENDS");
    rig.press("PRIVACY");
    assert_eq!(rig.page(), "PRIVACY");
    rig.press("FILES");
    assert_eq!(rig.app().pages.in_view("FILES"), "LOOSE ENDS");
    // one view alone needs no button
    assert!(rig.app().pages.parts("FIX SOMETHING").len() < 2 || rig.can_use("FIX SOMETHING"));
}

/// Every name that leads somewhere, from the search and from other pages.
#[test]
fn each_part_is_on_one_page_of_the_menu() {
    let mut rig = rig();
    let pages: Vec<&str> = rig.app().menu.pages().iter().map(|p| p.1).collect();
    assert!(pages.len() <= 24, "{pages:?}");
    for part in rig.app().all_parts() {
        rig.app().go_to(part);
        let page = rig.page();
        assert_eq!((rig.app().pages.page_of(part), rig.app().pages.in_view(page)), (page, part));
    }
}

#[test]
fn the_search_finds_what_is_on_a_view_of_a_page() {
    let mut rig = rig();
    for (text, page, part) in [("broken shortcuts", "FILES", "LOOSE ENDS"), ("exif", "PRIVACY", "PHOTOS"), ("crontab", "STARTUP", "TIMERS")] {
        rig.look_for(text);
        rig.key(Key::Enter);
        rig.frames(3);
        assert_eq!((rig.page(), rig.app().pages.in_view(page)), (page, part), "{text}");
    }
    rig.look_for("photos");
    assert!(rig.sees("Privacy"), "the page is named beside it");
}

/// With big letters, the smallest page and the smallest output need more than there is.
#[test]
fn a_low_window_has_room_for_the_output() {
    let mut rig = rig_with(|pc| pc, 480.0, 420.0);
    for retro in [true, false] {
        rig.app().bridge.settings.turn(tux_crew::look::RETRO, retro);
        for size in ["20", "32"] {
            rig.app().bridge.settings.set(tux_crew::look::size_name(retro), size);
            for share in [0.1, 0.4, 0.9] {
                rig.app().bridge.low = tux_crew::bridge::Low { shown: true, share };
                rig.frames(3);
            }
        }
    }
}

// ---------- the search ----------

#[test]
fn the_search_opens_every_page_by_its_name() {
    let mut rig = rig();
    let pages: Vec<&str> = rig.app().menu.pages().iter().map(|(_, page)| *page).collect();
    assert!(pages.len() > 20);
    for page in pages {
        let from = if page == "SETTINGS" { "CHECK-UP" } else { "SETTINGS" };
        rig.app().go_to(from);
        rig.frames(1);
        rig.look_for(&crew::words::page_name(page));
        // the page itself, not something on it
        let line = rig.lines().into_iter().find(|line| line.ends_with(", Menu"));
        rig.choose(&line.unwrap_or_else(|| panic!("{page} isn't found by its name")));
        assert_eq!(rig.app().menu.page(), page);
        assert!(rig.app().search.is_empty());
    }
}

#[test]
fn the_search_finds_settings_and_lights_them_up() {
    let mut rig = rig();
    rig.look_for("cookies");
    assert!(rig.sees("ookies"), "nothing found");
    rig.key(Key::Escape);
    rig.frames(2);
    assert!(rig.app().search.is_empty() && rig.can_use("Run check-up"));
    rig.look_for("xyzzy");
    assert!(rig.sees("Nothing found. Try a shorter word"));
    rig.key(Key::Enter);
    assert_eq!(rig.app().search, "xyzzy");
    rig.look_for("bigger font");
    assert!(rig.sees("Text size"));
    rig.look_for("licenses and bundled");
    rig.key(Key::Enter);
    rig.frames(6);
    assert_eq!(rig.page(), "SETTINGS");
    assert!(rig.app().search.is_empty() && rig.can_use("Licenses and bundled components"));
    let focused = rig.window.ctx.memory(|m| m.focused());
    assert!(focused.is_some_and(|id| id != egui::Id::unique("the search box")));
}

#[test]
fn going_to_everything_that_can_be_found_starts_nothing() {
    let mut rig = rig();
    for text in ["a", "e", "delete", "color: blue", "run"] {
        rig.look_for(text);
        for _ in 0..5 {
            rig.key(Key::ArrowDown);
        }
        rig.key(Key::Enter);
        rig.frames(3);
        assert!(rig.app().search.is_empty(), "{text}");
        assert!(rig.app().bridge.job.is_none() && !rig.app().bridge.prompt.is_open(), "{text}");
        assert_eq!(tux_crew::look::colour_name(&rig.app().bridge.settings), "green");
    }
    rig.app().go_to("CHECK-UP");
    rig.look_for("cookies");
    rig.press("CHECK-UP");
    assert!(rig.app().search.is_empty() && rig.can_use("Run check-up"));
}

// ---------- the pages that check ----------

#[test]
fn the_check_up_fills_the_list() {
    let mut rig = rig_with(|pc| pc.programs(&[("dnf", 0, ""), ("smartctl", 0, "")]), 1120.0, 800.0);
    rig.press("Run check-up");
    rig.idle();
    let page = &rig.app().pages.checkup;
    assert!(page.about.starts_with("Last check-up at"), "{}", page.about);
    assert!(page.results.len() >= 5 && page.results.iter().all(|r| !r.summary.contains("didn't work")), "{:?}", page.results);
    assert!(!page.panel.list.rows.is_empty());
    assert!(rig.can_use("Rescan") && rig.can_use("Apply…"));
    rig.picture("check-up");
    let logs = names::data(&rig.pc);
    assert!(!logs.join("history.json").exists(), "looking isn't a run");
}

#[test]
fn disk_health_waits_for_a_button() {
    let mut rig = rig_with(|pc| pc.programs(&[("dnf", 0, ""), ("smartctl", 0, "")]), 1120.0, 800.0);
    rig.helper.say("smart", 0, &["== /dev/sda|SSD", "SMART overall-health self-assessment test result: PASSED"]);
    rig.press("Run check-up");
    rig.idle();
    assert!(rig.sees("Needs your password to read"));
    rig.press("Check disk health…");
    rig.idle();
    assert!(!rig.sees("Needs your password to read"));
    assert!(rig.helper.asked().contains(&"smart".to_string()));
}

#[test]
fn traces_are_found_and_only_ticked_by_hand() {
    let mut rig = rig_with(
        |pc| {
            for (file, text) in [(".cache/thumbnails/large/a.png", "x".repeat(5000)), (".local/share/recently-used.xbel", "<xbel/>".into())] {
                let file = pc.home.join(file);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, text).unwrap();
            }
            pc
        },
        1120.0,
        800.0,
    );
    rig.app().go_to("PRIVACY");
    rig.frames(2);
    rig.press("Look for traces");
    rig.idle();
    let list = &rig.app().pages.privacy.panel.list;
    assert!(!list.rows.is_empty());
    assert!(list.rows.iter().filter(|r| r.fix.group == "permanent").all(|r| !r.on));
    rig.picture("privacy");
}

#[test]
fn the_security_check_offers_its_repairs() {
    let mut rig = rig();
    rig.app().go_to("SECURITY");
    rig.frames(2);
    rig.press("Run security check");
    rig.idle();
    let page = &rig.app().pages.security;
    assert!(page.found().iter().any(|r| r.status != Mark::Info), "{:?}", page.found());
    assert!(rig.sees("Checked at"));
    rig.picture("security");
}

// ---------- settings ----------

#[test]
fn the_look_changes_at_once_and_stays() {
    let mut rig = rig();
    rig.app().go_to("SETTINGS");
    rig.frames(2);
    rig.press("Screen color: Blue");
    assert_eq!(Settings::of(&rig.pc).get(tux_crew::look::COLOUR).as_deref(), Some("blue"));
    rig.press("Retro look, like an old computer");
    assert!(!rig.sees("Old-screen effects") && rig.sees("Check-up"));
    assert!(rig.sees("Three penguins: a doctor, a janitor and a guard"), "the crew stays");
    assert!(!tux_crew::look::retro(&rig.app().bridge.settings));
    rig.press("Retro look, like an old computer");
    assert!(rig.sees("Old-screen effects"));
    rig.press("Licenses and bundled components");
    rig.frames(2);
    rig.press("VT323 (OFL-1.1)");
    assert!(rig.can_use("Close") && !rig.can_use("Check for updates"));
    rig.key(Key::Escape);
    rig.frames(2);
    assert!(rig.can_use("Licenses and bundled components"));
}

/// The buttons of the picker come once the disk has answered.
fn press_there(rig: &mut common::Rig, name: &str) {
    for _ in 0..200 {
        if rig.can_use(name) {
            return rig.press(name);
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        rig.frames(1);
    }
    panic!("never saw {name}");
}

#[test]
fn the_settings_go_into_a_file_and_back() {
    let mut rig = rig();
    let file = rig.pc.home.join("tux-crew-settings.json");
    rig.app().go_to("SETTINGS");
    rig.frames(2);
    rig.press("Screen color: Blue");
    rig.press("Save the settings to a file…");
    press_there(&mut rig, "Save");
    rig.until("it is saved", |_| file.exists());
    rig.idle();
    assert!(rig.output().contains("Saved as "), "{}", rig.output());
    rig.press("Screen color: Red");
    for (answer, colour) in [("n", "red"), ("y", "blue")] {
        rig.press("Load settings from a file…");
        rig.until("the picker is there", |app| !app.sheets.is_empty());
        let row = |b: &String| b.starts_with("tux-crew-settings.json");
        for _ in 0..200 {
            if rig.buttons().iter().any(row) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            rig.frames(1);
        }
        let name = rig.buttons().iter().find(|b| row(b)).unwrap().clone();
        rig.press(&name);
        rig.press("Open");
        rig.asks("Load these settings?");
        rig.answer(answer);
        rig.idle();
        rig.frames(3);
        for _ in 0..200 {
            if answer == "n" || rig.output().contains("The settings are loaded.") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            rig.frames(1);
        }
        assert_eq!(Settings::of(&rig.pc).get(tux_crew::look::COLOUR).as_deref(), Some(colour));
        assert_eq!(rig.output().contains("The settings are loaded."), answer == "y");
    }
    assert!(rig.page() == "SETTINGS" && crew::carry::before(&rig.pc).exists());
}

#[test]
fn the_keyboard_stays_where_it_was() {
    let mut rig = rig();
    rig.app().go_to("SETTINGS");
    rig.frames(2);
    let retro = "Retro look, like an old computer";
    for _ in 0..2 {
        rig.enter(retro); // a lot comes or goes below it, and the frame around it
        assert_eq!(rig.focused(), retro);
    }
    rig.key(Key::Tab);
    assert_eq!(rig.focused(), "Screen color: Red");
    rig.look_for("retro look");
    rig.key(Key::Enter);
    rig.frames(4);
    assert_eq!(rig.focused(), retro);
    rig.key(Key::Tab);
    assert_eq!(rig.focused(), "Screen color: Red");
    rig.enter("Licenses and bundled components");
    rig.frames(2);
    rig.key(Key::Tab);
    rig.key(Key::Tab);
    assert!(!["", "Licenses and bundled components"].contains(&rig.focused().as_str()), "{}", rig.focused());
    rig.key(Key::Escape);
    rig.frames(3);
    assert_eq!(rig.focused(), "Licenses and bundled components");
    // whoever takes the keyboard away means it
    rig.key(Key::Escape);
    rig.frames(3);
    assert_eq!(rig.focused(), "");
}

#[test]
fn after_a_question_the_keyboard_is_back_at_the_button() {
    let mut rig = rig_with(|pc| pc.programs(&[("dnf", 0, "")]), 1120.0, 800.0);
    rig.press("Run check-up");
    rig.idle();
    rig.press("Clear the package download cache");
    rig.enter("Apply…");
    rig.asks("Apply these changes?");
    assert!(rig.focused().starts_with("Apply these changes?"), "{}", rig.focused());
    rig.answer("n");
    rig.frames(3);
    assert_eq!(rig.focused(), "Apply…");
}

#[test]
fn into_the_app_menu_and_out_again() {
    let mut rig = rig_with(
        |mut pc| {
            pc.uid = nix::unistd::geteuid().as_raw();
            let app = pc.put("/home/alex/Apps/Tux_Crew-x86_64.AppImage", "x");
            pc.with_env("APPIMAGE", app)
        },
        1120.0,
        800.0,
    );
    let entry = crew::menuentry::menu_file(&rig.pc);
    rig.app().go_to("SETTINGS");
    rig.frames(2);
    assert!(!rig.can_use("Remove it from the app menu"));
    rig.press("Add Tux Crew to the app menu");
    rig.until("it is there", |app| app.pages.settings.can_change_menu());
    assert!(entry.exists() && rig.can_use("Update the app menu entry"));
    rig.press("Remove it from the app menu");
    rig.until("it is gone", |app| app.pages.settings.can_change_menu());
    assert!(!entry.exists() && rig.can_use("Add Tux Crew to the app menu") && !rig.can_use("Remove it from the app menu"));
}

#[test]
fn selected_text_can_be_read() {
    let mut rig = rig();
    for retro in ["yes", "no"] {
        rig.app().bridge.settings.set(tux_crew::look::RETRO, retro);
        rig.app().bridge.redress = true;
        rig.frames(3);
        let chosen = rig.window.ctx.global_style().visuals.selection;
        let [ink, ground] = [chosen.stroke.color, chosen.bg_fill].map(|c| [c.r(), c.g(), c.b()]);
        assert!(crew::desk::contrast(ink, ground) >= 3.0, "{ink:?} on {ground:?}");
    }
}

#[test]
fn the_first_start_says_what_the_app_is() {
    let mut rig = rig();
    rig.app().bridge.settings.turn("welcomed", false);
    rig.app().begin();
    rig.frames(3);
    assert!(rig.sees("Any key skips this") && !rig.sees("Welcome"));
    rig.key(Key::Space);
    rig.frames(3);
    assert!(rig.sees("Welcome") && !rig.sees("Any key skips this"));
    assert!(rig.app().bridge.job.is_none());
    assert_eq!(history::runs(&rig.pc).len(), 0);
}
