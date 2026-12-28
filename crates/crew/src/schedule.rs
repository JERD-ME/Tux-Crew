// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Scheduled runs: what can be scheduled, when it is due, and the timer. The run itself is in `schedrun`, and what it leaves for the window and for
//! notifications in `schednote`.
//!
//! A schedule has two parts. This one runs as the user, started by a timer of the user's own systemd with `--scheduled`.
//! The admin steps can run in two ways, which the user chooses:
//!
//! - Each run asks for the password, in the system's own password window, and waits until it is entered. While it waits, everything else of the run
//!   goes on, nothing is locked, and the steps are written down, so that signing out or a restart doesn't lose them.
//! - Without asking. Then they belong to root and run from root's own copy of the admin helper (see `schedule` there). This part never starts them:
//!   it only reads root's plan and results.
//!
//! Either way both parts end up in one summary, notification and history.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::cleanup;
use crate::files::{keep_private, keep_whole};
use crate::history::read_json;
use crate::keep::{self, Unreadable};
use crate::menuentry::{menu_target, odd_place};
use crate::names::{self, GONE, ID, NAME, OTHER_ID};
use crate::notices::BUS;
use crate::pc::Pc;
use crate::profiles::{every_step, risk};
use crate::restore;
use crate::settings::Settings;
use crate::step::Fix;
use crate::system::{System, has_systemd};
use crate::text;
use crate::{copies, topgrade, tr};

/// What the timer starts the app with.
pub const OPTION: &str = "--scheduled";

/// The steps that need root. The admin helper has the same list, with the restore point that comes along by itself.
#[rustfmt::skip]
pub const ADMIN: [&str; 19] = [
    "tmp", "crash-files", "var-cache", "root-history", "root-files", "root-trash", "apt-lists", "snap-cache", "snap-old", "all-logs", "logs",
    "kernels", "unneeded", "upgrade", "firmware", "clean", "smart", "verify", "scrub",
];

// ---------- when ------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Often {
    Daily,
    Weekly,
    Monthly,
}

impl Often {
    pub const ALL: [Often; 3] = [Often::Daily, Often::Weekly, Often::Monthly];

    pub fn word(self) -> &'static str {
        match self {
            Often::Daily => "daily",
            Often::Weekly => "weekly",
            Often::Monthly => "monthly",
        }
    }

    pub fn of(word: &str) -> Option<Often> {
        Often::ALL.into_iter().find(|often| often.word() == word)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub hour: i32,
    pub minute: i32,
    /// 1 is Monday.
    pub weekday: i32,
    /// Up to 28, so that every month has it.
    pub monthday: i32,
    /// The ids of the steps.
    pub often: BTreeMap<String, Often>,
}

impl Default for Plan {
    fn default() -> Plan {
        Plan { hour: 12, minute: 0, weekday: 1, monthday: 1, often: BTreeMap::new() }
    }
}

/// "07:05" as hour and minute.
pub fn time_of(word: &str) -> Option<(i32, i32)> {
    let (hour, minute) = word.split_once(':')?;
    let part = |text: &str, most: i32| {
        let fits = text.len() == 2 && text.bytes().all(|b| b.is_ascii_digit());
        fits.then(|| text.parse().ok())?.filter(|n| *n <= most)
    };
    Some((part(hour, 23)?, part(minute, 59)?))
}

impl Plan {
    /// Nothing is made up for what makes no sense: then there is no plan.
    fn new(time: &str, weekday: i64, monthday: i64, often: BTreeMap<String, Often>) -> Option<Plan> {
        let (hour, minute) = time_of(time)?;
        let day = |n: i64, most| i32::try_from(n).ok().filter(|n| (1..=most).contains(n));
        Some(Plan { hour, minute, weekday: day(weekday, 7)?, monthday: day(monthday, 28)?, often })
    }

    pub fn time(&self) -> String {
        format!("{:02}:{:02}", self.hour, self.minute)
    }

    pub fn used(&self) -> Vec<Often> {
        Often::ALL.into_iter().filter(|often| self.often.values().any(|o| o == often)).collect()
    }

    /// The moment on this day, if it is one of the days.
    fn on_day(&self, often: Often, [year, month, day]: [i32; 3]) -> Option<f64> {
        let [year, month, day, _, _, _, weekday] = text::parts_of(text::moment(year, month, day, 12, 0, 0));
        let fits = match often {
            Often::Daily => true,
            Often::Weekly => (weekday + 6) % 7 + 1 == self.weekday,
            Often::Monthly => day == self.monthday,
        };
        fits.then(|| text::moment(year, month, day, self.hour, self.minute, 0))
    }

    /// When this should have run last.
    pub fn moment(&self, often: Often, now: f64) -> f64 {
        let [year, month, day, ..] = text::parts_of(now);
        (0..33).filter_map(|n| self.on_day(often, [year, month, day - n])).find(|at| *at <= now).unwrap_or(0.0)
    }

    fn next(&self, often: Often, now: f64) -> Option<f64> {
        let [year, month, day, ..] = text::parts_of(now);
        (0..33).filter_map(|n| self.on_day(often, [year, month, day + n])).find(|at| *at > now)
    }
}

/// None: nothing is on the schedule.
pub fn next_run(plan: &Plan, now: f64) -> Option<f64> {
    plan.used().into_iter().filter_map(|often| plan.next(often, now)).min_by(f64::total_cmp)
}

// ---------- what can be scheduled ---------------------------------------------------

/// The groups of the page, in their order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Group {
    Look,
    Upkeep,
    Care,
    Privacy(cleanup::Group),
}

impl Group {
    pub fn all() -> impl Iterator<Item = Group> {
        [Group::Look, Group::Upkeep, Group::Care].into_iter().chain(cleanup::Group::ALL.map(Group::Privacy))
    }

    /// Its title, and what it is about.
    pub fn words(self) -> (String, String) {
        match self {
            Group::Look => (tr!("Check and report"), tr!("These only look. You get a notification when something needs you.")),
            Group::Upkeep => (tr!("Updates and upkeep"), String::new()),
            Group::Care => (
                tr!("Needs care"),
                tr!("These change things that are hard to undo, with nobody watching. Each one has safety stops, but no stop is perfect."),
            ),
            Group::Privacy(group) => group.words(),
        }
    }

    /// May there be a button that ticks the whole group? What can do harm has to be ticked by hand, one by one.
    pub fn may_tick_all(self) -> bool {
        !matches!(self, Group::Care | Group::Privacy(cleanup::Group::Permanent))
    }
}

#[derive(Debug, Clone)]
pub struct Item {
    pub id: String,
    pub group: Group,
    pub title: String,
    pub note: String,
    pub root: bool,
    /// None: it only looks or reminds.
    pub fix: Option<Fix>,
    /// Said again when the schedule is saved. "" for most.
    pub risk: String,
}

impl Item {
    fn look(id: &str, title: String, note: String) -> Item {
        Item { id: id.into(), group: Group::Look, title, note, root: false, fix: None, risk: String::new() }
    }

    pub(crate) fn of(fix: Fix) -> Item {
        let risk = risk(&fix.id);
        let group = match cleanup::Group::of(&fix.group) {
            _ if risk.is_some() => Group::Care,
            _ if fix.id == "trash" => Group::Privacy(cleanup::Group::Permanent),
            Some(group) => Group::Privacy(group),
            None => Group::Upkeep,
        };
        let (id, title, note) = (fix.id.clone(), fix.title.clone(), fix.note.clone());
        Item { id, group, title, note, root: fix.root, risk: risk.unwrap_or_default(), fix: Some(fix) }
    }

    /// The browser or app it belongs to: these are shown together.
    pub fn app(&self) -> &str {
        self.fix.as_ref().map_or("", |fix| &fix.app)
    }

    pub fn deletes(&self) -> bool {
        self.id == "trash" || self.fix.as_ref().is_some_and(|fix| fix.deletes)
    }

    pub fn permanent(&self) -> bool {
        self.group == Group::Privacy(cleanup::Group::Permanent)
    }
}

/// What only looks or reminds.
pub(crate) fn looks(pc: &Pc) -> Vec<Item> {
    let mut found = vec![
        Item::look("check-up", tr!("Check-up"), tr!("The whole check-up, with \"What changed?\"")),
        Item::look("security", tr!("Security check"), String::new()),
        Item::look("crashes", tr!("Crash report"), tr!("Programs that crashed in the last 30 days")),
    ];
    if pc.have("smartctl") {
        found.push(Item { root: true, ..Item::look("smart", tr!("Disk health"), String::new()) });
    }
    found.push(Item::look("remind", tr!("Only remind me"), tr!("A notification that it's time for a check-up. Runs nothing")));
    found
}

/// Everything that makes sense on this PC. planned: what is on the schedule already, so that it can be turned off.
pub fn items(pc: &Pc, system: &System, planned: &BTreeSet<String>) -> Result<Vec<Item>, Unreadable> {
    // Topgrade's list of commands is for somebody who reads it
    let steps = every_step(pc, system, planned)?.into_iter().filter(|fix| fix.id != topgrade::ID).map(|fix| {
        let risk = if fix.id == copies::STEP { copies::risk(pc) } else { None };
        let item = Item::of(fix);
        match risk {
            Some(risk) => Item { risk, group: Group::Care, ..item },
            None => item,
        }
    });
    Ok(looks(pc).into_iter().chain(steps).collect())
}

// ---------- the user's plan, and root's -------------------------------------------------

pub(crate) fn mine(pc: &Pc) -> PathBuf {
    names::config(pc).join("schedule.json")
}

/// The file that the button "Run now" makes.
pub(crate) fn now_file(pc: &Pc) -> PathBuf {
    names::data(pc).join("run-now")
}

pub(crate) fn json_of(path: &Path) -> Value {
    fs::read(path).ok().and_then(|bytes| read_json(&bytes)).unwrap_or_default()
}

/// Readable only by the user: which browsers somebody has is nobody else's business.
pub(crate) fn write_json(path: &Path, data: &Value) -> io::Result<()> {
    #[cfg(test)]
    if tests::is_full(path) {
        return Err(io::Error::from_raw_os_error(libc::ENOSPC));
    }
    keep_private(path, format!("{data:#}"))
}

pub(crate) fn delete(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The user's own part. It is empty when there is none, or when the file makes no sense.
pub fn my_plan(pc: &Pc) -> Plan {
    let data = json_of(&mine(pc));
    let read = || {
        let number = |name: &str| data.get(name).map_or(Some(1), Value::as_i64);
        let often = |(id, often): (&String, &Value)| Some((id.clone(), Often::of(often.as_str()?)?));
        let all = data.get("often").map_or(Some(BTreeMap::new()), |all| all.as_object()?.iter().map(often).collect())?;
        let all = all.into_iter().filter(|(id, _): &(String, Often)| !GONE.contains(&id.as_str())).collect();
        Plan::new(data.get("time").map_or(Some("12:00"), Value::as_str)?, number("weekday")?, number("monthday")?, all)
    };
    read().unwrap_or_default()
}

/// Under which name root's part of the schedule runs. The other one counts until the helper has carried it over.
fn root_id(pc: &Pc) -> &'static str {
    let there = |id: &str| pc.path(format!("/var/lib/{id}/{}", pc.uid)).is_dir();
    if !there(ID) && there(OTHER_ID) { OTHER_ID } else { ID }
}

/// Root's part of the schedule. Only root can change what is in it.
pub fn root_folder(pc: &Pc) -> PathBuf {
    pc.path(format!("/var/lib/{}/{}", root_id(pc), pc.uid))
}

pub(crate) fn root_unit(pc: &Pc) -> String {
    format!("{}-{}.service", root_id(pc), pc.uid)
}

/// What root really does, from root's own plan. The user's file can't say anything about it.
pub fn root_plan(pc: &Pc) -> Plan {
    let text = fs::read_to_string(root_folder(pc).join("plan")).unwrap_or_default();
    let (mut time, mut weekday, mut monthday, mut often) = ("", 0, 0, BTreeMap::new());
    for line in text.lines() {
        match line.split_whitespace().collect::<Vec<_>>()[..] {
            ["time", value] => time = value,
            ["weekday", value] => weekday = value.parse().unwrap_or(0),
            ["monthday", value] => monthday = value.parse().unwrap_or(0),
            ["step", step, word] => {
                if let Some(word) = Often::of(word) {
                    often.insert(step.to_string(), word);
                }
            }
            _ => {}
        }
    }
    Plan::new(time, weekday, monthday, often).unwrap_or_default()
}

/// Do root's steps follow the never-touch list of now? Root leaves a fingerprint of its own copy where only this user can read it.
fn same_keep(pc: &Pc) -> bool {
    let now: String = Sha256::digest(keep::for_admin(pc)).iter().map(|byte| format!("{byte:02x}")).collect();
    fs::read_to_string(root_folder(pc).join("keep-mark")).is_ok_and(|mark| mark.trim() == now)
}

/// Do the admin steps still follow the never-touch list as it was when the schedule was saved?
pub fn old_keep(pc: &Pc) -> bool {
    !root_plan(pc).often.is_empty() && !same_keep(pc)
}

pub fn whole_plan(pc: &Pc) -> Plan {
    let (my, root) = (my_plan(pc), root_plan(pc));
    let mut often = my.often.clone();
    often.extend(root.often.clone());
    often.remove(restore::ID); // it isn't chosen: it comes along with what changes the system
    let times = if mine(pc).exists() || root.often.is_empty() { my } else { root };
    Plan { often, ..times }
}

/// Is there an admin part under the other name? The helper's action "move-in" carries it over, with what it has done so far.
pub fn waits_to_move(pc: &Pc) -> bool {
    let units = ["service", "timer"].map(|kind| format!("/etc/systemd/system/{OTHER_ID}-{}.{kind}", pc.uid));
    units.iter().chain([&format!("/var/lib/{OTHER_ID}/{}", pc.uid)]).any(|path| pc.path(path).symlink_metadata().is_ok())
}

/// The action that takes root's part away, if there is one.
pub fn removal(pc: &Pc) -> Option<String> {
    (root_folder(pc).exists() || waits_to_move(pc)).then(|| "schedule-remove".into())
}

/// The action that asks the admin helper for the admin steps of this plan. None: root's part is right already, so nobody needs to enter a password.
/// root_items: the steps that run without asking.
pub fn request(pc: &Pc, plan: &Plan, root_items: &BTreeSet<String>, system: &System, settings: &Settings) -> Option<String> {
    let mut wanted = plan.often.clone();
    wanted.retain(|id, _| root_items.contains(id));
    let changing = wanted.iter().filter(|(id, _)| restore::CHANGING.contains(&id.as_str())).map(|(_, often)| *often).min();
    if let Some(often) = changing.filter(|_| restore::wanted(pc, system, settings, wanted.keys())) {
        wanted.insert(restore::ID.into(), often);
    }
    if wanted.is_empty() {
        return removal(pc);
    }
    if root_plan(pc) == (Plan { often: wanted.clone(), ..plan.clone() }) && same_keep(pc) && !waits_to_move(pc) {
        return None;
    }
    let steps: String = wanted.iter().map(|(id, often)| format!(" {id}={}", often.word())).collect();
    Some(format!("schedule-set {} {} {}{steps}", plan.time(), plan.weekday, plan.monthday))
}

/// Was this schedule saved before there were restore points, or while they were turned off?
pub fn without_points(pc: &Pc, system: &System, settings: &Settings) -> bool {
    let often = root_plan(pc).often;
    !often.contains_key(restore::ID) && restore::wanted(pc, system, settings, often.keys())
}

// ---------- what a run remembers for the next one ------------------------------------------

/// So far ahead a time comes from a clock that was wrong.
pub(crate) const TWO_DAYS: f64 = 2.0 * 86400.0;

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct State {
    /// When each kind of step has run last.
    pub last: [Option<f64>; 3],
    /// The newest result of root's that was told.
    pub seen: i64,
    /// Admin steps that still wait for the password.
    pub pending: BTreeSet<String>,
    /// No notification could tell the newest result.
    pub untold: bool,
}

impl State {
    fn file(pc: &Pc) -> PathBuf {
        names::data(pc).join("schedule-state.json")
    }

    pub fn read(pc: &Pc) -> State {
        let data = json_of(&State::file(pc));
        State {
            last: Often::ALL.map(|often| data["last"][often.word()].as_f64()),
            seen: data["seen"].as_i64().unwrap_or(0),
            pending: data["pending"].as_array().into_iter().flatten().filter_map(|id| id.as_str().map(String::from)).collect(),
            untold: data["untold"].as_bool().unwrap_or(false),
        }
    }

    pub fn write(&self, pc: &Pc) -> io::Result<()> {
        let last: Map<String, Value> = Often::ALL.iter().zip(self.last).map(|(often, at)| (often.word().into(), json!(at))).collect();
        let mut data = json!({"last": last, "seen": self.seen, "pending": self.pending});
        if self.untold {
            data["untold"] = json!(true);
        }
        write_json(&State::file(pc), &data)
    }

    /// Admin steps of an earlier run that never got the password. Only what is still on the schedule.
    pub fn waiting(&self, pc: &Pc) -> BTreeSet<String> {
        let mine = my_plan(pc).often;
        self.pending.iter().filter(|id| ADMIN.contains(&id.as_str()) && mine.contains_key(*id)).cloned().collect()
    }
}

/// Root's result files: when each was made, and the file. The oldest first, and without those from a time when the clock was ahead: next to them every
/// real one would look old.
pub(crate) fn results(pc: &Pc) -> Vec<(i64, PathBuf)> {
    let number = |path: &PathBuf| path.file_name()?.to_str().filter(|n| n.bytes().all(|b| b.is_ascii_digit()))?.parse::<i64>().ok();
    let files = crate::pc::in_folder(&root_folder(pc).join("results"));
    let mut found: Vec<_> = files.into_iter().filter_map(|path| Some((number(&path)?, path))).collect();
    found.retain(|(at, _)| (*at as f64) < pc.now() + TWO_DAYS);
    found.sort();
    found
}

// ---------- the timer ---------------------------------------------------------------------

const UNIT: &str = "tux-crew-schedule";
/// The same under the other name. `save` and `look_after` replace it.
const OTHER_UNIT: &str = "linux-janitor-schedule";

/// Why this PC can't have a schedule.
pub fn why_not(pc: &Pc) -> Option<String> {
    if !has_systemd(pc) {
        Some(tr!("Scheduled runs need systemd, which this system doesn't use."))
    } else if menu_target(pc).is_none() {
        Some(tr!("This needs the app to run as the AppImage itself."))
    } else if odd_place(pc) {
        Some(tr!(
            "Scheduled runs can't start the app from where it is now: a folder's name has a line break or broken letters in it. Rename that folder first."
        ))
    } else {
        None
    }
}

/// For the shell, so that nothing in it means anything else.
fn for_shell(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// For a command line in a systemd unit.
fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', r"\\").replace('"', "\\\"").replace('%', "%%").replace('$', "$$"))
}

/// What systemd gets: the name and the text of the service and of the timer.
fn units(pc: &Pc, plan: &Plan) -> [(String, String); 2] {
    let command = format!("systemctl --user disable --now {UNIT}.timer");
    let script = format!(
        r#"say() {{ notify-send -a "{NAME}" {title} "$1" || busctl --user call -- {bus} Notify "susssasa{{sv}}i" "{NAME}" 0 "" {title} "$1" 0 0 -1; }}; if [ -x "$1" ]; then "$1" {OPTION} || say {broken}; else say {moved}; fi"#,
        title = for_shell(&tr!("Scheduled run")),
        bus = BUS.join(" "),
        broken = for_shell(&tr!("The scheduled run stopped with an error. Open Tux Crew to see if it still works.")),
        moved = for_shell(&tr!(
            "Tux Crew was moved or deleted, so its scheduled run didn't start. Open it once from its new place. To stop this message instead: {command}",
            command
        )),
    );
    let time = plan.time();
    let calendar = plan.used().into_iter().map(|often| match often {
        Often::Daily => format!("OnCalendar=*-*-* {time}:00\n"),
        Often::Weekly => {
            let day = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].into_iter().nth((plan.weekday - 1).max(0) as usize).unwrap_or("Mon");
            format!("OnCalendar={day} *-*-* {time}:00\n")
        }
        Often::Monthly => format!("OnCalendar=*-*-{} {time}:00\n", plan.monthday),
    });
    let calendar: String = calendar.collect();
    // also right after signing in: a run can still wait for the password
    let root = root_plan(pc).often;
    let asks = ADMIN.iter().any(|id| plan.often.contains_key(*id) && !root.contains_key(*id));
    let after = if asks { "OnStartupSec=1min\n" } else { "" };
    let note = format!("# Made by {NAME}. Turn the schedule off in the app to remove it.\n");
    let app = menu_target(pc).unwrap_or_default();
    [
        (
            format!("{UNIT}.service"),
            format!(
                "{note}[Unit]\nDescription={NAME}, scheduled run\nStartLimitIntervalSec=0\n\n[Service]\nType=oneshot\n\
                 ExecStart=/bin/sh -c {} sh {}\nNice=10\nTimeoutStartSec=infinity\n",
                quoted(&script),
                quoted(&app.to_string_lossy()),
            ),
        ),
        (
            format!("{UNIT}.timer"),
            format!(
                "{note}[Unit]\nDescription={NAME}, times of the scheduled run\n\n[Timer]\n{calendar}{after}Persistent=true\n\n\
                 [Install]\nWantedBy=timers.target\n"
            ),
        ),
    ]
}

/// Asks the user's own systemd.
pub(crate) fn systemctl(pc: &Pc, words: &[&str]) -> (i32, String) {
    pc.run_for(30.0, ["systemctl", "--user"].iter().chain(words))
}

/// The folder where the user's own systemd looks. It is somewhere else when XDG_CONFIG_HOME is set.
fn unit_dir(pc: &Pc) -> PathBuf {
    let (code, places) = systemctl(pc, &["show", "-p", "UnitPath", "--value"]);
    // the first one is for settings, later ones are for data
    let place = places.split_whitespace().map(Path::new).find(|place| place.ends_with("systemd/user") && place.starts_with(&pc.home));
    place.filter(|_| code == 0).map_or_else(|| pc.home.join(".config/systemd/user"), PathBuf::from)
}

fn write_units(pc: &Pc, plan: &Plan) -> io::Result<()> {
    let folder = unit_dir(pc);
    for (name, text) in units(pc, plan) {
        keep_whole(&folder.join(name), text)?;
    }
    systemctl(pc, &["daemon-reload"]);
    Ok(())
}

/// Says whether systemd accepted it.
fn install(pc: &Pc, plan: &Plan) -> io::Result<bool> {
    write_units(pc, plan)?;
    let timer = format!("{UNIT}.timer");
    // a restart makes a running timer read its new times
    Ok(["enable", "restart"].iter().all(|what| systemctl(pc, &[what, &timer]).0 == 0))
}

fn has_unit(folder: &Path, unit: &str) -> bool {
    ["timer", "service"].iter().any(|kind| folder.join(format!("{unit}.{kind}")).symlink_metadata().is_ok())
}

fn uninstall(pc: &Pc, unit: &str) -> io::Result<()> {
    let folder = unit_dir(pc);
    systemctl(pc, &["disable", "--now", &format!("{unit}.timer")]);
    for kind in ["timer", "service"] {
        delete(&folder.join(format!("{unit}.{kind}")))?;
    }
    // where systemd writes down when a timer went off last
    for data in [pc.home.join(".local/share"), pc.data_home()] {
        delete(&data.join(format!("systemd/timers/stamp-{unit}.timer")))?;
    }
    systemctl(pc, &["daemon-reload"]);
    Ok(())
}

/// Two timers would start two runs.
fn drop_other_timer(pc: &Pc) -> io::Result<()> {
    if has_unit(&unit_dir(pc), OTHER_UNIT) { uninstall(pc, OTHER_UNIT) } else { Ok(()) }
}

/// Saves the user's part and turns the timer on. The admin part must be in place already: the timer also has to tell what that did.
/// False: it is saved, but systemd didn't accept the timer.
pub fn save(pc: &Pc, plan: &Plan) -> io::Result<bool> {
    let root = root_plan(pc).often;
    let often: Map<String, Value> =
        plan.often.iter().filter(|(id, _)| !root.contains_key(*id)).map(|(id, often)| (id.clone(), json!(often.word()))).collect();
    write_json(&mine(pc), &json!({"time": plan.time(), "weekday": plan.weekday, "monthday": plan.monthday, "often": often}))?;
    let state = State {
        last: [Some(pc.now()); 3], // so that nothing starts right away because it "should have run" yesterday
        seen: results(pc).last().map_or(0, |(at, _)| *at),
        pending: State::read(pc).waiting(pc),
        untold: false,
    };
    state.write(pc)?;
    delete(&now_file(pc))?; // from a run that never started. The next one would do every step
    let mut whole = plan.clone();
    whole.often.extend(root);
    let accepted = install(pc, &whole)?;
    drop_other_timer(pc)?;
    Ok(accepted)
}

/// Takes the user's part away. A run that is at work ends after the step that it is doing.
pub fn turn_off(pc: &Pc) -> io::Result<()> {
    uninstall(pc, UNIT)?;
    drop_other_timer(pc)?;
    [mine(pc), State::file(pc), now_file(pc)].iter().try_for_each(|path| delete(path))
}

/// At every start of the app: keep the timer pointed at this file. One that somebody turned off in systemd stays off.
pub fn look_after(pc: &Pc) -> io::Result<()> {
    let plan = whole_plan(pc);
    let only_gone = |all: &serde_json::Map<String, Value>| !all.is_empty() && all.keys().all(|id| GONE.contains(&id.as_str()));
    if plan.often.is_empty() && json_of(&mine(pc)).get("often").and_then(Value::as_object).is_some_and(only_gone) {
        return turn_off(pc); // nothing is left to do, so no timer either
    }
    if plan.often.is_empty() || why_not(pc).is_some() {
        return Ok(());
    }
    let folder = unit_dir(pc);
    let other = has_unit(&folder, OTHER_UNIT);
    let same = units(pc, &plan).iter().all(|(name, text)| fs::read_to_string(folder.join(name)).is_ok_and(|there| there == *text));
    if !same {
        match timer_state(pc, if other { OTHER_UNIT } else { UNIT }).as_str() {
            "disabled" => write_units(pc, &plan)?,
            state if state.starts_with("masked") => return Ok(()), // then the file is a link that says "never"
            _ => drop(install(pc, &plan)?),
        }
    }
    if other { uninstall(pc, OTHER_UNIT) } else { Ok(()) }
}

fn timer_state(pc: &Pc, unit: &str) -> String {
    pc.run_for(10.0, ["systemctl", "--user", "is-enabled", &format!("{unit}.timer")]).1
}

/// Somebody can have turned it off outside of this app. When that can't be found out, it counts as on.
pub fn timer_on(pc: &Pc) -> bool {
    !["disabled", "masked", "masked-runtime", "not-found"].contains(&timer_state(pc, UNIT).as_str())
}

/// Is the user's own part of a scheduled run at work?
pub fn own_running(pc: &Pc) -> bool {
    pc.run_for(10.0, ["systemctl", "--user", "is-active", &format!("{UNIT}.service")]).1 == "activating"
}

/// Is a scheduled run at work?
pub fn running(pc: &Pc) -> bool {
    own_running(pc) || pc.run_for(10.0, ["systemctl", "is-active", &root_unit(pc)]).1 == "activating"
}

fn start(pc: &Pc) -> bool {
    systemctl(pc, &["start", "--no-block", &format!("{UNIT}.service")]).0 == 0
}

/// Runs everything of the user's part, also what isn't due. The admin steps that run without asking need the action "schedule-now" first.
pub fn start_now(pc: &Pc) -> bool {
    // while one is at work, it wouldn't start again, and the note would stay for the next one
    if own_running(pc) || keep_private(&now_file(pc), "").is_err() {
        return false;
    }
    let started = start(pc);
    if !started {
        let _ = delete(&now_file(pc)); // or the next run would do every step
    }
    started
}

/// At the start of the app: a run that still waits for the password goes on, if the timer hasn't started it yet.
pub fn resume(pc: &Pc) {
    if !State::read(pc).waiting(pc).is_empty() && crate::schednote::waiting(pc).is_none() && !running(pc) {
        start(pc);
    }
}

#[cfg(test)]
pub(crate) mod tests;
