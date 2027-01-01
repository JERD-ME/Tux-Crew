// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Which app opens web links, videos, documents and so on, as the desktops keep it in files called mimeapps.list. The user's own choices can be
//! changed, and those that name an app that is gone can be taken away.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::apps;
use crate::loose::{missing, missing_to_try};
use crate::menuentry::tell_plasma;
use crate::pc::Pc;
use crate::startup::{self, write};
use crate::step::{Fix, ended, job};
use crate::text::printable;
use crate::tr;

const CHOSEN: &str = "[Default Applications]";
const ADDED: &str = "[Added Associations]";
const REMOVED: &str = "[Removed Associations]";
/// Letters of a name.
const LONG: usize = 200;

/// What is chosen together, and the types of files and links that belong to it. The first one stands for the rest.
const KINDS: &[(&str, &[&str])] = &[
    ("web", &["x-scheme-handler/https", "x-scheme-handler/http", "text/html", "application/xhtml+xml"]),
    ("mail", &["x-scheme-handler/mailto"]),
    ("folders", &["inode/directory"]),
    ("pictures", &["image/jpeg", "image/png", "image/gif", "image/webp", "image/avif", "image/heif", "image/bmp", "image/tiff"]),
    (
        "videos",
        &[
            "video/mp4",
            "video/x-matroska",
            "video/webm",
            "video/quicktime",
            "video/x-msvideo",
            "video/vnd.avi",
            "video/mpeg",
            "video/x-ms-wmv",
            "video/x-flv",
            "video/ogg",
            "video/3gpp",
            "video/mp2t",
        ],
    ),
    (
        "music",
        &[
            "audio/mpeg",
            "audio/flac",
            "audio/x-flac",
            "audio/ogg",
            "audio/x-vorbis+ogg",
            "audio/x-opus+ogg",
            "audio/mp4",
            "audio/aac",
            "audio/x-wav",
            "audio/vnd.wave",
            "audio/x-ms-wma",
        ],
    ),
    ("pdf", &["application/pdf"]),
    ("text", &["text/plain"]),
    (
        "documents",
        &[
            "application/vnd.oasis.opendocument.text",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "application/msword",
            "application/rtf",
        ],
    ),
    (
        "tables",
        &[
            "application/vnd.oasis.opendocument.spreadsheet",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "application/vnd.ms-excel",
            "text/csv",
        ],
    ),
    (
        "slides",
        &[
            "application/vnd.oasis.opendocument.presentation",
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            "application/vnd.ms-powerpoint",
        ],
    ),
    ("books", &["application/epub+zip", "application/x-mobipocket-ebook"]),
    (
        "archives",
        &[
            "application/zip",
            "application/x-tar",
            "application/x-compressed-tar",
            "application/x-xz-compressed-tar",
            "application/x-bzip-compressed-tar",
            "application/x-zstd-compressed-tar",
            "application/x-7z-compressed",
            "application/vnd.rar",
            "application/gzip",
        ],
    ),
    ("torrents", &["x-scheme-handler/magnet", "application/x-bittorrent"]),
];

pub fn kind_words(key: &str) -> String {
    match key {
        "web" => tr!("Web links and pages"),
        "mail" => tr!("Email links"),
        "folders" => tr!("Folders"),
        "pictures" => tr!("Pictures"),
        "videos" => tr!("Videos"),
        "music" => tr!("Music and sound"),
        "pdf" => tr!("PDF files"),
        "text" => tr!("Text files"),
        "documents" => tr!("Text documents"),
        "tables" => tr!("Spreadsheets"),
        "slides" => tr!("Presentations"),
        "books" => tr!("E-books"),
        "archives" => tr!("Archives, such as ZIP"),
        _ => tr!("Torrents"),
    }
}

// ---------- the files ------------------------------------------------------------------

type Choices = BTreeMap<String, Vec<String>>;

/// One mimeapps.list.
struct List {
    file: PathBuf,
    /// It belongs to the user, who can change it.
    own: bool,
    chosen: Choices,
    added: Choices,
}

/// The lines of one group: the type, and the apps in their order.
fn group(text: &str, name: &str) -> Choices {
    let mut found = Choices::new();
    let mut inside = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == name;
        } else if let Some((key, value)) = line.split_once('=').filter(|_| inside && !line.starts_with('#')) {
            let ids = value.split(';').map(str::trim).filter(|id| !id.is_empty()).map(String::from).collect();
            found.entry(key.trim().into()).or_insert(ids);
        }
    }
    found
}

fn text_of(file: &Path) -> Option<String> {
    startup::read(file).map(|text| String::from_utf8_lossy(&text).into_owned())
}

/// The names of these lists in one folder: first the one for the desktop that runs.
fn names(pc: &Pc) -> Vec<String> {
    let desktops = pc.env("XDG_CURRENT_DESKTOP").unwrap_or_default().to_lowercase();
    let own = desktops.split(':').filter(|name| !name.is_empty() && !name.contains('/')).map(|name| format!("{name}-mimeapps.list"));
    own.chain(["mimeapps.list".into()]).collect()
}

fn lists(pc: &Pc) -> Vec<List> {
    let (own, system) = startup::places(pc);
    let above = |folder: &PathBuf| folder.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut folders = vec![(above(&own), true)];
    folders.extend(system.iter().map(|folder| (above(folder), false)));
    let data = pc.data_home();
    folders.extend(apps::folders(pc).into_iter().map(|folder| (folder.clone(), folder.starts_with(&data))));
    let mut found = vec![];
    for (folder, own) in folders {
        for file in names(pc).iter().map(|name| folder.join(name)) {
            let Some(text) = text_of(&file) else { continue };
            found.push(List { chosen: group(&text, CHOSEN), added: group(&text, ADDED), file, own });
        }
    }
    found
}

// ---------- what is installed ------------------------------------------------------------

/// An app that opens something.
#[derive(Debug, Clone, PartialEq)]
pub struct Opener {
    /// The name of its menu entry, with the ending.
    pub id: String,
    pub name: String,
    /// Not in the menu, and only there to open things.
    hidden: bool,
    types: HashSet<String>,
}

/// Every app whose program is there.
fn openers(pc: &Pc) -> BTreeMap<String, Opener> {
    let mut found: BTreeMap<String, Option<Opener>> = BTreeMap::new();
    for folder in apps::folders(pc) {
        for file in apps::entries_in(&folder) {
            let id = apps::id_of(&file, &folder);
            found.entry(id.clone()).or_insert_with(|| {
                let v = startup::values(&startup::read(&file)?);
                let get = |name: &str| v.get(name).map(|w| w.trim()).unwrap_or_default();
                let yes = |name: &str| get(name).eq_ignore_ascii_case("true");
                let fine = v.get("Type").is_none_or(|t| t == "Application") && !get("Exec").is_empty() && !yes("Hidden");
                if !fine || missing_to_try(pc, get("TryExec")).is_some() || missing(pc, get("Exec")).is_some() {
                    return None;
                }
                let name = if get("Name").is_empty() { id.clone() } else { printable(get("Name"), LONG) };
                let types = get("MimeType").split(';').map(str::trim).filter(|t| !t.is_empty()).map(String::from).collect();
                Some(Opener { id, name, hidden: yes("NoDisplay"), types })
            });
        }
    }
    found.into_iter().filter_map(|(id, one)| Some((id, one?))).collect()
}

/// Which program opens web links in Plasma, whatever the lists say. It is a setting from earlier versions, and only there if somebody has set it.
fn plasma(pc: &Pc) -> Option<(PathBuf, String)> {
    let plasma = startup::desktops(pc).contains("kde");
    let file = pc.config_home().join("kdeglobals");
    let text = text_of(&file).filter(|_| plasma)?;
    let set = group(&text, "[General]").remove(BROWSER)?.into_iter().next()?;
    Some((file, set))
}
const BROWSER: &str = "BrowserApplication";

// ---------- what opens what ---------------------------------------------------------------

/// Who decided it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    User,
    System,
    /// Nobody. The desktop takes one of those that can.
    Nobody,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Default {
    /// One of the names in `KINDS`.
    pub key: &'static str,
    /// The apps that open it now, with the one for most of its types first.
    pub now: Vec<String>,
    pub by: By,
    /// The app that opens the most important type.
    pub id: String,
    /// What can open it, by name.
    pub can: Vec<Opener>,
    /// The user's choice names this app, which is gone.
    pub gone: Option<String>,
}

/// A choice of the user that leads nowhere.
#[derive(Debug, Clone, PartialEq)]
pub struct Gone {
    pub id: String,
    pub types: Vec<String>,
}

pub struct State {
    pub all: Vec<Default>,
    pub gone: Vec<Gone>,
}

/// Has somebody put it into a list for this type? A file manager takes any app, whatever its menu entry says.
fn is_named(lists: &[List], app: &Opener, kind: &str) -> bool {
    let has = |ids: Option<&Vec<String>>| ids.is_some_and(|ids| ids.contains(&app.id));
    lists.iter().any(|list| has(list.chosen.get(kind)) || has(list.added.get(kind)))
}

fn opens(lists: &[List], app: &Opener, kind: &str) -> bool {
    app.types.contains(kind) || is_named(lists, app, kind)
}

/// The app that opens this type, who decided that, and an app that was chosen and is gone.
fn who<'a>(lists: &'a [List], there: &'a BTreeMap<String, Opener>, kind: &str) -> (Option<&'a Opener>, By, Option<&'a String>) {
    let mut gone = None;
    for list in lists {
        for id in list.chosen.get(kind).into_iter().flatten() {
            match there.get(id) {
                Some(app) => return (Some(app), if list.own { By::User } else { By::System }, gone),
                None if list.own => gone = gone.or(Some(id)),
                None => {}
            }
        }
    }
    let added = lists.iter().flat_map(|list| list.added.get(kind).into_iter().flatten()).find_map(|id| there.get(id));
    let mut can = there.values().filter(|app| app.types.contains(kind));
    let only = can.next().filter(|_| can.next().is_none());
    (added.or(only), By::Nobody, gone)
}

pub fn read(pc: &Pc) -> State {
    let (lists, there) = (lists(pc), openers(pc));
    let set = plasma(pc);
    let one = |(key, types): &(&'static str, &[&str])| {
        let mut can: Vec<Opener> = there.values().filter(|app| opens(&lists, app, types[0])).cloned().collect();
        if can.iter().any(|app| !app.hidden) {
            can.retain(|app| !app.hidden || is_named(&lists, app, types[0]));
        }
        can.sort_by_cached_key(|app| (app.name.to_lowercase(), app.id.clone()));
        let mut now: Vec<(String, usize)> = vec![];
        let (mut by, mut id, mut gone) = (By::Nobody, String::new(), None);
        for (n, kind) in types.iter().enumerate() {
            let (app, who, lost) = who(&lists, &there, kind);
            gone = gone.or(lost.cloned());
            if n == 0 {
                (by, id) = (who, app.map(|app| app.id.clone()).unwrap_or_default());
            }
            let Some(name) = app.map(|app| app.name.clone()) else { continue };
            match now.iter_mut().find(|(one, _)| *one == name) {
                Some(one) => one.1 += 1,
                None => now.push((name, 1)),
            }
        }
        now.sort_by_key(|(_, times)| std::cmp::Reverse(*times));
        let mut now: Vec<String> = now.into_iter().map(|(name, _)| name).collect();
        if let Some((_, set)) = set.as_ref().filter(|_| *key == "web") {
            let app = there.get(set).or_else(|| there.get(&format!("{set}.desktop")));
            now = vec![app.map_or_else(|| printable(set.trim_start_matches('!'), LONG), |app| app.name.clone())];
            (by, id) = (By::User, app.map(|app| app.id.clone()).unwrap_or_default());
            // nothing else has to name it
            can.extend(app.filter(|app| !can.iter().any(|one| one.id == app.id)).cloned());
        }
        Default { key, now, by, id, can, gone }
    };
    let mut gone: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for list in lists.iter().filter(|list| list.own) {
        for (kind, ids) in &list.chosen {
            for id in ids.iter().filter(|id| !there.contains_key(*id)) {
                gone.entry(id.clone()).or_default().insert(kind.clone());
            }
        }
    }
    let gone = gone.into_iter().map(|(id, types)| Gone { id, types: types.into_iter().collect() }).collect();
    State { all: KINDS.iter().map(one).filter(|one| !one.can.is_empty() || !one.now.is_empty() || one.gone.is_some()).collect(), gone }
}

// ---------- changing it ---------------------------------------------------------------------

/// Changes the lines of one group. new: what becomes of the apps of a type. Nothing left: the line goes. put: types that get a line if they have none.
fn changed(text: &str, name: &str, put: &[&str], new: impl Fn(&str, Vec<String>) -> Vec<String>) -> String {
    let mut out: Vec<String> = vec![];
    let mut inside = false;
    let mut todo: Vec<&str> = put.to_vec();
    let mut end = None; // where new lines of the group go
    let line_of = |key: &str, ids: &[String]| format!("{key}={};", ids.join(";"));
    for line in text.lines() {
        let bare = line.trim();
        if bare.starts_with('[') {
            inside = bare == name;
        } else if let Some((key, value)) = bare.split_once('=').filter(|_| inside && !bare.starts_with('#')) {
            let key = key.trim();
            let ids: Vec<String> = value.split(';').map(str::trim).filter(|id| !id.is_empty()).map(String::from).collect();
            let now = new(key, ids.clone());
            todo.retain(|one| *one != key);
            if now != ids {
                if !now.is_empty() {
                    out.push(line_of(key, &now));
                    end = Some(out.len());
                }
                continue;
            }
        }
        out.push(line.into());
        if inside && !bare.is_empty() {
            end = Some(out.len());
        }
    }
    let fresh: Vec<String> =
        todo.iter().map(|key| (key, new(key, vec![]))).filter(|(_, ids)| !ids.is_empty()).map(|(key, ids)| line_of(key, &ids)).collect();
    if !fresh.is_empty() {
        let at = end.unwrap_or_else(|| {
            if out.last().is_some_and(|line| !line.trim().is_empty()) {
                out.push(String::new());
            }
            out.push(name.into());
            out.len()
        });
        out.splice(at..at, fresh);
    }
    out.join("\n") + "\n"
}

/// Writes it where a link leads to, and only if it is another one now.
fn save(file: &Path, old: Option<&str>, new: &str) -> io::Result<()> {
    if old.unwrap_or_default().trim_end() == new.trim_end() {
        return Ok(());
    }
    let real = if file.is_symlink() { fs::canonicalize(file)? } else { file.to_path_buf() };
    let mode = real.metadata().map_or(0o644, |m| m.permissions().mode() & 0o777);
    write(&real, new.as_bytes(), mode)
}

/// The user's own lists, whether they are there or not. The last one is the one that every desktop reads.
fn own(pc: &Pc) -> Vec<PathBuf> {
    let old = pc.data_home().join("applications"); // where they were for many years. They still count
    [old, pc.config_home()].iter().flat_map(|folder| names(pc).into_iter().map(|name| folder.join(name))).collect()
}

/// Has this app open all of it that it can. Nothing: as the system decides.
pub fn choose(pc: &Pc, key: &str, id: Option<&str>) -> io::Result<()> {
    let Some((_, types)) = KINDS.iter().find(|(name, _)| *name == key) else { return Err(io::ErrorKind::InvalidInput.into()) };
    let there = openers(pc);
    let app = match id {
        Some(id) => Some(there.get(id).ok_or(io::ErrorKind::NotFound)?),
        None => None,
    };
    let lists = lists(pc);
    let plasma = plasma(pc).filter(|_| key == "web");
    // the setting of Plasma can name one that no menu entry and no list names for this
    let of_plasma = |app: &Opener| plasma.as_ref().is_some_and(|(_, set)| *set == app.id || format!("{set}.desktop") == app.id);
    let mine: Vec<&str> = types.iter().filter(|t| app.is_none_or(|app| of_plasma(app) || opens(&lists, app, t))).copied().collect();
    let files = own(pc);
    // a list that can't be read must not be replaced by one that has only this in it
    for file in files.iter().chain(plasma.iter().map(|(file, _)| file)) {
        if file.symlink_metadata().is_ok() && text_of(file).is_none() {
            fs::File::open(file)?;
            return Err(io::Error::other(format!("{}: not a list, or too large", file.display())));
        }
    }
    for (n, file) in files.iter().enumerate() {
        let last = n + 1 == files.len();
        let old = text_of(file);
        let text = old.clone().unwrap_or_default();
        let put: &[&str] = if last && app.is_some() { &mine } else { &[] };
        let new = changed(&text, CHOSEN, put, |kind, ids| {
            if !mine.contains(&kind) {
                return ids;
            }
            // a list for one desktop would win over the one for all
            let Some(app) = app.filter(|_| last) else { return vec![] };
            let rest = ids.into_iter().filter(|id| *id != app.id && there.contains_key(id));
            [app.id.clone()].into_iter().chain(rest).collect()
        });
        let new = changed(&new, REMOVED, &[], |kind, mut ids| {
            ids.retain(|id| !(mine.contains(&kind) && app.is_some_and(|app| app.id == *id)));
            ids
        });
        if old.is_some() || last && app.is_some() {
            save(file, old.as_deref(), &new)?;
        }
    }
    if let Some((file, _)) = plasma {
        let old = text_of(&file).unwrap_or_default();
        save(&file, Some(&old), &changed(&old, "[General]", &[], |name, ids| if name == BROWSER { vec![] } else { ids }))?;
    }
    tell_plasma(pc);
    Ok(())
}

/// Takes the choices away that name these apps, if they are still gone.
pub fn repair(pc: &Pc, gone: &[String]) -> io::Result<()> {
    let there = openers(pc);
    for file in lists(pc).into_iter().filter(|list| list.own).map(|list| list.file) {
        let Some(old) = text_of(&file) else { continue };
        let without = |_: &str, mut ids: Vec<String>| {
            ids.retain(|id| there.contains_key(id) || !gone.contains(id));
            ids
        };
        save(&file, Some(&old), &changed(&changed(&old, CHOSEN, &[], without), ADDED, &[], without))?;
    }
    tell_plasma(pc);
    Ok(())
}

fn step(title: String, note: String, work: impl Fn(&Pc) -> io::Result<()> + Send + Sync + 'static) -> Fix {
    let act = job(move |pc, emit| match work(pc) {
        Ok(()) => ended::DONE,
        Err(e) => {
            emit.line(&tr!("The list couldn't be changed: {error}", error = crate::text::reason(&e)));
            ended::FAILED
        }
    });
    Fix { record: "tool".into(), group: String::new(), ..Fix::own("default-apps", title, note, act) }
}

/// app: nothing for what the system decides.
pub fn choose_step(one: &Default, app: Option<&Opener>) -> Fix {
    let (key, id, what) = (one.key, app.map(|app| app.id.clone()), kind_words(one.key));
    let title = match app {
        Some(app) => tr!("Open with {app}: {what}", app = app.name, what),
        None => tr!("Leave it to the system: {what}", what),
    };
    // Plasma can have a command there, which this page can't put back
    let command = one.by == By::User && one.id.is_empty() && !one.now.is_empty();
    let note = if command { tr!("This replaces the command that is set now: {command}", command = one.now.join(", ")) } else { String::new() };
    // otherwise nothing is lost by it, and the same button changes it back
    Fix { free: !command, ..step(title, note, move |pc| choose(pc, key, id.as_deref())) }
}

pub fn repair_step(gone: &[Gone]) -> Fix {
    let mut note: Vec<String> = gone.iter().map(|one| format!("  {}: {}", printable(&one.id, LONG), types_words(&one.types))).collect();
    note.push(tr!("These apps aren't on this PC any more. After this, your system or the next app in the list opens these files."));
    let ids: Vec<String> = gone.iter().map(|one| one.id.clone()).collect();
    step(tr!("Take away choices that lead nowhere"), note.join("\n"), move |pc| repair(pc, &ids))
}

/// "image/png, image/gif and 3 more"
pub fn types_words(types: &[String]) -> String {
    let short = |t: &String| printable(t.strip_prefix("x-scheme-handler/").unwrap_or(t), 80);
    let first = types.iter().take(4).map(short).collect::<Vec<_>>().join(", ");
    if types.len() > 4 { first + &tr!(" and {n} more", n = types.len() - 4) } else { first }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(pc: &Pc, id: &str, name: &str, exec: &str, types: &str) {
        let text = format!("[Desktop Entry]\nType=Application\nName={name}\nExec={exec} %U\nMimeType={types};\n");
        pc.put(&format!("/usr/share/applications/{id}.desktop"), text);
    }

    fn made(folder: &Path) -> Pc {
        let pc =
            Pc::pretend(folder).with_env("XDG_CURRENT_DESKTOP", "KDE").programs(&[("fox", 0, ""), ("bird", 0, ""), ("play", 0, ""), ("see", 0, "")]);
        entry(&pc, "fox", "Fox", "fox", "x-scheme-handler/http;x-scheme-handler/https;text/html;image/webp");
        entry(&pc, "bird", "Bird", "bird", "x-scheme-handler/http;x-scheme-handler/https;text/html;application/xhtml+xml");
        entry(&pc, "org.example.play", "Play", "play", "video/mp4;video/webm;audio/mpeg");
        entry(&pc, "see", "See", "see", "image/jpeg;image/png;image/webp");
        entry(&pc, "old", "Old", "/opt/old/run", "image/jpeg;video/mp4");
        pc
    }

    fn of<'a>(state: &'a State, key: &str) -> &'a Default {
        state.all.iter().find(|one| one.key == key).unwrap()
    }
    fn can(one: &Default) -> Vec<&str> {
        one.can.iter().map(|app| &app.name[..]).collect()
    }

    #[test]
    fn who_opens_what() {
        let folder = tempfile::tempdir().unwrap();
        let pc = made(folder.path());
        pc.put("/usr/share/applications/mimeapps.list", "[Default Applications]\ntext/html=fox.desktop\nx-scheme-handler/https=fox.desktop\n");
        let state = read(&pc);
        let web = of(&state, "web");
        assert_eq!(
            (web.now.clone(), web.by, &web.id[..], can(web)),
            (vec!["Fox".into(), "Bird".into()], By::System, "fox.desktop", vec!["Bird", "Fox"])
        );
        let videos = of(&state, "videos");
        assert_eq!(
            (videos.now.clone(), videos.by, can(videos)),
            (vec!["Play".to_string()], By::Nobody, vec!["Play"]),
            "its program is gone, so not Old"
        );
        assert!(state.gone.is_empty() && !state.all.iter().any(|one| one.key == "pdf"), "nothing opens it");
        // the user's own choice wins, and that for this desktop over the other
        pc.put(
            "/home/alex/.config/mimeapps.list",
            "[Added Associations]\nimage/png=see.desktop;\n\n[Default Applications]\nx-scheme-handler/https=bird.desktop;\n",
        );
        assert_eq!((of(&read(&pc), "web").by, &of(&read(&pc), "web").id[..]), (By::User, "bird.desktop"));
        pc.put("/home/alex/.config/kde-mimeapps.list", "[Default Applications]\nx-scheme-handler/https=gone.desktop;fox.desktop;\n");
        let state = read(&pc);
        assert_eq!((&of(&state, "web").id[..], of(&state, "web").gone.as_deref()), ("fox.desktop", Some("gone.desktop")));
        assert_eq!(state.gone, [Gone { id: "gone.desktop".into(), types: vec!["x-scheme-handler/https".into()] }]);
        // the setting of Plasma wins over all of them
        pc.put("/home/alex/.config/kdeglobals", "[General]\nBrowserApplication=bird.desktop\nfixed=Mono\n");
        assert_eq!(of(&read(&pc), "web").now, ["Bird"]);
        assert_eq!(of(&read(&pc), "web").can.iter().filter(|app| app.id == "bird.desktop").count(), 1);
        // it can be one that no other place names for this
        pc.put("/home/alex/.config/kdeglobals", "[General]\nBrowserApplication=see.desktop\n");
        let state = read(&pc);
        assert!(of(&state, "web").id == "see.desktop" && of(&state, "web").can.iter().any(|app| app.id == "see.desktop"));
        // and it stays so when it is chosen once more
        choose(&pc, "web", Some("see.desktop")).unwrap();
        assert_eq!((&of(&read(&pc), "web").id[..], plasma(&pc)), ("see.desktop", None));
        let app = of(&state, "web").can[0].clone();
        assert!(choose_step(of(&state, "web"), Some(&app)).free);
        pc.put("/home/alex/.config/kdeglobals", "[General]\nBrowserApplication=!fox -P work\n");
        let fix = choose_step(of(&read(&pc), "web"), Some(&app));
        assert!(!fix.free && fix.note.contains("fox -P work"), "{}", fix.note);
    }

    #[test]
    fn another_one_is_chosen() {
        let folder = tempfile::tempdir().unwrap();
        let pc = made(folder.path());
        let list = "# mine\n[Added Associations]\nimage/png=see.desktop;\n\n[Default Applications]\nimage/jpeg=old.desktop;see.desktop;\ntext/html=fox.desktop\n\n\
                    [Removed Associations]\ntext/html=bird.desktop;fox.desktop;\n";
        let file = pc.put("/home/alex/.config/mimeapps.list", list);
        let own = pc.put(
            "/home/alex/.config/kde-mimeapps.list",
            "[Default Applications]\nx-scheme-handler/https=fox.desktop\nvideo/mp4=org.example.play.desktop\n",
        );
        let globals = pc.put("/home/alex/.config/kdeglobals", "[General]\nBrowserApplication=fox.desktop\nfixed=Mono\n\n[Icons]\nTheme=x\n");
        choose(&pc, "web", Some("bird.desktop")).unwrap();
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "# mine\n[Added Associations]\nimage/png=see.desktop;\n\n[Default Applications]\nimage/jpeg=old.desktop;see.desktop;\n\
             text/html=bird.desktop;fox.desktop;\nx-scheme-handler/https=bird.desktop;\nx-scheme-handler/http=bird.desktop;\n\
             application/xhtml+xml=bird.desktop;\n\n[Removed Associations]\ntext/html=fox.desktop;\n"
        );
        assert_eq!(fs::read_to_string(&own).unwrap(), "[Default Applications]\nvideo/mp4=org.example.play.desktop\n");
        assert_eq!(fs::read_to_string(&globals).unwrap(), "[General]\nfixed=Mono\n\n[Icons]\nTheme=x\n");
        let state = read(&pc);
        assert_eq!((of(&state, "web").now.clone(), of(&state, "web").by), (vec!["Bird".to_string()], By::User));
        // the choice that leads nowhere goes, and the next one of that line counts
        assert_eq!(state.gone.iter().map(|g| &g.id[..]).collect::<Vec<_>>(), ["old.desktop"]);
        repair(&pc, &["old.desktop".into(), "see.desktop".into()]).unwrap();
        assert!(fs::read_to_string(&file).unwrap().contains("\nimage/jpeg=see.desktop;\n"), "one that is there stays");
        choose(&pc, "web", None).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert!(!text.contains("bird") && text.contains("[Default Applications]\nimage/jpeg=see.desktop;\n"), "{text}");
        // the place where these lists were before still counts, so the choice goes there as well
        let before = pc.put(
            "/home/alex/.local/share/applications/mimeapps.list",
            "[Default Applications]\nx-scheme-handler/https=bird.desktop\nvideo/mp4=x.desktop\n",
        );
        assert_eq!(of(&read(&pc), "web").by, By::User);
        choose(&pc, "web", None).unwrap();
        assert_ne!(of(&read(&pc), "web").by, By::User);
        assert_eq!(fs::read_to_string(&before).unwrap(), "[Default Applications]\nvideo/mp4=x.desktop\n");
        assert!(choose(&pc, "web", Some("gone.desktop")).is_err() && choose(&pc, "other", None).is_err());
    }

    /// A file manager lets the user take any app, also one whose menu entry doesn't name the type.
    #[test]
    fn an_app_that_does_not_name_the_type() {
        let folder = tempfile::tempdir().unwrap();
        let pc = made(folder.path());
        let list = pc.put("/home/alex/.config/mimeapps.list", "[Default Applications]\nvideo/mp4=see.desktop;\n");
        let state = read(&pc);
        assert_eq!((&of(&state, "videos").id[..], can(of(&state, "videos"))), ("see.desktop", vec!["Play", "See"]));
        choose(&pc, "videos", Some("org.example.play.desktop")).unwrap();
        assert_eq!(can(of(&read(&pc), "videos")), ["Play", "See"]);
        choose(&pc, "videos", Some("see.desktop")).unwrap();
        assert_eq!(&of(&read(&pc), "videos").id[..], "see.desktop");
        let text = fs::read_to_string(&list).unwrap();
        assert!(text.contains("\nvideo/mp4=see.desktop;org.example.play.desktop;\n"), "{text}");
    }

    #[test]
    fn the_first_choice_of_all() {
        let folder = tempfile::tempdir().unwrap();
        let pc = made(folder.path());
        choose(&pc, "pictures", None).unwrap();
        assert!(!pc.exists("/home/alex/.config/mimeapps.list"));
        choose(&pc, "pictures", Some("see.desktop")).unwrap();
        let text = fs::read_to_string(pc.path("/home/alex/.config/mimeapps.list")).unwrap();
        assert_eq!(text, "[Default Applications]\nimage/jpeg=see.desktop;\nimage/png=see.desktop;\nimage/webp=see.desktop;\n");
        assert_eq!(types_words(&["x-scheme-handler/http", "a/b", "c/d", "e/f", "g/h", "i/j"].map(String::from)), "http, a/b, c/d, e/f and 2 more");
    }
}
