// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The colours that a GTK theme has names for. A theme writes them down as numbers, as the names of others or as a mix of two, in one file or in
//! several, and many themes have their files packed into one.

use std::cell::Cell;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::desk::{Colour, colour};
use crate::files::content;

/// The biggest themes need less than a quarter of these. Without them, a small theme that names itself over and over could fill the memory.
const PACK: u64 = 32 << 20;
const FILE: u64 = 4 << 20;
const ALL: u64 = 16 << 20;
const FILES: usize = 40;
const DEEP: usize = 8;
/// So many letters may stand for one colour.
const LONGEST: usize = 1000;

/// Red, green and blue, and how solid it is. Each from 0 to 1.
type Paint = [f64; 4];

/// What GTK and libadwaita bring along. No file of the PC has these, only the libraries themselves.
const LIGHT: &str = "@define-color theme_bg_color #f6f5f4; @define-color theme_fg_color #2e3436; @define-color theme_base_color #ffffff;
    @define-color theme_text_color black; @define-color theme_selected_bg_color #3584e4;";
const DARK: &str = "@define-color theme_bg_color #353535; @define-color theme_fg_color #eeeeec; @define-color theme_base_color #2d2d2d;
    @define-color theme_text_color white; @define-color theme_selected_bg_color #15539e;";
const HARD: &str = "@define-color theme_bg_color #fdfdfc; @define-color theme_fg_color #272c2e; @define-color theme_base_color #ffffff;
    @define-color theme_text_color black; @define-color theme_selected_bg_color #1b6acb;";
const HARD_DARK: &str = "@define-color theme_bg_color #303030; @define-color theme_fg_color #f3f3f1; @define-color theme_base_color #2d2d2d;
    @define-color theme_text_color white; @define-color theme_selected_bg_color #0f3b71;";
const NEW_LIGHT: &str = "@define-color theme_bg_color #fafafb; @define-color theme_fg_color rgb(0 0 6 / 80%); @define-color theme_base_color #ffffff;
    @define-color theme_text_color rgb(0 0 6 / 80%);";
const NEW_DARK: &str = "@define-color theme_bg_color #222226; @define-color theme_fg_color white; @define-color theme_base_color #1d1d20;
    @define-color theme_text_color white;";

/// The style sheet of a theme, as far as it is about colours.
pub(crate) struct Sheet {
    dark: bool,
    names: HashMap<String, String>,
    /// Where the files are that are packed into one.
    pack: Option<Vec<u8>>,
    files: usize,
    /// How much of their text there was so far.
    size: u64,
}

#[derive(Clone)]
enum Place {
    File(PathBuf),
    /// The name that it has in the pack.
    Packed(String),
}

impl Sheet {
    /// dark: which half to read where a file has one for light and one for dark.
    pub fn new(dark: bool) -> Sheet {
        Sheet { dark, names: HashMap::new(), pack: None, files: 0, size: 0 }
    }

    /// A theme that is no file. new: GNOME's own, which its apps have since libadwaita. "Adwaita" is also the name of GTK's older one.
    pub fn built_in(name: &str, dark: bool, new: bool) -> Option<Sheet> {
        let (name, dark) = match name.strip_suffix("-dark").or_else(|| name.strip_suffix("Inverse")) {
            Some(name) => (name, true),
            None => (name, dark),
        };
        let mut sheet = Sheet::new(dark);
        sheet.take(
            match (name, dark) {
                ("Adwaita", false) if new => NEW_LIGHT,
                ("Adwaita", true) if new => NEW_DARK,
                ("Adwaita", false) => LIGHT,
                ("Adwaita", true) => DARK,
                ("HighContrast", false) => HARD,
                ("HighContrast", true) => HARD_DARK,
                _ => return None,
            },
            &Place::Packed(String::new()),
            0,
        );
        Some(sheet)
    }

    /// Reads a file and all that it asks for. What it says counts more than what was read before.
    pub fn read(&mut self, file: &Path) {
        self.pack = None;
        self.open(&Place::File(file.into()), 0);
    }

    fn open(&mut self, place: &Place, deep: usize) {
        self.files += 1;
        if deep > DEEP || self.files > FILES {
            return;
        }
        let most = FILE.min(ALL - self.size);
        let found = match place {
            Place::File(path) => content(path, most),
            Place::Packed(name) => self.pack.as_deref().and_then(|pack| unpacked(pack, name, most)),
        };
        if let Some(found) = found {
            self.size += found.len() as u64;
            self.take(&without_notes(&String::from_utf8_lossy(&found)), place, deep);
        }
    }

    /// `@import url("other.css")`
    fn import(&mut self, said: &str, from: &Place, deep: usize) {
        let said = said.trim();
        let said = said.strip_prefix("url(").map_or(said, |inner| inner.split(')').next().unwrap_or_default());
        let said = said.trim().trim_matches(['"', '\'']);
        if let Some(name) = said.strip_prefix("resource://") {
            if let Some(own) = name.strip_prefix("/org/gtk/libgtk/theme/") {
                let (theme, file) = own.split_once('/').unwrap_or((own, ""));
                let dark = file.contains("dark") || file.contains("inverse");
                if let Some(sheet) = Sheet::built_in(theme, dark, false) {
                    self.names.extend(sheet.names);
                }
                return;
            }
            if self.pack.is_none()
                && let Place::File(file) = from
            {
                self.pack = content(&file.with_file_name("gtk.gresource"), PACK);
            }
            return self.open(&Place::Packed(name.into()), deep + 1);
        }
        let place = match from {
            Place::File(file) => Place::File(match said.strip_prefix("file://") {
                Some(whole) => whole.into(),
                None => file.with_file_name("").join(said),
            }),
            Place::Packed(name) => Place::Packed(format!("{}/{said}", name.rsplit_once('/').map_or("", |(folder, _)| folder))),
        };
        self.open(&place, deep + 1);
    }

    fn take(&mut self, text: &str, place: &Place, deep: usize) {
        let mut rest = text;
        loop {
            rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ';' || c == '}');
            let Some(end) = rest.find([';', '{']) else { return };
            let (said, after) = (rest[..end].trim(), &rest[end + 1..]);
            if rest.as_bytes()[end] == b';' {
                if let Some(what) = said.strip_prefix("@import") {
                    self.import(what, place, deep);
                } else if let Some((name, value)) = said.strip_prefix("@define-color").and_then(|s| s.trim().split_once(char::is_whitespace)) {
                    self.name(name, value);
                }
                rest = after;
                continue;
            }
            let (inside, next) = after.split_at(end_of_block(after));
            if let Some(when) = said.strip_prefix("@media") {
                if deep < DEEP && self.holds(when) {
                    self.take(inside, place, deep + 1);
                }
            } else if said.split(',').any(|part| part.trim() == ":root") {
                for (name, value) in inside.split(';').filter_map(|line| line.trim().strip_prefix("--")?.split_once(':')) {
                    self.name(&format!("--{}", name.trim()), value);
                }
            }
            rest = next;
        }
    }

    fn name(&mut self, name: &str, value: &str) {
        let value = value.trim();
        if name.len().max(value.len()) <= LONGEST {
            self.names.insert(name.into(), value.into());
        }
    }

    /// Only light or dark is known here. A file that asks for something else gets a no.
    fn holds(&self, when: &str) -> bool {
        let when: String = when.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
        when == if self.dark { "(prefers-color-scheme:dark)" } else { "(prefers-color-scheme:light)" }
    }

    /// The first of these names that stands for a colour. It lies on the ground, which shows through where it isn't solid.
    pub fn colour(&self, names: &[&str], ground: Option<Colour>) -> Option<Colour> {
        let [red, green, blue, solid] = names.iter().find_map(|name| self.paint(self.names.get(*name)?, &Cell::new(500), 0))?;
        let ground = ground.map_or([red, green, blue], |ground| ground.map(|part| f64::from(part) / 255.0));
        let whole = [red, green, blue].into_iter().zip(ground).map(|(over, under)| ((over * solid + under * (1.0 - solid)) * 255.0).round() as u8);
        whole.collect::<Vec<_>>().try_into().ok()
    }

    /// left: how many more steps this may take, because a file can ask for a mix of mixes of mixes.
    fn paint(&self, value: &str, left: &Cell<u32>, deep: usize) -> Option<Paint> {
        left.set(left.get().checked_sub(1)?);
        if deep > 20 {
            return None;
        }
        let value = value.trim();
        if let Some(name) = value.strip_prefix('@') {
            return self.paint(self.names.get(name)?, left, deep + 1);
        }
        if let Some(digits) = value.strip_prefix('#') {
            // the last part of "#rrggbbaa" and "#rgba" is how solid it is
            let (all, solid) = match digits.len() {
                4 | 8 if digits.is_ascii() => digits.split_at(digits.len() / 4 * 3),
                _ => (digits, "ff"),
            };
            let [red, green, blue] = colour(&format!("#{all}"))?.map(|part| f64::from(part) / 255.0);
            let solid = u8::from_str_radix(&if solid.len() == 1 { solid.repeat(2) } else { solid.into() }, 16).ok()?;
            return Some([red, green, blue, f64::from(solid) / 255.0]);
        }
        let Some((what, inside)) = value.split_once('(') else { return named(&value.to_lowercase()) };
        let inside = inside.trim_end().strip_suffix(')')?;
        let parts = parts(inside);
        let of = |n: usize| self.paint(parts.get(n)?, left, deep + 1);
        let number = |n: usize| parts.get(n)?.trim().parse::<f64>().ok().filter(|n| n.is_finite());
        match what.trim().to_lowercase().as_str() {
            "rgb" | "rgba" => numbers(inside),
            "var" => match self.names.get(parts.first()?.trim()) {
                Some(value) => self.paint(value, left, deep + 1),
                None => of(1),
            },
            "mix" => {
                let (one, two, share) = (of(0)?, of(1)?, number(2)?);
                Some(std::array::from_fn(|n| (one[n] + (two[n] - one[n]) * share).clamp(0.0, 1.0)))
            }
            "alpha" => of(0).zip(number(1)).map(|([red, green, blue, solid], times)| [red, green, blue, (solid * times).clamp(0.0, 1.0)]),
            "shade" => Some(shaded(of(0)?, number(1)?)),
            "lighter" => Some(shaded(of(0)?, 1.3)),
            "darker" => Some(shaded(of(0)?, 0.7)),
            _ => None,
        }
    }
}

fn without_notes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("/*") {
        out.push_str(before);
        out.push(' ');
        rest = after.split_once("*/").map_or("", |(_, after)| after);
    }
    out + rest
}

/// Where the bracket closes that was opened before this text.
fn end_of_block(text: &str) -> usize {
    let mut open = 1;
    for (at, byte) in text.bytes().enumerate() {
        match byte {
            b'{' => open += 1,
            b'}' => open -= 1,
            _ => {}
        }
        if open == 0 {
            return at;
        }
    }
    text.len()
}

/// "mix(red, blue, 0.5), 2" has two.
fn parts(text: &str) -> Vec<&str> {
    let (mut found, mut start, mut open) = (vec![], 0, 0);
    for (at, byte) in text.bytes().enumerate() {
        match byte {
            b'(' => open += 1,
            b')' => open -= 1,
            b',' if open == 0 => {
                found.push(&text[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    found.push(&text[start..]);
    found
}

/// "0, 0, 0, 0.87", or the newer way "0 0 6 / 80%".
fn numbers(text: &str) -> Option<Paint> {
    let mut found = vec![];
    for word in text.split(|c: char| c == ',' || c == '/' || c.is_whitespace()).filter(|word| !word.is_empty()) {
        let whole = if found.len() < 3 { 255.0 } else { 1.0 };
        let part = match word.strip_suffix('%') {
            Some(share) => share.parse::<f64>().ok()? / 100.0,
            None => word.parse::<f64>().ok()? / whole,
        };
        found.push(Some(part).filter(|part| part.is_finite())?.clamp(0.0, 1.0));
    }
    if found.len() == 3 {
        found.push(1.0);
    }
    found.try_into().ok()
}

/// The names that themes use. There are more of them, but nobody makes a window "papayawhip".
fn named(name: &str) -> Option<Paint> {
    let [red, green, blue] = colour(match name {
        "transparent" => return Some([0.0; 4]),
        "white" => "#ffffff",
        "black" => "#000000",
        "gray" | "grey" => "#808080",
        "silver" => "#c0c0c0",
        "lightgray" | "lightgrey" => "#d3d3d3",
        "darkgray" | "darkgrey" => "#a9a9a9",
        "dimgray" | "dimgrey" => "#696969",
        "whitesmoke" => "#f5f5f5",
        "red" => "#ff0000",
        "green" => "#008000",
        "blue" => "#0000ff",
        "yellow" => "#ffff00",
        "orange" => "#ffa500",
        "purple" => "#800080",
        "navy" => "#000080",
        "teal" => "#008080",
        "maroon" => "#800000",
        "olive" => "#808000",
        "steelblue" => "#4682b4",
        _ => return None,
    })?;
    Some([red, green, blue].map(|part| f64::from(part) / 255.0)).map(|[red, green, blue]| [red, green, blue, 1.0])
}

/// GTK's way: so many times as light, and as strong.
fn shaded([red, green, blue, solid]: Paint, times: f64) -> Paint {
    let (most, least) = (red.max(green).max(blue), red.min(green).min(blue));
    let (sum, gap) = (most + least, most - least);
    let mut hue = 0.0;
    let mut strong = 0.0;
    if gap > 0.0 {
        strong = if sum <= 1.0 { gap / sum } else { gap / (2.0 - sum) };
        hue = match () {
            _ if red == most => (green - blue) / gap,
            _ if green == most => 2.0 + (blue - red) / gap,
            _ => 4.0 + (red - green) / gap,
        };
    }
    let (light, strong) = ((sum / 2.0 * times).clamp(0.0, 1.0), (strong * times).clamp(0.0, 1.0));
    let high = if light <= 0.5 { light * (1.0 + strong) } else { light + strong - light * strong };
    let low = 2.0 * light - high;
    let part = |at: f64| match (hue + at).rem_euclid(6.0) {
        n if n < 1.0 => low + (high - low) * n,
        n if n < 3.0 => high,
        n if n < 4.0 => low + (high - low) * (4.0 - n),
        _ => low,
    };
    [part(2.0), part(0.0), part(-2.0), solid]
}

/// A file out of a pack, which is one of GLib's "gresource" files: a table of names, each with the name of the folder above it.
fn unpacked(pack: &[u8], wanted: &str, most: u64) -> Option<Vec<u8>> {
    const ITEM: usize = 24;
    let number = |at: usize| Some(u32::from_le_bytes(pack.get(at..at.checked_add(4)?)?.try_into().ok()?) as usize);
    if !pack.starts_with(b"GVariant") || number(8)? != 0 {
        return None;
    }
    let (table, end) = (number(16)?, number(20)?.min(pack.len()));
    let first = table + 8 + 4 * ((number(table)? & 0x07ff_ffff) + number(table + 4)?);
    let items = end.checked_sub(first)? / ITEM;
    let is_it = |mut item: usize| {
        // from the end of the name to its start
        let mut left = wanted.as_bytes();
        for _ in 0..64 {
            let at = first + ITEM * item;
            let (Some(above), Some(start), Some(length)) = (number(at + 4), number(at + 8), number(at + 12).map(|n| n & 0xffff)) else {
                return false;
            };
            let Some(rest) = pack.get(start..start + length).and_then(|part| left.strip_suffix(part)) else { return false };
            left = rest;
            if above >= items {
                return left.is_empty();
            }
            item = above;
        }
        false
    };
    let at = first + ITEM * (0..items).find(|item| pack.get(first + ITEM * item + 14) == Some(&b'v') && is_it(*item))?;
    let (start, end) = (number(at + 16)?, number(at + 20)?);
    let (size, squeezed) = (number(start)?, number(start + 4)? & 1 == 1);
    let inside = pack.get(start + 8..end)?;
    if !squeezed {
        return inside.get(..size).filter(|text| text.len() as u64 <= most).map(<[u8]>::to_vec);
    }
    let mut out = vec![];
    flate2::read::ZlibDecoder::new(inside).take(most).read_to_end(&mut out).ok()?;
    Some(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Write;

    use super::*;

    /// A pack with these files, in the way of GLib. The name of each is in two parts, as they are when several files share a folder.
    pub fn packed(files: &[(&str, &str)], squeezed: bool) -> Vec<u8> {
        let mut out = b"GVariant".to_vec();
        let number = |out: &mut Vec<u8>, n: usize| out.extend((n as u32).to_le_bytes());
        for n in [0, 0, 24, 24 + 8 + 4 + 4 + 48 * files.len()] {
            number(&mut out, n);
        }
        // a filter of one number, one bucket and where that starts
        for n in [1 | 5 << 27, 1, 0, 0] {
            number(&mut out, n);
        }
        let mut data = out.len() + 48 * files.len();
        let mut rest = vec![];
        for (n, (name, text)) in files.iter().enumerate() {
            let (folder, file) = name.split_at(name.rfind('/').unwrap() + 1);
            for (above, part, kind) in [(u32::MAX as usize, folder, b'L'), (2 * n, file, b'v')] {
                number(&mut out, 7);
                number(&mut out, above);
                number(&mut out, data);
                out.extend((part.len() as u16).to_le_bytes());
                out.extend([kind, 0]);
                rest.extend(part.as_bytes());
                data += part.len();
                let mut content = vec![];
                if kind == b'v' {
                    number(&mut content, text.len());
                    number(&mut content, usize::from(squeezed));
                    if squeezed {
                        let mut writer = flate2::write::ZlibEncoder::new(content, flate2::Compression::default());
                        writer.write_all(text.as_bytes()).unwrap();
                        content = writer.finish().unwrap();
                    } else {
                        content.extend(text.as_bytes());
                        content.push(0);
                    }
                    content.extend(b"\0(uuay)");
                }
                number(&mut out, data);
                number(&mut out, data + content.len());
                data += content.len();
                rest.extend(content);
            }
        }
        out.extend(rest);
        out
    }

    fn read(files: &[(&str, &[u8])], dark: bool) -> Sheet {
        let folder = tempfile::tempdir().unwrap();
        for (name, content) in files {
            let path = folder.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        let mut sheet = Sheet::new(dark);
        sheet.read(&folder.path().join("gtk.css"));
        sheet
    }

    fn hex(sheet: &Sheet, name: &str) -> String {
        sheet.colour(&[name], None).map_or("none".into(), |[r, g, b]| format!("{r:02x}{g:02x}{b:02x}"))
    }

    fn one(value: &str) -> String {
        hex(&read(&[("gtk.css", format!("@define-color other #204060;@define-color it {value};").as_bytes())], false), "it")
    }

    #[test]
    fn ways_to_write_a_colour() {
        for (value, expected) in [
            ("#38e", "3388ee"),
            ("#3584E4", "3584e4"),
            ("#3584e480", "3584e4"),
            ("White", "ffffff"),
            ("rgb(53, 132, 228)", "3584e4"),
            ("RGB(0 0 6 / 80%)", "000006"),
            ("rgba(100%, 0%, 50%, 1)", "ff0080"),
            ("@other", "204060"),
            ("mix(#000000, @other, 0.5)", "102030"),
            ("mix(mix(#000, #fff, 1), #000000, 0)", "ffffff"),
            // as GTK 3 works them out
            ("shade(#808080, 1.5)", "c0c0c0"),
            ("shade(#204060, 0.5)", "18202" /* not so strong either */),
            ("lighter(#808080)", "a6a6a6"),
            ("darker(#808080)", "5a5a5a"),
            ("alpha(@other, 0.5)", "204060"),
            ("var(--none, #123456)", "123456"),
            ("nonsense", "none"),
            ("rgb(1, 2)", "none"),
            ("rgb(nan, 0, 0)", "none"),
            ("#12345é", "none"),
            ("#é234", "none"),
            ("mix(#000, #fff", "none"),
            ("@nobody", "none"),
            ("", "none"),
        ] {
            assert!(one(value).starts_with(expected), "{value}: {}", one(value));
        }
    }

    /// Words that let the ground shine through, as those of Linux Mint do.
    #[test]
    fn what_is_not_solid_lies_on_the_ground() {
        let sheet = read(&[("gtk.css", b"@define-color words rgba(0, 0, 0, 0.87);@define-color none transparent;")], false);
        assert_eq!(sheet.colour(&["words"], Some([248, 248, 249])), Some([32, 32, 32]));
        assert_eq!(sheet.colour(&["none"], Some([1, 2, 3])), Some([1, 2, 3]));
        assert_eq!(sheet.colour(&["missing", "words"], None), Some([0, 0, 0]), "the first that is there");
    }

    #[test]
    fn colours_that_only_name_each_other() {
        let sheet = read(&[("gtk.css", b"@define-color a @b;@define-color b @a;@define-color c mix(@c,@c,0.5);")], false);
        assert_eq!([hex(&sheet, "a"), hex(&sheet, "c")], ["none", "none"]);
        let mut long = String::from("@define-color c0 #ffffff;");
        for n in 1..19 {
            long += &format!("@define-color c{n} mix(@c{},@c{},0.5);", n - 1, n - 1);
        }
        assert_eq!(hex(&read(&[("gtk.css", long.as_bytes())], false), "c18"), "none", "too many steps");
    }

    #[test]
    fn several_files() {
        let files: [(&str, &[u8]); 4] = [
            ("gtk.css", b"/* @define-color a #111111; */ @import url(\"parts/main.css\"); @import 'colors.css';\n@define-color b #222222;\nwindow { color: @a; }"),
            ("parts/main.css", b"@import url(more.css);@define-color a #aaaaaa;@define-color b #bbbbbb;"),
            ("parts/more.css", b"@define-color c #cccccc;@import url('../gtk.css');"),
            ("colors.css", b"@define-color a #333333;"),
        ];
        let sheet = read(&files, false);
        assert_eq!(["a", "b", "c"].map(|name| hex(&sheet, name)), ["333333", "222222", "cccccc"], "the last one counts");
    }

    #[test]
    fn files_in_a_pack() {
        let main = "@import url(\"more.css\");@define-color a #aaaaaa;";
        let files =
            [("/com/theme/3.0/other.css", "nothing"), ("/com/theme/3.0/main.css", main), ("/com/theme/3.0/more.css", "@define-color b #bbbbbb;")];
        for squeezed in [false, true] {
            let pack = packed(&files, squeezed);
            let start = b"@import url(\"resource:///com/theme/3.0/main.css\");";
            let sheet = read(&[("gtk.css", start), ("gtk.gresource", &pack)], false);
            assert_eq!([hex(&sheet, "a"), hex(&sheet, "b")], ["aaaaaa", "bbbbbb"]);
            assert_eq!(unpacked(&pack, "/com/theme/3.0/main", FILE), None);
            assert_eq!(unpacked(&pack, "main.css", FILE), None);
            // a file that was cut off, or one that somebody has made on purpose
            for end in 0..pack.len() {
                let _ = unpacked(&pack[..end], files[1].0, FILE);
            }
            for at in 8..pack.len() {
                let mut other = pack.clone();
                other[at] = 0xff;
                let _ = unpacked(&other, files[1].0, FILE);
            }
        }
        assert_eq!(hex(&read(&[("gtk.css", b"@import url(\"resource:///com/theme/gtk.css\");@define-color a red;")], false), "a"), "ff0000");
    }

    #[test]
    fn what_gtk_brings_along() {
        let sheet = read(&[("gtk.css", b"@import url(\"resource:///org/gtk/libgtk/theme/Adwaita/gtk-contained-dark.css\");")], false);
        assert_eq!(hex(&sheet, "theme_bg_color"), "353535");
        let bg = |name, dark, new| Sheet::built_in(name, dark, new).map(|sheet| hex(&sheet, "theme_bg_color"));
        assert_eq!(bg("Adwaita", false, false).unwrap(), "f6f5f4");
        assert_eq!(bg("Adwaita-dark", false, false).unwrap(), "353535");
        assert_eq!(bg("Adwaita", true, true).unwrap(), "222226");
        assert_eq!(bg("HighContrastInverse", false, false).unwrap(), "303030");
        assert_eq!(bg("Raleigh", false, false), None);
    }

    /// As people write them for the newer apps of GNOME.
    #[test]
    fn light_and_dark_in_one_file() {
        let text = b"@media (prefers-color-scheme: light) { @define-color a #ffffff; }
            @media (prefers-color-scheme:dark) { @define-color a #000000; :root { --b: #010101; } }
            :root { --c: var(--b, #020202); --d: @a } .x { --c: red } @media (prefers-contrast: more) { @define-color a #ff0000; }";
        let all = |dark| ["a", "--b", "--c", "--d"].map(|name| hex(&read(&[("gtk.css", text)], dark), name));
        assert_eq!(all(false), ["ffffff", "none", "020202", "ffffff"]);
        assert_eq!(all(true), ["000000", "010101", "010101", "000000"]);
    }

    /// Themes come out of archives, which can hold anything. The app reads them before it has a window.
    #[test]
    fn a_pipe_in_place_of_a_file() {
        let folder = tempfile::tempdir().unwrap();
        for name in ["part.css", "gtk.gresource"] {
            nix::unistd::mkfifo(&folder.path().join(name), nix::sys::stat::Mode::S_IRWXU).unwrap();
        }
        let main = folder.path().join("gtk.css");
        std::fs::write(&main, "@import url(\"part.css\");@import url(\"resource:///com/theme/a.css\");@define-color a red;").unwrap();
        let mut sheet = Sheet::new(false);
        sheet.read(&main);
        assert_eq!(hex(&sheet, "a"), "ff0000");
        sheet.read(&folder.path().join("part.css"));
        std::os::unix::fs::symlink("/dev/zero", folder.path().join("endless.css")).unwrap();
        sheet.read(&folder.path().join("endless.css"));
        assert_eq!((hex(&sheet, "a"), sheet.size), ("ff0000".into(), std::fs::metadata(&main).unwrap().len()));
    }

    #[test]
    fn a_small_theme_that_gets_large() {
        let blanks = " ".repeat(3 << 20);
        let again = format!("@import url(\"b.css\");{blanks}@define-color a red;");
        let pack = packed(&[("/t/b.css", &again)], true);
        assert!(pack.len() < 20_000);
        let sheet = read(&[("gtk.css", b"@import url(\"resource:///t/b.css\");"), ("gtk.gresource", &pack)], false);
        assert!(sheet.size <= ALL, "{}", sheet.size);
        assert_eq!(hex(&sheet, "a"), "ff0000");
        // one colour with a lot of nothing in it
        assert_eq!(one(&format!("mix(red,{}red, 0.5)", " ".repeat(LONGEST))), "none");
        assert_eq!(one(&format!("mix(red,{}red, 0.5)", " ".repeat(LONGEST / 2))), "ff0000");
    }

    #[test]
    fn files_that_are_no_style_sheet() {
        for text in
            ["", ";;;", "{", "}", "@import", "@import url(", "@define-color", "@define-color a", "@media {", "/*", ":root {", ":root { -- }", "é{é;"]
        {
            read(&[("gtk.css", text.as_bytes())], true);
        }
        let mut deep = "@media (prefers-color-scheme:dark) {".repeat(100_000);
        deep += "@define-color a red;";
        assert_eq!(hex(&read(&[("gtk.css", deep.as_bytes())], true), "a"), "none");
    }
}
