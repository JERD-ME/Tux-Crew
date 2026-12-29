// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Printers: which there are, what waits there, and getting it to print again.

use crew::pc::Pc;
use crew::printers::{self, ACTION, Paper, Printer, SERVICE, State};
use crew::step::{self, Fix, ended, job};
use crew::text::{capital, human};
use crew::{tr, trn};

use super::Pages;
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide, by_admin, by_commands};

pub type Printers = ListPage<Desk>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Start,
    Clear,
    Cancel,
    Default,
    Restart,
}

/// What a line is about.
#[derive(Clone)]
pub enum Item {
    Printer(Printer),
    Paper(Paper),
}

#[derive(Default)]
pub struct Desk;

fn paper_words(paper: &Paper) -> String {
    if paper.title.is_empty() { tr!("Document {n}", n = paper.number) } else { paper.title.clone() }
}

fn printer(p: &Printer) -> Thing<Desk> {
    let mut can = vec![];
    if matches!(p.state, State::Stopped | State::Refuses) {
        can.push(Act::Start);
    }
    if !p.papers.is_empty() {
        can.push(Act::Clear);
    }
    if !p.default {
        can.push(Act::Default);
    }
    let waits = match p.papers.len() {
        0 => capital(&tr!("nothing")),
        n => trn!("{n} document", "{n} documents", n),
    };
    let mut about: Vec<String> = p.trouble();
    if !p.says.is_empty() {
        about.push(tr!("It says: {text}", text = p.says));
    }
    match p.state {
        State::Stopped => about.push(tr!("What is sent to it waits until it is started again.")),
        State::Refuses => about.push(tr!("It turns away what is sent to it until it is started again.")),
        _ => {}
    }
    let facts = [p.way_words(), p.place.clone(), tr!("Name for programs: {name}", name = p.name)];
    about.push(facts.into_iter().filter(|fact| !fact.is_empty()).collect::<Vec<_>>().join(", "));
    let title = if p.default { tr!("{name} (default)", name = p.words()) } else { p.words() };
    Thing::new(format!("printer {}", p.name), [title, p.state_words(), waits])
        .group(tr!("Printers"))
        .shade(match p.state {
            State::Stopped | State::Refuses => Shade::Warn,
            State::Near => Shade::Dim,
            _ if !p.trouble().is_empty() => Shade::Warn,
            _ => Shade::Plain,
        })
        .more(about.join("\n"))
        .can(Item::Printer(p.clone()), can)
}

fn paper(p: &Printer, paper: &Paper) -> Thing<Desk> {
    let whose = if paper.mine { tr!("Yours") } else { tr!("Another account") };
    Thing::new(format!("paper {}", paper.number), [paper_words(paper), whose, human(paper.bytes)])
        .group(tr!("Waiting at {name}", name = p.words()))
        .more(tr!("Sent {when}", when = paper.since))
        .can(Item::Paper(paper.clone()), [Act::Cancel])
}

/// Only what is the user's own can go without the administrator.
fn cancel(papers: &[Paper], title: String, note: String) -> Fix {
    let numbers: Vec<String> = papers.iter().map(|p| p.number.to_string()).collect();
    if papers.iter().any(|p| !p.mine) {
        return Fix { partly: step::in_part(), ..by_admin(format!("{ACTION} cancel {}", numbers.join(" ")), title, note) };
    }
    let work = job(move |pc, emit| {
        // one can be printed by now, which must not keep the others
        let (failed, all) = (numbers.iter().filter(|number| pc.stream(&["cancel", number], emit) != 0).count(), numbers.len());
        if failed > 0 && all > 1 {
            emit.line(&tr!("{failed} of {all} couldn't be stopped. They may be printed already.", failed, all));
        }
        match failed {
            0 => ended::DONE,
            n if n < all => ended::PARTLY,
            _ => ended::FAILED,
        }
    });
    Fix { record: "tool".into(), partly: step::in_part(), ..Fix::own("cancel-print", title, note, work) }
}

/// All that waits at this printer now.
fn clear(pc: &Pc, name: &str) -> Result<Fix, String> {
    let now = printers::read(pc);
    let Some(p) = now.printers.iter().find(|p| p.name == name && !p.papers.is_empty()) else {
        return Err(now.unsure().unwrap_or_else(|| tr!("Nothing waits there any more.")));
    };
    let mut note: Vec<String> = p.papers.iter().map(|p| format!("  {}, {}", paper_words(p), human(p.bytes))).collect();
    if p.papers.iter().any(|p| !p.mine) {
        note.push(tr!("Some of these belong to other accounts of this PC."));
    }
    note.push(tr!("They won't be printed. The documents themselves stay. What the printer has already received may still come out."));
    Ok(cancel(&p.papers, tr!("Clear what waits at {name}", name = p.words()), note.join("\n")))
}

impl Tool for Desk {
    type Act = Act;
    type Item = Item;
    type Seen = ();

    fn page(pages: &mut Pages) -> &mut Printers {
        &mut pages.printers
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Printers"),
            columns: vec![(tr!("Printer or document"), Wide::Rest(150.0)), (tr!("State"), Wide::Rest(130.0)), (tr!("Waiting"), Wide::Rest(100.0))],
            lead: tr!("What prints, and what is stuck. To add a printer or change its settings, use the printer settings of your desktop."),
            find: String::new(),
            buttons: vec![
                Button::line(Act::Start, tr!("Start it again…")),
                Button::line(Act::Clear, tr!("Clear what waits…")),
                Button::line(Act::Cancel, tr!("Don't print this…")),
                Button::line(Act::Default, tr!("Make it the default")).tip(tr!("Programs choose it by themselves then. Only for your account.")),
                Button::sometimes(Act::Restart, tr!("Restart printing…")).tip(tr!("For documents that stay stuck even after they were cleared.")),
            ],
        }
    }

    fn read(&self) -> Read<Desk> {
        Box::new(|work, _| {
            let pc = &work.pc;
            let now = printers::read(pc);
            let known = pc.run_for(10.0, ["systemctl", "show", "-p", "LoadState", "--value", SERVICE]).1;
            let can = if known.trim() == "loaded" { vec![Act::Restart] } else { vec![] };
            let note = match () {
                () if now.unsure().is_some() => now.unsure().unwrap_or_default(),
                () if now.printers.is_empty() => tr!("No printer is set up, and none was found in the network."),
                () if now.printers.iter().all(|p| p.papers.is_empty()) => tr!("Nothing waits to be printed."),
                () => String::new(),
            };
            let mut things: Vec<Thing<Desk>> = now.printers.iter().map(printer).collect();
            things.extend(now.printers.iter().flat_map(|p| p.papers.iter().map(|one| paper(p, one))));
            Ok(Found { things, note, can, ..Found::default() })
        })
    }

    fn press(&mut self, act: Act, item: Option<&Item>, _: &List<Desk>, _: &mut Bridge) -> Next {
        match (act, item) {
            (Act::Start, Some(Item::Printer(p))) => {
                let mut note = p.trouble();
                note.push(match p.papers.len() {
                    0 => tr!("If it stops again, something is still wrong with it."),
                    _ => tr!("What waits there is printed then. Clear it first, if you don't want that."),
                });
                by_admin(format!("{ACTION} start {}", p.name), tr!("Start {name} again", name = p.words()), note.join("\n")).into()
            }
            (Act::Clear, Some(Item::Printer(p))) => {
                let name = p.name.clone();
                Next::Later(Box::new(move |pc| clear(pc, &name)))
            }
            (Act::Cancel, Some(Item::Paper(p))) => {
                let mut note = tr!("The document itself stays. What the printer has already received may still come out.");
                if !p.mine {
                    note = tr!("It belongs to another account of this PC.") + "\n" + &note;
                }
                let title = tr!("Don't print {name}", name = paper_words(p));
                cancel(std::slice::from_ref(p), title, note).into()
            }
            (Act::Default, Some(Item::Printer(p))) => {
                let title = tr!("Make {name} the default printer", name = p.words());
                let command = vec!["lpoptions".into(), "-d".into(), p.name.clone()];
                Fix { free: true, ..by_commands("default-printer", title, String::new(), vec![command]) }.into()
            }
            (Act::Restart, _) => {
                let note = tr!("What is being printed right now can come out incomplete, or start again from its first page.");
                by_admin(format!("{ACTION} restart"), tr!("Restart printing"), note).into()
            }
            _ => Next::Nothing,
        }
    }
}
