// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page Accounts: who can get into this PC, and what they may do.
//!
//! A password never leaves its field as it is: the admin helper only gets the form in which the system keeps it, and that stands in no output,
//! no log and no history.

use std::collections::BTreeSet;

use crew::accounts::{self, Change, Group, Key, Look, Password, Person, Rule, SignIn};
use crew::secret::Secret;
use crew::step::Fix;
use crew::text::{capital, date};
use crew::{tr, trn};

use super::Pages;
use crate::bridge::Bridge;
use crate::output::Part;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Next, Read, Shade, Thing, Tool, Wide, by_admin};

/// Failed sign-ins from one place that somebody should look at.
const MANY: usize = 20;
/// Lines of a group that can get long.
const SHOWN: usize = 200;

pub type Accounts = ListPage<Who>;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Password,
    Admin,
    NoAdmin,
    Join,
    Leave,
    Lock,
    Unlock,
    Delete,
    DeleteGroup,
    Add,
    AddGroup,
}

#[derive(Clone)]
pub enum Item {
    Person(Person),
    Group(String),
}

#[derive(Default)]
pub struct Who {
    seen: Look,
}

fn when(at: i64) -> String {
    if at > 0 { date(at as f64, "%Y-%m-%d %H:%M") } else { String::new() }
}

fn list(names: &BTreeSet<String>) -> String {
    names.iter().map(String::as_str).collect::<Vec<_>>().join(", ")
}

/// The admin helper takes only names that this system could have made itself, and not one with a blank from a network.
fn can_be_told(name: &str) -> bool {
    Change::Delete(name).action().is_some()
}

/// The groups of somebody, without the own one.
fn groups_of(p: &Person) -> Vec<String> {
    p.groups.iter().filter(|g| **g != p.name && can_be_told(g)).cloned().collect()
}

/// Those that somebody can be taken out of, so not the main one. The helper refuses it for the admin rights of the one who is using the app.
fn can_leave(p: &Person, me: u32, admins: Option<&str>) -> Vec<String> {
    groups_of(p).into_iter().filter(|g| *g != p.main && (p.uid != me || Some(g.as_str()) != admins)).collect()
}

// ---------- the list ----------

type Row = Thing<Who>;

fn person(p: &Person, look: &Look, me: u32) -> Row {
    let state = look.states.get(&p.name);
    let admin = p.uid == 0 || look.admins.as_ref().is_some_and(|group| p.groups.contains(group));
    // a rule of its own can say so as well, and then there is no group to leave
    let all_rights = admin || accounts::may_do_everything(p, look.rules.as_deref().unwrap_or_default());
    let mut facts = vec![match &look.rules {
        _ if all_rights => tr!("Administrator"),
        Some(_) => tr!("Normal account"),
        None => tr!("Account"), // a rule that isn't known yet could say more
    }];
    facts.extend((p.uid == me).then(|| tr!("you")));
    facts.extend(match state {
        Some(Password::Missing) => Some(tr!("signs in without a password")),
        Some(Password::Locked) => Some(tr!("locked")),
        Some(Password::Closed | Password::Bare) => Some(tr!("no sign-in with a password")),
        Some(Password::Set) | None => None,
    });
    let mut can = vec![];
    if p.uid != 0 && can_be_told(&p.name) {
        can.extend([Act::Password, Act::Join]);
        can.extend((!can_leave(p, me, look.admins.as_deref()).is_empty()).then_some(Act::Leave));
        can.extend((!all_rights && look.admins.is_some()).then_some(Act::Admin));
        if p.uid != me {
            can.extend((state != Some(&Password::Locked)).then_some(Act::Lock));
            can.extend(matches!(state, Some(Password::Locked | Password::Closed)).then_some(Act::Unlock));
            can.push(Act::Delete);
            // nobody can be taken out of the main group
            can.extend((admin && look.admins.as_ref() != Some(&p.main)).then_some(Act::NoAdmin));
        }
    }
    let bad = state == Some(&Password::Missing) || (p.uid == 0 && p.name != "root");
    let mut more = vec![tr!("Groups: {names}", names = list(&p.groups)), tr!("Home folder: {path}", path = p.home)];
    if matches!(state, Some(Password::Closed | Password::Bare)) && p.uid != 0 {
        more.push(tr!("It has no password, or that is switched off. An SSH key can still open it. Lock the account to stop that as well."));
    }
    Thing::new(format!("person {}", p.name), [p.name.clone(), facts.join(", "), p.full.clone()])
        .group(tr!("People"))
        .shade(if bad { Shade::Fail } else { Shade::Plain })
        .more(more.join("\n"))
        .can(Item::Person(p.clone()), can)
}

fn group(g: &Group, look: &Look) -> Row {
    let what = if look.is_powerful(&g.name) { tr!("Its members can take over the PC") } else { tr!("Group") };
    let members = if g.members.is_empty() { tr!("nobody") } else { list(&g.members) };
    let can = (g.own && can_be_told(&g.name)).then_some(Act::DeleteGroup);
    Thing::new(format!("group {}", g.name), [g.name.clone(), what, members])
        .group(tr!("Groups"))
        .can(Item::Group(g.name.clone()), can.into_iter().collect::<Vec<_>>())
}

fn rule(n: usize, r: &Rule) -> Row {
    let who = r.who.strip_prefix('%').map_or_else(|| r.who.clone(), |name| tr!("Group {name}", name));
    let free = if r.free { tr!("Without a password") } else { tr!("With a password") };
    let mut more = format!("{}:\n{}", r.file, r.line);
    if r.free {
        more += &format!("\n{}", tr!("Any program that this account runs can use this without anybody noticing."));
    }
    Thing::new(format!("rule {n}"), [who, free, r.what.clone()])
        .group(tr!("Who may do things as the administrator"))
        .shade(if r.free { Shade::Warn } else { Shade::Plain })
        .more(more)
}

fn key(n: usize, k: &Key) -> Row {
    let kind = if k.weak { format!("{}, {}", k.kind, tr!("too weak today")) } else { k.kind.clone() };
    let limits = if k.limits.is_empty() { String::new() } else { tr!("Limited to: {limits}", limits = k.limits) };
    let more: Vec<&str> = [&k.file, &k.fingerprint, &limits].into_iter().map(String::as_str).filter(|text| !text.is_empty()).collect();
    Thing::new(format!("key {n} {}", k.fingerprint), [k.who.clone(), kind, k.name.clone()])
        .group(tr!("SSH keys that can sign in from elsewhere"))
        .shade(if k.weak { Shade::Warn } else { Shade::Plain })
        .more(more.join("\n"))
}

fn hidden((who, file): &(String, String)) -> Row {
    let (kind, words) = match who.is_empty() {
        true => (capital(&tr!("not known")), tr!("The accounts couldn't be listed, so their keys are missing here.")),
        false => (capital(&tr!("a link")), tr!("What is in it isn't shown, but it can let people in. Look at the file yourself.")),
    };
    Thing::new(format!("hidden {who} {file}"), [who.clone(), kind, words])
        .group(tr!("SSH keys that can sign in from elsewhere"))
        .shade(Shade::Warn)
        .more(file.clone())
}

fn failed(p: &accounts::Place) -> Row {
    let tries = trn!("{n:,} try", "{n:,} tries", p.count);
    let last = tr!("the last one {when}", when = when(p.last));
    Thing::new(format!("bad {}", p.place), [p.place.clone(), format!("{tries}, {last}"), list(&p.names)])
        .group(tr!("Failed sign-ins of the last 30 days"))
        .shade(if p.count >= MANY { Shade::Warn } else { Shade::Plain })
        .more(tr!("Names that were tried: {names}", names = list(&p.names)))
}

fn signed(n: usize, s: &SignIn) -> Row {
    Thing::new(format!("in {} {n}", s.at), [s.who.clone(), when(s.at), s.place.clone()]).group(tr!("Sign-ins of the last 30 days"))
}

fn found(look: Look, me: u32, asked: bool) -> Found<Who> {
    let mut things: Vec<Row> = look.people.iter().map(|p| person(p, &look, me)).collect();
    things.extend(look.groups.iter().map(|g| group(g, &look)));
    things.extend(look.rules.iter().flatten().enumerate().map(|(n, r)| rule(n, r)));
    things.extend(look.keys.iter().enumerate().map(|(n, k)| key(n, k)));
    things.extend(look.hidden.iter().map(hidden));
    let mut places = accounts::by_place(look.bad.as_deref().unwrap_or_default());
    places.sort_by_key(|p| p.count < MANY); // so that these are among those that are shown
    things.extend(places.iter().take(SHOWN).map(failed));
    things.extend(look.good.iter().take(SHOWN).enumerate().map(|(n, s)| signed(n, s)));
    let roots: Vec<&str> = look.people.iter().filter(|p| p.uid == 0).map(|p| p.name.as_str()).collect();
    let mut notes = vec![];
    if roots.len() > 1 {
        notes.push(tr!("More than one account has the rights of root: {names}.", names = roots.join(", ")));
    }
    if look.silent {
        notes.push(tr!("The system log didn't answer, so the sign-ins aren't known."));
    }
    if let Some(at) = look.since {
        notes.push(tr!("The log has so many sign-ins that only those since {when} are shown.", when = when(at)));
    }
    if let Some(n) = places.len().checked_sub(SHOWN).filter(|n| *n > 0) {
        notes.push(trn!("{n} more place with failed sign-ins isn't shown.", "{n} more places with failed sign-ins aren't shown.", n));
    }
    if let Some(n) = look.good.len().checked_sub(SHOWN).filter(|n| *n > 0) {
        notes.push(trn!("{n} more sign-in isn't shown.", "{n} more sign-ins aren't shown.", n));
    }
    if !asked {
        // some accounts can't read the system's log, and then those that worked are missing, too
        notes.push(if look.bad.is_some() {
            tr!("The rules for administrators and the keys of other accounts need your password.")
        } else if look.good.is_empty() {
            tr!("The rules for administrators, the keys of other accounts and the sign-ins need your password.")
        } else {
            tr!("The rules for administrators, the keys of other accounts and failed sign-ins need your password.")
        });
    }
    Found { things, note: notes.join(" "), seen: look, ..Found::default() }
}

// ---------- the buttons ----------

fn step(change: Change, title: String, note: impl Into<Part>) -> Next {
    change.action().map_or(Next::Nothing, |action| by_admin(action, title, note).into())
}

fn next_sign_in() -> String {
    tr!("It counts after the next sign-in.")
}

fn twice() -> [Field; 2] {
    [Field::secret("password", tr!("Password")), Field::secret("again", tr!("The same again"))]
}

fn name_field() -> Field {
    Field::text("name", tr!("Name")).hint(tr!("small letters"))
}

impl Who {
    /// What is wrong with a new name.
    fn bad_name(&self, name: &str) -> Option<String> {
        let people = self.seen.people.iter().map(|p| p.name.as_str());
        accounts::bad_name(name, &people.chain(self.seen.groups.iter().map(|g| g.name.as_str())).collect::<Vec<_>>())
    }

    fn choose_group(&self, p: &Person, join: bool, me: u32) -> Next {
        let all: Vec<String> = if join {
            self.seen.groups.iter().filter(|g| can_be_told(&g.name) && !groups_of(p).contains(&g.name)).map(|g| g.name.clone()).collect()
        } else {
            can_leave(p, me, self.seen.admins.as_deref())
        };
        if all.is_empty() {
            return Next::Say(tr!("There is no other group. Make a new one first."));
        }
        let name = &p.name;
        let title = if join { tr!("Put {name} into a group", name) } else { tr!("Take {name} out of a group", name) };
        let names = all.into_iter().map(|g| (g.clone(), g)).collect();
        Next::Fill(Form::new(title, tr!("Go on"), vec![Field::choice("group", tr!("Group"), names)]))
    }

    fn add(&self, form: &Form) -> Next {
        let name = form.value("name").trim().to_string();
        let full = form.value("full").split_whitespace().collect::<Vec<_>>().join(" ");
        if let Some(why) = self.bad_name(&name).or_else(|| accounts::bad_full_name(&full)) {
            return Next::Say(why);
        }
        let admins = self.seen.admins.clone().filter(|_| form.ticked("admin"));
        if form.ticked("admin") && admins.is_none() {
            return Next::Say(tr!("This system has no group for administrators."));
        }
        let unsure = self.unsure();
        with_password(form, move |password| {
            let action = Change::Add { name: &name, password, group: admins.as_deref(), full: &full }.action()?;
            let note = match admins {
                Some(_) => Part::Warn(tr!("It may change everything on this PC.") + &unsure),
                None => tr!("It gets a home folder of its own and can't change the system.").into(),
            };
            Some(by_admin(action, tr!("Create the account {name}", name), note))
        })
    }
}

/// `make` gets the password in the form that the system keeps. Making that takes a moment on purpose, so it is done in the background.
fn with_password(form: &Form, make: impl FnOnce(&Secret) -> Option<Fix> + Send + 'static) -> Next {
    let (new, again) = (form.secret("password"), form.secret("again"));
    Next::Later(Box::new(move |_| make(&accounts::password(&new, &again)?).ok_or_else(|| tr!("That didn't work."))))
}

impl Tool for Who {
    type Act = Act;
    type Item = Item;
    type Seen = Look;

    fn page(pages: &mut Pages) -> &mut Accounts {
        &mut pages.accounts
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: tr!("People and groups on this PC"),
            columns: vec![(tr!("Name"), Wide::Rest(190.0)), (tr!("What"), Wide::Rest(290.0)), (tr!("More"), Wide::Rest(200.0))],
            lead: tr!("Who can get into this PC, and what they may do. The system's own rules for administrators are only shown."),
            find: String::new(),
            buttons: vec![
                Button::line(Act::Password, tr!("Change password…")),
                Button::line(Act::Admin, tr!("Make administrator…")),
                Button::line(Act::NoAdmin, tr!("Take admin rights away…")),
                Button::line(Act::Join, tr!("Put into a group…")),
                Button::line(Act::Leave, tr!("Take out of a group…")),
                Button::line(Act::Lock, tr!("Lock account…")),
                Button::line(Act::Unlock, tr!("Unlock account…")),
                Button::line(Act::Delete, tr!("Delete account…")),
                Button::line(Act::DeleteGroup, tr!("Delete group…")),
                Button::always(Act::Add, tr!("New account…")),
                Button::always(Act::AddGroup, tr!("New group…")),
            ],
        }
    }

    fn unlock(&self) -> Option<String> {
        Some(accounts::ACTION.into())
    }

    fn read(&self) -> Read<Who> {
        Box::new(|work, secret| Ok(found(accounts::read(&work.pc, secret), work.pc.uid, secret.is_some())))
    }

    fn took(&mut self, seen: Look) {
        self.seen = seen;
    }

    fn press(&mut self, act: Act, item: Option<&Item>, _: &List<Who>, bridge: &mut Bridge) -> Next {
        match (act, item) {
            (Act::Add, _) => {
                let [password, again] = twice();
                let fields =
                    vec![name_field(), Field::text("full", tr!("Full name")), password, again, Field::tick("admin", tr!("May administer this PC"))];
                Next::Fill(Form::new(tr!("New account"), tr!("Create"), fields))
            }
            (Act::AddGroup, _) => Next::Fill(Form::new(tr!("New group"), tr!("Create"), vec![name_field()])),
            (Act::DeleteGroup, Some(Item::Group(name))) => {
                let note = tr!("Its files stay, but they belong to no named group any more.");
                step(Change::DeleteGroup(name), tr!("Delete the group {name}", name), note)
            }
            (_, Some(Item::Person(p))) => self.about(act, p, bridge.pc.uid),
            _ => Next::Nothing,
        }
    }

    fn filled(&mut self, act: Act, item: Option<&Item>, form: &Form) -> Next {
        match (act, item) {
            (Act::Add, _) => self.add(form),
            (Act::AddGroup, _) => {
                let name = form.value("name").trim();
                match self.bad_name(name) {
                    Some(why) => Next::Say(why),
                    None => step(Change::AddGroup(name), tr!("Create the group {name}", name), tr!("Files can be shared between its members.")),
                }
            }
            (Act::Password, Some(Item::Person(p))) => {
                let name = p.name.clone();
                with_password(form, move |password| {
                    let action = Change::Password { name: &name, password }.action()?;
                    let note = tr!("Saved passwords in KDE Wallet or the GNOME keyring keep the old one, and ask for it.");
                    Some(by_admin(action, tr!("Change the password of {name}", name), note))
                })
            }
            (Act::Join, Some(Item::Person(p))) => {
                let (name, group) = (&p.name, form.value("group"));
                let note =
                    if self.seen.is_powerful(group) { Part::Warn(tr!("Members of this group can take over the PC.")) } else { next_sign_in().into() };
                step(Change::Join { name, group }, tr!("Put {name} into the group {group}", name, group), note)
            }
            (Act::Leave, Some(Item::Person(p))) => {
                let (name, group) = (&p.name, form.value("group"));
                let note = tr!("It counts after the next sign-in. Some devices or programs need their group.");
                step(Change::Leave { name, group }, tr!("Take {name} out of the group {group}", name, group), note)
            }
            _ => Next::Nothing,
        }
    }
}

impl Who {
    /// On some systems the group alone gives no rights.
    fn unsure(&self) -> String {
        match (&self.seen.rules, &self.seen.admins) {
            (None, Some(group)) => {
                format!(
                    " {}",
                    tr!("The rules for administrators aren't read yet, so it isn't sure that the group {group} gives these rights.", group)
                )
            }
            _ => String::new(),
        }
    }

    /// The buttons for an account.
    fn about(&self, act: Act, p: &Person, me: u32) -> Next {
        let name = &p.name;
        let admins = self.seen.admins.as_deref().unwrap_or_default();
        match act {
            Act::Password => Next::Fill(Form::new(tr!("New password for {name}", name), tr!("Change"), twice().into())),
            Act::Admin => {
                let note = tr!("Administrators can change and read everything on this PC. It counts after the next sign-in.") + &self.unsure();
                step(Change::Join { name, group: admins }, tr!("Make {name} an administrator", name), Part::Warn(note))
            }
            Act::NoAdmin => {
                let mut then = p.clone();
                then.groups.remove(admins);
                let rules = self.seen.rules.as_deref();
                let note = match accounts::gives_everything(&then, rules.unwrap_or_default()) {
                    None if rules.is_none() => Part::Warn(tr!(
                        "The rules for administrators aren't read yet, and one of them can still give this account all rights. This page only takes it out of the group {group}. It counts after the next sign-in.",
                        group = admins
                    )),
                    Some(rule) => Part::Warn(tr!(
                        "A rule in {file} still gives this account all rights. This page only takes it out of the group {group}, and doesn't change such rules.",
                        file = rule.file,
                        group = admins
                    )),
                    None => next_sign_in().into(),
                };
                step(Change::Leave { name, group: admins }, tr!("Take the admin rights of {name} away", name), note)
            }
            Act::Join => self.choose_group(p, true, me),
            Act::Leave => self.choose_group(p, false, me),
            Act::Lock => {
                let note = tr!("Nobody can sign in with it any more. Its files stay, and you can unlock it here.");
                step(Change::Lock(name), tr!("Lock the account {name}", name), note)
            }
            Act::Unlock => step(Change::Unlock(name), tr!("Unlock the account {name}", name), tr!("It can sign in again as before.")),
            Act::Delete => {
                let note = tr!(
                    "The account can't be brought back. Its files stay in {path}. The next new account can get the same number, and these files with it. Move them away first, or delete them, if that isn't what you want.",
                    path = p.home
                );
                step(Change::Delete(name), tr!("Delete the account {name}", name), Part::Warn(note))
            }
            Act::DeleteGroup | Act::Add | Act::AddGroup => Next::Nothing,
        }
    }
}
