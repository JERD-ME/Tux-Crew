// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Software RAIDs with mdadm, a view of the page Drives.

use std::time::Duration;

use crew::drives;
use crew::erase::{self, Around, Target};
use crew::raid::{self, Member, Raid, State};
use crew::raids::{self, Health, Wish};
use crew::system::Pm;
use crew::text::human;
use crew::tr;

use super::Pages;
use crate::app::App;
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Missing, Next, Read, Shade, Thing, Tool, Wide, install_hint};

pub type Raids = ListPage<Mdadm>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    New,
    /// Those that wait.
    Start,
    /// This one, although a drive is missing.
    Run,
    Check,
    StopCheck,
    Add,
    Out,
    Stop,
    Delete,
}

#[derive(Default)]
pub struct Seen {
    free: Vec<Target>,
    kinds: Vec<(String, String)>,
    /// Something is going on in one of them.
    busy: bool,
}

#[derive(Default)]
pub struct Mdadm {
    seen: Seen,
}

/// The field of a drive that can be ticked.
fn field(words: &str) -> String {
    format!("drive {words}")
}

fn of_raid(r: &Raid, name: &str, lines: &[String]) -> Thing<Mdadm> {
    let mut can = vec![];
    let health = raids::health(r);
    if !r.of_board {
        match health {
            Health::Stopped => can.push(Act::Run),
            _ if r.doing == "check" => can.push(Act::StopCheck),
            _ if r.has_spares() && r.missing == 0 && !r.is_busy() => can.push(Act::Check),
            _ => {}
        }
        if r.runs && r.has_spares() {
            can.push(Act::Add);
        }
        if r.runs {
            can.push(Act::Stop);
        }
        can.push(Act::Delete);
    }
    let shade = match health {
        Health::Whole => Shade::Plain,
        Health::Lacks => Shade::Fail,
        Health::Stopped => Shade::Warn,
    };
    let mut more = lines.to_vec();
    if r.of_board {
        more.insert(0, tr!("The mainboard has set up this RAID, so it is only shown. It is changed in the settings of the mainboard."));
    }
    let kind = if r.each > 0 { tr!("{kind}, {size} of each drive", kind = raids::about(r), size = human(r.each)) } else { raids::about(r) };
    more.insert(0, kind.clone());
    Thing::new(format!("raid {}", r.name), [name.to_string(), raids::state(r, lines), kind])
        .group(name)
        .shade(shade)
        .more(more.join("\n"))
        .can((r.clone(), None), can)
}

fn of_member(r: &Raid, name: &str, member: &Member, blocks: &[drives::Block]) -> Thing<Mdadm> {
    let path = format!("/dev/{}", member.name);
    // the name of the drive that the part is on says more than that of the part
    let on = |drive: &&drives::Block| drive.all().iter().any(|b| b.path == path);
    let drive = blocks.iter().find(on).map(drives::name).filter(|_| !member.name.is_empty());
    let about = match drive {
        Some(drive) if !drive.contains(&format!("({})", member.name)) && drive != member.name => format!("{}: {drive}", member.name),
        Some(drive) => drive,
        None => member.name.clone(),
    };
    let shade = if member.state == State::Broken { Shade::Fail } else { Shade::Plain };
    let can = if r.of_board || !r.runs || !r.has_spares() { vec![] } else { vec![Act::Out] };
    Thing::new(format!("member {} {}", r.name, member.name), [about, raids::member_state(r, member), tr!("Drive of this RAID")])
        .group(name)
        .shade(shade)
        .more(path)
        .can((r.clone(), Some(member.clone())), can)
}

impl Tool for Mdadm {
    type Act = Act;
    type Item = (Raid, Option<Member>);
    type Seen = Seen;

    fn page(pages: &mut Pages) -> &mut Raids {
        &mut pages.raids
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("RAIDs"),
            columns: vec![(tr!("RAID or drive"), Wide::Rest(230.0)), (tr!("How it is"), Wide::Rest(260.0)), (tr!("Kind"), Wide::Rest(260.0))],
            lead: tr!("Several drives that work as one, so that files stay when a drive breaks. The program mdadm does this."),
            find: String::new(),
            buttons: vec![
                Button::always(Act::New, tr!("New RAID…")),
                Button::sometimes(Act::Start, tr!("Start those that wait…")),
                Button::line(Act::Run, tr!("Start it…")),
                Button::line(Act::Check, tr!("Check it…")),
                Button::line(Act::StopCheck, tr!("Stop the check…")),
                Button::line(Act::Add, tr!("Add a drive…")),
                Button::line(Act::Out, tr!("Take the drive out…")),
                Button::line(Act::Stop, tr!("Stop it…")),
                Button::line(Act::Delete, tr!("Delete it…")),
            ],
        }
    }

    fn took(&mut self, seen: Seen) {
        self.seen = seen;
    }

    fn soon(&self) -> Option<Duration> {
        self.seen.busy.then_some(Duration::from_secs(10))
    }

    fn read(&self) -> Read<Mdadm> {
        Box::new(|work, _| {
            let pc = &work.pc;
            let all = raid::all(pc);
            let missing = (!pc.have("mdadm") && all.is_empty()).then(|| Missing {
                what: tr!("RAIDs need the program mdadm, and it isn't installed."),
                how: install_hint(work.system.pm, &[(Pm::None, "mdadm")]),
            });
            if missing.is_some() {
                return Ok(Found { missing, ..Found::default() });
            }
            let blocks = drives::read(pc).unwrap_or_default();
            let mut things = vec![];
            for r in &all {
                let name = raids::name(pc, r);
                things.push(of_raid(r, &name, &raids::lines(pc, r)));
                things.extend(r.members.iter().map(|member| of_member(r, &name, member, &blocks)));
            }
            let waiting = raids::waiting(&blocks, &all);
            let group = tr!("Drives of a RAID that hasn't started");
            things.extend(waiting.iter().map(|b| Thing::new(&b.path, [drives::name(b), tr!("Waits"), drives::words(b)]).group(&group)));
            let note = if things.is_empty() { tr!("This PC has no RAID. A new one needs at least two free drives.") } else { String::new() };
            let can = if waiting.is_empty() { vec![] } else { vec![Act::Start] };
            let busy = all.iter().any(Raid::is_busy);
            let free = Around::with(pc, blocks).free(pc, false);
            Ok(Found { things, note, can, seen: Seen { free, kinds: erase::kinds(pc), busy }, ..Found::default() })
        })
    }

    fn press(&mut self, act: Act, item: Option<&Self::Item>, _: &List<Mdadm>, bridge: &mut Bridge) -> Next {
        if !bridge.pc.have("mdadm") {
            let how = install_hint(bridge.system.pm, &[(Pm::None, "mdadm")]);
            return Next::Say(tr!("This needs mdadm: {how}", how));
        }
        let pc = &bridge.pc;
        match (act, item) {
            (Act::New, _) => {
                if self.seen.free.len() < 2 {
                    return Next::Say(tr!(
                        "A RAID needs at least two free drives. What the system uses, and what is mounted at each start, isn't free."
                    ));
                }
                let mut kinds = self.seen.kinds.clone();
                kinds.push((tr!("none: I set it up myself, such as with encryption"), "-".into()));
                let mut fields = vec![
                    Field::text("name", tr!("Name")).value("raid"),
                    Field::choice("level", tr!("Kind"), raids::levels()),
                    Field::choice("kind", tr!("File system"), kinds),
                ];
                let ticks = self.seen.free.iter().map(|one| Field::tick(field(&one.words()), one.label()));
                fields.extend(ticks.enumerate().map(|(n, tick)| if n == 0 { tick.below() } else { tick }));
                let note = tr!("Tick the drives that should work together. All of them are erased.");
                Next::Fill(Form::new(tr!("New RAID"), tr!("Go on…"), fields).note(note))
            }
            (Act::Start, _) => raids::start().into(),
            (Act::Run, Some((r, _))) => raids::run(pc, r).into(),
            (Act::Check, Some((r, _))) => raids::check(pc, r).into(),
            (Act::StopCheck, Some((r, _))) => raids::stop_check(pc, r).into(),
            (Act::Stop, Some((r, _))) => raids::stop(pc, r).map_or_else(Next::Say, Next::from),
            (Act::Add, Some((r, _))) => {
                let names: Vec<_> = raids::fits(pc, r, &self.seen.free).iter().map(|one| (one.label(), one.words())).collect();
                if names.is_empty() {
                    return Next::Say(tr!("There is no free drive that is large enough. It needs {size}.", size = human(r.each)));
                }
                let title = tr!("Add a drive to the RAID {name}", name = raids::name(pc, r));
                Next::Fill(Form::new(title, tr!("Go on…"), vec![Field::choice("drive", tr!("Drive"), names)]).note(tr!("It is erased for that.")))
            }
            (Act::Out, Some((r, Some(member)))) => match raids::out(pc, r, member) {
                Ok(fix) => fix.into(),
                Err(why) => Next::Say(why),
            },
            (Act::Delete, Some((r, _))) => {
                let r = r.clone();
                Next::Later(Box::new(move |pc| raids::delete(pc, &r)))
            }
            _ => Next::Nothing,
        }
    }

    fn filled(&mut self, act: Act, item: Option<&Self::Item>, form: &Form) -> Next {
        if let (Act::Add, Some((r, _))) = (act, item) {
            let (r, drive) = (r.clone(), form.value("drive").to_string());
            return Next::Later(Box::new(move |pc| raids::add(pc, &r, &drive)));
        }
        let all = self.seen.free.iter().map(Target::words);
        let wish = Wish {
            name: form.value("name").into(),
            level: form.value("level").into(),
            kind: form.value("kind").into(),
            drives: all.filter(|words| form.ticked(&field(words))).collect(),
        };
        Next::Later(Box::new(move |pc| raids::make(pc, &wish)))
    }

    fn after(app: &mut App) {
        super::drives::forget_others(app, "RAID");
    }
}
