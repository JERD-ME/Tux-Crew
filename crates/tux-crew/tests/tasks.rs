// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Task Manager on a made-up PC: the graphs, the programs and what its buttons do. A made-up PC never ends a real process.

#[path = "common/busy.rs"]
mod busy;
mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{Rig, rig_with};
use crew::admin::Admin;
use crew::pc::Pc;
use crew::traffic::COUNT;
use egui::accesskit::{Role, Toggled};
use egui::{Event, Key, PointerButton, pos2};
use egui_kittest::kittest::{NodeT, Queryable};
use tux_crew::bridge::How;

/// Counts on while a test runs, as the kernel does.
struct Kernel {
    ends: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Kernel {
    fn of(pc: Pc) -> Kernel {
        let ends = Arc::new(AtomicBool::new(false));
        let stop = ends.clone();
        let thread = std::thread::spawn(move || {
            for n in 1.. {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                busy::turn(&pc, n);
                std::thread::sleep(Duration::from_millis(200));
            }
        });
        Kernel { ends, thread: Some(thread) }
    }
    fn stop(&mut self) {
        self.ends.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}
impl Drop for Kernel {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Bench {
    kernel: Kernel,
    rig: Rig,
    systemctl: Arc<Mutex<Vec<String>>>,
}

fn bench(wide: f32, high: f32) -> Bench {
    let systemctl = Arc::new(Mutex::new(vec![]));
    let hears = systemctl.clone();
    let rig = rig_with(
        |pc| {
            busy::make(&pc);
            pc.answers(move |cmd| {
                if cmd[0] != "systemctl" {
                    return None;
                }
                hears.lock().unwrap().push(cmd.join(" "));
                Some((0, String::new()))
            })
        },
        wide,
        high,
    );
    Bench { kernel: Kernel::of(rig.pc.clone()), rig, systemctl }
}

/// The page, once everything is there. High enough for all the lines of the list.
fn open() -> Bench {
    let mut bench = bench(1120.0, 1900.0);
    bench.rig.app().go_to("TASK MANAGER");
    bench.until("two readings", |b| b.row("Firefox (3)").is_some() && b.graph("CPU: ").is_some_and(|g| !g.starts_with("CPU: 0%")));
    bench
}

impl Bench {
    fn until(&mut self, what: &str, test: impl Fn(&Bench) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !test(self) {
            assert!(
                Instant::now() < end,
                "still not: {what}. The rows: {:#?}, the buttons: {:?}, the output: {}",
                self.rows(),
                self.rig.buttons(),
                self.rig.output()
            );
            std::thread::sleep(Duration::from_millis(5));
            self.rig.frames(1);
        }
        self.rig.frames(2);
    }
    fn until_sees(&mut self, text: &str) {
        self.until(text, |b| b.rig.sees(text));
    }
    fn rows(&self) -> Vec<(String, bool)> {
        let all = self.rig.window.query_all_by(|n| n.role() == Role::ListBoxOption);
        let all = all.map(|n| (n.accesskit_node().label().unwrap_or_default(), n.accesskit_node().toggled() == Some(Toggled::True)));
        all.filter(|(words, _)| words.contains(", ")).collect() // the names of the pages have none
    }
    fn row(&self, name: &str) -> Option<String> {
        self.rows().into_iter().map(|(words, _)| words).find(|words| words.starts_with(&format!("{name}, ")))
    }
    fn chosen(&self) -> Option<String> {
        self.rows().into_iter().find(|(_, chosen)| *chosen).map(|(words, _)| words)
    }
    fn names(&self) -> Vec<String> {
        self.rows().into_iter().map(|(words, _)| words.split(", ").next().unwrap().into()).collect()
    }
    fn choose(&mut self, name: &str) {
        let row = self.row(name).unwrap_or_else(|| panic!("no {name} among {:#?}", self.rows()));
        self.rig.window.get_by_role_and_label(Role::ListBoxOption, &row).click();
        self.rig.frames(4);
        assert!(self.chosen().unwrap().starts_with(name));
    }
    fn search(&mut self, text: &str) {
        let mut all = self.rig.window.query_all_by(|n| n.role() == Role::TextInput && n.label().as_deref() == Some("Find in the list"));
        all.next().expect("the search field").focus();
        drop(all);
        self.rig.frames(2);
        self.rig.window.input_mut().events.push(Event::Text(text.into()));
        self.rig.frames(3);
    }
    /// What a screen reader says about a graph of the first look.
    fn graph(&self, name: &str) -> Option<String> {
        self.rig.buttons().into_iter().find(|words| words.starts_with(name))
    }
    fn open_part(&mut self, name: &str) {
        let graph = self.graph(name).unwrap_or_else(|| panic!("no {name} among {:?}", self.rig.buttons()));
        self.rig.press(&graph);
        assert!(self.rig.can_use("All graphs"));
    }
    /// The part that is open.
    fn part(&self) -> Option<String> {
        let mut all = self.rig.window.query_all_by(|n| n.role() == Role::ComboBox && n.label().as_deref() == Some("Parts"));
        all.next().and_then(|n| n.accesskit_node().value())
    }
    fn output(&self) -> String {
        self.rig.output().split_whitespace().collect::<Vec<_>>().join(" ")
    }
    fn usable(&self) -> Vec<&'static str> {
        ["Close…", "Force stop…", "Restart…"].into_iter().filter(|name| self.rig.can_use(name)).collect()
    }
    fn end(&mut self, pids: &[i32]) {
        self.kernel.stop();
        for pid in pids {
            std::fs::remove_dir_all(self.rig.pc.path(format!("/proc/{pid}"))).unwrap();
        }
    }
    fn asked_for_energy(&self) -> usize {
        self.rig.helper.asked().iter().filter(|a| *a == "energy").count()
    }
}

#[test]
fn the_list_is_read_while_the_page_is_open() {
    let mut b = bench(1120.0, 1900.0);
    std::thread::sleep(Duration::from_millis(300));
    b.rig.frames(5);
    b.rig.app().go_to("TASK MANAGER");
    b.rig.frames(1);
    assert!(b.rows().is_empty() && b.graph("CPU: ").is_none());
    b.until("the programs are there", |b| b.row("Text Editor").is_some());
    b.rig.app().go_to("CHECK-UP");
    b.rig.frames(3);
    b.end(&[4003]);
    std::thread::sleep(Duration::from_millis(2500));
    b.rig.frames(5);
    // what is there at first is the list from before. On a busy PC, the new one can be there in the same moment
    b.rig.app().go_to("TASK MANAGER");
    b.until("it is read again", |b| b.row("Text Editor").is_none());
}

#[test]
fn programs_and_what_they_need() {
    let mut b = open();
    for head in ["Apps (3)", "Background, your account (3)", "System (6)"] {
        b.until_sees(head);
    }
    let editor = b.row("Text Editor").unwrap();
    assert_eq!(editor, "Text Editor, 0.0%, 88.0 MB, 4003");
    assert!(b.row("Notes (2)").unwrap().ends_with("Flatpak"));
    assert!(b.row("Firefox (3)").unwrap().contains("1.1 GB"));
    assert_eq!(b.usable(), [""; 0], "no button without a choice");
    b.choose("Text Editor");
    b.until_sees("Runs for 26 h");
    assert!(b.rig.sees("/usr/bin/gnome-text-edit --sample"));
    assert_eq!(b.usable(), ["Close…", "Force stop…", "Restart…"]);
    // it stays chosen while the list is read again
    std::thread::sleep(Duration::from_millis(2200));
    b.rig.frames(5);
    assert!(b.chosen().unwrap().starts_with("Text Editor"));
    b.end(&[4003]);
    b.until("it has ended", |b| b.row("Text Editor").is_none());
    assert_eq!((b.chosen(), b.usable()), (None, vec![]), "the one next to it must not get the next click");
}

#[test]
fn one_process_of_a_program() {
    let mut b = open();
    b.choose("Firefox (3)");
    b.rig.key(Key::ArrowRight);
    b.until("it is unfolded", |b| b.row("RDD Process").is_some());
    b.choose("RDD Process");
    b.rig.press("Restart…");
    b.until_sees("This is one process of Firefox. Choose Firefox itself to restart it.");
    b.rig.press("Close…");
    b.rig.asks("Close RDD Process (PID 4002, Firefox)?");
    b.rig.answer("n");
    b.choose("Firefox (3)");
    b.rig.key(Key::ArrowLeft);
    b.until("it is folded", |b| b.row("RDD Process").is_none());
    // what a filter hides isn't chosen any more
    b.search("notes");
    b.until("only one is left", |b| b.row("Firefox (3)").is_none() && b.row("Notes (2)").is_some());
    assert_eq!((b.chosen(), b.usable()), (None, vec![]));
}

#[test]
fn what_is_asked_before_a_program_ends() {
    let mut b = open();
    b.choose("Firefox (3)");
    b.rig.press("Force stop…");
    b.rig.asks("Force stop Firefox?");
    let said = b.output();
    for words in ["It ends at once and can't save anything.", "3 processes: Isolated Web Co, RDD Process, firefox."] {
        assert!(said.contains(words), "{words} in {said}");
    }
    assert!(!said.contains("password"), "{said}");
    b.rig.answer("n");
    b.rig.press("Close…");
    b.rig.asks("Close Firefox?");
    assert!(b.output().contains("Some programs close without asking about unsaved work."));
    b.rig.answer("n");
    b.rig.press("Restart…");
    b.until_sees("Firefox can't be restarted from here. It doesn't say how it was started");
    assert!(b.rig.helper.asked().is_empty());
    // what can't be done is said
    b.rig.press("Close…");
    b.rig.asks("Close Firefox?");
    b.rig.answer("y");
    b.until_sees("a made-up PC has no processes to end");
    assert_eq!(b.usable(), ["Close…", "Force stop…", "Restart…"]);
}

#[test]
fn a_service_of_the_system() {
    let mut b = open();
    b.choose("cups");
    b.rig.press("Close…");
    b.rig.asks("Close cups?");
    let said = b.output();
    for words in [
        "The service stops until something starts it again. If it starts with the PC, that is at the next start at the latest.",
        "It isn't yours, so this needs your password.",
    ] {
        assert!(said.contains(words), "{words} in {said}");
    }
    b.rig.answer("y");
    b.until_sees("cups was closed.");
    b.rig.press("Force stop…");
    b.rig.asks("Force stop cups?");
    b.rig.answer("y");
    b.until_sees("cups was stopped.");
    b.rig.helper.say("service restart cups.service", 1, &["It didn't want to."]);
    b.rig.press("Restart…");
    b.rig.asks("Restart cups?");
    b.rig.answer("y");
    b.until_sees("It didn't want to.");
    assert_eq!(b.rig.helper.asked(), ["service stop cups.service", "service kill cups.service", "service restart cups.service"]);
}

#[test]
fn a_service_of_the_user_needs_no_password() {
    let mut b = open();
    b.choose("pipewire");
    b.rig.press("Close…");
    b.rig.asks("Close pipewire?");
    assert!(!b.output().contains("password"));
    b.rig.answer("y");
    b.until_sees("pipewire was closed.");
    assert!(b.systemctl.lock().unwrap().contains(&"systemctl --user stop -- pipewire.service".into()) && b.rig.helper.asked().is_empty());
}

#[test]
fn vital_ones_and_warnings() {
    let mut b = open();
    b.choose("systemd-journald");
    b.rig.press("Force stop…");
    b.until_sees("holds the system or your session together.");
    b.choose("NetworkManager");
    b.rig.press("Close…");
    b.rig.asks("Close NetworkManager?");
    assert!(b.output().contains("The PC loses its network connection until this runs again."));
    b.rig.answer("n");
    b.rig.frames(5);
    // the same warnings as on the page Services
    for (name, words) in [("firewalld", "The PC has no firewall until this runs again."), ("sshd", "Nobody can sign in to this PC over SSH")] {
        b.choose(name);
        b.rig.press("Close…");
        b.rig.asks(&format!("Close {name}?"));
        assert!(b.output().contains(words) && b.rig.warned(words), "{}", b.output());
        b.rig.answer("n");
        b.rig.frames(5);
    }
    b.rig.frames(5);
    assert!(b.rig.helper.asked().is_empty());
}

#[test]
fn nothing_with_the_password_while_a_step_runs() {
    let mut b = open();
    b.choose("cups");
    b.rig.press("Close…");
    b.rig.asks("Close cups?");
    let (sender, waits) = std::sync::mpsc::channel::<()>();
    b.rig.app().bridge.start(
        How::doing("A long step"),
        move |_| {
            let _ = waits.recv();
        },
        |_, _| {},
    );
    b.rig.answer("y");
    b.until_sees("Another step has started meanwhile, so nothing was changed.");
    b.rig.press("Close…");
    b.until_sees("Something else is still running.");
    assert!(b.rig.helper.asked().is_empty());
    drop(sender);
    b.rig.idle();
}

/// A service that was stopped has to be started again, also when the window is closed meanwhile.
#[test]
fn what_was_begun_is_finished_before_the_end() {
    let mut b = open();
    b.choose("cups");
    b.rig.helper.hold("service restart cups.service");
    b.rig.press("Restart…");
    b.rig.asks("Restart cups?");
    b.rig.answer("y");
    b.until("it has begun", |b| b.rig.helper.asked() == ["service restart cups.service"]);
    assert!(b.rig.sees("Restarting cups…") && b.usable().is_empty(), "one thing at a time");
    let app = b.rig.app();
    app.pages.finish(&mut app.bridge);
    std::thread::sleep(Duration::from_millis(100));
    assert!(app.bridge.is_unfinished(), "the app waits for it");
    b.rig.helper.go_on();
    b.rig.until("it is done", |app| !app.bridge.is_unfinished());
}

#[test]
fn the_order_of_the_list() {
    let mut b = open();
    let first = |b: &Bench| b.names().into_iter().take(3).collect::<Vec<_>>();
    assert_eq!(first(&b), ["Firefox (3)", "Notes (2)", "Text Editor"], "by the processor");
    b.rig.press("Name");
    assert_eq!(first(&b), ["Firefox (3)", "Notes (2)", "Text Editor"]);
    b.rig.press("Name, from low to high");
    assert_eq!(first(&b), ["Text Editor", "Notes (2)", "Firefox (3)"]);
    b.rig.press("Memory");
    assert_eq!(first(&b), ["Firefox (3)", "Notes (2)", "Text Editor"], "the highest first");
    b.rig.press("GPU");
    assert!(b.rig.can_use("GPU, from high to low"));
    // the card is gone, and its column with it: nobody would see why the list has this order
    b.kernel.stop();
    for gone in ["/sys/class/drm", "/proc/4000/fdinfo", "/proc/4001/fdinfo", "/proc/4006/fdinfo"] {
        std::fs::remove_dir_all(b.rig.pc.path(gone)).unwrap();
    }
    std::fs::remove_dir_all(b.rig.pc.path(format!("/sys/bus/pci/devices/{}", busy::CARD))).unwrap();
    b.until("the column is gone", |b| b.rig.can_use("CPU, from high to low"));
    assert!(!b.rig.buttons().iter().any(|name| name.starts_with("GPU")), "{:?}", b.rig.buttons());
}

#[test]
fn a_line_keeps_its_place_for_a_moment() {
    let mut b = open();
    let pace = |b: &Bench| {
        let mut all = b.rig.window.query_all_by(|n| n.role() == Role::ComboBox && n.label().as_deref() == Some("How often the numbers change"));
        all.next().and_then(|n| n.accesskit_node().value())
    };
    assert_eq!(pace(&b).as_deref(), Some("Twice a second"));
    b.rig.window.get_by_role_and_label(Role::ComboBox, "How often the numbers change").click();
    b.rig.frames(4);
    b.rig.choose("4 times a second");
    assert_eq!(pace(&b).as_deref(), Some("4 times a second"));
    assert_eq!(b.rig.app().bridge.settings.get("task-manager-pace").as_deref(), Some("0.25"), "also after the next start");
    // the numbers change in that time, and the order only every two seconds
    let cpu = |b: &Bench| b.graph("CPU: ").unwrap();
    let (begun, mut last, mut changes) = (Instant::now(), cpu(&b), 0);
    let mut orders = vec![b.names()];
    while begun.elapsed() < Duration::from_millis(3000) {
        std::thread::sleep(Duration::from_millis(5));
        b.rig.frames(1);
        let now = cpu(&b);
        changes += usize::from(now != last);
        last = now;
        let names = b.names();
        if orders.last() != Some(&names) {
            orders.push(names);
        }
    }
    assert!(changes >= 6, "{changes} in 3 seconds");
    assert!(orders.len() <= 3, "{orders:#?}");
}

#[test]
fn the_search() {
    let mut b = open();
    b.search("Isolated");
    assert_eq!(b.names(), ["Firefox (3)"], "also by the names of its processes");
    assert!(!b.rig.sees("System ("));
}

#[test]
fn a_graph_for_each_part() {
    let mut b = open();
    b.rig.picture_later("tasks", 125);
    b.until("the graphs have their own words again", |b| b.graph("Memory: 39%").is_some());
    for name in ["CPU: ", "Memory: 39%", "GPU: ", "Disk: ", "Network: ", "Swap: 4%"] {
        assert!(b.graph(name).is_some(), "{name} among {:?}", b.rig.buttons());
    }
    b.open_part("Memory: ");
    assert_eq!(b.part().as_deref(), Some("Memory: 31.2 GB"));
    assert!(b.rig.sees("Cached files") && !b.rig.can_use("Each thread"));
    b.rig.press("All graphs");
    b.open_part("Swap: ");
    assert_eq!(b.part().as_deref(), Some("Swap: 8.0 GB"));
    assert!(b.rig.sees("293.0 MB of 8.0 GB, in the memory, but compressed") && b.rig.sees("Allocated"));
    b.rig.press("All graphs");
    b.open_part("CPU: ");
    assert!(b.part().unwrap().starts_with("CPU: AMD Ryzen 9 5900XT"));
    b.rig.press("Each thread");
    b.until_sees("Thread 31");
    b.rig.press("Each thread");
    b.rig.key(Key::Escape);
    b.rig.frames(3);
    assert!(b.part().is_none() && b.graph("CPU: ").is_some(), "Escape leads back");
    // with the keyboard, too: the graph that was pressed has the focus again
    b.rig.key(Key::Enter);
    b.rig.frames(3);
    assert!(b.part().unwrap().starts_with("CPU: "));
}

/// Blue, orange, red, green, purple and yellow.
#[test]
fn the_graphs_have_their_colours() {
    use crew::loads::Kind;
    let mut b = open();
    b.until("more readings", |b| b.graph("Network: ").is_some());
    let named = [Kind::Cpu, Kind::Memory, Kind::Gpu, Kind::Disk, Kind::Network, Kind::Swap];
    let plain = b.rig.stage("20", 1120.0, 800.0);
    let look = tux_crew::look::of_context(&plain.ctx);
    let colours = named.map(|kind| look.graph(Some(kind)));
    let edges = colours.map(|c| plain.dots_of(look.shades.raised.lerp_to_gamma(c, 0.7)));
    assert!(edges.iter().all(|dots| *dots > 200), "a frame in each colour: {edges:?}");
    b.open_part("Memory: ");
    let plain = b.rig.stage("20", 1120.0, 800.0);
    assert!(plain.dots_of(colours[1]) > 200 && colours.iter().all(|c| *c == colours[1] || plain.dots_of(*c) == 0), "only orange there");
}

/// How much there is counts, too, and a PC without swap space says so instead of showing an empty graph.
#[test]
fn swap_space_comes_and_goes() {
    let mut b = open();
    let at = |b: &Bench, name: &str| b.graph(name).and_then(|name| b.rig.buttons().iter().position(|n| *n == name));
    b.until("more readings", |b| b.graph("Swap: ").is_some());
    assert_eq!(at(&b, "Swap: "), at(&b, "Network: ").map(|n| n + 1), "right of the network");
    assert!(b.graph("Swap: ").unwrap().contains("used 293.0 MB allocated 8.0 GB"));
    let info = |whole: &str| format!("MemTotal: 32700000 kB\nMemAvailable: 20000000 kB\nSwapTotal: {whole} kB\nSwapFree: {whole} kB\n");
    b.rig.pc.put("/proc/meminfo", info("16777216"));
    b.until("there is more now", |b| b.graph("Swap: ").is_some_and(|g| g.contains("allocated 16.0 GB")));
    b.rig.pc.put("/proc/meminfo", info("0"));
    b.until("there is none now", |b| b.graph("Swap: ").is_some_and(|g| g == "Swap: This PC has no swap space."));
    b.rig.picture("tasks-no-swap");
}

#[test]
fn facts_belong_to_the_part_that_is_open() {
    let mut b = open();
    b.open_part("GPU: ");
    b.until_sees("amdgpu");
    b.rig.press("All graphs");
    b.open_part("Disk: ");
    b.until_sees("SSD (NVMe)");
    assert!(!b.rig.sees("amdgpu"));
    b.rig.press("All graphs");
    b.open_part("Network: ");
    std::fs::remove_dir_all(b.rig.pc.path("/sys/class/net")).unwrap();
    b.kernel.stop();
    let _ = std::fs::remove_dir_all(b.rig.pc.path("/sys/class/net"));
    b.until("a part that is gone leads back", |b| b.part().is_none());
    assert!(b.graph("Disk: ").is_some() && b.graph("Network: ").is_none());
}

/// Reading the energy meter needs the admin helper. Nobody is asked for a password for that, and nothing waits for it.
#[test]
fn the_energy_meter() {
    let mut b = open();
    b.open_part("CPU: ");
    b.until_sees("needs the password, see System info");
    assert_eq!(b.asked_for_energy(), 0);
    b.rig.helper.say("energy", 0, &["package-0 1000000"]);
    b.rig.helper.started.store(true, Ordering::SeqCst);
    b.until("the helper is there, so it is asked", |b| b.asked_for_energy() > 0);
    let (sender, waits) = std::sync::mpsc::channel::<()>();
    b.rig.app().bridge.start(
        How::doing("A long step"),
        move |_| {
            let _ = waits.recv();
        },
        |_, _| {},
    );
    b.rig.frames(2);
    std::thread::sleep(Duration::from_millis(500)); // the reading that is on its way
    b.rig.frames(2);
    let before = b.asked_for_energy();
    std::thread::sleep(Duration::from_millis(2300));
    b.rig.frames(3);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(b.asked_for_energy(), before, "not while a step runs");
    assert!(!b.rig.sees("needs the password"), "it was given");
    drop(sender);
    b.rig.idle();
}

#[test]
fn the_gap_can_be_moved() {
    let mut b = open();
    let top = |b: &Bench| b.rig.window.get_by_role_and_label(Role::Button, "Programs").rect().top();
    let (before, x) = (top(&b), 700.0);
    let press = |pressed, y| Event::PointerButton { pos: pos2(x, y), button: PointerButton::Primary, pressed, modifiers: Default::default() };
    for events in [
        vec![Event::PointerMoved(pos2(x, before - 5.0))],
        vec![press(true, before - 5.0)],
        vec![Event::PointerMoved(pos2(x, before - 105.0))],
        vec![Event::PointerMoved(pos2(x, before - 205.0))],
        vec![press(false, before - 205.0)],
        vec![],
    ] {
        b.rig.window.input_mut().events.extend(events);
        b.rig.frames(1);
    }
    assert!((before - top(&b) - 200.0).abs() < 8.0, "from {before} to {}", top(&b));
}

#[test]
fn in_a_narrow_window() {
    let mut b = bench(480.0, 900.0);
    b.rig.app().go_to("TASK MANAGER");
    b.until("the graphs are there", |b| b.graph("CPU: ").is_some());
    let inside = |b: &Bench, names: &[String]| {
        for name in names {
            let place = b.rig.window.get_by_role_and_label(Role::Button, name).rect();
            assert!(place.left() >= 0.0 && place.right() <= 480.0, "{name} is at {place:?}");
        }
    };
    let graphs: Vec<String> = ["CPU: ", "Memory: ", "GPU: "].iter().map(|n| b.graph(n).unwrap()).collect();
    inside(&b, &graphs);
    inside(&b, &["Close…", "Force stop…", "Restart…", "Programs", "Services"].map(String::from));
    b.open_part("CPU: ");
    inside(&b, &["All graphs".into()]);
}

/// A game of Steam in the unit that Steam makes for it, as three programs of Wine.
fn with_a_game(pc: &Pc) {
    let steam = pc.home.join(".local/share/Steam");
    let put = |file: &str, data: &[u8]| {
        std::fs::create_dir_all(steam.join(file).parent().unwrap()).unwrap();
        std::fs::write(steam.join(file), data).unwrap();
    };
    put("steamapps/appmanifest_1091500.acf", b"\"AppState\"\n{\n\t\"appid\"\t\t\"1091500\"\n\t\"name\"\t\t\"Neon Town\"\n}\n");
    let photo: Vec<u8> = include_str!("../src/image.txt").split_whitespace().map(|n| u8::from_str_radix(n, 16).unwrap()).collect();
    put("appcache/librarycache/1091500/0123456789abcdef0123456789abcdef01234567.jpg", &photo);
    for (pid, name, mb) in [(4100, "reaper", 2), (4101, "wineserver", 30), (4102, "NeonTown.exe", 5400)] {
        let uid = pc.uid;
        for (file, text) in [
            ("stat", format!("{pid} ({name}) S 1 {pid} {pid} 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 {}\n", 500 + pid)),
            ("status", format!("Name:\t{name}\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\nVmSwap:\t0 kB\n")),
            ("cgroup", format!("0::/user.slice/user-{uid}.slice/user@{uid}.service/app.slice/app-steam-app1091500-4100.scope\n")),
            ("statm", format!("0 {} 0 0 0 0 0\n", mb * 256)),
            ("cmdline", format!("/usr/bin/{name}\0")),
        ] {
            pc.put(&format!("/proc/{pid}/{file}"), text);
        }
    }
}

#[test]
fn games_and_apps_with_their_names_and_pictures() {
    let mut b = bench(1120.0, 1900.0);
    with_a_game(&b.rig.pc);
    b.rig.app().go_to("TASK MANAGER");
    b.until("the game", |b| b.row("Neon Town (3)").is_some());
    assert!(!b.names().iter().any(|name| name.contains("1091500")), "{:?}", b.names());
    b.until("the pictures", |b| {
        let icons = &b.rig.window.state().pages.tasks.icons;
        ["org.mozilla.firefox", "org.gnome.TextEditor"].iter().all(|name| icons.has(name))
    });
    b.rig.picture("tasks-with-icons");
}

/// The helper is there already, so nothing asks for the password, and the answer to that can't say it.
#[test]
fn a_kernel_that_does_not_let_it_count() {
    let mut b = open();
    b.rig.helper.started.store(true, Ordering::SeqCst);
    b.rig.helper.say(COUNT, crew::step::ended::FAILED, &["Linux doesn't let this look at the network: no such thing"]);
    b.rig.press("Network use…");
    b.until_sees("Linux doesn't let this look at the network: no such thing");
    assert!(b.rig.can_use("Network use…") && !b.rig.sees("Counting what each program sends and receives…"));
}

/// The helper counts on in the background: 3 MB/s for the browser, 20 kB/s for the editor, and 1 MB/s that is of no program.
fn wires(b: &Bench) -> Kernel {
    let started = |pid| crew::tasks::read_stat(&b.rig.pc, pid).unwrap().started;
    let (firefox, editor) = (started(4001), started(4003));
    let (helper, ends) = (b.rig.helper.clone(), Arc::new(AtomicBool::new(false)));
    let stop = ends.clone();
    let begun = Instant::now();
    let say = move || {
        let ms = begun.elapsed().as_millis() as u64;
        let first = format!("counted 5000 {} 0 {} 0", 5000 + ms, ms * 1000);
        let (web, text) = (format!("4001 {firefox} {} {}", ms * 2900, ms * 100), format!("4003 {editor} {} 0", ms * 20));
        helper.say(COUNT, 0, &[&first, &web, &text]);
    };
    say();
    let thread = std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            say();
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    Kernel { ends, thread: Some(thread) }
}

#[test]
fn what_each_program_sends_and_receives() {
    let mut b = open();
    let _wires = wires(&b);
    let asked = |b: &Bench| b.rig.helper.asked().iter().filter(|a| *a == COUNT).count();
    std::thread::sleep(Duration::from_millis(600));
    b.rig.frames(3);
    assert_eq!(asked(&b), 0, "nobody wanted to know");
    assert_eq!(b.row("Text Editor").unwrap(), "Text Editor, 0.0%, 88.0 MB, 4003");
    b.rig.press("Network use…");
    b.until("the browser", |b| b.row("Firefox (3)").is_some_and(|row| row.contains(", 3.0 MB/s")));
    assert_eq!(b.row("Text Editor").unwrap(), "Text Editor, 0.0%, 88.0 MB, 0.02 MB/s, 4003");
    assert!(b.rig.helper.running() && b.rig.can_use("Network use"));
    b.until_sees("a VPN: 1.0 MB/s.");
    b.choose("Firefox (3)");
    b.until_sees("received and");
    b.rig.picture("network-use");
    // sorted by it, the one with the most is on top, and stays there while nothing is counted
    b.rig.press("Network");
    b.until("in order", |b| b.names().iter().take(2).eq(["Firefox (3)", "Text Editor"].iter()));
    let (sender, waits) = std::sync::mpsc::channel::<()>();
    b.rig.app().bridge.start(How::doing("A long step"), move |_| waits.recv().is_err(), |_, _| {});
    b.until_sees("isn't read while a step runs");
    assert!(!b.row("Text Editor").unwrap().contains("MB/s"));
    let before = asked(&b);
    std::thread::sleep(Duration::from_millis(2300));
    b.rig.frames(3);
    assert_eq!((asked(&b), &b.names()[..2]), (before, &["Firefox (3)".to_string(), "Text Editor".to_string()][..]));
    drop(sender);
    b.rig.idle();
    b.until("it goes on", |b| b.row("Text Editor").is_some_and(|row| row.contains("0.02 MB/s")));
    b.rig.press("Network use");
    b.rig.frames(3);
    assert!(b.rig.can_use("Network use…") && !b.rig.sees("a VPN"));
    b.until("the column is gone", |b| b.row("Text Editor").unwrap() == "Text Editor, 0.0%, 88.0 MB, 4003");
    // the password is there already
    b.rig.press("Network use…");
    b.until("at once", |b| b.row("Text Editor").is_some_and(|row| row.contains("0.02 MB/s")));
    b.rig.helper.started.store(false, Ordering::SeqCst);
    b.until("without the helper it is over", |b| b.rig.can_use("Network use…"));
}

#[test]
fn without_the_password_nothing_is_counted() {
    let mut b = open();
    *b.rig.helper.refuses.lock().unwrap() = Some("No password was given.".into());
    b.rig.press("Network use…");
    b.until_sees("No password was given.");
    assert!(b.rig.can_use("Network use…") && b.rig.helper.asked().is_empty());
}
