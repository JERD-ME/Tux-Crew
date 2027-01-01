// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Blocked programs: whether SELinux or AppArmor is on, what it blocked and why, and the smallest change that helps.

use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;

use crew::confine::{self, Block, Blocked, Cure, Kind, Mode, Profile, Rest, State, Want};
use crew::pc::Pc;
use crew::step::Fix;
use crew::system::Pm;
use crew::text::{capital, date};
use crew::{tr, trn};

use super::Pages;
use crate::bridge::Bridge;
use crate::output::Part;
use crate::picker::Wanted;
use crate::tools::{Button, Face, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide, by_admin, by_commands, install_hint};

pub type Confine = ListPage<Walls>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Cure,
    Loosen,
    Tighten,
    On,
    KeepOn,
    Folder,
    LabelAll,
    Program,
}

/// What a line is about.
#[derive(Clone)]
pub struct Item {
    cure: Option<Cure>,
    /// The rules that a program runs under.
    rules: String,
}

#[derive(Default)]
pub struct Walls {
    state: Option<State>,
}

fn switched(name: &str, to: bool) -> Item {
    // the other way than the exception went
    let name = confine::MAY_SWITCH.iter().find(|known| known.0 == name).map(|known| known.0);
    Item { cure: name.map(|name| Cure::Switch(name, !to)), rules: String::new() }
}

/// What stands about it below the list.
fn more(state: &State, block: &Block, cure: Option<&Cure>) -> String {
    let mut text = vec![block.sentence()];
    let name = state.kind.name();
    if state.kind == Kind::SeLinux && !block.label.is_empty() {
        text.push(tr!(
            "It runs under the rules \"{rules}\", and what it wanted has the label \"{label}\".",
            rules = block.rules,
            label = block.label
        ));
    } else if block.rules.starts_with("snap.") {
        text.push(tr!("This is the wall around Snap apps. If something in the app doesn't work, look at its permissions: snap connections"));
    } else if !block.rules.is_empty() && block.rules != "unconfined" {
        text.push(tr!("It runs under the rules \"{rules}\".", rules = block.rules));
    }
    if block.logged {
        text.push(tr!("It went through: this was only written down."));
    }
    text.push(match cure {
        Some(Cure::Label { path, is, should }) => tr!(
            "The label of {path} is wrong: it is \"{is}\" and should be \"{should}\". That happens when a file is moved here from another place. Setting the right label is the clean way, and weakens nothing.",
            path,
            is,
            should
        ),
        Some(Cure::Switch(name, _)) => tr!("The rules have a switch for this: {what} ({name}).", what = confine::about_switch(name).0, name),
        Some(Cure::Program(_)) => {
            tr!("Ubuntu only lets programs do that which have rules of their own. Apps that you download yourself, such as AppImages, often have none and then don't start. An exception for this one program helps.")
        }
        None => tr!("If {program} works as it should, there is nothing to do: that {name} blocks something now and then is normal.", program = block.program, name),
    });
    text.join("\n")
}

fn block(state: &State, now: f64, block: &Block, cure: Option<Cure>) -> Thing<Walls> {
    let on = if block.on.is_empty() { block.label.clone() } else { block.on.clone() };
    let what = if on.is_empty() || block.wants.first() == Some(&Want::OwnCode) { block.short() } else { format!("{}: {on}", block.short()) };
    let what = if matches!(block.wants.first(), Some(Want::Power(_) | Want::Other(_))) { what } else { capital(&what) }; // those are names
    let mut can = vec![];
    if cure.is_some() {
        can.push(Act::Cure);
    }
    let own = state.kind == Kind::SeLinux && confine::may_loosen(&block.rules);
    let armor = state.kind == Kind::AppArmor && !block.rules.is_empty() && !["unconfined", "unprivileged_userns"].contains(&&block.rules[..]);
    if !block.logged && (own || armor && !block.rules.starts_with("snap.")) {
        can.push(Act::Loosen);
    }
    let text = more(state, block, cure.as_ref());
    let day = if now - block.last < 86400.0 { "%H:%M" } else { "%Y-%m-%d" };
    let last = if block.last > 0.0 { date(block.last, day) } else { String::new() };
    let shade = if block.logged {
        Shade::Dim
    } else if cure.is_some() {
        Shade::Warn
    } else {
        Shade::Plain
    };
    let group = if block.logged { tr!("Only written down, not blocked") } else { tr!("Blocked in the last week") };
    Thing::new(
        format!("{} {} {} {}", block.program, block.rules, block.on, block.logged),
        [block.program.clone(), what, block.count.to_string(), last],
    )
    .group(group)
    .shade(shade)
    .more(text)
    .can(Item { cure, rules: block.rules.clone() }, can)
}

fn exceptions(pc: &Pc, rest: &Rest) -> Vec<Thing<Walls>> {
    let line = |key: String, name: String, what: String| {
        Thing::new(key, [name, capital(&what), String::new(), String::new()]).group(tr!("Exceptions, and rules that only log"))
    };
    let ours = |p: &Profile| {
        let program = confine::program_of(pc, p)?;
        let name = program.rsplit('/').next().unwrap_or_default().to_string();
        let item = Item { cure: Some(Cure::Program(program.clone())), rules: String::new() };
        Some(line(p.name.clone(), name, tr!("may make namespaces")).more(program).can(item, [Act::Tighten]))
    };
    let mut all: Vec<Thing<Walls>> = rest.profiles.iter().filter(|p| p.ours).filter_map(ours).collect();
    for p in rest.profiles.iter().filter(|p| p.logs || p.loose) {
        let of = line(p.name.clone(), p.name.clone(), tr!("its rules only log"));
        all.push(if p.loose {
            of.can(Item { cure: None, rules: p.name.clone() }, [Act::Tighten])
        } else {
            of.shade(Shade::Dim).more(tr!("Whoever made these rules wants it that way, for example because they aren't finished."))
        });
    }
    all.extend(
        rest.loose.iter().map(|t| line(t.clone(), t.clone(), tr!("its rules only log")).can(Item { cure: None, rules: t.clone() }, [Act::Tighten])),
    );
    for (name, on) in &rest.switches {
        let (what, cost) = confine::about_switch(name);
        let state = if *on { tr!("switched on") } else { tr!("switched off") };
        let weaker = confine::MAY_SWITCH.iter().any(|known| known == &(&name[..], *on));
        let item = switched(name, *on);
        // that is only so while the switch stands the way that lets something through
        let thing =
            line(name.clone(), name.clone(), if weaker && what != *name { what } else { state }).more(if weaker { cost } else { String::new() });
        all.push(if weaker && item.cure.is_some() { thing.can(item, [Act::Tighten]) } else { thing.shade(Shade::Dim) });
    }
    all
}

/// How the walls stand, in the first line.
fn standing(state: &State) -> Thing<Walls> {
    let name = state.kind.name();
    let (words, shade, more) = match state.mode {
        Mode::Blocks => {
            let more = tr!(
                "{name} keeps programs to what they are there for, so that one that was taken over can't do much. It blocks what isn't in its rules, whoever you are.",
                name
            );
            (tr!("on"), Shade::Plain, more)
        }
        Mode::Logs => (
            tr!("only writes down what it would block"),
            Shade::Fail,
            tr!("It doesn't protect this PC like that. Turn it on again, unless you are looking for a fault right now."),
        ),
        Mode::Off if state.kind == Kind::SeLinux => {
            let more = tr!(
                "While it is off, files get no labels, and with wrong ones the PC may not start. So the way back is: set SELINUX=permissive in /etc/selinux/config, take selinux=0 out of the start options if it is there, and restart. That start can take long. Then this page can turn it on."
            );
            (tr!("off"), Shade::Fail, more)
        }
        Mode::Off => {
            (tr!("off"), Shade::Warn, tr!("Some distributions leave it off on purpose. Turning it on is done in the start options of the PC."))
        }
    };
    let later = match state.later {
        Some(Mode::Blocks) => tr!("on after the next start"),
        Some(Mode::Logs) => tr!("after the next start it only writes down what it would block"),
        Some(Mode::Off) => tr!("off after the next start"),
        None => String::new(),
    };
    let words = if later.is_empty() { words } else { format!("{words}, {later}") };
    let shade = if state.mode == Mode::Blocks && state.later.is_some() { Shade::Warn } else { shade };
    Thing::new("state", [name.to_string(), capital(&words), String::new(), String::new()]).group(tr!("Now")).shade(shade).more(more)
}

fn offers(state: &State) -> Vec<Act> {
    let mut can = vec![];
    if state.kind == Kind::AppArmor {
        return if state.namespaces { vec![Act::Program] } else { can };
    }
    match (state.mode, state.later) {
        (Mode::Logs, _) => can.push(Act::On),
        (Mode::Blocks, Some(_)) => can.push(Act::KeepOn),
        _ => {}
    }
    if state.mode != Mode::Off {
        can.extend([Act::Folder, Act::LabelAll]);
    }
    can
}

/// The labels in a folder. Its owner can set them without a password.
fn label(pc: &Pc, path: PathBuf) -> Result<Fix, String> {
    let shown = path.display().to_string();
    let note = tr!(
        "Files that were moved here from elsewhere get the label that belongs to this place. Nothing else about them changes. Labels that somebody set by hand on purpose are lost."
    );
    let title = tr!("Set the right labels in {path}", path = shown);
    let mine = pc.path(&path).symlink_metadata().map_err(|e| crew::text::reason(&e))?.uid() == pc.uid;
    Ok(if mine && pc.uid != 0 {
        let folder = pc.path(&path).is_dir();
        let cmd = ["restorecon"].into_iter().chain(folder.then_some("-R")).chain(["-v", &shown]).map(String::from).collect();
        Fix { record: "tool".into(), ..by_commands("confine-label", title, note, vec![cmd]) }
    } else {
        by_admin(confine::label(&shown), title, note)
    })
}

fn exception(path: &str) -> Next {
    let name = path.rsplit('/').next().unwrap_or(path);
    let note = tr!(
        "Only this file may make namespaces then: {path}. That is what Ubuntu itself does for browsers. Do it only for a program that you trust: with a namespace, a bad one gets at parts of the kernel that had security holes before.",
        path
    );
    by_admin(confine::except(path, true), tr!("Let {name} make namespaces", name), Part::Warn(note)).into()
}

impl Walls {
    fn cure(&self, cure: &Cure, bridge: &mut Bridge) -> Next {
        match cure {
            Cure::Label { path, .. } => {
                let path = PathBuf::from(path);
                Next::Later(Box::new(move |pc| label(pc, path)))
            }
            Cure::Switch(name, on) => {
                let (what, cost) = confine::about_switch(name);
                let title = if *on { tr!("Switch on {name}", name) } else { tr!("Switch off {name}", name) };
                by_admin(confine::allow(name, *on), title, Part::Warn(format!("{what}. {cost}"))).into()
            }
            Cure::Program(path) if path.is_empty() => {
                choose(bridge);
                Next::Nothing
            }
            Cure::Program(path) => exception(path),
        }
    }

    fn loosen(&self, rules: &str) -> Next {
        let name = self.state.as_ref().map_or("", |s| s.kind.name());
        let mut note = tr!(
            "{name} doesn't protect against this one program any more: what it isn't allowed to do is only written down, now and after each start. All others stay protected. That is much better than turning {name} off, but undo it when you don't need it.",
            name
        );
        if self.state.as_ref().is_some_and(|s| s.kind == Kind::AppArmor) {
            note += " ";
            note += &tr!("The same goes for what else has its rules in the same file.");
        }
        by_admin(confine::loosen(rules, true), tr!("Only log what {rules} does", rules), Part::Warn(note)).into()
    }

    fn tighten(item: &Item) -> Next {
        match &item.cure {
            Some(Cure::Program(path)) => {
                let name = path.rsplit('/').next().unwrap_or(path);
                by_admin(confine::except(path, false), tr!("Take back the exception for {name}", name), tr!("It may not start any more then.")).into()
            }
            Some(Cure::Switch(name, on)) => {
                let note = tr!("What needed it is blocked again.");
                by_admin(confine::allow(name, *on), tr!("Switch {name} back", name), note).into()
            }
            _ => {
                let note = tr!("What isn't in its rules is blocked again.");
                by_admin(confine::loosen(&item.rules, false), tr!("Let the rules for {rules} block again", rules = item.rules), note).into()
            }
        }
    }
}

fn choose(bridge: &mut Bridge) {
    let start = bridge.pc.home.join("x");
    bridge.pick(&tr!("The program that may make namespaces"), Wanted::File(&[]), &start, |app, path| {
        if let Next::Run(fix) = exception(&path.to_string_lossy()) {
            app.pages.confine.run(&mut app.bridge, *fix);
        }
    });
}

impl Tool for Walls {
    type Act = Act;
    type Item = Item;
    type Seen = Option<State>;

    fn page(pages: &mut Pages) -> &mut Confine {
        &mut pages.confine
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Blocked programs"),
            columns: vec![
                (tr!("Program"), Wide::Rest(150.0)),
                (tr!("What"), Wide::Rest(330.0)),
                (tr!("Times"), Wide::Fixed(70.0)),
                (tr!("Last"), Wide::Fixed(110.0)),
            ],
            lead: tr!(
                "SELinux and AppArmor stand between programs and the rest of the PC. When an app or a service doesn't work and nothing says why, look here. What helps with a line is offered below the list."
            ),
            find: tr!("Find a program"),
            buttons: vec![
                Button::line(Act::Cure, tr!("Fix this…")),
                Button::line(Act::Loosen, tr!("Only log this program…")),
                Button::line(Act::Tighten, tr!("Take it back…")),
                Button::sometimes(Act::On, tr!("Turn it on again…")),
                Button::sometimes(Act::KeepOn, tr!("Keep it on after a restart…")),
                Button::sometimes(Act::Program, tr!("Allow a program…"))
                    .tip(tr!("For an app that doesn't start because it may not make namespaces, such as an AppImage")),
                Button::sometimes(Act::Folder, tr!("Set labels in a folder…"))
                    .tip(tr!("For files that were moved to a place where a service should read them")),
                Button::sometimes(Act::LabelAll, tr!("Set all labels at the next start…")),
            ],
        }
    }

    fn unlock(&self) -> Option<String> {
        Some(confine::LOOK.into())
    }

    fn read(&self) -> Read<Walls> {
        Box::new(|work, secret| {
            let pc = &work.pc;
            let Some(state) = confine::state(pc) else {
                return Ok(Found { note: tr!("This system has neither SELinux nor AppArmor."), ..Found::default() });
            };
            let (blocks, rest) = secret.map_or_else(|| (confine::blocks(pc), Rest::default()), |said| confine::from_admin(said, pc.now()));
            let (silent, Blocked { all: blocks, cut }) = (blocks.is_none(), blocks.unwrap_or_default());
            let cures = confine::cures(pc, &state, &blocks);
            let mut things = vec![standing(&state)];
            let (logged, stopped): (Vec<_>, Vec<_>) = blocks.iter().zip(cures).partition(|(b, _)| b.logged);
            things.extend(stopped.into_iter().map(|(b, cure)| block(&state, pc.now(), b, cure)));
            things.extend(exceptions(pc, &rest));
            things.extend(logged.into_iter().map(|(b, _)| block(&state, pc.now(), b, None)));
            let count = blocks.iter().filter(|b| !b.logged).count();
            let whole = secret.is_some();
            let mut note = match () {
                () if !whole && (!confine::sees_blocks(pc) || !silent && count == 0 && confine::kept_apart(pc)) => {
                    tr!("What was blocked can only be read with your password.")
                }
                () if silent => tr!("The system log didn't answer, so nobody knows whether something was blocked."),
                () if count == 0 && state.mode != Mode::Off => tr!("Nothing was blocked in the last week."),
                () if count > 0 => trn!("{n} thing was blocked in the last week.", "{n} things were blocked in the last week.", count),
                () => String::new(),
            };
            if cut {
                note = note + " " + &confine::older_are_missing();
            }
            let rules = rest.profiles.iter().filter(|p| p.blocks && !p.loose).count();
            if rules > 0 {
                note = note + " " + &trn!("{n} program has rules that block.", "{n} programs have rules that block.", rules);
            }
            if rest.unread {
                note = note + " " + &tr!("SELinux didn't say which exceptions were made, so the list can lack some.");
            }
            if whole && state.kind == Kind::SeLinux && !pc.have("semanage") {
                let package = [
                    (Pm::Dnf, "policycoreutils-python-utils"),
                    (Pm::Zypper, "policycoreutils-python-utils"),
                    (Pm::Apt, "policycoreutils-python-utils"),
                    (Pm::None, "policycoreutils-python-utils"),
                ];
                // Arch doesn't have it among its own packages
                let pm = Some(work.system.pm).filter(|pm| *pm != Pm::Pacman).unwrap_or(Pm::None);
                note =
                    note + " " + &tr!("To let the rules for one program only log, this is needed: {command}", command = install_hint(pm, &package));
            }
            let can = offers(&state);
            Ok(Found { things, note: note.trim().to_string(), can, whole, seen: Some(state), missing: None })
        })
    }

    fn took(&mut self, seen: Option<State>) {
        self.state = seen;
    }

    fn press(&mut self, act: Act, item: Option<&Item>, _: &List<Walls>, bridge: &mut Bridge) -> Next {
        match (act, item) {
            (Act::Cure, Some(Item { cure: Some(cure), .. })) => self.cure(cure, bridge),
            (Act::Loosen, Some(item)) => self.loosen(&item.rules),
            (Act::Tighten, Some(item)) => Walls::tighten(item),
            (Act::On, _) => {
                let fix = confine::turn_on();
                by_admin(fix.id, fix.title, fix.note).into()
            }
            (Act::KeepOn, _) => {
                let note = tr!("Writes SELINUX=enforcing into /etc/selinux/config. Do it after everything has worked for a while with SELinux on.");
                by_admin(confine::KEEP_ON, tr!("Keep SELinux on after a restart"), note).into()
            }
            (Act::Folder, _) => {
                let start = bridge.pc.home.clone();
                bridge.pick(&tr!("The folder whose labels are set"), Wanted::Folder, &start, |app, path| match label(&app.bridge.pc, path) {
                    Ok(fix) => app.pages.confine.run(&mut app.bridge, fix),
                    Err(why) => app.pages.confine.say(why),
                });
                Next::Nothing
            }
            (Act::LabelAll, _) => {
                let note = tr!(
                    "The next start of the PC takes some minutes longer, and it can start twice. This helps when many things are blocked, for example after SELinux was off. Labels that somebody set by hand on purpose are lost."
                );
                by_admin(confine::LABEL_ALL, tr!("Set all labels at the next start"), note).into()
            }
            (Act::Program, _) => {
                choose(bridge);
                Next::Nothing
            }
            _ => Next::Nothing,
        }
    }
}
