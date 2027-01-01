// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The first view of the page Drives: mounting, unlocking and taking away with udisks, the test that is built into a drive, setting one up with a
//! password, and copying one that is failing. LVM is only shown.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use crew::atstart;
use crew::drives::{self, Block, Can, LOOK};
use crew::encrypt::{self, How};
use crew::erase::{self, Around, Target};
use crew::rescue;
use crew::selftest::{self, Tests};
use crew::step::{Fix, Job, Mark};
use crew::system::Pm;
use crew::tr;

use super::Pages;
use crate::app::App;
use crate::bridge::Bridge;
use crate::picker::Wanted;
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
    /// How to get the programs that aren't there, by their names.
    how: HashMap<&'static str, String>,
    /// The file systems that can be made here.
    kinds: Vec<(String, String)>,
    /// What could be erased for a copy of another drive.
    free: Vec<Target>,
    /// To find a copy that was stopped. None without ddrescue.
    around: Option<Around>,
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
    can.extend(b.can_be_set_up());
    Thing::new(&b.path, [drives::name(b), drives::words(b), place]).group(group).more(&b.path).can(b.clone(), can)
}

/// What the views of this page show can change with a step on any of them. own: the one that reads its list again by itself.
pub fn forget_others(app: &mut App, own: &str) {
    let pages = &mut app.pages;
    for part in ["DRIVES", "AT EACH START", "RAID", "SERVER DRIVES", "RECOVER FILES", "VERACRYPT"].into_iter().filter(|part| *part != own) {
        match part {
            "DRIVES" => pages.drives.forget(),
            "RAID" => pages.raids.forget(),
            "AT EACH START" => pages.atstart.forget(),
            "RECOVER FILES" => pages.recover.forget(),
            "VERACRYPT" => pages.vaults.forget(),
            _ => pages.serverdrives.forget(),
        }
    }
}

/// A new password, typed twice.
fn new_password(one: &'static str, two: &'static str) -> [Field; 2] {
    [Field::secret(one, tr!("New password")), Field::secret(two, tr!("New password again"))]
}

fn encrypt_form(name: String, kinds: Vec<(String, String)>) -> Form {
    let [one, two] = new_password("password", "again");
    let fields =
        vec![Field::choice("kind", tr!("File system"), kinds), Field::text("label", tr!("Name of the drive")).hint(tr!("can stay empty")), one, two];
    let note = tr!("This erases everything on it. If you want to keep files that are on it, copy them to another drive first.");
    Form::new(tr!("Encrypt {name}", name), tr!("Go on…"), fields).note(note)
}

fn password_form(name: String) -> Form {
    let how = vec![
        (tr!("Change a password"), "change".to_string()),
        (tr!("Add another password"), "add".to_string()),
        (tr!("Remove a password"), "remove".to_string()),
    ];
    let of_new = |field: Field| field.only_if("how", "change").only_if("how", "add");
    let [one, two] = new_password("new", "again").map(of_new);
    let fields = vec![
        Field::choice("how", tr!("What to do"), how),
        of_new(Field::secret("password", tr!("Password of the drive"))),
        one,
        two,
        Field::secret("goes", tr!("Password that goes")).only_if("how", "remove"),
        Field::secret("stays", tr!("One that stays")).only_if("how", "remove"),
    ];
    Form::new(tr!("Passwords of {name}", name), tr!("Go on…"), fields)
}

/// The file for a copy of this drive was chosen.
fn copy_into(app: &mut App, b: Block, path: PathBuf) {
    let next = Next::Later(Box::new(move |pc| rescue::to_file(pc, &b, &path)));
    app.pages.drives.go(&mut app.bridge, next);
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
            lead: tr!("The drives of this PC and what is on them. What the system itself uses can't be taken away or erased here."),
            find: String::new(),
            buttons: vec![
                Button::line(Can::Mount, tr!("Mount…")),
                Button::line(Can::Unmount, tr!("Unmount…")),
                Button::line(Can::Unlock, tr!("Unlock…")),
                Button::line(Can::Lock, tr!("Lock…")),
                Button::line(Can::TakeAway, tr!("Remove safely…")),
                Button::line(Can::Test, tr!("Test the drive…")).tip(tr!("The test that is built into it. It only reads, and nothing on it changes.")),
                Button::line(Can::StopTest, tr!("Stop the test…")),
                Button::line(Can::AtStart, tr!("Mount at each start…")).tip(tr!("Writes a line into the file fstab, so that it is always there.")),
                Button::line(Can::Encrypt, tr!("Encrypt…")).tip(tr!("Erases the drive, and sets it up so that it only opens with a password.")),
                Button::line(Can::Passwords, tr!("Passwords…")).tip(tr!("Change, add or remove a password of this encrypted drive.")),
                Button::line(Can::Rescue, tr!("Rescue its data…"))
                    .tip(tr!("Copies a drive that is failing, with ddrescue: all that can still be read.")),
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
            // a RAID is on all of its drives, but it is only one
            let mut seen: HashSet<&str> = HashSet::new();
            let mut things: Vec<Thing<Blocks>> = vec![];
            for drive in &all {
                let new = drive.all().into_iter().filter(|b| seen.insert(&b.path));
                things.extend(new.map(|b| block(b, &drives::name(drive), udisks, &tests)));
            }
            things.extend(all.iter().filter_map(|b| Some(test(b, tests.get(b.tested()?)?))));
            for (title, lines) in rest {
                let lines: Vec<String> = lines.iter().map(|line| line.trim_end().to_string()).collect();
                let first = lines.iter().map(|line| line.trim()).find(|line| !line.is_empty()).unwrap_or_default().to_string();
                things
                    .push(Thing::new(format!("rest {title}"), [title, first, String::new()]).group(tr!("LVM and encryption")).more(lines.join("\n")));
            }
            let note = if udisks {
                String::new()
            } else {
                let how = install_hint(work.system.pm, &[(Pm::None, "udisks2")]);
                tr!("Mounting from here needs udisks: {how}", how)
            };
            let programs: [(&str, &[(Pm, &str)]); 3] = [
                ("smartctl", &[(Pm::None, "smartmontools")]),
                ("cryptsetup", &[(Pm::None, "cryptsetup")]),
                ("ddrescue", &[(Pm::Apt, "gddrescue"), (Pm::Zypper, "gnu_ddrescue"), (Pm::None, "ddrescue")]),
            ];
            let missing = programs.into_iter().filter(|(name, _)| !pc.have(name));
            let how = missing.map(|(name, packages)| (name, install_hint(work.system.pm, packages))).collect();
            let around = pc.have("ddrescue").then(|| Around::with(pc, all));
            let free = around.as_ref().map(|around| around.free(pc, false)).unwrap_or_default();
            let seen = Seen { how, tests, kinds: erase::kinds(pc), free, around };
            Ok(Found { things, note, whole: secret.is_some(), seen, ..Found::default() })
        })
    }

    fn press(&mut self, act: Can, item: Option<&Block>, _: &List<Blocks>, bridge: &mut Bridge) -> Next {
        let Some(b) = item else { return Next::Nothing };
        let name = drives::name(b);
        let lacks = |program: &str| self.seen.how.get(program).cloned();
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
            Can::Test => {
                if let Some(how) = lacks("smartctl") {
                    return Next::Say(tr!("Testing a drive needs smartctl: {how}", how));
                }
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
            Can::AtStart => {
                if let Some(why) = atstart::refused(&bridge.pc, b) {
                    return Next::Say(why);
                }
                let b = b.clone();
                bridge.later(move |app| super::atstart::take(app, b));
                Next::Nothing
            }
            Can::Encrypt => {
                if let Some(how) = lacks("cryptsetup") {
                    return Next::Say(tr!("Encrypting a drive needs cryptsetup: {how}", how));
                }
                match encrypt::refused(&bridge.pc, b) {
                    Some(why) => Next::Say(why),
                    None => Next::Fill(encrypt_form(name, self.seen.kinds.clone())),
                }
            }
            Can::Passwords => match lacks("cryptsetup") {
                Some(how) => Next::Say(tr!("Changing the password of a drive needs cryptsetup: {how}", how)),
                None => Next::Fill(password_form(name)),
            },
            Can::Rescue => {
                if let Some(how) = lacks("ddrescue") {
                    return Next::Say(tr!("Copying a failing drive needs ddrescue: {how}", how));
                }
                if let Some(why) = rescue::refused(&bridge.pc, b) {
                    return Next::Say(why);
                }
                let mut places = vec![(tr!("A file on another drive"), String::new())];
                let to = rescue::targets(&bridge.pc, b, &self.seen.free);
                places.extend(to.iter().map(|to| (tr!("This drive, which is erased: {name}", name = to.label()), to.words())));
                let on = self.seen.around.as_ref().map(|around| rescue::begun(&bridge.pc, b, around)).unwrap_or_default();
                places.extend(on.iter().map(|to| (tr!("Go on with a copy that was stopped: {name}", name = to.label()), to.words())));
                let note = tr!(
                    "Copies all of it that can still be read. Do this before you try to repair a drive that is failing: each further try can damage it more."
                );
                Next::Fill(
                    Form::new(tr!("Rescue the data of {name}", name), tr!("Go on…"), vec![Field::choice("to", tr!("Copy it to"), places)]).note(note),
                )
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
        let (b, password) = (b.clone(), form.secret("password"));
        if act == Can::Rescue {
            let to = form.value("to").to_string();
            if !to.is_empty() {
                return Next::Later(Box::new(move |pc| rescue::to_drive(pc, &b, &to)));
            }
            return Next::Do(Box::new(move |app| {
                let start = app.bridge.pc.home.join(format!("{}.img", b.plain().unwrap_or("drive")));
                app.bridge.pick(&tr!("Where the copy goes"), Wanted::Into, &start, |app, path| copy_into(app, b, path));
            }));
        }
        if act == Can::Encrypt {
            let (kind, label) = (form.value("kind").to_string(), form.value("label").to_string());
            return match encrypt::agreed(&password, &form.secret("again")) {
                Err(why) => Next::Say(why),
                Ok(()) => Next::Later(Box::new(move |pc| encrypt::set_up(pc, &b, &kind, &label, &password))),
            };
        }
        if act == Can::Passwords {
            let how = match form.value("how") {
                "remove" => How::Remove,
                "add" => How::Add,
                _ => How::Change,
            };
            let (one, two) = if how == How::Remove { (form.secret("goes"), form.secret("stays")) } else { (password, form.secret("new")) };
            if let (true, Err(why)) = (how != How::Remove, encrypt::agreed(&two, &form.secret("again"))) {
                return Next::Say(why);
            }
            return Next::Later(Box::new(move |pc| encrypt::password(pc, &b, how, &one, &two)));
        }
        if password.is_empty() {
            return Next::Say(tr!("Type the password first."));
        }
        let fix = Fix {
            free: true,
            group: String::new(),
            record: String::new(),
            ..Fix::own("drive", tr!("Unlock {name}", name = drives::name(&b)), "", drives::unlock(b, password))
        };
        fix.into()
    }

    fn after(app: &mut App) {
        forget_others(app, "DRIVES");
    }
}
