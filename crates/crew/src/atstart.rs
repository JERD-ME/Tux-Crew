// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What is mounted or unlocked at each start of the PC: the lines of /etc/fstab and /etc/crypttab. Those that the system can do without can be
//! changed, and new ones are written so that the PC starts without the drive, too. All others are only shown.

use std::path::{Path, PathBuf};

use crew_base::fstab::{self, FILE, KINDS, Line, SAFE, TOPS, Wrong};
use crew_base::{base64, disk, iscsi};

use crate::cleanup::shown;
use crate::drives::{self, Block};
use crate::pc::Pc;
use crate::step::{self, Fix};
use crate::tr;

/// The encrypted drives that are unlocked.
pub const CRYPTTAB: &str = "/etc/crypttab";

/// A line of one of the two files in words: what, where, and how.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Row {
    pub what: String,
    /// The drive that it means, if it is there.
    pub drive: String,
    pub place: String,
    pub how: String,
    /// It counts. Otherwise it was turned off here.
    pub on: bool,
    /// It isn't there right now, and the PC may wait for it at the next start.
    pub gone: bool,
    /// The line itself, if it can be changed.
    pub line: Option<Line>,
    /// The app can't mount anything there, see `fstab::is_safe_place`. So it can't turn the line on again, or write another one for it.
    pub by_hand: bool,
    /// It is one of crypttab.
    pub locked: bool,
}

/// The path below /dev of what a line names. None: it is no drive, or its name can't be looked up.
fn path_of(name: &str) -> Option<String> {
    let Some((key, value)) = name.split_once('=') else { return name.starts_with("/dev/").then(|| name.to_string()) };
    let folder = match key {
        "UUID" => "by-uuid",
        "LABEL" => "by-label",
        "PARTUUID" => "by-partuuid",
        "PARTLABEL" => "by-partlabel",
        _ => return None,
    };
    let value = value.trim_matches('"');
    (!value.contains(['\\', ' ', '/'])).then(|| format!("/dev/disk/{folder}/{value}"))
}

fn is_there(pc: &Pc, name: &str) -> bool {
    // without the folder, nobody has looked at the drives
    path_of(name).is_none_or(|path| pc.exists(&path) || path.starts_with("/dev/disk/") && Path::new(&path).parent().is_none_or(|up| !pc.exists(up)))
}

fn drive(name: &str, pc: &Pc, blocks: &[Block]) -> String {
    let real = path_of(name).map(|path| std::fs::canonicalize(pc.path(&path)).map_or(PathBuf::from(&path), |real| pc.shown(&real)));
    let found = real.and_then(|real| blocks.iter().flat_map(Block::all).find(|b| Path::new(&b.path) == real));
    found.map(drives::name).unwrap_or_default()
}

/// blocks: the drives that are there.
pub fn rows(pc: &Pc, blocks: &[Block]) -> Vec<Row> {
    let mut rows = vec![];
    let all = fstab::of(pc);
    for line in &all {
        rows.push(Row {
            what: line.what.clone(),
            drive: drive(&line.what, pc, blocks),
            place: line.place.clone(),
            how: format!("{}, {}", line.kind, fstab::shown(&line.options)),
            on: line.on,
            gone: line.on && !line.is_safe() && !is_there(pc, &line.what),
            line: (fstab::is_extra(line, &all) && !fstab::has_a_key(pc, line)).then(|| line.clone()),
            by_hand: is_by_hand(pc, line),
            locked: false,
        });
    }
    for line in pc.read(CRYPTTAB).unwrap_or_default().lines().filter(|line| !line.trim_start().starts_with('#')) {
        let words: Vec<&str> = line.split_whitespace().collect();
        let [name, what, rest @ ..] = &words[..] else { continue };
        let gone = !is_there(pc, what) && !rest.iter().any(|o| o.contains("nofail") || o.contains("noauto"));
        let by_hand = rest.get(1).is_some_and(|options| options.split(',').any(|o| o == "noauto"));
        let when = if by_hand { tr!("unlocked by hand") } else { tr!("unlocked at the start") };
        let how = rest.get(1).map_or_else(|| when.clone(), |options| format!("{when}, {options}"));
        rows.push(Row {
            what: (*what).into(),
            drive: drive(what, pc, blocks),
            place: format!("/dev/mapper/{name}"),
            how,
            on: true,
            gone,
            line: None,
            by_hand: true,
            locked: true,
        });
    }
    rows
}

/// What somebody wants for a drive.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Wish {
    pub place: String,
    pub read_only: bool,
    /// The user gets the top folder, to write there.
    pub mine: bool,
    /// More options, as mount knows them.
    pub more: String,
}

/// These know no owners, so all files get one while they are mounted.
fn has_no_owners(kind: &str) -> bool {
    ["vfat", "exfat", "ntfs3", "ntfs-3g"].contains(&kind)
}

/// Is there another system on it, as far as that can be seen? Its top folder has to stay the administrator's.
pub fn has_a_system(pc: &Pc, block: &Block) -> bool {
    block.places.iter().any(|place| ["etc", "usr"].iter().all(|name| pc.path(place).join(name).is_dir()))
}

/// Is it a file system on which each file has an owner?
pub fn has_owners(holds: &str) -> bool {
    !["vfat", "exfat", "ntfs"].contains(&holds)
}

/// What stands in the file for this kind. None: it can't be mounted from there.
fn kind(pc: &Pc, holds: &str) -> Option<&'static str> {
    let wanted = match holds {
        "ntfs" if pc.have("ntfs-3g") || pc.have("mount.ntfs-3g") => "ntfs-3g",
        "ntfs" => "ntfs3",
        other => other,
    };
    KINDS.into_iter().find(|kind| *kind == wanted)
}

/// A folder for it that nothing else has, such as "/mnt/Photos".
pub fn place(pc: &Pc, block: &Block) -> String {
    let name = if block.label.is_empty() { block.plain().unwrap_or("drive") } else { &block.label };
    let plain: String = name.chars().map(|c| if c.is_alphanumeric() || "-_.".contains(c) { c } else { '-' }).collect();
    let plain = Some(plain.trim_matches(['-', '.'])).filter(|name| !name.is_empty()).unwrap_or("drive");
    let taken = |place: &String| !fstab::is_place(place) || fstab::of(pc).iter().any(|line| line.place == *place) || !pc.list(place).is_empty();
    let numbers = std::iter::once(String::new()).chain((2..100).map(|n| format!("-{n}")));
    numbers.map(|end| real(pc, &format!("/mnt/{plain}{end}"))).find(|place| !taken(place)).unwrap_or_default()
}

/// Some systems have only a link in the usual place, and the folder is below /var.
fn real(pc: &Pc, place: &str) -> String {
    let link = |top: &&str| pc.path(top).symlink_metadata().is_ok_and(|about| about.is_symlink());
    let top = ["/mnt", "/media", "/srv"].into_iter().filter(link).find(|top| place.starts_with(&format!("{top}/")));
    let real = top.and_then(|top| Some((top, pc.shown(&std::fs::canonicalize(pc.path(top)).ok()?).to_str()?.to_string())));
    real.filter(|(_, real)| TOPS.contains(&real.as_str())).map_or_else(|| place.into(), |(top, real)| place.replacen(top, &real, 1))
}

fn why(pc: &Pc, new: &Line, old: Option<&Line>) -> Option<String> {
    if let Some(wrong) = new.wrong(old) {
        return Some(match wrong {
            Wrong::Place => tr!("Take a folder below /mnt, /media or /srv, such as /mnt/data."),
            Wrong::What => tr!("This drive has no id by which the PC would know it again. Give it a new file system first."),
            Wrong::Kind => tr!("This kind of file system can't be mounted from here."),
            Wrong::Options => {
                tr!("These options can't be written like that. They are words with commas between them, such as noatime,compress=zstd.")
            }
            Wrong::Needed => tr!("The option nofail has to stay. Without it, the PC wouldn't start when the drive isn't there."),
        });
    }
    let others = fstab::of(pc).into_iter().filter(|line| line.on && old.is_none_or(|old| old.text != line.text));
    others.into_iter().any(|line| line.place == new.place).then(|| tr!("Another drive is mounted in this folder already."))
}

fn is_mounted(pc: &Pc, place: &str) -> bool {
    crew_base::files::mount_table(pc).iter().any(|m| m.place == Path::new(place))
}

fn word(text: &str) -> String {
    base64::encode(text.as_bytes())
}

fn step(action: String, title: String, note: Vec<String>) -> Fix {
    let note: Vec<String> = note.into_iter().filter(|line| !line.is_empty()).collect();
    Fix {
        record: "tool".into(),
        group: String::new(),
        partly: step::in_part(),
        ..Fix::admin(format!("{} {action}", fstab::ACTION), title, note.join("\n"))
    }
}

fn shows(line: &str) -> String {
    tr!("The line in {file}:", file = FILE) + "\n    " + &fstab::shown(line)
}

/// Why this one can't get a line, as far as that can be said at once.
pub fn refused(pc: &Pc, block: &Block) -> Option<String> {
    match disk::one(pc, block.plain()?)?.no? {
        disk::No::AtStart(_) => Some(tr!("A line for this drive is there already. Change that one.")),
        no @ (disk::No::Used(_) | disk::No::Swap | disk::No::Held(_) | disk::No::Raid(_)) => Some(drives::why_not(pc, &no)),
        _ => None,
    }
}

/// The step that has this drive mounted at each start, and right now.
pub fn add(pc: &Pc, block: &Block, wish: &Wish) -> Result<Fix, String> {
    let name = block.plain().unwrap_or_default();
    let disk = disk::one(pc, name).ok_or_else(|| tr!("It isn't there any more."))?;
    let all = drives::read(pc).unwrap_or_default();
    let now = all.iter().flat_map(Block::all).find(|now| now.path == block.path && drives::is_same(now, block)).ok_or_else(drives::other)?;
    if let Some(why) = refused(pc, block) {
        return Err(why);
    }
    let kind = kind(pc, &now.holds).ok_or_else(|| tr!("This kind of file system can't be mounted from here."))?;
    let mut options = vec![SAFE.to_string(), "nosuid,nodev".into()];
    if wish.read_only {
        options.push("ro".into());
    }
    if has_no_owners(kind) {
        let me = (nix::unistd::getuid(), nix::unistd::getgid());
        options.push(format!("uid={},gid={},umask=022", me.0, me.1));
    }
    if kind == "vfat" {
        options.push("utf8".into());
    }
    if iscsi::sessions(pc).iter().any(|session| session.disks.contains(&disk.drive)) {
        options.push("_netdev".into()); // only once the network is there
    }
    options.push(wish.more.trim().trim_matches(',').to_string());
    options.retain(|one| !one.is_empty());
    let place = real(pc, wish.place.trim().trim_end_matches('/'));
    let new = Line { what: format!("UUID={}", now.uuid), place, kind: kind.into(), options: options.join(","), ..Line::default() };
    if let Some(why) = why(pc, &new, None) {
        return Err(why);
    }
    if !is_mounted(pc, &new.place) && !pc.list(&new.place).is_empty() {
        return Err(tr!("There is something in this folder already, and nobody could see it any more. Take another one."));
    }
    let before =
        disk.places.first().map(|place| tr!("Until now it is mounted at {place}. That ends, so close its files first.", place = shown(pc, place)));
    let mine = if wish.mine && !wish.read_only && !has_no_owners(kind) { "mine" } else { "-" };
    let mut note = vec![
        tr!(
            "It is mounted at {place} at each start of the PC, and right now. When the drive isn't there, the PC starts without it.",
            place = new.place
        ),
        before.unwrap_or_default(),
        shows(&new.written()),
        tr!("The line is checked and tried out first. If it doesn't work, the file is again as it was."),
    ];
    if mine == "mine" {
        note.insert(1, tr!("The top folder of the drive gets you as its owner. The files and folders in it stay as they are."));
    }
    let action = format!("add {name} {} {} {mine}", disk.mark, word(&new.written()));
    Ok(step(action, tr!("Mount {name} at each start", name = drives::name(now)), note))
}

/// The options of a line as a start for changing it. Without nofail, the PC would wait for the drive.
pub fn options(line: &Line) -> String {
    if line.is_safe() { line.options.clone() } else { format!("{},{SAFE}", line.options) }
}

pub fn change(pc: &Pc, old: &Line, place: &str, options: &str) -> Result<Fix, String> {
    let place = real(pc, place.trim().trim_end_matches('/'));
    let new = Line { place, options: options.trim().trim_matches(',').into(), ..old.clone() };
    if new == *old {
        return Err(tr!("That is how it is already."));
    }
    if let Some(why) = why(pc, &new, Some(old)) {
        return Err(why);
    }
    let note = vec![
        tr!("The drive is unmounted, and mounted again as the new line says. Close its files first."),
        shows(&new.written()),
        tr!("The line is checked and tried out first. If it doesn't work, the file is again as it was."),
        if is_there(pc, &old.what) { String::new() } else { tr!("The drive isn't there now, so this can't be tried out.") },
    ];
    Ok(step(format!("change {} {}", word(&old.text), word(&new.written())), tr!("Change how {place} is mounted", place = old.place), note))
}

/// Is there a folder above it that somebody else than root can change?
fn is_by_hand(pc: &Pc, line: &Line) -> bool {
    !fstab::is_safe_place(pc, &real(pc, &line.place))
}

pub fn off(pc: &Pc, line: &Line) -> Fix {
    let note = vec![
        if is_by_hand(pc, line) {
            tr!(
                "The line stays in the file, but doesn't count any more. The app can't turn it on again, because a folder above it doesn't belong to root alone. That only works by hand then, in {file}.",
                file = FILE
            )
        } else {
            tr!("The line stays in the file, but doesn't count any more. You can turn it on again here.")
        },
        tr!("The drive stays mounted until the PC is turned off."),
    ];
    step(format!("off {}", word(&line.text)), tr!("Don't mount {place} at the start any more", place = line.place), note)
}

pub fn on(pc: &Pc, line: &Line) -> Fix {
    let mut note = vec![tr!("It is tried out right now. If it doesn't work, the line stays turned off.")];
    let mut new = Line { place: real(pc, &line.place), ..line.clone() };
    let action = if new.place == line.place {
        format!("on {}", word(&line.text))
    } else {
        // nothing is mounted through a link, so it gets the place that the link leads to
        new.options += if new.is_safe() { "" } else { ",nofail" };
        note.push(tr!(
            "{place} is behind a link, and nothing is mounted through one. So the line gets the place that the link leads to.",
            place = line.place
        ));
        note.push(shows(&new.written()));
        format!("change {} {}", word(&line.text), word(&new.written()))
    };
    step(action, tr!("Mount {place} at each start again", place = line.place), note)
}

pub fn remove(line: &Line) -> Fix {
    let note = vec![shows(&line.text), tr!("The files on the drive stay as they are."), tr!("A copy of the file from before is kept.")];
    step(format!("remove {}", word(&line.text)), tr!("Take the line for {place} out of the file", place = line.place), note)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;
    use crew_base::stick::made_up;

    const LSBLK: &str = r#"{"blockdevices": [
        {"path":"/dev/sda","type":"disk","size":2000000000000,"children":[{"path":"/dev/sda1","type":"part","size":1999000000000,"fstype":"ext4","uuid":"11-22","mountpoints":["/"]}]},
        {"path":"/dev/sdb","type":"disk","size":30752000000,"model":"Example Disk","children":[
          {"path":"/dev/sdb1","type":"part","size":15000000000,"fstype":"ext4","label":"My Games","uuid":"3344-5566","mountpoints":["/run/media/alex/My Games"]},
          {"path":"/dev/sdb2","type":"part","size":15000000000,"fstype":"ntfs","uuid":"AABB0011"}]}]}"#;

    fn link(pc: &Pc, to: &str, from: &str) {
        std::fs::create_dir_all(pc.path(from).parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(to, pc.path(from)).unwrap();
    }

    fn pc() -> (Home, Pc, Vec<Block>) {
        let home = Home::new();
        made_up::drive(&home.pc, "sda", "ata1", 3_906_250_000, 1);
        made_up::drive(&home.pc, "sdb", "ata2", 60_062_500, 2);
        made_up::mounts(&home.pc, &[("8:17", "/dev/sdb1", "/run/media/alex/My\\040Games")]);
        for (id, name) in [("11-22", "sda1"), ("3344-5566", "sdb1"), ("AABB0011", "sdb2")] {
            home.pc.put(&format!("/dev/{name}"), "");
            link(&home.pc, &format!("../../{name}"), &format!("/dev/disk/by-uuid/{id}"));
        }
        home.pc.put(FILE, "# x\nUUID=11-22 / ext4 defaults 0 1\nUUID=99 /data\\040two ext4 defaults 0 2\nUUID=98 /mnt/x ext4 nofail 0 2\nbad\n");
        let pc = home.pc.clone().answers(|cmd| (cmd[0] == "lsblk").then(|| (0, LSBLK.into())));
        let all = drives::read(&pc).unwrap();
        (home, pc, all)
    }

    fn of(all: &[Block], path: &str) -> Block {
        all.iter().flat_map(Block::all).find(|b| b.path == path).unwrap().clone()
    }

    /// The line that the admin helper would get.
    fn line(fix: &Fix, place: usize) -> String {
        String::from_utf8(base64::decode(fix.id.split(' ').nth(place).unwrap()).unwrap()).unwrap()
    }

    #[test]
    fn what_is_there() {
        let (_home, pc, all) = pc();
        pc.put("/etc/crypttab", "home UUID=11-22 none discard\n");
        let rows = rows(&pc, &all);
        let short: Vec<_> = rows.iter().map(|r| (r.place.as_str(), r.gone, r.line.is_some())).collect();
        assert_eq!(short, [("/", false, false), ("/data two", true, true), ("/mnt/x", false, true), ("/dev/mapper/home", false, false)]);
        assert_eq!((rows[3].how.as_str(), rows[0].drive.as_str(), rows[1].drive.as_str()), ("unlocked at the start, discard", "sda1", ""));
    }

    #[test]
    fn a_new_line() {
        let (_home, pc, all) = pc();
        let games = of(&all, "/dev/sdb1");
        assert_eq!(place(&pc, &games), "/mnt/My-Games");
        let wish = Wish { place: "/mnt/My-Games/".into(), mine: true, more: " noatime, ".trim().into(), ..Wish::default() };
        let fix = add(&pc, &games, &wish).unwrap();
        let mark = disk::one(&pc, "sdb1").unwrap().mark;
        assert!(fix.id.starts_with(&format!("fstab add sdb1 {mark} ")) && fix.id.ends_with(" mine"), "{}", fix.id);
        assert_eq!(line(&fix, 4), format!("UUID=3344-5566 /mnt/My-Games ext4 {SAFE},nosuid,nodev,noatime 0 2"));
        assert!(fix.note.contains("Until now it is mounted at /run/media/alex/My Games."), "{}", fix.note);
        let fix = add(&pc, &of(&all, "/dev/sdb2"), &Wish { place: "/mnt/win".into(), read_only: true, mine: true, ..Wish::default() }).unwrap();
        let me = nix::unistd::getuid();
        assert!(line(&fix, 4).starts_with(&format!("UUID=AABB0011 /mnt/win ntfs3 {SAFE},nosuid,nodev,ro,uid={me},gid=")), "{}", line(&fix, 4));
        assert!(fix.id.ends_with(" -"));
        pc.put("/mnt/full/file", "x");
        for (place, more, part) in [
            ("/home", "", "below /mnt"),
            ("/mnt/x", "", "Another drive is mounted in this folder"),
            ("/mnt/full", "", "There is something in this folder"),
            ("/mnt/y", "a b;c", "can't be written like that"),
        ] {
            let why = add(&pc, &games, &Wish { place: place.into(), more: more.into(), ..Wish::default() }).unwrap_err();
            assert!(why.contains(part), "{place}: {why}");
        }
        assert_eq!(add(&pc, &of(&all, "/dev/sda1"), &wish).unwrap_err(), "The system uses it, at /.");
        pc.put(FILE, "UUID=3344-5566 /mnt/games ext4 nofail 0 2\n");
        assert_eq!(add(&pc, &games, &wish).unwrap_err(), "A line for this drive is there already. Change that one.");
    }

    #[test]
    fn what_can_be_said_at_once() {
        let (_home, pc, all) = pc();
        let games = of(&all, "/dev/sdb1");
        assert_eq!((refused(&pc, &games), has_a_system(&pc, &games)), (None, false));
        assert_eq!(refused(&pc, &of(&all, "/dev/sda1")).unwrap(), "The system uses it, at /.");
        pc.put("/run/media/alex/My Games/etc/fstab", "");
        pc.put("/run/media/alex/My Games/usr/x", "");
        assert!(has_a_system(&pc, &games));
        // a line that the system needs another one for, and a password
        pc.put(FILE, "UUID=99 /data ext4 defaults 0 2\n/data/home /home none bind 0 0\n//nas/x /mnt/nas cifs nofail,password=secret 0 0\n");
        let rows = rows(&pc, &all);
        assert_eq!(rows.iter().map(|row| row.line.is_some()).collect::<Vec<_>>(), [false, false, true]);
        assert_eq!(rows[2].how, "cifs, nofail,password=…");
        let note = off(&pc, rows[2].line.as_ref().unwrap()).note + &remove(rows[2].line.as_ref().unwrap()).note;
        assert!(!note.contains("secret"), "{note}");
    }

    /// The helper mounts nothing below a folder that somebody else can change, so nobody may be told that a line there can be turned on again.
    #[test]
    fn a_folder_of_the_user() {
        let (_home, pc, all) = pc();
        pc.put(FILE, "UUID=99 /home/alex/games ext4 nofail 0 2\nUUID=77 /mnt/x ext4 nofail 0 2\n");
        std::fs::create_dir_all(pc.path("/home/alex")).unwrap();
        let said = |pc: &Pc| {
            let all = rows(pc, &all);
            all.iter().map(|row| (row.by_hand, off(pc, row.line.as_ref().unwrap()).note.contains("turn it on again here"))).collect::<Vec<_>>()
        };
        assert_eq!(said(&pc), [(false, true), (false, true)]);
        std::fs::set_permissions(pc.path("/home/alex"), std::os::unix::fs::PermissionsExt::from_mode(0o777)).unwrap();
        assert_eq!(said(&pc), [(true, false), (false, true)]);
    }

    #[test]
    fn a_line_changes() {
        let (_home, pc, all) = pc();
        let rows = rows(&pc, &all);
        let (data, x) = (rows[1].line.clone().unwrap(), rows[2].line.clone().unwrap());
        assert_eq!((options(&data), options(&x)), (format!("defaults,{SAFE}"), "nofail".into()));
        let fix = change(&pc, &data, "/data two", &options(&data)).unwrap();
        assert_eq!((line(&fix, 2), line(&fix, 3)), (data.text.clone(), format!("UUID=99 /data\\040two ext4 defaults,{SAFE} 0 2")));
        assert!(change(&pc, &data, "/data two", "defaults").unwrap_err().contains("already"));
        assert!(change(&pc, &x, "/mnt/x", "defaults").unwrap_err().contains("nofail has to stay"));
        for (fix, word) in [(off(&pc, &x), "off"), (on(&pc, &x), "on"), (remove(&x), "remove")] {
            assert_eq!((fix.id.split(' ').nth(1).unwrap(), line(&fix, 2)), (word, x.text.clone()));
        }
        // where /mnt is only a link
        std::fs::remove_dir_all(pc.path("/mnt")).ok();
        std::fs::create_dir_all(pc.path("/var/mnt")).unwrap();
        link(&pc, "var/mnt", "/mnt");
        assert_eq!(place(&pc, &of(&all, "/dev/sdb1")), "/var/mnt/My-Games");
        let fix = on(&pc, &x);
        assert!(fix.id.starts_with("fstab change ") && line(&fix, 3).contains(" /var/mnt/x "), "{}", line(&fix, 3));
        assert!(fix.note.contains("behind a link") && fix.note.contains(&line(&fix, 3)), "{}", fix.note);
    }
}
