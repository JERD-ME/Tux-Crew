// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view Kernel settings of the page System info: all settings of the running kernel (sysctl) that can be changed, for now or for each start.

use crew::kernelset::{self, Group, Setting};
use crew::{sysctl, tr};

use super::Pages;
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Next, Read, Thing, Tool, Wide};

pub type Kernel = ListPage<Settings>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Change,
    Back,
}

#[derive(Default)]
pub struct Settings;

/// Stands for a value that isn't in the list.
const OTHER: &str = "other";

/// Who sets it, in a few words.
pub fn by_whom(s: &Setting) -> String {
    match (&s.ours, &s.file) {
        (Some(_), _) if s.kept => tr!("Changed here"),
        (Some(_), _) => tr!("Changed here, until the next start"),
        (None, Some((_, file))) => file.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        _ => String::new(),
    }
}

/// What stands below the list: its name, where its value comes from, and what it was.
pub fn about(s: &Setting) -> String {
    let mut lines = vec![s.name()];
    if !s.there {
        lines.push(tr!("This kernel doesn't have this setting."));
    }
    if let Some(ours) = &s.ours {
        lines.push(tr!("It was {value} before it was changed here.", value = s.worded(&ours.before)));
    }
    if let Some((value, file)) = &s.file {
        let file = file.display().to_string();
        lines.push(if *value == s.now {
            tr!("{file} sets it at each start.", file)
        } else {
            tr!("{file} sets it to {value} at each start.", file, value = s.worded(value))
        });
    }
    lines.join("\n")
}

/// The fields for a new value. likely: values that make sense, each with words for it.
pub fn form(s: &Setting, likely: Vec<(String, String)>) -> Form {
    let mut fields = vec![];
    if likely.is_empty() {
        fields.push(Field::text("own", tr!("New value")).value(&s.now));
    } else {
        let known = likely.iter().any(|(_, value)| *value == s.now);
        let mut names = likely;
        names.push((tr!("Another value"), OTHER.into()));
        fields.push(Field::choice("value", tr!("New value"), names).value(if known { &s.now } else { OTHER }));
        fields.push(Field::text("own", tr!("Which one")).value(&s.now).only_if("value", OTHER));
    }
    let mut when = vec![(tr!("Now and at each start"), "kept".to_string()), (tr!("Only until the next start"), "now".to_string())];
    when.retain(|(_, how)| how == "now" || !sysctl::is_for_now_only(&s.place));
    fields.push(Field::choice("when", tr!("How long"), when));
    Form::new(tr!("Change {name}", name = s.name()), tr!("Go on…"), fields)
}

/// The value that was chosen or typed, and whether it is for each start.
pub fn wanted(form: &Form) -> (String, bool) {
    let value = match form.value("value") {
        "" | OTHER => form.value("own").split_whitespace().collect::<Vec<_>>().join(" "),
        value => value.into(),
    };
    (value, form.value("when") == "kept")
}

impl Tool for Settings {
    type Act = Act;
    type Item = Setting;
    type Seen = ();

    fn page(pages: &mut Pages) -> &mut Kernel {
        &mut pages.kernel
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Kernel settings"),
            columns: vec![(tr!("Setting"), Wide::Rest(330.0)), (tr!("Value now"), Wide::Rest(190.0)), (tr!("Set by"), Wide::Rest(170.0))],
            lead: tr!(
                "What the kernel does with memory, files, the network and protection (sysctl). Only change what you know, or what a guide that you trust asks for."
            ),
            find: tr!("Find a setting"),
            buttons: vec![Button::line(Act::Change, tr!("Change…")), Button::line(Act::Back, tr!("Put back…"))],
        }
    }

    fn read(&self) -> Read<Settings> {
        Box::new(|work, _| {
            let thing = |s: Setting| {
                let group = match s.group {
                    Group::Mine => tr!("Changed here"),
                    Group::Speed => tr!("Speed and limits"),
                    Group::Protection => tr!("Protection"),
                    Group::Rest => tr!("All others"),
                };
                let mut can = if s.there { vec![Act::Change] } else { vec![] };
                can.extend(s.ours.is_some().then_some(Act::Back));
                Thing::new(s.name(), [s.title(), if s.there { s.worded(&s.now) } else { tr!("not there") }, by_whom(&s)])
                    .group(group)
                    .more(about(&s))
                    .can(s, can)
            };
            let things: Vec<_> = kernelset::read(&work.pc).into_iter().map(thing).collect();
            Ok(Found { things, ..Found::default() })
        })
    }

    fn press(&mut self, act: Act, item: Option<&Setting>, _: &List<Settings>, _: &mut Bridge) -> Next {
        match (act, item) {
            (Act::Change, Some(s)) => {
                let likely = s
                    .means
                    .iter()
                    .filter(|(value, _)| kernelset::refused(s, value).is_none())
                    .map(|(value, _)| (s.worded(value), value.clone()))
                    .collect();
                let form = form(s, likely);
                Next::Fill(if s.about.is_empty() { form } else { form.note(&s.about) })
            }
            (Act::Back, Some(s)) => kernelset::back(s).map_or(Next::Nothing, Next::from),
            _ => Next::Nothing,
        }
    }

    fn filled(&mut self, _: Act, item: Option<&Setting>, form: &Form) -> Next {
        let Some(s) = item else { return Next::Nothing };
        let (value, kept) = wanted(form);
        if let Some(why) = kernelset::refused(s, &value) {
            return Next::Say(why);
        }
        kernelset::set(s, &value, kept).into()
    }

    fn after(app: &mut crate::app::App) {
        app.pages.tuning.forget();
    }
}
