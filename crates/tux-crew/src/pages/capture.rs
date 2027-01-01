// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Camera and microphone, a view of the page Security: what uses them now, what this PC remembers, and a history if the user wants one.

use std::io;
use std::time::Duration;

use crew::alerts::{self, Config};
use crew::capture::{self, Device, Entry, Use};
use crew::pc::Pc;
use crew::text::{date, printable, reason};
use crew::words::Moment;
use crew::{tasks, tr};
use egui::Ui;

use super::Page;
use crate::app::App;
use crate::bridge::{Again, Bridge, Work, whole};
use crate::kit::{self, button};
use crate::look::worn;
use crate::prompt::Ask;

/// Between two looks.
const PAUSE: Duration = Duration::from_secs(3);
/// Lines of the history.
const SHOWN: usize = 100;

fn lasted(start: i64, end: i64, open: bool) -> String {
    let (from, to) = (start as f64, end as f64);
    let same = |form: &str| date(from, form) == date(to, form);
    let (start, end) = (Moment(from), Moment(to));
    match () {
        () if open => tr!("{start:%Y-%m-%d}, since {start:%H:%M}", start),
        // summer time began or ended
        () if !same("%z") && same("%Y-%m-%d") => tr!("{start:%Y-%m-%d, %H:%M %Z} to {end:%H:%M %Z}", start, end),
        () if !same("%z") => tr!("{start:%Y-%m-%d, %H:%M %Z} to {end:%Y-%m-%d, %H:%M %Z}", start, end),
        () if same("%Y-%m-%d %H:%M") => date(from, "%Y-%m-%d, %H:%M"),
        () if same("%Y-%m-%d") => tr!("{start:%Y-%m-%d, %H:%M} to {end:%H:%M}", start, end),
        () => tr!("{start:%Y-%m-%d, %H:%M} to {end:%Y-%m-%d, %H:%M}", start, end),
    }
}

/// How it stands with the history. It is in small files, so it is read whenever it may have changed.
struct State {
    why_not: bool,
    on: bool,
    /// Why nothing is written down.
    trouble: String,
    lines: Vec<String>,
}
impl State {
    fn of(pc: &Pc) -> State {
        let (why_not, on, running) = (alerts::why_not(pc), alerts::load(pc).devices, alerts::running(pc).is_some());
        let rows = capture::history(pc);
        let line = |r: &Entry| format!("{}  {}: {}", lasted(r.start, r.end, r.open && running && on), r.what.title(), printable(&r.app, 200));
        let mut lines: Vec<String> = rows.iter().take(SHOWN).map(line).collect();
        if rows.len() > SHOWN {
            lines.push(tr!("And {n} more.", n = rows.len() - SHOWN));
        }
        State {
            why_not: why_not.is_some(),
            on,
            trouble: match why_not {
                Some(why) => why,
                None if !on => String::new(),
                None if alerts::switched_off(pc) => tr!(
                    "It was turned off among the programs that start by themselves, so nothing is written down. Take the tick away and set it again to turn it on."
                ),
                None if running => String::new(),
                None if alerts::starts_programs(pc) => {
                    tr!("Nothing is writing right now. That starts within a few seconds, or when you sign in.")
                }
                None => tr!(
                    "Nothing is writing right now. Your desktop may not start programs by itself. The page Alerts shows the command that it needs."
                ),
            },
            lines,
        }
    }
}

/// What this PC remembers. It is only asked for once, when the view opens.
struct Remembered {
    recorders: Vec<String>,
    /// The sound system has such a list.
    kept: bool,
    answers: Vec<String>,
}
impl Remembered {
    fn of(pc: &Pc) -> Remembered {
        let ((recorders, kept), entries) = (capture::recorders(pc), tasks::entries(pc));
        let called = |app: &str| match entries.get(&app.to_lowercase()) {
            Some(entry) => printable(&entry.name, 200),
            None if app.is_empty() => tr!("Apps that aren't sandboxed"),
            None => app.to_string(),
        };
        let words =
            |a: capture::Answer| format!("{}: {}, {}", a.what.title(), called(&a.app), if a.allowed { tr!("allowed") } else { tr!("refused") });
        Remembered { recorders, kept, answers: capture::answers(pc).into_iter().map(words).collect() }
    }
}

fn now_words(found: Option<(Vec<Use>, bool)>) -> Vec<String> {
    let Some((uses, sure)) = found else { return vec![tr!("That couldn't be found out.")] };
    let mut lines: Vec<String> = uses.iter().map(|u| format!("{}: {}", Device::title(u.what), u.app)).collect();
    if !sure {
        lines.push(tr!(
            "Only programs that open the devices themselves can be seen, because the sound system didn't answer (that needs pw-dump or pactl)."
        ));
    } else if lines.is_empty() {
        lines.push(tr!("Nothing uses the camera or the microphone."));
    }
    lines
}

#[derive(Default)]
pub struct Capture {
    now: Vec<String>,
    remembered: Option<Remembered>,
    state: Option<State>,
    /// The choice is being saved, or the history deleted.
    busy: bool,
    again: Option<Again>,
}

fn page(app: &mut App) -> &mut Capture {
    &mut app.pages.capture
}

impl Capture {
    /// It is in view, and looks again and again.
    pub fn is_looking(&self) -> bool {
        self.again.is_some()
    }

    pub fn has_looked(&self) -> bool {
        !self.now.is_empty() && self.remembered.is_some()
    }

    /// Does it away from the window, because it can wait for the part that writes. It is finished before the app ends.
    fn change(&mut self, bridge: &mut Bridge, what: impl FnOnce(&Pc) -> io::Result<()> + Send + 'static, failed: fn(String) -> String) {
        self.busy = true;
        let (pc, hand) = (bridge.pc.clone(), bridge.hand.clone());
        bridge.finish_first(move || {
            let done = whole(|| what(&pc).map_err(|e| reason(&e))).and_then(|r| r);
            let state = whole(|| State::of(&pc)).ok();
            hand.act(move |app| {
                let page = page(app);
                page.busy = false;
                page.state = state.or(page.state.take());
                if let Some(again) = &page.again {
                    again.now();
                }
                if let Err(why) = done {
                    app.bridge.tell(failed(why));
                }
            });
        });
    }

    fn turn(&mut self, bridge: &mut Bridge, on: bool) {
        if let Some(state) = &mut self.state {
            state.on = on;
        }
        // the other choices of this file are made on the page Alerts
        let save = move |pc: &Pc| alerts::save(pc, &Config { devices: on, ..alerts::load(pc) }, on);
        self.change(bridge, save, |strerror| tr!("That couldn't be saved: {strerror}.", strerror));
    }

    fn forget(bridge: &mut Bridge) {
        let ask = Ask::new(tr!("Delete the history of the camera and the microphone?"))
            .part(tr!("What the sound system remembers stays."))
            .warn(tr!("This can't be undone."));
        bridge.ask(ask, |app, yes| {
            if yes {
                let failed = |strerror| tr!("It couldn't be deleted: {strerror}.", strerror);
                app.pages.capture.change(&mut app.bridge, capture::forget, failed);
            }
        });
    }

    /// A new choice for the history.
    fn history(&self, ui: &mut Ui, free: bool) -> (Option<bool>, bool) {
        let look = worn(ui);
        let state = self.state.as_ref();
        let (mut on, mut turned, mut delete) = (state.is_some_and(|s| s.on), None, false);
        head(ui, tr!("History"));
        let can = !self.busy && state.is_some_and(|s| !s.why_not);
        if ui.add_enabled_ui(can, |ui| kit::tick(ui, &mut on, &tr!("Keep a history from now on"))).inner.changed() {
            turned = Some(on);
        }
        ui.horizontal_top(|ui| {
            ui.add_space(look.px(26.0));
            ui.vertical(|ui| {
                kit::dim(
                    ui,
                    tr!(
                        "Looks every 10 seconds from signing in to signing out, also when this window is closed, so a shorter use can be missed. Only this PC has the list, only your account can read it, and entries go after 90 days. The newest 500 are kept. A program that wants to hide from it can. It takes about 15 MB of memory, together with the alerts."
                    ),
                )
            });
        });
        let Some(state) = state else { return (turned, delete) };
        if !state.trouble.is_empty() && !self.busy {
            kit::text(ui, &state.trouble);
        }
        lines(ui, &state.lines);
        if !state.lines.is_empty() {
            delete = button(&tr!("Delete the whole history…")).show_if(ui, free && !self.busy).clicked();
        } else if state.on {
            kit::text(ui, tr!("Nothing so far."));
        }
        (turned, delete)
    }
}

fn head(ui: &mut Ui, title: String) {
    ui.add_space(worn(ui).px(10.0));
    kit::title(ui, title);
}

fn lines(ui: &mut Ui, all: &[String]) {
    for line in all {
        kit::text(ui, line);
    }
}

impl Page for Capture {
    fn show(&mut self, ui: &mut Ui, bridge: &mut Bridge) {
        let (mut turned, mut delete) = (None, false);
        kit::scroll(ui, "camera and mic", |ui| {
            kit::dim(
                ui,
                tr!("Linux keeps no record of when an app used the camera or the microphone, or for how long. This page shows what can be known."),
            );
            head(ui, tr!("Right now"));
            kit::dim(ui, tr!("Programs of other accounts and of the system itself can't be seen here."));
            if self.now.is_empty() {
                kit::text(ui, tr!("Looking…"));
            }
            lines(ui, &self.now);
            head(ui, tr!("Apps that recorded sound at some time"));
            let found = self.remembered.as_ref();
            if found.is_none_or(|r| r.kept) {
                kit::dim(
                    ui,
                    tr!(
                        "The sound system remembers how loud each app was, so it knows their names, but not when it was. Recording the PC's own sound or showing how loud the microphone is counts as well."
                    ),
                );
            } else {
                kit::dim(ui, tr!("Your sound system keeps no such list."));
            }
            if let Some(found) = found {
                lines(ui, &found.recorders);
                if found.kept && found.recorders.is_empty() {
                    kit::text(ui, tr!("None so far."));
                }
                if !found.answers.is_empty() {
                    head(ui, tr!("What you answered when an app asked"));
                    kit::dim(ui, tr!("Your desktop remembers this and doesn't ask again."));
                    lines(ui, &found.answers);
                }
            }
            (turned, delete) = self.history(ui, bridge.free());
        });
        if let Some(on) = turned {
            self.turn(bridge, on);
        }
        if delete {
            Capture::forget(bridge);
        }
    }

    fn opened(&mut self, bridge: &mut Bridge) {
        if !self.busy {
            self.state = Some(State::of(&bridge.pc));
        }
        let mut first = true;
        let look = move |work: &Work| {
            if first {
                let _ = capture::tidy(&work.pc); // old entries also go when nothing new is written
            }
            let now = whole(|| capture::look(&work.pc)).ok();
            let remembered = first.then(|| Remembered::of(&work.pc));
            first = false;
            (now_words(now), remembered, State::of(&work.pc))
        };
        self.again = Some(bridge.told_once(PAUSE, look, |app, (now, remembered, state)| {
            let page = page(app);
            if page.again.is_none() {
                return; // nobody is there any more
            }
            page.now = now;
            page.remembered = remembered.or(page.remembered.take());
            if !page.busy {
                page.state = Some(state);
            }
        }));
    }

    fn left(&mut self, _bridge: &mut Bridge) {
        self.again = None;
        self.now.clear(); // it isn't "now" any more when somebody comes back
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs in a process of its own: the time zone counts for all of it.
    #[test]
    fn when_summer_time_ends_meanwhile() {
        const CHILD: &str = "TUX_CREW_TEST_OF_SUMMER_TIME";
        if std::env::var_os(CHILD).is_none() {
            let name = "pages::capture::tests::when_summer_time_ends_meanwhile";
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            let ended = child.args(["--exact", name]).env(CHILD, "1").env("TZ", "CET-1CEST,M3.5.0,M10.5.0/3").output().unwrap();
            assert!(ended.status.success(), "{}", String::from_utf8_lossy(&ended.stdout));
            return;
        }
        let evening = 1_792_875_600; // 2026-10-24, 23:00 in summer time, which ends that night
        let hours = |n: i64| evening + n * 3600;
        assert_eq!(lasted(evening, hours(1), false), "2026-10-24, 23:00 to 2026-10-25, 00:00");
        assert_eq!(lasted(hours(1), hours(5), false), "2026-10-25, 00:00 CEST to 03:00 CET");
        assert_eq!(lasted(evening, hours(34), false), "2026-10-24, 23:00 CEST to 2026-10-26, 08:00 CET");
        assert_eq!(lasted(evening, hours(5), true), "2026-10-24, since 23:00");
    }
}
