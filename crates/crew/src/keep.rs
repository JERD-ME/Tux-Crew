// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The never-touch list: folders, apps and browsers of which this app deletes and removes nothing, whatever is ticked or scheduled.
//!
//! Everything that deletes asks here right before it does. The admin helper gets the list at the start of each session and with each
//! schedule, and refuses to delete while it doesn't know it. A list that is damaged stops every deletion: it must never count as empty.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::{self, ErrorKind, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use regex::Regex;
use serde_json::{Value, json};

use crate::apps::{self, App};
use crate::base64;
use crate::browsers::{self, Browser};
use crate::cleanup::{self, Pattern, normal};
use crate::files::{self, Mount, real_path};
use crate::names;
use crate::pc::Pc;
use crate::system::Pm;
use crate::tr;

/// Entries.
pub const MOST: usize = 200;
const NAME: &str = "never-touch.json";
/// What is in the file. Before 2, browsers in it could lack some of their folders.
const FORM: u32 = 2;

pub fn stays() -> String {
    tr!("it is on your never-touch list")
}

/// The list is there, but nobody knows what it says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unreadable;

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&tr!("Your never-touch list can't be read, so nothing is deleted. Open \"Never touch\" in the menu."))
    }
}
impl std::error::Error for Unreadable {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Folder,
    App,
    Browser,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::Folder => "folder",
            Kind::App => "app",
            Kind::Browser => "browser",
        }
    }

    fn of(word: &str) -> Option<Kind> {
        [Kind::Folder, Kind::App, Kind::Browser].into_iter().find(|k| k.word() == word)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub kind: Kind,
    /// The path, the app's name in the menu, or the browser's id in `browsers`.
    pub id: String,
    pub name: String,
    pub paths: Vec<PathBuf>,
    pub packages: Vec<String>,
    /// What isn't there yet, but would belong to it.
    pub later: Vec<PathBuf>,
}

impl Kept {
    /// Is it the same thing on the list? Two folders can look alike in letters without being the same.
    pub fn same(&self, other: &Kept) -> bool {
        self.kind == other.kind && if self.kind == Kind::Folder { self.paths == other.paths } else { self.id == other.id }
    }
}

/// Puts something on the list. An app can be there in two versions, such as a package and a Flatpak: then everything of both stays.
pub fn put(all: &mut Vec<Kept>, mut new: Kept) {
    let Some(old) = all.iter_mut().find(|k| k.same(&new)) else { return all.push(new) };
    old.paths.append(&mut new.paths);
    old.packages.append(&mut new.packages);
    old.later.append(&mut new.later);
    let paths = once(std::mem::take(&mut old.paths));
    let later = once(std::mem::take(&mut old.later)).into_iter().filter(|p| !paths.contains(p)).collect();
    *old = Kept { packages: once(std::mem::take(&mut old.packages)), paths, later, name: new.name, ..old.clone() };
}

/// Where the list is written.
pub fn file(pc: &Pc) -> PathBuf {
    names::config(pc).join(NAME)
}

/// Where it is looked for. The first one that is there counts: a list under the other name is in force until there is one here, and a
/// program that was started with another folder for settings must not think that there is none.
fn places(pc: &Pc) -> Vec<PathBuf> {
    let mut found = vec![file(pc)];
    for folder in [pc.home.join(".config").join(names::ID), pc.config_home().join(names::OTHER_ID), pc.home.join(".config").join(names::OTHER_ID)] {
        if !found.contains(&folder.join(NAME)) {
            found.push(folder.join(NAME));
        }
    }
    found
}

pub fn load(pc: &Pc) -> Result<Vec<Kept>, Unreadable> {
    for file in places(pc) {
        match std::fs::read(&file) {
            Ok(data) => return understood(pc, data).ok_or(Unreadable),
            // it is somewhere else, such as on a disk that isn't there right now
            Err(_) if file.ancestors().any(|p| p.is_symlink() && !p.exists()) => return Err(Unreadable),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
            Err(_) => return Err(Unreadable),
        }
    }
    Ok(vec![])
}

/// None: damaged.
fn understood(pc: &Pc, data: Vec<u8>) -> Option<Vec<Kept>> {
    let all: Value = serde_json::from_str(&with_marks(std::str::from_utf8(&data).ok()?)?).ok()?;
    let row = |row: &Value| -> Option<Kept> {
        let word = |name: &str| Some(bytes_of(row.get(name)?.as_str()?)?.to_string_lossy().into_owned());
        let list = |value: &Value| value.as_array()?.iter().map(|w| bytes_of(w.as_str()?)).collect::<Option<Vec<OsString>>>();
        let paths =
            |value: &Value| Some(list(value)?.into_iter().map(PathBuf::from).collect::<Vec<_>>()).filter(|all| all.iter().all(|p| p.is_absolute()));
        Some(Kept {
            kind: Kind::of(row.get("kind")?.as_str()?)?,
            id: word("id")?,
            name: word("name")?,
            paths: paths(row.get("paths")?)?,
            packages: list(row.get("packages")?)?.into_iter().map(|p| p.into_string().ok()).collect::<Option<_>>()?,
            later: row.get("later").map_or(Some(vec![]), paths)?,
        })
    };
    let found = all.get("never touch")?.as_array()?.iter().map(row).collect::<Option<Vec<Kept>>>()?;
    let whole = all.get("form").is_some_and(|form| form.as_u64().is_some_and(|n| n > 0));
    Some(if whole { found } else { complete(pc, data, found) })
}

/// Bytes of a file name that aren't text are written as \udc80 to \udcff, which is no letter. In the memory of this app they are \0 and two
/// digits, because no path can hold a zero byte. None: there is one already.
fn with_marks(json: &str) -> Option<String> {
    let mut out = String::with_capacity(json.len());
    let mut rest = json;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let code = rest.get(2..6).filter(|_| rest.as_bytes().get(1) == Some(&b'u')).map(str::to_ascii_lowercase).unwrap_or_default();
        let size = match code.get(..2) {
            _ if code == "0000" => return None,
            Some("dc") if matches!(code.as_bytes()[2], b'8'..=b'9' | b'a'..=b'f') => {
                out += "\\u0000";
                out += &code[2..];
                rest = &rest[6..];
                continue;
            }
            Some("d8" | "d9" | "da" | "db") => 12, // the first half of a letter, with the second one behind it
            Some(_) => 6,
            None => 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
        };
        out.push_str(rest.get(..size)?);
        rest = &rest[size..];
    }
    Some(out + rest)
}

/// The other way round, for a text that this app has made.
fn without_marks(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    let mut rest = json;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        let mark = rest[at..].strip_prefix("\\u0000");
        out.push_str(if mark.is_some() { "\\udc" } else { &rest[at..(at + 2).min(rest.len())] });
        rest = mark.unwrap_or_else(|| rest.get(at + 2..).unwrap_or_default());
    }
    out + rest
}

fn bytes_of(text: &str) -> Option<OsString> {
    let (mut out, mut rest) = (Vec::with_capacity(text.len()), text);
    while let Some((before, mark)) = rest.split_once('\0') {
        out.extend_from_slice(before.as_bytes());
        out.push(u8::from_str_radix(mark.get(..2)?, 16).ok()?);
        rest = &mark[2..];
    }
    out.extend_from_slice(rest.as_bytes());
    Some(OsString::from_vec(out))
}

fn marked(path: &Path) -> String {
    let piece = |chunk: std::str::Utf8Chunk| chunk.valid().to_string() + &chunk.invalid().iter().map(|b| format!("\0{b:02x}")).collect::<String>();
    path.as_os_str().as_bytes().utf8_chunks().map(piece).collect()
}

/// Adds the folders of browsers that aren't written in the list. Looked up once, because the list is asked for very often.
fn complete(pc: &Pc, data: Vec<u8>, kept: Vec<Kept>) -> Vec<Kept> {
    static COMPLETED: LazyLock<Mutex<HashMap<(PathBuf, Vec<u8>), Vec<Kept>>>> = LazyLock::new(Mutex::default);
    let known = || COMPLETED.lock().unwrap_or_else(|e| e.into_inner());
    let key = (pc.home.clone(), data);
    if let Some(rows) = known().get(&key) {
        return rows.clone();
    }
    let everyone = if kept.iter().any(|k| k.kind != Kind::Folder) { browsers::find_all(pc) } else { vec![] };
    let whole = |mut k: Kept| {
        if k.kind == Kind::Folder || in_sandbox(pc, &k) {
            return k;
        }
        let words = words_of(&k);
        let its = |b: &&Browser| if k.kind == Kind::Browser { b.id == k.id } else { !words.is_disjoint(&browsers::names(b)) };
        for also in everyone.iter().filter(its).map(|b| browser(pc, b, Pm::None)).collect::<Vec<_>>() {
            k.paths.extend(also.paths);
            k.later.extend(also.later);
        }
        if k.kind == Kind::App {
            k.later.extend(browsers::own_places(pc, &words));
        }
        Kept { paths: once(k.paths), later: once(k.later), ..k }
    };
    let rows: Vec<Kept> = kept.into_iter().map(whole).collect();
    known().insert(key, rows.clone());
    rows
}

/// Each one only once, in the same order.
fn once<T: Clone + Eq + std::hash::Hash>(all: Vec<T>) -> Vec<T> {
    let mut seen = HashSet::new();
    all.into_iter().filter(|one| seen.insert(one.clone())).collect()
}

/// The folder of a Flatpak or Snap app that this path is in, or is.
fn sandbox_of(pc: &Pc, path: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(&pc.home).ok()?;
    let app = rest.strip_prefix(".var/app").or_else(|_| rest.strip_prefix("snap")).ok()?;
    let more = app.components().count().checked_sub(1)?;
    path.ancestors().nth(more).map(PathBuf::from)
}

/// Flatpak and Snap apps have one folder of their own, and that is on the list already.
fn in_sandbox(pc: &Pc, k: &Kept) -> bool {
    k.kind == Kind::App && matches!(&k.paths[..], [path] if sandbox_of(pc, path).is_some_and(|top| top == *path))
}

fn words_of(k: &Kept) -> HashSet<String> {
    k.packages.iter().chain([&k.id]).filter(|w| !w.is_empty()).map(|w| w.to_lowercase()).collect()
}

/// Puts a list that can't be read aside, next to a new and empty one. That is written at once: without it, a list under the other name would
/// come into force.
pub fn start_over(pc: &Pc) -> io::Result<()> {
    let file = file(pc);
    match std::fs::rename(&file, file.with_file_name("never-touch.damaged.json")) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => save(pc, &[]),
    }
}

/// The list as it is written into a file.
pub fn written(kept: &[Kept]) -> String {
    let paths = |all: &[PathBuf]| all.iter().map(|p| marked(p)).collect::<Vec<_>>();
    let row = |k: &Kept| json!({"kind": k.kind.word(), "id": k.id, "name": k.name, "paths": paths(&k.paths), "packages": k.packages, "later": paths(&k.later)});
    let data = json!({"form": FORM, "never touch": kept.iter().map(row).collect::<Vec<_>>()});
    without_marks(&serde_json::to_string_pretty(&data).unwrap_or_default())
}

/// The other way round. None: it isn't such a list.
pub fn from_text(pc: &Pc, text: &str) -> Option<Vec<Kept>> {
    understood(pc, text.as_bytes().to_vec())
}

/// All or nothing: a full disk must not leave half a list.
pub fn save(pc: &Pc, kept: &[Kept]) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    let folder = names::config(pc);
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
    let mut new = tempfile::Builder::new().prefix(".never-touch.").tempfile_in(&folder)?; // only the user can read it
    new.write_all(written(kept).as_bytes())?;
    new.as_file().sync_all()?;
    new.persist(file(pc))?;
    Ok(())
}

fn join(folder: &Path, rest: &Path) -> PathBuf {
    if rest == Path::new("") { folder.into() } else { folder.join(rest) }
}

/// Other places where the same folder, or a part of it, is mounted as well.
fn elsewhere(path: &Path, table: &[Mount]) -> Vec<PathBuf> {
    // of several at the same place, the last one is on top
    let Some(here) = table.iter().filter(|m| path.starts_with(&m.place)).max_by_key(|m| m.place.components().count()) else { return vec![] };
    let inner = join(&here.root, path.strip_prefix(&here.place).unwrap_or(path));
    let also = |m: &&Mount| m.disk == here.disk && m.place != here.place;
    let place = |m: &Mount| match inner.strip_prefix(&m.root) {
        Ok(rest) => Some(join(&m.place, rest)),
        Err(_) => m.root.starts_with(&inner).then(|| m.place.clone()),
    };
    table.iter().filter(also).filter_map(place).collect()
}

/// A path as it is written, where it really is, and where else it can be reached. /home can be a link to /var/home.
fn ways(pc: &Pc, path: &Path, table: &[Mount]) -> BTreeSet<PathBuf> {
    let path = normal(path);
    let real = real_path(&path);
    let mut found = BTreeSet::from_iter(elsewhere(&real, table));
    found.extend([path, real]);
    let home = real_path(&pc.home);
    for (a, b) in [(&pc.home, &home), (&home, &pc.home)] {
        let more: Vec<_> = found.iter().filter_map(|p| p.strip_prefix(a).ok()).map(|rest| join(b, rest)).collect();
        found.extend(more);
    }
    found
}

/// What must stay, ready to be asked for many files.
#[derive(Debug, Default)]
pub struct Guard {
    pub paths: HashSet<PathBuf>,
    pub packages: BTreeSet<String>,
    pub browsers: HashSet<String>,
    /// The names of apps, in small letters: a browser can be one of them.
    pub apps: HashSet<String>,
    /// Folders that were looked up before.
    real: Mutex<HashMap<PathBuf, PathBuf>>,
}

impl Guard {
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty() && self.packages.is_empty() && self.browsers.is_empty()
    }

    /// The path as it is written, and with the links on the way to it followed. Not the last part: deleting a link leaves alone what it
    /// leads to.
    fn spots(&self, path: &Path) -> [PathBuf; 2] {
        let text = normal(path);
        let real = match (text.parent(), text.file_name()) {
            (Some(head), Some(tail)) => {
                let mut known = self.real.lock().unwrap_or_else(|e| e.into_inner());
                known.entry(head.into()).or_insert_with(|| real_path(head)).join(tail)
            }
            _ => text.clone(),
        };
        [text, real]
    }

    /// Is this path in one of the folders, or one of them?
    pub fn covers(&self, path: &Path) -> bool {
        !self.paths.is_empty() && self.spots(path).iter().any(|spot| spot.ancestors().any(|p| self.paths.contains(p)))
    }

    /// Is one of the folders somewhere in this path?
    pub fn holds(&self, path: &Path) -> bool {
        !self.paths.is_empty() && self.spots(path).iter().any(|spot| self.paths.iter().any(|k| k != spot && k.starts_with(spot)))
    }

    pub fn near(&self, path: &Path) -> bool {
        self.covers(path) || self.holds(path)
    }
}

/// The list as it is now.
pub fn guard(pc: &Pc) -> Result<Guard, Unreadable> {
    guard_with(pc, true)
}

fn guard_with(pc: &Pc, later: bool) -> Result<Guard, Unreadable> {
    let (kept, table) = (load(pc)?, files::mount_table(pc));
    let paths = |k: &Kept| k.paths.iter().chain(if later { &k.later[..] } else { &[] }).flat_map(|p| ways(pc, p, &table)).collect::<Vec<_>>();
    Ok(Guard {
        paths: kept.iter().flat_map(paths).collect(),
        packages: kept.iter().flat_map(|k| k.packages.clone()).collect(),
        browsers: kept.iter().filter(|k| k.kind == Kind::Browser).map(|k| k.id.clone()).collect(),
        apps: kept.iter().filter(|k| k.kind == Kind::App && !in_sandbox(pc, k)).flat_map(words_of).collect(),
        real: Mutex::default(),
    })
}

/// The list for the admin helper: "f" and a path, or "p" and a package, each with a zero byte at its end, in base64. "-": it is empty.
/// "?": it can't be read.
pub fn for_admin(pc: &Pc) -> String {
    // it deletes nothing in home folders except old versions of snaps, and that asks in its own way
    let Ok(g) = guard_with(pc, false) else { return "?".into() };
    let mut paths: Vec<&[u8]> = g.paths.iter().map(|p| p.as_os_str().as_bytes()).collect();
    paths.sort_unstable();
    let packages = g.packages.iter().filter(|p| apps::is_package_name(p)).map(|p| p.as_bytes());
    let all: Vec<u8> =
        paths.into_iter().map(|p| (b'f', p)).chain(packages.map(|p| (b'p', p))).flat_map(|(kind, word)| [&[kind], word, b"\0"].concat()).collect();
    if all.is_empty() { "-".into() } else { base64::encode(&all) }
}

// ---------- new entries -----------------------------------------------------------

pub fn folder(path: &Path) -> Kept {
    let path = normal(path);
    let text = path.to_string_lossy().into_owned();
    Kept { kind: Kind::Folder, id: text.clone(), name: text, paths: vec![path], packages: vec![], later: vec![] }
}

/// found: one of `apps::installed`.
pub fn app(pc: &Pc, found: &App, pm: Pm) -> Kept {
    let entry = |paths, packages, later| Kept { kind: Kind::App, id: found.id.clone(), name: found.name.clone(), paths, packages, later };
    match found.kind {
        apps::Kind::Flatpak => return entry(vec![pc.home.join(".var/app").join(&found.key)], vec![], vec![]), // also when it was never started
        apps::Kind::Snap if found.key.is_empty() => return entry(vec![], vec![], vec![]),
        apps::Kind::Snap => return entry(vec![pc.home.join("snap").join(&found.key)], vec![found.key.clone()], vec![]),
        apps::Kind::Package | apps::Kind::Other => {}
    }
    let owned = apps::packages(pc, found, pm);
    let mut paths = apps::own_folders(pc, found, &owned);
    if owned.is_empty() || found.file.starts_with(&pc.home) {
        paths.push(found.file.clone()); // a program that somebody put there by hand
    }
    let mut later = apps::later_folders(pc, found, &owned);
    // the folders of browsers are called something else than their programs
    let words: HashSet<String> =
        [&found.id, &found.program, &found.window].into_iter().chain(&owned).filter(|w| !w.is_empty()).map(|w| w.to_lowercase()).collect();
    for also in browsers::find_all(pc).iter().filter(|b| !words.is_disjoint(&browsers::names(b))).map(|b| browser(pc, b, Pm::None)) {
        paths.extend(also.paths);
        later.extend(also.later);
    }
    later.extend(browsers::own_places(pc, &words));
    later.retain(|p| !paths.contains(p));
    entry(once(paths), owned, once(later))
}

/// Folders that belong to every app, in the home folder and in that of a Flatpak or Snap app.
fn shared(folder: &str) -> bool {
    static SHARED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(\.var/app/[^/]+/|snap/[^/]+/[^/]+/)?(\.?config|\.?cache|data|\.local|\.local/share|\.local/state|)$")
            .expect("a pattern that is tested")
    });
    SHARED.is_match(folder)
}

/// found: one of `browsers::find_all`. Its folders are named too, so that no other option takes something out of them.
pub fn browser(pc: &Pc, found: &Browser, pm: Pm) -> Kept {
    let named = || found.files.values().flatten();
    // a file or folder of its own is named by itself, if what it is in belongs to every app
    let whole = |p: &Pattern| Some(p.parent()).filter(|up| !shared(&up.text())).unwrap_or_else(|| p.clone());
    let edited = found.edits.values().flatten().map(|e| &e.pattern);
    let patterns: HashSet<Pattern> = found.profiles.iter().map(|p| Pattern::inside(pc, p)).chain(named().chain(edited).map(whole)).collect();
    let mut paths: BTreeSet<PathBuf> = patterns.iter().flat_map(|p| cleanup::find(pc, p)).filter(|p| *p != pc.home).collect();
    // and all of the folder that a sandbox has: its Trash and lists of files are in there too
    let sandboxes: Vec<PathBuf> = paths.iter().filter_map(|p| sandbox_of(pc, p)).collect();
    paths.extend(sandboxes);
    let paths: Vec<PathBuf> = paths.iter().filter(|p| !p.ancestors().skip(1).any(|up| paths.contains(up))).cloned().collect();
    let mut later: BTreeSet<PathBuf> = named().map(Pattern::firm).filter(|f| !shared(&f.to_string_lossy())).collect();
    // its cache has the same name as its profile, in the cache folder
    later.extend(paths.iter().filter_map(|p| cache_of(p.strip_prefix(&pc.home).ok()?)));
    let later = later.into_iter().map(|p| pc.home.join(p)).filter(|p| !p.ancestors().any(|up| paths.iter().any(|k| k == up))).collect();
    Kept { kind: Kind::Browser, id: found.id.clone(), name: found.name.clone(), paths, packages: apps::of_browser(pc, found, pm), later }
}

/// ".config/x" and ".x" have their cache in ".cache/x".
fn cache_of(name: &Path) -> Option<PathBuf> {
    let rest = match name.strip_prefix(".config") {
        Ok(rest) => rest,
        Err(_) if [".cache", ".local", ".var"].iter().any(|shared| name.starts_with(shared)) => return None,
        Err(_) => Path::new(OsStr::from_bytes(name.as_os_str().as_bytes().strip_prefix(b".")?)),
    };
    (rest != Path::new("")).then(|| Path::new(".cache").join(rest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::{Home, act, list};
    use crate::cleanup::{Choice, Programs, as_fix, delete, measure, on_disk, table_edit, targets};
    use crate::step::ended;
    use crate::{leftovers, sqlite, trash};
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    const BIG: [u8; 5000] = [b'x'; 5000];

    fn saved(home: &Home, paths: &[&str]) {
        save(&home.pc, &paths.iter().map(|p| folder(Path::new(p))).collect::<Vec<_>>()).unwrap();
    }

    /// The second version of an app must not take away what protects the first one.
    #[test]
    fn an_app_that_is_there_twice() {
        let app = |path: &str, packages: &[&str], later: &[&str]| Kept {
            kind: Kind::App,
            id: "org.example.Paint".into(),
            packages: packages.iter().map(|p| p.to_string()).collect(),
            later: later.iter().map(PathBuf::from).collect(),
            ..folder(Path::new(path))
        };
        let mut all = vec![app("/a", &["paint"], &["/c", "/b"]), folder(Path::new("/x"))];
        put(&mut all, app("/b", &[], &["/d"]));
        let both = Kept { paths: vec!["/a".into(), "/b".into()], ..app("/b", &["paint"], &["/c", "/d"]) };
        assert_eq!(all, [both, folder(Path::new("/x"))]);
        // the same letters, but another name
        let odd = |last: u8| folder(Path::new(OsStr::from_bytes(&[b'/', b'y', last])));
        let mut all = vec![odd(0xfe)];
        assert_eq!(odd(0xfe).id, odd(0xff).id);
        put(&mut all, odd(0xff));
        put(&mut all, odd(0xff));
        assert_eq!(all, [odd(0xfe), odd(0xff)]);
    }

    fn covers(home: &Home, path: &str) -> bool {
        guard(&home.pc).unwrap().covers(&home.path(path))
    }

    fn empty_trash(home: &Home) -> i32 {
        let fix = trash::fix(1);
        match list(&home.pc, &fix).0 {
            0 => act(&home.pc, &fix).0,
            code => code,
        }
    }

    /// What the admin helper reads.
    fn read_by_admin(home: &Home) -> Vec<u8> {
        let value = |c: u8| match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            _ => 63,
        };
        let three = |four: &[u8]| {
            let n = four.iter().fold(0u32, |n, c| n << 6 | u32::from(if *c == b'=' { 0 } else { value(*c) }));
            n.to_be_bytes()[1..4 - four.iter().filter(|c| **c == b'=').count()].to_vec()
        };
        for_admin(&home.pc).as_bytes().chunks(4).flat_map(three).collect()
    }

    // ---- the list ----

    #[test]
    fn a_new_list_instead_of_a_damaged_one() {
        for elsewhere in [false, true] {
            let home = Home::new();
            let damaged = if elsewhere { home.pc.config_home().join(names::OTHER_ID).join(NAME) } else { file(&home.pc) };
            fs::create_dir_all(damaged.parent().unwrap()).unwrap();
            fs::write(&damaged, "{broken").unwrap();
            assert_eq!(load(&home.pc), Err(Unreadable));
            start_over(&home.pc).unwrap();
            assert_eq!(load(&home.pc), Ok(vec![]));
            let kept = if elsewhere { damaged } else { damaged.with_file_name("never-touch.damaged.json") };
            assert_eq!(fs::read_to_string(kept).unwrap(), "{broken");
        }
    }

    #[test]
    fn written_and_read() {
        let home = Home::new();
        assert_eq!(load(&home.pc), Ok(vec![]));
        let odd = home.pc.home.join(OsStr::from_bytes(b"odd \xff\n name"));
        let gimp = Kept {
            kind: Kind::App,
            id: "gimp".into(),
            name: "GIMP".into(),
            paths: vec!["/a".into()],
            packages: vec!["gimp".into()],
            later: vec!["/b".into()],
        };
        let rows = vec![folder(&odd), gimp];
        save(&home.pc, &rows).unwrap();
        assert_eq!(load(&home.pc).unwrap(), rows);
        let file = file(&home.pc);
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(crate::pc::in_folder(file.parent().unwrap()), std::slice::from_ref(&file));
        // what isn't text stands as half a letter
        assert!(fs::read_to_string(file).unwrap().contains(r"odd \udcff\n name"));
        assert!(guard(&home.pc).unwrap().covers(&odd.join("x")));
    }

    #[test]
    fn a_damaged_list_is_never_an_empty_one() {
        let home = Home::new();
        let row = |change: &str, to: Value| {
            let mut row = json!({"kind": "folder", "id": "/a", "name": "/a", "paths": ["/a"], "packages": []});
            row[change] = to;
            json!({"never touch": [row]}).to_string()
        };
        assert!({
            home.damage();
            fs::write(file(&home.pc), row("name", json!("fine"))).unwrap();
            load(&home.pc).is_ok()
        });
        let changed = [
            row("paths", json!(["a"])),
            row("paths", json!([3])),
            row("kind", json!("x")),
            row("packages", Value::Null),
            row("name", json!(1)),
            row("later", json!(["a"])),
        ];
        let deep = format!("{{\"never touch\": {}", "[".repeat(200_000));
        let plain = ["", "{", "[]", "{}", r#"{"never touch": 3}"#, r#"{"never touch": {}}"#, r#"{"never touch": ""}"#, &deep];
        for bad in plain.into_iter().map(String::from).chain(changed) {
            fs::write(file(&home.pc), &bad).unwrap();
            assert_eq!(load(&home.pc), Err(Unreadable), "{}", &bad[..bad.len().min(80)]);
            assert_eq!(for_admin(&home.pc), "?");
        }
    }

    /// Until there is a new one.
    #[test]
    fn a_list_under_the_other_name_is_in_force() {
        let home = Home::new();
        let old = home.put(".config/linux-janitor/never-touch.json", "");
        saved(&home, &["/a"]);
        fs::rename(file(&home.pc), &old).unwrap();
        assert_eq!(load(&home.pc).unwrap(), [folder(Path::new("/a"))]);
        let elsewhere = home.pc.clone().with_env("XDG_CONFIG_HOME", home.path("conf"));
        assert_eq!(load(&elsewhere).unwrap(), [folder(Path::new("/a"))]);
        fs::write(&old, "{").unwrap();
        assert_eq!(load(&home.pc), Err(Unreadable));
        saved(&home, &["/b"]);
        assert_eq!(load(&home.pc).unwrap(), [folder(Path::new("/b"))]);
        assert_eq!(load(&elsewhere).unwrap(), [folder(Path::new("/b"))]);
    }

    #[test]
    fn what_it_covers() {
        let home = Home::new();
        home.keep(&["a/b"]);
        let g = guard(&home.pc).unwrap();
        for (path, covered, holding) in [
            ("a/b", true, false),
            ("a/b/c", true, false),
            ("a/bc", false, false),
            ("a", false, true),
            ("", false, true),
            ("c", false, false),
            ("x/../a/b", true, false),
        ] {
            assert_eq!((g.covers(&home.path(path)), g.holds(&home.path(path))), (covered, holding), "{path}");
        }
        saved(&home, &["/"]);
        assert!(covers(&home, "") && guard(&home.pc).unwrap().covers(Path::new("/")));
    }

    #[test]
    fn behind_a_link() {
        let home = Home::new();
        fs::create_dir(home.path("real")).unwrap();
        symlink("real", home.path("link")).unwrap();
        home.keep(&["link"]);
        assert!(covers(&home, "real/x"));
        // a home folder that is a link itself, as on some systems
        let way = home.pc.path("/way");
        symlink(&home.pc.home, &way).unwrap();
        let mut pc = home.pc.clone();
        pc.home = way.clone();
        assert!(guard(&pc).unwrap().covers(&way.join("real/x")));
    }

    #[test]
    fn a_list_on_a_disk_that_isnt_there() {
        let home = Home::new();
        let file = file(&home.pc);
        let folder = file.parent().unwrap();
        fs::create_dir_all(folder).unwrap();
        let nowhere = home.pc.path("/nowhere"); // of the made-up PC: a real one can have a folder with any name
        symlink(nowhere.join("list.json"), &file).unwrap();
        assert_eq!(for_admin(&home.pc), "?");
        fs::remove_file(&file).unwrap();
        fs::remove_dir(folder).unwrap();
        symlink(&nowhere, folder).unwrap();
        assert_eq!(for_admin(&home.pc), "?");
        fs::remove_file(folder).unwrap();
        assert_eq!(for_admin(&home.pc), "-");
    }

    #[test]
    fn the_same_folder_in_two_places() {
        let home = Home::new();
        let rows = format!(
            "1 0 8:1 / / rw - ext4 a rw\n5 1 8:9 / /store rw - ext4 hidden rw\n2 1 8:2 / /store rw - ext4 b rw\n3 1 8:2 /deep/cache {}/.cache rw - ext4 b rw\n4 1 8:3 / /other rw - ext4 c rw\n",
            home.pc.home.display()
        );
        home.pc.put("/proc/self/mountinfo", rows);
        for (listed, path, stays) in [
            ("/store/deep/cache/foo", ".cache/foo", true),
            ("/store/deep/cache/foo", ".cache/foot", false),
            ("/store/deep", ".cache/foo", true),
            ("/other/x", ".cache/foo", false),
        ] {
            saved(&home, &[listed]);
            assert_eq!(covers(&home, path), stays, "{listed} {path}");
        }
        home.keep(&[".cache/foo"]);
        assert!(guard(&home.pc).unwrap().covers(Path::new("/store/deep/cache/foo/x")));
    }

    #[test]
    fn a_link_on_the_way() {
        let home = Home::new();
        let disk = home.pc.path("/disk");
        fs::create_dir_all(disk.join("share")).unwrap();
        fs::create_dir(home.path(".local")).unwrap();
        symlink(disk.join("share"), home.path(".local/share")).unwrap();
        let stays = home.put(".local/share/Trash/files/a", BIG);
        save(&home.pc, &[folder(&disk)]).unwrap();
        assert_eq!(empty_trash(&home), ended::KEPT);
        assert!(stays.exists());
    }

    // ---- every place in the app that deletes files ----

    #[test]
    fn the_list_counts_only_what_goes() {
        let home = Home::new();
        let goes = home.put(".cache/winetricks/a", BIG);
        home.put(".cache/winetricks/mine/b", BIG);
        home.keep(&[".cache/winetricks/mine"]);
        let choice = home.choice("wine");
        let size = on_disk(&cleanup::Stat::of(&goes).unwrap());
        let shown = list(&home.pc, &as_fix(&home.pc, &choice, 0, None).unwrap());
        assert_eq!(shown, (0, vec![format!("~/.cache/winetricks  {}", crate::text::human(size))]));
        assert_eq!(measure(&home.pc, &choice, &Programs::now(&home.pc)).unwrap(), Some(size));
    }

    #[test]
    fn nothing_in_a_kept_folder_is_listed_or_deleted() {
        let home = Home::new();
        let (stays, goes) = (home.put(".cache/thumbnails/large/a", BIG), home.put(".cache/thumbnails/small/b", BIG));
        home.keep(&[".cache/thumbnails/large"]);
        let (code, shown, said) = home.tick("thumbnails");
        assert_eq!(code, 0);
        assert!(!shown.iter().chain(&said).any(|line| line.contains("large")));
        assert!(stays.exists() && !goes.exists());
    }

    #[test]
    fn a_folder_that_holds_one() {
        let home = Home::new();
        let (stays, goes) = (home.put(".cache/wine/keep/a", BIG), home.put(".cache/wine/b", BIG));
        home.keep(&[".cache/wine/keep"]);
        let (code, _, said) = home.tick("wine");
        assert_eq!(code, ended::PARTLY);
        assert!(said.join(" ").contains("never-touch"));
        assert!(stays.exists() && !goes.exists());
    }

    #[test]
    fn app_caches_go_as_a_whole_or_not_at_all() {
        let mut home = Home::new();
        let (stays, whole, goes) = (home.put(".cache/one/deep/a", BIG), home.put(".cache/one/b", BIG), home.put(".cache/two/a", BIG));
        home.later();
        home.keep(&[".cache/one/deep"]);
        assert_eq!(home.tick("cache").0, 0);
        assert!(stays.exists() && whole.exists() && !goes.exists());
    }

    #[test]
    fn added_after_the_list_was_shown() {
        let home = Home::new();
        let path = home.put(".cache/wine/a", BIG);
        let fix = as_fix(&home.pc, &home.choice("wine"), 0, None).unwrap();
        assert_eq!(list(&home.pc, &fix).0, 0);
        home.keep(&[".cache/wine"]);
        assert_eq!(act(&home.pc, &fix).0, ended::KEPT);
        assert!(path.exists());
        assert_eq!(list(&home.pc, &fix), (0, vec![]));
    }

    #[test]
    fn a_damaged_list_stops_all() {
        let home = Home::new();
        let (path, thrown) = (home.put(".cache/wine/a", BIG), home.put(".local/share/Trash/files/a", BIG));
        home.put(".var/app/org.example.Old/data/x", BIG);
        let wine = home.choice("wine");
        let fix = as_fix(&home.pc, &wine, 0, None).unwrap();
        assert_eq!(list(&home.pc, &fix).0, 0);
        home.damage();
        assert_eq!(targets(&home.pc, &wine), Err(Unreadable));
        assert_eq!(act(&home.pc, &fix).0, ended::KEPT);
        let mut said = vec![];
        assert_eq!(delete(&home.pc, std::slice::from_ref(&path), 0.0, &mut said), ended::KEPT);
        assert!(said[0].contains("can't be read"));
        assert_eq!(empty_trash(&home), ended::KEPT);
        assert!(path.exists() && thrown.exists());
        assert!(crate::privacy::options(&home.pc).is_err() && leftovers::fixes(&home.pc, &Programs::now(&home.pc)).is_err());
    }

    #[test]
    fn a_part_of_a_file() {
        let home = Home::new();
        let path = home.path("data.db");
        sqlite::make(&path, "CREATE TABLE t (a); INSERT INTO t VALUES (1)");
        let edit = table_edit("data.db".into(), |n| format!("{n} rows"), &[("t", "")], &[("t", "DELETE FROM t")]);
        let choice = Choice { id: "x".into(), edits: vec![edit], ..Choice::default() };
        let fix = as_fix(&home.pc, &choice, 0, None).unwrap();
        assert_eq!(list(&home.pc, &fix).0, 0);
        home.keep(&["data.db"]);
        assert_eq!(act(&home.pc, &fix).0, ended::KEPT);
        assert_eq!(sqlite::answer(&path, "SELECT count(*) FROM t"), "1");
        assert!(cleanup::parts(&home.pc, &choice).unwrap().is_empty());
    }

    #[test]
    fn the_trash() {
        let home = Home::new();
        let (stays, goes) = (home.put(".local/share/Trash/files/a/deep/x", BIG), home.put(".local/share/Trash/files/b", BIG));
        home.keep(&[".local/share/Trash/files/a/deep"]);
        assert_eq!(empty_trash(&home), ended::PARTLY);
        assert!(stays.exists() && !goes.exists());
        home.keep(&[".local/share/Trash"]);
        home.put(".local/share/Trash/files/b", BIG);
        empty_trash(&home);
        assert!(goes.exists());
    }

    // ---- entries ----

    fn entry(home: &Home, name: &str) -> Kept {
        app(&home.pc, &apps::installed(&home.pc).into_iter().find(|a| a.name == name).expect(name), Pm::Dnf)
    }

    fn firefox(home: &Home, root: &str) {
        home.put(&format!("{root}/abc.default/prefs.js"), "");
        home.put(&format!("{root}/profiles.ini"), "[Profile0]\nPath=abc.default\n");
    }

    fn brave(home: &Home) {
        home.put(".config/BraveSoftware/Brave-Browser/Local State", r#"{"profile": {"info_cache": {}}}"#);
        home.put(".config/BraveSoftware/Brave-Browser/Default/Preferences", "{}");
    }

    fn found(home: &Home, id: &str) -> Kept {
        browser(&home.pc, &browsers::find_all(&home.pc).into_iter().find(|b| b.id == id).expect(id), Pm::None)
    }

    /// A list as builds before 2026-12-23 wrote it: the same, but it doesn't say which form it has.
    fn earlier(home: &Home, rows: &[Kept]) {
        save(&home.pc, rows).unwrap();
        let mut data: Value = serde_json::from_slice(&fs::read(file(&home.pc)).unwrap()).unwrap();
        data.as_object_mut().unwrap().remove("form").unwrap();
        fs::write(file(&home.pc), data.to_string()).unwrap();
    }

    #[test]
    fn an_app_takes_its_folders_and_its_package_along() {
        let mut home = Home::new();
        home.desktop("org.example.Paint", "Name=Paint\nExec=paint-bin\nStartupWMClass=PaintApp");
        home.desktop("org.example.Flat", "Name=Flat\nExec=x\nX-Flatpak=org.example.Flat");
        for path in [".config/PaintApp/x", ".cache/paint-bin/x", ".local/share/other/x", ".paint/x"] {
            home.put(path, "");
        }
        home.pc = home.pc.clone().programs(&[("rpm", 0, "paint-package")]);
        let kept = entry(&home, "Paint");
        let folders = [".cache/paint-bin", ".config/PaintApp", ".paint"].map(|p| home.path(p));
        assert_eq!((kept.paths.iter().collect::<BTreeSet<_>>(), &kept.packages[..]), (folders.iter().collect(), &["paint-package".to_string()][..]));
        let flat = entry(&home, "Flat");
        assert_eq!((flat.paths, flat.packages), (vec![home.path(".var/app/org.example.Flat")], vec![]));
    }

    #[test]
    fn the_package_of_the_program_counts_too() {
        let mut home = Home::new();
        home.desktop("vim", "Name=Vim\nExec=env X=1 vim %F");
        let own = home.put(".local/share/applications/vim.desktop", "[Desktop Entry]\nType=Application\nName=Vim\nExec=vim\n");
        let program = home.pc.put("/bin-of-test/vim", "");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        home.pc = home.pc.clone().with_env("PATH", program.parent().unwrap()).answers(move |cmd| {
            let last = cmd.last()?;
            Some(match last {
                l if *l == program.to_str()? => (0, "vim".into()),
                l if l.ends_with("usr/share/applications/vim.desktop") => (0, "vim-common".into()),
                _ => (1, String::new()),
            })
        });
        let vim = apps::installed(&home.pc).into_iter().find(|a| a.name == "Vim").unwrap();
        let kept = app(&home.pc, &vim, Pm::Pacman);
        assert_eq!(kept.packages.iter().map(String::as_str).collect::<BTreeSet<_>>(), BTreeSet::from(["vim", "vim-common"]));
        assert!(kept.paths.contains(&own));
    }

    #[test]
    fn folders_that_come_later() {
        let home = Home::new();
        home.desktop("paintx", "Name=Paint X\nExec=paintx\nStartupWMClass=PaintX");
        home.put(".config/paintx/a", "");
        save(&home.pc, &[entry(&home, "Paint X")]).unwrap();
        assert_eq!(load(&home.pc).unwrap()[0].paths[0], home.path(".config/paintx"));
        for (path, stays) in [(".cache/paintx/a", true), (".cache/PaintX/a", true), (".cache/other", false), (".cache", false)] {
            assert_eq!(covers(&home, path), stays, "{path}");
        }
        let told = String::from_utf8(read_by_admin(&home)).unwrap();
        assert!(told.contains(".config/paintx\0") && told.starts_with('f') && !told.contains(".cache"), "{told}");
        firefox(&home, ".mozilla/firefox");
        save(&home.pc, &[found(&home, "firefox")]).unwrap();
        assert!(covers(&home, ".cache/mozilla/firefox/abc.default/cache2/x"));
        assert!(!covers(&home, ".cache/x") && !covers(&home, ".config/x"));
    }

    #[test]
    fn a_browser_on_the_list() {
        let home = Home::new();
        firefox(&home, ".mozilla/firefox");
        for path in ["places.sqlite", "sessionstore-backups/x", "cookies.sqlite"] {
            home.put(&format!(".mozilla/firefox/abc.default/{path}"), "");
        }
        home.put(".cache/mozilla/firefox/abc.default/cache2/x", "");
        home.put(".cache/other/x", "");
        let kept = found(&home, "firefox");
        let g = Guard { paths: kept.paths.iter().cloned().collect(), ..Guard::default() };
        assert!(g.covers(&home.path(".mozilla/firefox/abc.default/cookies.sqlite")), "{:?}", kept.paths);
        assert!(g.covers(&home.path(".cache/mozilla/firefox/abc.default/cache2/x")));
        assert!(!g.covers(&home.path(".cache/other")) && !g.covers(&home.path(".cache")));
        let offered = || browsers::options(&home.pc).unwrap().iter().any(|o| o.app == "Firefox");
        assert!(offered());
        save(&home.pc, &[kept]).unwrap();
        assert!(!offered());
    }

    /// All apps of the menu are offered there, and a browser keeps its files in folders with other names.
    #[test]
    fn a_browser_that_was_added_as_an_app() {
        let home = Home::new();
        home.desktop("firefox", "Name=Firefox\nExec=firefox %u");
        home.desktop("brave-browser", "Name=Brave\nExec=/usr/bin/brave-browser-stable");
        home.desktop("paint", "Name=Paint\nExec=paint");
        firefox(&home, ".mozilla/firefox");
        home.put(".mozilla/firefox/abc.default/logins.json", BIG);
        brave(&home);
        let password = home.put(".config/BraveSoftware/Brave-Browser/Default/Login Data", BIG);
        let offered = || {
            let now = Programs::now(&home.pc);
            let all = browsers::options(&home.pc).unwrap();
            let names: BTreeSet<String> = all.into_iter().filter(|o| measure(&home.pc, o, &now).unwrap().is_some()).map(|o| o.app).collect();
            names.into_iter().collect::<Vec<_>>().join(" ")
        };
        let [fox, lion, paint] = ["Firefox", "Brave", "Paint"].map(|name| entry(&home, name));
        assert_eq!(offered(), "Brave Firefox");
        assert!(fox.paths.iter().any(|p| p.starts_with(home.path(".mozilla/firefox")))); // the page shows it
        save(&home.pc, &[paint, fox]).unwrap();
        assert_eq!(offered(), "Brave");
        assert!(covers(&home, ".mozilla/firefox/abc.default/logins.json") && !guard(&home.pc).unwrap().covers(&password));
        assert!(covers(&home, ".mozilla/firefox/new.profile/logins.json")); // one that comes later
        // one that is written down without these folders
        earlier(&home, &[Kept { paths: vec![], packages: vec!["brave-browser".into()], later: vec![], ..lion }]);
        assert_eq!(offered(), "Firefox");
        assert!(guard(&home.pc).unwrap().covers(&password));
        let root = home.path(".config/BraveSoftware/Brave-Browser");
        assert!(String::from_utf8(read_by_admin(&home)).unwrap().contains(root.to_str().unwrap()));
        // the Flatpak has a folder of its own, and the package is something else
        let flat = home.path(".var/app/org.mozilla.firefox");
        let row =
            Kept { kind: Kind::App, id: "org.mozilla.firefox".into(), name: "Firefox".into(), paths: vec![flat], packages: vec![], later: vec![] };
        save(&home.pc, &[row]).unwrap();
        assert_eq!(offered(), "Brave Firefox");
    }

    #[test]
    fn browsers_with_other_names_in_the_menu() {
        let home = Home::new();
        let foxes = [
            ("mullvad-browser", ".mullvad/mullvadbrowser"),
            ("firefox-trunk", ".mozilla/firefox-trunk"),
            ("firefox", ".mozilla/firefox"),
            ("zen-browser", ".zen"),
            ("torbrowser", ".tor project/firefox"),
            ("librewolf", ".librewolf"),
        ];
        let others = [("thorium-browser", ".config/thorium"), ("chromium-browser", ".config/chromium"), ("microsoft-edge", ".config/microsoft-edge")];
        foxes.iter().for_each(|(_, folder)| firefox(&home, folder));
        for (_, folder) in others {
            home.put(&format!("{folder}/Local State"), r#"{"profile": {"info_cache": {}}}"#);
            home.put(&format!("{folder}/Default/Preferences"), "{}");
        }
        let all: Vec<(&str, &str)> = foxes.into_iter().chain(others).collect();
        all.iter().for_each(|(id, _)| home.desktop(id, &format!("Name={id}\nExec=/usr/bin/{id}")));
        for (id, folder) in all {
            save(&home.pc, &[entry(&home, id)]).unwrap();
            let g = guard(&home.pc).unwrap();
            let covered: BTreeSet<String> = browsers::find_all(&home.pc).into_iter().filter(|b| g.covers(&b.profiles[0])).map(|b| b.id).collect();
            assert_eq!(covered.len(), 1, "{id}: {covered:?}");
            assert!(g.covers(&home.path(folder)), "{id}");
        }
    }

    #[test]
    fn a_browser_that_was_never_started() {
        let home = Home::new();
        home.desktop("firefox", "Name=Firefox\nExec=firefox");
        home.desktop("brave-browser", "Name=Brave\nExec=brave-browser-stable");
        save(&home.pc, &["Firefox", "Brave"].map(|name| entry(&home, name))).unwrap();
        for path in [
            ".mozilla/firefox/new.default/logins.json",
            ".config/mozilla/firefox/new.default/logins.json",
            ".config/BraveSoftware/Brave-Browser/Default/Login Data",
        ] {
            home.put(path, "");
            assert!(covers(&home, path), "{path}");
        }
        // and its profile can be in any folder
        home.put(".mozilla/firefox/profiles.ini", format!("[Profile0]\nIsRelative=0\nPath={}/elsewhere/mine\n", home.pc.home.display()));
        home.put("elsewhere/mine/prefs.js", "");
        home.put("elsewhere/mine/logins.json", "");
        assert!(browsers::options(&home.pc).unwrap().is_empty());
    }

    /// It is asked for every file that could go, so it must not search for browsers each time.
    #[test]
    fn asking_the_list_is_quick() {
        let home = Home::new();
        home.desktop("brave-browser", "Name=Brave\nExec=brave-browser-stable");
        brave(&home);
        earlier(&home, &[Kept { paths: vec![], later: vec![], ..entry(&home, "Brave") }]);
        let before = guard(&home.pc).unwrap().paths;
        assert!(before.contains(&home.path(".config/BraveSoftware/Brave-Browser")));
        fs::rename(home.path(".config/BraveSoftware"), home.path("away")).unwrap(); // a new search would find nothing
        assert_eq!(guard(&home.pc).unwrap().paths, before);
    }

    /// The schedule compares it, and asks to be saved again when it is another one.
    #[test]
    fn what_the_admin_helper_gets_stays_the_same() {
        let home = Home::new();
        home.desktop("firefox", "Name=Firefox\nExec=firefox");
        firefox(&home, ".mozilla/firefox");
        save(&home.pc, &[entry(&home, "Firefox")]).unwrap();
        let before = for_admin(&home.pc);
        home.put(".mozilla/firefox/second.default/prefs.js", "");
        home.put(".cache/mozilla/firefox/second.default/cache2/x", "");
        assert_eq!(for_admin(&home.pc), before);
    }

    #[test]
    fn a_browser_in_a_sandbox_keeps_its_whole_folder() {
        let home = Home::new();
        firefox(&home, ".var/app/org.mozilla.firefox/.mozilla/firefox");
        firefox(&home, "snap/firefox/common/.mozilla/firefox");
        let document = home.put(".var/app/org.mozilla.firefox/data/Trash/files/letter.pdf", BIG);
        home.put(".var/app/org.mozilla.firefox/data/Trash/info/letter.pdf.trashinfo", "");
        let kept = found(&home, "firefox");
        save(&home.pc, std::slice::from_ref(&kept)).unwrap();
        for path in ["data/recently-used.xbel", "cache/fontconfig/x"] {
            assert!(covers(&home, &format!(".var/app/org.mozilla.firefox/{path}")), "{path}");
        }
        assert!(covers(&home, "snap/firefox/12/.cache/x") && covers(&home, "snap/firefox/current"));
        assert!(!covers(&home, ".var/app/org.example.Other/cache/x") && !covers(&home, "snap/other/1/.cache/x"));
        home.tick("app-trash");
        assert!(document.exists());
        let profile = home.path(".var/app/org.mozilla.firefox/.mozilla/firefox/abc.default");
        earlier(&home, &[Kept { paths: vec![profile], later: vec![], ..kept }]);
        assert!(guard(&home.pc).unwrap().covers(&document));
    }
}
