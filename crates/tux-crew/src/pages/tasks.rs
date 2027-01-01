// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! How busy the PC is, everything that runs, and buttons to close, stop or restart it.

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering as Sync};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crew::loads::{Facts, Library, Meter, Part};
use crew::pc::Pc;
use crew::services;
use crew::step::ended;
use crew::tasks::{self, Group, Id, Key, Kind, Names, Reader, Task, What};
use crew::text::{clean_line, human};
use crew::traffic::{self, Use, pace};
use crew::{live, tr, trn};
use egui::{Label, Rect, RichText, Ui, UiBuilder, pos2};

use super::services::Services;
use super::{Page, between, nothing_fits};
use crate::app::App;
use crate::appicons::AppIcons;
use crate::bridge::{Again, Begun, Bridge, Work};
use crate::kit::{self, button};
use crate::loads::{Graphs, LOW, OPEN};
use crate::look::worn;
use crate::prompt::Ask;
use crate::run;
use crate::search;
use crate::table::{Cell, Column, Line, Sort, Table};

/// The setting with the seconds between two readings, what can be chosen, and what is usual.
const PACE: &str = "task-manager-pace";
const PACES: [f64; 4] = [0.25, 0.5, 1.0, 2.0];
const USUAL: usize = 1;
/// Seconds between the first two readings. Most numbers are what changed since the last one.
const FIRST: f64 = 0.4;
/// Seconds after which facts are looked up again, such as the strength of the Wi-Fi.
const AGAIN: f64 = 20.0;
/// Seconds between two changes of the order, however often the numbers change: nobody could hit a line that moves all the time.
const ORDER: f64 = 1.9;
/// The least height for the lists with their buttons, before the graphs get more than they need. In a narrow page the buttons need more lines.
const LISTS: f32 = 300.0;
const LISTS_NARROW: f32 = 420.0;

/// How wide the picture of an app is.
const ICON: f32 = 18.0;

const NAME: usize = 0;
const CPU: usize = 1;
const MEMORY: usize = 2;
const GPU: usize = 3;
const DISK: usize = 4;
const NET: usize = 5;
const PID: usize = 6;
const ABOUT: usize = 7;

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------- reading ----------

/// What the readings remember from one to the next.
#[derive(Default)]
struct Eyes {
    reader: Reader,
    names: Names,
    meter: Meter,
    wires: traffic::Meter,
    accounts: HashMap<u32, String>,
}

/// Lets go of the graphics cards when the page is left, so that they can turn themselves off while nobody looks.
struct Looking(Arc<Mutex<Eyes>>);
impl Drop for Looking {
    fn drop(&mut self) {
        lock(&self.0).meter.close();
    }
}

/// What the next reading should know.
#[derive(Default)]
struct Wish {
    /// The key of the part that is shown alone: some things are only read for that one.
    open: Mutex<String>,
    /// The admin helper is there and has nothing else to do, so it can read the processor's energy meter.
    energy: AtomicBool,
    /// The same for what each program sends and receives, if somebody wants to know.
    net: AtomicBool,
    /// It is there, and may be busy.
    unlocked: AtomicBool,
    /// The page was drawn since the last reading.
    seen: AtomicBool,
}

struct Seen {
    everything: Vec<Task>,
    groups: Vec<Group>,
    parts: Vec<Part>,
    accounts: HashMap<u32, String>,
    /// What goes over the network, if it was counted.
    net: Option<Use>,
    /// Why it can't be counted.
    refused: Option<String>,
    /// The part that was open when this was read.
    open: String,
}

/// None: nobody looks.
fn look(work: &Work, eyes: &Mutex<Eyes>, wish: &Wish) -> Option<Seen> {
    let pc = &work.pc;
    let mut eyes = lock(eyes);
    if !wish.seen.swap(false, Sync::Relaxed) {
        eyes.meter.close();
        return None;
    }
    let open = lock(&wish.open).clone();
    let mut ask = || {
        let mut lines: Vec<String> = vec![];
        let _ = work.admin.act(pc, "energy", &mut lines, &mut |_, _| {});
        lines
    };
    let metered = open == "cpu" && wish.energy.load(Sync::Relaxed);
    let Eyes { reader, names, meter, wires, accounts } = &mut *eyes;
    meter.unlocked = wish.unlocked.load(Sync::Relaxed);
    if meter.stale(pc) {
        meter.read(pc, &mut reader.read(pc), &open, metered.then_some(&mut ask as &mut dyn FnMut() -> Vec<String>));
        pc.sleep(FIRST);
    }
    let mut everything = reader.read(pc);
    names.refresh(pc);
    names.learn(pc, everything.iter().map(|t| t.unit.as_str()));
    let parts = meter.read(pc, &mut everything, &open, metered.then_some(&mut ask as &mut dyn FnMut() -> Vec<String>)); // this also says how much each program uses the graphics card
    let net = wish.net.load(Sync::Relaxed).then(|| {
        let mut lines: Vec<String> = vec![];
        match work.admin.act(pc, traffic::COUNT, &mut lines, &mut |_, _| {}) {
            Ok(ended::FAILED) => (None, lines.pop()), // such as a kernel that doesn't let anybody look
            _ => (wires.take(lines.iter().map(String::as_str)), None),
        }
    });
    let (net, refused) = net.unwrap_or_default();
    if let Some(net) = &net {
        net.tell(&mut everything);
    }
    for uid in everything.iter().filter_map(|t| t.uid).filter(|uid| *uid != 0 && *uid != pc.uid) {
        accounts.entry(uid).or_insert_with(|| account(pc, uid));
    }
    let groups = tasks::arrange(everything.clone(), names, pc.uid);
    Some(Seen { everything, groups, parts, accounts: accounts.clone(), net, refused, open })
}

fn account(pc: &Pc, uid: u32) -> String {
    let known = if pc.made_up() { None } else { nix::unistd::User::from_uid(uid.into()).ok().flatten() };
    known.map_or_else(|| uid.to_string(), |user| user.name)
}

/// What the line below the list says about the chosen ones.
fn detail(pc: &Pc, first: &Task, chosen: &[Task], net: Option<&Use>) -> String {
    let command = std::fs::read(pc.path(format!("/proc/{}/cmdline", first.pid))).unwrap_or_default();
    let command: Vec<u8> = command.into_iter().map(|b| if matches!(b, 0 | b'\n' | b'\r') { b' ' } else { b }).collect();
    let command = clean_line(&String::from_utf8_lossy(&command)).trim().to_string();
    let mut about = vec![tr!("Runs for {time}", time = live::minutes((live::uptime(pc) - first.started as f64 / live::tick()).max(0.0)))];
    let video: u64 = chosen.iter().map(|t| t.video).sum();
    if video > 0 {
        about.push(tr!("{size} of the graphics card's memory", size = human(video)));
    }
    let swap: u64 = chosen.iter().map(|t| tasks::swapped(pc, t.pid)).sum();
    if swap > 0 {
        about.push(tr!("{size} in swap", size = human(swap)));
    }
    if let Some(net) = net {
        let all = net.total(chosen);
        let time = live::minutes(net.time);
        about.push(tr!("{received} received and {sent} sent in {time}", received = human(all.received), sent = human(all.sent), time));
    }
    let about = about.join(", ");
    if command.is_empty() { about } else { format!("{about}: {command}") }
}

// ---------- the list ----------

/// A group, or one process of it.
struct Row {
    texts: [String; 8],
    /// What the numbers are sorted by: processor, graphics card, disk, network.
    shares: [f64; 4],
    memory: u64,
    pid: i32,
    /// What the search looks through.
    words: String,
    tasks: Vec<Row>,
}

impl Row {
    fn of(group: &Group, task: Option<&Task>, me: u32, accounts: &HashMap<u32, String>) -> Row {
        let first = task.or(group.tasks.first());
        let only = task.or(group.tasks.first().filter(|_| group.tasks.len() == 1));
        let (name, cpu, memory, gpu, video, disk, net) = match task {
            Some(t) => (&t.name, t.cpu, t.memory, t.gpu, t.video, t.disk, t.net),
            None => (&group.title, group.cpu(), group.memory(), group.gpu(), group.video(), group.disk(), group.net()),
        };
        let own = if task.is_some() { "" } else { group.about.as_str() };
        let foreign = first.and_then(|t| t.uid).filter(|uid| *uid != 0 && *uid != me);
        let about = match only.map(|t| t.state) {
            Some('Z') => tr!("Ended, only its entry is left"),
            Some('D') => tr!("Waits for a disk, a network folder or a driver"),
            _ if !own.is_empty() => own.into(),
            _ if foreign.is_some() => {
                let uid = foreign.unwrap_or_default();
                tr!("Account {uid}", uid = accounts.get(&uid).cloned().unwrap_or_else(|| uid.to_string()))
            }
            _ if task.is_some() => String::new(),
            _ if group.flatpak.is_some() => "Flatpak".into(),
            _ if group.snap.is_some() => "Snap".into(),
            _ if first.is_some_and(|t| t.terminal != 0) => tr!("In a terminal"),
            _ => String::new(),
        };
        let net = net.map_or(0.0, |net| net.total());
        let percent = |x: f64| format!("{x:.1}%");
        let texts = [
            if only.is_some() { name.clone() } else { format!("{name} ({})", group.tasks.len()) },
            percent(cpu),
            human(memory),
            gpu.filter(|g| *g > 0.0 || video > 0).map(percent).unwrap_or_default(),
            disk.filter(|d| *d >= 0.05).map(|d| format!("{d:.1} MB/s")).unwrap_or_default(),
            if net >= 0.005 { format!("{} MB/s", pace(net)) } else { String::new() },
            only.map(|t| t.pid.to_string()).unwrap_or_default(),
            about,
        ];
        let words = match task {
            Some(_) => String::new(),
            None => {
                let all = group.tasks.iter().map(|t| format!("{} {}", t.name, t.pid)).collect::<Vec<_>>().join(" ");
                format!("{} {} {all}", group.title, texts[ABOUT]).to_lowercase()
            }
        };
        let several = task.is_none() && group.tasks.len() > 1;
        let tasks = group.tasks.iter().filter(|_| several).map(|t| Row::of(group, Some(t), me, accounts)).collect();
        Row { texts, shares: [cpu, gpu.unwrap_or(0.0), disk.unwrap_or(0.0), net], memory, pid: first.map_or(0, |t| t.pid), words, tasks }
    }

    fn order(&self, other: &Row, column: usize) -> Ordering {
        let share = |n: usize| self.shares[n].total_cmp(&other.shares[n]);
        match column {
            CPU => share(0),
            GPU => share(1),
            DISK => share(2),
            NET => share(3),
            MEMORY => self.memory.cmp(&other.memory),
            PID => self.pid.cmp(&other.pid),
            text => self.texts[text].to_lowercase().cmp(&other.texts[text].to_lowercase()),
        }
    }
}

/// These rows from the top down. places: where each one was in the last order, which stays unless a fresh one is wanted.
fn in_order(
    rows: &[Row],
    mut some: Vec<usize>,
    (column, up): Sort,
    fresh: bool,
    places: &mut HashMap<Chosen, usize>,
    id: impl Fn(usize) -> Chosen,
) -> Vec<usize> {
    if !fresh {
        some.sort_by_cached_key(|n| places.get(&id(*n)).copied().unwrap_or(usize::MAX));
        return some;
    }
    some.sort_by(|a, b| {
        let order = rows[*a].order(&rows[*b], column);
        if up { order } else { order.reverse() }
    });
    places.extend(some.iter().enumerate().map(|(place, n)| (id(*n), place)));
    some
}

/// One line: a heading, a group, or one of its processes.
enum At {
    Head(String),
    Group(usize),
    Task(usize, usize),
}

/// A group, and which of its processes if only one is meant.
type Chosen = (Key, Option<Id>);

// ---------- the page ----------

pub struct Tasks {
    eyes: Arc<Mutex<Eyes>>,
    wish: Arc<Wish>,
    library: Arc<Mutex<Library>>,
    again: Option<Again>,
    /// One of PACES.
    pace: usize,
    graphs: Graphs,
    /// By key and name: the next USB drive can get the same key. And when they were looked up.
    facts: HashMap<(String, String), (f64, Facts)>,
    finding: bool,
    everything: Vec<Task>,
    groups: Vec<Group>,
    /// One for each group.
    rows: Vec<Row>,
    lines: Vec<At>,
    /// When the list was last put in order, and which place each one got.
    ordered: f64,
    places: HashMap<Chosen, usize>,
    /// When the line about the chosen one was last read.
    closer: f64,
    /// The one that is being looked at. If it hangs, whoever asks about it does so, too.
    looking: Option<Chosen>,
    unfolded: HashSet<Key>,
    /// By the columns that there are, also when one isn't shown.
    sort: Sort,
    /// A graphics card says who uses it.
    gpu: bool,
    /// Somebody wants to know what each program sends and receives.
    counting: bool,
    net: Option<Use>,
    /// The group or the process that the buttons work on.
    chosen: Option<Chosen>,
    detail: String,
    note: String,
    wanted: String,
    begun: Begun,
    /// 1: the services.
    view: usize,
    pub services: Services,
    /// The part of the height that the graphs get, once somebody has moved the gap.
    share: Option<f32>,
    pub icons: AppIcons,
}

fn steady() -> String {
    tr!("Press a graph to see everything about that part, or choose a program to close, stop or restart it.")
}

/// What ends a program, from left to right.
fn ends() -> [(String, String, What); 3] {
    [
        (tr!("Close…"), tr!("Asks the program to close, so that it can save and tidy up."), What::Close),
        (tr!("Force stop…"), tr!("Ends it at once. It can't save anything."), What::Force),
        (tr!("Restart…"), tr!("Closes it and starts it again."), What::Restart),
    ]
}

/// What stands below a list, as high as it needs to be, and the list in the room that is left. Where that is too little, such as while a question
/// waits, both scroll together.
pub fn with_low(ui: &mut Ui, name: &str, low: impl FnOnce(&mut Ui), list: impl FnOnce(&mut Ui)) {
    let mut low = Some(low);
    between(ui, name, None, Some(&mut |ui: &mut Ui| low.take().into_iter().for_each(|low| low(ui))), list);
}

impl Tasks {
    pub fn new(bridge: &Bridge) -> Tasks {
        let kept = bridge.settings.get(PACE).and_then(|kept| kept.parse::<f64>().ok());
        let pace = kept.and_then(|kept| PACES.iter().position(|every| *every == kept)).unwrap_or(USUAL);
        let mut graphs = Graphs::default();
        graphs.set_pace(PACES[pace]);
        Tasks {
            eyes: Arc::default(),
            wish: Arc::default(),
            library: Arc::default(),
            again: None,
            pace,
            graphs,
            facts: HashMap::new(),
            finding: false,
            everything: vec![],
            groups: vec![],
            rows: vec![],
            lines: vec![],
            ordered: f64::NEG_INFINITY,
            places: HashMap::new(),
            closer: f64::NEG_INFINITY,
            looking: None,
            unfolded: HashSet::new(),
            sort: (CPU, false),
            gpu: false,
            counting: false,
            net: None,
            chosen: None,
            detail: String::new(),
            note: steady(),
            wanted: String::new(),
            begun: Begun::default(),
            view: 0,
            services: Services::new(bridge),
            share: None,
            icons: AppIcons::default(),
        }
    }

    fn take(&mut self, bridge: &mut Bridge, seen: Seen) {
        let now = bridge.pc.steady();
        let Seen { everything, groups, parts, accounts, net, refused, open } = seen;
        self.gpu = everything.iter().any(|t| t.gpu.is_some());
        if !self.gpu && self.sort.0 == GPU {
            self.sort = (CPU, false); // nobody would see why the list has this order
        }
        self.net = net;
        if let Some(why) = refused.filter(|_| self.counting) {
            self.stop_counting();
            self.note = why;
        }
        self.graphs.take(parts, now);
        let there: BTreeSet<(&str, &str)> = self.graphs.parts.iter().map(|p| (p.key.as_str(), p.name.as_str())).collect();
        self.facts.retain(|(key, name), _| there.contains(&(key, name)));
        self.rows = groups.iter().map(|g| Row::of(g, None, bridge.pc.uid, &accounts)).collect();
        (self.everything, self.groups) = (everything, groups);
        if self.pick().is_none() {
            self.chosen = None; // it has ended. The one next to it must not get the next click
        }
        self.unfolded.retain(|key| self.groups.iter().any(|g| g.key == *key));
        // while nothing is counted, the order by it stays
        let fresh = now - self.ordered >= ORDER && (self.sort.0 != NET || self.net.is_some());
        if fresh {
            self.ordered = now;
        }
        self.arrange(fresh);
        if now - self.closer >= ORDER {
            self.look_closer(bridge);
        }
        self.opened_part(bridge);
        if *self.graphs.open() != open
            && !self.graphs.open().is_empty()
            && let Some(again) = &self.again
        {
            again.now(); // it was opened while this was read
        }
    }

    /// Tells the readings which part is open, and looks up what is known about it.
    fn opened_part(&mut self, bridge: &mut Bridge) {
        lock(&self.wish.open).replace_range(.., self.graphs.open());
        let Some(id) = self.graphs.part().map(|p| (p.key.clone(), p.name.clone())) else { return };
        if self.finding || self.facts.get(&id).is_some_and(|(at, _)| bridge.pc.steady() - at < AGAIN) {
            return;
        }
        self.finding = true;
        let (library, key, repeat) = (self.library.clone(), id.0.clone(), self.facts.contains_key(&id));
        let work = move |work: &Work| lock(&library).about(&work.pc, &key);
        let done = move |app: &mut App, found: Result<Facts, String>| {
            let page = &mut app.pages.tasks;
            page.finding = false;
            if page.graphs.parts.iter().any(|p| p.key == id.0 && p.name == id.1) {
                page.facts.insert(id, (app.bridge.pc.steady(), found.unwrap_or_default()));
            }
            page.graphs.renew();
            page.opened_part(&mut app.bridge); // another one was opened meanwhile
        };
        // it goes on for as long as the part is open
        if repeat { bridge.quietly(work, done) } else { bridge.aside(work, done) }
    }

    /// Begins to count what each program sends and receives, or stops. The first look needs the password.
    fn turn_counting(&mut self, bridge: &mut Bridge) {
        if self.counting {
            return self.stop_counting();
        }
        if bridge.admin.running() {
            return self.start_counting();
        }
        let question = run::Question::new(traffic::COUNT, tr!("Asking what programs send and receive"));
        run::ask_admin(
            bridge,
            question,
            |_, said| said.map(|_| ()),
            |app, result| match result {
                Ok(()) => app.pages.tasks.start_counting(),
                Err(why) => app.pages.tasks.note = why,
            },
        );
    }

    fn start_counting(&mut self) {
        self.counting = true;
        if let Some(again) = &self.again {
            again.now();
        }
    }

    fn stop_counting(&mut self) {
        (self.counting, self.net) = (false, None);
        if self.sort.0 == NET {
            self.sort = (CPU, false);
            self.arrange(true);
        }
    }

    /// What stands below the list while it is counted.
    fn counted(&self, bridge: &Bridge) -> Option<String> {
        if !self.counting {
            return None;
        }
        let Some(net) = &self.net else {
            return Some(if bridge.job.is_some() {
                tr!("The network use of programs isn't read while a step runs.")
            } else {
                tr!("Counting what each program sends and receives…")
            });
        };
        let mut words = tr!(
            "Network use counted for {time}. Of no program here, such as containers, virtual machines or a VPN: {speed} MB/s.",
            time = live::minutes(net.time),
            speed = pace(net.nobody.total())
        );
        if net.lost > 0 {
            words += &format!(" {}", trn!("{n} packet came too fast to be counted.", "{n} packets came too fast to be counted.", net.lost));
        }
        Some(words)
    }

    // ---------- the list ----------

    /// Puts the list together and leaves out what isn't looked for. fresh: in the order of the numbers of now. Else each one keeps its place, and what
    /// is new comes last.
    fn arrange(&mut self, fresh: bool) {
        let wanted = self.wanted.trim().to_lowercase();
        let mut places = if fresh { HashMap::new() } else { std::mem::take(&mut self.places) };
        self.lines.clear();
        for kind in Kind::ALL {
            let some: Vec<usize> =
                (0..self.rows.len()).filter(|n| self.groups[*n].kind == kind && search::fits(&self.rows[*n].words, &wanted)).collect();
            if some.is_empty() {
                continue;
            }
            self.lines.push(At::Head(format!("{} ({})", kind.title(), some.len())));
            for n in in_order(&self.rows, some, self.sort, fresh, &mut places, |n| (self.groups[n].key.clone(), None)) {
                self.lines.push(At::Group(n));
                let group = &self.groups[n];
                if self.unfolded.contains(&group.key) {
                    let rows = &self.rows[n].tasks;
                    let id = |t: usize| (group.key.clone(), Some(group.tasks[t].id()));
                    let some = in_order(rows, (0..rows.len()).collect(), self.sort, fresh, &mut places, id);
                    self.lines.extend(some.into_iter().map(|t| At::Task(n, t)));
                }
            }
        }
        self.places = places;
        // the buttons don't work on what nobody sees
        if self.chosen.as_ref().is_some_and(|(key, id)| self.pick().is_some() && self.line_of(key, id.as_ref()).is_none()) {
            let above = self.chosen.take().map(|(key, _)| (key, None));
            self.chosen = above.filter(|(key, _)| self.line_of(key, None).is_some());
            self.detail.clear();
        }
    }

    /// Where this one stands on the screen.
    fn line_of(&self, key: &Key, id: Option<&Id>) -> Option<usize> {
        self.lines.iter().position(|at| match at {
            At::Head(_) => false,
            At::Group(g) => id.is_none() && self.groups[*g].key == *key,
            At::Task(g, t) => self.groups[*g].key == *key && id == Some(&self.groups[*g].tasks[*t].id()),
        })
    }

    /// The chosen group, and the process if only one is meant.
    fn pick(&self) -> Option<(&Group, Option<&Task>)> {
        let (key, id) = self.chosen.as_ref()?;
        let group = self.groups.iter().find(|g| g.key == *key)?;
        match id {
            None => Some((group, None)),
            Some(id) => Some((group, Some(group.tasks.iter().find(|t| t.id() == *id)?))),
        }
    }

    fn choose(&mut self, bridge: &mut Bridge, line: usize) {
        self.chosen = match self.lines.get(line) {
            Some(At::Group(n)) => Some((self.groups[*n].key.clone(), None)),
            Some(At::Task(n, t)) => Some((self.groups[*n].key.clone(), Some(self.groups[*n].tasks[*t].id()))),
            _ => return,
        };
        if !self.begun.is_busy() {
            self.note.clear(); // that was about another one
        }
        self.detail.clear();
        self.look_closer(bridge);
    }

    /// Reads what the line below the list says. In a thread: a process that waits for a disk can keep whoever asks about it waiting too.
    fn look_closer(&mut self, bridge: &mut Bridge) {
        self.closer = bridge.pc.steady();
        let Some((first, chosen)) = self.pick().and_then(|(group, only)| {
            let first = only.or(group.tasks.first())?.clone();
            Some((first, only.map_or_else(|| group.tasks.clone(), |t| vec![t.clone()])))
        }) else {
            self.detail.clear();
            return;
        };
        let (whose, net) = (self.chosen.clone(), self.net.clone());
        if self.looking == whose {
            return; // it hasn't come back from the last time
        }
        self.looking.clone_from(&whose);
        bridge.aside(
            move |work| detail(&work.pc, &first, &chosen, net.as_ref()),
            move |app, found| {
                let page = &mut app.pages.tasks;
                if page.looking == whose {
                    page.looking = None;
                }
                if page.chosen == whose {
                    page.detail = found.unwrap_or_default();
                }
            },
        );
    }

    fn list(&mut self, ui: &mut Ui, bridge: &mut Bridge, menu: &mut dyn FnMut(&mut Ui, usize)) {
        let names = [tr!("Name"), "CPU".into(), tr!("Memory"), "GPU".into(), tr!("Disk"), tr!("Network"), "PID".into(), tr!("About")];
        let there: Vec<usize> = (NAME..=ABOUT).filter(|c| (*c != GPU || self.gpu) && (*c != NET || self.counting)).collect();
        let columns: Vec<Column> = there
            .iter()
            .map(|c| match *c {
                NAME => Column::rest(&names[NAME], 170.0),
                ABOUT => Column::rest(&names[ABOUT], 110.0),
                MEMORY | DISK | NET => Column::new(&names[*c], 90.0).right(),
                c => Column::new(&names[c], 75.0).right(),
            })
            .collect();
        let chosen = self.chosen.as_ref().and_then(|(key, id)| self.line_of(key, id.as_ref()));
        let line = |n: usize| match &self.lines[n] {
            At::Head(_) => Line { head: true, ..Line::default() },
            At::Group(g) => Line { open: (self.groups[*g].tasks.len() > 1).then(|| self.unfolded.contains(&self.groups[*g].key)), ..Line::default() },
            At::Task(..) => Line { depth: 1, ..Line::default() },
        };
        let words = tr!("Programs");
        let sort = (there.iter().position(|c| *c == self.sort.0).unwrap_or(CPU), self.sort.1);
        let none = if self.wanted.trim().is_empty() { String::new() } else { nothing_fits() };
        let table = Table::new(&words, &columns, self.lines.len(), chosen).sorted(sort).none(&none).lines(&line).menu(menu);
        let look = worn(ui);
        self.icons.read(ui.ctx(), bridge, look.px(ICON), self.groups.iter().map(|g| g.icon.as_str()), |app| &mut app.pages.tasks.icons);
        let with_icon = |column: usize| there[column] == NAME;
        let icons = &self.icons;
        let touched = search::quiet(ui, |ui| {
            table.show(ui, |n, column| match &self.lines[n] {
                At::Head(words) => Cell::new(words),
                At::Group(g) => {
                    let cell = Cell::new(&self.rows[*g].texts[there[column]]);
                    let name = &self.groups[*g].icon;
                    if with_icon(column) { cell.sign(ICON, move |ui, place, shade| icons.draw(ui, name, place, shade)) } else { cell }
                }
                At::Task(g, t) => {
                    let cell = Cell::new(&self.rows[*g].tasks[*t].texts[there[column]]);
                    if with_icon(column) { cell.sign(ICON, |_, _, _| {}) } else { cell }
                }
            })
        });
        if let Some((column, up)) = touched.sort {
            // the first press on numbers shows the highest on top
            let column = there[column];
            self.sort = (column, if column == self.sort.0 { up } else { !matches!(column, CPU | MEMORY | GPU | DISK | NET) });
            self.arrange(true);
            return;
        }
        if let Some((n, open)) = touched.turned
            && let At::Group(g) = self.lines[n]
        {
            let key = self.groups[g].key.clone();
            if open {
                self.unfolded.insert(key);
            } else {
                self.unfolded.remove(&key);
            }
            self.arrange(true);
            return;
        }
        if let Some(n) = touched.chosen {
            self.choose(bridge, n);
        }
    }

    // ---------- the buttons ----------

    fn ask(&mut self, bridge: &mut Bridge, what: What) {
        if self.begun.is_busy() {
            return;
        }
        let Some((group, only)) = self.pick().map(|(g, t)| (g.clone(), t.cloned())) else { return };
        let affected = only.as_ref().map_or(group.tasks.as_slice(), std::slice::from_ref);
        let title = only.as_ref().map_or(&group.title, |t| &t.name).clone();
        let running = bridge.admin.running();
        let unit = group.unit.as_deref().filter(|_| only.is_none()).map(|unit| unit.trim_end_matches(".service").to_string());
        let admin = tasks::needs_admin(&bridge.pc, &group, only.as_ref());
        let refused = if let Some(why) = tasks::forbidden(affected, &self.everything, running.then_some(bridge.admin.pid())) {
            Some(why)
        } else if what == What::Restart && only.is_some() {
            Some(tr!("This is one process of {title}. Choose {title} itself to restart it.", title = group.title))
        } else if what == What::Restart && group.mine && unit.as_deref().is_some_and(services::is_desktop) {
            Some(tr!("{title} holds your session together. Restarting it would sign you out.", title))
        } else if admin && bridge.job.is_some() {
            Some(run::busy())
        } else {
            None
        };
        if let Some(why) = refused {
            self.note = why;
            return;
        }
        if what != What::Restart || group.unit.is_some() {
            return self.question(bridge, what, group, only, false);
        }
        // reading the command line of a program that hangs can take as long as it hangs
        let one = group.clone();
        bridge.aside(
            move |work| tasks::how_to_start(&work.pc, &one).map(|how| how.bare),
            move |app, how| {
                let page = &mut app.pages.tasks;
                match how.and_then(|how| how) {
                    Err(e) => page.note = tr!("{title} can't be restarted from here. {e}", title, e),
                    Ok(_) if page.begun.is_busy() => {}
                    Ok(bare) => page.question(&mut app.bridge, what, group, only, bare),
                }
            },
        );
    }

    /// Asks in the live output, and then does it. bare: started again, it doesn't get the words that it was started with.
    fn question(&mut self, bridge: &mut Bridge, what: What, group: Group, only: Option<Task>, bare: bool) {
        let affected = only.as_ref().map_or(group.tasks.as_slice(), std::slice::from_ref);
        // twenty processes of an app can have the same name
        let title = match &only {
            Some(t) if t.name == group.title => tr!("{name} (PID {pid})", name = t.name, pid = t.pid),
            Some(t) => tr!("{name} (PID {pid}, {app})", name = t.name, pid = t.pid, app = group.title),
            None => group.title.clone(),
        };
        let running = bridge.admin.running();
        let unit = group.unit.as_deref().filter(|_| only.is_none()).map(|unit| unit.trim_end_matches(".service").to_string());
        let admin = tasks::needs_admin(&bridge.pc, &group, only.as_ref());
        let service = unit.is_some();
        let (question, text) = match what {
            What::Close if service => (
                tr!("Close {title}?", title),
                tr!("The service stops until something starts it again. If it starts with the PC, that is at the next start at the latest."),
            ),
            What::Close => (
                tr!("Close {title}?", title),
                tr!("It gets a few seconds to save and tidy up. Some programs close without asking about unsaved work."),
            ),
            What::Force => (tr!("Force stop {title}?", title), tr!("It ends at once and can't save anything. Unsaved work in it is lost.")),
            What::Restart if service => {
                (tr!("Restart {title}?", title), tr!("The service stops and starts again. What uses it at this moment can be interrupted."))
            }
            What::Restart if bare => (
                tr!("Restart {title}?", title),
                tr!(
                    "It is closed and started again. If it was started with options or to open a file, it doesn't get them again. Open windows, tabs and unsaved work may not come back."
                ),
            ),
            What::Restart => (
                tr!("Restart {title}?", title),
                tr!("It is closed and started again with the same command. Open windows, tabs and unsaved work may not come back."),
            ),
        };
        let warning = tasks::warning(affected, &self.everything).or_else(|| services::without(unit.as_deref()?));
        let mut ask = Ask::new(question).warn(warning.unwrap_or_default()).part(text);
        if affected.len() > 1 {
            let names: Vec<&str> = affected.iter().map(|t| t.name.as_str()).collect::<BTreeSet<_>>().into_iter().collect();
            let x = if names.len() > 8 { tr!(" and others") } else { String::new() };
            ask = ask.part(tr!("{n} processes: {names}{x}.", n = affected.len(), names = names[..names.len().min(8)].join(", "), x));
        }
        if admin && !running {
            ask = ask.part(tr!("It isn't yours, so this needs your password."));
        }
        bridge.ask(ask, move |app, yes| {
            let page = &mut app.pages.tasks;
            if !yes || page.begun.is_busy() {
            } else if admin && app.bridge.job.is_some() {
                page.note = run::meanwhile();
            } else {
                page.carry_out(&mut app.bridge, what, group, only, &title);
            }
        });
    }

    fn carry_out(&mut self, bridge: &mut Bridge, what: What, group: Group, only: Option<Task>, title: &str) {
        let doing = match what {
            What::Close => tr!("Closing"),
            What::Force => tr!("Stopping"),
            What::Restart => tr!("Restarting"),
        };
        self.note = format!("{doing} {title}…");
        let work = move |work: &Work| tasks::act(&work.pc, what, &group, only.as_ref(), &mut |action| work.by_admin(action));
        self.begun.start(bridge, work, |app, result| {
            let page = &mut app.pages.tasks;
            page.begun.ended();
            page.note = result.unwrap_or_else(|error| error);
            if let Some(again) = &page.again {
                again.now();
            }
        });
    }

    // ---------- drawing ----------

    fn programs(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        // what to do first doesn't have to be said any more
        let note = if self.chosen.is_some() && self.note == steady() { String::new() } else { self.note.clone() };
        let detail = if self.detail.is_empty() { " ".to_string() } else { self.detail.clone() };
        let (any, can) = (self.chosen.is_some(), self.chosen.is_some() && !self.begun.is_busy());
        let mut pressed = None;
        let counted = self.counted(bridge);
        let low = |ui: &mut Ui| {
            if let Some(words) = &counted {
                kit::dim(ui, words);
            }
            // always there with a chosen line, so that the buttons keep their place when the answer comes
            if any {
                let shade = worn(ui).shades.dim;
                ui.add(Label::new(RichText::new(&detail).color(shade)).truncate());
            }
            let left = |ui: &mut Ui| {
                if !note.is_empty() {
                    ui.add_space(worn(ui).px(3.0)); // as high as the words on the buttons
                    kit::text(ui, &note);
                }
            };
            kit::two_ends(ui, "low", worn(ui).px(260.0), left, |ui| {
                // the last one first, because they begin at the right
                for (words, about, what) in ends().iter().rev() {
                    if button(words).show_if(ui, can).on_hover_text(about).clicked() {
                        pressed = Some(*what);
                    }
                }
            });
        };
        let mut offered = None;
        // the same as the buttons, for the one that is chosen: the right mouse button chooses it
        let mut menu = |ui: &mut Ui, _: usize| {
            for (words, _, what) in ends() {
                if kit::offer(ui, &words, can) {
                    offered = Some(what);
                }
            }
        };
        with_low(ui, "programs", low, |ui| self.list(ui, bridge, &mut menu));
        if let Some(what) = pressed.or(offered) {
            self.ask(bridge, what);
        }
    }

    /// The two views, and the box that looks through them.
    fn middle(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let look = worn(ui);
        let paces = [tr!("4 times a second"), tr!("Twice a second"), tr!("Once a second"), tr!("Every 2 seconds")];
        let (mut pace, mut turn) = (self.pace, false);
        let room = paces.iter().map(|words| kit::wide(ui, words)).fold(0.0, f32::max) + look.px(34.0) + 1.0;
        kit::flow(ui, |ui| {
            for (n, name) in [tr!("Programs"), tr!("Services")].iter().enumerate() {
                let response = button(name).on(n == self.view).show(ui);
                search::met_view(ui, name);
                if response.clicked() {
                    self.view = n;
                }
            }
            if self.view == 0 {
                let words = if self.counting { tr!("Network use") } else { tr!("Network use…") };
                let about = tr!(
                    "What each program sends and receives. Counting it needs the password. It looks at the size and the ends of each packet, not at what is in it."
                );
                turn = button(&words).on(self.counting).show(ui).on_hover_text(about).clicked();
            }
            if ui.available_size_before_wrap().x < look.px(120.0) + room {
                ui.end_row();
            }
            let beside = room + ui.spacing().item_spacing.x;
            let wide = (ui.available_size_before_wrap().x - beside - 1.0).max(look.px(60.0));
            if kit::entry(ui, egui::Id::unique("search in the lists"), &mut self.wanted, &tr!("Find in the list"), wide).changed() {
                self.arrange(true);
            }
            kit::choice(ui, &tr!("How often the numbers change"), &mut pace, &paces);
        });
        if turn {
            self.turn_counting(bridge);
        }
        if pace != self.pace {
            self.pace = pace;
            bridge.settings.set(PACE, &PACES[pace].to_string());
            self.graphs.set_pace(PACES[pace]);
            self.opened(bridge); // in the new time
        }
        ui.add_space(look.px(4.0));
        self.services.filter(&self.wanted);
    }
}

impl Page for Tasks {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let look = worn(ui);
        if self.again.is_some() && !search::hunting(ui) {
            self.wish.seen.store(true, Sync::Relaxed);
            let free = bridge.job.is_none() && bridge.admin.running() && !self.begun.is_busy() && !self.services.is_busy();
            self.wish.energy.store(free, Sync::Relaxed);
            if self.counting && !bridge.admin.running() {
                self.stop_counting(); // it has gone, and would need the password again
            }
            self.wish.net.store(free && self.counting && self.view == 0, Sync::Relaxed);
            self.wish.unlocked.store(bridge.admin.running(), Sync::Relaxed);
            // each view is only read while it can be seen
            match self.view {
                1 => self.services.opened(bridge),
                _ => self.services.left(),
            }
        }
        // half for the graphs and half for the lists. In a low window the lists get what they need first
        let all = ui.available_rect_before_wrap();
        let (gap, least) = (look.px(10.0), look.px(if self.graphs.open().is_empty() { LOW } else { OPEN }));
        let room = all.height() - gap;
        let high = match self.share {
            None => {
                let lists = look.px(if all.width() < look.px(440.0) { LISTS_NARROW } else { LISTS });
                (room / 2.0).min((all.height() - lists).max(least))
            }
            Some(share) => room * share,
        };
        let high = high.min(room - look.px(170.0)).max(look.px(60.0)).min(room).max(0.0).round();
        let upper = Rect::from_min_size(all.min, egui::vec2(all.width(), high));
        let lower = Rect::from_min_max(pos2(all.left(), upper.bottom() + gap), all.max);
        let id = self.graphs.part().map(|p| (p.key.clone(), p.name.clone()));
        let mut turned = false;
        ui.scope_builder(UiBuilder::new().max_rect(upper).id_salt("graphs"), |ui| {
            ui.set_clip_rect(upper.expand(1.0).intersect(ui.clip_rect()));
            let none = Facts::default();
            let facts = id.and_then(|id| self.facts.get(&id)).map_or(&none, |(_, facts)| facts);
            turned = search::quiet(ui, |ui| self.graphs.show(ui, facts));
        });
        if turned {
            self.opened_part(bridge);
            if let Some(again) = self.again.as_ref().filter(|_| !self.graphs.open().is_empty()) {
                again.now(); // some things are only read for the part that is open
            }
        }
        if let Some(y) =
            kit::handle(ui, "gap", &tr!("Height of the graphs"), Rect::from_min_max(pos2(all.left(), upper.bottom()), pos2(all.right(), lower.top())))
        {
            self.share = Some(((y - gap / 2.0 - all.top()) / room).clamp(0.05, 0.95));
        }
        ui.scope_builder(UiBuilder::new().max_rect(lower).id_salt("lists"), |ui| {
            ui.set_clip_rect(lower.expand(1.0).intersect(ui.clip_rect()));
            self.middle(ui, bridge);
            if self.view == 1 {
                self.services.show(ui, bridge);
            } else {
                self.programs(ui, bridge);
            }
        });
    }

    fn opened(&mut self, bridge: &mut Bridge) {
        let (looking, wish) = (Looking(self.eyes.clone()), self.wish.clone());
        wish.seen.store(true, Sync::Relaxed);
        self.again = Some(bridge.again(
            Duration::from_secs_f64(PACES[self.pace]),
            move |work| look(work, &looking.0, &wish),
            |app, seen| {
                if let Some(seen) = seen {
                    app.pages.tasks.take(&mut app.bridge, seen);
                }
            },
        ));
    }

    fn left(&mut self, _bridge: &mut Bridge) {
        self.again = None;
        self.services.left();
    }

    fn view(&mut self) -> Option<(&mut usize, usize)> {
        Some((&mut self.view, 2))
    }

    /// What was closed to be started again has to be started.
    fn finish(&mut self, bridge: &mut Bridge) {
        self.begun.finish(bridge);
        self.services.finish(bridge);
    }
}
