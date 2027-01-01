// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What runs by itself at set times: timers of systemd, and cron. The user's own jobs can be made and removed, and those of the system turned off.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use nix::time::{ClockId, clock_gettime};

use crate::files::write_whole;
use crate::keep;
use crate::pc::{Emit, Pc, in_folder};
use crate::security;
use crate::step::{Job, ended, job};
use crate::system::has_systemd;
use crate::text::{date, reason};
use crate::tr;
use crate::units::is_vital;

/// The first line of the unit files that this page makes.
const MARK: &str = "# Made on the page Timers of Tux Crew.";
/// In front of a line of cron that was turned off here.
const OFF: &str = "#off# ";
const LINES: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Whose {
    #[default]
    System,
    Mine,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Timer {
    /// The unit, or for cron the line as it is.
    pub unit: String,
    pub about: String,
    pub when: String,
    /// When it runs next, and when it ran last. "": never, or nobody knows.
    pub next: String,
    pub last: String,
    /// The service that it starts, or the command.
    pub does: String,
    pub on: bool,
    pub whose: Whose,
    /// systemd can turn it on and off, and knows how to turn it on again.
    pub switch: bool,
    /// It was made here.
    pub ours: bool,
    pub cron: bool,
    /// Why nothing ever starts it, although it is there and turned on. "": it runs.
    pub never: String,
    /// Where it is written down.
    pub file: String,
}

// ---------- systemd ---------------------------------------------------------------

/// Such as "1d 2h 3min 4.5s".
pub fn seconds(text: &str) -> Option<f64> {
    let mut all = 0.0;
    for part in text.split_whitespace() {
        let end = part.find(|c: char| c.is_ascii_alphabetic())?;
        let number: f64 = part[..end].parse().ok()?;
        all += number
            * match &part[end..] {
                "us" => 1e-6,
                "ms" => 1e-3,
                "s" => 1.0,
                "min" => 60.0,
                "h" => 3600.0,
                "d" => 86400.0,
                "w" => 604_800.0,
                "month" => 2_629_800.0,
                "y" => 31_557_600.0,
                _ => return None,
            };
    }
    (all > 0.0).then_some(all)
}

/// "Sat 2026-12-26 04:51:05 UTC" without what nobody needs.
fn moment(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    match words[..] {
        [_, day, time, ..] if day.len() == 10 && time.len() >= 5 => format!("{day} {}", &time[..5]),
        _ => String::new(),
    }
}

/// OnCalendar and the others in words, where that is easy.
fn in_words(spec: &str) -> String {
    let (key, value) = spec.split_once('=').unwrap_or(("", spec));
    match key {
        "OnCalendar" => calendar(value),
        "OnBootUSec" | "OnStartupUSec" => tr!("{time} after the start", time = value),
        "OnUnitActiveUSec" | "OnUnitInactiveUSec" => tr!("every {time}", time = value),
        "OnActiveUSec" => tr!("{time} after it was turned on", time = value),
        _ => value.to_string(),
    }
}

fn calendar(value: &str) -> String {
    let words: Vec<&str> = value.split(' ').collect();
    let clock = |time: &str| {
        let parts: Vec<&str> = time.split(':').collect();
        (parts.len() == 3 && parts.iter().all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_digit())))
            .then(|| format!("{}:{}", parts[0], parts[1]))
    };
    let day = |day: &str| {
        Some(match day {
            "Mon" => tr!("Monday"),
            "Tue" => tr!("Tuesday"),
            "Wed" => tr!("Wednesday"),
            "Thu" => tr!("Thursday"),
            "Fri" => tr!("Friday"),
            "Sat" => tr!("Saturday"),
            "Sun" => tr!("Sunday"),
            _ => return None,
        })
    };
    let said = match words[..] {
        ["*-*-*", "*:00:00"] => Some(tr!("every hour")),
        ["*-*-*", time] => clock(time).map(|time| tr!("every day at {time}", time)),
        ["*-*-01", time] => clock(time).map(|time| tr!("on the first of the month at {time}", time)),
        [name, "*-*-*", time] => day(name).zip(clock(time)).map(|(day, time)| tr!("every {day} at {time}", day, time)),
        _ => None,
    };
    said.unwrap_or_else(|| value.into())
}

/// Seconds since the start of the PC, without the time that it slept: that is how systemd counts.
fn awake(pc: &Pc) -> f64 {
    let whole = || pc.word("/proc/uptime").split(' ').next().and_then(|n| n.parse().ok()).unwrap_or_default();
    if pc.made_up() { whole() } else { clock_gettime(ClockId::CLOCK_MONOTONIC).map_or_else(|_| whole(), |t| Duration::from(t).as_secs_f64()) }
}

fn parse(pc: &Pc, text: &str, whose: Whose) -> Vec<Timer> {
    let up = awake(pc);
    let mut all = vec![];
    for block in text.split("\n\n") {
        let (mut values, mut when) = (BTreeMap::new(), vec![]);
        for (key, value) in block.lines().filter_map(|line| line.split_once('=')) {
            if key.starts_with("Timers") {
                let spec = value.trim_start_matches("{ ").split(" ; ").next().unwrap_or_default();
                when.extend(Some(in_words(spec)).filter(|words| !words.is_empty()));
            } else {
                values.insert(key, value);
            }
        }
        let get = |key: &str| values.get(key).copied().unwrap_or_default();
        if get("Id").is_empty() || get("LoadState") == "not-found" {
            continue;
        }
        let on = ["active", "activating"].contains(&get("ActiveState"));
        // it can have both, one from the calendar and one that is so long after something else
        let after = seconds(get("NextElapseUSecMonotonic")).filter(|_| on).map(|at| date(pc.now() - up + at, "%Y-%m-%d %H:%M"));
        let next = [Some(moment(get("NextElapseUSecRealtime"))), after].into_iter().flatten().filter(|at| !at.is_empty()).min().unwrap_or_default();
        let file = get("FragmentPath");
        let text = if file.is_empty() { None } else { pc.read(file) };
        let installs = text.as_ref().is_some_and(|text| text.lines().any(|line| line.starts_with("[Install]")));
        all.push(Timer {
            unit: get("Id").into(),
            about: get("Description").into(),
            when: when.join(", "),
            next,
            last: moment(get("LastTriggerUSec")),
            does: get("Triggers").into(),
            on,
            whose,
            switch: installs && !pc.path(file).is_symlink() && !is_vital(get("Id")),
            ours: whose == Whose::Mine && text.is_some_and(|text| text.starts_with(MARK)),
            cron: false,
            never: String::new(),
            file: file.into(),
        });
    }
    all
}

const WANTED: &str = "Id,LoadState,Description,NextElapseUSecRealtime,NextElapseUSecMonotonic,LastTriggerUSec,Triggers,ActiveState,FragmentPath,TimersCalendar,TimersMonotonic";

fn of_systemd(pc: &Pc, whose: Whose) -> Option<Vec<Timer>> {
    let who = if whose == Whose::Mine { "--user" } else { "--system" };
    let files = crate::services::unit_files(pc, &["TIMERS"], who, "timer");
    let loaded = pc.run_for(20.0, ["systemctl", who, "list-units", "--all", "--plain", "--no-legend", "--no-pager", "--type=timer"]);
    if loaded.0 != 0 {
        return None;
    }
    let mut names: BTreeSet<String> = files.unwrap_or_default().into_keys().collect();
    names.extend(loaded.1.lines().filter_map(|line| line.split_whitespace().next()).map(String::from));
    names.retain(|name| name.ends_with(".timer") && !name.contains("@."));
    if names.is_empty() {
        return Some(vec![]);
    }
    let mut cmd = vec!["systemctl", who, "show", "--no-pager", "-p", WANTED, "--"];
    cmd.extend(names.iter().map(String::as_str));
    let (code, text) = pc.run_for(30.0, cmd);
    (code == 0).then(|| parse(pc, &text, whose))
}

// ---------- cron ------------------------------------------------------------------

/// The time of a line of cron, in words where that is easy, and what stands behind it.
fn cron_time(line: &str, with_user: bool) -> Option<(String, String)> {
    let line = line.trim();
    let line = line.strip_prefix('-').unwrap_or(line); // keeps it out of the log
    let count = if line.starts_with('@') { 1 } else { 5 };
    let mut rest = line;
    let mut time = vec![];
    for _ in 0..count + usize::from(with_user) {
        let end = rest.find(char::is_whitespace)?;
        time.push(&rest[..end]);
        rest = rest[end..].trim_start();
    }
    time.truncate(count);
    if rest.is_empty() || count == 5 && !time[0].starts_with(|c: char| c.is_ascii_digit() || ['*', '~'].contains(&c)) {
        return None;
    }
    let number = |text: &str, most: u32| text.parse::<u32>().ok().filter(|n| *n <= most);
    let clock = |m: &str, h: &str| Some(format!("{:02}:{:02}", number(h, 23)?, number(m, 59)?));
    let words = match time[..] {
        ["@reboot"] => Some(tr!("after each start")),
        ["@hourly"] | ["0", "*", "*", "*", "*"] => Some(tr!("every hour")),
        ["@daily" | "@midnight"] => Some(calendar("*-*-* 00:00:00")),
        ["@weekly"] => Some(calendar("Sun *-*-* 00:00:00")),
        ["@monthly"] => Some(calendar("*-*-01 00:00:00")),
        [m, h, "*", "*", "*"] => clock(m, h).map(|time| tr!("every day at {time}", time)),
        [m, h, "1", "*", "*"] => clock(m, h).map(|time| tr!("on the first of the month at {time}", time)),
        [m, h, "*", "*", day] => {
            let day = number(day, 7).and_then(|n| ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].get(n as usize));
            day.zip(clock(m, h)).map(|(day, time)| calendar(&format!("{day} *-*-* {time}:00")))
        }
        _ => None,
    };
    Some((words.unwrap_or_else(|| time.join(" ")), rest.into()))
}

fn of_cron(text: &str, file: &str, whose: Whose) -> Vec<Timer> {
    let mut all = vec![];
    for line in text.lines().take(LINES) {
        let (on, plain) = line.strip_prefix(OFF).map_or((true, line), |rest| (false, rest));
        if plain.trim_start().starts_with('#') {
            continue;
        }
        let Some((when, does)) = cron_time(plain, whose == Whose::System) else { continue };
        let mine = whose == Whose::Mine;
        all.push(Timer {
            unit: line.into(),
            about: does.clone(),
            when,
            does,
            on,
            whose,
            switch: mine,
            ours: mine,
            cron: true,
            file: file.into(),
            ..Timer::default()
        });
    }
    all
}

fn crontab(pc: &Pc) -> Result<String, String> {
    let said = pc.ask(10.0, &[], ["crontab", "-l"]);
    // it ends with 1 when there is none yet
    if said.code == 0 || said.out.trim().is_empty() && said.errors.to_lowercase().contains("no crontab") {
        return Ok(said.out);
    }
    Err(Some(said.errors.trim()).filter(|text| !text.is_empty()).map_or_else(|| tr!("the table of cron couldn't be read"), String::from))
}

/// Cron skips what a package or an editor has left behind there. That of Debian skips every name with a dot in it.
fn cron_reads(pc: &Pc, file: &Path) -> bool {
    let name = file.file_name().map(|name| name.to_string_lossy()).unwrap_or_default();
    let left = ["~", ".rpmsave", ".rpmnew", ".rpmorig", ".swp"].iter().any(|end| name.ends_with(end));
    !(left || name.starts_with('.') || name.contains(".dpkg-") || name.contains('.') && pc.have("dpkg"))
}

/// Programs in the folders of cron, such as cron.daily.
fn folders(pc: &Pc) -> Vec<Timer> {
    use std::os::unix::fs::PermissionsExt;
    let all = [("hourly", tr!("every hour")), ("daily", tr!("every day")), ("weekly", tr!("every week")), ("monthly", tr!("every month"))];
    let mut found = vec![];
    for (name, when) in all {
        for path in pc.list(format!("/etc/cron.{name}")) {
            let file = pc.shown(&path).to_string_lossy().into_owned();
            let runs = fs::metadata(&path).is_ok_and(|about| about.is_file() && about.permissions().mode() & 0o111 != 0);
            let about = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            if runs && !about.starts_with('.') && about != "placeholder" {
                found.push(Timer {
                    unit: file.clone(),
                    about,
                    when: when.clone(),
                    does: file.clone(),
                    on: true,
                    cron: true,
                    file,
                    never: if cron_reads(pc, &path) { String::new() } else { tr!("cron skips it because of its name. Take out dots and signs.") },
                    ..Timer::default()
                });
            }
        }
    }
    found
}

/// Does a service for cron run on this PC? Without one, its tables do nothing.
fn runs_cron(pc: &Pc) -> bool {
    let names = ["cron", "crond", "cronie", "fcron", "dcron", "busybox"];
    // among the programs that run, one can be that of a container, and some systems hide the programs of others
    if has_systemd(pc) {
        let said = names.map(|name| security::active(pc, &format!("{name}.service")));
        if said.iter().any(Result::is_ok) {
            return said.contains(&Ok(true));
        }
    }
    let runs = |folder: &PathBuf| names.contains(&fs::read_to_string(folder.join("comm")).unwrap_or_default().trim());
    pc.list("/proc").iter().any(runs)
}

pub fn has_cron(pc: &Pc) -> bool {
    pc.have("crontab") && runs_cron(pc)
}

/// Says of each job of cron that nothing starts it, if that is so.
fn mark_idle(pc: &Pc, look: &mut Look) {
    let timer = |fits: &dyn Fn(&str) -> bool| look.timers.iter().any(|t| !t.cron && t.on && fits(&t.unit));
    // systemd-cron makes timers out of the tables, and Debian's anacron has one for the folders
    let tables = runs_cron(pc) || timer(&|unit| unit.starts_with("cron-"));
    let folders = tables || timer(&|unit| unit == "anacron.timer");
    let why = tr!("No service for cron runs on this PC, so nothing starts it.");
    for t in look.timers.iter_mut().filter(|t| t.cron && t.never.is_empty()) {
        if !(if t.file.starts_with("/etc/cron.") && !t.file.starts_with("/etc/cron.d/") { folders } else { tables }) {
            t.never.clone_from(&why);
        }
    }
    if look.note.is_empty() && look.timers.iter().any(|t| t.never == why) {
        look.note = tr!("No service for cron runs on this PC, so its jobs do nothing now.");
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Look {
    pub timers: Vec<Timer>,
    pub systemd: bool,
    pub cron: bool,
    /// What couldn't be read.
    pub note: String,
}

pub fn read(pc: &Pc) -> Look {
    let mut look = Look { systemd: has_systemd(pc), cron: has_cron(pc), ..Look::default() };
    if look.systemd {
        for whose in [Whose::Mine, Whose::System] {
            match of_systemd(pc, whose) {
                Some(found) => look.timers.extend(found),
                None => look.note = tr!("systemd didn't answer."),
            }
        }
    }
    if pc.have("crontab") {
        match crontab(pc) {
            Ok(text) => look.timers.extend(of_cron(&text, "crontab", Whose::Mine)),
            Err(why) => look.note = why,
        }
    }
    let tables = std::iter::once(PathBuf::from("/etc/crontab"))
        .chain(pc.list("/etc/cron.d").into_iter().filter(|file| cron_reads(pc, file)).map(|file| pc.shown(&file)));
    for file in tables {
        look.timers.extend(of_cron(&pc.read(&file).unwrap_or_default(), &file.to_string_lossy(), Whose::System));
    }
    look.timers.extend(folders(pc));
    mark_idle(pc, &mut look);
    look
}

// ---------- the user's own --------------------------------------------------------

/// Runs one of the commands of `systemctl --user`, and says what went wrong.
fn user_systemd(pc: &Pc, emit: &mut dyn Emit, words: &[&str]) -> bool {
    let cmd: Vec<&str> = ["systemctl", "--user"].iter().chain(words).copied().collect();
    pc.stream(&cmd, emit) == 0
}

/// Changes the table of cron as a whole, and gives it back.
fn change_cron(pc: &Pc, emit: &mut dyn Emit, change: &dyn Fn(Vec<String>) -> Option<Vec<String>>) -> i32 {
    let old = match crontab(pc) {
        Ok(text) => text,
        Err(why) => {
            emit.line(&why);
            return ended::FAILED;
        }
    };
    if old.contains(char::REPLACEMENT_CHARACTER) {
        // written back like this, the other commands would be broken
        emit.line(&tr!("The table of cron has letters that aren't written in UTF-8, so this app leaves it alone. You can change it in a terminal with: crontab -e"));
        return ended::FAILED;
    }
    let Some(new) = change(old.lines().map(String::from).collect()) else {
        emit.line(&tr!("The table of cron has changed meanwhile, so nothing was done."));
        return ended::FAILED;
    };
    let text = new.iter().map(|line| format!("{line}\n")).collect::<String>();
    let code = pc.stream_with(&["crontab", "-"], emit, Some(&text), &crate::pc::Stopper::default());
    if code == 0 { ended::DONE } else { ended::FAILED }
}

/// Replaces or removes exactly this line.
fn with_line(line: String, new: Option<String>) -> impl Fn(Vec<String>) -> Option<Vec<String>> {
    move |mut all| {
        let at = all.iter().position(|one| *one == line)?;
        match &new {
            Some(new) => all[at] = new.clone(),
            None => drop(all.remove(at)),
        }
        Some(all)
    }
}

/// Turns one of the user's own on or off.
pub fn switch(timer: &Timer, on: bool) -> Job {
    let timer = timer.clone();
    job(move |pc, emit| {
        if timer.cron {
            let plain = timer.unit.strip_prefix(OFF).unwrap_or(&timer.unit);
            let new = if on { plain.to_string() } else { format!("{OFF}{plain}") };
            return change_cron(pc, emit, &with_line(timer.unit.clone(), Some(new)));
        }
        if !user_systemd(pc, emit, &[if on { "enable" } else { "disable" }, "--now", "--", &timer.unit]) {
            return ended::FAILED;
        }
        if on || !comes_back(pc, &timer.unit) {
            return ended::DONE;
        }
        emit.line(&tr!(
            "{name} is turned on for every account of this PC, so it can't be turned off for yours alone. It is off now, and comes back when you sign in the next time.",
            name = timer.unit
        ));
        ended::FAILED
    })
}

/// systemd says yes to turning off something that is on for all accounts, and only ends it for now.
pub(crate) fn comes_back(pc: &Pc, unit: &str) -> bool {
    let (_, said) = pc.run_for(10.0, ["systemctl", "--user", "show", "-p", "UnitFileState", "-p", "WantedBy", "--", unit]);
    said.lines().any(|line| line.starts_with("UnitFileState=enabled") || line.starts_with("WantedBy=") && line.contains(".target"))
}

fn unit_folder(pc: &Pc) -> PathBuf {
    pc.config_home().join("systemd/user")
}

/// Forgets when a timer ran the last time. A new one with the same name would run at once, to make up for what it missed since then.
fn forget_last_run(pc: &Pc, unit: &str) -> std::io::Result<()> {
    match fs::remove_file(pc.data_home().join("systemd/timers").join(format!("stamp-{unit}"))) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Removes one that was made here, or a line of the user's own table.
pub fn remove(timer: &Timer) -> Job {
    let timer = timer.clone();
    job(move |pc, emit| {
        if timer.cron {
            return change_cron(pc, emit, &with_line(timer.unit.clone(), None));
        }
        let files = [unit_folder(pc).join(&timer.unit), unit_folder(pc).join(timer.unit.replace(".timer", ".service"))];
        let ours = |file: &PathBuf| fs::read_to_string(file).is_ok_and(|text| text.starts_with(MARK));
        if !files.iter().all(ours) {
            emit.line(&tr!("This one wasn't made here, or was changed since then. Nothing was done."));
            return ended::FAILED;
        }
        match keep::guard(pc) {
            Ok(never) if !files.iter().any(|file| never.near(file)) => {}
            Ok(_) => {
                emit.line(&tr!("It is on your list of what is never touched."));
                return ended::KEPT;
            }
            Err(why) => {
                emit.line(&why.to_string());
                return ended::FAILED;
            }
        }
        if !user_systemd(pc, emit, &["disable", "--now", "--", &timer.unit]) {
            return ended::FAILED;
        }
        for file in &files {
            if let Err(e) = fs::remove_file(file) {
                emit.line(&reason(&e));
                return ended::FAILED;
            }
        }
        let _ = forget_last_run(pc, &timer.unit); // tried again before a new one gets this name
        if user_systemd(pc, emit, &["daemon-reload"]) { ended::DONE } else { ended::FAILED }
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Often {
    Start,
    Hour,
    Day,
    Week,
    Month,
}

/// A job that the user wants to have.
#[derive(Debug, Clone, PartialEq)]
pub struct New {
    pub name: String,
    pub command: String,
    pub often: Often,
    /// Hour and minute.
    pub at: (u32, u32),
    pub cron: bool,
}

/// "7:30" as hour and minute.
pub fn clock(text: &str) -> Option<(u32, u32)> {
    let (h, m) = text.trim().split_once(':')?;
    let number = |text: &str, most: u32| text.parse::<u32>().ok().filter(|n| *n <= most && text.len() <= 2 && !text.starts_with('+'));
    Some((number(h, 23)?, number(m, 59).filter(|_| m.len() == 2)?))
}

/// Why it can't be made like this, or nothing.
pub fn wrong(new: &New) -> Option<String> {
    // a table of cron has no place for a name
    if !new.cron && (new.name.trim().is_empty() || new.name.chars().any(char::is_control) || new.name.chars().count() > 80) {
        return Some(tr!("Give it a name of up to 80 letters."));
    }
    if new.command.trim().is_empty() || new.command.chars().any(char::is_control) {
        return Some(tr!("Write the command into one line."));
    }
    None
}

/// The part of a name that a file can have.
fn slug(name: &str) -> String {
    let text: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    let text = text.split('-').filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-");
    if text.is_empty() { "job".into() } else { text.chars().take(40).collect() }
}

/// What systemd would read in another way.
fn quoted(command: &str) -> String {
    let mut text = String::new();
    for c in command.chars() {
        match c {
            '"' | '\\' => text.extend(['\\', c]),
            '%' | '$' => text.extend([c, c]),
            _ => text.push(c),
        }
    }
    text
}

pub fn units(new: &New) -> (String, String) {
    let (h, m) = new.at;
    let when = match new.often {
        Often::Start => "OnStartupSec=1min".to_string(),
        Often::Hour => "OnCalendar=hourly\nPersistent=true".into(),
        Often::Day => format!("OnCalendar=*-*-* {h:02}:{m:02}:00\nPersistent=true"),
        Often::Week => format!("OnCalendar=Mon *-*-* {h:02}:{m:02}:00\nPersistent=true"),
        Often::Month => format!("OnCalendar=*-*-01 {h:02}:{m:02}:00\nPersistent=true"),
    };
    let name = new.name.trim().replace('%', "%%");
    let service = format!("{MARK}\n[Unit]\nDescription={name}\n\n[Service]\nType=oneshot\nExecStart=/bin/sh -c \"{}\"\n", quoted(new.command.trim()));
    let timer = format!("{MARK}\n[Unit]\nDescription={name}\n\n[Timer]\n{when}\n\n[Install]\nWantedBy=timers.target\n");
    (service, timer)
}

pub fn cron_line(new: &New) -> String {
    let (h, m) = new.at;
    let when = match new.often {
        Often::Start => "@reboot".to_string(),
        Often::Hour => "0 * * * *".into(),
        Often::Day => format!("{m} {h} * * *"),
        Often::Week => format!("{m} {h} * * 1"),
        Often::Month => format!("{m} {h} 1 * *"),
    };
    format!("{when} {}", new.command.trim().replace('%', "\\%"))
}

pub fn add(new: New) -> Job {
    job(move |pc, emit| {
        if new.cron {
            let line = cron_line(&new);
            return change_cron(pc, emit, &|mut all| {
                all.push(line.clone());
                Some(all)
            });
        }
        let folder = unit_folder(pc);
        let taken: BTreeSet<_> =
            in_folder(&folder).into_iter().filter_map(|file| file.file_name().map(|name| name.to_string_lossy().into_owned())).collect();
        let base = format!("own-{}", slug(&new.name));
        let free = |name: &String| !taken.contains(&format!("{name}.timer")) && !taken.contains(&format!("{name}.service"));
        let Some(name) = std::iter::once(base.clone()).chain((2..1000).map(|n| format!("{base}-{n}"))).find(free) else { return ended::FAILED };
        let (service, timer) = units(&new);
        let files = [(folder.join(format!("{name}.service")), service), (folder.join(format!("{name}.timer")), timer)];
        let unit = format!("{name}.timer");
        let written = fs::create_dir_all(&folder)
            .and_then(|()| forget_last_run(pc, &unit))
            .and_then(|()| files.iter().try_for_each(|(file, text)| write_whole(file, text)));
        let done = match written {
            Ok(()) => user_systemd(pc, emit, &["daemon-reload"]) && user_systemd(pc, emit, &["enable", "--now", "--", &unit]),
            Err(e) => {
                emit.line(&reason(&e));
                false
            }
        };
        if done {
            return ended::DONE;
        }
        // it can be turned on already, although it didn't start. That is a link, which would stay
        let _ = pc.run_for(20.0, ["systemctl", "--user", "disable", "--now", "--", &unit]);
        files.iter().for_each(|(file, _)| drop(fs::remove_file(file)));
        let _ = user_systemd(pc, emit, &["daemon-reload"]);
        ended::FAILED
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;
    use std::sync::{Arc, Mutex};

    const SHOWN: &str = "TimersCalendar={ OnCalendar=*-*-* 06,18:00:00 ; next_elapse=(null) }
NextElapseUSecRealtime=Sat 2026-12-26 04:51:05 UTC
NextElapseUSecMonotonic=0
LastTriggerUSec=Fri 2026-12-25 05:51:05 UTC
Id=apt-daily.timer
Triggers=apt-daily.service
Description=Daily apt download activities
ActiveState=active
FragmentPath=/usr/lib/systemd/system/apt-daily.timer

TimersMonotonic={ OnUnitActiveUSec=1d ; next_elapse=0 }
TimersMonotonic={ OnBootUSec=15min ; next_elapse=1h }
NextElapseUSecRealtime=
NextElapseUSecMonotonic=1h
LastTriggerUSec=
Id=systemd-tmpfiles-clean.timer
Triggers=systemd-tmpfiles-clean.service
Description=Daily Cleanup of Temporary Directories
ActiveState=active
FragmentPath=/usr/lib/systemd/system/systemd-tmpfiles-clean.timer

TimersCalendar={ OnCalendar=Mon *-*-* 00:00:00 ; next_elapse=(null) }
NextElapseUSecRealtime=
NextElapseUSecMonotonic=infinity
Id=fstrim.timer
Description=Discard unused filesystem blocks once a week
ActiveState=inactive
FragmentPath=/usr/lib/systemd/system/fstrim.timer
";

    #[test]
    fn what_systemd_says() {
        let home = Home::new();
        let pc = home.pc.clone().at(1_798_000_000.0);
        pc.put("/proc/uptime", "600.00 1.0");
        for name in ["apt-daily", "systemd-tmpfiles-clean"] {
            pc.put(&format!("/usr/lib/systemd/system/{name}.timer"), "[Timer]\n[Install]\nWantedBy=timers.target\n");
        }
        pc.put("/usr/lib/systemd/system/fstrim.timer", "[Timer]\n");
        let all = parse(&pc, SHOWN, Whose::System);
        assert_eq!((all[0].when.as_str(), all[0].next.as_str(), all[0].last.as_str()), ("*-*-* 06,18:00:00", "2026-12-26 04:51", "2026-12-25 05:51"));
        assert!(all[0].on && all[0].switch && all[0].does == "apt-daily.service");
        assert_eq!((all[1].when.as_str(), all[1].next.clone()), ("every 1d, 15min after the start", date(1_798_003_000.0, "%Y-%m-%d %H:%M")));
        assert!(!all[1].switch); // it belongs to the system itself
        assert_eq!((all[2].when.as_str(), all[2].next.as_str(), all[2].on, all[2].switch), ("every Monday at 00:00", "", false, false));
        assert_eq!((seconds("1d 2h 3min 4.5s"), seconds("infinity"), seconds("0"), seconds("")), (Some(93_784.5), None, None, None));
    }

    #[test]
    fn lines_of_cron() {
        let text =
            "# m h\nMAILTO=me\n30 7 * * * /home/alex/tidy --all\n@reboot  start me\n*/5 * * * 1-5 x y\n#off# 0 3 * * 0 z\n5 4 1 * * first\n* * *\n";
        let all = of_cron(text, "crontab", Whose::Mine);
        let short: Vec<_> = all.iter().map(|t| (t.when.as_str(), t.does.as_str(), t.on)).collect();
        assert_eq!(
            short,
            [
                ("every day at 07:30", "/home/alex/tidy --all", true),
                ("after each start", "start me", true),
                ("*/5 * * * 1-5", "x y", true),
                ("every Sunday at 03:00", "z", false),
                ("on the first of the month at 04:05", "first", true),
            ]
        );
        let all = of_cron("SHELL=/bin/sh\n17 * * * * root cd / && run-parts /etc/cron.hourly\n", "/etc/crontab", Whose::System);
        assert_eq!((all.len(), all[0].does.as_str(), all[0].switch), (1, "cd / && run-parts /etc/cron.hourly", false));
    }

    fn new(often: Often, cron: bool) -> New {
        New { name: "Tidy up: 100%".into(), command: "echo \"$HOME\" 50% >> ~/x".into(), often, at: (7, 5), cron }
    }

    #[test]
    fn what_is_written_down_for_a_new_one() {
        let (service, timer) = units(&new(Often::Week, false));
        assert!(
            service.contains("Description=Tidy up: 100%%\n") && service.contains("ExecStart=/bin/sh -c \"echo \\\"$$HOME\\\" 50%% >> ~/x\"\n"),
            "{service}"
        );
        assert!(timer.contains("OnCalendar=Mon *-*-* 07:05:00\nPersistent=true\n") && timer.contains("WantedBy=timers.target"));
        assert_eq!(cron_line(&new(Often::Day, true)), "5 7 * * * echo \"$HOME\" 50\\% >> ~/x");
        assert_eq!((clock("7:05"), clock("24:00"), clock("7:5"), clock("x"), clock("+7:05")), (Some((7, 5)), None, None, None, None));
        assert!(wrong(&new(Often::Day, true)).is_none());
        assert!(
            wrong(&New { command: "a\nb".into(), ..new(Often::Day, true) }).is_some()
                && wrong(&New { name: " ".into(), ..new(Often::Day, false) }).is_some()
                && wrong(&New { name: " ".into(), ..new(Often::Day, true) }).is_none()
        );
        assert_eq!((slug("Tidy up: 100%"), slug("äö")), ("tidy-up-100".into(), "job".into()));
    }

    fn runs(work: &Job, pc: &Pc) -> (i32, String) {
        let mut said: Vec<String> = vec![];
        let end = work(pc, &mut said);
        (end.code, said.join("\n"))
    }

    #[test]
    fn made_and_removed_again() {
        let home = Home::new();
        let asked = Arc::new(Mutex::new(vec![]));
        let (log, fails) = (asked.clone(), Arc::new(Mutex::new(false)));
        let broken = fails.clone();
        let pc = home.pc.clone().answers(move |cmd| {
            log.lock().unwrap().push(cmd.join(" "));
            Some((i32::from(*broken.lock().unwrap() && cmd.contains(&"enable")), String::new()))
        });
        assert_eq!(runs(&add(new(Often::Day, false)), &pc).0, ended::DONE);
        assert_eq!(runs(&add(new(Often::Day, false)), &pc).0, ended::DONE);
        let folder = pc.config_home().join("systemd/user");
        assert!(folder.join("own-tidy-up-100.timer").exists() && folder.join("own-tidy-up-100-2.service").exists());
        // with the time of the last run of one with the same name, a new one would make up for what it "missed"
        let stamp = pc.data_home().join("systemd/timers/stamp-own-tidy-up-100.timer");
        fs::create_dir_all(stamp.parent().unwrap()).unwrap();
        fs::write(&stamp, "").unwrap();
        *fails.lock().unwrap() = true;
        assert_eq!(runs(&add(new(Often::Day, false)), &pc).0, ended::FAILED);
        assert_eq!(in_folder(&folder).len(), 4); // nothing is left of one that didn't work
        *fails.lock().unwrap() = false;
        let timer = Timer { unit: "own-tidy-up-100.timer".into(), ..Timer::default() };
        keep::save(&pc, &[keep::folder(&folder)]).unwrap();
        assert_eq!(runs(&remove(&timer), &pc), (ended::KEPT, "It is on your list of what is never touched.".into()));
        assert_eq!(in_folder(&folder).len(), 4);
        keep::save(&pc, &[]).unwrap();
        assert!(stamp.exists());
        assert_eq!(runs(&remove(&timer), &pc).0, ended::DONE);
        assert!(!stamp.exists());
        assert_eq!(in_folder(&folder).len(), 2);
        fs::write(&stamp, "").unwrap();
        assert_eq!(runs(&add(new(Often::Day, false)), &pc).0, ended::DONE);
        assert!(folder.join("own-tidy-up-100.timer").exists() && !stamp.exists());
        assert_eq!(runs(&remove(&timer), &pc).0, ended::DONE);
        let foreign = folder.join("other.timer");
        fs::write(&foreign, "[Timer]\n").unwrap();
        assert_eq!(runs(&remove(&Timer { unit: "other.timer".into(), ..Timer::default() }), &pc).0, ended::FAILED);
        assert!(foreign.exists());
        let asked = asked.lock().unwrap();
        assert!(
            asked.contains(&"systemctl --user enable --now -- own-tidy-up-100.timer".into())
                && asked.contains(&"systemctl --user disable --now -- own-tidy-up-100.timer".into())
        );
    }

    #[test]
    fn a_timer_that_is_on_for_all_accounts() {
        let home = Home::new();
        let timer = Timer { unit: "tidy.timer".into(), ..Timer::default() };
        for (left, end) in [
            ("UnitFileState=disabled\nWantedBy=", ended::DONE),
            ("UnitFileState=enabled\nWantedBy=timers.target", ended::FAILED),
            ("UnitFileState=disabled\nWantedBy=timers.target", ended::FAILED),
        ] {
            let pc = home.pc.clone().programs(&[("systemctl", 0, ""), ("systemctl --user show", 0, left)]);
            let (code, said) = runs(&switch(&timer, false), &pc);
            assert_eq!((code, said.contains("tidy.timer is turned on for every account")), (end, end == ended::FAILED), "{left}: {said}");
            assert_eq!(runs(&switch(&timer, true), &pc).0, ended::DONE);
        }
    }

    #[test]
    fn the_table_of_cron_is_changed_line_by_line() {
        let home = Home::new();
        let table = home.pc.home.join("table");
        fs::write(&table, "MAILTO=me\n1 2 * * * one\n# mine\n").unwrap();
        let program = home.pc.put("/usr/bin/crontab", format!("#!/bin/sh\nif [ \"$1\" = -l ]; then cat {0}; else cat >{0}; fi\n", table.display()));
        fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let pc = home.pc.clone().with_env("PATH", format!("{}:/usr/bin:/bin", program.parent().unwrap().display()));
        let one = of_cron(&fs::read_to_string(&table).unwrap(), "crontab", Whose::Mine).remove(0);
        let text = || fs::read_to_string(&table).unwrap();
        assert_eq!(runs(&switch(&one, false), &pc), (ended::DONE, String::new()));
        assert_eq!(text(), "MAILTO=me\n#off# 1 2 * * * one\n# mine\n");
        assert_eq!(runs(&switch(&one, false), &pc).0, ended::FAILED); // it isn't there any more
        let off = of_cron(&text(), "crontab", Whose::Mine).remove(0);
        assert_eq!(runs(&switch(&off, true), &pc).0, ended::DONE);
        assert_eq!(runs(&add(new(Often::Start, true)), &pc).0, ended::DONE);
        assert_eq!(text(), "MAILTO=me\n1 2 * * * one\n# mine\n@reboot echo \"$HOME\" 50\\% >> ~/x\n");
        assert_eq!(runs(&remove(&one), &pc).0, ended::DONE);
        assert_eq!(text(), "MAILTO=me\n# mine\n@reboot echo \"$HOME\" 50\\% >> ~/x\n");

        // letters that this app can't write back as they were
        let old: &[u8] = b"1 2 * * * one\n5 5 * * * play M\xfcnchen.ogg\n";
        fs::write(&table, old).unwrap();
        for change in [switch(&one, false), remove(&one), add(new(Often::Start, true))] {
            let (code, said) = runs(&change, &pc);
            assert!(code == ended::FAILED && said.contains("crontab -e"), "{code} {said}");
        }
        assert_eq!(fs::read(&table).unwrap(), old);
    }

    /// Without a service, the jobs of cron are only words in a file. That is no list of what runs.
    #[test]
    fn jobs_that_never_run() {
        let home = Home::new();
        home.pc.put("/etc/crontab", "5 4 * * * root /usr/bin/backup\n-*/5 * * * * root /usr/bin/quiet\n~ 3 * * * root /usr/bin/some-time\n");
        for name in ["backup", "backup.sh"] {
            home.pc.put(&format!("/etc/cron.daily/{name}"), "x");
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(home.pc.path(format!("/etc/cron.daily/{name}")), fs::Permissions::from_mode(0o755)).unwrap();
        }
        let never = |pc: &Pc| {
            let look = read(pc);
            let all: Vec<_> = look.timers.iter().filter(|t| !t.never.is_empty()).map(|t| t.about.clone()).collect();
            (look.timers.len(), all.join(" "), !look.note.is_empty())
        };
        assert_eq!(never(&home.pc), (5, "/usr/bin/backup /usr/bin/quiet /usr/bin/some-time backup backup.sh".into(), true));
        home.pc.put("/proc/77/comm", "crond\n");
        assert_eq!(never(&home.pc), (5, String::new(), false));
        // Debian skips names with a dot
        let debian = home.pc.clone().answers(|cmd| (cmd[0] == "dpkg").then(|| (0, String::new())));
        assert_eq!(never(&debian), (5, "backup.sh".into(), false));
    }

    #[test]
    fn which_tables_cron_reads() {
        let home = Home::new();
        let of = |pc: &Pc| {
            let all = ["raid", "raid~", "raid.rpmnew", "raid.rpmsave", ".raid", "raid.dpkg-old", "0raid.local"];
            all.into_iter().filter(|name| cron_reads(pc, &Path::new("/etc/cron.d").join(name))).collect::<Vec<_>>()
        };
        assert_eq!(of(&home.pc.clone().answers(|_| None)), ["raid", "0raid.local"]);
        assert_eq!(of(&home.pc.clone().answers(|cmd| (cmd[0] == "dpkg").then(|| (0, String::new())))), ["raid"]);
    }
}
