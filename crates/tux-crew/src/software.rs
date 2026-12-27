// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The window where OpenGL doesn't work. The app in it is the same: only the drawing is done by our own painter, and the picture goes to the window
//! system as it is. Frames in which nothing changed cost next to nothing, and of the others only the changed part is drawn.

use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crew_paint::{Area, Canvas, Changes};
use eframe::UserEvent;
use egui::{Context, FullOutput, RawInput, ViewportBuilder, ViewportCommand, ViewportEvent, ViewportId, ViewportInfo, vec2};
use egui_winit::accesskit_winit::WindowEvent as Reader;
use softbuffer::Surface;
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::platform::wayland::ActiveEventLoopExtWayland as _;
use winit::window::{Window, WindowId};

use crate::shell::{Shell, Start};

/// Wayland holds back the drawing of a window that nobody sees. After this time the app goes on without it.
const UNSEEN: Duration = Duration::from_millis(250);
/// No screen shows more pictures than one in this time, as far as anyone would notice.
const PACE: Duration = Duration::from_millis(15);
const TEXTURE: usize = 8192;

struct Open {
    shell: Shell,
    ctx: Context,
    input: egui_winit::State,
    info: ViewportInfo,
    surface: Surface<Arc<Window>, Arc<Window>>,
    window: Arc<Window>,
    canvas: Canvas,
    changes: Changes,
    /// Where the last frames looked different from the ones before them, the newest first.
    recent: [Area; 3],
    /// The scale and the colour of the ground of the last frame.
    drawn: Option<(f32, egui::Color32)>,
    /// What came in while nothing was drawn.
    kept: RawInput,
    next: Option<Instant>,
    /// When the last frame was drawn.
    last: Option<Instant>,
    /// We asked for a new frame, and waited since then.
    asked: Option<Instant>,
    /// X11 forgets parts of the window when something was in front of it, and winit doesn't tell that from the frames that we ask for. So there
    /// it gets the whole picture every time, which costs less than a millisecond.
    forgets: bool,
}

struct Program {
    start: Option<Start>,
    builder: ViewportBuilder,
    proxy: EventLoopProxy<UserEvent>,
    open: Option<Open>,
    failed: Option<String>,
}

/// Opens the window, and returns when it is closed.
pub fn run(events: &mut EventLoop<UserEvent>, builder: ViewportBuilder, start: Start) -> Result<(), String> {
    use winit::platform::run_on_demand::EventLoopExtRunOnDemand as _;
    let mut program = Program { start: Some(start), builder, proxy: events.create_proxy(), open: None, failed: None };
    events.run_app_on_demand(&mut program).map_err(|e| e.to_string())?;
    program.failed.map_or(Ok(()), Err)
}

/// As eframe does it: a window that is larger than every screen would be hard to use.
fn fitting(mut builder: ViewportBuilder, events: &ActiveEventLoop) -> ViewportBuilder {
    let screens = events.available_monitors().map(|m| m.size().to_logical::<f32>(m.scale_factor()));
    let most = screens.map(|s| vec2(s.width, s.height)).fold(vec2(0.0, 0.0), egui::Vec2::max);
    if most.min_elem() > 0.0 {
        builder.inner_size = builder.inner_size.map(|size| size.min(most));
    }
    builder
}

impl Program {
    fn open(&mut self, events: &ActiveEventLoop) -> Result<Open, String> {
        let start = self.start.take().ok_or("closed")?;
        let ctx = Context::default();
        ctx.set_embed_viewports(false);
        ctx.options_mut(|o| o.max_passes = 2.try_into().unwrap_or(o.max_passes));
        ctx.add_font_provider(Arc::new(egui_system_font_provider::SystemFontProvider::new()));
        let builder = fitting(self.builder.clone(), events).with_visible(false);
        let window = Arc::new(egui_winit::create_window(&ctx, events, &builder).map_err(|e| e.to_string())?);
        let screen = softbuffer::Context::new(window.clone()).map_err(|e| e.to_string())?;
        let surface = Surface::new(&screen, window.clone()).map_err(|e| e.to_string())?;
        let scale = window.scale_factor() as f32;
        let mut input = egui_winit::State::new(ctx.clone(), ViewportId::ROOT, events, Some(scale), window.theme(), Some(TEXTURE));
        let mut info = ViewportInfo::default();
        egui_winit::update_viewport_info(&mut info, &ctx, &window, true);
        let proxy = egui::mutex::Mutex::new(self.proxy.clone());
        ctx.set_request_repaint_callback(move |info| {
            let (viewport_id, when, cumulative_pass_nr) = (info.viewport_id, Instant::now() + info.delay, info.current_cumulative_pass_nr);
            let _ = proxy.lock().send_event(UserEvent::RequestRepaint { viewport_id, when, cumulative_pass_nr });
        });
        input.init_accesskit(events, &window, self.proxy.clone());
        let shell = start.shell(&ctx, &window);
        Ok(Open {
            shell,
            ctx,
            input,
            info,
            surface,
            window,
            canvas: Canvas::default(),
            changes: Changes::default(),
            recent: [Area::default(); 3],
            drawn: None,
            kept: RawInput::default(),
            next: Some(Instant::now()),
            last: None,
            asked: None,
            forgets: !events.is_wayland(),
        })
    }

    /// Runs what is due, and says when there is something to do again.
    fn look(&mut self, events: &ActiveEventLoop) {
        let Some(open) = &mut self.open else { return events.set_control_flow(ControlFlow::Wait) };
        let now = Instant::now();
        let mut goes_on = true;
        if open.next.is_some_and(|at| at <= now) {
            open.next = None;
            if open.info.visible() == Some(false) {
                goes_on = open.unseen(events);
            } else {
                open.window.request_redraw();
                open.asked.get_or_insert(now);
            }
        } else if open.asked.is_some_and(|at| at + UNSEEN <= now) {
            open.asked = None;
            goes_on = open.unseen(events);
        }
        self.after(events, Ok(goes_on));
    }

    fn after(&mut self, events: &ActiveEventLoop, result: Result<bool, String>) {
        if let Err(e) = &result {
            self.failed = Some(e.clone());
        }
        if result != Ok(true) {
            self.open = None; // the window has to go while the event loop still runs
            return events.exit();
        }
        if let Some(open) = &self.open {
            let next = open.next.into_iter().chain(open.asked.map(|at| at + UNSEEN)).min();
            events.set_control_flow(next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
        }
    }
}

impl Open {
    fn soon(&mut self, at: Instant) {
        let at = self.last.map_or(at, |last| at.max(last + PACE));
        self.next = Some(self.next.map_or(at, |next| next.min(at)));
    }

    fn take_input(&mut self) -> RawInput {
        egui_winit::update_viewport_info(&mut self.info, &self.ctx, &self.window, false);
        let new = self.input.take_egui_input(&self.window);
        let mut input = std::mem::take(&mut self.kept);
        input.append(new);
        input.viewports = std::iter::once((ViewportId::ROOT, self.info.clone())).collect();
        input
    }

    /// Carries out what the app asked for. False when the window should close.
    fn follow(&mut self, closing: bool, commands: Vec<ViewportCommand>) -> bool {
        let stays = !closing || commands.contains(&ViewportCommand::CancelClose);
        let mut other = vec![]; // copying and pasting by command, and pictures of the window: this app has none of it
        egui_winit::process_viewport_commands(&self.ctx, &mut self.info, commands, &self.window, &mut other);
        if !self.info.events.is_empty() {
            self.ctx.request_repaint(); // it wants to close itself
        }
        stays
    }

    /// Lets the app think while its window can't be seen.
    fn unseen(&mut self, events: &ActiveEventLoop) -> bool {
        let input = self.take_input();
        let closing = self.info.close_requested();
        let output = self.ctx.run_logic(&input, |ctx| self.shell.think(ctx));
        self.kept = input;
        self.info.events.clear();
        self.input.handle_platform_output_with_event_loop(&self.window, events, output.platform_output);
        let commands = output.viewport_commands.into_values().flatten().collect();
        self.follow(closing, commands)
    }

    /// One frame.
    fn frame(&mut self, events: &ActiveEventLoop) -> Result<bool, String> {
        self.last = Some(Instant::now());
        let input = self.take_input();
        let closing = self.info.close_requested();
        let output = self.ctx.run_ui(input, |ui| {
            self.shell.think(ui.ctx());
            self.shell.draw(ui);
        });
        let FullOutput { platform_output, textures_delta, shapes, pixels_per_point, viewport_output } = output;
        self.info.events.clear();
        self.input.handle_platform_output_with_event_loop(&self.window, events, platform_output);

        let size = self.window.inner_size();
        if let (Some(wide), Some(high)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) {
            let ground = self.ctx.global_style().visuals.panel_fill;
            self.paint(wide, high, pixels_per_point, ground, textures_delta, shapes)?;
        }
        self.window.set_visible(true);
        let commands = viewport_output.into_values().flat_map(|output| output.commands).collect();
        Ok(self.follow(closing, commands))
    }

    fn paint(
        &mut self,
        wide: NonZeroU32,
        high: NonZeroU32,
        ratio: f32,
        ground: egui::Color32,
        mut news: egui::TexturesDelta,
        shapes: Vec<egui::epaint::ClippedShape>,
    ) -> Result<(), String> {
        let (w, h) = (wide.get() as usize, high.get() as usize);
        let mut anew = self.canvas.take(&news) || self.drawn != Some((ratio, ground));
        if (self.canvas.wide, self.canvas.high) != (w, h) {
            self.canvas.resize(w, h);
            anew = true;
        }
        self.drawn = Some((ratio, ground));
        let place = self.changes.since_last(shapes);
        let changed = if anew { self.canvas.whole() } else { self.canvas.area(place, ratio) };
        if !changed.is_empty() {
            // in points again, with the whole dots at the edges
            let least = egui::vec2(changed.left as f32, changed.top as f32) / ratio;
            let most = egui::vec2(changed.right as f32, changed.low as f32) / ratio;
            let shapes = self.changes.inside(egui::Rect::from_min_max(least.to_pos2(), most.to_pos2()));
            let parts = self.ctx.tessellate(shapes, ratio);
            self.canvas.paint(ground, &parts, ratio, changed);
        }
        self.canvas.free(&mut news);
        if changed.is_empty() && !self.forgets {
            return Ok(());
        }

        self.surface.resize(wide, high).map_err(|e| e.to_string())?;
        let mut buffer = self.surface.buffer_mut().map_err(|e| e.to_string())?;
        // the memory can hold an older frame
        let old = usize::from(buffer.age());
        let place = match old {
            1..=4 if !anew => self.recent[..old - 1].iter().fold(changed, |all, one| all.around(*one)),
            _ => self.canvas.whole(),
        };
        for y in place.top..place.low {
            let line = y * w + place.left..y * w + place.right;
            buffer[line.clone()].copy_from_slice(&self.canvas.dots[line]);
        }
        self.recent.rotate_right(1);
        self.recent[0] = changed;
        let shown = if self.forgets { self.canvas.whole() } else { changed };
        let side = |n: usize| NonZeroU32::new(n as u32).unwrap_or(NonZeroU32::MIN);
        let shown = softbuffer::Rect {
            x: shown.left as u32,
            y: shown.top as u32,
            width: side(shown.right - shown.left),
            height: side(shown.low - shown.top),
        };
        self.window.pre_present_notify();
        buffer.present_with_damage(&[shown]).map_err(|e| e.to_string())
    }
}

impl ApplicationHandler<UserEvent> for Program {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.open.is_some() {
            return;
        }
        match self.open(events) {
            Ok(open) => {
                self.open = Some(open);
                // before the window is there, nobody asks for a frame
                let first = self.open.as_mut().map_or(Ok(true), |open| open.frame(events));
                self.after(events, first);
            }
            Err(e) => self.after(events, Err(e)),
        }
    }

    fn new_events(&mut self, events: &ActiveEventLoop, _: StartCause) {
        self.look(events);
    }

    fn user_event(&mut self, events: &ActiveEventLoop, event: UserEvent) {
        let Some(open) = &mut self.open else { return };
        match event {
            UserEvent::RequestRepaint { when, cumulative_pass_nr, viewport_id } => {
                let now = open.ctx.cumulative_pass_nr_for(viewport_id);
                if now == cumulative_pass_nr || now == cumulative_pass_nr + 1 {
                    open.soon(when);
                }
            }
            UserEvent::AccessKitActionRequest(event) => {
                match event.window_event {
                    Reader::InitialTreeRequested => open.ctx.enable_accesskit(),
                    Reader::ActionRequested(request) => open.input.on_accesskit_action_request(request),
                    Reader::AccessibilityDeactivated => return open.ctx.disable_accesskit(),
                }
                open.soon(Instant::now());
            }
        }
        self.look(events);
    }

    fn device_event(&mut self, events: &ActiveEventLoop, _: DeviceId, event: DeviceEvent) {
        if let (DeviceEvent::MouseMotion { delta }, Some(open)) = (event, &mut self.open)
            && open.input.on_mouse_motion(delta)
        {
            open.soon(Instant::now());
            self.look(events);
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(open) = &mut self.open else { return };
        match &event {
            WindowEvent::RedrawRequested => {
                open.asked = None;
                let result = open.frame(events);
                return self.after(events, result);
            }
            WindowEvent::Occluded(occluded) => open.info.occluded = Some(*occluded),
            WindowEvent::CloseRequested => {
                open.info.events.push(ViewportEvent::Close);
                open.soon(Instant::now());
            }
            WindowEvent::Resized(_) => open.soon(Instant::now()),
            _ => {}
        }
        if open.input.on_window_event(&open.window, &event).repaint {
            open.soon(Instant::now());
        }
        self.look(events);
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.open = None;
    }
}
