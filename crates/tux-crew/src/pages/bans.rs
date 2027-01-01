// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Blocked addresses, a view of the page Firewall: whom fail2ban and CrowdSec keep out, what they watch, and whom they must never block.

use crew::bans::{self, ACTION, CrowdSec, Decision, Fail2ban, Jail, LOOK, Look, Range};
use crew::guards::{self, span};
use crew::pc::Pc;
use crew::{tr, trn};

use super::Pages;
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide, by_admin, closed};

pub type Bans = ListPage<Blocks>;

const FAIL2BAN: &str = "fail2ban";
const CROWDSEC: &str = "crowdsec";

fn shown(program: &str) -> &'static str {
    if program == FAIL2BAN { "fail2ban" } else { "CrowdSec" }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Free,
    Keep,
    Change,
    Watch,
    Leave,
    /// The jail works as the other files say.
    Standard,
    /// The lists of the other files are taken over again.
    Again,
    Off,
    TurnOn,
    TurnOff,
    Block,
    Add,
}

#[derive(Clone)]
pub enum Item {
    Program(&'static str),
    Banned(String),
    Decided(Decision),
    Jail(Jail),
    /// Something that could be watched, or is.
    Thing(&'static str, String),
    Never(&'static str, String),
}

#[derive(Default)]
pub struct Blocks {
    look: Look,
}

fn program(pc: &Pc, name: &'static str) -> Option<Thing<Blocks>> {
    let on = guards::runs(pc, name)?;
    let state = if on { tr!("Running") } else { tr!("Stopped") };
    let can = if on { Act::TurnOff } else { Act::TurnOn };
    let about = match name {
        FAIL2BAN => tr!("Reads the logs of this PC and blocks whoever gives a wrong password too often."),
        _ => tr!("Reads the logs of this PC, and shares the addresses of attackers with the other PCs that use it."),
    };
    let thing = Thing::new(name, [shown(name).to_string(), about, state]).group(tr!("Programs"));
    Some(thing.shade(if on { Shade::Plain } else { Shade::Warn }).can(Item::Program(name), [can]))
}

fn limits(jail: &Jail) -> String {
    let times = trn!("{n} try", "{n} tries", jail.tries as usize);
    tr!("{times} within {span}, then blocked: {lasts}", times, span = span(jail.within), lasts = long(jail.lasts))
}

/// How long an address stays blocked.
fn long(lasts: i64) -> String {
    if lasts < 0 { tr!("for good") } else { span(lasts) }
}

fn from_fail2ban(f: &Fail2ban) -> Vec<Thing<Blocks>> {
    let mut all = vec![];
    for jail in &f.jails {
        for ban in &jail.bans {
            let until = match &ban.until[..] {
                "" => String::new(),
                // what it writes for a ban that never ends
                until if until.starts_with("9999") => tr!("for good"),
                until => tr!("until {when}", when = until.get(..16).unwrap_or(until)),
            };
            let thing = Thing::new(format!("ban {} {}", jail.name, ban.address), [ban.address.clone(), format!("fail2ban, {}", jail.name), until]);
            all.push(thing.group(tr!("Blocked now")).can(Item::Banned(ban.address.clone()), [Act::Free, Act::Keep]));
        }
    }
    for jail in &f.jails {
        let count = trn!("{n} blocked so far", "{n} blocked so far", jail.ever as usize);
        let thing = Thing::new(format!("jail {}", jail.name), [jail.name.clone(), format!("fail2ban, {}", limits(jail)), count]);
        let mut can = vec![Act::Change, Act::Leave];
        can.extend(f.changed.contains(&jail.name).then_some(Act::Standard));
        all.push(thing.group(tr!("What is watched")).can(Item::Jail(jail.clone()), can));
    }
    all
}

fn from_crowdsec(c: &CrowdSec) -> Vec<Thing<Blocks>> {
    let mut all = vec![];
    for (n, one) in c.blocked.iter().enumerate() {
        let left = one.left.map(|left| tr!("for another {span}", span = span(left))).unwrap_or_default();
        let from: Vec<&str> = [&one.country, &one.network].into_iter().map(String::as_str).filter(|text| !text.is_empty()).collect();
        let thing = Thing::new(format!("decision {} {n}", one.number), [one.value.clone(), format!("CrowdSec, {}", one.reason), left]);
        let is_address = Range::of(&one.value).is_some();
        let can = if is_address && c.never.is_some() { vec![Act::Free, Act::Keep] } else { vec![Act::Free] };
        all.push(thing.group(tr!("Blocked now")).more(from.join(", ")).can(Item::Decided(one.clone()), can));
    }
    for (name, about) in &c.watched {
        let thing = Thing::new(format!("watched {name}"), [name.clone(), format!("CrowdSec, {about}"), String::new()]);
        all.push(thing.group(tr!("What is watched")).can(Item::Thing(CROWDSEC, name.clone()), [Act::Leave]));
    }
    all
}

fn never(program: &'static str, all: &[String]) -> Vec<Thing<Blocks>> {
    let line = |address: &String| {
        let thing = Thing::new(format!("never {program} {address}"), [address.clone(), shown(program).to_string(), String::new()]);
        thing.group(tr!("Never blocked")).can(Item::Never(program, address.clone()), [Act::Off])
    };
    all.iter().map(line).collect()
}

fn could(program: &'static str, name: &str, about: &str, changed: bool) -> Thing<Blocks> {
    let about = if about.is_empty() { shown(program).to_string() } else { format!("{}, {about}", shown(program)) };
    let thing = Thing::new(format!("could {program} {name}"), [name.to_string(), about, String::new()]);
    thing
        .group(tr!("What could be watched, too"))
        .shade(Shade::Dim)
        .can(Item::Thing(program, name.into()), if changed { vec![Act::Watch, Act::Standard] } else { vec![Act::Watch] })
}

fn note(look: &Look) -> String {
    let silent = [look.fail2ban.as_ref().is_some_and(|f| f.on && f.silent), look.crowdsec.as_ref().is_some_and(|c| c.on && c.silent)];
    let mut note = vec![];
    // none that anybody knows of isn't the same as none
    if look.blocked() > 0 || !silent.contains(&true) {
        note.push(if look.cut {
            trn!("At least {n} address is blocked now.", "At least {n} addresses are blocked now.", look.blocked())
        } else {
            trn!("{n} address is blocked now.", "{n} addresses are blocked now.", look.blocked())
        });
    }
    if let Some(zone) = look.fail2ban.as_ref().and_then(|f| f.idle.as_ref()) {
        note.push(tr!("fail2ban writes whom it blocks into the zone {zone} of firewalld, which nothing uses here. So nobody is kept out. The page Firewall can move your network card into that zone.", zone));
    }
    if silent[0] {
        note.push(tr!("fail2ban didn't say whom it blocks."));
    }
    if silent[1] {
        note.push(tr!("CrowdSec didn't say whom it blocks."));
    }
    if look.fail2ban.as_ref().is_some_and(|f| f.old) {
        note.push(tr!("Somebody has changed the addresses that are never blocked in another file of fail2ban. That doesn't count until the lists are put together again."));
    }
    if look.fail2ban.as_ref().is_some_and(|f| f.on) && look.crowdsec.as_ref().is_some_and(|c| c.on) {
        note.push(tr!("Both programs keep a list of their own, so an address can be on both."));
    }
    if look.crowdsec.as_ref().is_some_and(|c| c.on && c.only_decides()) {
        note.push(tr!(
            "CrowdSec only decides. Nothing on this PC carries that out: that takes a bouncer, such as the package crowdsec-firewall-bouncer."
        ));
    }
    note.join(" ")
}

impl Blocks {
    /// Which programs can do this now, the one that is taken without a choice first.
    fn who(&self, act: Act) -> Vec<&'static str> {
        let (fail2ban, crowdsec) = (self.look.fail2ban.as_ref().filter(|f| f.on), self.look.crowdsec.as_ref().filter(|c| c.on));
        let first = fail2ban.is_some_and(|f| act != Act::Block || !f.jails.is_empty());
        let second = crowdsec.is_some_and(|c| act != Act::Add || c.never.is_some());
        [(FAIL2BAN, first), (CROWDSEC, second)].into_iter().filter(|(_, can)| *can).map(|(name, _)| name).collect()
    }

    fn choice(who: &[&'static str]) -> Option<Field> {
        let names = who.iter().map(|name| (shown(name).to_string(), name.to_string())).collect();
        (who.len() > 1).then(|| Field::choice("program", tr!("Program"), names))
    }

    fn block(&self) -> Next {
        let who = self.who(Act::Block);
        let jails = self.look.fail2ban.iter().flat_map(|f| &f.jails).map(|jail| (format!("{} ({})", jail.name, long(jail.lasts)), jail.name.clone()));
        let jail = Field::choice("jail", tr!("Rule"), jails.collect());
        let all = [3600, 86_400, 604_800, 2_592_000, 315_360_000];
        let spans = all.map(|n| (if n == all[4] { tr!("for good") } else { span(n) }, n.to_string())).to_vec();
        let lasts = Field::choice("lasts", tr!("How long"), spans);
        let mut fields: Vec<Field> = Self::choice(&who).into_iter().collect();
        fields.push(Field::text("address", tr!("Address")).hint("203.0.113.7"));
        let reach = match who[..] {
            [FAIL2BAN] => {
                fields.push(jail);
                tr!("fail2ban then keeps this address away from what the rule watches.")
            }
            [CROWDSEC] => {
                fields.push(lasts);
                tr!("CrowdSec then keeps this address away from all of this PC.")
            }
            _ => {
                fields.extend([jail.only_if("program", FAIL2BAN), lasts.only_if("program", CROWDSEC)]);
                tr!("fail2ban keeps the address away from what the rule watches, and CrowdSec from all of this PC.")
            }
        };
        let note = format!("{reach} {}", tr!("Your own router and this PC itself can't be blocked."));
        Next::Fill(Form::new(tr!("Block an address"), tr!("Block it…"), fields).note(note))
    }
}

fn run(words: String, title: String, note: String) -> Next {
    by_admin(format!("{ACTION} {words}"), title, note).into()
}

fn number(form: &Form, id: &str) -> Option<i64> {
    form.value(id).trim().parse().ok().filter(|n| *n > 0)
}

impl Tool for Blocks {
    type Act = Act;
    type Item = Item;
    type Seen = Look;

    fn page(pages: &mut Pages) -> &mut Bans {
        &mut pages.bans
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Blocked addresses"),
            columns: vec![(tr!("Name"), Wide::Rest(190.0)), (tr!("Details"), Wide::Rest(300.0)), (tr!("State"), Wide::Rest(150.0))],
            lead: tr!(
                "fail2ban and CrowdSec block addresses that try to get in. They write rules of their own next to those of your firewall. CrowdSec also sends the addresses of attackers to its makers, and gets their list."
            ),
            find: tr!("Address or name"),
            buttons: vec![
                Button::sometimes(Act::Block, tr!("Block an address…")),
                Button::sometimes(Act::Add, tr!("Never block an address…")),
                Button::sometimes(Act::Again, tr!("Put the lists together again…")),
                Button::line(Act::Free, tr!("Let it in again…")),
                Button::line(Act::Keep, tr!("Never block it…")),
                Button::line(Act::Off, tr!("Take off the list…")),
                Button::line(Act::Change, tr!("Change the limits…")),
                Button::line(Act::Leave, tr!("Stop watching it…")),
                Button::line(Act::Standard, tr!("Back to the usual settings…")),
                Button::line(Act::Watch, tr!("Watch it…")),
                Button::line(Act::TurnOn, tr!("Turn on…")),
                Button::line(Act::TurnOff, tr!("Turn off…")),
            ],
        }
    }

    fn unlock(&self) -> Option<String> {
        Some(LOOK.into())
    }

    fn wants_rest(&self) -> bool {
        true
    }

    fn read(&self) -> Read<Blocks> {
        Box::new(|work, said| {
            let pc = &work.pc;
            let mut things: Vec<_> = [FAIL2BAN, CROWDSEC].into_iter().filter_map(|name| program(pc, name)).collect();
            let Some(said) = said else { return Ok(Found { things, note: closed(), ..Found::default() }) };
            let look = bans::read(said);
            let (fail2ban, crowdsec) = (look.fail2ban.as_ref(), look.crowdsec.as_ref());
            fail2ban.iter().for_each(|f| things.extend(from_fail2ban(f)));
            crowdsec.iter().for_each(|c| things.extend(from_crowdsec(c)));
            fail2ban.iter().for_each(|f| things.extend(never(FAIL2BAN, &f.never)));
            crowdsec.iter().filter_map(|c| c.never.as_ref()).for_each(|all| things.extend(never(CROWDSEC, all)));
            for f in fail2ban.iter().filter(|f| f.on) {
                let new = f.useful.iter().filter(|name| !f.jails.iter().any(|jail| jail.name == **name));
                things.extend(new.map(|name| could(FAIL2BAN, name, "", f.changed.contains(name))));
            }
            crowdsec.iter().filter(|c| c.on).for_each(|c| things.extend(c.more.iter().map(|(name, about)| could(CROWDSEC, name, about, false))));
            let note = note(&look);
            let old = fail2ban.is_some_and(|f| f.on && f.old);
            let blocks = Blocks { look };
            let mut can: Vec<Act> = [Act::Block, Act::Add].into_iter().filter(|act| !blocks.who(*act).is_empty()).collect();
            can.extend(old.then_some(Act::Again));
            Ok(Found { things, note, can, whole: true, seen: blocks.look, missing: None })
        })
    }

    fn took(&mut self, look: Look) {
        self.look = look;
    }

    fn press(&mut self, act: Act, item: Option<&Item>, _: &List<Blocks>, _: &mut Bridge) -> Next {
        match (act, item) {
            (Act::Block, _) => self.block(),
            (Act::Add, _) => {
                let mut fields: Vec<Field> = Self::choice(&self.who(Act::Add)).into_iter().collect();
                fields.push(Field::text("address", tr!("Address or network")).hint("192.168.1.0/24"));
                let note = tr!("Good for the PC or network from which you sign in yourself: a few wrong passwords then don't lock you out.");
                Next::Fill(Form::new(tr!("Never block an address"), tr!("Add it to the list"), fields).note(note))
            }
            (Act::Free, Some(Item::Banned(address))) => {
                run(format!("fail2ban free {address}"), tr!("Let {address} in again", address), tr!("If it goes on trying, it is blocked again."))
            }
            (Act::Free, Some(Item::Decided(one))) => {
                let words = if Range::of(&one.value).is_some() { format!("free {}", one.value) } else { format!("free-number {}", one.number) };
                run(
                    format!("crowdsec {words}"),
                    tr!("Let {address} in again", address = one.value),
                    tr!("If it goes on trying, it is blocked again."),
                )
            }
            (Act::Keep, Some(item)) => {
                let (program, address) = match item {
                    Item::Banned(address) => (FAIL2BAN, address),
                    Item::Decided(one) => (CROWDSEC, &one.value),
                    _ => return Next::Nothing,
                };
                keep(program, address)
            }
            (Act::Off, Some(Item::Never(program, address))) => {
                let note = tr!("{program} can block this address again.", program = shown(program));
                run(format!("{program} never {address} off"), tr!("Take {name} off the list", name = address), note)
            }
            (Act::Change, Some(Item::Jail(jail))) => {
                let minutes = |seconds: i64| (seconds / 60).max(1).to_string();
                let fields = vec![
                    Field::text("tries", tr!("Tries")).value(&jail.tries.to_string()),
                    Field::text("within", tr!("Within so many minutes")).value(&minutes(jail.within)),
                    Field::choice("how", tr!("Then blocked"), vec![(tr!("for some time"), "minutes".into()), (tr!("for good"), "good".into())])
                        .value(if jail.lasts < 0 { "good" } else { "minutes" }),
                    Field::text("lasts", tr!("For so many minutes"))
                        .value(&minutes(if jail.lasts < 0 { 3600 } else { jail.lasts }))
                        .only_if("how", "minutes"),
                ];
                Next::Fill(Form::new(tr!("The limits of {name}", name = jail.name), tr!("Go on…"), fields))
            }
            (Act::Standard, Some(Item::Jail(Jail { name, .. }) | Item::Thing(FAIL2BAN, name))) => {
                let note = tr!(
                    "What was chosen here for it goes away. Whether it is watched, and with which limits, is then up to the other files of fail2ban."
                );
                run(format!("fail2ban jail {name} standard"), tr!("Go back to the usual settings of {name}", name), note)
            }
            (Act::Again, _) => {
                let note = tr!("The addresses that were added here stay, and those in the other files of fail2ban are taken as they are now.");
                run("fail2ban again".into(), tr!("Put the lists together again"), note)
            }
            (Act::Watch, Some(Item::Thing(program, name))) => {
                let (words, note) = match *program {
                    FAIL2BAN => {
                        (format!("fail2ban jail {name} on"), tr!("fail2ban then blocks whoever tries too often there. The usual limits count."))
                    }
                    _ => (format!("crowdsec watch {name} on"), tr!("CrowdSec fetches the rules for it from its website.")),
                };
                run(words, tr!("Watch {name}", name), note)
            }
            (Act::Leave, Some(item)) => {
                let (words, name) = match item {
                    Item::Jail(jail) => (format!("fail2ban jail {} off", jail.name), &jail.name),
                    Item::Thing(CROWDSEC, name) => (format!("crowdsec watch {name} off"), name),
                    _ => return Next::Nothing,
                };
                run(words, tr!("Stop watching {name}", name), tr!("Whoever tries passwords there isn't blocked any more."))
            }
            (Act::TurnOn, Some(Item::Program(name))) => guards::switch(name, shown(name), true, tr!("It then runs now and after each start.")).into(),
            (Act::TurnOff, Some(Item::Program(name))) => {
                let note = tr!("All that it has blocked gets in again, now and after each start.");
                guards::switch(name, shown(name), false, note).into()
            }
            _ => Next::Nothing,
        }
    }

    fn filled(&mut self, act: Act, item: Option<&Item>, form: &Form) -> Next {
        if let (Act::Change, Some(Item::Jail(jail))) = (act, item) {
            let (tries, within) = (number(form, "tries").filter(|n| *n <= 1000), number(form, "within").filter(|n| *n <= 525_600));
            let lasts = if form.value("how") == "good" { Some(-1) } else { number(form, "lasts").filter(|n| *n <= 5_256_000).map(|n| n * 60) };
            let (Some(tries), Some(within), Some(lasts)) = (tries, within, lasts) else {
                return Next::Say(tr!(
                    "It can be 1 to 1000 tries within 1 to 525600 minutes, and an address stays blocked for 1 to 5256000 minutes."
                ));
            };
            let new = Jail { tries: tries as u32, within: within * 60, lasts, ..jail.clone() };
            let words = format!("fail2ban jail {} on {tries} {} {lasts}", jail.name, new.within);
            return run(words, tr!("Change the limits of {name}", name = jail.name), limits(&new));
        }
        let Some(range) = Range::of(form.value("address")) else {
            return Next::Say(tr!("That isn't an address. It looks like 203.0.113.7 or 2001:db8::7, and a network like 192.168.1.0/24."));
        };
        let who = self.who(act);
        let Some(program) = who.iter().copied().find(|name| *name == form.value("program")).or(who.first().copied()) else { return Next::Nothing };
        match act {
            Act::Add => keep(program, &range.to_string()),
            Act::Block => {
                let end = if program == FAIL2BAN { format!("{} {range}", form.value("jail")) } else { format!("{range} {}", form.value("lasts")) };
                let note = tr!("You can let it in again at any time.");
                run(format!("{program} block {end}"), tr!("Block {address}", address = range.to_string()), note)
            }
            _ => Next::Nothing,
        }
    }
}

fn keep(program: &'static str, address: &str) -> Next {
    let note = tr!("{program} then lets it try as often as it wants. An address that is blocked now gets in again.", program = shown(program));
    run(format!("{program} never {address} on"), tr!("Never block {address}", address), note)
}
