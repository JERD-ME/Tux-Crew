// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Is a download what its maker has put online? It is compared with the checksums and signatures that lie next to it, and with a checksum from a
//! website that the user has pasted.
//!
//! The usual programs do the work: `sha256sum` and its relatives, and `gpg`. Nothing goes online, so a key that isn't on this PC is only named.

use std::collections::{HashMap, HashSet};
use std::fs::{self, DirBuilder, File};
use std::io::Read;
use std::iter;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crew_base::base64;

use crate::cleanup::shown;
use crate::pc::{Emit, Pc, Stopper};
use crate::step::{Closing, Ended, Fix, ended};
use crate::text::{clean_line, human, printable};
use crate::{tr, trn};

/// Bytes of a list, a signature or a key next to the download. Real ones are much smaller.
const SMALL: u64 = 2 << 20;
/// The same for the keys of the system: Debian has all its developers in one file.
const LARGE: u64 = 64 << 20;
/// So many of them are read.
const MANY: usize = 60;
/// So many files with a key are tried for one signature.
const TRIES: usize = 6;
/// A download of so many bytes takes more than a moment.
const LONG: u64 = 1 << 30;
/// Letters of a name.
const NAME: usize = 120;

// ---------- checksums ----------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Way {
    Md5,
    Sha1,
    Sha224,
    Sha256,
    Sha384,
    Sha512,
    Blake2,
}

impl Way {
    const ALL: [Way; 7] = [Way::Md5, Way::Sha1, Way::Sha224, Way::Sha256, Way::Sha384, Way::Sha512, Way::Blake2];

    fn name(self) -> &'static str {
        match self {
            Way::Md5 => "MD5",
            Way::Sha1 => "SHA-1",
            Way::Sha224 => "SHA-224",
            Way::Sha256 => "SHA-256",
            Way::Sha384 => "SHA-384",
            Way::Sha512 => "SHA-512",
            Way::Blake2 => "BLAKE2",
        }
    }

    fn program(self) -> &'static str {
        match self {
            Way::Md5 => "md5sum",
            Way::Sha1 => "sha1sum",
            Way::Sha224 => "sha224sum",
            Way::Sha256 => "sha256sum",
            Way::Sha384 => "sha384sum",
            Way::Sha512 => "sha512sum",
            Way::Blake2 => "b2sum",
        }
    }

    /// Characters of such a checksum.
    fn long(self) -> usize {
        match self {
            Way::Md5 => 32,
            Way::Sha1 => 40,
            Way::Sha224 => 56,
            Way::Sha256 => 64,
            Way::Sha384 => 96,
            Way::Sha512 | Way::Blake2 => 128,
        }
    }

    /// Somebody can make another file with the same one.
    fn weak(self) -> bool {
        matches!(self, Way::Md5 | Way::Sha1)
    }

    /// By a name like "SHA2-256" or "blake2b".
    fn named(name: &str) -> Option<Way> {
        let bare: String = name.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_lowercase();
        Some(match bare.as_str() {
            "md5" => Way::Md5,
            "sha1" => Way::Sha1,
            "sha224" | "sha2224" => Way::Sha224,
            "sha256" | "sha2256" => Way::Sha256,
            "sha384" | "sha2384" => Way::Sha384,
            "sha512" | "sha2512" => Way::Sha512,
            "blake2b" | "blake2b512" | "b2" => Way::Blake2,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sum {
    way: Way,
    /// In small letters.
    value: String,
    /// Put together from parts that could be checksums themselves.
    guess: bool,
    /// The file that the line speaks of.
    about: Option<String>,
}

/// What kinds of checksums there can be, by what a list is called or says above them. None: one that no program here can make.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Family {
    Usual,
    Blake2,
}

fn family(words: &str) -> Option<Family> {
    let words = words.to_lowercase();
    let has = |all: &[&str]| all.iter().any(|one| words.contains(one));
    match () {
        () if has(&["sha3", "blake3", "b3sum", "blake2s", "whirlpool", "ripemd", "rmd160", "streebog"]) => None,
        () if has(&["blake2", "b2sum"]) || words.ends_with(".b2") => Some(Family::Blake2),
        () => Some(Family::Usual),
    }
}

fn sum(value: &str, family: Family) -> Option<Sum> {
    if !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let way = Way::ALL.into_iter().find(|way| way.long() == value.len() && (*way == Way::Blake2) == (family == Family::Blake2))?;
    Some(Sum { way, value: value.to_lowercase(), guess: false, about: None })
}

/// One line of a list: the name, if there is one, and the checksum. "SHA256 (name) = …" says itself which kind it is.
fn entry(line: &str, family: Option<Family>) -> Option<(Option<&str>, Sum)> {
    let line = line.trim();
    if let Some((head, value)) = line.rsplit_once(") = ").or_else(|| line.rsplit_once(")= "))
        && let Some((kind, name)) = head.split_once(" (").or_else(|| head.split_once('('))
    {
        let way = Way::named(kind)?;
        let value = value.trim();
        let right = value.len() == way.long() && value.bytes().all(|b| b.is_ascii_hexdigit());
        return right.then(|| (Some(name), Sum { way, value: value.to_lowercase(), guess: false, about: None }));
    }
    let (value, name) = line.split_once(char::is_whitespace).map_or((line, None), |(value, name)| (value, Some(name)));
    let name = name.map(|name| name.trim_start()).map(|name| name.strip_prefix('*').unwrap_or(name)).filter(|name| *name != "-");
    Some((name, sum(value, family?)?))
}

/// Can this be the name of a file, or is it a word of the website that was copied with the checksum?
fn is_name(text: &str) -> bool {
    let whole = !text.contains(|c: char| c.is_whitespace() || "()[]{}<>|:".contains(c));
    whole && Way::named(text).is_none() && text.rsplit_once('.').is_some_and(|(name, end)| !name.is_empty() && !end.is_empty())
}

/// What a browser calls the second download of a file: "app (1).iso" or "app(1).iso".
fn first_name(name: &str) -> Option<String> {
    let (stem, end) = match name.find(").") {
        Some(at) => (&name[..=at], &name[at + 1..]),
        None => (name, ""),
    };
    let (before, number) = stem.strip_suffix(')')?.rsplit_once('(')?;
    let right = !number.is_empty() && number.len() < 4 && number.bytes().all(|b| b.is_ascii_digit()) && !before.trim_end().is_empty();
    right.then(|| format!("{}{end}", before.trim_end()))
}

/// The words of a name, in small letters.
fn words(name: &str) -> impl Iterator<Item = String> {
    name.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty()).map(str::to_lowercase)
}

/// Is this one of the words that lists of checksums have in their names, such as "SHA256SUMS" or "b2"?
fn of_sums(word: &str) -> bool {
    const OTHERS: [&str; 11] = ["check", "digest", "digests", "hash", "hashes", "sha", "sha2", "sha3", "sha5", "b3", "blake3"];
    let bare = word.strip_suffix("sums").or_else(|| word.strip_suffix("sum")).unwrap_or(word);
    bare.is_empty() || Way::named(bare).is_some() || OTHERS.contains(&bare)
}

/// Is the list only about this file, by its name? "app.iso.sha256" is, but "app-extra.sha256" isn't about "app".
fn only_about(list: &str, file: &str) -> bool {
    let end = list.strip_prefix(file).filter(|end| !end.starts_with(|c: char| c.is_alphanumeric()));
    end.is_some_and(|end| words(end).all(|word| of_sums(&word) || ["txt", "asc", "256", "384", "512"].contains(&&word[..])))
}

/// Does a comment in a list say which kind of checksums comes next?
fn names_a_kind(comment: &str) -> bool {
    let known = ["whirlpool", "ripemd", "ripemd160", "rmd160", "streebog", "blake2s", "blake2", "sha3", "blake3"];
    words(comment).any(|word| Way::named(&word).is_some() || word.starts_with("sha3") || known.contains(&&word[..]))
        || words(comment).collect::<Vec<_>>().windows(2).any(|two| two[0] == "sha" && two[1].bytes().all(|b| b.is_ascii_digit()))
}

/// The checksums that this text has for the file, the best kind first. list: what the text is called.
fn sums(text: &str, list: &str, file: &str) -> Vec<Sum> {
    let own = only_about(list, file);
    let mut kind = family(list.strip_prefix(file).unwrap_or(list));
    let names = [Some(file.to_string()), first_name(file)];
    let mut found: Vec<Sum> = vec![];
    for line in text.lines() {
        // some lists have more than one kind, each below its name
        if let Some(head) = line.strip_prefix('#') {
            if names_a_kind(head) {
                kind = family(head);
            }
            continue;
        }
        let Some((name, sum)) = entry(line, kind) else { continue };
        let fits = match name {
            Some(name) => names.iter().flatten().any(|wanted| name.trim().rsplit('/').next() == Some(wanted)),
            None => own,
        };
        if fits && !found.contains(&sum) {
            found.push(sum);
        }
    }
    found.sort_by_key(|sum| std::cmp::Reverse(sum.way));
    found
}

/// All that a checksum of this length can be.
fn whole(value: &str) -> Vec<Sum> {
    [Family::Usual, Family::Blake2].into_iter().filter_map(|family| sum(value, family)).collect()
}

/// What somebody has pasted.
#[derive(Debug, Clone, PartialEq)]
pub enum Pasted {
    /// The checksum. More than one only if its length can be two kinds.
    One(Vec<Sum>),
    /// Several, and it isn't clear which one is for this file.
    Many,
    Nothing,
}

/// What somebody has copied from a website: the checksum alone, with the name of its kind in front, a line of a list, or the whole list. file: the
/// name of the download.
pub fn typed(text: &str, file: &str) -> Pasted {
    let words: Vec<&str> = text.split_whitespace().collect();
    // websites put spaces and line ends into long ones. But these can also be several
    let guess = words.len() > 1 && words.iter().all(|word| !whole(word).is_empty());
    let alike = words.iter().all(|word| word.len() == words[0].len());
    let found = whole(&words.concat());
    if !found.is_empty() && (alike || !guess) {
        return Pasted::One(found.into_iter().map(|sum| Sum { guess, ..sum }).collect());
    }
    let some = |all: Vec<Sum>| if all.is_empty() { Pasted::Nothing } else { Pasted::One(all) };
    // "SHA-256: …" and "sha256:…" are one word or two
    let value = |word: &str| whole(word.rsplit(':').next().unwrap_or(word));
    if words.iter().filter(|word| !value(word).is_empty()).count() < 2 {
        return some(one_line(text).unwrap_or_default());
    }
    // the field for it has only one line, so nothing is left of the ends of the lines
    let names = [Some(file.to_string()), first_name(file)];
    let is_it = |word: &str| {
        let word = word.trim_start_matches('*').trim_end_matches(':');
        names.iter().flatten().any(|name| word.rsplit('/').next() == Some(name))
    };
    let mut found: Vec<Sum> = vec![];
    if text.contains(")=") || text.contains(") =") {
        // SHA256 (name) = …
        let text = text.replace(")=", ") =").replace('(', " (");
        for four in text.split_whitespace().collect::<Vec<_>>().windows(4) {
            let name = four[1].strip_prefix('(').and_then(|name| name.strip_suffix(')'));
            if let (Some(way), Some(name), "=") = (Way::named(four[0]), name, four[2])
                && is_it(name)
            {
                found.extend(whole(four[3]).into_iter().filter(|sum| sum.way == way));
            }
        }
    } else {
        // is each name behind its checksum, or before it?
        let (first, last) = (!value(words[0]).is_empty(), !value(words[words.len() - 1]).is_empty());
        for two in words.windows(2).filter(|_| first != last) {
            let (sum, name) = if first { (two[0], two[1]) } else { (two[1], two[0]) };
            if is_it(name) {
                found.extend(value(sum));
            }
        }
    }
    // the best kind, if it stands there with several
    let longest = found.iter().map(|sum| sum.value.len()).max().unwrap_or_default();
    found.retain(|sum| sum.value.len() == longest);
    found.dedup();
    let different: HashSet<&String> = found.iter().map(|sum| &sum.value).collect();
    if different.len() == 1 { Pasted::One(found) } else { Pasted::Many }
}

fn one_line(text: &str) -> Option<Vec<Sum>> {
    let text = text.trim();
    // "SHA-256: …"
    for (at, _) in text.match_indices([':', '=', '-', ' ']) {
        let value = text[at..].trim_start_matches([':', '=', '-', ' ']);
        if let Some(way) = Way::named(&text[..at])
            && let Some(sum) = whole(value).into_iter().find(|sum| sum.way == way)
        {
            return Some(vec![sum]);
        }
    }
    let line = |family| entry(text, Some(family)).map(|(name, sum)| Sum { about: name.map(String::from), ..sum });
    let mut all: Vec<Sum> = [Family::Usual, Family::Blake2].into_iter().filter_map(line).collect();
    all.dedup(); // a line can say itself which kind it is
    (!all.is_empty()).then_some(all)
}

// ---------- what lies next to it ----------------------------------------------------------------

/// The start of a small file. None: it isn't one, or can't be read.
fn content(path: &Path, most: u64) -> Option<Vec<u8>> {
    let about = path.metadata().ok().filter(|m| m.is_file() && m.len() <= most)?;
    let mut all = Vec::with_capacity(about.len() as usize);
    File::open(path).ok()?.take(most).read_to_end(&mut all).ok()?;
    Some(all)
}

/// How somebody vouches for a list.
#[derive(Debug, Clone, PartialEq)]
enum Signed {
    No,
    /// Around its own text.
    Inside,
    /// There are signs of one, but not in the form that GnuPG writes. What it is about isn't clear then.
    Odd,
    By(Vec<PathBuf>),
}

#[derive(Debug, Clone, PartialEq)]
struct List {
    path: PathBuf,
    sums: Vec<Sum>,
    signed: Signed,
}

/// What can say something about a download.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Near {
    lists: Vec<List>,
    signatures: Vec<PathBuf>,
    /// So many files that could be lists weren't looked at.
    left: usize,
}

fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn armours(content: &[u8], what: &str) -> usize {
    let mark = format!("-----BEGIN PGP {what}-----");
    content.split(|b| *b == b'\n').filter(|line| line.trim_ascii_end() == mark.as_bytes()).count()
}

fn has_armour(content: &[u8], what: &str) -> bool {
    armours(content, what) > 0
}

/// Does a signature stand around this text? Only the form that GnuPG writes counts: with anything else in the file, a signature could be about
/// something that isn't the list.
fn around(content: &[u8]) -> Signed {
    let texts = armours(content, "SIGNED MESSAGE");
    if texts == 0 {
        return Signed::No;
    }
    let first = content.trim_ascii_start().starts_with(b"-----BEGIN PGP SIGNED MESSAGE-----");
    if first && texts == 1 && armours(content, "SIGNATURE") == 1 { Signed::Inside } else { Signed::Odd }
}

/// Its signatures: files with the same name and one of the usual endings.
fn signatures_of(path: &Path) -> Vec<PathBuf> {
    let with = |end: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(end);
        PathBuf::from(name)
    };
    let is_one = |path: &PathBuf| {
        let Some(content) = content(path, SMALL) else { return false };
        // without letters around it, the first byte says that it is a signature
        has_armour(&content, "SIGNATURE") && !has_armour(&content, "SIGNED MESSAGE") || matches!(content.first(), Some(0x88..=0x8b | 0xc2))
    };
    [".asc", ".sig", ".sign", ".gpg", ".pgp"].into_iter().map(with).filter(is_one).collect()
}

/// Lists and signatures in the folder of the download.
pub fn near(file: &Path) -> Near {
    const WORDS: [&str; 10] = ["sha1", "sha2", "sha3", "sha5", "md5", "b2", "blake2", "sum", "digest", "hash"];
    let name = name_of(file);
    let mut found = Near { signatures: signatures_of(file), ..Near::default() };
    let there = file.parent().and_then(|folder| fs::read_dir(folder).ok()).into_iter().flatten().filter_map(Result::ok);
    let is_list = |other: &str| {
        let words = other.strip_prefix(&name).unwrap_or(other).to_lowercase();
        other != name && WORDS.iter().any(|word| words.contains(word))
    };
    let mut paths: Vec<PathBuf> = there.map(|entry| entry.path()).filter(|path| is_list(&name_of(path))).collect();
    // the likely ones first: "resume.pdf" has "sum" in it, too
    paths.sort_by_cached_key(|path| {
        let other = name_of(path);
        let likely = words(&other).any(|word| of_sums(&word));
        (!other.starts_with(&name), !likely, other)
    });
    found.left = paths.len().saturating_sub(MANY);
    for path in paths.into_iter().take(MANY) {
        let Some(content) = content(&path, SMALL) else { continue };
        let sums = sums(&String::from_utf8_lossy(&content), &name_of(&path), &name);
        if !sums.is_empty() {
            let signed = match around(&content) {
                Signed::No => Some(signatures_of(&path)).filter(|all| !all.is_empty()).map_or(Signed::No, Signed::By),
                other => other,
            };
            found.lists.push(List { path, sums, signed });
        }
    }
    found
}

impl Near {
    /// What will be compared, by the names of the files.
    pub fn names(&self) -> Vec<String> {
        let lists = self.lists.iter().flat_map(|list| {
            let more = if let Signed::By(paths) = &list.signed { &paths[..] } else { &[] };
            iter::once(&list.path).chain(more)
        });
        lists.chain(&self.signatures).map(|path| printable(&name_of(path), NAME)).collect()
    }
}

// ---------- signatures ----------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    Good,
    /// It fits, but the key or the signature was only meant for a time that is over.
    Over,
    /// Its owner has declared the key invalid, for example because it was stolen.
    Revoked,
    Bad,
    NoKey,
    /// GnuPG can't make sense of it.
    Odd,
}

/// One signature, in what GnuPG says to other programs.
#[derive(Debug, Clone, PartialEq)]
struct Signature {
    state: State,
    /// The fingerprint of the key, or as much of it as is known.
    key: String,
    by: String,
}

fn signatures(lines: &[String]) -> Vec<Signature> {
    let mut found: Vec<Signature> = vec![];
    for line in lines.iter().filter_map(|line| line.trim().strip_prefix("[GNUPG:] ")) {
        let row: Vec<&str> = line.split(' ').collect();
        let state = match row[0] {
            "GOODSIG" => State::Good,
            "EXPSIG" | "EXPKEYSIG" => State::Over,
            "REVKEYSIG" => State::Revoked,
            "BADSIG" => State::Bad,
            // the sixth word is the reason: 9 is a key that isn't there
            "ERRSIG" => {
                if row.get(6) == Some(&"9") {
                    State::NoKey
                } else {
                    State::Odd
                }
            }
            "VALIDSIG" => {
                // the last word is the key that everything of this person hangs on
                if let (Some(last), Some(key)) = (found.last_mut(), row.last()) {
                    last.key = key.to_string();
                }
                continue;
            }
            _ => continue,
        };
        let key = if row[0] == "ERRSIG" { row.get(7).filter(|key| key.len() >= 16).or(row.get(1)) } else { row.get(1) };
        let by = if row[0] == "ERRSIG" { String::new() } else { printable(&row.get(2..).unwrap_or_default().join(" "), NAME) };
        found.push(Signature { state, key: key.map(|key| key.to_string()).unwrap_or_default(), by });
    }
    found
}

/// The short names of keys: the last 8 bytes of the fingerprint.
fn key_id(key: &str) -> Option<[u8; 8]> {
    let last = key.get(key.len().checked_sub(16)?..)?;
    u64::from_str_radix(last, 16).ok().map(u64::to_be_bytes)
}

/// The bytes of keys that are written as letters.
fn without_armour(text: &str) -> Vec<u8> {
    let mut all = vec![];
    for block in text.split("-----BEGIN PGP PUBLIC KEY BLOCK-----").skip(1) {
        let block = block.split("-----END").next().unwrap_or_default();
        // names of what stands there come first, up to an empty line
        let lines = block.lines().skip(1).skip_while(|line| !line.trim().is_empty()).map(str::trim);
        let letters: String = lines.filter(|line| !line.starts_with('=')).collect();
        all.extend(base64::decode(&letters).unwrap_or_default());
    }
    all
}

/// Does this file have one of these keys? Each key is signed with itself, and there its short name stands. What isn't really such a key is found
/// out by GnuPG.
fn has_key(path: &Path, most: u64, ids: &[[u8; 8]]) -> bool {
    let Some(content) = content(path, most) else { return false };
    let bytes = match content.first() {
        Some(0x98..=0x9b | 0xc6) => content,
        _ if has_armour(&content, "PUBLIC KEY BLOCK") => without_armour(&String::from_utf8_lossy(&content)),
        _ => return false,
    };
    bytes.windows(8).any(|eight| ids.iter().any(|id| id == eight))
}

/// Where the system keeps the keys of those who make its packages. Only an administrator can put any there.
const KEYS: [&str; 6] = [
    "/etc/pki/rpm-gpg",
    "/usr/share/distribution-gpg-keys",
    "/usr/share/keyrings",
    "/usr/share/pacman/keyrings",
    "/usr/lib/rpm/gnupg/keys",
    "/etc/apt/trusted.gpg.d",
];

fn files_in(folder: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = fs::read_dir(folder).into_iter().flatten().filter_map(|entry| Some(entry.ok()?.path())).collect();
    all.sort_unstable();
    all
}

/// The key files of the system with one of these keys.
fn system_keys(pc: &Pc, ids: &[[u8; 8]]) -> impl Iterator<Item = PathBuf> {
    let folders = KEYS.iter().map(|folder| pc.path(folder));
    let files = folders.flat_map(|folder| files_in(&folder)).flat_map(|path| if path.is_dir() { files_in(&path) } else { vec![path] });
    files.filter(|path| has_key(path, LARGE, ids))
}

/// Those next to the download.
fn near_keys(file: &Path, ids: &[[u8; 8]]) -> impl Iterator<Item = PathBuf> {
    let is_one = |path: &PathBuf| {
        let name = name_of(path).to_lowercase();
        [".asc", ".gpg", ".pgp", ".key", ".pub"].iter().any(|end| name.ends_with(end)) || name.contains("key")
    };
    let files = file.parent().map(files_in).unwrap_or_default();
    files.into_iter().filter(is_one).take(MANY).filter(|path| has_key(path, SMALL, ids))
}

/// Where a key was found, and what that says about it.
#[derive(Debug, Clone, PartialEq)]
enum Origin {
    /// In the user's own GnuPG.
    Own,
    System(PathBuf),
    Near(PathBuf),
}

/// A folder that only the user can open. It is gone afterwards.
struct Private(PathBuf);
impl Private {
    fn new(pc: &Pc) -> Option<Private> {
        let base = pc.env_path("XDG_RUNTIME_DIR").filter(|dir| dir.is_dir()).unwrap_or_else(std::env::temp_dir);
        let begin = format!("tux-crew-check-{}-{:x}", std::process::id(), (pc.now() * 1000.0) as u64);
        let folders = (0..50).map(|n| base.join(format!("{begin}-{n}")));
        // never one that is there already: somebody else could have put something into it
        folders.into_iter().find(|folder| DirBuilder::new().mode(0o700).create(folder).is_ok()).map(Private)
    }
}
impl Drop for Private {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// ---------- the check ----------------------------------------------------------------

/// What one comparison is worth. The last one is the best.
#[derive(Debug, Clone, PartialEq, PartialOrd)]
enum Worth {
    /// Nothing could be compared.
    Nothing,
    /// The file is complete, and that is all.
    Complete,
    Fits,
    /// By a key that lay next to the download.
    Signed(String),
    /// By a key that was on this PC before.
    Proven(String),
}

struct Check<'a> {
    pc: &'a Pc,
    emit: &'a mut dyn Emit,
    stopper: &'a Stopper,
    file: &'a Path,
    /// What was worked out so far.
    known: HashMap<Way, String>,
    folder: Private,
    /// So many folders were made in it.
    rooms: usize,
    found: Vec<Worth>,
    wrong: bool,
    /// Why it isn't known whether the one fits that somebody has pasted.
    open: Option<String>,
}

impl Check<'_> {
    fn say(&mut self, text: String) {
        self.emit.line(&text);
    }

    /// Runs it with its output in the live output.
    fn run(&mut self, cmd: &[&Path]) -> (i32, Vec<String>) {
        let mut said = vec![];
        let emit = &mut *self.emit;
        let each = &mut |line: &[u8]| {
            let line = clean_line(&String::from_utf8_lossy(line));
            emit.line(&line);
            said.push(line);
        };
        let code = self.pc.stream_bytes(cmd, each, self.stopper);
        (code, said)
    }

    /// A new folder in the private one. Nothing of one signature may be there for the next one: neither a key nor a text.
    fn room(&mut self) -> Option<PathBuf> {
        self.rooms += 1;
        let room = self.folder.0.join(self.rooms.to_string());
        DirBuilder::new().mode(0o700).create(&room).ok()?;
        Some(room)
    }

    /// The checksum of the download.
    fn sum(&mut self, way: Way) -> Option<String> {
        if let Some(known) = self.known.get(&way) {
            return Some(known.clone());
        }
        let file = self.file;
        let (code, said) = self.run(&[Path::new(way.program()), file]);
        // a name with a line end in it has a \ in front of everything
        let first = said.iter().map(|line| line.trim_start_matches('\\').split(' ').next().unwrap_or_default());
        let value = first.filter(|_| code == 0).filter_map(|word| sum(word, if way == Way::Blake2 { Family::Blake2 } else { Family::Usual })).next();
        let value = value.filter(|sum| sum.way == way)?.value;
        self.known.insert(way, value.clone());
        Some(value)
    }

    /// Compares the download with checksums for it, of which one has to be right for each kind. from: where they are from.
    fn compare(&mut self, sums: &[Sum], from: &str) -> bool {
        let Some(best) = sums.first().map(|sum| sum.way) else { return false };
        let Some(real) = self.sum(best) else {
            if !self.stopper.stopped() {
                self.say(tr!("The {kind} checksum couldn't be worked out.", kind = best.name()));
            }
            return false;
        };
        let wanted: Vec<&Sum> = sums.iter().filter(|sum| sum.way == best).collect();
        if wanted.iter().any(|sum| sum.value == real) {
            self.say(tr!("The {kind} checksum is the same as in {place}.", kind = best.name(), place = from));
            if best.weak() {
                self.say(tr!(
                    "{kind} only shows that nothing got lost on the way. Somebody who wants to can make another file with the same one.",
                    kind = best.name()
                ));
            }
            return true;
        }
        self.wrong = true;
        self.say(tr!(
            "The {kind} checksum is not the one in {place}. There it is {value}.",
            kind = best.name(),
            place = from,
            value = wanted[0].value
        ));
        false
    }

    fn gpg(&mut self, home: Option<&Path>, more: &[&Path]) -> (i32, Vec<String>) {
        // it must not look for a key on the internet, whatever its settings say
        let mut cmd: Vec<&Path> = ["gpg", "--batch", "--no-auto-key-retrieve", "--disable-dirmngr"].map(Path::new).into();
        if let Some(home) = home {
            cmd.extend([Path::new("--no-autostart"), Path::new("--homedir"), home]);
        }
        cmd.extend(more);
        self.run(&cmd)
    }

    /// Who has signed it, and where the key was. around: the signature stands around this text, which goes there. None: that can't be said.
    fn signature(&mut self, signature: &Path, of: &Of) -> Option<(Signature, Origin)> {
        let name = shown(self.pc, of.place(signature));
        if !self.pc.have("gpg") {
            self.say(tr!("GnuPG isn't installed, so the signature in {file} can't be checked.", file = name));
            return None;
        }
        let status = ["--status-fd", "1"].map(Path::new);
        let ask: Vec<&Path> = match of {
            Of::File(file) => status.into_iter().chain([Path::new("--verify"), signature, file]).collect(),
            // this only writes what the signature is about, and unpacks and decrypts nothing
            Of::Text { text, .. } => {
                status.into_iter().chain([Path::new("--yes"), Path::new("--output"), text, Path::new("--verify"), signature]).collect()
            }
        };
        // without keys of their own, GnuPG would make them a folder for some
        let home = if own_keys(self.pc) { None } else { Some(self.room()?) };
        let mut said = self.gpg(home.as_deref(), &ask).1;
        // with a setting for it, GnuPG takes a key out of the signature itself
        let brought = said.iter().any(|line| line.trim().starts_with("[GNUPG:] IMPORT_OK"));
        let mut origin = if brought || home.is_some() { Origin::Near(of.place(signature).to_path_buf()) } else { Origin::Own };
        let ids = missing(&signatures(&said));
        if !ids.is_empty() && !self.stopper.stopped() {
            let system = system_keys(self.pc, &ids).map(|path| (path.clone(), Origin::System(path)));
            let near = near_keys(self.file, &ids).map(|path| (path.clone(), Origin::Near(path)));
            // one after the other, each in a folder where no other key is. A file can have the name of a key in it, but not the key
            for (path, from) in system.take(TRIES).chain(near.take(TRIES)) {
                let room = self.room()?;
                self.gpg(Some(&room), &[Path::new("--import"), &path]);
                (said, origin) = (self.gpg(Some(&room), &ask).1, from);
                if missing(&signatures(&said)).is_empty() || self.stopper.stopped() {
                    break;
                }
            }
        }
        if self.stopper.stopped() {
            return None;
        }
        let all = signatures(&said);
        // one that is wrong counts more than all others, and one that is right more than those that nothing is known about
        let order = [State::Bad, State::Good, State::Over, State::Revoked, State::NoKey, State::Odd];
        let best = order.iter().find_map(|state| all.iter().find(|one| one.state == *state)).cloned();
        let best = best.filter(|_| matches!(of, Of::File(_)) || one_text(&said));
        let Some(best) = best else {
            self.say(tr!("GnuPG finds no signature in {file}.", file = name));
            return None;
        };
        Some((best, origin))
    }

    /// Says what a signature is worth. name: what was signed. None: that isn't known, or it is wrong.
    fn judge(&mut self, found: Option<(Signature, Origin)>, name: &str) -> Option<Worth> {
        let (Signature { state, key, by }, origin) = found?;
        let key = in_groups(&key);
        match state {
            State::Bad => {
                self.wrong = true;
                self.say(tr!("The signature is WRONG: {file} isn't what {who} has signed.", file = name, who = by));
                None
            }
            State::Revoked => {
                self.wrong = true;
                self.say(tr!("{who} has declared the key invalid that {file} was signed with. It may be in the wrong hands.", who = by, file = name));
                None
            }
            State::NoKey => {
                self.say(tr!("The signature of {file} can't be checked, because the key isn't on this PC: {key}", file = name, key));
                self.say(tr!("Save the maker's key from their website into the same folder, and check again."));
                None
            }
            State::Odd => {
                self.say(tr!("GnuPG can't make sense of the signature of {file}.", file = name));
                None
            }
            State::Good | State::Over => {
                self.say(tr!("The signature of {file} is right. It was made with the key of {who}: {key}", file = name, who = by, key));
                if state == State::Over {
                    self.say(tr!("That key, or the signature, was only meant for a time that is over. That is usual for an old download, but not for a new one."));
                }
                match origin {
                    Origin::Own => self.say(tr!("That key is one of those in your GnuPG.")),
                    Origin::System(path) => self.say(tr!("That key belongs to your system: {path}", path = shown(self.pc, &path))),
                    Origin::Near(path) => {
                        self.say(tr!(
                            "That key lay next to the download: {path}. Anybody can make a key with any name, so compare those characters with the ones on the maker's website.",
                            path = shown(self.pc, &path)
                        ));
                        return Some(Worth::Signed(by));
                    }
                }
                Some(if state == State::Good { Worth::Proven(by) } else { Worth::Signed(by) })
            }
        }
    }

    fn list(&mut self, list: &List) {
        let name = shown(self.pc, &list.path);
        let mut sums = list.sums.clone();
        let mut worth: Option<Worth> = None;
        match &list.signed {
            Signed::No => {}
            Signed::Odd => self.say(tr!("GnuPG can't make sense of the signature of {file}.", file = name)),
            Signed::By(paths) => {
                for path in paths {
                    let found = self.signature(path, &Of::File(&list.path));
                    let one = self.judge(found, &name);
                    worth = if one > worth { one } else { worth };
                }
                if self.wrong {
                    return; // what it says about the download doesn't matter then
                }
            }
            Signed::Inside => {
                // a copy, because GnuPG takes other files into account that lie next to a signature
                let Some(room) = self.room() else { return };
                let (copy, text) = (room.join("list"), room.join("text"));
                let there = content(&list.path, SMALL).filter(|content| around(content) == Signed::Inside);
                if there.and_then(|content| fs::write(&copy, content).ok()).is_none() {
                    return;
                }
                let found = self.signature(&copy, &Of::Text { text: &text, from: &list.path });
                worth = self.judge(found, &name);
                if self.wrong {
                    return;
                }
                if worth.is_some() {
                    // only what stands between the marks was signed
                    let signed = content(&text, SMALL).unwrap_or_default();
                    sums = self::sums(&String::from_utf8_lossy(&signed), &name_of(&list.path), &name_of(self.file));
                    if sums.is_empty() {
                        self.say(tr!("What was signed in {file} says nothing about the download.", file = name));
                        return self.found.push(Worth::Nothing);
                    }
                }
            }
        }
        if self.stopper.stopped() {
            return;
        }
        let weak = sums.first().is_some_and(|sum| sum.way.weak());
        if self.compare(&sums, &name) {
            if list.signed == Signed::No {
                self.say(tr!("That list isn't signed. So it is as good as the website that you got it from."));
            }
            self.found.push(if weak { Worth::Complete } else { worth.unwrap_or(Worth::Fits) });
        }
    }
}

/// What a signature is about.
enum Of<'a> {
    /// Another file.
    File(&'a Path),
    /// The text that it stands around. from: the file that the user knows.
    Text { text: &'a Path, from: &'a Path },
}
impl Of<'_> {
    /// Where the signature is, for the user.
    fn place<'b>(&'b self, signature: &'b Path) -> &'b Path {
        match self {
            Of::File(_) => signature,
            Of::Text { from, .. } => from,
        }
    }
}

/// GnuPG has found one text, and all signatures after it.
fn one_text(said: &[String]) -> bool {
    let words = || said.iter().filter_map(|line| line.trim().strip_prefix("[GNUPG:] ")).map(|line| line.split(' ').next().unwrap_or_default());
    let first = words().position(|word| word.ends_with("SIG"));
    let texts = || words().enumerate().filter(|(_, word)| *word == "PLAINTEXT");
    texts().count() == 1 && first.is_none_or(|first| texts().all(|(at, _)| at < first))
}

/// The user has keys of their own in GnuPG.
fn own_keys(pc: &Pc) -> bool {
    let home = pc.env_path("GNUPGHOME").unwrap_or_else(|| pc.home.join(".gnupg"));
    ["pubring.kbx", "pubring.gpg", "public-keys.d"].iter().any(|name| home.join(name).exists())
}

/// The keys that would be needed. None when there is already an answer.
fn missing(all: &[Signature]) -> Vec<[u8; 8]> {
    if all.iter().any(|one| !matches!(one.state, State::NoKey | State::Odd)) {
        return vec![];
    }
    let ids: HashSet<[u8; 8]> = all.iter().filter(|one| one.state == State::NoKey).filter_map(|one| key_id(&one.key)).collect();
    ids.into_iter().collect()
}

/// As people compare it: four characters and a space.
fn in_groups(key: &str) -> String {
    key.as_bytes().chunks(4).map(|four| String::from_utf8_lossy(four)).collect::<Vec<_>>().join(" ")
}

fn work(pc: &Pc, emit: &mut dyn Emit, stopper: &Stopper, file: &Path, typed: &[Sum]) -> Ended {
    let size = match file.metadata() {
        Ok(about) if about.is_file() => about.len(),
        _ => return Ended::with(ended::FAILED, tr!("The file isn't there any more")),
    };
    let Some(folder) = Private::new(pc) else { return Ended::with(ended::FAILED, tr!("There is no room for a folder of its own")) };
    let mut check = Check { pc, emit, stopper, file, known: HashMap::new(), folder, rooms: 0, found: vec![], wrong: false, open: None };
    if size > LONG {
        check.say(tr!("The file has {size}, so this can take a while.", size = human(size)));
    }
    let near = near(file);
    let name = shown(pc, file);
    for signature in &near.signatures {
        let found = check.signature(signature, &Of::File(file));
        let worth = check.judge(found, &name);
        check.found.extend(worth);
    }
    for list in &near.lists {
        if !stopper.stopped() {
            check.list(list);
        }
    }
    if near.left > 0 {
        check.say(trn!(
            "There are too many files in that folder: {n} more that could be a list of checksums wasn't looked at. Put the download and its list into a folder of their own.",
            "There are too many files in that folder: {n} more that could be lists of checksums weren't looked at. Put the download and its list into a folder of their own.",
            near.left
        ));
    }
    if !typed.is_empty() && !stopper.stopped() {
        check.typed(typed);
    }
    if !stopper.stopped() && near.lists.is_empty() && near.signatures.is_empty() && typed.is_empty() {
        if check.sum(Way::Sha256).is_none() {
            return ended::FAILED.into();
        }
        check.say(tr!("Compare these characters with the SHA-256 checksum on the maker's website."));
    }
    if stopper.stopped() {
        return ended::STOPPED.into();
    }
    if check.wrong {
        check.say(tr!("Don't open this file. Delete it, and download it again. If it still doesn't match, ask its maker."));
        return Ended::with(ended::FAILED, tr!("IT DOESN'T MATCH, don't open this file"));
    }
    // what lies next to the file mustn't make up for it: often it comes from the same place
    if let Some(why) = check.open {
        return Ended::with(ended::HELD, why);
    }
    let best = check.found.into_iter().reduce(|a, b| if b > a { b } else { a }).unwrap_or(Worth::Nothing);
    match best {
        Worth::Nothing => Ended::with(ended::HELD, tr!("Nothing could be compared")),
        Worth::Complete => Ended::with(ended::DONE, tr!("Complete, but that doesn't prove who made it")),
        Worth::Fits => Ended::with(ended::DONE, tr!("The checksum is right")),
        Worth::Signed(who) => Ended::with(ended::DONE, tr!("Signed with a key that says {who}, compare its characters", who)),
        Worth::Proven(who) => Ended::with(ended::DONE, tr!("Right, signed by {who}", who)),
    }
}

impl Check<'_> {
    fn typed(&mut self, typed: &[Sum]) {
        // the same length can be two kinds. Only if it is neither, it is wrong
        let mut unknown = None;
        for one in typed {
            let real = self.sum(one.way);
            if real.is_none() {
                unknown = Some(one.way);
            }
            if real.as_ref() == Some(&one.value) {
                self.say(tr!("The {kind} checksum is the one that you have pasted.", kind = one.way.name()));
                self.found.push(if one.way.weak() { Worth::Complete } else { Worth::Fits });
                return;
            }
        }
        if self.stopper.stopped() {
            return;
        }
        let file = self.file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let not_compared = || Some(tr!("The checksum that you have pasted couldn't be compared"));
        if let Some(way) = unknown {
            self.open = not_compared();
            return self.say(tr!("The {kind} checksum couldn't be worked out.", kind = way.name()));
        }
        if typed[0].guess {
            self.open = not_compared();
            return self.say(tr!(
                "What you have pasted doesn't fit as one checksum. If it is more than one, paste only the one of {file}.",
                file = printable(&file, 60)
            ));
        }
        let names = [Some(file.clone()), first_name(&file)];
        let about = typed[0].about.as_ref().filter(|name| is_name(name));
        let other = about.filter(|name| !names.iter().flatten().any(|own| name.rsplit('/').next() == Some(own)));
        if let Some(name) = other {
            self.open = Some(tr!("The checksum that you have pasted is for another file"));
            return self.say(tr!(
                "What you have pasted doesn't fit. It is about {name}, and this file is called {file}. Look for the line of this file. If it is the right line, then the file is wrong: don't open it.",
                name = printable(name, 60),
                file = printable(&file, 60)
            ));
        }
        self.wrong = true;
        self.say(tr!("The checksum that you have pasted is another one: {value}", value = typed[0].value));
    }
}

/// Only looks, so it isn't asked about.
pub fn check(pc: &Pc, file: &Path, typed: Vec<Sum>) -> Fix {
    let stopper = Stopper::default();
    let stop = Some(stopper.clone());
    let title = tr!("Check {file}", file = shown(pc, file));
    let file = file.to_path_buf();
    let job = Arc::new(move |pc: &Pc, emit: &mut dyn Emit| work(pc, emit, &stopper, &file, &typed));
    let fix = Fix::own("download-check", title, "", job);
    Fix { record: "tool".into(), group: String::new(), free: true, stop, closing: Closing::Stops, ..fix }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256, Sha512};
    use std::sync::Mutex;

    const MAKER: &str = "C3889FF9542F5000917FABF6CB0A728E8C01FE47";
    const GOOD: &str = "[GNUPG:] NEWSIG\ngpg: Signature made today\n[GNUPG:] GOODSIG CB0A728E8C01FE47 Maker One <maker@example.org>\n\
                        [GNUPG:] VALIDSIG AA889FF9542F5000917FABF6CB0A728E8C01FE47 2026-12-27 1 0 4 0 22 10 00 C3889FF9542F5000917FABF6CB0A728E8C01FE47\n";
    const BAD: &str = "[GNUPG:] NEWSIG\n[GNUPG:] BADSIG CB0A728E8C01FE47 Maker One <maker@example.org>\n[GNUPG:] FAILURE gpg-exit 33554433\n";
    const NO_KEY: &str = "[GNUPG:] NEWSIG\n[GNUPG:] ERRSIG CB0A728E8C01FE47 22 10 00 1798348475 9 C3889FF9542F5000917FABF6CB0A728E8C01FE47\n\
                          [GNUPG:] NO_PUBKEY CB0A728E8C01FE47\n";
    const LIST: &str = "SHA256SUMS";

    fn hex(bytes: impl AsRef<[u8]>) -> String {
        bytes.as_ref().iter().map(|b| format!("{b:02x}")).collect()
    }
    fn sha256(text: &str) -> String {
        hex(Sha256::digest(text))
    }

    /// A download with "hello" in it, and other files in its folder. gpg: what GnuPG says, first with the keys that are there and then with one that
    /// it was given. None: it isn't installed.
    struct Bench {
        pc: Pc,
        file: PathBuf,
        ran: Arc<Mutex<Vec<String>>>,
        _folder: tempfile::TempDir,
    }
    fn bench(near: &[(&str, &str)], gpg: Option<[&'static str; 2]>) -> Bench {
        let folder = tempfile::tempdir().unwrap();
        let ran = Arc::new(Mutex::new(vec![]));
        let hears = ran.clone();
        let pc = Pc::pretend(folder.path());
        for (name, content) in near.iter().chain(&[("app.iso", "hello")]) {
            pc.put(&format!("/home/alex/Downloads/{name}"), content);
        }
        let file = pc.home.join("Downloads/app.iso");
        assert!(file.exists(), "{}", file.display());
        let pc = pc.answers(move |cmd| {
            let read = |path: &str| fs::read(path).unwrap();
            match cmd {
                ["gpg"] => gpg.map(|_| (0, String::new())),
                ["gpg", rest @ ..] => {
                    let gpg = gpg?;
                    let mut ran = hears.lock().unwrap();
                    ran.push(rest.join(" "));
                    // a key is only there in the folder that it was put into
                    let home = |cmd: &str| cmd.split(' ').skip_while(|word| *word != "--homedir").nth(1).map(str::to_string);
                    let here = home(&rest.join(" "));
                    let given = here.is_some() && ran.iter().any(|cmd| cmd.contains("--import") && home(cmd) == here);
                    let mut start = "";
                    if let Some(at) = rest.iter().position(|word| *word == "--output") {
                        start = "[GNUPG:] PLAINTEXT 74 0\n";
                        let text = String::from_utf8(read(rest.last().unwrap())).unwrap();
                        let inside = text.split("\n\n").nth(1).and_then(|t| t.split("-----BEGIN PGP SIGNATURE").next()).unwrap();
                        fs::write(rest[at + 1], inside).unwrap();
                    }
                    Some((0, if rest.contains(&"--import") { "imported".into() } else { format!("{start}{}", gpg[usize::from(given)]) }))
                }
                ["sha256sum", path] => Some((0, format!("{}  {path}\n", hex(Sha256::digest(read(path)))))),
                ["sha512sum", path] => Some((0, format!("\\{}  {path}\n", hex(Sha512::digest(read(path)))))),
                ["md5sum", path] => Some((0, format!("5d41402abc4b2a76b9719d911017c592  {path}\n"))),
                ["b2sum", path] => Some((0, format!("{}  {path}\n", "b".repeat(128)))),
                _ => None,
            }
        });
        Bench { pc, file, ran, _folder: folder }
    }
    impl Bench {
        /// How it ended, and all that it said.
        fn check(&self, pasted: &str) -> (i32, String, String) {
            let mut said: Vec<String> = vec![];
            let pasted = if pasted.is_empty() { vec![] } else { one(typed(pasted, "app.iso")).unwrap() };
            let fix = check(&self.pc, &self.file, pasted);
            assert!(fix.free && !fix.root);
            let end = fix.job.unwrap()(&self.pc, &mut said);
            (end.code, end.words.unwrap_or_default(), said.join("\n"))
        }
    }

    fn one(pasted: Pasted) -> Option<Vec<Sum>> {
        if let Pasted::One(sums) = pasted { Some(sums) } else { None }
    }

    /// A key file with these eight bytes in it, as GnuPG writes it with letters.
    fn key_file(id: &str) -> String {
        let mut bytes = vec![0x98, 0x33, 4, 9, 9];
        bytes.extend(key_id(id).unwrap());
        bytes.extend([1, 2, 3]);
        format!("-----BEGIN PGP PUBLIC KEY BLOCK-----\nComment: x\n\n{}\n=abcd\n-----END PGP PUBLIC KEY BLOCK-----\n", base64::encode(&bytes))
    }
    const SIGNATURE: &str = "-----BEGIN PGP SIGNATURE-----\n\nabcd\n-----END PGP SIGNATURE-----\n";

    #[test]
    fn lists_in_all_their_forms() {
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        let one = |text: &str, list: &str| sums(text, list, "app.iso").into_iter().map(|s| (s.way, s.value)).collect::<Vec<_>>();
        let right = vec![(Way::Sha256, a.clone())];
        for text in [
            format!("{b}  other.iso\n{a}  app.iso\n"),
            format!("{b} *my-app.iso\n{} *./x/app.iso\r\n", a.to_uppercase()),
            format!("SHA256 (other.iso) = {b}\nSHA256 (app.iso) = {a}\n"),
            format!("SHA2-256(app.iso)= {a}\n"),
        ] {
            assert_eq!(one(&text, LIST), right, "{text}");
        }
        assert_eq!(one(&format!("{a}\n"), "app.iso.sha256"), right, "it only has one file");
        assert_eq!(one(&format!("{a}  -\n"), "app.iso.sha256"), right);
        assert!(one(&format!("{a}\n"), LIST).is_empty(), "nobody knows whose that is");
        assert_eq!(sums(&format!("{a}  app.iso\n"), LIST, "app (1).iso").len(), 1, "a browser has given it another name");
        assert_eq!(sums(&format!("{a}  app.tar.gz\n"), LIST, "app(2).tar.gz").len(), 1);
        for name in ["app (x).iso", "(1).iso", "app.iso", "app ().iso", "app 1).iso"] {
            assert_eq!(first_name(name), None, "{name}");
        }
        // more than one kind, the best one first
        let long = "c".repeat(128);
        let gentoo = format!("# BLAKE2B HASH\n{long}  app.iso\n# SHA512 HASH\n{long}  app.iso\n# WHIRLPOOL HASH\n{long}  app.iso\n");
        assert_eq!(one(&gentoo, "app.iso.DIGESTS").iter().map(|(way, _)| *way).collect::<Vec<_>>(), [Way::Blake2, Way::Sha512]);
        assert_eq!(one(&format!("{long}  app.iso"), "B2SUMS")[0].0, Way::Blake2);
        assert!(one(&format!("{a}  app.iso"), "SHA3-256SUMS").is_empty(), "no program here can make that");
        assert!(one(&format!("{}  app.iso\nSHA256 (app.iso) = {long}\n", "g".repeat(64)), LIST).is_empty());
    }

    #[test]
    fn what_somebody_pastes() {
        let a = "a1".repeat(32);
        let ways = |text: &str| one(typed(text, "x.iso")).map(|all| all.iter().map(|s| s.way).collect::<Vec<_>>());
        for text in [
            a.clone(),
            format!("  {}\n", a.to_uppercase()),
            format!("sha256:{a}"),
            format!("SHA-256: {a}"),
            format!("SHA256 (x.iso) = {a}"),
            format!("{a}  x.iso"),
            format!("{} {}\n{}", &a[..20], &a[20..40], &a[40..]),
        ] {
            let about = text.contains("x.iso").then(|| "x.iso".into());
            assert_eq!(one(typed(&text, "x.iso")).unwrap(), [Sum { way: Way::Sha256, value: a.clone(), guess: false, about }], "{text}");
        }
        assert_eq!(ways(&"0".repeat(32)), Some(vec![Way::Md5]));
        assert_eq!(ways(&"0".repeat(128)), Some(vec![Way::Sha512, Way::Blake2]), "both are that long");
        assert_eq!(ways(&format!("{}  x.iso", "0".repeat(128))), Some(vec![Way::Sha512, Way::Blake2]));
        assert_eq!(ways(&format!("BLAKE2b (x.iso) = {}", "0".repeat(128))), Some(vec![Way::Blake2]));
        assert_eq!(ways(&format!("blake2b {}", "0".repeat(128))), Some(vec![Way::Blake2]));
        for text in ["", "abc", "https://example.org", &format!("sha512:{a}"), &format!("{a}0"), &"g".repeat(64)] {
            assert_eq!(typed(text, "x.iso"), Pasted::Nothing, "{text}");
        }
    }

    /// The field has only one line, so the ends of the lines are spaces.
    #[test]
    fn a_whole_list_is_pasted() {
        let (a, b, c) = ("a".repeat(64), "b".repeat(64), "c".repeat(128));
        let md5 = "d".repeat(32);
        let right = Pasted::One(vec![Sum { way: Way::Sha256, value: b.clone(), guess: false, about: None }]);
        for text in [
            format!("{a}  desk.iso {b}  x.iso"),
            format!("{a} *desk.iso\n{b} *./x.iso\n"),
            format!("SHA256 (desk.iso) = {a} SHA256 (x.iso) = {b}"),
            format!("SHA256(desk.iso)= {a} SHA256(x.iso)= {b}"),
            format!("desk.iso {a} x.iso {b}"),
            format!("desk.iso: {a} x.iso: sha256:{b}"),
            format!("{md5}  x.iso {a}  desk.iso {b}  x.iso"),
        ] {
            assert_eq!(typed(&text, "x.iso"), right, "{text}");
            assert_eq!(typed(&text, "x (1).iso"), right, "a browser has given it another name: {text}");
            assert_eq!(typed(&text, "other.iso"), Pasted::Many, "{text}");
        }
        for text in [
            format!("SHA256: {a} SHA512: {c}"),
            format!("Checksums: {a} x.iso {b} desk.iso"),
            format!("{a} x.iso {b}"),
            format!("{a} x.iso {b} x.iso"),
        ] {
            assert_eq!(typed(&text, "x.iso"), Pasted::Many, "nobody can tell: {text}");
        }
        let guess = whole(&format!("{a}{b}")).into_iter().map(|sum| Sum { guess: true, ..sum }).collect();
        assert_eq!(typed(&format!("{a} {b}"), "x.iso"), Pasted::One(guess), "one long one in two lines");
        assert_eq!(typed(&format!("{md5} {a}"), "x.iso"), Pasted::Many, "nobody breaks one like that");
    }

    #[test]
    fn whose_list_is_it() {
        for list in ["app.sha256", "app.sha256.txt", "app-CHECKSUM", "app.SHA256SUM", "app.md5sum.asc", "app_sha-512.txt", "app.b2"] {
            assert!(only_about(list, "app"), "{list}");
        }
        for list in ["app-convert.sha256", "app-arm64.sha256", "apple.sha256", "app2.sha256", "SHA256SUMS", "other.sha256"] {
            assert!(!only_about(list, "app"), "{list}");
        }
        let sum = "a".repeat(64);
        assert_eq!((sums(&sum, "kubectl.sha256", "kubectl").len(), sums(&sum, "kubectl-convert.sha256", "kubectl").len()), (1, 0));
        // a comment that says nothing about the kind changes nothing
        let long = "c".repeat(128);
        assert_eq!(sums(&format!("# made on 2026-12-01\n{long}  app\n"), "B2SUMS", "app")[0].way, Way::Blake2);
        assert!(sums(&format!("# all files\n{sum}  app\n"), "SHA3-256SUMS", "app").is_empty());
        assert_eq!(sums(&format!("# SHA-512\n{long}  app\n"), "B2SUMS", "app")[0].way, Way::Sha512);
    }

    #[test]
    fn a_folder_full_of_files() {
        let names: Vec<String> = (0..MANY + 5).map(|n| format!("Resume {n}.pdf")).collect();
        let list = sha256("hello");
        let mut near: Vec<(&str, &str)> = names.iter().map(|name| (&name[..], "x")).collect();
        near.push(("app.iso.sha256", &list));
        let b = bench(&near, None);
        let (code, _, said) = b.check("");
        assert!(code == ended::DONE && said.contains("6 more that could be lists of checksums weren't looked at"), "{said}");
    }

    /// Nobody knows what the signature in such a file is about.
    #[test]
    fn a_list_with_something_else_in_it() {
        let line = format!("{}  app.iso\n", sha256("hello"));
        let signed = format!("-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA256\n\n{line}{SIGNATURE}");
        assert_eq!(around(signed.as_bytes()), Signed::Inside);
        for text in [
            format!("{SIGNATURE}{signed}"),
            format!("{signed}{signed}"),
            format!("{line}{signed}"),
            format!("{SIGNATURE}-----BEGIN PGP SIGNED MESSAGE-----\n{line}"),
        ] {
            let b = bench(&[("SHA256SUMS.asc", &text)], Some([GOOD, GOOD]));
            b.pc.put("/home/alex/.gnupg/pubring.kbx", "keys");
            let (_, words, said) = b.check("");
            assert_eq!(words, "The checksum is right", "{said}");
            assert!(said.contains("GnuPG can't make sense of the signature of ~/Downloads/SHA256SUMS.asc"), "{said}");
            assert!(b.ran.lock().unwrap().is_empty(), "it isn't even asked");
        }
        let lines = |said: &str| said.lines().map(String::from).collect::<Vec<_>>();
        assert!(one_text(&lines(&format!("[GNUPG:] PLAINTEXT 74 0\n{GOOD}"))));
        for said in [GOOD.to_string(), format!("{GOOD}[GNUPG:] PLAINTEXT 74 0\n"), format!("[GNUPG:] PLAINTEXT 74 0\n{GOOD}[GNUPG:] PLAINTEXT 74 0")]
        {
            assert!(!one_text(&lines(&said)), "{said}");
        }
    }

    /// A key that lay next to the download stays a stranger's, however many signatures there are.
    #[test]
    fn a_strangers_key_is_never_ones_own() {
        let list = format!("{}  app.iso\n", sha256("hello"));
        let key = key_file(MAKER);
        let near = [
            ("app.iso.asc", SIGNATURE),
            (LIST, &list),
            ("SHA256SUMS.asc", SIGNATURE),
            ("MD5SUMS", &list),
            ("MD5SUMS.sig", SIGNATURE),
            ("key.asc", &key),
        ];
        for own in [false, true] {
            let b = bench(&near, Some([NO_KEY, GOOD]));
            if own {
                b.pc.put("/home/alex/.gnupg/pubring.kbx", "keys");
            }
            let (_, words, said) = b.check("");
            assert!(words.starts_with("Signed with a key that says Maker One"), "{words}: {said}");
            assert_eq!(said.matches("That key lay next to the download: ~/Downloads/key.asc").count(), 3, "{said}");
            assert!(!said.contains("in your GnuPG") && !said.contains("belongs to your system"), "{said}");
        }
        // a key out of the signature itself
        let brought = ["[GNUPG:] IMPORT_OK 1 C3889FF9542F5000917FABF6CB0A728E8C01FE47\n[GNUPG:] GOODSIG CB0A728E8C01FE47 Maker One\n"; 2];
        let b = bench(&[("app.iso.asc", SIGNATURE)], Some(brought));
        b.pc.put("/home/alex/.gnupg/pubring.kbx", "keys");
        assert!(b.check("").1.starts_with("Signed with a key that says"));
    }

    #[test]
    fn a_file_that_only_names_the_key() {
        // the first two aren't the key, though its name is in them
        let key = key_file(MAKER);
        let b = bench(&[("app.iso.asc", SIGNATURE), ("a.key", &key), ("b.key", &key)], Some([NO_KEY, NO_KEY]));
        b.pc.put("/usr/share/keyrings/x.asc", &key);
        assert!(b.check("").2.contains("isn't on this PC"));
        let tried: Vec<String> =
            b.ran.lock().unwrap().iter().filter(|cmd| cmd.contains("--import")).map(|cmd| cmd.rsplit('/').next().unwrap().into()).collect();
        assert_eq!(tried, ["x.asc", "a.key", "b.key"]);
    }

    /// All signatures of a file are looked at, and one that is wrong counts most.
    #[test]
    fn two_signatures_next_to_it() {
        let b = bench(&[("app.iso.asc", SIGNATURE), ("app.iso.sig", SIGNATURE)], Some([GOOD, GOOD]));
        assert_eq!(near(&b.file).names(), ["app.iso.asc", "app.iso.sig"]);
    }

    #[test]
    fn a_program_that_is_missing() {
        let b = bench(&[(LIST, &format!("{}  app.iso\n", sha256("hello")))], None);
        let (_, words, said) = b.check(&"0".repeat(96));
        assert!(said.contains("The SHA-384 checksum couldn't be worked out."), "{said}");
        // the list can come from the same place as a wrong file
        assert_eq!(words, "The checksum that you have pasted couldn't be compared");
    }

    #[test]
    fn a_list_next_to_it() {
        let right = format!("{}  app.iso\n", sha256("hello"));
        let b = bench(&[(LIST, &right)], None);
        assert_eq!(near(&b.file).names(), [LIST]);
        let (code, words, said) = b.check("");
        assert_eq!((code, words.as_str()), (ended::DONE, "The checksum is right"));
        assert!(said.contains("is the same as in ~/Downloads/SHA256SUMS.") && said.contains("isn't signed"), "{said}");
        let b = bench(&[(LIST, &format!("{}  app.iso\n", sha256("other")))], None);
        let (code, words, said) = b.check("");
        assert_eq!((code, words.as_str()), (ended::FAILED, "IT DOESN'T MATCH, don't open this file"));
        assert!(said.contains(&sha256("other")) && said.contains("Delete it"), "{said}");
    }

    /// A column with two of them looks like a long one that a website has broken. It is no reason to throw away a good file.
    #[test]
    fn two_that_look_like_one() {
        let b = bench(&[], None);
        let (code, words, said) = b.check(&format!("{} {}", sha256("other"), sha256("hello")));
        assert_eq!((code, words.as_str()), (ended::HELD, "The checksum that you have pasted couldn't be compared"), "{said}");
        assert!(said.contains("doesn't fit as one checksum. If it is more than one, paste only the one of app.iso.") && !said.contains("Delete it"));
        let long = hex(Sha512::digest("hello"));
        let (code, words, _) = b.check(&format!("{}\n{}", &long[..64], &long[64..]));
        assert_eq!((code, words.as_str()), (ended::DONE, "The checksum is right"));
        let (code, ..) = b.check(&"a".repeat(128));
        assert_eq!(code, ended::FAILED);
        // a list that fits can come from the same place as a wrong file
        let b = bench(&[(LIST, &format!("{}  app.iso\n", sha256("hello")))], None);
        let other = hex(Sha512::digest("other"));
        assert_eq!(b.check(&format!("{}\n{}", &other[..64], &other[64..])).0, ended::HELD);
        assert_eq!(b.check(&format!("{}\n{}", &long[..64], &long[64..])).0, ended::DONE);
    }

    #[test]
    fn the_line_of_another_file() {
        let b = bench(&[], None);
        let (code, words, said) = b.check(&format!("{}  other.iso", sha256("other")));
        assert_eq!((code, words.as_str()), (ended::HELD, "The checksum that you have pasted is for another file"), "{said}");
        assert!(said.contains("It is about other.iso, and this file is called app.iso.") && !said.contains("Delete it"), "{said}");
        // people give their downloads other names
        assert_eq!(b.check(&format!("{}  other.iso", sha256("hello"))).0, ended::DONE);
        assert!(said.contains("then the file is wrong: don't open it."), "{said}");
        let other = sha256("other");
        // words of the website behind it make no other file of it
        let words = ["SHA-256", "Copy", "Copy to clipboard", "(SHA-256) app.img", "sha2.256"].map(|word| format!("{other} {word}"));
        for line in [format!("{other}  app.iso"), format!("SHA256 (./app.iso) = {other}")].into_iter().chain(words) {
            assert_eq!(b.check(&line).0, ended::FAILED, "{line}");
        }
    }

    #[test]
    fn weak_kinds_prove_little() {
        let b = bench(&[("MD5SUMS", "5d41402abc4b2a76b9719d911017c592  app.iso\n")], None);
        let (code, words, said) = b.check("");
        assert_eq!((code, words.as_str()), (ended::DONE, "Complete, but that doesn't prove who made it"));
        assert!(said.contains("MD5 only shows"), "{said}");
    }

    #[test]
    fn a_checksum_from_the_website() {
        let b = bench(&[], None);
        assert_eq!((near(&b.file), b.check(&sha256("hello")).0), (Near::default(), ended::DONE));
        assert_eq!(b.check(&hex(Sha512::digest("hello"))).1, "The checksum is right", "a name with a \\ before it");
        assert_eq!(b.check(&"b".repeat(128)).0, ended::DONE, "it isn't SHA-512, but BLAKE2");
        let (code, _, said) = b.check(&sha256("other"));
        assert!(code == ended::FAILED && said.contains("that you have pasted is another one"), "{said}");
        let (code, words, said) = b.check("");
        assert_eq!((code, words.as_str()), (ended::HELD, "Nothing could be compared"));
        assert!(said.contains("on the maker's website"), "{said}");
        // one that is wrong counts more than one that is right
        let b = bench(&[(LIST, &format!("{}  app.iso\n", sha256("hello")))], None);
        assert_eq!(b.check(&sha256("other")).0, ended::FAILED);
    }

    #[test]
    fn signed_with_a_key_that_was_here() {
        let list = format!("{}  app.iso\n", sha256("hello"));
        let b = bench(&[(LIST, &list), ("SHA256SUMS.gpg", SIGNATURE)], Some([GOOD, GOOD]));
        b.pc.put("/home/alex/.gnupg/pubring.kbx", "keys");
        assert_eq!(near(&b.file).names(), [LIST, "SHA256SUMS.gpg"]);
        let (code, words, said) = b.check("");
        assert_eq!((code, words.as_str()), (ended::DONE, "Right, signed by Maker One <maker@example.org>"));
        assert!(said.contains("C388 9FF9 542F 5000 917F ABF6 CB0A 728E 8C01 FE47") && said.contains("in your GnuPG"), "{said}");
        let ran = b.ran.lock().unwrap().join("\n");
        assert!(!ran.contains("--homedir") && ran.contains("--disable-dirmngr") && ran.contains("--no-auto-key-retrieve"), "{ran}");
    }

    #[test]
    fn a_key_of_the_system_or_one_next_to_the_download() {
        let near = [("app.iso.sig", SIGNATURE), ("maker.asc", &key_file(MAKER)), ("other.asc", &key_file("0000000000000001"))];
        let b = bench(&near, Some([NO_KEY, GOOD]));
        let (code, words, said) = b.check("");
        assert_eq!((code, words.as_str()), (ended::DONE, "Signed with a key that says Maker One <maker@example.org>, compare its characters"));
        assert!(said.contains("lay next to the download: ~/Downloads/maker.asc"), "{said}");
        let ran = b.ran.lock().unwrap().clone();
        assert!(ran.iter().all(|cmd| cmd.contains("--homedir")) && ran[1].ends_with("maker.asc"), "GnuPG makes no folder for keys: {ran:#?}");
        assert!(!ran.iter().any(|cmd| cmd.contains("--decrypt")), "nothing is unpacked: {ran:#?}");
        let folder = ran[0].split(' ').skip_while(|word| *word != "--homedir").nth(1).unwrap();
        assert!(!Path::new(folder).exists(), "it is gone again");

        let b = bench(&near, Some([NO_KEY, GOOD]));
        b.pc.put("/etc/pki/rpm-gpg/RPM-GPG-KEY-maker", key_file(MAKER));
        let (_, words, said) = b.check("");
        assert_eq!(words, "Right, signed by Maker One <maker@example.org>");
        assert!(said.contains("That key belongs to your system: ") && said.contains("/etc/pki/rpm-gpg/RPM-GPG-KEY-maker"), "{said}");
    }

    #[test]
    fn signatures_that_say_nothing() {
        let b = bench(&[("app.iso.sig", SIGNATURE)], Some([NO_KEY, NO_KEY]));
        let (code, _, said) = b.check("");
        assert!(code == ended::HELD && said.contains("Save the maker's key"), "{said}");
        let b = bench(&[("app.iso.sig", SIGNATURE)], None);
        assert!(b.check("").2.contains("GnuPG isn't installed"));
        let b = bench(&[("app.iso.sig", SIGNATURE)], Some(["gpg: no valid OpenPGP data found.\n[GNUPG:] NODATA 4\n"; 2]));
        assert!(b.check("").2.contains("GnuPG finds no signature"));
        // the checksum is still worth something
        let list = format!("{}  app.iso\n", sha256("hello"));
        let b = bench(&[(LIST, &list), ("SHA256SUMS.asc", SIGNATURE)], Some([NO_KEY, NO_KEY]));
        assert_eq!(b.check("").1, "The checksum is right");
    }

    #[test]
    fn a_wrong_signature_counts_most() {
        let list = format!("{}  app.iso\n", sha256("hello"));
        for said in [BAD, "[GNUPG:] REVKEYSIG CB0A728E8C01FE47 Maker One\n"] {
            let b = bench(&[(LIST, &list), ("SHA256SUMS.asc", SIGNATURE)], Some([said, said]));
            assert_eq!(b.check("").0, ended::FAILED, "{said}");
            assert_eq!(b.check(&sha256("hello")).0, ended::FAILED, "also when the checksum is right: {said}");
        }
        let b = bench(&[("app.iso.asc", SIGNATURE)], Some(["[GNUPG:] EXPKEYSIG CB0A728E8C01FE47 Maker One\n"; 2]));
        assert!(b.check("").2.contains("a time that is over"));
    }

    /// In a list that is signed around its text, only what stands inside counts.
    #[test]
    fn what_stands_outside_wasnt_signed() {
        let around = |inside: &str, after: &str| {
            format!(
                "-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA256\n\n{inside}\n-----BEGIN PGP SIGNATURE-----\n\nabcd\n-----END PGP SIGNATURE-----\n{after}"
            )
        };
        let line = |text: &str| format!("SHA256 (app.iso) = {}\n", sha256(text));
        let b = bench(&[("App-CHECKSUM", &around(&line("hello"), ""))], Some([GOOD, GOOD]));
        b.pc.put("/home/alex/.gnupg/pubring.kbx", "keys");
        assert_eq!(b.check("").1, "Right, signed by Maker One <maker@example.org>");
        let b = bench(&[("App-CHECKSUM", &around("nothing here", &line("hello")))], Some([GOOD, GOOD]));
        let (code, _, said) = b.check("");
        assert!(code == ended::HELD && said.contains("says nothing about the download"), "{said}");
    }

    #[test]
    fn several_signatures() {
        let all = signatures(&[NO_KEY, GOOD].concat().lines().map(String::from).collect::<Vec<_>>());
        assert_eq!(all.iter().map(|one| (one.state, one.key.as_str())).collect::<Vec<_>>(), [(State::NoKey, MAKER), (State::Good, MAKER)]);
        assert!(missing(&all).is_empty(), "one of them could be checked");
        assert_eq!(missing(&all[..1]), [[0xcb, 0x0a, 0x72, 0x8e, 0x8c, 0x01, 0xfe, 0x47]]);
        assert_eq!((key_id("12"), key_id("zz0A728E8C01FE47")), (None, None));
    }

    #[test]
    fn it_can_be_stopped_and_the_file_can_be_gone() {
        let b = bench(&[], None);
        let fix = check(&b.pc, &b.file, vec![]);
        fix.stop.as_ref().unwrap().stop();
        assert_eq!(fix.job.as_ref().unwrap()(&b.pc, &mut Vec::new()).code, ended::STOPPED);
        fs::remove_file(&b.file).unwrap();
        assert_eq!(b.check("").1, "The file isn't there any more");
    }
}
