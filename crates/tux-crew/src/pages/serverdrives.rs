// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Drives of a server over the network with iSCSI, a view of the page Drives.

use crew::iscsi::LOOK;
use crew::serverdrives::{self, Known};
use crew::system::Pm;
use crew::tr;

use super::Pages;
use crate::app::App;
use crate::bridge::Bridge;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Missing, Next, Read, Shade, Thing, Tool, Wide, install_hint};

pub type ServerDrives = ListPage<Iscsi>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Find,
    Connect,
    Disconnect,
    AtStart,
    NotAtStart,
    Forget,
}

#[derive(Default)]
pub struct Iscsi {
    /// Something was done here, so what only the administrator sees is worth a look.
    worked: bool,
}

fn line(one: &Known) -> Thing<Iscsi> {
    let connected = one.disks.is_some();
    let state = match &one.disks {
        None => tr!("Not connected"),
        Some(disks) if disks.is_empty() => tr!("Connected, but without a drive"),
        Some(disks) => tr!("Connected: {drives}", drives = disks.join(", ")),
    };
    let start = match one.start {
        Some(true) => tr!("Yes"),
        Some(false) => tr!("No"),
        None => String::new(),
    };
    let mut can = vec![if connected { Act::Disconnect } else { Act::Connect }];
    match one.start {
        Some(true) => can.push(Act::NotAtStart),
        _ => can.push(Act::AtStart),
    }
    if !connected {
        can.push(Act::Forget);
    }
    Thing::new(format!("{} {}", one.target.name, one.target.portal), [one.target.name.clone(), one.target.portal.clone(), state, start])
        .shade(if connected { Shade::Plain } else { Shade::Dim })
        .can(one.clone(), can)
}

impl Tool for Iscsi {
    type Act = Act;
    type Item = Known;
    type Seen = ();

    fn page(pages: &mut Pages) -> &mut ServerDrives {
        &mut pages.serverdrives
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("Drives of a server"),
            columns: vec![
                (tr!("Name"), Wide::Rest(300.0)),
                (tr!("Server"), Wide::Rest(160.0)),
                (tr!("How it is"), Wide::Rest(180.0)),
                (tr!("At each start"), Wide::Fixed(110.0)),
            ],
            lead: tr!(
                "Drives that a server or a NAS lends to this PC over the network, with iSCSI. For the PC, they are like drives that are built in."
            ),
            find: String::new(),
            buttons: vec![
                Button::always(Act::Find, tr!("Look on a server…")),
                Button::line(Act::Connect, tr!("Connect…")),
                Button::line(Act::Disconnect, tr!("Disconnect…")),
                Button::line(Act::AtStart, tr!("Connect at each start…")),
                Button::line(Act::NotAtStart, tr!("Not at the start any more…")),
                Button::line(Act::Forget, tr!("Forget it…")),
            ],
        }
    }

    fn unlock(&self) -> Option<String> {
        Some(LOOK.into())
    }

    fn wants_rest(&self) -> bool {
        self.worked
    }

    fn read(&self) -> Read<Iscsi> {
        Box::new(|work, secret| {
            let pc = &work.pc;
            if !pc.have("iscsiadm") {
                let how = install_hint(work.system.pm, &[(Pm::Dnf, "iscsi-initiator-utils"), (Pm::None, "open-iscsi")]);
                let missing = Some(Missing { what: tr!("iSCSI needs the program iscsiadm, and it isn't installed."), how });
                return Ok(Found { missing, ..Found::default() });
            }
            let (name, all) = serverdrives::all(pc, secret.unwrap_or_default());
            let note = match () {
                () if !name.is_empty() => tr!("The servers know this PC as {name}. Some only lend drives to PCs whose name they have.", name),
                () if all.is_empty() && secret.is_none() => {
                    tr!("Nothing is connected. What this PC knows already can only be seen with your password.")
                }
                () => String::new(),
            };
            Ok(Found { things: all.iter().map(line).collect(), note, whole: secret.is_some(), ..Found::default() })
        })
    }

    fn press(&mut self, act: Act, item: Option<&Known>, _: &List<Iscsi>, _: &mut Bridge) -> Next {
        self.worked = true;
        match (act, item) {
            (Act::Find, _) => {
                let field = Field::text("address", tr!("Address of the server")).hint(tr!("such as 192.168.1.5"));
                Next::Fill(Form::new(tr!("Look for drives on a server"), tr!("Look…"), vec![field]))
            }
            (Act::Connect, Some(Known { target, start, .. })) => {
                let fields = vec![
                    Field::text("name", tr!("Name")).hint(tr!("if the server asks for one, and it isn't stored yet")),
                    Field::secret("password", tr!("Password")),
                    Field::tick("start", tr!("Connect at each start of the PC")).value(if *start == Some(true) { "yes" } else { "" }),
                ];
                Next::Fill(Form::new(tr!("Connect {name}", name = target.name), tr!("Go on…"), fields))
            }
            (Act::Disconnect, Some(Known { target, .. })) => serverdrives::disconnect(target).into(),
            (Act::AtStart | Act::NotAtStart, Some(Known { target, .. })) => serverdrives::at_start(target, act == Act::AtStart).into(),
            (Act::Forget, Some(Known { target, .. })) => serverdrives::forget(target).into(),
            _ => Next::Nothing,
        }
    }

    fn filled(&mut self, act: Act, item: Option<&Known>, form: &Form) -> Next {
        let made = match (act, item) {
            (Act::Find, _) => serverdrives::find(form.value("address")),
            (_, Some(Known { target, .. })) => serverdrives::connect(target, form.ticked("start"), form.value("name"), &form.secret("password")),
            _ => return Next::Nothing,
        };
        made.map_or_else(Next::Say, Next::from)
    }

    fn after(app: &mut App) {
        super::drives::forget_others(app, "SERVER DRIVES");
    }
}
