// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What can be scheduled, when it is due, and the timer. The made-up PC here also serves the tests of the run and its notes.

use std::cell::RefCell;
use std::sync::{Arc, Mutex};

use super::*;
use crate::pc::Clock;
use crate::system::Pm;
use crate::text::moment;

thread_local! {
    /// These files can't be written, or those in these folders, so many times.
    static FULL: RefCell<(Vec<PathBuf>, usize)> = const { RefCell::new((vec![], 0)) };
}

pub(crate) fn is_full(path: &Path) -> bool {
    FULL.with_borrow_mut(|(places, times)| {
        let full = *times > 0 && places.iter().any(|p| p == path || path.parent() == Some(p));
        *times -= usize::from(full);
        full
    })
}

/// A PC with the app, systemd and a desktop that shows notifications.
pub(crate) struct Bench {
    pub pc: Pc,
    /// The date. It only moves when a test wants that.
    pub calendar: Clock,
    pub clock: Clock,
    said: Arc<Mutex<Said>>,
    _folder: tempfile::TempDir,
}

struct Said {
    /// Everything that was started.
    asked: Vec<String>,
    /// Title and text of each notification.
    notes: Vec<(String, String)>,
    /// So many notifications can't be shown.
    unseen: usize,
    answers: Vec<(String, i32, String)>,
    free: i64,
}

impl Bench {
    pub fn new() -> Bench {
        FULL.set((vec![], 0));
        let folder = tempfile::tempdir().unwrap();
        let (calendar, clock) = (Clock::default(), Clock::default());
        calendar.forward(moment(2026, 12, 17, 15, 0, 0)); // a Thursday
        let said = Arc::new(Mutex::new(Said { asked: vec![], notes: vec![], unseen: 0, answers: vec![], free: 100 }));
        let hears = said.clone();
        let mut pc = Pc::pretend(&fs::canonicalize(folder.path()).unwrap()).answers(move |cmd| {
            let mut said = hears.lock().unwrap();
            let whole = cmd.join(" ");
            if cmd == ["have", cmd[cmd.len() - 1]] || cmd.len() == 1 && cmd[0] != "notify-send" {
                return said.answers.iter().find(|(words, ..)| whole.ends_with(words)).map(|(_, code, out)| (*code, out.clone()));
            }
            said.asked.push(whole.clone());
            if let Some((_, code, out)) = said.answers.iter().rfind(|(words, ..)| whole.contains(words)) {
                return Some((*code, out.clone()));
            }
            Some(match cmd[0] {
                "busctl" => (0, r#"as 1 "body""#.into()),
                "notify-send" if cmd.len() > 4 => {
                    if said.unseen > 0 {
                        said.unseen -= 1;
                        return Some((1, String::new()));
                    }
                    said.notes.push((cmd[cmd.len() - 2].into(), cmd[cmd.len() - 1].into()));
                    (0, String::new())
                }
                "notify-send" | "sync" => (0, String::new()),
                "df" => (0, format!("head\n/dev/sda1 ext4 {} 0 /home", said.free)),
                "systemctl" if cmd.contains(&"is-active") => (3, "inactive".into()),
                "systemctl" => (0, String::new()),
                _ => return None,
            })
        });
        pc.uid = nix::unistd::geteuid().as_raw();
        let pc = pc.with_calendar(&calendar).with_clock(&clock).with_env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/made/up");
        pc.put("/run/systemd/system/x", "");
        pc.put("/proc/uptime", "9999.0 1");
        let mut bench = Bench { pc, calendar, clock, said, _folder: folder };
        bench.started("first");
        bench.app("Tux-Crew");
        bench
    }

    /// Puts the app at this place in the home folder.
    pub fn app(&mut self, place: &str) -> PathBuf {
        let app = self.pc.home.join(place);
        fs::create_dir_all(app.parent().unwrap()).unwrap();
        fs::write(&app, "").unwrap();
        self.pc = self.pc.clone().with_env("APPIMAGE", &app);
        app
    }

    /// When the process of these tests was started. Another time: it isn't the one from before.
    pub fn started(&self, when: &str) {
        let at = if when == "first" { 100 } else { 200 };
        let pid = std::process::id();
        self.pc.put(&format!("/proc/{pid}/stat"), format!("{pid} (x) S 1 1 1 0 0 0 0 0 0 0 1 1 0 0 20 0 1 0 {at} 0"));
    }

    /// What commands with these words in them say.
    pub fn answer(&self, words: &str, code: i32, out: &str) {
        self.said.lock().unwrap().answers.push((words.into(), code, out.into()));
    }

    pub fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.said.lock().unwrap().asked)
    }

    pub fn notes(&self) -> Vec<(String, String)> {
        self.said.lock().unwrap().notes.clone()
    }

    pub fn unseen(&self, times: usize) {
        self.said.lock().unwrap().unseen = times;
    }

    /// So many bytes more are free on the disk.
    pub fn frees(&self) -> impl Fn(i64) + Send + Sync + use<> {
        let said = self.said.clone();
        move |bytes| said.lock().unwrap().free += bytes
    }

    pub fn full(&self, places: &[PathBuf], times: usize) {
        FULL.set((places.to_vec(), times));
    }

    /// Writes the user's plan, for 12:00, and when it ran last.
    pub fn plan(&self, days_ago: f64, often: &[(&str, &str)]) {
        let all: Map<String, Value> = often.iter().map(|(id, word)| (id.to_string(), json!(word))).collect();
        self.put_plan(&json!({"time": "12:00", "weekday": 1, "monthday": 1, "often": all}).to_string());
        self.state(|state| *state = State { last: [Some(self.pc.now() - days_ago * 86400.0); 3], ..State::default() });
    }

    pub fn put_plan(&self, text: &str) {
        keep_private(&mine(&self.pc), text).unwrap();
    }

    pub fn state(&self, change: impl FnOnce(&mut State)) {
        let mut state = State::read(&self.pc);
        change(&mut state);
        state.write(&self.pc).unwrap();
    }

    /// Root's part, as the admin helper writes it. keep: the never-touch list that it knows.
    pub fn root(&self, text: &str) {
        let folder = root_folder(&self.pc);
        fs::create_dir_all(folder.join("results")).unwrap();
        fs::write(folder.join("plan"), text).unwrap();
        fs::write(folder.join("last"), format!("daily {0}\nweekly {0}\nmonthly {0}\n", self.pc.now() as i64)).unwrap();
        self.mark("-");
    }

    pub fn mark(&self, words: &str) {
        let mark: String = Sha256::digest(words).iter().map(|byte| format!("{byte:02x}")).collect();
        fs::write(root_folder(&self.pc).join("keep-mark"), mark + "\n").unwrap();
    }

    fn unit(&self, name: &str) -> PathBuf {
        self.pc.home.join(".config/systemd/user").join(name)
    }

    fn timers(&self) -> Vec<String> {
        crate::pc::in_folder(&self.unit("")).iter().map(|p| p.file_name().unwrap().to_str().unwrap().to_string()).collect()
    }
}

/// daily, weekly or monthly for each step.
fn often(all: &[(&str, &str)]) -> BTreeMap<String, Often> {
    all.iter().map(|(id, word)| (id.to_string(), Often::of(word).unwrap())).collect()
}

fn plan(time: &str, weekday: i64, monthday: i64, all: &[(&str, &str)]) -> Plan {
    Plan::new(time, weekday, monthday, often(all)).unwrap()
}

fn at(text: &str) -> f64 {
    let n: Vec<i32> = text.split(['-', ' ', ':']).map(|n| n.parse().unwrap()).collect();
    moment(n[0], n[1], n[2], n[3], n[4], 0)
}

fn ids(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|n| n.to_string()).collect()
}

fn system(pm: Pm) -> System {
    System { name: "Test".into(), pm, root_fs: "btrfs".into(), ..System::default() }
}

// ---------- when ----------

const WEDNESDAY: i64 = 3;

fn evening() -> Plan {
    plan("20:30", WEDNESDAY, 15, &[("a", "daily"), ("b", "weekly"), ("c", "monthly")])
}

#[test]
fn the_last_time() {
    let now = at("2026-12-22 05:00"); // a Tuesday
    for (often, expected) in [(Often::Daily, "2026-12-21 20:30"), (Often::Weekly, "2026-12-16 20:30"), (Often::Monthly, "2026-12-15 20:30")] {
        assert_eq!(evening().moment(often, now), at(expected));
    }
    assert_eq!(evening().moment(Often::Daily, at("2026-12-22 20:30")), at("2026-12-22 20:30"));
    assert_eq!(evening().moment(Often::Monthly, at("2027-01-14 23:00")), at("2026-12-15 20:30"));
}

#[test]
fn the_next_time() {
    let now = at("2026-12-22 20:30");
    for (often, expected) in [(Often::Daily, "2026-12-23 20:30"), (Often::Weekly, "2026-12-23 20:30"), (Often::Monthly, "2027-01-15 20:30")] {
        assert_eq!(evening().next(often, now), Some(at(expected)));
    }
    assert_eq!(next_run(&evening(), now), Some(at("2026-12-23 20:30")));
    assert_eq!(next_run(&Plan::default(), now), None);
    // every day of the year has a last and a next time
    for day in 0..366 {
        let now = at("2026-01-01 21:00") + f64::from(day) * 86400.0;
        for often in Often::ALL {
            assert!(evening().moment(often, now) > now - 32.0 * 86400.0 && evening().next(often, now).unwrap() < now + 32.0 * 86400.0);
        }
    }
}

#[test]
fn only_a_real_plan_is_used() {
    let bench = Bench::new();
    let good = json!({"time": "09:00", "weekday": 2, "monthday": 3, "often": {"trash": "daily"}});
    let changes = [
        json!({}),
        json!({"time": "24:00"}),
        json!({"time": "9:00"}),
        json!({"time": 9}),
        json!({"weekday": 0}),
        json!({"weekday": true}),
        json!({"monthday": 29}),
        json!({"often": []}),
        json!({"often": {"trash": "hourly"}}),
        json!({"often": {"trash": ["daily"]}}),
        json!({"time": "09:00\nExecStart=x"}),
    ];
    for (n, change) in changes.iter().enumerate() {
        let mut data = good.clone();
        change.as_object().unwrap().iter().for_each(|(key, value)| data[key] = value.clone());
        bench.put_plan(&data.to_string());
        let expected = if n == 0 { plan("09:00", 2, 3, &[("trash", "daily")]) } else { Plan::default() };
        assert_eq!(my_plan(&bench.pc), expected, "{change}");
    }
    bench.put_plan(r#"{"often": {"trash": "daily"}}"#);
    assert_eq!(my_plan(&bench.pc), plan("12:00", 1, 1, &[("trash", "daily")]));
    for text in ["", "[]", "{", "null"] {
        bench.put_plan(text);
        assert_eq!(my_plan(&bench.pc), Plan::default());
    }
}

/// The app doesn't know such a step. What was chosen next to it goes on, and nothing asks about it.
#[test]
fn a_step_that_left_the_app_leaves_the_plan() {
    let bench = Bench::new();
    save(&bench.pc, &plan("12:00", 1, 1, &[("remind", "weekly")])).unwrap();
    bench.put_plan(r#"{"often": {"trash": "daily", "pyenv": "weekly"}}"#);
    look_after(&bench.pc).unwrap();
    assert_eq!((whole_plan(&bench.pc), bench.timers().len()), (plan("12:00", 1, 1, &[("trash", "daily")]), 2));
    bench.put_plan(r#"{"often": {"pyenv": "weekly"}}"#);
    look_after(&bench.pc).unwrap();
    assert_eq!((whole_plan(&bench.pc), bench.timers()), (Plan::default(), vec![])); // a timer without a step would only cost power
}

// ---------- what can be scheduled ----------

/// The list in the source of the admin helper.
fn of_the_helper(name: &str) -> BTreeSet<String> {
    let source = include_str!("../../../crew-helper/src/schedule.rs");
    let (_, rest) = source.split_once(&format!("\nconst {name}: ")).unwrap();
    let (_, rest) = rest.split_once("= [").unwrap();
    rest.split_once("];").unwrap().0.split('"').skip(1).step_by(2).map(String::from).collect()
}

#[test]
fn every_admin_item_is_known_to_the_helper() {
    let mut steps = of_the_helper("STEPS");
    assert!(steps.remove(restore::ID));
    assert_eq!(steps, ids(&ADMIN));
    for pm in [Pm::Dnf, Pm::Apt, Pm::Pacman, Pm::Zypper] {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).answers(|_| Some((0, String::new())));
        let found = items(&pc, &system(pm), &BTreeSet::new()).unwrap();
        let root: BTreeSet<String> = found.iter().filter(|i| i.root).map(|i| i.id.clone()).collect();
        assert!(root.is_subset(&steps), "{:?}", root.difference(&steps));
        assert!(["smart", "upgrade", "firmware", "verify", "scrub"].iter().all(|id| root.contains(*id)));
        // its list of commands is for somebody who reads it
        assert!(pc.have("topgrade") && !found.iter().any(|i| i.id == crate::topgrade::ID));
        assert_eq!(found.iter().map(|i| &i.id).collect::<BTreeSet<_>>().len(), found.len(), "two items with one id");
        assert!(found.iter().filter(|i| i.group != Group::Look).all(|i| i.fix.as_ref().is_some_and(|fix| fix.job.is_some() || i.root)));
        let care: BTreeSet<_> = found.iter().filter(|i| i.group == Group::Care).map(|i| i.id.clone()).collect();
        assert!(care.is_subset(&ids(&["kernels", "unneeded", "firmware"])) && care.contains("firmware"));
        for item in &found {
            assert_eq!(item.group == Group::Care, !item.risk.is_empty(), "{}", item.id);
            assert_eq!(item.group.may_tick_all(), item.risk.is_empty() && !item.permanent());
        }
        // what somebody deleted by mistake can't be brought back: never with "Tick all", and with a yes of its own
        let permanent = |id: &str| found.iter().find(|i| i.id == id).map(|i| (i.permanent(), i.deletes()));
        assert_eq!(permanent("trash"), Some((true, true)));
        assert_eq!(permanent("root-trash").map(|p| p.0), Some(true));
        assert_eq!(permanent("root-files").map(|p| p.0), Some(false));
    }
    assert_eq!(Group::all().count(), 8);
}

/// What an exact copy loses is gone for good, so it isn't ticked together with the others.
#[test]
fn backups_that_delete_for_good_need_care() {
    let bench = Bench::new();
    let of = |gone: &str| {
        let row = format!(
            r#"[{{"id": "1", "name": "Papers", "from": "/x", "kind": "folder", "who": "", "folder": "/y", "gone": "{gone}", "skip": [], "no caches": true}}]"#
        );
        let file = names::config(&bench.pc).join("backups.json");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, row).unwrap();
        let all = items(&bench.pc, &system(Pm::Dnf), &BTreeSet::new()).unwrap();
        all.into_iter().find(|i| i.id == crate::copies::STEP).map(|i| (i.group, i.risk.contains("Papers"), i.group.may_tick_all())).unwrap()
    };
    assert_eq!(of(crate::copies::Gone::Follows.word()), (Group::Care, true, false));
    assert_eq!(of(crate::copies::Gone::Kept.word()), (Group::Upkeep, false, true));
}

/// Copies of game saves only once there is a folder for them.
#[test]
fn game_saves_can_be_scheduled() {
    let bench = Bench::new();
    let of = || {
        let all = items(&bench.pc, &system(Pm::Dnf), &BTreeSet::new()).unwrap();
        all.into_iter().find(|i| i.id == crate::saves::STEP).map(|i| (i.group, i.title.clone(), i.root, i.deletes()))
    };
    assert_eq!(of(), None);
    fs::create_dir_all(bench.pc.home.join("Copies")).unwrap();
    crate::saves::set_place(&bench.pc, &bench.pc.home.join("Copies")).unwrap();
    assert_eq!(of(), Some((Group::Upkeep, "Back up your game saves".into(), false, false)));
}

/// On Arch it only finds missing files, and has words of its own.
#[test]
fn the_file_check_says_what_it_can_find() {
    let bench = Bench::new();
    let note = |pm| {
        let all = items(&bench.pc, &system(pm), &BTreeSet::new()).unwrap();
        all.into_iter().find(|i| i.id == "verify").unwrap().note
    };
    assert!(note(Pm::Pacman).starts_with("Finds missing files.") && note(Pm::Dnf).starts_with("Several minutes."));
}

// ---------- root's part ----------

const ROOT: &str = "user alex\ntime 07:05\nweekday 2\nmonthday 3\nkeep yes\nstep clean monthly\nstep upgrade weekly\n";

/// The helper can't be a part of this program, so this holds on to the texts that it writes and understands.
#[test]
fn the_helper_speaks_the_same_language() {
    let source = include_str!("../../../crew-helper/src/schedule.rs");
    assert!(source.contains(r#""user {user}\ntime {}\nweekday {weekday}\nmonthday {monthday}\nkeep yes\n{steps}""#));
    assert!(source.contains(r#""step {step} {}\n""#) && source.contains(r#""{} {}\n""#));
    assert!(source.contains("/// schedule-set <HH:MM> <weekday 1-7> <day 1-28> <step=daily|weekly|monthly>..."));
    assert!(source.contains(r#"room.settle(&part, &room, "keep-mark")?"#) && source.contains("Sha256::digest(words)"));
    assert!(source.contains(r#"format!("/var/lib/{}", self.app)"#) && source.contains(r#"format!("{}-{}.{kind}", self.app, self.uid)"#));
    assert!(source.contains(r#"room.put("now", "#) && source.contains(r#"room.made_folder("results")"#));
    let actions = include_str!("../../../crew-helper/src/actions.rs");
    for action in ["schedule-set", "schedule-remove", "schedule-now", "schedule-refresh", "unattended", "move-in"] {
        assert!(actions.contains(&format!("Action::new(\"{action}\"")), "{action}");
    }
    let bench = Bench::new();
    assert!(root_folder(&bench.pc).ends_with(format!("var/lib/tux-crew/{}", bench.pc.uid)));
    assert_eq!(root_unit(&bench.pc), format!("tux-crew-{}.service", bench.pc.uid));
    bench.root(ROOT);
    assert_eq!(root_plan(&bench.pc), plan("07:05", 2, 3, &[("upgrade", "weekly"), ("clean", "monthly")]));
    for bad in ["", "time 07:05\n", &ROOT.replace("07:05", "7:05"), &ROOT.replace("weekday 2", "weekday 8")] {
        bench.root(bad);
        assert_eq!(root_plan(&bench.pc), Plan::default(), "{bad}");
    }
}

#[test]
fn what_the_helper_is_asked_for() {
    let bench = Bench::new();
    let settings = Settings::of(&bench.pc);
    let all = [("upgrade", "weekly"), ("trash", "daily"), ("clean", "monthly")];
    let wanted = plan("07:05", 2, 3, &all);
    let ask = |plan: &Plan, root: &[&str]| request(&bench.pc, plan, &ids(root), &system(Pm::Dnf), &settings);
    let both = ["upgrade", "clean"];
    assert_eq!(ask(&wanted, &[]), None);
    assert_eq!(ask(&wanted, &both).unwrap(), "schedule-set 07:05 2 3 clean=monthly upgrade=weekly");
    bench.root(ROOT);
    assert_eq!(ask(&wanted, &both), None); // nothing new: no password
    assert_eq!(ask(&wanted, &[]).unwrap(), "schedule-remove");
    assert!(ask(&plan("07:06", 2, 3, &all), &both).unwrap().starts_with("schedule-set 07:06 "));
    // another never-touch list
    assert!(!old_keep(&bench.pc));
    bench.mark("something");
    assert!(old_keep(&bench.pc) && ask(&wanted, &both).is_some());
    fs::remove_file(root_folder(&bench.pc).join("keep-mark")).unwrap(); // carried over from before, and damaged there
    assert!(old_keep(&bench.pc) && ask(&wanted, &both).is_some());
}

#[test]
fn one_from_before_goes_with_the_next_one() {
    let bench = Bench::new();
    let settings = Settings::of(&bench.pc);
    let ask = |root: &[&str]| {
        request(&bench.pc, &plan("07:05", 2, 3, &[("upgrade", "weekly"), ("clean", "monthly")]), &ids(root), &system(Pm::Dnf), &settings)
    };
    bench.root(ROOT);
    assert!(!waits_to_move(&bench.pc) && ask(&["upgrade", "clean"]).is_none());
    bench.pc.put(&format!("/etc/systemd/system/linux-janitor-{}.timer", bench.pc.uid), "");
    assert!(waits_to_move(&bench.pc) && ask(&["upgrade", "clean"]).is_some()); // the helper removes it on the way
    fs::remove_dir_all(root_folder(&bench.pc)).unwrap();
    assert_eq!((removal(&bench.pc), ask(&[])), (Some("schedule-remove".into()), Some("schedule-remove".into())));
}

/// Without a password, root's part stays where it is. It goes on, so it is shown, and its results count.
#[test]
fn one_from_before_is_in_force_until_it_is_carried_over() {
    let bench = Bench::new();
    let old = bench.pc.path(format!("/var/lib/linux-janitor/{}", bench.pc.uid));
    fs::create_dir_all(&old).unwrap();
    bench.root(ROOT);
    assert!(old.join("plan").exists());
    assert_eq!((whole_plan(&bench.pc).often.len(), root_unit(&bench.pc)), (2, format!("linux-janitor-{}.service", bench.pc.uid)));
    fs::create_dir_all(bench.pc.path(format!("/var/lib/tux-crew/{}", bench.pc.uid))).unwrap();
    assert_eq!(whole_plan(&bench.pc).often.len(), 0);
}

/// A PC that can have restore points.
fn btrfs(bench: &Bench) {
    bench.pc.put("/isroot", "");
    bench.answer("btrfs", 0, "");
}

#[test]
fn a_restore_point_comes_along() {
    let bench = Bench::new();
    btrfs(&bench);
    let settings = Settings::of(&bench.pc);
    let wanted = plan("12:00", 1, 1, &[("upgrade", "weekly"), ("unneeded", "monthly"), ("clean", "daily"), ("check-up", "daily")]);
    let all = ["upgrade", "unneeded", "clean"];
    let ask = |root: &[&str]| request(&bench.pc, &wanted, &ids(root), &system(Pm::Dnf), &settings);
    let words = ask(&all).unwrap();
    assert_eq!(words, "schedule-set 12:00 1 1 clean=daily restore-point=weekly unneeded=monthly upgrade=weekly");
    assert!(!ask(&["clean"]).unwrap().contains(restore::ID));
    let steps: String = words.split(' ').skip(4).map(|word| format!("step {}\n", word.replace('=', " "))).collect();
    bench.root(&format!("user alex\ntime 12:00\nweekday 1\nmonthday 1\nkeep yes\n{steps}"));
    assert_eq!(ask(&all), None);
    assert!(!whole_plan(&bench.pc).often.contains_key(restore::ID));
}

#[test]
fn a_schedule_from_before_there_were_restore_points() {
    let bench = Bench::new();
    btrfs(&bench);
    let settings = Settings::of(&bench.pc);
    let start = "user alex\ntime 12:00\nweekday 1\nmonthday 1\nkeep yes\nstep clean weekly\n";
    for (more, old) in [("", false), ("step upgrade weekly\n", true), ("step upgrade weekly\nstep restore-point weekly\n", false)] {
        bench.root(&format!("{start}{more}"));
        assert_eq!(without_points(&bench.pc, &system(Pm::Dnf), &settings), old, "{more}");
    }
}

/// Next to one from a time when the clock was ahead, every real result would look old.
#[test]
fn a_result_from_a_clock_that_was_ahead() {
    let bench = Bench::new();
    bench.root(ROOT);
    let ahead = bench.pc.now() as i64 + 400 * 86400;
    for name in [&ahead.to_string()[..], "50", "7", "8.part", ".9", "x"] {
        fs::write(root_folder(&bench.pc).join("results").join(name), "").unwrap();
    }
    assert_eq!(results(&bench.pc).iter().map(|(at, _)| *at).collect::<Vec<_>>(), [7, 50]);
}

// ---------- the timer ----------

fn unit_text(bench: &Bench, plan: &Plan, kind: &str) -> String {
    units(&bench.pc, plan).into_iter().find(|(name, _)| *name == format!("tux-crew-schedule.{kind}")).unwrap().1
}

#[test]
fn strange_file_names_reach_the_shell_unchanged() {
    let mut bench = Bench::new();
    let app = bench.app("My $HOME \"apps\" 100% `id` \\n 'é'/Tux Crew");
    let text = unit_text(&bench, &plan("12:00", 1, 1, &[("a", "daily")]), "service");
    let line = text.lines().find_map(|row| row.strip_prefix("ExecStart=")).unwrap();
    // systemd's rules for a quoted word: \x is x, %% is %, $$ is $
    let (mut words, mut word, mut inside) = (vec![], String::new(), false);
    let mut letters = line.chars().chain([' ']);
    while let Some(c) = letters.next() {
        match c {
            '\\' => word.push(letters.next().unwrap()),
            '%' | '$' => {
                assert_eq!(letters.next(), Some(c));
                word.push(c);
            }
            '"' => inside = !inside,
            ' ' if !inside => words.push(std::mem::take(&mut word)),
            c => word.push(c),
        }
    }
    let [sh, option, script, name, path] = &words[..] else { panic!("{words:?}") };
    assert_eq!((&sh[..], &option[..], &name[..], Path::new(path)), ("/bin/sh", "-c", "sh", app.as_path()));
    assert!(script.contains(r#""$1" --scheduled"#));
    assert!(script.contains(" call -- org.freedesktop.Notifications ") && script.contains(r#"notify-send -a "Tux Crew""#));
    let fine = std::process::Command::new("sh").args(["-n", "-c", script]).status().unwrap();
    assert!(fine.success());
}

#[test]
fn the_timer_holds_only_the_times_in_use() {
    let bench = Bench::new();
    let timer = unit_text(&bench, &plan("07:05", 7, 28, &[("a", "weekly"), ("b", "monthly"), ("c", "weekly")]), "timer");
    let times: Vec<&str> = timer.lines().filter(|row| row.contains("Calendar")).collect();
    assert_eq!(times, ["OnCalendar=Sun *-*-* 07:05:00", "OnCalendar=*-*-28 07:05:00"]);
    assert!(timer.contains("Persistent=true")); // what was missed is made up for
    let service = unit_text(&bench, &plan("07:05", 1, 1, &[("upgrade", "weekly")]), "service");
    assert!(service.contains("TimeoutStartSec=infinity")); // the password can take days
}

#[test]
fn the_timer_also_looks_after_signing_in() {
    let bench = Bench::new();
    let after = |id: &str| unit_text(&bench, &plan("07:05", 1, 1, &[(id, "weekly")]), "timer").contains("OnStartupSec=");
    assert!(after("upgrade") && !after("good"));
    bench.root(ROOT); // without a password: root has its own timer
    assert!(!after("upgrade"));
}

#[test]
fn why_there_is_no_schedule() {
    let mut bench = Bench::new();
    assert_eq!(why_not(&bench.pc), None);
    bench.app("two\nlines/Tux-Crew");
    assert!(why_not(&bench.pc).unwrap().contains("a folder's name has a line break"));
    bench.pc = bench.pc.clone().with_env("APPIMAGE", "");
    assert!(why_not(&bench.pc).unwrap().contains("the AppImage itself"));
    fs::remove_dir_all(bench.pc.path("/run/systemd")).unwrap();
    assert!(why_not(&bench.pc).unwrap().contains("need systemd"));
}

#[test]
fn half_a_file_never_replaces_a_whole_one() {
    let bench = Bench::new();
    let kept = bench.unit("tux-crew-schedule.timer/kept"); // a folder with that name can't be replaced
    keep_whole(&kept, "old").unwrap();
    assert!(install(&bench.pc, &plan("12:00", 1, 1, &[("good", "daily")])).is_err());
    assert_eq!(fs::read_to_string(&kept).unwrap(), "old");
    let names = fs::read_dir(bench.unit("")).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap());
    assert!(names.into_iter().all(|name| !name.ends_with(".part")), "nothing half is left behind");
}

/// It is somewhere else when XDG_CONFIG_HOME is set.
#[test]
fn where_the_timer_goes() {
    let bench = Bench::new();
    assert_eq!(unit_dir(&bench.pc), bench.unit(""));
    let home = bench.pc.home.display().to_string();
    let places = format!(
        "/etc/systemd/user.control {home}/set/systemd/user.control {home}/set/systemd/user /etc/systemd/user {home}/.local/share/systemd/user"
    );
    bench.answer("UnitPath", 0, &places);
    assert_eq!(unit_dir(&bench.pc), bench.pc.home.join("set/systemd/user"));
}

#[test]
fn the_timer_can_be_off() {
    let bench = Bench::new();
    for (code, word, on) in [(0, "enabled", true), (1, "disabled", false), (1, "masked", false), (4, "not-found", false), (127, "", true)] {
        bench.answer("is-enabled", code, word);
        assert_eq!(timer_on(&bench.pc), on, "{word}");
    }
}

#[test]
fn saving_and_turning_off() {
    let bench = Bench::new();
    bench.root(ROOT);
    fs::write(root_folder(&bench.pc).join("results/50"), "").unwrap();
    let wanted = plan("07:05", 2, 3, &[("upgrade", "weekly"), ("clean", "monthly"), ("trash", "daily")]);
    assert!(save(&bench.pc, &wanted).unwrap());
    assert_eq!(my_plan(&bench.pc).often, often(&[("trash", "daily")])); // root's part is only in root's plan
    assert_eq!(whole_plan(&bench.pc), wanted);
    let state = State::read(&bench.pc);
    assert_eq!((state.seen, state.last), (50, [Some(bench.pc.now()); 3])); // nothing runs right away
    let timer = fs::read_to_string(bench.unit("tux-crew-schedule.timer")).unwrap();
    assert!(timer.contains("OnCalendar=Tue ") && timer.contains("OnCalendar=*-*-3 ")); // also for telling what root did
    let asked = bench.asked();
    assert!(asked.iter().any(|a| a.ends_with("--user enable tux-crew-schedule.timer")) && asked.iter().any(|a| a.contains("restart")));
    bench.answer("enable", 1, "");
    assert!(!save(&bench.pc, &wanted).unwrap());
    turn_off(&bench.pc).unwrap();
    assert!(!mine(&bench.pc).exists() && !State::file(&bench.pc).exists() && bench.timers().is_empty());
    assert_eq!(whole_plan(&bench.pc).often, often(&[("upgrade", "weekly"), ("clean", "monthly")])); // only the helper can take that away
}

#[test]
fn saving_keeps_what_waits() {
    let bench = Bench::new();
    bench.plan(0.0, &[("good", "daily"), ("upgrade", "daily")]);
    bench.state(|state| state.pending = ids(&["upgrade"]));
    save(&bench.pc, &plan("12:00", 1, 1, &[("good", "daily"), ("upgrade", "weekly")])).unwrap();
    assert_eq!(State::read(&bench.pc).pending, ids(&["upgrade"]));
    save(&bench.pc, &plan("12:00", 1, 1, &[("good", "daily")])).unwrap();
    assert_eq!(State::read(&bench.pc).pending, ids(&[]));
}

#[test]
fn run_now_that_did_not_start_leaves_nothing() {
    let bench = Bench::new();
    bench.answer("start", 1, "");
    assert!(!start_now(&bench.pc) && !now_file(&bench.pc).exists());
    keep_private(&now_file(&bench.pc), "").unwrap();
    save(&bench.pc, &plan("12:00", 1, 1, &[("good", "daily")])).unwrap();
    assert!(!now_file(&bench.pc).exists());
}

#[test]
fn run_now_while_a_run_is_at_work() {
    let bench = Bench::new();
    bench.answer("is-active", 0, "activating");
    assert!(!start_now(&bench.pc) && !now_file(&bench.pc).exists());
    assert!(!bench.asked().iter().any(|a| a.contains(" start ")));
    // the admin part, which was started a moment before, is not in the way
    bench.answer("--user is-active", 3, "inactive");
    assert!(running(&bench.pc) && start_now(&bench.pc) && now_file(&bench.pc).exists());
}

#[test]
fn the_timer_follows_the_app() {
    let mut bench = Bench::new();
    look_after(&bench.pc).unwrap();
    assert!(bench.timers().is_empty()); // nothing without a schedule
    save(&bench.pc, &plan("12:00", 1, 1, &[("remind", "weekly")])).unwrap();
    assert_eq!(bench.timers(), ["tux-crew-schedule.service", "tux-crew-schedule.timer"]);
    bench.asked();
    look_after(&bench.pc).unwrap();
    assert!(!bench.asked().iter().any(|a| a.contains("restart"))); // nothing new
    bench.app("new/place");
    look_after(&bench.pc).unwrap();
    assert!(fs::read_to_string(bench.unit("tux-crew-schedule.service")).unwrap().contains("/new/place"));
    turn_off(&bench.pc).unwrap();
    look_after(&bench.pc).unwrap();
    assert!(bench.timers().is_empty());
}

/// The message after moving the app says how to do that. It must not come back when the app is opened.
#[test]
fn a_timer_that_somebody_turned_off_stays_off() {
    let mut bench = Bench::new();
    save(&bench.pc, &plan("12:00", 1, 1, &[("remind", "weekly")])).unwrap();
    for (state, follows) in [("disabled", true), ("masked", false), ("masked-runtime", false)] {
        bench.answer("is-enabled", 1, state);
        bench.app(&format!("new/{state}"));
        bench.asked();
        look_after(&bench.pc).unwrap();
        assert!(!bench.asked().iter().any(|a| [" enable ", " restart ", " start "].iter().any(|word| a.contains(word))), "{state}");
        let text = fs::read_to_string(bench.unit("tux-crew-schedule.service")).unwrap();
        assert_eq!(text.contains(&format!("/new/{state}")), follows, "{state}");
    }
}

/// Two timers would start two runs, and the old one would look for an app that is gone.
#[test]
fn the_timer_from_before_is_replaced() {
    for (state, starts) in [("enabled", true), ("disabled", false)] {
        let bench = Bench::new();
        bench.answer("is-enabled linux-janitor-schedule.timer", 0, state);
        let old = ["linux-janitor-schedule.timer", "linux-janitor-schedule.service"].map(|name| bench.unit(name));
        old.iter().for_each(|file| keep_whole(file, "x").unwrap());
        look_after(&bench.pc).unwrap();
        assert_eq!(bench.timers().len(), 2); // its schedule hasn't been carried over
        bench.plan(0.0, &[("remind", "weekly")]);
        look_after(&bench.pc).unwrap();
        assert_eq!(bench.timers(), ["tux-crew-schedule.service", "tux-crew-schedule.timer"]);
        let asked = bench.asked();
        assert_eq!(asked.iter().any(|a| a.contains(" enable tux-crew-schedule.timer")), starts);
        assert!(asked.iter().any(|a| a.contains("disable --now linux-janitor-schedule.timer")));
        old.iter().for_each(|file| keep_whole(file, "x").unwrap());
        turn_off(&bench.pc).unwrap();
        assert!(bench.timers().is_empty());
    }
}

/// systemd writes down when a timer last ran, below XDG_DATA_HOME when that is set.
#[test]
fn turning_off_leaves_nothing_of_the_timer() {
    let mut bench = Bench::new();
    bench.pc = bench.pc.clone().with_env("XDG_DATA_HOME", bench.pc.home.join("elsewhere"));
    let stamps = [".local/share", "elsewhere"].map(|folder| bench.pc.home.join(folder).join("systemd/timers/stamp-tux-crew-schedule.timer"));
    stamps.iter().for_each(|stamp| keep_whole(stamp, "").unwrap());
    turn_off(&bench.pc).unwrap();
    assert!(!stamps.iter().any(|stamp| stamp.exists()));
}

#[test]
fn a_run_that_still_waits_goes_on() {
    let bench = Bench::new();
    let started = || {
        resume(&bench.pc);
        bench.asked().iter().any(|a| a.contains("start --no-block tux-crew-schedule.service"))
    };
    bench.plan(0.0, &[("upgrade", "daily")]);
    assert!(!started());
    bench.state(|state| state.pending = ids(&["upgrade", "boot-image"]));
    assert!(started());
    bench.answer("is-active", 0, "activating");
    assert!(!started());
}
