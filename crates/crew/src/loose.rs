// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Loose ends: installers that were used once, and links and menu entries that lead nowhere. They only ever go into the Trash.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::apps::{entries_in, words_of};
use crate::boxed::{self, Boxed};
use crate::cleanup::user_place;
use crate::keep::{self, stays};
use crate::leftovers;
use crate::pc::{Pc, in_folder};
use crate::startup;
use crate::text::{date, reason};
use crate::tr;

/// How deep below a folder of the user links are looked for, and how many things are looked at. Behind that, they belong to a program.
const DEEP: usize = 6;
const MOST: usize = 300_000;
/// Folders full of links that only their programs understand.
pub(crate) const THEIRS: [&str; 7] = ["node_modules", "venv", ".git", "dosdevices", "drive_c", "site-packages", "target"];
/// Where drives appear that can be taken away.
/// The last one is where the file manager connects to a share in the network.
const DRIVES: [&str; 4] = ["/run/media/", "/media/", "/mnt/", "/run/user/"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Installer,
    Link,
    /// A menu entry, a desktop icon, or something that starts with the session.
    Entry,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Loose {
    pub path: PathBuf,
    pub what: What,
    /// For an installer.
    pub size: u64,
    /// When it was put there.
    pub at: i64,
    /// The name of a menu entry, and otherwise "".
    pub name: String,
    /// Where it leads, or what it is.
    pub says: String,
    /// It may be right again when a drive is plugged in.
    pub away: bool,
    /// Which menu entry uses this installer. That one is no leftover.
    pub used: Option<Use>,
}

// ---------- installers ------------------------------------------------------------

/// What kind of installer is this, by its name?
pub fn kind_of(name: &str) -> Option<String> {
    let name = name.to_lowercase();
    let ends = |all: &[&str]| all.iter().any(|end| name.len() > end.len() && name.ends_with(end));
    Some(match () {
        () if ends(&[".appimage"]) => tr!("AppImage"),
        () if ends(&[".rpm", ".deb", ".pkg.tar.zst", ".pkg.tar.xz"]) => tr!("Package"),
        () if ends(&[".iso", ".img", ".img.xz", ".img.gz"]) => tr!("Image of a disc or drive"),
        () if ends(&[".flatpakref", ".flatpakrepo", ".flatpak"]) => tr!("Flatpak"),
        () if ends(&[".run", ".bundle"]) => tr!("Installer"),
        () if ends(&[".exe", ".msi"]) => tr!("Installer for Windows"),
        () => return None,
    })
}

fn downloads(pc: &Pc) -> PathBuf {
    user_place(pc, "DOWNLOAD", "Downloads")
}

/// Who needs an installer that is still there.
#[derive(Debug, Clone, PartialEq)]
pub enum Use {
    /// A menu entry, or one for the start of the session.
    Entry(String),
    /// The sandbox of this name starts it.
    Sandbox(String),
    /// Nobody knows, because of this.
    Unknown(String),
}

/// Every file that a menu entry, the start of the session or a sandbox names.
fn used(pc: &Pc, boxes: &[Boxed]) -> Vec<(PathBuf, Use)> {
    let mut all: Vec<_> = boxes.iter().map(|one| (one.file.clone(), Use::Sandbox(one.name.clone()))).collect();
    for file in own_entries(pc) {
        let Some(values) = startup::read(&file).map(|text| startup::values(&text)) else { continue };
        let name = values.get("Name").cloned().unwrap_or_default();
        let words = values.get("Exec").and_then(|line| words_of(line)).unwrap_or_default();
        for word in words.into_iter().chain(values.get("TryExec").map(|name| name.trim().trim_matches('"').to_string())) {
            if word.starts_with('/') {
                all.push((PathBuf::from(word), Use::Entry(name.clone())));
            }
        }
    }
    all
}

/// Installers in the folder for downloads, and in the folders in it.
pub fn installers(pc: &Pc) -> Vec<Loose> {
    // each can write the path of the same file in another way, such as with a link
    let real = |path: &Path| crate::files::real_path(path);
    let (boxes, unknown) = match boxed::load(pc) {
        Ok(boxes) => (boxes, None),
        Err(why) => (vec![], Some(Use::Unknown(why))),
    };
    let used: Vec<(PathBuf, Use)> =
        used(pc, &boxes).into_iter().flat_map(|(file, who)| [&file, &pc.path(&file)].map(|file| (real(file), who.clone()))).collect();
    let ours = pc.env_path("APPIMAGE").map(|file| real(&file));
    let top = downloads(pc);
    let mut all = vec![];
    let inside = in_folder(&top).into_iter().filter(|p| is_folder(p) && !hidden(p)).flat_map(|folder| in_folder(&folder));
    for path in in_folder(&top).into_iter().chain(inside) {
        let Ok(about) = path.symlink_metadata() else { continue };
        let Some(says) = path.file_name().and_then(|name| kind_of(&name.to_string_lossy())).filter(|_| about.is_file()) else { continue };
        let at = real(&path);
        if ours.as_ref() == Some(&at) {
            continue; // the app that is running right now
        }
        let used = used.iter().find(|(file, _)| *file == at).map(|(_, who)| who.clone()).or_else(|| unknown.clone());
        all.push(Loose { path, what: What::Installer, size: about.len(), at: about.mtime(), name: String::new(), says, away: false, used });
    }
    all.sort_by_key(|one| std::cmp::Reverse(one.size));
    all
}

fn hidden(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name.as_bytes().starts_with(b"."))
}

fn is_folder(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|about| about.is_dir())
}

// ---------- what leads nowhere ----------------------------------------------------

/// Also one that has a place of its own in fstab and isn't there now. path: as a link in this folder says it.
fn on_a_drive(pc: &Pc, path: &Path, folder: &Path) -> bool {
    let whole = crate::cleanup::normal(&folder.join(path));
    let path = whole.strip_prefix(pc.path("/")).map_or(whole.clone(), |rest| Path::new("/").join(rest));
    let fixed = || !matches!(leftovers::not_mounted(pc, &pc.path(&path)), Ok(None));
    let on_drive = DRIVES.iter().any(|drive| path.as_os_str().as_bytes().starts_with(drive.as_bytes()));
    on_drive || path.is_absolute() && fixed() || is_closed(pc, &whole)
}

/// A vault or a folder in the cloud is an empty folder in the home folder while it is closed.
fn is_closed(pc: &Pc, path: &Path) -> bool {
    let near = path.ancestors().skip(1).find(|folder| folder.is_dir());
    let is_empty = |folder: &Path| fs::read_dir(folder).is_ok_and(|mut inside| inside.next().is_none());
    near.is_some_and(|folder| folder != pc.home && folder.starts_with(&pc.home) && is_empty(folder))
}

/// A link whose target isn't there. A target that only can't be reached, such as in the home of somebody else, says nothing.
fn leads_nowhere(path: &Path) -> Option<PathBuf> {
    let target = fs::read_link(path).ok()?;
    let gone = fs::metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound);
    gone.then_some(target)
}

/// Broken links in the user's own folders, and whether all of those were looked at. Hidden folders belong to programs, but for the one with the
/// user's own commands.
pub fn links(pc: &Pc, stop: &dyn Fn() -> bool) -> (Vec<Loose>, bool) {
    links_of(pc, MOST, stop)
}

fn links_of(pc: &Pc, most: usize, stop: &dyn Fn() -> bool) -> (Vec<Loose>, bool) {
    let Ok(home) = fs::metadata(&pc.home) else { return (vec![], true) };
    let mut todo: Vec<(PathBuf, usize)> = vec![(pc.home.clone(), 0), (pc.home.join(".local/bin"), DEEP)];
    let (mut all, mut seen) = (vec![], 0);
    'all: while let Some((folder, deep)) = todo.pop() {
        for path in in_folder(&folder) {
            seen += 1;
            if seen > most || stop() {
                break 'all;
            }
            let Ok(about) = path.symlink_metadata() else { continue };
            if about.is_symlink() {
                let Some(target) = leads_nowhere(&path).filter(|_| !hidden(&path)) else { continue };
                let away = on_a_drive(pc, &target, &folder);
                let says = target.to_string_lossy().into_owned();
                all.push(Loose { path, what: What::Link, size: 0, at: about.mtime(), name: String::new(), says, away, used: None });
            } else if about.is_dir() && deep < DEEP && about.dev() == home.dev() && !hidden(&path) {
                let theirs = path.file_name().is_some_and(|name| THEIRS.iter().any(|one| name == *one));
                if !theirs {
                    todo.push((path, deep + 1));
                }
            }
        }
    }
    all.sort_by(|a, b| a.path.cmp(&b.path));
    (all, seen <= most)
}

/// The entries that the user can change: the menu, the desktop, and what starts with the session.
fn own_entries(pc: &Pc) -> Vec<PathBuf> {
    let desktop = user_place(pc, "DESKTOP", "Desktop");
    let mut all = entries_in(&pc.data_home().join("applications"));
    let is_entry = |path: &PathBuf| path.extension().is_some_and(|end| end == "desktop");
    all.extend([desktop, pc.config_home().join("autostart")].iter().flat_map(|folder| in_folder(folder)).filter(is_entry));
    all
}

/// Also when it can't be said, such as when a disk with Flatpak apps isn't connected.
fn has_flatpak(pc: &Pc, id: &str) -> bool {
    let there = |folder: &Path| folder.join("app").join(id).try_exists().unwrap_or(true);
    leftovers::installations(pc).map_or(true, |all| all.iter().any(|(_, folder)| there(folder)))
}

/// What an entry needs and what isn't there. None: everything is there, or it can't be said.
pub(crate) fn missing(pc: &Pc, line: &str) -> Option<String> {
    let mut words = words_of(line)?;
    words.retain(|word| !word.is_empty());
    let words = crate::apps::behind_env(&words)?;
    let program = words.first()?;
    if program.contains(['$', '~', '`']) {
        return None; // a shell would make something else of it
    }
    let here = |path: &str| Path::new(path).exists() || pc.exists(path);
    if program.starts_with('/') && !here(program) || !program.contains('/') && !pc.have(program) {
        return Some(program.clone());
    }
    let name = program.rsplit('/').next().unwrap_or_default();
    if name == "flatpak" && words.get(1).is_some_and(|word| word == "run") {
        let id = words[2..].iter().find(|word| !word.starts_with('-'))?;
        let id = id.split('/').next().unwrap_or_default();
        return (id.contains('.') && !has_flatpak(pc, id)).then(|| id.to_string());
    }
    if ["sh", "bash", "dash", "zsh", "python", "python3", "perl"].contains(&name) {
        return words.get(1).filter(|script| script.starts_with('/') && !here(script)).cloned();
    }
    None
}

/// The same for what stands behind "TryExec": one program or its path, which can have blanks in it, and no command.
pub(crate) fn missing_to_try(pc: &Pc, name: &str) -> Option<String> {
    let name = name.trim();
    let bare = name.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')).unwrap_or(name);
    (!bare.is_empty() && !pc.have(bare)).then(|| bare.to_string())
}

/// Entries whose program is gone.
pub fn entries(pc: &Pc) -> Vec<Loose> {
    let one = |path: PathBuf| {
        let about = path.symlink_metadata().ok()?;
        let values = startup::values(&startup::read(&path)?);
        let get = |name: &str| values.get(name).map(|text| text.trim()).unwrap_or_default();
        let yes = |name: &str| get(name).eq_ignore_ascii_case("true");
        if yes("Hidden") || yes("NoDisplay") {
            return None; // it is there to hide another one
        }
        let gone = match get("Type") {
            "Link" => get("URL")
                .strip_prefix("file://")
                .filter(|file| !file.contains('%') && !Path::new(file).exists() && !pc.exists(file))
                .map(String::from),
            "Application" | "" => missing_to_try(pc, get("TryExec")).or_else(|| missing(pc, get("Exec"))),
            _ => None,
        }?;
        let name = Some(get("Name"))
            .filter(|name| !name.is_empty())
            .map_or_else(|| path.file_stem().unwrap_or_default().to_string_lossy().into_owned(), String::from);
        let away = on_a_drive(pc, Path::new(&gone), Path::new("/"));
        Some(Loose { what: What::Entry, size: 0, at: about.mtime(), name, says: gone, away, used: None, path })
    };
    let all: BTreeSet<PathBuf> = own_entries(pc).into_iter().collect();
    all.into_iter().filter_map(one).collect()
}

// ---------- into the Trash --------------------------------------------------------

/// Letters that a note in the Trash may have as they are.
fn coded(path: &Path) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"/-_.~".contains(&b);
    path.as_os_str().as_bytes().iter().map(|&b| if plain(b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect()
}

/// The Trash for a file, and how its note names it. Only a Trash on the same disk takes a file without copying it.
fn trash_for(pc: &Pc, path: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let (folder, name) = path.parent().zip(path.file_name()).ok_or(io::ErrorKind::InvalidInput)?;
    let disk = fs::metadata(folder)?.dev();
    let own = pc.data_home();
    let near = own.ancestors().find_map(|folder| fs::metadata(folder).ok()).ok_or(io::ErrorKind::NotFound)?;
    if near.dev() == disk {
        return Ok((own.join("Trash"), path.into()));
    }
    // on the way to it can be a link that leads to the other disk
    let folder = &crate::files::real_path(folder);
    let top = folder.ancestors().take_while(|above| fs::metadata(above).is_ok_and(|about| about.dev() == disk)).last().unwrap_or(folder);
    // a subvolume of btrfs has a number of its own, too, and nobody looks for a Trash in it
    if !crate::files::mount_points(pc).iter().any(|place| place == top) {
        return Err(io::Error::other(tr!("it is in a part of the disk without a Trash of its own. Your file manager can delete it")));
    }
    Ok((top.join(format!(".Trash-{}", pc.uid)), folder.strip_prefix(top).unwrap_or(folder).join(name)))
}

/// Moves a file or a link into the Trash, where the file manager can put it back.
pub fn into_trash(pc: &Pc, path: &Path) -> io::Result<()> {
    let (trash, named) = trash_for(pc, path)?;
    let folder = |name: &str| {
        let folder = trash.join(name);
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
        let about = folder.symlink_metadata()?;
        if about.is_dir() && about.uid() == nix::unistd::geteuid().as_raw() {
            Ok(folder)
        } else {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        }
    };
    let (files, info) = (folder("files")?, folder("info")?);
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let note = format!("[Trash Info]\nPath={}\nDeletionDate={}\n", coded(&named), date(pc.now(), "%Y-%m-%dT%H:%M:%S"));
    for n in 1..10_000 {
        let mut name: OsString = name.into();
        if n > 1 {
            name.push(format!(".{n}"));
        }
        let mut of_note = name.clone();
        of_note.push(".trashinfo");
        let of_note = info.join(of_note);
        let mut file = match OpenOptions::new().write(true).create_new(true).mode(0o600).open(&of_note) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let to = files.join(&name);
        let moved = if to.symlink_metadata().is_ok() {
            Err(io::ErrorKind::AlreadyExists.into())
        } else {
            file.write_all(note.as_bytes()).and_then(|()| fs::rename(path, &to))
        };
        match moved {
            Ok(()) => return Ok(()),
            Err(e) => {
                let _ = fs::remove_file(&of_note);
                if e.kind() != io::ErrorKind::AlreadyExists {
                    return Err(e);
                }
            }
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// Moves one of them away, if it still is what was shown.
pub fn away(pc: &Pc, one: &Loose) -> Result<(), String> {
    let never = keep::guard(pc).map_err(|e| e.to_string())?;
    if never.near(&one.path) {
        return Err(stays());
    }
    let changed = || tr!("it isn't what it was in the list any more");
    let about = one.path.symlink_metadata().map_err(|e| reason(&e))?;
    let same = match one.what {
        What::Installer => about.is_file() && about.len() == one.size && about.mtime() == one.at,
        What::Link => leads_nowhere(&one.path).is_some_and(|target| target.to_string_lossy() == one.says),
        What::Entry => entries(pc).iter().any(|now| now.path == one.path && now.says == one.says),
    };
    if !same {
        return Err(changed());
    }
    into_trash(pc, &one.path).map_err(|e| reason(&e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;
    use std::os::unix::fs::symlink;

    fn names(all: &[Loose]) -> Vec<String> {
        all.iter().map(|one| one.path.file_name().unwrap().to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn installers_and_who_uses_them() {
        let home = Home::new();
        let pc = home.pc.clone();
        let down = pc.home.join("Downloads");
        for (name, size) in
            [("Big.AppImage", 50), ("tool.x86_64.rpm", 20), ("old/system.iso", 30), ("letter.pdf", 9), (".hidden/x.rpm", 5), (".rpm", 1)]
        {
            fs::create_dir_all(down.join(name).parent().unwrap()).unwrap();
            fs::write(down.join(name), vec![0; size]).unwrap();
        }
        symlink(down.join("tool.x86_64.rpm"), down.join("link.rpm")).unwrap();
        assert_eq!(names(&installers(&pc)), ["Big.AppImage", "system.iso", "tool.x86_64.rpm"]);
        let entry = pc.data_home().join("applications/big.desktop");
        fs::create_dir_all(entry.parent().unwrap()).unwrap();
        fs::write(&entry, format!("[Desktop Entry]\nName=Big\nExec=\"{}\" %U\n", down.join("Big.AppImage").display())).unwrap();
        assert_eq!(installers(&pc)[0].used, Some(Use::Entry("Big".into())));
        // a sandbox needs its program, and its own menu entry doesn't name that
        let boxes = |text: String| {
            fs::create_dir_all(pc.config_home().join("tux-crew")).unwrap();
            fs::write(pc.config_home().join("tux-crew/sandboxes.json"), text).unwrap();
        };
        let one = r#"{"id":"1","name":"Tool","file":"FILE","words":[],"windows":"none","online":false,"sound":false,"graphics":false,"around":false,"keeps":false,"reads":[],"writes":[]}"#;
        boxes(format!("[{}]", one.replace("FILE", &down.join("tool.x86_64.rpm").to_string_lossy())));
        let who = || installers(&pc).into_iter().map(|one| one.used).collect::<Vec<_>>();
        assert_eq!(who(), [Some(Use::Entry("Big".into())), None, Some(Use::Sandbox("Tool".into()))]);
        boxes("[{".into());
        assert!(matches!(&who()[..], [Some(Use::Entry(_)), Some(Use::Unknown(_)), Some(Use::Unknown(_))]));
        boxes("[]".into());
        // the folder is a link, and the entry has the real path
        fs::rename(&down, pc.home.join("real")).unwrap();
        symlink("real", &down).unwrap();
        fs::write(&entry, format!("[Desktop Entry]\nName=Real\nExec=\"{}\" %U\n", pc.home.join("real/Big.AppImage").display())).unwrap();
        assert_eq!(installers(&pc)[0].used, Some(Use::Entry("Real".into())));
        let ours = pc.with_env("APPIMAGE", down.join("Big.AppImage"));
        assert_eq!(names(&installers(&ours)), ["system.iso", "tool.x86_64.rpm"]);
    }

    /// The settings of the desktop can name one on another disk.
    #[test]
    fn a_folder_for_downloads_outside_the_home_folder() {
        let home = Home::new();
        home.pc.put("/mnt/data/Downloads/tool.rpm", "x");
        home.put("Downloads/other.rpm", "x");
        let at = |place: &str| installers(&home.pc.clone().programs(&[("xdg-user-dir DOWNLOAD", 0, place)]));
        assert_eq!(names(&at("/mnt/data/Downloads\n")), ["tool.rpm"]);
        // it isn't mounted, or turned off
        assert_eq!(names(&at("/mnt/gone\n")), ["other.rpm"]);
        assert_eq!(names(&at(&format!("{}\n", home.pc.home.display()))), ["other.rpm"]);
    }

    #[test]
    fn links_that_lead_nowhere() {
        let home = Home::new();
        let pc = &home.pc;
        for folder in ["Documents/a/node_modules", ".config/x", ".local/bin", "Pictures", "Games/lake/drive_c/windows"] {
            fs::create_dir_all(pc.home.join(folder)).unwrap();
        }
        fs::write(pc.home.join("Documents/there"), "x").unwrap();
        for (target, link) in [
            ("there", "Documents/fine"),
            ("gone", "Documents/broken"),
            ("/nowhere/tool", ".local/bin/tool"),
            ("gone", ".config/x/lock"),
            ("gone", "Documents/a/node_modules/x"),
            ("/gone/proton/dxgi.dll", "Games/lake/drive_c/windows/dxgi.dll"),
            ("/run/media/alex/stick/photos", "Pictures/stick"),
            ("/run/user/1000/gvfs/smb-share:server=nas,share=all", "Documents/nas"),
            ("gone", "Documents/.lock"),
            ("../../../../../../../../../../mnt/disk/Music", "Documents/music"),
        ] {
            symlink(target, pc.home.join(link)).unwrap();
        }
        let (found, all) = links(pc, &|| false);
        assert!(all && !links_of(pc, 5, &|| false).1);
        assert_eq!(names(&found), ["tool", "broken", "music", "nas", "stick"]);
        assert_eq!(
            (found[0].says.as_str(), found.iter().map(|one| one.away).collect::<Vec<_>>()),
            ("/nowhere/tool", vec![false, false, true, true, true])
        );
        assert_eq!(links(pc, &|| true).0, []);
    }

    #[test]
    fn entries_whose_program_is_gone() {
        let home = Home::new();
        let pc = home.pc.clone().programs(&[("gimp", 0, ""), ("flatpak", 0, ""), ("bash", 0, "")]);
        let (menu, start) = (pc.data_home().join("applications"), pc.config_home().join("autostart"));
        fs::create_dir_all(&menu).unwrap();
        fs::create_dir_all(&start).unwrap();
        fs::create_dir_all(pc.path("/var/lib/flatpak/app/org.example.There")).unwrap();
        for (file, text) in [
            ("fine", "Exec=env A=/b gimp %U"),
            ("without", "Exec=env -u WAYLAND_DISPLAY gimp %U"),
            ("odd", "Exec=env -S 'nothere x'"),
            ("without-gone", "Exec=env -C /opt -i nothere"),
            ("gone", "Exec=nothere --x"),
            ("path", "Exec=\"/opt/my app/run\" %f"),
            ("flat", "Exec=/usr/bin/flatpak run --branch=stable org.example.There"),
            ("flat-gone", "Exec=flatpak run --branch=stable org.example.Gone @@u %U @@"),
            ("script", "Exec=bash /opt/x/start.sh"),
            ("inline", "Exec=bash -c 'x /opt/no'"),
            ("shell", "Exec=$HOME/bin/x"),
            ("hidden", "NoDisplay=true\nExec=nothere"),
            ("off", "Hidden=true\nExec=nothere"),
            ("tried", "TryExec=nothere\nExec=gimp"),
            ("blank", "TryExec=/opt/my studio.AppImage\nExec=\"/opt/my studio.AppImage\" %U"),
            ("drive", "Exec=/mnt/games/start"),
            ("link", "Type=Link\nURL=file:///opt/gone.txt"),
            ("web", "Type=Link\nURL=https://example.org"),
        ] {
            fs::write(menu.join(format!("{file}.desktop")), format!("[Desktop Entry]\nName=The {file}\n{text}\n")).unwrap();
        }
        let blank = pc.put("/opt/my studio.AppImage", "x");
        fs::set_permissions(&blank, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        fs::write(pc.path("/usr/bin/flatpak"), "").unwrap_or_else(|_| drop(pc.put("/usr/bin/flatpak", "")));
        fs::write(start.join("old.desktop"), "[Desktop Entry]\nExec=/opt/old/run\n").unwrap();
        let found = entries(&pc);
        let short: Vec<_> = found.iter().map(|one| (one.name.trim_start_matches("The "), one.says.as_str(), one.away)).collect();
        assert_eq!(
            short,
            [
                ("old", "/opt/old/run", false),
                ("drive", "/mnt/games/start", true),
                ("flat-gone", "org.example.Gone", false),
                ("gone", "nothere", false),
                ("link", "/opt/gone.txt", false),
                ("path", "/opt/my app/run", false),
                ("script", "/opt/x/start.sh", false),
                ("tried", "nothere", false),
                ("without-gone", "nothere", false),
            ]
        );
    }

    /// Such as a vault or a folder in the cloud, which is an empty folder while it is closed.
    #[test]
    fn into_a_folder_that_is_closed_now() {
        let home = Home::new();
        fs::create_dir_all(home.path("Vaults/work")).unwrap();
        std::os::unix::fs::symlink(home.path("Vaults/work/deep/plan.odt"), home.path("plan")).unwrap();
        let of = |home: &Home| links(&home.pc, &|| false).0.into_iter().map(|one| one.away).collect::<Vec<_>>();
        assert_eq!(of(&home), [true]);
        home.put("Vaults/work/other.odt", "x");
        assert_eq!(of(&home), [false]);
    }

    /// A subvolume of btrfs has a number of its own without being mounted, and no file manager looks for a Trash in it.
    #[test]
    fn a_trash_only_where_something_is_mounted() {
        let home = Home::new();
        let Ok(other) = tempfile::tempdir_in("/dev/shm") else { return };
        let file = other.path().join("a/x.iso");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "x").unwrap();
        if fs::metadata(&file).unwrap().dev() == fs::metadata(&home.pc.home).unwrap().dev() {
            return;
        }
        assert!(trash_for(&home.pc, &file).unwrap_err().to_string().contains("file manager"));
        home.pc.put("/proc/self/mountinfo", "30 25 0:26 / /dev/shm rw,nosuid shared:5 - tmpfs tmpfs rw\n");
        let (trash, _) = trash_for(&home.pc, &file).unwrap();
        assert!(trash == Path::new(&format!("/dev/shm/.Trash-{}", home.pc.uid)));
        // a folder of the home folder that is a link to that disk
        symlink(other.path(), home.path("Downloads")).unwrap();
        let (trash, named) = trash_for(&home.pc, &home.path("Downloads/a/x.iso")).unwrap();
        assert_eq!(trash, Path::new(&format!("/dev/shm/.Trash-{}", home.pc.uid)));
        assert_eq!(Path::new("/dev/shm").join(named), crate::files::real_path(&file));
    }

    #[test]
    fn into_the_trash_and_only_what_was_shown() {
        let home = Home::new();
        let pc = &home.pc;
        let down = pc.home.join("Downloads");
        fs::create_dir_all(&down).unwrap();
        let file = down.join("ä b%.rpm");
        for text in ["one", "two"] {
            fs::write(&file, text).unwrap();
            away(pc, &installers(pc)[0]).unwrap();
            assert!(!file.exists());
        }
        let trash = pc.data_home().join("Trash");
        assert_eq!(fs::read(trash.join("files/ä b%.rpm")).unwrap(), b"one");
        assert_eq!(fs::read(trash.join("files/ä b%.rpm.2")).unwrap(), b"two");
        let note = fs::read_to_string(trash.join("info/ä b%.rpm.2.trashinfo")).unwrap();
        assert!(note.starts_with("[Trash Info]\nPath=/") && note.contains("/Downloads/%C3%A4%20b%25.rpm\nDeletionDate=20"), "{note}");
        fs::write(&file, "three").unwrap();
        let shown = installers(pc).remove(0);
        fs::write(&file, "another one").unwrap();
        assert_eq!(away(pc, &shown), Err("it isn't what it was in the list any more".into()));
        let shown = installers(pc).remove(0);
        keep::save(pc, &[keep::folder(&down)]).unwrap();
        assert_eq!(away(pc, &shown), Err(stays()));
        assert!(file.exists());
    }
}
