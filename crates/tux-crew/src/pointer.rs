// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The mouse pointer while it is over the app: coarse blocks in the colour of the screen, as large as the desktop's own pointer.

use crew::settings::Settings;
use egui::{Color32, Context, CursorIcon, CustomCursorImage, Id};

use crate::look::Look;

/// "#" is a block in the screen's colour, "+" a lighter one. A dark edge is added all around. First the block that is hit.
type Art = ((i32, i32), &'static [&'static str]);
const ARROW: Art = ((0, 0), &["+", "++", "+#+", "+##+", "+###+", "+####+", "+#####+", "+######+", "+####+++", "+##+##", "++  +##", "+    ##"]);
const TEXT: Art = ((2, 6), &["++ ++", "  #", "  #", "  #", "  #", "  #", " +#+", "  #", "  #", "  #", "  #", "  #", "++ ++"]);
const COLUMNS: Art = ((6, 4), &["    # #", "    # #", "  + # # +", " ++ # # ++", "+++ # # +++", " ++ # # ++", "  + # # +", "    # #", "    # #"]);
const FALLING: Art = ((4, 4), &["+++++", "++++", "+++", "++#", "+  #", "    #", "     #  +", "      #++", "      +++", "     ++++", "    +++++"]);
const TALL: f32 = 14.0; // blocks, with the edge

fn art(icon: CursorIcon) -> Option<((i32, i32), Vec<String>)> {
    let own = |a: Art| (a.0, a.1.iter().map(|l| (*l).to_string()).collect::<Vec<_>>());
    Some(match icon {
        CursorIcon::None => return None,
        CursorIcon::Text | CursorIcon::VerticalText => own(TEXT),
        CursorIcon::ResizeHorizontal | CursorIcon::ResizeColumn | CursorIcon::ResizeEast | CursorIcon::ResizeWest => own(COLUMNS),
        CursorIcon::ResizeVertical | CursorIcon::ResizeRow | CursorIcon::ResizeNorth | CursorIcon::ResizeSouth => {
            let (at, lines) = own(COLUMNS);
            let wide = lines.iter().map(String::len).max().unwrap_or(0);
            let turned = (0..wide).map(|x| lines.iter().map(|l| l.chars().nth(x).unwrap_or(' ')).collect()).collect();
            ((at.1, at.0), turned)
        }
        CursorIcon::ResizeNwSe | CursorIcon::ResizeNorthWest | CursorIcon::ResizeSouthEast => own(FALLING),
        CursorIcon::ResizeNeSw | CursorIcon::ResizeNorthEast | CursorIcon::ResizeSouthWest => {
            let (at, lines) = own(FALLING);
            (at, lines.iter().map(|l| format!("{l:<9}").chars().rev().collect()).collect())
        }
        _ => own(ARROW),
    })
}

/// size: how high the desktop's own pointer is. ratio: dots for each point.
fn draw(icon: CursorIcon, look: &Look, size: f32, ratio: f32) -> Option<CustomCursorImage> {
    let ((hit_x, hit_y), lines) = art(icon)?;
    let block = |x: i32, y: i32| -> Option<char> {
        let line = usize::try_from(y).ok().and_then(|y| lines.get(y))?;
        usize::try_from(x).ok().and_then(|x| line.chars().nth(x)).filter(|c| *c != ' ')
    };
    let dots = (size * ratio / TALL).round().max(1.0) as i32;
    let wide = lines.iter().map(|l| l.chars().count()).max()? as i32 + 2;
    let high = lines.len() as i32 + 2;
    let mut rgba = Vec::with_capacity((wide * high * dots * dots * 4) as usize);
    for y in (0..high).flat_map(|y| std::iter::repeat_n(y - 1, dots as usize)) {
        for x in 0..wide {
            let x = x - 1;
            let near = || (-1..=1).any(|a| (-1..=1).any(|b| block(x + a, y + b).is_some()));
            let colour = match block(x, y) {
                Some('+') => look.shades.hi,
                Some(_) => look.shades.fg,
                None if near() => look.shades.bg,
                None => Color32::TRANSPARENT,
            };
            (0..dots).for_each(|_| rgba.extend(colour.to_array()));
        }
    }
    let hit = |n: i32| ((n + 1) * dots + dots / 2) as u16;
    Some(CustomCursorImage { rgba: rgba.into(), size: [(wide * dots) as u16, (high * dots) as u16], hotspot: [hit(hit_x), hit(hit_y)] })
}

pub fn wanted(settings: &Settings, look: &Look) -> bool {
    look.retro && settings.on("retro-pointer", true)
}

/// Shows it for this frame, by what the part under the mouse asked for. To be called last.
pub fn show(ctx: &Context, look: &Look, size: f32) {
    let icon = ctx.output(|o| o.cursor_icon);
    let ratio = ctx.pixels_per_point();
    let key = Id::unique(("pointer", format!("{icon:?}"), look.shades.fg, ratio.to_bits(), size.to_bits()));
    let image = ctx.data(|d| d.get_temp::<CustomCursorImage>(key)).or_else(|| {
        let made = draw(icon, look, size, ratio)?;
        ctx.data_mut(|d| d.insert_temp(key, made.clone()));
        Some(made)
    });
    ctx.set_cursor_image(image);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crew::desk::Desk;

    #[test]
    fn every_pointer_has_its_point_inside() {
        let home = tempfile::tempdir().unwrap();
        let look = Look::of(&Settings::at(home.path().join("s")), &Desk::default(), "");
        for icon in CursorIcon::ALL.into_iter().filter(|i| *i != CursorIcon::None) {
            for ratio in [1.0, 1.25, 2.0] {
                let p = draw(icon, &look, 24.0, ratio).unwrap();
                let [wide, high] = p.size.map(usize::from);
                assert_eq!(p.rgba.len(), wide * high * 4);
                let at = usize::from(p.hotspot[1]) * wide + usize::from(p.hotspot[0]);
                assert_ne!(p.rgba[at * 4 + 3], 0, "{icon:?}");
            }
        }
    }
}
