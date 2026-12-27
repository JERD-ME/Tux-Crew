// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Which file has the picture of an app. A menu entry says a file or a name, and the theme of the desktop has a file for each name and size.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::nutshell::{self, Look};
use crate::pc::{Pc, in_folder};

/// Has a picture for nearly every app, and every other theme falls back to it.
const LAST: &str = "hicolor";
/// What a theme can say about a folder whose pictures aren't those of apps.
const OTHERS: [&str; 6] = ["Actions", "Animations", "Emblems", "Emotes", "International", "Status"];

/// A folder with pictures of one size.
struct Shelf {
    place: PathBuf,
    size: u32,
    /// Drawings that fit every size.
    drawn: bool,
}

pub struct Icons {
    root: Pc,
    /// Of each theme, in the order in which they are asked.
    themes: Vec<Vec<Shelf>>,
    loose: Vec<PathBuf>,
}

impl Icons {
    pub fn new(pc: &Pc) -> Icons {
        let system = pc.env("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        let mut shared = vec![pc.data_home()];
        shared.extend(system.split(':').filter(|p| p.starts_with('/')).map(|p| pc.path(p)));
        shared.push(pc.data_home().join("flatpak/exports/share"));
        shared.extend(["/var/lib/flatpak/exports/share", "/var/lib/snapd/desktop", "/usr/share"].map(|p| pc.path(p)));
        let mut places = vec![pc.home.join(".icons")];
        for place in &shared {
            let place = place.join("icons");
            if !places.contains(&place) {
                places.push(place);
            }
        }
        let mut names: Vec<String> = Look::new(pc).icon_themes();
        let (mut at, mut themes) = (0, vec![]);
        while let Some(name) = names.get(at).cloned() {
            at += 1;
            let (shelves, parents) = theme(&places, &name);
            themes.push(shelves);
            for parent in parents {
                if !names.contains(&parent) && names.len() < 12 {
                    names.push(parent);
                }
            }
        }
        // the one for all is asked last, wherever it was named
        if let Some(at) = names.iter().position(|n| n == LAST) {
            let last = themes.remove(at);
            themes.push(last);
        } else {
            themes.push(theme(&places, LAST).0);
        }
        let loose = shared.iter().map(|p| p.join("pixmaps")).chain([pc.path("/usr/share/icons")]).filter(|p| p.is_dir()).collect();
        Icons { root: pc.clone(), themes, loose }
    }

    /// The best file for this size in dots.
    pub fn file(&self, name: &str, side: u32) -> Option<PathBuf> {
        if name.starts_with('/') {
            let path = Path::new(name);
            // what this app found itself has its whole path
            let path = if path.starts_with(&self.root.home) { path.to_path_buf() } else { self.root.path(name) };
            return path.is_file().then_some(path);
        }
        let name = ["png", "svg", "xpm"].iter().find_map(|end| name.strip_suffix(end)?.strip_suffix('.')).unwrap_or(name);
        if name.is_empty() || name.contains('/') {
            return None;
        }
        let in_theme = |shelves: &Vec<Shelf>| {
            let files = shelves.iter().flat_map(|s| ["svg", "png"].map(|end| (s, end == "svg", s.place.join(format!("{name}.{end}")))));
            let there = files.filter(|(.., file)| file.is_file());
            // drawings that are made for a small size have fewer lines, and look better there
            let best = there.min_by_key(|(s, svg, _)| match (s.size, s.drawn && *svg) {
                (_, true) => (1, 0),
                (size, false) if size >= side => (if size <= side * 3 / 2 { 0 } else { 2 }, size),
                (size, false) => (3, u32::MAX - size),
            });
            best.map(|(.., file)| file)
        };
        if let Some(file) = self.themes.iter().find_map(in_theme) {
            return Some(file);
        }
        let loose = self.loose.iter().flat_map(|place| ["svg", "png"].map(|end| place.join(format!("{name}.{end}"))));
        loose.into_iter().find(|file| file.is_file())
    }
}

/// The folders of a theme that are there, and the themes that it is built on.
fn theme(places: &[PathBuf], name: &str) -> (Vec<Shelf>, Vec<String>) {
    let homes: Vec<PathBuf> = places.iter().map(|p| p.join(name)).filter(|p| p.is_dir()).collect();
    let about = homes.iter().map(|p| p.join("index.theme")).find(|p| p.is_file());
    let about = nutshell::sections(about.as_slice());
    let list = |key: &str| about.word("Icon Theme", key).split(',').map(|w| w.trim().to_string()).filter(|w| !w.is_empty()).collect::<Vec<_>>();
    let mut folders: HashMap<String, (u32, bool)> = HashMap::new();
    for folder in list("Directories").into_iter().chain(list("ScaledDirectories")).filter(|f| !f.contains("..") && !f.starts_with('/')) {
        let number = |key: &str| about.word(&folder, key).parse::<u32>().ok();
        if !OTHERS.contains(&about.word(&folder, "Context")) {
            let drawn = about.word(&folder, "Type").eq_ignore_ascii_case("Scalable");
            let size = number("Size").unwrap_or(0).saturating_mul(number("Scale").unwrap_or(1));
            folders.insert(folder, (size, drawn));
        }
    }
    let mut shelves = vec![];
    for home in &homes {
        for (folder, (size, drawn)) in &folders {
            shelves.push(Shelf { place: home.join(folder), size: *size, drawn: *drawn });
        }
        if name == LAST {
            // apps from elsewhere put their pictures there without a list of the folders
            for size in in_folder(home) {
                let words = size.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let number = words.split('x').next().and_then(|n| n.parse().ok());
                let place = size.join("apps");
                if !shelves.iter().any(|s| s.place == place) {
                    shelves.push(Shelf { place, size: number.unwrap_or(0), drawn: words == "scalable" });
                }
            }
        }
    }
    shelves.retain(|s| s.place.is_dir());
    shelves.sort_by(|a, b| a.place.cmp(&b.place)); // the same one every time
    (shelves, list("Inherits"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_for_a_name() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).with_env("XDG_CURRENT_DESKTOP", "KDE");
        pc.put("/home/alex/.config/kdeglobals", "[Icons]\nTheme=Mine\n");
        pc.put(
            "/usr/share/icons/Mine/index.theme",
            "[Icon Theme]\nName=Mine\nInherits=Base,hicolor\nDirectories=apps/16,apps/64,apps/any,actions/16,../../out\n[apps/16]\nSize=16\n\
             Context=Applications\n[apps/64]\nSize=64\n[apps/any]\nSize=48\nType=Scalable\n[actions/16]\nSize=16\nContext=Actions\n",
        );
        pc.put("/usr/share/icons/Base/index.theme", "[Icon Theme]\nDirectories=48x48/apps\nInherits=Mine\n[48x48/apps]\nSize=48\n");
        for file in [
            "usr/share/icons/Mine/apps/16/browser.png",
            "usr/share/icons/Mine/apps/64/browser.png",
            "usr/share/icons/Mine/apps/any/browser.svg",
            "usr/share/icons/Mine/apps/64/editor.png",
            "usr/share/icons/Mine/actions/16/close.png",
            "usr/share/icons/Base/48x48/apps/player.png",
            "usr/share/icons/hicolor/48x48/apps/player.png",
            "var/lib/flatpak/exports/share/icons/hicolor/scalable/apps/org.example.Notes.svg",
            "home/alex/.local/share/icons/hicolor/32x32/apps/steam_icon_440.png",
            "home/alex/.local/share/icons/hicolor/256x256/apps/steam_icon_440.png",
            "usr/share/pixmaps/old.png",
            "snap/thing/current/icon.png",
        ] {
            pc.put(&format!("/{file}"), "x");
        }
        let icons = Icons::new(&pc);
        for (name, side, wanted) in [
            ("browser", 16, "usr/share/icons/Mine/apps/16/browser.png"),
            ("browser", 32, "usr/share/icons/Mine/apps/any/browser.svg"),
            ("editor.png", 24, "usr/share/icons/Mine/apps/64/editor.png"),
            ("player", 24, "usr/share/icons/Base/48x48/apps/player.png"),
            ("org.example.Notes", 24, "var/lib/flatpak/exports/share/icons/hicolor/scalable/apps/org.example.Notes.svg"),
            ("steam_icon_440", 24, "home/alex/.local/share/icons/hicolor/32x32/apps/steam_icon_440.png"),
            ("steam_icon_440", 64, "home/alex/.local/share/icons/hicolor/256x256/apps/steam_icon_440.png"),
            ("old", 24, "usr/share/pixmaps/old.png"),
            ("/snap/thing/current/icon.png", 24, "snap/thing/current/icon.png"),
        ] {
            assert_eq!(icons.file(name, side), Some(folder.path().join(wanted)), "{name} {side}");
        }
        for name in ["close", "nothing", "", "../browser", "/etc/none.png"] {
            assert_eq!(icons.file(name, 24), None, "{name}");
        }
        let own = pc.home.join(".local/share/icons/hicolor/32x32/apps/steam_icon_440.png");
        assert_eq!(icons.file(own.to_str().unwrap(), 24), Some(own));
    }

    #[test]
    fn a_pc_without_any() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(Icons::new(&Pc::pretend(folder.path())).file("browser", 24), None);
    }
}
