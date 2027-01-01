// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Uninstalling an app: a package, a Flatpak app or a Snap app, and what it leaves in the home folder.
//!
//! The packages that go with it are worked out by the admin helper, which shows its list first and refuses what the system needs.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use crate::apps::{self, App, Kind};
use crate::browsers;
use crate::cleanup::{Group, Id, Programs, Stat, delete, names_of, on_disk, only_copy, shown, walk};
use crate::files::{mounted_in, real_path};
use crate::keep::{self, Guard, Unreadable};
use crate::leftovers::{self, Unknown};
use crate::odd;
use crate::pc::{Emit, Pc};
use crate::preview::size;
use crate::sandboxes::Masks;
use crate::startup;
use crate::step::{Fix, ended, job, worked};
use crate::system::{Pm, System};
use crate::text::clean_line;
use crate::tr;

/// Folders with such a name belong to every app, whatever this one is called.
static EVERYBODY: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    let names = "applications autostart autostart-scripts backgrounds bin color-schemes dbus-1 dconf desktop environment.d flatpak fontconfig \
        fonts gnome gnupg gtk-2.0 gtk-3.0 gtk-4.0 gvfs-metadata home icons kde kde.org keyrings local menus mesa_shader_cache mime pki \
        evolution akonadi kwalletd baloo mozilla qtproject.conf autosave plasma pulse qt recently-used share sounds ssh ssl state systemd \
        themes thumbnails tracker3 trash user-dirs var wallpapers xdg";
    names.split_whitespace().chain([crate::names::ID, crate::names::OTHER_ID]).collect()
});
/// Names of apps, but also of other things: the folder ~/.todo or ~/.calendar has nothing to do with the app that is called so.
static EVERYDAY: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    let names = "backups books browser calculator calendar camera characters chat clocks contacts disks documents downloads editor extensions \
        files games help image-viewer imageviewer launcher logs mail manager maps messages music news notes passwords photos player podcasts \
        app client code daemon gui main sms recorder scanner software store studio tasks terminal text-editor texteditor todo tools videos \
        viewer weather web";
    names.split_whitespace().collect()
});
/// Packages with the app's name in front that have no settings of their own.
static PASSIVE: LazyLock<Regex> = LazyLock::new(|| {
    let ends =
        "docs?|data|help|manual|lang.*|locales?.*|l10n.*|i18n.*|icons?.*|themes?.*|fonts?.*|devices|udev.*|rules|filesystem|dbg(sym)?|debuginfo";
    Regex::new(&format!("-({ends})(-|$)")).expect("a pattern that is tested")
});
/// These use the folder of another program as well.
const SHARED: [(&str, &str); 4] = [("betterbird", "thunderbird"), ("thunderbird", "betterbird"), ("nvim", "neovim"), ("neovim", "nvim")];

/// This package is always there: when it isn't found, no answer counts.
fn control(pm: Pm) -> Option<&'static str> {
    match pm {
        Pm::Dnf | Pm::Zypper => Some("rpm"),
        Pm::Apt => Some("dpkg"),
        Pm::Pacman => Some("pacman"),
        Pm::None => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Never `Other`.
    pub kind: Kind,
    /// The package, the Flatpak ID or the snap's name.
    pub key: String,
    pub name: String,
    /// Other entries in the menu that belong to it.
    pub more: Vec<String>,
    pub version: String,
    pub size: u64,
    /// The option that makes flatpak look in the right place.
    pub place: String,
    /// The Flatpak app with its branch.
    pub branch: String,
    pub apps: Vec<App>,
    /// Why it can't be uninstalled here.
    pub stays: Option<String>,
    /// A Snap app without a sandbox, which writes to the same folders as any package.
    pub classic: bool,
    /// A snap for its makers, which has a sandbox that only writes down what it would forbid.
    pub devmode: bool,
    /// Its updates are held back. Only known of Flatpak and Snap apps.
    pub held: bool,
}

impl Item {
    pub fn new(kind: Kind, key: &str, name: String) -> Item {
        let (more, version, place, branch, apps) = Default::default();
        Item { kind, key: key.into(), name, more, version, size: 0, place, branch, apps, stays: None, classic: false, devmode: false, held: false }
    }
}

/// What is left of an app. In this order they are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum What {
    Entry,
    Cache,
    Data,
}

impl What {
    pub fn words(self) -> String {
        match self {
            What::Entry => tr!("Entry in the menu or at the start"),
            What::Cache => tr!("Cache"),
            What::Data => tr!("Settings and data"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Left {
    pub path: PathBuf,
    pub what: What,
    pub size: u64,
    /// Which file or folder it is, whatever its name leads to later.
    pub file: Id,
}

// ---------- what is installed ---------------------------------------------------

fn table<const N: usize>(text: &str) -> impl Iterator<Item = [&str; N]> {
    text.lines().filter_map(|line| line.split('\t').collect::<Vec<_>>().try_into().ok())
}

/// Version and size of these packages. Those that aren't installed are missing.
fn info(pc: &Pc, pm: Pm, names: &[&str]) -> HashMap<String, (String, u64)> {
    static FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^(\S.*?)\s+: (.*)$").expect("a pattern that is tested"));
    static EPOCH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+:").expect("a pattern that is tested"));
    if names.is_empty() {
        return HashMap::new();
    }
    let ask = |cmd: &[&str]| pc.run(cmd.iter().chain(names)).1;
    let rows: Vec<(String, String, u64)> = match pm {
        Pm::Dnf | Pm::Zypper => {
            // the usual tag for the size is missing where it is 4 GB or more. A package without a size is there all the same
            let out = ask(&["rpm", "-q", "--qf", "%{NAME}\t%{VERSION}\t%{LONGSIZE}\n"]);
            table(&out).map(|[name, version, size]| (name.into(), version.into(), size.parse().unwrap_or(0))).collect()
        }
        Pm::Apt => {
            let out = ask(&["dpkg-query", "-W", "-f", "${Package}\t${Version}\t${Installed-Size}\t${db:Status-Abbrev}\n"]);
            // "n": not installed, "c": only its settings are left. Anything else can still have its program, such as after a script that failed
            let there = table(&out).filter(|[_, _, _, state]| state.chars().nth(1).is_some_and(|state| state != 'n' && state != 'c'));
            let kilobytes = |size: &str| if size.is_empty() { Some(0) } else { size.parse::<u64>().ok() };
            there.filter_map(|[name, version, size, _]| Some((name.into(), version.into(), kilobytes(size)?.saturating_mul(1024)))).collect()
        }
        Pm::Pacman => {
            let out = ask(&["pacman", "-Qi"]);
            let block = |text: &str| {
                let fields: HashMap<String, String> = FIELD.captures_iter(text).map(|m| (m[1].to_string(), m[2].to_string())).collect();
                let get = |name: &str| fields.get(name).cloned();
                Some((get("Name")?, get("Version").unwrap_or_default(), get("Installed Size").and_then(|s| size(&s)).unwrap_or(0)))
            };
            out.split("\n\n").filter_map(block).collect()
        }
        Pm::None => vec![],
    };
    let mut found: HashMap<String, (String, u64)> = HashMap::new();
    for (name, version, size) in rows {
        let row = found.entry(name).or_default();
        // the same package can be there for two kinds of processors
        *row = (EPOCH.replace(&version, "").into_owned(), row.1.saturating_add(size));
    }
    found
}

/// The apps in the menu that came as a package.
fn packaged(pc: &Pc, pm: Pm) -> Vec<Item> {
    if control(pm).is_none() {
        return vec![];
    }
    let sandboxed = [apps::FLATPAKS, apps::SNAPS].map(|p| pc.path(p).join("applications"));
    let mut listed: BTreeMap<String, App> = BTreeMap::new();
    for folder in apps::folders(pc).into_iter().filter(|f| !f.starts_with(&pc.home) && !sandboxed.contains(f)) {
        for app in apps::entries_in(&folder).iter().filter_map(|file| apps::read(pc, file, &folder)).filter(|a| a.kind == Kind::Other) {
            listed.entry(app.id.clone()).or_insert(app);
        }
    }
    let files: Vec<PathBuf> = listed.values().map(|a| a.file.clone()).collect();
    let owner = apps::packages_of(pc, &files, pm);
    let mut groups: BTreeMap<&str, Vec<App>> = BTreeMap::new();
    for app in listed.into_values() {
        if let Some(package) = owner.get(&app.file) {
            groups.entry(package).or_default().push(app);
        }
    }
    let mut known = info(pc, pm, &groups.keys().copied().collect::<Vec<_>>());
    let mut found = vec![];
    for (package, mut mine) in groups {
        let Some((version, size)) = known.remove(package) else { continue };
        // the entry that is called like the package, or else the one with the shortest name
        let own = package.to_lowercase();
        let other = |a: &App| ![a.id.to_lowercase(), a.program.to_lowercase()].contains(&own) || a.name.contains("--");
        mine.sort_by_cached_key(|a| (other(a), a.id.chars().count(), a.name.clone()));
        let mut names: Vec<String> = vec![];
        for app in &mine {
            if !names.contains(&app.name) {
                names.push(app.name.clone());
            }
        }
        if names.is_empty() {
            continue;
        }
        found.push(Item { version, size, apps: mine, more: names.split_off(1), ..Item::new(Kind::Package, package, names.remove(0)) });
    }
    found
}

fn flatpaks(pc: &Pc) -> Vec<Item> {
    if !pc.have("flatpak") {
        return vec![];
    }
    let (mut found, masks) = (vec![], Masks::read(pc));
    let cmd = ["flatpak", "list", "--app", "--columns=installation,ref,name,version,size"];
    let refs = |out: &str| out.is_empty() || out.lines().any(|line| line.split('\t').nth(1).is_some_and(|branch| branch.matches('/').count() == 2));
    let out = odd::ask(pc, &["INSTALLED APPS"], 60.0, &cmd, |out| refs(out).then(|| out.to_string())).unwrap_or_default();
    for line in out.lines() {
        let mut row = line.split('\t');
        let [place, branch, name, version, big] = std::array::from_fn(|_| row.next().unwrap_or_default());
        let id = branch.split('/').next().unwrap_or_default();
        if branch.matches('/').count() != 2 || !leftovers::is_app_id(id) {
            continue;
        }
        let place = match place {
            "user" => "--user".into(),
            "system" => "--system".into(),
            other => format!("--installation={other}"),
        };
        let name = Some(clean_line(name)).filter(|n| !n.is_empty()).unwrap_or_else(|| id.into());
        let size = size(&big.replace('\u{a0}', " ")).unwrap_or(0);
        let held = masks.hold(&place, branch);
        found.push(Item { version: version.into(), size, held, place, branch: branch.into(), ..Item::new(Kind::Flatpak, id, name) });
    }
    found
}

/// What "snap list" says. None: it didn't answer.
pub fn snap_list(pc: &Pc) -> Option<String> {
    // where each column stands, because the notes are only found as the last one
    let head = |out: &str| {
        let words: Vec<&str> = out.lines().next().unwrap_or_default().split_whitespace().collect();
        out.is_empty() || words.starts_with(&["Name", "Version", "Rev"]) && words.last() == Some(&"Notes")
    };
    odd::ask(pc, &["INSTALLED APPS"], 60.0, &["snap", "list"], |out| head(out).then(|| out.to_string()))
}

/// text: the answer of "snap list", if somebody has asked already.
pub fn snaps(pc: &Pc, text: Option<String>) -> Vec<Item> {
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A[a-z0-9][a-z0-9-]*(_[a-z0-9]+)?\z").expect("a pattern that is tested"));
    const NO_APPS: [&str; 7] = ["base", "core", "snapd", "kernel", "gadget", "os", "disabled"];
    if !pc.have("snap") {
        return vec![];
    }
    let text = text.or_else(|| snap_list(pc)).unwrap_or_default();
    // backwards, so that the first one wins
    let entries: HashMap<String, String> = apps::installed(pc).into_iter().rev().filter(|a| a.kind == Kind::Snap).map(|a| (a.key, a.name)).collect();
    let mut found = vec![];
    for line in text.lines().skip(1) {
        let row: Vec<&str> = line.split_whitespace().collect();
        let [key, version, revision, .., notes] = row[..] else { continue };
        let notes: Vec<&str> = notes.split(',').collect();
        if notes.iter().any(|n| NO_APPS.contains(n)) || !NAME.is_match(key) {
            continue;
        }
        let size = pc.path(format!("/var/lib/snapd/snaps/{key}_{revision}.snap")).metadata().map_or(0, |m| m.len());
        let name = entries.get(key).cloned().unwrap_or_else(|| key.into());
        let [classic, devmode, held] = ["classic", "devmode", "held"].map(|note| notes.contains(&note));
        found.push(Item { version: version.into(), size, classic, devmode, held, ..Item::new(Kind::Snap, key, name) });
    }
    found
}

/// Every app that can be uninstalled, by name.
pub fn items(pc: &Pc, system: &System) -> Vec<Item> {
    let (never, unread) = match keep::guard(pc) {
        Ok(never) => (never, None),
        Err(Unreadable) => (Guard::default(), Some(tr!("your never-touch list can't be read"))),
    };
    let reason = |item: &Item| {
        let own = match item.kind {
            Kind::Flatpak => Some(".var/app"),
            Kind::Snap => Some("snap"),
            Kind::Package | Kind::Other => None,
        };
        let listed = item.kind != Kind::Flatpak && never.packages.contains(&item.key)
            || own.is_some_and(|folder| never.near(&pc.home.join(folder).join(&item.key)));
        unread.clone().or_else(|| listed.then(keep::stays))
    };
    let mut found: Vec<Item> = packaged(pc, system.pm).into_iter().chain(flatpaks(pc)).chain(snaps(pc, None)).collect();
    for item in &mut found {
        item.stays = reason(item);
    }
    found.sort_by_cached_key(|i| (i.name.to_lowercase(), i.kind.word(), i.key.clone()));
    found
}

/// None if it is gone. Also a reason when that can't be found out: its data must not go while it could still be used.
pub fn why_there(pc: &Pc, item: &Item, pm: Pm) -> Option<String> {
    let name = &item.name;
    let there = || Some(tr!("{name} is still installed", name));
    let unknown = tr!("It couldn't be found out whether {name} is gone", name);
    match item.kind {
        Kind::Flatpak => match leftovers::in_use(pc) {
            Ok(used) if used.contains(&item.key) => there(),
            Ok(_) => None,
            Err(Unknown(e)) => Some(format!("{unknown} ({e})")),
        },
        Kind::Snap => match pc.run(["snap", "list"]) {
            (0, out) if snaps(pc, Some(out.clone())).iter().any(|s| s.key == item.key) => there(),
            (0, _) => None,
            _ => Some(unknown),
        },
        Kind::Package | Kind::Other => {
            let Some(always) = control(pm) else { return Some(unknown) };
            let found = info(pc, pm, &[always, &item.key]); // one question, so that the answer is whole or missing
            if !found.contains_key(always) {
                return Some(unknown);
            }
            if found.contains_key(&item.key) { there() } else { None }
        }
    }
}

/// Linux cuts the names of processes to 15 characters.
fn cut(name: &str) -> String {
    name.chars().take(15).collect()
}

/// /bin and /usr/bin are one folder now, but some packages still write the old name.
fn merged(path: &str) -> String {
    let old = ["/bin/", "/sbin/", "/lib/", "/lib64/"].iter().any(|start| path.starts_with(start));
    if old { format!("/usr{path}") } else { path.into() }
}

/// Does it run at this moment?
pub fn is_open(pc: &Pc, item: &Item, pm: Pm) -> bool {
    let (mut files, mut start) = (HashSet::new(), vec![]);
    match item.kind {
        Kind::Flatpak => return pc.run(["flatpak", "ps", "--columns=application"]).1.split_whitespace().any(|key| key == item.key),
        Kind::Snap => start = vec![format!("/snap/{}/", item.key), format!("/var/lib/snapd/snap/{}/", item.key)],
        Kind::Package | Kind::Other => {
            let ask: [&str; 2] = match pm {
                Pm::Apt => ["dpkg-query", "-L"],
                Pm::Pacman => ["pacman", "-Qlq"],
                Pm::Dnf | Pm::Zypper | Pm::None => ["rpm", "-ql"],
            };
            files.extend(pc.run([ask[0], ask[1], &item.key]).1.lines().map(merged));
        }
    }
    let is_program = |f: &&String| ["/usr/bin/", "/usr/sbin/", "/usr/games/"].iter().any(|folder| f.starts_with(folder));
    let programs: HashSet<String> = files.iter().filter(is_program).filter_map(|f| f.rsplit('/').next()).map(cut).collect();
    let its = |word: &String| word.starts_with('/') && (files.contains(&merged(word)) || start.iter().any(|s| word.starts_with(s)));
    pc.list("/proc").iter().filter(|p| p.file_name().is_some_and(|n| n.as_bytes().first().is_some_and(u8::is_ascii_digit))).any(|process| {
        let names = names_of(pc, process, false);
        if names.is_empty() {
            return false; // another user's
        }
        // nothing: it ended, or it shuts others out, as password managers do
        let line = fs::read(process.join("cmdline")).unwrap_or_default();
        let mut words: Vec<String> = line.split(|b| *b == 0).take(2).map(|w| String::from_utf8_lossy(w).into_owned()).collect();
        if let Ok(program) = fs::read_link(process.join("exe")) {
            let program = program.to_string_lossy();
            words.push(program.strip_suffix(" (deleted)").unwrap_or(&program).into());
        }
        names.iter().any(|n| programs.contains(&cut(n))) || words.iter().any(its)
    })
}

/// The names of the packages on the helper's list.
pub fn names_in<S: AsRef<str>>(lines: &[S], pm: Pm) -> BTreeSet<String> {
    let first = lines.iter().map(AsRef::as_ref).filter(|line| !line.starts_with('#')).filter_map(|line| line.split_whitespace().next());
    let name = |word: &str| match pm {
        Pm::Dnf => word.rsplitn(3, '-').last().unwrap_or(word).to_string(),
        _ => word.split(':').next().unwrap_or(word).to_string(),
    };
    first.map(name).collect()
}

/// The other apps on the helper's list of packages.
pub fn also<S: AsRef<str>>(item: &Item, lines: &[S], found: &[Item], pm: Pm) -> Vec<String> {
    let names = names_in(lines, pm);
    let others = found.iter().filter(|i| i.kind == Kind::Package && i.key != item.key && names.contains(&i.key));
    others.flat_map(|i| [&i.name].into_iter().chain(&i.more).cloned()).collect()
}

// ---------- what it leaves behind -------------------------------------------------

/// The file that a command starts, wherever links lead.
fn real(pc: &Pc, program: &str) -> Option<PathBuf> {
    Some(program).filter(|p| !p.is_empty()).and_then(|p| pc.which(p)).map(|p| real_path(&p))
}

/// Is this another entry in the menu for the same program? One for a program that is gone is, unless it was somewhere else.
fn same_program(pc: &Pc, app: &App, item: &Item) -> bool {
    match real(pc, &app.start) {
        Some(start) => item.apps.iter().any(|a| real(pc, &a.start).as_ref() == Some(&start)),
        None => !app.start.starts_with('/') || app.start.starts_with("/usr/") || item.apps.iter().any(|a| a.start == app.start),
    }
}

/// The other apps that keep their files in the usual folders, with their package. Flatpak and most Snap apps have folders of their own.
fn others_than(pc: &Pc, item: &Item, found: &[Item]) -> Vec<(App, String)> {
    let classic: BTreeSet<&str> = found.iter().filter(|i| i.kind == Kind::Snap && i.classic).map(|i| i.key.as_str()).collect();
    let its_own = |a: &App| item.apps.iter().any(|m| m.file == a.file) || item.apps.iter().any(|m| m.id == a.id) && same_program(pc, a, item);
    let other = |a: &App| match a.kind {
        Kind::Snap => classic.contains(a.key.as_str()),
        Kind::Other => !its_own(a),
        Kind::Flatpak | Kind::Package => false,
    };
    let mut rest: Vec<(App, String)> = apps::installed(pc).into_iter().filter(other).map(|a| (a.clone(), a.key)).collect();
    rest.extend(classic.iter().map(|key| {
        let (key, none) = (key.to_string(), String::new());
        let (id, name, program) = (key.clone(), key.clone(), key.clone());
        (App { id, name, file: PathBuf::new(), kind: Kind::Snap, key: key.clone(), program, window: none.clone(), start: none }, key)
    }));
    let packages = found.iter().filter(|i| i.kind == Kind::Package && i.key != item.key);
    rest.extend(packages.flat_map(|i| i.apps.iter().map(|a| (a.clone(), i.key.clone()))));
    rest
}

/// Is there one that didn't come as a package, such as in ~/.local/bin? It uses the same settings.
fn other_copy(pc: &Pc, program: &str) -> bool {
    static USUAL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^((/usr)?/(s?bin|games)/?|/snap/bin/?|.*/flatpak/exports/bin/?)$").expect("a pattern that is tested"));
    if program.is_empty() {
        return false;
    }
    let listed = pc.child_env().get(std::ffi::OsStr::new("PATH")).map(|p| std::env::split_paths(p).collect::<Vec<_>>()).unwrap_or_default();
    let own = [pc.home.join(".local/bin"), pc.home.join("bin"), pc.path("/usr/local/bin")];
    let unusual = |p: &PathBuf| p.is_absolute() && !USUAL.is_match(&pc.shown(p).to_string_lossy());
    listed.into_iter().chain(own).filter(unusual).any(|p| nix::unistd::access(&p.join(program), nix::unistd::AccessFlags::X_OK).is_ok())
}

/// Is there a package that stays and has this name, or begins with it, like transmission-qt?
fn used_by_package(name: &str, staying: &BTreeSet<String>) -> bool {
    staying.iter().filter_map(|p| p.strip_prefix(name)).any(|rest| rest.is_empty() || rest == "d" || rest.starts_with('-') && !PASSIVE.is_match(rest))
}

/// Files in the home folder that belong to it, as far as their names say so. lines: the packages that go.
pub fn left_by<S: AsRef<str>>(pc: &Pc, item: &Item, found: &[Item], lines: &[S], pm: Pm) -> Result<Vec<Left>, Unreadable> {
    let never = keep::guard(pc)?;
    let spots = match item.kind {
        Kind::Flatpak => leftovers::folder_of(pc, &item.key)
            .map(|folder| BTreeMap::from([(folder.join("cache"), What::Cache), (folder, What::Data)]))
            .unwrap_or_default(),
        Kind::Package => of_package(pc, item, found, lines, pm),
        Kind::Snap | Kind::Other => BTreeMap::new(),
    };
    let mut left = vec![];
    for (path, &what) in &spots {
        if path.ancestors().skip(1).any(|up| spots.get(up) == Some(&what)) || never.near(path) {
            continue;
        }
        let Ok(st) = Stat::of(path) else { continue };
        let (mut size, mut precious) = (0, false);
        for (file, st) in walk(pc, path, 0.0, &HashSet::new()) {
            size += on_disk(&st);
            precious |= file.ancestors().take_while(|up| up.starts_with(path)).any(only_copy);
        }
        // some keep the only copy of something in their cache
        let what = if what == What::Cache && precious { What::Data } else { what };
        left.push(Left { path: path.clone(), what, size, file: st.id() });
    }
    left.sort_by(|a, b| (a.what, &a.path).cmp(&(b.what, &b.path)));
    Ok(left)
}

fn of_package<S: AsRef<str>>(pc: &Pc, item: &Item, found: &[Item], lines: &[S], pm: Pm) -> BTreeMap<PathBuf, What> {
    let mut spots = BTreeMap::new();
    let every = apps::every_package(pc, pm);
    if every.is_empty() {
        return spots; // not known, so nothing is claimed
    }
    let own = [item.key.clone()];
    let rest = others_than(pc, item, found);
    let mut others: BTreeSet<String> = rest.iter().flat_map(|(a, key)| apps::names_of(a, std::slice::from_ref(key))).collect();
    let shared: Vec<&str> = SHARED.iter().filter(|(name, _)| others.contains(*name)).map(|(_, other)| *other).collect();
    others.extend(shared.into_iter().map(String::from));
    others.extend(item.apps.iter().filter(|a| other_copy(pc, &a.program)).flat_map(|a| apps::names_of(a, &own)));
    let going = names_in(lines, pm);
    let staying: BTreeSet<String> = every.iter().filter(|p| !going.contains(*p) && **p != item.key).map(|p| p.to_lowercase()).collect();
    let cache = pc.home.join(".cache");
    for app in &item.apps {
        let small = |names: &[&str]| names.iter().filter(|n| !n.is_empty()).map(|n| n.to_lowercase()).collect::<BTreeSet<_>>();
        // the last word of an ID is often the program, but in org.kde.kdeconnect.app it says nothing
        let sure = small(&[&app.program, &app.id, &item.key]);
        let named = small(&[&app.window, &app.name.replace(' ', ""), &app.name.replace(' ', "-")]);
        for path in apps::own_folders(pc, app, &own) {
            let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
            let name = name.strip_prefix('.').unwrap_or(&name);
            let usual = sure.contains(name) || named.contains(name) && !EVERYDAY.contains(name) && path.parent() != Some(&pc.home);
            if usual && !others.contains(name) && !EVERYBODY.contains(name) && !used_by_package(name, &staying) && !path.is_symlink() {
                let what = if path.parent() == Some(&cache) { What::Cache } else { What::Data };
                spots.insert(path, what);
            }
        }
        for place in [pc.data_home().join("applications"), pc.config_home().join("autostart")] {
            let entry = place.join(format!("{}.desktop", app.id));
            if !entry.starts_with(&pc.home) {
                continue; // on another disk: the app deletes only in the home folder
            }
            let values = startup::values(&startup::read(&entry).unwrap_or_default());
            if ["X-Flatpak", "X-SnapInstanceName"].iter().any(|key| values.get(*key).is_some_and(|v| !v.is_empty())) {
                continue; // of its other version, also when it is turned off
            }
            if apps::read(pc, &entry, &place).is_none_or(|read| same_program(pc, &read, item)) {
                spots.insert(entry, What::Entry);
            }
        }
    }
    for path in of_browser(pc, item, &rest) {
        let what = if path.starts_with(&cache) { What::Cache } else { What::Data };
        spots.entry(path).or_insert(what);
    }
    spots
}

/// Browsers keep their files in folders with other names, and it is known which. Not if another one uses the same.
fn of_browser(pc: &Pc, item: &Item, others: &[(App, String)]) -> Vec<PathBuf> {
    if item.apps.iter().any(|a| other_copy(pc, &a.program)) {
        return vec![];
    }
    let names = |a: &App, key: &str| [&a.id, &a.program, &a.window, key].map(str::to_lowercase).into_iter().filter(|n| !n.is_empty());
    let mine: HashSet<String> = item.apps.iter().flat_map(|a| names(a, &item.key)).collect();
    let theirs: HashSet<String> = others.iter().flat_map(|(a, key)| names(a, key)).collect();
    let sandboxes = [pc.home.join(".var"), pc.home.join("snap")];
    let its = |b: &browsers::Browser| {
        let called = browsers::names(b);
        !mine.is_disjoint(&called) && theirs.is_disjoint(&called)
    };
    let found = browsers::find_all(pc).into_iter().filter(its).flat_map(|b| keep::browser(pc, &b, Pm::None).paths);
    // a profile can be anywhere, also in a folder with other things in it. All of the browser's own places are hidden ones
    let own = |p: &PathBuf| p.strip_prefix(&pc.home).is_ok_and(|rest| rest.as_os_str().as_bytes().starts_with(b"."));
    found.filter(|p| own(p) && !sandboxes.iter().any(|s| p.starts_with(s))).collect()
}

/// The step that deletes it, once the app is gone.
pub fn as_fix(pc: &Pc, left: &Left, item: &Item, pm: Pm) -> Fix {
    let path = shown(pc, &left.path);
    let data = left.what == What::Data;
    let note = if data { tr!("It can hold work, saves and sign-ins, and this can't be undone") } else { String::new() };
    let (its, item) = (left.clone(), item.clone());
    let act = job(move |pc, emit| match why_not(pc, &its, &item, pm) {
        Ok(true) => delete(pc, std::slice::from_ref(&its.path), 0.0, emit),
        Ok(false) => {
            emit.line(&tr!("{path} is gone already.", path = shown(pc, &its.path)));
            ended::DONE
        }
        Err(why) => {
            emit.line(&why);
            ended::BLOCKED
        }
    });
    Fix {
        group: if data { Group::Permanent.word().into() } else { "main".into() },
        deletes: true,
        size: left.size,
        blocked: tr!("Stays, see the live output"),
        ..Fix::own(format!("leftover {}", left.path.display()), format!("{}: {path}", left.what.words()), note, act)
    }
}

/// Is it still there, and can it go? Otherwise the reason why it stays.
fn why_not(pc: &Pc, left: &Left, item: &Item, pm: Pm) -> Result<bool, String> {
    let path = shown(pc, &left.path);
    if let Some(why) = why_there(pc, item, pm) {
        return Err(tr!("{why}, so {path} stays.", why, path));
    }
    let Ok(st) = Stat::of(&left.path) else { return Ok(false) };
    if st.id() != left.file {
        return Err(tr!("{path} is not what was shown, so it stays.", path));
    }
    let now = Programs::now(pc);
    let hidden = |program: &String| !program.is_empty() && (now.hidden.contains(program) || now.hidden.contains(&cut(program)));
    if leftovers::open_inside(pc, &left.path, &now) || item.apps.iter().any(|a| hidden(&a.program)) {
        return Err(tr!("A program has {path} open, so it stays.", path));
    }
    if mounted_in(pc, &left.path) {
        return Err(tr!("Another disk or folder is mounted in {path}, so it stays.", path));
    }
    Ok(true)
}

// ---------- the app itself ----------------------------------------------------------

/// The step that uninstalls it.
pub fn step(item: &Item) -> Fix {
    let title = tr!("Uninstall {name}", name = item.name);
    match item.kind {
        Kind::Package | Kind::Other => Fix { has_preview: true, ..Fix::admin(format!("uninstall {}", item.key), title, "") },
        Kind::Snap => {
            let note = tr!("Snap normally keeps a copy of its data for 31 days.");
            Fix { has_preview: true, ..Fix::admin(format!("uninstall-snap {}", item.key), title, note) }
        }
        Kind::Flatpak => {
            let line = format!("{}  {}", item.key, item.version).trim_end().to_string();
            let preview = job(move |_, emit| {
                emit.line(&line);
                ended::DONE
            });
            let item = item.clone();
            let act = job(move |pc, emit| remove_flatpak(pc, &item, emit));
            Fix { preview: Some(preview), has_preview: true, ..Fix::own("flatpak-uninstall", title, "", act) }
        }
    }
}

fn remove_flatpak(pc: &Pc, item: &Item, emit: &mut dyn Emit) -> i32 {
    let never = match keep::guard(pc) {
        Ok(never) => never,
        Err(e) => {
            emit.line(&e.to_string());
            return ended::KEPT;
        }
    };
    let needed: [PathBuf; 3] = [pc.home.join(".var/app").join(&item.key), pc.path(Path::new(leftovers::SYSTEM)), pc.data_home().join("flatpak")];
    if needed.iter().any(|p| never.near(p)) {
        emit.line(&tr!("{name} stays: {stays}, or a folder that it needs is.", name = item.name, stays = keep::stays()));
        return ended::KEPT;
    }
    worked(pc.stream(&["flatpak", "uninstall", &item.place, "-y", "--app", &item.branch], emit))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::cleanup::made_up::{Home, act, list};

    /// The packages, Flatpak apps and Snap apps of the made-up PC.
    struct World {
        /// The entry in the menu, and its package.
        owner: Vec<(String, String)>,
        /// The names of all packages. None: those that own an entry.
        all: Option<String>,
        versions: Vec<(&'static str, &'static str, &'static str)>,
        gone: HashSet<&'static str>,
        snaps: &'static str,
        open: &'static str,
        fails: bool,
        /// After so many questions, everything takes too long.
        patience: usize,
        asked: Vec<String>,
    }

    impl World {
        fn answer(&mut self, cmd: &[&str]) -> Option<(i32, String)> {
            let whole = cmd.join(" ");
            self.asked.push(whole.clone());
            if self.asked.len() > self.patience {
                return Some((124, String::new()));
            }
            let there = |name: &str| !self.gone.contains(name) && (name == "dpkg" || self.owner.iter().any(|(_, package)| package == name));
            let row = |name: &&str| {
                let (_, version, size) = self.versions.iter().find(|(n, ..)| n == name).copied().unwrap_or((name, "1", "1"));
                format!("{name}\t{version}\t{size}\tii \n")
            };
            Some(match cmd {
                ["dpkg-query" | "flatpak" | "snap"] => (0, String::new()),
                ["dpkg-query", "-S", files @ ..] => {
                    let id = |file: &str| file.rsplit('/').next().unwrap_or_default().trim_end_matches(".desktop").to_string();
                    let found =
                        files.iter().filter_map(|f| Some(format!("{}:amd64: {f}\n", self.owner.iter().find(|(entry, _)| *entry == id(f))?.1)));
                    let found: Vec<String> = found.collect();
                    (i32::from(found.len() < files.len()), found.concat())
                }
                ["dpkg-query", "-L", name] => (0, format!("/bin/{name}\n/usr/lib/{name}/helper-program\n")),
                ["dpkg-query", "-W", "-f", "${Package}\\n"] => {
                    let usual = || self.owner.iter().map(|(_, package)| package.as_str()).chain(["dpkg", "bash"]).collect::<Vec<_>>().join("\n");
                    (0, self.all.clone().unwrap_or_else(usual))
                }
                ["dpkg-query", "-W", "-f", _, names @ ..] => (0, names.iter().filter(|n| there(n)).map(row).collect()),
                ["flatpak", "list", ..] if self.gone.contains("org.example.Draw") => (0, String::new()),
                ["flatpak", "list", .., "--columns=application"] => (0, "org.example.Draw\n".into()),
                ["flatpak", "list", ..] => (0, "user\torg.example.Draw/x86_64/stable\tDraw\t3.1\t12.5\u{a0}MB\nuser\tnonsense\tX\n".into()),
                ["flatpak", "ps", ..] => (0, self.open.into()),
                ["flatpak", "uninstall", ..] => (i32::from(self.fails), format!("DID {whole}\n")),
                ["snap", "list"] => (0, format!("Name Version Rev Tracking Publisher Notes\n{}", self.snaps)),
                _ => return None,
            })
        }
    }

    struct Set {
        home: Home,
        world: Arc<Mutex<World>>,
    }

    impl Set {
        /// entries: the name in the menu, its package ("" if none), and the rest of its text.
        fn with(entries: &[(&str, &str, &str)]) -> Set {
            let mut home = Home::new();
            let versions = vec![("paint", "1:2.0-3", "1000"), ("mail-app", "1.0", "20")];
            let (snaps, asked) = ("todo 5.1 7 latest/stable someone -\ncore22 1 2 latest/stable canonical base\n", vec![]);
            let world = World { owner: vec![], all: None, versions, gone: HashSet::new(), snaps, open: "", fails: false, patience: 10_000, asked };
            let world = Arc::new(Mutex::new(world));
            let its = world.clone();
            home.pc = home.pc.clone().answers(move |cmd| its.lock().unwrap().answer(cmd));
            let set = Set { home, world };
            entries.iter().for_each(|(id, package, text)| set.entry(id, package, text));
            set
        }

        fn new() -> Set {
            Set::with(&[
                ("paint", "paint", "Name=Paint\nExec=paint %U"),
                ("paint-batch", "paint", "Name=Paint for many\nExec=/usr/bin/paint --batch"),
                ("mail", "mail-app", "Name=Mail\nExec=mail"),
                ("by-hand", "", "Name=By hand\nExec=/opt/x/y"),
            ])
        }

        fn entry(&self, id: &str, package: &str, text: &str) {
            self.home.desktop(id, text);
            let mut world = self.world();
            world.owner.retain(|(entry, _)| entry != id);
            if !package.is_empty() {
                world.owner.push((id.into(), package.into()));
            }
        }

        fn world(&self) -> std::sync::MutexGuard<'_, World> {
            self.world.lock().unwrap()
        }

        fn put(&self, names: &[&str]) {
            names.iter().for_each(|name| drop(self.home.put(name, "x".repeat(3000))));
        }

        fn items(&self) -> Vec<Item> {
            self.items_with(Pm::Apt)
        }

        fn items_with(&self, pm: Pm) -> Vec<Item> {
            items(&self.home.pc, &System { pm, ..crate::hwinfo::fake::system() })
        }

        fn item(&self, key: &str) -> Item {
            self.items().into_iter().find(|i| i.key == key && i.kind != Kind::Snap).unwrap()
        }

        fn all_left(&self, key: &str, lines: &[&str]) -> Vec<Left> {
            left_by(&self.home.pc, &self.item(key), &self.items(), lines, Pm::Apt).unwrap()
        }

        fn left(&self, key: &str) -> Vec<(String, What)> {
            let short = |l: Left| (l.path.strip_prefix(&self.home.pc.home).unwrap().to_str().unwrap().to_string(), l.what);
            self.all_left(key, &[]).into_iter().map(short).collect()
        }

        fn paths(&self, key: &str) -> Vec<String> {
            self.left(key).into_iter().map(|(path, _)| path).collect()
        }

        /// The only thing that Paint leaves, as a step.
        fn fix(&self) -> Fix {
            let [left] = &self.all_left("paint", &[])[..] else { panic!("not one") };
            as_fix(&self.home.pc, left, &self.item("paint"), Pm::Apt)
        }

        fn run(&self, fix: &Fix) -> (i32, String) {
            let (code, said) = act(&self.home.pc, fix);
            (code, said.join("\n"))
        }
    }

    fn found(list: &[(&str, What)]) -> Vec<(String, What)> {
        list.iter().map(|(path, what)| (path.to_string(), *what)).collect()
    }

    // ---------- what is installed

    #[test]
    fn one_line_for_each_package() {
        let set = Set::new();
        let all = set.items();
        assert_eq!(all.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["Draw", "Mail", "Paint", "todo"]);
        let [draw, mail, paint, todo] = &all[..] else { panic!() };
        assert_eq!((paint.kind, paint.key.as_str(), paint.version.as_str(), paint.size), (Kind::Package, "paint", "2.0-3", 1000 * 1024));
        assert_eq!((paint.more.as_slice(), mail.key.as_str()), (&["Paint for many".to_string()][..], "mail-app"));
        assert_eq!((draw.kind, draw.key.as_str(), draw.version.as_str()), (Kind::Flatpak, "org.example.Draw", "3.1"));
        assert_eq!((draw.size, draw.place.as_str(), draw.branch.as_str()), (12_500_000, "--user", "org.example.Draw/x86_64/stable"));
        assert_eq!((todo.kind, todo.version.as_str(), todo.classic), (Kind::Snap, "5.1", false));
        assert!(all.iter().all(|i| i.stays.is_none()));
    }

    #[test]
    fn no_packages_where_the_system_is_an_image() {
        assert_eq!(Set::new().items_with(Pm::None).into_iter().map(|i| i.name).collect::<Vec<_>>(), ["Draw", "todo"]);
    }

    #[test]
    fn versions_of_other_package_managers() {
        let home = Home::new();
        let rpm = home.pc.clone().programs(&[("rpm -q", 1, "paint\t2.0\t100\npackage x is not installed\npaint\t2.0\t50\nbad\t1\t(none)")]);
        assert_eq!(
            info(&rpm, Pm::Dnf, &["paint", "x", "bad"]),
            HashMap::from([("paint".into(), ("2.0".into(), 150)), ("bad".into(), ("1".into(), 0))])
        );
        let text = "Name            : paint\nVersion         : 1:2.0-1\nInstalled Size  : 4.00 KiB\n\nName            : x\nVersion         : 3";
        let pacman = home.pc.clone().programs(&[("pacman -Qi", 0, text)]);
        let wanted = HashMap::from([("paint".into(), ("2.0-1".into(), 4096)), ("x".into(), ("3".into(), 0))]);
        assert_eq!(info(&pacman, Pm::Pacman, &["paint", "x"]), wanted);
    }

    #[test]
    fn what_is_on_the_never_touch_list() {
        let set = Set::new();
        let folder = keep::folder(&set.home.path(".var/app/org.example.Draw"));
        let (paths, later, packages) = (vec![], vec![], vec!["paint".to_string()]);
        let paint = keep::Kept { kind: keep::Kind::App, id: "paint".into(), name: "Paint".into(), paths, packages, later };
        keep::save(&set.home.pc, &[paint, folder]).unwrap();
        let kept: Vec<String> = set.items().into_iter().filter(|i| i.stays == Some(keep::stays())).map(|i| i.name).collect();
        assert_eq!(kept, ["Draw", "Paint"]);
        set.home.damage();
        assert!(set.items().iter().all(|i| i.stays.is_some()));
    }

    #[test]
    fn is_it_open_now() {
        let set = Set::new();
        let pc = &set.home.pc;
        let open = |key: &str| is_open(pc, &set.item(key), Pm::Apt);
        assert!(!open("paint"));
        // by its name, by the program file, by its command line, and by what a script was started with
        for (n, (name, line, exe)) in [
            ("paint", "", ""),
            ("GeckoMain", "", "/usr/lib/paint/helper-program (deleted)"),
            ("x", "/lib/paint/helper-program\0--now", ""),
            ("python3", "python3\0/bin/paint\0", ""),
        ]
        .into_iter()
        .enumerate()
        {
            let process = set.home.process(name, &[], &[]);
            fs::write(process.join("cmdline"), line).unwrap();
            if !exe.is_empty() {
                symlink(exe, process.join("exe")).unwrap();
            }
            assert!(open("paint"), "{n}");
            assert!(!open("mail-app"), "{n}");
            fs::remove_dir_all(process).unwrap();
        }
        let other = set.home.process("x", &[], &[]);
        fs::write(other.join("cmdline"), "vi\0notes\0/usr/bin/paint\0").unwrap(); // only its name is mentioned
        assert!(!open("paint"));
        let todo = Item::new(Kind::Snap, "todo", "todo".into());
        assert!(!is_open(pc, &todo, Pm::Apt));
        fs::write(other.join("cmdline"), "/snap/todo/7/bin/x\0").unwrap();
        assert!(is_open(pc, &todo, Pm::Apt));
        assert!(!open("org.example.Draw"));
        set.world().open = "org.example.Draw\n";
        assert!(open("org.example.Draw"));
    }

    #[test]
    fn other_apps_that_would_go_too() {
        let set = Set::new();
        let of = |lines: &[&str], pm| also(&set.item("paint"), lines, &set.items(), pm);
        assert_eq!(of(&["# 3 packages", "", "paint  2.0", "mail-app:amd64  1.0", "libpaint  1"], Pm::Apt), ["Mail"]);
        assert_eq!(of(&["paint-2.0-1.x86_64  1 MB", "mail-app-1.0-1.x86_64  2 MB"], Pm::Dnf), ["Mail"]);
    }

    // ---------- what it leaves behind

    #[test]
    fn what_it_leaves_in_the_home_folder() {
        let set = Set::new();
        set.put(&[".config/paint/settings", ".cache/paint/a", ".local/share/Paint/pictures/one", ".config/mail/x", ".config/other/x"]);
        set.put(&[".local/share/applications/paint.desktop", ".config/autostart/paint.desktop"]);
        let wanted = [
            (".config/autostart/paint.desktop", What::Entry),
            (".local/share/applications/paint.desktop", What::Entry),
            (".cache/paint", What::Cache),
            (".config/paint", What::Data),
            (".local/share/Paint", What::Data),
        ];
        assert_eq!(set.left("paint"), found(&wanted));
        assert!(set.all_left("paint", &[]).iter().all(|l| l.size >= 3000));
    }

    #[test]
    fn folders_that_everybody_uses() {
        let set = Set::new();
        set.entry("fonts", "paint", "Name=Fonts\nExec=paint-fonts");
        set.entry("paint-icons", "paint", "Name=Icons\nExec=mime");
        set.entry("tux-crew", "paint", "Name=Linux-Janitor\nExec=xdg");
        set.put(&[
            ".local/share/icons/x",
            ".local/share/fonts/x",
            ".local/share/mime/x",
            ".config/autostart/x",
            ".local/share/keyrings/x",
            ".ssh/id",
        ]);
        set.put(&[".config/tux-crew/x", ".config/linux-janitor/x", ".config/xdg/x"]);
        assert_eq!(set.left("paint"), []);
    }

    /// The same app as a package and as a Flatpak: the entry in the home folder starts the one that stays.
    #[test]
    fn the_entry_of_its_flatpak_version() {
        let set = Set::new();
        let flat = "[Desktop Entry]\nName=Paint\nExec=/usr/bin/flatpak run --command=paint org.example.Paint\nX-Flatpak=org.example.Paint\n";
        let start = ".config/autostart/paint.desktop";
        set.home.put(".local/share/applications/paint.desktop", flat);
        set.home.put(start, flat);
        assert_eq!(set.left("paint"), []);
        set.home.put(start, format!("{flat}Hidden=true\n")); // turned off
        assert_eq!(set.left("paint"), []);
        set.home.put(start, "[Desktop Entry]\nName=Paint\nExec=paint\nHidden=true\n");
        assert_eq!(set.left("paint"), found(&[(start, What::Entry)]));
    }

    /// XDG_DATA_HOME can be on another disk. The app deletes only in the home folder.
    #[test]
    fn entries_outside_the_home_folder() {
        let mut set = Set::new();
        for (name, place) in [("XDG_DATA_HOME", "applications"), ("XDG_CONFIG_HOME", "autostart")] {
            set.home.pc.put(&format!("/disk/{name}/{place}/paint.desktop"), "[Desktop Entry]\nName=Paint\nExec=paint\n");
            set.home.pc = set.home.pc.clone().with_env(name, set.home.pc.path(format!("/disk/{name}")));
        }
        assert_eq!(set.all_left("paint", &[]), []);
    }

    #[test]
    fn a_folder_that_another_app_uses_too() {
        let set = Set::new();
        set.put(&[".config/paint/x"]);
        set.entry("mail", "mail-app", "Name=Paint\nExec=mail");
        assert_eq!(set.left("paint"), []);
    }

    #[test]
    fn a_folder_of_another_package_with_the_same_beginning() {
        let set = Set::new();
        set.put(&[".config/paint/x"]);
        for (other, theirs) in [
            ("paint-qt", true),
            ("paintd", true),
            ("paint", false),
            ("paintball", false),
            ("paint-doc", false),
            ("paint-l10n-nl", false),
            ("libpaint", false),
        ] {
            set.world().all = Some(format!("dpkg\npaint\n{other}\n"));
            assert_eq!(set.paths("paint").is_empty(), theirs, "{other}");
        }
        set.world().all = Some("dpkg\npaint\npaint-qt\n".into()); // goes too
        assert_eq!(set.all_left("paint", &["paint  2.0", "paint-qt:amd64  1"]).len(), 1);
        set.world().all = Some(String::new()); // not known, so nothing is claimed
        assert_eq!(set.left("paint"), []);
    }

    /// Unpacked in the home folder, or as a Snap app without a sandbox. Both use the same folders.
    #[test]
    fn the_same_app_from_somewhere_else() {
        let set = Set::new();
        set.put(&[".config/paint/x"]);
        let own = set.home.put("paint/paint", "#!/bin/sh\n");
        fs::set_permissions(own, fs::Permissions::from_mode(0o755)).unwrap();
        let mine = ".local/share/applications/paint.desktop";
        set.home.put(mine, "[Desktop Entry]\nName=Paint\nExec=/home/alex/paint/paint\n");
        assert_eq!(set.left("paint"), []);
        set.home.put(mine, "[Desktop Entry]\nName=My paint\nExec=paint --big\n"); // only another entry for the same program
        assert_eq!(set.left("paint"), found(&[(mine, What::Entry), (".config/paint", What::Data)]));
        fs::remove_file(set.home.path(mine)).unwrap();
        set.world().snaps = "paint 2.0 7 latest/stable someone classic\n";
        assert_eq!(set.left("paint"), []);
        set.world().snaps = "paint 2.0 7 latest/stable someone -\n"; // has folders of its own
        assert_eq!(set.left("paint"), found(&[(".config/paint", What::Data)]));
    }

    #[test]
    fn everyday_words_are_no_names() {
        let set = Set::with(&[
            ("paint", "paint", "Name=Paint\nExec=paint %U"),
            ("org.gnome.Calendar", "paint", "Name=Calendar\nExec=paint-calendar"),
            ("paint-git", "paint", "Name=Todo\nExec=git gui"),
            ("org.example.Draw", "paint", "Name=Draw it\nExec=paint-evolution"),
        ]);
        set.world().all = Some("dpkg\npaint\ngit\n".into());
        set.put(&[".calendar/x", ".todo/x", ".config/todo/x", ".config/calendar/x", ".config/evolution/x", ".config/git/x", ".paint/x", ".draw/x"]);
        set.put(&[".config/org.gnome.Calendar/x"]);
        assert_eq!(set.paths("paint"), [".config/org.gnome.Calendar", ".paint"]);
    }

    #[test]
    fn a_browser() {
        let mut set = Set::new();
        set.entry("firefox-esr", "firefox-esr", "Name=Firefox ESR\nExec=firefox-esr");
        set.entry("brave-browser", "brave-browser", "Name=Brave\nExec=/usr/bin/brave-browser-stable");
        set.home.put(".mozilla/firefox/profiles.ini", "[Profile0]\nName=a\nIsRelative=1\nPath=a.default\n");
        set.home.put(".config/BraveSoftware/Brave-Browser/Local State", r#"{"profile":{"info_cache":{"Default":{}}}}"#);
        set.home.put(".config/BraveSoftware/Brave-Browser/Default/Preferences", "{}");
        set.put(&[
            ".mozilla/firefox/a.default/prefs.js",
            ".mozilla/firefox/a.default/places.sqlite",
            ".config/BraveSoftware/Brave-Browser/Default/History",
        ]);
        assert!(set.paths("firefox-esr").iter().any(|p| p.starts_with(".mozilla/firefox")));
        assert!(set.paths("brave-browser").iter().any(|p| p.starts_with(".config/BraveSoftware")));
        assert_eq!(set.left("mail-app"), []);
        // one that was unpacked uses the same profile
        let other = set.home.put("programs/firefox-esr", "#!/bin/sh\n");
        fs::set_permissions(&other, fs::Permissions::from_mode(0o755)).unwrap();
        let pc = set.home.pc.clone();
        set.home.pc = pc.clone().with_env("PATH", other.parent().unwrap());
        assert_eq!(set.left("firefox-esr"), []);
        set.home.pc = pc;
        assert_ne!(set.left("firefox-esr"), []);
        // its profiles are in the same folder
        set.entry("firefox-developer-edition", "firefox-developer-edition", "Name=Firefox Developer Edition\nExec=firefox-developer-edition");
        assert_eq!(set.left("firefox-esr"), []);
    }

    #[test]
    fn a_snap_app_without_a_sandbox() {
        let set = Set::new();
        set.world().snaps = "code 1.0 7 latest/stable someone classic\ntodo 5.1 7 latest/stable someone -\n--bad 1 2 x y -\n";
        let snaps = snaps(&set.home.pc, None);
        assert_eq!(snaps.iter().map(|i| (i.key.as_str(), i.classic)).collect::<Vec<_>>(), [("code", true), ("todo", false)]);
    }

    #[test]
    fn never_touch() {
        let set = Set::new();
        set.put(&[".config/paint/deep/x", ".cache/paint/x"]);
        set.home.keep(&[".config/paint/deep"]);
        assert_eq!(set.left("paint"), found(&[(".cache/paint", What::Cache)]));
        set.home.damage();
        assert_eq!(left_by(&set.home.pc, &set.item("paint"), &[], &[""; 0], Pm::Apt), Err(Unreadable));
    }

    #[test]
    fn a_cache_with_the_only_copy_of_something() {
        let set = Set::new();
        set.put(&[".cache/paint/autosave/picture"]);
        assert_eq!(set.left("paint"), found(&[(".cache/paint", What::Data)]));
    }

    #[test]
    fn data_of_a_flatpak() {
        let set = Set::new();
        set.put(&[".var/app/org.example.Draw/cache/x", ".var/app/org.example.Draw/data/x", ".config/draw/x"]);
        let wanted = [(".var/app/org.example.Draw/cache", What::Cache), (".var/app/org.example.Draw", What::Data)];
        assert_eq!(set.left("org.example.Draw"), found(&wanted));
    }

    #[test]
    fn nothing_goes_while_the_app_is_there() {
        let set = Set::new();
        set.put(&[".cache/paint/a"]);
        let fix = set.fix();
        assert_eq!((fix.group.as_str(), fix.root, fix.deletes, fix.verb()), ("main", false, true, "leftover"));
        let (code, said) = set.run(&fix);
        assert!(code == ended::BLOCKED && said.contains("Paint is still installed, so ~/.cache/paint stays"), "{said}");
        assert!(set.home.path(".cache/paint/a").exists());
        set.world().gone.insert("paint");
        assert_eq!(set.run(&fix).0, 0);
        assert!(!set.home.path(".cache/paint").exists());
        assert_eq!(set.run(&fix), (0, "~/.cache/paint is gone already.".into()));
    }

    #[test]
    fn personal_data_is_marked_as_such() {
        let set = Set::new();
        set.put(&[".config/paint/a"]);
        let fix = set.fix();
        assert_eq!((fix.group.as_str(), fix.title.as_str()), (Group::Permanent.word(), "Settings and data: ~/.config/paint"));
        assert!(fix.note.contains("can't be undone"));
    }

    #[test]
    fn a_question_that_took_too_long() {
        let set = Set::new();
        set.put(&[".cache/paint/a"]);
        let fix = set.fix();
        set.world().gone.insert("paint");
        (set.world().patience, set.world().asked) = (1, vec![]);
        assert_eq!(set.run(&fix).0, 0);
        assert_eq!(set.world().asked.iter().filter(|c| c.starts_with("dpkg-query")).count(), 1); // so its answer is whole or missing
        (set.world().patience, set.world().gone) = (10_000, HashSet::new());
        set.put(&[".cache/paint/a"]);
        let fix = set.fix();
        (set.world().patience, set.world().asked) = (0, vec![]);
        let (code, said) = set.run(&fix);
        assert!(code == ended::BLOCKED && said.contains("couldn't be found out") && !said.contains("still installed"), "{said}");
        assert!(set.home.path(".cache/paint/a").exists());
    }

    #[test]
    fn an_answer_that_cant_be_had_counts_as_installed() {
        let mut set = Set::new();
        set.put(&[".cache/paint/a"]);
        let fix = set.fix();
        let (todo, draw) = (Item::new(Kind::Snap, "todo", "todo".into()), set.item("org.example.Draw"));
        assert!(why_there(&set.home.pc, &todo, Pm::Apt).unwrap().contains("still installed"));
        assert!(why_there(&set.home.pc, &draw, Pm::Apt).unwrap().contains("still installed"));
        set.world().snaps = "";
        assert_eq!(why_there(&set.home.pc, &todo, Pm::Apt), None);
        set.home.pc = set.home.pc.clone().answers(|_| None);
        assert_eq!(set.run(&fix).0, ended::BLOCKED);
        assert!(set.home.path(".cache/paint/a").exists());
        for item in [todo, draw] {
            assert!(why_there(&set.home.pc, &item, Pm::Apt).unwrap().contains("couldn't be found out"));
        }
    }

    #[test]
    fn another_folder_in_its_place() {
        let set = Set::new();
        set.put(&[".cache/paint/a"]);
        let fix = set.fix();
        set.world().gone.insert("paint");
        fs::rename(set.home.path(".cache/paint"), set.home.path("moved")).unwrap();
        set.put(&[".cache/paint/other"]);
        assert_eq!(set.run(&fix).0, ended::BLOCKED);
        assert!(set.home.path(".cache/paint/other").exists());
    }

    #[test]
    fn a_program_that_still_has_it_open() {
        let set = Set::new();
        set.put(&[".cache/paint/a"]);
        let (fix, file) = (set.fix(), set.home.path(".cache/paint/a"));
        set.world().gone.insert("paint");
        let process = set.home.process("x", &[&file], &[]);
        let (code, said) = set.run(&fix);
        assert!(code == ended::BLOCKED && said.contains("has ~/.cache/paint open"), "{said}");
        fs::remove_dir_all(process).unwrap();
        set.home.mounted(&[".cache/paint/disk"]);
        assert_eq!(set.run(&fix).0, ended::BLOCKED);
        assert!(file.exists());
        set.home.mounted(&[]);
        assert_eq!(set.run(&fix).0, 0);
    }

    // ---------- whose folder it is

    #[test]
    fn the_last_word_of_an_id_is_not_a_name() {
        let set = Set::with(&[
            ("org.kde.kdeconnect.app", "kdeconnect", "Name=KDE Connect\nExec=kdeconnect-app %U"),
            ("io.elementary.code", "io.elementary.code", "Name=Code\nExec=io.elementary.code %U"),
        ]);
        set.put(&[".cache/app/work", ".config/app/settings", ".local/share/app/db", ".config/Code/User/settings.json", ".cache/kdeconnect.app/x"]);
        assert_eq!((set.left("kdeconnect"), set.left("io.elementary.code")), (vec![], vec![]));
    }

    #[test]
    fn a_program_of_that_name_still_counts() {
        let set = Set::with(&[
            ("code", "code", "Name=Visual Studio Code\nExec=/usr/share/code/code %F"),
            ("org.kde.kate", "kate", "Name=Kate\nExec=kate %U"),
        ]);
        set.put(&[".config/Code/User/settings.json", ".config/kate/x"]);
        assert_eq!((set.paths("code"), set.paths("kate")), (vec![".config/Code".into()], vec![".config/kate".into()]));
    }

    #[test]
    fn another_copy_of_the_program_still_uses_it() {
        let set = Set::with(&[("nvim", "neovim", "Name=Neovim\nExec=nvim %F")]);
        set.put(&[".config/nvim/init.lua"]);
        assert_eq!(set.paths("neovim"), [".config/nvim"]);
        let copy = set.home.put(".local/bin/nvim", "#!/bin/sh\n");
        fs::set_permissions(copy, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(set.left("neovim"), []);
    }

    #[test]
    fn betterbird_uses_thunderbirds_folder() {
        let set = Set::with(&[("thunderbird", "thunderbird", "Name=Thunderbird\nExec=thunderbird %u")]);
        set.put(&[".thunderbird/x/prefs.js"]);
        assert_eq!(set.paths("thunderbird"), [".thunderbird"]);
        set.entry("eu.betterbird.Betterbird", "betterbird", "Name=Betterbird\nExec=betterbird %u");
        assert_eq!(set.left("thunderbird"), []);
    }

    // ---------- the app itself

    #[test]
    fn the_step_for_a_package_and_a_snap() {
        let set = Set::new();
        let fix = step(&set.item("paint"));
        assert_eq!((fix.id.as_str(), fix.title.as_str(), fix.root, fix.has_preview), ("uninstall paint", "Uninstall Paint", true, true));
        assert!(crate::live::PACKAGE_STEPS.contains(&fix.verb()));
        let fix = step(&Item::new(Kind::Snap, "todo", "todo".into()));
        assert_eq!((fix.id.as_str(), fix.root), ("uninstall-snap todo", true));
        assert!(fix.note.contains("31 days") && crate::live::PACKAGE_STEPS.contains(&fix.verb()));
    }

    #[test]
    fn a_flatpak() {
        let set = Set::new();
        let fix = step(&set.item("org.example.Draw"));
        assert!(!fix.root && crate::live::PACKAGE_STEPS.contains(&fix.verb()));
        assert_eq!(list(&set.home.pc, &fix), (0, vec!["org.example.Draw  3.1".into()]));
        assert_eq!(set.run(&fix), (0, "DID flatpak uninstall --user -y --app org.example.Draw/x86_64/stable".into()));
        set.world().fails = true;
        assert_eq!(set.run(&fix).0, 1);
        for kept in [".var/app/org.example.Draw", ".local/share/flatpak"] {
            set.home.keep(&[kept]);
            let (code, said) = set.run(&fix);
            assert!(code == ended::KEPT && said.starts_with("Draw stays: it is on your never-touch list"), "{said}");
        }
        set.home.damage();
        assert_eq!(set.run(&fix).0, ended::KEPT);
    }
}
