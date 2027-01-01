// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Who can get into this PC: the accounts and groups, who may administer it, SSH keys, and who signed in or tried to.
//!
//! The commands of the system make every change (useradd, usermod, gpasswd and so on), in the admin helper. The rules of sudo are only shown.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::{CStr, CString, c_char, c_int, c_ulong, c_void};
use std::ops::RangeInclusive;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::{LazyLock, Mutex};

use crew_base::base64;
use crew_base::confine::SILENT;
use crew_base::secret::Secret;
use regex::Regex;
use sha2::{Digest, Sha256};

use crate::logs::{self, Entry, table};
use crate::pc::Pc;
use crate::text::{is_printable, printable};
use crate::tr;

/// The numbers that people get.
const PEOPLE: RangeInclusive<u32> = 1000..=60000;
const NO_SHELL: [&str; 5] = ["nologin", "false", "sync", "shutdown", "halt"];
/// Sign-in windows, which sign in themselves.
const GREETERS: [&str; 8] = ["gdm", "Debian-gdm", "sddm", "lightdm", "greeter", "greetd", "_greetd", "plasmalogin"];
/// Letters that are shown of a rule.
const LONGEST: usize = 2000;

macro_rules! pattern {
    ($text:expr) => {{
        static PATTERN: LazyLock<Regex> = LazyLock::new(|| Regex::new($text).expect("a fixed pattern"));
        &*PATTERN
    }};
}

/// Whoever is in this group can take over the PC.
pub fn powerful(group: &str) -> bool {
    ["docker", "lxd", "incus-admin", "disk", "shadow", "kmem", "root", "sudo", "wheel", "admin", "libvirt"].contains(&group)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Person {
    pub name: String,
    pub uid: u32,
    pub full: String,
    pub home: String,
    pub shell: String,
    pub groups: BTreeSet<String>,
    /// The one of these that belongs to the account itself. Nobody can be taken out of it.
    pub main: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub name: String,
    pub gid: u32,
    pub members: BTreeSet<String>,
    /// Made by somebody here, not by the system.
    pub own: bool,
}

/// What sudo or doas lets somebody do.
#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    /// "%name" is a group.
    pub who: String,
    /// "ALL" is everything, as root.
    pub what: String,
    /// Without a password, all of it or a part.
    pub free: bool,
    pub file: String,
    pub line: String,
    /// Everybody that `who` means, also those in a list or behind another name.
    names: Vec<String>,
    /// It counts on every PC, so also on this one.
    here: bool,
    /// Who has to type the password of root for it, so that somebody who knows only the own one has nothing of it. The last one that fits counts,
    /// and "" is everybody.
    of_root: Vec<(String, bool)>,
}

impl Rule {
    fn asks_root(&self, p: &Person) -> bool {
        !self.free && self.of_root.iter().rev().find(|(who, _)| who.is_empty() || is_named(p, who)).is_some_and(|(_, root)| *root)
    }
}

/// A key that opens an account.
#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    pub who: String,
    pub file: String,
    pub kind: String,
    pub name: String,
    pub fingerprint: String,
    pub limits: String,
    /// Too old or too short today.
    pub weak: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SignIn {
    pub at: i64,
    pub who: String,
    /// An address, or the kind of session or program. "" when that isn't known.
    pub place: String,
}

/// Where failed sign-ins came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub place: String,
    pub count: usize,
    pub names: BTreeSet<String>,
    pub last: i64,
}

/// What is known about the password of an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Password {
    Set,
    /// Nobody signs in with this account.
    Locked,
    /// It is switched off. An SSH key still opens the account.
    Closed,
    /// There is none that fits. An SSH key still opens the account.
    Bare,
    /// Anybody can sign in with this account.
    Missing,
}

/// A name that isn't plain text stays one that isn't: it must never turn into the name of somebody else.
fn shown(name: &str) -> String {
    name.chars().take(LONGEST).map(|c| if is_printable(c) { c } else { '\u{fffd}' }).collect()
}

/// The rows of a table that have at least so many fields and a number in the third one.
fn rows(text: &str, least: usize) -> impl Iterator<Item = (u32, Vec<&str>)> {
    text.lines().map(|line| line.split(':').collect::<Vec<_>>()).filter_map(move |fields| {
        let number = fields.get(2)?.parse().ok()?;
        (fields.len() >= least).then_some((number, fields))
    })
}

fn members<'a>(fields: &[&'a str]) -> impl Iterator<Item = &'a str> {
    fields[3].split(',').map(str::trim).filter(|name| !name.is_empty())
}

pub fn people(passwd: &str, group: &str) -> Vec<Person> {
    let mut inside: HashMap<&str, BTreeSet<String>> = HashMap::new();
    let mut names = HashMap::new();
    for (gid, fields) in rows(group, 4) {
        names.insert(gid, fields[0]);
        for one in members(&fields) {
            inside.entry(one).or_default().insert(shown(fields[0]));
        }
    }
    let person = |(uid, fields): (u32, Vec<&str>)| {
        let shell = fields[6];
        let is_person = (uid == 0 || PEOPLE.contains(&uid)) && !NO_SHELL.contains(&shell.rsplit('/').next().unwrap_or_default());
        let first = fields[3].parse().ok().and_then(|gid: u32| names.get(&gid));
        is_person.then(|| Person {
            name: shown(fields[0]),
            uid,
            full: printable(fields[4].split(',').next().unwrap_or_default(), 200),
            home: shown(fields[5]),
            shell: shown(shell),
            groups: inside.get(fields[0]).cloned().unwrap_or_default().into_iter().chain(first.map(|name| shown(name))).collect(),
            main: first.map(|name| shown(name)).unwrap_or_default(),
        })
    };
    let mut found: Vec<Person> = rows(passwd, 7).filter_map(person).collect();
    found.sort_by(|a, b| (a.uid, &a.name).cmp(&(b.uid, &b.name)));
    found
}

/// Not the one that each account has for itself, and of the system's only those that somebody is in.
pub fn groups(passwd: &str, group: &str) -> Vec<Group> {
    let first: HashMap<&str, u32> = rows(passwd, 7).filter_map(|(_, fields)| Some((fields[0], fields[3].parse().ok()?))).collect();
    let human: HashSet<String> = people(passwd, group).into_iter().map(|p| p.name).collect();
    let one = |(gid, fields): (u32, Vec<&str>)| {
        let inside: BTreeSet<String> = members(&fields).map(shown).filter(|name| human.contains(name)).collect();
        let own = PEOPLE.contains(&gid);
        (first.get(fields[0]) != Some(&gid) && (own || !inside.is_empty())).then(|| Group {
            name: shown(fields[0]),
            gid,
            members: inside,
            own: own && !first.values().any(|other| *other == gid),
        })
    };
    let mut found: Vec<Group> = rows(group, 4).filter_map(one).collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// Does a name in the rules mean this person, by the name, the number or a group?
fn is_named(p: &Person, who: &str) -> bool {
    let group = |name: &str| p.groups.iter().any(|g| g == name);
    who == "ALL" || who == p.name || who == format!("#{}", p.uid) || who.strip_prefix('%').is_some_and(group)
}

/// Somebody who is only in this group.
fn member_of(group: &str) -> Person {
    Person { uid: u32::MAX, groups: BTreeSet::from([group.to_string()]), ..Person::default() }
}

/// Do the rules of sudo or doas give all rights to this person?
pub fn may_do_everything(p: &Person, rules: &[Rule]) -> bool {
    gives_everything(p, rules).is_some()
}

/// The first rule that does.
pub fn gives_everything<'a>(p: &Person, rules: &'a [Rule]) -> Option<&'a Rule> {
    let is = |who: &str| is_named(p, who);
    // the last one that fits counts: "ALL, !ann" is all but one
    let is_meant = |r: &Rule| {
        let fits = r.names.iter().rev().find_map(|who| match who.strip_prefix('!') {
            Some(who) => is(who.trim()).then_some(false),
            None => is(who).then_some(true),
        });
        fits.unwrap_or(false)
    };
    rules.iter().find(|r| r.what == "ALL" && r.here && !r.asks_root(p) && is_meant(r))
}

/// The group whose members may administer the PC.
pub fn admin_group(group: &str, rules: Option<&[Rule]>) -> Option<String> {
    let there: HashSet<&str> = rows(group, 4).map(|(_, fields)| fields[0]).collect();
    let rules = rules.unwrap_or_default();
    // with the password of root, everybody can do it, and the group alone is worth nothing
    let fits = |r: &Rule, name: &str| !r.asks_root(&member_of(name));
    let whole = rules.iter().filter(|r| r.what == "ALL" && r.here);
    let named = whole.flat_map(|r| r.names.iter().filter_map(move |who| who.strip_prefix('%').filter(|name| fits(r, name))));
    let usual = ["sudo", "wheel", "admin"].into_iter().filter(|name| rules.iter().all(|r| fits(r, name)));
    named.chain(usual).find(|name| there.contains(name) && is_plain(name)).map(String::from)
}

// ---------- sudo and doas ---------------------------------------------------------

/// The first word and the rest. The name of a group can have blanks in it, in quotes or behind a backslash.
fn who_and_what(line: &str) -> Option<(&str, &str)> {
    let m = pattern!(r#"^\s*((?:"[^"]*"|\\.|[^\s\\,"]|\s*,\s*)+)\s+(.*)"#).captures(line)?;
    Some((m.get(1)?.as_str(), m.get(2)?.as_str()))
}

/// The names in a list with commas.
fn each(list: &str) -> Vec<String> {
    let parts = pattern!(r#"(?:"[^"]*"|\\.|[^\\,"])+"#).find_iter(list);
    parts
        .map(|part| pattern!(r"\\(.)").replace_all(&part.as_str().trim().replace('"', ""), "$1").into_owned())
        .filter(|name| !name.is_empty())
        .collect()
}

/// Without the remark at the end. "#1000" is the number of an account.
fn without_remark(line: &str) -> &str {
    let (mut quoted, mut escaped) = (false, false);
    for (at, c) in line.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => quoted = !quoted,
            '#' if !quoted && !line[at + 1..].starts_with(|c: char| c.is_ascii_digit()) => return line[..at].trim_end(),
            _ => {}
        }
    }
    line
}

/// What stands behind the "=" of a rule: what may be done, and whether some of it goes without a password.
fn allowed(text: &str) -> (String, bool) {
    let whole = text.trim();
    let (as_whom, rest) = whole.strip_prefix('(').and_then(|rest| rest.split_once(')')).map_or((None, whole), |(whom, rest)| (Some(whom), rest));
    let free = pattern!(r"\bNOPASSWD\s*:").is_match(rest);
    let what = pattern!(r"^\s*(?:[A-Z_]+\s*:\s*)*").replace(rest, "").into_owned();
    let what = if what.is_empty() { "ALL".into() } else { what };
    let as_root = |whom: &str| whom.split(':').next().unwrap_or_default().split(',').any(|name| ["ALL", "root", "#0"].contains(&name.trim()));
    match as_whom.filter(|whom| !as_root(whom)) {
        Some(whom) => (format!("({}) {what}", whom.trim()), free),
        None => (what, free),
    }
}

fn doas_rule(file: &str, line: &str) -> Option<Rule> {
    let m = pattern!(r"^\s*permit((?:\s+(?:nopass|persist|keepenv|nolog|setenv\s*\{[^}]*\}))*)\s+(\S+)\s*(.*)").captures(line)?;
    let what = m[3].split(" #").next().unwrap_or_default().trim();
    // that is so anyway
    let what = what.strip_prefix("as root").filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace)).map_or(what, str::trim);
    Some(Rule {
        who: printable(&m[2].strip_prefix(':').map_or_else(|| m[2].to_string(), |group| format!("%{group}")), LONGEST),
        what: printable(if what.is_empty() { "ALL" } else { what }, LONGEST),
        free: m[1].split_whitespace().any(|word| word == "nopass"),
        file: file.into(),
        line: printable(line, LONGEST),
        names: vec![m[2].strip_prefix(':').map_or_else(|| m[2].to_string(), |group| format!("%{group}"))],
        here: true,
        of_root: vec![],
    })
}

/// Aliases can stand for names, and those for others again. What is behind a "!" is meant the other way round.
fn spelled_out(mut list: Vec<String>, aliases: &HashMap<String, Vec<String>>) -> Vec<String> {
    let one = |word: String| match (word.strip_prefix('!').map(str::trim), &word[..]) {
        (Some(name), _) if aliases.contains_key(name) => {
            aliases[name].iter().map(|who| who.strip_prefix('!').map_or_else(|| format!("!{who}"), |who| who.trim().into())).collect()
        }
        (_, name) => aliases.get(name).cloned().unwrap_or_else(|| vec![word]),
    };
    for _ in 0..5 {
        list = list.into_iter().flat_map(one).take(LONGEST).collect();
    }
    list
}

/// Is this the PC that a rule is for? host: its name.
fn is_here(places: &[String], host: &str) -> bool {
    let short = host.split('.').next().unwrap_or_default();
    let fits = |place: &str| place == "ALL" || place.eq_ignore_ascii_case(host) || place.eq_ignore_ascii_case(short);
    // a pattern, an address or a group of PCs: that can't be told from here, and a right that is there is better named than missed
    let unknown = |place: &str| place.contains(['*', '?', '[', '/', ':', '+']) || place.split('.').all(|part| part.parse::<u8>().is_ok());
    // the last one that fits counts
    let last = places.iter().rev().find_map(|place| match place.strip_prefix('!') {
        Some(place) => fits(place.trim()).then_some(false),
        None => (fits(place) || unknown(place)).then_some(true),
    });
    last.unwrap_or(false)
}

/// host: the name of this PC. files: each with its name.
pub fn sudo_rules(host: &str, files: &[(String, String)]) -> Vec<Rule> {
    let mut found: Vec<Rule> = vec![];
    // who never needs a password. "": nobody does
    let mut free_for: HashSet<String> = HashSet::new();
    let (mut names, mut hosts): (HashMap<String, Vec<String>>, HashMap<String, Vec<String>>) = Default::default();
    // where each of them counts. The names of PCs can be explained further down
    let mut places: Vec<Vec<String>> = vec![];
    let mut of_root: Vec<(String, bool)> = vec![];
    for (file, text) in files {
        if file.ends_with("doas.conf") {
            found.extend(text.lines().filter_map(|line| doas_rule(file, line)));
            places.resize(found.len(), vec!["ALL".into()]);
            continue;
        }
        for line in pattern!(r"\\\n\s*").replace_all(text, " ").lines().map(|line| without_remark(line.trim())) {
            if let Some(m) = pattern!(r"^Defaults(?:([:@!>])(\S+))?\s+(.*)").captures(line) {
                if let Some(of) = pattern!(r"(?:^|[\s,])(!?)\s*(?:targetpw|rootpw)\b").captures(&m[3]) {
                    let root = of[1].is_empty();
                    match (m.get(1).map(|kind| kind.as_str()), m.get(2)) {
                        (None, _) => of_root.push((String::new(), root)),
                        (Some(":"), Some(whom)) => of_root.extend(whom.as_str().split(',').map(|who| (who.trim_matches('"').to_string(), root))),
                        _ => {} // for one PC, one command, or as somebody else
                    }
                }
                if pattern!(r"(?:^|[\s,])!\s*authenticate\b").is_match(&m[3]) {
                    let whom = m.get(2).map_or("", |whom| whom.as_str());
                    match m.get(1).map(|kind| kind.as_str()) {
                        Some(":") => free_for.extend(whom.split(',').map(String::from)),
                        Some("!") => {} // only for one command
                        _ => free_for.extend([String::new()]),
                    }
                }
            } else if let Some(m) = pattern!(r"^(User|Host|Cmnd|Cmd|Runas)_Alias\s+(.*)").captures(line) {
                let aliases = match &m[1] {
                    "User" => &mut names,
                    "Host" => &mut hosts,
                    _ => continue,
                };
                aliases.extend(m[2].split(':').filter_map(|one| one.split_once('=')).map(|(name, all)| (name.trim().into(), each(all))));
            } else if !line.starts_with("@include")
                && let Some((who, rest)) = who_and_what(line)
                && let Some((place, rest)) = rest.split_once('=')
            {
                let (what, free) = allowed(rest);
                let names = each(who);
                found.push(Rule {
                    who: names.join(", "),
                    what: printable(&what, LONGEST),
                    free,
                    file: file.clone(),
                    line: printable(line, LONGEST),
                    names,
                    here: true,
                    of_root: vec![],
                });
                places.push(each(place));
            }
        }
    }
    for (rule, place) in found.iter_mut().zip(places) {
        rule.here = is_here(&spelled_out(place, &hosts), host);
    }
    let all_of = |who: Vec<String>| spelled_out(who, &names);
    let of_root: Vec<(String, bool)> =
        of_root.into_iter().flat_map(|(who, root)| all_of(vec![who]).into_iter().map(move |who| (who, root))).collect();
    // doas knows nothing of what is set for sudo
    for r in found.iter_mut().filter(|r| !r.file.ends_with("doas.conf")) {
        let who: Vec<String> =
            r.names.iter().map(|who| names.get(who).map_or_else(|| who.clone(), |all| format!("{who} ({})", all.join(", ")))).collect();
        r.who = printable(&who.join(", "), LONGEST);
        let short = std::mem::take(&mut r.names);
        // a name can stand for others, and those for others again
        r.names = all_of(short.clone());
        r.free |= free_for.contains("") || short.iter().chain(&r.names).any(|who| free_for.contains(who));
        r.of_root = of_root.clone();
    }
    found
}

// ---------- SSH keys --------------------------------------------------------------

/// Kinds that are too old or too short today.
fn weak(kind: &str, raw: &[u8]) -> bool {
    let next = |rest: &mut &[u8]| {
        let (size, more) = rest.split_first_chunk::<4>()?;
        let (part, more) = more.split_at_checked(u32::from_be_bytes(*size) as usize)?;
        *rest = more;
        Some(part.to_vec())
    };
    let bits = |number: Vec<u8>| {
        let first = number.iter().position(|b| *b != 0).unwrap_or(number.len());
        number[first..].first().map_or(0, |b| (number.len() - first) * 8 - b.leading_zeros() as usize)
    };
    let mut rest = raw;
    // the kind, a number that all of them share, and the one that counts
    kind == "ssh-dss" || kind == "ssh-rsa" && (0..3).map(|_| next(&mut rest)).last().flatten().is_some_and(|number| bits(number) < 2048)
}

/// The keys in the lines of such a file.
pub fn keys<S: AsRef<str>>(who: &str, file: &str, lines: &[S]) -> Vec<Key> {
    let key = |line: &S| {
        let line = line.as_ref().trim();
        const FORM: &str = r#"^((?:[^\s"]|"(?:\\.|[^"\\])*")+\s+)?((?:sk-)?(?:ssh|ecdsa)-[a-z0-9@.\-]+)\s+([A-Za-z0-9+/=]+)\s*(.*)"#;
        let m = pattern!(FORM).captures(line).filter(|_| !line.starts_with('#'))?;
        let raw = base64::decode(&m[3])?;
        Some(Key {
            who: shown(who),
            file: shown(file),
            kind: m[2].into(),
            name: printable(&m[4], 200),
            fingerprint: format!("SHA256:{}", base64::encode(&Sha256::digest(&raw)).trim_end_matches('=')),
            limits: printable(m.get(1).map_or("", |limits| limits.as_str()), LONGEST),
            weak: weak(&m[2], &raw),
        })
    };
    lines.iter().filter_map(key).collect()
}

// ---------- sign-ins --------------------------------------------------------------

/// Those that worked, and those that didn't.
pub fn sign_ins(entries: &[Entry]) -> (Vec<SignIn>, Vec<SignIn>) {
    let (mut good, mut bad) = (vec![], vec![]);
    let failed = |t: &str| {
        // whoever tries can choose the name, also "x from 192.0.2.1 port 1". What sshd itself says comes last
        let m = pattern!(r"^Failed (\S+) for (?:invalid user )?(.*) from (\S+) port ([0-9]+)").captures(t)?;
        (!m[1].starts_with("none")).then(|| [2, 3, 4].map(|n| m[n].to_string()))
    };
    // sshd names a user that doesn't exist once more, before the first try
    let tried: HashSet<[String; 2]> = entries.iter().filter_map(|e| failed(&e.text)).map(|[_, place, port]| [place, port]).collect();
    for e in entries {
        let t = &e.text[..];
        let ssh = e.name.starts_with("sshd");
        let sign_in =
            |who: &str, place: &str| SignIn { at: e.at, who: printable(if who.is_empty() { "?" } else { who }, 100), place: printable(place, 100) };
        const SESSION: &str = r"^New session '?\S+?'? of user '?([^'\s]+?)'?(?:\.| with class '(\S+)' and type '(\S+)'\.)$";
        if let Some(m) = pattern!(SESSION).captures(t).filter(|_| e.name.contains("logind")) {
            let is_person = m.get(2).map_or(!GREETERS.contains(&&m[1]), |class| class.as_str().starts_with("user"));
            let kind = m.get(3).map(|kind| kind.as_str()).filter(|kind| *kind != "unspecified").unwrap_or_default();
            good.extend(is_person.then(|| sign_in(&m[1], kind)));
        } else if !ssh {
            if t.contains("authentication failure;") {
                let who = pattern!(r"\buser=\S+").find(t).map_or("", |m| m.as_str().trim_start_matches("user="));
                bad.push(sign_in(who, &e.name));
            }
        } else if let Some(m) = pattern!(r"^Accepted \S+ for (\S+) from (\S+) ").captures(t) {
            good.push(sign_in(&m[1], &m[2]));
        } else if let Some([who, place, _]) = failed(t) {
            bad.push(sign_in(&who, &place));
        } else if let Some(m) = pattern!(r"^Invalid user (.*) from (\S+?)(?: port ([0-9]+))?$").captures(t) {
            let port = m.get(3).map_or("", |port| port.as_str());
            bad.extend((!tried.contains(&[m[2].to_string(), port.into()])).then(|| sign_in(&m[1], &m[2])));
        }
    }
    (good, bad)
}

/// Hundreds of tries from one address are one line. The latest comes first.
pub fn by_place(bad: &[SignIn]) -> Vec<Place> {
    let mut found: Vec<Place> = vec![];
    let mut at: HashMap<&str, usize> = HashMap::new();
    for s in bad {
        let n = *at.entry(&s.place).or_insert(found.len());
        if n == found.len() {
            found.push(Place { place: s.place.clone(), count: 0, names: BTreeSet::new(), last: s.at });
        }
        let p = &mut found[n];
        (p.count, p.last) = (p.count + 1, p.last.max(s.at));
        p.names.insert(s.who.clone());
    }
    found.sort_by_key(|p| std::cmp::Reverse(p.last));
    found
}

// ---------- reading it all --------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Look {
    pub people: Vec<Person>,
    pub groups: Vec<Group>,
    /// The group of those who may administer the PC.
    pub admins: Option<String>,
    /// None: only the administrator may read them.
    pub rules: Option<Vec<Rule>>,
    pub keys: Vec<Key>,
    /// Whose files with keys are links, and where. What is in those isn't shown, also not to the administrator. "": the accounts couldn't be listed.
    pub hidden: Vec<(String, String)>,
    pub good: Vec<SignIn>,
    /// The log didn't answer, so nothing is known about sign-ins.
    pub silent: bool,
    /// Only so many lines of the log are read. If there were more, this is when the oldest of them was written.
    pub since: Option<i64>,
    /// None: this account doesn't get to see them.
    pub bad: Option<Vec<SignIn>>,
    /// By the name of the account, as far as it is known.
    pub states: BTreeMap<String, Password>,
}
impl Look {
    /// Can its members take over the PC? Some groups always can, others by a rule of this PC.
    pub fn is_powerful(&self, group: &str) -> bool {
        let member = member_of(group);
        let nobody = Person { groups: BTreeSet::new(), ..member.clone() };
        let rules = self.rules.as_deref().unwrap_or_default();
        powerful(group) || self.admins.as_deref() == Some(group) || may_do_everything(&member, rules) && !may_do_everything(&nobody, rules)
    }
}

/// Lines of the log that are read at most. The admin helper takes as many.
const MOST: usize = 20000;

const LOG: [&str; 12] = [
    "journalctl",
    "SYSLOG_FACILITY=4",
    "SYSLOG_FACILITY=10",
    "--since=-30d",
    "-r",
    "-n",
    "20000",
    "-o",
    "json",
    "--output-fields=MESSAGE,SYSLOG_IDENTIFIER,_COMM",
    "-q",
    "--no-pager",
];

/// The action that gives `read` its secret lines.
pub const ACTION: &str = "look-accounts";

/// What the admin helper prints: "@@ name" and the lines that belong to it.
pub(crate) fn sections<S: AsRef<str>>(lines: &[S]) -> Vec<(&str, Vec<&str>)> {
    let mut found: Vec<(&str, Vec<&str>)> = vec![];
    for line in lines.iter().map(AsRef::as_ref) {
        match (line.strip_prefix("@@ "), found.last_mut()) {
            (Some(name), _) => found.push((name, vec![])),
            (None, Some((_, body))) => body.push(line),
            _ => {}
        }
    }
    found
}

/// secret: what the admin helper said. None: only what this account can see by itself.
pub fn read(pc: &Pc, secret: Option<&[String]>) -> Look {
    let (passwd, group) = (table(pc, "passwd"), table(pc, "group"));
    let mut look = Look { people: people(&passwd, &group), groups: groups(&passwd, &group), ..Look::default() };
    match secret {
        Some(lines) => see_all(pc, lines, &mut look),
        None => see_own(pc, &mut look),
    }
    look.admins = admin_group(&group, look.rules.as_deref());
    look
}

fn see_own(pc: &Pc, look: &mut Look) {
    if let Some(me) = look.people.iter().find(|p| p.uid == pc.uid) {
        for name in ["authorized_keys", "authorized_keys2"] {
            let file = Path::new(&me.home).join(".ssh").join(name);
            let text = pc.read(&file).unwrap_or_default();
            look.keys.extend(keys(&me.name, &file.to_string_lossy(), &text.lines().collect::<Vec<_>>()));
        }
    }
    if pc.have("journalctl") {
        let (code, out) = pc.run_for(60.0, LOG);
        look.silent = code != 0 && out.trim().is_empty();
        let entries = logs::parse(&out.lines().collect::<Vec<_>>());
        let (good, bad) = sign_ins(&entries);
        (look.good, look.bad, look.since) = (good, logs::sees_all(pc).then_some(bad), oldest(&entries));
    }
}

/// Since when the log is known, if not all of the last days fitted.
fn oldest(entries: &[Entry]) -> Option<i64> {
    (entries.len() >= MOST).then(|| entries.iter().map(|e| e.at).filter(|at| *at > 0).min()).flatten()
}

fn see_all(pc: &Pc, lines: &[String], look: &mut Look) {
    let mut files = vec![];
    for (name, lines) in sections(lines) {
        let (kind, rest) = name.split_once(' ').unwrap_or((name, ""));
        match kind {
            "rules" => files.push((shown(rest), lines.join("\n"))),
            "keys" => {
                let (who, file) = rest.split_once(' ').unwrap_or((rest, ""));
                look.keys.extend(keys(who, file, &lines));
            }
            "hidden" => {
                let (who, file) = rest.split_once(' ').unwrap_or((rest, ""));
                look.hidden.push((shown(who), shown(file)));
            }
            "states" => {
                let state = |line: &str| {
                    let (name, state) = line.rsplit_once(' ')?;
                    let state = match state {
                        "set" => Password::Set,
                        "locked" => Password::Locked,
                        "closed" => Password::Closed,
                        "bare" => Password::Bare,
                        "none" => Password::Missing,
                        _ => return None,
                    };
                    Some((shown(name), state))
                };
                look.states = lines.into_iter().filter_map(state).collect();
            }
            "log" => {
                let entries = logs::of_either(pc, &lines);
                look.silent = entries.is_empty() && lines.contains(&SILENT);
                let (good, bad) = sign_ins(&entries);
                (look.good, look.bad, look.since) = (good, Some(bad), oldest(&entries));
            }
            _ => {}
        }
    }
    look.rules = Some(sudo_rules(&crate::hwinfo::node(pc), &files));
}

// ---------- changing something ----------------------------------------------------

/// The names that the admin helper takes. Nothing of them can be read as an option or a second word.
fn is_plain(name: &str) -> bool {
    pattern!(r"^[a-z_][a-z0-9_-]{0,31}\z").is_match(name)
}

/// Why this can't be the name of a new account or group. taken: the names that are there.
pub fn bad_name(name: &str, taken: &[&str]) -> Option<String> {
    if taken.contains(&name) {
        return Some(tr!("There is already one of that name."));
    }
    (!is_plain(name)).then(|| tr!("A name begins with a small letter and only has small letters, digits, - and _."))
}

/// The same for the full name of a person.
pub fn bad_full_name(full: &str) -> Option<String> {
    let fits = full.chars().all(|c| is_printable(c) && !":,=".contains(c)) && full.chars().count() <= 200;
    (!fits).then(|| tr!("A full name can't have : , or = in it."))
}

/// What the admin helper can change here. A group is the name of one, and a password is one from `password`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Change<'a> {
    Add {
        name: &'a str,
        password: &'a Secret,
        group: Option<&'a str>,
        full: &'a str,
    },
    Password {
        name: &'a str,
        password: &'a Secret,
    },
    Lock(&'a str),
    Unlock(&'a str),
    /// The files stay.
    Delete(&'a str),
    Join {
        name: &'a str,
        group: &'a str,
    },
    Leave {
        name: &'a str,
        group: &'a str,
    },
    AddGroup(&'a str),
    DeleteGroup(&'a str),
}

impl Change<'_> {
    /// What it is told. None: it would refuse one of these names, such as one with a blank that comes from a network.
    pub fn action(&self) -> Option<String> {
        let plain = |names: &[&str], action: String| names.iter().all(|name| is_plain(name)).then_some(action);
        match *self {
            Change::Add { name, password, group, full } => {
                let action = format!("account add {name} {} {} {full}", password.bare(), group.unwrap_or("-"));
                plain(&[name, group.unwrap_or(name)], action.trim_end().into()).filter(|_| is_hash(password.bare()) && bad_full_name(full).is_none())
            }
            Change::Password { name, password } => {
                plain(&[name], format!("account password {name} {}", password.bare())).filter(|_| is_hash(password.bare()))
            }
            Change::Lock(name) => plain(&[name], format!("account lock {name}")),
            Change::Unlock(name) => plain(&[name], format!("account unlock {name}")),
            Change::Delete(name) => plain(&[name], format!("account delete {name}")),
            Change::Join { name, group } => plain(&[name, group], format!("account join {name} {group}")),
            Change::Leave { name, group } => plain(&[name, group], format!("account leave {name} {group}")),
            Change::AddGroup(name) => plain(&[name], format!("group add {name}")),
            Change::DeleteGroup(name) => plain(&[name], format!("group delete {name}")),
        }
    }
}

// ---------- passwords -------------------------------------------------------------

/// Such as $y$j9T$salt$hash. The admin helper takes nothing else.
fn is_hash(text: &str) -> bool {
    pattern!(r"^\$[a-z0-9]{1,8}\$[A-Za-z0-9./$=,-]{8,400}\z").is_match(text)
}

/// A new password in the form that the system keeps, or what is wrong with it.
pub fn password(new: &Secret, again: &Secret) -> Result<Secret, String> {
    if new.bare().chars().count() < 8 {
        return Err(tr!("A password needs at least 8 characters."));
    }
    if new != again {
        return Err(tr!("The two passwords aren't the same."));
    }
    hashed(new)
}

type Crypt = unsafe extern "C" fn(*const c_char, *const c_char) -> *const c_char;
type Salt = unsafe extern "C" fn(*const c_char, c_ulong, *const c_char, c_int) -> *const c_char;

/// The system's own: it makes a password in the form that its sign-in understands.
struct Library {
    crypt: Crypt,
    salt: Salt,
}

impl Library {
    fn open(name: &CStr) -> Option<Library> {
        // SAFETY: the name ends with a zero. Loading runs code of the library, which belongs to the sign-in of this PC. It is never unloaded
        let library = NonNull::new(unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) })?;
        // SAFETY: the library is loaded, and the names end with a zero
        let function = |name: &CStr| NonNull::new(unsafe { libc::dlsym(library.as_ptr(), name.as_ptr()) });
        let (crypt, salt) = (function(c"crypt")?, function(c"crypt_gensalt")?);
        // SAFETY: the kinds are those of its documentation (crypt.h)
        Some(unsafe {
            Library { crypt: std::mem::transmute::<NonNull<c_void>, Crypt>(crypt), salt: std::mem::transmute::<NonNull<c_void>, Salt>(salt) }
        })
    }

    /// salt: a setting, or a password in the form that the system keeps, to compare with it. None: a new setting of the usual kind.
    fn hash(&self, password: &Secret, salt: Option<&Secret>) -> Option<Secret> {
        let (password, salt) = (CString::new(password.bare()).ok()?, salt.map(|salt| CString::new(salt.bare())).transpose().ok()?);
        // SAFETY: the texts end with a zero, and nobody else uses the library now: what it gives back is good until the next call, or nothing
        unsafe {
            let setting = salt.as_ref().map_or_else(|| (self.salt)(std::ptr::null(), 0, std::ptr::null(), 0), |salt| salt.as_ptr());
            let made = if setting.is_null() { std::ptr::null() } else { (self.crypt)(password.as_ptr(), setting) };
            if made.is_null() { None } else { CStr::from_ptr(made).to_str().ok().map(Secret::new) }
        }
    }
}

/// It keeps its answer in one place for everybody, so only one at a time.
fn library() -> Result<std::sync::MutexGuard<'static, Library>, String> {
    static LIBRARY: LazyLock<Option<Mutex<Library>>> =
        LazyLock::new(|| [c"libcrypt.so.1", c"libcrypt.so.2", c"libcrypt.so"].into_iter().find_map(Library::open).map(Mutex::new));
    let library = LIBRARY.as_ref().ok_or_else(|| tr!("This system has no libcrypt, so no password can be set here."))?;
    Ok(library.lock().unwrap_or_else(|e| e.into_inner()))
}

pub fn hashed(password: &Secret) -> Result<Secret, String> {
    library()?.hash(password, None).filter(|made| is_hash(made.bare())).ok_or_else(|| tr!("The password couldn't be prepared."))
}

pub fn fits(password: &Secret, made: &Secret) -> bool {
    library().is_ok_and(|library| library.hash(password, Some(made)).is_some_and(|again| again == *made))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWD: &str = "root:x:0:0:root:/root:/bin/bash
daemon:x:1:1:daemon:/usr/sbin:/usr/sbin/nologin
ann:x:1000:1000:Ann Example,Room 1,,:/home/ann:/bin/bash
bob:x:1001:1001::/home/bob:/usr/bin/zsh
runner:x:1002:1002:a service:/srv/runner:/usr/sbin/nologin
nobody:x:65534:65534:nobody:/:/usr/sbin/nologin
broken line
";
    const GROUP: &str = "root:x:0:
wheel:x:10:ann
docker:x:990:bob,ann
ann:x:1000:
bob:x:1001:
family:x:1005:ann,bob
empty:x:1006:
audio:x:63:
";

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    // ---- people ----

    #[test]
    fn only_people() {
        let found = people(PASSWD, GROUP);
        assert_eq!(found.iter().map(|p| &p.name[..]).collect::<Vec<_>>(), ["root", "ann", "bob"]);
        let ann = &found[1];
        assert_eq!((ann.uid, &ann.full[..], &ann.home[..]), (1000, "Ann Example", "/home/ann"));
        assert_eq!(ann.groups, set(&["ann", "docker", "family", "wheel"]));
    }

    /// Accounts can come from a network.
    #[test]
    fn a_name_that_hides_something() {
        let found = people("ann\u{200b}:x:1000:1000:A\x1b[1mB:/home/ann:/bin/sh\n-r:x:1001:1::/:/bin/sh\n", "");
        assert_eq!((&found[0].name[..], &found[0].full[..]), ("ann\u{fffd}", "A [1mB"));
        assert_eq!((Change::Lock(&found[0].name).action(), Change::Lock(&found[1].name).action()), (None, None));
    }

    #[test]
    fn groups_that_matter() {
        let found: Vec<_> = groups(PASSWD, GROUP).into_iter().map(|g| (g.name, g.members, g.own)).collect();
        let both = || set(&["ann", "bob"]);
        let wanted = [("docker", both(), false), ("empty", set(&[]), true), ("family", both(), true), ("wheel", set(&["ann"]), false)];
        assert_eq!(found, wanted.map(|(name, members, own)| (name.to_string(), members, own)));
        assert!(powerful("docker") && !powerful("family"));
        let written = |text: &str| sudo_rules("thispc.home", &[("/etc/sudoers".to_string(), text.to_string())]);
        let mut look = Look { admins: Some("ops".into()), ..Look::default() };
        assert!(look.is_powerful("ops") && look.is_powerful("docker") && !look.is_powerful("night"));
        look.rules = Some(written("%night ALL=(ALL) NOPASSWD: ALL\n%day ALL=(ALL) /usr/bin/dnf\n"));
        assert!(look.is_powerful("night") && !look.is_powerful("day") && !look.is_powerful("family"));
        look.rules = Some(written("ALL ALL=(ALL) ALL\n"));
        assert!(!look.is_powerful("family"), "everybody has those rights, with or without the group");
    }

    #[test]
    fn who_administers() {
        let named = |group: &str, rules: &str| admin_group(group, Some(&sudo_rules("thispc.home", &[("/etc/sudoers".into(), rules.into())])));
        assert_eq!(named(GROUP, "%wheel ALL=(ALL) ALL").as_deref(), Some("wheel"));
        let both = "sudo:x:27:\nwheel:x:10:\n";
        assert_eq!(named(both, "%sudo ALL=(ALL:ALL) ALL").as_deref(), Some("sudo"));
        assert_eq!(named(both, "%wheel ALL=(ALL) NOPASSWD: ALL # all").as_deref(), Some("wheel"));
        assert_eq!(admin_group("sudo:x:27:\n", None).as_deref(), Some("sudo"));
        assert_eq!(admin_group("users:x:100:\n", None), None);
        // these may do some things, or not as root, or not here
        for rule in ["%users ALL=(ALL) /bin/x, !ALL", "%users ALL=(lp) ALL", "%users other=(ALL) ALL", "%users ALL=/bin/x ALL"] {
            assert_eq!(named("users:x:100:\nwheel:x:10:\n", rule).as_deref(), Some("wheel"), "{rule}");
        }
        // openSUSE: the group is there, but only the password of root counts, unless it is named
        let suse = "Defaults targetpw\nALL ALL=(ALL) ALL\nroot ALL=(ALL) ALL\n";
        assert_eq!(named("wheel:x:10:\n", suse), None);
        assert_eq!(named("wheel:x:10:\n", &format!("{suse}%wheel ALL=(ALL) ALL\n")), None);
        assert_eq!(named("wheel:x:10:\n", &format!("{suse}Defaults:%wheel !targetpw\n%wheel ALL=(root) ALL\n")).as_deref(), Some("wheel"));
        let doas = sudo_rules("thispc.home", &[("/etc/doas.conf".into(), "permit persist :staff\n".into())]);
        assert_eq!(admin_group("staff:x:50:\nwheel:x:10:\n", Some(&doas)).as_deref(), Some("staff"));
    }

    // ---- rights ----

    fn rules_in(name: &str, text: &str) -> Vec<(String, bool, String)> {
        sudo_rules("thispc.home", &[(name.into(), text.into())]).into_iter().map(|r| (r.who, r.free, r.what)).collect()
    }

    fn is(text: &str, wanted: &[(&str, bool, &str)]) {
        let wanted: Vec<_> = wanted.iter().map(|(who, free, what)| (who.to_string(), *free, what.to_string())).collect();
        assert_eq!(rules_in("/etc/sudoers", text), wanted, "{text}");
    }

    #[test]
    fn usual_rules() {
        is(
            "Defaults env_reset\n# a remark\nroot\tALL=(ALL:ALL) ALL\n%wheel  ALL=(ALL)       ALL\n@includedir /etc/sudoers.d\n#includedir /etc/sudoers.d\n",
            &[("root", false, "ALL"), ("%wheel", false, "ALL")],
        );
        is("ann ALL=(ALL) ALL # she needs it = yes\n#1000 ALL=ALL", &[("ann", false, "ALL"), ("#1000", false, "ALL")]);
        is("ann ALL=(bob, lp : x) ALL", &[("ann", false, "(bob, lp : x) ALL")]);
    }

    #[test]
    fn without_a_password() {
        is("ann ALL=(ALL) NOPASSWD: ALL", &[("ann", true, "ALL")]);
        is("ann ALL = (root) NOPASSWD: /usr/bin/dnf upgrade, PASSWD: /usr/bin/id", &[("ann", true, "/usr/bin/dnf upgrade, PASSWD: /usr/bin/id")]);
        is("ann ALL=(ALL) /usr/bin/id, NOPASSWD: /bin/sh", &[("ann", true, "/usr/bin/id, NOPASSWD: /bin/sh")]);
        is("ann ALL=(ALL) NOEXEC: NOPASSWD : /bin/sh", &[("ann", true, "/bin/sh")]);
    }

    #[test]
    fn who_may_do_everything() {
        let groups = ["ann", "staff"].map(String::from).into();
        let ann =
            Person { name: "ann".into(), uid: 1001, full: String::new(), home: String::new(), shell: String::new(), groups, main: String::new() };
        for (text, all) in [
            ("ann ALL=(ALL) ALL", true),
            ("%staff ALL=(ALL:ALL) NOPASSWD: ALL", true),
            ("#1001 ALL=(ALL) ALL", true),
            ("ALL ALL=(ALL) ALL", true),
            ("ann ALL=(ALL) /usr/bin/id", false),
            ("ann ALL=(bob) ALL", false),
            ("ann server=(ALL) ALL", false),
            ("bob ALL=(ALL) ALL", false),
            ("%other ALL=(ALL) ALL", false),
            // a list, a name for several, one with blanks in front, and somebody left out
            ("bob, ann ALL=(ALL) ALL", true),
            ("bob , ann ALL=(ALL) ALL", true),
            ("ann ,bob server=(ALL) ALL", false),
            ("User_Alias ALL_OF_US = TWO, cid\nUser_Alias TWO = ann, bob\nALL_OF_US ALL=(ALL) ALL", true),
            ("\"%domain admins\", %staff ALL=(ALL) ALL", true),
            ("ALL, !ann ALL=(ALL) ALL", false),
            ("User_Alias STAFF = ann, bob\nALL, !STAFF ALL=(ALL) ALL", false),
            ("User_Alias STAFF = ALL, !ann\nSTAFF ALL=(ALL) ALL", false),
            ("User_Alias STAFF = ALL, !ann\nSTAFF, ann ALL=(ALL) ALL", true),
            // for this PC, by its name
            ("ann thispc=(ALL) ALL", true),
            ("ann other, ThisPC.home=(ALL) ALL", true),
            ("ann ALL, !thispc=(ALL) ALL", false),
            ("ann thispc.other=(ALL) ALL", false),
            ("Host_Alias MINE = other, thispc\nann MINE=(ALL) ALL", true),
            ("Host_Alias MINE = other, thispc\nann ALL, !MINE=(ALL) ALL", false),
            ("ann ALL, !web* = (ALL) ALL", true),
            ("ann ALL, !192.168.5.0/24 = (ALL) ALL", true),
            // whether that is this one can't be told, so it is better to name it
            ("ann 192.168.1.0/24=(ALL) ALL", true),
            ("ann this*=(ALL) ALL", true),
            // openSUSE: everybody may, but only with the password of root
            ("Defaults targetpw\nALL ALL=(ALL) ALL", false),
            ("Defaults targetpw\nDefaults !targetpw\nALL ALL=(ALL) ALL", true),
            ("Defaults targetpw\nann ALL=(ALL) NOPASSWD: ALL", true),
            // but not these
            ("Defaults targetpw\nDefaults:ann !targetpw\nALL ALL=(ALL) ALL", true),
            ("Defaults targetpw\nDefaults:%staff !targetpw\n%staff ALL=(ALL) ALL", true),
            ("Defaults targetpw\nUser_Alias US = bob, ann\nDefaults:US !targetpw\nALL ALL=(ALL) ALL", true),
            ("Defaults targetpw\nDefaults:bob !targetpw\nALL ALL=(ALL) ALL", false),
            ("Defaults:ann rootpw\nALL ALL=(ALL) ALL", false),
            ("Defaults>bob targetpw\nALL ALL=(ALL) ALL", true),
        ] {
            assert_eq!(may_do_everything(&ann, &sudo_rules("thispc.home", &[("/etc/sudoers".into(), text.into())])), all, "{text}");
        }
    }

    #[test]
    fn long_lines_and_aliases() {
        is("User_Alias FRIENDS = ann, \\\n   bob\nCmnd_Alias X = /bin/true\nFRIENDS ALL = NOPASSWD: \\\n  X", &[("FRIENDS (ann, bob)", true, "X")]);
    }

    #[test]
    fn no_password_for_anybody() {
        is("Defaults !authenticate\nann ALL=(ALL) ALL", &[("ann", true, "ALL")]);
        let both = "ann ALL=(ALL) ALL\nbob ALL=(ALL) ALL";
        is(&format!("Defaults:ann !authenticate\n{both}"), &[("ann", true, "ALL"), ("bob", false, "ALL")]);
        is(&format!("Defaults:cid,bob env_reset, !authenticate\n{both}"), &[("ann", false, "ALL"), ("bob", true, "ALL")]);
        is(&format!("{both}\nDefaults@pc !authenticate"), &[("ann", true, "ALL"), ("bob", true, "ALL")]);
        is(&format!("Defaults!/bin/x !authenticate\n{both}"), &[("ann", false, "ALL"), ("bob", false, "ALL")]);
    }

    #[test]
    fn names_with_blanks() {
        is("\"%domain admins\" ALL=(ALL) ALL\n%domain\\ users ALL=(ALL) ALL", &[("%domain admins", false, "ALL"), ("%domain users", false, "ALL")]);
    }

    #[test]
    fn doas() {
        let text = "# x\npermit persist :wheel\npermit nopass ann as root cmd reboot\ndeny bob\n";
        let wanted = [("%wheel".to_string(), false, "ALL".to_string()), ("ann".into(), true, "cmd reboot".into())];
        assert_eq!(rules_in("/etc/doas.conf", text), wanted);
        for (line, what) in [("permit persist ann as root", "ALL"), ("permit ann as root cmd id", "cmd id"), ("permit ann as rooter", "as rooter")] {
            assert_eq!(rules_in("/etc/doas.conf", line)[0].2, what, "{line}");
        }
        let all = sudo_rules("thispc.home", &[("/etc/sudoers".into(), "Defaults !authenticate".into()), ("/etc/doas.conf".into(), text.into())]);
        assert!(!all[0].free);
    }

    // ---- keys ----

    const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl ann@laptop";

    #[test]
    fn a_key() {
        let found = keys("ann", "/home/ann/.ssh/authorized_keys", &["# mine", "", KEY, &format!("# {KEY}")]);
        let [k] = &found[..] else { panic!("{found:?}") };
        assert_eq!((&k.who[..], &k.kind[..], &k.name[..], k.weak), ("ann", "ssh-ed25519", "ann@laptop", false));
        assert_eq!((&k.fingerprint[..7], k.fingerprint.len()), ("SHA256:", 50));
    }

    #[test]
    fn a_key_with_options() {
        let k = keys("ann", "x", &[format!("command=\"echo \\\"hi there\\\"\",no-pty {KEY} and more")]).remove(0);
        assert_eq!((&k.kind[..], &k.name[..], &k.limits[..]), ("ssh-ed25519", "ann@laptop and more", "command=\"echo \\\"hi there\\\"\",no-pty"));
    }

    #[test]
    fn old_kinds_of_keys() {
        let rsa = |bytes: usize| {
            let part = |bytes: &[u8]| [&(bytes.len() as u32).to_be_bytes(), bytes].concat();
            let number = [vec![0], vec![0xff; bytes]].concat();
            format!("ssh-rsa {}", base64::encode(&[part(b"ssh-rsa"), part(b"\x01\0\x01"), part(&number)].concat()))
        };
        let lines = [rsa(128), rsa(256), rsa(384), "ssh-dss AAAAB3NzaC1kc3M= old".into(), "ssh-rsa !!!".into(), "ssh-rsa AAAA".into()];
        assert_eq!(keys("ann", "x", &lines).iter().map(|k| k.weak).collect::<Vec<_>>(), [true, false, false, true, false]);
    }

    // ---- sign-ins ----

    fn tried(lines: &[(&str, &str)]) -> (Vec<SignIn>, Vec<SignIn>) {
        let entry = |(n, (name, text)): (usize, &(&str, &str))| Entry {
            at: 100 + n as i64,
            name: name.to_string(),
            text: text.to_string(),
            ..Entry::default()
        };
        sign_ins(&lines.iter().enumerate().map(entry).collect::<Vec<_>>())
    }

    fn short(found: &[SignIn]) -> Vec<(&str, &str)> {
        found.iter().map(|s| (&s.who[..], &s.place[..])).collect()
    }

    #[test]
    fn who_got_in() {
        let (good, bad) = tried(&[
            ("systemd-logind", "New session 3 of user ann."),
            ("systemd-logind", "New session '5' of user 'bob' with class 'user' and type 'wayland'."),
            ("systemd-logind", "New session 'c1' of user 'sddm' with class 'greeter' and type 'wayland'."),
            ("systemd-logind", "New session 'c2' of user sddm."),
            ("systemd-logind", "New session '1' of user 'ann' with class 'manager' and type 'unspecified'."),
            ("something", "New session 9 of user cid."),
            ("sshd", "Accepted publickey for ann from 192.0.2.7 port 50000 ssh2: ED25519 SHA256:x"),
            ("sshd-session", "Accepted password for ann from 2001:db8::1 port 1 ssh2"),
        ]);
        assert_eq!(short(&good), [("ann", ""), ("bob", "wayland"), ("ann", "192.0.2.7"), ("ann", "2001:db8::1")]);
        assert_eq!(bad, []);
    }

    #[test]
    fn who_did_not() {
        let (_, bad) = tried(&[
            ("sshd", "Failed password for invalid user admin from 198.51.100.4 port 1 ssh2"),
            ("sshd", "Failed password for ann from 198.51.100.4 port 2 ssh2"),
            ("sshd", "Failed none for ann from 198.51.100.4 port 2 ssh2"),
            ("sshd", "pam_unix(sshd:auth): authentication failure; logname= uid=0 euid=0 tty=ssh ruser= rhost=198.51.100.4  user=ann"),
            ("kscreenlocker_greet", "pam_unix(kde:auth): authentication failure; logname=ann uid=1000 euid=1000 tty=:0 ruser= rhost=  user=ann"),
            ("sudo", "pam_unix(sudo:auth): authentication failure; logname=ann uid=1000 euid=0 tty=/dev/pts/1 ruser=ann rhost=  user=ann"),
            ("sshd", "Invalid user test from 198.51.100.5 port 3"),
        ]);
        let ssh = "198.51.100.4";
        assert_eq!(short(&bad), [("admin", ssh), ("ann", ssh), ("ann", "kscreenlocker_greet"), ("ann", "sudo"), ("test", "198.51.100.5")]);
    }

    /// Whoever tries to get in can choose the name.
    #[test]
    fn a_name_that_looks_like_an_address() {
        let (_, bad) = tried(&[
            ("sshd", "Failed password for invalid user x from 192.0.2.1 port 1 from 198.51.100.4 port 22 ssh2"),
            ("sshd", "Invalid user x from 192.0.2.1 port 1 from 198.51.100.5 port 3"),
            ("sshd", "Invalid user  from 198.51.100.6"),
        ]);
        let name = "x from 192.0.2.1 port 1";
        assert_eq!(short(&bad), [(name, "198.51.100.4"), (name, "198.51.100.5"), ("?", "198.51.100.6")]);
    }

    /// sshd says it once when the name comes, and again for each password.
    #[test]
    fn one_try_counts_once() {
        let (_, bad) = tried(&[
            ("sshd", "Failed password for invalid user admin from 198.51.100.4 port 7 ssh2"),
            ("sshd", "Invalid user admin from 198.51.100.4 port 7"),
            ("sshd", "Invalid user admin from 198.51.100.4 port 8"),
        ]);
        assert_eq!(bad.len(), 2);
    }

    #[test]
    fn the_same_again_and_again() {
        let texts: Vec<String> = (0..30).map(|n| format!("Failed password for invalid user u{} from 198.51.100.4 port {n} ssh2", n % 3)).collect();
        let mut lines: Vec<_> = texts.iter().map(|text| ("sshd", &text[..])).collect();
        lines.push(("sudo", "pam_unix(sudo:auth): authentication failure; user=ann"));
        let found: Vec<_> = by_place(&tried(&lines).1).into_iter().map(|p| (p.place, p.count, p.names, p.last)).collect();
        assert_eq!(found, [("sudo".into(), 1, set(&["ann"]), 130), ("198.51.100.4".into(), 30, set(&["u0", "u1", "u2"]), 129)]);
    }

    // ---- all of it ----

    #[test]
    fn what_the_admin_helper_says() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).programs(&[("getent passwd", 0, PASSWD), ("getent group", 0, GROUP)]);
        let said = format!(
            "noise\n@@ hidden bob /home/bob/.ssh/authorized_keys\n@@ rules /etc/sudoers\n%wheel ALL=(ALL) ALL\n\n@@ keys ann /home/ann/.ssh/authorized_keys\n{KEY}\n\n@@ states\nroot locked\nann set\nbob none\ncid closed\nodd\n\
             @@ log\n{{\"MESSAGE\":\"Accepted password for ann from 192.0.2.7 port 1 ssh2\",\"SYSLOG_IDENTIFIER\":\"sshd\"}}"
        );
        let look = read(&pc, Some(&said.lines().map(String::from).collect::<Vec<_>>()));
        assert_eq!((look.people.len(), look.groups.len(), look.admins.as_deref()), (3, 4, Some("wheel")));
        let rule = &look.rules.unwrap()[0];
        assert_eq!((&rule.file[..], &rule.line[..], &look.keys[0].who[..]), ("/etc/sudoers", "%wheel ALL=(ALL) ALL", "ann"));
        assert_eq!((short(&look.good), look.bad), (vec![("ann", "192.0.2.7")], Some(vec![])));
        assert_eq!(look.hidden, [("bob".to_string(), "/home/bob/.ssh/authorized_keys".to_string())]);
        let states: Vec<_> = look.states.iter().map(|(name, state)| (&name[..], *state)).collect();
        assert_eq!(states, [("ann", Password::Set), ("bob", Password::Missing), ("cid", Password::Closed), ("root", Password::Locked)]);
        assert_eq!(look.since, None);
    }

    /// With SSH open to the internet, that many lines are only a few days.
    #[test]
    fn a_log_with_too_many_lines() {
        let at = |n: usize| Entry { at: 1_790_000_000 - n as i64, ..Entry::default() };
        assert_eq!(oldest(&(0..MOST - 1).map(at).collect::<Vec<_>>()), None);
        assert_eq!(oldest(&(0..MOST).map(at).collect::<Vec<_>>()), Some(1_790_000_001 - MOST as i64));
        assert!(LOG.contains(&&MOST.to_string()[..]));
    }

    #[test]
    fn what_this_account_sees_by_itself() {
        let folder = tempfile::tempdir().unwrap();
        let mut pc = Pc::pretend(folder.path()).answers(|cmd| {
            let text = r#"{"MESSAGE":"pam_unix(sudo:auth): authentication failure; user=ann","SYSLOG_IDENTIFIER":"sudo"}"#;
            (cmd[0] == "journalctl").then(|| (0, if cmd.contains(&"--since=-30d") { text.into() } else { String::new() }))
        });
        pc.put("/etc/passwd", PASSWD);
        pc.put("/etc/group", GROUP);
        pc.put("/home/ann/.ssh/authorized_keys", KEY);
        pc.put("/home/bob/.ssh/authorized_keys", KEY);
        let look = read(&pc, None);
        assert_eq!((look.keys.len(), look.keys[0].file.as_str(), look.rules, look.bad), (1, "/home/ann/.ssh/authorized_keys", None, None));
        assert!(!look.silent);
        pc.uid = 0;
        assert_eq!(read(&pc, None).bad.unwrap().len(), 1);
        assert!(read(&pc.answers(|cmd| (cmd[0] == "journalctl").then(|| (124, String::new()))), None).silent);
    }

    // ---- changes ----

    #[test]
    fn names_for_new_ones() {
        for good in ["ann", "ann_2", "_x", "a-b"] {
            assert_eq!(bad_name(good, &["bob"]), None);
        }
        for bad in ["", "Ann", "1a", "a b", "a:b", "-a", &"a".repeat(33), "bob", "root;x", "ann\n"] {
            assert!(bad_name(bad, &["bob"]).is_some(), "{bad}");
        }
        assert!(bad_full_name("Ann Exämple-X").is_none());
        for bad in ["a:b", "a,b", "a=b", "a\nb", &"a".repeat(201)] {
            assert!(bad_full_name(bad).is_some(), "{bad}");
        }
    }

    #[test]
    fn what_the_admin_helper_is_told() {
        const HASH: &str = "$y$j9T$saltsalt$hash./hash";
        let hash = Secret::new(HASH);
        let add = |name, group, full| Change::Add { name, password: &hash, group, full }.action();
        assert_eq!(add("bob", Some("wheel"), "Bob Example").unwrap(), format!("account add bob {HASH} wheel Bob Example"));
        assert_eq!(add("bob", None, "").unwrap(), format!("account add bob {HASH} -"));
        assert_eq!((add("bob", Some("-x"), ""), add("-r", None, ""), add("bob", None, "a\nb")), (None, None, None));
        assert_eq!(Change::Password { name: "bob", password: &hash }.action().unwrap(), format!("account password bob {HASH}"));
        assert_eq!(Change::Password { name: "bob", password: &Secret::new("secret") }.action(), None);
        assert!(!format!("{:?}", Change::Password { name: "bob", password: &hash }).contains("saltsalt"));
        let (name, group) = ("bob", "audio");
        for (change, action) in [
            (Change::Lock(name), "account lock bob"),
            (Change::Unlock(name), "account unlock bob"),
            (Change::Delete(name), "account delete bob"),
            (Change::Join { name, group }, "account join bob audio"),
            (Change::Leave { name, group }, "account leave bob audio"),
            (Change::AddGroup(group), "group add audio"),
            (Change::DeleteGroup(group), "group delete audio"),
        ] {
            assert_eq!(change.action().unwrap(), action);
        }
        assert_eq!((Change::Join { name, group: "a b" }.action(), Change::DeleteGroup("--help").action()), (None, None));
    }

    #[test]
    fn a_hashed_password() {
        let [one, other, none, zero] = ["correct horse", "correct house", "", "a\0b"].map(Secret::new);
        let made = hashed(&one).unwrap();
        assert!(is_hash(made.bare()));
        assert_ne!(made, hashed(&one).unwrap());
        assert!(fits(&one, &made) && !fits(&other, &made) && !fits(&none, &none));
        assert!(hashed(&zero).is_err());
        let short = Secret::new("short");
        assert!(password(&short, &short).is_err() && password(&one, &other).is_err());
        assert!(fits(&one, &password(&one, &one).unwrap()));
    }
}
