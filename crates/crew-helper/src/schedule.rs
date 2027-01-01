// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Scheduled runs: the admin part of a schedule. The password is asked for once, when the schedule is saved. This helper then writes
//!   /var/lib/tux-crew/<user id>/  helper (a copy of this very program), plan, last, keep, results/
//!   /etc/systemd/system/tux-crew-<user id>.service and .timer
//! All of it belongs to root and only root can change it. Nothing in it comes from a file or program that the user can write to, and the plan can
//! only hold the words in `STEPS`. So no program of the user can make root do anything else.

use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, chown, symlink};
use std::path::Path;
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use crew_base::system::{Pm, has_systemd, online};
use crew_base::{ended, names, text};
use sha2::{Digest, Sha256};

use crate::guard::Never;
use crate::helper::{Helper, Step, WRONG};
use crate::out::Out;
use crate::own::{Own, reach};
use crate::pattern::is_number;
use crate::removals::{Kind, remove_alone};
use crate::run::How;
use crate::{actions, delete, firmware, goback, points};

/// Everything that can be scheduled, in the order in which it runs.
#[rustfmt::skip]
const STEPS: [&str; 20] = [
    "tmp", "crash-files", "var-cache", "root-history", "root-files", "root-trash", "apt-lists", "snap-cache", "snap-old", "all-logs", "logs",
    "restore-point", "kernels", "unneeded", "upgrade", "firmware", "clean", "smart", "verify", "scrub",
];
/// Not on battery.
const HEAVY: [&str; 7] = ["restore-point", "kernels", "unneeded", "upgrade", "firmware", "verify", "scrub"];
/// These need the package manager for themselves.
const PACKAGES: [&str; 8] = ["restore-point", "kernels", "unneeded", "upgrade", "clean", "verify", "var-cache", "apt-lists"];
/// A restore point is made only before one of these.
const CHANGING: [&str; 3] = ["kernels", "unneeded", "upgrade"];

const UNITS: &str = "/etc/systemd/system";
const DAY: i64 = 86400;
/// Before there was this program. The clock is wrong then.
const TOO_EARLY: i64 = 1_764_547_200;
/// Of each step, in the result.
const LONGEST: u64 = 3_000_000;
/// What a step may have printed at any time. It is in memory.
const FULL: u64 = 20 * LONGEST;
const RESULTS: usize = 10;

const NO_SYSTEMD: &str = "This system has no systemd timers.";
const RUNS: &str = "The scheduled admin steps are running already.";
const CANT_RUN: &str = "Admin steps can't be scheduled on this PC: programs can't be started from /var/lib, for example because /var is mounted with \
                        \"noexec\".";
/// One that is there under the other name.
const OTHER: &str = "The schedule under the name linux-janitor";

// ---------- the plan ----------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
enum Often {
    Daily,
    Weekly,
    Monthly,
}

impl Often {
    const ALL: [Often; 3] = [Often::Daily, Often::Weekly, Often::Monthly];

    fn word(self) -> &'static str {
        match self {
            Often::Daily => "daily",
            Often::Weekly => "weekly",
            Often::Monthly => "monthly",
        }
    }
    fn read(word: &str) -> Option<Often> {
        Often::ALL.into_iter().find(|often| often.word() == word)
    }
}

/// The word of the list itself, so that nothing from outside goes any further.
fn known_step(word: &str) -> Option<&'static str> {
    STEPS.into_iter().find(|step| *step == word)
}

#[derive(Debug, Clone, PartialEq)]
struct Plan {
    /// Whose it is. The numbers of deleted accounts are given to new ones, who never asked for a schedule. "": not known.
    user: String,
    hour: i32,
    minute: i32,
    /// 1 is Monday.
    weekday: i32,
    monthday: i32,
    steps: Vec<(&'static str, Often)>,
}

fn time_of(word: &str) -> Option<(i32, i32)> {
    let (hour, minute) = word.split_once(':')?;
    let part = |text: &str, most| Some(text).filter(|t| t.len() == 2 && is_number(t, 2))?.parse::<i32>().ok().filter(|n| *n <= most);
    Some((part(hour, 23)?, part(minute, 59)?))
}

fn day_of(word: &str, most: i32) -> Option<i32> {
    Some(word).filter(|w| is_number(w, 2) && !w.starts_with('0'))?.parse().ok().filter(|n| *n <= most)
}

impl Plan {
    /// Root's own file. A line that makes no sense is passed over, but without the time there is no plan.
    fn read(text: &str) -> Option<Plan> {
        let mut plan = Plan { user: String::new(), hour: 0, minute: 0, weekday: 0, monthday: 0, steps: vec![] };
        let mut time = None;
        for line in text.lines() {
            let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
            match word {
                "user" => plan.user = rest.trim().into(),
                "time" => time = time_of(rest).or(time),
                "weekday" => plan.weekday = day_of(rest, 7).unwrap_or(plan.weekday),
                "monthday" => plan.monthday = day_of(rest, 28).unwrap_or(plan.monthday),
                "step" => {
                    if let Some((step, often)) = rest.split_once(' ').and_then(|(step, often)| Some((known_step(step)?, Often::read(often)?))) {
                        plan.steps.retain(|(known, _)| *known != step);
                        plan.steps.push((step, often));
                    }
                }
                _ => {}
            }
        }
        (plan.hour, plan.minute) = time?;
        (plan.weekday > 0 && plan.monthday > 0).then_some(plan)
    }

    fn time(&self) -> String {
        format!("{:02}:{:02}", self.hour, self.minute)
    }

    fn text(&self) -> String {
        let Plan { user, weekday, monthday, .. } = self;
        let steps: String = self.steps.iter().map(|(step, often)| format!("step {step} {}\n", often.word())).collect();
        format!("user {user}\ntime {}\nweekday {weekday}\nmonthday {monthday}\nkeep yes\n{steps}", self.time())
    }

    fn often(&self, step: &str) -> Option<Often> {
        self.steps.iter().find(|(name, _)| *name == step).map(|(_, often)| *often)
    }

    /// The lines for the timer.
    fn calendar(&self) -> String {
        let mut seen = vec![];
        for (_, often) in &self.steps {
            if !seen.contains(often) {
                seen.push(*often);
            }
        }
        let day = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].get((self.weekday - 1).max(0) as usize).copied().unwrap_or("Mon");
        let line = |often| match often {
            Often::Daily => format!("OnCalendar=*-*-* {}:00\n", self.time()),
            Often::Weekly => format!("OnCalendar={day} *-*-* {}:00\n", self.time()),
            Often::Monthly => format!("OnCalendar=*-*-{} {}:00\n", self.monthday, self.time()),
        };
        seen.into_iter().map(line).collect()
    }

    /// When this should have run last, in seconds since 1970.
    fn moment(&self, often: Often, now: f64) -> i64 {
        let [year, month, day, ..] = text::parts_of(now);
        for back in 0..=32 {
            let [year, month, day, _, _, _, weekday] = text::parts_of(text::moment(year, month, day - back, 12, 0, 0));
            let fits = match often {
                Often::Daily => true,
                Often::Weekly => (weekday + 6) % 7 + 1 == self.weekday,
                Often::Monthly => day == self.monthday,
            };
            let at = text::moment(year, month, day, self.hour, self.minute, 0);
            if fits && at <= now {
                return at as i64;
            }
        }
        0
    }
}

/// When each kind of step has run last.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Last([i64; 3]);

impl Last {
    fn read(text: &str) -> Last {
        let mut last = Last::default();
        for (word, time) in text.lines().filter_map(|line| line.split_once(' ')) {
            if let Some(often) = Often::read(word).filter(|_| is_number(time, 12)) {
                last.0[often as usize] = time.parse().unwrap_or(0);
            }
        }
        last
    }
    fn text(&self) -> String {
        Often::ALL.iter().map(|often| format!("{} {}\n", often.word(), self.0[*often as usize])).collect()
    }
}

// ---------- where it is -------------------------------------------------------------

/// The schedule of a user, under the name of the app or the other one.
#[derive(Debug, Clone, Copy)]
struct Place {
    app: &'static str,
    uid: u32,
}

impl Place {
    fn new(uid: u32) -> Place {
        Place { app: names::ID, uid }
    }
    fn other(uid: u32) -> Place {
        Place { app: names::OTHER_ID, uid }
    }
    fn room(self) -> String {
        format!("/var/lib/{}", self.app)
    }
    fn folder(self) -> String {
        format!("{}/{}", self.room(), self.uid)
    }
    /// kind: "service" or "timer".
    fn unit(self, kind: &str) -> String {
        format!("{}-{}.{kind}", self.app, self.uid)
    }
    /// Fails if anybody but root could have changed something in it.
    fn open(self, h: &Helper) -> io::Result<Own> {
        Own::open(&h.pc, self.room())?.folder(&self.uid.to_string())
    }
    fn is_there(self, h: &Helper) -> bool {
        let units = ["service", "timer"].map(|kind| format!("{UNITS}/{}", self.unit(kind)));
        [self.folder()].iter().chain(&units).any(|path| h.pc.path(path).symlink_metadata().is_ok())
    }
}

/// What starts the scheduled run. systemd may not directly start a program that lies in /var/lib where SELinux is on, such as on Fedora. A shell may,
/// and this text is always the same but for the number.
fn service_text(place: Place) -> String {
    let (name, uid, folder) = (names::NAME, place.uid, place.folder());
    format!(
        "# Made by {name}. Turn the schedule off in the app to remove it.
[Unit]
Description={name}, scheduled admin steps for user {uid}
Wants=network-online.target
After=network-online.target
StartLimitIntervalSec=0

[Service]
Type=oneshot
ExecStart=/bin/sh -c 'exec {folder}/helper scheduled {uid}'
Nice=10
IOSchedulingPriority=7
# When the PC shuts down: a download ends at once, an installation may finish first.
KillMode=mixed
TimeoutStopSec=20min
"
    )
}

fn timer_text(place: Place, plan: &Plan) -> String {
    let (name, uid, calendar) = (names::NAME, place.uid, plan.calendar());
    format!(
        "# Made by {name}. Turn the schedule off in the app to remove it.
[Unit]
Description={name}, times of the scheduled admin steps for user {uid}

[Timer]
{calendar}Persistent=true
# What the PC was turned off for before it could begin. When nothing is due, the run ends at once.
OnBootSec=3min

[Install]
WantedBy=timers.target
"
    )
}

/// Why a schedule wasn't written.
enum Trouble {
    /// Programs can't be started from there. Nothing was changed.
    CantRun,
    Disk(io::Error),
}
impl From<io::Error> for Trouble {
    fn from(e: io::Error) -> Trouble {
        Trouble::Disk(e)
    }
}

/// Root's own copy of this program. It is there completely or not at all, and only if it can also be started from there.
fn copy_program(h: &Helper, room: &Own) -> Result<(), Trouble> {
    let part = room.part(0o755, None, &mut File::open(&h.program)?)?;
    if !h.ask(&[&room.path.join(&part).to_string_lossy(), "--can-run"]).worked() {
        room.remove(&part)?;
        return Err(Trouble::CantRun);
    }
    Ok(room.settle(&part, room, "helper")?)
}

/// Writes a whole schedule, but doesn't turn it on. keep: the never-touch list as it came. None: not known, and then the steps that delete do
/// nothing.
fn write(h: &Helper, place: Place, plan: &Plan, last: Last, keep: Option<&str>) -> Result<(), Trouble> {
    let above = Own::made(&h.pc, place.room())?;
    let room = above.made_folder(&place.uid.to_string())?;
    copy_program(h, &room)?;
    room.made_folder("results")?;
    if let Some(words) = keep {
        room.put("keep", 0o600, format!("{words}\n"))?; // names of folders are nobody else's business
        // the app compares this with the list of today. It is never read here
        let mark: String = Sha256::digest(words).iter().map(|byte| format!("{byte:02x}")).collect();
        let part = room.part(0o400, Some(place.uid), &mut format!("{mark}\n").as_bytes())?;
        room.settle(&part, &room, "keep-mark")?;
    } else {
        let _ = room.remove("keep");
        let _ = room.remove("keep-mark");
    }
    room.put("last", 0o644, last.text())?;
    room.put("plan", 0o644, plan.text())?;
    let units = Own::open(&h.pc, UNITS)?;
    units.put(&place.unit("service"), 0o644, service_text(place))?;
    units.put(&place.unit("timer"), 0o644, timer_text(place, plan))?;
    Ok(())
}

impl Helper {
    fn systemctl(&self, words: &[&str]) -> bool {
        self.ask(&[&["systemctl"], words].concat()).worked()
    }

    /// Is a scheduled run at work?
    fn schedule_runs(&self, place: Place) -> bool {
        let state = self.ask(&["systemctl", "is-active", &place.unit("service")]).word();
        ["active", "activating", "reloading", "deactivating"].contains(&&state[..])
    }

    fn schedule_is_on(&self, place: Place) -> bool {
        self.ask(&["systemctl", "is-enabled", &place.unit("timer")]).word().starts_with("enabled")
    }

    fn start_timer(&self, place: Place) -> bool {
        let timer = place.unit("timer");
        [&["daemon-reload"][..], &["enable", &timer], &["restart", &timer]].into_iter().all(|words| self.run(&[&["systemctl"], words].concat()))
    }
}

/// Takes a schedule away completely. False: something of it is left.
fn take_away(h: &Helper, place: Place) -> bool {
    let (timer, service) = (place.unit("timer"), place.unit("service"));
    if h.pc.path(format!("{UNITS}/{timer}")).symlink_metadata().is_ok() {
        h.systemctl(&["disable", "--now", &timer]);
    }
    for file in [
        format!("{UNITS}/{timer}"),
        format!("{UNITS}/{service}"),
        format!("{UNITS}/timers.target.wants/{timer}"),
        format!("/var/lib/systemd/timers/stamp-{timer}"),
    ] {
        let _ = std::fs::remove_file(h.pc.path(file)); // these folders are root's, and a link is only deleted itself
    }
    h.systemctl(&["daemon-reload"]);
    if h.pc.path(place.folder()).symlink_metadata().is_ok() {
        let _ = delete::own_folder(h, Path::new(&place.folder()));
        let _ = std::fs::remove_dir(h.pc.path(place.room())); // only when no other user has a schedule
    }
    !place.is_there(h)
}

fn left_over(place: Place) -> String {
    format!("Not everything could be removed. Look at {} and {UNITS}/{}.", place.folder(), place.unit("timer"))
}

// ---------- in another system ---------------------------------------------------------

/// Copies a file, a link or a folder with everything in it, with owner, rights and time.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let about = from.symlink_metadata()?;
    if about.is_symlink() {
        return symlink(fs::read_link(from)?, to);
    }
    if about.is_dir() {
        fs::create_dir(to)?;
        for one in fs::read_dir(from)? {
            let name = one?.file_name();
            copy(&from.join(&name), &to.join(&name))?;
        }
    } else if about.is_file() {
        let mut new = File::options().write(true).create_new(true).mode(0o600).open(to)?;
        io::copy(&mut File::open(from)?, &mut new)?;
        new.set_modified(about.modified()?)?; // of a stamp, the time is all that counts
    } else {
        return Ok(());
    }
    chown(to, Some(about.uid()), Some(about.gid()))?;
    fs::set_permissions(to, fs::Permissions::from_mode(about.mode() & 0o7777))
}

/// The other system gets the schedules as they are here now. Its own ones are from another day: they can have been turned off since, and would run by
/// themselves after its next start. top: its folder, which only root can write to. only: the account whose schedule it is about.
pub fn carry(h: &Helper, top: &Path, only: Option<u32>) -> io::Result<()> {
    for app in [names::ID, names::OTHER_ID] {
        let is_uid = |name: &str| is_number(name, 10) && only.is_none_or(|uid| name == uid.to_string());
        let is_unit = |name: &str| {
            let rest = name.strip_prefix(app).and_then(|rest| rest.strip_prefix('-')).and_then(|rest| rest.split_once('.'));
            rest.is_some_and(|(uid, kind)| is_uid(uid) && ["service", "timer"].contains(&kind))
        };
        let is_stamp = |name: &str| name.strip_prefix("stamp-").is_some_and(is_unit);
        let (wants, room) = (format!("{UNITS}/timers.target.wants"), format!("/var/lib/{app}"));
        let all: [(&str, &dyn Fn(&str) -> bool); 4] =
            [(&room, &is_uid), (UNITS, &is_unit), ("/var/lib/systemd/timers", &is_stamp), (&wants, &is_unit)];
        for (folder, ours) in all {
            let names = |folder: &Path| -> io::Result<Vec<String>> {
                match fs::read_dir(folder) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(vec![]),
                    all => Ok(all?.filter_map(|one| one.ok()?.file_name().into_string().ok()).filter(|name| ours(name)).collect()),
                }
            };
            let (here, there) = (h.pc.path(folder), top.join(&folder[1..]));
            match reach(top, Path::new(folder), true) {
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e), // a link could lead out of that system
            }
            for name in names(&there)? {
                let old = there.join(name);
                if old.symlink_metadata()?.is_dir() { fs::remove_dir_all(old)? } else { fs::remove_file(old)? }
            }
            let new = names(&here)?;
            if !new.is_empty() {
                fs::create_dir_all(&there)?;
            }
            new.iter().try_for_each(|name| copy(&here.join(name), &there.join(name)))?;
        }
    }
    Ok(())
}

// ---------- what the app asks for ---------------------------------------------------

/// The plan that the words of the app mean.
fn asked(h: &Helper, words: &[&str]) -> Result<Plan, i32> {
    let head = || {
        let [time, weekday, monthday, _, ..] = words else { return None };
        Some((time_of(time)?, day_of(weekday, 7)?, day_of(monthday, 28)?))
    };
    let Some(((hour, minute), weekday, monthday)) = head() else { return h.end(WRONG, "Refused: that isn't a schedule.") };
    let mut steps: Vec<(&'static str, Often)> = vec![];
    for word in &words[3..] {
        let (step, often) = word.split_once('=').unwrap_or((word, ""));
        match known_step(step).zip(Often::read(often)) {
            Some(one) if !steps.iter().any(|(known, _)| *known == one.0) => steps.push(one),
            _ => return cant_be_scheduled(h, step),
        }
    }
    Ok(Plan { user: String::new(), hour, minute, weekday, monthday, steps })
}

fn cant_be_scheduled<T>(h: &Helper, step: &str) -> Result<T, i32> {
    let step: String = step.chars().map(|c| if c.is_ascii_lowercase() || c == '-' { c } else { '?' }).collect();
    h.end(WRONG, format!("Refused: \"{step}\" can't be scheduled."))
}

/// schedule-set <HH:MM> <weekday 1-7> <day 1-28> <step=daily|weekly|monthly>...
pub fn set(h: &mut Helper, words: &[&str]) -> Step {
    let end = write_down(h, words);
    end.and(goback::schedule_comes_along(h))
}

fn write_down(h: &mut Helper, words: &[&str]) -> Step {
    let uid = h.known_user()?;
    let keep = h.known_list()?.words.clone();
    if !has_systemd(&h.pc) {
        return h.end(ended::MISSING, NO_SYSTEMD);
    }
    let mut plan = asked(h, words)?;
    plan.user = h.account_of(uid).map(|account| account.name).unwrap_or_default();
    let (place, before) = (Place::new(uid), Place::other(uid));
    if [place.room(), place.folder(), format!("{}/results", place.folder())].iter().any(|path| h.pc.path(path).is_symlink()) {
        return h.end(ended::FAILED, format!("Refused: {} is a link.", place.folder()));
    }
    let now = h.pc.now() as i64;
    match write(h, place, &plan, Last([now; 3]), Some(&keep)) {
        Ok(()) => {}
        Err(Trouble::CantRun) => {
            if !h.pc.path(place.folder()).join("plan").exists() {
                take_away(h, place);
            }
            h.say(CANT_RUN);
            return if before.is_there(h) { h.end(ended::MISSING, format!("{OTHER} goes on as it was.")) } else { Err(ended::MISSING) };
        }
        Err(Trouble::Disk(_)) => {
            take_away(h, place);
            take_away(h, before);
            return h.end(ended::FAILED, "The schedule couldn't be written, so no admin steps are scheduled now.");
        }
    }
    let _ = place.open(h).and_then(|room| room.remove(MOVING));
    let had_one = before.is_there(h);
    if had_one && !h.systemctl(&["disable", "--now", &before.unit("timer")]) && h.schedule_is_on(before) {
        take_away(h, place); // never both
        return h.end(ended::FAILED, format!("{OTHER} couldn't be turned off, so it goes on as it was."));
    }
    if !h.start_timer(place) {
        take_away(h, place);
        take_away(h, before);
        return h.end(ended::FAILED, "systemd didn't accept the schedule, so no admin steps are scheduled now.");
    }
    if had_one && !take_away(h, before) {
        h.say(left_over(before));
    }
    h.say("The admin steps are scheduled.");
    Ok(())
}

pub fn remove(h: &mut Helper, _: &[&str]) -> Step {
    let uid = h.known_user()?;
    // one under the other name is still there if moving it went wrong, and would go on
    for place in [Some(Place::new(uid)), Some(Place::other(uid)).filter(|before| before.is_there(h))].into_iter().flatten() {
        if !take_away(h, place) {
            return h.end(ended::FAILED, left_over(place));
        }
    }
    h.say("The scheduled admin steps are removed.");
    goback::schedule_comes_along(h)
}

/// The files for systemd as this helper writes them. They can be from another version, which didn't know all of what is in them.
fn refresh_units(h: &Helper, place: Place, room: &Own) -> io::Result<()> {
    let Some(plan) = room.read("plan").ok().and_then(|text| Plan::read(&text)) else { return Ok(()) };
    let units = Own::open(&h.pc, UNITS)?;
    let mut is_new = false;
    for (kind, text) in [("service", service_text(place)), ("timer", timer_text(place, &plan))] {
        let name = place.unit(kind);
        if units.has(&name) && units.read(&name).is_ok_and(|now| now != text) {
            units.put(&name, 0o644, text)?;
            is_new = true;
        }
    }
    if is_new {
        h.systemctl(&["daemon-reload"]); // without a restart of the timer: that could begin a run right now
    }
    Ok(())
}

/// After an update of the app: the copy becomes this helper, whose bytes root has just checked. The plan stays as it is.
pub fn refresh(h: &mut Helper, _: &[&str]) -> Step {
    let place = Place::new(h.known_user()?);
    let room = match place.open(h) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return h.end(ended::FAILED, format!("Refused: {} doesn't belong to root alone.", place.folder())),
        Ok(room) if !room.has("helper") => return Ok(()),
        Ok(room) => room,
    };
    match copy_program(h, &room).and_then(|()| Ok(refresh_units(h, place, &room)?)) {
        Ok(()) => Ok(()),
        Err(Trouble::CantRun) => h.end(ended::MISSING, CANT_RUN),
        Err(Trouble::Disk(e)) => h.end(ended::FAILED, format!("{}/helper: {}", place.folder(), text::reason(&e))),
    }
}

/// Starts all steps of the schedule, also those whose time hasn't come.
pub fn now(h: &mut Helper, _: &[&str]) -> Step {
    let place = Place::new(h.known_user()?);
    if goback::is_kept_one(h) {
        return h.end(ended::HELD, "Nothing was started: this system runs for this one time only, and the usual one has the schedule.");
    }
    let Some(room) = place.open(h).ok().filter(|room| room.is_file("plan")) else {
        return h.end(ended::FAILED, "No admin steps are scheduled.");
    };
    // or the note would stay, and turn the next run into one with every step
    if h.schedule_runs(place) {
        return h.end(ended::BUSY, RUNS);
    }
    if room.put("now", 0o644, "").is_err() || !h.run(&["systemctl", "start", "--no-block", &place.unit("service")]) {
        let _ = room.remove("now");
        return Err(ended::FAILED);
    }
    Ok(())
}

// ---------- under the other name ----------------------------------------------------

/// In the new place while a schedule is being moved, so that a power failure in between can't lose it: was the old one on?
const MOVING: &str = "moving";

struct Carried {
    plan: Plan,
    last: Last,
    keep: Option<String>,
}

/// None: it isn't a schedule that would ever have run.
fn read_other(room: &Own) -> Option<Carried> {
    let text = room.read("plan").ok()?;
    let plan = Plan::read(&text)?;
    let last = if room.has("last") { Last::read(&room.read("last").ok()?) } else { Last::default() };
    let keep = if text.lines().any(|line| line.starts_with("keep ")) {
        room.read("keep").ok().map(|words| words.trim_end_matches('\n').to_string()).filter(|words| Never::read(words).is_some())
    } else {
        Some("-".into()) // without a list, nothing is protected
    };
    Some(Carried { plan, last, keep })
}

/// Undoes what was moved, so that the other schedule goes on. Says so, or that it is off if that doesn't work. off: it must be turned on again.
fn go_back(h: &Helper, uid: u32, off: bool, code: i32, why: &str) -> Step {
    take_away(h, Place::new(uid));
    let works = !off || h.systemctl(&["enable", "--now", &Place::other(uid).unit("timer")]);
    let now =
        if works { "It goes on as it was." } else { "It couldn't be turned on again, so no admin steps are scheduled now. Save the schedule again." };
    h.end(code, format!("{OTHER} wasn't carried over. {why} {now}"))
}

/// move-in: carries over the schedule that this user has under the other name, with what it has done so far, and removes that one. Never are both
/// on, and if something goes wrong, the other one goes on, or it is said that it is off.
pub fn move_in(h: &mut Helper, _: &[&str]) -> Step {
    let uid = h.known_user()?;
    let (place, before) = (Place::new(uid), Place::other(uid));
    if !before.is_there(h) {
        return Ok(());
    }
    if !has_systemd(&h.pc) {
        return h.end(ended::MISSING, NO_SYSTEMD);
    }
    if h.schedule_runs(before) {
        return h.end(ended::BUSY, RUNS); // it would lose what it has done
    }
    let remove = |h: &Helper, end: Step, text: String| {
        let gone = take_away(h, before);
        h.say(text);
        if gone { end } else { h.end(ended::FAILED, left_over(before)) }
    };
    let there = place.open(h).ok();
    let moving = there.as_ref().and_then(|room| room.read(MOVING).ok());
    if moving.is_none() && there.is_some_and(|room| room.is_file("plan")) {
        return remove(h, Ok(()), format!("{OTHER} is removed, because there is a new one."));
    }
    let old = before.open(h).and_then(|room| read_other(&room).map(|carried| (room, carried)).ok_or(io::ErrorKind::InvalidData.into()));
    let Ok((old, Carried { mut plan, last, keep })) = old else {
        return remove(
            h,
            Err(ended::FAILED),
            format!("{OTHER} is damaged, so it can't be carried over, and no admin steps are scheduled now. Save it again."),
        );
    };
    if let Some(account) = h.account_of(uid) {
        if !plan.user.is_empty() && plan.user != account.name {
            return remove(h, Ok(()), not_theirs(uid, &plan.user, &account.name));
        }
        plan.user = account.name;
    }
    let interrupted = moving.as_deref() == Some("on\n");
    let was_on = interrupted || h.schedule_is_on(before);
    let why = |e: &io::Error| format!("Something couldn't be written: {}.", text::reason(e));

    let marked = Own::made(&h.pc, place.room()).and_then(|above| above.made_folder(&uid.to_string()));
    let marked = marked.and_then(|room| room.put(MOVING, 0o600, if was_on { "on\n" } else { "off\n" }));
    match marked.map_err(Trouble::Disk).and_then(|()| write(h, place, &plan, last, keep.as_deref())) {
        Ok(()) => {}
        Err(Trouble::CantRun) => return go_back(h, uid, interrupted, ended::MISSING, CANT_RUN),
        Err(Trouble::Disk(e)) => return go_back(h, uid, interrupted, ended::FAILED, &why(&e)),
    }
    if was_on && !h.systemctl(&["disable", "--now", &before.unit("timer")]) {
        return go_back(h, uid, was_on, ended::FAILED, "systemd didn't turn it off.");
    }
    if h.schedule_runs(before) {
        return go_back(h, uid, was_on, ended::BUSY, RUNS); // it began in this very moment
    }
    let rest = || -> io::Result<()> {
        let room = place.open(h)?;
        if old.has("last") {
            room.put("last", 0o644, Last::read(&old.read("last")?).text())?; // it can have run since it was read
        }
        if let Ok(results) = old.folder("results") {
            let to = room.folder("results")?;
            for name in results.names().iter().filter(|name| is_number(name, 12) && results.is_file(name)) {
                results.link(name, &to)?; // they belong to the user, so nothing here reads them
            }
        }
        Ok(())
    };
    if let Err(e) = rest() {
        return go_back(h, uid, was_on, ended::FAILED, &why(&e));
    }
    if was_on && !h.start_timer(place) {
        return go_back(h, uid, was_on, ended::FAILED, "systemd didn't accept the new one.");
    }
    let _ = place.open(h).and_then(|room| room.remove(MOVING));
    let more = if was_on { "" } else { " It was turned off in systemd, and stays off." };
    remove(h, Ok(()), format!("{OTHER} was carried over.{more}"))
}

fn not_theirs(uid: u32, saved: &str, name: &str) -> String {
    format!("User {uid} was \"{saved}\" and is \"{name}\" now. This schedule isn't theirs, so it is removed.")
}

// ---------- running -----------------------------------------------------------------

/// Sleeps, but not when the PC wants to shut down.
fn nap(h: &Helper, seconds: f64) {
    let mut left = seconds;
    while left > 0.0 && !h.ending() {
        h.pc.sleep(left.min(0.25));
        left -= 0.25;
    }
}

/// After sleep it takes the network a while. Five minutes at most.
fn wait_online(h: &Helper) {
    for _ in 0..30 {
        if h.ending() || online(&h.pc) {
            return;
        }
        nap(h, 10.0);
    }
}

/// "name version" of everything installed, to see what a step has changed. Nothing if the package manager doesn't say it.
fn installed(h: &Helper) -> Vec<String> {
    let cmd: &[&str] = match h.pm {
        Pm::Dnf | Pm::Zypper => &["rpm", "-qa", "--qf", "%{NAME} %{VERSION}-%{RELEASE}.%{ARCH}\\n"],
        Pm::Apt => &["dpkg-query", "-W", "-f", "${db:Status-Abbrev} ${Package} ${Version}\\n"],
        Pm::Pacman => &["pacman", "-Q"],
        Pm::None => return vec![],
    };
    let said = h.ask_how(cmd, How { limit: 600.0, ..How::default() });
    let mut all = if said.worked() { said.lines() } else { vec![] };
    if h.pm == Pm::Apt {
        all = all.iter().filter_map(|line| crate::removals::on_the_disk(line).map(String::from)).collect();
    }
    all.sort_unstable();
    all
}

/// Runs one step of the plan.
pub fn scheduled_step(h: &mut Helper, step: &str) -> Step {
    if let Some((action, _)) = actions::find(step) {
        action.may(h)?;
    }
    let act = |h: &mut Helper, line: &str| match actions::find(line) {
        Some((action, words)) => action.run(h, &words),
        None => Err(WRONG),
    };
    match step {
        "kernels" => remove_alone(h, Kind::Kernels),
        "unneeded" => remove_alone(h, Kind::Unneeded),
        "restore-point" => points::make(h, "auto"),
        "upgrade" | "clean" | "logs" | "smart" | "verify" | "scrub" => act(h, step),
        _ => {
            act(h, &format!("preview-{step}"))?;
            if h.shown.is_empty(step) {
                return Ok(()); // there is nothing to do
            }
            if step == "firmware" { firmware::install(h, true) } else { act(h, step) }
        }
    }
}

/// Where a step prints to while nobody watches. In memory: there is room when the disk is full. It has no name, so nothing is ever left over.
fn scratch(h: &Helper) -> io::Result<File> {
    let path = h.pc.path(format!("/run/{}-{}.out", names::ID, std::process::id()));
    let _ = std::fs::remove_file(&path);
    let file = File::options().read(true).append(true).create_new(true).mode(0o600).open(&path)?;
    std::fs::remove_file(&path)?;
    Ok(file)
}

/// What one step did, in the form in which the app reads it.
fn result(step: &str, end: Step, seconds: f64, skipped: &str, before: &[String], after: &[String], said: &[u8]) -> Vec<u8> {
    let mut all = format!("@@ {step}\n").into_bytes();
    if !before.is_empty() && !after.is_empty() {
        let mut news = |sign: &str, these: &[String], others: &[String]| {
            let new = these.iter().filter(|one| others.binary_search(one).is_err());
            new.for_each(|one| all.extend(format!("@{sign} {one}\n").bytes()));
        };
        news("+", after, before);
        news("-", before, after);
    }
    for line in said.split_inclusive(|b| *b == b'\n') {
        all.push(b' ');
        all.extend(line.iter().filter(|b| !matches!(**b, 0 | crate::out::MARK)));
    }
    all.extend(format!("\n@= {} {seconds:.0} {skipped}\n", end.err().unwrap_or(ended::DONE)).bytes());
    all
}

/// Runs one step with nobody watching. work: the step itself.
fn one_step(h: &mut Helper, step: &str, work: &mut dyn FnMut(&mut Helper, &str) -> Step) -> io::Result<Vec<u8>> {
    let mut out = scratch(h)?;
    let (begun, heavy, packages) = (h.pc.steady(), HEAVY.contains(&step), PACKAGES.contains(&step));
    let mut lock = None;
    let mut skipped = match () {
        () if h.ending() => "ended",
        () if heavy && h.on_battery() => "battery",
        () => "",
    };
    if skipped.is_empty() {
        skipped = "busy";
        // half an hour at most
        for _ in 0..180 {
            if h.ending() {
                skipped = "ended";
                break;
            }
            lock = h.lock();
            if lock.is_some() && (!packages || h.busy().is_none()) {
                skipped = "";
                break;
            }
            lock = None;
            nap(h, 10.0);
        }
        if skipped.is_empty() && heavy && h.on_battery() {
            skipped = "battery"; // the charger can be pulled out meanwhile
        }
    }
    let (mut end, mut before, mut after) = (Ok(()), vec![], vec![]);
    if skipped.is_empty() {
        goback::tidy(h);
        if packages {
            before = installed(h);
        }
        if ["upgrade", "firmware"].contains(&step) {
            wait_online(h);
        }
        // without the token, what is typed doesn't go into the result, and the answers of the programs do, as when the timer runs it
        let watched = (std::mem::replace(&mut h.out, Out::to(out.try_clone()?)), h.app.take(), h.input.take(), h.token.take(), h.unwatched);
        h.unwatched = true;
        end = std::thread::scope(|scope| {
            let (done, wait) = std::sync::mpsc::channel::<()>();
            let out = &out;
            scope.spawn(move || {
                while wait.recv_timeout(Duration::from_secs(1)) == Err(RecvTimeoutError::Timeout) {
                    if out.metadata().is_ok_and(|about| about.len() > FULL) {
                        let _ = out.set_len(LONGEST); // no more of it is read anyway
                    }
                }
            });
            let end = work(h, step);
            drop(done);
            end
        });
        (h.out, h.app, h.input, h.token, h.unwatched) = watched;
        if packages {
            after = installed(h);
        }
    }
    drop(lock);
    let mut said = vec![];
    out.rewind()?;
    out.take(LONGEST).read_to_end(&mut said)?;
    Ok(result(step, end, h.pc.steady() - begun, skipped, &before, &after, &said))
}

/// Lets the user's own programs go first while it is there, as in the unit of a schedule. What is started meanwhile gets it, too.
struct Calm {
    nice: i32,
    disk: i64,
}

const ME: i32 = 0;
const IOPRIO_WHO_PROCESS: i32 = 1;

impl Calm {
    fn begin() -> Calm {
        // SAFETY: only calls of the kernel with numbers, about this process
        unsafe {
            let before = Calm {
                nice: libc::getpriority(libc::PRIO_PROCESS, ME as _),
                disk: libc::syscall(libc::SYS_ioprio_get, IOPRIO_WHO_PROCESS, ME) as i64,
            };
            libc::setpriority(libc::PRIO_PROCESS, ME as _, 10);
            libc::syscall(libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS, ME, 2 << 13 | 7); // the usual class, and the last in it
            before
        }
    }
}
impl Drop for Calm {
    fn drop(&mut self) {
        // SAFETY: the same
        unsafe {
            libc::setpriority(libc::PRIO_PROCESS, ME as _, self.nice);
            if self.disk >= 0 {
                libc::syscall(libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS, ME, self.disk);
            }
        }
    }
}

/// unattended <step>...: the admin steps of a scheduled run that asked for the password. Runs them exactly like a run without a password does, with
/// the same limits, and gives the results to the app instead of keeping them. This helper has left the user's session already, so signing out doesn't
/// end them.
pub fn unattended(h: &mut Helper, words: &[&str]) -> Step {
    unattended_with(h, words, &mut scheduled_step)
}

fn unattended_with(h: &mut Helper, words: &[&str], work: &mut dyn FnMut(&mut Helper, &str) -> Step) -> Step {
    if words.is_empty() {
        return h.end(WRONG, "Refused: no steps.");
    }
    if let Some(wrong) = words.iter().find(|word| known_step(word).is_none()) {
        return cant_be_scheduled(h, wrong);
    }
    let _calm = Calm::begin();
    for step in STEPS.iter().filter(|step| words.contains(step)) {
        let Ok(done) = one_step(h, step, work) else { return Err(ended::FAILED) };
        // past the relay, which goes on reading when the app is gone
        if h.app.as_ref().is_none_or(|app| (&mut &*app).write_all(&done).is_err()) {
            break; // nobody listens any more: start no other step
        }
    }
    Ok(())
}

/// What the timer starts. An error is for the system log.
pub fn scheduled(h: &mut Helper, uid: u32) -> Result<(), String> {
    scheduled_with(h, uid, &mut scheduled_step)
}

fn scheduled_with(h: &mut Helper, uid: u32, work: &mut dyn FnMut(&mut Helper, &str) -> Step) -> Result<(), String> {
    let place = Place::new(uid);
    h.user = Some(uid);
    h.unwatched = true;
    if goback::is_kept_one(h) {
        if let Ok(room) = place.open(h) {
            let _ = room.remove("now"); // or the app would wait for it, and a later run would do every step
        }
        h.say("Nothing ran: this is the system that was kept, and it was only started for this one time.");
        return Ok(());
    }
    let none = |what: &str| format!("Nothing ran: {}{what} can't be used. Only root may be able to change it.", place.folder());
    let room = place.open(h).map_err(|_| none(""))?;
    let plan = room.read("plan").ok().and_then(|text| Plan::read(&text)).ok_or_else(|| none("/plan"))?;
    let last = if room.has("last") { room.read("last").map_err(|_| none("/last"))? } else { String::new() };
    let mut last = Last::read(&last);
    let Some(account) = h.account_of(uid) else {
        let _ = room.remove("now"); // or the app would wait for it, and the next run would do every step
        h.say(format!("User {uid} can't be found, so nothing ran.")); // an account from the network can be out of reach for a while
        return Ok(());
    };
    // without the list, the steps that delete do nothing
    h.never = room.read("keep").ok().and_then(|words| Never::read(words.trim_end_matches('\n')));
    if !plan.user.is_empty() && plan.user != account.name {
        h.say(not_theirs(uid, &plan.user, &account.name));
        return if take_away(h, place) { Ok(()) } else { Err(left_over(place)) };
    }
    // what a power failure left over. The window can be writing one right now: `Own::part` puts its number into the name
    let at_work = |name: &str| name[1..].split('.').next().is_some_and(|pid| !pid.is_empty() && h.pc.path(format!("/proc/{pid}")).exists());
    for name in room.names().iter().filter(|name| name.starts_with('.') && !at_work(name)) {
        let _ = room.remove(name);
    }

    let manual = room.has("now");
    let _ = room.remove("now");
    let mut due = Often::ALL.to_vec();
    let mut late = false;
    if !manual {
        if (h.pc.now() as i64) < TOO_EARLY {
            return Ok(());
        }
        // a run that was missed starts with the PC: let the PC finish starting first
        while !h.ending() && h.pc.word("/proc/uptime").split('.').next().and_then(|n| n.parse::<u64>().ok()).is_some_and(|up| up < 180) {
            nap(h, 5.0);
        }
        if h.ending() {
            return Ok(()); // before anything is written down as done: it comes again soon after the next start
        }
        due.clear();
        for often in Often::ALL {
            let now = h.pc.now();
            let ran = &mut last.0[often as usize];
            // A time far in the future comes from a clock that was wrong. Without this, nothing would run until then. If it is only some hours ahead,
            // the clock can just as well be wrong now
            if *ran > now as i64 + 2 * DAY {
                *ran = now as i64;
            }
            if *ran < plan.moment(often, now) {
                *ran = now as i64;
                due.push(often);
            }
        }
        // Written before the work, so that a run that goes wrong isn't repeated for ever. A full disk must not stop the steps that make room, so then
        // it is written afterwards
        late = room.put("last", 0o644, last.text()).is_err();
    }

    let comes = |step: &str| plan.often(step).is_some_and(|often| due.contains(&often));
    let mut results = vec![];
    for step in STEPS.iter().filter(|step| plan.often(step).is_some()) {
        // turned off meanwhile, or saved in another way
        let now = place.open(h).ok().and_then(|room| Some((Plan::read(&room.read("plan").ok()?)?, room)));
        let Some((today, room)) = now else { break };
        let still = |step: &str| comes(step) && today.often(step).is_some();
        if !(if *step == "restore-point" { today.often(step).is_some() && CHANGING.into_iter().any(still) } else { still(step) }) {
            continue;
        }
        h.never = room.read("keep").ok().and_then(|words| Never::read(words.trim_end_matches('\n')));
        h.say(step); // for the system log
        match one_step(h, step, work) {
            Ok(done) => results.extend(done),
            Err(e) => {
                h.say(format!("Nothing more ran: {}", text::reason(&e)));
                break;
            }
        }
    }
    let Ok(room) = place.open(h) else { return Ok(()) };
    if late {
        let _ = room.put("last", 0o644, last.text());
    }
    if !results.is_empty() {
        let now = h.pc.now() as i64;
        let saved = room.folder("results").and_then(|folder| {
            // the user may read the result, and root never reads it again
            let part = room.part(0o400, Some(uid), &mut &results[..])?;
            room.settle(&part, &folder, &now.to_string())?;
            Ok(folder)
        });
        match saved {
            Ok(folder) => too_many(&folder.names(), now).iter().for_each(|old| drop(folder.remove(&old.to_string()))),
            Err(_) => h.say("The result couldn't be saved."),
        }
    }
    let _ = room.remove("now");
    Ok(())
}

/// Only the newest results stay. One from a time when the clock was ahead would look like the newest for ever, so those go as well.
fn too_many(names: &[String], now: i64) -> Vec<i64> {
    let all = names.iter().filter(|name| is_number(name, 12)).filter_map(|name| name.parse::<i64>().ok().filter(|n| n.to_string() == **name));
    let (mut gone, mut fine): (Vec<i64>, Vec<i64>) = all.partition(|at| *at > now + 2 * DAY);
    fine.sort_unstable();
    gone.extend(&fine[..fine.len().saturating_sub(RESULTS)]);
    gone
}

#[cfg(test)]
mod tests;
