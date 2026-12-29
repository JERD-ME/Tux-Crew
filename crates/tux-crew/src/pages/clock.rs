// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Date & Time: the time zone, setting the clock over the network or by hand, and where the time comes from.

use std::time::Duration;

use crew::clock::{self, Clock, REGIONS, Source};
use crew::text;
use crew::tr;

use super::Pages;
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide, by_admin};

pub type Time = ListPage<Hands>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Zone,
    On,
    Off,
    Set,
}

#[derive(Default)]
pub struct Hands {
    zones: Vec<(String, Vec<String>)>,
    zone: String,
}

fn source(s: &Source) -> Thing<Hands> {
    let shade = if s.lost { Shade::Dim } else { Shade::Plain };
    Thing::new(format!("from {}", s.name), [s.name.clone(), text::capital(&s.state)]).group(tr!("Where the time comes from")).shade(shade)
}

fn lines(c: &Clock, drift: Option<String>) -> Vec<Thing<Hands>> {
    let group = tr!("Clock");
    let line = |key: &str, name: String, state: String| Thing::new(key, [name, state]).group(&group);
    let can = |acts: &[Act]| if c.can { acts.to_vec() } else { vec![] };
    let mut all = vec![
        line("now", tr!("Date and time"), text::date(text::now(), "%Y-%m-%d %H:%M"))
            .can((), if c.ntp == Some(true) { vec![] } else { can(&[Act::Set]) }),
        line("zone", tr!("Time zone"), c.zone.clone()).can((), can(&[Act::Zone])),
    ];
    let (state, shade) = match c.ntp {
        Some(true) if c.right => {
            (drift.map_or_else(|| tr!("On, and the clock is right"), |off| tr!("On, and the clock is right to within {off}", off)), Shade::Plain)
        }
        Some(true) => (tr!("On, but no time server has answered yet"), Shade::Warn),
        Some(false) => (tr!("Off"), Shade::Warn),
        None => (tr!("No program for it is installed, such as chrony"), Shade::Dim),
    };
    let more = tr!("With a wrong clock, websites say that their certificates aren't valid, and signing in with codes fails.");
    if c.can {
        let acts = match c.ntp {
            Some(true) => vec![Act::Off],
            Some(false) => vec![Act::On],
            None => vec![],
        };
        all.push(line("ntp", tr!("Set over the network"), state).shade(shade).more(more).can((), acts));
        let (state, more) = if c.local {
            (
                tr!("On local time, as Windows does it"),
                tr!(
                    "That suits a PC that also starts Windows. Without Windows, the clock can be an hour off after the change to or from summer time."
                ),
            )
        } else {
            (tr!("On UTC, as Linux does it"), tr!("If the PC also starts Windows, that one can show the wrong time after Linux was running."))
        };
        all.push(line("board", tr!("Clock of the mainboard"), state).more(more));
    }
    all
}

impl Tool for Hands {
    type Act = Act;
    type Item = ();
    type Seen = (Vec<(String, Vec<String>)>, String);
    const EVERY: Option<Duration> = Some(Duration::from_secs(10)); // a clock that stands still is no clock

    fn page(pages: &mut Pages) -> &mut Time {
        &mut pages.clock
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Date & Time"),
            columns: vec![(tr!("What"), Wide::Rest(260.0)), (tr!("State"), Wide::Rest(400.0))],
            lead: tr!("The clock of this PC, and who keeps it right."),
            find: String::new(),
            buttons: vec![
                Button::line(Act::Zone, tr!("Change the time zone…")),
                Button::line(Act::On, tr!("Set it over the network…")),
                Button::line(Act::Off, tr!("Don't set it over the network…")),
                Button::line(Act::Set, tr!("Set the clock…")),
            ],
        }
    }

    fn read(&self) -> Read<Hands> {
        Box::new(|work, _| {
            let pc = &work.pc;
            let clock = clock::read(pc);
            let mut things = lines(&clock, clock::drift(pc));
            things.extend(clock::sources(pc).iter().map(source));
            let note = if clock.can { String::new() } else { tr!("Changing it from here needs systemd.") };
            let zones = if clock.can { clock::zones(pc) } else { vec![] };
            Ok(Found { things, note, seen: (zones, clock.zone), ..Found::default() })
        })
    }

    fn took(&mut self, (zones, zone): (Vec<(String, Vec<String>)>, String)) {
        (self.zones, self.zone) = (zones, zone);
    }

    fn press(&mut self, act: Act, _: Option<&()>, _: &List<Hands>, _: &mut Bridge) -> Next {
        match act {
            Act::Zone => {
                let (region, place) = self.zone.split_once('/').unwrap_or(("UTC", ""));
                let mut names: Vec<(String, String)> = self.zones.iter().map(|(name, _)| (name.clone(), name.clone())).collect();
                names.push((tr!("None (UTC)"), "UTC".into()));
                // one that isn't among them is named as it is
                let has_place = |(name, places): &(String, Vec<String>)| name == region && places.iter().any(|p| p == place);
                let known = matches!(&self.zone[..], "" | "UTC") || self.zones.iter().any(has_place);
                if !known {
                    names.insert(0, (self.zone.clone(), self.zone.clone()));
                }
                let mut fields = vec![Field::choice("region", tr!("Region"), names).value(if known { region } else { &self.zone })];
                for name in REGIONS {
                    if let Some((_, places)) = self.zones.iter().find(|(one, _)| one == name) {
                        let names = places.iter().map(|p| (p.replace('_', " "), p.clone())).collect();
                        fields.push(Field::choice(name, tr!("Place"), names).value(place).only_if("region", name));
                    }
                }
                Next::Fill(Form::new(tr!("Time zone"), tr!("Use it"), fields))
            }
            Act::Set => {
                let now = text::now();
                let field = |id, title, form: &str, hint: &str| Field::text(id, title).value(&text::date(now, form)).hint(hint);
                let fields = vec![field("day", tr!("Date"), "%Y-%m-%d", "2026-12-31"), field("time", tr!("Time"), "%H:%M", "18:30")];
                Next::Fill(Form::new(tr!("Set the clock"), tr!("Set it"), fields))
            }
            Act::On => by_admin(
                "time ntp on",
                tr!("Set the clock over the network"),
                tr!("The clock is compared with time servers from now on, and stays right."),
            )
            .into(),
            Act::Off => by_admin(
                "time ntp off",
                tr!("Stop setting the clock over the network"),
                tr!("The clock can be set by hand then, and slowly gets wrong."),
            )
            .into(),
        }
    }

    fn filled(&mut self, act: Act, _: Option<&()>, form: &Form) -> Next {
        if act == Act::Zone {
            let region = form.value("region");
            let zone = if region == "UTC" || region == self.zone { region.to_string() } else { format!("{region}/{}", form.value(region)) };
            if zone == self.zone {
                return Next::Say(tr!("This time zone is in use already."));
            }
            return by_admin(
                format!("time zone {zone}"),
                tr!("Change the time zone to {zone}", zone),
                tr!("Programs that are open may show the old time until they are started again."),
            )
            .into();
        }
        let (day, time) = (form.value("day").trim(), form.value("time").trim());
        let shape = |text: &str| text.chars().map(|c| if c.is_ascii_digit() { '0' } else { c }).collect::<String>();
        if shape(day) != "0000-00-00" || shape(time) != "00:00" {
            return Next::Say(tr!("Write them like 2026-12-31 and 18:30."));
        }
        by_admin(format!("time set {day} {time}"), tr!("Set the clock to {day}, {time}", day, time), String::new()).into()
    }
}
