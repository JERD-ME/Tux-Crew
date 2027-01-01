// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Another version of Wine, other options or other helpers for games of Lutris, Heroic and Bottles. Only the one value changes in the file of the
//! game. The user sees what it is now and what it will be, the file as it was stays beside the new one, and the change can be taken back.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value as Json, json};

use super::{Game, Part, Place, Setting, Shelf, is_on, open, places};
use crate::cleanup::shown;
use crate::files::keep_private;
use crate::gametools::User;
use crate::pc::{Emit, Pc};
use crate::steam::change::{beside, exact, is_gone, put};
use crate::steam::library;
use crate::step::{Fix, ended, job};
use crate::text::reason;
use crate::{names, tr, trn, yaml};

/// So many changes can be taken back.
const KEPT: usize = 20;

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub name: String,
    pub file: PathBuf,
    pub way: Vec<String>,
    pub old: Option<Json>,
    pub new: Option<Json>,
    /// The same in words.
    pub was: String,
    pub will: String,
}

/// What should change.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub place: Place,
    pub part: Part,
    pub rows: Vec<Row>,
    pub notes: Vec<String>,
    /// It takes the last change back.
    pub back: bool,
    record: Json,
}

/// What a setting says, also when there is none.
pub fn told(shelf: &Shelf, part: Part, value: Option<&Json>, usual: Option<&Json>) -> String {
    let nothing = || match part {
        Part::Tool => tr!("{program} decides", program = shelf.place.program()),
        Part::Options => tr!("no options"),
        Part::Variables => tr!("no variables"),
        Part::Front => tr!("no program"),
        Part::MangoHud | Part::GameMode => tr!("off"),
    };
    let words = |value: &Json| match part {
        _ if part.is_switch() => {
            if is_on(value) {
                tr!("on")
            } else {
                tr!("off")
            }
        }
        _ => Some(shelf.words(part, Some(value))).filter(|words| !words.is_empty()).map_or_else(nothing, |words| exact(&words)),
    };
    match (value, usual) {
        (Some(value), _) => words(value),
        (None, Some(usual)) => tr!("{value} (as for all games)", value = words(usual)),
        (None, None) => nothing(),
    }
}

impl Plan {
    /// typed: what was filled in. "" takes the game's own value away.
    pub fn new(shelf: &Shelf, games: &[&Game], part: Part, typed: &str) -> Result<Plan, String> {
        let new = shelf.value(part, typed)?;
        let mut plan = Plan { place: shelf.place.clone(), part, rows: vec![], notes: vec![], back: false, record: Json::Null };
        let (mut without, mut whole): (Vec<&str>, Vec<&str>) = (vec![], vec![]);
        for game in games {
            let Some(setting) = game.parts.get(&part) else {
                without.push(&game.name);
                continue;
            };
            let of_bottle = shelf.place.user == User::Bottles && setting.way[0] != "External_Programs";
            // Bottles always has an answer there
            let new = match (&new, shelf.place.user) {
                (None, User::Bottles) if part.is_switch() => Some(json!(false)),
                (None, User::Bottles) if part == Part::Tool => return Err(tr!("Choose a version first.")),
                (None, User::Bottles) => Some(json!("")),
                (new, _) => new.clone(),
            };
            let beside = game.beside.get(&part).and_then(|other| Plan::beside(shelf, part, typed, other));
            if (setting.own == new && beside.is_none()) || plan.rows.iter().any(|row| row.file == game.file && row.way == setting.way) {
                continue;
            }
            let (was, will) =
                (told(shelf, part, setting.own.as_ref(), setting.usual.as_ref()), told(shelf, part, new.as_ref(), setting.usual.as_ref()));
            let name = if of_bottle { tr!("the bottle {name}", name = game.of) } else { game.name.clone() };
            if of_bottle && !whole.contains(&&*game.of) {
                whole.push(&game.of);
            }
            if setting.own != new {
                let row = Row { name: name.clone(), file: game.file.clone(), way: setting.way.clone(), old: setting.own.clone(), new, was, will };
                plan.rows.push(row);
            }
            plan.rows.extend(beside.map(|(way, old, new, was, will)| Row { name, file: game.file.clone(), way, old, new: Some(new), was, will }));
        }
        if plan.rows.is_empty() {
            return Err(match without.is_empty() {
                true => tr!("The ticked games have that already, so there is nothing to change."),
                false => tr!("This can't be chosen for: {games}.", games = without.join(", ")),
            });
        }
        if !whole.is_empty() {
            plan.notes.push(tr!("In Bottles, this counts for all programs in the same bottle."));
        }
        if !without.is_empty() {
            plan.notes.push(tr!("These stay as they are, because it can't be chosen for them: {games}.", games = without.join(", ")));
        }
        if part == Part::Variables && games.iter().any(|game| shelf.counts(game, part).as_ref() != shelf.now(game, part)) {
            plan.notes.push(tr!("The variables for all games in {program} count as well.", program = shelf.place.program()));
        }
        if part == Part::Tool {
            plan.notes.push(tr!("The Windows folder of a game was made by the version it has now. Most games go on with another one, but make a copy of saved games first if they matter: a step back to an older version can fail."));
        }
        Ok(plan)
    }

    /// What Bottles would change in the same step: where it is, what it is, and what it will be, also in words.
    #[expect(clippy::type_complexity, reason = "only the few lines above take it apart")]
    fn beside(shelf: &Shelf, part: Part, typed: &str, now: &Setting) -> Option<(Vec<String>, Option<Json>, Json, String, String)> {
        let is = now.own.as_ref().and_then(Json::as_bool);
        let (is, wanted) = match part {
            Part::Tool => (is.unwrap_or(false), shelf.tools.iter().find(|tool| tool.name == typed.trim())?.in_runtime),
            // options that are written down should count, too
            _ => (is.unwrap_or(true), is.unwrap_or(true) || !typed.trim().is_empty()),
        };
        let words = |on: bool| match (part, on) {
            (Part::Tool, true) => tr!("starts in the runtime of Steam"),
            (Part::Tool, false) => tr!("starts without the runtime of Steam"),
            (_, true) => tr!("the options are switched on"),
            (_, false) => tr!("the options are switched off"),
        };
        (is != wanted).then(|| (now.way.clone(), now.own.clone(), json!(wanted), words(is), words(wanted)))
    }

    pub fn title(&self) -> String {
        // some games have two lines
        let n = self.rows.iter().map(|row| (&row.file, &row.name)).collect::<std::collections::BTreeSet<_>>().len();
        match self.part {
            _ if self.back => tr!("Undo the last change"),
            Part::Tool => trn!("Change the version of Wine or Proton of {n} game", "Change the version of Wine or Proton of {n} games", n),
            Part::Options => trn!("Change the options of {n} game", "Change the options of {n} games", n),
            Part::Variables => trn!("Change the variables of {n} game", "Change the variables of {n} games", n),
            Part::Front => trn!("Change the program in front of {n} game", "Change the program in front of {n} games", n),
            Part::MangoHud => trn!("Change MangoHud for {n} game", "Change MangoHud for {n} games", n),
            Part::GameMode => trn!("Change GameMode for {n} game", "Change GameMode for {n} games", n),
        }
    }

    pub fn list(&self) -> String {
        let mut groups: Vec<(&str, &str, Vec<&str>)> = vec![];
        for row in &self.rows {
            match groups.iter_mut().find(|(was, will, _)| *was == row.was && *will == row.will) {
                Some((.., names)) => names.push(&row.name),
                None => groups.push((&row.was, &row.will, vec![&row.name])),
            }
        }
        let of =
            |(was, will, names): &(&str, &str, Vec<&str>)| format!("{}\n    {} {was}\n    {} {will}", names.join(", "), tr!("now:"), tr!("then:"));
        groups.iter().map(of).collect::<Vec<_>>().join("\n")
    }

    /// The step that does it, after a question that shows all of it.
    pub fn fix(self) -> Fix {
        let mut note = vec![self.list()];
        note.extend(self.notes.iter().cloned());
        if !self.back {
            note.push(tr!("You can take this back with “Undo the last change…”."));
        }
        let id = if self.back { "launcher-undo" } else { "launcher-change" };
        let title = format!("{}: {}", self.place.name(), self.title());
        let work = job(move |pc, emit| run(pc, &self, emit));
        Fix { record: "tool".into(), group: String::new(), ..Fix::own(id, title, note.join("\n"), work) }
    }
}

// ---------- the step ----------

/// The file of a game that Heroic has no settings of yet.
fn empty(place: &Place, way: &[String]) -> String {
    match place.user {
        User::Heroic => json!({way.first().map_or("", String::as_str): Json::Object(Map::new()), "version": "v0", "explicit": true}).to_string(),
        _ => String::new(),
    }
}

/// The file with these other values. Err: a row whose value is another one meanwhile. None in there: it can't be done.
fn changed(place: &Place, text: &str, rows: &[&Row], emit: &mut dyn Emit) -> (Option<String>, Vec<Row>) {
    let mut text = text.to_string();
    let mut done = vec![];
    for row in rows {
        let way: Vec<&str> = row.way.iter().map(String::as_str).collect();
        let Some(mut now) = (if place.user == User::Heroic { serde_json::from_str(&text).ok() } else { yaml::read(&text) }) else {
            return (None, vec![]);
        };
        // what was shown has to be what is there, or the user said yes to something else
        if yaml::at(&now, &way).filter(|value| !value.is_null()) != row.old.as_ref() {
            emit.line(&tr!("{game}: this was changed meanwhile, so it stays as it is.", game = row.name));
            continue;
        }
        let new = if place.user == User::Heroic {
            yaml::change(&mut now, &way, row.new.as_ref()).then(|| serde_json::to_string_pretty(&now).unwrap_or_default())
        } else {
            yaml::with(&text, &way, row.new.as_ref())
        };
        let Some(new) = new.filter(|new| !new.is_empty()) else { return (None, vec![]) };
        text = new;
        done.push((*row).clone());
    }
    (Some(text), done)
}

fn run(pc: &Pc, plan: &Plan, emit: &mut dyn Emit) -> i32 {
    let program = plan.place.program();
    let is_open = |emit: &mut dyn Emit| {
        let open = open(pc, &plan.place);
        if open {
            emit.line(&tr!("{program} is open, and could undo the change. Close it first, then try again.", program));
        }
        open
    };
    if is_open(emit) {
        return ended::HELD;
    }
    let mut files: BTreeMap<&Path, Vec<&Row>> = BTreeMap::new();
    for row in &plan.rows {
        files.entry(&row.file).or_default().push(row);
    }
    let (mut done, mut undone, mut failed): (Vec<Row>, Vec<Row>, bool) = (vec![], vec![], false);
    for (file, rows) in files {
        let name = shown(pc, file);
        let mut fail = |emit: &mut dyn Emit, why: String| {
            emit.line(&why);
            undone.extend(rows.iter().map(|row| (*row).clone()));
            failed = true;
        };
        let new_file = is_gone(file);
        if new_file && plan.back {
            emit.line(&tr!("{file} isn't there any more, so there is nothing to take back in it.", file = name));
            continue;
        }
        let text = match library::slurp(file).and_then(|bytes| String::from_utf8(bytes).ok()) {
            Some(text) => text,
            None if new_file && plan.place.user == User::Heroic => empty(&plan.place, &rows[0].way),
            None => {
                fail(emit, tr!("{file} can't be read, so it stays as it is.", file = name));
                continue;
            }
        };
        let (new, ours) = changed(&plan.place, &text, &rows, emit);
        let Some(new) = new else {
            fail(emit, tr!("{file} has something in it that Tux Crew doesn't know, so it stays as it is.", file = name));
            continue;
        };
        if ours.is_empty() {
            continue;
        }
        if is_open(emit) {
            fail(emit, tr!("{file} stays as it is.", file = name));
            continue;
        }
        let written = if new_file {
            file.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| keep_private(file, &new))
        } else {
            put(file, new.as_bytes())
        };
        match written {
            Ok(()) => {
                emit.line(&tr!("Written: {file}", file = name));
                if !new_file {
                    emit.line(&tr!("As it was before: {file}", file = shown(pc, &beside(file))));
                }
                done.extend(ours);
            }
            Err(e) => fail(emit, tr!("{file} couldn't be written: {error}", file = name, error = reason(&e))),
        }
    }
    let kept = if plan.back { forget_last(pc, plan, &undone) } else { remember(pc, plan, &done) };
    if let Err(e) = kept {
        emit.line(&tr!("The list of changes couldn't be written: {error}", error = reason(&e)));
    }
    emit.line(&trn!("{n} setting was changed.", "{n} settings were changed.", done.len()));
    match () {
        () if failed => ended::FAILED,
        () if done.len() < plan.rows.len() => ended::PARTLY,
        () => ended::DONE,
    }
}

// ---------- taking it back ----------

fn record(pc: &Pc) -> PathBuf {
    names::data(pc).join("launcher-changes.json")
}

fn records(pc: &Pc) -> Vec<Json> {
    let all = library::slurp(&record(pc)).and_then(|text| serde_json::from_slice(&text).ok());
    if let Some(Json::Array(all)) = all { all } else { vec![] }
}

fn written_down(pc: &Pc, plan: &Plan, rows: &[Row]) -> Json {
    let row = |row: &Row| json!({"name": row.name, "file": row.file.to_string_lossy(), "way": row.way, "old": row.old, "new": row.new, "was": row.was, "will": row.will});
    json!({
        "part": plan.part.word(),
        "folder": plan.place.config.to_string_lossy(),
        "at": pc.now() as i64,
        "rows": rows.iter().map(row).collect::<Vec<_>>(),
    })
}

fn remember(pc: &Pc, plan: &Plan, done: &[Row]) -> io::Result<()> {
    if done.is_empty() {
        return Ok(());
    }
    let mut all = records(pc);
    all.push(written_down(pc, plan, done));
    let old = all.len().saturating_sub(KEPT);
    keep_private(&record(pc), Json::Array(all.split_off(old)).to_string())
}

/// undone: what is still as the last change left it.
fn forget_last(pc: &Pc, plan: &Plan, undone: &[Row]) -> io::Result<()> {
    let mut all = records(pc);
    let Some(at) = all.iter().rposition(|one| *one == plan.record) else { return Ok(()) };
    let rows: Vec<Row> = undone.iter().map(backwards).collect();
    let left = (!rows.is_empty()).then(|| written_down(pc, plan, &rows));
    all.splice(at..=at, left);
    keep_private(&record(pc), Json::Array(all).to_string())
}

fn backwards(row: &Row) -> Row {
    let row = row.clone();
    Row { old: row.new, new: row.old, was: row.will, will: row.was, ..row }
}

/// The last change for this program the other way round. None: there is nothing to take back.
pub fn last(pc: &Pc, place: &Place) -> Option<Plan> {
    let found = |one: Json| {
        let ours =
            places(pc).into_iter().find(|there| one["folder"].as_str().map(Path::new) == Some(&there.config)).filter(|there| there == place)?;
        let row = |row: &Json| {
            let word = |name: &str| row[name].as_str().map(String::from);
            let value = |name: &str| Some(row[name].clone()).filter(|value| !value.is_null());
            let way =
                row["way"].as_array()?.iter().map(|key| key.as_str().map(String::from)).collect::<Option<Vec<_>>>().filter(|way| !way.is_empty())?;
            let file = PathBuf::from(word("file")?);
            let row = Row { name: word("name")?, file, way, old: value("old"), new: value("new"), was: word("was")?, will: word("will")? };
            Some(backwards(&row))
        };
        let rows: Vec<Row> = one["rows"].as_array()?.iter().map(row).collect::<Option<_>>()?;
        let there = rows.iter().any(|row| !is_gone(&row.file));
        there.then(|| Some(Plan { place: ours, part: Part::of(one["part"].as_str()?)?, rows, notes: vec![], back: true, record: one.clone() }))?
    };
    records(pc).into_iter().rev().find_map(found)
}

#[cfg(test)]
mod tests {
    use super::super::{look, samples};
    use super::*;
    use crate::pc::Each;
    use crate::steam::samples::process;

    fn bench(furnish: fn(&Pc)) -> (tempfile::TempDir, Pc) {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        furnish(&pc);
        (folder, pc)
    }

    fn shelf(pc: &Pc) -> Shelf {
        look(pc, &places(pc)[0]).unwrap()
    }

    fn plan(pc: &Pc, games: &[usize], part: Part, typed: &str) -> Result<Plan, String> {
        let shelf = shelf(pc);
        Plan::new(&shelf, &games.iter().map(|n| &shelf.games[*n]).collect::<Vec<_>>(), part, typed)
    }

    fn act(pc: &Pc, plan: Plan) -> (i32, String) {
        let mut said = String::new();
        let code = run(pc, &plan, &mut Each(|line: &str| said += &format!("{line}\n")));
        (code, said)
    }

    fn words(pc: &Pc, n: usize, part: Part) -> String {
        let shelf = shelf(pc);
        shelf.words(part, shelf.games[n].parts[&part].own.as_ref())
    }

    #[test]
    fn lutris_there_and_back() {
        let (_folder, pc) = bench(samples::lutris);
        let file = format!("{}/{}/games/red-lake-1.yml", "/home/alex", samples::LUTRIS);
        let before = pc.read(&file).unwrap();
        let first = plan(&pc, &[0, 1], Part::Tool, "the latest GE-Proton").unwrap();
        assert_eq!(first.list(), "Red Lake\n    now: wine-ge-8-26-x86_64\n    then: the latest GE-Proton");
        assert!(first.notes[0].contains("can't be chosen for them: Small Boat"));
        let fix = first.clone().fix();
        assert!(fix.title.starts_with("Lutris: Change the version") && fix.note.contains("Undo the last change"), "{}", fix.note);
        assert_eq!(
            act(&pc, first),
            (ended::DONE, format!("Written: ~/{0}\nAs it was before: ~/{0}.before-tux-crew\n1 setting was changed.\n", &file[11..]))
        );
        assert_eq!(pc.read(&file).unwrap(), before.replace("wine-ge-8-26-x86_64", "ge-proton"));
        // variables of two games, one of which has none
        assert_eq!(act(&pc, plan(&pc, &[0, 1], Part::Variables, "A=1").unwrap()).0, ended::DONE);
        assert_eq!((words(&pc, 0, Part::Variables), words(&pc, 1, Part::Variables)), ("A=1".into(), "A=1".into()));
        // both changes back, the last one first
        for left in [1, 0] {
            let back = last(&pc, &places(&pc)[0]).unwrap();
            assert!(back.title() == "Undo the last change" && back.back);
            assert_eq!(act(&pc, back).0, ended::DONE);
            assert_eq!(records(&pc).len(), left);
        }
        assert_eq!(yaml::read(&pc.read(&file).unwrap()), yaml::read(&before));
        assert!(last(&pc, &places(&pc)[0]).is_none());
    }

    #[test]
    fn heroic_also_without_a_file() {
        let (_folder, pc) = bench(samples::heroic);
        let done = act(&pc, plan(&pc, &[1, 2], Part::MangoHud, "on").unwrap());
        assert!(done.0 == ended::DONE && done.1.ends_with("2 settings were changed.\n"), "{}", done.1);
        let new = pc.read(format!("/home/alex/{}/GamesConfig/side1.json", samples::HEROIC)).unwrap();
        assert_eq!(serde_json::from_str::<Json>(&new).unwrap(), json!({"side1": {"showMangohud": true}, "version": "v0", "explicit": true}));
        let quail = pc.read(format!("/home/alex/{}/GamesConfig/Quail.json", samples::HEROIC)).unwrap();
        assert!(quail.contains("\"language\": \"en\"") && quail.contains("\"showMangohud\": true"));
        act(&pc, plan(&pc, &[2], Part::Tool, "GE-Proton10-4").unwrap());
        assert_eq!(words(&pc, 2, Part::Tool), "GE-Proton10-4");
        // its own value goes, and the one for all games counts
        let plan = plan(&pc, &[2], Part::Tool, "").unwrap();
        assert_eq!(plan.rows[0].will, "Wine Default - 11.0 (as for all games)");
        act(&pc, plan);
        assert_eq!(shelf(&pc).games[2].parts[&Part::Tool].own, None);
    }

    #[test]
    fn a_whole_bottle() {
        let (_folder, pc) = bench(samples::bottles);
        let both = plan(&pc, &[0, 1], Part::Tool, "GE-Proton10-4").unwrap();
        assert_eq!((both.rows.len(), &*both.rows[0].name), (1, "the bottle My Games"));
        assert!(both.notes[0].contains("counts for all programs"));
        assert_eq!(act(&pc, both).0, ended::DONE);
        assert_eq!(words(&pc, 1, Part::Tool), "GE-Proton10-4");
        act(&pc, plan(&pc, &[0, 1], Part::Options, "A=1 mangohud %command% -w").unwrap());
        assert_eq!(
            (words(&pc, 0, Part::Options), words(&pc, 1, Part::Options)),
            ("A=1 mangohud %command% -w".into(), "A=1 mangohud %command% -w".into())
        );
        act(&pc, plan(&pc, &[0], Part::GameMode, "off").unwrap());
        assert_eq!(words(&pc, 0, Part::GameMode), "off");
        // what Bottles itself changes with it
        let file = format!("/home/alex/{}/bottles/Games/bottle.yml", samples::BOTTLES);
        let text = pc.read(&file).unwrap().replace("    mangohud: false\n", "    mangohud: false\n    use_steam_runtime: true\n");
        pc.put(&file, text.replace("        executable: field.exe\n", "        arguments_enabled: false\n        executable: field.exe\n"));
        let other = plan(&pc, &[0, 1], Part::Tool, "soda-9.0-1").unwrap();
        assert_eq!(other.title(), "Change the version of Wine or Proton of 1 game");
        assert!(other.list().ends_with("now: starts in the runtime of Steam\n    then: starts without the runtime of Steam"), "{}", other.list());
        assert_eq!(act(&pc, other).0, ended::DONE);
        let on = plan(&pc, &[0], Part::Options, "A=1 mangohud %command% -w").unwrap();
        assert_eq!(on.list(), "Field\n    now: the options are switched off\n    then: the options are switched on");
        assert_eq!(act(&pc, on).0, ended::DONE);
        let text = pc.read(&file).unwrap();
        assert!(text.contains("use_steam_runtime: false") && text.contains("arguments_enabled: true"), "{text}");
        act(&pc, last(&pc, &places(&pc)[0]).unwrap());
        act(&pc, last(&pc, &places(&pc)[0]).unwrap());
        assert!(pc.read(&file).unwrap().contains("use_steam_runtime: true") && words(&pc, 0, Part::Tool) == "GE-Proton10-4");
        assert!(plan(&pc, &[0], Part::Front, "nice").unwrap_err().contains("can't be chosen for: Field"));
        assert!(plan(&pc, &[0], Part::Tool, "").is_err());
        assert!(plan(&pc, &[0, 1], Part::GameMode, "off").unwrap_err().contains("nothing to change"));
    }

    #[test]
    fn when_nothing_may_be_changed() {
        let (_folder, pc) = bench(samples::lutris);
        let ready = plan(&pc, &[0], Part::Options, "-x").unwrap();
        process(&pc, 700, "lutris", &["python3", "/usr/bin/lutris"], "");
        let (code, said) = act(&pc, ready.clone());
        assert!(code == ended::HELD && said.starts_with("Lutris is open"), "{said}");
        std::fs::remove_dir_all(pc.path("/proc/700")).unwrap();
        // changed meanwhile
        let file = format!("/home/alex/{}/games/red-lake-1.yml", samples::LUTRIS);
        let text = pc.read(&file).unwrap();
        pc.put(&file, text.replace("-windowed", "-full"));
        let (code, said) = act(&pc, ready.clone());
        assert!(code == ended::PARTLY && said.contains("Red Lake: this was changed meanwhile"), "{said}");
        // a file that can't be understood
        pc.put(&file, "game: {args: -windowed, exe: x}\n");
        assert_eq!(act(&pc, ready.clone()).0, ended::FAILED);
        assert_eq!(pc.read(&file).unwrap(), "game: {args: -windowed, exe: x}\n");
        pc.put(&file, "game: [");
        assert_eq!(act(&pc, ready).0, ended::FAILED);
        assert!(last(&pc, &places(&pc)[0]).is_none());
    }
}
