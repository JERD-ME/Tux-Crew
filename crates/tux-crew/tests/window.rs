// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The menu, the search, the settings and the pages that check something.

mod common;

use common::{Rig, rig, rig_with};
use crew::pc::Clock;
use crew::settings::Settings;
use crew::step::Mark;
use crew::{history, names};
use egui::{Event, Key, Modifiers};
use egui_kittest::kittest::Queryable;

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
    assert!(rig.sees("A penguin: Health") && !rig.can_use("Privacy"));
    rig.press("Cleanup, closed");
    assert!(rig.can_use("Privacy") && rig.page() == "CHECK-UP");
    rig.press("Files");
    assert_eq!(rig.page(), "FILES");
    rig.press("Cleanup, open");
    assert!(!rig.can_use("Privacy") && rig.page() == "FILES");
    assert_eq!(rig.app().bridge.settings.get("menu-open").as_deref(), Some("DOCTOR"));
    rig.app().go_to("SCHEDULE");
    rig.frames(2);
    assert!(rig.can_use("Schedule") && rig.can_use("Automation, open"));
}

#[test]
fn every_section_opens() {
    let mut rig = rig();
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
    assert!(rig.can_use("Health, open"));
    // the name of a section leads to its pages
    for (text, page) in [("automation", "Backups, Menu"), ("cleanup", "Files, Menu")] {
        rig.write("Search", text);
        rig.frames(3);
        assert!(rig.sees(page), "{text}");
    }
}

#[test]
fn the_keyboard_goes_through_the_menu() {
    let mut rig = rig();
    rig.press("Check-up");
    rig.key(Key::ArrowDown);
    rig.frames(2);
    assert_eq!(rig.page(), "FIX SOMETHING");
    rig.key(Key::ArrowLeft); // to its section
    rig.key(Key::ArrowLeft);
    rig.frames(2);
    assert!(rig.can_use("Health, closed") && !rig.can_use("Fix something"));
    rig.key(Key::ArrowRight);
    rig.frames(2);
    assert!(rig.can_use("Health, open"));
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
        let place = rig.place_of(&crew::words::page_name(page));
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
    assert!(!rig.can_use("Fix something") && !rig.can_use("Cleanup, closed") && !rig.can_use("Search"));
    assert!(rig.place_of("Run check-up").left() < wide - 100.0, "the page takes the room");
    assert_eq!(rig.app().bridge.settings.get("menu-folded").as_deref(), Some("yes"));
    let folded = rig.place_of("Show the menu (F9)");
    assert!((folded.center().y - arrow.center().y).abs() < 1.0 && folded.left() < 20.0, "{folded:?}");
    rig.picture("menu folded");
    // what leads to other pages goes on as before
    rig.app().go_to("FILES");
    rig.frames(2);
    assert!(rig.page() == "FILES" && !rig.can_use("Privacy") && rig.sees("Files"), "the top says where we are");
    rig.hold(Modifiers::CTRL, Key::Tab);
    assert_ne!(rig.page(), "FILES");
    // the search brings it back until something was chosen, or until nobody wants it any more
    rig.look_for("firewall");
    assert!(rig.can_use("Search") && rig.can_use("Cleanup, open"));
    rig.window.key_press(Key::Enter);
    rig.frames(3);
    assert!(rig.page() == "FIREWALL" && rig.can_use("Show the menu (F9)") && !rig.can_use("Search"));
    rig.hold(Modifiers::CTRL, Key::K);
    assert!(rig.can_use("Search"));
    rig.press("Automation, closed");
    assert!(rig.can_use("Search"), "a section only opens");
    rig.press("History");
    assert!(rig.page() == "HISTORY" && !rig.can_use("Search"));
    rig.hold(Modifiers::CTRL, Key::K);
    rig.window.key_press(Key::Escape);
    rig.frames(2);
    assert!(!rig.can_use("Search"));
    rig.window.key_press(Key::F9);
    rig.frames(2);
    assert!(rig.can_use("Automation, open") && rig.can_use("Hide the menu (F9)"));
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
    rig.press("Privacy");
    assert_eq!(rig.page(), "PRIVACY");
    rig.press("Files");
    assert_eq!(rig.app().pages.in_view("FILES"), "LOOSE ENDS");
    // one view alone needs no button
    assert!(rig.app().pages.parts("FIX SOMETHING").len() < 2 || rig.can_use("Fix something"));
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
    let every = tux_crew::pages::every_part();
    let lost: Vec<&str> = crew::tools::TOOLS.iter().map(|tool| tool.part).filter(|part| !part.is_empty() && !every.contains(part)).collect();
    assert!(lost.is_empty(), "{lost:?}");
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
    assert!(rig.sees("Photos, Privacy"), "the page is named beside it");
}

/// With big letters, the smallest page and the smallest output need more than there is.
#[test]
fn a_low_window_has_room_for_the_output() {
    let mut rig = rig_with(|pc| pc, 480.0, 420.0);
    for size in ["20", "32"] {
        rig.app().bridge.settings.set(crew::carry::SIZE, size);
        rig.app().bridge.redress = true;
        for share in [0.1, 0.4, 0.9] {
            rig.app().bridge.low = tux_crew::bridge::Low { shown: true, share };
            rig.frames(3);
        }
    }
}

/// Nothing else can be used until it is answered.
#[test]
fn a_low_window_has_room_for_a_question() {
    for size in ["10", "16", "20"] {
        let mut rig = rig_with(|pc| pc, 480.0, 420.0);
        rig.app().bridge.settings.set(crew::carry::SIZE, size);
        rig.app().bridge.redress = true;
        rig.app().bridge.low = tux_crew::bridge::Low { shown: true, share: 0.4 };
        rig.frames(3);
        rig.app().bridge.ask(tux_crew::prompt::Ask::new("Delete what is ticked in the list, for good?"), |_, _| {});
        rig.frames(4);
        let window = rig.window.ctx.content_rect();
        for name in ["Yes", "No"] {
            let place = rig.place_of(&format!("{name}: Delete what is ticked in the list, for good?"));
            assert!(window.contains_rect(place) && place.height() > 10.0, "{size} {name} {place:?}");
        }
        rig.picture(&format!("low-question-{size}"));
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
    for text in ["a", "e", "delete", "size: large", "run"] {
        rig.look_for(text);
        for _ in 0..5 {
            rig.key(Key::ArrowDown);
        }
        rig.key(Key::Enter);
        rig.frames(3);
        assert!(rig.app().search.is_empty(), "{text}");
        assert!(rig.app().bridge.job.is_none() && !rig.app().bridge.prompt.is_open(), "{text}");
        assert_eq!(tux_crew::look::text_size(&rig.app().bridge.settings), 20);
    }
    rig.app().go_to("CHECK-UP");
    rig.look_for("cookies");
    rig.press("Check-up");
    assert!(rig.app().search.is_empty() && rig.can_use("Run check-up"));
}

/// The keyboard is then at what was found, and a key that is held says so again and again.
#[test]
fn a_held_enter_only_opens_what_was_found() {
    let mut rig = rig();
    rig.look_for("look for updates once a day");

    let press = |rig: &mut Rig, pressed| {
        let event = Event::Key { key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
        rig.window.input_mut().events.push(event);
        rig.frames(1);
    };
    // long enough for the light around it to go out
    (0..40).for_each(|_| press(&mut rig, true));
    assert_eq!((rig.page(), rig.focused().contains("once a day")), ("SETTINGS", true), "{}", rig.focused());
    assert!(!rig.app().bridge.settings.on(crew::updates::AUTO, false) && !rig.output().contains("once a day"));
    press(&mut rig, false);
    // but the next press counts
    rig.key(Key::Enter);
    rig.frames(2);
    assert!(rig.app().bridge.settings.on(crew::updates::AUTO, false));
}

/// What was found would hide the page.
#[test]
fn another_way_to_a_page_ends_the_search() {
    let mut rig = rig();
    let ways: [fn(&mut Rig); 3] =
        [|rig| rig.app().go_to("SETTINGS"), |rig| rig.hold(Modifiers::CTRL, Key::PageDown), |rig| rig.app().come_forward(crew::notices::SHOW)];
    for (at, way) in ways.into_iter().enumerate() {
        rig.look_for("firewall");
        assert_eq!(rig.app().search, "firewall");
        way(&mut rig);
        rig.frames(3);
        assert!(rig.app().search.is_empty(), "{at}");
    }
    // the arrows in the menu
    rig.look_for("firewall");
    let line = crew::words::page_name("SETTINGS");
    rig.window.get_all_by_label(&line).last().unwrap().focus();
    rig.frames(2);
    let before = rig.app().menu.page();
    rig.key(Key::ArrowUp);
    rig.frames(3);
    assert!(rig.app().menu.page() != before && rig.app().search.is_empty(), "{:?}", rig.app().search);
}

/// eframe forgets that a frame was asked for as soon as another one is drawn.
#[test]
fn a_step_of_an_earlier_window_is_looked_at_again_by_itself() {
    let mut rig = rig_with(
        |pc| {
            pc.put("/proc/uptime", "1000.5 1\n");
            for (pid, parent, name, args) in [(20, 1, "bash", format!("bash\0/tmp/x.sh\0{}", names::NAME)), (21, 20, "dnf5", "dnf5\0upgrade".into())]
            {
                pc.put(&format!("/proc/{pid}/stat"), format!("{pid} ({name}) S {parent} 1 1 0 -1 0 0 0 0 0 10 5 0 0 20 0 1 0 90000 0 0\n"));
                pc.put(&format!("/proc/{pid}/status"), format!("Name:\t{name}\nNSpid:\t{pid}\n"));
                pc.put(&format!("/proc/{pid}/cmdline"), args + "\0");
            }
            pc
        },
        1120.0,
        800.0,
    );
    if std::os::unix::fs::MetadataExt::uid(&rig.pc.path("/proc/21").metadata().unwrap()) != 0 {
        return; // only steps of the administrator count
    }
    assert!(rig.sees("A step from an earlier window is still running: \"dnf5 upgrade\""), "{:?}", rig.lines());
    for _ in 0..20 {
        rig.frames(1);
        let next = rig.window.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        assert!(next.as_secs_f64() <= 3.0, "{next:?}");
    }
    std::fs::remove_dir_all(rig.pc.path("/proc/21")).unwrap();
    rig.frames(35);
    assert!(!rig.sees("A step from an earlier window"));
}

/// To dark and back again, as people do to try it.
#[test]
fn colours_that_change_twice_in_a_moment() {
    let scheme = |ground: &str, ink: &str| {
        ["Selection", "View", "Window"].map(|part| format!("[Colors:{part}]\nBackgroundNormal={ground}\nForegroundNormal={ink}\n")).concat()
    };
    let clock = Clock::default();
    let mine = clock.clone();
    let mut rig = rig_with(move |pc| pc.with_env("XDG_CURRENT_DESKTOP", "KDE").with_clock(&mine), 1120.0, 800.0);
    std::fs::create_dir_all(rig.pc.home.join(".config")).unwrap();
    let kinds = [("27,30,32", "252,252,252", true), ("252,252,252", "27,30,32", false)];
    for (ground, ink, dark) in kinds {
        std::fs::write(rig.pc.home.join(".config/kdeglobals"), scheme(ground, ink)).unwrap();
        rig.app().follow();
        rig.until(ground, |app| app.bridge.desk.dark == dark);
    }
    // while nobody sees the window, nothing is drawn, and egui's own clock stands still
    rig.frames(40);
    let ctx = rig.window.ctx.clone();
    let thinks = |rig: &mut Rig, wanted: bool| {
        (0..200).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(2));
            rig.app().think(&ctx);
            rig.app().bridge.desk.dark == wanted
        })
    };
    for (ground, ink, dark) in kinds {
        std::fs::write(rig.pc.home.join(".config/kdeglobals"), scheme(ground, ink)).unwrap();
        rig.app().follow();
        assert_eq!(thinks(&mut rig, dark), dark, "the second one waits");
        clock.forward(if dark { 0.0 } else { 3.1 });
        assert!(thinks(&mut rig, dark), "{ground}");
    }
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
    let time = rig.app().pages.checkup.about.split(':').take(2).collect::<Vec<_>>().join(":");
    // hours later, only this one is looked at
    let later = rig.pc.now() + 7.0 * 3600.0;
    let app = rig.app();
    app.bridge.pc = app.bridge.pc.clone().at(later);
    rig.press("Check disk health…");
    rig.idle();
    assert!(rig.app().pages.checkup.about.starts_with(&time), "{} and {time}", rig.app().pages.checkup.about);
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
    rig.press("Check everything");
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
    let before = rig.window.ctx.global_style().text_styles[&egui::TextStyle::Body].size;
    rig.press("Text size: Large");
    assert_eq!(Settings::of(&rig.pc).get(crew::carry::SIZE).as_deref(), Some("24"));
    assert!(rig.window.ctx.global_style().text_styles[&egui::TextStyle::Body].size > before);
    assert!(rig.sees("Three penguins: a doctor, a janitor and a guard"));
    rig.press("Licenses and bundled components");
    rig.frames(2);
    rig.press("DejaVu fonts (Bitstream-Vera)");
    assert!(rig.can_use("Close") && !rig.can_use("Check for updates"));
    rig.key(Key::Escape);
    rig.frames(2);
    assert!(rig.can_use("Licenses and bundled components"));
}

#[test]
fn each_tool_leads_to_its_makers() {
    let mut rig = rig();
    rig.app().go_to("SETTINGS");
    rig.frames(2);
    rig.press("Tools that Tux Crew uses");
    rig.frames(2);
    assert!(rig.sees("Nearly every page is a window for programs of others"));
    rig.picture("tools");
    rig.write("Find a tool", "backups");
    rig.frames(2);
    assert!(!rig.buttons().iter().any(|name| name.starts_with("USBGuard")));
    rig.press("restic, Encrypted backups · https://restic.net/");
    assert_eq!(rig.app().bridge.opened.last().map(String::as_str), Some("https://restic.net/"));
    rig.write("Find a tool", "no such tool");
    rig.frames(2);
    assert!(rig.sees("Nothing found."));
    rig.press("Close");
    rig.frames(2);
    assert!(rig.can_use("Tools that Tux Crew uses"));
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
    rig.press("Text size: Large");
    rig.press("Save the settings to a file…");
    press_there(&mut rig, "Save");
    rig.until("it is saved", |_| file.exists());
    rig.idle();
    assert!(rig.output().contains("Saved as "), "{}", rig.output());
    rig.press("Text size: Small");
    for (answer, size) in [("n", "16"), ("y", "24")] {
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
        assert_eq!(Settings::of(&rig.pc).get(crew::carry::SIZE).as_deref(), Some(size));
        assert_eq!(rig.output().contains("The settings are loaded."), answer == "y");
    }
    assert!(rig.page() == "SETTINGS" && crew::carry::before(&rig.pc).exists());
}

#[test]
fn the_keyboard_stays_where_it_was() {
    let mut rig = rig();
    rig.app().go_to("SETTINGS");
    rig.frames(2);
    for name in ["Text size: Largest", "Text size: Normal"] {
        rig.enter(name); // everything has another place then
        assert_eq!(rig.focused(), name);
    }
    rig.key(Key::Tab);
    assert_eq!(rig.focused(), "Text size: Large");
    let check_up = "Start a check-up when the app opens";
    rig.look_for(check_up);
    rig.key(Key::Enter);
    rig.frames(4);
    assert_eq!(rig.focused(), check_up);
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
    for dark in [false, true] {
        rig.app().bridge.desk.dark = dark;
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
    assert!(rig.sees("Welcome to Tux Crew (1 of 3)"));
    assert!(rig.app().bridge.job.is_none(), "the check-up waits until this was read");
    assert_eq!(history::runs(&rig.pc).len(), 0);
    rig.picture("welcome");
    rig.press("Next");
    assert!(rig.sees("Where things are (2 of 3)"));
    rig.press("Next");
    assert!(rig.sees("What you can turn on (3 of 3)") && !rig.app().bridge.settings.on("welcomed", false));
    rig.app().bridge.settings.turn("check-up-at-start", true);
    rig.press("Start");
    rig.frames(2);
    assert!(rig.app().bridge.settings.on("welcomed", false) && !rig.sees("(3 of 3)"));
    rig.until("the check-up has run", |app| app.bridge.free() && !app.pages.checkup.results.is_empty());
}
