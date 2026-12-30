// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Browser extensions, a view of the page Security: what each may do and where it came from. It only shows them. Only the browser itself can take
//! one away without breaking something.

use crew::extensions::{self, Extension, From};
use crew::text::capital;
use crew::{tr, trn};

use super::Pages;
use crate::bridge::Bridge;
use crate::tools::{Face, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide};

pub type Extensions = ListPage<Addons>;

#[derive(Default)]
pub struct Addons;

fn line(one: &Extension) -> Thing<Addons> {
    let sees = match one.sites.len() {
        _ if one.everywhere => tr!("everything on every website"),
        0 => tr!("no website"),
        n => trn!("{n} website", "{n} websites", n),
    };
    let on = if one.on { tr!("on") } else { tr!("off") };
    let mut about = vec![];
    if !one.on {
        about.push(tr!("It is turned off, so it can't do anything right now. Turned on, this holds:"));
    }
    about.extend(one.may_words());
    match one.from {
        From::Store => {}
        From::Elsewhere => about.push(tr!("It didn't come from the official store, so nobody has checked it. Keep it only if you know where it is from.")),
        From::Folder => about.push(tr!("It is loaded from a folder, as developers do. If you didn't do that yourself, remove it.")),
        From::Program => about.push(tr!(
            "You didn't add it in the browser: an administrator, a package or another program did. Password managers and desktops do that, but unwanted programs, too."
        )),
    }
    if one.unsigned {
        about.push(tr!("Mozilla hasn't signed it."));
    }
    about.push(tr!("Version {version}, called {id}", version = one.version, id = one.id));
    let group =
        if one.profile.is_empty() { one.browser.clone() } else { tr!("{browser}, profile {profile}", browser = one.browser, profile = one.profile) };
    Thing::new(format!("{group} {}", one.id), [one.name.clone(), capital(&on), capital(&sees), capital(&one.from_words())])
        .group(group)
        .shade(match one.stands_out() {
            true => Shade::Warn,
            false if !one.on => Shade::Dim,
            false => Shade::Plain,
        })
        .more(about.join("\n"))
}

impl Tool for Addons {
    type Act = ();
    type Item = ();
    type Seen = ();

    fn page(pages: &mut Pages) -> &mut Extensions {
        &mut pages.extensions
    }

    fn face(&self) -> Face<()> {
        Face {
            name: tr!("Browser extensions"),
            columns: vec![
                (tr!("Extension"), Wide::Rest(150.0)),
                (tr!("State"), Wide::Fixed(50.0)),
                (tr!("Can read and change"), Wide::Rest(190.0)),
                (tr!("From"), Wide::Rest(180.0)),
            ],
            lead: tr!(
                "An extension with access to every website sees all that you see and type there, so fewer are better. To remove one, open the extensions of that browser."
            ),
            find: tr!("Find an extension"),
            buttons: vec![],
        }
    }

    fn read(&self) -> Read<Addons> {
        Box::new(|work, _| {
            let all = extensions::all(&work.pc);
            let everywhere = all.extensions.iter().filter(|e| e.on && e.everywhere).count();
            let given = |e: &&Extension| e.from == From::Program && !e.unsigned;
            let odd = all.extensions.iter().filter(|e| e.stands_out() && !given(e)).count();
            let given = all.extensions.iter().filter(|e| e.on).filter(given).count();
            let mut note = vec![];
            let unread = all.unread.iter().cloned().collect::<Vec<_>>().join(", ");
            if !unread.is_empty() {
                note.push(tr!("The list of {browsers} couldn't be read, so there can be more than is shown here.", browsers = unread));
            }
            match () {
                () if all.browsers == 0 => {
                    note.push(tr!("No browser was found that is built on Chrome or Firefox. Only their extensions can be read."))
                }
                () if all.extensions.is_empty() && !unread.is_empty() => {}
                () if all.extensions.is_empty() => note.push(tr!("Your browsers have no extensions.")),
                () => {
                    note.push(match everywhere {
                        0 => tr!("None that is on can read every website."),
                        n => trn!("{n} that is on can read every website.", "{n} that are on can read every website.", n),
                    });
                    if odd > 0 {
                        note.push(trn!(
                            "{n} didn't come from the official store of its browser.",
                            "{n} didn't come from the official store of their browser.",
                            odd
                        ));
                    }
                    if given > 0 {
                        note.push(trn!(
                            "{n} was put there by a program or an administrator.",
                            "{n} were put there by a program or an administrator.",
                            given
                        ));
                    }
                }
            }
            Ok(Found { things: all.extensions.iter().map(line).collect(), note: note.join(" "), ..Found::default() })
        })
    }

    fn press(&mut self, _: (), _: Option<&()>, _: &List<Addons>, _: &mut Bridge) -> Next {
        Next::Nothing
    }
}
