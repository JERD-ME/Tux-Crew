// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Asks the page of a project for its newest version that fits this PC, and for something to check the file with.

use std::cmp::Reverse;

use serde_json::Value as Json;

use super::{Home, Item, Kind, install};
use crate::pc::Pc;
use crate::steam::library::numbers;
use crate::text::printable;
use crate::{tr, web};

/// Where a made-up PC asks, in tests. Behind it stands the same path as in the real address.
pub const PAGES: &str = "GAME_TOOL_PAGES";
/// Seconds for a question.
const SHORT: u64 = 30;
/// Bytes of an answer, of a file with checksums, and of an archive.
const ANSWER: u64 = 8 << 20;
const SUMS: u64 = 1 << 16;
pub const LARGEST: u64 = 4 << 30;
/// An archive whose size nobody says beforehand. All of these are small.
pub const UNSAID: u64 = 512 << 20;
/// What makers write into the title of a release that turned out to be bad.
const WARNINGS: [&str; 8] = ["do not use", "don't use", "dont use", "do not download", "don't download", "bugged", "withdrawn", "is broken"];

/// What is asked for: the processor, and whether programs with 32 bits can run here.
#[derive(Debug, Clone, Copy)]
pub struct Wish {
    pub processor: &'static str,
    pub both: bool,
}

/// The name of the file to take from a release with this tag and these files. None: the release is about something else.
type Fits = fn(tag: &str, files: &[&str], wish: Wish) -> Option<String>;

#[derive(Debug)]
pub enum Source {
    /// Releases with files, as GitHub and Codeberg tell about them.
    Releases { question: &'static str, fits: Fits },
    /// The files of the project as they are right now, as GitHub packs them.
    Branch { question: &'static str },
    /// Files in a folder of a project on GitLab.
    Folder { question: &'static str, files: &'static str, begins: &'static str },
}

/// How to see whether the file arrived as it should.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    Sha256(String),
    Sha512(String),
    /// The address of a list of the project with it.
    List(String),
    /// The number that Git gives to a file with this content.
    Git(String),
    Nothing,
}

/// One version of a tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// Such as "GE-Proton10-15".
    pub tag: String,
    /// "": nobody says it.
    pub day: String,
    pub size: Option<u64>,
    pub file: String,
    pub address: String,
    pub check: Check,
}

impl Release {
    /// The name of the file without the ending of an archive.
    pub fn stem(&self) -> &str {
        ENDINGS.iter().find_map(|ending| self.file.strip_suffix(ending)).unwrap_or(&self.file)
    }

    /// Its name and version in words.
    pub fn called(&self, item: &Item) -> String {
        match &item.source {
            Source::Branch { .. } => item.name.into(),
            _ if self.tag.to_lowercase().contains(&item.name.to_lowercase()) => self.tag.clone(),
            _ => format!("{} {}", item.name, self.tag),
        }
    }

    /// Is it this one that is there?
    pub fn is(&self, item: &Item, one: &super::Have) -> bool {
        // Wine is packed as "wine-…", and Lutris has a name of its own for a version of Wine-GE
        let of_wine = |name: &str| {
            let of_lutris = self.tag.strip_prefix("GE-Proton").is_some_and(|version| name.starts_with(&format!("wine-ge-{version}-")));
            item.kind == Kind::Wine && (self.stem().strip_prefix("wine-") == Some(name) || of_lutris)
        };
        match &one.tag {
            Some(tag) => *tag == self.tag,
            None if install::fixed(item) => false, // the folder is always called like that
            None => one.name == self.tag || one.name == self.stem() || of_wine(&one.name),
        }
    }
}

/// The one to take, and newer ones that it is better to leave, with what their makers say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub release: Release,
    pub skipped: Vec<(String, String)>,
}

impl Offer {
    /// A line for each newer one that isn't offered.
    pub fn left_out(&self) -> Vec<String> {
        let line = |(tag, title): &(String, String)| tr!("{tag} is newer, but its makers write about it: “{title}”. So it is left out.", tag, title);
        self.skipped.iter().map(line).collect()
    }
}

// ---------- which file ----------

pub const ENDINGS: [&str; 3] = [".tar.gz", ".tar.xz", ".tar.zst"];

/// The first of these names that is there.
fn first(files: &[&str], names: &[String]) -> Option<String> {
    names.iter().find(|name| files.contains(&name.as_str())).cloned()
}

/// The one archive that begins like this, in small letters. The shortest one, where there are variants.
fn begins(files: &[&str], start: &str) -> Option<String> {
    let fits = |name: &&&str| name.to_lowercase().starts_with(start) && ENDINGS.iter().any(|ending| name.ends_with(ending));
    files.iter().filter(fits).min_by_key(|name| name.len()).map(|name| (*name).to_string())
}

/// Its name says which processor it is for. For the usual one there can also be an archive without that.
pub fn ge_proton(tag: &str, files: &[&str], wish: Wish) -> Option<String> {
    let mut names = vec![format!("{tag}-{}.tar.gz", wish.processor)];
    if wish.processor == "x86_64" {
        names.push(format!("{tag}.tar.gz"));
    }
    first(files, &names)
}

pub fn proton_tkg(_: &str, files: &[&str], _: Wish) -> Option<String> {
    begins(files, "proton_tkg").or_else(|| begins(files, "proton-tkg"))
}

pub fn luxtorpeda(_: &str, files: &[&str], _: Wish) -> Option<String> {
    begins(files, "luxtorpeda")
}

pub fn boxtron(_: &str, files: &[&str], _: Wish) -> Option<String> {
    begins(files, "boxtron")
}

pub fn roberta(_: &str, files: &[&str], _: Wish) -> Option<String> {
    begins(files, "roberta")
}

pub fn northstar(_: &str, files: &[&str], _: Wish) -> Option<String> {
    begins(files, "northstarproton")
}

/// Those for one game alone say so in their name.
fn for_one_game(name: &str) -> bool {
    let name = name.to_lowercase();
    ["lol", "league"].iter().any(|word| name.contains(word))
}

pub fn wine_ge(tag: &str, files: &[&str], _: Wish) -> Option<String> {
    begins(files, "wine-lutris-ge").filter(|name| !for_one_game(tag) && !for_one_game(name))
}

/// There is one with a better full screen, which its makers take by default.
pub fn lutris_wine(tag: &str, files: &[&str], _: Wish) -> Option<String> {
    let files: Vec<&str> = files.iter().filter(|name| name.contains("x86_64") && !name.to_lowercase().contains("-ge-")).copied().collect();
    begins(&files, "wine-lutris-fshack").or_else(|| begins(&files, "wine-lutris")).filter(|name| !for_one_game(tag) && !for_one_game(name))
}

/// Only finished versions of Wine without changes. There are others on that page, also of Proton.
pub fn kron4ek(tag: &str, files: &[&str], wish: Wish) -> Option<String> {
    let finished = tag.contains('.') && tag.split('.').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
    let names = [format!("wine-{tag}-amd64.tar.xz"), format!("wine-{tag}-amd64-wow64.tar.xz")];
    finished.then(|| first(files, if wish.both { &names } else { &names[1..] }))?
}

pub fn dxvk(tag: &str, files: &[&str], _: Wish) -> Option<String> {
    first(files, &[format!("dxvk-{}.tar.gz", tag.trim_start_matches('v'))])
}

pub fn vkd3d(tag: &str, files: &[&str], _: Wish) -> Option<String> {
    let version = tag.trim_start_matches('v');
    first(files, &[format!("vkd3d-proton-{version}.tar.zst"), format!("vkd3d-proton-{version}.tar.gz")])
}

// ---------- the answer ----------

fn word(of: &Json, name: &str) -> Option<String> {
    Some(of.get(name)?.as_str()?.to_string())
}

fn is_hex(text: &str, long: usize) -> bool {
    text.len() == long && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// It becomes part of a path and of an address.
fn is_plain(name: &str) -> bool {
    !name.is_empty() && name.len() < 200 && !name.starts_with('.') && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b))
}

/// The checksum that a list has for this file.
pub fn listed(sums: &str, file: &str) -> Option<Check> {
    let of = |line: &str| {
        let (hash, name) = line.trim().split_once(char::is_whitespace)?;
        let name = name.trim_start_matches([' ', '*']).trim_end();
        let fits = name.rsplit('/').next() == Some(file);
        match () {
            () if fits && is_hex(hash, 128) => Some(Check::Sha512(hash.to_lowercase())),
            () if fits && is_hex(hash, 64) => Some(Check::Sha256(hash.to_lowercase())),
            () => None,
        }
    };
    sums.lines().find_map(of)
}

/// What the project gives to check this file with: a list beside it, one in the words about the release, or what GitHub itself has worked out.
fn check(release: &Json, one: &Json, file: &str, address: &dyn Fn(&Json) -> Option<String>) -> Check {
    let assets = release.get("assets").and_then(Json::as_array).map(Vec::as_slice).unwrap_or_default();
    let stem = ENDINGS.iter().find_map(|ending| file.strip_suffix(ending)).unwrap_or(file);
    let names = ["sha512sum", "sha512", "sha256sum", "sha256"].iter().flat_map(|kind| [format!("{stem}.{kind}"), format!("{file}.{kind}")]);
    let list = names.into_iter().find_map(|name| assets.iter().find(|one| word(one, "name").as_deref() == Some(&*name))).and_then(address);
    if let Some(list) = list {
        return Check::List(list);
    }
    let said = word(release, "body").and_then(|body| listed(&body, file));
    let digest = || word(one, "digest").and_then(|all| all.strip_prefix("sha256:").filter(|sum| is_hex(sum, 64)).map(str::to_lowercase));
    said.or_else(|| digest().map(Check::Sha256)).unwrap_or(Check::Nothing)
}

/// The file of a release for this PC. files: how the addresses of its files have to begin.
fn archive(release: &Json, files: &str, fits: Fits, wish: Wish) -> Option<Release> {
    let tag = word(release, "tag_name").filter(|tag| is_plain(tag))?;
    let assets = release.get("assets")?.as_array()?;
    let names: Vec<String> = assets.iter().filter_map(|one| word(one, "name")).collect();
    let file = fits(&tag, &names.iter().map(String::as_str).collect::<Vec<_>>(), wish).filter(|name| is_plain(name))?;
    let one = assets.iter().find(|one| word(one, "name").as_deref() == Some(&*file))?;
    let address = |one: &Json| word(one, "browser_download_url").filter(|address| address.starts_with(files));
    let size = one.get("size")?.as_u64().filter(|size| (1..=LARGEST).contains(size))?;
    let day = word(release, "published_at").and_then(|day| day.get(..10).map(str::to_string)).unwrap_or_default();
    Some(Release { check: check(release, one, &file, &address), address: address(one)?, tag, day, size: Some(size), file })
}

fn unreadable() -> String {
    tr!("The answer couldn't be read. If this network has a sign-in page, sign in first.")
}

fn choose(releases: &Json, files: &str, fits: Fits, wish: Wish, name: &str) -> Result<Offer, String> {
    let mut skipped = vec![];
    for release in releases.as_array().ok_or_else(unreadable)? {
        let is = |name: &str| release.get(name).and_then(Json::as_bool) == Some(true);
        if is("draft") || is("prerelease") {
            continue;
        }
        let Some(found) = archive(release, files, fits, wish) else { continue };
        let title = word(release, "name").unwrap_or_default();
        let lower = title.to_lowercase().replace('’', "'");
        if WARNINGS.iter().any(|warning| lower.contains(warning)) {
            skipped.push((found.tag, printable(&title, 200)));
            continue;
        }
        return Ok(Offer { release: found, skipped });
    }
    Err(match skipped.first() {
        Some((tag, title)) => tr!("There is none that its makers recommend right now. About {tag} they write: “{title}”", tag, title),
        None => tr!("There is no {name} for this kind of PC right now.", name),
    })
}

/// The newest state of a project, as GitHub says it. page: its address there.
fn state(answer: &Json, page: &str) -> Option<Release> {
    let id = word(answer, "sha").filter(|id| is_hex(id, 40) || is_hex(id, 64))?;
    let day = answer.pointer("/commit/committer/date")?.as_str()?.get(..10)?.to_string();
    let project = page.rsplit('/').next()?;
    let (tag, file) = (id.get(..10)?.to_string(), format!("{project}-{id}.tar.gz"));
    Some(Release { tag, day, size: None, file, address: format!("{page}/archive/{id}.tar.gz"), check: Check::Nothing })
}

/// The newest file in a folder on GitLab, whose list has the number that Git gives to each content.
fn newest(rows: &[Json], files: &str, start: &str) -> Option<Release> {
    let mut found = vec![];
    for row in rows {
        let (Some(name), Some(path), Some(id)) = (word(row, "name"), word(row, "path"), word(row, "id")) else { continue };
        let rest = name.strip_prefix(start).and_then(|rest| ENDINGS.iter().find_map(|ending| rest.strip_suffix(ending)));
        let finished = |rest: &&str| rest.bytes().all(|b| b.is_ascii_digit() || b".-".contains(&b)) && !rest.is_empty();
        let same = path.rsplit('/').next() == Some(&*name) && path.split('/').all(is_plain);
        let Some(version) = rest.filter(finished).filter(|_| same && (is_hex(&id, 40) || is_hex(&id, 64))) else { continue };
        let address = format!("{files}{path}");
        let one =
            Release { tag: format!("v{version}"), day: String::new(), size: None, address, check: Check::Git(id.to_lowercase()), file: name.clone() };
        found.push((Reverse(numbers(version)), one));
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found.into_iter().next().map(|(_, one)| one)
}

pub fn ask(pc: &Pc, address: &str, most: u64) -> Result<String, String> {
    let host = web::host_of(address);
    let agent = web::agent(pc, host, SHORT, |config| config.https_only(address.starts_with("https:"))).map_err(|_| web::bad_proxy())?;
    let answer = agent.get(address).call().and_then(|mut answer| answer.body_mut().with_config().limit(most).read_to_string());
    answer.map_err(|error| tr!("{host} couldn't be asked: {error}", host, error = error.to_string()))
}

/// The list of checksums at this address.
pub fn sums(pc: &Pc, address: &str) -> Result<String, String> {
    ask(pc, address, SUMS)
}

/// The same address at a made-up place, for a made-up PC.
pub(crate) fn real(pc: &Pc, address: &str) -> String {
    let own = pc.env(PAGES).filter(|_| pc.made_up());
    own.map_or_else(|| address.to_string(), |base| format!("{base}/{}", address.splitn(4, '/').nth(3).unwrap_or_default()))
}

/// Programs with 32 bits need this part of the system.
fn has_both(pc: &Pc) -> bool {
    pc.path("/lib/ld-linux.so.2").exists()
}

/// Asks the project for the newest version that this program can use.
pub fn look(pc: &Pc, item: &Item, home: &Home) -> Result<Offer, String> {
    if let Some(why) = super::why_not(item, home) {
        return Err(why);
    }
    let read = |address: &str| -> Result<Json, String> { serde_json::from_str(&ask(pc, address, ANSWER)?).map_err(|_| unreadable()) };
    let page = real(pc, item.page);
    match &item.source {
        Source::Releases { question, fits } => {
            // those in a sandbox bring their own parts for 32 bits
            let wish = Wish { processor: std::env::consts::ARCH, both: home.boxed || has_both(pc) };
            choose(&read(&real(pc, question))?, &format!("{page}/releases/download/"), *fits, wish, item.name)
        }
        Source::Branch { question } => {
            let release = state(&read(&real(pc, question))?, &page).ok_or_else(unreadable)?;
            Ok(Offer { release, skipped: vec![] })
        }
        Source::Folder { question, files, begins } => {
            let mut rows = vec![];
            for n in 1..=5 {
                let more = read(&format!("{}&page={n}", real(pc, question)))?;
                let more = more.as_array().ok_or_else(unreadable)?;
                rows.extend(more.iter().cloned());
                if more.len() < 100 {
                    break;
                }
            }
            let release = newest(&rows, &real(pc, files), begins);
            let release = release.ok_or_else(|| tr!("There is no {name} for this kind of PC right now.", name = item.name))?;
            Ok(Offer { release, skipped: vec![] })
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::{ALL, Have, item};
    use super::*;

    const PC: Wish = Wish { processor: "x86_64", both: true };
    const ARM: Wish = Wish { processor: "aarch64", both: false };

    fn release(tag: &str, title: &str, files: &[&str]) -> Json {
        let asset = |name: &&str| json!({"name": name, "size": 5, "browser_download_url": format!("https://x/{name}")});
        json!({"tag_name": tag, "name": title, "published_at": "2026-12-20T10:00:00Z", "assets": files.iter().map(asset).collect::<Vec<_>>()})
    }

    #[test]
    fn which_ge_proton() {
        let of = |names: &[&str], wish: Wish| archive(&release("GE-1", "", names), "https://x/", ge_proton, wish).map(|one| (one.file, one.check));
        let both = ["GE-1-aarch64.tar.gz", "GE-1-aarch64.sha512sum", "GE-1-x86_64.tar.gz", "GE-1-x86_64.sha512sum", "GE-1.tar.gz", "GE-1.sha512sum"];
        assert_eq!(of(&both, PC), Some(("GE-1-x86_64.tar.gz".into(), Check::List("https://x/GE-1-x86_64.sha512sum".into()))));
        assert_eq!(of(&both, ARM).unwrap().0, "GE-1-aarch64.tar.gz");
        assert_eq!(of(&both[4..], PC).unwrap().0, "GE-1.tar.gz");
        assert_eq!(of(&both[4..], ARM), None);
        assert_eq!(of(&["GE-1-x86_64.tar.gz", "GE-1.sha512sum"], PC).unwrap().1, Check::Nothing); // the sum of another file
        assert_eq!(archive(&release("GE-1", "", &both), "https://github.com/", ge_proton, PC), None); // from somewhere else
        assert_eq!(archive(&release("../x", "", &["../x-x86_64.tar.gz"]), "https://x/", ge_proton, PC), None);
    }

    /// The names as the projects write them.
    #[test]
    fn which_file_of_the_others() {
        let of = |fits: Fits, tag: &str, names: &[&str], wish: Wish| fits(tag, names, wish).unwrap_or_default();
        let kron = [
            "sha256sums.txt",
            "wine-11.23-amd64-wow64.tar.xz",
            "wine-11.23-amd64.tar.xz",
            "wine-11.23-staging-amd64.tar.xz",
            "wine-11.23-x86.tar.xz",
        ];
        assert_eq!(of(kron4ek, "11.23", &kron, PC), "wine-11.23-amd64.tar.xz");
        assert_eq!(of(kron4ek, "11.23", &kron, Wish { both: false, ..PC }), "wine-11.23-amd64-wow64.tar.xz");
        for (tag, file) in [("12.0-rc2", "wine-12.0-rc2-amd64.tar.xz"), ("proton-11.0-3", "wine-proton-11.0-3-amd64.tar.xz")] {
            assert_eq!(of(kron4ek, tag, &[file], PC), "");
        }
        let lol = ["wine-lutris-GE-Proton8-27-LoL-x86_64.tar.xz"];
        assert_eq!(of(wine_ge, "GE-Proton8-27-LoL", &lol, PC), "");
        assert_eq!(
            of(wine_ge, "GE-Proton8-26", &["wine-lutris-GE-Proton8-26-x86_64.sha512sum", "wine-lutris-GE-Proton8-26-x86_64.tar.xz"], PC),
            "wine-lutris-GE-Proton8-26-x86_64.tar.xz"
        );
        let lutris = ["wine-lutris-7.2-2-x86_64.tar.xz", "wine-lutris-fshack-7.2-2-x86_64.tar.xz"];
        assert_eq!(of(lutris_wine, "lutris-wine-7.2-2", &lutris, PC), lutris[1]);
        assert_eq!(of(lutris_wine, "lutris-wine-7.2-2", &lutris[..1], PC), lutris[0]);
        assert_eq!(of(dxvk, "v3.2.1", &["dxvk-3.2.1.tar.gz", "dxvk-native-3.2.1-steamrt-sniper.tar.gz"], PC), "dxvk-3.2.1.tar.gz");
        assert_eq!(of(vkd3d, "v3.2", &["vkd3d-proton-3.2.tar.zst"], PC), "vkd3d-proton-3.2.tar.zst");
        assert_eq!(of(boxtron, "v0.5.4", &["boxtron.tar.xz"], ARM), "boxtron.tar.xz");
        assert_eq!(of(luxtorpeda, "v78.0.0", &["luxtorpeda-v78.0.0.tar.xz"], PC), "luxtorpeda-v78.0.0.tar.xz");
        assert_eq!(of(northstar, "v8-28", &["NorthstarProton8-28.tar.gz"], PC), "NorthstarProton8-28.tar.gz");
        assert_eq!(
            of(proton_tkg, "7.6.r12.g51472395", &["wine-tkg.pkg.tar.zst", "proton_tkg_7.6.r12.g51472395.release.tar.gz"], PC),
            "proton_tkg_7.6.r12.g51472395.release.tar.gz"
        );
        assert_eq!(of(roberta, "v0.1.0", &["roberta.tar.xz"], PC), "roberta.tar.xz");
    }

    #[test]
    fn where_a_checksum_comes_from() {
        let (short, long) = ("ab".repeat(32), "CD".repeat(64));
        assert_eq!(listed(&format!("{long}  *./a.tar.xz\n"), "a.tar.xz"), Some(Check::Sha512(long.to_lowercase())));
        assert_eq!(listed(&format!("words\n{short}\ta.tar.xz"), "a.tar.xz"), Some(Check::Sha256(short.clone())));
        for text in [format!("{short}  b-a.tar.xz"), format!("{short}  "), format!("{}  a.tar.xz", &short[1..]), String::new()] {
            assert_eq!(listed(&text, "a.tar.xz"), None, "{text}");
        }
        // a list among the files, then the words about it, then what GitHub has worked out
        let mut one = release("v1", "", &["dxvk-1.tar.gz"]);
        let of = |one: &Json| archive(one, "https://x/", dxvk, PC).unwrap().check;
        assert_eq!(of(&one), Check::Nothing);
        one["assets"][0]["digest"] = format!("sha256:{short}").into();
        assert_eq!(of(&one), Check::Sha256(short.clone()));
        one["body"] = format!("## Sums\n{} dxvk-1.tar.gz", long).into();
        assert_eq!(of(&one), Check::Sha512(long.to_lowercase()));
        one["assets"][0]["digest"] = "md5:12".into();
        one["body"] = Json::Null;
        assert_eq!(of(&one), Check::Nothing);
    }

    #[test]
    fn a_release_that_its_makers_warn_about() {
        let bad = release("v3", "v3 - bugged, do not use.", &["dxvk-3.tar.gz"]);
        let (other, fine) = (release("native", "", &["x.zip"]), release("v2", "Version 2", &["dxvk-2.tar.gz"]));
        let of = |all: &[&Json]| choose(&json!(all), "https://x/", dxvk, PC, "DXVK");
        let offer = of(&[&bad, &other, &fine]).unwrap();
        assert_eq!(
            (&offer.release.tag[..], &offer.release.day[..], &offer.skipped[..]),
            ("v2", "2026-12-20", &[("v3".to_string(), "v3 - bugged, do not use.".to_string())][..])
        );
        assert!(of(&[&bad]).unwrap_err().contains("bugged, do not use"));
        assert_eq!(of(&[&other]).unwrap_err(), "There is no DXVK for this kind of PC right now.");
        assert!(choose(&json!({"message": "slow down"}), "https://x/", dxvk, PC, "DXVK").unwrap_err().contains("couldn't be read"));
        let mut early = fine;
        early["prerelease"] = true.into();
        assert!(of(&[&early]).is_err());
    }

    #[test]
    fn the_newest_state_and_the_newest_file() {
        let id = "42e38706".repeat(5);
        let answer = json!({"sha": id, "commit": {"committer": {"date": "2022-12-11T10:00:00Z"}}});
        let one = state(&answer, "https://github.com/a/Tool").unwrap();
        assert_eq!(
            (&one.tag[..], &one.day[..], &one.address[..]),
            (&id[..10], "2022-12-11", &format!("https://github.com/a/Tool/archive/{id}.tar.gz")[..])
        );
        assert_eq!(state(&json!({"sha": "../..", "commit": {"committer": {"date": "2022-12-11T10:00:00Z"}}}), "https://github.com/a/Tool"), None);

        let blob = "ab12".repeat(10);
        let row = |name: &str, path: &str| json!({"name": name, "path": path, "id": blob, "type": "blob"});
        let rows = ["v2.6-1", "v2.10-2", "v2.10-1", "v2.11-1-beta"].map(|v| format!("dxvk-gplasync-{v}.tar.gz"));
        let mut rows: Vec<Json> = rows.iter().map(|name| row(name, &format!("releases/{name}"))).collect();
        rows.push(row("dxvk-gplasync-v9.tar.gz", "releases/../../dxvk-gplasync-v9.tar.gz"));
        rows.push(row("dxvk-gplasync-v8.tar.gz", "other"));
        let one = newest(&rows, "https://x/raw/main/", "dxvk-gplasync-v").unwrap();
        assert_eq!(
            (&one.tag[..], &one.address[..], one.check),
            ("v2.10-2", "https://x/raw/main/releases/dxvk-gplasync-v2.10-2.tar.gz", Check::Git(blob.clone()))
        );
    }

    #[test]
    fn which_one_is_there_already() {
        let one = Release {
            tag: "v3.2.1".into(),
            day: String::new(),
            size: None,
            file: "dxvk-3.2.1.tar.gz".into(),
            address: String::new(),
            check: Check::Nothing,
        };
        let have = |name: &str, tag: Option<&str>| Have { folder: name.into(), name: name.into(), tag: tag.map(Into::into) };
        let is = |name: &str, tag: Option<&str>| one.is(item("dxvk").unwrap(), &have(name, tag));
        assert!(is("dxvk-3.2.1", None) && is("v3.2.1", None) && is("x", Some("v3.2.1")));
        assert!(!is("dxvk-3.2", None) && !is("v3.2.1", Some("v3.2")));
        assert_eq!(one.called(item("dxvk").unwrap()), "DXVK v3.2.1");
        assert_eq!(one.called(item("steam-play-none").unwrap()), "Steam-Play-None");
        assert_eq!(Release { tag: "GE-Proton11-19".into(), ..one }.called(item("ge-proton").unwrap()), "GE-Proton11-19");
    }

    #[test]
    fn every_question_goes_to_the_page_of_the_project() {
        for one in &ALL {
            let project = one.page.splitn(4, '/').nth(3).unwrap();
            let (question, host) = match &one.source {
                Source::Releases { question, .. } | Source::Branch { question } => (question, web::host_of(one.page)),
                Source::Folder { question, files, .. } => {
                    assert!(files.starts_with(one.page), "{}", one.id);
                    (question, "gitlab.com")
                }
            };
            assert!(question.starts_with("https://") && question.replace("%2F", "/").contains(project), "{}", one.id);
            assert!(web::host_of(question).ends_with(host), "{}", one.id);
        }
    }
}
