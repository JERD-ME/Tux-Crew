// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The app's own window frame: a title bar, three buttons and edges to pull, in the colours of the desktop. For where the desktop leaves the frame to
//! the apps, such as GNOME on Wayland.
//!
//! Only the look is ours. Moving and resizing is handed to the desktop, so snapping, limits and several screens work as in any other window, and so do
//! the desktop's own keys. Desktops that arrange the windows themselves draw next to no frame, and there the usual one stays.

use crew::{names, tr};
use egui::{
    Align2, Color32, CursorIcon, Id, LayerId, Margin, Order, Panel, Rect, ResizeDirection as To, Role, Sense, Stroke, StrokeKind, TextStyle, Ui,
    ViewportCommand, WidgetInfo, pos2, vec2,
};

use crate::look::worn;

/// Around the window.
pub const EDGE: f32 = 5.0;
const CORNER: f32 = 14.0;
const TILING: [&str; 15] = [
    "sway",
    "i3",
    "hyprland",
    "niri",
    "river",
    "qtile",
    "bspwm",
    "dwm",
    "dwl",
    "awesome",
    "xmonad",
    "herbstluftwm",
    "leftwm",
    "spectrwm",
    "gamescope",
];

type Lines = &'static [&'static [[f32; 2]]];
const LOW_LINE: Lines = &[&[[-1.0, 0.8], [1.0, 0.8]]];
const BOX: Lines = &[&[[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0], [-1.0, -1.0]]];
const TWO_BOXES: Lines =
    &[&[[-1.0, -0.4], [0.4, -0.4], [0.4, 1.0], [-1.0, 1.0], [-1.0, -0.4]], &[[-0.4, -0.4], [-0.4, -1.0], [1.0, -1.0], [1.0, 0.4], [0.4, 0.4]]];
const CROSS: Lines = &[&[[-1.0, -1.0], [1.0, 1.0]], &[[1.0, -1.0], [-1.0, 1.0]]];

/// names: as `system::desktop` says them.
pub fn possible(names: &str) -> bool {
    !names.to_lowercase().split([':', ';']).any(|name| TILING.contains(&name.trim()))
}

/// drawn: does the desktop draw a frame by itself?
pub fn wanted(desktop: &str, drawn: bool) -> bool {
    possible(desktop) && !drawn
}

fn state(ui: &Ui) -> (bool, bool) {
    ui.input(|i| {
        let v = i.viewport();
        (v.maximized.unwrap_or(false) || v.fullscreen.unwrap_or(false), v.focused.unwrap_or(true))
    })
}

/// Lets the desktop move or resize the window. On Wayland it keeps the release of the button for itself, and the next click would be lost if egui
/// still waited for that.
fn hand_over(ui: &Ui, what: ViewportCommand) {
    ui.send_viewport_cmd(what);
    ui.ctx().stop_dragging();
    ui.input_mut(|i| i.pointer = egui::PointerState::default());
}

/// One of the three buttons. The Tab key passes them, as in every other window: there are keys of the desktop for that. lines: from -1 to 1 around the middle.
fn sign(ui: &mut Ui, rect: Rect, lines: &[&[[f32; 2]]], name: &str, active: bool) -> bool {
    let look = worn(ui);
    let s = &look.shades;
    let response = ui.interact(rect, Id::unique(("frame", name)), Sense::CLICK).on_hover_text(name);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    let (hovered, held) = (response.hovered(), response.is_pointer_button_down_on());
    let fill = if held {
        s.line
    } else if hovered {
        s.button
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().circle(rect.center(), rect.height() / 2.0, fill, Stroke::new(1.0, if held || hovered { s.line } else { fill }));
    for line in lines {
        let points = line.iter().map(|[x, y]| rect.center() + 4.5 * vec2(*x, *y)).collect();
        ui.painter().line(points, Stroke::new(1.5, if active { s.fg } else { s.dim }));
    }
    response.clicked()
}

/// The title bar, at the top of a window that has our own frame.
pub fn bar(ui: &mut Ui) {
    let look = worn(ui);
    let s = look.shades;
    let (filled, active) = state(ui);
    let high = (look.line + 8.0).max(36.0);
    let around = if filled { 0 } else { EDGE as i8 };
    let place = egui::Frame::new().inner_margin(Margin { left: around, right: around, top: around, bottom: 0 }).fill(s.bg);
    Panel::top("title bar").frame(place).show_separator_line(false).exact_size(high + f32::from(around)).show(ui, |ui| {
        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), high), Sense::CLICK | Sense::DRAG);
        let p = ui.painter();
        p.rect_filled(rect, 0.0, s.bg);
        p.rect_filled(Rect::from_min_max(pos2(rect.left(), rect.bottom() - 1.0), rect.max), 0.0, s.line);
        let button = vec2(30.0, 24.0);
        let signs = rect.right() - 3.0 * (button.x + 3.0);
        p.text(rect.center(), Align2::CENTER_CENTER, names::NAME, TextStyle::Body.resolve(ui.style()), if active { s.fg } else { s.dim });
        let turn = ViewportCommand::Maximized(!filled);
        if response.drag_started_by(egui::PointerButton::Primary) {
            hand_over(ui, ViewportCommand::StartDrag);
        }
        if response.double_clicked() {
            ui.send_viewport_cmd(turn.clone());
        }
        let full_name = if filled { tr!("Restore") } else { tr!("Maximize") };
        // not only "Close", because a sheet can have a button of that name
        let all = [
            (LOW_LINE, tr!("Minimize"), ViewportCommand::Minimized(true)),
            (if filled { TWO_BOXES } else { BOX }, full_name, turn),
            (CROSS, tr!("Close the window"), ViewportCommand::Close),
        ];
        let top = rect.top() + ((high - button.y) / 2.0).floor();
        for (n, (lines, name, command)) in all.iter().enumerate() {
            let at = Rect::from_min_size(pos2(signs + n as f32 * (button.x + 3.0), top), button);
            if sign(ui, at, lines, name, active) {
                ui.send_viewport_cmd(command.clone());
            }
        }
        response.context_menu(|ui| {
            for (_, name, command) in &all {
                if crate::kit::row(ui, false, name, 0.0).clicked() {
                    ui.send_viewport_cmd(command.clone());
                    ui.close();
                }
            }
        });
    });
}

/// The line around the window, and the edges and corners to pull. To be called after everything else is drawn.
pub fn edges(ui: &mut Ui) {
    let look = worn(ui);
    let (filled, _) = state(ui);
    if filled {
        return;
    }
    let r = ui.ctx().content_rect();
    ui.ctx().layer_painter(LayerId::new(Order::Foreground, Id::unique("edge"))).rect_stroke(
        r,
        0.0,
        Stroke::new(1.0, look.shades.edge),
        StrokeKind::Inside,
    );
    let part = |x0: f32, y0: f32, x1: f32, y1: f32| Rect::from_min_max(pos2(x0, y0), pos2(x1, y1));
    let (e, c) = (EDGE, CORNER);
    let places = [
        (part(r.left() + c, r.top(), r.right() - c, r.top() + e), To::North, CursorIcon::ResizeNorth),
        (part(r.left() + c, r.bottom() - e, r.right() - c, r.bottom()), To::South, CursorIcon::ResizeSouth),
        (part(r.left(), r.top() + c, r.left() + e, r.bottom() - c), To::West, CursorIcon::ResizeWest),
        (part(r.right() - e, r.top() + c, r.right(), r.bottom() - c), To::East, CursorIcon::ResizeEast),
        (part(r.left(), r.top(), r.left() + e, r.top() + c), To::NorthWest, CursorIcon::ResizeNorthWest),
        (part(r.right() - e, r.top(), r.right(), r.top() + c), To::NorthEast, CursorIcon::ResizeNorthEast),
        (part(r.left(), r.bottom() - c, r.left() + c, r.bottom()), To::SouthWest, CursorIcon::ResizeSouthWest),
        (part(r.right() - c, r.bottom() - c, r.right(), r.bottom()), To::SouthEast, CursorIcon::ResizeSouthEast),
    ];
    for (n, (place, to, icon)) in places.into_iter().enumerate() {
        let response = ui.interact(place, Id::unique(("edge", n)), Sense::DRAG);
        if response.hovered() || response.dragged() {
            ui.ctx().set_cursor_icon(icon);
        }
        if response.drag_started() {
            hand_over(ui, ViewportCommand::BeginResize(to));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::look::Look;
    use crew::settings::Settings;
    use egui::Context;

    #[test]
    fn desktops_that_arrange_windows_keep_their_frame() {
        assert!(possible("KDE") && possible("ubuntu:GNOME") && possible(""));
        assert!(!possible("sway") && !possible("X-Generic:Hyprland") && !possible(":i3"));
    }

    #[test]
    fn some_frame_is_always_there() {
        assert!(!wanted("GNOME", true) && wanted("GNOME", false) && !wanted("sway", false));
    }

    #[test]
    fn the_next_click_counts_after_the_desktop_moved_the_window() {
        let ctx = Context::default();
        let look = Look::of(&Settings::at("/nowhere".into()), &Default::default(), "KDE");
        ctx.set_fonts(crate::look::fonts(&Default::default()));
        look.wear(&ctx);
        let (mut stage, mut sent) = (crate::picture::Stage::new(ctx.clone(), 600.0, 400.0, 1.0), vec![]);
        let mut frame = |stage: &mut crate::picture::Stage, events| {
            stage.frame(events, |ui| {
                bar(ui);
                edges(ui);
                sent.extend(ui.ctx().viewport(|v| v.commands.clone()));
            });
            std::mem::take(&mut sent)
        };
        let press = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        let (title, moved, right) = (pos2(200.0, 20.0), pos2(230.0, 40.0), pos2(598.0, 200.0));
        frame(&mut stage, vec![]);
        frame(&mut stage, vec![egui::Event::PointerMoved(title)]);
        frame(&mut stage, vec![press(title, true)]);
        assert_eq!(frame(&mut stage, vec![egui::Event::PointerMoved(moved)]), [ViewportCommand::StartDrag]);
        // no release, because Wayland doesn't tell
        frame(&mut stage, vec![egui::Event::PointerGone]);
        frame(&mut stage, vec![egui::Event::PointerMoved(right)]);
        assert_eq!(frame(&mut stage, vec![press(right, true)]), [ViewportCommand::BeginResize(To::East)]);
    }
}
