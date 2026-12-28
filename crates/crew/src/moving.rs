// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Takes over what is on the PC under the name `OTHER_ID` when the app starts for the first time: choices, never-touch list, profiles, history,
//! schedule, alerts and the entry in the app menu.
//!
//! The files are copied, and stay there for `DAYS` days. What makes something run by itself is there only once, so it is moved. The admin part of
//! the schedule belongs to root, so the helper carries it over with its action "move-in". Until somebody has entered the password for that, it goes
//! on as it is.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::files::keep_private;
use crate::names::{self, OTHER_ID};
use crate::pc::{Pc, in_folder};
use crate::settings::{self, Settings};
use crate::{alerts, menuentry, schedule, tr};

/// When it was brought along, in the settings.
const WHEN: &str = "moved-in";
const DAYS: f64 = 30.0;
/// The choices there. They become the file with the settings, which is written last: as long as it is missing, nothing was moved.
const LOOK: &str = "look.conf";
const FILES: [&str; 5] = ["never-touch.json", "profiles.json", "schedule.json", "alerts.json", "language"];
const DATA: [&str; 7] = ["history.jsonl", "schedule-state.json", "alerts.jsonl", "alerts-told.json", "devices.json", "snapshots", "runs"];
/// What only counts for a moment, so it isn't worth carrying over.
const PASSING: [&str; 5] = ["run-now", "waiting.json", "answer", "linux-janitor.lock", "linux-janitor.socket"];

/// What came along, in words.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Brought {
    pub names: Vec<String>,
    /// What couldn't be read or written, with the reason.
    pub failed: Vec<String>,
}

/// `LOOK` follows XDG_CONFIG_HOME, and the other files don't.
fn other_configs(pc: &Pc) -> Vec<PathBuf> {
    let mut all = vec![pc.home.join(".config").join(OTHER_ID), pc.config_home().join(OTHER_ID)];
    all.dedup();
    all
}

fn other_data(pc: &Pc) -> PathBuf {
    pc.home.join(".local/share").join(OTHER_ID)
}

/// Which part of the app a file belongs to, for the user.
fn part(name: &str) -> String {
    match name {
        "never-touch.json" => tr!("the never-touch list"),
        "profiles.json" => tr!("profiles"),
        "schedule.json" | "schedule-state.json" | "runs" => tr!("the schedule"),
        "alerts.json" | "alerts.jsonl" | "alerts-told.json" => tr!("alerts"),
        "history.jsonl" => tr!("the history"),
        "snapshots" => tr!("the snapshots for \"What changed?\""),
        "devices.json" => tr!("the history of camera and microphone"),
        _ => tr!("settings"),
    }
}

/// Before anything of the app is read. None: there is nothing to bring along, or it was done before.
pub fn bring(pc: &Pc) -> Option<Brought> {
    let choices = names::config(pc).join("settings.json");
    let (configs, data) = (other_configs(pc), other_data(pc));
    if choices.symlink_metadata().is_ok() || !configs.iter().chain([&data]).any(|folder| folder.is_dir()) {
        return None;
    }
    let mut brought = Brought::default();
    let mut note = |name: &str, how: io::Result<bool>| {
        let list = match how {
            Ok(true) => &mut brought.names,
            Ok(false) => return true,
            Err(_) => &mut brought.failed,
        };
        if !list.contains(&part(name)) {
            list.push(part(name));
        }
        how.is_ok()
    };
    let there = |name: &str| configs.iter().map(|folder| folder.join(name)).find(|file| file.exists());
    let text = there(LOOK).and_then(|file| fs::read_to_string(file).ok());
    note(LOOK, Ok(text.is_some()));
    let mut done = true;
    for name in FILES {
        if let Some(from) = there(name) {
            done &= note(name, copy(&from, &names::config(pc).join(name)));
        }
    }
    for name in DATA {
        done &= note(name, copy(&data.join(name), &names::data(pc).join(name)));
    }
    if done || !brought.names.is_empty() {
        let settings = Settings::of(pc);
        let mut all = settings::from_ini(&text.unwrap_or_default());
        all.retain(|name, _| !name.starts_with("updates-") || name == crate::updates::AUTO); // what was found there is no news here
        let when = if brought.failed.is_empty() { pc.now() as i64 } else { 0 }; // then those files stay for good
        all.insert(WHEN.into(), when.to_string());
        settings.set_all(all);
    }
    (brought != Brought::default()).then_some(brought)
}

/// A file, or a folder with files. What is there already stays. False: there was nothing to copy.
fn copy(from: &Path, to: &Path) -> io::Result<bool> {
    let kind = match from.metadata() {
        Ok(kind) => kind,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if kind.is_dir() {
        let mut any = false;
        for file in in_folder(from).iter().filter(|file| file.symlink_metadata().is_ok_and(|m| m.is_file())) {
            any |= copy(file, &to.join(file.file_name().unwrap_or_default()))?;
        }
        return Ok(any);
    }
    if !kind.is_file() || to.symlink_metadata().is_ok() {
        return Ok(false);
    }
    keep_private(to, fs::read(from)?)?;
    if let (Ok(file), Ok(written)) = (fs::File::options().write(true).open(to), kind.modified()) {
        let _ = file.set_modified(written);
    }
    Ok(true)
}

/// Does the admin part of the schedule run under the other name? Only the helper can carry it over.
pub fn waits(pc: &Pc) -> bool {
    schedule::waits_to_move(pc)
}

/// At every start: what runs by itself or stands in the app menu under the other name comes from this app now. Nothing changes when this one can't
/// be started by itself, such as a build that isn't finished.
pub fn settle(pc: &Pc) -> io::Result<()> {
    if menuentry::menu_target(pc).is_none() || menuentry::odd_place(pc) {
        return Ok(());
    }
    // None: it isn't here yet, so that one must stay
    let theirs = |name: &str| -> Option<Vec<PathBuf>> {
        let all: Vec<PathBuf> = other_configs(pc).iter().map(|folder| folder.join(name)).filter(|file| file.symlink_metadata().is_ok()).collect();
        (all.is_empty() || names::config(pc).join(name).exists()).then_some(all)
    };
    if let Some(plans) = theirs("schedule.json").filter(|all| !all.is_empty()) {
        schedule::look_after(pc)?; // replaces the timer
        plans.iter().try_for_each(fs::remove_file)?;
    }
    if let Some(choices) = theirs("alerts.json") {
        alerts::take_over(pc)?;
        choices.iter().try_for_each(fs::remove_file)?;
    }
    menuentry::take_over(pc)?;
    menuentry::fresh_picture(pc)
}

/// Deletes the files under the other name when nothing was written there for long.
pub fn tidy(pc: &Pc) {
    let moved = Settings::of(pc).number(WHEN, 0) as f64;
    if moved <= 0.0 || pc.now() - moved < DAYS * 86400.0 {
        return;
    }
    let folders: Vec<PathBuf> = other_configs(pc).into_iter().chain([other_data(pc)]).collect();
    // whatever still uses them has written something there since
    let written = |path: PathBuf| fs::symlink_metadata(path).and_then(|m| m.modified()).ok()?.duration_since(UNIX_EPOCH).ok();
    let names = || [LOOK].into_iter().chain(FILES).chain(DATA);
    let is_new = |at: std::time::Duration| (0.0..DAYS * 86400.0).contains(&(pc.now() - at.as_secs_f64()));
    if folders.iter().any(|folder| names().filter_map(|name| written(folder.join(name))).any(is_new)) {
        return;
    }
    for folder in folders.into_iter().filter(|folder| folder.symlink_metadata().is_ok_and(|m| m.is_dir())) {
        for name in [LOOK].iter().chain(&FILES).chain(&DATA).chain(&PASSING) {
            let path = folder.join(name);
            // a link leads to something that the user keeps elsewhere
            let _ = match path.symlink_metadata() {
                Ok(m) if m.is_dir() => fs::remove_dir_all(&path),
                Ok(m) if !m.is_symlink() => fs::remove_file(&path),
                _ => Ok(()),
            };
        }
        let _ = fs::remove_dir(&folder); // stays with anything else in it
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::keep_whole;
    use crate::schedule::tests::Bench;
    use crate::{keep, profiles};

    const LOOKS: &str = "[General]\ntext-size-plain=24\ncheck-up-at-start=no\nupdates-auto=yes\nupdates-found=\"2026-12-24|x|y\"\nmenu-open=\"DOCTOR,GUARD\"\nwelcomed=yes\n";

    fn other(b: &Bench) {
        let (config, data) = (b.pc.home.join(".config/linux-janitor"), b.pc.home.join(".local/share/linux-janitor"));
        let put = |file: PathBuf, text: &str| keep_whole(&file, text).unwrap();
        put(config.join("look.conf"), LOOKS);
        put(config.join("profiles.json"), r#"[{"name": "Weekend", "steps": {"trash": "Empty the Trash"}}]"#);
        put(
            config.join("never-touch.json"),
            r#"{"form": 2, "never touch": [{"kind": "folder", "id": "/a", "name": "a", "paths": ["/a"], "packages": []}]}"#,
        );
        put(config.join("schedule.json"), r#"{"time": "12:00", "weekday": 1, "monthday": 1, "often": {"remind": "weekly"}}"#);
        put(config.join("alerts.json"), r#"{"full": true}"#);
        put(config.join("language"), "de");
        put(data.join("history.jsonl"), "{\"a\": 1}\n");
        put(data.join("snapshots/2026-12-20.json"), "{}");
        put(data.join("runs/1.json"), "{}");
        put(data.join("run-now"), "");
    }

    fn files(folder: &Path) -> Vec<String> {
        let all = in_folder(folder).into_iter();
        all.flat_map(|p| if p.is_dir() { files(&p) } else { vec![p.file_name().unwrap().to_string_lossy().into_owned()] }).collect()
    }

    #[test]
    fn everything_comes_along_once() {
        let b = Bench::new();
        assert_eq!(bring(&b.pc), None);
        assert!(!names::config(&b.pc).exists()); // nothing before, nothing written
        other(&b);
        let brought = bring(&b.pc).unwrap();
        assert!(brought.failed.is_empty());
        let names = ["settings", "the never-touch list", "profiles", "the schedule", "alerts", "the history", "the snapshots for \"What changed?\""];
        assert_eq!(brought.names, names);
        let settings = Settings::of(&b.pc);
        assert_eq!(
            ["text-size-plain", "check-up-at-start", "menu-open", "updates-auto", "updates-found"].map(|name| settings.or(name, "")),
            ["24", "no", "DOCTOR,GUARD", "yes", ""]
        );
        assert_eq!(profiles::load(&b.pc).unwrap()[0].name, "Weekend");
        assert_eq!(keep::load(&b.pc).unwrap()[0].id, "/a");
        assert_eq!(schedule::my_plan(&b.pc).often.len(), 1);
        assert!(alerts::load(&b.pc).on());
        assert_eq!(files(&names::data(&b.pc)), ["history.jsonl", "1.json", "2026-12-20.json"]);
        assert_eq!(files(&b.pc.home.join(".config/linux-janitor")).len(), 6); // still there
        fs::remove_file(names::config(&b.pc).join("profiles.json")).unwrap();
        assert_eq!(bring(&b.pc), None);
        assert!(profiles::load(&b.pc).unwrap().is_empty()); // what was deleted here doesn't come back
    }

    #[test]
    fn choices_elsewhere() {
        let mut b = Bench::new();
        b.pc = b.pc.clone().with_env("XDG_CONFIG_HOME", b.pc.home.join("elsewhere"));
        keep_whole(&b.pc.home.join("elsewhere/linux-janitor/look.conf"), "[General]\ntext-size-plain=28\n").unwrap();
        assert_eq!(bring(&b.pc).unwrap().names, ["settings"]);
        assert_eq!(Settings::of(&b.pc).or("text-size-plain", ""), "28");
    }

    #[test]
    fn what_cant_be_written_is_said() {
        let b = Bench::new();
        other(&b);
        keep_whole(&names::data(&b.pc), "").unwrap(); // a file where the folder should be
        let brought = bring(&b.pc).unwrap();
        assert!(brought.failed.contains(&"the history".to_string()) && brought.names.contains(&"profiles".to_string()), "{brought:?}");
    }

    fn entries(b: &Bench) -> (PathBuf, PathBuf) {
        let (start, menu) = (".config/autostart/linux-janitor-alerts.desktop", ".local/share/applications/linux-janitor.desktop");
        let (start, menu) = (b.pc.home.join(start), b.pc.home.join(menu));
        keep_whole(&start, "[Desktop Entry]\nType=Application\nExec=\"/other\" --watch\n").unwrap();
        keep_whole(&menu, "[Desktop Entry]\nType=Application\nExec=\"/other\"\n").unwrap();
        keep_whole(&b.pc.home.join(".local/share/icons/hicolor/scalable/apps/linux-janitor.svg"), "x").unwrap();
        (start, menu)
    }

    #[test]
    fn nothing_starts_twice() {
        let b = Bench::new();
        other(&b);
        let (start, menu) = entries(&b);
        let timer = |id: &str| b.pc.home.join(format!(".config/systemd/user/{id}-schedule.timer"));
        keep_whole(&timer("linux-janitor"), "x").unwrap();
        b.answer("is-enabled linux-janitor-schedule.timer", 0, "enabled");
        settle(&b.pc).unwrap();
        assert!(timer("linux-janitor").exists() && start.exists()); // the only copy of the schedule stays
        bring(&b.pc).unwrap();
        settle(&b.pc).unwrap();
        assert!(timer("tux-crew").exists() && alerts::entry_file(&b.pc).exists() && menuentry::in_menu(&b.pc));
        assert!(!timer("linux-janitor").exists() && !start.exists() && !menu.exists());
        let left = files(&b.pc.home.join(".config/linux-janitor"));
        assert_eq!(left, ["language", "look.conf", "never-touch.json", "profiles.json"]);
        assert!(!b.pc.home.join(".local/share/icons/hicolor/scalable/apps/linux-janitor.svg").exists());
        b.asked();
        settle(&b.pc).unwrap();
        assert!(b.asked().is_empty());
        let picture = b.pc.home.join(".local/share/icons/hicolor/scalable/apps/tux-crew.svg");
        fs::write(&picture, "x").unwrap();
        settle(&b.pc).unwrap();
        assert_ne!(fs::read_to_string(picture).unwrap(), "x");
    }

    #[test]
    fn alerts_that_were_turned_off_in_the_desktop_stay_off() {
        let b = Bench::new();
        other(&b);
        let (start, _) = entries(&b);
        keep_whole(&start, "[Desktop Entry]\nType=Application\nExec=\"/other\" --watch\nHidden=true\n").unwrap();
        bring(&b.pc).unwrap();
        settle(&b.pc).unwrap();
        assert!(alerts::switched_off(&b.pc) && !start.exists());
    }

    #[test]
    fn an_app_that_nothing_can_start_takes_nothing_away() {
        let mut b = Bench::new();
        other(&b);
        let (start, menu) = entries(&b);
        b.pc = b.pc.clone().with_env("APPIMAGE", "");
        bring(&b.pc).unwrap();
        settle(&b.pc).unwrap();
        assert!(start.exists() && menu.exists() && b.pc.home.join(".config/linux-janitor/schedule.json").exists());
    }

    #[test]
    fn the_files_there_go_after_a_month() {
        let b = Bench::new();
        other(&b);
        tidy(&b.pc);
        bring(&b.pc).unwrap();
        b.calendar.forward(29.0 * 86400.0);
        tidy(&b.pc);
        let (config, data) = (b.pc.home.join(".config/linux-janitor"), b.pc.home.join(".local/share/linux-janitor"));
        assert!(config.join("look.conf").exists() && data.exists());
        fs::write(data.join("mine.txt"), "").unwrap();
        b.calendar.forward(2.0 * 86400.0);
        // something was written there yesterday
        let settings = fs::File::options().write(true).open(config.join("look.conf")).unwrap();
        let at = |ago: f64| UNIX_EPOCH + std::time::Duration::from_secs_f64(b.pc.now() - ago);
        for file in [config.clone(), data.clone()].iter().flat_map(|folder| in_folder(folder)) {
            fs::File::open(file).unwrap().set_modified(at(40.0 * 86400.0)).unwrap();
        }
        settings.set_modified(at(86400.0)).unwrap();
        tidy(&b.pc);
        assert!(config.exists());
        settings.set_modified(at(40.0 * 86400.0)).unwrap();
        tidy(&b.pc);
        assert!(!config.exists());
        assert_eq!(files(&data), ["mine.txt"]);
        assert!(names::data(&b.pc).join("history.jsonl").exists());
    }
}
