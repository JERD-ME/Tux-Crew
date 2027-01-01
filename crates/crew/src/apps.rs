// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The apps that are installed, as the app menu knows them: which package or Flatpak each one is, and where it keeps its files. Reads only.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use crate::browsers::{self, Browser};
use crate::cleanup::{Pattern, find};
use crate::leftovers::is_app_id;
use crate::pc::{Pc, in_folder};
use crate::startup;
use crate::system::Pm;

/// Where Flatpak and Snap put the menu entries of their apps, without "applications" behind it.
pub const FLATPAKS: &str = "/var/lib/flatpak/exports/share";
pub const SNAPS: &str = "/var/lib/snapd/desktop";
const SYSTEM: [&str; 2] = ["/usr/local/share", "/usr/share"];
const WRAPPERS: [&str; 15] =
    ["env", "sh", "bash", "python", "python3", "perl", "java", "flatpak", "snap", "sudo", "pkexec", "gtk-launch", "xdg-open", "wine", "electron"];
/// Names of folders that no app has for itself.
const NO_NAMES: [&str; 7] = ["config", "cache", "local", "applications", "data", "settings", "system"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Flatpak,
    Snap,
    Package,
    Other,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::Flatpak => "Flatpak",
            Kind::Snap => "Snap",
            Kind::Package => "package",
            Kind::Other => "other",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    /// The name of its file in the menu, without the ending.
    pub id: String,
    pub name: String,
    pub file: PathBuf,
    pub kind: Kind,
    /// The Flatpak ID or the snap's name.
    pub key: String,
    /// What it starts.
    pub program: String,
    /// What its window calls itself.
    pub window: String,
    /// The program as the menu names it, often a path.
    pub start: String,
}

/// Where the menu looks. The first one with a name wins.
pub fn folders(pc: &Pc) -> Vec<PathBuf> {
    let own = pc.data_home();
    let listed = pc.env("XDG_DATA_DIRS").unwrap_or_default();
    let mut found = vec![own.clone(), own.join("flatpak/exports/share")];
    found.extend(listed.split(':').map(PathBuf::from).filter(|p| p.is_absolute()));
    found.extend(SYSTEM.iter().chain([&FLATPAKS, &SNAPS]).map(|p| pc.path(p)));
    let mut seen = HashSet::new();
    found.into_iter().filter(|p| seen.insert(p.clone())).map(|p| p.join("applications")).collect()
}

/// The words of a command line, as a shell would see them. None: a quote is never closed.
pub fn words_of(line: &str) -> Option<Vec<String>> {
    let (mut words, mut word, mut letters) = (vec![], None::<String>, line.chars());
    while let Some(c) = letters.next() {
        match c {
            _ if c.is_whitespace() => words.extend(word.take()),
            '\'' | '"' => {
                let word = word.get_or_insert_default();
                loop {
                    match letters.next()? {
                        end if end == c => break,
                        '\\' if c == '"' => match letters.next()? {
                            escaped @ ('"' | '\\') => word.push(escaped),
                            other => word.extend(['\\', other]),
                        },
                        other => word.push(other),
                    }
                }
            }
            '\\' => word.get_or_insert_default().push(letters.next()?),
            _ => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    Some(words)
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or_default()
}

/// What "env" starts: the words from the program on. The options of env and the settings that it makes stand in front of it. None: it can't be said.
pub fn behind_env(words: &[String]) -> Option<&[String]> {
    let is_setting = |word: &str| !word.starts_with(['/', '-']) && word.contains('=');
    let mut at = words.iter().position(|word| !is_setting(word))?;
    while file_name(&words[at]) == "env" {
        at += 1;
        loop {
            match words.get(at)?.as_str() {
                "-u" | "--unset" | "-C" | "--chdir" | "-a" | "--argv0" => at += 2,
                "-" | "-i" | "--ignore-environment" | "-0" | "--null" | "-v" | "--debug" | "--" => at += 1,
                word if word.starts_with("--unset=") || word.starts_with("--chdir=") || word.starts_with("-u") || is_setting(word) => at += 1,
                word if word.starts_with('-') => return None,
                _ => break,
            }
        }
    }
    Some(&words[at..])
}

/// The program in a command line of a menu entry, as it is written there.
pub fn program_of(line: &str) -> String {
    let mut words = words_of(line).unwrap_or_else(|| line.split_whitespace().map(String::from).collect());
    if let Some(after) = behind_env(&words) {
        words = after.to_vec();
    }
    words.into_iter().find(|w| !w.is_empty() && !w.contains('=') && !w.starts_with('-') && !WRAPPERS.contains(&file_name(w))).unwrap_or_default()
}

pub(crate) fn id_of(file: &Path, folder: &Path) -> String {
    let parts = file.strip_prefix(folder).unwrap_or(file).components().map(|c| c.as_os_str().to_string_lossy());
    parts.collect::<Vec<_>>().join("-")
}

/// The app of a menu entry. None: it is hidden, or not an app.
pub fn read(pc: &Pc, file: &Path, folder: &Path) -> Option<App> {
    let v = startup::values(&startup::read(file)?);
    let get = |name: &str| v.get(name).map(|w| w.trim()).unwrap_or_default();
    let yes = |name: &str| get(name).eq_ignore_ascii_case("true");
    if v.get("Type").is_some_and(|t| t != "Application") || get("Exec").is_empty() || yes("NoDisplay") || yes("Hidden") {
        return None;
    }
    let id = id_of(file, folder);
    let id = id.strip_suffix(".desktop").unwrap_or(&id).to_string();
    let snap = match get("X-SnapInstanceName") {
        "" if folder == pc.path(SNAPS).join("applications") => id.split('_').next().unwrap_or_default(),
        name => name,
    };
    let (kind, key) = if is_app_id(get("X-Flatpak")) {
        (Kind::Flatpak, get("X-Flatpak"))
    } else if !snap.is_empty() {
        let fine = snap.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-'));
        (Kind::Snap, if fine { snap } else { "" })
    } else {
        (Kind::Other, "")
    };
    let start = program_of(get("Exec"));
    let name = if get("Name").is_empty() { id.clone() } else { get("Name").into() };
    Some(App { name, file: file.into(), kind, key: key.into(), program: file_name(&start).into(), window: get("StartupWMClass").into(), start, id })
}

/// All menu entries in a folder and those in it, without following links to folders.
pub(crate) fn entries_in(folder: &Path) -> Vec<PathBuf> {
    let (mut found, mut todo) = (vec![], vec![folder.to_path_buf()]);
    while let Some(folder) = todo.pop() {
        for path in in_folder(&folder) {
            if path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                todo.push(path);
            } else if path.extension().is_some_and(|e| e == "desktop") {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

pub fn installed(pc: &Pc) -> Vec<App> {
    let mut found: BTreeMap<String, Option<App>> = BTreeMap::new();
    for folder in folders(pc) {
        for file in entries_in(&folder) {
            // none: hidden, and that also hides the same name further down
            found.entry(id_of(&file, &folder)).or_insert_with(|| read(pc, &file, &folder));
        }
    }
    let mut apps: Vec<App> = found.into_values().flatten().collect();
    apps.sort_by_cached_key(|a| (a.name.to_lowercase(), a.id.clone()));
    apps
}

pub fn is_package_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || "@._+-".contains(c))
}

fn ask(pc: &Pc, cmd: &[&str], files: &[&Path]) -> (i32, String) {
    pc.run(cmd.iter().map(OsString::from).chain(files.iter().map(|f| f.as_os_str().into())))
}

/// The name in a line of "dpkg-query -S", such as "paint:amd64, other: /usr/bin/paint", and the file.
fn owner_in(line: &str) -> Option<(&str, &str)> {
    let (names, path) = line.split_once(": ").filter(|_| !line.starts_with("diversion "))?;
    Some((names.split([',', ':']).next()?, path))
}

/// The package that a file came with.
pub fn package_of(pc: &Pc, file: &Path, pm: Pm) -> Option<String> {
    let path = std::fs::canonicalize(file).unwrap_or_else(|_| file.into());
    let (code, out) = match pm {
        Pm::Dnf | Pm::Zypper => ask(pc, &["rpm", "-qf", "--qf", "%{NAME}\n"], &[&path]),
        Pm::Apt => {
            let (mut code, mut out) = ask(pc, &["dpkg-query", "-S"], &[&path]);
            // a file from before /bin and /usr/bin became one
            if let Some(before) = before_usr(&path).filter(|_| code != 0) {
                (code, out) = ask(pc, &["dpkg-query", "-S"], &[&before]);
            }
            (code, out.lines().filter_map(|line| Some(owner_in(line)?.0)).next().unwrap_or_default().into())
        }
        Pm::Pacman => ask(pc, &["pacman", "-Qoq"], &[&path]),
        Pm::None => return None,
    };
    let name = out.lines().next().filter(|_| code == 0)?.trim();
    is_package_name(name).then(|| name.into())
}

/// Without the "/usr" that many packages don't know of yet: they still name files as if /lib wasn't a link into it.
fn before_usr(path: &Path) -> Option<PathBuf> {
    Some(Path::new("/").join(path.strip_prefix("/usr").ok()?))
}

/// The same for many files at once, which is much faster than one after the other.
pub fn packages_of(pc: &Pc, files: &[PathBuf], pm: Pm) -> HashMap<PathBuf, String> {
    let real = |file: &Path| std::fs::canonicalize(file).ok().filter(|real| real != file);
    let apt = |path: Option<PathBuf>| path.filter(|_| pm == Pm::Apt).and_then(|path| before_usr(&path));
    // the ways in which a package can name a file, each only for those that nothing was found for until then
    let ways: [&dyn Fn(&Path) -> Option<PathBuf>; 4] = [&|f| Some(f.into()), &|f| apt(Some(f.into())), &|f| real(f), &|f| apt(real(f))];
    let mut found: HashMap<PathBuf, String> = HashMap::new();
    // rpm says nothing at all about one that has gone, and the lines of its answer are told apart by their number
    let can_be_asked = |file: &PathBuf| !matches!(pm, Pm::Dnf | Pm::Zypper) || file.symlink_metadata().is_ok();
    for way in ways {
        let open = files.iter().filter(|file| !found.contains_key(*file) && can_be_asked(file));
        let asked: Vec<(&PathBuf, PathBuf)> = open.filter_map(|file| Some((file, way(file)?))).collect();
        for part in asked.chunks(200) {
            let rows = owners_of(pc, &part.iter().map(|(_, path)| path.as_path()).collect::<Vec<_>>(), pm);
            for (file, path) in part {
                found.extend(rows.get(path).filter(|name| is_package_name(name)).map(|name| ((*file).clone(), name.clone())));
            }
        }
    }
    found
}

fn owners_of(pc: &Pc, paths: &[&Path], pm: Pm) -> HashMap<PathBuf, String> {
    static OWNED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(/.+) is owned by (\S+) \S+$").expect("a pattern that is tested"));
    match pm {
        Pm::Dnf | Pm::Zypper => {
            let out = ask(pc, &["rpm", "-qf", "--qf", "%{NAME}\n"], paths).1;
            let names: Vec<&str> = out.lines().collect();
            if names.len() == paths.len() || paths.len() == 1 {
                return paths.iter().map(|path| path.to_path_buf()).zip(names.into_iter().map(String::from)).collect();
            }
            // one of them belongs to two packages, and the answer doesn't say which: half of them at a time
            let (one, other) = paths.split_at(paths.len() / 2);
            owners_of(pc, one, pm).into_iter().chain(owners_of(pc, other, pm)).collect()
        }
        Pm::Apt => ask(pc, &["dpkg-query", "-S"], paths).1.lines().filter_map(owner_in).map(|(name, path)| (path.into(), name.into())).collect(),
        Pm::Pacman => ask(pc, &["pacman", "-Qo"], paths).1.lines().filter_map(|l| OWNED.captures(l)).map(|m| (m[1].into(), m[2].into())).collect(),
        Pm::None => HashMap::new(),
    }
}

/// All packages that it can't do without: the one of its menu entry, also when a menu editor has put a copy in front of it, and the one of
/// its program, which is often another one.
pub fn packages(pc: &Pc, app: &App, pm: Pm) -> Vec<String> {
    let entries = folders(pc).into_iter().map(|f| f.join(format!("{}.desktop", app.id))).filter(|f| f.symlink_metadata().is_ok());
    owners(pc, [app.file.clone()].into_iter().chain(entries).collect(), &[&app.start], pm)
}

fn owners(pc: &Pc, mut files: Vec<PathBuf>, programs: &[&str], pm: Pm) -> Vec<String> {
    for program in programs.iter().filter(|p| !p.is_empty()).filter_map(|p| pc.which(p)) {
        files.push(program.clone());
        files.extend(std::fs::canonicalize(program));
    }
    let (mut asked, mut found) = (HashSet::new(), vec![]);
    for file in files.into_iter().filter(|f| !f.starts_with(&pc.home)) {
        if asked.insert(file.clone())
            && let Some(name) = package_of(pc, &file, pm).filter(|n| !found.contains(n))
        {
            found.push(name);
        }
    }
    found
}

/// The names of all packages that are installed. Nothing when that can't be found out.
pub fn every_package(pc: &Pc, pm: Pm) -> BTreeSet<String> {
    let (code, out) = match pm {
        Pm::Dnf | Pm::Zypper => pc.run(["rpm", "-qa", "--qf", "%{NAME}\n"]),
        Pm::Apt => pc.run(["dpkg-query", "-W", "-f", "${Package}\\n"]),
        Pm::Pacman => pc.run(["pacman", "-Qq"]),
        Pm::None => return BTreeSet::new(),
    };
    if code == 0 { out.split_whitespace().map(String::from).collect() } else { BTreeSet::new() }
}

/// The same without those of which only the settings are left, which dpkg names, too.
pub fn installed_packages(pc: &Pc, pm: Pm) -> BTreeSet<String> {
    if pm != Pm::Apt {
        return every_package(pc, pm);
    }
    let (code, out) = pc.run(["dpkg-query", "-W", "-f", "${db:Status-Abbrev}\\t${Package}\\n"]);
    let name = |line: &str| line.split_once('\t').filter(|(state, _)| state.as_bytes().get(1) == Some(&b'i')).map(|(_, name)| name.trim().into());
    if code == 0 { out.lines().filter_map(name).collect() } else { BTreeSet::new() }
}

/// The packages and the snap of one of `browsers::find_all`, found by its programs and its entries in the menu.
pub fn of_browser(pc: &Pc, browser: &Browser, pm: Pm) -> Vec<String> {
    let names = browsers::names(browser);
    let its = |a: &App| a.kind != Kind::Flatpak && [&a.id, &a.program, &a.window, &a.key].iter().any(|n| names.contains(&n.to_lowercase()));
    let (snaps, others): (Vec<App>, Vec<App>) = installed(pc).into_iter().filter(its).partition(|a| a.kind == Kind::Snap);
    let programs: Vec<&str> = [&browser.id].into_iter().chain(&browser.processes).map(String::as_str).collect();
    let mut found: Vec<String> = snaps.into_iter().map(|a| a.key).filter(|key| !key.is_empty()).collect();
    found.extend(others.iter().flat_map(|a| packages(pc, a, pm)));
    found.extend(owners(pc, vec![], &programs, pm));
    let mut seen = HashSet::new();
    found.into_iter().filter(|p| seen.insert(p.clone())).collect()
}

/// Where it would keep its files, if it starts to.
pub fn later_folders(pc: &Pc, app: &App, owned: &[String]) -> Vec<PathBuf> {
    let usual = [pc.home.join(".config"), pc.home.join(".cache"), pc.data_home(), pc.home.join(".local/state")];
    let names = names_of(app, owned);
    let written: BTreeSet<String> =
        spelled(app, owned).into_iter().filter(|n| names.contains(&n.to_lowercase())).chain(names.iter().cloned()).collect();
    let fine = |n: &&String| !n.contains(['/', '\0']) && *n != "." && *n != "..";
    let mut found: Vec<PathBuf> = usual.iter().flat_map(|place| written.iter().filter(fine).map(move |n| place.join(n))).collect();
    found.sort();
    found.dedup();
    found
}

fn spelled(app: &App, owned: &[String]) -> Vec<String> {
    let last = app.id.rsplit('.').next().unwrap_or_default();
    let own = [&app.id, last, &app.program, &app.window].map(String::from);
    own.into_iter().chain(owned.iter().cloned()).chain([app.name.replace(' ', ""), app.name.replace(' ', "-")]).collect()
}

/// What its folders can be called, in small letters.
pub fn names_of(app: &App, owned: &[String]) -> BTreeSet<String> {
    let names = spelled(app, owned).into_iter().filter(|n| n.chars().count() > 1).map(|n| n.to_lowercase());
    names.filter(|n| !WRAPPERS.contains(&n.as_str()) && !NO_NAMES.contains(&n.as_str())).collect()
}

/// Where it keeps settings and data in the home folder, as far as the names say so. Only what is there.
pub fn own_folders(pc: &Pc, app: &App, owned: &[String]) -> Vec<PathBuf> {
    let sandbox = |place: &str| if app.key.is_empty() { vec![] } else { find(pc, Pattern::from(place).with(app.key.as_ref())) };
    match app.kind {
        Kind::Flatpak => return sandbox(".var/app"),
        Kind::Snap => return sandbox("snap"),
        Kind::Package | Kind::Other => {}
    }
    let names = names_of(app, owned);
    let named = |path: &PathBuf, dot: bool| {
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        names.contains(if dot { name.strip_prefix('.').unwrap_or(&name) } else { &name })
    };
    let below =
        [".config/*", ".cache/*", ".local/share/*", ".local/state/*"].into_iter().flat_map(|place| find(pc, place)).filter(|p| named(p, false));
    below.chain(find(pc, ".*").into_iter().filter(|p| named(p, true))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;

    #[test]
    fn apps_of_the_menu() {
        let home = Home::new();
        home.desktop("org.example.Paint", "Name=Paint\nExec=/usr/bin/env X=1 paint-bin %U\nStartupWMClass=PaintApp");
        home.desktop("hidden", "Name=Hidden\nExec=x\nNoDisplay=true");
        home.desktop("org.example.Flat", "Name=Flat\nExec=/usr/bin/flatpak run org.example.Flat\nX-Flatpak=org.example.Flat");
        home.desktop("kde/tool", "Name=Tool\nExec=tool");
        home.put(".local/share/applications/kde-tool.desktop", "[Desktop Entry]\nName=Tool\nExec=tool\nHidden=true\n");
        let all = installed(&home.pc);
        assert_eq!(
            all.iter().map(|a| (a.name.as_str(), a.program.as_str(), a.kind)).collect::<Vec<_>>(),
            [("Flat", "run", Kind::Flatpak), ("Paint", "paint-bin", Kind::Other)]
        );
        assert_eq!((all[0].key.as_str(), all[1].window.as_str(), all[1].id.as_str()), ("org.example.Flat", "PaintApp", "org.example.Paint"));
    }

    #[test]
    fn words_of_a_command() {
        assert_eq!(words_of(r#"a 'b c' "d \" \x" e\ f """#).unwrap(), ["a", "b c", r#"d " \x"#, "e f", ""]);
        assert_eq!(words_of("a 'b"), None);
        for (line, program) in [
            ("env -u WAYLAND_DISPLAY obs %U", "obs"),
            ("/usr/bin/env -i -C /opt/x A=b --unset=C D=/e /opt/x/run --y=z", "/opt/x/run"),
            ("env -uA env B=c gimp --x", "gimp"),
            ("A=b gimp", "gimp"),
        ] {
            assert_eq!(program_of(line), program, "{line}");
        }
        assert_eq!([program_of("sh -c 'it"), program_of("env A=b /opt/my\\ app/run %U"), program_of("env")], ["'it", "/opt/my app/run", ""]);
    }

    #[test]
    fn which_package() {
        let home = Home::new();
        let file = Path::new("/no/such/share/x");
        for (pm, cmd, answer) in [
            (Pm::Dnf, "rpm -qf", "paint"),
            (Pm::Apt, "dpkg-query -S", "diversion by x from: /a\npaint:amd64: /usr/share/x"),
            (Pm::Pacman, "pacman -Qoq", "paint"),
        ] {
            assert_eq!(package_of(&home.pc.clone().programs(&[(cmd, 0, answer)]), file, pm).as_deref(), Some("paint"));
            assert_eq!(package_of(&home.pc.clone().programs(&[(cmd, 1, answer)]), file, pm), None);
        }
    }

    #[test]
    fn packages_of_many_files() {
        let home = Home::new();
        let files = ["/no/a b".into(), "/no/c".into(), "/no/d".into()];
        let of = |pm, answers: &[(&str, i32, &str)]| {
            let found = packages_of(&home.pc.clone().programs(answers), &files, pm);
            files.iter().map(|f| found.get(f).cloned().unwrap_or_default()).collect::<Vec<_>>()
        };
        let there = ["a b", "c", "d"].map(|name| home.pc.put(&format!("/no/{name}"), ""));
        let of_rpm = |files: &[PathBuf], said: &str| {
            let found = packages_of(&home.pc.clone().programs(&[("rpm", 0, said)]), files, Pm::Dnf);
            files.iter().map(|f| found.get(f).cloned().unwrap_or_default()).collect::<Vec<_>>()
        };
        assert_eq!(of_rpm(&there, "one\ntwo\nfile /no/d is not owned by any package"), ["one", "two", ""]);
        // rpm has no word about one that has gone, and the first of the others is in two packages
        assert_eq!(of_rpm(&[files[0].clone(), there[1].clone(), there[2].clone()], "one\nuno\ntwo"), ["", "one", "one"]);
        // two packages have the first one, so there are more lines than files
        assert_eq!(of_rpm(&there, "one\nuno\ntwo\nthree"), ["one", "one", "one"]);
        let dpkg = "one:amd64, uno: /no/a b\ndiversion by x from: /no/c\ntwo: /no/c\ndiversion by x from: /no/c";
        assert_eq!(of(Pm::Apt, &[("dpkg-query -S /no/a b /no/c /no/d", 1, dpkg)]), ["one", "two", ""]);
        // the package says /lib, where this PC has /usr/lib. One question for all of them
        let files: Vec<PathBuf> = (0..150).map(|n| format!("/usr/lib/no/{n}").into()).collect();
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = asked.clone();
        let pc = home.pc.clone().answers(move |cmd| {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some((1, cmd[2..].iter().filter(|path| path.starts_with("/lib/")).map(|path| format!("tools: {path}\n")).collect()))
        });
        let found = packages_of(&pc, &files, Pm::Apt);
        assert_eq!((found.len(), asked.load(std::sync::atomic::Ordering::SeqCst)), (150, 2));
        assert_eq!(of(Pm::Pacman, &[("pacman -Qo", 1, "/no/a b is owned by one 1-2\n/no/c is owned by two 3")]), ["one", "two", ""]);
    }

    #[test]
    fn the_packages_of_a_browser() {
        let home = Home::new();
        home.desktop("firefox-esr", "Name=Firefox ESR\nExec=/usr/lib/firefox-esr/firefox-esr %u\nStartupWMClass=firefox");
        home.desktop("firefox_firefox", "Name=Firefox\nExec=x\nX-SnapInstanceName=firefox");
        let found =
            Browser { id: "firefox".into(), name: "Firefox".into(), processes: vec!["firefox".into(), "firefox-bin".into()], ..Browser::default() };
        let pc = home
            .pc
            .clone()
            .answers(|cmd| (cmd[0] == "dpkg-query" && cmd[2].ends_with("firefox-esr.desktop")).then(|| (0, format!("firefox-esr: {}", cmd[2]))));
        assert_eq!(of_browser(&pc, &found, Pm::Apt), ["firefox", "firefox-esr"]);
    }
}
