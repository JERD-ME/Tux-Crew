// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Profiles: sets of steps from the pages Check-up and Privacy that the user saved under a name, to run them together.
//!
//! A profile only remembers what was ticked. Running one goes the same way as pressing Apply: it shows what would go, and asks.

use std::collections::{BTreeSet, HashSet};
use std::fmt;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::PathBuf;

use serde_json::{Map, Value, json};

use crate::cleanup::{self, Group, Programs};
use crate::fixes::available_fixes;
use crate::history::read_json;
use crate::keep;
use crate::pc::Pc;
use crate::report::{Facts, Report};
use crate::step::{Fix, Mark};
use crate::system::System;
use crate::{copies, files, names, privacy, saves, sealed, text, tr};

pub const MOST: usize = 20;
/// Letters in a name.
pub const LONGEST: usize = 40;
/// It repairs something that was found just now.
const NOT_KEPT: &str = "session-failed";

/// The file is damaged, or on a disk that isn't there right now. Saving would then lose what is in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unreadable;

impl fmt::Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&tr!("the file with the profiles is damaged"))
    }
}
impl std::error::Error for Unreadable {}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Profile {
    pub name: String,
    /// The id and the title of each, to name one that isn't there any more.
    pub steps: Vec<(String, String)>,
}

impl Profile {
    fn read(row: &Value) -> Option<Profile> {
        let steps = row.get("steps")?.as_object()?.iter().map(|(id, title)| Some((id.clone(), title.as_str()?.to_string())));
        Some(Profile { name: row.get("name")?.as_str()?.into(), steps: steps.collect::<Option<_>>()? })
    }

    fn has(&self, id: &str) -> bool {
        self.steps.iter().any(|(known, _)| known == id)
    }
}

/// Two names are the same when only spaces around them and capitals differ.
fn plain(name: &str) -> String {
    name.trim().to_lowercase()
}

fn file(pc: &Pc) -> PathBuf {
    names::config(pc).join("profiles.json")
}

pub fn load(pc: &Pc) -> Result<Vec<Profile>, Unreadable> {
    let path = file(pc);
    let data = match fs::read(&path) {
        Ok(data) => data,
        // a link to somewhere else, such as to a disk that isn't there right now
        Err(e) if e.kind() == ErrorKind::NotFound && path.ancestors().any(|p| p.is_symlink() && !p.exists()) => return Err(Unreadable),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        Err(_) => return Err(Unreadable),
    };
    let mut rows = read_json(&data).as_ref().and_then(from_value).ok_or(Unreadable)?;
    rows.retain_mut(|profile| {
        let before = profile.steps.len();
        profile.steps.retain(|(id, _)| !names::GONE.contains(&id.as_str()));
        before == 0 || !profile.steps.is_empty()
    });
    let (mut found, mut known) = (vec![], HashSet::new());
    for profile in rows {
        // the same name twice: only when somebody wrote the file by hand
        let mut names = [profile.name.clone()].into_iter().chain((2..).map(|n| format!("{} {n}", profile.name)));
        let name = names.find(|name| known.insert(plain(name))).unwrap_or_default();
        found.push(Profile { name, ..profile });
    }
    Ok(found)
}

/// The profiles as they are written into a file.
pub fn written(all: &[Profile]) -> Value {
    let steps = |p: &Profile| p.steps.iter().map(|(id, title)| (id.clone(), json!(title))).collect::<Map<_, _>>();
    all.iter().map(|p| json!({"name": p.name, "steps": steps(p)})).collect()
}

/// The other way round. None: these aren't profiles.
pub fn from_value(all: &Value) -> Option<Vec<Profile>> {
    all.as_array()?.iter().map(Profile::read).collect()
}

pub fn save(pc: &Pc, all: &[Profile]) -> io::Result<()> {
    // which browsers somebody has is nobody else's business
    files::keep_private(&file(pc), format!("{:#}", written(all)))
}

/// Puts the damaged file aside. Says where it is.
pub fn start_over(pc: &Pc) -> io::Result<PathBuf> {
    let aside = names::config(pc).join(format!("profiles-damaged-{}.json", pc.now() as i64));
    fs::rename(file(pc), &aside)?;
    Ok(aside)
}

/// Adds a profile, or puts it in the place of the one with this name. The error says why it isn't saved.
pub fn put(pc: &Pc, profile: Profile, instead_of: Option<&str>) -> Result<(), String> {
    let mut all = load(pc).map_err(|e| e.to_string())?;
    match all.iter_mut().find(|p| Some(p.name.as_str()) == instead_of) {
        Some(old) => *old = profile,
        None => all.push(profile),
    }
    save(pc, &all).map_err(|e| text::reason(&e))
}

pub fn remove(pc: &Pc, name: &str) -> Result<(), String> {
    let mut all = load(pc).map_err(|e| e.to_string())?;
    all.retain(|p| p.name != name);
    save(pc, &all).map_err(|e| text::reason(&e))
}

/// Why this can't be saved, if so.
pub fn problem(profile: &Profile, others: &[Profile]) -> Option<String> {
    let name = profile.name.trim();
    if name.is_empty() {
        Some(tr!("Give it a name."))
    } else if name.chars().count() > LONGEST {
        Some(tr!("The name is too long. {longest} letters are the most.", longest = LONGEST))
    } else if others.iter().any(|p| plain(&p.name) == plain(name)) {
        Some(tr!("There is already a profile with this name."))
    } else if profile.steps.is_empty() {
        Some(tr!("Tick at least one step."))
    } else {
        (others.len() >= MOST).then(|| tr!("There can be {most} profiles. Delete one first.", most = MOST))
    }
}

// ---------- the steps -------------------------------------------------------------

/// For steps that run without a list to look at first: what can go wrong. They need care.
pub fn risk(id: &str) -> Option<String> {
    Some(match id {
        "unneeded" => {
            tr!("Packages are removed without showing you the list first. It can pick something that you do use but that no other package needs. \
             It stops and tells you when the list is unusually long or touches the kernel, desktop, graphics driver, network or start-up.")
        }
        "kernels" => tr!("Old kernels are removed without asking. The running one and one to fall back on always stay."),
        "firmware" => {
            tr!("Firmware is written to your devices without asking. If the power fails or a device has a problem meanwhile, that device can stop \
             working. BIOS updates and any others that need you there are left for you. It only runs on mains power and never restarts the PC.")
        }
        _ => return None,
    })
}

/// What a step says about itself when it can run at any time, instead of what the check-up says about this moment.
fn note(id: &str) -> Option<String> {
    Some(match id {
        "flatpak-unused" => tr!("Only the ones that no app uses"),
        "upgrade" => tr!("Installs all system updates, also a new kernel or driver. Never restarts the PC"),
        "trash" => tr!("Everything that is in the Trash at that moment. This can't be undone"),
        "scrub" => tr!("A btrfs scrub: 30 minutes or more. You can keep using the PC"),
        "logs" => String::new(),
        _ => return risk(id),
    })
}

/// Every step of the two pages that makes sense on this PC, also when there is nothing to do right now. First those of the Check-up, then
/// those of the page Privacy by group. ticked: these too, although they have no files here at the moment.
pub fn every_step(pc: &Pc, system: &System, ticked: &BTreeSet<String>) -> Result<Vec<Fix>, keep::Unreadable> {
    // as if the check-up had found something for each
    let found = Report { facts: Facts { trash: 1, firmware: true, ..Facts::default() }, ..Report::new("", Mark::Ok, "") };
    let mut fixes = available_fixes(pc, system, &[found]).0;
    fixes.retain(|f| f.id != NOT_KEPT && (f.id != "firmware" || pc.have("fwupdmgr")));
    for fix in &mut fixes {
        if let Some(note) = note(&fix.id) {
            fix.note = text::sentence(&note);
        }
    }
    fixes.splice(0..0, copies::step(pc).into_iter().chain(sealed::step(pc)).chain(saves::step(pc))); // before anything is removed
    let (mut traces, now) = (vec![], Programs::now(pc));
    for choice in privacy::options(pc)?.iter().filter(|c| c.blocked.is_empty()) {
        // a browser or app counts when it has files here. Of the others also what is clean now, because it fills up again
        if ticked.contains(&choice.id)
            || choice.program.is_empty() && choice.is_here(pc)
            || !cleanup::targets(pc, choice)?.is_empty()
            || !cleanup::parts(pc, choice)?.is_empty()
        {
            traces.push(cleanup::as_fix(pc, choice, 0, Some(&now))?);
        }
    }
    if pc.have("az") {
        traces.push(privacy::azure_login());
    }
    traces.extend(privacy::system_fixes(pc, system));
    traces.sort_by_key(|fix| Group::ALL.iter().position(|group| group.word() == fix.group));
    fixes.extend(traces);
    Ok(fixes)
}

/// Every step that can be in a profile on this PC, in the order in which they run.
pub fn possible(pc: &Pc, system: &System, ticked: &BTreeSet<String>) -> Result<Vec<Fix>, keep::Unreadable> {
    let mut fixes = every_step(pc, system, ticked)?;
    for trash in fixes.iter_mut().filter(|f| f.id == "trash") {
        trash.confirm = tr!("Emptying the Trash deletes everything in it for good."); // how much that is, nobody knows yet
    }
    fixes.sort_by_key(|f| f.group == Group::Permanent.word());
    Ok(fixes)
}

/// The titles of what was ticked but can't be in a profile, because it is only offered while there is a reason for it.
pub fn lost(ticked: &[(String, String)], fixes: &[Fix]) -> Vec<String> {
    ticked.iter().filter(|(id, _)| !fixes.iter().any(|f| f.id == *id)).map(|(_, title)| title.clone()).collect()
}

/// What it runs here and now, and the names of the steps that this PC doesn't have at the moment, such as those of a browser that is gone.
pub fn steps(pc: &Pc, profile: &Profile, system: &System) -> Result<(Vec<Fix>, Vec<String>), keep::Unreadable> {
    let mut fixes = possible(pc, system, &profile.steps.iter().map(|(id, _)| id.clone()).collect())?;
    fixes.retain(|f| profile.has(&f.id));
    let missing = lost(&profile.steps, &fixes);
    Ok((fixes, missing))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;
    use crate::cleanup::made_up::Home;
    use crate::system::Pm;

    fn profile(name: &str, steps: &[(&str, &str)]) -> Profile {
        Profile { name: name.into(), steps: steps.iter().map(|(id, title)| (id.to_string(), title.to_string())).collect() }
    }

    fn named(pc: &Pc) -> Vec<String> {
        load(pc).unwrap().into_iter().map(|p| p.name).collect()
    }

    fn system() -> System {
        System { pm: Pm::Apt, root_fs: "btrfs".into(), ..crate::hwinfo::fake::system() }
    }

    fn ids(fixes: &[Fix]) -> Vec<&str> {
        fixes.iter().map(|f| f.id.as_str()).collect()
    }

    fn write(pc: &Pc, text: &str) {
        fs::create_dir_all(names::config(pc)).unwrap();
        fs::write(file(pc), text).unwrap();
    }

    #[test]
    fn saved_and_read_again() {
        let home = Home::new();
        assert_eq!(load(&home.pc), Ok(vec![]));
        let both = [profile("Weekend", &[("trash", "Empty the Trash"), ("upgrade", "Install system updates")]), profile("Ünï", &[("logs", "x")])];
        save(&home.pc, &both).unwrap();
        assert_eq!(load(&home.pc).unwrap(), both);
        assert_eq!(fs::metadata(file(&home.pc)).unwrap().permissions().mode() & 0o77, 0);
    }

    /// The app doesn't know such a step. It must not count as missing at every run, and a profile that has nothing else is of no use.
    #[test]
    fn a_step_that_left_the_app_leaves_the_profiles() {
        let home = Home::new();
        write(&home.pc, r#"[{"name": "A", "steps": {"pyenv": "Update pyenv", "trash": "x"}}, {"name": "B", "steps": {"pyenv": "Update pyenv"}}]"#);
        assert_eq!(load(&home.pc).unwrap(), [profile("A", &[("trash", "x")])]);
    }

    /// Or the next profile that is saved would replace all of them.
    #[test]
    fn a_damaged_file_is_no_empty_list() {
        let home = Home::new();
        let deep = "[".repeat(100_000);
        let bad =
            ["{", "5", r#"[{"name": 5, "steps": {}}]"#, r#"[{"name": "a", "steps": ["x"]}]"#, r#"[{"name": "a", "steps": {"x": 5}}]"#, "[5]", &deep];
        for text in bad {
            write(&home.pc, text);
            assert_eq!(load(&home.pc), Err(Unreadable));
            assert!(put(&home.pc, profile("A", &[("x", "x")]), None).unwrap_err().contains("damaged") && remove(&home.pc, "A").is_err());
            assert_eq!(fs::read_to_string(file(&home.pc)).unwrap(), text);
        }
        let moved = start_over(&home.pc).unwrap();
        assert_eq!(fs::read_to_string(moved).unwrap(), deep);
        assert_eq!(load(&home.pc), Ok(vec![]));
        assert!(start_over(&home.pc).is_err());
    }

    #[test]
    fn a_file_on_a_disk_that_isnt_there_is_no_empty_list() {
        let home = Home::new();
        fs::create_dir_all(names::config(&home.pc)).unwrap();
        symlink("/not/there/profiles.json", file(&home.pc)).unwrap();
        assert_eq!(load(&home.pc), Err(Unreadable));
        fs::remove_file(file(&home.pc)).unwrap();
        fs::remove_dir(names::config(&home.pc)).unwrap();
        symlink("/not/there", names::config(&home.pc)).unwrap();
        assert_eq!(load(&home.pc), Err(Unreadable));
    }

    #[test]
    fn names_that_cant_be() {
        let (others, one) = ([profile("Weekend", &[("a", "a")])], [("a", "a")]);
        let why = |name: &str, steps: &[(&str, &str)]| problem(&profile(name, steps), &others).unwrap_or_default();
        assert!(why("  ", &one).contains("name") && why("weekend ", &one).contains("already"));
        assert!(why("New", &[]).contains("one step") && why(&"x".repeat(80), &one).contains("long"));
        assert_eq!((why("New", &one).as_str(), why(&"ü".repeat(40), &one).as_str()), ("", ""));
        let many: Vec<Profile> = (0..20).map(|n| profile(&n.to_string(), &one)).collect();
        assert!(problem(&profile("New", &one), &many).unwrap().contains("20"));
    }

    #[test]
    fn put_replaces_the_one_that_was_changed() {
        let home = Home::new();
        let of = |name: &str| profile(name, &[("x", "x")]);
        save(&home.pc, &["a", "b", "c"].map(of)).unwrap();
        put(&home.pc, of("B2"), Some("b")).unwrap();
        assert_eq!(named(&home.pc), ["a", "B2", "c"]);
        put(&home.pc, of("d"), None).unwrap();
        remove(&home.pc, "a").unwrap();
        assert_eq!(named(&home.pc), ["B2", "c", "d"]);
        put(&home.pc, of("e"), Some("gone meanwhile")).unwrap();
        assert_eq!(named(&home.pc), ["B2", "c", "d", "e"]);
    }

    #[test]
    fn two_with_the_same_name_in_the_file() {
        let home = Home::new();
        let all = [profile("A", &[("x", "x")]), profile("A", &[("y", "y")]), profile("a ", &[("z", "z")]), profile("A 2", &[])];
        save(&home.pc, &all).unwrap();
        assert_eq!(named(&home.pc), ["A", "A 2", "a  2", "A 2 2"]);
        remove(&home.pc, "A").unwrap();
        let left: Vec<String> = load(&home.pc).unwrap().iter().flat_map(|p| p.steps.iter().map(|(id, _)| id.clone())).collect();
        assert_eq!(left, ["y", "z"]);
    }

    /// This form has to stay, or profiles on people's PCs can't be read any more.
    #[test]
    fn the_file_is_plain() {
        let home = Home::new();
        save(&home.pc, &[profile("A", &[("trash", "Empty")])]).unwrap();
        let text = fs::read_to_string(file(&home.pc)).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), json!([{"name": "A", "steps": {"trash": "Empty"}}]));
        // a browser in a folder whose name isn't text
        write(&home.pc, "[\n {\n  \"name\": \"Caf\\u00e9\",\n  \"steps\": {\n   \"b\\udcff-cache\": \"B\",\n   \"a\": \"A\"\n  }\n }\n]");
        assert_eq!(load(&home.pc).unwrap(), [profile("Café", &[("b\u{fffd}-cache", "B"), ("a", "A")])]);
    }

    #[test]
    fn what_can_be_in_one() {
        let home = Home::new();
        home.put(".cache/thumbnails/large/a.png", "x");
        let there = possible(&home.pc, &system(), &BTreeSet::new()).unwrap();
        let at = |id: &str| ids(&there).iter().position(|i| *i == id).unwrap_or_else(|| panic!("{id}"));
        // removals first, and what is gone for good last
        assert!(at("unneeded") < at("upgrade") && at("trash") < at("thumbnails") && at("tmp") < at("root-trash"));
        assert!(there.iter().skip_while(|f| f.group != "permanent").all(|f| f.group == "permanent") && there.last().unwrap().group == "permanent");
        assert!(!ids(&there).contains(&"firmware") && !ids(&there).contains(&NOT_KEPT));
        let wanted =
            profile("p", &[("tmp", "Temporary"), ("unneeded", "Unneeded"), ("root-trash", "T"), ("trash", "Trash"), ("b-cache", "B: Cache")]);
        let (steps, missing) = steps(&home.pc, &wanted, &system()).unwrap();
        // in the usual order, not in the one they were ticked in
        assert_eq!((ids(&steps), missing), (vec!["unneeded", "trash", "tmp", "root-trash"], vec!["B: Cache".to_string()]));
    }

    /// Or "Save as a profile" would lose what was ticked.
    #[test]
    fn every_step_of_the_two_pages_can_be_in_one() {
        let home = Home::new();
        home.put(".bash_history", "ls\n");
        home.put(".azure/telemetry.txt", "x");
        let there = ["fwupdmgr", "flatpak", "journalctl", "az", "snap"];
        let pc = home.pc.clone().answers(move |cmd| there.contains(&cmd[0]).then(|| (0, String::new())));
        let facts = Facts { trash: 1, firmware: true, ..Facts::default() };
        let found = Report { facts, suggest: [NOT_KEPT.to_string()].into_iter().collect(), ..Report::new("", Mark::Ok, "") };
        let mut offered = available_fixes(&pc, &system(), &[found]).0;
        assert!(ids(&offered).contains(&NOT_KEPT) && ids(&offered).contains(&"firmware"));
        offered.extend(privacy::available(&pc, &system(), &mut |_| {}).unwrap());
        let possible = possible(&pc, &system(), &BTreeSet::new()).unwrap();
        let missing: Vec<&str> = ids(&offered).into_iter().filter(|id| !ids(&possible).contains(id)).collect();
        assert_eq!(missing, [NOT_KEPT]);
    }

    /// One that was ticked stays, also when it has no files here at the moment.
    #[test]
    fn what_was_ticked_is_kept() {
        let home = Home::new();
        let program = privacy::options(&home.pc).unwrap().into_iter().find(|c| !c.program.is_empty() && c.blocked.is_empty()).unwrap();
        let has = |ticked: &[&str]| {
            let ticked = ticked.iter().map(|id| id.to_string()).collect();
            ids(&possible(&home.pc, &system(), &ticked).unwrap()).contains(&program.id.as_str())
        };
        assert!(!has(&[]) && has(&[&program.id]), "{}", program.id);
        home.damage();
        assert!(possible(&home.pc, &system(), &BTreeSet::new()).is_err());
    }

    /// Trim and the like are offered only when the check-up finds a reason, so they can't be repeated at any time.
    #[test]
    fn what_isnt_kept_is_named() {
        let ticked = [("trash", "Empty the Trash"), ("trim", "Turn on regular SSD trim")].map(|(id, title)| (id.to_string(), title.to_string()));
        assert_eq!(lost(&ticked, &[Fix::admin("trash", "Empty the Trash", "")]), ["Turn on regular SSD trim"]);
    }

    #[test]
    fn nothing_made_up_in_the_question_about_the_trash() {
        let home = Home::new();
        let all = possible(&home.pc, &system(), &BTreeSet::new()).unwrap();
        let trash = all.iter().find(|f| f.id == "trash").unwrap();
        assert!(!format!("{} {}", trash.confirm, trash.note).contains("1 B") && trash.confirm.contains("for good"));
        assert!(all.iter().any(|f| f.id == "unneeded" && f.note.contains("without showing you the list")));
    }
}
