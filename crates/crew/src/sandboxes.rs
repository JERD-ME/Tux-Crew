// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! More about installed Flatpak and Snap apps: going back to an older version, holding their updates, the space they take, and for Snap the channel
//! and when it looks for updates.

use std::path::{Path, PathBuf};

use crew_base::sandboxes::{self, Runs, is_channel, is_commit, is_ref, is_revision};
pub use crew_base::sandboxes::{FLATPAK, PRESETS, SNAP, TIMES};

use crate::apps::Kind;
use crate::cleanup::on_disk;
use crate::leftovers::all_files;
use crate::pc::{Emit, Pc};
use crate::step::{Fix, ended, job};
use crate::text::{capital, human, printable};
use crate::tr;
use crate::uninstall::Item;

/// The store has to answer.
const ONLINE: f64 = 60.0;
/// Older versions in the list.
const MOST: usize = 25;
/// Letters of what somebody wrote about a version.
const LONG: usize = 90;

fn ask(pc: &Pc, cmd: &[&str]) -> (i32, String) {
    let said = pc.ask(ONLINE, &[], cmd);
    (said.code, if said.code == 0 || !said.out.trim().is_empty() { said.out } else { said.errors })
}

/// Can it go to another version here? Flatpak can have more installations than the usual two, which only its own command reaches.
pub fn is_usual(item: &Item) -> bool {
    match item.kind {
        Kind::Flatpak => ["--user", "--system"].contains(&&item.place[..]) && is_ref(&item.branch),
        Kind::Snap => true,
        Kind::Package | Kind::Other => false,
    }
}

// ---------- holding updates ---------------------------------------------------------

/// The patterns that hold updates of Flatpak apps, for one account and for all.
#[derive(Debug, Default)]
pub struct Masks {
    user: Vec<String>,
    system: Vec<String>,
}

impl Masks {
    pub fn read(pc: &Pc) -> Masks {
        let ask = |place| sandboxes::masks(&pc.run(["flatpak", "mask", place]).1);
        Masks { user: ask("--user"), system: ask("--system") }
    }
    pub fn hold(&self, place: &str, name: &str) -> bool {
        let all = if place == "--user" { &self.user } else { &self.system };
        all.iter().any(|mask| sandboxes::holds(mask, "app", name))
    }
}

struct Told<'a> {
    pc: &'a Pc,
    emit: &'a mut dyn Emit,
}
impl Runs for Told<'_> {
    fn does(&mut self, cmd: &[&str]) -> bool {
        self.pc.stream(cmd, self.emit) == 0
    }
    fn asks(&mut self, cmd: &[&str]) -> String {
        self.pc.run(cmd).1
    }
    fn says(&mut self, line: &str) {
        self.emit.line(line);
    }
}

/// A step for the user's own Flatpak apps, or the admin helper's action for the rest.
fn step(item: &Item, words: &str, title: String, note: String, own: impl Fn(&mut Told, &Item) -> bool + Send + Sync + 'static) -> Fix {
    let fix = if item.kind == Kind::Flatpak && item.place == "--user" {
        let item = item.clone();
        let act = job(move |pc, emit| if own(&mut Told { pc, emit }, &item) { ended::DONE } else { ended::FAILED });
        Fix::own("flatpak-app", title, note, act)
    } else {
        let (action, name) = if item.kind == Kind::Snap { (SNAP, &item.key) } else { (FLATPAK, &item.branch) };
        let (what, more) = words.split_once(' ').unwrap_or((words, ""));
        Fix::admin(format!("{action} {what} {name} {more}").trim_end(), title, note)
    };
    Fix { record: "tool".into(), group: String::new(), ..fix }
}

/// Holds the updates of one app, or lets them through again.
pub fn hold(item: &Item, on: bool) -> Fix {
    let name = &item.name;
    if on {
        let note = tr!(
            "It stays on version {version} until you allow updates again. That also holds back fixes for security holes, so don't leave it like this for long.",
            version = item.version
        );
        return step(item, "hold", tr!("Hold the updates of {name}", name), note, |runs, item| sandboxes::hold(runs, &item.place, &item.branch));
    }
    let note = tr!("It gets the newest version with the next update.");
    step(item, "free", tr!("Allow updates of {name} again", name), note, |runs, item| match sandboxes::let_go(runs, &item.place, &item.branch) {
        Ok(done) => done,
        Err(wide) => {
            runs.emit.line(&still_held(&wide, &item.place));
            false
        }
    })
}

fn still_held(wide: &[String], place: &str) -> String {
    let mask = wide.first().map(String::as_str).unwrap_or_default();
    tr!(
        "It is still held by a rule that also holds other apps: {mask}. To take that away for all of them: {command}",
        mask,
        command = format!("flatpak mask {place} --remove '{mask}'")
    )
}

// ---------- older versions ------------------------------------------------------------

/// A version that it can go back to.
#[derive(Debug, Clone, PartialEq)]
pub struct Older {
    /// What the tool calls it: a commit of Flatpak, or a revision of Snap.
    pub key: String,
    /// "2026-05-01  Update to 1.2"
    pub words: String,
}

/// Err: why there is none, or that it can't be found out.
pub fn older(pc: &Pc, item: &Item) -> Result<Vec<Older>, String> {
    let found = match item.kind {
        Kind::Flatpak => older_flatpaks(pc, item)?,
        Kind::Snap => {
            let (code, said) = ask(pc, &["snap", "list", "--all", &item.key]);
            if code != 0 {
                return Err(not_looked_up(&said));
            }
            older_snaps(&said, &item.key)
        }
        Kind::Package | Kind::Other => vec![],
    };
    if !found.is_empty() {
        return Ok(found);
    }
    Err(match item.kind {
        Kind::Snap => tr!("Snap can only go back to a version that is still on this PC, and there is none of {name}.", name = item.name),
        _ => tr!("The store of {name} doesn't have an older version any more.", name = item.name),
    })
}

fn not_looked_up(said: &str) -> String {
    tr!("The older versions couldn't be looked up: {error}", error = printable(said.trim(), 300))
}

fn older_flatpaks(pc: &Pc, item: &Item) -> Result<Vec<Older>, String> {
    let full = format!("app/{}", item.branch);
    let fact = |what: &str| ask(pc, &["flatpak", "info", &item.place, what, &full]).1.trim().to_string();
    let (origin, now) = (fact("--show-origin"), fact("--show-commit"));
    if origin.is_empty() || !is_commit(&now) {
        return Err(tr!("Flatpak doesn't say where {name} came from.", name = item.name));
    }
    let (code, said) = ask(pc, &["flatpak", "remote-info", "--log", &item.place, &origin, &full]);
    if code != 0 {
        return Err(not_looked_up(&said));
    }
    let all = commits(&said);
    // what is newer than this one isn't older
    let at = all.iter().position(|one| one.key == now);
    let at = at.ok_or_else(|| tr!("The store doesn't know the version that is installed, so nobody can say which ones are older."))?;
    Ok(all.into_iter().skip(at + 1).take(MOST).collect())
}

/// The newest one first, with the facts about it in front, and then the ones before it.
fn commits(said: &str) -> Vec<Older> {
    let mut all: Vec<(String, String, String)> = vec![];
    for line in said.lines() {
        let Some((key, value)) = line.trim().split_once(": ").map(|(key, value)| (key.trim(), value.trim())) else { continue };
        match key {
            "Commit" if is_commit(value) => all.push((value.into(), String::new(), String::new())),
            "Subject" => all.last_mut().into_iter().for_each(|one| one.1 = printable(value, LONG)),
            "Date" => all.last_mut().into_iter().for_each(|one| one.2 = value.get(..10).unwrap_or(value).into()),
            _ => {}
        }
    }
    let words = |subject: String, date: String| if subject.is_empty() { date } else { format!("{date}  {subject}") };
    all.into_iter().map(|(key, subject, date)| Older { key, words: words(subject, date) }).collect()
}

/// Those that are on the disk, but turned off. The newest one first.
fn older_snaps(said: &str, name: &str) -> Vec<Older> {
    let one = |line: &str| {
        let row: Vec<&str> = line.split_whitespace().collect();
        let [key, version, revision, .., notes] = row[..] else { return None };
        let fits = key == name && is_revision(revision) && notes.split(',').any(|n| n == "disabled");
        fits.then(|| Older { key: revision.into(), words: tr!("{version} (revision {revision})", version = printable(version, LONG), revision) })
    };
    let mut all: Vec<Older> = said.lines().skip(1).filter_map(one).collect();
    all.reverse();
    all
}

pub fn back(item: &Item, to: &Older, hold: bool) -> Fix {
    let mut note = vec![format!("  {}", to.words)];
    note.push(match item.kind {
        Kind::Snap => tr!(
            "Snap keeps the settings of each version apart, so what the app has saved since then isn't there in the older one. It comes back with the newer version."
        ),
        _ => tr!("Its settings and data stay as they are. Now and then, an older version can't read what a newer one has written, so back up what matters first."),
    });
    if hold {
        note.push(tr!("Its updates are held after that, also the ones for security holes. You can allow them here again."));
    } else {
        note.push(tr!("The next update brings the newer version back."));
    }
    let words = format!("back {} {}", to.key, if hold { "hold" } else { "free" });
    let to = to.key.clone();
    step(item, &words, tr!("Go back to an older version of {name}", name = item.name), note.join("\n"), move |runs, item| {
        sandboxes::back(runs, &item.place, &item.branch, &to, hold)
    })
}

// ---------- space -----------------------------------------------------------------------

/// What an app takes on the disk, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Room {
    /// Its settings and data, with its cache.
    pub data: u64,
    /// The cache alone.
    pub cache: u64,
    /// Older versions of a Snap app that are still there.
    pub old: u64,
}

fn size(pc: &Pc, folder: &Path) -> u64 {
    all_files(pc, folder).map(|st| on_disk(&st)).sum()
}

/// Reads whole folders, so this can take a moment.
pub fn room(pc: &Pc, item: &Item) -> Room {
    match item.kind {
        Kind::Flatpak => {
            let own = pc.home.join(".var/app").join(&item.key);
            Room { data: size(pc, &own), cache: size(pc, &own.join("cache")), old: 0 }
        }
        Kind::Snap => {
            let data: Vec<PathBuf> = vec![pc.home.join("snap").join(&item.key), pc.path("/var/snap").join(&item.key)];
            let mine = |file: &PathBuf| {
                let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
                name.strip_suffix(".snap")
                    .and_then(|name| name.rsplit_once('_'))
                    .is_some_and(|(name, revision)| name == item.key && is_revision(revision))
            };
            let all: u64 = pc.list("/var/lib/snapd/snaps").iter().filter(|f| mine(f)).filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum();
            Room { data: data.iter().map(|folder| size(pc, folder)).sum(), cache: 0, old: all.saturating_sub(item.size) }
        }
        Kind::Package | Kind::Other => Room::default(),
    }
}

impl Room {
    /// size: of the app itself.
    pub fn words(&self, size: u64) -> String {
        let mut parts = vec![tr!("The app takes {size}", size = human(size))];
        parts.push(if self.cache > 0 {
            tr!("its settings and data {size}, of that {cache} cache", size = human(self.data), cache = human(self.cache))
        } else {
            tr!("its settings and data {size}", size = human(self.data))
        });
        if self.old > 0 {
            parts.push(tr!("older versions {size}", size = human(self.old)));
        }
        parts.join(", ") + "."
    }
}

// ---------- only Snap: the channel, and when it looks for updates ---------------------------

/// Where a Snap app gets its versions from.
#[derive(Debug, Clone, PartialEq)]
pub struct Channel {
    /// "latest/stable"
    pub name: String,
    pub version: String,
    pub now: bool,
}

pub fn channels(pc: &Pc, item: &Item) -> Result<Vec<Channel>, String> {
    let (code, said) = ask(pc, &["snap", "info", "--unicode=never", "--color=never", &item.key]);
    let found = channels_in(&said);
    if code != 0 || found.is_empty() {
        return Err(tr!("The store doesn't say which channels {name} has.", name = item.name));
    }
    Ok(found)
}

fn channels_in(said: &str) -> Vec<Channel> {
    let now = said.lines().find_map(|line| line.strip_prefix("tracking:")).unwrap_or_default().trim();
    let mut found: Vec<Channel> = vec![];
    let below = said.lines().skip_while(|line| line.trim_end() != "channels:").skip(1).take_while(|line| line.starts_with(' '));
    for line in below {
        let Some((name, rest)) = line.trim().split_once(':') else { continue };
        let version = rest.split_whitespace().next().unwrap_or_default();
        // "--": nothing is there. "^": the same as in the one above
        if !is_channel(name) || ["--", "\u{2013}", ""].contains(&version) {
            continue;
        }
        let same = ["^", "\u{2191}"].contains(&version);
        let version = if same { found.last().map(|c| c.version.clone()).unwrap_or_default() } else { printable(version, LONG) };
        found.push(Channel { name: name.into(), version, now: name == now });
    }
    found
}

/// How finished what comes from there is.
pub fn risk(channel: &str) -> String {
    match channel.split('/').nth(1) {
        Some("stable") => tr!("finished versions"),
        Some("candidate") => tr!("almost finished"),
        Some("beta") => tr!("new, with known problems"),
        _ => tr!("built every day, can break at any time"),
    }
}

pub fn switch(item: &Item, to: &Channel) -> Fix {
    let mut note = vec![tr!("It gets the version {version} from there right away, and its updates from now on.", version = to.version)];
    if !to.name.contains("/stable") {
        note.push(tr!("This channel is for testing: {risk}. Back up what matters in this app first.", risk = risk(&to.name)));
    }
    let title = tr!("Switch {name} to the channel {channel}", name = item.name, channel = to.name);
    step(item, &format!("channel {}", to.name), title, note.join("\n"), |_, _| false)
}

/// When Snap looks for updates.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Times {
    /// As Snap writes it, such as "00:00~24:00/4".
    pub timer: String,
    pub last: String,
    pub next: String,
}

impl Times {
    pub fn read(pc: &Pc) -> Times {
        let said = pc.run_for(20.0, ["snap", "refresh", "--time"]).1;
        let get = |key: &str| said.lines().find_map(|line| line.strip_prefix(key)).map(|v| printable(v.trim(), LONG)).unwrap_or_default();
        Times { timer: get("timer:"), last: get("last:"), next: get("next:") }
    }

    /// Which of the presets it is. Nothing: somebody has set something else.
    pub fn preset(&self) -> Option<&'static str> {
        let usual = ["", "00:00~24:00/4", "0:00~24:00/4"].contains(&&self.timer[..]);
        PRESETS.iter().find(|(name, timer)| if usual { *name == "usual" } else { same_time(timer, &self.timer) }).map(|(name, _)| *name)
    }

    pub fn words(&self) -> String {
        let all = [(tr!("last time"), &self.last), (tr!("next time"), &self.next)];
        let known = all.into_iter().filter(|(_, when)| !when.is_empty() && *when != "n/a").map(|(what, when)| format!("{what}: {when}"));
        capital(&known.collect::<Vec<_>>().join(", "))
    }
}

/// "0:00-6:00" and "00:00-06:00" are the same.
fn same_time(one: &str, other: &str) -> bool {
    let plain = |text: &str| text.split(['-', ',']).map(|part| part.trim_start_matches('0').to_string()).collect::<Vec<_>>();
    !one.is_empty() && plain(one) == plain(other)
}

pub fn preset_words(name: &str) -> String {
    match name {
        "night" => tr!("At night, from 0 to 6"),
        "evening" => tr!("In the evening, from 18 to 23"),
        "sunday" => tr!("Only on Sundays, from 8 to 22"),
        _ => tr!("Four times a day, as Snap does by itself"),
    }
}

/// metered: "keep", "wait" or "go".
pub fn set_times(preset: &str, metered: &str) -> Fix {
    let mut note = vec![format!("  {}", preset_words(preset))];
    match metered {
        "wait" => note.push(tr!("  Not over a connection that counts what it transfers, such as a phone's")),
        "go" => note.push(tr!("  Also over a connection that counts what it transfers, such as a phone's")),
        _ => {}
    }
    note.push(tr!("It counts for all Snap apps. Your own updates on the page Check-up are possible at any time. If the PC is off then, Snap makes up for it later."));
    let fix = Fix::admin(format!("{TIMES} {preset} {metered}"), tr!("Change when Snap looks for updates"), note.join("\n"));
    Fix { record: "tool".into(), group: String::new(), ..fix }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const C: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

    fn draw(place: &str) -> Item {
        let item = Item::new(Kind::Flatpak, "org.example.Draw", "Draw".into());
        Item { version: "3.1".into(), place: place.into(), branch: "org.example.Draw/x86_64/stable".into(), ..item }
    }
    fn todo() -> Item {
        Item { version: "5.1".into(), size: 1000, ..Item::new(Kind::Snap, "todo", "To-do".into()) }
    }

    fn log() -> String {
        format!(
            "        ID: org.example.Draw\n   Version: 3.2\n\n    Commit: {A}\n    Parent: {B}\n   Subject: Update to 3.2\n      Date: 2026-12-20 10:00:00 +0000\n   \
             History: \n\n    Commit: {B}\n   Subject: Update to 3.1\n      Date: 2026-11-02 10:00:00 +0000\n\n    Commit: {C}\n   Subject: Update to 3.0: \
             better lines\n      Date: 2026-09-01 10:00:00 +0000\n"
        )
    }

    #[test]
    fn older_versions_of_a_flatpak() {
        let folder = tempfile::tempdir().unwrap();
        let pc = |now: &'static str, code: i32| {
            Pc::pretend(folder.path()).answers(move |cmd| {
                Some(match cmd {
                    ["flatpak", "info", "--system", "--show-origin", "app/org.example.Draw/x86_64/stable"] => (0, "flathub\n".into()),
                    ["flatpak", "info", "--system", "--show-commit", _] => (0, format!("{now}\n")),
                    ["flatpak", "remote-info", "--log", "--system", "flathub", "app/org.example.Draw/x86_64/stable"] if code == 0 => (0, log()),
                    ["flatpak", "remote-info", ..] => (code, "error: no network\n".into()),
                    _ => return None,
                })
            })
        };
        let c = Older { key: C.into(), words: "2026-09-01  Update to 3.0: better lines".into() };
        assert_eq!(older(&pc(B, 0), &draw("--system")), Ok(vec![c.clone()]));
        assert_eq!(older(&pc(A, 0), &draw("--system")).unwrap().len(), 2);
        assert_eq!(older(&pc(C, 0), &draw("--system")), Err("The store of Draw doesn't have an older version any more.".into()));
        let gone = "4444444444444444444444444444444444444444444444444444444444444444";
        assert!(older(&pc(gone, 0), &draw("--system")).unwrap_err().contains("doesn't know the version that is installed"));
        assert_eq!(older(&pc(B, 1), &draw("--system")), Err("The older versions couldn't be looked up: error: no network".into()));
        assert!(older(&pc("?", 0), &draw("--system")).unwrap_err().contains("where Draw came from"));
        // for everyone, that is the administrator's
        let fix = back(&draw("--system"), &c, true);
        assert!(fix.root && fix.id == format!("flatpak-app back org.example.Draw/x86_64/stable {C} hold"), "{}", fix.id);
        assert!(fix.note.starts_with("  2026-09-01  Update to 3.0: better lines\nIts settings") && fix.note.contains("Its updates are held"));
    }

    #[test]
    fn a_snap_whose_versions_cannot_be_looked_up() {
        let folder = tempfile::tempdir().unwrap();
        let pc = |code: i32, said: &'static str| Pc::pretend(folder.path()).programs(&[("snap list --all todo", code, said)]);
        let error = "error: cannot list snaps: cannot communicate with server";
        assert_eq!(older(&pc(1, error), &todo()), Err(format!("The older versions couldn't be looked up: {error}")));
        assert!(older(&pc(0, "Name Version Rev Tracking Publisher Notes\n"), &todo()).unwrap_err().contains("there is none of To-do"));
    }

    #[test]
    fn ones_own_flatpak() {
        let folder = tempfile::tempdir().unwrap();
        let did = Arc::new(Mutex::new(vec![]));
        let log = did.clone();
        let pc = Pc::pretend(folder.path()).answers(move |cmd| {
            match cmd {
                ["flatpak", "mask", "--user"] => return Some((0, "  org.example.*\n".into())),
                ["flatpak", "info", .., "--show-origin", _] => return Some((0, "flathub\n".into())),
                ["flatpak", "info", .., "--show-commit", _] => return Some((0, format!("{C}\n"))),
                ["flatpak", "remote-info", ..] => return Some((0, "Ref: app/org.example.Draw/x86_64/stable\n".into())),
                _ => {}
            }
            log.lock().unwrap().push(cmd.join(" "));
            Some((0, String::new()))
        });
        let mut said: Vec<String> = vec![];
        let mut run = |fix: Fix| {
            assert!(!fix.root);
            fix.job.unwrap()(&pc, &mut said).code
        };
        assert_eq!(run(back(&draw("--user"), &Older { key: C.into(), words: String::new() }, false)), ended::DONE);
        let update = format!("flatpak update --user -y --noninteractive --commit={C} app/org.example.Draw/x86_64/stable");
        assert_eq!(*did.lock().unwrap(), ["flatpak mask --user --remove org.example.*", &update, "flatpak mask --user org.example.*"]);
        assert_eq!(run(hold(&draw("--user"), true)), ended::DONE); // it is already
        assert_eq!(run(hold(&draw("--user"), false)), ended::FAILED);
        assert!(said.last().unwrap().ends_with("To take that away for all of them: flatpak mask --user --remove 'org.example.*'"), "{said:?}");
        let masks = Masks::read(&pc);
        assert!(masks.hold("--user", "org.example.Draw/x86_64/stable") && !masks.hold("--system", "org.other.App/x86_64/stable"));
    }

    #[test]
    fn snaps() {
        let list = "Name  Version  Rev  Tracking  Publisher  Notes\ntodo  4.9  5  latest/stable  someone  disabled\ntodo  5.0  6  latest/stable  someone  \
            disabled,classic\ntodo  5.1  7  latest/stable  someone  classic\n";
        let all = older_snaps(list, "todo");
        assert_eq!(all.iter().map(|o| (&o.key[..], &o.words[..])).collect::<Vec<_>>(), [("6", "5.0 (revision 6)"), ("5", "4.9 (revision 5)")]);
        assert_eq!(back(&todo(), &all[0], false).id, "snap-app back todo 6 free");
        assert_eq!((hold(&todo(), true).id, hold(&todo(), false).id), ("snap-app hold todo".into(), "snap-app free todo".into()));
        let info = "name:      todo\nsummary:   Lists\ndescription: |\n  channels: many\ntracking:     latest/stable\nchannels:\n  latest/stable:    5.1 \
            2026-12-01 (7) 12MB classic\n  latest/candidate: ^\n  latest/beta:      --\n  latest/edge:      5.2-dev 2026-12-20 (9) 12MB -\ninstalled:  5.1 (7) 12MB -\n";
        let found = channels_in(info);
        let short: Vec<(&str, &str, bool)> = found.iter().map(|c| (&c.name[..], &c.version[..], c.now)).collect();
        assert_eq!(short, [("latest/stable", "5.1", true), ("latest/candidate", "5.1", false), ("latest/edge", "5.2-dev", false)]);
        let fix = switch(&todo(), &found[2]);
        assert!(fix.id == "snap-app channel todo latest/edge" && fix.note.contains("for testing: built every day"), "{}", fix.note);
    }

    #[test]
    fn when_snap_looks() {
        let folder = tempfile::tempdir().unwrap();
        let times = |said: &str| Times::read(&Pc::pretend(folder.path()).programs(&[("snap refresh --time", 0, said)]));
        let t = times("timer: 00:00~24:00/4\nlast: today at 07:47 CST\nnext: today at 12:13 CST\n");
        assert_eq!((t.preset(), &t.words()[..]), (Some("usual"), "Last time: today at 07:47 CST, next time: today at 12:13 CST"));
        assert_eq!(times("timer: 0:00-6:00\nlast: n/a\n").preset(), Some("night"));
        assert_eq!(times("timer: 00:00-06:00\nlast: n/a\n").preset(), Some("night"));
        let odd = times("timer: fri,10:00\nlast: n/a\n");
        assert_eq!((odd.preset(), odd.words()), (None, String::new()));
        let fix = set_times("sunday", "wait");
        assert!(fix.id == "snap-times sunday wait" && fix.note.contains("Only on Sundays") && fix.note.contains("Not over a connection"));
    }

    #[test]
    fn space() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        let put = |path: &str, bytes: usize| drop(pc.put(path, "x".repeat(bytes)));
        put("/home/alex/.var/app/org.example.Draw/config/a", 40_000);
        put("/home/alex/.var/app/org.example.Draw/cache/b", 200_000);
        let r = room(&pc, &draw("--user"));
        assert!(r.data >= 240_000 && (200_000..240_000).contains(&r.cache), "{r:?}");
        put("/home/alex/snap/todo/7/a", 9000);
        put("/var/snap/todo/common/b", 9000);
        put("/var/lib/snapd/snaps/todo_7.snap", 1000);
        put("/var/lib/snapd/snaps/todo_6.snap", 700);
        put("/var/lib/snapd/snaps/todo-two_6.snap", 700);
        let r = room(&pc, &todo());
        assert!(r.data >= 18_000 && r.old == 700, "{r:?}");
        assert!(
            Room { data: 2048, cache: 0, old: 1024 }.words(1024).starts_with("The app takes 1 KB, its settings and data 2 KB, older versions 1 KB.")
        );
    }
}
