// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The window on the real desktop: how it opens, how it hears from the desktop and from a second start, and how the app ends.

use std::cell::Cell;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use crew::admin::Admin;
use crew::desk::{self, Desk};
use crew::hwinfo::Screen;
use crew::instance::Only;
use crew::moving::{self, Brought};
use crew::pc::{Pc, Stopper};
use crew::{alerts, names, notices, renew, schednote, schedule, tr};
use eframe::glow::{self, HasContext as _};
use eframe::{Frame, NativeOptions, Renderer, UserEvent};
use egui::{Context, Ui, ViewportBuilder, ViewportCommand};
use winit::event_loop::EventLoop;
use winit::platform::run_on_demand::EventLoopExtRunOnDemand as _;
use winit::window::Window;

use crate::app::App;
use crate::bridge::whole;
use crate::wayland::Wayland;
use crate::{frame, logo, software};

/// The option to draw without the graphics card.
pub const NO_OPENGL: &str = "--no-opengl";

/// Says why the app can't start, in a window if the system has any program for that.
pub fn cannot_start(pc: &Pc, why: &str) -> ExitCode {
    eprintln!("{why}");
    let name = names::NAME;
    let head = tr!("Tux Crew can't start");
    let ways: [&[&str]; 4] = [
        &["kdialog", "--title", name, "--error", why],
        &["zenity", "--error", "--title", name, "--width", "420", "--no-markup", "--text", why],
        &["xmessage", why],
        &["notify-send", "-a", name, "-i", &notices::icon(pc), &head, why],
    ];
    if let Some(way) = ways.iter().find(|w| pc.have(w[0])) {
        pc.run_for(600.0, *way);
    }
    ExitCode::FAILURE
}

/// What to do about the one library that a very small desktop may not have.
fn with_package(why: String) -> String {
    if !why.contains("libxkbcommon-x11") {
        return why;
    }
    why + " " + &tr!("Install the package libxkbcommon-x11. Debian, Ubuntu and openSUSE call it libxkbcommon-x11-0.")
}

fn no_window(why: impl std::fmt::Display) -> String {
    tr!("Tux Crew can't open its window. {why}", why = why.to_string())
}

type Unfinished = Arc<Mutex<Vec<JoinHandle<()>>>>;

/// What the end of the program needs to know about the window.
#[derive(Default)]
struct Rest {
    only: Only,
    unfinished: Unfinished,
    /// It was closed by the user, and didn't just disappear.
    closed: bool,
    /// Then the new version is to open.
    again: bool,
}

/// Everything that the app needs to begin, for the first window that opens.
pub struct Start {
    pc: Pc,
    admin: Arc<dyn Admin>,
    desk: Desk,
    show_last: bool,
    brought: Option<Brought>,
    wayland: Option<Wayland>,
    /// OpenGL is on trial as long as this file is there.
    trial: Option<PathBuf>,
    rest: Arc<Mutex<Rest>>,
}

impl Start {
    pub fn shell(self, ctx: &Context, window: &Arc<Window>) -> Shell {
        let Start { pc, admin, desk, show_last, brought, wayland, trial, rest } = self;
        let mut app = App::new(pc.clone(), admin, desk, ctx);
        app.bridge.screens = screens(window);
        app.bridge.frames = wayland.as_ref().is_none_or(Wayland::draws_frames);
        if let Some(wayland) = &wayland {
            wayland.wear(&**window, &[48, 128, 256].map(logo::icon_of));
        }
        app.brought = brought;
        let hand = app.bridge.hand.clone();
        let watch = desk::watch(&pc, move || hand.act(App::follow));
        if show_last || schednote::untold(&pc).is_some() {
            app.show_last_run();
        } else {
            app.begin();
        }
        let hand = app.bridge.hand.clone();
        let listener = move |wish: &str| {
            let wish = wish.to_string();
            hand.act(move |app| app.come_forward(&wish));
        };
        let mut all = lock(&rest);
        all.only.listen(&pc, listener);
        all.unfinished = app.bridge.unfinished.clone();
        drop(all);
        let late = pc.clone();
        std::thread::spawn(move || {
            schedule::resume(&late);
            moving::tidy(&late);
            renew::tidy(&late);
        });
        Shell { app, trial, decorated: None, watch, focused: true, window: window.clone(), wayland, rest }
    }
}

fn lock<T>(what: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    what.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Shell {
    app: App,
    /// To be removed when the first picture is there.
    trial: Option<PathBuf>,
    /// Is there a frame from the desktop now?
    decorated: Option<bool>,
    /// Listens to the desktop.
    watch: Stopper,
    focused: bool,
    window: Arc<Window>,
    wayland: Option<Wayland>,
    rest: Arc<Mutex<Rest>>,
}

impl Drop for Shell {
    /// Also when the window goes without being closed: the connection to the desktop can end, or the graphics driver can give up.
    fn drop(&mut self) {
        self.watch.stop(); // it wouldn't notice that nobody hears it any more
        self.app.leave();
    }
}

/// Asks the window system for the screens, as often as it is called.
fn screens(window: &Arc<Window>) -> Box<dyn Fn() -> Vec<Screen>> {
    let window = Arc::downgrade(window);
    Box::new(move || {
        let Some(window) = window.upgrade() else { return vec![] };
        let (here, main) = (window.current_monitor(), window.primary_monitor());
        let all = window.available_monitors().map(|monitor| {
            let size = monitor.size();
            let scale = match monitor.scale_factor() {
                _ if here.as_ref() == Some(&monitor) => window.scale_factor(),
                // Wayland has no main screen, and says 2 for a screen with 125%
                n if main.is_none() && n > 1.0 => 0.0,
                n => n,
            };
            Screen {
                name: monitor.name().unwrap_or_default(),
                width: size.width,
                height: size.height,
                hz: monitor.refresh_rate_millihertz().map_or(0.0, |hz| f64::from(hz) / 1000.0),
                scale,
                main: main.as_ref().map(|main| *main == monitor),
                ..Screen::default()
            }
        });
        all.filter(|s| s.width > 0 && s.height > 0).collect()
    })
}

impl Shell {
    /// To be called before every frame, and now and then while the window can't be seen.
    pub fn think(&mut self, ctx: &Context) {
        if ctx.cumulative_pass_nr() > 1
            && let Some(file) = self.trial.take()
        {
            let _ = std::fs::remove_file(file);
        }
        self.app.think(ctx);
        let (closing, focused) = ctx.input(|i| (i.viewport().close_requested(), i.viewport().focused.unwrap_or(true)));
        if closing {
            if self.app.may_close() {
                let mut rest = lock(&self.rest);
                (rest.closed, rest.again) = (true, self.app.again);
            } else {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
        }
        // not every desktop says that its look was changed. Whoever did that comes back to this window afterwards
        if focused && !self.focused {
            self.app.follow();
        }
        self.focused = focused;
        if let Some(token) = self.app.permission.take() {
            let raised = self.wayland.as_ref().filter(|_| !token.is_empty()).and_then(|w| w.activate(&self.window, &token));
            if raised.is_none() {
                ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(egui::UserAttentionType::Critical));
            }
        }
        let b = &self.app.bridge;
        let decorated = !frame::wanted(&b.system.desktop, b.frames);
        if self.decorated != Some(decorated) {
            if self.decorated.is_some() {
                ctx.send_viewport_cmd(ViewportCommand::Decorations(decorated));
            }
            self.decorated = Some(decorated);
        }
    }

    pub fn draw(&mut self, ui: &mut Ui) {
        self.app.draw(ui);
    }
}

impl eframe::App for Shell {
    fn logic(&mut self, ctx: &Context, _frame: &mut Frame) {
        self.think(ctx);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut Frame) {
        self.draw(ui);
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }

    fn persist_egui_memory(&self) -> bool {
        false
    }
}

/// Without a graphics card, Mesa draws with the processor and needs many times what our own painter does. Who asked for that gets it.
fn slow(pc: &Pc, gl: Option<&Arc<glow::Context>>) -> bool {
    // SAFETY: only asks for a name, and eframe has made this context the current one
    let name = gl.map_or_else(String::new, |gl| unsafe { gl.get_parameter_string(glow::RENDERER) }).to_lowercase();
    ["llvmpipe", "softpipe", "software rasterizer"].iter().any(|slow| name.contains(slow)) && pc.env("LIBGL_ALWAYS_SOFTWARE").is_none()
}

/// A file that is there while OpenGL starts. When it is still there at the next start, the graphics driver crashed or hung. It goes with the
/// session, so after the next login OpenGL has another chance, and at the latest after the next start of the PC.
fn trial(pc: &Pc) -> PathBuf {
    names::runtime(pc).join(format!("{}.opengl", names::ID))
}

/// Stands for the time since this PC was started.
fn boot(pc: &Pc) -> String {
    pc.word("/proc/sys/kernel/random/boot_id")
}

/// Opens the window with OpenGL. Gives back what it didn't need when that doesn't work here.
fn with_opengl(events: &mut EventLoop<UserEvent>, viewport: ViewportBuilder, start: Start, trial: &Path) -> Result<Option<Start>, String> {
    let _ = std::fs::write(trial, boot(&start.pc));
    let file = trial.to_path_buf();
    let options = NativeOptions { viewport, renderer: Renderer::Glow, ..NativeOptions::default() };
    let start = Rc::new(Cell::new(Some(start)));
    let taken = start.clone();
    let creator: eframe::AppCreator<'_> = Box::new(move |cc| {
        let (start, window) = (taken.take().ok_or("closed")?, cc.winit_window().ok_or("no window")?);
        if slow(&start.pc, cc.gl.as_ref()) {
            taken.set(Some(start));
            return Err("it would only be slower".into());
        }
        Ok(Box::new(Start { trial: Some(file), ..start }.shell(&cc.egui_ctx, window)))
    });
    let mut program = eframe::create_native(names::NAME, options, creator, events);
    let result = events.run_app_on_demand(&mut program);
    let _ = std::fs::remove_file(trial);
    result.map(|()| start.take()).map_err(|e| e.to_string())
}

pub fn open(pc: &Pc, admin: Arc<dyn Admin>, show_last: bool, brought: Option<Brought>, opengl: bool) -> ExitCode {
    let mut only = Only::default();
    match other(&mut only, pc, if show_last { notices::SHOW } else { "" }) {
        Other::None => {}
        Other::Came => {
            println!("{}", tr!("Tux Crew is already open. Its window comes to the front."));
            return ExitCode::SUCCESS;
        }
        Other::Stuck => {
            return cannot_start(
                pc,
                &tr!(
                    "Tux Crew is already open, but its window doesn't answer. End it with the task manager of your desktop, or sign out and in again. Then start it once more."
                ),
            );
        }
    }
    // what stays from last time is brought up to date. The app itself works without this
    let _ = moving::settle(pc);
    let _ = schedule::look_after(pc);
    let _ = alerts::look_after(pc);
    let desk = desk::ask(pc, false);
    let desktop = crew::system::desktop(pc);
    // without one of its libraries it doesn't give an error, it panics
    let mut events = match whole(|| EventLoop::<UserEvent>::with_user_event().build()).and_then(|built| built.map_err(|e| e.to_string())) {
        Ok(events) => events,
        Err(why) => return cannot_start(pc, &no_window(with_package(why))),
    };
    let wayland = Wayland::of(&events);
    let frames = wayland.as_ref().is_none_or(Wayland::draws_frames);
    let own_frame = frame::wanted(&desktop, frames);
    let viewport = ViewportBuilder::default()
        .with_app_id(names::ID)
        .with_title(names::NAME)
        .with_inner_size([1000.0, 760.0])
        .with_min_inner_size([480.0, 420.0])
        .with_decorations(!own_frame)
        .with_icon(logo::icon());
    let rest = Arc::new(Mutex::new(Rest { only, ..Rest::default() }));
    let start = Start { pc: pc.clone(), admin, desk, show_last, brought, wayland, trial: None, rest: rest.clone() };
    let trial = trial(pc);
    let chosen = opengl;
    let opengl = opengl && !has_failed(pc, &trial);
    let left = if opengl { with_opengl(&mut events, viewport.clone(), start, &trial) } else { Ok(Some(start)) };
    let result = left.and_then(|left| left.map_or(Ok(()), |start| software::run(&mut events, viewport, start)));
    drop(events); // the window only disappears for certain with the connection to the window system
    let Rest { only, unfinished, closed, again } = std::mem::take(&mut *lock(&rest));
    // a new window can open now, while this process finishes what it has begun
    drop(only);
    if closed && result.is_ok() {
        renew::worked(pc);
        if again && let Err(e) = renew::start(pc, if chosen { &[][..] } else { &[NO_OPENGL] }) {
            eprintln!("{}", tr!("The new version can't be started: {e}", e = e.to_string()));
        }
    }
    let threads = std::mem::take(&mut *lock(&unfinished));
    threads.into_iter().for_each(|t| drop(t.join()));
    match result {
        // what still runs only reads, or is finished by the helper: don't wait for it
        Ok(()) if closed || !opengl => std::process::exit(0),
        // the graphics driver gave up
        Ok(()) => cannot_start(pc, &no_window(std::process::Command::new("/proc/self/exe").arg(NO_OPENGL).exec())),
        Err(e) => cannot_start(pc, &no_window(e)),
    }
}

/// Did it crash or hang since this PC was started? Without a folder that goes with the session, the file is there for longer.
fn has_failed(pc: &Pc, trial: &Path) -> bool {
    std::fs::read_to_string(trial).is_ok_and(|text| text == boot(pc))
}

/// What became of the window that is open already.
#[derive(Debug, PartialEq)]
enum Other {
    /// There is none, so this is the first one.
    None,
    Came,
    Stuck,
}

/// How often it is asked, once a second. One that is just opening needs a moment.
const TRIES: u32 = 5;

/// Calls the window that is open already to the front.
fn other(only: &mut Only, pc: &Pc, wish: &str) -> Other {
    for n in 0..TRIES {
        if n > 0 {
            pc.sleep(1.0);
        }
        if only.first(pc) {
            return Other::None;
        }
        if only.call_first(pc, wish) {
            return Other::Came;
        }
    }
    Other::Stuck
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOOT: &str = "/proc/sys/kernel/random/boot_id";

    #[test]
    fn opengl_gets_another_chance_after_a_restart() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        pc.put(BOOT, "one\n");
        let trial = folder.path().join("trial");
        assert!(!has_failed(&pc, &trial));
        std::fs::write(&trial, boot(&pc)).unwrap();
        assert!(has_failed(&pc, &trial));
        pc.put(BOOT, "two\n");
        assert!(!has_failed(&pc, &trial));
    }

    /// One that is just opening doesn't answer yet. One that hangs only does so if it was open before: the answer comes from another thread, as a
    /// window that is minimized may draw nothing until it comes to the front.
    #[test]
    fn the_window_that_is_open_already() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        std::fs::create_dir_all(names::runtime(&pc)).unwrap();
        let (mut one, mut two) = (Only::default(), Only::default());
        assert_eq!(other(&mut one, &pc, ""), Other::None);
        let begun = pc.steady();
        assert_eq!(other(&mut two, &pc, ""), Other::Stuck);
        assert!(pc.steady() - begun >= 3.0);
        one.listen(&pc, |_| {});
        assert_eq!(other(&mut two, &pc, ""), Other::Came);
        drop(one);
        assert_eq!(other(&mut two, &pc, ""), Other::None);
    }
}
