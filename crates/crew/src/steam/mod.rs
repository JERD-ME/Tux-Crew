// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What a game is called that Steam started. Its unit only has the number that Steam gives it. This only reads Steam's own files on this PC.

pub mod appinfo;
pub mod change;
pub mod gamescope;
pub mod left;
pub mod library;
pub mod options;
pub mod ratings;
#[cfg(any(test, feature = "testing"))]
pub mod samples;
pub mod shortcuts;
pub mod tinker;
pub mod vdf;

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::files;
use crate::pc::{Pc, in_folder};

/// Where Steam can be, as a package of the system, a Flatpak or a Snap.
const PLACES: [&str; 6] = [
    ".local/share/Steam",
    ".steam/steam",
    ".steam/root",
    ".steam/debian-installation",
    ".var/app/com.valvesoftware.Steam/.local/share/Steam",
    "snap/steam/common/.local/share/Steam",
];
/// Its name as a Flatpak app.
pub const FLATPAK: &str = "com.valvesoftware.Steam";
/// None of its files that are read here is nearly as large.
const MOST: u64 = 8 << 20;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Game {
    pub name: String,
    /// The file of its picture, or the name that it has among the desktop's pictures.
    pub icon: String,
}

/// The number in what is left of a unit's name, such as steam-app1091500.
pub fn number(id: &str) -> Option<&str> {
    let id = id.strip_prefix("steam-app").or_else(|| id.strip_prefix("steam_app_")).or_else(|| id.strip_prefix("steam_icon_"))?;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then_some(id)
}

fn slurp(path: &Path) -> Option<Vec<u8>> {
    let mut text = vec![];
    path.metadata().ok().filter(std::fs::Metadata::is_file)?;
    File::open(path).ok()?.take(MOST).read_to_end(&mut text).ok()?;
    Some(text)
}

/// The words in quotation marks, in their order. That is all there is in these files besides { and }.
fn quoted(text: &str) -> Vec<String> {
    let (mut words, mut rest) = (vec![], text.chars());
    while rest.by_ref().any(|c| c == '"') {
        let mut word = String::new();
        while let Some(c) = rest.next().filter(|c| *c != '"') {
            word.push(if c == '\\' { rest.next().unwrap_or(c) } else { c });
        }
        words.push(word);
    }
    words
}

/// The value after this name, where it is first.
fn value(words: &[String], name: &str) -> Option<String> {
    words.iter().position(|w| w.eq_ignore_ascii_case(name)).and_then(|n| words.get(n + 1)).cloned()
}

pub(crate) fn homes(pc: &Pc) -> Vec<PathBuf> {
    let mut seen = BTreeSet::new();
    let there = PLACES.iter().map(|p| pc.home.join(p)).filter(|p| p.join("steamapps").is_dir() || p.join("userdata").is_dir());
    there.filter(|p| seen.insert(p.canonicalize().unwrap_or_else(|_| p.clone()))).collect()
}

/// The folders that games are in: Steam's own one, and those on other disks. One with two names is in it once: Debian's package has a link to its
/// folder, and Steam lists the other name.
pub(crate) fn libraries(pc: &Pc, home: &Path) -> Vec<PathBuf> {
    let mut all = vec![home.to_path_buf()];
    let mut seen = BTreeSet::from([files::real_path(home)]);
    // the Flatpak has a home folder of its own, but calls it by the name of the real one
    let own_home = pc.home.join(".var/app").join(FLATPAK);
    let meant = |path: PathBuf| match path.strip_prefix(&pc.home).map(|below| own_home.join(below)) {
        Ok(inside) if home.starts_with(&own_home) && inside.is_dir() => inside,
        _ => path,
    };
    for list in ["steamapps/libraryfolders.vdf", "config/libraryfolders.vdf"] {
        let words = quoted(&String::from_utf8_lossy(&slurp(&home.join(list)).unwrap_or_default()));
        let paths = words.windows(2).filter(|w| w[0].eq_ignore_ascii_case("path") && w[1].starts_with('/')).map(|w| meant(pc.path(&w[1])));
        for path in paths {
            if seen.insert(files::real_path(&path)) {
                all.push(path);
            }
        }
    }
    all
}

/// The small picture that Steam keeps for its own list.
fn picture(home: &Path, number: &str) -> Option<PathBuf> {
    let cache = home.join("appcache/librarycache");
    let old = cache.join(format!("{number}_icon.jpg"));
    let is_sum = |p: &PathBuf| p.file_stem().is_some_and(|n| n.len() == 40 && n.as_encoded_bytes().iter().all(u8::is_ascii_hexdigit));
    let new = || in_folder(&cache.join(number)).into_iter().find(|p| p.extension() == Some(OsStr::new("jpg")) && is_sum(p));
    Some(old).filter(|p| p.is_file()).or_else(new)
}

/// None: no Steam on this PC knows it.
pub fn game(pc: &Pc, number: &str) -> Option<Game> {
    for home in homes(pc) {
        for library in libraries(pc, &home) {
            let Some(text) = slurp(&library.join(format!("steamapps/appmanifest_{number}.acf"))) else { continue };
            let name = value(&quoted(&String::from_utf8_lossy(&text)), "name").filter(|n| !n.trim().is_empty());
            if let Some(name) = name {
                let icon = picture(&home, number).map_or_else(|| format!("steam_icon_{number}"), |p| p.to_string_lossy().into_owned());
                return Some(Game { name, icon });
            }
        }
        let wanted = number.parse::<u32>().ok();
        for account in in_folder(&home.join("userdata")) {
            let all = slurp(&account.join("config/shortcuts.vdf")).and_then(|file| shortcuts::read(&file)).unwrap_or_default();
            if let Some(one) = all.into_iter().find(|one| Some(one.number) == wanted) {
                return Some(Game { name: one.name, icon: one.icon });
            }
        }
    }
    None
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Steam in its usual place, with a second library.
    pub fn with_games(pc: &Pc) {
        let home = |file: &str| pc.home.join(".local/share/Steam").join(file);
        let put = |path: PathBuf, text: &[u8]| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let list = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"/home/ann/.local/share/Steam\"\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"/mnt/big disk\"\n\t}\n}\n";
        put(home("steamapps/libraryfolders.vdf"), list.as_bytes());
        put(home("steamapps/appmanifest_440.acf"), b"\"AppState\"\n{\n\t\"appid\"\t\t\"440\"\n\t\"name\"\t\t\"Hats \\\"and\\\" More\"\n}\n");
        put(pc.path("/mnt/big disk/steamapps/appmanifest_1091500.acf"), b"\"AppState\"\n{\n\t\"name\"\t\t\"Neon Town\"\n\t\"StateFlags\" \"4\"\n}\n");
        put(home("appcache/librarycache/440/header.jpg"), b"wide");
        put(home("appcache/librarycache/440/0123456789abcdef0123456789abcdef01234567.jpg"), b"small");
        let mut own = b"\x00shortcuts\x00\x000\x00\x02appid\x00".to_vec();
        own.extend(3_000_000_001u32.to_le_bytes());
        own.extend(b"\x01AppName\x00My Emulator\x00\x01Exe\x00\"/opt/emu\"\x00\x01icon\x00/opt/emu.png\x00\x02IsHidden\x00\x00\x00\x00\x00\x00tags\x00\x08\x08");
        own.extend(b"\x001\x00\x02appid\x00\x05\x00\x00\x00\x01AppName\x00Other\x00\x08\x08\x08");
        put(home("userdata/123/config/shortcuts.vdf"), &own);
    }

    #[test]
    fn the_name_of_a_game() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        assert_eq!(game(&pc, "440"), None); // no Steam here
        with_games(&pc);
        let hats = game(&pc, "440").unwrap();
        assert_eq!(hats.name, "Hats \"and\" More");
        assert!(hats.icon.ends_with("/440/0123456789abcdef0123456789abcdef01234567.jpg"), "{}", hats.icon);
        assert_eq!(game(&pc, "1091500"), Some(Game { name: "Neon Town".into(), icon: "steam_icon_1091500".into() }));
        assert_eq!(game(&pc, "3000000001"), Some(Game { name: "My Emulator".into(), icon: "/opt/emu.png".into() }));
        assert_eq!(game(&pc, "5").unwrap().name, "Other");
        assert_eq!(game(&pc, "7"), None);
    }

    #[test]
    fn damaged_files() {
        for file in [b"\x00shortcuts\x00\x01AppName".as_slice(), b"\x02appid\x00\x01", b"\x07what\x00"] {
            assert_eq!(shortcuts::read(file), None);
        }
        assert_eq!(quoted("\"a\" \"b"), ["a", "b"]);
        assert_eq!((number("steam-app12"), number("steam-app"), number("steam-app1x"), number("steam")), (Some("12"), None, None, None));
    }
}
