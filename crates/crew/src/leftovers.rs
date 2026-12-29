// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Data that uninstalled Flatpak apps left in ~/.var/app.
//!
//! It can hold saves, documents and sign-ins, so the rule is: when anything about the installed apps isn't certain, nothing is offered.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};

use regex::Regex;

use crate::browsers::{ini, nice};
use crate::cleanup::{Group, Id, Pattern, Programs, Stat, delete, find, on_disk, shown, walk};
use crate::files::{mount_table, mounted_in, real_path};
use crate::keep::{self, Unreadable};
use crate::pc::{Emit, Pc, in_folder};
use crate::step::{Fix, ended, job};
use crate::text::{bytes_without_escapes, human};
use crate::tr;

pub(crate) const SYSTEM: &str = "/var/lib/flatpak";
const INSTALLATIONS: &str = "/etc/flatpak/installations.d";
const FSTAB: &str = "/etc/fstab";
/// Programs in a container (Distrobox, Toolbx) see the same home folder, but other apps.
const IN_CONTAINER: [&str; 3] = ["/run/.containerenv", "/.dockerenv", "/run/host/container-manager"];

/// Flatpak's own rule for app IDs: three parts or more, and a dash only in the last one.
static APP_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A(?:[A-Za-z_][A-Za-z0-9_]*\.){2,}[A-Za-z_][A-Za-z0-9_-]*\z").expect("a fixed pattern"));

pub fn is_app_id(text: &str) -> bool {
    text.len() <= 255 && APP_ID.is_match(text)
}

/// It can't be said for certain which apps are installed, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unknown(pub String);

fn not_read(file: &Path) -> Unknown {
    Unknown(tr!("{file} couldn't be read", file))
}

/// A link on the way to this place that leads to nothing, such as to a disk that isn't connected.
fn no_dead_link(path: &Path) -> Result<(), Unknown> {
    let dead = path.ancestors().find(|p| p.is_symlink() && !p.exists());
    dead.map_or(Ok(()), |link| Err(Unknown(tr!("{readlink} is missing", readlink = fs::read_link(link).unwrap_or_else(|_| link.into())))))
}

/// Where the user's own apps are, whatever the program that started this one says.
fn usual(pc: &Pc) -> PathBuf {
    pc.home.join(".local/share/flatpak")
}

/// Every place where Flatpak installs apps, with the option that makes flatpak look there.
pub fn installations(pc: &Pc) -> Result<Vec<(String, PathBuf)>, Unknown> {
    let own = |name: &str| pc.env(name).filter(|p| !p.is_empty()).map(PathBuf::from);
    let user = own("FLATPAK_USER_DIR").unwrap_or_else(|| own("XDG_DATA_HOME").unwrap_or_else(|| pc.home.join(".local/share")).join("flatpak"));
    let mut found = vec![("--user".to_string(), user), ("--system".to_string(), own("FLATPAK_SYSTEM_DIR").unwrap_or_else(|| pc.path(SYSTEM)))];
    found.iter().try_for_each(|(_, folder)| no_dead_link(folder))?;
    let more = pc.path(INSTALLATIONS);
    let files = match fs::read_dir(&more).and_then(|all| all.map(|e| e.map(|e| e.path())).collect::<Result<Vec<_>, _>>()) {
        Ok(files) => files,
        Err(e) if e.kind() == ErrorKind::NotFound && !more.is_symlink() => vec![],
        Err(_) => return Err(not_read(Path::new(INSTALLATIONS))),
    };
    for file in files.iter().filter(|p| p.as_os_str().as_bytes().ends_with(b".conf")) {
        let bad = || not_read(&pc.shown(file));
        let sections = fs::read(file).ok().and_then(|text| ini(&text)).ok_or_else(bad)?;
        if sections.iter().flat_map(|(_, lines)| lines).any(|(_, value)| value.is_none()) {
            return Err(bad());
        }
        for (section, lines) in sections {
            let Some(name) = section.strip_prefix("Installation \"").and_then(|s| s.strip_suffix('"')).filter(|n| !n.is_empty()) else { continue };
            let path = lines.into_iter().rev().find(|(key, _)| key == "path").and_then(|(_, value)| value).map(PathBuf::from);
            let folder = path.filter(|p| p.is_absolute()).ok_or_else(bad)?;
            if !pc.path(&folder).is_dir() {
                return Err(Unknown(tr!("{folder} is missing, is a disk not connected?", folder)));
            }
            found.push((format!("--installation={name}"), pc.path(folder)));
        }
    }
    for (_, folder) in &found {
        if let Some(missing) = not_mounted(pc, folder)? {
            return Err(Unknown(tr!("the disk for {missing} is not connected", missing)));
        }
    }
    Ok(found)
}

/// The place of the disk that this folder should be on, when that disk isn't there now.
pub(crate) fn not_mounted(pc: &Pc, folder: &Path) -> Result<Option<PathBuf>, Unknown> {
    let table = match fs::read(pc.path(FSTAB)) {
        Ok(table) => table,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(not_read(Path::new(FSTAB))),
    };
    let folder = real_path(folder);
    // read after the folder was looked up, because that can be what connects the disk. A row that only waits for that doesn't count
    let mounted: HashSet<PathBuf> = mount_table(pc).into_iter().filter(|m| m.kind != "autofs").map(|m| m.place).collect();
    let place = |row: &[u8]| {
        let mut words = row.split(u8::is_ascii_whitespace).filter(|w| !w.is_empty());
        let first = words.next().filter(|w| !w.starts_with(b"#"));
        first.and(words.next()).map(|w| PathBuf::from(OsStr::from_bytes(&bytes_without_escapes(w))))
    };
    let places = table.split(|b| *b == b'\n').filter_map(place).filter(|p| p.is_absolute() && p != Path::new("/"));
    let away = |place: &PathBuf| {
        let real = pc.path(place);
        folder.starts_with(&real) && !mounted.contains(&real)
    };
    Ok(places.into_iter().find(away))
}

fn lines(pc: &Pc, command: &[&str]) -> Result<HashSet<String>, Unknown> {
    let (code, text) = pc.run(["flatpak"].iter().chain(command).chain(&["--columns=application"]));
    if code != 0 {
        return Err(Unknown(tr!("the answer of \"flatpak {names}\" couldn't be read", names = command.join(" "))));
    }
    Ok(text.split_whitespace().map(String::from).collect())
}

/// The IDs of all installed and all running apps.
pub fn in_use(pc: &Pc) -> Result<HashSet<String>, Unknown> {
    if IN_CONTAINER.iter().any(|file| pc.exists(file)) {
        return Err(Unknown(tr!("this is a container, and the apps are installed outside it")));
    }
    if !pc.have("flatpak") {
        return Err(Unknown(tr!("flatpak isn't installed")));
    }
    let mut apps = lines(pc, &["ps"])?;
    // The program that started this one can have changed XDG_DATA_HOME, as some editors do for their terminals. Then flatpak doesn't see
    // what is in the usual place
    no_dead_link(&usual(pc))?;
    for (option, folder) in installations(pc)?.into_iter().chain([(String::new(), usual(pc))]) {
        if !option.is_empty() {
            apps.extend(lines(pc, &["list", &option])?);
        }
        let installed = folder.join("app");
        match fs::read_dir(&installed).and_then(|all| all.map(|e| e.map(|e| e.file_name())).collect::<Result<Vec<_>, _>>()) {
            Ok(names) => apps.extend(names.iter().map(|n| n.to_string_lossy().into_owned())),
            Err(e) if e.kind() == ErrorKind::NotFound => no_dead_link(&installed)?, // nothing was ever installed there
            Err(_) => return Err(not_read(&pc.shown(&folder))),
        }
    }
    Ok(apps)
}

/// What the apps are called, from the catalogs that Flatpak has already downloaded.
pub fn names(pc: &Pc, wanted: &BTreeSet<String>) -> HashMap<String, String> {
    let mut found = HashMap::new();
    let below = |folders: Vec<PathBuf>| folders.iter().flat_map(|f| in_folder(f)).collect::<Vec<_>>();
    let sources = below([pc.path(SYSTEM), usual(pc)].map(|p| p.join("appstream")).to_vec());
    for catalog in below(sources).iter().map(|p| p.join("active/appstream.xml.gz")).filter(|p| p.is_file()) {
        if wanted.iter().all(|app| found.contains_key(app)) {
            break;
        }
        read_catalog(pc, &catalog, wanted, &mut found);
    }
    found
}

/// The end of each app in a catalog, and more bytes than any app needs.
const END: &[u8] = b"</component>";
const TOO_LONG: usize = 16 * 1024 * 1024;

/// Reads one app at a time: unpacked, a catalog can have a hundred megabytes.
fn read_catalog(pc: &Pc, catalog: &Path, wanted: &BTreeSet<String>, found: &mut HashMap<String, String>) {
    let words = [OsStr::new("gzip"), OsStr::new("-dc"), catalog.as_os_str()];
    let Some(mut command) = pc.command(&words) else { return };
    pc.types(&words);
    let Ok(mut child) = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else { return };
    if let Some(pipe) = child.stdout.take() {
        let (mut text, mut part) = (BufReader::with_capacity(1 << 16, pipe), vec![]);
        while part.len() < TOO_LONG && text.read_until(b'>', &mut part).is_ok_and(|n| n > 0) {
            if part.ends_with(END) {
                let (id, name) = about(&String::from_utf8_lossy(&part));
                let app = id.strip_suffix(".desktop").unwrap_or(&id);
                if wanted.contains(app) && !found.contains_key(app) {
                    found.insert(app.into(), name.unwrap_or_else(|| last_part(app)));
                }
                part.clear();
            }
        }
    }
    let _ = child.kill(); // when it is left early
    let _ = child.wait();
}

/// The id of an app and its name in English, from its part of a catalog. Only what stands directly in it: the id and the name of
/// something else can be further inside.
fn about(part: &str) -> (String, Option<String>) {
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<(/?)([A-Za-z_][^\s<>/]*)([^<>]*?)(/?)>").expect("a fixed pattern"));
    let part = part.rfind("<component ").or_else(|| part.rfind("<component>")).map_or("", |at| &part[at..]);
    let (mut id, mut name, mut depth) = (None, None, 0);
    for tag in TAG.captures_iter(part) {
        let (whole, is_end) = (tag.get(0).map_or(0, |m| m.end()), !tag[1].is_empty());
        if is_end {
            depth -= 1;
        } else if tag[4].is_empty() {
            depth += 1;
        }
        if is_end || depth != 2 {
            continue;
        }
        let text = || Some(plain(part[whole..].split('<').next()?.trim())).filter(|t| !t.is_empty());
        match &tag[2] {
            "id" => id = id.or_else(text),
            "name" if tag[3].trim().is_empty() => name = name.or_else(text),
            _ => {}
        }
    }
    (id.unwrap_or_default(), name)
}

/// The text without the marks of XML.
fn plain(text: &str) -> String {
    static MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"&(#x[0-9A-Fa-f]+|#[0-9]+|[a-z]+);").expect("a fixed pattern"));
    let letter = |code: &str| match code {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => match code.strip_prefix("#x") {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => code.strip_prefix('#').and_then(|n| n.parse().ok()),
        }
        .and_then(char::from_u32),
    };
    MARK.replace_all(text, |m: &regex::Captures| letter(&m[1]).map_or_else(|| m[0].to_string(), String::from)).into_owned()
}

/// "org.example.My-app" as "My app"
fn last_part(app: &str) -> String {
    nice(app.rsplit('.').next().unwrap_or_default())
}

/// Its folder, when it is a real folder on the same disk as the others.
pub(crate) fn folder_of(pc: &Pc, app: &str) -> Option<PathBuf> {
    let same_disk = |p: &Path| Some(p.parent()?.metadata().ok().map(|m| Stat::from(&m))?.dev);
    let is_real = |p: &PathBuf| Stat::of(p).is_ok_and(|st| st.is_dir() && Some(st.dev) == same_disk(p));
    find(pc, Pattern::exact(&Path::new(".var/app").join(app))).into_iter().find(is_real)
}

pub(crate) fn all_files(pc: &Pc, path: &Path) -> impl Iterator<Item = Stat> + use<> {
    walk(pc, path, 0.0, &HashSet::new()).map(|(_, st)| st)
}

pub(crate) fn open_inside(pc: &Pc, path: &Path, now: &Programs) -> bool {
    all_files(pc, path).any(|st| now.in_use().contains(&st.id()))
}

/// One for each app whose data is still there. Reads only.
pub fn fixes(pc: &Pc, now: &Programs) -> Result<Vec<Fix>, Unreadable> {
    let never = keep::guard(pc)?;
    let is_offered = |path: &PathBuf| {
        let app = path.file_name()?.to_str()?;
        (is_app_id(app) && folder_of(pc, app).is_some() && !never.near(path)).then(|| app.to_string())
    };
    let mut apps: BTreeSet<String> = find(pc, ".var/app/*").iter().filter_map(is_offered).collect();
    if apps.is_empty() {
        return Ok(vec![]);
    }
    match in_use(pc) {
        Ok(used) => apps.retain(|app| !used.contains(app)),
        Err(Unknown(e)) => {
            let title = tr!("Data of uninstalled Flatpak apps");
            let blocked = tr!("Not checked: {e}", e);
            return Ok(vec![Fix {
                root: false,
                group: Group::Permanent.word().into(),
                deletes: true,
                blocked,
                ..Fix::admin("leftovers", title, "")
            }]);
        }
    }
    let known = if apps.is_empty() { HashMap::new() } else { names(pc, &apps) };
    let rests = |app: &&String| folder_of(pc, app).is_some_and(|folder| !open_inside(pc, &folder, now) && !mounted_in(pc, &folder));
    Ok(apps.iter().filter(rests).map(|app| as_fix(pc, app, known.get(app).cloned().unwrap_or_else(|| last_part(app)))).collect())
}

/// Checks everything again, and says why it stays.
fn may_go(pc: &Pc, app: &str, path: &Path, emit: &mut dyn Emit) -> bool {
    let path = shown(pc, path);
    let why = match in_use(pc) {
        Ok(used) if used.contains(app) => tr!("{app} is installed or running, so its data stays.", app),
        Err(Unknown(e)) => tr!("Nothing was deleted: {e}.", e),
        Ok(_) => match folder_of(pc, app) {
            None => tr!("{path} is gone, or not a normal folder any more.", path),
            Some(folder) if open_inside(pc, &folder, &Programs::now(pc)) => tr!("A program has files in {path} open, so it stays.", path),
            Some(folder) if mounted_in(pc, &folder) => tr!("Another disk or folder is mounted in {path}, so it stays.", path),
            Some(_) => return true,
        },
    };
    emit.line(&why);
    false
}

/// Is this the folder of Steam, or the one that it is in? Beside its settings, that has the games.
pub fn holds_games(path: &Path) -> bool {
    ["", "debian-installation", "data/Steam", ".local/share/Steam", "common/.local/share/Steam"]
        .iter()
        .any(|steam| path.join(steam).join("steamapps").is_dir())
}

pub fn about_games() -> String {
    tr!("The installed games are in it, and what they have saved in Proton's folders, which often is nowhere else.")
}

fn as_fix(pc: &Pc, app: &str, name: String) -> Fix {
    let path = pc.home.join(".var/app").join(app);
    let approved: Arc<Mutex<Option<Id>>> = Arc::default(); // the folder that was shown
    let (for_list, for_act) = ((app.to_string(), path.clone(), approved.clone()), (app.to_string(), path.clone(), approved));
    let preview = job(move |pc, emit| {
        let (app, path, approved) = &for_list;
        let mut approved = approved.lock().unwrap_or_else(|e| e.into_inner());
        *approved = None;
        if !may_go(pc, app, path, emit) {
            return ended::BLOCKED;
        }
        *approved = Stat::of(path).ok().map(|st| st.id());
        for part in in_folder(path) {
            emit.line(&format!("{}  {}", shown(pc, &part), human(all_files(pc, &part).map(|st| on_disk(&st)).sum::<u64>())));
        }
        ended::DONE
    });
    let act = job(move |pc, emit| {
        let (app, path, approved) = &for_act;
        let wanted = approved.lock().unwrap_or_else(|e| e.into_inner()).take(); // one approval is good for one deletion
        if wanted.is_none() || !may_go(pc, app, path, emit) {
            return ended::BLOCKED;
        }
        if Stat::of(path).ok().map(|st| st.id()) != wanted {
            emit.line(&tr!("{path} is not the folder that was shown, so it stays.", path = shown(pc, path)));
            return ended::BLOCKED;
        }
        delete(pc, std::slice::from_ref(path), 0.0, emit)
    });
    let (size, newest) = all_files(pc, &path).fold((0, 0.0f64), |(size, newest), st| (size + on_disk(&st), newest.max(st.mtime)));
    let mut note = tr!("{app} is not installed on this system. ", app);
    if newest > 0.0 {
        note += &tr!("Last changed {time}. ", time = crate::text::date(newest, "%Y-%m-%d"));
    }
    if holds_games(&path) {
        note += &format!("{} ", about_games());
    }
    note += &tr!("Its data can hold saves, documents and sign-ins, and the app would use it again if you reinstall it. This can't be undone");
    Fix {
        preview: Some(preview),
        has_preview: true,
        group: Group::Permanent.word().into(),
        deletes: true,
        size,
        ..Fix::own(format!("leftover-{app}"), tr!("{name}: data of an uninstalled Flatpak app", name), note, act)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::{Home, act, list, root};
    use std::fs::Permissions;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::process::Command;

    const OLD: &str = "org.example.Old";

    /// A PC with a made-up flatpak, which answers from the files in /lists: user, system, one for each extra installation, and ps.
    /// "fail" as the content makes it fail.
    struct Flat(Home);

    impl Flat {
        fn new() -> Flat {
            let mut home = Home::new();
            let lists = home.pc.path("/lists");
            home.pc = home.pc.clone().answers(move |cmd| {
                let name = match cmd {
                    ["flatpak"] => "none", // is it there?
                    ["flatpak", "ps", "--columns=application"] => "ps",
                    ["flatpak", "list", from, "--columns=application"] => from.trim_start_matches("--").trim_start_matches("installation="),
                    _ => return None,
                };
                let text = fs::read_to_string(lists.join(name)).unwrap_or_default();
                Some(if text == "fail" { (1, "error: broken".into()) } else { (0, text) })
            });
            fs::create_dir_all(home.pc.path(SYSTEM).join("app")).unwrap();
            let flat = Flat(home);
            flat.says("user", "org.example.Mine\n");
            flat.says("system", "org.example.Shared\norg.example.Platform\n");
            [OLD, "org.example.Mine", "org.example.Shared"].iter().for_each(|app| flat.data(app));
            flat
        }

        fn says(&self, list: &str, text: &str) {
            self.0.pc.put(&format!("/lists/{list}"), text);
        }

        fn data(&self, app: &str) {
            self.0.put(&format!(".var/app/{app}/data/saves/game.sav"), [b'x'; 5000]);
        }

        fn save(&self) -> PathBuf {
            self.0.path(".var/app/org.example.Old/data/saves/game.sav")
        }

        fn fixes(&self) -> Vec<Fix> {
            fixes(&self.0.pc, &Programs::now(&self.0.pc)).unwrap()
        }

        /// The apps that can be ticked.
        fn offered(&self) -> String {
            let names = self.fixes().into_iter().filter(|f| f.blocked.is_empty()).map(|f| f.title.split(':').next().unwrap().to_string());
            names.collect::<Vec<_>>().join(", ")
        }

        fn fix(&self) -> Fix {
            self.fixes().into_iter().find(|f| f.id.contains(OLD)).unwrap()
        }

        /// Nothing can be ticked, and this is why.
        fn unknown(&self, why: &str) {
            let fixes = self.fixes();
            assert!(fixes.len() == 1 && fixes[0].blocked.contains(why) && fixes[0].job.is_none(), "{:?}", fixes.first().map(|f| &f.blocked));
            assert!(self.save().exists());
        }
    }

    // ---- what is offered ----

    #[test]
    fn only_apps_that_are_not_installed_anywhere() {
        let flat = Flat::new();
        assert_eq!(flat.offered(), "Old");
        let fix = flat.fix();
        assert!(fix.size > 4000);
        assert_eq!((fix.group.as_str(), fix.deletes, fix.root), ("permanent", true, false));
        let today = crate::text::date(crate::text::now(), "%Y-%m-%d");
        for words in [OLD, "not installed on this system", "can't be undone", &today] {
            assert!(fix.note.contains(words), "{words}: {}", fix.note);
        }
    }

    #[test]
    fn it_is_on_the_privacy_tab() {
        let flat = Flat::new();
        let system = crate::system::System::detect(&flat.0.pc);
        let all = crate::privacy::available(&flat.0.pc, &system, &mut |_| {}).unwrap();
        assert!(all.iter().any(|f| f.id == format!("leftover-{OLD}")));
    }

    #[test]
    fn an_extra_installation_counts() {
        let flat = Flat::new();
        let extra = flat.0.pc.path("/extra disk");
        fs::create_dir_all(extra.join("app")).unwrap();
        flat.0.pc.put("/etc/flatpak/installations.d/extra.conf", "[Installation \"extra\"]\nPath=/extra disk\nDisplayName=Extra\n");
        flat.says("extra", OLD);
        assert_eq!(flat.offered(), "");
        flat.says("extra", "");
        assert_eq!(flat.offered(), "Old");
        fs::create_dir(extra.join("app").join(OLD)).unwrap(); // the list doesn't name it, but its folder is there
        assert_eq!(flat.offered(), "");
    }

    /// The terminal in some editors that are Snap apps has a folder of its own for data, and flatpak finds no apps there.
    #[test]
    fn a_program_that_changed_where_data_is() {
        let mut flat = Flat::new();
        fs::create_dir_all(flat.0.path(".local/share/flatpak/app/org.example.Mine")).unwrap();
        flat.says("user", "");
        flat.0.pc = flat.0.pc.clone().with_env("XDG_DATA_HOME", flat.0.path("snap/editor/9/.local/share"));
        assert_eq!(flat.offered(), "Old");
    }

    #[test]
    fn an_app_folder_counts_as_installed() {
        let flat = Flat::new();
        fs::create_dir(flat.0.pc.path(SYSTEM).join("app").join(OLD)).unwrap();
        assert_eq!(flat.offered(), "");
    }

    // ---- when it can't be known ----

    #[test]
    fn nothing_without_flatpak() {
        let mut flat = Flat::new();
        flat.0.pc = flat.0.pc.clone().programs(&[]);
        flat.unknown("flatpak isn't installed");
        let nothing = Home::new();
        assert!(fixes(&nothing.pc, &Programs::now(&nothing.pc)).unwrap().is_empty());
    }

    #[test]
    fn nothing_when_a_list_fails() {
        let flat = Flat::new();
        for name in ["user", "system", "ps"] {
            let before = fs::read_to_string(flat.0.pc.path("/lists").join(name)).unwrap_or_default();
            flat.says(name, "fail");
            flat.unknown("couldn't be read");
            flat.says(name, &before);
        }
        assert_eq!(flat.offered(), "Old");
    }

    /// Such as apps on a disk that isn't connected.
    #[test]
    fn nothing_when_an_extra_installation_is_away() {
        let flat = Flat::new();
        for (text, why) in [
            ("[Installation \"usb\"]\nPath=/nowhere/flatpak\n", "/nowhere/flatpak"),
            ("not a list of installations", "usb.conf"),
            ("[Installation \"usb\"]\nDisplayName=No path\n", "usb.conf"),
            ("[Installation \"usb\"]\nPath=relative\n", "usb.conf"),
            ("[Installation \"usb\"]\nPath\n", "usb.conf"),
        ] {
            flat.0.pc.put("/etc/flatpak/installations.d/usb.conf", text);
            flat.unknown(why);
        }
    }

    #[test]
    fn nothing_when_settings_are_unreadable() {
        if root() {
            return; // root can read everything
        }
        let flat = Flat::new();
        let table = flat.0.pc.put("/etc/fstab", "");
        for what in [flat.0.pc.path(INSTALLATIONS), table] {
            if !what.exists() {
                fs::create_dir_all(&what).unwrap();
            }
            fs::set_permissions(&what, Permissions::from_mode(0o0)).unwrap();
            flat.unknown("couldn't be read");
            fs::set_permissions(&what, Permissions::from_mode(0o700)).unwrap();
        }
        assert_eq!(flat.offered(), "Old");
    }

    #[test]
    fn nothing_when_apps_are_on_a_disk_that_is_away() {
        let flat = Flat::new();
        fs::create_dir_all(flat.0.path(".local/share/flatpak")).unwrap();
        // the folder itself, the one with the apps in it, and one on the way
        for link in [".local/share/flatpak/app", ".local/share/flatpak", ".local/share"] {
            let link = flat.0.path(link);
            if link.exists() {
                fs::remove_dir(&link).unwrap();
            }
            symlink("/nowhere/flatpak", &link).unwrap();
            flat.unknown("/nowhere/flatpak");
            fs::remove_file(&link).unwrap();
        }
        assert_eq!(flat.offered(), "Old");
    }

    /// Distrobox and Toolbx show the same home folder, but not the apps of the PC.
    #[test]
    fn inside_a_container() {
        let flat = Flat::new();
        flat.0.pc.put("/run/.containerenv", "");
        flat.unknown("this is a container");
    }

    #[test]
    fn a_disk_with_apps_that_is_not_mounted() {
        let flat = Flat::new();
        let disk = flat.0.pc.path("/games disk");
        fs::create_dir_all(disk.join("flatpak")).unwrap(); // the empty mount point can hold a folder with this name
        flat.0.pc.put("/etc/flatpak/installations.d/a.conf", "[Installation \"games\"]\nPath=/games disk/flatpak\n");
        assert_eq!(flat.offered(), "Old");
        flat.0.pc.put("/etc/fstab", "# games\nUUID=0 / ext4 defaults 0 1\n\nUUID=1 /games\\040disk ext4 defaults,nofail 0 2\n");
        flat.unknown("games disk is not connected");
        // it is there by now, also when it is another folder of the same disk. But not when it only waits for that
        for (kind, offered) in [("autofs", ""), ("ext4", "Old")] {
            let place = disk.display().to_string().replace(' ', "\\040");
            flat.0.pc.put("/proc/self/mountinfo", format!("20 1 8:1 / / rw - ext4 /dev/sda1 rw\n31 20 8:1 /x {place} rw - {kind} /dev/sda1 rw\n"));
            assert_eq!(flat.offered(), offered, "{kind}");
        }
    }

    // ---- what is never touched ----

    #[test]
    fn links_and_odd_names_are_left_out() {
        let flat = Flat::new();
        let letter = flat.0.put("Documents/letter", "x");
        let apps = flat.0.path(".var/app");
        symlink(letter.parent().unwrap(), apps.join("org.example.Linked")).unwrap();
        for name in ["backup", "org.example", "org..x", "org.example.has space", "org.1example.App", "org.ex-ample.App", ".hidden.a.b"] {
            flat.data(name);
        }
        fs::write(apps.join("org.example.File"), "x").unwrap();
        flat.data("org.example.With-dash");
        assert_eq!(flat.offered(), "Old, With dash");
        let long = |n: usize| format!("org.example.{}", "a".repeat(n));
        assert!(is_app_id(&long(243)) && !is_app_id(&long(244)) && !is_app_id("org.example.App\n"));
    }

    #[test]
    fn the_whole_folder_can_be_a_link() {
        let flat = Flat::new();
        let elsewhere = flat.0.pc.path("/elsewhere");
        fs::rename(flat.0.path(".var/app"), &elsewhere).unwrap();
        symlink(elsewhere, flat.0.path(".var/app")).unwrap();
        assert_eq!(flat.offered(), "");
    }

    #[test]
    fn apps_that_run_and_files_that_are_open() {
        let flat = Flat::new();
        flat.says("ps", OLD);
        assert_eq!(flat.offered(), "");
        flat.says("ps", "");
        // open, or a program that runs from there
        for (open, in_memory) in [(vec![flat.save()], vec![]), (vec![], vec![flat.save()])] {
            let fix = flat.fix();
            assert_eq!(list(&flat.0.pc, &fix).0, 0);
            let paths = |all: &[PathBuf]| all.to_vec();
            let (open, in_memory) = (paths(&open), paths(&in_memory));
            let process = flat.0.process(
                "game",
                &open.iter().map(PathBuf::as_path).collect::<Vec<_>>(),
                &in_memory.iter().map(PathBuf::as_path).collect::<Vec<_>>(),
            );
            assert_eq!(flat.offered(), "");
            assert_eq!(act(&flat.0.pc, &fix).0, ended::BLOCKED);
            fs::remove_dir_all(process).unwrap();
        }
        assert_eq!(flat.offered(), "Old");
        assert!(flat.save().exists());
    }

    // ---- deleting ----

    /// Such as a games library that was made visible to the app. It isn't the app's data.
    #[test]
    fn a_folder_that_is_mounted_there() {
        let flat = Flat::new();
        let fix = flat.fix();
        assert_eq!(list(&flat.0.pc, &fix).0, 0);
        flat.0.mounted(&[".var/app/org.example.Old/data/saves"]);
        assert_eq!(flat.offered(), "");
        let (code, said) = act(&flat.0.pc, &fix);
        assert_eq!(code, ended::BLOCKED);
        assert!(said.last().unwrap().contains("mounted") && flat.save().exists());
    }

    #[test]
    fn deletes_only_that_folder() {
        let flat = Flat::new();
        let fix = flat.fix();
        assert_eq!(act(&flat.0.pc, &fix).0, ended::BLOCKED); // not without its list
        assert!(flat.save().exists());
        let (code, shown) = list(&flat.0.pc, &fix);
        assert!(code == 0 && shown.join("\n").contains("~/.var/app/org.example.Old/data  "), "{shown:?}");
        let (code, said) = act(&flat.0.pc, &fix);
        assert_eq!(code, 0, "{said:?}");
        let apps = flat.0.path(".var/app");
        assert_eq!(in_folder(&apps), ["org.example.Mine", "org.example.Shared"].map(|name| apps.join(name)));
        flat.data(OLD);
        assert_eq!(act(&flat.0.pc, &fix).0, ended::BLOCKED); // one approval, one deletion
        assert!(flat.save().exists());
    }

    #[test]
    fn games_are_named() {
        let flat = Flat::new();
        let steam = "com.valvesoftware.Steam";
        flat.data(steam);
        let note = |flat: &Flat| flat.fixes().into_iter().find(|f| f.id.contains(steam)).unwrap().note;
        assert!(!note(&flat).contains("games"));
        flat.0.put(&format!(".var/app/{steam}/data/Steam/steamapps/appmanifest_10.acf"), "x");
        assert!(note(&flat).contains("The installed games are in it"), "{}", note(&flat));
        let home = Home::new();
        for (folder, inside) in
            [(".local/share/Steam", "steamapps"), (".steam", "debian-installation/steamapps"), ("snap/steam", "common/.local/share/Steam/steamapps")]
        {
            assert!(!holds_games(&home.path(folder)));
            home.put(&format!("{folder}/{inside}/x"), "x");
            assert!(holds_games(&home.path(folder)), "{folder}");
        }
    }

    /// Between the list and the click the app can be installed again, started, or swapped for something else; the lists can fail.
    #[test]
    fn everything_is_checked_again() {
        let changes: [fn(&Flat); 6] = [
            |flat| flat.says("user", OLD),
            |flat| flat.says("ps", OLD),
            |flat| flat.says("system", "fail"),
            |flat| {
                let (folder, moved) = (flat.0.path(".var/app").join(OLD), flat.0.path("moved"));
                fs::rename(&folder, &moved).unwrap();
                symlink(moved, folder).unwrap();
            },
            |flat| {
                fs::rename(flat.0.path(".var/app").join(OLD), flat.0.path("moved")).unwrap();
                flat.data(OLD);
            },
            |flat| flat.0.damage(),
        ];
        for (n, change) in changes.iter().enumerate() {
            let flat = Flat::new();
            let fix = flat.fix();
            assert_eq!(list(&flat.0.pc, &fix).0, 0);
            change(&flat);
            let (code, said) = act(&flat.0.pc, &fix);
            assert_eq!(code, if n == 5 { ended::KEPT } else { ended::BLOCKED }, "{n}: {said:?}");
            assert!(flat.save().exists(), "{n}");
        }
    }

    #[test]
    fn data_on_the_never_touch_list() {
        let flat = Flat::new();
        flat.data("org.example.Two");
        for kept in [".var/app/org.example.Old", ".var/app/org.example.Old/data/saves"] {
            flat.0.keep(&[kept]);
            assert_eq!(flat.offered(), "Two");
        }
    }

    // ---- names ----

    #[test]
    fn names_from_the_app_catalog() {
        let mut flat = Flat::new();
        flat.0.pc = flat.0.pc.clone().with_env("PATH", std::env::var("PATH").unwrap());
        let catalog = flat.0.pc.path("/var/lib/flatpak/appstream/flathub/x86_64/active/appstream.xml.gz");
        let text = flat.0.put(
            "appstream.xml",
            format!(
                "<?xml version=\"1.0\"?><components>
                 <component type=\"desktop\"><id>org.example.Other</id><name>Other</name></component>
                 <component type=\"desktop\"><provides><id>org.example.Mine</id></provides><id>{OLD}.desktop</id><developer><name>Maker</name></developer><icon/>
                 <name xml:lang=\"de\">Altes Spiel</name><name>Old &amp; Gold&#33;</name></component></components>"
            ),
        );
        fs::create_dir_all(catalog.parent().unwrap()).unwrap();
        let Ok(packed) = Command::new("gzip").arg("-c").arg(text).output() else { return };
        fs::write(&catalog, packed.stdout).unwrap();
        assert_eq!(flat.offered(), "Old & Gold!");
        fs::write(&catalog, "damaged").unwrap();
        assert_eq!(flat.offered(), "Old");
    }
}
