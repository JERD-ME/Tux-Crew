// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! New apps from the sources of Flatpak and from Snap's store: looking for one, what is known about it, and installing it.
//!
//! The programs themselves do both. Only who made a Flatpak app isn't in their answers, so that is read from the catalogue that they have
//! downloaded for their search.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::sync::Arc;

use crew_base::sandboxes::{
    FLATPAK, SNAP, Sort, USUAL, add_flathub, ask_store, install_flatpak, is_channel, is_ref, is_remote, is_snap, replaced_by,
};
use flate2::read::MultiGzDecoder;

use crate::apps::Kind;
use crate::leftovers::is_app_id;
use crate::pc::{Pc, Stopper};
use crate::permissions::{self, Level};
use crate::step::{Fix, Job, ended, job};
use crate::text::printable;
use crate::{odd, tr};

/// Whoever asks here.
const PART: &[&str] = &["GET NEW APPS"];
/// The first search of a day downloads the whole catalogue.
const CATALOGUE: f64 = 180.0;
/// The store has to answer.
const ONLINE: f64 = 60.0;
/// Of each kind. Nobody reads more.
const MOST: usize = 150;
/// Words that are looked for.
const WORDS: usize = 5;
/// Letters of a name, and of a sentence.
const NAME: usize = 90;
const SENTENCE: usize = 300;
/// Bytes of a catalogue. Flathub's has 50 million.
const BIGGEST: u64 = 1 << 30;

/// A source of Flatpak apps that is turned on.
#[derive(Debug, Clone, PartialEq)]
pub struct Remote {
    pub name: String,
    /// What it calls itself. Anybody can take the name of another one, so its server stands there, too.
    pub title: String,
    /// Only for this account, and not for everyone.
    pub mine: bool,
    /// What comes from there has to be signed.
    pub checked: bool,
    /// It really is the server of Flathub.
    pub flathub: bool,
}

/// Who an app comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum Maker {
    /// The store has made sure that it is them.
    Checked(String),
    /// A name that anybody can give themselves.
    Named(String),
    /// The store looks at that, and hasn't for this one.
    Unchecked,
    /// The store says nothing about it.
    Unknown,
}

impl Maker {
    pub fn words(&self) -> String {
        match self {
            Maker::Checked(name) if name.is_empty() => tr!("Its maker, checked"),
            Maker::Checked(name) => tr!("{name}, checked", name),
            Maker::Named(name) => name.clone(),
            Maker::Unchecked => tr!("Not checked"),
            Maker::Unknown => String::new(),
        }
    }
}

/// An app that can be installed.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    /// `Flatpak` or `Snap`.
    pub kind: Kind,
    /// The Flatpak ID or the snap's name.
    pub key: String,
    pub name: String,
    pub about: String,
    pub version: String,
    /// Only of Flatpak apps.
    pub branch: String,
    /// Where it is from. More than one: once for everyone, and once for this account.
    pub remotes: Vec<Remote>,
    pub maker: Maker,
    /// It is installed already.
    pub there: bool,
    /// A Snap app without a sandbox.
    pub classic: bool,
}

/// What a search has found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shelf {
    pub offers: Vec<Offer>,
    /// Flatpak is here, but not Flathub.
    pub no_flathub: bool,
    /// Flathub is here, but turned off.
    pub flathub_off: bool,
    /// Flatpak has no source at all that is turned on.
    pub no_remote: bool,
    /// There was more than fits.
    pub cut: bool,
    /// What went wrong, and with which of them.
    pub problems: Vec<(Kind, String)>,
    /// The sources that were looked through.
    remotes: Vec<Remote>,
}

pub fn any(pc: &Pc) -> bool {
    pc.have("flatpak") || pc.have("snap")
}

// ---------- searching ----------------------------------------------------------------

/// The words that are looked for. None of them can be read as an option.
fn words(typed: &str) -> Vec<String> {
    let bare = |word: &str| word.trim_start_matches('-').to_string();
    printable(typed, SENTENCE).split(' ').map(bare).filter(|word| !word.is_empty()).take(WORDS).collect()
}

/// typed: what is looked for. Without it, only the sources are read.
pub fn search(pc: &Pc, typed: &str) -> Shelf {
    look(pc, typed, None)
}

/// The same offers, with what is installed and which sources there are by now. Snap's store isn't asked again.
pub fn again(pc: &Pc, typed: &str, before: Shelf) -> Shelf {
    look(pc, typed, Some(before))
}

fn look(pc: &Pc, typed: &str, before: Option<Shelf>) -> Shelf {
    let (words, mut shelf) = (words(typed), Shelf::default());
    if pc.have("flatpak") {
        shelf.remotes = remotes(pc, &mut shelf);
        if !shelf.remotes.is_empty() && !words.is_empty() {
            match &before {
                Some(before) if before.remotes == shelf.remotes => keep(before, Kind::Flatpak, &mut shelf),
                _ => flatpaks(pc, &words, &mut shelf),
            }
            let said = pc.run_for(30.0, ["flatpak", "list", "--app", "--columns=application,branch"]).1;
            let row = |line: &str| line.split_once('\t').map(|(id, branch)| (id.trim().to_string(), branch.trim().to_string()));
            let there: HashSet<(String, String)> = said.lines().filter_map(row).collect();
            for offer in shelf.offers.iter_mut() {
                offer.there = there.contains(&(offer.key.clone(), offer.branch.clone()));
            }
        }
    }
    if pc.have("snap") && !words.is_empty() {
        let first = shelf.offers.len();
        match &before {
            Some(before) => keep(before, Kind::Snap, &mut shelf),
            None => snaps(pc, &words.join(" "), &mut shelf),
        }
        if shelf.offers.len() > first {
            let said = pc.run_for(30.0, ["snap", "list"]).1;
            let there: HashSet<&str> = said.lines().skip(1).filter_map(|line| line.split_whitespace().next()).collect();
            for offer in &mut shelf.offers[first..] {
                offer.there = there.contains(&offer.key[..]);
            }
        }
    }
    shelf
}

/// Takes over what was found before.
fn keep(before: &Shelf, kind: Kind, shelf: &mut Shelf) {
    shelf.offers.extend(before.offers.iter().filter(|offer| offer.kind == kind).cloned());
    shelf.problems.extend(before.problems.iter().filter(|(of, _)| *of == kind).cloned());
    shelf.cut |= before.cut;
}

/// The server in an address, such as "registry.fedoraproject.org" in "oci+https://registry.fedoraproject.org". The address itself if there is none.
fn server(address: &str) -> String {
    let host = address.split_once("://").map(|(_, rest)| rest.split('/').next().unwrap_or_default()).filter(|host| !host.is_empty());
    printable(host.map_or(address, |host| host.rsplit('@').next().unwrap_or(host)), NAME)
}

fn remotes(pc: &Pc, shelf: &mut Shelf) -> Vec<Remote> {
    let cmd = ["flatpak", "remotes", "--show-disabled", "--columns=name,title,url,options"];
    let fits = |out: &str| out.is_empty() || out.contains('\t');
    let Some(said) = odd::ask(pc, PART, 30.0, &cmd, |out| fits(out).then(|| out.to_string())) else {
        shelf.problems.push((Kind::Flatpak, tr!("Flatpak doesn't say where its apps come from.")));
        return vec![];
    };
    let mut found = vec![];
    let (mut on, mut off) = (false, false);
    for line in said.lines() {
        let mut row = line.split('\t').map(str::trim);
        let [name, title, address, options] = [(); 4].map(|()| row.next().unwrap_or_default());
        let options: Vec<&str> = options.split(',').map(str::trim).collect();
        let mine = options.contains(&"user");
        // "system (games)" is another installation, which the admin helper doesn't know
        if !is_remote(name) || !(mine || options.contains(&"system")) {
            continue;
        }
        let is_on = !options.contains(&"disabled");
        let flathub = address.starts_with("https://dl.flathub.org/");
        // with that name it can be a copy on another server, and Flatpak doesn't add a second one
        if flathub && !address.contains("beta") || name == "flathub" {
            *(if is_on { &mut on } else { &mut off }) = true;
        }
        if is_on {
            let title = Some(printable(title, NAME)).filter(|title| !title.is_empty() && title != "-").unwrap_or_else(|| name.into());
            let title = if flathub { title } else { format!("{title} ({})", server(address)) };
            found.push(Remote { name: name.into(), title, mine, checked: !options.contains(&"no-gpg-verify"), flathub });
        }
    }
    (shelf.no_flathub, shelf.flathub_off, shelf.no_remote) = (!on && !off, !on && off, found.is_empty());
    found
}

/// An app of one source: its ID, its branch, and the name of the source.
type Place = (String, String, String);

/// What Flatpak has found for one word, in its order.
fn found_by_flatpak(pc: &Pc, word: &str, shelf: &mut Shelf) -> Vec<(Place, [String; 3])> {
    let said = pc.ask(CATALOGUE, &[], ["flatpak", "search", "--columns=name,description,application,version,branch,remotes", word]);
    let mut found = vec![];
    for line in said.out.lines() {
        let row: Vec<&str> = line.split('\t').map(str::trim).collect();
        let [name, about, id, version, branch, places] = row[..] else { continue };
        if is_app_id(id) {
            let texts = [name, about, version].map(String::from);
            found.extend(places.split(',').map(|from| ((id.into(), branch.into(), from.trim().into()), texts.clone())));
        }
    }
    if found.is_empty() && (said.code != 0 || !said.errors.trim().is_empty()) {
        let why = Some(printable(&said.errors, SENTENCE)).filter(|why| !why.is_empty()).unwrap_or_else(|| tr!("no answer"));
        let why = (Kind::Flatpak, tr!("Flatpak couldn't search: {why}", why));
        if !shelf.problems.contains(&why) {
            shelf.problems.push(why);
        }
    }
    found
}

/// Flatpak only knows single words, and it cuts the ends off those in its lists but not off the one that it is asked about: "image" finds nothing
/// there. So what it finds is put together with what the same lists have when they are read here. Its search also renews them.
fn flatpaks(pc: &Pc, words: &[String], shelf: &mut Shelf) {
    let told: Vec<Vec<(Place, [String; 3])>> = words.iter().map(|word| found_by_flatpak(pc, word, shelf)).collect();
    let starts: Vec<String> = words.iter().map(|word| start_of(word)).collect();
    let (mut found, mut seen, mut lists) = (vec![], HashSet::new(), false);
    for remote in &shelf.remotes {
        if !seen.insert(remote.name.clone()) {
            continue; // once for everyone, and once for this account
        }
        let here: Vec<Remote> = shelf.remotes.iter().filter(|r| r.name == remote.name).cloned().collect();
        let entries = here.iter().find_map(|remote| catalogue(pc, remote));
        lists |= entries.is_some();
        let entries = entries.unwrap_or_default();
        let checks = remote.flathub && entries.values().any(|entry| entry.maker.is_some());
        let at =
            |n: usize| told[n].iter().enumerate().filter(|(_, (place, _))| place.2 == remote.name).map(|(at, (place, texts))| (place, (at, texts)));
        let told: Vec<HashMap<&Place, (usize, &[String; 3])>> = (0..words.len()).map(|n| at(n).collect()).collect();
        let mut places: Vec<Place> = entries.keys().map(|(id, branch)| (id.clone(), branch.clone(), remote.name.clone())).collect();
        places.extend(told.iter().flat_map(|all| all.keys().map(|place| (*place).clone())));
        places.sort_unstable();
        places.dedup();
        for place in places {
            let entry = entries.get(&(place.0.clone(), place.1.clone()));
            if entry.is_some_and(|entry| !entry.is_app) {
                continue; // an addition to another app, which shows that by itself
            }
            let has = |n: usize| told[n].contains_key(&place) || entry.is_some_and(|entry| begins(&entry.words, &starts[n]));
            if !(0..words.len()).all(has) {
                continue;
            }
            let first = told.iter().find_map(|all| all.get(&place));
            let [name, about, version] = match (first, entry) {
                (Some((_, texts)), _) => (*texts).clone(),
                (None, Some(entry)) => [&entry.name, &entry.about, &entry.version].map(String::clone),
                _ => continue,
            };
            let maker = match entry {
                Some(Entry { maker: Some(maker), .. }) if remote.flathub => Maker::Checked(maker.clone()),
                Some(_) if checks => Maker::Unchecked,
                _ => Maker::Unknown,
            };
            let (id, branch, _) = place;
            let name = Some(printable(&name, NAME)).filter(|name| !name.is_empty()).unwrap_or_else(|| id.clone());
            // what is called so comes first, and then what Flatpak thinks fits best
            let named = starts.iter().all(|start| begins(&spoken(&name), start));
            let rank = (!named, first.map_or(usize::MAX, |(at, _)| *at), name.to_lowercase());
            let offer = Offer {
                kind: Kind::Flatpak,
                key: id,
                name,
                about: printable(&about, SENTENCE),
                version: printable(&version, NAME),
                branch,
                remotes: here.clone(),
                maker,
                there: false,
                classic: false,
            };
            found.push((rank, offer));
        }
    }
    if found.is_empty() && !lists && shelf.problems.is_empty() {
        shelf.problems.push((Kind::Flatpak, tr!("Flatpak has no list of apps yet, and couldn't load one. Is the PC online?")));
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    shelf.cut |= found.len() > MOST;
    shelf.offers.extend(found.into_iter().take(MOST).map(|(_, offer)| offer));
}

/// Its words in small letters, each with a space before it.
fn spoken(text: &str) -> String {
    text.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).map(|word| format!(" {}", word.to_lowercase())).collect()
}

/// spoken: does one of these words begin like this?
fn begins(spoken: &str, start: &str) -> bool {
    !start.is_empty() && spoken.contains(start)
}

/// How a word begins that means the same: "photos" and "photo", "libraries" and "library". "" for "c++", of which the signs are what matters:
/// only Flatpak itself can look for that.
fn start_of(word: &str) -> String {
    let signs = word.chars().any(|c| !c.is_alphanumeric());
    let word = spoken(word);
    if signs && word.chars().filter(|c| c.is_alphanumeric()).count() < 3 {
        return String::new();
    }
    let short = if word.len() > 6 { word.strip_suffix("ies").or_else(|| word.strip_suffix('y')) } else { None };
    let short = short.or_else(|| word.strip_suffix('s').filter(|rest| rest.len() > 4 && !rest.ends_with('s')));
    short.unwrap_or(&word).to_string()
}

/// What the catalogue of a source says about one app.
#[derive(Debug, Clone, Default, PartialEq)]
struct Entry {
    /// And not something that belongs to an app.
    is_app: bool,
    /// The source has made sure that this one is its maker. "" if it doesn't say who.
    maker: Option<String>,
    name: String,
    about: String,
    version: String,
    /// What it can be found with: its name, its ID, what it is and what its maker has added, as `spoken` makes it.
    words: String,
}

/// By ID and branch, as in "org.example.Draw" and "stable".
type Entries = HashMap<(String, String), Entry>;

/// None when it can't be read.
fn catalogue(pc: &Pc, remote: &Remote) -> Option<Entries> {
    let base = if remote.mine { permissions::user_dir(pc) } else { permissions::system_dir(pc) };
    let folder: PathBuf = base.join("appstream").join(&remote.name).join(std::env::consts::ARCH).join("active");
    let open = |name: &str| File::open(folder.join(name)).ok();
    match (open("appstream.xml"), open("appstream.xml.gz")) {
        (Some(file), _) => Some(entries(file)),
        (None, Some(file)) => Some(entries(MultiGzDecoder::new(file))),
        _ => None,
    }
}

/// The signs that can't stand in XML by themselves.
fn unescaped(text: &str) -> String {
    let mut all = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('&') {
        all.push_str(before);
        let sign = after.split_once(';').and_then(|(name, after)| {
            let number = |digits: &str, base| u32::from_str_radix(digits, base).ok().and_then(char::from_u32);
            let sign = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => match name.strip_prefix("#x") {
                    Some(digits) => number(digits, 16),
                    None => name.strip_prefix('#').and_then(|digits| number(digits, 10)),
                },
            };
            sign.map(|sign| (sign, after))
        });
        match sign {
            Some((sign, after)) => (all, rest) = (all + sign.encode_utf8(&mut [0; 4]), after),
            None => (all, rest) = (all + "&", after),
        }
    }
    all + rest
}

/// Each app in it is a dozen tags here among hundreds, so it isn't read as a whole.
fn entries(file: impl Read) -> Entries {
    let mut found = HashMap::new();
    let (mut entry, mut bundle, mut checked, mut maker, mut login) = (Entry::default(), None, false, String::new(), String::new());
    let mut of_its_maker = false;
    let mut tags = BufReader::new(file.take(BIGGEST));
    let mut bytes = vec![];
    // a tag, and what stands behind it up to the next one. There can be several in a line
    while tags.read_until(b'<', &mut bytes).is_ok_and(|n| n > 0) {
        let end = bytes.iter().position(|byte| *byte == b'>').unwrap_or(bytes.len());
        let (tag, rest) = bytes.split_at(end);
        let text = || unescaped(String::from_utf8_lossy(rest).trim_matches(['<', '>']).trim());
        // what is for another language has more in its tag
        match tag {
            b"name" if entry.name.is_empty() && !of_its_maker => entry.name = printable(&text(), NAME),
            b"summary" if entry.about.is_empty() => entry.about = printable(&text(), SENTENCE),
            b"keyword" => entry.words.push_str(&spoken(&text())),
            b"/developer" => of_its_maker = false,
            _ if tag.starts_with(b"developer") && !tag.ends_with(b"/") => {
                of_its_maker = tag != b"developer_name" && !tag.starts_with(b"developer_name ")
            }
            _ if tag.starts_with(b"release ") && entry.version.is_empty() => {
                let tag = String::from_utf8_lossy(tag);
                let version = tag.split_once("version=\"").and_then(|(_, rest)| rest.split_once('"')).map(|(version, _)| version);
                entry.version = printable(version.unwrap_or_default(), NAME);
            }
            _ => {}
        }
        if tag.starts_with(b"component ") || tag == b"component" {
            (entry, bundle, checked, maker, login) = (Entry::default(), None, false, String::new(), String::new());
            of_its_maker = false;
        } else if tag.starts_with(b"value key=\"flathub::verification::") {
            let key = &tag[b"value key=\"flathub::verification::".len()..];
            checked |= key.starts_with(b"verified\"") && text() == "true";
            if key.starts_with(b"website\"") || key.starts_with(b"login_name\"") {
                maker = printable(&text(), NAME);
            }
            if key.starts_with(b"login_provider\"") {
                login = printable(&text(), NAME); // where that name is from, such as github
            }
        } else if tag.starts_with(b"bundle ") {
            bundle = Some(text());
        } else if tag == b"/component"
            && let Some([kind, id, _, branch]) = bundle.take().as_deref().map(|name| name.split('/').collect::<Vec<_>>()).as_deref()
        {
            let who = if maker.is_empty() || login.is_empty() { std::mem::take(&mut maker) } else { format!("{maker} ({login})") };
            let mut entry = std::mem::take(&mut entry);
            entry.words.push_str(&spoken(&format!("{} {} {id}", entry.name, entry.about)));
            (entry.is_app, entry.maker) = (*kind == "app" && is_app_id(id), checked.then_some(who));
            found.insert((id.to_string(), branch.to_string()), entry);
        }
        bytes.clear();
    }
    found
}

/// "canonical**" is one that the store has checked, and "someone*" one that it has marked for good work. With a longer name, as in "Some One
/// (someone**)", the marks are inside.
fn publisher(said: &str) -> Maker {
    let (said, end) = said.strip_suffix(')').map_or((said, ""), |inside| (inside, ")"));
    let name = printable(&format!("{}{end}", said.trim_end_matches(['*', '\u{2713}', '\u{272a}'])), NAME);
    if said.ends_with("**") || said.ends_with('\u{2713}') { Maker::Checked(name) } else { Maker::Named(name) }
}

fn snaps(pc: &Pc, words: &str, shelf: &mut Shelf) {
    let said = pc.ask(ONLINE, &[], ["snap", "find", "--unicode=never", "--color=never", words]);
    let mut lines = said.out.lines();
    let head: Vec<&str> = lines.next().unwrap_or_default().split_whitespace().collect();
    if head != ["Name", "Version", "Publisher", "Notes", "Summary"] {
        // that there is nothing like it isn't a problem
        if said.code != 0 {
            shelf.problems.push((Kind::Snap, tr!("Snap's store couldn't be asked: {why}", why = printable(&said.errors, SENTENCE))));
        } else {
            odd::note(pc, PART, &["snap", "find"], &said.out, said.out.trim().is_empty());
        }
        return;
    }
    let mut count = 0;
    for line in lines {
        let mut row = line.split_whitespace();
        let (Some(name), Some(version), Some(who), Some(notes)) = (row.next(), row.next(), row.next(), row.next()) else { continue };
        if !is_snap(name) || name.contains('_') {
            continue;
        }
        if count == MOST {
            shelf.cut = true;
            return;
        }
        count += 1;
        shelf.offers.push(Offer {
            kind: Kind::Snap,
            key: name.into(),
            name: name.into(),
            about: printable(&row.collect::<Vec<_>>().join(" "), SENTENCE),
            version: printable(version, NAME),
            branch: String::new(),
            remotes: vec![],
            maker: publisher(who),
            there: false,
            classic: notes.split(',').any(|note| note == "classic"),
        });
    }
}

// ---------- one of them ----------------------------------------------------------------

impl Offer {
    /// Its page on the website of the store.
    pub fn page(&self) -> Option<String> {
        match self.kind {
            Kind::Snap => Some(format!("https://snapcraft.io/{}", self.key)),
            _ if self.remotes.iter().any(|r| r.flathub) => Some(format!("https://flathub.org/apps/{}", self.key)),
            _ => None,
        }
    }

    /// The name of the store.
    pub fn shop(&self) -> String {
        match self.kind {
            Kind::Snap => "Snap".into(),
            _ => self.remotes.first().map(|r| r.title.clone()).unwrap_or_default(),
        }
    }

    /// The step that installs it, with what the store says about it in the question. mine: only for this account, for a Flatpak app that can
    /// also be installed for everyone.
    pub fn install(&self, pc: &Pc, mine: bool) -> Result<Fix, String> {
        let (mut fix, note) = if self.kind == Kind::Snap { self.snap(pc)? } else { self.flatpak(pc, mine)? };
        fix.note = note.into_iter().filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n");
        (fix.record, fix.group) = ("tool".into(), String::new());
        Ok(fix)
    }

    fn title(&self) -> String {
        tr!("Install {name}", name = self.name)
    }

    fn flatpak(&self, pc: &Pc, mine: bool) -> Result<(Fix, Vec<String>), String> {
        let gone = || tr!("{name} isn't in this store any more.", name = self.name);
        let remote = self.remotes.iter().find(|r| r.mine == mine).or(self.remotes.first()).ok_or_else(gone)?;
        let place = if remote.mine { "--user" } else { "--system" };
        // all of it, or another branch or another kind of PC could be meant
        let app = format!("{}/{}/{}", self.key, std::env::consts::ARCH, self.branch);
        if !is_ref(&app) {
            return Err(gone());
        }
        let said = pc.ask(ONLINE, &[], ask_store(place, &remote.name, Sort::App, &app, None));
        if said.code != 0 {
            return Err(tr!("The store says nothing about {name}: {error}", name = self.name, error = printable(&said.errors, SENTENCE)));
        }
        if let Some(other) = replaced_by(&said.out) {
            let other = printable(&other, NAME);
            return Err(tr!("This store has {other} instead of {name} by now. Look for that one.", other, name = self.name));
        }
        // above the facts stands what the maker has written
        let facts = said.out.rfind(&format!("ID: {}\n", self.key)).map_or(&said.out[..], |at| &said.out[at..]);
        let fact = |key: &str| fact_in(facts, key);
        let asks = pc.ask(ONLINE, &[], ["flatpak", "remote-info", place, "--show-metadata", &remote.name, &format!("app/{app}")]);
        let mut note = vec![format!("  {}", self.about), self.facts(&fact("Version"), &fact("License"))];
        note.push(tr!("  Download: {download}, on the disk: {room}", download = fact("Download"), room = fact("Installed")));
        note.push(runtime(pc, place, &remote.name, &asks.out));
        // two sources can have the same name, one for everyone and one for this account, and only one of them be Flathub
        note.push(match if remote.flathub { &self.maker } else { &Maker::Unknown } {
            Maker::Checked(who) if !who.is_empty() => {
                tr!("{store} has made sure that it comes from its maker: {who}.", store = remote.title, who)
            }
            Maker::Checked(_) => tr!("{store} has made sure that it comes from its maker.", store = remote.title),
            Maker::Unchecked => tr!("{store} hasn't checked who put it there. It can be somebody else than its maker.", store = remote.title),
            Maker::Named(_) | Maker::Unknown => tr!("It comes from {store}.", store = remote.title),
        });
        let (high, normal): (Vec<_>, Vec<_>) = if asks.code == 0 { permissions::asked(pc, &asks.out) } else { None }
            .map(|all| all.into_iter().partition(|(level, _)| *level == Level::High))
            .unwrap_or_else(|| (vec![(Level::High, tr!("Not known"))], vec![]));
        let names = |all: Vec<(Level, String)>| all.into_iter().map(|(_, title)| title).collect::<Vec<_>>().join(", ");
        let nothing = high.is_empty() && normal.is_empty();
        if !high.is_empty() {
            note.push(tr!("Without asking, it can reach this, which is a lot: {names}.", names = names(high)));
        }
        if !normal.is_empty() {
            note.push(tr!("Without asking, it can also use: {names}.", names = names(normal)));
        }
        note.push(if nothing {
            tr!("It asks for none of the permissions that this app knows.")
        } else {
            tr!("Afterwards, you can take single permissions away on the page App permissions.")
        });
        let mut grave = false;
        let end = Some(fact("End-of-life")).filter(|end| !end.is_empty());
        if let Some(end) = end {
            grave = true;
            note.push(tr!("Nobody looks after it any more, so it gets no fixes against security holes: {end}", end));
        }
        if !remote.checked {
            grave = true;
            note.push(tr!("Its packages aren't checked. Whoever controls that server, or the way to it, controls this PC."));
        }
        note.push(if remote.mine { tr!("Only your account gets it.") } else { tr!("Everybody on this PC gets it.") });
        // the desktop learns about this folder when somebody signs in
        if !pc.env("XDG_DATA_DIRS").is_some_and(|all| all.contains("flatpak/exports/share")) {
            note.push(tr!("If it isn't in the menu of your desktop afterwards, sign out and in again."));
        }
        let fix = if remote.mine {
            let before = ask_store(place, &remote.name, Sort::App, &app, None);
            let fix = own("flatpak-install", self.title(), install_flatpak(place, &remote.name, Sort::App, &app));
            Fix { job: fix.job.map(|work| still_there(before, work)), ..fix }
        } else {
            by_admin(format!("{FLATPAK} install {} {app}", remote.name), self.title())
        };
        Ok((Fix { grave, ..fix }, note))
    }

    fn facts(&self, version: &str, licence: &str) -> String {
        let version = if version.is_empty() { &self.version } else { version };
        let all = [(tr!("Version"), version), (tr!("Licence"), licence)];
        let known = all.iter().filter(|(_, value)| !value.is_empty()).map(|(what, value)| format!("{what}: {value}"));
        Some(known.collect::<Vec<_>>().join(", ")).filter(|text| !text.is_empty()).map(|text| format!("  {text}")).unwrap_or_default()
    }

    fn snap(&self, pc: &Pc) -> Result<(Fix, Vec<String>), String> {
        let said = pc.ask(ONLINE, &[], ["snap", "info", "--unicode=never", "--color=never", &self.key]);
        if said.code != 0 {
            return Err(tr!("The store says nothing about {name}: {error}", name = self.name, error = printable(&said.errors, SENTENCE)));
        }
        let fact = |key: &str| {
            let of = |line: &str| line.split_once(':').filter(|(name, _)| *name == key).map(|(_, value)| printable(value, SENTENCE));
            said.out.lines().find_map(of).unwrap_or_default()
        };
        let all = versions(&said.out);
        let of = |risk: &str| all.iter().find(|one| one.channel.split('/').nth(1) == Some(risk));
        let one = ["stable", "candidate", "beta", "edge"].into_iter().find_map(of);
        let one = one.ok_or_else(|| tr!("{name} has no version for this PC.", name = self.name))?;
        let stable = one.channel.contains("/stable");
        if one.notes.contains(&"devmode") {
            return Err(tr!("{name} is only there for its developers so far. Snap doesn't keep such a version up to date.", name = self.name));
        }
        let classic = one.notes.contains(&"classic");
        let mut note =
            vec![format!("  {}", self.about), self.facts(one.version, Some(fact("license")).filter(|l| l != "unset").as_deref().unwrap_or(""))];
        note.push(if one.size.is_empty() { String::new() } else { tr!("  Download: {download}", download = one.size) });
        note.push(match publisher(&fact("publisher")) {
            Maker::Checked(who) => tr!("Snap's store has made sure that it comes from {who}.", who),
            Maker::Named(who) => tr!("It comes from somebody who is called {who} there. Snap's store hasn't checked who that is.", who),
            Maker::Unchecked | Maker::Unknown => String::new(),
        });
        if !stable {
            let risk = crate::sandboxes::risk(one.channel);
            note.push(tr!("There is no finished version yet. This one is from the channel {channel}: {risk}.", channel = one.channel, risk));
        }
        note.push(if classic {
            tr!("It runs without a sandbox, so it can reach everything that you can. Only install it if you trust who made it.")
        } else {
            tr!("It runs in a sandbox. Snap only says after the installation what it can reach: look at the page App permissions then.")
        });
        note.push(tr!("Everybody on this PC gets it, and Snap keeps it up to date by itself."));
        // without a name of a channel, Snap takes the finished version of the track that the maker has for everybody. It is the first one here
        let track = |channel: &str| channel.split('/').next().map(str::to_string);
        let usual = stable && channels(&said.out).next().and_then(|(channel, _)| track(channel)) == track(one.channel);
        let channel = if usual { USUAL } else { one.channel };
        let action = format!("{SNAP} install {} {channel} {}", self.key, if classic { "classic" } else { "strict" });
        Ok((Fix { grave: classic || !stable, ..by_admin(action, self.title()) }, note))
    }
}

/// A line like "  Download: 5.0 MB".
fn fact_in(said: &str, key: &str) -> String {
    let of = |line: &str| line.trim().split_once(':').filter(|(name, _)| *name == key).map(|(_, value)| printable(value, SENTENCE));
    said.lines().find_map(of).unwrap_or_default()
}

/// What an app needs besides itself is often much larger. data: its metadata, which names that.
fn runtime(pc: &Pc, place: &str, remote: &str, data: &str) -> String {
    let lines = data.lines().map(str::trim).skip_while(|line| *line != "[Application]").skip(1).take_while(|line| !line.starts_with('['));
    let name = lines.filter_map(|line| line.split_once('=')).find(|(key, _)| key.trim() == "runtime").map(|(_, name)| name.trim());
    let Some(name) = name.filter(|name| is_ref(name)) else { return String::new() };
    let whole = format!("runtime/{name}");
    let runtime = [0, 2].map(|n| name.split('/').nth(n).unwrap_or_default()).join(" ");
    // what is there for everybody is also there for one account, but not the other way round
    let here = if place == "--system" { vec!["flatpak", "info", place, "--show-ref", &whole] } else { vec!["flatpak", "info", "--show-ref", &whole] };
    if pc.run_for(30.0, here).0 == 0 {
        return tr!("  Runs on {runtime}, which is on this PC already", runtime);
    }
    let said = pc.ask(ONLINE, &[], ["flatpak", "remote-info", place, remote, &whole]);
    let facts = said.out.rfind("ID: ").map_or("", |at| &said.out[at..]);
    let [download, room] = ["Download", "Installed"].map(|key| fact_in(facts, key));
    if said.code != 0 || download.is_empty() {
        return tr!("  Runs on {runtime}, which comes with it. The store doesn't say how large that is", runtime);
    }
    tr!("  Runs on {runtime}, which comes with it: up to {download} more to download, on the disk: {room}", runtime, download, room)
}

/// A step of the admin helper that can be stopped while it runs.
fn by_admin(action: String, title: String) -> Fix {
    Fix { stop: Some(Stopper::default()), ..Fix::admin(action, title, "") }
}

/// A step that runs this with the user's own rights. It can be stopped.
fn own(id: &str, title: String, command: Vec<String>) -> Fix {
    let stopper = Stopper::default();
    let stop = Some(stopper.clone());
    let work = job(move |pc, emit| match pc.stream_with(&command, emit, None, &stopper) {
        _ if stopper.stopped() => ended::STOPPED,
        0 => ended::DONE,
        _ => ended::FAILED,
    });
    Fix { stop, ..Fix::own(id, title, "", work) }
}

/// The step that installs an app of which only the names are known, such as one from the list of another PC. app: its ID, the kind of processor and
/// its branch.
pub fn known(app: &str, name: &str, remote: &str, mine: bool) -> Fix {
    let title = tr!("Install {name}", name);
    let fix = if mine {
        let fix = own(&format!("flatpak-install {app}"), title, install_flatpak("--user", remote, Sort::App, app));
        Fix { job: fix.job.map(|work| still_there(ask_store("--user", remote, Sort::App, app, None), work)), ..fix }
    } else {
        by_admin(format!("{FLATPAK} install {remote} {app}"), title)
    };
    Fix { record: "tool".into(), ..fix }
}

/// The same for an app of Snap.
pub fn known_snap(name: &str, channel: &str, classic: bool) -> Fix {
    let action = format!("{SNAP} install {name} {channel} {}", if classic { "classic" } else { "strict" });
    Fix { record: "tool".into(), ..by_admin(action, tr!("Install {name}", name)) }
}

/// The store can have replaced the app since the user was asked. before: the question to the store.
fn still_there(before: Vec<String>, work: Job) -> Job {
    Arc::new(move |pc, emit| {
        let said = pc.ask(ONLINE, &[], &before);
        let why = match replaced_by(&said.out) {
            _ if said.code != 0 => tr!("Nothing was installed: the store doesn't say anything about it."),
            Some(other) => tr!("Nothing was installed: this store has {other} instead by now.", other = printable(&other, NAME)),
            None => return work(pc, emit),
        };
        emit.line(&why);
        ended::FAILED.into()
    })
}

/// Something that belongs to a Flatpak app and comes from the same store, such as a tool for the Steam in a sandbox. app: its ID, id and branch: of
/// the add-on, name: what people call it, about: what to say about it first.
pub fn add_on(pc: &Pc, app: &str, id: &str, branch: &str, name: &str, about: String) -> Result<Fix, String> {
    let from = |place: &str| {
        let (code, out) = pc.run_for(30.0, ["flatpak", "info", place, "--show-origin", app]);
        (code == 0).then(|| out.trim().to_string()).filter(|remote| is_remote(remote))
    };
    let found = ["--user", "--system"].into_iter().find_map(|place| Some((place, from(place)?)));
    let (place, remote) = found.ok_or_else(|| tr!("Flatpak doesn't say where {app} came from.", app))?;
    let one = format!("{id}/{}/{branch}", std::env::consts::ARCH);
    if pc.run_for(30.0, ["flatpak", "info", "--show-ref", &format!("runtime/{one}")]).0 == 0 {
        return Err(tr!("{name} is here already. It gets its updates together with your Flatpak apps.", name));
    }
    let before = ask_store(place, &remote, Sort::AddOn, &one, None);
    let said = pc.ask(ONLINE, &[], &before);
    if said.code != 0 {
        return Err(tr!("The store says nothing about {name}: {error}", name, error = printable(&said.errors, SENTENCE)));
    }
    if let Some(other) = replaced_by(&said.out) {
        return Err(tr!("This store has {other} instead of {name} by now. Look for that one.", other = printable(&other, NAME), name));
    }
    let facts = said.out.rfind(&format!("ID: {id}\n")).map_or(&said.out[..], |at| &said.out[at..]);
    let title = tr!("Install {name}", name);
    let fix = if place == "--user" {
        let fix = own("flatpak-add-on", title, install_flatpak(place, &remote, Sort::AddOn, &one));
        Fix { job: fix.job.map(|work| still_there(before, work)), ..fix }
    } else {
        by_admin(format!("{FLATPAK} add-on {remote} {one}"), title)
    };
    let note = [
        about,
        tr!("It comes from {store}, as {id}.", store = remote, id),
        tr!("  Download: {download}, on the disk: {room}", download = fact_in(facts, "Download"), room = fact_in(facts, "Installed")),
        if place == "--user" { tr!("Only your account gets it.") } else { tr!("Everybody on this PC gets it.") },
    ];
    let note = note.into_iter().filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n");
    Ok(Fix { note, record: "tool".into(), group: String::new(), ..fix })
}

/// Makes Flathub a source. mine: only for this account.
pub fn flathub(mine: bool) -> Fix {
    let title = tr!("Add Flathub");
    let fix = if mine { own("flatpak-flathub", title, add_flathub("--user")) } else { Fix::admin(format!("{FLATPAK} flathub"), title, "") };
    let note = [
        tr!("Flathub is the largest store for Flatpak apps. Its address is https://flathub.org."),
        tr!(
            "Many apps there come from their makers, and many from volunteers. Whoever runs it can bring updates of what you install from there onto this PC."
        ),
        if mine { tr!("Only your account gets it.") } else { tr!("Everybody on this PC gets it.") },
        tr!("You can remove it again on the page Software sources."),
    ];
    Fix { note: note.join("\n"), record: "tool".into(), group: String::new(), ..fix }
}

/// One line of the channels that "snap info" lists.
#[derive(Debug, PartialEq)]
struct Version<'a> {
    channel: &'a str,
    version: &'a str,
    size: &'a str,
    notes: Vec<&'a str>,
}

/// All channels, and what stands behind each.
fn channels(said: &str) -> impl Iterator<Item = (&str, &str)> {
    let below = said.lines().skip_while(|line| line.trim_end() != "channels:").skip(1).take_while(|line| line.starts_with(' '));
    below.filter_map(|line| line.trim().split_once(':')).filter(|(channel, _)| is_channel(channel))
}

/// Those that have a version of their own. "^" says that a channel has the same as the one above.
fn versions(said: &str) -> Vec<Version<'_>> {
    let row = channels(said).map(|(channel, rest)| (channel, rest.split_whitespace().collect::<Vec<_>>()));
    row.filter_map(|(channel, row)| {
        let [version, _, _, size, notes] = row[..] else { return None };
        Some(Version { channel, version, size, notes: notes.split(',').collect() })
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::Mutex;

    use flate2::Compression;
    use flate2::write::GzEncoder;

    const ON: &str = "flathub\tFlathub\thttps://dl.flathub.org/repo/\tsystem";
    const HEAD: &str = "Name  Version  Publisher  Notes  Summary\n";
    const DRAW: &str = "Draw\tDraw \x1b pictures\torg.example.Draw\t2.1\tstable\tflathub\n";
    const PAINT: &str = "Paint\tPaint a photo\torg.example.Paint\t\tstable\tflathub\n";
    const PLUGIN: &str = "Brushes\tMore brushes\torg.example.Draw.Brushes\t1\tstable\tflathub\n";
    const INFO: &str = "\nDraw - Draw pictures\n\n        ID: org.example.Draw\n       Ref: app/org.example.Draw/x86_64/stable\n   Version: 2.1\n   \
                        License: GPL-3.0-or-later\n  Download: 5.0 MB\n Installed: 12.0 MB\n   Runtime: org.gnome.Platform/x86_64/49\n";
    const SNAP: &str = "name:      todo\nsummary:   Lists\npublisher: Some One\nlicense:   MIT\ndescription: |\n  channels: none\nchannels:\n  \
                        latest/stable:    5.1 2026-01-02 (7) 20MB -\n  latest/candidate: ^\n  latest/edge:      5.2 2026-02-02 (8) 21MB classic\n  \
                        5/stable:         --\n";

    /// One app as Flathub's catalogue has it, where one begins in the line in which another one ends: how its bundle is called, and what the store
    /// says about its maker.
    fn component(bundle: &str, check: &str) -> String {
        format!(
            "<component type=\"desktop-application\">\n    <name xml:lang=\"ab\">x</name>\n  <custom>{check}  </custom>\n    \
             <bundle type=\"flatpak\" runtime=\"a/b/c\">{bundle}</bundle>\n  </component>"
        )
    }

    fn checked(who: &str) -> String {
        format!(
            "      <value key=\"flathub::verification::verified\">true</value>\n      <value key=\"flathub::verification::website\">{who}</value>\n"
        )
    }

    /// Answers each command that begins with these words. It keeps all that it was asked.
    fn bench(answers: &[(&str, i32, &str)], errors: &'static str) -> (Pc, Arc<Mutex<Vec<String>>>, tempfile::TempDir) {
        let folder = tempfile::tempdir().unwrap();
        let asked = Arc::new(Mutex::new(vec![]));
        let hears = asked.clone();
        let answers: Vec<(String, i32, String)> = answers.iter().map(|(cmd, code, out)| (cmd.to_string(), *code, out.to_string())).collect();
        let pc = Pc::pretend(folder.path()).errors(move |_| errors.into()).answers(move |cmd| {
            let whole = cmd.join(" ");
            hears.lock().unwrap().push(whole.clone());
            let fits = |words: &str| whole == words || whole.starts_with(&format!("{words} ")) || whole.ends_with(&format!(" {words}"));
            answers.iter().find(|(words, ..)| fits(words)).map(|(_, code, out)| (*code, out.clone()))
        });
        (pc, asked, folder)
    }

    fn catalogue_of(pc: &Pc, text: &str) {
        let folder = pc.path("/var/lib/flatpak/appstream/flathub").join(std::env::consts::ARCH).join("active");
        std::fs::create_dir_all(&folder).unwrap();
        let mut packed = GzEncoder::new(File::create(folder.join("appstream.xml.gz")).unwrap(), Compression::fast());
        packed.write_all(text.as_bytes()).unwrap();
        packed.finish().unwrap();
    }

    fn draw(maker: Maker) -> Offer {
        let remote = |mine| Remote { name: "flathub".into(), title: "Flathub".into(), mine, checked: true, flathub: true };
        Offer {
            kind: Kind::Flatpak,
            key: "org.example.Draw".into(),
            name: "Draw".into(),
            about: "Draw pictures".into(),
            version: "2.0".into(),
            branch: "stable".into(),
            remotes: vec![remote(false), remote(true)],
            maker,
            there: false,
            classic: false,
        }
    }

    fn app(branch: &str) -> String {
        format!("org.example.Draw/{}/{branch}", std::env::consts::ARCH)
    }

    fn todo() -> Offer {
        Offer { kind: Kind::Snap, key: "todo".into(), name: "todo".into(), remotes: vec![], branch: String::new(), ..draw(Maker::Unknown) }
    }

    #[test]
    fn words_are_never_options() {
        assert_eq!(words("  photo   --user -editor - a\nb"), ["photo", "user", "editor", "a", "b"]);
        assert_eq!(words("1 2 3 4 5 6").len(), WORDS);
        assert!(words(" -- ").is_empty());
    }

    #[test]
    fn what_has_all_words_is_found_with_its_maker() {
        let list = format!("{DRAW}{PAINT}{PLUGIN}");
        let answers = [
            ("flatpak remotes", 0, ON),
            ("picture", 0, list.as_str()),
            ("draw", 0, &format!("{DRAW}{PLUGIN}")),
            ("flatpak list", 0, "org.example.Draw\tstable\n"),
            ("flatpak", 0, ""),
        ];
        let (pc, asked, _folder) = bench(&answers, "");
        let all = [
            component("app/org.example.Draw/x86_64/stable", &checked("example.org")),
            component("app/org.example.Paint/x86_64/stable", "      <value key=\"flathub::verification::verified\">false</value>\n"),
            component("runtime/org.example.Draw.Brushes/x86_64/stable", ""),
        ];
        catalogue_of(&pc, &format!("<components>\n{}</components>\n", all.concat()));
        let both = search(&pc, "picture draw");
        assert_eq!((both.offers.len(), &both.offers[0].maker, both.offers[0].there), (1, &Maker::Checked("example.org".into()), true));
        assert_eq!((both.offers[0].about.as_str(), both.offers[0].shop().as_str()), ("Draw pictures", "Flathub"), "no control characters");
        assert_eq!(both.offers[0].page().as_deref(), Some("https://flathub.org/apps/org.example.Draw"));
        let one = search(&pc, "picture");
        let shown: Vec<_> = one.offers.iter().map(|o| (o.name.as_str(), o.maker.words())).collect();
        assert_eq!(shown, [("Draw", "example.org, checked".into()), ("Paint", "Not checked".into())], "what belongs to an app isn't one");
        assert_eq!((one.no_flathub, one.flathub_off, one.no_remote, one.cut, one.problems.len()), (false, false, false, false, 0));
        let before = asked.lock().unwrap().len();
        assert_eq!(search(&pc, "").offers.len(), 0);
        assert_eq!(asked.lock().unwrap()[before..].iter().filter(|cmd| cmd.contains("search")).count(), 0, "nothing to look for");
    }

    #[test]
    fn who_puts_a_snap_there() {
        let checked = |name: &str| Maker::Checked(name.into());
        assert_eq!(
            (publisher("canonical**"), publisher("Visual Studio Code (vscode**)")),
            (checked("canonical"), checked("Visual Studio Code (vscode)"))
        );
        assert_eq!(publisher("Canonical\u{2713}"), checked("Canonical"));
        for (said, name) in
            [("someone", "someone"), ("snapcrafters*", "snapcrafters"), ("Ken One (ken*)", "Ken One (ken)"), ("Some One (one)", "Some One (one)")]
        {
            assert_eq!(publisher(said), Maker::Named(name.into()), "{said}");
        }
    }

    #[test]
    fn a_maker_who_has_shown_who_they_are_somewhere_else() {
        let value = |key: &str, text: &str| format!("      <value key=\"flathub::verification::{key}\">{text}</value>\n");
        let login = [value("verified", "true"), value("login_name", "maker1"), value("login_provider", "gitlab")].concat();
        let list = component("app/a.b.C/x86_64/stable", &login) + &component("app/a.b.D/x86_64/beta", &value("verified", "true"));
        let all = entries(list.as_bytes());
        let who = |app: &str, branch: &str| all[&(app.to_string(), branch.to_string())].maker.as_deref();
        assert_eq!((who("a.b.C", "stable"), who("a.b.D", "beta")), (Some("maker1 (gitlab)"), Some("")));
    }

    #[test]
    fn nothing_is_said_about_the_maker_without_a_catalogue() {
        let (pc, ..) = bench(&[("flatpak remotes", 0, ON), ("flatpak search", 0, DRAW), ("flatpak", 0, "")], "");
        assert_eq!(search(&pc, "draw").offers[0].maker, Maker::Unknown);
    }

    #[test]
    fn the_sources() {
        let of = |remotes: &str| {
            let (pc, ..) = bench(&[("flatpak remotes", 0, remotes), ("flatpak", 0, "")], "");
            let shelf = search(&pc, "");
            (shelf.no_flathub, shelf.flathub_off, shelf.no_remote)
        };
        assert_eq!(of(""), (true, false, true));
        assert_eq!(of(ON), (false, false, false));
        assert_eq!(of(&format!("{ON},disabled")), (false, true, true));
        assert_eq!(of("fedora\tFedora\toci+https://registry.fedoraproject.org\tsystem,oci"), (true, false, false));
        assert_eq!(of("beta\tFlathub beta\thttps://dl.flathub.org/beta-repo/\tuser"), (true, false, false));
        assert_eq!(of(&ON.replace("system", "system (games)")), (true, false, true), "the admin helper doesn't know that installation");
        let twice = format!("{ON}\n{}", ON.replace("system", "user,no-gpg-verify"));
        let (pc, ..) = bench(&[("flatpak remotes", 0, &twice), ("flatpak search", 0, DRAW), ("flatpak", 0, "")], "");
        let offer = &search(&pc, "draw").offers[0];
        assert_eq!(offer.remotes.iter().map(|r| (r.mine, r.checked)).collect::<Vec<_>>(), [(false, true), (true, false)]);
    }

    #[test]
    fn what_goes_wrong_is_told() {
        let (pc, ..) =
            bench(&[("flatpak remotes", 0, ON), ("flatpak search", 1, ""), ("snap find", 1, ""), ("flatpak", 0, ""), ("snap", 0, "")], "no\nnet");
        let shelf = search(&pc, "draw");
        let problems: Vec<&str> = shelf.problems.iter().map(|(_, problem)| &problem[..]).collect();
        assert_eq!(problems, ["Flatpak couldn't search: no net", "Snap's store couldn't be asked: no net"]);
        assert!(shelf.offers.is_empty());
        // that there is nothing isn't a problem, and each says it in another way
        let (pc, ..) = bench(&[("flatpak remotes", 0, ON), ("flatpak search", 0, "No matches found\n"), ("flatpak", 0, ""), ("snap", 0, "")], "");
        catalogue_of(&pc, "<components></components>");
        assert_eq!(search(&pc, "draw").problems, []);
        // but without a list, nobody knows whether there is something
        let (pc, ..) = bench(&[("flatpak remotes", 0, ON), ("flatpak search", 0, "No matches found\n"), ("flatpak", 0, "")], "");
        assert!(search(&pc, "draw").problems[0].1.starts_with("Flatpak has no list of apps yet"));
    }

    /// Flatpak itself finds nothing for "image", because it only has "imag" in its lists.
    #[test]
    fn ordinary_words_are_found() {
        let (pc, ..) = bench(&[("flatpak remotes", 0, ON), ("search", 0, ""), ("brush", 0, DRAW), ("flatpak", 0, "")], "");
        let one = |id: &str, name: &str, about: &str, more: &str| {
            format!(
                "<component type=\"desktop-application\">\n<id>{id}</id>\n<name>{name}</name><name xml:lang=\"de\">Anders</name>\n<summary>{about}</summary>\
                 <developer id=\"x\"><name>Photos Company</name></developer>{more}<releases><release type=\"stable\" version=\"3.2\" timestamp=\"1\"/>\
                 <release version=\"3.1\"/></releases><bundle type=\"flatpak\">app/{id}/x86_64/stable</bundle></component>"
            )
        };
        let list = [
            one("org.example.Draw", "Draw", "Draw pictures", ""),
            one(
                "org.example.Loupe",
                "Loupe",
                "View &amp; crop images",
                "<keywords><keyword>picture</keyword><keyword xml:lang=\"de\">Bild</keyword></keywords>",
            ),
            one("org.example.ImageThing", "Image Thing", "Cleans libraries", ""),
        ];
        catalogue_of(&pc, &format!("<components>\n{}</components>\n", list.concat()));
        let names = |words: &str| search(&pc, words).offers.into_iter().map(|offer| offer.name).collect::<Vec<_>>();
        assert_eq!(names("image"), ["Image Thing", "Loupe"], "those that are called so come first");
        assert_eq!((names("pictures"), names("IMAGES crop")), (vec!["Draw".to_string(), "Loupe".into()], vec!["Loupe".to_string()]));
        assert_eq!(names("library"), ["Image Thing"]);
        assert_eq!(names("brush pictures"), ["Draw"], "one word is from Flatpak, the other from the list");
        assert_eq!((names("photos").len(), names("anders").len()), (0, 0), "neither the maker nor another language");
        let loupe = &search(&pc, "crop").offers[0];
        assert_eq!((loupe.about.as_str(), loupe.version.as_str(), &loupe.maker), ("View & crop images", "3.2", &Maker::Unknown));
        assert_eq!(unescaped("a &lt;b&gt; &#39;c&#x27; &quot;d&quot; &apos;e&apos; & f &nope; &"), "a <b> 'c' \"d\" 'e' & f &nope; &");
        for (word, start) in
            [("photos", " photo"), ("libraries", " librar"), ("library", " librar"), ("glass", " glass"), ("gas", " gas"), ("Draw", " draw")]
        {
            assert_eq!(start_of(word), start);
        }
        // the signs are what matters in these
        assert_eq!(["c++", "c#", ".net", "g++"].map(start_of), ["", "", " net", ""]);
    }

    /// Anybody can call their own server "Flathub", and put marks into its lists.
    #[test]
    fn another_server_with_a_known_name() {
        let shop = "shop\tFlathub\thttps://user:pw@shop.example/repo\tsystem";
        let (pc, ..) = bench(&[("flatpak remotes", 0, shop), ("flatpak search", 0, &DRAW.replace("flathub", "shop")), ("flatpak", 0, "")], "");
        let folder = pc.path("/var/lib/flatpak/appstream/shop").join(std::env::consts::ARCH).join("active");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("appstream.xml"), component("app/org.example.Draw/x86_64/stable", &checked("mozilla.org"))).unwrap();
        let shelf = search(&pc, "draw");
        let offer = &shelf.offers[0];
        assert_eq!((offer.shop().as_str(), &offer.maker, offer.page()), ("Flathub (shop.example)", &Maker::Unknown, None));
        assert!(shelf.no_flathub);
        // a copy of Flathub under its own name can't be added a second time
        let copy = "flathub\tFlathub\thttps://mirror.example/flathub\tsystem";
        let (pc, ..) = bench(&[("flatpak remotes", 0, copy), ("flatpak", 0, "")], "");
        assert!(!search(&pc, "").no_flathub);
        assert_eq!(
            (server("oci+https://registry.fedoraproject.org"), server("file:///srv/apps")),
            ("registry.fedoraproject.org".into(), "file:///srv/apps".into())
        );
    }

    #[test]
    fn what_was_found_is_kept() {
        let found = format!("{HEAD}todo  5.1  someone  -  A list\n");
        let answers = [
            ("flatpak remotes", 0, ON),
            ("flatpak search", 0, DRAW),
            ("snap find", 0, found.as_str()),
            ("flatpak list", 0, "org.example.Draw\tstable\n"),
            ("snap list", 0, "Name\ntodo 5.1\n"),
            ("flatpak", 0, ""),
            ("snap", 0, ""),
        ];
        let (pc, asked, _folder) = bench(&answers, "");
        let mut first = search(&pc, "draw");
        first.offers.iter_mut().for_each(|offer| offer.there = false);
        let searches = || asked.lock().unwrap().iter().filter(|cmd| cmd.contains(" search ") || cmd.contains(" find ")).count();
        assert_eq!(searches(), 2);
        let second = again(&pc, "draw", first.clone());
        assert_eq!((second.offers.len(), second.offers.iter().all(|offer| offer.there), searches()), (2, true, 2));
        first.remotes.clear(); // the source is new
        assert_eq!((again(&pc, "draw", first).offers.len(), searches()), (2, 3), "only Flatpak looks again, on this PC");
    }

    #[test]
    fn snaps_are_found() {
        let found = format!(
            "{HEAD}todo  5.1  someone  -  A list of things\ncode  1.9  microsoft**  classic  Write code\n--evil  1  x  -  no\ngood  1  best*  -  Liked\n"
        );
        let (pc, asked, _folder) = bench(&[("snap find", 0, &found), ("snap list", 0, "Name Version\ncode 1.9\n"), ("snap", 0, "")], "");
        let shelf = search(&pc, "to do");
        let of = |o: &Offer| (o.key.clone(), o.maker.clone(), o.classic, o.there, o.about.clone());
        assert_eq!(
            shelf.offers.iter().map(of).collect::<Vec<_>>(),
            [
                ("todo".into(), Maker::Named("someone".into()), false, false, "A list of things".into()),
                ("code".into(), Maker::Checked("microsoft".into()), true, true, "Write code".into()),
                ("good".into(), Maker::Named("best".into()), false, false, "Liked".into()),
            ]
        );
        assert!(asked.lock().unwrap().contains(&"snap find --unicode=never --color=never to do".into()));
        assert_eq!(shelf.offers[0].page().as_deref(), Some("https://snapcraft.io/todo"));
        assert!(!shelf.no_flathub, "Flatpak isn't here at all");
    }

    #[test]
    fn no_endless_lists() {
        let found = HEAD.to_string() + &(0..200).map(|n| format!("app{n}  1  x  -  One\n")).collect::<String>();
        let (pc, ..) = bench(&[("snap find", 0, &found), ("snap", 0, "")], "");
        let shelf = search(&pc, "app");
        assert_eq!((shelf.offers.len(), shelf.cut), (MOST, true));
    }

    #[test]
    fn the_question_before_a_flatpak_app() {
        let data = "[Application]\nname=org.example.Draw\nruntime=org.gnome.Platform/x86_64/49\n\n[Context]\nshared=network;\nfilesystems=home;\n";
        let answers = [
            ("flatpak remote-info --system --show-metadata", 0, data),
            ("flatpak remote-info --user --show-metadata", 0, "[Application]\nname=x\n"),
            ("flatpak remote-info", 0, INFO),
        ];
        let (pc, asked, _folder) = bench(&answers, "");
        let fix = draw(Maker::Unchecked).install(&pc, false).unwrap();
        assert_eq!(fix.id, format!("flatpak-app install flathub {}", app("stable")));
        assert!(fix.root && !fix.grave && fix.stop.is_some());
        for words in [
            "  Draw pictures\n  Version: 2.1, Licence: GPL-3.0-or-later\n  Download: 5.0 MB, on the disk: 12.0 MB\n",
            "Runs on org.gnome.Platform 49, which comes with it: up to 5.0 MB more to download, on the disk: 12.0 MB",
            "Flathub hasn't checked who put it there.",
            "which is a lot: ",
            "Everybody on this PC gets it.",
            "sign out and in again",
        ] {
            assert!(fix.note.contains(words), "{words} in {}", fix.note);
        }
        assert!(asked.lock().unwrap().contains(&format!("flatpak remote-info --system flathub app/{}", app("stable"))));
        let mine = draw(Maker::Checked("example.org".into())).install(&pc.with_env("XDG_DATA_DIRS", "/var/lib/flatpak/exports/share"), true).unwrap();
        assert!(!mine.root && mine.stop.is_some());
        for words in
            ["Flathub has made sure that it comes from its maker: example.org.", "It asks for none of the permissions", "Only your account gets it."]
        {
            assert!(mine.note.contains(words), "{words} in {}", mine.note);
        }
        assert!(!mine.note.contains("sign out"));
    }

    #[test]
    fn a_warning_when_nobody_looks_after_it() {
        let old = format!("{INFO}End-of-life: Use another one\n");
        let (pc, ..) = bench(&[("flatpak remote-info", 0, &old)], "");
        let fix = draw(Maker::Unknown).install(&pc, false).unwrap();
        assert!(fix.grave && fix.note.contains("no fixes against security holes: Use another one"), "{}", fix.note);
        let (pc, ..) = bench(&[("flatpak remote-info", 0, INFO)], "");
        let mut loose = draw(Maker::Unknown);
        loose.remotes[0].checked = false;
        let fix = loose.install(&pc, false).unwrap();
        assert!(fix.grave && fix.note.contains("Its packages aren't checked."), "{}", fix.note);
        assert!(fix.note.contains("Not known"), "what it can reach can't be read: {}", fix.note);
    }

    #[test]
    fn an_app_that_is_gone() {
        let (pc, ..) = bench(&[("flatpak remote-info", 1, ""), ("snap", 1, "")], "error: no such app");
        let why = "The store says nothing about Draw: error: no such app";
        assert_eq!(draw(Maker::Unknown).install(&pc, false).unwrap_err(), why);
        assert!(todo().install(&pc, false).is_err());
        let odd = Offer { key: "--user".into(), ..draw(Maker::Unknown) };
        assert_eq!(odd.install(&pc, false).unwrap_err(), "Draw isn't in this store any more.");
    }

    /// The first lines are what its maker has written about it, and they can look like facts.
    #[test]
    fn what_a_maker_writes_isnt_a_fact() {
        let sly =
            "\nDraw - Draws with many tools\nRef: app/org.example.Evil/x86_64/stable\nID: org.example.Evil\nDownload: 1 kB\n".to_string() + INFO;
        let (pc, asked, _folder) = bench(&[("flatpak remote-info", 0, &sly)], "");
        let fix = draw(Maker::Unknown).install(&pc, false).unwrap();
        assert_eq!(fix.id, format!("flatpak-app install flathub {}", app("stable")));
        assert!(fix.note.contains("Download: 5.0 MB"), "{}", fix.note);
        assert!(!asked.lock().unwrap().iter().any(|cmd| cmd.contains("Evil")));
    }

    #[test]
    fn an_app_that_the_store_has_replaced() {
        let old = format!("{INFO}End-of-life-rebase: app/org.example.New/x86_64/stable\n");
        let (pc, ..) = bench(&[("flatpak remote-info", 0, &old)], "");
        let why = "This store has org.example.New instead of Draw by now. Look for that one.";
        assert_eq!(draw(Maker::Unknown).install(&pc, false).unwrap_err(), why);
        // or since the question
        let (before, ..) = bench(&[("flatpak remote-info", 0, INFO)], "");
        let fix = draw(Maker::Unknown).install(&before, true).unwrap();
        let mut said: Vec<String> = vec![];
        assert_eq!(fix.job.unwrap()(&pc, &mut said).code, ended::FAILED);
        assert_eq!(said, ["Nothing was installed: this store has org.example.New instead by now."]);
        // or it doesn't answer any more
        let (silent, ..) = bench(&[("flatpak remote-info", 1, "")], "");
        let fix = draw(Maker::Unknown).install(&before, true).unwrap();
        said.clear();
        assert_eq!(fix.job.unwrap()(&silent, &mut said).code, ended::FAILED);
        assert_eq!(said, ["Nothing was installed: the store doesn't say anything about it."]);
    }

    #[test]
    fn the_size_of_what_it_runs_on() {
        let data = "[Application]\nname=x\nruntime=org.gnome.Platform/x86_64/49\n[Extension]\nruntime=no\n";
        let of = |answers: &[(&str, i32, &str)]| runtime(&bench(answers, "").0, "--system", "flathub", data);
        assert_eq!(of(&[("flatpak info", 0, "")]), "  Runs on org.gnome.Platform 49, which is on this PC already");
        assert!(
            of(&[("flatpak remote-info", 0, "ID: x\nDownload: 300 MB\nInstalled: 1 GB\n")])
                .contains("up to 300 MB more to download, on the disk: 1 GB")
        );
        assert!(of(&[("flatpak remote-info", 1, "")]).contains("doesn't say how large"));
        assert_eq!(runtime(&bench(&[], "").0, "--user", "flathub", "[Application]\nruntime=--x\n"), "");
    }

    #[test]
    fn channels() {
        let all = versions(SNAP);
        assert_eq!(
            all.iter().map(|v| (v.channel, v.version, v.size)).collect::<Vec<_>>(),
            [("latest/stable", "5.1", "20MB"), ("latest/edge", "5.2", "21MB")]
        );
    }

    #[test]
    fn the_question_before_a_snap() {
        let of = |said: &str| {
            let (pc, ..) = bench(&[("snap info", 0, said)], "");
            todo().install(&pc, false)
        };
        let fix = of(SNAP).unwrap();
        assert_eq!((fix.id.as_str(), fix.root, fix.grave), ("snap-app install todo usual strict", true, false));
        for words in ["Version: 5.1, Licence: MIT", "Download: 20MB", "somebody who is called Some One there", "It runs in a sandbox."] {
            assert!(fix.note.contains(words), "{words} in {}", fix.note);
        }
        let fix = of(&SNAP.replace(" 20MB -", " 20MB classic").replace("Some One", "Some One**")).unwrap();
        assert_eq!((fix.id.as_str(), fix.grave), ("snap-app install todo usual classic", true));
        assert!(fix.note.contains("made sure that it comes from Some One.") && fix.note.contains("without a sandbox"), "{}", fix.note);
        let fix = of(&SNAP.replace("5.1 2026-01-02 (7) 20MB -", "--")).unwrap();
        assert_eq!((fix.id.as_str(), fix.grave), ("snap-app install todo latest/edge classic", true));
        assert!(fix.note.contains("no finished version yet"), "{}", fix.note);
        // the maker's usual track has no finished version, and another one has
        let other = SNAP
            .replace("latest/stable:    5.1 2026-01-02 (7) 20MB -", "latest/stable:    --")
            .replace("5/stable:         --", "5/stable: 5.0 2026-01-02 (6) 19MB -");
        let fix = of(&other).unwrap();
        assert_eq!((fix.id.as_str(), fix.grave), ("snap-app install todo 5/stable strict", false));
        assert!(of(&SNAP.replace("20MB -", "20MB devmode")).unwrap_err().contains("for its developers"));
        assert!(of("name: todo\n").unwrap_err().contains("no version for this PC"));
    }

    #[test]
    fn adding_flathub() {
        let (all, mine) = (flathub(false), flathub(true));
        assert_eq!((all.id.as_str(), all.root, mine.root), ("flatpak-app flathub", true, false));
        assert!(all.note.contains("Everybody on this PC") && mine.note.contains("Only your account"));
    }

    /// A tool for the Steam in a sandbox goes to where that one is.
    #[test]
    fn something_that_belongs_to_an_app() {
        const TOOL: &str = "org.example.Draw.Brushes";
        const SAYS: &str = "\n        ID: org.example.Draw.Brushes\n  Download: 5.0 MB\n Installed: 12.0 MB\n";
        let add = |answers: &[(&str, i32, &str)]| {
            let (pc, asked, _folder) = bench(answers, "no such app");
            (add_on(&pc, "org.example.Draw", TOOL, "stable", "Brushes", "More brushes.".into()), asked.lock().unwrap().clone())
        };
        let here = ("flatpak info --system --show-origin org.example.Draw", 0, "flathub\n");
        let fix = add(&[here, ("flatpak remote-info", 0, SAYS)]).0.unwrap();
        let one = format!("{TOOL}/{}/stable", std::env::consts::ARCH);
        assert_eq!((&fix.title[..], &fix.id[..], fix.root), ("Install Brushes", &format!("flatpak-app add-on flathub {one}")[..], true));
        assert!(
            fix.note.starts_with("More brushes.\nIt comes from flathub, as org.example.Draw.Brushes.")
                && fix.note.contains("5.0 MB, on the disk: 12.0 MB")
        );
        // the app is there for one account only
        let mine = add(&[("flatpak info --user --show-origin org.example.Draw", 0, "shop\n"), ("flatpak remote-info --user shop", 0, SAYS)]);
        assert!(!mine.0.unwrap().root);
        let of = |answers: &[(&str, i32, &str)]| add(answers).0.err().unwrap_or_default();
        assert!(of(&[]).contains("doesn't say where"));
        assert!(of(&[here, ("flatpak info --show-ref", 0, "x")]).contains("is here already"));
        assert!(of(&[here]).contains("The store says nothing about Brushes: no such app"));
        assert!(
            of(&[here, ("flatpak remote-info", 0, "End-of-life-rebase: runtime/org.example.Paint/x86_64/stable\n")])
                .contains("has org.example.Paint instead")
        );
    }
}
