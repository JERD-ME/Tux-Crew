// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The drives of this PC, built in or plugged in, their parts and its RAIDs: which of them may be erased. The window shows what this says, and the
//! admin helper goes by the same rules again before it touches one.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::base64;
use crate::files::{Mount, mount_table};
use crate::pc::Pc;
use crate::text::bytes_without_escapes;

/// Where drives are mounted that come and go. What is mounted elsewhere belongs to the system.
pub const COMES_AND_GOES: [&str; 3] = ["/run/media/", "/media/", "/mnt/"];

/// Kinds of parts from which a PC starts, by the ids that partition tables have for them.
const STARTS: [&str; 5] = [
    "c12a7328-f81f-11d2-ba4b-00c04fc93ec9", // the EFI system partition
    "bc13c2ff-59e6-4262-a352-b275fd6f7172", // the one for more kernels
    "21686148-6449-6e6f-744e-656564454649", // where GRUB lies on PCs without UEFI
    "9e1a2d38-c612-4316-aa26-8b49521e5a8b",
    "0xef",
];

/// The smallest drive or part that gets encrypted, or goes into a RAID: both need some of it for themselves.
pub const SMALLEST: u64 = 512 << 20;

/// The kinds of file systems that can be made here, each with its command and the longest name that it takes, in bytes.
pub const MAKES: [(&str, &[&str], usize); 3] =
    [("ext4", &["mkfs.ext4", "-F", "-q"], 16), ("btrfs", &["mkfs.btrfs", "-f", "-q"], 255), ("xfs", &["mkfs.xfs", "-f", "-q"], 12)];

/// The longest name that an encrypted drive takes, in bytes.
pub const LONGEST_LOCKED: usize = 47;

/// Can a file system of this kind be called that?
pub fn takes_name(kind: &str, label: &str) -> bool {
    let plain = !label.contains(char::is_control) && !label.contains(['/', '\\']) && !label.starts_with('-') && label.trim() == label;
    plain && MAKES.iter().any(|(one, _, longest)| *one == kind && label.len() <= *longest)
}

#[derive(Debug, Clone, PartialEq)]
pub enum No {
    /// Its switch is set to that, or it is worn out.
    ReadOnly,
    /// The system uses it, at this place.
    Used(PathBuf),
    Swap,
    /// Something lies on it that is at work: an open encrypted drive, LVM, a RAID or a file system on several disks.
    Held(String),
    /// It is a disk of this RAID.
    Raid(String),
    /// A line in this file names it, so it belongs to this PC.
    AtStart(&'static str),
    /// It belongs to something of which only this program knows whether it is at work: LVM, ZFS or the RAID of the mainboard.
    Known(&'static str),
    /// A PC starts from it.
    Starts,
}

/// A part, or the whole drive, that nobody can look into now.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Shut {
    /// The names by which it would be mounted: its label or its id. None are known of an encrypted one, or where udev says nothing.
    pub names: Vec<String>,
}

/// A whole drive, a part of one, or a RAID.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Disk {
    /// Such as "sdb", "sdb1" or "md0".
    pub name: String,
    pub size: u64,
    /// What the drive calls itself.
    pub about: String,
    /// Another drive has another mark, and so has the same one when it is plugged in again.
    pub mark: String,
    /// By this, the same drive is known again later, also in another port. "" when it says nothing about itself.
    pub id: String,
    /// The kernel's number for it, such as "8:16".
    pub number: String,
    /// It is no part of another one.
    pub whole: bool,
    /// The whole drive that it is on, or its own name.
    pub drive: String,
    /// Where something on it is mounted, the innermost first.
    pub places: Vec<PathBuf>,
    /// What isn't mounted now, but can have files.
    pub shut: Vec<Shut>,
    /// A PC can start from something on it.
    pub starts: bool,
    /// Why it may not be erased.
    pub no: Option<No>,
}

/// The word in a small file of the kernel.
pub(crate) fn word(folder: &Path, name: &str) -> String {
    fs::read_to_string(folder.join(name)).map(|text| text.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default()
}

pub(crate) fn names_in(folder: &Path) -> Vec<String> {
    let all = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut names: Vec<String> = all.map(|one| one.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

/// As udev writes a label into the name of a link: what isn't usual in names becomes "\x20" and the like.
fn as_link(label: &str) -> String {
    let usual = |c: char| c.is_ascii_alphanumeric() || "#+-.:=@_".contains(c) || !c.is_ascii();
    label.chars().map(|c| if usual(c) { c.to_string() } else { format!("\\x{:02x}", c as u32) }).collect()
}

/// What a line of fstab or crypttab means: the path below /dev, which can have ".." in it. None: it is no drive.
pub fn meant(pc: &Pc, what: &str) -> Option<PathBuf> {
    let what = String::from_utf8_lossy(&bytes_without_escapes(what.as_bytes())).into_owned();
    let path = match what.split_once('=').filter(|_| !what.starts_with('/')) {
        None => what,
        Some((key, value)) => format!("/dev/disk/by-{}/{}", key.to_lowercase(), as_link(value.trim_matches('"'))),
    };
    let path = Path::new(&path);
    path.starts_with("/dev").then_some(())?;
    // a link counts from its own folder
    Some(fs::read_link(pc.path(path)).map_or_else(|_| path.into(), |to| path.with_file_name("").join(to)))
}

/// What udev has found out about one of them, by its number.
struct Known {
    text: Option<String>,
}

impl Known {
    fn of(pc: &Pc, number: &str) -> Known {
        Known { text: pc.read(format!("/run/udev/data/b{number}")) }
    }

    /// key: such as "FS_TYPE".
    fn get(&self, key: &str) -> &str {
        let lines = self.text.as_deref().unwrap_or_default().lines();
        lines.filter_map(|line| line.strip_prefix("E:ID_")?.strip_prefix(key)?.strip_prefix('=')).next().unwrap_or_default()
    }

    /// None: it has no files, or they are only for reading, as on the stick that an image was written to.
    fn shut(&self) -> Option<Shut> {
        if self.text.is_none() {
            return Some(Shut::default());
        }
        match (self.get("FS_USAGE"), self.get("FS_TYPE")) {
            ("filesystem", "iso9660" | "udf" | "squashfs" | "erofs") => None,
            ("filesystem", _) => {
                let names = [self.get("FS_LABEL"), self.get("FS_UUID")];
                Some(Shut { names: names.into_iter().filter(|name| !name.is_empty()).map(String::from).collect() })
            }
            ("crypto" | "raid", _) => Some(Shut::default()),
            _ => None,
        }
    }

    /// Is it what this line of fstab means? The links below /dev only lead to one of several disks with the same file system.
    fn is_meant(&self, what: &str) -> bool {
        let what = String::from_utf8_lossy(&bytes_without_escapes(what.as_bytes())).into_owned();
        let Some((key, value)) = what.split_once('=') else { return false };
        let value = value.trim_matches('"');
        let is = |key: &str| !value.is_empty() && self.get(key).eq_ignore_ascii_case(value);
        let is_called = |key: &str| !value.is_empty() && self.get(key) == as_link(value);
        match key {
            "UUID" => is("FS_UUID"),
            "PARTUUID" => is("PART_ENTRY_UUID"),
            "LABEL" => is_called("FS_LABEL_ENC"),
            "PARTLABEL" => is_called("PART_ENTRY_NAME"),
            _ => false,
        }
    }

    /// The program that alone knows whether what is on it is at work.
    fn known_to(&self) -> Option<&'static str> {
        match self.get("FS_TYPE") {
            "zfs_member" => Some("zpool"),
            "LVM2_member" => Some("lvm"),
            "linux_raid_member" => None, // the kernel says it
            other if other.ends_with("_raid_member") => Some("mainboard"),
            _ => None,
        }
    }
}

/// What the kernel and the files of this PC say about a drive or a part of one.
pub(crate) struct Look {
    pub size: u64,
    pub number: String,
    pub places: Vec<PathBuf>,
    pub shut: Vec<Shut>,
    pub starts: bool,
    pub no: Option<No>,
    /// The program that alone knows more.
    pub known_to: Option<&'static str>,
}

/// All that lies on it, one thing on the other: such as an encrypted drive, and LVM in there.
fn above(pc: &Pc, folder: &Path, found: &mut BTreeSet<String>) {
    for name in names_in(&folder.join("holders")) {
        if found.insert(name.clone()) {
            above(pc, &pc.path(format!("/sys/block/{name}")), found);
        }
    }
}

/// Does this row of the mounts come from one of these? names: such as "sdb1". A file system on several disks can name all of them.
fn is_from(m: &Mount, names: &[String], numbers: &[String]) -> bool {
    let source = m.source.to_string_lossy();
    let is_one = |source: &str| source.strip_prefix("/dev/").is_some_and(|name| names.iter().any(|one| one == name));
    numbers.contains(&m.disk) || source.split(':').any(is_one)
}

/// folder: that of the kernel, such as /sys/block/sdb/sdb1.
pub(crate) fn look(pc: &Pc, folder: &Path, name: &str) -> Option<Look> {
    let size = word(folder, "size").parse::<u64>().ok()?.checked_mul(512).filter(|size| *size > 0)?; // a reader without a card has none
    let number = word(folder, "dev");
    let parts: Vec<String> = names_in(folder).into_iter().filter(|part| folder.join(part).join("partition").exists()).collect();
    let own: Vec<String> = std::iter::once(name.to_string()).chain(parts.iter().cloned()).collect();
    let mut numbers: Vec<String> = parts.iter().map(|part| word(&folder.join(part), "dev")).collect();
    numbers.push(number.clone());

    let table = mount_table(pc);
    // a drive with parts has no files of its own
    let of_parts = parts.iter().zip(&numbers).map(|(part, number)| (part.clone(), number.clone()));
    let bearers: Vec<(String, String)> = if parts.is_empty() { vec![(name.into(), number.clone())] } else { of_parts.collect() };
    let open = |part: &String, number: &String| table.iter().any(|m| is_from(m, std::slice::from_ref(part), std::slice::from_ref(number)));
    let known: Vec<Known> = numbers.iter().map(|number| Known::of(pc, number)).collect();
    let shut = bearers.iter().filter(|(part, number)| !open(part, number)).filter_map(|(_, number)| Known::of(pc, number).shut()).collect();
    let mut places: Vec<PathBuf> = table.iter().filter(|m| is_from(m, &own, &numbers)).map(|m| m.place.clone()).collect();
    places.sort_by_key(|place| std::cmp::Reverse(place.components().count()));
    let is_ours = |place: &&PathBuf| !COMES_AND_GOES.iter().any(|folder| place.starts_with(folder) && *place != Path::new(folder));

    // what lies on it, and where that is mounted
    let mut held = BTreeSet::new();
    above(pc, folder, &mut held);
    parts.iter().for_each(|part| above(pc, &folder.join(part), &mut held));
    let (mut names, mut of_held) = (own.clone(), vec![]);
    for one in &held {
        let folder = pc.path(format!("/sys/block/{one}"));
        of_held.push(word(&folder, "dev"));
        names.push(one.clone());
        names.push(format!("mapper/{}", word(&folder, "dm/name")));
    }
    let used = places.iter().find(is_ours).cloned();
    let used = used.or_else(|| table.iter().filter(|m| is_from(m, &names, &of_held)).map(|m| &m.place).find(is_ours).cloned());
    let swaps = pc.read("/proc/swaps").unwrap_or_default();
    let is_one = |path: &str| path.strip_prefix("/dev/").is_some_and(|name| names.iter().any(|one| one == name));
    let swaps = swaps.lines().skip(1).filter_map(|line| line.split_whitespace().next()).any(is_one);
    let raid = held.iter().find(|name| name.starts_with("md")).cloned();
    let mut held: Vec<String> = held
        .iter()
        .map(|one| Some(word(&pc.path(format!("/sys/block/{one}")), "dm/name")).filter(|n| !n.is_empty()).unwrap_or(one.clone()))
        .collect();
    // the kernel has a folder for each btrfs that is mounted. The table of mounts only names one of its disks
    let on_several = |fs: &PathBuf| {
        let all = names_in(&fs.join("devices"));
        all.iter().any(|one| own.contains(one)) && (all.len() > 1 || places.is_empty())
    };
    held.extend(pc.list("/sys/fs/btrfs").iter().filter(|fs| on_several(fs)).map(|_| "btrfs".to_string()));

    let no = match () {
        () if used.is_some() => used.map(No::Used),
        () if swaps => Some(No::Swap),
        () if raid.is_some() => raid.map(No::Raid),
        () if !held.is_empty() => Some(No::Held(held.join(", "))),
        () => at_start(pc, &own, &known).or_else(|| (word(folder, "ro") == "1").then_some(No::ReadOnly)),
    };
    let starts = known.iter().any(|one| STARTS.contains(&one.get("PART_ENTRY_TYPE")));
    Some(Look { size, number, places, shut, starts, no, known_to: known.iter().find_map(Known::known_to) })
}

/// The kernel's number for a drive or a part of one.
fn number_of(pc: &Pc, name: &str) -> Option<String> {
    let top = pc.path("/sys/block");
    let number = |folder: PathBuf| Some(word(&folder, "dev")).filter(|number| !number.is_empty());
    number(top.join(name)).or_else(|| names_in(&top).iter().find_map(|drive| number(top.join(drive).join(name))))
}

/// The id of the file system on it, as udev has read it. "" when nobody knows.
pub fn id_of(pc: &Pc, name: &str) -> String {
    number_of(pc, name).map(|number| Known::of(pc, &number).get("FS_UUID").to_string()).unwrap_or_default()
}

/// What tells this drive from another one that was in the same place before. The kernel counts all drives since 5.15. An older one gives the next
/// drive the same name and the same number, and then only what udev has read from it can differ.
pub(crate) fn turn(pc: &Pc, folder: &Path) -> String {
    let count = word(folder, "diskseq");
    if !count.is_empty() {
        return count;
    }
    let known = Known::of(pc, &word(folder, "dev"));
    ["SERIAL", "PART_TABLE_UUID", "FS_UUID"].map(|key| known.get(key).to_string()).join(" ")
}

/// The whole drives on which the files below this path lie, through all that can be in between: an encrypted drive, LVM, a RAID.
pub fn drives_of(pc: &Pc, path: &Path) -> Vec<String> {
    let table = mount_table(pc);
    let Some(mount) = table.iter().filter(|m| path.starts_with(&m.place)).max_by_key(|m| m.place.components().count()) else { return vec![] };
    let top = pc.path("/sys/block");
    // each one with the drive that it is a part of
    let drives = names_in(&top);
    let parts =
        |drive: &String| names_in(&top.join(drive)).into_iter().filter(|part| top.join(drive).join(part).join("partition").exists()).collect();
    let all: Vec<(String, String)> =
        drives.iter().flat_map(|drive| std::iter::once(drive.clone()).chain::<Vec<String>>(parts(drive)).map(|name| (name, drive.clone()))).collect();
    let folder = |(name, drive): &(String, String)| if name == drive { top.join(name) } else { top.join(drive).join(name) };
    let is_it = |one: &&(String, String)| {
        let names = [one.0.clone(), format!("mapper/{}", word(&folder(one), "dm/name"))];
        is_from(mount, &names, &[word(&folder(one), "dev")])
    };
    let mut open: Vec<String> = all.iter().filter(is_it).map(|(name, _)| name.clone()).collect();
    for fs in pc.list("/sys/fs/btrfs") {
        let disks = names_in(&fs.join("devices"));
        if disks.iter().any(|disk| open.contains(disk)) {
            open.extend(disks);
        }
    }
    let (mut seen, mut found) = (BTreeSet::new(), BTreeSet::new());
    while let Some(name) = open.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        let below = names_in(&top.join(&name).join("slaves"));
        if below.is_empty() {
            found.extend(all.iter().find(|(one, _)| *one == name).map(|(_, drive)| drive.clone()));
        }
        open.extend(below);
    }
    found.into_iter().collect()
}

fn at_start(pc: &Pc, own: &[String], known: &[Known]) -> Option<No> {
    for (file, place) in [("/etc/fstab", 0), ("/etc/crypttab", 1)] {
        let text = pc.read(file).unwrap_or_default();
        let lines = text.lines().filter(|line| !line.trim_start().starts_with('#'));
        let is_it = |what: &str| {
            let name = meant(pc, what).and_then(|path| Some(path.file_name()?.to_string_lossy().into_owned()));
            // another disk of the same file system
            let belongs = |name: &String| {
                let other = number_of(pc, name).map(|number| Known::of(pc, &number).get("FS_UUID").to_string()).filter(|id| !id.is_empty());
                other.is_some_and(|other| known.iter().any(|one| one.get("FS_UUID") == other))
            };
            name.is_some_and(|name| own.contains(&name) || belongs(&name)) || known.iter().any(|one| one.is_meant(what))
        };
        if lines.filter_map(|line| line.split_whitespace().nth(place)).any(is_it) {
            return Some(No::AtStart(file));
        }
    }
    None
}

/// Is this the kernel's name of a whole drive or a RAID? Not of memory, discs, or what lies on something else.
fn is_whole(name: &str) -> bool {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let letters = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_lowercase());
    let (disk, more) = (name.strip_prefix("nvme").and_then(|rest| rest.split_once('n')), name.strip_prefix("mmcblk"));
    name.len() < 30
        && (["sd", "vd", "xvd", "hd"].iter().any(|start| name.strip_prefix(start).is_some_and(letters))
            || disk.is_some_and(|(one, two)| digits(one) && digits(two))
            || more.is_some_and(digits)
            || name.strip_prefix("md").is_some_and(|rest| {
                let rest = rest.strip_prefix('_').unwrap_or(rest);
                !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            }))
}

/// What the maker calls it.
pub(crate) fn about(folder: &Path) -> String {
    let about = [word(folder, "device/vendor"), word(folder, "device/model"), word(folder, "device/name"), word(folder, "md/level")];
    about.into_iter().filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

/// None: there is no such drive, part or RAID, or it is one that is never erased here, such as memory.
pub fn one(pc: &Pc, name: &str) -> Option<Disk> {
    let top = pc.path("/sys/block");
    let drive = if is_whole(name) && top.join(name).exists() {
        name.to_string()
    } else {
        let plain = name.len() < 34 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b));
        names_in(&top).into_iter().find(|drive| plain && is_whole(drive) && top.join(drive).join(name).join("partition").exists())?
    };
    let whole = drive == name;
    let folder = if whole { top.join(name) } else { top.join(&drive).join(name) };
    let of_drive = top.join(&drive);
    let looked = look(pc, &folder, name)?;
    let way = fs::read_link(&of_drive).unwrap_or_default().to_string_lossy().into_owned();
    // a new table of parts can give the same name to another piece of the drive
    let piece = [word(&folder, "start"), Known::of(pc, &looked.number).get("PART_ENTRY_UUID").to_string()];
    let mark = [way, looked.size.to_string(), looked.number.clone(), turn(pc, &of_drive), word(&of_drive, "md/uuid")];
    let mark = mark.iter().chain(piece.iter().filter(|_| !whole)).map(String::as_str).collect::<Vec<_>>().join("\n");
    let serial = Known::of(pc, &word(&of_drive, "dev")).get("SERIAL").to_string();
    let id = if serial.is_empty() { serial } else { format!("{serial} {} {}", looked.size, piece[0]) };
    let no = looked.no.or_else(|| looked.known_to.map(No::Known)).or_else(|| (looked.starts && !whole).then_some(No::Starts));
    let no = no.or_else(|| (word(&of_drive, "ro") == "1").then_some(No::ReadOnly));
    Some(Disk {
        name: name.into(),
        size: looked.size,
        about: about(&of_drive),
        mark: base64::encode(mark.as_bytes()),
        id,
        number: looked.number,
        whole,
        drive,
        places: looked.places,
        shut: looked.shut,
        starts: looked.starts,
        no,
    })
}

/// All whole drives and RAIDs, and after each its parts.
pub fn all(pc: &Pc) -> Vec<Disk> {
    let top = pc.path("/sys/block");
    let drives = names_in(&top).into_iter().filter(|name| is_whole(name));
    let with_parts = drives.flat_map(|drive| {
        let folder = top.join(&drive);
        let parts = names_in(&folder).into_iter().filter(|part| folder.join(part).join("partition").exists()).collect::<Vec<_>>();
        std::iter::once(drive).chain(parts)
    });
    with_parts.filter_map(|name| one(pc, &name)).collect()
}

/// The name of the first part of a drive: "sdb1", but "nvme0n1p1".
pub fn first_part(drive: &str) -> String {
    let between = if drive.ends_with(|c: char| c.is_ascii_digit()) { "p" } else { "" };
    format!("{drive}{between}1")
}

/// Is this a path on a drive that comes and goes, and it isn't there now?
pub fn is_away(pc: &Pc, path: &Path) -> bool {
    let Some(top) = COMES_AND_GOES.iter().find(|top| path.starts_with(top) && path != Path::new(top)) else { return false };
    if mount_table(pc).iter().any(|m| path.starts_with(&m.place) && m.place.starts_with(top) && m.place != Path::new(top)) {
        return false;
    }
    let real = pc.path(path);
    match fs::read_dir(&real) {
        Ok(mut all) => all.next().is_none(), // the place is waiting for it
        Err(_) => real.symlink_metadata().is_err(),
    }
}

/// Could this path, which isn't there now, be on one of these? Desktops mount a drive below the name of the user, and call the folder like its label
/// or its id, with a number behind it when there is one already. Of other places nobody can know.
pub fn could_have(pc: &Pc, shut: &[Shut], path: &Path) -> bool {
    let users = pc.read("/etc/passwd").unwrap_or_default();
    let is_user = |name: &str| users.lines().any(|line| line.split(':').next() == Some(name));
    let place = ["/run/media/", "/media/"].iter().find_map(|top| {
        let mut parts = path.strip_prefix(top).ok()?.iter().map(|part| part.to_string_lossy().into_owned());
        is_user(&parts.next()?).then(|| parts.next())?
    });
    let plain = |name: &str| name.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect::<String>();
    let is_it = |name: &String, place: &str| plain(place).strip_prefix(&plain(name)).is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_digit()));
    shut.iter().any(|part| match &place {
        Some(place) if !part.names.is_empty() => part.names.iter().any(|name| is_it(name, place)),
        _ => true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stick::made_up;

    const BLOCKS: u64 = 60_062_500;

    /// sda has the system, sdb is built in and free, sdc is a stick.
    fn pc() -> (tempfile::TempDir, Pc) {
        let top = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(top.path());
        made_up::drive(&pc, "sda", "ata1", 4 * BLOCKS, 3);
        made_up::drive(&pc, "sdb", "ata2", BLOCKS, 2);
        made_up::drive(&pc, "sdc", "usb1/1-4/1-4:1.0", BLOCKS, 1);
        made_up::mounts(&pc, &[]);
        (top, pc)
    }

    #[test]
    fn a_name_fits_its_file_system() {
        for (kind, label, fits) in [
            ("ext4", "sixteen-letters!", true),
            ("ext4", "seventeen-letters", false),
            ("xfs", "twelve-chars", true),
            ("xfs", "thirteen-char", false),
            ("ext4", "", true),
            ("ext4", "Größe Größe", true), // 11 letters in 15 bytes
            ("ext4", "Größe Größe ß", false),
            ("btrfs", "My data", true),
            ("btrfs", "-L", false),
            ("btrfs", "a/b", false),
            ("btrfs", " a", false),
            ("btrfs", "a\nb", false),
            ("ntfs", "Data", false),
        ] {
            assert_eq!(takes_name(kind, label), fits, "{kind} {label:?}");
        }
    }

    fn udev(pc: &Pc, number: &str, lines: &[&str]) {
        pc.put(&format!("/run/udev/data/b{number}"), lines.iter().map(|line| format!("E:ID_{line}\n")).collect::<String>());
    }

    fn lies_on(pc: &Pc, name: &str, below: &str, number: &str, called: &str) {
        pc.put(&format!("/sys/block/{name}/dev"), format!("{number}\n"));
        pc.put(&format!("/sys/block/{name}/dm/name"), format!("{called}\n"));
        let folder = if below.ends_with(|c: char| c.is_ascii_digit()) && !below.starts_with("dm") {
            format!("/sys/block/{}/{below}/holders/{name}", &below[..3])
        } else {
            format!("/sys/block/{below}/holders/{name}")
        };
        fs::create_dir_all(pc.path(folder)).unwrap();
    }

    fn no(pc: &Pc, name: &str) -> Option<No> {
        one(pc, name).unwrap().no
    }

    #[test]
    fn whole_drives_and_their_parts() {
        let (_top, pc) = pc();
        let names: Vec<(String, bool)> = all(&pc).into_iter().map(|d| (d.name, d.whole)).collect();
        let names: Vec<(&str, bool)> = names.iter().map(|(name, whole)| (name.as_str(), *whole)).collect();
        assert_eq!(
            names,
            [
                ("sda", true),
                ("sda1", false),
                ("sda2", false),
                ("sda3", false),
                ("sdb", true),
                ("sdb1", false),
                ("sdb2", false),
                ("sdc", true),
                ("sdc1", false)
            ]
        );
        for name in ["", ".", "..", "sdd", "sdb9", "../sdb", "sdb/sdb1", "holders", "queue"] {
            assert_eq!(one(&pc, name), None, "{name}");
        }
        assert_eq!((first_part("sdb"), first_part("nvme0n1"), first_part("mmcblk1")), ("sdb1".into(), "nvme0n1p1".into(), "mmcblk1p1".into()));
        for (name, yes) in [("vda", true), ("nvme0n1", true), ("mmcblk0", true), ("md127", true), ("md_home", true), ("hdb", true), ("xvda", true)]
            .into_iter()
            .chain(["zram0", "loop1", "sr0", "dm-0", "nvme0c0n1", "mmcblk0boot0", "md", "ram0", "nbd0", "nvme0", "sd"].map(|name| (name, false)))
        {
            assert_eq!(is_whole(name), yes, "{name}");
        }
    }

    #[test]
    fn what_the_system_uses_is_never_erased() {
        let (_top, pc) = pc();
        assert_eq!((no(&pc, "sda"), no(&pc, "sda1")), (Some(No::Used("/".into())), Some(No::Used("/".into()))));
        assert_eq!((no(&pc, "sda3"), no(&pc, "sdb"), no(&pc, "sdb1"), no(&pc, "sdc")), (None, None, None, None));
        // what comes and goes can be unmounted
        made_up::mounts(&pc, &[("8:33", "/dev/sdc1", "/run/media/alex/A"), ("8:17", "/dev/sdb1", "/srv/files")]);
        assert_eq!((no(&pc, "sdc"), one(&pc, "sdc1").unwrap().places), (None, vec!["/run/media/alex/A".into()]));
        assert_eq!((no(&pc, "sdb"), no(&pc, "sdb2")), (Some(No::Used("/srv/files".into())), None));
        made_up::mounts(&pc, &[]);
        pc.put("/proc/swaps", "Filename Type Size Used Priority\n/dev/sdb2 partition 1 0 -2\n");
        assert_eq!((no(&pc, "sdb"), no(&pc, "sdb1"), no(&pc, "sdb2")), (Some(No::Swap), None, Some(No::Swap)));
    }

    #[test]
    fn what_lies_on_it_counts() {
        let (_top, pc) = pc();
        // LVM in an encrypted part, with the home folders in it
        lies_on(&pc, "dm-0", "sdb1", "253:0", "luks-1");
        lies_on(&pc, "dm-1", "dm-0", "253:1", "vg-home");
        assert_eq!((no(&pc, "sdb"), no(&pc, "sdb2")), (Some(No::Held("luks-1, vg-home".into())), None));
        for (number, source) in [("253:1", "/dev/x"), ("0:40", "/dev/mapper/vg-home"), ("0:40", "/dev/dm-1")] {
            made_up::mounts(&pc, &[(number, source, "/home")]);
            assert_eq!(no(&pc, "sdb1"), Some(No::Used("/home".into())), "{source}");
        }
        made_up::mounts(&pc, &[("253:1", "/dev/dm-1", "/run/media/alex/x")]);
        assert_eq!(no(&pc, "sdb"), Some(No::Held("luks-1, vg-home".into())));
        made_up::mounts(&pc, &[]);
        pc.put("/proc/swaps", "Filename\n/dev/dm-1 partition 1 0 -2\n");
        assert_eq!(no(&pc, "sdb"), Some(No::Swap));
    }

    #[test]
    fn a_raid_and_its_disks() {
        let (_top, pc) = pc();
        fs::create_dir_all(pc.path("/sys/block/sdb/sdb1/holders/md0")).unwrap();
        for (file, text) in [("size", "4096\n"), ("dev", "9:0\n"), ("md/level", "raid1\n"), ("md/uuid", "12-34\n")] {
            pc.put(&format!("/sys/block/md0/{file}"), text);
        }
        assert_eq!((no(&pc, "sdb"), no(&pc, "sdb1"), no(&pc, "sdb2")), (Some(No::Raid("md0".into())), Some(No::Raid("md0".into())), None));
        let raid = one(&pc, "md0").unwrap();
        assert_eq!((raid.no, raid.whole, raid.about.as_str(), raid.size), (None, true, "raid1", 4096 * 512));
        // at work without a disk that this PC has a name for
        made_up::mounts(&pc, &[("9:0", "/dev/md/x", "/data")]);
        assert_eq!((no(&pc, "md0"), no(&pc, "sdb")), (Some(No::Used("/data".into())), Some(No::Used("/data".into()))));
    }

    #[test]
    fn a_file_system_on_several_disks() {
        let (_top, pc) = pc();
        for disk in ["sdb1", "sdc1"] {
            fs::create_dir_all(pc.path(format!("/sys/fs/btrfs/11-22/devices/{disk}"))).unwrap();
        }
        made_up::mounts(&pc, &[("0:50", "/dev/sdb1", "/run/media/alex/both")]);
        assert_eq!((no(&pc, "sdb"), no(&pc, "sdc1"), no(&pc, "sdb2")), (Some(No::Held("btrfs".into())), Some(No::Held("btrfs".into())), None));
        // the kernel uses it, but the table of mounts names it in a way that isn't known
        fs::create_dir_all(pc.path("/sys/fs/btrfs/33-44/devices/sdb2")).unwrap();
        assert_eq!(no(&pc, "sdb2"), Some(No::Held("btrfs".into())));
        made_up::mounts(&pc, &[("0:51", "/dev/sdb2:/dev/sdc1", "/data")]); // bcachefs
        assert_eq!((no(&pc, "sdc"), no(&pc, "sdb2")), (Some(No::Used("/data".into())), Some(No::Used("/data".into()))));
    }

    #[test]
    fn what_is_named_for_each_start_belongs_to_the_pc() {
        let (_top, pc) = pc();
        udev(&pc, "8:17", &["FS_UUID=aa-bb", "FS_LABEL=My_pool", "FS_LABEL_ENC=My\\x20pool", "PART_ENTRY_UUID=cc-dd", "PART_ENTRY_NAME=Files"]);
        // the links below /dev only lead to one of two disks with the same file system
        udev(&pc, "8:33", &["FS_UUID=aa-bb"]);
        fs::create_dir_all(pc.path("/dev/disk/by-id")).unwrap();
        std::os::unix::fs::symlink("../../sdc1", pc.path("/dev/disk/by-id/x")).unwrap();
        for (line, yes) in [
            ("UUID=AA-BB /data btrfs nofail", true),
            ("PARTUUID=\"cc-dd\" /data btrfs", true),
            ("UUID=aa-b /data btrfs", false),
            ("LABEL=My\\040pool /data btrfs noauto", true),
            ("LABEL=\"My pool\" /data btrfs", false),
            ("LABEL=pool /data btrfs", false),
            ("PARTLABEL=Files /data btrfs", true),
            ("/dev/disk/by-id/x /data btrfs", true),
            ("/dev/disk/by-id/y /data btrfs", false),
        ] {
            pc.put("/etc/fstab", line);
            assert_eq!(no(&pc, "sdb"), yes.then_some(No::AtStart("/etc/fstab")), "{line}");
        }
        pc.put("/etc/fstab", "# UUID=aa-bb /data btrfs nofail\n");
        pc.put("/etc/crypttab", "x PARTUUID=cc-dd none\n");
        assert_eq!((no(&pc, "sdb1"), no(&pc, "sdb2")), (Some(No::AtStart("/etc/crypttab")), None));
    }

    #[test]
    fn what_only_another_program_knows() {
        let (_top, pc) = pc();
        for (kind, no_) in [
            ("LVM2_member", Some(No::Known("lvm"))),
            ("zfs_member", Some(No::Known("zpool"))),
            ("isw_raid_member", Some(No::Known("mainboard"))),
            ("linux_raid_member", None),
            ("ext4", None),
        ] {
            udev(&pc, "8:18", &[&format!("FS_TYPE={kind}")]);
            assert_eq!((no(&pc, "sdb"), no(&pc, "sdb2"), no(&pc, "sdb1")), (no_.clone(), no_, None), "{kind}");
        }
    }

    #[test]
    fn a_part_from_which_a_pc_starts() {
        let (_top, pc) = pc();
        udev(&pc, "8:17", &["PART_ENTRY_TYPE=c12a7328-f81f-11d2-ba4b-00c04fc93ec9"]);
        let (drive, part, other) = (one(&pc, "sdb").unwrap(), one(&pc, "sdb1").unwrap(), one(&pc, "sdb2").unwrap());
        assert_eq!((drive.no, drive.starts), (None, true)); // an old drive of another PC, which only gets a warning
        assert_eq!((part.no, part.starts, other.no, other.starts), (Some(No::Starts), true, None, false));
        pc.put("/sys/block/sdb/ro", "1\n");
        assert_eq!((no(&pc, "sdb"), no(&pc, "sdb2")), (Some(No::ReadOnly), Some(No::ReadOnly)));
    }

    #[test]
    fn another_one_has_another_mark() {
        let (_top, pc) = pc();
        let marks = || ["sdb", "sdb1", "sdb2"].map(|name| one(&pc, name).unwrap().mark);
        let first = marks();
        assert!(first == marks() && first[0] != first[1] && first[1] != first[2] && !first.concat().contains(char::is_whitespace));
        // a new table of parts
        udev(&pc, "8:17", &["PART_ENTRY_UUID=new"]);
        let second = marks();
        assert!(second[0] == first[0] && second[1] != first[1] && second[2] == first[2]);
        pc.put("/sys/block/sdb/sdb2/start", "2048\n");
        assert_ne!(marks()[2], first[2]);
        // plugged in again
        pc.put("/sys/block/sdb/diskseq", "77\n");
        assert!(marks().iter().zip(&second).all(|(new, old)| new != old));
    }

    /// Kernels before 5.15 don't count the drives. The port and the name are the same for the next one.
    #[test]
    fn another_one_has_another_mark_on_an_old_kernel() {
        let (_top, pc) = pc();
        fs::remove_file(pc.path("/sys/block/sdc/diskseq")).unwrap();
        udev(&pc, "8:32", &["SERIAL=Stick_1", "PART_TABLE_UUID=aa"]);
        let marks = || (one(&pc, "sdc").unwrap().mark, one(&pc, "sdc1").unwrap().mark, crate::stick::one(&pc, "sdc").unwrap().mark);
        let first = marks();
        assert_eq!(first, marks());
        for other in [["SERIAL=Stick_2", "PART_TABLE_UUID=aa"], ["SERIAL=Stick_1", "PART_TABLE_UUID=bb"], ["SERIAL=Stick_1", "FS_UUID=cc"]] {
            udev(&pc, "8:32", &other);
            let now = marks();
            assert!(now.0 != first.0 && now.1 != first.1 && now.2 != first.2, "{other:?}");
        }
    }

    #[test]
    fn the_drives_below_a_folder() {
        let (_top, pc) = pc();
        let of = |path: &str| drives_of(&pc, Path::new(path));
        assert_eq!(of("/home/alex"), ["sda"]);
        // LVM on an encrypted part, and on a second drive
        lies_on(&pc, "dm-0", "sdb1", "253:0", "luks-1");
        lies_on(&pc, "dm-1", "dm-0", "253:1", "vg-home");
        for (name, below) in [("dm-0", "sdb1"), ("dm-1", "dm-0"), ("dm-1", "sdc1")] {
            fs::create_dir_all(pc.path(format!("/sys/block/{name}/slaves/{below}"))).unwrap();
        }
        for (number, source) in [("253:1", "/dev/x"), ("0:40", "/dev/mapper/vg-home"), ("0:40", "/dev/dm-1")] {
            made_up::mounts(&pc, &[(number, source, "/home")]);
            assert_eq!((of("/home/alex/x"), of("/srv")), (vec!["sdb".to_string(), "sdc".into()], vec!["sda".to_string()]), "{source}");
        }
        // a file system on several disks, of which the table of mounts names one
        for disk in ["sda2", "sdc1"] {
            fs::create_dir_all(pc.path(format!("/sys/fs/btrfs/11-22/devices/{disk}"))).unwrap();
        }
        made_up::mounts(&pc, &[("0:50", "/dev/sdc1", "/data")]);
        assert_eq!(of("/data"), ["sda", "sdc"]);
        made_up::mounts(&pc, &[("0:51", "nas:/files", "/data")]);
        assert_eq!(of("/data"), Vec::<String>::new());
    }
}
