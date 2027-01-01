// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view Controllers of the page Gaming: the game controllers of this PC, their batteries, what may be done with them, and a test of buttons and
//! sticks.

use std::cell::Cell;
use std::time::Duration;

use crew::controllers::live::{HAT, Layout, Live, Now, Resting, Verdict, layout};
use crew::controllers::{self, All, Controller, Idle, Pad, RULES, RULES_FOLDER, Trouble, Way, button_name};
use crew::step::Fix;
use crew::system::Pm;
use crew::tr;
use egui::{Align2, Color32, FontId, Rect, Role, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, pos2, vec2};

use super::{Page, Pages, sections};
use crate::bridge::Bridge;
use crate::kit::{self, button};
use crate::look::worn;
use crate::tools::{Button, Face, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide, install_hint};

pub struct Controllers {
    pub list: ListPage<Pads>,
    trying: Option<Trying>,
}

/// The test of one controller.
struct Trying {
    pad: Pad,
    live: Live,
    /// Why it doesn't shake.
    said: String,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Try,
    AllowRaw,
    StopRaw,
    AllowVirtual,
    StopVirtual,
}

#[derive(Default)]
pub struct Pads {
    pm: Option<Pm>,
    /// The connected ones with a raw device.
    raw: Vec<Pad>,
}

fn line(one: &Controller, all: &All) -> Thing<Pads> {
    let pad = &one.pad;
    let way = match pad.way {
        Way::Usb => tr!("Cable or receiver"),
        Way::Bluetooth => tr!("Bluetooth"),
        Way::Program => tr!("Made by a program"),
        Way::Other => tr!("Connected"),
    };
    let battery = one.battery.as_ref().map(controllers::Battery::words).unwrap_or_default();
    let part = one.raw == Some(false) && pad.way != Way::Program;
    let state = match () {
        () if !one.usable => tr!("Can't be used"),
        () if part => tr!("No full access"),
        () => tr!("Works"),
    };
    let mut more = vec![];
    if one.battery.as_ref().is_some_and(controllers::Battery::is_low) {
        more.push(tr!("Its battery is almost empty. Charge it before the next long evening."));
    }
    if !one.usable {
        more.push(tr!(
            "Your account can't read its buttons, so games can't either. Normally, Linux gives controllers to whoever sits at the PC. Connect it again, and sign out and in once. If that doesn't help, the program that looks after sessions (systemd-logind or elogind) may not be running."
        ));
    }
    if part {
        more.push(tr!(
            "Buttons and sticks work. But Steam and some games also want to use the rest of it, such as its light, motion sensors and touchpad, and your account can't do that."
        ));
    }
    if pad.way == Way::Program {
        more.push(tr!("It only exists as a program. Steam Input makes one for each controller that it translates."));
    }
    if more.is_empty() {
        more.push(tr!("“Try it…” shows each button and stick while you use it."));
    }
    more.push(format!("{:04x}:{:04x}, /dev/input/{}", pad.maker, pad.product, pad.event));
    let mut can = vec![];
    if one.usable {
        can.push(Act::Try);
    }
    if part {
        can.push(Act::AllowRaw);
    }
    if all.rules.raw.contains(&(pad.maker, pad.product)) {
        can.push(Act::StopRaw);
    }
    let low = one.battery.as_ref().is_some_and(controllers::Battery::is_low);
    Thing::new(format!("pad {}", pad.event), [pad.name.clone(), way, state, battery])
        .group(tr!("Controllers"))
        .shade(if !one.usable || low || part { Shade::Warn } else { Shade::Plain })
        .more(more.join("\n"))
        .can(Some(pad.clone()), can)
}

fn waiting(one: &Idle) -> Thing<Pads> {
    let (state, more) = match one.trouble {
        Trouble::NoXpad => (
            tr!("No driver"),
            tr!(
                "It speaks like a controller for the Xbox, which the driver xpad is for. Either this kernel comes without it, as those of Red Hat, AlmaLinux and Rocky Linux do, or it wasn't loaded: “sudo modprobe xpad” does that. Some controllers have a switch or a button for another mode, which works without this driver."
            ),
        ),
        Trouble::XboxAdapter => (
            tr!("No driver"),
            tr!(
                "This is the wireless adapter for Xbox controllers. Linux itself has no driver that lets controllers use it. There is one with the name xone, which has to be installed on its own: look for it in your distribution, or at https://github.com/dlundqvist/xone . By cable or Bluetooth, the controller works without it."
            ),
        ),
    };
    let name = if one.name.is_empty() { tr!("Device without a name") } else { one.name.clone() };
    Thing::new(format!("idle {}", one.place), [name, String::new(), state, String::new()])
        .group(tr!("Connected, but not working"))
        .shade(Shade::Warn)
        .more(more)
}

/// What was allowed here, also while none of these controllers is connected.
fn allowed(all: &All) -> Option<Thing<Pads>> {
    let models: Vec<String> = all.rules.raw.iter().map(|(maker, product)| format!("{maker:04x}:{product:04x}")).collect();
    let more = tr!(
        "You have allowed this here for controllers of these models, whether one is connected or not: {models}. It is a rule in {file}.",
        models = models.join(", "),
        file = format!("{RULES_FOLDER}/{RULES}")
    );
    (!models.is_empty()).then(|| {
        Thing::new("raw", [tr!("Full access to controllers"), String::new(), tr!("Allowed"), String::new()])
            .group(tr!("Rights"))
            .more(more)
            .can(None, vec![Act::StopRaw])
    })
}

/// Whether Steam Input can work.
fn makes(all: &All, pm: Pm) -> Option<Thing<Pads>> {
    if all.makes.is_none() && !all.rules.makes {
        return None;
    }
    let on = all.makes == Some(true);
    let mut more = if all.makes.is_none() {
        tr!("You have allowed this here, but Linux has no device for it at the moment. The rule for it still stands.")
    } else if on {
        tr!(
            "Steam Input reads the real controller and shows games one that they know. For this, your account has to be allowed to make devices that only exist as a program, and it is."
        )
    } else {
        tr!(
            "Steam Input reads the real controller and shows games one that they know. For this, your account has to be allowed to make devices that only exist as a program, and it isn't. Without Steam Input, you don't need it."
        )
    };
    if all.makes == Some(false)
        && let Some(package) = controllers::package(pm)
    {
        let hint = install_hint(pm, &[(Pm::None, package)]);
        more += &format!("\n{}", tr!("Your distribution has rules for this and for many controllers: {hint}. After that, connect them again.", hint));
    }
    let can = match (on, all.rules.makes) {
        (_, true) => vec![Act::StopVirtual],
        (false, false) => vec![Act::AllowVirtual],
        _ => vec![],
    };
    let state = if on { tr!("Allowed") } else { tr!("Not allowed") };
    Some(Thing::new("virtual", [tr!("Virtual controllers"), String::new(), state, String::new()]).group(tr!("Rights")).more(more).can(None, can))
}

impl Tool for Pads {
    type Act = Act;
    /// The controller, if it is about one.
    type Item = Option<Pad>;
    type Seen = (Option<Pm>, Vec<Pad>);
    /// They come and go.
    const EVERY: Option<Duration> = Some(Duration::from_secs(4));

    fn page(pages: &mut Pages) -> &mut ListPage<Pads> {
        &mut pages.controllers.list
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Game controllers"),
            columns: vec![
                (tr!("Controller"), Wide::Rest(210.0)),
                (tr!("Connection"), Wide::Rest(130.0)),
                (tr!("State"), Wide::Rest(110.0)),
                (tr!("Battery"), Wide::Rest(90.0)),
            ],
            lead: tr!("Game controllers: their batteries, whether games may use all of them, and a test of buttons and sticks."),
            find: String::new(),
            buttons: vec![
                Button::line(Act::Try, tr!("Try it…")),
                Button::line(Act::AllowRaw, tr!("Allow full access…")),
                Button::line(Act::StopRaw, tr!("Take full access back…")),
                Button::line(Act::AllowVirtual, tr!("Allow it…")),
                Button::line(Act::StopVirtual, tr!("Take it back…")),
            ],
        }
    }

    fn read(&self) -> Read<Pads> {
        Box::new(|work, _| {
            let all = controllers::read(&work.pc);
            let mut things: Vec<Thing<Pads>> = all.controllers.iter().map(|one| line(one, &all)).collect();
            things.extend(all.idle.iter().map(waiting));
            let note = if things.is_empty() {
                tr!(
                    "No controller is connected. Connect one with a cable, or pair it on the page Connections, under Bluetooth. A wireless one has to be switched on."
                )
            } else {
                String::new()
            };
            things.extend(allowed(&all));
            things.extend(makes(&all, work.system.pm));
            let raw = all.controllers.into_iter().filter(|one| one.raw.is_some()).map(|one| one.pad).collect();
            Ok(Found { things, note, seen: (Some(work.system.pm), raw), ..Found::default() })
        })
    }

    fn took(&mut self, (pm, raw): (Option<Pm>, Vec<Pad>)) {
        (self.pm, self.raw) = (pm, raw);
    }

    fn press(&mut self, act: Act, item: Option<&Option<Pad>>, _: &List<Pads>, _: &mut Bridge) -> Next {
        let fix: Fix = match (act, item) {
            (Act::Try, Some(Some(pad))) => {
                let pad = pad.clone();
                return Next::Do(Box::new(move |app| app.pages.controllers.start(&mut app.bridge, pad)));
            }
            (Act::AllowRaw, _) => {
                let mut fix = controllers::allow_raw(&self.raw);
                if let Some(package) = self.pm.and_then(controllers::package) {
                    let hint = install_hint(self.pm.unwrap_or(Pm::None), &[(Pm::None, package)]);
                    fix.note += &format!("\n{}", tr!("Your distribution also has a package with such rules for many controllers: {hint}", hint));
                }
                fix
            }
            (Act::StopRaw, _) => controllers::stop_raw(),
            (Act::AllowVirtual, _) => controllers::allow_virtual(true),
            (Act::StopVirtual, _) => controllers::allow_virtual(false),
            _ => return Next::Nothing,
        };
        fix.into()
    }
}

// ---------- the test ----------

/// The width of a stick and of a bar, in points of the usual text size.
const ROOM: f32 = 150.0;

/// The name of a stick or a trigger.
fn part_name(pad: &Pad, made: &Layout, axes: (u16, Option<u16>)) -> String {
    match axes {
        (_, Some(_)) if made.sticks.len() < 2 => tr!("Stick"),
        (a, Some(_)) if made.sticks[0].0 == a => tr!("Left stick"),
        (_, Some(_)) => tr!("Right stick"),
        (n, None) => button_name(pad.maker, if made.triggers.first() == Some(&n) { 0x138 } else { 0x139 }),
    }
}

fn percent(part: f32) -> String {
    format!("{:.0} %", part * 100.0)
}

fn judged(name: &str, one: &Resting) -> (String, Shade) {
    let off = percent(one.off);
    match (one.verdict, one.axes.1.is_some()) {
        (Verdict::Good, true) => (tr!("{name}: fine. It rests {off} from the middle.", name, off), Shade::Plain),
        (Verdict::Slight, true) => (
            tr!(
                "{name}: it rests {off} from the middle. Most games leave more than that out around the middle and don't notice. If one does, give it a larger dead zone.",
                name,
                off
            ),
            Shade::Plain,
        ),
        (Verdict::Drifts, true) => (
            tr!(
                "{name}: it drifts. Untouched, it stands {off} from the middle. A larger dead zone in the game or in Steam's settings for the controller hides that. Compressed air around the stick sometimes helps. Otherwise the stick is worn and has to be replaced.",
                name,
                off
            ),
            Shade::Warn,
        ),
        (Verdict::Good, false) => (tr!("{name}: fine. It goes all the way back.", name), Shade::Plain),
        (Verdict::Slight, false) => (tr!("{name}: it stays pressed by {off}. Hardly any game notices.", name, off), Shade::Plain),
        (Verdict::Drifts, false) => (tr!("{name}: it stays pressed by {off}, although nobody touches it.", name, off), Shade::Warn),
        (Verdict::Moved, _) => (tr!("{name}: it was moved meanwhile. Put the controller down and check again.", name), Shade::Dim),
    }
}

impl Controllers {
    pub fn new(bridge: &Bridge) -> Controllers {
        Controllers { list: ListPage::new(bridge), trying: None }
    }

    fn start(&mut self, bridge: &mut Bridge, pad: Pad) {
        let ctx = bridge.hand.ctx().clone();
        match Live::open(&bridge.pc, &pad, move || ctx.request_repaint()) {
            Ok(live) => self.trying = Some(Trying { pad, live, said: String::new() }),
            Err(why) => bridge.tell(tr!("{name} can't be read: {error}", name = pad.name, error = why)),
        }
    }

    /// Is a test open?
    pub fn is_trying(&self) -> bool {
        self.trying.is_some()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Press {
    Back,
    Rest,
    Shake,
}

impl Trying {
    fn top(&self, ui: &mut Ui, now: &Now, press: &Cell<Option<Press>>) {
        kit::title(ui, &self.pad.name);
        kit::flow(ui, |ui| {
            let one = |ui: &mut Ui, words: String, can: bool, what: Press| {
                if button(&words).show_if(ui, can).clicked() {
                    press.set(Some(what));
                }
            };
            one(ui, tr!("Back to the list"), true, Press::Back);
            one(ui, tr!("Check the sticks for drift"), !now.gone && !now.is_watched() && !now.axes.is_empty(), Press::Rest);
            if self.pad.rumbles && self.live.can_rumble() {
                one(ui, tr!("Let it shake"), !now.gone, Press::Shake);
            }
        });
        let words = match () {
            () if now.gone => tr!("It isn't connected any more."),
            () if now.is_watched() => tr!("Put it down, and don't touch it for three seconds…"),
            () => tr!(
                "Press each button once, and move each stick slowly around its edge. Nothing is stored. A running game and Steam react to it, too, so close them first."
            ),
        };
        kit::text(ui, words);
        if !self.said.is_empty() {
            kit::text(ui, &self.said);
        }
    }

    fn middle(&self, ui: &mut Ui, now: &Now) {
        let look = worn(ui);
        let made = layout(&self.pad);
        // as many beside each other as there is room for
        let bars = usize::from(made.triggers.len() + made.others.len() > 0);
        let (wide, gap) = (look.px(ROOM), look.px(24.0));
        let most = (((ui.available_width() + gap) / (wide + gap)) as usize).max(1);
        let blocks: Vec<usize> = (0..made.sticks.len() + bars).collect();
        for row in blocks.chunks(most) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for n in row {
                    ui.allocate_ui_with_layout(vec2(wide, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.set_width(wide);
                        match made.sticks.get(*n) {
                            Some(stick) => self.stick(ui, now, &made, *stick),
                            None => self.bars(ui, now, &made),
                        }
                    });
                }
            });
        }
        if let Some((all, held)) = &now.result {
            ui.add_space(look.px(8.0));
            for one in all {
                let (words, shade) = judged(&part_name(&self.pad, &made, one.axes), one);
                let ink = match shade {
                    Shade::Warn => look.shades.warn,
                    Shade::Dim => look.shades.dim,
                    _ => look.shades.fg,
                };
                ui.label(egui::RichText::new(words).color(ink));
            }
            for code in held {
                let name = button_name(self.pad.maker, *code);
                ui.label(
                    egui::RichText::new(tr!("{name}: it was pressed all the time. If nobody held it, it is stuck.", name)).color(look.shades.warn),
                );
            }
        }
        ui.add_space(look.px(12.0));
        kit::title(ui, tr!("Buttons"));
        let all: Vec<u16> =
            self.pad.keys.all().filter(|n| (0x120..0x13f).contains(n) || (0x220..0x224).contains(n) || (0x2c0..0x2e8).contains(n)).collect();
        kit::flow(ui, |ui| {
            if made.hat {
                self.cross(ui, now);
            }
            for code in &all {
                key(ui, &button_name(self.pad.maker, *code), now.pressed.contains(code), now.tried.contains(code));
            }
        });
        let tried = all.iter().filter(|code| now.tried.contains(code)).count();
        kit::dim(ui, tr!("{n} of {all} buttons were pressed until now.", n = tried, all = all.len()));
    }

    fn stick(&self, ui: &mut Ui, now: &Now, made: &Layout, axes: (u16, u16)) {
        let look = worn(ui);
        let s = &look.shades;
        let name = part_name(&self.pad, made, (axes.0, Some(axes.1)));
        kit::text(ui, &name);
        let (x, y) = now.stick(axes);
        let (place, response) = ui.allocate_exact_size(Vec2::splat(look.px(ROOM)), Sense::hover());
        let words = tr!("{x} to the right, {y} down", x = percent(x), y = percent(y));
        response.widget_info(|| WidgetInfo::labeled(Role::Image, true, format!("{name}: {words}")));
        let (middle, far) = (place.center(), place.width() / 2.0 * 0.9);
        let p = ui.painter();
        p.circle(middle, far, s.raised, Stroke::new(1.0, s.edge));
        p.circle_stroke(middle, far * 0.24, Stroke::new(1.0, s.line)); // what many games leave out
        p.line_segment([middle - vec2(far, 0.0), middle + vec2(far, 0.0)], Stroke::new(1.0, s.line));
        p.line_segment([middle - vec2(0.0, far), middle + vec2(0.0, far)], Stroke::new(1.0, s.line));
        let shade = look.graph(None);
        if let Some(reach) = now.reach.get(&axes.0) {
            let at = |(n, part): (usize, &f32)| {
                let round = n as f32 / reach.len() as f32 * std::f32::consts::TAU;
                middle + vec2(round.cos(), round.sin()) * far * part.min(1.1)
            };
            p.add(Shape::closed_line(reach.iter().enumerate().map(at).collect(), Stroke::new(1.5, shade.gamma_multiply(0.6))));
        }
        let at = middle + vec2(x, y) * far;
        p.line_segment([middle, at], Stroke::new(1.5, shade));
        p.circle(at, look.px(5.0), shade, Stroke::new(1.0, s.edge));
        kit::dim(ui, format!("x {}, y {}", percent(x), percent(y)));
        if let Some(least) = now.shortest(axes) {
            let words = match least < 0.85 {
                true => tr!("In one direction it only gets to {n}", n = percent(least)),
                false => tr!("Gets to the edge all around"),
            };
            kit::dim(ui, words);
        }
    }

    /// The triggers, and what else can be turned.
    fn bars(&self, ui: &mut Ui, now: &Now, made: &Layout) {
        let triggers = made.triggers.iter().map(|n| (part_name(&self.pad, made, (*n, None)), n));
        for (name, n) in triggers.chain(made.others.iter().map(|n| (tr!("Axis {n}", n), n))) {
            let Some(axis) = now.axes.get(n) else { continue };
            kit::text(ui, format!("{name}: {}", percent(axis.part())));
            kit::progress(ui, Some(axis.part()), worn(ui).px(ROOM));
        }
    }

    /// The pad for up, down, left and right.
    fn cross(&self, ui: &mut Ui, now: &Now) {
        let (x, y) = now.stick(HAT);
        for (words, on) in [(tr!("Up"), y < -0.5), (tr!("Down"), y > 0.5), (tr!("Left"), x < -0.5), (tr!("Right"), x > 0.5)] {
            key(ui, &words, on, false);
        }
    }
}

/// A button of the controller: filled while it is pressed, and with another edge once it was.
fn key(ui: &mut Ui, words: &str, on: bool, tried: bool) {
    let look = worn(ui);
    let s = &look.shades;
    let font = FontId::new(look.letters, look.strong().family);
    let wide = ui.painter().layout_no_wrap(words.into(), font.clone(), s.fg).size().x;
    let size = vec2((wide + look.px(18.0)).max(look.px(38.0)), look.line + look.px(10.0)).ceil();
    let (place, response) = ui.allocate_exact_size(size, Sense::hover());
    let state = match (on, tried) {
        (true, _) => tr!("{name}, pressed", name = words),
        (false, true) => tr!("{name}, works", name = words),
        _ => words.to_string(),
    };
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &state));
    let (fill, edge, ink): (Color32, Stroke, Color32) = match (on, tried) {
        (true, _) => (s.bar, Stroke::new(1.0, s.bar), s.ink),
        (false, true) => (s.raised, Stroke::new(1.5, s.ok), s.fg),
        _ => (s.raised, Stroke::new(1.0, s.line), s.dim),
    };
    ui.painter().rect(Rect::from_min_size(pos2(place.left(), place.top()), size), look.round().min(6.0), fill, edge, StrokeKind::Inside);
    ui.painter().text(place.center(), Align2::CENTER_CENTER, words, font, ink);
}

impl Page for Controllers {
    fn opened(&mut self, bridge: &mut Bridge) {
        self.list.opened(bridge);
    }

    fn left(&mut self, bridge: &mut Bridge) {
        self.trying = None; // nobody looks any more
        self.list.left(bridge);
    }

    fn ran(&mut self, bridge: &mut Bridge) {
        self.list.ran(bridge);
    }

    fn finish(&mut self, bridge: &mut Bridge) {
        self.trying = None;
        self.list.finish(bridge);
    }

    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let Some(trying) = &mut self.trying else { return self.list.show(ui, bridge) };
        let now = trying.live.now();
        let press = Cell::new(None);
        let test = &*trying;
        sections(ui, "controller", |ui| test.top(ui, &now, &press), None, |ui| test.middle(ui, &now));
        match press.get() {
            Some(Press::Back) => {
                self.trying = None;
                self.list.reload(bridge);
            }
            Some(Press::Rest) => trying.live.rest(),
            Some(Press::Shake) => {
                trying.said = match trying.live.rumble() {
                    Ok(()) => String::new(),
                    Err(why) => tr!("It can't be made to shake: {error}", error = why),
                };
            }
            None => {}
        }
    }
}
