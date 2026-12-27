// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Keeps the keyboard where it was. egui remembers a number for what has it, and the number changes with everything that comes or goes above. So
//! this remembers the name, too: when a choice adds lines to a page, or a question or a sheet closes, people who don't use the mouse, or can't see
//! the screen, go on from where they were.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use egui::{Context, Id, Response, Ui};

/// Something that has the keyboard, or had it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// Empty when it never said one.
    name: String,
    /// How many of the same name came before it.
    nth: u32,
    id: Id,
}

#[derive(Default)]
struct State {
    now: Option<Place>,
    /// This one gets the keyboard back as soon as it can be used, if nothing else has it by then.
    wanted: Option<Place>,
    frame: Frame,
}

/// What was seen since the last time that everything was drawn.
#[derive(Default)]
struct Frame {
    names: HashMap<String, u32>,
    /// `now` was drawn.
    seen: bool,
    /// Its number belongs to something with another name now.
    other: Option<Place>,
    /// Where the one is that we look for. true: it even has the same number.
    found: Option<(bool, Id)>,
}

fn with<R>(ctx: &Context, what: impl FnOnce(&mut State) -> R) -> R {
    let state = ctx.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<State>>>(Id::unique("where the keyboard is")).clone());
    let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
    what(&mut state)
}

/// To be called for everything with a name that was drawn.
pub fn drawn(ui: &Ui, response: &Response, name: &str) {
    let (id, focused) = (response.id, response.has_focus());
    with(ui.ctx(), |s| {
        let count = s.frame.names.entry(name.to_string()).or_default();
        let nth = *count;
        *count += 1;
        let same = s.now.as_ref().filter(|now| now.id == id).map(|now| now.name == name);
        let place = || Some(Place { name: name.into(), nth, id });
        match same {
            Some(false) if focused && !s.frame.seen => s.frame.other = place(),
            Some(true) => {
                s.frame.seen = response.enabled(); // what can't be used now has to give it away
                s.frame.other = None;
            }
            // the keyboard went on to this one, or it says its full name after a short one
            _ if focused => {
                s.now = place();
                (s.frame.seen, s.frame.found) = (true, None);
            }
            _ => {}
        }
        if let Some(looked_for) = s.wanted.as_ref().or(s.now.as_ref())
            && looked_for.name == name
            && response.enabled()
        {
            let better = match s.frame.found {
                None => true,
                Some((exact, _)) => !exact && (looked_for.id == id || looked_for.nth == nth),
            };
            if better {
                s.frame.found = Some((looked_for.id == id, id));
            }
        }
    });
}

/// To be called when everything is drawn.
pub fn settle(ctx: &Context) {
    let focused = ctx.memory(|m| m.focused());
    let to = with(ctx, |s| {
        let Frame { seen, other, found, .. } = std::mem::take(&mut s.frame);
        let found = found.map(|(_, id)| id);
        match (focused, &s.now) {
            (Some(id), Some(now)) if now.id == id => {
                s.wanted = None;
                if other.is_some() {
                    if found.is_none() {
                        s.now = other; // it only has a new name
                    }
                    return found;
                }
                None
            }
            (Some(_), _) => {
                (s.now, s.wanted) = (None, None);
                None
            }
            (None, _) => {
                if let Some(gone) = s.now.take()
                    && !seen
                    && s.wanted.is_none()
                {
                    s.wanted = Some(gone);
                }
                found.filter(|_| s.wanted.take().is_some())
            }
        }
    });
    if let Some(id) = to {
        ctx.memory_mut(|m| m.request_focus(id));
        ctx.request_repaint();
    }
}

/// Where the keyboard is now, or where it should be again.
pub fn current(ctx: &Context) -> Option<Place> {
    let focused = ctx.memory(|m| m.focused());
    with(ctx, |s| match focused {
        Some(id) => Some(s.now.clone().filter(|now| now.id == id).unwrap_or(Place { name: String::new(), nth: 0, id })),
        None => s.wanted.clone().or(s.now.clone()),
    })
}

/// Something that had the keyboard before has closed.
pub fn back_to(ctx: &Context, place: Option<Place>) {
    let Some(place) = place else { return };
    ctx.memory_mut(|m| match m.focused() {
        _ if place.name.is_empty() => m.request_focus(place.id),
        Some(other) => m.surrender_focus(other),
        None => {}
    });
    with(ctx, |s| (s.now, s.wanted) = (None, Some(place)));
}

/// Another page is open.
pub fn forget(ctx: &Context) {
    with(ctx, |s| (s.now, s.wanted) = (None, None));
}

impl Place {
    pub fn is(&self, id: Id) -> bool {
        self.id == id
    }
}
