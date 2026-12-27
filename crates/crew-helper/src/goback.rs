// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Setting the whole system back to a restore point, and what comes after it. How it works is told in `crew_base::goback`. Nothing that runs is
//! changed: until the next start, everything can be called off.

use std::collections::BTreeSet;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, chown};
use std::path::{Path, PathBuf};

use crew_base::goback::{self, Layout, MARK, Mark, Not, State, kept_name, this_boot, usual_name};
use crew_base::pc::Pc;
use crew_base::{ended, files, text};

use crate::helper::{CHANGED, Helper, List, Step, WRONG};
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
        State::After(_) | State::Plain => return Ok(()),
    };
    h.end(ended::HELD, format!("{}Nothing was changed. {why}", if h.unwatched { "Needs you: " } else { "" }))
}

/// Before every step that changes something: the power may have gone while a rollback was being prepared.
pub fn tidy(h: &Helper) {
    if goback::state(&h.pc) == State::Plain
        && let Ok(layout) = goback::layout(&h.pc)
        && let Ok(menu) = Menu::open(h, &layout.part)
    {
        menu.tidy(&h.pc.path("/"), &layout.part);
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
        let top = h.pc.path(DISK);
        if files::mount_points(&h.pc).iter().any(|p| p.as_os_str() == DISK) {
            h.ask(&["umount", &top.to_string_lossy()]); // from a run that was cut off
        }
        let _ = fs::remove_dir(&top);
        let made = DirBuilder::new().mode(0o700).create(&top).is_ok();
        let disk = Disk { h, top };
        let words = ["mount", "-t", "btrfs", "-o", "subvolid=5,nosuid,nodev,noexec"];
        let mounted = made && h.ask(&[&words[..], &[&device.to_string_lossy(), &disk.top.to_string_lossy()]].concat()).worked();
        let same = |a: &Path, b: &Path| a.metadata().ok().zip(b.metadata().ok()).is_some_and(|(a, b)| (a.dev(), a.ino()) == (b.dev(), b.ino()));
        if mounted && same(&disk.at(name), &h.pc.path("/")) {
            Ok(disk)
        } else {
            h.end(ended::FAILED, "The disk with the system couldn't be opened as a whole. Nothing was changed.")
        }
    }

    fn at(&self, name: &str) -> PathBuf {
        self.top.join(name)
    }

    /// The btrfs parts inside this one, the innermost first. None: btrfs doesn't say it.
    fn inside(&self, name: &str) -> Option<Vec<PathBuf>> {
        let said = self.h.ask(&["btrfs", "subvolume", "list", &self.top.to_string_lossy()]);
        let lines = said.lines();
        let paths = lines.iter().filter_map(|line| line.split_once(" path ")).map(|(_, path)| PathBuf::from(path));
        let mut all: Vec<PathBuf> = paths.filter_map(|p| p.strip_prefix(name).ok().map(Path::to_path_buf)).filter(|p| p.parent().is_some()).collect();
        all.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
        said.worked().then_some(all)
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
    let read = |top: &Path, file: &str| fs::read_to_string(top.join(file)).unwrap_or_default();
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
    }
    facts.extend(missing.iter().map(|name| format!("account {name}")));
    facts.extend(revived(h, then, me.as_ref().map(|me| me[0])).into_iter().map(|name| format!("again {name}")));
    Ok(facts)
}

/// Whoever could do something at that time that isn't possible any more: accounts that were deleted or locked since, got another password, or are no
/// administrators any more. me: the user, whose own password is a fact for itself.
fn revived(h: &Helper, then: &Path, me: Option<&str>) -> Vec<String> {
    let read = |top: &Path, file: &str| fs::read_to_string(top.join(file)).unwrap_or_default();
    let now = h.pc.path("/");
    let (shadow_then, shadow_now) = (read(then, "etc/shadow"), read(&now, "etc/shadow"));
    let (groups_then, groups_now) = (read(then, "etc/group"), read(&now, "etc/group"));
    let sign_in = |table: &str, name: &str| row(table, name).map(|r| [1, 7].map(|n| r.get(n).copied().unwrap_or_default().to_string()));
    let admins = h.admin_groups();
    let leads = |table: &str, name: &str| {
        let member = |group: &&String| row(table, group).is_some_and(|r| r.get(3).is_some_and(|all| all.split(',').any(|one| one == name)));
        admins.iter().filter(member).count()
    };
    let changed = |name: &&str| {
        let other = Some(*name) != me && sign_in(&shadow_then, name) != sign_in(&shadow_now, name);
        other || leads(&groups_then, name) > leads(&groups_now, name)
    };
    let passwd = read(then, "etc/passwd");
    people(&passwd).into_iter().filter(changed).map(String::from).collect()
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
fn real_folder(new: &Path, like: &Path) -> io::Result<()> {
    if new.is_symlink() || !new.parent().is_some_and(Path::is_dir) {
        return Ok(());
    }
    let _ = fs::remove_dir(new);
    if new.exists() {
        return Ok(()); // it was an ordinary folder at that time, with something in it
    }
    let about = like.symlink_metadata()?;
    fs::create_dir(new)?;
    chown(new, Some(about.uid()), Some(about.gid()))?;
    fs::set_permissions(new, fs::Permissions::from_mode(about.mode() & 0o7777))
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

/// Makes a system out of the copy: with today's disks and schedules, all restore points, and no update that waits for a start.
fn furnish(h: &Helper, new: &Path, others: &[PathBuf]) -> io::Result<()> {
    carry_points(h, new)?;
    schedule::carry(h, new)?;
    for path in others {
        real_folder(&new.join(path), &h.pc.path("/").join(path))?;
    }
    for link in PENDING {
        let link = new.join(&link[1..]);
        if link.is_symlink() {
            fs::remove_file(link)?;
        }
    }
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
            Ok(_) => fs::write(&to, now)?, // into the same file, which keeps its rights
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
fn title(pc: &Pc) -> String {
    format!("System kept by Tux Crew since {}", text::date(pc.now(), "%Y-%m-%d %H:%M"))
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
    let title = title(&h.pc);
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
    let new = Mark { at: h.pc.now() as i64, boot: this_boot(&h.pc), fresh: false, back: !mark.back, entry: last.clone(), ..mark.clone() };
    // what was scheduled there can have been turned off here since
    if !aside && schedule::carry(h, comes).is_err() || put_mark(comes, &new).is_err() {
        return h.end(ended::FAILED, "The other system can't be written to. Nothing was changed.");
    }
    let title = title(&h.pc);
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

/// preview-goback-keep: which kernels go with the other system.
pub fn preview_goback_keep(h: &mut Helper, _: &[&str]) -> Step {
    h.alone()?;
    let Two { mark, part, aside, .. } = two(h)?;
    if aside {
        return h.end(ended::FAILED, "This is the system from before itself, so it can't be deleted from here.");
    }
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
        b.pc.put("/etc/fstab", format!("# a remark\n{FSTAB}"));
        assert!(!disk_lists_differ(&h, &top));
        b.pc.put("/etc/fstab", format!("{FSTAB}UUID=2 /games ext4 defaults 0 0\n"));
        assert!(disk_lists_differ(&h, &top));
    }

    #[test]
    fn nothing_is_installed_into_a_system_that_goes_away() {
        const KEPT: &str = "root.before-20261226-013000";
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
        assert!(!b.pc.path("/usr/bin/dnf.ran").exists());
    }
}
