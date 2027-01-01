// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Moving to a new PC, or to a fresh installation: a file with the names of what is installed and where it came from, and what of it is still
//! missing on the PC where it is opened. Settings and files aren't in it.

mod places;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crew_base::sandboxes::{USUAL, is_channel, is_ref, is_remote, is_snap};
use serde_json::{Value, json};

use self::places::{Home, Place, Why};
use crate::apps::{self, Kind};
use crate::leftovers::is_app_id;
use crate::pc::{Pc, Said};
use crate::sources::{self, Tool};
use crate::step::{Fix, job};
use crate::system::{Pm, System};
use crate::text::printable;
use crate::{codecs, files, names, newapps, text, tr, trn, uninstall, words};

const FORM: u64 = 1;
const WHAT: &str = "apps and sources";
const LARGEST: u64 = 8 << 20;
/// Letters of a name.
const NAME: usize = 200;

/// The groups of the list.
pub const SOURCES: &str = "move-sources";
pub const FLATPAKS: &str = "move-flatpaks";
pub const SNAPS: &str = "move-snaps";
pub const APPS: &str = "move-apps";
pub const PACKAGES: &str = "move-packages";

#[derive(Debug, Clone, PartialEq)]
struct Package {
    name: String,
    /// What it is called in the menu, or "" if it isn't there.
    app: String,
}

#[derive(Debug, Clone, PartialEq)]
struct Flatpak {
    id: String,
    branch: String,
    name: String,
    from: String,
    /// Only for one account.
    mine: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct Snap {
    name: String,
    channel: String,
    classic: bool,
}

/// Everything that is in such a file.
#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    home: Home,
    /// The day on which it was saved.
    day: String,
    pm: String,
    packages: Vec<Package>,
    /// Packages that no source has, such as those that were built on that PC.
    foreign: Vec<String>,
    /// Packages for another kind of processor, such as "wine32:i386".
    others: Vec<String>,
    flatpaks: Vec<Flatpak>,
    snaps: Vec<Snap>,
    places: Vec<Place>,
}

/// What of a file isn't here yet.
#[derive(Default)]
pub struct Missing {
    pub fixes: Vec<Fix>,
    /// What the app can't do, one sentence each.
    pub by_hand: Vec<String>,
    /// How much of it is here already.
    pub here: usize,
    /// The list is from another distribution.
    pub other: bool,
}

// ---------- what is here ----------

fn word(pm: Pm) -> &'static str {
    match pm {
        Pm::Dnf => "dnf",
        Pm::Zypper => "zypper",
        Pm::Apt => "apt",
        Pm::Pacman => "pacman",
        Pm::None => "",
    }
}

/// Kernels and what names the distribution itself belong to the system of that PC. Keys are no packages.
fn of_system(name: &str) -> bool {
    const FIRST: [&str; 8] = ["kernel-", "linux-image", "linux-headers", "linux-modules", "linux-generic", "gpg-pubkey", "grub2-", "shim-"];
    const WHOLE: [&str; 6] = ["kernel", "linux", "linux-lts", "linux-zen", "linux-hardened", "basesystem"];
    FIRST.iter().any(|first| name.starts_with(first)) || WHOLE.contains(&name) || name.ends_with("-release") || name.contains("-release-")
}

/// "wine32:i386", as apt names a package for another kind of processor.
fn is_other(name: &str) -> bool {
    let fine = |arch: &str| !arch.is_empty() && arch.bytes().all(|b| b.is_ascii_alphanumeric());
    name.len() <= NAME && name.split_once(':').is_some_and(|(name, arch)| apps::is_package_name(name) && !name.starts_with('-') && fine(arch))
}

/// The packages that somebody asked for, and not those that came along with others.
#[derive(Default)]
struct Chosen {
    names: BTreeSet<String>,
    /// Those of them that no source has.
    foreign: Vec<String>,
    /// Those for another kind of processor.
    others: Vec<String>,
}

fn chosen(pc: &Pc, pm: Pm) -> Result<Chosen, String> {
    let ask = |cmd: &[&str]| pc.ask(120.0, &[], cmd);
    let names = |said: &Said| -> Result<BTreeSet<String>, String> {
        let all = said.out.lines().map(str::trim).filter(|name| apps::is_package_name(name) && !of_system(name)).map(String::from).collect();
        if said.code == 0 {
            Ok(all)
        } else {
            Err(tr!("the package manager doesn't say what is installed: {error}", error = printable(&said.errors, NAME)))
        }
    };
    match pm {
        Pm::Dnf => {
            let said = ask(&["dnf", "-C", "-q", "repoquery", "--userinstalled", "--qf", "%{name}\\n"]);
            Ok(Chosen { names: names(&said)?, ..Chosen::default() })
        }
        Pm::Apt => {
            let said = ask(&["apt-mark", "showmanual"]);
            let others = said.out.lines().map(str::trim).filter(|name| is_other(name)).map(String::from).collect();
            Ok(Chosen { names: names(&said)?, others, ..Chosen::default() })
        }
        Pm::Pacman => {
            // it ends with an error when there is none
            let foreign = pc.ask(60.0, &[], ["pacman", "-Qqem"]).out;
            let foreign = foreign.lines().map(str::trim).filter(|name| apps::is_package_name(name)).map(String::from).collect();
            Ok(Chosen { names: names(&ask(&["pacman", "-Qqen"]))?, foreign, ..Chosen::default() })
        }
        Pm::Zypper => {
            let all = names(&ask(&["rpm", "-qa", "--qf", "%{NAME}\\n"]))?;
            let text = pc.read("/var/lib/zypp/AutoInstalled").ok_or_else(|| tr!("zypper doesn't say which packages came along with others"))?;
            let along: BTreeSet<&str> = text.lines().map(str::trim).filter(|line| !line.starts_with('#')).collect();
            Ok(Chosen { names: all.into_iter().filter(|name| !along.contains(&name[..])).collect(), ..Chosen::default() })
        }
        Pm::None => Ok(Chosen::default()),
    }
}

fn flatpaks(pc: &Pc) -> Result<Vec<Flatpak>, String> {
    if !pc.have("flatpak") {
        return Ok(vec![]);
    }
    let said = pc.ask(60.0, &[], ["flatpak", "list", "--app", "--columns=installation,ref,origin,name"]);
    if said.code != 0 {
        return Err(tr!("Flatpak doesn't say what is installed: {error}", error = printable(&said.errors, NAME)));
    }
    let row = |line: &str| {
        let row: Vec<&str> = line.split('\t').map(str::trim).collect();
        let [place, one, from, name] = row[..] else { return None };
        let [id, _, branch] = one.split('/').collect::<Vec<_>>()[..] else { return None };
        let name = printable(if name.is_empty() { id } else { name }, NAME);
        Some(Flatpak { id: id.into(), branch: branch.into(), name, from: from.into(), mine: place == "user" }).filter(Flatpak::is_sound)
    };
    Ok(said.out.lines().filter_map(row).collect())
}

impl Flatpak {
    fn is_sound(&self) -> bool {
        is_app_id(&self.id) && is_remote(&self.from) && is_ref(&self.whole())
    }

    fn whole(&self) -> String {
        format!("{}/{}/{}", self.id, std::env::consts::ARCH, self.branch)
    }
}

fn snaps(pc: &Pc) -> Result<Vec<Snap>, String> {
    if !pc.have("snap") {
        return Ok(vec![]);
    }
    let said = pc.ask(60.0, &[], ["snap", "list"]);
    if said.code != 0 {
        return Err(tr!("Snap doesn't say what is installed: {error}", error = printable(&said.errors, NAME)));
    }
    let channels: BTreeMap<&str, &str> = said
        .out
        .lines()
        .skip(1)
        .filter_map(|line| {
            let row: Vec<&str> = line.split_whitespace().collect();
            Some((*row.first()?, *row.get(3)?))
        })
        .collect();
    let snap = |item: uninstall::Item| {
        // snap leaves out the end of a long one: "5.21/stable/…"
        let channel = channels.get(&item.key[..]).copied().unwrap_or_default().trim_end_matches("/…");
        // "latest/stable/ubuntu-26.04" is what came with one version of Ubuntu
        let usual = !is_channel(channel) || channel.starts_with("latest/stable");
        Snap { channel: if usual { USUAL } else { channel }.into(), classic: item.classic, name: item.key }
    };
    Ok(uninstall::snaps(pc, Some(said.out.clone())).into_iter().map(snap).collect())
}

/// Looks at everything that belongs into the file. An error says what couldn't be found out: half a list would be taken for a whole one.
fn look(pc: &Pc, system: &System) -> Result<Saved, String> {
    let Chosen { names: mut packages, foreign, others } = chosen(pc, system.pm)?;
    let menu: BTreeMap<String, String> =
        uninstall::items(pc, system).into_iter().filter(|item| item.kind == Kind::Package).map(|item| (item.key, item.name)).collect();
    packages.extend(menu.keys().filter(|name| !foreign.contains(name) && !of_system(name)).cloned());
    let package = |name: String| Package { app: menu.get(&name).map(|app| printable(app, NAME)).unwrap_or_default(), name };
    Ok(Saved {
        home: Home::of(pc),
        day: text::date(pc.now(), "%Y-%m-%d"),
        pm: word(system.pm).into(),
        packages: packages.into_iter().map(package).collect(),
        foreign,
        others,
        flatpaks: flatpaks(pc)?,
        snaps: snaps(pc)?,
        places: places::read(pc, system.pm),
    })
}

// ---------- the file ----------

/// Writes the list, and says what is in it.
pub fn save(pc: &Pc, system: &System, path: &Path) -> Result<String, String> {
    let saved = look(pc, system)?;
    if Saved::read(&saved.written()).is_none() {
        return Err(tr!("this app couldn't read the list again"));
    }
    // it says which programs somebody has
    files::keep_private(path, format!("{:#}\n", saved.written())).map_err(|e| text::reason(&e))?;
    Ok(saved.about())
}

pub fn open(path: &Path) -> Result<Saved, String> {
    let wrong = || tr!("this isn't a list of apps that this app has saved");
    let about = std::fs::metadata(path).map_err(|e| text::reason(&e))?;
    if !about.is_file() || about.len() > LARGEST {
        return Err(wrong());
    }
    let all: Value = std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok()).ok_or_else(wrong)?;
    if all["app"] != names::NAME || all["list"] != WHAT {
        return Err(wrong());
    }
    if all["form"].as_u64().is_none_or(|form| form > FORM) {
        return Err(tr!("it was saved by a newer version of the app"));
    }
    Saved::read(&all).ok_or_else(wrong)
}

impl Saved {
    fn written(&self) -> Value {
        json!({
            "app": names::NAME,
            "list": WHAT,
            "form": FORM,
            "day": self.day,
            "system": {
                "id": self.home.id,
                "name": self.home.name,
                "version": self.home.version,
                "codename": self.home.codename,
                "processor": self.home.processor,
            },
            "package manager": self.pm,
            "packages": self.packages.iter().map(|p| json!({"name": p.name, "app": p.app})).collect::<Vec<_>>(),
            "from no source": self.foreign,
            "for another processor": self.others,
            "flatpak": self.flatpaks.iter().map(|f| json!({"id": f.id, "branch": f.branch, "name": f.name, "from": f.from, "mine": f.mine})).collect::<Vec<_>>(),
            "snap": self.snaps.iter().map(|s| json!({"name": s.name, "channel": s.channel, "classic": s.classic})).collect::<Vec<_>>(),
            "sources": self.places.iter().map(Place::written).collect::<Vec<_>>(),
        })
    }

    /// None: something in it isn't what it should be. Everything that is told to a program later is looked at here.
    fn read(all: &Value) -> Option<Saved> {
        let text = |all: &Value, key: &str| all[key].as_str().map(|text| printable(text, NAME)).unwrap_or_default();
        let list = |key: &str| all[key].as_array().map(Vec::as_slice).unwrap_or_default();
        let package = |p: &Value| Some(Package { name: name_of_package(&p["name"])?, app: text(p, "app") });
        let flatpak = |f: &Value| {
            let one = |key: &str| f[key].as_str().map(String::from);
            Some(Flatpak { id: one("id")?, branch: one("branch")?, name: text(f, "name"), from: one("from")?, mine: f["mine"] == true })
                .filter(Flatpak::is_sound)
        };
        let snap = |s: &Value| {
            let name = s["name"].as_str().filter(|name| is_snap(name))?;
            let channel = s["channel"].as_str().filter(|channel| *channel == USUAL || is_channel(channel))?;
            Some(Snap { name: name.into(), channel: channel.into(), classic: s["classic"] == true })
        };
        let system = &all["system"];
        let word = |key: &str| text(system, key).chars().filter(|c| c.is_ascii_alphanumeric() || "._-".contains(*c)).collect::<String>();
        Some(Saved {
            home: Home {
                id: word("id"),
                name: text(system, "name"),
                version: word("version"),
                codename: word("codename"),
                processor: word("processor"),
            },
            day: text(all, "day"),
            pm: text(all, "package manager"),
            packages: list("packages").iter().map(package).collect::<Option<_>>()?,
            foreign: list("from no source").iter().map(name_of_package).collect::<Option<_>>()?,
            others: list("for another processor")
                .iter()
                .map(|name| name.as_str().filter(|name| is_other(name)).map(String::from))
                .collect::<Option<_>>()?,
            flatpaks: list("flatpak").iter().map(flatpak).collect::<Option<_>>()?,
            snaps: list("snap").iter().map(snap).collect::<Option<_>>()?,
            places: list("sources").iter().map(Place::read).collect::<Option<_>>()?,
        })
    }

    /// What is in it, in words.
    pub fn about(&self) -> String {
        let mut parts = vec![];
        let mut add = |n: usize, text: String| parts.extend((n > 0).then_some(text));
        let n = self.packages.len();
        add(n, trn!("{n} package", "{n} packages", n));
        let n = self.flatpaks.len();
        add(n, trn!("{n} Flatpak app", "{n} Flatpak apps", n));
        let n = self.snaps.len();
        add(n, trn!("{n} Snap app", "{n} Snap apps", n));
        let (closed, places): (Vec<&Place>, Vec<&Place>) = self.places.iter().partition(|place| place.how == Err(Why::Closed));
        let n = places.len();
        add(n, trn!("{n} source of software", "{n} sources of software", n));
        let all = if parts.is_empty() { tr!("nothing") } else { words::some_of(&parts, parts.len()) };
        if closed.is_empty() {
            return all;
        }
        let names = closed.iter().map(|place| &place.name[..]).collect::<Vec<_>>().join(", ");
        format!("{all}. {}", tr!("Only the administrator can read these files, so what is in them isn't in the list: {names}", names))
    }

    /// Where and when it was made.
    pub fn from(&self) -> String {
        tr!("{system}, saved on {day}", system = self.home.name, day = self.day)
    }

    // ---------- what of it is missing here ----------

    pub fn missing(&self, pc: &Pc, system: &System) -> Result<Missing, String> {
        let home = Home::of(pc);
        let mut found = Missing { other: home.id != self.home.id || word(system.pm) != self.pm, ..Missing::default() };
        let here = sources::read(pc, system.pm);
        self.add_sources(pc, &home, &here, &mut found);
        self.add_flatpaks(pc, &here, &mut found)?;
        self.add_snaps(pc, &mut found)?;
        self.add_packages(pc, system, &mut found)?;
        Ok(found)
    }

    fn add_sources(&self, pc: &Pc, home: &Home, here: &[sources::Source], found: &mut Missing) {
        let (mut other, mut set_up) = (vec![], vec![]);
        for place in self.places.iter().filter(|place| place.tool != Tool::Flatpak) {
            if place.how == Err(Why::Closed) {
                found.by_hand.push(tr!("Set up by hand what stood in {name}: only the administrator could read it.", name = place.name));
                continue;
            }
            let moved = place.clone().moved(&self.home, home);
            let all = || here.iter().filter(|s| moved.is(s));
            if let Some(same) = all().find(|s| s.on).or_else(|| all().next()) {
                match turn_on(same, &place.name) {
                    _ if same.on => found.here += 1,
                    Some(fix) if found.fixes.iter().any(|other| other.id == fix.id) => {} // both are in one file, and go on together
                    Some(fix) => found.fixes.push(fix),
                    None => found.by_hand.push(tr!("The source {name} is turned off. Turn it on by hand if you need it.", name = place.name)),
                }
                continue;
            }
            if found.other {
                other.push(place.name.clone());
                continue;
            }
            let by_hand = |why: Why| {
                tr!("The source {name} ({address}) has to be set up by hand: {why}.", name = place.name, address = place.address, why = why.words())
            };
            let fix = match (moved.collection(), moved.action(), &moved.how) {
                (.., Err(Why::Extra)) if place.id == "epel" && ["almalinux", "rocky", "centos"].contains(&&home.id[..]) => {
                    let about = tr!("Packages that Fedora's volunteers build for this system. It comes with a package of the distribution.");
                    Ok(codecs::install(&["epel-release".into()], None, tr!("Set up {name}", name = "EPEL"), about))
                }
                (Some(collection), ..) => codecs::set_up(pc, collection).ok_or(Why::Other),
                (None, Some(_), _) if moved.is_twice(here, &set_up) => Err(Why::Twice),
                (None, Some(action), _) => {
                    let mut note = vec![[&[moved.target()][..], &moved.parts()].concat().join(" ")];
                    let keys = moved.keys();
                    if !keys.is_empty() {
                        note.push(tr!("Its key is loaded from {address}.", address = keys.join(", ")));
                    }
                    if moved.brings_key() {
                        note.push(tr!("Its key came along in the file."));
                    }
                    let title = tr!("Set up {name}", name = moved.name);
                    Ok(source_step(Fix::admin(action, title, String::new()), note))
                }
                (None, None, Err(why)) => Err(*why),
                (None, None, Ok(_)) => Err(Why::Other),
            };
            match fix {
                Ok(fix) => {
                    found.fixes.push(Fix { group: SOURCES.into(), ..fix });
                    set_up.push(moved);
                }
                Err(why) => found.by_hand.push(by_hand(why)),
            }
        }
        if !other.is_empty() {
            found.by_hand.push(tr!(
                "The list is from another system, so its sources don't fit here: {names}. Look on their web pages for one that does.",
                names = other.join(", ")
            ));
        }
    }

    fn add_flatpaks(&self, pc: &Pc, here: &[sources::Source], found: &mut Missing) -> Result<(), String> {
        if self.flatpaks.is_empty() {
            return Ok(());
        }
        if !pc.have("flatpak") {
            let about = trn!(
                "{n} Flatpak app is in the list. It is shown once Flatpak is here.",
                "{n} Flatpak apps are in the list. They are shown once Flatpak is here.",
                self.flatpaks.len()
            );
            let fix = codecs::install(&["flatpak".into()], None, tr!("Install {name}", name = "Flatpak"), about);
            found.fixes.push(Fix { group: SOURCES.into(), ..fix });
            return Ok(());
        }
        let there: BTreeSet<String> = flatpaks(pc)?.into_iter().map(|f| f.id).collect();
        let remotes: Vec<&sources::Source> = here.iter().filter(|s| s.tool == Tool::Flatpak && s.on).collect();
        let mut nowhere: BTreeMap<&str, Vec<&Flatpak>> = BTreeMap::new();
        for app in &self.flatpaks {
            let all: Vec<&&sources::Source> = remotes.iter().filter(|s| s.id == app.from).collect();
            if there.contains(&app.id) {
                found.here += 1;
            } else if let Some(remote) = all.iter().find(|s| s.mine == app.mine).or(all.first()) {
                let fix = newapps::known(&app.whole(), &app.name, &app.from, remote.mine);
                let note = tr!("{id}, from {store}", id = app.id, store = app.from);
                let confirm = if remote.checked { String::new() } else { unchecked(&remote.name) };
                let note = [&note, &confirm].into_iter().filter(|text| !text.is_empty()).cloned().collect::<Vec<_>>().join("\n");
                found.fixes.push(Fix { note, confirm, group: FLATPAKS.into(), ..fix });
            } else {
                nowhere.entry(&app.from).or_default().push(app);
            }
        }
        for (from, apps) in nowhere {
            let off: Vec<&sources::Source> = here.iter().filter(|s| s.tool == Tool::Flatpak && !s.on && s.id == from).collect();
            let off = off.iter().find(|s| apps.iter().any(|app| app.mine == s.mine)).or(off.first()).and_then(|s| turn_on(s, &s.name));
            // Flatpak leaves one that is here as it is, also when it is turned off
            if let Some(fix) = off.or_else(|| (from == "flathub").then(|| newapps::flathub(apps.iter().all(|app| app.mine)))) {
                let about = trn!(
                    "{n} app of the list comes from there. It is shown afterwards.",
                    "{n} apps of the list come from there. They are shown afterwards.",
                    apps.len()
                );
                found.fixes.push(Fix { note: format!("{about}\n{}", fix.note), group: SOURCES.into(), ..fix });
            } else {
                let names = apps.iter().map(|app| &app.name[..]).collect::<Vec<_>>().join(", ");
                found.by_hand.push(tr!("Flatpak has no source with the name {name} here. These came from there: {names}.", name = from, names));
            }
        }
        Ok(())
    }

    fn add_snaps(&self, pc: &Pc, found: &mut Missing) -> Result<(), String> {
        if self.snaps.is_empty() {
            return Ok(());
        }
        if !pc.have("snap") {
            let names = self.snaps.iter().map(|snap| &snap.name[..]).collect::<Vec<_>>().join(", ");
            found.by_hand.push(tr!("Snap isn't on this PC. These came from its store: {names}.", names));
            return Ok(());
        }
        let there: BTreeSet<String> = snaps(pc)?.into_iter().map(|snap| snap.name).collect();
        for snap in &self.snaps {
            if there.contains(&snap.name) {
                found.here += 1;
                continue;
            }
            let mut note = vec![];
            if snap.channel != USUAL {
                note.push(tr!("From the channel {channel}", channel = snap.channel));
            }
            let mut fix = newapps::known_snap(&snap.name, &snap.channel, snap.classic);
            if snap.classic {
                note.push(tr!("It runs without a sandbox, so it can reach everything that you can."));
                fix.confirm = tr!("{name} runs without a sandbox, so it can reach everything that you can.", name = snap.name);
            }
            found.fixes.push(Fix { note: note.join("\n"), group: SNAPS.into(), ..fix });
        }
        Ok(())
    }

    fn add_packages(&self, pc: &Pc, system: &System, found: &mut Missing) -> Result<(), String> {
        if !self.foreign.is_empty() {
            let names = self.foreign.join(", ");
            found.by_hand.push(tr!("These packages came from no source, so they have to be built or downloaded again: {names}.", names));
        }
        if !self.others.is_empty() {
            found.by_hand.push(tr!(
                "These packages are for another kind of processor, which apt has to be told first with \"dpkg --add-architecture\": {names}.",
                names = self.others.join(", ")
            ));
        }
        if self.packages.is_empty() {
            return Ok(());
        }
        if system.pm == Pm::None {
            found.by_hand.push(tr!("This system isn't made of single packages, so those of the list can't be installed here."));
            return Ok(());
        }
        let there = apps::installed_packages(pc, system.pm);
        if there.is_empty() {
            return Err(tr!("the package manager doesn't say what is installed"));
        }
        for package in &self.packages {
            if there.contains(&package.name) {
                found.here += 1;
                continue;
            }
            let (title, note, group) = match package.app.is_empty() {
                true => (package.name.clone(), String::new(), PACKAGES),
                false => (package.app.clone(), package.name.clone(), APPS),
            };
            // hundreds of them stay folded
            let app = if group == PACKAGES { tr!("The whole list") } else { String::new() };
            found.fixes.push(Fix { group: group.into(), app, ..codecs::install(std::slice::from_ref(&package.name), None, title, note) });
        }
        Ok(())
    }
}

fn name_of_package(name: &Value) -> Option<String> {
    name.as_str().filter(|name| apps::is_package_name(name) && !name.starts_with('-') && name.len() <= NAME).map(String::from)
}

fn unchecked(name: &str) -> String {
    tr!("The packages of {name} aren't checked. Whoever controls that server, or the way to it, controls this PC.", name)
}

/// None: it is on, or somebody has to do it by hand. The address is the one here, which can be another one than that in the list.
fn turn_on(s: &sources::Source, name: &str) -> Option<Fix> {
    if s.on {
        return None;
    }
    let title = tr!("Turn on {name}", name);
    let fix = match s.own_command() {
        Some(command) => Fix::own(format!("flatpak-remote {}", s.id), title, "", job(move |pc, emit| pc.stream(&command, emit))),
        None => Fix::admin(s.switch.as_ref()?, title, String::new()),
    };
    let fine = s.checked && !s.loose;
    let mut note = vec![s.address.clone(), tr!("It is set up here, but turned off.")];
    if s.together > 1 {
        note.push(tr!("All {n} sources in the file {file} go with it.", n = s.together, file = s.file));
    }
    if !fine {
        note.push(unchecked(name));
    }
    Some(source_step(Fix { confirm: if fine { String::new() } else { unchecked(name) }, ..fix }, note))
}

fn source_step(fix: Fix, note: Vec<String>) -> Fix {
    Fix { note: note.join("\n"), group: SOURCES.into(), record: "tool".into(), ..fix }
}

/// The steps for what is ticked. All packages go in one, because the package manager works out only once then what they need. Sources come alone
/// and first: what is in them isn't known before. The second part is what has to wait for them.
pub fn steps(ticked: Vec<Fix>) -> (Vec<Fix>, Vec<Fix>) {
    let (sources, others): (Vec<Fix>, Vec<Fix>) = ticked.into_iter().partition(|fix| fix.group == SOURCES);
    if !sources.is_empty() {
        return (sources, others);
    }
    let (packages, mut steps): (Vec<Fix>, Vec<Fix>) = others.into_iter().partition(|fix| [APPS, PACKAGES].contains(&&fix.group[..]));
    let names: Vec<String> = packages.iter().filter_map(|fix| fix.id.strip_prefix("install ")).map(String::from).collect();
    if !names.is_empty() {
        let title = trn!("Install {n} package", "Install {n} packages", names.len());
        steps.insert(0, codecs::install(&names, None, title, String::new()));
    }
    (steps, vec![])
}

#[cfg(test)]
mod tests {
    use super::*;

    const REMOTES: &str = "flathub\tFlathub\thttps://dl.flathub.org/repo/\tsystem\nmore\tMore\thttps://example.org/repo/\tuser\n";

    fn bench(id: &str) -> (tempfile::TempDir, Pc) {
        let room = tempfile::tempdir().expect("a folder");
        let pc = Pc::pretend(room.path());
        pc.put("/etc/os-release", format!("ID={id}\nPRETTY_NAME=\"A fine system\"\nVERSION_ID=45\n"));
        (room, pc)
    }

    fn on(pm: Pm) -> System {
        System { pm, ..System::default() }
    }

    fn old() -> (tempfile::TempDir, Saved) {
        let (room, pc) = bench("fedora");
        pc.put("/etc/yum.repos.d/one.repo", "[one]\nname=One\nbaseurl=https://example.org/one\ngpgcheck=1\ngpgkey=https://example.org/k\n[two]\nname=Two\nbaseurl=http://example.org/two\ngpgcheck=1\n");
        pc.put("/usr/share/applications/editor.desktop", "[Desktop Entry]\nType=Application\nName=The Editor\nExec=editor\n");
        let arch = std::env::consts::ARCH;
        let apps = format!(
            "system\torg.example.One/{arch}/stable\tflathub\tOne\nuser\torg.example.Two/{arch}/beta\tmore\tTwo\nuser\torg.example.Three/{arch}/stable\tgone\t\n"
        );
        let pc = pc.programs(&[
            ("dnf -C -q repoquery --userinstalled", 0, "kernel-core\n\neditor\nhtop\nfedora-release-common\nrpmfusion-free-release\n"),
            ("flatpak list --app", 0, &apps),
            ("flatpak remotes", 0, REMOTES),
            ("flatpak", 0, ""),
            ("snap list", 0, "Name  Version  Rev  Tracking  Publisher  Notes\ntodo  1  5  latest/edge  me  -\ncode  2  6  latest/stable/ubuntu-26.04  me  classic\ncore24  1  7  latest/stable  canonical  base\n"),
            ("rpm -qf", 0, "editor\n"),
            ("rpm -q --qf %{NAME}\t%{VERSION}\t%{LONGSIZE}\n", 0, "editor\t1\t1000\n"),
            ("snap", 0, ""),
        ]);
        let saved = look(&pc, &on(Pm::Dnf)).expect("all of it");
        (room, saved)
    }

    #[test]
    fn what_goes_into_the_file() {
        let (room, saved) = old();
        assert_eq!(
            saved.packages,
            [Package { name: "editor".into(), app: "The Editor".into() }, Package { name: "htop".into(), app: String::new() }]
        );
        assert_eq!(
            saved.flatpaks.iter().map(|f| (&f.name[..], f.mine)).collect::<Vec<_>>(),
            [("One", false), ("Two", true), ("org.example.Three", true)]
        );
        assert_eq!(
            saved.snaps.iter().map(|s| (&s.name[..], &s.channel[..], s.classic)).collect::<Vec<_>>(),
            [("todo", "latest/edge", false), ("code", USUAL, true)]
        );
        assert_eq!(saved.about(), "2 packages, 3 Flatpak apps, 2 Snap apps, 4 sources of software");
        assert_eq!(Saved::read(&saved.written()).as_ref(), Some(&saved));
        // the file belongs to nobody else, and says nothing about whose it is
        let (_room, pc) = bench("arch");
        let path = room.path().join("list.json");
        assert_eq!(
            save(&pc.programs(&[("pacman -Qqen", 0, "linux\nhtop\n"), ("pacman -Qqem", 1, "")]), &on(Pm::Pacman), &path).as_deref(),
            Ok("1 package")
        );
        assert_eq!(std::os::unix::fs::MetadataExt::mode(&path.metadata().unwrap()) & 0o777, 0o600);
        assert_eq!(open(&path).unwrap().packages.len(), 1);
        // half a list isn't one
        let (_room, pc) = bench("arch");
        assert!(look(&pc.programs(&[("pacman -Qqen", 1, "htop\n")]), &on(Pm::Pacman)).unwrap_err().starts_with("the package manager doesn't say"));
    }

    #[test]
    fn what_is_missing_on_the_same_system() {
        let (_room, saved) = old();
        let (_room, pc) = bench("fedora");
        let pc = pc.programs(&[("flatpak list --app", 0, ""), ("flatpak remotes", 0, REMOTES), ("flatpak", 0, ""), ("rpm -qa", 0, "bash\nhtop\n")]);
        let found = saved.missing(&pc, &on(Pm::Dnf)).unwrap();
        let all: Vec<(&str, &str, &str)> =
            found.fixes.iter().map(|fix| (&fix.group[..], &fix.title[..], fix.id.split(' ').next().unwrap())).collect();
        assert_eq!(
            all,
            [
                (SOURCES, "Set up One", "add-source"),
                (FLATPAKS, "Install One", "flatpak-app"),
                (FLATPAKS, "Install Two", "flatpak-install"),
                (APPS, "The Editor", "install"),
            ]
        );
        assert_eq!((found.here, found.other), (1, false));
        assert_eq!(
            found.by_hand,
            [
                "The source Two (http://example.org/two) has to be set up by hand: its address begins with http and not with https.",
                "Flatpak has no source with the name gone here. These came from there: org.example.Three.",
                "Snap isn't on this PC. These came from its store: todo, code.",
            ]
        );
        assert!(
            found.fixes[0]
                .id
                .starts_with("add-source dnf id=one name=T25l baseurl=https://example.org/one signed=packages key=https://example.org/k")
        );
        assert_eq!(found.fixes[0].note, "https://example.org/one\nIts key is loaded from https://example.org/k.");
        let (first, wait) = steps(found.fixes.clone());
        assert_eq!((first.len(), wait.len()), (1, 3), "a source first, and alone");
        let (all, wait) = steps(wait);
        assert_eq!((all.iter().map(|fix| &fix.id[..7]).collect::<Vec<_>>(), wait.len()), (vec!["install", "flatpak", "flatpak"], 0));
    }

    #[test]
    fn what_is_missing_on_another_system() {
        let (_room, saved) = old();
        let (_room, pc) = bench("debian");
        let pc = pc.programs(&[("dpkg-query -W", 0, "ii \tbash\nii \thtop\nrc \teditor\n"), ("snap list", 0, ""), ("snap", 0, "")]);
        let found = saved.missing(&pc, &on(Pm::Apt)).unwrap();
        assert!(found.other);
        assert_eq!(
            found.by_hand[0],
            "The list is from another system, so its sources don't fit here: One, Two. Look on their web pages for one that does."
        );
        let all: Vec<&str> = found.fixes.iter().map(|fix| &fix.title[..]).collect();
        assert_eq!(all, ["Install Flatpak", "Install todo", "Install code", "The Editor"]);
        assert_eq!(found.fixes[1].id, "snap-app install todo latest/edge strict");
        assert_eq!(
            (&found.fixes[2].id[..], &found.fixes[2].note[..]),
            ("snap-app install code usual classic", "It runs without a sandbox, so it can reach everything that you can.")
        );
        // a system made of one image
        let (_room, pc) = bench("steamos");
        let found = saved.missing(&pc.programs(&[("flatpak remotes", 0, ""), ("flatpak", 0, "")]), &on(Pm::None)).unwrap();
        assert_eq!(found.fixes.iter().map(|fix| &fix.title[..]).collect::<Vec<_>>(), ["Add Flathub"]);
        assert!(found.fixes[0].note.starts_with("1 app of the list comes from there. It is shown afterwards.\n"));
        assert!(found.by_hand.iter().any(|line| line.starts_with("This system isn't made of single packages")));
    }

    #[test]
    fn more_that_has_to_be_done_by_hand() {
        let (_room, pc) = bench("debian");
        let pc = pc.programs(&[
            ("apt-mark showmanual", 0, "htop\nwine32:i386\n"),
            ("snap list", 0, "Name  Version  Rev  Tracking  Publisher  Notes\nlxd  1  5  5.21/stable/…  me  -\n"),
            ("snap", 0, ""),
        ]);
        let saved = look(&pc, &on(Pm::Apt)).unwrap();
        assert_eq!((&saved.snaps[0].channel[..], &saved.others[..]), ("5.21/stable", &["wine32:i386".to_string()][..]));
        assert_eq!(Saved::read(&saved.written()).as_ref(), Some(&saved));
        let pc = pc.programs(&[("dpkg-query -W", 0, "ii \tbash\n"), ("snap list", 0, ""), ("snap", 0, "")]);
        let found = saved.missing(&pc, &on(Pm::Apt)).unwrap();
        assert_eq!(
            found.by_hand,
            ["These packages are for another kind of processor, which apt has to be told first with \"dpkg --add-architecture\": wine32:i386."]
        );
        // EPEL comes with a package
        let place = |id: &str| Place { tool: Tool::Dnf, id: id.into(), name: id.into(), address: "https://example.org".into(), how: Err(Why::Extra) };
        let (_room, pc) = bench("almalinux");
        let home = Home { id: "almalinux".into(), ..Home::default() };
        let saved =
            Saved { home, pm: "dnf".into(), places: vec![place("epel"), place("crb")], packages: vec![], others: vec![], snaps: vec![], ..saved };
        let found = saved.missing(&pc.programs(&[("dnf --dump-repo-config=*", 0, "")]), &on(Pm::Dnf)).unwrap();
        assert_eq!(found.fixes.iter().map(|fix| (&fix.id[..], &fix.group[..])).collect::<Vec<_>>(), [("install epel-release", SOURCES)]);
        assert_eq!(
            found.by_hand,
            ["The source crb (https://example.org) has to be set up by hand: it belongs to the distribution, which doesn't turn it on by itself."]
        );
    }

    #[test]
    fn a_source_that_is_there() {
        let (_room, saved) = old();
        let (_room, pc) = bench("fedora");
        pc.put(
            "/etc/yum.repos.d/one.repo",
            "[one]\nname=One\nbaseurl=https://example.org/one\nenabled=0\n[another]\nname=Two\nbaseurl=http://example.org/two\n",
        );
        let head = |id: &str| format!("======== \"{id}\" repository configuration: ========\nname = {id}\nenabled = {}\n", u8::from(id == "another"));
        let dump = format!("{}baseurl = https://example.org/one\n{}baseurl = http://example.org/two\n", head("one"), head("another"));
        let pc = pc.programs(&[("rpm -qa", 0, "bash\nhtop\neditor\n"), ("dnf --dump-repo-config=*", 0, &dump)]);
        let saved = Saved { flatpaks: vec![], snaps: vec![], ..saved };
        let found = saved.missing(&pc, &on(Pm::Dnf)).unwrap();
        assert_eq!((found.here, found.by_hand), (3, vec![]));
        assert_eq!(found.fixes.iter().map(|fix| (&fix.title[..], &fix.id[..])).collect::<Vec<_>>(), [("Turn on One", "source dnf on one")]);
        // no answer isn't the same as nothing
        let (_room, pc) = bench("fedora");
        assert!(saved.missing(&pc, &on(Pm::Dnf)).is_err());
    }

    /// Adding it once more would leave it off.
    #[test]
    fn a_flathub_that_is_turned_off() {
        let (_room, saved) = old();
        let saved = Saved { places: vec![], packages: vec![], snaps: vec![], ..saved };
        let (_room, pc) = bench("steamos");
        let off =
            "flathub\tFlathub\thttps://dl.flathub.org/repo/\tsystem,disabled\nmore\tMore\thttps://example.org/repo/\tuser,disabled,no-gpg-verify\n";
        let pc = pc.programs(&[("flatpak list --app", 0, ""), ("flatpak remotes", 0, off), ("flatpak", 0, "")]);
        let found = saved.missing(&pc, &on(Pm::None)).unwrap();
        let all: Vec<(&str, &str, bool)> = found.fixes.iter().map(|fix| (&fix.title[..], &fix.id[..], fix.confirm.is_empty())).collect();
        assert_eq!(all, [("Turn on Flathub", "source flatpak on flathub", true), ("Turn on More", "flatpak-remote more", false)]);
        assert!(found.fixes[0].note.starts_with("1 app of the list comes from there. It is shown afterwards.\nhttps://dl.flathub.org/repo/\n"));
    }

    #[test]
    fn each_one_that_is_off_has_its_own_step() {
        let (_room, saved) = old();
        let more = Flatpak { from: "third".into(), ..saved.flatpaks[1].clone() };
        let saved = Saved { places: vec![], packages: vec![], snaps: vec![], flatpaks: vec![saved.flatpaks[1].clone(), more], ..saved };
        let (_room, pc) = bench("steamos");
        let off = "more\tMore\thttps://example.org/repo/\tuser,disabled,no-gpg-verify\nthird\tThird\thttps://example.org/3/\tuser,disabled\n";
        let pc = pc.programs(&[("flatpak list --app", 0, ""), ("flatpak remotes", 0, off), ("flatpak", 0, "")]);
        let found = saved.missing(&pc, &on(Pm::None)).unwrap();
        assert_eq!(found.fixes.iter().map(|fix| &fix.id[..]).collect::<Vec<_>>(), ["flatpak-remote more", "flatpak-remote third"]);
        assert_eq!(found.fixes[0].confirm, "The packages of More aren't checked. Whoever controls that server, or the way to it, controls this PC.");
        // two sources in one file of apt go on together
        let (_room, pc) = bench("debian");
        let line = |suite: &str| format!("deb https://example.org/apt {suite} main\n");
        pc.put("/etc/apt/sources.list.d/tool.list.disabled", line("stable") + &line("beta"));
        let place = |suite: &str| Place {
            tool: Tool::Apt,
            id: suite.into(),
            name: suite.into(),
            address: "https://example.org/apt".into(),
            how: Ok(vec!["uri=https://example.org/apt".into(), format!("suites={suite}"), "keytext=aw==".into()]),
        };
        let home = Home { id: "debian".into(), ..Home::default() };
        let saved = Saved { home, pm: "apt".into(), flatpaks: vec![], places: vec![place("stable"), place("beta")], ..saved };
        let found = saved.missing(&pc.clone().programs(&[]), &on(Pm::Apt)).unwrap();
        assert_eq!(found.fixes.iter().map(|fix| &fix.title[..]).collect::<Vec<_>>(), ["Turn on stable"]);
        // and the question about a new one also says which part of it
        std::fs::remove_file(pc.path("/etc/apt/sources.list.d/tool.list.disabled")).unwrap();
        let found = saved.missing(&pc.clone().programs(&[]), &on(Pm::Apt)).unwrap();
        assert!(found.fixes[1].note.starts_with("https://example.org/apt beta\n"), "{}", found.fixes[1].note);
        // apt stops working with two that only differ in their parts
        let part = |suite: &str, part: &str| {
            let one = place(suite);
            Place { how: one.how.map(|how| [how, vec![format!("parts={part}")]].concat()), id: part.into(), name: part.into(), ..one }
        };
        let saved = Saved { places: vec![part("stable", "main"), part("stable", "extra"), part("beta", "main")], ..saved };
        let look = || {
            let found = saved.missing(&pc.clone().programs(&[]), &on(Pm::Apt)).unwrap();
            (found.fixes.iter().map(|fix| fix.title.clone()).collect::<Vec<_>>(), found.by_hand, found.here)
        };
        let (fixes, by_hand, _) = look();
        assert_eq!(fixes, ["Set up main", "Set up main"]);
        assert!(by_hand.len() == 1 && by_hand[0].starts_with("The source extra (https://example.org/apt) has to be set up by hand: there is one"));
        // one that is here, with a slash at the end
        pc.put("/etc/apt/sources.list.d/own.list", "deb [signed-by=/x] https://example.org/apt/ stable main\n");
        let (fixes, by_hand, here) = look();
        assert_eq!((fixes, by_hand.len(), here), (vec!["Set up main".to_string()], 1, 1));
    }

    #[test]
    fn a_file_with_sources_that_was_closed() {
        let (_room, saved) = old();
        let (name, address) = ("/etc/yum.repos.d/work.repo".to_string(), String::new());
        let place = Place { tool: Tool::Dnf, id: "work.repo".into(), name, address, how: Err(Why::Closed) };
        let saved = Saved { places: vec![place], packages: vec![], flatpaks: vec![], snaps: vec![], ..saved };
        assert!(
            saved.about().ends_with("Only the administrator can read these files, so what is in them isn't in the list: /etc/yum.repos.d/work.repo")
        );
        let (_room, pc) = bench("fedora");
        let found = saved.missing(&pc.programs(&[("dnf --dump-repo-config=*", 0, "")]), &on(Pm::Dnf)).unwrap();
        assert_eq!(found.by_hand, ["Set up by hand what stood in /etc/yum.repos.d/work.repo: only the administrator could read it."]);
    }

    /// Whoever says yes sees the address and the keys that are used.
    #[test]
    fn a_list_that_says_two_things() {
        let (_room, saved) = old();
        let how = ["baseurl=https://example.com/other", "signed=packages", "key=https://example.org/k", "keytext=aw=="].map(String::from);
        let place = Place { how: Ok(how.into()), address: "https://example.org/fine".into(), ..saved.places[0].clone() };
        let saved = Saved { places: vec![place], packages: vec![], flatpaks: vec![], snaps: vec![], ..saved };
        let (_room, pc) = bench("fedora");
        let found = saved.missing(&pc.programs(&[("dnf --dump-repo-config=*", 0, "")]), &on(Pm::Dnf)).unwrap();
        assert_eq!(found.fixes[0].note, "https://example.com/other\nIts key is loaded from https://example.org/k.\nIts key came along in the file.");
    }

    #[test]
    fn a_file_that_somebody_has_changed() {
        let (room, saved) = old();
        let path = room.path().join("list.json");
        let write = |all: &Value| std::fs::write(&path, all.to_string()).unwrap();
        write(&saved.written());
        assert_eq!(open(&path).as_ref(), Ok(&saved));
        let bad = |change: &dyn Fn(&mut Value)| {
            let mut all = saved.written();
            change(&mut all);
            write(&all);
            open(&path).unwrap_err()
        };
        let wrong = "this isn't a list of apps that this app has saved";
        assert_eq!(bad(&|all| all["packages"][0]["name"] = "--now".into()), wrong);
        assert_eq!(bad(&|all| all["packages"][0]["name"] = "a b".into()), wrong);
        assert_eq!(bad(&|all| all["flatpak"][0]["from"] = "-y".into()), wrong);
        assert_eq!(bad(&|all| all["snap"][0]["channel"] = "x".into()), wrong);
        assert_eq!(bad(&|all| all["sources"][0]["how"] = json!(["a\nb"])), wrong);
        assert_eq!(bad(&|all| all["list"] = "another".into()), wrong);
        assert_eq!(bad(&|all| all["form"] = 2.into()), "it was saved by a newer version of the app");
        std::fs::write(&path, "no").unwrap();
        assert_eq!(open(&path).unwrap_err(), wrong);
        assert!(open(&room.path().join("nothing")).is_err() && open(room.path()).is_err());
    }
}
