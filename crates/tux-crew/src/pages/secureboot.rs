// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Secure Boot, a view of the page Fix something: who signed the drivers that don't come with the kernel, and how this PC gets to trust them.

use crew::signing::{self, Driver, Look, State, about, shown, steps};
use crew::system::Pm;
use crew::text::capital;
use crew::tr;

use super::Pages;
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Missing, Next, Read, Shade, Thing, Tool, Wide, install_hint};

pub type SecureBoot = ListPage<Signatures>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Sign,
    Register,
    Forget,
}

#[derive(Default)]
pub struct Signatures {
    look: Look,
}

fn word(state: State) -> String {
    match state {
        State::Trusted => tr!("Trusted"),
        State::Waiting => tr!("Waits for the next start"),
        State::Maybe => tr!("Maybe waits for the next start"),
        State::Unknown => tr!("Key not registered"),
        State::Unsigned => tr!("Not signed"),
        State::Unsure => tr!("Couldn't be checked"),
    }
}

fn line(look: &Look, driver: &Driver) -> Thing<Signatures> {
    let shade = match driver.state {
        State::Unknown | State::Unsigned if look.on == Some(true) && look.strict => Shade::Warn,
        _ => Shade::Plain,
    };
    let can = if [State::Unknown, State::Maybe].contains(&driver.state) && look.shim { vec![Act::Register] } else { vec![] };
    Thing::new(format!("{} {}", driver.name, driver.kernel), [driver.name.clone(), driver.kernel.clone(), word(driver.state)])
        .shade(shade)
        .more(format!("{}: {}", capital(&shown(driver)), about(driver)))
        .can(driver.clone(), can)
}

impl Tool for Signatures {
    type Act = Act;
    type Item = Driver;
    type Seen = Look;

    fn page(pages: &mut Pages) -> &mut SecureBoot {
        &mut pages.secureboot
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Drivers with a signature of their own"),
            columns: vec![(tr!("Driver"), Wide::Rest(120.0)), (tr!("Kernel"), Wide::Rest(190.0)), (tr!("Signature"), Wide::Rest(190.0))],
            lead: tr!(
                "With Secure Boot, the kernels of most distributions only load drivers that are signed with a key that the PC trusts. A driver that is built on your PC, such as NVIDIA's, needs a key of your own. Without it, the screen can stay black or have a low resolution after an update."
            ),
            find: String::new(),
            buttons: vec![
                Button::sometimes(Act::Sign, tr!("Sign the NVIDIA driver…")),
                Button::line(Act::Register, tr!("Register its key…")),
                Button::sometimes(Act::Forget, tr!("Take back the request…")),
            ],
        }
    }

    fn read(&self) -> Read<Signatures> {
        Box::new(|work, _| {
            let look = signing::look(&work.pc, &work.system);
            let mut can = vec![];
            can.extend(look.wants_a_signature().then_some(Act::Sign));
            can.extend(look.waits().then_some(Act::Forget));
            let mut note = vec![look.result().0];
            if !look.waits() {
                if look.wants_a_key().is_some() && !look.shim {
                    note.push(tr!("This PC doesn't start with shim, so it has no list for such keys. The key has to go into the firmware then, with the tool that you set Secure Boot up with."));
                }
            } else {
                note.extend(steps());
            }
            let missing = (!look.tool && look.shim).then(|| Missing {
                what: tr!("This page needs mokutil, which isn't installed."),
                how: install_hint(work.system.pm, &[(Pm::None, "mokutil")]),
            });
            Ok(Found {
                things: look.drivers.iter().map(|one| line(&look, one)).collect(),
                note: note.join("\n"),
                can,
                missing,
                whole: true,
                seen: look,
            })
        })
    }

    fn took(&mut self, look: Look) {
        self.look = look;
    }

    fn press(&mut self, act: Act, item: Option<&Driver>, _: &List<Signatures>, _: &mut Bridge) -> Next {
        match (act, item) {
            (Act::Sign, _) => signing::sign().into(),
            (Act::Forget, _) => signing::forget(&self.look).into(),
            (Act::Register, Some(_)) => {
                let fields = vec![Field::secret("password", tr!("Password for one time")), Field::secret("again", tr!("The same once more"))];
                let note = tr!(
                    "You type this password once, on a blue screen at the next start. After that, nobody needs it any more. Take 8 to 16 small letters and digits. That screen uses an American keyboard: on others, letters such as y, z, q, w, a and m can have another place."
                );
                Next::Fill(Form::new(tr!("Register the key of the driver"), tr!("Go on…"), fields).note(note))
            }
            _ => Next::Nothing,
        }
    }

    fn filled(&mut self, _: Act, item: Option<&Driver>, form: &Form) -> Next {
        let Some(driver) = item else { return Next::Nothing };
        match signing::register(&self.look, driver, &form.secret("password"), &form.secret("again")) {
            Ok(fix) => fix.into(),
            Err(why) => Next::Say(why),
        }
    }
}
