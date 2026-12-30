// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What pictures tell about the person who took them, and copies without it. The picture itself is never packed again, so it loses nothing.

use std::cell::Cell;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::keep::{self, stays};
use crate::pc::Pc;
use crate::{loose, text, tr};

/// Larger ones aren't photos.
const LARGEST: u64 = 400 << 20;
/// In a JPEG and a HEIC the hidden data stands near the start, so this is enough to say what is in it. What comes behind is only looked for.
const START: u64 = 4 << 20;
/// More parts than any picture has.
const PARTS: u64 = 100_000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Form {
    Jpeg,
    Png,
    Webp,
    /// HEIC and AVIF: boxes in boxes.
    Heif,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Told {
    /// Where it was taken, north and east.
    pub place: Option<(f64, f64)>,
    pub camera: String,
    pub taken: String,
    /// The serial number of the camera or lens, or the name of its owner.
    pub owner: bool,
    /// Anything else, such as texts, the program it was edited with, or a small older version of the picture.
    pub other: bool,
}

impl Told {
    pub fn nothing(&self) -> bool {
        *self == Told::default()
    }
}

pub fn form(data: &[u8]) -> Option<Form> {
    match data {
        [0xFF, 0xD8, 0xFF, ..] => Some(Form::Jpeg),
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => Some(Form::Png),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some(Form::Webp),
        [_, _, _, _, b'f', b't', b'y', b'p', brand @ ..] => {
            let brand = brand.get(..4)?;
            [b"heic", b"heix", b"mif1", b"msf1", b"avif", b"avis"].iter().any(|one| *one == brand).then_some(Form::Heif)
        }
        _ => None,
    }
}

/// By its name. Whether it is one shows when it is read.
pub fn is_picture(path: &Path) -> bool {
    let end = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    ["jpg", "jpeg", "png", "webp", "heic", "heif", "avif"].contains(&end.as_str())
}

// ---------- numbers in bytes ------------------------------------------------------

fn big(data: &[u8], at: usize, long: usize) -> Option<u64> {
    Some(data.get(at..at.checked_add(long)?)?.iter().fold(0, |all, b| all << 8 | u64::from(*b)))
}

fn little(data: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(data.get(at..at.checked_add(4)?)?.try_into().ok()?) as usize)
}

// ---------- EXIF ------------------------------------------------------------------

/// The kind of a text in newer files.
const UTF_8: usize = 129;

/// The table of a TIFF file, which is what EXIF is inside.
struct Tiff<'a> {
    data: &'a [u8],
    little: bool,
    /// It has entries of a kind that isn't known here.
    odd: Cell<bool>,
}

impl<'a> Tiff<'a> {
    fn new(data: &'a [u8]) -> Option<Tiff<'a>> {
        match data.get(..4)? {
            [b'I', b'I', 42, 0] => Some(Tiff { data, little: true, odd: Cell::new(false) }),
            [b'M', b'M', 0, 42] => Some(Tiff { data, little: false, odd: Cell::new(false) }),
            _ => None,
        }
    }
    fn number(&self, at: usize, long: usize) -> Option<usize> {
        let bytes = self.data.get(at..at.checked_add(long)?)?;
        let add = |all: usize, b: &u8| all << 8 | usize::from(*b);
        Some(if self.little { bytes.iter().rev().fold(0, add) } else { bytes.iter().fold(0, add) })
    }
    /// The entries of a table: tag, kind, count, and where the value begins.
    fn table(&self, at: usize) -> Vec<(usize, usize, usize, usize)> {
        let one = |n: usize| {
            let row = at.checked_add(2 + n * 12)?;
            let (tag, kind, count) = (self.number(row, 2)?, self.number(row + 2, 2)?, self.number(row + 4, 4)?);
            let each = match kind {
                1 | 2 | 6 | 7 | UTF_8 => 1,
                3 | 8 => 2,
                4 | 9 | 11 | 13 => 4,
                5 | 10 | 12 => 8,
                _ => {
                    self.odd.set(true);
                    return None;
                }
            };
            let start = if count.checked_mul(each)? <= 4 { row + 8 } else { self.number(row + 8, 4)? };
            Some((tag, kind, count, start))
        };
        (0..self.number(at, 2).unwrap_or(0).min(1000)).filter_map(one).collect()
    }
    fn words(&self, (_, kind, count, at): (usize, usize, usize, usize)) -> String {
        let bytes = if [2, UTF_8].contains(&kind) { at.checked_add(count).and_then(|end| self.data.get(at..end)) } else { None };
        let bytes = bytes.unwrap_or_default().split(|b| *b == 0).next().unwrap_or_default();
        text::printable(String::from_utf8_lossy(bytes).trim(), 80)
    }
    /// Degrees, minutes and seconds, each as a fraction.
    fn degrees(&self, at: usize) -> Option<f64> {
        let part = |n: usize| {
            let (above, below) = (self.number(at.checked_add(n * 8)?, 4)?, self.number(at.checked_add(n * 8 + 4)?, 4)?);
            Some(if below == 0 { 0.0 } else { above as f64 / below as f64 })
        };
        Some(part(0)? + part(1)? / 60.0 + part(2)? / 3600.0)
    }
}

/// Adds what an EXIF block tells. Says how the picture has to be turned.
fn exif(data: &[u8], told: &mut Told) -> usize {
    let data = data.strip_prefix(b"Exif\0\0").unwrap_or(data);
    let Some(tiff) = Tiff::new(data) else {
        told.other |= !data.is_empty(); // it is damaged, but others can still find something in it
        return 1;
    };
    let main = tiff.table(tiff.number(4, 4).unwrap_or(usize::MAX));
    let (mut turn, mut make, mut model) = (1, String::new(), String::new());
    for row in &main {
        match row.0 {
            0x010F => make = tiff.words(*row),
            0x0110 => model = tiff.words(*row),
            0x0112 => turn = tiff.number(row.3, 2).filter(|n| (1..=8).contains(n)).unwrap_or(1),
            0x0132 => told.taken = tiff.words(*row),
            0x013B => told.owner |= !tiff.words(*row).is_empty(),
            0x8769 => {
                for row in tiff.table(tiff.number(row.3, 4).unwrap_or(usize::MAX)) {
                    match row.0 {
                        0x9003 if !tiff.words(row).is_empty() => told.taken = tiff.words(row),
                        0xA430 | 0xA431 | 0xA435 => told.owner |= !tiff.words(row).is_empty(),
                        0x9000 | 0xA000 | 0xA001 | 0xA002 | 0xA003 => {} // about the file, not about anybody
                        _ => told.other = true,
                    }
                }
            }
            0x8825 => {
                let gps = tiff.table(tiff.number(row.3, 4).unwrap_or(usize::MAX));
                let get = |tag: usize| gps.iter().find(|row| row.0 == tag);
                let side = |tag: usize, minus: &str| get(tag).map_or(1.0, |row| if tiff.words(*row) == minus { -1.0 } else { 1.0 });
                if let (Some(north), Some(east)) = (get(2).and_then(|r| tiff.degrees(r.3)), get(4).and_then(|r| tiff.degrees(r.3)))
                    && (north, east) != (0.0, 0.0)
                {
                    told.place = Some((north * side(1, "S"), east * side(3, "W")));
                } else {
                    told.other |= gps.iter().any(|row| row.0 != 0); // such as the day and the direction. 0: the version
                }
            }
            // about the file, not about anybody: its size, its colors and how they are packed
            0x0100..=0x0103 | 0x0106 | 0x0115 | 0x011A..=0x011C | 0x0128 | 0x013E | 0x013F | 0x0211..=0x0214 => {}
            _ => told.other = true,
        }
    }
    // cameras often repeat the maker in front of the model
    let same = model.to_lowercase().starts_with(&make.to_lowercase());
    let camera = if same { model } else { format!("{make} {model}").trim().to_string() };
    if !camera.is_empty() {
        told.camera = camera;
    }
    let second = tiff.number(4, 4).and_then(|at| tiff.number(at.checked_add(2 + tiff.number(at, 2)? * 12)?, 4));
    told.other |= tiff.odd.get();
    told.other |= second.is_some_and(|at| at > 0); // a small version of the picture, maybe from before it was cut
    turn
}

/// An EXIF block that only says how the picture has to be turned.
fn only_turn(turn: usize) -> Vec<u8> {
    let mut all = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
    all.extend([turn as u8, 0, 0, 0, 0, 0, 0, 0]);
    all
}

fn xmp(data: &[u8], told: &mut Told) {
    let has = |word: &[u8]| data.windows(word.len()).any(|w| w == word);
    told.other = true;
    if told.place.is_none() && has(b"GPSLatitude") {
        told.place = Some((0.0, 0.0)); // it says where, but in words of its own
    }
    told.owner |= has(b"SerialNumber") || has(b"dc:creator");
}

// ---------- the forms -------------------------------------------------------------

/// The picture without anything that tells about somebody, and what it told. None: it isn't what it seems to be, or damaged.
/// whole: false if only the start of the file is there. Then only what it told is right.
fn cleaned(data: &[u8], whole: bool) -> Option<(Vec<u8>, Told)> {
    let mut told = Told::default();
    let new = match form(data)? {
        Form::Jpeg => jpeg(data, whole, &mut told),
        Form::Png => png(data, whole, &mut told),
        Form::Webp => webp(data, whole, &mut told),
        Form::Heif => heif(data, whole, &mut told),
    }?;
    Some((new, told))
}

fn jpeg(data: &[u8], whole: bool, told: &mut Told) -> Option<Vec<u8>> {
    let mut new = vec![0xFF, 0xD8];
    let (mut at, mut turn, mut first) = (2, 1, None);
    loop {
        let Some(&mark) = data.get(at + 1) else { return (!whole).then_some(new) };
        if data[at] != 0xFF {
            return None;
        }
        if mark == 0xFF {
            at += 1; // filled up
            continue;
        }
        if mark == 0xD9 {
            new.extend([0xFF, 0xD9]);
            // phones put a short film or a second picture behind the end
            told.other |= data[at + 2..].iter().any(|b| *b != 0);
            break;
        }
        let long = match big(data, at + 2, 2) {
            Some(long) if long >= 2 => long as usize,
            Some(_) => return None,
            None => return (!whole).then_some(new),
        };
        let end = at + 2 + long;
        let Some(body) = data.get(at + 4..end) else { return (!whole).then_some(new) };
        let keep = match mark {
            0xE0 => body.starts_with(b"JFIF\0"),
            0xE2 => body.starts_with(b"ICC_PROFILE\0"),
            0xEE => body.starts_with(b"Adobe"), // says what the colors mean
            0xE1..=0xEF | 0xFE => false,
            _ => true,
        };
        if keep && mark == 0xE0 {
            // behind these there can be a small version of the picture, maybe from before it was changed
            let mut head = body.get(..14)?.to_vec();
            told.other |= body.len() > 14;
            head[12..].fill(0);
            new.extend([0xFF, 0xE0, 0, 16]);
            new.extend(head);
            first = Some(new.len());
        } else if keep {
            new.extend(&data[at..end]);
        } else if mark == 0xE1 && body.starts_with(b"Exif\0\0") {
            turn = exif(body, told);
        } else if mark == 0xE1 {
            xmp(body, told);
        } else {
            told.other = true;
        }
        at = end;
        if mark == 0xDA {
            // the picture itself, up to the next mark that isn't a part of it
            let start = at;
            while at < data.len() && !(data[at] == 0xFF && data.get(at + 1).is_some_and(|b| !matches!(b, 0 | 0xD0..=0xD7))) {
                at += 1;
            }
            new.extend(&data[start..at]);
        }
    }
    if turn > 1 {
        let body = [b"Exif\0\0".as_slice(), &only_turn(turn)].concat();
        let block = [&[0xFF, 0xE1][..], &((body.len() + 2) as u16).to_be_bytes(), &body].concat();
        let place = first.unwrap_or(2);
        new.splice(place..place, block);
    }
    Some(new)
}

/// The parts of a PNG that make the picture. All others are left out, also those that nobody knows yet.
const PNG: [&[u8; 4]; 19] = [
    b"IHDR", b"PLTE", b"IDAT", b"IEND", b"tRNS", b"gAMA", b"cHRM", b"sRGB", b"iCCP", b"cICP", b"mDCV", b"cLLI", b"sBIT", b"bKGD", b"pHYs", b"acTL",
    b"fcTL", b"fdAT", b"hIST",
];

fn png(data: &[u8], whole: bool, told: &mut Told) -> Option<Vec<u8>> {
    let mut new = data[..8].to_vec();
    let (mut at, mut turn) = (8, 1);
    loop {
        let (Some(long), Some(name)) = (big(data, at, 4), data.get(at + 4..at + 8)) else { return (!whole).then_some(new) };
        let end = at.checked_add(12)?.checked_add(long as usize)?;
        let Some(part) = data.get(at..end) else { return (!whole).then_some(new) };
        if PNG.iter().any(|known| *known == name) {
            // the note about the turn may also stand behind the picture
            if matches!(name, b"IDAT" | b"IEND") && turn > 1 {
                chunk(&mut new, b"eXIf", &only_turn(std::mem::replace(&mut turn, 1)));
            }
            new.extend(part);
        } else if name == b"eXIf" {
            turn = exif(&part[8..part.len() - 4], told);
        } else if matches!(name, b"tEXt" | b"zTXt" | b"iTXt" | b"tIME") {
            xmp(&part[8..part.len() - 4], told);
        } else {
            told.other = true;
        }
        at = end;
        if name == b"IEND" {
            told.other |= at < data.len();
            return Some(new);
        }
    }
}

fn chunk(new: &mut Vec<u8>, name: &[u8; 4], body: &[u8]) {
    new.extend((body.len() as u32).to_be_bytes());
    let start = new.len();
    new.extend(name);
    new.extend(body);
    let mut crc = u32::MAX;
    for byte in &new[start..] {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 { crc >> 1 ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    new.extend((!crc).to_be_bytes());
}

fn webp(data: &[u8], whole: bool, told: &mut Told) -> Option<Vec<u8>> {
    let mut new = data[..12].to_vec();
    let (mut at, mut turn, mut flags) = (12, 1, None);
    let end = little(data, 4)?.checked_add(8)?;
    while at < end {
        let (Some(name), Some(long)) = (data.get(at..at + 4), little(data, at + 4)) else {
            if whole {
                return None;
            }
            break;
        };
        let next = at.checked_add(8)?.checked_add(long)?.checked_add(long & 1)?;
        // some leave out the byte that fills up the last part
        let Some(part) = data.get(at..next.min(if whole { data.len() } else { next })).filter(|part| part.len() >= 8 + long) else {
            if whole {
                return None;
            }
            break;
        };
        match name {
            b"VP8X" => flags = Some(new.len() + 8),
            b"EXIF" => turn = exif(&part[8..8 + long], told),
            b"XMP " => xmp(&part[8..8 + long], told),
            _ => {}
        }
        if matches!(name, b"VP8 " | b"VP8L" | b"VP8X" | b"ANIM" | b"ANMF" | b"ALPH" | b"ICCP") {
            new.extend(part);
            new.resize(new.len() + (new.len() & 1), 0);
        } else if !matches!(name, b"EXIF" | b"XMP ") {
            told.other = true;
        }
        at = next;
    }
    told.other |= data.len() > end + (end & 1);
    if let Some(at) = flags {
        let byte = new.get_mut(at)?;
        *byte &= !0b1100; // neither EXIF nor XMP
        if turn > 1 {
            *byte |= 0b1000;
            let body = only_turn(turn);
            new.extend(b"EXIF");
            new.extend((body.len() as u32).to_le_bytes());
            new.extend(body);
        }
    }
    let long = (new.len() - 8) as u32;
    new[4..8].copy_from_slice(&long.to_le_bytes());
    Some(new)
}

/// What makes the picture. moov: the pictures of one that moves. Phones put the short film of a photo into a box of its own.
const HEIF: [&[u8; 4]; 5] = [b"ftyp", b"meta", b"mdat", b"moov", b"idat"];
/// Room that nothing uses.
const EMPTY: [&[u8; 4]; 2] = [b"free", b"skip"];

/// The boxes in a part of the file: name, and where their body begins and ends.
fn boxes(data: &[u8], mut at: usize, end: usize) -> Vec<([u8; 4], usize, usize)> {
    let mut all = vec![];
    while at + 8 <= end.min(data.len()) {
        let Some(name) = data.get(at + 4..at + 8).and_then(|n| <[u8; 4]>::try_from(n).ok()) else { break };
        let (head, long) = match big(data, at, 4) {
            Some(1) => (16, big(data, at + 8, 8).unwrap_or(0) as usize),
            Some(0) => (8, end - at),
            Some(long) => (8, long as usize),
            None => break,
        };
        let Some(next) = at.checked_add(long).filter(|_| long >= head) else { break };
        all.push((name, at + head, next.min(end)));
        at = next;
    }
    all
}

/// The parts of the file that hold EXIF and XMP: whether it is EXIF, where it begins and how long it is.
fn hidden(data: &[u8]) -> Option<Vec<(bool, usize, usize)>> {
    let (_, meta, end) = *boxes(data, 0, data.len()).iter().find(|(name, ..)| name == b"meta")?;
    let inside = boxes(data, meta + 4, end);
    let of = |wanted: &[u8; 4]| inside.iter().find(|(name, ..)| name == wanted).copied();
    let (_, at, end) = of(b"iinf")?;
    let start = if data.get(at) == Some(&0) { at + 6 } else { at + 8 };
    let mut wanted = vec![];
    for (name, at, end) in boxes(data, start, end) {
        let version = *data.get(at)?;
        if &name != b"infe" || version < 2 {
            continue;
        }
        let wide = if version == 2 { 2 } else { 4 };
        let (id, kind) = (big(data, at + 4, wide)?, data.get(at + 6 + wide..at + 10 + wide)?);
        let rest = data.get(at + 10 + wide..end)?;
        if kind == b"Exif" || kind == b"mime" && rest.windows(7).any(|w| w == b"rdf+xml") {
            wanted.push((id, kind == b"Exif"));
        }
    }
    if wanted.is_empty() {
        return Some(vec![]);
    }
    let (_, at, _) = of(b"iloc")?;
    let version = *data.get(at)?;
    let sizes = big(data, at + 4, 2)?;
    let (offset, length, base, index) = ((sizes >> 12) as usize, (sizes >> 8 & 15) as usize, (sizes >> 4 & 15) as usize, (sizes & 15) as usize);
    let wide = if version < 2 { 2 } else { 4 };
    let count = big(data, at + 6, wide)?;
    let mut at = at + 6 + wide;
    let (mut found, mut all) = (vec![], 0);
    for _ in 0..count.min(PARTS) {
        let id = big(data, at, wide)?;
        at += wide;
        let mut way = 0;
        if version > 0 {
            way = big(data, at, 2)? & 15;
            at += 2;
        }
        let from = big(data, at + 2, base)?;
        let parts = big(data, at + 2 + base, 2)?;
        at += 4 + base;
        all += parts;
        if all > PARTS {
            return None;
        }
        for _ in 0..parts {
            if version > 0 {
                at += index;
            }
            let (start, long) = (big(data, at, offset)?, big(data, at + offset, length)?);
            at += offset + length;
            if let Some((_, exif)) = wanted.iter().find(|(one, _)| *one == id) {
                if way != 0 {
                    return None; // it stands somewhere else than usual. Better not touched than half done
                }
                found.push((*exif, usize::try_from(from.checked_add(start)?).ok()?, long as usize));
            }
        }
    }
    Some(found)
}

/// Nothing may move in these files, so what is hidden is overwritten with nothing.
fn heif(data: &[u8], whole: bool, told: &mut Told) -> Option<Vec<u8>> {
    let mut new = data.to_vec();
    let mut start = 0;
    for (name, body, end) in boxes(data, 0, data.len()) {
        let is_empty = EMPTY.contains(&&name);
        if !HEIF.contains(&&name) && !(is_empty && data[body..end].iter().all(|b| *b == 0)) {
            told.other = true;
            if whole {
                // what a phone puts behind the picture without a box looks like one that is longer than the file
                new[start..start + 4].copy_from_slice(&u32::try_from(end - start).ok()?.to_be_bytes());
                new[start + 4..start + 8].copy_from_slice(b"free");
                new[start + 8..end].fill(0);
            }
        }
        start = end;
    }
    if whole && start < data.len() {
        return None;
    }
    for (is_exif, at, long) in hidden(data)? {
        let Some(part) = at.checked_add(long).and_then(|end| data.get(at..end)) else {
            if whole {
                return None;
            }
            told.other = true; // further back than was read
            continue;
        };
        if part.iter().all(|b| matches!(b, 0 | b' ')) || part == empty_exif(long) {
            continue;
        }
        if is_exif {
            let skip = big(part, 0, 4).unwrap_or(0) as usize;
            exif(part.get(4 + skip..).unwrap_or_default(), told);
            told.other = true;
            new[at..at + long].copy_from_slice(&empty_exif(long));
        } else {
            xmp(part, told);
            new[at..at + long].fill(b' ');
        }
    }
    Some(new)
}

/// As long as the old one, but with an empty table.
fn empty_exif(long: usize) -> Vec<u8> {
    let mut all = b"\0\0\0\0II*\0\x08\0\0\0\0\0\0\0\0\0".to_vec();
    all.resize(long, 0);
    all
}

// ---------- files -----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub path: PathBuf,
    pub size: u64,
    /// None: it can't be read, or is no picture that can be cleaned here.
    pub told: Option<Told>,
}

fn open(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)
}

/// Is there a box that doesn't belong to the picture further back? Only reads the heads of the boxes.
fn more_behind(file: &fs::File, size: u64) -> bool {
    let mut at = 0;
    while at < size {
        let mut head = [0; 16];
        let Ok(read) = file.read_at(&mut head, at) else { return true };
        let Some((name, long)) = <[u8; 4]>::try_from(&head[4..8]).ok().zip(big(&head, 0, 4)).filter(|_| read >= 8) else { return true };
        let long = match long {
            0 => size - at,
            1 => big(&head, 8, 8).unwrap_or(0),
            long => long,
        };
        if !HEIF.contains(&&name) && !EMPTY.contains(&&name) || long < 8 {
            return true;
        }
        at = at.saturating_add(long);
    }
    at > size
}

/// A PNG or WebP without the parts that hold the picture itself: those are most of the file, and what is hidden can stand behind them.
fn around_the_picture(file: &fs::File, size: u64, form: Form) -> Option<Vec<u8>> {
    let png = form == Form::Png;
    let (mut data, mut at) = (vec![0; if png { 8 } else { 12 }], if png { 8 } else { 12 });
    file.read_exact_at(&mut data, 0).ok()?;
    let end = if png { size } else { (little(&data, 4)? as u64 + 8).min(size) };
    while at < end {
        let mut head = [0; 8];
        file.read_exact_at(&mut head, at).ok()?;
        let (name, long, more) = if png { (&head[4..], big(&head, 0, 4)?, 4) } else { (&head[..4], little(&head, 4)? as u64, 0) };
        let long = long + more;
        if matches!(name, b"IDAT" | b"fdAT" | b"VP8 " | b"VP8L" | b"ANMF" | b"ALPH") {
            // as if nothing were in it
            data.extend(if png { [&[0; 4], name, &[0; 4]].concat() } else { [name, &[0; 4]].concat() });
        } else {
            let start = data.len();
            if long > LARGEST.min(size - at) {
                return None;
            }
            data.resize(start + 8 + long as usize, 0);
            file.read_exact_at(&mut data[start..], at).ok()?;
            data.resize(data.len() + if png { 0 } else { data.len() & 1 }, 0);
        }
        at += 8 + long + if png { 0 } else { long & 1 };
        if name == b"IEND" {
            break;
        }
    }
    if !png {
        let long = data.len() as u32 - 8;
        data[4..8].copy_from_slice(&long.to_le_bytes());
    }
    data.extend((at < size).then_some(1)); // there is something behind the end
    Some(data)
}

pub fn look(path: &Path) -> Picture {
    let read = || {
        let file = open(path).ok()?;
        let about = file.metadata().ok().filter(|about| about.is_file())?;
        let size = about.len();
        let mut data = vec![];
        (&file).take(START).read_to_end(&mut data).ok()?;
        let what = |data: &[u8], whole| cleaned(data, whole).map(|(_, told)| told);
        if size <= START {
            return Some((size, what(&data, true)));
        }
        let form = form(&data);
        let more = match form {
            Some(form @ (Form::Png | Form::Webp)) => return Some((size, around_the_picture(&file, size, form).and_then(|data| what(&data, true)))),
            Some(Form::Heif) => more_behind(&file, size),
            // a picture ends with this mark, and nothing but room may follow
            _ => {
                let mut end = [0; 4096];
                file.read_exact_at(&mut end, size - 4096).ok()?;
                let end = end.iter().rposition(|b| *b != 0).map_or(&end[..0], |last| &end[..=last]);
                !end.is_empty() && !end.ends_with(&[0xFF, 0xD9])
            }
        };
        let told = what(&data, false);
        Some((size, if more { told.map(|told| Told { other: true, ..told }) } else { told }))
    };
    let (size, told) = read().unwrap_or((0, None));
    Picture { path: path.into(), size, told: told.filter(|_| size <= LARGEST) }
}

/// The pictures in a folder and the folders in it.
#[derive(Debug, Default)]
pub struct InFolder {
    pub all: Vec<PathBuf>,
    /// There were more than fit into a list.
    pub more: bool,
    /// So many folders couldn't be read.
    pub closed: usize,
}

pub fn in_folder(folder: &Path, most: usize) -> InFolder {
    let (mut all, mut closed, mut todo) = (vec![], 0, vec![folder.to_path_buf()]);
    while let Some(folder) = todo.pop() {
        closed += usize::from(fs::read_dir(&folder).is_err());
        let mut folders = vec![];
        for path in crate::pc::in_folder(&folder) {
            let Ok(about) = path.symlink_metadata() else { continue };
            let hidden = path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'));
            if about.is_dir() && !hidden {
                folders.push(path);
            } else if about.is_file() && !hidden && is_picture(&path) {
                if all.len() == most {
                    return InFolder { all, more: true, closed };
                }
                all.push(path);
            }
        }
        todo.extend(folders.into_iter().rev());
    }
    InFolder { all, more: false, closed }
}

/// Puts a picture without its hidden data in the place of the old one, which goes into the Trash.
/// Ok(false): there was nothing to take out.
pub fn clean(pc: &Pc, path: &Path) -> Result<bool, String> {
    let never = keep::guard(pc).map_err(|e| e.to_string())?;
    if never.near(path) {
        return Err(stays());
    }
    let why = |e: io::Error| text::reason(&e);
    let mut file = open(path).map_err(why)?;
    let about = file.metadata().map_err(why)?;
    if !about.is_file() || about.len() > LARGEST {
        return Err(tr!("this isn't a photo"));
    }
    if about.nlink() > 1 {
        return Err(tr!("the same file also stands in another place, which would keep the old one"));
    }
    let mut data = vec![];
    file.read_to_end(&mut data).map_err(why)?;
    let Some((new, told)) = cleaned(&data, true) else { return Err(tr!("it is damaged, or in a form that can't be cleaned here")) };
    if told.nothing() {
        return Ok(false);
    }
    // what is taken out must really be gone, and nothing else may have changed
    if !cleaned(&new, true).is_some_and(|(again, left)| left.nothing() && again == new) {
        return Err(tr!("it couldn't be cleaned completely, so it was left as it is"));
    }
    let folder = path.parent().unwrap_or(Path::new("/"));
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let copy = folder.join(format!(".{}.{}.part", name.chars().take(60).collect::<String>(), std::process::id()));
    let write = || {
        let mut out = fs::OpenOptions::new().write(true).create_new(true).mode(about.mode() & 0o777).open(&copy)?;
        out.write_all(&new)?;
        out.set_modified(about.modified()?)?;
        out.sync_all()
    };
    let done = write().and_then(|()| loose::into_trash(pc, path)).and_then(|()| {
        // somebody else could have put a new file there in the meantime
        nix::fcntl::renameat2(nix::fcntl::AT_FDCWD, &copy, nix::fcntl::AT_FDCWD, path, nix::fcntl::RenameFlags::RENAME_NOREPLACE)
            .or_else(|e| if e == nix::errno::Errno::EINVAL && !path.exists() { fs::rename(&copy, path).map_err(|_| e) } else { Err(e) })
            .map_err(io::Error::from)
    });
    if let Err(e) = done {
        // the old one may be in the Trash already: then the new one is all that is left here
        if path.symlink_metadata().is_ok() {
            let _ = fs::remove_file(&copy);
            return Err(why(e));
        }
        return Err(tr!("{why}. The old one is in the Trash, the clean one is called {name}", why = why(e), name = copy.to_string_lossy()));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;

    /// EXIF with a camera, a place, a turn of 6 and a serial number.
    fn telling() -> Vec<u8> {
        let mut d = b"MM\0*\0\0\0\x08".to_vec();
        let row =
            |tag: u16, kind: u16, count: u32, value: [u8; 4]| [&tag.to_be_bytes()[..], &kind.to_be_bytes(), &count.to_be_bytes(), &value].concat();
        // the first table is 2 + 5 * 12 + 4 bytes long, so what follows begins at 74
        d.extend([0, 5]);
        d.extend(row(0x010F, 2, 4, *b"Ace\0"));
        d.extend(row(0x0110, 2, 4, *b"X 1\0"));
        d.extend(row(0x0112, 3, 1, [0, 6, 0, 0]));
        d.extend(row(0x8769, 4, 1, 74u32.to_be_bytes()));
        d.extend(row(0x8825, 4, 1, 92u32.to_be_bytes()));
        d.extend([0; 4]);
        d.extend([0, 1]);
        d.extend(row(0xA431, 2, 3, *b"77\0\0"));
        d.extend([0; 4]);
        assert_eq!(d.len(), 92);
        d.extend([0, 4]);
        d.extend(row(1, 2, 2, *b"S\0\0\0"));
        d.extend(row(2, 5, 3, 146u32.to_be_bytes()));
        d.extend(row(3, 2, 2, *b"E\0\0\0"));
        d.extend(row(4, 5, 3, 170u32.to_be_bytes()));
        d.extend([0; 4]);
        for (above, below) in [(33u32, 1u32), (30, 1), (0, 1), (151, 1), (1512, 100), (0, 0)] {
            d.extend(above.to_be_bytes());
            d.extend(below.to_be_bytes());
        }
        d
    }

    fn part(mark: u8, body: &[u8]) -> Vec<u8> {
        [&[0xFF, mark][..], &((body.len() + 2) as u16).to_be_bytes(), body].concat()
    }

    fn jpeg_with(extra: &[Vec<u8>], behind: &[u8]) -> Vec<u8> {
        let mut all = [&[0xFF, 0xD8][..], &part(0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0")].concat();
        extra.iter().for_each(|one| all.extend(one));
        all.extend(part(0xDB, &[1; 65]));
        all.extend(part(0xDA, &[1, 1, 0, 0, 63, 0]));
        all.extend([5, 0xFF, 0, 6, 0xFF, 0xD0, 7, 0xFF, 0xD9]);
        all.extend(behind);
        all
    }

    #[test]
    fn what_a_photo_tells() {
        let (_, told) = cleaned(&jpeg_with(&[part(0xE1, &[b"Exif\0\0".as_slice(), &telling()].concat())], b""), true).unwrap();
        let (north, east) = told.place.unwrap();
        assert!((north + 33.5).abs() < 1e-9 && (east - 151.252).abs() < 1e-9, "{told:?}");
        assert_eq!((told.camera.as_str(), told.owner, told.other), ("Ace X 1", true, false));
    }

    /// EXIF with one entry: a text.
    fn one_word(tag: u16, word: &[u8; 4]) -> Vec<u8> {
        [&b"MM\0*\0\0\0\x08\0\x01"[..], &tag.to_be_bytes(), &[0, 2, 0, 0, 0, 4], word, &[0; 4]].concat()
    }

    #[test]
    fn what_nobody_knows_is_told() {
        let with = |exif: &[u8]| cleaned(&jpeg_with(&[part(0xE1, &[b"Exif\0\0".as_slice(), exif].concat())], b""), true).unwrap().1;
        assert!(with(&one_word(0x013C, b"Bob\0")).other); // the name of the PC
        assert!(with(&one_word(0x010D, b"Doc\0")).other);
        assert!(!with(&one_word(0x0213, b"\0\x01\0\0")).other);
        // a name as newer files write it, a kind of entry that doesn't exist, and a damaged start
        let kind = |tag: u16, kind: u8| {
            let mut exif = one_word(tag, b"Bob\0");
            exif[13] = kind;
            with(&exif)
        };
        assert!(kind(0x013B, 129).owner && kind(0x013B, 77).other && !kind(0x013B, 77).owner);
        assert!(with(b"xx\0*Bob").other);
        // GPS without a place still says when
        let mut day = b"MM\0*\0\0\0\x08\0\x01\x88\x25\0\x04\0\0\0\x01\0\0\0\x1A\0\0\0\0".to_vec();
        day.extend(b"\0\x01\0\x1D\0\x02\0\0\0\x04day\0\0\0\0\0");
        assert!(with(&day).other && with(&day).place.is_none());
    }

    #[test]
    fn the_small_picture_in_the_first_block_goes() {
        let mut dirty = jpeg_with(&[], b"");
        dirty.splice(4..6, [0, 16 + 3]);
        dirty.splice(18..20, [1, 1, 9, 9, 9]);
        let (new, told) = cleaned(&dirty, true).unwrap();
        assert!(told.other && new == jpeg_with(&[], b""), "{told:?}");
    }

    #[test]
    fn the_film_in_a_heic_goes() {
        let boxed = |name: &[u8; 4], body: &[u8]| [&(body.len() as u32 + 8).to_be_bytes()[..], name, body].concat();
        let (kind, meta) = (boxed(b"ftyp", b"heic\0\0\0\0"), boxed(b"meta", &[&[0; 4][..], &boxed(b"iinf", &[0; 6])].concat()));
        let start = [kind, meta, boxed(b"mdat", b"picture")].concat();
        assert!(cleaned(&start, true).unwrap().1.nothing());
        for behind in [boxed(b"mpvd", b"ftypmp42 a film"), b"MotionPhoto_Data and a film".to_vec()] {
            let dirty = [&start[..], &behind].concat();
            let (new, told) = cleaned(&dirty, true).unwrap();
            assert!(told.other && new.len() == dirty.len() && new.starts_with(&start));
            assert!(!new.windows(4).any(|w| w == b"film"));
            let (again, left) = cleaned(&new, true).unwrap();
            assert!(left.nothing() && again == new);
        }
        // a big one: the film is behind the part that is read
        let home = Home::new();
        let path = home.pc.home.join("a.heic");
        let long = [&start[..start.len() - 15], &boxed(b"mdat", &vec![7; START as usize + 5])].concat();
        fs::create_dir_all(&home.pc.home).unwrap();
        fs::write(&path, &long).unwrap();
        assert!(look(&path).told.unwrap().nothing());
        fs::write(&path, [long, boxed(b"mpvd", b"film")].concat()).unwrap();
        assert!(look(&path).told.unwrap().other);
    }

    #[test]
    fn a_jpeg_loses_all_but_the_picture() {
        let color = part(0xE2, b"ICC_PROFILE\0\x01\x01abc");
        let adobe = part(0xEE, b"Adobe\0\x64\0\0\0\0\x01");
        let dirty = jpeg_with(
            &[
                part(0xE1, &[b"Exif\0\0".as_slice(), &telling()].concat()),
                part(0xE1, b"http://ns.adobe.com/xap/1.0/\0<x/>"),
                color.clone(),
                part(0xE2, b"MPF\0..."),
                part(0xED, b"Photoshop 3.0\0"),
                adobe.clone(),
                part(0xFE, b"hello"),
            ],
            b"ftypmp42 a short film",
        );
        let turned = part(0xE1, &[b"Exif\0\0".as_slice(), &only_turn(6)].concat());
        let (new, told) = cleaned(&dirty, true).unwrap();
        assert_eq!(new, jpeg_with(&[turned, color, adobe], b""));
        assert!(told.other);
        let (again, left) = cleaned(&new, true).unwrap();
        assert!(left.nothing() && again == new);
        // damaged ones are left alone, but the start tells enough
        for end in [new.len() - 1, 200, 30, 3] {
            assert_eq!(cleaned(&dirty[..end.min(dirty.len())], true).filter(|_| end < 100), None, "{end}");
        }
        assert!(cleaned(&dirty[..300], false).unwrap().1.place.is_some());
    }

    #[test]
    fn a_png_and_a_webp() {
        let png = |parts: &[(&[u8; 4], &[u8])]| {
            let mut all = b"\x89PNG\r\n\x1a\n".to_vec();
            parts.iter().for_each(|(name, body)| chunk(&mut all, name, body));
            all
        };
        let telling = telling();
        let dirty = png(&[
            (b"IHDR", &[0; 13]),
            (b"tEXt", b"Author\0me"),
            (b"eXIf", &telling),
            (b"zzZz", b"?"),
            (b"IDAT", b"abc"),
            (b"IDAT", b"d"),
            (b"IEND", b""),
        ]);
        let turn = only_turn(6);
        let (new, told) = cleaned(&dirty, true).unwrap();
        assert_eq!(new, png(&[(b"IHDR", &[0; 13]), (b"eXIf", &turn), (b"IDAT", b"abc"), (b"IDAT", b"d"), (b"IEND", b"")]));
        assert!(told.place.is_some() && told.other);
        // the turn may also stand behind the picture
        let late = png(&[(b"IHDR", &[0; 13]), (b"IDAT", b"abc"), (b"eXIf", &telling), (b"IEND", b"")]);
        let (new, _) = cleaned(&late, true).unwrap();
        assert_eq!(new, png(&[(b"IHDR", &[0; 13]), (b"IDAT", b"abc"), (b"eXIf", &turn), (b"IEND", b"")]));
        assert!(cleaned(&new, true).unwrap().1.nothing());
        assert_eq!(&png(&[(b"IEND", b"")])[8..], [0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82]);

        let webp = |parts: &[(&[u8; 4], &[u8])]| {
            let mut all = b"RIFF\0\0\0\0WEBP".to_vec();
            for (name, body) in parts {
                all.extend(*name);
                all.extend((body.len() as u32).to_le_bytes());
                all.extend(*body);
                all.resize(all.len() + (all.len() & 1), 0);
            }
            let long = (all.len() - 8) as u32;
            all[4..8].copy_from_slice(&long.to_le_bytes());
            all
        };
        let dirty = webp(&[(b"VP8X", &[0b0010_1100, 0, 0, 0]), (b"ICCP", b"abc"), (b"VP8 ", b"data"), (b"EXIF", &telling), (b"XMP ", b"<x/>")]);
        let (new, told) = cleaned(&dirty, true).unwrap();
        assert_eq!(new, webp(&[(b"VP8X", &[0b0010_1000, 0, 0, 0]), (b"ICCP", b"abc"), (b"VP8 ", b"data"), (b"EXIF", &turn)]));
        assert!(told.owner && cleaned(&new, true).unwrap().1.nothing());
    }

    /// Cameras and programs for pictures write more than 4 MiB, and what is hidden can stand behind the picture.
    #[test]
    fn what_stands_behind_a_big_picture() {
        let home = Home::new();
        let big = vec![7; START as usize + 100_001];
        let look = |data: &[u8]| {
            let path = home.pc.home.join("big");
            fs::write(&path, data).unwrap();
            look(&path).told
        };
        let png = |parts: &[(&[u8; 4], &[u8])]| {
            let mut all = b"\x89PNG\r\n\x1a\n".to_vec();
            parts.iter().for_each(|(name, body)| chunk(&mut all, name, body));
            all
        };
        let hidden = png(&[(b"IHDR", &[0; 13]), (b"IDAT", &big), (b"eXIf", &telling()), (b"IEND", b"")]);
        assert!(look(&hidden).unwrap().place.is_some());
        let plain = png(&[(b"IHDR", &[0; 13]), (b"IDAT", &big), (b"IDAT", b"x"), (b"IEND", b"")]);
        assert!(look(&plain).unwrap().nothing());
        assert!(look(&[&plain[..], b"more"].concat()).unwrap().other);
        assert_eq!(look(&plain[..plain.len() - 40]), None); // a part of it is missing

        let webp = |parts: &[(&[u8; 4], &[u8])]| {
            let mut all = b"RIFF\0\0\0\0WEBP".to_vec();
            for (name, body) in parts {
                all.extend([&name[..], &(body.len() as u32).to_le_bytes(), body].concat());
                all.resize(all.len() + (all.len() & 1), 0);
            }
            let long = (all.len() - 8) as u32;
            all[4..8].copy_from_slice(&long.to_le_bytes());
            all
        };
        let hidden = webp(&[(b"VP8X", &[0b1000, 0, 0, 0]), (b"VP8L", &big), (b"EXIF", &telling())]);
        assert!(look(&hidden).unwrap().place.is_some());
        let plain = webp(&[(b"VP8L", &big)]);
        assert!(look(&plain).unwrap().nothing() && look(&[&plain[..], b"more"].concat()).unwrap().other);

        let jpeg = |behind: &[u8]| {
            let mut all = jpeg_with(&[], b"");
            let end = all.len() - 2;
            all.splice(end..end, big.iter().copied());
            [&all[..], behind].concat()
        };
        assert!(look(&jpeg(b"")).unwrap().nothing() && look(&jpeg(&[0; 500])).unwrap().nothing() && look(&jpeg(b"film")).unwrap().other);
    }

    #[test]
    fn the_old_one_goes_into_the_trash() {
        let home = Home::new();
        let pc = &home.pc;
        let folder = pc.home.join("Pictures");
        fs::create_dir_all(folder.join("trip")).unwrap();
        let (dirty, clean_one) = (jpeg_with(&[part(0xFE, b"hello")], b""), jpeg_with(&[], b""));
        let path = folder.join("trip/a.JPG");
        fs::write(&path, &dirty).unwrap();
        fs::write(folder.join("b.jpg"), &clean_one).unwrap();
        fs::write(folder.join("notes.txt"), "x").unwrap();
        fs::write(folder.join("c.png"), "no picture").unwrap();
        let InFolder { all, more, closed } = in_folder(&folder, 10);
        assert_eq!((all.len(), more, closed, in_folder(&folder, 2).more), (3, false, 0, true));
        assert_eq!(in_folder(&folder.join("gone"), 2).closed, 1);
        assert_eq!(all.iter().map(|p| look(p).told.map(|t| t.other)).collect::<Vec<_>>(), [Some(false), None, Some(true)]);
        assert_eq!((clean(pc, &path), clean(pc, &path), clean(pc, &folder.join("b.jpg"))), (Ok(true), Ok(false), Ok(false)));
        assert!(clean(pc, &folder.join("c.png")).is_err());
        assert_eq!(fs::read(&path).unwrap(), clean_one);
        assert_eq!(fs::read(pc.data_home().join("Trash/files/a.JPG")).unwrap(), dirty);
        assert_eq!(fs::read_dir(folder.join("trip")).unwrap().count(), 1);
        fs::write(&path, &dirty).unwrap();
        fs::hard_link(&path, folder.join("d.jpg")).unwrap();
        assert!(clean(pc, &path).unwrap_err().contains("another place"));
    }

    #[test]
    fn nothing_makes_it_fall_over() {
        let samples = [jpeg_with(&[part(0xE1, &[b"Exif\0\0".as_slice(), &telling()].concat())], b"x"), [b"Exif\0\0".as_slice(), &telling()].concat()];
        for sample in &samples {
            for at in 0..sample.len() {
                for value in [0, 0x7F, 0xFF] {
                    let mut bent = sample.clone();
                    bent[at] = value;
                    let _ = cleaned(&bent, true);
                    let _ = cleaned(&bent[..at], false);
                    exif(&bent, &mut Told::default());
                }
            }
        }
    }
}
