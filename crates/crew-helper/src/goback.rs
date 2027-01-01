// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Setting the whole system back to a restore point, and what comes after it. How it works is told in `crew_base::goback`. Nothing that runs is
//! changed: until the next start, everything can be called off.

use std::collections::BTreeSet;
use std::fs::{self, DirBuilder};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crew_base::goback::{self, Layout, MARK, Mark, Not, State, kept_name, this_boot, usual_name};
use crew_base::{ended, files, fstab, text};

use nix::errno::Errno;
use nix::fcntl::{OFlag, openat};
use nix::sys::stat::{Mode, fchmod, mkdirat};
use nix::unistd::{Gid, Uid, UnlinkatFlags, fchown, unlinkat};

use crate::accounts::{have_all, text_of};
use crate::helper::{CHANGED, Helper, List, Step, WRONG};
use crate::own::reach;
use crate::points::{self, PLACES, Point, is_subvolume, point, points, when};
use crate::schedule;
use crate::startmenu::{Kept, Menu};

/// Where the whole disk is mounted while the names change. Only root can look into it: old programs with security holes are within reach there.
const DISK: &str = "/run/tux-crew-disk";
/// What says how the disks are mounted. Today's disks count, not those of that day.
const DISK_LISTS: [&str; 2] = ["/etc/fstab", "/etc/crypttab"];
/// An update that was to be installed at the next start of that day.
const PENDING: [&str; 2] = ["/system-update", "/etc/system-update"];

fn sentence(not: &Not) -> String {
    match not {
        Not::Image => "This system keeps its version from before itself.".into(),
        Not::Part => "The system isn't in a btrfs part of its own at the top of the disk.".into(),
        Not::Name => "The system isn't started and mounted by the name of its btrfs part.".into(),
        Not::Home => "The home folders are in the same btrfs part as the system, so your own files would go back, too.".into(),
        Not::Boot => "The kernels aren't in a /boot of their own with a start menu like Fedora's.".into(),
        Not::Apart(place) => format!("{} is kept apart from the system here, and has to fit it.", place.display()),
    }
}

/// Before a step that changes packages, kernels or boot images: is this the system that the next start takes? /boot is the same for both, so a kernel
/// that comes now would be started with a system that doesn't have its modules. removes: kernels, which the other system may need.
pub fn settled(h: &Helper, removes: bool) -> Step {
    let why = match goback::state(&h.pc) {
        State::Waiting(_) => {
            "The next start of the PC takes another system, and this would go into the one that runs now. Restart the PC first, or call the change off under Restore points."
        }
        State::Inside(_) => {
            "This is the system that was kept, and the next start of the PC takes the other one. Restart the PC first, or make this one the usual system first, under Restore points."
        }
        State::After(_) if removes => "The other system may still need the older kernels. Decide about that one first, under Restore points.",
        // a new kernel takes its options from this start, where the system still had its other name. Also when the other one is deleted already
        State::After(_) | State::Plain if goback::has_a_new_name(&h.pc) => {
            "This system has just become the usual one. Restart the PC first, so that it also starts by that name."
        }
        State::After(_) | State::Plain => return Ok(()),
    };
    h.end(ended::HELD, format!("{}Nothing was changed. {why}", if h.unwatched { "Needs you: " } else { "" }))
}

/// Before a change that the system that comes with the next start wouldn't have. what: of what it has its own already.
pub fn lasts(h: &Helper, what: &str) -> Step {
    match goback::state(&h.pc) {
        State::Waiting(_) => h.end(
            ended::HELD,
            format!(
                "Nothing was changed. The next start of the PC takes another system, which has its {what} already. Restart the PC first, or call the change off under Restore points."
            ),
        ),
        _ => Ok(()),
    }
}

/// Does something in the other system, too, if there is one. False: it isn't done there.
fn in_the_other(h: &Helper, work: impl FnOnce(&Path) -> io::Result<()>) -> bool {
    if goback::state(&h.pc) == State::Plain {
        return true;
    }
    let done = || {
        let Two { mark, part, device, aside, .. } = two(h).ok()?;
        let (this, other) = if aside { (&mark.kept, &part) } else { (&part, &mark.kept) };
        let disk = Disk::try_open(h, &device, this)?;
        let other = disk.at(other);
        if other.symlink_metadata().is_err() {
            return Some(()); // somebody has deleted it
        }
        (is_subvolume(&other) && !other.is_symlink()).then(|| work(&other).ok()).flatten()
    };
    let done = done().is_some();
    if done {
        sync(h);
    }
    done
}

/// A schedule that was changed in one of the two systems holds in the other one, too. Or one that was turned off would run after a restart.
pub fn schedule_comes_along(h: &Helper) -> Step {
    // the kept system runs for one time, and what it knows of the other accounts is from another day
    let only = if is_kept_one(h) { h.user } else { None };
    // a step of a scheduled run has the lock until it has finished
    let lock = || {
        (0..20).find_map(|_| {
            h.lock().or_else(|| {
                std::thread::sleep(std::time::Duration::from_millis(200));
                None
            })
        })
    };
    if goback::state(&h.pc) == State::Plain || lock().is_some_and(|_lock| in_the_other(h, |other| schedule::carry(h, other, only))) {
        return Ok(());
    }
    let text =
        "This only holds for this system: the other one still has its schedule from before. Look at the page Schedule once more when that one runs.";
    h.end(ended::PARTLY, text)
}

/// The same for the lists of disks: a line for a drive that is gone since would keep the other system from starting. before: what the list was here
/// before this change.
pub fn disks_come_along(h: &Helper, before: &[u8]) -> Step {
    if is_kept_one(h) {
        // for one time only. The list of today is that of the other system, which can have more on it by now
        let one = |other: &Path| -> io::Result<()> {
            let there = other.join(&fstab::FILE[1..]);
            if there.is_symlink() || fs::read(&there)? != before {
                return Err(io::ErrorKind::InvalidData.into());
            }
            replace(&there, &fs::read(h.pc.path(fstab::FILE))?)
        };
        if in_the_other(h, one) {
            return Ok(());
        }
        let text = "This only holds for this system, which runs for one time. The other system has a list of its own. Look at this page once more when that one runs.";
        return h.end(ended::PARTLY, text);
    }
    if in_the_other(h, |other| todays_disks(h, other)) {
        return Ok(());
    }
    let text = "This only holds for this system. The other system still has its list from before, and may not start without a drive that is on it. Look at this page once more when that one runs.";
    h.end(ended::PARTLY, text)
}

/// Is this the system that is kept, started for one time?
pub fn is_kept_one(h: &Helper) -> bool {
    matches!(goback::state(&h.pc), State::Inside(_))
}

/// Before every step that changes something: the power may have gone while two systems were to change their places.
pub fn tidy(h: &Helper) {
    match goback::state(&h.pc) {
        State::Plain => {
            if let Ok(layout) = goback::layout(&h.pc)
                && let Ok(menu) = Menu::open(h, &layout.part)
            {
                menu.tidy(&h.pc.path("/"), &layout.part);
            }
        }
        State::After(mark) => {
            let Ok(Two { part, device, .. }) = two(h) else { return };
            let now = h.pc.path("/");
            let Some(menu) = Menu::open(h, &part).ok().filter(|menu| menu.is_for_another(&now, None)) else { return };
            let Some(disk) = Disk::try_open(h, &device, &part) else { return };
            let (title, folder) = (title(mark.at as f64), disk.at(&mark.kept));
            if !menu.is_for_another(&now, Some(&folder)) {
                return;
            }
            let kept = Kept { folder: &folder, name: &mark.kept, title: &title, entry: &mark.entry };
            let _ = menu.arrange(&now, &menu.default(), &part, Some(&kept));
        }
        State::Waiting(_) | State::Inside(_) => {}
    }
}

// ---------- the whole disk ----------------------------------------------------------

/// All parts of the disk with the system in one folder, for as long as this lives.
struct Disk<'a> {
    h: &'a Helper,
    top: PathBuf,
}

impl<'a> Disk<'a> {
    /// name: of the part that runs now.
    fn open(h: &'a Helper, device: &Path, name: &str) -> Result<Disk<'a>, i32> {
        match Disk::try_open(h, device, name) {
            Some(disk) => Ok(disk),
            None => h.end(ended::FAILED, "The disk with the system couldn't be opened as a whole. Nothing was changed."),
        }
    }

    fn try_open(h: &'a Helper, device: &Path, name: &str) -> Option<Disk<'a>> {
        let top = h.pc.path(DISK);
        if files::mount_points(&h.pc).iter().any(|p| p.as_os_str() == DISK) {
            h.ask(&["umount", &top.to_string_lossy()]); // from a run that was cut off
        }
        let _ = fs::remove_dir(&top);
        let made = DirBuilder::new().mode(0o700).create(&top).is_ok();
        let disk = Disk { h, top };
        let words = ["mount", "-t", "btrfs", "-o", "subvolid=5,nosuid,nodev,noexec,nosymfollow"];
        let place = [&device.to_string_lossy()[..], &disk.top.to_string_lossy()].map(String::from);
        let mount = |words: &[&str]| h.ask(&[words, &[&place[0], &place[1]]].concat()).worked();
        // a kernel before 5.10 doesn't know the last word
        let mounted = made && (mount(&words) || mount(&[&words[..4], &["subvolid=5,nosuid,nodev,noexec"]].concat()));
        let same = |a: &Path, b: &Path| a.metadata().ok().zip(b.metadata().ok()).is_some_and(|(a, b)| (a.dev(), a.ino()) == (b.dev(), b.ino()));
        (mounted && same(&disk.at(name), &h.pc.path("/"))).then_some(disk)
    }

    fn at(&self, name: &str) -> PathBuf {
        self.top.join(name)
    }

    /// The btrfs parts inside this one, the innermost first. None: btrfs doesn't say it, or says something that isn't so. Every user can make such
    /// parts, with line breaks in their names and below links, so none is believed before it was reached step by step.
    fn inside(&self, name: &str) -> Option<Vec<PathBuf>> {
        let said = self.h.ask(&["btrfs", "subvolume", "list", &self.top.to_string_lossy()]);
        let lines = said.lines();
        let paths = lines.iter().filter_map(|line| line.split_once(" path ")).map(|(_, path)| PathBuf::from(path));
        let mut all: Vec<PathBuf> = paths.filter_map(|p| p.strip_prefix(name).ok().map(Path::to_path_buf)).filter(|p| p.parent().is_some()).collect();
        all.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
        let top = self.at(name);
        let there = |p: &PathBuf| reach(&top, p, true).is_ok() && is_subvolume(&top.join(p));
        (said.worked() && all.iter().all(there)).then_some(all)
    }

    /// Deletes one of the systems with everything in it. Never the one that runs, and never one with a usual name.
    fn delete(&self, name: &str) -> bool {
        let folder = self.at(name);
        let running = folder.metadata().ok().zip(self.h.pc.path("/").metadata().ok()).is_some_and(|(a, b)| (a.dev(), a.ino()) == (b.dev(), b.ino()));
        if usual_name(name).is_none() || running || folder.is_symlink() || !is_subvolume(&folder) {
            return false;
        }
        let Some(inside) = self.inside(name) else { return false };
        let gone = |path: &Path| self.h.btrfs(&["subvolume", "delete", &path.to_string_lossy()]);
        inside.iter().all(|p| gone(&folder.join(p))) && gone(&folder)
    }

    /// Systems that are kept under such a name, whether this one knows them or not.
    fn kept(&self, part: &str) -> Vec<String> {
        let names = fs::read_dir(&self.top).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok());
        names.filter(|name| usual_name(name) == Some(part)).collect()
    }
}

impl Drop for Disk<'_> {
    fn drop(&mut self) {
        self.h.ask(&["umount", &self.top.to_string_lossy()]);
        let _ = fs::remove_dir(&self.top);
    }
}

// ---------- before it: what would come ----------------------------------------------

/// What stands in the way, or what the user should know before it.
struct Plan {
    layout: Layout,
    point: Point,
    /// What the app puts into words.
    facts: Vec<String>,
}

fn row<'a>(table: &'a str, name: &str) -> Option<Vec<&'a str>> {
    table.lines().map(|line| line.split(':').collect::<Vec<_>>()).find(|row| row[0] == name)
}

/// The accounts of people. number: from which on they are.
fn people(table: &str) -> BTreeSet<&str> {
    let row = |line: &'_ str| -> Option<bool> { line.split(':').nth(2)?.parse::<u32>().ok().map(|n| (1000..60000).contains(&n)) };
    table.lines().filter(|line| row(line) == Some(true)).filter_map(|line| line.split(':').next()).collect()
}

fn accounts(h: &Helper, then: &Path) -> Result<Vec<String>, String> {
    let read = |top: &Path, file: &str| text_of(&top.join(file));
    let now = h.pc.path("/");
    let (old, new) = (read(then, "etc/passwd"), read(&now, "etc/passwd"));
    if row(&old, "root").is_none() {
        return Err("The accounts in this restore point can't be read.".into());
    }
    let missing: Vec<&str> = people(&new).difference(&people(&old)).copied().collect();
    let me = h.user.map(|n| n.to_string()).and_then(|n| new.lines().map(|l| l.split(':').collect::<Vec<_>>()).find(|r| r.get(2) == Some(&&*n)));
    let mut facts: Vec<String> = vec![];
    if let Some(me) = &me {
        if missing.contains(&me[0]) || row(&old, me[0]).is_some_and(|then| then.get(2) != me.get(2)) {
            return Err(format!("Your account {} wasn't there yet at that time, so you couldn't sign in.", me[0]));
        }
        let secret = |top: &Path| row(&read(top, "etc/shadow"), me[0]).and_then(|r| r.get(1).map(|s| s.to_string()));
        if secret(then) != secret(&now) {
            facts.push("password".into());
        }
        let is_admin = |top: &Path| leads(&read(top, "etc/group"), &read(top, "etc/passwd"), &have_all(top), me[0]);
        if is_admin(&now) && !is_admin(then) {
            facts.push("no-admin".into());
        }
    }
    facts.extend(missing.iter().map(|name| format!("account {name}")));
    facts.extend(revived(h, then, me.as_ref().map(|me| me[0])).into_iter().map(|name| format!("again {name}")));
    Ok(facts)
}

/// Is this account an administrator? all: who has all rights there.
fn leads(groups: &str, accounts: &str, all: &BTreeSet<String>, name: &str) -> bool {
    let main = row(accounts, name).and_then(|r| r.get(3).copied());
    let member = |group: &str| {
        let named = |r: &Vec<&str>| r.get(3).is_some_and(|all| all.split(',').any(|one| one == name));
        row(groups, group).is_some_and(|r| named(&r) || main.is_some() && main == r.get(2).copied())
    };
    all.iter().any(|who| who.strip_prefix('%').map_or(who == name, member))
}

/// Whoever could do something at that time that isn't possible any more: accounts that were deleted or locked since, got another password, or are no
/// administrators any more. me: the user, whose own password is a fact for itself.
fn revived(h: &Helper, then: &Path, me: Option<&str>) -> Vec<String> {
    let read = |top: &Path, file: &str| text_of(&top.join(file));
    let now = h.pc.path("/");
    let (shadow_then, shadow_now) = (read(then, "etc/shadow"), read(&now, "etc/shadow"));
    let (groups_then, groups_now) = (read(then, "etc/group"), read(&now, "etc/group"));
    let (passwd, accounts_now) = (read(then, "etc/passwd"), read(&now, "etc/passwd"));
    let sign_in = |table: &str, name: &str| row(table, name).map(|r| [1, 7].map(|n| r.get(n).copied().unwrap_or_default().to_string()));
    let (all_then, all_now) = (have_all(then), have_all(&now));
    let changed = |name: &&str| {
        let other = Some(*name) != me && sign_in(&shadow_then, name) != sign_in(&shadow_now, name);
        other || leads(&groups_then, &passwd, &all_then, name) && !leads(&groups_now, &accounts_now, &all_now, name)
    };
    let keys = |top: &Path| -> BTreeSet<String> {
        let all = read(top, "root/.ssh/authorized_keys");
        all.lines().map(|line| line.trim().to_string()).filter(|line| !line.is_empty() && !line.starts_with('#')).collect()
    };
    let gone_keys = !keys(then).is_subset(&keys(&now));
    people(&passwd).into_iter().chain(["root"]).filter(|name| changed(name) || *name == "root" && gone_keys).map(String::from).collect()
}

fn disk_lists_differ(h: &Helper, then: &Path) -> bool {
    let rows = |text: String| -> Vec<Vec<String>> {
        let rows = text.lines().map(|l| l.split_whitespace().map(String::from).collect::<Vec<_>>());
        rows.filter(|r: &Vec<String>| r.first().is_some_and(|w| !w.starts_with('#'))).collect()
    };
    let read = |top: &Path, file: &str| rows(fs::read_to_string(top.join(&file[1..])).unwrap_or_default());
    DISK_LISTS.iter().any(|file| read(then, file) != read(&h.pc.path("/"), file))
}

/// btrfs parts inside the system that aren't ours. They would stay behind, so they have to be empty.
fn others(h: &Helper, disk: &Disk, part: &str) -> Result<Vec<PathBuf>, i32> {
    let Some(inside) = disk.inside(part) else { return h.end(ended::FAILED, "btrfs doesn't say which parts the disk has.") };
    let ours = |p: &PathBuf| PLACES.iter().any(|place| p.starts_with(&place[1..]));
    let all: Vec<PathBuf> = inside.into_iter().filter(|p| !ours(p)).collect();
    let empty = |p: &&PathBuf| fs::read_dir(disk.at(part).join(p)).is_ok_and(|mut f| f.next().is_none());
    match all.iter().find(|p| !empty(p)) {
        Some(full) => h.end(
            ended::FAILED,
            format!("/{} is a btrfs part of its own inside the system, and there is something in it. That would stay behind.", full.display()),
        ),
        None => Ok(all),
    }
}

fn plan(h: &mut Helper, id: &str) -> Result<Plan, i32> {
    if !["btrfs", "mount", "umount", "sync"].iter().all(|name| h.have(name)) {
        return h.unsupported();
    }
    if goback::state(&h.pc) != State::Plain {
        return h.end(ended::FAILED, "There is still a system from before. Decide about that one first.");
    }
    let layout = match goback::layout(&h.pc) {
        Ok(layout) => layout,
        Err(not) => return h.end(ended::MISSING, sentence(&not)),
    };
    if let Some(other) = points::other_snapshots(&h.pc) {
        return h.end(ended::MISSING, format!("{other} makes the snapshots here, so going back is left to it."));
    }
    let Some(point) = point(&h.pc, id) else { return h.end(ended::FAILED, points::GONE) };
    let then = point.snapshot(&h.pc);
    let whole = is_subvolume(&then) && ["etc/fstab", "etc/passwd", "usr/lib/systemd/systemd"].iter().all(|f| then.join(f).is_file());
    if !whole {
        return h.end(ended::FAILED, "This restore point doesn't hold a whole system.");
    }
    if !fs::read_to_string(then.join("etc/fstab")).is_ok_and(|text| goback::in_fstab(&text, &layout.part)) {
        return h.end(ended::FAILED, "This restore point comes from a system that was set up in another way.");
    }
    let mut facts = match accounts(h, &then) {
        Ok(facts) => facts,
        Err(why) => return h.end(ended::FAILED, why),
    };
    let menu = match Menu::open(h, &layout.part) {
        Ok(menu) => menu,
        Err(why) => return h.end(ended::MISSING, why),
    };
    let Some(best) = menu.best(&then, &menu.default()) else {
        return h.end(ended::FAILED, "None of the kernels in /boot was installed at that time. A kernel has to fit the system it starts, so this restore point is too old to go back to. Single files can still be copied out of it.");
    };
    facts.insert(0, format!("kernel {}", best.version));
    facts.extend(menu.only_for(&h.pc.path("/"), &then).into_iter().map(|version| format!("aside {version}")));
    drop(menu);
    if disk_lists_differ(h, &then) {
        facts.push("disks".into());
    }
    let disk = Disk::open(h, &layout.device, &layout.part)?;
    others(h, &disk, &layout.part)?;
    facts.extend(disk.kept(&layout.part).into_iter().map(|name| format!("leftover {name}")));
    drop(disk);
    Ok(Plan { layout, point, facts })
}

/// All that the user sees before agreeing: also accounts, kernels and what is deleted first.
fn agreed(id: &str, facts: &[String]) -> String {
    [id].into_iter().chain(facts.iter().map(String::as_str)).collect::<Vec<_>>().join("\n")
}

/// preview-goback <id>: what the app has to say before it asks.
pub fn preview_goback(h: &mut Helper, words: &[&str]) -> Step {
    h.alone()?;
    let [id] = words else { return h.end(WRONG, "Unknown action.") };
    let plan = plan(h, id)?;
    plan.facts.iter().for_each(|fact| h.say(fact));
    h.shown.put("goback", List::Text(agreed(id, &plan.facts)));
    Ok(())
}

// ---------- doing it ----------------------------------------------------------------

/// A folder instead of what a snapshot has in the place of a btrfs part that was inside the system: a folder that nothing can be put into.
/// Never through a link: such a part can lie in a folder of any user, and be given to them.
fn real_folder(top: &Path, way: &Path, like: &Path) -> io::Result<()> {
    let (Some(parent), Some(name)) = (way.parent(), way.file_name()) else { return Ok(()) };
    let parent = match reach(top, parent, true) {
        Ok(parent) => parent,
        // at that time there was no such folder, or a link or a file in its place
        Err(e) if [Errno::ENOENT, Errno::ENOTDIR, Errno::ELOOP].iter().any(|not| e.raw_os_error() == Some(*not as i32)) => return Ok(()),
        Err(e) => return Err(e),
    };
    let _ = unlinkat(&parent, name, UnlinkatFlags::RemoveDir);
    let about = like.symlink_metadata()?;
    match mkdirat(&parent, name, Mode::S_IRWXU) {
        Ok(()) => {}
        Err(nix::Error::EEXIST) => return Ok(()), // it was an ordinary folder at that time, with something in it, or a link
        Err(e) => return Err(e.into()),
    }
    let new = openat(&parent, name, OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC, Mode::empty())?;
    fchown(&new, Some(Uid::from_raw(about.uid())), Some(Gid::from_raw(about.gid())))?;
    Ok(fchmod(&new, Mode::from_bits_truncate(about.mode() & 0o7777))?)
}

/// The restore points come along. As they can't be moved, the new system gets one more snapshot of each, which takes no space.
fn carry_points(h: &Helper, new: &Path) -> io::Result<()> {
    let all = points(&h.pc, "");
    for place in PLACES {
        let folder = new.join(&place[1..]);
        if folder.is_symlink() || folder.parent().is_none_or(Path::is_symlink) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // what the snapshot has in their places are empty folders
        for name in
            fs::read_dir(&folder).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok()).filter(|n| points::is_id(n))
        {
            let _ = fs::remove_dir(folder.join(&name).join("snapshot"));
            let _ = fs::remove_dir(folder.join(&name));
        }
        for point in all.iter().filter(|p| p.place == place) {
            fs::create_dir_all(&folder)?;
            let own = folder.join(&point.id);
            DirBuilder::new().mode(0o700).create(&own)?;
            let (from, to) = (point.snapshot(&h.pc), own.join("snapshot"));
            if !h.btrfs(&["subvolume", "snapshot", "-r", &from.to_string_lossy(), &to.to_string_lossy()]) {
                return Err(io::ErrorKind::Other.into());
            }
        }
    }
    Ok(())
}

/// The restore points that were made in one of the two systems since they changed their places. The other one gets them, too.
fn carry_new_points(h: &Helper, from: &Path, to: &Path, since: i64) -> io::Result<()> {
    let since = text::date(since as f64, "%Y%m%d-%H%M%S");
    for place in PLACES {
        let (theirs, folder) = (from.join(&place[1..]), to.join(&place[1..]));
        if [&theirs, &folder].iter().any(|f| f.is_symlink() || f.parent().is_none_or(Path::is_symlink)) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let names = fs::read_dir(&theirs).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok());
        for name in names.filter(|n| points::is_id(n) && n[..since.len()] > since[..]) {
            let (snapshot, own) = (theirs.join(&name).join("snapshot"), folder.join(&name));
            if own.join("snapshot").symlink_metadata().is_ok() || snapshot.is_symlink() || !is_subvolume(&snapshot) {
                continue;
            }
            fs::create_dir_all(&folder)?;
            if own.symlink_metadata().is_err() {
                DirBuilder::new().mode(0o700).create(&own)?;
            }
            if !h.btrfs(&["subvolume", "snapshot", "-r", &snapshot.to_string_lossy(), &own.join("snapshot").to_string_lossy()]) {
                return Err(io::ErrorKind::Other.into());
            }
        }
    }
    Ok(())
}

/// Makes a system out of the copy: with today's disks and schedules, all restore points, and no update that waits for a start.
fn furnish(h: &Helper, new: &Path, others: &[PathBuf]) -> io::Result<()> {
    carry_points(h, new)?;
    schedule::carry(h, new, None)?;
    for path in others {
        real_folder(new, path, &h.pc.path("/").join(path))?;
    }
    for link in PENDING {
        let link = new.join(&link[1..]);
        if link.is_symlink() {
            fs::remove_file(link)?;
        }
    }
    todays_disks(h, new)
}

/// Puts another text into a file of the other system in one go: with a full disk or without power, that system would start without its disks.
fn replace(file: &Path, text: &[u8]) -> io::Result<()> {
    let (about, folder) = (file.symlink_metadata()?, file.parent().unwrap_or(Path::new("/")));
    let new = folder.join(format!(".{}.tux-crew", file.file_name().unwrap_or_default().to_string_lossy()));
    let _ = fs::remove_file(&new); // from an attempt that was cut off
    let written = || {
        let mut out = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new)?;
        out.write_all(text)?;
        fchown(&out, Some(Uid::from_raw(about.uid())), Some(Gid::from_raw(about.gid())))?;
        out.set_permissions(fs::Permissions::from_mode(about.mode() & 0o7777))?;
        out.sync_all()?;
        fs::rename(&new, file)
    };
    written().inspect_err(|_| drop(fs::remove_file(&new)))
}

/// The lists of the other system become those of this one.
fn todays_disks(h: &Helper, new: &Path) -> io::Result<()> {
    for file in DISK_LISTS {
        let (from, to) = (h.pc.path(file), new.join(&file[1..]));
        let now = match fs::read(&from) {
            Ok(now) => now,
            Err(e) if e.kind() == io::ErrorKind::NotFound => vec![],
            Err(e) => return Err(e),
        };
        if to.is_symlink() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        match fs::read(&to) {
            Ok(then) if then == now => {}
            Ok(_) => replace(&to, &now)?,
            Err(_) if now.is_empty() => {}
            Err(_) => {
                fs::copy(&from, &to)?;
            }
        }
    }
    Ok(())
}

fn put_mark(system: &Path, mark: &Mark) -> io::Result<()> {
    let folder = system.join(".tux-crew");
    if folder.is_symlink() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if !folder.is_dir() {
        fs::create_dir(&folder)?;
    }
    let file = system.join(&MARK[1..]);
    let _ = fs::remove_file(&file); // or a link could lead elsewhere
    fs::write(&file, mark.text())?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644))
}

fn sync(h: &Helper) {
    h.write_down();
    h.ask(&["sync", "-f", &h.pc.path("/boot").to_string_lossy()]);
}

/// The line of the kept system in the menu at the start.
fn title(since: f64) -> String {
    format!("System kept by Tux Crew since {}", text::date(since, "%Y-%m-%d %H:%M"))
}

/// Deletes a system that is of no use. If that doesn't work, it holds on to its space, and no page would show it.
fn discard(h: &Helper, disk: &Disk, name: &str) {
    if disk.at(name).symlink_metadata().is_ok() && !disk.delete(name) {
        h.say(format!("{name} on the system disk couldn't be deleted, and still takes space. Going back once more deletes it first."));
    }
}

/// goback <id>
pub fn goback(h: &mut Helper, words: &[&str]) -> Step {
    h.alone()?;
    let [id] = words else { return h.end(WRONG, "Unknown action.") };
    let List::Text(shown) = h.approved("goback")? else { return Err(CHANGED) };
    let Plan { layout: Layout { part, device }, point, facts } = plan(h, id)?;
    if shown != agreed(id, &facts) {
        return h.end(CHANGED, "Something has changed since you were asked. Nothing was done.");
    }
    h.say("Making a restore point of the system as it is now.");
    points::create(h, "auto", false)?;
    let h = &*h;
    let kept = kept_name(&part, &text::date(h.pc.now(), "%Y%m%d-%H%M%S"));
    let disk = Disk::open(h, &device, &part)?;
    let others = others(h, &disk, &part)?;
    for name in disk.kept(&part) {
        h.say(format!("Deleting {name}, which an attempt that was cut off left behind."));
        if !disk.delete(&name) {
            return h.end(ended::FAILED, format!("{name} couldn't be deleted. Nothing else was changed."));
        }
    }
    let menu = match Menu::open(h, &part) {
        Ok(menu) => menu,
        Err(why) => return h.end(ended::MISSING, why),
    };
    let entry = menu.default();
    let mark = Mark {
        kept: kept.clone(),
        point: point.id.clone(),
        at: h.pc.now() as i64,
        was: 0,
        boot: this_boot(&h.pc),
        fresh: true,
        back: true,
        entry: entry.clone(),
    };
    let (new, now) = (disk.at(&kept), disk.at(&part));
    h.say(format!("Preparing the system of {}.", when(&point.id)));
    let prepared = h.btrfs(&["subvolume", "snapshot", &point.snapshot(&h.pc).to_string_lossy(), &new.to_string_lossy()])
        && furnish(h, &new, &others).and_then(|()| put_mark(&new, &mark)).is_ok();
    if !prepared {
        discard(h, &disk, &kept);
        return h.end(ended::FAILED, "The system of that day couldn't be prepared. Nothing was changed.");
    }
    sync(h);
    let title = title(h.pc.now());
    let other = Kept { folder: &now, name: &kept, title: &title, entry: &entry };
    let done = menu.switch((&new, &entry), &part, Some(&other), &now, || {
        sync(h);
        files::exchange(&disk.top, &part, &kept)
    });
    if let Err(e) = done {
        let _ = menu.arrange(&h.pc.path("/"), &entry, &part, None);
        discard(h, &disk, &kept);
        sync(h);
        return h.end(ended::FAILED, format!("The systems couldn't change their places: {}. Everything is as it was.", text::reason(&e)));
    }
    let _ = put_mark(&h.pc.path("/"), &mark);
    sync(h);
    h.say(format!("The next start of the PC takes the system of {}.", when(&point.id)));
    Ok(())
}

// ---------- after it ----------------------------------------------------------------

/// The two systems: this one, and the other one with its name.
struct Two {
    mark: Mark,
    part: String,
    device: PathBuf,
    /// This is the one that is kept, not the usual one.
    aside: bool,
    /// The names changed since the last start of the PC.
    waiting: bool,
}

fn two(h: &Helper) -> Result<Two, i32> {
    let (mark, aside, waiting) = match goback::state(&h.pc) {
        State::Plain => return h.end(ended::FAILED, "There is no system from before any more."),
        State::After(mark) => (mark, false, false),
        State::Inside(mark) => (mark, true, false),
        State::Waiting(mark) => (mark, true, true),
    };
    let device = files::mount_table(&h.pc).iter().rfind(|m| m.place.as_os_str() == "/").map(|m| m.source.clone()).unwrap_or_default();
    let part = usual_name(&mark.kept).unwrap_or_default().to_string();
    Ok(Two { mark, part, device, aside, waiting })
}

/// Deletes kernels that only the other system could use.
fn delete_kernels(h: &Helper, menu: &Menu, orphans: &[(String, Vec<PathBuf>)]) {
    for (version, files) in orphans {
        let done = files.iter().all(|file| fs::remove_file(h.pc.path(file)).is_ok());
        menu.forget(version);
        h.say(if done { format!("Kernel deleted: {version}") } else { format!("Kernel {version} couldn't be deleted completely.") });
    }
}

/// Lets this app forget the other system when somebody else has deleted it, or a power failure came before its kernels were gone, too.
fn gone(h: &Helper, menu: &Menu, part: &str) -> Step {
    if !menu.orphans().is_empty() {
        // back in the menu, they would be the first in it, and start a system without drivers
        return h.end(ended::FAILED, "The other system isn't there any more, but its kernels are. \"Delete the other system\" takes them away, too.");
    }
    let _ = menu.arrange(&h.pc.path("/"), &menu.default(), part, None);
    let _ = fs::remove_file(h.pc.path(MARK));
    h.end(ended::FAILED, "The other system isn't there any more.")
}

/// goback-return: this app's way back. The kept system gets the usual name again.
pub fn goback_return(h: &mut Helper, _: &[&str]) -> Step {
    h.alone()?;
    let h = &*h;
    let Two { mark, part, device, aside, waiting } = two(h)?;
    let menu = match Menu::open(h, &part) {
        Ok(menu) => menu,
        Err(why) => return h.end(ended::MISSING, why),
    };
    let disk = Disk::open(h, &device, if aside { &mark.kept } else { &part })?;
    let other = disk.at(if aside { &part } else { &mark.kept });
    if other.symlink_metadata().is_err() && aside {
        // somebody deleted the usual one, so nothing would start any more without this
        let done = menu.arrange(&h.pc.path("/"), &mark.entry, &part, None).and_then(|()| fs::rename(disk.at(&mark.kept), &other));
        let _ = fs::remove_file(h.pc.path(MARK));
        sync(h);
        if done.is_err() {
            return h.end(ended::FAILED, "This system couldn't get its usual name back.");
        }
        h.say("The other system was gone. This system is the usual one again.");
        return Ok(());
    }
    if !is_subvolume(&other) || other.is_symlink() {
        return gone(h, &menu, &part);
    }
    let unused = waiting && mark.fresh; // nobody ever saw it, so there is nothing to keep
    let (this, last) = (disk.at(if aside { &mark.kept } else { &part }), menu.default());
    // which of the two comes, and which one is kept
    let (comes, stays) = if aside { (&this, &other) } else { (&other, &this) };
    // called off, or one more change
    let (at, was) = if waiting && mark.was > 0 { (mark.was, 0) } else { (h.pc.now() as i64, mark.at) };
    let new = Mark { at, was, boot: this_boot(&h.pc), fresh: false, back: !mark.back, entry: last.clone(), ..mark.clone() };
    // what was scheduled there can have been turned off here since, and a drive that it waits for can be gone
    if !aside && schedule::carry(h, comes, None).and_then(|()| todays_disks(h, comes)).is_err()
        // both get what was made in the other one, or it goes when that is deleted one day
        || !unused && carry_new_points(h, stays, comes, mark.at).and_then(|()| carry_new_points(h, comes, stays, mark.at)).is_err()
        || put_mark(comes, &new).is_err()
    {
        return h.end(ended::FAILED, "The other system can't be written to. Nothing was changed.");
    }
    let title = title(h.pc.now());
    let kept = Kept { folder: stays, name: &mark.kept, title: &title, entry: &last };
    let done = menu.switch((comes, &mark.entry), &part, (!unused).then_some(&kept), stays, || {
        sync(h);
        files::exchange(&disk.top, &part, &mark.kept)
    });
    if let Err(e) = done {
        let kept = Kept { folder: comes, name: &mark.kept, title: &title, entry: &mark.entry };
        let _ = menu.arrange(stays, &last, &part, Some(&kept));
        let _ = put_mark(&h.pc.path("/"), &mark);
        return h.end(ended::FAILED, format!("The systems couldn't change their places: {}. Everything is as it was.", text::reason(&e)));
    }
    if unused {
        let _ = fs::remove_file(h.pc.path(MARK));
        discard(h, &disk, &mark.kept);
    } else {
        let _ = put_mark(&disk.at(&mark.kept), &new);
    }
    sync(h);
    h.say(if aside { "This system is the usual one again." } else { "The next start of the PC takes the system from before." });
    Ok(())
}

/// Folders on the never-touch list have their own content in the other system: that of another day.
fn spare_there(h: &Helper, disk: &Disk, kept: &str) -> Step {
    let top = disk.at(kept);
    let there = |folder: &Path| {
        let mut path = top.clone();
        for part in folder.strip_prefix("/").unwrap_or(folder) {
            path.push(part);
            // the list also has where a link leads to
            if !path.symlink_metadata().is_ok_and(|about| !about.is_symlink()) {
                return false;
            }
        }
        !path.is_dir() || fs::read_dir(&path).is_ok_and(|mut all| all.next().is_some())
    };
    match h.known_list()?.folders().find(|folder| there(folder)) {
        Some(folder) => h.end(
            ended::KEPT,
            format!(
                "Nothing is deleted: {} is on your never-touch list, and the other system has its own version of it. Take it off the list first if that one can go.",
                folder.display()
            ),
        ),
        None => Ok(()),
    }
}

/// preview-goback-keep: which kernels go with the other system.
pub fn preview_goback_keep(h: &mut Helper, _: &[&str]) -> Step {
    h.alone()?;
    h.known_list()?;
    let Two { mark, part, device, aside, .. } = two(h)?;
    if aside {
        return h.end(ended::FAILED, "This is the system from before itself, so it can't be deleted from here.");
    }
    spare_there(h, &Disk::open(h, &device, &part)?, &mark.kept)?;
    let orphans = match Menu::open(h, &part) {
        Ok(menu) => menu.orphans(),
        Err(why) => return h.end(ended::MISSING, why),
    };
    let kernels: Vec<String> = orphans.iter().map(|(version, _)| format!("kernel {version}")).collect();
    kernels.iter().for_each(|kernel| h.say(kernel));
    h.shown.put("goback-keep", List::Text(agreed(&mark.kept, &kernels)));
    Ok(())
}

/// goback-keep: deletes the system from before, and the kernels that only it had.
pub fn goback_keep(h: &mut Helper, _: &[&str]) -> Step {
    h.alone()?;
    let List::Text(shown) = h.approved("goback-keep")? else { return Err(CHANGED) };
    let h = &*h;
    let Two { mark, part, device, aside, .. } = two(h)?;
    let menu = match Menu::open(h, &part) {
        Ok(menu) => menu,
        Err(why) => return h.end(ended::MISSING, why),
    };
    let kernels: Vec<String> = menu.orphans().iter().map(|(version, _)| format!("kernel {version}")).collect();
    if aside || shown != agreed(&mark.kept, &kernels) {
        return h.end(CHANGED, "Something has changed since you were asked. Nothing was done.");
    }
    let disk = Disk::open(h, &device, &part)?;
    spare_there(h, &disk, &mark.kept)?;
    if carry_new_points(h, &disk.at(&mark.kept), &h.pc.path("/"), mark.at).is_err() {
        return h.end(ended::FAILED, "The restore points that were made in the other system couldn't be brought here, so nothing was deleted.");
    }
    let orphans = menu.orphans(); // before the menu forgets them
    if disk.at(&mark.kept).symlink_metadata().is_ok() && !disk.delete(&mark.kept) {
        return h.end(ended::FAILED, "The system from before couldn't be deleted completely.");
    }
    delete_kernels(h, &menu, &orphans);
    let done = menu.arrange(&h.pc.path("/"), &menu.default(), &part, None).is_ok() && fs::remove_file(h.pc.path(MARK)).is_ok();
    sync(h);
    if !done {
        return h.end(ended::FAILED, "The system from before is deleted, but its line in the start menu couldn't be taken away.");
    }
    h.say("The system from before is deleted.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    const ID: &str = "20261225-120000-hand";
    const PASSWD: &str = "root:x:0:0:root:/root:/bin/sh\nalex:x:1000:1000:Alex:/home/alex:/bin/sh\n";
    const FSTAB: &str = "UUID=1 / btrfs subvol=root 0 0\n";

    /// Everything but the disk itself: whether that can be opened as a whole is tried with a real one, see system-tests.
    fn bench() -> Bench {
        let b = Bench::new();
        b.pc.put(
            "/proc/self/mountinfo",
            "20 1 0:30 /root / rw - btrfs /dev/sda3 rw\n21 20 8:2 / /boot rw - ext4 /dev/sda2 rw\n22 20 0:30 /home /home rw - btrfs /dev/sda3 rw\n",
        );
        b.pc.put("/proc/cmdline", "root=UUID=1 ro rootflags=subvol=root\n");
        b.pc.put("/boot/grub2/grub.cfg", "${saved_entry} blscfg");
        b.pc.put(
            "/boot/loader/entries/a-7.2.11.conf",
            "title x\nversion 7.2.11\nlinux /vmlinuz-7.2.11\ninitrd /initramfs-7.2.11.img\noptions rootflags=subvol=root\n",
        );
        ["/boot/vmlinuz-7.2.11", "/boot/initramfs-7.2.11.img", "/isroot"].iter().for_each(|file| {
            b.pc.put(file, "");
        });
        for top in ["", &format!("{}/{ID}/snapshot", PLACES[0])] {
            let put = |file: &str, text: &str| b.pc.put(&format!("{top}{file}"), text);
            put("/etc/passwd", PASSWD);
            put("/etc/shadow", "root:!:1\nalex:one:1\n");
            put("/etc/fstab", FSTAB);
            put("/isroot", "");
            put("/usr/lib/systemd/systemd", "");
            put("/usr/lib/modules/7.2.11/modules.dep", "");
        }
        b.tells(&["btrfs", "umount", "sync", "grub2-editenv"]);
        b.program("mount", "exit 1");
        b
    }

    const KEPT: &str = "root.before-20261226-013000";

    /// The same after going back: the other system lies on the disk as KEPT, and in /kept as long as the disk isn't mounted as a whole.
    fn bench_with_two(running: &str, boot: &str) -> Bench {
        let b = bench();
        let (top, disk, other) =
            (b.pc.path("/").display().to_string(), b.pc.path(DISK).display().to_string(), if running == "root" { KEPT } else { "root" });
        let table = b.pc.read("/proc/self/mountinfo").unwrap();
        b.pc.put("/proc/self/mountinfo", table.replace("/root /", &format!("/{running} /")));
        b.pc.put("/proc/sys/kernel/random/boot_id", "b1\n");
        let at = 1_798_250_000; // 2026-12-26 in the evening
        b.pc.put(MARK, Mark { kept: KEPT.into(), boot: boot.into(), back: true, at, ..Mark::default() }.text());
        b.pc.put("/kept/isroot", "");
        b.program("mount", &format!("/bin/ln -s '{top}' '{disk}/{running}' && /bin/mv '{top}/kept' '{disk}/{other}'"));
        b.program("umount", &format!("/bin/mv '{disk}/{other}' '{top}/kept'; /bin/rm '{disk}/{running}'"));
        b.program(
            "btrfs",
            "case \"$1 $2\" in 'subvolume snapshot') /bin/cp -r \"$4\" \"$5\" ;; 'subvolume delete') /bin/mv \"$3\" \"$3.gone\" ;; esac",
        );
        b
    }

    #[test]
    fn the_other_system_is_deleted() {
        let b = bench_with_two("root", "b0");
        let point = |top: &str, id: &str| b.pc.put(&format!("{top}{}/{id}/snapshot/isroot", PLACES[0]), "");
        // made there after the change, and one of before that was deleted here since
        point("/kept", "20261231-120000-hand");
        point("/kept", "20261224-120000-hand");
        b.pc.put("/kept/srv/data/new", "");
        b.pc.put("/kept/home/.keep", "");
        std::fs::remove_file(b.pc.path("/kept/home/.keep")).unwrap();
        let mut h = b.helper();
        for (list, stays) in [("f/srv/data", true), ("f/srv", true), ("f/home/alex", false), ("f/home", false), ("f/srv/other", false)] {
            h.act(&format!("keep {}", crate::testing::words(&[list]))).unwrap();
            b.said();
            assert_eq!(h.act("preview-goback-keep"), if stays { Err(ended::KEPT) } else { Ok(()) }, "{list}");
            assert_eq!(b.said().contains("is on your never-touch list"), stays, "{list}");
        }
        // put on the list between the question and the answer
        h.act(&format!("keep {}", crate::testing::words(&["f/srv/data"]))).unwrap();
        assert_eq!(h.act("goback-keep"), Err(ended::KEPT));
        h.never = None;
        assert_eq!(h.act("preview-goback-keep"), Err(ended::KEPT));
        assert!(b.pc.exists("/kept/srv/data/new"));
        h.act("keep -").unwrap();
        assert_eq!((h.act("preview-goback-keep"), h.act("goback-keep")), (Ok(()), Ok(())), "{}", b.said());
        let here = |id: &str| b.pc.exists(format!("{}/{id}/snapshot", PLACES[0]));
        assert!(here("20261231-120000-hand") && !here("20261224-120000-hand") && here(ID));
        assert!(!b.pc.exists(MARK));
    }

    #[test]
    fn a_folder_is_never_made_through_a_link() {
        let b = bench();
        let new = |path: &str| b.pc.path(format!("/new{path}"));
        ["/new/etc/units/old", "/new/var/tmp/d/keep", "/new/var/full/file", "/like/x"].iter().for_each(|file| drop(b.pc.put(file, "")));
        std::os::unix::fs::symlink("../../../etc/units", new("/var/tmp/d/evil")).unwrap();
        std::os::unix::fs::symlink(new("/etc/units"), new("/var/tmp/d/whole")).unwrap();
        let like = b.pc.path("/like");
        fs::set_permissions(&like, fs::Permissions::from_mode(0o1770)).unwrap();
        for way in
            ["var/tmp/d/evil/cups.service.d", "var/tmp/d/whole/cups.service.d", "var/tmp/d/evil", "var/not/here", "var/tmp/d/keep/x", "var/full"]
        {
            assert!(real_folder(&new(""), Path::new(way), &like).is_ok(), "{way}");
        }
        let units: Vec<_> = fs::read_dir(new("/etc/units")).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(units, ["old"]);
        assert!(new("/var/tmp/d/evil").is_symlink() && new("/var/full/file").exists() && !new("/var/not").exists());
        assert!(real_folder(&new(""), Path::new("../like/y"), &like).is_err());
        assert!(real_folder(&new(""), Path::new("var/tmp/part"), &like).is_ok());
        assert_eq!(new("/var/tmp/part").metadata().unwrap().mode() & 0o7777, 0o1770);
    }

    #[test]
    fn names_of_parts_that_lead_elsewhere() {
        let two = |list: &str| {
            let b = bench_with_two("root", "b0");
            b.pc.put("/kept/srv/data/isroot", "");
            b.pc.put("/kept/srv/empty/file", "");
            b.pc.put("/apart/home/isroot", "");
            let all = "case \"$1 $2\" in 'subvolume snapshot') /bin/cp -r \"$4\" \"$5\" ;; 'subvolume delete') /bin/mv \"$3\" \"$3.gone\" ;; 'subvolume list') /bin/cat LIST ;; esac";
            b.pc.put("/list", list);
            b.program("btrfs", &all.replace("LIST", &b.pc.path("/list").to_string_lossy()));
            std::os::unix::fs::symlink(b.pc.path("/apart"), b.pc.path("/kept/srv/evil")).unwrap();
            b
        };
        let row = |path: &str| format!("ID 300 gen 10 top level 5 path {path}\n");
        let kept = |path: &str| row(&format!("{KEPT}/{path}"));
        for wrong in ["srv/evil/home", "../apart/home", "srv/not-here", "srv/empty"] {
            let b = two(&(row(KEPT) + &kept("srv/data") + &kept(wrong)));
            let mut h = b.helper();
            assert_eq!(h.act("preview-goback-keep"), Ok(()), "{}", b.said());
            assert_eq!(h.act("goback-keep"), Err(ended::FAILED), "{wrong}");
            assert!(b.said().contains("couldn't be deleted completely"));
            assert!(b.pc.exists("/kept/srv/data/isroot") && b.pc.exists("/apart/home/isroot") && b.pc.exists(MARK), "{wrong}");
        }
        let b = two(&(row(KEPT) + &row("other") + &kept("srv/data")));
        let mut h = b.helper();
        assert_eq!((h.act("preview-goback-keep"), h.act("goback-keep")), (Ok(()), Ok(())), "{}", b.said());
    }

    #[test]
    fn a_schedule_that_changes_before_the_restart() {
        let b = bench_with_two(KEPT, "b1");
        let link = "/etc/systemd/system/timers.target.wants/tux-crew-1000.timer";
        for (file, text) in [("/var/lib/tux-crew/1000/plan", "x"), ("/etc/systemd/system/tux-crew-1000.timer", "x"), (link, "x")] {
            b.pc.put(&format!("/kept{file}"), text);
        }
        let mut h = b.helper();
        h.user = Some(1000);
        assert_eq!(h.act("schedule-remove"), Ok(()), "{}", b.said());
        assert!(!b.pc.exists(format!("/kept{link}")) && !b.pc.exists("/kept/var/lib/tux-crew/1000"));
        b.program("mount", "exit 1");
        assert_eq!(h.act("schedule-remove"), Err(ended::PARTLY));
        assert!(b.said().contains("This only holds for this system"));
        for line in ["account lock alex", "group add friends", "restore-point hand"] {
            assert_eq!(h.act(line), Err(ended::HELD), "{line}");
        }
    }

    /// Either of the two can start next, whichever one a schedule or a drive is taken out of.
    #[test]
    fn what_is_turned_off_in_one_is_turned_off_in_both() {
        let link = "/etc/systemd/system/timers.target.wants/tux-crew-1000.timer";
        let line = "UUID=2 /data ext4 defaults 0 2";
        let off = format!("fstab remove {}", crew_base::base64::encode(line.as_bytes()));
        for (running, boot) in [("root", "b0"), (KEPT, "b0"), (KEPT, "b1")] {
            let b = bench_with_two(running, boot);
            for (file, text) in [("/var/lib/tux-crew/1000/plan", "x"), ("/etc/systemd/system/tux-crew-1000.timer", "x"), (link, "x")] {
                b.pc.put(&format!("/kept{file}"), text);
            }
            for top in ["", "/kept"] {
                b.pc.put(&format!("{top}/etc/fstab"), format!("{FSTAB}{line}\n"));
            }
            fs::create_dir_all(b.pc.path("/var/lib")).unwrap();
            let mut h = b.helper();
            h.user = Some(1000);
            assert_eq!(h.act("schedule-remove"), Ok(()), "{running} {boot}: {}", b.said());
            assert!(!b.pc.exists(format!("/kept{link}")) && !b.pc.exists("/kept/var/lib/tux-crew/1000"), "{running} {boot}");
            assert_eq!(h.act(&off), Ok(()), "{running} {boot}: {}", b.said());
            for top in ["", "/kept"] {
                assert_eq!(b.pc.read(format!("{top}/etc/fstab")).unwrap(), FSTAB, "{running} {boot} {top}");
            }
            // and if the disk can't be opened as a whole, it is said
            b.pc.put("/etc/fstab", format!("{FSTAB}{line}\n"));
            b.program("mount", "exit 1");
            assert_eq!(h.act(&off), Err(ended::PARTLY));
            let why = if (running, boot) == (KEPT, "b0") {
                "The other system has a list of its own"
            } else {
                "The other system still has its list from before"
            };
            assert!(b.said().contains(why), "{running} {boot}");
        }
        // somebody else has deleted the other one: nothing to do there
        let b = bench_with_two("root", "b0");
        fs::remove_dir_all(b.pc.path("/kept")).unwrap();
        fs::create_dir_all(b.pc.path("/var/lib")).unwrap();
        let (top, disk) = (b.pc.path("/").display().to_string(), b.pc.path(DISK).display().to_string());
        b.program("mount", &format!("/bin/ln -s '{top}' '{disk}/root'"));
        b.program("umount", &format!("/bin/rm '{disk}/root'"));
        b.pc.put("/etc/fstab", format!("{FSTAB}{line}\n"));
        assert_eq!(b.helper().act(&off), Ok(()), "{}", b.said());
    }

    /// The kept system runs for one time, and its lists are from another day.
    #[test]
    fn what_the_usual_system_has_for_itself_stays() {
        let line = "UUID=2 /data ext4 defaults 0 2";
        let off = format!("fstab remove {}", crew_base::base64::encode(line.as_bytes()));
        let b = bench_with_two(KEPT, "b0");
        let newer = format!("{FSTAB}{line}\nUUID=3 /new ext4 defaults 0 2\n");
        b.pc.put("/etc/fstab", format!("{FSTAB}{line}\n"));
        b.pc.put("/kept/etc/fstab", &newer);
        b.pc.put("/kept/etc/crypttab", "new UUID=4 none\n");
        let timer = |uid: u32| format!("/etc/systemd/system/timers.target.wants/tux-crew-{uid}.timer");
        for (file, text) in [(timer(1000), "x"), (timer(1001), "x"), ("/var/lib/tux-crew/1000/plan".into(), "x")] {
            b.pc.put(&file, text);
        }
        b.pc.put(&format!("/kept{}", timer(1000)), "x");
        let mut h = b.helper();
        h.user = Some(1000);
        assert_eq!(h.act(&off), Err(ended::PARTLY));
        assert!(b.said().contains("The other system has a list of its own"));
        assert_eq!(b.pc.read("/etc/fstab").unwrap(), FSTAB);
        assert_eq!(b.pc.read("/kept/etc/fstab").unwrap(), newer);
        // the same list: only that one changes, and it keeps its rights
        for top in ["", "/kept"] {
            b.pc.put(&format!("{top}/etc/fstab"), format!("{FSTAB}{line}\n"));
        }
        fs::set_permissions(b.pc.path("/kept/etc/fstab"), fs::Permissions::from_mode(0o640)).unwrap();
        assert_eq!(h.act(&off), Ok(()), "{}", b.said());
        assert_eq!((b.pc.read("/kept/etc/fstab").unwrap().as_str(), b.pc.word("/kept/etc/crypttab").as_str()), (FSTAB, "new UUID=4 none"));
        assert_eq!(b.pc.path("/kept/etc/fstab").metadata().unwrap().mode() & 0o777, 0o640);
        assert_eq!(b.pc.list("/kept/etc").iter().filter(|file| file.is_file()).count(), 2);
        // and only the schedule of whoever has asked
        assert_eq!(h.act("schedule-remove"), Ok(()), "{}", b.said());
        assert!(!b.pc.exists(format!("/kept{}", timer(1000))) && !b.pc.exists(format!("/kept{}", timer(1001))));
    }

    /// A step of a scheduled run holds the lock until it has finished.
    #[test]
    fn the_schedule_waits_a_moment_for_a_step_that_ends() {
        let b = bench_with_two("root", "b0");
        let link = "/etc/systemd/system/timers.target.wants/tux-crew-1000.timer";
        b.pc.put(&format!("/kept{link}"), "x");
        fs::create_dir_all(b.pc.path("/var/lib")).unwrap();
        let mut h = b.helper();
        h.user = Some(1000);
        let held = b.helper().lock().unwrap();
        let end = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(400));
            drop(held);
        });
        assert_eq!(h.act("schedule-remove"), Ok(()), "{}", b.said());
        end.join().unwrap();
        assert!(!b.pc.exists(format!("/kept{link}")));
    }

    /// Both systems have all restore points before their places change once more.
    #[test]
    fn to_the_other_system_and_called_off() {
        let b = bench_with_two("root", "b0");
        let (top, disk) = (b.pc.path("/").display().to_string(), b.pc.path(DISK).display().to_string());
        // which name the other one has changes with it
        b.program(
            "mount",
            &format!(
                "n=$(/bin/cat '{top}/name'); /bin/ln -s '{top}' \"{disk}/$n\"; [ $n = root ] && o={KEPT} || o=root; /bin/mv '{top}/kept' \"{disk}/$o\""
            ),
        );
        b.program("umount", &format!("for n in root {KEPT}; do if [ -L \"{disk}/$n\" ]; then /bin/rm \"{disk}/$n\"; echo $n > '{top}/name'; else /bin/mv \"{disk}/$n\" '{top}/kept'; fi; done"));
        b.pc.put("/name", "root\n");
        b.pc.put("/kept/usr/lib/modules/7.2.11/modules.dep", "");
        b.pc.put("/kept/usr/lib/systemd/systemd", "");
        b.pc.put("/kept/etc/fstab", FSTAB);
        let entry = b.pc.read(MARK).unwrap();
        let mark = Mark { entry: "a-7.2.11".into(), ..Mark::of(&entry).unwrap() };
        b.pc.put(MARK, mark.text());
        let point = |top: &str, id: &str| format!("{top}{}/{id}/snapshot/isroot", PLACES[0]);
        b.pc.put(&point("", "20261227-120000-hand"), "");
        b.pc.put(&point("/kept", "20261228-120000-hand"), "");
        assert_eq!(b.helper().act("goback-return"), Ok(()), "{}", b.said());
        for top in ["", "/kept"] {
            for id in ["20261227-120000-hand", "20261228-120000-hand"] {
                assert!(b.pc.exists(point(top, id)), "{top} {id}");
            }
            let new = Mark::of(&b.pc.read(format!("{top}{MARK}")).unwrap()).unwrap();
            assert!(new.at > mark.at && new.was == mark.at && !new.back, "{new:?}");
        }
        // called off: it is again that of the day before
        let table = b.pc.read("/proc/self/mountinfo").unwrap();
        b.pc.put("/proc/self/mountinfo", table.replace("/root /", &format!("/{KEPT} /")));
        assert_eq!(b.helper().act("goback-return"), Ok(()), "{}", b.said());
        let last = Mark::of(&b.pc.read(MARK).unwrap()).unwrap();
        assert_eq!((last.at, last.back), (mark.at, true));
    }

    #[test]
    fn the_power_goes_on_the_way_to_the_other_system() {
        let b = bench_with_two("root", "b0");
        // this one has a newer kernel, too, and its entry was put aside for the one that was to come
        let entry = b.pc.read("/boot/loader/entries/a-7.2.11.conf").unwrap();
        b.pc.put("/boot/loader/entries/a-7.3.11.conf.before", entry.replace("7.2.11", "7.3.11"));
        for file in
            ["/boot/vmlinuz-7.3.11", "/boot/initramfs-7.3.11.img", "/usr/lib/modules/7.3.11/modules.dep", "/kept/usr/lib/modules/7.2.11/modules.dep"]
        {
            b.pc.put(file, "");
        }
        b.pc.put("/boot/loader/entries/A-tux-crew-before.conf", entry.replace("7.2.11", "7.3.11"));
        assert_ne!(b.helper().act("ping"), Err(ended::BUSY));
        assert!(b.pc.exists("/boot/loader/entries/a-7.3.11.conf.before")); // only before a step that changes something
        let _ = b.helper().act("preview-kernels");
        let _ = b.helper().act("unneeded");
        assert!(b.pc.exists("/boot/loader/entries/a-7.3.11.conf") && !b.pc.exists("/boot/loader/entries/a-7.3.11.conf.before"));
        let way = b.pc.read("/boot/loader/entries/A-tux-crew-before.conf").unwrap();
        assert!(way.contains("linux /vmlinuz-7.2.11") && way.contains(&format!("subvol={KEPT}")) && way.contains("since 2026-12-26"), "{way}");
        // and then nothing is mounted any more
        b.program("mount", "echo x > $0.ran; exit 1");
        let _ = b.helper().act("unneeded");
        assert!(!b.pc.exists("/usr/bin/mount.ran"));
    }

    fn then(b: &Bench, file: &str, text: &str) {
        b.pc.put(&format!("{}/{ID}/snapshot{file}", PLACES[0]), text);
    }

    /// How the question ends, and why.
    fn asked(b: &Bench) -> (i32, String) {
        let mut h = b.helper();
        h.user = Some(1000);
        b.said();
        (h.act(&format!("preview-goback {ID}")).err().unwrap_or(0), b.said())
    }

    #[test]
    fn what_stands_in_the_way() {
        let b = bench();
        // the last thing that is looked at is the disk, which this bench doesn't have
        assert!(asked(&b).1.contains("couldn't be opened as a whole"), "{:?}", asked(&b));
        let change = |change: &dyn Fn(&Bench)| {
            let b = bench();
            change(&b);
            let (code, said) = asked(&b);
            assert_ne!(code, 0);
            said
        };
        for (what, said) in [
            (&(|b: &Bench| drop(b.pc.put("/proc/cmdline", "root=UUID=1"))) as &dyn Fn(&Bench), "by the name of its btrfs part"),
            (&|b| drop(b.pc.put(MARK, "kept=root.before-20261226-013000\n")), "Decide about that one first"),
            (&|b| then(b, "/etc/fstab", "UUID=1 / btrfs subvol=other 0 0\n"), "set up in another way"),
            (&|b| then(b, "/etc/passwd", ""), "can't be read"),
            (&|b| then(b, "/etc/passwd", "root:x:0:0:root:/root:/bin/sh\n"), "Your account alex wasn't there yet"),
            (&|b| then(b, "/etc/passwd", &PASSWD.replace(":1000:", ":1001:")), "Your account alex wasn't there yet"),
            (&|b| fs::remove_file(b.pc.path(format!("{}/{ID}/snapshot/usr/lib/systemd/systemd", PLACES[0]))).unwrap(), "a whole system"),
            (&|b| fs::remove_dir_all(b.pc.path(format!("{}/{ID}/snapshot/usr/lib/modules", PLACES[0]))).unwrap(), "too old to go back to"),
        ] {
            let found = change(what);
            assert!(found.contains(said), "{said}: {found}");
        }
        let b = bench();
        let mut h = b.helper();
        assert_eq!(h.act("preview-goback 20200101-000000-hand"), Err(ended::FAILED));
        assert_eq!((h.act(&format!("goback {ID}")), h.act("goback-keep")), (Err(CHANGED), Err(CHANGED)));
        assert_eq!((h.act("goback-return"), h.act("preview-goback-keep")), (Err(ended::FAILED), Err(ended::FAILED)));
    }

    #[test]
    fn what_the_user_has_to_know() {
        let b = bench();
        let top = b.pc.path(format!("{}/{ID}/snapshot", PLACES[0]));
        let mut h = b.helper();
        h.user = Some(1000);
        assert_eq!(accounts(&h, &top), Ok(vec![]));
        assert!(!disk_lists_differ(&h, &top));
        then(&b, "/etc/shadow", "root:!:1\nalex:two:1\n");
        b.pc.put("/etc/passwd", format!("{PASSWD}later:x:1001:1001::/home/later:/bin/sh\ndaemon:x:2:2::/:/bin/false\n"));
        assert_eq!(accounts(&h, &top), Ok(vec!["password".into(), "account later".into()]));
        // who was sent away since is back: deleted, locked, or no administrator any more
        let more = "kim:x:1001:1001::/home/kim:/bin/sh\nlou:x:1002:1002::/home/lou:/bin/sh\nmax:x:1003:1003::/home/max:/bin/sh\nsam:x:1004:1004::/home/sam:/bin/sh\n";
        then(&b, "/etc/passwd", &format!("{PASSWD}{more}"));
        then(&b, "/etc/shadow", "root:!:1\nalex:one:1\nkim:k:1:::::\nlou:l:1:::::\nmax:m:1:::::\nsam:s:1:::::\n");
        then(&b, "/etc/group", "wheel:x:10:alex,max\n");
        b.pc.put("/etc/passwd", format!("{PASSWD}{}", more.split_once('\n').unwrap().1));
        b.pc.put("/etc/shadow", "root:!:1\nalex:one:1\nlou:!l:1::::1:\nmax:m:1:::::\nsam:s:1:::::\n");
        b.pc.put("/etc/group", "wheel:x:10:alex\n");
        assert_eq!(accounts(&h, &top), Ok(vec!["again kim".into(), "again lou".into(), "again max".into()]));
        // the administrator itself: the password, and keys that were taken away since
        b.pc.put("/etc/shadow", "root:$6$new:1\nalex:one:1\nlou:l:1:::::\nmax:m:1:::::\nsam:s:1:::::\n");
        assert_eq!(accounts(&h, &top), Ok(vec!["again kim".into(), "again max".into(), "again root".into()]));
        b.pc.put("/etc/shadow", "root:!:1\nalex:one:1\nlou:l:1:::::\nmax:m:1:::::\nsam:s:1:::::\n");
        assert_eq!(accounts(&h, &top), Ok(vec!["again kim".into(), "again max".into()]));
        then(&b, "/root/.ssh/authorized_keys", "ssh-ed25519 AAAA old\n");
        assert_eq!(accounts(&h, &top), Ok(vec!["again kim".into(), "again max".into(), "again root".into()]));
        b.pc.put("/root/.ssh/authorized_keys", "ssh-ed25519 BBBB new\nssh-ed25519 AAAA old\n");
        assert_eq!(accounts(&h, &top), Ok(vec!["again kim".into(), "again max".into()]));
        // rights by a rule of their own, or by one for a group that has none today
        then(&b, "/etc/sudoers.d/sam", "sam ALL=(ALL) NOPASSWD: ALL\n");
        assert_eq!(accounts(&h, &top), Ok(vec!["again kim".into(), "again max".into(), "again sam".into()]));
        b.pc.put("/etc/sudoers.d/90-sam", "# x\nsam  ALL = (ALL:ALL) ALL\n");
        assert_eq!(accounts(&h, &top), Ok(vec!["again kim".into(), "again max".into()]));
        let groups = "wheel:x:10:alex\nstaff:x:50:lou,alex\n";
        b.pc.put("/etc/group", groups);
        then(&b, "/etc/group", &groups.replace("alex\ns", "alex,max\ns"));
        assert_eq!(accounts(&h, &top), Ok(vec!["again kim".into(), "again max".into()]));
        then(&b, "/etc/doas.conf", "permit persist :staff\npermit nopass lou cmd ls\n");
        assert_eq!(accounts(&h, &top), Ok(vec!["again kim".into(), "again lou".into(), "again max".into()]));
        // the user was no administrator at that time
        then(&b, "/etc/group", "wheel:x:10:max\n");
        assert_eq!(accounts(&h, &top).unwrap()[0], "no-admin");
        // one letter in an old encoding doesn't hide the rest
        b.pc.put("/etc/passwd", [format!("{PASSWD}late:x:1009:1009:J").as_bytes(), b"\xfcrgen", b":/home/late:/bin/sh\n"].concat());
        assert!(accounts(&h, &top).unwrap().contains(&"account late".into()));
        b.pc.put("/etc/fstab", format!("# a remark\n{FSTAB}"));
        assert!(!disk_lists_differ(&h, &top));
        b.pc.put("/etc/fstab", format!("{FSTAB}UUID=2 /games ext4 defaults 0 0\n"));
        assert!(disk_lists_differ(&h, &top));
    }

    /// Back in the other system, a drive that is gone since would keep it from starting.
    #[test]
    fn the_other_system_gets_todays_list_of_disks() {
        let b = bench();
        b.pc.put("/kept/etc/fstab", format!("{FSTAB}UUID=2 /data ext4 defaults 1 2\n"));
        b.pc.put("/kept/etc/crypttab", "old UUID=3 none\n");
        let h = b.helper();
        todays_disks(&h, &b.pc.path("/kept")).unwrap();
        assert_eq!((b.pc.read("/kept/etc/fstab").unwrap().as_str(), b.pc.read("/kept/etc/crypttab").unwrap().as_str()), (FSTAB, ""));
        b.pc.put("/etc/crypttab", "new UUID=4 none\n");
        fs::remove_file(b.pc.path("/kept/etc/crypttab")).unwrap();
        todays_disks(&h, &b.pc.path("/kept")).unwrap();
        assert_eq!(b.pc.read("/kept/etc/crypttab").unwrap(), "new UUID=4 none\n");
    }

    #[test]
    fn nothing_is_installed_into_a_system_that_goes_away() {
        let b = bench();
        ["dnf", "rpm", "apt-get", "pacman", "dracut", "update-initramfs"].iter().for_each(|name| b.program(name, "echo ran >> $0.ran"));
        let table = b.pc.read("/proc/self/mountinfo").unwrap();
        b.pc.put("/proc/sys/kernel/random/boot_id", "b1\n");
        let mark = Mark { kept: KEPT.into(), boot: "b1".into(), back: true, ..Mark::default() };
        let all = [
            "upgrade",
            crew_base::updates::ARCHIVE,
            "preview-kernels",
            "kernels",
            "unneeded",
            "preview-uninstall x",
            "uninstall x",
            "firmware",
            "boot-image",
            "nvidia",
        ];
        for (name, boot, held, words) in [
            (KEPT, "b1", &all[..], "Restart the PC first, or call"),
            (KEPT, "b0", &all[..], "make this one the usual system first"),
            ("root", "b0", &["preview-kernels", "kernels"], "Decide about that one first"),
        ] {
            b.pc.put("/proc/self/mountinfo", table.replace("/root /", &format!("/{name} /")));
            b.pc.put(MARK, Mark { boot: boot.into(), ..mark.clone() }.text());
            for line in held {
                let mut h = b.helper();
                b.said();
                assert_eq!(h.act(line), Err(ended::HELD), "{line} in {name}");
                assert!(b.said().contains(words), "{line} in {name}");
            }
            let mut h = b.helper();
            h.unwatched = true;
            assert_eq!(crate::schedule::scheduled_step(&mut h, "kernels"), Err(ended::HELD));
            let said = b.said();
            assert!(said.starts_with("Needs you: ") && said.contains(words), "{said}");
            assert_eq!(h.act("ping"), Ok(()));
        }
        // it is the usual one since a moment ago, and was started under its other name
        b.pc.put("/proc/cmdline", format!("root=UUID=1 ro rootflags=subvol={KEPT}\n"));
        let mut h = b.helper();
        assert_eq!(h.act("upgrade"), Err(ended::HELD));
        assert!(b.said().contains("has just become the usual one. Restart the PC first"));
        // that also holds when the other one is deleted right away
        fs::remove_file(b.pc.path(MARK)).unwrap();
        assert_eq!(b.helper().act("upgrade"), Err(ended::HELD));
        assert!(b.said().contains("Restart the PC first"));
        assert!(!b.pc.path("/usr/bin/dnf.ran").exists());
    }
}
