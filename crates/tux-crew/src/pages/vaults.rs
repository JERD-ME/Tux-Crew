// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Volumes of VeraCrypt, a view of the page Drives: files and drives that only open with a password. Its command line version does the work. The
//! app doesn't remember which volumes there are.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crew::cleanup::shown;
use crew::drives::{self, Block};
use crew::erase::{Around, Target};
use crew::pc::Pc;
use crew::step::Fix;
use crew::system::Pm;
use crew::text::capital;
use crew::tr;
use crew::vaults::{self, How, Key, Volume, Where, Wish};

use super::Pages;
use crate::app::App;
use crate::bridge::Bridge;
use crate::picker::Wanted;
use crate::run;
use crate::tools::{Button, Face, Field, Form, Found, List, ListPage, Missing, Next, Read, Thing, Tool, Wide, install_hint};

pub type VeraCrypt = ListPage<Vaults>;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Act {
    Open,
    New,
    Password,
    Header,
    Keyfile,
    Finish,
    CloseAll,
    Folder,
    Close,
}

#[derive(Default)]
pub struct Seen {
    open: Vec<Volume>,
    /// The file systems that a new one can get.
    kinds: Vec<(String, String)>,
    /// The drives that could be a volume.
    unknown: Vec<Block>,
    /// Those that could be erased for a new one.
    free: Vec<Target>,
}

/// What the fields are about.
#[derive(Default, Clone)]
enum At {
    #[default]
    Nothing,
    There(Where),
    /// A file that isn't there yet.
    New(PathBuf),
    /// The words of a drive, and its name.
    Erased(String, String),
}

#[derive(Default)]
pub struct Vaults {
    seen: Seen,
    at: At,
    /// What comes after a new volume in a file.
    then: Arc<Mutex<Option<Fix>>>,
    /// The same once the volume is there, until it has worked.
    unfinished: Option<Fix>,
}

fn line(pc: &Pc, one: &Volume) -> Thing<Vaults> {
    let name = Path::new(&one.path).file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut more = vec![shown(pc, Path::new(&one.path)), format!("{}, {}", one.cipher, one.hash)];
    if one.kind == "Hidden" {
        more.push(tr!("This is the hidden volume."));
    }
    if one.protected {
        more.push(tr!("The hidden volume in it is protected. If something would damage it, nothing more can be written until it is closed."));
    }
    let place = if one.place.is_empty() { tr!("no file system: {device}", device = one.device) } else { one.place.clone() };
    let how = if one.read_only { tr!("only to read") } else { tr!("to read and write") };
    let mut can = vec![Act::Close];
    if !one.place.is_empty() {
        can.push(Act::Folder);
    }
    Thing::new(&one.path, [name, capital(&place), one.size.clone(), capital(&how)]).more(more.join("\n")).can(one.clone(), can)
}

// ---------- fields ----------

const PROTECT: &str = "protect";
const INNER: &str = "hidden";

/// What opens a volume. names: those of the fields, for a page that asks for more than one key.
fn key_fields(names: [&'static str; 3], title: String) -> [Field; 3] {
    let [password, pim, files] = names;
    [
        Field::secret(password, title).below(),
        Field::secret(pim, tr!("PIM")).hint(tr!("only if it has one")),
        Field::files(files, tr!("Keyfiles")).hint(tr!("Only if it has some. One on each line")),
    ]
}

const OWN: [&str; 3] = ["password", "pim", "files"];
const HIDDEN: [&str; 3] = ["hidden-password", "hidden-pim", "hidden-files"];
const NEW: [&str; 3] = ["new-password", "new-pim", "new-files"];

fn key(form: &Form, names: [&str; 3]) -> Key {
    Key { password: form.secret(names[0]), pim: form.secret(names[1]), files: form.files(names[2]) }
}

/// The password of a new one is typed twice.
fn new_key_fields(names: [&'static str; 3], again: &'static str, title: String) -> Vec<Field> {
    let [password, pim, files] = key_fields(names, title);
    vec![
        password,
        Field::secret(again, tr!("The same once more")),
        pim.hint(tr!("can stay empty")),
        files.hint(tr!("Can stay empty. Each of them is needed to open it, beside the password")),
    ]
}

fn as_named(all: &[&str]) -> Vec<(String, String)> {
    all.iter().map(|name| (name.to_string(), name.to_string())).collect()
}

fn open_form(at: &Where) -> Form {
    let how = vec![
        (tr!("To read and write"), String::new()),
        (tr!("Only to read"), "read".to_string()),
        (tr!("Protect the hidden volume in it"), PROTECT.to_string()),
    ];
    let mut all = Vec::from(key_fields(OWN, tr!("Password")));
    all.push(Field::choice("how", tr!("How"), how).below());
    all.extend(key_fields(HIDDEN, tr!("Password of the hidden volume")).map(|field| field.only_if("how", PROTECT)));
    let note = tr!("It can take a minute. The app keeps neither the password nor the name of the volume.");
    Form::new(tr!("Open {name}", name = at.name()), tr!("Open"), all).note(note)
}

fn new_form(at: &At, kinds: &[(String, String)]) -> Form {
    let is_file = matches!(at, At::New(_));
    let title = match at {
        At::New(path) => tr!("A new volume in the file {name}", name = Where::File(path.clone()).name()),
        At::Erased(_, name) => tr!("A new volume on {name}", name),
        _ => String::new(),
    };
    let mut all = vec![];
    if is_file {
        all.push(Field::text("size", tr!("Size")).hint(tr!("such as 500 MB or 20 GB")));
    }
    let hidden = vec![(tr!("An ordinary volume"), String::new()), (tr!("One with a hidden volume in it"), INNER.to_string())];
    all.extend([
        Field::choice("kind", tr!("File system"), kinds.to_vec()),
        Field::choice("cipher", tr!("Encryption"), as_named(&vaults::CIPHERS)),
        Field::choice("hash", tr!("Hash"), as_named(&vaults::HASHES)),
    ]);
    if !is_file {
        let how = vec![
            (tr!("Write over all of it, which takes hours with a large drive"), String::new()),
            (tr!("Quickly: what was on it before can still be found"), "quick".to_string()),
        ];
        all.push(Field::choice("quick", tr!("How"), how).below());
    }
    all.extend(new_key_fields(OWN, "again", tr!("Password")));
    all.push(Field::choice("inner", tr!("What kind"), hidden).below());
    let of_inner = |field: Field| field.only_if("inner", INNER);
    all.push(of_inner(Field::text("hidden-size", tr!("Size of the hidden volume")).hint(tr!("such as 500 MB or 20 GB")).below()));
    all.extend(new_key_fields(HIDDEN, "hidden-again", tr!("Password of the hidden volume")).into_iter().map(of_inner));
    Form::new(title, tr!("Make it…"), all)
}

fn password_form(at: &Where) -> Form {
    let mut hashes = vec![(tr!("as it is"), String::new())];
    hashes.extend(as_named(&vaults::HASHES));
    let mut all = Vec::from(key_fields(OWN, tr!("Password now")));
    all.extend(new_key_fields(NEW, "again", tr!("New password")));
    all.push(Field::choice("hash", tr!("Hash"), hashes).below());
    let note = tr!("With a hidden volume in it, the password that is right now decides which of the two is changed.");
    Form::new(tr!("Another password for {name}", name = at.name()), tr!("Go on…"), all).note(note)
}

fn header_form(at: &Where) -> Form {
    let what = vec![
        (tr!("Save a copy of it in a file"), String::new()),
        (tr!("Bring it back, from a copy in a file"), "file".to_string()),
        (tr!("Bring it back, from the copy that the volume has at its end"), "own".to_string()),
    ];
    let inner = vec![(tr!("There is no hidden volume in it"), String::new()), (tr!("There is a hidden volume in it"), INNER.to_string())];
    let mut all = vec![Field::choice("what", tr!("What to do"), what)];
    all.extend(key_fields(OWN, tr!("Password")));
    all.push(Field::choice("inner", tr!("What kind"), inner).only_if("what", "").below());
    all.extend(key_fields(HIDDEN, tr!("Password of the hidden volume")).map(|field| field.only_if("inner", INNER)));
    let note = tr!(
        "The header is the small part at the beginning that the password opens. If it is damaged, the volume is lost, unless there is a copy of it. To bring a copy back takes the password that was right when it was made."
    );
    Form::new(tr!("Header of {name}", name = at.name()), tr!("Go on…"), all).note(note)
}

/// Shows the fields for it.
fn fields(app: &mut App, act: Act, at: At) {
    let page = &mut app.pages.vaults;
    let form = match (&at, act) {
        (At::There(at), Act::Open) => open_form(at),
        (At::There(at), Act::Password) => password_form(at),
        (At::There(at), _) => header_form(at),
        (at, _) => new_form(at, &page.tool.seen.kinds),
    };
    page.tool.at = at;
    page.fill(&app.bridge, act, form);
}

/// Has the user choose a file, and shows the fields for it.
fn choose(bridge: &mut Bridge, act: Act) {
    let home = bridge.pc.home.clone();
    if act == Act::New {
        let start = home.join("volume.hc");
        return bridge.pick(&tr!("The new file for the volume"), Wanted::New, &start, |app, path| fields(app, Act::New, At::New(path)));
    }
    bridge.pick(&tr!("Choose the file that is the volume"), Wanted::File(&[]), &home, move |app, path| {
        fields(app, act, At::There(Where::File(path)));
    });
}

/// Gives a new volume in a file its file system. Without one, nothing can be done with it.
fn finish(app: &mut App) {
    let Some(fix) = app.pages.vaults.tool.unfinished.clone().filter(|_| app.bridge.free()) else { return };
    run::run_one_fix(&mut app.bridge, &fix, |app| {
        if app.bridge.worked {
            app.pages.vaults.tool.unfinished = None;
        }
        app.pages.vaults.reload(&mut app.bridge);
        super::drives::forget_others(app, "VERACRYPT");
    });
}

impl Vaults {
    fn take_then(&self) -> Option<Fix> {
        self.then.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// In a file or on which drive?
    fn ask_where(&self, act: Act) -> Option<Form> {
        let drives: Vec<(String, String)> = match act {
            Act::New => self.seen.free.iter().map(|one| (tr!("This drive, which is erased: {name}", name = one.label()), one.words())).collect(),
            _ => self.seen.unknown.iter().map(|one| (format!("{}, {}", drives::name(one), drives::words(one)), one.path.clone())).collect(),
        };
        if drives.is_empty() {
            return None;
        }
        let mut places = vec![(tr!("In a file"), String::new())];
        places.extend(drives);
        let title = if act == Act::New { tr!("Where does the new volume go?") } else { tr!("Where is the volume?") };
        let form = Form::new(title, tr!("Go on…"), vec![Field::choice("where", tr!("Place"), places).long()]);
        Some(if act == Act::New {
            form
        } else {
            form.note(tr!("A drive with a volume looks like an empty one: VeraCrypt leaves no sign on it. Only such drives are in the list."))
        })
    }

    fn chosen(&self, act: Act, words: &str) -> Option<At> {
        if act == Act::New {
            return self.seen.free.iter().find(|one| one.words() == words).map(|one| At::Erased(one.words(), one.name.clone()));
        }
        self.seen.unknown.iter().find(|one| one.path == words).map(|one| At::There(Where::Drive(Box::new(one.clone()))))
    }

    /// The steps for a new one.
    fn make(&self, form: &Form) -> Next {
        let size = vaults::size_of(form.value("size"));
        let is_file = matches!(self.at, At::New(_));
        if is_file && size == 0 {
            return Next::Say(tr!("Write the size with its unit, such as 500 MB or 20 GB."));
        }
        let own = key(form, OWN);
        let again = form.secret("again");
        let hidden = (form.value("inner") == INNER).then(|| (vaults::size_of(form.value("hidden-size")), key(form, HIDDEN)));
        if hidden.as_ref().is_some_and(|(size, _)| *size == 0) {
            return Next::Say(tr!("Write the size with its unit, such as 500 MB or 20 GB."));
        }
        if hidden.as_ref().is_some_and(|(_, inner)| inner.is_same(&own)) {
            return Next::Say(tr!("The hidden volume needs another password than the one around it."));
        }
        let inner_again = form.secret("hidden-again");
        let wish = Wish {
            kind: form.value("kind").into(),
            cipher: form.value("cipher").into(),
            hash: form.value("hash").into(),
            size,
            quick: form.value("quick") == "quick",
            hidden,
        };
        let (at, kept) = (self.at.clone(), self.then.clone());
        Next::Later(Box::new(move |pc| {
            vaults::for_new(&own, &again)?;
            if let Some((_, inner)) = &wish.hidden {
                vaults::for_new(inner, &inner_again).map_err(|why| tr!("The hidden volume: {why}", why))?;
            }
            match &at {
                At::New(path) => {
                    let (first, then) = vaults::in_file(pc, path, &own, &wish)?;
                    *kept.lock().unwrap_or_else(|e| e.into_inner()) = then;
                    Ok(first)
                }
                At::Erased(words, _) => vaults::on_drive(pc, words, &own, &wish),
                _ => Err(String::new()),
            }
        }))
    }

    /// Steps with what opens a volume that is there.
    fn with(
        at: &Where,
        form: &Form,
        more: Option<Key>,
        make: impl FnOnce(&Pc, &Where, &Key, Option<&Key>) -> Result<Fix, String> + Send + 'static,
    ) -> Next {
        let (at, own) = (at.clone(), key(form, OWN));
        Next::Later(Box::new(move |pc| {
            vaults::right(&own)?;
            if let Some(more) = &more {
                vaults::right(more).map_err(|why| tr!("The hidden volume: {why}", why))?;
            }
            make(pc, &at, &own, more.as_ref())
        }))
    }
}

impl Tool for Vaults {
    type Act = Act;
    type Item = Volume;
    type Seen = Seen;

    fn page(pages: &mut Pages) -> &mut VeraCrypt {
        &mut pages.vaults
    }

    fn face(&self) -> Face<Act> {
        Face {
            name: "VeraCrypt".into(),
            columns: vec![
                (tr!("Open volumes"), Wide::Rest(200.0)),
                (tr!("Where its files are"), Wide::Rest(220.0)),
                (tr!("Size"), Wide::Fixed(110.0)),
                (tr!("How"), Wide::Fixed(150.0)),
            ],
            lead: tr!(
                "Files and drives that VeraCrypt encrypts as a whole. Nobody can read what is in them without the password, and VeraCrypt on Windows and macOS opens them, too."
            ),
            find: String::new(),
            buttons: vec![
                Button::always(Act::Open, tr!("Open a volume…")),
                Button::always(Act::New, tr!("New volume…")).tip(tr!("In a file, or on a drive that is erased for it")),
                Button::always(Act::Password, tr!("Change a password…")).tip(tr!("Also its PIM, its keyfiles and the hash")),
                Button::always(Act::Header, tr!("Header…")).tip(tr!("Save the part that the password opens, or bring it back after damage")),
                Button::always(Act::Keyfile, tr!("New keyfile…")).tip(tr!("A file that a volume can ask for, beside its password")),
                Button::line(Act::Folder, tr!("Open its folder")),
                Button::line(Act::Close, tr!("Close…")),
                Button::sometimes(Act::CloseAll, tr!("Close all…")),
                Button::sometimes(Act::Finish, tr!("Finish the new volume")).tip(tr!("It gets its file system, which takes the administrator")),
            ],
        }
    }

    fn website(&self) -> Option<&'static str> {
        Some(vaults::WEBSITE)
    }

    fn read(&self) -> Read<Vaults> {
        let unfinished = self.unfinished.is_some();
        Box::new(move |work, _| {
            let pc = &work.pc;
            if !pc.have(vaults::PROGRAM) {
                let how = match work.system.pm {
                    Pm::Pacman => install_hint(Pm::Pacman, &[(Pm::None, "veracrypt")]),
                    _ => tr!(
                        "Most distros don't have it because of its license. Its makers have packages for many of them at {link} . The one with \"console\" in its name is enough.",
                        link = vaults::WEBSITE
                    ),
                };
                let missing = Some(Missing { what: tr!("This needs the program VeraCrypt. It isn't installed."), how });
                return Ok(Found { missing, ..Found::default() });
            }
            let open = vaults::volumes(pc)?;
            let note = match () {
                () if unfinished => {
                    tr!("The new volume has no file system yet, so nothing can be written to it. \"Finish the new volume\" gives it one.")
                }
                () if open.is_empty() => tr!("No volume is open."),
                () => String::new(),
            };
            let all = drives::read(pc).unwrap_or_default();
            let unknown = vaults::unknown(&all);
            let free = Around::with(pc, all).free(pc, false);
            let can = [(Act::CloseAll, open.len() > 1), (Act::Finish, unfinished)];
            let can = can.into_iter().filter(|(_, can)| *can).map(|(act, _)| act).collect();
            Ok(Found {
                things: open.iter().map(|one| line(pc, one)).collect(),
                note,
                can,
                seen: Seen { kinds: vaults::kinds(pc), unknown, free, open },
                ..Found::default()
            })
        })
    }

    fn took(&mut self, seen: Seen) {
        self.seen = seen;
    }

    fn press(&mut self, act: Act, item: Option<&Volume>, _: &List<Vaults>, bridge: &mut Bridge) -> Next {
        self.take_then(); // the volume wasn't made then
        match (act, item) {
            (Act::Folder, Some(one)) => bridge.open(&one.place),
            (Act::Close, Some(one)) => return vaults::close(std::slice::from_ref(one)).into(),
            (Act::CloseAll, _) => return vaults::close(&self.seen.open).into(),
            (Act::Finish, _) => return Next::Do(Box::new(finish)),
            (Act::Keyfile, _) => {
                let start = bridge.pc.home.join("keyfile");
                bridge.pick(&tr!("The new keyfile"), Wanted::New, &start, |app, path| {
                    app.pages.vaults.go(&mut app.bridge, Next::Later(Box::new(move |_| vaults::new_keyfile(&path))));
                });
            }
            (Act::Open | Act::New | Act::Password | Act::Header, _) => match self.ask_where(act) {
                Some(form) => return Next::Fill(form),
                None => choose(bridge, act),
            },
            _ => {}
        }
        Next::Nothing
    }

    fn filled(&mut self, act: Act, _: Option<&Volume>, form: &Form) -> Next {
        self.take_then();
        if form.asks("where") {
            let words = form.value("where");
            let at = self.chosen(act, words);
            if at.is_none() && !words.is_empty() {
                return Next::Say(tr!("It isn't there any more."));
            }
            return Next::Do(Box::new(move |app| match at {
                Some(at) => fields(app, act, at),
                None => choose(&mut app.bridge, act),
            }));
        }
        if act == Act::New {
            return self.make(form);
        }
        let At::There(at) = &self.at else { return Next::Nothing };
        match (act, form.value("how"), form.value("what")) {
            (Act::Open, how, _) => {
                let how = how.to_string();
                let inner = (how == PROTECT).then(|| key(form, HIDDEN));
                Vaults::with(at, form, inner, move |_, at, own, inner| {
                    let way = inner.map_or(if how.is_empty() { How::Write } else { How::Read }, |key| How::Protect(key.clone()));
                    vaults::open(at, own, &way)
                })
            }
            (Act::Password, ..) => {
                let (new, again, hash) = (key(form, NEW), form.secret("again"), form.value("hash").to_string());
                Vaults::with(at, form, None, move |pc, at, own, _| {
                    vaults::agreed(&new, &again)?;
                    vaults::change(pc, at, own, &new, &hash)
                })
            }
            (Act::Header, _, "own") => Vaults::with(at, form, None, |pc, at, own, _| vaults::bring_header(pc, at, own, None)),
            (Act::Header, _, what) => {
                let (at, own, is_back) = (at.clone(), key(form, OWN), what == "file");
                let inner = (!is_back && form.value("inner") == INNER).then(|| key(form, HIDDEN));
                if (own.password.is_empty() && own.files.is_empty())
                    || inner.as_ref().is_some_and(|key| key.password.is_empty() && key.files.is_empty())
                {
                    return Next::Say(tr!("Type the password first."));
                }
                Next::Do(Box::new(move |app| {
                    let start =
                        if is_back { app.bridge.pc.home.clone() } else { app.bridge.pc.home.join(format!("{}.header", at.name().replace('/', "-"))) };
                    let (title, wanted) = if is_back {
                        (tr!("Choose the copy of the header"), Wanted::File(&[]))
                    } else {
                        (tr!("The new file for the copy of the header"), Wanted::New)
                    };
                    app.bridge.pick(&title, wanted, &start, move |app, path| {
                        let make = move |pc: &Pc| {
                            vaults::right(&own)?;
                            if let Some(inner) = &inner {
                                vaults::right(inner).map_err(|why| tr!("The hidden volume: {why}", why))?;
                            }
                            if is_back {
                                vaults::bring_header(pc, &at, &own, Some(&path))
                            } else {
                                vaults::save_header(pc, &at, &own, inner.as_ref(), &path)
                            }
                        };
                        app.pages.vaults.go(&mut app.bridge, Next::Later(Box::new(make)));
                    });
                }))
            }
            _ => Next::Nothing,
        }
    }

    fn after(app: &mut App) {
        super::drives::forget_others(app, "VERACRYPT");
        let Some(fix) = app.pages.vaults.tool.take_then().filter(|_| app.bridge.worked) else { return };
        app.pages.vaults.tool.unfinished = Some(fix);
        if app.bridge.free() {
            finish(app);
        } else {
            app.pages.vaults.reload(&mut app.bridge);
        }
    }
}
