// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Other launch options or another version of Proton for games. Steam keeps both in files that it writes again when it closes, so it has to be
//! closed first. The user sees what it is now and what it will be. The file as it was stays beside the new one, and each change is written down, so
//! it can be taken back.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde_json::{Value as Json, json};

use super::gamescope::{self, Scope};
use super::library::{self, APPS, Kind, Place, Shelf, TOOLS, Title};
use super::options::{LONG, added, checked};
use super::shortcuts;
use super::vdf::{self, Change, Node};
use crate::cleanup::shown;
use crate::files::keep_private;
use crate::pc::{Emit, Pc, Stopper};
use crate::step::{Fix, ended, job};
use crate::tasks::{self, Start};
use crate::text::{printable, reason};
use crate::{names, tr, trn};

/// Seconds that Steam gets for closing. It can have saved games to send first.
const CLOSING: f64 = 90.0;
/// So many changes can be taken back.
const KEPT: usize = 20;
const APP: &str = "com.valvesoftware.Steam";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Options,
    Tool,
}

/// What to do with the launch options that a game has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    Replace,
    Add,
    Clear,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub number: u32,
    pub name: String,
    pub old: String,
    pub new: String,
    /// Added to Steam by hand, so its launch options are in another file.
    pub added: bool,
    /// The line with the version of Proton as it was before a change, for taking that back: its name, "config" and "priority".
    line: Option<[String; 3]>,
}

/// The names in a line with a version of Proton.
const LINE: [&str; 3] = ["name", "config", "priority"];

/// Launch options as they are, with every space, but without what could move the text around.
pub fn exact(options: &str) -> String {
    let plain = options.split(' ').map(|word| printable(word, LONG + 1)).collect::<Vec<_>>().join(" ");
    let cut: String = plain.chars().take(LONG).collect();
    if cut.len() < plain.len() { cut + "…" } else { cut }
}

/// What should change.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub what: What,
    pub place: Place,
    pub account: Option<u32>,
    pub rows: Vec<Row>,
    /// The games that stay as they are, and why.
    pub left: Vec<(String, String)>,
    /// What there is to know before the answer.
    pub notes: Vec<String>,
    /// It takes the last change back.
    pub back: bool,
    /// What was written down about that change.
    record: Json,
    /// What the versions of Proton are called.
    tools: Vec<(String, String)>,
}

fn nothing() -> String {
    tr!("The ticked games have that already, so there is nothing to change.")
}

fn no_file() -> String {
    tr!("the file with its launch options can't be read")
}

impl Plan {
    fn new(shelf: &Shelf, what: What) -> Plan {
        Plan {
            what,
            place: shelf.place.clone(),
            account: shelf.account,
            rows: vec![],
            left: vec![],
            notes: vec![],
            back: false,
            record: Json::Null,
            tools: vec![],
        }
        .named(shelf)
    }

    /// Knows from now on what the versions of Proton are called.
    pub fn named(self, shelf: &Shelf) -> Plan {
        Plan { tools: shelf.tools.iter().map(|tool| (tool.id.clone(), tool.name.clone())).collect(), ..self }
    }

    fn row(game: &Title, old: &str, new: String) -> Row {
        Row { number: game.number, name: game.name.clone(), old: old.into(), new, added: game.added, line: None }
    }

    /// The launch options of these games after such a change, or why it can't be done.
    fn lines(shelf: &Shelf, games: &[&Title], change: &dyn Fn(&str) -> Result<String, String>) -> Plan {
        let mut plan = Plan::new(shelf, What::Options);
        for game in games {
            if shelf.no_options && !game.added {
                plan.left.push((game.name.clone(), no_file()));
                continue;
            }
            match change(&game.options) {
                Ok(new) if new == game.options => {}
                Ok(new) if new.len() > LONG => plan.left.push((game.name.clone(), tr!("its launch options would be too long"))),
                Ok(new) => plan.rows.push(Plan::row(game, &game.options, new)),
                Err(why) => plan.left.push((game.name.clone(), why)),
            }
        }
        plan
    }

    /// Launch options that something else than the user has changed.
    pub fn line(shelf: &Shelf, games: &[&Title], change: &dyn Fn(&str) -> Result<String, String>) -> Result<Plan, String> {
        Plan::lines(shelf, games, change).made()
    }

    /// Other launch options for these games. Err: why that can't be done.
    pub fn options(shelf: &Shelf, games: &[&Title], how: How, typed: &str) -> Result<Plan, String> {
        let typed = if how == How::Clear { String::new() } else { checked(typed)? };
        if typed.is_empty() && how != How::Clear {
            return Err(tr!("Type the launch options first."));
        }
        Plan::line(shelf, games, &|old| if how == How::Add { added(old, &typed) } else { Ok(typed.clone()) })
    }

    /// The same launch options with gamescope and these options of it before the game. None: without gamescope.
    pub fn gamescope(shelf: &Shelf, games: &[&Title], words: Option<&[String]>, scope: &Scope) -> Result<Plan, String> {
        let mut plan = Plan::lines(shelf, games, &|old| match words {
            Some(words) => gamescope::set(old, words),
            None => gamescope::without(old),
        });
        let (wayland, vain) = words.map(|words| gamescope::in_vain(words, scope)).unwrap_or_default();
        if !vain.is_empty() {
            let vain = vain.iter().map(|name| format!("“{name}”")).collect::<Vec<_>>().join(", ");
            plan.notes.push(if wayland {
                tr!("With Wayland, gamescope does nothing for: {vain}. That needs X11, or --backend sdl under “Other options”.", vain)
            } else {
                tr!("With X11 or --backend sdl, gamescope does nothing for: {vain}. That needs a session with Wayland.", vain)
            });
        }
        // with X11, it does nothing for these two
        let shown = |words: &[String]| words.iter().any(|word| word == "--hdr-enabled" || word == "--adaptive-sync");
        if (wayland || vain.is_empty()) && words.is_some_and(shown) {
            plan.notes.push(tr!("HDR and a variable refresh rate also have to be on in the display settings of the desktop."));
        }
        if words.is_none() && plan.rows.is_empty() && plan.left.is_empty() {
            return Err(tr!("None of the ticked games starts with gamescope."));
        }
        plan.made()
    }

    /// Another version of Proton for these games. id: "" lets Steam decide.
    pub fn tool(shelf: &Shelf, games: &[&Title], id: &str) -> Result<Plan, String> {
        if shelf.no_tools {
            return Err(tr!("Steam's file with the versions of Proton can't be read, so nothing is changed in it."));
        }
        let mut plan = Plan::new(shelf, What::Tool);
        plan.rows = games.iter().filter(|game| game.tool != id).map(|game| Plan::row(game, &game.tool, id.into())).collect();
        let tool = shelf.tools.iter().find(|tool| tool.id == id);
        if tool.is_none() && !id.is_empty() {
            return Err(tr!("{tool} isn't here any more. Choose another one.", tool = printable(id, 200)));
        }
        let changes = |game: &&&Title| game.tool != id;
        let names =
            |fits: &dyn Fn(&Title) -> bool| games.iter().filter(changes).filter(|game| fits(game)).map(|game| &*game.name).collect::<Vec<_>>();
        if let Some(tool) = tool {
            // a runtime for Linux can be chosen in the same place
            let for_linux =
                |id: &str| id.to_lowercase().starts_with("steamlinuxruntime") || shelf.tools.iter().any(|tool| tool.id == id && tool.native);
            let begins = |game: &Title| !tool.native && (game.tool.is_empty() || for_linux(&game.tool));
            let native = names(&|game| begins(game) && game.native == Some(true));
            if !native.is_empty() {
                plan.notes.push(tr!(
                    "There is a version for Linux of: {games}. With Proton, Steam downloads the one for Windows instead, and saved games can be in another place.",
                    games = native.join(", ")
                ));
            }
            let windows = names(&|game| tool.native && game.native == Some(false) && !game.added);
            if !windows.is_empty() {
                plan.notes.push(tr!(
                    "{tool} only runs versions for Linux, and there is none of: {games}. These won't start with it.",
                    tool = tool.name,
                    games = windows.join(", ")
                ));
            }
            let unknown = names(&|game| (tool.native || begins(game)) && game.native.is_none() && !game.added);
            if !unknown.is_empty() {
                let games = unknown.join(", ");
                plan.notes.push(if tool.native {
                    tr!("{tool} only runs versions for Linux. Whether there is one isn't known here of: {games}.", tool = tool.name, games)
                } else {
                    tr!("Whether there is a version for Linux isn't known here of: {games}. If there is, Steam downloads the one for Windows instead.", games)
                });
            }
            let newer = |game: &Title| {
                let data = library::first_number(&game.data);
                data.zip(tool.major).is_some_and(|(data, major)| data > major)
            };
            let newer = names(&newer);
            if !newer.is_empty() {
                plan.notes.push(tr!(
                    "The data of these games was used with a newer version of Proton already, and an older one can have trouble with it: {games}.",
                    games = newer.join(", ")
                ));
            }
            if !tool.there {
                plan.notes.push(tr!("{tool} isn't on this PC yet. Steam downloads it before one of these games starts.", tool = tool.name));
            }
        }
        plan.made()
    }

    fn made(self) -> Result<Plan, String> {
        match self.left.first() {
            _ if !self.rows.is_empty() => Ok(self),
            Some((name, why)) => Err(tr!("Nothing would change. {game}: {why}.", game = name, why)),
            None => Err(nothing()),
        }
    }

    pub fn title(&self) -> String {
        match (self.what, self.back) {
            (_, true) => tr!("Undo the last change"),
            (What::Options, _) => trn!("Change the launch options of {n} game", "Change the launch options of {n} games", self.rows.len()),
            (What::Tool, _) => trn!("Change the compatibility tool of {n} game", "Change the compatibility tool of {n} games", self.rows.len()),
        }
    }

    /// What it is now and what it will be. Games with the same are together.
    pub fn list(&self) -> String {
        let words = |text: &str| match self.what {
            What::Options if text.is_empty() => tr!("no launch options"),
            What::Tool if text.is_empty() => tr!("Steam decides"),
            What::Options => exact(text),
            What::Tool => self.tools.iter().find(|(id, _)| id == text).map_or_else(|| text.into(), |(_, name)| name.clone()),
        };
        let mut groups: Vec<(&str, &str, Vec<&str>)> = vec![];
        for row in &self.rows {
            match groups.iter_mut().find(|(old, new, _)| *old == row.old && *new == row.new) {
                Some((.., names)) => names.push(&row.name),
                None => groups.push((&row.old, &row.new, vec![&row.name])),
            }
        }
        let of = |(old, new, names): &(&str, &str, Vec<&str>)| {
            format!("{}\n    {} {}\n    {} {}", names.join(", "), tr!("now:"), words(old), tr!("then:"), words(new))
        };
        groups.iter().map(of).collect::<Vec<_>>().join("\n")
    }

    pub fn question(&self, pc: &Pc) -> String {
        let mut all = vec![library::whose(pc, &self.place, self.account, self.what == What::Tool), self.list()];
        all.retain(|part| !part.is_empty());
        if !self.left.is_empty() {
            let left = self.left.iter().map(|(name, why)| format!("    {name}: {why}")).collect::<Vec<_>>().join("\n");
            all.push(format!("{}\n{left}", tr!("These stay as they are:")));
        }
        all.extend(self.notes.iter().cloned());
        if library::open(pc, &self.place) {
            all.push(tr!("Steam is open. It is closed first, because it would undo the change otherwise, and opened again afterwards."));
        }
        if !self.back {
            all.push(tr!("You can take this back with “Undo the last change…”."));
        }
        all.join("\n")
    }

    /// The step that does it, after a question that shows all of it.
    pub fn fix(self, pc: &Pc) -> Fix {
        let (title, note, closes) = (self.title(), self.question(pc), library::open(pc, &self.place));
        let id = match (self.what, self.back) {
            (_, true) => "steam-undo",
            (What::Options, _) => "steam-options",
            (What::Tool, _) => "steam-proton",
        };
        let stopper = Stopper::default();
        let stop = stopper.clone();
        let work = job(move |pc, emit| run(pc, &self, closes, emit, &stopper));
        Fix { record: "tool".into(), group: String::new(), stop: Some(stop), ..Fix::own(id, title, note, work) }
    }
}

// ---------- the step ----------

fn opened() -> String {
    tr!("Steam was opened meanwhile, so nothing was changed. Close it, then try again.")
}

/// closes: the question said that Steam is closed.
fn run(pc: &Pc, plan: &Plan, closes: bool, emit: &mut dyn Emit, stop: &Stopper) -> i32 {
    let games = library::playing(pc);
    if !games.is_empty() {
        let name = |number: &u32| super::game(pc, &number.to_string()).map_or_else(|| number.to_string(), |game| game.name);
        emit.line(&tr!(
            "This game is running: {names}. Close it first, then try again.",
            names = games.iter().map(name).collect::<Vec<_>>().join(", ")
        ));
        return ended::HELD;
    }
    let open = library::open(pc, &plan.place);
    if open {
        if !closes {
            emit.line(&opened());
            return ended::HELD;
        }
        emit.line(&tr!("Closing Steam"));
        if !close(pc, &plan.place, stop) {
            if stop.stopped() {
                emit.line(&tr!("Steam was told to close already. Open it again when you want it. Nothing was changed."));
                return ended::STOPPED;
            }
            emit.line(&tr!("Steam is still open. Close it yourself, then try again. Nothing was changed."));
            return ended::HELD;
        }
    }
    let code = if stop.stopped() { ended::STOPPED } else { change(pc, plan, emit) };
    if open {
        emit.line(&tr!("Opening Steam again"));
        if reopen(pc, &plan.place).is_err() {
            emit.line(&tr!("That didn't work. Open Steam yourself."));
        }
    }
    code
}

fn steam(pc: &Pc, place: &Place) -> Vec<String> {
    let words = |all: &[&str]| all.iter().map(ToString::to_string).collect();
    match place.kind {
        Kind::Flatpak => words(&["flatpak", "run", APP]),
        Kind::Snap => words(&["snap", "run", "steam"]),
        Kind::Own if pc.have("steam") => words(&["steam"]),
        Kind::Own => vec![place.home.join("steam.sh").to_string_lossy().into_owned()],
    }
}

/// The way that Steam has for it. It says goodbye to its servers and writes its files.
fn close(pc: &Pc, place: &Place, stop: &Stopper) -> bool {
    let mut words = steam(pc, place);
    words.push("-shutdown".into());
    pc.run_for(30.0, &words);
    let end = pc.steady() + CLOSING;
    while library::open(pc, place) {
        if stop.stopped() || pc.steady() > end {
            return false;
        }
        pc.sleep(0.5);
    }
    true
}

fn reopen(pc: &Pc, place: &Place) -> io::Result<()> {
    let mut words = steam(pc, place);
    words[0] = pc.which(&words[0]).ok_or(io::ErrorKind::NotFound)?.to_string_lossy().into_owned();
    tasks::start(
        pc,
        &Start {
            command: words.into_iter().map(Into::into).collect(),
            env: pc.env_of_user(),
            folder: pc.home.clone(),
            unit: "app-steam-1.scope".into(),
            bare: false,
        },
    )
}

/// One of Steam's files, and what should change in it.
struct Work<'a> {
    file: PathBuf,
    rows: Vec<&'a Row>,
}

impl Work<'_> {
    /// What the games have at this moment.
    fn now(&self, what: What, bytes: &[u8]) -> Option<BTreeMap<u32, String>> {
        if self.rows.first().is_some_and(|row| row.added && what == What::Options) {
            return Some(shortcuts::read(bytes)?.into_iter().map(|one| (one.number, one.options)).collect());
        }
        let nodes = vdf::read(bytes)?;
        let way: &[&str] = if what == What::Options { &APPS } else { &TOOLS };
        let lines = vdf::table(&nodes, way).map(Node::nodes).unwrap_or_default();
        let text = |line: &Node| match what {
            What::Options => line.word("LaunchOptions").unwrap_or_default().into(),
            What::Tool => library::by_user(line),
        };
        Some(lines.iter().rev().filter_map(|line| Some((line.name.parse().ok()?, text(line)))).collect())
    }

    /// The lines with a version of Proton as they are.
    fn lines(bytes: &[u8]) -> BTreeMap<u32, [String; 3]> {
        let nodes = vdf::read(bytes).unwrap_or_default();
        let lines = vdf::table(&nodes, &TOOLS).map(Node::nodes).unwrap_or_default();
        let whole = |line: &Node| LINE.map(|name| line.word(name).unwrap_or_default().to_string());
        lines.iter().rev().filter_map(|line| Some((line.name.parse().ok()?, whole(line)))).collect()
    }

    fn changed(&self, what: What, bytes: &[u8], rows: &[&Row]) -> Option<Vec<u8>> {
        if rows.iter().any(|row| row.number == 0) {
            return None; // that line is for all games
        }
        let lines = if what == What::Tool { Self::lines(bytes) } else { BTreeMap::new() };
        let set = |line: [String; 3]| Change::Set(LINE.into_iter().zip(line).collect());
        let change = |row: &&Row| -> Change {
            match what {
                What::Options => Change::Set(vec![("LaunchOptions", row.new.clone())]),
                What::Tool => match (&row.line, row.new.is_empty()) {
                    (Some(line), _) => set(line.clone()),
                    (None, true) => Change::Gone,
                    (None, false) => {
                        let config = lines.get(&row.number).map(|[_, config, _]| config.clone()).unwrap_or_default();
                        set([row.new.clone(), config, "250".into()])
                    }
                },
            }
        };
        match what {
            What::Options if rows.first().is_some_and(|row| row.added) => {
                shortcuts::changed(bytes, &rows.iter().map(|row| (row.number, row.new.clone())).collect())
            }
            What::Options => vdf::changed(bytes, &APPS, &rows.iter().map(|row| (row.number.to_string(), change(row))).collect()),
            What::Tool => vdf::changed(bytes, &TOOLS, &rows.iter().map(|row| (row.number.to_string(), change(row))).collect()),
        }
    }
}

/// The file as it was before the last change.
pub(crate) fn beside(file: &Path) -> PathBuf {
    let mut name = file.file_name().unwrap_or_default().to_owned();
    name.push(".before-tux-crew");
    file.with_file_name(name)
}

pub(crate) fn put(file: &Path, bytes: &[u8]) -> io::Result<()> {
    let mode = file.metadata()?.mode() & 0o777;
    let old = beside(file);
    keep_private(&old, fs::read(file)?)?;
    keep_private(file, bytes)?;
    fs::set_permissions(file, fs::Permissions::from_mode(mode))
}

fn change(pc: &Pc, plan: &Plan, emit: &mut dyn Emit) -> i32 {
    let home = &plan.place.home;
    let (added, usual): (Vec<&Row>, Vec<&Row>) = plan.rows.iter().partition(|row| row.added && plan.what == What::Options);
    let files = match (plan.what, plan.account) {
        (What::Tool, _) => vec![Work { file: library::tools_file(home), rows: usual }],
        (What::Options, Some(account)) => {
            vec![Work { file: library::options_file(home, account), rows: usual }, Work { file: library::shortcuts_file(home, account), rows: added }]
        }
        (What::Options, None) => vec![],
    };
    let (mut done, mut undone, mut failed): (Vec<Row>, Vec<&Row>, bool) = (vec![], vec![], false);
    for work in files.iter().filter(|work| !work.rows.is_empty()) {
        let name = shown(pc, &work.file);
        if plan.back && is_gone(&work.file) {
            emit.line(&tr!("{file} isn't there any more, so there is nothing to take back in it.", file = name));
            continue;
        }
        let Some((bytes, now)) =
            library::slurp(&work.file).and_then(|bytes| Some((work.now(plan.what, &bytes)?, bytes))).map(|(now, bytes)| (bytes, now))
        else {
            emit.line(&tr!("{file} can't be read, so it stays as it is.", file = name));
            undone.extend(&work.rows);
            failed = true;
            continue;
        };
        let mut rows = vec![];
        for row in &work.rows {
            // what was shown has to be what is there, or the user said yes to something else
            if now.get(&row.number).map_or("", String::as_str) == row.old {
                rows.push(*row);
            } else {
                emit.line(&tr!("{game}: this was changed in Steam meanwhile, so it stays as it is.", game = row.name));
            }
        }
        if rows.is_empty() {
            continue;
        }
        let Some(new) = work.changed(plan.what, &bytes, &rows) else {
            emit.line(&tr!("{file} has something in it that Tux Crew doesn't know, so it stays as it is.", file = name));
            undone.extend(rows);
            failed = true;
            continue;
        };
        if library::open(pc, &plan.place) {
            if done.is_empty() && !failed {
                emit.line(&opened());
                return ended::HELD;
            }
            emit.line(&tr!("Steam was opened meanwhile, so {file} stays as it is. Close it, then try again.", file = name));
            undone.extend(rows);
            failed = true;
            continue;
        }
        match put(&work.file, &new) {
            Ok(()) => {
                emit.line(&tr!("Written: {file}", file = name));
                emit.line(&tr!("As it was before: {file}", file = shown(pc, &beside(&work.file))));
                let lines = if plan.what == What::Tool { Work::lines(&bytes) } else { BTreeMap::new() };
                done.extend(rows.into_iter().map(|row| Row { line: lines.get(&row.number).cloned(), ..row.clone() }));
            }
            Err(e) => {
                emit.line(&tr!("{file} couldn't be written: {error}", file = name, error = reason(&e)));
                undone.extend(rows);
                failed = true;
            }
        }
    }
    if plan.back {
        // what didn't work can be tried again
        if let Err(e) = forget_last(pc, plan, &undone) {
            emit.line(&tr!("The list of changes couldn't be written: {error}", error = reason(&e)));
        }
    } else if let Err(e) = remember(pc, plan, &done) {
        emit.line(&tr!("The change can't be taken back here, because writing it down failed: {error}", error = reason(&e)));
    }
    emit.line(&trn!("{n} game was changed.", "{n} games were changed.", done.len()));
    match () {
        () if failed => ended::FAILED,
        () if done.len() < plan.rows.len() => ended::PARTLY,
        () => ended::DONE,
    }
}

// ---------- taking it back ----------

fn record(pc: &Pc) -> PathBuf {
    names::data(pc).join("steam-changes.json")
}

fn records(pc: &Pc) -> Vec<Json> {
    let all = library::slurp(&record(pc)).and_then(|text| serde_json::from_slice(&text).ok());
    if let Some(Json::Array(all)) = all { all } else { vec![] }
}

fn written_down(pc: &Pc, plan: &Plan, rows: &[Row]) -> Json {
    let row = |row: &Row| json!({"number": row.number, "name": row.name, "old": row.old, "new": row.new, "added": row.added, "line": row.line});
    json!({
        "what": if plan.what == What::Options { "options" } else { "proton" },
        "home": plan.place.home.to_string_lossy(),
        "account": plan.account,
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
fn forget_last(pc: &Pc, plan: &Plan, undone: &[&Row]) -> io::Result<()> {
    let mut all = records(pc);
    let Some(at) = all.iter().rposition(|one| *one == plan.record) else { return Ok(()) };
    let rows: Vec<Row> = undone.iter().map(|row| Row { old: row.new.clone(), new: row.old.clone(), ..(*row).clone() }).collect();
    let left = (!rows.is_empty()).then(|| written_down(pc, plan, &rows));
    all.splice(at..=at, left);
    keep_private(&record(pc), Json::Array(all).to_string())
}

pub(crate) fn is_gone(file: &Path) -> bool {
    file.symlink_metadata().is_err_and(|e| matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory))
}

/// The last change the other way round. None: there is nothing to take back.
pub fn last(pc: &Pc) -> Option<Plan> {
    let places = library::places(pc);
    records(pc).into_iter().rev().find_map(|one| backwards(&places, one))
}

/// None: its Steam or its account isn't here any more, so it isn't in the way of those before it.
fn backwards(places: &[Place], one: Json) -> Option<Plan> {
    let home = PathBuf::from(one["home"].as_str()?);
    let place = places.iter().find(|place| place.home == home)?.clone();
    let row = |row: &Json| {
        let word = |name: &str| row[name].as_str().map(String::from);
        let number = u32::try_from(row["number"].as_u64()?).ok()?;
        let line = serde_json::from_value(row["line"].clone()).ok();
        Some(Row { number, name: word("name")?, old: word("new")?, new: word("old")?, added: row["added"].as_bool()?, line })
    };
    let rows: Vec<Row> = one["rows"].as_array()?.iter().map(row).collect::<Option<_>>()?;
    let what = if one["what"].as_str()? == "options" { What::Options } else { What::Tool };
    let account = one["account"].as_u64().and_then(|number| u32::try_from(number).ok());
    let files = match (what, account) {
        (What::Tool, _) => vec![library::tools_file(&home)],
        (What::Options, Some(account)) => vec![library::options_file(&home, account), library::shortcuts_file(&home, account)],
        (What::Options, None) => vec![],
    };
    let there = !rows.is_empty() && files.iter().any(|file| !is_gone(file));
    there.then(|| Plan { what, place, account, rows, left: vec![], notes: vec![], back: true, record: one, tools: vec![] })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::super::library::look;
    use super::super::samples::{ANN, HOME, furnish, process};
    use super::*;
    use crate::pc::{Clock, Each};

    struct Bench {
        pc: Pc,
        /// Commands that ran.
        ran: Arc<Mutex<Vec<String>>>,
        _folder: tempfile::TempDir,
    }

    /// A PC with games, where Steam closes when it is told to.
    fn bench() -> Bench {
        let folder = tempfile::tempdir().unwrap();
        let ran = Arc::new(Mutex::new(vec![]));
        let pc = Pc::pretend(folder.path());
        let (proc, list) = (pc.path("/proc"), ran.clone());
        let pc = pc.with_clock(&Clock::default()).answers(move |words| {
            list.lock().unwrap().push(words.join(" "));
            if words == ["steam", "-shutdown"] {
                let _ = fs::remove_dir_all(proc.join("60"));
            }
            (words[0] == "steam").then(|| (0, String::new()))
        });
        furnish(&pc);
        Bench { pc, ran, _folder: folder }
    }

    impl Bench {
        fn run(&self, plan: Plan) -> (i32, String) {
            let mut said = String::new();
            let fix = plan.fix(&self.pc);
            let end = (fix.job.unwrap())(&self.pc, &mut Each(|line: &str| said.push_str(&format!("{line}\n"))));
            (end.code, said)
        }
        fn shelf(&self) -> Shelf {
            look(&self.pc, None, None).unwrap()
        }
        fn read(&self, file: &str) -> String {
            fs::read_to_string(self.pc.path(format!("{HOME}/{file}"))).unwrap()
        }
        fn opens_steam(&self) {
            process(&self.pc, 60, "steam", &["steam"], "");
        }
    }

    fn all(shelf: &Shelf) -> Vec<&Title> {
        shelf.games.iter().collect()
    }

    const LOCAL: &str = "userdata/1000/config/localconfig.vdf";
    const CONFIG: &str = "config/config.vdf";

    #[test]
    fn launch_options_of_all_games_and_back() {
        let b = bench();
        let (before, shelf) = (b.read(LOCAL), b.shelf());
        let plan = Plan::options(&shelf, &all(&shelf), How::Add, "gamemoderun %command%").unwrap();
        let list = plan.list();
        assert_eq!(
            list,
            "Arena, Neon Town\n    now: no launch options\n    then: gamemoderun %command%\nHats\n    now: -novid\n    then: gamemoderun %command% -novid\nMy Emulator\n    now: -f\n    then: gamemoderun %command% -f"
        );
        let (code, said) = b.run(plan);
        assert_eq!(code, ended::DONE, "{said}");
        assert!(said.contains("4 games were changed."), "{said}");
        let options = |shelf: &Shelf| shelf.games.iter().map(|g| g.options.clone()).collect::<Vec<_>>();
        assert_eq!(
            options(&b.shelf()),
            ["gamemoderun %command%", "gamemoderun %command% -novid", "gamemoderun %command% -f", "gamemoderun %command%"]
        );
        // the rest of the file is as it was, a copy of the old one is there, and Steam wasn't touched
        assert!(b.read(LOCAL).contains("\"Zoe\"") && b.read(LOCAL).contains("\"1700000000\""));
        assert_eq!(b.read(&format!("{LOCAL}.before-tux-crew")), before);
        assert!(b.ran.lock().unwrap().iter().all(|line| !line.contains("shutdown")));

        let back = last(&b.pc).unwrap();
        assert!(back.back && back.rows.len() == 4);
        let (code, said) = b.run(back);
        assert_eq!(code, ended::DONE, "{said}");
        assert_eq!(options(&b.shelf()), ["", "-novid", "-f", ""]);
        assert!(last(&b.pc).is_none());
    }

    #[test]
    fn gamescope_before_games_and_away_again() {
        let (b, none) = (bench(), Scope::default());
        let shelf = b.shelf();
        let words: Vec<String> = ["-W", "2560", "-H", "1440", "-f", "--hdr-enabled"].map(String::from).into();
        let plan = Plan::gamescope(&shelf, &all(&shelf), Some(&words), &none).unwrap();
        assert!(plan.list().contains("Hats\n    now: -novid\n    then: gamescope -W 2560 -H 1440 -f --hdr-enabled -- %command% -novid\n"));
        assert!(plan.question(&b.pc).contains("display settings of the desktop"));
        // what does nothing in this session is said
        let old = Scope { wayland: Some(false), ..none.clone() };
        let asked = Plan::gamescope(&shelf, &all(&shelf), Some(&words), &old).unwrap().question(&b.pc);
        assert!(asked.contains("does nothing for: “HDR”. That needs a session with Wayland") && !asked.contains("display settings"), "{asked}");
        let new = Scope { wayland: Some(true), ..none.clone() };
        let asked = Plan::gamescope(&shelf, &all(&shelf), Some(&["-g".into()]), &new).unwrap().question(&b.pc);
        assert!(asked.contains("With Wayland, gamescope does nothing for: “The game gets all keys, also Super”"), "{asked}");
        let (code, said) = b.run(plan);
        assert_eq!(code, ended::DONE, "{said}");
        let options = |shelf: &Shelf| shelf.games.iter().map(|g| g.options.clone()).collect::<Vec<_>>();
        let with = "gamescope -W 2560 -H 1440 -f --hdr-enabled -- %command%";
        assert_eq!(options(&b.shelf()), [with.into(), format!("{with} -novid"), format!("{with} -f"), with.into()]);
        assert!(Plan::gamescope(&b.shelf(), &all(&b.shelf()), Some(&words), &none).unwrap_err().contains("have that already"));

        let (code, said) = b.run(Plan::gamescope(&b.shelf(), &all(&b.shelf()), None, &none).unwrap());
        assert_eq!(code, ended::DONE, "{said}");
        assert_eq!(options(&b.shelf()), ["", "-novid", "-f", ""]);
        assert!(Plan::gamescope(&b.shelf(), &all(&b.shelf()), None, &none).unwrap_err().contains("None of the ticked games"));
        // a command line of its own stays as it is
        let mut odd = b.shelf();
        odd.games[0].options = "cd /x && gamescope %command%".into();
        let plan = Plan::gamescope(&odd, &all(&odd), Some(&words), &none).unwrap();
        assert_eq!((plan.rows.len(), &*plan.left[0].0), (3, "Arena"));
        assert!(Plan::gamescope(&odd, &all(&odd)[..1], None, &none).unwrap_err().contains("only be replaced"));
        odd.games[0].options = "x".repeat(LONG - 5);
        assert!(Plan::gamescope(&odd, &all(&odd)[..1], Some(&words), &none).unwrap_err().contains("too long"));
    }

    #[test]
    fn replaced_or_cleared() {
        let b = bench();
        let shelf = b.shelf();
        let hats = [&shelf.games[1]];
        assert_eq!(Plan::options(&shelf, &hats, How::Replace, "-high").unwrap().rows[0].new, "-high");
        assert_eq!(Plan::options(&shelf, &hats, How::Clear, "ignored").unwrap().rows[0].new, "");
        assert!(Plan::options(&shelf, &hats, How::Replace, " ").unwrap_err().contains("Type the launch options"));
        assert!(Plan::options(&shelf, &hats, How::Replace, "-novid").unwrap_err().contains("nothing to change"));
        assert!(Plan::options(&shelf, &hats, How::Add, "%command% %command%").is_err());
        // one with a command line of its own stays, and says why
        let mut odd = shelf.clone();
        odd.games[1].options = "cd /x && %command%".into();
        let plan = Plan::options(&odd, &all(&odd), How::Add, "-high").unwrap();
        assert_eq!((plan.rows.len(), plan.left.len(), &plan.left[0].0[..]), (3, 1, "Hats"));
        assert!(plan.question(&b.pc).contains("These stay as they are:\n    Hats: it has a command line"));
        assert!(Plan::options(&odd, &[&odd.games[1]], How::Add, "-high").unwrap_err().contains("Nothing would change. Hats:"));
    }

    #[test]
    fn versions_for_linux_and_games_that_nobody_knows() {
        let mut shelf = bench().shelf();
        let none =
            library::Tool { id: "Steam-Play-None".into(), name: "Steam-Play-None".into(), there: true, native: true, ..shelf.tools[0].clone() };
        shelf.tools.push(none);
        let hats = |shelf: &Shelf, id: &str| Plan::tool(shelf, &[&shelf.games[1]], id).unwrap().notes.join("\n");
        // it ran with its version for Linux up to now
        shelf.games[1].tool = "Steam-Play-None".into();
        assert!(hats(&shelf, "GE-Proton9-20").contains("version for Linux of: Hats."));
        shelf.games[1].tool = "proton_10".into();
        assert_eq!(hats(&shelf, "Steam-Play-None"), "");
        shelf.games[1].native = None;
        assert!(hats(&shelf, "Steam-Play-None").contains("Whether there is one isn't known here of: Hats."));
        assert_eq!(hats(&shelf, "GE-Proton9-20"), ""); // it was so already
        shelf.games[1].tool = String::new();
        assert!(hats(&shelf, "GE-Proton9-20").contains("Whether there is a version for Linux isn't known here of: Hats."));
        shelf.games[1].native = Some(false);
        assert!(hats(&shelf, "Steam-Play-None").contains("there is none of: Hats."));
        // somebody has deleted it since the list was made
        shelf.tools.retain(|tool| tool.id != "GE-Proton9-20");
        assert!(Plan::tool(&shelf, &all(&shelf), "GE-Proton9-20").unwrap_err().contains("isn't here any more"));
    }

    #[test]
    fn another_version_of_proton() {
        let b = bench();
        let shelf = b.shelf();
        let plan = Plan::tool(&shelf, &all(&shelf), "GE-Proton9-20").unwrap();
        assert_eq!(plan.rows.iter().map(|r| &r.name[..]).collect::<Vec<_>>(), ["Arena", "Hats", "My Emulator"]);
        assert!(plan.notes[0].contains("version for Linux of: Hats."), "{:?}", plan.notes);
        assert_eq!(b.run(plan).0, ended::DONE);
        assert!(b.shelf().games.iter().all(|g| g.tool == "GE-Proton9-20"));
        // the default for everything else, and what has nothing to do with it, stay
        assert!(b.read(CONFIG).contains("\"SentryFile\"\t\t\"keep\"") && b.read(CONFIG).contains("\"75\""));
        // the data of Neon Town was used with 10 already
        let mut newer = b.shelf();
        newer.games[3].tool = String::new();
        let plan = Plan::tool(&newer, &[&newer.games[3]], "GE-Proton9-20").unwrap();
        assert!(plan.notes[0].contains("used with a newer version of Proton already") && plan.notes[0].contains("Neon Town"));
        assert!(Plan::tool(&newer, &[&newer.games[0]], "proton_10").unwrap().notes[0].contains("Proton 10.0-3 isn't on this PC yet"));
        // and Steam decides again
        let shelf = b.shelf();
        let (code, said) = b.run(Plan::tool(&shelf, &all(&shelf), "").unwrap());
        assert_eq!(code, ended::DONE, "{said}");
        assert!(b.shelf().games.iter().all(|g| g.tool.is_empty()));
        assert!(!b.read(CONFIG).contains("1091500"));
        // back twice: first the second change, then the first one
        assert_eq!(b.run(last(&b.pc).unwrap()).0, ended::DONE);
        assert!(b.shelf().games.iter().all(|g| g.tool == "GE-Proton9-20"));
        assert_eq!(b.run(last(&b.pc).unwrap()).0, ended::DONE);
        assert_eq!(b.shelf().games.iter().map(|g| &g.tool[..]).collect::<Vec<_>>(), ["", "", "", "GE-Proton9-20"]);
    }

    /// Steam's own line comes back as it was, with all that is in it.
    #[test]
    fn what_steam_chose_comes_back() {
        let b = bench();
        let own = b
            .read(CONFIG)
            .replace("\"config\"\t\t\"\"\n\t\t\t\t\t\t\"priority\"\t\t\"85\"", "\"config\"\t\t\"fsync\"\n\t\t\t\t\t\t\"priority\"\t\t\"85\"");
        b.pc.put(&format!("{HOME}/{CONFIG}"), own.as_bytes());
        assert!(own.contains("fsync"));
        let shelf = b.shelf();
        assert_eq!(b.run(Plan::tool(&shelf, &[&shelf.games[1]], "GE-Proton9-20").unwrap()).0, ended::DONE);
        assert!(b.read(CONFIG).contains("fsync") && !b.read(CONFIG).contains("\"85\""));
        assert_eq!(b.run(last(&b.pc).unwrap()).0, ended::DONE);
        assert_eq!(b.read(CONFIG), own);
    }

    /// Such as when the disk is full, or somebody has locked the file.
    #[test]
    fn an_undo_that_didnt_work_can_be_tried_again() {
        let b = bench();
        let shelf = b.shelf();
        assert_eq!(b.run(Plan::options(&shelf, &all(&shelf), How::Add, "-high").unwrap()).0, ended::DONE);
        let good = b.read(LOCAL);
        b.pc.put(&format!("{HOME}/{LOCAL}"), b"\"cut");
        let (code, said) = b.run(last(&b.pc).unwrap());
        assert_eq!(code, ended::FAILED, "{said}");
        // the file of the added program worked, so only the three others are left
        let left = last(&b.pc).unwrap();
        assert_eq!(left.rows.iter().map(|row| &row.name[..]).collect::<Vec<_>>(), ["Arena", "Hats", "Neon Town"]);
        b.pc.put(&format!("{HOME}/{LOCAL}"), good.as_bytes());
        assert_eq!(b.run(left).0, ended::DONE);
        assert_eq!(b.shelf().games.iter().map(|g| &g.options[..]).collect::<Vec<_>>(), ["", "-novid", "-f", ""]);
        assert!(last(&b.pc).is_none());
    }

    /// Each says which one it is about, and one whose Steam is gone isn't in the way of the others.
    #[test]
    fn several_accounts_and_several_steams() {
        const OTHER: &str = "/home/alex/.var/app/com.valvesoftware.Steam/.local/share/Steam";
        let b = bench();
        let shelf = b.shelf();
        let plan = Plan::options(&shelf, &[&shelf.games[1]], How::Add, "-high").unwrap();
        assert!(plan.question(&b.pc).starts_with("For the account Ann:\nHats\n"), "{}", plan.question(&b.pc));
        assert_eq!(b.run(plan).0, ended::DONE);
        // the version of Proton is the same for all accounts
        let plan = Plan::tool(&shelf, &[&shelf.games[1]], "GE-Proton9-20").unwrap();
        assert!(plan.question(&b.pc).starts_with("Hats\n"), "{}", plan.question(&b.pc));
        // the Flatpak is there, too. It has the games of its own folder, which it calls by the name of the other one
        for file in ["steamapps/libraryfolders.vdf", "steamapps/appmanifest_440.acf", CONFIG, LOCAL] {
            b.pc.put(&format!("{OTHER}/{file}"), b.read(file));
        }
        let other = look(&b.pc, Some(&b.pc.path(OTHER)), None).unwrap();
        assert_eq!(other.games.iter().map(|g| &g.name[..]).collect::<Vec<_>>(), ["Arena", "Hats", "Neon Town"]);
        assert!(other.games[1].icon.contains("440"));
        let plan = Plan::options(&other, &[&other.games[1]], How::Clear, "").unwrap();
        assert!(plan.question(&b.pc).starts_with("In Steam (Flatpak):\nHats\n"), "{}", plan.question(&b.pc));
        assert_eq!(b.run(plan).0, ended::DONE);
        let back = last(&b.pc).unwrap();
        assert!(back.question(&b.pc).starts_with("In Steam (Flatpak):\n") && back.place == other.place);
        // when that one is gone, the change before it can be taken back
        fs::remove_dir_all(b.pc.path("/home/alex/.var")).unwrap();
        let back = last(&b.pc).unwrap();
        assert_eq!((back.place.clone(), back.rows[0].old.as_str()), (shelf.place.clone(), "-novid -high"));
        assert_eq!(b.run(back).0, ended::DONE);
        assert_eq!(b.shelf().games[1].options, "-novid");
        assert!(last(&b.pc).is_none());
    }

    /// Nothing is left to take back in a file that is gone. In one that can't be read, there is.
    #[test]
    fn an_undo_without_one_of_the_files() {
        let b = bench();
        let shelf = b.shelf();
        assert_eq!(b.run(Plan::options(&shelf, &all(&shelf), How::Add, "-high").unwrap()).0, ended::DONE);
        fs::remove_file(b.pc.path(format!("{HOME}/userdata/1000/config/shortcuts.vdf"))).unwrap();
        let (code, said) = b.run(last(&b.pc).unwrap());
        assert!(code == ended::PARTLY && said.contains("shortcuts.vdf isn't there any more"), "{said}");
        assert!(last(&b.pc).is_none());
    }

    #[test]
    fn a_runtime_for_linux_counts_as_the_version_for_linux() {
        let b = bench();
        let mut shelf = b.shelf();
        shelf.games[1].tool = "steamlinuxruntime_sniper".into();
        let plan = Plan::tool(&shelf, &[&shelf.games[1]], "GE-Proton9-20").unwrap();
        assert!(plan.notes[0].contains("version for Linux of: Hats."), "{:?}", plan.notes);
    }

    #[test]
    fn steam_that_is_opened_after_the_question_stays_open() {
        let b = bench();
        let (before, shelf) = (b.read(LOCAL), b.shelf());
        let fix = Plan::options(&shelf, &[&shelf.games[1]], How::Clear, "").unwrap().fix(&b.pc);
        b.opens_steam();
        let mut said = vec![];
        assert_eq!((fix.job.unwrap())(&b.pc, &mut said).code, ended::HELD);
        assert!(said[0].contains("Steam was opened meanwhile, so nothing was changed"), "{said:?}");
        assert!(b.ran.lock().unwrap().iter().all(|line| !line.contains("shutdown")) && b.read(LOCAL) == before);
    }

    #[test]
    fn launch_options_are_shown_as_they_are() {
        assert_eq!(exact("A=\"x  y\"  %command%\u{202e}"), "A=\"x  y\"  %command%");
        assert_eq!(exact(&"a".repeat(LONG)), "a".repeat(LONG));
        assert!(exact(&"a".repeat(LONG + 1)).ends_with("a…"));
    }

    #[test]
    fn steam_is_closed_first() {
        let b = bench();
        b.opens_steam();
        let started = b.pc.path("/started");
        let script = b.pc.put("/bin/steam", format!("#!/bin/sh\necho \"$*|$LC_ALL\" >'{}'\n", started.display()));
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let pc = b.pc.clone().with_env("PATH", script.parent().unwrap()).with_env("LC_ALL", "de_DE.UTF-8");
        let b = Bench { pc, ..b };
        let shelf = b.shelf();
        let plan = Plan::options(&shelf, &[&shelf.games[1]], How::Clear, "").unwrap();
        assert!(plan.question(&b.pc).contains("Steam is open. It is closed first"));
        let (code, said) = b.run(plan);
        assert_eq!(code, ended::DONE, "{said}");
        assert_eq!(b.ran.lock().unwrap().iter().filter(|line| line.contains("-shutdown")).count(), 1);
        assert!(said.starts_with("Closing Steam\n") && said.ends_with("Opening Steam again\n"), "{said}");
        for _ in 0..100 {
            if started.metadata().is_ok_and(|about| about.len() > 0) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_eq!(fs::read_to_string(started).unwrap(), "|de_DE.UTF-8\n");
    }

    #[test]
    fn when_nothing_may_be_changed() {
        let b = bench();
        let before = b.read(LOCAL);
        let shelf = b.shelf();
        let plan = Plan::options(&shelf, &[&shelf.games[1]], How::Clear, "").unwrap();
        // a game runs
        process(&b.pc, 70, "reaper", &["reaper", "SteamLaunch", "AppId=1091500"], "");
        let (code, said) = b.run(plan.clone());
        assert_eq!(code, ended::HELD);
        assert!(said.contains("This game is running: Neon Town."), "{said}");
        fs::remove_dir_all(b.pc.path("/proc/70")).unwrap();
        // Steam doesn't close
        process(&b.pc, 61, "steam", &["steam"], "");
        let (code, said) = b.run(plan.clone());
        assert_eq!(code, ended::HELD);
        assert!(said.contains("Steam is still open."), "{said}");
        fs::remove_dir_all(b.pc.path("/proc/61")).unwrap();
        assert_eq!(b.read(LOCAL), before);
        // it was changed after the question
        b.pc.put(&format!("{HOME}/{LOCAL}"), before.replace("-novid", "-other").as_bytes());
        let (code, said) = b.run(plan.clone());
        assert_eq!(code, ended::PARTLY);
        assert!(said.contains("Hats: this was changed in Steam meanwhile"), "{said}");
        assert!(b.read(LOCAL).contains("-other") && last(&b.pc).is_none());
        // the file is damaged
        b.pc.put(&format!("{HOME}/{LOCAL}"), b"\"cut");
        let (code, said) = b.run(plan);
        assert_eq!(code, ended::FAILED);
        assert!(said.contains("can't be read, so it stays as it is"), "{said}");
        assert_eq!(b.read(LOCAL), "\"cut");
    }

    #[test]
    fn what_the_files_keep() {
        let b = bench();
        let file = b.pc.path(format!("{HOME}/{LOCAL}"));
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        let shelf = b.shelf();
        for n in 0..KEPT + 3 {
            let shelf = look(&b.pc, None, Some(ANN)).unwrap();
            assert_eq!(b.run(Plan::options(&shelf, &[&shelf.games[1]], How::Replace, &format!("-n {n}")).unwrap()).0, ended::DONE);
        }
        assert_eq!(file.metadata().unwrap().mode() & 0o777, 0o640);
        assert_eq!(records(&b.pc).len(), KEPT);
        assert_eq!(record(&b.pc).metadata().unwrap().mode() & 0o777, 0o600);
        // a record that nobody understands is nothing to take back
        fs::write(record(&b.pc), "[{\"home\": 5}]").unwrap();
        assert!(last(&b.pc).is_none());
        // Steam moved away
        fs::write(record(&b.pc), "[{\"home\": \"/gone\", \"what\": \"options\", \"rows\": []}]").unwrap();
        assert!(last(&b.pc).is_none());
        assert_eq!(shelf.games.len(), 4);
    }
}
