// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What every page works with: the PC, the settings, the admin helper, the live output with its questions, and the job that is running.
//!
//! Whatever takes time runs in a thread of its own. It never touches the window, but sends what should be done there: `Hand::act`.

use std::any::Any;
use std::ffi::OsStr;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crew::admin::Admin;
use crew::desk::Desk;
use crew::download::{Download, names_size};
use crew::files::Hold;
use crew::history::Run;
use crew::hwinfo::Screen;
use crew::live::{self, Watch};
use crew::pc::{Pc, Stopper};
use crew::settings::Settings;
use crew::step::{Closing, Fix, ended, verb};
use crew::system::System;
use crew::text::date;
use crew::typed::Typist;
use crew::{aide, instance, lynis, recover, rescue, scan, schedrun, sticks, tr, vaults};
use egui::Context;

use crate::answers::Answers;
use crate::app::App;
use crate::output::{Output, Part};
use crate::prompt::{Ask, Lapse, Prompt, Then, countdown};
use crate::typist::{Line, Shell, Terminal};

/// Settings: the live output also shows the commands with which pages look something up. On, unless somebody turns it off.
pub const LOOK_UPS: &str = "show-look-ups";

type Act = Box<dyn FnOnce(&mut App) + Send>;

/// The way from a thread to the window.
#[derive(Clone)]
pub struct Hand {
    acts: Sender<Act>,
    ctx: Context,
}
impl Hand {
    pub fn act(&self, act: impl FnOnce(&mut App) + Send + 'static) {
        let _ = self.acts.send(Box::new(act)); // nobody is there any more after the window was closed
        self.ctx.request_repaint();
    }
    pub fn ctx(&self) -> &Context {
        &self.ctx
    }
    #[cfg(test)]
    pub fn for_test() -> (Hand, impl Sized) {
        let (acts, hears) = channel();
        (Hand { acts, ctx: Context::default() }, hears)
    }
}

/// What a job has in its thread.
pub struct Work {
    pub pc: Pc,
    pub system: System,
    pub admin: Arc<dyn Admin>,
    hand: Hand,
    stop: Arc<AtomicBool>,
    /// Shows the commands. None: nobody wants to see them.
    shell: Option<Arc<Shell>>,
    /// What a step printed, on its way to the window.
    printed: Arc<Mutex<Printed>>,
}

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(|e| e.into_inner())
}

/// Messages about what a step prints that the window hasn't read yet.
#[derive(Default)]
struct Printed {
    /// There is one that says that the step is alive.
    life: bool,
    /// So many are about the size of a download.
    sizes: usize,
}
/// No package manager names more sizes at once.
const MOST_SIZES: usize = 100;

/// What becomes of a step when the window closes in the middle of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cut {
    /// Its download was called off, so nothing is installed.
    Cancelled,
    Stopped,
    /// It goes on without the window.
    Finishes,
}

impl Work {
    /// A step hears itself. However fast it prints, only a few messages about it are on their way to the window at a time.
    pub fn printed(&self, line: &str) {
        let size = names_size(line).then(|| line.to_string());
        {
            let mut printed = lock(&self.printed);
            match size {
                Some(_) if printed.sizes < MOST_SIZES => printed.sizes += 1,
                None if !printed.life => printed.life = true,
                _ => return,
            }
        }
        let printed = self.printed.clone();
        self.act(move |app| {
            let mut printed = lock(&printed);
            match size {
                Some(_) => printed.sizes -= 1,
                None => printed.life = false,
            }
            drop(printed);
            let now = app.bridge.pc.steady();
            if let Some(job) = &mut app.bridge.job {
                job.heard = Instant::now();
                if let Some((download, line)) = job.download.as_mut().zip(size) {
                    download.line(&line, now);
                }
            }
        });
    }

    /// What the next commands are for, in the live output. "": the step says that itself.
    pub fn heading(&self, text: &str) {
        if let Some(shell) = &self.shell {
            shell.title(text);
        }
    }
    /// How many commands were typed so far.
    pub fn typed(&self) -> usize {
        self.shell.as_ref().map_or(0, |shell| shell.count())
    }
    /// Asks the admin helper for one thing that is no step: how it ended, and what was said.
    pub fn by_admin(&self, action: &str) -> (i32, String) {
        let mut lines: Vec<String> = vec![];
        match self.admin.start(&self.pc).and_then(|()| self.admin.act(&self.pc, action, &mut lines, &mut |_, _| {})) {
            Ok(code) => (code, lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ")),
            Err(why) => (ended::FAILED, why.to_string()),
        }
    }
    pub fn act(&self, act: impl FnOnce(&mut App) + Send + 'static) {
        self.hand.act(act);
    }
    /// For what runs longer than this job, or has its own thread.
    pub fn hand(&self) -> Hand {
        self.hand.clone()
    }
    /// The user pressed Stop, or closed the window.
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
    /// What the line above the live output says from now on.
    pub fn doing(&self, text: impl Into<String>) {
        let text = text.into();
        self.heading(&text);
        self.act(move |app| app.bridge.set_doing(text));
    }
    /// One step further.
    pub fn step(&self) {
        self.act(|app| {
            if let Some(job) = &mut app.bridge.job {
                job.done += 1;
            }
        });
    }
    /// Asks, and waits here for the answer. No, if the window is closed meanwhile.
    pub fn ask(&self, mut ask: Ask) -> bool {
        ask.of_job = self.shell.as_ref().is_some_and(|shell| shell.is_job());
        let (say, hear) = channel();
        self.act(move |app| {
            app.bridge.ask(ask, move |_, yes| {
                let _ = say.send(yes);
            });
        });
        hear.recv().unwrap_or(false)
    }
}

impl Work {
    fn whole<T>(&self, work: impl FnOnce(&Work) -> T) -> Result<T, String> {
        let result = whole(|| work(self));
        if let Some(shell) = &self.shell {
            shell.finish();
        }
        result
    }
}

/// What a page looks at again and again while it is in view, in a thread of its own. It ends when this is dropped.
pub struct Again(Sender<()>);
impl Again {
    /// Looks right now.
    pub fn now(&self) {
        let _ = self.0.send(());
    }
}

/// What a page has begun next to the job, such as closing a program that has to be started again afterwards. One at a time.
#[derive(Default)]
pub struct Begun(Option<Receiver<()>>);
impl Begun {
    pub fn is_busy(&self) -> bool {
        self.0.is_some()
    }
    /// `done` has to call `ended`.
    pub fn start<T: Send + 'static>(
        &mut self,
        bridge: &mut Bridge,
        work: impl FnOnce(&Work) -> T + Send + 'static,
        done: impl FnOnce(&mut App, Result<T, String>) + Send + 'static,
    ) {
        let (at_work, hear) = channel();
        self.0 = Some(hear);
        let work = move |there: &Work| {
            let _at_work: Sender<()> = at_work; // goes with the end of the work, also when that breaks
            work(there)
        };
        bridge.beside(true, work, done);
    }
    pub fn ended(&mut self) {
        self.0 = None;
    }
    /// The app ends, but not before this has.
    pub fn finish(&mut self, bridge: &mut Bridge) {
        if let Some(hear) = self.0.take() {
            bridge.finish_first(move || {
                let _ = hear.recv();
            });
        }
    }
}

/// What is running now.
pub struct Job {
    stop: Arc<AtomicBool>,
    pub doing: String,
    started: Instant,
    /// When a step last printed something, and when the live output last said that a silent one is still at work.
    pub heard: Instant,
    said: Instant,
    told_quiet: bool,
    /// How far a long check is.
    pub counted: String,
    pub done: usize,
    steps: usize,
    pub stoppable: bool,
    stopping: bool,
    /// What the button says, where it isn't "Stop after this step".
    pub stop_words: Option<String>,
    pub download: Option<Download>,
    /// It mostly downloads, and the admin helper can call it off.
    loads: bool,
    pub watch: Option<Watch>,
    /// A step that changes the system is running.
    pub changing: bool,
    /// That step belongs to the helper, which finishes it without the window.
    pub root_step: bool,
    pub fix: String,
    closing: Closing,
    pub stopper: Option<Stopper>,
    /// Writes the running steps into the history when the window closes.
    cut_short: Option<Box<dyn Fn(&str, Cut)>>,
    thread: Option<JoinHandle<()>>,
}
impl Job {
    pub fn stopping(&self) -> bool {
        self.stopping
    }
    /// The admin helper ends what is running now when it is told to, and when the window is gone.
    pub fn can_be_called_off(&self) -> bool {
        self.download.is_some() || self.loads
    }
    /// The admin helper can stop this step in the middle.
    fn hears_stop(&self) -> bool {
        [
            "scrub",
            sticks::WRITE,
            rescue::RESCUE,
            recover::RECOVER,
            recover::SEARCH,
            scan::ACTION,
            aide::REMEMBER,
            aide::CHECK,
            lynis::RUN,
            vaults::MAKE,
        ]
        .contains(&verb(&self.fix))
            || self.can_be_called_off()
    }
    fn cut(&self) -> Cut {
        match self.closing {
            _ if self.can_be_called_off() => Cut::Cancelled,
            Closing::Finishes => Cut::Finishes,
            Closing::Stops | Closing::Pauses => Cut::Stopped,
        }
    }
    /// What closing the window would do now.
    pub fn when_closed(&self) -> String {
        match self.closing {
            _ if self.can_be_called_off() => tr!("If you close now, the download is cancelled and nothing gets installed."),
            Closing::Finishes => tr!("If you close now, the current step finishes in the background and the rest are skipped."),
            Closing::Stops => tr!("If you close now, it is stopped."),
            Closing::Pauses => tr!("If you close now, it is stopped. Start it again later, and it goes on from there."),
        }
    }
    /// From now on this step runs. The button may have been pressed a moment before.
    pub fn follow(&mut self, fix: &Fix) {
        self.fix.clone_from(&fix.id);
        (self.root_step, self.closing, self.stopper) = (fix.root, fix.closing, fix.stop.clone());
        if let (true, Some(stopper)) = (self.stopping, &self.stopper) {
            stopper.stop();
        }
    }
}

/// How a job starts.
#[derive(Default)]
pub struct How {
    pub doing: String,
    /// For the progress bar. 0: nobody knows how long it takes.
    pub steps: usize,
    pub stoppable: bool,
}
impl How {
    pub fn doing(text: impl Into<String>) -> How {
        How { doing: text.into(), ..How::default() }
    }
    pub fn steps(mut self, steps: usize) -> How {
        self.steps = steps;
        self
    }
    pub fn stoppable(mut self) -> How {
        self.stoppable = true;
        self
    }
}

/// Where the live output stands.
#[derive(Clone, Copy, PartialEq)]
pub struct Low {
    pub shown: bool,
    /// Its part of the height.
    pub share: f32,
}

pub struct Bridge {
    pub pc: Pc,
    pub system: System,
    pub settings: Settings,
    pub admin: Arc<dyn Admin>,
    /// What the desktop said about its look.
    pub desk: Desk,
    pub hand: Hand,
    acts: Receiver<Act>,
    later: Vec<Box<dyn FnOnce(&mut App)>>,
    pub out: Output,
    pub terminal: Terminal,
    /// When a question was taken away before its answer.
    withdrawn: Option<Instant>,
    pub prompt: Prompt,
    pub low: Low,
    /// How it stood before a question needed it.
    before: Option<Low>,
    /// When the admin helper takes back what it tries out, and who looks at the time.
    trial: Option<(Instant, Again)>,
    /// What came for the live output while a question waited.
    held: Vec<Box<dyn FnOnce(&mut Bridge)>>,
    /// Questions that came while another one waited.
    asked: Vec<(Ask, Then)>,
    /// The question that is open comes from the running job.
    asked_by_job: bool,
    /// The window is about to close: every question is answered with no.
    pub refusing: bool,
    pub job: Option<Job>,
    /// The last step that was started with a button of its own did all that it should.
    pub worked: bool,
    ticked: Instant,
    /// Held while this window changes something.
    turn: Option<Hold>,
    /// What has to be finished before the app ends.
    pub unfinished: Arc<Mutex<Vec<JoinHandle<()>>>>,
    /// What the window system says about the screens right now. The window knows it, the pages don't.
    pub screens: Box<dyn Fn() -> Vec<Screen>>,
    /// Does the desktop draw frames around windows? GNOME on Wayland leaves that to the apps.
    pub frames: bool,
    /// What was opened in other programs, in tests.
    pub opened: Vec<String>,
    /// The look has to be made again.
    pub redress: bool,
    /// A job has ended, and the page that is in view wasn't told yet.
    pub ended: bool,
    /// A job has ended, and nobody has pressed anything since.
    pub settled: bool,
    /// The questions of OpenSnitch that are answered here.
    pub answers: Answers,
}

impl Bridge {
    pub fn new(pc: Pc, admin: Arc<dyn Admin>, desk: Desk, ctx: Context) -> Bridge {
        let (send, acts) = channel();
        let hand = Hand { acts: send, ctx };
        Bridge {
            system: System::detect(&pc),
            settings: Settings::of(&pc),
            pc,
            admin,
            desk,
            terminal: Terminal::new(hand.clone()),
            withdrawn: None,
            hand,
            acts,
            later: vec![],
            out: Output::default(),
            prompt: Prompt::default(),
            low: Low { shown: false, share: 0.4 },
            before: None,
            trial: None,
            held: vec![],
            asked: vec![],
            asked_by_job: false,
            refusing: false,
            job: None,
            worked: false,
            ticked: Instant::now(),
            turn: None,
            unfinished: Arc::default(),
            screens: Box::new(Vec::new),
            frames: true,
            opened: vec![],
            redress: false,
            ended: false,
            settled: false,
            answers: Answers::default(),
        }
    }

    /// Nothing runs and nothing is asked, so everything can be used.
    pub fn free(&self) -> bool {
        self.job.is_none() && !self.prompt.is_open() && self.asked.is_empty()
    }

    // ---------- what waits for its turn ----------

    /// Does it when the page is drawn: a page can't reach the others while it is at work itself.
    pub fn later(&mut self, act: impl FnOnce(&mut App) + 'static) {
        self.later.push(Box::new(act));
    }

    /// What threads and pages asked for.
    pub fn waiting(&mut self) -> Option<Box<dyn FnOnce(&mut App)>> {
        if !self.later.is_empty() {
            return Some(self.later.remove(0));
        }
        if !self.prompt.is_open() && !self.asked.is_empty() {
            let (ask, then) = self.asked.remove(0);
            return Some(Box::new(|app| app.bridge.ask_boxed(ask, then)));
        }
        self.acts.try_recv().ok().map(|act| act as Box<dyn FnOnce(&mut App)>)
    }

    // ---------- the live output ----------

    /// tenths: how much of the window it gets.
    pub fn show_output(&mut self, tenths: u8) {
        self.low = Low { shown: true, share: f32::from(tenths) / 10.0 };
    }

    /// A line from the app in the live output.
    pub fn append(&mut self, text: impl Into<String>) {
        let text = text.into();
        if self.out.screen.is_none() && (self.prompt.is_open() || !self.held.is_empty()) {
            self.held.push(Box::new(move |b| b.append(text)));
        } else {
            self.out.append(&text);
        }
    }

    /// What the app types itself, and what comes back.
    pub fn typed(&mut self, lines: Vec<Line>) {
        if self.out.screen.is_none() && (self.prompt.is_open() || !self.held.is_empty()) {
            self.held.push(Box::new(move |b| b.typed(lines)));
        } else {
            self.out.typed(lines);
        }
    }

    /// Steps draw there from now on, until the job ends.
    pub fn open_screen(&mut self) -> Arc<crew::term::Screen> {
        let screen = self.out.open_screen();
        self.terminal.draws(Some(screen.clone()));
        screen
    }

    /// Something the user should know, and doesn't have to answer.
    pub fn tell(&mut self, part: impl Into<Part>) {
        self.tell_all("", vec![part.into()]);
    }

    pub fn tell_all(&mut self, title: &str, parts: Vec<Part>) {
        self.show_text(title, parts, 4);
    }

    /// While a question waits, what it is about stays in view. Everything else comes after the answer.
    pub fn show_text(&mut self, title: &str, parts: Vec<Part>, tenths: u8) {
        if self.prompt.is_open() {
            let title = title.to_string();
            self.held.push(Box::new(move |b| b.show_text(&title, parts, tenths)));
            return;
        }
        self.show_output(tenths);
        self.out.print(title, &parts);
    }

    /// What a run did.
    pub fn show_summary(&mut self, run: Run) {
        if self.prompt.is_open() {
            self.held.push(Box::new(move |b| b.show_summary(run)));
            return;
        }
        if self.out.screen.is_some() {
            return; // a running step draws there
        }
        self.show_output(6);
        self.out.summary(&run, &tr!("SUMMARY"));
    }

    /// The same for one that isn't from just now.
    pub fn show_past(&mut self, run: Run) {
        if self.prompt.is_open() || self.out.screen.is_some() {
            return;
        }
        self.show_output(6);
        let time = date(run.at as f64, "%Y-%m-%d %H:%M");
        self.out.summary(&run, &(tr!("SUMMARY") + &tr!(" OF THE RUN ON {time}", time)));
    }

    // ---------- questions ----------

    /// Prints what it is about in the live output, and waits there for y or n. `then` hears the answer once, in the window. While another question
    /// is open, it waits for its turn: nobody can click on anything then, so it comes from something that goes on in the background.
    pub fn ask(&mut self, ask: Ask, then: impl FnOnce(&mut App, bool) + 'static) {
        self.ask_boxed(ask, Box::new(then));
    }

    fn ask_boxed(&mut self, mut ask: Ask, then: Then) {
        if self.refusing {
            if ask.lapse.is_none() {
                self.later(|app| then(app, false));
            }
            return;
        }
        let other = self.prompt.is_open();
        if other && !ask.at_once {
            self.asked.push((ask, then));
            return;
        }
        if other {
            let lapse = self.prompt.lapse().cloned();
            if lapse.is_some() {
                self.withdraw()
            } else {
                self.answer(false, "")
            }
            let words =
                lapse.map_or_else(|| tr!("This is another question. It can't wait, so the one before it was answered with no."), |lapse| lapse.words);
            ask.parts.insert(0, Part::Warn(words));
        }
        if self.before.is_none() {
            self.before = Some(self.low);
        }
        let lines: usize = ask.parts.iter().map(|p| p.text().matches('\n').count() + 2).sum();
        self.show_output(if lines > 14 {
            8
        } else if lines > 7 {
            6
        } else {
            4
        });
        let of_job = ask.of_job;
        self.asked_by_job = of_job;
        self.out.print_for(&ask.title, &ask.parts, of_job);
        let then: Then = match ask.sure {
            None => then,
            Some((parts, question)) => Box::new(move |app: &mut App, yes| match yes {
                true => app.bridge.ask_boxed(Ask { parts, question, of_job, ..Ask::default() }, then),
                false => then(app, false),
            }),
        };
        self.prompt.open(ask.question, &ask.parts, then);
        self.prompt.lapses(ask.lapse);
        if other || self.withdrawn.take().is_some_and(|then| then.elapsed() < Duration::from_secs(2)) {
            self.prompt.is_other();
        }
        self.hand.ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
    }

    pub fn answer(&mut self, yes: bool, typed: &str) {
        if self.prompt.lapse().is_some_and(Lapse::is_over) {
            return self.lapse(); // it came too late, and nobody hears it any more
        }
        let Some((line, then)) = self.prompt.close(yes, typed) else { return };
        self.out.append_for(&line, self.asked_by_job);
        self.after_question();
        self.later(move |app| then(app, yes));
    }

    /// No to the question that is open, and to those that wait for their turn.
    pub fn refuse(&mut self) {
        if self.prompt.lapse().is_some() {
            self.withdraw()
        } else {
            self.answer(false, "")
        }
        for (_, then) in std::mem::take(&mut self.asked).into_iter().filter(|(ask, _)| ask.lapse.is_none()) {
            self.later(|app| then(app, false));
        }
    }

    /// Takes back what nobody waits for any more.
    fn lapse(&mut self) {
        self.asked.retain(|(ask, _)| !ask.lapse.as_ref().is_some_and(Lapse::is_over));
        let Some(lapse) = self.prompt.lapse() else { return };
        if lapse.is_over() {
            let words = lapse.words.clone();
            self.withdraw();
            self.tell(words);
        } else {
            self.hand.ctx.request_repaint_after(Duration::from_secs(1));
        }
    }

    /// The question is out of date. Nobody hears an answer. Somebody may be about to press a key for it.
    pub fn withdraw(&mut self) {
        if self.prompt.close(false, "").is_some() {
            self.withdrawn = Some(Instant::now());
            self.after_question();
        }
    }

    /// The admin helper tries something out, and takes it back after this time unless the user wants to keep it. No answer means no.
    pub fn try_out(&mut self, seconds: u64) {
        let until = Instant::now() + Duration::from_secs(seconds);
        let about = tr!("Try whether all that you need still works. Without a yes in time, all goes back to how it was before.");
        self.ask(Ask { of_job: true, ..Ask::new(countdown(until)).part(about).at_once() }, |app, keep| {
            app.bridge.trial = None;
            if keep { app.bridge.admin.stay() } else { app.bridge.admin.cancel() }
        });
        self.trial = Some((until, self.again(Duration::from_millis(200), |_| (), |app, ()| app.bridge.count())));
    }

    fn count(&mut self) {
        match self.trial {
            Some((until, _)) if Instant::now() < until => self.prompt.reword(countdown(until)),
            Some(_) => self.give_back(),
            None => {}
        }
    }

    /// The time is over, or the step is.
    fn give_back(&mut self) {
        if self.trial.take().is_some() {
            self.withdraw();
        }
    }

    /// All is as it was before, and what had to wait comes now.
    fn after_question(&mut self) {
        if let Some(before) = self.before.take() {
            self.low = before;
        }
        self.out.paint();
        for show in std::mem::take(&mut self.held) {
            show(self);
        }
    }

    // ---------- jobs ----------

    /// Runs `work` in a thread. `done` hears in the window what came out, or what went wrong inside. Only one job runs at a time.
    pub fn start<T: Send + 'static>(
        &mut self,
        how: How,
        work: impl FnOnce(&Work) -> T + Send + 'static,
        done: impl FnOnce(&mut App, Result<T, String>) + Send + 'static,
    ) {
        if self.job.is_some() {
            return;
        }
        let now = Instant::now();
        let stop = Arc::new(AtomicBool::new(false));
        let shell = self.terminal.shell(&how.doing);
        self.job = Some(Job {
            stop: stop.clone(),
            doing: how.doing,
            started: now,
            heard: now,
            said: now,
            told_quiet: false,
            counted: String::new(),
            done: 0,
            steps: how.steps,
            stoppable: how.stoppable,
            stopping: false,
            stop_words: None,
            download: None,
            loads: false,
            watch: None,
            changing: false,
            root_step: false,
            fix: String::new(),
            closing: Closing::default(),
            stopper: None,
            cut_short: None,
            thread: None,
        });
        self.ticked = now;
        let there = Work { stop, ..self.elsewhere(Some(shell)) };
        let thread = std::thread::spawn(move || {
            let result = there.whole(work);
            there.act(move |app| {
                app.bridge.end_job();
                done(app, result);
            });
        });
        if let Some(job) = &mut self.job {
            job.thread = Some(thread);
        }
    }

    /// The window closes. A step that runs in the app itself is finished before the app ends, and nothing after it starts.
    pub fn leave(&mut self) {
        let Some(mut job) = self.job.take() else { return };
        job.stop.store(true, Ordering::SeqCst);
        let cut = job.cut();
        if cut != Cut::Finishes {
            self.admin.cancel();
        }
        if let (true, true, Some(note)) = (job.changing, job.root_step, &job.cut_short) {
            note(&job.fix, cut);
        }
        if let Some(stopper) = job.stopper.as_ref().filter(|_| cut == Cut::Stopped) {
            stopper.stop();
        }
        if job.changing
            && !job.root_step
            && let Some(thread) = job.thread.take()
        {
            // until then, neither a scheduled run nor a new window may change something
            let turn = self.turn.take();
            self.finish_first(move || {
                let _ = thread.join();
                drop(turn);
            });
        }
    }

    /// shell: shows the commands.
    fn elsewhere(&self, shell: Option<Shell>) -> Work {
        let shell = shell.map(Arc::new);
        let pc = self.pc.clone().typing(shell.clone().map(|shell| shell as Arc<dyn Typist>));
        Work {
            pc,
            system: self.system.clone(),
            admin: self.admin.clone(),
            hand: self.hand.clone(),
            stop: Arc::default(),
            shell,
            printed: Arc::default(),
        }
    }

    /// The same for what a page looks up by itself, next to the job. It can't be stopped.
    pub fn aside<T: Send + 'static>(
        &mut self,
        work: impl FnOnce(&Work) -> T + Send + 'static,
        done: impl FnOnce(&mut App, Result<T, String>) + Send + 'static,
    ) {
        self.beside(self.tells(), work, done);
    }

    /// The same for what writes something down: closing the window waits for it.
    pub fn saves<T: Send + 'static>(
        &mut self,
        work: impl FnOnce(&Work) -> T + Send + 'static,
        done: impl FnOnce(&mut App, Result<T, String>) + Send + 'static,
    ) {
        let there = self.elsewhere(self.tells().then(|| self.terminal.other_shell()));
        self.finish_first(move || {
            let result = there.whole(work);
            there.act(move |app| done(app, result));
        });
    }

    /// The same for what comes back every now and then. The live output says nothing about it.
    pub fn quietly<T: Send + 'static>(
        &mut self,
        work: impl FnOnce(&Work) -> T + Send + 'static,
        done: impl FnOnce(&mut App, Result<T, String>) + Send + 'static,
    ) {
        self.beside(false, work, done);
    }

    fn beside<T: Send + 'static>(
        &mut self,
        shown: bool,
        work: impl FnOnce(&Work) -> T + Send + 'static,
        done: impl FnOnce(&mut App, Result<T, String>) + Send + 'static,
    ) {
        let there = self.elsewhere(shown.then(|| self.terminal.other_shell()));
        std::thread::spawn(move || {
            let result = there.whole(work);
            there.act(move |app| done(app, result));
        });
    }

    /// The PC, with the commands of a page's look-up in the live output.
    pub fn told(&self) -> Pc {
        self.elsewhere(self.tells().then(|| self.terminal.other_shell())).pc
    }

    /// Pages show with which commands they look something up. After a job, they look again by themselves. Nobody has asked for that, and the summary
    /// has to stay at the end of the live output.
    fn tells(&self) -> bool {
        !self.settled && self.settings.on(LOOK_UPS, true)
    }

    /// The same again and again: the next one begins so long after the last one has begun, but not before the window has taken that in, and there is
    /// a rest in between in any case.
    pub fn again<T: Send + 'static>(
        &self,
        pause: Duration,
        look: impl FnMut(&Work) -> T + Send + 'static,
        then: impl Fn(&mut App, T) + Send + Sync + 'static,
    ) -> Again {
        self.over_and_over(false, pause, look, then)
    }

    /// The same, but the live output shows the commands of the first time.
    pub fn told_once<T: Send + 'static>(
        &self,
        pause: Duration,
        look: impl FnMut(&Work) -> T + Send + 'static,
        then: impl Fn(&mut App, T) + Send + Sync + 'static,
    ) -> Again {
        self.over_and_over(self.tells(), pause, look, then)
    }

    fn over_and_over<T: Send + 'static>(
        &self,
        told: bool,
        pause: Duration,
        mut look: impl FnMut(&Work) -> T + Send + 'static,
        then: impl Fn(&mut App, T) + Send + Sync + 'static,
    ) -> Again {
        let (wake, hear) = channel();
        let (mut first, quiet, then) = (told.then(|| self.elsewhere(Some(self.terminal.other_shell()))), self.elsewhere(None), Arc::new(then));
        std::thread::spawn(move || {
            loop {
                let there = first.as_ref().unwrap_or(&quiet);
                let begun = Instant::now();
                if let Ok(found) = whole(|| look(there)) {
                    let ((say, taken), then) = (channel::<()>(), then.clone());
                    there.act(move |app| {
                        then(app, found);
                        let _ = say.send(());
                    });
                    if taken.recv().is_err() {
                        return; // the window is gone
                    }
                }
                first = None;
                if let Err(RecvTimeoutError::Disconnected) = hear.recv_timeout(pause.saturating_sub(begun.elapsed()).max(pause / 3)) {
                    return;
                }
                hear.try_iter().for_each(drop);
            }
        });
        Again(wake)
    }

    /// The same for what has to be finished before the app ends.
    pub fn finish_first(&mut self, work: impl FnOnce() + Send + 'static) {
        let mut all = self.unfinished.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|t| !t.is_finished());
        all.push(std::thread::spawn(work));
    }

    /// Something of that is still at work.
    pub fn is_unfinished(&self) -> bool {
        self.unfinished.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|t| !t.is_finished())
    }

    fn end_job(&mut self) {
        self.give_back(); // nobody hears an answer any more
        self.job = None;
        self.turn = None;
        (self.ended, self.settled) = (true, true);
        self.terminal.draws(None);
        if self.out.screen.is_none() {
            return;
        }
        if self.prompt.is_open() {
            self.held.push(Box::new(|b| b.out.close_screen()));
        } else {
            self.out.close_screen();
        }
    }

    /// Before anything is changed: not at the same time as a scheduled run or another window. Given back when the job ends.
    pub fn take_turn(&mut self) -> bool {
        self.turn = instance::hold(&self.pc, schedrun::WORK_LOCK);
        self.turn.is_some()
    }

    /// What writes the running step down when the window closes. It hears which one that is, and what becomes of it.
    pub fn on_close(&mut self, note: impl Fn(&str, Cut) + 'static) {
        if let Some(job) = &mut self.job {
            job.cut_short = Some(Box::new(note));
        }
    }

    pub fn set_doing(&mut self, text: String) {
        if let Some(job) = &mut self.job {
            let now = Instant::now();
            (job.doing, job.started, job.heard, job.said) = (text, now, now, now);
            (job.told_quiet, job.counted) = (false, String::new());
        }
    }

    /// An update first downloads, which can be cancelled, and then installs, which can't. "load" is both in one, and can be called off.
    pub fn set_phase(&mut self, phase: &str) {
        let now = self.pc.steady();
        if let Some(job) = &mut self.job {
            job.download = (phase == "download").then(|| Download::new(now));
            job.loads = phase == "load";
            job.heard = Instant::now();
            if job.stopping && job.can_be_called_off() {
                self.admin.cancel(); // Stop was pressed a moment before it could be cancelled
            }
        }
    }

    pub fn request_stop(&mut self) {
        let Some(job) = &mut self.job else { return };
        job.stop.store(true, Ordering::SeqCst);
        job.stopping = true;
        if job.hears_stop() {
            self.admin.cancel();
        }
        if let Some(stopper) = &job.stopper {
            stopper.stop();
        }
        // what somebody else asks has nothing to do with the job
        if self.prompt.lapse().is_none() {
            self.answer(false, "");
        }
        let (others, asked) = std::mem::take(&mut self.asked).into_iter().partition(|(ask, _)| ask.lapse.is_some());
        self.asked = others;
        for (_, then) in asked as Vec<(Ask, Then)> {
            self.later(|app| then(app, false));
        }
    }

    /// The words of the stop button, if there is one now.
    pub fn stop_words(&self) -> Option<String> {
        let job = self.job.as_ref().filter(|j| j.stoppable)?;
        Some(match job {
            _ if job.stopping => tr!("Stopping…"),
            _ if job.download.is_some() => tr!("Cancel the download"),
            _ if job.loads => tr!("Stop the installation"),
            _ => job.stop_words.clone().unwrap_or_else(|| tr!("Stop after this step")),
        })
    }

    /// How much of the job is done. None: nobody knows.
    pub fn share(&self) -> Option<f32> {
        let job = self.job.as_ref()?;
        if let Some(download) = &job.download {
            return (download.total > 0).then(|| download.done() as f32 / download.total as f32);
        }
        (job.steps > 0).then(|| job.done as f32 / job.steps as f32)
    }

    /// The line above the live output. Its end can be cut off, so the clock comes first.
    pub fn busy_words(&self) -> String {
        let Some(job) = &self.job else { return String::new() };
        let secs = job.started.elapsed().as_secs();
        let text = match (&job.download, &job.watch) {
            (Some(download), _) => download.text(self.pc.steady()),
            (None, Some(watch)) => {
                let doing = if watch.words.is_empty() { &job.doing } else { &watch.words };
                match watch.stalled(Instant::now()) {
                    Some(quiet) => tr!("No sign of life for {time}: {doing}", time = live::minutes(quiet as f64), doing),
                    None if job.counted.is_empty() => doing.clone(),
                    None => job.counted.clone(),
                }
            }
            _ => job.doing.clone(),
        };
        format!("{}:{:02}  {text}", secs / 60, secs % 60)
    }

    /// Once a second while something runs: what it is doing, and whether it still does anything.
    pub fn tick(&mut self) {
        self.out_paint();
        self.lapse();
        self.try_opensnitch();
        let now = Instant::now();
        if self.job.is_none() || now.duration_since(self.ticked) < Duration::from_secs(1) {
            return;
        }
        self.ticked = now;
        let steady = self.pc.steady();
        let mut lines = vec![];
        let Some(job) = &mut self.job else { return };
        if job.stopping && job.hears_stop() {
            self.admin.cancel(); // the helper forgets one that comes before the step
        }
        if let Some(download) = &job.download {
            if download.quiet(steady) && !job.told_quiet {
                job.told_quiet = true;
                lines.push(tr!(
                    "Nothing has arrived for a while. The package manager gives up on a silent mirror by itself and tries another one. You can wait, or press \"Cancel the download\": nothing is installed yet."
                ));
            }
        } else if let Some(watch) = &mut job.watch {
            // what the running step is doing: when that changes, when it is silent for long, and when it really seems stuck
            let changed = watch.look(&self.pc, now, job.heard);
            let doing = if watch.words.is_empty() { &job.doing } else { &watch.words };
            if changed && !watch.words.is_empty() {
                let long = if watch.long { tr!(", which can take several minutes") } else { String::new() };
                lines.push(format!("   ... {}{long}", watch.words));
                job.said = now;
            }
            if let Some(quiet) = watch.stalled(now) {
                if !job.told_quiet {
                    job.told_quiet = true;
                    let other = live::other_manager(&self.pc, &[watch.root()].into());
                    let why = match other {
                        Some(other) => tr!("It is probably waiting for {other}, which is also running.", other),
                        None => tr!("It may be waiting for the network or for another program."),
                    };
                    let head =
                        tr!("No sign of life for {time}: no output, no processor time and no new programs. ", time = live::minutes(quiet as f64));
                    lines.push(head + &why + &tr!(" Don't turn the PC off: it may be in the middle of an installation."));
                }
            } else {
                job.told_quiet = false;
                if now.duration_since(job.heard.max(job.said)) >= Duration::from_secs(60) {
                    let x = if *doing == job.doing { tr!("busy") } else { doing.clone() };
                    lines.push(tr!("   ... still {x}, {time} so far", x, time = live::minutes(now.duration_since(watch.since).as_secs_f64())));
                    job.said = now;
                }
            }
        }
        lines.into_iter().for_each(|l| self.append(l));
    }

    /// While a question waits, what it is about stays in view.
    fn out_paint(&mut self) {
        if !self.prompt.is_open() {
            self.out.paint();
        }
    }

    // ---------- other programs ----------

    /// Opens a file, a folder or a page in the program that the desktop has for it.
    pub fn open(&mut self, what: impl AsRef<OsStr>) {
        let what = what.as_ref(); // a path can have a name that isn't text
        if self.pc.made_up() {
            self.opened.push(what.to_string_lossy().into_owned());
            return;
        }
        let Some(mut command) = self.pc.command(&["xdg-open".as_ref(), what]) else {
            self.tell(tr!("Nothing on this PC can open {what}.", what = what.to_string_lossy()));
            return;
        };
        use std::os::unix::process::CommandExt;
        use std::process::Stdio;
        // on some desktops it runs until that program is closed, so don't wait for it
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
        command.env_clear().envs(self.pc.env_of_user());
        let program = OsStr::new("xdg-open");
        self.pc.clone().typing(Some(Arc::new(self.terminal.other_shell()))).types(&[program, what]);
        if let Ok(mut child) = command.spawn() {
            std::thread::spawn(move || child.wait());
        }
    }
}

/// What went wrong inside, as words.
pub fn whole<T>(work: impl FnOnce() -> T) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(work)).map_err(|e: Box<dyn Any + Send>| {
        let words = e.downcast_ref::<String>().map(String::as_str).or_else(|| e.downcast_ref::<&str>().copied());
        words.unwrap_or("error").into()
    })
}
