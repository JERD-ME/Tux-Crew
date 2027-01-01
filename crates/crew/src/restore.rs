// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Restore points: snapshots of the system on btrfs, made before updates and repairs, so that single files can be copied back out.
//! The admin helper makes, deletes and reads them. This part only knows their names, which say when and why each one was made.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, ErrorKind, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::disks::SKIP_FS;
use crate::files::{mount_table, read_only};
use crate::hwinfo::{SwapPlace, swap_places};
use crate::pc::Pc;
use crate::settings::Settings;
use crate::step::{Fix, verb};
use crate::system::{Pm, System};
use crate::text::{self, date};
use crate::{backups, base64, tr};

/// Where they are. New ones go into the first one, and those in the second one count too. The admin helper has the same places, names and numbers.
pub const PLACES: [&str; 2] = ["/.tux-crew/.snapshots", "/.linux-janitor/.snapshots"];
/// Of each kind.
pub const MOST: usize = 5;
pub const ID: &str = "restore-point";
/// What one is made before.
pub const CHANGING: [&str; 9] =
    ["kernels", "unneeded", "upgrade", "earlier", "install", "uninstall", "nvidia", "boot-image", crew_base::signing::SIGN];
/// The switch in the settings.
pub const SETTING: &str = "restore-points";

/// Where distros and programs like to put a btrfs part of its own. It can also be there without being mounted.
const LEFT_OUT: [&str; 26] = [
    "/boot",
    "/boot/efi",
    "/boot/grub2/arm64-efi",
    "/boot/grub2/i386-pc",
    "/boot/grub2/x86_64-efi",
    "/efi",
    "/etc",
    "/home",
    "/opt",
    "/root",
    "/srv",
    "/usr",
    "/usr/local",
    "/var",
    "/var/cache",
    "/var/lib",
    "/var/lib/docker",
    "/var/lib/containers",
    "/var/lib/flatpak",
    "/var/lib/libvirt",
    "/var/lib/machines",
    "/var/lib/portables",
    "/var/log",
    "/var/spool",
    "/var/tmp",
    "/var/www",
];
/// Nobody expects these in a restore point.
const ELSEWHERE: [&str; 12] =
    ["/proc", "/sys", "/dev", "/run", "/tmp", "/mnt", "/media", "/.tux-crew", "/.linux-janitor", "/.snapshots", "/snap", "/var/lib/snapd/snap"];

pub fn title() -> String {
    tr!("Make a restore point")
}

/// A file can carry any date, also one that no calendar has.
pub fn moment(seconds: f64) -> String {
    let words = if seconds.is_finite() { date(seconds, "%Y-%m-%d %H:%M") } else { String::new() };
    if words.is_empty() { tr!("unknown") } else { words }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Point {
    /// Its name, which the admin helper knows it by: 20261224-153000-auto.
    pub id: String,
    pub made: f64,
    pub by_hand: bool,
}

impl Point {
    /// None: that isn't the name of one, or it was made on a day that no calendar has.
    pub fn of(name: &str) -> Option<Point> {
        let [day, time, kind @ ("auto" | "hand")] = name.split('-').collect::<Vec<_>>()[..] else { return None };
        let is_number = |text: &str, letters| text.len() == letters && text.bytes().all(|b| b.is_ascii_digit());
        if !is_number(day, 8) || !is_number(time, 6) {
            return None;
        }
        let part = |text: &str, from: usize, to: usize| text.get(from..to)?.parse::<i32>().ok();
        let (year, month, day) = (part(day, 0, 4)?, part(day, 4, 6)?, part(day, 6, 8)?);
        let (hour, minute, second) = (part(time, 0, 2)?, part(time, 2, 4)?, part(time, 4, 6)?);
        let real_day = text::parts_of(text::moment(year, month, day, 12, 0, 0))[..3] == [year, month, day];
        let real = real_day && hour < 24 && minute < 60 && second <= 60;
        real.then(|| Point { id: name.into(), made: text::moment(year, month, day, hour, minute, second), by_hand: kind == "hand" })
    }

    pub fn when(&self) -> String {
        moment(self.made)
    }

    pub fn age(&self, pc: &Pc) -> String {
        match ((pc.now() - self.made) / 86400.0).floor() as i64 {
            ..1 => tr!("today"),
            1 => tr!("1 day old"),
            days => tr!("{days} days old", days),
        }
    }
}

/// Newest first.
pub fn points(pc: &Pc) -> Vec<Point> {
    let mut found: Vec<Point> = vec![];
    for place in PLACES {
        let folder = pc.path(place);
        if folder.is_symlink() || folder.parent().is_none_or(Path::is_symlink) {
            continue; // the helper wouldn't touch what is there
        }
        let folders = pc.list(place).into_iter().filter(|p| p.symlink_metadata().is_ok_and(|m| m.is_dir()));
        let new: Vec<Point> = folders.filter_map(|p| Point::of(p.file_name()?.to_str()?)).filter(|p| !found.iter().any(|q| q.id == p.id)).collect();
        found.extend(new);
    }
    found.sort_by_key(|p| Reverse(p.id.clone()));
    found
}

/// The top folder of a btrfs part always has this number.
fn is_part(pc: &Pc, place: &Path) -> bool {
    let folder = pc.path(place);
    if pc.made_up() && folder.join("isroot").exists() {
        return true;
    }
    folder.metadata().is_ok_and(|m| m.is_dir() && m.ino() == 256)
}

/// Can this system have them? Not one that is replaced as a whole, because it keeps its older versions itself.
pub fn works(pc: &Pc, system: &System) -> bool {
    let top = pc.path("/");
    let can = system.root_fs == "btrfs" && system.pm != Pm::None && pc.have("btrfs");
    can && is_part(pc, Path::new("/")) && !pc.exists("/run/ostree-booted") && !read_only(&top)
}

pub fn turned_on(settings: &Settings) -> bool {
    settings.on(SETTING, true)
}

pub fn turn(settings: &Settings, on: bool) {
    settings.turn(SETTING, on);
}

/// Is one made before these steps?
pub fn wanted<S: AsRef<str>>(pc: &Pc, system: &System, settings: &Settings, steps: impl IntoIterator<Item = S>) -> bool {
    let changes = steps.into_iter().any(|step| CHANGING.contains(&verb(step.as_ref())));
    changes && turned_on(settings) && works(pc, system) && backups::snapshot_tool(pc).is_none()
}

/// Is the home folder in the same btrfs part as the system? Each part has a device number of its own.
pub fn own_files_inside(pc: &Pc) -> bool {
    let device = |path: &Path| path.metadata().map(|m| m.dev()).ok();
    device(&pc.home).is_some_and(|home| device(&pc.path("/")) == Some(home))
}

pub fn about_backup(pc: &Pc) -> String {
    let more = if own_files_inside(pc) {
        tr!(". Your own files are in it too, because your home folder isn't kept apart from the system here.")
    } else {
        tr!(", and your own files in /home aren't part of it.")
    };
    tr!("It is no backup. It lives on the same disk and is lost together with it") + &more
}

/// For places that say what a deletion does. None: there is no restore point.
pub fn holds(pc: &Pc) -> Option<String> {
    if points(pc).is_empty() {
        return None;
    }
    let what = if own_files_inside(pc) { tr!("system files and your own files") } else { tr!("system files") };
    Some(tr!(
        "Restore points made earlier still contain {what} that you delete now. They are gone for good once those restore points are deleted too.",
        what
    ))
}

/// A swap file in use inside the system's btrfs part. With one, btrfs makes no snapshot of it.
pub fn swap_file(pc: &Pc) -> Option<PathBuf> {
    let here = pc.path("/").metadata().ok()?.dev();
    let inside = |place: &SwapPlace| place.file && pc.path(&place.path).metadata().is_ok_and(|m| m.dev() == here);
    swap_places(pc).into_iter().find(inside).map(|place| place.path)
}

pub fn fix(pc: &Pc) -> Fix {
    let files = if own_files_inside(pc) { tr!("On this PC your own files are in it too") } else { tr!("Your files in /home aren't part of it") };
    Fix::admin(ID, title(), tr!("Before anything is changed. ") + &files)
}

/// System folders that are a file system or a btrfs part of their own, which a snapshot doesn't contain.
pub fn left_out(pc: &Pc) -> Vec<PathBuf> {
    let mounts = mount_table(pc);
    let counts = |kind: &str| !kind.is_empty() && !SKIP_FS.contains(&kind) && !["autofs", "nsfs", "binfmt_misc"].contains(&kind);
    let of_the_system = |place: &Path| {
        let home = Path::new("/home");
        place != Path::new("/") && (place == home || !place.starts_with(home)) && !ELSEWHERE.iter().any(|other| place.starts_with(other))
    };
    let mounted = mounts.iter().filter(|m| counts(&m.kind) && of_the_system(&m.place)).map(|m| m.place.clone());
    // one that isn't mounted separately, but inside the system's
    let inside = LEFT_OUT.iter().map(PathBuf::from).filter(|place| is_part(pc, place) && !mounts.iter().any(|m| m.place == *place));
    let mut found: Vec<PathBuf> = mounted.chain(inside).collect();
    found.sort_unstable();
    found.dedup();
    found
}

// ---------- files in a restore point ---------------------------------------------

/// Compared with the system as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Now {
    Same,
    Changed,
    Gone,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: OsString,
    pub folder: bool,
    /// Neither a folder nor a link, a device or the like: only these can be copied.
    pub file: bool,
    pub size: u64,
    pub changed: f64,
    pub mode: u32,
    pub now: Now,
}

/// What the helper said makes no sense.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Nonsense;

/// A path as the helper's restore-list and restore-file want it.
pub fn coded(path: impl AsRef<OsStr>) -> String {
    base64::encode(path.as_ref().as_bytes())
}

/// The name of each entry, and what stands before it: type, size, time and rights.
fn rows(all: &[u8]) -> impl Iterator<Item = Result<(&OsStr, [&str; 4]), Nonsense>> {
    all.split(|b| *b == 0).filter(|raw| !raw.is_empty()).map(|raw| {
        let [kind, size, changed, mode, name] = raw.splitn(5, |b| *b == b' ').collect::<Vec<_>>()[..] else { return Err(Nonsense) };
        let word = |part| std::str::from_utf8(part).map_err(|_| Nonsense);
        Ok((OsStr::from_bytes(name), [word(kind)?, word(size)?, word(changed)?, word(mode)?]))
    })
}

/// From the helper's restore-list: what was in the folder then, compared with what is there now.
pub fn listed(lines: &[String]) -> Result<Vec<Entry>, Nonsense> {
    let (mut then, mut now) = (String::new(), String::new());
    let mut part = None;
    for line in lines {
        match (line.as_str(), &mut part) {
            ("then", _) => part = Some(&mut then),
            ("now", _) => part = Some(&mut now),
            (letters, Some(part)) => part.push_str(letters),
            _ => {}
        }
    }
    let (then, now) = (base64::decode(&then).ok_or(Nonsense)?, base64::decode(&now).ok_or(Nonsense)?);
    let now: HashMap<_, _> = rows(&now).collect::<Result<_, _>>()?;
    let entry = |(name, words): (&OsStr, [&str; 4])| {
        let [kind, size, changed, mode] = words;
        Ok(Entry {
            name: name.into(),
            folder: kind == "d",
            file: kind == "f",
            size: size.parse().map_err(|_| Nonsense)?,
            changed: changed.parse().map_err(|_| Nonsense)?,
            mode: u32::from_str_radix(mode, 8).map_err(|_| Nonsense)?,
            now: match now.get(name) {
                None => Now::Gone,
                // the size and the time of a folder say nothing about what is in it
                Some(other) if *other == words || kind == "d" && other[0] == "d" => Now::Same,
                Some(_) => Now::Changed,
            },
        })
    };
    let mut entries = rows(&then).map(|row| entry(row?)).collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_cached_key(|e| (!e.folder, e.name.to_string_lossy().to_lowercase()));
    Ok(entries)
}

/// Could everybody on the PC read the original? above: the modes of the folders that it is in.
pub fn seen_by_all(mode: u32, above: &[u32]) -> bool {
    mode & 0o004 != 0 && above.iter().all(|folder| folder & 0o001 != 0)
}

/// Writes the copy with the user's own rights. A file that others couldn't read stays closed to them. lines: what restore-file said.
pub fn save(lines: &[String], target: &Path, mode: u32) -> io::Result<()> {
    let data = base64::decode(&lines.concat()).ok_or(ErrorKind::InvalidData)?;
    let folder = target.parent().filter(|f| !f.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut part = tempfile::Builder::new().prefix(".copy-").tempfile_in(folder)?;
    part.write_all(&data)?;
    part.as_file().set_permissions(PermissionsExt::from_mode(if mode & 0o004 != 0 { 0o644 } else { 0o600 }))?;
    part.persist(target)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use std::fs;

    use super::*;
    use crate::cleanup::made_up::Home;

    fn system() -> System {
        System { name: "Test".into(), pm: Pm::Dnf, root_fs: "btrfs".into(), ..System::default() }
    }

    /// A PC that can have restore points.
    fn btrfs(programs: &'static [&'static str]) -> Home {
        let mut home = Home::new();
        home.pc = home.pc.clone().answers(move |cmd| (cmd[0] == "btrfs" || programs.contains(&cmd[0])).then(|| (0, String::new())));
        home.pc.put("/isroot", "");
        home
    }

    fn make(pc: &Pc, place: usize, names: &[&str]) {
        names.iter().for_each(|name| fs::create_dir_all(pc.path(PLACES[place]).join(name)).unwrap());
    }

    fn found(pc: &Pc) -> Vec<(String, bool)> {
        points(pc).iter().map(|p| (p.when(), p.by_hand)).collect()
    }

    // ---- names ----

    #[test]
    fn only_our_own_in_both_places() {
        let home = Home::new();
        assert_eq!(points(&home.pc), []);
        make(
            &home.pc,
            0,
            &["20260203-040506-hand", "20269999-999999-auto", "20260230-010101-auto", "1", "20260102-030405-auto.old", "20260102-030405-x"],
        );
        make(&home.pc, 1, &["20260102-030405-auto", "20260203-040506-hand", "20260102-030405-auto-x", "+0260102-030405-auto"]);
        fs::write(home.pc.path(PLACES[0]).join("20260301-000000-auto"), "a file").unwrap();
        assert_eq!(found(&home.pc), [("2026-02-03 04:05".into(), true), ("2026-01-02 03:04".into(), false)]);
    }

    /// The helper doesn't go there either.
    #[test]
    fn a_link_is_no_place() {
        let home = Home::new();
        let elsewhere = home.path("points");
        fs::create_dir_all(elsewhere.join("20260102-030405-auto")).unwrap();
        fs::create_dir(home.pc.path("/.tux-crew")).unwrap();
        symlink(&elsewhere, home.pc.path(PLACES[0])).unwrap();
        assert_eq!(points(&home.pc), []);
    }

    #[test]
    fn how_old_they_are() {
        let home = Home::new();
        let age = |days: f64| Point { id: String::new(), made: home.pc.now() - days * 86400.0 - 60.0, by_hand: false }.age(&home.pc);
        assert_eq!([age(0.0), age(1.0), age(12.0), age(-3.0)], ["today", "1 day old", "12 days old", "today"]);
    }

    #[test]
    fn the_helper_agrees() {
        let (points, schedule) = (include_str!("../../crew-helper/src/points.rs"), include_str!("../../crew-helper/src/schedule.rs"));
        assert!(points.contains(&format!("\npub const PLACES: [&str; 2] = {PLACES:?};\n")));
        assert!(points.contains(&format!("\nconst MOST: usize = {MOST};\n")));
        // the others can't be scheduled
        let by_hand = ["earlier", "nvidia", "boot-image", "install", "uninstall", crew_base::signing::SIGN];
        let own: Vec<&str> = CHANGING.into_iter().filter(|step| !by_hand.contains(step)).collect();
        assert!(schedule.contains(&format!("\nconst CHANGING: [&str; 3] = {own:?};\n")));
    }

    #[test]
    fn a_date_that_makes_no_sense() {
        assert!(moment(1_700_000_000.5).starts_with("2023-"));
        for wrong in [1e30, -1e30, f64::INFINITY, f64::NAN] {
            assert_eq!(moment(wrong), "unknown");
        }
    }

    // ---- texts ----

    /// /proc is a file system of its own.
    fn home_apart(pc: &Pc) -> Pc {
        let mut pc = pc.clone();
        pc.home = "/proc".into();
        pc
    }

    #[test]
    fn a_file_in_a_closed_folder_is_closed_too() {
        assert_eq!([seen_by_all(0o644, &[0o755, 0o751]), seen_by_all(0o644, &[0o755, 0o550]), seen_by_all(0o640, &[0o755])], [true, false, false]);
    }

    #[test]
    fn whether_your_own_files_are_in_it() {
        let home = Home::new();
        let apart = home_apart(&home.pc);
        assert!(fix(&apart).note.contains("aren't part of it") && about_backup(&apart).contains("aren't part of it"));
        assert!(!fix(&home.pc).note.contains("aren't") && about_backup(&home.pc).contains("Your own files are in it"));
        assert!(fix(&home.pc).root);
    }

    #[test]
    fn deleted_files_stay_in_the_points() {
        let home = Home::new();
        assert_eq!(holds(&home.pc), None);
        make(&home.pc, 1, &["20260102-030405-auto"]);
        assert!(holds(&home.pc).unwrap().contains("still contain system files and your own files that"));
        assert!(holds(&home_apart(&home.pc)).unwrap().contains("still contain system files that"));
    }

    #[test]
    fn a_swap_file_on_the_system_part() {
        let home = Home::new();
        let table = |name: &str| format!("Filename Type Size Used Priority\n/dev/zram0 partition 1 0 5\n/{name} file 1 0 -2\n");
        home.pc.put("/my swap", "");
        symlink("/proc/version", home.pc.path("/elsewhere")).unwrap();
        for (name, expected) in [("my\\040swap", Some("/my swap")), ("elsewhere", None), ("gone", None)] {
            home.pc.put("/proc/swaps", table(name));
            assert_eq!(swap_file(&home.pc), expected.map(PathBuf::from), "{name}");
        }
        home.pc.put("/dev/zram0", "");
        assert_eq!(swap_file(&home.pc), None);
    }

    #[test]
    fn what_is_not_in_one() {
        let home = Home::new();
        let mounts = [
            ("/", "btrfs"),
            ("/home", "btrfs"),
            ("/home/alex/disk", "ext4"),
            ("/var/lib/pgsql", "xfs"),
            ("/proc", "proc"),
            ("/run/media/x", "ext4"),
            ("/mnt/disk", "ext4"),
            ("/boot", "ext4"),
            ("/tmp", "tmpfs"),
            ("/var/lib/docker/overlay2/a/merged", "overlay"),
            ("/var/lib/snapd/snap/x/1", "squashfs"),
            ("/develop", "ext4"), // begins like /dev
            ("/boot/efi", "autofs"),
        ];
        let table: String = mounts.iter().map(|(place, kind)| format!("30 1 0:30 / {place} rw - {kind} /dev/x rw\n")).collect();
        home.pc.put("/proc/self/mountinfo", table);
        // parts inside the system's, which nobody has mounted. Their device number is another one, as if something was mounted there
        for place in ["/var/lib/portables", "/home", "/boot/efi"] {
            home.pc.put(&format!("{place}/isroot"), "");
        }
        fs::create_dir_all(home.pc.path("/opt")).unwrap();
        assert_eq!(left_out(&home.pc), ["/boot", "/develop", "/home", "/var/lib/pgsql", "/var/lib/portables"].map(PathBuf::from));
    }

    // ---- when one is made ----

    #[test]
    fn only_before_what_changes_the_system() {
        let home = btrfs(&["timeshift", "crond"]);
        let settings = Settings::of(&home.pc);
        let wanted = |steps: &[&str]| wanted(&home.pc, &system(), &settings, steps);
        assert!(wanted(&["trash", "upgrade"]) && wanted(&["uninstall gimp"]));
        assert!(!wanted(&["trash", "logs", "clean"]));
        turn(&settings, false);
        assert!(!turned_on(&settings) && !wanted(&["upgrade"]));
        turn(&settings, true);
        assert!(wanted(&["upgrade"]));
        home.pc.put("/etc/timeshift/timeshift.json", r#"{"backup_device_uuid": "1", "do_first_run": "false", "schedule_daily": "true"}"#);
        assert!(!wanted(&["upgrade"]));
    }

    #[test]
    fn not_without_btrfs_or_on_an_image() {
        let home = btrfs(&[]);
        assert!(works(&home.pc, &system()));
        assert!(!works(&home.pc, &System { root_fs: "ext4".into(), ..system() }));
        assert!(!works(&home.pc, &System { pm: Pm::None, ..system() }));
        home.pc.put("/run/ostree-booted", "");
        assert!(!works(&home.pc, &system()));
        fs::remove_file(home.pc.path("/run/ostree-booted")).unwrap();
        fs::remove_file(home.pc.path("/isroot")).unwrap();
        assert!(!works(&home.pc, &system()));
    }

    /// Only what really takes snapshots of the system by itself counts. The helper has the same table in its tests.
    #[test]
    fn other_tools() {
        let (conf, listed) = ("/etc/snapper/configs/root", "/etc/sysconfig/snapper");
        let (timer, json) = ("/etc/systemd/system/timers.target.wants/snapper-timeline.timer", "/etc/timeshift/timeshift.json");
        let (config, names) = ("SUBVOLUME=\"/\"\nTIMELINE_CREATE=\"yes\"\n", "SNAPPER_CONFIGS=\"root\"\n");
        let (by_hand, of_home) = (config.replace("yes", "no"), config.replace("\"/\"", "\"/home\""));
        let plan = |disk: &str, daily: &str| format!(r#"{{"backup_device_uuid" : "{disk}", "schedule_daily" : "{daily}"}}"#);
        let cases: [(Option<&str>, Vec<(&str, String)>); 14] = [
            (None, vec![]),
            (None, vec![(conf, config.into()), (listed, names.into())]),
            (Some("snapper"), vec![(conf, config.into()), (listed, names.into()), (timer, String::new())]),
            (Some("snapper"), vec![(conf, config.into()), (timer, String::new())]),
            (None, vec![(conf, config.into()), (listed, "SNAPPER_CONFIGS=\"\"\n".into()), (timer, String::new())]),
            (None, vec![(conf, by_hand.clone()), (timer, String::new())]),
            (None, vec![(conf, of_home), (timer, String::new())]),
            (Some("snapper"), vec![(conf, by_hand), ("/etc/apt/apt.conf.d/80snapper", String::new())]),
            (Some("snapper"), vec![(conf, config.into()), ("/etc/cron.hourly/snapper", String::new())]),
            (Some("Timeshift"), vec![(json, plan("1", "true"))]),
            (None, vec![(json, plan("1", "false"))]),
            (None, vec![(json, plan("", "true"))]),
            (Some("Timeshift"), vec![(json, plan("1", "false")), ("/etc/pacman.d/hooks/50-timeshift.hook", String::new())]),
            (None, vec![("/etc/apt/apt.conf.d/80timeshift", String::new())]),
        ];
        for (expected, files) in cases {
            let home = btrfs(&["snapper", "timeshift", "crond"]);
            files.iter().for_each(|(path, text)| drop(home.pc.put(path, text)));
            assert_eq!(backups::snapshot_tool(&home.pc).as_deref(), expected, "{files:?}");
        }
    }

    // ---- files ----

    fn coded_rows(rows: &[&[u8]]) -> String {
        base64::encode(&rows.iter().flat_map(|row| [row, &b"\0"[..]].concat()).collect::<Vec<_>>())
    }

    #[test]
    fn compared_with_now() {
        let odd = b"a b\n\xff";
        let last = [b"f 1 2.0 644 ", &odd[..]].concat();
        let then = coded_rows(&[
            b"f 5 1.5 644 same",
            b"f 5 1.5 644 other",
            b"f 5 1.5 600 gone",
            b"d 4 1.5 755 dir",
            b"l 4 1.5 777 link",
            b"d 4 1.5 755 was a folder",
            &last,
        ]);
        let now = coded_rows(&[
            b"f 5 1.5 644 same",
            b"f 6 1.5 644 other",
            b"d 99 9.5 755 dir",
            b"f 1 1 644 new",
            b"l 4 1.5 777 link",
            b"f 4 1.5 755 was a folder",
        ]);
        let (one, two) = then.split_at(20);
        let entries = listed(&["odd", "then", one, two, "now", &now].map(String::from)).unwrap();
        let states: Vec<_> = entries.iter().map(|e| (e.name.as_bytes(), e.now)).collect();
        let expected: [(&[u8], Now); 7] = [
            (b"dir", Now::Same),
            (b"was a folder", Now::Changed),
            (odd, Now::Gone),
            (b"gone", Now::Gone),
            (b"link", Now::Same),
            (b"other", Now::Changed),
            (b"same", Now::Same),
        ];
        assert_eq!(states, expected);
        assert!(!entries[4].file && !entries[4].folder && entries[3].file && entries[3].mode == 0o600);
        for nonsense in [&["then", "???"][..], &["then", "Zg=="], &["then", "", "now", "Zg=="]] {
            assert_eq!(listed(&nonsense.iter().map(|s| s.to_string()).collect::<Vec<_>>()), Err(Nonsense));
        }
    }

    #[test]
    fn a_copy_keeps_secrets_closed() {
        let folder = tempfile::tempdir().unwrap();
        let (copy, coded) = (folder.path().join("copy"), base64::encode(b"secret"));
        let lines = [coded[..3].to_string(), coded[3..].to_string()];
        for (mode, expected) in [(0o640, 0o600), (0o644, 0o644), (0o4755, 0o644)] {
            save(&lines, &copy, mode).unwrap();
            assert_eq!(fs::read(&copy).unwrap(), b"secret");
            assert_eq!(copy.metadata().unwrap().mode() & 0o7777, expected);
        }
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
        assert!(save(&["abc".into()], &folder.path().join("bad"), 0o644).is_err());
        assert!(save(&lines, &folder.path().join("no/folder"), 0o644).is_err());
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
    }
}
