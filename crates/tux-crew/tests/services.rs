// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The services on the page Task Manager, with a made-up systemd. Starts and stops nothing.

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{Rig, rig_with};
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};

type Fields = BTreeMap<&'static str, String>;

/// What systemd says, and what it was asked.
#[derive(Default)]
struct Systemd {
    asked: Vec<String>,
    system: BTreeMap<String, Fields>,
    own: BTreeMap<String, Fields>,
    broken: bool,
    /// The journal of the system can only be read by the admin helper.
    closed: bool,
}

impl Systemd {
    fn put(&mut self, mine: bool, unit: &str, about: &str, (active, sub, state): (&str, &str, &str), more: &[(&'static str, &str)]) {
        let id = format!("{unit}.service");
        let mut fields: Fields = [("LoadState", "loaded"), ("Type", "simple"), ("WantedBy", "multi-user.target")].map(|(k, v)| (k, v.into())).into();
        let all = [("Id", id.as_str()), ("Description", about), ("ActiveState", active), ("SubState", sub), ("UnitFileState", state)];
        fields.extend(all.iter().chain(more).map(|(k, v)| (*k, v.to_string())));
        if mine { &mut self.own } else { &mut self.system }.insert(id, fields);
    }
    fn set(&mut self, unit: &str, changes: &[(&'static str, &str)]) {
        let id = format!("{unit}.service");
        let one = self.system.get_mut(&id).or(self.own.get_mut(&id)).unwrap();
        one.extend(changes.iter().map(|(k, v)| (*k, v.to_string())));
    }
    fn answer(&mut self, cmd: &[&str]) -> Option<(i32, String)> {
        self.asked.push(cmd.join(" "));
        let text = |fields: &Fields| fields.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("\n");
        match cmd {
            ["systemctl", "--system", "show", ..] if self.broken => Some((1, String::new())),
            ["systemctl", whose, "show", .., what] => {
                let all = if *whose == "--user" { &self.own } else { &self.system };
                let some: Vec<String> = all.iter().filter(|(unit, _)| *what == "*.service" || unit == what).map(|(_, f)| text(f)).collect();
                Some((0, some.join("\n\n")))
            }
            ["systemctl", _, "list-unit-files", ..] => Some((0, "[]".into())),
            ["systemctl", "--user", ..] => Some((0, String::new())),
            ["journalctl", _, unit, ..] => {
                Some(if self.closed || *unit != "backup-nightly.service" { (0, String::new()) } else { (0, LOG.join("\n")) })
            }
            _ => None,
        }
    }
}

const LOG: [&str; 2] =
    ["Dec 22 02:00:01 backup-nightly[4120]: Copying /home/alex/Pictures", "Dec 22 02:00:09 backup-nightly[4120]: The server closed the connection"];
const RUNS: (&str, &str, &str) = ("active", "running", "enabled");
const RESTS: (&str, &str, &str) = ("inactive", "dead", "static");

struct Bench {
    rig: Rig,
    systemd: Arc<Mutex<Systemd>>,
}

fn bench() -> Bench {
    bench_with(|_| {}, 1120.0, 1800.0)
}

fn bench_with(prepare: impl FnOnce(&mut Systemd), wide: f32, high: f32) -> Bench {
    let mut made = Systemd::default();
    made.put(false, "bluetooth", "Bluetooth service", RUNS, &[]);
    made.put(false, "cups", "CUPS Scheduler", RUNS, &[("TriggeredBy", "cups.socket")]);
    made.put(false, "NetworkManager", "Network Manager", RUNS, &[]);
    made.put(
        false,
        "backup-nightly",
        "Copies the photos to the server",
        ("failed", "failed", "enabled"),
        &[("Result", "exit-code"), ("ExecMainCode", "1"), ("ExecMainStatus", "23")],
    );
    made.put(false, "smartd", "Watches the health of the disks", ("inactive", "dead", "enabled"), &[]);
    made.put(false, "sshd", "OpenSSH server", ("inactive", "dead", "disabled"), &[]);
    made.put(false, "packagekit", "PackageKit", RESTS, &[]);
    made.put(false, "nfs-server", "Network file server", ("inactive", "dead", "masked"), &[]);
    made.put(false, "dbus-broker", "D-Bus System Message Bus", RUNS, &[]);
    made.put(true, "pipewire", "Sound and video", RUNS, &[]);
    let again = [("Result", "exit-code"), ("ExecMainCode", "1"), ("ExecMainStatus", "1"), ("NRestarts", "14")];
    made.put(true, "syncthing", "Keeps folders in sync", ("activating", "auto-restart", "enabled"), &again);
    prepare(&mut made);
    let systemd = Arc::new(Mutex::new(made));
    let hears = systemd.clone();
    let rig = rig_with(
        |pc| {
            pc.put("/run/systemd/system/x", "");
            pc.answers(move |cmd| if matches!(cmd[0], "systemctl" | "journalctl") { hears.lock().unwrap().answer(cmd) } else { None })
        },
        wide,
        high,
    );
    Bench { rig, systemd }
}

impl Bench {
    /// The list of services, once it is there.
    fn open() -> Bench {
        let mut bench = bench();
        bench.go();
        bench.until("the services are there", |b| b.row("bluetooth").is_some());
        bench
    }
    fn go(&mut self) {
        self.rig.app().go_to("TASK MANAGER");
        self.rig.frames(3);
        self.rig.press("Services");
    }
    fn until(&mut self, what: &str, test: impl Fn(&Bench) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !test(self) {
            assert!(Instant::now() < end, "still not: {what}. The rows: {:#?}, the output: {}", self.rows(), self.rig.output());
            std::thread::sleep(Duration::from_millis(5));
            self.rig.frames(1);
        }
        self.rig.frames(2);
    }
    fn until_sees(&mut self, text: &str) {
        self.until(text, |b| b.rig.sees(text));
    }
    /// The lines of the list and whether each is chosen, without the headings.
    fn rows(&self) -> Vec<(String, bool)> {
        let all = self.rig.window.query_all_by(|n| n.role() == Role::ListBoxOption);
        let all = all.map(|n| (n.accesskit_node().label().unwrap_or_default(), n.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)));
        all.filter(|(words, _)| words.contains(", ")).collect() // the names of the pages have none
    }
    fn row(&self, name: &str) -> Option<String> {
        self.rows().into_iter().map(|(words, _)| words).find(|words| words.starts_with(&format!("{name}, ")))
    }
    fn chosen(&self) -> Option<String> {
        self.rows().into_iter().find(|(_, chosen)| *chosen).map(|(words, _)| words)
    }
    fn choose(&mut self, name: &str) {
        let row = self.row(name).unwrap_or_else(|| panic!("no {name} among {:#?}", self.rows()));
        // as a screen reader does it: in a narrow window, the middle of the line is out of view
        self.rig.window.get_by_role_and_label(Role::ListBoxOption, &row).click_accesskit();
        self.rig.frames(4);
        assert!(self.chosen().unwrap().starts_with(name));
    }
    /// The box with the reason and the log.
    fn more(&self) -> String {
        let mut all = self.rig.window.query_all_by(|n| n.role() == Role::MultilineTextInput);
        all.next().and_then(|n| n.accesskit_node().value()).unwrap_or_default()
    }
    fn set(&self, how: impl FnOnce(&mut Systemd)) {
        how(&mut self.systemd.lock().unwrap());
    }
    fn did(&self, words: &str) -> bool {
        self.systemd.lock().unwrap().asked.iter().any(|a| a.contains(words))
    }
    fn lists_read(&self) -> usize {
        self.systemd.lock().unwrap().asked.iter().filter(|a| a.starts_with("systemctl --system show") && a.ends_with("*.service")).count()
    }
    /// Everything that was said in the live output, without its line ends, which are where there was no more room.
    fn output(&self) -> String {
        self.rig.output().split_whitespace().collect::<Vec<_>>().join(" ")
    }
    fn usable(&self) -> Vec<&'static str> {
        let all = ["Start", "Stop…", "Force stop…", "Restart…", "Start with the PC", "Don't start with the PC…", "Show log"];
        all.into_iter().filter(|name| self.rig.can_use(name)).collect()
    }
    fn is_first(&self, first: &str, second: &str) -> bool {
        let at = |name: &str| self.rows().iter().position(|(words, _)| words.starts_with(name)).unwrap();
        at(first) < at(second)
    }
}

#[test]
fn nothing_is_read_before_someone_looks_or_after() {
    let mut b = bench();
    b.rig.app().go_to("TASK MANAGER");
    b.rig.frames(10);
    assert_eq!(b.lists_read(), 0, "the programs are shown first");
    b.rig.press("Services");
    b.until("the services are there", |b| b.row("bluetooth").is_some());
    assert_eq!(b.lists_read(), 1);
    b.rig.press("Programs");
    std::thread::sleep(Duration::from_millis(4200));
    b.rig.frames(5);
    assert_eq!(b.lists_read(), 1, "nobody looks at them any more");
}

#[test]
fn failed_ones_come_first() {
    let mut b = Bench::open();
    for (first, second) in [
        ("backup-nightly", "syncthing"),
        ("syncthing", "smartd"),
        ("smartd", "bluetooth"),
        ("bluetooth", "cups"),
        ("pipewire", "nfs-server"),
        ("nfs-server", "sshd"),
    ] {
        assert!(b.is_first(first, second), "{first} before {second} in {:#?}", b.rows());
    }
    for head in ["Failed (2)", "Stopped, although they start with the PC (1)", "Active (5)", "Stopped (3)"] {
        assert!(b.rig.sees(head), "{head}");
    }
    assert_eq!(b.row("backup-nightly").unwrap(), "backup-nightly, Failed, Yes, System, Copies the photos to the server");
    assert_eq!(b.usable(), [""; 0], "no button without a choice");
    b.rig.picture("services");
}

#[test]
fn a_failed_one_says_why_and_starts_without_a_question() {
    let mut b = Bench::open();
    b.choose("backup-nightly");
    b.until("its log is there", |b| b.more().contains("The server closed the connection"));
    assert!(b.more().contains("It ended with error code 23."), "{}", b.more());
    assert_eq!(b.usable(), ["Start", "Don't start with the PC…", "Show log"]);
    b.rig.helper.hold("service start backup-nightly.service");
    b.rig.press("Start");
    b.until("the helper was asked", |b| b.rig.helper.asked() == ["service start backup-nightly.service"]);
    assert!(b.rig.sees("Starting backup-nightly…"));
    assert_eq!(b.usable(), ["Show log"], "one thing at a time");
    b.set(|s| s.set("backup-nightly", &[("ActiveState", "active"), ("SubState", "running"), ("Result", "success")]));
    b.rig.helper.go_on();
    b.until_sees("backup-nightly was started.");
    b.until("it is among the active ones", |b| b.is_first("smartd", "backup-nightly"));
    assert!(b.chosen().unwrap().starts_with("backup-nightly, Running"), "it stays chosen: {:?}", b.chosen());
    assert_eq!(b.more(), "", "and needs no reason any more");
}

#[test]
fn a_warning_before_the_network_goes_off() {
    let mut b = Bench::open();
    b.choose("NetworkManager");
    assert_eq!(b.usable(), ["Stop…", "Force stop…", "Restart…", "Don't start with the PC…", "Show log"]);
    b.rig.press("Stop…");
    b.rig.asks("Stop NetworkManager?");
    let said = b.output();
    for words in [
        "The PC loses its network connection until this runs again.",
        "It stays stopped until something starts it again",
        "It belongs to the system, so this needs your password.",
    ] {
        assert!(said.contains(words), "{words} in {said}");
    }
    b.rig.answer("n");
    b.rig.frames(10);
    assert!(b.rig.helper.asked().is_empty(), "no does nothing");
    b.rig.press("Stop…");
    b.rig.asks("Stop NetworkManager?");
    b.set(|s| s.set("NetworkManager", &[("ActiveState", "inactive"), ("SubState", "dead")]));
    b.rig.answer("y");
    b.until("the helper was asked", |b| b.rig.helper.asked() == ["service stop NetworkManager.service"]);
    b.until_sees("NetworkManager was stopped.");
}

#[test]
fn stopped_at_once() {
    let mut b = Bench::open();
    b.choose("cups");
    b.rig.press("Force stop…");
    b.rig.asks("Force stop cups?");
    let said = b.output();
    for words in ["It ends at once and can't save anything.", "It is started again when something needs it: cups.socket.", "It stays stopped until"] {
        assert!(said.contains(words), "{words} in {said}");
    }
    b.set(|s| s.set("cups", &[("ActiveState", "inactive"), ("SubState", "dead")]));
    b.rig.answer("y");
    b.until_sees("cups was stopped.");
    assert_eq!(b.rig.helper.asked(), ["service kill cups.service"]);
    let past = crew::history::runs(&b.rig.pc);
    assert_eq!((past.len(), past[0].headline.as_str()), (1, "cups was stopped."), "it is in the history");
    // one that something starts again
    b.choose("bluetooth");
    b.rig.press("Force stop…");
    b.rig.asks("Force stop bluetooth?");
    b.rig.answer("y");
    b.until_sees("bluetooth was stopped, but it runs again already: another service or program has started it.");
    // and one that holds the session together
    b.choose("dbus-broker");
    b.rig.press("Force stop…");
    assert!(b.rig.sees("dbus-broker holds the system or your session together."));
}

#[test]
fn the_right_mouse_button() {
    let mut b = Bench::open();
    let row = b.row("cups").unwrap();
    let place = b.rig.window.get_by_role_and_label(Role::ListBoxOption, &row).rect();
    let at = egui::pos2(place.left() + 60.0, place.center().y);
    b.rig.click_with(at, egui::PointerButton::Secondary);
    assert!(b.chosen().unwrap().starts_with("cups, "), "{:?}", b.chosen());
    let offers = |b: &Bench| {
        let all = b.rig.window.query_all_by(|n| n.role() == Role::ListBoxOption);
        all.filter_map(|n| n.accesskit_node().label())
            .filter(|words| ["Show log", "Copy"].contains(&words.as_str()) || words.ends_with('…'))
            .collect::<Vec<_>>()
    };
    assert_eq!(offers(&b), ["Stop…", "Force stop…", "Restart…", "Don't start with the PC…", "Show log", "Copy"]);
    // it is still about the same one when the list has another order meanwhile
    b.set(|s| s.set("backup-nightly", &[("ActiveState", "active"), ("SubState", "running")]));
    b.until("the list is another one", |b| b.is_first("smartd", "backup-nightly"));
    assert_eq!(offers(&b).len(), 6, "the menu is still open");
    b.rig.window.get_by_role_and_label(Role::ListBoxOption, "Force stop…").click();
    b.rig.frames(3);
    b.rig.asks("Force stop cups?");
    assert!(offers(&b).is_empty());
    b.rig.answer("n");
    b.rig.picture_of_menu("services-menu", egui::pos2(260.0, 652.0));
}

#[test]
fn not_with_the_pc_any_more_and_back() {
    let mut b = Bench::open();
    b.choose("bluetooth");
    b.rig.press("Don't start with the PC…");
    b.rig.asks("Don't start bluetooth with the PC any more?");
    assert!(b.output().contains("Bluetooth mice, keyboards and headphones stop working"));
    b.set(|s| s.set("bluetooth", &[("UnitFileState", "disabled")]));
    b.rig.answer("y");
    b.until("the button has turned around", |b| b.rig.can_use("Start with the PC"));
    assert!(b.rig.sees("It still runs now."));
    b.rig.press("Start with the PC");
    b.until("the helper was asked", |b| b.rig.helper.asked() == ["service disable bluetooth.service", "service enable bluetooth.service"]);
}

#[test]
fn one_that_is_gone_leaves_nothing_chosen() {
    let mut b = Bench::open();
    b.choose("cups");
    b.set(|s| drop(s.system.remove("cups.service")));
    b.until("it is gone", |b| b.row("cups").is_none());
    assert_eq!((b.chosen(), b.usable()), (None, vec![]));
}

#[test]
fn starting_what_starts_by_itself_or_lets_others_in() {
    let mut b = Bench::open();
    b.choose("packagekit");
    b.rig.press("Start");
    b.rig.asks("Start packagekit?");
    assert!(b.output().contains("The system starts this by itself when it is needed."));
    b.rig.answer("n");
    b.choose("sshd");
    b.rig.press("Start");
    b.rig.asks("Start sshd?");
    assert!(b.output().contains("others in the same network can try to sign in"));
    b.rig.answer("n");
    b.rig.frames(5);
    assert!(b.rig.helper.asked().is_empty());
}

#[test]
fn blocked_and_vital_ones() {
    let mut b = Bench::open();
    b.choose("nfs-server");
    assert_eq!(b.usable(), ["Show log"]);
    b.choose("dbus-broker");
    b.rig.press("Stop…");
    assert!(b.rig.sees("dbus-broker holds the system or your session together."));
    assert!(b.rig.app().bridge.prompt.question().is_none() && b.rig.helper.asked().is_empty());
}

#[test]
fn the_users_own_ones_need_no_password() {
    let mut b = Bench::open();
    b.choose("pipewire");
    b.rig.press("Restart…");
    b.rig.asks("Restart pipewire?");
    let said = b.output();
    assert!(said.contains("There is no sound until this runs again.") && !said.contains("password"), "{said}");
    b.rig.answer("y");
    b.until_sees("pipewire was restarted.");
    assert!(b.did("systemctl --user restart --no-block -- pipewire.service") && b.rig.helper.asked().is_empty());
}

#[test]
fn nothing_of_the_system_while_a_step_runs() {
    let mut b = Bench::open();
    b.choose("cups");
    b.rig.press("Stop…");
    b.rig.asks("Stop cups?");
    assert!(b.output().contains("It is started again when something needs it: cups.socket."));
    // a step begins while the question is open
    let (sender, waits) = std::sync::mpsc::channel::<()>();
    b.rig.app().bridge.start(
        tux_crew::bridge::How::doing("A long step"),
        move |_| {
            let _ = waits.recv();
        },
        |_, _| {},
    );
    b.rig.answer("y");
    b.until_sees("Another step has started meanwhile, so nothing was changed.");
    b.rig.press("Stop…");
    b.until_sees("Something else is still running.");
    assert!(b.rig.helper.asked().is_empty());
    drop(sender);
    b.rig.idle();
}

#[test]
fn a_log_that_only_the_helper_may_read() {
    let mut b = Bench::open();
    b.set(|s| s.closed = true);
    b.choose("backup-nightly");
    b.until("it says why there is no log", |b| b.more().contains("Its messages can't be read without your password. Press \"Show log\"."));
    assert!(b.rig.helper.asked().is_empty(), "nobody is asked for a password without having pressed something");
    b.rig.helper.say("service log backup-nightly.service", 0, &LOG);
    b.rig.press("Show log");
    b.until("the log is there", |b| b.more().contains("The server closed the connection"));
    assert_eq!(b.rig.helper.asked(), ["service log backup-nightly.service"]);
    // no password, no log. The reason stays
    let mut b = Bench::open();
    b.set(|s| s.closed = true);
    *b.rig.helper.refuses.lock().unwrap() = Some("The password was wrong.".into());
    b.choose("backup-nightly");
    b.until("it says why there is no log", |b| b.more().contains("Show log"));
    b.rig.press("Show log");
    b.until("the error is there", |b| b.more().contains("The password was wrong."));
    assert!(b.more().contains("error code 23"));
}

#[test]
fn what_it_says_when_it_fails() {
    let mut b = Bench::open();
    b.rig.helper.say("service stop cups.service", 1, &["Failed to stop cups.service: Access denied"]);
    b.choose("cups");
    b.rig.press("Stop…");
    b.rig.asks("Stop cups?");
    b.rig.answer("y");
    b.until_sees("cups didn't do that. Failed to stop cups.service: Access denied");
    b.set(|s| s.broken = true);
    b.until_sees("The list couldn't be read: systemd didn't answer.");
    assert!(b.row("bluetooth").is_some(), "what was read before stays");
}

#[test]
fn the_search_and_the_order() {
    let mut b = Bench::open();
    b.rig.press("Name, from low to high");
    assert!(b.is_first("syncthing", "backup-nightly") && b.is_first("pipewire", "bluetooth"), "{:#?}", b.rows());
    let field =
        b.rig.window.query_all_by(|n| n.role() == Role::TextInput).find(|n| n.accesskit_node().label().as_deref() == Some("Find in the list"));
    field.expect("the search field").focus();
    b.rig.frames(2);
    b.rig.window.input_mut().events.push(egui::Event::Text("SYNC".into()));
    b.rig.frames(3);
    let names: Vec<String> = b.rows().into_iter().map(|(words, _)| words.split(", ").next().unwrap().into()).collect();
    assert_eq!(names, ["syncthing"]);
    assert!(!b.rig.sees("Active ("));
}

#[test]
fn in_a_narrow_window() {
    let mut b = bench_with(|_| {}, 480.0, 1800.0);
    b.go();
    b.until("the services are there", |b| b.row("backup-nightly").is_some());
    b.choose("backup-nightly");
    b.until("its log is there", |b| b.more().contains("closed the connection"));
    assert!(b.rig.can_use("Start") && b.rig.can_use("Show log"));
    let wide = b.rig.window.ctx.content_rect().width();
    for name in ["Start", "Stop…", "Force stop…", "Restart…", "Don't start with the PC…", "Show log"] {
        let place = b.rig.window.get_by_role_and_label(Role::Button, name).rect();
        assert!(place.left() >= 0.0 && place.right() <= wide, "{name} is at {place:?}");
    }
}

#[test]
fn without_systemd() {
    let mut rig = rig_with(|pc| pc, 1120.0, 800.0);
    rig.app().go_to("TASK MANAGER");
    rig.frames(3);
    rig.press("Services");
    assert!(rig.sees("The list of services needs systemd, which this system doesn't use."));
}
