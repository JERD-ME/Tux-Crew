// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What a PC needs to play the usual kinds of video. Some distributions leave a part of it out because of patents, and then it comes from a
//! collection of packages next to them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crew_base::installs::Collection;
use crew_base::sandboxes::is_remote;
use crew_base::system::os_release;

use crate::pc::{Pc, Stopper};
use crate::report::Report;
use crate::step::{Fix, Mark};
use crate::system::{Pm, System, is_one_image};
use crate::{newapps, permissions, sources, tr, trn};

/// The add-ons with the codecs for Flatpak apps.
const ADD_ONS: [&str; 2] = ["org.freedesktop.Platform.codecs-extra", "org.freedesktop.Platform.ffmpeg-full"];

/// What is missing, and where the first part of it comes from if the distribution doesn't have that.
#[derive(Debug, Default, PartialEq)]
struct Lacks {
    /// For browsers and most players.
    main: Vec<String>,
    /// For programs that play with GStreamer.
    more: Vec<String>,
    from: Option<Collection>,
}

/// name: of a package. Is it that word and a number, such as "libavcodec62"?
fn numbered(name: &str, word: &str) -> bool {
    name.strip_prefix(word)
        .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()) && rest.bytes().all(|b| b.is_ascii_digit() || b == b'_'))
}

/// have: the packages that are there, each with who made it.
fn lacks(pm: Pm, have: &BTreeMap<String, String>) -> Lacks {
    let has = |name: &str| have.contains_key(name);
    let of = |base: &str, names: [&str; 4]| -> Vec<String> {
        if has(base) { names.into_iter().filter(|name| !has(name)).map(String::from).collect() } else { vec![] }
    };
    match pm {
        Pm::Dnf => {
            let main = if has("ffmpeg-libs") || has("libavcodec-freeworld") { vec![] } else { vec!["libavcodec-freeworld".to_string()] };
            let mut more = of(
                "gstreamer1",
                ["gstreamer1-plugin-libav", "gstreamer1-plugins-good", "gstreamer1-plugins-bad-free", "gstreamer1-plugins-ugly-free"],
            );
            more.retain(|name| !(name == "gstreamer1-plugin-libav" && has("gstreamer1-libav"))); // another name of the same
            Lacks { from: (!main.is_empty()).then_some(Collection::FusionFree), main, more }
        }
        Pm::Zypper => {
            // the distribution has them too, but without the kinds that matter
            let codecs = |name: &str| numbered(name, "libavcodec") || name == "ffmpeg" || numbered(name, "ffmpeg-");
            let whole = |maker: &str| maker.to_lowercase().contains("packman");
            let mut main: Vec<String> = have.iter().filter(|(name, maker)| codecs(name) && !whole(maker)).map(|(name, _)| name.clone()).collect();
            if !have.keys().any(|name| codecs(name)) {
                main.push("ffmpeg".into());
            }
            let more = of("gstreamer", ["gstreamer-plugins-libav", "gstreamer-plugins-good", "gstreamer-plugins-bad", "gstreamer-plugins-ugly"]);
            Lacks { from: (!main.is_empty()).then_some(Collection::Packman), main, more }
        }
        Pm::Apt => {
            let there = have.keys().any(|name| numbered(name, "libavcodec") || numbered(name, "libavcodec-extra"));
            let more = ["gstreamer1.0-libav", "gstreamer1.0-plugins-good", "gstreamer1.0-plugins-bad", "gstreamer1.0-plugins-ugly"];
            Lacks { main: if there { vec![] } else { vec!["ffmpeg".into()] }, more: of("libgstreamer1.0-0", more), from: None }
        }
        Pm::Pacman => {
            let main = if has("ffmpeg") { vec![] } else { vec!["ffmpeg".into()] };
            Lacks { main, more: of("gstreamer", ["gst-libav", "gst-plugins-good", "gst-plugins-bad", "gst-plugins-ugly"]), from: None }
        }
        Pm::None => Lacks::default(),
    }
}

/// The packages that have to do with it. None: the package manager doesn't say.
fn there(pc: &Pc, pm: Pm) -> Option<BTreeMap<String, String>> {
    let said = match pm {
        Pm::Dnf | Pm::Zypper => pc.ask(60.0, &[], ["rpm", "-qa", "--qf", "%{NAME}\\t%{VENDOR}\\n", "ffmpeg*", "libavcodec*", "gstreamer*"]),
        Pm::Apt => {
            let form = "${db:Status-Abbrev}\\t${Package}\\t${Maintainer}\\n";
            pc.ask(60.0, &[], ["dpkg-query", "-W", "-f", form, "ffmpeg*", "libavcodec*", "libgstreamer1.0-0*", "gstreamer1.0-*"])
        }
        Pm::Pacman => {
            let names = ["ffmpeg", "gstreamer", "gst-libav", "gst-plugins-good", "gst-plugins-bad", "gst-plugins-ugly"];
            pc.ask(60.0, &[], ["pacman", "-Q", "--"].into_iter().chain(names))
        }
        Pm::None => return None,
    };
    let row = |line: &str| {
        let words: Vec<&str> = line.split('\t').collect();
        let (name, maker) = match (pm, &words[..]) {
            // "libgstreamer1.0-0t64" is a newer name of the same
            (Pm::Apt, [state, name, maker]) if state.starts_with("ii") || state.starts_with("hi") => (name.trim_end_matches("t64"), *maker),
            (Pm::Dnf | Pm::Zypper, [name, maker]) => (*name, *maker),
            (Pm::Pacman, [line]) => (line.split_once(' ')?.0, ""),
            _ => return None,
        };
        Some((name.to_string(), maker.to_string()))
    };
    let found: BTreeMap<String, String> = said.out.lines().filter_map(row).collect();
    // with a pattern that fits nothing, dpkg and pacman call it an error
    let nothing = said.code == 1 && ["no packages found", "was not found"].iter().any(|words| said.errors.contains(words));
    (said.code == 0 || nothing || !found.is_empty()).then_some(found)
}

fn name_of(collection: Collection) -> &'static str {
    match collection {
        Collection::FusionFree => "RPM Fusion",
        Collection::FusionNonfree => "RPM Fusion (nonfree)",
        Collection::Packman => "Packman",
    }
}

/// Sets up a collection. None: that has to be done by hand on this system.
pub fn set_up(pc: &Pc, collection: Collection) -> Option<Fix> {
    let id = os_release(pc).get("ID").cloned().unwrap_or_default();
    let name = name_of(collection);
    let about = match collection {
        Collection::FusionFree | Collection::FusionNonfree if id == "fedora" => {
            tr!(
                "RPM Fusion has packages that Fedora leaves out, mostly because of patents and licenses. Volunteers keep it up, and not Fedora. The key that it signs with comes from a package of Fedora."
            )
        }
        Collection::Packman if ["opensuse-tumbleweed", "opensuse-leap", "opensuse-slowroll"].contains(&&id[..]) => {
            tr!(
                "Packman has packages that openSUSE leaves out, mostly because of patents. Volunteers keep it up, and not openSUSE. The key that it signs with is compared with the one that the app knows."
            )
        }
        _ => return None,
    };
    let more =
        tr!("Whoever runs it can bring updates of what you install from there onto this PC. You can turn it off again on the page Software sources.");
    Some(Fix {
        record: "tool".into(),
        ..Fix::admin(format!("add-source {}", collection.word()), tr!("Set up {name}", name), format!("{about}\n{more}"))
    })
}

/// A step that installs packages, after it has shown all that comes with them. from: only from the source of this name.
pub fn install(names: &[String], from: Option<&str>, title: String, note: String) -> Fix {
    let from = from.map(|from| format!("from={from} ")).unwrap_or_default();
    let stop = Some(Stopper::default());
    Fix { has_preview: true, record: "tool".into(), stop, ..Fix::admin(format!("install {from}{}", names.join(" ")), title, note) }
}

/// The collection that a source is, if it is one of those that the admin helper can set up.
pub fn collection_of(source: &sources::Source) -> Option<Collection> {
    match source.tool {
        sources::Tool::Zypper if source.address.to_lowercase().contains("packman") => Some(Collection::Packman),
        // on RHEL and its kin the only one is called rpmfusion-free-updates, and on Rawhide rpmfusion-free-rawhide
        sources::Tool::Dnf => {
            let id = source.id.strip_suffix("-updates").or_else(|| source.id.strip_suffix("-rawhide")).unwrap_or(&source.id);
            [Collection::FusionFree, Collection::FusionNonfree].into_iter().find(|one| id == one.word())
        }
        _ => None,
    }
}

/// The one to use where the same collection is set up twice.
fn best(found: &[sources::Source]) -> Option<&sources::Source> {
    found.iter().max_by_key(|s| (s.on, is_remote(&s.id)))
}

/// The packages of the system.
fn system_codecs(pc: &Pc, system: &System) -> Report {
    let title = tr!("Video codecs");
    if system.pm == Pm::None {
        let why = if is_one_image(pc) {
            tr!("This system isn't made of single packages, so apps from Flathub are the way: they bring their codecs along")
        } else {
            tr!("Not checked: no supported package manager here")
        };
        return Report::unknown(title, why);
    }
    let Some(have) = there(pc, system.pm) else { return Report::unknown(title, tr!("The package manager gave no answer")) };
    let lacks = lacks(system.pm, &have);
    let all: Vec<String> = lacks.main.iter().chain(&lacks.more).cloned().collect();
    if all.is_empty() {
        return Report::new(title, Mark::Ok, tr!("What the usual kinds of video need is here"))
            .details(have.into_keys().collect::<Vec<_>>().join("\n"));
    }
    let mut lines = vec![];
    if !lacks.main.is_empty() {
        lines.push(tr!("For browsers and most players, with the usual kinds such as H.264 and H.265: {names}", names = lacks.main.join(", ")));
    }
    // on openSUSE they are there, and only without the kinds that matter
    let empty = lacks.main.iter().filter(|name| have.contains_key(*name)).count();
    if !lacks.more.is_empty() {
        lines.push(tr!("For players that use GStreamer, such as those of GNOME: {names}", names = lacks.more.join(", ")));
    }
    let restart = tr!("Close the browser or the player afterwards, and open it again.");
    let title_of = || tr!("Install the missing codecs");
    let source = lacks.from.map(|collection| {
        (collection, sources::read(pc, system.pm).into_iter().filter(|s| collection_of(s) == Some(collection)).collect::<Vec<_>>())
    });
    let fix = match &source {
        None => Some(install(&all, None, title_of(), restart)),
        Some((collection, found)) => match best(found) {
            // the admin helper has no word for a name such as "Packman Repository"
            Some(on) if on.on && *collection == Collection::Packman && !is_remote(&on.id) => None,
            Some(on) if on.on => {
                let from = (*collection == Collection::Packman).then_some(&on.id[..]);
                let about = tr!("They come from {name}.", name = name_of(*collection));
                // all in one go, unless only a part of them is there
                let names = if from.is_some() { &lacks.main } else { &all };
                Some(install(names, from, title_of(), format!("{about} {restart}")))
            }
            Some(off) => off.switch.as_ref().map(|switch| Fix {
                record: "tool".into(),
                ..Fix::admin(
                    switch,
                    tr!("Turn on {name}", name = name_of(*collection)),
                    tr!("The codecs come from there. It is set up, but turned off."),
                )
            }),
            None => set_up(pc, *collection),
        },
    };
    let by_hand = source.as_ref().filter(|_| fix.is_none()).map(|(collection, found)| match (collection, best(found)) {
        (Collection::Packman, Some(odd)) => {
            tr!(
                "They come from {name}. It is set up here with the name \"{id}\", which this app can't use. Give it another one: {command}",
                name = name_of(*collection),
                id = odd.id,
                command = format!("sudo zypper renamerepo \"{}\" packman", odd.id)
            )
        }
        _ => {
            tr!(
                "They come from {name}, which has to be set up by hand on this system. How that is done: {address}",
                name = name_of(*collection),
                address = match collection {
                    Collection::Packman => "https://en.opensuse.org/Additional_package_repositories",
                    Collection::FusionFree | Collection::FusionNonfree => "https://rpmfusion.org/Configuration",
                }
            )
        }
    });
    lines.extend(by_hand);
    let missing = trn!("{n} package is missing", "{n} packages are missing", all.len() - empty);
    let without = trn!("{n} package is there without the usual kinds", "{n} packages are there without the usual kinds", empty);
    let summary = match (empty, all.len() - empty) {
        (0, _) => missing,
        (_, 0) => without,
        _ => format!("{missing}, {without}"),
    };
    Report::new(title, Mark::Warn, summary).details(lines.join("\n")).fix(fix)
}

// ---------- Flatpak ----------

/// An add-on that something installed asks for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct AddOn {
    id: &'static str,
    branch: String,
    /// The runtime or the app that wants it, with its branch, as in "org.gnome.Platform//49".
    wants: String,
}

/// The add-ons for videos in the description of an app or a runtime. branch: its own one, for those that name none.
fn wanted(text: &str, branch: &str, who: &str) -> Vec<AddOn> {
    let mut found: Vec<AddOn> = vec![];
    let mut on = false;
    for line in text.lines().map(str::trim) {
        if let Some(head) = line.strip_prefix('[').and_then(|line| line.strip_suffix(']')) {
            let id = head.strip_prefix("Extension ").map(|name| name.split('@').next().unwrap_or(name));
            let id = ADD_ONS.into_iter().find(|known| Some(*known) == id);
            on = id.is_some();
            found.extend(id.map(|id| AddOn { id, branch: branch.into(), wants: who.into() }));
        } else if on
            && let Some((key, value)) = line.split_once('=')
            && ["version", "versions"].contains(&key.trim())
            && let Some(last) = found.last_mut()
        {
            // the last one is the newest
            last.branch = value.trim().trim_end_matches(';').rsplit(';').next().unwrap_or_default().trim().into();
        }
    }
    found.retain(|one| !one.branch.is_empty() && one.branch.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)));
    found
}

/// Each app with the add-ons that it or its runtime wants, and that aren't there.
fn missing_for_flatpak(pc: &Pc) -> BTreeMap<AddOn, BTreeSet<String>> {
    let arch = std::env::consts::ARCH;
    let tops: Vec<PathBuf> = vec![permissions::system_dir(pc), permissions::user_dir(pc)];
    let is_there = |id: &str, branch: &str| tops.iter().any(|top| top.join("runtime").join(id).join(arch).join(branch).join("active").exists());
    let read = |path: PathBuf| std::fs::read_to_string(path.join("metadata")).ok();
    let mut missing: BTreeMap<AddOn, BTreeSet<String>> = BTreeMap::new();
    for app in tops.iter().flat_map(|top| pc.list(pc.shown(&top.join("app")))) {
        let name = app.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let Some(text) = read(app.join("current/active")) else { continue };
        let value = |key: &str| text.lines().find_map(|line| line.strip_prefix(key)?.trim_start().strip_prefix('=')).map(str::trim);
        let mut all = wanted(&text, "stable", &name);
        if let Some([id, _, branch]) = value("runtime").map(|r| r.split('/').collect::<Vec<_>>()).as_deref() {
            let of = |top: &PathBuf| read(top.join("runtime").join(id).join(arch).join(branch).join("active"));
            if let Some(text) = tops.iter().find_map(of) {
                all.extend(wanted(&text, branch, &format!("{id}//{branch}")));
            }
        }
        for one in all.into_iter().filter(|one| !is_there(one.id, &one.branch)) {
            missing.entry(one).or_default().insert(name.clone());
        }
    }
    missing
}

fn for_flatpak(pc: &Pc) -> Option<Report> {
    if !pc.have("flatpak") {
        return None;
    }
    let title = tr!("Codecs for Flatpak apps");
    let missing = missing_for_flatpak(pc);
    let Some((first, apps)) = missing.iter().next() else {
        return Some(Report::new(title, Mark::Ok, tr!("What your Flatpak apps ask for is here")));
    };
    let lines = missing.iter().map(|(one, apps)| format!("{} {}: {}", one.id, one.branch, apps.iter().cloned().collect::<Vec<_>>().join(", ")));
    let mut lines: Vec<String> = lines.collect();
    let about = trn!("{n} app of Flatpak uses these codecs.", "{n} apps of Flatpak use these codecs.", apps.len());
    let name = tr!("the codecs for Flatpak apps");
    let fix = newapps::add_on(pc, &first.wants, first.id, &first.branch, &name, about).map_err(|why| lines.push(why)).ok();
    let summary = tr!("An add-on with codecs is missing");
    Some(Report::new(title, Mark::Warn, summary).details(lines.join("\n")).fix(fix))
}

pub fn look(pc: &Pc, system: &System) -> Vec<Report> {
    std::iter::once(system_codecs(pc, system)).chain(for_flatpak(pc)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::step::verbless;

    fn bench() -> (tempfile::TempDir, Pc) {
        let top = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(top.path());
        (top, pc)
    }

    fn have(names: &[(&str, &str)]) -> BTreeMap<String, String> {
        names.iter().map(|(name, maker)| (name.to_string(), maker.to_string())).collect()
    }

    fn missing(pm: Pm, names: &[(&str, &str)]) -> (String, Option<Collection>) {
        let lacks = lacks(pm, &have(names));
        (format!("{} | {}", lacks.main.join(" "), lacks.more.join(" ")), lacks.from)
    }

    #[test]
    fn what_each_distribution_leaves_out() {
        let fusion = Some(Collection::FusionFree);
        let more = "gstreamer1-plugin-libav gstreamer1-plugins-good gstreamer1-plugins-bad-free gstreamer1-plugins-ugly-free";
        assert_eq!(missing(Pm::Dnf, &[("ffmpeg-free", "F"), ("libavcodec-free", "F")]), ("libavcodec-freeworld | ".into(), fusion));
        assert_eq!(missing(Pm::Dnf, &[("gstreamer1", "F")]), (format!("libavcodec-freeworld | {more}"), fusion));
        assert_eq!(missing(Pm::Dnf, &[("ffmpeg-libs", "R")]), (" | ".into(), None));
        let all = [("libavcodec-freeworld", "R"), ("gstreamer1", "F"), ("gstreamer1-libav", "R"), ("gstreamer1-plugins-good", "F")];
        assert_eq!(missing(Pm::Dnf, &all), (" | gstreamer1-plugins-bad-free gstreamer1-plugins-ugly-free".into(), None));
        let packman = Some(Collection::Packman);
        let leap = [
            ("ffmpeg-7", "SUSE LLC"),
            ("libavcodec61", "SUSE LLC"),
            ("libavcodec-devel", "SUSE LLC"),
            ("libavcodec60", "http://packman.links2linux.de"),
        ];
        assert_eq!(missing(Pm::Zypper, &leap), ("ffmpeg-7 libavcodec61 | ".into(), packman));
        assert_eq!(missing(Pm::Zypper, &[("libavcodec58_134", "openSUSE")]), ("libavcodec58_134 | ".into(), packman));
        assert_eq!(missing(Pm::Zypper, &[]), ("ffmpeg | ".into(), packman));
        assert_eq!(missing(Pm::Zypper, &[("libavcodec60", "http://packman.links2linux.de")]), (" | ".into(), None));
        assert_eq!(missing(Pm::Apt, &[("libavcodec61", "Debian")]), (" | ".into(), None));
        assert_eq!(
            missing(Pm::Apt, &[("libgstreamer1.0-0", "Debian"), ("gstreamer1.0-plugins-good", "Debian")]),
            ("ffmpeg | gstreamer1.0-libav gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly".into(), None)
        );
        assert_eq!(missing(Pm::Pacman, &[("gstreamer", ""), ("ffmpeg", "")]).0, " | gst-libav gst-plugins-good gst-plugins-bad gst-plugins-ugly");
    }

    fn on(pm: Pm) -> System {
        System { pm, ..System::default() }
    }

    const FEDORA: &str = "ffmpeg-free\tFedora Project\nlibavcodec-free\tFedora Project\n";

    #[test]
    fn first_the_source_and_then_the_packages() {
        let (_top, pc) = bench();
        pc.put("/etc/os-release", "ID=fedora\nVERSION_ID=45\n");
        let with = |repos: &str| {
            let pc = pc.clone().programs(&[("rpm", 0, FEDORA), ("dnf", 0, repos)]);
            let report = system_codecs(&pc, &on(Pm::Dnf));
            assert_eq!((report.status, report.summary.as_str()), (Mark::Warn, "1 package is missing"));
            report.fix.unwrap()
        };
        let fix =
            with("======== \"fedora\" repository configuration: ========\nname = Fedora\nenabled = 1\nbaseurl = https://dl.fedoraproject.org/x\n");
        assert_eq!((fix.id.as_str(), fix.title.as_str(), fix.root, fix.has_preview), ("add-source rpmfusion-free", "Set up RPM Fusion", true, false));
        assert!(fix.note.contains("Volunteers keep it up, and not Fedora."), "{}", fix.note);
        let repo = "======== \"rpmfusion-free\" repository configuration: ========\nname = RPM Fusion\nmetalink = https://mirrors.rpmfusion.org/x\nenabled = ";
        let fix = with(&format!("{repo}0\n"));
        assert_eq!((fix.id.as_str(), fix.title.as_str()), ("source dnf on rpmfusion-free", "Turn on RPM Fusion"));
        let fix = with(&format!("{repo}1\n"));
        assert_eq!((fix.id.as_str(), fix.has_preview), ("install libavcodec-freeworld", true));
        assert!(fix.note.starts_with("They come from RPM Fusion."), "{}", fix.note);
    }

    #[test]
    fn by_hand_where_it_is_not_known() {
        let (_top, pc) = bench();
        pc.put("/etc/os-release", "ID=rocky\nID_LIKE=\"rhel centos fedora\"\nVERSION_ID=9.9\n");
        let report = system_codecs(&pc.clone().programs(&[("rpm", 0, FEDORA), ("dnf", 0, "")]), &on(Pm::Dnf));
        assert!(report.fix.is_none() && report.details.ends_with("https://rpmfusion.org/Configuration"), "{}", report.details);
        let other = system_codecs(&pc, &on(Pm::None));
        assert!(other.unknown && other.summary.contains("no supported package manager"), "{}", other.summary);
        pc.put("/run/ostree-booted", "");
        let image = system_codecs(&pc, &on(Pm::None));
        assert!(image.unknown && image.summary.contains("isn't made of single packages"), "{}", image.summary);
        let silent = system_codecs(&pc.clone().programs(&[("rpm", 1, "")]), &on(Pm::Dnf));
        assert!(silent.unknown && silent.fix.is_none());
    }

    #[test]
    fn packman_gets_only_what_it_is_for() {
        let (_top, pc) = bench();
        pc.put("/etc/os-release", "ID=\"opensuse-tumbleweed\"\n");
        let rpm = "ffmpeg\topenSUSE\nlibavcodec62\topenSUSE\ngstreamer\topenSUSE\n";
        let pc = pc.clone().programs(&[("rpm", 0, rpm)]);
        let fix = system_codecs(&pc, &on(Pm::Zypper)).fix.unwrap();
        assert_eq!((fix.id.as_str(), fix.title.as_str()), ("add-source packman", "Set up Packman"));
        let repo = "[Packman_1]\nname=Packman\nenabled=1\nbaseurl=https://ftp.gwdg.de/pub/linux/misc/packman/suse/openSUSE_Tumbleweed/\n";
        pc.put("/etc/zypp/repos.d/p.repo", repo);
        let fix = system_codecs(&pc, &on(Pm::Zypper)).fix.unwrap();
        assert_eq!(verbless(&fix.id), "from=Packman_1 ffmpeg libavcodec62");
        // under a name that the app can't use, on or off
        let odd = repo.replace("Packman_1", "Packman Repository");
        for text in [odd.clone(), odd.replace("enabled=1", "enabled=0")] {
            pc.put("/etc/zypp/repos.d/p.repo", text);
            let report = system_codecs(&pc, &on(Pm::Zypper));
            assert!(report.fix.is_none());
            assert!(
                report.details.ends_with(
                    "They come from Packman. It is set up here with the name \"Packman Repository\", which this app can't use. Give it another one: sudo zypper renamerepo \"Packman Repository\" packman"
                ),
                "{}",
                report.details
            );
        }
        // a second one with a name that works
        pc.put("/etc/zypp/repos.d/q.repo", repo);
        assert_eq!(verbless(&system_codecs(&pc, &on(Pm::Zypper)).fix.unwrap().id), "from=Packman_1 ffmpeg libavcodec62");
        // which is off, like the other one
        pc.put("/etc/zypp/repos.d/q.repo", repo.replace("enabled=1", "enabled=0"));
        assert_eq!(system_codecs(&pc, &on(Pm::Zypper)).fix.unwrap().id, "source zypper on Packman_1");
        // the hint is about the one that is on
        pc.put("/etc/zypp/repos.d/p.repo", repo.replace("enabled=1", "enabled=0"));
        pc.put("/etc/zypp/repos.d/q.repo", &odd);
        let report = system_codecs(&pc, &on(Pm::Zypper));
        assert!(report.fix.is_none() && report.details.contains("with the name \"Packman Repository\""), "{}", report.details);
        pc.put("/etc/zypp/repos.d/p.repo", &odd);
        pc.put("/etc/zypp/repos.d/q.repo", repo);
        // SLES, where the app knows no way
        for name in ["p", "q"] {
            std::fs::remove_file(pc.path(format!("/etc/zypp/repos.d/{name}.repo"))).unwrap();
        }
        pc.put("/etc/os-release", "ID=\"sles\"\nVERSION_ID=\"16.0\"\n");
        let report = system_codecs(&pc, &on(Pm::Zypper));
        assert!(report.fix.is_none() && report.details.ends_with("https://en.opensuse.org/Additional_package_repositories"), "{}", report.details);
    }

    #[test]
    fn debian_has_all_of_it() {
        let (_top, pc) = bench();
        let row = |state: &str, name: &str| format!("{state}\t{name}\tDebian Multimedia Maintainers\n");
        let list = [row("ii ", "libavcodec61"), row("rc ", "ffmpeg"), row("ii ", "libgstreamer1.0-0t64"), row("un ", "gstreamer1.0-libav")].concat();
        // it is an error for dpkg that one of the patterns fits nothing
        let fix = system_codecs(&pc.clone().programs(&[("dpkg-query", 1, &list)]), &on(Pm::Apt)).fix.unwrap();
        assert_eq!(fix.id, "install gstreamer1.0-libav gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly");
        let all = system_codecs(&pc.clone().programs(&[("dpkg-query", 0, &row("ii ", "libavcodec61"))]), &on(Pm::Apt));
        assert_eq!((all.status, all.fix.is_none()), (Mark::Ok, true));
    }

    const RUNTIME: &str = "[Runtime]\nname=org.gnome.Platform\n\n[Extension org.freedesktop.Platform.GL]\nversion=1.4\n\n[Extension org.freedesktop.Platform.codecs-extra]\ndirectory=lib/x\nversion=25.08-extra\n\n[Extension org.gnome.Platform.Locale]\nversion=9\n";

    #[test]
    fn the_add_ons_of_flatpak() {
        assert_eq!(wanted(RUNTIME, "49", "x"), [AddOn { id: ADD_ONS[0], branch: "25.08-extra".into(), wants: "x".into() }]);
        let app = "[Application]\nruntime=org.freedesktop.Platform/x86_64/24.08\n[Extension org.freedesktop.Platform.ffmpeg-full@1]\nversions=23.08;24.08;\n";
        assert_eq!(wanted(app, "stable", "x")[0].branch, "24.08");
        assert_eq!(wanted("[Extension org.freedesktop.Platform.ffmpeg-full]\nversion=../x\n", "stable", "x"), []);
        let (_top, pc) = bench();
        assert!(for_flatpak(&pc.clone().programs(&[])).is_none());
        let arch = std::env::consts::ARCH;
        pc.put("/var/lib/flatpak/app/org.gnome.Showtime/current/active/metadata", format!("[Application]\nruntime=org.gnome.Platform/{arch}/49\n"));
        pc.put(&format!("/var/lib/flatpak/runtime/org.gnome.Platform/{arch}/49/active/metadata"), RUNTIME);
        let store = "ID: org.freedesktop.Platform.codecs-extra\nDownload: 14 MB\nInstalled: 41 MB\n";
        let pc = pc.clone().programs(&[
            ("flatpak", 0, ""),
            ("flatpak info --user", 1, ""),
            ("flatpak info --system --show-origin", 0, "flathub\n"),
            ("flatpak info --show-ref", 1, ""),
            ("flatpak remote-info", 0, store),
        ]);
        let report = for_flatpak(&pc).unwrap();

        assert_eq!(report.status, Mark::Warn, "{report:?}");
        let fix = report.fix.unwrap();
        assert_eq!(verbless(&fix.id), format!("add-on flathub org.freedesktop.Platform.codecs-extra/{arch}/25.08-extra"));
        pc.put(&format!("/var/lib/flatpak/runtime/org.freedesktop.Platform.codecs-extra/{arch}/25.08-extra/active/metadata"), "");
        assert_eq!(for_flatpak(&pc).unwrap().status, Mark::Ok);
    }
}
