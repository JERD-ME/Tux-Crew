// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The app's own entry in the app menu, and which file starts the app without the user being there.

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::files::write_whole;
use crate::names;
use crate::pc::Pc;

const ICON: &str = include_str!("../icon.svg");

pub fn menu_file(pc: &Pc) -> PathBuf {
    pc.data_home().join(format!("applications/{}.desktop", names::ID))
}

fn icon_file(pc: &Pc) -> PathBuf {
    pc.data_home().join(format!("icons/hicolor/scalable/apps/{}.svg", names::ID))
}

/// The file that the app menu and the schedule start: the one that runs now. None: nothing may start it by itself, because it isn't a finished
/// build, or because it is where another account could put its own file in its place.
pub fn menu_target(pc: &Pc) -> Option<PathBuf> {
    if names::built().is_none() && !pc.made_up() {
        return None;
    }
    let given = pc.env_path("APPIMAGE").filter(|p| p.is_file());
    // the tests themselves are no app
    let file = given.or_else(|| std::env::current_exe().ok().filter(|_| !pc.made_up()))?;
    is_safe(pc, &file).then_some(file)
}

/// Can no other account than root change what is at this path? Each folder on the way counts, also those behind a link.
fn is_safe(pc: &Pc, file: &Path) -> bool {
    // a link in a folder of somebody else can lead anywhere later, so the way to it counts as well
    let as_written = file.parent().is_some_and(|folder| folders_are_safe(pc, folder));
    let real = fs::canonicalize(file).ok().filter(|real| real.metadata().is_ok_and(|m| ours(pc, &m) && m.mode() & 0o002 == 0));
    as_written && real.is_some_and(|real| real.parent().is_some_and(|folder| folders_are_safe(pc, folder)))
}

fn ours(pc: &Pc, m: &fs::Metadata) -> bool {
    m.uid() == 0 || m.uid() == pc.uid
}

/// In a folder that everybody can write to, such as /tmp, only a folder of the user's own is safe, and only when nobody else may rename it there.
/// Groups are left out: on many systems, each user has one alone, and new folders can be written by it.
fn folders_are_safe(pc: &Pc, folder: &Path) -> bool {
    let Ok(m) = folder.metadata() else { return false };
    let shut = m.is_dir() && ours(pc, &m) && m.mode() & 0o002 == 0;
    let above = |up: &Path| folders_are_safe(pc, up) || is_sticky(up) && up.parent().is_none_or(|top| folders_are_safe(pc, top));
    shut && folder.parent().is_none_or(above)
}

/// Everybody can write here, but only delete and rename what is their own.
fn is_sticky(folder: &Path) -> bool {
    folder.metadata().is_ok_and(|m| m.uid() == 0 && m.mode() & 0o1000 != 0)
}

/// Is the app where neither the app menu nor systemd can start it? A line break in the path, or bytes that aren't text.
pub fn odd_place(pc: &Pc) -> bool {
    menu_target(pc).is_some_and(|p| p.to_str().is_none_or(|path| path.contains('\n')))
}

/// How the menu starts the app. The command is read twice: first as a text of a desktop file, where a backslash is written double, then as a
/// command.
pub fn exec_line(pc: &Pc) -> String {
    exec_of(&menu_target(pc).unwrap_or_default(), &[])
}

/// The same for an entry that starts the app with these options. They are plain words. None: nothing may start the app by itself.
pub fn exec_with(pc: &Pc, options: &[&str]) -> Option<String> {
    (!odd_place(pc)).then(|| menu_target(pc)).flatten().map(|app| exec_of(&app, options))
}

fn exec_of(app: &Path, options: &[&str]) -> String {
    let mut command = String::new();
    for c in app.to_string_lossy().chars() {
        match c {
            '\\' => command.push_str(r"\\\\"),
            '"' | '`' | '$' => command.extend([r"\\", c.encode_utf8(&mut [0; 4])]),
            '%' => command.push_str("%%"),
            c => command.push(c),
        }
    }
    // GNOME looks for the program before it has read the % codes, so a folder with a % in its name needs "env" in front
    let options: String = options.iter().map(|option| format!(" {option}")).collect();
    format!("Exec={}\"{command}\"{options}\n", if command.contains('%') { "env " } else { "" })
}

pub fn in_menu(pc: &Pc) -> bool {
    menu_target(pc).is_some() && fs::read_to_string(menu_file(pc)).is_ok_and(|text| text.contains(&exec_line(pc)))
}

pub fn add_to_menu(pc: &Pc) -> io::Result<()> {
    let (icon, entry) = (icon_file(pc), menu_file(pc));
    let text = format!(
        "[Desktop Entry]\nType=Application\nName={name}\nComment=Check-ups, updates and cleanup\n{exec}Icon={id}\nTerminal=false\n\
         Categories=System;\nStartupWMClass={id}\n",
        name = names::NAME,
        id = names::ID,
        exec = exec_line(pc)
    );
    for (file, text) in [(&icon, ICON), (&entry, &text)] {
        fs::create_dir_all(file.parent().unwrap_or(file))?;
        write_whole(file, text)?;
    }
    tell_the_desktop(pc);
    Ok(())
}

/// Takes the entry and its picture away. The app itself and its settings stay, and nothing puts the entry back but `add_to_menu`.
pub fn remove_from_menu(pc: &Pc) -> io::Result<()> {
    for file in [menu_file(pc), icon_file(pc)] {
        match fs::remove_file(file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    tell_the_desktop(pc);
    Ok(())
}

/// The lists of the desktop are made again. Plasma also remembers that it once had no picture of this name, until it hears that pictures have
/// changed.
pub(crate) fn tell_the_desktop(pc: &Pc) {
    if let Some(folder) = menu_file(pc).parent().filter(|_| pc.have("update-desktop-database")) {
        pc.run(["update-desktop-database".as_ref(), folder.as_os_str()]);
    }
    if tell_plasma(pc) && pc.have("busctl") {
        // the groups of pictures there are: on the desktop, in toolbars and so on
        for group in ["0", "1", "2", "3", "4", "5"] {
            pc.run_for(5.0, ["busctl", "--user", "emit", "/KIconLoader", "org.kde.KIconLoader", "iconChanged", "i", group]);
        }
    }
}

/// Has Plasma read all menu entries again, and which app opens what. False: it isn't there.
pub(crate) fn tell_plasma(pc: &Pc) -> bool {
    let tool = ["kbuildsycoca6", "kbuildsycoca5"].into_iter().find(|name| pc.have(name));
    tool.map(|name| pc.run_for(30.0, [name])).is_some()
}

/// The desktop shows the picture that lies beside the entry, so that has to be the one of this app. A link leads to one that the user has chosen.
pub fn fresh_picture(pc: &Pc) -> io::Result<()> {
    let icon = icon_file(pc);
    if !menu_file(pc).exists() || icon.is_symlink() || fs::read(&icon).is_ok_and(|now| now == ICON.as_bytes()) {
        return Ok(());
    }
    fs::create_dir_all(icon.parent().unwrap_or(&icon))?;
    write_whole(&icon, ICON)?;
    tell_the_desktop(pc);
    Ok(())
}

/// Puts the entry in the place of the one under the other name, if there is one.
pub fn take_over(pc: &Pc) -> io::Result<()> {
    let other = pc.data_home().join(format!("applications/{}.desktop", names::OTHER_ID));
    if other.symlink_metadata().is_err() {
        return Ok(());
    }
    fs::remove_file(&other)?;
    let _ = fs::remove_file(pc.data_home().join(format!("icons/hicolor/scalable/apps/{}.svg", names::OTHER_ID)));
    add_to_menu(pc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{PermissionsExt, symlink};

    /// A made-up PC with the app in this folder, which belongs to whoever runs the tests.
    fn with_app(folder: impl AsRef<Path>) -> (Home, PathBuf) {
        let mut home = Home::new();
        home.pc.uid = nix::unistd::geteuid().as_raw();
        let app = home.pc.home.join(folder).join("Tux-Crew");
        fs::create_dir_all(app.parent().unwrap()).unwrap();
        fs::write(&app, "x").unwrap();
        home.pc = home.pc.with_env("APPIMAGE", &app);
        (home, app)
    }

    fn allow(path: &Path, mode: u32) {
        fs::set_permissions(path, PermissionsExt::from_mode(mode)).unwrap();
    }

    /// The Exec line by the rules of the Desktop Entry Specification: first as a string, then the quotes, then the % codes.
    fn unescaped(entry: &str) -> String {
        let line = entry.lines().find_map(|l| l.strip_prefix("Exec=")).unwrap();
        let (mut text, mut rest) = (String::new(), line.strip_prefix("env ").unwrap_or(line).chars());
        while let Some(c) = rest.next() {
            text.push(if c != '\\' { c } else { ['\\', ' ', '\n', '\t']["\\snt".find(rest.next().unwrap()).unwrap()] });
        }
        let (mut out, mut rest) = (String::new(), text.strip_prefix('"').unwrap().strip_suffix('"').unwrap().chars());
        while let Some(c) = rest.next() {
            assert!(!"\"`$".contains(c), "must be escaped");
            out.push(if c == '\\' { rest.next().unwrap() } else { c });
        }
        out.replace("%%", "%")
    }

    #[test]
    fn odd_folder_names_start() {
        for name in ["plain", "with space", "a$HOME b", "back\\slash", "quo\"te", "tick`date`", "100%f"] {
            let (home, app) = with_app(name);
            assert!(!in_menu(&home.pc) && !odd_place(&home.pc));
            add_to_menu(&home.pc).unwrap();
            assert!(in_menu(&home.pc), "{name}");
            let entry = fs::read_to_string(home.path(".local/share/applications/tux-crew.desktop")).unwrap();
            assert_eq!(unescaped(&entry), app.to_str().unwrap());
            assert!(entry.contains("Name=Tux Crew\n") && entry.contains("Icon=tux-crew\n"));
        }
    }

    #[test]
    fn out_of_the_menu_again() {
        let (mut home, app) = with_app("apps");
        let told = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let hears = told.clone();
        home.pc = home.pc.clone().answers(move |cmd| {
            let known = ["kbuildsycoca6", "busctl"].contains(cmd.last()?) || cmd.len() > 1 || cmd[0] == "kbuildsycoca6";
            hears.lock().unwrap().push(cmd.join(" "));
            known.then(|| (0, String::new()))
        });
        add_to_menu(&home.pc).unwrap();
        assert!(in_menu(&home.pc) && icon_file(&home.pc).exists());
        remove_from_menu(&home.pc).unwrap();
        assert!(!in_menu(&home.pc) && !menu_file(&home.pc).exists() && !icon_file(&home.pc).exists() && app.exists());
        remove_from_menu(&home.pc).unwrap(); // nothing is there any more
        let told = told.lock().unwrap();
        let signals = told.iter().filter(|cmd| cmd.starts_with("busctl --user emit /KIconLoader org.kde.KIconLoader iconChanged i ")).count();
        assert!(told.contains(&"kbuildsycoca6".to_string()) && signals == 18, "{told:?}");
        take_over(&home.pc).unwrap(); // at the next start
        assert!(!in_menu(&home.pc));
    }

    #[test]
    fn the_picture_is_that_of_the_app() {
        let (home, _) = with_app("apps");
        fresh_picture(&home.pc).unwrap();
        assert!(!icon_file(&home.pc).exists(), "nothing is put there when there is no entry");
        add_to_menu(&home.pc).unwrap();
        let entry = fs::read_to_string(menu_file(&home.pc)).unwrap();
        fs::write(icon_file(&home.pc), "<svg/>").unwrap();
        fresh_picture(&home.pc).unwrap();
        assert_eq!(fs::read_to_string(icon_file(&home.pc)).unwrap(), ICON);
        assert_eq!(fs::read_to_string(menu_file(&home.pc)).unwrap(), entry);
        // somebody has put another one in its place
        let own = home.path("own.svg");
        fs::write(&own, "<svg/>").unwrap();
        fs::remove_file(icon_file(&home.pc)).unwrap();
        symlink(&own, icon_file(&home.pc)).unwrap();
        fresh_picture(&home.pc).unwrap();
        assert_eq!(fs::read_to_string(own).unwrap(), "<svg/>");
        assert!(icon_file(&home.pc).is_symlink());
    }

    #[test]
    fn a_place_that_nobody_can_be_told() {
        for name in [OsStr::new("line\nbreak"), OsStr::from_bytes(b"caf\xe9")] {
            assert!(odd_place(&with_app(name).0.pc), "{name:?}");
        }
        assert!(!odd_place(&with_app("Apps & Töols").0.pc));
    }

    #[test]
    fn the_users_own_data_folder() {
        let (mut home, _) = with_app("apps");
        home.pc = home.pc.clone().with_env("XDG_DATA_HOME", home.path("data"));
        add_to_menu(&home.pc).unwrap();
        assert!(home.path("data/applications/tux-crew.desktop").exists());
        assert!(home.path("data/icons/hicolor/scalable/apps/tux-crew.svg").exists());
        assert!(!home.path(".local").exists());
    }

    #[test]
    fn an_app_that_is_not_there_is_not_started() {
        let (home, app) = with_app("apps");
        assert_eq!(menu_target(&home.pc), Some(app.clone()));
        fs::remove_file(app).unwrap();
        assert_eq!(menu_target(&home.pc), None);
        assert!(!in_menu(&home.pc));
        assert_eq!(menu_target(&Home::new().pc), None);
        assert_eq!(menu_target(&Pc::real()).is_some(), names::built().is_some()); // the tests are no finished build
    }

    /// Another account could put its own file there first, or instead.
    #[test]
    fn nothing_starts_it_from_a_folder_of_everybody() {
        let (home, app) = with_app("shared/own");
        let (own, shared) = (home.path("shared/own"), home.path("shared"));
        let safe = || menu_target(&home.pc).is_some();
        allow(&own, 0o775); // the usual mode on systems where each user has a group alone
        assert!(safe());
        allow(&own, 0o777);
        assert!(!safe());
        allow(&own, 0o1777); // others can't replace it there, but its name is known, and they can be there first
        assert!(!safe());
        allow(&own, 0o755);
        allow(&shared, 0o777); // others can rename the folder in it
        assert!(!safe());
        allow(&shared, 0o1777); // like /tmp: they can't
        assert_eq!(safe(), nix::unistd::geteuid().is_root()); // only one of root's is trusted with that
        allow(&shared, 0o755);
        allow(&app, 0o777);
        assert!(!safe());
        allow(&app, 0o755);
        assert!(safe());
    }

    #[test]
    fn a_link_counts_with_the_way_to_it_and_behind_it() {
        let (mut home, app) = with_app("apps");
        fs::create_dir(home.path("open")).unwrap();
        for (link, target) in [("open/link", app.clone()), ("link", home.path("open/app"))] {
            fs::write(home.path("open/app"), "x").unwrap();
            symlink(target, home.path(link)).unwrap();
            home.pc = home.pc.clone().with_env("APPIMAGE", home.path(link));
            allow(&home.path("open"), 0o755);
            assert!(menu_target(&home.pc).is_some(), "{link}");
            allow(&home.path("open"), 0o777);
            assert!(menu_target(&home.pc).is_none(), "{link}");
        }
    }

    #[test]
    fn a_folder_of_another_account() {
        let (mut home, _) = with_app("apps");
        assert!(menu_target(&home.pc).is_some());
        home.pc.uid += 1;
        assert_eq!(menu_target(&home.pc).is_some(), nix::unistd::geteuid().is_root());
    }
}
