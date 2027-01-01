// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The app's settings in one file, for another PC or for later: the text size and other small choices, the never-touch list, the profiles, and the
//! temperatures from which on it warns. Nothing that runs by itself is in it: neither the schedule nor the alerts turn themselves on somewhere else.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::alerts::{self, Limits};
use crate::keep::{self, Kept};
use crate::pc::Pc;
use crate::profiles::{self, Profile};
use crate::settings::Settings;
use crate::{files, names, restore, text, tr, trn, words};

const FORM: u64 = 1;
const LARGEST: u64 = 4 << 20;
/// The choices that go along. All others are about this PC, such as which services were turned off here.
const NAMES: [&str; 5] = ["check-up-at-start", "menu-open", "restore-points", "show-look-ups", SIZE];
/// The size of the text, and another name under which it can be in the settings.
pub const SIZE: &str = "text-size-plain";
pub const ALSO_SIZE: &str = "text-size";

/// The names and values of settings.
pub type Chosen = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Carried {
    pub settings: Chosen,
    pub language: Option<String>,
    pub kept: Vec<Kept>,
    pub profiles: Vec<Profile>,
    pub limits: Option<Limits>,
}

/// Everything as the text of a file. The error says what couldn't be read.
fn written(pc: &Pc, settings: &Chosen) -> Result<String, String> {
    let kept = keep::load(pc).map_err(|e| e.to_string())?;
    let profiles = profiles::load(pc).map_err(|e| e.to_string())?;
    let limits = alerts::load(pc).limits;
    let chosen: Map<String, Value> =
        settings.iter().filter(|(name, _)| NAMES.contains(&name.as_str())).map(|(k, v)| (k.clone(), v.as_str().into())).collect();
    let all = json!({
        "app": names::NAME,
        "form": FORM,
        "home": pc.home.to_string_lossy(),
        "settings": chosen,
        "language": words::current(),
        // as a text of its own, because names of files can hold what no other program reads
        "never touch": keep::written(&kept),
        "profiles": profiles::written(&profiles),
        "limits": {"cpu": limits.cpu, "gpu": limits.gpu, "ssd": limits.ssd},
    });
    Ok(format!("{all:#}\n"))
}

pub fn save(pc: &Pc, settings: &Chosen, path: &Path) -> Result<(), String> {
    // it says which programs and folders somebody has
    files::keep_private(path, written(pc, settings)?).map_err(|e| text::reason(&e))
}

/// Reads such a file. Nothing is changed yet.
pub fn read(pc: &Pc, path: &Path) -> Result<Carried, String> {
    let about = std::fs::metadata(path).map_err(|e| text::reason(&e))?;
    if !about.is_file() || about.len() > LARGEST {
        return Err(tr!("this isn't a file with the settings of this app"));
    }
    understood(pc, &std::fs::read_to_string(path).map_err(|e| text::reason(&e))?)
}

fn understood(pc: &Pc, data: &str) -> Result<Carried, String> {
    let wrong = || tr!("this isn't a file with the settings of this app");
    let all: Value = serde_json::from_str(data).map_err(|_| wrong())?;
    if all["app"] != names::NAME {
        return Err(wrong());
    }
    if all["form"].as_u64().is_none_or(|form| form > FORM) {
        return Err(tr!("it was saved by a newer version of the app"));
    }
    let settings = all["settings"].as_object().ok_or_else(wrong)?;
    let one = |(name, value): (&String, &Value)| Some((name.clone(), value.as_str()?.to_string()));
    let size = settings.get(ALSO_SIZE).filter(|_| !settings.contains_key(SIZE)).and_then(|v| Some((SIZE.to_string(), v.as_str()?.to_string())));
    let settings = settings.iter().filter_map(one).filter(|(name, _)| NAMES.contains(&name.as_str())).chain(size);
    let settings = settings.filter(|(_, value)| value.len() < 200).collect();
    let mut kept = all["never touch"].as_str().unwrap_or_default().to_string();
    let quoted = |path: &str| serde_json::to_string(path).unwrap_or_default().trim_matches('"').to_string();
    let (old, new) = (quoted(all["home"].as_str().unwrap_or_default()), quoted(&pc.home.to_string_lossy()));
    if old.len() > 1 && old != new {
        for end in ["/", "\""] {
            kept = kept.replace(&format!("\"{old}{end}"), &format!("\"{new}{end}"));
        }
    }
    let limit = |name: &str| all["limits"][name].as_i64();
    let limits = limit("cpu").zip(limit("gpu")).zip(limit("ssd")).map(|((cpu, gpu), ssd)| Limits { cpu, gpu, ssd });
    Ok(Carried {
        settings,
        language: all["language"].as_str().map(String::from).filter(|code| words::languages().iter().any(|l| l.code == code)),
        kept: if kept.is_empty() { vec![] } else { keep::from_text(pc, &kept).ok_or_else(wrong)? },
        profiles: profiles::from_value(&all["profiles"]).ok_or_else(wrong)?,
        limits,
    })
}

impl Carried {
    /// What is in it, in words.
    pub fn about(&self) -> String {
        let mut parts = vec![tr!("the text size and other choices of the page Settings")];
        if self.settings.get(restore::SETTING).is_some_and(|on| on == "no") {
            parts.push(tr!("no restore points before updates"));
        }
        if !self.kept.is_empty() {
            parts.push(trn!("{n} entry for the never-touch list", "{n} entries for the never-touch list", self.kept.len()));
        }
        if !self.profiles.is_empty() {
            parts.push(trn!("{n} profile", "{n} profiles", self.profiles.len()));
        }
        if self.limits.is_some() {
            parts.push(tr!("the temperatures of the alerts"));
        }
        words::some_of(&parts, parts.len())
    }

    /// Makes the small choices the same as in the file. What isn't in it was never changed there.
    pub fn choose(&self, settings: &Settings) {
        settings.set_all(self.settings.clone());
        for name in NAMES.iter().filter(|name| !self.settings.contains_key(**name) && settings.get(name).is_some()) {
            settings.forget(name);
        }
    }

    /// All of it, in one piece: the window can be closed meanwhile. settings: those of now, which are saved first.
    pub fn take_over(self, pc: &Pc, settings: &Chosen) -> Result<Vec<String>, String> {
        save(pc, settings, &before(pc))?;
        let chosen = self.clone();
        let mut problems = self.apply(pc);
        chosen.choose(&Settings::of(pc));
        if let Some(Err(e)) = chosen.language.map(|code| words::choose(&names::config(pc).join("language"), &code)) {
            problems.push(format!("{}: {}", tr!("Language"), text::reason(&e)));
        }
        Ok(problems)
    }

    /// Takes over everything else. What is protected here already stays, and a profile with the same name is replaced. Says what didn't work.
    pub fn apply(self, pc: &Pc) -> Vec<String> {
        let mut problems = vec![];
        let mut note = |what: String, done: Result<(), String>| {
            if let Err(why) = done {
                problems.push(format!("{what}: {why}"));
            }
        };
        let kept = || {
            let mut all = keep::load(pc).map_err(|e| e.to_string())?;
            self.kept.into_iter().for_each(|new| keep::put(&mut all, new));
            keep::save(pc, &all).map_err(|e| text::reason(&e))
        };
        note(tr!("Never touch"), kept());
        for profile in self.profiles {
            let done = || {
                let here = profiles::load(pc).map_err(|e| e.to_string())?;
                let same = here.iter().find(|p| p.name.trim().to_lowercase() == profile.name.trim().to_lowercase()).map(|p| p.name.clone());
                let others: Vec<Profile> = here.into_iter().filter(|p| Some(&p.name) != same.as_ref()).collect();
                match profiles::problem(&profile, &others) {
                    Some(why) => Err(why),
                    None => profiles::put(pc, profile.clone(), same.as_deref()),
                }
            };
            note(tr!("Profile {name}", name = profile.name), done());
        }
        if let Some(limits) = self.limits {
            note(tr!("Temperatures of the alerts"), alerts::set_limits(pc, limits).map_err(|e| text::reason(&e)));
        }
        problems
    }
}

/// Where the choices of before are kept when others are loaded.
pub fn before(pc: &Pc) -> PathBuf {
    names::data(pc).join("settings-before.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;

    fn profile(name: &str, step: &str) -> Profile {
        Profile { name: name.into(), steps: vec![(step.into(), "A step".into())] }
    }

    /// Nothing of it waits for the window, which can be closed by then.
    #[test]
    fn all_of_it_in_one_piece() {
        let home = Home::new();
        let settings = Settings::of(&home.pc);
        settings.set(SIZE, "16");
        let limits = Some(Limits { cpu: 91, gpu: 81, ssd: 71 });
        let chosen = Chosen::from([(SIZE.to_string(), "24".to_string())]);
        let found = Carried { settings: chosen, language: Some("de".into()), limits, ..Carried::default() };
        assert_eq!(found.take_over(&home.pc, &settings.all()), Ok(vec![]));
        assert_eq!(Settings::of(&home.pc).get(SIZE).as_deref(), Some("24"));
        assert_eq!(std::fs::read_to_string(names::config(&home.pc).join("language")).unwrap().trim(), "de");
        assert_eq!(alerts::load(&home.pc).limits.cpu, 91);
        assert_eq!(read(&home.pc, &before(&home.pc)).unwrap().settings[SIZE], "16");
    }

    #[test]
    fn to_another_pc_and_back() {
        let (one, two) = (Home::new(), Home::new());
        let settings = Settings::of(&one.pc);
        settings.set("text-size-plain", "24");
        settings.set("another-one", "x");
        keep::save(&one.pc, &[keep::folder(&one.pc.home.join("Work \"a\"")), keep::folder(Path::new("/srv/data"))]).unwrap();
        profiles::save(&one.pc, &[profile("Weekly", "trash"), profile("Monthly", "caches")]).unwrap();
        alerts::set_limits(&one.pc, Limits { cpu: 91, gpu: 82, ssd: 73 }).unwrap();
        let file = one.pc.home.join("saved.json");
        save(&one.pc, &settings.all(), &file).unwrap();

        let there = Settings::of(&two.pc);
        there.set("text-size-plain", "16");
        there.set("another-one", "y");
        there.set("show-look-ups", "no");
        keep::save(&two.pc, &[keep::folder(Path::new("/srv/data")), keep::folder(Path::new("/srv/mine"))]).unwrap();
        profiles::save(&two.pc, &[profile("weekly", "logs")]).unwrap();
        let carried = read(&two.pc, &file).unwrap();
        assert!(carried.about().contains("2 entries for the never-touch list") && carried.about().contains("2 profiles"), "{}", carried.about());
        assert!(!carried.about().contains("restore points"));
        settings.set(crate::restore::SETTING, "no");
        save(&one.pc, &settings.all(), &file).unwrap();
        let about = read(&two.pc, &file).unwrap().about();
        assert!(about.contains("no restore points before updates"), "{about}");
        carried.choose(&there);
        assert_eq!(carried.apply(&two.pc), Vec::<String>::new());
        assert_eq!(there.get("show-look-ups"), None, "it was never changed on the other one");
        assert_eq!((there.or("text-size-plain", ""), there.or("another-one", "")), ("24".into(), "y".into()));
        let paths: Vec<PathBuf> = keep::load(&two.pc).unwrap().into_iter().flat_map(|k| k.paths).collect();
        assert_eq!(paths, [PathBuf::from("/srv/data"), "/srv/mine".into(), two.pc.home.join("Work \"a\"")]);
        assert_eq!(profiles::load(&two.pc).unwrap(), [profile("Weekly", "trash"), profile("Monthly", "caches")]);
        assert_eq!(alerts::load(&two.pc).limits, Limits { cpu: 91, gpu: 82, ssd: 73 });
        assert!(!alerts::load(&two.pc).on());
    }

    /// A package here and a Flatpak there: the list has everything of both afterwards.
    #[test]
    fn what_protects_an_app_is_joined() {
        let home = Home::new();
        let app = |path: &str, package: &str| Kept {
            kind: keep::Kind::App,
            id: "org.example.Paint".into(),
            packages: vec![package.into()],
            ..keep::folder(Path::new(path))
        };
        keep::save(&home.pc, &[app("/a/one", "paint")]).unwrap();
        let there = Carried { kept: vec![app("/a/two", "paint-data")], ..Carried::default() };
        assert_eq!(there.apply(&home.pc), Vec::<String>::new());
        let all = keep::load(&home.pc).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].paths, [PathBuf::from("/a/one"), "/a/two".into()]);
        assert_eq!(all[0].packages, ["paint", "paint-data"]);
    }

    #[test]
    fn a_choice_that_the_app_does_not_know_is_left_out() {
        let home = Home::new();
        let file = home.pc.home.join("x.json");
        let text = r#"{"app":"NAME","form":1,"settings":{"sounds":"yes","text-size":"32","text-size-plain":"24","another-one":"x"},"profiles":[]}"#;
        std::fs::write(&file, text.replace("NAME", names::NAME)).unwrap();
        let settings = Settings::of(&home.pc);
        read(&home.pc, &file).unwrap().choose(&settings);
        assert_eq!(settings.all(), [("text-size-plain".to_string(), "24".to_string())].into());
        std::fs::write(&file, text.replace("NAME", names::NAME).replace(r#""text-size-plain":"24","#, "")).unwrap();
        read(&home.pc, &file).unwrap().choose(&settings);
        assert_eq!(settings.all(), [("text-size-plain".to_string(), "32".to_string())].into());
    }

    #[test]
    fn something_else_changes_nothing() {
        let home = Home::new();
        let file = home.pc.home.join("x.json");
        assert!(read(&home.pc, &file).is_err());
        let newer = format!(r#"{{"app":"{}","form":2,"settings":{{}},"profiles":[]}}"#, names::NAME);
        for (text, why) in [
            ("{", "isn't a file"),
            ("{}", "isn't a file"),
            (newer.as_str(), "newer version"),
            (&newer.replace('2', "1").replace("[]", "3"), "isn't a file"),
        ] {
            std::fs::write(&file, text).unwrap();
            assert!(read(&home.pc, &file).unwrap_err().contains(why), "{text}");
        }
    }
}
