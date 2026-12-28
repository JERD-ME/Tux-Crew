// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view Memory & limits of the page Gaming: how early the kernel swaps, and how many files programs can watch.

use crew::kernelset::{self, Setting};
use crew::pc::Pc;
use crew::sysctl::{EVENTS, INSTANCES, SWAPPINESS, WATCHES};
use crew::tr;

use super::Pages;
use super::kernel::{about, by_whom, form, wanted};
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Form, Found, List, ListPage, Next, Read, Thing, Tool, Wide};

pub type Tuning = ListPage<Limits>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Change,
    Back,
    All,
}

#[derive(Default)]
pub struct Limits;

/// One of the settings here: what it is for, values that make sense, and from where to where it can go.
struct Known {
    title: String,
    help: String,
    likely: Vec<(String, String)>,
    from: u64,
    to: u64,
}

/// memory: the swap is compressed memory. None: there is no swap.
fn known(s: &Setting, memory: Option<bool>) -> Option<Known> {
    let numbers = |all: &[u64]| all.iter().map(|n| (n.to_string(), n.to_string())).collect::<Vec<_>>();
    Some(match s.place.to_str()? {
        SWAPPINESS => {
            let mut help = tr!(
                "How early the kernel moves memory that nothing uses right now to swap, from 0 to 200. With a low number, games and programs stay in memory for as long as possible."
            );
            help = help
                + " "
                + &match memory {
                    Some(true) => {
                        tr!("The swap of this PC is compressed memory (zram). That is fast, so high numbers are usual for it, such as 100 to 180.")
                    }
                    Some(false) => tr!("The swap of this PC is on a drive. That is slow, so a low number such as 10 can help games."),
                    None => tr!("This PC has no swap, so nothing changes by it."),
                };
            let likely = vec![
                (tr!("{n} (only when memory is nearly full)", n = 1), "1".to_string()),
                (tr!("{n} (late)", n = 10), "10".into()),
                (tr!("{n} (what the kernel itself uses)", n = 60), "60".into()),
                (tr!("{n} (early)", n = 100), "100".into()),
                (tr!("{n} (for compressed memory)", n = 180), "180".into()),
            ];
            Known { title: tr!("How early memory moves to swap (swappiness)"), help, likely, from: 0, to: 200 }
        }
        WATCHES => Known {
            title: tr!("Files that can be watched (max_user_watches)"),
            help: tr!(
                "How many files and folders the programs of one user can watch for changes. Game launchers, mod managers, editors and cloud storage do that. With too few, they miss changes or say “no space left on device”. Each one that is in use takes about 1 KB of memory."
            ),
            likely: numbers(&[65_536, 524_288, 1_048_576]),
            from: 8_192,
            to: 1 << 24,
        },
        INSTANCES => Known {
            title: tr!("Watchers (max_user_instances)"),
            help: tr!(
                "How many watchers the programs of one user can have. Each program that watches files needs at least one, and Windows games in Proton need some, too. With too few, they say “too many open files”."
            ),
            likely: numbers(&[128, 1_024, 8_192]),
            from: 128,
            to: 1 << 20,
        },
        EVENTS => Known {
            title: tr!("Changes that can wait (max_queued_events)"),
            help: tr!(
                "How many changes can wait for one watcher. When many files change at once, such as in the update of a game, the ones above this number are lost, and the program doesn't hear of them."
            ),
            likely: numbers(&[16_384, 65_536, 1_048_576]),
            from: 16_384,
            to: 1 << 24,
        },
        _ => return None,
    })
}

fn all(pc: &Pc) -> Vec<Thing<Limits>> {
    let memory = kernelset::swaps_to_memory(pc);
    let settings = kernelset::some(pc, &[SWAPPINESS, WATCHES, INSTANCES, EVENTS]);
    let thing = |s: Setting| {
        let known = known(&s, memory)?;
        let group = if s.place.to_str() == Some(SWAPPINESS) { tr!("Memory") } else { tr!("Watching files (inotify)") };
        let mut can = vec![Act::Change];
        can.extend(s.ours.is_some().then_some(Act::Back));
        let more = format!("{}\n{}", known.help, about(&s));
        Some(Thing::new(s.name(), [known.title, s.now.clone(), by_whom(&s)]).group(group).more(more).can((s, memory), can))
    };
    settings.into_iter().filter_map(thing).collect()
}

impl Tool for Limits {
    type Act = Act;
    type Item = (Setting, Option<bool>);
    type Seen = ();

    fn page(pages: &mut Pages) -> &mut Tuning {
        &mut pages.tuning
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Memory & limits"),
            columns: vec![(tr!("Setting"), Wide::Rest(330.0)), (tr!("Value now"), Wide::Rest(110.0)), (tr!("Set by"), Wide::Rest(190.0))],
            lead: tr!("Settings of the kernel that games and their launchers can profit from. They count for the whole PC."),
            find: String::new(),
            buttons: vec![
                Button::line(Act::Change, tr!("Change…")),
                Button::line(Act::Back, tr!("Put back…")),
                Button::always(Act::All, tr!("Kernel settings")),
            ],
        }
    }

    fn read(&self) -> Read<Limits> {
        Box::new(|work, _| Ok(Found { things: all(&work.pc), ..Found::default() }))
    }

    fn press(&mut self, act: Act, item: Option<&(Setting, Option<bool>)>, _: &List<Limits>, bridge: &mut Bridge) -> Next {
        match (act, item) {
            (Act::Change, Some((s, memory))) => match known(s, *memory) {
                Some(known) => Next::Fill(form(s, known.likely)),
                None => Next::Nothing,
            },
            (Act::Back, Some((s, _))) => kernelset::back(s).map_or(Next::Nothing, Next::from),
            (Act::All, _) => {
                bridge.later(|app| app.go_to("KERNEL SETTINGS"));
                Next::Nothing
            }
            _ => Next::Nothing,
        }
    }

    fn filled(&mut self, _: Act, item: Option<&(Setting, Option<bool>)>, form: &Form) -> Next {
        let Some((s, known)) = item.and_then(|(s, memory)| Some((s, known(s, *memory)?))) else { return Next::Nothing };
        let (value, kept) = wanted(form);
        if !value.parse::<u64>().is_ok_and(|n| (known.from..=known.to).contains(&n)) {
            return Next::Say(tr!("Type a number from {from} to {to}.", from = known.from.to_string(), to = known.to.to_string()));
        }
        kernelset::set(s, &value, kept).into()
    }

    fn after(app: &mut crate::app::App) {
        app.pages.kernel.forget();
    }
}
