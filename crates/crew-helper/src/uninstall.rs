// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Uninstalling one app. The app names one package. What goes with it is worked out and checked here, shown, and then exactly that is removed.

use std::collections::BTreeSet;

use crew_base::ended;
use crew_base::sandboxes::is_snap;
use crew_base::system::Pm;

use crate::helper::{Helper, List, Step, WRONG};
use crate::removals::{Package, apt_table, is_whole, nothing_new, on_the_disk, sound, table, trouble};
use crate::run::How;
use crate::updates::zypper_did;

const NOTHING_ELSE: &str = "--setopt=clean_requirements_on_remove=False";

/// Can that be the name of a package? None of them can be read as an option or a path.
pub fn is_package(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"@._+-".contains(&b))
}

fn a_package<'a>(h: &Helper, words: &[&'a str]) -> Result<&'a str, i32> {
    match words {
        [name] if is_package(name) => Ok(name),
        _ => h.end(WRONG, "Refused: that isn't a package."),
    }
}

fn a_snap<'a>(h: &Helper, words: &[&'a str]) -> Result<&'a str, i32> {
    match words {
        [name] if is_snap(name) => Ok(name),
        _ => h.end(WRONG, "Refused: that isn't a Snap app."),
    }
}

/// None: the package manager couldn't say.
fn has_package(h: &Helper, name: &str) -> Option<bool> {
    let said = match h.pm {
        Pm::Dnf | Pm::Zypper => h.ask(&["rpm", "-q", "--", name]),
        Pm::Apt => h.ask(&["dpkg-query", "-W", "-f", "${db:Status-Abbrev}\\n", "--", name]),
        Pm::Pacman => h.ask(&["pacman", "-Q", "--", name]),
        Pm::None => return Some(false),
    };
    let words = format!("{}{}", said.text(), String::from_utf8_lossy(&said.errors));
    match () {
        () if said.worked() && h.pm == Pm::Apt => Some(said.lines().iter().any(|line| on_the_disk(line).is_some())),
        () if said.worked() => Some(true),
        () => ["is not installed", "no packages found matching", "was not found"].iter().any(|known| words.contains(known)).then_some(false),
    }
}

/// What goes with an app: also what only it needed, or as little as possible.
#[derive(Clone, Copy, PartialEq)]
enum Take {
    With,
    Alone,
}

/// The value of an attribute in a line of XML.
pub fn attribute<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    line.split_once(&format!(" {name}=\""))?.1.split_once('"').map(|(value, _)| value)
}

/// The packages that zypper would bring in for a removal: others instead, or other versions.
fn zypper_instead(text: &str) -> BTreeSet<String> {
    let (mut found, mut on) = (BTreeSet::new(), false);
    for line in text.lines() {
        if let Some(part) = line.trim().strip_prefix("<to-") {
            on = !part.starts_with("remove") && !part.ends_with("/>");
        } else if line.trim().starts_with("</to-") {
            on = false;
        } else if on && line.starts_with("<solvable type=\"package\"") {
            found.extend(attribute(line, "name").map(String::from));
        }
    }
    found
}

fn zypper_list(text: &str) -> Option<Vec<Package>> {
    let (mut list, mut on) = (Vec::new(), false);
    for line in text.lines() {
        on &= !line.contains("</to-remove>");
        let what = attribute(line, "type").filter(|_| on && line.starts_with("<solvable type=\""));
        if let (Some(what @ ("package" | "product")), Some(name)) = (what, attribute(line, "name")) {
            // the system itself. The list of what is protected knows it by this name
            let name = if what == "product" { format!("{name}-release") } else { name.into() };
            list.push(Package::new(name, attribute(line, "edition").unwrap_or_default()));
        }
        on |= line.contains("<to-remove>");
    }
    sound(list)
}

/// The signs that XML writes in another way.
fn plain(text: &str) -> String {
    [("&apos;", "'"), ("&quot;", "\""), ("&lt;", "<"), ("&gt;", ">"), ("&amp;", "&")]
        .iter()
        .fold(text.into(), |text, (code, sign)| text.replace(code, sign))
}

/// Sentences of zypper about what is in the way.
pub fn zypper_trouble(text: &str) -> Vec<u8> {
    let locked: BTreeSet<String> = text
        .lines()
        .filter_map(|line| line.trim_start_matches(' ').strip_prefix("remove lock to allow removal of "))
        .map(|name| format!("{name} is locked. \"zypper locks\" shows the locks, and \"sudo zypper removelock\" with the name takes one off."))
        .collect();
    if !locked.is_empty() {
        return Vec::from_iter(locked).join("\n").into_bytes();
    }
    // what it says about a source goes over many lines. Behind a problem stand its own ways out, which nobody can choose here
    const PARTS: [(&str, &str); 3] =
        [("<message type=\"error\">", "</message>"), ("<message type=\"warning\">", "</message>"), ("<description>", "\n Solution ")];
    let (mut found, mut rest) = (vec![], text);
    while let Some((at, (start, end))) = PARTS.iter().filter_map(|part| Some((rest.find(part.0)?, part))).min() {
        rest = &rest[at + start.len()..];
        let size = rest.find(end).unwrap_or(rest.len());
        let text = rest[..size].split("</description>").next().unwrap_or_default();
        found.push(plain(text.trim_end()));
        rest = &rest[size..];
    }
    found.join("\n").into_bytes()
}

/// Sentences of pacman about which packages need it.
fn pacman_trouble(text: &str) -> Vec<u8> {
    let (needs, rest): (Vec<&str>, Vec<&str>) = text.lines().partition(|line| line.starts_with(":: removing"));
    let needs: BTreeSet<String> = needs.iter().filter_map(|line| Some(format!("{} needs it.", line.rsplit_once(" required by ")?.1))).collect();
    needs.into_iter().chain(rest.into_iter().map(String::from)).collect::<Vec<_>>().join("\n").into_bytes()
}

/// What would be removed. The error is what the package manager says.
fn list_for(h: &Helper, name: &str, take: Take) -> Result<Vec<Package>, Vec<u8>> {
    let ask = |cmd: &[&str]| h.ask_how(cmd, How { join: true, ..How::default() });
    let with = take == Take::With;
    match h.pm {
        Pm::Dnf if with => h.dnf_removals(&["remove", name]),
        Pm::Dnf => h.dnf_removals(&["remove", NOTHING_ELSE, name]),
        Pm::Apt => {
            let said = ask(&["apt-get", "-s", "remove", "--", name]);
            let read = |said: &crate::run::Said| if said.worked() { apt_table(&said.text()) } else { None };
            let mut list = read(&said).ok_or_else(|| trouble(&said))?;
            if with {
                // what nothing needed before has nothing to do with this app
                let before = read(&h.ask(&["apt-get", "-s", "autoremove"]));
                let more = read(&h.ask(&["apt-get", "-s", "--autoremove", "remove", "--", name]));
                if let (Some(before), Some(more)) = (before, more) {
                    let new = more.into_iter().filter(|p| !before.contains(p) && !list.contains(p)).collect::<Vec<_>>();
                    list.extend(new);
                }
            }
            Ok(list)
        }
        Pm::Pacman => {
            // a warning beside the answer is no package
            let said = h.ask(&["pacman", if with { "-Rs" } else { "-R" }, "--print", "--print-format", "%n  %v", "--", name]);
            if !said.worked() {
                return Err(pacman_trouble(&String::from_utf8_lossy(&trouble(&said))));
            }
            if !is_whole(&said) {
                return Err(said.errors);
            }
            table(&said.text()).ok_or_else(|| trouble(&said))
        }
        Pm::Zypper => {
            let clean: &[&str] = if with { &["--clean-deps"] } else { &[] };
            let said = ask(&[&["zypper", "--non-interactive", "--xmlout", "remove"], clean, &["--dry-run", "-t", "package", "--", name]].concat());
            let text = said.text();
            if !zypper_did(said.code) || !text.contains("<install-summary") || text.contains("remove lock to allow removal of ") {
                return Err(if said.silent() { trouble(&said) } else { zypper_trouble(&text) });
            }
            zypper_list(&text).ok_or_else(|| trouble(&said))
        }
        Pm::None => Err(vec![]),
    }
}

struct Found {
    /// What goes.
    list: Vec<Package>,
    /// What it needed and could go as well, but is left alone.
    stay: Vec<String>,
    /// How much only this app needs, but stays for now, because something that nothing needs any more uses it, too.
    later: usize,
    /// What the package manager would install in its place.
    instead: Vec<String>,
}

/// Tries exactly what would be run at the end: a library that is named takes everything along that needs it, also what nothing needs any more and
/// is on no list for that reason. Gives back what would go besides these, and what would come in their place.
fn apt_trial(h: &Helper, list: &[Package]) -> Result<(Vec<String>, Vec<String>), i32> {
    let names = list.iter().map(|p| p.name.as_str());
    let said = h.ask(&["apt-get", "-s", "remove", "--"].into_iter().chain(names).collect::<Vec<_>>());
    let Some(all) = said.worked().then(|| said.text()).and_then(|text| apt_table(&text)) else {
        h.out.lines(String::from_utf8_lossy(&trouble(&said)).lines());
        return h.end(ended::FAILED, "The package manager didn't say what would go, so nothing is removed.");
    };
    let new = |line: &String| line.strip_prefix("Inst ").and_then(|l| l.split_whitespace().next()).map(String::from);
    let come: BTreeSet<String> = said.lines().iter().filter_map(new).collect();
    let more = all.into_iter().map(|p| p.name).filter(|name| !list.iter().any(|p| p.name == *name));
    Ok((more.collect(), come.into_iter().collect()))
}

impl Found {
    fn names(&self) -> impl Iterator<Item = &str> {
        self.list.iter().map(|p| p.name.as_str())
    }
}

/// Finds out what goes, and says why not when it can't be.
fn look(h: &Helper, name: &str) -> Result<Found, i32> {
    if h.pm == Pm::None {
        return h.unsupported();
    }
    h.known_list()?;
    match has_package(h, name) {
        Some(true) => {}
        Some(false) => return h.end(ended::FAILED, format!("{name} isn't installed any more.")),
        None => return h.end(ended::FAILED, format!("The package manager didn't say whether {name} is installed, so nothing is removed.")),
    }
    let list_for = |take: Take| {
        list_for(h, name, take).map_err(|text| {
            h.say(format!("{name} can't be uninstalled:"));
            h.out.lines(text.split(|b| *b == b'\n').filter(|line| !line.is_empty()));
            ended::FAILED
        })
    };
    let (mut list, mut stay, mut later) = (list_for(Take::With)?, vec![], 0);
    let has_vital = h.vital_among(&list).is_some();
    if has_vital || h.pm == Pm::Apt && !apt_trial(h, &list)?.0.is_empty() {
        let all = std::mem::replace(&mut list, list_for(Take::Alone)?);
        let rest = all.into_iter().filter(|p| !list.contains(p)).map(|p| p.name);
        if has_vital {
            stay = rest.collect()
        } else {
            later = rest.count()
        }
        if let Some(bad) = h.vital_among(&list) {
            return h.end(ended::FAILED, format!("Refused: this would remove important parts of the system: {bad}."));
        }
    }
    if list.is_empty() {
        return h.end(ended::FAILED, "The package manager found nothing to remove.");
    }
    if h.pm == Pm::Dnf {
        // the list holds whole names with their versions. One that rpm doesn't know was misread
        if let Some(p) = list.iter().find(|p| !h.ask(&["rpm", "-q", "--", &p.name]).worked()) {
            return h.end(ended::FAILED, format!("The list couldn't be read: rpm doesn't know {}.", p.name));
        }
    }
    let mut instead = vec![];
    if h.pm == Pm::Apt {
        let held = h.ask(&["apt-mark", "showhold"]).lines();
        let held: Vec<&str> = list.iter().filter(|p| held.iter().any(|h| h.trim() == p.name || h.trim() == p.known())).map(|p| p.known()).collect();
        if !held.is_empty() {
            let held = held.join(" ");
            let text = format!("{name} can't be uninstalled: {held} is on hold. To take the hold off: sudo apt-mark unhold {held}");
            return h.end(ended::FAILED, text);
        }
        let (more, come) = apt_trial(h, &list)?;
        if !more.is_empty() {
            return h.end(ended::FAILED, format!("Refused: the package manager would remove more than it listed: {}.", more.join(", ")));
        }
        instead.extend(come);
    }
    if h.pm == Pm::Zypper {
        let cmd = ["zypper", "--non-interactive", "--xmlout", "remove", "--dry-run", "-t", "package", "--"];
        let said = h.ask(&cmd.into_iter().chain(list.iter().map(|p| p.name.as_str())).collect::<Vec<_>>());
        if !zypper_did(said.code) {
            return h.end(ended::FAILED, "The package manager didn't say what would be installed instead, so nothing is removed.");
        }
        instead.extend(zypper_instead(&said.text()));
    }
    h.spare_packages(&list)?;
    Ok(Found { list, stay, later, instead })
}

/// preview-uninstall <package>. Lines with "# " are remarks for the user.
pub fn preview_uninstall(h: &mut Helper, words: &[&str]) -> Step {
    h.alone()?;
    let name = a_package(h, words)?;
    let key = format!("uninstall {name}");
    h.shown.take(&key);
    let found = look(h, name)?;
    h.out.lines(found.list.iter().map(Package::line));
    if !found.stay.is_empty() {
        h.say(format!("# {} packages that it needed stay, because parts of the system are among them.", found.stay.len()));
    }
    if found.later > 0 {
        h.say(format!(
            "# {} packages that only it needed stay for now: others that nothing needs any more use them, too. \"Remove packages nothing needs anymore\" lists all of these.",
            found.later
        ));
    }
    for name in &found.instead {
        h.say(match h.pm {
            Pm::Zypper => format!("# {name} will be installed or changed to another version, because other packages need it."),
            _ => format!("# {name} will be installed, because another package needs one of the two."),
        });
    }
    h.shown.put(&key, List::Packages { list: found.list, more: found.instead });
    Ok(())
}

/// uninstall <package>
pub fn uninstall(h: &mut Helper, words: &[&str]) -> Step {
    h.alone()?;
    let name = a_package(h, words)?;
    let List::Packages { list, more } = h.approved(&format!("uninstall {name}"))? else { return Err(ended::FAILED) };
    let found = look(h, name)?;
    let shown: Vec<&str> = list.iter().map(|p| p.name.as_str()).chain(more.iter().map(String::as_str)).collect();
    nothing_new(h, &shown, found.names().chain(found.instead.iter().map(String::as_str)), "Try again")?;
    let mut cmd = match h.pm {
        Pm::Dnf => vec!["dnf", "-y", "remove", NOTHING_ELSE],
        Pm::Apt => vec!["apt-get", "-y", "remove", "--"],
        Pm::Pacman => vec!["pacman", "-R", "--noconfirm", "--"],
        Pm::Zypper => vec!["zypper", "--non-interactive", "remove", "-t", "package", "--"],
        Pm::None => return h.unsupported(),
    };
    cmd.extend(found.names());
    h.step(&cmd)?;
    let still = if h.pm == Pm::Apt { usual_kind_is_there(h, name) } else { has_package(h, name) == Some(true) };
    if still {
        return h.end(ended::FAILED, format!("{name} is still installed."));
    }
    // or the next clean-up would take them, and parts of the system with them
    let stay: Vec<&str> = found.stay.iter().map(String::as_str).collect();
    let fine = match h.pm {
        _ if stay.is_empty() => true,
        Pm::Dnf => h.run(&[&["dnf", "-y", "mark", if h.dnf5() { "user" } else { "install" }], &stay[..]].concat()),
        Pm::Apt => h.run(&[&["apt-mark", "manual"], &stay[..]].concat()),
        Pm::Pacman => h.run(&[&["pacman", "-D", "--asexplicit", "--"], &stay[..]].concat()),
        _ => true,
    };
    if !fine {
        h.say(
            "Needs you: before you use \"Remove packages nothing needs anymore\", look at its list with care. Parts of the system can be on it now.",
        );
    }
    Ok(())
}

/// apt can have a package twice, for two kinds of processors. Is the usual one still there? Else this names the other one.
fn usual_kind_is_there(h: &Helper, name: &str) -> bool {
    let rows = h.ask(&["dpkg-query", "-W", "-f", "${db:Status-Abbrev} ${Architecture}\\n", "--", name]).lines();
    let kinds: Vec<&str> = rows.iter().filter(|r| r.starts_with("hi") || r.starts_with("ii")).filter_map(|r| r.split_whitespace().nth(1)).collect();
    let usual = h.ask(&["dpkg", "--print-architecture"]).word();
    if kinds.iter().any(|k| *k == "all" || *k == usual || usual.is_empty()) {
        return true;
    }
    if !kinds.is_empty() {
        let kinds = kinds.join(", ");
        h.say(format!(
            "Needs you: {name} is also installed for another kind of processor ({kinds}), and that one stays. To remove it too, uninstall it once more."
        ));
    }
    false
}

/// The other Snap apps that take files from this one, such as a set of libraries. snapd itself doesn't refuse to remove it.
fn who_needs_snap(h: &Helper, name: &str) -> Option<BTreeSet<String>> {
    let said = h.ask(&["snap", "connections", name]);
    let user = |row: &String| {
        let words: Vec<&str> = row.split_whitespace().collect();
        let (kind, plug, slot) = (words.first()?, words.get(1)?.split_once(':')?.0, words.get(2)?.split_once(':')?.0);
        (kind.starts_with("content") && slot == name && plug != name && is_snap(plug)).then(|| plug.to_string())
    };
    said.worked().then(|| said.lines().iter().filter_map(user).collect())
}

/// Its name and version, or why it can't be uninstalled.
fn snap_app(h: &Helper, name: &str) -> Result<String, i32> {
    if !h.have("snap") {
        return h.unsupported();
    }
    h.known_list()?;
    let said = h.ask(&["snap", "list", name]);
    if !said.worked() && !String::from_utf8_lossy(&said.errors).contains("no matching snaps") {
        return h.end(ended::FAILED, "Snap doesn't answer, so nothing is removed.");
    }
    let rows = said.lines();
    let row = rows.iter().map(|r| r.split_whitespace().collect::<Vec<_>>()).find(|r| r.first() == Some(&name));
    let Some(row) = row else { return h.end(ended::FAILED, format!("{name} isn't installed any more.")) };
    let parts = ["base", "core", "snapd", "kernel", "gadget", "os"];
    let core = name.strip_prefix("core").is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_digit()));
    if core || matches!(name, "snapd" | "bare") || row.last().is_some_and(|notes| notes.split(',').any(|n| parts.contains(&n))) {
        return h.end(ended::FAILED, format!("Refused: other Snap apps can't run without {name}."));
    }
    if h.keeps_snap(name)? {
        return h.end(ended::KEPT, format!("{name} stays: it is on your never-touch list."));
    }
    match who_needs_snap(h, name) {
        Some(users) if users.is_empty() => {}
        Some(users) => {
            let users = Vec::from_iter(users).join(", ");
            return h.end(ended::FAILED, format!("Refused: other Snap apps need {name}: {users}. Uninstall those first."));
        }
        None => return h.end(ended::FAILED, format!("Snap doesn't say which other apps need {name}, so it stays.")),
    }
    Ok(format!("{name}  {}", row.get(1).unwrap_or(&"")))
}

/// preview-uninstall-snap <name>
pub fn preview_uninstall_snap(h: &mut Helper, words: &[&str]) -> Step {
    let name = a_snap(h, words)?;
    let key = format!("snap {name}");
    h.shown.take(&key);
    let line = snap_app(h, name)?;
    h.say(line);
    h.shown.put(&key, List::Packages { list: vec![Package::new(name, "")], more: vec![] });
    Ok(())
}

/// uninstall-snap <name>
pub fn uninstall_snap(h: &mut Helper, words: &[&str]) -> Step {
    let name = a_snap(h, words)?;
    h.approved(&format!("snap {name}"))?;
    snap_app(h, name)?;
    h.step(&["snap", "remove", name])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::Never;
    use crate::helper::CHANGED;
    use crate::testing::{Bench, words};

    fn with(pm: Pm) -> (Bench, Helper) {
        let b = Bench::new();
        b.tells(&["loginctl"]);
        let mut h = b.helper();
        h.pm = pm;
        (b, h)
    }

    /// A pacman that has these packages. gone: a file that is there once it has removed something.
    fn pacman(b: &Bench, with: &str, alone: &str) {
        let gone = b.pc.path("/gone");
        let gone = gone.display();
        b.program(
            "pacman",
            &format!(
                "case \"$1 $2\" in '-Q --') [ ! -e {gone} ] || {{ echo \"error: package '$3' was not found\" >&2; exit 1; }} ;; '-Rs --print') printf '%s\\n' {with} ;; '-R --print') printf '%s\\n' {alone} ;; \
                 -Q*) ;; '-R --noconfirm') : >{gone}; echo \"RAN $*\" ;; *) echo \"RAN $*\" ;; esac"
            ),
        );
    }

    #[test]
    fn only_names_of_packages() {
        let (b, mut h) = with(Pm::Pacman);
        b.tells(&["pacman"]);
        for bad in ["", " ", " -x", " @group", " a/b", " a b", " a;id", " $(id)", " ../x", " a:i386", " foo*", " é"] {
            for action in ["preview-uninstall", "uninstall"] {
                assert_eq!(h.act(&format!("{action}{bad}")), Err(WRONG), "{bad}");
                assert_eq!(b.said(), "Refused: that isn't a package.\n");
            }
        }
        for bad in ["", " Gimp", " -x", " a_", " a_b_c", " a b", " a.b", " a;id"] {
            assert_eq!(h.act(&format!("uninstall-snap{bad}")), Err(WRONG), "{bad}");
        }
        assert!(is_snap("gimp-2_two") && is_snap("0ad"));
    }

    /// pacman warns about old words in its settings at every call.
    #[test]
    fn a_warning_is_no_package() {
        let (b, mut h) = with(Pm::Pacman);
        let warns = "echo \"warning: config file /etc/pacman.conf, line 34: directive 'TotalDownload' not recognized.\" >&2";
        b.program("pacman", &format!("{warns}; case \"$*\" in *--print*) echo 'gimp  3-1' ;; esac"));
        assert_eq!((h.act("preview-uninstall gimp"), b.said()), (Ok(()), "gimp  3-1\n".into()));
        // it goes on without what the damaged entry of another program needs
        let wrong = "error: could not open file /var/lib/pacman/local/krita-5-1/desc: No such file or directory";
        b.program("pacman", &format!("echo '{wrong}' >&2; case \"$*\" in *--print*) printf 'gimp  3-1\\ngegl  1-1\\n' ;; esac"));
        assert_eq!((h.act("preview-uninstall gimp"), b.said()), (Err(ended::FAILED), format!("gimp can't be uninstalled:\n{wrong}\n")));
        assert!(!Package::new("warning:", "config").is_sound() && Package::new("libc6:i386", "2").is_sound());
    }

    #[test]
    fn exactly_what_was_shown_goes() {
        let (b, mut h) = with(Pm::Pacman);
        pacman(&b, "'gimp  3-1' 'gegl  1-1'", "'gimp  3-1'");
        assert_eq!(h.act("uninstall gimp"), Err(CHANGED)); // not shown
        b.said();
        assert_eq!((h.act("preview-uninstall gimp"), b.said()), (Ok(()), "gimp  3-1\ngegl  1-1\n".into()));
        assert_eq!(h.act("uninstall gegl"), Err(CHANGED)); // another one was shown
        b.said();
        assert_eq!((h.act("uninstall gimp"), b.said()), (Ok(()), "RAN -R --noconfirm -- gimp gegl\n".into()));
        assert_eq!((h.act("preview-uninstall gimp"), b.said()), (Err(ended::FAILED), "gimp isn't installed any more.\n".into()));
        std::fs::remove_file(b.pc.path("/gone")).unwrap();
        assert_eq!(h.act("preview-uninstall gimp"), Ok(()));
        pacman(&b, "'gimp  3-1' 'gegl  1-1' 'babl  1-1'", "'gimp  3-1'");
        b.said();
        assert_eq!(h.act("uninstall gimp"), Err(CHANGED));
        assert_eq!(
            b.said(),
            "Stopped: the list changed since you approved it. New on the list:\nbabl\nNothing was removed. Try again to see the new list.\n"
        );
    }

    #[test]
    fn parts_of_the_system_stay() {
        let (b, mut h) = with(Pm::Pacman);
        pacman(&b, "'gimp  3-1' 'networkmanager  1-1' 'gegl  1-1'", "'gimp  3-1'");
        assert_eq!(h.act("preview-uninstall gimp"), Ok(()));
        assert_eq!(b.said(), "gimp  3-1\n# 2 packages that it needed stay, because parts of the system are among them.\n");
        assert_eq!(h.act("uninstall gimp"), Ok(()));
        // or the next clean-up would take them
        assert_eq!(b.said(), "RAN -R --noconfirm -- gimp\nRAN -D --asexplicit -- networkmanager gegl\n");
        std::fs::remove_file(b.pc.path("/gone")).unwrap();
        pacman(&b, "'sudo  1-1'", "'sudo  1-1'");
        assert_eq!(h.act("preview-uninstall sudo"), Err(ended::FAILED));
        assert_eq!(b.said(), "Refused: this would remove important parts of the system: sudo.\n");
    }

    #[test]
    fn the_never_touch_list_has_the_last_word() {
        let (b, mut h) = with(Pm::Pacman);
        pacman(&b, "'gimp  3-1' 'gegl  1-1'", "'gimp  3-1'");
        assert_eq!(h.act("preview-uninstall gimp"), Ok(()));
        h.never = Never::read(&words(&["pgegl"])); // added meanwhile
        b.said();
        assert_eq!(h.act("uninstall gimp"), Err(ended::KEPT));
        assert_eq!(b.said(), "Nothing is removed: the package manager would also remove gegl, which is on your never-touch list.\n");
        h.never = None;
        assert_eq!(h.act("preview-uninstall gimp"), Err(ended::KEPT));
    }

    #[test]
    fn why_pacman_cannot() {
        let (b, mut h) = with(Pm::Pacman);
        b.program(
            "pacman",
            "[ \"$1\" = -Q ] && exit; echo ':: removing qt breaks dependency '\"'qt'\"' required by vlc'; echo 'error: failed' >&2; exit 1",
        );
        assert_eq!(h.act("preview-uninstall qt"), Err(ended::FAILED));
        assert_eq!(b.said(), "qt can't be uninstalled:\nvlc needs it.\nerror: failed\n");
    }

    #[test]
    fn with_dnf() {
        let (b, mut h) = with(Pm::Dnf);
        let gone = b.pc.path("/gone");
        let gone = gone.display();
        b.program(
            "dnf",
            &format!("case \"$*\" in --version) echo dnf5 ;; *--assumeno*) echo Removing:; echo ' gimp x86_64 2:3.0-1 fedora 1 M'; echo Transaction Summary:; exit 1 ;; *) : >{gone}; echo \"RAN $*\" ;; esac"),
        );
        b.program("rpm", &format!("case \"$1 $3\" in '-q gimp') [ ! -e {gone} ] ;; '-q gimp-3.0-1.x86_64') ;; -q*) exit 1 ;; esac"));
        assert_eq!((h.act("preview-uninstall gimp"), h.act("uninstall gimp")), (Ok(()), Ok(())));
        assert_eq!(b.said(), "gimp-3.0-1.x86_64  1 M\nRAN -y remove --setopt=clean_requirements_on_remove=False gimp-3.0-1.x86_64\n");
        b.program("rpm", "[ \"$3\" = gimp ]");
        assert_eq!(h.act("preview-uninstall gimp"), Err(ended::FAILED));
        assert_eq!(b.said(), "The list couldn't be read: rpm doesn't know gimp-3.0-1.x86_64.\n");
    }

    #[test]
    fn with_apt() {
        let (b, mut h) = with(Pm::Apt);
        let gone = b.pc.path("/gone");
        let gone = gone.display();
        let remove = "echo 'Inst other [1] (2 x)'; echo 'Remv gimp [3.0]'";
        b.program(
            "apt-get",
            &format!(
                "case \"$*\" in '-s remove -- gimp') {remove} ;; '-s remove -- gimp libgimp:i386') {remove}; echo 'Remv libgimp:i386 [3.0]' ;; '-s autoremove') echo 'Remv old [1]' ;; '-s --autoremove remove -- gimp') {remove}; \
                 echo 'Remv old [1]'; echo 'Remv libgimp:i386 [3.0]' ;; *) : >{gone}; echo \"RAN $*\" ;; esac"
            ),
        );
        b.program("apt-mark", "echo htop");
        b.program("dpkg", "echo amd64");
        let query =
            |left: &str| format!("case \"$*\" in *Architecture*) printf '{left}' ;; *Essential*) ;; *Abbrev*) echo 'ii ' ;; *) exit 1 ;; esac");
        b.program("dpkg-query", &query(""));
        assert_eq!(h.act("preview-uninstall gimp"), Ok(()));
        assert_eq!(b.said(), "gimp  3.0\nlibgimp:i386  3.0\n# other will be installed, because another package needs one of the two.\n");
        b.program("dpkg-query", &query("ii  i386\\n"));
        assert_eq!(h.act("uninstall gimp"), Ok(()));
        let said = b.said();
        assert!(
            said.starts_with("RAN -y remove -- gimp libgimp:i386\nNeeds you: gimp is also installed for another kind of processor (i386), and"),
            "{said}"
        );
        assert_eq!(h.act("preview-uninstall gimp"), Ok(()));
        b.program("dpkg-query", &query("ii  i386\\nii  amd64\\n"));
        assert_eq!(h.act("uninstall gimp"), Err(ended::FAILED));
        assert!(b.said().ends_with("gimp is still installed.\n"));
        b.program("apt-mark", "echo htop; echo libgimp");
        assert_eq!(h.act("preview-uninstall gimp"), Err(ended::FAILED));
        assert_eq!(b.said(), "gimp can't be uninstalled: libgimp is on hold. To take the hold off: sudo apt-mark unhold libgimp\n");
    }

    /// desk is a program that nothing needs, but it is there, and it uses a library that only gimp keeps.
    #[test]
    fn what_a_library_would_take_along() {
        let (b, mut h) = with(Pm::Apt);
        let apt = |named: &str| {
            let (app, old, lib) = ("echo 'Remv gimp [3.0]'", "echo 'Remv desk [1]'", "echo 'Remv libgimp [3.0]'");
            b.program(
                "apt-get",
                &format!(
                    "case \"$*\" in '-s remove -- gimp') {app} ;; '-s autoremove') {old} ;; '-s --autoremove remove -- gimp') {app}; {old}; {lib} ;; \
                     '-s remove -- gimp libgimp') {named} ;; *) echo \"RAN $*\" ;; esac"
                ),
            );
        };
        apt("echo 'Remv desk [1]'; echo 'Remv gimp [3.0]'; echo 'Remv libgimp [3.0]'");
        b.program("apt-mark", "exit 0");
        b.program("dpkg", "echo amd64");
        b.program("dpkg-query", "case \"$*\" in *Architecture*|*Essential*) ;; *Abbrev*) echo 'ii ' ;; *) exit 1 ;; esac");
        assert_eq!(h.act("preview-uninstall gimp"), Ok(()));
        let said = b.said();
        assert!(said.starts_with("gimp  3.0\n# 1 packages that only it needed stay for now"), "{said}");
        assert_eq!(h.act("uninstall gimp"), Ok(()));
        assert!(b.said().starts_with("RAN -y remove -- gimp\n"), "it stays marked as something that came with another one");
        // no answer is no list
        apt("exit 100");
        assert_eq!(h.act("preview-uninstall gimp"), Err(ended::FAILED));
        assert!(b.said().contains("didn't say what would go"));
    }

    #[test]
    fn with_zypper() {
        let (b, mut h) = with(Pm::Zypper);
        b.program("rpm", "case \"$1\" in -q) [ ! -e /nowhere/gone ] ;; esac");
        let xml = "<stream>\n<install-summary>\n<to-install>\n<solvable type=\"package\" name=\"no\" edition=\"1\"/>\n</to-install>\n<to-remove>\n\
                   <solvable type=\"package\" name=\"gimp\" edition=\"3.0-1\" arch=\"x86_64\"/>\n<solvable type=\"pattern\" name=\"x\"/>\n</to-remove>\n</install-summary>";
        b.pc.put("/xml", xml);
        let cat = |file: &str| format!("case \"$*\" in *--dry-run*) /bin/cat {} ;; *) echo \"RAN $*\" ;; esac", b.pc.path(file).display());
        b.program("zypper", &cat("/xml"));
        let instead = "# no will be installed or changed to another version, because other packages need it.\n";
        assert_eq!((h.act("preview-uninstall gimp"), b.said()), (Ok(()), format!("gimp  3.0-1\n{instead}")));
        // something else would come in than what was shown
        b.pc.put("/xml", xml.replace("name=\"no\"", "name=\"other\""));
        assert_eq!(h.act("uninstall gimp"), Err(CHANGED));
        assert!(b.said().contains("other"));
        b.pc.put("/product", xml.replace("package\" name=\"gimp", "product\" name=\"openSUSE"));
        b.program("zypper", &cat("/product"));
        assert_eq!(h.act("preview-uninstall gimp"), Err(ended::FAILED));
        assert_eq!(b.said(), "Refused: this would remove important parts of the system: openSUSE-release.\n");
        b.pc.put("/locked", " Problem:\n   remove lock to allow removal of gimp-3.0\n");
        b.program("zypper", &cat("/locked"));
        assert_eq!(h.act("preview-uninstall gimp"), Err(ended::FAILED));
        assert!(b.said().starts_with("gimp can't be uninstalled:\ngimp-3.0 is locked. \"zypper locks\" shows the locks"));
        b.pc.put(
            "/error",
            "<message type=\"error\">Not found.\n</message>\n<message type=\"info\">x</message>\n<description>Problem: 1: &apos;a&apos; needs it\n Solution 1: x\n</description>\n<description>because\n- of it\n</description>\n",
        );
        b.program("zypper", &cat("/error"));
        assert_eq!(h.act("preview-uninstall gimp"), Err(ended::FAILED));
        assert_eq!(b.said(), "gimp can't be uninstalled:\nNot found.\nProblem: 1: 'a' needs it\nbecause\n- of it\n");
    }

    #[test]
    fn snaps() {
        let (b, mut h) = with(Pm::None);
        assert_eq!(h.act("preview-uninstall-snap gimp"), Err(ended::MISSING));
        b.program(
            "snap",
            "case \"$1\" in connections) echo 'Interface Plug Slot Notes'; [ $2 != gnome-46 ] || printf 'content[x] firefox:gnome-46 gnome-46:gnome-46 -\\ncontent[y] - gnome-46:y -\\nhome gnome-46:home :home -\\n' ;; list) echo 'Name Version Rev Tracking Publisher Notes'; echo \"$2 2.10 412 latest/stable x ${NOTES:--}\" ;; *) echo \"RAN $*\" ;; esac",
        );
        b.said();
        assert_eq!(h.act("uninstall-snap gimp"), Err(CHANGED));
        b.said();
        assert_eq!((h.act("preview-uninstall-snap gimp"), b.said()), (Ok(()), "gimp  2.10\n".into()));
        assert_eq!((h.act("uninstall-snap gimp"), b.said()), (Ok(()), "RAN remove gimp\n".into()));
        for name in ["core24", "snapd", "bare"] {
            assert_eq!(h.act(&format!("preview-uninstall-snap {name}")), Err(ended::FAILED));
            assert_eq!(b.said(), format!("Refused: other Snap apps can't run without {name}.\n"));
        }
        assert_eq!(h.act("preview-uninstall-snap gnome-46"), Err(ended::FAILED));
        assert_eq!(b.said(), "Refused: other Snap apps need gnome-46: firefox. Uninstall those first.\n");
        assert_eq!(h.act("preview-uninstall-snap gimp"), Ok(()));
        h.never = Never::read(&words(&["f/home/alex/snap/gimp"])); // added meanwhile
        b.said();
        assert_eq!((h.act("uninstall-snap gimp"), b.said()), (Err(ended::KEPT), "gimp stays: it is on your never-touch list.\n".into()));
        h.never = Some(Never::default());
        b.program("snap", "echo \"$2 1 5 x y base,classic\"");
        assert_eq!(h.act("preview-uninstall-snap gnome"), Err(ended::FAILED));
        b.program("snap", "echo 'error: no matching snaps installed' >&2; exit 1");
        assert_eq!((h.act("preview-uninstall-snap gimp"), b.said().ends_with("gimp isn't installed any more.\n")), (Err(ended::FAILED), true));
        b.program("snap", "exit 1");
        assert_eq!((h.act("preview-uninstall-snap gimp"), b.said()), (Err(ended::FAILED), "Snap doesn't answer, so nothing is removed.\n".into()));
    }
}
