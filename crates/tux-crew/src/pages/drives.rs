// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Drives: mounting, unlocking and taking away with udisks, and the test that is built into a drive. What is written down for each start,
//! RAID and LVM are only shown.

use std::collections::HashMap;
use std::time::Duration;

use crew::drives::{self, Block, Can, LOOK, Raid, RaidState, Row};
use crew::selftest::{self, Tests};
use crew::step::{Fix, Job, Mark};
use crew::system::Pm;
use crew::tr;

use super::Pages;
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide, by_admin, install_hint};

pub type Drives = ListPage<Blocks>;

#[derive(Default)]
pub struct Blocks {
    seen: Seen,
    /// A test was started or stopped here, so its state is worth a look.
    tested: bool,
}

/// What the list doesn't show.
#[derive(Default)]
pub struct Seen {
    /// smartctl is there, or how to get it.
    how: Option<String>,
    /// By the name of the drive. Only known with the administrator's rights.
    tests: HashMap<String, Tests>,
}

/// Can it be tested now, and can that be stopped? tests: as far as they are known.
fn test_buttons(b: &Block, tests: &HashMap<String, Tests>) -> Option<Can> {
    match tests.get(b.tested()?) {
        Some(t) if !t.can => None,
        Some(t) if t.now.is_some() => Some(Can::StopTest),
        _ => Some(Can::Test),
    }
}

fn test(b: &Block, t: &Tests) -> Thing<Blocks> {
    let shade = match t.mark() {
        Mark::Fail => Shade::Fail,
        _ if t.can => Shade::Plain,
        _ => Shade::Dim,
    };
    Thing::new(format!("test {}", b.path), [drives::name(b), t.state(), t.when()])
        .group(tr!("Self-tests"))
        .shade(shade)
        .more(t.about())
        .can(b.clone(), test_buttons(b, &HashMap::from([(b.tested().unwrap_or_default().to_string(), t.clone())])).into_iter().collect::<Vec<_>>())
}

fn block(b: &Block, group: &str, udisks: bool, tests: &HashMap<String, Tests>) -> Thing<Blocks> {
    let place = match () {
        () if !b.places.is_empty() => {
            b.places.iter().map(|place| if place == "[SWAP]" { tr!("swap") } else { place.clone() }).collect::<Vec<_>>().join(", ")
        }
        () if b.can().contains(&Can::Mount) => tr!("Not mounted"),
        () => String::new(),
    };
    let mut can = if udisks { b.can() } else { vec![] };
    can.extend(test_buttons(b, tests));
    Thing::new(&b.path, [drives::name(b), drives::words(b), place]).group(group).more(&b.path).can(b.clone(), can)
}

fn row(r: &Row) -> Thing<Blocks> {
    let how = if r.gone { format!("{} ({})", r.how, tr!("not there right now")) } else { r.how.clone() };
    let thing = Thing::new(format!("table {} {}", r.what, r.place), [r.what.clone(), how, r.place.clone()])
        .group(tr!("Mounted at each start (fstab, crypttab)"));
    if r.gone {
        return thing.shade(Shade::Warn).more(tr!(
            "This one isn't there, and the PC may wait for it at the next start. If it is gone for good, take its line out of the file with an editor."
        ));
    }
    thing.more(tr!("This page only shows these lines: with a mistake in them, the PC may not start any more."))
}

fn raid(r: &Raid) -> Thing<Blocks> {
    let (state, shade) = match r.state {
        RaidState::Whole => (tr!("Whole"), Shade::Plain),
        RaidState::Lacks => (tr!("A disk is missing"), Shade::Fail),
        RaidState::Stopped => (tr!("Not started"), Shade::Warn),
    };
    Thing::new(format!("raid {}", r.name), [r.name.clone(), r.about.clone(), state]).group(tr!("RAID")).shade(shade).more(&r.about)
}

fn step(title: String, note: String, work: Job) -> Next {
    Fix { record: "tool".into(), group: String::new(), ..Fix::own("drive", title, note, work) }.into()
}

impl Tool for Blocks {
    type Act = Can;
    type Item = Block;
    type Seen = Seen;

    fn page(pages: &mut Pages) -> &mut Drives {
        &mut pages.drives
    }

    fn face(&self) -> Face<Can> {
        Face {
            name: tr!("Drives"),
            columns: vec![
                (tr!("Drive"), Wide::Rest(250.0)),
                (tr!("What is on it"), Wide::Rest(230.0)),
                (tr!("Where it is mounted"), Wide::Rest(190.0)),
            ],
            lead: tr!("The drives of this PC and what is on them. What the system itself uses can't be taken away here."),
            find: String::new(),
            buttons: vec![
                Button::line(Can::Mount, tr!("Mount…")),
                Button::line(Can::Unmount, tr!("Unmount…")),
                Button::line(Can::Unlock, tr!("Unlock…")),
                Button::line(Can::Lock, tr!("Lock…")),
                Button::line(Can::TakeAway, tr!("Remove safely…")),
                Button::line(Can::Test, tr!("Test the drive…")).tip(tr!("The test that is built into it. It only reads, and nothing on it changes.")),
                Button::line(Can::StopTest, tr!("Stop the test…")),
            ],
        }
    }

    fn unlock(&self) -> Option<String> {
        Some(LOOK.into())
    }

    fn took(&mut self, seen: Seen) {
        self.seen = seen;
    }

    fn soon(&self) -> Option<Duration> {
        self.seen.tests.values().any(|t| t.now.is_some()).then_some(Duration::from_secs(30))
    }

    fn wants_rest(&self) -> bool {
        self.tested
    }

    fn read(&self) -> Read<Blocks> {
        Box::new(|work, secret| {
            let pc = &work.pc;
            let all = drives::read(pc).ok_or_else(|| tr!("lsblk gave no answer that can be read."))?;
            let udisks = pc.have("udisksctl");
            let (reports, rest): (Vec<_>, Vec<_>) =
                secret.map(drives::rest).unwrap_or_default().into_iter().partition(|(title, _)| title.starts_with(selftest::TITLE));
            reports.iter().for_each(|(_, lines)| selftest::understood(pc, &["DRIVES"], &lines.join("\n")));
            let tests: HashMap<String, Tests> =
                reports.iter().map(|(title, lines)| (title[selftest::TITLE.len()..].into(), selftest::read(&lines.join("\n")))).collect();
            let mut things: Vec<Thing<Blocks>> =
                all.iter().flat_map(|drive| drive.all().into_iter().map(|b| block(b, &drives::name(drive), udisks, &tests))).collect();
            things.extend(all.iter().filter_map(|b| Some(test(b, tests.get(b.tested()?)?))));
            things.extend(drives::raids(pc).iter().map(raid));
            for (title, lines) in rest {
                let lines: Vec<String> = lines.iter().map(|line| line.trim_end().to_string()).collect();
                let first = lines.iter().map(|line| line.trim()).find(|line| !line.is_empty()).unwrap_or_default().to_string();
                things
                    .push(Thing::new(format!("rest {title}"), [title, first, String::new()]).group(tr!("LVM and encryption")).more(lines.join("\n")));
            }
            things.extend(drives::table(pc).iter().map(row));
            let note = if udisks {
                String::new()
            } else {
                let how = install_hint(work.system.pm, &[(Pm::None, "udisks2")]);
                tr!("Mounting from here needs udisks: {how}", how)
            };
            let how = (!pc.have("smartctl")).then(|| install_hint(work.system.pm, &[(Pm::None, "smartmontools")]));
            Ok(Found { things, note, whole: secret.is_some(), seen: Seen { how, tests }, ..Found::default() })
        })
    }

    fn press(&mut self, act: Can, item: Option<&Block>, _: &List<Blocks>, _: &mut Bridge) -> Next {
        let Some(b) = item else { return Next::Nothing };
        let name = drives::name(b);
        match act {
            Can::Mount => step(
                tr!("Mount {name}", name),
                tr!("Its files can be opened after that. Drives inside the PC may ask for your password."),
                drives::mount(b.clone()),
            ),
            Can::Unmount => step(tr!("Unmount {name}", name), tr!("Close its files first. You can mount it again here."), drives::unmount(b.clone())),
            Can::Lock => step(tr!("Lock {name}", name), tr!("After that it takes its password to open it again."), drives::lock(b.clone())),
            Can::TakeAway => step(
                tr!("Remove {name} safely", name),
                tr!(
                    "This writes down everything that is still on its way, unmounts and locks all its parts, and turns the drive off. Close its files first."
                ),
                drives::take_away(b.clone()),
            ),
            Can::Test if self.seen.how.is_some() => {
                Next::Say(tr!("Testing a drive needs smartctl: {how}", how = self.seen.how.clone().unwrap_or_default()))
            }
            Can::Test => {
                let known = b.tested().and_then(|name| self.seen.tests.get(name)).cloned().unwrap_or_default();
                let kinds = vec![
                    (tr!("Short: a small part. {time}", time = known.takes(false)), "short".to_string()),
                    (tr!("Long: the whole drive. {time}", time = known.takes(true)), "long".to_string()),
                ];
                Next::Fill(Form::new(tr!("Test {name}", name), tr!("Start…"), vec![Field::choice("kind", tr!("Which test"), kinds)]))
            }
            Can::StopTest => {
                self.tested = true;
                let note = tr!("What it has read so far doesn't count. You can start it again at any time.");
                by_admin(format!("{} stop {}", selftest::ACTION, b.tested().unwrap_or_default()), tr!("Stop the test of {name}", name), note).into()
            }
            Can::Unlock => {
                Next::Fill(Form::new(tr!("Unlock {name}", name), tr!("Unlock"), vec![Field::secret("password", tr!("Password of the drive"))]))
            }
        }
    }

    fn filled(&mut self, act: Can, item: Option<&Block>, form: &Form) -> Next {
        let Some(b) = item else { return Next::Nothing };
        if act == Can::Test {
            self.tested = true;
            let mut note = vec![tr!(
                "The drive reads itself. Nothing on it changes, and you can go on using the PC. It can be a little slower until that is done."
            )];
            if form.value("kind") == "long" {
                note.push(tr!("Turning the PC off or sleep stops the test."));
            }
            note.push(tr!("The result stands on this page under “Self-tests”."));
            let action = format!("{} {} {}", selftest::ACTION, form.value("kind"), b.tested().unwrap_or_default());
            return by_admin(action, tr!("Test {name}", name = drives::name(b)), note.join("\n")).into();
        }
        let password = form.value("password").to_string();
        if password.is_empty() {
            return Next::Say(tr!("Type the password first."));
        }
        let fix = Fix {
            free: true,
            group: String::new(),
            record: String::new(),
            ..Fix::own("drive", tr!("Unlock {name}", name = drives::name(b)), "", drives::unlock(b.clone(), password))
        };
        fix.into()
    }
}
