// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The options on the Privacy page, as data: which files each one deletes and what you lose.
//!
//! How files are found and deleted is in cleanup.rs, the browsers are in browsers.rs, and what lies outside the home folder is done by the
//! admin helper.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use regex::Regex;

use crate::browsers::{self, listed_profiles};
use crate::cleanup::{self, Choice, DAY, Edit, Group, Pattern, Programs, Stat, as_fix, find, shown, table_edit, user_folder, with_sqlite};
use crate::keep::{self, Unreadable};
use crate::pc::{Pc, in_folder};
use crate::step::{Fix, ended, job};
use crate::system::{Pm, System};
use crate::{leftovers, tr, trash, trn};

fn patterns(all: &[&str]) -> Vec<Pattern> {
    all.iter().map(|p| Pattern::from(*p)).collect()
}

/// These names in each of these folders.
fn inside_all<S: AsRef<str>>(folders: &[Pattern], names: &[S]) -> Vec<Pattern> {
    folders.iter().flat_map(|folder| names.iter().map(|name| folder.join(name.as_ref()))).collect()
}

fn texts(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| n.to_string()).collect()
}

fn thunderbird_options(pc: &Pc) -> Vec<Choice> {
    let roots = patterns(&[".thunderbird", ".config/thunderbird", ".var/app/*/.thunderbird", "snap/*/common/.thunderbird"]);
    let mut profiles: Vec<PathBuf> = vec![];
    let used = roots.iter().flat_map(|root| find(pc, root.join("*/prefs.js"))).filter_map(|p| p.parent().map(PathBuf::from));
    let listed = roots.iter().flat_map(|root| find(pc, root.join("profiles.ini"))).flat_map(|ini| listed_profiles(pc, &ini));
    let has_settings = |p: &PathBuf| !find(pc, Pattern::inside(pc, p).join("prefs.js")).is_empty();
    for profile in used.chain(listed.filter(has_settings)) {
        if !profiles.contains(&profile) {
            profiles.push(profile);
        }
    }
    if profiles.is_empty() {
        return vec![];
    }
    let folders: Vec<Pattern> = profiles.iter().map(|p| Pattern::inside(pc, p)).collect();
    let option = |kind: &str, group: Group, title: String, note: String, names: Vec<String>| Choice {
        id: format!("thunderbird-{kind}"),
        group,
        title: tr!("Thunderbird: {title}", title),
        note,
        patterns: inside_all(&folders, &names),
        program: "Thunderbird".into(),
        processes: texts(&["thunderbird", "thunderbird-bin", "betterbird", "betterbird-bin"]),
        folders: profiles.clone(),
        app: "Thunderbird".into(),
        ..Choice::default()
    };
    let and = |mut names: Vec<String>, more: &str| {
        names.push(more.into());
        names
    };
    use Group::{Browsers, Permanent};
    vec![
        option(
            "cookies",
            Browsers,
            "cookies".into(),
            tr!("Can sign you out of mail accounts that use a web sign-in"),
            with_sqlite(&["cookies.sqlite"]),
        ),
        option("tabs", Browsers, tr!("open tabs and windows"), String::new(), texts(&["session.json"])),
        option("downloads", Browsers, tr!("download history"), String::new(), texts(&["downloads.rdf", "downloads.sqlite", "downloads.json"])),
        option("links", Browsers, tr!("clicked links"), String::new(), with_sqlite(&["places.sqlite"])),
        option(
            "addresses",
            Permanent,
            tr!("address book"),
            tr!("All contacts in your personal address book"),
            and(with_sqlite(&["abook.sqlite"]), "abook.mab"),
        ),
        option(
            "collected",
            Permanent,
            tr!("collected addresses"),
            tr!("Addresses it saved from mail you sent"),
            and(with_sqlite(&["history.sqlite"]), "history.mab"),
        ),
        option(
            "passwords",
            Permanent,
            tr!("saved passwords"),
            tr!("You type your mail passwords again"),
            texts(&["logins.json", "logins-backup.json"]),
        ),
    ]
}

static IMAGES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(?:png|jpe?g|webp|avif|jxl|bmp|gif|mp4|webm|mkv)$").expect("a fixed pattern"));
static SHOT_NAMES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:screenshot from |screenshot_|ksnip_).*\.(?:png|jpe?g|webp|avif|jxl|bmp|gif|mp4|webm|mkv)$").expect("a fixed pattern")
});

/// Screenshots in the Pictures folder, and ksnip's own files in the usual folders.
pub fn screenshots(pc: &Pc) -> Vec<PathBuf> {
    let named = |path: &Path, like: &Regex| like.is_match(&path.file_name().unwrap_or_default().to_string_lossy());
    let is_file = |p: &PathBuf| Stat::of(p).is_ok_and(|st| st.is_file());
    let is_folder = |p: &PathBuf| Stat::of(p).is_ok_and(|st| st.is_dir());
    let mut found = BTreeSet::new();
    let pictures = user_folder(pc, "PICTURES", "Pictures");
    // empty when a link leads there, or when the home folder itself is given as the place for pictures
    let mut todo: Vec<PathBuf> = find(pc, Pattern::exact(&pictures)).into_iter().filter(is_folder).collect();
    let all_of = todo.first().map(|p| p.join("Screenshots"));
    let mounted = crate::cleanup::mounts(pc); // such as a slow network drive
    while let Some(folder) = todo.pop() {
        for path in in_folder(&folder) {
            if is_folder(&path) {
                todo.extend((!mounted.contains(&path)).then_some(path));
            } else if named(&path, &SHOT_NAMES) || all_of.as_ref().is_some_and(|all| path.starts_with(all)) && named(&path, &IMAGES) {
                found.insert(path);
            }
        }
    }
    let usual = [("DESKTOP", "Desktop"), ("DOCUMENTS", "Documents"), ("DOWNLOAD", "Downloads")].map(|(kind, usual)| user_folder(pc, kind, usual));
    for folder in [PathBuf::new()].iter().chain(&usual) {
        found.extend(find(pc, Pattern::exact(folder).join("ksnip_*")).into_iter().filter(|p| named(p, &SHOT_NAMES)));
    }
    found.into_iter().filter(is_file).collect()
}

fn opened_files(n: usize) -> String {
    trn!("{n:,} opened file", "{n:,} opened files", n)
}

/// The list of KDE's activity service. It also holds the favorites of the start menu, which stay.
fn plasma_files(database: &str) -> Edit {
    let place = Pattern::from(".local/share/kactivitymanagerd/resources").join(database);
    let table = table_edit(
        place,
        opened_files,
        &[("ResourceEvent", "")],
        &[
            ("ResourceInfo", "DELETE FROM ResourceInfo WHERE targettedResource NOT IN (SELECT targettedResource FROM ResourceLink)"),
            ("ResourceEvent", "DELETE FROM ResourceEvent"),
            ("ResourceScoreCache", "DELETE FROM ResourceScoreCache"),
        ],
    );
    let in_file = table.remove.clone();
    let remove = move |pc: &Pc, path: &Path| {
        // The service can't save anything any more when another program writes to its open database, so it has to do it itself
        let is_its_own = path.parent().and_then(Path::file_name).is_some_and(|name| name == "resources");
        if !is_its_own || !cleanup::running(pc, &["kactivitymanagerd"], false) {
            return in_file(pc, path);
        }
        let (service, place) = ("org.kde.ActivityManager", "/ActivityManager/Resources/Scoring");
        let method = "org.kde.ActivityManager.ResourcesScoring";
        let (dest, whole) = (format!("--dest={service}"), format!("{method}.DeleteRecentStats"));
        let other = if pc.have("busctl") { None } else { ["gdbus", "dbus-send"].into_iter().find(|p| pc.have(p)) };
        let call = match other {
            // busctl is a part of systemd, and not everybody has that
            Some("gdbus") => vec!["gdbus", "call", "--session", "--dest", service, "--object-path", place, "--method", &whole, "", "0", "everything"],
            Some(_) => vec!["dbus-send", "--session", "--print-reply", &dest, place, &whole, "string:", "int32:0", "string:everything"],
            None => vec!["busctl", "--user", "call", service, place, method, "DeleteRecentStats", "sis", "", "0", "everything"],
        };
        let (code, text) = pc.run(call);
        if code == 0 { Ok(()) } else { Err(tr!("KDE's activity service didn't do it. {text}", text)) }
    };
    Edit { remove: Arc::new(remove), ..table }
}

const CODE: [&str; 2] = [".config/Code", ".var/app/com.visualstudio.code/config/Code"];
/// Steam keeps its downloaded pictures and web pages next to the games. Only these two folders are a cache.
const STEAM: [&str; 5] = [
    ".local/share/Steam",
    ".steam/debian-installation",
    ".var/app/com.valvesoftware.Steam/data/Steam",
    ".var/app/com.valvesoftware.Steam/.local/share/Steam",
    "snap/steam/common/.local/share/Steam",
];

fn traces() -> Vec<Choice> {
    let option = |id: &str, title: String, note: String, files: &[&str]| Choice {
        id: id.into(),
        group: Group::Traces,
        title,
        note,
        patterns: patterns(files),
        ..Choice::default()
    };
    vec![
        Choice {
            only_files: true,
            ..option(
                "shell",
                tr!("Terminal command history"),
                tr!("bash, zsh, fish, ksh, tcsh and ash. Open terminals write their history again when they close"),
                &[
                    ".bash_history",
                    ".zsh_history",
                    ".history",
                    ".sh_history",
                    ".ash_history",
                    ".local/share/fish/fish_history",
                    ".config/fish/fish_history",
                ],
            )
        },
        Choice {
            only_files: true,
            here: Some(|pc| pc.have("python3") || !find(pc, ".python_history").is_empty()),
            ..option("python", tr!("Python command history"), String::new(), &[".python_history"])
        },
        Choice {
            edits: vec![plasma_files("database"), plasma_files("*-backup/database")],
            ..option(
                "recent",
                tr!("Recently used files"),
                tr!("The \"recent files\" lists in KDE, GNOME and most apps. The files stay"),
                &[
                    ".recently-used.xbel",
                    ".local/share/recently-used.xbel*",
                    ".local/share/RecentDocuments/*.desktop",
                    ".kde/share/apps/RecentDocuments/*.desktop",
                    ".kde4/share/apps/RecentDocuments/*.desktop",
                    "snap/*/*/.local/share/recently-used.xbel*",
                    "snap/*/*/.local/share/RecentDocuments/*.desktop",
                    ".var/app/*/data/recently-used.xbel*",
                    ".var/app/*/data/RecentDocuments/*.desktop",
                ],
            )
        },
        option(
            "thumbnails",
            tr!("Thumbnails"),
            tr!("Small previews of your pictures and videos, including deleted ones. They are made again"),
            &[".thumbnails/*", ".cache/thumbnails/*"],
        ),
        Choice {
            program: "Zeitgeist".into(),
            processes: texts(&["zeitgeist-daemon", "zeitgeist-fts"]),
            ..option("zeitgeist", tr!("Zeitgeist activity log"), tr!("What you opened and when"), &[".local/share/zeitgeist"])
        },
    ]
}

fn apps() -> Vec<Choice> {
    let option = |id: &str, title: String, note: String, files: Vec<Pattern>, program: &str, processes: &[&str]| Choice {
        id: id.into(),
        group: Group::Apps,
        title,
        note,
        patterns: files,
        program: program.into(),
        processes: texts(processes),
        ..Choice::default()
    };
    let code = |names: &[&str]| inside_all(&patterns(&CODE), names);
    let steam = ["httpcache", "librarycache"].into_iter().flat_map(|cache| STEAM.map(|folder| Pattern::from(format!("{folder}/appcache/{cache}/*"))));
    vec![
        option(
            "vscode-cache",
            tr!("VS Code: cache"),
            String::new(),
            code(&["Cache/*", "CachedData/*", "Code Cache/*", "GPUCache/*", "CachedExtensions/*", "CachedExtensionVSIXs/*"]),
            "VS Code",
            &["code"],
        ),
        option(
            "vscode-logs",
            tr!("VS Code: logs and crash reports"),
            String::new(),
            code(&["logs/*", "Crash Reports/*", "exthost Crash Reports/*"]),
            "VS Code",
            &["code"],
        ),
        option(
            "wine",
            tr!("Wine and Winetricks: temporary files"),
            tr!("Downloaded installers and temporary Windows files. Your Windows programs stay"),
            patterns(&[".wine/drive_c/windows/temp/*", ".cache/wine", ".cache/winetricks"]),
            &tr!("every Windows program"),
            &["wineserver", "wineserver64"],
        ),
        option(
            "clementine",
            tr!("Clementine: cache"),
            String::new(),
            patterns(&[".cache/Clementine/*", ".var/app/org.clementine_player.Clementine/cache/*", "snap/clementine/common/.cache/*"]),
            "Clementine",
            &["clementine"],
        ),
        Choice {
            here: Some(|pc| pc.have("az") || !find(pc, ".azure").is_empty()),
            ..option(
                "azure",
                tr!("Azure CLI: logs and telemetry"),
                String::new(),
                patterns(&[".azure/telemetry", ".azure/telemetry.txt", ".azure/logs"]),
                "",
                &[],
            )
        },
        Choice {
            idle: DAY,
            ..option(
                "cache",
                tr!("All other app caches"),
                tr!(
                    "Everything in ~/.cache and in Flatpak and Snap app caches, and pictures that game stores downloaded. What is open or was used in the last day stays, a folder always as a whole. Some tools keep big downloads here, such as AI models: check the list"
                ),
                patterns(&[".cache/*", ".var/app/*/cache/*", "snap/*/*/.cache/*"]).into_iter().chain(steam).collect(),
                "",
                &[],
            )
        },
    ]
}

fn permanent() -> Vec<Choice> {
    let option = |id: &str, title: String, note: String| Choice { id: id.into(), group: Group::Permanent, title, note, ..Choice::default() };
    vec![
        Choice {
            patterns: patterns(&[
                ".config/libreoffice/4/user/registrymodifications.xcu",
                "snap/libreoffice/*/.config/libreoffice/4/user/registrymodifications.xcu",
                ".var/app/org.libreoffice.LibreOffice/config/libreoffice/4/user/registrymodifications.xcu",
            ]),
            program: "LibreOffice".into(),
            processes: texts(&["soffice.bin"]),
            ..option(
                "libreoffice",
                tr!("LibreOffice: history and all settings"),
                tr!("It keeps recent files and your settings in one file, so your settings go back to the defaults"),
            )
        },
        Choice {
            search: Some(screenshots),
            ..option(
                "screenshots",
                tr!("Screenshots"),
                tr!(
                    "In your Pictures folder: everything in Screenshots, and pictures with a name such as \"Screenshot_...\" or \"Screenshot from ...\". Also ksnip's in your home folder, Desktop, Documents and Downloads. Names in other languages are not recognized"
                ),
            )
        },
        Choice {
            patterns: patterns(&[".var/app/*/data/Trash/files/*", "snap/*/*/.local/share/Trash/files/*"]),
            here: Some(|pc| !find(pc, ".var/app/*").is_empty() || !find(pc, "snap/*/*").is_empty()),
            own_steps: Some(|| trash::steps(trash::of_apps, true)),
            ..option("app-trash", tr!("Trash inside Flatpak and Snap apps"), tr!("Files you deleted inside those apps. This can't be undone"))
        },
    ]
}

/// Everything in the home folder that can be ticked, also what isn't there now.
pub fn options(pc: &Pc) -> Result<Vec<Choice>, Unreadable> {
    Ok([traces(), browsers::options(pc)?, thunderbird_options(pc), apps(), permanent()].concat())
}

const AZURE: &str = ".azure/accessTokens.json";

pub fn azure_login() -> Fix {
    let preview = job(|pc, emit| {
        emit.line(&tr!("The sign-in of the Azure CLI"));
        find(pc, AZURE).iter().for_each(|path| emit.line(&shown(pc, path)));
        ended::DONE
    });
    let act = job(|pc, emit| {
        let why = match keep::guard(pc) {
            Ok(never) if never.near(&pc.home.join(".azure")) => {
                tr!("Nothing was changed: the folder .azure stays, because {stays}, or a part of it is.", stays = keep::stays())
            }
            Ok(_) => String::new(),
            Err(e) => e.to_string(),
        };
        if !why.is_empty() {
            emit.line(&why);
            return ended::KEPT;
        }
        pc.stream(&["az", "logout"], emit); // fails when nobody is signed in, which is fine
        let code = pc.stream(&["az", "account", "clear"], emit);
        match cleanup::delete(pc, &find(pc, AZURE), 0.0, emit) {
            ended::DONE if code != 0 => ended::FAILED,
            end => end,
        }
    });
    Fix {
        preview: Some(preview),
        has_preview: true,
        group: Group::Apps.word().into(),
        deletes: true,
        ..Fix::own("azure-login", tr!("Azure CLI: sign-in"), tr!("SIGNS YOU OUT of Azure on this PC"), act)
    }
}

/// The same as in the admin helper.
const DUMPS: [&str; 2] = ["/var/crash", "/var/lib/systemd/coredump"];

/// Options outside the home folder. Each id is an action of the admin helper, which lists and then deletes.
pub fn system_fixes(pc: &Pc, system: &System) -> Vec<Fix> {
    let option = |id: &str, title: String, note: String| Fix {
        has_preview: true,
        group: Group::System.word().into(),
        deletes: true,
        ..Fix::admin(id, title, note)
    };
    let when = |here: bool, fix: Fix| here.then_some(fix);
    let all = [
        Some(option(
            "tmp",
            tr!("Temporary folders (/tmp and /var/tmp)"),
            tr!("What is open or was used in the last day stays, a folder always as a whole, so running programs keep working"),
        )),
        when(
            pc.have("journalctl"),
            option(
                "all-logs",
                tr!("The whole system log"),
                tr!("The check-up can't show earlier errors after this. To delete only old logs, use the Check-up page"),
            ),
        ),
        when(
            DUMPS.iter().any(|folder| pc.path(folder).is_dir()),
            option("crash-files", tr!("System crash reports"), tr!("Memory dumps of crashed programs. They can hold private data")),
        ),
        Some(option(
            "var-cache",
            tr!("System-wide caches"),
            tr!("Only the ones the system can rebuild: package lists, manual pages, fonts, printing and software center"),
        )),
        Some(option("root-history", tr!("The admin account's command history"), tr!("Terminal and Python history of root"))),
        Some(option(
            "root-files",
            tr!("The admin account's caches"),
            tr!("What is open or was used in the last day stays, a folder always as a whole"),
        )),
        Some(Fix {
            group: Group::Permanent.word().into(),
            ..option(
                "root-trash",
                tr!("The admin account's Trash"),
                tr!("Files that were deleted in a file manager that ran as root. This can't be undone"),
            )
        }),
        when(
            system.pm == Pm::Apt,
            option("apt-lists", tr!("Package lists"), tr!("Downloaded again at the next update. Until then you can't install packages")),
        ),
        when(pc.have("snap"), option("snap-cache", tr!("Snap download cache"), String::new())),
        when(
            pc.have("snap"),
            option("snap-old", tr!("Old versions of Snap packages"), tr!("You can't go back to an older version of a snap after this")),
        ),
    ];
    all.into_iter().flatten().collect()
}

/// Every option that has something to delete, with its size. Reads only. progress: gets the name of what is looked at now.
pub fn available(pc: &Pc, system: &System, progress: &mut dyn FnMut(&str)) -> Result<Vec<Fix>, Unreadable> {
    let (mut fixes, now) = (vec![], Programs::now(pc));
    for choice in options(pc)? {
        progress(&choice.title);
        let is_blocked = !choice.blocked.is_empty();
        let size = if is_blocked { None } else { cleanup::measure(pc, &choice, &now)? };
        if size.is_some() || is_blocked {
            fixes.push(as_fix(pc, &choice, size.unwrap_or(0), Some(&now))?);
        }
    }
    if pc.have("az") {
        fixes.push(azure_login());
    }
    progress(&tr!("Data of uninstalled Flatpak apps"));
    fixes.extend(leftovers::fixes(pc, &now)?);
    fixes.extend(system_fixes(pc, system));
    fixes.sort_by_key(|fix| Group::ALL.iter().position(|group| group.word() == fix.group));
    Ok(fixes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::{Home, act, list};
    use crate::cleanup::{measure, on_disk};
    use crate::sqlite;
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::Mutex;

    const BIG: [u8; 5000] = [b'x'; 5000];
    const NOTHING: [&str; 0] = [];

    /// The files that each option must delete. The browsers have tests of their own.
    #[rustfmt::skip]
    const EXPECT: &[(&str, &[&str])] = &[
        ("shell", &[".bash_history", ".zsh_history", ".local/share/fish/fish_history"]),
        ("python", &[".python_history"]),
        ("recent", &[".local/share/recently-used.xbel", ".local/share/RecentDocuments/a.desktop", ".var/app/org.x/data/recently-used.xbel"]),
        ("thumbnails", &[".cache/thumbnails/large/a.png"]),
        ("zeitgeist", &[".local/share/zeitgeist/activity.sqlite"]),
        ("thunderbird-cookies", &[".thunderbird/xyz.default/cookies.sqlite"]),
        ("thunderbird-tabs", &[".thunderbird/xyz.default/session.json"]),
        ("thunderbird-downloads", &[".thunderbird/xyz.default/downloads.sqlite"]),
        ("thunderbird-links", &[".thunderbird/xyz.default/places.sqlite"]),
        ("thunderbird-addresses", &[".thunderbird/xyz.default/abook.sqlite"]),
        ("thunderbird-collected", &[".thunderbird/xyz.default/history.sqlite"]),
        ("thunderbird-passwords", &[".thunderbird/xyz.default/logins.json"]),
        ("vscode-cache", &[".config/Code/CachedData/1/x"]),
        ("vscode-logs", &[".config/Code/logs/1/main.log", ".config/Code/Crash Reports/a"]),
        ("wine", &[".wine/drive_c/windows/temp/t", ".cache/winetricks/w/setup.exe"]),
        ("clementine", &[".cache/Clementine/x"]),
        ("azure", &[".azure/logs/az.log", ".azure/telemetry.txt"]),
        ("app-trash", &[".var/app/org.x/data/Trash/files/f"]),
        ("libreoffice", &[".config/libreoffice/4/user/registrymodifications.xcu"]),
        ("screenshots", &["Pictures/Screenshots/any.png", "Pictures/2026/Screenshot_20261221_1.png", "Pictures/Screenshot from today.png", "Desktop/ksnip_1.png"]),
    ];
    /// Files that no option may ever touch.
    #[rustfmt::skip]
    const KEEP: &[&str] = &[".thunderbird/xyz.default/prefs.js", ".thunderbird/xyz.default/Mail/Local Folders/Inbox", ".config/Code/User/settings.json",
        ".wine/drive_c/Program Files/app.exe", "Pictures/holiday.png", "Pictures/Screenshots of the garden.txt", "Documents/letter.odt",
        "Games/ksnip_notes/save.dat", ".azure/config", ".ssh/id_ed25519"];

    fn full() -> Home {
        let home = Home::new();
        EXPECT.iter().flat_map(|(_, files)| *files).chain(KEEP).for_each(|name| drop(home.put(name, BIG)));
        home
    }

    fn system(pm: Pm) -> System {
        System { pm, ..System::detect(&Home::new().pc) }
    }

    fn listed(home: &Home) -> BTreeMap<String, Fix> {
        available(&home.pc, &system(Pm::Dnf), &mut |_| {}).unwrap().into_iter().map(|fix| (fix.id.clone(), fix)).collect()
    }

    #[test]
    fn every_option_deletes_exactly_its_own_files() {
        let home = full();
        let ids: BTreeSet<String> = options(&home.pc).unwrap().into_iter().map(|o| o.id).filter(|id| id != "cache").collect();
        assert_eq!(ids, EXPECT.iter().map(|(id, _)| id.to_string()).collect(), "each option needs a test");
        for (id, files) in EXPECT {
            let before = home.files();
            let (code, shown, said) = home.tick(id);
            assert_eq!(code, 0, "{id}: {said:?}");
            assert!(!shown.is_empty());
            let after = home.files();
            assert_eq!(before.difference(&after).map(String::as_str).collect::<BTreeSet<_>>(), files.iter().copied().collect(), "{id}");
        }
        assert_eq!(home.files(), KEEP.iter().map(|f| f.to_string()).collect());
    }

    const PLASMA: &str = "
        CREATE TABLE ResourceEvent (usedActivity TEXT, initiatingAgent TEXT, targettedResource TEXT, start INTEGER, end INTEGER);
        CREATE TABLE ResourceScoreCache (usedActivity TEXT, initiatingAgent TEXT, targettedResource TEXT, scoreType INTEGER, cachedScore FLOAT,
            firstUpdate INTEGER, lastUpdate INTEGER);
        CREATE TABLE ResourceLink (usedActivity TEXT, initiatingAgent TEXT, targettedResource TEXT);
        CREATE TABLE ResourceInfo (targettedResource TEXT, title TEXT, mimetype TEXT, autoTitle INTEGER, autoMimetype INTEGER);
        INSERT INTO ResourceEvent VALUES ('a', 'kate', '/home/x/secret.txt', 1, 2), ('a', 'kate', '/home/x/b.txt', 1, 2);
        INSERT INTO ResourceScoreCache VALUES ('a', 'kate', '/home/x/secret.txt', 0, 1.0, 1, 2);
        INSERT INTO ResourceLink VALUES (':global', 'org.kde.plasma.favorites.applications', 'applications:firefox.desktop');
        INSERT INTO ResourceInfo VALUES ('/home/x/secret.txt', 'secret.txt', 'text/plain', 1, 1), ('applications:firefox.desktop', 'Firefox', '', 1, 1);";

    /// Plasma keeps them in a database of its activity service, together with favorites, which stay.
    #[test]
    fn recent_files_of_plasma() {
        let home = Home::new();
        let path = home.path(".local/share/kactivitymanagerd/resources/database");
        let copy = home.path(".local/share/kactivitymanagerd/resources/working-backup/database");
        [&path, &copy].iter().for_each(|p| sqlite::make(p, PLASMA));
        let (code, shown, said) = home.tick("recent");
        assert_eq!(code, 0, "{said:?}");
        assert!(shown.concat().contains("2 opened files"));
        for file in [&path, &copy] {
            assert!(!fs::read(file).unwrap().windows(6).any(|w| w == b"secret"));
        }
        assert_eq!(sqlite::answer(&path, "SELECT count(*) FROM ResourceLink"), "1");
        assert_eq!(sqlite::answer(&path, "SELECT title FROM ResourceInfo"), "Firefox");
    }

    /// Its service can't save anything any more when another program writes to its open database.
    #[test]
    fn plasma_does_it_itself_while_it_runs() {
        let mut home = Home::new();
        let path = home.path(".local/share/kactivitymanagerd/resources/database");
        sqlite::make(&path, PLASMA);
        home.process("kactivitymanagerd", &[&path], &[]);
        let (before, plain) = (fs::read(&path).unwrap(), home.pc.clone());
        // systems without systemd have no busctl
        for (there, code, last) in [
            ("busctl", 0, "DeleteRecentStats sis  0 everything"),
            ("busctl", 1, "DeleteRecentStats sis  0 everything"),
            ("gdbus", 0, "DeleteRecentStats  0 everything"),
            ("dbus-send", 0, "DeleteRecentStats string: int32:0 string:everything"),
        ] {
            let asked = Arc::new(Mutex::new(vec![]));
            let heard = asked.clone();
            home.pc = plain.clone().answers(move |cmd| {
                (cmd[0] == there).then(|| {
                    if cmd.len() > 1 {
                        heard.lock().unwrap().push(cmd.join(" "));
                    }
                    (code, "no such service".into())
                })
            });
            let (end, _, said) = home.tick("recent");
            assert_eq!(end, code, "{there}: {said:?}");
            let asked = asked.lock().unwrap();
            assert!(asked.len() == 1 && asked[0].starts_with(there) && asked[0].ends_with(last), "{asked:?}");
            assert_eq!(said.concat().contains("no such service"), code == 1);
        }
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn the_sign_in_of_azure() {
        let ran = Arc::new(Mutex::new(vec![]));
        let heard = ran.clone();
        let mut home = Home::new();
        home.pc = home.pc.clone().answers(move |cmd| {
            (cmd[0] == "az").then(|| {
                heard.lock().unwrap().push(cmd.join(" "));
                (0, String::new())
            })
        });
        let fix = azure_login();
        assert_eq!(list(&home.pc, &fix).1.len(), 1);
        let token = home.put(".azure/accessTokens.json", "{}");
        assert!(list(&home.pc, &fix).1[1].contains("~/.azure/accessTokens.json"));
        home.damage();
        assert_eq!(act(&home.pc, &fix).0, ended::KEPT);
        for kept in [".azure", ".azure/config"] {
            home.keep(&[kept]);
            assert_eq!(act(&home.pc, &fix).0, ended::KEPT);
        }
        assert!(token.exists() && ran.lock().unwrap().is_empty());
        home.keep(&["x"]);
        assert_eq!(act(&home.pc, &fix).0, 0);
        assert!(!token.exists());
        assert_eq!(*ran.lock().unwrap(), ["az logout", "az account clear"]);
    }

    #[test]
    fn available_has_sizes_and_names_the_group() {
        let fixes = listed(&full());
        assert!(fixes["thumbnails"].size > 4000);
        assert_eq!(fixes["screenshots"].group, Group::Permanent.word());
        assert_eq!(EXPECT.iter().filter(|(id, _)| !fixes.contains_key(*id)).map(|(id, _)| *id).collect::<Vec<_>>(), NOTHING);
        let order: Vec<_> = available(&full().pc, &system(Pm::Apt), &mut |_| {}).unwrap().into_iter().map(|f| f.group).collect();
        let mut groups = order.clone();
        groups.dedup();
        assert_eq!(groups, Group::ALL.map(|g| g.word()));
    }

    #[test]
    fn nothing_is_deleted_without_a_preview() {
        let home = full();
        let before = home.files();
        for choice in options(&home.pc).unwrap() {
            act(&home.pc, &as_fix(&home.pc, &choice, 0, None).unwrap());
        }
        assert_eq!(home.files(), before);
    }

    #[test]
    fn what_appears_after_the_preview_stays() {
        let home = full();
        let fix = as_fix(&home.pc, &home.choice("screenshots"), 0, None).unwrap();
        list(&home.pc, &fix);
        let new = home.put("Pictures/Screenshots/new.png", BIG);
        act(&home.pc, &fix);
        assert!(new.exists() && !home.path("Pictures/Screenshots/any.png").exists());
    }

    #[test]
    fn links_are_never_followed() {
        let home = full();
        let private = home.put("Documents/private/f", BIG);
        symlink(home.path("Documents/private"), home.path(".config/Code/CachedData/linked")).unwrap(); // a link inside a cache
        for linked in [".cache/Clementine", "Pictures/Screenshots"] {
            fs::rename(home.path(linked), home.path("moved").with_extension(linked.len().to_string())).unwrap();
            symlink(home.path("Documents"), home.path(linked)).unwrap();
        }
        ["vscode-cache", "clementine", "screenshots"].iter().for_each(|id| drop(home.tick(id)));
        assert!(private.exists() && home.path("Documents/letter.odt").exists());
        assert!(home.path(".cache/Clementine").is_symlink() && home.path("Pictures/Screenshots").is_symlink());
    }

    /// Then it isn't clear any more which of the files are pictures.
    #[test]
    fn a_folder_for_pictures_that_is_a_link_or_the_home_folder() {
        for (to, picture) in [("$HOME/shots", "real/Screenshots/a.png"), ("$HOME/", "Documents/mine.png")] {
            let home = Home::new();
            let stays = home.put(picture, BIG);
            home.put(".config/user-dirs.dirs", format!("XDG_PICTURES_DIR=\"{to}\"\n"));
            symlink(home.path("real"), home.path("shots")).unwrap();
            assert_eq!(screenshots(&home.pc), NOTHING.map(PathBuf::from));
            home.tick("screenshots");
            assert!(stays.exists());
        }
    }

    #[test]
    fn open_programs_are_left_alone() {
        let home = full();
        home.process("code", &[], &[]);
        let before = home.files();
        assert_eq!(home.tick("vscode-logs"), (ended::BLOCKED, vec!["Close VS Code first".to_string()], vec![]));
        assert_eq!(home.files(), before);
        assert_eq!(home.tick("thunderbird-cookies").0, 0);
    }

    /// Its downloaded pictures and web pages go with the other caches. Nothing else in its folder may.
    #[test]
    fn the_game_launcher_is_in_the_general_cache() {
        let mut home = full();
        let all = |names: &[&str]| STEAM.iter().flat_map(|folder| names.iter().map(move |name| format!("{folder}/{name}"))).collect::<BTreeSet<_>>();
        let goes = all(&["appcache/httpcache/ab/abc_1", "appcache/librarycache/440/header.jpg"]);
        let stays = all(&[
            "appcache/appinfo.vdf",
            "appcache/stats/UserGameStats_1_440.bin",
            "steamapps/common/game/game.exe",
            "steamapps/common/game/cache/save.dat",
            "steamapps/compatdata/440/pfx/drive_c/users/steamuser/save.dat",
            "steamapps/shadercache/440/fozpipelinesv6/x.foz",
            "steamapps/appmanifest_440.acf",
            "userdata/1/440/remote/save.dat",
            "config/loginusers.vdf",
            "config/htmlcache/Cookies",
            "ssfn123",
        ]);
        goes.iter().chain(&stays).for_each(|name| drop(home.put(name, "x")));
        home.later();
        let (code, _, said) = home.tick("cache");
        assert_eq!(code, 0, "{said:?}");
        let left = home.files();
        assert!(left.is_disjoint(&goes) && left.is_superset(&stays));
        for choice in options(&home.pc).unwrap() {
            assert!(!format!("{} {} {}", choice.id, choice.title, choice.note).to_lowercase().contains("steam"));
        }
    }

    #[test]
    fn general_cache_leaves_recent_and_open_files() {
        let mut home = Home::new();
        let [old, open, recent] = ["old", "open", "recent"].map(|name| home.put(&format!(".cache/{name}"), "x"));
        home.process("reader", &[&open], &[]);
        home.later();
        home.times(&recent, 0.0, 0.0);
        assert_eq!(home.tick("cache").0, 0);
        assert!(!old.exists() && open.exists() && recent.exists());
    }

    #[test]
    fn nothing_permanent_hides_in_another_group() {
        for choice in options(&full().pc).unwrap() {
            let title = choice.title.to_lowercase();
            if ["password", "bookmark", "address book", "screenshot", "settings"].iter().any(|word| title.contains(word)) {
                assert_eq!(choice.group, Group::Permanent, "{}", choice.id);
            }
        }
    }

    // ---- only what this PC has ----

    #[test]
    fn what_this_pc_does_not_have_is_not_listed() {
        let home = Home::new();
        let ids: BTreeSet<String> = listed(&home).into_keys().collect();
        let absent = ["azure", "python", "app-trash", "crash-files", "brave", "firefox", "vscode", "wine", "all-logs", "snap", "apt-lists"];
        assert!(!ids.iter().any(|id| absent.iter().any(|start| id.starts_with(start))), "{ids:?}");
        assert!(ids.contains("tmp") && ids.contains("root-history")); // what only the admin can see is still offered
        assert!(!home.choice("azure").is_here(&home.pc) && !home.choice("python").is_here(&home.pc) && !home.choice("app-trash").is_here(&home.pc));
    }

    #[test]
    fn what_this_pc_has_is_listed() {
        let mut home = Home::new();
        fs::create_dir_all(home.path(".var/app/org.example.App")).unwrap();
        fs::create_dir(home.path(".azure")).unwrap();
        fs::create_dir_all(home.pc.path("/var/crash")).unwrap();
        home.pc = home.pc.clone().programs(&[("python3", 0, ""), ("journalctl", 0, ""), ("snap", 0, ""), ("az", 0, "")]);
        for id in ["azure", "python", "app-trash"] {
            assert!(home.choice(id).is_here(&home.pc), "{id}");
        }
        let fixes = system_fixes(&home.pc, &system(Pm::Apt));
        let ids: Vec<&str> = fixes.iter().map(|f| f.id.as_str()).collect();
        let all = ["tmp", "all-logs", "crash-files", "var-cache", "root-history", "root-files", "root-trash", "apt-lists", "snap-cache", "snap-old"];
        assert_eq!(ids, all);
        for fix in &fixes {
            assert!(fix.root && fix.has_preview && fix.deletes, "{}", fix.id);
            assert_eq!(fix.group, if fix.id == "root-trash" { "permanent" } else { "system" });
        }
        assert!(listed(&home).contains_key("azure-login"));
    }

    #[test]
    fn data_of_a_browser_that_was_removed_is_still_listed() {
        let home = Home::new();
        let root = ".config/BraveSoftware/Brave-Browser";
        home.put(&format!("{root}/Local State"), r#"{"profile": {"info_cache": {}}}"#);
        home.put(&format!("{root}/Default/Preferences"), "{}");
        home.put(&format!("{root}/Default/History"), BIG);
        assert!(listed(&home).contains_key("brave-history"));
    }

    /// Such as one that belongs to root since a program was once started with sudo.
    #[test]
    fn folders_that_cant_be_entered() {
        let home = Home::new();
        home.put(".mozilla/firefox/a.default/prefs.js", "");
        let shut = [
            ".config/google-chrome",
            ".mozilla",
            ".cache/thumbnails",
            ".thunderbird/x.default",
            ".librewolf",
            ".var/app/org.example.Old",
            ".local/share/Trash",
            "Pictures/Screenshots",
        ]
        .map(|name| home.path(name));
        shut.iter().for_each(|p| fs::create_dir_all(p).unwrap());
        let rights = |mode| shut.iter().rev().for_each(|p| fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap());
        rights(0);
        let found = available(&home.pc, &system(Pm::Dnf), &mut |_| {});
        rights(0o700);
        assert!(found.unwrap().iter().any(|f| f.id == "tmp"));
    }

    #[test]
    fn sizes_count_locked_files() {
        let home = Home::new();
        let file = home.put(".bash_history", BIG);
        let size = measure(&home.pc, &home.choice("shell"), &Programs::now(&home.pc)).unwrap();
        assert_eq!(size, Some(on_disk(&Stat::of(&file).unwrap())));
    }
}
